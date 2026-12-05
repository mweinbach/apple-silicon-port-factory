//! Three image selections and two sampler selections. Each can alias a
//! neighbor. Inline selectors are independent of late heap writes.
use super::*;
use dxil_metal::{native::NativeBindings, root_signature::flags, CompileOptions, CompileRequest};

#[path = "heap/dimensions.rs"]
mod dimensions;
#[path = "heap/linked.rs"]
mod linked;
#[path = "heap/operations.rs"]
mod operations;
#[path = "heap/overlap.rs"]
mod overlap;
pub(super) use operations::cache_miss;

const SAMPLES: &[u8] = include_bytes!("../../fixtures/heap_lod.samples.dxil");
const GATHER_TOO: &[u8] = include_bytes!("../../fixtures/heap_lod.gather_too.dxil");
const QUERY_TOO: &[u8] = include_bytes!("../../fixtures/heap_lod.query_too.dxil");
const COMPUTED: &[u8] = include_bytes!("../../fixtures/heap_lod.computed_indices.dxil");
const INSTRUCTION: &[u8] = include_bytes!("../../fixtures/heap_lod.instruction_min.dxil");
const LOAD_VS: &[u8] = include_bytes!("../../fixtures/heap_lod.load_vs.dxil");

fn root() -> Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED,
        parameters: vec![RootParameter {
            kind: Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 8,
            },
            visibility: 0,
        }],
        static_samplers: vec![],
    })
}

#[test]
fn proof_follows_all_handle_uses() {
    let root = root();
    let options = CompileOptions::default();
    for (blob, expected, sites) in [
        (SAMPLES, vec![1, 1, 2], 4),
        (QUERY_TOO, vec![1, 1], 2),
        (GATHER_TOO, vec![0], 0),
        (INSTRUCTION, vec![0], 0),
        (COMPUTED, vec![1], 1),
        (LOAD_VS, vec![], 0),
    ] {
        assert!(dxil_metal::dxbc::verify_checksum(blob));
        let t = dxil_metal::translate_native(&CompileRequest::new(blob, Some(&root), &options))
            .unwrap();
        let NativeBindings::Dxil(rows) = t.bindings else {
            panic!()
        };
        let mut links: Vec<_> = rows
            .iter()
            .filter(|a| a.sampled)
            .map(|a| {
                for &row in &a.heap_lod_samplers {
                    assert_eq!(rows[row as usize].class, Class::Sampler);
                }
                a.heap_lod_samplers.len()
            })
            .collect();
        links.sort_unstable();
        assert_eq!(links, expected);
        assert_eq!(
            t.msl
                .matches("pf_requested = pf_max(as_type<float>(uint(t.meta)), pf_min(pf_hi, pf_requested))")
                .count(),
            sites
        );
    }
}

