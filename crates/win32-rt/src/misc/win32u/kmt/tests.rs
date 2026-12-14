use super::*;
use std::ptr::{null, null_mut};

unsafe fn open_adapter() -> Option<u32> {
    let luid = dxgi::adapter_luid();
    let mut packet = [luid as u32, (luid >> 32) as u32, u32::MAX];
    let status = adapter::open_from_luid(packet.as_mut_ptr().cast());
    if luid == 0 {
        assert_eq!(status, INVALID);
        assert_eq!(packet[2], u32::MAX);
        return None;
    }
    assert_eq!(status, STATUS_SUCCESS);
    Some(packet[2])
}

unsafe fn make_device(adapter: u32) -> u32 {
    let mut raw = [0xadu8; 66];
    let p = raw.as_mut_ptr().add(1);
    write(p, 0, adapter);
    write(p, 8, 0u32);
    assert_eq!(NtGdiDdDDICreateDevice(p), STATUS_SUCCESS);
    let device = read::<u32>(p, 12);
    assert_ne!(device, adapter);
    assert_eq!(device & 63, 0);
    assert_eq!(read::<u32>(p, 4), 0xadad_adad);
    for offset in [16, 32, 48] {
        assert_eq!(read::<u64>(p, offset), 0);
        assert_eq!(read::<u32>(p, offset + 8), 0);
        assert_eq!(read::<u32>(p, offset + 12), 0xadad_adad);
    }
    assert_eq!((raw[0], raw[65]), (0xad, 0xad));
    device
}

unsafe fn destroy_device(device: u32) {
    let p = (&device as *const u32).cast();
    assert_eq!(NtGdiDdDDIDestroyDevice(p), STATUS_SUCCESS);
    assert_eq!(NtGdiDdDDIDestroyDevice(p), INVALID);
}
unsafe fn close_adapter(adapter: u32) {
    assert_eq!(
        adapter::NtGdiDdDDICloseAdapter((&adapter as *const u32).cast()),
        STATUS_SUCCESS
    );
}

#[test]
fn kmt_device_limits_stop_and_unaligned_memory_budget() {
    unsafe {
        assert_eq!(NtGdiDdDDICreateDevice(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDIDestroyDevice(null()), INVALID);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDISetVidPnSourceOwner(null()), INVALID);
        assert_eq!(NtGdiDdDDIGetDeviceState(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDIWaitForVerticalBlankEvent(null()), INVALID);
        let mut invalid = [0xadu8; 64];
        assert_eq!(NtGdiDdDDICreateDevice(invalid.as_mut_ptr()), INVALID);
        assert_eq!(invalid, [0xad; 64]);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let device = make_device(adapter);
        let mut raw = [0xcdu8; 58];
        let p = raw.as_mut_ptr().add(1);
        write(p, 0, 0u64);
        write(p, 8, adapter);
        write(p, 12, 2u32);
        write(p, 48, 0u32);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), INVALID);
        assert_eq!(read::<[u8; 32]>(p, 16), [0xcd; 32]);
        write(p, 12, 0u32);
        write(p, 0, 0xdead_beefu64);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), INVALID_HANDLE);
        assert_eq!(read::<[u8; 32]>(p, 16), [0xcd; 32]);
        write(p, 0, crate::handles::CURRENT_PROCESS);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), STATUS_SUCCESS);
        let [budget, usage, reserved, available] = read::<[u64; 4]>(p, 16);
        assert!(usage <= budget);
        assert_eq!((reserved, available), (0, budget / 2));
        write(p, 12, 1u32);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), STATUS_SUCCESS);
        assert_eq!(read::<[u64; 4]>(p, 16), [0; 4]);
        assert_eq!((raw[0], raw[57]), (0xcd, 0xcd));
        close_adapter(adapter);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), INVALID);

        let mut query = [device, 2, 99, 0x88];
        let q = query.as_mut_ptr().cast();
        assert_eq!(NtGdiDdDDISetQueuedLimit(q), STATUS_SUCCESS);
        assert_eq!(query, [device, 2, DEFAULT_LIMIT, 0x88]);
        for (input, expected) in [(7, 7), (0, DEFAULT_LIMIT)] {
            write(q, 4, [1u32, input]);
            assert_eq!(NtGdiDdDDISetQueuedLimit(q), STATUS_SUCCESS);
            write(q, 4, [2u32, u32::MAX]);
            assert_eq!(NtGdiDdDDISetQueuedLimit(q), STATUS_SUCCESS);
            assert_eq!(query, [device, 2, expected, 0x88]);
        }
        write(q, 4, 1u32);
        assert_eq!(NtGdiDdDDIGetDeviceState(q), STATUS_SUCCESS);
        assert_eq!(query[2], 1);
        let reason = [device, 0x8000_0006];
        assert_eq!(
            NtGdiDdDDIMarkDeviceAsError(reason.as_ptr().cast()),
            STATUS_SUCCESS
        );
        assert_eq!(NtGdiDdDDISetQueuedLimit(q), REMOVED);
        assert_eq!(NtGdiDdDDIGetDeviceState(q), STATUS_SUCCESS);
        assert_eq!(query[2], 4);
        destroy_device(device);
        assert_eq!(NtGdiDdDDIGetDeviceState(q), INVALID);
        assert_eq!(query[2], 4);
    }
}

#[test]
fn kmt_source_ownership_is_atomic_and_interacts_with_dxgi() {
    use crate::com::{com_call_release, com_call_slot};
    const OCCLUDED: NTSTATUS = 0xc01e_0006u32 as i32;
    const BUSY: NTSTATUS = 0xc01e_0342u32 as i32;
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let Some(adapter) = open_adapter() else {
            return;
        };
        let (first, second) = (make_device(adapter), make_device(adapter));
        let check = [adapter, 0];
        let query = || adapter::NtGdiDdDDICheckVidPnExclusiveOwnership(check.as_ptr().cast());
        let change = |device: u32, modes: &[u32], sources: &[u32]| {
            let owner = [
                device as u64,
                modes.as_ptr() as u64,
                sources.as_ptr() as u64,
                modes.len() as u64,
            ];
            NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr().cast())
        };
        let mut factory = null_mut();
        let mut output = null_mut();
        assert_eq!(
            crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory),
            0
        );
        assert_eq!(dxgi::primary_output(factory.cast(), &mut output), 0);
        let id = check.as_ptr() as u64;
        assert_eq!(change(first, &[1], &[0]), BUSY);
        assert_eq!(change(first, &[3], &[0]), INVALID);
        assert_eq!(change(first, &[2], &[u32::MAX]), INVALID_SOURCE);
        assert_eq!(query(), STATUS_SUCCESS);
        assert_eq!(change(first, &[2], &[0]), STATUS_SUCCESS);
        assert_eq!(query(), OCCLUDED);
        assert_eq!(change(second, &[2], &[0]), BUSY);
        assert_eq!(change(first, &[4], &[0]), INVALID);
        assert_eq!(change(second, &[0], &[0]), STATUS_SUCCESS);
        assert_eq!(query(), OCCLUDED);
        assert!(com_call_slot(output, 11, id, 1, 0) < 0);
        destroy_device(first);
        assert_eq!(query(), STATUS_SUCCESS);
        assert_eq!(com_call_slot(output, 11, id, 1, 0), 0);
        assert_eq!(change(second, &[2], &[0]), BUSY);
        let _ = com_call_slot(output, 12, 0, 0, 0);
        assert_eq!(change(second, &[4], &[0]), STATUS_SUCCESS);
        assert_eq!(query(), STATUS_SUCCESS);
        assert_eq!(change(second, &[2], &[0]), INVALID);
        let release = [second as u64, 0, 0, 0];
        assert_eq!(
            NtGdiDdDDISetVidPnSourceOwner(release.as_ptr().cast()),
            STATUS_SUCCESS
        );
        assert_eq!(change(second, &[2], &[0]), STATUS_SUCCESS);
        assert_eq!(
            NtGdiDdDDIReleaseProcessVidPnSourceOwners(crate::handles::CURRENT_PROCESS),
            STATUS_SUCCESS
        );
        assert_eq!(query(), STATUS_SUCCESS);
        com_call_release(output);
        com_call_release(factory);
        destroy_device(second);
        close_adapter(adapter);
    }
}

