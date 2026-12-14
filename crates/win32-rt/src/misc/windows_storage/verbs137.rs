//! Verified `windows.storage.dll` registry-backed shell verb & folder-type
//! command provider exports:
//! - `GetCommandProviderForFolderType` (Win11 `#213`, RVA `0x51BC40`; Wine 12 named)
//! - `GetRegDataDrivenCommand` (Win11 `#223`, RVA `0x1A3E50`; Wine 12 named)
//! - `GetRegDataDrivenCommandWithAssociation` (Win11 `#224`, RVA `0x1A3F50`; Wine 12 named)
//!
//! # Intentionally omitted exports (`StateRepoVerbsCache_*`)
//! Static read-only disassembly of retail x64 `windows.storage.dll` `10.0.26100.863`
//! (SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//! ImageBase `0x180000000`) and matching public `Windows.Storage.pdb`
//! (CodeView GUID `3D78230DF041182ABEE03363FBB75385`):
//! - `StateRepoVerbsCache_Destroy` (`#605`, `0x1803062E0`)
//! - `StateRepoVerbsCache_GetContextMenuVerbs` (`#606`, `0x180337FE0`)
//! - `StateRepoVerbsCache_RebuildCacheAsync` (`#607`, `0x180522160`)
//! All three operate strictly on `StateRepoVerbsCache::RebuildCacheWorker`
//! (`0x180187BEC`), which populates its hash table solely via WinRT
//! `RoGetActivationFactory("Windows.Internal.StateRepository.Application")` /
//! `"Windows.Internal.StateRepository.ApplicationExtension"` (`windows.fileExplorerContextMenus`)
//! and `ext-ms-onecore-appmodel-staterepository-internal-l1-1-3.dll!SRDictionaryToPropertySet`.
//! No StateRepository WinRT broker or packaged-app extension store exists in
//! `win32-rt`, leaving zero genuine guest-local state without shipping empty
//! no-ops or fabricated data.
//!
//! # Static read-only ABI & behavior evidence
//! 1. `GetRegDataDrivenCommand(IUnknown *punkSite, HKEY hkey, LPCWSTR pszName, REFIID riid, void **ppv)`
//!    (`0x1801A3E50`): forwards to `GetRegDataDrivenCommandWithAssociation(punkSite, NULL, hkey, pszName, riid, ppv)`.
//! 2. `GetRegDataDrivenCommandWithAssociation(IUnknown *punkSite, IAssociationElement *pae, HKEY hkey, LPCWSTR pszName, REFIID riid, void **ppv)`
//!    (`0x1801A3F50`):
//!    - Allocates `RegDataDrivenCommand(punkSite, pae)` (`0x1801A4104`), calls
//!      `SetKeyAndName(hkey, pszName)` (`0x1801A4210`), QIs for `riid` via `AsIID`
//!      (`0x1801A4AA0`), releases initial reference.
//!    - Supported IIDs (`AsIID` `0x1801A4AA0` + `CanCastTo` `0x1801A4D24`):
//!      - `IID_IUnknown`                           `{00000000-0000-0000-c000-000000000046}`
//!      - `IID_IObjectWithSite`                    `{fc4801a3-2ba9-11cf-a229-00aa003d7352}`
//!      - `IID_IObjectWithSelection`               `{1c9cd5bb-98e9-4491-a60f-31aacc72b83c}`
//!      - `IID_IObjectWithAssociationElement`      `{e157c3a1-a532-4de2-9480-1452b7426eee}`
//!      - `IID_IExplorerCommand`                   `{a08ce4d0-fa25-44ab-b57c-c7b1c323e0b9}`
//!      - `IID_IExplorerCommand2`                  `{d51836b4-8b5a-4e11-8f97-d489bd4b28c0}`
//!      - `IID_IRegDataDrivenCommand`              `{697d9b7b-a001-4cdd-8be8-eb7874b5b956}`
//!      - `IID_IHandlerInfo`                       `{997706ef-f880-453b-8118-39e1a2d2655a}`
//!      - `IID_IHandlerInfo2`                      `{31cca04c-04d3-4ea9-90de-97b15e87a532}`
//!      - `IID_IServiceProvider`                   `{6d5140c1-7436-11ce-8034-00aa006009fa}`
//!      - `IID_IExplorerCommandWithBackgroundColor` `{9607d266-5f60-49cf-bb1a-8fd2028b037e}`
//!    - `SetKeyAndName` (`0x1801A4210`): maps `"|"` -> `"Windows.separator"`,
//!      resolves `hkey\shell\<verb>` (or uses supplied `IAssociationElement` +
//!      `AssocKeyFromElement` `0x1801A449C`), checks `"ExplorerCommandHandler"`
//!      CLSID, consults site `IHandlerActivationHost` (`{35094a87-8bb1-4237-96c6-c417eebdb078}`),
//!      activates via `CoCreateInstance(..., IID_IExplorerCommand)`, forwards
//!      `IObjectWithSite`, `IInitializeCommand::Initialize(pszName, regBag)`
//!      (`{85075acf-231f-40ea-9610-d26b7b58f638}`), `IObjectWithSelection`,
//!      `IObjectWithAssociationElement`, and `IRegDataDrivenCommand::SetKeyAndName`.
//!    - Registry-driven metadata: `GetTitle` (`MUIVerb_39696859` -> `MUIVerb` -> `""` -> verb name),
//!      `GetIcon` (`Icon`), `GetToolTip` (`Description`), `GetDescription` (`MUIVerbInfo`),
//!      `GetToolTipTitle` (`DescriptionTitle`), `GetCanonicalName` (`CanonicalName` GUID),
//!      `GetFlags` (`"|"` -> `ECF_ISSEPARATOR 0x8`, `CommandFlags`, `SubCommands`/
//!      `ExtendedSubCommandsKey` -> `ECF_HASSUBCOMMANDS 0x1`, empty `HasLUAShield` ->
//!      `ECF_HASLUASHIELD 0x10`), `GetPosition` (`Position`: `Before`=1, `After`=2,
//!      `Last`=3 + `PositionCompare` GUID), `GetState` (`CommandStateHandler` +
//!      `CommandStateSync` -> `E_PENDING 0x8000000A` when `!fOkToBeSlow`,
//!      `MultiSelectModel`, `ImpliedSelectionModel` + `AttributeMask`/`AttributeValue`),
//!      `Invoke` (delegate `IExplorerCommand::Invoke`, else `command\DelegateExecute`
//!      `IExecuteCommand` `{7f9185b0-cb92-43c5-80a9-92277a4f7b54}`), `EnumSubCommands`
//!      (`SubCommands` / `Shell` / `ExtendedSubCommandsKey`, `E_FAIL` when absent).
//! 3. `GetCommandProviderForFolderType(REFGUID ftid, IExplorerCommandProvider **ppv)`
//!    (`0x18051BC40`):
//!    - Constructs `CFolderTypeCommandProvider(ftid)` (`IExplorerCommandProvider`
//!      `{64961751-0835-43c0-8ffe-d57686530e64}`).
//!    - `GetCommand` (`0x1803BC2E0`): zeroes `*ppv`, returns `E_NOTIMPL`.
//!    - `GetCommands(punkSite, riid, ppv)` (`0x180518E50`): queries `IFolderView`
//!      selection via `IUnknown_QueryCurrentView` (`0x1801A699C`) +
//!      `GetSelectionStateFromItemArray` (`== 2` -> `TasksNoItemsSelected`, else
//!      `TasksItemsSelected`), opens `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes\{GUID}\<Tasks*>`
//!      walking `"Parent"` GUID chain, returns `CExplorerCommandEnumerator`
//!      (`IEnumExplorerCommand` `{a88826f8-186f-4987-aade-ea0cef8fbfe8}` +
//!      `IObjectWithRegistryKey` `{d960050c-f4e1-4294-ac4b-598913605923}`).
//!    - `CExplorerCommandEnumerator` (`0x1801A1E7C`, `0x18051A360`): supports
//!      semicolon-delimited canonical names (`""` / `"SubCommands"` -> `CLSID_CommandStore`
//!      / `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\CommandStore\shell\<name>`),
//!      `Shell` subkeys (`GetRegDataDrivenCommandWithAssociation`), and numbered
//!      `"0"`, `"1"`, ... / `"Unordered"` GUID subkeys (`CFolderTypeCommand`:
//!      `Title`, `Icon`, `InfoTip`, `GetCanonicalName`, `GetFlags` = 0, `GetState`,
//!      `Invoke` via `DelegateExecute`).

use crate::advapi32::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegQueryValueExW,
};
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface;
use crate::misc::ole32::{CLSIDFromString, CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shlwapi::StrCmpICW;
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HANDLE, HRESULT, LPCWSTR, LPWSTR, S_FALSE, S_OK,
};
use std::cell::{Cell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use super::storage_arrays::GetSelectionStateFromItemArray;
use super::storage_policy::RegistryVerbs_GetHandlerMultiSelectModel;

// ---------------------------------------------------------------------------
// Verified IIDs, CLSIDs, HRESULTs, and Shell constants
// ---------------------------------------------------------------------------

const CLSID_REG_DATA_DRIVEN_COMMAND: Guid = guid("02df6db6-9405-4812-b3f6-500e8615b7af");
const CLSID_COMMAND_STORE: Guid = guid("f5a8b627-4d46-4d65-92f3-73626ae31971");

const IID_IOBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_IOBJECT_WITH_SELECTION: Guid = guid("1c9cd5bb-98e9-4491-a60f-31aacc72b83c");
const IID_IOBJECT_WITH_ASSOC_ELEMENT: Guid = guid("e157c3a1-a532-4de2-9480-1452b7426eee");
const IID_IEXPLORER_COMMAND: Guid = guid("a08ce4d0-fa25-44ab-b57c-c7b1c323e0b9");
const IID_IEXPLORER_COMMAND2: Guid = guid("d51836b4-8b5a-4e11-8f97-d489bd4b28c0");
const IID_IREG_DATA_DRIVEN_COMMAND: Guid = guid("697d9b7b-a001-4cdd-8be8-eb7874b5b956");
const IID_IHANDLER_INFO: Guid = guid("997706ef-f880-453b-8118-39e1a2d2655a");
const IID_IHANDLER_INFO2: Guid = guid("31cca04c-04d3-4ea9-90de-97b15e87a532");
const IID_ISERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const IID_IEXPLORER_COMMAND_WITH_BG_COLOR: Guid = guid("9607d266-5f60-49cf-bb1a-8fd2028b037e");

const IID_IEXPLORER_COMMAND_PROVIDER: Guid = guid("64961751-0835-43c0-8ffe-d57686530e64");
const IID_IENUM_EXPLORER_COMMAND: Guid = guid("a88826f8-186f-4987-aade-ea0cef8fbfe8");
const IID_IOBJECT_WITH_REGISTRY_KEY: Guid = guid("d960050c-f4e1-4294-ac4b-598913605923");
const IID_IEXPLORER_COMMAND_STATE: Guid = guid("bddacb60-7657-47ae-8445-d23e1acf82ae");
const IID_IINITIALIZE_COMMAND: Guid = guid("85075acf-231f-40ea-9610-d26b7b58f638");
const IID_IEXECUTE_COMMAND: Guid = guid("7f9185b0-cb92-43c5-80a9-92277a4f7b54");
const IID_IHANDLER_ACTIVATION_HOST: Guid = guid("35094a87-8bb1-4237-96c6-c417eebdb078");
const IID_ICOMMAND_STORE: Guid = guid("3ef82a5e-f7d2-4688-9e64-90614e7820c8");
const IID_IOBJECT_WITH_QUERY_SOURCE: Guid = guid("b3dcb623-4280-4eb1-84b3-8d07e84f299a");
const IID_IPROPERTY_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const IID_IFOLDER_VIEW: Guid = guid("cde725b0-ccc9-4519-917e-325d72fab4ce");
const IID_ISHELL_BROWSER: Guid = guid("000214e2-0000-0000-c000-000000000046");
const IID_ISHELL_ITEM_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");

const FOLDERTYPEID_INVALID: Guid = guid("57807898-8c4f-4462-bb63-71042380b109");

const E_PENDING: HRESULT = 0x8000_000Au32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_ERROR_INVALID_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const ERROR_SUCCESS: u32 = 0;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const RRF_NOEXPAND: u32 = 0x1000_0000;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const CLSCTX_INPROC_AND_LOCAL: u32 = 0x5;

// EXPCMDFLAGS
const ECF_DEFAULT: u32 = 0x0000;
const ECF_HASSUBCOMMANDS: u32 = 0x0001;
const ECF_ISSEPARATOR: u32 = 0x0008;
const ECF_HASLUASHIELD: u32 = 0x0010;

// EXPCMDSTATE
const ECS_ENABLED: u32 = 0x0000;
const ECS_DISABLED: u32 = 0x0001;
const ECS_HIDDEN: u32 = 0x0002;

// CMDPOS (verified in RegDataDrivenCommand::GetPosition 0x1805194A0)
const CMDPOS_DEFAULT: u32 = 0;
const CMDPOS_BEFORE: u32 = 1;
const CMDPOS_AFTER: u32 = 2;
const CMDPOS_LAST: u32 = 3;

// ASSOCQUERY values verified from retail RegDataDrivenCommand
const ASSOCQUERY_DIRECT_VALUE: u32 = 0x010F_0000;
const ASSOCQUERY_INDIRECT_STRING: u32 = 0x0117_0001;
const ASSOCQUERY_APP_DISPLAY_NAME: u32 = 0x0217_0008;
const ASSOCQUERY_APP_ICON_REF: u32 = 0x0207_001B;
const ASSOCQUERY_APP_ID: u32 = 0x0007_0005;
const ASSOCQUERY_APP_PUBLISHER: u32 = 0x0217_001F;
const ASSOCQUERY_EXPLORER_COMMAND_HANDLER: u32 = 0x0247_0017;
const ASSOCQUERY_COMMAND_STATE_HANDLER: u32 = 0x0247_0018;

// SVGIO flags for IFolderView::ItemCount / Items
const SVGIO_SELECTION: u32 = 0x0000_0001;
const SVGIO_FLAG_VIEWORDER_SELECTION: u32 = 0x8000_0001;

// MultiSelectModel values (matches storage_policy::RegistryVerbs_GetHandlerMultiSelectModel)
const MSM_SINGLE: i32 = 0;
const MSM_DOCUMENT: i32 = 1;
const DEFAULT_DOCUMENT_MULTISELECT_MAX: u32 = 15;

// Bounds protecting host resources from adversarial guest inputs
const MAX_WIDE_LEN: usize = 32_768;
const MAX_REG_VALUE_BYTES: usize = 65_536;
const MAX_ENUM_ENTRIES: usize = 4_096;
const MAX_FOLDER_TYPE_HOPS: usize = 16;
const MAX_EXTENSION_CLASSES: usize = 1_024;
const MAX_ACTIVATION_DEPTH: u32 = 8;

const FOLDER_TYPES_ROOT: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes";
const COMMAND_STORE_ROOT: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\CommandStore";

thread_local! {
    static ACTIVATION_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ActivationDepthGuard;

impl ActivationDepthGuard {
    fn enter() -> Result<Self, HRESULT> {
        ACTIVATION_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_ACTIVATION_DEPTH {
                Err(E_FAIL)
            } else {
                d.set(cur + 1);
                Ok(Self)
            }
        })
    }
}

impl Drop for ActivationDepthGuard {
    fn drop(&mut self) {
        ACTIVATION_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

// ---------------------------------------------------------------------------
// Memory safety, unaligned I/O, registry RAII, and validated COM dispatch
// ---------------------------------------------------------------------------

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    let signed = code as i32;
    if signed <= 0 {
        signed
    } else {
        ((code & 0xFFFF) | 0x8007_0000) as i32
    }
}

#[inline]
fn is_accessible(addr: usize, len: usize, write: bool) -> bool {
    addr != 0 && addr.checked_add(len).is_some() && inaccessible(addr, len, write).is_none()
}

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

#[inline]
unsafe fn read_guid_checked(ptr: *const Guid) -> Option<Guid> {
    if !is_accessible(ptr as usize, size_of::<Guid>(), false) {
        return None;
    }
    Some(ptr.read_unaligned())
}

#[inline]
fn hr_status(res: Result<(), HRESULT>) -> HRESULT {
    res.err().unwrap_or(S_OK)
}

#[inline]
unsafe fn write_guid_checked(ptr: *mut Guid, val: Guid) -> Result<(), HRESULT> {
    if !is_accessible(ptr as usize, size_of::<Guid>(), true) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(val);
    Ok(())
}

#[inline]
unsafe fn write_u32_checked(ptr: *mut u32, val: u32) -> Result<(), HRESULT> {
    if !is_accessible(ptr as usize, size_of::<u32>(), true) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(val);
    Ok(())
}

#[inline]
unsafe fn prepare_out_ptr<T>(out: *mut *mut T) -> Result<(), HRESULT> {
    if !is_accessible(out as usize, size_of::<*mut T>(), true) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn read_wide_z_checked(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let base = ptr as usize;
    let mut units = Vec::new();
    for i in 0..max_units {
        let Some(addr) = base.checked_add(i * 2) else {
            return Err(E_POINTER);
        };
        if !is_accessible(addr, 2, false) {
            return Err(E_POINTER);
        }
        let ch = (addr as *const u16).read_unaligned();
        if ch == 0 {
            return Ok(units);
        }
        units.push(ch);
    }
    Err(E_POINTER)
}

unsafe fn alloc_cotask_wide_z(units: &[u16]) -> Result<LPWSTR, HRESULT> {
    let total_units = units.len().checked_add(1).ok_or(E_OUTOFMEMORY)?;
    let bytes = total_units.checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(bytes).cast::<u16>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        mem.add(i).write_unaligned(u);
    }
    mem.add(units.len()).write_unaligned(0);
    Ok(mem)
}

unsafe fn write_cotask_wide_out(out: *mut LPWSTR, units: &[u16]) -> HRESULT {
    let mem = match alloc_cotask_wide_z(units) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    if !is_accessible(out as usize, size_of::<LPWSTR>(), true) {
        CoTaskMemFree(mem.cast());
        return E_POINTER;
    }
    out.write_unaligned(mem);
    S_OK
}

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

unsafe fn parse_guid_w(units: &[u16]) -> Option<Guid> {
    let mut z = Vec::with_capacity(units.len() + 1);
    z.extend_from_slice(units);
    z.push(0);
    let mut raw = [0u8; 16];
    if CLSIDFromString(z.as_ptr(), raw.as_mut_ptr()) >= 0 {
        Some(Guid::from_bytes(raw))
    } else {
        None
    }
}

fn is_predefined_hkey(h: HANDLE) -> bool {
    let v = h as usize;
    (0x8000_0000usize..=0x8000_0007usize).contains(&v)
}

struct OwnedRegKey(HANDLE);

unsafe impl Send for OwnedRegKey {}
unsafe impl Sync for OwnedRegKey {}

impl OwnedRegKey {
    #[inline]
    fn as_raw(&self) -> HANDLE {
        self.0
    }

    unsafe fn dup_from(hkey: HANDLE, sam: u32) -> Result<Self, HRESULT> {
        if hkey.is_null() {
            return Err(HRESULT_ERROR_INVALID_HANDLE);
        }
        let mut out: HANDLE = null_mut();
        let rc = RegOpenKeyExW(hkey, null(), 0, sam, &mut out);
        if rc != ERROR_SUCCESS {
            return Err(hresult_from_win32(rc));
        }
        if out.is_null() {
            return Err(HRESULT_ERROR_INVALID_HANDLE);
        }
        Ok(Self(out))
    }

    unsafe fn open_subkey(&self, subkey_z: &[u16], sam: u32) -> Result<Self, HRESULT> {
        let mut out: HANDLE = null_mut();
        let rc = RegOpenKeyExW(self.0, subkey_z.as_ptr(), 0, sam, &mut out);
        if rc != ERROR_SUCCESS {
            return Err(hresult_from_win32(rc));
        }
        if out.is_null() {
            return Err(HRESULT_ERROR_FILE_NOT_FOUND);
        }
        Ok(Self(out))
    }

    unsafe fn duplicate(&self, sam: u32) -> Result<Self, HRESULT> {
        Self::dup_from(self.0, sam)
    }

