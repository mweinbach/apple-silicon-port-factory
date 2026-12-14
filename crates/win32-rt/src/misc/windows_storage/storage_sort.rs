//! Verified `windows.storage.dll` sort-column array and FS-folder slow-column exports:
//! - `CreateSortColumnArray` (Win11 `#161`, RVA `0x1ce860`)
//! - `STORAGE_CreateSortColumnArrayFromListDesc` (Win11 `#541`, RVA `0x51ea10` -> `0x1801cd9c0`)
//! - `CFSFolder_AdjustForSlowColumn` (Win11 `#108`, RVA `0x326fe0` -> `0x180109dbc`)
//!
//! All 3 exports are stubs in Wine 12 `windows.storage.spec`. ABI, QITAB/IIDs, vtable
//! layouts, error codes, and the 104-entry FS folder column-flag tables (`0x180645e20`,
//! `0x1806405a0`) were verified read-only via `xcrun llvm-objdump` against x64
//! `windows.storage.dll` and Windows SDK `shobjidl.h` / `shtypes.h` / `propsys.h`.

use crate::com::{guid, read_guid, register_vtable_once, write_null_out, Guid, IID_IUnknown};
use crate::misc::combase::interface::method as validate_iface_slot;
use crate::misc::shell32;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, read_unaligned};
use std::sync::atomic::{fence, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const MAX_SORT_COLUMNS: usize = 4;
const MAX_LIST_DESC_SCAN: u32 = 64;

// Verified SHCOLSTATEF bits from shtypes.idl / CFSFolder_AdjustForSlowColumn (0x180109e5d).
const SHCOLSTATE_SLOW: u32 = 0x0000_0020;
const SHCOLSTATE_EXTENDED: u32 = 0x0000_0040;
const SHCOLSTATE_SECONDARYUI: u32 = 0x0002_0000;
const SHCOLSTATE_SLOW_DEFAULT_OR: u32 =
    SHCOLSTATE_SLOW | SHCOLSTATE_EXTENDED | SHCOLSTATE_SECONDARYUI;
const FS_COL_FLAG_SEARCH_PROTOCOL_SLOW: u32 = 0x8000_0000;

// Verified IIDs from windows.storage.dll .rdata QITAB (0x180638a10) & call sites.
const IID_ISORT_PROPERTY_ARRAY: Guid = guid("7c063b2e-1d24-40b4-ac0b-d349a6dbf779");
const IID_ISORT_COLUMN_ARRAY: Guid = guid("6dfc60fb-f2e9-459b-beb5-288f1a7c7d54");
const IID_ISORT_COLUMN_ARRAY_INIT: Guid = guid("e70c4a71-a5a1-40f2-84eb-9a9081e246a9");
const IID_IPROPERTY_DESCRIPTION: Guid = guid("6f79d558-3e96-4549-a1d1-7d75d2288814");

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

const _: () = assert!(size_of::<PropertyKey>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SortColumn {
    propkey: PropertyKey,
    direction: i32,
}

const _: () = assert!(size_of::<SortColumn>() == 24);

// ---------------------------------------------------------------------------
// Checked unaligned guest memory & executable COM slot helpers
// ---------------------------------------------------------------------------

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

unsafe fn call_checked_slot_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let target = match validate_iface_slot(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(target, obj as u64, a(0), a(1), a(2), a(3), a(4), a(5), a(6)) as HRESULT
}

unsafe fn safe_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    if let Ok(target) = validate_iface_slot(obj, 2) {
        let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

struct SafeComGuard(*mut c_void);

impl Drop for SafeComGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { safe_release(self.0) };
            self.0 = null_mut();
        }
    }
}

// ---------------------------------------------------------------------------
// `CSortColumnArray` (`IUnknown`, `ISortColumnArray`, `ISortColumnArrayInit`)
// Verified from `windows.storage.dll` 0x1801ce860..0x1801cece4, 0x1802d0d10,
// 0x1802946c0, 0x1802eb1e0, and QITAB 0x180638a10.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SortColumnState {
    flags: u32,
    count: u32,
    columns: [SortColumn; MAX_SORT_COLUMNS],
    from_sort_column: bool,
}

#[repr(C)]
struct SortColumnArrayObj {
    vtbl_unknown: *const usize, // offset 0x00: canonical IUnknown identity (3 slots)
    vtbl_array: *const usize,   // offset 0x08: ISortColumnArray (6 slots)
    vtbl_init: *const usize,    // offset 0x10: ISortColumnArrayInit (4 slots)
    refs: AtomicU32,
    state: Mutex<SortColumnState>,
}

static SCA_UNK_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
static SCA_ARRAY_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static SCA_INIT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn sca_from_array(p: *mut c_void) -> *mut SortColumnArrayObj {
    p.cast::<u8>()
        .sub(offset_of!(SortColumnArrayObj, vtbl_array))
        .cast::<SortColumnArrayObj>()
}

unsafe fn sca_from_init(p: *mut c_void) -> *mut SortColumnArrayObj {
    p.cast::<u8>()
        .sub(offset_of!(SortColumnArrayObj, vtbl_init))
        .cast::<SortColumnArrayObj>()
}

unsafe fn sca_add_ref_base(base: *mut SortColumnArrayObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    (*base).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn sca_release_base(base: *mut SortColumnArrayObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    let prev = (*base).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        fence(Ordering::Acquire);
        drop(Box::from_raw(base));
        return 0;
    }
    prev.saturating_sub(1)
}