unsafe fn own_output(device: u32, source: u32, mode: u32) -> NTSTATUS {
    let p = [
        device as u64,
        std::ptr::addr_of!(mode) as u64,
        std::ptr::addr_of!(source) as u64,
        1,
    ];
    NtGdiDdDDISetVidPnSourceOwner(p.as_ptr().cast())
}

#[test]
fn kmt_display_modes_use_exact_rationals_and_preserve_short_lists() {
    unsafe {
        assert_eq!(NtGdiDdDDIGetDisplayModeList(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDIGetMultisampleMethodList(null_mut()), INVALID);
        let mut bad = [0xa5; 40];
        assert_eq!(NtGdiDdDDIGetDisplayModeList(bad.as_mut_ptr()), INVALID);
        assert_eq!(bad, [0xa5; 40]);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let mut input = [0; 42];
        let p = input.as_mut_ptr().add(1);
        write(p, 0, adapter);
        assert_eq!(NtGdiDdDDIGetDisplayModeList(p), 0);
        let n = read::<u32>(p, 16);
        let monitor = &crate::macos::display::monitors()[0];
        let modes = monitor.effective_modes(crate::macos::single_surface_mode());
        assert_eq!(n as usize, modes.len());
        assert_ne!(n, 0);
        let mut bytes = vec![0xabu8; modes.len() * 44 + 2];
        let out = bytes.as_mut_ptr().add(1);
        write(p, 8, out);
        write(p, 16, n - 1);
        assert_eq!(NtGdiDdDDIGetDisplayModeList(p), 0xc000_0023u32 as i32);
        assert!(bytes.iter().all(|&b| b == 0xab));
        assert_eq!(read::<u32>(p, 16), n);
        assert_eq!(NtGdiDdDDIGetDisplayModeList(p), 0);
        for (i, mode) in modes.iter().enumerate() {
            assert_eq!(
                read::<[u32; 11]>(out, 44 * i),
                [
                    mode.width,
                    mode.height,
                    22,
                    mode.refresh_hz_rounded(),
                    mode.refresh_num,
                    mode.refresh_den,
                    1,
                    1,
                    0,
                    0,
                    0
                ]
            );
        }
        assert_eq!((bytes[0], *bytes.last().unwrap()), (0xab, 0xab));
        write(p, 4, u32::MAX);
        assert_eq!(NtGdiDdDDIGetDisplayModeList(p), 0xc01e_0333u32 as i32);
        write(p, 4, [0u32, 1024, 768, 22]);
        assert_eq!(NtGdiDdDDIGetMultisampleMethodList(p), 0);
        let expected: Vec<_> = [2, 4, 8, 16]
            .into_iter()
            .filter(|&s| {
                crate::d3d12::mtl::device()
                    .unwrap()
                    .supports_sample_count(s)
            })
            .collect();
        assert_eq!(read::<u32>(p, 32) as usize, expected.len());
        let mut list = [[0u32; 3]; 4];
        write(p, 24, list.as_mut_ptr());
        assert_eq!(NtGdiDdDDIGetMultisampleMethodList(p), 0);
        for (method, samples) in list.iter().zip(expected) {
            assert_eq!(*method, [samples, 1, 0]);
        }
        close_adapter(adapter);
    }
}

#[test]
fn kmt_gamma_follows_exclusive_ownership_and_local_dc_override() {
    use crate::misc::gdi32;
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        assert_eq!(NtGdiDdDDISetGammaRamp(null()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let device = make_device(adapter);
        let name: Vec<_> = "DISPLAY".encode_utf16().chain([0]).collect();
        let dc = gdi32::CreateDCW(name.as_ptr(), null(), null(), null());
        assert_ne!(dc, 0);
        let source = gdi32::display_dc_source(dc).unwrap();
        let mut initial = [0u16; 768];
        assert_eq!(gdi32::GetDeviceGammaRamp(dc, initial.as_mut_ptr()), 1);
        let curve: [u16; 768] = std::array::from_fn(|i| (i as u16 & 255) * 129);
        let mut bytes = [0u8; 1537];
        let rgb = bytes.as_mut_ptr().add(1);
        write(rgb, 0, curve);
        let mut p = [0; 32];
        let packet = p.as_mut_ptr();
        write(packet, 0, [device, source, 2]);
        write(packet, 16, rgb);
        write(packet, 24, 1536u32);
        assert_eq!(NtGdiDdDDISetGammaRamp(packet), ACCESS_DENIED);
        assert_eq!(own_output(device, source, 2), 0);
        assert_eq!(NtGdiDdDDISetGammaRamp(packet), 0);
        write(rgb, 0, u16::MAX);
        assert_eq!(NtGdiDdDDISetGammaRamp(packet), INVALID);
        let mut observed = [0u16; 768];
        assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), 1);
        assert_eq!(observed, curve);
        write(packet, 8, 1u32);
        write(packet, 16, 0u64);
        write(packet, 24, 0u32);
        assert_eq!(NtGdiDdDDISetGammaRamp(packet), 0);
        assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), 1);
        assert_eq!(observed, initial);
        write(rgb, 0, curve);
        write(packet, 8, 2u32);
        write(packet, 16, rgb);
        write(packet, 24, 1536u32);
        assert_eq!(NtGdiDdDDISetGammaRamp(packet), 0);
        assert_eq!(gdi32::SetDeviceGammaRamp(dc, initial.as_ptr()), 1);
        assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), 1);
        assert_eq!(observed, initial);
        assert_eq!(gamma_for_dc(source), Some(curve));
        destroy_device(device);
        assert!(gamma_for_dc(source).is_none());
        assert_eq!(gdi32::DeleteDC(dc), 1);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_color_fill_validates_every_dirty_rect_before_writing() {
    use crate::misc::gdi32;
    use crate::user32::{window, RECT, WNDPROC_HANDLE_DEF_WINDOW_W};
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        assert_eq!(NtGdiDdDDIPresent(null()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let device = make_device(adapter);
        let hwnd =
            window::create_virtual_dialog_hwnd("KmtColorFill", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W)
                as crate::types::HWND;
        let dc = window::GetDC(hwnd);
        assert_ne!(dc, 0);
        let old = gdi32::GetPixel(dc, 10, 10);
        let mut rectangles = [RECT::new(0, 0, 12, 12), RECT::new(42, 31, 38, 37)];
        let mut packet = [0u8; 361];
        let p = packet.as_mut_ptr().add(1);
        write(p, 0, device);
        write(p, 8, hwnd);
        write(p, 28, 0xff12_3456u32);
        write(p, 32, RECT::new(8, 8, 45, 45));
        write(p, 64, 2u32);
        write(p, 72, rectangles.as_ptr());
        write(p, 88, 0x42u32);
        assert_eq!(NtGdiDdDDIPresent(p), INVALID);
        assert_eq!(gdi32::GetPixel(dc, 10, 10), old);
        rectangles[1] = RECT::new(32, 31, 38, 37);
        write(p, 72, rectangles.as_ptr());
        assert_eq!(NtGdiDdDDIPresent(p), 0);
        assert_eq!(gdi32::GetPixel(dc, 10, 10), 0x0056_3412);
        assert_eq!(gdi32::GetPixel(dc, 32, 31), 0x0056_3412);
        assert_eq!(gdi32::GetPixel(dc, 7, 7), old);
        window::ReleaseDC(hwnd, dc);
        window::DestroyWindow(hwnd);
        assert_eq!(NtGdiDdDDIPresent(p), INVALID);
        destroy_device(device);
        close_adapter(adapter);
    }
}

fn event_handle() -> HANDLE {
    crate::handles::insert(std::sync::Arc::new(crate::handles::Event::new(
        false, false, None,
    )))
}

fn signaled(h: HANDLE) -> bool {
    use crate::handles::{wait_single_handle, WaitResult};
    match wait_single_handle(h, Some(std::time::Duration::ZERO), false) {
        WaitResult::Object(0) => true,
        WaitResult::Timeout => false,
        other => panic!("event wait failed {other:?}"),
    }
}

unsafe fn fence(device: u32, flags: u32, initial: u64) -> (u32, u32, *const u64) {
    let mut bytes = [0u8; 98];
    bytes[0] = 0xbb;
    bytes[97] = 0xdd;
    let p = bytes.as_mut_ptr().add(1);
    write(p, 0, device);
    write(p, 8, [5u32, flags]);
    write(p, 16, initial);
    write(p, 32, 0xdead_beef_u64);
    assert_eq!(NtGdiDdDDICreateSynchronizationObject2(p), 0);
    let value = read::<*const u64>(p, 24);
    assert!(!value.is_null());
    assert_eq!(value.read_unaligned(), initial);
    assert_eq!(read::<u64>(p, 32), 0);
    assert_eq!((bytes[0], bytes[97]), (0xbb, 0xdd));
    (read(p, 88), read(p, 80), value)
}

unsafe fn release_sync(token: u32) {
    let p = std::ptr::addr_of!(token).cast();
    assert_eq!(NtGdiDdDDIDestroySynchronizationObject(p), 0);
    assert_eq!(NtGdiDdDDIDestroySynchronizationObject(p), INVALID);
}

unsafe fn signal_cpu(device: u32, handles: &[u32], values: &[u64], flags: u32) -> NTSTATUS {
    assert_eq!(handles.len(), values.len());
    let mut bytes = [0u8; 33];
    let p = bytes.as_mut_ptr().add(1);
    write(p, 0, [device, handles.len() as u32]);
    write(p, 8, handles.as_ptr());
    write(p, 16, values.as_ptr());
    write(p, 24, flags);
    NtGdiDdDDISignalSynchronizationObjectFromCpu(p)
}

unsafe fn wait_cpu(
    device: u32,
    handles: &[u32],
    values: &[u64],
    event: HANDLE,
    any: bool,
) -> NTSTATUS {
    assert_eq!(handles.len(), values.len());
    let mut bytes = [0u8; 41];
    let p = bytes.as_mut_ptr().add(1);
    write(p, 0, [device, handles.len() as u32]);
    write(p, 8, handles.as_ptr());
    write(p, 16, values.as_ptr());
    write(p, 24, event);
    write(p, 32, any as u32);
    NtGdiDdDDIWaitForSynchronizationObjectFromCpu(p)
}

#[test]
fn kmt_monitored_waits_are_atomic_and_keep_aliases_alive() {
    unsafe {
        assert_eq!(NtGdiDdDDICreateSynchronizationObject2(null_mut()), INVALID);
        assert_eq!(
            NtGdiDdDDISignalSynchronizationObjectFromCpu(null()),
            INVALID
        );
        assert_eq!(
            NtGdiDdDDIWaitForSynchronizationObjectFromCpu(null()),
            INVALID
        );
        let Some(adapter) = open_adapter() else {
            return;
        };
        let device = make_device(adapter);
        let (first, global, cpu) = fence(device, 1, 7);
        let (second, _, cpu2) = fence(device, 0, 11);
        assert_ne!(global, 0);
        let mut alias = [0u32; 18];
        alias[0] = global;
        assert_eq!(
            NtGdiDdDDIOpenSynchronizationObject(alias.as_mut_ptr().cast()),
            0
        );
        let handle = alias[1];
        assert_ne!(handle, first);
        let (any, all) = (event_handle(), event_handle());
        let pair = [first, second];
        assert_eq!(wait_cpu(device, &pair, &[8, 12], any, true), 0);
        assert_eq!(wait_cpu(device, &pair, &[8, 12], all, false), 0);
        assert!(!signaled(any) && !signaled(all));
        assert_eq!(signal_cpu(device, &pair, &[8, 10], 0), INVALID);
        assert_eq!(signal_cpu(device, &[first, handle], &[8, 9], 0), INVALID);
        assert_eq!(signal_cpu(device, &[first, 0], &[8, 11], 0), INVALID);
        assert_eq!(cpu.read_unaligned(), 7);
        assert_eq!(cpu2.read_unaligned(), 11);
        assert_eq!(signal_cpu(device, &[handle], &[8], 0), 0);
        assert!(signaled(any) && !signaled(all));
        assert_eq!(signal_cpu(device, &[second], &[12], 0), 0);
        assert!(signaled(all));
        assert_eq!(wait_cpu(device, &pair, &[8, 12], null_mut(), false), 0);
        assert_eq!(signal_cpu(device, &pair, &[1, 3], 4), 0);
        assert_eq!((cpu.read_unaligned(), cpu2.read_unaligned()), (1, 3));
        release_sync(first);
        assert_eq!(signal_cpu(device, &[first], &[42], 0), INVALID);
        assert_eq!(signal_cpu(device, &[handle], &[42], 0), 0);
        assert_eq!(cpu.read_unaligned(), 42);
        release_sync(handle);
        assert_eq!(
            NtGdiDdDDIOpenSynchronizationObject(alias.as_mut_ptr().cast()),
            INVALID
        );
        assert_eq!(alias[1], handle);
        release_sync(second);
        assert!(crate::handles::close(any) && crate::handles::close(all));
        destroy_device(device);
        close_adapter(adapter);
    }
}

unsafe fn new_context(device: u32, virtual_addressing: bool) -> u32 {
    let mut bytes = [0u8; 97];
    let p = bytes.as_mut_ptr().add(1);
    write(p, 0, device);
    if virtual_addressing {
        assert_eq!(NtGdiDdDDICreateContextVirtual(p), 0);
    } else {
        assert_eq!(NtGdiDdDDICreateContext(p), 0);
        assert_ne!(read::<usize>(p, 40), 0);
        assert_eq!(read::<u32>(p, 48), 4096);
        assert_eq!(read::<u64>(p, 88), 0);
    }
    read(p, 32)
}

unsafe fn event_after(contexts: &[u32], event: HANDLE) -> NTSTATUS {
    let mut bytes = [0; 96];
    let p = bytes.as_mut_ptr();
    write(p, 16, [2u32, contexts.len() as u32]);
    write(p, 24, contexts.as_ptr());
    write(p, 32, event);
    NtGdiDdDDISignalSynchronizationObjectFromGpu2(p)
}

#[test]
fn kmt_contexts_drain_broadcast_fences_and_legacy_semaphores_in_fifo_order() {
    unsafe {
        assert_eq!(NtGdiDdDDICreateContext(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDICreateContextVirtual(null_mut()), INVALID);
        assert_eq!(
            NtGdiDdDDISignalSynchronizationObjectFromGpu2(null()),
            INVALID
        );
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let a = new_context(d, false);
        let b = new_context(d, true);
        let fire = event_handle();
        let mut semaphore = [0u32; 19];
        semaphore[..4].copy_from_slice(&[d, 2, 1, 2]);
        let create = semaphore.as_mut_ptr().cast();
        assert_eq!(NtGdiDdDDICreateSynchronizationObject(create), INVALID);
        semaphore[3] = 0;
        assert_eq!(NtGdiDdDDICreateSynchronizationObject(create), 0);
        let sem = semaphore[18];
        assert_ne!(sem, 0);
        let mut legacy = [0u32; 35];
        legacy[..3].copy_from_slice(&[a, 1, sem]);
        assert_eq!(
            NtGdiDdDDIWaitForSynchronizationObject(legacy.as_ptr().cast()),
            0
        );
        assert_eq!(event_after(&[a], fire), 0);
        assert!(!signaled(fire));
        legacy[0] = b;
        assert_eq!(
            NtGdiDdDDISignalSynchronizationObject(legacy.as_ptr().cast()),
            0
        );
        assert!(signaled(fire));
        release_sync(sem);

        let (token, _, cpu) = fence(d, 0, 1);
        let target = 0x1234_5600_0001u64;
        let mut packet = [0u8; 80];
        let p = packet.as_mut_ptr();
        write(p, 0, [a, 1]);
        write(p, 8, std::ptr::addr_of!(token));
        write(p, 16, std::ptr::addr_of!(target));
        assert_eq!(NtGdiDdDDIWaitForSynchronizationObjectFromGpu(p), 0);
        assert_eq!(event_after(&[a, a], fire), INVALID);
        assert_eq!(event_after(&[a, b], fire), 0);
        assert!(!signaled(fire));
        assert_eq!(signal_cpu(d, &[token], &[target - 1], 0), 0);
        assert!(!signaled(fire));
        assert_eq!(signal_cpu(d, &[token], &[target], 0), 0);
        assert!(signaled(fire));
        let larger = target + 1;
        write(p, 0, b);
        write(p, 16, std::ptr::addr_of!(larger));
        assert_eq!(NtGdiDdDDISignalSynchronizationObjectFromGpu(p), 0);
        assert_eq!(cpu.read_unaligned(), larger);
        assert_eq!(NtGdiDdDDIWaitForIdle(std::ptr::addr_of!(d).cast()), 0);
        release_sync(token);
        assert!(crate::handles::close(fire));
        assert_eq!(NtGdiDdDDIDestroyContext(std::ptr::addr_of!(a).cast()), 0);
        assert_eq!(
            NtGdiDdDDIDestroyContext(std::ptr::addr_of!(a).cast()),
            INVALID
        );
        destroy_device(d);
        assert_eq!(
            NtGdiDdDDIDestroyContext(std::ptr::addr_of!(b).cast()),
            INVALID
        );
        close_adapter(adapter);
    }
}

#[test]
fn kmt_render_resizes_transactionally_and_validates_priority_domains() {
    unsafe {
        assert_eq!(NtGdiDdDDIRender(null_mut()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let h = new_context(d, false);
        let mut pri = [h, (-3i32) as u32];
        let q = pri.as_mut_ptr().cast();
        assert_eq!(NtGdiDdDDISetContextSchedulingPriority(q), 0);
        write(q, 4, 8i32);
        assert_eq!(NtGdiDdDDISetContextSchedulingPriority(q), INVALID);
        assert_eq!(NtGdiDdDDIGetContextSchedulingPriority(q), 0);
        assert_eq!(pri[1] as i32, -3);
        write(q, 4, 1u32);
        assert_eq!(NtGdiDdDDISetContextInProcessSchedulingPriority(q), 0);
        write(q, 4, 2u32);
        assert_eq!(NtGdiDdDDISetContextInProcessSchedulingPriority(q), INVALID);
        assert_eq!(NtGdiDdDDIGetContextInProcessSchedulingPriority(q), 0);
        assert_eq!(pri[1], 1);
        let mut packet = [0u8; 369];
        let p = packet.as_mut_ptr().add(1);
        write(p, 0, h);
        write(p, 68, 1u32);
        write(p, 32, 16384u32);
        assert_eq!(NtGdiDdDDIRender(p), 0);
        let old = read::<*mut u8>(p, 24);
        assert_eq!(read::<u32>(p, 32), 16384);
        old.add(16383).write(0xdc);
        write(p, 68, 3u32);
        write(p, 32, 8192u32);
        write(p, 48, u32::MAX);
        assert_ne!(NtGdiDdDDIRender(p), 0);
        assert_eq!(read::<*mut u8>(p, 24), old);
        write(p, 68, 0u32);
        assert_eq!(NtGdiDdDDIRender(p), 0);
        assert_eq!(read::<u32>(p, 32), 16384);
        assert_eq!(old.add(16383).read(), 0xdc);
        write(p, 8, 1u32);
        assert_eq!(NtGdiDdDDIRender(p), UNSUPPORTED);
        destroy_device(d);
        close_adapter(adapter);
    }
}

#[repr(align(4096))]
struct Page([u8; 4096]);

unsafe fn make_heap(
    device: u32,
    address: *mut u8,
    len: usize,
    nt: bool,
    primary: bool,
    runtime: &[u8],
    private: &[u8],
) -> (u32, u32, u32) {
    let standard = [1u64, len as u64, 0];
    let mut data = [0u8; 97];
    let info = data.as_mut_ptr().add(1);
    write(info, 8, address);
    write(info, 16, private.as_ptr());
    write(info, 24, private.len() as u32);
    write(info, 32, primary as u32);
    let mut raw = [0u8; 73];
    let p = raw.as_mut_ptr().add(1);
    write(p, 0, device);
    write(p, 16, runtime.as_ptr());
    write(p, 24, runtime.len() as u32);
    write(p, 32, standard.as_ptr());
    write(p, 44, 1u32);
    write(p, 48, info);
    write(p, 56, 0x10023u32 | if nt { 64 } else { 0 });
    assert_eq!(NtGdiDdDDICreateAllocation2(p), 0);
    let resource = read::<u32>(p, 4);
    let global = read::<u32>(p, 8);
    let allocation = read::<u32>(info, 0);
    assert_ne!(resource, 0);
    assert_ne!(allocation, 0);
    assert_eq!(global, if nt { 0 } else { resource | 2 });
    (resource, global, allocation)
}

unsafe fn drop_resource(device: u32, resource: u32) -> NTSTATUS {
    let p = [device, resource, 0, 0, 0, 0];
    NtGdiDdDDIDestroyAllocation2(p.as_ptr().cast())
}

#[test]
fn kmt_existing_heap_aliases_share_locked_memory_and_metadata() {
    unsafe {
        assert_eq!(NtGdiDdDDICreateAllocation(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDILock2(null_mut()), INVALID);
        let mut invalid = [0xcc; 72];
        assert_eq!(NtGdiDdDDICreateAllocation2(invalid.as_mut_ptr()), INVALID);
        assert_eq!(invalid, [0xcc; 72]);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let other = make_device(adapter);
        let mut backing = Page([0x42; 4096]);
        let mut runtime = [1u8, 2, 3, 4];
        let private = [0x56u8, 0x79];
        let (resource, global, allocation) = make_heap(
            d,
            backing.0.as_mut_ptr(),
            4096,
            false,
            false,
            &runtime,
            &private,
        );
        runtime.fill(0);
        let access = [resource, std::process::id()];
        let mut adapter_info = [global as u64, 0, 0xccdd];
        let query_adapter = adapter_info.as_mut_ptr().cast();
        let mut config = [0u8; 32];
        let configure = config.as_mut_ptr();
        write(configure, 0, [d, resource]);
        write(configure, 16, crate::handles::CURRENT_PROCESS);
        assert_eq!(
            NtGdiDdDDICheckSharedResourceAccess(access.as_ptr().cast()),
            0
        );
        assert_eq!(NtGdiDdDDIConfigureSharedResource(configure), 0);
        assert_eq!(
            NtGdiDdDDICheckSharedResourceAccess(access.as_ptr().cast()),
            ACCESS_DENIED
        );
        assert_eq!(
            NtGdiDdDDIGetSharedResourceAdapterLuid(query_adapter),
            ACCESS_DENIED
        );
        assert_eq!(adapter_info[2], 0xccdd);
        write(configure, 24, 1u8);
        assert_eq!(NtGdiDdDDIConfigureSharedResource(configure), 0);
        assert_eq!(NtGdiDdDDIGetSharedResourceAdapterLuid(query_adapter), 0);
        assert_eq!(adapter_info[2], dxgi::adapter_luid());
        let mut query = [0u8; 32];
        let q = query.as_mut_ptr();
        write(q, 0, [other, global]);
        assert_eq!(NtGdiDdDDIQueryResourceInfo(q), 0);
        assert_eq!(read::<[u32; 4]>(q, 16), [4, 2, 0, 1]);
        let mut driver_out = [0u8; 2];
        let mut open = [0u8; 72];
        let p = open.as_mut_ptr();
        let mut alias = [0xcdu8; 80];
        write(p, 0, [other, global, 1]);
        write(p, 16, alias.as_mut_ptr());
        write(p, 24, runtime.as_mut_ptr());
        write(p, 32, 4u32);
        write(p, 56, driver_out.as_mut_ptr());
        write(p, 64, 1u32);
        assert_eq!(NtGdiDdDDIOpenResource2(p), INVALID);
        assert_eq!(alias, [0xcd; 80]);
        assert_eq!(runtime, [0; 4]);
        write(p, 64, 2u32);
        assert_eq!(NtGdiDdDDIOpenResource2(p), 0);
        assert_eq!(driver_out, private);
        assert_eq!(runtime, [1, 2, 3, 4]);
        let local = read::<u32>(alias.as_ptr(), 0);
        let opened = read::<u32>(p, 68);
        assert_ne!(opened, resource);
        assert_ne!(local, allocation);
        let mut raw = [0u8; 48];
        let lock = raw.as_mut_ptr();
        write(lock, 0, [d, local]);
        assert_eq!(NtGdiDdDDILock2(lock), INVALID);
        write(lock, 0, other);
        assert_eq!(NtGdiDdDDILock2(lock), 0);
        assert_eq!(read::<*mut u8>(lock, 16), backing.0.as_mut_ptr());
        read::<*mut u8>(lock, 16).add(71).write(0x55);
        assert_eq!(drop_resource(other, opened), 0xc01e_0102u32 as i32);
        assert_eq!(NtGdiDdDDIUnlock2(lock), 0);
        assert_eq!(NtGdiDdDDIUnlock2(lock), INVALID);
        write(lock, 0, [d, allocation]);
        assert_eq!(NtGdiDdDDILock(lock), 0);
        assert_eq!(read::<*const u8>(lock, 24).add(71).read(), 0x55);
        write(lock, 4, 1u32);
        write(lock, 8, std::ptr::addr_of!(allocation));
        assert_eq!(NtGdiDdDDIUnlock(lock), 0);
        let mut priority = 0xa000_0000u32;
        write(q, 0, [d, resource]);
        write(q, 16, 0u32);
        write(q, 24, std::ptr::addr_of_mut!(priority));
        assert_eq!(NtGdiDdDDISetAllocationPriority(q), 0);
        write(q, 0, [other, opened]);
        assert_eq!(NtGdiDdDDIQueryAllocationResidency(q), 0);
        assert_eq!(priority, 2);
        assert_eq!(NtGdiDdDDIGetAllocationPriority(q), 0);
        assert_eq!(priority, 0xa000_0000);
        write(q, 0, [adapter, other, 0x8000_0000, 0]);
        let changed = [5u8, 6, 7, 8];
        write(q, 16, changed.as_ptr());
        write(q, 24, [4u32, opened]);
        assert_eq!(NtGdiDdDDIEscape(q), 0);
        write(q, 0, [adapter, global]);
        write(q, 8, runtime.as_mut_ptr());
        write(q, 16, 4u32);
        assert_eq!(NtGdiDdDDIGetRuntimeData(q), 0);
        assert_eq!(runtime, changed);
        assert_eq!(drop_resource(d, resource), 0);
        assert_eq!(NtGdiDdDDIGetRuntimeData(q), 0);
        assert_eq!(drop_resource(other, opened), 0);
        assert_eq!(NtGdiDdDDIGetRuntimeData(q), INVALID);
        assert_eq!(runtime, changed);
        destroy_device(other);
        destroy_device(d);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_nt_tuple_retains_handles_after_originals_close() {
    use crate::misc::win32u::{keyed_mutex as keyed, ObjectAttributes, UnicodeString};
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        assert_eq!(
            NtGdiDdDDIShareObjects(0, null(), null(), 0, null_mut()),
            INVALID
        );
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let mut page = Page([0x77; 4096]);
        let (resource, _, _) = make_heap(d, page.0.as_mut_ptr(), 4096, true, false, &[], &[]);
        let (sync, _, cpu) = fence(d, 3, 44);
        let mut data = [0u8; 32];
        let p = data.as_mut_ptr();
        write(p, 28, 1u32);
        assert_eq!(keyed::NtGdiDdDDICreateKeyedMutex2(p), 0);
        let mutex = read::<u32>(p, 12);
        let tuple = [resource, mutex, sync];
        let mut utf16: Vec<_> = r"\BaseNamedObjects\Win32uTestTuple"
            .encode_utf16()
            .collect();
        let size = (utf16.len() * 2) as u16;
        let name = UnicodeString {
            length: size,
            maximum_length: size,
            _pad: 0,
            buffer: utf16.as_mut_ptr(),
        };
        let attrs = ObjectAttributes {
            length: 48,
            _pad: 0,
            root: 0,
            name: &name,
            attributes: 64,
            _pad2: 0,
            security: null(),
            qos: null(),
        };
        let mut shared = null_mut();
        assert_eq!(
            NtGdiDdDDIShareObjects(3, tuple.as_ptr(), &attrs, 1, &mut shared),
            0
        );
        let mut second = null_mut();
        assert_eq!(
            NtGdiDdDDIShareObjects(3, tuple.as_ptr(), &attrs, 1, &mut second),
            0xc000_0035u32 as i32
        );
        assert!(second.is_null());
        write(p, 0, 2u32);
        write(p, 8, std::ptr::addr_of!(attrs));
        assert_eq!(NtGdiDdDDIOpenNtHandleFromName(p), ACCESS_DENIED);
        write(p, 0, 1u32);
        assert_eq!(NtGdiDdDDIOpenNtHandleFromName(p), 0);
        second = read::<HANDLE>(p, 16);
        assert_ne!(second, shared);
        assert!(crate::handles::close(shared));
        assert_eq!(drop_resource(d, resource), 0);
        assert_eq!(
            keyed::NtGdiDdDDIDestroyKeyedMutex(std::ptr::addr_of!(mutex).cast()),
            0
        );
        release_sync(sync);
        let mut out = [0u8; 104];
        let o = out.as_mut_ptr();
        write(o, 0, d);
        write(o, 8, second);
        assert_eq!(NtGdiDdDDIQueryResourceInfoFromNtHandle(o), 0);
        assert_eq!(read::<[u32; 4]>(o, 24), [0, 0, 0, 1]);
        let mut info = [0u8; 80];
        write(o, 16, 1u32);
        write(o, 24, info.as_mut_ptr());
        write(o, 32, 0u32);
        assert_eq!(NtGdiDdDDIOpenResourceFromNtHandle(o), 0);
        let [opened, alias] = read::<[u32; 2]>(o, 80);
        let fence_alias = read::<u32>(o, 100);
        assert_ne!(opened, resource);
        assert_ne!(alias, mutex);
        assert_ne!(fence_alias, sync);
        assert!(crate::handles::close(second));
        assert_eq!(NtGdiDdDDIOpenNtHandleFromName(p), 0xc000_0034u32 as i32);
        assert_eq!(signal_cpu(d, &[fence_alias], &[55], 0), 0);
        assert_eq!(cpu.read_unaligned(), 55);
        release_sync(fence_alias);
        assert_eq!(
            keyed::NtGdiDdDDIDestroyKeyedMutex(std::ptr::addr_of!(alias).cast()),
            0
        );
        assert_eq!(drop_resource(d, opened), 0);
        destroy_device(d);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_guest_primary_tracks_owner_and_retires_on_close() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        assert_eq!(NtGdiDdDDIGetSharedPrimaryHandle(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDISetDisplayMode(null_mut()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let rect = crate::macos::display::monitors()[0].rect;
        let bytes = (rect.width() as usize * rect.height() as usize * 4 + 4095) & !4095;
        let mut pages = vec![0u8; bytes + 4096];
        let base = pages.as_mut_ptr();
        let addr = base.add(base.align_offset(4096));
        let (resource, global, allocation) = make_heap(d, addr, bytes, false, true, &[], &[]);
        let mut mode = [d, allocation, 1, 1, 0x5555, 0, 0];
        let mut get = [adapter, 0, 0xbaad];
        let p = mode.as_mut_ptr().cast();
        let q = get.as_mut_ptr().cast();
        assert_eq!(NtGdiDdDDISetDisplayMode(p), 0xc01e_0000u32 as i32);
        assert_eq!(own_output(d, 0, 2), 0);
        let mut ownership = [0u8; 32];
        let owner = ownership.as_mut_ptr();
        assert_eq!(NtGdiDdDDIQueryVidPnExclusiveOwnership(owner), 0);
        assert_eq!(read::<u32>(owner, 16), 0);
        assert_eq!(read::<u64>(owner, 20), dxgi::adapter_luid());
        assert_eq!(read::<u32>(owner, 28), 2);
        assert_eq!(NtGdiDdDDIGetSharedPrimaryHandle(q), 0);
        assert_eq!(get[2], 0);
        assert_eq!(NtGdiDdDDISetDisplayMode(p), 0);
        assert_eq!(mode[4], 0x5555);
        assert_eq!(NtGdiDdDDIGetSharedPrimaryHandle(q), 0);
        assert_eq!(get[2], global);
        assert_eq!(own_output(d, 0, 0), 0);
        assert_eq!(NtGdiDdDDIGetSharedPrimaryHandle(q), 0);
        assert_eq!(get[2], 0);
        assert_eq!(own_output(d, 0, 2), 0);
        assert_eq!(NtGdiDdDDISetDisplayMode(p), 0);
        assert_eq!(drop_resource(d, resource), 0);
        assert_eq!(NtGdiDdDDIGetSharedPrimaryHandle(q), 0);
        assert_eq!(get[2], 0);
        destroy_device(d);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_reservation_is_shared_with_dxgi_and_isolated_by_segment() {
    use crate::com::{com_call_release, com_call_slot};
    use crate::types::E_INVALIDARG;
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        assert_eq!(NtGdiDdDDIChangeVideoMemoryReservation(null()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let mut factory = null_mut();
        assert_eq!(
            crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory),
            0
        );
        let com = dxgi::new_adapter(factory.cast()).cast();
        let mut out = [0u64; 4];
        assert_eq!(com_call_slot(com, 14, 0, 0, out.as_mut_ptr() as u64), 0);
        assert_eq!(out[3], 0);
        assert_eq!(out[2], out[0] / 2);
        let mut bytes = [0u8; 57];
        let p = bytes.as_mut_ptr().add(1);
        write(p, 8, adapter);
        write(p, 16, 1024u64);
        assert_eq!(NtGdiDdDDIChangeVideoMemoryReservation(p), 0);
        assert_eq!(com_call_slot(com, 14, 0, 0, out.as_mut_ptr() as u64), 0);
        assert_eq!(out[3], 1024);
        assert_eq!(com_call_slot(com, 15, 0, 1, 1024), E_INVALIDARG);
        assert_eq!(com_call_slot(com, 15, 1, 0, 1024), E_INVALIDARG);
        assert_eq!(com_call_slot(com, 15, 0, 0, u64::MAX), E_INVALIDARG);
        write(p, 16, u64::MAX);
        assert_eq!(NtGdiDdDDIChangeVideoMemoryReservation(p), INVALID);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), 0);
        assert_eq!(read::<u64>(p, 32), 1024);
        assert_eq!(com_call_slot(com, 15, 0, 0, 4096), 0);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), 0);
        assert_eq!(read::<u64>(p, 32), 4096);
        write(p, 12, 1u32);
        assert_eq!(NtGdiDdDDIQueryVideoMemoryInfo(p), 0);
        assert_eq!(read::<u64>(p, 32), 0);
        write(p, 12, 0u32);
        write(p, 16, 0u64);
        write(p, 24, 0u32);
        assert_eq!(NtGdiDdDDIChangeVideoMemoryReservation(p), 0);
        assert_eq!(com_call_slot(com, 14, 0, 0, out.as_mut_ptr() as u64), 0);
        assert_eq!(out[3], 0);
        com_call_release(com);
        com_call_release(factory);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_hw_context_and_hw_queue_sync_fifo_and_lifecycle() {
    unsafe {
        assert_eq!(NtGdiDdDDICreateHwContext(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDIDestroyHwContext(null()), INVALID);
        assert_eq!(NtGdiDdDDICreateHwQueue(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDIDestroyHwQueue(null()), INVALID);
        assert_eq!(NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue(null()), INVALID);
        assert_eq!(
            NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(null()),
            INVALID
        );
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let other_dev = make_device(adapter);

        // Unaligned D3DKMT_CREATEHWCONTEXT with guard and padding checks.
        let mut ctx_raw = [0xabu8; 42];
        let cp = ctx_raw.as_mut_ptr().add(1);
        write(cp, 0, [d, 1u32, 0, 0, 0]);
        assert_eq!(NtGdiDdDDICreateHwContext(cp), INVALID);
        write(cp, 0, [d, 0u32, 0, 1, 0]);
        assert_eq!(NtGdiDdDDICreateHwContext(cp), INVALID);
        write(cp, 0, [d, 0u32, 0, 0, 8]);
        assert_eq!(NtGdiDdDDICreateHwContext(cp), UNSUPPORTED);
        write(cp, 0, [d, 0u32, 1, 0, 0]);
        write(cp, 24, 0u64);
        assert_eq!(NtGdiDdDDICreateHwContext(cp), STATUS_SUCCESS);
        let hw_ctx = read::<u32>(cp, 32);
        assert_ne!(hw_ctx, 0);
        assert_eq!(hw_ctx & 63, 0);
        assert_eq!(read::<u32>(cp, 20), 0xabab_abab);
        assert_eq!(read::<u32>(cp, 36), 0xabab_abab);
        assert_eq!((ctx_raw[0], ctx_raw[41]), (0xab, 0xab));

        // Second hw context on other_dev for cross-device rejection tests.
        let mut other_ctx_raw = [0u8; 40];
        write(other_ctx_raw.as_mut_ptr(), 0, other_dev);
        assert_eq!(
            NtGdiDdDDICreateHwContext(other_ctx_raw.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let other_hw_ctx = read::<u32>(other_ctx_raw.as_ptr(), 32);

        // Unaligned D3DKMT_CREATEHWQUEUE with flag & private-data validation.
        let mut q_raw = [0xcdu8; 50];
        let qp = q_raw.as_mut_ptr().add(1);
        write(qp, 0, [hw_ctx, 0x80u32, 0]);
        assert_eq!(NtGdiDdDDICreateHwQueue(qp), INVALID);
        write(qp, 0, [hw_ctx, 1u32, 0]); // DisableGpuTimeout unsupported
        assert_eq!(NtGdiDdDDICreateHwQueue(qp), UNSUPPORTED);
        write(qp, 0, [hw_ctx, 0x10u32, 0]); // UserModeSubmission unsupported
        assert_eq!(NtGdiDdDDICreateHwQueue(qp), UNSUPPORTED);
        write(qp, 0, [hw_ctx, 0u32, 4]); // PrivateDriverDataSize unsupported
        assert_eq!(NtGdiDdDDICreateHwQueue(qp), UNSUPPORTED);
        write(qp, 0, [hw_ctx, 8u32, 0]); // NoKmdAccess supported
        write(qp, 16, 0u64);
        assert_eq!(NtGdiDdDDICreateHwQueue(qp), STATUS_SUCCESS);
        let [q_a, pf_a] = read::<[u32; 2]>(qp, 24);
        let pf_a_cpu = read::<*const u64>(qp, 32);
        assert_ne!(q_a, 0);
        assert_ne!(pf_a, 0);
        assert!(!pf_a_cpu.is_null());
        assert_eq!(pf_a_cpu.read_unaligned(), 0);
        assert_eq!(read::<u64>(qp, 40), 0);
        assert_eq!(read::<u32>(qp, 12), 0xcdcd_cdcd);
        assert_eq!((q_raw[0], q_raw[49]), (0xcd, 0xcd));

        // Progress fence cannot be manually destroyed while hw queue lives.
        assert_eq!(
            NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(pf_a).cast()),
            INVALID
        );

        // Create second queue on same hw context and a NoBroadcastSignal queue.
        let mut q2_buf = [0u8; 48];
        write(q2_buf.as_mut_ptr(), 0, [hw_ctx, 0u32, 0]);
        assert_eq!(NtGdiDdDDICreateHwQueue(q2_buf.as_mut_ptr()), STATUS_SUCCESS);
        let q_b = read::<u32>(q2_buf.as_ptr(), 24);

        let mut q3_buf = [0u8; 48];
        write(q3_buf.as_mut_ptr(), 0, [hw_ctx, 2u32, 0]); // NoBroadcastSignal
        assert_eq!(NtGdiDdDDICreateHwQueue(q3_buf.as_mut_ptr()), STATUS_SUCCESS);
        let q_nobcast = read::<u32>(q3_buf.as_ptr(), 24);

        let mut q_other_buf = [0u8; 48];
        write(q_other_buf.as_mut_ptr(), 0, [other_hw_ctx, 0u32, 0]);
        assert_eq!(
            NtGdiDdDDICreateHwQueue(q_other_buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let q_other = read::<u32>(q_other_buf.as_ptr(), 24);

        // Monitored fences for FIFO ordering and broadcast signaling.
        let (f1, _, cpu1) = fence(d, 0, 1);
        let (f2, _, cpu2) = fence(d, 0, 5);

        // Wait on f1 >= 10 on q_a (unaligned packet).
        let mut w_raw = [0u8; 26];
        let wp = w_raw.as_mut_ptr().add(1);
        let target1 = 10u64;
        write(wp, 0, [q_a, 1u32]);
        write(wp, 8, std::ptr::addr_of!(f1));
        write(wp, 16, std::ptr::addr_of!(target1));
        assert_eq!(NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue(wp), STATUS_SUCCESS);

        // Broadcast signal f2 = 20 across [q_a, q_b]. Blocked behind q_a's wait.
        let pair = [q_a, q_b];
        let target2 = 20u64;
        let mut s_raw = [0u8; 42];
        let sp = s_raw.as_mut_ptr().add(1);
        // Reject EnqueueCpuEvent (bit 1), duplicate queue, cross-device, NoBroadcastSignal.
        write(sp, 0, [2u32, 1u32]);
        write(sp, 8, std::ptr::addr_of!(q_a));
        write(sp, 16, 1u32);
        write(sp, 24, std::ptr::addr_of!(f2));
        write(sp, 32, std::ptr::addr_of!(target2));
        assert_eq!(NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp), INVALID);
        let dup = [q_a, q_a];
        write(sp, 0, [0u32, 2u32]);
        write(sp, 8, dup.as_ptr());
        assert_eq!(NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp), INVALID);
        let cross = [q_a, q_other];
        write(sp, 8, cross.as_ptr());
        assert_eq!(NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp), INVALID);
        let nobcast = [q_a, q_nobcast];
        write(sp, 8, nobcast.as_ptr());
        assert_eq!(NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp), INVALID);

        // Single-queue signal on q_nobcast succeeds immediately.
        let val_nb = 6u64;
        write(sp, 0, [0u32, 1u32]);
        write(sp, 8, std::ptr::addr_of!(q_nobcast));
        write(sp, 32, std::ptr::addr_of!(val_nb));
        assert_eq!(
            NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp),
            STATUS_SUCCESS
        );
        assert_eq!(cpu2.read_unaligned(), 6);

        // Decreasing value without REWIND fails; with REWIND succeeds.
        let lower = 4u64;
        write(sp, 32, std::ptr::addr_of!(lower));
        assert_eq!(NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp), INVALID);
        write(sp, 0, [4u32, 1u32]);
        assert_eq!(
            NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp),
            STATUS_SUCCESS
        );
        assert_eq!(cpu2.read_unaligned(), 4);

        // Now submit the valid broadcast signal on [q_a, q_b].
        write(sp, 0, [0u32, 2u32]);
        write(sp, 8, pair.as_ptr());
        write(sp, 32, std::ptr::addr_of!(target2));
        assert_eq!(
            NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(sp),
            STATUS_SUCCESS
        );
        assert_eq!(cpu2.read_unaligned(), 4);

        // CPU signal below threshold keeps broadcast blocked; reaching threshold fires it.
        assert_eq!(signal_cpu(d, &[f1], &[9], 0), STATUS_SUCCESS);
        assert_eq!(cpu2.read_unaligned(), 4);
        assert_eq!(signal_cpu(d, &[f1], &[10], 0), STATUS_SUCCESS);
        assert_eq!(cpu1.read_unaligned(), 10);
        assert_eq!(cpu2.read_unaligned(), 20);
        assert_eq!(
            NtGdiDdDDIWaitForIdle(std::ptr::addr_of!(d).cast()),
            STATUS_SUCCESS
        );

        // Destroying q_a closes pf_a and rejects double destroy.
        assert_eq!(
            NtGdiDdDDIDestroyHwQueue(std::ptr::addr_of!(q_a).cast()),
            STATUS_SUCCESS
        );
        assert_eq!(
            NtGdiDdDDIDestroyHwQueue(std::ptr::addr_of!(q_a).cast()),
            INVALID
        );
        assert_eq!(
            NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(pf_a).cast()),
            INVALID
        );

        // Destroying hw_ctx cascades to remaining child queues q_b and q_nobcast.
        assert_eq!(
            NtGdiDdDDIDestroyHwContext(std::ptr::addr_of!(hw_ctx).cast()),
            STATUS_SUCCESS
        );
        assert_eq!(
            NtGdiDdDDIDestroyHwContext(std::ptr::addr_of!(hw_ctx).cast()),
            INVALID
        );
        assert_eq!(
            NtGdiDdDDIDestroyHwQueue(std::ptr::addr_of!(q_b).cast()),
            INVALID
        );
        assert_eq!(
            NtGdiDdDDIDestroyHwQueue(std::ptr::addr_of!(q_nobcast).cast()),
            INVALID
        );

        release_sync(f1);
        release_sync(f2);
        destroy_device(other_dev);
        assert_eq!(
            NtGdiDdDDIDestroyHwContext(std::ptr::addr_of!(other_hw_ctx).cast()),
            INVALID
        );
        assert_eq!(
            NtGdiDdDDIDestroyHwQueue(std::ptr::addr_of!(q_other).cast()),
            INVALID
        );
        destroy_device(d);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_query_process_offer_info_and_invalidate_cache() {
    unsafe {
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(null_mut()), INVALID);
        assert_eq!(NtGdiDdDDIInvalidateCache(null()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let d = make_device(adapter);
        let other = make_device(adapter);
        let mut backing = Page([0x22; 4096]);
        let (resource, _, allocation) =
            make_heap(d, backing.0.as_mut_ptr(), 4096, false, false, &[], &[]);

        // Validate D3DKMT_QUERYPROCESSOFFERINFO cbSize, process handle, padding & guards.
        let mut info_raw = [0xeeu8; 34];
        let ip = info_raw.as_mut_ptr().add(1);
        write(ip, 0, 24u32);
        write(ip, 8, crate::handles::CURRENT_PROCESS);
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(ip), INVALID);
        write(ip, 0, 32u32);
        write(ip, 8, 0xdead_beefusize);
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(ip), INVALID_HANDLE);
        write(ip, 8, crate::handles::CURRENT_PROCESS);
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(ip), STATUS_SUCCESS);
        let u0 = read::<u64>(ip, 16);
        let b0 = read::<u64>(ip, 24);
        assert_eq!(read::<u32>(ip, 4), 0xeeee_eeee);
        assert_eq!((info_raw[0], info_raw[33]), (0xee, 0xee));

        // D3DKMT_INVALIDATECACHE validation (unaligned).
        let mut inv_raw = [0x33u8; 26];
        let vp = inv_raw.as_mut_ptr().add(1);
        write(vp, 0, [other, allocation]);
        write(vp, 8, [0usize, 4096]);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), INVALID);
        write(vp, 0, [d, allocation]);
        write(vp, 8, [4096usize, 1]);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), INVALID);
        write(vp, 8, [usize::MAX, 16]);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), INVALID);
        write(vp, 8, [256usize, 1024]);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), STATUS_SUCCESS);
        write(vp, 8, [0usize, 4096]);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), STATUS_SUCCESS);
        assert_eq!((inv_raw[0], inv_raw[25]), (0x33, 0x33));

        // Offering increases DecommittableBytes by 4096, bumps uniqueness, blocks InvalidateCache.
        let mut offer = [0u8; 40];
        let op = offer.as_mut_ptr();
        write(op, 0, d);
        write(op, 16, std::ptr::addr_of!(allocation));
        write(op, 24, [1u32, 2, 0]);
        assert_eq!(NtGdiDdDDIOfferAllocations(op), STATUS_SUCCESS);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), 0xc01e_0102u32 as i32);
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(ip), STATUS_SUCCESS);
        let u1 = read::<u64>(ip, 16);
        let b1 = read::<u64>(ip, 24);
        assert_ne!(u1, u0);
        assert_eq!(b1, b0 + 4096);

        // Reclaiming restores bytes and bumps uniqueness again.
        let mut discarded = 1u32;
        let mut reclaim = [0u8; 40];
        let rp = reclaim.as_mut_ptr();
        write(rp, 0, d);
        write(rp, 16, std::ptr::addr_of!(allocation));
        write(rp, 24, std::ptr::addr_of_mut!(discarded));
        write(rp, 32, 1u32);
        assert_eq!(NtGdiDdDDIReclaimAllocations(rp), STATUS_SUCCESS);
        assert_eq!(discarded, 0);
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(ip), STATUS_SUCCESS);
        let u2 = read::<u64>(ip, 16);
        let b2 = read::<u64>(ip, 24);
        assert_ne!(u2, u1);
        assert_eq!(b2, b0);
        assert_eq!(NtGdiDdDDIInvalidateCache(vp), STATUS_SUCCESS);

        // Re-offer and destroy resource: bytes drop back to baseline and uniqueness advances.
        assert_eq!(NtGdiDdDDIOfferAllocations(op), STATUS_SUCCESS);
        assert_eq!(drop_resource(d, resource), STATUS_SUCCESS);
        assert_eq!(NtGdiDdDDIQueryProcessOfferInfo(ip), STATUS_SUCCESS);
        assert_ne!(read::<u64>(ip, 16), u2);
        assert_eq!(read::<u64>(ip, 24), b0);

        destroy_device(other);
        destroy_device(d);
        close_adapter(adapter);
    }
}

