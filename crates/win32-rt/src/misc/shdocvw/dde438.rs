//! Historical `shdocvw.dll` ordinal-only (`-noname`) DDE post-notify exports:
//! - `#116` `DDECreatePostNotify`
//! - `#117` `DDEHandleViewFolderNotify`
//!
//! # Static WS03 SP2 x64 PE/PDB verification
//! Verified via read-only static disassembly (`llvm-objdump -d --x86-asm-syntax=intel`)
//! and CodeView `S_PUB32` PDB matching against Windows Server 2003 SP2 x64:
//! - `shdocvw.dll` (`KB3065822` `SP2QFE/shdocvw.dll`, `shdocvw.pdb`):
//!   - `#116` `DDECreatePostNotify` (RVA `0x2fd10`, cold `0x72374`): resolves
//!     `shell32.dll` (`DllGetVersion >= 5`, else `shdoc401.dll`) ordinal `#82`
//!     (`0x52`) and tail-jumps to `shell32!DDECreatePostNotify(pdpn)`.
//!   - `#117` `DDEHandleViewFolderNotify` (RVA `0x10ea80`): resolves
//!     `shell32.dll` ordinal `#202` (`0xca`) and calls
//!     `shell32!DDEHandleViewFolderNotify(psb, hwnd, pdpn)`.
//! - `shell32.dll` (`KB2483185` `SP2GDR/shell32.dll`, `shell32.pdb`):
//!   - `#82` `DDECreatePostNotify` (RVA `0x928b0`, cold `0x156935`):
//!     copies `pdpn + 0x18` (`0x208` WCHARs via `StrCpyNW`), parses via
//!     `GetDDECommands(buf, c_sDDECommands, FALSE)`, checks that the first
//!     command is `ViewFolder`, `ExploreFolder`, or `ShellFile`, and returns a
//!     `LocalAlloc(LPTR, 0x434)` verbatim copy of the packed `0x434`-byte
//!     `DDEPOSTNOTIFY` structure.
//!   - `#202` `DDEHandleViewFolderNotify` (RVA `0x2a9590`):
//!     parses `pdpn + 0x18` via `GetDDECommands(wszCmd, c_sDDECommands, FALSE)`.
//!     Dispatches `ViewFolder` (`fExplore = 0`) and `ExploreFolder` (`fExplore = 1`)
//!     to `DoDDE_ViewFolder(psb, hwnd, wszCmd, pParams, fExplore, *(DWORD*)(pdpn + 0x428), *(HMONITOR*)(pdpn + 0x42c))`,
//!     and `ShellFile` to `DDE_ShellFile` (rejected here: no command-file spawning).
//!   - `c_sDDECommands` (RVA `0x71640`, 14 commands): `CreateGroup`, `ShowGroup`,
//!     `AddItem`, `ExitProgman`, `DeleteGroup`, `DeleteItem`, `ReplaceItem`,
//!     `Reload`, `ViewFolder`, `ExploreFolder`, `FindFolder`, `OpenFindFile`,
//!     `ConfirmCabinetID`, `ShellFile`.
//!   - `GetDDECommands` (RVA `0xaacf0`, chunks `0xabdea`, `0x156417`) and
//!     `GetOneParameter` (RVA `0xac030`, cases `0xabf61`, `0xabfc4`, `0xac009`,
//!     `0xac0bb`).
//!   - `DoDDE_ViewFolder` (RVA `0xabae0`, chunks `0x84f2c`, `0x156520`):
//!     requires exact 3-parameter arity (`[r12] == 3`), parses `param2` as
//!     `nShowCmd`, resolves PIDL from `param1` with fallback to `param0`
//!     (`_GetPIDLFromDDEArgs`, RVA `0x2a81f0`), qualifies non-URL paths via
//!     `PathQualifyDef`, checks `SHRestricted(REST_SEPARATEPROCESS)` /
//!     `SHGetSetSettings(SSF_SEPPROCESS)` when `hwnd` shares PID with
//!     `GetShellWindow()`, and for `ViewFolder` checks `SFGAO_FOLDER`
//!     (`0x20000000`, setting `COF_CREATENEWWINDOW = 0x1` when absent).
//! - `browseui.dll` (`KB3065822` `SP2QFE/browseui.dll`, `browseui.pdb`):
//!   - `SHOpenFolderWindow` (RVA `0x24850`, cold `0x52c62`, slot-11 call `0x52cda`):
//!     reads `CABINETSTATE` (`fNewWindowMode = 0x20`, toggled by `VK_CONTROL`),
//!     for `ExploreFolder` queries `IOleCommandTarget::QueryStatus(&CGID_Explorer, 1, &OLECMD{0x23, 0}, NULL)`
//!     (`OLECMDF_LATCHED = 0x4` forces in-place reuse), and when reusing live
//!     `psb` invokes `IShellBrowser::BrowseObject` (vtable offset `0x58` = slot 11)
//!     with `0x0011` (`SBSP_SAMEBROWSER | SBSP_OPENMODE`) for `ViewFolder` or
//!     `0x0021` (`SBSP_SAMEBROWSER | SBSP_EXPLOREMODE`) for `ExploreFolder`,
//!     balanced by `AddRef`/`Release` (`SHDestroyIETHREADPARAM`, RVA `0x407d0`).
//!
//! # Packed `DDEPOSTNOTIFY` layout (`0x434` = 1076 bytes)
//! - `+0x000..+0x018`: `NMHDR` (`hwndFrom: 8`, `idFrom: 8`, `code: 4`, pad `4`)
//! - `+0x018..+0x428`: `wszCommand[520]` (`0x208` UTF-16LE code units = `0x410` bytes)
//! - `+0x428..+0x42c`: `dwHotKey: u32` (4 bytes)
//! - `+0x42c..+0x434`: `hMonitor: u64` (8 bytes, 4-byte aligned / unaligned)
//!
//! # Guest-local scope & hardening
//! - Operates strictly on validated guest memory (`guest::read`), guest VFS
//!   paths, guest registry/settings, guest windows, and live guest COM objects.
//! - Rejects unsupported forms cleanly: `ShellFile` execution, `:handle:pid`
//!   shared memory (never calls `SHFreeShared`), `:ptr` raw PIDL pointers (never
//!   dereferences or frees raw integer pointers), URL inputs, wrong arity,
//!   non-folder `ViewFolder`, `NULL` `psb`, `fNewWindowMode` / `SeparateProcess`
//!   spawn paths, and failed `BrowseObject` fallback spawning.
//! - Holds zero locks across COM or Win32 callbacks and revalidates `IShellBrowser`
//!   vtable slots before every individual callout.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};

use crate::com::{com_call_add_ref, com_call_release, com_call_slot_raw, guid, Guid};
use crate::kernel32::guest::{fail, read as guest_read};
use crate::kernel32::memory::LocalAlloc;
use crate::misc::combase::interface::{method, query, MethodWatch};
use crate::misc::{shell32, shlwapi};
use crate::teb::set_last_error;
use crate::types::{err, BOOL, DWORD, E_FAIL, FALSE, HRESULT, HWND, TRUE};
use crate::user32::input::GetAsyncKeyState;
use crate::user32::window::{GetShellWindow, GetWindowThreadProcessId, IsWindow};

