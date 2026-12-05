//! Exercise a bounded, swizzled RGB view over two distinguishable cubes.
//! The UAV writes a disjoint mip in the same placed allocation.
use super::*;

const SHADER: &[u8] = include_bytes!("../../fixtures/single_cube_array.cs.dxil");
const CUBE_VIEW: &[u32] = &[26, 9, 0x1a0a, 0, 1, 2];
const ONE: &[u32] = &[26, 10, 0x1a0a, 0, 1, 2, 0, 1];
const TWO: &[u32] = &[26, 10, 0x1a0a, 0, 1, 2, 0, 2];
const REPORT: usize = 2 + 6 * 12;
const STRIDE: usize = 8 * 64;

fn location(r: &Resource, sub: u32) -> CopyLoc<'_> {
    let size = 8 >> (sub % 4);
    CopyLoc::Footprint(
        r,
        PlacedFootprint {
            offset: u64::from(sub) * (STRIDE * 4) as u64,
            format: 26,
            ..footprint(size, size)
        },
    )
}

fn input(sub: u32) -> u32 {
    // All channels have unbiased exponent zero. Mantissas encode face, mip and cube.
    let face = sub / 4 % 6;
    let mip = sub % 4;
    let cube = sub / 24;
    (960 + 4 * face) | ((960 + 8 * mip) << 11) | ((480 + 8 * cube) << 22)
}

fn verify(report: &Resource, result: &Resource, cubes: u32) {
    let mut want = [GUARD; REPORT];
    let mut image = vec![GUARD; 48 * STRIDE];
    for sub in 0..48 {
        let size = 8 >> (sub % 4);
        for y in 0..size {
            let start = sub * STRIDE + y * 64;
            image[start..start + size].fill(input(sub as u32));
        }
    }
    for face in 0..6 {
        // Layer coordinates are -2.5, 0.75, -0.5, 0.5, 1.5 and 1000.
        // A tie selects zero. The 0.75 lane distinguishes rounding
        // from truncation when the view exposes the second cube.
        let cube = u32::from(cubes == 2 && (face == 1 || face >= 4));
        let p = 1 + 12 * face;
        want[p..p + 4].copy_from_slice(&[4, 4, cubes, 2]);
        for (j, mip) in [1., 2.].into_iter().enumerate() {
            let bgr = [
                1. + cube as f32 / 4.,
                1. + mip / 8.,
                1. + face as f32 / 16.,
                1.,
            ];
            let start = p + 4 + j * 4;
            want[start..start + 4].copy_from_slice(&bgr.map(f32::to_bits));
        }
        // Halfway between green fractions 8/64 and 16/64, stored in
        // mip three of the corresponding face of the first cube.
        image[(4 * face + 3) * STRIDE] =
            (960 + 16 * cube) | (972 << 11) | ((480 + 2 * face as u32) << 22);
    }
    assert_eq!(read::<REPORT>(report), want);
    for (i, (got, expected)) in read::<{ 48 * STRIDE }>(result)
        .iter()
        .zip(image)
        .enumerate()
    {
        assert_eq!(
            *got,
            expected,
            "subresource {} word {}",
            i / STRIDE,
            i % STRIDE
        );
    }
}

