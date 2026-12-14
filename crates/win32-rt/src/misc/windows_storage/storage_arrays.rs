//! Verified `windows.storage.dll` shell-item array, collection, enumerator,
//! selection-state, and free-threaded item container exports:
//! - `CShellItemArray_CreateInstance` (Win11 `#135`, RVA `0x2c66c0`)
//! - `CShellItemArrayWithCommonParent_CreateInstance` (Win11 `#134`, RVA `0xba0c0`)
//! - `CShellItemArrayAsCollection_CreateInstance` (Win11 `#132`, RVA `0xba630`)
//! - `CShellItemArrayAsVirtualizedObjectArray_CreateInstance` (Win11 `#133`, RVA `0x346790`)
//! - `CreateItemArrayFromObjectArray` (Win11 `#156`, RVA `0x1fe320`)
//! - `CreateItemArrayFromItemStore` (Win11 `#155`, RVA `0x4cd1c0`)
//! - `CFreeThreadedItemContainer_CreateInstance` (Win11 `#118`, RVA `0x57bd0`)
//! - `EnumShellItemsFromEnumFullIdList` (Win11 `#195`, RVA `0x4cd270`)
//! - `GetSelectionStateFromItemArray` (Win11 `#226`, RVA `0x309260`)
//! - `CShellItem_CreateInstance` (Win11 `#136`, RVA `0x5ba30`)
//!
//! All 10 exports are named-only (`-`) stubs in Wine 12 `windows.storage.spec`
//! (`db/wine12_exports.tsv`). ABI, CLSIDs, QITABs, vtable layouts, and return
//! codes were verified read-only against Microsoft public PDB symbols and x64
//! `windows.storage.dll` disassembly (`llvm-objdump -d`).

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_slot, com_call_slot_raw, guid, read_guid,
    register_vtable_once, write_guid, write_null_out, BHID_SFObject, CLSID_ShellItem, ComPtr, Guid,
    IID_IMarshal, IID_IPersist, IID_IPersistIDList, IID_IShellItem, IID_IShellItem2, IID_IUnknown,
};
use crate::misc::ole32::CoCreateFreeThreadedMarshaler;
use crate::misc::shell32;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE,
    S_OK,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const MAX_ARRAY_ITEMS: usize = 65_536;

// Verified CLSIDs from windows.storage.dll .rdata & Windows.Storage.pdb.
const CLSID_SHELL_ITEM_ARRAY: Guid = guid("26671179-2ec2-42bf-93d3-64108589cad5");
const CLSID_SHELL_ITEM_ARRAY_WITH_COMMON_PARENT: Guid =
    guid("b77b1cbf-e827-44a9-a33a-6ccfeeaa142a");
const CLSID_SHELL_ITEM_ARRAY_AS_COLLECTION: Guid = guid("cdc82860-468d-4d4e-b7e7-c298ff23ab2c");
const CLSID_SHELL_ITEM_ARRAY_AS_VIRTUALIZED_OBJECT_ARRAY: Guid =
    guid("f6166dad-d3be-4ebd-8419-9b5ead8d0ec7");
const CLSID_FREE_THREADED_ITEM_CONTAINER: Guid = guid("11d162b6-1cea-4b4a-8037-2518ecd6554b");

// Verified IIDs / BHIDs from windows.storage.dll QITABs & .rdata.
const IID_ISHELL_ITEM_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const IID_IENUM_SHELL_ITEMS: Guid = guid("70629033-e363-4a28-a567-0db78006e6d7");
const IID_IOBJECT_ARRAY: Guid = guid("92ca9dcd-5622-4bba-a805-5e9f541bd8c9");
const IID_IOBJECT_COLLECTION: Guid = guid("5632b1a4-e38a-400a-928a-d4cd63230295");
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");
const IID_ISHELL_ITEM_ARRAY_INITIALIZE: Guid = guid("a0130b58-3d96-405c-8ea0-e8e43db3ab6d");
const IID_IOBJECT_ARRAY_PRIV: Guid = guid("d4c5a1a7-e152-4a59-b3f6-0190a5a6d385");
const IID_IITEM_DEVIRTUALIZER_PRIV: Guid = guid("0a4fa434-9f9b-4243-80ec-6128f82ff875");
const IID_IFREE_THREADED_ITEM_CONTAINER: Guid = guid("0c904b4a-164a-4d81-92d9-a5fc866f7fb8");
const IID_IINITIALIZE_WITH_ITEM: Guid = guid("7f73be3f-fb79-493c-a6c7-7ee14e245841");
const IID_IOBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_ICHILD_ID: Guid = guid("c412bf5b-91ea-4904-b34a-855504fbbf0b");
const IID_IITEM: Guid = guid("aecc1438-059c-44ad-a2b4-e87f4d3a4987");
const BHID_CHILD_ID: Guid = guid("72644aad-d4d2-4650-bbde-da34185cd001");
const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");

// Selection states verified from GetSelectionStateFromItemArray (0x180309260..0x180309306).
const SELECTION_STATE_NONE: u32 = 2;
const SELECTION_STATE_SINGLE_ITEM: u32 = 3;
const SELECTION_STATE_SINGLE_FOLDER: u32 = 4;
const SELECTION_STATE_MULTIPLE: u32 = 5;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_STREAM: u32 = 0x0040_0000;
const SIATTRIBFLAGS_AND: u32 = 1;

// ---------------------------------------------------------------------------
// Pointer & guest COM interface validation helpers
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

unsafe fn prepare_out_ptr<T>(ppv: *mut *mut T) -> Result<(), HRESULT> {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return Err(E_POINTER);
    }
    write_null_out(ppv);
    Ok(())
}

unsafe fn read_guid_checked(riid: *const Guid) -> Option<Guid> {
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return None;
    }
    read_guid(riid)
}

unsafe fn resolve_child_id_item(psf: *mut c_void, child_id: &ComPtr) -> Result<ComPtr, HRESULT> {
    if !readable_iface(child_id.as_ptr(), 4) {
        return Err(E_INVALIDARG);
    }
    let raw_pidl = com_call_slot_raw(child_id.as_ptr(), 3, &[]).unwrap_or(0) as *const u8;
    if raw_pidl.is_null() || !shell32::accessible(raw_pidl, 2, false) {
        return Err(E_INVALIDARG);
    }
    let mut item: *mut c_void = null_mut();
    let hr = shell32::SHCreateItemWithParent(
        null(),
        psf,
        raw_pidl,
        IID_IShellItem.to_bytes().as_ptr(),
        &mut item,
    );
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(item).ok_or(E_FAIL)
}

// ---------------------------------------------------------------------------
// `CShellItemArray` (`IShellItemArray`, `IObjectCollection`/`IObjectArray`,
// `IPersist`/`IPersistStream`, `IObjectArrayPriv`, `IShellItemArrayInitialize`,
// `IItemDevirtualizerPriv`)
// ---------------------------------------------------------------------------

enum ArrayBacking {
    Empty,
    Collection(Vec<Arc<ComPtr>>),
    CommonParent {
        _folder: Option<Arc<ComPtr>>,
        items: Arc<Vec<Arc<ComPtr>>>,
    },
    Virtualized {
        _folder: Option<Arc<ComPtr>>,
        array: Arc<ComPtr>,
    },
}

enum ArraySnapshot {
    Direct(Vec<Arc<ComPtr>>),
    Virtualized(Arc<ComPtr>),
}

#[repr(C)]
struct ShellItemArrayObj {
    vtbl_array: *const usize, // offset 0: IUnknown / IShellItemArray (10 slots)
    vtbl_collection: *const usize, // IObjectArray / IObjectCollection (9 slots)
    vtbl_persist: *const usize, // IPersist / IPersistStream (8 slots)
    vtbl_priv: *const usize,  // IObjectArrayPriv (4 slots)
    vtbl_init: *const usize,  // IShellItemArrayInitialize (4 slots)
    vtbl_devirt: *const usize, // IItemDevirtualizerPriv (4 slots)
    refs: AtomicU32,
    clsid: Guid,
    backing: Mutex<ArrayBacking>,
}

static SIA_ARRAY_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static SIA_COLLECTION_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static SIA_PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static SIA_PRIV_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static SIA_INIT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static SIA_DEVIRT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn sia_from_collection(p: *mut c_void) -> *mut ShellItemArrayObj {
    (p as *mut u8).sub(std::mem::offset_of!(ShellItemArrayObj, vtbl_collection))
        as *mut ShellItemArrayObj
}
unsafe fn sia_from_persist(p: *mut c_void) -> *mut ShellItemArrayObj {
    (p as *mut u8).sub(std::mem::offset_of!(ShellItemArrayObj, vtbl_persist))
        as *mut ShellItemArrayObj
}
unsafe fn sia_from_priv(p: *mut c_void) -> *mut ShellItemArrayObj {
    (p as *mut u8).sub(std::mem::offset_of!(ShellItemArrayObj, vtbl_priv)) as *mut ShellItemArrayObj
}
unsafe fn sia_from_init(p: *mut c_void) -> *mut ShellItemArrayObj {
    (p as *mut u8).sub(std::mem::offset_of!(ShellItemArrayObj, vtbl_init)) as *mut ShellItemArrayObj
}
unsafe fn sia_from_devirt(p: *mut c_void) -> *mut ShellItemArrayObj {
    (p as *mut u8).sub(std::mem::offset_of!(ShellItemArrayObj, vtbl_devirt))
        as *mut ShellItemArrayObj
}

