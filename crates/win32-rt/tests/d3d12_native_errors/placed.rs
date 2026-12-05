//! Exercise both COM ResourceBarrier array paths, including deferred CS
//! replay. Buffer aliases have a defined row-major representation. Check
//! actual inherited bytes without an intervening write to the second object.
use super::*;

fn alias(before: &Com, after: &Com) -> ResourceBarrier {
    ResourceBarrier {
        Type: 1,
        Flags: 0,
        u: [before.0 as u64, after.0 as u64, 0],
    }
}

fn barriers(list: &Com, pair: ResourceBarrier, count: usize) {
    let mut bytes = vec![0u8; 1 + count * size_of::<ResourceBarrier>()];
    let raw = unsafe { bytes.as_mut_ptr().add(1).cast::<ResourceBarrier>() };
    for i in 0..count {
        let item = if i == count / 2 {
            pair
        } else {
            ResourceBarrier {
                Type: 2,
                Flags: 0,
                u: [0; 3],
            }
        };
        unsafe { raw.add(i).write_unaligned(item) };
    }
    call!(list, ResourceBarrier(count as u32 => u32, raw => *const ResourceBarrier) -> ());
    bytes.fill(0xcc);
}

pub(super) fn run() {
    for (count, reversed) in [(1, false), (9, false), (1, true), (9, true), (0, false)] {
        let d = device();
        let q = d.queue();
        let alloc = d.alloc();
        let hd = HeapDesc {
            SizeInBytes: 65536,
            Properties: HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            ..Default::default()
        };
        let heap = create(
            ID3D12Heap1,
            |out| call!(d, CreateHeap(&hd => *const HeapDesc, &IID_ID3D12Heap => *const Guid, out => *mut P) -> HRESULT),
        );
        let placed = |state| {
            let desc = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 16,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            create(ID3D12Resource2, |out| {
                call!(d, CreatePlacedResource(
                        heap.0 => P, 0 => u64, &desc => *const ResourceDesc, state => u32,
                        null() => *const ClearValue, &IID_ID3D12Resource => *const Guid, out => *mut P
                    ) -> HRESULT)
            })
        };
        let a = placed(COPY_DEST);
        let b = placed(COPY_SOURCE);
        // A foreign non-null endpoint must never turn into a wildcard.
        let invalid = d.list(&alloc, null_mut());
        barriers(&invalid, alias(&alloc, &b), count.max(1));
        assert_eq!(invalid.close(), E_INVALIDARG);

        let words = [0x0712_0abc, 19, 23, u32::MAX - 1];
        let src = d.upload(&words);
        let guard = d.upload(&[G; 5]);
        let rb = d.buffer(5, heap_type::READBACK, 0, COPY_DEST);
        let init = d.list(&alloc, null_mut());
        init.copy(&rb, &guard, 20);
        assert_eq!(init.close(), S_OK);
        q.execute(&[&init]);
        let done = d.fence();
        q.sync(&done, 1);

        let first = d.list(&alloc, null_mut());
        first.copy(&a, &src, 16);
        first.transition(&a, COPY_DEST, COPY_SOURCE);
        // A late failure must reject the whole array, including this write.
        first.copy(&rb, &a, 4);
        assert_eq!(first.close(), S_OK);
        // No PSO is needed. A missing or reversed handoff still has
        // to report rejection synchronously to the guest.
        let last = d.list(&alloc, null_mut());
        last.copy(&rb, &b, 16);
        assert_eq!(last.close(), S_OK);
        let gate = d.fence();
        if count == 0 {
            q.execute(&[&first, &last]);
        } else {
            let switch = d.list(&alloc, null_mut());
            barriers(
                &switch,
                if reversed {
                    alias(&b, &a)
                } else {
                    alias(&a, &b)
                },
                count,
            );
            assert_eq!(switch.close(), S_OK);
            if !reversed {
                assert_eq!(q.wait(&gate, 1), S_OK);
            }
            q.execute(&[&first, &switch, &last]);
        }
        if reversed || count == 0 {
            assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
            assert!(
                d.diagnostic()
                    .contains("without a matching aliasing barrier"),
                "{}",
                d.diagnostic()
            );
            q.metal_queue().wait_idle();
            rb.check_words(&[G; 5]);
        } else {
            drop((a, b, heap));
            assert_eq!(gate.cpu_signal(1), S_OK);
            assert_eq!(d.reason(), S_OK);
            q.sync(&done, 2);
            rb.check_words(&[words[0], words[1], words[2], words[3], G]);
        }
    }
    eprintln!("guest placed buffer inheritance, retirement and alias rejection passed");
}
