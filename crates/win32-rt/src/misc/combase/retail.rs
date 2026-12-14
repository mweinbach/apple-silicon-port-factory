//! Retail x64 combase.dll guest-local helpers verified against Microsoft
//! symbol-server x64 combase.dll disassembly and Windows SDK headers
//! (`objbase.h`, `oaidl.h`, `propidl.h`, `rpcproxy.h`).
//!
//! Covers:
//! - `CoGetApartmentID`: validates `pAptID` and `dcomAptType` (`0` ->
//!   `E_INVALIDARG`, non-`-1` -> `E_NOTIMPL`, `-1`/`APTTYPE_CURRENT` ->
//!   `CO_E_NOTINITIALIZED` when uninitialized or stable non-zero 32-bit ID
//!   for the active STA/MTA/implicit-MTA apartment).
//! - `InternalIsApartmentInitialized`: returns `TRUE` iff the calling thread
//!   has an active explicit STA/MTA or process implicit MTA.
//! - `CoGetProcessIdentifier`: returns a stable process-local 16-byte `GUID`
//!   (`E_INVALIDARG` on null/inaccessible output), without RPCSS brokering.
//! - `FreePropVariantArrayWorker`: clears a `PROPVARIANT` array; when
//!   `fInternal != 0`, frees `VT_STREAM`/`VT_STORAGE`/`VT_STREAMED_OBJECT`/
//!   `VT_STORED_OBJECT` and `VT_VERSIONED_STREAM` inner pointers with
//!   `CoTaskMemFree` instead of `IUnknown::Release`.
//! - `InternalCCFreeUnused`: sweeps unused COM class-server DLLs in the
//!   current apartment with the supplied unload delay (`S_OK`).
//! - `GetFuncDescs` / `ReleaseFuncDescs`: walks an `ITypeInfo` inheritance
//!   chain up to `IUnknown`/`IDispatch`, populates `MethodInfo[oVft / 8]`,
//!   and releases each `FUNCDESC` and retained `ITypeInfo`.
//! - `NdrpFindInterface`: searches a null-terminated `ProxyFileInfo*` list
//!   using custom `pIIDLookupRtn`, binary search (`-1` on `CInterfaceProxyHeader`),
//!   or linear fallback (`CInterfaceStubHeader`).

use super::{
    current_apartment_id, interface, ole32, ApartmentId, CoFreeUnusedLibrariesEx,
    CO_E_NOTINITIALIZED,
};
use crate::com::{Guid, IID_IDispatch, IID_IUnknown};
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use std::cmp::Ordering as CmpOrdering;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

const APTTYPE_CURRENT: i32 = -1;
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;
const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008u32 as i32;

const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_STREAMED_OBJECT: u16 = 68;
const VT_STORED_OBJECT: u16 = 69;
const VT_VERSIONED_STREAM: u16 = 73;

const PROPVARIANT_SIZE: usize = 24;
const VERSIONED_STREAM_SIZE: usize = 24;
const TYPEATTR_MIN_SIZE: usize = 0x38;
const FUNCDESC_MIN_SIZE: usize = 0x2a;
const METHOD_INFO_SIZE: usize = 16;
const PROXY_FILE_INFO_MIN_SIZE: usize = 0x2c;
const MAX_TYPEINFO_DEPTH: usize = 64;
const MAX_PROXY_LIST_LEN: usize = 65536;

static PROCESS_IDENTIFIER: OnceLock<Guid> = OnceLock::new();

fn process_identifier() -> Guid {
    *PROCESS_IDENTIFIER.get_or_init(|| Guid::from_bytes(crate::misc::new_guid()))
}

fn apartment_id_u32(id: ApartmentId) -> u32 {
    let n = match id {
        ApartmentId::Sta(n) | ApartmentId::Mta(n) => n,
    };
    let lo = n as u32;
    if lo != 0 {
        lo
    } else {
        1
    }
}

/// Retail `combase.dll` `0x18016a660` (`jmp IsApartmentInitialized`).
pub unsafe extern "win64" fn InternalIsApartmentInitialized() -> BOOL {
    current_apartment_id().is_some() as BOOL
}

/// Retail `combase.dll` `0x1801a7f80`:
/// `HRESULT CoGetApartmentID(DCOM_APTTYPE dcomAptType, DWORD *pAptID)`.
pub unsafe extern "win64" fn CoGetApartmentID(dcom_apt_type: i32, apt_id: *mut u32) -> HRESULT {
    if check(apt_id.cast(), 4, true).is_err() || dcom_apt_type == 0 {
        return E_INVALIDARG;
    }
    if dcom_apt_type != APTTYPE_CURRENT {
        return E_NOTIMPL;
    }
    let Some(id) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    apt_id.write_unaligned(apartment_id_u32(id));
    S_OK
}

/// Retail `combase.dll` `0x180160110`:
/// `HRESULT CoGetProcessIdentifier(GUID *pguidProcessId)`.
pub unsafe extern "win64" fn CoGetProcessIdentifier(process_id: *mut Guid) -> HRESULT {
    if check(process_id.cast(), 16, true).is_err() {
        return E_INVALIDARG;
    }
    process_id.write_unaligned(process_identifier());
    S_OK
}

