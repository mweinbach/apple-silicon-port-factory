//! ClickOnce / `dfshim.dll` forwarding exports in `mscorwks.dll`:
//! - `GetUserStore` (ord 88, RVA `0x2b99b0`)
//! - `GetUserStateManager` (ord 87, RVA `0x2b9a60`)
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE/CodeView/RSDS PDB symbol mapping and
//! `llvm-objdump -d` against official Microsoft x64 retail `mscorwks.dll`
//! (MSDL key `573D296C9a0000`, SHA-256
//! `06e118566b34819468ddb6a22fc6d3a18f00c4869f327f70dae3e199217340c8`,
//! ImageBase `0x6427f330000`) and its exact matching `mscorwks.pdb`
//! (RSDS `DBCD73636E5A403FB48DEA81E91ABDCF1`):
//!
//! - `GetUserStore` (ord 88, RVA `0x2b99b0`, PDB `0001:2853296`) and
//!   `GetUserStateManager` (ord 87, RVA `0x2b9a60`, PDB `0001:2853472`) share
//!   the exact Win64 ABI:
//!   `HRESULT STDAPICALLTYPE (DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`
//!   with register widths verified directly in the disassembly:
//!   - `rcx`: 32-bit `DWORD dwFlags` (`movl %ecx, %ebp` / `movl %ebp, %ecx`)
//!   - `rdx`: 64-bit `HANDLE hToken` (`movq %rdx, %rsi` / `movq %rsi, %rdx`)
//!   - `r8`:  64-bit `REFIID riid` (`movq %r8, %rdi` / `movq %rdi, %r8`)
//!   - `r9`:  64-bit `IUnknown **ppv` (`movq %r9, %rbx` / `movq %rbx, %r9`)
//!   - `eax`: 32-bit `HRESULT`
//! - Both functions share a single process-wide pinned `HMODULE` slot at RVA
//!   `0x8d5e48` (`.data+0xfe48`, only referenced by the five `dfshim.dll`
//!   forwarders):
//!   - If NULL, calls `LoadLibraryA("dfshim.dll")` (RVA `0x2100`, IAT `0x1800`)
//!     and installs the handle via `lock cmpxchgq` (CAS from NULL); a losing
//!     thread frees its duplicate handle via `FreeLibrary` (IAT `0x1468`).
//!   - Resolves `"GetUserStore"` (RVA `0x2110`) or `"GetUserStateManager"`
//!     (RVA `0x2120`) via `GetProcAddress` (IAT `0x1348`).
//!   - Unlike `ParseManifest` (`0x2b9b10`), neither `GetUserStore` nor
//!     `GetUserStateManager` falls back to `GetUserStoreInternal` /
//!     `GetUserStateManagerInternal`. On load or lookup failure, retail calls
//!     `GetLastError` (IAT `0x1430`) and returns `HRESULT_FROM_WIN32(err)`
//!     (`err <= 0 ? err : 0x80070000 | (err & 0xFFFF)`).
//!   - Otherwise forwards `(dwFlags, hToken, riid, ppv)` verbatim and returns
//!     the provider's `HRESULT`.
//!
//! # Scope and containment
//! - Supports strictly real guest-supplied PE32+ AMD64 `dfshim.dll` images
//!   already loaded into the guest process or present in the guest's virtual
//!   DLL search path, exporting an exact, non-forwarder executable entry for
//!   `"GetUserStore"` or `"GetUserStateManager"`.
//! - Rejects synthetic builtins, the main executable, UNC/device paths,
//!   non-PE32+/non-AMD64/non-DLL files, malformed export directories, export
//!   forwarders, and non-executable RVAs. Never loads host libraries, never
//!   writes to the filesystem, and never fabricates COM results.
//! - Uses bounded state (single pinned `Arc<PinnedDfshim>`), checked unaligned
//!   guest memory validation on `riid` and `ppv`, and immediate callback
//!   lifetime revalidation outside all locks before entering guest code.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::sync::{Arc, Mutex};

use crate::com::Guid;
use crate::kernel32::file::{
    guest_dos_target, reserve_file_share, FileShareLease,
};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::{
    dll_search_config, FreeLibrary, LOAD_LIBRARY_SEARCH_APPLICATION_DIR,
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS,
};
use crate::kernel32::sysinfo::{GetSystemDirectoryA, GetWindowsDirectoryA};
use crate::kernel32::threadpool::valid_callback;
use crate::path::{absolute, cwd, device_name, is_unc_path, to_host};
use crate::teb::set_last_error;
use crate::types::{err, E_POINTER, HANDLE, HMODULE, HRESULT};
use crate::unwind::is_validated_guest_callback_target;
use crate::ProcName;

const DFSHIM_DLL: &str = "dfshim.dll";

const MAX_PATH_BYTES: usize = 260;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_PE_EXPORTS: u32 = 65_536;
const MAX_SEARCH_DIRS: usize = 32;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DfshimExport {
    GetUserStore,
    GetUserStateManager,
}

