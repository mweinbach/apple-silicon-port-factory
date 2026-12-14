//! Guest-local CNG key-protector router (`ncrypt.dll`, interface `0x10004`).
//!
//! Implements the five CNG key-protector exports:
//! - `NCryptOpenKeyProtector`
//! - `NCryptCloseKeyProtector`
//! - `NCryptDuplicateKeyProtectorHandle`
//! - `NCryptProtectKey`
//! - `NCryptUnprotectKey`
//!
//! # Verified retail Windows 11 x64 ABI (`ncrypt.dll` + matching `ncrypt.pdb`)
//! Inspected offline without execution against Windows 11 x64 `ncrypt.dll`:
//! - `NCryptOpenKeyProtector` (RVA `0xcd10`):
//!   `(phProtector: *mut usize, pszRule: *const u16, dwFlags: u32) -> SECURITY_STATUS`
//!   1. Rejects NULL `phProtector`, NULL `pszRule`, or empty `*pszRule == 0` with
//!      `NTE_INVALID_PARAMETER` (`0x80090027`).
//!   2. Zeroes `*phProtector = 0` before resolution.
//!   3. Calls `BCryptResolveProviders(NULL, 0, pszRule, NULL, CRYPT_UM (1), 0, &cb, &pRefs)`.
//!      Non-zero status is returned directly.
//!   4. Checks `pRefs->rgpProviders[0]->dwInterface == 0x10004` (`NCRYPT_KEY_PROTECTION_INTERFACE`),
//!      otherwise returns `STATUS_INVALID_HANDLE` (`0xC0000008`).
//!   5. `LoadProviderEx` (RVA `0x7624`) / `_LoadInterface` (RVA `0x7a28`) resolves
//!      `GetKeyProtectionInterface` (`STATUS_ENTRYPOINT_NOT_FOUND` `0xC0000139` if absent),
//!      invokes `GetKeyProtectionInterface(pszProvider, &pTable, 0)`, checks
//!      `pTable->Version.MajorVersion >= 1` (`STATUS_NOT_SUPPORTED` `0xC00000BB` if `< 1`),
//!      and copies the 40-byte (`0x28`) 5-slot table:
//!      - `+0x00`: `BCRYPT_INTERFACE_VERSION Version` (u16 major, u16 minor, 4 bytes pad)
//!      - `+0x08`: `pfnOpenKeyProtector`
//!      - `+0x10`: `pfnCloseKeyProtector`
//!      - `+0x18`: `pfnProtectKey`
//!      - `+0x20`: `pfnUnprotectKey`
//!   6. Calls `pfnOpenKeyProtector(&hProviderProtector, pszRule, dwFlags)`. On failure, closes
//!      `hProviderProtector` if non-zero, releases the module ref, and leaves `*phProtector == 0`.
//! - `NCryptCloseKeyProtector` (RVA `0x7260`):
//!   `(hProtector: usize) -> SECURITY_STATUS`
//!   Decrements handle refcount; on zero, invokes `pfnCloseKeyProtector(hProviderProtector)` when
//!   `hProviderProtector != 0` and releases the pinned provider module.
//! - `NCryptDuplicateKeyProtectorHandle` (RVA `0x1b4c0`):
//!   `(hProtector: usize, phNewProtector: *mut usize) -> SECURITY_STATUS`
//!   Validates `hProtector` (`NTE_INVALID_HANDLE`), validates `phNewProtector`
//!   (`NTE_INVALID_PARAMETER`), increments refcount, and writes the SAME handle value to
//!   `*phNewProtector`.
//! - `NCryptProtectKey` (RVA `0x151e0`):
//!   8 arguments: `(hProtector, pRule, pbKey, cbKey, pMemPara, hWnd, ppProtectedKey, dwFlags)`.
//!   Substitutes default `NCryptAllocPara` (`cbSize = 24`, `LocalAlloc(LPTR, cb)`, `LocalFree(pv)`)
//!   when `pMemPara == NULL` and forwards to `pfnProtectKey`.
//! - `NCryptUnprotectKey` (RVA `0x15380`):
//!   7 arguments: `(hProtector, pProtectedKey, pMemPara, hWnd, ppbKey, pcbKey, dwFlags)`.
//!   Substitutes default `NCryptAllocPara` when `pMemPara == NULL` and forwards to
//!   `pfnUnprotectKey`.
//!
//! # Security & isolation boundaries
//! - Never loads unauthenticated images from disk, never accesses host secrets or credentials,
//!   and never fabricates built-in `0x10004` providers.
//! - Only dispatches into already-loaded, live, non-builtin guest PE modules pinned via
//!   `LoaderOps::add_ref_module`, with every callback verified to lie inside that exact pinned
//!   guest PE's executable code section.
//! - Uses private opaque handle IDs (never dereferences guest handles as pointers), stages all
//!   internal callback arguments/slots in guest heap (`heap::ProcessView`), re-validates guest
//!   output slots after callbacks, bounds recursion depth, and defers provider teardown when a
//!   handle is closed reentrantly or concurrently while a call is in-flight.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    NCryptAllocPara, ERROR_SUCCESS, NTE_BAD_PROVIDER, NTE_INTERNAL_ERROR, NTE_INVALID_HANDLE,
    NTE_INVALID_PARAMETER, NTE_NOT_SUPPORTED, NTE_NO_MEMORY, SECURITY_STATUS,
};
use crate::heap::ProcessView;
use crate::kernel32::guest::{
    read as guest_read, wide as guest_wide, writable as guest_writable, write as guest_write,
};
use crate::kernel32::memory::{guest_io_accessible, inaccessible, LocalAlloc, LocalFree};
use crate::kernel32::threadpool;
use crate::misc::bcrypt::{BCryptFreeBuffer, BCryptResolveProviders};
use crate::thread::defer_lock;
use crate::ProcName;
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{Arc, LazyLock, Mutex};

const NCRYPT_KEY_PROTECTION_INTERFACE: u32 = 0x0001_0004;
const CRYPT_UM: u32 = 1;
const LPTR: u32 = 0x0040;

const STATUS_INVALID_HANDLE: SECURITY_STATUS = 0xC000_0008u32 as i32;
const STATUS_NOT_SUPPORTED: SECURITY_STATUS = 0xC000_00BBu32 as i32;
const STATUS_DLL_NOT_FOUND: SECURITY_STATUS = 0xC000_0135u32 as i32;
const STATUS_ENTRYPOINT_NOT_FOUND: SECURITY_STATUS = 0xC000_0139u32 as i32;

const KEY_PROTECTION_TABLE_SIZE: usize = 40;
const MAX_RULE_CHARS: usize = 512;
const MAX_LIVE_PROTECTORS: usize = 4096;
const MAX_CALLBACK_DEPTH: usize = 16;

const _: () = {
    assert!(size_of::<usize>() == 8);
    assert!(size_of::<NCryptAllocPara>() == 24);
    assert!(KEY_PROTECTION_TABLE_SIZE == 0x28);
};

// ---------------------------------------------------------------------------
// Default NCryptAllocPara callbacks (LocalAlloc(LPTR, cb) / LocalFree(pv))
// ---------------------------------------------------------------------------

unsafe extern "win64" fn default_protector_alloc(cb_size: usize) -> *mut c_void {
    LocalAlloc(LPTR, cb_size)
}

unsafe extern "win64" fn default_protector_free(pv: *mut c_void) {
    if !pv.is_null() {
        let _ = LocalFree(pv);
    }
}

// ---------------------------------------------------------------------------
// Reentry depth guard (per-thread)
// ---------------------------------------------------------------------------