// ---------------------------------------------------------------------------
// Constants verified against WS03 SP2 x64 shdocvw / shell32 / browseui
// ---------------------------------------------------------------------------

const DDEPOSTNOTIFY_SIZE: usize = 0x434;
const DDEPOSTNOTIFY_CMD_OFFSET: usize = 0x18;
const DDEPOSTNOTIFY_CMD_CCH: usize = 0x208; // 520 WCHARs = 0x410 bytes
const DDEPOSTNOTIFY_HOTKEY_OFFSET: usize = 0x428;
const DDEPOSTNOTIFY_HMONITOR_OFFSET: usize = 0x42c;

const MAX_PATH_CCH: usize = 0x104; // 260 WCHARs
const MAX_DDE_COMMANDS: usize = 32;
const MAX_DDE_PARAMS: usize = 64;

const LMEM_ZEROINIT: u32 = 0x0040; // LPTR = LMEM_FIXED | LMEM_ZEROINIT
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;

const SFGAO_FOLDER: u32 = 0x2000_0000;
const REST_SEPARATEPROCESS: DWORD = 0x0080_0000;
const SSF_SEPPROCESS: DWORD = 0x0008_0000;

const CABINETSTATE_BUF_SIZE: usize = 64;
const CABINETSTATE_NEW_WINDOW_MODE: u32 = 0x0000_0020;
const VK_CONTROL: i32 = 0x11;

const SBSP_SAMEBROWSER: u32 = 0x0001;
const SBSP_OPENMODE: u32 = 0x0010;
const SBSP_EXPLOREMODE: u32 = 0x0020;
const SBSP_VIEW_FOLDER: u32 = SBSP_SAMEBROWSER | SBSP_OPENMODE; // 0x0011
const SBSP_EXPLORE_FOLDER: u32 = SBSP_SAMEBROWSER | SBSP_EXPLOREMODE; // 0x0021

const ISHELLBROWSER_SLOT_QI: usize = 0;
const ISHELLBROWSER_SLOT_ADDREF: usize = 1;
const ISHELLBROWSER_SLOT_RELEASE: usize = 2;
const ISHELLBROWSER_SLOT_BROWSE_OBJECT: usize = 11; // vtable offset +0x58

const IOLECOMMANDTARGET_SLOT_QUERY_STATUS: usize = 3;

const IID_IOLE_COMMAND_TARGET: Guid = guid("b722bccb-4e68-101b-a2bc-00aa00404770");
/// `CGID_Explorer` (`browseui.dll` RVA `0x49820`).
const CGID_EXPLORER: Guid = guid("000214d0-0000-0000-c000-000000000046");
const SBCMDID_EXPLORE_LATCH: u32 = 0x23;
const OLECMDF_LATCHED: u32 = 0x04;

#[repr(C)]
struct OleCmd {
    cmd_id: u32,
    cmdf: u32,
}

// ---------------------------------------------------------------------------
// Shell DDE command table & parser (`shell32!c_sDDECommands` @ 0x71640,
// `GetDDECommands` @ 0xaacf0, `GetOneParameter` @ 0xac030)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DdeCommandKind {
    CreateGroup,
    ShowGroup,
    AddItem,
    ExitProgman,
    DeleteGroup,
    DeleteItem,
    ReplaceItem,
    Reload,
    ViewFolder,
    ExploreFolder,
    FindFolder,
    OpenFindFile,
    ConfirmCabinetID,
    ShellFile,
}

const DDE_COMMANDS: &[(&str, DdeCommandKind)] = &[
    ("CreateGroup", DdeCommandKind::CreateGroup),
    ("ShowGroup", DdeCommandKind::ShowGroup),
    ("AddItem", DdeCommandKind::AddItem),
    ("ExitProgman", DdeCommandKind::ExitProgman),
    ("DeleteGroup", DdeCommandKind::DeleteGroup),
    ("DeleteItem", DdeCommandKind::DeleteItem),
    ("ReplaceItem", DdeCommandKind::ReplaceItem),
    ("Reload", DdeCommandKind::Reload),
    ("ViewFolder", DdeCommandKind::ViewFolder),
    ("ExploreFolder", DdeCommandKind::ExploreFolder),
    ("FindFolder", DdeCommandKind::FindFolder),
    ("OpenFindFile", DdeCommandKind::OpenFindFile),
    ("ConfirmCabinetID", DdeCommandKind::ConfirmCabinetID),
    ("ShellFile", DdeCommandKind::ShellFile),
];

#[derive(Debug)]
struct ParsedDdeCommand {
    kind: DdeCommandKind,
    params: Vec<Vec<u16>>,
}

fn is_dde_alpha(unit: u16) -> bool {
    char::from_u32(unit as u32).is_some_and(char::is_alphabetic)
}

fn lookup_dde_command(name: &[u16]) -> Option<DdeCommandKind> {
    if name.is_empty() {
        return None;
    }
    for &(cmd_name, kind) in DDE_COMMANDS {
        if cmd_name.len() != name.len() {
            continue;
        }
        if cmd_name
            .bytes()
            .zip(name.iter().copied())
            .all(|(expected, actual)| {
                actual <= 0x7f && (actual as u8).eq_ignore_ascii_case(&expected)
            })
        {
            return Some(kind);
        }
    }
    None
}

fn skip_ws(units: &[u16], mut pos: usize) -> usize {
    while pos < units.len() && units[pos] <= 0x20 {
        pos += 1;
    }
    pos
}

/// Faithful translation of `shell32!GetOneParameter` (`0xac030`, `fLFN = FALSE`).
fn parse_one_parameter(units: &[u16], mut pos: usize) -> Option<(Vec<u16>, usize)> {
    let ch = *units.get(pos)?;
    match ch {
        // Quoted parameter (`0xabf61`): no escape sequences; ends at next `'"'`.
        0x22 => {
            pos += 1;
            let start = pos;
            while pos < units.len() && units[pos] != 0x22 {
                pos += 1;
            }
            if pos >= units.len() {
                return None;
            }
            let param = units[start..pos].to_vec();
            pos += 1; // consume closing '"'
            pos = skip_ws(units, pos);
            if units.get(pos) == Some(&0x2c) {
                pos += 1; // consume ','
            }
            Some((param, pos))
        }
        // Empty parameter before ',' (`0xabfc4`).
        0x2c => Some((Vec::new(), pos + 1)),
        // Empty trailing parameter before ')' (`0xac0bb`).
        0x29 => Some((Vec::new(), pos)),
        // Disallowed structural delimiters inside parameter (`0xac009`).
        0x28 | 0x5b | 0x5d => None,
        // Unquoted parameter (`0xac05d`): stops at ',' or ')', trims trailing <= 0x20.
        _ => {
            let start = pos;
            let mut last_non_ws = pos;
            while pos < units.len() {
                match units[pos] {
                    0x2c => {
                        let param = units[start..=last_non_ws].to_vec();
                        return Some((param, pos + 1));
                    }
                    0x29 => {
                        let param = units[start..=last_non_ws].to_vec();
                        return Some((param, pos));
                    }
                    0x28 | 0x5b | 0x5d => return None,
                    c => {
                        if c > 0x20 {
                            last_non_ws = pos;
                        }
                        pos += 1;
                    }
                }
            }
            // Hit end of string without closing ')' / ']'.
            None
        }
    }
}

