//! Base Extension Model (BEM) in-process contract lifecycle exports
//! (`BemCreateContractFrom`, `BemFreeContract`) replacing the Wine 12 stub rows
//! in `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified against SDK header `bemapiset.h` (`api-ms-win-core-bem-l1-1-0`) and
//! offline disassembly + matching Microsoft PDB `S_PUB32` / OMAP verification of:
//! - Windows 7 SP1 x64 `kernelbase.dll` (`6.1.7601.17514`, MSDL key
//!   `4CE7C78C6b000`, SHA-256
//!   `21aa4779fc21e762178517268c95467238c92851ad9160bffc36b2379c58337f`, PDB
//!   `FF31C2F3216C4621A7F009584AC0D68F2` SHA-256
//!   `77d48cad94497a2d61bb2db32fa0945870f7682367da9b79c6313d9a770e9cfb`):
//!   - `BemCreateContractFrom` (ord `#38`, RVA `0x40630..0x40680`) ->
//!     `ContractInstanceManager::CreateInprocessContractManager` (RVA
//!     `0x3fcc0..0x3fe50`)
//!   - `BemFreeContract` (ord `#40`, RVA `0x3da00..0x3da20`) ->
//!     `ContractInstanceManager::Free` (RVA `0x3d100..0x3d140`)
//! - Windows 8.1 x64 `kernelbase.dll` (`6.3.9600.16384`, MSDL key
//!   `5215FA7610f000`, SHA-256
//!   `cdb958d725bc609caa2b0619952f81f3b1f435ebebfa82a0b4752f378239b7d2`, PDB
//!   `360321895D1B479A8ED1BB25577E326F2` SHA-256
//!   `10239584ab99f57c0563d3f89ba45e0abb004c82a90eca77e13c2430ab5a4c0d`):
//!   - `BemCreateContractFrom` (ord `#83`, RVA `0x8b1c8..0x8b210`) ->
//!     `ContractInstanceManager::CreateInprocessContractManager` (RVA
//!     `0x8b210..0x8b346`, cold blocks `0x97133..0x97155` and `0xb5f60..0xb5fc2`)
//!   - `BemFreeContract` (ord `#85`, RVA `0xcbb80..0xcbbc4`, inlined
//!     `ContractInstanceManager::Free`)
//! - Discontinued in Windows 10 (`10.0.10240+`); retained in Wine 12
//!   `dlls/kernelbase/kernelbase.spec` as stubs.
//!
//! ## Verified binary contract
//! - `CONTRACT_DESCRIPTION` (`#[repr(C)]`, 48 bytes):
//!   - `+0x00` (`*const GUID`): `contract_id`, forwarded as `rcx` to
//!     `DllGetContractDescription(contract_id, &dll_desc)`.
//!   - `+0x08` (`*const CONTRACT_DESCRIPTION`): `host_contract_description`;
//!     non-null selects `dll_desc+0x10` (`create_with_host`), null selects
//!     `dll_desc+0x18` (`create_without_host`).
//!   - `+0x10`: `HRESULT (WINAPI *create_with_host)(REFGUID extensionId, void *hostContract, void *contract)`
//!   - `+0x18`: `HRESULT (WINAPI *create_without_host)(REFGUID extensionId, void *contract)`
//!   - `+0x20`: `void (WINAPI *free_contract)(void *contract)`
//!   - `+0x28` (`u32`): `interface_count`; wrapper allocation size is
//!     `0x10 + interface_count * 8` bytes, zero-initialized.
//! - `CONTRACT_WRAPPER` (`#[repr(C)]`, 16-byte prefix immediately before the
//!   returned `*contract` pointer):
//!   - `+0x00`: `free_fn` (copied from `dll_desc+0x20`)
//!   - `+0x08`: `hmodule` (from `LoadLibraryExW(dllPath, NULL, 0x80)`)
//!   - `+0x10`: contract payload returned to caller as `*contract`.
//! - `BemFreeContract(contract)`: null is a no-op; otherwise invokes
//!   `free_fn(contract)`, calls `FreeLibrary(hmodule)`, and frees the wrapper
//!   heap block (`contract - 0x10`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::heap;
use crate::kernel32::{memory, module, threadpool};
use crate::types::{err, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, LPCWSTR};
use crate::ProcName;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::sync::{Mutex, OnceLock};

const MAX_DLL_PATH_CHARS: usize = 32_768;
const MAX_INTERFACE_COUNT: u32 = 4096;
const MAX_LIVE_CONTRACTS: usize = 4096;
const GUID_LEN: usize = 16;
const CALLER_DESC_MIN_LEN: usize = 16;
const DLL_DESC_MIN_LEN: usize = 44;

#[repr(C)]
#[allow(dead_code)]
struct ContractDescriptionLayout {
    contract_id: usize,
    host_contract_description: usize,
    create_with_host: usize,
    create_without_host: usize,
    free_contract: usize,
    interface_count: u32,
    _pad: u32,
}

#[repr(C)]
#[allow(dead_code)]
struct ContractWrapperHeader {
    free_fn: usize,
    hmodule: usize,
}

const _: () = {
    assert!(size_of::<ContractDescriptionLayout>() == 48);
    assert!(offset_of!(ContractDescriptionLayout, contract_id) == 0x00);
    assert!(offset_of!(ContractDescriptionLayout, host_contract_description) == 0x08);
    assert!(offset_of!(ContractDescriptionLayout, create_with_host) == 0x10);
    assert!(offset_of!(ContractDescriptionLayout, create_without_host) == 0x18);
    assert!(offset_of!(ContractDescriptionLayout, free_contract) == 0x20);
    assert!(offset_of!(ContractDescriptionLayout, interface_count) == 0x28);
    assert!(size_of::<ContractWrapperHeader>() == 0x10);
    assert!(offset_of!(ContractWrapperHeader, free_fn) == 0x00);
    assert!(offset_of!(ContractWrapperHeader, hmodule) == 0x08);
};