impl DfshimExport {
    const fn name(self) -> &'static str {
        match self {
            Self::GetUserStore => "GetUserStore",
            Self::GetUserStateManager => "GetUserStateManager",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DfshimExports {
    get_user_store_rva: Option<u32>,
    get_user_state_manager_rva: Option<u32>,
}

impl DfshimExports {
    const fn rva_for(self, export: DfshimExport) -> Option<u32> {
        match export {
            DfshimExport::GetUserStore => self.get_user_store_rva,
            DfshimExport::GetUserStateManager => self.get_user_state_manager_rva,
        }
    }
}

struct PinnedDfshim {
    hmod: usize,
    exports: DfshimExports,
    release: fn(usize),
}

impl Drop for PinnedDfshim {
    fn drop(&mut self) {
        (self.release)(self.hmod);
    }
}

trait DfshimBackend {
    /// Locate an already-loaded live guest PE32+ AMD64 `dfshim.dll` in the
    /// process and return a pinned, verified handle + executable export RVAs.
    unsafe fn pin_loaded_dfshim(&self, export: DfshimExport) -> Result<Option<(usize, DfshimExports)>, u32>;
    /// Locate, statically verify, and load a guest-supplied PE32+ AMD64
    /// `dfshim.dll` from the guest DLL search path if it provides `export`.
    unsafe fn load_guest_dfshim(&self, export: DfshimExport) -> Result<(usize, DfshimExports), u32>;
    fn release_fn(&self) -> fn(usize);
    fn is_module_live(&self, hmod: usize) -> bool;
    fn get_proc(&self, hmod: usize, export: DfshimExport) -> Option<usize>;
    fn is_valid_proc(&self, hmod: usize, proc: usize, expected_rva: u32) -> bool;
    unsafe fn call_dfshim(
        &self,
        proc: usize,
        dw_flags: u32,
        h_token: HANDLE,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT;
}

static DFSHIM_CACHE: Mutex<Option<Arc<PinnedDfshim>>> = Mutex::new(None);

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    let signed = code as i32;
    if signed <= 0 {
        signed
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, false).is_none())
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, true).is_none())
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn parent_dir(path: &str) -> Option<&str> {
    let idx = path.rfind(['\\', '/'])?;
    (idx > 0).then_some(&path[..idx])
}

fn is_forbidden_dfshim_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PATH_BYTES
        || trimmed.as_bytes().iter().any(|&b| b == 0 || b < 0x20)
    {
        return true;
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return true;
    }
    !basename(trimmed).eq_ignore_ascii_case(DFSHIM_DLL)
}

unsafe fn get_dir_a(getter: unsafe extern "win64" fn(*mut u8, u32) -> u32) -> Option<String> {
    let mut buf = [0u8; MAX_PATH_BYTES + 1];
    let len = getter(buf.as_mut_ptr(), MAX_PATH_BYTES as u32) as usize;
    if len == 0 || len >= MAX_PATH_BYTES {
        return None;
    }
    std::str::from_utf8(&buf[..len]).ok().map(str::to_string)
}