pub(super) fn run(q: &Queue, native: bool) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![
            range(Class::Srv, 0, 0, 1, 0),
            range(Class::Uav, 0, 0, 2, 2),
        ])],
        vec![StaticSampler {
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let p = Arc::new(ComputePipeline::new(rs, SHADER, "sample cube array").unwrap());
    assert_eq!(p.shader.producer == ShaderProducer::NativeDxil, native);
    let r = placed(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 12,
            MipLevels: 4,
            SampleCount: 1,
            Format: 26,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        },
        "packed cube array",
    );
    let data: Vec<_> = (0..48).flat_map(|sub| [input(sub); STRIDE]).collect();
    let upload = buffer(&data);
    let result = buffer(&[GUARD; 48 * STRIDE]);
    let report = buffer(&[GUARD; REPORT]);
    let heap = tracked::new(4, true, "cube array with a gap").unwrap();
    let srv = |words: &[u32]| unsafe {
        tracked::write_srv(heap.cpu_base, Some(&r), Some(&desc(words))).unwrap();
    };
    let uav = |resource: &Resource, mip: u32, first: u32| unsafe {
        tracked::write_uav(
            heap.cpu_base + 48,
            Some(resource),
            None,
            Some(&desc(&[26, 5, mip, first, 6])),
        )
        .unwrap();
    };
    unsafe {
        tracked::write_uav(
            heap.cpu_base + 72,
            Some(&report),
            None,
            Some(&desc(&[39, 1, 1, 0, (REPORT - 2) as u32, 0, 0, 0, 1])),
        )
        .unwrap();
    }
    uav(&r, 3, 0);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = || {
        write(&report, &[GUARD; REPORT]);
        write(&result, &[GUARD; 48 * STRIDE]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        for sub in 0..48 {
            l.copy_texture_region(
                CopyLoc::Subresource(&r, sub),
                [0; 3],
                location(&upload, sub),
                None,
            )
            .unwrap();
        }
        l.barrier();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.compute_root.set_root_signature(p.rs.clone()).unwrap();
        l.compute_root.set_table(0, heap.gpu_base).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.barrier();
        for sub in 0..48 {
            l.copy_texture_region(
                location(&result, sub),
                [0; 3],
                CopyLoc::Subresource(&r, sub),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        l
    };
    for (view, count) in [(ONE, 1), (TWO, 2)] {
        srv(view);
        submit(q, &record());
        verify(&report, &result, count);
    }
    if !native {
        return;
    }
    let l = record();
    // Reject impossible physical requests before calling Metal. An
    // unsuccessful write must still poison the slot on the closed list.
    for (width, faces, reason) in [(8, 5, "slice range"), (16, 6, "square")] {
        let bad = placed(
            ResourceDesc {
                Width: width,
                DepthOrArraySize: faces,
                ..r.desc
            },
            "invalid cube source",
        );
        let err = unsafe {
            tracked::write_srv(heap.cpu_base, Some(&bad), Some(&desc(CUBE_VIEW))).unwrap_err()
        };
        assert!(err.contains(reason), "{err}");
        rejected(q, &l, "descriptor creation failed");
    }
    // The mapped 2D array marker already conflicts with the required
    // cube encoding, before the renderer can consider a sibling view.
    srv(&[26, 5, 0x1a0a, 0, 1, 2, 0, 6]);
    rejected(q, &l, "descriptor encoding for TextureCubeArray");
    srv(&[26, 9, 0x1a0a, 0, 1, 5]);
    rejected(q, &l, "mip range was clamped");
    srv(&[26, 9, 0x1a0a, 0, 1, 2, 0.25f32.to_bits()]);
    rejected(q, &l, "ResourceMinLODClamp");
    srv(CUBE_VIEW);
    // Just the last face of the last sampled mip intersects this UAV.
    uav(&r, 2, 5);
    rejected(q, &l, "overlapping texture mip");
    let other =
        Resource::new_placed_default(r.placed_in.as_ref().unwrap(), 0, &r.desc, "alias").unwrap();
    uav(&other, 3, 0);
    rejected(q, &l, "overlapping placed allocations");
    uav(&r, 3, 0);
    drop(other);
    assert_eq!(read::<REPORT>(&report), [GUARD; REPORT]);
    assert!(read::<{ 48 * STRIDE }>(&result).iter().all(|&x| x == GUARD));
    submit(q, &l);
    verify(&report, &result, 1);
    // Retry a failed projection with a matching array. A stale private
    // table would still report one cube and sample the wrong blue values.
    let l = record();
    uav(&r, 2, 5);
    rejected(q, &l, "overlapping texture mip");
    uav(&r, 3, 0);
    srv(TWO);
    submit(q, &l);
    verify(&report, &result, 2);
}
