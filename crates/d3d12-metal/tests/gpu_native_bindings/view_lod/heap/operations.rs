//! Every image needs all its own consumers and sampler selections proved.
//! An independently useful packed filter link cannot grant a mip minimum.
use super::*;
use dxil_metal::native_dxil::{self as il, SamplerLod};

const GRAD: &[u8] = include_bytes!("../../../fixtures/image_minimum.gradients.dxil");
const BIAS: &[u8] = include_bytes!("../../../fixtures/image_minimum.biased.dxil");
const MIXED: &[u8] = include_bytes!("../../../fixtures/image_minimum.mixed_uses.dxil");
const EXCLUDED: &[u8] = include_bytes!("../../../fixtures/image_minimum.excluded.dxil");
const VARYING: &[u8] = include_bytes!("../../../fixtures/image_minimum.varying.dxil");
const VERTEX: &[u8] = include_bytes!("../../../fixtures/image_minimum.vertex.dxil");
const FRAGMENT: &[u8] = include_bytes!("../../../fixtures/image_minimum.fragment.dxil");
const DEPTH: &[u8] = include_bytes!("../../../fixtures/image_minimum.depth.dxil");
const COMPUTE: &[u8] = include_bytes!("../../../fixtures/image_minimum.compute.dxil");

fn compute_root() -> Arc<RootSignature> {
    let mut r = root().desc().clone();
    r.parameters.push(RootParameter {
        kind: crate::root(RootDescriptorKind::Uav, 0),
        visibility: 0,
    });
    RootSignature::new_deferred(r)
}

// The loose player has an explicit namespace and no fallback. Repeat
// the exact successful request on an empty cache in that namespace.
// A sealed player instead always has its verified bundle available.
pub(in super::super) fn cache_miss(p: &ShaderPipeline) {
    let rs = compute_root();
    let opts = CompileOptions::default();
    let req =
        CompileRequest::new(COMPUTE, Some(&rs), &opts).stage(dxil_metal::ShaderStage::Compute);
    let key = p.compile(&req).unwrap().key;
    let empty = ShaderPipeline::new(dxil_metal::CacheConfig::memory_only()).unwrap();
    assert_eq!(empty.converter_fingerprint(), p.converter_fingerprint());
    let Err(e) = empty.compile(&req) else {
        panic!("an empty cache supplied the compute shader")
    };
    assert!(
        e.to_string()
            .contains(&format!("cache miss for key {key:032x}")),
        "{e}"
    );
    assert_eq!(empty.stats().compiles, 0);
    eprintln!("expected miss: {e}");
}

fn programs(mut check: impl FnMut(&str)) {
    use SamplerLod::{BiasedGradient, DimensionAware, Explicit, Gradient};
    for (blob, mut expected, sites) in [
        (GRAD, vec![vec![Gradient]; 3], 3),
        (BIAS, vec![vec![Explicit, BiasedGradient]; 2], 4),
        (MIXED, vec![vec![], vec![], vec![DimensionAware]], 1),
        (EXCLUDED, vec![vec![]; 3], 0),
        (VARYING, vec![vec![]], 0),
        (VERTEX, vec![vec![Explicit]], 1),
        (FRAGMENT, vec![vec![Gradient]], 1),
        (DEPTH, vec![], 0),
        (COMPUTE, vec![vec![Gradient]; 2], 2),
        (linked::AMPLIFY, vec![vec![Explicit]], 1),
        (linked::MESH, vec![vec![Gradient]], 1),
    ] {
        assert!(dxil_metal::dxbc::verify_checksum(blob));
        let rs = if blob == COMPUTE {
            compute_root()
        } else if blob == linked::AMPLIFY || blob == linked::MESH {
            linked::mesh_root()
        } else {
            root()
        };
        let opts = CompileOptions::default();
        let request = CompileRequest::new(blob, Some(&rs), &opts);
        let t = il::translate(&request).unwrap();
        let raw = il::translate_unoptimized(&request).unwrap();
        if blob == COMPUTE {
            assert_eq!(il::indexed::source(blob, &rs).unwrap(), raw.access);
            assert!(il::indexed::matches_optimized_access(blob, &rs, &t.access).unwrap());
        }
        expected.sort();
        for plan in [&t, &raw] {
            il::heap_lod::check_entry(plan.reflection.stage, &plan.reflection, &plan.access)
                .unwrap();
            let mut links = vec![];
            for a in plan.access.iter().filter(|a| a.class == Class::Srv) {
                if matches!(a.kind, il::ResourceKind::Texture3d { component: 9 }) {
                    assert_eq!(blob, MIXED);
                    assert!(a.heap_lod_samplers.is_empty());
                } else {
                    assert_eq!(a.kind, il::ResourceKind::Texture2dArray { component: 9 });
                }
                assert_eq!(a.nonuniform, blob == VARYING);
                assert_eq!(a.fractional_lod, !a.heap_lod_samplers.is_empty());
                let mut states = vec![];
                if !a.heap_lod_samplers.is_empty() {
                    assert_eq!(a.packed_samplers.as_deref(), Some(&*a.heap_lod_samplers));
                    assert!(a.read && a.sampled && !a.texel_load);
                }
                for &i in &a.heap_lod_samplers {
                    let s = &plan.access[i as usize];
                    assert_eq!(s.kind, il::ResourceKind::Sampler);
                    assert_eq!(s.instruction_clamp, Some(false));
                    states.push(s.sampler_lod);
                }
                states.sort();
                links.push(states);
            }
            links.sort();
            assert_eq!(links, expected, "{}", plan.source_entry);
            for witness in [
                "pf_requested = pf_max(as_type<float>(uint(t.meta)), pf_min(pf_hi, pf_requested))",
                "pf_last, as_type<float>(uint(t.meta)), pf_requested",
            ] {
                assert_eq!(
                    plan.msl.matches(witness).count(),
                    sites,
                    "{}",
                    plan.source_entry
                );
            }
        }
        check(&t.msl);
    }
}