    fn into_raw(self) -> HANDLE {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_null() && !is_predefined_hkey(self.0) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

unsafe fn reg_open_root_subkey(root: HANDLE, subkey: &str, sam: u32) -> Result<OwnedRegKey, HRESULT> {
    let sub_z = to_wide_z(subkey);
    let mut out: HANDLE = null_mut();
    let rc = RegOpenKeyExW(root, sub_z.as_ptr(), 0, sam, &mut out);
    if rc != ERROR_SUCCESS || out.is_null() {
        return Err(hresult_from_win32(if rc == ERROR_SUCCESS { 2 } else { rc }));
    }
    Ok(OwnedRegKey(out))
}

unsafe fn reg_read_string_w(hkey: HANDLE, value_name: Option<&str>) -> Result<Vec<u16>, HRESULT> {
    let name_z = value_name.map(to_wide_z);
    let name_ptr = name_z.as_ref().map_or(null(), |v| v.as_ptr());
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut cb: u32 = 0;
    let rc = RegGetValueW(hkey, null(), name_ptr, flags, null_mut(), null_mut(), &mut cb);
    if rc != ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    if cb as usize > MAX_REG_VALUE_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    if cb == 0 {
        return Ok(Vec::new());
    }
    let words = ((cb as usize) + 1) / 2;
    let mut buf = vec![0u16; words.max(1)];
    let mut cb2 = (buf.len() * 2) as u32;
    let rc2 = RegGetValueW(
        hkey,
        null(),
        name_ptr,
        flags,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut cb2,
    );
    if rc2 != ERROR_SUCCESS {
        return Err(hresult_from_win32(rc2));
    }
    let actual_words = ((cb2 as usize) / 2).min(buf.len());
    buf.truncate(actual_words);
    if let Some(pos) = buf.iter().position(|&c| c == 0) {
        buf.truncate(pos);
    }
    Ok(buf)
}

unsafe fn reg_read_dword(hkey: HANDLE, value_name: &str) -> Result<u32, HRESULT> {
    let name_z = to_wide_z(value_name);
    let mut val: u32 = 0;
    let mut cb: u32 = size_of::<u32>() as u32;
    let rc = RegGetValueW(
        hkey,
        null(),
        name_z.as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&raw mut val).cast(),
        &mut cb,
    );
    if rc != ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    Ok(val)
}

unsafe fn reg_value_exists(hkey: HANDLE, value_name: &str) -> bool {
    let name_z = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    RegQueryValueExW(hkey, name_z.as_ptr(), null_mut(), &mut ty, null_mut(), &mut cb)
        == ERROR_SUCCESS
}

unsafe fn reg_enum_subkeys(hkey: HANDLE) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    let mut buf = [0u16; 260];
    for idx in 0..MAX_ENUM_ENTRIES as u32 {
        let mut cch = buf.len() as u32;
        let rc = RegEnumKeyExW(
            hkey,
            idx,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != ERROR_SUCCESS {
            break;
        }
        let len = (cch as usize).min(buf.len());
        out.push(buf[..len].to_vec());
    }
    out
}

unsafe fn create_reg_property_bag(hkey: HANDLE) -> Result<GuardedComPtr, HRESULT> {
    let fn_ptr = crate::lookup_ordinal("shlwapi.dll", 471).ok_or(E_FAIL)?;
    let create_bag: unsafe extern "win64" fn(
        HANDLE,
        LPCWSTR,
        u32,
        *const Guid,
        *mut *mut c_void,
    ) -> HRESULT = std::mem::transmute(fn_ptr);
    let mut bag: *mut c_void = null_mut();
    let hr = create_bag(hkey, null(), 0, &IID_IPROPERTY_BAG, &mut bag);
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(bag, &[0, 1, 2, 3])
}

// ---------------------------------------------------------------------------
// Validated guest/host COM pointer & call wrappers
// ---------------------------------------------------------------------------

unsafe fn call_com_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let target = match interface::method(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(
        target,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ) as HRESULT
}

unsafe fn call_com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    if let Ok(target) = interface::method(obj, 2) {
        let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn call_com_qi(obj: *mut c_void, iid: &Guid) -> Result<*mut c_void, HRESULT> {
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(obj, 0, &[iid as *const Guid as u64, (&raw mut out) as u64]);
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }
    Ok(out)
}

unsafe fn pin_and_write_out_ptr(ppv: *mut *mut c_void, obj: *mut c_void) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        call_com_release(obj);
        return E_POINTER;
    }
    ppv.write_unaligned(obj);
    S_OK
}

struct GuardedComPtr(*mut c_void);

unsafe impl Send for GuardedComPtr {}
unsafe impl Sync for GuardedComPtr {}

impl GuardedComPtr {
    unsafe fn from_raw_checked(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_FAIL);
        }
        interface::method(raw, 2)?;
        let guard = Self(raw);
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        Ok(guard)
    }

    unsafe fn retain(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_POINTER);
        }
        interface::method(raw, 0)?;
        let addref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        let refs = crate::call_guest8(addref, raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        if refs == 0 {
            return Err(E_POINTER);
        }
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    fn into_raw(self) -> *mut c_void {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for GuardedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { call_com_release(self.0) };
        }
    }
}

/// Mirrors `IUnknown_QueryService`: QI `punk` for `IServiceProvider`, call
/// `QueryService(guid_service, riid, &out)`.
unsafe fn iunknown_query_service(
    punk: *mut c_void,
    guid_service: &Guid,
    riid: &Guid,
    required_slots: &[usize],
) -> Result<GuardedComPtr, HRESULT> {
    if punk.is_null() {
        return Err(E_NOINTERFACE);
    }
    let sp_raw = call_com_qi(punk, &IID_ISERVICE_PROVIDER)?;
    let sp = GuardedComPtr::from_raw_checked(sp_raw, &[0, 1, 2, 3])?;
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        sp.as_ptr(),
        3,
        &[
            guid_service as *const Guid as u64,
            riid as *const Guid as u64,
            (&raw mut out) as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(out, required_slots)
}

/// Mirrors `IUnknown_SetSite`: QI `punk` for `IObjectWithSite`, call `SetSite(site)`.
unsafe fn iunknown_set_site(punk: *mut c_void, site: *mut c_void) {
    if punk.is_null() {
        return;
    }
    if let Ok(ows_raw) = call_com_qi(punk, &IID_IOBJECT_WITH_SITE) {
        if let Ok(ows) = GuardedComPtr::from_raw_checked(ows_raw, &[0, 1, 2, 3]) {
            let _ = call_com_hr(ows.as_ptr(), 3, &[site as u64]);
        }
    }
}

/// Mirrors `IInitializeCommand_InitializeWithHKEY` (`0x1801A64A8`).
unsafe fn initialize_command_with_hkey(
    punk: *mut c_void,
    verb_name_z: &[u16],
    hkey: HANDLE,
) -> HRESULT {
    let init_raw = match call_com_qi(punk, &IID_IINITIALIZE_COMMAND) {
        Ok(p) => p,
        Err(_) => return S_FALSE,
    };
    let init_cmd = match GuardedComPtr::from_raw_checked(init_raw, &[0, 1, 2, 3]) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let bag = match create_reg_property_bag(hkey) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    call_com_hr(
        init_cmd.as_ptr(),
        3,
        &[verb_name_z.as_ptr() as u64, bag.as_ptr() as u64],
    )
}

/// Mirrors `AssocKeyFromElement` (`0x1801A449C`):
/// `pae -> QI(IObjectWithQuerySource) -> GetSource(IID_IObjectWithRegistryKey) -> GetKey(sam, &hkey)`.
unsafe fn assoc_key_from_element(pae: *mut c_void, sam: u32) -> Result<OwnedRegKey, HRESULT> {
    let owqs_raw = call_com_qi(pae, &IID_IOBJECT_WITH_QUERY_SOURCE)?;
    let owqs = GuardedComPtr::from_raw_checked(owqs_raw, &[0, 1, 2, 4])?;
    let mut owrk_raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        owqs.as_ptr(),
        4, // GetSource(REFIID, void **)
        &[
            &IID_IOBJECT_WITH_REGISTRY_KEY as *const Guid as u64,
            (&raw mut owrk_raw) as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    let owrk = GuardedComPtr::from_raw_checked(owrk_raw, &[0, 1, 2, 4])?;
    let mut raw_key: HANDLE = null_mut();
    let hr2 = call_com_hr(
        owrk.as_ptr(),
        4, // GetKey(REGSAM, HKEY *)
        &[sam as u64, (&raw mut raw_key) as u64],
    );
    if hr2 < 0 {
        return Err(hr2);
    }
    if raw_key.is_null() {
        return Err(E_FAIL);
    }
    Ok(OwnedRegKey(raw_key))
}

/// Query a `CoTaskMemAlloc`-allocated string from `IAssociationElement::QueryString` (slot 3).
unsafe fn assoc_query_string(
    pae: *mut c_void,
    query: u32,
    extra: Option<&str>,
) -> Result<Vec<u16>, HRESULT> {
    let extra_z = extra.map(to_wide_z);
    let extra_ptr = extra_z.as_ref().map_or(null(), |v| v.as_ptr());
    let mut out_w: LPWSTR = null_mut();
    let hr = call_com_hr(
        pae,
        3, // QueryString(ASSOCQUERY, LPCWSTR, LPWSTR *)
        &[query as u64, extra_ptr as u64, (&raw mut out_w) as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    if out_w.is_null() {
        return Err(E_FAIL);
    }
    let res = read_wide_z_checked(out_w, MAX_WIDE_LEN);
    CoTaskMemFree(out_w.cast());
    res
}

/// Query a `GUID` from `IAssociationElement::QueryGuid` (slot 5).
unsafe fn assoc_query_guid(
    pae: *mut c_void,
    query: u32,
    extra: Option<&str>,
) -> Result<Guid, HRESULT> {
    let extra_z = extra.map(to_wide_z);
    let extra_ptr = extra_z.as_ref().map_or(null(), |v| v.as_ptr());
    let mut g = Guid::ZERO;
    let hr = call_com_hr(
        pae,
        5, // QueryGuid(ASSOCQUERY, LPCWSTR, GUID *)
        &[query as u64, extra_ptr as u64, (&raw mut g) as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    Ok(g)
}

/// Mirrors `IUnknown_QueryCurrentView` (`0x1801A699C`):
/// 1) `IUnknown_QueryService(punk, IID_IFolderView, IID_IFolderView)`
/// 2) `QI(punk, IID_IFolderView)`
/// 3) `IUnknown_QueryService(punk, IID_IShellBrowser, IID_IShellBrowser)` ->
///    `QueryActiveShellView` (slot 15) -> `QI(IID_IFolderView)`.
unsafe fn query_current_folder_view(punk: *mut c_void) -> Option<GuardedComPtr> {
    if punk.is_null() {
        return None;
    }
    if let Ok(fv) = iunknown_query_service(punk, &IID_IFOLDER_VIEW, &IID_IFOLDER_VIEW, &[0, 1, 2, 7, 8]) {
        return Some(fv);
    }
    if let Ok(fv_raw) = call_com_qi(punk, &IID_IFOLDER_VIEW) {
        if let Ok(fv) = GuardedComPtr::from_raw_checked(fv_raw, &[0, 1, 2, 7, 8]) {
            return Some(fv);
        }
    }
    let sb = iunknown_query_service(punk, &IID_ISHELL_BROWSER, &IID_ISHELL_BROWSER, &[0, 1, 2, 15])
        .ok()?;
    let mut view_raw: *mut c_void = null_mut();
    let hr = call_com_hr(sb.as_ptr(), 15, &[(&raw mut view_raw) as u64]);
    if hr < 0 || view_raw.is_null() {
        return None;
    }
    let view = GuardedComPtr::from_raw_checked(view_raw, &[0, 1, 2]).ok()?;
    let fv_raw = call_com_qi(view.as_ptr(), &IID_IFOLDER_VIEW).ok()?;
    GuardedComPtr::from_raw_checked(fv_raw, &[0, 1, 2, 7, 8]).ok()
}

/// Mirrors `SHGetItemArrayOfSelection(punkSite, NULL, SHICOIA_DEFAULT, &psia)` (`0x1801A6578`).
unsafe fn get_site_selection_array(punk_site: *mut c_void) -> Option<GuardedComPtr> {
    let fv = query_current_folder_view(punk_site)?;
    let mut count: i32 = 0;
    let hr_cnt = call_com_hr(
        fv.as_ptr(),
        7, // IFolderView::ItemCount(UINT uFlags, int *pcItems)
        &[SVGIO_SELECTION as u64, (&raw mut count) as u64],
    );
    if hr_cnt < 0 || count <= 0 {
        return None;
    }
    let mut psia_raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        fv.as_ptr(),
        8, // IFolderView::Items(UINT uFlags, REFIID riid, void **ppv)
        &[
            SVGIO_FLAG_VIEWORDER_SELECTION as u64,
            &IID_ISHELL_ITEM_ARRAY as *const Guid as u64,
            (&raw mut psia_raw) as u64,
        ],
    );
    if hr < 0 || psia_raw.is_null() {
        return None;
    }
    GuardedComPtr::from_raw_checked(psia_raw, &[0, 1, 2, 7, 8]).ok()
}

/// Query `IShellItemArray::GetCount` (slot 7).
unsafe fn shell_item_array_count(psia: *mut c_void) -> Result<u32, HRESULT> {
    let mut count: u32 = 0;
    let hr = call_com_hr(psia, 7, &[(&raw mut count) as u64]);
    if hr < 0 {
        return Err(hr);
    }
    Ok(count)
}

/// Mirrors `RegistryVerbs_CheckComVerbSupportsSelectionMode` (`0x1801A573C`).
unsafe fn verb_supports_selection_mode(hkey_verb: HANDLE, psia: *mut c_void) -> bool {
    let count = if psia.is_null() {
        0
    } else {
        shell_item_array_count(psia).unwrap_or(0)
    };
    let model = RegistryVerbs_GetHandlerMultiSelectModel(hkey_verb, 1);
    match model {
        MSM_SINGLE => count <= 1,
        MSM_DOCUMENT => {
            let max_items = reg_read_dword(hkey_verb, "MultipleInvokePromptMinimum")
                .unwrap_or(DEFAULT_DOCUMENT_MULTISELECT_MAX)
                .max(1);
            count <= max_items
        }
        _ => true, // MSM_PLAYER
    }
}

/// Invoke `IExecuteCommand` (`DelegateExecute` CLSID) from a `command` subkey.
unsafe fn invoke_delegate_execute(
    hkey_verb: HANDLE,
    verb_name_z: &[u16],
    site: Option<Arc<GuardedComPtr>>,
    selection: Option<Arc<GuardedComPtr>>,
    host_handler_info2: *mut c_void,
    clsid_opt: Option<Guid>,
) -> HRESULT {
    let _depth = match ActivationDepthGuard::enter() {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let clsid = match clsid_opt {
        Some(c) if c != Guid::ZERO => c,
        _ => {
            let cmd_sub = to_wide_z("command");
            let mut found: Option<Guid> = None;
            if let Ok(cmd_key) = OwnedRegKey::dup_from(hkey_verb, KEY_READ)
                .and_then(|k| k.open_subkey(&cmd_sub, KEY_READ))
            {
                if let Ok(clsid_w) = reg_read_string_w(cmd_key.as_raw(), Some("DelegateExecute")) {
                    found = parse_guid_w(&clsid_w);
                }
            }
            if found.is_none() {
                if let Ok(clsid_w) = reg_read_string_w(hkey_verb, Some("DelegateExecute")) {
                    found = parse_guid_w(&clsid_w);
                }
            }
            match found {
                Some(c) if c != Guid::ZERO => c,
                _ => return E_FAIL,
            }
        }
    };

    if let Some(ref s) = site {
        if let Ok(host) = iunknown_query_service(
            s.as_ptr(),
            &IID_IHANDLER_ACTIVATION_HOST,
            &IID_IHANDLER_ACTIVATION_HOST,
            &[0, 1, 2, 3],
        ) {
            let sel_ptr = selection.as_ref().map_or(null_mut(), |x| x.as_ptr());
            let hr_host = call_com_hr(
                host.as_ptr(),
                3, // BeforeCoCreateInstance(REFCLSID, IShellItemArray *, IHandlerInfo *)
                &[
                    &clsid as *const Guid as u64,
                    sel_ptr as u64,
                    host_handler_info2 as u64,
                ],
            );
            if hr_host < 0 {
                return hr_host;
            }
        }
    }

    let mut exec_raw: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        clsid.to_bytes().as_ptr(),
        null_mut(),
        CLSCTX_INPROC_AND_LOCAL,
        IID_IEXECUTE_COMMAND.to_bytes().as_ptr(),
        &mut exec_raw,
    );
    if hr < 0 {
        return hr;
    }
    let exec_cmd = match GuardedComPtr::from_raw_checked(exec_raw, &[0, 1, 2, 6, 9]) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    if let Some(ref s) = site {
        iunknown_set_site(exec_cmd.as_ptr(), s.as_ptr());
    }
    if let Some(ref sel) = selection {
        if let Ok(ows_raw) = call_com_qi(exec_cmd.as_ptr(), &IID_IOBJECT_WITH_SELECTION) {
            if let Ok(ows) = GuardedComPtr::from_raw_checked(ows_raw, &[0, 1, 2, 3]) {
                let _ = call_com_hr(ows.as_ptr(), 3, &[sel.as_ptr() as u64]);
            }
        }
    }
    let hr_init = initialize_command_with_hkey(exec_cmd.as_ptr(), verb_name_z, hkey_verb);
    if hr_init < 0 {
        return hr_init;
    }
    let _ = call_com_hr(exec_cmd.as_ptr(), 6, &[1u64]); // SetShowWindow(SW_SHOWNORMAL)
    call_com_hr(exec_cmd.as_ptr(), 9, &[]) // Execute()
}

// ---------------------------------------------------------------------------
// 1. RegDataDrivenCommand (10 COM interfaces, private state, live identities)
// ---------------------------------------------------------------------------

const REG_CMD_IFACE_COUNT: usize = 10;
const REG_CMD_IDX_EXPLORER_CMD: usize = 0;
const REG_CMD_IDX_EXPLORER_CMD2: usize = 1;
const REG_CMD_IDX_REG_DRIVEN: usize = 2;
const REG_CMD_IDX_SITE: usize = 3;
const REG_CMD_IDX_SELECTION: usize = 4;
const REG_CMD_IDX_ASSOC: usize = 5;
const REG_CMD_IDX_HANDLER_INFO: usize = 6;
const REG_CMD_IDX_HANDLER_INFO2: usize = 7;
const REG_CMD_IDX_SERVICE_PROVIDER: usize = 8;
const REG_CMD_IDX_BG_COLOR: usize = 9;

struct RegDataDrivenState {
    site: Option<Arc<GuardedComPtr>>,
    selection: Option<Arc<GuardedComPtr>>,
    assoc_elem: Option<Arc<GuardedComPtr>>,
    delegate: Option<Arc<GuardedComPtr>>,
    delegate2: Option<Arc<GuardedComPtr>>,
    parent_key: Option<OwnedRegKey>,
    verb_key: Option<OwnedRegKey>,
    verb_name_w: Vec<u16>,
    initialized: bool,
    #[allow(dead_code)]
    internal_extension_classes: Vec<Guid>,
}

impl Default for RegDataDrivenState {
    fn default() -> Self {
        Self {
            site: None,
            selection: None,
            assoc_elem: None,
            delegate: None,
            delegate2: None,
            parent_key: None,
            verb_key: None,
            verb_name_w: Vec::new(),
            initialized: false,
            internal_extension_classes: Vec::new(),
        }
    }
}

struct RegDataDrivenCommandObj {
    vtbls: Box<[UnsafeCell<usize>; REG_CMD_IFACE_COUNT]>,
    state: Mutex<RegDataDrivenState>,
}

unsafe impl Send for RegDataDrivenCommandObj {}
unsafe impl Sync for RegDataDrivenCommandObj {}

impl RegDataDrivenCommandObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.vtbls.as_ptr() as usize
    }

    #[inline]
    fn iface_ptr(&self, idx: usize) -> *mut c_void {
        (self.base_addr() + idx * size_of::<usize>()) as *mut c_void
    }
}

impl Drop for RegDataDrivenCommandObj {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let _d2 = st.delegate2.take();
        let _d1 = st.delegate.take();
        let _ae = st.assoc_elem.take();
        let _sel = st.selection.take();
        let _site = st.site.take();
        let _vk = st.verb_key.take();
        let _pk = st.parent_key.take();
    }
}

struct RegCmdTable {
    roots: HashMap<usize, (u32, Arc<RegDataDrivenCommandObj>)>,
    ifaces: HashMap<usize, usize>,
}

static LIVE_REG_CMD: LazyLock<Mutex<RegCmdTable>> = LazyLock::new(|| {
    Mutex::new(RegCmdTable {
        roots: HashMap::new(),
        ifaces: HashMap::new(),
    })
});

fn pin_reg_cmd(this: *mut c_void) -> Option<Arc<RegDataDrivenCommandObj>> {
    let table = LIVE_REG_CMD.lock().unwrap_or_else(|e| e.into_inner());
    let base = *table.ifaces.get(&(this as usize))?;
    Some(Arc::clone(&table.roots.get(&base)?.1))
}

fn reg_cmd_add_ref(this: *mut c_void) -> u32 {
    let mut table = LIVE_REG_CMD.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&base) = table.ifaces.get(&(this as usize)) else {
        return 0;
    };
    let Some((refs, _)) = table.roots.get_mut(&base) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

fn reg_cmd_release(this: *mut c_void) -> u32 {
    let dropped = {
        let mut table = LIVE_REG_CMD.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&base) = table.ifaces.get(&(this as usize)) else {
            return 0;
        };
        let Some((refs, _)) = table.roots.get_mut(&base) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        for i in 0..REG_CMD_IFACE_COUNT {
            table.ifaces.remove(&(base + i * size_of::<usize>()));
        }
        table.roots.remove(&base).map(|(_, obj)| obj)
    };
    // Drop Arc strictly outside LIVE_REG_CMD lock so guest Release callbacks cannot deadlock.
    drop(dropped);
    0
}

unsafe fn reg_cmd_qi_impl(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let idx = if target_iid == IID_IUnknown || target_iid == IID_IEXPLORER_COMMAND {
        REG_CMD_IDX_EXPLORER_CMD
    } else if target_iid == IID_IEXPLORER_COMMAND2 {
        REG_CMD_IDX_EXPLORER_CMD2
    } else if target_iid == IID_IREG_DATA_DRIVEN_COMMAND {
        REG_CMD_IDX_REG_DRIVEN
    } else if target_iid == IID_IOBJECT_WITH_SITE {
        REG_CMD_IDX_SITE
    } else if target_iid == IID_IOBJECT_WITH_SELECTION {
        REG_CMD_IDX_SELECTION
    } else if target_iid == IID_IOBJECT_WITH_ASSOC_ELEMENT {
        REG_CMD_IDX_ASSOC
    } else if target_iid == IID_IHANDLER_INFO {
        REG_CMD_IDX_HANDLER_INFO
    } else if target_iid == IID_IHANDLER_INFO2 {
        REG_CMD_IDX_HANDLER_INFO2
    } else if target_iid == IID_ISERVICE_PROVIDER {
        REG_CMD_IDX_SERVICE_PROVIDER
    } else if target_iid == IID_IEXPLORER_COMMAND_WITH_BG_COLOR {
        REG_CMD_IDX_BG_COLOR
    } else {
        return E_NOINTERFACE;
    };

    let mut table = LIVE_REG_CMD.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&base) = table.ifaces.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    let Some((refs, obj)) = table.roots.get_mut(&base) else {
        return E_INVALIDARG;
    };
    let out_ptr = obj.iface_ptr(idx);
    *refs = refs.saturating_add(1);
    drop(table);
    pin_and_write_out_ptr(ppv, out_ptr)
}

