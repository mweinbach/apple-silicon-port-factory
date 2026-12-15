//! `shell32.dll` `Control_RunDLLAsUserW` implementation.
//!
//! # Retail x64 ABI & protocol evidence
//! Verified via read-only PE export parsing and `llvm-objdump -d` against
//! retail x64 `shell32.dll` (`reference-m4808voo/shell32.dll`, SHA-256
//! `26c3eabfe46d8bec1dcecb5fefd36f1b5143f02746f592127d0330abe34770f`,
//! ImageBase `0x180000000`):
//! - `Control_RunDLLAsUserW` (ord 274, RVA `0x220b90`):
//!   `BOOL WINAPI Control_RunDLLAsUserW(HWND hwnd, HINSTANCE hinst, LPCWSTR pszCmdLine, INT nCmdShow)`
//!   forwards `(rcx, rdx, r8, r9d)` plus `dwFlags = 5` (`0x1 | 0x4`) to
//!   internal `_Control_RunDLLW` (RVA `0x21f7b8`) and returns its `BOOL`
//!   result in `eax` (`0` = failure, `1` = success; compatible with both
//!   `void` and `BOOL` callers under Win64).
//! - Flag bit `0x2` (existing-window IPC activation at RVA `0x220728`) is
//!   unset for `flags = 5`; bit `0x1` runs the applet in-process; bit `0x4`
//!   checks for 32-bit `IMAGE_FILE_MACHINE_I386` WoW64 fallback (rejected in
//!   our AMD64-only scope).
//! - Command-line parser (RVA `0x4097e8` / `0x409664` with `fNumeric = 0`):
//!   1. Token 1 (`.cpl` path): skips leading `' '`, strips optional `"..."`,
//!      splits on `','` or `' '`.
//!   2. Token 2 (applet selector): skips leading `' '`, strips optional
//!      `"..."`, splits on `','`, strips `&` mnemonics (`SHLWAPI!#225`).
//!   3. Remainder after the second comma (if present) is the parameter string.
//! - Exact `CPlApplet` protocol (`0x11c64c`, `0x11c81c`, `0x11ca08`,
//!   `0x21fed8`, `0x21f7b8`, `0x11b418`, `0x11bf1c`):
//!   1. `CPL_INIT (1)`: `CPlApplet(NULL, 1, 0, 0) -> LONG`; `0` aborts
//!      without `CPL_STOP` or `CPL_EXIT`.
//!   2. `CPL_GETCOUNT (2)`: `CPlApplet(NULL, 2, 0, 0) -> LONG`; `<= 0` aborts
//!      with `CPL_EXIT`.
//!   3. Per-applet inquiry (`0..count`): `CPL_INQUIRE (3)` into 1-byte-packed
//!      `CPLINFO` (20 bytes, `lData` at `+0x0C`), then `CPL_NEWINQUIRE (8)`
//!      into 1-byte-packed `NEWCPLINFOW` (476 bytes, `dwSize` zeroed on entry,
//!      `lData` at `+0x0C`; also accepts 252-byte `NEWCPLINFOA` when
//!      `dwSize == 0xFC`, falling back to `CPLINFO` + `LoadStringW` otherwise).
//!   4. Single-applet selection: empty selector -> `0`, `@N` -> index `N`,
//!      or case-insensitive mnemonic-stripped name match (no fallback on
//!      out-of-range index or unknown name).
//!   5. Launch: when parameters were provided, `CPL_STARTWPARMSW (10)` with
//!      `(hwnd, 10, idx, paramsW)`; if `0`, `CPL_STARTWPARMSA (9)` with
//!      `WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS)` ANSI params; if
//!      still `0` (or no parameters), `CPL_DBLCLK (5)` with `(hwnd, 5, idx, lData)`.
//!   6. Teardown: `CPL_STOP (6)` for each inquired applet with `(NULL, 6, idx, lData)`,
//!      then `CPL_EXIT (7)` with `(NULL, 7, 0, 0)`, then `FreeLibrary`.
//!
//! # Guest-local security boundary
//! - Restricts strictly to explicit local fixed guest `C:\*.cpl` AMD64 PE32+
//!   DLLs exporting a direct, non-forwarder, executable `"CPlApplet"` entry.
//! - Rejects empty/Control Panel folder invocations, relative/bare paths,
//!   non-`C:\` or removable/host mounts, UNC/device/ADS/symlink paths,
//!   non-`.cpl` extensions, non-PE32+/non-AMD64/non-DLL files, and malformed
//!   export tables before loading or executing any guest code.
//! - Runs a single selected applet in-process with no elevation, admin check,
//!   cross-window IPC, WoW64/shell fallback, or host execution.
//! - Uses `LoaderOps::load_verified_library` with file pinning, share leases,
//!   and continuous owner/callback/module revalidation across every reentry.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::fs::File;
use std::mem::size_of;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::ptr::null_mut;
use std::sync::Arc;

use super::wine_paths::{checked_host, local_component};
use crate::kernel32::file::{guest_dos_target, reserve_file_share, FileShareLease};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::module::FreeLibrary;
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::kernel32::threadpool::valid_callback;
use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
use crate::path::{absolute, device_name, fixed_mount_root, is_removable, is_unc_path, to_host};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::{err, BOOL, DWORD, FALSE, HINSTANCE, HMODULE, HWND, INT, LPCWSTR, TRUE};
use crate::unwind::is_validated_guest_callback_target;
use crate::user32::misc::LoadStringW;
use crate::user32::window;
use crate::ProcName;

const CPL_APPLET_EXPORT: &str = "CPlApplet";

const CPL_INIT: u32 = 1;
const CPL_GETCOUNT: u32 = 2;
const CPL_INQUIRE: u32 = 3;
const CPL_DBLCLK: u32 = 5;
const CPL_STOP: u32 = 6;
const CPL_EXIT: u32 = 7;
const CPL_NEWINQUIRE: u32 = 8;
const CPL_STARTWPARMSA: u32 = 9;
const CPL_STARTWPARMSW: u32 = 10;
const CPL_SETUP: u32 = 200;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
const WC_NO_BEST_FIT_CHARS: u32 = 0x400;

const MAX_CMDLINE_WCHARS: usize = 32_768;
const MAX_PATH_CHARS: usize = 260;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_PE_EXPORTS: u32 = 65_536;
const MAX_CPL_APPLETS: usize = 64;
const MAX_REENTRY_DEPTH: u32 = 8;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;

/// Win64 1-byte-packed `CPLINFO` (`cpl.h` under `pshpack1.h`, 20 bytes).
/// Verified in retail `shell32.dll` RVA `0x11c86a..0x11c890`, `0x1d6983`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct CplInfo {
    id_icon: i32,
    id_name: i32,
    id_info: i32,
    l_data: isize,
}

/// Win64 1-byte-packed `NEWCPLINFOA` (`cpl.h` under `pshpack1.h`, 252 bytes).
/// Verified in retail `shell32.dll` RVA `0x11c8b7` (`dwSize == 0xFC`).
#[repr(C, packed)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct NewCplInfoA {
    dw_size: u32,
    dw_flags: u32,
    dw_help_context: u32,
    l_data: isize,
    h_icon: usize,
    sz_name: [u8; 32],
    sz_info: [u8; 64],
    sz_help_file: [u8; 128],
}

/// Win64 1-byte-packed `NEWCPLINFOW` (`cpl.h` under `pshpack1.h`, 476 bytes).
/// Verified in retail `shell32.dll` RVA `0x11c850..0x11c96b` (`dwSize == 0x1DC`).
#[repr(C, packed)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct NewCplInfoW {
    dw_size: u32,
    dw_flags: u32,
    dw_help_context: u32,
    l_data: isize,
    h_icon: usize,
    sz_name: [u16; 32],
    sz_info: [u16; 64],
    sz_help_file: [u16; 128],
}

