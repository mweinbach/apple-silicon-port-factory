//! Verified ordinal-only `windows.storage.dll` `#911` (`UpdateAutoListInitFromTopViewDesc`)
//! export replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `#911`: `HRESULT WINAPI UpdateAutoListInitFromTopViewDesc(ITopViewDescription *ptvd, IShellItem *psi, AUTOLISTINIT *pali)`
//!   - Retail Win11 24H2 x64 `windows.storage.dll` (`10.0.26100.863`, `storage1.map`):
//!     ordinal-only `#911`, RVA `0x0d1580..0x0d17ff`, matching public `Windows.Storage.pdb`
//!     symbol `?UpdateAutoListInitFromTopViewDesc@@YAJPEAUITopViewDescription@@PEAUIShellItem@@PEAUAUTOLISTINIT@@@Z`.
//!   - Retail Win11 24H2 x64 `shell32.dll` (`shell32.map`): ordinal `#911` (`0x213fe0`)
//!     delay-load forwards to `windows.storage.dll` `#911`.
//!   - Retail Win10 x64 `shell32.dll` (`0x206cc0..0x206edc`): ordinal `#911` with identical
//!     Win64 ABI, `AUTOLISTINIT` (`0xb0`-byte) offsets, and `ITopViewDescription` vtable slots.
//!
//! # Verified `AUTOLISTINIT` (`0xb0` bytes) layout and `IAutoList*` consumers
//! Confirmed offline across `UpdateAutoListInitFromTopViewDesc` (`0x0d1580`),
//! `ClearAutoListInit` (`0x0fa024`), `CLibraryAutoList::_EnsureAutoList` (`0x0f9db4`,
//! which populates `AUTOLISTINIT`, calls `#911`, and passes it to `CLSID_AutoListFactory`
//! `6e682784-1eca-4cf2-988d-96b6e89e9a4d` / `IAutoListFactory` `c0a6c367-c264-4385-a704-9088bdc3640e`
//! to instantiate `IAutoListDescription` `607c87f7-0696-4558-a368-de5e59cfe456`), and
//! `GetAUTOLISTINITFromAutoListDescription` (`0x3b8ef4`):
//! - `+0x00`: `LPWSTR pszParsingName` (untouched by `#911`)
//! - `+0x08`: `LPWSTR pszDisplayName` (untouched by `#911`)
//! - `+0x10`: `FOLDERTYPEID ftid` (untouched by `#911`)
//! - `+0x20`: `AUTOLISTFLAGS dwAutoListFlags` (untouched by `#911`)
//! - `+0x24`: `FOLDERFLAGS dwFolderFlags` (masked update from `GetFolderFlags`)
//! - `+0x28`: `DWORD dwTaskFlags` (untouched by `#911`)
//! - `+0x2c`: `FOLDERLOGICALVIEWMODE flvmViewMode` (from `GetViewMode`)
//! - `+0x30`: `int iIconSize` (from `GetIconSize`)
//! - `+0x34`: `FOLDERLOGICALVIEWMODE flvmStackViewMode` (copied from `+0x2c` when stacked)
//! - `+0x38`: `int iStackIconSize` (copied from `+0x30` when stacked)
//! - `+0x3c`: `PROPERTYKEY pkGroupBy` (20 bytes; `GetGroupByProperty` or `TopViewDescription_GetGroupByProperty`)
//! - `+0x50`: `BOOL fGroupAscending`
//! - `+0x54`: `UINT cStackBy` (`0`, or `1` when `GetStackByProperty` succeeds)
//! - `+0x58`: `PROPERTYKEY *rgpkStackBy` (`CoTaskMemFree`d / `CoTaskMemAlloc`d 1-element array)
//! - `+0x60`: `UINT cSortColumns` (`0..=4`)
//! - `+0x68`: `SORTCOLUMN *rgSortColumns` (`CoTaskMemFree`d / `CoTaskMemAlloc`d array, 24 bytes each)
//! - `+0x70..+0xa4`: `pVisibleInList`, `pSubQueries`, `pScope`, `pShellItemArray`, `pCondition`,
//!   `pRelevanceProps`, `cGroupSubsetRows` (untouched by `#911`)
//! - `+0xa8`: `IUnknown *pStackByData` (`SafeRelease`d, then populated via `GetCategorizerData(IID_IUnknown)`)
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{guid, Guid, IID_IUnknown};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32::checked_units;
use crate::strings::to_wide_z;
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};

// Verified retail GUIDs and PROPERTYKEYs from windows.storage.dll .rdata.
const TOPVIEWID_BY_FOLDER: Guid = guid("82ba0782-5b7a-4569-b5d7-ec83085f08cc"); // 0x1806d39e0
const IID_IFOLDER_TYPE_DESCRIPTION: Guid = guid("e2ba9629-b18f-4e3a-aba5-42d879e79c80"); // 0x1806b7150
const BHID_SFOBJECT: Guid = guid("3981e224-f559-11d3-8e3a-00c04f6837d5"); // 0x1806b92e8
const IID_ILIBRARY_DESCRIPTION: Guid = guid("86187c37-e662-4d1e-a122-7478676d7e6e"); // 0x1806b5d78
const IID_INAMED_PROPERTY_STORE: Guid = guid("71604b0f-97b0-4764-8577-2f13e98a1422"); // 0x1806ba410

const PKEY_ITEM_SEARCH_LOCATION: PropertyKey = PropertyKey {
    fmtid: guid("23620678-ccd4-47c0-9963-95a8405678a3"), // 0x1806c8cf0
    pid: 100,
};

const VT_BOOL: u16 = 11;
const VARIANT_TRUE: i16 = -1;

// Exact retail AUTOLISTINIT layout offsets (size 0xb0 = 176 bytes).
const AUTOLISTINIT_SIZE: usize = 0xb0;
const OFF_FOLDER_FLAGS: usize = 0x24;
const OFF_VIEW_MODE: usize = 0x2c;
const OFF_ICON_SIZE: usize = 0x30;
const OFF_STACK_VIEW_MODE: usize = 0x34;
const OFF_STACK_ICON_SIZE: usize = 0x38;
const OFF_GROUP_BY: usize = 0x3c;
const OFF_GROUP_ASC: usize = 0x50;
const OFF_STACK_COUNT: usize = 0x54;
const OFF_STACK_KEYS: usize = 0x58;
const OFF_SORT_COUNT: usize = 0x60;
const OFF_SORT_COLS: usize = 0x68;
const OFF_STACK_DATA: usize = 0xa8;

// Retail UpdateAutoListInitFromTopViewDesc allocates a 4-element SORTCOLUMN stack buffer.
const MAX_SORT_COLUMNS: usize = 4;
const MAX_CANONICAL_NAME_UNITS: usize = 1024;
const MAX_CALLBACK_DEPTH: u32 = 16;

