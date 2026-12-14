//! Verified `windows.storage.dll` property-store, info-tip, and related-item exports:
//! - Named: `CreateVolatilePropertyStore` (Win11 `#163`, RVA `0x90e40`),
//!   `CreateExtrinsicPropertyStore` (Wine & Win11 `#943`, RVA `0x81e80`)
//! - Ordinal-only:
//!   - `#243` (`SHGetPropertyStoreFromIDList`, RVA `0x582020`)
//!   - `#264` (`CreateInfoTipFromItem2`, RVA `0x1e5c60`)
//!   - `#781` (`SHApplyPropertiesToItem`, RVA `0x24f780`)
//!   - `#788` (`SHCreateRelatedItemFromIDList`, RVA `0x1591a0`)
//!   - `#789` (`SHCreateRelatedItemWithParent`, RVA `0x55ef0`)
//!   - `#791` (`SHCreateRelatedItem`, RVA `0x55fa0`)
//!
//! ABI and semantics verified read-only via `llvm-objdump -p/-d` against retail x64
//! `windows.storage.dll`, Microsoft public PDB RVA map (`storage1.map`), Wine 12
//! `windows.storage.spec`, and Windows SDK `shobjidl.h` / `propsys.h`.
//!
//! Note: `STORAGE_FillResultWithNullForKeys` (Win11 `#550`, RVA `0x339440`) is
//! COMDAT-folded in retail `windows.storage.dll` to `mov eax, E_NOTIMPL; ret`
//! with no active retail ABI or behavior and is intentionally not implemented here.

use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, com_release,
    guid, read_guid, read_guid_from_bytes, register_vtable_once, write_guid_bytes, write_null_out,
    BHID_SFObject, ComObj, ComPtr, Guid, IID_IAgileObject, IID_IShellItem, IID_IShellItem2,
    IID_IUnknown,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree, PropVariantClear, PropVariantCopy};
use crate::misc::oleaut32::VariantClear;
use crate::misc::propsys;
use crate::misc::shell32;
use crate::misc::shlwapi::SHLoadIndirectString;
use crate::strings;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, LPCWSTR,
    S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

// Standard HRESULTs not re-exported by crate::types.
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const HRESULT_ERROR_ALREADY_INITIALIZED: HRESULT = 0x8007_04DFu32 as i32;
const COPYENGINE_S_RETRY: HRESULT = 0x0027_0004u32 as i32;
const COPYENGINE_S_USER_IGNORED: HRESULT = 0x0027_0005u32 as i32;
const COPYENGINE_E_ACCESS_DENIED_SRC: HRESULT = 0x8027_003Fu32 as i32;

// Property-system and shell interface IIDs verified against Windows SDK + retail DLL.
const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const IID_INAMED_PROPERTY_STORE: Guid = guid("71604b0f-97b0-4764-8577-2f13e98a1422");
const IID_IINITIALIZE_WITH_FILE: Guid = guid("b7d14566-0509-4cce-a71f-0a554233bd9b");
const IID_IPROPERTY_DESCRIPTION: Guid = guid("6f79d558-3e96-4549-a1d1-7d75d2288814");
const IID_IPROPERTY_DESCRIPTION_LIST: Guid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");
const IID_IPROPERTY_CHANGE: Guid = guid("f917bc8a-1bba-4478-a245-1bde03eb9431");
const IID_IPROPERTY_CHANGE_ARRAY: Guid = guid("380f5cad-1b5e-42f2-805d-637fd392d31e");

const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_ISHELL_FOLDER2: Guid = guid("93f2f68c-1d1b-11d3-a30e-00c04f79abd1");
const IID_IQUERY_INFO: Guid = guid("00021500-0000-0000-c000-000000000046");
const IID_ICUSTOMIZE_INFO_TIP: Guid = guid("da22171f-70b4-43db-b38f-296741d1494c");
const IID_IPARENT_AND_ITEM: Guid = guid("b3a4b685-b685-4805-99d9-5dead2873236");

// Related-item base and 9 retail-whitelisted sub-interfaces (`0x180632dc0`).
const IID_IRELATED_ITEM: Guid = guid("a73ce67a-8ab1-44f1-8d43-d2fcbf6b1cd0");
const IID_ITRANSFER_MEDIUM_ITEM: Guid = guid("7d903fca-d6f9-4810-8332-946c0177e247");
const IID_IINTERRUPT_ITEM: Guid = guid("388eed6a-df36-4009-b5ea-609d3309cc5d");
const ALLOWED_RELATED_IIDS: [Guid; 9] = [
    IID_ITRANSFER_MEDIUM_ITEM,                    // ITransferMediumItem
    guid("240a7174-d653-4a1d-a6d3-d4943cfbfe3d"), // IDisplayItem
    guid("77f295d5-2d6f-4e19-b8ae-322f3e721ab5"), // ICurrentItem
    guid("c6fd5997-9f6b-4888-8703-94e80e8cde3f"), // IIdentityName
    guid("3c5a1c94-c951-4cb7-bb6d-3b93f30cce93"), // IViewStateIdentityItem
    guid("9d264146-a94f-4195-9f9f-3bb12ce0c955"), // IPreviewItem
    IID_IINTERRUPT_ITEM,                          // IInterruptItem
    guid("36149969-0a8f-49c8-8b00-4aecb20222fb"), // ISearchTargetItem
    guid("f8bc0f33-bd7c-4872-a6fe-8dab9ed2cf44"), // ILinkTargetItem
];

// Verified VolatilePropertyStore property keys (`0x1806c8fd8`, `0x1806c8eb8`).
const PKEY_STORAGE_PROVIDER_TRANSFER_PROGRESS: (Guid, u32) =
    (guid("e77e90df-6271-4f5b-834f-2dd1f245dda4"), 4);
const PKEY_STORAGE_PROVIDER_UI_STATUS: (Guid, u32) =
    (guid("fceff153-e839-4cf3-a9e7-ea22832094b8"), 103);

const VT_EMPTY: u16 = 0;
const VT_BSTR: u16 = 8;
const VT_UI4: u16 = 19;
const VT_UI8: u16 = 21;
const VT_VECTOR: u16 = 0x1000;

const PDTF_ISINNATE: u32 = 0x1000;
const GPS_DEFAULT: u32 = 0;
const GPS_READWRITE: u32 = 2;
const PKA_SET: i32 = 0;
const QITIPF_SINGLELINE: u32 = 0x10;
const SFGAO_READONLY: u32 = 0x0004_0000;
const STGM_WRITE_MASK: u32 = 0x3; // STGM_WRITE (1) | STGM_READWRITE (2)
const STGM_CREATE_BIT: u32 = 0x1000;

const MAX_PIDL_BYTES: usize = 65536;
const MAX_WIDE_UNITS: usize = 32768;
const MAX_CHANGE_COUNT: u32 = 0x1_0000;
const MAX_STORE_ENTRIES: usize = 4096;
const MAX_SINK_RETRIES: usize = 8;

// ---------------------------------------------------------------------------
// Shared validation, unaligned memory, and property-store helpers
// ---------------------------------------------------------------------------

unsafe fn readable_iface(ptr: *mut c_void, slots: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    let base = ptr.cast::<*const usize>();
    if !shell32::accessible(base, 1, false) {
        return false;
    }
    let vtbl = base.read_unaligned();
    !vtbl.is_null() && shell32::accessible(vtbl, slots, false)
}

unsafe fn read_pkey(ptr: *const u8) -> Option<(Guid, u32)> {
    if ptr.is_null() || !shell32::accessible(ptr, 20, false) {
        return None;
    }
    let fmtid = read_guid_from_bytes(ptr)?;
    let pid = ptr.add(16).cast::<u32>().read_unaligned();
    Some((fmtid, pid))
}

unsafe fn write_pkey(dst: *mut u8, key: (Guid, u32)) {
    write_guid_bytes(dst, &key.0.to_bytes());
    dst.add(16).cast::<u32>().write_unaligned(key.1);
}

unsafe fn zero_pkey(dst: *mut u8) {
    std::ptr::write_bytes(dst, 0, 20);
}

unsafe fn zero_pv(dst: *mut u8) {
    std::ptr::write_bytes(dst, 0, 24);
}

unsafe fn read_pidl_bytes(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() {
        return None;
    }
    let mut total = 0usize;
    loop {
        if total + 2 > MAX_PIDL_BYTES {
            return None;
        }
        let cur = pidl.add(total);
        if !shell32::accessible(cur, 2, false) {
            return None;
        }
        let cb = cur.cast::<u16>().read_unaligned() as usize;
        if cb == 0 {
            total += 2;
            break;
        }
        if cb < 2 || total + cb > MAX_PIDL_BYTES || !shell32::accessible(cur, cb, false) {
            return None;
        }
        total += cb;
    }
    let mut out = vec![0u8; total];
    std::ptr::copy_nonoverlapping(pidl, out.as_mut_ptr(), total);
    Some(out)
}

unsafe fn alloc_cotask_wide(text: &str) -> Result<*mut u16, HRESULT> {
    let wide = strings::to_wide_z(text);
    let bytes = wide.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(bytes) as *mut u16;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
    Ok(mem)
}

fn canonical_store_path(raw: &str) -> String {
    let mut norm = crate::path::normalize(raw);
    while norm.len() > 3 && norm.ends_with('\\') {
        norm.pop();
    }
    norm.to_ascii_lowercase()
}

unsafe fn create_memory_store() -> Result<ComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let iid = IID_IPROPERTY_STORE.to_bytes();
    let hr = propsys::PSCreateMemoryPropertyStore(iid.as_ptr(), &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(raw).ok_or(E_OUTOFMEMORY)
}

unsafe fn copy_property_store(src: &ComPtr, dst: &ComPtr) -> HRESULT {
    let mut count: u32 = 0;
    let hr = com_call_slot(src.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    for i in 0..count {
        let mut key = [0u8; 20];
        let hr = com_call_slot(src.as_ptr(), 4, i as u64, key.as_mut_ptr() as u64, 0);
        if hr < 0 {
            return hr;
        }
        let mut pv = [0u8; 24];
        let hr = com_call_slot(
            src.as_ptr(),
            5,
            key.as_ptr() as u64,
            pv.as_mut_ptr() as u64,
            0,
        );
        if hr < 0 {
            let _ = PropVariantClear(pv.as_mut_ptr());
            return hr;
        }
        let hr_set = com_call_slot(dst.as_ptr(), 6, key.as_ptr() as u64, pv.as_ptr() as u64, 0);
        let _ = PropVariantClear(pv.as_mut_ptr());
        if hr_set < 0 {
            return hr_set;
        }
    }
    S_OK
}

unsafe fn is_innate_property(key: &[u8; 20]) -> bool {
    let mut pd: *mut c_void = null_mut();
    let iid = IID_IPROPERTY_DESCRIPTION.to_bytes();
    let hr = propsys::PSGetPropertyDescription(key.as_ptr(), iid.as_ptr(), &mut pd);
    if hr < 0 || pd.is_null() {
        return false;
    }
    let mut flags: u32 = 0;
    // IPropertyDescription::GetTypeFlags is slot 8 (`0x40`).
    let hr_flags = com_call_slot(
        pd,
        8,
        PDTF_ISINNATE as u64,
        &mut flags as *mut u32 as u64,
        0,
    );
    com_call_release(pd);
    hr_flags >= 0 && (flags & PDTF_ISINNATE) != 0
}

// ---------------------------------------------------------------------------
// #243: SHGetPropertyStoreFromIDList (RVA 0x582020)
// ---------------------------------------------------------------------------

/// `windows.storage.dll` ordinal `#243` (`SHGetPropertyStoreFromIDList`).
///
/// Verified against retail x64 RVA `0x582020`:
/// `HRESULT SHGetPropertyStoreFromIDList(PCIDLIST_ABSOLUTE pidl, GETPROPERTYSTOREFLAGS flags, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn sh_get_property_store_from_id_list(
    pidl: *const u8,
    flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if read_pidl_bytes(pidl).is_none() {
        return E_INVALIDARG;
    }

    let mut raw_item: *mut c_void = null_mut();
    let item2_iid = IID_IShellItem2.to_bytes();
    let hr = shell32::SHCreateItemFromIDList(pidl, item2_iid.as_ptr(), &mut raw_item);
    if hr < 0 {
        return hr;
    }
    let Some(item2) = ComPtr::from_raw(raw_item) else {
        return E_FAIL;
    };

    let iid_bytes = iid.to_bytes();
    let mut local: *mut c_void = null_mut();
    // IShellItem2::GetPropertyStore is slot 8 (`0x40`).
    let hr = com_call_slot(
        item2.as_ptr(),
        8,
        flags as u64,
        iid_bytes.as_ptr() as u64,
        &mut local as *mut *mut c_void as u64,
    );
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

// ---------------------------------------------------------------------------
// #788 / #789 / #791: Related item creators and `CRelatedItem`
// ---------------------------------------------------------------------------

struct RelatedItemInner {
    item: ComPtr,
    related_iid: Guid,
}

type RelatedItemPtr = *mut ComObj<RelatedItemInner>;

static RELATED_ITEM_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn related_qi(
    this: RelatedItemPtr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let inner = ComObj::inner(this);
    if iid == IID_IUnknown || iid == IID_IRELATED_ITEM || iid == inner.related_iid {
        ComObj::add_ref(this);
        ppv.write_unaligned(this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn related_get_item_id_list(
    this: RelatedItemPtr,
    ppidl: *mut *mut u8,
) -> HRESULT {
    if ppidl.is_null() || !shell32::accessible(ppidl, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppidl);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut raw_item: *mut c_void = null_mut();
    let hr = related_get_item(this, &mut raw_item);
    if hr < 0 {
        return hr;
    }
    let Some(item) = ComPtr::from_raw(raw_item) else {
        return E_FAIL;
    };
    let mut pidl: *mut u8 = null_mut();
    let hr = shell32::SHGetIDListFromObject(item.as_ptr(), &mut pidl);
    if hr >= 0 {
        ppidl.write_unaligned(pidl);
    }
    hr
}

unsafe extern "win64" fn related_get_item(this: RelatedItemPtr, ppsi: *mut *mut c_void) -> HRESULT {
    if ppsi.is_null() || !shell32::accessible(ppsi, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppsi);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);

    // Matches retail `0x180243c20`: for ITransferMediumItem and IInterruptItem,
    // first probe `item->BindToHandler(NULL, BHID_SFObject, IID_ITransferMediumItem)`
    // and delegate `GetItem` (slot 4) if available before falling back to QI(IShellItem).
    if inner.related_iid == IID_ITRANSFER_MEDIUM_ITEM || inner.related_iid == IID_IINTERRUPT_ITEM {
        let bhid = BHID_SFObject.to_bytes();
        let med_iid = IID_ITRANSFER_MEDIUM_ITEM.to_bytes();
        let mut medium_raw: *mut c_void = null_mut();
        if let Some(raw_hr) = com_call_slot_raw(
            inner.item.as_ptr(),
            3,
            &[
                0,
                bhid.as_ptr() as u64,
                med_iid.as_ptr() as u64,
                &mut medium_raw as *mut *mut c_void as u64,
            ],
        ) {
            let hr_bind = raw_hr as HRESULT;
            if hr_bind >= 0 {
                if let Some(medium) = ComPtr::from_raw(medium_raw) {
                    if readable_iface(medium.as_ptr(), 5) {
                        let mut delegated: *mut c_void = null_mut();
                        let hr_get = com_call_slot(
                            medium.as_ptr(),
                            4,
                            &mut delegated as *mut *mut c_void as u64,
                            0,
                            0,
                        );
                        if hr_get >= 0 && !delegated.is_null() {
                            ppsi.write_unaligned(delegated);
                            return hr_get;
                        }
                    }
                }
            }
        }
    }

    let mut local: *mut c_void = null_mut();
    let hr = com_call_qi(inner.item.as_ptr(), &IID_IShellItem, &mut local);
    if hr >= 0 {
        ppsi.write_unaligned(local);
    }
    hr
}

fn related_item_vtbl() -> *const usize {
    register_vtable_once(&RELATED_ITEM_VTBL, || {
        [
            related_qi as *const () as usize,
            com_add_ref::<RelatedItemInner> as *const () as usize,
            com_release::<RelatedItemInner> as *const () as usize,
            related_get_item_id_list as *const () as usize,
            related_get_item as *const () as usize,
        ]
    })
}

fn is_allowed_related_iid(iid: &Guid) -> bool {
    ALLOWED_RELATED_IIDS.contains(iid)
}

unsafe fn wrap_related_item(item: ComPtr, iid: Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        related_item_vtbl(),
        RelatedItemInner {
            item,
            related_iid: iid,
        },
    );
    let hr = related_qi(obj, &iid, ppv);
    com_release(obj);
    hr
}

/// `windows.storage.dll` ordinal `#788` (`SHCreateRelatedItemFromIDList`).
///
/// Verified against retail x64 RVA `0x1591a0`:
/// `HRESULT SHCreateRelatedItemFromIDList(PCIDLIST_ABSOLUTE pidl, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn sh_create_related_item_from_id_list(
    pidl: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if !is_allowed_related_iid(&iid) {
        return E_INVALIDARG;
    }
    if read_pidl_bytes(pidl).is_none() {
        return E_INVALIDARG;
    }
    let mut raw_item: *mut c_void = null_mut();
    let item_iid = IID_IShellItem.to_bytes();
    let hr = shell32::SHCreateItemFromIDList(pidl, item_iid.as_ptr(), &mut raw_item);
    if hr < 0 {
        return hr;
    }
    let Some(item) = ComPtr::from_raw(raw_item) else {
        return E_FAIL;
    };
    wrap_related_item(item, iid, ppv)
}

/// `windows.storage.dll` ordinal `#789` (`SHCreateRelatedItemWithParent`).
///
/// Verified against retail x64 RVA `0x55ef0`:
/// `HRESULT SHCreateRelatedItemWithParent(IShellFolder *psf, PCUITEMID_CHILD pidl, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn sh_create_related_item_with_parent(
    psf: *mut c_void,
    pidl: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if !is_allowed_related_iid(&iid) {
        return E_INVALIDARG;
    }
    if psf.is_null() || !readable_iface(psf, 3) || read_pidl_bytes(pidl).is_none() {
        return E_INVALIDARG;
    }
    let mut raw_item: *mut c_void = null_mut();
    let item_iid = IID_IShellItem.to_bytes();
    let hr = shell32::SHCreateItemWithParent(null(), psf, pidl, item_iid.as_ptr(), &mut raw_item);
    if hr < 0 {
        return hr;
    }
    let Some(item) = ComPtr::from_raw(raw_item) else {
        return E_FAIL;
    };
    wrap_related_item(item, iid, ppv)
}

