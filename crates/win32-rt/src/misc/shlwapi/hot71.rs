//! Verified historical SHLWAPI ordinal-only exports:
//! - `#274` `RegisterGlobalHotkeyW`
//! - `#275` `RegisterGlobalHotkeyA`
//! - `#290` `SHMirrorIcon`
//! - `#385` `SHLoadRawAccelerators`
//! - `#386` `SHQueryRawAccelerator`
//! - `#387` `SHQueryRawAcceleratorMsg`
//!
//! Modern Windows 10/11 `shlwapi.dll` forwards all six ordinals to
//! `SHUNIMPL` (`#316`, `#317`, `#247`, `#338`, `#339`, `#340`). Historical ABI
//! and behavioral contracts were verified against retail Microsoft
//! `shlwapi.dll` 6.0.2900.5512 (Windows XP SP3, `4802A11676000`),
//! 6.0.3790.3959 (Windows Server 2003 SP2, `45D70AC052000`), and
//! 6.0.6002.18005 (Windows Vista SP2, `49E037F159000`, `shlwapi.pdb`
//! `4B71444384904537AE5971195A57C03D2`):
//! - `#274` (`0x41257`) & `#275` (`0x41275`) -> `DoRegisterGlobalHotkey`
//!   (`0x411be`; also present in Windows 11 x64 `ieframe.dll` RVA `0x1521d0`):
//!   `BOOL WINAPI RegisterGlobalHotkeyW/A(WORD wOldHotkey, WORD wNewHotkey, LPCWSTR/LPCSTR pszPath)`.
//! - `#290` (`0x3fc0f`; mirrored by `ieframe.dll` RVA `0x45e2dc` -> `comctl32!#414`):
//!   `BOOL WINAPI SHMirrorIcon(HICON *phicon1, HICON *phicon2)`.
//! - `#385` (`0x405cf`), `#386` (`0x40642`), `#387` (`0x4069d`):
//!   `HANDLE WINAPI SHLoadRawAccelerators(HINSTANCE hinst, LPCSTR lpTableName)`,
//!   `BOOL WINAPI SHQueryRawAccelerator(LPCVOID table, BYTE fVirtMask, BYTE fVirtMatch, WPARAM wKey, PUINT puCmd)`,
//!   `BOOL WINAPI SHQueryRawAcceleratorMsg(LPCVOID table, const MSG *pmsg, PUINT puCmd)`.
//!
//! Strictly guest-local: operates only on in-process `"Shell_TrayWnd"` windows,
//! global guest atoms, guest icon handles, guest PE resources, and guest memory.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::valid_buffer;
use crate::kernel32::{memory, process};
use crate::misc::comctl32_v6;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, HINSTANCE, LPCSTR, LPCWSTR, TRUE};
use crate::user32::{input, message, misc, window, wm, MSG, WPARAM};
use std::mem::size_of;
use std::ptr::{null, null_mut};

const WMTRAY_REGISTERHOTKEY: u32 = 0x04e9;
const WMTRAY_UNREGISTERHOTKEY: u32 = 0x04ea;
const SHELL_TRAY_CLASS: &[u8] = b"Shell_TrayWnd\0";

const LPTR: u32 = 0x0040;
const MAX_ATOM_WIDE: usize = 256;
const MAX_ATOM_ANSI: usize = 3 * 255 + 1;
const MAX_RESOURCE_NAME_ANSI: usize = 4096;
const RAW_ACCEL_HEADER_BYTES: usize = 4;
const ACCEL_STRIDE: usize = 6;

const FVIRTKEY: u8 = 0x01;
const FSHIFT: u8 = 0x04;
const FCONTROL: u8 = 0x08;
const FALT: u8 = 0x10;

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;

unsafe fn valid_ansi_z(ptr: LPCSTR, max_bytes: usize) -> bool {
    ptr as usize <= u16::MAX as usize || crate::kernel32::guest::ansi(ptr, max_bytes).is_ok()
}

