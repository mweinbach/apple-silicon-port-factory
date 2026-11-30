// Ported from Wine 11.23 dlls/wow64win/ (LGPL-2.1-or-later)
//! `wow64win.dll`: WoW64 Win32k (USER/GDI) system service descriptor table and thunk dispatcher.
//!
//! Exports the canonical `sdwhwin32` (`SYSTEM_SERVICE_TABLE`) data symbol and `Wow64Win32Call`
//! dispatcher bridging 32-bit Win32k system service indices to `win32u` / `user32` / `gdi32`.

use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "sdwhwin32",
        ptr: crate::Ptr(&SDWHWIN32 as *const SYSTEM_SERVICE_TABLE as *const ()),
    },
    crate::Export {
        name: "sdwhcon",
        ptr: crate::Ptr(&SDWHCON as *const SYSTEM_SERVICE_TABLE as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winternl.h, Win64)
// ---------------------------------------------------------------------------

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_INVALID_SYSTEM_SERVICE: NTSTATUS = 0xC000_001Cu32 as NTSTATUS;

/// Windows `SYSTEM_SERVICE_TABLE` (32 bytes on Win64).
#[repr(C)]
pub struct SYSTEM_SERVICE_TABLE {
    pub ServiceTable: *const *const (),
    pub CounterTable: *const usize,
    pub ServiceLimit: usize,
    pub ArgumentTable: *const u8,
}
unsafe impl Sync for SYSTEM_SERVICE_TABLE {}
const _: () = assert!(std::mem::size_of::<SYSTEM_SERVICE_TABLE>() == 32);

type Wow64WinThunk = unsafe fn(args: *mut u32) -> NTSTATUS;

unsafe fn read_arg32(args: *mut u32, idx: usize) -> u32 {
    if args.is_null() {
        return 0;
    }
    std::ptr::read_unaligned(args.add(idx))
}

// ---------------------------------------------------------------------------
// Built-in Win32k WoW64 Thunks (indexed by service ID within `sdwhwin32`)
// ---------------------------------------------------------------------------

unsafe fn thunk_nt_user_get_foreground_window(_args: *mut u32) -> NTSTATUS {
    crate::user32::input::GetForegroundWindow() as usize as u32 as NTSTATUS
}

unsafe fn thunk_nt_user_get_desktop_window(_args: *mut u32) -> NTSTATUS {
    crate::user32::window::GetDesktopWindow() as usize as u32 as NTSTATUS
}

unsafe fn thunk_nt_user_is_window(args: *mut u32) -> NTSTATUS {
    let hwnd = read_arg32(args, 0) as usize as HWND;
    crate::user32::window::IsWindow(hwnd)
}

unsafe fn thunk_nt_user_get_dc(args: *mut u32) -> NTSTATUS {
    let hwnd = read_arg32(args, 0) as usize as HWND;
    crate::user32::window::GetDC(hwnd) as u32 as NTSTATUS
}

unsafe fn thunk_nt_user_release_dc(args: *mut u32) -> NTSTATUS {
    let hwnd = read_arg32(args, 0) as usize as HWND;
    let hdc = read_arg32(args, 1) as usize;
    crate::user32::window::ReleaseDC(hwnd, hdc)
}

unsafe fn thunk_nt_gdi_delete_object_app(args: *mut u32) -> NTSTATUS {
    let hobj = read_arg32(args, 0) as usize;
    crate::misc::gdi32::DeleteObject(hobj)
}

unsafe fn thunk_nt_user_call_no_param(args: *mut u32) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let code = read_arg32(args, 0);
    crate::misc::win32u::NtUserCallNoParam(code) as i32
}

unsafe fn thunk_nt_user_call_one_param(args: *mut u32) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let arg = read_arg32(args, 0) as usize;
    let code = read_arg32(args, 1);
    crate::misc::win32u::NtUserCallOneParam(arg, code) as i32
}

unsafe fn thunk_nt_user_get_system_metrics(args: *mut u32) -> NTSTATUS {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let metric = read_arg32(args, 0) as i32;
    crate::user32::misc::GetSystemMetrics(metric)
}