unsafe fn reg_cmd_implied_selection(
    obj: &RegDataDrivenCommandObj,
    explicit: *mut c_void,
) -> Result<Option<Arc<GuardedComPtr>>, HRESULT> {
    if !explicit.is_null() {
        let g = GuardedComPtr::retain(explicit, &[0, 1, 2])?;
        return Ok(Some(Arc::new(g)));
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    Ok(st.selection.as_ref().map(Arc::clone))
}

unsafe fn reg_cmd_query_string_value(
    obj: &RegDataDrivenCommandObj,
    assoc_query: u32,
    value_name: Option<&str>,
) -> Result<Vec<u16>, HRESULT> {
    let (ae, vk) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let ae = st.assoc_elem.as_ref().map(Arc::clone);
        let vk = match st.verb_key.as_ref() {
            Some(k) => k.duplicate(KEY_READ).ok(),
            None => None,
        };
        (ae, vk)
    };
    if let Some(ae_ptr) = ae {
        if let Ok(s) = assoc_query_string(ae_ptr.as_ptr(), assoc_query, value_name) {
            return Ok(s);
        }
    }
    if let Some(key) = vk {
        return reg_read_string_w(key.as_raw(), value_name);
    }
    Err(HRESULT_ERROR_FILE_NOT_FOUND)
}

unsafe fn reg_cmd_query_guid_value(
    obj: &RegDataDrivenCommandObj,
    assoc_query: u32,
    value_name: Option<&str>,
) -> Result<Guid, HRESULT> {
    let (ae, vk) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let ae = st.assoc_elem.as_ref().map(Arc::clone);
        let vk = match st.verb_key.as_ref() {
            Some(k) => k.duplicate(KEY_READ).ok(),
            None => None,
        };
        (ae, vk)
    };
    if let Some(ae_ptr) = ae {
        if let Ok(g) = assoc_query_guid(ae_ptr.as_ptr(), assoc_query, value_name) {
            return Ok(g);
        }
    }
    if let Some(key) = vk {
        let s = reg_read_string_w(key.as_raw(), value_name)?;
        return parse_guid_w(&s).ok_or(E_FAIL);
    }
    Err(HRESULT_ERROR_FILE_NOT_FOUND)
}

unsafe fn reg_cmd_has_extended_subcommands(
    obj: &RegDataDrivenCommandObj,
) -> Option<OwnedRegKey> {
    let ext_w = reg_cmd_query_string_value(obj, ASSOCQUERY_DIRECT_VALUE, Some("ExtendedSubCommandsKey"))
        .ok()?;
    if ext_w.is_empty() {
        return None;
    }
    let ext_str = String::from_utf16(&ext_w).ok()?;
    let ext_key = reg_open_root_subkey(HKCR, &ext_str, KEY_READ).ok()?;
    let shell_z = to_wide_z("Shell");
    if ext_key.open_subkey(&shell_z, KEY_READ).is_ok()
        || reg_value_exists(ext_key.as_raw(), "SubCommands")
    {
        Some(ext_key)
    } else {
        None
    }
}

unsafe fn reg_cmd_activate_handler(
    obj: &RegDataDrivenCommandObj,
    clsid: &Guid,
    riid: &Guid,
    required_slots: &[usize],
) -> Result<GuardedComPtr, HRESULT> {
    let _depth = ActivationDepthGuard::enter()?;
    let (site, sel) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.site.as_ref().map(Arc::clone),
            st.selection.as_ref().map(Arc::clone),
        )
    };
    if let Some(ref s) = site {
        if let Ok(host) = iunknown_query_service(
            s.as_ptr(),
            &IID_IHANDLER_ACTIVATION_HOST,
            &IID_IHANDLER_ACTIVATION_HOST,
            &[0, 1, 2, 3],
        ) {
            let sel_ptr = sel.as_ref().map_or(null_mut(), |x| x.as_ptr());
            let hr_host = call_com_hr(
                host.as_ptr(),
                3,
                &[
                    clsid as *const Guid as u64,
                    sel_ptr as u64,
                    obj.iface_ptr(REG_CMD_IDX_HANDLER_INFO2) as u64,
                ],
            );
            if hr_host < 0 {
                return Err(hr_host);
            }
        }
    }
    let mut out: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        clsid.to_bytes().as_ptr(),
        null_mut(),
        CLSCTX_INPROC_AND_LOCAL,
        riid.to_bytes().as_ptr(),
        &mut out,
    );
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(out, required_slots)
}

unsafe fn reg_cmd_set_key_and_name_impl(
    obj: &RegDataDrivenCommandObj,
    hkey: HANDLE,
    psz_name: LPCWSTR,
) -> HRESULT {
    let name_units = match read_wide_z_checked(psz_name, MAX_WIDE_LEN) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    if name_units.is_empty() {
        return E_INVALIDARG;
    }

    let (already_init, existing_ae, existing_site, existing_sel) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.initialized,
            st.assoc_elem.as_ref().map(Arc::clone),
            st.site.as_ref().map(Arc::clone),
            st.selection.as_ref().map(Arc::clone),
        )
    };
    if already_init {
        return E_UNEXPECTED;
    }

    let name_z = {
        let mut z = name_units.clone();
        z.push(0);
        z
    };
    let pipe_z = to_wide_z("|");
    let lookup_units: Vec<u16> = if StrCmpICW(name_z.as_ptr(), pipe_z.as_ptr()) == 0 {
        "Windows.separator".encode_utf16().collect()
    } else {
        name_units.clone()
    };

    let parent_key = if !hkey.is_null() {
        match OwnedRegKey::dup_from(hkey, KEY_READ) {
            Ok(k) => Some(k),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    let mut verb_key: Option<OwnedRegKey> = None;
    if let Some(ref ae) = existing_ae {
        if let Ok(k) = assoc_key_from_element(ae.as_ptr(), KEY_READ) {
            verb_key = Some(k);
        }
    }
    if verb_key.is_none() {
        if let Some(ref pk) = parent_key {
            let mut sub: Vec<u16> = "shell\\".encode_utf16().collect();
            sub.extend_from_slice(&lookup_units);
            sub.push(0);
            match pk.open_subkey(&sub, KEY_READ) {
                Ok(k) => verb_key = Some(k),
                Err(hr) => {
                    if existing_ae.is_none() {
                        return hr;
                    }
                }
            }
        } else if existing_ae.is_none() {
            return HRESULT_ERROR_INVALID_HANDLE;
        }
    }

    // Store resolved keys + name before checking optional ExplorerCommandHandler delegation.
    {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.initialized {
            return E_UNEXPECTED;
        }
        st.parent_key = parent_key;
        st.verb_key = verb_key;
        st.verb_name_w = name_units;
        st.initialized = true;
    }

    // Check optional ExplorerCommandHandler CLSID on verb key / IAssociationElement.
    if let Ok(handler_clsid) = reg_cmd_query_guid_value(
        obj,
        ASSOCQUERY_EXPLORER_COMMAND_HANDLER,
        Some("ExplorerCommandHandler"),
    ) {
        if handler_clsid != Guid::ZERO && handler_clsid != CLSID_REG_DATA_DRIVEN_COMMAND {
            let delegate = match reg_cmd_activate_handler(
                obj,
                &handler_clsid,
                &IID_IEXPLORER_COMMAND,
                &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            ) {
                Ok(d) => Arc::new(d),
                Err(hr) => return hr,
            };

            if let Some(ref s) = existing_site {
                iunknown_set_site(delegate.as_ptr(), s.as_ptr());
            }

            let delegate2 = call_com_qi(delegate.as_ptr(), &IID_IEXPLORER_COMMAND2)
                .ok()
                .and_then(|p| GuardedComPtr::from_raw_checked(p, &[0, 1, 2, 11, 12, 13, 14, 15]).ok())
                .map(Arc::new);

            let vk_dup = {
                let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                st.verb_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok())
            };
            if let Some(vk) = vk_dup {
                let hr_init = initialize_command_with_hkey(delegate.as_ptr(), &name_z, vk.as_raw());
                if hr_init < 0 {
                    return hr_init;
                }
            }

            if let Some(ref sel) = existing_sel {
                if let Ok(ows_raw) = call_com_qi(delegate.as_ptr(), &IID_IOBJECT_WITH_SELECTION) {
                    if let Ok(ows) = GuardedComPtr::from_raw_checked(ows_raw, &[0, 1, 2, 3]) {
                        let _ = call_com_hr(ows.as_ptr(), 3, &[sel.as_ptr() as u64]);
                    }
                }
            }
            if let Some(ref ae) = existing_ae {
                if let Ok(owae_raw) =
                    call_com_qi(delegate.as_ptr(), &IID_IOBJECT_WITH_ASSOC_ELEMENT)
                {
                    if let Ok(owae) = GuardedComPtr::from_raw_checked(owae_raw, &[0, 1, 2, 3]) {
                        let _ = call_com_hr(owae.as_ptr(), 3, &[ae.as_ptr() as u64]);
                    }
                }
            }
            if !hkey.is_null() {
                if let Ok(rdc_raw) = call_com_qi(delegate.as_ptr(), &IID_IREG_DATA_DRIVEN_COMMAND) {
                    if let Ok(rdc) = GuardedComPtr::from_raw_checked(rdc_raw, &[0, 1, 2, 3]) {
                        let _ = call_com_hr(
                            rdc.as_ptr(),
                            3,
                            &[hkey as u64, name_z.as_ptr() as u64],
                        );
                    }
                }
            }

            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            st.delegate = Some(delegate);
            st.delegate2 = delegate2;
        }
    }

    S_OK
}

// --- RegDataDrivenCommand vtable entry points ---

unsafe extern "win64" fn reg_cmd_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    reg_cmd_qi_impl(this, riid, ppv)
}

unsafe extern "win64" fn reg_cmd_addref(this: *mut c_void) -> u32 {
    reg_cmd_add_ref(this)
}

unsafe extern "win64" fn reg_cmd_rel(this: *mut c_void) -> u32 {
    reg_cmd_release(this)
}

unsafe extern "win64" fn reg_cmd_get_title(
    this: *mut c_void,
    psia: *mut c_void,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_name) {
        return hr;
    }
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        return E_POINTER;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let delegate = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate.as_ref().map(Arc::clone)
    };
    if let Some(d) = delegate {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut out_w: LPWSTR = null_mut();
        let hr = call_com_hr(
            d.as_ptr(),
            3,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                (&raw mut out_w) as u64,
            ],
        );
        if hr != E_NOTIMPL {
            if hr >= 0 {
                if !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true) {
                    if !out_w.is_null() {
                        CoTaskMemFree(out_w.cast());
                    }
                    return E_POINTER;
                }
                ppsz_name.write_unaligned(out_w);
            }
            return hr;
        }
    }

    // Retail order (`0x18034B691`): MUIVerb_39696859 -> MUIVerb -> "" -> verb name.
    for val_name in [Some("MUIVerb_39696859"), Some("MUIVerb"), None] {
        if let Ok(s) = reg_cmd_query_string_value(&obj, ASSOCQUERY_INDIRECT_STRING, val_name) {
            if !s.is_empty() {
                return write_cotask_wide_out(ppsz_name, &s);
            }
        }
    }
    let fallback = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.verb_name_w.clone()
    };
    if fallback.is_empty() {
        return E_FAIL;
    }
    write_cotask_wide_out(ppsz_name, &fallback)
}

unsafe extern "win64" fn reg_cmd_get_icon(
    this: *mut c_void,
    psia: *mut c_void,
    ppsz_icon: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_icon) {
        return hr;
    }
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        return E_POINTER;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let delegate = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate.as_ref().map(Arc::clone)
    };
    if let Some(d) = delegate {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut out_w: LPWSTR = null_mut();
        let hr = call_com_hr(
            d.as_ptr(),
            4,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                (&raw mut out_w) as u64,
            ],
        );
        if hr != E_NOTIMPL {
            if hr >= 0 {
                if !is_accessible(ppsz_icon as usize, size_of::<LPWSTR>(), true) {
                    if !out_w.is_null() {
                        CoTaskMemFree(out_w.cast());
                    }
                    return E_POINTER;
                }
                ppsz_icon.write_unaligned(out_w);
            }
            return hr;
        }
    }
    match reg_cmd_query_string_value(&obj, ASSOCQUERY_DIRECT_VALUE, Some("Icon")) {
        Ok(s) => write_cotask_wide_out(ppsz_icon, &s),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn reg_cmd_get_tooltip(
    this: *mut c_void,
    psia: *mut c_void,
    ppsz_infotip: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_infotip) {
        return hr;
    }
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        return E_POINTER;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let delegate = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate.as_ref().map(Arc::clone)
    };
    if let Some(d) = delegate {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut out_w: LPWSTR = null_mut();
        let hr = call_com_hr(
            d.as_ptr(),
            5,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                (&raw mut out_w) as u64,
            ],
        );
        if hr != E_NOTIMPL {
            if hr >= 0 {
                if !is_accessible(ppsz_infotip as usize, size_of::<LPWSTR>(), true) {
                    if !out_w.is_null() {
                        CoTaskMemFree(out_w.cast());
                    }
                    return E_POINTER;
                }
                ppsz_infotip.write_unaligned(out_w);
            }
            return hr;
        }
    }
    match reg_cmd_query_string_value(&obj, ASSOCQUERY_INDIRECT_STRING, Some("Description")) {
        Ok(s) => write_cotask_wide_out(ppsz_infotip, &s),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn reg_cmd_get_canonical_name(
    this: *mut c_void,
    pguid: *mut Guid,
) -> HRESULT {
    if let Err(hr) = write_guid_checked(pguid, Guid::ZERO) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let delegate = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate.as_ref().map(Arc::clone)
    };
    if let Some(d) = delegate {
        let mut g = Guid::ZERO;
        let hr = call_com_hr(d.as_ptr(), 6, &[(&raw mut g) as u64]);
        if hr != E_NOTIMPL {
            if hr >= 0 {
                return hr_status(write_guid_checked(pguid, g));
            }
            return hr;
        }
    }
    match reg_cmd_query_guid_value(&obj, ASSOCQUERY_DIRECT_VALUE, Some("CanonicalName")) {
        Ok(g) => hr_status(write_guid_checked(pguid, g)),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn reg_cmd_get_state(
    this: *mut c_void,
    psia: *mut c_void,
    f_ok_to_be_slow: BOOL,
    p_cmd_state: *mut u32,
) -> HRESULT {
    if let Err(hr) = write_u32_checked(p_cmd_state, ECS_ENABLED) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let sel = match reg_cmd_implied_selection(&obj, psia) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let sel_ptr = sel.as_ref().map_or(null_mut(), |s| s.as_ptr());

    let (delegate, vk_dup, verb_name_z, site) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut z = st.verb_name_w.clone();
        z.push(0);
        (
            st.delegate.as_ref().map(Arc::clone),
            st.verb_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok()),
            z,
            st.site.as_ref().map(Arc::clone),
        )
    };

    if let Some(d) = delegate {
        if let Some(ref vk) = vk_dup {
            if !verb_supports_selection_mode(vk.as_raw(), sel_ptr) {
                return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
            }
        }
        let mut state_val: u32 = ECS_ENABLED;
        let hr = call_com_hr(
            d.as_ptr(),
            7,
            &[
                sel_ptr as u64,
                f_ok_to_be_slow as u64,
                (&raw mut state_val) as u64,
            ],
        );
        if hr >= 0 {
            return hr_status(write_u32_checked(p_cmd_state, state_val));
        }
        return hr;
    }

    if let Some(ref vk) = vk_dup {
        // 1. Check LegacyDisable / ProgrammaticAccessOnly.
        if reg_value_exists(vk.as_raw(), "LegacyDisable")
            || reg_value_exists(vk.as_raw(), "ProgrammaticAccessOnly")
        {
            return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
        }

        // 2. Check MultiSelectModel against selection count.
        if !verb_supports_selection_mode(vk.as_raw(), sel_ptr) {
            return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
        }

        // 3. CheckAttributes (`0x1801A5924`): ImpliedSelectionModel + AttributeMask + AttributeValue.
        if reg_value_exists(vk.as_raw(), "ImpliedSelectionModel") {
            if let (Ok(mask), Ok(expected)) = (
                reg_read_dword(vk.as_raw(), "AttributeMask"),
                reg_read_dword(vk.as_raw(), "AttributeValue"),
            ) {
                if sel_ptr.is_null() {
                    return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
                }
                let mut item_raw: *mut c_void = null_mut();
                let hr_item = call_com_hr(sel_ptr, 8, &[0u64, (&raw mut item_raw) as u64]);
                if hr_item < 0 || item_raw.is_null() {
                    return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
                }
                let Ok(item) = GuardedComPtr::from_raw_checked(item_raw, &[0, 1, 2, 6]) else {
                    return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
                };
                let mut actual: u32 = 0;
                let hr_attr = call_com_hr(
                    item.as_ptr(),
                    6, // IShellItem::GetAttributes(SFGAOF sfgaoMask, SFGAOF *psfgaoAttribs)
                    &[mask as u64, (&raw mut actual) as u64],
                );
                if hr_attr < 0 || actual != expected {
                    return hr_status(write_u32_checked(p_cmd_state, ECS_HIDDEN));
                }
            }
        }
    }

    // 4. CheckCommandStateHandler (`0x1801A60E8`).
    if let Ok(state_clsid) = reg_cmd_query_guid_value(
        &obj,
        ASSOCQUERY_COMMAND_STATE_HANDLER,
        Some("CommandStateHandler"),
    ) {
        if state_clsid != Guid::ZERO {
            if let Err(hr) = write_u32_checked(p_cmd_state, ECS_DISABLED) {
                return hr;
            }
            let is_sync = vk_dup
                .as_ref()
                .is_some_and(|vk| reg_value_exists(vk.as_raw(), "CommandStateSync"));
            if !is_sync && f_ok_to_be_slow == FALSE {
                return E_PENDING;
            }
            let handler = match reg_cmd_activate_handler(
                &obj,
                &state_clsid,
                &IID_IEXPLORER_COMMAND_STATE,
                &[0, 1, 2, 3],
            ) {
                Ok(h) => h,
                Err(hr) => return hr,
            };
            if let Some(ref s) = site {
                iunknown_set_site(handler.as_ptr(), s.as_ptr());
            }
            if let Some(ref vk) = vk_dup {
                let hr_init =
                    initialize_command_with_hkey(handler.as_ptr(), &verb_name_z, vk.as_raw());
                if hr_init < 0 {
                    return hr_init;
                }
            }
            let mut state_val: u32 = ECS_DISABLED;
            let hr_st = call_com_hr(
                handler.as_ptr(),
                3, // IExplorerCommandState::GetState(IShellItemArray *, BOOL, EXPCMDSTATE *)
                &[
                    sel_ptr as u64,
                    f_ok_to_be_slow as u64,
                    (&raw mut state_val) as u64,
                ],
            );
            if hr_st >= 0 {
                return hr_status(write_u32_checked(p_cmd_state, state_val));
            }
            return hr_st;
        }
    }

    S_OK
}