struct BemContractEntry {
    _wrapper: heap::ProcessView,
    hmodule: usize,
    free_fn: usize,
}

struct BemContractTable {
    entries: HashMap<usize, BemContractEntry>,
    reserved: usize,
}

impl BemContractTable {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            reserved: 0,
        }
    }
}

fn contracts() -> &'static Mutex<BemContractTable> {
    static TABLE: OnceLock<Mutex<BemContractTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(BemContractTable::new()))
}

struct SlotReservation {
    active: bool,
}

impl SlotReservation {
    fn try_acquire(limit: usize) -> Option<Self> {
        let mut table = contracts().lock().unwrap_or_else(|e| e.into_inner());
        if table.entries.len().saturating_add(table.reserved) >= limit {
            return None;
        }
        table.reserved += 1;
        Some(Self { active: true })
    }

    unsafe fn publish(
        mut self,
        contract_addr: usize,
        entry: BemContractEntry,
        out: usize,
    ) -> Result<(), (HRESULT, BemContractEntry)> {
        let mut table = contracts().lock().unwrap_or_else(|e| e.into_inner());
        table.reserved = table.reserved.saturating_sub(1);
        self.active = false;
        // A racing free waits for registration. Keep a failed publication
        // private and release the provider only after unlocking.
        if let Err(hr) = write_guest_bytes(out, &contract_addr.to_le_bytes()) {
            return Err((hr, entry));
        }
        table.entries.insert(contract_addr, entry);
        Ok(())
    }
}

impl Drop for SlotReservation {
    fn drop(&mut self) {
        if self.active {
            let mut table = contracts().lock().unwrap_or_else(|e| e.into_inner());
            table.reserved = table.reserved.saturating_sub(1);
        }
    }
}

struct ModuleGuard<'a, O: ContractOps + ?Sized> {
    ops: &'a O,
    hmodule: usize,
}

impl<'a, O: ContractOps + ?Sized> ModuleGuard<'a, O> {
    fn new(ops: &'a O, hmodule: usize) -> Self {
        Self { ops, hmodule }
    }

    fn into_raw(mut self) -> usize {
        let h = self.hmodule;
        self.hmodule = 0;
        h
    }
}

impl<O: ContractOps + ?Sized> Drop for ModuleGuard<'_, O> {
    fn drop(&mut self) {
        if self.hmodule != 0 {
            unsafe {
                self.ops.free_library(self.hmodule);
            }
        }
    }
}

trait ContractOps {
    unsafe fn load_library(&self, dll_path: &str) -> Result<usize, u32>;
    unsafe fn free_library(&self, hmodule: usize);
    unsafe fn get_contract_desc_proc(&self, hmodule: usize) -> Result<usize, u32>;
    fn valid_callback(&self, hmodule: usize, addr: usize) -> bool;
    unsafe fn call_get_description(
        &self,
        proc_addr: usize,
        contract_id: usize,
        desc_out_slot: usize,
    ) -> HRESULT;
    unsafe fn call_create_with_host(
        &self,
        create_fn: usize,
        extension_id: usize,
        host_contract: usize,
        contract_buf: usize,
    ) -> HRESULT;
    unsafe fn call_create_without_host(
        &self,
        create_fn: usize,
        extension_id: usize,
        contract_buf: usize,
    ) -> HRESULT;
    unsafe fn call_free_contract(&self, free_fn: usize, contract_buf: usize);
}

struct RuntimeOps;

impl ContractOps for RuntimeOps {
    unsafe fn load_library(&self, dll_path: &str) -> Result<usize, u32> {
        if dll_path.is_empty() {
            crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
            return Err(err::ERROR_MOD_NOT_FOUND);
        }
        if let Err(e) = module::validate_load_library_flags(
            dll_path,
            module::LOAD_LIBRARY_REQUIRE_SIGNED_TARGET,
        ) {
            crate::teb::set_last_error(e);
            return Err(e);
        }
        let Some(loader) = crate::try_loader() else {
            crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
            return Err(err::ERROR_MOD_NOT_FOUND);
        };
        // The loader cannot authenticate a new signed target. Only take
        // references to images already admitted to this guest process.
        let base = if loader
            .module_path(None)
            .is_some_and(|p| p.eq_ignore_ascii_case(dll_path))
        {
            loader.get_module_handle(None)
        } else {
            loader.get_module_handle(Some(dll_path)).filter(|&h| {
                loader.module_path(Some(h)).is_some_and(|p| {
                    p.eq_ignore_ascii_case(dll_path)
                        || p.rsplit(['\\', '/'])
                            .next()
                            .is_some_and(|s| s.eq_ignore_ascii_case(dll_path))
                })
            })
        };
        match base {
            Some(h) if loader.is_builtin_module(h) => Err(err::ERROR_PROC_NOT_FOUND),
            Some(h) if loader.add_ref_module(h, false) => Ok(h),
            _ => Err(err::ERROR_MOD_NOT_FOUND),
        }
    }

    unsafe fn free_library(&self, hmodule: usize) {
        if hmodule != 0 {
            if let Some(loader) = crate::try_loader() {
                let _ = loader.free_library(hmodule);
            }
        }
    }

