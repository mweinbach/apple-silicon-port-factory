//! Retail Windows 10 x64 `dwmapi.dll` guest-local exports and ordinal wrappers
//! over the existing guest DWM subsystem (`#106`, `#124`, `#128`, `#132`, `#136`, `#137`).
//!
//! # Factual ABI & behavior evidence (retail Windows 10 x64 `dwmapi.dll`, `llvm-objdump -p/-d`)
//! - `#106` (`DwmpIsCompositionCapable`, RVA `0x11f40`, ordinal-only):
//!   `(_reserved: usize, capable: *mut BOOL) -> HRESULT`. Ignores `rcx`, rejects
//!   null `rdx` with `E_INVALIDARG`, writes `BOOL` (1 when composition is enabled)
//!   to `*rdx`, and returns `S_OK`.
//! - `#124` (`DwmpRegisterThumbnail`, RVA `0xbc80`, ordinal-only):
//!   `(destination: HWND, source: HWND, flags1: u32, flags2: u32, out: *mut usize) -> HRESULT`.
//!   Invoked directly by `DwmRegisterThumbnail` (RVA `0x12db0`) with `(dest, src, 0, 0, out)`.
//!   Validates distinct live top-level windows and writes a process-local `HTHUMBNAIL`
//!   backed by `thumbnail::DwmRegisterThumbnail`. Non-zero opaque server flags (`flags1`/`flags2`)
//!   return `E_NOTIMPL` after input validation rather than silently ignoring them.
//! - `#128` (`DwmpDxgiIsThreadDesktopComposited`, RVA `0x9520`, named + ordinal 128):
//!   `(composited: *mut BOOL) -> HRESULT`. Rejects null `rcx` with `E_INVALIDARG`,
//!   queries desktop composition state (`composition_enabled()`), writes `BOOL` to `*rcx`,
//!   and returns `S_OK`.
//! - `#132` (`DwmpGetCompositionTimingInfoEx`, RVA `0x5790`, ordinal-only):
//!   `(hwnd: HWND, timing_info: *mut u8) -> HRESULT`. Invoked by `DwmGetCompositionTimingInfo`
//!   (RVA `0x5710`). Accepts `cbSize == 292 (0x124)` or `316 (0x13c)` and maps any other size
//!   from `MILERR_MISMATCHED_SIZE` (`0x88980090`) to `HRESULT_FROM_WIN32(ERROR_BAD_LENGTH)`
//!   (`0x80070018`, RVA `0x5929 -> 0x5abf`). Rejects non-null `hwnd` with `E_INVALIDARG`
//!   (RVA `0x5802 -> 0x5a6d`). Populates only the real guest display refresh clock
//!   (`rate_refresh`, `qpc_refresh_period`, `rate_compose`, `qpc_vblank`) with all frame
//!   counters and the 24-byte `0x13c` extension zeroed (no synthetic telemetry).
//! - `#136` (`DwmpAllocateSecurityDescriptor`, RVA `0xb0a0`, named + ordinal 136):
//!   `(out_sd: *mut *mut u8, access_mask: DWORD) -> HRESULT`. Constructs SID
//!   `S-1-5-90-0-<PEB.SessionId>` (`SECURITY_NT_AUTHORITY`, `SECURITY_WINDOW_MANAGER_BASE_RID = 90`),
//!   allocates `RtlLengthSid(sid) + 0x3c` zeroed bytes on `GetProcessHeap()` (40-byte absolute
//!   `SECURITY_DESCRIPTOR` followed by an inline `ACL` of `sid_len + 0x14` bytes), attaches a
//!   single `ACCESS_ALLOWED_ACE` with `access_mask`, frees the temporary SID, and outputs the
//!   heap pointer.
//! - `#137` (`DwmpFreeSecurityDescriptor`, RVA `0x12d20`, named + ordinal 137):
//!   `(sd: *mut u8) -> BOOL`. Tail-calls `ntdll!RtlFreeHeap(GetProcessHeap(), 0, sd)`.
//!
//! # Documented limits
//! - Retired inert-`S_OK` (`0xc610`: `#103`, `#105`, `#143`, `#156`) and failure-only
//!   (`0xb040`: `#104`, `#108`; `0xc940`: `#109`, `#110`, `#112`) exports are intentionally
//!   omitted.
//! - Out-of-process DWM ALPC (`0x400000xx`), shell-only (`GetShellWindow` PID check: `#160`,
//!   `#161`), and missing-backend `user32` wrappers (`#139`/`#141` `SetWindowCompositionTransition`,
//!   `#142` `UpdateDefaultDesktopThumbnail`) are intentionally omitted.
//! - Modern public exports reuse some older private slots. Keep the Wine ABI for those slots.