#[test]
fn only_proved_consumers_receive_both_filters() {
    programs(|_| {});
}

#[test]
#[ignore = "requires the macOS, iOS and iOS Simulator Metal 4 toolchains"]
fn offline() {
    use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        let compile = |msl: &str| assert!(tools.compile(msl).unwrap().starts_with(b"MTLB"));
        programs(compile);
        dimensions::programs(compile);
        eprintln!("compiled direct image variants for {:?}", target.platform);
    }
}

// BC4_UNORM has one scalar per texel. Each block selects endpoint zero.
// Only the tagged (layer, level) is white, including the final 4x4 block.
fn bc4(
    q: &Queue,
    width: u32,
    height: u32,
    layers: u16,
    mips: u16,
    white: (u16, u16),
) -> Box<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: layers,
        MipLevels: mips,
        Format: 80,
        SampleCount: 1,
        ..Default::default()
    };
    let mut words = Vec::new();
    let mut copies = Vec::new();
    for layer in 0..layers {
        for mip in 0..mips {
            let (w, h) = (width >> mip, height >> mip);
            let fp = PlacedFootprint {
                format: 80,
                offset: words.len() as u64 * 4,
                row_pitch: (w.div_ceil(4) * 8).next_multiple_of(256),
                ..footprint(w, h)
            };
            let endpoint = if (layer, mip) == white { 255 } else { 0 };
            for _ in 0..h.div_ceil(4) * fp.row_pitch / 8 {
                words.extend([endpoint, 0]);
            }
            words.resize(words.len().next_multiple_of(128), 0);
            copies.push(fp);
        }
    }
    upload_image(q, desc, &words, copies)
}