const _: () = {
    assert!(size_of::<CplInfo>() == 0x14);
    assert!(size_of::<NewCplInfoA>() == 0xFC);
    assert!(size_of::<NewCplInfoW>() == 0x1DC);
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedCplCmdLine {
    cpl_path: String,
    applet_spec: String,
    params: Option<String>,
}

#[derive(Clone, Debug)]
struct AppletEntry {
    index: usize,
    name: String,
    l_data: isize,
}

struct InspectedCpl {
    path: String,
    file: File,
    _lease: Arc<FileShareLease>,
    identity: (u64, u64),
    bytes: Vec<u8>,
    cpl_applet_rva: u32,
}

thread_local! {
    static CPL_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ReentryGuard;

impl ReentryGuard {
    fn enter() -> Option<Self> {
        CPL_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_REENTRY_DEPTH {
                return None;
            }
            depth.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        CPL_DEPTH.with(|depth| {
            if let Some(next) = depth.get().checked_sub(1) {
                depth.set(next);
            }
        });
    }
}

struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    unsafe fn enter() -> Self {
        let hr = CoInitializeEx(
            null_mut(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        );
        Self {
            initialized: hr >= 0,
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

trait CplBackend {
    unsafe fn is_valid_owner(&self, hwnd: HWND) -> bool;
    unsafe fn load_verified_cpl(&self, path: &str) -> Result<(usize, u32), u32>;
    fn free_module(&self, hmod: usize);
    fn is_module_live(&self, hmod: usize) -> bool;
    fn get_proc(&self, hmod: usize) -> Option<usize>;
    fn is_valid_proc(&self, hmod: usize, proc: usize, expected_rva: u32) -> bool;
    unsafe fn load_string(&self, hmod: usize, id: u32) -> Option<String>;
    unsafe fn call_cpl_applet(
        &self,
        proc: usize,
        hwnd: HWND,
        msg: u32,
        lparam1: isize,
        lparam2: isize,
    ) -> i32;
}

struct LoadedCplGuard<'a> {
    backend: &'a dyn CplBackend,
    hmod: usize,
}

impl Drop for LoadedCplGuard<'_> {
    fn drop(&mut self) {
        if self.hmod != 0 && self.backend.is_module_live(self.hmod) {
            self.backend.free_module(self.hmod);
        }
    }
}

struct RuntimeBackend {
    owner: Option<Arc<window::Window>>,
}

impl CplBackend for RuntimeBackend {
    unsafe fn is_valid_owner(&self, hwnd: HWND) -> bool {
        hwnd.is_null() || self.owner.as_ref().is_some_and(|before| {
            window::get(hwnd as usize).is_some_and(|now| {
                Arc::ptr_eq(before, &now) && !now.data().destroying
            })
        })
    }

    unsafe fn load_verified_cpl(&self, path: &str) -> Result<(usize, u32), u32> {
        let Some(loader) = crate::try_loader() else {
            return Err(err::ERROR_MOD_NOT_FOUND);
        };
        let image = pin_and_inspect_cpl_file(path)?;
        if cfg!(target_arch = "aarch64") && !crate::has_guest_dispatcher() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let main_exe = loader.get_module_handle(None);
        let hmod = loader.load_verified_library(&image.path, &image.file, image.bytes)?;
        let valid = hmod != 0
            && (hmod & 3) == 0
            && main_exe != Some(hmod)
            && loader.is_module_live(hmod)
            && !loader.is_builtin_module(hmod)
            && loader.mapped_image_identity(hmod) == Some(image.identity);
        if !valid {
            if hmod != 0 && (hmod & 3) == 0 && loader.is_module_live(hmod) {
                let _ = FreeLibrary(hmod as HMODULE);
            }
            return Err(err::ERROR_MOD_NOT_FOUND);
        }
        Ok((hmod, image.cpl_applet_rva))
    }

    fn free_module(&self, hmod: usize) {
        if hmod != 0 && crate::try_loader().is_some() {
            unsafe {
                let _ = FreeLibrary(hmod as HMODULE);
            }
        }
    }

    fn is_module_live(&self, hmod: usize) -> bool {
        hmod != 0
            && (hmod & 3) == 0
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(hmod)
                    && !loader.is_builtin_module(hmod)
                    && loader.get_module_handle(None) != Some(hmod)
            })
    }

    fn get_proc(&self, hmod: usize) -> Option<usize> {
        let loader = crate::try_loader()?;
        if !self.is_module_live(hmod) {
            return None;
        }
        loader.get_proc_address(hmod, ProcName::Name(CPL_APPLET_EXPORT))
    }

    fn is_valid_proc(&self, hmod: usize, proc: usize, expected_rva: u32) -> bool {
        if proc == 0
            || !self.is_module_live(hmod)
            || !valid_callback(proc)
            || hmod.checked_add(expected_rva as usize) != Some(proc)
        {
            return false;
        }
        let Some(loader) = crate::try_loader() else {
            return false;
        };
        if (cfg!(target_arch = "aarch64") && !crate::has_guest_dispatcher())
            || !loader.is_guest_pe_code(proc)
            || !is_validated_guest_callback_target(proc)
        {
            return false;
        }
        loader.module_from_address(proc) == Some(hmod)
    }

    unsafe fn load_string(&self, hmod: usize, id: u32) -> Option<String> {
        if id == 0 || !self.is_module_live(hmod) {
            return None;
        }
        let mut buf = [0u16; MAX_PATH_CHARS];
        let n = LoadStringW(hmod as HINSTANCE, id, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return None;
        }
        let len = (n as usize).min(buf.len() - 1);
        String::from_utf16(&buf[..len]).ok()
    }

    unsafe fn call_cpl_applet(
        &self,
        proc: usize,
        hwnd: HWND,
        msg: u32,
        lparam1: isize,
        lparam2: isize,
    ) -> i32 {
        crate::call_guest8(
            proc,
            hwnd as usize as u64,
            msg as u64,
            lparam1 as u64,
            lparam2 as u64,
            0,
            0,
            0,
            0,
        ) as i32
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Mirror `SHLWAPI.dll!#225` (`SHStripMneumonicW`): collapses `&&` to `&`
/// and strips single `&` accelerator markers.
fn strip_mnemonic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Mirror retail `shell32.dll` token extractor at RVA `0x409664`.
fn extract_token(input: &str, space_or_comma: bool) -> Result<(String, Option<&str>), DWORD> {
    let trimmed = input.trim_start_matches(' ');
    if trimmed.is_empty() {
        return Ok((String::new(), None));
    }
    let (token, after_token) = if let Some(rest) = trimmed.strip_prefix('"') {
        let Some(end_quote) = rest.find('"') else {
            return Err(err::ERROR_INVALID_NAME);
        };
        (&rest[..end_quote], &rest[end_quote + 1..])
    } else {
        let delim = if space_or_comma {
            trimmed.find([',', ' '])
        } else {
            trimmed.find(',')
        };
        return match delim {
            Some(pos) => Ok((trimmed[..pos].to_string(), Some(&trimmed[pos + 1..]))),
            None => Ok((trimmed.to_string(), None)),
        };
    };

    let delim = if space_or_comma {
        after_token.find([',', ' '])
    } else {
        after_token.find(',')
    };
    let next = delim.map(|pos| &after_token[pos + 1..]);
    Ok((token.to_string(), next))
}

/// Parse `Control_RunDLLAsUserW` command line following retail `0x4097e8`
/// (`fIncludeNumericIndex = 0`).
fn parse_cpl_cmdline(cmd: &str) -> Result<ParsedCplCmdLine, DWORD> {
    if cmd.chars().any(|c| (c as u32) < 0x20) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (cpl_path, rest1) = extract_token(cmd, true)?;
    if cpl_path.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (applet_spec, params) = match rest1 {
        Some(r1) => {
            let (raw_applet, rest2) = extract_token(r1, false)?;
            (strip_mnemonic(&raw_applet), rest2.map(str::to_string))
        }
        None => (String::new(), None),
    };
    Ok(ParsedCplCmdLine {
        cpl_path,
        applet_spec,
        params,
    })
}

/// Strictly require an explicit local guest `C:\*.cpl` path syntax with no
/// relative components, forward slashes, UNC/device prefixes, ADS colons, or
/// non-`.cpl` extensions.
fn validate_explicit_cpl_path(path: &str) -> Result<(), DWORD> {
    if path.is_empty()
        || path.len() > MAX_PATH_CHARS
        || path.chars().any(|c| (c as u32) < 0x20)
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    let bytes = path.as_bytes();
    if is_unc_path(path)
        || bytes.starts_with(b"\\\\")
        || bytes.starts_with(b"//")
        || bytes.starts_with(b"\\??\\")
        || device_name(path).is_some()
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if bytes.len() < 4
        || !matches!(bytes[0], b'C' | b'c')
        || bytes[1] != b':'
        || bytes[2] != b'\\'
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if path[3..].contains([':', '/']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let mut last_part = "";
    for part in path[3..].split('\\') {
        if !local_component(part) {
            return Err(err::ERROR_INVALID_NAME);
        }
        last_part = part;
    }
    if last_part.len() <= 4 || !last_part.as_bytes()[last_part.len() - 4..].eq_ignore_ascii_case(b".cpl") {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    Ok(())
}

/// Static PE32+ AMD64 verification for candidate guest `.cpl` DLLs.
///
/// Mirrors `dfshim381`: rejects non-PE32+, non-AMD64, non-DLL images,
/// self-recursive `shell32.dll` copies, malformed export directories,
/// duplicate target names, forwarders, and non-executable RVAs.
fn inspect_cpl_pe_bytes(bytes: &[u8]) -> Result<u32, DWORD> {
    let pe = pe_image::Pe::parse(bytes).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    if pe.headers.machine != IMAGE_FILE_MACHINE_AMD64
        || !pe.headers.is_dll()
        || !(1..=MAX_PE_SECTIONS).contains(&pe.sections.len())
    {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let dir = pe.headers.dir(0);
    if dir.rva == 0 {
        return Err(err::ERROR_PROC_NOT_FOUND);
    }
    if dir.size < 40
        || dir
            .rva
            .checked_add(dir.size)
            .is_none_or(|end| end > pe.headers.size_of_image)
    {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let span = |rva: u32, len: u32| -> Option<&[u8]> {
        let section = pe.section_for_rva(rva)?;
        let end = rva.checked_add(len)?;
        let sec_end = section
            .rva
            .checked_add(section.raw_size.min(section.mem_size()))?;
        if end > sec_end || end > pe.headers.size_of_image {
            return None;
        }
        pe.bytes_at(rva, len as usize).ok()
    };
    span(dir.rva, dir.size).ok_or(err::ERROR_BAD_EXE_FORMAT)?;

    // Reject a renamed shell32.dll copy to prevent self-recursive dispatch.
    let dll_name_rva = pe.u32_at(dir.rva + 12).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    if dll_name_rva != 0 {
        let name_off = pe
            .rva_to_offset(dll_name_rva)
            .ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let tail = bytes.get(name_off..).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let name_len = tail
            .iter()
            .take(256)
            .position(|&b| b == 0)
            .ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let raw_name = span(dll_name_rva, name_len as u32 + 1).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        if let Ok(dll_name) = std::str::from_utf8(&raw_name[..name_len]) {
            if basename(dll_name).eq_ignore_ascii_case("shell32.dll") {
                return Err(err::ERROR_BAD_EXE_FORMAT);
            }
        }
    }

    let n_funcs = pe.u32_at(dir.rva + 20).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let n_names = pe.u32_at(dir.rva + 24).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    if n_funcs > MAX_PE_EXPORTS || n_names > MAX_PE_EXPORTS {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    if n_funcs == 0 || n_names == 0 {
        return Err(err::ERROR_PROC_NOT_FOUND);
    }
    let functions = pe.u32_at(dir.rva + 28).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let names = pe.u32_at(dir.rva + 32).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let ordinals = pe.u32_at(dir.rva + 36).map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let funcs_bytes = n_funcs.checked_mul(4).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
    let names_bytes = n_names.checked_mul(4).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
    let ords_bytes = n_names.checked_mul(2).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
    span(functions, funcs_bytes).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
    span(names, names_bytes).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
    span(ordinals, ords_bytes).ok_or(err::ERROR_BAD_EXE_FORMAT)?;

    let mut found_rva: Option<u32> = None;
    let dir_end = dir.rva + dir.size;
    for i in 0..n_names {
        let ord_idx = pe
            .u16_at(ordinals + i * 2)
            .map_err(|_| err::ERROR_BAD_EXE_FORMAT)? as u32;
        if ord_idx >= n_funcs {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
        let name_rva = pe
            .u32_at(names + i * 4)
            .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
        let name_off = pe
            .rva_to_offset(name_rva)
            .ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let tail = bytes.get(name_off..).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let name_len = tail
            .iter()
            .take(256)
            .position(|&b| b == 0)
            .ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let name_bytes = span(name_rva, name_len as u32 + 1).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        if &name_bytes[..name_len] != CPL_APPLET_EXPORT.as_bytes() {
            continue;
        }
        // Reject duplicate CPlApplet exports as malformed.
        if found_rva.is_some() {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
        let func_rva = pe
            .u32_at(functions + ord_idx * 4)
            .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
        if func_rva != 0
            && !(dir.rva..dir_end).contains(&func_rva)
            && span(func_rva, 1).is_some()
            && pe.section_for_rva(func_rva).is_some_and(|sec| sec.is_exec())
        {
            found_rva = Some(func_rva);
        } else {
            return Err(err::ERROR_PROC_NOT_FOUND);
        }
    }
    found_rva.ok_or(err::ERROR_PROC_NOT_FOUND)
}

unsafe fn pin_and_inspect_cpl_file(path: &str) -> Result<InspectedCpl, DWORD> {
    validate_explicit_cpl_path(path)?;
    let resolved = guest_dos_target(absolute(path));
    validate_explicit_cpl_path(&resolved)?;
    if is_removable(&resolved) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let root = fixed_mount_root(&resolved)
        .and_then(|p| p.canonicalize().ok())
        .ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let host = checked_host(&resolved, false)?;
    let mapped = to_host(&resolved).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    if host != mapped {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let lmeta = host
        .symlink_metadata()
        .map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if lmeta.file_type().is_symlink() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let target = host.canonicalize().map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !target.starts_with(&root) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let before = target.metadata().map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !before.is_file() || !(1..=MAX_PE_INSPECT_BYTES as u64).contains(&before.len()) {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&host)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let lease = reserve_file_share(file.as_fd(), GENERIC_READ, FILE_SHARE_READ)?;
    let meta = file.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !meta.is_file()
        || (meta.dev(), meta.ino(), meta.len()) != (before.dev(), before.ino(), before.len())
    {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let mut buf = vec![0u8; meta.len() as usize];
    if file.read_exact_at(&mut buf, 0).is_err() {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let cpl_applet_rva = inspect_cpl_pe_bytes(&buf)?;
    Ok(InspectedCpl {
        path: resolved,
        file,
        _lease: lease,
        identity: (meta.dev(), meta.ino()),
        bytes: buf,
        cpl_applet_rva,
    })
}

fn decode_wide_fixed(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

unsafe fn decode_ansi_fixed(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    if end == 0 {
        return String::new();
    }
    match mb_to_wide(0, 0, &bytes[..end]) {
        Ok(wide) => String::from_utf16_lossy(&wide),
        Err(_) => String::from_utf8_lossy(&bytes[..end]).into_owned(),
    }
}

/// Mirror retail `shell32.dll` RVA `0x11c99c`: if `LoadStringW(hmod, id_name)`
/// begins with `fallback`, prefer the full resource string; otherwise keep
/// `fallback`.
unsafe fn resolve_applet_name(
    backend: &dyn CplBackend,
    hmod: usize,
    id_name: i32,
    fallback: String,
) -> String {
    if id_name <= 0 {
        return fallback;
    }
    if let Some(res) = backend.load_string(hmod, id_name as u32) {
        if fallback.is_empty() || res.starts_with(&fallback) {
            return res;
        }
    }
    fallback
}

fn select_applet(entries: &[AppletEntry], spec: &str) -> Option<usize> {
    if entries.is_empty() {
        return None;
    }
    if spec.is_empty() {
        return Some(0);
    }
    if let Some(idx_str) = spec.strip_prefix('@') {
        if idx_str.is_empty() || !idx_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let idx = idx_str.parse::<usize>().ok()?;
        return (idx < entries.len()).then_some(idx);
    }
    let needle = spec.to_lowercase();
    entries
        .iter()
        .position(|e| !e.name.is_empty() && e.name.to_lowercase() == needle)
}

unsafe fn revalidate_and_call(
    backend: &dyn CplBackend,
    hmod: usize,
    proc: usize,
    expected_rva: u32,
    hwnd: HWND,
    msg: u32,
    lparam1: isize,
    lparam2: isize,
) -> Result<i32, DWORD> {
    if !hwnd.is_null() && !backend.is_valid_owner(hwnd) {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if !backend.is_module_live(hmod) || !backend.is_valid_proc(hmod, proc, expected_rva) {
        return Err(err::ERROR_PROC_NOT_FOUND);
    }
    Ok(backend.call_cpl_applet(proc, hwnd, msg, lparam1, lparam2))
}

unsafe fn teardown_cpl(
    backend: &dyn CplBackend,
    hmod: usize,
    proc: usize,
    expected_rva: u32,
    inquired: &[AppletEntry],
) {
    for entry in inquired {
        if !backend.is_module_live(hmod) || !backend.is_valid_proc(hmod, proc, expected_rva) {
            return;
        }
        let _ = backend.call_cpl_applet(
            proc,
            null_mut(),
            CPL_STOP,
            entry.index as isize,
            entry.l_data,
        );
    }
    if backend.is_module_live(hmod) && backend.is_valid_proc(hmod, proc, expected_rva) {
        let _ = backend.call_cpl_applet(proc, null_mut(), CPL_EXIT, 0, 0);
    }
}

unsafe fn run_cpl_as_user_w(
    backend: &dyn CplBackend,
    hwnd: HWND,
    cmd_line: LPCWSTR,
) -> BOOL {
    let Some(_reentry_guard) = ReentryGuard::enter() else {
        set_last_error(err::ERROR_NOT_ENOUGH_QUOTA);
        return FALSE;
    };
    if !hwnd.is_null() && !backend.is_valid_owner(hwnd) {
        set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if cmd_line.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw_bytes = match read_terminated_bytes::<2>(cmd_line as usize, MAX_CMDLINE_WCHARS) {
        Ok(b) => b,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let units: Vec<u16> = raw_bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let cmd_str = match String::from_utf16(&units) {
        Ok(s) => s,
        Err(_) => {
            set_last_error(err::ERROR_NO_UNICODE_TRANSLATION);
            return FALSE;
        }
    };
    let parsed = match parse_cpl_cmdline(&cmd_str) {
        Ok(p) => p,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    if let Err(code) = validate_explicit_cpl_path(&parsed.cpl_path) {
        set_last_error(code);
        return FALSE;
    }

    let _com_guard = ComGuard::enter();

    let (hmod, expected_rva) = match backend.load_verified_cpl(&parsed.cpl_path) {
        Ok(v) => v,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let _module_guard = LoadedCplGuard { backend, hmod };

    let Some(proc) = backend.get_proc(hmod) else {
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return FALSE;
    };
    if !backend.is_valid_proc(hmod, proc, expected_rva) {
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return FALSE;
    }

    // 1. CPL_INIT (NULL hwnd). Failure returns immediately without CPL_EXIT.
    let init_res = match revalidate_and_call(
        backend,
        hmod,
        proc,
        expected_rva,
        null_mut(),
        CPL_INIT,
        0,
        0,
    ) {
        Ok(v) => v,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    if init_res == 0 {
        set_last_error(err::ERROR_DLL_INIT_FAILED);
        return FALSE;
    }

    // From this point on, teardown_cpl sends CPL_STOP (for inquired applets)
    // and CPL_EXIT whenever module and callback remain valid.
    let mut inquired: Vec<AppletEntry> = Vec::new();
    let result: Result<(), DWORD> = (|| {
        // 2. CPL_GETCOUNT (NULL hwnd).
        let count_raw = revalidate_and_call(
            backend,
            hmod,
            proc,
            expected_rva,
            null_mut(),
            CPL_GETCOUNT,
            0,
            0,
        )?;
        if count_raw <= 0 || (count_raw as usize) > MAX_CPL_APPLETS {
            return Err(err::ERROR_INVALID_DATA);
        }
        let count = count_raw as usize;

        // 3. Per-applet inquiry: CPL_INQUIRE then CPL_NEWINQUIRE (NULL hwnd).
        for idx in 0..count {
            let mut cpl_info = CplInfo {
                id_icon: 0,
                id_name: 0,
                id_info: 0,
                l_data: 0,
            };
            let _ = revalidate_and_call(
                backend,
                hmod,
                proc,
                expected_rva,
                null_mut(),
                CPL_INQUIRE,
                idx as isize,
                (&mut cpl_info as *mut CplInfo) as usize as isize,
            )?;

            let mut new_info = NewCplInfoW {
                dw_size: 0,
                dw_flags: 0,
                dw_help_context: 0,
                l_data: 0,
                h_icon: 0,
                sz_name: [0u16; 32],
                sz_info: [0u16; 64],
                sz_help_file: [0u16; 128],
            };
            let _ = revalidate_and_call(
                backend,
                hmod,
                proc,
                expected_rva,
                null_mut(),
                CPL_NEWINQUIRE,
                idx as isize,
                (&mut new_info as *mut NewCplInfoW) as usize as isize,
            )?;

            let dw_size = { new_info.dw_size };
            let id_name = { cpl_info.id_name };
            let (raw_name, l_data) = if dw_size == size_of::<NewCplInfoW>() as u32 {
                let name_units = { new_info.sz_name };
                let fallback = decode_wide_fixed(&name_units);
                let name = resolve_applet_name(backend, hmod, id_name, fallback);
                (name, { new_info.l_data })
            } else if dw_size == size_of::<NewCplInfoA>() as u32 {
                let info_a = (&new_info as *const NewCplInfoW)
                    .cast::<NewCplInfoA>()
                    .read_unaligned();
                let name_bytes = { info_a.sz_name };
                let fallback = decode_ansi_fixed(&name_bytes);
                let name = resolve_applet_name(backend, hmod, id_name, fallback);
                (name, { info_a.l_data })
            } else {
                let name = if id_name > 0 {
                    backend.load_string(hmod, id_name as u32).unwrap_or_default()
                } else {
                    String::new()
                };
                (name, { cpl_info.l_data })
            };

            inquired.push(AppletEntry {
                index: idx,
                name: strip_mnemonic(&raw_name),
                l_data,
            });
        }

        // Retail RVA 0x21ffd3: send CPL_SETUP when a named applet is invoked
        // with parameter "Setup".
        if !parsed.applet_spec.is_empty()
            && !parsed.applet_spec.starts_with('@')
            && parsed
                .params
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case("Setup"))
        {
            let _ = revalidate_and_call(
                backend,
                hmod,
                proc,
                expected_rva,
                null_mut(),
                CPL_SETUP,
                0,
                0,
            )?;
        }

        // 4. Select single applet (no fallback on out-of-range @N or mismatch).
        let Some(selected_idx) = select_applet(&inquired, &parsed.applet_spec) else {
            return Err(err::ERROR_NOT_FOUND);
        };
        let applet = inquired[selected_idx].clone();

        // 5. Revalidate owner, callback, and module before launching the applet.
        let mut handled = false;
        if let Some(ref params_str) = parsed.params {
            let params_w = to_wide_z(params_str);
            let res_w = revalidate_and_call(
                backend,
                hmod,
                proc,
                expected_rva,
                hwnd,
                CPL_STARTWPARMSW,
                applet.index as isize,
                params_w.as_ptr() as usize as isize,
            )?;
            if res_w != 0 {
                handled = true;
            } else {
                // Revalidate after reentry from CPL_STARTWPARMSW before ANSI fallback.
                if !hwnd.is_null() && !backend.is_valid_owner(hwnd) {
                    return Err(err::ERROR_INVALID_WINDOW_HANDLE);
                }
                if !backend.is_module_live(hmod) || !backend.is_valid_proc(hmod, proc, expected_rva)
                {
                    return Err(err::ERROR_PROC_NOT_FOUND);
                }
                let wide_no_nul = &params_w[..params_w.len().saturating_sub(1)];
                if let Ok((mut params_a, _)) = wide_to_mb(0, WC_NO_BEST_FIT_CHARS, wide_no_nul, None)
                {
                    params_a.push(0);
                    let res_a = revalidate_and_call(
                        backend,
                        hmod,
                        proc,
                        expected_rva,
                        hwnd,
                        CPL_STARTWPARMSA,
                        applet.index as isize,
                        params_a.as_ptr() as usize as isize,
                    )?;
                    if res_a != 0 {
                        handled = true;
                    }
                }
            }
        }

        if !handled {
            // Revalidate owner, callback, and module before CPL_DBLCLK.
            let _ = revalidate_and_call(
                backend,
                hmod,
                proc,
                expected_rva,
                hwnd,
                CPL_DBLCLK,
                applet.index as isize,
                applet.l_data,
            )?;
        }

        Ok(())
    })();

    // 6. Always run CPL_STOP + CPL_EXIT when module & callback remain live.
    teardown_cpl(backend, hmod, proc, expected_rva, &inquired);

    match result {
        Ok(()) => TRUE,
        Err(code) => {
            set_last_error(code);
            FALSE
        }
    }
}

/// `BOOL WINAPI Control_RunDLLAsUserW(HWND hwnd, HINSTANCE hinst, LPCWSTR pszCmdLine, INT nCmdShow)`
///
/// Corroborated against retail x64 `shell32.dll` RVA `0x220b90` (internal
/// `_Control_RunDLLW` RVA `0x21f7b8` with `dwFlags = 5`).
#[allow(non_snake_case)]
pub unsafe extern "win64" fn Control_RunDLLAsUserW(
    hwnd: HWND,
    _hinst: HINSTANCE,
    cmd_line: LPCWSTR,
    _n_cmd_show: INT,
) -> BOOL {
    let backend = RuntimeBackend { owner: window::get(hwnd as usize) };
    run_cpl_as_user_w(&backend, hwnd, cmd_line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::teb::last_error;
    use crate::user32::{self, window};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::ptr::{self, addr_of};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
    use std::sync::Mutex;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    fn build_synthetic_cpl_pe(
        pe32_plus: bool,
        is_dll: bool,
        dll_name: &str,
        exports: &[(&str, u32)],
    ) -> Vec<u8> {
        let mut buf = vec![0u8; 0x800];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        let machine: u16 = if pe32_plus { 0x8664 } else { 0x014C };
        let opt_size: u16 = if pe32_plus { 0xF0 } else { 0xE0 };
        let chars: u16 = if is_dll { 0x2022 } else { 0x0022 };
        buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        buf[0x86..0x88].copy_from_slice(&3u16.to_le_bytes());
        buf[0x94..0x96].copy_from_slice(&opt_size.to_le_bytes());
        buf[0x96..0x98].copy_from_slice(&chars.to_le_bytes());

        let opt = 0x98usize;
        let magic: u16 = if pe32_plus { 0x020B } else { 0x010B };
        buf[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
        buf[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        buf[opt + 56..opt + 60].copy_from_slice(&0x4000u32.to_le_bytes());
        buf[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
        let (num_dirs_rel, data_dir_rel) = if pe32_plus { (108, 112) } else { (92, 96) };
        buf[opt + num_dirs_rel..opt + num_dirs_rel + 4].copy_from_slice(&16u32.to_le_bytes());
        if !exports.is_empty() {
            buf[opt + data_dir_rel..opt + data_dir_rel + 4]
                .copy_from_slice(&0x2000u32.to_le_bytes());
            buf[opt + data_dir_rel + 4..opt + data_dir_rel + 8]
                .copy_from_slice(&0x100u32.to_le_bytes());
        }

        let sh = opt + opt_size as usize;
        // [0] .text @ RVA 0x1000, raw 0x200
        buf[sh..sh + 5].copy_from_slice(b".text");
        buf[sh + 8..sh + 12].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh + 12..sh + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[sh + 16..sh + 20].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh + 20..sh + 24].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh + 36..sh + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        // [1] .rdata @ RVA 0x2000, raw 0x400
        let sh1 = sh + 40;
        buf[sh1..sh1 + 6].copy_from_slice(b".rdata");
        buf[sh1 + 8..sh1 + 12].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh1 + 12..sh1 + 16].copy_from_slice(&0x2000u32.to_le_bytes());
        buf[sh1 + 16..sh1 + 20].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh1 + 20..sh1 + 24].copy_from_slice(&0x400u32.to_le_bytes());
        buf[sh1 + 36..sh1 + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());
        // [2] .data @ RVA 0x3000, raw 0x600
        let sh2 = sh + 80;
        buf[sh2..sh2 + 5].copy_from_slice(b".data");
        buf[sh2 + 8..sh2 + 12].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh2 + 12..sh2 + 16].copy_from_slice(&0x3000u32.to_le_bytes());
        buf[sh2 + 16..sh2 + 20].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh2 + 20..sh2 + 24].copy_from_slice(&0x600u32.to_le_bytes());
        buf[sh2 + 36..sh2 + 40].copy_from_slice(&0xC000_0040u32.to_le_bytes());

        buf[0x200] = 0xC3;
        buf[0x260] = 0xC3;
        buf[0x280] = 0xC3;

        if !exports.is_empty() {
            let exp = 0x400usize;
            let count = exports.len() as u32;
            buf[exp + 12..exp + 16].copy_from_slice(&0x2060u32.to_le_bytes());
            buf[exp + 16..exp + 20].copy_from_slice(&1u32.to_le_bytes());
            buf[exp + 20..exp + 24].copy_from_slice(&count.to_le_bytes());
            buf[exp + 24..exp + 28].copy_from_slice(&count.to_le_bytes());
            buf[exp + 28..exp + 32].copy_from_slice(&0x2028u32.to_le_bytes());
            buf[exp + 32..exp + 36].copy_from_slice(&0x2038u32.to_le_bytes());
            buf[exp + 36..exp + 40].copy_from_slice(&0x2048u32.to_le_bytes());

            let dll_bytes = dll_name.as_bytes();
            buf[0x460..0x460 + dll_bytes.len()].copy_from_slice(dll_bytes);
            buf[0x460 + dll_bytes.len()] = 0;

            let mut str_off = 0x480usize;
            for (i, &(name, rva)) in exports.iter().enumerate() {
                buf[0x428 + i * 4..0x42C + i * 4].copy_from_slice(&rva.to_le_bytes());
                buf[0x448 + i * 2..0x44A + i * 2].copy_from_slice(&(i as u16).to_le_bytes());
                let name_rva = 0x2000u32 + (str_off - exp) as u32;
                buf[0x438 + i * 4..0x43C + i * 4].copy_from_slice(&name_rva.to_le_bytes());
                let raw = name.as_bytes();
                buf[str_off..str_off + raw.len()].copy_from_slice(raw);
                buf[str_off + raw.len()] = 0;
                str_off += raw.len() + 1;
            }
        }
        buf
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RecordedMsg {
        hwnd: usize,
        msg: u32,
        lparam1: isize,
        lparam2: isize,
        wide_param: Option<String>,
        ansi_param: Option<String>,
    }

    #[derive(Clone, Copy)]
    enum InquireMode {
        NewWide,
        NewAnsi,
        LegacyOnly,
    }

    #[derive(Clone, Copy)]
    enum ReentryAction {
        None,
        DestroyOwner,
        InvalidateProc,
        UnloadModule,
        NestedCall,
    }

    static MOCK_LOCK: Mutex<()> = Mutex::new(());
    static MOCK_LOG: Mutex<Vec<RecordedMsg>> = Mutex::new(Vec::new());
    static MOCK_INIT_RET: AtomicI32 = AtomicI32::new(1);
    static MOCK_COUNT_RET: AtomicI32 = AtomicI32::new(1);
    static MOCK_STARTW_RET: AtomicI32 = AtomicI32::new(1);
    static MOCK_STARTA_RET: AtomicI32 = AtomicI32::new(0);
    static MOCK_INQUIRE_MODE: Mutex<InquireMode> = Mutex::new(InquireMode::NewWide);
    static MOCK_REENTRY: Mutex<ReentryAction> = Mutex::new(ReentryAction::None);
    static MOCK_BACKEND_PTR: AtomicUsize = AtomicUsize::new(0);

    fn write_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
        dst.fill(0);
        for (slot, u) in dst.iter_mut().take(N - 1).zip(s.encode_utf16()) {
            *slot = u;
        }
    }

    fn write_ansi_fixed<const N: usize>(dst: &mut [u8; N], s: &str) {
        dst.fill(0);
        for (slot, b) in dst.iter_mut().take(N - 1).zip(s.bytes()) {
            *slot = b;
        }
    }

    unsafe extern "win64" fn mock_cpl_applet(
        hwnd_raw: u64,
        msg_raw: u64,
        lp1_raw: u64,
        lp2_raw: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let hwnd = hwnd_raw as usize;
        let msg = msg_raw as u32;
        let lp1 = lp1_raw as isize;
        let lp2 = lp2_raw as isize;

        let wide_param = if msg == CPL_STARTWPARMSW && lp2 != 0 {
            let bytes = read_terminated_bytes::<2>(lp2 as usize, 1024).unwrap();
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            Some(String::from_utf16(&units).unwrap())
        } else {
            None
        };
        let ansi_param = if msg == CPL_STARTWPARMSA && lp2 != 0 {
            let bytes = read_terminated_bytes::<1>(lp2 as usize, 1024).unwrap();
            Some(String::from_utf8(bytes).unwrap())
        } else {
            None
        };

        MOCK_LOG.lock().unwrap().push(RecordedMsg {
            hwnd,
            msg,
            lparam1: lp1,
            lparam2: lp2,
            wide_param,
            ansi_param,
        });

        match msg {
            CPL_INIT => MOCK_INIT_RET.load(Ordering::SeqCst) as u32 as u64,
            CPL_GETCOUNT => MOCK_COUNT_RET.load(Ordering::SeqCst) as u32 as u64,
            CPL_INQUIRE => {
                let info_ptr = lp2 as usize as *mut CplInfo;
                let mode = *MOCK_INQUIRE_MODE.lock().unwrap();
                let id_name = match mode {
                    InquireMode::LegacyOnly => 100 + lp1 as i32,
                    _ => 0,
                };
                info_ptr.write_unaligned(CplInfo {
                    id_icon: 1,
                    id_name,
                    id_info: 0,
                    l_data: 0x1000 + lp1,
                });
                0
            }
            CPL_NEWINQUIRE => {
                let mode = *MOCK_INQUIRE_MODE.lock().unwrap();
                match mode {
                    InquireMode::NewWide => {
                        let ptr = lp2 as usize as *mut NewCplInfoW;
                        let mut info = NewCplInfoW {
                            dw_size: size_of::<NewCplInfoW>() as u32,
                            dw_flags: 0,
                            dw_help_context: 0,
                            l_data: 0x2000 + lp1,
                            h_icon: 0,
                            sz_name: [0u16; 32],
                            sz_info: [0u16; 64],
                            sz_help_file: [0u16; 128],
                        };
                        let name = if lp1 == 0 { "&Alpha" } else { "&Beta" };
                        let mut units = [0u16; 32];
                        write_wide_fixed(&mut units, name);
                        info.sz_name = units;
                        ptr.write_unaligned(info);
                    }
                    InquireMode::NewAnsi => {
                        let ptr = lp2 as usize as *mut NewCplInfoA;
                        let mut info = NewCplInfoA {
                            dw_size: size_of::<NewCplInfoA>() as u32,
                            dw_flags: 0,
                            dw_help_context: 0,
                            l_data: 0x3000 + lp1,
                            h_icon: 0,
                            sz_name: [0u8; 32],
                            sz_info: [0u8; 64],
                            sz_help_file: [0u8; 128],
                        };
                        let name = if lp1 == 0 { "Ansi&One" } else { "Ansi&Two" };
                        write_ansi_fixed(&mut info.sz_name, name);
                        ptr.write_unaligned(info);
                    }
                    InquireMode::LegacyOnly => {
                        // Leave dw_size == 0 to trigger retail CPL_INQUIRE fallback.
                    }
                }
                0
            }
            CPL_STARTWPARMSW => {
                let action = std::mem::replace(
                    &mut *MOCK_REENTRY.lock().unwrap(),
                    ReentryAction::None,
                );
                match action {
                    ReentryAction::None => {}
                    ReentryAction::DestroyOwner => {
                        assert_ne!(window::DestroyWindow(hwnd as HWND), FALSE);
                    }
                    ReentryAction::InvalidateProc => {
                        let backend = &*(MOCK_BACKEND_PTR.load(Ordering::SeqCst) as *const TestBackend);
                        backend.proc_valid.store(false, Ordering::SeqCst);
                    }
                    ReentryAction::UnloadModule => {
                        let backend = &*(MOCK_BACKEND_PTR.load(Ordering::SeqCst) as *const TestBackend);
                        backend.live.store(false, Ordering::SeqCst);
                    }
                    ReentryAction::NestedCall => {
                        let backend = &*(MOCK_BACKEND_PTR.load(Ordering::SeqCst) as *const TestBackend);
                        let nested_cmd = to_wide_z(r"C:\Nested\inner.cpl");
                        let nested_ok = run_cpl_as_user_w(backend, null_mut(), nested_cmd.as_ptr());
                        assert_eq!(nested_ok, TRUE);
                    }
                }
                MOCK_STARTW_RET.load(Ordering::SeqCst) as u32 as u64
            }
            CPL_STARTWPARMSA => MOCK_STARTA_RET.load(Ordering::SeqCst) as u32 as u64,
            CPL_DBLCLK | CPL_STOP | CPL_EXIT | CPL_SETUP => 0,
            _ => 0,
        }
    }

    struct TestBackend {
        hmod: usize,
        expected_rva: u32,
        proc_addr: usize,
        live: AtomicBool,
        proc_valid: AtomicBool,
        loads: AtomicU32,
        frees: AtomicU32,
        strings: Mutex<HashMap<u32, String>>,
    }

    impl TestBackend {
        fn new() -> Self {
            Self {
                hmod: 0x4000_0000,
                expected_rva: 0x1060,
                proc_addr: mock_cpl_applet as *const () as usize,
                live: AtomicBool::new(true),
                proc_valid: AtomicBool::new(true),
                loads: AtomicU32::new(0),
                frees: AtomicU32::new(0),
                strings: Mutex::new(HashMap::new()),
            }
        }
    }

    impl CplBackend for TestBackend {
        unsafe fn is_valid_owner(&self, hwnd: HWND) -> bool {
            hwnd.is_null() || window::IsWindow(hwnd) != FALSE
        }

        unsafe fn load_verified_cpl(&self, _path: &str) -> Result<(usize, u32), u32> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            self.live.store(true, Ordering::SeqCst);
            Ok((self.hmod, self.expected_rva))
        }

        fn free_module(&self, _hmod: usize) {
            self.frees.fetch_add(1, Ordering::SeqCst);
        }

        fn is_module_live(&self, hmod: usize) -> bool {
            hmod == self.hmod && self.live.load(Ordering::SeqCst)
        }

        fn get_proc(&self, hmod: usize) -> Option<usize> {
            self.is_module_live(hmod).then_some(self.proc_addr)
        }

        fn is_valid_proc(&self, hmod: usize, proc: usize, expected_rva: u32) -> bool {
            self.is_module_live(hmod)
                && proc == self.proc_addr
                && expected_rva == self.expected_rva
                && self.proc_valid.load(Ordering::SeqCst)
        }

        unsafe fn load_string(&self, hmod: usize, id: u32) -> Option<String> {
            if !self.is_module_live(hmod) {
                return None;
            }
            self.strings.lock().unwrap().get(&id).cloned()
        }

        unsafe fn call_cpl_applet(
            &self,
            proc: usize,
            hwnd: HWND,
            msg: u32,
            lparam1: isize,
            lparam2: isize,
        ) -> i32 {
            crate::call_guest8(
                proc,
                hwnd as usize as u64,
                msg as u64,
                lparam1 as u64,
                lparam2 as u64,
                0,
                0,
                0,
                0,
            ) as i32
        }
    }

    #[test]
    fn cpl_struct_abi_layouts() {
        let cpl = CplInfo {
            id_icon: 0,
            id_name: 0,
            id_info: 0,
            l_data: 0,
        };
        let cpl_base = &cpl as *const CplInfo as usize;
        assert_eq!(size_of::<CplInfo>(), 0x14);
        assert_eq!(addr_of!(cpl.l_data) as usize - cpl_base, 0x0C);

        let info_a = NewCplInfoA {
            dw_size: 0,
            dw_flags: 0,
            dw_help_context: 0,
            l_data: 0,
            h_icon: 0,
            sz_name: [0; 32],
            sz_info: [0; 64],
            sz_help_file: [0; 128],
        };
        let a_base = &info_a as *const NewCplInfoA as usize;
        assert_eq!(size_of::<NewCplInfoA>(), 0xFC);
        assert_eq!(addr_of!(info_a.l_data) as usize - a_base, 0x0C);
        assert_eq!(addr_of!(info_a.h_icon) as usize - a_base, 0x14);
        assert_eq!(addr_of!(info_a.sz_name) as usize - a_base, 0x1C);
        assert_eq!(addr_of!(info_a.sz_info) as usize - a_base, 0x3C);
        assert_eq!(addr_of!(info_a.sz_help_file) as usize - a_base, 0x7C);

        let info_w = NewCplInfoW {
            dw_size: 0,
            dw_flags: 0,
            dw_help_context: 0,
            l_data: 0,
            h_icon: 0,
            sz_name: [0; 32],
            sz_info: [0; 64],
            sz_help_file: [0; 128],
        };
        let w_base = &info_w as *const NewCplInfoW as usize;
        assert_eq!(size_of::<NewCplInfoW>(), 0x1DC);
        assert_eq!(addr_of!(info_w.l_data) as usize - w_base, 0x0C);
        assert_eq!(addr_of!(info_w.h_icon) as usize - w_base, 0x14);
        assert_eq!(addr_of!(info_w.sz_name) as usize - w_base, 0x1C);
        assert_eq!(addr_of!(info_w.sz_info) as usize - w_base, 0x5C);
        assert_eq!(addr_of!(info_w.sz_help_file) as usize - w_base, 0xDC);
    }

    #[test]
    fn cmdline_path_pe_and_pinning_validation() {
        // Retail command-line grammar.
        assert_eq!(
            parse_cpl_cmdline(r"C:\App\demo.cpl").unwrap(),
            ParsedCplCmdLine {
                cpl_path: r"C:\App\demo.cpl".to_string(),
                applet_spec: String::new(),
                params: None,
            }
        );
        assert_eq!(
            parse_cpl_cmdline(r#""C:\My Dir\demo.cpl",@0,tab=2"#).unwrap(),
            ParsedCplCmdLine {
                cpl_path: r"C:\My Dir\demo.cpl".to_string(),
                applet_spec: "@0".to_string(),
                params: Some("tab=2".to_string()),
            }
        );
        assert_eq!(
            parse_cpl_cmdline(r"C:\App\demo.cpl,&My && Applet,extra,args").unwrap(),
            ParsedCplCmdLine {
                cpl_path: r"C:\App\demo.cpl".to_string(),
                applet_spec: "My & Applet".to_string(),
                params: Some("extra,args".to_string()),
            }
        );
        assert_eq!(
            parse_cpl_cmdline(r"C:\App\demo.cpl,,").unwrap(),
            ParsedCplCmdLine {
                cpl_path: r"C:\App\demo.cpl".to_string(),
                applet_spec: String::new(),
                params: Some(String::new()),
            }
        );
        assert!(parse_cpl_cmdline("").is_err());
        assert!(parse_cpl_cmdline("   ").is_err());
        assert!(parse_cpl_cmdline(r#""C:\App\demo.cpl"#).is_err());
        assert!(parse_cpl_cmdline("C:\\App\\demo.cpl\n").is_err());

        // Strict explicit local guest C:\*.cpl path validation.
        assert!(validate_explicit_cpl_path(r"C:\Temp\demo.cpl").is_ok());
        assert!(validate_explicit_cpl_path(r"c:\Dir\Sub\APP.CPL").is_ok());
        for rejected in [
            "",
            "main.cpl",
            r"sub\demo.cpl",
            r"\demo.cpl",
            r"C:demo.cpl",
            r"D:\Temp\demo.cpl",
            r"Z:\Temp\demo.cpl",
            r"\\server\share\demo.cpl",
            r"\\?\C:\Temp\demo.cpl",
            r"C:\Temp\demo.dll",
            r"C:\Temp\demo.exe",
            r"C:\Temp\.cpl",
            r"C:\Temp\demo.cpl:stream",
            r"C:\Temp\..\demo.cpl",
            r"C:\Temp\CON.cpl",
            "C:/Temp/demo.cpl",
            r"C:\Temp\demo*.cpl",
        ] {
            assert!(
                validate_explicit_cpl_path(rejected).is_err(),
                "expected rejection for {rejected:?}"
            );
        }

        // Static PE32+ AMD64 verification & export controls.
        let valid = build_synthetic_cpl_pe(true, true, "demo.cpl", &[("CPlApplet", 0x1060)]);
        assert_eq!(inspect_cpl_pe_bytes(&valid), Ok(0x1060));

        let x86 = build_synthetic_cpl_pe(false, true, "demo.cpl", &[("CPlApplet", 0x1060)]);
        assert_eq!(inspect_cpl_pe_bytes(&x86), Err(err::ERROR_BAD_EXE_FORMAT));

        let non_dll = build_synthetic_cpl_pe(true, false, "demo.cpl", &[("CPlApplet", 0x1060)]);
        assert_eq!(
            inspect_cpl_pe_bytes(&non_dll),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        let self_copy =
            build_synthetic_cpl_pe(true, true, "shell32.dll", &[("CPlApplet", 0x1060)]);
        assert_eq!(
            inspect_cpl_pe_bytes(&self_copy),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        let missing = build_synthetic_cpl_pe(true, true, "demo.cpl", &[("OtherExport", 0x1060)]);
        assert_eq!(
            inspect_cpl_pe_bytes(&missing),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let wrong_case = build_synthetic_cpl_pe(true, true, "demo.cpl", &[("cplapplet", 0x1060)]);
        assert_eq!(
            inspect_cpl_pe_bytes(&wrong_case),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let forwarder = build_synthetic_cpl_pe(true, true, "demo.cpl", &[("CPlApplet", 0x2080)]);
        assert_eq!(
            inspect_cpl_pe_bytes(&forwarder),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let non_exec = build_synthetic_cpl_pe(true, true, "demo.cpl", &[("CPlApplet", 0x3010)]);
        assert_eq!(
            inspect_cpl_pe_bytes(&non_exec),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let duplicate = build_synthetic_cpl_pe(
            true,
            true,
            "demo.cpl",
            &[("CPlApplet", 0x1060), ("CPlApplet", 0x1080)],
        );
        assert_eq!(
            inspect_cpl_pe_bytes(&duplicate),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        // File pinning on a fixed guest C:\ mount rejects symlinks.
        unsafe {
            let mount = crate::path::tests::temp_mount(r"C:\Cpl390Test");
            std::fs::write(mount.root.join("demo.cpl"), &valid).unwrap();
            let pinned = pin_and_inspect_cpl_file(r"C:\Cpl390Test\demo.cpl").unwrap();
            assert_ne!(pinned.identity, (0, 0));
            assert_eq!(pinned.cpl_applet_rva, 0x1060);
            assert_eq!(pinned.bytes, valid);

            let link_dir = mount.root.join("link");
            std::fs::create_dir(&link_dir).unwrap();
            std::os::unix::fs::symlink(mount.root.join("demo.cpl"), link_dir.join("demo.cpl"))
                .unwrap();
            assert!(pin_and_inspect_cpl_file(r"C:\Cpl390Test\link\demo.cpl").is_err());

            let dir_sym = mount.root.join("dirsym");
            std::os::unix::fs::symlink(&mount.root, &dir_sym).unwrap();
            assert!(pin_and_inspect_cpl_file(r"C:\Cpl390Test\dirsym\demo.cpl").is_err());
        }
    }

    #[test]
    fn protocol_dispatch_selection_guards_and_reentry() {
        let _mock_guard = MOCK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ui_guard = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        unsafe {
            let backend = TestBackend::new();
            MOCK_BACKEND_PTR.store(&backend as *const TestBackend as usize, Ordering::SeqCst);

            let reset = |init: i32, count: i32, sw: i32, sa: i32, mode: InquireMode| {
                MOCK_LOG.lock().unwrap().clear();
                MOCK_INIT_RET.store(init, Ordering::SeqCst);
                MOCK_COUNT_RET.store(count, Ordering::SeqCst);
                MOCK_STARTW_RET.store(sw, Ordering::SeqCst);
                MOCK_STARTA_RET.store(sa, Ordering::SeqCst);
                *MOCK_INQUIRE_MODE.lock().unwrap() = mode;
                *MOCK_REENTRY.lock().unwrap() = ReentryAction::None;
                backend.live.store(true, Ordering::SeqCst);
                backend.proc_valid.store(true, Ordering::SeqCst);
            };

            // 1. Default single-applet CPL_DBLCLK flow (no params).
            reset(1, 1, 1, 0, InquireMode::NewWide);
            let cmd = to_wide_z(r"C:\Test\app.cpl");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), TRUE);
            let log = MOCK_LOG.lock().unwrap().clone();
            let msgs: Vec<u32> = log.iter().map(|m| m.msg).collect();
            assert_eq!(
                msgs,
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_DBLCLK,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );
            assert_eq!(log[4].lparam1, 0);
            assert_eq!(log[4].lparam2, 0x2000);
            assert_eq!(log[5].lparam2, 0x2000);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);
            assert_eq!(backend.frees.load(Ordering::SeqCst), 1);

            // 2. CPL_STARTWPARMSW handled -> skips CPL_STARTWPARMSA and CPL_DBLCLK.
            reset(1, 1, 1, 0, InquireMode::NewWide);
            let cmd = to_wide_z(r"C:\Test\app.cpl,@0,page=1");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), TRUE);
            let log = MOCK_LOG.lock().unwrap().clone();
            assert_eq!(
                log.iter().map(|m| m.msg).collect::<Vec<_>>(),
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );
            assert_eq!(log[4].wide_param.as_deref(), Some("page=1"));

            // 3. CPL_STARTWPARMSW returns 0 -> falls back to CPL_STARTWPARMSA (handled).
            reset(1, 1, 0, 1, InquireMode::NewAnsi);
            let cmd = to_wide_z(r"C:\Test\app.cpl,AnsiOne,ansi_arg");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), TRUE);
            let log = MOCK_LOG.lock().unwrap().clone();
            assert_eq!(
                log.iter().map(|m| m.msg).collect::<Vec<_>>(),
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                    CPL_STARTWPARMSA,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );
            assert_eq!(log[5].ansi_param.as_deref(), Some("ansi_arg"));
            assert_eq!(log[6].lparam2, 0x3000);

            // 4. Both CPL_STARTWPARMSW and CPL_STARTWPARMSA return 0 -> CPL_DBLCLK.
            backend
                .strings
                .lock()
                .unwrap()
                .insert(100, "&LegacyName".to_string());
            reset(1, 1, 0, 0, InquireMode::LegacyOnly);
            let cmd = to_wide_z(r"C:\Test\app.cpl,LegacyName,ignored");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), TRUE);
            let log = MOCK_LOG.lock().unwrap().clone();
            assert_eq!(
                log.iter().map(|m| m.msg).collect::<Vec<_>>(),
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                    CPL_STARTWPARMSA,
                    CPL_DBLCLK,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );
            assert_eq!(log[6].lparam2, 0x1000);

            // 5. Explicit @N and name selection without fallback on mismatch.
            reset(1, 2, 1, 0, InquireMode::NewWide);
            let cmd = to_wide_z(r"C:\Test\app.cpl,BETA,opt");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), TRUE);
            let log = MOCK_LOG.lock().unwrap().clone();
            let start_msg = log.iter().find(|m| m.msg == CPL_STARTWPARMSW).unwrap();
            assert_eq!(start_msg.lparam1, 1);

            reset(1, 1, 1, 0, InquireMode::NewWide);
            let cmd = to_wide_z(r"C:\Test\app.cpl,@5,opt");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_FOUND);
            let msgs: Vec<u32> = MOCK_LOG.lock().unwrap().iter().map(|m| m.msg).collect();
            assert_eq!(
                msgs,
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );

            // 6. CPL_INIT == 0 skips CPL_STOP and CPL_EXIT; CPL_GETCOUNT == 0 sends CPL_EXIT.
            reset(0, 1, 1, 0, InquireMode::NewWide);
            let cmd = to_wide_z(r"C:\Test\app.cpl");
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_DLL_INIT_FAILED);
            assert_eq!(
                MOCK_LOG.lock().unwrap().iter().map(|m| m.msg).collect::<Vec<_>>(),
                vec![CPL_INIT]
            );

            reset(1, 0, 1, 0, InquireMode::NewWide);
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(
                MOCK_LOG.lock().unwrap().iter().map(|m| m.msg).collect::<Vec<_>>(),
                vec![CPL_INIT, CPL_GETCOUNT, CPL_EXIT]
            );

            // 7. Unaligned cmd_line succeeds; guard page and invalid owner rejected before load.
            reset(1, 1, 1, 0, InquireMode::NewWide);
            let loads_before = backend.loads.load(Ordering::SeqCst);
            assert_eq!(
                run_cpl_as_user_w(&backend, 0xDEAD_BEEFusize as HWND, cmd.as_ptr()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(backend.loads.load(Ordering::SeqCst), loads_before);

            let wide_src = to_wide_z(r"C:\Test\app.cpl");
            let mut raw_buf = vec![0u8; wide_src.len() * 2 + 4];
            for (i, &u) in wide_src.iter().enumerate() {
                raw_buf[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let unaligned_ptr = raw_buf.as_ptr().add(1).cast::<u16>();
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), unaligned_ptr), TRUE);

            let region = VirtualAlloc(
                ptr::null_mut(),
                GUARD_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    guard.cast::<c_void>(),
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                FALSE
            );
            let loads_before = backend.loads.load(Ordering::SeqCst);
            let partial = "C:\\Test".encode_utf16().collect::<Vec<u16>>();
            let start = guard.sub(partial.len() * 2);
            for (i, &u) in partial.iter().enumerate() {
                start
                    .add(i * 2)
                    .cast::<u16>()
                    .write_unaligned(u);
            }
            assert_eq!(
                run_cpl_as_user_w(&backend, null_mut(), start.cast::<u16>()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(backend.loads.load(Ordering::SeqCst), loads_before);
            assert_ne!(VirtualFree(region.cast::<c_void>(), 0, MEM_RELEASE), FALSE);

            // 8. Owner destruction during CPL_STARTWPARMSW reentry aborts ANSI/DBLCLK.
            let owner = window::CreateWindowExW(
                0,
                to_wide_z("STATIC").as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                16,
                16,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!owner.is_null());
            reset(1, 1, 0, 1, InquireMode::NewWide);
            *MOCK_REENTRY.lock().unwrap() = ReentryAction::DestroyOwner;
            let cmd = to_wide_z(r"C:\Test\app.cpl,@0,destroy");
            assert_eq!(run_cpl_as_user_w(&backend, owner, cmd.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            let log = MOCK_LOG.lock().unwrap().clone();
            assert_eq!(log[4].hwnd, owner as usize);
            let msgs: Vec<u32> = log.iter().map(|m| m.msg).collect();
            assert_eq!(
                msgs,
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );

            // 9. Callback invalidation during reentry aborts all subsequent guest calls.
            reset(1, 1, 0, 1, InquireMode::NewWide);
            *MOCK_REENTRY.lock().unwrap() = ReentryAction::InvalidateProc;
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_PROC_NOT_FOUND);
            let msgs: Vec<u32> = MOCK_LOG.lock().unwrap().iter().map(|m| m.msg).collect();
            assert_eq!(
                msgs,
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                ]
            );

            // 10. Module unload during reentry aborts subsequent calls and skips FreeLibrary.
            reset(1, 1, 0, 1, InquireMode::NewWide);
            let frees_before = backend.frees.load(Ordering::SeqCst);
            *MOCK_REENTRY.lock().unwrap() = ReentryAction::UnloadModule;
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_PROC_NOT_FOUND);
            assert_eq!(backend.frees.load(Ordering::SeqCst), frees_before);
            let msgs: Vec<u32> = MOCK_LOG.lock().unwrap().iter().map(|m| m.msg).collect();
            assert_eq!(
                msgs,
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                ]
            );

            // 11. Benign nested reentry completes and returns cleanly to outer invocation.
            reset(1, 1, 1, 0, InquireMode::NewWide);
            *MOCK_REENTRY.lock().unwrap() = ReentryAction::NestedCall;
            assert_eq!(run_cpl_as_user_w(&backend, null_mut(), cmd.as_ptr()), TRUE);
            let msgs: Vec<u32> = MOCK_LOG.lock().unwrap().iter().map(|m| m.msg).collect();
            assert_eq!(
                msgs,
                vec![
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_STARTWPARMSW,
                    CPL_INIT,
                    CPL_GETCOUNT,
                    CPL_INQUIRE,
                    CPL_NEWINQUIRE,
                    CPL_DBLCLK,
                    CPL_STOP,
                    CPL_EXIT,
                    CPL_STOP,
                    CPL_EXIT,
                ]
            );
        }
    }
}
