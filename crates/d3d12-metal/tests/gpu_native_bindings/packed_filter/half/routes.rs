use super::*;

const END: [u16; 2] = [0x3800, 0x3801];
const MID: f32 = 0.500244140625;

fn entry(h: &DescriptorHeap, i: usize) -> Entry {
    assert!(i < h.count as usize);
    unsafe { (h.cpu_base as *const Entry).add(i).read_unaligned() }
}

pub(crate) fn plane(q: &Queue) -> Box<Resource> {
    upload_bytes(q, dim::TEXTURE2D, [2, 1, 1], 1, 0, 10, |_, _, x, _, _| {
        rgba([END[x as usize], 0x8000, 0xb800 + x as u16, 0x3c00])
    })
}

fn result() -> [u32; 4] {
    [MID, -0., -MID, 1.].map(f32::to_bits)
}

#[test]
#[ignore = "select native and MSC recipes sharing real heaps, then repeat from cache"]
fn both_producers() {
    crate::root_words::mixed::selected_pair(
        "packed_filter::half::routes::both_producers",
        Probe::table_root(),
        include_bytes!("../../../fixtures/packed_filter.pairs.dxil"),
        |rs, code| {
            let q = Queue::new(ListType::Direct, "shared half heaps").unwrap();
            let make = |pin| {
                Arc::new(
                    ComputePipeline::new_with_all_opts(rs.clone(), code, "mixed half", pin, false)
                        .unwrap(),
                )
            };
            let native = make(false);
            let reference = make(true);
            assert_eq!(native.shader.producer, ShaderProducer::NativeDxil);
            assert_eq!(reference.shader.producer, ShaderProducer::Msc);
            let mut p = Probe::with_pipeline(rs.clone(), reference.clone(), false, &[], 3);
            let tex = upload_bytes(&q, dim::TEXTURE2D, [2, 1, 1], 1, 0, 10, |_, _, x, _, _| {
                rgba([
                    END[x as usize],
                    [0x3400, 0x3a00][x as usize],
                    0xb800 + x as u16,
                    0x3c00,
                ])
            });
            let wide = colors_resource(&q, [11., 22.]);
            p.image(2, Some(&tex), &[10, 4, ID, 0, 0, 1]);
            p.image(6, Some(&wide), &[2, 4, ID, 0, 1, 1]);
            p.sampler(0, state());
            p.sampler(1, state());
            let bytes = [
                entry(&p.images, 2),
                entry(&p.samplers, 0),
                entry(&p.samplers, 1),
            ];
            assert!(bytes.iter().all(|b| b[20..] == [0; 4]));
            let mut observed = None;
            for use_native in [false, true, true, false] {
                p.pso = if use_native {
                    native.clone()
                } else {
                    reference.clone()
                };
                let got = p.read(&q, &p.record(1));
                assert_eq!(got[0], got[1]);
                assert_eq!(got[0][1], 0.5f32.to_bits());
                assert_eq!(got[2], [16.5, 0., 0., 1.].map(f32::to_bits));
                if use_native {
                    assert_eq!(got[0], [MID, 0.5, -MID, 1.].map(f32::to_bits));
                } else {
                    assert_eq!(*observed.get_or_insert(got[0]), got[0]);
                }
                assert_eq!(
                    bytes,
                    [
                        entry(&p.images, 2),
                        entry(&p.samplers, 0),
                        entry(&p.samplers, 1)
                    ]
                );
            }
            eprintln!(
                "shared reference midpoint {:?}",
                observed.unwrap().map(f32::from_bits)
            );
            if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
                converters::assert_no_converters();
            }
        },
    );
}

