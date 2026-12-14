//! Verified `windows.storage.dll` MRU COM object export:
//! - `CMruLongList_CreateInstance` (Win11 `#124`, RVA `0x4FFB20`; Wine 12
//!   `windows.storage.spec` named export).
//!
//! # Static read-only ABI & behavior evidence
//! Verified against retail x64 `windows.storage.dll` `10.0.26100.863`
//! (SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//! ImageBase `0x180000000`) and matching public `Windows.Storage.pdb`
//! (CodeView GUID `3D78230DF041182ABEE03363FBB75385`,
//! SHA-256 `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`):
//!
//! - `CMruLongList_CreateInstance(IUnknown *pUnkOuter, REFIID riid, void **ppv)`
//!   (`0x1804FFB20`): zeroes `*ppv`, ignores `pUnkOuter`, constructs `CMruLongList`,
//!   calls `QueryInterface(riid, ppv)`, releases initial reference, returns `hr`.
//! - `CLSID_MruLongList` (`0x1806D4178`): `{53bd6b4e-3780-4693-afc3-7161c2f3ee9c}`
//!   (class factory `SimpleClassFactory<CMruLongList>::CreateInstance` at `0x1802EC780`
//!   rejects `pUnkOuter != NULL` with `CLASS_E_NOAGGREGATION` `0x80040110`).
//! - `CanCastTo` (`0x1802F8D88`, `ChainInterfaces<IMruDataList2, IMruDataList>`)
//!   answers only:
//!   - `IID_IUnknown`      `{00000000-0000-0000-c000-000000000046}` (`0x1806C4C38`)
//!   - `IID_IMruDataList`  `{d2c22919-91f5-4284-8807-58a2d64e561c}` (`0x1806D06D8`)
//!   - `IID_IMruDataList2` `{714629e5-da8f-49cd-ad14-605b09744c4a}` (`0x1806BE540`)
//! - Vtable `??_7CMruLongList@@6B@` (`0x180649920`), slots `0..=10`:
//!   - `[0]` `QueryInterface(riid, ppv)` (`0x1802F8D10`)
//!   - `[1]` `AddRef()` (`0x180302AE0`)
//!   - `[2]` `Release()` (`0x18007A240` -> `~CMruLongList` `0x1802A249C` -> `_SaveSlots` `0x1802A24F0`)
//!   - `[3]` `InitData(uMax, flags, hKey, pszSubKey, pfnCompare)` (`0x1802C84C0`)
//!   - `[4]` `AddData(pData, cbData, pdwSlot)` (`0x1802C7120`)
//!   - `[5]` `InsertData(pData, iItem, cbData, pdwSlot)` (`0x1804FF500`)
//!   - `[6]` `FindData(pData, cbData, piIndex)` (`0x1801368F0`)
//!   - `[7]` `GetData(iIndex, pData, cbData)` (`0x1802FE390`)
//!   - `[8]` `QueryInfo(iIndex, pdwSlot, pcbData)` (`0x1804FF6A0`)
//!   - `[9]` `Delete(iIndex)` (`0x1802E06F0`)
//!   - `[10]` `InitData2(uMax, flags, hKey, pszSubKey, pCompare)` (`0x1801CCC90`)
//! - Registry layout (`_InitSlots` `0x1802A43A0`, `_SaveSlots` `0x1802A24F0`,
//!   `_SlotString` `0x1802BEF10`, `_ImportShortList` `0x1802A4460`):
//!   - Order value `"MRUListEx"` (`REG_BINARY`): `u32` slot indices terminated by `0xFFFFFFFF`.
//!   - Item values `"%d"` (`"0"`, `"1"`, ...; `REG_BINARY`): raw item payload bytes.
//!   - When `"MRUListEx"` is absent on init, imports legacy `"MRUList"` (`REG_SZ` letters
//!     `'a'..`) and single-letter values into numeric slots. Commit the index with the
//!     renamed values so a failed import never loses a legacy entry.
//! - Comparison modes (`_IsEqual` `0x18026A0A0`):
//!   1. `IMruDataCompare::CompareItems(pData, cbData, pSlot, cbSlot)` (slot 3,
//!      `0x180653468`), equal iff `(hr as u16) == 0`.
//!   2. `MRUDATACOMPAREPROC(pData, pSlot, cbData)` (`0x18026A196`), equal iff
//!      `(ret as u16) == 0`.
//!   3. `flags & 0xF`: `0` = `memcmp` (length + byte equality), `1` = `StrCmpIW`,
//!      `2` = `StrCmpW`, `3` = `UnsafeDataToIDList` (`0x18026A1E4`) + `ILIsEqual`.
//!
//! # Consumer integration notes (for parent wiring; zero overlap with folder providers)
//! - `windows_storage::DllGetClassObject` (and optionally `ole32::try_builtin_dll_get_class_object`)
//!   can delegate `CLSID_MruLongList` to [`get_class_object`].
//! - `crates/win32-rt/src/misc/shdocvw/ie107.rs` (`SHGetViewStream`) queries `CLSID_MruLongList`
//!   with legacy XP/Vista `IID_IMruDataList` (`{fe787bcb-0ee8-44fb-8c89-12f508913c40}`, 7-slot
//!   vtable without `InsertData`, `FindData` at slot 5). Retail Win11 `CMruLongList` does not
//!   answer `{fe787bcb-...}` (returns `E_NOINTERFACE`), so wiring `CLSID_MruLongList` keeps
//!   `ie107.rs` safely on its registry fallback unless `ie107.rs` is updated to Win10
//!   `IID_IMruDataList` (`{d2c22919-91f5-4284-8807-58a2d64e561c}`) with `FindData` at slot 6.
//! - Does not touch `CLSID_MruPidlList` or any shell folder provider.

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::com::{
    com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid, IID_IClassFactory,
    IID_IUnknown,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface;
use crate::misc::shell32::ILIsEqual;
use crate::misc::shlwapi::{StrCmpIW, StrCmpW};
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_FAIL, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, LPCWSTR, S_OK,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

#[allow(dead_code)]
pub(crate) const CLSID_MRU_LONG_LIST: Guid = guid("53bd6b4e-3780-4693-afc3-7161c2f3ee9c");
pub(crate) const IID_IMRU_DATA_LIST: Guid = guid("d2c22919-91f5-4284-8807-58a2d64e561c");
pub(crate) const IID_IMRU_DATA_LIST2: Guid = guid("714629e5-da8f-49cd-ad14-605b09744c4a");

#[allow(dead_code)]
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const INTSAFE_E_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;

const ERROR_SUCCESS: u32 = 0;
const KEY_READ: u32 = 0x0002_0019;
const KEY_READ_WRITE: u32 = 0x0002_001F;
const REG_BINARY: u32 = 3;

const MRULISTF_USE_MEMCMP: u32 = 0;
const MRULISTF_USE_STRCMPIW: u32 = 1;
const MRULISTF_USE_STRCMPW: u32 = 2;
const MRULISTF_USE_ILISEQUAL: u32 = 3;

const MAX_MRU_SLOTS: u32 = 65_536;
const MAX_ITEM_BYTES: usize = 16 * 1024 * 1024;
const MAX_LIST_BYTES: usize = 64 * 1024 * 1024;
const MAX_SUBKEY_WCHARS: usize = 32_768;

const MRU_LIST_EX_W: &[u16] = &[
    b'M' as u16,
    b'R' as u16,
    b'U' as u16,
    b'L' as u16,
    b'i' as u16,
    b's' as u16,
    b't' as u16,
    b'E' as u16,
    b'x' as u16,
    0,
];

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
unsafe fn read_guid_checked(ptr: *const Guid) -> Option<Guid> {
    if ptr.is_null() || inaccessible(ptr as usize, std::mem::size_of::<Guid>(), false).is_some() {
        return None;
    }
    Some(ptr.read_unaligned())
}

#[allow(dead_code)]
#[inline]
unsafe fn read_guid_bytes_checked(ptr: *const u8) -> Option<Guid> {
    if ptr.is_null() || inaccessible(ptr as usize, 16, false).is_some() {
        return None;
    }
    let mut raw = [0u8; 16];
    std::ptr::copy_nonoverlapping(ptr, raw.as_mut_ptr(), 16);
    Some(Guid::from_bytes(raw))
}

#[inline]
unsafe fn prepare_out_ptr(ppv: *mut *mut c_void) -> Result<(), HRESULT> {
    if ppv.is_null()
        || inaccessible(ppv as usize, std::mem::size_of::<*mut c_void>(), true).is_some()
    {
        return Err(E_POINTER);
    }
    ppv.write_unaligned(null_mut());
    Ok(())
}

#[inline]
unsafe fn check_write_u32(ptr: *mut u32) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    if inaccessible(ptr as usize, std::mem::size_of::<u32>(), true).is_some() {
        return Err(E_POINTER);
    }
    Ok(())
}