unsafe fn sca_qi_base(
    base: *mut SortColumnArrayObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if base.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let from_sort_column = (*base)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .from_sort_column;
    // Verified at 0x1801ceaa3..0x1801ceaf3: once initialized from 24-byte SORTCOLUMN
    // entries (`[this + 0xa4] != 0`), QI rejects the 32-byte IID_ISORT_PROPERTY_ARRAY.
    if from_sort_column && iid == IID_ISORT_PROPERTY_ARRAY {
        return E_NOINTERFACE;
    }
    let iface: *mut c_void = if iid == IID_IUnknown {
        base.cast()
    } else if iid == IID_ISORT_COLUMN_ARRAY {
        base.cast::<u8>()
            .add(offset_of!(SortColumnArrayObj, vtbl_array))
            .cast()
    } else if iid == IID_ISORT_COLUMN_ARRAY_INIT {
        base.cast::<u8>()
            .add(offset_of!(SortColumnArrayObj, vtbl_init))
            .cast()
    } else {
        return E_NOINTERFACE;
    };
    sca_add_ref_base(base);
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn sca_initialize_base(
    base: *mut SortColumnArrayObj,
    flags: u32,
    rg_sort_columns: *const SortColumn,
    c_columns: u32,
) -> HRESULT {
    if base.is_null() {
        return E_POINTER;
    }
    let count = c_columns as usize;
    if count > MAX_SORT_COLUMNS {
        return E_UNEXPECTED;
    }
    let mut local_cols = [SortColumn::default(); MAX_SORT_COLUMNS];
    if count > 0 {
        if rg_sort_columns.is_null() || !shell32::accessible(rg_sort_columns, count, false) {
            return E_INVALIDARG;
        }
        for (i, dst) in local_cols.iter_mut().take(count).enumerate() {
            *dst = read_unaligned(rg_sort_columns.add(i));
        }
    }
    let mut st = (*base).state.lock().unwrap_or_else(|e| e.into_inner());
    st.flags = flags;
    st.count = c_columns;
    st.columns = local_cols;
    st.from_sort_column = true;
    S_OK
}

unsafe extern "win64" fn sca_unk_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    sca_qi_base(this.cast(), riid, ppv)
}

unsafe extern "win64" fn sca_unk_add_ref(this: *mut c_void) -> u32 {
    sca_add_ref_base(this.cast())
}

unsafe extern "win64" fn sca_unk_release(this: *mut c_void) -> u32 {
    sca_release_base(this.cast())
}

unsafe extern "win64" fn sca_arr_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    }
    sca_qi_base(sca_from_array(this), riid, ppv)
}

unsafe extern "win64" fn sca_arr_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    sca_add_ref_base(sca_from_array(this))
}

unsafe extern "win64" fn sca_arr_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    sca_release_base(sca_from_array(this))
}

unsafe extern "win64" fn sca_arr_get_count(this: *mut c_void, pc_columns: *mut u32) -> HRESULT {
    if this.is_null() || pc_columns.is_null() || !shell32::accessible(pc_columns, 1, true) {
        return E_POINTER;
    }
    let base = sca_from_array(this);
    let count = (*base)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .count;
    pc_columns.write_unaligned(count);
    S_OK
}

unsafe extern "win64" fn sca_arr_get_at(
    this: *mut c_void,
    index: u32,
    psc: *mut SortColumn,
) -> HRESULT {
    if this.is_null() || psc.is_null() || !shell32::accessible(psc, 1, true) {
        return E_POINTER;
    }
    let base = sca_from_array(this);
    let st = (*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let idx = index as usize;
    if idx < (st.count as usize) && idx < MAX_SORT_COLUMNS {
        let col = st.columns[idx];
        drop(st);
        psc.write_unaligned(col);
        S_OK
    } else {
        drop(st);
        psc.write_unaligned(SortColumn::default());
        E_UNEXPECTED
    }
}

unsafe extern "win64" fn sca_arr_get_sort_type(
    this: *mut c_void,
    p_sort_type: *mut u32,
) -> HRESULT {
    if this.is_null() || p_sort_type.is_null() || !shell32::accessible(p_sort_type, 1, true) {
        return E_POINTER;
    }
    let base = sca_from_array(this);
    let flags = (*base)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .flags;
    p_sort_type.write_unaligned(flags);
    S_OK
}

unsafe extern "win64" fn sca_init_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    }
    sca_qi_base(sca_from_init(this), riid, ppv)
}

unsafe extern "win64" fn sca_init_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    sca_add_ref_base(sca_from_init(this))
}

unsafe extern "win64" fn sca_init_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    sca_release_base(sca_from_init(this))
}

unsafe extern "win64" fn sca_init_initialize(
    this: *mut c_void,
    flags: u32,
    rg_sort_columns: *const SortColumn,
    c_columns: u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    sca_initialize_base(sca_from_init(this), flags, rg_sort_columns, c_columns)
}

fn sca_vtbls() -> (*const usize, *const usize, *const usize) {
    let unk = register_vtable_once(&SCA_UNK_VTBL, || {
        [
            sca_unk_qi as *const () as usize,
            sca_unk_add_ref as *const () as usize,
            sca_unk_release as *const () as usize,
        ]
    });
    let arr = register_vtable_once(&SCA_ARRAY_VTBL, || {
        [
            sca_arr_qi as *const () as usize,
            sca_arr_add_ref as *const () as usize,
            sca_arr_release as *const () as usize,
            sca_arr_get_count as *const () as usize,
            sca_arr_get_at as *const () as usize,
            sca_arr_get_sort_type as *const () as usize,
        ]
    });
    let init = register_vtable_once(&SCA_INIT_VTBL, || {
        [
            sca_init_qi as *const () as usize,
            sca_init_add_ref as *const () as usize,
            sca_init_release as *const () as usize,
            sca_init_initialize as *const () as usize,
        ]
    });
    (unk, arr, init)
}

// ---------------------------------------------------------------------------
// Export 1: `CreateSortColumnArray` (Win11 #161, RVA 0x1ce860)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateSortColumnArray(
    flags: u32,
    rg_sort_columns: *const c_void,
    c_columns: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let (vtbl_unknown, vtbl_array, vtbl_init) = sca_vtbls();
    let obj = Box::into_raw(Box::new(SortColumnArrayObj {
        vtbl_unknown,
        vtbl_array,
        vtbl_init,
        refs: AtomicU32::new(1),
        state: Mutex::new(SortColumnState::default()),
    }));
    let mut hr = sca_initialize_base(obj, flags, rg_sort_columns.cast(), c_columns);
    if hr >= 0 {
        hr = sca_qi_base(obj, riid, ppv);
    }
    sca_release_base(obj);
    hr
}