use super::{
    clock_sample, composition_enabled, live_window, record, thumbnail, DWM_E_COMPOSITIONDISABLED,
    DWM_TIMING_INFO,
};
use crate::kernel32::memory::GetProcessHeap;
use crate::ntdll;
use crate::types::*;
use crate::user32::{window, ws};
use std::ffi::c_void;
use std::ptr::null_mut;

const ERROR_BAD_LENGTH_HR: HRESULT = 0x8007_0018u32 as HRESULT;
const DWM_TIMING_INFO_SIZE: u32 = std::mem::size_of::<DWM_TIMING_INFO>() as u32;
const DWM_TIMING_INFO_EX_SIZE: u32 = 0x13c;
const _: () = assert!(DWM_TIMING_INFO_SIZE == 0x124);

const SECURITY_NT_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 5];
const SECURITY_WINDOW_MANAGER_BASE_RID: u32 = 0x5a; // 90
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
const ACL_REVISION: u32 = 2;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const ABSOLUTE_SD_SIZE: usize = 0x28; // 40 bytes on x64
const ACL_OVERHEAD: u32 = 0x14; // sizeof(ACL) + sizeof(ACCESS_ALLOWED_ACE header) + 4
const SD_AND_ACL_OVERHEAD: u32 = 0x3c; // ABSOLUTE_SD_SIZE + ACL_OVERHEAD

#[repr(C, packed(1))]
#[derive(Clone, Copy)]
struct DwmTimingInfoEx {
    base: DWM_TIMING_INFO,
    extra: [u8; 24],
}
const _: () = assert!(std::mem::size_of::<DwmTimingInfoEx>() == DWM_TIMING_INFO_EX_SIZE as usize);

fn hresult_from_nt(status: NTSTATUS) -> HRESULT {
    ((status as u32) | 0x1000_0000) as HRESULT
}

/// Retail `#106` (`DwmpIsCompositionCapable`, RVA `0x11f40`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpIsCompositionCapable(
    _reserved: usize,
    capable: *mut BOOL,
) -> HRESULT {
    if !record::valid(capable, true) {
        return E_INVALIDARG;
    }
    record::output(capable, composition_enabled() as BOOL).map_or_else(|hr| hr, |()| S_OK)
}

/// Retail `#124` (`DwmpRegisterThumbnail`, RVA `0xbc80`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpRegisterThumbnail(
    destination: HWND,
    source: HWND,
    flags1: u32,
    flags2: u32,
    out: *mut usize,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if destination == source
        || destination as usize == window::DESKTOP_HWND
        || source as usize == window::DESKTOP_HWND
        || !record::valid(out, true)
    {
        return E_INVALIDARG;
    }
    let (Some(dest_win), Some(src_win)) = (live_window(destination), live_window(source)) else {
        return E_INVALIDARG;
    };
    if dest_win.data().style & ws::CHILD != 0 || src_win.data().style & ws::CHILD != 0 {
        return E_INVALIDARG;
    }
    if flags1 != 0 || flags2 != 0 {
        log::warn!(
            "dwmapi!#124: non-zero server flags ({flags1:#x}, {flags2:#x}) are not supported"
        );
        return E_NOTIMPL;
    }
    thumbnail::DwmRegisterThumbnail(destination, source, out)
}

/// Retail `#128` (`DwmpDxgiIsThreadDesktopComposited`, RVA `0x9520`, named + ordinal 128).
pub unsafe extern "win64" fn DwmpDxgiIsThreadDesktopComposited(composited: *mut BOOL) -> HRESULT {
    if !record::valid(composited, true) {
        return E_INVALIDARG;
    }
    record::output(composited, composition_enabled() as BOOL).map_or_else(|hr| hr, |()| S_OK)
}