fn gradients(q: &Queue, d: &Draw, ib: &Resource) {
    let a = bc4(q, 256, 256, 1, 7, (0, 3));
    let b = bc4(q, 256, 64, 4, 5, (3, 3));
    let c = bc4(q, 64, 64, 1, 5, (0, 0));
    let view =
        |mips, layers, floor: f32| [80, 5, 0x1688, 0, 0, mips, 0, layers, 0, floor.to_bits()];
    let clamp = SamplerDesc {
        address: [3, 3, 1],
        ..aniso()
    };
    let low = SamplerDesc {
        max_lod: 2.,
        ..clamp
    };
    d.sampler(aniso());
    // Publish both IDs before recording the list that will be retried.
    d.sampler_at(1, low);
    d.sampler_at(1, clamp);
    d.set(0, &a, &view(7, 1, 0.));
    d.set(1, &b, &view(5, 4, 0.));
    d.set(2, &c, &view(5, 1, 0.));
    let p = Arc::new(pipeline(VS, GRAD));
    let draw = |scale, layer: f32| {
        let mut w = words(1, scale);
        w[3] = layer.to_bits();
        d.heap_draw(&p, ib, w, &d.target)
    };
    let small = || draw(1. / 256., 0.875);
    d.check(q, &small(), [0., 0., 1., 54.]);
    let late = small();
    d.set(0, &a, &view(7, 1, 3.));
    d.set(1, &b, &view(5, 4, 3.));
    let [images, samplers] = d.slots();
    let word = |e: Entry, i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
    for (i, slot) in images.into_iter().enumerate() {
        assert_eq!(word(slot, 0), 0);
        assert_ne!(word(slot, 8), 0);
        assert_eq!(word(slot, 16), if i < 2 { 0x4040_0000 } else { 0 });
    }
    for (slot, spatial) in [(samplers[5], 0x249), (samplers[1], 0x201)] {
        assert_ne!(word(slot, 0), 0);
        assert_eq!(word(slot, 8), spatial);
        assert_eq!(word(slot, 16), 0xb27c_0000_bf00_0000);
    }
    // The one-layer sibling shares s with a. A sampler-wide floor would
    // turn it black. Querying b still finds all five levels and four layers.
    d.check(q, &late, [1., 1., 1., 54.]);
    d.check(q, &draw(1. / 256., 0.625), [1., 0., 1., 54.]);
    d.set(0, &a, &view(7, 1, 4.));
    d.check(q, &small(), [0., 1., 1., 54.]);
    d.set(0, &a, &view(7, 1, 3.));
    let retry = small();
    d.sampler_at(1, low);
    d.refuse(q, &retry, "exceeds physical sampler MaxLOD");
    d.sampler_at(1, clamp);
    d.set(1, &b, &view(5, 4, 3.5));
    d.check(q, &retry, [1., 0.5, 1., 54.]);
    d.set(1, &b, &view(5, 4, 3.));
    d.check(q, &small(), [1., 1., 1., 54.]);

    // Keep b exactly at level three. The 16-texel square footprint on a
    // requests 4 - 0.5. Half of the white mip and half black must survive.
    d.sampler_at(
        1,
        SamplerDesc {
            max_lod: 3.,
            ..clamp
        },
    );
    d.check(q, &draw(1. / 16., 0.875), [0.5, 1., 0., 54.]);
}

fn mixed_uses(q: &Queue, d: &Draw, ib: &Resource, tex: &Resource) {
    let volume = crate::packed_filter::image(q, dim::TEXTURE3D, [2; 3], 1, |_, _, _, _, _| {
        16 << 6 // red = 2
    });
    d.sampler(aniso());
    d.sampler_at(
        1,
        SamplerDesc {
            filter: 0x15,
            mip_lod_bias: 0.,
            max_anisotropy: 1,
            ..state()
        },
    );
    d.set(0, tex, &array(0.));
    d.set(1, tex, &array(0.));
    d.set(2, &volume, &[26, 8, 0x1688, 0, 0, 1]);
    let p = Arc::new(pipeline(VS, MIXED));
    let draw = |p| d.heap_draw(p, ib, words(1, SMALL), &d.target);
    d.check(q, &draw(&p), [0., 1., 2., 7.]);
    d.set(0, tex, &array(3.));
    d.check(q, &draw(&p), [3., 1., 2., 7.]);
    let retry = draw(&p);
    d.set(1, tex, &array(3.));
    d.refuse(q, &retry, "nonzero texture ResourceMinLODClamp");
    d.set(1, tex, &array(0.));
    d.check(q, &retry, [3., 1., 2., 7.]);

    // Older libraries could already carry these two identical packed
    // links. Neither link nor the stage-wide classification proves that
    // a particular lookup reads the minimum. Simulate that old plan.
    let mut old = pipeline(VS, MIXED);
    let Some(NativeBindings::Dxil(rows)) =
        &mut Arc::make_mut(old.ps.as_mut().unwrap()).native_bindings
    else {
        panic!()
    };
    let array_row = |shift| {
        rows.iter()
            .position(|a| {
                a.sampled
                    && a.root_index
                        .is_some_and(|r| r.offset == 0 && r.shift == shift)
            })
            .unwrap()
    };
    let (a, b) = (array_row(0), array_row(16));
    let [state] = &*rows[a].heap_lod_samplers else {
        panic!()
    };
    assert_eq!(
        rows[*state as usize].sampler_lod,
        SamplerLod::DimensionAware
    );
    assert_eq!(
        rows[a].packed_samplers.as_deref(),
        Some(&*rows[a].heap_lod_samplers)
    );
    assert_eq!(rows[a].packed_samplers, rows[b].packed_samplers);
    assert!(rows[b].heap_lod_samplers.is_empty());
    rows[a].heap_lod_samplers = Box::default();
    rows[a].fractional_lod = false;
    let retry = draw(&Arc::new(old));
    d.refuse(q, &retry, "nonzero texture ResourceMinLODClamp");
    d.set(0, tex, &array(0.));
    d.check(q, &retry, [0., 1., 2., 7.]);
}

