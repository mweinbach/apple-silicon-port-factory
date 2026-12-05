//! One store-only and one load-only float UAV, both promoted to read_write.
//! Check the actual late table, including two bindings of the same Metal ID.
use super::*;
use descriptor::resource_heap as tracked;
use dxil_metal::native::NativeBindings;

const SHADER: &[u8] = include_bytes!("../../fixtures/packed_split.cs.dxil");
const FLAGS: u32 = resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET;
const STRIDE: usize = 4 * 64;
const WORDS: usize = 4 * STRIDE;

pub(super) fn run(q: &Queue, native: bool, format: u32, subview: bool) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![
            range(Class::Srv, 0, 0, 1, 10),
            range(Class::Uav, 0, 0, 4, 61),
        ])],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "split float UAVs").unwrap());
    if native {
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        let Some(NativeBindings::Dxil(rows)) = &p.shader.native_bindings else {
            panic!()
        };
        for (reg, load, store) in [(0, false, true), (1, true, false), (3, true, true)] {
            let a = rows
                .iter()
                .find(|a| a.class == Class::Uav && a.register == reg)
                .unwrap();
            assert_eq!((a.texel_load, a.write), (load, store));
            assert!(a.needs_texture_read_write(rows));
        }
    } else {
        assert_eq!(p.shader.producer, ShaderProducer::Msc);
    }
    let image = chain(format);
    let whole = (!subview).then(|| texture(format, 1, 1, FLAGS));
    let output = whole.as_ref().unwrap_or(&image);
    let mip = u32::from(subview);
    let tags = texture(42, 1, 1, FLAGS);
    let regions = [
        (&image, 0, format, 8, 4),
        (output, mip, format, 4, 2),
        (&image, 2, format, 2, 1),
        (&tags, 0, 42, 4, 2),
    ];
    let (source, expected) = words(format);
    let upload = buffer(&source);
    let result = buffer(&[GUARD; WORDS]);
    let heap = tracked::new(65, true, "late packed views").unwrap();
    let stage = tracked::new(1, false, "copy packed view").unwrap();
    let slot = |i: usize| heap.cpu_base + i * size_of::<Entry>();
    let good = desc(&[format, 4, mip, 0]);
    let guide = desc(&[format, 4, 0x1688, 0, 2, 1]);
    unsafe {
        tracked::write_srv(slot(10), Some(&image), Some(&guide)).unwrap();
        tracked::write_uav(stage.cpu_base, Some(output), None, Some(&good)).unwrap();
        tracked::copy(slot(61), stage.cpu_base, 1);
        // The default UAV selects just mip zero of the chain.
        tracked::write_uav(slot(62), Some(&image), None, None).unwrap();
        tracked::write_uav(slot(64), Some(&tags), None, None).unwrap();
    }
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let copies = regions
        .into_iter()
        .enumerate()
        .map(|(i, (r, level, fmt, w, h))| {
            (
                r,
                level,
                PlacedFootprint {
                    offset: (4 * i * STRIDE) as u64,
                    format: fmt,
                    ..footprint(w, h)
                },
            )
        });
    for (r, level, fp) in copies.clone() {
        list.copy_texture_region(
            CopyLoc::Subresource(r, level),
            [0; 3],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
    }
    list.barrier();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.barrier();
    for (r, level, fp) in copies.clone() {
        list.copy_texture_region(
            CopyLoc::Footprint(&result, fp),
            [0; 3],
            CopyLoc::Subresource(r, level),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    if native && !verified() {
        rejected(q, &list, "read_write device");
        return;
    }
    if native {
        // A different plane can produce identical Metal bytes. Restoring
        // the tracked copy must recover the exact valid interpretation.
        let bad_plane = desc(&[format, 4, mip, 1]);
        unsafe { tracked::write_uav(slot(61), Some(output), None, Some(&bad_plane)).unwrap() };
        rejected(q, &list, "unsupported UAV plane");
        for bad in [output.desc.mip_levels(), u32::MAX] {
            let d = desc(&[format, 4, bad, 0]);
            assert!(unsafe { tracked::write_uav(slot(61), Some(output), None, Some(&d)) }.is_err());
            rejected(q, &list, "descriptor creation failed");
        }
        let readonly = texture(format, 1, 1, 0);
        unsafe { tracked::write_uav(slot(61), Some(&readonly), None, None).unwrap() };
        rejected(q, &list, "not a writable single-mip UAV");
        let stale = texture(format, 1, 1, FLAGS);
        unsafe { tracked::write_uav(slot(61), Some(&stale), None, None).unwrap() };
        stale.retire_native_access();
        rejected(q, &list, "released before submission");
        if matches!(format, 16 | 34) {
            // The typeless parent shares storage with the admitted format.
            // That alone cannot qualify this interpretation.
            let typeless = chain(if format == 16 { 15 } else { 33 });
            unsafe { tracked::write_uav(slot(61), Some(&typeless), None, Some(&good)).unwrap() };
            let name = d3d12_metal::format::info(format).name;
            rejected(q, &list, &format!("unverified {name}"));
        }
        if subview {
            placed_overlap(q, &list, image.desc, slot(61), slot(62));
        }
        unsafe {
            tracked::copy(slot(61), stage.cpu_base, 1);
            tracked::copy(slot(62), stage.cpu_base, 1);
        }
        rejected(q, &list, "incompatible overlapping texture mip");
        unsafe {
            tracked::write_uav(slot(62), Some(&image), None, None).unwrap();
            let overlap = desc(&[format, 4, 0x1688, 0, 0, mip + 1]);
            tracked::write_srv(slot(10), Some(output), Some(&overlap)).unwrap();
        }
        rejected(q, &list, "incompatible overlapping texture mip");
        unsafe { tracked::write_srv(slot(10), Some(&image), Some(&guide)).unwrap() };
        q.wait_idle();
        assert_eq!(read::<WORDS>(&result), [GUARD; WORDS]);
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let actual = read::<WORDS>(&result);
    for (_, _, fp) in copies {
        let n = fp.width as usize * if fp.format == 16 { 2 } else { 1 };
        for y in 0..fp.height as usize {
            let at = fp.offset as usize / 4 + 64 * y;
            assert_eq!(
                &actual[at..at + n],
                &expected[at..at + n],
                "format {format}, mip {mip}, word {at}"
            );
        }
    }
    eprintln!("split float UAVs passed, format {format}, destination mip {mip}");
}

fn words(format: u32) -> ([u32; WORDS], [u32; WORDS]) {
    let mut source = [0x12345678; WORDS];
    source[2 * STRIDE] = match format {
        26 => pack(0x3c0, 0, 0),
        16 => 1f32.to_bits(),
        34 => rg16(0x3c03, 0), // 1 + 3/1024
        _ => unreachable!(),
    };
    for y in 0..2 {
        for x in 0..4 {
            let i = 4 * y + x;
            let row = y * 64;
            source[3 * STRIDE + row + x] = ((0xface + i as u32) << 16) | i as u32;
            if format == 26 {
                source[row + x] = pack(0x3d3 + i as u32, 0x400, 0);
            } else if format == 34 {
                source[row + x] = rg16(0x3c00 + i as u16, 0xc100); // G = -2.5
            } else {
                let at = row + 2 * x;
                source[at..at + 2].copy_from_slice(&[i as f32, -2.5].map(f32::to_bits));
            }
        }
    }
    let mut expected = source;
    for y in 0..2 {
        for x in 0..4 {
            let row = y * 64;
            let tag = 3 * STRIDE + row + x;
            expected[tag] = (source[tag] & 0xffff0000) | 0x3f80; // default alpha = 1
            if x == 3 {
                continue;
            } // the store to column four is discarded
            if format == 26 {
                // Narrow 1 + (19 + i)/64 to five fraction bits toward zero.
                let blue = 0x1e0 + (19 + (4 * y + x) as u32) / 2;
                expected[STRIDE + row + x + 1] = pack(0x440, [0x3c0, 0x400, 0x420][x], blue);
            } else if format == 34 {
                // Bias + 1 and bias + 2 land halfway between half values.
                // D3D truncates toward zero. Nearest-even would round both up.
                expected[STRIDE + row + x + 1] = rg16(0xc500, [0x3c03, 0x4001, 0x4201][x]);
            } else {
                let at = STRIDE + row + 2 * (x + 1);
                expected[at..at + 2].copy_from_slice(&[-5., 1. + x as f32].map(f32::to_bits));
            }
        }
    }
    (source, expected)
}
