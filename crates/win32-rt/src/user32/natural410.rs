//! Private ordinal-only `user32.dll` natural input handler registration and
//! `DefWindowProc` dispatch (`user32::natural410`), replacing Wine 12 `-noname`
//! stub slot `#2518`:
//! - `#2518` (RVA `0x4cd10`) `BOOL WINAPI RegisterNaturalInputHandler(void)`
//!
//! # Primary factual ABI & semantics evidence (static retail PE analysis)
//! Verified via read-only PE export/`.pdata`/`.rdata` inspection, matched PDB
//! symbol extraction (`user32.pdb`, GUID `40aee520-9167-6ef4-08cb-670a76ad4b7b`),
//! and `llvm-objdump -d` against Microsoft retail Windows 11 `10.0.26100.712`
//! x64 `user32.dll` (SHA-256
//! `f307705f9a1582ddf531c7d1bbbca1cc75047c9c2c8d3532b7236d7eff3106ad`,
//! ImageBase `0x180000000`):
//!
//! - Ordinal `#2518` (unnamed / ordinal-only; PDB symbol
//!   `RegisterNaturalInputHandler`, RVA `0x4cd10..0x4cd4e`):
//!   - Signature: `BOOL WINAPI (void)`.
//!   - Checks the process-wide cached-once flag (`0x1800cbbc0`). When `0`, calls
//!     `LoadNaturalInputHandler()` (`0x4cec8`), stores the resulting callback
//!     pointer (`0x1800cbbb8`), issues a full memory barrier, and sets the
//!     loaded flag to `1` even when the lookup misses (`NULL`).
//!   - Returns `TRUE` (`1`) when the cached callback pointer is non-null, else
//!     `FALSE` (`0`).
//! - `GetNaturalInputHandler(BOOL bLoad)` (RVA `0x4ce84..0x4cebe`):
//!   - When the loaded flag is `0` and `bLoad != 0`, invokes
//!     `LoadNaturalInputHandler()` once and caches the result (including miss).
//!   - Returns the cached callback pointer (or `NULL`).
//! - `LoadNaturalInputHandler(void)` (RVA `0x4cec8..0x4d1c0`):
//!   - Opens `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Windows`
//!     (`KEY_READ = 0x20019`, case-insensitive) and queries
//!     `NaturalInputHandler`.
//!   - Joins `<SystemDirectory>\<NaturalInputHandler>`, loads the DLL, and
//!     resolves exact ASCII export `"DefaultInputHandler"` (RVA `0xad590`).
//!   - Frees the DLL via `FreeLibrary` (`0x4d189`) if `"DefaultInputHandler"`
//!     is absent; otherwise retains (pins) the DLL for the process lifetime.
//! - `CallNaturalInputHandler(HWND, UINT, WPARAM, LPARAM, BOOL bLoad)` (RVA
//!   `0x4cdb4..0x4ce7e`):
//!   - In a client process (`gfServerProcess == 0`), calls
//!     `GetNaturalInputHandler(bLoad)`. If null, returns `0`.
//!   - Otherwise invokes the handler with exact Win64 ABI:
//!     `LRESULT (WINAPI *)(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam)`
//!     (`rcx = hwnd`, `edx = msg`, `r8 = wParam`, `r9 = lParam` -> `rax = LRESULT`)
//!     and returns its `LRESULT`.
//! - `RealDefWindowProcWorker` (`0x11870`) call sites:
//!   - **RVA `0x11fc4`** (switch table 2 targets `0x11fa1` and `0x11fba`):
//!     - Messages `0x023B`, `0x023C`, `0x0241` (`WM_NCPOINTERUPDATE`), `0x0242`
//!       (`WM_NCPOINTERDOWN`), `0x0243` (`WM_NCPOINTERUP`), `0x0245`
//!       (`WM_POINTERUPDATE`), `0x0246` (`WM_POINTERDOWN`), `0x0247`
//!       (`WM_POINTERUP`), `0x024C` (`WM_POINTERCAPTURECHANGED`), `0x024E`
//!       (`WM_POINTERWHEEL`), `0x024F` (`WM_POINTERHWHEEL`) enter `0x11fa1`:
//!       if `LOWORD(wParam) == 1` (mouse-in-pointer ID) or `msg` is `0x024E` /
//!       `0x024F`, skips `CallNaturalInputHandler` (no lazy load, returns `0`).
//!       Otherwise calls `CallNaturalInputHandler(hwnd, msg, wParam, lParam, 1)`
//!       and **discards the callback's return value, returning `0`**
//!       (`jmp 0x118c6` -> `xor eax, eax`).
//!     - Message `0x02CD` jumps directly to `0x11fba` (bypassing the
//!       `LOWORD(wParam) == 1` filter), calls
//!       `CallNaturalInputHandler(hwnd, 0x02CD, wParam, lParam, 1)`, and
//!       **discards the callback's return value, returning `0`**.
//!   - **RVA `0x12209`** (switch table 1 target `0x12165`, `WM_GESTURE = 0x0119`):
//!     - Pure child windows (`(style & (WS_CHILD | WS_POPUP)) == WS_CHILD`)
//!       forward `WM_GESTURE` to a same-thread parent window first.
//!     - Top-level / popup windows (or when no same-thread parent exists) call
//!       `CallNaturalInputHandler(hwnd, 0x0119, wParam, lParam, 1)` while the
//!       `HGESTUREINFO` handle in `lParam` is still live, then close the
//!       gesture handle (`CloseGestureInfoHandle(lParam)`), and **propagate the
//!       callback's `LRESULT`**.
//!
//! # Scope, verification, and callback safety
//! - Strictly reads guest HKLM `Software\Microsoft\Windows NT\CurrentVersion\Windows`
//!   value `NaturalInputHandler` (`REG_SZ`), requiring a plain `.dll` filename
//!   (no paths, separators, drive/ADS colons, wildcards, traversal, device
//!   names, or self-recursive `user32.dll`).
//! - Strictly loads real guest-supplied PE32+ AMD64 DLLs directly inside guest
//!   `System32` via `LoaderOps::load_verified_library` with `O_NOFOLLOW |
//!   O_NONBLOCK`, share lease, `fstat` recheck, static PE32+ AMD64 + direct
//!   non-forwarder executable `"DefaultInputHandler"` export check, and SHA-256
//!   digest. Never falls back to builtins or host forwarding.
//! - Caches load attempts once (including miss), permanently pins successful
//!   DLLs via `LoaderOps::add_ref_module(hmod, true)`, revalidates live module
//!   and guest callback target before every invocation, bounds reentrancy, and
//!   holds zero locks across registry/file I/O, DLL load, or guest callbacks.
//!
//! Declared `pub(super)` so `win32-rt/build.rs` keeps it out of USER32's PE
//! export name table; parent wires `#2518` in `user32::EXTRA_EXPORTS` /
//! `user32::ORDINALS` and `dispatch` in `user32::defproc`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::file::{guest_dos_target, reserve_file_share, FileShareLease};
use crate::kernel32::module::FreeLibrary;
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::kernel32::threadpool::valid_callback;
use crate::path::{absolute, device_name, fixed_mount_root, is_removable, is_unc_path, to_host};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, BOOL, FALSE, HANDLE, HMODULE, TRUE};
use crate::unwind::is_validated_guest_callback_target;
use crate::ProcName;

use super::{input, message, window, ws, LPARAM, LRESULT, WPARAM};

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

const WINDOWS_REG_SUBKEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Windows";
const NATURAL_INPUT_HANDLER_VALUE: &str = "NaturalInputHandler";
const DEFAULT_INPUT_HANDLER_EXPORT: &str = "DefaultInputHandler";

