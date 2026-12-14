use super::*;
use std::ptr::null;
use std::sync::atomic::AtomicU32;

#[test]
fn core_api_sets_share_only_the_intended_shell_exports() {
    for (set, name, dll) in [
        (
            "api-ms-win-shcore-stream-l1-1-0",
            "SHCreateMemStream",
            "shlwapi",
        ),
        (
            "api-ms-win-shcore-scaling-l1-1-1",
            "GetDpiForMonitor",
            "user32",
        ),
        (
            "api-ms-win-shcore-path-l1-1-0",
            "CommandLineToArgvW",
            "shell32",
        ),
    ] {
        let entry = crate::lookup(set, name).expect(name);
        assert_eq!(Some(entry), crate::lookup(dll, name));
        assert_eq!(Some(entry), crate::lookup("SHCORE.DLL", name));
    }
    assert!(crate::lookup("shcore", "CreateWindowExW").is_none());
    assert!(crate::lookup("shcore", "PathMatchSpecW").is_none());
}

#[test]
fn scale_enum_uses_effective_monitor_dpi_and_has_a_failure_fallback() {
    unsafe {
        assert_eq!(scale_for_dpi(96), 100);
        assert_eq!(scale_for_dpi(120), 125);
        assert_eq!(scale_for_dpi(144), 150);
        assert_eq!(scale_for_dpi(192), 200);
        let mut raw = [0xa5; 6];
        let scale = raw.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(GetScaleFactorForMonitor(0, scale), E_INVALIDARG);
        assert_eq!(scale.read_unaligned(), GetScaleFactorForDevice(0));
        let monitor = crate::user32::monitor::MonitorFromPoint(0, 1);
        assert_eq!(GetScaleFactorForMonitor(monitor, scale), S_OK);
        assert_eq!(
            scale.read_unaligned(),
            scale_for_dpi(crate::user32::monitor::dpi_for_monitor(monitor).unwrap())
        );
        assert_eq!(GetScaleFactorForMonitor(monitor, null_mut()), E_POINTER);
        assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
    }
}

#[test]
fn shell_stream_helpers_check_counts_and_unaligned_stat_output() {
    unsafe {
        let stream = super::super::shlwapi::SHCreateMemStream(null(), 0);
        assert!(!stream.is_null());
        assert_eq!(IStream_Write(stream, b"abcd".as_ptr().cast(), 4), S_OK);
        assert_eq!(IStream_Size(stream, null_mut()), S_OK);
        let mut raw = [0xcdu8; 10];
        let size = raw.as_mut_ptr().add(1).cast::<u64>();
        assert_eq!(IStream_Size(stream, size), S_OK);
        assert_eq!(size.read_unaligned(), 4);
        assert_eq!((raw[0], raw[9]), (0xcd, 0xcd));
        assert_eq!(IStream_Reset(stream), S_OK);
        let mut buf = [0xabu8; 5];
        assert_eq!(IStream_Read(stream, buf.as_mut_ptr().cast(), 5), E_FAIL);
        assert_eq!(&buf, b"abcd\xab");
        assert_eq!(IStream_Reset(stream), S_OK);
        assert_eq!(IStream_Read(stream, buf.as_mut_ptr().cast(), 4), S_OK);
        assert_eq!(IStream_Read(stream, null_mut(), 1), E_POINTER);
        assert_eq!(IStream_Reset(null_mut()), E_POINTER);
        assert_eq!(com_call_release(stream), 0);
    }
}

