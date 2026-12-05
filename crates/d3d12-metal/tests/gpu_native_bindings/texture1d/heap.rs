//! Cross-check the typed array interpretation with the same original PS
//! compiled using Metal Shader Converter's --forceTextureArray option.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        descriptor::{resource_heap as srv, sampler_heap as sam},
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
        resource::allocation_info,
        views::SamplerDesc,
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::{HeapDesc, Rect},
};
use objc2_metal::MTLCullMode;

#[path = "heap/reference.rs"]
mod reference;

const VS: &[u8] = include_bytes!("../../fixtures/single_slice.vs.dxil");
const PS: &[u8] = include_bytes!("../../fixtures/heap_line.ps.dxil");

fn pipeline(ps: &[u8]) -> Arc<GraphicsPipeline> {
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(ps).unwrap());
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: VS,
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
        rtv_formats: vec![2, 2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "sampled line and original array").unwrap());
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    p
}

// Red identifies the layer. Green alternates with horizontal block and
// mip. Blue is one on just the row below center at every mip, so neither
// an edge nor either nearest row can supply the linear result of 0.5.
fn array(q: &Queue, format: u32, whole: bool) -> Resource {
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: if whole { 128 } else { 32 },
        Height: if whole { 16 } else { 32 },
        DepthOrArraySize: if whole { 2 } else { 3 },
        MipLevels: if whole { 2 } else { 3 },
        SampleCount: 1,
        Format: format,
        ..Default::default()
    };
    let h = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "line source",
        )
        .unwrap(),
    );
    let r = Resource::new_placed_default(&h, 0, &d, "BC1 stripes").unwrap();
    let mut words = vec![];
    let mut copies = vec![];
    for &red in &[0, 16, 31][..d.DepthOrArraySize as usize] {
        for mip in 0..d.mip_levels() {
            let w = d.Width as u32 >> mip;
            let h = d.Height >> mip;
            copies.push(PlacedFootprint {
                offset: 4 * words.len() as u64,
                format,
                ..footprint(w, h)
            });
            for y in 0..h / 4 {
                let base = words.len();
                for x in 0..w / 4 {
                    let green = if (x + mip) % 2 == 0 { 0 } else { 63 };
                    let rgb = (red << 11) | (green << 5);
                    words.extend([rgb | ((rgb | 31) << 16), if y == h / 8 { 0x55 } else { 0 }]);
                }
                words.resize(base + 64, 0);
            }
        }
    }
    let upload = buffer(&words);
    commands(q, |l| {
        for (sub, fp) in copies.into_iter().enumerate() {
            l.copy_texture_region(
                CopyLoc::Subresource(&r, sub as u32),
                [0; 3],
                CopyLoc::Footprint(&upload, fp),
                None,
            )
            .unwrap();
        }
    });
    r
}

struct Draw {
    heap: DescriptorHeap,
    staging: DescriptorHeap,
    samplers: DescriptorHeap,
    staged_sampler: DescriptorHeap,
    targets: [Resource; 2],
    rb: [Resource; 2],
    ib: Resource,
    alloc: CommandAllocator,
}

#[derive(Clone, Copy)]
enum Filter {
    Linear,
    Point,
    Comparison,
}

impl Filter {
    fn desc(self) -> SamplerDesc {
        SamplerDesc {
            filter: match self {
                Self::Linear => 0x15,
                Self::Point => 0,
                Self::Comparison => 0x95,
            },
            address: [1; 3],
            comparison: if matches!(self, Self::Comparison) {
                2
            } else {
                1
            },
            min_lod: -f32::MAX,
            max_lod: f32::MAX,
            ..Default::default()
        }
    }
}

