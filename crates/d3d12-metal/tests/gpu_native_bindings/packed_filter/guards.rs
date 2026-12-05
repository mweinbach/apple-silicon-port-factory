//! Exercise both private forms of a sampled descriptor. The indexed
//! directory can be shared within one submission only with the same
//! admissible slots. The mip sibling has a new ID and level zero.
use super::*;

fn indexed(q: &Queue) {
    let p = Probe::new(
        include_bytes!("../../fixtures/packed_filter.indexed.dxil"),
        &[[0.; 4]],
        2,
    );
    let Some(NativeBindings::Dxil(rows)) = &p.pso.shader.native_bindings else {
        panic!()
    };
    let mut starts: Vec<_> = rows
        .iter()
        .filter(|r| r.guarded_texture)
        .map(|r| (r.register, r.count, r.sampled))
        .collect();
    starts.sort();
    assert_eq!(starts, [(0, Some(4), false), (2, Some(2), true)]);

    let other = colors_resource(q, [11., 22.]);
    let packed = image(q, dim::TEXTURE2D, [1, 2, 1], 1, |_, _, _, y, _| {
        [LOW, HIGH][y as usize]
    });
    // Copy the same publication to the load-only prefix and the sampled
    // suffix. Reusing the first slot's view proof for both would be unsafe.
    let cpu = srv::new(1, false, "repeated publication").unwrap();
    unsafe {
        srv::write_srv(
            cpu.cpu_base,
            Some(&other),
            Some(&desc(&[2, 4, ID, 0, 1, 1])),
        )
        .unwrap();
        for i in [0, 2] {
            srv::copy(p.images.cpu_base + 24 * i, cpu.cpu_base, 1);
        }
    }
    p.image(3, Some(&packed), &[26, 4, ID, 0, 0, 1]);
    p.sampler(0, state());
    p.sampler(
        1,
        SamplerDesc {
            filter: 0x10,
            mip_lod_bias: 0.25,
            ..state()
        },
    );
    let ordinary = p.record(1);
    let mixed = p.dispatch_at(1, None, 1);
    let load = bits([11., 0., 0., 1.]);
    write(&p.inputs, &[1]);
    // Slot one is absent. Slot two is incompatible with the selected
    // mixed sampler, but neither of those slots is used here.
    assert_eq!(
        p.read(q, &mixed),
        [load, bits(blend(color(LOW), color(HIGH), 0.5))]
    );
    write(&p.inputs, &[0]);
    assert_eq!(p.read(q, &ordinary), [load, bits([16.5, 0., 0., 1.])]);

    // Same range, same shader, different sampler tables in one batch.
    // Only the second dispatch must fail, via its ordered GPU report.
    let ordinary = p.record(1);
    let mixed = p.dispatch_at(1, None, 1);
    q.try_submit(&[&ordinary.cb, &mixed.cb]).unwrap();
    q.wait_idle();
    let e = q
        .take_submission_error()
        .expect("the second dispatch selected slot two");
    assert!(e.contains("native sampler limits"), "{e}");
    let mixed = p.dispatch_at(1, None, 1);
    p.sampler(1, state());
    assert_eq!(p.read(q, &mixed), [load, bits([16.5, 0., 0., 1.])]);
}

fn projected(q: &Queue) {
    let p = Probe::new(
        include_bytes!("../../fixtures/packed_filter.projected.dxil"),
        &[],
        1,
    );
    let Some(NativeBindings::Dxil(rows)) = &p.pso.shader.native_bindings else {
        panic!()
    };
    assert!(dxil_metal::native_dxil::mip::contract(rows)
        .unwrap()
        .is_some());
    let tex = upload(
        q,
        dim::TEXTURE2D,
        [2, 4, 1],
        3,
        resource_flags::ALLOW_UNORDERED_ACCESS,
        |_, m, _, y, _| if m == 1 { [LOW, HIGH][y as usize] } else { NAN },
    );
    p.image(2, Some(&tex), &[26, 4, 0x1681, 0, 0, 3]);
    let target = |m| unsafe {
        srv::write_uav(
            p.images.cpu_base + 24 * 5,
            Some(&tex),
            None,
            Some(&desc(&[26, 4, m, 0])),
        )
        .unwrap()
    };
    target(2);
    p.sampler(0, state());
    let l = p.record(1);
    let mut expected = bits(blend(color(LOW), color(HIGH), 0.5));
    expected.swap(0, 1);
    assert_eq!(p.read(q, &l), [expected]);
    let l = p.record(1);
    target(1);
    p.reject(q, &l, "overlapping texture mip");
}

pub(super) fn run(q: &Queue) {
    indexed(q);
    projected(q);
}
