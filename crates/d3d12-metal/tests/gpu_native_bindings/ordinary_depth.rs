//! The same four-channel shader must see single-channel defaults on color and depth
//! storage. Native submissions populate slots after closing the command list.
use super::*;
use objc2_metal::{MTLPixelFormat, MTLTextureType};

const SHADER: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/ordinary_depth.dxil");
const DEPTH: u32 = resource_flags::ALLOW_DEPTH_STENCIL;

#[path = "ordinary_depth/replay.rs"]
mod replay;

fn pipeline() -> (Arc<RootSignature>, Arc<ComputePipeline>) {
    let mut samplers: Vec<_> = [(3, 0), (4, 2), (4, 0)]
        .into_iter()
        .enumerate()
        .map(|(i, (address, border_color))| StaticSampler {
            shader_register: i as u32,
            address_u: address,
            address_v: address,
            address_w: address,
            border_color,
            ..Default::default()
        })
        .collect();
    samplers.push(StaticSampler {
        shader_register: 3,
        filter: 0x94,       // linear comparison, nearest mip
        comparison_func: 2, // LESS
        ..Default::default()
    });
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 3, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ],
        samplers,
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "ordinary depth").unwrap());
    (rs, p)
}

pub(super) fn run(q: &Queue) {
    exercise(q, None);
}