#[inline]
unsafe fn check_write_i32(ptr: *mut i32) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    if inaccessible(ptr as usize, std::mem::size_of::<i32>(), true).is_some() {
        return Err(E_POINTER);
    }
    Ok(())
}

unsafe fn read_guest_bytes(ptr: *const u8, cb: u32) -> Result<Vec<u8>, HRESULT> {
    let len = cb as usize;
    if len == 0 {
        return Ok(Vec::new());
    }
    if len > MAX_ITEM_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    if ptr.is_null() || inaccessible(ptr as usize, len, false).is_some() {
        return Err(E_POINTER);
    }
    let mut out = vec![0u8; len];
    std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), len);
    Ok(out)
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
        if inaccessible(addr, 2, false).is_some() {
            return Err(E_POINTER);
        }
        let ch = (addr as *const u16).read_unaligned();
        units.push(ch);
        if ch == 0 {
            return Ok(units);
        }
    }
    Err(E_POINTER)
}

/// Owned `IMruDataCompare*` wrapper that validates executable COM slots
/// (`AddRef`, `Release`, `CompareItems`) via `combase::interface::method`.
struct GuardedComparePtr(*mut c_void);

unsafe impl Send for GuardedComparePtr {}
unsafe impl Sync for GuardedComparePtr {}

impl GuardedComparePtr {
    unsafe fn validate_slots(raw: *mut c_void) -> Result<(), HRESULT> {
        interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        interface::method(raw, 3)?;
        Ok(())
    }