unsafe fn do_register_global_hotkey(
    old_hotkey: u16,
    new_hotkey: u16,
    path_a: LPCSTR,
    path_w: LPCWSTR,
) -> BOOL {
    let tray = window::FindWindowA(SHELL_TRAY_CLASS.as_ptr(), null());
    if tray.is_null() {
        return FALSE;
    }
    // Snapshot before the synchronous unregister message can re-enter and
    // invalidate the caller's path. Small integer atoms are not pointers.
    let mut ansi = Vec::new();
    let mut wide = Vec::new();
    if new_hotkey != 0 {
        if path_a as usize > u16::MAX as usize {
            let Ok(bytes) = crate::kernel32::guest::ansi(path_a, MAX_ATOM_ANSI) else {
                teb::set_last_error(err::ERROR_NOACCESS);
                return FALSE;
            };
            ansi = bytes;
            ansi.push(0);
        } else if path_w as usize > u16::MAX as usize {
            let Ok(units) = crate::kernel32::guest::wide(path_w, MAX_ATOM_WIDE) else {
                teb::set_last_error(err::ERROR_NOACCESS);
                return FALSE;
            };
            wide = units;
            wide.push(0);
        }
    }
    if old_hotkey != 0 {
        message::SendMessageW(tray, WMTRAY_UNREGISTERHOTKEY, usize::from(old_hotkey), 0);
    }
    if new_hotkey != 0 {
        let atom = if !path_a.is_null() {
            process::GlobalAddAtomA(if ansi.is_empty() {
                path_a
            } else {
                ansi.as_ptr()
            })
        } else {
            process::GlobalAddAtomW(if wide.is_empty() {
                path_w
            } else {
                wide.as_ptr()
            })
        };
        if atom != 0 {
            message::SendMessageW(
                tray,
                WMTRAY_REGISTERHOTKEY,
                usize::from(new_hotkey),
                atom as isize,
            );
            process::GlobalDeleteAtom(atom);
        }
    }
    TRUE
}

/// `SHLWAPI` ordinal `#274` (`RegisterGlobalHotkeyW`, ordinal-only).
pub(super) unsafe extern "win64" fn RegisterGlobalHotkeyW(
    old_hotkey: u16,
    new_hotkey: u16,
    path: LPCWSTR,
) -> BOOL {
    do_register_global_hotkey(old_hotkey, new_hotkey, null(), path)
}

/// `SHLWAPI` ordinal `#275` (`RegisterGlobalHotkeyA`, ordinal-only).
pub(super) unsafe extern "win64" fn RegisterGlobalHotkeyA(
    old_hotkey: u16,
    new_hotkey: u16,
    path: LPCSTR,
) -> BOOL {
    do_register_global_hotkey(old_hotkey, new_hotkey, path, null())
}

/// `SHLWAPI` ordinal `#290` (`SHMirrorIcon`, ordinal-only).
///
/// Mirrors up to two optional `HICON` handles in place, matching `comctl32!#414`
/// (`MirrorIcon`) and historical `shlwapi!SHMirrorIcon`.
pub(super) unsafe extern "win64" fn SHMirrorIcon(phicon1: *mut usize, phicon2: *mut usize) -> BOOL {
    comctl32_v6::MirrorIcon(phicon1, phicon2)
}

/// `SHLWAPI` ordinal `#385` (`SHLoadRawAccelerators`, ordinal-only).
///
/// Loads an `RT_ACCELERATOR` resource via `LoadAcceleratorsA` and copies its
/// `ACCEL` table into a `LocalAlloc(LPTR)` block laid out as
/// `{ cAccel: i32, aAccel: [ACCEL; cAccel] }` (freed by the caller via `LocalFree`).
pub(super) unsafe extern "win64" fn SHLoadRawAccelerators(
    hinst: HINSTANCE,
    table_name: LPCSTR,
) -> HANDLE {
    if !valid_ansi_z(table_name, MAX_RESOURCE_NAME_ANSI) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return null_mut();
    }
    let haccel = misc::LoadAcceleratorsA(hinst, table_name);
    if haccel == 0 {
        return null_mut();
    }
    copy_raw_accelerators(haccel)
}