unsafe extern "win64" fn reg_cmd_invoke(
    this: *mut c_void,
    psia: *mut c_void,
    pbc: *mut c_void,
) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let sel = match reg_cmd_implied_selection(&obj, psia) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if !pbc.is_null() {
        if interface::method(pbc, 0).is_err() {
            return E_POINTER;
        }
    }
    let (delegate, vk_dup, verb_name_z, site) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut z = st.verb_name_w.clone();
        z.push(0);
        (
            st.delegate.as_ref().map(Arc::clone),
            st.verb_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok()),
            z,
            st.site.as_ref().map(Arc::clone),
        )
    };
    if let Some(d) = delegate {
        return call_com_hr(
            d.as_ptr(),
            8,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                pbc as u64,
            ],
        );
    }
    let Some(vk) = vk_dup else {
        return E_FAIL;
    };
    invoke_delegate_execute(
        vk.as_raw(),
        &verb_name_z,
        site,
        sel,
        obj.iface_ptr(REG_CMD_IDX_HANDLER_INFO2),
        None,
    )
}

unsafe extern "win64" fn reg_cmd_get_flags(this: *mut c_void, p_flags: *mut u32) -> HRESULT {
    if let Err(hr) = write_u32_checked(p_flags, ECF_DEFAULT) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let (delegate, verb_name_w, vk_dup) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.delegate.as_ref().map(Arc::clone),
            st.verb_name_w.clone(),
            st.verb_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok()),
        )
    };
    if let Some(d) = delegate {
        let mut flags: u32 = ECF_DEFAULT;
        let hr = call_com_hr(d.as_ptr(), 9, &[(&raw mut flags) as u64]);
        if hr >= 0 {
            return hr_status(write_u32_checked(p_flags, flags));
        }
        return hr;
    }

    let mut name_z = verb_name_w;
    name_z.push(0);
    let pipe_z = to_wide_z("|");
    if StrCmpICW(name_z.as_ptr(), pipe_z.as_ptr()) == 0 {
        return hr_status(write_u32_checked(p_flags, ECF_ISSEPARATOR));
    }

    let mut flags: u32 = ECF_DEFAULT;
    if let Some(ref vk) = vk_dup {
        if let Ok(cf) = reg_read_dword(vk.as_raw(), "CommandFlags") {
            flags |= cf;
        }
        let shell_z = to_wide_z("Shell");
        if reg_value_exists(vk.as_raw(), "SubCommands")
            || vk.open_subkey(&shell_z, KEY_READ).is_ok()
            || reg_cmd_has_extended_subcommands(&obj).is_some()
        {
            flags |= ECF_HASSUBCOMMANDS;
        }
    } else if reg_cmd_has_extended_subcommands(&obj).is_some() {
        flags |= ECF_HASSUBCOMMANDS;
    }

    if let Ok(lua_w) = reg_cmd_query_string_value(&obj, ASSOCQUERY_DIRECT_VALUE, Some("HasLUAShield"))
    {
        if lua_w.is_empty() {
            flags |= ECF_HASLUASHIELD;
        }
    }

    hr_status(write_u32_checked(p_flags, flags))
}

unsafe extern "win64" fn reg_cmd_enum_subcommands(
    this: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(pp_enum) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let (delegate, vk_dup) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.delegate.as_ref().map(Arc::clone),
            st.verb_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok()),
        )
    };
    if let Some(d) = delegate {
        let mut out_enum: *mut c_void = null_mut();
        let hr = call_com_hr(d.as_ptr(), 10, &[(&raw mut out_enum) as u64]);
        if hr >= 0 {
            return pin_and_write_out_ptr(pp_enum, out_enum);
        }
        return hr;
    }

    let mut sources: Vec<OwnedRegKey> = Vec::new();
    if let Some(vk) = vk_dup {
        let shell_z = to_wide_z("Shell");
        if reg_value_exists(vk.as_raw(), "SubCommands")
            || vk.open_subkey(&shell_z, KEY_READ).is_ok()
        {
            sources.push(vk);
        }
    }
    if let Some(ext_key) = reg_cmd_has_extended_subcommands(&obj) {
        sources.push(ext_key);
    }
    if sources.is_empty() {
        return E_FAIL;
    }
    create_explorer_command_enumerator_from_keys(sources, &IID_IENUM_EXPLORER_COMMAND, pp_enum)
}

// --- IExplorerCommand2 additional slots [11..=15] ---

unsafe extern "win64" fn reg_cmd_get_description(
    this: *mut c_void,
    psia: *mut c_void,
    ppsz_desc: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_desc) {
        return hr;
    }
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        return E_POINTER;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let d2 = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate2.as_ref().map(Arc::clone)
    };
    if let Some(d) = d2 {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut out_w: LPWSTR = null_mut();
        let hr = call_com_hr(
            d.as_ptr(),
            11,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                (&raw mut out_w) as u64,
            ],
        );
        if hr != E_NOTIMPL {
            if hr >= 0 {
                if !is_accessible(ppsz_desc as usize, size_of::<LPWSTR>(), true) {
                    if !out_w.is_null() {
                        CoTaskMemFree(out_w.cast());
                    }
                    return E_POINTER;
                }
                ppsz_desc.write_unaligned(out_w);
            }
            return hr;
        }
    }
    match reg_cmd_query_string_value(&obj, ASSOCQUERY_INDIRECT_STRING, Some("MUIVerbInfo")) {
        Ok(s) => write_cotask_wide_out(ppsz_desc, &s),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn reg_cmd_get_tooltip_title(
    this: *mut c_void,
    psia: *mut c_void,
    ppsz_title: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_title) {
        return hr;
    }
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        return E_POINTER;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let d2 = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate2.as_ref().map(Arc::clone)
    };
    if let Some(d) = d2 {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut out_w: LPWSTR = null_mut();
        let hr = call_com_hr(
            d.as_ptr(),
            12,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                (&raw mut out_w) as u64,
            ],
        );
        if hr != E_NOTIMPL {
            if hr >= 0 {
                if !is_accessible(ppsz_title as usize, size_of::<LPWSTR>(), true) {
                    if !out_w.is_null() {
                        CoTaskMemFree(out_w.cast());
                    }
                    return E_POINTER;
                }
                ppsz_title.write_unaligned(out_w);
            }
            return hr;
        }
    }
    match reg_cmd_query_string_value(&obj, ASSOCQUERY_INDIRECT_STRING, Some("DescriptionTitle")) {
        Ok(s) => write_cotask_wide_out(ppsz_title, &s),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn reg_cmd_get_icon_as_bitmap(
    this: *mut c_void,
    psia: *mut c_void,
    size_packed: u64,
    phbmp: *mut HANDLE,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(phbmp) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let d2 = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate2.as_ref().map(Arc::clone)
    };
    if let Some(d) = d2 {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut bmp: HANDLE = null_mut();
        let hr = call_com_hr(
            d.as_ptr(),
            13,
            &[
                sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                size_packed,
                (&raw mut bmp) as u64,
            ],
        );
        if hr >= 0 {
            if !is_accessible(phbmp as usize, size_of::<HANDLE>(), true) {
                return E_POINTER;
            }
            phbmp.write_unaligned(bmp);
        }
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn reg_cmd_preview(this: *mut c_void, psia: *mut c_void) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let d2 = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate2.as_ref().map(Arc::clone)
    };
    if let Some(d) = d2 {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        return call_com_hr(
            d.as_ptr(),
            14,
            &[sel.as_ref().map_or(0, |s| s.as_ptr() as u64)],
        );
    }
    E_NOTIMPL
}

unsafe extern "win64" fn reg_cmd_cancel_preview(this: *mut c_void, psia: *mut c_void) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let d2 = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate2.as_ref().map(Arc::clone)
    };
    if let Some(d) = d2 {
        let sel = match reg_cmd_implied_selection(&obj, psia) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        return call_com_hr(
            d.as_ptr(),
            15,
            &[sel.as_ref().map_or(0, |s| s.as_ptr() as u64)],
        );
    }
    E_NOTIMPL
}

// --- IRegDataDrivenCommand slots [3..=7] ---

unsafe extern "win64" fn reg_cmd_set_key_and_name(
    this: *mut c_void,
    hkey: HANDLE,
    psz_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    reg_cmd_set_key_and_name_impl(&obj, hkey, psz_name)
}

unsafe extern "win64" fn reg_cmd_get_key_and_name(
    this: *mut c_void,
    phkey: *mut HANDLE,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if !is_accessible(phkey as usize, size_of::<HANDLE>(), true)
        || !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true)
    {
        return E_POINTER;
    }
    if spans_overlap(
        phkey as usize,
        size_of::<HANDLE>(),
        ppsz_name as usize,
        size_of::<LPWSTR>(),
    ) {
        return E_INVALIDARG;
    }
    phkey.write_unaligned(null_mut());
    ppsz_name.write_unaligned(null_mut());
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let (dup_key, verb_name_w, ae) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let pk = st.parent_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok());
        (pk, st.verb_name_w.clone(), st.assoc_elem.as_ref().map(Arc::clone))
    };
    let resolved_key = match dup_key {
        Some(k) => k,
        None => match ae {
            Some(ref a) => match assoc_key_from_element(a.as_ptr(), KEY_READ) {
                Ok(k) => k,
                Err(hr) => return hr,
            },
            None => return E_FAIL,
        },
    };
    let name_mem = match alloc_cotask_wide_z(&verb_name_w) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    if !is_accessible(phkey as usize, size_of::<HANDLE>(), true)
        || !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true)
    {
        CoTaskMemFree(name_mem.cast());
        return E_POINTER;
    }
    phkey.write_unaligned(resolved_key.into_raw());
    ppsz_name.write_unaligned(name_mem);
    S_OK
}

unsafe extern "win64" fn reg_cmd_get_position(
    this: *mut c_void,
    p_pos: *mut u32,
    pguid: *mut Guid,
) -> HRESULT {
    if !is_accessible(p_pos as usize, size_of::<u32>(), true)
        || !is_accessible(pguid as usize, size_of::<Guid>(), true)
    {
        return E_POINTER;
    }
    if spans_overlap(
        p_pos as usize,
        size_of::<u32>(),
        pguid as usize,
        size_of::<Guid>(),
    ) {
        return E_INVALIDARG;
    }
    p_pos.write_unaligned(CMDPOS_DEFAULT);
    pguid.write_unaligned(Guid::ZERO);
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let pos_w = match reg_cmd_query_string_value(&obj, ASSOCQUERY_DIRECT_VALUE, Some("Position")) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut pos_z = pos_w;
    pos_z.push(0);
    let last_z = to_wide_z("Last");
    let before_z = to_wide_z("Before");
    let after_z = to_wide_z("After");
    let pos = if StrCmpICW(pos_z.as_ptr(), last_z.as_ptr()) == 0 {
        CMDPOS_LAST
    } else if StrCmpICW(pos_z.as_ptr(), before_z.as_ptr()) == 0 {
        CMDPOS_BEFORE
    } else if StrCmpICW(pos_z.as_ptr(), after_z.as_ptr()) == 0 {
        CMDPOS_AFTER
    } else {
        CMDPOS_DEFAULT
    };
    if let Err(hr) = write_u32_checked(p_pos, pos) {
        return hr;
    }
    if pos == CMDPOS_BEFORE || pos == CMDPOS_AFTER {
        match reg_cmd_query_guid_value(&obj, ASSOCQUERY_DIRECT_VALUE, Some("PositionCompare")) {
            Ok(g) => return hr_status(write_guid_checked(pguid, g)),
            Err(hr) => return hr,
        }
    }
    S_OK
}

unsafe extern "win64" fn reg_cmd_invoke_from_context_menu(
    this: *mut c_void,
    pici: *const c_void,
    psia: *mut c_void,
) -> HRESULT {
    if !pici.is_null() && !is_accessible(pici as usize, size_of::<u32>(), false) {
        return E_POINTER;
    }
    reg_cmd_invoke(this, psia, null_mut())
}

unsafe extern "win64" fn reg_cmd_set_internal_extension_classes(
    this: *mut c_void,
    rgclsid: *const Guid,
    cclsid: u32,
) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let count = cclsid as usize;
    if count > MAX_EXTENSION_CLASSES {
        return E_INVALIDARG;
    }
    let mut list = Vec::with_capacity(count);
    if count > 0 {
        let Some(bytes) = count.checked_mul(size_of::<Guid>()) else {
            return E_INVALIDARG;
        };
        if !is_accessible(rgclsid as usize, bytes, false) {
            return E_POINTER;
        }
        for i in 0..count {
            list.push(rgclsid.add(i).read_unaligned());
        }
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.internal_extension_classes = list;
    S_OK
}

// --- IObjectWithSite slots [3..=4] ---

unsafe extern "win64" fn reg_cmd_set_site(this: *mut c_void, punk_site: *mut c_void) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let new_site = if punk_site.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_site, &[0, 1, 2]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let site_for_del = new_site.as_ref().map(Arc::clone);
    let (old_site, delegate) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut st.site, new_site);
        (old, st.delegate.as_ref().map(Arc::clone))
    };
    drop(old_site);
    if let Some(d) = delegate {
        iunknown_set_site(
            d.as_ptr(),
            site_for_del.as_ref().map_or(null_mut(), |s| s.as_ptr()),
        );
    }
    S_OK
}

unsafe extern "win64" fn reg_cmd_get_site(
    this: *mut c_void,
    riid: *const Guid,
    ppv_site: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv_site) {
        return hr;
    }
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let site = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.site.as_ref().map(Arc::clone)
    };
    let Some(s) = site else {
        return E_FAIL;
    };
    match call_com_qi(s.as_ptr(), &target_iid) {
        Ok(ptr) => pin_and_write_out_ptr(ppv_site, ptr),
        Err(hr) => hr,
    }
}

// --- IObjectWithSelection slots [3..=4] ---

unsafe extern "win64" fn reg_cmd_set_selection(this: *mut c_void, psia: *mut c_void) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let new_sel = if psia.is_null() {
        None
    } else {
        match GuardedComPtr::retain(psia, &[0, 1, 2]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let sel_for_del = new_sel.as_ref().map(Arc::clone);
    let (old_sel, delegate) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut st.selection, new_sel);
        (old, st.delegate.as_ref().map(Arc::clone))
    };
    drop(old_sel);
    if let Some(d) = delegate {
        if let Ok(ows_raw) = call_com_qi(d.as_ptr(), &IID_IOBJECT_WITH_SELECTION) {
            if let Ok(ows) = GuardedComPtr::from_raw_checked(ows_raw, &[0, 1, 2, 3]) {
                let _ = call_com_hr(
                    ows.as_ptr(),
                    3,
                    &[sel_for_del.as_ref().map_or(0, |s| s.as_ptr() as u64)],
                );
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn reg_cmd_get_selection(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let sel = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.selection.as_ref().map(Arc::clone)
    };
    let Some(s) = sel else {
        return E_FAIL;
    };
    match call_com_qi(s.as_ptr(), &target_iid) {
        Ok(ptr) => pin_and_write_out_ptr(ppv, ptr),
        Err(hr) => hr,
    }
}

// --- IObjectWithAssociationElement slots [3..=4] ---

unsafe extern "win64" fn reg_cmd_set_assoc_element(this: *mut c_void, pae: *mut c_void) -> HRESULT {
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let new_ae = if pae.is_null() {
        None
    } else {
        match GuardedComPtr::retain(pae, &[0, 1, 2, 3]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let old_ae = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.assoc_elem, new_ae)
    };
    drop(old_ae);
    S_OK
}

unsafe extern "win64" fn reg_cmd_get_assoc_element(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let ae = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.assoc_elem.as_ref().map(Arc::clone)
    };
    let Some(a) = ae else {
        return E_NOINTERFACE;
    };
    match call_com_qi(a.as_ptr(), &target_iid) {
        Ok(ptr) => pin_and_write_out_ptr(ppv, ptr),
        Err(hr) => hr,
    }
}

// --- IHandlerInfo / IHandlerInfo2 slots [3..=6] ---

unsafe fn reg_cmd_handler_info_query(
    this: *mut c_void,
    assoc_query: u32,
    fallback_reg_value: &str,
    out: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(out) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let (ae, vk) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.assoc_elem.as_ref().map(Arc::clone),
            st.verb_key.as_ref().and_then(|k| k.duplicate(KEY_READ).ok()),
        )
    };
    if let Some(a) = ae {
        if let Ok(s) = assoc_query_string(a.as_ptr(), assoc_query, None) {
            return write_cotask_wide_out(out, &s);
        }
    }
    if let Some(k) = vk {
        if let Ok(s) = reg_read_string_w(k.as_raw(), Some(fallback_reg_value)) {
            return write_cotask_wide_out(out, &s);
        }
    }
    HRESULT_ERROR_FILE_NOT_FOUND
}

unsafe extern "win64" fn reg_cmd_get_app_display_name(
    this: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    reg_cmd_handler_info_query(this, ASSOCQUERY_APP_DISPLAY_NAME, "ApplicationDisplayName", out)
}

unsafe extern "win64" fn reg_cmd_get_app_publisher(
    this: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    reg_cmd_handler_info_query(this, ASSOCQUERY_APP_PUBLISHER, "ApplicationPublisher", out)
}

unsafe extern "win64" fn reg_cmd_get_app_icon_ref(
    this: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    reg_cmd_handler_info_query(this, ASSOCQUERY_APP_ICON_REF, "ApplicationIconReference", out)
}

unsafe extern "win64" fn reg_cmd_get_app_id(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    reg_cmd_handler_info_query(this, ASSOCQUERY_APP_ID, "AppUserModelID", out)
}

// --- IServiceProvider slot [3] ---

unsafe extern "win64" fn reg_cmd_query_service(
    this: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(sid) = read_guid_checked(guid_service) else {
        return E_POINTER;
    };
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    // Retail `0x18051AC20`: SID_IHandlerInfo answers from self; others forward to site.
    if sid == IID_IHANDLER_INFO {
        return reg_cmd_qi_impl(this, &target_iid, ppv);
    }
    let site = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.site.as_ref().map(Arc::clone)
    };
    let Some(s) = site else {
        return E_NOINTERFACE;
    };
    match iunknown_query_service(s.as_ptr(), &sid, &target_iid, &[0, 1, 2]) {
        Ok(res) => pin_and_write_out_ptr(ppv, res.into_raw()),
        Err(hr) => hr,
    }
}

// --- IExplorerCommandWithBackgroundColor slot [3] ---

unsafe extern "win64" fn reg_cmd_get_bg_color(
    this: *mut c_void,
    psia: *mut c_void,
    p_color: *mut u32,
) -> HRESULT {
    if let Err(hr) = write_u32_checked(p_color, 0) {
        return hr;
    }
    let Some(obj) = pin_reg_cmd(this) else {
        return E_INVALIDARG;
    };
    let delegate = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.delegate.as_ref().map(Arc::clone)
    };
    if let Some(d) = delegate {
        if let Ok(bg_raw) = call_com_qi(d.as_ptr(), &IID_IEXPLORER_COMMAND_WITH_BG_COLOR) {
            if let Ok(bg) = GuardedComPtr::from_raw_checked(bg_raw, &[0, 1, 2, 3]) {
                let sel = match reg_cmd_implied_selection(&obj, psia) {
                    Ok(s) => s,
                    Err(hr) => return hr,
                };
                let mut color: u32 = 0;
                let hr = call_com_hr(
                    bg.as_ptr(),
                    3,
                    &[
                        sel.as_ref().map_or(0, |s| s.as_ptr() as u64),
                        (&raw mut color) as u64,
                    ],
                );
                if hr >= 0 {
                    return hr_status(write_u32_checked(p_color, color));
                }
                return hr;
            }
        }
    }
    E_NOTIMPL
}