    unsafe fn retain_validated(raw: *mut c_void) -> Result<Self, HRESULT> {
        let addref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        interface::method(raw, 3)?;
        if crate::call_guest8(addref, raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_POINTER);
        }
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for GuardedComparePtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release) = interface::method(self.0, 2) {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

/// Owned registry handle wrapper closed via `RegCloseKey` on drop.
struct OwnedRegKey(HANDLE);

unsafe impl Send for OwnedRegKey {}
unsafe impl Sync for OwnedRegKey {}

impl OwnedRegKey {
    #[inline]
    fn as_raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

#[derive(Default)]
struct SlotItem {
    loaded: bool,
    used: bool,
    data: Option<Vec<u8>>,
}

struct MruState {
    revision: u64,
    bytes: usize,
    initialized: bool,
    flags: u32,
    dirty: bool,
    checked_used_slots: bool,
    hkey: Option<OwnedRegKey>,
    max_slots: u32,
    compare_obj: Option<Arc<GuardedComparePtr>>,
    compare_fn: Option<usize>,
    slots: Vec<SlotItem>,
    order: Vec<u32>,
}

impl Default for MruState {
    fn default() -> Self {
        Self {
            revision: 0,
            bytes: 0,
            initialized: false,
            flags: 0,
            dirty: false,
            checked_used_slots: false,
            hkey: None,
            max_slots: 0,
            compare_obj: None,
            compare_fn: None,
            slots: Vec::new(),
            order: Vec::new(),
        }
    }
}

// Only the vtable word is guest-visible. Keep the registry's reference
// count separate from transient method pins, including across callbacks.
struct MruLongListObj {
    header: Box<std::cell::UnsafeCell<usize>>,
    state: Mutex<MruState>,
}

// After publication only the guest accesses the vtable word. All other
// mutable state is behind the state mutex.
unsafe impl Sync for MruLongListObj {}

impl Drop for MruLongListObj {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        unsafe { state.save_slots() };
    }
}

type MruTable = std::collections::HashMap<usize, (u32, Arc<MruLongListObj>)>;
static LIVE_MRU: std::sync::LazyLock<Mutex<MruTable>> = std::sync::LazyLock::new(Default::default);

fn pin_mru(this: *mut usize) -> Option<Arc<MruLongListObj>> {
    let table = LIVE_MRU.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

fn slot_value_name_w(slot: u32) -> Vec<u16> {
    to_wide_z(&slot.to_string())
}

/// Matches `UnsafeDataToIDList` (`0x18026A1E4`): validates a NUL-terminated
/// `ITEMIDLIST` contained inside `data`.
fn validate_pidl_bytes(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 2 {
        return None;
    }
    let mut off = 0usize;
    while off + 2 <= data.len() {
        let cb = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        if cb == 0 {
            return Some(&data[..off + 2]);
        }
        if cb < 2 || cb > data.len() - (off + 2) {
            return None;
        }
        off += cb;
    }
    None
}

fn bytes_to_wide_z(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len() / 2 + 1);
    for chunk in bytes.chunks_exact(2) {
        let ch = u16::from_le_bytes([chunk[0], chunk[1]]);
        if ch == 0 {
            break;
        }
        out.push(ch);
    }
    out.push(0);
    out
}

impl MruState {
    fn hkey_raw(&self) -> Option<HANDLE> {
        self.hkey.as_ref().map(OwnedRegKey::as_raw)
    }

    fn get_slot(&mut self, index: i32) -> Result<u32, HRESULT> {
        if !self.initialized || index < 0 {
            return Err(E_FAIL);
        }
        let idx = index as usize;
        if idx >= self.order.len() {
            return Err(E_FAIL);
        }
        let slot = self.order[idx];
        if slot >= self.max_slots || (slot as usize) >= self.slots.len() {
            return Err(E_FAIL);
        }
        self.slots[slot as usize].used = true;
        Ok(slot)
    }

    fn check_used_slots(&mut self) {
        if self.checked_used_slots {
            return;
        }
        for &slot in &self.order {
            if let Some(entry) = self.slots.get_mut(slot as usize) {
                entry.used = true;
            }
        }
        self.checked_used_slots = true;
    }

    fn use_empty_slot(&mut self) -> Result<u32, HRESULT> {
        self.check_used_slots();
        for (i, entry) in self.slots.iter_mut().enumerate() {
            if !entry.used {
                entry.used = true;
                return Ok(i as u32);
            }
        }
        Err(E_FAIL)
    }

    unsafe fn load_item(&mut self, slot: u32) -> Result<(), HRESULT> {
        let Some(hkey) = self.hkey_raw() else {
            return Err(E_FAIL);
        };
        let slot_idx = slot as usize;
        if slot_idx >= self.slots.len() {
            return Err(E_FAIL);
        }
        if self.slots[slot_idx].loaded {
            return if self.slots[slot_idx].data.is_some() {
                Ok(())
            } else {
                Err(E_FAIL)
            };
        }
        let name = slot_value_name_w(slot);
        let mut cb: u32 = 0;
        let rc = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut cb,
        );
        if rc != ERROR_SUCCESS {
            return Err(hresult_from_win32(rc));
        }
        if cb as usize > MAX_ITEM_BYTES || self.bytes + cb as usize > MAX_LIST_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        {
            let mut buf = vec![0u8; cb as usize];
            let mut read_cb = cb;
            let rc2 = RegQueryValueExW(
                hkey,
                name.as_ptr(),
                null_mut(),
                null_mut(),
                buf.as_mut_ptr(),
                &mut read_cb,
            );
            if rc2 != ERROR_SUCCESS {
                return Err(hresult_from_win32(rc2));
            }
            buf.truncate(read_cb as usize);
            self.bytes += buf.capacity();
            self.slots[slot_idx].data = Some(buf);
            self.slots[slot_idx].loaded = true;
        }
        Ok(())
    }

    unsafe fn get_slot_item_data(&mut self, slot: u32) -> Result<&[u8], HRESULT> {
        let slot_idx = slot as usize;
        if slot_idx >= self.slots.len() {
            return Err(E_FAIL);
        }
        if !self.slots[slot_idx].loaded {
            self.load_item(slot)?;
        }
        self.slots[slot_idx].data.as_deref().ok_or(E_OUTOFMEMORY)
    }

    unsafe fn add_item(&mut self, slot: u32, data: &[u8]) -> Result<(), HRESULT> {
        let Some(hkey) = self.hkey_raw() else {
            return Err(E_FAIL);
        };
        let slot_idx = slot as usize;
        if slot_idx >= self.slots.len() {
            return Err(E_FAIL);
        }
        let name = slot_value_name_w(slot);
        let prior = self.slots[slot_idx].data.as_ref().map_or(0, Vec::capacity);
        let next = self.bytes - prior + data.len();
        if next > MAX_LIST_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let ptr = if data.is_empty() {
            null()
        } else {
            data.as_ptr()
        };
        let rc = RegSetValueExW(hkey, name.as_ptr(), 0, REG_BINARY, ptr, data.len() as u32);
        if rc != ERROR_SUCCESS {
            return Err(hresult_from_win32(rc));
        }
        self.bytes = next;
        let entry = &mut self.slots[slot_idx];
        entry.loaded = true;
        entry.used = true;
        entry.data = Some(data.to_vec());
        Ok(())
    }

    unsafe fn delete_item(&mut self, slot: u32) -> Result<(), HRESULT> {
        let key = self.hkey_raw().ok_or(E_FAIL)?;
        let rc = RegDeleteValueW(key, slot_value_name_w(slot).as_ptr());
        if rc != ERROR_SUCCESS {
            return Err(hresult_from_win32(rc));
        }
        let entry = &mut self.slots[slot as usize];
        self.bytes -= entry.data.take().map_or(0, |v| v.capacity());
        entry.loaded = false;
        Ok(())
    }

    unsafe fn save_slots(&mut self) {
        if !self.dirty {
            return;
        }
        if let Some(hkey) = self.hkey_raw() {
            let mut raw = Vec::with_capacity((self.order.len() + 1) * 4);
            for &slot in &self.order {
                raw.extend_from_slice(&slot.to_le_bytes());
            }
            raw.extend_from_slice(&u32::MAX.to_le_bytes());
            let rc = RegSetValueExW(
                hkey,
                MRU_LIST_EX_W.as_ptr(),
                0,
                REG_BINARY,
                raw.as_ptr(),
                raw.len() as u32,
            );
            if rc != ERROR_SUCCESS {
                log::warn!("MRUListEx write failed: {rc}");
                return;
            }
        }
        self.dirty = false;
    }

    /// Matches `CMruLongList::_UpdateSlots` (`0x18029F630`).
    fn update_slots(&mut self, index: usize) -> Result<u32, HRESULT> {
        if index == 0 && !self.order.is_empty() {
            return Ok(self.order[0]);
        }
        if index < self.order.len() {
            let slot = self.order.remove(index);
            self.order.insert(0, slot);
            self.dirty = true;
            return Ok(slot);
        }
        // New entry path (`index == self.order.len()`): claim an empty slot or evict LRU.
        if let Ok(slot) = self.use_empty_slot() {
            self.order.insert(0, slot);
            self.dirty = true;
            return Ok(slot);
        }
        if let Some(evicted) = self.order.pop() {
            self.order.insert(0, evicted);
            self.dirty = true;
            return Ok(evicted);
        }
        Err(E_FAIL)
    }

    /// Matches `CMruLongList::_RemoveSlot` (`0x180335480`).
    fn remove_slot(&mut self, index: i32) -> Result<u32, HRESULT> {
        let slot = self.get_slot(index)?;
        self.order.remove(index as usize);
        if let Some(entry) = self.slots.get_mut(slot as usize) {
            entry.used = false;
        }
        self.dirty = true;
        Ok(slot)
    }

    /// Matches `CMruLongList::_InsertSlot` (`0x1804FF870`).
    fn insert_slot(&mut self, index: usize) -> Result<u32, HRESULT> {
        if index > self.order.len() {
            return Err(E_FAIL);
        }
        let slot = self.use_empty_slot()?;
        self.order.insert(index, slot);
        Ok(slot)
    }

    /// Matches `CMruLongList::_InitSlots` (`0x1802A43A0`) + `_ImportShortList` (`0x1802A4460`).
    fn init_slots(&mut self) -> Result<(), HRESULT> {
        use crate::advapi32::{migrate_registry_index, registry_values_snapshot};
        use crate::types::err::{ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA};
        let hkey = self.hkey_raw().ok_or(E_FAIL)?;
        let invalid = hresult_from_win32(ERROR_INVALID_DATA);
        let max_bytes = ((self.max_slots as usize) + 1) * 4;
        let read = |name: &str| match registry_values_snapshot(hkey, Some(name), 1, max_bytes + 32)
        {
            Ok(mut rows) => Ok(rows.pop()),
            Err(ERROR_FILE_NOT_FOUND) => Ok(None),
            Err(rc) => Err(hresult_from_win32(rc)),
        };
        if let Some((_, ty, bytes)) = read("MRUListEx")? {
            if ty != REG_BINARY || bytes.len() % 4 != 0 || !bytes.ends_with(&u32::MAX.to_le_bytes())
            {
                return Err(invalid);
            }
            for chunk in bytes[..bytes.len() - 4].chunks_exact(4) {
                let slot = u32::from_le_bytes(chunk.try_into().unwrap());
                let item = self.slots.get_mut(slot as usize).ok_or(invalid)?;
                if item.used {
                    return Err(invalid);
                }
                item.used = true;
                self.order.push(slot);
            }
            return Ok(());
        }
        let Some((_, ty, bytes)) = read("MRUList")? else {
            return Ok(());
        };
        if ty != 1 || bytes.len() % 2 != 0 || !bytes.ends_with(&[0, 0]) {
            return Err(invalid);
        }
        let mut moves = Vec::new();
        let mut index = Vec::new();
        for unit in bytes[..bytes.len() - 2].chunks_exact(2) {
            let ch = u16::from_le_bytes([unit[0], unit[1]]);
            if !(b'a' as u16..=b'z' as u16).contains(&ch) {
                return Err(invalid);
            }
            let slot = u32::from(ch - b'a' as u16);
            let item = self.slots.get_mut(slot as usize).ok_or(invalid)?;
            if item.used {
                return Err(invalid);
            }
            item.used = true;
            self.order.push(slot);
            index.extend_from_slice(&slot.to_le_bytes());
            moves.push((char::from(ch as u8).to_string(), slot.to_string()));
        }
        index.extend_from_slice(&u32::MAX.to_le_bytes());
        migrate_registry_index(
            hkey,
            "MRUList",
            &bytes,
            "MRUListEx",
            index,
            &moves,
            MAX_ITEM_BYTES,
            MAX_LIST_BYTES,
        )
        .map_err(hresult_from_win32)
    }
}

enum CompareMode {
    ComObj(Arc<GuardedComparePtr>),
    Callback(usize),
    Builtin(u32),
}

