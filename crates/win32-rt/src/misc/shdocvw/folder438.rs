//! Historical `shdocvw.dll` private ordinal-only (`-noname`) export:
//! - `#115` `CreateFromDesktop`
//!
//! # Verified Windows Server 2003 SP2 x64 PE/PDB evidence
//! All behavior below was verified statically against Windows Server 2003 SP2 x64
//! retail binaries and matching CodeView PDBs:
//! - `shdocvw.dll` (`SHA-256 17ea7a0abaf1417babaeee46f72ab0cd174a4f4f44e0502e3730ae5def786ede`,
//!   `shdocvw.pdb` GUID `F9D86C68FE0C4F86A53FCE957B1E68F62`):
//!   - `#115` `CreateFromDesktop` at RVA `0x12f7c0` (`+2` hotpatch `0x12f7c2`)
//!   - `ILRootedCreateIDList` at RVA `0x152130`
//!   - `CLSID_ShellDesktop` (`00021400-0000-0000-C000-000000000046`) at RVA `0x1f5f0`
//!   - `Str_SetPtrA` thunk at RVA `0x158eb0` -> `comctl32.dll!#234`
//!   - `SHCreateFromDesktop` delay thunk at RVA `0x15a300` -> `browseui.dll!#106`
//! - `browseui.dll` (`SHA-256 b769d7478599017f87689deee5f52807bd9610f2e76c64d216082b196c25362a`,
//!   `browseui.pdb` GUID `4D8A92881F474DB3A8224BCD559E504F2`):
//!   - `#106` `SHCreateFromDesktop` at RVA `0x76580`
//!   - `FindRootedDesktop(LPCITEMIDLIST)` at RVA `0x759e0`
//!   - `FindRootEnumProc(HWND, LPARAM)` at RVA `0x75940`
//!   - `ConvertNFItoHNFBLOCK(IETHREADPARAM*, LPCWSTR, DWORD)` at RVA `0x75b40`
//!   - `ConvertHNFBLOCKtoNFI(HNFBLOCK)` at RVA `0x75da0`
//!   - `#127` `SHOnCWMCommandLine` at RVA `0x762d0`
//!   - `CProxyDesktop::ProxyWndProc` at RVA `0x76300` (`WM_USER+11` / `WM_USER+13`)
//! - `shell32.dll` (`SHA-256 706654d933e6882e6fe3b9ff23bbb124e7b57ac84ba1cc62dc2cade7fef2073f`,
//!   `shell32.pdb` GUID `F94FE95108674A2B836DBDE4FCD92EB82`):
//!   - `#68` `SHGetSetSettings`, `#100` `SHRestricted`, `#152` `ILGetSize`,
//!     `#155` `ILFree`, `#189` `ILCreateFromPathA`
//!
//! # Exact verified wire formats & scope
//! - Input `NEWFOLDERINFO` (`0x50` bytes on x64):
//!   - `+0x00`: `psz` (`LPSTR`, or `LPWSTR` when `COF_PARSEPATHW = 0x0200_0000` is set)
//!   - `+0x08`: `pidl` (`LPITEMIDLIST`)
//!   - `+0x10`: `uFlags` (`DWORD`, `COF_*`)
//!   - `+0x14`: `nShow` (`int`)
//!   - `+0x38`: `pidlRoot` (`LPITEMIDLIST`)
//!   - `+0x40..+0x50`: `clsid` (`GUID`)
//! - Shared `HNFBLOCK` (`0x44`-byte header + contiguous payload allocated via `SHAllocShared`):
//!   - `+0x00`: `cbSize` (`u32`, total block size)
//!   - `+0x04`: `uFlags` (`u32`, post-rooting flags)
//!   - `+0x08`: `nShow` (`i32`)
//!   - `+0x0c`: `hwndCaller` (`u32`, `0`)
//!   - `+0x10`: `dwHotKey` (`u32`, low 32 bits of `STARTUPINFOW` offset `+0x50`)
//!   - `+0x14..+0x34`: 8 zero `u32` fields (`ptp+0xb0..+0xd0`)
//!   - `+0x34`: `off_pidl` (`u32`, `0x44` when PIDL present, else `0`)
//!   - `+0x38`: `off_pidlSelect` (`u32`, `0`)
//!   - `+0x3c`: `off_pidlRoot` (`u32`, offset of 8 zero bytes when `COF_HASHMONITOR = 0x8000` set, else `0`)
//!   - `+0x40`: `off_pszPath` (`u32`, offset of UTF-16LE NUL-terminated path when `COF_PARSEPATHW` set, else `0`)
//! - Guest-local only: requires a live guest desktop consumer (`GetShellWindow()` or a
//!   `"Proxy Desktop"` window accepting `WM_USER + 13`) in the current guest process, posts
//!   `WM_USER + 11` (`0x040B`) with `wParam = 0, lParam = HNFBLOCK`, and rejects spawning
//!   (`COF_SEPARATEPROCESS`, `/INPROC`, or missing desktop consumer) with `ERROR_NOT_SUPPORTED`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr::{null, null_mut};

use crate::kernel32::file::GetCurrentDirectoryA;
use crate::kernel32::guest;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::kernel32::process::{GetCurrentProcessId, GetStartupInfoW};
use crate::misc::comctl32_v6::Str_SetPtrA;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::shcore::SHGetValueW;
use crate::misc::shell32::{
    ILCreateFromPathA, ILFree, PathCombineA, SHGetSetSettings, SHRestricted,
};
use crate::misc::shlwapi::{PathIsURLA, SHAllocShared, SHFreeShared};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::{err, BOOL, FALSE, HANDLE, HWND, LPCVOID, LPSTR, LPVOID, TRUE};
use crate::user32::message::{PostMessageW, SendMessageW};
use crate::user32::misc::AllowSetForegroundWindow;
use crate::user32::window::{
    top_level_windows, GetClassNameW, GetShellWindow, GetWindowThreadProcessId, IsWindow,
};
use crate::user32::{LPARAM, WPARAM};

// ---------------------------------------------------------------------------
// Verified constants
// ---------------------------------------------------------------------------

const NEWFOLDERINFO_SIZE: usize = 0x50;
const HNFBLOCK_HEADER_SIZE: usize = 0x44;
const STARTUPINFOW_SIZE: usize = 0x68;
const STARTUPINFOW_HOTKEY_OFFSET: usize = 0x50;
const SHELLSTATE_SIZE: usize = 32;
const SHELLSTATE_SEPPROCESS_OFFSET: usize = 0x1c;

const MAX_PIDL_BYTES: usize = 64 * 1024;
const MAX_PIDL_ITEMS: usize = 1024;
const MAX_ANSI_PATH_BYTES: usize = 4096;
const MAX_WIDE_PATH_UNITS: usize = 8192;
const MAX_HNFBLOCK_BYTES: usize = 256 * 1024;
const MAX_PATH_BYTES: usize = 260;

