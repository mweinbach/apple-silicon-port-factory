//! NT RTL lightweight COM-compatible memory stream routines
//! (`RtlQueryInterfaceMemoryStream`, `RtlReadMemoryStream`,
//! `RtlReadOutOfProcessMemoryStream`, `RtlReleaseMemoryStream`,
//! `RtlFinalReleaseOutOfProcessMemoryStream`).
//!
//! Layout (`RTL_MEMORY_STREAM`) and COM-style stream behavior follow PHNT
//! `ntrtl.h`, ReactOS `sdk/lib/rtl/memstream.c` &
//! `modules/rostests/apitests/ntdll/RtlMemoryStream.c`, and Geoff Chappell's
//! `Rtl*MemoryStream` notes. SPDX-License-Identifier: LGPL-2.1-or-later

use super::rtl_heap::valid_enumerator;
use super::{NtClose, NtReadVirtualMemory, STATUS_SUCCESS};
use crate::handles::CURRENT_PROCESS;
use crate::kernel32::memory;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HANDLE, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::Mutex;

const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;

const IID_IUNKNOWN: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_ISEQUENTIAL_STREAM: [u8; 16] = [
    0x30, 0x3A, 0x73, 0x0C, 0x1C, 0x2A, 0xCE, 0x11, 0xAD, 0xE5, 0x00, 0xAA, 0x00, 0x44, 0x77, 0x3D,
];
const IID_ISTREAM: [u8; 16] = [
    0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlMemoryStream {
    vtbl: *const c_void,
    ref_count: i32,
    flags: u32,
    current: *mut u8,
    start: *mut u8,
    end: *mut u8,
    final_release: usize,
    process_handle: HANDLE,
}

const STREAM_SIZE: usize = size_of::<RtlMemoryStream>();
const _: () = {
    assert!(STREAM_SIZE == 56);
    assert!(offset_of!(RtlMemoryStream, ref_count) == 8);
    assert!(offset_of!(RtlMemoryStream, flags) == 12);
    assert!(offset_of!(RtlMemoryStream, current) == 16);
    assert!(offset_of!(RtlMemoryStream, start) == 24);
    assert!(offset_of!(RtlMemoryStream, end) == 32);
    assert!(offset_of!(RtlMemoryStream, final_release) == 40);
    assert!(offset_of!(RtlMemoryStream, process_handle) == 48);
};

// Serialize refcount updates even for unaligned guest RTL_MEMORY_STREAM structs.
static REFCOUNT_LOCK: Mutex<()> = Mutex::new(());

fn hresult_from_nt(status: i32) -> HRESULT {
    ((status as u32) | 0x1000_0000) as HRESULT
}

unsafe fn read_stream(stream: *mut c_void) -> Option<RtlMemoryStream> {
    if stream.is_null() || memory::inaccessible(stream as usize, STREAM_SIZE, true).is_some() {
        return None;
    }
    Some(stream.cast::<RtlMemoryStream>().read_unaligned())
}

unsafe fn write_stream(stream: *mut c_void, val: RtlMemoryStream) {
    stream.cast::<RtlMemoryStream>().write_unaligned(val);
}

pub unsafe extern "win64" fn RtlQueryInterfaceMemoryStream(
    stream: *mut c_void,
    riid: *const u8,
    out_object: *mut *mut c_void,
) -> HRESULT {
    if out_object.is_null()
        || memory::inaccessible(out_object as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    out_object.write_unaligned(null_mut());
    if stream.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    if memory::inaccessible(riid as usize, 16, false).is_some() {
        return E_POINTER;
    }
    let mut iid = [0u8; 16];
    if memory::read_guest_io_bytes(riid, &mut iid).is_err() {
        return E_POINTER;
    }
    if iid != IID_IUNKNOWN && iid != IID_ISEQUENTIAL_STREAM && iid != IID_ISTREAM {
        return E_NOINTERFACE;
    }
    let _guard = REFCOUNT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut s) = read_stream(stream) else {
        return E_INVALIDARG;
    };
    s.ref_count = s.ref_count.saturating_add(1);
    write_stream(stream, s);
    out_object.write_unaligned(stream);
    S_OK
}

unsafe fn read_stream_common(
    stream: *mut c_void,
    buf: *mut u8,
    bytes_to_read: u32,
    bytes_read: *mut u32,
    out_of_process: bool,
) -> HRESULT {
    if !bytes_read.is_null() {
        if memory::inaccessible(bytes_read as usize, size_of::<u32>(), true).is_some() {
            return STG_E_INVALIDPOINTER;
        }
        bytes_read.write_unaligned(0);
    }
    let Some(mut s) = read_stream(stream) else {
        return E_INVALIDARG;
    };
    let start = s.start as usize;
    let current = s.current as usize;
    let end = s.end as usize;
    if start > current || current > end {
        return E_INVALIDARG;
    }
    if bytes_to_read > 0 && buf.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let avail = end - current;
    let count = (bytes_to_read as usize).min(avail);
    if count > 0 {
        if !memory::guest_io_accessible(buf as usize, count, true) {
            return STG_E_INVALIDPOINTER;
        }
        if out_of_process {
            if !memory::guest_io_accessible(current, count, false) {
                return hresult_from_nt(super::STATUS_ACCESS_VIOLATION);
            }
            let mut actually_read = 0usize;
            let status = NtReadVirtualMemory(
                s.process_handle,
                current as *const c_void,
                buf.cast(),
                count,
                &mut actually_read,
            );
            if status != STATUS_SUCCESS {
                return hresult_from_nt(status);
            }
            let copied = actually_read.min(count);
            s.current = (current + copied) as *mut u8;
            write_stream(stream, s);
            if !bytes_read.is_null() {
                bytes_read.write_unaligned(copied as u32);
            }
            return S_OK;
        }
        if !memory::guest_io_accessible(current, count, false) {
            return STG_E_INVALIDPOINTER;
        }
        let mut tmp = Vec::new();
        if tmp.try_reserve_exact(count).is_err() {
            return 0x8007_000Eu32 as HRESULT; // E_OUTOFMEMORY
        }
        tmp.resize(count, 0);
        if memory::read_guest_io_bytes(current as *const u8, &mut tmp).is_err()
            || memory::write_guest_io_bytes(buf, &tmp).is_err()
        {
            return STG_E_INVALIDPOINTER;
        }
        s.current = (current + count) as *mut u8;
        write_stream(stream, s);
    }
    if !bytes_read.is_null() {
        bytes_read.write_unaligned(count as u32);
    }
    S_OK
}

pub unsafe extern "win64" fn RtlReadMemoryStream(
    stream: *mut c_void,
    buf: *mut u8,
    bytes_to_read: u32,
    bytes_read: *mut u32,
) -> HRESULT {
    read_stream_common(stream, buf, bytes_to_read, bytes_read, false)
}

pub unsafe extern "win64" fn RtlReadOutOfProcessMemoryStream(
    stream: *mut c_void,
    buf: *mut u8,
    bytes_to_read: u32,
    bytes_read: *mut u32,
) -> HRESULT {
    read_stream_common(stream, buf, bytes_to_read, bytes_read, true)
}

fn resolved_oop_final_release_va() -> Option<usize> {
    let loader = crate::try_loader()?;
    let hmod = loader.get_module_handle(Some("ntdll.dll"))?;
    loader.get_proc_address(
        hmod,
        crate::ProcName::Name("RtlFinalReleaseOutOfProcessMemoryStream"),
    )
}

fn matches_oop_final_release(addr: usize, loader_va: Option<usize>) -> bool {
    addr == RtlFinalReleaseOutOfProcessMemoryStream as *const () as usize
        || loader_va.is_some_and(|va| va == addr)
}

pub unsafe extern "win64" fn RtlFinalReleaseOutOfProcessMemoryStream(stream: *mut c_void) {
    let Some(mut s) = read_stream(stream) else {
        return;
    };
    let handle = s.process_handle;
    if !handle.is_null() {
        if handle != CURRENT_PROCESS {
            let _ = NtClose(handle);
        }
        s.process_handle = null_mut();
        write_stream(stream, s);
    }
}

pub unsafe extern "win64" fn RtlReleaseMemoryStream(stream: *mut c_void) -> u32 {
    let (new_count, final_release) = {
        let _guard = REFCOUNT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut s) = read_stream(stream) else {
            return 0;
        };
        if s.ref_count <= 0 {
            return 0;
        }
        s.ref_count -= 1;
        let next = s.ref_count as u32;
        let cb = if next == 0 { s.final_release } else { 0 };
        write_stream(stream, s);
        (next, cb)
    };

    if new_count == 0 && final_release != 0 {
        if matches_oop_final_release(final_release, resolved_oop_final_release_va()) {
            RtlFinalReleaseOutOfProcessMemoryStream(stream);
        } else if crate::has_guest_dispatcher() {
            if valid_enumerator(final_release) {
                let _ = crate::call_guest8(final_release, stream as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        } else if cfg!(test) {
            let f: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(final_release);
            f(stream);
        }
    }
    new_count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
    };
    use crate::kernel32::threads::DuplicateHandle;
    use crate::ntdll::STATUS_INVALID_HANDLE;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static FINAL_CALLED: AtomicUsize = AtomicUsize::new(0);
    static DISPATCH_CALLS: AtomicUsize = AtomicUsize::new(0);
    static DISPATCH_LAST_TARGET: AtomicU64 = AtomicU64::new(0);
    static DISPATCH_LAST_STREAM: AtomicU64 = AtomicU64::new(0);

    unsafe extern "win64" fn test_final_release(stream: *mut c_void) {
        FINAL_CALLED.fetch_add(1, Ordering::SeqCst);
        let s = stream.cast::<RtlMemoryStream>().read_unaligned();
        assert_eq!(s.ref_count, 0);
    }

    unsafe fn test_guest_dispatch(
        target: u64,
        arg1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
        a6: u64,
        a7: u64,
        a8: u64,
    ) -> u64 {
        assert_eq!([a2, a3, a4, a5, a6, a7, a8], [0; 7]);
        DISPATCH_CALLS.fetch_add(1, Ordering::SeqCst);
        DISPATCH_LAST_TARGET.store(target, Ordering::SeqCst);
        DISPATCH_LAST_STREAM.store(arg1, Ordering::SeqCst);
        0
    }

    #[test]
    fn memory_stream_qi_read_release_and_oop_work() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT =
                RtlQueryInterfaceMemoryStream;
            let _: unsafe extern "win64" fn(*mut c_void, *mut u8, u32, *mut u32) -> HRESULT =
                RtlReadMemoryStream;
            let _: unsafe extern "win64" fn(*mut c_void, *mut u8, u32, *mut u32) -> HRESULT =
                RtlReadOutOfProcessMemoryStream;
            let _: unsafe extern "win64" fn(*mut c_void) -> u32 = RtlReleaseMemoryStream;
            let _: unsafe extern "win64" fn(*mut c_void) = RtlFinalReleaseOutOfProcessMemoryStream;

            let mut payload = *b"hello-rtl-stream";
            // Place stream at an odd offset to verify unaligned access safety.
            let mut raw = [0u8; STREAM_SIZE + 2];
            let stream_ptr = raw.as_mut_ptr().add(1).cast::<c_void>();
            let init = RtlMemoryStream {
                vtbl: null_mut(),
                ref_count: 1,
                flags: 0,
                current: payload.as_mut_ptr(),
                start: payload.as_mut_ptr(),
                end: payload.as_mut_ptr().add(payload.len()),
                final_release: test_final_release as *const () as usize,
                process_handle: CURRENT_PROCESS,
            };
            write_stream(stream_ptr, init);

            // QueryInterface supports IUnknown, ISequentialStream, IStream, rejects unknown/invalid.
            assert_eq!(
                RtlQueryInterfaceMemoryStream(stream_ptr, IID_IUNKNOWN.as_ptr(), null_mut()),
                E_POINTER
            );
            let mut out_obj: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                RtlQueryInterfaceMemoryStream(null_mut(), IID_IUNKNOWN.as_ptr(), &mut out_obj),
                E_INVALIDARG
            );
            assert!(out_obj.is_null());
            assert_eq!(
                RtlQueryInterfaceMemoryStream(stream_ptr, std::ptr::null(), &mut out_obj),
                E_INVALIDARG
            );
            assert_eq!(
                RtlQueryInterfaceMemoryStream(stream_ptr, IID_ISTREAM.as_ptr(), &mut out_obj),
                S_OK
            );
            assert_eq!(out_obj, stream_ptr);
            assert_eq!(read_stream(stream_ptr).unwrap().ref_count, 2);

            let bad_iid = [0x99u8; 16];
            assert_eq!(
                RtlQueryInterfaceMemoryStream(stream_ptr, bad_iid.as_ptr(), &mut out_obj),
                E_NOINTERFACE
            );
            assert!(out_obj.is_null());

            // In-process read + error checks + EOF clamping.
            let mut dst = [0u8; 32];
            let mut n = 99u32;
            assert_eq!(
                RtlReadMemoryStream(null_mut(), dst.as_mut_ptr(), 4, &mut n),
                E_INVALIDARG
            );
            assert_eq!(n, 0);
            assert_eq!(
                RtlReadMemoryStream(stream_ptr, null_mut(), 4, &mut n),
                STG_E_INVALIDPOINTER
            );
            assert_eq!(
                RtlReadMemoryStream(stream_ptr, null_mut(), 0, &mut n),
                S_OK
            );
            assert_eq!(n, 0);
            assert_eq!(
                RtlReadMemoryStream(stream_ptr, dst.as_mut_ptr(), 5, &mut n),
                S_OK
            );
            assert_eq!(n, 5);
            assert_eq!(&dst[..5], b"hello");

            // Out-of-process read via CURRENT_PROCESS reads remainder cleanly.
            assert_eq!(
                RtlReadOutOfProcessMemoryStream(stream_ptr, dst.as_mut_ptr(), 32, &mut n),
                S_OK
            );
            assert_eq!(n, 11);
            assert_eq!(&dst[..11], b"-rtl-stream");

            // Release twice invokes FinalRelease once on transition to 0.
            let before = FINAL_CALLED.load(Ordering::SeqCst);
            assert_eq!(RtlReleaseMemoryStream(stream_ptr), 1);
            assert_eq!(FINAL_CALLED.load(Ordering::SeqCst), before);
            assert_eq!(RtlReleaseMemoryStream(stream_ptr), 0);
            assert_eq!(FINAL_CALLED.load(Ordering::SeqCst), before + 1);
            assert_eq!(RtlReleaseMemoryStream(stream_ptr), 0);
            assert_eq!(FINAL_CALLED.load(Ordering::SeqCst), before + 1);

            // Invalid bounds and invalid process handle return errors.
            let mut bad_bounds = init;
            bad_bounds.current = payload.as_mut_ptr().wrapping_add(payload.len() + 1);
            let mut raw2 = [0u8; STREAM_SIZE];
            let s2 = raw2.as_mut_ptr().cast::<c_void>();
            write_stream(s2, bad_bounds);
            assert_eq!(
                RtlReadMemoryStream(s2, dst.as_mut_ptr(), 4, &mut n),
                E_INVALIDARG
            );

            let mut bad_stream = init;
            bad_stream.process_handle = 0xdead_beefusize as HANDLE;
            write_stream(s2, bad_stream);
            let hr = RtlReadOutOfProcessMemoryStream(s2, dst.as_mut_ptr(), 4, &mut n);
            assert!(hr < 0);
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn release_dispatches_builtin_oop_final_release_and_validates_guest_callbacks() {
        unsafe {
            let host_fn = RtlFinalReleaseOutOfProcessMemoryStream as *const () as usize;
            let fake_thunk = 0x7fff_8000_1234usize;
            assert!(matches_oop_final_release(host_fn, None));
            assert!(matches_oop_final_release(fake_thunk, Some(fake_thunk)));
            assert!(!matches_oop_final_release(fake_thunk + 16, Some(fake_thunk)));
            assert!(!matches_oop_final_release(fake_thunk, None));

            let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(test_guest_dispatch));

            // 1. RtlReleaseMemoryStream dispatches native RtlFinalReleaseOutOfProcessMemoryStream
            //    even when a guest dispatcher is active, closing the duplicated handle.
            let mut dup: HANDLE = null_mut();
            assert_ne!(
                DuplicateHandle(
                    CURRENT_PROCESS,
                    CURRENT_PROCESS,
                    CURRENT_PROCESS,
                    &mut dup,
                    0x0010, // PROCESS_VM_READ
                    0,
                    0,
                ),
                0
            );
            assert!(!dup.is_null() && dup != CURRENT_PROCESS);

            let mut buf = [0u8; 8];
            let mut raw = [0u8; STREAM_SIZE + 2];
            let stream_ptr = raw.as_mut_ptr().add(1).cast::<c_void>();
            let init = RtlMemoryStream {
                vtbl: null_mut(),
                ref_count: 1,
                flags: 0,
                current: buf.as_mut_ptr(),
                start: buf.as_mut_ptr(),
                end: buf.as_mut_ptr().add(buf.len()),
                final_release: host_fn,
                process_handle: dup,
            };
            write_stream(stream_ptr, init);

            let before_calls = DISPATCH_CALLS.load(Ordering::SeqCst);
            assert_eq!(RtlReleaseMemoryStream(stream_ptr), 0);
            assert_eq!(DISPATCH_CALLS.load(Ordering::SeqCst), before_calls);
            assert!(read_stream(stream_ptr).unwrap().process_handle.is_null());
            assert_eq!(NtClose(dup), STATUS_INVALID_HANDLE);

            // 2. Valid guest executable page callback is dispatched with stream pointer.
            let page = VirtualAlloc(
                null_mut(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READ,
            );
            assert!(!page.is_null());
            let mut guest_stream = init;
            guest_stream.final_release = page as usize;
            guest_stream.process_handle = CURRENT_PROCESS;
            write_stream(stream_ptr, guest_stream);
            assert_eq!(RtlReleaseMemoryStream(stream_ptr), 0);
            assert_eq!(DISPATCH_CALLS.load(Ordering::SeqCst), before_calls + 1);
            assert_eq!(DISPATCH_LAST_TARGET.load(Ordering::SeqCst), page as u64);
            assert_eq!(DISPATCH_LAST_STREAM.load(Ordering::SeqCst), stream_ptr as u64);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            // 3. Non-executable data pointer is rejected by valid_enumerator.
            let mut bad_cb_stream = init;
            bad_cb_stream.final_release = buf.as_ptr() as usize;
            bad_cb_stream.process_handle = CURRENT_PROCESS;
            write_stream(stream_ptr, bad_cb_stream);
            assert_eq!(RtlReleaseMemoryStream(stream_ptr), 0);
            assert_eq!(DISPATCH_CALLS.load(Ordering::SeqCst), before_calls + 1);
        }
    }
}