// An authored SM5 token program. No converted high-level shader is
// involved in either admission or the actual sampled bytes.
pub(in crate::packed_filter) fn tokens(dimension: u32) -> Vec<u8> {
    let mut b = Vec::new();
    let mut op = |code, args: &[u32]| legacy::inst(&mut b, code, args);
    op(0x406a, &[]); // raw buffers
    op(90, &[0x106000, 1]); // s1
    op(88 | (dimension << 11), &[0x107000, 2, 0x5555]); // float texture t2
    op(157, &[0x11e000, 0]); // raw u0
    op(104, &[1]); // r0
    op(155, &[1, 1, 1]);
    let uv = match dimension {
        3 => [0.5, 0.5, 0., 0.],
        6 => [1., 0., 0., 0.],
        8 => [0.5, 0.5, 1., 0.],
        _ => unreachable!(),
    };
    let mut args = vec![0x1000f2, 0, 0x4002];
    args.extend(uv.map(f32::to_bits));
    args.extend([0x107e46, 2, 0x106000, 1]);
    if dimension == 8 {
        // sample_d, unit footprint on a 4x4 base. The layer is separate.
        args.extend([
            0x4002,
            0.25f32.to_bits(),
            0,
            0,
            0,
            0x4002,
            0,
            0.25f32.to_bits(),
            0,
            0,
        ]);
        op(73, &args);
    } else {
        args.extend([0x4001, 0]); // sample_l at LOD zero
        op(72, &args);
    }
    op(166, &[0x11e0f2, 0, 0x4001, 0, 0x100e46, 0]);
    op(62, &[]);
    legacy::shader(0x50050, &[], &[], &b)
}

fn token(q: &Queue, shared: bool) {
    let mut p = Probe::with_producer(&tokens(3), &[], 1, ShaderProducer::NativeDxbc);
    let Some(NativeBindings::Dxbc(rows)) = &p.pso.shader.native_bindings else {
        panic!()
    };
    assert!(rows
        .iter()
        .any(|b| b.class == Class::Srv && b.filter_samplers == Some(2)));
    let tex = plane(q);
    p.image(2, Some(&tex), &[10, 4, ID, 0, 0, 1]);
    p.sampler(1, state());
    let before = [entry(&p.images, 2), entry(&p.samplers, 1)];
    assert_eq!(before[0][20..] == [0; 4], shared);
    assert_eq!(before[1][20..] == [0; 4], shared);
    assert_eq!(p.read(q, &p.record(1)), [result()]);
    assert_eq!(before, [entry(&p.images, 2), entry(&p.samplers, 1)]);
    if shared {
        return;
    }
    // A prior table has no positive sample links. Its actual unmodified
    // point path remains usable, but it cannot promise weighted precision.
    let shader = &mut Arc::get_mut(&mut p.pso).unwrap().shader;
    let Some(NativeBindings::Dxbc(rows)) = &mut Arc::make_mut(shader).native_bindings else {
        panic!()
    };
    for b in rows {
        b.filter_samplers = None;
    }
    p.reject(q, &p.record(1), "rebuilt native library");
}

fn token_layers(q: &Queue) {
    let image = upload_bytes(
        q,
        dim::TEXTURE2D,
        [4, 4, 6],
        2,
        0,
        10,
        |layer, mip, x, _, _| {
            if mip == 1 && layer <= 1 {
                rgba([
                    END[x as usize],
                    0x8000,
                    0xb800 + x as u16,
                    if layer == 0 { 0 } else { 0x3c00 },
                ])
            } else {
                rgba([0x7e00; 4])
            }
        },
    );
    for dim in [6, 8] {
        let p = Probe::with_producer(&tokens(dim), &[], 1, ShaderProducer::NativeDxbc);
        p.image(
            2,
            Some(&image),
            if dim == 6 {
                &[10, 9, ID, 0, 0, 2]
            } else {
                &[10, 5, ID, 0, 0, 2, 0, 6]
            },
        );
        p.sampler(
            1,
            SamplerDesc {
                mip_lod_bias: 1.,
                ..state()
            },
        );
        let mut expected = result();
        if dim == 6 {
            expected[3] = 0;
        }
        assert_eq!(p.read(q, &p.record(1)), [expected]);
        p.sampler(1, state());
        assert!(p.read(q, &p.record(1))[0]
            .map(f32::from_bits)
            .iter()
            .all(|v| v.is_nan()));
    }
}