// ---------------------------------------------------------------------------
// Export 2: `STORAGE_CreateSortColumnArrayFromListDesc`
// (Win11 #541, RVA 0x51ea10 -> 0x1801cd9c0)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn STORAGE_CreateSortColumnArrayFromListDesc(
    pld: *mut c_void,
    ppsca: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsca) {
        return hr;
    }
    if pld.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = validate_iface_slot(pld, 7) {
        return hr;
    }
    let mut cols: Vec<SortColumn> = Vec::new();
    for idx in 0..MAX_LIST_DESC_SCAN {
        let mut pkey = PropertyKey::default();
        let mut direction: i32 = 0;
        let hr = call_checked_slot_hr(
            pld,
            7,
            &[
                idx as u64,
                &mut pkey as *mut PropertyKey as u64,
                &mut direction as *mut i32 as u64,
            ],
        );
        if hr < 0 {
            break;
        }
        cols.push(SortColumn {
            propkey: pkey,
            direction,
        });
    }
    if cols.is_empty() {
        return E_INVALIDARG;
    }
    CreateSortColumnArray(
        0,
        cols.as_ptr().cast(),
        cols.len() as u32,
        &IID_ISORT_COLUMN_ARRAY,
        ppsca,
    )
}

// ---------------------------------------------------------------------------
// Export 3: `CFSFolder_AdjustForSlowColumn`
// (Win11 #108, RVA 0x326fe0 -> 0x180109dbc)
//
// Exact 104-entry FS folder PROPERTYKEY -> SHCOLSTATEF table verified from
// windows.storage.dll .rdata:
// - Table 1 (`0x180645e20`, 0x39 = 57 entries)
// - Table 2 (`0x1806405a0`, 0x2f = 47 entries)
// ---------------------------------------------------------------------------

