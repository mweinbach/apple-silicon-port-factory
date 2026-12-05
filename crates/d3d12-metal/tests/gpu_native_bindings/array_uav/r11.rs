//! RGB11/11/10 array loads, narrowing, synchronized sharing and explicit
//! null stores. Keep every mip and slice observable, including neighbors.
use super::super::packed::{pack, vectors, verified};
use super::*;
use d3d12_metal::layout::copyable_footprints;

const SHADER: &[u8] = include_bytes!("../../fixtures/packed_array.cs.dxil");
const FORMAT: u32 = 26;
const REPORT: usize = 2 + 8 * 4 * 16;

fn inputs(z: u32) -> [(u32, u32, [f32; 6]); 4] {
    let mut v = vectors(false);
    // Distinguish each physical slice, including the first visible slice
    // of a subrange. The other lanes check clamping and discarded bits.
    let pow = |r, g, b| pack((15 + r) << 6, (15 + g) << 6, (15 + b) << 5);
    let x = (1 << z) as f32;
    v[0] = (
        pow(z, z + 1, z + 2),
        pow(z + 2, z + 1, z),
        [x, 2. * x, 4. * x, 4. * x, 2. * x, x],
    );
    v
}

pub(super) fn exercise(q: &Queue, native: bool, first: u32, count: u32, null: bool, project: bool) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 5, 1)])],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "packed array").unwrap());
    assert_eq!(
        p.shader.producer,
        if native {
            ShaderProducer::NativeDxil
        } else {
            ShaderProducer::Msc
        }
    );
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: if project { 1 } else { 6 },
        MipLevels: 6,
        SampleCount: 1,
        Format: FORMAT,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "packed array placement",
        )
        .unwrap(),
    );
    let image = Resource::new_placed_default(&heap, 0, &d, "packed mips").unwrap();
    let (rows, bytes) = copyable_footprints(&d, 0, d.subresource_count(), 0).unwrap();
    let pixel = |z: u32, mip: u32, lane: usize| {
        let fp = rows[(6 * z + mip) as usize].footprint;
        (fp.offset as usize + fp.row_pitch as usize) / 4 + 1 + lane
    };
    let mut before = vec![pack(0x400, 0x440, 0x220); bytes as usize / 4];
    for z in 0..d.array_size() {
        for (lane, (v, _, _)) in inputs(z).into_iter().enumerate() {
            before[pixel(z, 0, lane)] = v;
        }
    }
    let mut after = before.clone();
    let mut expected = [GUARD; REPORT];
    for layer in 0..8 {
        let z = first + layer;
        for lane in 0..4 {
            let i = 1 + 16 * (4 * layer as usize + lane);
            expected[i..i + 4].copy_from_slice(&[256, 256, count, 1f32.to_bits()]);
            let (src, peer) = if layer < count {
                let v = inputs(z);
                let (word, _, [r, g, b, ..]) = v[lane];
                let (_, other, [_, _, _, x, y, w]) = v[lane ^ 1];
                after[pixel(z, 5, lane)] = other;
                if !null {
                    after[pixel(z, 3, lane)] = word
                }
                ([r, g, b, 1.], [x, y, w, 1.])
            } else {
                ([0., 0., 0., 1.], [0., 0., 0., 1.])
            };
            for (j, v) in [src, peer, peer].into_iter().enumerate() {
                let start = i + 4 + 4 * j;
                expected[start..start + 4].copy_from_slice(&v.map(f32::to_bits));
            }
        }
    }
    let up = buffer(&before);
    let down = buffer(&vec![GUARD; after.len()]);
    let report = buffer(&[GUARD; REPORT]);
    let gpu = tracked::new(6, true, "packed array table").unwrap();
    let slot = |i: usize| gpu.cpu_base + (i + 1) * size_of::<Entry>();
    let bind = |project| unsafe {
        for (i, mip) in [0, 5, 3, 5].into_iter().enumerate() {
            let r = (!(null && i == 2)).then_some(&image);
            let w = if project {
                desc(&[FORMAT, 4, mip, 0])
            } else {
                desc(&[FORMAT, 5, mip, first, count, 0])
            };
            tracked::write_uav(slot(i), r, None, Some(&w)).unwrap();
        }
    };
    bind(false);
    unsafe {
        tracked::write_uav(
            slot(4),
            Some(&report),
            None,
            Some(&desc(&[39, 1, 1, 0, (REPORT - 2) as u32, 0, 0, 0, 1])),
        )
        .unwrap()
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for (sub, row) in rows.iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Subresource(&image, sub as u32),
            [0; 3],
            CopyLoc::Footprint(&up, row.footprint),
            None,
        )
        .unwrap();
    }
    l.barrier();
    l.set_compute_pipeline(p);
    l.set_descriptor_heaps(gpu.gpu_base, 0);
    l.compute_root.set_root_signature(rs).unwrap();
    l.compute_root.set_table(0, gpu.gpu_base).unwrap();
    l.dispatch(1, 1, 8).unwrap();
    l.barrier();
    for (sub, row) in rows.iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Footprint(&down, row.footprint),
            [0; 3],
            CopyLoc::Subresource(&image, sub as u32),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    if native {
        bind(project);
        if !verified() {
            rejected(q, &l, "read_write device");
            return;
        }
        if !project && first == 1 {
            unsafe {
                tracked::write_uav(
                    slot(3),
                    Some(&image),
                    None,
                    Some(&desc(&[FORMAT, 5, 5, 2, count])),
                )
                .unwrap()
            };
            rejected(q, &l, "overlapping texture mip");
            bind(false);
            descriptor::bump_desc_heap_range(slot(0), size_of::<Entry>());
            rejected(q, &l, "unverified R11G11B10_FLOAT");
            bind(false);
        }
    }
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (i, (got, want)) in read::<REPORT>(&report)
        .into_iter()
        .zip(expected)
        .enumerate()
    {
        assert_eq!(got, want, "report {i}")
    }
    let actual =
        unsafe { std::slice::from_raw_parts(down.cpu_ptr().unwrap().cast::<u32>(), after.len()) };
    for (sub, row) in rows.iter().enumerate() {
        for y in 0..row.num_rows {
            let a =
                (row.footprint.offset as usize + y as usize * row.footprint.row_pitch as usize) / 4;
            let b = a + row.row_size as usize / 4;
            assert_eq!(&actual[a..b], &after[a..b], "subresource {sub}, row {y}");
        }
    }
    eprintln!("R11G11B10 first={first} count={count} null={null} project={project} passed");
}

pub(super) fn run(q: &Queue, native: bool) {
    exercise(q, native, 0, 6, false, false);
    exercise(q, native, 1, 4, true, false);
    if native {
        exercise(q, true, 0, 1, true, true);
    }
}

#[test]
#[ignore = "physical packed array checks"]
fn physical() {
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    assert!(native || verified());
    run(
        &Queue::new(ListType::Direct, "packed array").unwrap(),
        native,
    );
    if native {
        converters::assert_no_converters()
    }
}