fn cubes(q: &Queue, shared: bool) {
    // Faces are constant. At a positive corner the missing tap is
    // divided among +X,+Y,+Z. A very small remainder survives exact
    // cancellation. At the negative corner all three signs reverse.
    let face = |i: u32| {
        let mut v = match (i % 6) / 2 {
            0 => [0x7bff, 0x3800, 0x8000, 0xfc00],
            1 => [0xfbff, 0x3801, 0x8000, 0x7c00],
            _ => [1, 0x3801, 0x8000, 0x3c00],
        };
        if i % 2 == 1 {
            v[0] ^= 0x8000;
        }
        if i >= 6 {
            v.swap(0, 1);
        }
        v
    };
    let tex = upload_bytes(q, dim::TEXTURE2D, [2, 2, 12], 1, 0, 10, |f, _, _, _, _| {
        rgba(face(f))
    });
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
            root(RootDescriptorKind::Srv, 2),
            root(RootDescriptorKind::Uav, 0),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
        ],
        vec![StaticSampler {
            shader_register: 1,
            filter: 0x15,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            max_lod: f32::MAX,
            ..Default::default()
        }],
    );
    let code = include_bytes!("../../../fixtures/cube_precision.cs.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), code, "half cube corners").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let images = srv::new(2, true, "half cube and array").unwrap();
    let states = sam::new(1, true, "cube sampler").unwrap();
    unsafe {
        srv::write_srv(
            images.cpu_base,
            Some(&tex),
            Some(&desc(&[10, 9, ID, 0, 0, 1])),
        )
        .unwrap();
        srv::write_srv(
            images.cpu_base + 24,
            Some(&tex),
            Some(&desc(&[10, 10, ID, 0, 0, 1, 0, 2])),
        )
        .unwrap();
        sam::write(states.cpu_base, &state()).unwrap();
    }
    let before = [entry(&images, 0), entry(&images, 1), entry(&states, 0)];
    assert_eq!(before[0][20..] == [0; 4], shared);
    let rays = [
        [1f32, 1., 1., 1., 0.],
        [-1., -1., -1., 1., 0.],
        [1., 0., 1., 1., 0.],
    ];
    let input = buffer(
        &rays
            .as_flattened()
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>(),
    );
    let out = buffer(&[GUARD; 26]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    l.set_compute_pipeline(p);
    l.set_descriptor_heaps(images.gpu_base, states.gpu_base);
    l.compute_root.set_root_signature(rs).unwrap();
    l.compute_root.set_table(0, images.gpu_base).unwrap();
    l.compute_root.set_descriptor(1, input.gpu_va).unwrap();
    l.compute_root.set_descriptor(2, out.gpu_va).unwrap();
    l.compute_root.set_table(3, states.gpu_base).unwrap();
    l.dispatch(3, 1, 1).unwrap();
    l.close().unwrap();
    submit(q, &l);
    let got = read::<26>(&out);
    assert_eq!([got[0], got[25]], [GUARD; 2]);
    for (i, faces) in [&[0, 2, 4][..], &[1, 3, 5][..], &[0, 4][..]]
        .iter()
        .enumerate()
    {
        for layer in 0..2 {
            let start = 1 + 8 * i + 4 * layer;
            let taps: Vec<_> = faces
                .iter()
                .map(|f| (face(*f + 6 * layer as u32), 1))
                .collect();
            oracle::expect(got[start..start + 4].try_into().unwrap(), &taps);
        }
    }
    assert_eq!(
        before,
        [entry(&images, 0), entry(&images, 1), entry(&states, 0)]
    );
}

fn indexed(q: &Queue) {
    let code = include_bytes!("../../../fixtures/packed_filter.indexed.dxil");
    let mut p = Probe::new(code, &[[0.; 4]], 2);
    let tex = plane(q);
    let cpu = srv::new(1, false, "repeated half publication").unwrap();
    unsafe {
        srv::write_srv(cpu.cpu_base, Some(&tex), Some(&desc(&[10, 4, ID, 0, 0, 1]))).unwrap();
        for i in [0, 2] {
            srv::copy(p.images.cpu_base + i * 24, cpu.cpu_base, 1);
        }
    }
    p.image(3, None, &[10, 4, ID, 0, 0, 1]);
    p.sampler(0, state());
    let load = [0.5, -0., -0.5, 1.].map(f32::to_bits);
    let args = buffer(&[1, 1, 1]);
    let before = [
        entry(&p.images, 0),
        entry(&p.images, 2),
        entry(&p.samplers, 0),
    ];
    for indirect in [None, Some(&args)] {
        write(&p.inputs, &[0]);
        assert_eq!(p.read(q, &p.dispatch(1, indirect)), [load, result()]);

        // A corrupt destination must not invalidate a different copy
        // of the very same publication. Only a real selection faults.
        let bad = p.dispatch(1, indirect);
        let mut edited = before[1];
        edited[20] ^= 1;
        put(&p.images, 2, edited);
        write(&p.inputs, &[1]);
        assert_eq!(p.read(q, &p.dispatch(1, indirect)), [load, [0; 4]]);
        write(&p.inputs, &[0]);
        q.try_submit(&[&bad.cb]).unwrap();
        q.wait_idle();
        let e = q.take_submission_error().expect("selected corrupt slot");
        assert!(e.contains("recorded write"), "{e}");
        put(&p.images, 2, before[1]);
    }
    // Keep both recordings live. A directory cached for a new plan
    // cannot grant the old plan permission to filter a half image.
    let current = p.record(1);
    p.pso = Arc::new(ComputePipeline::new(p.rs.clone(), code, "older sample plan").unwrap());
    let shader = &mut Arc::get_mut(&mut p.pso).unwrap().shader;
    let Some(NativeBindings::Dxil(rows)) = &mut Arc::make_mut(shader).native_bindings else {
        panic!()
    };
    for a in rows {
        a.float16_filter = false;
        a.fractional_lod = false;
    }
    write(&p.inputs, &[1]);
    assert_eq!(p.read(q, &p.record(1)), [load, [0; 4]]);
    write(&p.inputs, &[0]);
    let old = p.record(1);
    q.try_submit(&[&current.cb, &old.cb]).unwrap();
    q.wait_idle();
    let e = q
        .take_submission_error()
        .expect("old plan selected the half image");
    assert!(e.contains("rebuilt native library"), "{e}");
    assert_eq!(
        before,
        [
            entry(&p.images, 0),
            entry(&p.images, 2),
            entry(&p.samplers, 0)
        ]
    );
}

// Without managed writes the directory follows the ordinary root for
// every element, including the sampled suffix of the loaded range.
fn dense(q: &Queue) {
    let code = include_bytes!("../../../fixtures/packed_filter.indexed.dxil");
    let mut p = Probe::new(code, &[[0.; 4]], 2);
    p.images = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 7, true, "dense half array").unwrap();
    let tex = plane(q);
    let half = views::srv_entry(Some(&tex), Some(&desc(&[10, 4, ID, 0, 0, 1]))).unwrap();
    let other = colors_resource(q, [11., 22.]);
    let wide = views::srv_entry(Some(&other), Some(&desc(&[2, 4, ID, 0, 1, 1]))).unwrap();
    for (i, slot) in [wide, half, half, wide].into_iter().enumerate() {
        put(&p.images, i, slot);
    }
    p.sampler(0, state());
    let args = buffer(&[1, 1, 1]);
    for indirect in [None, Some(&args)] {
        let l = p.dispatch(1, indirect);
        write(&p.inputs, &[4]);
        assert_eq!(
            p.read(q, &l),
            [[0.5, -0., -0.5, 1.].map(f32::to_bits), result()]
        );
        let l = p.dispatch(1, indirect);
        write(&p.inputs, &[9]);
        assert_eq!(
            p.read(q, &l),
            [
                [0.5, -0., -0.5, 1.].map(f32::to_bits),
                [16.5, 0., 0., 1.].map(f32::to_bits),
            ]
        );
        // No sparse exemption. Even an unselected hole is an error.
        let l = p.dispatch(1, indirect);
        put(&p.images, 0, [0; 24]);
        p.reject(q, &l, "unproven null in checked SRV range");
        put(&p.images, 0, wide);
        assert_eq!(entry(&p.images, 2), half);
    }
}