thread_local! {
    static CALLBACK_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct CallbackDepthGuard {
    prev: usize,
}

impl CallbackDepthGuard {
    fn enter(limit: usize) -> Result<Self, SECURITY_STATUS> {
        let prev = CALLBACK_DEPTH.get();
        if prev >= limit {
            return Err(NTE_INTERNAL_ERROR);
        }
        CALLBACK_DEPTH.set(prev + 1);
        Ok(Self { prev })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.set(self.prev);
    }
}

// ---------------------------------------------------------------------------
// Backend abstraction (real guest PE loader vs native unit-test mock)
// ---------------------------------------------------------------------------

trait ProtectorBackend: Send + Sync {
    fn pin_loaded_module(&self, image_name: &str) -> Result<usize, SECURITY_STATUS>;
    fn release_fn(&self) -> fn(usize);
    fn get_interface_proc(&self, hmod: usize) -> Result<usize, SECURITY_STATUS>;
    fn is_valid_proc(&self, hmod: usize, addr: usize) -> bool;
    fn is_callable_mem_fn(&self, addr: usize) -> bool;
    fn ensure_default_alloc_fns(&self) -> Result<(usize, usize), SECURITY_STATUS>;

    unsafe fn call_get_interface(
        &self,
        proc_addr: usize,
        provider_name: usize,
        out_table: usize,
        flags: u32,
    ) -> SECURITY_STATUS;

    unsafe fn call_open(
        &self,
        proc_addr: usize,
        out_handle: usize,
        rule: usize,
        flags: u32,
    ) -> SECURITY_STATUS;

    unsafe fn call_close(&self, proc_addr: usize, prov_handle: usize) -> SECURITY_STATUS;

    #[allow(clippy::too_many_arguments)]
    unsafe fn call_protect(
        &self,
        proc_addr: usize,
        prov_handle: usize,
        rule: usize,
        key: usize,
        key_len: u32,
        mem_para: usize,
        hwnd: usize,
        out_protected: usize,
        flags: u32,
    ) -> SECURITY_STATUS;

    #[allow(clippy::too_many_arguments)]
    unsafe fn call_unprotect(
        &self,
        proc_addr: usize,
        prov_handle: usize,
        protected_key: usize,
        mem_para: usize,
        hwnd: usize,
        out_key: usize,
        out_key_len: usize,
        flags: u32,
    ) -> SECURITY_STATUS;
}

struct RuntimeBackend;

static RUNTIME_BACKEND: RuntimeBackend = RuntimeBackend;

fn runtime_release_module(hmod: usize) {
    if hmod != 0 {
        if let Some(loader) = crate::try_loader() {
            let _ = loader.free_library(hmod);
        }
    }
}

fn has_path_sep(path: &str) -> bool {
    path.contains('\\') || path.contains('/')
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn image_matches_path(requested: &str, loaded: &str) -> bool {
    if has_path_sep(requested) {
        loaded.eq_ignore_ascii_case(requested)
    } else {
        basename(loaded).eq_ignore_ascii_case(requested)
    }
}

fn valid_image_query(image_name: &str) -> bool {
    !image_name.is_empty()
        && !image_name.starts_with(r"\\")
        && !image_name.starts_with("//")
        && !image_name.chars().any(|c| (c as u32) < 0x20)
        && !image_name.split(['\\', '/']).any(|seg| seg == "..")
}

impl ProtectorBackend for RuntimeBackend {
    fn pin_loaded_module(&self, image_name: &str) -> Result<usize, SECURITY_STATUS> {
        if !valid_image_query(image_name) {
            return Err(STATUS_DLL_NOT_FOUND);
        }
        let Some(loader) = crate::try_loader() else {
            return Err(STATUS_DLL_NOT_FOUND);
        };
        // Only admit already-loaded, live, non-builtin guest PE modules.
        let mut candidate = if loader
            .module_path(None)
            .is_some_and(|p| image_matches_path(image_name, &p))
        {
            loader.get_module_handle(None)
        } else {
            None
        };
        if candidate.is_none() && has_path_sep(image_name) {
            candidate = loader
                .loaded_modules()
                .into_iter()
                .find(|(_, _, win_path)| win_path.eq_ignore_ascii_case(image_name))
                .map(|(base, _, _)| base);
        }
        if candidate.is_none() {
            candidate = loader.get_module_handle(Some(image_name)).filter(|&h| {
                loader
                    .module_path(Some(h))
                    .is_some_and(|p| image_matches_path(image_name, &p))
            });
        }
        let Some(hmod) = candidate.filter(|&h| h != 0 && loader.is_module_live(h)) else {
            return Err(STATUS_DLL_NOT_FOUND);
        };
        if loader.is_builtin_module(hmod) {
            return Err(STATUS_ENTRYPOINT_NOT_FOUND);
        }
        if !loader.add_ref_module(hmod, false) {
            return Err(STATUS_DLL_NOT_FOUND);
        }
        if !loader.is_module_live(hmod)
            || loader.is_builtin_module(hmod)
            || !loader
                .module_path(Some(hmod))
                .is_some_and(|p| image_matches_path(image_name, &p))
        {
            let _ = loader.free_library(hmod);
            return Err(STATUS_DLL_NOT_FOUND);
        }
        Ok(hmod)
    }

    fn release_fn(&self) -> fn(usize) {
        runtime_release_module
    }

    fn get_interface_proc(&self, hmod: usize) -> Result<usize, SECURITY_STATUS> {
        let Some(loader) = crate::try_loader() else {
            return Err(STATUS_ENTRYPOINT_NOT_FOUND);
        };
        if !loader.is_module_live(hmod) || loader.is_builtin_module(hmod) {
            return Err(STATUS_ENTRYPOINT_NOT_FOUND);
        }
        match loader.get_proc_address(hmod, ProcName::Name("GetKeyProtectionInterface")) {
            Some(addr) if addr != 0 => Ok(addr),
            _ => Err(STATUS_ENTRYPOINT_NOT_FOUND),
        }
    }

    fn is_valid_proc(&self, hmod: usize, addr: usize) -> bool {
        if addr == 0 || !crate::has_guest_dispatcher() {
            return false;
        }
        crate::try_loader().is_some_and(|loader| {
            loader.is_module_live(hmod)
                && !loader.is_builtin_module(hmod)
                && loader.module_from_address(addr) == Some(hmod)
                && loader.is_guest_pe_code(addr)
                && threadpool::valid_callback(addr)
        })
    }

    fn is_callable_mem_fn(&self, addr: usize) -> bool {
        if addr == 0 || crate::is_unregistered_host_text(addr) {
            return false;
        }
        if crate::unwind::is_validated_guest_callback_target(addr) {
            return true;
        }
        let alloc_va = default_protector_alloc as *const () as usize;
        let free_va = default_protector_free as *const () as usize;
        addr == alloc_va || addr == free_va
    }

    fn ensure_default_alloc_fns(&self) -> Result<(usize, usize), SECURITY_STATUS> {
        let alloc_va = default_protector_alloc as *const () as usize;
        let free_va = default_protector_free as *const () as usize;
        if crate::has_native_va_registrar() {
            crate::register_native_va(alloc_va as u64, alloc_va);
            crate::register_native_va(free_va as u64, free_va);
        } else if crate::has_guest_dispatcher() {
            return Err(NTE_NOT_SUPPORTED);
        }
        if crate::is_unregistered_host_text(alloc_va) || crate::is_unregistered_host_text(free_va) {
            return Err(NTE_NOT_SUPPORTED);
        }
        Ok((alloc_va, free_va))
    }

    unsafe fn call_get_interface(
        &self,
        proc_addr: usize,
        provider_name: usize,
        out_table: usize,
        flags: u32,
    ) -> SECURITY_STATUS {
        crate::call_guest8(
            proc_addr,
            provider_name as u64,
            out_table as u64,
            flags as u64,
            0,
            0,
            0,
            0,
            0,
        ) as u32 as SECURITY_STATUS
    }

    unsafe fn call_open(
        &self,
        proc_addr: usize,
        out_handle: usize,
        rule: usize,
        flags: u32,
    ) -> SECURITY_STATUS {
        crate::call_guest8(
            proc_addr,
            out_handle as u64,
            rule as u64,
            flags as u64,
            0,
            0,
            0,
            0,
            0,
        ) as u32 as SECURITY_STATUS
    }

    unsafe fn call_close(&self, proc_addr: usize, prov_handle: usize) -> SECURITY_STATUS {
        crate::call_guest8(proc_addr, prov_handle as u64, 0, 0, 0, 0, 0, 0, 0) as u32
            as SECURITY_STATUS
    }

    unsafe fn call_protect(
        &self,
        proc_addr: usize,
        prov_handle: usize,
        rule: usize,
        key: usize,
        key_len: u32,
        mem_para: usize,
        hwnd: usize,
        out_protected: usize,
        flags: u32,
    ) -> SECURITY_STATUS {
        crate::call_guest8(
            proc_addr,
            prov_handle as u64,
            rule as u64,
            key as u64,
            key_len as u64,
            mem_para as u64,
            hwnd as u64,
            out_protected as u64,
            flags as u64,
        ) as u32 as SECURITY_STATUS
    }

    unsafe fn call_unprotect(
        &self,
        proc_addr: usize,
        prov_handle: usize,
        protected_key: usize,
        mem_para: usize,
        hwnd: usize,
        out_key: usize,
        out_key_len: usize,
        flags: u32,
    ) -> SECURITY_STATUS {
        crate::call_guest8(
            proc_addr,
            prov_handle as u64,
            protected_key as u64,
            mem_para as u64,
            hwnd as u64,
            out_key as u64,
            out_key_len as u64,
            flags as u64,
            0,
        ) as u32 as SECURITY_STATUS
    }
}

// ---------------------------------------------------------------------------
// Private handle ownership, module pinning, and deferred teardown
// ---------------------------------------------------------------------------

struct PinnedModule {
    hmod: usize,
    release: fn(usize),
}

impl Drop for PinnedModule {
    fn drop(&mut self) {
        if self.hmod != 0 {
            let hmod = self.hmod;
            self.hmod = 0;
            (self.release)(hmod);
        }
    }
}

struct ProtectorInner {
    backend: &'static dyn ProtectorBackend,
    module: PinnedModule,
    provider_handle: usize,
    pfn_close: usize,
    pfn_protect: usize,
    pfn_unprotect: usize,
}

struct HandleSlot {
    inner: Arc<ProtectorInner>,
    handle_refs: usize,
    in_flight: usize,
}

struct DrainingSlot {
    inner: Arc<ProtectorInner>,
    in_flight: usize,
}

struct ProtectorTable {
    next_handle: usize,
    live: HashMap<usize, HandleSlot>,
    draining: HashMap<usize, DrainingSlot>,
}

impl ProtectorTable {
    fn new() -> Self {
        Self {
            next_handle: 0x4B50_0001,
            live: HashMap::new(),
            draining: HashMap::new(),
        }
    }

    fn total_count(&self) -> usize {
        self.live.len().saturating_add(self.draining.len())
    }

    fn allocate_handle(&mut self) -> Option<usize> {
        for _ in 0..=MAX_LIVE_PROTECTORS {
            let candidate = self.next_handle;
            self.next_handle = self.next_handle.wrapping_add(2);
            if self.next_handle == 0 {
                self.next_handle = 0x4B50_0001;
            }
            if candidate != 0
                && !self.live.contains_key(&candidate)
                && !self.draining.contains_key(&candidate)
            {
                return Some(candidate);
            }
        }
        None
    }
}

static PROTECTORS: LazyLock<Mutex<ProtectorTable>> =
    LazyLock::new(|| Mutex::new(ProtectorTable::new()));

struct InFlightGuard {
    handle: usize,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let to_close = {
            let mut table = defer_lock(&PROTECTORS);
            if let Some(slot) = table.live.get_mut(&self.handle) {
                slot.in_flight = slot.in_flight.saturating_sub(1);
                None
            } else if let Some(drain) = table.draining.get_mut(&self.handle) {
                drain.in_flight = drain.in_flight.saturating_sub(1);
                if drain.in_flight == 0 {
                    table.draining.remove(&self.handle).map(|d| d.inner)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(inner) = to_close {
            unsafe {
                finish_close_protector(&inner);
            }
        }
    }
}

unsafe fn finish_close_protector(inner: &ProtectorInner) {
    if inner.provider_handle != 0
        && inner
            .backend
            .is_valid_proc(inner.module.hmod, inner.pfn_close)
    {
        if let Ok(_depth) = CallbackDepthGuard::enter(MAX_CALLBACK_DEPTH + 4) {
            let _ = inner
                .backend
                .call_close(inner.pfn_close, inner.provider_handle);
        }
    }
}

struct BCryptBufGuard(*mut u8);

impl Drop for BCryptBufGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BCryptFreeBuffer(self.0.cast());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Checked bounded guest helpers
// ---------------------------------------------------------------------------

fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a_len != 0 && b_len != 0 && a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

unsafe fn read_bounded_wide_units(ptr: *const u16) -> Result<(Vec<u16>, String), SECURITY_STATUS> {
    if ptr.is_null() {
        return Err(NTE_INVALID_PARAMETER);
    }
    let units = guest_wide(ptr, MAX_RULE_CHARS).map_err(|_| NTE_INVALID_PARAMETER)?;
    if units.is_empty() {
        return Err(NTE_INVALID_PARAMETER);
    }
    let text = String::from_utf16(&units).map_err(|_| NTE_INVALID_PARAMETER)?;
    Ok((units, text))
}

unsafe fn read_usize_at(base: usize, offset: usize) -> Result<usize, SECURITY_STATUS> {
    let addr = base.checked_add(offset).ok_or(NTE_INVALID_PARAMETER)?;
    let bytes = guest_read::<8>(addr as *const u8).map_err(|_| NTE_INVALID_PARAMETER)?;
    Ok(usize::from_le_bytes(bytes))
}

unsafe fn read_u32_at(base: usize, offset: usize) -> Result<u32, SECURITY_STATUS> {
    let addr = base.checked_add(offset).ok_or(NTE_INVALID_PARAMETER)?;
    let bytes = guest_read::<4>(addr as *const u8).map_err(|_| NTE_INVALID_PARAMETER)?;
    Ok(u32::from_le_bytes(bytes))
}

unsafe fn validate_caller_mem_para(
    p_mem_para: *const NCryptAllocPara,
    backend: &dyn ProtectorBackend,
) -> Result<(), SECURITY_STATUS> {
    let bytes = guest_read::<24>(p_mem_para.cast()).map_err(|_| NTE_INVALID_PARAMETER)?;
    let cb_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let pfn_alloc = usize::from_le_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    let pfn_free = usize::from_le_bytes([
        bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22], bytes[23],
    ]);
    if cb_size != size_of::<NCryptAllocPara>() as u32
        || !backend.is_callable_mem_fn(pfn_alloc)
        || !backend.is_callable_mem_fn(pfn_free)
    {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn stage_default_alloc_para(
    backend: &dyn ProtectorBackend,
) -> Result<ProcessView, SECURITY_STATUS> {
    let (alloc_va, free_va) = backend.ensure_default_alloc_fns()?;
    let view = ProcessView::new(size_of::<NCryptAllocPara>()).ok_or(NTE_NO_MEMORY)?;
    let para = NCryptAllocPara {
        cb_size: size_of::<NCryptAllocPara>() as u32,
        pfn_alloc: alloc_va,
        pfn_free: free_va,
    };
    view.as_ptr()
        .cast::<NCryptAllocPara>()
        .write_unaligned(para);
    Ok(view)
}

fn parse_function_table(
    bytes: &[u8; KEY_PROTECTION_TABLE_SIZE],
    hmod: usize,
    backend: &dyn ProtectorBackend,
) -> Result<(usize, usize, usize, usize), SECURITY_STATUS> {
    let major = u16::from_le_bytes([bytes[0], bytes[1]]);
    if major < 1 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let pfn_open = usize::from_le_bytes(bytes[8..16].try_into().unwrap());
    let pfn_close = usize::from_le_bytes(bytes[16..24].try_into().unwrap());
    let pfn_protect = usize::from_le_bytes(bytes[24..32].try_into().unwrap());
    let pfn_unprotect = usize::from_le_bytes(bytes[32..40].try_into().unwrap());
    for fn_addr in [pfn_open, pfn_close, pfn_protect, pfn_unprotect] {
        if !backend.is_valid_proc(hmod, fn_addr) {
            return Err(NTE_BAD_PROVIDER);
        }
    }
    Ok((pfn_open, pfn_close, pfn_protect, pfn_unprotect))
}

// ---------------------------------------------------------------------------
// Core implementations
// ---------------------------------------------------------------------------

unsafe fn open_key_protector_with(
    ph_protector: *mut usize,
    psz_rule: *const u16,
    dw_flags: u32,
    backend: &'static dyn ProtectorBackend,
) -> SECURITY_STATUS {
    if ph_protector.is_null() || !guest_writable(ph_protector, size_of::<usize>()) {
        return NTE_INVALID_PARAMETER;
    }
    let (rule_units, _rule_text) = match read_bounded_wide_units(psz_rule) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let rule_bytes = match rule_units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
    {
        Some(n) => n,
        None => return NTE_INVALID_PARAMETER,
    };
    if spans_overlap(
        ph_protector as usize,
        size_of::<usize>(),
        psz_rule as usize,
        rule_bytes,
    ) {
        return NTE_INVALID_PARAMETER;
    }

    // Invalidate output slot before resolution / callbacks (matches Win11 RVA 0xcd95).
    if guest_write(ph_protector, &0usize.to_le_bytes()).is_err() {
        return NTE_INVALID_PARAMETER;
    }

    let _depth = match CallbackDepthGuard::enter(MAX_CALLBACK_DEPTH) {
        Ok(g) => g,
        Err(st) => return st,
    };

    if defer_lock(&PROTECTORS).total_count() >= MAX_LIVE_PROTECTORS {
        return NTE_NO_MEMORY;
    }

    let Some(rule_view) = ProcessView::wide(&rule_units) else {
        return NTE_NO_MEMORY;
    };

    // Resolve via real BCryptResolveProviders(NULL, 0, pszRule, NULL, CRYPT_UM, 0, &cb, &pRefs).
    let mut cb_refs: u32 = 0;
    let mut p_refs: *mut u8 = ptr::null_mut();
    let resolve_status = BCryptResolveProviders(
        ptr::null(),
        0,
        rule_view.as_ptr().cast(),
        ptr::null(),
        CRYPT_UM,
        0,
        &mut cb_refs,
        &mut p_refs,
    );
    let _refs_guard = BCryptBufGuard(p_refs);
    if resolve_status != ERROR_SUCCESS {
        return resolve_status;
    }
    if p_refs.is_null() || (cb_refs as usize) < 16 {
        return STATUS_INVALID_HANDLE;
    }

    let refs_base = p_refs as usize;
    let count = match read_u32_at(refs_base, 0) {
        Ok(c) => c,
        Err(_) => return STATUS_INVALID_HANDLE,
    };
    let arr_ptr = match read_usize_at(refs_base, 8) {
        Ok(p) if p != 0 => p,
        _ => return STATUS_INVALID_HANDLE,
    };
    if count == 0 {
        return STATUS_INVALID_HANDLE;
    }
    let first_ref = match read_usize_at(arr_ptr, 0) {
        Ok(p) if p != 0 => p,
        _ => return STATUS_INVALID_HANDLE,
    };

    // Check first resolved interface == 0x10004 (Win11 RVA 0xcde4 -> STATUS_INVALID_HANDLE).
    let dw_interface = match read_u32_at(first_ref, 0) {
        Ok(v) => v,
        Err(_) => return STATUS_INVALID_HANDLE,
    };
    if dw_interface != NCRYPT_KEY_PROTECTION_INTERFACE {
        return STATUS_INVALID_HANDLE;
    }

    let psz_provider = match read_usize_at(first_ref, 16) {
        Ok(p) if p != 0 => p as *const u16,
        _ => return NTE_BAD_PROVIDER,
    };
    let (provider_units, _provider_name) = match read_bounded_wide_units(psz_provider) {
        Ok(v) => v,
        Err(_) => return NTE_BAD_PROVIDER,
    };
    let p_um = match read_usize_at(first_ref, 40) {
        Ok(p) if p != 0 => p,
        _ => return NTE_BAD_PROVIDER,
    };
    let psz_image = match read_usize_at(p_um, 0) {
        Ok(p) if p != 0 => p as *const u16,
        _ => return NTE_BAD_PROVIDER,
    };
    let (_image_units, image_name) = match read_bounded_wide_units(psz_image) {
        Ok(v) => v,
        Err(_) => return NTE_BAD_PROVIDER,
    };
    drop(_refs_guard);

    // Pin the exact already-loaded guest PE module.
    let hmod = match backend.pin_loaded_module(&image_name) {
        Ok(h) => h,
        Err(st) => return st,
    };
    let pinned = PinnedModule {
        hmod,
        release: backend.release_fn(),
    };

    let get_iface_fn = match backend.get_interface_proc(pinned.hmod) {
        Ok(addr) => addr,
        Err(st) => return st,
    };
    if !backend.is_valid_proc(pinned.hmod, get_iface_fn) {
        return NTE_BAD_PROVIDER;
    }

    // Stage provider name and table output pointer in guest process heap.
    let Some(provider_view) = ProcessView::wide(&provider_units) else {
        return NTE_NO_MEMORY;
    };
    let Some(table_slot) = ProcessView::new(size_of::<usize>()) else {
        return NTE_NO_MEMORY;
    };

    let iface_status = backend.call_get_interface(
        get_iface_fn,
        provider_view.as_ptr() as usize,
        table_slot.as_ptr() as usize,
        0,
    );
    if iface_status < 0 {
        return iface_status;
    }

    let table_addr = match read_usize_at(table_slot.as_ptr() as usize, 0) {
        Ok(addr) if addr != 0 => addr,
        _ => return NTE_BAD_PROVIDER,
    };
    let table_bytes = match guest_read::<KEY_PROTECTION_TABLE_SIZE>(table_addr as *const u8) {
        Ok(b) => b,
        Err(_) => return NTE_BAD_PROVIDER,
    };
    let (pfn_open, pfn_close, pfn_protect, pfn_unprotect) =
        match parse_function_table(&table_bytes, pinned.hmod, backend) {
            Ok(fns) => fns,
            Err(st) => return st,
        };

    // Stage provider handle output slot in guest process heap.
    let Some(prov_handle_slot) = ProcessView::new(size_of::<usize>()) else {
        return NTE_NO_MEMORY;
    };

    let open_status = backend.call_open(
        pfn_open,
        prov_handle_slot.as_ptr() as usize,
        rule_view.as_ptr() as usize,
        dw_flags,
    );
    let provider_handle = read_usize_at(prov_handle_slot.as_ptr() as usize, 0).unwrap_or(0);
    if open_status != ERROR_SUCCESS {
        if provider_handle != 0 && backend.is_valid_proc(pinned.hmod, pfn_close) {
            let _ = backend.call_close(pfn_close, provider_handle);
        }
        return open_status;
    }

    // Re-validate output pointer after guest callbacks (protects against mid-call VirtualProtect/Free).
    let rollback = |pinned_mod: PinnedModule| {
        if provider_handle != 0 && backend.is_valid_proc(pinned_mod.hmod, pfn_close) {
            let _ = backend.call_close(pfn_close, provider_handle);
        }
        drop(pinned_mod);
    };

    if !guest_writable(ph_protector, size_of::<usize>()) {
        rollback(pinned);
        return NTE_INVALID_PARAMETER;
    }

    let inner = Arc::new(ProtectorInner {
        backend,
        module: pinned,
        provider_handle,
        pfn_close,
        pfn_protect,
        pfn_unprotect,
    });

    let handle_result = {
        let mut table = defer_lock(&PROTECTORS);
        if table.total_count() >= MAX_LIVE_PROTECTORS {
            Err(NTE_NO_MEMORY)
        } else if let Some(handle) = table.allocate_handle() {
            if guest_write(ph_protector, &handle.to_le_bytes()).is_err() {
                Err(NTE_INVALID_PARAMETER)
            } else {
                table.live.insert(
                    handle,
                    HandleSlot {
                        inner: Arc::clone(&inner),
                        handle_refs: 1,
                        in_flight: 0,
                    },
                );
                Ok(handle)
            }
        } else {
            Err(NTE_NO_MEMORY)
        }
    };

    match handle_result {
        Ok(_) => ERROR_SUCCESS,
        Err(st) => {
            finish_close_protector(&inner);
            st
        }
    }
}

fn acquire_in_flight(
    h_protector: usize,
) -> Result<(Arc<ProtectorInner>, InFlightGuard), SECURITY_STATUS> {
    if h_protector == 0 {
        return Err(NTE_INVALID_HANDLE);
    }
    let mut table = defer_lock(&PROTECTORS);
    let Some(slot) = table.live.get_mut(&h_protector) else {
        return Err(NTE_INVALID_HANDLE);
    };
    if slot.inner.provider_handle == 0 {
        return Err(NTE_INVALID_HANDLE);
    }
    slot.in_flight = slot.in_flight.checked_add(1).ok_or(NTE_NO_MEMORY)?;
    let inner = Arc::clone(&slot.inner);
    Ok((
        inner,
        InFlightGuard {
            handle: h_protector,
        },
    ))
}

// ---------------------------------------------------------------------------
// Public Win64 exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NCryptOpenKeyProtector(
    ph_protector: *mut usize,
    psz_rule: *const u16,
    dw_flags: u32,
) -> SECURITY_STATUS {
    open_key_protector_with(ph_protector, psz_rule, dw_flags, &RUNTIME_BACKEND)
}

pub unsafe extern "win64" fn NCryptCloseKeyProtector(h_protector: usize) -> SECURITY_STATUS {
    if h_protector == 0 {
        return NTE_INVALID_HANDLE;
    }
    let to_close = {
        let mut table = defer_lock(&PROTECTORS);
        let Some(slot) = table.live.get_mut(&h_protector) else {
            return NTE_INVALID_HANDLE;
        };
        slot.handle_refs = slot.handle_refs.saturating_sub(1);
        if slot.handle_refs > 0 {
            return ERROR_SUCCESS;
        }
        let removed = table.live.remove(&h_protector).unwrap();
        if removed.in_flight == 0 {
            Some(removed.inner)
        } else {
            table.draining.insert(
                h_protector,
                DrainingSlot {
                    inner: removed.inner,
                    in_flight: removed.in_flight,
                },
            );
            None
        }
    };
    if let Some(inner) = to_close {
        finish_close_protector(&inner);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptDuplicateKeyProtectorHandle(
    h_protector: usize,
    ph_new_protector: *mut usize,
) -> SECURITY_STATUS {
    if h_protector == 0 {
        return NTE_INVALID_HANDLE;
    }
    let mut table = defer_lock(&PROTECTORS);
    let Some(slot) = table.live.get_mut(&h_protector) else {
        return NTE_INVALID_HANDLE;
    };
    if ph_new_protector.is_null() || !guest_writable(ph_new_protector, size_of::<usize>()) {
        return NTE_INVALID_PARAMETER;
    }
    let Some(next_refs) = slot.handle_refs.checked_add(1) else {
        return NTE_NO_MEMORY;
    };
    if guest_write(ph_new_protector, &h_protector.to_le_bytes()).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    slot.handle_refs = next_refs;
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NCryptProtectKey(
    h_protector: usize,
    p_rule: *const c_void,
    pb_key: *const u8,
    cb_key: u32,
    p_mem_para: *const NCryptAllocPara,
    h_wnd: usize,
    pp_protected_key: *mut *mut c_void,
    dw_flags: u32,
) -> SECURITY_STATUS {
    let (inner, _in_flight) = match acquire_in_flight(h_protector) {
        Ok(v) => v,
        Err(st) => return st,
    };

    if pp_protected_key.is_null() || !guest_writable(pp_protected_key, size_of::<usize>()) {
        return NTE_INVALID_PARAMETER;
    }
    if p_rule.is_null() || inaccessible(p_rule as usize, 1, false).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    if cb_key > 0 {
        if pb_key.is_null()
            || !guest_io_accessible(pb_key as usize, cb_key as usize, false)
            || spans_overlap(
                pb_key as usize,
                cb_key as usize,
                pp_protected_key as usize,
                size_of::<usize>(),
            )
        {
            return NTE_INVALID_PARAMETER;
        }
    }
    if !p_mem_para.is_null() {
        if spans_overlap(
            p_mem_para as usize,
            size_of::<NCryptAllocPara>(),
            pp_protected_key as usize,
            size_of::<usize>(),
        ) {
            return NTE_INVALID_PARAMETER;
        }
        if let Err(st) = validate_caller_mem_para(p_mem_para, inner.backend) {
            return st;
        }
    }

    if guest_write(pp_protected_key, &0usize.to_le_bytes()).is_err() {
        return NTE_INVALID_PARAMETER;
    }

    let _depth = match CallbackDepthGuard::enter(MAX_CALLBACK_DEPTH) {
        Ok(g) => g,
        Err(st) => return st,
    };

    let default_para_view = if p_mem_para.is_null() {
        match stage_default_alloc_para(inner.backend) {
            Ok(v) => Some(v),
            Err(st) => return st,
        }
    } else {
        None
    };
    let mem_para_arg = match &default_para_view {
        Some(v) => v.as_ptr() as usize,
        None => p_mem_para as usize,
    };

    if !inner
        .backend
        .is_valid_proc(inner.module.hmod, inner.pfn_protect)
    {
        return NTE_BAD_PROVIDER;
    }

    let status = inner.backend.call_protect(
        inner.pfn_protect,
        inner.provider_handle,
        p_rule as usize,
        pb_key as usize,
        cb_key,
        mem_para_arg,
        h_wnd,
        pp_protected_key as usize,
        dw_flags,
    );

    if !guest_writable(pp_protected_key, size_of::<usize>()) {
        return NTE_INVALID_PARAMETER;
    }
    if status != ERROR_SUCCESS {
        let _ = guest_write(pp_protected_key, &0usize.to_le_bytes());
    }
    status
}

pub unsafe extern "win64" fn NCryptUnprotectKey(
    h_protector: usize,
    p_protected_key: *const c_void,
    p_mem_para: *const NCryptAllocPara,
    h_wnd: usize,
    ppb_key: *mut *mut u8,
    pcb_key: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    let (inner, _in_flight) = match acquire_in_flight(h_protector) {
        Ok(v) => v,
        Err(st) => return st,
    };

    if ppb_key.is_null()
        || pcb_key.is_null()
        || !guest_writable(ppb_key, size_of::<usize>())
        || !guest_writable(pcb_key, size_of::<u32>())
        || spans_overlap(
            ppb_key as usize,
            size_of::<usize>(),
            pcb_key as usize,
            size_of::<u32>(),
        )
    {
        return NTE_INVALID_PARAMETER;
    }
    if p_protected_key.is_null()
        || inaccessible(p_protected_key as usize, 1, false).is_some()
        || spans_overlap(
            p_protected_key as usize,
            1,
            ppb_key as usize,
            size_of::<usize>(),
        )
        || spans_overlap(
            p_protected_key as usize,
            1,
            pcb_key as usize,
            size_of::<u32>(),
        )
    {
        return NTE_INVALID_PARAMETER;
    }
    if !p_mem_para.is_null() {
        if spans_overlap(
            p_mem_para as usize,
            size_of::<NCryptAllocPara>(),
            ppb_key as usize,
            size_of::<usize>(),
        ) || spans_overlap(
            p_mem_para as usize,
            size_of::<NCryptAllocPara>(),
            pcb_key as usize,
            size_of::<u32>(),
        ) {
            return NTE_INVALID_PARAMETER;
        }
        if let Err(st) = validate_caller_mem_para(p_mem_para, inner.backend) {
            return st;
        }
    }

    if guest_write(ppb_key, &0usize.to_le_bytes()).is_err()
        || guest_write(pcb_key, &0u32.to_le_bytes()).is_err()
    {
        return NTE_INVALID_PARAMETER;
    }

    let _depth = match CallbackDepthGuard::enter(MAX_CALLBACK_DEPTH) {
        Ok(g) => g,
        Err(st) => return st,
    };

    let default_para_view = if p_mem_para.is_null() {
        match stage_default_alloc_para(inner.backend) {
            Ok(v) => Some(v),
            Err(st) => return st,
        }
    } else {
        None
    };
    let mem_para_arg = match &default_para_view {
        Some(v) => v.as_ptr() as usize,
        None => p_mem_para as usize,
    };

    if !inner
        .backend
        .is_valid_proc(inner.module.hmod, inner.pfn_unprotect)
    {
        return NTE_BAD_PROVIDER;
    }

    let status = inner.backend.call_unprotect(
        inner.pfn_unprotect,
        inner.provider_handle,
        p_protected_key as usize,
        mem_para_arg,
        h_wnd,
        ppb_key as usize,
        pcb_key as usize,
        dw_flags,
    );

    let key_valid = guest_writable(ppb_key, size_of::<usize>());
    let len_valid = guest_writable(pcb_key, size_of::<u32>());
    if status != ERROR_SUCCESS || !key_valid || !len_valid {
        if key_valid {
            let _ = guest_write(ppb_key, &0usize.to_le_bytes());
        }
        if len_valid {
            let _ = guest_write(pcb_key, &0u32.to_le_bytes());
        }
        if !key_valid || !len_valid {
            return NTE_INVALID_PARAMETER;
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::bcrypt::{BCryptRegisterProvider, BCryptUnregisterProvider};
    use crate::strings::{from_wide, to_wide_z as w};
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    const MOCK_HMOD: usize = 0x7700_0000;
    const MOCK_GET_IFACE: usize = 0x7700_1000;
    const MOCK_OPEN: usize = 0x7700_1010;
    const MOCK_CLOSE: usize = 0x7700_1020;
    const MOCK_PROTECT: usize = 0x7700_1030;
    const MOCK_UNPROTECT: usize = 0x7700_1040;
    const MOCK_FOREIGN_FN: usize = 0x8800_1000;
    const NTE_BAD_DATA: SECURITY_STATUS = 0x8009_0005u32 as i32;
    const STATUS_NOT_FOUND: SECURITY_STATUS = 0xC000_0225u32 as i32;

    const MOCK_BLOB_MAGIC: u32 = 0x3531_3250; // "P215"

    #[repr(C)]
    struct MockTable {
        major: u16,
        minor: u16,
        pad: u32,
        open: usize,
        close: usize,
        protect: usize,
        unprotect: usize,
    }

    const _: () = assert!(size_of::<MockTable>() == KEY_PROTECTION_TABLE_SIZE);

    static MOCK_TABLE: Mutex<MockTable> = Mutex::new(MockTable {
        major: 1,
        minor: 0,
        pad: 0,
        open: MOCK_OPEN,
        close: MOCK_CLOSE,
        protect: MOCK_PROTECT,
        unprotect: MOCK_UNPROTECT,
    });

    static MOCK_STATE: Mutex<MockState> = Mutex::new(MockState::new());
    static MODULE_PIN_REFS: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_FREE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static NEXT_PROV_HANDLE: AtomicUsize = AtomicUsize::new(0x9001);
    static REENTRY_TARGET_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static REENTRY_CLOSE_STATUS: AtomicI32 = AtomicI32::new(-1);
    static REENTRY_DUP_AFTER_CLOSE: AtomicI32 = AtomicI32::new(-1);
    static INVALIDATE_OUT_ADDR: AtomicUsize = AtomicUsize::new(0);

    struct MockState {
        loaded_image: &'static str,
        missing_export: bool,
        get_iface_status: SECURITY_STATUS,
        return_null_table: bool,
        open_status: SECURITY_STATUS,
        open_zero_handle: bool,
        open_partial_on_fail: bool,
        protect_status: SECURITY_STATUS,
        unprotect_status: SECURITY_STATUS,
        reenter_close_in_protect: bool,
        reenter_open_infinitely: bool,
        open_calls: usize,
        close_calls: usize,
        protect_calls: usize,
        unprotect_calls: usize,
        last_flags: u32,
        last_hwnd: usize,
        last_rule_tag: u32,
        last_closed_handle: usize,
        xor_mask: u8,
    }

    impl MockState {
        const fn new() -> Self {
            Self {
                loaded_image: "mock_protect215.dll",
                missing_export: false,
                get_iface_status: ERROR_SUCCESS,
                return_null_table: false,
                open_status: ERROR_SUCCESS,
                open_zero_handle: false,
                open_partial_on_fail: false,
                protect_status: ERROR_SUCCESS,
                unprotect_status: ERROR_SUCCESS,
                reenter_close_in_protect: false,
                reenter_open_infinitely: false,
                open_calls: 0,
                close_calls: 0,
                protect_calls: 0,
                unprotect_calls: 0,
                last_flags: 0,
                last_hwnd: 0,
                last_rule_tag: 0,
                last_closed_handle: 0,
                xor_mask: 0x5A,
            }
        }
    }

    fn reset_mock() {
        *MOCK_STATE.lock().unwrap() = MockState::new();
        *MOCK_TABLE.lock().unwrap() = MockTable {
            major: 1,
            minor: 0,
            pad: 0,
            open: MOCK_OPEN,
            close: MOCK_CLOSE,
            protect: MOCK_PROTECT,
            unprotect: MOCK_UNPROTECT,
        };
        MODULE_PIN_REFS.store(0, Ordering::SeqCst);
        CUSTOM_ALLOC_CALLS.store(0, Ordering::SeqCst);
        CUSTOM_FREE_CALLS.store(0, Ordering::SeqCst);
        REENTRY_TARGET_HANDLE.store(0, Ordering::SeqCst);
        REENTRY_CLOSE_STATUS.store(-1, Ordering::SeqCst);
        REENTRY_DUP_AFTER_CLOSE.store(-1, Ordering::SeqCst);
        INVALIDATE_OUT_ADDR.store(0, Ordering::SeqCst);
    }

    fn mock_release_module(hmod: usize) {
        assert_eq!(hmod, MOCK_HMOD);
        let prev = MODULE_PIN_REFS.fetch_sub(1, Ordering::SeqCst);
        assert!(prev > 0, "module ref underflow");
    }

    unsafe extern "win64" fn test_custom_alloc(cb: usize) -> *mut c_void {
        CUSTOM_ALLOC_CALLS.fetch_add(1, Ordering::SeqCst);
        LocalAlloc(LPTR, cb)
    }

    unsafe extern "win64" fn test_custom_free(pv: *mut c_void) {
        CUSTOM_FREE_CALLS.fetch_add(1, Ordering::SeqCst);
        if !pv.is_null() {
            let _ = LocalFree(pv);
        }
    }

    struct MockBackend;
    static MOCK_BACKEND: MockBackend = MockBackend;

    // Heap-resident copy of MockTable returned by GetKeyProtectionInterface.
    static MOCK_TABLE_VIEW: LazyLock<Mutex<usize>> = LazyLock::new(|| Mutex::new(0));

    impl ProtectorBackend for MockBackend {
        fn pin_loaded_module(&self, image_name: &str) -> Result<usize, SECURITY_STATUS> {
            let expected = MOCK_STATE.lock().unwrap().loaded_image;
            if image_name.eq_ignore_ascii_case(expected) {
                MODULE_PIN_REFS.fetch_add(1, Ordering::SeqCst);
                Ok(MOCK_HMOD)
            } else {
                Err(STATUS_DLL_NOT_FOUND)
            }
        }

        fn release_fn(&self) -> fn(usize) {
            mock_release_module
        }

        fn get_interface_proc(&self, hmod: usize) -> Result<usize, SECURITY_STATUS> {
            if hmod != MOCK_HMOD || MOCK_STATE.lock().unwrap().missing_export {
                return Err(STATUS_ENTRYPOINT_NOT_FOUND);
            }
            Ok(MOCK_GET_IFACE)
        }

        fn is_valid_proc(&self, hmod: usize, addr: usize) -> bool {
            hmod == MOCK_HMOD
                && matches!(
                    addr,
                    MOCK_GET_IFACE | MOCK_OPEN | MOCK_CLOSE | MOCK_PROTECT | MOCK_UNPROTECT
                )
        }

        fn is_callable_mem_fn(&self, addr: usize) -> bool {
            addr == test_custom_alloc as *const () as usize
                || addr == test_custom_free as *const () as usize
                || addr == default_protector_alloc as *const () as usize
                || addr == default_protector_free as *const () as usize
        }

        fn ensure_default_alloc_fns(&self) -> Result<(usize, usize), SECURITY_STATUS> {
            Ok((
                default_protector_alloc as *const () as usize,
                default_protector_free as *const () as usize,
            ))
        }

        unsafe fn call_get_interface(
            &self,
            proc_addr: usize,
            provider_name: usize,
            out_table: usize,
            flags: u32,
        ) -> SECURITY_STATUS {
            assert_eq!(proc_addr, MOCK_GET_IFACE);
            assert_eq!(flags, 0);
            assert!(!from_wide(provider_name as *const u16).is_empty());
            let (st, null_tbl) = {
                let s = MOCK_STATE.lock().unwrap();
                (s.get_iface_status, s.return_null_table)
            };
            if st < 0 {
                return st;
            }
            if null_tbl {
                (out_table as *mut usize).write_unaligned(0);
                return ERROR_SUCCESS;
            }
            let mut slot = MOCK_TABLE_VIEW.lock().unwrap();
            if *slot == 0 {
                *slot = LocalAlloc(LPTR, KEY_PROTECTION_TABLE_SIZE) as usize;
            }
            let tbl = MOCK_TABLE.lock().unwrap();
            (*slot as *mut MockTable).write_unaligned(MockTable {
                major: tbl.major,
                minor: tbl.minor,
                pad: tbl.pad,
                open: tbl.open,
                close: tbl.close,
                protect: tbl.protect,
                unprotect: tbl.unprotect,
            });
            (out_table as *mut usize).write_unaligned(*slot);
            ERROR_SUCCESS
        }

        unsafe fn call_open(
            &self,
            proc_addr: usize,
            out_handle: usize,
            rule: usize,
            flags: u32,
        ) -> SECURITY_STATUS {
            assert_eq!(proc_addr, MOCK_OPEN);
            assert!(!from_wide(rule as *const u16).is_empty());
            let (st, zero_h, partial, reenter_open) = {
                let mut s = MOCK_STATE.lock().unwrap();
                s.open_calls += 1;
                s.last_flags = flags;
                (
                    s.open_status,
                    s.open_zero_handle,
                    s.open_partial_on_fail,
                    s.reenter_open_infinitely,
                )
            };
            if reenter_open {
                let mut nested = 0usize;
                return open_key_protector_with(
                    &mut nested,
                    rule as *const u16,
                    flags,
                    &MOCK_BACKEND,
                );
            }
            let inv_addr = INVALIDATE_OUT_ADDR.swap(0, Ordering::SeqCst);
            if inv_addr != 0 {
                let mut old = 0u32;
                assert_ne!(
                    VirtualProtect(inv_addr as *mut c_void, 0x4000, PAGE_READONLY, &mut old),
                    0
                );
            }
            if st != ERROR_SUCCESS {
                if partial {
                    let h = NEXT_PROV_HANDLE.fetch_add(1, Ordering::SeqCst);
                    (out_handle as *mut usize).write_unaligned(h);
                }
                return st;
            }
            let h = if zero_h {
                0
            } else {
                NEXT_PROV_HANDLE.fetch_add(1, Ordering::SeqCst)
            };
            (out_handle as *mut usize).write_unaligned(h);
            ERROR_SUCCESS
        }

        unsafe fn call_close(&self, proc_addr: usize, prov_handle: usize) -> SECURITY_STATUS {
            assert_eq!(proc_addr, MOCK_CLOSE);
            assert_ne!(prov_handle, 0);
            let mut s = MOCK_STATE.lock().unwrap();
            s.close_calls += 1;
            s.last_closed_handle = prov_handle;
            ERROR_SUCCESS
        }

        unsafe fn call_protect(
            &self,
            proc_addr: usize,
            prov_handle: usize,
            rule: usize,
            key: usize,
            key_len: u32,
            mem_para: usize,
            hwnd: usize,
            out_protected: usize,
            flags: u32,
        ) -> SECURITY_STATUS {
            assert_eq!(proc_addr, MOCK_PROTECT);
            assert_ne!(prov_handle, 0);
            let (st, mask, reenter_close) = {
                let mut s = MOCK_STATE.lock().unwrap();
                s.protect_calls += 1;
                s.last_flags = flags;
                s.last_hwnd = hwnd;
                s.last_rule_tag = (rule as *const u32).read_unaligned();
                (s.protect_status, s.xor_mask, s.reenter_close_in_protect)
            };
            if reenter_close {
                let h = REENTRY_TARGET_HANDLE.load(Ordering::SeqCst);
                let close_st = NCryptCloseKeyProtector(h);
                REENTRY_CLOSE_STATUS.store(close_st, Ordering::SeqCst);
                // Reentrant close must have removed the handle immediately while
                // deferring pfn_close until this protect call finishes.
                let mut dup = 0usize;
                let dup_st = NCryptDuplicateKeyProtectorHandle(h, &mut dup);
                REENTRY_DUP_AFTER_CLOSE.store(dup_st, Ordering::SeqCst);
                assert_eq!(MOCK_STATE.lock().unwrap().close_calls, 0);
                assert!(MODULE_PIN_REFS.load(Ordering::SeqCst) >= 1);
            }
            if st != ERROR_SUCCESS {
                (out_protected as *mut usize).write_unaligned(0xDEAD_BEEF);
                return st;
            }
            let para = (mem_para as *const NCryptAllocPara).read_unaligned();
            assert_eq!(para.cb_size, size_of::<NCryptAllocPara>() as u32);
            let alloc_fn: unsafe extern "win64" fn(usize) -> *mut c_void =
                std::mem::transmute(para.pfn_alloc);
            let total = 8usize + key_len as usize;
            let buf = alloc_fn(total) as *mut u8;
            assert!(!buf.is_null());
            buf.cast::<u32>().write_unaligned(MOCK_BLOB_MAGIC);
            buf.add(4).cast::<u32>().write_unaligned(key_len);
            for i in 0..key_len as usize {
                let b = (key as *const u8).add(i).read_unaligned();
                buf.add(8 + i)
                    .write_unaligned(b ^ mask ^ (prov_handle as u8));
            }
            (out_protected as *mut *mut c_void).write_unaligned(buf.cast());
            ERROR_SUCCESS
        }

        unsafe fn call_unprotect(
            &self,
            proc_addr: usize,
            prov_handle: usize,
            protected_key: usize,
            mem_para: usize,
            hwnd: usize,
            out_key: usize,
            out_key_len: usize,
            flags: u32,
        ) -> SECURITY_STATUS {
            assert_eq!(proc_addr, MOCK_UNPROTECT);
            assert_ne!(prov_handle, 0);
            let (st, mask) = {
                let mut s = MOCK_STATE.lock().unwrap();
                s.unprotect_calls += 1;
                s.last_flags = flags;
                s.last_hwnd = hwnd;
                (s.unprotect_status, s.xor_mask)
            };
            if st != ERROR_SUCCESS {
                (out_key as *mut usize).write_unaligned(0xBEEF);
                (out_key_len as *mut u32).write_unaligned(99);
                return st;
            }
            let blob = protected_key as *const u8;
            let magic = blob.cast::<u32>().read_unaligned();
            if magic != MOCK_BLOB_MAGIC {
                return NTE_BAD_DATA;
            }
            let key_len = blob.add(4).cast::<u32>().read_unaligned();
            let para = (mem_para as *const NCryptAllocPara).read_unaligned();
            assert_eq!(para.cb_size, size_of::<NCryptAllocPara>() as u32);
            let alloc_fn: unsafe extern "win64" fn(usize) -> *mut c_void =
                std::mem::transmute(para.pfn_alloc);
            let plain = alloc_fn((key_len as usize).max(1)) as *mut u8;
            assert!(!plain.is_null());
            for i in 0..key_len as usize {
                let b = blob.add(8 + i).read_unaligned();
                plain.add(i).write_unaligned(b ^ mask ^ (prov_handle as u8));
            }
            (out_key as *mut *mut u8).write_unaligned(plain);
            (out_key_len as *mut u32).write_unaligned(key_len);
            ERROR_SUCCESS
        }
    }

    struct RegGuard(Vec<u16>);
    impl Drop for RegGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = BCryptUnregisterProvider(self.0.as_ptr());
            }
        }
    }

    unsafe fn register_mock_provider(prov: &str, image: &str, rule: &str) -> RegGuard {
        let prov_w = w(prov);
        let img_w = w(image);
        let rule_w = w(rule);
        let mut storage = vec![0u8; 160];
        let reg = storage.as_mut_ptr().add(1);
        let img = reg.add(32);
        let iface = img.add(24);
        let iface_ptr = iface.add(24);
        let func_ptr = iface_ptr.add(8);

        iface_ptr
            .cast::<*const u8>()
            .write_unaligned(iface.cast_const());
        func_ptr
            .cast::<*const u16>()
            .write_unaligned(rule_w.as_ptr());

        reg.cast::<u32>().write_unaligned(0);
        reg.add(8).cast::<*const u8>().write_unaligned(ptr::null());
        reg.add(16)
            .cast::<*const u8>()
            .write_unaligned(img.cast_const());
        reg.add(24).cast::<*const u8>().write_unaligned(ptr::null());

        img.cast::<*const u16>().write_unaligned(img_w.as_ptr());
        img.add(8).cast::<u32>().write_unaligned(1);
        img.add(16)
            .cast::<*const u8>()
            .write_unaligned(iface_ptr.cast_const());

        iface
            .cast::<u32>()
            .write_unaligned(NCRYPT_KEY_PROTECTION_INTERFACE);
        iface.add(4).cast::<u32>().write_unaligned(1); // CRYPT_LOCAL
        iface.add(8).cast::<u32>().write_unaligned(1);
        iface
            .add(16)
            .cast::<*const u8>()
            .write_unaligned(func_ptr.cast_const());

        assert_eq!(
            BCryptRegisterProvider(prov_w.as_ptr(), 1, reg.cast_const()),
            0
        );
        RegGuard(prov_w)
    }

    #[test]
    fn key_protector_lifecycle_roundtrip_default_and_custom_allocators() {
        reset_mock();
        unsafe {
            let _reg = register_mock_provider(
                "Protect215 Unit Provider",
                "mock_protect215.dll",
                "UNIT_PROT_215",
            );
            let rule_name = w("unit_prot_215");

            // Unaligned handle output slot.
            let mut raw_h = [0xAAu8; 16];
            let ph = raw_h.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                open_key_protector_with(ph, rule_name.as_ptr(), 0x1234, &MOCK_BACKEND),
                ERROR_SUCCESS
            );
            assert_eq!((raw_h[0], raw_h[9]), (0xAA, 0xAA));
            let h = ph.read_unaligned();
            assert_ne!(h, 0);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_STATE.lock().unwrap().last_flags, 0x1234);

            // Duplicate increments same handle (Win11 RVA 0x1b4c0).
            let mut dup_raw = [0x55u8; 16];
            let pdup = dup_raw.as_mut_ptr().add(3).cast::<usize>();
            assert_eq!(NCryptDuplicateKeyProtectorHandle(h, pdup), ERROR_SUCCESS);
            assert_eq!(pdup.read_unaligned(), h);
            assert_eq!((dup_raw[2], dup_raw[11]), (0x55, 0x55));

            // Protect + Unprotect with NULL pMemPara (default LocalAlloc(LPTR)/LocalFree).
            let rule_tag: u32 = 0xCAFE_BABE;
            let secret = b"key-protector-secret-material-32";
            let mut protected: *mut c_void = ptr::null_mut();
            assert_eq!(
                NCryptProtectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    secret.as_ptr(),
                    secret.len() as u32,
                    ptr::null(),
                    0x4444,
                    &mut protected,
                    0x8000_0001,
                ),
                ERROR_SUCCESS
            );
            assert!(!protected.is_null());
            assert_eq!(MOCK_STATE.lock().unwrap().last_hwnd, 0x4444);
            assert_eq!(MOCK_STATE.lock().unwrap().last_rule_tag, 0xCAFE_BABE);
            assert_eq!(MOCK_STATE.lock().unwrap().last_flags, 0x8000_0001);

            let mut plain_ptr: *mut u8 = ptr::null_mut();
            let mut plain_len: u32 = 0;
            assert_eq!(
                NCryptUnprotectKey(
                    h,
                    protected,
                    ptr::null(),
                    0x5555,
                    &mut plain_ptr,
                    &mut plain_len,
                    0x40,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(plain_len as usize, secret.len());
            assert_eq!(
                std::slice::from_raw_parts(plain_ptr, plain_len as usize),
                secret
            );
            assert_eq!(LocalFree(plain_ptr.cast()), ptr::null_mut());
            assert_eq!(LocalFree(protected), ptr::null_mut());

            // Protect + Unprotect with custom NCryptAllocPara.
            let custom_para = NCryptAllocPara {
                cb_size: size_of::<NCryptAllocPara>() as u32,
                pfn_alloc: test_custom_alloc as *const () as usize,
                pfn_free: test_custom_free as *const () as usize,
            };
            protected = ptr::null_mut();
            assert_eq!(
                NCryptProtectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    secret.as_ptr(),
                    secret.len() as u32,
                    &custom_para,
                    0,
                    &mut protected,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CUSTOM_ALLOC_CALLS.load(Ordering::SeqCst), 1);

            plain_ptr = ptr::null_mut();
            plain_len = 0;
            assert_eq!(
                NCryptUnprotectKey(
                    h,
                    protected,
                    &custom_para,
                    0,
                    &mut plain_ptr,
                    &mut plain_len,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CUSTOM_ALLOC_CALLS.load(Ordering::SeqCst), 2);
            assert_eq!(
                std::slice::from_raw_parts(plain_ptr, plain_len as usize),
                secret
            );
            test_custom_free(plain_ptr.cast());
            test_custom_free(protected);
            assert_eq!(CUSTOM_FREE_CALLS.load(Ordering::SeqCst), 2);

            // First Close decrements refcount only; provider close does NOT run yet.
            assert_eq!(NCryptCloseKeyProtector(h), ERROR_SUCCESS);
            assert_eq!(MOCK_STATE.lock().unwrap().close_calls, 0);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 1);

            // Final Close tears down provider and unpins module.
            assert_eq!(NCryptCloseKeyProtector(h), ERROR_SUCCESS);
            {
                let s = MOCK_STATE.lock().unwrap();
                assert_eq!(s.open_calls, 1);
                assert_eq!(s.protect_calls, 2);
                assert_eq!(s.unprotect_calls, 2);
                assert_eq!(s.close_calls, 1);
                assert_ne!(s.last_closed_handle, 0);
            }
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);

            // Double close / stale handle rejected.
            assert_eq!(NCryptCloseKeyProtector(h), NTE_INVALID_HANDLE);
            assert_eq!(
                NCryptDuplicateKeyProtectorHandle(h, pdup),
                NTE_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn negative_validation_forged_handles_and_provider_faults() {
        reset_mock();
        unsafe {
            let _reg = register_mock_provider(
                "Protect215 Negative Provider",
                "mock_protect215.dll",
                "NEG_PROT_215",
            );
            let rule_w = w("NEG_PROT_215");

            // Invalid Open parameters.
            let mut h: usize = 0x1234;
            assert_eq!(
                open_key_protector_with(ptr::null_mut(), rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                open_key_protector_with(&mut h, ptr::null(), 0, &MOCK_BACKEND),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(h, 0x1234); // Win11 does not zero before null/empty rule checks.
            assert_eq!(
                open_key_protector_with(&mut h, w("").as_ptr(), 0, &MOCK_BACKEND),
                NTE_INVALID_PARAMETER
            );
            // Overlapping output and rule string rejected.
            let mut overlap = [0u16; 16];
            overlap[0] = b'A' as u16;
            assert_eq!(
                open_key_protector_with(
                    overlap.as_mut_ptr().cast(),
                    overlap.as_ptr(),
                    0,
                    &MOCK_BACKEND
                ),
                NTE_INVALID_PARAMETER
            );

            // Unregistered rule -> STATUS_NOT_FOUND, output zeroed.
            h = 0xBEEF;
            assert_eq!(
                open_key_protector_with(&mut h, w("NO_SUCH_RULE_215").as_ptr(), 0, &MOCK_BACKEND),
                STATUS_NOT_FOUND
            );
            assert_eq!(h, 0);

            // Built-in BCrypt algorithm resolves non-0x10004 -> STATUS_INVALID_HANDLE (Win11 0xcde4).
            h = 0xBEEF;
            assert_eq!(
                open_key_protector_with(&mut h, w("SHA256").as_ptr(), 0, &MOCK_BACKEND),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(h, 0);

            // Missing loaded image -> STATUS_DLL_NOT_FOUND.
            MOCK_STATE.lock().unwrap().loaded_image = "different_image.dll";
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                STATUS_DLL_NOT_FOUND
            );
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // Missing GetKeyProtectionInterface -> STATUS_ENTRYPOINT_NOT_FOUND, module unpinned.
            MOCK_STATE.lock().unwrap().missing_export = true;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                STATUS_ENTRYPOINT_NOT_FOUND
            );
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // Version MajorVersion == 0 -> STATUS_NOT_SUPPORTED.
            MOCK_TABLE.lock().unwrap().major = 0;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // Foreign-module callback pointer in table -> NTE_BAD_PROVIDER.
            MOCK_TABLE.lock().unwrap().protect = MOCK_FOREIGN_FN;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_BAD_PROVIDER
            );
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // NULL table returned on success -> NTE_BAD_PROVIDER.
            MOCK_STATE.lock().unwrap().return_null_table = true;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_BAD_PROVIDER
            );
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // pfn_open fails after writing partial handle -> pfn_close cleans it up and unpins.
            MOCK_STATE.lock().unwrap().open_status = NTE_BAD_DATA;
            MOCK_STATE.lock().unwrap().open_partial_on_fail = true;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_BAD_DATA
            );
            assert_eq!(h, 0);
            assert_eq!(MOCK_STATE.lock().unwrap().close_calls, 1);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // pfn_open returns 0 with NULL provider_handle: Protect/Unprotect -> NTE_INVALID_HANDLE, Close succeeds without pfn_close.
            MOCK_STATE.lock().unwrap().open_zero_handle = true;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                ERROR_SUCCESS
            );
            let rule_tag: u32 = 1;
            let mut out_p: *mut c_void = ptr::null_mut();
            let mut out_k: *mut u8 = ptr::null_mut();
            let mut out_cb: u32 = 0;
            assert_eq!(
                NCryptProtectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    b"x".as_ptr(),
                    1,
                    ptr::null(),
                    0,
                    &mut out_p,
                    0
                ),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                NCryptUnprotectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    ptr::null(),
                    0,
                    &mut out_k,
                    &mut out_cb,
                    0
                ),
                NTE_INVALID_HANDLE
            );
            assert_eq!(NCryptCloseKeyProtector(h), ERROR_SUCCESS);
            assert_eq!(MOCK_STATE.lock().unwrap().close_calls, 0);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // Forged handles (including Win11-shaped 0x48 header!) are all rejected.
            let mut forged_buf = [0usize; 10];
            forged_buf[0] = 0x48;
            forged_buf[7] = 0x1234;
            for fake in [0usize, 0x1234, forged_buf.as_ptr() as usize] {
                assert_eq!(NCryptCloseKeyProtector(fake), NTE_INVALID_HANDLE);
                assert_eq!(
                    NCryptDuplicateKeyProtectorHandle(fake, &mut h),
                    NTE_INVALID_HANDLE
                );
                assert_eq!(
                    NCryptProtectKey(
                        fake,
                        (&rule_tag as *const u32).cast(),
                        b"a".as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        &mut out_p,
                        0
                    ),
                    NTE_INVALID_HANDLE
                );
                assert_eq!(
                    NCryptUnprotectKey(
                        fake,
                        (&rule_tag as *const u32).cast(),
                        ptr::null(),
                        0,
                        &mut out_k,
                        &mut out_cb,
                        0
                    ),
                    NTE_INVALID_HANDLE
                );
            }

            // Provider error clears stale outputs on Protect and Unprotect.
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                ERROR_SUCCESS
            );
            MOCK_STATE.lock().unwrap().protect_status = NTE_BAD_DATA;
            out_p = 0x1111 as *mut c_void;
            assert_eq!(
                NCryptProtectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    b"abc".as_ptr(),
                    3,
                    ptr::null(),
                    0,
                    &mut out_p,
                    0
                ),
                NTE_BAD_DATA
            );
            assert!(out_p.is_null());

            MOCK_STATE.lock().unwrap().unprotect_status = NTE_BAD_DATA;
            out_k = 0x2222 as *mut u8;
            out_cb = 77;
            assert_eq!(
                NCryptUnprotectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    ptr::null(),
                    0,
                    &mut out_k,
                    &mut out_cb,
                    0
                ),
                NTE_BAD_DATA
            );
            assert!(out_k.is_null());
            assert_eq!(out_cb, 0);

            // Bad pMemPara rejected before invoking provider.
            let bad_para = NCryptAllocPara {
                cb_size: 8,
                pfn_alloc: test_custom_alloc as *const () as usize,
                pfn_free: test_custom_free as *const () as usize,
            };
            assert_eq!(
                NCryptProtectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    b"a".as_ptr(),
                    1,
                    &bad_para,
                    0,
                    &mut out_p,
                    0
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(NCryptCloseKeyProtector(h), ERROR_SUCCESS);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn reentry_deferred_close_depth_bound_and_output_invalidation() {
        reset_mock();
        unsafe {
            let _reg = register_mock_provider(
                "Protect215 Reentry Provider",
                "mock_protect215.dll",
                "REENTRY_PROT_215",
            );
            let rule_w = w("REENTRY_PROT_215");

            // 1. Reentrant Close during in-flight Protect defers pfn_close until Protect exits.
            let mut h = 0usize;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                ERROR_SUCCESS
            );
            REENTRY_TARGET_HANDLE.store(h, Ordering::SeqCst);
            MOCK_STATE.lock().unwrap().reenter_close_in_protect = true;
            let rule_tag: u32 = 42;
            let mut protected: *mut c_void = ptr::null_mut();
            assert_eq!(
                NCryptProtectKey(
                    h,
                    (&rule_tag as *const u32).cast(),
                    b"hello".as_ptr(),
                    5,
                    ptr::null(),
                    0,
                    &mut protected,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(REENTRY_CLOSE_STATUS.load(Ordering::SeqCst), ERROR_SUCCESS);
            assert_eq!(
                REENTRY_DUP_AFTER_CLOSE.load(Ordering::SeqCst),
                NTE_INVALID_HANDLE
            );
            // Deferred close ran exactly once after Protect exited.
            assert_eq!(MOCK_STATE.lock().unwrap().close_calls, 1);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            assert_eq!(LocalFree(protected), ptr::null_mut());
            reset_mock();

            // 2. Unbounded recursive Open terminates at MAX_CALLBACK_DEPTH with zero leaked pins.
            MOCK_STATE.lock().unwrap().reenter_open_infinitely = true;
            h = 0x5555;
            assert_eq!(
                open_key_protector_with(&mut h, rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_INTERNAL_ERROR
            );
            assert_eq!(h, 0);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);
            reset_mock();

            // 3. Output page invalidated (PAGE_READONLY) during pfn_open rolls back cleanly.
            let page = VirtualAlloc(
                ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!page.is_null());
            INVALIDATE_OUT_ADDR.store(page as usize, Ordering::SeqCst);
            assert_eq!(
                open_key_protector_with(page.cast(), rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(MOCK_STATE.lock().unwrap().close_calls, 1);
            assert_eq!(MODULE_PIN_REFS.load(Ordering::SeqCst), 0);

            // Guard page (PAGE_NOACCESS) output rejected cleanly upfront.
            let mut old = 0u32;
            assert_ne!(VirtualProtect(page, 0x4000, PAGE_NOACCESS, &mut old), 0);
            assert_eq!(
                open_key_protector_with(page.cast(), rule_w.as_ptr(), 0, &MOCK_BACKEND),
                NTE_INVALID_PARAMETER
            );
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
        }
    }
}