fn bias_and_level(q: &Queue, d: &Draw, ib: &Resource, tex: &Resource) {
    d.sampler(aniso());
    d.sampler_at(1, aniso());
    let p = Arc::new(pipeline(VS, BIAS));
    let mut w = words(1, 0.125);
    w[6] = 4f32.to_bits();
    let draw = || d.heap_draw(&p, ib, w, &d.target);
    d.set(0, tex, &array(0.));
    d.set(1, tex, &array(0.));
    // Derivatives select level three. The sampler bias applies even to
    // explicit levels, and combines with each signed instruction bias.
    d.check(q, &draw(), [3.75, 3.5, 2.25, 0.]);
    d.set(0, tex, &array(3.625));
    d.set(1, tex, &array(2.037_125));
    d.check(q, &draw(), [3.75, 3.625, 2.25, 2.037_125]);
    d.set(1, tex, &array(0.));
    d.set(0, tex, &array(4.));
    d.check(q, &draw(), [4., 4., 2.25, 0.]);
    d.set(1, tex, &array(2.));
    d.check(q, &draw(), [4., 4., 2.25, 2.]);
    for i in [1, 5] {
        d.sampler_at(
            i,
            SamplerDesc {
                max_lod: 3.,
                ..aniso()
            },
        );
        d.refuse(q, &draw(), "exceeds physical sampler MaxLOD");
        d.sampler_at(i, aniso());
    }

    // The packed path reads integer levels even above sampler MaxLOD.
    // Each red is 2^m in unsigned E5M6. The same state cannot satisfy
    // an ordinary hardware fetch above its maximum.
    let packed = crate::packed_filter::image(q, dim::TEXTURE2D, [8, 8, 2], 4, |_, m, _, _, _| {
        (15 + m) << 6
    });
    let view = |m: f32| [26, 5, 0x1688, 0, 0, 4, 0, 2, 0, m.to_bits()];
    for i in [1, 5] {
        d.sampler_at(
            i,
            SamplerDesc {
                max_lod: 0.,
                ..aniso()
            },
        );
    }
    d.set(0, &packed, &view(1.));
    d.set(1, &packed, &view(2.));
    d.check(q, &draw(), [2., 2., 4., 4.]);
    let retry = draw();
    d.set(1, tex, &array(2.));
    d.refuse(q, &retry, "exceeds physical sampler MaxLOD");
    d.set(1, tex, &array(0.));
    d.check(q, &retry, [2., 2., 0., 0.]);
}

fn excluded(q: &Queue, d: &Draw, ib: &Resource, tex: &Resource) {
    for i in 0..3 {
        d.set(i, tex, &array(0.));
    }
    d.sampler(aniso());
    d.sampler_at(1, aniso());
    let p = Arc::new(pipeline(VS, EXCLUDED));
    let draw = || d.heap_draw(&p, ib, words(1, SMALL), &d.target);
    d.check(q, &draw(), [1., 7., 0., 1.]);
    // Only the query reads slot one. Its mip count survives a late floor.
    // Neither the instruction clamp nor the load on the other two rows
    // acquires permission, even when the query names the same slot.
    let late = draw();
    d.set(1, tex, &array(2.));
    d.check(q, &late, [1., 7., 0., 1.]);
    for i in [0, 2] {
        let retry = draw();
        d.set(i, tex, &array(2.));
        d.refuse(q, &retry, "nonzero texture ResourceMinLODClamp");
        let mut same = words(1, SMALL);
        same[0] = (i as u32) << 16;
        d.refuse(
            q,
            &d.heap_draw(&p, ib, same, &d.target),
            "nonzero texture ResourceMinLODClamp",
        );
        d.set(i, tex, &array(0.));
        d.check(q, &retry, [1., 7., 0., 1.]);
    }
    d.set(1, tex, &array(0.));
    let p = Arc::new(pipeline(VS, VARYING));
    d.sampler_at(0, aniso());
    let draw = || d.heap_draw(&p, ib, words(1, SMALL), &d.target);
    d.check(q, &draw(), [0.; 4]);
    d.set(1, tex, &array(3.));
    d.refuse(q, &draw(), "nonzero texture ResourceMinLODClamp");
}

