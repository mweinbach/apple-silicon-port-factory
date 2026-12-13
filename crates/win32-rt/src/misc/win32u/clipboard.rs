//! Wine 12.0-rc2 private Win64 clipboard packets from include/ntuser.h,
//! dlls/win32u/clipboard.c and server/clipboard.c. Copyright 1994 Martin
//! Ayotte, 1996 Alex Korobka, 1999 Noel Borthwick, 2002-03 Ulrich Czekalla
//! for CodeWeavers, 2016 Alexandre Julliard. Wine-derived portions are
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! The USER32 clipboard retains ownership and handles delayed rendering.
//! An explicitly marshaled byte buffer travels with that same entry. A
//! later cache fill must match the entry's sequence, even after a reentrant
//! render callback. These private packet layouts differ from Windows.

use super::*;
use crate::kernel32::memory::{GlobalFree, GlobalLock, GlobalSize, GlobalUnlock};
use crate::user32::guest;
use std::sync::Arc;

const FAILED: NTSTATUS = 0xc000_0001u32 as i32;
const INVALID: NTSTATUS = 0xc000_000du32 as i32;
const NO_MEMORY: NTSTATUS = 0xc000_0017u32 as i32;
const UNSUPPORTED: NTSTATUS = 0xc000_00bbu32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct SetParams {
    data: *const u8,
    size: usize,
    cache_only: BOOL,
    sequence: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GetParams {
    data: *mut u8,
    size: usize,
    data_size: usize,
    sequence: u32,
    data_only: BOOL,
}
const _: () = {
    assert!(std::mem::size_of::<SetParams>() == 24);
    assert!(std::mem::size_of::<GetParams>() == 32);
};

unsafe fn publish(format: u32, handle: usize, params: SetParams) -> NTSTATUS {
    if params.cache_only != FALSE {
        return if u32_misc::cache_clipboard_data(format, handle, params.sequence) {
            STATUS_SUCCESS
        } else {
            FAILED
        };
    }
    // A missing payload declares a delayed format. Older Wine clients
    // leave the size unspecified here.
    let mut stored = 0;
    let mut wire = None;
    if !params.data.is_null() && params.size != 0 {
        if params.size > u32::MAX as usize {
            return INVALID;
        }
        if !guest::valid(params.data as usize, params.size, false) {
            return STATUS_ACCESS_VIOLATION;
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(params.size).is_err() {
            return NO_MEMORY;
        }
        bytes.extend_from_slice(std::slice::from_raw_parts(params.data, params.size));
        stored = if handle != 0 {
            handle
        } else {
            if !u32_misc::clipboard_global_bytes(format) {
                log::warn!(
                    "NtUserSetClipboardData: unsupported raw graphics or opaque format {format}"
                );
                return UNSUPPORTED;
            }
            let global = u32_misc::alloc_clipboard_bytes(&bytes);
            if global == 0 {
                return NO_MEMORY;
            }
            global
        };
        wire = Some(u32_misc::ClipboardWire {
            bytes: Arc::new(bytes),
            sequence: 0,
            cached: handle != 0,
        });
    }
    crate::teb::set_last_error(0);
    let published = u32_misc::set_clipboard_data(format, stored, wire);
    let error = crate::teb::last_error();
    if published != 0 || (stored == 0 && error == 0) {
        return STATUS_SUCCESS;
    }
    if handle == 0 && stored != 0 {
        GlobalFree(stored as HANDLE);
    }
    // Wine server/thread.h set_win32_error uses this facility prefix.
    if error != 0 {
        (0xc001_0000 | error) as NTSTATUS
    } else {
        FAILED
    }
}

pub unsafe extern "win64" fn NtUserSetClipboardData(
    format: u32,
    handle: usize,
    params: *const u8,
) -> NTSTATUS {
    let last = crate::teb::last_error();
    let status = if guest::valid(params as usize, std::mem::size_of::<SetParams>(), false) {
        publish(format, handle, params.cast::<SetParams>().read_unaligned())
    } else {
        STATUS_ACCESS_VIOLATION
    };
    crate::teb::set_last_error(last);
    status
}

unsafe fn fetch(format: u32, output: *mut GetParams) -> Result<usize, u32> {
    let check = |write| guest::valid(output as usize, std::mem::size_of::<GetParams>(), write);
    if !check(false) || !check(true) {
        return Err(err::ERROR_NOACCESS);
    }
    let params = output.read_unaligned();
    crate::teb::set_last_error(0);
    let handle = u32_misc::GetClipboardData(format);
    let error = crate::teb::last_error();
    // WM_RENDERFORMAT can reenter the caller and free the packet.
    if !check(true) {
        return Err(err::ERROR_NOACCESS);
    }
    let size = std::ptr::addr_of_mut!((*output).size);
    let needed = std::ptr::addr_of_mut!((*output).data_size);
    if handle == 0 {
        size.write_unaligned(0);
        return if error == 0 { Ok(0) } else { Err(error) };
    }
    u32_misc::with_clipboard_wire(format, handle, |wire| {
        let length = if let Some(w) = &wire {
            w.bytes.len()
        } else if u32_misc::clipboard_global_bytes(format) {
            GlobalSize(handle as HANDLE)
        } else if params.data_only == FALSE {
            // USER32-created graphics objects can already be used locally.
            size.write_unaligned(0);
            return Ok(handle);
        } else {
            log::warn!("NtUserGetClipboardData: no marshaled graphics data for format {format}");
            return Err(err::ERROR_NOT_SUPPORTED);
        };
        size.write_unaligned(length);
        if params.data_only == FALSE && wire.as_ref().is_none_or(|w| w.cached) {
            return Ok(handle);
        }
        if params.size < length {
            needed.write_unaligned(length);
            return Ok(0);
        }
        if length == 0 || !guest::valid(params.data as usize, length, true) {
            return Err(err::ERROR_NOACCESS);
        }
        if let Some(w) = wire {
            std::ptr::copy(w.bytes.as_ptr(), params.data, length);
            if params.data_only == FALSE {
                // Caller must unmarshal, then cache against this exact sequence.
                std::ptr::addr_of_mut!((*output).sequence).write_unaligned(w.sequence);
                needed.write_unaligned(usize::MAX);
                return Ok(0);
            }
        } else {
            let source = GlobalLock(handle as HANDLE).cast::<u8>();
            if source.is_null() {
                return Err(err::ERROR_INVALID_HANDLE);
            }
            std::ptr::copy(source, params.data, length);
            GlobalUnlock(handle as HANDLE);
        }
        Ok(params.data as usize)
    })
}

pub unsafe extern "win64" fn NtUserGetClipboardData(format: u32, params: *mut u8) -> usize {
    let saved = crate::teb::last_error();
    match fetch(format, params.cast()) {
        Ok(value) => {
            crate::teb::set_last_error(saved);
            value
        }
        Err(error) => {
            crate::teb::set_last_error(error);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_snapshot_requires_exact_size_and_cache_sequence() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Only a private in-process binary format. Never empty the
            // system clipboard or publish a native text flavor.
            let format =
                u32_misc::RegisterClipboardFormatA(b"PortWin32uBinaryTests\0".as_ptr().cast());
            assert!(format >= 0xc000);
            assert_eq!(
                NtUserSetClipboardData(format, 0, std::ptr::null()),
                STATUS_ACCESS_VIOLATION
            );
            let mut bytes = [7u8, 3, 0, 6, 4, 7, 2];
            let original = bytes;
            let mut set = SetParams {
                data: bytes.as_ptr(),
                size: bytes.len(),
                cache_only: FALSE,
                sequence: 0,
            };
            crate::teb::set_last_error(777);
            assert_eq!(
                NtUserSetClipboardData(format, 0, std::ptr::addr_of!(set).cast()),
                0xc001_058au32 as i32
            );
            assert_eq!(crate::teb::last_error(), 777);
            assert_eq!(u32_misc::OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(
                NtUserSetClipboardData(format, 0, std::ptr::addr_of!(set).cast()),
                STATUS_SUCCESS
            );
            bytes.fill(0xcc);
            let mut get = GetParams {
                data: bytes.as_mut_ptr(),
                size: bytes.len() - 1,
                data_size: 0,
                sequence: u32::MAX,
                data_only: TRUE,
            };
            assert_eq!(
                NtUserGetClipboardData(format, std::ptr::addr_of_mut!(get).cast()),
                0
            );
            assert_eq!(bytes, [0xcc; 7]);
            assert_eq!((get.size, get.data_size, get.sequence), (7, 7, u32::MAX));
            assert_eq!(
                NtUserGetClipboardData(format, std::ptr::addr_of_mut!(get).cast()),
                bytes.as_ptr() as usize
            );
            assert_eq!(bytes, original);
            get.data_only = FALSE;
            assert_eq!(
                NtUserGetClipboardData(format, std::ptr::addr_of_mut!(get).cast()),
                0
            );
            assert_eq!(get.data_size, usize::MAX);
            let cached = u32_misc::alloc_clipboard_bytes(&bytes);
            assert_ne!(cached, 0);
            set.cache_only = TRUE;
            set.sequence = get.sequence.wrapping_sub(1);
            assert_eq!(
                NtUserSetClipboardData(format, cached, std::ptr::addr_of!(set).cast()),
                FAILED
            );
            set.sequence = get.sequence;
            assert_eq!(
                NtUserSetClipboardData(format, cached, std::ptr::addr_of!(set).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtUserGetClipboardData(format, std::ptr::addr_of_mut!(get).cast()),
                cached
            );
            assert_eq!(u32_misc::GetClipboardData(format), cached);
            // Delayed replacement retires that HGLOBAL and the cache entry.
            u32_misc::SetClipboardData(format, 0);
            assert_eq!(
                NtUserSetClipboardData(format, cached, std::ptr::addr_of!(set).cast()),
                FAILED
            );
            assert_eq!(u32_misc::CloseClipboard(), TRUE);
        }
    }
}