#[test]
fn shell_stream_copy_tracks_both_cursors_and_requires_an_exact_transfer() {
    use super::super::shlwapi::SHCreateMemStream;

    let entry: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) -> HRESULT = IStream_Copy;
    assert_eq!(
        crate::lookup("shcore", "IStream_Copy"),
        Some(entry as *const ())
    );
    unsafe {
        let body: Vec<_> = (0..65551).map(|i| (i % 239) as u8).collect();
        let src = SHCreateMemStream(body.as_ptr(), body.len() as u32);
        let dst = SHCreateMemStream(null(), 0);
        assert!(!src.is_null() && !dst.is_null());
        assert_eq!(entry(null_mut(), dst, 3), E_POINTER);
        assert_eq!(entry(src, null_mut(), 3), E_POINTER);
        assert_eq!(entry(src, 1usize as *mut c_void, 3), E_POINTER);
        let mut first = 0u8;
        assert_eq!(IStream_Read(src, (&mut first as *mut u8).cast(), 1), S_OK);
        assert_eq!(first, body[0]);
        assert_eq!(IStream_Write(dst, b"x".as_ptr().cast(), 1), S_OK);
        assert_eq!(entry(src, dst, 0), S_OK);
        assert_eq!(entry(src, dst, 65541), S_OK);
        assert_eq!(entry(src, dst, 20), E_FAIL);
        let mut size = 0;
        assert_eq!(IStream_Size(dst, &mut size), S_OK);
        assert_eq!(size, body.len() as u64);
        assert_eq!(IStream_Reset(dst), S_OK);
        let mut copied = vec![0xffu8; body.len() + 2];
        assert_eq!(
            IStream_Read(dst, copied.as_mut_ptr().add(1).cast(), body.len() as u32),
            S_OK
        );
        assert_eq!((copied[0], copied[1], copied[body.len() + 1]), (0xff, b'x', 0xff));
        assert_eq!(&copied[2..=body.len()], &body[1..]);
        assert_eq!(com_call_release(dst), 0);
        assert_eq!(com_call_release(src), 0);
    }
}

#[test]
fn shell_stream_copy_preserves_write_failure_and_rejects_short_success() {
    const FULL: HRESULT = 0x8003_0070u32 as i32; // STG_E_MEDIUMFULL
    unsafe extern "win64" fn write(
        _this: *mut c_void,
        _data: *const c_void,
        count: u32,
        done: *mut u32,
    ) -> HRESULT {
        done.write_unaligned(count.saturating_sub(1));
        if count == 2 { FULL } else { S_OK }
    }
    unsafe {
        let src = super::super::shlwapi::SHCreateMemStream(b"data!".as_ptr(), 5);
        let table = crate::com::register_vtable([0, 0, 0, 0, write as *const () as usize]);
        let mut storage = [0xccu8; 10];
        let iface = storage.as_mut_ptr().add(1).cast::<*const usize>();
        iface.write_unaligned(table.as_ptr());
        assert_eq!(IStream_Copy(src, iface.cast(), 2), FULL);
        assert_eq!(IStream_Reset(src), S_OK);
        assert_eq!(IStream_Copy(src, iface.cast(), 5), E_FAIL);
        assert_eq!((storage[0], storage[9]), (0xcc, 0xcc));
        assert_eq!(com_call_release(src), 0);
    }
}