const FS_FOLDER_COLUMN_FLAGS: &[(Guid, u32, u32)] = &[
    // Table 1 (0x180645e20, 57 entries)
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 0, 0x0000_0000),
    (
        guid("dfb9a04d-362f-4ca3-b30b-0254b17b5b84"),
        100,
        0x0000_0000,
    ),
    (
        guid("006fdbaa-864f-4d1c-a8e8-e62772e454fe"),
        11,
        0x0000_0020,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        21,
        0x0000_0000,
    ),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 2, 0x0000_0000),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 6, 0x0000_0000),
    (guid("9b174b35-40ff-11d2-a27e-00c04fc30871"), 2, 0x0000_0020),
    (guid("9b174b35-40ff-11d2-a27e-00c04fc30871"), 3, 0x0000_0020),
    (guid("9b174b35-40ff-11d2-a27e-00c04fc30871"), 5, 0x0000_0020),
    (
        guid("9b174b35-40ff-11d2-a27e-00c04fc30871"),
        10,
        0x0000_0020,
    ),
    (
        guid("3d75e4f5-a391-4952-81f7-c7072fe53025"),
        100,
        0x0000_0000,
    ),
    (guid("0be3fd71-3f87-40e0-aead-0294cf674635"), 2, 0x0000_0000),
    (
        guid("c9944a21-a406-48fe-8225-aec7e24c211b"),
        16,
        0x0000_0000,
    ),
    (
        guid("5cbf2787-48cf-4208-b90e-ee5e5d420294"),
        25,
        0x0000_0020,
    ),
    (
        guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"),
        33,
        0x0000_0000,
    ),
    (guid("5d76b67f-9b3d-44bb-b6ae-25da4f638a67"), 2, 0x0000_0000),
    (
        guid("23620678-ccd4-47c0-9963-95a8405678a3"),
        101,
        0x0000_0000,
    ),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 1, 0x0000_0000),
    (
        guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"),
        34,
        0x0000_0000,
    ),
    (
        guid("23620678-ccd4-47c0-9963-95a8405678a3"),
        100,
        0x0000_0000,
    ),
    (
        guid("1e3ee840-bc2b-476c-8237-2acd1a839b22"),
        23,
        0x0000_0000,
    ),
    (
        guid("c9944a21-a406-48fe-8225-aec7e24c211b"),
        502,
        0x0000_0000,
    ),
    (
        guid("c9944a21-a406-48fe-8225-aec7e24c211b"),
        503,
        0x0000_0000,
    ),
    (
        guid("c9944a21-a406-48fe-8225-aec7e24c211b"),
        510,
        0x0000_0000,
    ),
    (
        guid("c9944a21-a406-48fe-8225-aec7e24c211b"),
        511,
        0x0000_0000,
    ),
    (guid("ed2631a8-795c-4496-b5d6-c480b170710b"), 2, 0x0000_0000),
    (guid("560c36c0-503a-11cf-baa1-00004c752a9a"), 2, 0x0000_0000),
    (
        guid("7bd5533e-af15-44db-b8c8-bd6624e1d032"),
        25,
        0x0000_0020,
    ),
    (
        guid("7bd5533e-af15-44db-b8c8-bd6624e1d032"),
        26,
        0x0000_0020,
    ),
    (
        guid("7bd5533e-af15-44db-b8c8-bd6624e1d032"),
        27,
        0x0000_0020,
    ),
    (
        guid("7bd5533e-af15-44db-b8c8-bd6624e1d032"),
        28,
        0x0000_0020,
    ),
    (
        guid("7bd5533e-af15-44db-b8c8-bd6624e1d032"),
        29,
        0x0000_0020,
    ),
    (
        guid("7bd5533e-af15-44db-b8c8-bd6624e1d032"),
        30,
        0x0000_0020,
    ),
    (guid("49eb6558-c09c-46dc-8668-1f848c290d0b"), 3, 0x0000_0000),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        108,
        0x0000_0000,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        119,
        0x0000_0000,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        112,
        0x0000_0020,
    ),
    (guid("b2f9b9d6-fec4-4dd5-94d7-8957488c807b"), 3, 0x0000_0020),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        127,
        0x0000_0000,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        18,
        0x0000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        103,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        104,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        105,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        106,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        100,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        110,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        109,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        117,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        118,
        0x8000_0020,
    ),
    (guid("e77e90df-6271-4f5b-834f-2dd1f245dda4"), 2, 0x8000_0020),
    (guid("e77e90df-6271-4f5b-834f-2dd1f245dda4"), 3, 0x8000_0020),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        120,
        0x0000_0020,
    ),
    (guid("e77e90df-6271-4f5b-834f-2dd1f245dda4"), 4, 0x8000_0020),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        130,
        0x8000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        131,
        0x0000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        132,
        0x0000_0020,
    ),
    (guid("4f85567e-fff0-4df5-b1d9-98b314ff0729"), 6, 0x0000_0000),
    // Table 2 (0x1806405a0, 47 entries)
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        12,
        0x0000_0000,
    ),
    (
        guid("41cf5ae0-f75a-4806-bd87-59c7d9248eb9"),
        100,
        0x0000_0000,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        10,
        0x0000_0000,
    ),
    (
        guid("6b8da074-3b5c-43bc-886f-0a2cdce00b6f"),
        100,
        0x0000_0000,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        14,
        0x0000_0000,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        15,
        0x0000_0000,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        16,
        0x0000_0000,
    ),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 9, 0x0000_0020),
    (
        guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"),
        11,
        0x0000_0000,
    ),
    (
        guid("e4f10a3c-49e6-405d-8288-a23bd4eeaa6c"),
        100,
        0x0000_0000,
    ),
    (guid("b725f130-47ef-101a-a5f1-02608c9eebac"), 4, 0x0000_0000),
    (
        guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"),
        24,
        0x0000_0000,
    ),
    (
        guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"),
        30,
        0x0000_0000,
    ),
    (guid("e3e0584c-b788-4a5a-bb20-7f5a44c9acdd"), 7, 0x0000_0000),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 8, 0x0000_0000),
    (guid("b725f130-47ef-101a-a5f1-02608c9eebac"), 2, 0x0000_0000),
    (guid("e3e0584c-b788-4a5a-bb20-7f5a44c9acdd"), 6, 0x0000_0000),
    (
        guid("dabd30ed-0043-4789-a7f8-d013a4736622"),
        100,
        0x0000_0000,
    ),
    (
        guid("446d16b1-8dad-4870-a748-402ea43d788c"),
        100,
        0x0000_0000,
    ),
    (guid("1e3ee840-bc2b-476c-8237-2acd1a839b22"), 3, 0x0000_0000),
    (guid("9b174b34-40ff-11d2-a27e-00c04fc30871"), 4, 0x0000_0020),
    (
        guid("ef884c5b-2bfe-41bb-aae5-76eedf4f9902"),
        200,
        0x0000_0020,
    ),
    (
        guid("ef884c5b-2bfe-41bb-aae5-76eedf4f9902"),
        300,
        0x0000_0020,
    ),
    (
        guid("ef884c5b-2bfe-41bb-aae5-76eedf4f9902"),
        400,
        0x0000_0020,
    ),
    (
        guid("ef884c5b-2bfe-41bb-aae5-76eedf4f9902"),
        100,
        0x0000_0020,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        13,
        0x0000_0000,
    ),
    (guid("8d72aca1-0716-419a-9ac1-acb07b18dc32"), 2, 0x0000_0000),
    (guid("b9b4b3fc-2b51-4a42-b5d8-324146afcf25"), 2, 0x0000_0020),
    (guid("7a7d76f4-b630-4bd7-95ff-37cc51a975c9"), 2, 0x0000_0020),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 5, 0x0000_0020),
    (guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"), 4, 0x0000_0020),
    (
        guid("6d24888f-4718-4bda-afed-ea0fb4386cd8"),
        100,
        0x0000_0020,
    ),
    (
        guid("a94688b6-7d9f-4570-a648-e3dfc0ab2b3f"),
        100,
        0x0000_0020,
    ),
    (
        guid("28636aa6-953d-11d2-b5d6-00c04fd918d0"),
        25,
        0x0000_0000,
    ),
    (guid("d6942081-d53b-443d-ad47-5e059d9cd27a"), 2, 0x0000_0000),
    (guid("b9b4b3fc-2b51-4a42-b5d8-324146afcf25"), 8, 0x0000_0020),
    (
        guid("502cfeab-47eb-459c-b960-e6d8728f7701"),
        100,
        0x0000_0020,
    ),
    (
        guid("fcfb52aa-c1e5-4cd8-88bc-f80fd7390f20"),
        100,
        0x0000_0020,
    ),
    (
        guid("446d16b1-8dad-4870-a748-402ea43d788c"),
        104,
        0x0000_0020,
    ),
    (
        guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        24,
        0x0000_0000,
    ),
    (guid("b2f9b9d6-fec4-4dd5-94d7-8957488c807b"), 2, 0x0000_0000),
    (
        guid("5f5aff6a-37e5-4780-97ea-80c7565cf535"),
        34,
        0x0000_0020,
    ),
    (
        guid("de621b8f-e125-43a3-a32d-5665446d632a"),
        25,
        0x0000_0020,
    ),
    (
        guid("38d43380-d418-4830-84d5-46935a81c5c6"),
        32,
        0x0000_0020,
    ),
    (
        guid("502cfeab-47eb-459c-b960-e6d8728f7701"),
        101,
        0x0000_0020,
    ),
    (
        guid("502cfeab-47eb-459c-b960-e6d8728f7701"),
        102,
        0x0000_0020,
    ),
    (
        guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        129,
        0x0000_0000,
    ),
];

fn is_process_search_protocol_host() -> bool {
    let mut buf = [0u16; 260];
    let len = unsafe {
        crate::kernel32::module::GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32)
    } as usize;
    if len == 0 || len >= buf.len() {
        return false;
    }
    let full = String::from_utf16_lossy(&buf[..len]);
    let base = full.rsplit(['\\', '/']).next().unwrap_or(&full);
    base.eq_ignore_ascii_case("SearchProtocolHost.exe")
}

fn lookup_fs_column_flags_for_host(pkey: &PropertyKey, is_search_protocol_host: bool) -> u32 {
    for &(fmtid, pid, flags) in FS_FOLDER_COLUMN_FLAGS {
        if pid == pkey.pid && fmtid == pkey.fmtid {
            if (flags & FS_COL_FLAG_SEARCH_PROTOCOL_SLOW) != 0 && is_search_protocol_host {
                return SHCOLSTATE_SLOW_DEFAULT_OR;
            }
            return flags;
        }
    }
    SHCOLSTATE_SLOW_DEFAULT_OR
}