    unsafe fn get_contract_desc_proc(&self, hmodule: usize) -> Result<usize, u32> {
        let Some(loader) = crate::try_loader() else {
            crate::teb::set_last_error(err::ERROR_PROC_NOT_FOUND);
            return Err(err::ERROR_PROC_NOT_FOUND);
        };
        match loader.get_proc_address(hmodule, ProcName::Name("DllGetContractDescription")) {
            Some(addr) if addr != 0 => Ok(addr),
            _ => {
                crate::teb::set_last_error(err::ERROR_PROC_NOT_FOUND);
                Err(err::ERROR_PROC_NOT_FOUND)
            }
        }
    }

    fn valid_callback(&self, hmodule: usize, addr: usize) -> bool {
        crate::has_guest_dispatcher()
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(hmodule)
                    && loader.module_from_address(addr) == Some(hmodule)
                    && loader.is_guest_pe_code(addr)
                    && threadpool::valid_callback(addr)
            })
    }

    unsafe fn call_get_description(
        &self,
        proc_addr: usize,
        contract_id: usize,
        desc_out_slot: usize,
    ) -> HRESULT {
        if crate::has_guest_dispatcher() {
            crate::call_guest8(
                proc_addr,
                contract_id as u64,
                desc_out_slot as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as u32 as HRESULT
        } else {
            E_FAIL
        }
    }

    unsafe fn call_create_with_host(
        &self,
        create_fn: usize,
        extension_id: usize,
        host_contract: usize,
        contract_buf: usize,
    ) -> HRESULT {
        if crate::has_guest_dispatcher() {
            crate::call_guest8(
                create_fn,
                extension_id as u64,
                host_contract as u64,
                contract_buf as u64,
                0,
                0,
                0,
                0,
                0,
            ) as u32 as HRESULT
        } else {
            E_FAIL
        }
    }

    unsafe fn call_create_without_host(
        &self,
        create_fn: usize,
        extension_id: usize,
        contract_buf: usize,
    ) -> HRESULT {
        if crate::has_guest_dispatcher() {
            crate::call_guest8(
                create_fn,
                extension_id as u64,
                contract_buf as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as u32 as HRESULT
        } else {
            E_FAIL
        }
    }

    unsafe fn call_free_contract(&self, free_fn: usize, contract_buf: usize) {
        if free_fn != 0 && crate::has_guest_dispatcher() && threadpool::valid_callback(free_fn) {
            let _ = crate::call_guest8(free_fn, contract_buf as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        return E_FAIL;
    }
    let signed = code as i32;
    if signed <= 0 {
        signed
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn read_usize_le(buf: &[u8], offset: usize) -> usize {
    let bytes: [u8; size_of::<usize>()] = buf[offset..offset + size_of::<usize>()]
        .try_into()
        .expect("fixed usize slice");
    usize::from_le_bytes(bytes)
}

#[inline]
fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    let bytes: [u8; 4] = buf[offset..offset + 4].try_into().expect("fixed u32 slice");
    u32::from_le_bytes(bytes)
}

#[inline]
unsafe fn read_guest_bytes(src: usize, dst: &mut [u8]) -> Result<(), HRESULT> {
    if src == 0 || memory::inaccessible(src, dst.len(), false).is_some() {
        return Err(E_POINTER);
    }
    memory::read_guest_io_bytes(src as *const u8, dst).map_err(|_| E_POINTER)
}

#[inline]
unsafe fn write_guest_bytes(dst: usize, src: &[u8]) -> Result<(), HRESULT> {
    if dst == 0 || memory::inaccessible(dst, src.len(), true).is_some() {
        return Err(E_POINTER);
    }
    memory::write_guest_io_bytes(dst as *mut u8, src).map_err(|_| E_POINTER)
}

unsafe fn create_contract_with<O: ContractOps>(
    dll_path: LPCWSTR,
    extension_id: *const u8,
    contract_description: *const u8,
    host_contract: *mut c_void,
    contract_out: *mut *mut c_void,
    ops: &O,
    max_live: usize,
) -> HRESULT {
    let zero_ptr = 0usize.to_le_bytes();
    if let Err(hr) = write_guest_bytes(contract_out as usize, &zero_ptr) {
        return hr;
    }

    if dll_path.is_null() || extension_id.is_null() || contract_description.is_null() {
        return E_INVALIDARG;
    }

    let mut ext_probe = [0u8; GUID_LEN];
    if let Err(hr) = read_guest_bytes(extension_id as usize, &mut ext_probe) {
        return hr;
    }

    let mut caller_desc = [0u8; CALLER_DESC_MIN_LEN];
    if let Err(hr) = read_guest_bytes(contract_description as usize, &mut caller_desc) {
        return hr;
    }
    let contract_id_ptr = read_usize_le(&caller_desc, 0x00);
    let host_desc_ptr = read_usize_le(&caller_desc, 0x08);
    let mut id_probe = [0; GUID_LEN];
    if let Err(hr) = read_guest_bytes(contract_id_ptr, &mut id_probe) {
        return hr;
    }

    let dll_path_str =
        match memory::read_terminated_text(dll_path as usize, true, MAX_DLL_PATH_CHARS) {
            Ok(s) => s,
            Err(err::ERROR_NOACCESS) => return E_POINTER,
            Err(e) => return hresult_from_win32(e),
        };

    let hmod = match ops.load_library(&dll_path_str) {
        Ok(h) => h,
        Err(e) => return hresult_from_win32(e),
    };
    let module_guard = ModuleGuard::new(ops, hmod);

    let get_desc_proc = match ops.get_contract_desc_proc(hmod) {
        Ok(p) => p,
        Err(e) => return hresult_from_win32(e),
    };
    if !ops.valid_callback(hmod, get_desc_proc) {
        return E_INVALIDARG;
    }

    // Stage the output pointer slot in guest process heap memory rather than
    // exposing a host Rust stack address to guest code.
    let Some(reservation) = SlotReservation::try_acquire(max_live) else {
        return E_OUTOFMEMORY;
    };
    let Some(desc_slot) = heap::ProcessView::new(size_of::<usize>()) else {
        return E_OUTOFMEMORY;
    };
    let hr = ops.call_get_description(get_desc_proc, contract_id_ptr, desc_slot.as_ptr() as usize);
    if hr < 0 {
        return hr;
    }

    let mut desc_ptr_bytes = [0u8; size_of::<usize>()];
    if let Err(hr) = read_guest_bytes(desc_slot.as_ptr() as usize, &mut desc_ptr_bytes) {
        return hr;
    }

    let dll_desc_ptr = usize::from_le_bytes(desc_ptr_bytes);
    let mut dll_desc = [0u8; DLL_DESC_MIN_LEN];
    if let Err(hr) = read_guest_bytes(dll_desc_ptr, &mut dll_desc) {
        return hr;
    }

    let create_with_host = read_usize_le(&dll_desc, 0x10);
    let create_without_host = read_usize_le(&dll_desc, 0x18);
    let free_fn = read_usize_le(&dll_desc, 0x20);
    let interface_count = read_u32_le(&dll_desc, 0x28);

    let use_host = host_desc_ptr != 0;
    let create_fn = if use_host {
        create_with_host
    } else {
        create_without_host
    };
    if create_fn == 0 || !ops.valid_callback(hmod, create_fn) {
        return E_INVALIDARG;
    }
    if free_fn != 0 && !ops.valid_callback(hmod, free_fn) {
        return E_INVALIDARG;
    }

    if interface_count > MAX_INTERFACE_COUNT {
        return E_OUTOFMEMORY;
    }
    let Some(payload_bytes) = (interface_count as usize).checked_mul(size_of::<usize>()) else {
        return E_OUTOFMEMORY;
    };
    let Some(total_bytes) = size_of::<ContractWrapperHeader>().checked_add(payload_bytes) else {
        return E_OUTOFMEMORY;
    };

    if let Err(hr) = read_guest_bytes(extension_id as usize, &mut ext_probe) {
        return hr;
    }
    let Some(wrapper_guard) = heap::ProcessView::new(total_bytes) else {
        return E_OUTOFMEMORY;
    };

    wrapper_guard
        .as_ptr()
        .cast::<ContractWrapperHeader>()
        .write_unaligned(ContractWrapperHeader {
            free_fn,
            hmodule: hmod,
        });

    let contract_ptr = wrapper_guard
        .as_ptr()
        .cast::<u8>()
        .add(size_of::<ContractWrapperHeader>())
        .cast::<c_void>();

    let create_hr = if use_host {
        ops.call_create_with_host(
            create_fn,
            extension_id as usize,
            host_contract as usize,
            contract_ptr as usize,
        )
    } else {
        ops.call_create_without_host(create_fn, extension_id as usize, contract_ptr as usize)
    };
    if create_hr < 0 {
        return create_hr;
    }

    let contract_addr = contract_ptr as usize;
    let hmod_raw = module_guard.into_raw();
    if let Err((hr, entry)) = reservation.publish(
        contract_addr,
        BemContractEntry {
            _wrapper: wrapper_guard,
            hmodule: hmod_raw,
            free_fn,
        },
        contract_out as usize,
    ) {
        release_entry(entry, contract_addr, ops);
        return hr;
    }
    create_hr
}

unsafe fn free_contract_with<O: ContractOps>(contract: *mut c_void, ops: &O) {
    if contract.is_null() {
        return;
    }
    let entry = {
        let mut table = contracts().lock().unwrap_or_else(|e| e.into_inner());
        table.entries.remove(&(contract as usize))
    };
    if let Some(entry) = entry {
        release_entry(entry, contract as usize, ops);
    }
}

unsafe fn release_entry<O: ContractOps>(entry: BemContractEntry, contract: usize, ops: &O) {
    if entry.free_fn != 0 && ops.valid_callback(entry.hmodule, entry.free_fn) {
        ops.call_free_contract(entry.free_fn, contract);
    }
    ops.free_library(entry.hmodule);
}

pub unsafe extern "win64" fn BemCreateContractFrom(
    dll_path: LPCWSTR,
    extension_id: *const u8,
    contract_description: *const u8,
    host_contract: *mut c_void,
    contract: *mut *mut c_void,
) -> HRESULT {
    create_contract_with(
        dll_path,
        extension_id,
        contract_description,
        host_contract,
        contract,
        &RuntimeOps,
        MAX_LIVE_CONTRACTS,
    )
}

pub unsafe extern "win64" fn BemFreeContract(contract: *mut c_void) {
    free_contract_with(contract, &RuntimeOps);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::types::S_OK;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const S_FALSE_HR: HRESULT = 1;
    const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

    const CID_NO_HOST: [u8; 16] = [0x10; 16];
    const CID_WITH_HOST: [u8; 16] = [0x20; 16];
    const CID_ZERO_SLOTS: [u8; 16] = [0x30; 16];
    const CID_NO_CREATE: [u8; 16] = [0x40; 16];
    const CID_CREATE_FAIL: [u8; 16] = [0x50; 16];
    const CID_DESC_FAIL: [u8; 16] = [0x60; 16];
    const CID_NULL_DESC: [u8; 16] = [0x70; 16];
    const CID_BAD_CB: [u8; 16] = [0x80; 16];
    const CID_HUGE_COUNT: [u8; 16] = [0x90; 16];
    const CID_UNALIGNED_DESC: [u8; 16] = [0xA0; 16];

    static CREATE_NO_HOST_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CREATE_WITH_HOST_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CREATE_FAIL_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FREE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_HOST_CONTRACT: AtomicUsize = AtomicUsize::new(0);
    static LAST_FREED_CONTRACT: AtomicUsize = AtomicUsize::new(0);
    static EVENT_SEQ: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

    fn push_event(tag: &'static str) {
        EVENT_SEQ
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tag);
    }

    unsafe extern "win64" fn test_create_no_host(
        extension_id: *const u8,
        contract: *mut c_void,
    ) -> HRESULT {
        CREATE_NO_HOST_CALLS.fetch_add(1, Ordering::SeqCst);
        let slots = contract.cast::<usize>();
        assert_eq!(slots.read_unaligned(), 0);
        assert_eq!(slots.add(1).read_unaligned(), 0);
        let mut guid = [0u8; 16];
        std::ptr::copy_nonoverlapping(extension_id, guid.as_mut_ptr(), 16);
        let tag = usize::from_le_bytes(guid[0..8].try_into().unwrap());
        slots.write_unaligned(tag ^ 0x1111_2222);
        slots.add(1).write_unaligned(0xCAFE_BABE);
        S_OK
    }

    unsafe extern "win64" fn test_create_with_host(
        extension_id: *const u8,
        host_contract: *mut c_void,
        contract: *mut c_void,
    ) -> HRESULT {
        CREATE_WITH_HOST_CALLS.fetch_add(1, Ordering::SeqCst);
        LAST_HOST_CONTRACT.store(host_contract as usize, Ordering::SeqCst);
        let slots = contract.cast::<usize>();
        assert_eq!(slots.read_unaligned(), 0);
        let mut guid = [0u8; 16];
        std::ptr::copy_nonoverlapping(extension_id, guid.as_mut_ptr(), 16);
        slots.write_unaligned(host_contract as usize);
        slots.add(1).write_unaligned(guid[0] as usize);
        S_OK
    }

    unsafe extern "win64" fn test_create_zero_slots(
        _extension_id: *const u8,
        contract: *mut c_void,
    ) -> HRESULT {
        assert!(!contract.is_null());
        S_FALSE_HR
    }

    // The mock loader checks callback identity across codegen units.
    #[inline(never)]
    unsafe extern "win64" fn test_create_fail(
        _extension_id: *const u8,
        _contract: *mut c_void,
    ) -> HRESULT {
        CREATE_FAIL_CALLS.fetch_add(1, Ordering::SeqCst);
        E_FAIL
    }

    unsafe extern "win64" fn test_free_contract(contract: *mut c_void) {
        FREE_CALLS.fetch_add(1, Ordering::SeqCst);
        LAST_FREED_CONTRACT.store(contract as usize, Ordering::SeqCst);
        push_event("free_cb");
    }

    static UNALIGNED_DESC_BUF: OnceLock<[u8; 64]> = OnceLock::new();
    static DESC_NO_HOST: OnceLock<ContractDescriptionLayout> = OnceLock::new();
    static DESC_WITH_HOST: OnceLock<ContractDescriptionLayout> = OnceLock::new();
    static DESC_ZERO_SLOTS: OnceLock<ContractDescriptionLayout> = OnceLock::new();
    static DESC_NO_CREATE: OnceLock<ContractDescriptionLayout> = OnceLock::new();
    static DESC_CREATE_FAIL: OnceLock<ContractDescriptionLayout> = OnceLock::new();
    static DESC_BAD_CB: OnceLock<ContractDescriptionLayout> = OnceLock::new();
    static DESC_HUGE_COUNT: OnceLock<ContractDescriptionLayout> = OnceLock::new();

    unsafe extern "win64" fn test_dll_get_contract_description(
        contract_id: *const u8,
        desc_out: *mut usize,
    ) -> HRESULT {
        if contract_id.is_null() || desc_out.is_null() {
            return E_INVALIDARG;
        }
        let mut id = [0u8; 16];
        std::ptr::copy_nonoverlapping(contract_id, id.as_mut_ptr(), 16);
        let ptr: usize = match id {
            CID_NO_HOST => DESC_NO_HOST.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_NO_HOST.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: test_create_no_host as *const () as usize,
                free_contract: test_free_contract as *const () as usize,
                interface_count: 2,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_WITH_HOST => DESC_WITH_HOST.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_WITH_HOST.as_ptr() as usize,
                host_contract_description: 1,
                create_with_host: test_create_with_host as *const () as usize,
                create_without_host: 0,
                free_contract: test_free_contract as *const () as usize,
                interface_count: 2,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_ZERO_SLOTS => DESC_ZERO_SLOTS.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_ZERO_SLOTS.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: test_create_zero_slots as *const () as usize,
                free_contract: test_free_contract as *const () as usize,
                interface_count: 0,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_NO_CREATE => DESC_NO_CREATE.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_NO_CREATE.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: 0,
                free_contract: test_free_contract as *const () as usize,
                interface_count: 1,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_CREATE_FAIL => DESC_CREATE_FAIL.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_CREATE_FAIL.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: test_create_fail as *const () as usize,
                free_contract: test_free_contract as *const () as usize,
                interface_count: 1,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_DESC_FAIL => return CLASS_E_CLASSNOTAVAILABLE,
            CID_NULL_DESC => 0,
            CID_BAD_CB => DESC_BAD_CB.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_BAD_CB.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: 0xDEAD_BEEF,
                free_contract: test_free_contract as *const () as usize,
                interface_count: 1,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_HUGE_COUNT => DESC_HUGE_COUNT.get_or_init(|| ContractDescriptionLayout {
                contract_id: CID_HUGE_COUNT.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: test_create_no_host as *const () as usize,
                free_contract: test_free_contract as *const () as usize,
                interface_count: MAX_INTERFACE_COUNT + 1,
                _pad: 0,
            }) as *const ContractDescriptionLayout as usize,
            CID_UNALIGNED_DESC => {
                let buf = UNALIGNED_DESC_BUF.get_or_init(|| {
                    let raw = ContractDescriptionLayout {
                        contract_id: CID_UNALIGNED_DESC.as_ptr() as usize,
                        host_contract_description: 0,
                        create_with_host: 0,
                        create_without_host: test_create_no_host as *const () as usize,
                        free_contract: test_free_contract as *const () as usize,
                        interface_count: 2,
                        _pad: 0,
                    };
                    let mut storage = [0xCCu8; 64];
                    let src = &raw as *const ContractDescriptionLayout as *const u8;
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            src,
                            storage.as_mut_ptr().add(1),
                            size_of::<ContractDescriptionLayout>(),
                        );
                    }
                    storage
                });
                buf.as_ptr().add(1) as usize
            }
            _ => return CLASS_E_CLASSNOTAVAILABLE,
        };
        desc_out.write_unaligned(ptr);
        S_OK
    }

    struct MockOps {
        loaded: Mutex<Vec<String>>,
        freed: Mutex<Vec<usize>>,
        next_hmod: AtomicUsize,
    }

    impl MockOps {
        fn new() -> Self {
            Self {
                loaded: Mutex::new(Vec::new()),
                freed: Mutex::new(Vec::new()),
                next_hmod: AtomicUsize::new(0x7000_0000),
            }
        }
    }

    impl ContractOps for MockOps {
        unsafe fn load_library(&self, dll_path: &str) -> Result<usize, u32> {
            self.loaded.lock().unwrap().push(dll_path.to_string());
            if dll_path.eq_ignore_ascii_case("C:\\provider\\bem_ok.dll") {
                Ok(self.next_hmod.fetch_add(0x1000, Ordering::SeqCst))
            } else if dll_path.eq_ignore_ascii_case("C:\\provider\\no_export.dll") {
                Ok(0x7FFF_0000)
            } else {
                Err(err::ERROR_MOD_NOT_FOUND)
            }
        }

        unsafe fn free_library(&self, hmodule: usize) {
            self.freed.lock().unwrap().push(hmodule);
            push_event("free_lib");
        }

        unsafe fn get_contract_desc_proc(&self, hmodule: usize) -> Result<usize, u32> {
            if hmodule == 0x7FFF_0000 {
                Err(err::ERROR_PROC_NOT_FOUND)
            } else {
                Ok(test_dll_get_contract_description as *const () as usize)
            }
        }

        fn valid_callback(&self, _hmodule: usize, addr: usize) -> bool {
            addr == test_dll_get_contract_description as *const () as usize
                || addr == test_create_no_host as *const () as usize
                || addr == test_create_with_host as *const () as usize
                || addr == test_create_zero_slots as *const () as usize
                || addr == test_create_fail as *const () as usize
                || addr == test_free_contract as *const () as usize
        }

        unsafe fn call_get_description(
            &self,
            proc_addr: usize,
            contract_id: usize,
            desc_out_slot: usize,
        ) -> HRESULT {
            let f: unsafe extern "win64" fn(*const u8, *mut usize) -> HRESULT =
                std::mem::transmute(proc_addr);
            f(contract_id as *const u8, desc_out_slot as *mut usize)
        }

        unsafe fn call_create_with_host(
            &self,
            create_fn: usize,
            extension_id: usize,
            host_contract: usize,
            contract_buf: usize,
        ) -> HRESULT {
            let f: unsafe extern "win64" fn(*const u8, *mut c_void, *mut c_void) -> HRESULT =
                std::mem::transmute(create_fn);
            f(
                extension_id as *const u8,
                host_contract as *mut c_void,
                contract_buf as *mut c_void,
            )
        }

        unsafe fn call_create_without_host(
            &self,
            create_fn: usize,
            extension_id: usize,
            contract_buf: usize,
        ) -> HRESULT {
            let f: unsafe extern "win64" fn(*const u8, *mut c_void) -> HRESULT =
                std::mem::transmute(create_fn);
            f(extension_id as *const u8, contract_buf as *mut c_void)
        }

        unsafe fn call_free_contract(&self, free_fn: usize, contract_buf: usize) {
            let f: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(free_fn);
            f(contract_buf as *mut c_void);
        }
    }

    fn utf16z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn bem_contract_abi_signature_and_entrypoint_negative_validation() {
        unsafe {
            let _: unsafe extern "win64" fn(
                LPCWSTR,
                *const u8,
                *const u8,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = BemCreateContractFrom;
            let _: unsafe extern "win64" fn(*mut c_void) = BemFreeContract;

            let path = utf16z("C:\\nonexistent_bem163_test.dll");
            let ext = [0x33u8; 16];
            let caller = ContractDescriptionLayout {
                contract_id: CID_NO_HOST.as_ptr() as usize,
                host_contract_description: 0,
                create_with_host: 0,
                create_without_host: 0,
                free_contract: 0,
                interface_count: 0,
                _pad: 0,
            };
            let mut out: *mut c_void = 0x1234usize as *mut c_void;

            // Null contract_out -> E_POINTER.
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    null_mut(),
                ),
                E_POINTER
            );

            // Null inputs -> E_INVALIDARG and *contract_out zeroed.
            assert_eq!(
                BemCreateContractFrom(
                    std::ptr::null(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());

            out = 0x1234usize as *mut c_void;
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    std::ptr::null(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());

            out = 0x1234usize as *mut c_void;
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    std::ptr::null(),
                    null_mut(),
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());

            // Nonexistent DLL -> HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND).
            out = 0x1234usize as *mut c_void;
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    &mut out,
                ),
                hresult_from_win32(err::ERROR_MOD_NOT_FOUND)
            );
            assert!(out.is_null());

            // Protected page checks (readonly contract_out and NOACCESS straddle).
            let pages = VirtualAlloc(null_mut(), 32_768, 0x3000, 0x04).cast::<u8>();
            assert!(!pages.is_null());
            let second = pages.add(16_384);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(second.cast(), 16_384, 0x01, &mut old_prot),
                0
            );

            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    second.cast(),
                ),
                E_POINTER
            );
            assert_eq!(
                BemCreateContractFrom(
                    second.cast(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    second.sub(4),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    second.sub(8),
                    null_mut(),
                    &mut out,
                ),
                E_POINTER
            );

            assert_ne!(
                VirtualProtect(second.cast(), 16_384, 0x02, &mut old_prot),
                0
            );
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    second.cast(),
                ),
                E_POINTER
            );
            assert_ne!(VirtualFree(pages.cast(), 0, 0x8000), 0);

            // Unmapped low pointers -> E_POINTER without crashing.
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    0x1000usize as *mut *mut c_void,
                ),
                E_POINTER
            );
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    0x1000usize as *const u8,
                    (&caller as *const ContractDescriptionLayout).cast(),
                    null_mut(),
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                BemCreateContractFrom(
                    path.as_ptr(),
                    ext.as_ptr(),
                    0x1000usize as *const u8,
                    null_mut(),
                    &mut out,
                ),
                E_POINTER
            );

            // BemFreeContract ignores null and untracked/forged pointers safely.
            BemFreeContract(null_mut());
            let mut forged = [0usize; 4];
            forged[0] = 0xDEAD_BEEF;
            forged[1] = 0x1234_5678;
            BemFreeContract(forged.as_mut_ptr().add(2).cast());
        }
    }

    #[test]
    fn bem_contract_positive_without_host_with_host_unaligned_and_free_order() {
        unsafe {
            let ops = MockOps::new();
            let path = utf16z("C:\\provider\\bem_ok.dll");
            let ext: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

            // 1. Without-host path with unaligned contract_out, ext_id, caller_desc, and dll_desc.
            let mut raw_ext = [0xAAu8; 18];
            raw_ext[1..17].copy_from_slice(&ext);

            let mut raw_caller = [0xBBu8; 18];
            raw_caller[1..9].copy_from_slice(&(CID_UNALIGNED_DESC.as_ptr() as usize).to_le_bytes());
            raw_caller[9..17].copy_from_slice(&0usize.to_le_bytes());

            let mut raw_out = [0xEEu8; 10];
            let odd_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();

            let before_no_host = CREATE_NO_HOST_CALLS.load(Ordering::SeqCst);
            let before_free = FREE_CALLS.load(Ordering::SeqCst);
            assert_eq!(
                create_contract_with(
                    path.as_ptr(),
                    raw_ext.as_ptr().add(1),
                    raw_caller.as_ptr().add(1),
                    0x9999usize as *mut c_void,
                    odd_out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                S_OK
            );
            assert_eq!(raw_out[0], 0xEE);
            assert_eq!(raw_out[9], 0xEE);
            let c1 = odd_out.read_unaligned();
            assert!(!c1.is_null());
            assert_eq!(
                CREATE_NO_HOST_CALLS.load(Ordering::SeqCst),
                before_no_host + 1
            );

            let expected_tag = usize::from_le_bytes(ext[0..8].try_into().unwrap()) ^ 0x1111_2222;
            assert_eq!(c1.cast::<usize>().read_unaligned(), expected_tag);
            assert_eq!(c1.cast::<usize>().add(1).read_unaligned(), 0xCAFE_BABE);

            // Verify retail CONTRACT_WRAPPER header at contract - 0x10.
            let hdr = c1
                .cast::<u8>()
                .sub(size_of::<ContractWrapperHeader>())
                .cast::<ContractWrapperHeader>()
                .read_unaligned();
            assert_eq!(hdr.free_fn, test_free_contract as *const () as usize);
            assert_eq!(hdr.hmodule, 0x7000_0000);

            EVENT_SEQ.lock().unwrap().clear();
            free_contract_with(c1, &ops);
            assert_eq!(FREE_CALLS.load(Ordering::SeqCst), before_free + 1);
            assert_eq!(LAST_FREED_CONTRACT.load(Ordering::SeqCst), c1 as usize);
            assert_eq!(*EVENT_SEQ.lock().unwrap(), vec!["free_cb", "free_lib"]);
            assert_eq!(*ops.freed.lock().unwrap(), vec![0x7000_0000]);
            assert_eq!(
                *ops.loaded.lock().unwrap(),
                vec!["C:\\provider\\bem_ok.dll".to_string()]
            );

            // Second free is a safe no-op.
            free_contract_with(c1, &ops);
            assert_eq!(FREE_CALLS.load(Ordering::SeqCst), before_free + 1);
            assert_eq!(ops.freed.lock().unwrap().len(), 1);

            // 2. With-host path (host_contract_description != NULL).
            let mut host_caller = [0u8; 16];
            host_caller[0..8].copy_from_slice(&(CID_WITH_HOST.as_ptr() as usize).to_le_bytes());
            host_caller[8..16].copy_from_slice(&0x1234usize.to_le_bytes());
            let host_cookie = 0x55AA_1234usize as *mut c_void;
            let mut c2: *mut c_void = null_mut();
            let before_with_host = CREATE_WITH_HOST_CALLS.load(Ordering::SeqCst);
            assert_eq!(
                create_contract_with(
                    path.as_ptr(),
                    ext.as_ptr(),
                    host_caller.as_ptr(),
                    host_cookie,
                    &mut c2,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                S_OK
            );
            assert!(!c2.is_null());
            assert_eq!(
                CREATE_WITH_HOST_CALLS.load(Ordering::SeqCst),
                before_with_host + 1
            );
            assert_eq!(
                LAST_HOST_CONTRACT.load(Ordering::SeqCst),
                host_cookie as usize
            );
            assert_eq!(c2.cast::<usize>().read_unaligned(), host_cookie as usize);
            assert_eq!(c2.cast::<usize>().add(1).read_unaligned(), ext[0] as usize);
            free_contract_with(c2, &ops);

            // 3. Zero-slot contract propagating S_FALSE.
            let mut zero_caller = [0u8; 16];
            zero_caller[0..8].copy_from_slice(&(CID_ZERO_SLOTS.as_ptr() as usize).to_le_bytes());
            let mut c3: *mut c_void = null_mut();
            assert_eq!(
                create_contract_with(
                    path.as_ptr(),
                    ext.as_ptr(),
                    zero_caller.as_ptr(),
                    null_mut(),
                    &mut c3,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                S_FALSE_HR
            );
            assert!(!c3.is_null());
            free_contract_with(c3, &ops);
        }
    }

    #[test]
    fn bem_contract_failure_cleanup_and_limits() {
        unsafe {
            let ops = MockOps::new();
            let ok_path = utf16z("C:\\provider\\bem_ok.dll");
            let no_exp_path = utf16z("C:\\provider\\no_export.dll");
            let ext = [0x44u8; 16];
            let mut out: *mut c_void = null_mut();

            let make_caller = |cid: &[u8; 16], host: usize| {
                let mut buf = [0u8; 16];
                buf[0..8].copy_from_slice(&(cid.as_ptr() as usize).to_le_bytes());
                buf[8..16].copy_from_slice(&host.to_le_bytes());
                buf
            };

            // Missing DllGetContractDescription export -> HRESULT_FROM_WIN32(ERROR_PROC_NOT_FOUND) + FreeLibrary.
            let c_ok = make_caller(&CID_NO_HOST, 0);
            assert_eq!(
                create_contract_with(
                    no_exp_path.as_ptr(),
                    ext.as_ptr(),
                    c_ok.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                hresult_from_win32(err::ERROR_PROC_NOT_FOUND)
            );
            assert!(out.is_null());
            assert_eq!(ops.freed.lock().unwrap().last().copied(), Some(0x7FFF_0000));

            // DllGetContractDescription failure propagates HRESULT and frees module.
            let freed_before = ops.freed.lock().unwrap().len();
            let c_desc_fail = make_caller(&CID_DESC_FAIL, 0);
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_desc_fail.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(ops.freed.lock().unwrap().len(), freed_before + 1);

            // Null dll_desc -> E_POINTER + FreeLibrary.
            let c_null = make_caller(&CID_NULL_DESC, 0);
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_null.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                E_POINTER
            );

            // Missing create callback -> E_INVALIDARG.
            let c_no_create = make_caller(&CID_NO_CREATE, 0);
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_no_create.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                E_INVALIDARG
            );

            // Invalid/untrusted callback -> E_INVALIDARG.
            let c_bad_cb = make_caller(&CID_BAD_CB, 0);
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_bad_cb.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                E_INVALIDARG
            );

            // Excessive interface_count -> E_OUTOFMEMORY.
            let c_huge = make_caller(&CID_HUGE_COUNT, 0);
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_huge.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                E_OUTOFMEMORY
            );

            // Create callback failure propagates HRESULT, frees module & wrapper, does NOT call free_fn.
            let free_before = FREE_CALLS.load(Ordering::SeqCst);
            let freed_before = ops.freed.lock().unwrap().len();
            let c_create_fail = make_caller(&CID_CREATE_FAIL, 0);
            let attempts = CREATE_FAIL_CALLS.load(Ordering::SeqCst);
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_create_fail.as_ptr(),
                    null_mut(),
                    &mut out,
                    &ops,
                    MAX_LIVE_CONTRACTS,
                ),
                E_FAIL
            );
            assert_eq!(CREATE_FAIL_CALLS.load(Ordering::SeqCst), attempts + 1);
            assert!(out.is_null());
            assert_eq!(FREE_CALLS.load(Ordering::SeqCst), free_before);
            assert_eq!(ops.freed.lock().unwrap().len(), freed_before + 1);

            // Live-contract table limit enforcement.
            let existing = contracts().lock().unwrap().entries.len();
            let mut c_cap: *mut c_void = null_mut();
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_ok.as_ptr(),
                    null_mut(),
                    &mut c_cap,
                    &ops,
                    existing + 1,
                ),
                S_OK
            );
            assert!(!c_cap.is_null());
            let mut c_over: *mut c_void = null_mut();
            assert_eq!(
                create_contract_with(
                    ok_path.as_ptr(),
                    ext.as_ptr(),
                    c_ok.as_ptr(),
                    null_mut(),
                    &mut c_over,
                    &ops,
                    existing + 1,
                ),
                E_OUTOFMEMORY
            );
            assert!(c_over.is_null());
            free_contract_with(c_cap, &ops);
        }
    }
}