// Verified COM vtable slot indices (0x0d1580, 0x0f7c80, 0x0f80b0).
const SLOT_IUNKNOWN_RELEASE: usize = 2;
const SLOT_TVD_GET_GROUP_BY: usize = 4; // +0x20
const SLOT_TVD_GET_VIEW_MODE: usize = 5; // +0x28
const SLOT_TVD_GET_ICON_SIZE: usize = 6; // +0x30
const SLOT_TVD_GET_FOLDER_FLAGS: usize = 7; // +0x38
const SLOT_TVD_GET_SORT_COLUMNS: usize = 8; // +0x40
const SLOT_TVD_GET_TOP_VIEW_ID: usize = 11; // +0x58
const SLOT_TVD_GET_FOLDER_TYPE: usize = 12; // +0x60
const SLOT_TVD_GET_STACK_BY: usize = 19; // +0x98
const SLOT_TVD_GET_CATEGORIZER_DATA: usize = 21; // +0xa8
const SLOT_FTD_GET_CANONICAL_NAME: usize = 6; // +0x30
const SLOT_SI_BIND_TO_HANDLER: usize = 3; // +0x18
const SLOT_LD_GET_PROPERTY_BAG: usize = 12; // +0x60
const SLOT_NPS_GET_NAMED_VALUE: usize = 3; // +0x18

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

impl PropertyKey {
    const NULL: Self = Self {
        fmtid: Guid::ZERO,
        pid: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct SortColumn {
    propkey: PropertyKey,
    direction: i32,
}

const _: () = assert!(size_of::<PropertyKey>() == 20);
const _: () = assert!(size_of::<SortColumn>() == 24);
const _: () = assert!(OFF_STACK_DATA + size_of::<*mut c_void>() == AUTOLISTINIT_SIZE);

// ---------------------------------------------------------------------------
// Callback depth guard & checked unaligned memory / COM helpers
// ---------------------------------------------------------------------------

thread_local! {
    static ACTIVE_LISTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter(pali: usize) -> Option<Self> {
        ACTIVE_LISTS.with(|lists| {
            let mut lists = lists.borrow_mut();
            if lists.len() >= MAX_CALLBACK_DEPTH as usize
                || lists.iter().any(|p| p.abs_diff(pali) < AUTOLISTINIT_SIZE)
            {
                return None;
            }
            lists.push(pali);
            Some(Self)
        })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        ACTIVE_LISTS.with(|lists| lists.borrow_mut().pop());
    }
}

/// Owned COM interface pointer validated at adoption and revalidated before `Release`.
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_POINTER);
        }
        let _ = checked_com_method(raw, SLOT_IUNKNOWN_RELEASE)?;
        Ok(Self(raw))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(rel_fn) = checked_com_method(self.0, SLOT_IUNKNOWN_RELEASE) {
                    let _ = crate::call_guest8(rel_fn, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
            self.0 = null_mut();
        }
    }
}

#[inline]
unsafe fn invoke_com_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<HRESULT, HRESULT> {
    let target = checked_com_method(obj, slot)?;
    let a = |idx: usize| args.get(idx).copied().unwrap_or(0);
    let ret = crate::call_guest8(target, obj as u64, a(0), a(1), a(2), a(3), a(4), a(5), a(6));
    Ok(ret as HRESULT)
}

#[inline]
fn ensure_pali_writable(pali: *mut u8) -> Result<(), HRESULT> {
    if pali.is_null() || !super::date226::valid_out(pali.cast::<[u8; AUTOLISTINIT_SIZE]>())
        || !super::views226::valid_out_slice(pali, AUTOLISTINIT_SIZE)
    {
        return Err(E_POINTER);
    }
    Ok(())
}

fn overlaps_header(start: usize, len: usize, object: *mut c_void) -> bool {
    let addr = object as usize;
    addr != 0 && start < addr.saturating_add(size_of::<usize>()) && addr < start.saturating_add(len)
}

#[inline]
unsafe fn read_field<T: Copy>(base: *const u8, offset: usize) -> T {
    debug_assert!(offset + size_of::<T>() <= AUTOLISTINIT_SIZE);
    base.add(offset).cast::<T>().read_unaligned()
}

#[inline]
unsafe fn write_field<T: Copy>(base: *mut u8, offset: usize, value: T) {
    debug_assert!(offset + size_of::<T>() <= AUTOLISTINIT_SIZE);
    base.add(offset).cast::<T>().write_unaligned(value);
}

unsafe fn safe_release_ptr(raw: *mut c_void) -> Result<(), HRESULT> {
    if raw.is_null() {
        return Ok(());
    }
    let rel_fn = checked_com_method(raw, SLOT_IUNKNOWN_RELEASE)?;
    let _ = crate::call_guest8(rel_fn, raw as u64, 0, 0, 0, 0, 0, 0, 0);
    Ok(())
}

// ---------------------------------------------------------------------------
// Verified retail ShouldSuppressGrouping (0x0f80b0) &
// TopViewDescription_GetGroupByProperty (0x0f7c80)
// ---------------------------------------------------------------------------

unsafe fn should_suppress_grouping(ptvd: *mut c_void, psi: *mut c_void) -> Result<bool, HRESULT> {
    let mut tvid = Guid::ZERO;
    let hr_tvid = invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_TOP_VIEW_ID,
        &[&mut tvid as *mut Guid as u64],
    )?;
    if hr_tvid < 0 || tvid != TOPVIEWID_BY_FOLDER {
        return Ok(false);
    }

    let mut group_pk = PropertyKey::NULL;
    let mut group_asc: BOOL = 0;
    let hr_gb = invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_GROUP_BY,
        &[
            &mut group_pk as *mut PropertyKey as u64,
            &mut group_asc as *mut BOOL as u64,
        ],
    )?;
    if hr_gb < 0 || group_pk != PKEY_ITEM_SEARCH_LOCATION {
        return Ok(false);
    }

    let mut ftid = Guid::ZERO;
    let hr_ftid = invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_FOLDER_TYPE,
        &[&mut ftid as *mut Guid as u64],
    )?;
    if hr_ftid < 0 {
        return Ok(false);
    }

    let mut ftd_raw: *mut c_void = null_mut();
    let hr_ftd = super::views226::sh_get_folder_type_description(
        &ftid,
        &IID_IFOLDER_TYPE_DESCRIPTION,
        &mut ftd_raw,
    );
    if hr_ftd < 0 || ftd_raw.is_null() {
        return Ok(false);
    }
    let ftd = CheckedComPtr::adopt(ftd_raw)?;

    let mut name_raw: *mut u16 = null_mut();
    let hr_name = invoke_com_hr(
        ftd.as_ptr(),
        SLOT_FTD_GET_CANONICAL_NAME,
        &[&mut name_raw as *mut *mut u16 as u64],
    )?;
    if hr_name < 0 || name_raw.is_null() {
        return Ok(false);
    }
    let units_res = checked_units::<u16>(name_raw, MAX_CANONICAL_NAME_UNITS);
    CoTaskMemFree(name_raw.cast());
    let Ok(units) = units_res else {
        return Ok(false);
    };
    if units.len() == MAX_CANONICAL_NAME_UNITS {
        return Ok(false);
    }
    let Ok(canonical) = String::from_utf16(&units) else {
        return Ok(false);
    };

    // Retail 0x0f81f9..0x0f8259: StrStrW(canonical, L"LibraryFolder") suppresses
    // unconditionally; StrStrW(canonical, L"Library") inspects HasModifiedLocations.
    if canonical.contains("LibraryFolder") {
        return Ok(true);
    }
    if !canonical.contains("Library") {
        return Ok(false);
    }

    let mut lib_raw: *mut c_void = null_mut();
    let hr_bind = invoke_com_hr(
        psi,
        SLOT_SI_BIND_TO_HANDLER,
        &[
            0,
            &BHID_SFOBJECT as *const Guid as u64,
            &IID_ILIBRARY_DESCRIPTION as *const Guid as u64,
            &mut lib_raw as *mut *mut c_void as u64,
        ],
    )?;
    if hr_bind < 0 || lib_raw.is_null() {
        return Ok(false);
    }
    let lib = CheckedComPtr::adopt(lib_raw)?;

    let mut bag_raw: *mut c_void = null_mut();
    let hr_bag = invoke_com_hr(
        lib.as_ptr(),
        SLOT_LD_GET_PROPERTY_BAG,
        &[
            0,
            &IID_INAMED_PROPERTY_STORE as *const Guid as u64,
            &mut bag_raw as *mut *mut c_void as u64,
        ],
    )?;
    if hr_bag < 0 || bag_raw.is_null() {
        return Ok(false);
    }
    let bag = CheckedComPtr::adopt(bag_raw)?;

    let prop_name = to_wide_z("HasModifiedLocations");
    // HasModifiedLocations is a scalar VT_BOOL. Never dispatch a union
    // destructor on arbitrary pointers supplied by the property store.
    let mut pv = [0u64; 3];
    let hr_val = invoke_com_hr(
        bag.as_ptr(),
        SLOT_NPS_GET_NAMED_VALUE,
        &[prop_name.as_ptr() as u64, pv.as_mut_ptr() as u64],
    )?;
    let has_modified = hr_val >= 0 && pv[0] as u16 == VT_BOOL && pv[1] as i16 == VARIANT_TRUE;
    Ok(!has_modified)
}

