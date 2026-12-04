//! The same four-channel shader must see R32 defaults on color and depth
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
    exercise(q, false);
}

fn exercise(q: &Queue, record: bool) {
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
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "ordinary depth").unwrap();
    let mut data = [0u32; 192];
    data[..4].copy_from_slice(&[0.125, 0.375, 0.25, 0.5].map(f32::to_bits));
    data[64..68].copy_from_slice(&[0.625, 0.875, 0.75, 1.].map(f32::to_bits));
    data[128..130].copy_from_slice(&[0.25, 0.75].map(f32::to_bits));
    let src = buffer(&data);
    let out = buffer(&[GUARD; 65]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    for (case, image) in [
        ("color", Some(&color)),
        ("depth", Some(&depth)),
        ("null", None),
    ] {
        if record && case != "depth" {
            continue;
        }
        write(&out, &[GUARD; 65]);
        list.begin(&alloc).unwrap();
        if let Some(r) = image {
            for level in 0..2 {
                list.copy_texture_region(
                    CopyLoc::Subresource(r, level),
                    [0; 3],
                    CopyLoc::Footprint(
                        &src,
                        PlacedFootprint {
                            format: 41,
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
            |mip| views::srv_entry(image, Some(&desc(&[41, 4, 0x1688, 0, mip, 2 - mip]))).unwrap();
        let bind = || {
            put(&heap, 0, srv(0));
            put(&heap, 1, srv(1));
            // Bind the same D32 ID for ordinary and comparison filtering.
            put(&heap, 2, if case == "depth" { srv(0) } else { NULL });
        };
        if record {
            // The recorder snapshots descriptors at dispatch and rechecks them on submission.
            bind();
        }
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        if !record {
            bind();
            if case == "depth" {
                negatives(q, &list, &heap, &depth, srv(0));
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

fn verify(words: &[u32], case: &str) {
    let r = |d| [d, 0., 0., 1.];
    let expected = [
        r(0.125),
        r(0.),
        r(0.75),
        r(0.), // loads including bad x and mip
        r(0.5),
        r(0.375),
        r(0.25),
        r(0.375), // linear, mip blend, gradient, offset
        r(0.78125),
        r(0.03125), // one in-bounds tap and three border taps
        [0.625, 0.875, 0.375, 0.125],
        [0.; 4],
        [0.; 4],
        [1.; 4],
        [2., 1., 1., 0.],
        // Two of four taps pass LESS. Comparing the filtered depth
        // instead would test 0.5 < 0.5 and return zero.
        [if case == "depth" { 0.5 } else { 0. }; 4],
    ];
    for (i, row) in expected.into_iter().enumerate() {
        let want = if case == "null" { [0.; 4] } else { row };
        assert_eq!(
            words[4 * i..4 * i + 4],
            want.map(f32::to_bits),
            "{case} row {i}"
        );
    }
    assert_eq!(words[64], GUARD);
}

fn negatives(
    q: &Queue,
    list: &CommandList,
    heap: &DescriptorHeap,
    depth: &Resource,
    mut slot: Entry,
) {
    // A valid allocation and mip range alone cannot authorize an
    // unswizzled physical ID copied over an otherwise valid SRV.
    let bare = depth
        .texture_view_id(
            MTLPixelFormat::Depth32Float,
            MTLTextureType::Type2D,
            (0, 2),
            (0, 1),
        )
        .unwrap();
    assert_ne!(&slot[8..16], &bare.to_le_bytes());
    slot[8..16].copy_from_slice(&bare.to_le_bytes());
    put(heap, 0, slot);
    rejected(q, list, "no matching live view");

    // Use a separate allocation for each invalid origin. A bad plane or
    // clamped range can encode the very same slot as a valid descriptor.
    for (words, why) in [
        ([41, 4, 0x1688, 0, 0, 2, 1, 0], "plane"),
        ([41, 4, 0x1688, 0, 0, 3, 0, 0], "mip range"),
        ([41, 4, 0x1681, 0, 0, 2, 0, 0], "identity R32_FLOAT"),
        (
            [41, 4, 0x1688, 0, 0, 2, 0, 1f32.to_bits()],
            "ResourceMinLODClamp",
        ),
    ] {
        let bad = texture(39, 1, 2, DEPTH);
        put(
            heap,
            0,
            views::srv_entry(Some(&bad), Some(&desc(&words))).unwrap(),
        );
        rejected(q, list, why);
    }
    let array = texture(39, 2, 2, DEPTH);
    let d = desc(&[41, 5, 0x1688, 0, 0, 2, 0, 2]);
    put(heap, 0, views::srv_entry(Some(&array), Some(&d)).unwrap());
    rejected(q, list, "incompatible live view");
    // Even a 2D view of slice zero does not prove ordinary array backing.
    let d = desc(&[41, 4, 0x1688, 0, 0, 2]);
    put(heap, 0, views::srv_entry(Some(&array), Some(&d)).unwrap());
    rejected(q, list, "ordinary depth access");
}