unsafe fn copy_raw_accelerators(haccel: usize) -> HANDLE {
    let mut raw = null_mut();
    let count = misc::CopyAcceleratorTableA(haccel, null_mut(), 0);
    if (1..=65535).contains(&count) {
        if let Some(bytes) = (count as usize)
            .checked_mul(ACCEL_STRIDE)
            .and_then(|n| n.checked_add(RAW_ACCEL_HEADER_BYTES))
        {
            let ptr = memory::LocalAlloc(LPTR, bytes);
            if !ptr.is_null() {
                ptr.cast::<i32>().write_unaligned(count);
                let copied = misc::CopyAcceleratorTableA(
                    haccel,
                    ptr.cast::<u8>().add(RAW_ACCEL_HEADER_BYTES),
                    count,
                );
                if copied == count {
                    raw = ptr;
                } else {
                    memory::LocalFree(ptr);
                }
            }
        }
    }
    misc::DestroyAcceleratorTable(haccel);
    raw
}

/// `SHLWAPI` ordinal `#386` (`SHQueryRawAccelerator`, ordinal-only).
///
/// Searches a raw accelerator table for an entry matching
/// `(entry.fVirt & f_virt_mask) == f_virt_match && entry.key == w_key`.
/// If `pu_cmd` (5th Win64 stack argument) is non-null, it is cleared to `0`
/// before searching and set to the matched command ID on success.
pub(super) unsafe extern "win64" fn SHQueryRawAccelerator(
    table: *const u8,
    f_virt_mask: u8,
    f_virt_match: u8,
    w_key: WPARAM,
    pu_cmd: *mut u32,
) -> BOOL {
    if !pu_cmd.is_null() {
        if !valid_buffer(pu_cmd, size_of::<u32>(), true) {
            teb::set_last_error(err::ERROR_NOACCESS);
            return FALSE;
        }
        pu_cmd.write_unaligned(0);
    }
    if table.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !valid_buffer(table, RAW_ACCEL_HEADER_BYTES, false) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let count = table.cast::<i32>().read_unaligned();
    if !(1..=65535).contains(&count) {
        return FALSE;
    }
    let Some(total_bytes) = (count as usize)
        .checked_mul(ACCEL_STRIDE)
        .and_then(|n| n.checked_add(RAW_ACCEL_HEADER_BYTES))
    else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if !valid_buffer(table, total_bytes, false) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    for i in 0..(count as usize) {
        let entry = table.add(RAW_ACCEL_HEADER_BYTES + i * ACCEL_STRIDE);
        let f_virt = entry.read();
        if (f_virt & f_virt_mask) == f_virt_match {
            let key = entry.add(2).cast::<u16>().read_unaligned();
            if usize::from(key) == w_key {
                if !pu_cmd.is_null() {
                    let cmd = entry.add(4).cast::<u16>().read_unaligned();
                    pu_cmd.write_unaligned(u32::from(cmd));
                }
                return TRUE;
            }
        }
    }
    FALSE
}

