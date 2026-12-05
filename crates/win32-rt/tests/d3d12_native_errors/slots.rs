//! Volatile t0/u0 in slots 60/61. The same address and byte count can
//! represent either stride, or a raw view. Exercise the real COM writers.
use super::*;

fn heap(d: &Com, visible: bool) -> (Com, usize) {
    let desc = DescriptorHeapDesc {
        NumDescriptors: 4,
        Flags: u32::from(visible),
        ..Default::default()
    };
    let h = create(ID3D12DescriptorHeap, |out| {
        call!(d, CreateDescriptorHeap(
            &desc => *const DescriptorHeapDesc, &IID_ID3D12DescriptorHeap => *const Guid, out => *mut P) -> HRESULT)
    });
    let mut cpu = 0;
    call!(h, GetCPUDescriptorHandleForHeapStart(&mut cpu => *mut usize) -> *mut usize);
    (h, cpu)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Case {
    Gather,
    Inline,
    WrongSrv,
    WrongUav,
    ReleasedResource,
    ReleasedHeap,
}

pub(super) fn run() {
    use Case::*;
    for case in [
        Gather,
        Inline,
        WrongSrv,
        WrongUav,
        ReleasedResource,
        ReleasedHeap,
    ] {
        exercise(case);
    }
}

// Also produce a real trace for the offline Metal replay tool, including
// the original gather ranges and the final releases of both CPU heaps.
#[test]
#[ignore = "set PORT_SHADER_COMPILER=native and AW2_D3D12_TRACE to a fresh file"]
fn traced_descriptor_copies() {
    use d3d12_metal::trace::{self, Call, Reader};
    assert!(trace::enabled());
    exercise(Case::Gather);
    trace::flush();
    let data = std::fs::read(std::env::var_os("AW2_D3D12_TRACE").unwrap()).unwrap();
    let mut reader = Reader::new(&data).unwrap();
    let mut copies = (0, 0);
    for r in reader.by_ref() {
        match r.unwrap().call {
            Call::CopyDescriptorsSimple { count: 2, .. } => copies.0 += 1,
            Call::CopyDescriptors {
                dest_ranges,
                src_ranges,
                ..
            } => {
                assert_eq!(dest_ranges.len(), 4);
                assert_eq!(src_ranges.len(), 4);
                assert_eq!((dest_ranges.get(1), dest_ranges.get(3)), (0, 2));
                assert_eq!((src_ranges.get(1), src_ranges.get(3)), (1, 1));
                copies.1 += 1;
            }
            _ => {}
        }
    }
    assert!(!reader.truncated());
    assert_eq!(copies, (1, 1));
}

fn exercise(case: Case) {
    let d = device();
    let q = d.queue();
    let a = d.alloc();
    let f = d.fence();
    let src = d.upload(&[1, 3, 0, 5, 0, 7, 0, 0]);
    let seed = d.upload(&[G; 18]);
    let setup = d.list(&a, null_mut());
    let stage = Dispatch::resources(
        &d,
        compute_at(&d, ShaderProducer::NativeDxil, 60),
        &setup,
        &seed,
        18,
        62,
    );
    assert_eq!(setup.close(), S_OK);
    q.execute(&[&setup]);
    q.sync(&f, 1);

    let inc = call!(d, GetDescriptorHandleIncrementSize(0 => u32) -> u32) as usize;
    let dst = stage.cpu + 60 * inc;
    let srv = |handle, stride| {
        let desc: [u32; 10] = [0, 1, 0x1688, 0, 0, 0, 32 / stride, stride, 0, 0];
        call!(d, CreateShaderResourceView(src.0 => P, desc.as_ptr().cast() => *const [u8; 40], handle => usize) -> ());
    };
    let uav = |handle, raw| {
        let desc: [u32; 10] = if raw {
            [39, 1, 1, 0, 16, 0, 0, 0, 1, 0]
        } else {
            [0, 1, 1, 0, 16, 4, 0, 0, 0, 0]
        };
        call!(d, CreateUnorderedAccessView(stage.out.0 => P, null_mut() => P,
                desc.as_ptr().cast() => *const [u8; 40], handle => usize) -> ());
    };
    let bytes = |cpu: usize| unsafe { (cpu as *const [u8; 24]).read_unaligned() };
    let (_other_heap, other) = heap(&d, true);
    uav(other, true);
    srv(dst, 4);
    uav(dst + inc, case != Case::WrongUav);
    let l = d.list(&a, stage.pso.0);
    stage.record(&l);
    assert_eq!(l.close(), S_OK);

    let (original, from) = heap(&d, false);
    let (staging, tmp) = heap(&d, false);
    srv(from, 4);
    uav(from + inc, false);
    assert_eq!(bytes(from + inc), bytes(other));
    call!(d, CopyDescriptorsSimple(2 => u32, tmp => usize, from => usize, 0 => u32) -> ());
    uav(from + inc, true);
    drop(original);

    if case == Case::WrongSrv {
        srv(tmp, 8);
        assert_eq!(bytes(tmp), bytes(dst));
    }
    // Gather separate sources into one range, skipping an empty range.
    let destinations = [dst, dst];
    let sizes = [0u32, 2];
    let sources = [tmp, tmp + inc];
    call!(d, CopyDescriptors(2 => u32, destinations.as_ptr() => *const usize,
            sizes.as_ptr() => *const u32, 2 => u32, sources.as_ptr() => *const usize,
            null() => *const u32, 0 => u32) -> ());
    if matches!(case, Case::Inline | Case::WrongUav) {
        if case == Case::WrongUav {
            uav(tmp + inc, true);
        } else {
            uav(dst + inc, true);
        }
        assert!(unsafe {
            d3d12::descheap::copy_one_resource_descriptor_inline(dst + inc, tmp + inc)
        });
    }
    assert_eq!(bytes(dst + inc), bytes(other));
    drop(staging);
    d3d12::cs::flush();

    // Reproduce ownership by a deferred GPU drop deterministically.
    // The D3D object dies, but the exact same storage and bytes survive.
    let _storage = match case {
        Case::ReleasedResource => {
            let storage = unsafe { d3d12::resource::from_ptr(src.0) }
                .unwrap()
                .r
                .clone();
            drop(src);
            (Some(storage), None)
        }
        Case::ReleasedHeap => {
            let storage = unsafe { d3d12::descheap::from_ptr(stage.heap.0) }
                .unwrap()
                .h
                .clone();
            drop(stage.heap);
            (None, Some(storage))
        }
        _ => (None, None),
    };
    let rejection = match case {
        Case::Gather | Case::Inline => None,
        Case::WrongSrv => Some("slot 60: incompatible live view"),
        Case::WrongUav => Some("slot 61: incompatible live view"),
        Case::ReleasedResource | Case::ReleasedHeap => Some("D3D owner was released"),
    };
    let before = q.metal_queue().last_submitted();
    q.execute(&[&l]);
    if let Some(reason) = rejection {
        assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        let why = d.diagnostic();
        assert!(why.contains(reason), "{why}");
        q.metal_queue().wait_idle();
        assert_eq!(q.metal_queue().last_submitted(), before);
        assert_eq!(stage.read.read::<18>(), [G; 18]);
    } else {
        if d.reason() != S_OK {
            panic!("{}", d.diagnostic());
        }
        q.sync(&f, 2);
        assert_eq!(
            stage.read.read::<18>(),
            [G, 1, G, 1, 25, 0, G, 1, 49, 0, G, 1, 0, 0, G, 0, G, G]
        );
    }
    eprintln!("guest equal-byte descriptor copies {case:?}, guards matched");
}
