//! A dimension query and a sample can resolve to the same final view.
//! Their permissions, and even their root selectors, are independent.
use super::*;
use dxil_metal::native_dxil as il;

const PAIR: &[u8] = include_bytes!("../../../fixtures/heap_dimensions.query_sample.dxil");
const RANGE: &[u8] = include_bytes!("../../../fixtures/heap_dimensions.query_range.dxil");
const LOAD: &[u8] = include_bytes!("../../../fixtures/heap_dimensions.query_load.dxil");
const VARYING: &[u8] = include_bytes!("../../../fixtures/heap_dimensions.query_varying.dxil");

pub(super) fn programs(mut compile: impl FnMut(&str)) {
    let rs = root();
    let opts = CompileOptions::default();
    for blob in [PAIR, RANGE, LOAD, VARYING] {
        assert!(dxil_metal::dxbc::verify_checksum(blob));
        let request = CompileRequest::new(blob, Some(&rs), &opts);
        let optimized = il::translate(&request).unwrap();
        for t in [&optimized, &il::translate_unoptimized(&request).unwrap()] {
            let query = t
                .access
                .iter()
                .find(|a| a.class == Class::Srv && !a.sampled)
                .unwrap();
            assert!(query.read && query.heap_lod_samplers.is_empty());
            assert_eq!(query.texel_load, blob == LOAD);
            assert_eq!(query.nonuniform, blob == VARYING);
            let samples: Vec<_> = t.access.iter().filter(|a| a.sampled).collect();
            assert_eq!(samples.len(), usize::from(blob == PAIR));
            if blob == PAIR {
                let sample = samples[0];
                assert!(sample.read && !sample.texel_load);
                assert_ne!(sample.index_value, query.index_value);
                assert_eq!(query.root_index.as_ref().unwrap().shift, 0);
                assert_eq!(sample.root_index.as_ref().unwrap().shift, 16);
                let [sampler] = &*sample.heap_lod_samplers else {
                    panic!()
                };
                assert_eq!(t.access[*sampler as usize].class, Class::Sampler);
            } else if blob == RANGE {
                assert_eq!(query.count, Some(3));
                assert!(query.root_index.is_none());
            }
            assert_eq!(
                t.msl.matches(".w = t.tex.get_num_mip_levels()").count(),
                1 + samples.len()
            );
            assert_eq!(
                t.msl
                    .matches("pf_requested = pf_max(as_type<float>(uint(t.meta)), pf_min(pf_hi, pf_requested))")
                    .count(),
                samples.len()
            );
        }
        compile(&optimized.msl);
    }
}

#[test]
fn query_and_texel_uses_stay_distinct() {
    programs(|_| {});
}

fn select(query: u32, sample: u32, scale: f32) -> [u32; 8] {
    let mut w = words(5, scale);
    w[0] = query | (sample << 16);
    w[3] = 0.75f32.to_bits();
    w
}

fn paired(q: &Queue, d: &Draw, ib: &Resource) {
    let p = Arc::new(pipeline(VS, PAIR));
    let two = image(q, 2, false);
    let draw = |a, b| d.heap_draw(&p, ib, select(a, b, SMALL), &d.target);
    let low = SamplerDesc {
        max_lod: 2.,
        ..aniso()
    };
    d.sampler(low);
    d.set(0, &two, &array(0.));
    d.set(1, &two, &array(2.));
    d.check(q, &draw(0, 1), [7., 2., 2., 1.]);

    // A late query view exposes four levels and just one slice. Its
    // minimum can exceed the other selection's sampler maximum. The
    // queried layer count also changes the actual sampled layer.
    let late = draw(0, 1);
    let mut subset = array(3.);
    subset[5] = 4;
    subset[7] = 1;
    d.set(0, &two, &subset);
    d.check(q, &late, [4., 1., 2., 0.]);
    d.check(q, &draw(1, 1), [7., 2., 2., 1.]);

    // Alias the selectors. The query cannot authorize an unreachable
    // sample or a cached sample that lacks per-operation links.
    d.sampler(aniso());
    let retry = draw(0, 0);
    d.sampler(low);
    d.refuse(q, &retry, "exceeds physical sampler MaxLOD");
    d.sampler(aniso());
    d.check(q, &retry, [4., 1., 3., 0.]);
    let mut old = pipeline(VS, PAIR);
    let Some(NativeBindings::Dxil(rows)) =
        &mut Arc::make_mut(old.ps.as_mut().unwrap()).native_bindings
    else {
        panic!()
    };
    let sample = rows.iter_mut().find(|a| a.sampled).unwrap();
    sample.heap_lod_samplers = Box::default();
    sample.fractional_lod = false;
    let old = Arc::new(old);
    let recorded = d.heap_draw(&old, ib, select(0, 0, SMALL), &d.target);
    d.refuse(q, &recorded, "nonzero texture ResourceMinLODClamp");
    d.set(0, &two, &array(0.));
    d.check(q, &recorded, [7., 2., 0., 1.]);

    // A texel load on the query handle or in a different stage still
    // requires its own integer availability semantics.
    for (vs, ps, expected) in [
        (VS, LOAD, [7., 2., 0., 0.]),
        (LOAD_VS, PAIR, [7., 2., 2., 1.]),
    ] {
        let p = Arc::new(pipeline(vs, ps));
        let l = d.heap_draw(&p, ib, select(0, 1, SMALL), &d.target);
        for minimum in [2., 0.25] {
            d.set(0, &two, &array(minimum));
            d.refuse(q, &l, "nonzero texture ResourceMinLODClamp");
        }
        d.set(0, &two, &array(0.));
        d.check(q, &l, expected);
    }
}