const ROOTED_ITEM_HEADER_SIZE: usize = 0x14;
const ROOTED_ITEM_TYPE: u8 = 0x1e;

const COF_NEWROOT: u32 = 0x0000_0010;
const COF_ROOTCLASS: u32 = 0x0000_0020;
const COF_ROOT_MASK: u32 = COF_NEWROOT | COF_ROOTCLASS;
const COF_INPROC: u32 = 0x0000_0400;
const COF_HASHMONITOR: u32 = 0x0000_8000;
const COF_SEPARATEPROCESS: u32 = 0x0002_0000;
const COF_PARSEPATHW: u32 = 0x0200_0000;

const REST_SEPARATEPROCESS: u32 = 0x0080_0000;
const SSF_SEPPROCESS: u32 = 0x0008_0000;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const EXPLORER_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
const DESKTOP_PROCESS_VALUE: &str = "DesktopProcess";
const PROXY_DESKTOP_CLASS: &str = "Proxy Desktop";

/// `WM_USER + 11` (`CWM_COMMANDLINE`) posted to the desktop consumer with `lParam = HNFBLOCK`.
const CWM_COMMANDLINE: u32 = 0x040b;
/// `WM_USER + 13` (`CWM_COMPAREROOT`) sent to `"Proxy Desktop"` windows with `wParam = pid, lParam = hPidl`.
const CWM_COMPAREROOT: u32 = 0x040d;