/// `windows.storage.dll` ordinal `#791` (`SHCreateRelatedItem`).
///
/// Verified against retail x64 RVA `0x55fa0`:
/// `HRESULT SHCreateRelatedItem(IShellItem *psi, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn sh_create_related_item(
    psi: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if !is_allowed_related_iid(&iid) {
        return E_INVALIDARG;
    }
    if psi.is_null() || !readable_iface(psi, 8) {
        return E_INVALIDARG;
    }
    let Some(item) = ComPtr::retain(psi) else {
        return E_INVALIDARG;
    };
    wrap_related_item(item, iid, ppv)
}

// ---------------------------------------------------------------------------
// #781: SHApplyPropertiesToItem (RVA 0x24f780 -> 0x250230)
// ---------------------------------------------------------------------------

unsafe fn notify_file_failure(sink: *mut c_void, psi: *mut c_void, hr_error: HRESULT) -> HRESULT {
    let mut effective_hr = hr_error;
    // Matches retail `0x180250834`: map STG_E_ACCESSDENIED on read-only item to
    // COPYENGINE_E_ACCESS_DENIED_SRC when reporting to ITransferAdviseSink.
    if effective_hr == STG_E_ACCESSDENIED && readable_iface(psi, 7) {
        let mut attrs: u32 = 0;
        let hr_attr = com_call_slot(
            psi,
            6,
            SFGAO_READONLY as u64,
            &mut attrs as *mut u32 as u64,
            0,
        );
        if hr_attr >= 0 && (attrs & SFGAO_READONLY) != 0 {
            effective_hr = COPYENGINE_E_ACCESS_DENIED_SRC;
        }
    }
    // ITransferAdviseSink::FileFailure is slot 7 (`0x38`).
    com_call_slot_raw(sink, 7, &[psi as u64, 0, effective_hr as u32 as u64, 0, 0])
        .map(|v| v as HRESULT)
        .unwrap_or(effective_hr)
}

unsafe fn notify_property_failure(
    sink: *mut c_void,
    psi: *mut c_void,
    key: &[u8; 20],
    hr_error: HRESULT,
) -> HRESULT {
    // ITransferAdviseSink::PropertyFailure is slot 9 (`0x48`).
    com_call_slot_raw(
        sink,
        9,
        &[psi as u64, key.as_ptr() as u64, hr_error as u32 as u64],
    )
    .map(|v| v as HRESULT)
    .unwrap_or(hr_error)
}