const MAX_PATH_BYTES: usize = 260;
const MAX_REG_VALUE_BYTES: usize = MAX_PATH_BYTES * 2;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_PE_EXPORTS: u32 = 65_536;
const MAX_REENTRY_DEPTH: u32 = 8;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;

const WM_GESTURE: u32 = 0x0119;
const WM_POINTER_INTERNAL_23B: u32 = 0x023B;
const WM_POINTER_INTERNAL_23C: u32 = 0x023C;
const WM_NCPOINTERUPDATE: u32 = 0x0241;
const WM_NCPOINTERDOWN: u32 = 0x0242;
const WM_NCPOINTERUP: u32 = 0x0243;
const WM_POINTERUPDATE: u32 = 0x0245;
const WM_POINTERDOWN: u32 = 0x0246;
const WM_POINTERUP: u32 = 0x0247;
const WM_POINTERCAPTURECHANGED: u32 = 0x024C;
const WM_POINTERWHEEL: u32 = 0x024E;
const WM_POINTERHWHEEL: u32 = 0x024F;
const WM_NATURAL_INPUT_2CD: u32 = 0x02CD;

// load_verified_library hashes the exact inspected bytes before reusing a mapping.
type ModuleIdentity = (u64, u64);

#[derive(Clone, Debug)]
struct VerifiedModule {
    hmod: usize,
    win_path: String,
    identity: ModuleIdentity,
    image_info: Option<(u32, usize)>,
    default_input_handler_rva: u32,
}

#[derive(Clone, Debug)]
struct VerifiedHandler {
    module: VerifiedModule,
    proc: usize,
}

enum CacheState {
    Unloaded,
    Loading,
    Loaded(Arc<VerifiedHandler>),
    Miss,
}

static HANDLER_CACHE: Mutex<CacheState> = Mutex::new(CacheState::Unloaded);