/// Verified `CLSID_ShellDesktop` (`00021400-0000-0000-C000-000000000046`, `shdocvw.dll` RVA `0x1f5f0`).
const CLSID_SHELL_DESKTOP: [u8; 16] = [
    0x00, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

// ---------------------------------------------------------------------------
// Checked guest memory helpers
// ---------------------------------------------------------------------------

#[derive(PartialEq)]
struct RawNewFolderInfo {
    psz: usize,
    pidl: usize,
    u_flags: u32,
    n_show: i32,
    pidl_root: usize,
    clsid: [u8; 16],
}

unsafe fn read_newfolderinfo(pfi: *mut u8) -> Result<RawNewFolderInfo, u32> {
    if pfi.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let raw = guest::read::<NEWFOLDERINFO_SIZE>(pfi as *const u8)?;
    let psz = usize::from_le_bytes(raw[0x00..0x08].try_into().unwrap());
    let pidl = usize::from_le_bytes(raw[0x08..0x10].try_into().unwrap());
    let u_flags = u32::from_le_bytes(raw[0x10..0x14].try_into().unwrap());
    let n_show = i32::from_le_bytes(raw[0x14..0x18].try_into().unwrap());
    let pidl_root = usize::from_le_bytes(raw[0x38..0x40].try_into().unwrap());
    let mut clsid = [0u8; 16];
    clsid.copy_from_slice(&raw[0x40..0x50]);
    Ok(RawNewFolderInfo {
        psz,
        pidl,
        u_flags,
        n_show,
        pidl_root,
        clsid,
    })
}

unsafe fn read_guest_bytes(src: usize, len: usize) -> Result<Vec<u8>, u32> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if src == 0 || !guest_io_accessible(src, len, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let mut out = vec![0u8; len];
    if read_guest_io_bytes(src as *const u8, &mut out).is_err() {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(out)
}

/// Validates and copies a guest `ITEMIDLIST` (including the 2-byte `0x0000`
/// terminator) using checked unaligned reads and strict byte/item bounds.
unsafe fn read_guest_pidl(ptr: usize) -> Result<Vec<u8>, u32> {
    if ptr == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut out = Vec::new();
    let mut cur = ptr;
    for _ in 0..MAX_PIDL_ITEMS {
        let cb_bytes = guest::read::<2>(cur as *const u8)?;
        let cb = u16::from_le_bytes(cb_bytes) as usize;
        if cb == 0 {
            if out.len().saturating_add(2) > MAX_PIDL_BYTES {
                return Err(err::ERROR_INVALID_DATA);
            }
            out.extend_from_slice(&[0u8, 0u8]);
            return Ok(out);
        }
        if cb < 2 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let Some(next_len) = out.len().checked_add(cb).and_then(|v| v.checked_add(2)) else {
            return Err(err::ERROR_INVALID_DATA);
        };
        if next_len > MAX_PIDL_BYTES {
            return Err(err::ERROR_INVALID_DATA);
        }
        let item = read_guest_bytes(cur, cb)?;
        out.extend_from_slice(&item);
        cur = cur.checked_add(cb).ok_or(err::ERROR_NOACCESS)?;
    }
    Err(err::ERROR_INVALID_DATA)
}

/// Builds a rooted IDList matching `shdocvw!ILRootedCreateIDList` (RVA `0x152130`):
/// `[cb: u16, 0x1e, 0x00, clsid: [u8; 16], root_pidl..., 0x00, 0x00]`.
fn build_rooted_pidl(clsid: Option<[u8; 16]>, root_bytes: &[u8]) -> Result<Vec<u8>, u32> {
    let item_cb = root_bytes
        .len()
        .checked_add(ROOTED_ITEM_HEADER_SIZE)
        .ok_or(err::ERROR_INVALID_DATA)?;
    if item_cb > u16::MAX as usize {
        return Err(err::ERROR_INVALID_DATA);
    }
    let total = item_cb.checked_add(2).ok_or(err::ERROR_INVALID_DATA)?;
    if total > MAX_PIDL_BYTES {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(item_cb as u16).to_le_bytes());
    out.push(ROOTED_ITEM_TYPE);
    out.push(0x00);
    out.extend_from_slice(&clsid.unwrap_or(CLSID_SHELL_DESKTOP));
    out.extend_from_slice(root_bytes);
    out.extend_from_slice(&[0u8, 0u8]);
    Ok(out)
}

/// Allocates a `CoTaskMemAlloc`-backed PIDL copy for writing into `pfi->pidl`.
unsafe fn alloc_cotask_pidl(bytes: &[u8]) -> Result<*mut u8, u32> {
    if bytes.is_empty() || bytes.len() > MAX_PIDL_BYTES {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mem = CoTaskMemAlloc(bytes.len()) as *mut u8;
    if mem.is_null() {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    Ok(mem)
}

// ---------------------------------------------------------------------------
// Desktop discovery (`browseui!FindRootedDesktop` RVA 0x759e0 & `0x75940`)
// ---------------------------------------------------------------------------

unsafe fn separate_desktop_process_enabled() -> bool {
    if SHRestricted(REST_SEPARATEPROCESS) != 0 {
        return true;
    }
    let mut ss = [0u8; SHELLSTATE_SIZE];
    SHGetSetSettings(ss.as_mut_ptr().cast(), SSF_SEPPROCESS, FALSE);
    let word7 = u32::from_le_bytes(
        ss[SHELLSTATE_SEPPROCESS_OFFSET..SHELLSTATE_SEPPROCESS_OFFSET + 4]
            .try_into()
            .unwrap(),
    );
    if (word7 & 1) != 0 {
        return true;
    }
    let key_w = to_wide_z(EXPLORER_KEY);
    let val_w = to_wide_z(DESKTOP_PROCESS_VALUE);
    let mut dw_val: u32 = 0;
    let mut cb: u32 = 4;
    let status = SHGetValueW(
        HKEY_CURRENT_USER,
        key_w.as_ptr(),
        val_w.as_ptr(),
        null_mut(),
        (&mut dw_val as *mut u32) as LPVOID,
        &mut cb,
    );
    status == err::ERROR_SUCCESS && cb == 4 && dw_val != 0
}

unsafe fn is_live_local_window(hwnd: HWND, current_pid: u32) -> bool {
    if hwnd.is_null() || IsWindow(hwnd) == FALSE {
        return false;
    }
    let mut pid: u32 = 0;
    let tid = GetWindowThreadProcessId(hwnd, &mut pid);
    tid != 0 && pid == current_pid
}

unsafe fn is_proxy_desktop_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 40];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len <= 0 || (len as usize) >= buf.len() {
        return false;
    }
    let Ok(name) = String::from_utf16(&buf[..len as usize]) else {
        return false;
    };
    name.eq_ignore_ascii_case(PROXY_DESKTOP_CLASS)
}

/// Locates a live guest-local desktop window matching `browseui!FindRootedDesktop`
/// (`0x759e0`) and `FindRootEnumProc` (`0x75940`) without holding any locks across
/// `SendMessageW` callbacks. Always frees the temporary `SHAllocShared` PIDL.
unsafe fn find_rooted_desktop(pidl_bytes: Option<&[u8]>, current_pid: u32) -> Option<HWND> {
    let shell_hwnd = GetShellWindow();
    if !separate_desktop_process_enabled() && is_live_local_window(shell_hwnd, current_pid) {
        return Some(shell_hwnd);
    }

    let (data_ptr, data_len): (LPCVOID, u32) = match pidl_bytes {
        Some(b) if !b.is_empty() => (
            b.as_ptr().cast(),
            u32::try_from(b.len()).ok()?,
        ),
        _ => (null(), 0),
    };
    let h_pidl = SHAllocShared(data_ptr, data_len, current_pid);
    if h_pidl.is_null() {
        return None;
    }

    let mut found: Option<HWND> = None;
    let candidates = top_level_windows();
    for raw_hwnd in candidates {
        let hwnd = raw_hwnd as HWND;
        if !is_live_local_window(hwnd, current_pid) {
            continue;
        }
        if !is_proxy_desktop_class(hwnd) {
            continue;
        }
        let Some(original) = crate::user32::window::get(raw_hwnd) else { continue };
        let matched = SendMessageW(
            hwnd,
            CWM_COMPAREROOT,
            current_pid as WPARAM,
            h_pidl as LPARAM,
        );
        if matched != 0 && is_live_local_window(hwnd, current_pid)
            && crate::user32::window::get(raw_hwnd).is_some_and(|w| std::sync::Arc::ptr_eq(&w, &original))
        {
            found = Some(hwnd);
            break;
        }
    }

    let _ = SHFreeShared(h_pidl, current_pid);
    found
}

// ---------------------------------------------------------------------------
// `0x44`-byte `HNFBLOCK` serialization (`browseui!ConvertNFItoHNFBLOCK` 0x75b40)
// ---------------------------------------------------------------------------

unsafe fn read_startup_hotkey() -> u32 {
    let mut si = [0u8; STARTUPINFOW_SIZE];
    si[0..4].copy_from_slice(&(STARTUPINFOW_SIZE as u32).to_le_bytes());
    GetStartupInfoW(si.as_mut_ptr());
    u32::from_le_bytes(
        si[STARTUPINFOW_HOTKEY_OFFSET..STARTUPINFOW_HOTKEY_OFFSET + 4]
            .try_into()
            .unwrap(),
    )
}

fn serialize_hnfblock(
    u_flags: u32,
    n_show: i32,
    dw_hotkey: u32,
    pidl_bytes: Option<&[u8]>,
    psz_path_w: Option<&[u16]>,
) -> Result<Vec<u8>, u32> {
    let cb_pidl = pidl_bytes.map_or(0usize, |b| b.len());
    let cb_hmonitor = if (u_flags & COF_HASHMONITOR) != 0 {
        8usize
    } else {
        0usize
    };
    let cb_psz = match psz_path_w {
        Some(units) => units
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_mul(2))
            .ok_or(err::ERROR_INVALID_DATA)?,
        None => 0usize,
    };

    let total = HNFBLOCK_HEADER_SIZE
        .checked_add(cb_pidl)
        .and_then(|v| v.checked_add(cb_hmonitor))
        .and_then(|v| v.checked_add(cb_psz))
        .ok_or(err::ERROR_INVALID_DATA)?;
    if total > MAX_HNFBLOCK_BYTES || u32::try_from(total).is_err() {
        return Err(err::ERROR_INVALID_DATA);
    }

    let mut buf = vec![0u8; total];
    buf[0x00..0x04].copy_from_slice(&(total as u32).to_le_bytes());
    buf[0x04..0x08].copy_from_slice(&u_flags.to_le_bytes());
    buf[0x08..0x0c].copy_from_slice(&(n_show as u32).to_le_bytes());
    // +0x0c = hwndCaller (0)
    buf[0x10..0x14].copy_from_slice(&dw_hotkey.to_le_bytes());
    // +0x14..+0x34 = 8 zero u32 fields (ptp+0xb0..+0xd0)

    let mut cursor = HNFBLOCK_HEADER_SIZE;
    if let Some(pidl) = pidl_bytes {
        if !pidl.is_empty() {
            buf[0x34..0x38].copy_from_slice(&(cursor as u32).to_le_bytes());
            buf[cursor..cursor + pidl.len()].copy_from_slice(pidl);
            cursor += pidl.len();
        }
    }
    // +0x38 = off_pidlSelect (0)
    if cb_hmonitor != 0 {
        buf[0x3c..0x40].copy_from_slice(&(cursor as u32).to_le_bytes());
        // 8 zero bytes from zero-initialized ptp+0xa8
        cursor += cb_hmonitor;
    }
    if let Some(units) = psz_path_w {
        buf[0x40..0x44].copy_from_slice(&(cursor as u32).to_le_bytes());
        for &u in units {
            buf[cursor..cursor + 2].copy_from_slice(&u.to_le_bytes());
            cursor += 2;
        }
        buf[cursor..cursor + 2].copy_from_slice(&0u16.to_le_bytes());
        cursor += 2;
    }
    debug_assert_eq!(cursor, total);
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Staged input normalization (`shdocvw!CreateFromDesktop` RVA 0x12f7c0)
// ---------------------------------------------------------------------------

enum PendingMutation {
    None,
    RootedPidl {
        rooted_bytes: Vec<u8>,
        new_u_flags: u32,
        old_pidl_root: usize,
    },
    AnsiCombinedPath {
        combined_z: Vec<u8>,
    },
}

struct StagedRequest {
    effective_u_flags: u32,
    n_show: i32,
    effective_pidl: Option<Vec<u8>>,
    effective_psz_w: Option<Vec<u16>>,
    mutation: PendingMutation,
}

unsafe fn stage_request(pfi: *mut u8, raw: &RawNewFolderInfo) -> Result<StagedRequest, u32> {
    if (raw.u_flags & (COF_SEPARATEPROCESS | COF_INPROC)) != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }

    let parse_path_w = (raw.u_flags & COF_PARSEPATHW) != 0;
    let effective_psz_w = if parse_path_w && raw.psz != 0 {
        Some(guest::wide(raw.psz as *const u16, MAX_WIDE_PATH_UNITS)?)
    } else {
        None
    };

    // Case 1: caller already supplied `pfi->pidl` (`12f7d9: cmp [rcx+0x8], 0; jne 12f88c`).
    if raw.pidl != 0 {
        let pidl = read_guest_pidl(raw.pidl)?;
        return Ok(StagedRequest {
            effective_u_flags: raw.u_flags,
            n_show: raw.n_show,
            effective_pidl: Some(pidl),
            effective_psz_w,
            mutation: PendingMutation::None,
        });
    }

    // Case 2: rooted request (`(uFlags & 0x30) != 0 || pidlRoot != NULL`, `12f839..12f889`).
    if (raw.u_flags & COF_ROOT_MASK) != 0 || raw.pidl_root != 0 {
        if !guest::writable(pfi, NEWFOLDERINFO_SIZE) {
            return Err(err::ERROR_NOACCESS);
        }
        let root_bytes = if raw.pidl_root != 0 {
            read_guest_pidl(raw.pidl_root)?
        } else {
            Vec::new()
        };
        let clsid = if (raw.u_flags & COF_ROOTCLASS) != 0 {
            Some(raw.clsid)
        } else {
            None
        };
        let rooted_bytes = build_rooted_pidl(clsid, &root_bytes)?;
        let new_u_flags = raw.u_flags & !COF_ROOT_MASK;
        return Ok(StagedRequest {
            effective_u_flags: new_u_flags,
            n_show: raw.n_show,
            effective_pidl: Some(rooted_bytes.clone()),
            effective_psz_w,
            mutation: PendingMutation::RootedPidl {
                rooted_bytes,
                new_u_flags,
                old_pidl_root: raw.pidl_root,
            },
        });
    }

    // Case 3a: `COF_PARSEPATHW` with `pidl == NULL` and no root.
    if parse_path_w {
        if effective_psz_w.is_none() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        return Ok(StagedRequest {
            effective_u_flags: raw.u_flags,
            n_show: raw.n_show,
            effective_pidl: None,
            effective_psz_w,
            mutation: PendingMutation::None,
        });
    }

    // Case 3b: legacy ANSI path (`12f7f5..12f837` -> `7661c..7662f`).
    let input_ansi_z: Option<Vec<u8>> = if raw.psz != 0 {
        let mut bytes = guest::ansi(raw.psz as *const u8, MAX_ANSI_PATH_BYTES)?;
        bytes.push(0);
        Some(bytes)
    } else {
        None
    };

    let is_url = match input_ansi_z.as_ref() {
        Some(z) => PathIsURLA(z.as_ptr()) != FALSE,
        None => false,
    };

    let (eff_ansi_z, mutation) = if is_url {
        (input_ansi_z, PendingMutation::None)
    } else {
        if !guest::writable(pfi, 8) {
            return Err(err::ERROR_NOACCESS);
        }
        let mut cwd_buf = [0u8; MAX_PATH_BYTES];
        let cwd_len = GetCurrentDirectoryA(MAX_PATH_BYTES as u32, cwd_buf.as_mut_ptr());
        if cwd_len == 0 || (cwd_len as usize) >= MAX_PATH_BYTES {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut combined_buf = [0u8; MAX_PATH_BYTES];
        let file_ptr = input_ansi_z.as_ref().map_or(null(), |z| z.as_ptr());
        let res = PathCombineA(combined_buf.as_mut_ptr(), cwd_buf.as_ptr(), file_ptr);
        if res.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let nul_pos = combined_buf
            .iter()
            .position(|&b| b == 0)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let combined_z = combined_buf[..=nul_pos].to_vec();
        (
            Some(combined_z.clone()),
            PendingMutation::AnsiCombinedPath { combined_z },
        )
    };

    // `browseui!SHCreateFromDesktop` (`0x7661c..0x7662f`): resolve non-empty ANSI path
    // via `SHELL32!#189` (`ILCreateFromPathA`). Copy bytes out and free temp PIDL immediately.
    let effective_pidl = match eff_ansi_z.as_ref() {
        Some(z) if z.len() > 1 => {
            let tmp_pidl = ILCreateFromPathA(z.as_ptr());
            if tmp_pidl.is_null() {
                None
            } else {
                let parsed = read_guest_pidl(tmp_pidl as usize);
                ILFree(tmp_pidl);
                Some(parsed?)
            }
        }
        _ => None,
    };

    Ok(StagedRequest {
        effective_u_flags: raw.u_flags,
        n_show: raw.n_show,
        effective_pidl,
        effective_psz_w: None,
        mutation,
    })
}

// ---------------------------------------------------------------------------
// Exported ordinal-only entry point (`shdocvw.#115`)
// ---------------------------------------------------------------------------

/// `shdocvw.#115` (`CreateFromDesktop`, private ordinal-only export).
///
/// Normalizes a `NEWFOLDERINFO` request (matching WS03 x64 `shdocvw.dll` RVA
/// `0x12f7c0`), discovers a live guest-local desktop consumer (`browseui.dll`
/// RVA `0x759e0`), serializes the verified `0x44`-byte `HNFBLOCK` into shared
/// memory (`browseui.dll` RVA `0x75b40`), and posts `WM_USER + 11` (`0x040B`).
/// Never spawns a browser window or proxy desktop; rejects unsupported forms.
#[allow(non_snake_case)]
pub(super) unsafe extern "win64" fn CreateFromDesktop(pfi: *mut u8) -> BOOL {
    let raw = match read_newfolderinfo(pfi) {
        Ok(r) => r,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };

    // Both allocation spies and the proxy desktop can re-enter the guest.
    // A reused address is not permission to overwrite the replacement NFI.
    let Ok(request) = crate::misc::combase::interface::InputWatch::capture(
        pfi as usize, NEWFOLDERINFO_SIZE,
    ) else {
        set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };
    let original_path = crate::misc::comctl32_v6::allocation_identity(raw.psz);
    let staged = match stage_request(pfi, &raw) {
        Ok(s) => s,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };

    let mut root_watch = None;
    let output_len = match &staged.mutation {
        PendingMutation::RootedPidl { old_pidl_root, .. } => {
            if *old_pidl_root != 0 {
                let Some(len) = crate::misc::combase::malloc::extent(*old_pidl_root as *mut _) else {
                    set_last_error(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                };
                let Ok(watch) = crate::misc::combase::interface::InputWatch::capture(*old_pidl_root, len) else {
                    set_last_error(err::ERROR_NOACCESS);
                    return FALSE;
                };
                root_watch = Some(watch);
            }
            NEWFOLDERINFO_SIZE
        }
        PendingMutation::AnsiCombinedPath { .. } => 8,
        PendingMutation::None => 0,
    };
    let output = if output_len == 0 {
        None
    } else {
        let Some(span) = crate::heap::OutputSpan::capture(pfi as usize, output_len,
            |addr, len| guest::writable(addr as *mut u8, len)) else {
            set_last_error(err::ERROR_NOACCESS);
            return FALSE;
        };
        Some(span)
    };
    let current_pid = GetCurrentProcessId();
    let Some(hwnd_desktop) = find_rooted_desktop(staged.effective_pidl.as_deref(), current_pid)
    else {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    };

    let Some(desktop) = crate::user32::window::get(hwnd_desktop as usize) else {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    };
    let dw_hotkey = read_startup_hotkey();
    let hnf_bytes = match serialize_hnfblock(
        staged.effective_u_flags,
        staged.n_show,
        dw_hotkey,
        staged.effective_pidl.as_deref(),
        staged.effective_psz_w.as_deref(),
    ) {
        Ok(b) => b,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };

    // Pre-allocate rooted PIDL before posting so we never post and fail OOM on commit.
    let staged_new_pidl: Option<*mut u8> = match &staged.mutation {
        PendingMutation::RootedPidl { rooted_bytes, .. } => {
            match alloc_cotask_pidl(rooted_bytes) {
                Ok(p) => Some(p),
                Err(code) => {
                    set_last_error(code);
                    return FALSE;
                }
            }
        }
        _ => None,
    };

    // Re-validate live target desktop identity immediately before allocating & posting.
    if !is_live_local_window(hwnd_desktop, current_pid)
        || !crate::user32::window::get(hwnd_desktop as usize).is_some_and(|w| std::sync::Arc::ptr_eq(&w, &desktop))
        || !request.live() || read_newfolderinfo(pfi).as_ref() != Ok(&raw)
        || root_watch.as_ref().is_some_and(|watch| !watch.live())
        || output.as_ref().is_some_and(|span| !span.publish(None, || {}))
    {
        if let Some(p) = staged_new_pidl {
            ILFree(p);
        }
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }

    let hnf = SHAllocShared(
        hnf_bytes.as_ptr().cast(),
        hnf_bytes.len() as u32,
        current_pid,
    );
    if hnf.is_null() {
        if let Some(p) = staged_new_pidl {
            ILFree(p);
        }
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }

    let _ = AllowSetForegroundWindow(current_pid);

    if PostMessageW(hwnd_desktop, CWM_COMMANDLINE, 0, hnf as LPARAM) == FALSE {
        let _ = SHFreeShared(hnf, current_pid);
        if let Some(p) = staged_new_pidl {
            ILFree(p);
        }
        return FALSE;
    }

    // Commit only after the desktop owns the shared command block.
    match staged.mutation {
        PendingMutation::None => {}
        PendingMutation::RootedPidl {
            new_u_flags,
            old_pidl_root,
            ..
        } => {
            let new_pidl = staged_new_pidl.unwrap();
            let write_ok = output.unwrap().publish(None, || {
                pfi.add(8).cast::<usize>().write_unaligned(new_pidl as usize);
                pfi.add(0x10).cast::<u32>().write_unaligned(new_u_flags);
                pfi.add(0x38).write_bytes(0, 24);
            });
            if write_ok {
                if root_watch.is_some_and(|watch| watch.live()) {
                    ILFree(old_pidl_root as *mut u8);
                }
            } else {
                ILFree(new_pidl);
            }
        }
        PendingMutation::AnsiCombinedPath { combined_z } => {
            let mut new_path: LPSTR = null_mut();
            if Str_SetPtrA(&mut new_path, combined_z.as_ptr()) != FALSE {
                if output.unwrap().publish(None, || pfi.cast::<LPSTR>().write_unaligned(new_path)) {
                    if let Some(identity) = original_path {
                        crate::misc::comctl32_v6::free_original(raw.psz, &identity);
                    }
                } else {
                    crate::misc::comctl32_v6::Free(new_path.cast());
                }
            }
        }
    }

    TRUE
}

// ---------------------------------------------------------------------------
// Native unit tests (kept strictly at bottom of file for build.rs export scan)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::shcore::{SHDeleteValueW, SHSetValueW};
    use crate::misc::shlwapi::{SHLockShared, SHUnlockShared};
    use crate::teb::last_error;
    use crate::user32::class::{self, UnregisterClassW, WNDCLASS};
    use crate::user32::defproc::DefWindowProcW;
    use crate::user32::message::{DispatchMessageW, PeekMessageW, TranslateMessage, PM_REMOVE};
    use crate::user32::window::{CreateWindowExW, DestroyWindow, SetShellWindow};
    use crate::user32::{register_typed_host_wndproc, LRESULT, MSG};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex};

    const PAGE_STRIDE: usize = 0x4000;
    const WS_POPUP: u32 = 0x8000_0000;
    const REG_DWORD: u32 = 4;

    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct CapturedHnf {
        hwnd: usize,
        wparam: usize,
        hnf_handle: usize,
        raw_bytes: Vec<u8>,
    }

    static CAPTURED: LazyLock<Mutex<Vec<CapturedHnf>>> = LazyLock::new(|| Mutex::new(Vec::new()));
    static COMPARE_CALLS: AtomicU32 = AtomicU32::new(0);
    static LAST_COMPARE_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static LAST_COMPARE_PID: AtomicU32 = AtomicU32::new(0);
    static LAST_COMPARE_BYTES: LazyLock<Mutex<Vec<u8>>> = LazyLock::new(|| Mutex::new(Vec::new()));
    static PROXY_ACCEPT_HWND: AtomicUsize = AtomicUsize::new(0);
    static PROXY_SELF_DESTROY: AtomicBool = AtomicBool::new(false);

    fn reset_obs() {
        CAPTURED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        COMPARE_CALLS.store(0, Ordering::SeqCst);
        LAST_COMPARE_HANDLE.store(0, Ordering::SeqCst);
        LAST_COMPARE_PID.store(0, Ordering::SeqCst);
        LAST_COMPARE_BYTES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        PROXY_ACCEPT_HWND.store(0, Ordering::SeqCst);
        PROXY_SELF_DESTROY.store(false, Ordering::SeqCst);
    }

    unsafe extern "win64" fn consumer_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == CWM_COMMANDLINE {
            let pid = GetCurrentProcessId();
            let hnf = lparam as HANDLE;
            let mut raw_bytes = Vec::new();
            let ptr = SHLockShared(hnf, pid) as *const u8;
            if !ptr.is_null() {
                let cb = std::ptr::read_unaligned(ptr as *const u32) as usize;
                if (HNFBLOCK_HEADER_SIZE..=MAX_HNFBLOCK_BYTES).contains(&cb) {
                    raw_bytes = std::slice::from_raw_parts(ptr, cb).to_vec();
                }
                let _ = SHUnlockShared(ptr as LPVOID);
            }
            let _ = SHFreeShared(hnf, pid);
            CAPTURED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(CapturedHnf {
                    hwnd: hwnd as usize,
                    wparam,
                    hnf_handle: hnf as usize,
                    raw_bytes,
                });
            return 1;
        }
        if msg == CWM_COMPAREROOT {
            COMPARE_CALLS.fetch_add(1, Ordering::SeqCst);
            let pid = wparam as u32;
            let h_pidl = lparam as HANDLE;
            LAST_COMPARE_PID.store(pid, Ordering::SeqCst);
            LAST_COMPARE_HANDLE.store(h_pidl as usize, Ordering::SeqCst);
            let ptr = SHLockShared(h_pidl, pid) as *const u8;
            if !ptr.is_null() {
                if let Ok(bytes) = read_guest_pidl(ptr as usize) {
                    *LAST_COMPARE_BYTES.lock().unwrap_or_else(|e| e.into_inner()) = bytes;
                }
                let _ = SHUnlockShared(ptr as LPVOID);
            }
            if PROXY_SELF_DESTROY.load(Ordering::SeqCst) {
                let _ = DestroyWindow(hwnd);
                return 1;
            }
            return if PROXY_ACCEPT_HWND.load(Ordering::SeqCst) == hwnd as usize {
                1
            } else {
                0
            };
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe fn create_consumer_window(class_name: &str) -> (HWND, Vec<u16>) {
        let cls_w = to_wide_z(class_name);
        let wc = WNDCLASS {
            style: 0,
            wndproc: register_typed_host_wndproc(consumer_wnd_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls_w.as_ptr() as usize,
        };
        let _ = class::RegisterClassW(&wc);
        let title_w = to_wide_z("Folder438Consumer");
        let hwnd = CreateWindowExW(
            0,
            cls_w.as_ptr(),
            title_w.as_ptr(),
            WS_POPUP,
            0,
            0,
            64,
            64,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls_w)
    }

    unsafe fn drain_messages() {
        let mut msg = MSG::default();
        for _ in 0..64 {
            if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == FALSE {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }

    fn make_sample_pidl(tag: u8) -> Vec<u8> {
        vec![
            0x06, 0x00, 0x31, tag, 0x41, 0x00, // item 1 (cb=6)
            0x00, 0x00, // terminator
        ]
    }

    fn write_nfi(
        buf: &mut [u8],
        psz: usize,
        pidl: usize,
        u_flags: u32,
        n_show: i32,
        pidl_root: usize,
        clsid: [u8; 16],
    ) {
        buf[..NEWFOLDERINFO_SIZE].fill(0);
        buf[0x00..0x08].copy_from_slice(&psz.to_le_bytes());
        buf[0x08..0x10].copy_from_slice(&pidl.to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&u_flags.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&(n_show as u32).to_le_bytes());
        buf[0x38..0x40].copy_from_slice(&pidl_root.to_le_bytes());
        buf[0x40..0x50].copy_from_slice(&clsid);
    }

    fn rd_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn rd_usize(buf: &[u8], off: usize) -> usize {
        usize::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    struct DesktopProcessGuard {
        prev: Option<u32>,
    }

    impl DesktopProcessGuard {
        unsafe fn set(val: u32) -> Self {
            let key_w = to_wide_z(EXPLORER_KEY);
            let val_w = to_wide_z(DESKTOP_PROCESS_VALUE);
            let mut old_val: u32 = 0;
            let mut cb: u32 = 4;
            let prev = if SHGetValueW(
                HKEY_CURRENT_USER,
                key_w.as_ptr(),
                val_w.as_ptr(),
                null_mut(),
                (&mut old_val as *mut u32).cast(),
                &mut cb,
            ) == err::ERROR_SUCCESS
                && cb == 4
            {
                Some(old_val)
            } else {
                None
            };
            let _ = SHSetValueW(
                HKEY_CURRENT_USER,
                key_w.as_ptr(),
                val_w.as_ptr(),
                REG_DWORD,
                (&val as *const u32).cast(),
                4,
            );
            Self { prev }
        }
    }

    impl Drop for DesktopProcessGuard {
        fn drop(&mut self) {
            unsafe {
                let key_w = to_wide_z(EXPLORER_KEY);
                let val_w = to_wide_z(DESKTOP_PROCESS_VALUE);
                if let Some(old_val) = self.prev {
                    let _ = SHSetValueW(
                        HKEY_CURRENT_USER,
                        key_w.as_ptr(),
                        val_w.as_ptr(),
                        REG_DWORD,
                        (&old_val as *const u32).cast(),
                        4,
                    );
                } else {
                    let _ = SHDeleteValueW(HKEY_CURRENT_USER, key_w.as_ptr(), val_w.as_ptr());
                }
            }
        }
    }

    #[test]
    fn rejects_null_guard_pages_malformed_and_unsupported_forms() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_obs();
        unsafe {
            // 1. NULL pfi -> ERROR_INVALID_PARAMETER.
            set_last_error(0);
            assert_eq!(CreateFromDesktop(null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // 2. No registered desktop -> ERROR_NOT_SUPPORTED, no spawning, no pfi mutation.
            let sample_pidl = make_sample_pidl(0x11);
            let mut nfi = [0u8; NEWFOLDERINFO_SIZE];
            write_nfi(
                &mut nfi,
                0,
                sample_pidl.as_ptr() as usize,
                0x0000_0009,
                5,
                0,
                [0u8; 16],
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            // Register a live shell desktop window to test rejection paths that must fail
            // even when a desktop consumer is present.
            let (shell_hwnd, cls_w) = create_consumer_window("Folder438ShellReject");
            assert_eq!(SetShellWindow(shell_hwnd), TRUE);

            // 3. COF_SEPARATEPROCESS & COF_INPROC rejected with ERROR_NOT_SUPPORTED.
            write_nfi(
                &mut nfi,
                0,
                sample_pidl.as_ptr() as usize,
                COF_SEPARATEPROCESS,
                1,
                0,
                [0u8; 16],
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            write_nfi(
                &mut nfi,
                0,
                sample_pidl.as_ptr() as usize,
                COF_INPROC,
                1,
                0,
                [0u8; 16],
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            // 4. COF_PARSEPATHW with neither pidl nor psz rejected cleanly.
            write_nfi(&mut nfi, 0, 0, COF_PARSEPATHW, 1, 0, [0u8; 16]);
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // 5. Malformed PIDL (cb == 1) rejected with ERROR_INVALID_DATA.
            let bad_pidl = [0x01u8, 0x00, 0x00, 0x00];
            write_nfi(
                &mut nfi,
                0,
                bad_pidl.as_ptr() as usize,
                0x01,
                1,
                0,
                [0u8; 16],
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);

            // 6. Guard-page boundary tests for pfi and pidl + read-only pfi mutation rejection.
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let mut old_prot: u32 = 0;
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );

            // Truncated pfi straddling guard page (page_end - 0x4f) -> ERROR_NOACCESS.
            let bad_pfi = region.add(PAGE_STRIDE - (NEWFOLDERINFO_SIZE - 1));
            assert_eq!(CreateFromDesktop(bad_pfi), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // Truncated PIDL straddling guard page -> ERROR_NOACCESS.
            let bad_pidl_ptr = region.add(PAGE_STRIDE - 4);
            std::ptr::copy_nonoverlapping([0x08u8, 0x00, 0x31, 0x42].as_ptr(), bad_pidl_ptr, 4);
            write_nfi(
                &mut nfi,
                0,
                bad_pidl_ptr as usize,
                0x01,
                1,
                0,
                [0u8; 16],
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // Read-only pfi requiring rooted write-back -> ERROR_NOACCESS.
            let ro_pfi = region;
            let mut ro_buf = [0u8; NEWFOLDERINFO_SIZE];
            write_nfi(
                &mut ro_buf,
                0,
                0,
                COF_NEWROOT,
                1,
                sample_pidl.as_ptr() as usize,
                [0u8; 16],
            );
            std::ptr::copy_nonoverlapping(ro_buf.as_ptr(), ro_pfi, NEWFOLDERINFO_SIZE);
            assert_eq!(
                VirtualProtect(ro_pfi.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(CreateFromDesktop(ro_pfi), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);
            drain_messages();
            assert!(CAPTURED.lock().unwrap().is_empty());
            assert_eq!(DestroyWindow(shell_hwnd), TRUE);
            let _ = UnregisterClassW(cls_w.as_ptr(), null_mut());
        }
    }

    #[test]
    fn posts_exact_0x44_hnfblock_from_unaligned_nfi_to_shell_window() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_obs();
        unsafe {
            let (shell_hwnd, cls_w) = create_consumer_window("Folder438ShellExact");
            assert_eq!(SetShellWindow(shell_hwnd), TRUE);

            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let mut old_prot: u32 = 0;
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );

            // Place a full 0x50 NEWFOLDERINFO at odd alignment and right at guard boundary.
            let pidl = make_sample_pidl(0x55);
            let path_w = to_wide_z(r"C:\Folder438\Sub");
            let flags = 0x0000_0009 | COF_HASHMONITOR | COF_PARSEPATHW;
            let n_show = 3i32;

            let unaligned_pfi = region.add(1);
            let mut staged = [0u8; NEWFOLDERINFO_SIZE];
            write_nfi(
                &mut staged,
                path_w.as_ptr() as usize,
                pidl.as_ptr() as usize,
                flags,
                n_show,
                0,
                [0u8; 16],
            );
            std::ptr::copy_nonoverlapping(staged.as_ptr(), unaligned_pfi, NEWFOLDERINFO_SIZE);

            assert_eq!(CreateFromDesktop(unaligned_pfi), TRUE);
            drain_messages();

            let caps = CAPTURED.lock().unwrap();
            assert_eq!(caps.len(), 1);
            let cap = &caps[0];
            assert_eq!(cap.hwnd, shell_hwnd as usize);
            assert_eq!(cap.wparam, 0);

            let expected_hotkey = read_startup_hotkey();
            let expected_psz_bytes = path_w.len() * 2;
            let expected_total = HNFBLOCK_HEADER_SIZE + pidl.len() + 8 + expected_psz_bytes;
            assert_eq!(cap.raw_bytes.len(), expected_total);
            assert_eq!(rd_u32(&cap.raw_bytes, 0x00) as usize, expected_total);
            assert_eq!(rd_u32(&cap.raw_bytes, 0x04), flags);
            assert_eq!(rd_u32(&cap.raw_bytes, 0x08), n_show as u32);
            assert_eq!(rd_u32(&cap.raw_bytes, 0x0c), 0);
            assert_eq!(rd_u32(&cap.raw_bytes, 0x10), expected_hotkey);
            assert_eq!(&cap.raw_bytes[0x14..0x34], &[0u8; 0x20]);

            let off_pidl = rd_u32(&cap.raw_bytes, 0x34) as usize;
            let off_sel = rd_u32(&cap.raw_bytes, 0x38) as usize;
            let off_root = rd_u32(&cap.raw_bytes, 0x3c) as usize;
            let off_psz = rd_u32(&cap.raw_bytes, 0x40) as usize;
            assert_eq!(off_pidl, HNFBLOCK_HEADER_SIZE);
            assert_eq!(off_sel, 0);
            assert_eq!(off_root, HNFBLOCK_HEADER_SIZE + pidl.len());
            assert_eq!(off_psz, HNFBLOCK_HEADER_SIZE + pidl.len() + 8);

            assert_eq!(&cap.raw_bytes[off_pidl..off_pidl + pidl.len()], &pidl[..]);
            assert_eq!(&cap.raw_bytes[off_root..off_root + 8], &[0u8; 8]);
            let mut expected_w_bytes = Vec::with_capacity(expected_psz_bytes);
            for &u in &path_w {
                expected_w_bytes.extend_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                &cap.raw_bytes[off_psz..off_psz + expected_psz_bytes],
                &expected_w_bytes[..]
            );

            // Consumer already freed the HNFBLOCK; re-locking must fail.
            assert!(SHLockShared(cap.hnf_handle as HANDLE, GetCurrentProcessId()).is_null());
            drop(caps);

            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(DestroyWindow(shell_hwnd), TRUE);
            let _ = UnregisterClassW(cls_w.as_ptr(), null_mut());
        }
    }

    #[test]
    fn rooted_pidl_rewrite_and_ansi_url_normalization() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_obs();
        unsafe {
            let (shell_hwnd, cls_w) = create_consumer_window("Folder438ShellRoot");
            assert_eq!(SetShellWindow(shell_hwnd), TRUE);

            // 1. Rooted PIDL with COF_NEWROOT | COF_ROOTCLASS + custom CLSID.
            let root_bytes = make_sample_pidl(0x77);
            let root_alloc = alloc_cotask_pidl(&root_bytes).unwrap();
            let custom_clsid: [u8; 16] = [
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
                0xff, 0x01,
            ];
            let mut nfi = [0u8; NEWFOLDERINFO_SIZE];
            write_nfi(
                &mut nfi,
                0,
                0,
                COF_NEWROOT | COF_ROOTCLASS | 0x0000_0008,
                1,
                root_alloc as usize,
                custom_clsid,
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), TRUE);
            drain_messages();

            let new_pidl = rd_usize(&nfi, 0x08) as *mut u8;
            assert!(!new_pidl.is_null());
            assert_eq!(rd_u32(&nfi, 0x10), 0x0000_0008);
            assert_eq!(rd_usize(&nfi, 0x38), 0);
            assert_eq!(&nfi[0x40..0x50], &[0u8; 16]);

            let parsed_rooted = read_guest_pidl(new_pidl as usize).unwrap();
            let expected_rooted = build_rooted_pidl(Some(custom_clsid), &root_bytes).unwrap();
            assert_eq!(parsed_rooted, expected_rooted);
            ILFree(new_pidl);

            {
                let caps = CAPTURED.lock().unwrap();
                assert_eq!(caps.len(), 1);
                let off_pidl = rd_u32(&caps[0].raw_bytes, 0x34) as usize;
                assert_eq!(rd_u32(&caps[0].raw_bytes, 0x04), 0x0000_0008);
                assert_eq!(
                    &caps[0].raw_bytes[off_pidl..off_pidl + expected_rooted.len()],
                    &expected_rooted[..]
                );
            }
            reset_obs();

            // 2. Rooted PIDL with COF_NEWROOT only -> uses CLSID_ShellDesktop.
            let root_alloc2 = alloc_cotask_pidl(&root_bytes).unwrap();
            write_nfi(
                &mut nfi,
                0,
                0,
                COF_NEWROOT,
                1,
                root_alloc2 as usize,
                custom_clsid,
            );
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), TRUE);
            drain_messages();
            let new_pidl2 = rd_usize(&nfi, 0x08) as *mut u8;
            assert!(!new_pidl2.is_null());
            let parsed_rooted2 = read_guest_pidl(new_pidl2 as usize).unwrap();
            assert_eq!(
                parsed_rooted2,
                build_rooted_pidl(None, &root_bytes).unwrap()
            );
            ILFree(new_pidl2);
            reset_obs();

            // 3. URL ANSI path preserved untouched (`PathIsURLA == TRUE`).
            let url = b"http://example.invalid/test\0";
            write_nfi(&mut nfi, url.as_ptr() as usize, 0, 0, 1, 0, [0u8; 16]);
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), TRUE);
            drain_messages();
            assert_eq!(rd_usize(&nfi, 0x00), url.as_ptr() as usize);
            reset_obs();

            // 4. Relative ANSI path combined with CWD and written via Str_SetPtrA.
            let rel = b"sub_folder438\0";
            write_nfi(&mut nfi, rel.as_ptr() as usize, 0, 0, 1, 0, [0u8; 16]);
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), TRUE);
            drain_messages();
            let updated_ptr = rd_usize(&nfi, 0x00);
            assert_ne!(updated_ptr, 0);
            assert_ne!(updated_ptr, rel.as_ptr() as usize);
            let combined = guest::ansi(updated_ptr as *const u8, MAX_ANSI_PATH_BYTES).unwrap();
            assert!(combined.ends_with(b"sub_folder438"));
            let _ = Str_SetPtrA(nfi.as_mut_ptr() as *mut LPSTR, null());
            assert_eq!(rd_usize(&nfi, 0x00), 0);

            assert_eq!(DestroyWindow(shell_hwnd), TRUE);
            let _ = UnregisterClassW(cls_w.as_ptr(), null_mut());
        }
    }

    #[test]
    fn proxy_desktop_discovery_wm_user_13_and_self_destroy_cleanup() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_obs();
        unsafe {
            let _reg_guard = DesktopProcessGuard::set(1);

            let (shell_hwnd, shell_cls) = create_consumer_window("Folder438ShellBypassed");
            assert_eq!(SetShellWindow(shell_hwnd), TRUE);

            let (proxy_no, proxy_cls) = create_consumer_window(PROXY_DESKTOP_CLASS);
            let (proxy_yes, _) = create_consumer_window(PROXY_DESKTOP_CLASS);
            PROXY_ACCEPT_HWND.store(proxy_yes as usize, Ordering::SeqCst);

            let pidl = make_sample_pidl(0x9a);
            let mut nfi = [0u8; NEWFOLDERINFO_SIZE];
            write_nfi(
                &mut nfi,
                0,
                pidl.as_ptr() as usize,
                0x0000_0001,
                1,
                0,
                [0u8; 16],
            );

            // DesktopProcess=1 bypasses GetShellWindow() and queries Proxy Desktop via WM_USER+13.
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), TRUE);
            drain_messages();

            assert!(COMPARE_CALLS.load(Ordering::SeqCst) >= 1);
            assert_eq!(*LAST_COMPARE_BYTES.lock().unwrap(), pidl);
            // Temporary WM_USER+13 shared PIDL handle must already be freed.
            let tmp_h = LAST_COMPARE_HANDLE.load(Ordering::SeqCst) as HANDLE;
            let tmp_pid = LAST_COMPARE_PID.load(Ordering::SeqCst);
            assert!(!tmp_h.is_null());
            assert!(SHLockShared(tmp_h, tmp_pid).is_null());

            {
                let caps = CAPTURED.lock().unwrap();
                assert_eq!(caps.len(), 1);
                assert_eq!(caps[0].hwnd, proxy_yes as usize);
            }

            // Self-destroying Proxy Desktop during WM_USER+13 must fail cleanly with no leak.
            reset_obs();
            let _ = DestroyWindow(proxy_no);
            PROXY_SELF_DESTROY.store(true, Ordering::SeqCst);
            assert_eq!(CreateFromDesktop(nfi.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            drain_messages();
            assert!(CAPTURED.lock().unwrap().is_empty());
            assert_eq!(IsWindow(proxy_yes), FALSE);

            assert_eq!(DestroyWindow(shell_hwnd), TRUE);
            let _ = UnregisterClassW(proxy_cls.as_ptr(), null_mut());
            let _ = UnregisterClassW(shell_cls.as_ptr(), null_mut());
        }
    }
}