/// `windows.storage.dll` ordinal `#781` (`SHApplyPropertiesToItem`).
///
/// Verified against retail x64 RVA `0x24f780` -> `0x250230`:
/// `HRESULT SHApplyPropertiesToItem(IShellItem *psi, IPropertyChangeArray *ppca, ITransferAdviseSink *ptas, IPropertyChangeArray **ppcaUndo)`.
pub(super) unsafe extern "win64" fn sh_apply_properties_to_item(
    psi: *mut c_void,
    ppca: *mut c_void,
    p_sink: *mut c_void,
    ppca_undo: *mut *mut c_void,
) -> HRESULT {
    if !ppca_undo.is_null() {
        if !shell32::accessible(ppca_undo, 1, true) {
            return E_POINTER;
        }
        write_null_out(ppca_undo);
    }
    if psi.is_null() || !readable_iface(psi, 3) || ppca.is_null() || !readable_iface(ppca, 6) {
        return E_INVALIDARG;
    }
    if !p_sink.is_null() && !readable_iface(p_sink, 10) {
        return E_INVALIDARG;
    }

    let undo_arr: Option<ComPtr> = if !ppca_undo.is_null() {
        let mut raw_undo: *mut c_void = null_mut();
        let arr_iid = IID_IPROPERTY_CHANGE_ARRAY.to_bytes();
        let hr = propsys::PSCreatePropertyChangeArray(
            null(),
            null(),
            null(),
            0,
            arr_iid.as_ptr(),
            &mut raw_undo,
        );
        if hr < 0 {
            return hr;
        }
        Some(match ComPtr::from_raw(raw_undo) {
            Some(p) => p,
            None => return E_OUTOFMEMORY,
        })
    } else {
        None
    };

    // IPropertyChangeArray::GetCount is slot 3 (`0x18`).
    let mut count: u32 = 0;
    let hr = com_call_slot(ppca, 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if count == 0 {
        if let Some(arr) = undo_arr {
            ppca_undo.write_unaligned(arr.into_raw());
        }
        return S_OK;
    }
    if count > MAX_CHANGE_COUNT {
        return E_OUTOFMEMORY;
    }

    // Collect (change, key) pairs up front to supply the packed key array to
    // IShellItem2::GetPropertyStoreForKeys (matching `0x1802507a0`).
    let mut changes: Vec<(ComPtr, [u8; 20])> = Vec::new();
    let mut packed_keys: Vec<u8> = Vec::new();
    if changes.try_reserve_exact(count as usize).is_err()
        || packed_keys
            .try_reserve_exact((count as usize) * 20)
            .is_err()
    {
        return E_OUTOFMEMORY;
    }
    let change_iid = IID_IPROPERTY_CHANGE.to_bytes();
    for i in 0..count {
        let mut raw_change: *mut c_void = null_mut();
        // IPropertyChangeArray::GetAt is slot 4 (`0x20`).
        let hr = com_call_slot(
            ppca,
            4,
            i as u64,
            change_iid.as_ptr() as u64,
            &mut raw_change as *mut *mut c_void as u64,
        );
        if hr < 0 {
            return hr;
        }
        let Some(change) = ComPtr::from_raw(raw_change) else {
            return E_FAIL;
        };
        if !readable_iface(change.as_ptr(), 6) {
            return E_INVALIDARG;
        }
        let mut key = [0u8; 20];
        // IObjectWithPropertyKey::GetPropertyKey is slot 4 (`0x20`).
        let hr = com_call_slot(change.as_ptr(), 4, key.as_mut_ptr() as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
        packed_keys.extend_from_slice(&key);
        changes.push((change, key));
    }

    // Obtain writable IPropertyStore via IShellItem2::GetPropertyStoreForKeys (slot 10 = 0x50).
    let mut raw_item2: *mut c_void = null_mut();
    let hr = com_call_qi(psi, &IID_IShellItem2, &mut raw_item2);
    if hr < 0 {
        return hr;
    }
    let Some(item2) = ComPtr::from_raw(raw_item2) else {
        return E_NOINTERFACE;
    };
    if !readable_iface(item2.as_ptr(), 11) {
        return E_NOINTERFACE;
    }

    let store_iid = IID_IPROPERTY_STORE.to_bytes();
    let store: ComPtr = {
        let mut retries = 0usize;
        loop {
            let mut raw_store: *mut c_void = null_mut();
            let hr_open = com_call_slot_raw(
                item2.as_ptr(),
                10,
                &[
                    packed_keys.as_ptr() as u64,
                    count as u64,
                    GPS_READWRITE as u64,
                    store_iid.as_ptr() as u64,
                    &mut raw_store as *mut *mut c_void as u64,
                ],
            )
            .map(|v| v as HRESULT)
            .unwrap_or(E_FAIL);
            if hr_open >= 0 {
                let Some(s) = ComPtr::from_raw(raw_store) else {
                    return E_FAIL;
                };
                if !readable_iface(s.as_ptr(), 8) {
                    return E_FAIL;
                }
                break s;
            }
            if !p_sink.is_null() {
                let sink_hr = notify_file_failure(p_sink, psi, hr_open);
                if sink_hr == COPYENGINE_S_RETRY && retries < MAX_SINK_RETRIES {
                    retries += 1;
                    continue;
                }
                return sink_hr;
            }
            return hr_open;
        }
    };

    // Apply each IPropertyChange to the writable store and optionally record undo entry.
    let mut undo_index: u32 = 0;
    for (change, key) in &changes {
        let mut retries = 0usize;
        loop {
            let mut pv_old = [0u8; 24];
            let mut pv_new = [0u8; 24];

            // IPropertyStore::GetValue is slot 5 (`0x28`).
            let mut hr_step = com_call_slot(
                store.as_ptr(),
                5,
                key.as_ptr() as u64,
                pv_old.as_mut_ptr() as u64,
                0,
            );
            if hr_step >= 0 {
                // IPropertyChange::ApplyToPropVariant is slot 5 (`0x28`).
                hr_step = com_call_slot(
                    change.as_ptr(),
                    5,
                    pv_old.as_ptr() as u64,
                    pv_new.as_mut_ptr() as u64,
                    0,
                );
            }
            if hr_step >= 0 {
                // IPropertyStore::SetValue is slot 6 (`0x30`).
                hr_step = com_call_slot(
                    store.as_ptr(),
                    6,
                    key.as_ptr() as u64,
                    pv_new.as_ptr() as u64,
                    0,
                );
            }

            if hr_step >= 0 {
                if let Some(ref arr) = undo_arr {
                    let mut raw_undo_change: *mut c_void = null_mut();
                    let hr_mk = propsys::PSCreateSimplePropertyChange(
                        PKA_SET,
                        key.as_ptr(),
                        pv_old.as_ptr(),
                        change_iid.as_ptr(),
                        &mut raw_undo_change,
                    );
                    let _ = PropVariantClear(pv_old.as_mut_ptr());
                    let _ = PropVariantClear(pv_new.as_mut_ptr());
                    if hr_mk < 0 {
                        return hr_mk;
                    }
                    let Some(undo_change) = ComPtr::from_raw(raw_undo_change) else {
                        return E_OUTOFMEMORY;
                    };
                    // IPropertyChangeArray::InsertAt is slot 5 (`0x28`).
                    let hr_ins = com_call_slot(
                        arr.as_ptr(),
                        5,
                        undo_index as u64,
                        undo_change.as_ptr() as u64,
                        0,
                    );
                    if hr_ins < 0 {
                        return hr_ins;
                    }
                    undo_index += 1;
                } else {
                    let _ = PropVariantClear(pv_old.as_mut_ptr());
                    let _ = PropVariantClear(pv_new.as_mut_ptr());
                }
                break;
            }

            let _ = PropVariantClear(pv_old.as_mut_ptr());
            let _ = PropVariantClear(pv_new.as_mut_ptr());

            if !p_sink.is_null() {
                let sink_hr = notify_property_failure(p_sink, psi, key, hr_step);
                if sink_hr == COPYENGINE_S_RETRY && retries < MAX_SINK_RETRIES {
                    retries += 1;
                    continue;
                }
                if sink_hr == COPYENGINE_S_USER_IGNORED || sink_hr == S_OK {
                    break;
                }
                return sink_hr;
            }
            return hr_step;
        }
    }

    // IPropertyStore::Commit is slot 7 (`0x38`).
    let mut hr_commit = com_call_slot(store.as_ptr(), 7, 0, 0, 0);
    if hr_commit < 0 && !p_sink.is_null() {
        hr_commit = notify_file_failure(p_sink, psi, hr_commit);
    }
    if hr_commit >= 0 {
        if let Some(arr) = undo_arr {
            ppca_undo.write_unaligned(arr.into_raw());
        }
    }
    hr_commit
}

// ---------------------------------------------------------------------------
// #264: CreateInfoTipFromItem2 (RVA 0x1e5c60) and `CInfoTip`
// ---------------------------------------------------------------------------

struct InfoTipState {
    prop_list: String,
    prefix: String,
    extra_props: String,
    parent: Option<ComPtr>,
    child_pidl: Option<Vec<u8>>,
}

#[repr(C)]
struct InfoTipObj {
    vtbl_query_info: *const usize,
    vtbl_customize: *const usize,
    vtbl_parent_item: *const usize,
    refs: AtomicU32,
    state: Mutex<InfoTipState>,
}

static INFOTIP_QUERY_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static INFOTIP_CUSTOMIZE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static INFOTIP_PARENT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe fn infotip_from_customize(p: *mut c_void) -> *mut InfoTipObj {
    (p as *mut u8).sub(std::mem::offset_of!(InfoTipObj, vtbl_customize)) as *mut InfoTipObj
}

unsafe fn infotip_from_parent(p: *mut c_void) -> *mut InfoTipObj {
    (p as *mut u8).sub(std::mem::offset_of!(InfoTipObj, vtbl_parent_item)) as *mut InfoTipObj
}

unsafe fn infotip_qi_base(
    this: *mut InfoTipObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let out_ptr = if iid == IID_IUnknown || iid == IID_IQUERY_INFO {
        this as *mut c_void
    } else if iid == IID_ICUSTOMIZE_INFO_TIP {
        std::ptr::addr_of_mut!((*this).vtbl_customize) as *mut c_void
    } else if iid == IID_IPARENT_AND_ITEM {
        std::ptr::addr_of_mut!((*this).vtbl_parent_item) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*this).refs.fetch_add(1, Ordering::AcqRel);
    ppv.write_unaligned(out_ptr);
    S_OK
}

unsafe fn infotip_add_ref_base(this: *mut InfoTipObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn infotip_release_base(this: *mut InfoTipObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn infotip_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    infotip_qi_base(p as *mut InfoTipObj, r, o)
}
unsafe extern "win64" fn infotip_add_ref(p: *mut c_void) -> u32 {
    infotip_add_ref_base(p as *mut InfoTipObj)
}
unsafe extern "win64" fn infotip_release(p: *mut c_void) -> u32 {
    infotip_release_base(p as *mut InfoTipObj)
}

unsafe extern "win64" fn infotip_customize_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    infotip_qi_base(infotip_from_customize(p), r, o)
}
unsafe extern "win64" fn infotip_customize_add_ref(p: *mut c_void) -> u32 {
    infotip_add_ref_base(infotip_from_customize(p))
}
unsafe extern "win64" fn infotip_customize_release(p: *mut c_void) -> u32 {
    infotip_release_base(infotip_from_customize(p))
}

unsafe extern "win64" fn infotip_parent_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    infotip_qi_base(infotip_from_parent(p), r, o)
}
unsafe extern "win64" fn infotip_parent_add_ref(p: *mut c_void) -> u32 {
    infotip_add_ref_base(infotip_from_parent(p))
}
unsafe extern "win64" fn infotip_parent_release(p: *mut c_void) -> u32 {
    infotip_release_base(infotip_from_parent(p))
}

fn is_prop_list_string(s: &str) -> bool {
    s.len() >= 5 && s.as_bytes()[..5].eq_ignore_ascii_case(b"prop:")
}

unsafe fn format_prop_list_entries(
    prop_list: &str,
    parent: &ComPtr,
    child_pidl: &[u8],
    out_parts: &mut Vec<String>,
) -> HRESULT {
    let wide = strings::to_wide_z(prop_list);
    let list_iid = IID_IPROPERTY_DESCRIPTION_LIST.to_bytes();
    let mut raw_list: *mut c_void = null_mut();
    let hr = propsys::PSGetPropertyDescriptionListFromString(
        wide.as_ptr(),
        list_iid.as_ptr(),
        &mut raw_list,
    );
    if hr < 0 {
        return hr;
    }
    let Some(desc_list) = ComPtr::from_raw(raw_list) else {
        return E_FAIL;
    };

    // Prefer IShellItem2::GetPropertyStore(GPS_DEFAULT) when SHCreateItemWithParent
    // succeeds, and also retain IShellFolder2 (if exposed) for custom guest folders.
    let store: Option<ComPtr> = {
        let mut raw_item2: *mut c_void = null_mut();
        let item2_iid = IID_IShellItem2.to_bytes();
        let hr_item = shell32::SHCreateItemWithParent(
            null(),
            parent.as_ptr(),
            child_pidl.as_ptr(),
            item2_iid.as_ptr(),
            &mut raw_item2,
        );
        if hr_item >= 0 {
            if let Some(item2) = ComPtr::from_raw(raw_item2) {
                let mut raw_store: *mut c_void = null_mut();
                let store_iid = IID_IPROPERTY_STORE.to_bytes();
                let hr_st = com_call_slot(
                    item2.as_ptr(),
                    8,
                    GPS_DEFAULT as u64,
                    store_iid.as_ptr() as u64,
                    &mut raw_store as *mut *mut c_void as u64,
                );
                if hr_st >= 0 {
                    ComPtr::from_raw(raw_store)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    };

    let folder2: Option<ComPtr> = parent.query_interface(&IID_ISHELL_FOLDER2).ok();

    let mut count: u32 = 0;
    // IPropertyDescriptionList::GetCount is slot 3.
    let hr = com_call_slot(desc_list.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }

    let pd_iid = IID_IPROPERTY_DESCRIPTION.to_bytes();
    for i in 0..count {
        let mut raw_pd: *mut c_void = null_mut();
        // IPropertyDescriptionList::GetAt is slot 4.
        let hr_at = com_call_slot(
            desc_list.as_ptr(),
            4,
            i as u64,
            pd_iid.as_ptr() as u64,
            &mut raw_pd as *mut *mut c_void as u64,
        );
        if hr_at < 0 {
            continue;
        }
        let Some(pd) = ComPtr::from_raw(raw_pd) else {
            continue;
        };

        let mut key = [0u8; 20];
        // IPropertyDescription::GetPropertyKey is slot 3.
        if com_call_slot(pd.as_ptr(), 3, key.as_mut_ptr() as u64, 0, 0) < 0 {
            continue;
        }

        let mut pv = [0u8; 24];
        if let Some(ref st) = store {
            let _ = com_call_slot(
                st.as_ptr(),
                5,
                key.as_ptr() as u64,
                pv.as_mut_ptr() as u64,
                0,
            );
        }
        if pv.as_ptr().cast::<u16>().read_unaligned() == VT_EMPTY {
            if let Some(ref sf2) = folder2 {
                if readable_iface(sf2.as_ptr(), 18) {
                    let mut var = [0u8; 24];
                    // IShellFolder2::GetDetailsEx is slot 17 (`0x88`).
                    let hr_det = com_call_slot_raw(
                        sf2.as_ptr(),
                        17,
                        &[
                            child_pidl.as_ptr() as u64,
                            key.as_ptr() as u64,
                            var.as_mut_ptr() as u64,
                        ],
                    )
                    .map(|v| v as HRESULT)
                    .unwrap_or(E_FAIL);
                    if hr_det >= 0 && var.as_ptr().cast::<u16>().read_unaligned() != VT_EMPTY {
                        let _ = propsys::VariantToPropVariant(var.as_ptr(), pv.as_mut_ptr());
                    }
                    let _ = VariantClear(var.as_mut_ptr());
                }
            }
        }

        if pv.as_ptr().cast::<u16>().read_unaligned() == VT_EMPTY {
            let _ = PropVariantClear(pv.as_mut_ptr());
            continue;
        }

        let mut val_ptr: *mut u16 = null_mut();
        let hr_fmt = propsys::PSFormatForDisplayAlloc(key.as_ptr(), pv.as_ptr(), 0, &mut val_ptr);
        if hr_fmt < 0 || val_ptr.is_null() {
            let _ = propsys::PropVariantToStringAlloc(pv.as_ptr(), &mut val_ptr);
        }
        let _ = PropVariantClear(pv.as_mut_ptr());

        if val_ptr.is_null() {
            continue;
        }
        let val_str = strings::from_wide(val_ptr);
        CoTaskMemFree(val_ptr.cast());
        if val_str.is_empty() {
            continue;
        }

        let mut label_ptr: *mut u16 = null_mut();
        // IPropertyDescription::GetDisplayName is slot 6.
        let hr_lbl = com_call_slot(pd.as_ptr(), 6, &mut label_ptr as *mut *mut u16 as u64, 0, 0);
        let label = if hr_lbl >= 0 && !label_ptr.is_null() {
            let s = strings::from_wide(label_ptr);
            CoTaskMemFree(label_ptr.cast());
            s
        } else {
            String::new()
        };

        if !label.is_empty() {
            out_parts.push(format!("{label}: {val_str}"));
        } else {
            out_parts.push(val_str);
        }
    }
    S_OK
}

unsafe extern "win64" fn infotip_get_info_tip(
    p: *mut c_void,
    dw_flags: u32,
    ppwsz_tip: *mut *mut u16,
) -> HRESULT {
    if ppwsz_tip.is_null() || !shell32::accessible(ppwsz_tip, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppwsz_tip);
    if p.is_null() {
        return E_INVALIDARG;
    }
    let this = p as *mut InfoTipObj;
    let (prop_list, prefix, extra_props, parent, child_pidl) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            g.prop_list.clone(),
            g.prefix.clone(),
            g.extra_props.clone(),
            g.parent.clone(),
            g.child_pidl.clone(),
        )
    };

    let sep = if (dw_flags & QITIPF_SINGLELINE) != 0 {
        " "
    } else {
        "\n"
    };
    let mut parts: Vec<String> = Vec::new();
    if !prefix.is_empty() {
        parts.push(prefix);
    }

    if is_prop_list_string(&prop_list) {
        let (Some(parent), Some(child_pidl)) = (parent, child_pidl) else {
            return E_FAIL;
        };
        let combined = if !extra_props.is_empty() {
            let tail = if is_prop_list_string(&extra_props) {
                &extra_props[5..]
            } else {
                &extra_props[..]
            };
            if tail.is_empty() {
                prop_list
            } else {
                format!("{prop_list};{tail}")
            }
        } else {
            prop_list
        };
        let hr = format_prop_list_entries(&combined, &parent, &child_pidl, &mut parts);
        if hr < 0 {
            return hr;
        }
    } else {
        let resolved = if prop_list.starts_with('@') {
            let src_w = strings::to_wide_z(&prop_list);
            let mut buf = vec![0u16; 1024];
            let hr = SHLoadIndirectString(
                src_w.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                null_mut(),
            );
            if hr < 0 {
                return hr;
            }
            strings::from_wide(buf.as_ptr())
        } else {
            prop_list
        };
        if !resolved.is_empty() {
            parts.push(resolved);
        }
        if !extra_props.is_empty() && is_prop_list_string(&extra_props) {
            if let (Some(parent), Some(child_pidl)) = (parent, child_pidl) {
                let hr = format_prop_list_entries(&extra_props, &parent, &child_pidl, &mut parts);
                if hr < 0 {
                    return hr;
                }
            }
        }
    }

    let final_text = parts.join(sep);
    if final_text.is_empty() {
        // Matches retail `0x1802b50df..0x1802b519c`: empty assembled tip fails with E_FAIL.
        return E_FAIL;
    }
    match alloc_cotask_wide(&final_text) {
        Ok(mem) => {
            ppwsz_tip.write_unaligned(mem);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn infotip_get_info_flags(p: *mut c_void, pdw_flags: *mut u32) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if pdw_flags.is_null() || !shell32::accessible(pdw_flags, 1, true) {
        return E_POINTER;
    }
    pdw_flags.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn infotip_set_prefix_text(p: *mut c_void, psz_prefix: LPCWSTR) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let text = if psz_prefix.is_null() {
        String::new()
    } else {
        match crate::kernel32::memory::read_terminated_text(
            psz_prefix as usize,
            true,
            MAX_WIDE_UNITS,
        ) {
            Ok(s) => s,
            Err(_) => return E_INVALIDARG,
        }
    };
    let this = infotip_from_customize(p);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prefix = text;
    S_OK
}

unsafe extern "win64" fn infotip_set_extra_properties(
    p: *mut c_void,
    psz_extra: LPCWSTR,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let text = if psz_extra.is_null() {
        String::new()
    } else {
        match crate::kernel32::memory::read_terminated_text(
            psz_extra as usize,
            true,
            MAX_WIDE_UNITS,
        ) {
            Ok(s) => s,
            Err(_) => return E_INVALIDARG,
        }
    };
    let this = infotip_from_customize(p);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extra_props = text;
    S_OK
}

unsafe extern "win64" fn infotip_set_parent_and_item(
    p: *mut c_void,
    _pidl_parent: *const u8,
    psf: *mut c_void,
    pidl_child: *const u8,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let new_parent = if !psf.is_null() {
        if !readable_iface(psf, 3) {
            return E_INVALIDARG;
        }
        let mut raw_sf: *mut c_void = null_mut();
        let hr = com_call_qi(psf, &IID_ISHELL_FOLDER, &mut raw_sf);
        if hr >= 0 {
            ComPtr::from_raw(raw_sf)
        } else {
            None
        }
    } else {
        None
    };

    let new_child = if !pidl_child.is_null() {
        let Some(bytes) = read_pidl_bytes(pidl_child) else {
            return E_INVALIDARG;
        };
        Some(bytes)
    } else {
        None
    };

    let this = infotip_from_parent(p);
    let (old_parent, both_present) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let old = if !psf.is_null() {
            std::mem::replace(&mut g.parent, new_parent)
        } else {
            None
        };
        if new_child.is_some() {
            g.child_pidl = new_child;
        }
        (old, g.parent.is_some() && g.child_pidl.is_some())
    };
    drop(old_parent);
    if both_present {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn infotip_get_parent_and_item(
    p: *mut c_void,
    ppidl_parent: *mut *mut u8,
    ppsf: *mut *mut c_void,
    ppidl_child: *mut *mut u8,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if !ppidl_parent.is_null() {
        if !shell32::accessible(ppidl_parent, 1, true) {
            return E_POINTER;
        }
        write_null_out(ppidl_parent);
    }
    if !ppsf.is_null() {
        if !shell32::accessible(ppsf, 1, true) {
            return E_POINTER;
        }
        write_null_out(ppsf);
    }
    if !ppidl_child.is_null() {
        if !shell32::accessible(ppidl_child, 1, true) {
            return E_POINTER;
        }
        write_null_out(ppidl_child);
    }
    let this = infotip_from_parent(p);
    let (parent, child_pidl) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.parent.clone(), g.child_pidl.clone())
    };

    let mut out_parent_pidl: *mut u8 = null_mut();
    let mut out_sf: *mut c_void = null_mut();
    let mut out_child_pidl: *mut u8 = null_mut();

    let mut hr = S_OK;
    if !ppidl_parent.is_null() {
        if let Some(ref sf) = parent {
            hr = shell32::SHGetIDListFromObject(sf.as_ptr(), &mut out_parent_pidl);
        } else {
            hr = E_FAIL;
        }
    }
    if hr >= 0 && !ppsf.is_null() {
        if let Some(ref sf) = parent {
            hr = com_call_qi(sf.as_ptr(), &IID_ISHELL_FOLDER, &mut out_sf);
        } else {
            hr = E_FAIL;
        }
    }
    if hr >= 0 && !ppidl_child.is_null() {
        if let Some(ref bytes) = child_pidl {
            let cloned = shell32::ILClone(bytes.as_ptr());
            if cloned.is_null() {
                hr = E_OUTOFMEMORY;
            } else {
                out_child_pidl = cloned;
            }
        } else {
            hr = E_FAIL;
        }
    }

    if hr < 0 {
        if !out_parent_pidl.is_null() {
            shell32::ILFree(out_parent_pidl);
        }
        if !out_sf.is_null() {
            com_call_release(out_sf);
        }
        if !out_child_pidl.is_null() {
            shell32::ILFree(out_child_pidl);
        }
        return hr;
    }

    if !ppidl_parent.is_null() {
        ppidl_parent.write_unaligned(out_parent_pidl);
    }
    if !ppsf.is_null() {
        ppsf.write_unaligned(out_sf);
    }
    if !ppidl_child.is_null() {
        ppidl_child.write_unaligned(out_child_pidl);
    }
    S_OK
}

fn infotip_vtbls() -> (*const usize, *const usize, *const usize) {
    let q = register_vtable_once(&INFOTIP_QUERY_VTBL, || {
        [
            infotip_qi as *const () as usize,
            infotip_add_ref as *const () as usize,
            infotip_release as *const () as usize,
            infotip_get_info_tip as *const () as usize,
            infotip_get_info_flags as *const () as usize,
        ]
    });
    let c = register_vtable_once(&INFOTIP_CUSTOMIZE_VTBL, || {
        [
            infotip_customize_qi as *const () as usize,
            infotip_customize_add_ref as *const () as usize,
            infotip_customize_release as *const () as usize,
            infotip_set_prefix_text as *const () as usize,
            infotip_set_extra_properties as *const () as usize,
        ]
    });
    let p = register_vtable_once(&INFOTIP_PARENT_VTBL, || {
        [
            infotip_parent_qi as *const () as usize,
            infotip_parent_add_ref as *const () as usize,
            infotip_parent_release as *const () as usize,
            infotip_set_parent_and_item as *const () as usize,
            infotip_get_parent_and_item as *const () as usize,
        ]
    });
    (q, c, p)
}

/// `windows.storage.dll` ordinal `#264` (`CreateInfoTipFromItem2`).
///
/// Verified against retail x64 RVA `0x1e5c60`:
/// `HRESULT CreateInfoTipFromItem2(IShellFolder *psf, PCUITEMID_CHILD pidl, const PROPERTYKEY *pkey, PCWSTR pszPropList, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn create_info_tip_from_item2(
    psf: *mut c_void,
    pidl: *const u8,
    pkey: *const u8,
    psz_prop_list: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };

    let prop_list_text = if !psz_prop_list.is_null() {
        if (psz_prop_list as usize) < 0x1_0000 {
            // Integer shell32 resource IDs require host resource images not present in guest.
            return E_NOTIMPL;
        }
        let Ok(s) = crate::kernel32::memory::read_terminated_text(
            psz_prop_list as usize,
            true,
            MAX_WIDE_UNITS,
        ) else {
            return E_INVALIDARG;
        };
        if s.is_empty() {
            return E_INVALIDARG;
        }
        s
    } else {
        // Matches retail `0x1801e5d24`: when `pszPropList == NULL`, query `IShellFolder2::GetDetailsEx`
        // (slot 17 = `0x88`) for `pkey` and require a non-empty `VT_BSTR`.
        if psf.is_null()
            || !readable_iface(psf, 18)
            || pkey.is_null()
            || !shell32::accessible(pkey, 20, false)
        {
            return E_INVALIDARG;
        }
        if !pidl.is_null() && read_pidl_bytes(pidl).is_none() {
            return E_INVALIDARG;
        }
        let mut var = [0u8; 24];
        let hr_det = com_call_slot_raw(
            psf,
            17,
            &[pidl as u64, pkey as u64, var.as_mut_ptr() as u64],
        )
        .map(|v| v as HRESULT)
        .unwrap_or(E_FAIL);
        if hr_det < 0 {
            let _ = VariantClear(var.as_mut_ptr());
            return E_INVALIDARG;
        }
        let vt = var.as_ptr().cast::<u16>().read_unaligned();
        let bstr = var.as_ptr().add(8).cast::<*const u16>().read_unaligned();
        let extracted = if vt == VT_BSTR && !bstr.is_null() {
            crate::kernel32::memory::read_terminated_text(bstr as usize, true, MAX_WIDE_UNITS).ok()
        } else {
            None
        };
        let _ = VariantClear(var.as_mut_ptr());
        match extracted {
            Some(s) if !s.is_empty() => s,
            _ => return E_INVALIDARG,
        }
    };

    let parent = if !psf.is_null() {
        if !readable_iface(psf, 3) {
            return E_INVALIDARG;
        }
        ComPtr::retain(psf)
    } else {
        None
    };
    let child_pidl = if !pidl.is_null() {
        let Some(bytes) = read_pidl_bytes(pidl) else {
            return E_INVALIDARG;
        };
        Some(bytes)
    } else {
        None
    };

    let (vt_q, vt_c, vt_p) = infotip_vtbls();
    let obj = Box::into_raw(Box::new(InfoTipObj {
        vtbl_query_info: vt_q,
        vtbl_customize: vt_c,
        vtbl_parent_item: vt_p,
        refs: AtomicU32::new(1),
        state: Mutex::new(InfoTipState {
            prop_list: prop_list_text,
            prefix: String::new(),
            extra_props: String::new(),
            parent,
            child_pidl,
        }),
    }));
    let hr = infotip_qi_base(obj, &iid, ppv);
    infotip_release_base(obj);
    hr
}

// ---------------------------------------------------------------------------
// Shared `INamedPropertyStore` E_NOTIMPL tear-off methods (`0x1806255a0`)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn named_get_named_value(
    _p: *mut c_void,
    _name: LPCWSTR,
    pv: *mut u8,
) -> HRESULT {
    if !pv.is_null() && shell32::accessible(pv, 24, true) {
        zero_pv(pv);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn named_set_named_value(
    _p: *mut c_void,
    _name: LPCWSTR,
    _pv: *const u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn named_get_name_count(_p: *mut c_void, count: *mut u32) -> HRESULT {
    if !count.is_null() && shell32::accessible(count, 1, true) {
        count.write_unaligned(0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn named_get_name_at(
    _p: *mut c_void,
    _idx: u32,
    bstr: *mut *mut u16,
) -> HRESULT {
    if !bstr.is_null() && shell32::accessible(bstr, 1, true) {
        write_null_out(bstr);
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// CreateVolatilePropertyStore (Win11 #163, RVA 0x90e40)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct VolatileCommitted {
    progress: Option<(u32, u32)>,
    ui_status: Option<u32>,
}

fn volatile_registry() -> &'static Mutex<HashMap<String, VolatileCommitted>> {
    static MAP: OnceLock<Mutex<HashMap<String, VolatileCommitted>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

struct VolatileState {
    canonical_path: Option<String>,
    grf_mode: u32,
    staged_progress: (u32, u32),
    progress_dirty: bool,
    staged_status: u32,
    status_dirty: bool,
}

#[repr(C)]
struct VolatileStoreObj {
    vtbl_store: *const usize,
    vtbl_named: *const usize,
    vtbl_init_file: *const usize,
    vtbl_agile: *const usize,
    refs: AtomicU32,
    state: Mutex<VolatileState>,
}

static VOLATILE_STORE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static VOLATILE_NAMED_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static VOLATILE_INIT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static VOLATILE_AGILE_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

unsafe fn volatile_from_named(p: *mut c_void) -> *mut VolatileStoreObj {
    (p as *mut u8).sub(std::mem::offset_of!(VolatileStoreObj, vtbl_named)) as *mut VolatileStoreObj
}
unsafe fn volatile_from_init(p: *mut c_void) -> *mut VolatileStoreObj {
    (p as *mut u8).sub(std::mem::offset_of!(VolatileStoreObj, vtbl_init_file))
        as *mut VolatileStoreObj
}
unsafe fn volatile_from_agile(p: *mut c_void) -> *mut VolatileStoreObj {
    (p as *mut u8).sub(std::mem::offset_of!(VolatileStoreObj, vtbl_agile)) as *mut VolatileStoreObj
}

unsafe fn volatile_qi_base(
    this: *mut VolatileStoreObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let out_ptr = if iid == IID_IUnknown || iid == IID_IPROPERTY_STORE {
        this as *mut c_void
    } else if iid == IID_INAMED_PROPERTY_STORE {
        std::ptr::addr_of_mut!((*this).vtbl_named) as *mut c_void
    } else if iid == IID_IINITIALIZE_WITH_FILE {
        std::ptr::addr_of_mut!((*this).vtbl_init_file) as *mut c_void
    } else if iid == IID_IAgileObject {
        std::ptr::addr_of_mut!((*this).vtbl_agile) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*this).refs.fetch_add(1, Ordering::AcqRel);
    ppv.write_unaligned(out_ptr);
    S_OK
}

unsafe fn volatile_add_ref_base(this: *mut VolatileStoreObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn volatile_release_base(this: *mut VolatileStoreObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn volatile_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    volatile_qi_base(p as *mut VolatileStoreObj, r, o)
}
unsafe extern "win64" fn volatile_add_ref(p: *mut c_void) -> u32 {
    volatile_add_ref_base(p as *mut VolatileStoreObj)
}
unsafe extern "win64" fn volatile_release(p: *mut c_void) -> u32 {
    volatile_release_base(p as *mut VolatileStoreObj)
}
unsafe extern "win64" fn volatile_named_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    volatile_qi_base(volatile_from_named(p), r, o)
}
unsafe extern "win64" fn volatile_named_add_ref(p: *mut c_void) -> u32 {
    volatile_add_ref_base(volatile_from_named(p))
}
unsafe extern "win64" fn volatile_named_release(p: *mut c_void) -> u32 {
    volatile_release_base(volatile_from_named(p))
}
unsafe extern "win64" fn volatile_init_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    volatile_qi_base(volatile_from_init(p), r, o)
}
unsafe extern "win64" fn volatile_init_add_ref(p: *mut c_void) -> u32 {
    volatile_add_ref_base(volatile_from_init(p))
}
unsafe extern "win64" fn volatile_init_release(p: *mut c_void) -> u32 {
    volatile_release_base(volatile_from_init(p))
}
unsafe extern "win64" fn volatile_agile_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    volatile_qi_base(volatile_from_agile(p), r, o)
}
unsafe extern "win64" fn volatile_agile_add_ref(p: *mut c_void) -> u32 {
    volatile_add_ref_base(volatile_from_agile(p))
}
unsafe extern "win64" fn volatile_agile_release(p: *mut c_void) -> u32 {
    volatile_release_base(volatile_from_agile(p))
}

unsafe extern "win64" fn volatile_get_count(p: *mut c_void, count: *mut u32) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if count.is_null() || !shell32::accessible(count, 1, true) {
        return E_POINTER;
    }
    // Matches retail `0x180335f10`: VolatilePropertyStore enumerates 0 properties.
    count.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn volatile_get_at(p: *mut c_void, _idx: u32, pkey: *mut u8) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if pkey.is_null() || !shell32::accessible(pkey, 20, true) {
        return E_POINTER;
    }
    // Matches retail `0x180510f60`: zeroes PKEY_Null and returns E_UNEXPECTED.
    zero_pkey(pkey);
    E_UNEXPECTED
}

unsafe extern "win64" fn volatile_get_value(
    p: *mut c_void,
    pkey: *const u8,
    pv: *mut u8,
) -> HRESULT {
    if pv.is_null() || !shell32::accessible(pv, 24, true) {
        return E_POINTER;
    }
    zero_pv(pv);
    if p.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_POINTER;
    };
    let this = p as *mut VolatileStoreObj;
    let canon = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .canonical_path
        .clone();

    if key == PKEY_STORAGE_PROVIDER_TRANSFER_PROGRESS {
        let progress = canon.as_deref().and_then(|path| {
            volatile_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(path)
                .and_then(|entry| entry.progress)
        });
        if let Some((completed, total)) = progress {
            // Matches retail `0x1800c0b30`: InitPropVariantFromUInt64Vector([completed, total]).
            let buf = CoTaskMemAlloc(16) as *mut u64;
            if buf.is_null() {
                return E_OUTOFMEMORY;
            }
            buf.write_unaligned(completed as u64);
            buf.add(1).write_unaligned(total as u64);
            pv.cast::<u16>().write_unaligned(VT_VECTOR | VT_UI8);
            pv.add(8).cast::<u32>().write_unaligned(2);
            pv.add(16).cast::<*mut u64>().write_unaligned(buf);
        }
        return S_OK;
    }

    if key == PKEY_STORAGE_PROVIDER_UI_STATUS {
        if let Some(ref path) = canon {
            let status = volatile_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(path)
                .and_then(|entry| entry.ui_status)
                .unwrap_or(0);
            // Matches retail `0x1800c0ba1`: writes VT_UI4 with stored status (or 0).
            pv.cast::<u16>().write_unaligned(VT_UI4);
            pv.add(8).cast::<u32>().write_unaligned(status);
        }
        return S_OK;
    }

    S_OK
}

unsafe fn extract_u32_pair(pv: *const u8) -> Result<(u32, u32), HRESULT> {
    let vt = pv.cast::<u16>().read_unaligned();
    let count = pv.add(8).cast::<u32>().read_unaligned();
    if count != 2 {
        return Err(E_INVALIDARG);
    }
    if vt == (VT_VECTOR | VT_UI4) {
        let ptr = pv.add(16).cast::<*const u32>().read_unaligned();
        if ptr.is_null() || !shell32::accessible(ptr, 2, false) {
            return Err(E_INVALIDARG);
        }
        let a = ptr.read_unaligned();
        let b = ptr.add(1).read_unaligned();
        Ok((a, b))
    } else if vt == (VT_VECTOR | VT_UI8) {
        let ptr = pv.add(16).cast::<*const u64>().read_unaligned();
        if ptr.is_null() || !shell32::accessible(ptr, 2, false) {
            return Err(E_INVALIDARG);
        }
        let a = u32::try_from(ptr.read_unaligned()).map_err(|_| E_INVALIDARG)?;
        let b = u32::try_from(ptr.add(1).read_unaligned()).map_err(|_| E_INVALIDARG)?;
        Ok((a, b))
    } else {
        Err(E_INVALIDARG)
    }
}

unsafe extern "win64" fn volatile_set_value(
    p: *mut c_void,
    pkey: *const u8,
    pv: *const u8,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_POINTER;
    };
    if pv.is_null() || !shell32::accessible(pv, 24, false) {
        return E_POINTER;
    }
    let this = p as *mut VolatileStoreObj;

    if key == PKEY_STORAGE_PROVIDER_TRANSFER_PROGRESS {
        let (completed, total) = match extract_u32_pair(pv) {
            Ok(pair) => pair,
            Err(hr) => return hr,
        };
        // Matches retail `0x1800e37b5`: completed > total returns E_INVALIDARG.
        if completed > total {
            return E_INVALIDARG;
        }
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.staged_progress = (completed, total);
        g.progress_dirty = true;
        return S_OK;
    }

    if key == PKEY_STORAGE_PROVIDER_UI_STATUS {
        let mut src_aligned = [0u8; 24];
        std::ptr::copy_nonoverlapping(pv, src_aligned.as_mut_ptr(), 24);
        let mut val: u32 = 0;
        let hr = propsys::PropVariantToUInt32(src_aligned.as_ptr(), &mut val);
        if hr < 0 {
            return hr;
        }
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.staged_status = val;
        g.status_dirty = true;
        return S_OK;
    }

    // Matches retail `0x1800e3725`: unsupported keys return E_NOTIMPL.
    E_NOTIMPL
}

unsafe extern "win64" fn volatile_commit(p: *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let this = p as *mut VolatileStoreObj;
    let (canon, progress_update, status_update) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        // Matches retail `0x1802c8017`: require STGM_WRITE or STGM_READWRITE.
        if (g.grf_mode & STGM_WRITE_MASK) == 0 {
            return STG_E_ACCESSDENIED;
        }
        if !g.progress_dirty && !g.status_dirty {
            return S_OK;
        }
        let Some(path) = g.canonical_path.clone() else {
            return E_UNEXPECTED;
        };
        let p_upd = g.progress_dirty.then_some(g.staged_progress);
        let s_upd = g.status_dirty.then_some(g.staged_status);
        g.progress_dirty = false;
        g.status_dirty = false;
        (path, p_upd, s_upd)
    };

    let mut map = volatile_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&canon) && map.len() >= MAX_STORE_ENTRIES {
        return E_OUTOFMEMORY;
    }
    let entry = map.entry(canon).or_default();
    if let Some(prog) = progress_update {
        entry.progress = Some(prog);
    }
    if let Some(st) = status_update {
        entry.ui_status = Some(st);
    }
    S_OK
}