#[test]
fn kmt_shared_primary_lock_unlock_notifications() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        assert_eq!(NtGdiDdDDISharedPrimaryLockNotification(null()), INVALID);
        assert_eq!(NtGdiDdDDISharedPrimaryUnLockNotification(null()), INVALID);
        let Some(adapter) = open_adapter() else {
            return;
        };
        let luid = dxgi::adapter_luid();
        let monitors = crate::macos::display::monitors();
        if monitors.is_empty() {
            close_adapter(adapter);
            return;
        }
        let rect = monitors[0].rect;

        // Unaligned unlock before lock fails.
        let mut ul_raw = [0x77u8; 14];
        let up = ul_raw.as_mut_ptr().add(1);
        write(up, 0, luid);
        write(up, 8, 0u32);
        assert_eq!(NtGdiDdDDISharedPrimaryUnLockNotification(up), INVALID);
        write(up, 8, u32::MAX);
        assert_eq!(
            NtGdiDdDDISharedPrimaryUnLockNotification(up),
            INVALID_SOURCE
        );
        write(up, 0, 0u64);
        write(up, 8, 0u32);
        assert_eq!(NtGdiDdDDISharedPrimaryUnLockNotification(up), INVALID);

        // Unaligned lock validation (bad LUID, bad source, inverted/out-of-bounds rect).
        let mut lk_raw = [0x88u8; 30];
        let lp = lk_raw.as_mut_ptr().add(1);
        write(lp, 0, luid ^ 1);
        write(lp, 8, 0u32);
        write(lp, 12, [0i32, 0, 0, 0]);
        assert_eq!(NtGdiDdDDISharedPrimaryLockNotification(lp), INVALID);
        write(lp, 0, luid);
        write(lp, 8, u32::MAX);
        assert_eq!(
            NtGdiDdDDISharedPrimaryLockNotification(lp),
            INVALID_SOURCE
        );
        write(lp, 8, 0u32);
        write(lp, 12, [10i32, 10, 5, 20]); // inverted
        assert_eq!(NtGdiDdDDISharedPrimaryLockNotification(lp), INVALID);
        write(lp, 12, [0i32, 0, rect.width() + 1, rect.height()]); // out of bounds
        assert_eq!(NtGdiDdDDISharedPrimaryLockNotification(lp), INVALID);

        // Valid whole-primary (all-zero rect) and sub-rect nested locks.
        write(lp, 12, [0i32, 0, 0, 0]);
        assert_eq!(NtGdiDdDDISharedPrimaryLockNotification(lp), STATUS_SUCCESS);
        write(lp, 12, [0i32, 0, rect.width().min(16), rect.height().min(16)]);
        assert_eq!(NtGdiDdDDISharedPrimaryLockNotification(lp), STATUS_SUCCESS);
        assert_eq!((lk_raw[0], lk_raw[29]), (0x88, 0x88));

        // SetDisplayMode returns BUSY while a shared primary lock notification is active.
        let d = make_device(adapter);
        let bytes = (rect.width() as usize * rect.height() as usize * 4 + 4095) & !4095;
        let mut pages = vec![0u8; bytes + 4096];
        let base = pages.as_mut_ptr();
        let addr = base.add(base.align_offset(4096));
        let (resource, _, allocation) = make_heap(d, addr, bytes, false, true, &[], &[]);
        assert_eq!(own_output(d, 0, 2), STATUS_SUCCESS);
        let mut mode = [d, allocation, 1, 1, 0, 0, 0];
        assert_eq!(
            NtGdiDdDDISetDisplayMode(mode.as_mut_ptr().cast()),
            0xc01e_0102u32 as i32
        );

        // Unlock both nested locks; SetDisplayMode succeeds once unlocked.
        write(up, 0, luid);
        write(up, 8, 0u32);
        assert_eq!(NtGdiDdDDISharedPrimaryUnLockNotification(up), STATUS_SUCCESS);
        assert_eq!(
            NtGdiDdDDISetDisplayMode(mode.as_mut_ptr().cast()),
            0xc01e_0102u32 as i32
        );
        assert_eq!(NtGdiDdDDISharedPrimaryUnLockNotification(up), STATUS_SUCCESS);
        assert_eq!(NtGdiDdDDISharedPrimaryUnLockNotification(up), INVALID);
        assert_eq!((ul_raw[0], ul_raw[13]), (0x77, 0x77));
        assert_eq!(
            NtGdiDdDDISetDisplayMode(mode.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );

        assert_eq!(drop_resource(d, resource), STATUS_SUCCESS);
        destroy_device(d);
        close_adapter(adapter);
    }
}