fn exercise(q: &Queue, record_case: Option<&str>) {
    let record = record_case.is_some();
    let (rs, p) = pipeline();
    assert_eq!(
        p.shader.producer,
        if record {
            ShaderProducer::Msc
        } else {
            ShaderProducer::NativeDxil
        }
    );
    let color = texture(41, 1, 2, 0);
    let depth = texture(39, 1, 2, DEPTH);
    let short = texture(53, 1, 2, DEPTH);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "ordinary depth").unwrap();
    let mut data = [0u32; 192];
    data[..4].copy_from_slice(&[0.125, 0.375, 0.25, 0.5].map(f32::to_bits));
    data[64..68].copy_from_slice(&[0.625, 0.875, 0.75, 1.].map(f32::to_bits));
    data[128..130].copy_from_slice(&[0.25, 0.75].map(f32::to_bits));
    let src = buffer(&data);
    let mut packed = [0u32; 192];
    packed[0] = pack(&data[..2]);
    packed[1] = pack(&data[2..4]);
    packed[64] = pack(&data[64..66]);
    packed[65] = pack(&data[66..68]);
    packed[128] = pack(&data[128..130]);
    let src16 = buffer(&packed);
    let out = buffer(&[GUARD; 65]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    for (case, image) in [
        ("color", Some(&color)),
        ("depth", Some(&depth)),
        ("d16", Some(&short)),
        ("null", None),
    ] {
        if record_case.is_some_and(|name| name != case) {
            continue;
        }
        let (fmt, upload) = if case == "d16" {
            (56, &src16)
        } else {
            (41, &src)
        };
        let is_depth = matches!(case, "depth" | "d16");
        write(&out, &[GUARD; 65]);
        list.begin(&alloc).unwrap();
        if let Some(r) = image {
            for level in 0..2 {
                list.copy_texture_region(
                    CopyLoc::Subresource(r, level),
                    [0; 3],
                    CopyLoc::Footprint(
                        upload,
                        PlacedFootprint {
                            format: fmt,
                            offset: u64::from(level) * 512,
                            ..footprint(4 >> level, 2 >> level)
                        },
                    ),
                    None,
                )
                .unwrap();
            }
            list.barrier();
        }
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        let srv =
            |mip| views::srv_entry(image, Some(&desc(&[fmt, 4, 0x1688, 0, mip, 2 - mip]))).unwrap();
        let bind = || {
            put(&heap, 0, srv(0));
            put(&heap, 1, srv(1));
            // Bind the same depth ID for ordinary and comparison filtering.
            put(&heap, 2, if is_depth { srv(0) } else { NULL });
        };
        if record {
            // The recorder snapshots descriptors at dispatch and rechecks them on submission.
            bind();
        }
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        if !record {
            bind();
            if is_depth {
                negatives(q, &list, &heap, image.unwrap(), fmt, srv(0));
                assert_eq!(read::<65>(&out), [GUARD; 65]);
                put(&heap, 0, srv(0));
            }
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        if !record {
            verify(&read::<65>(&out), case);
        }
    }
}

fn pack(pair: &[u32]) -> u32 {
    let unorm = |bits| (f32::from_bits(bits) * 65535.).round() as u32;
    unorm(pair[0]) | (unorm(pair[1]) << 16)
}

fn verify(words: &[u32], case: &str) {
    let r = |d| [d, 0., 0., 1.];
    // Exact uploaded UNORM codes, independent of the packing helper.
    let [a, b, c, d, low, high] = if case == "d16" {
        [8192., 24576., 40959., 57343., 16384., 49151.].map(|x| x / 65535.)
    } else {
        [0.125, 0.375, 0.625, 0.875, 0.25, 0.75]
    };
    let filtered = (a + b + c + d) * 0.25;
    let expected = [
        r(a),
        r(0.),
        r(high),
        r(0.), // loads including bad x and mip
        r(filtered),
        r((filtered + low) * 0.5),
        r(low),
        r(b), // linear, mip blend, gradient, offset
        r((3. + a) * 0.25),
        r(a * 0.25), // one in-bounds tap and three border taps
        [c, d, b, a],
        [0.; 4],
        [0.; 4],
        [1.; 4],
        [2., 1., 1., 0.],
        // Two of four taps pass LESS. Comparing the filtered depth
        // instead would test 0.5 < 0.5 and return zero.
        [if matches!(case, "depth" | "d16") {
            0.5
        } else {
            0.
        }; 4],
    ];
    for (i, row) in expected.into_iter().enumerate() {
        let want = if case == "null" { [0.; 4] } else { row };
        for (lane, value) in want.into_iter().enumerate() {
            let got = words[4 * i + lane];
            if case == "d16" && ((i < 10 && lane == 0 && value > 0.) || i == 10) {
                // Loads and gathers convert a single UNORM code. Filtered
                // samples can also round an interpolated depth to D16.
                let tolerance = if (4..10).contains(&i) {
                    1. / 65535. + 2. * f32::EPSILON
                } else {
                    2. * f32::EPSILON
                };
                assert!(
                    (f32::from_bits(got) - value).abs() <= tolerance,
                    "{case} row {i} lane {lane} got {} wanted {value}",
                    f32::from_bits(got)
                );
            } else {
                assert_eq!(got, value.to_bits(), "{case} row {i} lane {lane}");
            }
        }
    }
    assert_eq!(words[64], GUARD);
}

fn negatives(
    q: &Queue,
    list: &CommandList,
    heap: &DescriptorHeap,
    depth: &Resource,
    fmt: u32,
    mut slot: Entry,
) {
    let (storage, physical) = if fmt == 56 {
        (53, MTLPixelFormat::Depth16Unorm)
    } else {
        (39, MTLPixelFormat::Depth32Float)
    };
    // A valid allocation and mip range alone cannot authorize an
    // unswizzled physical ID copied over an otherwise valid SRV.
    let bare = depth
        .texture_view_id(physical, MTLTextureType::Type2D, (0, 2), (0, 1))
        .unwrap();
    assert_ne!(&slot[8..16], &bare.to_le_bytes());
    slot[8..16].copy_from_slice(&bare.to_le_bytes());
    put(heap, 0, slot);
    rejected(q, list, "no matching live view");

    // Use a separate allocation for each invalid origin. A bad plane or
    // clamped range can encode the very same slot as a valid descriptor.
    for (words, why) in [
        ([fmt, 4, 0x1688, 0, 0, 2, 1, 0], "plane"),
        ([fmt, 4, 0x1688, 0, 0, 3, 0, 0], "mip range"),
        ([fmt, 4, 0x1681, 0, 0, 2, 0, 0], "expected identity"),
        (
            [fmt, 4, 0x1688, 0, 0, 2, 0, 1f32.to_bits()],
            "ResourceMinLODClamp",
        ),
    ] {
        let bad = texture(storage, 1, 2, DEPTH);
        put(
            heap,
            0,
            views::srv_entry(Some(&bad), Some(&desc(&words))).unwrap(),
        );
        rejected(q, list, why);
    }
    let array = texture(storage, 2, 2, DEPTH);
    let d = desc(&[fmt, 5, 0x1688, 0, 0, 2, 0, 2]);
    put(heap, 0, views::srv_entry(Some(&array), Some(&d)).unwrap());
    rejected(q, list, "incompatible live view");
    // Even a 2D view of slice zero does not prove ordinary array backing.
    let d = desc(&[fmt, 4, 0x1688, 0, 0, 2]);
    put(heap, 0, views::srv_entry(Some(&array), Some(&d)).unwrap());
    rejected(q, list, "ordinary depth access");
}