unsafe extern "win64" fn volatile_init_file(
    p: *mut c_void,
    psz_file_path: LPCWSTR,
    grf_mode: u32,
) -> HRESULT {
    if p.is_null() || psz_file_path.is_null() {
        return E_INVALIDARG;
    }
    let Ok(raw) =
        crate::kernel32::memory::read_terminated_text(psz_file_path as usize, true, MAX_WIDE_UNITS)
    else {
        return E_INVALIDARG;
    };
    if raw.is_empty() {
        return E_INVALIDARG;
    }
    let canon = canonical_store_path(&raw);
    let this = volatile_from_init(p);
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.canonical_path.is_some() {
        return HRESULT_ERROR_ALREADY_INITIALIZED;
    }
    g.canonical_path = Some(canon);
    g.grf_mode = grf_mode;
    S_OK
}

fn volatile_vtbls() -> (*const usize, *const usize, *const usize, *const usize) {
    let s = register_vtable_once(&VOLATILE_STORE_VTBL, || {
        [
            volatile_qi as *const () as usize,
            volatile_add_ref as *const () as usize,
            volatile_release as *const () as usize,
            volatile_get_count as *const () as usize,
            volatile_get_at as *const () as usize,
            volatile_get_value as *const () as usize,
            volatile_set_value as *const () as usize,
            volatile_commit as *const () as usize,
        ]
    });
    let n = register_vtable_once(&VOLATILE_NAMED_VTBL, || {
        [
            volatile_named_qi as *const () as usize,
            volatile_named_add_ref as *const () as usize,
            volatile_named_release as *const () as usize,
            named_get_named_value as *const () as usize,
            named_set_named_value as *const () as usize,
            named_get_name_count as *const () as usize,
            named_get_name_at as *const () as usize,
        ]
    });
    let i = register_vtable_once(&VOLATILE_INIT_VTBL, || {
        [
            volatile_init_qi as *const () as usize,
            volatile_init_add_ref as *const () as usize,
            volatile_init_release as *const () as usize,
            volatile_init_file as *const () as usize,
        ]
    });
    let a = register_vtable_once(&VOLATILE_AGILE_VTBL, || {
        [
            volatile_agile_qi as *const () as usize,
            volatile_agile_add_ref as *const () as usize,
            volatile_agile_release as *const () as usize,
        ]
    });
    (s, n, i, a)
}