unsafe fn thunk_nt_gdi_flush(_args: *mut u32) -> NTSTATUS {
    let _ = crate::misc::win32u::NtGdiFlush();
    STATUS_SUCCESS
}

static WIN32_THUNKS: [Wow64WinThunk; 10] = [
    thunk_nt_user_get_foreground_window,
    thunk_nt_user_get_desktop_window,
    thunk_nt_user_is_window,
    thunk_nt_user_get_dc,
    thunk_nt_user_release_dc,
    thunk_nt_gdi_delete_object_app,
    thunk_nt_user_call_no_param,
    thunk_nt_user_call_one_param,
    thunk_nt_user_get_system_metrics,
    thunk_nt_gdi_flush,
];

// Raw function pointer table matching `SYSTEM_SERVICE_TABLE::ServiceTable`.
struct ServicePtrTable([*const (); 10]);
unsafe impl Sync for ServicePtrTable {}

static WIN32_SERVICE_PTRS: ServicePtrTable = ServicePtrTable([
    thunk_nt_user_get_foreground_window as *const (),
    thunk_nt_user_get_desktop_window as *const (),
    thunk_nt_user_is_window as *const (),
    thunk_nt_user_get_dc as *const (),
    thunk_nt_user_release_dc as *const (),
    thunk_nt_gdi_delete_object_app as *const (),
    thunk_nt_user_call_no_param as *const (),
    thunk_nt_user_call_one_param as *const (),
    thunk_nt_user_get_system_metrics as *const (),
    thunk_nt_gdi_flush as *const (),
]);

static WIN32_SERVICE_ARGS: [u8; 10] = [0, 0, 4, 4, 8, 4, 4, 8, 4, 0];

pub static SDWHWIN32: SYSTEM_SERVICE_TABLE = SYSTEM_SERVICE_TABLE {
    ServiceTable: WIN32_SERVICE_PTRS.0.as_ptr(),
    CounterTable: std::ptr::null(),
    ServiceLimit: WIN32_THUNKS.len(),
    ArgumentTable: WIN32_SERVICE_ARGS.as_ptr(),
};

pub static SDWHCON: SYSTEM_SERVICE_TABLE = SYSTEM_SERVICE_TABLE {
    ServiceTable: std::ptr::null(),
    CounterTable: std::ptr::null(),
    ServiceLimit: 0,
    ArgumentTable: std::ptr::null(),
};

// ---------------------------------------------------------------------------
// Win64 Export
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Wow64Win32Call(service_id: UINT, args: *mut UINT) -> NTSTATUS {
    let idx = (service_id & 0x0FFF) as usize;
    if idx >= WIN32_THUNKS.len() {
        return STATUS_INVALID_SYSTEM_SERVICE;
    }
    WIN32_THUNKS[idx](args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdwhwin32_table_and_dispatch() {
        assert_eq!(SDWHWIN32.ServiceLimit, WIN32_THUNKS.len());
        assert!(!SDWHWIN32.ServiceTable.is_null());
        assert!(!SDWHWIN32.ArgumentTable.is_null());
        assert_eq!(SDWHCON.ServiceLimit, 0);

        unsafe {
            // Service 2: IsWindow(NULL) == 0
            let mut arg_null = [0u32; 2];
            assert_eq!(Wow64Win32Call(0x1002, arg_null.as_mut_ptr()), 0);

            // Service 8: GetSystemMetrics(SM_CXSCREEN = 0) > 0
            let mut sm_args = [0u32; 2];
            assert!(Wow64Win32Call(0x1008, sm_args.as_mut_ptr()) > 0);

            // Service 9: GdiFlush() == STATUS_SUCCESS
            assert_eq!(Wow64Win32Call(0x1009, std::ptr::null_mut()), STATUS_SUCCESS);

            // Out-of-range service returns STATUS_INVALID_SYSTEM_SERVICE
            assert_eq!(
                Wow64Win32Call(0x1FFF, std::ptr::null_mut()),
                STATUS_INVALID_SYSTEM_SERVICE
            );
        }

        for sym in ["sdwhwin32", "sdwhcon", "Wow64Win32Call"] {
            assert!(
                crate::lookup("wow64win.dll", sym).is_some(),
                "missing export wow64win.dll!{sym}"
            );
        }
    }
}
