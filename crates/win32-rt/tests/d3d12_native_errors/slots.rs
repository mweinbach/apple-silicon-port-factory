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

pub(super) fn run() {
    for bad_slot in [None, Some(60), Some(61)] {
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
        uav(dst + inc, bad_slot.is_none());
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

        if bad_slot == Some(60) {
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
        if bad_slot == Some(61) {
            uav(tmp + inc, true);
        } else {
            uav(dst + inc, true);
        }
        assert!(unsafe {
            d3d12::descheap::copy_one_resource_descriptor_inline(dst + inc, tmp + inc)
        });
        assert_eq!(bytes(dst + inc), bytes(other));
        drop(staging);
        d3d12::cs::flush();

        let before = q.metal_queue().last_submitted();
        q.execute(&[&l]);
        if let Some(index) = bad_slot {
            assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
            let why = d.diagnostic();
            assert!(
                why.contains(&format!("slot {index}: incompatible live view")),
                "{why}"
            );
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
        eprintln!("guest equal-byte descriptor copies, rejected slot {bad_slot:?}, guards matched");
    }
}