/// `windows.storage.dll!CreateVolatilePropertyStore` (Win11 `#163`, RVA `0x90e40`).
///
/// Verified signature:
/// `HRESULT CreateVolatilePropertyStore(REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CreateVolatilePropertyStore(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let (vt_s, vt_n, vt_i, vt_a) = volatile_vtbls();
    let obj = Box::into_raw(Box::new(VolatileStoreObj {
        vtbl_store: vt_s,
        vtbl_named: vt_n,
        vtbl_init_file: vt_i,
        vtbl_agile: vt_a,
        refs: AtomicU32::new(1),
        state: Mutex::new(VolatileState {
            canonical_path: None,
            grf_mode: 0,
            staged_progress: (0, 0),
            progress_dirty: false,
            staged_status: 0,
            status_dirty: false,
        }),
    }));
    let hr = volatile_qi_base(obj, &iid, ppv);
    volatile_release_base(obj);
    hr
}

// ---------------------------------------------------------------------------
// CreateExtrinsicPropertyStore (Wine & Win11 #943, RVA 0x81e80)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ExtrinsicCommitted {
    primary: ComPtr,
    innate: ComPtr,
}

fn extrinsic_registry() -> &'static Mutex<HashMap<String, ExtrinsicCommitted>> {
    static MAP: OnceLock<Mutex<HashMap<String, ExtrinsicCommitted>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

struct ExtrinsicState {
    canonical_path: Option<String>,
    grf_mode: u32,
    initialized: bool,
    primary: Option<ComPtr>,
    innate: Option<ComPtr>,
}

#[repr(C)]
struct ExtrinsicStoreObj {
    vtbl_store: *const usize,
    vtbl_named: *const usize,
    vtbl_init_file: *const usize,
    vtbl_agile: *const usize,
    refs: AtomicU32,
    state: Mutex<ExtrinsicState>,
}

static EXTRINSIC_STORE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static EXTRINSIC_NAMED_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static EXTRINSIC_INIT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static EXTRINSIC_AGILE_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

unsafe fn extrinsic_from_named(p: *mut c_void) -> *mut ExtrinsicStoreObj {
    (p as *mut u8).sub(std::mem::offset_of!(ExtrinsicStoreObj, vtbl_named))
        as *mut ExtrinsicStoreObj
}
unsafe fn extrinsic_from_init(p: *mut c_void) -> *mut ExtrinsicStoreObj {
    (p as *mut u8).sub(std::mem::offset_of!(ExtrinsicStoreObj, vtbl_init_file))
        as *mut ExtrinsicStoreObj
}
unsafe fn extrinsic_from_agile(p: *mut c_void) -> *mut ExtrinsicStoreObj {
    (p as *mut u8).sub(std::mem::offset_of!(ExtrinsicStoreObj, vtbl_agile))
        as *mut ExtrinsicStoreObj
}

unsafe fn extrinsic_qi_base(
    this: *mut ExtrinsicStoreObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let out_ptr = if iid == IID_IUnknown || iid == IID_IPROPERTY_STORE {
        this as *mut c_void
    } else if iid == IID_INAMED_PROPERTY_STORE {
        std::ptr::addr_of_mut!((*this).vtbl_named) as *mut c_void
    } else if iid == IID_IINITIALIZE_WITH_FILE {
        std::ptr::addr_of_mut!((*this).vtbl_init_file) as *mut c_void
    } else if iid == IID_IAgileObject {
        std::ptr::addr_of_mut!((*this).vtbl_agile) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*this).refs.fetch_add(1, Ordering::AcqRel);
    ppv.write_unaligned(out_ptr);
    S_OK
}

unsafe fn extrinsic_add_ref_base(this: *mut ExtrinsicStoreObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn extrinsic_release_base(this: *mut ExtrinsicStoreObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn extrinsic_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    extrinsic_qi_base(p as *mut ExtrinsicStoreObj, r, o)
}
unsafe extern "win64" fn extrinsic_add_ref(p: *mut c_void) -> u32 {
    extrinsic_add_ref_base(p as *mut ExtrinsicStoreObj)
}
unsafe extern "win64" fn extrinsic_release(p: *mut c_void) -> u32 {
    extrinsic_release_base(p as *mut ExtrinsicStoreObj)
}
unsafe extern "win64" fn extrinsic_named_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    extrinsic_qi_base(extrinsic_from_named(p), r, o)
}
unsafe extern "win64" fn extrinsic_named_add_ref(p: *mut c_void) -> u32 {
    extrinsic_add_ref_base(extrinsic_from_named(p))
}
unsafe extern "win64" fn extrinsic_named_release(p: *mut c_void) -> u32 {
    extrinsic_release_base(extrinsic_from_named(p))
}
unsafe extern "win64" fn extrinsic_init_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    extrinsic_qi_base(extrinsic_from_init(p), r, o)
}
unsafe extern "win64" fn extrinsic_init_add_ref(p: *mut c_void) -> u32 {
    extrinsic_add_ref_base(extrinsic_from_init(p))
}
unsafe extern "win64" fn extrinsic_init_release(p: *mut c_void) -> u32 {
    extrinsic_release_base(extrinsic_from_init(p))
}
unsafe extern "win64" fn extrinsic_agile_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    extrinsic_qi_base(extrinsic_from_agile(p), r, o)
}
unsafe extern "win64" fn extrinsic_agile_add_ref(p: *mut c_void) -> u32 {
    extrinsic_add_ref_base(extrinsic_from_agile(p))
}
unsafe extern "win64" fn extrinsic_agile_release(p: *mut c_void) -> u32 {
    extrinsic_release_base(extrinsic_from_agile(p))
}

unsafe fn extrinsic_ensure_stores(
    this: *mut ExtrinsicStoreObj,
) -> Result<(ComPtr, ComPtr), HRESULT> {
    {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(p), Some(i)) = (&g.primary, &g.innate) {
            return Ok((p.clone(), i.clone()));
        }
    }
    let fresh_p = create_memory_store()?;
    let fresh_i = create_memory_store()?;
    let (chosen, discarded) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(p), Some(i)) = (&g.primary, &g.innate) {
            ((p.clone(), i.clone()), Some((fresh_p, fresh_i)))
        } else {
            g.primary = Some(fresh_p.clone());
            g.innate = Some(fresh_i.clone());
            ((fresh_p, fresh_i), None)
        }
    };
    drop(discarded);
    Ok(chosen)
}