/// Static PE32+ AMD64 verification for candidate guest `dfshim.dll` images.
///
/// Rejects non-PE32+, non-AMD64, non-DLL images, self-recursive `mscorwks.dll`
/// copies, and malformed export directories. Records exact case-sensitive,
/// non-forwarder executable export RVAs for `GetUserStore` and
/// `GetUserStateManager`.
fn inspect_dfshim_pe_bytes(bytes: &[u8]) -> Option<DfshimExports> {
    let pe = pe_image::Pe::parse(bytes).ok()?;
    if pe.headers.machine != IMAGE_FILE_MACHINE_AMD64
        || !pe.headers.is_dll()
        || !(1..=MAX_PE_SECTIONS).contains(&pe.sections.len())
    {
        return None;
    }
    let dir = pe.headers.dir(0);
    if dir.rva == 0 {
        return Some(DfshimExports::default());
    }
    if dir.size < 40
        || dir
            .rva
            .checked_add(dir.size)
            .is_none_or(|end| end > pe.headers.size_of_image)
    {
        return None;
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
    span(dir.rva, dir.size)?;

    // Reject a renamed mscorwks.dll copy to prevent recursive forwarding.
    let dll_name_rva = pe.u32_at(dir.rva + 12).ok()?;
    if dll_name_rva != 0 {
        let name_off = pe.rva_to_offset(dll_name_rva)?;
        let tail = bytes.get(name_off..)?;
        let name_len = tail.iter().take(256).position(|&b| b == 0)?;
        let raw_name = span(dll_name_rva, name_len as u32 + 1)?;
        if let Ok(dll_name) = std::str::from_utf8(&raw_name[..name_len]) {
            if basename(dll_name).eq_ignore_ascii_case("mscorwks.dll") {
                return None;
            }
        }
    }

    let n_funcs = pe.u32_at(dir.rva + 20).ok()?;
    let n_names = pe.u32_at(dir.rva + 24).ok()?;
    if n_funcs > MAX_PE_EXPORTS || n_names > MAX_PE_EXPORTS {
        return None;
    }
    if n_funcs == 0 || n_names == 0 {
        return Some(DfshimExports::default());
    }
    let functions = pe.u32_at(dir.rva + 28).ok()?;
    let names = pe.u32_at(dir.rva + 32).ok()?;
    let ordinals = pe.u32_at(dir.rva + 36).ok()?;
    span(functions, n_funcs.checked_mul(4)?)?;
    span(names, n_names.checked_mul(4)?)?;
    span(ordinals, n_names.checked_mul(2)?)?;

    let mut out = DfshimExports::default();
    let dir_end = dir.rva + dir.size;
    for i in 0..n_names {
        let ord_idx = pe.u16_at(ordinals + i * 2).ok()? as u32;
        if ord_idx >= n_funcs {
            return None;
        }
        let name_rva = pe.u32_at(names + i * 4).ok()?;
        let name_off = pe.rva_to_offset(name_rva)?;
        let tail = bytes.get(name_off..)?;
        let name_len = tail.iter().take(256).position(|&b| b == 0)?;
        let name_bytes = span(name_rva, name_len as u32 + 1)?;
        let name = &name_bytes[..name_len];
        let slot = match name {
            b"GetUserStore" => &mut out.get_user_store_rva,
            b"GetUserStateManager" => &mut out.get_user_state_manager_rva,
            _ => continue,
        };
        // Reject duplicate export names for the target entry points.
        if slot.is_some() {
            return None;
        }
        let func_rva = pe.u32_at(functions + ord_idx * 4).ok()?;
        // Accept strictly direct, non-forwarder executable code exports.
        if func_rva != 0
            && !(dir.rva..dir_end).contains(&func_rva)
            && span(func_rva, 1).is_some()
            && pe.section_for_rva(func_rva).is_some_and(|sec| sec.is_exec())
        {
            *slot = Some(func_rva);
        }
    }
    Some(out)
}

struct InspectedImage {
    path: String,
    file: std::fs::File,
    _lease: Arc<FileShareLease>,
    identity: (u64, u64),
    bytes: Vec<u8>,
    exports: DfshimExports,
}

unsafe fn pin_and_inspect_dfshim_file(path: &str) -> Result<InspectedImage, u32> {
    let resolved = guest_dos_target(absolute(path));
    if is_forbidden_dfshim_path(&resolved)
        || device_name(&resolved).is_some()
        || is_unc_path(&resolved)
        || !resolved.get(1..3).is_some_and(|s| s == r":\")
        || resolved[3..].contains(':')
    {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }
    let root = crate::path::fixed_mount_root(&resolved)
        .and_then(|p| p.canonicalize().ok()).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let host = to_host(&resolved).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let target = host.canonicalize().map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !target.starts_with(&root) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let before = target.metadata().map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !before.is_file() || !(1..=MAX_PE_INSPECT_BYTES as u64).contains(&before.len()) {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let file = std::fs::File::options().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host).map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let lease = reserve_file_share(file.as_fd(), GENERIC_READ, FILE_SHARE_READ)?;
    let meta = file.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if (meta.dev(), meta.ino(), meta.len()) != (before.dev(), before.ino(), before.len()) {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let mut buf = vec![0u8; meta.len() as usize];
    if file.read_exact_at(&mut buf, 0).is_err() {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let Some(exports) = inspect_dfshim_pe_bytes(&buf) else {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    };
    Ok(InspectedImage {
        path: resolved, file, _lease: lease, identity: (meta.dev(), meta.ino()), bytes: buf, exports,
    })
}

unsafe fn guest_search_dirs(app_dir: Option<&str>) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut push_dir = |dir: &str| {
        let trimmed = dir.trim().trim_end_matches(['\\', '/']);
        if trimmed.is_empty()
            || trimmed.len() > MAX_PATH_BYTES
            || trimmed.starts_with(r"\\")
            || trimmed.starts_with("//")
            || dirs.len() >= MAX_SEARCH_DIRS
        {
            return;
        }
        if !dirs.iter().any(|d: &String| d.eq_ignore_ascii_case(trimmed)) {
            dirs.push(trimmed.to_string());
        }
    };

    let cfg = dll_search_config();
    if let Some(mask) = cfg.default_dirs_mask {
        let effective = if (mask & LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) != 0 {
            mask | LOAD_LIBRARY_SEARCH_APPLICATION_DIR
                | LOAD_LIBRARY_SEARCH_USER_DIRS
                | LOAD_LIBRARY_SEARCH_SYSTEM32
        } else {
            mask
        };
        if (effective & LOAD_LIBRARY_SEARCH_APPLICATION_DIR) != 0 {
            if let Some(d) = app_dir {
                push_dir(d);
            }
        }
        if (effective & LOAD_LIBRARY_SEARCH_USER_DIRS) != 0 {
            for d in cfg.added_dirs.iter().rev() {
                push_dir(d);
            }
            if let Some(Some(ref legacy)) = cfg.legacy_dll_dir {
                push_dir(legacy);
            }
        }
        if (effective & LOAD_LIBRARY_SEARCH_SYSTEM32) != 0 {
            if let Some(sys) = get_dir_a(GetSystemDirectoryA) {
                push_dir(&sys);
            }
        }
        return dirs;
    }

    if let Some(d) = app_dir {
        push_dir(d);
    }
    match &cfg.legacy_dll_dir {
        Some(Some(legacy)) => push_dir(legacy),
        Some(None) => {}
        None => {
            let cur = cwd();
            push_dir(&cur);
        }
    }
    if let Some(sys) = get_dir_a(GetSystemDirectoryA) {
        push_dir(&sys);
    }
    if let Some(win) = get_dir_a(GetWindowsDirectoryA) {
        push_dir(&win);
    }
    dirs
}

struct RuntimeBackend;

fn runtime_free_library(hmod: usize) {
    if hmod != 0 && crate::try_loader().is_some() {
        unsafe {
            let _ = FreeLibrary(hmod as HMODULE);
        }
    }
}

impl DfshimBackend for RuntimeBackend {
    unsafe fn pin_loaded_dfshim(&self, export: DfshimExport) -> Result<Option<(usize, DfshimExports)>, u32> {
        let Some(loader) = crate::try_loader() else {
            return Ok(None);
        };
        let main_exe = loader.get_module_handle(None);
        let is_guest_dfshim = |base: usize| -> bool {
            base != 0
                && (base & 3) == 0
                && main_exe != Some(base)
                && loader.is_module_live(base)
                && !loader.is_builtin_module(base)
                && loader
                    .module_path(Some(base))
                    .is_some_and(|p| basename(&p).eq_ignore_ascii_case(DFSHIM_DLL))
        };

        let mut candidate = loader
            .get_module_handle(Some(DFSHIM_DLL))
            .filter(|&h| is_guest_dfshim(h));
        if candidate.is_none() {
            // If an earlier freed dfshim.dll sits in the loader table ahead of a
            // newly loaded live dfshim.dll, scan loaded_modules for the live one.
            candidate = loader
                .loaded_modules()
                .into_iter()
                .rev()
                .find_map(|(base, _, win_path)| {
                    (basename(&win_path).eq_ignore_ascii_case(DFSHIM_DLL) && is_guest_dfshim(base))
                        .then_some(base)
                });
        }
        let Some(hmod) = candidate else {
            return Ok(None);
        };
        let Some(expected_id) = loader.mapped_image_identity(hmod) else {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        };
        let Some(win_path) = loader.module_path(Some(hmod)) else {
            return Err(err::ERROR_MOD_NOT_FOUND);
        };
        let image = pin_and_inspect_dfshim_file(&win_path)?;
        if image.identity != expected_id {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
        if image.exports.rva_for(export).is_none() {
            return Err(err::ERROR_PROC_NOT_FOUND);
        }
        if cfg!(target_arch = "aarch64") && !crate::has_guest_dispatcher() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let pinned = loader.load_verified_library(&image.path, &image.file, image.bytes)?;
        if pinned != hmod {
            let _ = FreeLibrary(pinned as HMODULE);
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
        Ok(Some((hmod, image.exports)))
    }

    unsafe fn load_guest_dfshim(&self, export: DfshimExport) -> Result<(usize, DfshimExports), u32> {
        let Some(loader) = crate::try_loader() else {
            return Err(err::ERROR_MOD_NOT_FOUND);
        };
        let exe_path = loader.module_path(None);
        let app_dir = exe_path.as_deref().and_then(parent_dir);
        let dirs = guest_search_dirs(app_dir);
        let main_exe = loader.get_module_handle(None);

        for dir in dirs {
            let candidate = format!(r"{dir}\{DFSHIM_DLL}");
            let image = match pin_and_inspect_dfshim_file(&candidate) {
                Ok(v) => v,
                Err(err::ERROR_MOD_NOT_FOUND) => continue,
                Err(code) => return Err(code),
            };
            if image.exports.rva_for(export).is_none() {
                return Err(err::ERROR_PROC_NOT_FOUND);
            }
            if cfg!(target_arch = "aarch64") && !crate::has_guest_dispatcher() {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let hmod = loader.load_verified_library(&image.path, &image.file, image.bytes)?;
            let valid = (hmod & 3) == 0
                && main_exe != Some(hmod)
                && loader.is_module_live(hmod)
                && !loader.is_builtin_module(hmod)
                && loader.mapped_image_identity(hmod) == Some(image.identity);
            if !valid {
                let _ = FreeLibrary(hmod as HMODULE);
                return Err(err::ERROR_MOD_NOT_FOUND);
            }
            return Ok((hmod, image.exports));
        }

        Err(err::ERROR_MOD_NOT_FOUND)
    }

    fn release_fn(&self) -> fn(usize) {
        runtime_free_library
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

    fn get_proc(&self, hmod: usize, export: DfshimExport) -> Option<usize> {
        let loader = crate::try_loader()?;
        if !self.is_module_live(hmod) {
            return None;
        }
        loader.get_proc_address(hmod, ProcName::Name(export.name()))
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

    unsafe fn call_dfshim(
        &self,
        proc: usize,
        dw_flags: u32,
        h_token: HANDLE,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        crate::call_guest8(
            proc,
            dw_flags as u64,
            h_token as usize as u64,
            riid as usize as u64,
            ppv as usize as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT
    }
}

/// Acquire the process-wide pinned `dfshim.dll` handle matching retail
/// `mscorwks.dll` RVA `0x8d5e48` (single-winner CAS pinning; duplicate loses
/// and calls `FreeLibrary` outside all locks).
unsafe fn acquire_dfshim(
    cache: &Mutex<Option<Arc<PinnedDfshim>>>,
    backend: &dyn DfshimBackend,
    export: DfshimExport,
) -> Result<Arc<PinnedDfshim>, u32> {
    let stale_to_drop = {
        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = slot.as_ref() {
            if backend.is_module_live(existing.hmod) {
                return Ok(Arc::clone(existing));
            }
            // Never release a module while another call still holds an Arc.
            if Arc::strong_count(existing) > 1 {
                return Err(err::ERROR_MOD_NOT_FOUND);
            }
            slot.take()
        } else {
            None
        }
    };
    drop(stale_to_drop);

    // Resolve and load outside all locks.
    let (hmod, exports) = match backend.pin_loaded_dfshim(export)? {
        Some(pinned) => pinned,
        None => backend.load_guest_dfshim(export)?,
    };

    let fresh = Arc::new(PinnedDfshim {
        hmod,
        exports,
        release: backend.release_fn(),
    });

    // Single-winner install (mirrors retail lock cmpxchgq + FreeLibrary on loss).
    let (chosen, duplicate_to_drop) = {
        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = slot.as_ref() {
            if backend.is_module_live(existing.hmod) {
                (Arc::clone(existing), Some(fresh))
            } else if Arc::strong_count(existing) > 1 {
                drop(slot);
                drop(fresh);
                return Err(err::ERROR_MOD_NOT_FOUND);
            } else {
                let replaced = slot.replace(Arc::clone(&fresh));
                (fresh, replaced)
            }
        } else {
            *slot = Some(Arc::clone(&fresh));
            (fresh, None)
        }
    };
    drop(duplicate_to_drop);
    Ok(chosen)
}

unsafe fn forward_dfshim(
    cache: &Mutex<Option<Arc<PinnedDfshim>>>,
    backend: &dyn DfshimBackend,
    export: DfshimExport,
    dw_flags: u32,
    h_token: HANDLE,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let pinned = match acquire_dfshim(cache, backend, export) {
        Ok(p) => p,
        Err(code) => {
            set_last_error(code);
            return hresult_from_win32(code);
        }
    };
    let Some(expected_rva) = pinned.exports.rva_for(export) else {
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return hresult_from_win32(err::ERROR_PROC_NOT_FOUND);
    };
    let Some(proc) = backend.get_proc(pinned.hmod, export) else {
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return hresult_from_win32(err::ERROR_PROC_NOT_FOUND);
    };
    if !backend.is_valid_proc(pinned.hmod, proc, expected_rva) {
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return hresult_from_win32(err::ERROR_PROC_NOT_FOUND);
    }
    if (!riid.is_null() && !readable_range(riid as usize, size_of::<Guid>()))
        || (!ppv.is_null() && !writable_range(ppv as usize, size_of::<*mut c_void>()))
    {
        return E_POINTER;
    }
    // Immediate callback lifetime revalidation outside all locks.
    if !backend.is_valid_proc(pinned.hmod, proc, expected_rva) {
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return hresult_from_win32(err::ERROR_PROC_NOT_FOUND);
    }
    backend.call_dfshim(proc, dw_flags, h_token, riid, ppv)
}

/// `STDAPI GetUserStore(DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`
///
/// Corroborated against retail x64 `mscorwks.dll` RVA `0x2b99b0`.
#[allow(non_snake_case)]
pub unsafe extern "win64" fn GetUserStore(
    dw_flags: u32,
    h_token: HANDLE,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    forward_dfshim(
        &DFSHIM_CACHE,
        &RuntimeBackend,
        DfshimExport::GetUserStore,
        dw_flags,
        h_token,
        riid,
        ppv,
    )
}

/// `STDAPI GetUserStateManager(DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`
///
/// Corroborated against retail x64 `mscorwks.dll` RVA `0x2b9a60`.
#[allow(non_snake_case)]
pub unsafe extern "win64" fn GetUserStateManager(
    dw_flags: u32,
    h_token: HANDLE,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    forward_dfshim(
        &DFSHIM_CACHE,
        &RuntimeBackend,
        DfshimExport::GetUserStateManager,
        dw_flags,
        h_token,
        riid,
        ppv,
    )
}

#[cfg(test)]
mod tests {
    use std::ptr;
    use super::*;
    use crate::com::{guid, IID_IUnknown};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::combase::interface::method as validated_com_method;
    use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, FALSE, S_OK};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    const IID_ISTORE: Guid = guid("a5c62f6d-5e3e-4cd9-b345-6b281d7a1d1e");
    const IID_ISTATE_MANAGER: Guid = guid("07662534-750b-4ed5-9cfb-1c5bc5acfd07");
    const IID_BOGUS: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    fn build_synthetic_dfshim_pe(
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

    static TEST_FREES: AtomicU32 = AtomicU32::new(0);
    static TEST_STORE_CALLS: AtomicU32 = AtomicU32::new(0);
    static TEST_STATE_CALLS: AtomicU32 = AtomicU32::new(0);
    static TEST_LAST_TOKEN: AtomicUsize = AtomicUsize::new(0);
    static TEST_REENTER_ARMED: AtomicBool = AtomicBool::new(false);
    static TEST_REENTER_CACHE: AtomicUsize = AtomicUsize::new(0);
    static TEST_REENTER_BACKEND: AtomicUsize = AtomicUsize::new(0);

    fn test_free_library(_hmod: usize) {
        TEST_FREES.fetch_add(1, Ordering::SeqCst);
    }

    // Genuine COM producer: forwards to mscorwks::GetUserStoreInternal.
    unsafe extern "win64" fn mock_dfshim_get_user_store(
        dw_flags: u64,
        h_token: u64,
        riid: u64,
        ppv: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        TEST_STORE_CALLS.fetch_add(1, Ordering::SeqCst);
        if TEST_REENTER_ARMED.swap(false, Ordering::SeqCst) {
            let cache = &*(TEST_REENTER_CACHE.load(Ordering::SeqCst)
                as *const Mutex<Option<Arc<PinnedDfshim>>>);
            let backend = &*(TEST_REENTER_BACKEND.load(Ordering::SeqCst) as *const TestBackend);
            let mut nested_out: *mut c_void = ptr::null_mut();
            let nested = forward_dfshim(
                cache,
                backend,
                DfshimExport::GetUserStateManager,
                0,
                ptr::null_mut(),
                &IID_BOGUS,
                &mut nested_out,
            );
            assert_eq!(nested, E_NOINTERFACE);
        }
        super::super::GetUserStoreInternal(
            dw_flags as u32,
            h_token as usize as HANDLE,
            riid as usize as *const Guid,
            ppv as usize as *mut *mut c_void,
        ) as u32 as u64
    }

    unsafe extern "win64" fn mock_dfshim_get_user_state_manager(
        dw_flags: u64,
        h_token: u64,
        riid: u64,
        ppv: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        TEST_STATE_CALLS.fetch_add(1, Ordering::SeqCst);
        TEST_LAST_TOKEN.store(h_token as usize, Ordering::SeqCst);
        let out = ppv as usize as *mut *mut c_void;
        if out.is_null() {
            return E_POINTER as u32 as u64;
        }
        out.write_unaligned(ptr::null_mut());
        if (dw_flags as u32) != 0 {
            return E_INVALIDARG as u32 as u64;
        }
        if h_token != 0 {
            return E_NOTIMPL as u32 as u64;
        }
        let iid_ptr = riid as usize as *const Guid;
        if iid_ptr.is_null() {
            return E_POINTER as u32 as u64;
        }
        let iid = iid_ptr.read_unaligned();
        if iid != IID_IUnknown && iid != IID_ISTATE_MANAGER {
            return E_NOINTERFACE as u32 as u64;
        }
        // Forward to a real COM object produced by GetUserStoreInternal(IID_IUnknown).
        super::super::GetUserStoreInternal(0, ptr::null_mut(), &IID_IUnknown, out) as u32 as u64
    }

    struct TestBackend {
        loaded: Mutex<Option<(usize, DfshimExports)>>,
        disk: Mutex<Option<(usize, DfshimExports)>>,
        disk_err: AtomicU32,
        procs: Mutex<HashMap<(usize, &'static str), usize>>,
        live: AtomicBool,
        procs_valid: AtomicBool,
        pins: AtomicU32,
        loads: AtomicU32,
    }

    impl TestBackend {
        fn new() -> Self {
            Self {
                loaded: Mutex::new(None),
                disk: Mutex::new(None),
                disk_err: AtomicU32::new(err::ERROR_MOD_NOT_FOUND),
                procs: Mutex::new(HashMap::new()),
                live: AtomicBool::new(true),
                procs_valid: AtomicBool::new(true),
                pins: AtomicU32::new(0),
                loads: AtomicU32::new(0),
            }
        }

        fn set_proc(&self, hmod: usize, name: &'static str, addr: usize) {
            self.procs.lock().unwrap().insert((hmod, name), addr);
        }
    }

    impl DfshimBackend for TestBackend {
        unsafe fn pin_loaded_dfshim(&self, export: DfshimExport) -> Result<Option<(usize, DfshimExports)>, u32> {
            let Some((hmod, exports)) = *self.loaded.lock().unwrap() else {
                return Ok(None);
            };
            if exports.rva_for(export).is_none() {
                return Err(err::ERROR_PROC_NOT_FOUND);
            }
            if hmod == 0 || !self.live.load(Ordering::SeqCst) {
                return Err(err::ERROR_MOD_NOT_FOUND);
            }
            self.pins.fetch_add(1, Ordering::SeqCst);
            Ok(Some((hmod, exports)))
        }

        unsafe fn load_guest_dfshim(
            &self,
            export: DfshimExport,
        ) -> Result<(usize, DfshimExports), u32> {
            let Some((hmod, exports)) = *self.disk.lock().unwrap() else {
                return Err(self.disk_err.load(Ordering::SeqCst));
            };
            if exports.rva_for(export).is_none() {
                return Err(err::ERROR_PROC_NOT_FOUND);
            }
            self.loads.fetch_add(1, Ordering::SeqCst);
            Ok((hmod, exports))
        }

        fn release_fn(&self) -> fn(usize) {
            test_free_library
        }

        fn is_module_live(&self, hmod: usize) -> bool {
            hmod != 0 && self.live.load(Ordering::SeqCst)
        }

        fn get_proc(&self, hmod: usize, export: DfshimExport) -> Option<usize> {
            self.procs
                .lock()
                .unwrap()
                .get(&(hmod, export.name()))
                .copied()
        }

        fn is_valid_proc(&self, hmod: usize, proc: usize, _expected_rva: u32) -> bool {
            proc != 0 && self.is_module_live(hmod) && self.procs_valid.load(Ordering::SeqCst)
        }

        unsafe fn call_dfshim(
            &self,
            proc: usize,
            dw_flags: u32,
            h_token: HANDLE,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            crate::call_guest8(
                proc,
                dw_flags as u64,
                h_token as usize as u64,
                riid as usize as u64,
                ppv as usize as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT
        }
    }

    #[test]
    fn pe_and_path_validation_guards() {
        assert!(is_forbidden_dfshim_path(""));
        assert!(is_forbidden_dfshim_path(r"\\server\share\dfshim.dll"));
        assert!(is_forbidden_dfshim_path("//server/share/dfshim.dll"));
        assert!(is_forbidden_dfshim_path(r"C:\Temp\mscorwks.dll"));
        assert!(is_forbidden_dfshim_path(r"C:\Temp\other.dll"));
        assert!(!is_forbidden_dfshim_path(r"C:\Temp\dfshim.dll"));
        assert!(!is_forbidden_dfshim_path(r"C:\Temp\DFSHIM.DLL"));

        // Valid PE32+ AMD64 DLL exporting both executable functions.
        let valid = build_synthetic_dfshim_pe(
            true,
            true,
            "dfshim.dll",
            &[("GetUserStateManager", 0x1080), ("GetUserStore", 0x1060)],
        );
        assert_eq!(
            inspect_dfshim_pe_bytes(&valid),
            Some(DfshimExports {
                get_user_store_rva: Some(0x1060),
                get_user_state_manager_rva: Some(0x1080),
            })
        );

        // Reject x86 PE32, non-DLL, renamed mscorwks.dll, and corrupt export table.
        let x86 = build_synthetic_dfshim_pe(false, true, "dfshim.dll", &[("GetUserStore", 0x1060)]);
        assert_eq!(inspect_dfshim_pe_bytes(&x86), None);

        let non_dll =
            build_synthetic_dfshim_pe(true, false, "dfshim.dll", &[("GetUserStore", 0x1060)]);
        assert_eq!(inspect_dfshim_pe_bytes(&non_dll), None);

        let self_copy =
            build_synthetic_dfshim_pe(true, true, "mscorwks.dll", &[("GetUserStore", 0x1060)]);
        assert_eq!(inspect_dfshim_pe_bytes(&self_copy), None);

        // Non-executable (.data) and forwarder (inside export dir) exports are ignored -> None.
        let bad_rvas = build_synthetic_dfshim_pe(
            true,
            true,
            "dfshim.dll",
            &[("GetUserStateManager", 0x2080), ("GetUserStore", 0x3010)],
        );
        assert_eq!(
            inspect_dfshim_pe_bytes(&bad_rvas),
            Some(DfshimExports::default())
        );

        // Case-sensitive export matching only.
        let wrong_case = build_synthetic_dfshim_pe(
            true,
            true,
            "dfshim.dll",
            &[("getuserstore", 0x1060), ("getuserstatemanager", 0x1080)],
        );
        assert_eq!(
            inspect_dfshim_pe_bytes(&wrong_case),
            Some(DfshimExports::default())
        );

        // Duplicate target export name rejected as malformed.
        let dup = build_synthetic_dfshim_pe(
            true,
            true,
            "dfshim.dll",
            &[("GetUserStore", 0x1060), ("GetUserStore", 0x1080)],
        );
        assert_eq!(inspect_dfshim_pe_bytes(&dup), None);

        // File pinning helper validates on-disk guest PE cleanly.
        unsafe {
            let mount = crate::path::tests::temp_mount(r"C:\Dfshim381Test");
            std::fs::write(mount.root.join("dfshim.dll"), &valid).unwrap();
            let image = pin_and_inspect_dfshim_file(r"C:\Dfshim381Test\dfshim.dll").unwrap();
            assert_ne!(image.identity, (0, 0));
            assert_eq!(image.exports.get_user_store_rva, Some(0x1060));
            assert_eq!(image.exports.get_user_state_manager_rva, Some(0x1080));
            assert_eq!(image.bytes, valid);
            let link = mount.root.join("link");
            std::fs::create_dir(&link).unwrap();
            std::os::unix::fs::symlink(mount.root.join("dfshim.dll"), link.join("dfshim.dll")).unwrap();
            assert!(pin_and_inspect_dfshim_file(r"C:\Dfshim381Test\link\dfshim.dll").is_err());
        }
    }

    #[test]
    fn forwarding_pinning_com_producer_unaligned_and_guards() {
        unsafe {
            TEST_FREES.store(0, Ordering::SeqCst);
            TEST_STORE_CALLS.store(0, Ordering::SeqCst);
            TEST_STATE_CALLS.store(0, Ordering::SeqCst);
            TEST_LAST_TOKEN.store(0, Ordering::SeqCst);
            TEST_REENTER_ARMED.store(false, Ordering::SeqCst);

            let cache: Mutex<Option<Arc<PinnedDfshim>>> = Mutex::new(None);
            let backend = TestBackend::new();

            // 1. Absent dfshim.dll -> HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND).
            let sentinel = 0xDEAD_BEEFusize as *mut c_void;
            let mut out = sentinel;
            assert_eq!(
                forward_dfshim(
                    &cache,
                    &backend,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    &IID_ISTORE,
                    &mut out,
                ),
                hresult_from_win32(err::ERROR_MOD_NOT_FOUND)
            );
            assert_eq!(out, sentinel);
            assert_eq!(
                forward_dfshim(
                    &cache,
                    &backend,
                    DfshimExport::GetUserStateManager,
                    0,
                    ptr::null_mut(),
                    &IID_ISTATE_MANAGER,
                    &mut out,
                ),
                hresult_from_win32(err::ERROR_MOD_NOT_FOUND)
            );

            // 2. Loaded PE with GetUserStore only -> pins on GetUserStore, returns
            //    ERROR_PROC_NOT_FOUND on GetUserStateManager using the same pinned handle.
            let h_partial = 0x4000_1000usize;
            *backend.loaded.lock().unwrap() = Some((
                h_partial,
                DfshimExports {
                    get_user_store_rva: Some(0x1060),
                    get_user_state_manager_rva: None,
                },
            ));
            backend.set_proc(
                h_partial,
                "GetUserStore",
                mock_dfshim_get_user_store as *const () as usize,
            );

            let mut store_raw: *mut c_void = ptr::null_mut();
            assert_eq!(
                forward_dfshim(
                    &cache,
                    &backend,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    &IID_ISTORE,
                    &mut store_raw,
                ),
                S_OK
            );
            assert!(!store_raw.is_null());
            assert_eq!(backend.pins.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_STORE_CALLS.load(Ordering::SeqCst), 1);

            // Verify genuine IStore COM object produced via GetUserStoreInternal.
            let release_fn = validated_com_method(store_raw, 2).unwrap();
            let query_change_id_fn = validated_com_method(store_raw, 13).unwrap();
            let mut change_id: u64 = 0;
            assert_eq!(
                crate::call_guest8(
                    query_change_id_fn,
                    store_raw as u64,
                    0,
                    &mut change_id as *mut u64 as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                E_NOTIMPL
            );
            assert_eq!(
                crate::call_guest8(release_fn, store_raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32,
                0
            );

            // Missing GetUserStateManager on pinned partial module -> 0x8007007F.
            assert_eq!(
                forward_dfshim(
                    &cache,
                    &backend,
                    DfshimExport::GetUserStateManager,
                    0,
                    ptr::null_mut(),
                    &IID_ISTATE_MANAGER,
                    &mut out,
                ),
                hresult_from_win32(err::ERROR_PROC_NOT_FOUND)
            );
            assert_eq!(backend.pins.load(Ordering::SeqCst), 1);

            // 3. Fresh cache with both exports: unaligned inputs, guard pages, re-entrancy.
            let cache2: Mutex<Option<Arc<PinnedDfshim>>> = Mutex::new(None);
            let backend2 = TestBackend::new();
            let h_full = 0x5000_2000usize;
            *backend2.disk.lock().unwrap() = Some((
                h_full,
                DfshimExports {
                    get_user_store_rva: Some(0x1060),
                    get_user_state_manager_rva: Some(0x1080),
                },
            ));
            backend2.set_proc(
                h_full,
                "GetUserStore",
                mock_dfshim_get_user_store as *const () as usize,
            );
            backend2.set_proc(
                h_full,
                "GetUserStateManager",
                mock_dfshim_get_user_state_manager as *const () as usize,
            );

            // Unaligned riid and ppv round-trip.
            let mut raw_guid = [0u8; 32];
            let mut raw_out = [0u8; 16];
            let unaligned_riid = raw_guid.as_mut_ptr().add(1).cast::<Guid>();
            let unaligned_ppv = raw_out.as_mut_ptr().add(3).cast::<*mut c_void>();
            unaligned_riid.write_unaligned(IID_ISTORE);
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    unaligned_riid,
                    unaligned_ppv,
                ),
                S_OK
            );
            let got_store = unaligned_ppv.read_unaligned();
            assert!(!got_store.is_null());
            let rel = validated_com_method(got_store, 2).unwrap();
            assert_eq!(crate::call_guest8(rel, got_store as u64, 0, 0, 0, 0, 0, 0, 0) as u32, 0);
            assert_eq!(backend2.loads.load(Ordering::SeqCst), 1);

            // Shared pinned handle serves GetUserStateManager with zero extra loads.
            unaligned_riid.write_unaligned(IID_ISTATE_MANAGER);
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStateManager,
                    0,
                    ptr::null_mut(),
                    unaligned_riid,
                    unaligned_ppv,
                ),
                S_OK
            );
            let got_mgr = unaligned_ppv.read_unaligned();
            assert!(!got_mgr.is_null());
            let rel_mgr = validated_com_method(got_mgr, 2).unwrap();
            assert_eq!(crate::call_guest8(rel_mgr, got_mgr as u64, 0, 0, 0, 0, 0, 0, 0) as u32, 0);
            assert_eq!(backend2.loads.load(Ordering::SeqCst), 1);

            // Full 64-bit HANDLE forwarding check.
            let token = 0x1234_5678_9ABCusize as HANDLE;
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStateManager,
                    0,
                    token,
                    &IID_ISTATE_MANAGER,
                    &mut out,
                ),
                E_NOTIMPL
            );
            assert_eq!(TEST_LAST_TOKEN.load(Ordering::SeqCst), token as usize);

            // Guard-page 0x4000 rejection before entering guest code.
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
            let calls_before = TEST_STORE_CALLS.load(Ordering::SeqCst);
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    guard.sub(4).cast::<Guid>(),
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    &IID_ISTORE,
                    guard.sub(4).cast::<*mut c_void>(),
                ),
                E_POINTER
            );
            assert_eq!(TEST_STORE_CALLS.load(Ordering::SeqCst), calls_before);
            assert_ne!(VirtualFree(region.cast::<c_void>(), 0, MEM_RELEASE), FALSE);

            // Re-entrant nested call while pinned Arc is in-flight.
            TEST_REENTER_CACHE.store(&cache2 as *const _ as usize, Ordering::SeqCst);
            TEST_REENTER_BACKEND.store(&backend2 as *const _ as usize, Ordering::SeqCst);
            TEST_REENTER_ARMED.store(true, Ordering::SeqCst);
            let mut reenter_out: *mut c_void = ptr::null_mut();
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    &IID_BOGUS,
                    &mut reenter_out,
                ),
                E_NOINTERFACE
            );
            assert!(!TEST_REENTER_ARMED.load(Ordering::SeqCst));
            assert_eq!(backend2.loads.load(Ordering::SeqCst), 1);

            // Callback invalidation rejected before dispatch.
            backend2.procs_valid.store(false, Ordering::SeqCst);
            assert_eq!(
                forward_dfshim(
                    &cache2,
                    &backend2,
                    DfshimExport::GetUserStore,
                    0,
                    ptr::null_mut(),
                    &IID_ISTORE,
                    &mut out,
                ),
                hresult_from_win32(err::ERROR_PROC_NOT_FOUND)
            );
            backend2.procs_valid.store(true, Ordering::SeqCst);

            // Dropping caches releases pinned references cleanly.
            drop(cache);
            drop(cache2);
            assert_eq!(TEST_FREES.load(Ordering::SeqCst), 2);
        }
    }
}