unsafe fn top_view_get_group_by_property(
    ptvd: *mut c_void,
    psi: *mut c_void,
) -> Result<(PropertyKey, BOOL), HRESULT> {
    let mut pk = PropertyKey::NULL;
    let mut asc: BOOL = 1;
    if should_suppress_grouping(ptvd, psi)? {
        return Ok((pk, asc));
    }
    let _ = invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_GROUP_BY,
        &[
            &mut pk as *mut PropertyKey as u64,
            &mut asc as *mut BOOL as u64,
        ],
    )?;
    Ok((pk, asc))
}

/// Tracks newly allocated/acquired fields for cleanup if a subsequent step fails
/// or a callback invalidates `pali`.
struct PendingAlloc {
    pali: *mut u8,
    stack_data: *mut c_void,
    stack_keys: *mut PropertyKey,
    sort_cols: *mut SortColumn,
}

impl PendingAlloc {
    fn new(pali: *mut u8) -> Self {
        Self {
            pali,
            stack_data: null_mut(),
            stack_keys: null_mut(),
            sort_cols: null_mut(),
        }
    }

    unsafe fn rollback_and_return(mut self, hr: HRESULT) -> HRESULT {
        // No allocation is visible to reentrant callers before commit.
        let stack_data = self.stack_data;
        self.stack_data = null_mut();
        if !stack_data.is_null() {
            let _ = safe_release_ptr(stack_data);
        }
        let stack_keys = self.stack_keys;
        self.stack_keys = null_mut();
        if !stack_keys.is_null() {
            CoTaskMemFree(stack_keys.cast());
        }
        let sort_cols = self.sort_cols;
        self.sort_cols = null_mut();
        if !sort_cols.is_null() {
            CoTaskMemFree(sort_cols.cast());
        }
        hr
    }

    unsafe fn commit(self, sort_count: u32, fields: ViewFields) -> HRESULT {
        if let Err(hr) = ensure_pali_writable(self.pali) {
            return self.rollback_and_return(hr);
        }
        // A nested update may have installed its own resources.
        if [OFF_STACK_KEYS, OFF_STACK_DATA, OFF_SORT_COLS]
            .iter()
            .any(|&off| read_field::<usize>(self.pali, off) != 0)
        {
            return self.rollback_and_return(E_FAIL);
        }
        write_field(self.pali, OFF_ICON_SIZE, fields.icon);
        write_field(self.pali, OFF_VIEW_MODE, fields.mode);
        write_field(self.pali, OFF_GROUP_BY, fields.group);
        write_field(self.pali, OFF_GROUP_ASC, fields.ascending);
        if !self.stack_keys.is_null() {
            write_field(self.pali, OFF_STACK_ICON_SIZE, fields.icon);
            write_field(self.pali, OFF_STACK_VIEW_MODE, fields.mode);
        }
        if let Some((mask, flags)) = fields.flags {
            let current = read_field::<u32>(self.pali, OFF_FOLDER_FLAGS);
            write_field(self.pali, OFF_FOLDER_FLAGS, (current & !mask) | (flags & mask));
        }
        write_field(self.pali, OFF_STACK_DATA, self.stack_data);
        write_field(self.pali, OFF_STACK_KEYS, self.stack_keys);
        write_field(
            self.pali,
            OFF_STACK_COUNT,
            u32::from(!self.stack_keys.is_null()),
        );
        write_field(self.pali, OFF_SORT_COLS, self.sort_cols);
        write_field(self.pali, OFF_SORT_COUNT, sort_count);
        S_OK
    }
}

struct ViewFields {
    icon: u32,
    mode: u32,
    group: PropertyKey,
    ascending: BOOL,
    flags: Option<(u32, u32)>,
}

// ---------------------------------------------------------------------------
// Exported ordinal-only entrypoint (#911)
// ---------------------------------------------------------------------------