thread_local! {
    static DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ReentryGuard;

impl ReentryGuard {
    fn enter() -> Option<Self> {
        DISPATCH_DEPTH.with(|depth| {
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
        DISPATCH_DEPTH.with(|depth| {
            if let Some(next) = depth.get().checked_sub(1) {
                depth.set(next);
            }
        });
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn capture() -> Self {
        Self(last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        set_last_error(self.0);
    }
}

trait NaturalInputBackend {
    /// Reads the configured guest HKLM `NaturalInputHandler` plain DLL name,
    /// verifies the PE32+ AMD64 image directly inside guest `System32`, and
    /// maps it via `LoaderOps::load_verified_library`.
    unsafe fn load_system32_module(&self) -> Result<VerifiedModule, u32>;
    /// Resolves exact ASCII `"DefaultInputHandler"` on a live verified module.
    fn resolve_default_input_handler(&self, module: &VerifiedModule) -> Option<usize>;
    /// Permanently pins a live verified module for the process lifetime.
    fn pin_module(&self, module: &VerifiedModule) -> bool;
    /// Releases a newly loaded unpinned module when export resolution, callback
    /// validation, or pinning fails (retail `0x4d189` `FreeLibrary`).
    fn release_unpinned(&self, module: &VerifiedModule);
    /// True only if `module` is still a live, non-builtin, non-main-exe guest
    /// module matching its verified file identity, path, and image info.
    fn is_module_live(&self, module: &VerifiedModule) -> bool;
    /// Validates both live module identity and executable guest callback target.
    fn is_valid_callback(&self, module: &VerifiedModule, proc: usize) -> bool;
    /// Invokes `LRESULT (WINAPI *)(HWND, UINT, WPARAM, LPARAM)` outside locks.
    unsafe fn call_handler(
        &self,
        proc: usize,
        hwnd: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT;
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Validates that `name` is a plain `.dll` filename suitable for joining directly
/// under guest `System32` (no directories, drives, UNC, streams, wildcards,
/// device names, control characters, leading/trailing spaces/dots, or self-recursion).
fn is_valid_plain_dll_filename(name: &str) -> bool {
    if name.len() <= 4 || name.len() > MAX_PATH_BYTES || name.trim() != name {
        return false;
    }
    if name.starts_with('.') {
        return false;
    }
    if name.as_bytes().iter().any(|&b| {
        b < 0x20
            || b == 0x7F
            || matches!(
                b,
                b'\\' | b'/' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|'
            )
    }) {
        return false;
    }
    if !name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".dll") {
        return false;
    }
    let stem = &name[..name.len() - 4];
    if stem.is_empty() || stem.ends_with(' ') || stem.ends_with('.') {
        return false;
    }
    let base = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if device_name(&base).is_some()
        || matches!(base.as_str(), "AUX" | "PRN")
        || matches!(
            base.strip_prefix("COM")
                .or_else(|| base.strip_prefix("LPT")),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        )
    {
        return false;
    }
    if name.eq_ignore_ascii_case("user32.dll") {
        return false;
    }
    true
}

/// Queries guest `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Windows`
/// value `NaturalInputHandler` (`REG_SZ`) and validates it as a plain DLL filename.
unsafe fn query_registry_handler_filename() -> Option<String> {
    let subkey_w = to_wide_z(WINDOWS_REG_SUBKEY);
    let value_w = to_wide_z(NATURAL_INPUT_HANDLER_VALUE);

    let mut raw_key: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        KEY_READ,
        &mut raw_key,
    ) != err::ERROR_SUCCESS
        || raw_key.is_null()
    {
        return None;
    }
    let _key_guard = RegKeyGuard(raw_key);

    let mut reg_type: u32 = 0;
    let mut byte_len: u32 = 0;
    if RegQueryValueExW(
        raw_key,
        value_w.as_ptr(),
        null_mut(),
        &mut reg_type,
        null_mut(),
        &mut byte_len,
    ) != err::ERROR_SUCCESS
    {
        return None;
    }
    if reg_type != REG_SZ
        || byte_len == 0
        || (byte_len & 1) != 0
        || (byte_len as usize) > MAX_REG_VALUE_BYTES
    {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    for _ in 0..2 {
        let mut cap = buf.len() as u32;
        reg_type = 0;
        let status = RegQueryValueExW(
            raw_key,
            value_w.as_ptr(),
            null_mut(),
            &mut reg_type,
            buf.as_mut_ptr(),
            &mut cap,
        );
        if status == err::ERROR_MORE_DATA {
            if cap == 0 || (cap & 1) != 0 || (cap as usize) > MAX_REG_VALUE_BYTES {
                return None;
            }
            buf.resize(cap as usize, 0);
            continue;
        }
        if status != err::ERROR_SUCCESS
            || reg_type != REG_SZ
            || cap == 0
            || (cap & 1) != 0
            || (cap as usize) > buf.len()
        {
            return None;
        }
        buf.truncate(cap as usize);
        let mut units = Vec::with_capacity(buf.len() / 2);
        for chunk in buf.chunks_exact(2) {
            let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let name = String::from_utf16(&units).ok()?;
        return is_valid_plain_dll_filename(&name).then_some(name);
    }
    None
}

unsafe fn get_system_directory_w() -> Option<String> {
    let mut buf = [0u16; MAX_PATH_BYTES + 1];
    let len = GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    String::from_utf16(&buf[..len]).ok()
}

/// Static PE32+ AMD64 verification for candidate guest `NaturalInputHandler`
/// DLL images.
///
/// Rejects non-PE32+, non-AMD64, non-DLL images, self-recursive `user32.dll`
/// copies, malformed export directories, duplicate `"DefaultInputHandler"`
/// exports, export forwarders, and non-executable RVAs.
fn inspect_handler_pe_bytes(bytes: &[u8]) -> Result<u32, u32> {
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

    // Reject renamed user32.dll copies to prevent self-recursive dispatch.
    let dll_name_rva = pe
        .u32_at(dir.rva + 12)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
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
            if basename(dll_name).eq_ignore_ascii_case("user32.dll") {
                return Err(err::ERROR_BAD_EXE_FORMAT);
            }
        }
    }

    let n_funcs = pe
        .u32_at(dir.rva + 20)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let n_names = pe
        .u32_at(dir.rva + 24)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    if n_funcs > MAX_PE_EXPORTS || n_names > MAX_PE_EXPORTS {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    if n_funcs == 0 || n_names == 0 {
        return Err(err::ERROR_PROC_NOT_FOUND);
    }
    let functions = pe
        .u32_at(dir.rva + 28)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let names = pe
        .u32_at(dir.rva + 32)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let ordinals = pe
        .u32_at(dir.rva + 36)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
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
        if &name_bytes[..name_len] != DEFAULT_INPUT_HANDLER_EXPORT.as_bytes() {
            continue;
        }
        if found_rva.is_some() {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
        let func_rva = pe
            .u32_at(functions + ord_idx * 4)
            .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
        if func_rva != 0
            && !(dir.rva..dir_end).contains(&func_rva)
            && span(func_rva, 1).is_some()
            && pe
                .section_for_rva(func_rva)
                .is_some_and(|sec| sec.is_exec())
        {
            found_rva = Some(func_rva);
        } else {
            return Err(err::ERROR_PROC_NOT_FOUND);
        }
    }
    found_rva.ok_or(err::ERROR_PROC_NOT_FOUND)
}

struct InspectedHandler {
    path: String,
    file: File,
    _lease: Arc<FileShareLease>,
    identity: ModuleIdentity,
    bytes: Vec<u8>,
    default_input_handler_rva: u32,
}

unsafe fn pin_and_inspect_handler_in_dir(
    sys_dir: &str,
    dll_name: &str,
) -> Result<InspectedHandler, u32> {
    if !is_valid_plain_dll_filename(dll_name) {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }

    let dir_trimmed = sys_dir.trim().trim_end_matches(['\\', '/']);
    if dir_trimmed.is_empty()
        || dir_trimmed.len() > MAX_PATH_BYTES
        || dir_trimmed.as_bytes().iter().any(|&b| b == 0 || b < 0x20)
        || dir_trimmed.starts_with(r"\\")
        || dir_trimmed.starts_with("//")
        || device_name(dir_trimmed).is_some()
        || is_unc_path(dir_trimmed)
        || is_removable(dir_trimmed)
        || !dir_trimmed.get(1..3).is_some_and(|s| s == r":\")
        || dir_trimmed[3..].contains(':')
    {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }

    let sys_resolved = guest_dos_target(absolute(dir_trimmed));
    let sys_resolved = sys_resolved.trim_end_matches(['\\', '/']);
    if sys_resolved.is_empty()
        || sys_resolved.len() > MAX_PATH_BYTES
        || device_name(sys_resolved).is_some()
        || is_unc_path(sys_resolved)
        || is_removable(sys_resolved)
        || !sys_resolved.get(1..3).is_some_and(|s| s == r":\")
        || sys_resolved[3..].contains(':')
    {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }

    let mount_root = fixed_mount_root(sys_resolved)
        .and_then(|p| p.canonicalize().ok())
        .ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let sys_host = to_host(sys_resolved).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let sys_canon = sys_host
        .canonicalize()
        .map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !sys_canon.starts_with(&mount_root) || !sys_canon.is_dir() {
        return Err(err::ERROR_ACCESS_DENIED);
    }

    let candidate = format!(r"{sys_resolved}\{dll_name}");
    if candidate.len() > MAX_PATH_BYTES {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }
    let resolved = guest_dos_target(absolute(&candidate));
    if !resolved.eq_ignore_ascii_case(&candidate)
        || !basename(&resolved).eq_ignore_ascii_case(dll_name)
        || device_name(&resolved).is_some()
        || is_unc_path(&resolved)
        || is_removable(&resolved)
        || !resolved.get(1..3).is_some_and(|s| s == r":\")
        || resolved[3..].contains(':')
    {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }
    let resolved_root = fixed_mount_root(&resolved)
        .and_then(|p| p.canonicalize().ok())
        .ok_or(err::ERROR_MOD_NOT_FOUND)?;
    if resolved_root != mount_root {
        return Err(err::ERROR_ACCESS_DENIED);
    }

    let host = to_host(&resolved).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let link_meta = match std::fs::symlink_metadata(&host) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(err::ERROR_MOD_NOT_FOUND),
        Err(_) => return Err(err::ERROR_ACCESS_DENIED),
    };
    if link_meta.file_type().is_symlink() {
        return Err(err::ERROR_ACCESS_DENIED);
    }

    let target = host.canonicalize().map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !target.starts_with(&mount_root)
        || target.parent() != Some(sys_canon.as_path())
        || !target
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(dll_name))
    {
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

    let mut bytes = vec![0u8; meta.len() as usize];
    if file.read_exact_at(&mut bytes, 0).is_err() {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let default_input_handler_rva = inspect_handler_pe_bytes(&bytes)?;

    Ok(InspectedHandler {
        path: resolved,
        file,
        _lease: lease,
        identity: (meta.dev(), meta.ino()),
        bytes,
        default_input_handler_rva,
    })
}

struct RuntimeBackend;

impl NaturalInputBackend for RuntimeBackend {
    unsafe fn load_system32_module(&self) -> Result<VerifiedModule, u32> {
        let Some(loader) = crate::try_loader() else {
            return Err(err::ERROR_MOD_NOT_FOUND);
        };
        let dll_name = query_registry_handler_filename().ok_or(err::ERROR_MOD_NOT_FOUND)?;
        let sys_dir = get_system_directory_w().ok_or(err::ERROR_MOD_NOT_FOUND)?;
        let image = pin_and_inspect_handler_in_dir(&sys_dir, &dll_name)?;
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
            && loader.mapped_image_identity(hmod) == Some(image.identity)
            && loader
                .module_path(Some(hmod))
                .is_some_and(|p| p.eq_ignore_ascii_case(&image.path));
        if !valid {
            if hmod != 0
                && (hmod & 3) == 0
                && main_exe != Some(hmod)
                && loader.is_module_live(hmod)
                && !loader.is_builtin_module(hmod)
                && loader.mapped_image_identity(hmod) == Some(image.identity)
            {
                let _ = FreeLibrary(hmod as HMODULE);
            }
            return Err(err::ERROR_MOD_NOT_FOUND);
        }
        let image_info = loader.module_image_info(hmod);
        Ok(VerifiedModule {
            hmod,
            win_path: image.path,
            identity: image.identity,
            image_info,
            default_input_handler_rva: image.default_input_handler_rva,
        })
    }

    fn resolve_default_input_handler(&self, module: &VerifiedModule) -> Option<usize> {
        let loader = crate::try_loader()?;
        if !self.is_module_live(module) {
            return None;
        }
        loader.get_proc_address(module.hmod, ProcName::Name(DEFAULT_INPUT_HANDLER_EXPORT))
    }

    fn pin_module(&self, module: &VerifiedModule) -> bool {
        let Some(loader) = crate::try_loader() else {
            return false;
        };
        self.is_module_live(module) && loader.add_ref_module(module.hmod, true)
    }

    fn release_unpinned(&self, module: &VerifiedModule) {
        if !self.is_module_live(module) {
            return;
        }
        unsafe {
            let _ = FreeLibrary(module.hmod as HMODULE);
        }
    }

    fn is_module_live(&self, module: &VerifiedModule) -> bool {
        let hmod = module.hmod;
        hmod != 0
            && (hmod & 3) == 0
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(hmod)
                    && !loader.is_builtin_module(hmod)
                    && loader.get_module_handle(None) != Some(hmod)
                    && loader.mapped_image_identity(hmod) == Some(module.identity)
                    && loader
                        .module_path(Some(hmod))
                        .is_some_and(|p| p.eq_ignore_ascii_case(&module.win_path))
                    && loader.module_image_info(hmod) == module.image_info
            })
    }

    fn is_valid_callback(&self, module: &VerifiedModule, proc: usize) -> bool {
        let hmod = module.hmod;
        if proc == 0
            || !self.is_module_live(module)
            || !valid_callback(proc)
            || hmod.checked_add(module.default_input_handler_rva as usize) != Some(proc)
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

    unsafe fn call_handler(
        &self,
        proc: usize,
        hwnd: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        crate::call_guest8(
            proc,
            hwnd as u64,
            msg as u64,
            wparam as u64,
            lparam as u64,
            0,
            0,
            0,
            0,
        ) as LRESULT
    }
}

unsafe fn load_and_pin_handler(backend: &dyn NaturalInputBackend) -> Option<VerifiedHandler> {
    let _preserve_err = LastErrorGuard::capture();
    let module = backend.load_system32_module().ok()?;
    let Some(proc) = backend.resolve_default_input_handler(&module) else {
        backend.release_unpinned(&module);
        return None;
    };
    if !backend.is_valid_callback(&module, proc) || !backend.pin_module(&module) {
        backend.release_unpinned(&module);
        return None;
    }
    if !backend.is_valid_callback(&module, proc) {
        return None;
    }
    Some(VerifiedHandler { module, proc })
}

/// Resolves and caches the process-wide natural input handler once (including
/// miss), holding zero locks across registry/file I/O or DLL initialization.
unsafe fn ensure_loaded(
    cache: &Mutex<CacheState>,
    backend: &dyn NaturalInputBackend,
) -> Option<Arc<VerifiedHandler>> {
    {
        let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            CacheState::Loaded(entry) => return Some(Arc::clone(entry)),
            // DllMain may call us again, including via another thread.
            // Never wait for it or let a competing load pin a second DLL.
            CacheState::Loading | CacheState::Miss => return None,
            CacheState::Unloaded => *state = CacheState::Loading,
        }
    }
    let loaded = load_and_pin_handler(backend).map(Arc::new);
    *cache.lock().unwrap_or_else(|e| e.into_inner()) =
        loaded.clone().map_or(CacheState::Miss, CacheState::Loaded);
    loaded
}

unsafe fn register_handler_impl(
    cache: &Mutex<CacheState>,
    backend: &dyn NaturalInputBackend,
) -> BOOL {
    let Some(handler) = ensure_loaded(cache, backend) else {
        return FALSE;
    };
    if backend.is_valid_callback(&handler.module, handler.proc) {
        TRUE
    } else {
        FALSE
    }
}

unsafe fn invoke_handler(
    cache: &Mutex<CacheState>,
    backend: &dyn NaturalInputBackend,
    hwnd: usize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(_reentry) = ReentryGuard::enter() else {
        return 0;
    };
    let Some(handler) = ensure_loaded(cache, backend) else {
        return 0;
    };
    // Revalidate live module identity and guest callback target immediately
    // before entering guest code, with zero locks held.
    if !backend.is_valid_callback(&handler.module, handler.proc) {
        return 0;
    }
    backend.call_handler(handler.proc, hwnd, msg, wparam, lparam)
}

fn gesture_same_thread_parent(hwnd: usize) -> Option<usize> {
    let w = window::get(hwnd)?;
    let (style, parent) = {
        let d = w.data();
        (d.style, d.parent)
    };
    // Retail 0x12165: `(*(BYTE*)(pwnd + 0x1f) & 0xC0) == 0x40` ->
    // WS_CHILD set and WS_POPUP clear.
    if (style & (ws::CHILD | ws::POPUP)) != ws::CHILD
        || parent == 0
        || parent == hwnd
        || parent == window::DESKTOP_HWND
    {
        return None;
    }
    let parent_w = window::get(parent)?;
    (parent_w.tid == thread_id()).then_some(parent)
}

unsafe fn close_gesture_preserving_error(lparam: LPARAM) {
    if lparam == 0 {
        return;
    }
    let saved = last_error();
    if input::touch::CloseGestureInfoHandle(lparam as usize) == FALSE {
        set_last_error(saved);
    }
}

unsafe fn dispatch_impl(
    cache: &Mutex<CacheState>,
    backend: &dyn NaturalInputBackend,
    hwnd: usize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    match msg {
        // Retail 0x12165..0x1221c (call site 0x12209):
        // Pure child windows bubble WM_GESTURE to a same-thread parent first;
        // otherwise invoke DefaultInputHandler while HGESTUREINFO is live,
        // close the gesture handle afterwards, and propagate the LRESULT.
        WM_GESTURE => {
            if let Some(parent) = gesture_same_thread_parent(hwnd) {
                let Some(_reentry) = ReentryGuard::enter() else {
                    return Some(0);
                };
                return Some(message::send_message(parent, WM_GESTURE, wparam, lparam));
            }
            let result = invoke_handler(cache, backend, hwnd, WM_GESTURE, wparam, lparam);
            close_gesture_preserving_error(lparam);
            Some(result)
        }
        // Retail 0x11fa1..0x11fc9 (call site 0x11fc4):
        // Mouse pointer ID 1 (LOWORD(wParam) == 1) skips the natural input
        // handler without lazy-loading; all other IDs invoke the handler and
        // discard its return value (returning 0).
        WM_POINTER_INTERNAL_23B
        | WM_POINTER_INTERNAL_23C
        | WM_NCPOINTERUPDATE
        | WM_NCPOINTERDOWN
        | WM_NCPOINTERUP
        | WM_POINTERUPDATE
        | WM_POINTERDOWN
        | WM_POINTERUP
        | WM_POINTERCAPTURECHANGED => {
            if (wparam as u16) != 1 {
                let _ = invoke_handler(cache, backend, hwnd, msg, wparam, lparam);
            }
            Some(0)
        }
        // Retail 0x11fa1 + 0x11fb1 (`(msg - 0x24e) <= 1`):
        // WM_POINTERWHEEL and WM_POINTERHWHEEL unconditionally bypass
        // CallNaturalInputHandler without lazy-loading and return 0.
        WM_POINTERWHEEL | WM_POINTERHWHEEL => Some(0),
        // Retail 0x11fba..0x11fc9 (call site 0x11fc4):
        // Enters CallNaturalInputHandler directly (bypassing the
        // LOWORD(wParam) == 1 mouse-pointer filter) and returns 0.
        WM_NATURAL_INPUT_2CD => {
            let _ = invoke_handler(cache, backend, hwnd, msg, wparam, lparam);
            Some(0)
        }
        _ => None,
    }
}

/// `user32.dll` ordinal `#2518` (unnamed; retail RVA `0x4cd10`):
/// `BOOL WINAPI RegisterNaturalInputHandler(void)`.
pub(super) unsafe extern "win64" fn register_handler() -> BOOL {
    register_handler_impl(&HANDLER_CACHE, &RuntimeBackend)
}

/// `DefWindowProc` integration entry point for retail `RealDefWindowProcWorker`
/// call sites `0x12209` (`WM_GESTURE`) and `0x11fc4` (pointer / `0x02CD`
/// messages). Returns `Some(lresult)` when handled, or `None` for all other
/// messages.
pub(super) unsafe fn dispatch(
    hwnd: usize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    dispatch_impl(&HANDLER_CACHE, &RuntimeBackend, hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOverridePredefKey, RegSetValueExW,
    };
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};

    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_BINARY: u32 = 3;
    const REG_DWORD: u32 = 4;

    struct ScopedHklmOverride {
        temp_subkey_w: Vec<u16>,
    }

    impl ScopedHklmOverride {
        unsafe fn new(tag: &str) -> Self {
            let name = format!("Natural410Test_{}_{tag}", std::process::id());
            let temp_subkey_w = to_wide_z(&name);
            let mut key: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    temp_subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            assert!(!key.is_null());
            assert_eq!(
                RegOverridePredefKey(HKEY_LOCAL_MACHINE, key),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(key), err::ERROR_SUCCESS);
            Self { temp_subkey_w }
        }

        unsafe fn set_windows_value(&self, ty: u32, raw_bytes: &[u8]) {
            let sub_w = to_wide_z(WINDOWS_REG_SUBKEY);
            let val_w = to_wide_z(NATURAL_INPUT_HANDLER_VALUE);
            let mut key: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    key,
                    val_w.as_ptr(),
                    0,
                    ty,
                    raw_bytes.as_ptr(),
                    raw_bytes.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(key), err::ERROR_SUCCESS);
        }

        unsafe fn delete_windows_value(&self) {
            let sub_w = to_wide_z(WINDOWS_REG_SUBKEY);
            let val_w = to_wide_z(NATURAL_INPUT_HANDLER_VALUE);
            let mut key: HANDLE = null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                sub_w.as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &mut key,
            ) == err::ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(key, val_w.as_ptr());
                let _ = RegCloseKey(key);
            }
        }
    }

    impl Drop for ScopedHklmOverride {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.temp_subkey_w.as_ptr());
            }
        }
    }

    fn build_synthetic_handler_pe(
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

        let secs = opt + opt_size as usize;
        let write_sec =
            |buf: &mut [u8], idx: usize, name: &[u8; 8], rva: u32, raw_off: u32, sec_chars: u32| {
                let s = secs + idx * 40;
                buf[s..s + 8].copy_from_slice(name);
                buf[s + 8..s + 12].copy_from_slice(&0x200u32.to_le_bytes());
                buf[s + 12..s + 16].copy_from_slice(&rva.to_le_bytes());
                buf[s + 16..s + 20].copy_from_slice(&0x200u32.to_le_bytes());
                buf[s + 20..s + 24].copy_from_slice(&raw_off.to_le_bytes());
                buf[s + 36..s + 40].copy_from_slice(&sec_chars.to_le_bytes());
            };
        write_sec(&mut buf, 0, b".text\0\0\0", 0x1000, 0x200, 0x6000_0020);
        write_sec(&mut buf, 1, b".rdata\0\0", 0x2000, 0x400, 0x4000_0040);
        write_sec(&mut buf, 2, b".data\0\0\0", 0x3000, 0x600, 0xC000_0040);
        buf[0x200] = 0xC3;

        if !exports.is_empty() {
            let exp_off = 0x400usize;
            let n = exports.len() as u32;
            let funcs_rva = 0x2040u32;
            let names_rva = 0x2060u32;
            let ords_rva = 0x2080u32;
            let mut str_rva = 0x20A0u32;

            let dll_name_rva = str_rva;
            let dn_off = exp_off + (dll_name_rva - 0x2000) as usize;
            buf[dn_off..dn_off + dll_name.len()].copy_from_slice(dll_name.as_bytes());
            buf[dn_off + dll_name.len()] = 0;
            str_rva += dll_name.len() as u32 + 1;

            buf[exp_off + 12..exp_off + 16].copy_from_slice(&dll_name_rva.to_le_bytes());
            buf[exp_off + 16..exp_off + 20].copy_from_slice(&1u32.to_le_bytes());
            buf[exp_off + 20..exp_off + 24].copy_from_slice(&n.to_le_bytes());
            buf[exp_off + 24..exp_off + 28].copy_from_slice(&n.to_le_bytes());
            buf[exp_off + 28..exp_off + 32].copy_from_slice(&funcs_rva.to_le_bytes());
            buf[exp_off + 32..exp_off + 36].copy_from_slice(&names_rva.to_le_bytes());
            buf[exp_off + 36..exp_off + 40].copy_from_slice(&ords_rva.to_le_bytes());

            for (i, &(name, rva)) in exports.iter().enumerate() {
                let fo = exp_off + (funcs_rva - 0x2000) as usize + i * 4;
                buf[fo..fo + 4].copy_from_slice(&rva.to_le_bytes());
                let no = exp_off + (names_rva - 0x2000) as usize + i * 4;
                buf[no..no + 4].copy_from_slice(&str_rva.to_le_bytes());
                let oo = exp_off + (ords_rva - 0x2000) as usize + i * 2;
                buf[oo..oo + 2].copy_from_slice(&(i as u16).to_le_bytes());
                let so = exp_off + (str_rva - 0x2000) as usize;
                buf[so..so + name.len()].copy_from_slice(name.as_bytes());
                buf[so + name.len()] = 0;
                str_rva += name.len() as u32 + 1;
            }
        }
        buf
    }

    type HandlerFn = unsafe fn(usize, u32, WPARAM, LPARAM) -> LRESULT;

    #[derive(Clone, Copy)]
    enum LoadHook {
        None,
        AssertUnlockedAndReenter(*const Mutex<CacheState>, *const TestBackend),
    }

    unsafe impl Send for LoadHook {}
    unsafe impl Sync for LoadHook {}

    struct TestBackend {
        disk: Mutex<Option<VerifiedModule>>,
        procs: Mutex<HashMap<usize, usize>>,
        live: Mutex<HashMap<usize, ModuleIdentity>>,
        pin_ok: AtomicBool,
        proc_valid: AtomicBool,
        loads: AtomicU32,
        pins: AtomicU32,
        frees: AtomicU32,
        load_hook: Mutex<LoadHook>,
        load_saw_unlocked: AtomicBool,
        load_reenter_register: AtomicU32,
        load_reenter_dispatch: AtomicIsize,
    }

    impl TestBackend {
        fn new() -> Self {
            Self {
                disk: Mutex::new(None),
                procs: Mutex::new(HashMap::new()),
                live: Mutex::new(HashMap::new()),
                pin_ok: AtomicBool::new(true),
                proc_valid: AtomicBool::new(true),
                loads: AtomicU32::new(0),
                pins: AtomicU32::new(0),
                frees: AtomicU32::new(0),
                load_hook: Mutex::new(LoadHook::None),
                load_saw_unlocked: AtomicBool::new(false),
                load_reenter_register: AtomicU32::new(u32::MAX),
                load_reenter_dispatch: AtomicIsize::new(isize::MIN),
            }
        }

        fn set_disk(&self, module: VerifiedModule, proc: Option<usize>) {
            self.live
                .lock()
                .unwrap()
                .insert(module.hmod, module.identity);
            if let Some(p) = proc {
                self.procs.lock().unwrap().insert(module.hmod, p);
            } else {
                self.procs.lock().unwrap().remove(&module.hmod);
            }
            *self.disk.lock().unwrap() = Some(module);
        }

        fn kill_module(&self, hmod: usize) {
            self.live.lock().unwrap().remove(&hmod);
        }
    }

    impl NaturalInputBackend for TestBackend {
        unsafe fn load_system32_module(&self) -> Result<VerifiedModule, u32> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            let hook = *self.load_hook.lock().unwrap();
            if let LoadHook::AssertUnlockedAndReenter(cache_ptr, backend_ptr) = hook {
                let cache = &*cache_ptr;
                let backend = &*backend_ptr;
                self.load_saw_unlocked
                    .store(cache.try_lock().is_ok(), Ordering::SeqCst);
                let reg_res = register_handler_impl(cache, backend) as u32;
                self.load_reenter_register.store(reg_res, Ordering::SeqCst);
                let disp_res =
                    dispatch_impl(cache, backend, 0x100, WM_GESTURE, 0, 0).unwrap_or(-99);
                self.load_reenter_dispatch.store(disp_res, Ordering::SeqCst);
            }
            let Some(module) = self.disk.lock().unwrap().clone() else {
                return Err(err::ERROR_MOD_NOT_FOUND);
            };
            self.live
                .lock()
                .unwrap()
                .insert(module.hmod, module.identity);
            Ok(module)
        }

        fn resolve_default_input_handler(&self, module: &VerifiedModule) -> Option<usize> {
            self.is_module_live(module)
                .then(|| self.procs.lock().unwrap().get(&module.hmod).copied())
                .flatten()
        }

        fn pin_module(&self, module: &VerifiedModule) -> bool {
            if self.is_module_live(module) && self.pin_ok.load(Ordering::SeqCst) {
                self.pins.fetch_add(1, Ordering::SeqCst);
                true
            } else {
                false
            }
        }

        fn release_unpinned(&self, module: &VerifiedModule) {
            if self.is_module_live(module) {
                self.frees.fetch_add(1, Ordering::SeqCst);
                self.live.lock().unwrap().remove(&module.hmod);
            }
        }

        fn is_module_live(&self, module: &VerifiedModule) -> bool {
            self.live.lock().unwrap().get(&module.hmod).copied() == Some(module.identity)
        }

        fn is_valid_callback(&self, module: &VerifiedModule, proc: usize) -> bool {
            proc != 0 && self.is_module_live(module) && self.proc_valid.load(Ordering::SeqCst)
        }

        unsafe fn call_handler(
            &self,
            proc: usize,
            hwnd: usize,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            let f: HandlerFn = std::mem::transmute(proc);
            f(hwnd, msg, wparam, lparam)
        }
    }

    fn sample_module(hmod: usize, tag: u8) -> VerifiedModule {
        VerifiedModule {
            hmod,
            win_path: r"C:\Windows\system32\custom_natural.dll".to_string(),
            identity: (tag.into(), hmod as u64),
            image_info: Some((0x4000, hmod + 0x1000)),
            default_input_handler_rva: 0x1060,
        }
    }

    static CB_CALLS: Mutex<Vec<(usize, u32, WPARAM, LPARAM)>> = Mutex::new(Vec::new());
    static CB_RET: AtomicIsize = AtomicIsize::new(0);
    static CB_CACHE_PTR: AtomicUsize = AtomicUsize::new(0);
    static CB_BACKEND_PTR: AtomicUsize = AtomicUsize::new(0);
    static CB_SAW_UNLOCKED: AtomicBool = AtomicBool::new(false);
    static CB_REENTER_LIMIT_HIT: AtomicBool = AtomicBool::new(false);
    static CB_GESTURE_INFO_OK: AtomicBool = AtomicBool::new(false);

    unsafe fn mock_record_handler(
        hwnd: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        CB_CALLS.lock().unwrap().push((hwnd, msg, wparam, lparam));
        CB_RET.load(Ordering::SeqCst)
    }

    unsafe fn mock_lock_and_reenter_handler(
        hwnd: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let cache = &*(CB_CACHE_PTR.load(Ordering::SeqCst) as *const Mutex<CacheState>);
        let backend = &*(CB_BACKEND_PTR.load(Ordering::SeqCst) as *const TestBackend);
        if cache.try_lock().is_ok() {
            CB_SAW_UNLOCKED.store(true, Ordering::SeqCst);
        }
        CB_CALLS.lock().unwrap().push((hwnd, msg, wparam, lparam));
        let nested = dispatch_impl(cache, backend, hwnd, msg, wparam + 1, lparam).unwrap_or(-1);
        if nested == 0 {
            CB_REENTER_LIMIT_HIT.store(true, Ordering::SeqCst);
        }
        77
    }

    unsafe fn mock_gesture_inspector_handler(
        hwnd: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        CB_CALLS.lock().unwrap().push((hwnd, msg, wparam, lparam));
        let mut raw = [0u8; 58];
        let ptr = raw.as_mut_ptr().add(1);
        ptr.cast::<u32>().write_unaligned(56);
        let ok = input::touch::GetGestureInfo(lparam as usize, ptr) == TRUE;
        CB_GESTURE_INFO_OK.store(ok, Ordering::SeqCst);
        0x55AA_1234isize
    }

    #[test]
    fn plain_dll_filename_validation() {
        assert!(is_valid_plain_dll_filename("ninput.dll"));
        assert!(is_valid_plain_dll_filename("My_Handler-1.DLL"));
        assert!(is_valid_plain_dll_filename("a.b.dll"));

        for bad in [
            "",
            ".dll",
            "ninput",
            "ninput.exe",
            "ninput.dll ",
            " ninput.dll",
            "ninput.dll.",
            "ninput..dll",
            r"sub\ninput.dll",
            "sub/ninput.dll",
            r"C:\Windows\System32\ninput.dll",
            r"\\server\share\ninput.dll",
            "ninput.dll:stream",
            "../ninput.dll",
            "..",
            ".",
            "nin*put.dll",
            "nin?put.dll",
            "nin\x01put.dll",
            "CON.dll",
            "NUL.DLL",
            "COM1.dll",
            "lpt².any.dll",
            "AUX .dll",
            ".hidden.dll",
            "user32.dll",
            "USER32.DLL",
            "éé.x",
        ] {
            assert!(
                !is_valid_plain_dll_filename(bad),
                "expected invalid plain DLL filename: {bad:?}"
            );
        }
    }

    #[test]
    fn registry_query_parses_reg_sz_and_rejects_bad_types_and_missing() {
        let _serial = super::super::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hklm = ScopedHklmOverride::new("reg");

            // Missing key -> None.
            assert_eq!(query_registry_handler_filename(), None);

            // REG_SZ with trailing NUL -> valid plain filename.
            let wide_z = to_wide_z("my_natural.dll");
            let bytes_z: Vec<u8> = wide_z.iter().flat_map(|u| u.to_le_bytes()).collect();
            hklm.set_windows_value(REG_SZ, &bytes_z);
            assert_eq!(
                query_registry_handler_filename().as_deref(),
                Some("my_natural.dll")
            );

            // REG_SZ without trailing NUL -> still valid.
            let wide_no_z: Vec<u16> = "no_nul.DLL".encode_utf16().collect();
            let bytes_no_z: Vec<u8> = wide_no_z.iter().flat_map(|u| u.to_le_bytes()).collect();
            hklm.set_windows_value(REG_SZ, &bytes_no_z);
            assert_eq!(
                query_registry_handler_filename().as_deref(),
                Some("no_nul.DLL")
            );

            // Path traversal or full path in REG_SZ -> rejected.
            let evil_w = to_wide_z(r"..\evil.dll");
            let evil_b: Vec<u8> = evil_w.iter().flat_map(|u| u.to_le_bytes()).collect();
            hklm.set_windows_value(REG_SZ, &evil_b);
            assert_eq!(query_registry_handler_filename(), None);

            // Self-recursive user32.dll -> rejected.
            let u32_w = to_wide_z("user32.dll");
            let u32_b: Vec<u8> = u32_w.iter().flat_map(|u| u.to_le_bytes()).collect();
            hklm.set_windows_value(REG_SZ, &u32_b);
            assert_eq!(query_registry_handler_filename(), None);

            // Wrong registry value types -> rejected.
            hklm.set_windows_value(REG_EXPAND_SZ, &bytes_z);
            assert_eq!(query_registry_handler_filename(), None);
            hklm.set_windows_value(REG_BINARY, &bytes_z);
            assert_eq!(query_registry_handler_filename(), None);
            hklm.set_windows_value(REG_DWORD, &1u32.to_le_bytes());
            assert_eq!(query_registry_handler_filename(), None);

            // Odd byte length -> rejected.
            hklm.set_windows_value(REG_SZ, &[b'a', 0, b'b']);
            assert_eq!(query_registry_handler_filename(), None);

            // Unpaired UTF-16 surrogate -> rejected.
            let bad_utf16: Vec<u8> = [
                0xD800u16,
                b'.' as u16,
                b'd' as u16,
                b'l' as u16,
                b'l' as u16,
                0,
            ]
            .iter()
            .flat_map(|u| u.to_le_bytes())
            .collect();
            hklm.set_windows_value(REG_SZ, &bad_utf16);
            assert_eq!(query_registry_handler_filename(), None);

            // Deleted value -> None.
            hklm.delete_windows_value();
            assert_eq!(query_registry_handler_filename(), None);
        }
    }

    #[test]
    fn pe_and_system32_pinning_guards() {
        let valid = build_synthetic_handler_pe(
            true,
            true,
            "myinput.dll",
            &[("DefaultInputHandler", 0x1060)],
        );
        assert_eq!(inspect_handler_pe_bytes(&valid), Ok(0x1060));

        let x86 = build_synthetic_handler_pe(
            false,
            true,
            "myinput.dll",
            &[("DefaultInputHandler", 0x1060)],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&x86),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        let non_dll = build_synthetic_handler_pe(
            true,
            false,
            "myinput.dll",
            &[("DefaultInputHandler", 0x1060)],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&non_dll),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        let self_copy = build_synthetic_handler_pe(
            true,
            true,
            "user32.dll",
            &[("DefaultInputHandler", 0x1060)],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&self_copy),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        let forwarder = build_synthetic_handler_pe(
            true,
            true,
            "myinput.dll",
            &[("DefaultInputHandler", 0x2080)],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&forwarder),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let non_exec = build_synthetic_handler_pe(
            true,
            true,
            "myinput.dll",
            &[("DefaultInputHandler", 0x3010)],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&non_exec),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let wrong_case = build_synthetic_handler_pe(
            true,
            true,
            "myinput.dll",
            &[("defaultinputhandler", 0x1060)],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&wrong_case),
            Err(err::ERROR_PROC_NOT_FOUND)
        );

        let dup = build_synthetic_handler_pe(
            true,
            true,
            "myinput.dll",
            &[
                ("DefaultInputHandler", 0x1060),
                ("DefaultInputHandler", 0x1080),
            ],
        );
        assert_eq!(
            inspect_handler_pe_bytes(&dup),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );

        unsafe {
            let mount = crate::path::tests::temp_mount(r"C:\Natural410Test");
            let sys_dir = mount.root.join("System32");
            let app_dir = mount.root.join("App");
            std::fs::create_dir_all(&sys_dir).unwrap();
            std::fs::create_dir_all(&app_dir).unwrap();

            // DLL only in App dir is ignored when inspecting System32.
            std::fs::write(app_dir.join("myinput.dll"), &valid).unwrap();
            assert_eq!(
                pin_and_inspect_handler_in_dir(r"C:\Natural410Test\System32", "myinput.dll").err(),
                Some(err::ERROR_MOD_NOT_FOUND)
            );

            // Symlink inside System32 pointing outside is rejected.
            std::os::unix::fs::symlink(app_dir.join("myinput.dll"), sys_dir.join("myinput.dll"))
                .unwrap();
            assert_eq!(
                pin_and_inspect_handler_in_dir(r"C:\Natural410Test\System32", "myinput.dll").err(),
                Some(err::ERROR_ACCESS_DENIED)
            );
            std::fs::remove_file(sys_dir.join("myinput.dll")).unwrap();

            // The verified loader receives exactly the inspected image.
            std::fs::write(sys_dir.join("myinput.dll"), &valid).unwrap();
            let inspected =
                pin_and_inspect_handler_in_dir(r"C:\Natural410Test\System32", "myinput.dll")
                    .unwrap();
            assert_eq!(inspected.default_input_handler_rva, 0x1060);
            assert_eq!(inspected.bytes, valid);
        }
    }

    #[test]
    fn cache_once_including_miss_and_pinning() {
        let _serial = super::super::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Miss is cached once: later appearance on disk does not reload.
            let cache_miss = Mutex::new(CacheState::Unloaded);
            let backend = TestBackend::new();
            assert_eq!(register_handler_impl(&cache_miss, &backend), FALSE);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            backend.set_disk(
                sample_module(0x1000_0000, 1),
                Some(mock_record_handler as *const () as usize),
            );
            assert_eq!(register_handler_impl(&cache_miss, &backend), FALSE);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);
            assert_eq!(
                dispatch_impl(&cache_miss, &backend, 0x10, WM_POINTERDOWN, 2, 0),
                Some(0)
            );
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            // 2. Missing DefaultInputHandler export frees unpinned DLL and caches Miss.
            let cache_noexp = Mutex::new(CacheState::Unloaded);
            let backend_noexp = TestBackend::new();
            backend_noexp.set_disk(sample_module(0x2000_0000, 2), None);
            assert_eq!(register_handler_impl(&cache_noexp, &backend_noexp), FALSE);
            assert_eq!(backend_noexp.loads.load(Ordering::SeqCst), 1);
            assert_eq!(backend_noexp.pins.load(Ordering::SeqCst), 0);
            assert_eq!(backend_noexp.frees.load(Ordering::SeqCst), 1);
            assert_eq!(register_handler_impl(&cache_noexp, &backend_noexp), FALSE);
            assert_eq!(backend_noexp.loads.load(Ordering::SeqCst), 1);

            // 3. Pin failure frees unpinned DLL and caches Miss.
            let cache_nopin = Mutex::new(CacheState::Unloaded);
            let backend_nopin = TestBackend::new();
            backend_nopin.pin_ok.store(false, Ordering::SeqCst);
            backend_nopin.set_disk(
                sample_module(0x3000_0000, 3),
                Some(mock_record_handler as *const () as usize),
            );
            assert_eq!(register_handler_impl(&cache_nopin, &backend_nopin), FALSE);
            assert_eq!(backend_nopin.loads.load(Ordering::SeqCst), 1);
            assert_eq!(backend_nopin.pins.load(Ordering::SeqCst), 0);
            assert_eq!(backend_nopin.frees.load(Ordering::SeqCst), 1);

            // 4. Successful load pins once and caches forever.
            let cache_ok = Mutex::new(CacheState::Unloaded);
            let backend_ok = TestBackend::new();
            backend_ok.set_disk(
                sample_module(0x4000_0000, 4),
                Some(mock_record_handler as *const () as usize),
            );
            assert_eq!(register_handler_impl(&cache_ok, &backend_ok), TRUE);
            assert_eq!(register_handler_impl(&cache_ok, &backend_ok), TRUE);
            assert_eq!(backend_ok.loads.load(Ordering::SeqCst), 1);
            assert_eq!(backend_ok.pins.load(Ordering::SeqCst), 1);
            assert_eq!(backend_ok.frees.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn dispatch_message_filters_and_return_semantics() {
        let _serial = super::super::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            CB_CALLS.lock().unwrap().clear();
            CB_RET.store(-42, Ordering::SeqCst);

            // Filtered messages and non-natural messages must NOT trigger lazy load.
            let lazy_cache = Mutex::new(CacheState::Unloaded);
            let backend = TestBackend::new();
            backend.set_disk(
                sample_module(0x5000_0000, 5),
                Some(mock_record_handler as *const () as usize),
            );

            for msg in [
                WM_POINTER_INTERNAL_23B,
                WM_POINTER_INTERNAL_23C,
                WM_NCPOINTERUPDATE,
                WM_NCPOINTERDOWN,
                WM_NCPOINTERUP,
                WM_POINTERUPDATE,
                WM_POINTERDOWN,
                WM_POINTERUP,
                WM_POINTERCAPTURECHANGED,
            ] {
                assert_eq!(
                    dispatch_impl(&lazy_cache, &backend, 0x111, msg, 0xABCD_0001, 0x222),
                    Some(0)
                );
            }
            for wheel in [WM_POINTERWHEEL, WM_POINTERHWHEEL] {
                assert_eq!(
                    dispatch_impl(&lazy_cache, &backend, 0x111, wheel, 0x0002, 0x222),
                    Some(0)
                );
            }
            for ignored in [0x0240u32, 0x0249, 0x024A, 0x024B, 0x024D, 0x0200] {
                assert_eq!(
                    dispatch_impl(&lazy_cache, &backend, 0x111, ignored, 2, 0x222),
                    None
                );
            }
            assert_eq!(backend.loads.load(Ordering::SeqCst), 0);
            assert!(CB_CALLS.lock().unwrap().is_empty());

            // Non-mouse pointer IDs invoke handler and discard non-zero LRESULT -> Some(0).
            for msg in [
                WM_POINTER_INTERNAL_23B,
                WM_POINTER_INTERNAL_23C,
                WM_NCPOINTERUPDATE,
                WM_NCPOINTERDOWN,
                WM_NCPOINTERUP,
                WM_POINTERUPDATE,
                WM_POINTERDOWN,
                WM_POINTERUP,
                WM_POINTERCAPTURECHANGED,
            ] {
                assert_eq!(
                    dispatch_impl(&lazy_cache, &backend, 0x222, msg, 0x0001_0002, -9),
                    Some(0)
                );
            }
            // 0x02CD bypasses LOWORD(wParam) == 1 filter and still discards LRESULT -> Some(0).
            assert_eq!(
                dispatch_impl(&lazy_cache, &backend, 0x333, WM_NATURAL_INPUT_2CD, 1, 0x99),
                Some(0)
            );
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            // WM_GESTURE (0x0119) propagates full signed 64-bit LRESULT.
            assert_eq!(
                dispatch_impl(&lazy_cache, &backend, 0x444, WM_GESTURE, 4, 0),
                Some(-42)
            );
            CB_RET.store(0x1234_5678_9ABCisize, Ordering::SeqCst);
            assert_eq!(
                dispatch_impl(&lazy_cache, &backend, 0x444, WM_GESTURE, 5, 0),
                Some(0x1234_5678_9ABCisize)
            );

            let calls = CB_CALLS.lock().unwrap();
            assert_eq!(calls.len(), 12);
            assert_eq!(calls[9], (0x333, WM_NATURAL_INPUT_2CD, 1, 0x99));
            assert_eq!(calls[10], (0x444, WM_GESTURE, 4, 0));
            assert_eq!(calls[11], (0x444, WM_GESTURE, 5, 0));
        }
    }

    #[test]
    fn live_module_validation_reentrancy_and_no_locks_during_callbacks() {
        let _serial = super::super::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            CB_CALLS.lock().unwrap().clear();
            CB_SAW_UNLOCKED.store(false, Ordering::SeqCst);
            CB_REENTER_LIMIT_HIT.store(false, Ordering::SeqCst);

            let cache = Mutex::new(CacheState::Unloaded);
            let backend = TestBackend::new();
            let module = sample_module(0x6000_0000, 6);
            backend.set_disk(
                module.clone(),
                Some(mock_lock_and_reenter_handler as *const () as usize),
            );
            *backend.load_hook.lock().unwrap() =
                LoadHook::AssertUnlockedAndReenter(&cache as *const _, &backend as *const _);

            // Initial load runs unlocked; reentrant calls during DllMain neither
            // recurse nor poison the cache with Miss.
            assert_eq!(register_handler_impl(&cache, &backend), TRUE);
            assert!(backend.load_saw_unlocked.load(Ordering::SeqCst));
            assert_eq!(
                backend.load_reenter_register.load(Ordering::SeqCst),
                FALSE as u32
            );
            assert_eq!(backend.load_reenter_dispatch.load(Ordering::SeqCst), 0);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            // Callback runs unlocked and bounded reentrancy stops cleanly at MAX_REENTRY_DEPTH.
            CB_CACHE_PTR.store(&cache as *const _ as usize, Ordering::SeqCst);
            CB_BACKEND_PTR.store(&backend as *const _ as usize, Ordering::SeqCst);
            assert_eq!(
                dispatch_impl(&cache, &backend, 0x555, WM_GESTURE, 0, 0),
                Some(77)
            );
            assert!(CB_SAW_UNLOCKED.load(Ordering::SeqCst));
            assert!(CB_REENTER_LIMIT_HIT.load(Ordering::SeqCst));
            assert_eq!(CB_CALLS.lock().unwrap().len(), MAX_REENTRY_DEPTH as usize);

            // Live-module invalidation blocks both register_handler and dispatch.
            CB_CALLS.lock().unwrap().clear();
            backend.kill_module(module.hmod);
            assert_eq!(register_handler_impl(&cache, &backend), FALSE);
            assert_eq!(
                dispatch_impl(&cache, &backend, 0x555, WM_GESTURE, 0, 0),
                Some(0)
            );
            assert!(CB_CALLS.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn wm_gesture_keeps_handle_live_during_callback_closes_after_and_preserves_last_error() {
        let _serial = super::super::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = to_wide_z("Natural410GestureTest");
            let wc = super::super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = super::super::class::RegisterClassExW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                100,
                100,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            let mut gi = [0u8; 56];
            gi[0..4].copy_from_slice(&56u32.to_le_bytes());
            gi[4..8].copy_from_slice(&1u32.to_le_bytes());
            gi[8..12].copy_from_slice(&4u32.to_le_bytes());
            gi[16..24].copy_from_slice(&(hwnd as usize as u64).to_le_bytes());
            assert_eq!(
                input::touch::inject_gesture_packet(hwnd as usize, thread_id(), &gi, &[]),
                Ok(())
            );

            let mut msg = std::mem::zeroed::<super::super::MSG>();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_GESTURE, WM_GESTURE, 1),
                TRUE
            );
            assert_ne!(msg.lparam, 0);

            CB_CALLS.lock().unwrap().clear();
            CB_GESTURE_INFO_OK.store(false, Ordering::SeqCst);
            let cache = Mutex::new(CacheState::Unloaded);
            let backend = TestBackend::new();
            backend.set_disk(
                sample_module(0x7000_0000, 7),
                Some(mock_gesture_inspector_handler as *const () as usize),
            );

            set_last_error(0x1357);
            let res = dispatch_impl(
                &cache,
                &backend,
                hwnd as usize,
                WM_GESTURE,
                msg.wparam,
                msg.lparam,
            );
            assert_eq!(res, Some(0x55AA_1234isize));
            assert!(CB_GESTURE_INFO_OK.load(Ordering::SeqCst));
            assert_eq!(last_error(), 0x1357);
            // Gesture handle was closed after the callback returned.
            assert_eq!(
                input::touch::CloseGestureInfoHandle(msg.lparam as usize),
                FALSE
            );

            // Miss path also preserves TEB.LastErrorValue.
            let miss_cache = Mutex::new(CacheState::Unloaded);
            let miss_backend = TestBackend::new();
            set_last_error(0x2468);
            assert_eq!(
                dispatch_impl(
                    &miss_cache,
                    &miss_backend,
                    hwnd as usize,
                    WM_GESTURE,
                    4,
                    0xDEAD
                ),
                Some(0)
            );
            assert_eq!(last_error(), 0x2468);

            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }
}
