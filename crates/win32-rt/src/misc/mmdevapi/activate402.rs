//! Guest `AUDIOSES.DLL` `CPolicyConfigClient` activation for `mmdevapi.dll`
//! ordinal `#14` and cache teardown hook invoked by ordinal `#2`.
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE export/`.pdata`/`.rdata` inspection and
//! `llvm-objdump -d` against Microsoft Windows 10 x64 `MMDevAPI.DLL`
//! (`reference-7huiumpx/mmdevapi.dll`, SHA-256
//! `00a8b3f7451f01b9368c7f105983a278dbf1850676799bd6db8b991e3f74596e`,
//! ImageBase `0x180000000`):
//!
//! - Ordinal `#14` (RVA `0x1cbc0`):
//!   `HRESULT WINAPI (void **ppv)`
//!   Tail-calls internal in-process COM activator `0x177c0` with:
//!   - `rcx`: `L"AUDIOSES.DLL"` (RVA `0x53f40`)
//!   - `rdx`: `&CLSID_PolicyConfigClient` (`{870af99c-171d-4f9e-af0d-e63df40c2bc9}`, RVA `0x53f60`)
//!   - `r8`:  `&IID_IPolicyConfigClient` (`{ca286fc3-91fd-42c3-8e9b-caafa66242e3}`, RVA `0x53f70`)
//!   - `r9`:  caller `out` (`*mut *mut c_void`)
//! - Internal activator `0x177c0`:
//!   1. Looks up `AUDIOSES.DLL` in the process-wide cached DLL table (`0x67188`);
//!      if absent, loads it (returning `HRESULT_FROM_WIN32(GetLastError())` on
//!      failure) and caches the handle.
//!   2. Resolves `"DllGetClassObject"` (RVA `0x536e8`), returning
//!      `HRESULT_FROM_WIN32(GetLastError())` on failure.
//!   3. Invokes `DllGetClassObject(&CLSID, &IID_IClassFactory, &pFactory)`
//!      (`IID_IClassFactory` at RVA `0x536d8`).
//!   4. If `hr >= 0`, invokes `pFactory->CreateInstance(NULL, &IID, ppv)`
//!      (vtable slot `3`, offset `0x18`).
//!   5. Always calls `pFactory->Release()` (vtable slot `2`, offset `0x10`) if
//!      `pFactory` is non-null, then returns `hr`.
//! - Ordinal `#2` (RVA `0x15e0`): tears down the cached DLL table, freeing
//!   cached module handles via `FreeLibrary`; wired to invoke `clear_cache()`.
//!
//! # Scope, verification, and callback safety
//! - Strictly loads real guest-supplied PE32+ AMD64 `AUDIOSES.DLL` from guest
//!   `System32` only (never app dir, CWD, Windows dir, user search dirs, host
//!   OS paths, UNC/device paths, removable mounts, symlinks, or builtins).
//! - Pins the regular file with `O_NOFOLLOW | O_NONBLOCK`, share lease, `fstat`
//!   recheck, static PE32+ AMD64 + direct non-forwarder executable
//!   `"DllGetClassObject"` export verification (rejecting self-recursive
//!   `mmdevapi.dll` copies), and SHA-256 digest before calling
//!   `LoaderOps::load_verified_library`, which enforces checked canonical path,
//!   `(dev, ino)` file identity, and SHA-256 digest reuse.
//! - Uses bounded private guest-heap COM staging for all GUID inputs and
//!   factory/object outputs, revalidates caller `out`, staging pages, module
//!   liveness/identity, and COM vtable slots around every callback, guards
//!   reentry depth, holds zero locks across callbacks/loads/unloads, and
//!   suppresses stale module reuse or `FreeLibrary`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::ffi::c_void;
use std::fs::File;
use std::mem::size_of;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::com::{guid, Guid, IID_IClassFactory};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::file::{guest_dos_target, reserve_file_share, FileShareLease};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::FreeLibrary;
use crate::kernel32::sysinfo::GetSystemDirectoryA;
use crate::kernel32::threadpool::valid_callback;
use crate::misc::bcrypt::Digest;
use crate::misc::combase::interface::method as validated_com_method;
use crate::path::{absolute, device_name, fixed_mount_root, is_removable, is_unc_path, to_host};
use crate::teb::set_last_error;
use crate::types::{err, E_FAIL, E_OUTOFMEMORY, E_POINTER, HMODULE, HRESULT};
use crate::unwind::is_validated_guest_callback_target;
use crate::ProcName;

const AUDIOSES_DLL: &str = "AUDIOSES.DLL";
const DLL_GET_CLASS_OBJECT: &str = "DllGetClassObject";

/// `CLSID_PolicyConfigClient` verified at `mmdevapi.dll` RVA `0x53f60`.
const CLSID_POLICY_CONFIG_CLIENT: Guid = guid("870af99c-171d-4f9e-af0d-e63df40c2bc9");
/// `IID_IPolicyConfigClient` verified at `mmdevapi.dll` RVA `0x53f70`.
const IID_POLICY_CONFIG_CLIENT: Guid = guid("ca286fc3-91fd-42c3-8e9b-caafa66242e3");

const MAX_PATH_BYTES: usize = 260;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_PE_EXPORTS: u32 = 65_536;
const MAX_REENTRY_DEPTH: u32 = 8;
const MAX_ACTIVE_STAGED_FRAMES: usize = 64;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ModuleIdentity {
    file_id: (u64, u64),
    digest: [u8; 32],
}

#[derive(Clone, Debug)]
struct VerifiedModule {
    hmod: usize,
    win_path: String,
    identity: ModuleIdentity,
    image_info: Option<(u32, usize)>,
    dll_get_class_object_rva: u32,
}

struct CachedAudioses {
    module: VerifiedModule,
    suppress_unload: AtomicBool,
    release: fn(&VerifiedModule),
}

impl Drop for CachedAudioses {
    fn drop(&mut self) {
        if !self.suppress_unload.load(Ordering::Acquire) {
            (self.release)(&self.module);
        }
    }
}

struct CacheState {
    entry: Option<Arc<CachedAudioses>>,
    generation: u64,
}

impl CacheState {
    const fn new() -> Self {
        Self {
            entry: None,
            generation: 0,
        }
    }
}

static AUDIOSES_CACHE: Mutex<CacheState> = Mutex::new(CacheState::new());
static ACTIVE_STAGED_FRAMES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ACTIVATE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ReentryGuard;