fn projected(q: &Queue) {
    let p = Probe::new(
        include_bytes!("../../../fixtures/packed_filter.projected.dxil"),
        &[],
        1,
    );
    let tex = upload_bytes(
        q,
        dim::TEXTURE2D,
        [2, 4, 1],
        3,
        resource_flags::ALLOW_UNORDERED_ACCESS,
        10,
        |_, mip, _, y, _| {
            if mip == 1 {
                rgba([END[y as usize], 0x8000, 0xb800 + y as u16, 0x3c00])
            } else {
                rgba([0x7e00; 4])
            }
        },
    );
    p.image(2, Some(&tex), &[10, 4, 0x1681, 0, 0, 3]);
    p.sampler(0, state());
    let target = |mip| unsafe {
        srv::write_uav(
            p.images.cpu_base + 24 * 5,
            Some(&tex),
            None,
            Some(&desc(&[10, 4, mip, 0])),
        )
        .unwrap()
    };
    // The checked sibling has a different physical ID and origin.
    // Its mapping, precision, and sampler must survive the projection.
    target(2);
    let mut expected = result();
    expected.swap(0, 1);
    assert_eq!(p.read(q, &p.record(1)), [expected]);
    let l = p.record(1);
    target(1);
    p.reject(q, &l, "overlapping texture mip");
}