unsafe extern "win64" fn extrinsic_get_count(p: *mut c_void, count: *mut u32) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if count.is_null() || !shell32::accessible(count, 1, true) {
        return E_POINTER;
    }
    count.write_unaligned(0);
    let this = p as *mut ExtrinsicStoreObj;
    let (primary, innate) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.primary.clone(), g.innate.clone())
    };
    let mut c1: u32 = 0;
    if let Some(ref st) = primary {
        let hr = com_call_slot(st.as_ptr(), 3, &mut c1 as *mut u32 as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
    }
    let mut c2: u32 = 0;
    if let Some(ref st) = innate {
        let hr = com_call_slot(st.as_ptr(), 3, &mut c2 as *mut u32 as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
    }
    let Some(total) = c1.checked_add(c2) else {
        return E_FAIL;
    };
    count.write_unaligned(total);
    S_OK
}

unsafe extern "win64" fn extrinsic_get_at(p: *mut c_void, idx: u32, pkey: *mut u8) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if pkey.is_null() || !shell32::accessible(pkey, 20, true) {
        return E_POINTER;
    }
    zero_pkey(pkey);
    let this = p as *mut ExtrinsicStoreObj;
    let (primary, innate) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.primary.clone(), g.innate.clone())
    };
    let mut c1: u32 = 0;
    if let Some(ref st) = primary {
        let hr = com_call_slot(st.as_ptr(), 3, &mut c1 as *mut u32 as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
        if idx < c1 {
            let mut local = [0u8; 20];
            let hr = com_call_slot(st.as_ptr(), 4, idx as u64, local.as_mut_ptr() as u64, 0);
            if hr >= 0 {
                std::ptr::copy_nonoverlapping(local.as_ptr(), pkey, 20);
            }
            return hr;
        }
    }
    if let Some(ref st) = innate {
        let mut c2: u32 = 0;
        let hr = com_call_slot(st.as_ptr(), 3, &mut c2 as *mut u32 as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
        let rel = idx - c1;
        if rel < c2 {
            let mut local = [0u8; 20];
            let hr = com_call_slot(st.as_ptr(), 4, rel as u64, local.as_mut_ptr() as u64, 0);
            if hr >= 0 {
                std::ptr::copy_nonoverlapping(local.as_ptr(), pkey, 20);
            }
            return hr;
        }
    }
    E_INVALIDARG
}

unsafe extern "win64" fn extrinsic_get_value(
    p: *mut c_void,
    pkey: *const u8,
    pv: *mut u8,
) -> HRESULT {
    if pv.is_null() || !shell32::accessible(pv, 24, true) {
        return E_POINTER;
    }
    zero_pv(pv);
    if p.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_POINTER;
    };
    let mut key_bytes = [0u8; 20];
    write_pkey(key_bytes.as_mut_ptr(), key);
    let innate_flag = is_innate_property(&key_bytes);

    let this = p as *mut ExtrinsicStoreObj;
    let target = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if innate_flag {
            g.innate.clone()
        } else {
            g.primary.clone()
        }
    };
    let Some(store) = target else {
        // Matches retail `0x180214f44`: uninitialized store returns E_UNEXPECTED.
        return E_UNEXPECTED;
    };
    let mut local = [0u8; 24];
    let hr = com_call_slot(
        store.as_ptr(),
        5,
        key_bytes.as_ptr() as u64,
        local.as_mut_ptr() as u64,
        0,
    );
    if hr >= 0 {
        std::ptr::copy_nonoverlapping(local.as_ptr(), pv, 24);
    } else {
        let _ = PropVariantClear(local.as_mut_ptr());
    }
    hr
}

unsafe extern "win64" fn extrinsic_set_value(
    p: *mut c_void,
    pkey: *const u8,
    pv: *const u8,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_POINTER;
    };
    if pv.is_null() || !shell32::accessible(pv, 24, false) {
        return E_POINTER;
    }
    let mut key_bytes = [0u8; 20];
    write_pkey(key_bytes.as_mut_ptr(), key);
    let this = p as *mut ExtrinsicStoreObj;
    let (primary, innate) = match extrinsic_ensure_stores(this) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let target = if is_innate_property(&key_bytes) {
        innate
    } else {
        primary
    };
    let mut src_aligned = [0u8; 24];
    std::ptr::copy_nonoverlapping(pv, src_aligned.as_mut_ptr(), 24);
    let mut aligned_pv = [0u8; 24];
    let hr_copy = PropVariantCopy(aligned_pv.as_mut_ptr(), src_aligned.as_ptr());
    if hr_copy < 0 {
        return hr_copy;
    }
    let hr = com_call_slot(
        target.as_ptr(),
        6,
        key_bytes.as_ptr() as u64,
        aligned_pv.as_ptr() as u64,
        0,
    );
    let _ = PropVariantClear(aligned_pv.as_mut_ptr());
    if hr >= 0 {
        S_OK
    } else {
        hr
    }
}

unsafe extern "win64" fn extrinsic_commit(p: *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let this = p as *mut ExtrinsicStoreObj;
    let (grf_mode, canon, primary, innate) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            g.grf_mode,
            g.canonical_path.clone(),
            g.primary.clone(),
            g.innate.clone(),
        )
    };
    // Matches retail `0x1800dfef7`: require STGM_WRITE or STGM_READWRITE.
    if (grf_mode & STGM_WRITE_MASK) == 0 {
        return STG_E_ACCESSDENIED;
    }
    let Some(canon) = canon else {
        return E_UNEXPECTED;
    };

    let snap_primary = match create_memory_store() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let snap_innate = match create_memory_store() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Some(ref src) = primary {
        let hr = copy_property_store(src, &snap_primary);
        if hr < 0 {
            return hr;
        }
    }
    if let Some(ref src) = innate {
        let hr = copy_property_store(src, &snap_innate);
        if hr < 0 {
            return hr;
        }
    }

    let (inserted, replaced) = {
        let mut map = extrinsic_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&canon) && map.len() >= MAX_STORE_ENTRIES {
            (false, None)
        } else {
            let old = map.insert(
                canon,
                ExtrinsicCommitted {
                    primary: snap_primary,
                    innate: snap_innate,
                },
            );
            (true, old)
        }
    };
    // Drop replaced snapshot outside the global lock so any VT_UNKNOWN Release is reentrancy-safe.
    drop(replaced);
    if !inserted {
        return E_OUTOFMEMORY;
    }
    S_OK
}

unsafe extern "win64" fn extrinsic_init_file(
    p: *mut c_void,
    psz_file_path: LPCWSTR,
    grf_mode: u32,
) -> HRESULT {
    if p.is_null() || psz_file_path.is_null() {
        return E_INVALIDARG;
    }
    let Ok(raw) =
        crate::kernel32::memory::read_terminated_text(psz_file_path as usize, true, MAX_WIDE_UNITS)
    else {
        return E_INVALIDARG;
    };
    if raw.is_empty() {
        return E_INVALIDARG;
    }
    let canon = canonical_store_path(&raw);
    let this = extrinsic_from_init(p);
    if (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized
    {
        return HRESULT_ERROR_ALREADY_INITIALIZED;
    }

    let primary = match create_memory_store() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let innate = match create_memory_store() {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let snapshot = extrinsic_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&canon)
        .cloned();
    if let Some(snap) = snapshot {
        let hr = copy_property_store(&snap.primary, &primary);
        if hr < 0 {
            return hr;
        }
        let hr = copy_property_store(&snap.innate, &innate);
        if hr < 0 {
            return hr;
        }
    }

    let (old_primary, old_innate) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.initialized {
            return HRESULT_ERROR_ALREADY_INITIALIZED;
        }
        g.initialized = true;
        // Matches retail `0x1800bf339`: clear STGM_CREATE bit 0x1000.
        g.grf_mode = grf_mode & !STGM_CREATE_BIT;
        g.canonical_path = Some(canon);
        (
            std::mem::replace(&mut g.primary, Some(primary)),
            std::mem::replace(&mut g.innate, Some(innate)),
        )
    };
    drop(old_primary);
    drop(old_innate);
    S_OK
}

fn extrinsic_vtbls() -> (*const usize, *const usize, *const usize, *const usize) {
    let s = register_vtable_once(&EXTRINSIC_STORE_VTBL, || {
        [
            extrinsic_qi as *const () as usize,
            extrinsic_add_ref as *const () as usize,
            extrinsic_release as *const () as usize,
            extrinsic_get_count as *const () as usize,
            extrinsic_get_at as *const () as usize,
            extrinsic_get_value as *const () as usize,
            extrinsic_set_value as *const () as usize,
            extrinsic_commit as *const () as usize,
        ]
    });
    let n = register_vtable_once(&EXTRINSIC_NAMED_VTBL, || {
        [
            extrinsic_named_qi as *const () as usize,
            extrinsic_named_add_ref as *const () as usize,
            extrinsic_named_release as *const () as usize,
            named_get_named_value as *const () as usize,
            named_set_named_value as *const () as usize,
            named_get_name_count as *const () as usize,
            named_get_name_at as *const () as usize,
        ]
    });
    let i = register_vtable_once(&EXTRINSIC_INIT_VTBL, || {
        [
            extrinsic_init_qi as *const () as usize,
            extrinsic_init_add_ref as *const () as usize,
            extrinsic_init_release as *const () as usize,
            extrinsic_init_file as *const () as usize,
        ]
    });
    let a = register_vtable_once(&EXTRINSIC_AGILE_VTBL, || {
        [
            extrinsic_agile_qi as *const () as usize,
            extrinsic_agile_add_ref as *const () as usize,
            extrinsic_agile_release as *const () as usize,
        ]
    });
    (s, n, i, a)
}