unsafe fn compare_entries(mode: &CompareMode, search: &[u8], mut stored: Vec<u8>) -> Result<bool, HRESULT> {
    Ok(match mode {
        CompareMode::ComObj(cmp) => {
            let compare_items = interface::method(cmp.as_ptr(), 3)?;
            // A guest comparator can write through either pointer. Neither
            // address may refer to the list or to the pending insert.
            let mut probe = search.to_vec();
            let ret = crate::call_guest8(
                compare_items,
                cmp.as_ptr() as u64,
                probe.as_mut_ptr() as u64,
                search.len() as u64,
                stored.as_mut_ptr() as u64,
                stored.len() as u64,
                0,
                0,
                0,
            );
            (ret as u16) == 0
        }
        CompareMode::Callback(pfn) => {
            if stored.len() != search.len() {
                return Ok(false);
            }
            interface::validate_function(*pfn)?;
            let mut probe = search.to_vec();
            let ret = crate::call_guest8(
                *pfn,
                probe.as_mut_ptr() as u64,
                stored.as_mut_ptr() as u64,
                search.len() as u64,
                0,
                0,
                0,
                0,
                0,
            );
            (ret as u16) == 0
        }
        CompareMode::Builtin(flags) => match flags & 0xF {
            MRULISTF_USE_MEMCMP => stored.len() == search.len() && stored == search,
            MRULISTF_USE_STRCMPIW => {
                let a = bytes_to_wide_z(search);
                let b = bytes_to_wide_z(&stored);
                StrCmpIW(a.as_ptr(), b.as_ptr()) == 0
            }
            MRULISTF_USE_STRCMPW => {
                let a = bytes_to_wide_z(search);
                let b = bytes_to_wide_z(&stored);
                StrCmpW(a.as_ptr(), b.as_ptr()) == 0
            }
            MRULISTF_USE_ILISEQUAL => {
                let (Some(p1), Some(p2)) =
                    (validate_pidl_bytes(search), validate_pidl_bytes(&stored))
                else {
                    return Ok(false);
                };
                ILIsEqual(p1.as_ptr(), p2.as_ptr()) != 0
            }
            _ => false,
        },
    })
}

unsafe fn open_mru_key(hkey: HANDLE, subkey_w: Option<&[u16]>) -> Result<OwnedRegKey, HRESULT> {
    let mut opened: HANDLE = null_mut();
    if let Some(sub) = subkey_w {
        let rc = RegCreateKeyExW(
            hkey,
            sub.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_READ_WRITE,
            null_mut(),
            &mut opened,
            null_mut(),
        );
        let hr = hresult_from_win32(rc);
        if hr < 0 {
            return Err(hr);
        }
        return Ok(OwnedRegKey(opened));
    }

    let rc = RegOpenKeyExW(hkey, null(), 0, KEY_READ_WRITE, &mut opened);
    let mut hr = hresult_from_win32(rc);
    if hr == E_ACCESSDENIED {
        let rc_ro = RegOpenKeyExW(hkey, null(), 0, KEY_READ, &mut opened);
        hr = hresult_from_win32(rc_ro);
    }
    if hr < 0 {
        return Err(hr);
    }
    Ok(OwnedRegKey(opened))
}

