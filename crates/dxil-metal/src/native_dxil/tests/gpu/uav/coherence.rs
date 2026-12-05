use super::*;
use fixtures::coherence::{publish_root, ticket_root, GROUP_ONLY, LOCAL, PUBLISH, TICKET};

fn publish(g: &Gpu, reference: bool) {
    prefix(g, reference);
    let rs = publish_root();
    let l = rs.layout();
    for (version, bytes_in) in PUBLISH.into_iter().chain([GROUP_ONLY]).enumerate() {
        // The tested reference converter reports an unimplemented
        // barrierByMemoryType lowering. Also test native's stronger
        // ordering for GROUP_ONLY independently of any reference schedule.
        for k in g.kernels(bytes_in, &rs, reference && version < 2) {
            let td = MTLTextureDescriptor::new();
            let array = version != 0;
            td.setTextureType(if array {
                MTLTextureType::Type2DArray
            } else {
                MTLTextureType::Type2D
            });
            td.setPixelFormat(MTLPixelFormat::R32Uint);
            td.setUsage(RW);
            td.setStorageMode(MTLStorageMode::Shared);
            unsafe {
                td.setWidth(64);
                td.setHeight(if array { 1 } else { 2 });
                td.setArrayLength(if array { 2 } else { 1 });
            }
            let image = g.device.newTextureWithDescriptor(&td).unwrap();
            for _ in 0..4 {
                // Reset between dispatches. A stale cross-group read must not
                // accidentally find the expected value from a previous run.
                let mut plane = [GUARD; N];
                for slice in 0..image.arrayLength() {
                    unsafe {
                        image.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                            region(64, image.height()),
                            0,
                            slice,
                            NonNull::new(plane.as_mut_ptr().cast()).unwrap(),
                            256,
                            256 * image.height(),
                        );
                    }
                }
                let records = g.buffer(&bytes(&[GUARD; N + 2]));
                let progress = g.buffer(&bytes(&[GUARD, 0, GUARD]));
                let result = g.buffer(&bytes(&[GUARD; 2 * N + 2]));
                let table = g.table(&[
                    Slot::texture(rid(image.gpuResourceID()), 0., 0),
                    Slot::buffer(progress.gpuAddress() + 4, 4),
                    Slot::buffer(result.gpuAddress() + 4, (8 * N) as u64),
                ]);
                let mut root = l.new_argument_buffer();
                root.set_root_descriptor(l, 0, records.gpuAddress() + 4);
                root.set_descriptor_table(l, 1, table.gpuAddress());
                g.dispatch(
                    &k,
                    &root.bytes,
                    &[&table, &records, &progress, &result],
                    &[&image],
                    [N as u32, 1, 1],
                );
                assert_eq!(read(&progress), [GUARD, N as u32, GUARD]);
                let (data, output) = (read(&records), read(&result));
                assert_eq!(
                    [data[0], data[N + 1], output[0], output[2 * N + 1]],
                    [GUARD; 4]
                );
                for i in 0..N {
                    let pair = [i as u32 ^ 0x9876, 5 * i as u32 + 9];
                    assert_eq!(data[i + 1], pair[0]);
                    assert_eq!(
                        &output[2 * i + 1..2 * i + 3],
                        &pair,
                        "group {i}, reference={}",
                        k.reference
                    );
                }
            }
        }
    }
}