impl Draw {
    fn new() -> Self {
        // Only the CPU descriptor exists before recording. Its Metal state
        // must already be visible when a draw first references this sampler.
        let staged_sampler = sam::new(3, false, "sampler source").unwrap();
        for filter in [Filter::Linear, Filter::Point, Filter::Comparison] {
            let addr = staged_sampler.cpu_base + filter as usize * 24;
            unsafe { sam::write(addr, &filter.desc()).unwrap() };
        }
        Self {
            heap: srv::new(8, true, "sparse resource heap").unwrap(),
            staging: srv::new(1, false, "view source").unwrap(),
            samplers: sam::new(4, true, "sparse samplers").unwrap(),
            staged_sampler,
            targets: [(); 2].map(|_| texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET)),
            rb: [(); 2].map(|_| buffer(&[GUARD; 128])),
            ib: buffer(&[0, 1, 2]),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
        }
    }

    fn set(&self, i: usize, r: &Resource, words: &[u32]) {
        unsafe {
            srv::write_srv(self.staging.cpu_base, Some(r), Some(&desc(words))).unwrap();
            srv::copy(self.heap.cpu_base + i * 24, self.staging.cpu_base, 1);
        }
    }

    fn sampler(&self, filter: Filter) {
        unsafe {
            sam::copy(
                self.samplers.cpu_base + 3 * 24,
                self.staged_sampler.cpu_base + filter as usize * 24,
                1,
            )
        }
    }

    fn record(
        &self,
        p: &Arc<GraphicsPipeline>,
        table: u64,
        width: f32,
        pairs: [(u32, u32); 2],
    ) -> CommandList {
        for b in &self.rb {
            write(b, &[GUARD; 128]);
        }
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.gfx.ib = Some((self.ib.gpu_va, 12, 42));
        l.set_render_targets(
            self.targets
                .iter()
                .map(|t| TargetView::rtv(t, None).unwrap())
                .collect(),
            None,
        );
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_descriptor_heaps(self.heap.gpu_base, self.samplers.gpu_base);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l.gfx_root
            .set_table(1, self.heap.gpu_base + table * 24)
            .unwrap();
        for (y, (line, array)) in pairs.into_iter().enumerate() {
            l.set_scissors(vec![Rect {
                left: 0,
                top: y as _,
                right: 4,
                bottom: (y + 1) as _,
            }]);
            let scale = (1 + y) as f32 / width;
            l.gfx_root
                .set_constants(
                    0,
                    0,
                    &[
                        (line << 16) | array,
                        3 << 16,
                        scale.to_bits(),
                        (4. / width).to_bits(),
                    ],
                )
                .unwrap();
            if y == 0 {
                l.draw(3, 1, 0, 0).unwrap();
            } else {
                l.draw_indexed(3, 1, 0, 0, 0).unwrap();
            }
        }
        l.barrier();
        for (t, b) in self.targets.iter().zip(&self.rb) {
            l.copy_texture_region(
                CopyLoc::Footprint(b, footprint(4, 2)),
                [0; 3],
                CopyLoc::Subresource(t, 0),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        l
    }

    fn reject(&self, q: &Queue, l: &CommandList, why: &str) {
        rejected(q, l, why);
        for b in &self.rb {
            assert_eq!(read::<128>(b), [GUARD; 128]);
        }
    }

    fn check(
        &self,
        q: &Queue,
        l: &CommandList,
        expected: impl Fn(usize, usize) -> [[f32; 4]; 2],
    ) -> Vec<u8> {
        let slots = || {
            [2, 5].map(|i| unsafe {
                ((self.heap.cpu_base + i * 24) as *const Entry).read_unaligned()
            })
        };
        let original = slots();
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(slots(), original);
        Self::readback(&self.rb, expected)
    }

    fn readback(rb: &[Resource; 2], expected: impl Fn(usize, usize) -> [[f32; 4]; 2]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (target, b) in rb.iter().enumerate() {
            for (y, row) in read::<128>(b).chunks_exact(64).enumerate() {
                for x in 0..4 {
                    let want = expected(x, y)[target];
                    let got = std::array::from_fn::<_, 4, _>(|i| f32::from_bits(row[x * 4 + i]));
                    assert!(
                        got.iter()
                            .zip(want)
                            .all(|(g, w)| (g - w).abs() < 1. / 4095.),
                        "target {target} ({x},{y}): {got:?} expected {want:?}"
                    );
                }
                bytes.extend(row[..16].iter().flat_map(|w| w.to_le_bytes()));
                assert!(row[16..].iter().all(|&w| w == GUARD));
            }
        }
        bytes
    }
}

fn views(format: u32, first: u32, whole: bool) -> [[u32; 10]; 2] {
    let line = [format, 5, MAP, 0, u32::from(!whole), 2, first, 2, 0, 0];
    let mut neighbor = line;
    neighbor[6] = u32::from(!whole);
    neighbor[2] = 0x1642; // B, R, G, A
    [line, neighbor]
}

fn green(x: usize, y: usize) -> f32 {
    if y == 1 && x >= 2 {
        1.
    } else {
        0.
    }
}

const SRGB: f32 = 0.23076923; // 16 in RGB565, decoded by the independent typed array draw

const CASES: [(u32, u32, bool); 5] = [
    (72, 1, false),
    (72, 0, false),
    (71, 1, false),
    (71, 0, false),
    (72, 0, true),
];

fn cases() -> impl Iterator<Item = (u32, u32, bool, Filter)> {
    CASES.into_iter().flat_map(|(fmt, first, whole)| {
        [Filter::Linear, Filter::Point].map(|f| (fmt, first, whole, f))
    })
}

fn colors(q: &Queue, p: &Arc<GraphicsPipeline>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (format, first, whole, filter) in cases() {
        let r = array(q, format, whole);
        let d = Draw::new();
        // The ordinary root table reads layer one of
        // the same physical descriptor whose direct sample needs a sibling.
        let l = d.record(p, 2, if whole { 128. } else { 16. }, [(2, 5); 2]);
        let [line, neighbor] = views(format, first, whole);
        d.set(2, &r, &line);
        d.set(5, &r, &neighbor);
        d.sampler(filter);
        let blue = if matches!(filter, Filter::Point) {
            1.
        } else {
            0.5
        };
        let mid = if format == 72 { SRGB } else { 132. / 255. };
        let next = if first == 0 { mid } else { 1. };
        bytes.extend(d.check(q, &l, |x, y| {
            [
                [
                    if first == 0 { 0. } else { mid },
                    if whole { 1. - green(x, y) } else { green(x, y) },
                    blue,
                    1.,
                ],
                [blue, if whole { mid } else { 1. }, next, 1.],
            ]
        }));
    }
    bytes
}

// A second image shares this exact sampler. Its own floor must survive
// the heap copy, without changing the line's independently selected LOD.
fn shared_sampler(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let r = array(q, 72, true);
    let d = Draw::new();
    let l = d.record(p, 2, 128., [(2, 5); 2]);
    let [view, mut neighbor] = views(72, 0, true);
    d.set(2, &r, &view);
    d.sampler(Filter::Linear);
    neighbor[2] = MAP;
    neighbor[9] = 1f32.next_up().to_bits();
    d.set(5, &r, &neighbor);
    d.reject(
        q,
        &l,
        "ResourceMinLODClamp leaves no supported mip interval",
    );
    let mut check = |l: &CommandList, floor: f32| {
        neighbor[9] = floor.to_bits();
        d.set(5, &r, &neighbor);
        d.check(q, l, |x, y| {
            let g = 1. - green(x, y);
            // The final top pixel lands a quarter texel into the transition
            // on mip one. Only the array blends that with solid mip zero.
            let filtered = if (x, y) == (3, 0) {
                1. - 0.25 * floor
            } else {
                g
            };
            [[0., g, 0.5, 1.], [SRGB, filtered, SRGB, 1.]]
        });
    };
    check(&l, 1.);
    check(&d.record(p, 2, 128., [(2, 5); 2]), 0.375);
}

fn checks(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let r = array(q, 72, false);
    let d = Draw::new();
    let [view, neighbor] = views(72, 1, false);
    let line = image(41, 16, 1, 2, 0);
    transfer(
        q,
        &line,
        &pixels(&line, |_, m, _| (4. + m as f32).to_bits()),
        true,
    );
    let exact = [41, 2, MAP, 0, 0, 2];
    let l = d.record(p, 6, 16., [(2, 5); 2]);
    d.sampler(Filter::Linear);
    d.set(6, &r, &view);
    d.set(5, &r, &neighbor);
    let bad = texture(2, 2, 2, 0);
    d.set(2, &bad, &[2, 5, MAP, 0, 0, 2, 0, 2]);
    d.reject(q, &l, "incompatible live view");
    let mut clamp = view;
    clamp[9] = 1f32.to_bits();
    d.set(2, &r, &clamp);
    d.reject(q, &l, "ResourceMinLODClamp");
    d.set(2, &r, &view);
    descriptor::bump_desc_heap_range(d.heap.cpu_base + 2 * 24, 24);
    d.reject(q, &l, "incompatible live view");
    d.set(2, &r, &view);
    d.set(5, &line, &exact);
    d.reject(q, &l, "incompatible live view");
    let alias =
        Resource::new_placed_default(r.placed_in.as_ref().unwrap(), 0, &r.desc, "overlap").unwrap();
    d.set(5, &alias, &neighbor);
    d.reject(q, &l, "overlapping placed allocations");
    drop(alias);
    d.set(5, &r, &neighbor);
    d.sampler(Filter::Comparison);
    d.reject(q, &l, "comparison mode");
    // A later sampler failure left a projection in private storage. Retry
    // with a real line. Its own mip chain must replace that stale sibling.
    d.set(2, &line, &exact);
    d.sampler(Filter::Linear);
    d.check(q, &l, |_, y| {
        [[4. + y as f32, 0., 0., 1.], [0.5, 1., 1., 1.]]
    });
    d.set(2, &r, &view);
    // Two direct consumers of one slot cannot disagree within a draw.
    d.reject(
        q,
        &d.record(p, 2, 16., [(2, 2); 2]),
        "incompatible live view",
    );
    // Across draws the roles may swap. Check both materialized heaps,
    // including the non-identity mapping when the second slot is a line.
    let l = d.record(p, 2, 16., [(2, 5), (5, 2)]);
    d.check(q, &l, |x, y| {
        if y == 0 {
            [[SRGB, 0., 0.5, 1.], [0.5, 1., 1., 1.]]
        } else {
            [[0.5, SRGB, green(x, y), 1.], [1., green(x, y), 1., 1.]]
        }
    });
    // The XOR shader selects a real line in slot one. Without a proof of
    // that selector, ordinary admission must still check both candidates.
    let dynamic = pipeline(include_bytes!("../../fixtures/heap_line.unresolved.dxil"));
    let Some(NativeBindings::Dxil(rows)) = &dynamic.ps.as_ref().unwrap().native_bindings else {
        panic!("missing DXIL")
    };
    assert!(rows
        .iter()
        .any(|a| a.kind == Kind::Texture1d { component: 9 }
            && a.count == Some(2)
            && a.root_index.is_none()));
    d.set(0, &r, &view);
    d.set(1, &line, &exact);
    d.reject(
        q,
        &d.record(&dynamic, 2, 16., [(2, 5); 2]),
        "incompatible live view",
    );
}

fn lifetime(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let d = Draw::new();
    let src = array(q, 72, false);
    let [view, neighbor] = views(72, 1, false);
    let first = d.record(p, 2, 16., [(2, 5); 2]);
    let stale = d.record(p, 2, 16., [(2, 5); 2]);
    d.set(2, &src, &view);
    d.set(5, &src, &neighbor);
    d.sampler(Filter::Linear);

    // Final release invalidates a new submission, even while the first
    // one retains the array, projected sibling and private heap.
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&first.cb]);
    q.flush_timeline();
    src.retire_native_access();
    let denied = q.try_submit(&[&stale.cb]);
    drop((
        first,
        stale,
        src,
        d.heap,
        d.staging,
        d.samplers,
        d.staged_sampler,
    ));
    gate.signal_cpu(1);
    accepted.unwrap();
    let error = denied.unwrap_err();
    assert!(error.contains("released"), "{error}");
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    Draw::readback(&d.rb, |x, y| {
        [[SRGB, green(x, y), 0.5, 1.], [0.5, 1., 1., 1.]]
    });
}

pub(super) fn run(q: &Queue) {
    let p = pipeline(PS);
    colors(q, &p);
    shared_sampler(q, &p);
    checks(q, &p);
    lifetime(q, &p);
}

#[test]
#[ignore = "requires Metal 4, native DXIL and the offline Metal compiler"]
fn direct() {
    run(&Queue::new(ListType::Direct, "direct line").unwrap());
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "namespace {} conversions {} disk hits {}",
        pipeline.converter_fingerprint(),
        stats.compiles,
        stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    }
}