unsafe fn init_data_common(
    obj: &MruLongListObj,
    u_max: u32,
    flags: i32,
    hkey: HANDLE,
    psz_subkey: LPCWSTR,
    pfn_compare: Option<usize>,
    p_compare: *mut c_void,
) -> HRESULT {
    if (u_max as i32) < 0 {
        return INTSAFE_E_ARITHMETIC_OVERFLOW;
    }
    if u_max > MAX_MRU_SLOTS {
        return E_OUTOFMEMORY;
    }

    // Validate callbacks and subkey pointer BEFORE mutating object or registry state.
    if let Some(pfn) = pfn_compare {
        if let Err(hr) = interface::validate_function(pfn) {
            return hr;
        }
    }
    if !p_compare.is_null() {
        if let Err(hr) = GuardedComparePtr::validate_slots(p_compare) {
            return hr;
        }
    }

    let subkey_w = if psz_subkey.is_null() {
        None
    } else {
        match read_wide_z_checked(psz_subkey, MAX_SUBKEY_WCHARS) {
            Ok(w) => Some(w),
            Err(hr) => return hr,
        }
    };

    let owned_key = match open_mru_key(hkey, subkey_w.as_deref()) {
        Ok(k) => k,
        Err(hr) => return hr,
    };

    let retained_compare = if !p_compare.is_null() {
        match GuardedComparePtr::retain_validated(p_compare) {
            Ok(c) => Some(Arc::new(c)),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    let mut slots = Vec::with_capacity(u_max as usize);
    slots.resize_with(u_max as usize, SlotItem::default);

    let mut next_state = MruState {
        revision: 0,
        bytes: 0,
        initialized: true,
        flags: flags as u32,
        dirty: false,
        checked_used_slots: false,
        hkey: Some(owned_key),
        max_slots: u_max,
        compare_obj: retained_compare,
        compare_fn: pfn_compare,
        slots,
        order: Vec::new(),
    };
    // Swap state under lock and drop any prior COM comparator OUTSIDE the lock.
    let old_compare = {
        let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.save_slots();
        if guard.dirty {
            return E_FAIL;
        }
        if let Err(hr) = next_state.init_slots() {
            return hr;
        }
        next_state.revision = guard.revision.wrapping_add(1);
        let old = std::mem::replace(&mut *guard, next_state);
        old.compare_obj
    };
    drop(old_compare);
    S_OK
}

// Hold the final guard until the caller has consumed the index. Guest
// comparators can delete, reorder, or replace the entire list mid-search.
unsafe fn find_data_inner<'a>(
    obj: &'a MruLongListObj,
    search: &[u8],
) -> Result<(std::sync::MutexGuard<'a, MruState>, Option<usize>), HRESULT> {
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.initialized {
        return Err(E_FAIL);
    }
    let revision = guard.revision;
    for idx in 0..guard.order.len() {
        let slot = guard.get_slot(idx as i32)?;
        let stored = guard.get_slot_item_data(slot)?.to_vec();
        let mode = if let Some(cmp) = guard.compare_obj.as_ref() {
            CompareMode::ComObj(Arc::clone(cmp))
        } else if let Some(pfn) = guard.compare_fn {
            CompareMode::Callback(pfn)
        } else {
            CompareMode::Builtin(guard.flags)
        };
        drop(guard);
        let equal = compare_entries(&mode, search, stored)?;
        drop(mode);
        guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.revision != revision {
            return Err(E_FAIL);
        }
        if equal {
            return Ok((guard, Some(idx)));
        }
    }
    Ok((guard, None))
}

// ---------------------------------------------------------------------------
// CMruLongList COM vtable methods (11 slots: IUnknown + IMruDataList + IMruDataList2)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn mru_qi(
    this: *mut usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMRU_DATA_LIST || iid == IID_IMRU_DATA_LIST2 {
        if mru_add_ref(this) == 0 {
            return E_POINTER;
        }
        ppv.write_unaligned(this.cast());
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn mru_add_ref(this: *mut usize) -> u32 {
    let mut table = LIVE_MRU.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn mru_release(this: *mut usize) -> u32 {
    let mut table = LIVE_MRU.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs -= 1;
    if *refs != 0 {
        return *refs;
    }
    let retired = table.remove(&(this as usize));
    drop(table);
    drop(retired);
    0
}

/// Slot 3: `IMruDataList::InitData(uMax, flags, hKey, pszSubKey, pfnCompare)` (`0x1802C84C0`).
unsafe extern "win64" fn mru_init_data(
    this: *mut usize,
    u_max: u32,
    flags: i32,
    hkey: HANDLE,
    psz_subkey: LPCWSTR,
    pfn_compare: usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let cb = if pfn_compare == 0 {
        None
    } else {
        Some(pfn_compare)
    };
    init_data_common(&obj, u_max, flags, hkey, psz_subkey, cb, null_mut())
}

/// Slot 4: `IMruDataList::AddData(pData, cbData, pdwSlot)` (`0x1802C7120`).
unsafe extern "win64" fn mru_add_data(
    this: *mut usize,
    p_data: *const u8,
    cb_data: u32,
    pdw_slot: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = check_write_u32(pdw_slot) {
        return hr;
    }
    let data = match read_guest_bytes(p_data, cb_data) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let (mut guard, found) = match find_data_inner(&obj, &data) {
        Ok(result) => result,
        Err(hr) => return hr,
    };
    if let Err(hr) = check_write_u32(pdw_slot) {
        return hr;
    }
    let end = guard.order.len();
    let dirty = guard.dirty;
    let slot = match guard.update_slots(found.unwrap_or(end)) {
        Ok(slot) => slot,
        Err(hr) => return hr,
    };
    if found.is_none() {
        if let Err(hr) = guard.add_item(slot, &data) {
            guard.order.remove(0);
            if end == guard.max_slots as usize {
                guard.order.push(slot);
            } else {
                guard.slots[slot as usize].used = false;
            }
            guard.dirty = dirty;
            return hr;
        }
    }
    guard.revision = guard.revision.wrapping_add(1);
    if !pdw_slot.is_null() {
        pdw_slot.write_unaligned(slot);
    }
    S_OK
}

/// Slot 5: `IMruDataList::InsertData(pData, iItem, cbData, pdwSlot)` (`0x1804FF500`).
unsafe extern "win64" fn mru_insert_data(
    this: *mut usize,
    p_data: *const u8,
    i_item: i32,
    cb_data: u32,
    pdw_slot: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = check_write_u32(pdw_slot) {
        return hr;
    }
    let data = match read_guest_bytes(p_data, cb_data) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.initialized {
        return E_FAIL;
    }
    let target_idx = if i_item < 0 {
        guard.order.len()
    } else {
        i_item as usize
    };
    let slot = match guard.insert_slot(target_idx) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Err(hr) = guard.add_item(slot, &data) {
        // Roll back slot reservation if registry write failed.
        if target_idx < guard.order.len() && guard.order[target_idx] == slot {
            guard.order.remove(target_idx);
        }
        if let Some(entry) = guard.slots.get_mut(slot as usize) {
            entry.used = false;
        }
        return hr;
    }
    guard.revision = guard.revision.wrapping_add(1);
    guard.dirty = true;
    if !pdw_slot.is_null() {
        pdw_slot.write_unaligned(slot);
    }
    S_OK
}

/// Slot 6: `IMruDataList::FindData(pData, cbData, piIndex)` (`0x1801368F0`).
unsafe extern "win64" fn mru_find_data(
    this: *mut usize,
    p_data: *const u8,
    cb_data: u32,
    pi_index: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = check_write_i32(pi_index) {
        return hr;
    }
    let data = match read_guest_bytes(p_data, cb_data) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let (_guard, found) = match find_data_inner(&obj, &data) {
        Ok(result) => result,
        Err(hr) => return hr,
    };
    let Some(idx) = found else { return E_FAIL };
    if let Err(hr) = check_write_i32(pi_index) {
        return hr;
    }
    if !pi_index.is_null() {
        pi_index.write_unaligned(idx as i32);
    }
    S_OK
}

/// Slot 7: `IMruDataList::GetData(iIndex, pData, cbData)` (`0x1802FE390`).
unsafe extern "win64" fn mru_get_data(
    this: *mut usize,
    i_index: i32,
    p_data: *mut u8,
    cb_data: u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let slot = match guard.get_slot(i_index) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let item = match guard.get_slot_item_data(slot) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if item.len() > cb_data as usize {
        return HRESULT_INSUFFICIENT_BUFFER;
    }
    if !item.is_empty() {
        if p_data.is_null() || inaccessible(p_data as usize, item.len(), true).is_some() {
            return E_POINTER;
        }
        std::ptr::copy_nonoverlapping(item.as_ptr(), p_data, item.len());
    }
    S_OK
}

/// Slot 8: `IMruDataList::QueryInfo(iIndex, pdwSlot, pcbData)` (`0x1804FF6A0`).
unsafe extern "win64" fn mru_query_info(
    this: *mut usize,
    i_index: i32,
    pdw_slot: *mut u32,
    pcb_data: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = check_write_u32(pdw_slot) {
        return hr;
    }
    if let Err(hr) = check_write_u32(pcb_data) {
        return hr;
    }
    if !pdw_slot.is_null() && !pcb_data.is_null()
        && (pdw_slot as usize).abs_diff(pcb_data as usize) < 4
    {
        return crate::types::E_INVALIDARG;
    }
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let slot = match guard.get_slot(i_index) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if !pcb_data.is_null() {
        let item = match guard.get_slot_item_data(slot) {
            Ok(d) => d,
            Err(hr) => return hr,
        };
        pcb_data.write_unaligned(item.len() as u32);
    }
    if !pdw_slot.is_null() {
        pdw_slot.write_unaligned(slot);
    }
    S_OK
}

/// Slot 9: `IMruDataList::Delete(iIndex)` (`0x1802E06F0`).
unsafe extern "win64" fn mru_delete(this: *mut usize, i_index: i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let slot = match guard.get_slot(i_index) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Err(hr) = guard.delete_item(slot) {
        return hr;
    }
    if let Err(hr) = guard.remove_slot(i_index) {
        return hr;
    }
    guard.revision = guard.revision.wrapping_add(1);
    S_OK
}

/// Slot 10: `IMruDataList2::InitData2(uMax, flags, hKey, pszSubKey, pCompare)` (`0x1801CCC90`).
unsafe extern "win64" fn mru_init_data2(
    this: *mut usize,
    u_max: u32,
    flags: i32,
    hkey: HANDLE,
    psz_subkey: LPCWSTR,
    p_compare: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_mru(this) else {
        return E_POINTER;
    };
    init_data_common(&obj, u_max, flags, hkey, psz_subkey, None, p_compare)
}

fn mru_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mru_qi as *const () as usize,
            mru_add_ref as *const () as usize,
            mru_release as *const () as usize,
            mru_init_data as *const () as usize,
            mru_add_data as *const () as usize,
            mru_insert_data as *const () as usize,
            mru_find_data as *const () as usize,
            mru_get_data as *const () as usize,
            mru_query_info as *const () as usize,
            mru_delete as *const () as usize,
            mru_init_data2 as *const () as usize,
        ]
    })
}

unsafe fn create_mru_long_list(iid: &Guid, ppv: *mut *mut c_void) -> HRESULT {
    let state = Arc::new(MruLongListObj {
        header: Box::new(std::cell::UnsafeCell::new(mru_vtable() as usize)),
        state: Mutex::new(MruState::default()),
    });
    let obj = state.header.get();
    LIVE_MRU
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(obj as usize, (1, state));
    let hr = mru_qi(obj, iid, ppv);
    mru_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_MruLongList (optional parent DllGetClassObject hook)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
struct MruLongListFactory;

#[allow(dead_code)]
unsafe extern "win64" fn mru_factory_qi(
    this: *mut ComObj<MruLongListFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        ComObj::add_ref(this);
        ppv.write_unaligned(this.cast());
        return S_OK;
    }
    E_NOINTERFACE
}

#[allow(dead_code)]
unsafe extern "win64" fn mru_factory_create_instance(
    _this: *mut ComObj<MruLongListFactory>,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_mru_long_list(&iid, ppv)
}

#[allow(dead_code)]
unsafe extern "win64" fn mru_factory_lock_server(
    _this: *mut ComObj<MruLongListFactory>,
    lock: BOOL,
) -> HRESULT {
    crate::misc::ole32::lock_server(lock)
}

#[allow(dead_code)]
fn mru_factory_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mru_factory_qi as *const () as usize,
            com_add_ref::<MruLongListFactory> as *const () as usize,
            com_release::<MruLongListFactory> as *const () as usize,
            mru_factory_create_instance as *const () as usize,
            mru_factory_lock_server as *const () as usize,
        ]
    })
}

/// Optional `windows_storage::DllGetClassObject` helper for `CLSID_MruLongList`
/// (`{53bd6b4e-3780-4693-afc3-7161c2f3ee9c}`).
#[allow(dead_code)]
pub(crate) unsafe fn get_class_object(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    let clsid = read_guid_bytes_checked(rclsid)?;
    if clsid != CLSID_MRU_LONG_LIST {
        return None;
    }
    if let Err(hr) = prepare_out_ptr(ppv) {
        return Some(hr);
    }
    let Some(iid) = read_guid_bytes_checked(riid) else {
        return Some(E_POINTER);
    };
    let factory = ComObj::new(mru_factory_vtable(), MruLongListFactory);
    let hr = mru_factory_qi(factory, &iid, ppv);
    com_release(factory);
    Some(hr)
}