fn reg_cmd_vtables() -> [usize; REG_CMD_IFACE_COUNT] {
    static V_CMD: OnceLock<[usize; 11]> = OnceLock::new();
    static V_CMD2: OnceLock<[usize; 16]> = OnceLock::new();
    static V_REG: OnceLock<[usize; 8]> = OnceLock::new();
    static V_SITE: OnceLock<[usize; 5]> = OnceLock::new();
    static V_SEL: OnceLock<[usize; 5]> = OnceLock::new();
    static V_ASSOC: OnceLock<[usize; 5]> = OnceLock::new();
    static V_HI: OnceLock<[usize; 6]> = OnceLock::new();
    static V_HI2: OnceLock<[usize; 7]> = OnceLock::new();
    static V_SP: OnceLock<[usize; 4]> = OnceLock::new();
    static V_BG: OnceLock<[usize; 4]> = OnceLock::new();

    let v0 = register_vtable_once(&V_CMD, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_get_title as *const () as usize,
            reg_cmd_get_icon as *const () as usize,
            reg_cmd_get_tooltip as *const () as usize,
            reg_cmd_get_canonical_name as *const () as usize,
            reg_cmd_get_state as *const () as usize,
            reg_cmd_invoke as *const () as usize,
            reg_cmd_get_flags as *const () as usize,
            reg_cmd_enum_subcommands as *const () as usize,
        ]
    }) as usize;
    let v1 = register_vtable_once(&V_CMD2, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_get_title as *const () as usize,
            reg_cmd_get_icon as *const () as usize,
            reg_cmd_get_tooltip as *const () as usize,
            reg_cmd_get_canonical_name as *const () as usize,
            reg_cmd_get_state as *const () as usize,
            reg_cmd_invoke as *const () as usize,
            reg_cmd_get_flags as *const () as usize,
            reg_cmd_enum_subcommands as *const () as usize,
            reg_cmd_get_description as *const () as usize,
            reg_cmd_get_tooltip_title as *const () as usize,
            reg_cmd_get_icon_as_bitmap as *const () as usize,
            reg_cmd_preview as *const () as usize,
            reg_cmd_cancel_preview as *const () as usize,
        ]
    }) as usize;
    let v2 = register_vtable_once(&V_REG, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_set_key_and_name as *const () as usize,
            reg_cmd_get_key_and_name as *const () as usize,
            reg_cmd_get_position as *const () as usize,
            reg_cmd_invoke_from_context_menu as *const () as usize,
            reg_cmd_set_internal_extension_classes as *const () as usize,
        ]
    }) as usize;
    let v3 = register_vtable_once(&V_SITE, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_set_site as *const () as usize,
            reg_cmd_get_site as *const () as usize,
        ]
    }) as usize;
    let v4 = register_vtable_once(&V_SEL, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_set_selection as *const () as usize,
            reg_cmd_get_selection as *const () as usize,
        ]
    }) as usize;
    let v5 = register_vtable_once(&V_ASSOC, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_set_assoc_element as *const () as usize,
            reg_cmd_get_assoc_element as *const () as usize,
        ]
    }) as usize;
    let v6 = register_vtable_once(&V_HI, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_get_app_display_name as *const () as usize,
            reg_cmd_get_app_publisher as *const () as usize,
            reg_cmd_get_app_icon_ref as *const () as usize,
        ]
    }) as usize;
    let v7 = register_vtable_once(&V_HI2, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_get_app_display_name as *const () as usize,
            reg_cmd_get_app_publisher as *const () as usize,
            reg_cmd_get_app_icon_ref as *const () as usize,
            reg_cmd_get_app_id as *const () as usize,
        ]
    }) as usize;
    let v8 = register_vtable_once(&V_SP, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_query_service as *const () as usize,
        ]
    }) as usize;
    let v9 = register_vtable_once(&V_BG, || {
        [
            reg_cmd_qi as *const () as usize,
            reg_cmd_addref as *const () as usize,
            reg_cmd_rel as *const () as usize,
            reg_cmd_get_bg_color as *const () as usize,
        ]
    }) as usize;
    [v0, v1, v2, v3, v4, v5, v6, v7, v8, v9]
}

fn alloc_reg_data_driven_command(
    site: Option<Arc<GuardedComPtr>>,
    assoc: Option<Arc<GuardedComPtr>>,
) -> (Arc<RegDataDrivenCommandObj>, *mut c_void) {
    let vt = reg_cmd_vtables();
    let vtbls = Box::new([
        UnsafeCell::new(vt[0]),
        UnsafeCell::new(vt[1]),
        UnsafeCell::new(vt[2]),
        UnsafeCell::new(vt[3]),
        UnsafeCell::new(vt[4]),
        UnsafeCell::new(vt[5]),
        UnsafeCell::new(vt[6]),
        UnsafeCell::new(vt[7]),
        UnsafeCell::new(vt[8]),
        UnsafeCell::new(vt[9]),
    ]);
    let mut state = RegDataDrivenState::default();
    state.site = site;
    state.assoc_elem = assoc;
    let obj = Arc::new(RegDataDrivenCommandObj {
        vtbls,
        state: Mutex::new(state),
    });
    let base = obj.base_addr();
    {
        let mut table = LIVE_REG_CMD.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..REG_CMD_IFACE_COUNT {
            table.ifaces.insert(base + i * size_of::<usize>(), base);
        }
        table.roots.insert(base, (1, Arc::clone(&obj)));
    }
    let root_ptr = obj.iface_ptr(REG_CMD_IDX_EXPLORER_CMD);
    (obj, root_ptr)
}

// ---------------------------------------------------------------------------
// 2. CFolderTypeCommand (IExplorerCommand + IObjectWithSite)
// ---------------------------------------------------------------------------

const FTC_IFACE_COUNT: usize = 2;
const FTC_IDX_CMD: usize = 0;
const FTC_IDX_SITE: usize = 1;

struct FolderTypeCommandState {
    hkey: OwnedRegKey,
    canonical_guid: Guid,
    site: Option<Arc<GuardedComPtr>>,
}

struct FolderTypeCommandObj {
    vtbls: Box<[UnsafeCell<usize>; FTC_IFACE_COUNT]>,
    state: Mutex<FolderTypeCommandState>,
}

unsafe impl Send for FolderTypeCommandObj {}
unsafe impl Sync for FolderTypeCommandObj {}

impl FolderTypeCommandObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.vtbls.as_ptr() as usize
    }

    #[inline]
    fn iface_ptr(&self, idx: usize) -> *mut c_void {
        (self.base_addr() + idx * size_of::<usize>()) as *mut c_void
    }
}

impl Drop for FolderTypeCommandObj {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let _s = st.site.take();
    }
}

struct FtcTable {
    roots: HashMap<usize, (u32, Arc<FolderTypeCommandObj>)>,
    ifaces: HashMap<usize, usize>,
}

static LIVE_FTC: LazyLock<Mutex<FtcTable>> = LazyLock::new(|| {
    Mutex::new(FtcTable {
        roots: HashMap::new(),
        ifaces: HashMap::new(),
    })
});

fn pin_ftc(this: *mut c_void) -> Option<Arc<FolderTypeCommandObj>> {
    let table = LIVE_FTC.lock().unwrap_or_else(|e| e.into_inner());
    let base = *table.ifaces.get(&(this as usize))?;
    Some(Arc::clone(&table.roots.get(&base)?.1))
}

unsafe extern "win64" fn ftc_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let idx = if target == IID_IUnknown || target == IID_IEXPLORER_COMMAND {
        FTC_IDX_CMD
    } else if target == IID_IOBJECT_WITH_SITE {
        FTC_IDX_SITE
    } else {
        return E_NOINTERFACE;
    };
    let mut table = LIVE_FTC.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&base) = table.ifaces.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    let Some((refs, obj)) = table.roots.get_mut(&base) else {
        return E_INVALIDARG;
    };
    let out_ptr = obj.iface_ptr(idx);
    *refs = refs.saturating_add(1);
    drop(table);
    pin_and_write_out_ptr(ppv, out_ptr)
}

unsafe extern "win64" fn ftc_addref(this: *mut c_void) -> u32 {
    let mut table = LIVE_FTC.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&base) = table.ifaces.get(&(this as usize)) else {
        return 0;
    };
    let Some((refs, _)) = table.roots.get_mut(&base) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn ftc_release(this: *mut c_void) -> u32 {
    let dropped = {
        let mut table = LIVE_FTC.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&base) = table.ifaces.get(&(this as usize)) else {
            return 0;
        };
        let Some((refs, _)) = table.roots.get_mut(&base) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        for i in 0..FTC_IFACE_COUNT {
            table.ifaces.remove(&(base + i * size_of::<usize>()));
        }
        table.roots.remove(&base).map(|(_, obj)| obj)
    };
    drop(dropped);
    0
}

unsafe fn ftc_read_value(this: *mut c_void, val_name: &str, out: *mut LPWSTR) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(out) {
        return hr;
    }
    let Some(obj) = pin_ftc(this) else {
        return E_INVALIDARG;
    };
    let key = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.hkey.duplicate(KEY_READ) {
            Ok(k) => k,
            Err(hr) => return hr,
        }
    };
    match reg_read_string_w(key.as_raw(), Some(val_name)) {
        Ok(s) => write_cotask_wide_out(out, &s),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ftc_get_title(
    this: *mut c_void,
    psia: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        let _ = prepare_out_ptr(out);
        return E_POINTER;
    }
    ftc_read_value(this, "Title", out)
}

unsafe extern "win64" fn ftc_get_icon(
    this: *mut c_void,
    psia: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        let _ = prepare_out_ptr(out);
        return E_POINTER;
    }
    ftc_read_value(this, "Icon", out)
}

unsafe extern "win64" fn ftc_get_tooltip(
    this: *mut c_void,
    psia: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        let _ = prepare_out_ptr(out);
        return E_POINTER;
    }
    ftc_read_value(this, "InfoTip", out)
}

unsafe extern "win64" fn ftc_get_canonical_name(this: *mut c_void, pguid: *mut Guid) -> HRESULT {
    if let Err(hr) = write_guid_checked(pguid, Guid::ZERO) {
        return hr;
    }
    let Some(obj) = pin_ftc(this) else {
        return E_INVALIDARG;
    };
    let g = obj.state.lock().unwrap_or_else(|e| e.into_inner()).canonical_guid;
    hr_status(write_guid_checked(pguid, g))
}

unsafe extern "win64" fn ftc_get_state(
    this: *mut c_void,
    psia: *mut c_void,
    _f_ok_to_be_slow: BOOL,
    p_cmd_state: *mut u32,
) -> HRESULT {
    if let Err(hr) = write_u32_checked(p_cmd_state, ECS_ENABLED) {
        return hr;
    }
    if !psia.is_null() && interface::method(psia, 0).is_err() {
        return E_POINTER;
    }
    if pin_ftc(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ftc_invoke(
    this: *mut c_void,
    psia: *mut c_void,
    _pbc: *mut c_void,
) -> HRESULT {
    let Some(obj) = pin_ftc(this) else {
        return E_INVALIDARG;
    };
    let sel = if psia.is_null() {
        None
    } else {
        match GuardedComPtr::retain(psia, &[0, 1, 2]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let (key, guid_str_z, site) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let k = match st.hkey.duplicate(KEY_READ) {
            Ok(k) => k,
            Err(hr) => return hr,
        };
        (
            k,
            to_wide_z(&format_guid_braced(&st.canonical_guid)),
            st.site.as_ref().map(Arc::clone),
        )
    };
    invoke_delegate_execute(key.as_raw(), &guid_str_z, site, sel, null_mut(), None)
}

unsafe extern "win64" fn ftc_get_flags(this: *mut c_void, p_flags: *mut u32) -> HRESULT {
    if let Err(hr) = write_u32_checked(p_flags, ECF_DEFAULT) {
        return hr;
    }
    if pin_ftc(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ftc_enum_subcommands(
    this: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(pp_enum) {
        return hr;
    }
    if pin_ftc(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ftc_set_site(this: *mut c_void, punk_site: *mut c_void) -> HRESULT {
    let Some(obj) = pin_ftc(this) else {
        return E_INVALIDARG;
    };
    let new_site = if punk_site.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_site, &[0, 1, 2]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let old_site = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.site, new_site)
    };
    drop(old_site);
    S_OK
}

unsafe extern "win64" fn ftc_get_site(
    this: *mut c_void,
    riid: *const Guid,
    ppv_site: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv_site) {
        return hr;
    }
    let Some(target) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let Some(obj) = pin_ftc(this) else {
        return E_INVALIDARG;
    };
    let site = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.site.as_ref().map(Arc::clone)
    };
    let Some(s) = site else {
        return E_FAIL;
    };
    match call_com_qi(s.as_ptr(), &target) {
        Ok(ptr) => pin_and_write_out_ptr(ppv_site, ptr),
        Err(hr) => hr,
    }
}

fn create_folder_type_command(hkey: OwnedRegKey, canonical_guid: Guid) -> *mut c_void {
    static V_CMD: OnceLock<[usize; 11]> = OnceLock::new();
    static V_SITE: OnceLock<[usize; 5]> = OnceLock::new();
    let v0 = register_vtable_once(&V_CMD, || {
        [
            ftc_qi as *const () as usize,
            ftc_addref as *const () as usize,
            ftc_release as *const () as usize,
            ftc_get_title as *const () as usize,
            ftc_get_icon as *const () as usize,
            ftc_get_tooltip as *const () as usize,
            ftc_get_canonical_name as *const () as usize,
            ftc_get_state as *const () as usize,
            ftc_invoke as *const () as usize,
            ftc_get_flags as *const () as usize,
            ftc_enum_subcommands as *const () as usize,
        ]
    }) as usize;
    let v1 = register_vtable_once(&V_SITE, || {
        [
            ftc_qi as *const () as usize,
            ftc_addref as *const () as usize,
            ftc_release as *const () as usize,
            ftc_set_site as *const () as usize,
            ftc_get_site as *const () as usize,
        ]
    }) as usize;
    let obj = Arc::new(FolderTypeCommandObj {
        vtbls: Box::new([UnsafeCell::new(v0), UnsafeCell::new(v1)]),
        state: Mutex::new(FolderTypeCommandState {
            hkey,
            canonical_guid,
            site: None,
        }),
    });
    let base = obj.base_addr();
    let ptr = obj.iface_ptr(FTC_IDX_CMD);
    let mut table = LIVE_FTC.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..FTC_IFACE_COUNT {
        table.ifaces.insert(base + i * size_of::<usize>(), base);
    }
    table.roots.insert(base, (1, obj));
    ptr
}

// ---------------------------------------------------------------------------
// 3. CExplorerCommandEnumerator (IEnumExplorerCommand + IObjectWithRegistryKey)
// ---------------------------------------------------------------------------

const ENUM_IFACE_COUNT: usize = 2;
const ENUM_IDX_ENUM: usize = 0;
const ENUM_IDX_REGKEY: usize = 1;

enum EnumEntry {
    CanonicalName(Vec<u16>),
    ShellVerb { parent_key: Arc<OwnedRegKey>, verb_name_w: Vec<u16> },
    FolderTypeGuidTask { task_key: Arc<OwnedRegKey>, guid: Guid },
}

struct ExplorerCommandEnumState {
    entries: Vec<EnumEntry>,
    cursor: usize,
}

struct ExplorerCommandEnumObj {
    vtbls: Box<[UnsafeCell<usize>; ENUM_IFACE_COUNT]>,
    state: Mutex<ExplorerCommandEnumState>,
}

unsafe impl Send for ExplorerCommandEnumObj {}
unsafe impl Sync for ExplorerCommandEnumObj {}

impl ExplorerCommandEnumObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.vtbls.as_ptr() as usize
    }

    #[inline]
    fn iface_ptr(&self, idx: usize) -> *mut c_void {
        (self.base_addr() + idx * size_of::<usize>()) as *mut c_void
    }
}

struct EnumTable {
    roots: HashMap<usize, (u32, Arc<ExplorerCommandEnumObj>)>,
    ifaces: HashMap<usize, usize>,
}

static LIVE_ENUM: LazyLock<Mutex<EnumTable>> = LazyLock::new(|| {
    Mutex::new(EnumTable {
        roots: HashMap::new(),
        ifaces: HashMap::new(),
    })
});

fn pin_enum(this: *mut c_void) -> Option<Arc<ExplorerCommandEnumObj>> {
    let table = LIVE_ENUM.lock().unwrap_or_else(|e| e.into_inner());
    let base = *table.ifaces.get(&(this as usize))?;
    Some(Arc::clone(&table.roots.get(&base)?.1))
}

/// Parse semicolon-delimited canonical command names (skipping leading spaces `' '`),
/// matching `CExplorerCommandEnumerator::_Initialize` (`0x1801A1F02`).
fn parse_semicolon_commands(units: &[u16], out: &mut Vec<EnumEntry>) {
    let mut start = 0usize;
    while start <= units.len() && out.len() < MAX_ENUM_ENTRIES {
        let end = units[start..]
            .iter()
            .position(|&c| c == b';' as u16)
            .map_or(units.len(), |off| start + off);
        let mut s = start;
        while s < end && units[s] == b' ' as u16 {
            s += 1;
        }
        if s < end {
            out.push(EnumEntry::CanonicalName(units[s..end].to_vec()));
        }
        if end == units.len() {
            break;
        }
        start = end + 1;
    }
}

/// Populate `entries` from a single registry key using the exact 3 retail modes
/// verified in `CExplorerCommandEnumerator::_Initialize` (`0x1801A1E7C`) & `Next` (`0x18051A360`).
unsafe fn collect_entries_from_key(key: OwnedRegKey, out: &mut Vec<EnumEntry>) {
    // Mode 1a: default value (`""`), else Mode 1b: `"SubCommands"`.
    if let Ok(default_w) = reg_read_string_w(key.as_raw(), None) {
        if !default_w.is_empty() {
            parse_semicolon_commands(&default_w, out);
            return;
        }
    }
    if let Ok(sub_w) = reg_read_string_w(key.as_raw(), Some("SubCommands")) {
        if !sub_w.is_empty() {
            parse_semicolon_commands(&sub_w, out);
            return;
        }
    }

    // Mode 2: `Shell` subkey -> each subkey is a registry-driven verb under `key\Shell\<verb>`.
    let shell_z = to_wide_z("Shell");
    if let Ok(shell_key) = key.open_subkey(&shell_z, KEY_READ) {
        let parent_arc = Arc::new(key);
        for sub_name in reg_enum_subkeys(shell_key.as_raw()) {
            if out.len() >= MAX_ENUM_ENTRIES {
                break;
            }
            if !sub_name.is_empty() {
                out.push(EnumEntry::ShellVerb {
                    parent_key: Arc::clone(&parent_arc),
                    verb_name_w: sub_name,
                });
            }
        }
        return;
    }

    // Mode 3: numbered bucket subkeys "0", "1", ... then "Unordered" containing GUID subkeys.
    for bucket_idx in 0..MAX_ENUM_ENTRIES {
        if out.len() >= MAX_ENUM_ENTRIES {
            break;
        }
        let bucket_z = to_wide_z(&bucket_idx.to_string());
        let Ok(bucket_key) = key.open_subkey(&bucket_z, KEY_READ) else {
            break;
        };
        for task_name in reg_enum_subkeys(bucket_key.as_raw()) {
            if out.len() >= MAX_ENUM_ENTRIES {
                break;
            }
            if let Some(g) = parse_guid_w(&task_name) {
                let mut tn_z = task_name;
                tn_z.push(0);
                if let Ok(tk) = bucket_key.open_subkey(&tn_z, KEY_READ) {
                    out.push(EnumEntry::FolderTypeGuidTask {
                        task_key: Arc::new(tk),
                        guid: g,
                    });
                }
            }
        }
    }
    let unordered_z = to_wide_z("Unordered");
    if let Ok(unordered_key) = key.open_subkey(&unordered_z, KEY_READ) {
        for task_name in reg_enum_subkeys(unordered_key.as_raw()) {
            if out.len() >= MAX_ENUM_ENTRIES {
                break;
            }
            if let Some(g) = parse_guid_w(&task_name) {
                let mut tn_z = task_name;
                tn_z.push(0);
                if let Ok(tk) = unordered_key.open_subkey(&tn_z, KEY_READ) {
                    out.push(EnumEntry::FolderTypeGuidTask {
                        task_key: Arc::new(tk),
                        guid: g,
                    });
                }
            }
        }
    }
}

/// Mirrors `GetCanonicalCommand` (`0x180518D84`) + `CCommandStore::GetCanonicalCommand` (`0x1801A3510`).
unsafe fn materialize_canonical_command(name_w: &[u16]) -> Result<*mut c_void, HRESULT> {
    let mut name_z = Vec::with_capacity(name_w.len() + 1);
    name_z.extend_from_slice(name_w);
    name_z.push(0);

    // First try COM-registered CLSID_CommandStore so guest overrides work cleanly.
    let mut store_raw: *mut c_void = null_mut();
    let hr_store = CoCreateInstance(
        CLSID_COMMAND_STORE.to_bytes().as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        IID_ICOMMAND_STORE.to_bytes().as_ptr(),
        &mut store_raw,
    );
    if hr_store >= 0 && !store_raw.is_null() {
        if let Ok(store) = GuardedComPtr::from_raw_checked(store_raw, &[0, 1, 2, 3]) {
            let mut cmd_raw: *mut c_void = null_mut();
            let hr = call_com_hr(
                store.as_ptr(),
                3, // ICommandStore::GetCanonicalCommand(LPCWSTR, REFIID, void **)
                &[
                    name_z.as_ptr() as u64,
                    &IID_IEXPLORER_COMMAND as *const Guid as u64,
                    (&raw mut cmd_raw) as u64,
                ],
            );
            if hr >= 0 && !cmd_raw.is_null() {
                return Ok(cmd_raw);
            }
            return Err(if hr < 0 { hr } else { E_FAIL });
        }
    } else if hr_store != REGDB_E_CLASSNOTREG {
        return Err(hr_store);
    }

    // Built-in CCommandStore fallback: HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\CommandStore.
    let store_key = reg_open_root_subkey(HKLM, COMMAND_STORE_ROOT, KEY_READ)?;
    let mut cmd_raw: *mut c_void = null_mut();
    let hr = GetRegDataDrivenCommandWithAssociation(
        null_mut(),
        null_mut(),
        store_key.as_raw(),
        name_z.as_ptr(),
        &IID_IEXPLORER_COMMAND,
        &mut cmd_raw,
    );
    if hr < 0 || cmd_raw.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    Ok(cmd_raw)
}

unsafe fn materialize_enum_entry(entry: &EnumEntry) -> Result<*mut c_void, HRESULT> {
    match entry {
        EnumEntry::CanonicalName(name_w) => materialize_canonical_command(name_w),
        EnumEntry::ShellVerb {
            parent_key,
            verb_name_w,
        } => {
            let mut name_z = Vec::with_capacity(verb_name_w.len() + 1);
            name_z.extend_from_slice(verb_name_w);
            name_z.push(0);
            let mut cmd_raw: *mut c_void = null_mut();
            let hr = GetRegDataDrivenCommandWithAssociation(
                null_mut(),
                null_mut(),
                parent_key.as_raw(),
                name_z.as_ptr(),
                &IID_IEXPLORER_COMMAND,
                &mut cmd_raw,
            );
            if hr < 0 || cmd_raw.is_null() {
                Err(if hr < 0 { hr } else { E_FAIL })
            } else {
                Ok(cmd_raw)
            }
        }
        EnumEntry::FolderTypeGuidTask { task_key, guid } => {
            let dup = task_key.duplicate(KEY_READ)?;
            Ok(create_folder_type_command(dup, *guid))
        }
    }
}

unsafe extern "win64" fn enum_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let idx = if target == IID_IUnknown || target == IID_IENUM_EXPLORER_COMMAND {
        ENUM_IDX_ENUM
    } else if target == IID_IOBJECT_WITH_REGISTRY_KEY {
        ENUM_IDX_REGKEY
    } else {
        return E_NOINTERFACE;
    };
    let mut table = LIVE_ENUM.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&base) = table.ifaces.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    let Some((refs, obj)) = table.roots.get_mut(&base) else {
        return E_INVALIDARG;
    };
    let out_ptr = obj.iface_ptr(idx);
    *refs = refs.saturating_add(1);
    drop(table);
    pin_and_write_out_ptr(ppv, out_ptr)
}