unsafe fn clear_propvariant_worker(pv: *mut u8, internal: bool) -> HRESULT {
    if internal {
        let vt = pv.cast::<u16>().read_unaligned();
        match vt {
            VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT | VT_STORED_OBJECT => {
                let ptr = pv.add(8).cast::<*mut c_void>().read_unaligned();
                if !ptr.is_null() {
                    ole32::CoTaskMemFree(ptr);
                }
                std::ptr::write_bytes(pv, 0, PROPVARIANT_SIZE);
                return S_OK;
            }
            VT_VERSIONED_STREAM => {
                let vs = pv.add(8).cast::<*mut u8>().read_unaligned();
                if !vs.is_null() {
                    if check(vs, VERSIONED_STREAM_SIZE, false).is_ok() {
                        let inner = vs.add(16).cast::<*mut c_void>().read_unaligned();
                        if !inner.is_null() {
                            ole32::CoTaskMemFree(inner);
                        }
                    }
                    ole32::CoTaskMemFree(vs.cast());
                }
                std::ptr::write_bytes(pv, 0, PROPVARIANT_SIZE);
                return S_OK;
            }
            _ => {}
        }
    }
    ole32::PropVariantClear(pv)
}

/// Retail `combase.dll` `0x1800fc360`:
/// `HRESULT FreePropVariantArrayWorker(ULONG cVariants, PROPVARIANT *rgvars, BOOL fInternal)`.
pub unsafe extern "win64" fn FreePropVariantArrayWorker(
    c_variants: u32,
    rgvars: *mut u8,
    f_internal: BOOL,
) -> HRESULT {
    if c_variants == 0 {
        return S_OK;
    }
    let Some(total_bytes) = (c_variants as usize).checked_mul(PROPVARIANT_SIZE) else {
        return E_INVALIDARG;
    };
    if check(rgvars, total_bytes, true).is_err() {
        return E_INVALIDARG;
    }
    let internal = f_internal != FALSE;
    let mut hr = S_OK;
    for i in 0..c_variants as usize {
        let elem_hr = clear_propvariant_worker(rgvars.add(i * PROPVARIANT_SIZE), internal);
        if elem_hr == STG_E_INVALIDPARAMETER || elem_hr == DISP_E_BADVARTYPE {
            hr = STG_E_INVALIDPARAMETER;
        } else if elem_hr < 0 && hr == S_OK {
            hr = elem_hr;
        }
    }
    hr
}

/// Retail `combase.dll` `0x180192130` (`jmp CClassCache::FreeUnused`):
/// `HRESULT InternalCCFreeUnused(DWORD dwUnloadDelay)`.
pub unsafe extern "win64" fn InternalCCFreeUnused(dw_unload_delay: u32) -> HRESULT {
    CoFreeUnusedLibrariesEx(dw_unload_delay, 0);
    S_OK
}