impl ReentryGuard {
    fn enter() -> Option<Self> {
        ACTIVATE_DEPTH.with(|depth| {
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
        ACTIVATE_DEPTH.with(|depth| {
            if let Some(next) = depth.get().checked_sub(1) {
                depth.set(next);
            }
        });
    }
}

/// Private guest-heap staging block for `DllGetClassObject` and
/// `IClassFactory::CreateInstance` inputs and outputs. Never exposes Rust stack
/// addresses or caller `out` pointers to guest callbacks.
#[repr(C)]
struct StagedComBuf {
    clsid: Guid,
    iid_class_factory: Guid,
    iid_policy_config: Guid,
    factory: *mut c_void,
    object: *mut c_void,
}

const _: () = {
    assert!(size_of::<StagedComBuf>() == 64);
};

struct StagedComFrame {
    _view: ProcessView,
    raw: *mut StagedComBuf,
}

impl StagedComFrame {
    unsafe fn alloc(caller_out_addr: usize) -> Result<Self, HRESULT> {
        let mut cur = ACTIVE_STAGED_FRAMES.load(Ordering::Acquire);
        loop {
            if cur >= MAX_ACTIVE_STAGED_FRAMES {
                return Err(E_OUTOFMEMORY);
            }
            match ACTIVE_STAGED_FRAMES.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }

        let Some(view) = ProcessView::new(size_of::<StagedComBuf>()) else {
            ACTIVE_STAGED_FRAMES.fetch_sub(1, Ordering::AcqRel);
            return Err(E_OUTOFMEMORY);
        };
        let raw = view.as_ptr().cast::<StagedComBuf>();

        let base = raw as usize;
        let len = size_of::<StagedComBuf>();
        let out_end = caller_out_addr.saturating_add(size_of::<*mut c_void>());
        let stage_end = base.saturating_add(len);
        let overlaps_out = caller_out_addr < stage_end && base < out_end;
        if overlaps_out || !writable_range(base, len) {
            ACTIVE_STAGED_FRAMES.fetch_sub(1, Ordering::AcqRel);
            return Err(if overlaps_out { E_POINTER } else { E_OUTOFMEMORY });
        }

        Ok(Self { _view: view, raw })
    }

    #[inline]
    fn is_writable(&self) -> bool {
        writable_range(self.raw as usize, size_of::<StagedComBuf>())
    }

    #[inline]
    unsafe fn stage_gco_args(&self) -> Result<(*const Guid, *const Guid, *mut *mut c_void), HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let clsid_ptr = addr_of_mut!((*self.raw).clsid);
        let iid_ptr = addr_of_mut!((*self.raw).iid_class_factory);
        let factory_ptr = addr_of_mut!((*self.raw).factory);
        clsid_ptr.write_unaligned(CLSID_POLICY_CONFIG_CLIENT);
        iid_ptr.write_unaligned(IID_IClassFactory);
        factory_ptr.write_unaligned(null_mut());
        Ok((clsid_ptr.cast_const(), iid_ptr.cast_const(), factory_ptr))
    }

    #[inline]
    unsafe fn read_factory(&self) -> Result<*mut c_void, HRESULT> {
        let factory_ptr = addr_of!((*self.raw).factory);
        if !readable_range(factory_ptr as usize, size_of::<*mut c_void>()) {
            return Err(E_POINTER);
        }
        Ok(factory_ptr.read_unaligned())
    }

    #[inline]
    unsafe fn stage_create_args(&self) -> Result<(*const Guid, *mut *mut c_void), HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let iid_ptr = addr_of_mut!((*self.raw).iid_policy_config);
        let obj_ptr = addr_of_mut!((*self.raw).object);
        iid_ptr.write_unaligned(IID_POLICY_CONFIG_CLIENT);
        obj_ptr.write_unaligned(null_mut());
        Ok((iid_ptr.cast_const(), obj_ptr))
    }

    #[inline]
    unsafe fn read_object(&self) -> Result<*mut c_void, HRESULT> {
        let obj_ptr = addr_of!((*self.raw).object);
        if !readable_range(obj_ptr as usize, size_of::<*mut c_void>()) {
            return Err(E_POINTER);
        }
        Ok(obj_ptr.read_unaligned())
    }
}

impl Drop for StagedComFrame {
    fn drop(&mut self) {
        ACTIVE_STAGED_FRAMES.fetch_sub(1, Ordering::AcqRel);
    }
}