unsafe extern "win64" fn enum_addref(this: *mut c_void) -> u32 {
    let mut table = LIVE_ENUM.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&base) = table.ifaces.get(&(this as usize)) else {
        return 0;
    };
    let Some((refs, _)) = table.roots.get_mut(&base) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn enum_release(this: *mut c_void) -> u32 {
    let dropped = {
        let mut table = LIVE_ENUM.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&base) = table.ifaces.get(&(this as usize)) else {
            return 0;
        };
        let Some((refs, _)) = table.roots.get_mut(&base) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        for i in 0..ENUM_IFACE_COUNT {
            table.ifaces.remove(&(base + i * size_of::<usize>()));
        }
        table.roots.remove(&base).map(|(_, obj)| obj)
    };
    drop(dropped);
    0
}

unsafe extern "win64" fn enum_next(
    this: *mut c_void,
    celt: u32,
    p_ui_command: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        if let Err(hr) = write_u32_checked(pcelt_fetched, 0) {
            return hr;
        }
    } else if celt > 1 {
        return E_INVALIDARG;
    }
    let Some(obj) = pin_enum(this) else {
        return E_INVALIDARG;
    };
    if celt == 0 {
        return S_OK;
    }
    let want = celt as usize;
    let Some(out_bytes) = want.checked_mul(size_of::<*mut c_void>()) else {
        return E_INVALIDARG;
    };
    if !is_accessible(p_ui_command as usize, out_bytes, true) {
        return E_POINTER;
    }
    if !pcelt_fetched.is_null()
        && spans_overlap(
            p_ui_command as usize,
            out_bytes,
            pcelt_fetched as usize,
            size_of::<u32>(),
        )
    {
        return E_INVALIDARG;
    }
    for i in 0..want {
        p_ui_command.add(i).write_unaligned(null_mut());
    }

    let mut fetched = 0usize;
    let mut produced: Vec<*mut c_void> = Vec::with_capacity(want.min(64));

    while fetched < want {
        // Pop next entry descriptor under lock, then materialize strictly outside lock.
        let next_desc = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.cursor >= st.entries.len() {
                None
            } else {
                let idx = st.cursor;
                st.cursor += 1;
                match &st.entries[idx] {
                    EnumEntry::CanonicalName(v) => Some(EnumEntry::CanonicalName(v.clone())),
                    EnumEntry::ShellVerb {
                        parent_key,
                        verb_name_w,
                    } => Some(EnumEntry::ShellVerb {
                        parent_key: Arc::clone(parent_key),
                        verb_name_w: verb_name_w.clone(),
                    }),
                    EnumEntry::FolderTypeGuidTask { task_key, guid } => {
                        Some(EnumEntry::FolderTypeGuidTask {
                            task_key: Arc::clone(task_key),
                            guid: *guid,
                        })
                    }
                }
            }
        };
        let Some(desc) = next_desc else {
            break;
        };
        if let Ok(cmd) = materialize_enum_entry(&desc) {
            produced.push(cmd);
            fetched += 1;
        }
    }

    // Re-validate caller buffers after guest callbacks before publishing.
    if !is_accessible(p_ui_command as usize, out_bytes, true)
        || (!pcelt_fetched.is_null()
            && !is_accessible(pcelt_fetched as usize, size_of::<u32>(), true))
    {
        for cmd in produced {
            call_com_release(cmd);
        }
        return E_POINTER;
    }

    for (i, cmd) in produced.into_iter().enumerate() {
        p_ui_command.add(i).write_unaligned(cmd);
    }
    if !pcelt_fetched.is_null() {
        pcelt_fetched.write_unaligned(fetched as u32);
    }
    if fetched == want { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_skip(this: *mut c_void, _celt: u32) -> HRESULT {
    if pin_enum(this).is_none() {
        return E_INVALIDARG;
    }
    // Retail `CExplorerCommandEnumerator::Skip` (`0x180339440`) returns E_NOTIMPL.
    E_NOTIMPL
}

unsafe extern "win64" fn enum_reset(this: *mut c_void) -> HRESULT {
    let Some(obj) = pin_enum(this) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).cursor = 0;
    S_OK
}

unsafe extern "win64" fn enum_clone(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(pp_enum) {
        return hr;
    }
    if pin_enum(this).is_none() {
        return E_INVALIDARG;
    }
    // Retail `CExplorerCommandEnumerator::Clone` (`0x1803ABE90`) zeroes *ppEnum and returns E_NOTIMPL.
    E_NOTIMPL
}

unsafe extern "win64" fn enum_set_key(this: *mut c_void, hkey: HANDLE) -> HRESULT {
    let Some(obj) = pin_enum(this) else {
        return E_INVALIDARG;
    };
    let dup = match OwnedRegKey::dup_from(hkey, KEY_READ) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let mut entries = Vec::new();
    collect_entries_from_key(dup, &mut entries);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.entries = entries;
    st.cursor = 0;
    S_OK
}

unsafe extern "win64" fn enum_get_key(
    this: *mut c_void,
    _sam: u32,
    phkey: *mut HANDLE,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(phkey) {
        return hr;
    }
    if pin_enum(this).is_none() {
        return E_INVALIDARG;
    }
    // Retail `CExplorerCommandEnumerator::GetKey` (`0x180348660`) zeroes *phkey and returns E_NOTIMPL.
    E_NOTIMPL
}

unsafe fn create_explorer_command_enumerator_from_keys(
    keys: Vec<OwnedRegKey>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static V_ENUM: OnceLock<[usize; 7]> = OnceLock::new();
    static V_REGKEY: OnceLock<[usize; 5]> = OnceLock::new();
    let v0 = register_vtable_once(&V_ENUM, || {
        [
            enum_qi as *const () as usize,
            enum_addref as *const () as usize,
            enum_release as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
        ]
    }) as usize;
    let v1 = register_vtable_once(&V_REGKEY, || {
        [
            enum_qi as *const () as usize,
            enum_addref as *const () as usize,
            enum_release as *const () as usize,
            enum_set_key as *const () as usize,
            enum_get_key as *const () as usize,
        ]
    }) as usize;

    let mut entries = Vec::new();
    for k in keys {
        collect_entries_from_key(k, &mut entries);
    }

    let obj = Arc::new(ExplorerCommandEnumObj {
        vtbls: Box::new([UnsafeCell::new(v0), UnsafeCell::new(v1)]),
        state: Mutex::new(ExplorerCommandEnumState { entries, cursor: 0 }),
    });
    let base = obj.base_addr();
    let root_ptr = obj.iface_ptr(ENUM_IDX_ENUM);
    {
        let mut table = LIVE_ENUM.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..ENUM_IFACE_COUNT {
            table.ifaces.insert(base + i * size_of::<usize>(), base);
        }
        table.roots.insert(base, (1, obj));
    }
    let hr = enum_qi(root_ptr, riid, ppv);
    enum_release(root_ptr);
    hr
}

// ---------------------------------------------------------------------------
// 4. CFolderTypeCommandProvider (IExplorerCommandProvider)
// ---------------------------------------------------------------------------

struct FolderTypeProviderObj {
    vtbl: Box<UnsafeCell<usize>>,
    folder_type_id: Guid,
}

unsafe impl Send for FolderTypeProviderObj {}
unsafe impl Sync for FolderTypeProviderObj {}

static LIVE_FT_PROVIDER: LazyLock<Mutex<HashMap<usize, (u32, Arc<FolderTypeProviderObj>)>>> =
    LazyLock::new(Default::default);

fn pin_ft_provider(this: *mut c_void) -> Option<Arc<FolderTypeProviderObj>> {
    let table = LIVE_FT_PROVIDER.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

unsafe extern "win64" fn ft_provider_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if target != IID_IUnknown && target != IID_IEXPLORER_COMMAND_PROVIDER {
        return E_NOINTERFACE;
    }
    let mut table = LIVE_FT_PROVIDER.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return E_INVALIDARG;
    };
    *refs = refs.saturating_add(1);
    drop(table);
    pin_and_write_out_ptr(ppv, this)
}