struct Descriptor {
    owner: *mut c_void,
    fd: *mut u8,
    release_desc: usize,
    release_owner: usize,
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            crate::call_guest8(
                self.release_desc,
                self.owner as u64,
                self.fd as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            crate::call_guest8(self.release_owner, self.owner as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn get_func_descs_depth(
    type_info: *mut c_void,
    pending: &mut std::collections::BTreeMap<usize, Descriptor>,
    max_bytes: usize,
    depth: usize,
) -> HRESULT {
    if depth >= MAX_TYPEINFO_DEPTH {
        return E_FAIL;
    }
    if type_info.is_null() {
        return E_INVALIDARG;
    }
    let get_type_attr = match interface::method(type_info, 3) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let release_type_attr = match interface::method(type_info, 19) {
        Ok(f) => f,
        Err(hr) => return hr,
    };

    let mut type_attr: *mut u8 = null_mut();
    let hr = crate::call_guest8(
        get_type_attr,
        type_info as u64,
        &mut type_attr as *mut *mut u8 as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if type_attr.is_null() || check(type_attr, TYPEATTR_MIN_SIZE, false).is_err() {
        if !type_attr.is_null() {
            crate::call_guest8(
                release_type_attr,
                type_info as u64,
                type_attr as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
        return E_POINTER;
    }

    let iid = type_attr.cast::<Guid>().read_unaligned();
    if iid == IID_IUnknown || iid == IID_IDispatch {
        let _ = crate::call_guest8(
            release_type_attr,
            type_info as u64,
            type_attr as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        return S_OK;
    }

    let c_funcs = type_attr.add(0x30).cast::<u16>().read_unaligned();
    let c_impl_types = type_attr.add(0x34).cast::<u16>().read_unaligned();
    let max_bytes = max_bytes.min(type_attr.add(0x36).cast::<u16>().read_unaligned() as usize);

    let mut status = S_OK;
    if c_impl_types != 0 {
        status = match (
            interface::method(type_info, 8),
            interface::method(type_info, 14),
        ) {
            (Ok(get_ref_type), Ok(get_ref_type_info)) => {
                let mut hreftype: u32 = 0;
                let h1 = crate::call_guest8(
                    get_ref_type,
                    type_info as u64,
                    0,
                    &mut hreftype as *mut u32 as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if h1 < 0 {
                    h1
                } else {
                    let mut base_ti: *mut c_void = null_mut();
                    let h2 = crate::call_guest8(
                        get_ref_type_info,
                        type_info as u64,
                        hreftype as u64,
                        &mut base_ti as *mut *mut c_void as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as HRESULT;
                    if h2 < 0 {
                        h2
                    } else if base_ti.is_null() {
                        E_POINTER
                    } else {
                        let rec = get_func_descs_depth(base_ti, pending, max_bytes, depth + 1);
                        if let Ok(rel) = interface::method(base_ti, 2) {
                            let _ = crate::call_guest8(rel, base_ti as u64, 0, 0, 0, 0, 0, 0, 0);
                        }
                        rec
                    }
                }
            }
            (Err(e), _) | (_, Err(e)) => e,
        };
    }

    if status >= 0 && c_funcs != 0 {
        match (
            interface::method(type_info, 5),
            interface::method(type_info, 1),
            interface::method(type_info, 20),
            interface::method(type_info, 2),
        ) {
            (Ok(get_func_desc), Ok(add_ref), Ok(release_desc), Ok(release_owner)) => {
                for i in 0..c_funcs as u32 {
                    let mut fd: *mut u8 = null_mut();
                    let h = crate::call_guest8(
                        get_func_desc,
                        type_info as u64,
                        i as u64,
                        &mut fd as *mut *mut u8 as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as HRESULT;
                    if h < 0 {
                        status = h;
                        break;
                    }
                    if fd.is_null() {
                        status = E_POINTER;
                        break;
                    }
                    crate::call_guest8(add_ref, type_info as u64, 0, 0, 0, 0, 0, 0, 0);
                    let desc = Descriptor {
                        owner: type_info,
                        fd,
                        release_desc,
                        release_owner,
                    };
                    if check(fd, FUNCDESC_MIN_SIZE, false).is_err() {
                        status = E_POINTER;
                        break;
                    }
                    let offset = fd.add(0x28).cast::<i16>().read_unaligned() as usize;
                    if offset % 8 != 0 || offset >= max_bytes || max_bytes % 8 != 0 {
                        status = E_INVALIDARG;
                        break;
                    }
                    pending.insert(offset / 8, desc);
                }
            }
            (Err(e), _, _, _) | (_, Err(e), _, _) | (_, _, Err(e), _) | (_, _, _, Err(e)) => {
                status = e
            }
        }
    }

    let _ = crate::call_guest8(
        release_type_attr,
        type_info as u64,
        type_attr as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    status
}

/// Retail `combase.dll` `0x1800ecd50`:
/// `HRESULT GetFuncDescs(ITypeInfo *pTypeInfo, MethodInfo *pMethodInfo)`.
pub unsafe extern "win64" fn GetFuncDescs(type_info: *mut c_void, method_info: *mut u8) -> HRESULT {
    if method_info.is_null() {
        return E_INVALIDARG;
    }
    // Retain each descriptor until all callbacks finish. A failure anywhere
    // in the inheritance chain must not leave a half-published table.
    let mut pending = std::collections::BTreeMap::new();
    let hr = get_func_descs_depth(type_info, &mut pending, usize::MAX, 0);
    if hr < 0 {
        return hr;
    }
    if let Some((&last, _)) = pending.last_key_value() {
        if check(method_info, (last + 1) * METHOD_INFO_SIZE, true).is_err() {
            return E_POINTER;
        }
    }
    for (slot, desc) in pending {
        let entry = method_info.add(slot * METHOD_INFO_SIZE);
        entry.cast::<*mut u8>().write_unaligned(desc.fd);
        entry
            .add(8)
            .cast::<*mut c_void>()
            .write_unaligned(desc.owner);
        std::mem::forget(desc);
    }
    S_OK
}

/// Retail `combase.dll` `0x1800eced0`:
/// `HRESULT ReleaseFuncDescs(USHORT numMethods, MethodInfo *pMethodInfo)`.
pub unsafe extern "win64" fn ReleaseFuncDescs(num_methods: u16, method_info: *mut u8) -> HRESULT {
    if method_info.is_null() || num_methods == 0 {
        return S_OK;
    }
    let total = (num_methods as usize) * METHOD_INFO_SIZE;
    if check(method_info, total, true).is_err() {
        return E_POINTER;
    }
    for i in 0..num_methods as usize {
        let entry = method_info.add(i * METHOD_INFO_SIZE);
        let fd = entry.cast::<*mut u8>().read_unaligned();
        if fd.is_null() {
            continue;
        }
        let ti = entry.add(8).cast::<*mut c_void>().read_unaligned();
        std::ptr::write_bytes(entry, 0, METHOD_INFO_SIZE);
        if !ti.is_null() {
            if let Ok(rel_fd) = interface::method(ti, 20) {
                let _ = crate::call_guest8(rel_fd, ti as u64, fd as u64, 0, 0, 0, 0, 0, 0);
            }
            if let Ok(rel) = interface::method(ti, 2) {
                let _ = crate::call_guest8(rel, ti as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
    S_OK
}

unsafe fn proxy_header_iid_bytes(
    proxy_vtbl_list: *const *const u8,
    index: usize,
) -> Option<[u8; 16]> {
    let slot = proxy_vtbl_list.add(index);
    if check(slot.cast(), 8, false).is_err() {
        return None;
    }
    let entry = slot.read_unaligned();
    if entry.is_null() || check(entry, 16, false).is_err() {
        return None;
    }
    let piid = entry.add(8).cast::<*const u8>().read_unaligned();
    if piid.is_null() || check(piid, 16, false).is_err() {
        return None;
    }
    Some(piid.cast::<[u8; 16]>().read_unaligned())
}

unsafe fn find_in_proxy_file_info(
    pfi: *const u8,
    riid: *const Guid,
    target_bytes: &[u8; 16],
) -> Option<i32> {
    if check(pfi, PROXY_FILE_INFO_MIN_SIZE, false).is_err() {
        return None;
    }
    let proxy_vtbl_list = pfi.cast::<*const *const u8>().read_unaligned();
    let stub_vtbl_list = pfi.add(0x08).cast::<*const *const u8>().read_unaligned();
    let lookup_rtn = pfi.add(0x20).cast::<usize>().read_unaligned();
    let table_size = pfi.add(0x28).cast::<u16>().read_unaligned();
    let table_version = pfi.add(0x2a).cast::<u16>().read_unaligned();

    if table_version >= 1 && lookup_rtn != 0 {
        if lookup_rtn == usize::MAX {
            // Binary search over CInterfaceProxyVtbl list sorted by memcmp(piid, riid, 16).
            if table_size == 0 || proxy_vtbl_list.is_null() {
                return None;
            }
            let mut low: u16 = 0;
            let mut high: u16 = table_size - 1;
            while high.saturating_sub(low) >= 8 {
                let mid = low + ((high - low) >> 1);
                let bytes = proxy_header_iid_bytes(proxy_vtbl_list, mid as usize)?;
                match bytes.cmp(target_bytes) {
                    CmpOrdering::Equal => return Some(mid as i32),
                    CmpOrdering::Less => low = mid,
                    CmpOrdering::Greater => high = mid,
                }
            }
            for idx in low..=high {
                let bytes = proxy_header_iid_bytes(proxy_vtbl_list, idx as usize)?;
                if &bytes == target_bytes {
                    return Some(idx as i32);
                }
            }
            return None;
        }

        // Custom PIIDLookup callback: int (*pIIDLookupRtn)(const IID *, int *).
        if interface::validate_function(lookup_rtn).is_err() {
            return None;
        }
        let mut found_idx: i32 = 0;
        let hit = crate::call_guest8(
            lookup_rtn,
            riid as u64,
            &mut found_idx as *mut i32 as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as i32;
        return (hit != 0).then_some(found_idx);
    }

    // Linear scan fallback: walk until pProxyVtblList[j] == NULL, reading
    // CInterfaceStubHeader.piid at offset 0 of pStubVtblList[j].
    if proxy_vtbl_list.is_null() || stub_vtbl_list.is_null() {
        return None;
    }
    for j in 0..MAX_PROXY_LIST_LEN {
        let p_slot = proxy_vtbl_list.add(j);
        if check(p_slot.cast(), 8, false).is_err() || p_slot.read_unaligned().is_null() {
            break;
        }
        let s_slot = stub_vtbl_list.add(j);
        if check(s_slot.cast(), 8, false).is_err() {
            break;
        }
        let stub_vtbl = s_slot.read_unaligned();
        if stub_vtbl.is_null() || check(stub_vtbl, 8, false).is_err() {
            break;
        }
        let piid = stub_vtbl.cast::<*const u8>().read_unaligned();
        if !piid.is_null()
            && check(piid, 16, false).is_ok()
            && &piid.cast::<[u8; 16]>().read_unaligned() == target_bytes
        {
            return Some(j as i32);
        }
    }
    None
}

/// Retail `combase.dll` `0x180106640`:
/// `BOOL NdrpFindInterface(const ProxyFileInfo **pProxyFileList, REFIID riid,
///  const ProxyFileInfo **ppProxyFileInfo, long *pIndex)`.
pub unsafe extern "win64" fn NdrpFindInterface(
    proxy_file_list: *const *const u8,
    riid: *const Guid,
    out_proxy_file_info: *mut *const u8,
    out_index: *mut i32,
) -> BOOL {
    if check(proxy_file_list.cast(), 8, false).is_err()
        || check(riid.cast(), 16, false).is_err()
        || (!out_proxy_file_info.is_null() && check(out_proxy_file_info.cast(), 8, true).is_err())
        || (!out_index.is_null() && check(out_index.cast(), 4, true).is_err())
    {
        return FALSE;
    }
    let target_bytes = riid.read_unaligned().to_bytes();
    for i in 0..MAX_PROXY_LIST_LEN {
        let slot = proxy_file_list.add(i);
        if check(slot.cast(), 8, false).is_err() {
            return FALSE;
        }
        let pfi = slot.read_unaligned();
        if pfi.is_null() {
            return FALSE;
        }
        if let Some(index) = find_in_proxy_file_info(pfi, riid, &target_bytes) {
            if !out_proxy_file_info.is_null() && check(out_proxy_file_info.cast(), 8, true).is_ok()
            {
                out_proxy_file_info.write_unaligned(pfi);
            }
            if !out_index.is_null() && check(out_index.cast(), 4, true).is_ok() {
                out_index.write_unaligned(index);
            }
            return TRUE;
        }
    }
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_release, guid, qi_helper, register_vtable, register_vtable_ptrs, ComObj,
    };
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Barrier};

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_MULTITHREADED: u32 = 0x0;

    #[test]
    fn apartment_id_and_initialized_track_sta_mta_and_implicit_mta() {
        // Test 1: STA isolation across threads + uninit/reinit distinct IDs + invalid selectors.
        let sta_ready = Arc::new(Barrier::new(2));
        let sta_done = Arc::new(Barrier::new(2));
        let sta_ready_bg = Arc::clone(&sta_ready);
        let sta_done_bg = Arc::clone(&sta_done);

        let sta_thread = std::thread::spawn(move || unsafe {
            let mut raw = [0xA5u8; 6];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u32>();
            unaligned.write_unaligned(0xDEAD_BEEF);

            assert_eq!(InternalIsApartmentInitialized(), FALSE);
            assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, null_mut()), E_INVALIDARG);
            assert_eq!(CoGetApartmentID(1, null_mut()), E_INVALIDARG);
            assert_eq!(CoGetApartmentID(0, unaligned), E_INVALIDARG);
            assert_eq!(unaligned.read_unaligned(), 0xDEAD_BEEF);
            assert_eq!(CoGetApartmentID(1, unaligned), E_NOTIMPL);
            assert_eq!(CoGetApartmentID(2, unaligned), E_NOTIMPL);
            assert_eq!(CoGetApartmentID(3, unaligned), E_NOTIMPL);
            assert_eq!(unaligned.read_unaligned(), 0xDEAD_BEEF);
            assert_eq!(
                CoGetApartmentID(APTTYPE_CURRENT, unaligned),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(unaligned.read_unaligned(), 0xDEAD_BEEF);
            assert_eq!((raw[0], raw[5]), (0xA5, 0xA5));

            assert_eq!(
                super::super::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_eq!(InternalIsApartmentInitialized(), TRUE);
            assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, unaligned), S_OK);
            let id1 = unaligned.read_unaligned();
            assert_ne!(id1, 0);
            assert_eq!((raw[0], raw[5]), (0xA5, 0xA5));

            let mut again = 0u32;
            assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, &mut again), S_OK);
            assert_eq!(again, id1);

            sta_ready_bg.wait();
            sta_done_bg.wait();

            super::super::CoUninitialize();
            assert_eq!(InternalIsApartmentInitialized(), FALSE);
            assert_eq!(
                CoGetApartmentID(APTTYPE_CURRENT, &mut again),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(again, id1);

            assert_eq!(
                super::super::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let mut id_reinit = 0u32;
            assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, &mut id_reinit), S_OK);
            assert_ne!(id_reinit, 0);
            assert_ne!(id_reinit, id1);
            super::super::CoUninitialize();
            id1
        });

        let observer_thread = std::thread::spawn(move || unsafe {
            sta_ready.wait();
            // Another thread's STA must not mark this thread initialized.
            assert_eq!(InternalIsApartmentInitialized(), FALSE);
            let mut id2 = 0x1111_2222u32;
            assert_eq!(
                CoGetApartmentID(APTTYPE_CURRENT, &mut id2),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(id2, 0x1111_2222);

            assert_eq!(
                super::super::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_eq!(InternalIsApartmentInitialized(), TRUE);
            assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, &mut id2), S_OK);
            assert_ne!(id2, 0);
            super::super::CoUninitialize();
            sta_done.wait();
            id2
        });

        let id1 = sta_thread.join().unwrap();
        let id2 = observer_thread.join().unwrap();
        assert_ne!(id1, id2);

        // Test 2: Shared MTA + implicit MTA via CoIncrementMTAUsage across threads.
        std::thread::spawn(|| unsafe {
            let mut cookie: *mut c_void = null_mut();
            assert_eq!(super::super::CoIncrementMTAUsage(&mut cookie), S_OK);
            assert!(!cookie.is_null());

            assert_eq!(InternalIsApartmentInitialized(), TRUE);
            let mut implicit_a = 0u32;
            assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, &mut implicit_a), S_OK);
            assert_ne!(implicit_a, 0);

            let explicit_b = std::thread::spawn(|| {
                assert_eq!(InternalIsApartmentInitialized(), TRUE);
                let mut before_init = 0u32;
                assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, &mut before_init), S_OK);
                assert_eq!(
                    super::super::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                    S_OK
                );
                let mut after_init = 0u32;
                assert_eq!(CoGetApartmentID(APTTYPE_CURRENT, &mut after_init), S_OK);
                assert_eq!(before_init, after_init);
                super::super::CoUninitialize();
                after_init
            })
            .join()
            .unwrap();
            assert_eq!(explicit_b, implicit_a);

            assert_eq!(super::super::CoDecrementMTAUsage(cookie), S_OK);
            assert_eq!(InternalIsApartmentInitialized(), FALSE);
            let mut after = 0x5555_6666u32;
            assert_eq!(
                CoGetApartmentID(APTTYPE_CURRENT, &mut after),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(after, 0x5555_6666);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn process_identifier_is_stable_nonzero_and_validates_pointer() {
        unsafe {
            assert_eq!(CoGetProcessIdentifier(null_mut()), E_INVALIDARG);

            let mut raw = [0x3Cu8; 18];
            let unaligned = raw.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(CoGetProcessIdentifier(unaligned), S_OK);
            assert_eq!((raw[0], raw[17]), (0x3C, 0x3C));
            let first = unaligned.read_unaligned();
            assert_ne!(first, Guid::ZERO);

            let second = std::thread::spawn(|| {
                let mut g = Guid::ZERO;
                assert_eq!(CoGetProcessIdentifier(&mut g), S_OK);
                g
            })
            .join()
            .unwrap();
            assert_eq!(first, second);
        }
    }

    struct ReleaseCounter(Arc<AtomicU32>);

    unsafe extern "win64" fn counter_qi(
        this: *mut ComObj<ReleaseCounter>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn counter_release(this: *mut ComObj<ReleaseCounter>) -> u32 {
        ComObj::inner(this).0.fetch_add(1, Ordering::Relaxed);
        com_release(this)
    }

    #[test]
    fn free_propvariant_array_worker_handles_external_and_internal_modes() {
        unsafe {
            assert_eq!(FreePropVariantArrayWorker(0, null_mut(), FALSE), S_OK);
            assert_eq!(FreePropVariantArrayWorker(0, null_mut(), TRUE), S_OK);
            assert_eq!(
                FreePropVariantArrayWorker(1, null_mut(), FALSE),
                E_INVALIDARG
            );
            assert_eq!(
                FreePropVariantArrayWorker(1, null_mut(), TRUE),
                E_INVALIDARG
            );

            let vtbl = register_vtable([
                counter_qi as *const () as usize,
                com_add_ref::<ReleaseCounter> as *const () as usize,
                counter_release as *const () as usize,
            ]);
            let releases = Arc::new(AtomicU32::new(0));
            let obj1 = ComObj::new(vtbl.as_ptr(), ReleaseCounter(Arc::clone(&releases)));
            let obj2 = ComObj::new(vtbl.as_ptr(), ReleaseCounter(Arc::clone(&releases)));

            // External mode (fInternal = FALSE): releases COM pointers, aggregates STG_E_INVALIDPARAMETER,
            // and continues clearing all remaining elements.
            let mut ext = [0u8; PROPVARIANT_SIZE * 4];
            // [0]: VT_STREAM -> obj1
            ext.as_mut_ptr().cast::<u16>().write_unaligned(VT_STREAM);
            ext.as_mut_ptr()
                .add(8)
                .cast::<*mut c_void>()
                .write_unaligned(obj1.cast());
            // [1]: invalid VT 0x004A
            ext.as_mut_ptr()
                .add(PROPVARIANT_SIZE)
                .cast::<u16>()
                .write_unaligned(0x004A);
            // [2]: VT_VERSIONED_STREAM -> CoTaskMemAlloc VERSIONEDSTREAM containing obj2
            let vs = ole32::CoTaskMemAlloc(VERSIONED_STREAM_SIZE) as *mut u8;
            assert!(!vs.is_null());
            std::ptr::write_bytes(vs, 0, VERSIONED_STREAM_SIZE);
            vs.add(16)
                .cast::<*mut c_void>()
                .write_unaligned(obj2.cast());
            ext.as_mut_ptr()
                .add(PROPVARIANT_SIZE * 2)
                .cast::<u16>()
                .write_unaligned(VT_VERSIONED_STREAM);
            ext.as_mut_ptr()
                .add(PROPVARIANT_SIZE * 2 + 8)
                .cast::<*mut u8>()
                .write_unaligned(vs);
            // [3]: VT_LPSTR -> CoTaskMemAlloc buffer
            let s = ole32::CoTaskMemAlloc(8) as *mut u8;
            assert!(!s.is_null());
            ext.as_mut_ptr()
                .add(PROPVARIANT_SIZE * 3)
                .cast::<u16>()
                .write_unaligned(30);
            ext.as_mut_ptr()
                .add(PROPVARIANT_SIZE * 3 + 8)
                .cast::<*mut u8>()
                .write_unaligned(s);

            assert_eq!(
                FreePropVariantArrayWorker(4, ext.as_mut_ptr(), FALSE),
                STG_E_INVALIDPARAMETER
            );
            assert_eq!(releases.load(Ordering::Relaxed), 2);
            assert!(ext.iter().all(|&b| b == 0));

            // Internal mode (fInternal = TRUE): unaligned array with CoTaskMemAlloc string pointers
            // stored in VT_STREAM..=VT_STORED_OBJECT and VT_VERSIONED_STREAM (must NOT call Release).
            let mut raw = [0x5Au8; PROPVARIANT_SIZE * 5 + 2];
            let base = raw.as_mut_ptr().add(1);
            std::ptr::write_bytes(base, 0, PROPVARIANT_SIZE * 5);

            for (idx, vt) in [VT_STREAM, VT_STORAGE, VT_STREAMED_OBJECT, VT_STORED_OBJECT]
                .into_iter()
                .enumerate()
            {
                let name = ole32::CoTaskMemAlloc(16);
                assert!(!name.is_null());
                let p = base.add(idx * PROPVARIANT_SIZE);
                p.cast::<u16>().write_unaligned(vt);
                p.add(8).cast::<*mut c_void>().write_unaligned(name);
            }
            let vs_int = ole32::CoTaskMemAlloc(VERSIONED_STREAM_SIZE) as *mut u8;
            let vs_name = ole32::CoTaskMemAlloc(16);
            assert!(!vs_int.is_null() && !vs_name.is_null());
            std::ptr::write_bytes(vs_int, 0, VERSIONED_STREAM_SIZE);
            vs_int
                .add(16)
                .cast::<*mut c_void>()
                .write_unaligned(vs_name);
            let p4 = base.add(4 * PROPVARIANT_SIZE);
            p4.cast::<u16>().write_unaligned(VT_VERSIONED_STREAM);
            p4.add(8).cast::<*mut u8>().write_unaligned(vs_int);

            assert_eq!(FreePropVariantArrayWorker(5, base, TRUE), S_OK);
            assert_eq!((raw[0], raw[PROPVARIANT_SIZE * 5 + 1]), (0x5A, 0x5A));
            assert!(raw[1..1 + PROPVARIANT_SIZE * 5].iter().all(|&b| b == 0));
        }
    }

    struct MockTypeInfo {
        iid: Guid,
        base: *mut c_void,
        ovft: i16,
        type_attr: [u8; 64],
        func_desc: [u8; 64],
        attr_outstanding: Cell<i32>,
        fd_outstanding: Cell<i32>,
    }

    unsafe extern "win64" fn ti_qi(
        this: *mut ComObj<MockTypeInfo>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn ti_get_type_attr(
        this: *mut ComObj<MockTypeInfo>,
        out: *mut *mut u8,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.attr_outstanding.set(inner.attr_outstanding.get() + 1);
        out.write_unaligned(inner.type_attr.as_ptr().cast_mut());
        S_OK
    }

    unsafe extern "win64" fn ti_get_func_desc(
        this: *mut ComObj<MockTypeInfo>,
        index: u32,
        out: *mut *mut u8,
    ) -> HRESULT {
        if index != 0 {
            return E_INVALIDARG;
        }
        let inner = ComObj::inner(this);
        inner.fd_outstanding.set(inner.fd_outstanding.get() + 1);
        out.write_unaligned(inner.func_desc.as_ptr().cast_mut());
        S_OK
    }

    unsafe extern "win64" fn ti_get_ref_type_of_impl(
        _this: *mut ComObj<MockTypeInfo>,
        index: u32,
        out: *mut u32,
    ) -> HRESULT {
        if index != 0 {
            return E_INVALIDARG;
        }
        out.write_unaligned(0x77);
        S_OK
    }

    unsafe extern "win64" fn ti_get_ref_type_info(
        this: *mut ComObj<MockTypeInfo>,
        hreftype: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if hreftype != 0x77 {
            return E_INVALIDARG;
        }
        let base = ComObj::inner(this).base;
        if !base.is_null() {
            com_add_ref(base.cast::<ComObj<MockTypeInfo>>());
        }
        out.write_unaligned(base);
        S_OK
    }

    unsafe extern "win64" fn ti_release_type_attr(this: *mut ComObj<MockTypeInfo>, _attr: *mut u8) {
        let inner = ComObj::inner(this);
        inner.attr_outstanding.set(inner.attr_outstanding.get() - 1);
    }

    unsafe extern "win64" fn ti_release_func_desc(this: *mut ComObj<MockTypeInfo>, _fd: *mut u8) {
        let inner = ComObj::inner(this);
        inner.fd_outstanding.set(inner.fd_outstanding.get() - 1);
    }

    unsafe fn make_mock_typeinfo(
        vtbl: *const usize,
        iid: Guid,
        base: *mut c_void,
        c_funcs: u16,
        ovft: i16,
    ) -> *mut ComObj<MockTypeInfo> {
        let mut type_attr = [0u8; 64];
        type_attr[..16].copy_from_slice(&iid.to_bytes());
        type_attr[0x30..0x32].copy_from_slice(&c_funcs.to_le_bytes());
        let c_impl: u16 = if base.is_null() { 0 } else { 1 };
        type_attr[0x34..0x36].copy_from_slice(&c_impl.to_le_bytes());
        type_attr[0x36..0x38].copy_from_slice(&(ovft as u16 + 8).to_le_bytes());

        let mut func_desc = [0u8; 64];
        func_desc[0x28..0x2a].copy_from_slice(&ovft.to_le_bytes());

        ComObj::new(
            vtbl,
            MockTypeInfo {
                iid,
                base,
                ovft,
                type_attr,
                func_desc,
                attr_outstanding: Cell::new(0),
                fd_outstanding: Cell::new(0),
            },
        )
    }

    #[test]
    fn get_and_release_func_descs_walk_inheritance_and_balance_refs() {
        unsafe {
            assert_eq!(GetFuncDescs(null_mut(), null_mut()), E_INVALIDARG);
            assert_eq!(ReleaseFuncDescs(0, null_mut()), S_OK);
            assert_eq!(ReleaseFuncDescs(4, null_mut()), S_OK);

            let mut slots = [0usize; 21];
            slots[0] = ti_qi as *const () as usize;
            slots[1] = com_add_ref::<MockTypeInfo> as *const () as usize;
            slots[2] = com_release::<MockTypeInfo> as *const () as usize;
            slots[3] = ti_get_type_attr as *const () as usize;
            slots[5] = ti_get_func_desc as *const () as usize;
            slots[8] = ti_get_ref_type_of_impl as *const () as usize;
            slots[14] = ti_get_ref_type_info as *const () as usize;
            slots[19] = ti_release_type_attr as *const () as usize;
            slots[20] = ti_release_func_desc as *const () as usize;
            let vtbl = register_vtable(slots);

            let root = make_mock_typeinfo(vtbl.as_ptr(), IID_IUnknown, null_mut(), 0, 0);
            let base_iid = guid("11111111-2222-3333-4444-555555555551");
            let deriv_iid = guid("11111111-2222-3333-4444-555555555552");
            let base = make_mock_typeinfo(vtbl.as_ptr(), base_iid, root.cast(), 1, 24);
            let deriv = make_mock_typeinfo(vtbl.as_ptr(), deriv_iid, base.cast(), 1, 32);

            let mut table = [0usize; 10]; // 5 MethodInfo entries * 2 pointers
            assert_eq!(GetFuncDescs(deriv.cast(), table.as_mut_ptr().cast()), S_OK);

            // Slots 0..3 remain empty; slot 3 = base (oVft 24), slot 4 = deriv (oVft 32).
            assert_eq!((table[0], table[2], table[4]), (0, 0, 0));
            assert_eq!(table[6], ComObj::inner(base).func_desc.as_ptr() as usize);
            assert_eq!(table[7], base as usize);
            assert_eq!(table[8], ComObj::inner(deriv).func_desc.as_ptr() as usize);
            assert_eq!(table[9], deriv as usize);
            assert_eq!(ComObj::inner(root).attr_outstanding.get(), 0);
            assert_eq!(ComObj::inner(base).attr_outstanding.get(), 0);
            assert_eq!(ComObj::inner(deriv).attr_outstanding.get(), 0);
            assert_eq!(ComObj::inner(base).fd_outstanding.get(), 1);
            assert_eq!(ComObj::inner(deriv).fd_outstanding.get(), 1);

            assert_eq!(ReleaseFuncDescs(5, table.as_mut_ptr().cast()), S_OK);
            assert!(table.iter().all(|&w| w == 0));
            assert_eq!(ComObj::inner(base).fd_outstanding.get(), 0);
            assert_eq!(ComObj::inner(deriv).fd_outstanding.get(), 0);
            assert_eq!(ComObj::inner(base).iid, base_iid);
            assert_eq!(ComObj::inner(deriv).ovft, 32);
            let bad = make_mock_typeinfo(vtbl.as_ptr(), deriv_iid, base.cast(), 1, 33);
            assert_eq!(
                GetFuncDescs(bad.cast(), table.as_mut_ptr().cast()),
                E_INVALIDARG
            );
            assert!(table.iter().all(|&w| w == 0));
            assert_eq!(ComObj::inner(base).fd_outstanding.get(), 0);
            assert_eq!(ComObj::inner(bad).fd_outstanding.get(), 0);
            assert_eq!(com_release(bad), 0);

            assert_eq!(com_release(deriv), 0);
            assert_eq!(com_release(base), 0);
            assert_eq!(com_release(root), 0);
        }
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct TestProxyHdr {
        stubless: usize,
        piid: *const Guid,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct TestStubHdr {
        piid: *const Guid,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct TestProxyFileInfo {
        proxy_vtbl_list: *const *const u8,
        stub_vtbl_list: *const *const u8,
        names: usize,
        delegated: usize,
        lookup_rtn: usize,
        table_size: u16,
        table_version: u16,
        pad: u32,
    }

    const CUSTOM_TARGET_IID: Guid = guid("aaaa0000-0000-0000-0000-000000000099");

    unsafe extern "win64" fn custom_iid_lookup(riid: *const Guid, index: *mut i32) -> i32 {
        if riid.read_unaligned() == CUSTOM_TARGET_IID {
            index.write_unaligned(7);
            1
        } else {
            0
        }
    }

    #[test]
    fn ndrp_find_interface_supports_linear_binary_and_custom_lookup() {
        unsafe {
            register_vtable_ptrs(&[custom_iid_lookup as *const () as usize]);

            // 1. Binary-search table (12 sorted GUIDs by raw byte order so both binary & tail run).
            let mut sorted_iids = [Guid::ZERO; 12];
            for (i, slot) in sorted_iids.iter_mut().enumerate() {
                let mut bytes = [0u8; 16];
                bytes[0] = (i as u8) * 10 + 1;
                bytes[15] = 0x46;
                *slot = Guid::from_bytes(bytes);
            }
            let bs_hdrs: Vec<TestProxyHdr> = sorted_iids
                .iter()
                .map(|g| TestProxyHdr {
                    stubless: 0,
                    piid: g as *const Guid,
                })
                .collect();
            let bs_ptrs: Vec<*const u8> = bs_hdrs
                .iter()
                .map(|h| h as *const TestProxyHdr as *const u8)
                .collect();
            let pfi_bs = TestProxyFileInfo {
                proxy_vtbl_list: bs_ptrs.as_ptr(),
                stub_vtbl_list: std::ptr::null(),
                names: 0,
                delegated: 0,
                lookup_rtn: usize::MAX,
                table_size: bs_ptrs.len() as u16,
                table_version: 1,
                pad: 0,
            };

            // 2. Linear fallback table (TableVersion = 0, lookup_rtn = 0).
            let lin_iid = guid("bbbb0000-0000-0000-0000-000000000001");
            let lin_proxy = TestProxyHdr {
                stubless: 0,
                piid: &lin_iid,
            };
            let lin_stub = TestStubHdr { piid: &lin_iid };
            let lin_proxy_list = [
                &lin_proxy as *const TestProxyHdr as *const u8,
                std::ptr::null(),
            ];
            let lin_stub_list = [&lin_stub as *const TestStubHdr as *const u8];
            let pfi_lin = TestProxyFileInfo {
                proxy_vtbl_list: lin_proxy_list.as_ptr(),
                stub_vtbl_list: lin_stub_list.as_ptr(),
                names: 0,
                delegated: 0,
                lookup_rtn: 0,
                table_size: 1,
                table_version: 0,
                pad: 0,
            };

            // 3. Custom PIIDLookup callback table.
            let pfi_custom = TestProxyFileInfo {
                proxy_vtbl_list: std::ptr::null(),
                stub_vtbl_list: std::ptr::null(),
                names: 0,
                delegated: 0,
                lookup_rtn: custom_iid_lookup as *const () as usize,
                table_size: 0,
                table_version: 1,
                pad: 0,
            };

            let list = [
                &pfi_bs as *const TestProxyFileInfo as *const u8,
                &pfi_lin as *const TestProxyFileInfo as *const u8,
                &pfi_custom as *const TestProxyFileInfo as *const u8,
                std::ptr::null(),
            ];

            // Binary-search hits across low, mid, and high boundaries.
            for idx in [0usize, 5, 11] {
                let mut out_pfi: *const u8 = std::ptr::null();
                let mut out_idx: i32 = -1;
                assert_eq!(
                    NdrpFindInterface(list.as_ptr(), &sorted_iids[idx], &mut out_pfi, &mut out_idx),
                    TRUE
                );
                assert_eq!(out_pfi, list[0]);
                assert_eq!(out_idx, idx as i32);
            }

            // Linear fallback hit with NULL optional output pointers also tolerated.
            let mut out_pfi: *const u8 = std::ptr::null();
            let mut out_idx: i32 = -1;
            assert_eq!(
                NdrpFindInterface(list.as_ptr(), &lin_iid, &mut out_pfi, &mut out_idx),
                TRUE
            );
            assert_eq!(out_pfi, list[1]);
            assert_eq!(out_idx, 0);
            assert_eq!(
                NdrpFindInterface(list.as_ptr(), &lin_iid, null_mut(), null_mut()),
                TRUE
            );

            // Custom callback hit.
            assert_eq!(
                NdrpFindInterface(
                    list.as_ptr(),
                    &CUSTOM_TARGET_IID,
                    &mut out_pfi,
                    &mut out_idx
                ),
                TRUE
            );
            assert_eq!(out_pfi, list[2]);
            assert_eq!(out_idx, 7);

            // Miss and null inputs.
            let missing = guid("ffffffff-ffff-ffff-ffff-ffffffffffff");
            assert_eq!(
                NdrpFindInterface(list.as_ptr(), &missing, &mut out_pfi, &mut out_idx),
                FALSE
            );
            assert_eq!(
                NdrpFindInterface(std::ptr::null(), &missing, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(
                NdrpFindInterface(list.as_ptr(), std::ptr::null(), null_mut(), null_mut()),
                FALSE
            );
        }
    }

    #[test]
    fn internal_cc_free_unused_runs_apartment_sweep() {
        std::thread::spawn(|| unsafe {
            assert_eq!(InternalCCFreeUnused(0), S_OK);
            assert_eq!(
                super::super::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_eq!(InternalCCFreeUnused(0), S_OK);
            assert_eq!(InternalCCFreeUnused(INFINITE), S_OK);
            super::super::CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