/// `windows.storage.dll` ordinal `#911` (`UpdateAutoListInitFromTopViewDesc`, RVA `0x0d1580`).
///
/// `HRESULT WINAPI UpdateAutoListInitFromTopViewDesc(ITopViewDescription *ptvd, IShellItem *psi, AUTOLISTINIT *pali)`
pub(super) unsafe extern "win64" fn update_auto_list_init_from_top_view_desc(
    ptvd: *mut c_void,
    psi: *mut c_void,
    pali_raw: *mut c_void,
) -> HRESULT {
    let pali = pali_raw.cast::<u8>();
    if let Err(hr) = ensure_pali_writable(pali) {
        return hr;
    }
    if ptvd.is_null() || [ptvd, psi].iter().any(|&p| overlaps_header(pali as usize, AUTOLISTINIT_SIZE, p)) {
        return E_POINTER;
    }
    if let Err(hr) = checked_com_method(ptvd, SLOT_TVD_GET_ICON_SIZE) {
        return hr;
    }
    if !psi.is_null() {
        if let Err(hr) = checked_com_method(psi, SLOT_SI_BIND_TO_HANDLER) {
            return hr;
        }
    }
    let Some(_depth) = CallbackDepthGuard::enter(pali as usize) else {
        return E_FAIL;
    };

    // Do not propagate the unset sentinel from a failed optional getter.
    let mut icon_size: u32 = 0;
    match invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_ICON_SIZE,
        &[&mut icon_size as *mut u32 as u64],
    ) {
        Err(hr) => return hr,
        Ok(hr) if hr < 0 => icon_size = 0,
        _ => {}
    }
    if let Err(hr) = ensure_pali_writable(pali) {
        return hr;
    }

    // 2. View mode (slot 5, +0x28): snapshot +0x2c, call GetViewMode, revalidate & store.
    let previous_mode = read_field::<u32>(pali, OFF_VIEW_MODE);
    let mut view_mode = previous_mode;
    match invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_VIEW_MODE,
        &[&mut view_mode as *mut u32 as u64],
    ) {
        Err(hr) => return hr,
        Ok(hr) if hr < 0 => view_mode = previous_mode,
        _ => {}
    }
    if let Err(hr) = ensure_pali_writable(pali) {
        return hr;
    }

    // 3. Group-by property (+0x3c) and ascending flag (+0x50).
    let (group_pk, group_asc) = if psi.is_null() {
        let mut pk: PropertyKey = read_field::<PropertyKey>(pali, OFF_GROUP_BY);
        let mut asc: BOOL = read_field::<BOOL>(pali, OFF_GROUP_ASC);
        if let Err(hr) = invoke_com_hr(
            ptvd,
            SLOT_TVD_GET_GROUP_BY,
            &[
                &mut pk as *mut PropertyKey as u64,
                &mut asc as *mut BOOL as u64,
            ],
        ) {
            return hr;
        }
        (pk, asc)
    } else {
        match top_view_get_group_by_property(ptvd, psi) {
            Ok(pair) => pair,
            Err(hr) => return hr,
        }
    };
    if let Err(hr) = ensure_pali_writable(pali) {
        return hr;
    }

    // 4. Clear previous stack-by array (+0x58/+0x54) and categorizer data (+0xa8).
    let old_stack_keys = read_field::<*mut PropertyKey>(pali, OFF_STACK_KEYS);
    let old_stack_data = read_field::<*mut c_void>(pali, OFF_STACK_DATA);
    let old_sort_cols = read_field::<*mut SortColumn>(pali, OFF_SORT_COLS);
    if !old_stack_data.is_null() {
        if overlaps_header(pali as usize, AUTOLISTINIT_SIZE, old_stack_data) {
            return E_INVALIDARG;
        }
        if let Err(hr) = checked_com_method(old_stack_data, SLOT_IUNKNOWN_RELEASE) {
            return hr;
        }
    }
    for allocation in [
        old_stack_keys.cast::<c_void>(),
        old_sort_cols.cast::<c_void>(),
    ] {
        if allocation.is_null() {
            continue;
        }
        let Some(len) = crate::misc::combase::malloc::extent(allocation) else {
            return E_INVALIDARG;
        };
        let start = allocation as usize;
        if (start < (pali as usize).saturating_add(AUTOLISTINIT_SIZE)
            && (pali as usize) < start.saturating_add(len))
            || [ptvd, psi, old_stack_data].iter().any(|&p| overlaps_header(start, len, p))
            || old_stack_keys.cast::<SortColumn>() == old_sort_cols
        {
            return E_INVALIDARG;
        }
    }
    write_field::<*mut SortColumn>(pali, OFF_SORT_COLS, null_mut());
    write_field::<u32>(pali, OFF_SORT_COUNT, 0);
    write_field::<*mut PropertyKey>(pali, OFF_STACK_KEYS, null_mut());
    write_field::<u32>(pali, OFF_STACK_COUNT, 0);
    write_field::<*mut c_void>(pali, OFF_STACK_DATA, null_mut());
    if !old_stack_keys.is_null() {
        CoTaskMemFree(old_stack_keys.cast());
    }
    if !old_sort_cols.is_null() {
        if !crate::misc::combase::malloc::owns(old_sort_cols.cast()) {
            let _ = safe_release_ptr(old_stack_data);
            return E_INVALIDARG;
        }
        CoTaskMemFree(old_sort_cols.cast());
    }
    if let Err(hr) = safe_release_ptr(old_stack_data) {
        return hr;
    }

    let mut pending = PendingAlloc::new(pali);

    // 5. Query GetStackByProperty (slot 19, +0x98); if SUCCEEDED, populate categorizer data,
    //    stack view mode/icon size, and a 1-element CoTaskMemAlloc PROPERTYKEY array.
    let mut stack_pk = PropertyKey::NULL;
    let hr_stack = match invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_STACK_BY,
        &[&mut stack_pk as *mut PropertyKey as u64],
    ) {
        Ok(hr) => hr,
        Err(hr) => return pending.rollback_and_return(hr),
    };
    if let Err(hr) = ensure_pali_writable(pali) {
        return pending.rollback_and_return(hr);
    }
    if hr_stack >= 0 {
        let mut cat_raw: *mut c_void = null_mut();
        let hr_cat = match invoke_com_hr(
            ptvd,
            SLOT_TVD_GET_CATEGORIZER_DATA,
            &[
                &IID_IUnknown as *const Guid as u64,
                &mut cat_raw as *mut *mut c_void as u64,
            ],
        ) {
            Ok(hr) => hr,
            Err(hr) => return pending.rollback_and_return(hr),
        };
        if hr_cat >= 0 && !cat_raw.is_null() {
            if overlaps_header(pali as usize, AUTOLISTINIT_SIZE, cat_raw) {
                return pending.rollback_and_return(E_INVALIDARG);
            }
            if let Err(hr) = checked_com_method(cat_raw, SLOT_IUNKNOWN_RELEASE) {
                return pending.rollback_and_return(hr);
            }
            pending.stack_data = cat_raw;
        }
        if let Err(hr) = ensure_pali_writable(pali) {
            return pending.rollback_and_return(hr);
        }
        let dup = CoTaskMemAlloc(size_of::<PropertyKey>());
        if dup.is_null() {
            return pending.rollback_and_return(E_OUTOFMEMORY);
        }
        dup.cast::<PropertyKey>().write_unaligned(stack_pk);
        pending.stack_keys = dup.cast::<PropertyKey>();
    }

    // 6. Query GetSortColumns (slot 8, +0x40).
    let mut sort_buf = [SortColumn::default(); MAX_SORT_COLUMNS];
    let mut sort_count: u32 = 0;
    let hr_sort = match invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_SORT_COLUMNS,
        &[
            sort_buf.as_mut_ptr() as u64,
            MAX_SORT_COLUMNS as u64,
            &mut sort_count as *mut u32 as u64,
        ],
    ) {
        Ok(hr) => hr,
        Err(hr) => return pending.rollback_and_return(hr),
    };
    if let Err(hr) = ensure_pali_writable(pali) {
        return pending.rollback_and_return(hr);
    }
    if hr_sort >= 0 {
        if (sort_count as usize) > MAX_SORT_COLUMNS {
            return pending.rollback_and_return(E_INVALIDARG);
        }
        if sort_count > 0 {
            let bytes = (sort_count as usize) * size_of::<SortColumn>();
            let dup = CoTaskMemAlloc(bytes);
            if dup.is_null() {
                return pending.rollback_and_return(E_OUTOFMEMORY);
            }
            copy_nonoverlapping(sort_buf.as_ptr().cast::<u8>(), dup.cast::<u8>(), bytes);
            pending.sort_cols = dup.cast::<SortColumn>();
        }
    }

    // 7. Masked folder flags update (slot 7, +0x38 -> +0x24).
    let mut ff_mask: u32 = 0;
    let mut ff_flags: u32 = 0;
    let hr_ff = match invoke_com_hr(
        ptvd,
        SLOT_TVD_GET_FOLDER_FLAGS,
        &[
            &mut ff_mask as *mut u32 as u64,
            &mut ff_flags as *mut u32 as u64,
        ],
    ) {
        Ok(hr) => hr,
        Err(hr) => return pending.rollback_and_return(hr),
    };
    pending.commit(if hr_sort >= 0 { sort_count } else { 0 }, ViewFields {
        icon: icon_size,
        mode: view_mode,
        group: group_pk,
        ascending: group_asc,
        flags: (hr_ff >= 0).then_some((ff_mask, ff_flags)),
    })
}