/// `windows.storage.dll!CMruLongList_CreateInstance` (Win11 `#124`, RVA `0x4FFB20`).
///
/// Verified signature:
/// `HRESULT WINAPI CMruLongList_CreateInstance(IUnknown *pUnkOuter, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CMruLongList_CreateInstance(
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
    create_mru_long_list(&iid, ppv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::RegDeleteTreeW;
    use crate::com::{
        com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw,
    };
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const REG_SZ: u32 = 1;
    const MRU_LIST_SHORT_W: &[u16] = &[77, 82, 85, 76, 105, 115, 116, 0];
    const IID_IMRU_DATA_LIST_XP_LEGACY: Guid = guid("fe787bcb-0ee8-44fb-8c89-12f508913c40");

    struct TestKeyGuard(Vec<u16>);
    impl TestKeyGuard {
        fn new(suffix: &str) -> Self {
            let path = format!("Software\\PortFactoryTest\\Mru115\\{suffix}");
            let wide = to_wide_z(&path);
            unsafe {
                let _ = RegDeleteTreeW(HKCU, wide.as_ptr());
            }
            Self(wide)
        }
        fn as_ptr(&self) -> LPCWSTR {
            self.0.as_ptr()
        }
    }
    impl Drop for TestKeyGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegDeleteTreeW(HKCU, self.0.as_ptr());
            }
        }
    }

    unsafe fn init_data(
        mru: *mut c_void,
        u_max: u32,
        flags: i32,
        hkey: HANDLE,
        subkey: LPCWSTR,
        pfn: usize,
    ) -> HRESULT {
        com_call_slot_raw(
            mru,
            3,
            &[
                u_max as u64,
                flags as u32 as u64,
                hkey as u64,
                subkey as u64,
                pfn as u64,
            ],
        )
        .unwrap() as HRESULT
    }

    unsafe fn init_data2(
        mru: *mut c_void,
        u_max: u32,
        flags: i32,
        hkey: HANDLE,
        subkey: LPCWSTR,
        cmp: *mut c_void,
    ) -> HRESULT {
        com_call_slot_raw(
            mru,
            10,
            &[
                u_max as u64,
                flags as u32 as u64,
                hkey as u64,
                subkey as u64,
                cmp as u64,
            ],
        )
        .unwrap() as HRESULT
    }

    unsafe fn add_data(mru: *mut c_void, data: &[u8], slot: *mut u32) -> HRESULT {
        com_call_slot(mru, 4, data.as_ptr() as u64, data.len() as u64, slot as u64)
    }

    unsafe fn insert_data(mru: *mut c_void, data: &[u8], i_item: i32, slot: *mut u32) -> HRESULT {
        com_call_slot_raw(
            mru,
            5,
            &[
                data.as_ptr() as u64,
                i_item as u32 as u64,
                data.len() as u64,
                slot as u64,
            ],
        )
        .unwrap() as HRESULT
    }

    unsafe fn find_data(mru: *mut c_void, data: &[u8], idx: *mut i32) -> HRESULT {
        com_call_slot(mru, 6, data.as_ptr() as u64, data.len() as u64, idx as u64)
    }

    unsafe fn get_data(mru: *mut c_void, idx: i32, buf: *mut u8, cb: u32) -> HRESULT {
        com_call_slot(mru, 7, idx as u32 as u64, buf as u64, cb as u64)
    }

    unsafe fn query_info(mru: *mut c_void, idx: i32, slot: *mut u32, cb: *mut u32) -> HRESULT {
        com_call_slot(mru, 8, idx as u32 as u64, slot as u64, cb as u64)
    }

    unsafe fn delete_at(mru: *mut c_void, idx: i32) -> HRESULT {
        com_call_slot(mru, 9, idx as u32 as u64, 0, 0)
    }

    #[test]
    fn create_instance_qi_and_factory_contract() {
        unsafe {
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST, null_mut()),
                E_POINTER
            );
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), null(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            // Legacy XP IID is intentionally unsupported by retail Win11 CMruLongList.
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST_XP_LEGACY, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Non-null pUnkOuter is ignored by CMruLongList_CreateInstance (retail 0x4FFB20).
            let mut p1: *mut c_void = null_mut();
            assert_eq!(
                CMruLongList_CreateInstance(0x1usize as *mut c_void, &IID_IMRU_DATA_LIST, &mut p1),
                S_OK
            );
            assert!(!p1.is_null());

            let mut p2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(p1, &IID_IMRU_DATA_LIST2, &mut p2), S_OK);
            assert_eq!(p1, p2);
            let mut pu: *mut c_void = null_mut();
            assert_eq!(com_call_qi(p2, &IID_IUnknown, &mut pu), S_OK);
            assert_eq!(p1, pu);
            assert_eq!(com_call_release(pu), 2);
            assert_eq!(com_call_release(p2), 1);

            // Uninitialized calls return E_FAIL cleanly.
            let mut slot = 0u32;
            let mut idx = 0i32;
            let mut buf = [0u8; 8];
            assert_eq!(add_data(p1, b"abc", &mut slot), E_FAIL);
            assert_eq!(insert_data(p1, b"abc", 0, &mut slot), E_FAIL);
            assert_eq!(find_data(p1, b"abc", &mut idx), E_FAIL);
            assert_eq!(get_data(p1, 0, buf.as_mut_ptr(), 8), E_FAIL);
            assert_eq!(query_info(p1, 0, &mut slot, null_mut()), E_FAIL);
            assert_eq!(delete_at(p1, 0), E_FAIL);
            assert_eq!(com_call_release(p1), 0);

            // Class factory rejects non-null pUnkOuter with CLASS_E_NOAGGREGATION.
            let clsid_b = CLSID_MRU_LONG_LIST.to_bytes();
            let cf_iid_b = IID_IClassFactory.to_bytes();
            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                get_class_object(clsid_b.as_ptr(), cf_iid_b.as_ptr(), &mut cf),
                Some(S_OK)
            );
            assert!(!cf.is_null());
            let mut obj: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0x1usize as u64,
                    &IID_IMRU_DATA_LIST as *const Guid as u64,
                    &mut obj as *mut *mut c_void as u64,
                ),
                CLASS_E_NOAGGREGATION
            );
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMRU_DATA_LIST2 as *const Guid as u64,
                    &mut obj as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!obj.is_null());
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(com_call_release(cf), 0);
        }
    }

    #[test]
    fn memcmp_crud_eviction_insert_delete_and_persistence() {
        unsafe {
            let key = TestKeyGuard::new("crud_persist");
            let mut mru: *mut c_void = null_mut();
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST, &mut mru),
                S_OK
            );
            assert_eq!(
                init_data(mru, 0x8000_0000, 0, HKCU, key.as_ptr(), 0),
                INTSAFE_E_ARITHMETIC_OVERFLOW
            );
            assert_eq!(init_data(mru, 3, 0, HKCU, key.as_ptr(), 0), S_OK);

            let mut s0 = 99u32;
            let mut s1 = 99u32;
            let mut s2 = 99u32;
            assert_eq!(add_data(mru, b"alpha", &mut s0), S_OK);
            assert_eq!(s0, 0);
            assert_eq!(add_data(mru, b"beta", &mut s1), S_OK);
            assert_eq!(s1, 1);
            assert_eq!(add_data(mru, b"gamma", &mut s2), S_OK);
            assert_eq!(s2, 2);

            // Order is [gamma(2), beta(1), alpha(0)]. Promoting alpha moves slot 0 to index 0.
            let mut sp = 99u32;
            assert_eq!(add_data(mru, b"alpha", &mut sp), S_OK);
            assert_eq!(sp, 0);
            let mut idx = -1i32;
            assert_eq!(find_data(mru, b"alpha", &mut idx), S_OK);
            assert_eq!(idx, 0);
            assert_eq!(find_data(mru, b"beta", &mut idx), S_OK);
            assert_eq!(idx, 2);

            // List is full [alpha(0), gamma(2), beta(1)]. InsertData fails without evicting.
            let mut si = 99u32;
            assert_eq!(insert_data(mru, b"nope", 0, &mut si), E_FAIL);

            // AddData evicts LRU slot 1 ("beta") and reuses slot 1 for "delta".
            let mut s3 = 99u32;
            assert_eq!(add_data(mru, b"delta", &mut s3), S_OK);
            assert_eq!(s3, 1);
            assert_eq!(find_data(mru, b"beta", &mut idx), E_FAIL);
            assert_eq!(find_data(mru, b"delta", &mut idx), S_OK);
            assert_eq!(idx, 0);

            // Delete index 1 ("alpha", slot 0) then InsertData at negative index (-1 = append).
            assert_eq!(delete_at(mru, 1), S_OK);
            assert_eq!(find_data(mru, b"alpha", &mut idx), E_FAIL);
            let mut s_ins = 99u32;
            assert_eq!(insert_data(mru, b"tail!", -1, &mut s_ins), S_OK);
            assert_eq!(s_ins, 0);

            // Verify QueryInfo and GetData (including insufficient buffer).
            let mut q_slot = 99u32;
            let mut q_cb = 99u32;
            assert_eq!(query_info(mru, 2, &mut q_slot, &mut q_cb), S_OK);
            assert_eq!(q_slot, 0);
            assert_eq!(q_cb, 5);
            let mut small = [0u8; 3];
            assert_eq!(
                get_data(mru, 2, small.as_mut_ptr(), 3),
                HRESULT_INSUFFICIENT_BUFFER
            );
            let mut out_buf = [0u8; 8];
            assert_eq!(get_data(mru, 2, out_buf.as_mut_ptr(), 8), S_OK);
            assert_eq!(&out_buf[..5], b"tail!");

            // Release flushes MRUListEx [1, 2, 0, 0xFFFFFFFF].
            assert_eq!(com_call_release(mru), 0);

            // Reopen a fresh instance and verify lazy reload from registry.
            let mut mru2: *mut c_void = null_mut();
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST, &mut mru2),
                S_OK
            );
            assert_eq!(init_data(mru2, 3, 0, HKCU, key.as_ptr(), 0), S_OK);
            assert_eq!(find_data(mru2, b"delta", &mut idx), S_OK);
            assert_eq!(idx, 0);
            assert_eq!(find_data(mru2, b"gamma", &mut idx), S_OK);
            assert_eq!(idx, 1);
            assert_eq!(find_data(mru2, b"tail!", &mut idx), S_OK);
            assert_eq!(idx, 2);
            assert_eq!(com_call_release(mru2), 0);
        }
    }

    #[test]
    fn private_hkey_ownership_and_short_list_import() {
        unsafe {
            let key = TestKeyGuard::new("short_import");
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    key.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            // Seed legacy MRUList = "ba" with letter values "a" and "b".
            let list_w: [u16; 3] = [b'b' as u16, b'a' as u16, 0];
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    MRU_LIST_SHORT_W.as_ptr(),
                    0,
                    REG_SZ,
                    list_w.as_ptr().cast(),
                    (list_w.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            let a_w = [b'a' as u16, 0];
            let b_w = [b'b' as u16, 0];
            assert_eq!(
                RegSetValueExW(hkey, b_w.as_ptr(), 0, REG_BINARY, b"item-b".as_ptr(), 6),
                ERROR_SUCCESS
            );

            let mut mru: *mut c_void = null_mut();
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST, &mut mru),
                S_OK
            );
            // Initialize with pszSubKey == NULL (duplicates hkey privately).
            // The second item is missing. The first one must not have been renamed.
            assert!(init_data(mru, 8, 0, hkey, null(), 0) < 0);
            let snapshot = crate::advapi32::registry_values_snapshot(hkey, None, 4, 1024).unwrap();
            assert_eq!(snapshot.len(), 2);
            assert!(snapshot.iter().any(|(n, _, v)| n == "b" && v == b"item-b"));
            assert_eq!(
                RegSetValueExW(hkey, a_w.as_ptr(), 0, REG_BINARY, b"item-a".as_ptr(), 6),
                ERROR_SUCCESS
            );
            assert_eq!(init_data(mru, 8, 0, hkey, null(), 0), S_OK);
            // Immediately close caller's HKEY — object must keep working with its own duplicate.
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);

            let mut slot = 99u32;
            let mut buf = [0u8; 16];
            assert_eq!(query_info(mru, 0, &mut slot, null_mut()), S_OK);
            assert_eq!(slot, 1);
            assert_eq!(get_data(mru, 0, buf.as_mut_ptr(), 16), S_OK);
            assert_eq!(&buf[..6], b"item-b");
            assert_eq!(query_info(mru, 1, &mut slot, null_mut()), S_OK);
            assert_eq!(slot, 0);
            assert_eq!(get_data(mru, 1, buf.as_mut_ptr(), 16), S_OK);
            assert_eq!(&buf[..6], b"item-a");

            assert_eq!(com_call_release(mru), 0);

            // Verify legacy MRUList was removed and MRUListEx was persisted.
            let mut check_h: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(HKCU, key.as_ptr(), 0, KEY_READ, &mut check_h),
                ERROR_SUCCESS
            );
            let mut cb = 0u32;
            assert_ne!(
                RegQueryValueExW(
                    check_h,
                    MRU_LIST_SHORT_W.as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut cb
                ),
                ERROR_SUCCESS
            );
            let mut ex = [0u8; 16];
            let mut ex_cb = 16u32;
            assert_eq!(
                RegQueryValueExW(
                    check_h,
                    MRU_LIST_EX_W.as_ptr(),
                    null_mut(),
                    null_mut(),
                    ex.as_mut_ptr(),
                    &mut ex_cb
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ex_cb, 12);
            assert_eq!(u32::from_le_bytes(ex[0..4].try_into().unwrap()), 1);
            assert_eq!(u32::from_le_bytes(ex[4..8].try_into().unwrap()), 0);
            assert_eq!(u32::from_le_bytes(ex[8..12].try_into().unwrap()), u32::MAX);
            assert_eq!(RegCloseKey(check_h), ERROR_SUCCESS);
        }
    }

    #[test]
    fn builtin_string_pidl_and_unaligned_spans() {
        unsafe {
            // 1. StrCmpIW (flags = 1) + StrCmpW (flags = 2)
            let key_i = TestKeyGuard::new("strcmpiw");
            let mut mru: *mut c_void = null_mut();
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST, &mut mru),
                S_OK
            );
            assert_eq!(
                init_data(
                    mru,
                    4,
                    MRULISTF_USE_STRCMPIW as i32,
                    HKCU,
                    key_i.as_ptr(),
                    0
                ),
                S_OK
            );
            let w_upper = to_wide_z("HelloWorld");
            let w_lower = to_wide_z("helloworld");
            let upper_bytes =
                std::slice::from_raw_parts(w_upper.as_ptr().cast::<u8>(), w_upper.len() * 2);
            let lower_bytes =
                std::slice::from_raw_parts(w_lower.as_ptr().cast::<u8>(), w_lower.len() * 2);
            let mut s = 0u32;
            assert_eq!(add_data(mru, upper_bytes, &mut s), S_OK);
            let mut idx = -1i32;
            assert_eq!(find_data(mru, lower_bytes, &mut idx), S_OK);
            assert_eq!(idx, 0);
            assert_eq!(com_call_release(mru), 0);

            let key_s = TestKeyGuard::new("strcmpw");
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST, &mut mru),
                S_OK
            );
            assert_eq!(
                init_data(mru, 4, MRULISTF_USE_STRCMPW as i32, HKCU, key_s.as_ptr(), 0),
                S_OK
            );
            assert_eq!(add_data(mru, upper_bytes, &mut s), S_OK);
            assert_eq!(find_data(mru, lower_bytes, &mut idx), E_FAIL);
            assert_eq!(find_data(mru, upper_bytes, &mut idx), S_OK);
            assert_eq!(idx, 0);
            assert_eq!(com_call_release(mru), 0);

            // 2. ILIsEqual (flags = 3) with valid vs malformed PIDLs + unaligned buffers
            let key_p = TestKeyGuard::new("ilisequal");
            let mut raw_unaligned = [0u8; 64];
            let guid_bytes = IID_IMRU_DATA_LIST.to_bytes();
            raw_unaligned[1..17].copy_from_slice(&guid_bytes);
            assert_eq!(
                CMruLongList_CreateInstance(
                    null_mut(),
                    raw_unaligned.as_ptr().add(1).cast::<Guid>(),
                    raw_unaligned.as_mut_ptr().add(19).cast::<*mut c_void>(),
                ),
                S_OK
            );
            mru = raw_unaligned
                .as_ptr()
                .add(19)
                .cast::<*mut c_void>()
                .read_unaligned();
            assert_eq!(
                init_data(
                    mru,
                    4,
                    MRULISTF_USE_ILISEQUAL as i32,
                    HKCU,
                    key_p.as_ptr(),
                    0
                ),
                S_OK
            );

            // Valid PIDL: [cb=4, 0x1F, 0x50] + [cb=0]
            let pidl_ok: [u8; 6] = [4, 0, 0x1F, 0x50, 0, 0];
            let pidl_bad: [u8; 4] = [4, 0, 0x1F, 0x50]; // missing terminator
            raw_unaligned[31..37].copy_from_slice(&pidl_ok);
            assert_eq!(
                com_call_slot(
                    mru,
                    4,
                    raw_unaligned.as_ptr().add(31) as u64,
                    6,
                    raw_unaligned.as_mut_ptr().add(41) as u64,
                ),
                S_OK
            );
            assert_eq!(
                raw_unaligned
                    .as_ptr()
                    .add(41)
                    .cast::<u32>()
                    .read_unaligned(),
                0
            );
            assert_eq!(find_data(mru, &pidl_bad, &mut idx), E_FAIL);
            assert_eq!(
                com_call_slot(
                    mru,
                    6,
                    raw_unaligned.as_ptr().add(31) as u64,
                    6,
                    raw_unaligned.as_mut_ptr().add(45) as u64,
                ),
                S_OK
            );
            assert_eq!(
                raw_unaligned
                    .as_ptr()
                    .add(45)
                    .cast::<i32>()
                    .read_unaligned(),
                0
            );
            assert_eq!(com_call_release(mru), 0);
        }
    }

    static CUSTOM_FN_CALLS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn first_byte_compare(a: *const u8, b: *const u8, cb: i32) -> i32 {
        CUSTOM_FN_CALLS.fetch_add(1, Ordering::Relaxed);
        if cb <= 0 || a.is_null() || b.is_null() {
            return 1;
        }
        if a.read() == b.read() {
            0
        } else {
            1
        }
    }

    struct ReentrantCompare {
        target_mru: *mut c_void,
        compare_calls: AtomicU32,
        reentered_slot: AtomicI32,
        dropped_flag: Arc<AtomicU32>,
    }

    unsafe extern "win64" fn test_cmp_qi(
        this: *mut ComObj<ReentrantCompare>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.read_unaligned() == IID_IUnknown {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn test_cmp_release(this: *mut ComObj<ReentrantCompare>) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let b = Box::from_raw(this);
            b.inner.dropped_flag.fetch_add(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn test_cmp_items(
        this: *mut ComObj<ReentrantCompare>,
        p1: *const u8,
        cb1: i32,
        p2: *const u8,
        cb2: i32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.compare_calls.fetch_add(1, Ordering::Relaxed);
        // Reenter the same CMruLongList via QueryInfo while FindData is executing!
        let mut s = 99u32;
        if query_info(inner.target_mru, 0, &mut s, null_mut()) == S_OK {
            inner.reentered_slot.store(s as i32, Ordering::Relaxed);
        }
        if cb1 == 4 && p1.read() == b'!' {
            assert_eq!(delete_at(inner.target_mru, 0), S_OK);
            return S_OK;
        }
        if cb1 == cb2 && cb1 > 0 && p1.read() == p2.read() {
            S_OK
        } else {
            1
        }
    }

    #[test]
    fn validated_callbacks_init_data2_and_reentry() {
        unsafe {
            let key = TestKeyGuard::new("callbacks");
            let mut mru: *mut c_void = null_mut();
            assert_eq!(
                CMruLongList_CreateInstance(null_mut(), &IID_IMRU_DATA_LIST2, &mut mru),
                S_OK
            );

            // Invalid callback pointer is rejected before opening registry key.
            assert_eq!(init_data(mru, 4, 0, HKCU, key.as_ptr(), 0x1234), E_POINTER);
            assert_eq!(
                init_data2(mru, 4, 0, HKCU, key.as_ptr(), 0x1234usize as *mut c_void),
                E_POINTER
            );

            // Valid pfnCompare via InitData.
            CUSTOM_FN_CALLS.store(0, Ordering::Relaxed);
            assert_eq!(
                init_data(
                    mru,
                    4,
                    0,
                    HKCU,
                    key.as_ptr(),
                    first_byte_compare as *const () as usize
                ),
                S_OK
            );
            let mut slot = 99u32;
            assert_eq!(add_data(mru, b"A111", &mut slot), S_OK);
            assert_eq!(slot, 0);
            let mut idx = -1i32;
            // Matches by first byte ('A').
            assert_eq!(find_data(mru, b"A999", &mut idx), S_OK);
            assert_eq!(idx, 0);
            assert!(CUSTOM_FN_CALLS.load(Ordering::Relaxed) >= 1);

            // Re-init via InitData2 with IMruDataCompare that reenters QueryInfo.
            static CMP_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
            let vtbl = register_vtable_once(&CMP_VTBL, || {
                [
                    test_cmp_qi as *const () as usize,
                    com_add_ref::<ReentrantCompare> as *const () as usize,
                    test_cmp_release as *const () as usize,
                    test_cmp_items as *const () as usize,
                ]
            });
            let dropped = Arc::new(AtomicU32::new(0));
            let cmp = ComObj::new(
                vtbl,
                ReentrantCompare {
                    target_mru: mru,
                    compare_calls: AtomicU32::new(0),
                    reentered_slot: AtomicI32::new(-1),
                    dropped_flag: Arc::clone(&dropped),
                },
            );
            assert_eq!(init_data2(mru, 4, 0, HKCU, key.as_ptr(), cmp.cast()), S_OK);
            // InitData2 retained its own reference (refs == 2).
            assert_eq!(com_call_add_ref(cmp.cast()), 3);
            assert_eq!(com_call_release(cmp.cast()), 2);

            let mut slot2 = 99u32;
            assert_eq!(add_data(mru, b"Z111", &mut slot2), S_OK);
            assert_eq!(find_data(mru, b"Z999", &mut idx), S_OK);
            assert_eq!(idx, 0);
            assert!(ComObj::inner(cmp).compare_calls.load(Ordering::Relaxed) >= 1);
            assert_eq!(
                ComObj::inner(cmp).reentered_slot.load(Ordering::Relaxed),
                slot2 as i32
            );

            let mut untouched = 42;
            assert_eq!(add_data(mru, b"!del", &mut untouched), E_FAIL);
            assert_eq!(untouched, 42);
            assert_eq!(query_info(mru, 0, &mut untouched, null_mut()), S_OK);
            assert_eq!(untouched, slot);
            assert_eq!(query_info(mru, 1, &mut untouched, null_mut()), E_FAIL);

            // Release caller's ref on cmp; still alive inside CMruLongList until mru is released.
            assert_eq!(com_call_release(cmp.cast()), 1);
            assert_eq!(dropped.load(Ordering::Acquire), 0);
            assert_eq!(com_call_release(mru), 0);
            assert_eq!(dropped.load(Ordering::Acquire), 1);
        }
    }
}