/// Retail `#132` (`DwmpGetCompositionTimingInfoEx`, RVA `0x5790`, ordinal-only).
/// Populates only real guest display refresh timing; all frame counters and the
/// 24-byte extended tail remain zero (no synthetic telemetry).
pub(super) unsafe extern "win64" fn DwmpGetCompositionTimingInfoEx(
    hwnd: HWND,
    timing_info: *mut u8,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Ok(cb_size) = record::input::<u32>(timing_info.cast()) else {
        return E_INVALIDARG;
    };
    if !matches!(cb_size, DWM_TIMING_INFO_SIZE | DWM_TIMING_INFO_EX_SIZE) {
        return ERROR_BAD_LENGTH_HR;
    }
    if !hwnd.is_null() {
        return E_INVALIDARG;
    }
    let (rate, last, period) = clock_sample();
    let base = DWM_TIMING_INFO {
        cb_size,
        rate_refresh: rate,
        rate_compose: rate,
        qpc_refresh_period: period,
        qpc_vblank: last,
        ..DWM_TIMING_INFO::default()
    };
    let result = if cb_size == DWM_TIMING_INFO_SIZE {
        record::output(timing_info.cast::<DWM_TIMING_INFO>(), base)
    } else {
        record::output(
            timing_info.cast::<DwmTimingInfoEx>(),
            DwmTimingInfoEx {
                base,
                extra: [0u8; 24],
            },
        )
    };
    result.map_or_else(|hr| hr, |()| S_OK)
}

/// Retail `#136` (`DwmpAllocateSecurityDescriptor`, RVA `0xb0a0`, named + ordinal 136).
pub unsafe extern "win64" fn DwmpAllocateSecurityDescriptor(
    out_sd: *mut *mut u8,
    access_mask: DWORD,
) -> HRESULT {
    if !record::valid(out_sd, true) {
        return E_INVALIDARG;
    }
    let saved_err = crate::teb::last_error();
    let session_id: u32 = crate::teb::field(crate::teb::peb(), crate::teb::peb_off::SESSION_ID);

    let mut sid: *mut c_void = null_mut();
    let st = ntdll::RtlAllocateAndInitializeSid(
        SECURITY_NT_AUTHORITY.as_ptr(),
        3,
        SECURITY_WINDOW_MANAGER_BASE_RID,
        0,
        session_id,
        0,
        0,
        0,
        0,
        0,
        &mut sid,
    );
    if st < 0 || sid.is_null() {
        crate::teb::set_last_error(saved_err);
        return if st < 0 {
            hresult_from_nt(st)
        } else {
            E_OUTOFMEMORY
        };
    }

    let sid_len = ntdll::RtlLengthSid(sid.cast::<u8>());
    let (Some(acl_size), Some(total_size)) = (
        sid_len.checked_add(ACL_OVERHEAD),
        sid_len.checked_add(SD_AND_ACL_OVERHEAD),
    ) else {
        ntdll::RtlFreeSid(sid);
        crate::teb::set_last_error(saved_err);
        return E_OUTOFMEMORY;
    };

    let heap = GetProcessHeap();
    let buf = ntdll::RtlAllocateHeap(heap, HEAP_ZERO_MEMORY, total_size as usize).cast::<u8>();
    if buf.is_null() {
        ntdll::RtlFreeSid(sid);
        crate::teb::set_last_error(saved_err);
        return E_OUTOFMEMORY;
    }

    let acl = buf.add(ABSOLUTE_SD_SIZE);
    let mut init_status = ntdll::RtlCreateSecurityDescriptor(buf, SECURITY_DESCRIPTOR_REVISION);
    if init_status >= 0 {
        init_status = ntdll::RtlCreateAcl(acl, acl_size, ACL_REVISION);
    }
    if init_status >= 0 {
        init_status = ntdll::RtlAddAccessAllowedAce(acl, ACL_REVISION, access_mask, sid.cast());
    }
    if init_status >= 0 {
        init_status = ntdll::RtlSetDaclSecurityDescriptor(buf, 1, acl, 0);
    }
    ntdll::RtlFreeSid(sid);

    if init_status < 0 {
        ntdll::RtlFreeHeap(heap, 0, buf.cast());
        crate::teb::set_last_error(saved_err);
        return hresult_from_nt(init_status);
    }

    if let Err(hr) = record::output(out_sd, buf) {
        ntdll::RtlFreeHeap(heap, 0, buf.cast());
        crate::teb::set_last_error(saved_err);
        return hr;
    }

    crate::teb::set_last_error(saved_err);
    S_OK
}