/// Faithful translation of `shell32!GetDDECommands` (`0xaacf0`, `fLFN = FALSE`).
fn parse_dde_commands(units: &[u16]) -> Option<Vec<ParsedDdeCommand>> {
    if units.is_empty() {
        return None;
    }
    let mut commands = Vec::new();
    let mut pos = 0;

    while pos < units.len() {
        pos = skip_ws(units, pos);
        if pos >= units.len() {
            break;
        }
        if units[pos] != 0x5b {
            // Must begin with '['
            return None;
        }
        if commands.len() >= MAX_DDE_COMMANDS {
            return None;
        }
        pos += 1;
        pos = skip_ws(units, pos);

        let name_start = pos;
        while pos < units.len() && is_dde_alpha(units[pos]) {
            pos += 1;
        }
        let kind = lookup_dde_command(&units[name_start..pos])?;

        pos = skip_ws(units, pos);
        let mut params = Vec::new();
        if units.get(pos) == Some(&0x28) {
            // '(' parameter list
            pos += 1;
            pos = skip_ws(units, pos);
            if units.get(pos) == Some(&0x29) {
                pos += 1;
                pos = skip_ws(units, pos);
            } else {
                loop {
                    if pos >= units.len() || params.len() >= MAX_DDE_PARAMS {
                        return None;
                    }
                    let (param, next_pos) = parse_one_parameter(units, pos)?;
                    params.push(param);
                    pos = skip_ws(units, next_pos);
                    if units.get(pos) == Some(&0x29) {
                        pos += 1;
                        pos = skip_ws(units, pos);
                        break;
                    }
                }
            }
        }

        if units.get(pos) != Some(&0x5d) {
            // Must close with ']'
            return None;
        }
        pos += 1;
        commands.push(ParsedDdeCommand { kind, params });
    }

    if commands.is_empty() {
        None
    } else {
        Some(commands)
    }
}

/// Extract NUL-terminated `wszCommand[520]` from a staged `0x434`-byte `DDEPOSTNOTIFY`.
/// Rejects buffers that lack a NUL terminator within the 520-WCHAR field.
fn extract_wsz_command(raw: &[u8; DDEPOSTNOTIFY_SIZE]) -> Option<Vec<u16>> {
    let cmd_bytes = &raw[DDEPOSTNOTIFY_CMD_OFFSET..DDEPOSTNOTIFY_HOTKEY_OFFSET];
    let mut out = Vec::new();
    for pair in cmd_bytes.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            return Some(out);
        }
        if out.len() >= DDEPOSTNOTIFY_CMD_CCH - 1 {
            return None;
        }
        out.push(unit);
    }
    None
}

// ---------------------------------------------------------------------------
// RAII guards & helper queries (never hold locks across callbacks)
// ---------------------------------------------------------------------------

struct OwnedPidl(*mut u8);

impl OwnedPidl {
    fn as_ptr(&self) -> *const u8 {
        self.0
    }
}

impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { shell32::ILFree(self.0) };
            self.0 = null_mut();
        }
    }
}

struct PsbRefGuard(*mut c_void, MethodWatch<4>);

impl Drop for PsbRefGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if self.1.target(ISHELLBROWSER_SLOT_RELEASE).is_ok() {
                    com_call_release(self.0);
                }
            }
            self.0 = null_mut();
        }
    }
}

fn hresult_to_win32(hr: HRESULT) -> u32 {
    let bits = hr as u32;
    if (bits & 0xFFFF_0000) == 0x8007_0000 {
        bits & 0xFFFF
    } else if hr == E_FAIL {
        err::ERROR_FILE_NOT_FOUND
    } else {
        err::ERROR_INVALID_PARAMETER
    }
}

fn is_colon_zero(units: &[u16]) -> bool {
    units.len() == 2 && units[0] == b':' as u16 && units[1] == b'0' as u16
}