/// `SHLWAPI` ordinal `#387` (`SHQueryRawAcceleratorMsg`, ordinal-only).
///
/// Queries a raw accelerator table for `WM_KEYDOWN` or `WM_KEYUP` messages using
/// the historical `GetKeyState` modifier precedence (`VK_CONTROL` > `VK_SHIFT` > `VK_MENU`).
pub(super) unsafe extern "win64" fn SHQueryRawAcceleratorMsg(
    table: *const u8,
    pmsg: *const MSG,
    pu_cmd: *mut u32,
) -> BOOL {
    if pmsg.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !valid_buffer(pmsg, size_of::<MSG>(), false) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let msg = pmsg.read_unaligned();
    if msg.message != wm::KEYDOWN && msg.message != wm::KEYUP {
        return FALSE;
    }
    let mut f_virt = FVIRTKEY;
    if input::GetKeyState(VK_CONTROL) < 0 {
        f_virt |= FCONTROL;
    } else if input::GetKeyState(VK_SHIFT) < 0 {
        f_virt |= FSHIFT;
    } else if input::GetKeyState(VK_MENU) < 0 {
        f_virt |= FALT;
    }
    SHQueryRawAccelerator(table, f_virt, f_virt, msg.wparam, pu_cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits};
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::HWND;
    use crate::user32::{class, cursor, defproc, ws, LPARAM, LRESULT};
    use std::sync::Mutex;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TrayEvent {
        msg: u32,
        wparam: usize,
        atom: u16,
        atom_text: String,
    }

    static TRAY_EVENTS: Mutex<Vec<TrayEvent>> = Mutex::new(Vec::new());

    unsafe extern "win64" fn tray_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WMTRAY_UNREGISTERHOTKEY || msg == WMTRAY_REGISTERHOTKEY {
            let atom = if msg == WMTRAY_REGISTERHOTKEY {
                lparam as u16
            } else {
                0
            };
            let mut atom_text = String::new();
            if atom != 0 {
                let mut buf = [0u16; 260];
                let n = process::GlobalGetAtomNameW(atom, buf.as_mut_ptr(), buf.len() as i32);
                if n > 0 {
                    atom_text = from_wide(buf.as_ptr());
                }
            }
            let mut log = TRAY_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
            log.push(TrayEvent {
                msg,
                wparam,
                atom,
                atom_text,
            });
            return 1;
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn build_icon_dib_32(w: u32, h: u32, fill: [u8; 4]) -> Vec<u8> {
        let mask_stride = (((w as usize) + 31) / 32) * 4;
        let color_bytes = (w as usize) * (h as usize) * 4;
        let mask_bytes = mask_stride * (h as usize);
        let mut dib = vec![0u8; 40 + color_bytes + mask_bytes];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&(w as i32).to_le_bytes());
        dib[8..12].copy_from_slice(&((h * 2) as i32).to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        for px in dib[40..40 + color_bytes].chunks_exact_mut(4) {
            px.copy_from_slice(&fill);
        }
        dib
    }

    unsafe fn read_icon_bgra(hicon: usize, w: u32, h: u32) -> Vec<u8> {
        let mut info = cursor::ICONINFO {
            f_icon: 0,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask: 0,
            hbm_color: 0,
        };
        assert_eq!(cursor::GetIconInfo(hicon, &mut info), TRUE);
        assert_ne!(info.hbm_color, 0);
        let dc = CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&(w as i32).to_le_bytes());
        bmi[8..12].copy_from_slice(&(-(h as i32)).to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            dc,
            info.hbm_color,
            0,
            h,
            pixels.as_mut_ptr(),
            bmi.as_mut_ptr(),
            0,
        );
        assert_eq!(lines, h as i32);
        assert_eq!(DeleteDC(dc), TRUE);
        if info.hbm_mask != 0 {
            assert_eq!(DeleteObject(info.hbm_mask), TRUE);
        }
        if info.hbm_color != 0 {
            assert_eq!(DeleteObject(info.hbm_color), TRUE);
        }
        pixels
    }

    #[test]
    fn hot71_ordinals_stay_ordinal_only() {
        let cases: [(u16, &str, *const ()); 6] = [
            (
                274,
                "RegisterGlobalHotkeyW",
                RegisterGlobalHotkeyW as *const (),
            ),
            (
                275,
                "RegisterGlobalHotkeyA",
                RegisterGlobalHotkeyA as *const (),
            ),
            (290, "SHMirrorIcon", SHMirrorIcon as *const ()),
            (
                385,
                "SHLoadRawAccelerators",
                SHLoadRawAccelerators as *const (),
            ),
            (
                386,
                "SHQueryRawAccelerator",
                SHQueryRawAccelerator as *const (),
            ),
            (
                387,
                "SHQueryRawAcceleratorMsg",
                SHQueryRawAcceleratorMsg as *const (),
            ),
        ];
        for (ord, hidden, ptr) in cases {
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", ord), Some(ptr));
            assert!(crate::lookup("shlwapi.dll", hidden).is_none());
            assert!(crate::lookup("shlwapi.dll", &format!("#{ord}")).is_none());
        }
    }

    #[test]
    fn register_global_hotkey_delivers_tray_messages_and_cleans_atoms() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        TRAY_EVENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        unsafe {
            let wide_path = to_wide_z(r"C:\Hot71\Sample.lnk");
            // Without Shell_TrayWnd, both W and A return FALSE and ignore bad pointers.
            assert_eq!(
                RegisterGlobalHotkeyW(0x0641, 0x0642, wide_path.as_ptr()),
                FALSE
            );
            assert_eq!(
                RegisterGlobalHotkeyA(0x0641, 0x0642, b"C:\\Hot71\\Sample.lnk\0".as_ptr()),
                FALSE
            );
            assert_eq!(
                RegisterGlobalHotkeyW(0x0641, 0x0642, usize::MAX as LPCWSTR),
                FALSE
            );

            // Register a guest-local Shell_TrayWnd.
            let cls_name = to_wide_z("Shell_TrayWnd");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: crate::user32::register_typed_host_wndproc(tray_wndproc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_name.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let tray = window::CreateWindowExW(
                0,
                cls_name.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                16,
                16,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!tray.is_null());

            // Odd-aligned wide path for RegisterGlobalHotkeyW.
            let mut raw_wide = vec![0xaau8; 1 + wide_path.len() * 2 + 1];
            for (i, unit) in wide_path.iter().enumerate() {
                raw_wide[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(
                RegisterGlobalHotkeyW(0x0641, 0x0642, raw_wide.as_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!(raw_wide[0], 0xaa);
            assert_eq!(*raw_wide.last().unwrap(), 0xaa);

            // ANSI path for RegisterGlobalHotkeyA.
            assert_eq!(
                RegisterGlobalHotkeyA(0x0642, 0x0643, b"C:\\Hot71\\Ansi.lnk\0".as_ptr()),
                TRUE
            );

            // Unregister-only succeeds even if path is non-null/unmapped.
            assert_eq!(
                RegisterGlobalHotkeyW(0x0643, 0, usize::MAX as LPCWSTR),
                TRUE
            );
            // Zero/zero is a no-op returning TRUE when tray exists.
            assert_eq!(RegisterGlobalHotkeyA(0, 0, null()), TRUE);
            // Null path with new_hotkey skips WMTRAY_REGISTERHOTKEY and returns TRUE.
            assert_eq!(RegisterGlobalHotkeyW(0, 0x0644, null()), TRUE);
            // Inaccessible path pointer fails cleanly before sending any tray message.
            teb::set_last_error(0);
            assert_eq!(
                RegisterGlobalHotkeyW(0x0644, 0x0645, usize::MAX as LPCWSTR),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(window::DestroyWindow(tray), TRUE);
            let _ = class::UnregisterClassW(cls_name.as_ptr(), null_mut());

            let events = TRAY_EVENTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            assert_eq!(events.len(), 5);
            assert_eq!(
                (events[0].msg, events[0].wparam, events[0].atom),
                (WMTRAY_UNREGISTERHOTKEY, 0x0641, 0)
            );
            assert_eq!(events[1].msg, WMTRAY_REGISTERHOTKEY);
            assert_eq!(events[1].wparam, 0x0642);
            assert_ne!(events[1].atom, 0);
            assert_eq!(events[1].atom_text, r"C:\Hot71\Sample.lnk");
            // Atom was deleted by RegisterGlobalHotkeyW after SendMessageW.
            let mut probe = [0u16; 32];
            assert_eq!(
                process::GlobalGetAtomNameW(events[1].atom, probe.as_mut_ptr(), 32),
                0
            );

            assert_eq!(
                (events[2].msg, events[2].wparam, events[2].atom),
                (WMTRAY_UNREGISTERHOTKEY, 0x0642, 0)
            );
            assert_eq!(events[3].msg, WMTRAY_REGISTERHOTKEY);
            assert_eq!(events[3].wparam, 0x0643);
            assert_ne!(events[3].atom, 0);
            assert_eq!(events[3].atom_text, r"C:\Hot71\Ansi.lnk");
            assert_eq!(
                process::GlobalGetAtomNameW(events[3].atom, probe.as_mut_ptr(), 32),
                0
            );

            assert_eq!(
                (events[4].msg, events[4].wparam, events[4].atom),
                (WMTRAY_UNREGISTERHOTKEY, 0x0643, 0)
            );

            // After teardown, calls return FALSE again.
            assert_eq!(RegisterGlobalHotkeyW(0, 0x0646, wide_path.as_ptr()), FALSE);
        }
    }

    #[test]
    fn sh_mirror_icon_mirrors_unaligned_and_aliased_pairs() {
        unsafe {
            let mut dib = build_icon_dib_32(8, 2, [10, 20, 30, 255]);
            // Bottom-up row 0, col 0 -> top-down row 1, col 0.
            dib[40..44].copy_from_slice(&[1, 2, 3, 255]);
            // Bottom-up row 1, col 0 -> top-down row 0, col 0.
            dib[40 + 8 * 4..40 + 9 * 4].copy_from_slice(&[4, 5, 6, 255]);

            let hicon = cursor::CreateIconFromResourceEx(
                dib.as_ptr(),
                dib.len() as u32,
                TRUE,
                0x30000,
                8,
                2,
                0,
            );
            assert_ne!(hicon, 0);
            let before = read_icon_bgra(hicon, 8, 2);
            assert_eq!(&before[0..4], &[4, 5, 6, 255]);
            assert_eq!(&before[8 * 4..8 * 4 + 4], &[1, 2, 3, 255]);

            let mut raw = [0x5au8; 10];
            let slot = raw.as_mut_ptr().add(1).cast::<usize>();
            slot.write_unaligned(hicon);

            // Reject null/null, bad handle, overlapping slots, and inaccessible pointer.
            assert_eq!(SHMirrorIcon(null_mut(), null_mut()), FALSE);
            let mut bad = usize::MAX;
            assert_eq!(SHMirrorIcon(slot, &mut bad), FALSE);
            assert_eq!(SHMirrorIcon(slot, raw.as_mut_ptr().add(2).cast()), FALSE);
            assert_eq!(SHMirrorIcon(usize::MAX as *mut usize, null_mut()), FALSE);
            assert_eq!(read_icon_bgra(hicon, 8, 2), before);

            // Mirror via unaligned slot.
            assert_eq!(SHMirrorIcon(slot, null_mut()), TRUE);
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));
            let mirrored = read_icon_bgra(slot.read_unaligned(), 8, 2);
            assert_eq!(&mirrored[7 * 4..8 * 4], &[4, 5, 6, 255]);
            assert_eq!(&mirrored[15 * 4..16 * 4], &[1, 2, 3, 255]);

            // Aliased slots mirror once, restoring the original icon.
            assert_eq!(SHMirrorIcon(slot, slot), TRUE);
            assert_eq!(read_icon_bgra(slot.read_unaligned(), 8, 2), before);

            assert_eq!(cursor::DestroyIcon(slot.read_unaligned()), TRUE);
        }
    }

    #[test]
    fn raw_accelerators_load_query_and_msg_match_historical_abi() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The Win64 fixture exercises resource loading through the PE loader.
        // Native tests start with a live in-memory accelerator table.
        let mut accels = Vec::new();
        let specs: [(u16, u16, u16); 5] = [
            (u16::from(FVIRTKEY | FCONTROL), b'A' as u16, 101),
            (u16::from(FVIRTKEY | FSHIFT), b'B' as u16, 102),
            (u16::from(FVIRTKEY | FALT), b'C' as u16, 103),
            (u16::from(FVIRTKEY), 0x0d, 104),
            (0x0080, b'z' as u16, 105),
        ];
        for (flags, key, cmd) in specs {
            accels.extend_from_slice(&flags.to_le_bytes());
            accels.extend_from_slice(&key.to_le_bytes());
            accels.extend_from_slice(&cmd.to_le_bytes());
        }
        unsafe {
            let haccel = misc::CreateAcceleratorTableA(accels.as_ptr(), specs.len() as i32);
            assert_ne!(haccel, 0);
            let raw_id = copy_raw_accelerators(haccel);
            assert!(!raw_id.is_null());
            assert_eq!(misc::DestroyAcceleratorTable(haccel), FALSE);
            let tbl = raw_id.cast::<u8>();
            assert_eq!(tbl.cast::<i32>().read_unaligned(), 5);
            // Verify FEND (0x80) was stripped on entry 4.
            assert_eq!(tbl.add(4 + 4 * 6).read(), 0);
            assert_eq!(
                tbl.add(4 + 4 * 6 + 2).cast::<u16>().read_unaligned(),
                b'z' as u16
            );
            assert_eq!(tbl.add(4 + 4 * 6 + 4).cast::<u16>().read_unaligned(), 105);

            // SHQueryRawAccelerator: odd-aligned puCmd, null puCmd, miss zeroes puCmd,
            // high-bit WPARAM non-match, and invalid pointer checks.
            let mut cmd_raw = [0x77u8; 6];
            let cmd_ptr = cmd_raw.as_mut_ptr().add(1).cast::<u32>();
            cmd_ptr.write_unaligned(0xdead_beef);
            assert_eq!(
                SHQueryRawAccelerator(
                    tbl,
                    FVIRTKEY | FCONTROL,
                    FVIRTKEY | FCONTROL,
                    b'A' as usize,
                    cmd_ptr,
                ),
                TRUE
            );
            assert_eq!(cmd_ptr.read_unaligned(), 101);
            assert_eq!((cmd_raw[0], cmd_raw[5]), (0x77, 0x77));

            // Miss must zero *puCmd.
            assert_eq!(
                SHQueryRawAccelerator(
                    tbl,
                    FVIRTKEY | FALT,
                    FVIRTKEY | FALT,
                    b'A' as usize,
                    cmd_ptr
                ),
                FALSE
            );
            assert_eq!(cmd_ptr.read_unaligned(), 0);

            // Null puCmd still returns TRUE on match.
            assert_eq!(
                SHQueryRawAccelerator(tbl, FVIRTKEY, FVIRTKEY, 0x0d, null_mut()),
                TRUE
            );
            // Non-zero upper 32 bits in WPARAM must not match 16-bit ACCEL.key.
            assert_eq!(
                SHQueryRawAccelerator(
                    tbl,
                    FVIRTKEY | FCONTROL,
                    FVIRTKEY | FCONTROL,
                    0x0001_0000_0041usize,
                    cmd_ptr,
                ),
                FALSE
            );

            // Unaligned manual table + zero count + inaccessible buffers.
            let mut manual = [0xeeu8; 1 + 4 + 6 + 1];
            manual[1..5].copy_from_slice(&1i32.to_le_bytes());
            manual[5] = FVIRTKEY | FALT;
            manual[7..9].copy_from_slice(&(b'Q' as u16).to_le_bytes());
            manual[9..11].copy_from_slice(&777u16.to_le_bytes());
            assert_eq!(
                SHQueryRawAccelerator(
                    manual.as_ptr().add(1),
                    FVIRTKEY | FALT,
                    FVIRTKEY | FALT,
                    b'Q' as usize,
                    cmd_ptr,
                ),
                TRUE
            );
            assert_eq!(cmd_ptr.read_unaligned(), 777);

            let empty = [0u8; 4];
            cmd_ptr.write_unaligned(0x1234);
            assert_eq!(
                SHQueryRawAccelerator(empty.as_ptr(), FVIRTKEY, FVIRTKEY, 0x0d, cmd_ptr),
                FALSE
            );
            assert_eq!(cmd_ptr.read_unaligned(), 0);

            assert_eq!(
                SHQueryRawAccelerator(null(), FVIRTKEY, FVIRTKEY, 0x0d, cmd_ptr),
                FALSE
            );
            assert_eq!(
                SHQueryRawAccelerator(tbl, FVIRTKEY, FVIRTKEY, 0x0d, usize::MAX as *mut u32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // SHQueryRawAcceleratorMsg with odd-aligned MSG and keyboard modifier precedence.
            let mut saved_kb = [0u8; 256];
            assert_eq!(input::GetKeyboardState(saved_kb.as_mut_ptr()), TRUE);
            let mut kb = [0u8; 256];
            assert_eq!(input::SetKeyboardState(kb.as_ptr()), TRUE);

            let mut msg_raw = [0x33u8; 1 + size_of::<MSG>() + 1];
            let msg_ptr = msg_raw.as_mut_ptr().add(1).cast::<MSG>();

            // Non-KEYDOWN/KEYUP (WM_CHAR = 0x102) returns FALSE and leaves *puCmd untouched.
            cmd_ptr.write_unaligned(0x5555);
            msg_ptr.write_unaligned(MSG {
                message: 0x0102,
                wparam: b'z' as usize,
                ..MSG::default()
            });
            assert_eq!(SHQueryRawAcceleratorMsg(tbl, msg_ptr, cmd_ptr), FALSE);
            assert_eq!(cmd_ptr.read_unaligned(), 0x5555);

            // WM_KEYDOWN with no modifiers -> FVIRTKEY (0x01).
            msg_ptr.write_unaligned(MSG {
                message: wm::KEYDOWN,
                wparam: 0x0d,
                ..MSG::default()
            });
            assert_eq!(SHQueryRawAcceleratorMsg(tbl, msg_ptr, cmd_ptr), TRUE);
            assert_eq!(cmd_ptr.read_unaligned(), 104);

            // Ctrl+Shift both pressed -> historical precedence picks Ctrl (0x09).
            kb[VK_CONTROL as usize] = 0x80;
            kb[VK_SHIFT as usize] = 0x80;
            assert_eq!(input::SetKeyboardState(kb.as_ptr()), TRUE);
            msg_ptr.write_unaligned(MSG {
                message: wm::KEYUP,
                wparam: b'A' as usize,
                ..MSG::default()
            });
            assert_eq!(SHQueryRawAcceleratorMsg(tbl, msg_ptr, cmd_ptr), TRUE);
            assert_eq!(cmd_ptr.read_unaligned(), 101);
            msg_ptr.write_unaligned(MSG {
                message: wm::KEYDOWN,
                wparam: b'B' as usize,
                ..MSG::default()
            });
            assert_eq!(SHQueryRawAcceleratorMsg(tbl, msg_ptr, cmd_ptr), FALSE);
            assert_eq!(cmd_ptr.read_unaligned(), 0);

            // Shift+Alt both pressed -> historical precedence picks Shift (0x05).
            kb[VK_CONTROL as usize] = 0;
            kb[VK_MENU as usize] = 0x80;
            assert_eq!(input::SetKeyboardState(kb.as_ptr()), TRUE);
            assert_eq!(SHQueryRawAcceleratorMsg(tbl, msg_ptr, cmd_ptr), TRUE);
            assert_eq!(cmd_ptr.read_unaligned(), 102);

            // Alt only -> FVIRTKEY|FALT (0x11).
            kb[VK_SHIFT as usize] = 0;
            assert_eq!(input::SetKeyboardState(kb.as_ptr()), TRUE);
            msg_ptr.write_unaligned(MSG {
                message: wm::KEYDOWN,
                wparam: b'C' as usize,
                ..MSG::default()
            });
            assert_eq!(SHQueryRawAcceleratorMsg(tbl, msg_ptr, cmd_ptr), TRUE);
            assert_eq!(cmd_ptr.read_unaligned(), 103);

            assert_eq!(SHQueryRawAcceleratorMsg(tbl, null(), cmd_ptr), FALSE);
            assert_eq!(
                SHQueryRawAcceleratorMsg(tbl, usize::MAX as *const MSG, cmd_ptr),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(input::SetKeyboardState(saved_kb.as_ptr()), TRUE);
            assert!(memory::LocalFree(raw_id).is_null());
        }
    }
}