/// Retail `#137` (`DwmpFreeSecurityDescriptor`, RVA `0x12d20`, named + ordinal 137).
pub unsafe extern "win64" fn DwmpFreeSecurityDescriptor(sd: *mut u8) -> BOOL {
    let saved_err = crate::teb::last_error();
    let freed = ntdll::RtlFreeHeap(GetProcessHeap(), 0, sd.cast()) != 0;
    crate::teb::set_last_error(saved_err);
    if freed {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        AllocateAndInitializeSid, EqualSid, FreeSid, GetAce, GetSecurityDescriptorDacl,
        IsValidSecurityDescriptor,
    };
    use crate::kernel32::time::{interrupt_time_100ns, QPC_FREQUENCY};
    use crate::misc::dwmapi::{
        DwmGetCompositionTimingInfo, DwmIsCompositionEnabled, DwmQueryThumbnailSourceSize,
        DwmUnregisterThumbnail,
    };
    use crate::user32::RECT;

    struct TestWindow(HWND);

    impl TestWindow {
        fn new(rect: RECT, client: RECT) -> Self {
            let h = window::create_virtual_dialog_hwnd(
                "DwmRetailTest",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert_ne!(h, 0);
            let win = window::get(h).unwrap();
            {
                let mut data = win.data();
                data.rect = rect;
                data.client = client;
                data.visible = true;
                data.minimized = false;
                data.native = false;
            }
            Self(h as HWND)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn retail_exports_and_ordinals_resolve_with_exact_visibility() {
        let capable: unsafe extern "win64" fn(usize, *mut BOOL) -> HRESULT =
            DwmpIsCompositionCapable;
        let reg_thumb: unsafe extern "win64" fn(HWND, HWND, u32, u32, *mut usize) -> HRESULT =
            DwmpRegisterThumbnail;
        let dxgi_comp: unsafe extern "win64" fn(*mut BOOL) -> HRESULT =
            DwmpDxgiIsThreadDesktopComposited;
        let timing_ex: unsafe extern "win64" fn(HWND, *mut u8) -> HRESULT =
            DwmpGetCompositionTimingInfoEx;
        let alloc_sd: unsafe extern "win64" fn(*mut *mut u8, DWORD) -> HRESULT =
            DwmpAllocateSecurityDescriptor;
        let free_sd: unsafe extern "win64" fn(*mut u8) -> BOOL = DwmpFreeSecurityDescriptor;

        // Ordinal-only exports must resolve by ordinal and never by name.
        for (ord, private_name, ptr) in [
            (106u16, "DwmpIsCompositionCapable", capable as *const ()),
            (124u16, "DwmpRegisterThumbnail", reg_thumb as *const ()),
            (
                132u16,
                "DwmpGetCompositionTimingInfoEx",
                timing_ex as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("dwmapi.dll", ord), Some(ptr));
            assert_eq!(crate::lookup("dwmapi.dll", private_name), None);
            assert_eq!(crate::lookup("dwmapi.dll", &format!("#{ord}")), None);
        }

        // Named + ordinal exports (new retail + existing dwmapi.rs retail slots).
        for (ord, name, ptr) in [
            (
                128u16,
                "DwmpDxgiIsThreadDesktopComposited",
                dxgi_comp as *const (),
            ),
            (
                136u16,
                "DwmpAllocateSecurityDescriptor",
                alloc_sd as *const (),
            ),
            (137u16, "DwmpFreeSecurityDescriptor", free_sd as *const ()),
        ] {
            assert_eq!(crate::lookup("dwmapi.dll", name), Some(ptr), "{name}");
            assert_eq!(
                crate::lookup_ordinal("dwmapi.dll", ord),
                Some(ptr),
                "#{ord}"
            );
        }
    }

    #[test]
    fn composition_queries_106_and_128_match_public_state_and_guard_outputs() {
        unsafe {
            let mut expected = FALSE;
            assert_eq!(DwmIsCompositionEnabled(&mut expected), S_OK);
            assert_eq!(expected, TRUE);

            let mut raw = [0x5au8; 12];
            let p1 = raw.as_mut_ptr().add(1).cast::<BOOL>();
            let p2 = raw.as_mut_ptr().add(6).cast::<BOOL>();
            let before = raw;

            crate::teb::set_last_error(0x3141_5926);
            assert_eq!(DwmpIsCompositionCapable(0, null_mut()), E_INVALIDARG);
            assert_eq!(
                DwmpIsCompositionCapable(0xdead_beef, 0x100usize as *mut BOOL),
                E_INVALIDARG
            );
            assert_eq!(DwmpDxgiIsThreadDesktopComposited(null_mut()), E_INVALIDARG);
            assert_eq!(
                DwmpDxgiIsThreadDesktopComposited(0x100usize as *mut BOOL),
                E_INVALIDARG
            );
            assert_eq!(raw, before);
            assert_eq!(crate::teb::last_error(), 0x3141_5926);

            assert_eq!(DwmpIsCompositionCapable(0x1234_5678, p1), S_OK);
            assert_eq!(DwmpDxgiIsThreadDesktopComposited(p2), S_OK);
            assert_eq!(p1.read_unaligned(), expected);
            assert_eq!(p2.read_unaligned(), expected);
            assert_eq!((raw[0], raw[5], raw[10], raw[11]), (0x5a, 0x5a, 0x5a, 0x5a));
            assert_eq!(crate::teb::last_error(), 0x3141_5926);
        }
    }

    #[test]
    fn ord124_registers_real_guest_thumbnails_and_rejects_bad_inputs_or_flags() {
        let dest = TestWindow::new(RECT::new(0, 0, 200, 150), RECT::new(0, 0, 200, 150));
        let src = TestWindow::new(RECT::new(10, 20, 130, 100), RECT::new(12, 24, 128, 98));
        let child = TestWindow::new(RECT::new(0, 0, 30, 30), RECT::new(0, 0, 30, 30));
        {
            let win = window::get(child.0 as usize).unwrap();
            let mut data = win.data();
            data.style = ws::CHILD | ws::VISIBLE;
            data.parent = dest.0 as usize;
        }

        let mut raw = [0x3cu8; 16];
        unsafe {
            let out = raw.as_mut_ptr().add(1).cast::<usize>();
            let before = raw;
            crate::teb::set_last_error(0x2718_2818);

            // Invalid inputs -> E_INVALIDARG, output untouched.
            assert_eq!(
                DwmpRegisterThumbnail(dest.0, src.0, 0, 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(dest.0, dest.0, 0, 0, out),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(null_mut(), src.0, 0, 0, out),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(dest.0, null_mut(), 0, 0, out),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(child.0, src.0, 0, 0, out),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(dest.0, child.0, 0, 0, out),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(window::DESKTOP_HWND as HWND, src.0, 0, 0, out),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpRegisterThumbnail(dest.0, window::DESKTOP_HWND as HWND, 0, 0, out),
                E_INVALIDARG
            );

            // Non-zero opaque server flags -> honest E_NOTIMPL, output untouched.
            assert_eq!(DwmpRegisterThumbnail(dest.0, src.0, 1, 0, out), E_NOTIMPL);
            assert_eq!(DwmpRegisterThumbnail(dest.0, src.0, 0, 2, out), E_NOTIMPL);
            assert_eq!(raw, before);
            assert_eq!(crate::teb::last_error(), 0x2718_2818);

            // Zero flags registers a real guest thumbnail interoperable with Dwm* thumbnail APIs.
            assert_eq!(DwmpRegisterThumbnail(dest.0, src.0, 0, 0, out), S_OK);
            assert_eq!((raw[0], raw[9]), (0x3c, 0x3c));
            let handle = out.read_unaligned();
            assert_ne!(handle, 0);

            let mut size = [0i32; 2];
            assert_eq!(DwmQueryThumbnailSourceSize(handle, &mut size), S_OK);
            assert_eq!(size, [120, 80]);

            let mut kind = u32::MAX;
            assert_eq!(thumbnail::DwmpQueryThumbnailType(handle, &mut kind), S_OK);
            assert_eq!(kind, 0);

            assert_eq!(DwmUnregisterThumbnail(handle), S_OK);
            assert_eq!(DwmQueryThumbnailSourceSize(handle, &mut size), E_INVALIDARG);
            assert_eq!(crate::teb::last_error(), 0x2718_2818);
        }
    }

    #[test]
    fn ord132_timing_info_ex_supports_292_and_316_without_synthetic_telemetry() {
        let win = TestWindow::new(RECT::new(0, 0, 64, 64), RECT::new(0, 0, 64, 64));
        unsafe {
            let mut raw = [0xa5u8; 324];
            let p = raw.as_mut_ptr().add(1);
            crate::teb::set_last_error(0x1122_3344);

            assert_eq!(
                DwmpGetCompositionTimingInfoEx(null_mut(), null_mut()),
                E_INVALIDARG
            );

            // Bad cbSize returns HRESULT_FROM_WIN32(ERROR_BAD_LENGTH) (0x80070018) without modifying buffer.
            for bad in [0u32, 4, 291, 293, 315, 317, u32::MAX] {
                p.cast::<u32>().write_unaligned(bad);
                let snap = raw;
                assert_eq!(
                    DwmpGetCompositionTimingInfoEx(null_mut(), p),
                    ERROR_BAD_LENGTH_HR
                );
                assert_eq!(raw, snap);
            }

            // Non-null HWND is rejected with E_INVALIDARG even when cbSize is valid.
            p.cast::<u32>().write_unaligned(DWM_TIMING_INFO_EX_SIZE);
            let snap = raw;
            assert_eq!(DwmpGetCompositionTimingInfoEx(win.0, p), E_INVALIDARG);
            assert_eq!(raw, snap);

            // 292-byte standard struct on unaligned buffer matches DwmGetCompositionTimingInfo.
            p.cast::<u32>().write_unaligned(DWM_TIMING_INFO_SIZE);
            let t0 = interrupt_time_100ns();
            assert_eq!(DwmpGetCompositionTimingInfoEx(null_mut(), p), S_OK);
            let t1 = interrupt_time_100ns();
            let info292 = p.cast::<DWM_TIMING_INFO>().read_unaligned();
            let (cb, num, den, period, vblank) = (
                info292.cb_size,
                info292.rate_refresh.ui_numerator,
                info292.rate_refresh.ui_denominator,
                info292.qpc_refresh_period,
                info292.qpc_vblank,
            );
            assert_eq!(cb, DWM_TIMING_INFO_SIZE);
            assert!(num > 0 && den > 0);
            assert_eq!(period, QPC_FREQUENCY as u64 * den as u64 / num as u64);
            assert_eq!(vblank % period, 0);
            assert!(vblank <= t1 && vblank + period > t0);
            assert_eq!(
                (
                    info292.c_refresh,
                    info292.c_frame,
                    info292.c_frame_submitted,
                    info292.c_frame_displayed,
                    info292.c_frames_dropped,
                ),
                (0, 0, 0, 0, 0)
            );
            assert_eq!((raw[0], raw[293]), (0xa5, 0xa5));

            // 316-byte extended struct preserves cbSize=316 and zeroes the 24-byte tail.
            raw.fill(0xa5);
            p.cast::<u32>().write_unaligned(DWM_TIMING_INFO_EX_SIZE);
            assert_eq!(DwmpGetCompositionTimingInfoEx(null_mut(), p), S_OK);
            let ex = p.cast::<DwmTimingInfoEx>().read_unaligned();
            let ex_cb = ex.base.cb_size;
            let ex_num = ex.base.rate_refresh.ui_numerator;
            let ex_den = ex.base.rate_refresh.ui_denominator;
            let ex_extra = ex.extra;
            assert_eq!(ex_cb, DWM_TIMING_INFO_EX_SIZE);
            assert_eq!((ex_num, ex_den), (num, den));
            assert_eq!(ex_extra, [0u8; 24]);
            assert_eq!((raw[0], raw[317]), (0xa5, 0xa5));

            // Cross-check refresh rate against public DwmGetCompositionTimingInfo.
            let mut pub_buf = [0u8; 292];
            pub_buf[..4].copy_from_slice(&DWM_TIMING_INFO_SIZE.to_le_bytes());
            assert_eq!(
                DwmGetCompositionTimingInfo(null_mut(), pub_buf.as_mut_ptr()),
                S_OK
            );
            let pub_info = pub_buf.as_ptr().cast::<DWM_TIMING_INFO>().read_unaligned();
            assert_eq!(
                (
                    pub_info.rate_refresh.ui_numerator,
                    pub_info.rate_refresh.ui_denominator,
                    pub_info.qpc_refresh_period,
                ),
                (num, den, period)
            );
            assert_eq!(crate::teb::last_error(), 0x1122_3344);
        }
    }

    #[test]
    fn security_descriptor_alloc_and_free_build_valid_dwm_session_dacl() {
        unsafe {
            let mut raw = [0x6du8; 16];
            let out = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let before = raw;

            crate::teb::set_last_error(0x55aa_1234);
            assert_eq!(
                DwmpAllocateSecurityDescriptor(null_mut(), 0x001f_0001),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpAllocateSecurityDescriptor(0x100usize as *mut *mut u8, 0x001f_0001),
                E_INVALIDARG
            );
            assert_eq!(raw, before);
            assert_eq!(crate::teb::last_error(), 0x55aa_1234);

            // Freeing NULL is a valid no-op matching RtlFreeHeap; bogus pointer returns FALSE.
            assert_eq!(DwmpFreeSecurityDescriptor(null_mut()), TRUE);
            assert_eq!(DwmpFreeSecurityDescriptor(0x1234usize as *mut u8), FALSE);
            assert_eq!(crate::teb::last_error(), 0x55aa_1234);

            let mask = 0x001f_0003u32;
            assert_eq!(DwmpAllocateSecurityDescriptor(out, mask), S_OK);
            assert_eq!(crate::teb::last_error(), 0x55aa_1234);
            assert_eq!((raw[0], raw[9]), (0x6d, 0x6d));

            let sd = out.read_unaligned();
            assert!(!sd.is_null());
            assert_eq!(IsValidSecurityDescriptor(sd), TRUE);

            let (mut present, mut defaulted) = (FALSE, TRUE);
            let mut dacl = null_mut();
            assert_eq!(
                GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted),
                TRUE
            );
            assert_eq!((present, defaulted), (TRUE, FALSE));
            assert_eq!(dacl, sd.add(ABSOLUTE_SD_SIZE));

            let mut ace = null_mut();
            assert_eq!(GetAce(dacl, 0, &mut ace), TRUE);
            assert!(!ace.is_null());
            // ACCESS_ALLOWED_ACE: type=0, flags=0, mask at +4, SID at +8.
            assert_eq!(ace.read(), 0);
            assert_eq!(ace.add(1).read(), 0);
            assert_eq!(ace.add(4).cast::<u32>().read_unaligned(), mask);

            let session_id: u32 =
                crate::teb::field(crate::teb::peb(), crate::teb::peb_off::SESSION_ID);
            let mut expected_sid = null_mut();
            assert_eq!(
                AllocateAndInitializeSid(
                    SECURITY_NT_AUTHORITY.as_ptr(),
                    3,
                    SECURITY_WINDOW_MANAGER_BASE_RID,
                    0,
                    session_id,
                    0,
                    0,
                    0,
                    0,
                    0,
                    &mut expected_sid,
                ),
                TRUE
            );
            assert_eq!(EqualSid(ace.add(8), expected_sid.cast()), TRUE);
            FreeSid(expected_sid);

            // Second ACE does not exist.
            let mut missing_ace = null_mut();
            assert_eq!(GetAce(dacl, 1, &mut missing_ace), FALSE);

            crate::teb::set_last_error(0x55aa_1234);
            assert_eq!(DwmpFreeSecurityDescriptor(sd), TRUE);
            assert_eq!(crate::teb::last_error(), 0x55aa_1234);
        }
    }
}
