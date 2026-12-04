use super::*;
use fixtures::coherence::{publish_root, LOCAL, PUBLISH};

fn publish(g: &Gpu, reference: bool) {
    let rs = publish_root();
    let l = rs.layout();
    for (version, bytes_in) in PUBLISH.into_iter().enumerate() {
        // The tested reference converter reports an unimplemented
        // barrierByMemoryType lowering. Use the CPU oracle for SM 6.8.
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