unsafe extern "win64" fn sia_qi(
    this: *mut ShellItemArrayObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let iface = if iid == IID_IUnknown || iid == IID_ISHELL_ITEM_ARRAY {
        this as *mut c_void
    } else if iid == IID_IOBJECT_ARRAY || iid == IID_IOBJECT_COLLECTION {
        std::ptr::addr_of_mut!((*this).vtbl_collection) as *mut c_void
    } else if iid == IID_IPersist || iid == IID_IPERSIST_STREAM {
        std::ptr::addr_of_mut!((*this).vtbl_persist) as *mut c_void
    } else if iid == IID_IOBJECT_ARRAY_PRIV {
        std::ptr::addr_of_mut!((*this).vtbl_priv) as *mut c_void
    } else if iid == IID_ISHELL_ITEM_ARRAY_INITIALIZE {
        std::ptr::addr_of_mut!((*this).vtbl_init) as *mut c_void
    } else if iid == IID_IITEM_DEVIRTUALIZER_PRIV {
        std::ptr::addr_of_mut!((*this).vtbl_devirt) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    sia_add_ref(this);
    ppv.write_unaligned(iface);
    S_OK
}

unsafe extern "win64" fn sia_add_ref(this: *mut ShellItemArrayObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sia_release(this: *mut ShellItemArrayObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn sia_snapshot(this: *mut ShellItemArrayObj) -> ArraySnapshot {
    let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
    match &*guard {
        ArrayBacking::Empty => ArraySnapshot::Direct(Vec::new()),
        ArrayBacking::Collection(v) => ArraySnapshot::Direct(v.clone()),
        ArrayBacking::CommonParent { items, .. } => ArraySnapshot::Direct((**items).clone()),
        ArrayBacking::Virtualized { array, .. } => ArraySnapshot::Virtualized(Arc::clone(array)),
    }
}

unsafe fn sia_count_inner(this: *mut ShellItemArrayObj, estimated: bool) -> Result<u32, HRESULT> {
    let virt = {
        let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ArrayBacking::Empty => return Ok(0),
            ArrayBacking::Collection(v) => return Ok(v.len() as u32),
            ArrayBacking::CommonParent { items, .. } => return Ok(items.len() as u32),
            ArrayBacking::Virtualized { array, .. } => Arc::clone(array),
        }
    };
    if estimated {
        if let Ok(priv_arr) = virt.query_interface(&IID_IOBJECT_ARRAY_PRIV) {
            if readable_iface(priv_arr.as_ptr(), 4) {
                let mut est = 0u32;
                let hr = com_call_slot(priv_arr.as_ptr(), 3, &mut est as *mut u32 as u64, 0, 0);
                if hr >= 0 {
                    return Ok(est);
                }
            }
        }
    }
    if !readable_iface(virt.as_ptr(), 4) {
        return Err(E_FAIL);
    }
    let mut count = 0u32;
    let hr = com_call_slot(virt.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(count)
    }
}

unsafe fn sia_get_at_inner(
    this: *mut ShellItemArrayObj,
    index: u32,
    iid: &Guid,
) -> Result<*mut c_void, HRESULT> {
    let entry = {
        let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ArrayBacking::Empty => return Err(E_FAIL),
            ArrayBacking::Collection(v) => v.get(index as usize).cloned().map(Ok),
            ArrayBacking::CommonParent { items, .. } => items.get(index as usize).cloned().map(Ok),
            ArrayBacking::Virtualized { array, .. } => Some(Err(Arc::clone(array))),
        }
    };
    match entry {
        None => Err(E_FAIL),
        Some(Ok(item)) => {
            let mut local: *mut c_void = null_mut();
            let hr = com_call_qi(item.as_ptr(), iid, &mut local);
            if hr < 0 {
                Err(hr)
            } else if local.is_null() {
                Err(E_NOINTERFACE)
            } else {
                Ok(local)
            }
        }
        Some(Err(virt)) => {
            if !readable_iface(virt.as_ptr(), 5) {
                return Err(E_FAIL);
            }
            let mut local: *mut c_void = null_mut();
            let hr = com_call_slot(
                virt.as_ptr(),
                4,
                index as u64,
                iid as *const Guid as u64,
                &mut local as *mut *mut c_void as u64,
            );
            if hr < 0 {
                Err(hr)
            } else if local.is_null() {
                Err(E_FAIL)
            } else {
                Ok(local)
            }
        }
    }
}

// --- IShellItemArray methods (slots 3..=9) ---

unsafe extern "win64" fn sia_bind_to_handler(
    this: *mut ShellItemArrayObj,
    pbc: *mut c_void,
    bhid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let (Some(req_bhid), Some(req_iid)) = (read_guid_checked(bhid), read_guid_checked(riid)) else {
        return E_POINTER;
    };
    let count = match sia_count_inner(this, false) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if count != 1 {
        return E_NOTIMPL;
    }
    let item_raw = match sia_get_at_inner(this, 0, &IID_IShellItem) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(item) = ComPtr::from_raw(item_raw) else {
        return E_FAIL;
    };
    let mut local: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        item.as_ptr(),
        3,
        &[
            pbc as u64,
            &req_bhid as *const Guid as u64,
            &req_iid as *const Guid as u64,
            &mut local as *mut *mut c_void as u64,
        ],
    )
    .map_or(E_NOINTERFACE, |v| v as HRESULT);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe fn sia_single_item_property(
    this: *mut ShellItemArrayObj,
    slot: usize,
    arg: u64,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let count = match sia_count_inner(this, false) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if count != 1 {
        return E_NOTIMPL;
    }
    let item_raw = match sia_get_at_inner(this, 0, &IID_IShellItem2) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(item2) = ComPtr::from_raw(item_raw) else {
        return E_NOINTERFACE;
    };
    let mut local: *mut c_void = null_mut();
    let hr = com_call_slot(
        item2.as_ptr(),
        slot,
        arg,
        &iid as *const Guid as u64,
        &mut local as *mut *mut c_void as u64,
    );
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn sia_get_property_store(
    this: *mut ShellItemArrayObj,
    flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sia_single_item_property(this, 8, flags as u64, riid, ppv)
}

unsafe extern "win64" fn sia_get_property_description_list(
    this: *mut ShellItemArrayObj,
    key: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if key.is_null() || !shell32::accessible(key, 20, false) {
        return E_POINTER;
    }
    sia_single_item_property(this, 11, key as u64, riid, ppv)
}

unsafe extern "win64" fn sia_get_attributes(
    this: *mut ShellItemArrayObj,
    attrib_flags: u32,
    sfgao_mask: u32,
    psfgao_attribs: *mut u32,
) -> HRESULT {
    if psfgao_attribs.is_null() || !shell32::accessible(psfgao_attribs, 1, true) {
        return E_POINTER;
    }
    psfgao_attribs.write_unaligned(0);
    // Verified at 0x1801ff036..0x1801ff0ad: low 2 bits must be 1 (AND), 2 (OR), or 3 (APPCOMPAT).
    let mode = attrib_flags & 3;
    if mode == 0 {
        return E_INVALIDARG;
    }

    let snapshot = sia_snapshot(this);
    let mut combined = 0u32;
    let mut seen = false;

    match snapshot {
        ArraySnapshot::Direct(items) => {
            for item in &items {
                if !readable_iface(item.as_ptr(), 7) {
                    return E_FAIL;
                }
                let mut attr = 0u32;
                let hr = com_call_slot(
                    item.as_ptr(),
                    6,
                    sfgao_mask as u64,
                    &mut attr as *mut u32 as u64,
                    0,
                );
                if hr < 0 {
                    return hr;
                }
                attr &= sfgao_mask;
                if !seen {
                    combined = attr;
                    seen = true;
                } else if mode == 2 {
                    combined |= attr;
                } else {
                    combined &= attr;
                }
            }
        }
        ArraySnapshot::Virtualized(virt) => {
            if !readable_iface(virt.as_ptr(), 5) {
                return E_FAIL;
            }
            let mut total = 0u32;
            let hr = com_call_slot(virt.as_ptr(), 3, &mut total as *mut u32 as u64, 0, 0);
            if hr < 0 {
                return hr;
            }
            let limit = (total as usize).min(MAX_ARRAY_ITEMS);
            for i in 0..limit {
                let mut raw: *mut c_void = null_mut();
                let hr = com_call_slot(
                    virt.as_ptr(),
                    4,
                    i as u64,
                    &IID_IShellItem as *const Guid as u64,
                    &mut raw as *mut *mut c_void as u64,
                );
                if hr < 0 {
                    return hr;
                }
                let Some(item) = ComPtr::from_raw(raw) else {
                    return E_FAIL;
                };
                if !readable_iface(item.as_ptr(), 7) {
                    return E_FAIL;
                }
                let mut attr = 0u32;
                let hr = com_call_slot(
                    item.as_ptr(),
                    6,
                    sfgao_mask as u64,
                    &mut attr as *mut u32 as u64,
                    0,
                );
                if hr < 0 {
                    return hr;
                }
                attr &= sfgao_mask;
                if !seen {
                    combined = attr;
                    seen = true;
                } else if mode == 2 {
                    combined |= attr;
                } else {
                    combined &= attr;
                }
            }
        }
    }

    psfgao_attribs.write_unaligned(combined);
    if combined == sfgao_mask {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sia_get_count(this: *mut ShellItemArrayObj, out: *mut u32) -> HRESULT {
    if out.is_null() || !shell32::accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match sia_count_inner(this, false) {
        Ok(c) => {
            out.write_unaligned(c);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sia_get_item_at(
    this: *mut ShellItemArrayObj,
    index: u32,
    ppsi: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsi) {
        return hr;
    }
    match sia_get_at_inner(this, index, &IID_IShellItem) {
        Ok(item) => {
            ppsi.write_unaligned(item);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sia_enum_items(
    this: *mut ShellItemArrayObj,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    let source = match sia_snapshot(this) {
        ArraySnapshot::Direct(v) => ArrayEnumSource::Snapshot(Arc::new(v)),
        ArraySnapshot::Virtualized(arr) => ArrayEnumSource::Virtualized(arr),
    };
    ppenum.write_unaligned(new_array_enum(source, 0));
    S_OK
}

// --- IObjectArray / IObjectCollection secondary vtable ---

unsafe extern "win64" fn sia_col_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sia_qi(sia_from_collection(p), riid, ppv)
}
unsafe extern "win64" fn sia_col_add_ref(p: *mut c_void) -> u32 {
    sia_add_ref(sia_from_collection(p))
}
unsafe extern "win64" fn sia_col_release(p: *mut c_void) -> u32 {
    sia_release(sia_from_collection(p))
}
unsafe extern "win64" fn sia_col_get_count(p: *mut c_void, out: *mut u32) -> HRESULT {
    sia_get_count(sia_from_collection(p), out)
}
unsafe extern "win64" fn sia_col_get_at(
    p: *mut c_void,
    index: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    match sia_get_at_inner(sia_from_collection(p), index, &iid) {
        Ok(obj) => {
            ppv.write_unaligned(obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn sia_add_object_inner(this: *mut ShellItemArrayObj, punk: *mut c_void) -> HRESULT {
    if punk.is_null() || !readable_iface(punk, 3) {
        return E_INVALIDARG;
    }
    {
        let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ArrayBacking::Empty | ArrayBacking::Collection(_) => {}
            ArrayBacking::CommonParent { .. } | ArrayBacking::Virtualized { .. } => {
                return E_UNEXPECTED;
            }
        }
    }
    // Verified at 0x1800cc1c0: AddObject queries punk for IID_IShellItem outside the lock.
    let mut raw_item: *mut c_void = null_mut();
    let hr = com_call_qi(punk, &IID_IShellItem, &mut raw_item);
    if hr < 0 {
        return hr;
    }
    let Some(item) = ComPtr::from_raw(raw_item) else {
        return E_NOINTERFACE;
    };
    let item = Arc::new(item);

    let rejected: Option<Arc<ComPtr>>;
    let res = {
        let mut guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *guard {
            ArrayBacking::Empty => {
                *guard = ArrayBacking::Collection(vec![item]);
                rejected = None;
                S_OK
            }
            ArrayBacking::Collection(vec) => {
                if vec.len() >= MAX_ARRAY_ITEMS {
                    rejected = Some(item);
                    E_OUTOFMEMORY
                } else {
                    vec.push(item);
                    rejected = None;
                    S_OK
                }
            }
            ArrayBacking::CommonParent { .. } | ArrayBacking::Virtualized { .. } => {
                rejected = Some(item);
                E_UNEXPECTED
            }
        }
    };
    drop(rejected);
    res
}

unsafe extern "win64" fn sia_col_add_object(p: *mut c_void, punk: *mut c_void) -> HRESULT {
    sia_add_object_inner(sia_from_collection(p), punk)
}

unsafe extern "win64" fn sia_col_add_from_array(p: *mut c_void, poa_src: *mut c_void) -> HRESULT {
    if poa_src.is_null() || !readable_iface(poa_src, 5) {
        return E_INVALIDARG;
    }
    let Some(src) = ComPtr::retain(poa_src) else {
        return E_INVALIDARG;
    };
    let this = sia_from_collection(p);
    let mut count = 0u32;
    let hr = com_call_slot(src.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if count as usize > MAX_ARRAY_ITEMS {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        let mut raw_item: *mut c_void = null_mut();
        let hr = com_call_slot(
            src.as_ptr(),
            4,
            i as u64,
            &IID_IShellItem as *const Guid as u64,
            &mut raw_item as *mut *mut c_void as u64,
        );
        if hr < 0 {
            return hr;
        }
        let Some(item) = ComPtr::from_raw(raw_item) else {
            return E_FAIL;
        };
        let hr = sia_add_object_inner(this, item.as_ptr());
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

// Verified at 0x180339440: CShellItemArray::RemoveObjectAt and Clear both return E_NOTIMPL.
unsafe extern "win64" fn sia_col_remove_object_at(_p: *mut c_void, _index: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn sia_col_clear(_p: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// --- IPersist / IPersistStream secondary vtable ---

unsafe extern "win64" fn sia_persist_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sia_qi(sia_from_persist(p), riid, ppv)
}
unsafe extern "win64" fn sia_persist_add_ref(p: *mut c_void) -> u32 {
    sia_add_ref(sia_from_persist(p))
}
unsafe extern "win64" fn sia_persist_release(p: *mut c_void) -> u32 {
    sia_release(sia_from_persist(p))
}

/// Verified against `CShellItemArray::GetClassID` (`0x1801fec40..0x1801fed26`):
/// - Uninitialized array reports `CLSID_ShellItemArray`.
/// - Initialized array with an explicit CLSID reports that CLSID.
/// - Initialized array constructed with `GUID_NULL` reports
///   `CLSID_ShellItemArrayWithCommonParent` for common-parent arrays or
///   `CLSID_ShellItemArrayAsCollection` otherwise.
unsafe extern "win64" fn sia_persist_get_class_id(p: *mut c_void, out: *mut Guid) -> HRESULT {
    if out.is_null() || !shell32::accessible(out, 1, true) {
        return E_POINTER;
    }
    let this = sia_from_persist(p);
    let clsid = {
        let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ArrayBacking::Empty => CLSID_SHELL_ITEM_ARRAY,
            ArrayBacking::CommonParent { .. } => {
                if (*this).clsid != Guid::ZERO {
                    (*this).clsid
                } else {
                    CLSID_SHELL_ITEM_ARRAY_WITH_COMMON_PARENT
                }
            }
            ArrayBacking::Collection(_) | ArrayBacking::Virtualized { .. } => {
                if (*this).clsid != Guid::ZERO {
                    (*this).clsid
                } else {
                    CLSID_SHELL_ITEM_ARRAY_AS_COLLECTION
                }
            }
        }
    };
    write_guid(out, clsid);
    S_OK
}

// Verified at 0x1802a3dd0: CShellItemArray::IsDirty returns S_FALSE (1).
unsafe extern "win64" fn sia_persist_is_dirty(_p: *mut c_void) -> HRESULT {
    S_FALSE
}
unsafe extern "win64" fn sia_persist_load(_p: *mut c_void, _pstm: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn sia_persist_save(
    _p: *mut c_void,
    _pstm: *mut c_void,
    _clear_dirty: i32,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn sia_persist_get_size_max(_p: *mut c_void, pcb: *mut u64) -> HRESULT {
    if pcb.is_null() || !shell32::accessible(pcb, 1, true) {
        return E_POINTER;
    }
    pcb.write_unaligned(0);
    E_NOTIMPL
}

// --- IObjectArrayPriv secondary vtable ---

unsafe extern "win64" fn sia_priv_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sia_qi(sia_from_priv(p), riid, ppv)
}
unsafe extern "win64" fn sia_priv_add_ref(p: *mut c_void) -> u32 {
    sia_add_ref(sia_from_priv(p))
}
unsafe extern "win64" fn sia_priv_release(p: *mut c_void) -> u32 {
    sia_release(sia_from_priv(p))
}
unsafe extern "win64" fn sia_priv_get_estimated_count(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() || !shell32::accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match sia_count_inner(sia_from_priv(p), true) {
        Ok(c) => {
            out.write_unaligned(c);
            S_OK
        }
        Err(hr) => hr,
    }
}

// --- IShellItemArrayInitialize secondary vtable ---

unsafe extern "win64" fn sia_init_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sia_qi(sia_from_init(p), riid, ppv)
}
unsafe extern "win64" fn sia_init_add_ref(p: *mut c_void) -> u32 {
    sia_add_ref(sia_from_init(p))
}
unsafe extern "win64" fn sia_init_release(p: *mut c_void) -> u32 {
    sia_release(sia_from_init(p))
}

/// Verified against `CShellItemArray::InitializeWithObjectArray` (`0x1804cb7c0`):
/// fails with `E_UNEXPECTED` if already initialized, otherwise binds to the
/// caller-supplied virtualized `IObjectArray` (and optional `IShellFolder`).
unsafe extern "win64" fn sia_init_with_object_array(
    p: *mut c_void,
    psf: *mut c_void,
    poa: *mut c_void,
) -> HRESULT {
    if poa.is_null() || !readable_iface(poa, 5) {
        return E_INVALIDARG;
    }
    if !psf.is_null() && !readable_iface(psf, 3) {
        return E_INVALIDARG;
    }
    let this = sia_from_init(p);
    {
        let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*guard, ArrayBacking::Empty) {
            return E_UNEXPECTED;
        }
    }
    let Some(arr) = ComPtr::retain(poa) else {
        return E_INVALIDARG;
    };
    let folder = ComPtr::retain(psf).map(Arc::new);
    let arr = Arc::new(arr);

    let mut drop_later: Option<(Option<Arc<ComPtr>>, Arc<ComPtr>)> = None;
    let res = {
        let mut guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*guard, ArrayBacking::Empty) {
            *guard = ArrayBacking::Virtualized {
                _folder: folder,
                array: arr,
            };
            S_OK
        } else {
            drop_later = Some((folder, arr));
            E_UNEXPECTED
        }
    };
    drop(drop_later);
    res
}

// --- IItemDevirtualizerPriv secondary vtable ---

unsafe extern "win64" fn sia_devirt_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sia_qi(sia_from_devirt(p), riid, ppv)
}
unsafe extern "win64" fn sia_devirt_add_ref(p: *mut c_void) -> u32 {
    sia_add_ref(sia_from_devirt(p))
}
unsafe extern "win64" fn sia_devirt_release(p: *mut c_void) -> u32 {
    sia_release(sia_from_devirt(p))
}
unsafe extern "win64" fn sia_devirt_get_elapsed_time(p: *mut c_void, out_ms: *mut u32) -> HRESULT {
    if out_ms.is_null() || !shell32::accessible(out_ms, 1, true) {
        return E_POINTER;
    }
    out_ms.write_unaligned(0);
    let this = sia_from_devirt(p);
    let virt = {
        let guard = (*this).backing.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ArrayBacking::Virtualized { array, .. } => Some(Arc::clone(array)),
            _ => None,
        }
    };
    let Some(arr) = virt else {
        return E_FAIL;
    };
    let Ok(devirt) = arr.query_interface(&IID_IITEM_DEVIRTUALIZER_PRIV) else {
        return E_FAIL;
    };
    if !readable_iface(devirt.as_ptr(), 4) {
        return E_FAIL;
    }
    let mut ms = 0u32;
    let hr = com_call_slot(devirt.as_ptr(), 3, &mut ms as *mut u32 as u64, 0, 0);
    if hr >= 0 {
        out_ms.write_unaligned(ms);
    }
    hr
}

fn new_shell_item_array_obj(clsid: Guid, backing: ArrayBacking) -> *mut ShellItemArrayObj {
    let vtbl_array = register_vtable_once(&SIA_ARRAY_VTBL, || {
        [
            sia_qi as *const () as usize,
            sia_add_ref as *const () as usize,
            sia_release as *const () as usize,
            sia_bind_to_handler as *const () as usize,
            sia_get_property_store as *const () as usize,
            sia_get_property_description_list as *const () as usize,
            sia_get_attributes as *const () as usize,
            sia_get_count as *const () as usize,
            sia_get_item_at as *const () as usize,
            sia_enum_items as *const () as usize,
        ]
    });
    let vtbl_collection = register_vtable_once(&SIA_COLLECTION_VTBL, || {
        [
            sia_col_qi as *const () as usize,
            sia_col_add_ref as *const () as usize,
            sia_col_release as *const () as usize,
            sia_col_get_count as *const () as usize,
            sia_col_get_at as *const () as usize,
            sia_col_add_object as *const () as usize,
            sia_col_add_from_array as *const () as usize,
            sia_col_remove_object_at as *const () as usize,
            sia_col_clear as *const () as usize,
        ]
    });
    let vtbl_persist = register_vtable_once(&SIA_PERSIST_VTBL, || {
        [
            sia_persist_qi as *const () as usize,
            sia_persist_add_ref as *const () as usize,
            sia_persist_release as *const () as usize,
            sia_persist_get_class_id as *const () as usize,
            sia_persist_is_dirty as *const () as usize,
            sia_persist_load as *const () as usize,
            sia_persist_save as *const () as usize,
            sia_persist_get_size_max as *const () as usize,
        ]
    });
    let vtbl_priv = register_vtable_once(&SIA_PRIV_VTBL, || {
        [
            sia_priv_qi as *const () as usize,
            sia_priv_add_ref as *const () as usize,
            sia_priv_release as *const () as usize,
            sia_priv_get_estimated_count as *const () as usize,
        ]
    });
    let vtbl_init = register_vtable_once(&SIA_INIT_VTBL, || {
        [
            sia_init_qi as *const () as usize,
            sia_init_add_ref as *const () as usize,
            sia_init_release as *const () as usize,
            sia_init_with_object_array as *const () as usize,
        ]
    });
    let vtbl_devirt = register_vtable_once(&SIA_DEVIRT_VTBL, || {
        [
            sia_devirt_qi as *const () as usize,
            sia_devirt_add_ref as *const () as usize,
            sia_devirt_release as *const () as usize,
            sia_devirt_get_elapsed_time as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(ShellItemArrayObj {
        vtbl_array,
        vtbl_collection,
        vtbl_persist,
        vtbl_priv,
        vtbl_init,
        vtbl_devirt,
        refs: AtomicU32::new(1),
        clsid,
        backing: Mutex::new(backing),
    }))
}

unsafe fn create_shell_item_array_instance(
    clsid: Guid,
    backing: ArrayBacking,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = new_shell_item_array_obj(clsid, backing);
    let hr = sia_qi(obj, &iid, ppv);
    sia_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// `IEnumShellItems` for `CShellItemArray::EnumItems`
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum ArrayEnumSource {
    Snapshot(Arc<Vec<Arc<ComPtr>>>),
    Virtualized(Arc<ComPtr>),
}

#[repr(C)]
struct ArrayEnumObj {
    vtbl: *const usize,
    refs: AtomicU32,
    source: ArrayEnumSource,
    pos: Mutex<usize>,
}

static ARRAY_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn array_enum_qi(
    this: *mut ArrayEnumObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IENUM_SHELL_ITEMS {
        array_enum_add_ref(this);
        ppv.write_unaligned(this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn array_enum_add_ref(this: *mut ArrayEnumObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn array_enum_release(this: *mut ArrayEnumObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn array_enum_next(
    this: *mut ArrayEnumObj,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        if !shell32::accessible(pcelt_fetched, 1, true) {
            return E_POINTER;
        }
        pcelt_fetched.write_unaligned(0);
    } else if celt != 1 {
        return E_INVALIDARG;
    }
    if celt == 0 {
        return S_OK;
    }
    let requested = celt as usize;
    if requested > MAX_ARRAY_ITEMS {
        return E_OUTOFMEMORY;
    }
    if rgelt.is_null() || !shell32::accessible(rgelt, requested, true) {
        return E_POINTER;
    }
    for i in 0..requested {
        rgelt.add(i).write_unaligned(null_mut());
    }

    match &(*this).source {
        ArrayEnumSource::Snapshot(items) => {
            let batch: Vec<Arc<ComPtr>> = {
                let mut pos = (*this).pos.lock().unwrap_or_else(|e| e.into_inner());
                let start = *pos;
                let end = items.len().min(start.saturating_add(requested));
                *pos = end;
                items[start..end].to_vec()
            };
            for (i, item) in batch.iter().enumerate() {
                com_call_add_ref(item.as_ptr());
                rgelt.add(i).write_unaligned(item.as_ptr());
            }
            if !pcelt_fetched.is_null() {
                pcelt_fetched.write_unaligned(batch.len() as u32);
            }
            if batch.len() == requested {
                S_OK
            } else {
                S_FALSE
            }
        }
        ArrayEnumSource::Virtualized(arr) => {
            if !readable_iface(arr.as_ptr(), 5) {
                return E_FAIL;
            }
            let start = *(*this).pos.lock().unwrap_or_else(|e| e.into_inner());
            let mut total = 0u32;
            let hr = com_call_slot(arr.as_ptr(), 3, &mut total as *mut u32 as u64, 0, 0);
            if hr < 0 {
                return hr;
            }
            let avail = (total as usize).saturating_sub(start).min(requested);
            let mut fetched = Vec::with_capacity(avail);
            for i in 0..avail {
                let mut raw: *mut c_void = null_mut();
                let hr = com_call_slot(
                    arr.as_ptr(),
                    4,
                    (start + i) as u64,
                    &IID_IShellItem as *const Guid as u64,
                    &mut raw as *mut *mut c_void as u64,
                );
                if hr < 0 {
                    return hr;
                }
                let Some(item) = ComPtr::from_raw(raw) else {
                    return E_FAIL;
                };
                fetched.push(item);
            }
            let n = fetched.len();
            {
                let mut pos = (*this).pos.lock().unwrap_or_else(|e| e.into_inner());
                *pos = start.saturating_add(n);
            }
            for (i, item) in fetched.into_iter().enumerate() {
                rgelt.add(i).write_unaligned(item.into_raw());
            }
            if !pcelt_fetched.is_null() {
                pcelt_fetched.write_unaligned(n as u32);
            }
            if n == requested {
                S_OK
            } else {
                S_FALSE
            }
        }
    }
}

unsafe extern "win64" fn array_enum_skip(this: *mut ArrayEnumObj, celt: u32) -> HRESULT {
    match &(*this).source {
        ArrayEnumSource::Snapshot(items) => {
            let mut pos = (*this).pos.lock().unwrap_or_else(|e| e.into_inner());
            let target = pos.saturating_add(celt as usize);
            if target <= items.len() {
                *pos = target;
                S_OK
            } else {
                *pos = items.len();
                S_FALSE
            }
        }
        ArrayEnumSource::Virtualized(arr) => {
            if !readable_iface(arr.as_ptr(), 4) {
                return E_FAIL;
            }
            let mut total = 0u32;
            let hr = com_call_slot(arr.as_ptr(), 3, &mut total as *mut u32 as u64, 0, 0);
            if hr < 0 {
                return hr;
            }
            let len = total as usize;
            let mut pos = (*this).pos.lock().unwrap_or_else(|e| e.into_inner());
            let target = pos.saturating_add(celt as usize);
            if target <= len {
                *pos = target;
                S_OK
            } else {
                *pos = len;
                S_FALSE
            }
        }
    }
}

unsafe extern "win64" fn array_enum_reset(this: *mut ArrayEnumObj) -> HRESULT {
    *(*this).pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn array_enum_clone(
    this: *mut ArrayEnumObj,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    let pos = *(*this).pos.lock().unwrap_or_else(|e| e.into_inner());
    ppenum.write_unaligned(new_array_enum((*this).source.clone(), pos));
    S_OK
}

fn new_array_enum(source: ArrayEnumSource, pos: usize) -> *mut c_void {
    let vtbl = register_vtable_once(&ARRAY_ENUM_VTBL, || {
        [
            array_enum_qi as *const () as usize,
            array_enum_add_ref as *const () as usize,
            array_enum_release as *const () as usize,
            array_enum_next as *const () as usize,
            array_enum_skip as *const () as usize,
            array_enum_reset as *const () as usize,
            array_enum_clone as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(ArrayEnumObj {
        vtbl,
        refs: AtomicU32::new(1),
        source,
        pos: Mutex::new(pos),
    }))
    .cast()
}

// ---------------------------------------------------------------------------
// `CFreeThreadedItemContainer` (`IFreeThreadedItemContainer`,
// `IInitializeWithItem`, `IPersist`/`IPersistIDList`, aggregated `IMarshal`)
// ---------------------------------------------------------------------------

struct FreeThreadedState {
    item: Option<Arc<ComPtr>>,
    pidl: Option<Arc<[u8]>>,
}

#[repr(C)]
struct FreeThreadedContainerObj {
    vtbl_container: *const usize, // offset 0: IUnknown / IFreeThreadedItemContainer (5 slots)
    vtbl_init: *const usize,      // IInitializeWithItem (4 slots)
    vtbl_persist: *const usize,   // IPersist / IPersistIDList (6 slots)
    refs: AtomicU32,
    state: Mutex<FreeThreadedState>,
    marshaler: OnceLock<ComPtr>,
}

static FTC_CONTAINER_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static FTC_INIT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static FTC_PERSIST_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

unsafe fn ftc_from_init(p: *mut c_void) -> *mut FreeThreadedContainerObj {
    (p as *mut u8).sub(std::mem::offset_of!(FreeThreadedContainerObj, vtbl_init))
        as *mut FreeThreadedContainerObj
}
unsafe fn ftc_from_persist(p: *mut c_void) -> *mut FreeThreadedContainerObj {
    (p as *mut u8).sub(std::mem::offset_of!(FreeThreadedContainerObj, vtbl_persist))
        as *mut FreeThreadedContainerObj
}

unsafe extern "win64" fn ftc_qi(
    this: *mut FreeThreadedContainerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IFREE_THREADED_ITEM_CONTAINER {
        ftc_add_ref(this);
        ppv.write_unaligned(this as *mut c_void);
        S_OK
    } else if iid == IID_IINITIALIZE_WITH_ITEM {
        ftc_add_ref(this);
        ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_init) as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistIDList {
        ftc_add_ref(this);
        ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_persist) as *mut c_void);
        S_OK
    } else if iid == IID_IMarshal {
        let inner = &(*this).marshaler;
        if inner.get().is_none() {
            let mut raw: *mut c_void = null_mut();
            let hr = CoCreateFreeThreadedMarshaler(this.cast(), &mut raw);
            if hr < 0 {
                return hr;
            }
            let Some(owned) = ComPtr::from_raw(raw) else {
                return E_NOINTERFACE;
            };
            let _ = inner.set(owned);
        }
        let Some(marshaler) = inner.get() else {
            return E_NOINTERFACE;
        };
        let mut local: *mut c_void = null_mut();
        let hr = com_call_qi(marshaler.as_ptr(), &iid, &mut local);
        if hr >= 0 {
            ppv.write_unaligned(local);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ftc_add_ref(this: *mut FreeThreadedContainerObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ftc_release(this: *mut FreeThreadedContainerObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn ftc_get_shell_item_inner(
    this: *mut FreeThreadedContainerObj,
    iid: &Guid,
) -> Result<(*mut c_void, Option<Arc<[u8]>>), HRESULT> {
    let (item_opt, pidl_opt) = {
        let guard = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (guard.item.clone(), guard.pidl.clone())
    };
    if item_opt.is_none() && pidl_opt.is_none() {
        return Err(E_INVALIDARG);
    }
    let mut last_err = E_NOINTERFACE;
    if let Some(item) = item_opt {
        let mut local: *mut c_void = null_mut();
        let hr = com_call_qi(item.as_ptr(), iid, &mut local);
        if hr >= 0 && !local.is_null() {
            return Ok((local, pidl_opt));
        }
        last_err = if hr < 0 { hr } else { E_NOINTERFACE };
    }
    if let Some(pidl) = &pidl_opt {
        let mut local: *mut c_void = null_mut();
        let hr =
            shell32::SHCreateItemFromIDList(pidl.as_ptr(), iid.to_bytes().as_ptr(), &mut local);
        if hr >= 0 && !local.is_null() {
            return Ok((local, pidl_opt));
        }
        last_err = if hr < 0 { hr } else { E_FAIL };
    }
    Err(last_err)
}

unsafe extern "win64" fn ftc_get_shell_item(
    this: *mut FreeThreadedContainerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    match ftc_get_shell_item_inner(this, &iid) {
        Ok((obj, _)) => {
            ppv.write_unaligned(obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Verified against `CFreeThreadedItemContainer::GetShellFolder` (`0x180196310..0x180196450`):
/// obtains the contained `IShellItem`, calls `BindToHandler(NULL, BHID_SFObject, IID_IShellFolder)`
/// and queries the requested `riid`, falling back to `SHBindToObject` on the stored absolute PIDL
/// when a `shell32` item does not implement `BindToHandler(BHID_SFObject)` directly.
unsafe extern "win64" fn ftc_get_shell_folder(
    this: *mut FreeThreadedContainerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let (item_raw, pidl_opt) = match ftc_get_shell_item_inner(this, &IID_IShellItem) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let Some(item) = ComPtr::from_raw(item_raw) else {
        return E_FAIL;
    };
    if readable_iface(item.as_ptr(), 4) {
        let mut psf_raw: *mut c_void = null_mut();
        let hr_bind = com_call_slot_raw(
            item.as_ptr(),
            3,
            &[
                0,
                &BHID_SFObject as *const Guid as u64,
                &IID_ISHELL_FOLDER as *const Guid as u64,
                &mut psf_raw as *mut *mut c_void as u64,
            ],
        )
        .map_or(E_NOINTERFACE, |v| v as HRESULT);
        if hr_bind >= 0 {
            if let Some(psf) = ComPtr::from_raw(psf_raw) {
                let mut local: *mut c_void = null_mut();
                let hr_qi = com_call_qi(psf.as_ptr(), &iid, &mut local);
                if hr_qi >= 0 {
                    ppv.write_unaligned(local);
                }
                return hr_qi;
            }
        }
        if hr_bind != E_NOINTERFACE && hr_bind != E_NOTIMPL {
            return hr_bind;
        }
    }

    let Some(pidl) = pidl_opt else {
        return E_NOINTERFACE;
    };
    let mut local: *mut c_void = null_mut();
    let hr = shell32::SHBindToObject(
        null_mut(),
        pidl.as_ptr(),
        null_mut(),
        iid.to_bytes().as_ptr(),
        &mut local,
    );
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

// --- IInitializeWithItem secondary vtable ---

unsafe extern "win64" fn ftc_init_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ftc_qi(ftc_from_init(p), riid, ppv)
}
unsafe extern "win64" fn ftc_init_add_ref(p: *mut c_void) -> u32 {
    ftc_add_ref(ftc_from_init(p))
}
unsafe extern "win64" fn ftc_init_release(p: *mut c_void) -> u32 {
    ftc_release(ftc_from_init(p))
}

unsafe extern "win64" fn ftc_initialize(
    p: *mut c_void,
    psi: *mut c_void,
    _grf_mode: u32,
) -> HRESULT {
    if psi.is_null() || !readable_iface(psi, 3) {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(psi) else {
        return E_INVALIDARG;
    };
    let mut raw_pidl: *mut u8 = null_mut();
    let hr = shell32::SHGetIDListFromObject(retained.as_ptr(), &mut raw_pidl);
    if hr < 0 {
        return hr;
    }
    if raw_pidl.is_null() {
        return E_FAIL;
    }
    let size = shell32::ILGetSize(raw_pidl) as usize;
    if size < 2 || !shell32::accessible(raw_pidl, size, false) {
        shell32::ILFree(raw_pidl);
        return E_FAIL;
    }
    let mut bytes = vec![0u8; size];
    std::ptr::copy_nonoverlapping(raw_pidl, bytes.as_mut_ptr(), size);
    shell32::ILFree(raw_pidl);

    let new_item = Arc::new(retained);
    let new_pidl: Arc<[u8]> = Arc::from(bytes.into_boxed_slice());
    let this = ftc_from_init(p);
    let old_item = {
        let mut guard = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pidl = Some(new_pidl);
        guard.item.replace(new_item)
    };
    drop(old_item);
    S_OK
}

// --- IPersist / IPersistIDList secondary vtable ---

unsafe extern "win64" fn ftc_persist_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ftc_qi(ftc_from_persist(p), riid, ppv)
}
unsafe extern "win64" fn ftc_persist_add_ref(p: *mut c_void) -> u32 {
    ftc_add_ref(ftc_from_persist(p))
}
unsafe extern "win64" fn ftc_persist_release(p: *mut c_void) -> u32 {
    ftc_release(ftc_from_persist(p))
}
unsafe extern "win64" fn ftc_persist_get_class_id(_p: *mut c_void, out: *mut Guid) -> HRESULT {
    if out.is_null() || !shell32::accessible(out, 1, true) {
        return E_POINTER;
    }
    write_guid(out, CLSID_FREE_THREADED_ITEM_CONTAINER);
    S_OK
}
// Verified at 0x180339440: CFreeThreadedItemContainer::SetIDList returns E_NOTIMPL.
unsafe extern "win64" fn ftc_persist_set_id_list(_p: *mut c_void, _pidl: *const u8) -> HRESULT {
    E_NOTIMPL
}
// Verified at 0x1802d8a70 -> 0x180150af0: clones stored PIDL or returns E_INVALIDARG when unset.
unsafe extern "win64" fn ftc_persist_get_id_list(p: *mut c_void, ppidl: *mut *mut u8) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppidl) {
        return hr;
    }
    let this = ftc_from_persist(p);
    let pidl_opt = {
        let guard = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pidl.clone()
    };
    let Some(pidl) = pidl_opt else {
        return E_INVALIDARG;
    };
    let cloned = shell32::ILClone(pidl.as_ptr());
    if cloned.is_null() {
        return E_OUTOFMEMORY;
    }
    ppidl.write_unaligned(cloned);
    S_OK
}

fn new_free_threaded_container() -> *mut FreeThreadedContainerObj {
    let vtbl_container = register_vtable_once(&FTC_CONTAINER_VTBL, || {
        [
            ftc_qi as *const () as usize,
            ftc_add_ref as *const () as usize,
            ftc_release as *const () as usize,
            ftc_get_shell_item as *const () as usize,
            ftc_get_shell_folder as *const () as usize,
        ]
    });
    let vtbl_init = register_vtable_once(&FTC_INIT_VTBL, || {
        [
            ftc_init_qi as *const () as usize,
            ftc_init_add_ref as *const () as usize,
            ftc_init_release as *const () as usize,
            ftc_initialize as *const () as usize,
        ]
    });
    let vtbl_persist = register_vtable_once(&FTC_PERSIST_VTBL, || {
        [
            ftc_persist_qi as *const () as usize,
            ftc_persist_add_ref as *const () as usize,
            ftc_persist_release as *const () as usize,
            ftc_persist_get_class_id as *const () as usize,
            ftc_persist_set_id_list as *const () as usize,
            ftc_persist_get_id_list as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(FreeThreadedContainerObj {
        vtbl_container,
        vtbl_init,
        vtbl_persist,
        refs: AtomicU32::new(1),
        state: Mutex::new(FreeThreadedState {
            item: None,
            pidl: None,
        }),
        marshaler: OnceLock::new(),
    }))
}

// ---------------------------------------------------------------------------
// `IEnumShellItems` + `IObjectWithSite` wrapper for `EnumShellItemsFromEnumFullIdList`
// ---------------------------------------------------------------------------

#[repr(C)]
struct FullIdListEnumObj {
    vtbl_enum: *const usize, // offset 0: IUnknown / IEnumShellItems (7 slots)
    vtbl_site: *const usize, // IObjectWithSite (5 slots)
    refs: AtomicU32,
    inner_enum: Arc<ComPtr>,
    site: Mutex<Option<Arc<ComPtr>>>,
}

static FULL_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static FULL_ENUM_SITE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe fn full_enum_from_site(p: *mut c_void) -> *mut FullIdListEnumObj {
    (p as *mut u8).sub(std::mem::offset_of!(FullIdListEnumObj, vtbl_site)) as *mut FullIdListEnumObj
}

unsafe extern "win64" fn full_enum_qi(
    this: *mut FullIdListEnumObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IENUM_SHELL_ITEMS {
        full_enum_add_ref(this);
        ppv.write_unaligned(this as *mut c_void);
        S_OK
    } else if iid == IID_IOBJECT_WITH_SITE {
        full_enum_add_ref(this);
        ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_site) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn full_enum_add_ref(this: *mut FullIdListEnumObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn full_enum_release(this: *mut FullIdListEnumObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn full_enum_next(
    this: *mut FullIdListEnumObj,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        if !shell32::accessible(pcelt_fetched, 1, true) {
            return E_POINTER;
        }
        pcelt_fetched.write_unaligned(0);
    } else if celt != 1 {
        return E_INVALIDARG;
    }
    if celt == 0 {
        return S_OK;
    }
    let requested = celt as usize;
    if requested > MAX_ARRAY_ITEMS {
        return E_OUTOFMEMORY;
    }
    if rgelt.is_null() || !shell32::accessible(rgelt, requested, true) {
        return E_POINTER;
    }
    for i in 0..requested {
        rgelt.add(i).write_unaligned(null_mut());
    }

    let inner = Arc::clone(&(*this).inner_enum);
    if !readable_iface(inner.as_ptr(), 4) {
        return E_FAIL;
    }

    let mut fetched: Vec<ComPtr> = Vec::with_capacity(requested);
    for _ in 0..requested {
        let mut pidl: *mut u8 = null_mut();
        let mut got: u32 = 0;
        let hr = com_call_slot(
            inner.as_ptr(),
            3,
            1,
            &mut pidl as *mut *mut u8 as u64,
            &mut got as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        if hr != S_OK || got == 0 || pidl.is_null() {
            if !pidl.is_null() {
                shell32::ILFree(pidl);
            }
            break;
        }
        if !shell32::accessible(pidl, 2, false) {
            return E_INVALIDARG;
        }
        let mut item_raw: *mut c_void = null_mut();
        let hr_item = shell32::SHCreateItemFromIDList(
            pidl,
            IID_IShellItem.to_bytes().as_ptr(),
            &mut item_raw,
        );
        shell32::ILFree(pidl);
        if hr_item < 0 {
            return hr_item;
        }
        let Some(item) = ComPtr::from_raw(item_raw) else {
            return E_FAIL;
        };
        fetched.push(item);
    }

    let n = fetched.len();
    for (i, item) in fetched.into_iter().enumerate() {
        rgelt.add(i).write_unaligned(item.into_raw());
    }
    if !pcelt_fetched.is_null() {
        pcelt_fetched.write_unaligned(n as u32);
    }
    if n == requested {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn full_enum_skip(this: *mut FullIdListEnumObj, celt: u32) -> HRESULT {
    let inner = Arc::clone(&(*this).inner_enum);
    if !readable_iface(inner.as_ptr(), 5) {
        return E_FAIL;
    }
    com_call_slot(inner.as_ptr(), 4, celt as u64, 0, 0)
}

unsafe extern "win64" fn full_enum_reset(this: *mut FullIdListEnumObj) -> HRESULT {
    let inner = Arc::clone(&(*this).inner_enum);
    if !readable_iface(inner.as_ptr(), 6) {
        return E_FAIL;
    }
    com_call_slot(inner.as_ptr(), 5, 0, 0, 0)
}

// Verified at 0x1803abe90: Clone zeroes *ppenum and returns E_NOTIMPL.
unsafe extern "win64" fn full_enum_clone(
    _this: *mut FullIdListEnumObj,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    E_NOTIMPL
}

// --- IObjectWithSite secondary vtable ---

unsafe extern "win64" fn full_enum_site_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    full_enum_qi(full_enum_from_site(p), riid, ppv)
}
unsafe extern "win64" fn full_enum_site_add_ref(p: *mut c_void) -> u32 {
    full_enum_add_ref(full_enum_from_site(p))
}
unsafe extern "win64" fn full_enum_site_release(p: *mut c_void) -> u32 {
    full_enum_release(full_enum_from_site(p))
}
unsafe extern "win64" fn full_enum_set_site(p: *mut c_void, punk_site: *mut c_void) -> HRESULT {
    if !punk_site.is_null() && !readable_iface(punk_site, 3) {
        return E_INVALIDARG;
    }
    let new_site = ComPtr::retain(punk_site).map(Arc::new);
    let this = full_enum_from_site(p);
    let old_site = {
        let mut guard = (*this).site.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, new_site)
    };
    drop(old_site);
    S_OK
}
unsafe extern "win64" fn full_enum_get_site(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let this = full_enum_from_site(p);
    let site_opt = {
        let guard = (*this).site.lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    };
    let Some(site) = site_opt else {
        return E_FAIL;
    };
    let mut local: *mut c_void = null_mut();
    let hr = com_call_qi(site.as_ptr(), &iid, &mut local);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

fn new_full_idlist_enum(inner_enum: ComPtr) -> *mut c_void {
    let vtbl_enum = register_vtable_once(&FULL_ENUM_VTBL, || {
        [
            full_enum_qi as *const () as usize,
            full_enum_add_ref as *const () as usize,
            full_enum_release as *const () as usize,
            full_enum_next as *const () as usize,
            full_enum_skip as *const () as usize,
            full_enum_reset as *const () as usize,
            full_enum_clone as *const () as usize,
        ]
    });
    let vtbl_site = register_vtable_once(&FULL_ENUM_SITE_VTBL, || {
        [
            full_enum_site_qi as *const () as usize,
            full_enum_site_add_ref as *const () as usize,
            full_enum_site_release as *const () as usize,
            full_enum_set_site as *const () as usize,
            full_enum_get_site as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(FullIdListEnumObj {
        vtbl_enum,
        vtbl_site,
        refs: AtomicU32::new(1),
        inner_enum: Arc::new(inner_enum),
        site: Mutex::new(None),
    }))
    .cast()
}

// ---------------------------------------------------------------------------
// Exported `windows.storage.dll` functions
// ---------------------------------------------------------------------------

/// `windows.storage.dll!CShellItemArray_CreateInstance` (Win11 `#135`, RVA `0x2c66c0`).
pub unsafe extern "win64" fn CShellItemArray_CreateInstance(
    _punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_shell_item_array_instance(CLSID_SHELL_ITEM_ARRAY, ArrayBacking::Empty, riid, ppv)
}

/// `windows.storage.dll!CShellItemArrayWithCommonParent_CreateInstance` (Win11 `#134`, RVA `0xba0c0`).
pub unsafe extern "win64" fn CShellItemArrayWithCommonParent_CreateInstance(
    _punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_shell_item_array_instance(
        CLSID_SHELL_ITEM_ARRAY_WITH_COMMON_PARENT,
        ArrayBacking::Empty,
        riid,
        ppv,
    )
}

/// `windows.storage.dll!CShellItemArrayAsCollection_CreateInstance` (Win11 `#132`, RVA `0xba630`).
pub unsafe extern "win64" fn CShellItemArrayAsCollection_CreateInstance(
    _punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_shell_item_array_instance(
        CLSID_SHELL_ITEM_ARRAY_AS_COLLECTION,
        ArrayBacking::Empty,
        riid,
        ppv,
    )
}

/// `windows.storage.dll!CShellItemArrayAsVirtualizedObjectArray_CreateInstance` (Win11 `#133`, RVA `0x346790`).
pub unsafe extern "win64" fn CShellItemArrayAsVirtualizedObjectArray_CreateInstance(
    _punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_shell_item_array_instance(
        CLSID_SHELL_ITEM_ARRAY_AS_VIRTUALIZED_OBJECT_ARRAY,
        ArrayBacking::Empty,
        riid,
        ppv,
    )
}

/// `windows.storage.dll!CreateItemArrayFromObjectArray` (Win11 `#156`, RVA `0x1fe320`).
///
/// Verified signature (`0x1801fe320` -> `CShellItemArray::Initialize(IShellFolder*, IObjectCollection*)`):
/// `HRESULT CreateItemArrayFromObjectArray(IShellFolder *psf, IObjectArray *poa, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CreateItemArrayFromObjectArray(
    psf: *mut c_void,
    poa: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if psf.is_null() || poa.is_null() || !readable_iface(psf, 3) || !readable_iface(poa, 5) {
        return E_INVALIDARG;
    }
    let Some(folder) = ComPtr::retain(psf) else {
        return E_INVALIDARG;
    };
    let Some(array) = ComPtr::retain(poa) else {
        return E_INVALIDARG;
    };

    let mut count = 0u32;
    let hr = com_call_slot(array.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if count == 0 {
        return E_FAIL;
    }
    let n = count as usize;
    if n > MAX_ARRAY_ITEMS {
        return E_OUTOFMEMORY;
    }

    let mut items: Vec<Arc<ComPtr>> = Vec::new();
    if items.try_reserve_exact(n).is_err() {
        return E_OUTOFMEMORY;
    }

    for i in 0..count {
        // Primary path (0x1801fe4ee): poa->GetAt(i, IID_IChildId, &child_id).
        let mut child_raw: *mut c_void = null_mut();
        let hr_child = com_call_slot(
            array.as_ptr(),
            4,
            i as u64,
            &IID_ICHILD_ID as *const Guid as u64,
            &mut child_raw as *mut *mut c_void as u64,
        );
        let child_opt = if hr_child >= 0 {
            ComPtr::from_raw(child_raw)
        } else {
            // Fallback 1 (0x1801fe510): poa->GetAt(i, IID_IItem) -> BindToHandler(BHID_ChildId, IID_IChildId).
            let mut item_raw: *mut c_void = null_mut();
            let hr_iitem = com_call_slot(
                array.as_ptr(),
                4,
                i as u64,
                &IID_IITEM as *const Guid as u64,
                &mut item_raw as *mut *mut c_void as u64,
            );
            if hr_iitem >= 0 {
                if let Some(iitem) = ComPtr::from_raw(item_raw) {
                    if !readable_iface(iitem.as_ptr(), 10) {
                        return E_INVALIDARG;
                    }
                    let mut bound_raw: *mut c_void = null_mut();
                    let hr_bind = com_call_slot(
                        iitem.as_ptr(),
                        9,
                        &BHID_CHILD_ID as *const Guid as u64,
                        &IID_ICHILD_ID as *const Guid as u64,
                        &mut bound_raw as *mut *mut c_void as u64,
                    );
                    if hr_bind < 0 {
                        return hr_bind;
                    }
                    ComPtr::from_raw(bound_raw)
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(child_id) = child_opt {
            match resolve_child_id_item(folder.as_ptr(), &child_id) {
                Ok(si) => items.push(Arc::new(si)),
                Err(e) => return e,
            }
            continue;
        }

        // Fallback 2: accept direct IShellItem elements (on Windows CShellItem implements IChildId).
        let mut si_raw: *mut c_void = null_mut();
        let hr_si = com_call_slot(
            array.as_ptr(),
            4,
            i as u64,
            &IID_IShellItem as *const Guid as u64,
            &mut si_raw as *mut *mut c_void as u64,
        );
        if hr_si >= 0 {
            if let Some(si) = ComPtr::from_raw(si_raw) {
                items.push(Arc::new(si));
                continue;
            }
        }
        return if hr_child < 0 {
            hr_child
        } else {
            E_NOINTERFACE
        };
    }

    create_shell_item_array_instance(
        Guid::ZERO,
        ArrayBacking::CommonParent {
            _folder: Some(Arc::new(folder)),
            items: Arc::new(items),
        },
        &iid,
        ppv,
    )
}

/// `windows.storage.dll!CreateItemArrayFromItemStore` (Win11 `#155`, RVA `0x4cd1c0`).
///
/// Verified signature (`0x1804cd1c0` + `0x1802de645` + `CShellItemArray::Initialize(IShellFolder*, IItemStore*, IItemKeyArray*)`):
/// `HRESULT CreateItemArrayFromItemStore(DWORD dwFlags, IShellFolder *psf, IItemStore *pis, IItemKeyArray *pika, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CreateItemArrayFromItemStore(
    _dw_flags: u32,
    psf: *mut c_void,
    pis: *mut c_void,
    pika: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if psf.is_null()
        || pis.is_null()
        || pika.is_null()
        || !readable_iface(psf, 3)
        || !readable_iface(pis, 9)
        || !readable_iface(pika, 5)
    {
        return E_INVALIDARG;
    }
    let Some(folder) = ComPtr::retain(psf) else {
        return E_INVALIDARG;
    };
    let Some(store) = ComPtr::retain(pis) else {
        return E_INVALIDARG;
    };
    let Some(keys) = ComPtr::retain(pika) else {
        return E_INVALIDARG;
    };

    let mut count_i32 = 0i32;
    let hr = com_call_slot(keys.as_ptr(), 3, &mut count_i32 as *mut i32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if count_i32 <= 0 {
        return E_FAIL;
    }
    let n = count_i32 as usize;
    if n > MAX_ARRAY_ITEMS {
        return E_OUTOFMEMORY;
    }

    let mut items: Vec<Arc<ComPtr>> = Vec::new();
    if items.try_reserve_exact(n).is_err() {
        return E_OUTOFMEMORY;
    }

    for i in 0..count_i32 {
        let mut key = [0u32; 2]; // tagITEMKEY (8 bytes)
        let hr_at = com_call_slot(
            keys.as_ptr(),
            4,
            i as u32 as u64,
            key.as_mut_ptr() as u64,
            0,
        );
        if hr_at < 0 {
            return hr_at;
        }
        // IItemStore::GetItem (slot 8): (&key, psf, NULL, &IID_IChildId, &child_id).
        let mut child_raw: *mut c_void = null_mut();
        let hr_get = com_call_slot_raw(
            store.as_ptr(),
            8,
            &[
                key.as_ptr() as u64,
                folder.as_ptr() as u64,
                0,
                &IID_ICHILD_ID as *const Guid as u64,
                &mut child_raw as *mut *mut c_void as u64,
            ],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if hr_get < 0 {
            return hr_get;
        }
        let Some(child_id) = ComPtr::from_raw(child_raw) else {
            return E_FAIL;
        };
        match resolve_child_id_item(folder.as_ptr(), &child_id) {
            Ok(si) => items.push(Arc::new(si)),
            Err(e) => return e,
        }
    }

    create_shell_item_array_instance(
        Guid::ZERO,
        ArrayBacking::CommonParent {
            _folder: Some(Arc::new(folder)),
            items: Arc::new(items),
        },
        &iid,
        ppv,
    )
}

/// `windows.storage.dll!CFreeThreadedItemContainer_CreateInstance` (Win11 `#118`, RVA `0x57bd0`).
pub unsafe extern "win64" fn CFreeThreadedItemContainer_CreateInstance(
    _punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = new_free_threaded_container();
    let hr = ftc_qi(obj, &iid, ppv);
    ftc_release(obj);
    hr
}

/// `windows.storage.dll!EnumShellItemsFromEnumFullIdList` (Win11 `#195`, RVA `0x4cd270`).
///
/// Verified signature (`0x1804cd270`):
/// `HRESULT EnumShellItemsFromEnumFullIdList(IEnumFullIDList *peidl, IEnumShellItems **ppenum)`.
pub unsafe extern "win64" fn EnumShellItemsFromEnumFullIdList(
    peidl: *mut c_void,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    if peidl.is_null() || !readable_iface(peidl, 6) {
        return E_INVALIDARG;
    }
    let Some(inner) = ComPtr::retain(peidl) else {
        return E_INVALIDARG;
    };
    ppenum.write_unaligned(new_full_idlist_enum(inner));
    S_OK
}

/// `windows.storage.dll!GetSelectionStateFromItemArray` (Win11 `#226`, RVA `0x309260`).
///
/// Verified signature and state table (`0x180309260..0x180309306` + helper `0x1801a6a84`):
/// `DWORD GetSelectionStateFromItemArray(IShellItemArray *psia)`.
/// Returns `2` (none/null/error), `3` (single non-folder item or stream folder),
/// `4` (single pure folder with `SFGAO_FOLDER` and without `SFGAO_STREAM`), or `5` (multiple).
pub unsafe extern "win64" fn GetSelectionStateFromItemArray(psia: *mut c_void) -> u32 {
    if psia.is_null() || !readable_iface(psia, 8) {
        return SELECTION_STATE_NONE;
    }
    let Some(arr) = ComPtr::retain(psia) else {
        return SELECTION_STATE_NONE;
    };

    // Helper 0x1801a6a84: prefer IObjectArrayPriv::GetEstimatedCount when supported.
    let mut count = 0u32;
    let hr_count = if let Ok(priv_arr) = arr.query_interface(&IID_IOBJECT_ARRAY_PRIV) {
        if readable_iface(priv_arr.as_ptr(), 4) {
            com_call_slot(priv_arr.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0)
        } else {
            E_FAIL
        }
    } else {
        com_call_slot(arr.as_ptr(), 7, &mut count as *mut u32 as u64, 0, 0)
    };
    if hr_count < 0 || count == 0 {
        return SELECTION_STATE_NONE;
    }
    if count == 1 {
        let mut attrs = 0u32;
        let hr_attr = com_call_slot(
            arr.as_ptr(),
            6,
            SIATTRIBFLAGS_AND as u64,
            (SFGAO_FOLDER | SFGAO_STREAM) as u64,
            &mut attrs as *mut u32 as u64,
        );
        if hr_attr < 0 {
            return SELECTION_STATE_NONE;
        }
        return if attrs == SFGAO_FOLDER {
            SELECTION_STATE_SINGLE_FOLDER
        } else {
            SELECTION_STATE_SINGLE_ITEM
        };
    }
    SELECTION_STATE_MULTIPLE
}

/// `windows.storage.dll!CShellItem_CreateInstance` (Win11 `#136`, RVA `0x5ba30`).
///
/// Creates an uninitialized `CLSID_ShellItem` (`IShellItem` / `IShellItem2` / `IPersistIDList`)
/// backed by `shell32::create_instance`.
pub unsafe extern "win64" fn CShellItem_CreateInstance(
    _punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut local: *mut c_void = null_mut();
    let hr =
        shell32::create_instance(&CLSID_ShellItem, &iid, null_mut(), &mut local).unwrap_or(E_FAIL);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
    use crate::misc::ole32::{CoTaskMemFree, CreateStreamOnHGlobal};
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{LPWSTR, TRUE};

    const SIGDN_FILESYSPATH: u64 = 0x8005_8000;
    const IID_UNKNOWN_DUMMY: Guid = guid("11111111-2222-3333-4444-555555555555");

    unsafe fn shell_item_fs_path(item: *mut c_void) -> String {
        let mut raw: LPWSTR = null_mut();
        assert_eq!(
            com_call_slot(
                item,
                5,
                SIGDN_FILESYSPATH,
                &mut raw as *mut LPWSTR as u64,
                0,
            ),
            S_OK
        );
        assert!(!raw.is_null());
        let s = from_wide(raw);
        CoTaskMemFree(raw.cast());
        s
    }

    // --- Mock IChildId ---
    struct MockChildId {
        pidl: *const u8,
    }
    type MockChildIdObj = ComObj<MockChildId>;

    unsafe extern "win64" fn mock_child_qi(
        this: *mut MockChildIdObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ICHILD_ID])
    }
    unsafe extern "win64" fn mock_child_get_id_list(this: *mut MockChildIdObj) -> *const u8 {
        ComObj::inner(this).pidl
    }
    fn new_mock_child_id(pidl: *const u8) -> ComPtr {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_child_qi as *const () as usize,
                com_add_ref::<MockChildId> as *const () as usize,
                com_release::<MockChildId> as *const () as usize,
                mock_child_get_id_list as *const () as usize,
            ]
        });
        unsafe { ComPtr::from_raw(ComObj::new(vtbl, MockChildId { pidl }).cast()).unwrap() }
    }

    // --- Mock IItem (slot 9 BindToHandler(BHID_ChildId, IID_IChildId)) ---
    struct MockItem {
        child: ComPtr,
    }
    type MockItemObj = ComObj<MockItem>;

    unsafe extern "win64" fn mock_item_qi(
        this: *mut MockItemObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IITEM])
    }
    unsafe extern "win64" fn mock_item_notimpl(_this: *mut MockItemObj) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mock_item_bind(
        this: *mut MockItemObj,
        bhid: *const Guid,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        write_null_out(out);
        let (Some(b), Some(r)) = (read_guid(bhid), read_guid(riid)) else {
            return E_POINTER;
        };
        if b == BHID_CHILD_ID {
            com_call_qi(ComObj::inner(this).child.as_ptr(), &r, out)
        } else {
            E_NOINTERFACE
        }
    }
    fn new_mock_iitem(child: ComPtr) -> ComPtr {
        static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_item_qi as *const () as usize,
                com_add_ref::<MockItem> as *const () as usize,
                com_release::<MockItem> as *const () as usize,
                mock_item_notimpl as *const () as usize,
                mock_item_notimpl as *const () as usize,
                mock_item_notimpl as *const () as usize,
                mock_item_notimpl as *const () as usize,
                mock_item_notimpl as *const () as usize,
                mock_item_notimpl as *const () as usize,
                mock_item_bind as *const () as usize,
            ]
        });
        unsafe { ComPtr::from_raw(ComObj::new(vtbl, MockItem { child }).cast()).unwrap() }
    }

    // --- Mock IObjectArray (+ optional IObjectArrayPriv & IItemDevirtualizerPriv) ---
    #[repr(C)]
    struct MockObjectArray {
        vtbl_oa: *const usize,
        vtbl_priv: *const usize,
        vtbl_devirt: *const usize,
        refs: AtomicU32,
        items: Vec<ComPtr>,
        estimated_override: Option<u32>,
        devirt_ms: u32,
    }
    unsafe fn moa_from_priv(p: *mut c_void) -> *mut MockObjectArray {
        (p as *mut u8).sub(std::mem::offset_of!(MockObjectArray, vtbl_priv)) as *mut MockObjectArray
    }
    unsafe fn moa_from_devirt(p: *mut c_void) -> *mut MockObjectArray {
        (p as *mut u8).sub(std::mem::offset_of!(MockObjectArray, vtbl_devirt))
            as *mut MockObjectArray
    }
    unsafe extern "win64" fn moa_qi(
        this: *mut MockObjectArray,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown || iid == IID_IOBJECT_ARRAY {
            this as *mut c_void
        } else if iid == IID_IOBJECT_ARRAY_PRIV && (*this).estimated_override.is_some() {
            std::ptr::addr_of_mut!((*this).vtbl_priv) as *mut c_void
        } else if iid == IID_IITEM_DEVIRTUALIZER_PRIV && (*this).devirt_ms > 0 {
            std::ptr::addr_of_mut!((*this).vtbl_devirt) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        moa_add_ref(this);
        ppv.write_unaligned(iface);
        S_OK
    }
    unsafe extern "win64" fn moa_add_ref(this: *mut MockObjectArray) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn moa_release(this: *mut MockObjectArray) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn moa_get_count(this: *mut MockObjectArray, out: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned((*this).items.len() as u32);
        S_OK
    }
    unsafe extern "win64" fn moa_get_at(
        this: *mut MockObjectArray,
        idx: u32,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        write_null_out(out);
        let Some(item) = (&(*this).items).get(idx as usize) else {
            return E_INVALIDARG;
        };
        com_call_qi(item.as_ptr(), riid, out)
    }
    unsafe extern "win64" fn moa_priv_qi(
        p: *mut c_void,
        r: *const Guid,
        o: *mut *mut c_void,
    ) -> HRESULT {
        moa_qi(moa_from_priv(p), r, o)
    }
    unsafe extern "win64" fn moa_priv_add_ref(p: *mut c_void) -> u32 {
        moa_add_ref(moa_from_priv(p))
    }
    unsafe extern "win64" fn moa_priv_release(p: *mut c_void) -> u32 {
        moa_release(moa_from_priv(p))
    }
    unsafe extern "win64" fn moa_priv_est(p: *mut c_void, out: *mut u32) -> HRESULT {
        let this = moa_from_priv(p);
        out.write_unaligned(
            (*this)
                .estimated_override
                .unwrap_or((*this).items.len() as u32),
        );
        S_OK
    }
    unsafe extern "win64" fn moa_devirt_qi(
        p: *mut c_void,
        r: *const Guid,
        o: *mut *mut c_void,
    ) -> HRESULT {
        moa_qi(moa_from_devirt(p), r, o)
    }
    unsafe extern "win64" fn moa_devirt_add_ref(p: *mut c_void) -> u32 {
        moa_add_ref(moa_from_devirt(p))
    }
    unsafe extern "win64" fn moa_devirt_release(p: *mut c_void) -> u32 {
        moa_release(moa_from_devirt(p))
    }
    unsafe extern "win64" fn moa_devirt_ms(p: *mut c_void, out: *mut u32) -> HRESULT {
        out.write_unaligned((*moa_from_devirt(p)).devirt_ms);
        S_OK
    }
    fn new_mock_object_array(
        items: Vec<ComPtr>,
        estimated_override: Option<u32>,
        devirt_ms: u32,
    ) -> ComPtr {
        static VTBL_OA: OnceLock<[usize; 5]> = OnceLock::new();
        static VTBL_PRIV: OnceLock<[usize; 4]> = OnceLock::new();
        static VTBL_DEVIRT: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl_oa = register_vtable_once(&VTBL_OA, || {
            [
                moa_qi as *const () as usize,
                moa_add_ref as *const () as usize,
                moa_release as *const () as usize,
                moa_get_count as *const () as usize,
                moa_get_at as *const () as usize,
            ]
        });
        let vtbl_priv = register_vtable_once(&VTBL_PRIV, || {
            [
                moa_priv_qi as *const () as usize,
                moa_priv_add_ref as *const () as usize,
                moa_priv_release as *const () as usize,
                moa_priv_est as *const () as usize,
            ]
        });
        let vtbl_devirt = register_vtable_once(&VTBL_DEVIRT, || {
            [
                moa_devirt_qi as *const () as usize,
                moa_devirt_add_ref as *const () as usize,
                moa_devirt_release as *const () as usize,
                moa_devirt_ms as *const () as usize,
            ]
        });
        let raw = Box::into_raw(Box::new(MockObjectArray {
            vtbl_oa,
            vtbl_priv,
            vtbl_devirt,
            refs: AtomicU32::new(1),
            items,
            estimated_override,
            devirt_ms,
        }))
        .cast();
        unsafe { ComPtr::from_raw(raw).unwrap() }
    }

    // --- Mock IItemKeyArray & IItemStore ---
    struct MockKeyArray {
        keys: Vec<[u32; 2]>,
    }
    type MockKeyArrayObj = ComObj<MockKeyArray>;
    unsafe extern "win64" fn mka_qi(
        this: *mut MockKeyArrayObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }
    unsafe extern "win64" fn mka_get_count(this: *mut MockKeyArrayObj, out: *mut i32) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).keys.len() as i32);
        S_OK
    }
    unsafe extern "win64" fn mka_get_at(
        this: *mut MockKeyArrayObj,
        idx: i32,
        out: *mut [u32; 2],
    ) -> HRESULT {
        let Some(&k) = ComObj::inner(this).keys.get(idx as usize) else {
            return E_INVALIDARG;
        };
        out.write_unaligned(k);
        S_OK
    }
    fn new_mock_key_array(keys: Vec<[u32; 2]>) -> ComPtr {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mka_qi as *const () as usize,
                com_add_ref::<MockKeyArray> as *const () as usize,
                com_release::<MockKeyArray> as *const () as usize,
                mka_get_count as *const () as usize,
                mka_get_at as *const () as usize,
            ]
        });
        unsafe { ComPtr::from_raw(ComObj::new(vtbl, MockKeyArray { keys }).cast()).unwrap() }
    }

    struct MockItemStore {
        entries: Vec<([u32; 2], ComPtr)>,
    }
    type MockItemStoreObj = ComObj<MockItemStore>;
    unsafe extern "win64" fn mis_qi(
        this: *mut MockItemStoreObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }
    unsafe extern "win64" fn mis_stub(_this: *mut MockItemStoreObj) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mis_get_item(
        this: *mut MockItemStoreObj,
        pkey: *const [u32; 2],
        _psf: *mut c_void,
        _pvsi: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let key = pkey.read_unaligned();
        let Some((_, child)) = ComObj::inner(this).entries.iter().find(|(k, _)| *k == key) else {
            return E_FAIL;
        };
        com_call_qi(child.as_ptr(), riid, ppv)
    }
    fn new_mock_item_store(entries: Vec<([u32; 2], ComPtr)>) -> ComPtr {
        static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mis_qi as *const () as usize,
                com_add_ref::<MockItemStore> as *const () as usize,
                com_release::<MockItemStore> as *const () as usize,
                mis_stub as *const () as usize,
                mis_stub as *const () as usize,
                mis_stub as *const () as usize,
                mis_stub as *const () as usize,
                mis_stub as *const () as usize,
                mis_get_item as *const () as usize,
            ]
        });
        unsafe { ComPtr::from_raw(ComObj::new(vtbl, MockItemStore { entries }).cast()).unwrap() }
    }

    // --- Mock IEnumFullIDList ---
    struct MockFullIdEnum {
        pidls: Vec<Vec<u8>>,
        pos: Mutex<usize>,
        fail_at: Option<usize>,
    }
    type MockFullIdEnumObj = ComObj<MockFullIdEnum>;
    unsafe extern "win64" fn mfe_qi(
        this: *mut MockFullIdEnumObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }
    unsafe extern "win64" fn mfe_next(
        this: *mut MockFullIdEnumObj,
        celt: u32,
        rgelt: *mut *mut u8,
        fetched: *mut u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        let mut pos = inner.pos.lock().unwrap();
        let mut count = 0u32;
        while count < celt && *pos < inner.pidls.len() {
            if inner.fail_at == Some(*pos) {
                return E_FAIL;
            }
            let cloned = shell32::ILClone(inner.pidls[*pos].as_ptr());
            rgelt.add(count as usize).write_unaligned(cloned);
            *pos += 1;
            count += 1;
        }
        if !fetched.is_null() {
            fetched.write_unaligned(count);
        }
        if count == celt {
            S_OK
        } else {
            S_FALSE
        }
    }
    unsafe extern "win64" fn mfe_skip(this: *mut MockFullIdEnumObj, celt: u32) -> HRESULT {
        let inner = ComObj::inner(this);
        let mut pos = inner.pos.lock().unwrap();
        let next = pos.saturating_add(celt as usize);
        if next <= inner.pidls.len() {
            *pos = next;
            S_OK
        } else {
            *pos = inner.pidls.len();
            S_FALSE
        }
    }
    unsafe extern "win64" fn mfe_reset(this: *mut MockFullIdEnumObj) -> HRESULT {
        *ComObj::inner(this).pos.lock().unwrap() = 0;
        S_OK
    }
    fn new_mock_full_enum(pidls: Vec<Vec<u8>>, fail_at: Option<usize>) -> ComPtr {
        static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mfe_qi as *const () as usize,
                com_add_ref::<MockFullIdEnum> as *const () as usize,
                com_release::<MockFullIdEnum> as *const () as usize,
                mfe_next as *const () as usize,
                mfe_skip as *const () as usize,
                mfe_reset as *const () as usize,
            ]
        });
        unsafe {
            ComPtr::from_raw(
                ComObj::new(
                    vtbl,
                    MockFullIdEnum {
                        pidls,
                        pos: Mutex::new(0),
                        fail_at,
                    },
                )
                .cast(),
            )
            .unwrap()
        }
    }

    // --- Mock IShellItemArray for GetSelectionStateFromItemArray edge cases ---
    struct MockSelectionArray {
        count: u32,
        attrs: u32,
        fail_count: bool,
        fail_attrs: bool,
    }
    type MockSelectionArrayObj = ComObj<MockSelectionArray>;
    unsafe extern "win64" fn msa_qi(
        this: *mut MockSelectionArrayObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ISHELL_ITEM_ARRAY])
    }
    unsafe extern "win64" fn msa_stub(_this: *mut MockSelectionArrayObj) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn msa_get_attrs(
        this: *mut MockSelectionArrayObj,
        _flags: u32,
        mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        if inner.fail_attrs {
            return E_FAIL;
        }
        out.write_unaligned(inner.attrs & mask);
        S_OK
    }
    unsafe extern "win64" fn msa_get_count(
        this: *mut MockSelectionArrayObj,
        out: *mut u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        if inner.fail_count {
            return E_FAIL;
        }
        out.write_unaligned(inner.count);
        S_OK
    }
    fn new_mock_selection_array(
        count: u32,
        attrs: u32,
        fail_count: bool,
        fail_attrs: bool,
    ) -> ComPtr {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                msa_qi as *const () as usize,
                com_add_ref::<MockSelectionArray> as *const () as usize,
                com_release::<MockSelectionArray> as *const () as usize,
                msa_stub as *const () as usize,
                msa_stub as *const () as usize,
                msa_stub as *const () as usize,
                msa_get_attrs as *const () as usize,
                msa_get_count as *const () as usize,
            ]
        });
        unsafe {
            ComPtr::from_raw(
                ComObj::new(
                    vtbl,
                    MockSelectionArray {
                        count,
                        attrs,
                        fail_count,
                        fail_attrs,
                    },
                )
                .cast(),
            )
            .unwrap()
        }
    }

    #[test]
    fn shell_item_array_constructors_collection_virtualized_and_selection_state() {
        let win_dir = String::from(r"C:\Temp\ws_storage_arrays_1");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let sub_win = format!(r"{win_dir}\FolderA");
        let file_win = format!(r"{win_dir}\alpha.txt");
        std::fs::create_dir_all(mount.root.join("FolderA")).unwrap();
        std::fs::write(mount.root.join("alpha.txt"), b"hello-array").unwrap();

        unsafe {
            let mut item_folder_raw: *mut c_void = null_mut();
            let mut item_file_raw: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHCreateItemFromParsingName(
                    to_wide_z(&sub_win).as_ptr(),
                    null_mut(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item_folder_raw,
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHCreateItemFromParsingName(
                    to_wide_z(&file_win).as_ptr(),
                    null_mut(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item_file_raw,
                ),
                S_OK
            );
            let item_folder = ComPtr::from_raw(item_folder_raw).unwrap();
            let item_file = ComPtr::from_raw(item_file_raw).unwrap();

            // 1. CShellItemArrayAsCollection_CreateInstance with unaligned output.
            let mut raw_buf = [0x5Au8; 10];
            let unaligned = raw_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CShellItemArrayAsCollection_CreateInstance(
                    null_mut(),
                    &IID_IOBJECT_COLLECTION,
                    unaligned,
                ),
                S_OK
            );
            assert_eq!((raw_buf[0], raw_buf[9]), (0x5A, 0x5A));
            let col = ComPtr::from_raw(unaligned.read_unaligned()).unwrap();

            // Uninitialized GetClassID returns CLSID_ShellItemArray; IsDirty == S_FALSE.
            let persist = col.query_interface(&IID_IPERSIST_STREAM).unwrap();
            let mut clsid = Guid::ZERO;
            assert_eq!(
                com_call_slot(persist.as_ptr(), 3, &mut clsid as *mut Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(clsid, CLSID_SHELL_ITEM_ARRAY);
            assert_eq!(com_call_slot(persist.as_ptr(), 4, 0, 0, 0), S_FALSE);
            assert_eq!(com_call_slot(persist.as_ptr(), 5, 0, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(persist.as_ptr(), 6, 0, 0, 0), E_NOTIMPL);
            let mut size_max = 99u64;
            assert_eq!(
                com_call_slot(persist.as_ptr(), 7, &mut size_max as *mut u64 as u64, 0, 0,),
                E_NOTIMPL
            );
            assert_eq!(size_max, 0);

            // Empty array selection state == 2.
            let arr = col.query_interface(&IID_ISHELL_ITEM_ARRAY).unwrap();
            assert_eq!(GetSelectionStateFromItemArray(arr.as_ptr()), 2);

            // Add single folder -> selection state 4, GetClassID switches to Collection CLSID.
            assert_eq!(
                com_call_slot(col.as_ptr(), 5, item_folder.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(persist.as_ptr(), 3, &mut clsid as *mut Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(clsid, CLSID_SHELL_ITEM_ARRAY_AS_COLLECTION);
            assert_eq!(GetSelectionStateFromItemArray(arr.as_ptr()), 4);

            // Add second item (file) -> count 2, selection state 5, RemoveObjectAt/Clear == E_NOTIMPL.
            assert_eq!(
                com_call_slot(col.as_ptr(), 5, item_file.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(GetSelectionStateFromItemArray(arr.as_ptr()), 5);
            assert_eq!(com_call_slot(col.as_ptr(), 7, 0, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(col.as_ptr(), 8, 0, 0, 0), E_NOTIMPL);

            let mut cnt = 0u32;
            assert_eq!(
                com_call_slot(arr.as_ptr(), 7, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 2);

            // Verify GetItemAt, GetAt, and OOB E_FAIL.
            let mut got0: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(arr.as_ptr(), 8, 0, &mut got0 as *mut *mut c_void as u64, 0),
                S_OK
            );
            let got0 = ComPtr::from_raw(got0).unwrap();
            assert!(shell_item_fs_path(got0.as_ptr()).eq_ignore_ascii_case(&sub_win));

            let mut got1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    col.as_ptr(),
                    4,
                    1,
                    &IID_IShellItem2 as *const Guid as u64,
                    &mut got1 as *mut *mut c_void as u64,
                ),
                S_OK
            );
            let got1 = ComPtr::from_raw(got1).unwrap();
            assert!(shell_item_fs_path(got1.as_ptr()).eq_ignore_ascii_case(&file_win));

            let mut oob: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(arr.as_ptr(), 8, 2, &mut oob as *mut *mut c_void as u64, 0),
                E_FAIL
            );
            assert!(oob.is_null());

            // Verify GetAttributes AND vs OR vs invalid mode 0.
            let mut attrs = 0u32;
            assert_eq!(
                com_call_slot(
                    arr.as_ptr(),
                    6,
                    0,
                    SFGAO_FOLDER as u64,
                    &mut attrs as *mut u32 as u64,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    arr.as_ptr(),
                    6,
                    1,
                    SFGAO_FOLDER as u64,
                    &mut attrs as *mut u32 as u64,
                ),
                S_FALSE
            );
            assert_eq!(attrs, 0);
            assert_eq!(
                com_call_slot(
                    arr.as_ptr(),
                    6,
                    2,
                    SFGAO_FOLDER as u64,
                    &mut attrs as *mut u32 as u64,
                ),
                S_OK
            );
            assert_eq!(attrs, SFGAO_FOLDER);

            // Verify EnumItems: Next, Clone, Skip, Reset.
            let mut enum_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    arr.as_ptr(),
                    9,
                    &mut enum_raw as *mut *mut c_void as u64,
                    0,
                    0,
                ),
                S_OK
            );
            let en = ComPtr::from_raw(enum_raw).unwrap();
            let mut batch: [*mut c_void; 3] = [null_mut(); 3];
            let mut fetched = 99u32;
            assert_eq!(
                com_call_slot(
                    en.as_ptr(),
                    3,
                    3,
                    batch.as_mut_ptr() as u64,
                    &mut fetched as *mut u32 as u64,
                ),
                S_FALSE
            );
            assert_eq!(fetched, 2);
            let e0 = ComPtr::from_raw(batch[0]).unwrap();
            let e1 = ComPtr::from_raw(batch[1]).unwrap();
            assert!(shell_item_fs_path(e0.as_ptr()).eq_ignore_ascii_case(&sub_win));
            assert!(shell_item_fs_path(e1.as_ptr()).eq_ignore_ascii_case(&file_win));
            assert_eq!(com_call_slot(en.as_ptr(), 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(en.as_ptr(), 4, 1, 0, 0), S_OK);
            let mut cloned_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    en.as_ptr(),
                    6,
                    &mut cloned_raw as *mut *mut c_void as u64,
                    0,
                    0,
                ),
                S_OK
            );
            let en2 = ComPtr::from_raw(cloned_raw).unwrap();
            let mut single: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    en2.as_ptr(),
                    3,
                    1,
                    &mut single as *mut *mut c_void as u64,
                    0
                ),
                S_OK
            );
            let single = ComPtr::from_raw(single).unwrap();
            assert!(shell_item_fs_path(single.as_ptr()).eq_ignore_ascii_case(&file_win));

            // 2. CShellItemArray_CreateInstance + AddFromArray + single-file selection state (3) + BindToHandler(BHID_Stream).
            let mut file_arr_raw: *mut c_void = null_mut();
            assert_eq!(
                CShellItemArray_CreateInstance(
                    null_mut(),
                    &IID_IOBJECT_COLLECTION,
                    &mut file_arr_raw,
                ),
                S_OK
            );
            let file_col = ComPtr::from_raw(file_arr_raw).unwrap();
            assert_eq!(
                com_call_slot(file_col.as_ptr(), 5, item_file.as_ptr() as u64, 0, 0),
                S_OK
            );
            let file_sia = file_col.query_interface(&IID_ISHELL_ITEM_ARRAY).unwrap();
            assert_eq!(GetSelectionStateFromItemArray(file_sia.as_ptr()), 3);

            // Single-item BindToHandler(BHID_Stream -> IStream) succeeds.
            let mut stream_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    file_sia.as_ptr(),
                    3,
                    &[
                        0,
                        &crate::com::BHID_Stream as *const Guid as u64,
                        &crate::com::IID_IStream as *const Guid as u64,
                        &mut stream_raw as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(ComPtr::from_raw(stream_raw).is_some());

            // 3. CShellItemArrayWithCommonParent_CreateInstance + AddFromArray.
            let mut cp_raw: *mut c_void = null_mut();
            assert_eq!(
                CShellItemArrayWithCommonParent_CreateInstance(
                    null_mut(),
                    &IID_IOBJECT_COLLECTION,
                    &mut cp_raw,
                ),
                S_OK
            );
            let cp_col = ComPtr::from_raw(cp_raw).unwrap();
            assert_eq!(
                com_call_slot(cp_col.as_ptr(), 6, col.as_ptr() as u64, 0, 0),
                S_OK
            );
            let cp_persist = cp_col.query_interface(&IID_IPersist).unwrap();
            assert_eq!(
                com_call_slot(cp_persist.as_ptr(), 3, &mut clsid as *mut Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(clsid, CLSID_SHELL_ITEM_ARRAY_WITH_COMMON_PARENT);

            // 4. CShellItemArrayAsVirtualizedObjectArray_CreateInstance + InitializeWithObjectArray.
            let mut virt_raw: *mut c_void = null_mut();
            assert_eq!(
                CShellItemArrayAsVirtualizedObjectArray_CreateInstance(
                    null_mut(),
                    &IID_ISHELL_ITEM_ARRAY_INITIALIZE,
                    &mut virt_raw,
                ),
                S_OK
            );
            let virt_init = ComPtr::from_raw(virt_raw).unwrap();
            let mock_oa =
                new_mock_object_array(vec![item_folder.clone(), item_file.clone()], Some(42), 77);
            assert_eq!(
                com_call_slot(virt_init.as_ptr(), 3, 0, mock_oa.as_ptr() as u64, 0),
                S_OK
            );
            // Second init fails with E_UNEXPECTED.
            assert_eq!(
                com_call_slot(virt_init.as_ptr(), 3, 0, mock_oa.as_ptr() as u64, 0),
                E_UNEXPECTED
            );
            // AddObject on initialized virtualized array fails with E_UNEXPECTED.
            let virt_col = virt_init.query_interface(&IID_IOBJECT_COLLECTION).unwrap();
            assert_eq!(
                com_call_slot(virt_col.as_ptr(), 5, item_file.as_ptr() as u64, 0, 0),
                E_UNEXPECTED
            );
            // GetClassID returns virtualized CLSID.
            let virt_persist = virt_init.query_interface(&IID_IPersist).unwrap();
            assert_eq!(
                com_call_slot(
                    virt_persist.as_ptr(),
                    3,
                    &mut clsid as *mut Guid as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(clsid, CLSID_SHELL_ITEM_ARRAY_AS_VIRTUALIZED_OBJECT_ARRAY);
            // GetEstimatedCount delegates to IObjectArrayPriv (42), while GetCount returns 2.
            let virt_priv = virt_init.query_interface(&IID_IOBJECT_ARRAY_PRIV).unwrap();
            let mut est = 0u32;
            assert_eq!(
                com_call_slot(virt_priv.as_ptr(), 3, &mut est as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(est, 42);
            let virt_devirt = virt_init
                .query_interface(&IID_IITEM_DEVIRTUALIZER_PRIV)
                .unwrap();
            let mut ms = 0u32;
            assert_eq!(
                com_call_slot(virt_devirt.as_ptr(), 3, &mut ms as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(ms, 77);

            // 5. GetSelectionStateFromItemArray edge cases (null, folder+stream -> 3, errors -> 2).
            assert_eq!(GetSelectionStateFromItemArray(null_mut()), 2);
            let zip_like = new_mock_selection_array(1, SFGAO_FOLDER | SFGAO_STREAM, false, false);
            assert_eq!(GetSelectionStateFromItemArray(zip_like.as_ptr()), 3);
            let fail_cnt = new_mock_selection_array(1, SFGAO_FOLDER, true, false);
            assert_eq!(GetSelectionStateFromItemArray(fail_cnt.as_ptr()), 2);
            let fail_attr = new_mock_selection_array(1, SFGAO_FOLDER, false, true);
            assert_eq!(GetSelectionStateFromItemArray(fail_attr.as_ptr()), 2);

            // Negative constructor checks.
            assert_eq!(
                CShellItemArray_CreateInstance(null_mut(), &IID_ISHELL_ITEM_ARRAY, null_mut()),
                E_POINTER
            );
            let mut neg = 1usize as *mut c_void;
            assert_eq!(
                CShellItemArray_CreateInstance(null_mut(), null(), &mut neg),
                E_POINTER
            );
            assert!(neg.is_null());
            assert_eq!(
                CShellItemArray_CreateInstance(null_mut(), &IID_UNKNOWN_DUMMY, &mut neg),
                E_NOINTERFACE
            );
            assert!(neg.is_null());
        }
    }

    #[test]
    fn create_item_array_from_object_array_and_item_store_cover_all_paths() {
        let win_dir = String::from(r"C:\Temp\ws_storage_arrays_2");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let sub_win = format!(r"{win_dir}\Sub");
        let doc_win = format!(r"{win_dir}\doc.bin");
        std::fs::create_dir_all(mount.root.join("Sub")).unwrap();
        std::fs::write(mount.root.join("doc.bin"), b"payload").unwrap();

        unsafe {
            let mut root_pidl: *mut u8 = null_mut();
            let mut sub_pidl: *mut u8 = null_mut();
            let mut doc_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&win_dir).as_ptr(),
                    &mut root_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&sub_win).as_ptr(),
                    &mut sub_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&doc_win).as_ptr(),
                    &mut doc_pidl,
                    null_mut()
                ),
                S_OK
            );
            let c_sub = shell32::ILFindChild(root_pidl, sub_pidl);
            let c_doc = shell32::ILFindChild(root_pidl, doc_pidl);
            assert!(!c_sub.is_null() && !c_doc.is_null());

            let mut folder_raw: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHBindToObject(
                    null_mut(),
                    root_pidl,
                    null_mut(),
                    IID_ISHELL_FOLDER.to_bytes().as_ptr(),
                    &mut folder_raw,
                ),
                S_OK
            );
            let folder = ComPtr::from_raw(folder_raw).unwrap();

            // 1. CreateItemArrayFromObjectArray with both direct IChildId and IItem->BHID_ChildId.
            let cid_sub = new_mock_child_id(c_sub);
            let cid_doc = new_mock_child_id(c_doc);
            let iitem_doc = new_mock_iitem(cid_doc.clone());
            let oa = new_mock_object_array(vec![cid_sub.clone(), iitem_doc], None, 0);

            let mut out_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateItemArrayFromObjectArray(
                    folder.as_ptr(),
                    oa.as_ptr(),
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut out_raw,
                ),
                S_OK
            );
            let arr = ComPtr::from_raw(out_raw).unwrap();
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(arr.as_ptr(), 7, &mut count as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            let mut a0: *mut c_void = null_mut();
            let mut a1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(arr.as_ptr(), 8, 0, &mut a0 as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(arr.as_ptr(), 8, 1, &mut a1 as *mut *mut c_void as u64, 0),
                S_OK
            );
            let a0 = ComPtr::from_raw(a0).unwrap();
            let a1 = ComPtr::from_raw(a1).unwrap();
            assert!(shell_item_fs_path(a0.as_ptr()).eq_ignore_ascii_case(&sub_win));
            assert!(shell_item_fs_path(a1.as_ptr()).eq_ignore_ascii_case(&doc_win));

            // GetClassID reports CLSID_ShellItemArrayWithCommonParent; AddObject returns E_UNEXPECTED.
            let persist = arr.query_interface(&IID_IPersist).unwrap();
            let mut clsid = Guid::ZERO;
            assert_eq!(
                com_call_slot(persist.as_ptr(), 3, &mut clsid as *mut Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(clsid, CLSID_SHELL_ITEM_ARRAY_WITH_COMMON_PARENT);
            let col = arr.query_interface(&IID_IOBJECT_COLLECTION).unwrap();
            assert_eq!(
                com_call_slot(col.as_ptr(), 5, a0.as_ptr() as u64, 0, 0),
                E_UNEXPECTED
            );

            // Empty object array fails with E_FAIL; null args fail with E_INVALIDARG.
            let empty_oa = new_mock_object_array(Vec::new(), None, 0);
            let mut neg: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CreateItemArrayFromObjectArray(
                    folder.as_ptr(),
                    empty_oa.as_ptr(),
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut neg,
                ),
                E_FAIL
            );
            assert!(neg.is_null());
            assert_eq!(
                CreateItemArrayFromObjectArray(
                    null_mut(),
                    oa.as_ptr(),
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut neg,
                ),
                E_INVALIDARG
            );

            // 2. CreateItemArrayFromItemStore with 2 keys.
            let keys = new_mock_key_array(vec![[10, 1], [20, 2]]);
            let store = new_mock_item_store(vec![([10, 1], cid_sub), ([20, 2], cid_doc)]);
            let mut store_arr_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateItemArrayFromItemStore(
                    0,
                    folder.as_ptr(),
                    store.as_ptr(),
                    keys.as_ptr(),
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut store_arr_raw,
                ),
                S_OK
            );
            let store_arr = ComPtr::from_raw(store_arr_raw).unwrap();
            let mut s0: *mut c_void = null_mut();
            let mut s1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    store_arr.as_ptr(),
                    8,
                    0,
                    &mut s0 as *mut *mut c_void as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    store_arr.as_ptr(),
                    8,
                    1,
                    &mut s1 as *mut *mut c_void as u64,
                    0
                ),
                S_OK
            );
            let s0 = ComPtr::from_raw(s0).unwrap();
            let s1 = ComPtr::from_raw(s1).unwrap();
            assert!(shell_item_fs_path(s0.as_ptr()).eq_ignore_ascii_case(&sub_win));
            assert!(shell_item_fs_path(s1.as_ptr()).eq_ignore_ascii_case(&doc_win));

            let empty_keys = new_mock_key_array(Vec::new());
            assert_eq!(
                CreateItemArrayFromItemStore(
                    0,
                    folder.as_ptr(),
                    store.as_ptr(),
                    empty_keys.as_ptr(),
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut neg,
                ),
                E_FAIL
            );
            assert_eq!(
                CreateItemArrayFromItemStore(
                    0,
                    folder.as_ptr(),
                    null_mut(),
                    keys.as_ptr(),
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut neg,
                ),
                E_INVALIDARG
            );

            shell32::ILFree(doc_pidl);
            shell32::ILFree(sub_pidl);
            shell32::ILFree(root_pidl);
        }
    }

    #[test]
    fn free_threaded_container_enum_full_idlist_and_shell_item_create_instance() {
        let win_dir = String::from(r"C:\Temp\ws_storage_arrays_3");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let sub_win = format!(r"{win_dir}\DirOne");
        let file_win = format!(r"{win_dir}\item.txt");
        std::fs::create_dir_all(mount.root.join("DirOne")).unwrap();
        std::fs::write(mount.root.join("item.txt"), b"ftc-data").unwrap();

        unsafe {
            // 1. CShellItem_CreateInstance + IPersistIDList::SetIDList -> IShellItem::GetDisplayName.
            let mut sub_pidl: *mut u8 = null_mut();
            let mut file_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&sub_win).as_ptr(),
                    &mut sub_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&file_win).as_ptr(),
                    &mut file_pidl,
                    null_mut(),
                ),
                S_OK
            );
            let mut si_pil_raw: *mut c_void = null_mut();
            assert_eq!(
                CShellItem_CreateInstance(null_mut(), &IID_IPersistIDList, &mut si_pil_raw),
                S_OK
            );
            let si_pil = ComPtr::from_raw(si_pil_raw).unwrap();
            assert_eq!(
                com_call_slot(si_pil.as_ptr(), 4, sub_pidl as u64, 0, 0),
                S_OK
            );
            let sub_item = si_pil.query_interface(&IID_IShellItem).unwrap();
            assert!(shell_item_fs_path(sub_item.as_ptr()).eq_ignore_ascii_case(&sub_win));

            // 2. CFreeThreadedItemContainer_CreateInstance: uninitialized errors, Init, GetShellItem, GetShellFolder, GetIDList, GetClassID, IMarshal.
            let mut ftc_raw: *mut c_void = null_mut();
            assert_eq!(
                CFreeThreadedItemContainer_CreateInstance(
                    null_mut(),
                    &IID_IFREE_THREADED_ITEM_CONTAINER,
                    &mut ftc_raw,
                ),
                S_OK
            );
            let ftc = ComPtr::from_raw(ftc_raw).unwrap();
            let ftc_init = ftc.query_interface(&IID_IINITIALIZE_WITH_ITEM).unwrap();
            let ftc_pil = ftc.query_interface(&IID_IPersistIDList).unwrap();

            let mut clsid = Guid::ZERO;
            assert_eq!(
                com_call_slot(ftc_pil.as_ptr(), 3, &mut clsid as *mut Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(clsid, CLSID_FREE_THREADED_ITEM_CONTAINER);
            assert_eq!(
                com_call_slot(ftc_pil.as_ptr(), 4, sub_pidl as u64, 0, 0),
                E_NOTIMPL
            );

            // Uninitialized getters fail with E_INVALIDARG.
            let mut empty_pidl: *mut u8 = 1usize as *mut u8;
            assert_eq!(
                com_call_slot(
                    ftc_pil.as_ptr(),
                    5,
                    &mut empty_pidl as *mut *mut u8 as u64,
                    0,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(empty_pidl.is_null());
            let mut out_si: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    ftc.as_ptr(),
                    3,
                    &IID_IShellItem as *const Guid as u64,
                    &mut out_si as *mut *mut c_void as u64,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(out_si.is_null());

            // Initialize with folder item.
            assert_eq!(
                com_call_slot(ftc_init.as_ptr(), 3, sub_item.as_ptr() as u64, 0, 0),
                S_OK
            );
            let mut got_pidl: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(
                    ftc_pil.as_ptr(),
                    5,
                    &mut got_pidl as *mut *mut u8 as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert!(!got_pidl.is_null());
            assert_ne!(shell32::ILIsEqual(got_pidl, sub_pidl), 0);
            shell32::ILFree(got_pidl);

            let mut got_item: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    ftc.as_ptr(),
                    3,
                    &IID_IShellItem2 as *const Guid as u64,
                    &mut got_item as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let got_item = ComPtr::from_raw(got_item).unwrap();
            assert!(shell_item_fs_path(got_item.as_ptr()).eq_ignore_ascii_case(&sub_win));

            let mut got_folder: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    ftc.as_ptr(),
                    4,
                    &IID_ISHELL_FOLDER as *const Guid as u64,
                    &mut got_folder as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            assert!(ComPtr::from_raw(got_folder).is_some());

            // Verify aggregated FTM (IMarshal) roundtrip via IStream.
            let marshal = ftc.query_interface(&IID_IMarshal).unwrap();
            let mut stm_raw: *mut c_void = null_mut();
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm_raw), S_OK);
            let stm = ComPtr::from_raw(stm_raw).unwrap();
            assert_eq!(
                com_call_slot_raw(
                    marshal.as_ptr(),
                    5, // MarshalInterface
                    &[
                        stm.as_ptr() as u64,
                        &IID_IFREE_THREADED_ITEM_CONTAINER as *const Guid as u64,
                        ftc.as_ptr() as u64,
                        3, // MSHCTX_INPROC
                        0,
                        0, // MSHLFLAGS_NORMAL
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            // Seek back to 0 and unmarshal.
            let mut new_pos = 0u64;
            assert_eq!(
                com_call_slot(stm.as_ptr(), 5, 0, 0, &mut new_pos as *mut u64 as u64),
                S_OK
            );
            let mut unmarshaled: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    marshal.as_ptr(),
                    6, // UnmarshalInterface
                    stm.as_ptr() as u64,
                    &IID_IFREE_THREADED_ITEM_CONTAINER as *const Guid as u64,
                    &mut unmarshaled as *mut *mut c_void as u64,
                ),
                S_OK
            );
            let unm = ComPtr::from_raw(unmarshaled).unwrap();
            assert_eq!(unm.as_ptr(), ftc.as_ptr());

            // 3. EnumShellItemsFromEnumFullIdList: Next, Skip, Reset, Clone == E_NOTIMPL, IObjectWithSite, error rollback.
            let sub_sz = shell32::ILGetSize(sub_pidl) as usize;
            let file_sz = shell32::ILGetSize(file_pidl) as usize;
            let mut sub_bytes = vec![0u8; sub_sz];
            let mut file_bytes = vec![0u8; file_sz];
            std::ptr::copy_nonoverlapping(sub_pidl, sub_bytes.as_mut_ptr(), sub_sz);
            std::ptr::copy_nonoverlapping(file_pidl, file_bytes.as_mut_ptr(), file_sz);

            let mock_full = new_mock_full_enum(vec![sub_bytes.clone(), file_bytes.clone()], None);
            let mut enum_raw: *mut c_void = null_mut();
            assert_eq!(
                EnumShellItemsFromEnumFullIdList(mock_full.as_ptr(), &mut enum_raw),
                S_OK
            );
            let enum_items = ComPtr::from_raw(enum_raw).unwrap();

            // Invalid Next(celt=2, rgelt, NULL) -> E_INVALIDARG.
            let mut pair: [*mut c_void; 2] = [null_mut(); 2];
            assert_eq!(
                com_call_slot(enum_items.as_ptr(), 3, 2, pair.as_mut_ptr() as u64, 0),
                E_INVALIDARG
            );
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(
                    enum_items.as_ptr(),
                    3,
                    2,
                    pair.as_mut_ptr() as u64,
                    &mut fetched as *mut u32 as u64,
                ),
                S_OK
            );
            assert_eq!(fetched, 2);
            let i0 = ComPtr::from_raw(pair[0]).unwrap();
            let i1 = ComPtr::from_raw(pair[1]).unwrap();
            assert!(shell_item_fs_path(i0.as_ptr()).eq_ignore_ascii_case(&sub_win));
            assert!(shell_item_fs_path(i1.as_ptr()).eq_ignore_ascii_case(&file_win));

            // Reset + Skip(1) + Next(1, ..., NULL) returns second item.
            assert_eq!(com_call_slot(enum_items.as_ptr(), 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(enum_items.as_ptr(), 4, 1, 0, 0), S_OK);
            let mut one: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    enum_items.as_ptr(),
                    3,
                    1,
                    &mut one as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let one = ComPtr::from_raw(one).unwrap();
            assert!(shell_item_fs_path(one.as_ptr()).eq_ignore_ascii_case(&file_win));

            // Clone returns E_NOTIMPL.
            let mut clone_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    enum_items.as_ptr(),
                    6,
                    &mut clone_out as *mut *mut c_void as u64,
                    0,
                    0,
                ),
                E_NOTIMPL
            );
            assert!(clone_out.is_null());

            // IObjectWithSite roundtrip.
            let ows = enum_items.query_interface(&IID_IOBJECT_WITH_SITE).unwrap();
            assert_eq!(
                com_call_slot(ows.as_ptr(), 3, ftc.as_ptr() as u64, 0, 0),
                S_OK
            );
            let mut got_site: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    ows.as_ptr(),
                    4,
                    &IID_IFREE_THREADED_ITEM_CONTAINER as *const Guid as u64,
                    &mut got_site as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let got_site = ComPtr::from_raw(got_site).unwrap();
            assert_eq!(got_site.as_ptr(), ftc.as_ptr());

            // Mid-batch error leaves output array zeroed with no leaks.
            let failing_full = new_mock_full_enum(vec![sub_bytes, file_bytes], Some(1));
            let mut fail_enum_raw: *mut c_void = null_mut();
            assert_eq!(
                EnumShellItemsFromEnumFullIdList(failing_full.as_ptr(), &mut fail_enum_raw),
                S_OK
            );
            let fail_enum = ComPtr::from_raw(fail_enum_raw).unwrap();
            let mut fail_pair = [1usize as *mut c_void; 2];
            let mut fail_fetched = 99u32;
            assert_eq!(
                com_call_slot(
                    fail_enum.as_ptr(),
                    3,
                    2,
                    fail_pair.as_mut_ptr() as u64,
                    &mut fail_fetched as *mut u32 as u64,
                ),
                E_FAIL
            );
            assert_eq!(fail_fetched, 0);
            assert!(fail_pair[0].is_null() && fail_pair[1].is_null());

            shell32::ILFree(file_pidl);
            shell32::ILFree(sub_pidl);
        }
    }
}