fn range(q: &Queue, d: &Draw, ib: &Resource) {
    let p = Arc::new(pipeline(VS, RANGE));
    let one = image(q, 1, false);
    let two = image(q, 2, false);
    let uint = texture(42, 1, 2, 0);
    for i in 0..3 {
        d.set(i, &one, &single(2.));
    }
    let draw = |mip, target| {
        let mut w = words(5, SMALL);
        w[0] = 4; // 4 % 3 selects slot one. Admission must check all three.
        w[2] = mip;
        d.heap_draw(&p, ib, w, target)
    };
    // §22.4.14 permits ordinary dimensions at a clamped-off level.
    // Only the count there is portable. The remaining cases check
    // defined dimensions, including zero for levels outside the view.
    for (mip, n) in [(0, 64.), (2, 16.), (6, 1.), (7, 0.), (u32::MAX, 0.)] {
        d.check(q, &draw(mip, &d.target), [n, n, 7., 1.]);
    }
    d.refuse(q, &draw(2, &one), "overlap");
    let retry = draw(2, &d.target);
    // Even an unselected slot needs an exact, compatible, live view.
    unsafe { ((d.heap.cpu_base + 16) as *mut u32).write_unaligned(3f32.to_bits()) };
    d.refuse(q, &retry, "disagree with the recorded write");
    d.set(0, &one, &single(2.));
    descriptor::bump_desc_heap_range(d.heap.cpu_base, 24);
    d.refuse(q, &retry, "exact managed texture");
    d.set(0, &two, &array(2.));
    d.refuse(q, &retry, "matching sampleable");
    d.set(0, &uint, &[42, 4, 0x1688, 0, 0, 2, 0, 1f32.to_bits()]);
    d.refuse(q, &retry, "incompatible numeric format");
    for minimum in [-1., 6f32.next_up(), 7., f32::INFINITY, f32::NAN] {
        d.set(0, &one, &single(minimum));
        d.refuse(q, &retry, "ResourceMinLODClamp");
    }
    let mut shifted = single(2.);
    shifted[4] = 1;
    shifted[5] = 6;
    d.set(0, &one, &shifted);
    d.refuse(q, &retry, "mip-zero view");
    // The selected level two is still available at a minimum of 2.75.
    // Its dimensions and the full count are both required (§22.4.14).
    d.set(0, &one, &single(2.75));
    d.set(1, &one, &single(2.75));
    d.check(q, &retry, [16., 16., 7., 1.]);

    // With no sampler links there is no linked sample stage check to
    // rely on. The query needs its own matching fragment reflection.
    for stage in [true, false] {
        let mut bad = pipeline(VS, RANGE);
        let ps = Arc::make_mut(bad.ps.as_mut().unwrap());
        if stage {
            ps.reflection.stage = bad.vs.reflection.stage;
        } else {
            ps.reflection.info = bad.vs.reflection.info.clone();
        }
        let l = d.heap_draw(&Arc::new(bad), ib, words(5, SMALL), &d.target);
        d.refuse(q, &l, "nonzero texture ResourceMinLODClamp");
    }

    let varying = Arc::new(pipeline(VS, VARYING));
    let l = d.heap_draw(&varying, ib, words(5, SMALL), &d.target);
    d.refuse(q, &l, "nonzero texture ResourceMinLODClamp");
    d.set(0, &one, &single(0.));
    d.set(1, &one, &single(0.));
    d.check(q, &l, [7., 0., 0., 1.]);
}