unsafe extern "win64" fn ft_provider_addref(this: *mut c_void) -> u32 {
    let mut table = LIVE_FT_PROVIDER.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn ft_provider_release(this: *mut c_void) -> u32 {
    let dropped = {
        let mut table = LIVE_FT_PROVIDER.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        table.remove(&(this as usize)).map(|(_, obj)| obj)
    };
    drop(dropped);
    0
}

unsafe extern "win64" fn ft_provider_get_commands(
    this: *mut c_void,
    punk_site: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let Some(obj) = pin_ft_provider(this) else {
        return E_INVALIDARG;
    };
    if !punk_site.is_null() && interface::method(punk_site, 0).is_err() {
        return E_POINTER;
    }

    // Retail `0x180518E9D`: SHGetItemArrayOfSelection -> GetSelectionStateFromItemArray.
    let psia = get_site_selection_array(punk_site);
    let sel_state =
        GetSelectionStateFromItemArray(psia.as_ref().map_or(null_mut(), |a| a.as_ptr()));
    drop(psia);

    let tasks_subkey = if sel_state == 2 {
        "TasksNoItemsSelected"
    } else {
        "TasksItemsSelected"
    };

    // Walk FolderTypes\{GUID}\<Tasks*> and follow "Parent" GUID chain up to MAX_FOLDER_TYPE_HOPS.
    let mut cur_ftid = obj.folder_type_id;
    let mut visited: HashSet<Guid> = HashSet::new();
    let mut opened_key: Option<OwnedRegKey> = None;

    for _ in 0..MAX_FOLDER_TYPE_HOPS {
        if cur_ftid == Guid::ZERO || cur_ftid == FOLDERTYPEID_INVALID || !visited.insert(cur_ftid) {
            break;
        }
        let guid_str = format_guid_braced(&cur_ftid);
        let full_path = format!("{FOLDER_TYPES_ROOT}\\{guid_str}\\{tasks_subkey}");
        if let Ok(k) = reg_open_root_subkey(HKLM, &full_path, KEY_READ) {
            opened_key = Some(k);
            break;
        }
        // Check Parent folder type (`CFolderTypeDescription::_LoadFolderTypeInfo` 0x1802C2A3D).
        let ft_path = format!("{FOLDER_TYPES_ROOT}\\{guid_str}");
        let Ok(ft_key) = reg_open_root_subkey(HKLM, &ft_path, KEY_READ) else {
            break;
        };
        let Ok(parent_w) = reg_read_string_w(ft_key.as_raw(), Some("Parent")) else {
            break;
        };
        let Some(parent_guid) = parse_guid_w(&parent_w) else {
            break;
        };
        cur_ftid = parent_guid;
    }

    let Some(task_key) = opened_key else {
        return HRESULT_ERROR_FILE_NOT_FOUND;
    };

    create_explorer_command_enumerator_from_keys(vec![task_key], &target_iid, ppv)
}

unsafe extern "win64" fn ft_provider_get_command(
    this: *mut c_void,
    _rguid_cmd_id: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if pin_ft_provider(this).is_none() {
        return E_INVALIDARG;
    }
    // Retail `CFolderTypeCommandProvider::GetCommand` (`0x1803BC2E0`): zeroes *ppv, returns E_NOTIMPL.
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Exported `windows.storage.dll` functions
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI GetRegDataDrivenCommandWithAssociation(
///     IUnknown *punkSite, IAssociationElement *pae, HKEY hkey,
///     LPCWSTR pszName, REFIID riid, void **ppv)`
/// (`windows.storage.dll` Win11 `#224`, RVA `0x1A3F50`).
pub unsafe extern "win64" fn GetRegDataDrivenCommandWithAssociation(
    punk_site: *mut c_void,
    pae: *mut c_void,
    hkey: HANDLE,
    psz_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(target_iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let retained_site = if punk_site.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_site, &[0, 1, 2]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let retained_ae = if pae.is_null() {
        None
    } else {
        match GuardedComPtr::retain(pae, &[0, 1, 2, 3]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };

    let (obj, root_ptr) = alloc_reg_data_driven_command(retained_site, retained_ae);
    let hr_init = reg_cmd_set_key_and_name_impl(&obj, hkey, psz_name);
    let hr = if hr_init < 0 {
        hr_init
    } else {
        reg_cmd_qi_impl(root_ptr, &target_iid, ppv)
    };
    drop(obj);
    reg_cmd_release(root_ptr);
    hr
}

/// `HRESULT WINAPI GetRegDataDrivenCommand(
///     IUnknown *punkSite, HKEY hkey, LPCWSTR pszName, REFIID riid, void **ppv)`
/// (`windows.storage.dll` Win11 `#223`, RVA `0x1A3E50`).
pub unsafe extern "win64" fn GetRegDataDrivenCommand(
    punk_site: *mut c_void,
    hkey: HANDLE,
    psz_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    GetRegDataDrivenCommandWithAssociation(punk_site, null_mut(), hkey, psz_name, riid, ppv)
}

/// `HRESULT WINAPI GetCommandProviderForFolderType(
///     REFGUID ftid, IExplorerCommandProvider **ppv)`
/// (`windows.storage.dll` Win11 `#213`, RVA `0x51BC40`).
pub unsafe extern "win64" fn GetCommandProviderForFolderType(
    ftid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(folder_type_id) = read_guid_checked(ftid) else {
        return E_POINTER;
    };
    static V_FT_PROV: OnceLock<[usize; 5]> = OnceLock::new();
    let vtbl = register_vtable_once(&V_FT_PROV, || {
        [
            ft_provider_qi as *const () as usize,
            ft_provider_addref as *const () as usize,
            ft_provider_release as *const () as usize,
            ft_provider_get_commands as *const () as usize,
            ft_provider_get_command as *const () as usize,
        ]
    }) as usize;
    let obj = Arc::new(FolderTypeProviderObj {
        vtbl: Box::new(UnsafeCell::new(vtbl)),
        folder_type_id,
    });
    let raw = obj.vtbl.as_ref().get() as *mut c_void;
    {
        let mut table = LIVE_FT_PROVIDER.lock().unwrap_or_else(|e| e.into_inner());
        table.insert(raw as usize, (1, obj));
    }
    pin_and_write_out_ptr(ppv, raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::{
        CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject, CoUninitialize,
    };
    use crate::types::TRUE;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const GUARD_STRIDE: usize = 0x4000;
    const IID_ICLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");

    unsafe fn reg_write_sz(root: HANDLE, subkey: &str, name: Option<&str>, val: &str) {
        let sub_z = to_wide_z(subkey);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_z.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                null_mut()
            ),
            ERROR_SUCCESS
        );
        let name_z = name.map(to_wide_z);
        let val_z = to_wide_z(val);
        assert_eq!(
            RegSetValueExW(
                hk,
                name_z.as_ref().map_or(null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                val_z.as_ptr().cast(),
                (val_z.len() * 2) as u32
            ),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
    }

    unsafe fn reg_write_dword(root: HANDLE, subkey: &str, name: &str, val: u32) {
        let sub_z = to_wide_z(subkey);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_z.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                null_mut()
            ),
            ERROR_SUCCESS
        );
        let name_z = to_wide_z(name);
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(hk, name_z.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
    }

    unsafe fn take_cotask_string(ptr: LPWSTR) -> String {
        assert!(!ptr.is_null());
        let units = read_wide_z_checked(ptr, MAX_WIDE_LEN).unwrap();
        CoTaskMemFree(ptr.cast());
        String::from_utf16(&units).unwrap()
    }

    // --- Native mock COM delegate (IExplorerCommand + IInitializeCommand + IExecuteCommand) ---

    #[repr(C)]
    struct MockHandler {
        vtbl_cmd: usize,
        vtbl_init: usize,
        vtbl_exec: usize,
        refs: AtomicU32,
        init_calls: AtomicU32,
        invoke_calls: AtomicU32,
        exec_calls: AtomicU32,
        reentered_flags: AtomicU32,
        reenter_target: std::sync::atomic::AtomicUsize,
    }

    unsafe extern "win64" fn mh_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        let g = riid.read_unaligned();
        let h = &*(this.cast::<MockHandler>());
        if g == IID_IUnknown || g == IID_IEXPLORER_COMMAND {
            h.refs.fetch_add(1, Ordering::Relaxed);
            *ppv = &h.vtbl_cmd as *const usize as *mut c_void;
            S_OK
        } else if g == IID_IINITIALIZE_COMMAND {
            h.refs.fetch_add(1, Ordering::Relaxed);
            *ppv = &h.vtbl_init as *const usize as *mut c_void;
            S_OK
        } else if g == IID_IEXECUTE_COMMAND {
            h.refs.fetch_add(1, Ordering::Relaxed);
            *ppv = &h.vtbl_exec as *const usize as *mut c_void;
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mh_addref(this: *mut c_void) -> u32 {
        let h = &*(this.cast::<MockHandler>());
        h.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mh_release(this: *mut c_void) -> u32 {
        let h = &*(this.cast::<MockHandler>());
        h.refs.fetch_sub(1, Ordering::Relaxed) - 1
    }

    unsafe extern "win64" fn mh_init_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        mh_qi((this as usize - size_of::<usize>()) as *mut c_void, riid, ppv)
    }

    unsafe extern "win64" fn mh_init_addref(this: *mut c_void) -> u32 {
        mh_addref((this as usize - size_of::<usize>()) as *mut c_void)
    }

    unsafe extern "win64" fn mh_init_release(this: *mut c_void) -> u32 {
        mh_release((this as usize - size_of::<usize>()) as *mut c_void)
    }

    unsafe extern "win64" fn mh_exec_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        mh_qi((this as usize - 2 * size_of::<usize>()) as *mut c_void, riid, ppv)
    }

    unsafe extern "win64" fn mh_exec_addref(this: *mut c_void) -> u32 {
        mh_addref((this as usize - 2 * size_of::<usize>()) as *mut c_void)
    }

    unsafe extern "win64" fn mh_exec_release(this: *mut c_void) -> u32 {
        mh_release((this as usize - 2 * size_of::<usize>()) as *mut c_void)
    }

    unsafe extern "win64" fn mh_get_title(
        _this: *mut c_void,
        _psia: *mut c_void,
        out: *mut LPWSTR,
    ) -> HRESULT {
        write_cotask_wide_out(out, &"DelegateTitle137".encode_utf16().collect::<Vec<_>>())
    }

    unsafe extern "win64" fn mh_notimpl_str(
        _this: *mut c_void,
        _psia: *mut c_void,
        out: *mut LPWSTR,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn mh_get_canonical(_this: *mut c_void, _g: *mut Guid) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mh_get_state(
        _this: *mut c_void,
        _psia: *mut c_void,
        _slow: BOOL,
        out: *mut u32,
    ) -> HRESULT {
        hr_status(write_u32_checked(out, ECS_ENABLED | 0x4))
    }

    unsafe extern "win64" fn mh_invoke(
        this: *mut c_void,
        _psia: *mut c_void,
        _pbc: *mut c_void,
    ) -> HRESULT {
        let h = &*(this.cast::<MockHandler>());
        h.invoke_calls.fetch_add(1, Ordering::Relaxed);
        let target = h.reenter_target.load(Ordering::Relaxed) as *mut c_void;
        if !target.is_null() {
            let mut flags: u32 = 0;
            if call_com_hr(target, 9, &[(&raw mut flags) as u64]) == S_OK {
                h.reentered_flags.store(flags, Ordering::Relaxed);
            }
        }
        S_OK
    }

    unsafe extern "win64" fn mh_get_flags(_this: *mut c_void, out: *mut u32) -> HRESULT {
        hr_status(write_u32_checked(out, 0x20))
    }

    unsafe extern "win64" fn mh_enum_sub(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn mh_initialize(
        this: *mut c_void,
        _name: LPCWSTR,
        _bag: *mut c_void,
    ) -> HRESULT {
        let h = &*((this as usize - size_of::<usize>()) as *const MockHandler);
        h.init_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn mh_exec_noop(_this: *mut c_void, _a: u64) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn mh_exec_execute(this: *mut c_void) -> HRESULT {
        let h = &*((this as usize - 2 * size_of::<usize>()) as *const MockHandler);
        h.exec_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    #[repr(C)]
    struct MockFactory {
        vtbl: usize,
        refs: AtomicU32,
        target: *mut MockHandler,
    }

    unsafe extern "win64" fn mf_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        let g = riid.read_unaligned();
        if g == IID_IUnknown || g == IID_ICLASS_FACTORY {
            let f = &*(this.cast::<MockFactory>());
            f.refs.fetch_add(1, Ordering::Relaxed);
            *ppv = this;
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mf_addref(this: *mut c_void) -> u32 {
        let f = &*(this.cast::<MockFactory>());
        f.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mf_release(this: *mut c_void) -> u32 {
        let f = &*(this.cast::<MockFactory>());
        f.refs.fetch_sub(1, Ordering::Relaxed) - 1
    }

    unsafe extern "win64" fn mf_create(
        this: *mut c_void,
        _outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let f = &*(this.cast::<MockFactory>());
        mh_qi(f.target.cast(), riid, ppv)
    }

    unsafe extern "win64" fn mf_lock(_this: *mut c_void, _lock: BOOL) -> HRESULT {
        S_OK
    }

    // --- Mock IFolderView + IServiceProvider site for GetCommandProviderForFolderType ---

    #[repr(C)]
    struct MockSiteView {
        vtbl_sp: usize,
        vtbl_fv: usize,
        refs: AtomicU32,
        sel_count: AtomicI32,
    }

    unsafe extern "win64" fn msv_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        let g = riid.read_unaligned();
        let s = &*(this.cast::<MockSiteView>());
        if g == IID_IUnknown || g == IID_ISERVICE_PROVIDER {
            s.refs.fetch_add(1, Ordering::Relaxed);
            *ppv = &s.vtbl_sp as *const usize as *mut c_void;
            S_OK
        } else if g == IID_IFOLDER_VIEW {
            s.refs.fetch_add(1, Ordering::Relaxed);
            *ppv = &s.vtbl_fv as *const usize as *mut c_void;
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn msv_addref(this: *mut c_void) -> u32 {
        let s = &*(this.cast::<MockSiteView>());
        s.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn msv_release(this: *mut c_void) -> u32 {
        let s = &*(this.cast::<MockSiteView>());
        s.refs.fetch_sub(1, Ordering::Relaxed) - 1
    }

    unsafe extern "win64" fn msv_qs(
        this: *mut c_void,
        sid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if sid.is_null() || riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        if sid.read_unaligned() == IID_IFOLDER_VIEW {
            msv_qi(this, riid, ppv)
        } else {
            *ppv = null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn msv_fv_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        msv_qi((this as usize - size_of::<usize>()) as *mut c_void, riid, ppv)
    }

    unsafe extern "win64" fn msv_fv_addref(this: *mut c_void) -> u32 {
        msv_addref((this as usize - size_of::<usize>()) as *mut c_void)
    }

    unsafe extern "win64" fn msv_fv_release(this: *mut c_void) -> u32 {
        msv_release((this as usize - size_of::<usize>()) as *mut c_void)
    }

    unsafe extern "win64" fn msv_fv_notimpl(_this: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn msv_fv_item_count(
        this: *mut c_void,
        _flags: u32,
        pc_items: *mut i32,
    ) -> HRESULT {
        let s = &*((this as usize - size_of::<usize>()) as *const MockSiteView);
        pc_items.write_unaligned(s.sel_count.load(Ordering::Relaxed));
        S_OK
    }

    unsafe extern "win64" fn msv_fv_items(
        this: *mut c_void,
        _flags: u32,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let s = &*((this as usize - size_of::<usize>()) as *const MockSiteView);
        if s.sel_count.load(Ordering::Relaxed) <= 0 {
            *ppv = null_mut();
            return E_FAIL;
        }
        // Return a 1-item mock IShellItemArray.
        static V_SIA: OnceLock<[usize; 9]> = OnceLock::new();
        static SIA_SINGLETON: OnceLock<usize> = OnceLock::new();
        unsafe extern "win64" fn sia_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let g = riid.read_unaligned();
            if g == IID_IUnknown || g == IID_ISHELL_ITEM_ARRAY {
                *ppv = this;
                S_OK
            } else {
                *ppv = null_mut();
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn sia_ref(_this: *mut c_void) -> u32 {
            1
        }
        unsafe extern "win64" fn sia_notimpl(_this: *mut c_void) -> HRESULT {
            E_NOTIMPL
        }
        unsafe extern "win64" fn sia_get_attrs(
            _this: *mut c_void,
            _mode: u32,
            mask: u32,
            out: *mut u32,
        ) -> HRESULT {
            out.write_unaligned(mask & 0x0040_0000); // SFGAO_STREAM (file item -> state 3)
            S_OK
        }
        unsafe extern "win64" fn sia_get_count(_this: *mut c_void, out: *mut u32) -> HRESULT {
            out.write_unaligned(1);
            S_OK
        }
        let vt = register_vtable_once(&V_SIA, || {
            [
                sia_qi as *const () as usize,
                sia_ref as *const () as usize,
                sia_ref as *const () as usize,
                sia_notimpl as *const () as usize,
                sia_notimpl as *const () as usize,
                sia_notimpl as *const () as usize,
                sia_get_attrs as *const () as usize,
                sia_get_count as *const () as usize,
                sia_notimpl as *const () as usize,
            ]
        }) as usize;
        let ptr = *SIA_SINGLETON.get_or_init(|| Box::into_raw(Box::new(vt)) as usize);
        *ppv = ptr as *mut c_void;
        S_OK
    }

    #[test]
    fn reg_data_driven_command_metadata_subcommands_delegate_and_guards() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = CoInitializeEx(null_mut(), 0);
            let root = format!(r"Software\PortFactoryTest\Verbs137_{}", std::process::id());
            let root_z = to_wide_z(&root);
            let _ = RegDeleteTreeW(HKCU, root_z.as_ptr());

            // 1. Guard-page & negative input checks.
            let pages = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let boundary = pages.add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(boundary.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            let open_z = to_wide_z("OpenVerb");
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                GetRegDataDrivenCommand(null_mut(), HKCU, open_z.as_ptr(), &IID_IEXPLORER_COMMAND, null_mut()),
                E_POINTER
            );
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    HKCU,
                    open_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    boundary.sub(4).cast()
                ),
                E_POINTER
            );
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    HKCU,
                    open_z.as_ptr(),
                    boundary.sub(8).cast(),
                    &mut out
                ),
                E_POINTER
            );
            assert!(out.is_null());

            // 2. Populate guest registry verb with metadata, flags, position, and subcommands.
            let canon_guid = guid("a1111111-2222-3333-4444-555555555555");
            let pos_guid = guid("b2222222-3333-4444-5555-666666666666");
            let verb_path = format!(r"{root}\shell\OpenVerb");
            reg_write_sz(HKCU, &verb_path, Some("MUIVerb"), "Open With Verbs137");
            reg_write_sz(HKCU, &verb_path, Some("Icon"), "shell32.dll,-42");
            reg_write_sz(HKCU, &verb_path, Some("Description"), "Tooltip text");
            reg_write_sz(HKCU, &verb_path, Some("MUIVerbInfo"), "Detailed info");
            reg_write_sz(HKCU, &verb_path, Some("DescriptionTitle"), "Tip Header");
            reg_write_sz(HKCU, &verb_path, Some("CanonicalName"), &format_guid_braced(&canon_guid));
            reg_write_sz(HKCU, &verb_path, Some("Position"), "Before");
            reg_write_sz(HKCU, &verb_path, Some("PositionCompare"), &format_guid_braced(&pos_guid));
            reg_write_sz(HKCU, &verb_path, Some("HasLUAShield"), "");
            reg_write_dword(HKCU, &verb_path, "CommandFlags", 0x20);
            reg_write_sz(HKCU, &format!(r"{verb_path}\Shell\SubOne"), Some("MUIVerb"), "Sub One");

            let mut hk_parent: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(HKCU, root_z.as_ptr(), 0, KEY_READ, &mut hk_parent),
                ERROR_SUCCESS
            );

            // Unaligned GUID & out pointer roundtrip.
            let mut unaligned = [0u8; 64];
            std::ptr::copy_nonoverlapping(
                &IID_IEXPLORER_COMMAND as *const Guid as *const u8,
                unaligned.as_mut_ptr().add(1),
                16,
            );
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    hk_parent,
                    open_z.as_ptr(),
                    unaligned.as_ptr().add(1).cast(),
                    unaligned.as_mut_ptr().add(19).cast(),
                ),
                S_OK
            );
            let cmd: *mut c_void = unaligned.as_ptr().add(19).cast::<*mut c_void>().read_unaligned();
            assert!(!cmd.is_null());

            // Close caller parent HKEY immediately: object keeps private duplicate.
            assert_eq!(RegCloseKey(hk_parent), ERROR_SUCCESS);

            // Verify COM identity across IExplorerCommand, IExplorerCommand2, IRegDataDrivenCommand.
            let cmd2 = call_com_qi(cmd, &IID_IEXPLORER_COMMAND2).unwrap();
            let rdc = call_com_qi(cmd, &IID_IREG_DATA_DRIVEN_COMMAND).unwrap();
            let unk1 = call_com_qi(cmd2, &IID_IUnknown).unwrap();
            let unk2 = call_com_qi(rdc, &IID_IUnknown).unwrap();
            assert_eq!(unk1, unk2);
            assert_eq!(unk1, cmd);
            call_com_release(unk1);
            call_com_release(unk2);

            // Verify metadata getters.
            let mut ws: LPWSTR = null_mut();
            assert_eq!(call_com_hr(cmd, 3, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Open With Verbs137");
            assert_eq!(call_com_hr(cmd, 4, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "shell32.dll,-42");
            assert_eq!(call_com_hr(cmd, 5, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Tooltip text");
            assert_eq!(call_com_hr(cmd2, 11, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Detailed info");
            assert_eq!(call_com_hr(cmd2, 12, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Tip Header");

            let mut got_guid = Guid::ZERO;
            assert_eq!(call_com_hr(cmd, 6, &[(&raw mut got_guid) as u64]), S_OK);
            assert_eq!(got_guid, canon_guid);

            let mut flags = 0u32;
            assert_eq!(call_com_hr(cmd, 9, &[(&raw mut flags) as u64]), S_OK);
            assert_eq!(flags, 0x20 | ECF_HASSUBCOMMANDS | ECF_HASLUASHIELD);

            // IRegDataDrivenCommand::GetPosition & GetKeyAndName.
            let mut pos = 0u32;
            let mut pos_cmp = Guid::ZERO;
            assert_eq!(
                call_com_hr(rdc, 5, &[(&raw mut pos) as u64, (&raw mut pos_cmp) as u64]),
                S_OK
            );
            assert_eq!(pos, CMDPOS_BEFORE);
            assert_eq!(pos_cmp, pos_guid);

            let mut got_hk: HANDLE = null_mut();
            let mut got_name: LPWSTR = null_mut();
            assert_eq!(
                call_com_hr(rdc, 4, &[(&raw mut got_hk) as u64, (&raw mut got_name) as u64]),
                S_OK
            );
            assert!(!got_hk.is_null());
            assert_eq!(take_cotask_string(got_name), "OpenVerb");
            assert_eq!(RegCloseKey(got_hk), ERROR_SUCCESS);

            // EnumSubCommands -> "Sub One".
            let mut sub_enum: *mut c_void = null_mut();
            assert_eq!(call_com_hr(cmd, 10, &[(&raw mut sub_enum) as u64]), S_OK);
            let mut sub_cmd: *mut c_void = null_mut();
            let mut fetched = 0u32;
            assert_eq!(
                call_com_hr(
                    sub_enum,
                    3,
                    &[1, (&raw mut sub_cmd) as u64, (&raw mut fetched) as u64]
                ),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert_eq!(call_com_hr(sub_cmd, 3, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Sub One");
            call_com_release(sub_cmd);
            call_com_release(sub_enum);

            call_com_release(rdc);
            call_com_release(cmd2);
            call_com_release(cmd);

            // 3. COM delegation (ExplorerCommandHandler + IInitializeCommand + reentrant Invoke).
            static V_MH_CMD: OnceLock<[usize; 11]> = OnceLock::new();
            static V_MH_INIT: OnceLock<[usize; 4]> = OnceLock::new();
            static V_MH_EXEC: OnceLock<[usize; 10]> = OnceLock::new();
            static V_MF: OnceLock<[usize; 5]> = OnceLock::new();
            let v_cmd = register_vtable_once(&V_MH_CMD, || {
                [
                    mh_qi as *const () as usize,
                    mh_addref as *const () as usize,
                    mh_release as *const () as usize,
                    mh_get_title as *const () as usize,
                    mh_notimpl_str as *const () as usize,
                    mh_notimpl_str as *const () as usize,
                    mh_get_canonical as *const () as usize,
                    mh_get_state as *const () as usize,
                    mh_invoke as *const () as usize,
                    mh_get_flags as *const () as usize,
                    mh_enum_sub as *const () as usize,
                ]
            }) as usize;
            let v_init = register_vtable_once(&V_MH_INIT, || {
                [
                    mh_init_qi as *const () as usize,
                    mh_init_addref as *const () as usize,
                    mh_init_release as *const () as usize,
                    mh_initialize as *const () as usize,
                ]
            }) as usize;
            let v_exec = register_vtable_once(&V_MH_EXEC, || {
                [
                    mh_exec_qi as *const () as usize,
                    mh_exec_addref as *const () as usize,
                    mh_exec_release as *const () as usize,
                    mh_exec_noop as *const () as usize,
                    mh_exec_noop as *const () as usize,
                    mh_exec_noop as *const () as usize,
                    mh_exec_noop as *const () as usize,
                    mh_exec_noop as *const () as usize,
                    mh_exec_noop as *const () as usize,
                    mh_exec_execute as *const () as usize,
                ]
            }) as usize;
            let v_fac = register_vtable_once(&V_MF, || {
                [
                    mf_qi as *const () as usize,
                    mf_addref as *const () as usize,
                    mf_release as *const () as usize,
                    mf_create as *const () as usize,
                    mf_lock as *const () as usize,
                ]
            }) as usize;

            let mut handler = MockHandler {
                vtbl_cmd: v_cmd,
                vtbl_init: v_init,
                vtbl_exec: v_exec,
                refs: AtomicU32::new(1),
                init_calls: AtomicU32::new(0),
                invoke_calls: AtomicU32::new(0),
                exec_calls: AtomicU32::new(0),
                reentered_flags: AtomicU32::new(0),
                reenter_target: std::sync::atomic::AtomicUsize::new(0),
            };
            let mut factory = MockFactory {
                vtbl: v_fac,
                refs: AtomicU32::new(1),
                target: &mut handler,
            };
            let handler_clsid = guid("c3333333-4444-5555-6666-777777777137");
            let mut reg_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    handler_clsid.to_bytes().as_ptr(),
                    (&raw mut factory).cast(),
                    CLSCTX_INPROC_SERVER,
                    1, // REGCLS_MULTIPLEUSE
                    &mut reg_cookie
                ),
                S_OK
            );

            let del_path = format!(r"{root}\shell\DelVerb");
            reg_write_sz(
                HKCU,
                &del_path,
                Some("ExplorerCommandHandler"),
                &format_guid_braced(&handler_clsid),
            );
            reg_write_sz(HKCU, &del_path, Some("Icon"), "fallback-icon.ico");
            let exec_path = format!(r"{root}\shell\ExecVerb\command");
            reg_write_sz(
                HKCU,
                &exec_path,
                Some("DelegateExecute"),
                &format_guid_braced(&handler_clsid),
            );

            assert_eq!(
                RegOpenKeyExW(HKCU, root_z.as_ptr(), 0, KEY_READ, &mut hk_parent),
                ERROR_SUCCESS
            );
            let del_z = to_wide_z("DelVerb");
            let mut del_cmd: *mut c_void = null_mut();
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    hk_parent,
                    del_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    &mut del_cmd
                ),
                S_OK
            );
            assert_eq!(handler.init_calls.load(Ordering::Relaxed), 1);

            // Title comes from delegate, Icon falls back to registry on E_NOTIMPL.
            assert_eq!(call_com_hr(del_cmd, 3, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "DelegateTitle137");
            assert_eq!(call_com_hr(del_cmd, 4, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "fallback-icon.ico");

            // Reentrant Invoke calls GetFlags on del_cmd while inside delegate->Invoke.
            handler.reenter_target.store(del_cmd as usize, Ordering::Relaxed);
            assert_eq!(call_com_hr(del_cmd, 8, &[0, 0]), S_OK);
            assert_eq!(handler.invoke_calls.load(Ordering::Relaxed), 1);
            assert_eq!(handler.reentered_flags.load(Ordering::Relaxed), 0x20);
            call_com_release(del_cmd);

            // DelegateExecute invocation through IExecuteCommand.
            let exec_z = to_wide_z("ExecVerb");
            let mut exec_cmd: *mut c_void = null_mut();
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    hk_parent,
                    exec_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    &mut exec_cmd
                ),
                S_OK
            );
            assert_eq!(call_com_hr(exec_cmd, 8, &[0, 0]), S_OK);
            assert_eq!(handler.exec_calls.load(Ordering::Relaxed), 1);
            call_com_release(exec_cmd);

            assert_eq!(RegCloseKey(hk_parent), ERROR_SUCCESS);
            assert_eq!(CoRevokeClassObject(reg_cookie), S_OK);
            assert_eq!(handler.refs.load(Ordering::Relaxed), 1);
            let _ = RegDeleteTreeW(HKCU, root_z.as_ptr());
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);
            CoUninitialize();
        }
    }

    #[test]
    fn command_provider_for_folder_type_selection_parent_and_enumerator() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let child_ft = guid("d4444444-1111-2222-3333-444444441370");
            let parent_ft = guid("d5555555-1111-2222-3333-444444441371");
            let task_guid = guid("e6666666-1111-2222-3333-444444441372");

            let child_key = format!(r"{FOLDER_TYPES_ROOT}\{}", format_guid_braced(&child_ft));
            let parent_key = format!(r"{FOLDER_TYPES_ROOT}\{}", format_guid_braced(&parent_ft));
            let cmd_store_verb = format!(r"{COMMAND_STORE_ROOT}\shell\Verbs137Canon");

            let child_z = to_wide_z(&child_key);
            let parent_z = to_wide_z(&parent_key);
            let cs_z = to_wide_z(&cmd_store_verb);
            let _ = RegDeleteTreeW(HKLM, child_z.as_ptr());
            let _ = RegDeleteTreeW(HKLM, parent_z.as_ptr());
            let _ = RegDeleteTreeW(HKLM, cs_z.as_ptr());

            // Child inherits TasksNoItemsSelected from Parent, and has own TasksItemsSelected.
            reg_write_sz(HKLM, &child_key, Some("Parent"), &format_guid_braced(&parent_ft));
            reg_write_sz(
                HKLM,
                &format!(r"{parent_key}\TasksNoItemsSelected"),
                None,
                "Verbs137Canon",
            );
            reg_write_sz(HKLM, &cmd_store_verb, Some("MUIVerb"), "Canonical Store Verb");
            reg_write_sz(
                HKLM,
                &format!(
                    r"{child_key}\TasksItemsSelected\0\{}",
                    format_guid_braced(&task_guid)
                ),
                Some("Title"),
                "Selected Task Title",
            );

            let mut prov: *mut c_void = null_mut();
            assert_eq!(GetCommandProviderForFolderType(&child_ft, &mut prov), S_OK);
            assert!(!prov.is_null());

            // GetCommand always returns E_NOTIMPL.
            let mut dummy: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                call_com_hr(
                    prov,
                    4,
                    &[
                        &task_guid as *const Guid as u64,
                        &IID_IEXPLORER_COMMAND as *const Guid as u64,
                        (&raw mut dummy) as u64,
                    ]
                ),
                E_NOTIMPL
            );
            assert!(dummy.is_null());

            // Null site -> selection state 2 -> TasksNoItemsSelected -> inherits from parent -> CommandStore!
            let mut en: *mut c_void = null_mut();
            assert_eq!(
                call_com_hr(
                    prov,
                    3,
                    &[
                        0,
                        &IID_IENUM_EXPLORER_COMMAND as *const Guid as u64,
                        (&raw mut en) as u64,
                    ]
                ),
                S_OK
            );
            let mut cmd: *mut c_void = null_mut();
            let mut fetched = 0u32;
            assert_eq!(
                call_com_hr(en, 3, &[1, (&raw mut cmd) as u64, (&raw mut fetched) as u64]),
                S_OK
            );
            assert_eq!(fetched, 1);
            let mut ws: LPWSTR = null_mut();
            assert_eq!(call_com_hr(cmd, 3, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Canonical Store Verb");
            call_com_release(cmd);
            // Exhausted -> S_FALSE, Skip/Clone -> E_NOTIMPL, Reset -> S_OK.
            assert_eq!(
                call_com_hr(en, 3, &[1, (&raw mut cmd) as u64, (&raw mut fetched) as u64]),
                S_FALSE
            );
            assert_eq!(fetched, 0);
            assert_eq!(call_com_hr(en, 4, &[1]), E_NOTIMPL);
            assert_eq!(call_com_hr(en, 5, &[]), S_OK);
            let mut cloned: *mut c_void = 1usize as *mut c_void;
            assert_eq!(call_com_hr(en, 6, &[(&raw mut cloned) as u64]), E_NOTIMPL);
            assert!(cloned.is_null());
            call_com_release(en);

            // Site with 1 selected file item -> selection state 3 -> child TasksItemsSelected\0\{task_guid}.
            static V_SP: OnceLock<[usize; 4]> = OnceLock::new();
            static V_FV: OnceLock<[usize; 9]> = OnceLock::new();
            let v_sp = register_vtable_once(&V_SP, || {
                [
                    msv_qi as *const () as usize,
                    msv_addref as *const () as usize,
                    msv_release as *const () as usize,
                    msv_qs as *const () as usize,
                ]
            }) as usize;
            let v_fv = register_vtable_once(&V_FV, || {
                [
                    msv_fv_qi as *const () as usize,
                    msv_fv_addref as *const () as usize,
                    msv_fv_release as *const () as usize,
                    msv_fv_notimpl as *const () as usize,
                    msv_fv_notimpl as *const () as usize,
                    msv_fv_notimpl as *const () as usize,
                    msv_fv_notimpl as *const () as usize,
                    msv_fv_item_count as *const () as usize,
                    msv_fv_items as *const () as usize,
                ]
            }) as usize;
            let mut site = MockSiteView {
                vtbl_sp: v_sp,
                vtbl_fv: v_fv,
                refs: AtomicU32::new(1),
                sel_count: AtomicI32::new(1),
            };
            assert_eq!(
                call_com_hr(
                    prov,
                    3,
                    &[
                        (&raw mut site) as u64,
                        &IID_IENUM_EXPLORER_COMMAND as *const Guid as u64,
                        (&raw mut en) as u64,
                    ]
                ),
                S_OK
            );
            assert_eq!(
                call_com_hr(en, 3, &[1, (&raw mut cmd) as u64, (&raw mut fetched) as u64]),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert_eq!(call_com_hr(cmd, 3, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Selected Task Title");
            let mut got_task_guid = Guid::ZERO;
            assert_eq!(call_com_hr(cmd, 6, &[(&raw mut got_task_guid) as u64]), S_OK);
            assert_eq!(got_task_guid, task_guid);
            call_com_release(cmd);
            call_com_release(en);
            call_com_release(prov);
            assert_eq!(site.refs.load(Ordering::Relaxed), 1);

            let _ = RegDeleteTreeW(HKLM, child_z.as_ptr());
            let _ = RegDeleteTreeW(HKLM, parent_z.as_ptr());
            let _ = RegDeleteTreeW(HKLM, cs_z.as_ptr());
        }
    }

    #[test]
    fn assoc_element_state_handler_activation_host_and_overlap_guards() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = CoInitializeEx(null_mut(), 0);
            let root = format!(r"Software\PortFactoryTest\Verbs137B_{}", std::process::id());
            let root_z = to_wide_z(&root);
            let _ = RegDeleteTreeW(HKCU, root_z.as_ptr());

            // 1. Mock IAssociationElement supplying title, handler info, and canonical GUID.
            const IID_IASSOC_ELEM: Guid = guid("d8f6ad5b-b44f-4bcc-88fd-eb3473db7502");
            const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
            const AE_CANON: Guid = guid("f1111111-2222-3333-4444-55555555137b");
            const STATE_CLSID: Guid = guid("f2222222-3333-4444-5555-66666666137b");

            #[repr(C)]
            struct MockAssocElem {
                vtbl: usize,
                refs: AtomicU32,
            }
            unsafe extern "win64" fn ae_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if ppv.is_null() || riid.is_null() {
                    return E_POINTER;
                }
                *ppv = null_mut();
                let g = riid.read_unaligned();
                if g == IID_IUnknown || g == IID_IASSOC_ELEM {
                    let s = &*(this.cast::<MockAssocElem>());
                    s.refs.fetch_add(1, Ordering::Relaxed);
                    *ppv = this;
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn ae_addref(this: *mut c_void) -> u32 {
                (&*(this.cast::<MockAssocElem>())).refs.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "win64" fn ae_release(this: *mut c_void) -> u32 {
                (&*(this.cast::<MockAssocElem>())).refs.fetch_sub(1, Ordering::Relaxed) - 1
            }
            unsafe extern "win64" fn ae_query_string(
                _this: *mut c_void,
                query: u32,
                extra: LPCWSTR,
                out: *mut LPWSTR,
            ) -> HRESULT {
                let text = match query {
                    ASSOCQUERY_APP_DISPLAY_NAME => Some("Verbs137 App"),
                    ASSOCQUERY_APP_PUBLISHER => Some("Verbs137 Publisher"),
                    ASSOCQUERY_APP_ICON_REF => Some("app.dll,-1"),
                    ASSOCQUERY_APP_ID => Some("Verbs137.AppId"),
                    ASSOCQUERY_INDIRECT_STRING => {
                        let extra_s = if extra.is_null() {
                            String::new()
                        } else {
                            read_wide_z_checked(extra, 128)
                                .ok()
                                .and_then(|u| String::from_utf16(&u).ok())
                                .unwrap_or_default()
                        };
                        if extra_s == "MUIVerb" {
                            Some("AssocVerbTitle")
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match text {
                    Some(t) => write_cotask_wide_out(out, &t.encode_utf16().collect::<Vec<_>>()),
                    None => HRESULT_ERROR_FILE_NOT_FOUND,
                }
            }
            unsafe extern "win64" fn ae_query_dword(
                _this: *mut c_void,
                _query: u32,
                _extra: LPCWSTR,
                _out: *mut u32,
            ) -> HRESULT {
                E_NOTIMPL
            }
            unsafe extern "win64" fn ae_query_guid(
                _this: *mut c_void,
                query: u32,
                extra: LPCWSTR,
                out: *mut Guid,
            ) -> HRESULT {
                if query == ASSOCQUERY_DIRECT_VALUE && !extra.is_null() {
                    let s = read_wide_z_checked(extra, 128)
                        .ok()
                        .and_then(|u| String::from_utf16(&u).ok())
                        .unwrap_or_default();
                    if s == "CanonicalName" {
                        return hr_status(write_guid_checked(out, AE_CANON));
                    }
                }
                HRESULT_ERROR_FILE_NOT_FOUND
            }

            static V_AE: OnceLock<[usize; 6]> = OnceLock::new();
            let v_ae = register_vtable_once(&V_AE, || {
                [
                    ae_qi as *const () as usize,
                    ae_addref as *const () as usize,
                    ae_release as *const () as usize,
                    ae_query_string as *const () as usize,
                    ae_query_dword as *const () as usize,
                    ae_query_guid as *const () as usize,
                ]
            }) as usize;
            let mut ae = MockAssocElem {
                vtbl: v_ae,
                refs: AtomicU32::new(1),
            };

            let ae_verb_z = to_wide_z("AssocOnlyVerb");
            let mut cmd: *mut c_void = null_mut();
            assert_eq!(
                GetRegDataDrivenCommandWithAssociation(
                    null_mut(),
                    (&raw mut ae).cast(),
                    null_mut(),
                    ae_verb_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    &mut cmd
                ),
                S_OK
            );
            let mut ws: LPWSTR = null_mut();
            assert_eq!(call_com_hr(cmd, 3, &[0, (&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "AssocVerbTitle");
            let mut got_g = Guid::ZERO;
            assert_eq!(call_com_hr(cmd, 6, &[(&raw mut got_g) as u64]), S_OK);
            assert_eq!(got_g, AE_CANON);

            // IServiceProvider::QueryService(SID_IHandlerInfo) -> IHandlerInfo2.
            let sp = call_com_qi(cmd, &IID_ISERVICE_PROVIDER).unwrap();
            let mut hi2: *mut c_void = null_mut();
            assert_eq!(
                call_com_hr(
                    sp,
                    3,
                    &[
                        &IID_IHANDLER_INFO as *const Guid as u64,
                        &IID_IHANDLER_INFO2 as *const Guid as u64,
                        (&raw mut hi2) as u64,
                    ]
                ),
                S_OK
            );
            assert_eq!(call_com_hr(hi2, 3, &[(&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Verbs137 App");
            assert_eq!(call_com_hr(hi2, 4, &[(&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Verbs137 Publisher");
            assert_eq!(call_com_hr(hi2, 5, &[(&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "app.dll,-1");
            assert_eq!(call_com_hr(hi2, 6, &[(&raw mut ws) as u64]), S_OK);
            assert_eq!(take_cotask_string(ws), "Verbs137.AppId");
            call_com_release(hi2);
            call_com_release(sp);

            // IObjectWithAssociationElement::GetAssocElement returns our retained mock.
            let owae = call_com_qi(cmd, &IID_IOBJECT_WITH_ASSOC_ELEMENT).unwrap();
            let mut got_ae: *mut c_void = null_mut();
            assert_eq!(
                call_com_hr(
                    owae,
                    4,
                    &[&IID_IASSOC_ELEM as *const Guid as u64, (&raw mut got_ae) as u64]
                ),
                S_OK
            );
            assert_eq!(got_ae, (&raw mut ae).cast());
            call_com_release(got_ae);
            call_com_release(owae);
            call_com_release(cmd);
            assert_eq!(ae.refs.load(Ordering::Relaxed), 1);

            // 2. Separator "|", LegacyDisable, CommandStateHandler (E_PENDING vs slow),
            //    IHandlerActivationHost denial, and overlapping out-pointer rejection.
            reg_write_sz(HKCU, &format!(r"{root}\shell\Windows.separator"), Some("MUIVerb"), "Sep");
            reg_write_sz(HKCU, &format!(r"{root}\shell\DisabledVerb"), Some("LegacyDisable"), "");
            reg_write_sz(
                HKCU,
                &format!(r"{root}\shell\StateVerb"),
                Some("CommandStateHandler"),
                &format_guid_braced(&STATE_CLSID),
            );

            // Mock IExplorerCommandState + IClassFactory.
            #[repr(C)]
            struct MockStateHandler {
                vtbl: usize,
                refs: AtomicU32,
                calls: AtomicU32,
            }
            unsafe extern "win64" fn msh_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if ppv.is_null() || riid.is_null() {
                    return E_POINTER;
                }
                *ppv = null_mut();
                let g = riid.read_unaligned();
                if g == IID_IUnknown || g == IID_IEXPLORER_COMMAND_STATE {
                    (&*(this.cast::<MockStateHandler>())).refs.fetch_add(1, Ordering::Relaxed);
                    *ppv = this;
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn msh_addref(this: *mut c_void) -> u32 {
                (&*(this.cast::<MockStateHandler>())).refs.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "win64" fn msh_release(this: *mut c_void) -> u32 {
                (&*(this.cast::<MockStateHandler>())).refs.fetch_sub(1, Ordering::Relaxed) - 1
            }
            unsafe extern "win64" fn msh_get_state(
                this: *mut c_void,
                _psia: *mut c_void,
                _slow: BOOL,
                out: *mut u32,
            ) -> HRESULT {
                (&*(this.cast::<MockStateHandler>())).calls.fetch_add(1, Ordering::Relaxed);
                hr_status(write_u32_checked(out, 0x08)) // ECS_CHECKBOX
            }

            #[repr(C)]
            struct StateFactory {
                vtbl: usize,
                refs: AtomicU32,
                target: *mut MockStateHandler,
            }
            unsafe extern "win64" fn sf_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if ppv.is_null() || riid.is_null() {
                    return E_POINTER;
                }
                *ppv = null_mut();
                let g = riid.read_unaligned();
                if g == IID_IUnknown || g == IID_ICLASS_FACTORY {
                    (&*(this.cast::<StateFactory>())).refs.fetch_add(1, Ordering::Relaxed);
                    *ppv = this;
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn sf_addref(this: *mut c_void) -> u32 {
                (&*(this.cast::<StateFactory>())).refs.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "win64" fn sf_release(this: *mut c_void) -> u32 {
                (&*(this.cast::<StateFactory>())).refs.fetch_sub(1, Ordering::Relaxed) - 1
            }
            unsafe extern "win64" fn sf_create(
                this: *mut c_void,
                _outer: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                msh_qi((&*(this.cast::<StateFactory>())).target.cast(), riid, ppv)
            }
            unsafe extern "win64" fn sf_lock(_this: *mut c_void, _lock: BOOL) -> HRESULT {
                S_OK
            }

            static V_MSH: OnceLock<[usize; 4]> = OnceLock::new();
            static V_SF: OnceLock<[usize; 5]> = OnceLock::new();
            let v_msh = register_vtable_once(&V_MSH, || {
                [
                    msh_qi as *const () as usize,
                    msh_addref as *const () as usize,
                    msh_release as *const () as usize,
                    msh_get_state as *const () as usize,
                ]
            }) as usize;
            let v_sf = register_vtable_once(&V_SF, || {
                [
                    sf_qi as *const () as usize,
                    sf_addref as *const () as usize,
                    sf_release as *const () as usize,
                    sf_create as *const () as usize,
                    sf_lock as *const () as usize,
                ]
            }) as usize;

            let mut state_h = MockStateHandler {
                vtbl: v_msh,
                refs: AtomicU32::new(1),
                calls: AtomicU32::new(0),
            };
            let mut state_f = StateFactory {
                vtbl: v_sf,
                refs: AtomicU32::new(1),
                target: &mut state_h,
            };
            let mut state_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    STATE_CLSID.to_bytes().as_ptr(),
                    (&raw mut state_f).cast(),
                    CLSCTX_INPROC_SERVER,
                    1,
                    &mut state_cookie
                ),
                S_OK
            );

            let mut hk_root: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(HKCU, root_z.as_ptr(), 0, KEY_READ, &mut hk_root),
                ERROR_SUCCESS
            );

            // Separator "|".
            let pipe_z = to_wide_z("|");
            let mut sep_cmd: *mut c_void = null_mut();
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    hk_root,
                    pipe_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    &mut sep_cmd
                ),
                S_OK
            );
            let mut flags = 0u32;
            assert_eq!(call_com_hr(sep_cmd, 9, &[(&raw mut flags) as u64]), S_OK);
            assert_eq!(flags, ECF_ISSEPARATOR);
            // Overlapping out-pointers on IRegDataDrivenCommand::GetKeyAndName & GetPosition -> E_INVALIDARG.
            let rdc = call_com_qi(sep_cmd, &IID_IREG_DATA_DRIVEN_COMMAND).unwrap();
            let mut overlap_buf = [0u8; 32];
            assert_eq!(
                call_com_hr(
                    rdc,
                    4,
                    &[
                        overlap_buf.as_mut_ptr() as u64,
                        overlap_buf.as_mut_ptr().add(4) as u64,
                    ]
                ),
                E_INVALIDARG
            );
            assert_eq!(
                call_com_hr(
                    rdc,
                    5,
                    &[
                        overlap_buf.as_mut_ptr() as u64,
                        overlap_buf.as_mut_ptr().add(2) as u64,
                    ]
                ),
                E_INVALIDARG
            );
            call_com_release(rdc);
            call_com_release(sep_cmd);

            // LegacyDisable -> ECS_HIDDEN.
            let dis_z = to_wide_z("DisabledVerb");
            let mut dis_cmd: *mut c_void = null_mut();
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    hk_root,
                    dis_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    &mut dis_cmd
                ),
                S_OK
            );
            let mut st_val = 0u32;
            assert_eq!(
                call_com_hr(dis_cmd, 7, &[0, TRUE as u64, (&raw mut st_val) as u64]),
                S_OK
            );
            assert_eq!(st_val, ECS_HIDDEN);
            call_com_release(dis_cmd);

            // CommandStateHandler: FALSE -> E_PENDING + ECS_DISABLED; TRUE -> S_OK + 0x08.
            let st_z = to_wide_z("StateVerb");
            let mut st_cmd: *mut c_void = null_mut();
            assert_eq!(
                GetRegDataDrivenCommand(
                    null_mut(),
                    hk_root,
                    st_z.as_ptr(),
                    &IID_IEXPLORER_COMMAND,
                    &mut st_cmd
                ),
                S_OK
            );
            st_val = 0xFFFF;
            assert_eq!(
                call_com_hr(st_cmd, 7, &[0, FALSE as u64, (&raw mut st_val) as u64]),
                E_PENDING
            );
            assert_eq!(st_val, ECS_DISABLED);
            assert_eq!(state_h.calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                call_com_hr(st_cmd, 7, &[0, TRUE as u64, (&raw mut st_val) as u64]),
                S_OK
            );
            assert_eq!(st_val, 0x08);
            assert_eq!(state_h.calls.load(Ordering::Relaxed), 1);

            // Site IHandlerActivationHost denying BeforeCoCreateInstance -> E_ACCESSDENIED.
            #[repr(C)]
            struct DenySite {
                vtbl_sp: usize,
                vtbl_host: usize,
                refs: AtomicU32,
                before_calls: AtomicU32,
            }
            unsafe extern "win64" fn ds_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if ppv.is_null() || riid.is_null() {
                    return E_POINTER;
                }
                *ppv = null_mut();
                let g = riid.read_unaligned();
                let s = &*(this.cast::<DenySite>());
                if g == IID_IUnknown || g == IID_ISERVICE_PROVIDER {
                    s.refs.fetch_add(1, Ordering::Relaxed);
                    *ppv = &s.vtbl_sp as *const usize as *mut c_void;
                    S_OK
                } else if g == IID_IHANDLER_ACTIVATION_HOST {
                    s.refs.fetch_add(1, Ordering::Relaxed);
                    *ppv = &s.vtbl_host as *const usize as *mut c_void;
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn ds_addref(this: *mut c_void) -> u32 {
                (&*(this.cast::<DenySite>())).refs.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "win64" fn ds_release(this: *mut c_void) -> u32 {
                (&*(this.cast::<DenySite>())).refs.fetch_sub(1, Ordering::Relaxed) - 1
            }
            unsafe extern "win64" fn ds_qs(
                this: *mut c_void,
                sid: *const Guid,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if sid.read_unaligned() == IID_IHANDLER_ACTIVATION_HOST {
                    ds_qi(this, riid, ppv)
                } else {
                    *ppv = null_mut();
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn ds_host_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ds_qi((this as usize - size_of::<usize>()) as *mut c_void, riid, ppv)
            }
            unsafe extern "win64" fn ds_host_addref(this: *mut c_void) -> u32 {
                ds_addref((this as usize - size_of::<usize>()) as *mut c_void)
            }
            unsafe extern "win64" fn ds_host_release(this: *mut c_void) -> u32 {
                ds_release((this as usize - size_of::<usize>()) as *mut c_void)
            }
            unsafe extern "win64" fn ds_before_cci(
                this: *mut c_void,
                _clsid: *const Guid,
                _psia: *mut c_void,
                _hi: *mut c_void,
            ) -> HRESULT {
                let s = &*((this as usize - size_of::<usize>()) as *const DenySite);
                s.before_calls.fetch_add(1, Ordering::Relaxed);
                E_ACCESSDENIED
            }
            static V_DS_SP: OnceLock<[usize; 4]> = OnceLock::new();
            static V_DS_HOST: OnceLock<[usize; 4]> = OnceLock::new();
            let v_ds_sp = register_vtable_once(&V_DS_SP, || {
                [
                    ds_qi as *const () as usize,
                    ds_addref as *const () as usize,
                    ds_release as *const () as usize,
                    ds_qs as *const () as usize,
                ]
            }) as usize;
            let v_ds_host = register_vtable_once(&V_DS_HOST, || {
                [
                    ds_host_qi as *const () as usize,
                    ds_host_addref as *const () as usize,
                    ds_host_release as *const () as usize,
                    ds_before_cci as *const () as usize,
                ]
            }) as usize;
            let mut deny_site = DenySite {
                vtbl_sp: v_ds_sp,
                vtbl_host: v_ds_host,
                refs: AtomicU32::new(1),
                before_calls: AtomicU32::new(0),
            };
            let ows = call_com_qi(st_cmd, &IID_IOBJECT_WITH_SITE).unwrap();
            assert_eq!(call_com_hr(ows, 3, &[(&raw mut deny_site) as u64]), S_OK);
            call_com_release(ows);
            assert_eq!(
                call_com_hr(st_cmd, 7, &[0, TRUE as u64, (&raw mut st_val) as u64]),
                E_ACCESSDENIED
            );
            assert_eq!(deny_site.before_calls.load(Ordering::Relaxed), 1);
            assert_eq!(state_h.calls.load(Ordering::Relaxed), 1);
            call_com_release(st_cmd);
            assert_eq!(deny_site.refs.load(Ordering::Relaxed), 1);

            // Forged COM pointer rejection.
            let mut forged: usize = 0;
            assert_eq!(
                reg_cmd_get_flags((&raw mut forged).cast(), &mut flags),
                E_INVALIDARG
            );

            assert_eq!(RegCloseKey(hk_root), ERROR_SUCCESS);
            assert_eq!(CoRevokeClassObject(state_cookie), S_OK);
            assert_eq!(state_h.refs.load(Ordering::Relaxed), 1);
            let _ = RegDeleteTreeW(HKCU, root_z.as_ptr());
            CoUninitialize();
        }
    }
}