/// Resolve a simple filesystem path (no `:handle:pid`, no `:ptr`, no URLs) into
/// an existing guest VFS PIDL and `SFGAO_FOLDER` attribute.
unsafe fn resolve_simple_path_pidl(units: &[u16]) -> Result<(OwnedPidl, u32), u32> {
    if units.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if units.len() >= MAX_PATH_CCH {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let mut buf = [0u16; MAX_PATH_CCH];
    buf[..units.len()].copy_from_slice(units);
    buf[units.len()] = 0;

    // Reject URL schemes (`http://`, `file://`, `shell:`, etc.) as unsupported forms.
    if shlwapi::PathIsURLW(buf.as_ptr()) != FALSE {
        return Err(err::ERROR_NOT_SUPPORTED);
    }

    // Matches `shell32!DoDDE_ViewFolder` (`0x156578`) / `_GetPIDLFromDDEArgs` (`0x2a82f0`).
    shell32::PathQualify(buf.as_mut_ptr());

    let mut pidl: *mut u8 = null_mut();
    let mut sfgao: u32 = SFGAO_FOLDER;
    let hr = shell32::SHParseDisplayName(
        buf.as_ptr(),
        null_mut(),
        &mut pidl,
        SFGAO_FOLDER,
        &mut sfgao,
    );
    if hr < 0 || pidl.is_null() {
        if !pidl.is_null() {
            shell32::ILFree(pidl);
        }
        return Err(hresult_to_win32(hr));
    }
    Ok((OwnedPidl(pidl), sfgao))
}

/// Resolve `(param0, param1)` following `DoDDE_ViewFolder` (`0xabb89`, `0x156548`,
/// `0x1565be`): try `param1` first (unless `":0"` or empty), fall back to `param0`,
/// and strictly reject any shared-memory (`:handle:pid`), raw-pointer (`:nonzero`),
/// or URL form without ever calling `SHFreeShared` or `ILFree` on guest integers.
unsafe fn resolve_dde_view_folder_path(
    param0: &[u16],
    param1: &[u16],
) -> Result<(OwnedPidl, u32), u32> {
    if param1.first() == Some(&(b':' as u16)) {
        if !is_colon_zero(param1) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    } else if !param1.is_empty() {
        match resolve_simple_path_pidl(param1) {
            Ok(resolved) => return Ok(resolved),
            Err(err::ERROR_NOT_SUPPORTED) => return Err(err::ERROR_NOT_SUPPORTED),
            Err(_) => {}
        }
    }

    if param0.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if param0.first() == Some(&(b':' as u16)) {
        return if is_colon_zero(param0) {
            Err(err::ERROR_INVALID_PARAMETER)
        } else {
            Err(err::ERROR_NOT_SUPPORTED)
        };
    }
    resolve_simple_path_pidl(param0)
}

/// Check `shell32!DoDDE_ViewFolder` (`0x15660d..0x15667a`): when `hwnd` belongs
/// to the same process as `GetShellWindow()`, separate-process policy or
/// `SSF_SEPPROCESS` requires spawning `explorer.exe` via `ShellExecuteExW`.
unsafe fn requires_separate_process(hwnd: HWND) -> bool {
    let shell_hwnd = GetShellWindow();
    if shell_hwnd.is_null() {
        return false;
    }
    let mut shell_pid: u32 = 0;
    let mut hwnd_pid: u32 = 0;
    let _ = GetWindowThreadProcessId(shell_hwnd, &mut shell_pid);
    let _ = GetWindowThreadProcessId(hwnd, &mut hwnd_pid);
    if shell_pid == 0 || hwnd_pid != shell_pid {
        return false;
    }
    if shell32::SHRestricted(REST_SEPARATEPROCESS) != 0 {
        return true;
    }
    let mut ss = [0u32; 8];
    shell32::SHGetSetSettings(ss.as_mut_ptr().cast(), SSF_SEPPROCESS, FALSE);
    (ss[7] & 1) != 0
}

/// Read `CABINETSTATE.fNewWindowMode` (`0x20`) toggled by `VK_CONTROL`
/// (`browseui!SHOpenFolderWindow` `0x2488e..0x248b8`, `0x52c9c`).
unsafe fn is_new_window_mode() -> bool {
    let mut cab = [0u8; CABINETSTATE_BUF_SIZE];
    let _ = shell32::ReadCabinetState(cab.as_mut_ptr(), cab.len() as i32);
    let flags = u32::from_le_bytes([cab[4], cab[5], cab[6], cab[7]]);
    let mut new_window = (flags & CABINETSTATE_NEW_WINDOW_MODE) != 0;
    if (GetAsyncKeyState(VK_CONTROL) as u16 & 0x8000) != 0 {
        new_window = !new_window;
    }
    new_window
}

/// Query `IUnknown_QueryStatus(psb, &CGID_Explorer, 1, &OLECMD{0x23, 0}, NULL)`
/// (`browseui!SHOpenFolderWindow` `0x248d0..0x248f4`, `0x52cba`).
unsafe fn query_explorer_latch(psb: *mut c_void) -> bool {
    let Ok(cmd_target) = query(psb, &IID_IOLE_COMMAND_TARGET) else {
        return false;
    };
    if method(cmd_target.as_ptr(), IOLECOMMANDTARGET_SLOT_QUERY_STATUS).is_err() {
        return false;
    }
    let mut cmd = OleCmd {
        cmd_id: SBCMDID_EXPLORE_LATCH,
        cmdf: 0,
    };
    let hr = com_call_slot_raw(
        cmd_target.as_ptr(),
        IOLECOMMANDTARGET_SLOT_QUERY_STATUS,
        &[
            &CGID_EXPLORER as *const Guid as u64,
            1,
            &mut cmd as *mut OleCmd as u64,
            0,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    hr >= 0 && (cmd.cmdf & OLECMDF_LATCHED) != 0
}

// ---------------------------------------------------------------------------
// Public module exports for `shdocvw.dll` private ordinals #116 and #117
// ---------------------------------------------------------------------------

/// `shdocvw.dll` `#116` (`-noname` `DDECreatePostNotify`), verified against
/// WS03 SP2 x64 `shdocvw` RVA `0x2fd10` -> `shell32` `#82` RVA `0x928b0`.
#[allow(non_snake_case)]
pub(super) unsafe extern "win64" fn DDECreatePostNotify(pdpn: *const c_void) -> *mut c_void {
    if pdpn.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let raw = match guest_read::<DDEPOSTNOTIFY_SIZE>(pdpn.cast()) {
        Ok(bytes) => bytes,
        Err(code) => {
            set_last_error(code);
            return null_mut();
        }
    };
    let Some(cmd_units) = extract_wsz_command(&raw) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let Some(commands) = parse_dde_commands(&cmd_units) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    match commands[0].kind {
        DdeCommandKind::ViewFolder | DdeCommandKind::ExploreFolder | DdeCommandKind::ShellFile => {}
        _ => {
            set_last_error(err::ERROR_NOT_SUPPORTED);
            return null_mut();
        }
    }

    let copy = LocalAlloc(LMEM_ZEROINIT, DDEPOSTNOTIFY_SIZE);
    if copy.is_null() {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    copy_nonoverlapping(raw.as_ptr(), copy.cast::<u8>(), DDEPOSTNOTIFY_SIZE);
    copy
}

/// `shdocvw.dll` `#117` (`-noname` `DDEHandleViewFolderNotify`), verified against
/// WS03 SP2 x64 `shdocvw` RVA `0x10ea80` -> `shell32` `#202` RVA `0x2a9590` ->
/// `DoDDE_ViewFolder` `0xabae0` -> `browseui!SHOpenFolderWindow` `0x52cda`.
#[allow(non_snake_case)]
pub(super) unsafe extern "win64" fn DDEHandleViewFolderNotify(
    psb: *mut c_void,
    hwnd: HWND,
    pdpn: *const c_void,
) -> BOOL {
    if pdpn.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let raw = match guest_read::<DDEPOSTNOTIFY_SIZE>(pdpn.cast()) {
        Ok(bytes) => bytes,
        Err(code) => return fail(code),
    };
    let Some(cmd_units) = extract_wsz_command(&raw) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    // Unaligned fields verified at +0x428 (dwHotKey) and +0x42c (hMonitor).
    let _dw_hot_key = u32::from_le_bytes([
        raw[DDEPOSTNOTIFY_HOTKEY_OFFSET],
        raw[DDEPOSTNOTIFY_HOTKEY_OFFSET + 1],
        raw[DDEPOSTNOTIFY_HOTKEY_OFFSET + 2],
        raw[DDEPOSTNOTIFY_HOTKEY_OFFSET + 3],
    ]);
    let _h_monitor = u64::from_le_bytes([
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 1],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 2],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 3],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 4],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 5],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 6],
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET + 7],
    ]);

    if !hwnd.is_null() && IsWindow(hwnd) == FALSE {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }

    let Some(commands) = parse_dde_commands(&cmd_units) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };

    let explore = match commands[0].kind {
        DdeCommandKind::ViewFolder => false,
        DdeCommandKind::ExploreFolder => true,
        // `ShellFile` requires `ShellExecCommandFile` spawning; other DDE commands
        // are ignored by `DDEHandleViewFolderNotify` (`0x2a961f`).
        _ => return fail(err::ERROR_NOT_SUPPORTED),
    };

    if commands[0].params.len() != 3 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let (pidl, sfgao) =
        match resolve_dde_view_folder_path(&commands[0].params[0], &commands[0].params[1]) {
            Ok(res) => res,
            Err(code) => return fail(code),
        };

    if !hwnd.is_null() && requires_separate_process(hwnd) {
        return fail(err::ERROR_NOT_SUPPORTED);
    }

    // `DoDDE_ViewFolder` (`0x84f2c`): non-folder `ViewFolder` sets
    // `COF_CREATENEWWINDOW` (`0x1`), forcing new-window creation.
    let create_new_window = !explore && (sfgao & SFGAO_FOLDER) == 0;

    // Without a live `IShellBrowser`, `SHOpenFolderWindow` spawns a new browser
    // thread (`0x2497c`), which is explicitly unsupported here.
    if psb.is_null() {
        return fail(err::ERROR_NOT_SUPPORTED);
    }

    let Ok(browser) = MethodWatch::capture(psb, [
        ISHELLBROWSER_SLOT_QI,
        ISHELLBROWSER_SLOT_ADDREF,
        ISHELLBROWSER_SLOT_RELEASE,
        ISHELLBROWSER_SLOT_BROWSE_OBJECT,
    ]) else {
        return fail(err::ERROR_NOACCESS);
    };
    let owner = crate::user32::window::get(hwnd as usize);

    if com_call_add_ref(psb) == 0 {
        return fail(err::ERROR_NOACCESS);
    }
    let held = PsbRefGuard(psb, browser);
    if held.1.target(ISHELLBROWSER_SLOT_QI).is_err() {
        return fail(err::ERROR_NOACCESS);
    }

    let new_window_mode = is_new_window_mode();
    let force_reuse = explore && query_explorer_latch(psb);
    if !force_reuse && (create_new_window || new_window_mode) {
        return fail(err::ERROR_NOT_SUPPORTED);
    }

    // Revalidate slot 11 immediately before callout (callback could mutate state).
    if !hwnd.is_null() && !owner.is_some_and(|original| {
        crate::user32::window::get(hwnd as usize).is_some_and(|current| std::sync::Arc::ptr_eq(&original, &current))
    }) {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if held.1.target(ISHELLBROWSER_SLOT_BROWSE_OBJECT).is_err() {
        return fail(err::ERROR_NOACCESS);
    }

    let browse_flags = if explore {
        SBSP_EXPLORE_FOLDER
    } else {
        SBSP_VIEW_FOLDER
    };
    let hr = com_call_slot_raw(
        psb,
        ISHELLBROWSER_SLOT_BROWSE_OBJECT,
        &[pidl.as_ptr() as u64, browse_flags as u64],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if hr < 0 {
        return fail(err::ERROR_NOT_SUPPORTED);
    }

    TRUE
}

// ---------------------------------------------------------------------------
// Native unit tests (kept at bottom so win32-rt/build.rs scanner sees exports)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    };
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, IID_IUnknown};
    use crate::kernel32::memory::{
        LocalFree, LocalSize, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::kernel32::process::{GetCurrentProcessId, GetLastError};
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{E_NOINTERFACE, HANDLE, S_OK};
    use crate::user32::class::{self, WNDCLASS};
    use crate::user32::defproc::DefWindowProcW;
    use crate::user32::window::{CreateWindowExW, DestroyWindow, SetShellWindow};
    use crate::user32::{register_typed_host_wndproc, LPARAM, LRESULT, WPARAM};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS_LOCAL: u32 = 0x000F_003F;
    const REG_BINARY: u32 = 3;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_STRIDE: usize = 0x4000;

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);
    static MOCK_SB_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    static MOCK_OCT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    static BAD_SB_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

    struct TempGuestTree {
        win_root: String,
        win_dir: String,
        win_file: String,
        _mount: crate::path::tests::TempMount,
    }

    impl TempGuestTree {
        fn new(tag: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
            let pid = unsafe { GetCurrentProcessId() };
            let win_root = format!("C:\\Users\\Public\\pf_dde438_{tag}_{pid}_{seq}");
            let win_dir = format!("{win_root}\\Folder");
            let win_file = format!("{win_root}\\leaf.txt");
            let mount = crate::path::tests::temp_mount(&win_root);
            std::fs::create_dir(mount.root.join("Folder")).expect("create temp dir");
            std::fs::write(mount.root.join("leaf.txt"), b"dde438").expect("create temp file");
            Self {
                win_root,
                win_dir,
                win_file,
                _mount: mount,
            }
        }
    }

    struct CabinetStateGuard {
        had_value: bool,
        old_bytes: Vec<u8>,
    }

    impl CabinetStateGuard {
        unsafe fn set_new_window_mode(enabled: bool) -> Self {
            let sub_w = to_wide_z("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CabinetState");
            let val_w = to_wide_z("Settings");
            let mut hkey: HANDLE = null_mut();
            let mut had_value = false;
            let mut old_bytes = Vec::new();
            if RegOpenKeyExW(HKCU, sub_w.as_ptr(), 0, KEY_ALL_ACCESS_LOCAL, &mut hkey) == 0 {
                let mut ty: u32 = 0;
                let mut cb: u32 = 64;
                let mut buf = vec![0u8; 64];
                if RegQueryValueExW(
                    hkey,
                    val_w.as_ptr(),
                    null_mut(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut cb,
                ) == 0
                {
                    had_value = true;
                    buf.truncate(cb as usize);
                    old_bytes = buf;
                }
                let _ = RegCloseKey(hkey);
            }

            let mut state = [0u8; 12];
            state[0] = 12;
            state[2] = 2;
            let flags: u32 = if enabled { 0x010a | CABINETSTATE_NEW_WINDOW_MODE } else { 0x010a };
            state[4..8].copy_from_slice(&flags.to_le_bytes());
            state[8] = 96;

            let mut create_key: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS_LOCAL,
                    null_mut(),
                    &mut create_key,
                    &mut disp,
                ),
                0
            );
            assert_eq!(
                RegSetValueExW(
                    create_key,
                    val_w.as_ptr(),
                    0,
                    REG_BINARY,
                    state.as_ptr(),
                    state.len() as u32,
                ),
                0
            );
            let _ = RegCloseKey(create_key);
            Self {
                had_value,
                old_bytes,
            }
        }
    }

    impl Drop for CabinetStateGuard {
        fn drop(&mut self) {
            unsafe {
                let sub_w = to_wide_z("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CabinetState");
                let val_w = to_wide_z("Settings");
                let mut hkey: HANDLE = null_mut();
                if RegOpenKeyExW(HKCU, sub_w.as_ptr(), 0, KEY_ALL_ACCESS_LOCAL, &mut hkey) == 0 {
                    if self.had_value {
                        let _ = RegSetValueExW(
                            hkey,
                            val_w.as_ptr(),
                            0,
                            REG_BINARY,
                            self.old_bytes.as_ptr(),
                            self.old_bytes.len() as u32,
                        );
                    } else {
                        let _ = RegDeleteValueW(hkey, val_w.as_ptr());
                    }
                    let _ = RegCloseKey(hkey);
                }
            }
        }
    }

    struct SepProcessGuard {
        old_sep: u32,
    }

    impl SepProcessGuard {
        unsafe fn enable() -> Self {
            let mut ss = [0u32; 8];
            shell32::SHGetSetSettings(ss.as_mut_ptr().cast(), SSF_SEPPROCESS, FALSE);
            let old_sep = ss[7] & 1;
            ss[7] |= 1;
            shell32::SHGetSetSettings(ss.as_mut_ptr().cast(), SSF_SEPPROCESS, TRUE);
            Self { old_sep }
        }
    }

    impl Drop for SepProcessGuard {
        fn drop(&mut self) {
            unsafe {
                let mut ss = [0u32; 8];
                ss[7] = self.old_sep;
                shell32::SHGetSetSettings(ss.as_mut_ptr().cast(), SSF_SEPPROCESS, TRUE);
            }
        }
    }

    fn build_post_notify(cmd: &str, hotkey: u32, hmonitor: u64, tail_fill: u8) -> [u8; DDEPOSTNOTIFY_SIZE] {
        let mut raw = [0u8; DDEPOSTNOTIFY_SIZE];
        raw[0..8].copy_from_slice(&0x0000_0000_0001_2340u64.to_le_bytes()); // hwndFrom
        raw[8..16].copy_from_slice(&0x0000_0000_0000_0042u64.to_le_bytes()); // idFrom
        raw[16..20].copy_from_slice(&0xffff_fddau32.to_le_bytes()); // code (SEN_DDEEXECUTE)
        raw[20..24].copy_from_slice(&0x1122_3344u32.to_le_bytes()); // pad sentinel
        let units = to_wide_z(cmd);
        assert!(units.len() <= DDEPOSTNOTIFY_CMD_CCH);
        for (i, u) in units.iter().copied().enumerate() {
            let off = DDEPOSTNOTIFY_CMD_OFFSET + i * 2;
            raw[off..off + 2].copy_from_slice(&u.to_le_bytes());
        }
        let after_nul = DDEPOSTNOTIFY_CMD_OFFSET + units.len() * 2;
        for b in &mut raw[after_nul..DDEPOSTNOTIFY_HOTKEY_OFFSET] {
            *b = tail_fill;
        }
        raw[DDEPOSTNOTIFY_HOTKEY_OFFSET..DDEPOSTNOTIFY_HMONITOR_OFFSET]
            .copy_from_slice(&hotkey.to_le_bytes());
        raw[DDEPOSTNOTIFY_HMONITOR_OFFSET..DDEPOSTNOTIFY_SIZE]
            .copy_from_slice(&hmonitor.to_le_bytes());
        raw
    }

    struct MockBrowserInner {
        browse_calls: AtomicU32,
        last_flags: AtomicU32,
        last_pidl_size: AtomicU32,
        last_path: Mutex<String>,
        browse_hr: AtomicI32,
        oct_ptr: AtomicUsize,
    }

    struct MockOctInner {
        latch: AtomicBool,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_oct_qi(
        this: *mut ComObj<MockOctInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown, IID_IOLE_COMMAND_TARGET])
    }

    unsafe extern "win64" fn mock_oct_query_status(
        this: *mut ComObj<MockOctInner>,
        pguid_cmd_group: *const Guid,
        c_cmds: u32,
        prg_cmds: *mut OleCmd,
        _p_cmd_text: *mut c_void,
    ) -> HRESULT {
        if pguid_cmd_group.is_null() || c_cmds != 1 || prg_cmds.is_null() {
            return E_FAIL;
        }
        let group = pguid_cmd_group.read_unaligned();
        if group != CGID_EXPLORER {
            return E_FAIL;
        }
        (*this).inner.calls.fetch_add(1, Ordering::SeqCst);
        let mut cmd = prg_cmds.read_unaligned();
        if cmd.cmd_id == SBCMDID_EXPLORE_LATCH && (*this).inner.latch.load(Ordering::SeqCst) {
            cmd.cmdf = OLECMDF_LATCHED;
        } else {
            cmd.cmdf = 0;
        }
        prg_cmds.write_unaligned(cmd);
        S_OK
    }

    unsafe extern "win64" fn mock_oct_exec(_this: *mut ComObj<MockOctInner>) -> HRESULT {
        E_FAIL
    }

    unsafe extern "win64" fn mock_sb_qi(
        this: *mut ComObj<MockBrowserInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !riid.is_null() && riid.read_unaligned() == IID_IOLE_COMMAND_TARGET {
            let oct = (*this).inner.oct_ptr.load(Ordering::SeqCst) as *mut c_void;
            if !oct.is_null() {
                if ppv.is_null() {
                    return crate::types::E_POINTER;
                }
                com_call_add_ref(oct);
                ppv.write_unaligned(oct);
                return S_OK;
            }
            if !ppv.is_null() {
                ppv.write_unaligned(null_mut());
            }
            return E_NOINTERFACE;
        }
        qi_helper(this, riid, ppv, &[IID_IUnknown])
    }

    unsafe extern "win64" fn mock_sb_unused(_this: *mut ComObj<MockBrowserInner>) -> HRESULT {
        E_FAIL
    }

    unsafe extern "win64" fn mock_sb_browse_object(
        this: *mut ComObj<MockBrowserInner>,
        pidl: *const u8,
        w_flags: u32,
    ) -> HRESULT {
        (*this).inner.browse_calls.fetch_add(1, Ordering::SeqCst);
        (*this).inner.last_flags.store(w_flags, Ordering::SeqCst);
        let sz = if pidl.is_null() {
            0
        } else {
            shell32::ILGetSize(pidl)
        };
        (*this).inner.last_pidl_size.store(sz, Ordering::SeqCst);
        let mut path_buf = [0u16; MAX_PATH_CCH];
        let resolved = if !pidl.is_null()
            && shell32::SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) != FALSE
        {
            from_wide(path_buf.as_ptr())
        } else {
            String::new()
        };
        *(*this).inner.last_path.lock().unwrap() = resolved;
        (*this).inner.browse_hr.load(Ordering::SeqCst)
    }

    unsafe fn make_mock_browser(with_oct: bool, latch: bool) -> (*mut ComObj<MockBrowserInner>, *mut ComObj<MockOctInner>) {
        let oct = if with_oct {
            let oct_vtbl = register_vtable_once(&MOCK_OCT_VTBL, || {
                [
                    mock_oct_qi as *const () as usize,
                    com_add_ref::<MockOctInner> as *const () as usize,
                    com_release::<MockOctInner> as *const () as usize,
                    mock_oct_query_status as *const () as usize,
                    mock_oct_exec as *const () as usize,
                ]
            });
            ComObj::new(
                oct_vtbl,
                MockOctInner {
                    latch: AtomicBool::new(latch),
                    calls: AtomicU32::new(0),
                },
            )
        } else {
            null_mut()
        };

        let sb_vtbl = register_vtable_once(&MOCK_SB_VTBL, || {
            [
                mock_sb_qi as *const () as usize,
                com_add_ref::<MockBrowserInner> as *const () as usize,
                com_release::<MockBrowserInner> as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_browse_object as *const () as usize,
            ]
        });
        let sb = ComObj::new(
            sb_vtbl,
            MockBrowserInner {
                browse_calls: AtomicU32::new(0),
                last_flags: AtomicU32::new(0),
                last_pidl_size: AtomicU32::new(0),
                last_path: Mutex::new(String::new()),
                browse_hr: AtomicI32::new(S_OK),
                oct_ptr: AtomicUsize::new(oct as usize),
            },
        );
        (sb, oct)
    }

    unsafe extern "win64" fn test_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe fn create_test_window(cls_name: &str) -> HWND {
        let cls_w = to_wide_z(cls_name);
        let wc = WNDCLASS {
            style: 0,
            wndproc: register_typed_host_wndproc(test_wnd_proc),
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
        let title_w = to_wide_z("Dde438Test");
        CreateWindowExW(
            0,
            cls_w.as_ptr(),
            title_w.as_ptr(),
            0x8000_0000, // WS_POPUP
            0,
            0,
            32,
            32,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn export_116_117_are_ordinal_only() {
        let _: unsafe extern "win64" fn(*const c_void) -> *mut c_void = DDECreatePostNotify;
        let _: unsafe extern "win64" fn(*mut c_void, HWND, *const c_void) -> BOOL =
            DDEHandleViewFolderNotify;

        for (ord, ptr, hidden) in [
            (116u16, DDECreatePostNotify as *const (), "DDECreatePostNotify"),
            (
                117u16,
                DDEHandleViewFolderNotify as *const (),
                "DDEHandleViewFolderNotify",
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("shdocvw.dll", ord), Some(ptr));
            assert!(crate::lookup("shdocvw.dll", hidden).is_none());
            assert!(crate::lookup("shdocvw.dll", &format!("#{ord}")).is_none());
        }
    }

    #[test]
    fn dde_create_post_notify_packed_0x434_copy_and_rejections() {
        unsafe {
            // Unaligned (+1) packed 0x434 input preserved verbatim into LocalAlloc(0x434).
            for cmd in [
                r#"[ViewFolder("C:\Users\Public", :0, 1)]"#,
                r#"  [  eXpLoReFoLdEr ( "C:\Users\Public" , :0 , 5 )  ]  "#,
                r#"[ShellFile("C:\Users\Public\cmd.scf")]"#,
                r#"[ViewFolder("C:\Users\Public", :0, 1)][Reload()]"#,
            ] {
                let raw = build_post_notify(cmd, 0x0041_0203, 0x1122_3344_5566_7788, 0xA5);
                let mut unaligned = vec![0x5Au8; DDEPOSTNOTIFY_SIZE + 8];
                unaligned[1..1 + DDEPOSTNOTIFY_SIZE].copy_from_slice(&raw);
                let before = unaligned.clone();

                let copy = DDECreatePostNotify(unaligned.as_ptr().add(1).cast());
                assert!(!copy.is_null(), "expected copy for {cmd}");
                assert_eq!(LocalSize(copy), DDEPOSTNOTIFY_SIZE);
                assert_eq!(
                    std::slice::from_raw_parts(copy.cast::<u8>(), DDEPOSTNOTIFY_SIZE),
                    &raw
                );
                assert_eq!(unaligned, before, "caller buffer must stay unmutated");
                assert!(LocalFree(copy).is_null());
            }

            // Reject non-post-notify DDE commands and malformed syntax.
            for bad_cmd in [
                "",
                "   \t  ",
                r#"[CreateGroup("Startup")]"#,
                r#"[FindFolder("C:\")]"#,
                r#"[ConfirmCabinetID()]"#,
                r#"[UnknownCommand("x")]"#,
                r#"[ViewFolder("unterminated]"#,
                r#"[ViewFolder("C:\a", :0, 1)"#,
                r#"[ViewFolder(C:\a[bad], :0, 1)]"#,
                r#"[ViewFolder("C:\a", :0, 1)][Bogus()]"#,
                r#"ViewFolder("C:\a", :0, 1)"#,
            ] {
                let raw = build_post_notify(bad_cmd, 0, 0, 0);
                assert!(
                    DDECreatePostNotify(raw.as_ptr().cast()).is_null(),
                    "must reject {bad_cmd}"
                );
            }

            // Unterminated 520-WCHAR wszCommand field must be rejected.
            let mut unterminated = [0u8; DDEPOSTNOTIFY_SIZE];
            for i in 0..DDEPOSTNOTIFY_CMD_CCH {
                let off = DDEPOSTNOTIFY_CMD_OFFSET + i * 2;
                unterminated[off..off + 2].copy_from_slice(&(b'A' as u16).to_le_bytes());
            }
            assert!(DDECreatePostNotify(unterminated.as_ptr().cast()).is_null());
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);

            // NULL and guard-page boundary checks.
            assert!(DDECreatePostNotify(null()).is_null());
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);

            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let mut old_prot: u32 = 0;
            assert_eq!(
                VirtualProtect(
                    pages.cast::<u8>().add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let good = build_post_notify(r#"[ViewFolder("C:\a", :0, 1)]"#, 1, 2, 0);
            // Exact fit right before guard page succeeds.
            let exact = pages.cast::<u8>().add(PAGE_STRIDE - DDEPOSTNOTIFY_SIZE);
            copy_nonoverlapping(good.as_ptr(), exact, DDEPOSTNOTIFY_SIZE);
            let copy = DDECreatePostNotify(exact.cast());
            assert!(!copy.is_null());
            assert!(LocalFree(copy).is_null());
            // 1 byte straddling into PAGE_NOACCESS fails cleanly with ERROR_NOACCESS.
            let straddle = pages.cast::<u8>().add(PAGE_STRIDE - DDEPOSTNOTIFY_SIZE + 1);
            copy_nonoverlapping(good.as_ptr(), straddle, DDEPOSTNOTIFY_SIZE - 1);
            assert!(DDECreatePostNotify(straddle.cast()).is_null());
            assert_eq!(GetLastError(), err::ERROR_NOACCESS);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn dde_handle_view_folder_slot11_flags_and_rejections() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tree = TempGuestTree::new("main");
        unsafe {
            let _cab_baseline = CabinetStateGuard::set_new_window_mode(false);
            let (sb, oct) = make_mock_browser(false, false);
            assert!(oct.is_null());
            let sb_ptr = sb.cast::<c_void>();
            let hwnd = create_test_window("PfDde438TestWnd");
            assert!(!hwnd.is_null());

            // 1. ViewFolder with :0 sentinel -> param0 path, slot 11 flag 0x11.
            let cmd_view = format!(r#"[ViewFolder("{}", :0, 1)]"#, tree.win_dir);
            let raw_view = build_post_notify(&cmd_view, 0x55, 0x0000_0001_0002_0003, 0xCC);
            let mut unaligned = vec![0u8; DDEPOSTNOTIFY_SIZE + 3];
            unaligned[1..1 + DDEPOSTNOTIFY_SIZE].copy_from_slice(&raw_view);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, hwnd, unaligned.as_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 1);
            assert_eq!((*sb).inner.last_flags.load(Ordering::SeqCst), SBSP_VIEW_FOLDER);
            assert!((*sb).inner.last_pidl_size.load(Ordering::SeqCst) > 2);
            assert!((*sb)
                .inner
                .last_path
                .lock()
                .unwrap()
                .eq_ignore_ascii_case(&tree.win_dir));
            assert_eq!((*sb).refs.load(Ordering::SeqCst), 1);

            // 2. ExploreFolder -> slot 11 flag 0x21.
            let cmd_explore = format!(r#"[ExploreFolder("{}", :0, 5)]"#, tree.win_dir);
            let raw_explore = build_post_notify(&cmd_explore, 0, 0, 0);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_explore.as_ptr().cast()),
                TRUE
            );
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 2);
            assert_eq!(
                (*sb).inner.last_flags.load(Ordering::SeqCst),
                SBSP_EXPLORE_FOLDER
            );

            // 3. Direct param1 path and param1-missing fallback to param0, plus PathQualify.
            let cmd_p1 = format!(r#"[ViewFolder("", "{}", 1)]"#, tree.win_dir);
            let raw_p1 = build_post_notify(&cmd_p1, 0, 0, 0);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_p1.as_ptr().cast()),
                TRUE
            );
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 3);

            let cmd_fb = format!(
                r#"[ViewFolder("{}\..\Folder", "{}\missing_sub", 1)]"#,
                tree.win_dir, tree.win_root
            );
            let raw_fb = build_post_notify(&cmd_fb, 0, 0, 0);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_fb.as_ptr().cast()),
                TRUE
            );
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 4);
            assert!((*sb)
                .inner
                .last_path
                .lock()
                .unwrap()
                .eq_ignore_ascii_case(&tree.win_dir));

            // 4. Non-folder ViewFolder sets COF_CREATENEWWINDOW -> rejected (no spawn),
            //    while ExploreFolder skips SFGAO_FOLDER check per 0xabcba.
            let cmd_file_view = format!(r#"[ViewFolder("{}", :0, 1)]"#, tree.win_file);
            let raw_file_view = build_post_notify(&cmd_file_view, 0, 0, 0);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_file_view.as_ptr().cast()),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 4);

            let cmd_file_exp = format!(r#"[ExploreFolder("{}", :0, 1)]"#, tree.win_file);
            let raw_file_exp = build_post_notify(&cmd_file_exp, 0, 0, 0);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_file_exp.as_ptr().cast()),
                TRUE
            );
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 5);
            assert_eq!(
                (*sb).inner.last_flags.load(Ordering::SeqCst),
                SBSP_EXPLORE_FOLDER
            );

            // 5. Reject ShellFile, non-view commands, wrong arity, URL, raw :ptr, :h:pid (no shared free).
            let pid = GetCurrentProcessId();
            let payload = *b"SH438";
            let h_shared = shlwapi::SHAllocShared(payload.as_ptr().cast(), payload.len() as u32, pid);
            assert!(!h_shared.is_null());
            let cmd_shared = format!(
                r#"[ViewFolder("{}", {}:{}, 1)]"#,
                tree.win_dir,
                format!(":{}", h_shared as usize),
                pid
            );
            let raw_shared = build_post_notify(&cmd_shared, 0, 0, 0);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_shared.as_ptr().cast()),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
            // Shared handle must remain intact and unfreed.
            let locked = shlwapi::SHLockShared(h_shared, pid);
            assert!(!locked.is_null());
            assert_eq!(
                std::slice::from_raw_parts(locked.cast::<u8>(), payload.len()),
                &payload
            );
            assert_eq!(shlwapi::SHUnlockShared(locked), TRUE);
            assert_eq!(shlwapi::SHFreeShared(h_shared, pid), TRUE);

            for (cmd, expected_err) in [
                (format!(r#"[ShellFile("{}")]"#, tree.win_file), err::ERROR_NOT_SUPPORTED),
                (r#"[CreateGroup("G")]"#.to_string(), err::ERROR_NOT_SUPPORTED),
                (format!(r#"[ViewFolder("{}", :0)]"#, tree.win_dir), err::ERROR_INVALID_PARAMETER),
                (
                    format!(r#"[ViewFolder("{}", :0, 1, extra)]"#, tree.win_dir),
                    err::ERROR_INVALID_PARAMETER,
                ),
                (format!(r#"[ViewFolder("{}", :4096, 1)]"#, tree.win_dir), err::ERROR_NOT_SUPPORTED),
                (r#"[ViewFolder("http://example.com", :0, 1)]"#.to_string(), err::ERROR_NOT_SUPPORTED),
                (
                    format!(r#"[ViewFolder("{}\nope", :0, 1)]"#, tree.win_root),
                    err::ERROR_FILE_NOT_FOUND,
                ),
            ] {
                let raw = build_post_notify(&cmd, 0, 0, 0);
                assert_eq!(
                    DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw.as_ptr().cast()),
                    FALSE,
                    "expected rejection for {cmd}"
                );
                assert_eq!(GetLastError(), expected_err, "unexpected error for {cmd}");
            }
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 5);

            // 6. NULL psb, dead hwnd, bad vtable slot 11, and BrowseObject failure -> FALSE (no spawn).
            assert_eq!(
                DDEHandleViewFolderNotify(null_mut(), null_mut(), raw_view.as_ptr().cast()),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);

            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, 0x0012_3456usize as HWND, raw_view.as_ptr().cast()),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_INVALID_WINDOW_HANDLE);

            let bad_vtbl = register_vtable_once(&BAD_SB_VTBL, || {
                [
                    mock_sb_qi as *const () as usize,
                    com_add_ref::<MockBrowserInner> as *const () as usize,
                    com_release::<MockBrowserInner> as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    mock_sb_unused as *const () as usize,
                    0, // NULL slot 11
                ]
            });
            let mut bad_obj = ComObj {
                vtbl: bad_vtbl,
                refs: AtomicU32::new(1),
                inner: MockBrowserInner {
                    browse_calls: AtomicU32::new(0),
                    last_flags: AtomicU32::new(0),
                    last_pidl_size: AtomicU32::new(0),
                    last_path: Mutex::new(String::new()),
                    browse_hr: AtomicI32::new(S_OK),
                    oct_ptr: AtomicUsize::new(0),
                },
            };
            assert_eq!(
                DDEHandleViewFolderNotify(
                    (&mut bad_obj as *mut ComObj<MockBrowserInner>).cast(),
                    null_mut(),
                    raw_view.as_ptr().cast(),
                ),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOACCESS);

            (*sb).inner.browse_hr.store(E_FAIL, Ordering::SeqCst);
            assert_eq!(
                DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_view.as_ptr().cast()),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
            assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 6);
            assert_eq!((*sb).refs.load(Ordering::SeqCst), 1);
            (*sb).inner.browse_hr.store(S_OK, Ordering::SeqCst);

            // 7. CABINETSTATE.fNewWindowMode rejects ViewFolder and unlatched ExploreFolder,
            //    while IOleCommandTarget::QueryStatus(CGID_Explorer, 0x23) -> OLECMDF_LATCHED allows ExploreFolder.
            {
                let _cab_guard = CabinetStateGuard::set_new_window_mode(true);
                assert_eq!(
                    DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_view.as_ptr().cast()),
                    FALSE
                );
                assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(
                    DDEHandleViewFolderNotify(sb_ptr, null_mut(), raw_explore.as_ptr().cast()),
                    FALSE
                );
                assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);

                let (sb_latched, oct_latched) = make_mock_browser(true, true);
                assert_eq!(
                    DDEHandleViewFolderNotify(
                        sb_latched.cast(),
                        null_mut(),
                        raw_explore.as_ptr().cast(),
                    ),
                    TRUE
                );
                assert_eq!((*oct_latched).inner.calls.load(Ordering::SeqCst), 1);
                assert_eq!((*sb_latched).inner.browse_calls.load(Ordering::SeqCst), 1);
                assert_eq!(
                    (*sb_latched).inner.last_flags.load(Ordering::SeqCst),
                    SBSP_EXPLORE_FOLDER
                );
                com_call_release(sb_latched.cast());
                com_call_release(oct_latched.cast());
            }

            // 8. SeparateProcess with hwnd == GetShellWindow() -> rejected (no explorer.exe spawn).
            {
                let shell_hwnd = create_test_window("PfDde438ShellWnd");
                assert!(!shell_hwnd.is_null());
                let prev_shell = GetShellWindow();
                if prev_shell.is_null() && SetShellWindow(shell_hwnd) != FALSE {
                    let _sep = SepProcessGuard::enable();
                    assert_eq!(
                        DDEHandleViewFolderNotify(sb_ptr, shell_hwnd, raw_view.as_ptr().cast()),
                        FALSE
                    );
                    assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
                    assert_eq!((*sb).inner.browse_calls.load(Ordering::SeqCst), 6);
                }
                let _ = DestroyWindow(shell_hwnd);
                let cls_shell_w = to_wide_z("PfDde438ShellWnd");
                let _ = class::UnregisterClassW(cls_shell_w.as_ptr(), null_mut());
            }

            let _ = DestroyWindow(hwnd);
            let cls_w = to_wide_z("PfDde438TestWnd");
            let _ = class::UnregisterClassW(cls_w.as_ptr(), null_mut());
            com_call_release(sb_ptr);
        }
    }
}