#[cfg(test)]
mod tests {
    use crate::misc::shell32::accessible;
    use super::*;
    use crate::com::private::PrivateComTable;
    use crate::com::register_vtable_once;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::types::{E_NOINTERFACE, E_NOTIMPL, UINT, ULONG};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, OnceLock};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_STRIDE: usize = 0x4000;

    const PK_ITEM_NAME: PropertyKey = PropertyKey {
        fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        pid: 10,
    };
    const PK_ITEM_DATE: PropertyKey = PropertyKey {
        fmtid: guid("f7db74b4-4287-4103-afba-f1b13dcd75cf"),
        pid: 100,
    };
    const PK_SIZE: PropertyKey = PropertyKey {
        fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        pid: 12,
    };
    const TV_OTHER: Guid = guid("a2440001-1111-2222-3333-444444442440");

    // -----------------------------------------------------------------------
    // Private COM mock objects via crate::com::private::PrivateComTable
    // -----------------------------------------------------------------------

    struct CatState {
        releases: Arc<AtomicU32>,
    }

    static LIVE_CAT: LazyLock<PrivateComTable<CatState>> =
        LazyLock::new(|| PrivateComTable::new(128));

    unsafe extern "win64" fn cat_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        LIVE_CAT.query_interface(this, riid, ppv, &[], |p| accessible(p, 1, true))
    }

    unsafe extern "win64" fn cat_add_ref(this: *mut c_void) -> ULONG {
        LIVE_CAT.add_ref(this)
    }

    unsafe extern "win64" fn cat_release(this: *mut c_void) -> ULONG {
        let (rem, dropped) = LIVE_CAT.release(this);
        if let Some(st) = dropped {
            st.releases.fetch_add(1, Ordering::SeqCst);
        }
        rem
    }

    fn cat_vtable() -> *const usize {
        static VT: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                cat_qi as *const () as usize,
                cat_add_ref as *const () as usize,
                cat_release as *const () as usize,
            ]
        })
    }

    fn make_cat(releases: Arc<AtomicU32>) -> *mut c_void {
        LIVE_CAT
            .alloc(cat_vtable(), Arc::new(CatState { releases }))
            .expect("cat alloc")
    }

    struct MockTvdInner {
        icon_size: u32,
        hr_icon_size: HRESULT,
        view_mode: u32,
        hr_view_mode: HRESULT,
        group_by: PropertyKey,
        group_asc: BOOL,
        hr_group_by: HRESULT,
        tvid: Guid,
        ftid: Guid,
        stack_by: Option<PropertyKey>,
        cat_factory: Option<Arc<AtomicU32>>,
        hr_cat: HRESULT,
        sort_cols: Vec<SortColumn>,
        sort_count_override: Option<u32>,
        hr_sort: HRESULT,
        ff_mask: u32,
        ff_flags: u32,
        hr_ff: HRESULT,
        protect_pali_on_sort: Option<usize>,
        reenter_pali_on_icon: Option<usize>,
        reenter_depth_seen: u32,
    }

    struct MockTvdState {
        inner: Mutex<MockTvdInner>,
    }

    static LIVE_TVD: LazyLock<PrivateComTable<MockTvdState>> =
        LazyLock::new(|| PrivateComTable::new(128));

    unsafe extern "win64" fn mock_tvd_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        LIVE_TVD.query_interface(this, riid, ppv, &[], |p| accessible(p, 1, true))
    }

    unsafe extern "win64" fn mock_tvd_add_ref(this: *mut c_void) -> ULONG {
        LIVE_TVD.add_ref(this)
    }

    unsafe extern "win64" fn mock_tvd_release(this: *mut c_void) -> ULONG {
        let (rem, dropped) = LIVE_TVD.release(this);
        drop(dropped);
        rem
    }

    unsafe extern "win64" fn mock_tvd_not_impl(_this: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_tvd_get_group_by(
        this: *mut c_void,
        pk: *mut PropertyKey,
        asc: *mut BOOL,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let g = st.inner.lock().unwrap();
        if g.hr_group_by >= 0 {
            pk.write_unaligned(g.group_by);
            asc.write_unaligned(g.group_asc);
        }
        g.hr_group_by
    }

    unsafe extern "win64" fn mock_tvd_get_view_mode(this: *mut c_void, vm: *mut u32) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let g = st.inner.lock().unwrap();
        if g.hr_view_mode >= 0 {
            vm.write_unaligned(g.view_mode);
        }
        g.hr_view_mode
    }

    unsafe extern "win64" fn mock_tvd_get_icon_size(this: *mut c_void, sz: *mut u32) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let (icon, hr, reenter) = {
            let mut g = st.inner.lock().unwrap();
            let re = g.reenter_pali_on_icon;
            if re.is_some() {
                g.reenter_depth_seen += 1;
            }
            (g.icon_size, g.hr_icon_size, re)
        };
        if let Some(pali) = reenter {
            let _ = update_auto_list_init_from_top_view_desc(this, null_mut(), pali as *mut c_void);
        }
        if hr >= 0 {
            sz.write_unaligned(icon);
        }
        hr
    }

    unsafe extern "win64" fn mock_tvd_get_folder_flags(
        this: *mut c_void,
        mask: *mut u32,
        flags: *mut u32,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let g = st.inner.lock().unwrap();
        if g.hr_ff >= 0 {
            mask.write_unaligned(g.ff_mask);
            flags.write_unaligned(g.ff_flags);
        }
        g.hr_ff
    }

    unsafe extern "win64" fn mock_tvd_get_sort_columns(
        this: *mut c_void,
        cols: *mut SortColumn,
        cap: UINT,
        out_count: *mut UINT,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let (hr, list, override_cnt, protect_ptr) = {
            let g = st.inner.lock().unwrap();
            (
                g.hr_sort,
                g.sort_cols.clone(),
                g.sort_count_override,
                g.protect_pali_on_sort,
            )
        };
        if let Some(page) = protect_ptr {
            let mut old = 0u32;
            let _ = VirtualProtect(page as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old);
        }
        if hr < 0 {
            return hr;
        }
        let n = list.len().min(cap as usize);
        for (i, item) in list.iter().take(n).enumerate() {
            cols.add(i).write_unaligned(*item);
        }
        out_count.write_unaligned(override_cnt.unwrap_or(n as u32));
        hr
    }

    unsafe extern "win64" fn mock_tvd_get_top_view_id(
        this: *mut c_void,
        out: *mut Guid,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let g = st.inner.lock().unwrap();
        out.write_unaligned(g.tvid);
        S_OK
    }

    unsafe extern "win64" fn mock_tvd_get_folder_type(
        this: *mut c_void,
        out: *mut Guid,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let g = st.inner.lock().unwrap();
        out.write_unaligned(g.ftid);
        S_OK
    }

    unsafe extern "win64" fn mock_tvd_get_stack_by(
        this: *mut c_void,
        out: *mut PropertyKey,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        let stack_by = st.inner.lock().unwrap().stack_by;
        match stack_by {
            Some(pk) => {
                out.write_unaligned(pk);
                S_OK
            }
            None => E_FAIL,
        }
    }

    unsafe extern "win64" fn mock_tvd_get_cat_data(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let Some(st) = LIVE_TVD.pin(this) else {
            return E_INVALIDARG;
        };
        ppv.write_unaligned(null_mut());
        let (hr, rel_counter) = {
            let g = st.inner.lock().unwrap();
            (g.hr_cat, g.cat_factory.clone())
        };
        if hr < 0 {
            return hr;
        }
        if riid.read_unaligned() != IID_IUnknown {
            return E_NOINTERFACE;
        }
        if let Some(cnt) = rel_counter {
            ppv.write_unaligned(make_cat(cnt));
            S_OK
        } else {
            E_FAIL
        }
    }

    fn mock_tvd_vtable() -> *const usize {
        static VT: OnceLock<[usize; 22]> = OnceLock::new();
        register_vtable_once(&VT, || {
            let ni = mock_tvd_not_impl as *const () as usize;
            [
                mock_tvd_qi as *const () as usize,               // 0
                mock_tvd_add_ref as *const () as usize,          // 1
                mock_tvd_release as *const () as usize,          // 2
                ni,                                              // 3
                mock_tvd_get_group_by as *const () as usize,     // 4
                mock_tvd_get_view_mode as *const () as usize,    // 5
                mock_tvd_get_icon_size as *const () as usize,    // 6
                mock_tvd_get_folder_flags as *const () as usize, // 7
                mock_tvd_get_sort_columns as *const () as usize, // 8
                ni,                                              // 9
                ni,                                              // 10
                mock_tvd_get_top_view_id as *const () as usize,  // 11
                mock_tvd_get_folder_type as *const () as usize,  // 12
                ni,                                              // 13
                ni,                                              // 14
                ni,                                              // 15
                ni,                                              // 16
                ni,                                              // 17
                ni,                                              // 18
                mock_tvd_get_stack_by as *const () as usize,     // 19
                ni,                                              // 20
                mock_tvd_get_cat_data as *const () as usize,     // 21
            ]
        })
    }

    fn make_tvd(inner: MockTvdInner) -> (*mut c_void, Arc<MockTvdState>) {
        let st = Arc::new(MockTvdState {
            inner: Mutex::new(inner),
        });
        let raw = LIVE_TVD
            .alloc(mock_tvd_vtable(), Arc::clone(&st))
            .expect("tvd alloc");
        (raw, st)
    }

    fn default_tvd_inner() -> MockTvdInner {
        MockTvdInner {
            icon_size: 48,
            hr_icon_size: S_OK,
            view_mode: 4, // FVM_DETAILS
            hr_view_mode: S_OK,
            group_by: PK_ITEM_DATE,
            group_asc: 0,
            hr_group_by: S_OK,
            tvid: TV_OTHER,
            ftid: Guid::ZERO,
            stack_by: Some(PK_ITEM_NAME),
            cat_factory: None,
            hr_cat: S_OK,
            sort_cols: vec![
                SortColumn {
                    propkey: PK_ITEM_NAME,
                    direction: 1,
                },
                SortColumn {
                    propkey: PK_SIZE,
                    direction: -1,
                },
            ],
            sort_count_override: None,
            hr_sort: S_OK,
            ff_mask: 0x0002_0005,
            ff_flags: 0x0002_0001,
            hr_ff: S_OK,
            protect_pali_on_sort: None,
            reenter_pali_on_icon: None,
            reenter_depth_seen: 0,
        }
    }

    unsafe fn free_ali_owned(ali: *mut u8) {
        let sk = read_field::<*mut PropertyKey>(ali, OFF_STACK_KEYS);
        if !sk.is_null() {
            CoTaskMemFree(sk.cast());
            write_field::<*mut PropertyKey>(ali, OFF_STACK_KEYS, null_mut());
        }
        let sc = read_field::<*mut SortColumn>(ali, OFF_SORT_COLS);
        if !sc.is_null() {
            CoTaskMemFree(sc.cast());
            write_field::<*mut SortColumn>(ali, OFF_SORT_COLS, null_mut());
        }
        let sd = read_field::<*mut c_void>(ali, OFF_STACK_DATA);
        if !sd.is_null() {
            let _ = safe_release_ptr(sd);
            write_field::<*mut c_void>(ali, OFF_STACK_DATA, null_mut());
        }
    }

    #[test]
    fn full_update_preserves_untouched_and_replaces_old_resources() {
        unsafe {
            let old_cat_rel = Arc::new(AtomicU32::new(0));
            let new_cat_rel = Arc::new(AtomicU32::new(0));

            let mut inner = default_tvd_inner();
            inner.cat_factory = Some(Arc::clone(&new_cat_rel));
            let (tvd, _) = make_tvd(inner);

            // Unaligned AUTOLISTINIT buffer (+3 offset) surrounded by canary bytes.
            let mut raw = [0xA5u8; AUTOLISTINIT_SIZE + 16];
            let pali = raw.as_mut_ptr().add(3);
            for i in 0..AUTOLISTINIT_SIZE {
                pali.add(i).write(0x5Cu8);
            }
            // Seed pre-existing FolderFlags and owned allocations to verify masked merge & replacement.
            write_field::<u32>(pali, OFF_FOLDER_FLAGS, 0x00F0_0004);
            let old_sk = CoTaskMemAlloc(size_of::<PropertyKey>()).cast::<PropertyKey>();
            assert!(!old_sk.is_null());
            let old_sc = CoTaskMemAlloc(size_of::<SortColumn>()).cast::<SortColumn>();
            assert!(!old_sc.is_null());
            let old_cat = make_cat(Arc::clone(&old_cat_rel));
            write_field::<u32>(pali, OFF_STACK_COUNT, 7);
            write_field::<*mut PropertyKey>(pali, OFF_STACK_KEYS, old_sk);
            write_field::<u32>(pali, OFF_SORT_COUNT, 3);
            write_field::<*mut SortColumn>(pali, OFF_SORT_COLS, old_sc);
            write_field::<*mut c_void>(pali, OFF_STACK_DATA, old_cat);

            let hr = update_auto_list_init_from_top_view_desc(tvd, null_mut(), pali.cast());
            assert_eq!(hr, S_OK);
            assert_eq!(old_cat_rel.load(Ordering::SeqCst), 1);
            assert_eq!(new_cat_rel.load(Ordering::SeqCst), 0);

            // Surrounding canaries untouched.
            assert_eq!(&raw[0..3], &[0xA5, 0xA5, 0xA5]);
            assert_eq!(&raw[3 + AUTOLISTINIT_SIZE..], &[0xA5; 13]);
            // Untouched AUTOLISTINIT prefix/middle fields preserved bit-for-bit.
            assert_eq!(read_field::<u64>(pali, 0x00), 0x5C5C_5C5C_5C5C_5C5Cu64);
            assert_eq!(read_field::<u64>(pali, 0x70), 0x5C5C_5C5C_5C5C_5C5Cu64);
            assert_eq!(read_field::<u32>(pali, 0xa0), 0x5C5C_5C5Cu32);

            // Updated fields match retail semantics.
            assert_eq!(read_field::<u32>(pali, OFF_ICON_SIZE), 48);
            assert_eq!(read_field::<u32>(pali, OFF_VIEW_MODE), 4);
            assert_eq!(read_field::<u32>(pali, OFF_STACK_VIEW_MODE), 4);
            assert_eq!(read_field::<u32>(pali, OFF_STACK_ICON_SIZE), 48);
            assert_eq!(read_field::<PropertyKey>(pali, OFF_GROUP_BY), PK_ITEM_DATE);
            assert_eq!(read_field::<BOOL>(pali, OFF_GROUP_ASC), 0);
            assert_eq!(read_field::<u32>(pali, OFF_STACK_COUNT), 1);
            let sk = read_field::<*mut PropertyKey>(pali, OFF_STACK_KEYS);
            assert!(!sk.is_null());
            assert_eq!(sk.read_unaligned(), PK_ITEM_NAME);
            assert_eq!(read_field::<u32>(pali, OFF_SORT_COUNT), 2);
            let sc = read_field::<*mut SortColumn>(pali, OFF_SORT_COLS);
            assert!(!sc.is_null());
            assert_eq!(sc.read_unaligned().propkey, PK_ITEM_NAME);
            assert_eq!(sc.read_unaligned().direction, 1);
            assert_eq!(sc.add(1).read_unaligned().propkey, PK_SIZE);
            assert_eq!(sc.add(1).read_unaligned().direction, -1);
            // (0x00F0_0004 & !0x0002_0005) | (0x0002_0001 & 0x0002_0005) == 0x00F2_0001
            assert_eq!(read_field::<u32>(pali, OFF_FOLDER_FLAGS), 0x00F2_0001);
            assert!(!read_field::<*mut c_void>(pali, OFF_STACK_DATA).is_null());

            free_ali_owned(pali);
            assert_eq!(new_cat_rel.load(Ordering::SeqCst), 1);
            assert_eq!(mock_tvd_release(tvd), 0);
        }
    }

    #[test]
    fn unstacked_and_failed_optional_getters_match_retail() {
        unsafe {
            let mut inner = default_tvd_inner();
            inner.hr_icon_size = E_FAIL; // retail still writes 0
            inner.hr_view_mode = E_FAIL; // leaves prior view_mode intact
            inner.stack_by = None; // unstacked: leaves stack view/icon untouched, zeroes count/ptr/cat
            inner.hr_sort = E_FAIL; // leaves 0 sort cols, still returns S_OK
            inner.hr_ff = E_FAIL; // leaves folder flags untouched
            let (tvd, _) = make_tvd(inner);

            let mut ali = [0u8; AUTOLISTINIT_SIZE];
            let pali = ali.as_mut_ptr();
            write_field::<u32>(pali, OFF_FOLDER_FLAGS, 0x1357_2468);
            write_field::<u32>(pali, OFF_VIEW_MODE, 7);
            write_field::<u32>(pali, OFF_ICON_SIZE, 99);
            write_field::<u32>(pali, OFF_STACK_VIEW_MODE, 3);
            write_field::<u32>(pali, OFF_STACK_ICON_SIZE, 64);

            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd, null_mut(), pali.cast()),
                S_OK
            );
            assert_eq!(read_field::<u32>(pali, OFF_ICON_SIZE), 0);
            assert_eq!(read_field::<u32>(pali, OFF_VIEW_MODE), 7);
            assert_eq!(read_field::<u32>(pali, OFF_STACK_VIEW_MODE), 3);
            assert_eq!(read_field::<u32>(pali, OFF_STACK_ICON_SIZE), 64);
            assert_eq!(read_field::<u32>(pali, OFF_STACK_COUNT), 0);
            assert!(read_field::<*mut PropertyKey>(pali, OFF_STACK_KEYS).is_null());
            assert!(read_field::<*mut c_void>(pali, OFF_STACK_DATA).is_null());
            assert_eq!(read_field::<u32>(pali, OFF_SORT_COUNT), 0);
            assert!(read_field::<*mut SortColumn>(pali, OFF_SORT_COLS).is_null());
            assert_eq!(read_field::<u32>(pali, OFF_FOLDER_FLAGS), 0x1357_2468);

            assert_eq!(mock_tvd_release(tvd), 0);
        }
    }

    #[test]
    fn duplicate_array_ownership_does_not_free_the_callers_buffer() {
        unsafe {
            let (tvd, _) = make_tvd(default_tvd_inner());
            let mut ali = [0u8; AUTOLISTINIT_SIZE];
            let pali = ali.as_mut_ptr();
            let block = CoTaskMemAlloc(size_of::<SortColumn>());
            assert!(!block.is_null());
            write_field(pali, OFF_SORT_COLS, block);
            write_field(pali, OFF_STACK_KEYS, block);
            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd, null_mut(), pali.cast()),
                E_INVALIDARG
            );
            assert!(crate::misc::combase::malloc::owns(block));
            CoTaskMemFree(block);
            assert_eq!(mock_tvd_release(tvd), 0);
        }
    }

    #[test]
    fn hostile_sort_count_rolls_back_categorizer_and_stack_alloc() {
        unsafe {
            let cat_rel = Arc::new(AtomicU32::new(0));
            let mut inner = default_tvd_inner();
            inner.cat_factory = Some(Arc::clone(&cat_rel));
            inner.sort_count_override = Some(5); // exceeds 4-slot stack buffer
            let (tvd, _) = make_tvd(inner);

            let mut ali = [0u8; AUTOLISTINIT_SIZE];
            let pali = ali.as_mut_ptr();
            let hr = update_auto_list_init_from_top_view_desc(tvd, null_mut(), pali.cast());
            assert_eq!(hr, E_INVALIDARG);
            assert_eq!(ali, [0; AUTOLISTINIT_SIZE]);
            assert_eq!(cat_rel.load(Ordering::SeqCst), 1);
            assert!(read_field::<*mut c_void>(pali, OFF_STACK_DATA).is_null());
            assert!(read_field::<*mut PropertyKey>(pali, OFF_STACK_KEYS).is_null());
            assert_eq!(read_field::<u32>(pali, OFF_STACK_COUNT), 0);
            assert!(read_field::<*mut SortColumn>(pali, OFF_SORT_COLS).is_null());
            assert_eq!(read_field::<u32>(pali, OFF_SORT_COUNT), 0);
            assert_eq!(mock_tvd_release(tvd), 0);
        }
    }

    #[test]
    fn guard_page_and_post_callback_invalidation_and_reentrancy_bound() {
        unsafe {
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let guard_page = region.cast::<u8>().add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(guard_page.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );

            let (tvd, _) = make_tvd(default_tvd_inner());

            // Null pointers rejected before any work.
            assert_eq!(
                update_auto_list_init_from_top_view_desc(null_mut(), null_mut(), region),
                E_POINTER
            );
            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd, null_mut(), null_mut()),
                E_POINTER
            );

            // Straddling PAGE_NOACCESS boundary (1 byte short of AUTOLISTINIT_SIZE).
            let straddle = guard_page.sub(AUTOLISTINIT_SIZE - 1);
            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd, null_mut(), straddle.cast()),
                E_POINTER
            );

            // Exact fit ending at guard boundary succeeds.
            let exact = guard_page.sub(AUTOLISTINIT_SIZE);
            for i in 0..AUTOLISTINIT_SIZE {
                exact.add(i).write(0);
            }
            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd, null_mut(), exact.cast()),
                S_OK
            );
            free_ali_owned(exact);
            assert_eq!(mock_tvd_release(tvd), 0);

            // Post-callback PAGE_NOACCESS invalidation during GetSortColumns rolls back without leak.
            let cat_rel = Arc::new(AtomicU32::new(0));
            let mut inner_inv = default_tvd_inner();
            inner_inv.cat_factory = Some(Arc::clone(&cat_rel));
            inner_inv.protect_pali_on_sort = Some(region as usize);
            let (tvd_inv, _) = make_tvd(inner_inv);
            let ali_on_page = region.cast::<u8>();
            for i in 0..AUTOLISTINIT_SIZE {
                ali_on_page.add(i).write(0);
            }
            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd_inv, null_mut(), ali_on_page.cast()),
                E_POINTER
            );
            assert_eq!(cat_rel.load(Ordering::SeqCst), 1);
            assert_eq!(mock_tvd_release(tvd_inv), 0);
            let _ = VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &mut old_prot);

            // GetIconSize cannot recursively replace the same buffer.
            let mut ali_re = [0u8; AUTOLISTINIT_SIZE];
            let mut inner_re = default_tvd_inner();
            inner_re.stack_by = None;
            inner_re.sort_cols.clear();
            inner_re.reenter_pali_on_icon = Some(ali_re.as_mut_ptr() as usize);
            let (tvd_re, st_re) = make_tvd(inner_re);
            assert_eq!(
                update_auto_list_init_from_top_view_desc(
                    tvd_re,
                    null_mut(),
                    ali_re.as_mut_ptr().cast(),
                ),
                S_OK
            );
            assert_eq!(
                st_re.inner.lock().unwrap().reenter_depth_seen,
                1
            );
            assert_eq!(mock_tvd_release(tvd_re), 0);

            // Non-executable vtable slot on ptvd and psi rejected via checked_com_method.
            let mut custom_vt = [0usize; 22];
            let base_vt = mock_tvd_vtable();
            for i in 0..22 {
                custom_vt[i] = base_vt.add(i).read_unaligned();
            }
            custom_vt[SLOT_TVD_GET_ICON_SIZE] = (&custom_vt as *const [usize; 22]) as usize;
            let mut bogus_obj: *const usize = custom_vt.as_ptr();
            let mut ali_t = [0u8; AUTOLISTINIT_SIZE];
            assert_eq!(
                update_auto_list_init_from_top_view_desc(
                    (&mut bogus_obj as *mut *const usize).cast(),
                    null_mut(),
                    ali_t.as_mut_ptr().cast(),
                ),
                E_POINTER
            );

            // Non-null psi with non-executable BindToHandler slot rejected before modifying pali.
            let (tvd_ok, _) = make_tvd(default_tvd_inner());
            let mut bad_psi_vt = [0usize; 4];
            bad_psi_vt[SLOT_SI_BIND_TO_HANDLER] = (&bad_psi_vt as *const [usize; 4]) as usize;
            let mut bad_psi: *const usize = bad_psi_vt.as_ptr();
            assert_eq!(
                update_auto_list_init_from_top_view_desc(
                    tvd_ok,
                    (&mut bad_psi as *mut *const usize).cast(),
                    ali_t.as_mut_ptr().cast(),
                ),
                E_POINTER
            );

            // Non-null valid IShellItem (via PrivateComTable) takes TopViewDescription_GetGroupByProperty
            // path and populates GroupBy when not suppressed.
            struct DummyItem;
            static LIVE_SI: LazyLock<PrivateComTable<DummyItem>> =
                LazyLock::new(|| PrivateComTable::new(16));
            unsafe extern "win64" fn si_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                LIVE_SI.query_interface(this, riid, ppv, &[], |p| accessible(p, 1, true))
            }
            unsafe extern "win64" fn si_add_ref(this: *mut c_void) -> ULONG {
                LIVE_SI.add_ref(this)
            }
            unsafe extern "win64" fn si_release(this: *mut c_void) -> ULONG {
                let (rem, dropped) = LIVE_SI.release(this);
                drop(dropped);
                rem
            }
            unsafe extern "win64" fn si_bind(
                _this: *mut c_void,
                _pbc: *mut c_void,
                _bhid: *const Guid,
                _riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if !ppv.is_null() {
                    ppv.write_unaligned(null_mut());
                }
                E_NOINTERFACE
            }
            static SI_VT: OnceLock<[usize; 4]> = OnceLock::new();
            let si_vt = register_vtable_once(&SI_VT, || {
                [
                    si_qi as *const () as usize,
                    si_add_ref as *const () as usize,
                    si_release as *const () as usize,
                    si_bind as *const () as usize,
                ]
            });
            let psi = LIVE_SI.alloc(si_vt, Arc::new(DummyItem)).expect("si alloc");
            assert_eq!(
                update_auto_list_init_from_top_view_desc(tvd_ok, psi, ali_t.as_mut_ptr().cast(),),
                S_OK
            );
            assert_eq!(
                read_field::<PropertyKey>(ali_t.as_ptr(), OFF_GROUP_BY),
                PK_ITEM_DATE
            );
            assert_eq!(read_field::<BOOL>(ali_t.as_ptr(), OFF_GROUP_ASC), 0);
            free_ali_owned(ali_t.as_mut_ptr());
            assert_eq!(si_release(psi), 0);
            assert_eq!(mock_tvd_release(tvd_ok), 0);

            assert_ne!(VirtualFree(region, 0, MEM_RELEASE), 0);
        }
    }
}