fn late(q: &Queue, shared: bool) {
    let tex = plane(q);
    let other = colors_resource(q, [11., 22.]);
    let args = buffer(&[1, 1, 1]);
    for direct in [false, true] {
        let code: &[u8] = if direct {
            include_bytes!("../../../fixtures/packed_filter.direct.dxil")
        } else {
            include_bytes!("../../../fixtures/packed_filter.pairs.dxil")
        };
        let mut p = Probe::new(code, &[], if direct { 1 } else { 3 });
        let half = [10, 4, ID, 0, 0, 1];
        let wide = [2, 4, ID, 0, 1, 1];
        p.image(2, Some(&other), &wide);
        p.image(6, Some(&other), &wide);
        let nearest = SamplerDesc {
            filter: 0,
            ..state()
        };
        p.sampler(0, nearest);
        p.sampler(1, state());
        // Publish both IDs before recording even on the direct path.
        views::sampler_entry(&state()).unwrap();
        for indirect in [false, true] {
            let record = || p.dispatch(1, indirect.then_some(&args));
            let l = record();
            p.sampler(0, state());
            p.image(2, Some(&tex), &half);
            let before = [entry(&p.images, 2), entry(&p.samplers, 0)];
            assert_eq!(before[0][20..] == [0; 4], shared);
            if shared && direct {
                p.reject(q, &l, "checked native image and sampler metadata");
            } else {
                let got = p.read(q, &l);
                assert_eq!(got[0], result());
                if !direct {
                    assert_eq!(got[1], result());
                    assert_eq!(got[2], [16.5, 0., 0., 1.].map(f32::to_bits));
                }
                let l = record();
                corrupt(&p, q, &l, &p.images, 2, 20);
                corrupt(&p, q, &l, &p.samplers, 0, 8);
                assert_eq!(p.read(q, &l)[0], result());
            }
            assert_eq!(before, [entry(&p.images, 2), entry(&p.samplers, 0)]);
            let l = record();
            p.sampler(0, nearest);
            assert_eq!(
                p.read(q, &l)[0],
                [0.50048828125, -0., -0.50048828125, 1.].map(f32::to_bits)
            );
            let l = record();
            p.image(2, Some(&other), &wide);
            assert_eq!(p.read(q, &l)[0], [22., 0., 0., 1.].map(f32::to_bits));
            let l = record();
            p.image(2, None, &half);
            assert_eq!(p.read(q, &l)[0], [0; 4]);
        }
        if !shared {
            p.image(2, Some(&tex), &half);
            p.sampler(0, state());
            let shader = &mut Arc::get_mut(&mut p.pso).unwrap().shader;
            let Some(NativeBindings::Dxil(rows)) = &mut Arc::make_mut(shader).native_bindings
            else {
                panic!()
            };
            for a in rows {
                a.float16_filter = false;
                a.fractional_lod = false;
            }
            p.reject(q, &p.record(1), "rebuilt native library");
        }
    }
}

pub(super) fn run(q: &Queue, shared: bool) {
    token(q, shared);
    token_layers(q);
    cubes(q, shared);
    late(q, shared);
    crate::view_lod::half_floor(q);
    indexed(q);
    dense(q);
    let cube = upload_bytes(q, dim::TEXTURE2D, [2, 2, 6], 1, 0, 10, |_, _, x, _, _| {
        rgba([END[x as usize], 0, 0xb800 + x as u16, 0x3c00])
    });
    crate::cube::indexed::half(q, cube);
    projected(q);
    crate::indexed_draw::half(q, &plane(q));
}