fn pipeline(vs: &[u8], ps: &[u8]) -> GraphicsPipeline {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let desc = GraphicsDesc {
        vs,
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = GraphicsPipeline::new(root(), &desc, "direct image minima").unwrap();
    let ps = p.ps.as_ref().unwrap();
    assert_eq!(ps.producer, ShaderProducer::NativeDxil);
    p
}

fn words(second_sampler: u32, scale: f32) -> [u32; 8] {
    [
        1 << 16,
        5 | (second_sampler << 16),
        2,
        1f32.to_bits(),
        scale.to_bits(),
        scale.to_bits(),
        0,
        0,
    ]
}

impl Draw {
    fn heap_draw(
        &self,
        p: &Arc<GraphicsPipeline>,
        ib: &Resource,
        words: [u32; 8],
        target: &Resource,
    ) -> CommandList {
        let mut l = self.begin(p, target);
        l.gfx.ib = Some((ib.gpu_va, 12, 42));
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.gfx_root.set_constants(0, 0, &words).unwrap();
        l.draw_indexed(3, 1, 0, 0, 0).unwrap();
        self.finish(l, target)
    }
}

fn aniso() -> SamplerDesc {
    SamplerDesc {
        address: [1; 3],
        max_anisotropy: 2,
        ..state()
    }
}

// On this ramp the answer is the LOD itself. A hardware fetch at an
// arbitrary fractional endpoint loses low bits on Apple9. Exercise two
// sampler rows reaching the same image and another image sharing one row.
fn fractional(
    q: &Queue,
    d: &Draw,
    p: &Arc<GraphicsPipeline>,
    ib: &Resource,
    two: &Resource,
    one: &Resource,
) {
    let draw = |scale| d.heap_draw(p, ib, words(1, scale), &d.target);
    let linear = SamplerDesc {
        mip_lod_bias: -1.4,
        max_anisotropy: 4,
        ..aniso()
    };
    let limited = SamplerDesc {
        min_lod: 0.25,
        max_lod: 0.75,
        ..linear
    };
    d.sampler(linear);
    d.sampler_at(1, limited);
    d.set(0, two, &array(0.));
    d.set(1, two, &array(2.));
    d.set(2, one, &single(0.));
    let retry = draw(SMALL);
    d.set(0, two, &array(0.75f32.next_up()));
    d.refuse(q, &retry, "sampler slot 1: ResourceMinLODClamp exceeds");
    let r = 0.375 + 1. / 1024.;
    d.set(0, two, &array(r));
    d.check(q, &retry, [r, 2., 0.25, r]);
    d.set(0, two, &array(0.037_125));
    d.set(2, one, &single(0.75));
    d.check(q, &draw(SMALL), [0.037_125, 2., 0.75, 0.25]);

    // Both physical endpoints lie inside one mip interval. A request
    // above the image minimum still interpolates between those endpoints.
    let biased = SamplerDesc {
        mip_lod_bias: 0.5,
        ..limited
    };
    d.sampler_at(1, biased);
    d.set(0, two, &array(r));
    d.check(q, &draw(SMALL), [r, 2., 0.75, 0.5]);

    let point = SamplerDesc {
        filter: 0,
        max_anisotropy: 1,
        ..linear
    };
    d.sampler(point);
    d.sampler_at(1, point);
    d.set(0, two, &array(0.5f32.next_down()));
    d.set(1, two, &array(0.5));
    d.check(q, &draw(SMALL), [0., 1., 1., 0.]);
}

fn levels(
    q: &Queue,
    d: &Draw,
    p: &Arc<GraphicsPipeline>,
    ib: &Resource,
    two: &Resource,
    one: &Resource,
) {
    let draw = |s, scale| d.heap_draw(p, ib, words(s, scale), &d.target);
    d.sampler(aniso());
    d.set(0, two, &array(0.));
    d.set(1, two, &array(0.));
    d.set(2, one, &single(0.));
    d.check(q, &draw(5, SMALL), [0.; 4]);
    let late = draw(5, SMALL);
    d.set(1, two, &array(2.));
    d.check(q, &late, [0., 2., 0., 0.]);
    d.set(0, two, &array(4.));
    d.set(2, one, &single(3.));
    d.check(q, &draw(5, SMALL), [4., 2., 3., 4.]);
    d.check(q, &draw(5, 0.125), [4., 2.5, 3., 4.]);
    d.check(q, &draw(5, 0.5), [4.5; 4]);

    d.sampler(SamplerDesc {
        min_lod: 2.25,
        max_lod: 4.75,
        ..aniso()
    });
    d.check(q, &draw(5, SMALL), [4., 2.25, 3., 4.]);
    d.check(q, &draw(5, 0.125), [4., 2.5, 3., 4.]);
    d.check(q, &draw(5, 0.5), [4.5; 4]);
    d.check(q, &draw(5, 1.), [4.75; 4]);
    d.sampler(SamplerDesc {
        filter: 0,
        max_anisotropy: 1,
        ..aniso()
    });
    d.check(q, &draw(5, 0.125), [4., 3., 3., 4.]);

    // The other sampler reaches only the first and third views. Its
    // maximum need not accommodate the second view's higher minimum.
    let low = SamplerDesc {
        max_lod: 2.,
        ..aniso()
    };
    d.sampler(aniso());
    d.sampler_at(1, low);
    d.set(0, two, &array(2.));
    d.set(1, two, &array(5.));
    d.set(2, one, &single(1.));
    d.check(q, &draw(1, 0.125), [2.5, 5., 2., 2.]);
    d.sampler_at(1, aniso());
    let retry = draw(1, SMALL);
    d.set(0, two, &array(3.));
    d.sampler_at(1, low);
    d.refuse(q, &retry, "exceeds physical sampler MaxLOD");
    d.sampler_at(1, aniso());
    d.check(q, &retry, [3., 5., 1., 3.]);
}

fn consumers(q: &Queue, d: &Draw, ib: &Resource, two: &Resource, one: &Resource) {
    d.sampler(aniso());
    d.set(1, two, &array(5.));
    d.set(2, one, &single(1.));
    for (vs, ps, expected) in [
        (VS, GATHER_TOO, [0., 1., 0., 0.]),
        (VS, INSTRUCTION, [1., 1., 0., 0.]),
        (LOAD_VS, SAMPLES, [0., 5., 1., 0.]),
    ] {
        let p = Arc::new(pipeline(vs, ps));
        d.set(0, two, &array(0.));
        d.check(
            q,
            &d.heap_draw(&p, ib, words(5, SMALL), &d.target),
            expected,
        );
        let l = d.heap_draw(&p, ib, words(5, SMALL), &d.target);
        d.set(0, two, &array(2.));
        d.refuse(q, &l, "nonzero texture ResourceMinLODClamp");
    }

    // A query keeps the original mip count. For a clamped-off mip
    // Direct3D also permits the ordinary width chosen here.
    let query = Arc::new(pipeline(VS, QUERY_TOO));
    let draw = |w| d.heap_draw(&query, ib, w, &d.target);
    d.set(0, two, &array(0.));
    d.check(q, &draw(words(5, SMALL)), [0., 5., 64., 7.]);
    let late = draw(words(5, SMALL));
    d.set(0, two, &array(2.));
    d.check(q, &late, [2., 5., 64., 7.]);
    let mut w = words(5, SMALL);
    w[0] |= 1;
    d.check(q, &draw(w), [5., 5., 64., 7.]);

    // A library without per-operation evidence retains the legacy rules,
    // even when all other bindings describe the same ordinary shader.
    let mut old = pipeline(VS, SAMPLES);
    let Some(NativeBindings::Dxil(rows)) =
        &mut Arc::make_mut(old.ps.as_mut().unwrap()).native_bindings
    else {
        panic!()
    };
    for a in rows {
        a.heap_lod_samplers = Box::default();
        a.fractional_lod = false;
    }
    let old = Arc::new(old);
    d.set(0, two, &array(0.));
    d.set(1, two, &array(0.));
    d.set(2, one, &single(0.));
    d.check(
        q,
        &d.heap_draw(&old, ib, words(5, SMALL), &d.target),
        [0.; 4],
    );
    d.set(2, one, &single(1.));
    d.refuse(
        q,
        &d.heap_draw(&old, ib, words(5, SMALL), &d.target),
        "nonzero texture ResourceMinLODClamp",
    );
}

fn computed_indices(q: &Queue, d: &Draw, ib: &Resource, one: &Resource) {
    let p = Arc::new(pipeline(VS, COMPUTED));
    let Some(NativeBindings::Dxil(rows)) = &p.ps.as_ref().unwrap().native_bindings else {
        panic!()
    };
    for (class, count) in [(Class::Srv, 3), (Class::Sampler, 6)] {
        let row = rows.iter().find(|a| a.class == class).unwrap();
        assert!(row.root_index.is_none());
        assert_eq!(row.count, Some(count));
    }
    let draw = || d.heap_draw(&p, ib, words(5, SMALL), &d.target);
    d.set(0, one, &single(5.));
    d.set(1, one, &single(3.));
    d.set(2, one, &single(1.));
    for i in 0..6 {
        d.sampler_at(i, aniso());
    }
    d.check(q, &draw(), [3., 0., 0., 0.]);
    // Both expressions evaluate to slot 1. A sampler maximum of four
    // there would suffice for the actual lookup. Without a selector proof
    // even sampler 5 must be able to reach the floor of image 0.
    d.sampler(SamplerDesc {
        max_lod: 4.,
        ..aniso()
    });
    let retry = draw();
    d.refuse(q, &retry, "sampler slot 5");
    d.sampler(aniso());
    d.check(q, &retry, [3., 0., 0., 0.]);
}

fn invalid(
    q: &Queue,
    d: &Draw,
    p: &Arc<GraphicsPipeline>,
    ib: &Resource,
    two: &Resource,
    one: &Resource,
) {
    let draw = |target| d.heap_draw(p, ib, words(5, SMALL), target);
    d.sampler(aniso());
    d.set(0, two, &array(2.));
    d.set(1, two, &array(0.));
    d.set(2, one, &single(3.));
    let retry = draw(&d.target);
    // Tamper with just the minimum on the authored descriptor. Even a
    // plausible replacement value needs a corresponding managed write.
    unsafe { ((d.heap.cpu_base + 16) as *mut u32).write_unaligned(3f32.to_bits()) };
    d.refuse(q, &retry, "disagree with the recorded write");
    d.set(0, two, &array(2.));
    descriptor::bump_desc_heap_range(d.heap.cpu_base, 24);
    d.refuse(q, &retry, "exact managed texture");
    for m in [-1., 6f32.next_up(), 7., f32::NAN, f32::INFINITY] {
        d.set(0, two, &array(m));
        d.refuse(q, &retry, "ResourceMinLODClamp");
    }
    let mut subset = array(2.);
    subset[5] = 2;
    d.set(0, two, &subset);
    d.refuse(q, &retry, "no supported mip interval");
    subset[4] = 1;
    d.set(0, two, &subset);
    d.refuse(q, &retry, "mip-zero view");
    // No 2D to array projection is possible on a direct heap.
    d.set(0, one, &single(2.));
    d.refuse(q, &retry, "matching sampleable");
    d.set(0, two, &array(2.));
    d.check(q, &retry, [2., 0., 3., 2.]);

    d.sampler(SamplerDesc {
        address: [4, 3, 1],
        ..aniso()
    });
    d.refuse(q, &draw(&d.target), "without border addressing");
    d.sampler(aniso());
    // The original mip-zero attachment overlaps even though the sample
    // minimum is three. Keep the entire view in placement checks too.
    d.refuse(q, &draw(one), "overlap");
    let alias =
        Resource::new_placed_default(one.placed_in.as_ref().unwrap(), 0, &one.desc, "overlap")
            .unwrap();
    d.set(2, &alias, &single(3.));
    d.refuse(q, &draw(one), "overlapping placed allocations");
    d.set(2, one, &single(3.));
}

fn footprint_and_slice(
    q: &Queue,
    d: &Draw,
    p: &Arc<GraphicsPipeline>,
    ib: &Resource,
    two: &Resource,
    one: &Resource,
) {
    // A single bright column at mip 2, slice 1, with no variation in y.
    let mut data = [0; 16 * 64];
    for row in data.chunks_exact_mut(64) {
        row[3 * 4] = 1f32.to_bits();
    }
    let upload = buffer(&data);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&d.alloc).unwrap();
    l.copy_texture_region(
        CopyLoc::Subresource(two, 7 + 2),
        [0; 3],
        CopyLoc::Footprint(&upload, footprint(16, 16)),
        None,
    )
    .unwrap();
    l.close().unwrap();
    submit(q, &l);

    // The original gradient spans two texels by half a texel. Two taps
    // fall 1/8 of a mip-2 texel either side of center. Rebasing the image
    // to 16x16 would leave a single tap and return 1 at the first pixel.
    // The fourth channel has a +1 spatial offset at the selected mip.
    d.sampler(aniso());
    d.set(0, two, &array(2.));
    d.set(1, two, &array(0.));
    d.set(2, one, &single(3.));
    let mut w = words(5, SMALL);
    w[4] = (2. * SMALL).to_bits();
    w[5] = (0.5 * SMALL).to_bits();
    w[6] = (3.5 / 16. - SMALL).to_bits();
    let expected = [
        [0.875, 0., 3., 0.0625],
        [0.5, 0., 3., 0.],
        [0.0625, 0., 3., 0.],
        [0., 0., 3., 0.],
    ];
    d.check_pixels(q, &d.heap_draw(p, ib, w, &d.target), expected);
    // Expose just the second slice on both views. The other view maps
    // green to red and keeps a different floor on the same allocation.
    w[3] = 0;
    d.set(0, two, &[2, 5, 0x1688, 0, 0, 5, 1, 1, 0, 2f32.to_bits()]);
    d.set(1, two, &[2, 5, 0x1681, 0, 0, 6, 1, 1, 0, 4f32.to_bits()]);
    d.check_pixels(
        q,
        &d.heap_draw(p, ib, w, &d.target),
        expected.map(|mut x| {
            x[1] = 1.;
            x
        }),
    );
}