fn compressed(q: &Queue, d: &Draw, ib: &Resource) {
    let p = Arc::new(pipeline(VS, PAIR));
    let image = links::bc7(q, 1024, 128, 5, |mip| match mip {
        0 => (127, 0),
        2 => (0, 255),
        4 => (127, 255),
        _ => (0, 0),
    });
    d.sampler(SamplerDesc {
        mip_lod_bias: -1.4,
        max_anisotropy: 4,
        ..aniso()
    });
    let set = |floor: f32| {
        d.set(
            0,
            &image,
            &[99, 5, 0x1688, 0, 0, 5, 0, 1, 0, floor.to_bits()],
        )
    };
    let draw = || d.heap_draw(&p, ib, select(0, 0, 1. / 1024.), &d.target);
    set(0.);
    d.check(q, &draw(), [5., 1., 1., 0.]);
    let late = draw();
    set(2.);
    d.check(q, &late, [5., 1., 0., 1.]);
    set(2.25);
    d.check(q, &draw(), [5., 1., 0., 0.75]);
    set(4.);
    d.check(q, &draw(), [5., 1., 1., 1.]);
}

fn fractional(q: &Queue, d: &Draw, ib: &Resource) {
    // BC5 selects endpoint zero in both channels. The first two levels
    // span red [0,1], so the off-grid minimum must survive bit for bit.
    // Query and sample can select the same one-layer array.
    let image = links::compressed_mips(q, 83, 128, 64, 5, |mip| {
        [if mip == 1 { 255 } else { 0 }, 0, 0, 0]
    });
    let set = |i, f: f32| d.set(i, &image, &[83, 5, 0x1688, 0, 0, 5, 0, 1, 0, f.to_bits()]);
    d.sampler(SamplerDesc {
        address: [1; 3],
        mip_lod_bias: -1.4,
        max_anisotropy: 4,
        ..aniso()
    });
    let record = |p, sample| d.heap_draw(p, ib, select(0, sample, 1. / 128.), &d.target);
    let p = Arc::new(pipeline(VS, PAIR));
    set(0, 1.);
    for f in [
        0.037_125,
        0.078_321,
        0.5f32.next_down(),
        f32::MIN_POSITIVE,
        0.,
    ] {
        let late = record(&p, 0);
        set(0, f);
        d.check(q, &late, [5., 1., f, 1.]);
    }

    // A subnormal cannot change which dimensions are defined. The
    // sampled path must still refuse it when the selectors coincide.
    set(0, f32::from_bits(1));
    set(1, 1.);
    d.check(q, &record(&p, 1), [5., 1., 1., 1.]);
    let retry = record(&p, 0);
    d.refuse(q, &retry, "sampled subnormal");
    set(0, f32::MIN_POSITIVE);
    d.check(q, &retry, [5., 1., f32::MIN_POSITIVE, 1.]);

    // The previous emitter had sampler links and the half filter but
    // could only apply integral image minima. The query can see the
    // fraction independently. Aliasing its slot still needs sample proof.
    let mut old = pipeline(VS, PAIR);
    let Some(NativeBindings::Dxil(rows)) =
        &mut Arc::make_mut(old.ps.as_mut().unwrap()).native_bindings
    else {
        panic!()
    };
    let sample = rows.iter_mut().find(|a| a.sampled).unwrap();
    assert!(sample.fractional_lod && sample.float16_filter);
    assert!(!sample.heap_lod_samplers.is_empty());
    sample.fractional_lod = false;
    let old = Arc::new(old);
    set(0, 0.25);
    d.check(q, &record(&old, 1), [5., 1., 1., 1.]);
    let retry = record(&old, 0);
    d.refuse(q, &retry, "requires a rebuilt native library");
    set(0, 1.);
    d.check(q, &retry, [5., 1., 1., 1.]);
}

pub(super) fn run(q: &Queue) {
    let d = Draw::new();
    let ib = buffer(&[0, 1, 2]);
    range(q, &d, &ib);
    paired(q, &d, &ib);
    compressed(q, &d, &ib);
    fractional(q, &d, &ib);
}

#[test]
#[ignore = "focused direct heap dimension and sample readbacks on Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "heap dimension queries").unwrap();
    run(&q);
    converters::assert_no_converters();
}