#[test]
fn references_keep_external_count_and_borrowed_setter_semantics() {
    unsafe {
        let mut count_storage = [0xafu8; 6];
        let count = count_storage.as_mut_ptr().add(1).cast::<i32>();
        let mut ptr_storage = [0xadu8; 10];
        let ptr = ptr_storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(SHCreateThreadRef(count, ptr), S_OK);
        let obj = ptr.read_unaligned();
        assert!(!obj.is_null());
        assert_eq!(count.read_unaligned(), 1);
        let mut out = obj;
        assert_eq!(SHGetThreadRef(&mut out), E_NOINTERFACE);
        assert!(out.is_null());
        assert_eq!(SHSetThreadRef(obj), S_OK);
        SetProcessReference(obj);
        assert_eq!(count.read_unaligned(), 1);
        assert_eq!(SHGetThreadRef(&mut out), S_OK);
        assert_eq!(out, obj);
        IUnknown_Set(&mut out, obj);
        assert_eq!(count.read_unaligned(), 2);
        IUnknown_AtomicRelease(&mut out);
        assert!(out.is_null());
        assert_eq!(count.read_unaligned(), 1);
        let other = std::thread::spawn(|| {
            let mut other_out = null_mut();
            assert_eq!(SHGetThreadRef(&mut other_out), E_NOINTERFACE);
            assert_eq!(GetProcessReference(&mut other_out), S_OK);
            com_call_release(other_out)
        });
        assert_eq!(other.join().unwrap(), 1);
        assert_eq!(com_call_qi(obj, &OBJECT_WITH_SITE, &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        assert_eq!(com_call_qi(obj, &IID_IUnknown, &mut out), S_OK);
        assert_eq!(out, obj);
        IUnknown_AtomicRelease(&mut out);
        assert_eq!(
            IUnknown_GetSite(obj, &IID_IUnknown, &mut out),
            E_NOINTERFACE
        );
        assert_eq!(IUnknown_SetSite(obj, null_mut()), E_NOINTERFACE);
        out = obj;
        assert_eq!(
            IUnknown_QueryService(obj, &OBJECT_WITH_SITE, &IID_IUnknown, &mut out),
            E_NOINTERFACE
        );
        assert!(out.is_null());
        SetProcessReference(null_mut());
        assert_eq!(GetProcessReference(&mut out), E_FAIL);
        assert_eq!(SHSetThreadRef(null_mut()), S_OK);
        IUnknown_Set(ptr, obj);
        assert_eq!(count.read_unaligned(), 1);
        IUnknown_AtomicRelease(ptr);
        IUnknown_AtomicRelease(ptr);
        assert!(ptr.read_unaligned().is_null());
        assert_eq!(count.read_unaligned(), 0);
        assert_eq!((count_storage[0], count_storage[5]), (0xaf, 0xaf));
        assert_eq!((ptr_storage[0], ptr_storage[9]), (0xad, 0xad));
    }
}

#[test]
fn text_helpers_preserve_code_units_and_terminate_short_buffers() {
    unsafe {
        let src = [b'q' as u16, 0xd800, b'Z' as u16, 0];
        let mut raw = [0x55u8; 10];
        let dst = raw.as_mut_ptr().add(1).cast::<u16>();
        assert_eq!(SHUnicodeToUnicode(src.as_ptr(), dst, 4), 4);
        assert_eq!(read_wide_units_z(dst, 4), &src[..3]);
        let mut owned = null_mut();
        assert_eq!(SHStrDupW(dst, &mut owned), S_OK);
        assert_eq!(read_wide_units_z(owned, 4), &src[..3]);
        super::super::ole32::CoTaskMemFree(owned.cast());
        assert_eq!(SHStrDupW(null(), &mut owned), E_INVALIDARG);
        assert!(owned.is_null());
        assert_eq!(SHStrDupA(b"abc\0".as_ptr(), &mut owned), S_OK);
        assert_eq!(read_wide_units_z(owned, 4), &[97, 98, 99]);
        super::super::ole32::CoTaskMemFree(owned.cast());
        assert_eq!(SHUnicodeToUnicode(src.as_ptr(), dst, 2), 0);
        assert_eq!(dst.add(1).read_unaligned(), 0);
        assert_eq!(SHAnsiToUnicode(b"foo\0".as_ptr(), dst, 3), 3);
        assert_eq!(read_wide_units_z(dst, 4), &[102, 111]);
        let mut bytes = [0xabu8; 4];
        assert_eq!(SHUnicodeToAnsi(dst, bytes.as_mut_ptr(), 3), 3);
        assert_eq!(bytes, [102, 111, 0, 0xab]);
        assert_eq!(SHAnsiToAnsi(b"abc\0".as_ptr(), bytes.as_mut_ptr(), 2), 0);
        assert_eq!(bytes, [97, 0, 0, 0xab]);
        assert_eq!(SHAnsiToUnicode(null(), dst, 1), 1);
        assert_eq!(dst.read_unaligned(), 0);
        assert_eq!(SHUnicodeToAnsi(null(), bytes.as_mut_ptr(), -1), 0);
        assert_eq!((raw[0], raw[9]), (0x55, 0x55));
    }
}

unsafe extern "win64" fn worker_callback(data: *mut AtomicU32) -> u32 {
    (*data).store(1, Ordering::Release);
    0
}

unsafe extern "win64" fn worker_proc(data: *mut AtomicU32) -> u32 {
    let ready = (*data).load(Ordering::Acquire) == 1;
    let released = SHReleaseThreadRef() == S_OK && SHReleaseThreadRef() == E_NOINTERFACE;
    if ready && released {
        0x12345678
    } else {
        0
    }
}

#[test]
fn worker_waits_for_callback_and_releases_inherited_reference_once() {
    use crate::kernel32::threads::{CloseHandle, GetExitCodeThread, WaitForSingleObject};
    unsafe {
        let mut count = 0;
        let mut obj = null_mut();
        assert_eq!(SHCreateThreadRef(&mut count, &mut obj), S_OK);
        assert_eq!(SHSetThreadRef(obj), S_OK);
        let mut phase = AtomicU32::new(0);
        let mut handle = null_mut();
        let proc = worker_proc as *const () as usize;
        let callback = worker_callback as *const () as usize;
        crate::com::register_vtable_ptrs(&[proc, callback]);
        assert_eq!(
            SHCreateThreadWithHandle(
                proc,
                (&mut phase as *mut AtomicU32).cast(),
                2 | 8,
                callback,
                &mut handle
            ),
            1
        );
        assert_eq!(phase.load(Ordering::Acquire), 1);
        assert_eq!(WaitForSingleObject(handle, 5000), 0);
        let mut code = 0;
        assert_eq!(GetExitCodeThread(handle, &mut code), 1);
        assert_eq!(code, 0x12345678);
        assert_eq!(CloseHandle(handle), 1);
        assert_eq!(count, 1);
        assert_eq!(SHSetThreadRef(null_mut()), S_OK);
        assert_eq!(com_call_release(obj), 0);
        assert_eq!(count, 0);
        assert_eq!(SHCreateThread(0, null_mut(), 0, 0), 0);
        assert_eq!(SHCreateThread(proc, null_mut(), 0x80000000, 0), 0);
    }
}

unsafe extern "win64" fn worker_exits(_: *mut c_void) -> u32 {
    crate::thread::exit_current_thread(0x1234abcd)
}

#[test]
fn worker_exit_in_callback_or_proc_releases_both_references() {
    use crate::kernel32::threads::{CloseHandle, GetExitCodeThread, WaitForSingleObject};
    unsafe {
        let mut count = 0;
        let mut obj = null_mut();
        assert_eq!(SHCreateThreadRef(&mut count, &mut obj), S_OK);
        SHSetThreadRef(obj);
        SetProcessReference(obj);
        let exit = worker_exits as *const () as usize;
        crate::com::register_vtable_ptrs(&[exit]);
        let mut handle = 1usize as crate::types::HANDLE;
        assert_eq!(
            SHCreateThreadWithHandle(exit, null_mut(), 2 | 4 | 8, exit, &mut handle),
            0
        );
        assert!(handle.is_null());
        assert_eq!(
            crate::teb::last_error(),
            crate::types::err::ERROR_GEN_FAILURE
        );
        assert_eq!(count, 1);
        assert_eq!(
            SHCreateThreadWithHandle(exit, null_mut(), 2 | 4 | 0x1000, 0, &mut handle),
            1
        );
        assert_eq!(WaitForSingleObject(handle, 5000), 0);
        let mut code = 0;
        assert_eq!(GetExitCodeThread(handle, &mut code), 1);
        assert_eq!(code, 0x1234abcd);
        assert_eq!(CloseHandle(handle), 1);
        assert_eq!(count, 1);
        SHSetThreadRef(null_mut());
        SetProcessReference(null_mut());
        assert_eq!(com_call_release(obj), 0);
        assert_eq!(count, 0);
    }
}

#[test]
fn is_os_uses_runtime_workstation_profile() {
    unsafe {
        for feature in [0x01, 0x03, 0x04, 0x07, 0x12, 0x14, 0x25] {
            assert_eq!(IsOS(feature), 1, "feature {feature:#x}");
        }
        for feature in [0x02, 0x09, 0x0a, 0x13, 0x15, 0x17, 0x1d, 0x1e, 0xff] {
            assert_eq!(IsOS(feature), 0, "feature {feature:#x}");
        }
    }
}

#[test]
fn ordinal_127_and_activation_factory_resolve_with_expected_visibility() {
    assert_eq!(
        crate::lookup("shcore.dll", "DllGetActivationFactory"),
        Some(DllGetActivationFactory as *const ())
    );
    assert_eq!(
        crate::lookup_ordinal("shcore.dll", 127),
        Some(crate::misc::shlwapi::QuerySourceCreateFromKeyEx as *const ())
    );
    assert_eq!(
        crate::lookup("shcore.dll", "QuerySourceCreateFromKeyEx"),
        None
    );
}