// Observe the middle of a sequence without waiting for subsequent groups.
// The source fences order each preceding publication. A later writer may
// already have updated its texel, even if it has yet to take a ticket.
fn prefix(g: &Gpu, reference: bool) {
    const CS: &[u8] = include_bytes!("../../../fixtures/coherent_prefix.dxil");
    const COUNT: usize = 8193;
    let rs = ticket_root();
    let l = rs.layout();
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::Type2DArray);
    d.setPixelFormat(MTLPixelFormat::R32Sint);
    d.setUsage(RW | MTLTextureUsage::ShaderAtomic);
    d.setStorageMode(MTLStorageMode::Shared);
    unsafe {
        d.setWidth(COUNT);
        d.setArrayLength(2);
    }
    let image = g.device.newTextureWithDescriptor(&d).unwrap();
    let table = g.table(&[Slot::texture(rid(image.gpuResourceID()), 0., 0), Slot::NULL]);
    for k in g.kernels(CS, &rs, reference) {
        for reader in [0, COUNT / 2, COUNT - 1] {
            for (slice, init) in [0u32, u32::MAX].into_iter().enumerate() {
                let mut row = [init; COUNT];
                // One complete shared R32 row per slice.
                unsafe {
                    image.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                        region(COUNT, 1),
                        0,
                        slice,
                        NonNull::new(row.as_mut_ptr().cast()).unwrap(),
                        COUNT * 4,
                        COUNT * 4,
                    );
                }
            }
            let out = g.buffer(&bytes(&[GUARD; 4 * COUNT + 1]));
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            root.set_root_descriptor(l, 1, out.gpuAddress());
            root.set_constants(l, 2, 0, &[COUNT as u32, reader as u32]);
            g.dispatch(
                &k,
                &root.bytes,
                &[&table, &out],
                &[&image],
                [COUNT as u32, 1, 1],
            );
            let report = read(&out);
            assert_eq!(report[4 * COUNT], GUARD);
            let mut seen = [false; COUNT];
            let mut later = 0;
            for i in 0..COUNT {
                let written = (-2 - i as i32) as u32;
                assert_eq!(&report[i * 3..i * 3 + 2], &[u32::MAX, written]); // successful and failed CAS
                let ticket = report[i * 3 + 2] as usize;
                assert!(!std::mem::replace(&mut seen[ticket], true));
                let observed = report[3 * COUNT + i];
                if ticket <= reader {
                    assert_eq!(observed, written);
                } else {
                    assert!(observed == written || observed == u32::MAX);
                    later += usize::from(observed == written);
                }
            }
            eprintln!(
                "ticket {reader} observed {later} later stores, reference={}",
                k.reference
            );
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 with texture atomics"]
fn texture_ticket_interleavings() {
    use std::collections::BTreeSet;
    let g = Gpu::new();
    let rs = ticket_root();
    let layout = rs.layout();
    let usage = RW | MTLTextureUsage::ShaderAtomic;
    let tickets = g.texture(MTLPixelFormat::R32Uint, 2, 1, usage);
    let slot = |t: &Texture| Slot::texture(rid(t.gpuResourceID()), 0., 0);
    for k in g.kernels(TICKET, &rs, false) {
        for n in [1usize, 3, 65, 257, 1025] {
            let image = g.texture(MTLPixelFormat::R32Uint, n + 1, 1, RW);
            let table = g.table(&[slot(&tickets), slot(&image)]);
            let mut orders = BTreeSet::new();
            for seed in 0..8u32 {
                // Alternate wrapping and non-wrapping tickets. Reset the
                // payload to distinguish a stale read from every valid word.
                let first = (seed * 7).wrapping_sub(23);
                let salt = 0x5000_0000 + seed;
                upload(&tickets, &[first, GUARD]);
                upload(&image, &vec![GUARD; n + 1]);
                let out = g.buffer(&bytes(&vec![GUARD; 2 * n + 3]));
                let mut root = layout.new_argument_buffer();
                root.set_descriptor_table(layout, 0, table.gpuAddress());
                root.set_root_descriptor(layout, 1, out.gpuAddress() + 4);
                root.set_constants(layout, 2, 0, &[n as u32, first, salt]);
                g.dispatch(
                    &k,
                    &root.bytes,
                    &[&table, &out],
                    &[&tickets, &image],
                    [n as u32, 1, 1],
                );
                let words = read(&out);
                assert_eq!([words[0], words[2 * n + 2]], [GUARD; 2]);
                assert_eq!(read_texture(&tickets), [0, GUARD]);
                let payload = read_texture(&image);
                assert_eq!(payload[n], GUARD);
                let mut by_ticket = vec![None; n];
                for group in 0..n {
                    let ticket = words[2 + group].wrapping_sub(first) as usize;
                    assert!(ticket < n && by_ticket[ticket].replace(group as u32).is_none());
                    let expected = group as u32 * 31 ^ salt;
                    assert_eq!(payload[group], expected);
                    assert_eq!(words[2 + n + group], expected);
                }
                assert_eq!(Some(words[1]), by_ticket[n - 1]);
                orders.insert(by_ticket);
            }
            // A device is allowed to pick the same order on every run.
            eprintln!(
                "{n} groups, {} observed ticket orders in 8 dispatches",
                orders.len()
            );
        }
    }
}

#[test]
#[ignore = "requires Metal 4"]
fn dispatch_publication() {
    publish(&Gpu::new(), false);
}

#[test]
#[ignore = "requires Metal 4 and the reference converter"]
fn compare_publication() {
    publish(&Gpu::new(), true);
}

#[test]
#[ignore = "requires Metal 4"]
fn group_scope_exchange() {
    let g = Gpu::new();
    let rs = publish_root();
    let l = rs.layout();
    for k in g.kernels(LOCAL, &rs, false) {
        let data = g.buffer(&bytes(&[GUARD; 64]));
        let result = g.buffer(&bytes(&[GUARD; 64]));
        let table = g.table(&[
            Slot::NULL,
            Slot::buffer(data.gpuAddress(), 256),
            Slot::buffer(result.gpuAddress(), 256),
        ]);
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 1, table.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&table, &data, &result], &[], [1, 1, 1]);
        assert_eq!(read(&result), (17..81).rev().collect::<Vec<_>>());
    }
}