fn stages(q: &Queue, d: &Draw, ib: &Resource, tex: &Resource) {
    let p = Arc::new(pipeline(VERTEX, FRAGMENT));
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    let draw = |s| d.heap_draw(&p, ib, words(s, 0.125), &d.target);
    d.sampler(aniso());
    d.sampler_at(
        1,
        SamplerDesc {
            max_lod: 3.,
            ..aniso()
        },
    );
    d.set(0, tex, &array(0.));
    d.set(1, tex, &array(0.));
    d.check(q, &draw(5), [0., 1., 2.5, 0.]);
    let late = draw(5);
    d.set(0, tex, &array(4.));
    d.set(1, tex, &array(2.));
    d.check(q, &late, [4., 1., 2.5, 0.]);
    // Only the vertex sampler needs to reach four, even when both
    // stages choose the same ordinal for their sampler row.
    d.check(q, &draw(1), [4., 1., 2.5, 0.]);
    d.sampler(SamplerDesc {
        max_lod: 3.,
        ..aniso()
    });
    d.refuse(q, &draw(1), "exceeds physical sampler MaxLOD");
    d.sampler(aniso());

    // Only the vertex uses this fixed array. Even with matching types
    // the private table must carry 4 - 2 at t1. Reading
    // the absolute minimum there would select original mip six.
    let fixed = super::super::pipeline(
        include_bytes!("../../../fixtures/view_lod.share_vs.dxil"),
        DEPTH,
    );
    let draw = || d.record(&fixed, SMALL, 0);
    let mut view = array(0.);
    view[4..6].copy_from_slice(&[2, 5]);
    d.set(1, tex, &view);
    d.check(q, &draw(), [2., 0., 0., 1.]);
    let late = draw();
    view[9] = 4f32.to_bits();
    d.set(1, tex, &view);
    d.check(q, &late, [4., 0., 0., 1.]);
    // A late 2D view can supply a real one-layer sibling only with
    // zero resource minimum. Retry the same draw at a distinct mip.
    let one = image(q, 1, false);
    let retry = draw();
    d.set(1, &one, &single(3.));
    d.refuse(q, &retry, "incompatible ResourceMinLODClamp sample");
    let mut image = single(0.);
    image[4..6].copy_from_slice(&[5, 2]);
    d.set(1, &one, &image);
    d.check(q, &retry, [5., 0., 0., 1.]);
}

fn compute(q: &Queue, d: &Draw, tex: &Resource) {
    let rs = compute_root();
    let p = Arc::new(ComputePipeline::new(rs.clone(), COMPUTE, "direct compute minima").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let out = buffer(&[GUARD; 6]);
    let record = || {
        write(&out, &[GUARD; 6]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&d.alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(d.heap.gpu_base, d.samplers.gpu_base);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root
            .set_constants(0, 0, &words(5, 0.125))
            .unwrap();
        l.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        l
    };
    let check = |l: &CommandList, a: f32, b: f32| {
        let before = d.slots();
        submit(q, l);
        assert_eq!(d.slots(), before);
        assert_eq!(
            read::<6>(&out),
            [
                GUARD,
                a.to_bits(),
                1f32.to_bits(),
                b.to_bits(),
                7f32.to_bits(),
                GUARD
            ]
        );
    };
    let low = SamplerDesc {
        max_lod: 3.,
        ..aniso()
    };
    // Both IDs must be visible to the closed dispatch.
    d.sampler(low);
    d.sampler(aniso());
    d.set(0, tex, &array(0.));
    d.set(1, tex, &array(0.));
    check(&record(), 0., 2.5);
    let late = record();
    d.set(0, tex, &array(2.));
    d.set(1, tex, &array(4.));
    d.sampler(low);
    rejected(q, &late, "exceeds physical sampler MaxLOD");
    assert_eq!(read::<6>(&out), [GUARD; 6]);
    d.sampler(aniso());
    check(&late, 2., 4.);
    d.set(0, tex, &array(2.037_125));
    d.set(1, tex, &array(3.625));
    check(&record(), 2.037_125, 3.625);
}

pub(super) fn run(q: &Queue) {
    let d = Draw::new();
    let ib = buffer(&[0, 1, 2]);
    gradients(q, &d, &ib);
    let tex = image(q, 2, false);
    mixed_uses(q, &d, &ib, &tex);
    bias_and_level(q, &d, &ib, &tex);
    excluded(q, &d, &ib, &tex);
    stages(q, &d, &ib, &tex);
    compute(q, &d, &tex);
}

#[test]
#[ignore = "focused direct samples and cross-stage readback on Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "direct sample operations").unwrap();
    run(&q);
    converters::assert_no_converters();
}
