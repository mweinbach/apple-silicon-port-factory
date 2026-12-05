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

fn signature(d: &Com) -> Com {
    use pso::{CommandSignatureDesc, IndirectArgument};
    let arg = IndirectArgument { ty: 2, u: [0; 3] };
    let desc = CommandSignatureDesc {
        byte_stride: 12,
        num_args: 1,
        args: &arg,
        node_mask: 0,
    };
    create(ID3D12CommandSignature, |out| {
        call!(d, CreateCommandSignature(
            &desc => *const CommandSignatureDesc, null_mut() => P,
            &IID_ID3D12CommandSignature => *const Guid, out => *mut P
        ) -> HRESULT)
    })
}

fn invalid_offsets(d: &Com, alloc: &Com, buffer: &Com) {
    let sig = signature(d);
    // The named buffer is 16 bytes. Never resolve a bad offset to an
    // adjacent live object, even if that object has an otherwise valid VA.
    for offset in [4, 16, u64::MAX - 7] {
        let list = d.list(alloc, null_mut());
        call!(list, SetPredication(buffer.0 => P, offset => u64, 0 => u32) -> ());
        assert_eq!(list.close(), E_INVALIDARG);
    }
    for (max, args, count) in [(1, 1, 0), (1, 8, 0), (2, 0, 0), (1, 0, 1), (1, 0, 16)] {
        let list = d.list(alloc, null_mut());
        call!(list, ExecuteIndirect(sig.0 => P, max => u32, buffer.0 => P, args => u64,
            buffer.0 => P, count => u64) -> ());
        assert_eq!(list.close(), E_INVALIDARG);
    }
}

fn heap(d: &Com) -> Com {
    let hd = HeapDesc {
        SizeInBytes: 65536,
        Properties: HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        ..Default::default()
    };
    create(
        ID3D12Heap1,
        |out| call!(d, CreateHeap(&hd => *const HeapDesc, &IID_ID3D12Heap => *const Guid, out => *mut P) -> HRESULT),
    )
}

fn placed(d: &Com, heap: &Com, width: u64, state: u32) -> Com {
    let desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: width,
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
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Valid,
    OtherArgument,
    OtherCount,
    OtherPredicate,
    Released,
}

// Each argument has a real resource identity at the COM boundary. Keep it
// even when a dormant neighbor supplies the exact same GPU address.
fn indirect(case: Case) {
    let d = device();
    let q = d.queue();
    let alloc = d.alloc();
    let heap = heap(&d);
    let args = placed(&d, &heap, 32, COPY_DEST);
    let other = placed(&d, &heap, 32, 0x200);
    let upload = d.upload(&[G, 1, 1, 1, 1, G, 1, 0]);
    let src = d.upload(&[1, 3, 0, 5, 0, 7, 0, 0]);
    let guard = d.upload(&[G; 18]);
    let setup = d.list(&alloc, null_mut());
    let dispatch = Dispatch::new(&d, ShaderProducer::NativeDxil, &setup, &guard);
    setup.copy(&args, &upload, 32);
    setup.transition(&args, COPY_DEST, 0x200);
    assert_eq!(setup.close(), S_OK);
    q.execute(&[&setup]);
    let done = d.fence();
    q.sync(&done, 1);

    let sig = signature(&d);
    let l = d.list(&alloc, dispatch.pso.0);
    call!(l, SetDescriptorHeaps(1 => u32, &dispatch.heap.0 => *const P) -> ());
    call!(l, SetComputeRootSignature(dispatch.root.0 => P) -> ());
    call!(l, SetComputeRootDescriptorTable(0 => u32, dispatch.gpu => u64) -> ());
    let named = |role| if case == role { other.0 } else { args.0 };
    call!(l, SetPredication(named(Case::OtherPredicate) => P, 24 => u64, 0 => u32) -> ());
    call!(l, ExecuteIndirect(sig.0 => P, 1 => u32, named(Case::OtherArgument) => P, 4 => u64,
        named(Case::OtherCount) => P, 16 => u64) -> ());
    call!(l, SetPredication(null_mut() => P, 0 => u64, 0 => u32) -> ());
    l.transition(&dispatch.out, UAV, COPY_SOURCE);
    l.copy(&dispatch.read, &dispatch.out, 18 * 4);
    assert_eq!(l.close(), S_OK);
    dispatch.srv(&d, &src, 4);
    let equal =
        call!(args, GetGPUVirtualAddress() -> u64) == call!(other, GetGPUVirtualAddress() -> u64);
    let _retained = if case == Case::Released {
        let keep = unsafe { d3d12::resource::from_ptr(args.0).unwrap().r.clone() };
        drop(args);
        Some(keep)
    } else {
        None
    };
    q.execute(&[&l]);
    if case != Case::Valid {
        assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        let expected = if case == Case::Released {
            "named buffer has no matching live owner"
        } else {
            "overlapping placed allocations in one operation"
        };
        assert!(d.diagnostic().contains(expected), "{}", d.diagnostic());
        q.metal_queue().wait_idle();
        dispatch.read.check_words(&[G; 18]);
    } else {
        assert_eq!(d.reason(), S_OK);
        q.sync(&done, 2);
        dispatch
            .read
            .check_words(&[G, 1, G, 1, 25, 0, G, 1, 49, 0, G, 1, 0, 0, G, 0, G, G]);
        eprintln!("guest placed argument, count and predicate passed, equal GPU addresses={equal}");
    }
}

pub(super) fn run() {
    for case in [
        Case::Valid,
        Case::OtherArgument,
        Case::OtherCount,
        Case::OtherPredicate,
        Case::Released,
    ] {
        indirect(case);
    }
    for (count, reversed) in [(1, false), (9, false), (1, true), (9, true), (0, false)] {
        let d = device();
        let q = d.queue();
        let alloc = d.alloc();
        let heap = heap(&d);
        let a = placed(&d, &heap, 16, COPY_DEST);
        if count == 0 {
            invalid_offsets(&d, &alloc, &a);
        }
        let b = placed(&d, &heap, 16, COPY_SOURCE);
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
        // In the short case release every object immediately. In the
        // long case also keep both backing Arcs, as a deferred GPU drop
        // would, and try to submit a second, already closed handoff.
        let late = (count == 9 && !reversed).then(|| {
            let list = d.list(&alloc, null_mut());
            barriers(&list, alias(&b, &a), count);
            assert_eq!(list.close(), S_OK);
            let retain = |r: &Com| unsafe { d3d12::resource::from_ptr(r.0).unwrap().r.clone() };
            (list, retain(&a), retain(&b))
        });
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
            if let Some((list, _a, _b)) = late {
                q.execute(&[&list]);
                assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
                assert!(
                    d.diagnostic()
                        .contains("recorded resource is no longer live"),
                    "{}",
                    d.diagnostic()
                );
            }
        }
    }
    eprintln!("guest placed buffer inheritance, retirement and alias rejection passed");
}