pub unsafe extern "win64" fn CFSFolder_AdjustForSlowColumn(
    ppdl: *mut c_void,
    i_elem: u32,
    pcs_flags: *mut u32,
) {
    if pcs_flags.is_null() || !shell32::accessible(pcs_flags, 1, true) {
        return;
    }
    if ppdl.is_null() || validate_iface_slot(ppdl, 4).is_err() {
        return;
    }
    let mut prop_desc: *mut c_void = null_mut();
    let iid = IID_IPROPERTY_DESCRIPTION;
    let hr_at = call_checked_slot_hr(
        ppdl,
        4,
        &[
            i_elem as u64,
            &iid as *const Guid as u64,
            &mut prop_desc as *mut *mut c_void as u64,
        ],
    );
    let _guard = SafeComGuard(prop_desc);
    if hr_at < 0 || prop_desc.is_null() {
        return;
    }
    let mut pkey = PropertyKey::default();
    let hr_key = call_checked_slot_hr(prop_desc, 3, &[&mut pkey as *mut PropertyKey as u64]);
    if hr_key < 0 {
        return;
    }
    let add_flags = lookup_fs_column_flags_for_host(&pkey, is_process_search_protocol_host());
    if shell32::accessible(pcs_flags, 1, true) {
        let cur = read_unaligned(pcs_flags);
        pcs_flags.write_unaligned(cur | add_flags);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::propsys::PSGetPropertyDescriptionListFromString;
    use crate::strings::to_wide_z;
    use crate::types::{E_FAIL, E_NOTIMPL};
    use std::ptr::null;

    const IID_IPROPERTY_DESCRIPTION_LIST: Guid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");
    const IID_BOGUS: Guid = guid("11111111-2222-3333-4444-555555555555");

    const PKEY_ITEM_NAME_DISPLAY: PropertyKey = PropertyKey {
        fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        pid: 10,
    };
    const PKEY_SIZE: PropertyKey = PropertyKey {
        fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        pid: 12,
    };
    const PKEY_DATE_MODIFIED: PropertyKey = PropertyKey {
        fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        pid: 14,
    };
    const PKEY_TITLE: PropertyKey = PropertyKey {
        fmtid: guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9"),
        pid: 2,
    };
    const PKEY_STORAGE_PROVIDER_STATUS: PropertyKey = PropertyKey {
        fmtid: guid("fceff153-e839-4cf3-a9e7-ea22832094b8"),
        pid: 103,
    };

    #[repr(C)]
    struct MockListDesc {
        vtbl: *const usize,
        refs: u32,
        calls: u32,
        infinite: bool,
        cols: [SortColumn; 5],
        len: u32,
    }

    unsafe extern "win64" fn mld_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mld_add_ref(this: *mut c_void) -> u32 {
        let obj = &mut *this.cast::<MockListDesc>();
        obj.refs += 1;
        obj.refs
    }

    unsafe extern "win64" fn mld_release(this: *mut c_void) -> u32 {
        let obj = &mut *this.cast::<MockListDesc>();
        obj.refs = obj.refs.saturating_sub(1);
        obj.refs
    }

    unsafe extern "win64" fn mld_unused(_this: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mld_get_sort_column(
        this: *mut c_void,
        idx: u32,
        pkey: *mut PropertyKey,
        dir: *mut i32,
    ) -> HRESULT {
        let obj = &mut *this.cast::<MockListDesc>();
        obj.calls += 1;
        if obj.infinite {
            pkey.write_unaligned(PKEY_ITEM_NAME_DISPLAY);
            dir.write_unaligned(1);
            return S_OK;
        }
        if idx >= obj.len {
            return E_FAIL;
        }
        let c = obj.cols[idx as usize];
        pkey.write_unaligned(c.propkey);
        dir.write_unaligned(c.direction);
        S_OK
    }

    static MOCK_LD_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    fn mock_ld_vtbl() -> *const usize {
        register_vtable_once(&MOCK_LD_VTBL, || {
            [
                mld_qi as *const () as usize,
                mld_add_ref as *const () as usize,
                mld_release as *const () as usize,
                mld_unused as *const () as usize,
                mld_unused as *const () as usize,
                mld_unused as *const () as usize,
                mld_unused as *const () as usize,
                mld_get_sort_column as *const () as usize,
            ]
        })
    }

    #[repr(C)]
    struct MockPropDesc {
        vtbl: *const usize,
        refs: u32,
        releases: u32,
        key: PropertyKey,
        fail_key: bool,
    }

    unsafe extern "win64" fn mpd_add_ref(this: *mut c_void) -> u32 {
        let obj = &mut *this.cast::<MockPropDesc>();
        obj.refs += 1;
        obj.refs
    }

    unsafe extern "win64" fn mpd_release(this: *mut c_void) -> u32 {
        let obj = &mut *this.cast::<MockPropDesc>();
        obj.releases += 1;
        obj.refs = obj.refs.saturating_sub(1);
        obj.refs
    }

    unsafe extern "win64" fn mpd_get_property_key(
        this: *mut c_void,
        out_key: *mut PropertyKey,
    ) -> HRESULT {
        let obj = &*this.cast::<MockPropDesc>();
        if obj.fail_key {
            return E_FAIL;
        }
        out_key.write_unaligned(obj.key);
        S_OK
    }

    static MOCK_PD_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    fn mock_pd_vtbl() -> *const usize {
        register_vtable_once(&MOCK_PD_VTBL, || {
            [
                mld_qi as *const () as usize,
                mpd_add_ref as *const () as usize,
                mpd_release as *const () as usize,
                mpd_get_property_key as *const () as usize,
            ]
        })
    }

    #[repr(C)]
    struct MockPropDescList {
        vtbl: *const usize,
        desc: *mut MockPropDesc,
        fail_at: bool,
        write_desc_on_fail: bool,
        saw_pd_iid: bool,
    }

    unsafe extern "win64" fn mpdl_get_count(_this: *mut c_void, out: *mut u32) -> HRESULT {
        out.write_unaligned(1);
        S_OK
    }

    unsafe extern "win64" fn mpdl_get_at(
        this: *mut c_void,
        _idx: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &mut *this.cast::<MockPropDescList>();
        obj.saw_pd_iid = read_guid(riid) == Some(IID_IPROPERTY_DESCRIPTION);
        if obj.fail_at {
            if obj.write_desc_on_fail && !obj.desc.is_null() {
                (*obj.desc).refs += 1;
                ppv.write_unaligned(obj.desc.cast());
            } else {
                ppv.write_unaligned(null_mut());
            }
            return E_FAIL;
        }
        (*obj.desc).refs += 1;
        ppv.write_unaligned(obj.desc.cast());
        S_OK
    }

    static MOCK_PDL_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    fn mock_pdl_vtbl() -> *const usize {
        register_vtable_once(&MOCK_PDL_VTBL, || {
            [
                mld_qi as *const () as usize,
                mld_unused as *const () as usize,
                mld_unused as *const () as usize,
                mpdl_get_count as *const () as usize,
                mpdl_get_at as *const () as usize,
            ]
        })
    }

    #[test]
    fn create_sort_column_array_roundtrips_interfaces_and_unaligned_buffers() {
        let _mount = crate::path::tests::temp_mount(r"C:\Temp\ws_storage_sort_create");
        unsafe {
            let cols = [
                SortColumn {
                    propkey: PKEY_ITEM_NAME_DISPLAY,
                    direction: 1,
                },
                SortColumn {
                    propkey: PKEY_SIZE,
                    direction: -1,
                },
            ];
            let mut in_raw = [0x5Au8; 2 + size_of::<SortColumn>() * 2];
            let unaligned_in = in_raw.as_mut_ptr().add(1).cast::<SortColumn>();
            unaligned_in.write_unaligned(cols[0]);
            unaligned_in.add(1).write_unaligned(cols[1]);

            let mut out_raw = [0xA5u8; 2 + size_of::<*mut c_void>()];
            let unaligned_out = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();

            assert_eq!(
                CreateSortColumnArray(
                    1,
                    unaligned_in.cast(),
                    2,
                    &IID_ISORT_COLUMN_ARRAY,
                    unaligned_out
                ),
                S_OK
            );
            assert_eq!((out_raw[0], out_raw[out_raw.len() - 1]), (0xA5, 0xA5));
            let sca = unaligned_out.read_unaligned();
            assert!(!sca.is_null());

            // Unaligned GetCount & GetSortType.
            let mut u32_raw = [0x3Cu8; 6];
            let unaligned_u32 = u32_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(com_call_slot(sca, 3, unaligned_u32 as u64, 0, 0), S_OK);
            assert_eq!((u32_raw[0], u32_raw[5]), (0x3C, 0x3C));
            assert_eq!(unaligned_u32.read_unaligned(), 2);

            assert_eq!(com_call_slot(sca, 5, unaligned_u32 as u64, 0, 0), S_OK);
            assert_eq!((u32_raw[0], u32_raw[5]), (0x3C, 0x3C));
            assert_eq!(unaligned_u32.read_unaligned(), 1);

            // Unaligned GetAt for valid and out-of-range indices.
            let mut col_raw = [0xCCu8; 2 + size_of::<SortColumn>()];
            let unaligned_col = col_raw.as_mut_ptr().add(1).cast::<SortColumn>();
            assert_eq!(com_call_slot(sca, 4, 0, unaligned_col as u64, 0), S_OK);
            assert_eq!((col_raw[0], col_raw[col_raw.len() - 1]), (0xCC, 0xCC));
            assert_eq!(unaligned_col.read_unaligned(), cols[0]);

            assert_eq!(com_call_slot(sca, 4, 1, unaligned_col as u64, 0), S_OK);
            assert_eq!(unaligned_col.read_unaligned(), cols[1]);

            assert_eq!(
                com_call_slot(sca, 4, 2, unaligned_col as u64, 0),
                E_UNEXPECTED
            );
            assert_eq!((col_raw[0], col_raw[col_raw.len() - 1]), (0xCC, 0xCC));
            assert_eq!(unaligned_col.read_unaligned(), SortColumn::default());

            // COM identity and blocked 32-byte IID_ISORT_PROPERTY_ARRAY.
            let mut unk_from_arr: *mut c_void = null_mut();
            let mut init_iface: *mut c_void = null_mut();
            let mut unk_from_init: *mut c_void = null_mut();
            let mut blocked: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(sca, &IID_IUnknown, &mut unk_from_arr), S_OK);
            assert_eq!(
                com_call_qi(sca, &IID_ISORT_COLUMN_ARRAY_INIT, &mut init_iface),
                S_OK
            );
            assert_eq!(
                com_call_qi(init_iface, &IID_IUnknown, &mut unk_from_init),
                S_OK
            );
            assert_eq!(unk_from_arr, unk_from_init);
            assert_eq!(
                com_call_qi(sca, &IID_ISORT_PROPERTY_ARRAY, &mut blocked),
                E_NOINTERFACE
            );
            assert!(blocked.is_null());

            // Re-initialize via ISortColumnArrayInit with 4 entries; rejecting 5 keeps existing state.
            let four = [
                SortColumn {
                    propkey: PKEY_ITEM_NAME_DISPLAY,
                    direction: 1,
                },
                SortColumn {
                    propkey: PKEY_SIZE,
                    direction: -1,
                },
                SortColumn {
                    propkey: PKEY_DATE_MODIFIED,
                    direction: -1,
                },
                SortColumn {
                    propkey: PKEY_TITLE,
                    direction: 1,
                },
            ];
            assert_eq!(
                com_call_slot(init_iface, 3, 2, four.as_ptr() as u64, 4),
                S_OK
            );
            assert_eq!(
                com_call_slot(init_iface, 3, 9, four.as_ptr() as u64, 5),
                E_UNEXPECTED
            );
            let mut cnt = 0u32;
            let mut sort_ty = 0u32;
            let mut got3 = SortColumn::default();
            assert_eq!(
                com_call_slot(sca, 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sca, 5, &mut sort_ty as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sca, 4, 3, &mut got3 as *mut SortColumn as u64, 0),
                S_OK
            );
            assert_eq!((cnt, sort_ty, got3), (4, 2, four[3]));

            // Null out-pointer checks on methods.
            assert_eq!(com_call_slot(sca, 3, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(sca, 4, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(sca, 5, 0, 0, 0), E_POINTER);

            assert_eq!(com_call_release(unk_from_init), 3);
            assert_eq!(com_call_release(unk_from_arr), 2);
            assert_eq!(com_call_release(init_iface), 1);
            assert_eq!(com_call_release(sca), 0);

            // Zero-column array is permitted with NULL rgSortColumns.
            let mut empty_sca: *mut c_void = null_mut();
            assert_eq!(
                CreateSortColumnArray(3, null(), 0, &IID_ISORT_COLUMN_ARRAY, &mut empty_sca),
                S_OK
            );
            assert_eq!(
                com_call_slot(empty_sca, 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(empty_sca, 5, &mut sort_ty as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!((cnt, sort_ty), (0, 3));
            assert_eq!(com_call_release(empty_sca), 0);

            // Negative constructor paths.
            assert_eq!(
                CreateSortColumnArray(0, null(), 0, &IID_ISORT_COLUMN_ARRAY, null_mut()),
                E_POINTER
            );
            let mut neg: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CreateSortColumnArray(0, null(), 0, null(), &mut neg),
                E_POINTER
            );
            assert!(neg.is_null());
            neg = 1usize as *mut c_void;
            assert_eq!(
                CreateSortColumnArray(
                    0,
                    four.as_ptr().cast(),
                    5,
                    &IID_ISORT_COLUMN_ARRAY,
                    &mut neg
                ),
                E_UNEXPECTED
            );
            assert!(neg.is_null());
            neg = 1usize as *mut c_void;
            assert_eq!(
                CreateSortColumnArray(0, null(), 1, &IID_ISORT_COLUMN_ARRAY, &mut neg),
                E_INVALIDARG
            );
            assert!(neg.is_null());
            neg = 1usize as *mut c_void;
            assert_eq!(
                CreateSortColumnArray(0, four.as_ptr().cast(), 1, &IID_BOGUS, &mut neg),
                E_NOINTERFACE
            );
            assert!(neg.is_null());
        }
    }

    #[test]
    fn create_sort_column_array_from_list_desc_validates_slots_and_counts() {
        let _mount = crate::path::tests::temp_mount(r"C:\Temp\ws_storage_sort_listdesc");
        unsafe {
            let cols = [
                SortColumn {
                    propkey: PKEY_ITEM_NAME_DISPLAY,
                    direction: 1,
                },
                SortColumn {
                    propkey: PKEY_SIZE,
                    direction: -1,
                },
                SortColumn {
                    propkey: PKEY_DATE_MODIFIED,
                    direction: -1,
                },
                SortColumn {
                    propkey: PKEY_TITLE,
                    direction: 1,
                },
                SortColumn {
                    propkey: PKEY_STORAGE_PROVIDER_STATUS,
                    direction: 1,
                },
            ];

            // Positive 3-column IListDescription with unaligned output pointer.
            let mut ld = MockListDesc {
                vtbl: mock_ld_vtbl(),
                refs: 1,
                calls: 0,
                infinite: false,
                cols,
                len: 3,
            };
            let mut out_raw = [0x6Bu8; 2 + size_of::<*mut c_void>()];
            let unaligned_out = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut ld as *mut MockListDesc).cast(),
                    unaligned_out
                ),
                S_OK
            );
            assert_eq!((out_raw[0], out_raw[out_raw.len() - 1]), (0x6B, 0x6B));
            assert_eq!((ld.calls, ld.refs), (4, 1));
            let sca = unaligned_out.read_unaligned();
            assert!(!sca.is_null());

            let mut cnt = 0u32;
            let mut sort_ty = 99u32;
            assert_eq!(
                com_call_slot(sca, 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sca, 5, &mut sort_ty as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!((cnt, sort_ty), (3, 0));
            for i in 0..3u32 {
                let mut got = SortColumn::default();
                assert_eq!(
                    com_call_slot(sca, 4, i as u64, &mut got as *mut SortColumn as u64, 0),
                    S_OK
                );
                assert_eq!(got, cols[i as usize]);
            }
            assert_eq!(com_call_release(sca), 0);

            // 0 columns -> E_INVALIDARG.
            ld.len = 0;
            ld.calls = 0;
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut ld as *mut MockListDesc).cast(),
                    &mut out
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(ld.calls, 1);

            // 5 columns -> E_UNEXPECTED.
            ld.len = 5;
            ld.calls = 0;
            out = 1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut ld as *mut MockListDesc).cast(),
                    &mut out
                ),
                E_UNEXPECTED
            );
            assert!(out.is_null());
            assert_eq!(ld.calls, 6);

            // Always-succeeding callback terminates cleanly at MAX_LIST_DESC_SCAN -> E_UNEXPECTED.
            ld.infinite = true;
            ld.calls = 0;
            out = 1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut ld as *mut MockListDesc).cast(),
                    &mut out
                ),
                E_UNEXPECTED
            );
            assert!(out.is_null());
            assert_eq!(ld.calls, MAX_LIST_DESC_SCAN);

            // Null/invalid pointer & non-executable vtable slot checks.
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(null_mut(), &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut ld as *mut MockListDesc).cast(),
                    null_mut()
                ),
                E_POINTER
            );

            let null_slot_vtbl = [0usize; 8];
            let mut bad_obj: *const usize = null_slot_vtbl.as_ptr();
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut bad_obj as *mut *const usize).cast(),
                    &mut out
                ),
                E_NOTIMPL
            );

            let non_exec_data = [0xC3u8; 16];
            let mut bad_exec_vtbl = [0usize; 8];
            bad_exec_vtbl[7] = non_exec_data.as_ptr() as usize;
            let mut bad_exec_obj: *const usize = bad_exec_vtbl.as_ptr();
            assert_eq!(
                STORAGE_CreateSortColumnArrayFromListDesc(
                    (&mut bad_exec_obj as *mut *const usize).cast(),
                    &mut out
                ),
                E_POINTER
            );
        }
    }

    #[test]
    fn cfsfolder_adjust_for_slow_column_uses_propsys_provider_and_validates_callbacks() {
        let _mount = crate::path::tests::temp_mount(r"C:\Temp\ws_storage_sort_slow");
        unsafe {
            // 1. Real existing propsys provider (`PSGetPropertyDescriptionListFromString`).
            let proplist = to_wide_z(
                "prop:System.ItemNameDisplay;System.PercentFull;System.Title;System.Size",
            );
            let mut pdl: *mut c_void = null_mut();
            assert_eq!(
                PSGetPropertyDescriptionListFromString(
                    proplist.as_ptr(),
                    IID_IPROPERTY_DESCRIPTION_LIST.to_bytes().as_ptr(),
                    &mut pdl,
                ),
                S_OK
            );
            assert!(!pdl.is_null());

            // Fast FS property (`System.ItemNameDisplay`, Table 2 flags = 0x0).
            let mut flags = 0x1u32;
            CFSFolder_AdjustForSlowColumn(pdl, 0, &mut flags);
            assert_eq!(flags, 0x1);

            // Slow FS property (`System.PercentFull`, Table 1 flags = 0x20).
            flags = 0x1;
            CFSFolder_AdjustForSlowColumn(pdl, 1, &mut flags);
            assert_eq!(flags, 0x21);

            // Non-FS property (`System.Title`, not in tables -> ORs 0x20060) into unaligned output.
            let mut raw = [0x7Du8; 6];
            let unaligned_flags = raw.as_mut_ptr().add(1).cast::<u32>();
            unaligned_flags.write_unaligned(0x1);
            CFSFolder_AdjustForSlowColumn(pdl, 2, unaligned_flags);
            assert_eq!((raw[0], raw[5]), (0x7D, 0x7D));
            assert_eq!(unaligned_flags.read_unaligned(), 0x0002_0061);

            // Fast FS property (`System.Size`, Table 2 flags = 0x0).
            flags = 0x4;
            CFSFolder_AdjustForSlowColumn(pdl, 3, &mut flags);
            assert_eq!(flags, 0x4);

            // Out-of-range element -> flags untouched.
            flags = 0x8;
            CFSFolder_AdjustForSlowColumn(pdl, 4, &mut flags);
            assert_eq!(flags, 0x8);

            assert_eq!(com_call_release(pdl), 0);

            // 2. Bit-31 StorageProvider property differs between normal host and SearchProtocolHost.
            assert_eq!(
                lookup_fs_column_flags_for_host(&PKEY_STORAGE_PROVIDER_STATUS, false),
                0x8000_0020
            );
            assert_eq!(
                lookup_fs_column_flags_for_host(&PKEY_STORAGE_PROVIDER_STATUS, true),
                SHCOLSTATE_SLOW_DEFAULT_OR
            );

            // 3. Callback lifetimes & error cleanup on mock IPropertyDescriptionList/IPropertyDescription.
            let mut pd = MockPropDesc {
                vtbl: mock_pd_vtbl(),
                refs: 0,
                releases: 0,
                key: PKEY_STORAGE_PROVIDER_STATUS,
                fail_key: false,
            };
            let mut mock_pdl = MockPropDescList {
                vtbl: mock_pdl_vtbl(),
                desc: &mut pd,
                fail_at: false,
                write_desc_on_fail: false,
                saw_pd_iid: false,
            };
            flags = 0x1;
            CFSFolder_AdjustForSlowColumn(
                (&mut mock_pdl as *mut MockPropDescList).cast(),
                0,
                &mut flags,
            );
            assert!(mock_pdl.saw_pd_iid);
            assert_eq!(flags, 0x8000_0021);
            assert_eq!((pd.refs, pd.releases), (0, 1));

            // Failing GetPropertyKey still releases IPropertyDescription and preserves flags.
            pd.fail_key = true;
            pd.releases = 0;
            flags = 0x11;
            CFSFolder_AdjustForSlowColumn(
                (&mut mock_pdl as *mut MockPropDescList).cast(),
                0,
                &mut flags,
            );
            assert_eq!(flags, 0x11);
            assert_eq!((pd.refs, pd.releases), (0, 1));

            // Failing GetAt that still wrote ppd releases it safely.
            mock_pdl.fail_at = true;
            mock_pdl.write_desc_on_fail = true;
            pd.releases = 0;
            flags = 0x22;
            CFSFolder_AdjustForSlowColumn(
                (&mut mock_pdl as *mut MockPropDescList).cast(),
                0,
                &mut flags,
            );
            assert_eq!(flags, 0x22);
            assert_eq!((pd.refs, pd.releases), (0, 1));

            // 4. Null and non-executable slot rejection (never jumps to stack data).
            CFSFolder_AdjustForSlowColumn(null_mut(), 0, &mut flags);
            assert_eq!(flags, 0x22);
            CFSFolder_AdjustForSlowColumn(
                (&mut mock_pdl as *mut MockPropDescList).cast(),
                0,
                null_mut(),
            );

            let non_exec = [0xC3u8; 16];
            let mut bad_pdl_vtbl = [0usize; 5];
            bad_pdl_vtbl[4] = non_exec.as_ptr() as usize;
            let mut bad_pdl: *const usize = bad_pdl_vtbl.as_ptr();
            CFSFolder_AdjustForSlowColumn(
                (&mut bad_pdl as *mut *const usize).cast(),
                0,
                &mut flags,
            );
            assert_eq!(flags, 0x22);

            let mut bad_pd_vtbl = [0usize; 4];
            bad_pd_vtbl[2] = mpd_release as *const () as usize;
            bad_pd_vtbl[3] = non_exec.as_ptr() as usize;
            pd.vtbl = bad_pd_vtbl.as_ptr();
            pd.releases = 0;
            mock_pdl.fail_at = false;
            CFSFolder_AdjustForSlowColumn(
                (&mut mock_pdl as *mut MockPropDescList).cast(),
                0,
                &mut flags,
            );
            assert_eq!(flags, 0x22);
            assert_eq!((pd.refs, pd.releases), (0, 1));
        }
    }
}