pub(super) fn shared_layout(q: &Queue) {
    let d = Draw::new();
    let ib = buffer(&[0, 1, 2]);
    let p = Arc::new(pipeline(VS, SAMPLES));
    let two = image(q, 2, false);
    let one = image(q, 1, false);
    d.set(0, &two, &array(0.));
    d.set(1, &two, &array(0.));
    d.set(2, &one, &single(0.));
    d.sampler(SamplerDesc {
        filter: 0x15,
        max_anisotropy: 1,
        mip_lod_bias: 0.,
        ..state()
    });
    assert_eq!(d.slots()[1][5][20..24], [0; 4]);
    let draw = || d.heap_draw(&p, &ib, words(5, SMALL), &d.target);
    d.check(q, &draw(), [0.; 4]);
    d.set(2, &one, &single(1.));
    d.refuse(q, &draw(), "packed sampler limits");
}

// s5 is shared by both physical paths. A packed image can read a mip
// above sampler MaxLOD. Its ordinary sibling still needs a hardware mip.
pub(super) fn packed_floor(q: &Queue) {
    let two =
        super::super::packed_filter::image(q, dim::TEXTURE2D, [8, 8, 2], 4, |_, mip, _, y, _| {
            match mip {
                1 => 0x4fde_023f,
                2 => [0x7fc0_03ff, 0x4fde_023f][y as usize],
                _ => u32::MAX,
            }
        });
    let one = image(q, 1, false);
    let d = Draw::new();
    let ib = buffer(&[0, 1, 2]);
    let p = Arc::new(pipeline(VS, SAMPLES));
    let view = |floor: f32| [26, 5, 0x1688, 0, 0, 4, 0, 2, 0, floor.to_bits()];
    d.sampler(SamplerDesc {
        filter: 0x15,
        max_anisotropy: 1,
        mip_lod_bias: 0.,
        max_lod: 0.,
        ..state()
    });
    d.set(0, &two, &view(2.));
    d.set(1, &two, &view(1.));
    d.set(2, &one, &single(0.));
    let mut args = words(5, 0.);
    args[6..].fill(0.5f32.to_bits());
    let draw = || d.heap_draw(&p, &ib, args, &d.target);
    let mid = 1. - 2f32.powi(-14);
    d.check(q, &draw(), [mid, 127. / 8192., 0., mid]);
    d.set(1, &two, &view(1.5));
    d.check(q, &draw(), [mid, (127. / 8192. + mid) * 0.5, 0., mid]);
    let late = draw();
    d.set(2, &one, &single(0.25));
    d.refuse(q, &late, "exceeds physical sampler MaxLOD");
}

pub(super) fn run(q: &Queue) {
    dimensions::run(q);
    operations::run(q);
    linked::run(q);
    let d = Draw::new();
    let ib = buffer(&[0, 1, 2]);
    let two = image(q, 2, false);
    let one = image(q, 1, false);
    let p = Arc::new(pipeline(VS, SAMPLES));
    fractional(q, &d, &p, &ib, &two, &one);
    levels(q, &d, &p, &ib, &two, &one);
    consumers(q, &d, &ib, &two, &one);
    computed_indices(q, &d, &ib, &one);
    invalid(q, &d, &p, &ib, &two, &one);
    footprint_and_slice(q, &d, &p, &ib, &two, &one);
    d.set(0, &two, &array(4.));
    d.set(1, &two, &array(5.));
    let lists = std::array::from_fn(|_| d.heap_draw(&p, &ib, words(5, SMALL), &d.target));
    retirement(q, d, [one, two], lists, [4., 5., 3., 4.]);
}

#[test]
#[ignore = "focused direct heap draws on Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "direct heap minima").unwrap();
    run(&q);
    converters::assert_no_converters();
}