trait AudiosesBackend {
    /// Inspect and load (or safely reuse by checked System32 path, file
    /// identity, and SHA-256 digest) `AUDIOSES.DLL` strictly from guest
    /// `System32`.
    unsafe fn load_system32_audioses(&self) -> Result<VerifiedModule, u32>;
    /// Release a cached handle only if it is still live and still matches the
    /// exact verified module identity.
    fn release_fn(&self) -> fn(&VerifiedModule);
    /// True only if `module.hmod` is still a live, non-builtin, non-main-exe
    /// guest module matching `module.identity`, path, and image info.
    fn is_module_live(&self, module: &VerifiedModule) -> bool;
    fn get_dll_get_class_object(&self, module: &VerifiedModule) -> Option<usize>;
    fn is_valid_proc(&self, module: &VerifiedModule, proc: usize) -> bool;
    unsafe fn validate_com_method(&self, obj: *mut c_void, slot: usize) -> Result<usize, HRESULT>;
    unsafe fn call_dll_get_class_object(
        &self,
        proc: usize,
        clsid: *const Guid,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT;
    unsafe fn call_create_instance(
        &self,
        method: usize,
        factory: *mut c_void,
        outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT;
    unsafe fn call_release(&self, method: usize, obj: *mut c_void) -> u32;
}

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

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let hash = Digest::Sha256.hash(bytes);
    let mut out = [0u8; 32];
    if hash.len() == 32 {
        out.copy_from_slice(&hash);
    }
    out
}

fn is_forbidden_audioses_path(path: &str) -> bool {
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
    !basename(trimmed).eq_ignore_ascii_case(AUDIOSES_DLL)
}

unsafe fn get_dir_a(getter: unsafe extern "win64" fn(*mut u8, u32) -> u32) -> Option<String> {
    let mut buf = [0u8; MAX_PATH_BYTES + 1];
    let len = getter(buf.as_mut_ptr(), MAX_PATH_BYTES as u32) as usize;
    if len == 0 || len >= MAX_PATH_BYTES {
        return None;
    }
    std::str::from_utf8(&buf[..len]).ok().map(str::to_string)
}

/// Static PE32+ AMD64 verification for candidate guest `AUDIOSES.DLL` images.
///
/// Rejects non-PE32+, non-AMD64, non-DLL images, self-recursive `mmdevapi.dll`
/// copies, malformed export directories, duplicate `"DllGetClassObject"`
/// exports, export forwarders, and non-executable RVAs.
fn inspect_audioses_pe_bytes(bytes: &[u8]) -> Result<u32, u32> {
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

    // Reject a renamed mmdevapi.dll copy to prevent recursive self-forwarding.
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
            if basename(dll_name).eq_ignore_ascii_case("mmdevapi.dll") {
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
        let name_off = pe.rva_to_offset(name_rva).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let tail = bytes.get(name_off..).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let name_len = tail
            .iter()
            .take(256)
            .position(|&b| b == 0)
            .ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        let name_bytes = span(name_rva, name_len as u32 + 1).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
        if &name_bytes[..name_len] != DLL_GET_CLASS_OBJECT.as_bytes() {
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
            && pe.section_for_rva(func_rva).is_some_and(|sec| sec.is_exec())
        {
            found_rva = Some(func_rva);
        } else {
            return Err(err::ERROR_PROC_NOT_FOUND);
        }
    }
    found_rva.ok_or(err::ERROR_PROC_NOT_FOUND)
}

struct InspectedAudioses {
    path: String,
    file: File,
    _lease: Arc<FileShareLease>,
    identity: ModuleIdentity,
    bytes: Vec<u8>,
    dll_get_class_object_rva: u32,
}

unsafe fn pin_and_inspect_audioses_in_dir(sys_dir: &str) -> Result<InspectedAudioses, u32> {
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
    let sys_canon = sys_host.canonicalize().map_err(|_| err::ERROR_MOD_NOT_FOUND)?;
    if !sys_canon.starts_with(&mount_root) || !sys_canon.is_dir() {
        return Err(err::ERROR_ACCESS_DENIED);
    }

    let candidate = format!(r"{sys_resolved}\{AUDIOSES_DLL}");
    let resolved = guest_dos_target(absolute(&candidate));
    if !resolved.eq_ignore_ascii_case(&candidate)
        || is_forbidden_audioses_path(&resolved)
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
            .is_some_and(|n| n.eq_ignore_ascii_case(AUDIOSES_DLL))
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
    let dll_get_class_object_rva = inspect_audioses_pe_bytes(&bytes)?;
    let digest = sha256_bytes(&bytes);

    Ok(InspectedAudioses {
        path: resolved,
        file,
        _lease: lease,
        identity: ModuleIdentity {
            file_id: (meta.dev(), meta.ino()),
            digest,
        },
        bytes,
        dll_get_class_object_rva,
    })
}

unsafe fn pin_and_inspect_system32_audioses() -> Result<InspectedAudioses, u32> {
    let sys_dir = get_dir_a(GetSystemDirectoryA).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    pin_and_inspect_audioses_in_dir(&sys_dir)
}

struct RuntimeBackend;

fn runtime_free_library(module: &VerifiedModule) {
    let hmod = module.hmod;
    if hmod == 0 || (hmod & 3) != 0 {
        return;
    }
    let Some(loader) = crate::try_loader() else {
        return;
    };
    // Suppress stale module unload: never FreeLibrary a dead handle, builtin,
    // main executable, or a recycled handle whose identity/path/layout changed.
    if !loader.is_module_live(hmod)
        || loader.is_builtin_module(hmod)
        || loader.get_module_handle(None) == Some(hmod)
        || loader.mapped_image_identity(hmod) != Some(module.identity.file_id)
        || !loader
            .module_path(Some(hmod))
            .is_some_and(|p| p.eq_ignore_ascii_case(&module.win_path))
        || loader.module_image_info(hmod) != module.image_info
    {
        return;
    }
    unsafe {
        let _ = FreeLibrary(hmod as HMODULE);
    }
}

impl AudiosesBackend for RuntimeBackend {
    unsafe fn load_system32_audioses(&self) -> Result<VerifiedModule, u32> {
        let Some(loader) = crate::try_loader() else {
            return Err(err::ERROR_MOD_NOT_FOUND);
        };
        let image = pin_and_inspect_system32_audioses()?;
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
            && loader.mapped_image_identity(hmod) == Some(image.identity.file_id)
            && loader
                .module_path(Some(hmod))
                .is_some_and(|p| p.eq_ignore_ascii_case(&image.path));
        if !valid {
            // Suppress stale/builtin/main-exe unload; only release if it is a
            // live non-builtin guest handle with the verified file identity.
            if hmod != 0
                && (hmod & 3) == 0
                && main_exe != Some(hmod)
                && loader.is_module_live(hmod)
                && !loader.is_builtin_module(hmod)
                && loader.mapped_image_identity(hmod) == Some(image.identity.file_id)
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
            dll_get_class_object_rva: image.dll_get_class_object_rva,
        })
    }

    fn release_fn(&self) -> fn(&VerifiedModule) {
        runtime_free_library
    }

    fn is_module_live(&self, module: &VerifiedModule) -> bool {
        let hmod = module.hmod;
        hmod != 0
            && (hmod & 3) == 0
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(hmod)
                    && !loader.is_builtin_module(hmod)
                    && loader.get_module_handle(None) != Some(hmod)
                    && loader.mapped_image_identity(hmod) == Some(module.identity.file_id)
                    && loader
                        .module_path(Some(hmod))
                        .is_some_and(|p| p.eq_ignore_ascii_case(&module.win_path))
                    && loader.module_image_info(hmod) == module.image_info
            })
    }

    fn get_dll_get_class_object(&self, module: &VerifiedModule) -> Option<usize> {
        let loader = crate::try_loader()?;
        if !self.is_module_live(module) {
            return None;
        }
        loader.get_proc_address(module.hmod, ProcName::Name(DLL_GET_CLASS_OBJECT))
    }

    fn is_valid_proc(&self, module: &VerifiedModule, proc: usize) -> bool {
        let hmod = module.hmod;
        if proc == 0
            || !self.is_module_live(module)
            || !valid_callback(proc)
            || hmod.checked_add(module.dll_get_class_object_rva as usize) != Some(proc)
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

    unsafe fn validate_com_method(&self, obj: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
        let target = validated_com_method(obj, slot)?;
        if let Some(loader) = crate::try_loader() {
            if let Some(owner) = loader.module_from_address(target) {
                if !loader.is_module_live(owner) {
                    return Err(E_POINTER);
                }
            }
        }
        Ok(target)
    }

    unsafe fn call_dll_get_class_object(
        &self,
        proc: usize,
        clsid: *const Guid,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        crate::call_guest8(
            proc,
            clsid as usize as u64,
            iid as usize as u64,
            out as usize as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT
    }

    unsafe fn call_create_instance(
        &self,
        method: usize,
        factory: *mut c_void,
        outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        crate::call_guest8(
            method,
            factory as usize as u64,
            outer as usize as u64,
            iid as usize as u64,
            out as usize as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT
    }

    unsafe fn call_release(&self, method: usize, obj: *mut c_void) -> u32 {
        crate::call_guest8(method, obj as usize as u64, 0, 0, 0, 0, 0, 0, 0) as u32
    }
}

fn evict_stale_entry(cache: &Mutex<CacheState>, stale: &Arc<CachedAudioses>) {
    stale.suppress_unload.store(true, Ordering::Release);
    let evicted = {
        let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .entry
            .as_ref()
            .is_some_and(|existing| Arc::ptr_eq(existing, stale))
        {
            state.entry.take()
        } else {
            None
        }
    };
    drop(evicted);
}

unsafe fn acquire_audioses(
    cache: &Mutex<CacheState>,
    backend: &dyn AudiosesBackend,
) -> Result<Arc<CachedAudioses>, u32> {
    let (gen_before, stale_to_drop) = {
        let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
        let gen = state.generation;
        if let Some(existing) = state.entry.as_ref() {
            if backend.is_module_live(&existing.module) {
                return Ok(Arc::clone(existing));
            }
            // Stale or identity-mismatched module: suppress both reuse and
            // FreeLibrary before evicting.
            existing.suppress_unload.store(true, Ordering::Release);
            (gen, state.entry.take())
        } else {
            (gen, None)
        }
    };
    drop(stale_to_drop);

    // Inspect and load strictly outside all locks.
    let module = backend.load_system32_audioses()?;
    let fresh = Arc::new(CachedAudioses {
        module,
        suppress_unload: AtomicBool::new(false),
        release: backend.release_fn(),
    });

    // Single-winner cache install; never repopulate across a concurrent
    // clear_cache(), and drop any loser/stale entry outside all locks.
    let (chosen, extra_to_drop) = {
        let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation != gen_before {
            (fresh, None)
        } else if let Some(existing) = state.entry.as_ref() {
            if backend.is_module_live(&existing.module)
                && existing.module.identity == fresh.module.identity
            {
                (Arc::clone(existing), Some(fresh))
            } else {
                if !backend.is_module_live(&existing.module) {
                    existing.suppress_unload.store(true, Ordering::Release);
                }
                let replaced = state.entry.replace(Arc::clone(&fresh));
                (fresh, replaced)
            }
        } else {
            state.entry = Some(Arc::clone(&fresh));
            (fresh, None)
        }
    };
    drop(extra_to_drop);
    Ok(chosen)
}

unsafe fn safe_release_com(backend: &dyn AudiosesBackend, obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    if let Ok(release_method) = backend.validate_com_method(obj, 2) {
        let _ = backend.call_release(release_method, obj);
    }
}

unsafe fn activate_impl(
    cache: &Mutex<CacheState>,
    backend: &dyn AudiosesBackend,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(output) = OutputSpan::capture(out as usize, size_of::<*mut c_void>(), writable_range) else {
        return E_POINTER;
    };

    let Some(_reentry) = ReentryGuard::enter() else {
        return E_FAIL;
    };

    let stage = match StagedComFrame::alloc(out as usize) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let pinned = match acquire_audioses(cache, backend) {
        Ok(p) => p,
        Err(code) => {
            set_last_error(code);
            return hresult_from_win32(code);
        }
    };

    let Some(proc) = backend.get_dll_get_class_object(&pinned.module) else {
        if !backend.is_module_live(&pinned.module) {
            evict_stale_entry(cache, &pinned);
        }
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return hresult_from_win32(err::ERROR_PROC_NOT_FOUND);
    };
    let (clsid_arg, iid_cf_arg, factory_out_arg) = match stage.stage_gco_args() {
        Ok(args) => args,
        Err(hr) => return hr,
    };

    // Revalidate target immediately before entering guest code, outside all locks.
    if !backend.is_valid_proc(&pinned.module, proc) {
        if !backend.is_module_live(&pinned.module) {
            evict_stale_entry(cache, &pinned);
        }
        set_last_error(err::ERROR_PROC_NOT_FOUND);
        return hresult_from_win32(err::ERROR_PROC_NOT_FOUND);
    }

    let hr_gco = backend.call_dll_get_class_object(proc, clsid_arg, iid_cf_arg, factory_out_arg);

    let factory = match stage.read_factory() {
        Ok(ptr) => ptr,
        Err(hr) => {
            if !backend.is_module_live(&pinned.module) {
                evict_stale_entry(cache, &pinned);
            }
            return if hr_gco < 0 { hr_gco } else { hr };
        }
    };

    if !backend.is_module_live(&pinned.module) {
        evict_stale_entry(cache, &pinned);
        safe_release_com(backend, factory);
        return if hr_gco < 0 {
            hr_gco
        } else {
            set_last_error(err::ERROR_MOD_NOT_FOUND);
            hresult_from_win32(err::ERROR_MOD_NOT_FOUND)
        };
    }

    if hr_gco < 0 {
        // Retail 0x177c0 releases non-null pFactory even on DllGetClassObject failure.
        safe_release_com(backend, factory);
        return hr_gco;
    }

    if factory.is_null() || backend.validate_com_method(factory, 2).is_err() {
        return E_POINTER;
    }

    let (iid_policy_arg, obj_out_arg) = match stage.stage_create_args() {
        Ok(args) => args,
        Err(hr) => {
            safe_release_com(backend, factory);
            return hr;
        }
    };

    let create_method = match backend.validate_com_method(factory, 3) {
        Ok(m) => m,
        Err(hr) => {
            safe_release_com(backend, factory);
            return hr;
        }
    };

    // The caller's slot is first passed to CreateInstance, never to DLL
    // loading or factory lookup. Preserve it on all earlier failures.
    if !output.publish(None, || out.write_unaligned(null_mut())) {
        safe_release_com(backend, factory);
        return E_POINTER;
    }
    let hr_ci = backend.call_create_instance(
        create_method,
        factory,
        null_mut(),
        iid_policy_arg,
        obj_out_arg,
    );

    // Snapshot before Release: a reentrant factory may retain the staging pointer.
    let created = stage.read_object();
    safe_release_com(backend, factory);

    if !backend.is_module_live(&pinned.module) {
        evict_stale_entry(cache, &pinned);
        if hr_ci >= 0 {
            if let Ok(obj) = created {
                safe_release_com(backend, obj);
            }
        }
        return if hr_ci < 0 {
            hr_ci
        } else {
            set_last_error(err::ERROR_MOD_NOT_FOUND);
            hresult_from_win32(err::ERROR_MOD_NOT_FOUND)
        };
    }

    if hr_ci < 0 {
        return hr_ci;
    }

    let obj = match created {
        Ok(ptr) if !ptr.is_null() => ptr,
        _ => return E_POINTER,
    };

    if backend.validate_com_method(obj, 2).is_err() {
        return E_POINTER;
    }
    // A reentrant teardown detached the DLL. Do not return a pointer
    // whose methods may disappear when this last activation pin drops.
    let retained = cache.lock().unwrap_or_else(|e| e.into_inner()).entry
        .as_ref().is_some_and(|entry| Arc::ptr_eq(entry, &pinned));
    if !retained {
        safe_release_com(backend, obj);
        return E_FAIL;
    }
    if !output.publish(None, || out.write_unaligned(obj)) {
        safe_release_com(backend, obj);
        return E_POINTER;
    }
    hr_ci
}

fn clear_cache_impl(cache: &Mutex<CacheState>) {
    let dropped = {
        let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
        state.generation = state.generation.wrapping_add(1);
        state.entry.take()
    };
    drop(dropped);
}

/// `mmdevapi.dll` ordinal `#14` (RVA `0x1cbc0` -> `0x177c0`): activates
/// `CLSID_PolicyConfigClient` / `IID_IPolicyConfigClient` via guest
/// `System32\AUDIOSES.DLL!DllGetClassObject(IClassFactory)` and
/// `IClassFactory::CreateInstance`.
pub(super) unsafe extern "win64" fn activate(out: *mut *mut std::ffi::c_void) -> HRESULT {
    activate_impl(&AUDIOSES_CACHE, &RuntimeBackend, out)
}

/// Drops the process-wide cached `AUDIOSES.DLL` handle outside all locks.
/// Invoked by `mmdevapi.dll` ordinal `#2` (RVA `0x15e0`).
pub(super) fn clear_cache() {
    clear_cache_impl(&AUDIOSES_CACHE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::types::{E_NOINTERFACE, S_OK};
    use std::collections::HashMap;
    use std::sync::atomic::AtomicU32;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    fn build_synthetic_audioses_pe(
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
        let write_sec = |buf: &mut [u8],
                         idx: usize,
                         name: &[u8; 8],
                         rva: u32,
                         raw_off: u32,
                         sec_chars: u32| {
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

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct MockVtbl {
        qi: usize,
        add_ref: usize,
        release: usize,
        create_instance: usize,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct MockComObj {
        vtbl: *const MockVtbl,
        tag: u32,
    }

    static TEST_FREE_COUNT: AtomicU32 = AtomicU32::new(0);
    static TEST_LAST_FREED: AtomicUsize = AtomicUsize::new(0);
    static TEST_FACTORY_RELEASES: AtomicU32 = AtomicU32::new(0);
    static TEST_OBJECT_RELEASES: AtomicU32 = AtomicU32::new(0);
    static TEST_GCO_CALLS: AtomicU32 = AtomicU32::new(0);
    static TEST_CI_CALLS: AtomicU32 = AtomicU32::new(0);
    static TEST_LAST_OUTER: AtomicUsize = AtomicUsize::new(usize::MAX);
    static TEST_LAST_OUT_ARG: AtomicUsize = AtomicUsize::new(0);
    static TEST_LAST_CLSID: Mutex<Option<Guid>> = Mutex::new(None);
    static TEST_LAST_CF_IID: Mutex<Option<Guid>> = Mutex::new(None);
    static TEST_LAST_OBJ_IID: Mutex<Option<Guid>> = Mutex::new(None);

    type GcoFn = unsafe fn(*const Guid, *const Guid, *mut *mut c_void) -> HRESULT;
    type CiFn = unsafe fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
    type RelFn = unsafe fn(*mut c_void) -> u32;

    static TEST_LIVE_TABLE: std::sync::LazyLock<Mutex<HashMap<usize, ModuleIdentity>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    fn test_free_library(module: &VerifiedModule) {
        let live_match = TEST_LIVE_TABLE
            .lock()
            .unwrap()
            .get(&module.hmod)
            .copied()
            == Some(module.identity);
        if live_match {
            TEST_FREE_COUNT.fetch_add(1, Ordering::SeqCst);
            TEST_LAST_FREED.store(module.hmod, Ordering::SeqCst);
        }
    }

    struct TestBackend {
        disk: Mutex<Option<VerifiedModule>>,
        disk_err: AtomicU32,
        procs: Mutex<HashMap<usize, usize>>,
        procs_valid: AtomicBool,
        loads: AtomicU32,
        valid_methods: Mutex<Vec<usize>>,
    }

    impl TestBackend {
        fn new() -> Self {
            Self {
                disk: Mutex::new(None),
                disk_err: AtomicU32::new(err::ERROR_MOD_NOT_FOUND),
                procs: Mutex::new(HashMap::new()),
                procs_valid: AtomicBool::new(true),
                loads: AtomicU32::new(0),
                valid_methods: Mutex::new(Vec::new()),
            }
        }

        fn set_disk(&self, module: VerifiedModule, proc: usize) {
            TEST_LIVE_TABLE
                .lock()
                .unwrap()
                .insert(module.hmod, module.identity);
            self.procs.lock().unwrap().insert(module.hmod, proc);
            *self.disk.lock().unwrap() = Some(module);
        }

        fn allow_method(&self, addr: usize) {
            self.valid_methods.lock().unwrap().push(addr);
        }
    }

    impl AudiosesBackend for TestBackend {
        unsafe fn load_system32_audioses(&self) -> Result<VerifiedModule, u32> {
            let Some(module) = self.disk.lock().unwrap().clone() else {
                return Err(self.disk_err.load(Ordering::SeqCst));
            };
            TEST_LIVE_TABLE
                .lock()
                .unwrap()
                .insert(module.hmod, module.identity);
            self.loads.fetch_add(1, Ordering::SeqCst);
            Ok(module)
        }

        fn release_fn(&self) -> fn(&VerifiedModule) {
            test_free_library
        }

        fn is_module_live(&self, module: &VerifiedModule) -> bool {
            TEST_LIVE_TABLE
                .lock()
                .unwrap()
                .get(&module.hmod)
                .copied()
                == Some(module.identity)
        }

        fn get_dll_get_class_object(&self, module: &VerifiedModule) -> Option<usize> {
            self.is_module_live(module)
                .then(|| self.procs.lock().unwrap().get(&module.hmod).copied())
                .flatten()
        }

        fn is_valid_proc(&self, module: &VerifiedModule, proc: usize) -> bool {
            proc != 0 && self.is_module_live(module) && self.procs_valid.load(Ordering::SeqCst)
        }

        unsafe fn validate_com_method(
            &self,
            obj: *mut c_void,
            slot: usize,
        ) -> Result<usize, HRESULT> {
            if obj.is_null() || !readable_range(obj as usize, size_of::<usize>()) {
                return Err(E_POINTER);
            }
            let vtbl = obj.cast::<*const usize>().read_unaligned();
            let need = slot
                .checked_add(1)
                .and_then(|n| n.checked_mul(size_of::<usize>()))
                .ok_or(E_POINTER)?;
            if vtbl.is_null() || !readable_range(vtbl as usize, need) {
                return Err(E_POINTER);
            }
            let target = vtbl.add(slot).read_unaligned();
            if target == 0 || !self.valid_methods.lock().unwrap().contains(&target) {
                return Err(E_POINTER);
            }
            Ok(target)
        }

        unsafe fn call_dll_get_class_object(
            &self,
            proc: usize,
            clsid: *const Guid,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let f: GcoFn = std::mem::transmute(proc);
            f(clsid, iid, out)
        }

        unsafe fn call_create_instance(
            &self,
            method: usize,
            factory: *mut c_void,
            outer: *mut c_void,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let f: CiFn = std::mem::transmute(method);
            f(factory, outer, iid, out)
        }

        unsafe fn call_release(&self, method: usize, obj: *mut c_void) -> u32 {
            let f: RelFn = std::mem::transmute(method);
            f(obj)
        }
    }

    static MOCK_FACTORY_PTR: AtomicUsize = AtomicUsize::new(0);
    static MOCK_OBJECT_PTR: AtomicUsize = AtomicUsize::new(0);
    static MOCK_GCO_HR: Mutex<HRESULT> = Mutex::new(S_OK);
    static MOCK_CI_HR: Mutex<HRESULT> = Mutex::new(S_OK);
    static MOCK_GCO_RETURN_NULL: AtomicBool = AtomicBool::new(false);
    static MOCK_CI_RETURN_NULL: AtomicBool = AtomicBool::new(false);

    #[derive(Clone, Copy)]
    enum CallbackAction {
        None,
        ClearCache(*const Mutex<CacheState>),
        Reenter(*const Mutex<CacheState>, *const TestBackend),
        KillModule(usize),
        ProtectOut(usize),
    }

    unsafe impl Send for CallbackAction {}
    unsafe impl Sync for CallbackAction {}

    static MOCK_GCO_ACTION: Mutex<CallbackAction> = Mutex::new(CallbackAction::None);
    static MOCK_CI_ACTION: Mutex<CallbackAction> = Mutex::new(CallbackAction::None);
    static TEST_REENTER_SAW_FAIL: AtomicBool = AtomicBool::new(false);
    static TEST_REENTER_COUNT: AtomicU32 = AtomicU32::new(0);

    unsafe fn run_action(action: CallbackAction) {
        match action {
            CallbackAction::None => {}
            CallbackAction::ClearCache(cache) => {
                clear_cache_impl(&*cache);
            }
            CallbackAction::Reenter(cache, backend) => {
                TEST_REENTER_COUNT.fetch_add(1, Ordering::SeqCst);
                let mut nested_out: *mut c_void = null_mut();
                let hr = activate_impl(&*cache, &*backend, &mut nested_out);
                if hr == E_FAIL {
                    TEST_REENTER_SAW_FAIL.store(true, Ordering::SeqCst);
                }
            }
            CallbackAction::KillModule(hmod) => {
                TEST_LIVE_TABLE.lock().unwrap().remove(&hmod);
            }
            CallbackAction::ProtectOut(addr) => {
                let mut old: u32 = 0;
                let _ = VirtualProtect(addr as *mut c_void, GUARD_STRIDE, PAGE_NOACCESS, &mut old);
            }
        }
    }

    unsafe fn mock_factory_release(_this: *mut c_void) -> u32 {
        TEST_FACTORY_RELEASES.fetch_add(1, Ordering::SeqCst);
        0
    }

    unsafe fn mock_object_release(_this: *mut c_void) -> u32 {
        TEST_OBJECT_RELEASES.fetch_add(1, Ordering::SeqCst);
        0
    }

    unsafe fn mock_create_instance(
        _this: *mut c_void,
        outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        TEST_CI_CALLS.fetch_add(1, Ordering::SeqCst);
        TEST_LAST_OUTER.store(outer as usize, Ordering::SeqCst);
        TEST_LAST_OUT_ARG.store(out as usize, Ordering::SeqCst);
        *TEST_LAST_OBJ_IID.lock().unwrap() = Some(iid.read_unaligned());
        let action = *MOCK_CI_ACTION.lock().unwrap();
        run_action(action);
        let hr = *MOCK_CI_HR.lock().unwrap();
        if hr >= 0 && !MOCK_CI_RETURN_NULL.load(Ordering::SeqCst) {
            out.write_unaligned(MOCK_OBJECT_PTR.load(Ordering::SeqCst) as *mut c_void);
        }
        hr
    }

    unsafe fn mock_dll_get_class_object(
        clsid: *const Guid,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        TEST_GCO_CALLS.fetch_add(1, Ordering::SeqCst);
        *TEST_LAST_CLSID.lock().unwrap() = Some(clsid.read_unaligned());
        *TEST_LAST_CF_IID.lock().unwrap() = Some(iid.read_unaligned());
        let action = *MOCK_GCO_ACTION.lock().unwrap();
        run_action(action);
        let hr = *MOCK_GCO_HR.lock().unwrap();
        if !MOCK_GCO_RETURN_NULL.load(Ordering::SeqCst) {
            out.write_unaligned(MOCK_FACTORY_PTR.load(Ordering::SeqCst) as *mut c_void);
        }
        hr
    }

    fn reset_mock_globals() {
        TEST_FREE_COUNT.store(0, Ordering::SeqCst);
        TEST_LAST_FREED.store(0, Ordering::SeqCst);
        TEST_FACTORY_RELEASES.store(0, Ordering::SeqCst);
        TEST_OBJECT_RELEASES.store(0, Ordering::SeqCst);
        TEST_GCO_CALLS.store(0, Ordering::SeqCst);
        TEST_CI_CALLS.store(0, Ordering::SeqCst);
        TEST_LAST_OUTER.store(usize::MAX, Ordering::SeqCst);
        TEST_LAST_OUT_ARG.store(0, Ordering::SeqCst);
        *TEST_LAST_CLSID.lock().unwrap() = None;
        *TEST_LAST_CF_IID.lock().unwrap() = None;
        *TEST_LAST_OBJ_IID.lock().unwrap() = None;
        *MOCK_GCO_HR.lock().unwrap() = S_OK;
        *MOCK_CI_HR.lock().unwrap() = S_OK;
        MOCK_GCO_RETURN_NULL.store(false, Ordering::SeqCst);
        MOCK_CI_RETURN_NULL.store(false, Ordering::SeqCst);
        *MOCK_GCO_ACTION.lock().unwrap() = CallbackAction::None;
        *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::None;
        TEST_REENTER_SAW_FAIL.store(false, Ordering::SeqCst);
        TEST_REENTER_COUNT.store(0, Ordering::SeqCst);
        TEST_LIVE_TABLE.lock().unwrap().clear();
    }

    #[test]
    fn pe_path_and_system32_pinning_guards() {
        assert_eq!(
            CLSID_POLICY_CONFIG_CLIENT,
            guid("870af99c-171d-4f9e-af0d-e63df40c2bc9")
        );
        assert_eq!(
            IID_POLICY_CONFIG_CLIENT,
            guid("ca286fc3-91fd-42c3-8e9b-caafa66242e3")
        );
        assert!(is_forbidden_audioses_path(""));
        assert!(is_forbidden_audioses_path(r"\\server\share\AUDIOSES.DLL"));
        assert!(is_forbidden_audioses_path("//server/share/AUDIOSES.DLL"));
        assert!(is_forbidden_audioses_path(r"C:\Windows\System32\mmdevapi.dll"));
        assert!(is_forbidden_audioses_path(r"C:\Windows\System32\other.dll"));
        assert!(!is_forbidden_audioses_path(r"C:\Windows\System32\AUDIOSES.DLL"));
        assert!(!is_forbidden_audioses_path(r"C:\Windows\System32\audioses.dll"));

        let valid = build_synthetic_audioses_pe(
            true,
            true,
            "AUDIOSES.DLL",
            &[("DllGetClassObject", 0x1060)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&valid), Ok(0x1060));

        let x86 = build_synthetic_audioses_pe(
            false,
            true,
            "AUDIOSES.DLL",
            &[("DllGetClassObject", 0x1060)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&x86), Err(err::ERROR_BAD_EXE_FORMAT));

        let non_dll = build_synthetic_audioses_pe(
            true,
            false,
            "AUDIOSES.DLL",
            &[("DllGetClassObject", 0x1060)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&non_dll), Err(err::ERROR_BAD_EXE_FORMAT));

        let self_copy = build_synthetic_audioses_pe(
            true,
            true,
            "mmdevapi.dll",
            &[("DllGetClassObject", 0x1060)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&self_copy), Err(err::ERROR_BAD_EXE_FORMAT));

        let forwarder = build_synthetic_audioses_pe(
            true,
            true,
            "AUDIOSES.DLL",
            &[("DllGetClassObject", 0x2080)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&forwarder), Err(err::ERROR_PROC_NOT_FOUND));

        let non_exec = build_synthetic_audioses_pe(
            true,
            true,
            "AUDIOSES.DLL",
            &[("DllGetClassObject", 0x3010)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&non_exec), Err(err::ERROR_PROC_NOT_FOUND));

        let wrong_case = build_synthetic_audioses_pe(
            true,
            true,
            "AUDIOSES.DLL",
            &[("dllgetclassobject", 0x1060)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&wrong_case), Err(err::ERROR_PROC_NOT_FOUND));

        let dup = build_synthetic_audioses_pe(
            true,
            true,
            "AUDIOSES.DLL",
            &[("DllGetClassObject", 0x1060), ("DllGetClassObject", 0x1080)],
        );
        assert_eq!(inspect_audioses_pe_bytes(&dup), Err(err::ERROR_BAD_EXE_FORMAT));

        unsafe {
            let mount = crate::path::tests::temp_mount(r"C:\Activate402Test");
            let sys_dir = mount.root.join("System32");
            let app_dir = mount.root.join("App");
            std::fs::create_dir_all(&sys_dir).unwrap();
            std::fs::create_dir_all(&app_dir).unwrap();

            // AUDIOSES.DLL only in App dir is ignored when inspecting System32.
            std::fs::write(app_dir.join("AUDIOSES.DLL"), &valid).unwrap();
            assert_eq!(
                pin_and_inspect_audioses_in_dir(r"C:\Activate402Test\System32").err(),
                Some(err::ERROR_MOD_NOT_FOUND)
            );

            // Symlink inside System32 pointing to App\AUDIOSES.DLL is rejected.
            std::os::unix::fs::symlink(
                app_dir.join("AUDIOSES.DLL"),
                sys_dir.join("AUDIOSES.DLL"),
            )
            .unwrap();
            assert_eq!(
                pin_and_inspect_audioses_in_dir(r"C:\Activate402Test\System32").err(),
                Some(err::ERROR_ACCESS_DENIED)
            );
            std::fs::remove_file(sys_dir.join("AUDIOSES.DLL")).unwrap();

            // Regular verified AMD64 DLL directly inside System32 succeeds with exact digest.
            let sys_file = sys_dir.join("AUDIOSES.DLL");
            std::fs::write(&sys_file, &valid).unwrap();
            let inspected =
                pin_and_inspect_audioses_in_dir(r"C:\Activate402Test\System32").unwrap();
            assert_eq!(inspected.dll_get_class_object_rva, 0x1060);
            assert_eq!(inspected.identity.digest, sha256_bytes(&valid));
        }
    }

    fn mock_backend() -> (TestBackend, Box<MockComObj>, Box<MockComObj>) {
        reset_mock_globals();
        static FACTORY: std::sync::LazyLock<MockVtbl> = std::sync::LazyLock::new(|| MockVtbl {
            qi: 0,
            add_ref: 0,
            release: mock_factory_release as *const () as usize,
            create_instance: mock_create_instance as *const () as usize,
        });
        static OBJECT: std::sync::LazyLock<MockVtbl> = std::sync::LazyLock::new(|| MockVtbl {
            qi: 0,
            add_ref: 0,
            release: mock_object_release as *const () as usize,
            create_instance: 0,
        });
        let mut factory = Box::new(MockComObj { vtbl: &*FACTORY, tag: 1 });
        let mut object = Box::new(MockComObj { vtbl: &*OBJECT, tag: 2 });
        MOCK_FACTORY_PTR.store(&raw mut *factory as usize, Ordering::SeqCst);
        MOCK_OBJECT_PTR.store(&raw mut *object as usize, Ordering::SeqCst);
        let backend = TestBackend::new();
        backend.allow_method(FACTORY.release);
        backend.allow_method(FACTORY.create_instance);
        backend.allow_method(OBJECT.release);
        (backend, factory, object)
    }

    #[test]
    fn activation_caching_clear_cache_and_unaligned_out() {
        let (backend, _factory, mut object) = mock_backend();
        let mod_v1 = VerifiedModule {
            hmod: 0x7100_0000,
            win_path: r"C:\Windows\System32\AUDIOSES.DLL".to_string(),
            identity: ModuleIdentity {
                file_id: (1, 100),
                digest: [0x11; 32],
            },
            image_info: Some((0x4000, 0x7100_1000)),
            dll_get_class_object_rva: 0x1060,
        };
        backend.set_disk(mod_v1, mock_dll_get_class_object as *const () as usize);
        let cache = Mutex::new(CacheState::new());

        unsafe {
            // Null out rejected without loading DLL.
            assert_eq!(activate_impl(&cache, &backend, null_mut()), E_POINTER);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 0);

            // Read-only out rejected without loading DLL.
            let page = VirtualAlloc(null_mut(), GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old: u32 = 0;
            assert_ne!(VirtualProtect(page, GUARD_STRIDE, PAGE_READONLY, &mut old), 0);
            assert_eq!(
                activate_impl(&cache, &backend, page.cast::<*mut c_void>()),
                E_POINTER
            );
            assert_eq!(backend.loads.load(Ordering::SeqCst), 0);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            // Unaligned caller out succeeds via private staged buffer and commits cleanly.
            let mut buf = [0xA5u8; 10];
            let unaligned = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(activate_impl(&cache, &backend, unaligned), S_OK);
            assert_eq!((buf[0], buf[9]), (0xA5, 0xA5));
            assert_eq!(
                unaligned.read_unaligned(),
                (&raw mut *object).cast::<c_void>()
            );
            assert_eq!(*TEST_LAST_CLSID.lock().unwrap(), Some(CLSID_POLICY_CONFIG_CLIENT));
            assert_eq!(*TEST_LAST_CF_IID.lock().unwrap(), Some(IID_IClassFactory));
            assert_eq!(*TEST_LAST_OBJ_IID.lock().unwrap(), Some(IID_POLICY_CONFIG_CLIENT));
            assert_eq!(TEST_LAST_OUTER.load(Ordering::SeqCst), 0);
            // Guest CreateInstance received private staged output, never caller out directly.
            assert_ne!(TEST_LAST_OUT_ARG.load(Ordering::SeqCst), unaligned as usize);
            assert_eq!(TEST_FACTORY_RELEASES.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_GCO_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_CI_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            // Second activation reuses cached verified module without reloading.
            let mut out2: *mut c_void = null_mut();
            assert_eq!(activate_impl(&cache, &backend, &mut out2), S_OK);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_FACTORY_RELEASES.load(Ordering::SeqCst), 2);

            // #2 clear_cache releases cached module outside locks; next call reloads.
            clear_cache_impl(&cache);
            assert_eq!(TEST_FREE_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_LAST_FREED.load(Ordering::SeqCst), 0x7100_0000);
            assert_eq!(activate_impl(&cache, &backend, &mut out2), S_OK);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 2);
            clear_cache_impl(&cache);
            assert_eq!(TEST_FREE_COUNT.load(Ordering::SeqCst), 2);
            assert_eq!(ACTIVE_STAGED_FRAMES.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn stale_module_unload_and_reuse_suppressed_on_identity_or_digest_change() {
        let (backend, _factory, _object) = mock_backend();

        let mod_v1 = VerifiedModule {
            hmod: 0x7200_0000,
            win_path: r"C:\Windows\System32\AUDIOSES.DLL".to_string(),
            identity: ModuleIdentity {
                file_id: (1, 200),
                digest: [0x22; 32],
            },
            image_info: Some((0x4000, 0x7200_1000)),
            dll_get_class_object_rva: 0x1060,
        };
        backend.set_disk(mod_v1, mock_dll_get_class_object as *const () as usize);
        let cache = Mutex::new(CacheState::new());

        unsafe {
            let mut out: *mut c_void = null_mut();
            assert_eq!(activate_impl(&cache, &backend, &mut out), S_OK);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            // Simulate external unload + unrelated module with different digest recycled at same hmod.
            TEST_LIVE_TABLE.lock().unwrap().insert(
                0x7200_0000,
                ModuleIdentity {
                    file_id: (1, 200),
                    digest: [0x99; 32],
                },
            );
            let mod_v2 = VerifiedModule {
                hmod: 0x7300_0000,
                win_path: r"C:\Windows\System32\AUDIOSES.DLL".to_string(),
                identity: ModuleIdentity {
                    file_id: (1, 201),
                    digest: [0x33; 32],
                },
                image_info: Some((0x4000, 0x7300_1000)),
                dll_get_class_object_rva: 0x1060,
            };
            backend.set_disk(mod_v2, mock_dll_get_class_object as *const () as usize);

            // Stale 0x7200_0000 is neither reused nor freed; fresh 0x7300_0000 is loaded.
            assert_eq!(activate_impl(&cache, &backend, &mut out), S_OK);
            assert_eq!(TEST_FREE_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 2);

            // External unload of 0x7300_0000 followed by clear_cache suppresses FreeLibrary.
            TEST_LIVE_TABLE.lock().unwrap().remove(&0x7300_0000);
            clear_cache_impl(&cache);
            assert_eq!(TEST_FREE_COUNT.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn callback_reentry_clear_cache_protect_and_failure_cleanup() {
        let (backend, _factory, _object) = mock_backend();

        let mod_v1 = VerifiedModule {
            hmod: 0x7400_0000,
            win_path: r"C:\Windows\System32\AUDIOSES.DLL".to_string(),
            identity: ModuleIdentity {
                file_id: (1, 300),
                digest: [0x44; 32],
            },
            image_info: Some((0x4000, 0x7400_1000)),
            dll_get_class_object_rva: 0x1060,
        };
        backend.set_disk(mod_v1, mock_dll_get_class_object as *const () as usize);
        let cache = Mutex::new(CacheState::new());

        unsafe {
            // 1. Reentrant clear_cache() inside CreateInstance defers FreeLibrary until return.
            *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::ClearCache(&cache as *const _);
            let mut out: *mut c_void = null_mut();
            assert_eq!(activate_impl(&cache, &backend, &mut out), E_FAIL);
            assert!(out.is_null());
            assert_eq!(TEST_OBJECT_RELEASES.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_FREE_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_FACTORY_RELEASES.load(Ordering::SeqCst), 1);
            *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::None;

            // 2. Bounded recursion guard terminates infinite reentry cleanly with E_FAIL.
            *MOCK_GCO_ACTION.lock().unwrap() =
                CallbackAction::Reenter(&cache as *const _, &backend as *const _);
            assert_eq!(activate_impl(&cache, &backend, &mut out), S_OK);
            assert!(TEST_REENTER_SAW_FAIL.load(Ordering::SeqCst));
            assert_eq!(TEST_REENTER_COUNT.load(Ordering::SeqCst), MAX_REENTRY_DEPTH);
            *MOCK_GCO_ACTION.lock().unwrap() = CallbackAction::None;

            // 3. Adversarial callback protecting caller out page releases created object and returns E_POINTER.
            let page = VirtualAlloc(null_mut(), GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::ProtectOut(page as usize);
            let rel_before = TEST_OBJECT_RELEASES.load(Ordering::SeqCst);
            assert_eq!(
                activate_impl(&cache, &backend, page.cast::<*mut c_void>()),
                E_POINTER
            );
            assert_eq!(TEST_OBJECT_RELEASES.load(Ordering::SeqCst), rel_before + 1);
            *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::None;
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            // 4. Null factory / null object on S_OK return E_POINTER safely.
            MOCK_GCO_RETURN_NULL.store(true, Ordering::SeqCst);
            assert_eq!(activate_impl(&cache, &backend, &mut out), E_POINTER);
            MOCK_GCO_RETURN_NULL.store(false, Ordering::SeqCst);
            MOCK_CI_RETURN_NULL.store(true, Ordering::SeqCst);
            assert_eq!(activate_impl(&cache, &backend, &mut out), E_POINTER);
            MOCK_CI_RETURN_NULL.store(false, Ordering::SeqCst);

            // 5. DllGetClassObject failure with non-null factory still releases factory.
            *MOCK_GCO_HR.lock().unwrap() = E_NOINTERFACE;
            let fac_before = TEST_FACTORY_RELEASES.load(Ordering::SeqCst);
            assert_eq!(activate_impl(&cache, &backend, &mut out), E_NOINTERFACE);
            assert_eq!(TEST_FACTORY_RELEASES.load(Ordering::SeqCst), fac_before + 1);
            *MOCK_GCO_HR.lock().unwrap() = S_OK;

            // 6. External module death during CreateInstance suppresses unload and rejects dangling object.
            let frees_before = TEST_FREE_COUNT.load(Ordering::SeqCst);
            let obj_rel_before = TEST_OBJECT_RELEASES.load(Ordering::SeqCst);
            *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::KillModule(0x7400_0000);
            let hr = activate_impl(&cache, &backend, &mut out);
            assert_eq!(hr, hresult_from_win32(err::ERROR_MOD_NOT_FOUND));
            assert_eq!(TEST_FREE_COUNT.load(Ordering::SeqCst), frees_before);
            assert_eq!(TEST_OBJECT_RELEASES.load(Ordering::SeqCst), obj_rel_before + 1);
            assert!(out.is_null());
            *MOCK_CI_ACTION.lock().unwrap() = CallbackAction::None;
            assert_eq!(ACTIVE_STAGED_FRAMES.load(Ordering::SeqCst), 0);
        }
    }
}