/// `windows.storage.dll!CreateExtrinsicPropertyStore` (Wine & Win11 `#943`, RVA `0x81e80`).
///
/// Verified signature:
/// `HRESULT CreateExtrinsicPropertyStore(REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CreateExtrinsicPropertyStore(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let (vt_s, vt_n, vt_i, vt_a) = extrinsic_vtbls();
    let obj = Box::into_raw(Box::new(ExtrinsicStoreObj {
        vtbl_store: vt_s,
        vtbl_named: vt_n,
        vtbl_init_file: vt_i,
        vtbl_agile: vt_a,
        refs: AtomicU32::new(1),
        state: Mutex::new(ExtrinsicState {
            canonical_path: None,
            grf_mode: 0,
            initialized: false,
            primary: None,
            innate: None,
        }),
    }));
    let hr = extrinsic_qi_base(obj, &iid, ppv);
    extrinsic_release_base(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{CoInitializeEx, CoUninitialize};
    use crate::misc::oleaut32::SysAllocString;

    // System.ItemNameDisplay = {b725f130-47ef-101a-a5f1-02608c9eebac} pid 10 (innate).
    const PKEY_ITEM_NAME_DISPLAY: (Guid, u32) = (guid("b725f130-47ef-101a-a5f1-02608c9eebac"), 10);
    // System.Title = {f29f85e0-4ff9-1068-ab91-08002b27b3d9} pid 2 (non-innate).
    const PKEY_TITLE: (Guid, u32) = (guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9"), 2);
    // System.Author / custom key = {77777777-1111-2222-3333-444444444444} pid 42.
    const PKEY_CUSTOM: (Guid, u32) = (guid("77777777-1111-2222-3333-444444444444"), 42);

    fn pack_key(k: (Guid, u32)) -> [u8; 20] {
        let mut buf = [0u8; 20];
        unsafe { write_pkey(buf.as_mut_ptr(), k) };
        buf
    }

    fn make_pv_u32(v: u32) -> [u8; 24] {
        let mut pv = [0u8; 24];
        unsafe {
            pv.as_mut_ptr().cast::<u16>().write_unaligned(VT_UI4);
            pv.as_mut_ptr().add(8).cast::<u32>().write_unaligned(v);
        }
        pv
    }

    fn create_temp_vfs_file(tag: &str, contents: &[u8]) -> (String, crate::path::tests::TempMount) {
        let win_dir = format!(r"C:\windows\temp\ws_props_{tag}_{}", std::process::id());
        let win_file = format!(r"{win_dir}\sample.txt");
        let mount = crate::path::tests::temp_mount(&win_dir);
        std::fs::write(mount.root.join("sample.txt"), contents).expect("write");
        (win_file, mount)
    }

    #[test]
    fn ord243_property_store_from_id_list_reads_item_properties() {
        unsafe {
            let (win_file, _mount) = create_temp_vfs_file("ord243", b"hello-storage-props");
            let wide = strings::to_wide_z(&win_file);
            let mut pidl: *mut u8 = null_mut();
            let mut attrs: u32 = 0;
            assert_eq!(
                shell32::SHILCreateFromPath(wide.as_ptr(), &mut pidl, &mut attrs),
                S_OK
            );
            assert!(!pidl.is_null());

            // Unaligned output pointer check.
            let mut raw_out = [0xA5u8; 10];
            let out_ptr = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                sh_get_property_store_from_id_list(
                    pidl,
                    GPS_DEFAULT,
                    &IID_IPROPERTY_STORE,
                    out_ptr,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0xA5, 0xA5));
            let store = out_ptr.read_unaligned();
            assert!(!store.is_null());

            let key_name = pack_key(PKEY_ITEM_NAME_DISPLAY);
            let mut pv = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    store,
                    5,
                    key_name.as_ptr() as u64,
                    pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            let mut text: *mut u16 = null_mut();
            assert_eq!(
                propsys::PropVariantToStringAlloc(pv.as_ptr(), &mut text),
                S_OK
            );
            assert!(!text.is_null());
            assert_eq!(strings::from_wide(text).to_ascii_lowercase(), "sample.txt");
            CoTaskMemFree(text.cast());
            let _ = PropVariantClear(pv.as_mut_ptr());
            com_call_release(store);

            // Negative checks.
            let mut neg: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                sh_get_property_store_from_id_list(
                    pidl,
                    GPS_DEFAULT,
                    &IID_IPROPERTY_STORE,
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                sh_get_property_store_from_id_list(pidl, GPS_DEFAULT, null(), &mut neg),
                E_POINTER
            );
            assert!(neg.is_null());
            neg = 1usize as *mut c_void;
            assert_eq!(
                sh_get_property_store_from_id_list(
                    null(),
                    GPS_DEFAULT,
                    &IID_IPROPERTY_STORE,
                    &mut neg
                ),
                E_INVALIDARG
            );
            assert!(neg.is_null());

            shell32::ILFree(pidl);
        }
    }

    #[test]
    fn ord788_789_791_related_items_validate_iids_and_roundtrip() {
        unsafe {
            let (win_file, _mount) = create_temp_vfs_file("related", b"abc");
            let wide = strings::to_wide_z(&win_file);
            let mut pidl: *mut u8 = null_mut();
            let mut attrs: u32 = 0;
            assert_eq!(
                shell32::SHILCreateFromPath(wide.as_ptr(), &mut pidl, &mut attrs),
                S_OK
            );

            // #788: SHCreateRelatedItemFromIDList with IDisplayItem.
            let display_iid = ALLOWED_RELATED_IIDS[1];
            let mut rel1: *mut c_void = null_mut();
            assert_eq!(
                sh_create_related_item_from_id_list(pidl, &display_iid, &mut rel1),
                S_OK
            );
            assert!(!rel1.is_null());

            // QI accepts IUnknown, IRelatedItem, and created IID; rejects unrelated related IID.
            let mut q_base: *mut c_void = null_mut();
            assert_eq!(com_call_qi(rel1, &IID_IRELATED_ITEM, &mut q_base), S_OK);
            assert_eq!(q_base, rel1);
            com_call_release(q_base);
            let mut q_bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_qi(rel1, &ALLOWED_RELATED_IIDS[2], &mut q_bad),
                E_NOINTERFACE
            );
            assert!(q_bad.is_null());

            // GetItemIDList (slot 3) & GetItem (slot 4).
            let mut got_pidl: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(rel1, 3, &mut got_pidl as *mut *mut u8 as u64, 0, 0),
                S_OK
            );
            assert!(!got_pidl.is_null());
            assert_ne!(shell32::ILIsEqual(got_pidl, pidl), 0);
            shell32::ILFree(got_pidl);

            let mut got_item: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(rel1, 4, &mut got_item as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!got_item.is_null());

            // #791: SHCreateRelatedItem wrapping IShellItem with ICurrentItem.
            let current_iid = ALLOWED_RELATED_IIDS[2];
            let mut rel2: *mut c_void = null_mut();
            assert_eq!(
                sh_create_related_item(got_item, &current_iid, &mut rel2),
                S_OK
            );
            let mut got_item2: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(rel2, 4, &mut got_item2 as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_item2, got_item);
            com_call_release(got_item2);
            com_call_release(rel2);
            com_call_release(got_item);
            com_call_release(rel1);

            // #789: SHCreateRelatedItemWithParent via SHBindToParent.
            let mut folder: *mut c_void = null_mut();
            let mut child: *const u8 = null();
            let sf_iid = IID_ISHELL_FOLDER.to_bytes();
            assert_eq!(
                shell32::SHBindToParent(pidl, sf_iid.as_ptr(), &mut folder, &mut child),
                S_OK
            );
            let mut rel3: *mut c_void = null_mut();
            assert_eq!(
                sh_create_related_item_with_parent(
                    folder,
                    child,
                    &ALLOWED_RELATED_IIDS[3],
                    &mut rel3
                ),
                S_OK
            );
            let mut pidl3: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(rel3, 3, &mut pidl3 as *mut *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_ne!(shell32::ILIsEqual(pidl3, pidl), 0);
            shell32::ILFree(pidl3);
            com_call_release(rel3);
            com_call_release(folder);

            // Negative checks: non-whitelisted IIDs (including IID_IRelatedItem itself).
            let mut bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                sh_create_related_item_from_id_list(pidl, &IID_IRELATED_ITEM, &mut bad),
                E_INVALIDARG
            );
            assert!(bad.is_null());
            assert_eq!(
                sh_create_related_item_from_id_list(pidl, &IID_IUnknown, &mut bad),
                E_INVALIDARG
            );
            assert_eq!(
                sh_create_related_item(null_mut(), &display_iid, &mut bad),
                E_INVALIDARG
            );

            shell32::ILFree(pidl);
        }
    }

    #[test]
    fn ord264_create_info_tip_from_item2_formats_properties_and_customizes() {
        unsafe {
            let (win_file, _mount) = create_temp_vfs_file("infotip", b"0123456789abcdef");
            let wide = strings::to_wide_z(&win_file);
            let mut pidl: *mut u8 = null_mut();
            let mut attrs: u32 = 0;
            assert_eq!(
                shell32::SHILCreateFromPath(wide.as_ptr(), &mut pidl, &mut attrs),
                S_OK
            );

            let mut folder: *mut c_void = null_mut();
            let mut child: *const u8 = null();
            let sf_iid = IID_ISHELL_FOLDER.to_bytes();
            assert_eq!(
                shell32::SHBindToParent(pidl, sf_iid.as_ptr(), &mut folder, &mut child),
                S_OK
            );

            let proplist = strings::to_wide_z("prop:System.ItemNameDisplay;System.Size");
            let mut qi_obj: *mut c_void = null_mut();
            assert_eq!(
                create_info_tip_from_item2(
                    folder,
                    child,
                    null(),
                    proplist.as_ptr(),
                    &IID_IQUERY_INFO,
                    &mut qi_obj,
                ),
                S_OK
            );
            assert!(!qi_obj.is_null());

            // GetInfoFlags == 0.
            let mut flags: u32 = 0xdead_beef;
            assert_eq!(
                com_call_slot(qi_obj, 4, &mut flags as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(flags, 0);

            // Multiline GetInfoTip.
            let mut tip_w: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(qi_obj, 3, 0, &mut tip_w as *mut *mut u16 as u64, 0),
                S_OK
            );
            assert!(!tip_w.is_null());
            let tip = strings::from_wide(tip_w);
            CoTaskMemFree(tip_w.cast());
            assert!(tip.to_ascii_lowercase().contains("sample.txt"), "tip={tip}");
            assert!(tip.contains('\n'), "expected multiline tip={tip}");

            // Customize prefix + single-line flag.
            let mut cust: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(qi_obj, &IID_ICUSTOMIZE_INFO_TIP, &mut cust),
                S_OK
            );
            let mut unk_from_cust: *mut c_void = null_mut();
            assert_eq!(com_call_qi(cust, &IID_IUnknown, &mut unk_from_cust), S_OK);
            assert_eq!(unk_from_cust, qi_obj);
            com_call_release(unk_from_cust);

            let prefix = strings::to_wide_z("Header");
            assert_eq!(com_call_slot(cust, 3, prefix.as_ptr() as u64, 0, 0), S_OK);
            com_call_release(cust);

            let mut tip_single_w: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(
                    qi_obj,
                    3,
                    QITIPF_SINGLELINE as u64,
                    &mut tip_single_w as *mut *mut u16 as u64,
                    0,
                ),
                S_OK
            );
            let tip_single = strings::from_wide(tip_single_w);
            CoTaskMemFree(tip_single_w.cast());
            assert!(tip_single.starts_with("Header "));
            assert!(!tip_single.contains('\n'));

            // IParentAndItem::GetParentAndItem round-trip.
            let mut pai: *mut c_void = null_mut();
            assert_eq!(com_call_qi(qi_obj, &IID_IPARENT_AND_ITEM, &mut pai), S_OK);
            let mut out_sf: *mut c_void = null_mut();
            let mut out_child: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(
                    pai,
                    4,
                    0,
                    &mut out_sf as *mut *mut c_void as u64,
                    &mut out_child as *mut *mut u8 as u64,
                ),
                S_OK
            );
            assert!(!out_sf.is_null() && !out_child.is_null());
            assert_ne!(shell32::ILIsEqual(out_child, child), 0);
            shell32::ILFree(out_child);
            com_call_release(out_sf);
            com_call_release(pai);
            com_call_release(qi_obj);

            // Empty prop list rejected with E_INVALIDARG.
            let empty = strings::to_wide_z("");
            let mut bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                create_info_tip_from_item2(
                    folder,
                    child,
                    null(),
                    empty.as_ptr(),
                    &IID_IQUERY_INFO,
                    &mut bad,
                ),
                E_INVALIDARG
            );
            assert!(bad.is_null());

            // Custom IShellFolder2::GetDetailsEx fallback when pszPropList == NULL.
            struct MockFolder2 {
                tip_bstr: String,
            }
            unsafe extern "win64" fn mf2_qi(
                this: *mut ComObj<MockFolder2>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                crate::com::qi_helper(this, riid, ppv, &[IID_ISHELL_FOLDER, IID_ISHELL_FOLDER2])
            }
            unsafe extern "win64" fn mf2_notimpl() -> HRESULT {
                E_NOTIMPL
            }
            unsafe extern "win64" fn mf2_get_details_ex(
                this: *mut ComObj<MockFolder2>,
                _pidl: *const u8,
                _pkey: *const u8,
                pvar: *mut u8,
            ) -> HRESULT {
                let w = strings::to_wide_z(&ComObj::inner(this).tip_bstr);
                let bstr = SysAllocString(w.as_ptr());
                pvar.cast::<u16>().write_unaligned(VT_BSTR);
                pvar.add(8).cast::<*mut u16>().write_unaligned(bstr);
                S_OK
            }
            static MF2_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
            let mf2_vt = register_vtable_once(&MF2_VTBL, || {
                let mut t = [mf2_notimpl as *const () as usize; 18];
                t[0] = mf2_qi as *const () as usize;
                t[1] = com_add_ref::<MockFolder2> as *const () as usize;
                t[2] = com_release::<MockFolder2> as *const () as usize;
                t[17] = mf2_get_details_ex as *const () as usize;
                t
            });
            let mf2 = ComObj::new(
                mf2_vt,
                MockFolder2 {
                    tip_bstr: "Static Literal Tip".to_string(),
                },
            );
            let pkey = pack_key(PKEY_TITLE);
            let mut lit_tip: *mut c_void = null_mut();
            assert_eq!(
                create_info_tip_from_item2(
                    mf2.cast(),
                    child,
                    pkey.as_ptr(),
                    null(),
                    &IID_IQUERY_INFO,
                    &mut lit_tip,
                ),
                S_OK
            );
            let mut lit_w: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(lit_tip, 3, 0, &mut lit_w as *mut *mut u16 as u64, 0),
                S_OK
            );
            assert_eq!(strings::from_wide(lit_w), "Static Literal Tip");
            CoTaskMemFree(lit_w.cast());
            com_call_release(lit_tip);
            com_release(mf2);

            com_call_release(folder);
            shell32::ILFree(pidl);
        }
    }

    #[test]
    fn ord781_apply_properties_to_item_commits_and_builds_undo_array() {
        unsafe {
            let hr_co = CoInitializeEx(null_mut(), 0);
            assert!(hr_co >= 0);

            struct MockItem2 {
                store: ComPtr,
            }
            unsafe extern "win64" fn mi_qi(
                this: *mut ComObj<MockItem2>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                crate::com::qi_helper(this, riid, ppv, &[IID_IShellItem, IID_IShellItem2])
            }
            unsafe extern "win64" fn mi_notimpl() -> HRESULT {
                E_NOTIMPL
            }
            unsafe extern "win64" fn mi_get_store_for_keys(
                this: *mut ComObj<MockItem2>,
                _keys: *const u8,
                _count: u32,
                flags: u32,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if (flags & GPS_READWRITE) == 0 {
                    return E_INVALIDARG;
                }
                com_call_qi(ComObj::inner(this).store.as_ptr(), riid, ppv)
            }
            static MI_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
            let mi_vt = register_vtable_once(&MI_VTBL, || {
                let mut t = [mi_notimpl as *const () as usize; 12];
                t[0] = mi_qi as *const () as usize;
                t[1] = com_add_ref::<MockItem2> as *const () as usize;
                t[2] = com_release::<MockItem2> as *const () as usize;
                t[10] = mi_get_store_for_keys as *const () as usize;
                t
            });

            let backing = create_memory_store().expect("memory store");
            let k1 = pack_key(PKEY_CUSTOM);
            let orig = make_pv_u32(11);
            assert_eq!(
                com_call_slot(
                    backing.as_ptr(),
                    6,
                    k1.as_ptr() as u64,
                    orig.as_ptr() as u64,
                    0
                ),
                S_OK
            );
            let item = ComObj::new(
                mi_vt,
                MockItem2 {
                    store: backing.clone(),
                },
            );

            // Build IPropertyChangeArray setting PKEY_CUSTOM = 99.
            let new_val = make_pv_u32(99);
            let op = PKA_SET;
            let mut pca: *mut c_void = null_mut();
            let arr_iid = IID_IPROPERTY_CHANGE_ARRAY.to_bytes();
            assert_eq!(
                propsys::PSCreatePropertyChangeArray(
                    k1.as_ptr(),
                    &op,
                    new_val.as_ptr(),
                    1,
                    arr_iid.as_ptr(),
                    &mut pca,
                ),
                S_OK
            );

            let mut undo: *mut c_void = null_mut();
            assert_eq!(
                sh_apply_properties_to_item(item.cast(), pca, null_mut(), &mut undo),
                S_OK
            );
            assert!(!undo.is_null());

            // Verify value changed to 99.
            let mut cur = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    backing.as_ptr(),
                    5,
                    k1.as_ptr() as u64,
                    cur.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(cur.as_ptr().cast::<u16>().read_unaligned(), VT_UI4);
            assert_eq!(cur.as_ptr().add(8).cast::<u32>().read_unaligned(), 99);
            let _ = PropVariantClear(cur.as_mut_ptr());

            // Apply undo array and verify value restored to 11.
            assert_eq!(
                sh_apply_properties_to_item(item.cast(), undo, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    backing.as_ptr(),
                    5,
                    k1.as_ptr() as u64,
                    cur.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(cur.as_ptr().add(8).cast::<u32>().read_unaligned(), 11);
            let _ = PropVariantClear(cur.as_mut_ptr());

            com_call_release(undo);
            com_call_release(pca);
            com_release(item);

            // Verify ITransferAdviseSink PropertyFailure retry and FileFailure commit callbacks.
            struct FlakyStore {
                inner: ComPtr,
                set_calls: AtomicU32,
                commit_fail: bool,
            }
            unsafe extern "win64" fn fs_qi(
                this: *mut ComObj<FlakyStore>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                crate::com::qi_helper(this, riid, ppv, &[IID_IPROPERTY_STORE])
            }
            unsafe extern "win64" fn fs_get_count(
                this: *mut ComObj<FlakyStore>,
                c: *mut u32,
            ) -> HRESULT {
                com_call_slot(ComObj::inner(this).inner.as_ptr(), 3, c as u64, 0, 0)
            }
            unsafe extern "win64" fn fs_get_at(
                this: *mut ComObj<FlakyStore>,
                i: u32,
                k: *mut u8,
            ) -> HRESULT {
                com_call_slot(ComObj::inner(this).inner.as_ptr(), 4, i as u64, k as u64, 0)
            }
            unsafe extern "win64" fn fs_get_value(
                this: *mut ComObj<FlakyStore>,
                k: *const u8,
                v: *mut u8,
            ) -> HRESULT {
                com_call_slot(ComObj::inner(this).inner.as_ptr(), 5, k as u64, v as u64, 0)
            }
            unsafe extern "win64" fn fs_set_value(
                this: *mut ComObj<FlakyStore>,
                k: *const u8,
                v: *const u8,
            ) -> HRESULT {
                let n = ComObj::inner(this).set_calls.fetch_add(1, Ordering::AcqRel);
                if n == 0 {
                    return E_FAIL;
                }
                com_call_slot(ComObj::inner(this).inner.as_ptr(), 6, k as u64, v as u64, 0)
            }
            unsafe extern "win64" fn fs_commit(this: *mut ComObj<FlakyStore>) -> HRESULT {
                if ComObj::inner(this).commit_fail {
                    STG_E_ACCESSDENIED
                } else {
                    S_OK
                }
            }
            static FS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
            let fs_vt = register_vtable_once(&FS_VTBL, || {
                [
                    fs_qi as *const () as usize,
                    com_add_ref::<FlakyStore> as *const () as usize,
                    com_release::<FlakyStore> as *const () as usize,
                    fs_get_count as *const () as usize,
                    fs_get_at as *const () as usize,
                    fs_get_value as *const () as usize,
                    fs_set_value as *const () as usize,
                    fs_commit as *const () as usize,
                ]
            });

            struct MockSink {
                prop_failures: AtomicU32,
                file_failures: AtomicU32,
            }
            unsafe extern "win64" fn ms_qi(
                this: *mut ComObj<MockSink>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                crate::com::qi_helper(this, riid, ppv, &[])
            }
            unsafe extern "win64" fn ms_noop() -> HRESULT {
                S_OK
            }
            unsafe extern "win64" fn ms_file_fail(
                this: *mut ComObj<MockSink>,
                _psi: *mut c_void,
                _name: LPCWSTR,
                hr: HRESULT,
                _rename: *mut u16,
                _cch: u32,
            ) -> HRESULT {
                ComObj::inner(this)
                    .file_failures
                    .fetch_add(1, Ordering::AcqRel);
                hr
            }
            unsafe extern "win64" fn ms_prop_fail(
                this: *mut ComObj<MockSink>,
                _psi: *mut c_void,
                _key: *const u8,
                _hr: HRESULT,
            ) -> HRESULT {
                let n = ComObj::inner(this)
                    .prop_failures
                    .fetch_add(1, Ordering::AcqRel);
                if n == 0 {
                    COPYENGINE_S_RETRY
                } else {
                    E_FAIL
                }
            }
            static MS_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
            let ms_vt = register_vtable_once(&MS_VTBL, || {
                let mut t = [ms_noop as *const () as usize; 10];
                t[0] = ms_qi as *const () as usize;
                t[1] = com_add_ref::<MockSink> as *const () as usize;
                t[2] = com_release::<MockSink> as *const () as usize;
                t[7] = ms_file_fail as *const () as usize;
                t[9] = ms_prop_fail as *const () as usize;
                t
            });

            let inner_st = create_memory_store().expect("memory store");
            let flaky = ComObj::new(
                fs_vt,
                FlakyStore {
                    inner: inner_st,
                    set_calls: AtomicU32::new(0),
                    commit_fail: true,
                },
            );
            let flaky_ptr = ComPtr::from_raw(flaky.cast()).unwrap();
            let item2 = ComObj::new(mi_vt, MockItem2 { store: flaky_ptr });
            let sink = ComObj::new(
                ms_vt,
                MockSink {
                    prop_failures: AtomicU32::new(0),
                    file_failures: AtomicU32::new(0),
                },
            );
            let mut pca2: *mut c_void = null_mut();
            assert_eq!(
                propsys::PSCreatePropertyChangeArray(
                    k1.as_ptr(),
                    &op,
                    new_val.as_ptr(),
                    1,
                    arr_iid.as_ptr(),
                    &mut pca2,
                ),
                S_OK
            );
            assert_eq!(
                sh_apply_properties_to_item(item2.cast(), pca2, sink.cast(), null_mut()),
                STG_E_ACCESSDENIED
            );
            assert_eq!(ComObj::inner(sink).prop_failures.load(Ordering::Acquire), 1);
            assert_eq!(ComObj::inner(sink).file_failures.load(Ordering::Acquire), 1);
            com_call_release(pca2);
            com_release(sink);
            com_release(item2);
            CoUninitialize();
        }
    }

    #[test]
    fn volatile_property_store_lifecycle_and_validation() {
        unsafe {
            let mut ps: *mut c_void = null_mut();
            assert_eq!(
                CreateVolatilePropertyStore(&IID_IPROPERTY_STORE, &mut ps),
                S_OK
            );
            assert!(!ps.is_null());

            // Canonical IUnknown across INamedPropertyStore, IInitializeWithFile, IAgileObject.
            let mut named: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(ps, &IID_INAMED_PROPERTY_STORE, &mut named),
                S_OK
            );
            let mut unk_n: *mut c_void = null_mut();
            assert_eq!(com_call_qi(named, &IID_IUnknown, &mut unk_n), S_OK);
            assert_eq!(unk_n, ps);
            com_call_release(unk_n);

            // INamedPropertyStore returns E_NOTIMPL and zeroes out-params.
            let mut nc: u32 = 99;
            assert_eq!(
                com_call_slot(named, 5, &mut nc as *mut u32 as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(nc, 0);
            com_call_release(named);

            let mut init: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ps, &IID_IINITIALIZE_WITH_FILE, &mut init), S_OK);
            let path = strings::to_wide_z(&format!(
                r"C:\windows\temp\volatile_test_{}.dat",
                std::process::id()
            ));
            // STGM_READWRITE (2).
            assert_eq!(com_call_slot(init, 3, path.as_ptr() as u64, 2, 0), S_OK);
            assert_eq!(
                com_call_slot(init, 3, path.as_ptr() as u64, 2, 0),
                HRESULT_ERROR_ALREADY_INITIALIZED
            );
            com_call_release(init);

            // GetCount == 0, GetAt == E_UNEXPECTED.
            let mut cnt: u32 = 7;
            assert_eq!(
                com_call_slot(ps, 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 0);
            let mut k_out = [0xFFu8; 20];
            assert_eq!(
                com_call_slot(ps, 4, 0, k_out.as_mut_ptr() as u64, 0),
                E_UNEXPECTED
            );
            assert_eq!(k_out, [0u8; 20]);

            // SetValue progress validation: completed > total rejected.
            let k_prog = pack_key(PKEY_STORAGE_PROVIDER_TRANSFER_PROGRESS);
            let mut bad_vec = [10u32, 5u32];
            let mut pv_bad = [0u8; 24];
            pv_bad
                .as_mut_ptr()
                .cast::<u16>()
                .write_unaligned(VT_VECTOR | VT_UI4);
            pv_bad.as_mut_ptr().add(8).cast::<u32>().write_unaligned(2);
            pv_bad
                .as_mut_ptr()
                .add(16)
                .cast::<*mut u32>()
                .write_unaligned(bad_vec.as_mut_ptr());
            assert_eq!(
                com_call_slot(ps, 6, k_prog.as_ptr() as u64, pv_bad.as_ptr() as u64, 0),
                E_INVALIDARG
            );

            // SetValue progress valid + UI status + Commit.
            let mut good_vec = [40u32, 100u32];
            pv_bad
                .as_mut_ptr()
                .add(16)
                .cast::<*mut u32>()
                .write_unaligned(good_vec.as_mut_ptr());
            assert_eq!(
                com_call_slot(ps, 6, k_prog.as_ptr() as u64, pv_bad.as_ptr() as u64, 0),
                S_OK
            );
            let k_stat = pack_key(PKEY_STORAGE_PROVIDER_UI_STATUS);
            let pv_stat = make_pv_u32(7);
            assert_eq!(
                com_call_slot(ps, 6, k_stat.as_ptr() as u64, pv_stat.as_ptr() as u64, 0),
                S_OK
            );
            // Unsupported key -> E_NOTIMPL.
            let k_other = pack_key(PKEY_CUSTOM);
            assert_eq!(
                com_call_slot(ps, 6, k_other.as_ptr() as u64, pv_stat.as_ptr() as u64, 0),
                E_NOTIMPL
            );
            assert_eq!(com_call_slot(ps, 7, 0, 0, 0), S_OK);
            com_call_release(ps);

            // Second store initialized read-only observes committed values and rejects Commit.
            let mut ps2: *mut c_void = null_mut();
            assert_eq!(
                CreateVolatilePropertyStore(&IID_IPROPERTY_STORE, &mut ps2),
                S_OK
            );
            let mut init2: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(ps2, &IID_IINITIALIZE_WITH_FILE, &mut init2),
                S_OK
            );
            assert_eq!(com_call_slot(init2, 3, path.as_ptr() as u64, 0, 0), S_OK);
            com_call_release(init2);

            let mut pv_got = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    ps2,
                    5,
                    k_prog.as_ptr() as u64,
                    pv_got.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                pv_got.as_ptr().cast::<u16>().read_unaligned(),
                VT_VECTOR | VT_UI8
            );
            assert_eq!(pv_got.as_ptr().add(8).cast::<u32>().read_unaligned(), 2);
            let elems = pv_got
                .as_ptr()
                .add(16)
                .cast::<*const u64>()
                .read_unaligned();
            assert_eq!(
                (elems.read_unaligned(), elems.add(1).read_unaligned()),
                (40, 100)
            );
            let _ = PropVariantClear(pv_got.as_mut_ptr());

            assert_eq!(
                com_call_slot(
                    ps2,
                    5,
                    k_stat.as_ptr() as u64,
                    pv_got.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(pv_got.as_ptr().cast::<u16>().read_unaligned(), VT_UI4);
            assert_eq!(pv_got.as_ptr().add(8).cast::<u32>().read_unaligned(), 7);
            assert_eq!(com_call_slot(ps2, 7, 0, 0, 0), STG_E_ACCESSDENIED);
            com_call_release(ps2);
        }
    }

    #[test]
    fn extrinsic_property_store_splits_innate_and_persists_on_commit() {
        unsafe {
            let mut ps: *mut c_void = null_mut();
            assert_eq!(
                CreateExtrinsicPropertyStore(&IID_IPROPERTY_STORE, &mut ps),
                S_OK
            );

            // Uninitialized GetValue returns E_UNEXPECTED; GetCount == 0.
            let k_reg = pack_key(PKEY_TITLE);
            let k_innate = pack_key(PKEY_ITEM_NAME_DISPLAY);
            let mut pv = [0u8; 24];
            assert_eq!(
                com_call_slot(ps, 5, k_reg.as_ptr() as u64, pv.as_mut_ptr() as u64, 0),
                E_UNEXPECTED
            );
            let mut cnt: u32 = 5;
            assert_eq!(
                com_call_slot(ps, 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 0);

            // Initialize STGM_READWRITE (2) + STGM_CREATE (0x1000).
            let path = strings::to_wide_z(&format!(
                r"C:\windows\temp\extrinsic_test_{}.dat",
                std::process::id()
            ));
            let mut init: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ps, &IID_IINITIALIZE_WITH_FILE, &mut init), S_OK);
            assert_eq!(
                com_call_slot(init, 3, path.as_ptr() as u64, 0x1002, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(init, 3, path.as_ptr() as u64, 2, 0),
                HRESULT_ERROR_ALREADY_INITIALIZED
            );
            com_call_release(init);

            let v1 = make_pv_u32(123);
            let v2 = make_pv_u32(456);
            assert_eq!(
                com_call_slot(ps, 6, k_reg.as_ptr() as u64, v1.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ps, 6, k_innate.as_ptr() as u64, v2.as_ptr() as u64, 0),
                S_OK
            );

            assert_eq!(
                com_call_slot(ps, 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 2);
            let mut k_at0 = [0u8; 20];
            let mut k_at1 = [0u8; 20];
            assert_eq!(com_call_slot(ps, 4, 0, k_at0.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(com_call_slot(ps, 4, 1, k_at1.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(
                com_call_slot(ps, 4, 2, k_at1.as_mut_ptr() as u64, 0),
                E_INVALIDARG
            );

            // Before Commit, another store initialized on same path sees 0 properties.
            let mut ps_pre: *mut c_void = null_mut();
            assert_eq!(
                CreateExtrinsicPropertyStore(&IID_IPROPERTY_STORE, &mut ps_pre),
                S_OK
            );
            let mut init_pre: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(ps_pre, &IID_IINITIALIZE_WITH_FILE, &mut init_pre),
                S_OK
            );
            assert_eq!(com_call_slot(init_pre, 3, path.as_ptr() as u64, 0, 0), S_OK);
            com_call_release(init_pre);
            let mut pre_cnt: u32 = 9;
            assert_eq!(
                com_call_slot(ps_pre, 3, &mut pre_cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(pre_cnt, 0);
            assert_eq!(com_call_slot(ps_pre, 7, 0, 0, 0), STG_E_ACCESSDENIED);
            com_call_release(ps_pre);

            // Commit and verify persistence in a fresh read-only instance.
            assert_eq!(com_call_slot(ps, 7, 0, 0, 0), S_OK);
            com_call_release(ps);

            let mut ps_post: *mut c_void = null_mut();
            assert_eq!(
                CreateExtrinsicPropertyStore(&IID_IPROPERTY_STORE, &mut ps_post),
                S_OK
            );
            let mut init_post: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(ps_post, &IID_IINITIALIZE_WITH_FILE, &mut init_post),
                S_OK
            );
            assert_eq!(
                com_call_slot(init_post, 3, path.as_ptr() as u64, 0, 0),
                S_OK
            );
            com_call_release(init_post);
            let mut post_cnt: u32 = 0;
            assert_eq!(
                com_call_slot(ps_post, 3, &mut post_cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(post_cnt, 2);
            assert_eq!(
                com_call_slot(ps_post, 5, k_reg.as_ptr() as u64, pv.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(pv.as_ptr().add(8).cast::<u32>().read_unaligned(), 123);
            assert_eq!(
                com_call_slot(
                    ps_post,
                    5,
                    k_innate.as_ptr() as u64,
                    pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(pv.as_ptr().add(8).cast::<u32>().read_unaligned(), 456);
            com_call_release(ps_post);
        }
    }
}
