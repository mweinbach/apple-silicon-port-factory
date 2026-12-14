//! Verified `windows.storage.dll` shell filter condition ordinals:
//! - `#818`: `SHCreateFilter` (RVA `0x323380` -> `CFilterCondition::s_CreateInstance` `0x18008fee4`)
//! - `#819`: `SHLoadFilterFromStream` (RVA `0x302d70`)
//!
//! Retail Win64 ABI, dual-vtable `CFilterCondition` COM layout, QITAB, and
//! `[MS-PROPSTORE]` `1SPS` + `VT_STREAM` (`0x42`) + `IUnknown_{Save,Load}KnownImplToStream`
//! persistence wire format verified read-only against Windows x64
//! `windows.storage.dll`, `Windows.Storage.pdb` (`storage1.map`), and `propsys.dll`.
//!
//! No invented serialization format or placeholder `ICondition` is used:
//! - `SHCreateFilter` retains the caller's real `ICondition` via `QueryInterface(IID_ICondition)`.
//! - `CFilterCondition::Save` persists the held `ICondition` via `IPersistStream::GetClassID`
//!   (validated against the retail 3-CLSID condition allowlist at `0x180636ea8`) and
//!   `IPersistStream::Save(pstm, TRUE)`, wrapped in the exact retail `InMemoryPropertyStore`
//!   `IPersistStream` (`u32 cbStorage` + `1SPS` `FMTID_UserDefinedProperties` bag with
//!   `Name`, optional `InFolder`, `Key:FMTID`, `Key:PID`, `Type`, `Condition`, optional `Filters`).
//! - `CFilterCondition::Load` / `SHLoadFilterFromStream` decodes that exact retail format
//!   and activates the persisted `ICondition` via `ole32::CoCreateInstance(clsid, NULL, 0x415,
//!   IID_ICondition)` + `IPersistStream::Load`.

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IPersist, IID_IUnknown};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::ole32::{self, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32;
use crate::misc::shlwapi;
use crate::misc::windows_storage::storage_conditions::{
    PropertyKey, IID_ICONDITION, IID_IOBJECT_ARRAY, IID_IOBJECT_COLLECTION,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    LPCWSTR, LPWSTR, S_FALSE, S_OK, TRUE, UINT, ULONG,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified retail COM GUIDs, constants, and bounds
// ---------------------------------------------------------------------------

/// `IID_IPersistStream` (`windows.storage.dll` `.rdata` `0x1806b1590`).
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");
/// `IID_IFilterCondition` (`windows.storage.dll` `.rdata` `0x1806b5c10`).
const IID_IFILTER_CONDITION: Guid = guid("fca2857d-1760-4ad3-8c63-c9b602fcbaea");
/// `FMTID_UserDefinedProperties` (`[MS-PROPSTORE]` named-property section, `propsys.dll` `0x1800c8818`).
const FMTID_USER_DEFINED_PROPERTIES: Guid = guid("d5cdd505-2e9c-101b-9397-08002b2cf9ae");

/// Retail 3-CLSID condition allowlist (`windows.storage.dll` `.rdata` `0x180636ea8`):
/// - `[0]` `0x1806be7b8`: `CLSID_LeafCondition`
/// - `[1]` `0x1806be7c8`: `CLSID_CompoundCondition`
/// - `[2]` `0x1806be7d8`: `CLSID_NotCondition`
const CLSID_LEAF_CONDITION: Guid = guid("52f15c89-5a17-48e1-bbcd-46a3f89c7cc2");
const CLSID_COMPOUND_CONDITION: Guid = guid("116f8d13-101e-4fa5-84d4-ff8279381935");
const CLSID_NOT_CONDITION: Guid = guid("8de9c74c-605a-4acd-bee3-2b222aa2d23d");
const KNOWN_CONDITION_CLSIDS: [Guid; 3] = [
    CLSID_LEAF_CONDITION,
    CLSID_COMPOUND_CONDITION,
    CLSID_NOT_CONDITION,
];

/// Retail `CLSCTX` passed to `CoCreateInstance` by `IUnknown_LoadKnownImplFromStream` (`0x1801b0ec1`):
/// `CLSCTX_INPROC_SERVER (0x1) | CLSCTX_LOCAL_SERVER (0x4) | CLSCTX_REMOTE_SERVER (0x10) | CLSCTX_NO_CODE_DOWNLOAD (0x400)`.
const LOAD_KNOWN_IMPL_CLSCTX: u32 = 0x415;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const HRESULT_INVALID_DATA: HRESULT = 0x8007_000Du32 as i32;

const FCNF_FILTERNAME: u32 = 0;
const FCNF_CLASSNAME: u32 = 1;

const SPS_VERSION: u32 = 0x5350_5331; // "1SPS"
const VT_I4: u32 = 3;
const VT_BSTR: u32 = 8;
const VT_UI4: u32 = 19;
const VT_LPWSTR: u32 = 31;
const VT_STREAM: u32 = 0x42;
const VT_STREAMED_OBJECT: u32 = 0x44;
const VT_CLSID: u32 = 0x48;

const PROPERTYKEY_SIZE: usize = 20;
const MAX_WIDE_INPUT: usize = 32_768;
const MAX_FILTER_STREAM_BYTES: usize = 16 * 1024 * 1024;
const MAX_CUMULATIVE_BYTES: usize = 32 * 1024 * 1024;
const STREAM_READ_CHUNK: usize = 64 * 1024;
const MAX_SUBFILTERS: usize = 1024;
const MAX_CUMULATIVE_FILTERS: usize = 256;
const MAX_CUMULATIVE_CALLBACKS: usize = 8192;
const MAX_CALLBACK_DEPTH: usize = 32;
const MAX_RELEASE_DEPTH: usize = MAX_CALLBACK_DEPTH + 16;
const MAX_STORE_SECTIONS: usize = 64;
const MAX_STORE_ENTRIES: usize = 128;

const _: () = assert!(size_of::<PropertyKey>() == PROPERTYKEY_SIZE);

/// Bounds recursive callback reentry and cumulative serialization/callback work
/// across a single top-level call (including nested serialized objects and DAGs).
#[derive(Clone, Copy)]
struct WorkState {
    depth: usize,
    objects: usize,
    bytes: usize,
    callbacks: usize,
}

impl WorkState {
    const ZERO: Self = Self {
        depth: 0,
        objects: 0,
        bytes: 0,
        callbacks: 0,
    };
}

thread_local! {
    static WORK: Cell<WorkState> = const { Cell::new(WorkState::ZERO) };
}

struct WorkGuard;

impl WorkGuard {
    fn enter() -> Option<Self> {
        WORK.with(|cell| {
            let mut st = cell.get();
            if st.depth == 0 {
                st = WorkState::ZERO;
            }
            if st.depth >= MAX_CALLBACK_DEPTH {
                return None;
            }
            st.depth += 1;
            cell.set(st);
            Some(Self)
        })
    }

    fn enter_release() -> Option<Self> {
        WORK.with(|cell| {
            let mut st = cell.get();
            if st.depth == 0 {
                st = WorkState::ZERO;
            }
            if st.depth >= MAX_RELEASE_DEPTH {
                return None;
            }
            st.depth += 1;
            cell.set(st);
            Some(Self)
        })
    }
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        WORK.with(|cell| {
            let mut st = cell.get();
            st.depth = st.depth.saturating_sub(1);
            if st.depth == 0 {
                st = WorkState::ZERO;
            }
            cell.set(st);
        });
    }
}

fn charge_filter_object() -> Result<(), ()> {
    WORK.with(|cell| {
        let mut st = cell.get();
        if st.depth == 0 {
            return Ok(());
        }
        let Some(next) = st.objects.checked_add(1) else {
            return Err(());
        };
        if next > MAX_CUMULATIVE_FILTERS {
            return Err(());
        }
        st.objects = next;
        cell.set(st);
        Ok(())
    })
}

fn charge_bytes(n: usize) -> Result<(), HRESULT> {
    if n > MAX_CUMULATIVE_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    WORK.with(|cell| {
        let mut st = cell.get();
        if st.depth == 0 {
            return Ok(());
        }
        let Some(next) = st.bytes.checked_add(n) else {
            return Err(E_OUTOFMEMORY);
        };
        if next > MAX_CUMULATIVE_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        st.bytes = next;
        cell.set(st);
        Ok(())
    })
}

fn charge_callback() -> Result<(), HRESULT> {
    WORK.with(|cell| {
        let mut st = cell.get();
        if st.depth == 0 {
            return Ok(());
        }
        let Some(next) = st.callbacks.checked_add(1) else {
            return Err(E_FAIL);
        };
        if next > MAX_CUMULATIVE_CALLBACKS {
            return Err(E_FAIL);
        }
        st.callbacks = next;
        cell.set(st);
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Private COM table & header/output aliasing guards
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FilterState {
    name: Option<Vec<u16>>,
    in_folder: Option<Vec<u16>>,
    pkey: PropertyKey,
    flags: u32,
    condition: Option<Arc<CheckedComPtr>>,
    subfilters: Vec<Arc<CheckedComPtr>>,
}

static FILTERS: LazyLock<PrivateComTable<Mutex<FilterState>, 2>> =
    LazyLock::new(|| PrivateComTable::new(4096));

#[inline]
unsafe fn valid_out<T>(out: *mut T) -> bool {
    let len = size_of::<T>();
    !out.is_null()
        && shell32::accessible(out.cast::<u8>(), len, true)
        && !FILTERS.overlaps_any(out as usize, len)
}

#[inline]
unsafe fn init_out_ptr(ppv: *mut *mut c_void) -> Result<(), HRESULT> {
    if !valid_out(ppv) {
        return Err(E_POINTER);
    }
    ppv.write_unaligned(null_mut());
    Ok(())
}

#[inline]
unsafe fn write_out_ptr_revalidated(ppv: *mut *mut c_void, value: CheckedComPtr) -> HRESULT {
    if !valid_out(ppv) {
        drop(value);
        return E_POINTER;
    }
    ppv.write_unaligned(value.into_raw());
    S_OK
}

#[inline]
unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() || !shell32::accessible(ptr.cast::<u8>(), 16, false) {
        return Err(E_INVALIDARG);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn read_propkey_checked(ptr: *const PropertyKey) -> Result<PropertyKey, HRESULT> {
    if ptr.is_null() || !shell32::accessible(ptr.cast::<u8>(), PROPERTYKEY_SIZE, false) {
        return Err(E_INVALIDARG);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_wide_checked(ptr: LPCWSTR) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let units = shell32::checked_units(ptr, MAX_WIDE_INPUT + 1).map_err(|_| E_INVALIDARG)?;
    if units.len() > MAX_WIDE_INPUT {
        return Err(E_INVALIDARG);
    }
    Ok(units)
}

unsafe fn alloc_cotask_wide(units: &[u16]) -> Result<LPWSTR, HRESULT> {
    let bytes = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(bytes) as LPWSTR;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr(), mem, units.len());
    }
    mem.add(units.len()).write_unaligned(0);
    Ok(mem)
}

unsafe fn call_com_slot_checked(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
) -> HRESULT {
    if let Err(hr) = charge_callback() {
        return hr;
    }
    let target = match checked_com_method(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    crate::call_guest8(target, obj as u64, a1, a2, a3, 0, 0, 0, 0) as u32 as HRESULT
}

unsafe fn release_checked(obj: *mut c_void) {
    let Some(_guard) = WorkGuard::enter_release() else {
        return;
    };
    if let Ok(target) = checked_com_method(obj, 2) {
        let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn qi_checked(
    obj: *mut c_void,
    iid: &Guid,
    required_slots: &[usize],
) -> Result<CheckedComPtr, HRESULT> {
    let mut out: *mut c_void = null_mut();
    let hr = call_com_slot_checked(
        obj,
        0,
        (iid as *const Guid) as u64,
        (&raw mut out) as u64,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    CheckedComPtr::adopt(out, required_slots)
}

/// Owned guest/native COM pointer whose `IUnknown` / required vtable slots are
/// validated via `combase::interface::method` at adoption and re-validated on drop.
/// Non-`Clone` by design so taking snapshots under a `Mutex` uses `Arc::clone`
/// and never invokes guest `AddRef` while holding a lock.
struct CheckedComPtr(*mut c_void);

unsafe impl Send for CheckedComPtr {}
unsafe impl Sync for CheckedComPtr {}

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_FAIL);
        }
        checked_com_method(raw, 2)?;
        let owned = Self(raw);
        for &slot in required_slots {
            checked_com_method(owned.0, slot)?;
        }
        Ok(owned)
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

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let p = self.0;
            self.0 = null_mut();
            unsafe { release_checked(p) };
        }
    }
}

// ---------------------------------------------------------------------------
// Checked IStream helpers (guest or native IStream)
// ---------------------------------------------------------------------------

unsafe fn stream_read_exact_uncharged(
    pstm: *mut c_void,
    mut buf: &mut [u8],
) -> Result<(), HRESULT> {
    while !buf.is_empty() {
        let want = buf.len().min(STREAM_READ_CHUNK) as u32;
        let mut got: u32 = 0;
        let hr = call_com_slot_checked(
            pstm,
            3, // ISequentialStream::Read
            buf.as_mut_ptr() as u64,
            u64::from(want),
            (&raw mut got) as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        if got == 0 || got > want {
            return Err(E_FAIL);
        }
        if got != want && hr == S_FALSE {
            return Err(E_FAIL);
        }
        buf = &mut buf[got as usize..];
    }
    Ok(())
}

unsafe fn stream_read_exact(pstm: *mut c_void, buf: &mut [u8]) -> Result<(), HRESULT> {
    charge_bytes(buf.len())?;
    stream_read_exact_uncharged(pstm, buf)
}

unsafe fn stream_read_bounded_vec(pstm: *mut c_void, len: usize) -> Result<Vec<u8>, HRESULT> {
    if len > MAX_FILTER_STREAM_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    charge_bytes(len)?;
    let mut out = Vec::new();
    while out.len() < len {
        let step = (len - out.len()).min(STREAM_READ_CHUNK);
        if out.try_reserve(step).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        let start = out.len();
        out.resize(start + step, 0);
        stream_read_exact_uncharged(pstm, &mut out[start..])?;
    }
    Ok(out)
}

unsafe fn stream_write_exact(pstm: *mut c_void, mut buf: &[u8]) -> Result<(), HRESULT> {
    while !buf.is_empty() {
        let want = buf.len().min(STREAM_READ_CHUNK) as u32;
        let mut written: u32 = 0;
        let hr = call_com_slot_checked(
            pstm,
            4, // ISequentialStream::Write
            buf.as_ptr() as u64,
            u64::from(want),
            (&raw mut written) as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        if written != want {
            return Err(E_FAIL);
        }
        buf = &buf[written as usize..];
    }
    Ok(())
}

unsafe fn stream_reset(pstm: *mut c_void) -> Result<(), HRESULT> {
    let hr = call_com_slot_checked(pstm, 5, 0, 0, 0); // IStream::Seek(0, STREAM_SEEK_SET, NULL)
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn stream_size_checked(pstm: *mut c_void) -> Result<usize, HRESULT> {
    // Win64 STATSTG is 80 bytes; cbSize is at offset 16 (u64 index 2).
    // Matches retail propsys.dll 0x18003c4e9 (Stat(&statstg, STATFLAG_NONAME = 1)).
    let mut stat = [0u64; 10];
    let hr = call_com_slot_checked(pstm, 12, stat.as_mut_ptr() as u64, 1, 0);
    if hr < 0 {
        return Err(hr);
    }
    let cb_size = stat[2];
    if cb_size > MAX_FILTER_STREAM_BYTES as u64 {
        return Err(E_OUTOFMEMORY);
    }
    Ok(cb_size as usize)
}

unsafe fn stream_read_all_from_start(pstm: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    let cb_size = stream_size_checked(pstm)?;
    stream_reset(pstm)?;
    stream_read_bounded_vec(pstm, cb_size)
}

// ---------------------------------------------------------------------------
// Retail IUnknown_SaveKnownImplToStream (0x1800b4e68) &
// LoadConditionFromStream / IUnknown_LoadKnownImplFromStream (0x1801af914 / 0x1801b0e20)
// ---------------------------------------------------------------------------

unsafe fn save_condition_to_stream(pstm: *mut c_void, cond: &CheckedComPtr) -> Result<(), HRESULT> {
    let persist = qi_checked(cond.as_ptr(), &IID_IPERSIST_STREAM, &[0, 1, 2, 3, 6])?;
    let mut clsid = Guid::ZERO;
    let hr = call_com_slot_checked(
        persist.as_ptr(),
        3, // IPersist::GetClassID
        (&raw mut clsid) as u64,
        0,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    if !KNOWN_CONDITION_CLSIDS.contains(&clsid) {
        return Err(E_INVALIDARG);
    }
    stream_write_exact(pstm, &clsid.to_bytes())?;
    let hr = call_com_slot_checked(
        persist.as_ptr(),
        6, // IPersistStream::Save(pstm, TRUE) — retail 0x1800b4f24 passes fClearDirty=1
        pstm as u64,
        TRUE as u64,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    Ok(())
}

unsafe fn load_condition_from_stream(
    pstm: *mut c_void,
    riid: &Guid,
) -> Result<CheckedComPtr, HRESULT> {
    let mut clsid_bytes = [0u8; 16];
    stream_read_exact(pstm, &mut clsid_bytes)?;
    let clsid = Guid::from_bytes(clsid_bytes);
    if !KNOWN_CONDITION_CLSIDS.contains(&clsid) {
        return Err(E_INVALIDARG);
    }
    charge_callback()?;
    let mut created_raw: *mut c_void = null_mut();
    let hr = ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        LOAD_KNOWN_IMPL_CLSCTX,
        IID_ICONDITION.to_bytes().as_ptr(),
        &mut created_raw,
    );
    if hr < 0 {
        return Err(hr);
    }
    let created = CheckedComPtr::adopt(created_raw, &[0, 1, 2])?;
    let persist = qi_checked(created.as_ptr(), &IID_IPERSIST_STREAM, &[0, 1, 2, 5])?;
    let hr = call_com_slot_checked(
        persist.as_ptr(),
        5, // IPersistStream::Load
        pstm as u64,
        0,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    let cond = qi_checked(persist.as_ptr(), &IID_ICONDITION, &[0, 1, 2])?;
    drop(persist);
    drop(created);
    if *riid == IID_ICONDITION {
        Ok(cond)
    } else {
        qi_checked(cond.as_ptr(), riid, &[0, 1, 2])
    }
}

// ---------------------------------------------------------------------------
// Retail [MS-PROPSTORE] 1SPS + VT_STREAM (0x42) encoder / decoder
// Verified byte-for-byte against windows.storage.dll (0x1803de150 / 0x1803cc780)
// and propsys.dll (0x18003ba20 / 0x18003c014 / 0x18003c3c0 / 0x18001c6a8).
// ---------------------------------------------------------------------------

fn format_guid_braces(g: &Guid) -> Vec<u16> {
    let s = format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    );
    s.encode_utf16().collect()
}

fn hex_val(u: u16) -> Option<u8> {
    match u {
        0x30..=0x39 => Some((u - 0x30) as u8),
        0x41..=0x46 => Some((u - 0x41 + 10) as u8),
        0x61..=0x66 => Some((u - 0x61 + 10) as u8),
        _ => None,
    }
}

fn parse_hex_u32(units: &[u16]) -> Option<u32> {
    let mut v = 0u32;
    for &u in units {
        v = (v << 4) | u32::from(hex_val(u)?);
    }
    Some(v)
}

fn parse_guid_braces(units: &[u16]) -> Option<Guid> {
    // Retail StringFromGUID2 / GUIDFromStringW format:
    // "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}" (38 UTF-16 code units).
    if units.len() != 38
        || units[0] != b'{' as u16
        || units[9] != b'-' as u16
        || units[14] != b'-' as u16
        || units[19] != b'-' as u16
        || units[24] != b'-' as u16
        || units[37] != b'}' as u16
    {
        return None;
    }
    let d1 = parse_hex_u32(&units[1..9])?;
    let d2 = parse_hex_u32(&units[10..14])? as u16;
    let d3 = parse_hex_u32(&units[15..19])? as u16;
    let mut d4 = [0u8; 8];
    d4[0] = (hex_val(units[20])? << 4) | hex_val(units[21])?;
    d4[1] = (hex_val(units[22])? << 4) | hex_val(units[23])?;
    for i in 0..6 {
        let base = 25 + i * 2;
        d4[2 + i] = (hex_val(units[base])? << 4) | hex_val(units[base + 1])?;
    }
    Some(Guid::new(d1, d2, d3, d4))
}

fn push_pad4(out: &mut Vec<u8>, len: usize) {
    let pad = (4 - (len % 4)) % 4;
    out.extend_from_slice(&[0u8; 3][..pad]);
}

fn push_named_entry(
    out: &mut Vec<u8>,
    name: &str,
    encode_val: impl FnOnce(&mut Vec<u8>),
) -> Result<(), HRESULT> {
    let start = out.len();
    out.extend_from_slice(&0u32.to_le_bytes()); // ValueSize placeholder
    let name_units: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let name_bytes = u32::try_from(name_units.len() * 2).map_err(|_| E_OUTOFMEMORY)?;
    out.extend_from_slice(&name_bytes.to_le_bytes());
    out.push(0); // Reserved = 0 ([MS-PROPSTORE] §2.3.1)
    for u in name_units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    encode_val(out);
    let total = u32::try_from(out.len() - start).map_err(|_| E_OUTOFMEMORY)?;
    out[start..start + 4].copy_from_slice(&total.to_le_bytes());
    Ok(())
}

fn encode_vt_bstr(out: &mut Vec<u8>, units: &[u16]) {
    out.extend_from_slice(&VT_BSTR.to_le_bytes());
    let cb = ((units.len() + 1) * 2) as u32;
    out.extend_from_slice(&cb.to_le_bytes());
    for &u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    push_pad4(out, cb as usize);
}

fn encode_vt_ui4(out: &mut Vec<u8>, val: u32) {
    out.extend_from_slice(&VT_UI4.to_le_bytes());
    out.extend_from_slice(&val.to_le_bytes());
}

/// Retail `propsys.dll` `VT_STREAM` (`0x42`) serialization (`0x18003c049`, `0x18003c3c0`,
/// `0x18003cfc9`):
/// - `u32 0x42` (`VT_STREAM`)
/// - `IndirectPropertyName` (`CodePageString` under `CP_WINUNICODE = 1200`):
///   `u32 30` + UTF-16LE `"prop4294967295\0"` (30 bytes) + 2 zero pad bytes
/// - `u32 cb_stream` + raw stream bytes + 0..3 zero pad bytes
fn encode_vt_stream(out: &mut Vec<u8>, stream_bytes: &[u8]) {
    out.extend_from_slice(&VT_STREAM.to_le_bytes());
    let indirect: Vec<u16> = "prop4294967295\0".encode_utf16().collect();
    let indirect_cb = (indirect.len() * 2) as u32;
    out.extend_from_slice(&indirect_cb.to_le_bytes());
    for u in indirect {
        out.extend_from_slice(&u.to_le_bytes());
    }
    push_pad4(out, indirect_cb as usize);
    out.extend_from_slice(&(stream_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(stream_bytes);
    push_pad4(out, stream_bytes.len());
}

fn encode_filter_property_store(
    name: &[u16],
    in_folder: Option<&[u16]>,
    pkey: &PropertyKey,
    flags: u32,
    cond_bytes: &[u8],
    filters_bytes: Option<&[u8]>,
) -> Result<Vec<u8>, HRESULT> {
    let mut store = Vec::new();
    let sec_start = store.len();
    store.extend_from_slice(&0u32.to_le_bytes()); // StorageSize placeholder
    store.extend_from_slice(&SPS_VERSION.to_le_bytes());
    store.extend_from_slice(&FMTID_USER_DEFINED_PROPERTIES.to_bytes());

    // Exact retail CFilterCondition::Save write order (0x1803de19f..0x1803de359):
    // Name, [InFolder], Key:FMTID, Key:PID, Type, Condition, [Filters].
    push_named_entry(&mut store, "Name", |o| encode_vt_bstr(o, name))?;
    if let Some(folder) = in_folder {
        push_named_entry(&mut store, "InFolder", |o| encode_vt_bstr(o, folder))?;
    }
    let fmtid_str = format_guid_braces(&pkey.fmtid);
    push_named_entry(&mut store, "Key:FMTID", |o| encode_vt_bstr(o, &fmtid_str))?;
    push_named_entry(&mut store, "Key:PID", |o| encode_vt_ui4(o, pkey.pid))?;
    push_named_entry(&mut store, "Type", |o| encode_vt_ui4(o, flags))?;
    push_named_entry(&mut store, "Condition", |o| encode_vt_stream(o, cond_bytes))?;
    if let Some(fbytes) = filters_bytes {
        push_named_entry(&mut store, "Filters", |o| encode_vt_stream(o, fbytes))?;
    }

    // Section terminator and store terminator.
    store.extend_from_slice(&0u32.to_le_bytes());
    let sec_len = u32::try_from(store.len() - sec_start).map_err(|_| E_OUTOFMEMORY)?;
    store[sec_start..sec_start + 4].copy_from_slice(&sec_len.to_le_bytes());
    store.extend_from_slice(&0u32.to_le_bytes());

    if store.len() > MAX_FILTER_STREAM_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    charge_bytes(store.len())?;
    Ok(store)
}

struct SliceReader<'a>(&'a [u8]);

impl<'a> SliceReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], HRESULT> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(HRESULT_INVALID_DATA)?;
        self.0 = tail;
        Ok(head)
    }

    fn u32_le(&mut self) -> Result<u32, HRESULT> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn record(&mut self) -> Result<Option<Self>, HRESULT> {
        let sz = self.u32_le()?;
        if sz == 0 {
            if !self.0.is_empty() {
                return Err(HRESULT_INVALID_DATA);
            }
            return Ok(None);
        }
        let body_len = sz.checked_sub(4).ok_or(HRESULT_INVALID_DATA)? as usize;
        Ok(Some(Self(self.take(body_len)?)))
    }
}

fn decode_string_propval(raw: &[u8]) -> Result<Vec<u16>, HRESULT> {
    let mut r = SliceReader(raw);
    let vt = r.u32_le()?;
    match vt {
        VT_BSTR => {
            let cb = r.u32_le()? as usize;
            if cb == 0 {
                if !r.0.is_empty() {
                    return Err(HRESULT_INVALID_DATA);
                }
                return Ok(Vec::new());
            }
            if cb % 2 != 0 || cb < 2 || cb > (MAX_WIDE_INPUT + 1) * 2 {
                return Err(HRESULT_INVALID_DATA);
            }
            let bytes = r.take(cb)?;
            let pad = (4 - (cb % 4)) % 4;
            let _ = r.take(pad)?;
            if !r.0.is_empty() || !bytes.ends_with(&[0, 0]) {
                return Err(HRESULT_INVALID_DATA);
            }
            let units: Vec<u16> = bytes[..cb - 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Ok(units)
        }
        VT_LPWSTR => {
            let cch = r.u32_le()? as usize;
            if cch == 0 {
                if !r.0.is_empty() {
                    return Err(HRESULT_INVALID_DATA);
                }
                return Ok(Vec::new());
            }
            if cch > MAX_WIDE_INPUT + 1 {
                return Err(HRESULT_INVALID_DATA);
            }
            let cb = cch.checked_mul(2).ok_or(HRESULT_INVALID_DATA)?;
            let bytes = r.take(cb)?;
            let pad = (4 - (cb % 4)) % 4;
            let _ = r.take(pad)?;
            if !r.0.is_empty() || !bytes.ends_with(&[0, 0]) {
                return Err(HRESULT_INVALID_DATA);
            }
            let units: Vec<u16> = bytes[..cb - 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Ok(units)
        }
        _ => Err(E_FAIL),
    }
}

fn decode_u32_propval(raw: &[u8]) -> Result<u32, HRESULT> {
    let mut r = SliceReader(raw);
    let vt = r.u32_le()?;
    if vt != VT_UI4 && vt != VT_I4 {
        return Err(E_FAIL);
    }
    let val = r.u32_le()?;
    if !r.0.is_empty() {
        return Err(HRESULT_INVALID_DATA);
    }
    Ok(val)
}

fn decode_guid_propval(raw: &[u8]) -> Result<Guid, HRESULT> {
    let mut r = SliceReader(raw);
    let vt = r.u32_le()?;
    if vt == VT_CLSID {
        let b = r.take(16)?;
        if !r.0.is_empty() {
            return Err(HRESULT_INVALID_DATA);
        }
        return Ok(Guid::from_bytes(b.try_into().unwrap()));
    }
    let units = decode_string_propval(raw)?;
    parse_guid_braces(&units).ok_or(E_FAIL)
}

fn decode_stream_propval(raw: &[u8]) -> Result<&[u8], HRESULT> {
    let mut r = SliceReader(raw);
    let vt = r.u32_le()?;
    if vt != VT_STREAM && vt != VT_STREAMED_OBJECT {
        return Err(E_FAIL);
    }
    // Retail IndirectPropertyName (CodePageString under CP_WINUNICODE=1200):
    // byte-length prefix (even, NUL-terminated) padded to 4 bytes.
    let cb_name = r.u32_le()? as usize;
    if cb_name > 0 {
        if cb_name % 2 != 0 || cb_name < 2 || cb_name > (MAX_WIDE_INPUT + 1) * 2 {
            return Err(HRESULT_INVALID_DATA);
        }
        let name_bytes = r.take(cb_name)?;
        if !name_bytes.ends_with(&[0, 0]) {
            return Err(HRESULT_INVALID_DATA);
        }
        let pad = (4 - (cb_name % 4)) % 4;
        let _ = r.take(pad)?;
    }
    let cb_stream = r.u32_le()? as usize;
    if cb_stream > MAX_FILTER_STREAM_BYTES {
        return Err(HRESULT_INVALID_DATA);
    }
    let payload = r.take(cb_stream)?;
    let pad = (4 - (cb_stream % 4)) % 4;
    if !r.0.is_empty() {
        let trailing = r.take(pad)?;
        if trailing.iter().any(|&b| b != 0) || !r.0.is_empty() {
            return Err(HRESULT_INVALID_DATA);
        }
    }
    Ok(payload)
}

struct DecodedFilterBag<'a> {
    name: Vec<u16>,
    in_folder: Option<Vec<u16>>,
    pkey: PropertyKey,
    flags: u32,
    cond_bytes: &'a [u8],
    filters_bytes: Option<&'a [u8]>,
}

fn decode_filter_property_store(bytes: &[u8]) -> Result<DecodedFilterBag<'_>, HRESULT> {
    let mut store = SliceReader(bytes);
    let mut seen_formats = HashSet::new();

    let mut raw_name: Option<&[u8]> = None;
    let mut raw_in_folder: Option<&[u8]> = None;
    let mut raw_type: Option<&[u8]> = None;
    let mut raw_fmtid: Option<&[u8]> = None;
    let mut raw_pid: Option<&[u8]> = None;
    let mut raw_cond: Option<&[u8]> = None;
    let mut raw_filters: Option<&[u8]> = None;

    let mut section_count = 0usize;
    while let Some(mut section) = store.record()? {
        section_count += 1;
        if section_count > MAX_STORE_SECTIONS {
            return Err(HRESULT_INVALID_DATA);
        }
        if section.u32_le()? != SPS_VERSION {
            return Err(HRESULT_INVALID_DATA);
        }
        let fmtid = Guid::from_bytes(section.take(16)?.try_into().unwrap());
        if !seen_formats.insert(fmtid) {
            return Err(HRESULT_INVALID_DATA);
        }
        let mut seen_names = HashSet::new();
        let mut seen_pids = HashSet::new();
        let mut entry_count = 0usize;
        while let Some(mut entry) = section.record()? {
            entry_count += 1;
            if entry_count > MAX_STORE_ENTRIES {
                return Err(HRESULT_INVALID_DATA);
            }
            let id_or_name_cb = entry.u32_le()?;
            if entry.take(1)? != [0] {
                return Err(HRESULT_INVALID_DATA);
            }
            if fmtid != FMTID_USER_DEFINED_PROPERTIES {
                if !seen_pids.insert(id_or_name_cb) || entry.0.len() < 4 {
                    return Err(HRESULT_INVALID_DATA);
                }
                continue;
            }
            let name_cb = id_or_name_cb as usize;
            if name_cb < 2 || name_cb % 2 != 0 || name_cb > (MAX_WIDE_INPUT + 1) * 2 {
                return Err(HRESULT_INVALID_DATA);
            }
            let name_bytes = entry.take(name_cb)?;
            if !name_bytes.ends_with(&[0, 0]) || entry.0.len() < 4 {
                return Err(HRESULT_INVALID_DATA);
            }
            let name_units: Vec<u16> = name_bytes[..name_cb - 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            if name_units.contains(&0) {
                return Err(HRESULT_INVALID_DATA);
            }
            let name_str = String::from_utf16(&name_units).map_err(|_| HRESULT_INVALID_DATA)?;
            let folded = name_str.to_ascii_lowercase();
            if !seen_names.insert(folded.clone()) {
                return Err(HRESULT_INVALID_DATA);
            }
            match folded.as_str() {
                "name" => raw_name = Some(entry.0),
                "infolder" => raw_in_folder = Some(entry.0),
                "type" => raw_type = Some(entry.0),
                "key:fmtid" => raw_fmtid = Some(entry.0),
                "key:pid" => raw_pid = Some(entry.0),
                "condition" => raw_cond = Some(entry.0),
                "filters" => raw_filters = Some(entry.0),
                _ => {}
            }
        }
    }

    // Retail CFilterCondition::Load order (0x1803cc7fe..0x1803cc900):
    // 1. Name (required), 2. InFolder (optional, error ignored),
    // 3. Type (required), 4. Key (Key:FMTID + Key:PID, required),
    // 5. Condition (required), 6. Filters (optional).
    let name = decode_string_propval(raw_name.ok_or(E_FAIL)?)?;
    let in_folder = raw_in_folder.and_then(|raw| decode_string_propval(raw).ok());
    let flags = decode_u32_propval(raw_type.ok_or(E_FAIL)?)?;
    let fmtid = decode_guid_propval(raw_fmtid.ok_or(E_FAIL)?)?;
    let pid = decode_u32_propval(raw_pid.ok_or(E_FAIL)?)?;
    let cond_bytes = decode_stream_propval(raw_cond.ok_or(E_FAIL)?)?;
    let filters_bytes = match raw_filters {
        Some(raw) => Some(decode_stream_propval(raw)?),
        None => None,
    };

    Ok(DecodedFilterBag {
        name,
        in_folder,
        pkey: PropertyKey { fmtid, pid },
        flags,
        cond_bytes,
        filters_bytes,
    })
}

// ---------------------------------------------------------------------------
// Verified dual-vtable CFilterCondition COM object (PrivateComTable<T, 2>)
//   offset 0x00: vtbl_filter     (IFilterCondition : IPersistStream : IPersist : IUnknown, 12 slots)
//   offset 0x08: vtbl_collection (IObjectCollection : IObjectArray : IUnknown, 9 slots)
// ---------------------------------------------------------------------------

static FILTER_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
static COLLECTION_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

fn filter_vtbl() -> *const usize {
    register_vtable_once(&FILTER_VTBL, || {
        [
            filter_qi as *const () as usize,
            filter_add_ref as *const () as usize,
            filter_release as *const () as usize,
            filter_get_class_id as *const () as usize,
            filter_is_dirty as *const () as usize,
            filter_load as *const () as usize,
            filter_save as *const () as usize,
            filter_get_size_max as *const () as usize,
            filter_get_filter_name as *const () as usize,
            filter_get_type_flags as *const () as usize,
            filter_get_property_key as *const () as usize,
            filter_get_condition as *const () as usize,
        ]
    })
}

fn collection_vtbl() -> *const usize {
    register_vtable_once(&COLLECTION_VTBL, || {
        [
            coll_qi as *const () as usize,
            coll_add_ref as *const () as usize,
            coll_release as *const () as usize,
            coll_get_count as *const () as usize,
            coll_get_at as *const () as usize,
            coll_add_object as *const () as usize,
            coll_add_from_array as *const () as usize,
            coll_remove_object_at as *const () as usize,
            coll_clear as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn pin_filter(this: *mut c_void) -> Option<Arc<Mutex<FilterState>>> {
    FILTERS.pin(this)
}

#[inline]
fn base_from_collection(this: *mut c_void) -> Option<*mut c_void> {
    let addr = (this as usize).checked_sub(size_of::<usize>())?;
    if addr == 0 {
        return None;
    }
    Some(addr as *mut c_void)
}

#[inline]
unsafe fn pin_collection(this: *mut c_void) -> Option<(*mut c_void, Arc<Mutex<FilterState>>)> {
    let base = base_from_collection(this)?;
    let state = FILTERS.pin(base)?;
    Some((base, state))
}

unsafe fn qi_obj(base: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_res = read_guid_checked(riid);
    ppv.write_unaligned(null_mut());
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    // Retail QITAB at 0x180626180:
    //   IID_IUnknown / IID_IPersist / IID_IPersistStream / IID_IFilterCondition -> offset 0
    //   IID_IObjectArray / IID_IObjectCollection -> offset +8
    let iface = if iid == IID_IUnknown
        || iid == IID_IPersist
        || iid == IID_IPERSIST_STREAM
        || iid == IID_IFILTER_CONDITION
    {
        base
    } else if iid == IID_IOBJECT_ARRAY || iid == IID_IOBJECT_COLLECTION {
        base.byte_add(size_of::<usize>())
    } else {
        return E_NOINTERFACE;
    };
    if FILTERS.add_ref(base) == 0 {
        return E_POINTER;
    }
    if !valid_out(ppv) {
        let (_, retired) = FILTERS.release(base);
        drop(retired);
        return E_POINTER;
    }
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn load_filter_into(obj: &Arc<Mutex<FilterState>>, pstm: *mut c_void) -> HRESULT {
    let Some(_work) = WorkGuard::enter() else {
        return HRESULT_INVALID_DATA;
    };
    if charge_filter_object().is_err() {
        return HRESULT_INVALID_DATA;
    }
    // Retail 0x1803cc7a1..0x1803cc7bc: reject Load on already-initialized filter with E_UNEXPECTED.
    {
        let guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        if guard.name.is_some() || guard.condition.is_some() {
            return E_UNEXPECTED;
        }
    }
    if pstm.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = checked_com_method(pstm, 3) {
        return hr;
    }

    // Retail CMemoryPropertyStore::IPersistStream::Load framing (propsys.dll 0x18005570f):
    // 4-byte cbStorage followed by 1SPS Serialized Property Store payload.
    let mut len_buf = [0u8; 4];
    if let Err(hr) = stream_read_exact(pstm, &mut len_buf) {
        return hr;
    }
    let cb_storage = u32::from_le_bytes(len_buf) as usize;
    if cb_storage == 0 {
        return E_FAIL;
    }
    let store_bytes = match stream_read_bounded_vec(pstm, cb_storage) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let decoded = match decode_filter_property_store(&store_bytes) {
        Ok(d) => d,
        Err(hr) => return hr,
    };

    // Deserialize embedded Condition stream via retail LoadConditionFromStream.
    if let Err(hr) = charge_bytes(decoded.cond_bytes.len()) {
        return hr;
    }
    let cond_stm_raw =
        shlwapi::SHCreateMemStream(decoded.cond_bytes.as_ptr(), decoded.cond_bytes.len() as u32);
    if cond_stm_raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let cond_stm = match CheckedComPtr::adopt(cond_stm_raw, &[0, 1, 2, 3]) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let loaded_cond = match load_condition_from_stream(cond_stm.as_ptr(), &IID_ICONDITION) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    drop(cond_stm);

    // Deserialize optional Filters subfilter stream (u32 count + count serialized filters).
    let mut loaded_subs: Vec<Arc<CheckedComPtr>> = Vec::new();
    if let Some(fbytes) = decoded.filters_bytes {
        if let Err(hr) = charge_bytes(fbytes.len()) {
            return hr;
        }
        let sub_stm_raw = shlwapi::SHCreateMemStream(fbytes.as_ptr(), fbytes.len() as u32);
        if sub_stm_raw.is_null() {
            return E_OUTOFMEMORY;
        }
        let sub_stm = match CheckedComPtr::adopt(sub_stm_raw, &[0, 1, 2, 3]) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mut cnt_buf = [0u8; 4];
        if let Err(hr) = stream_read_exact(sub_stm.as_ptr(), &mut cnt_buf) {
            return hr;
        }
        let count = u32::from_le_bytes(cnt_buf) as usize;
        if count > MAX_SUBFILTERS || count > MAX_CUMULATIVE_FILTERS {
            return HRESULT_INVALID_DATA;
        }
        if loaded_subs.try_reserve(count).is_err() {
            return E_OUTOFMEMORY;
        }
        for _ in 0..count {
            let mut sub_raw: *mut c_void = null_mut();
            let hr =
                sh_load_filter_from_stream(sub_stm.as_ptr(), &IID_IFILTER_CONDITION, &mut sub_raw);
            if hr < 0 {
                return hr;
            }
            let sub = match CheckedComPtr::adopt(sub_raw, &[0, 1, 2]) {
                Ok(s) => s,
                Err(hr) => return hr,
            };
            loaded_subs.push(Arc::new(sub));
        }
    }

    // Commit atomically, re-checking that no reentrant Load populated this object.
    // Move any replaced or rejected COM pointers out before dropping outside the lock.
    let mut loaded_cond = Some(Arc::new(loaded_cond));
    let rejected = {
        let mut guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        if guard.name.is_some() || guard.condition.is_some() {
            true
        } else {
            guard.name = Some(decoded.name);
            guard.in_folder = decoded.in_folder;
            guard.pkey = decoded.pkey;
            guard.flags = decoded.flags;
            guard.condition = loaded_cond.take();
            std::mem::swap(&mut guard.subfilters, &mut loaded_subs);
            false
        }
    };
    drop(loaded_subs);
    drop(loaded_cond);
    if rejected {
        return E_UNEXPECTED;
    }
    S_OK
}

// --- Primary vtable (IFilterCondition / IPersistStream / IPersist / IUnknown) ---

unsafe extern "win64" fn filter_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(_pin) = pin_filter(this) else {
        let _ = init_out_ptr(ppv);
        return E_POINTER;
    };
    qi_obj(this, riid, ppv)
}

unsafe extern "win64" fn filter_add_ref(this: *mut c_void) -> ULONG {
    let Some(_pin) = pin_filter(this) else {
        return 0;
    };
    FILTERS.add_ref(this)
}

unsafe extern "win64" fn filter_release(this: *mut c_void) -> ULONG {
    let Some(pin) = pin_filter(this) else {
        return 0;
    };
    let (refs, retired) = FILTERS.release(this);
    drop(retired);
    drop(pin);
    refs
}

/// Retail `0x180339440`: returns `E_NOTIMPL`.
unsafe extern "win64" fn filter_get_class_id(this: *mut c_void, _p_class_id: *mut Guid) -> HRESULT {
    let Some(_pin) = pin_filter(this) else {
        return E_POINTER;
    };
    E_NOTIMPL
}

/// Retail `0x1802a3dd0`: returns `S_FALSE` (`1`).
unsafe extern "win64" fn filter_is_dirty(this: *mut c_void) -> HRESULT {
    let Some(_pin) = pin_filter(this) else {
        return E_POINTER;
    };
    S_FALSE
}

/// Retail `0x180339440`: returns `E_NOTIMPL`.
unsafe extern "win64" fn filter_get_size_max(this: *mut c_void, _pcb_size: *mut u64) -> HRESULT {
    let Some(_pin) = pin_filter(this) else {
        return E_POINTER;
    };
    E_NOTIMPL
}

/// Retail `CFilterCondition::Load` (`0x1803cc780`).
unsafe extern "win64" fn filter_load(this: *mut c_void, pstm: *mut c_void) -> HRESULT {
    let Some(obj) = pin_filter(this) else {
        return E_POINTER;
    };
    load_filter_into(&obj, pstm)
}

/// Retail `CFilterCondition::Save` (`0x1803de150`).
unsafe extern "win64" fn filter_save(
    this: *mut c_void,
    pstm: *mut c_void,
    f_clear_dirty: BOOL,
) -> HRESULT {
    let Some(obj) = pin_filter(this) else {
        return E_POINTER;
    };
    if pstm.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = checked_com_method(pstm, 4) {
        return hr;
    }
    let Some(_work) = WorkGuard::enter() else {
        return E_FAIL;
    };
    if charge_filter_object().is_err() {
        return E_FAIL;
    }

    // Snapshot state under the lock using Arc::clone (zero guest COM calls under lock).
    let (name, in_folder, pkey, flags, cond, subs) = {
        let guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref name) = guard.name else {
            return E_UNEXPECTED;
        };
        let Some(ref cond) = guard.condition else {
            return E_UNEXPECTED;
        };
        (
            name.clone(),
            guard.in_folder.clone(),
            guard.pkey,
            guard.flags,
            Arc::clone(cond),
            guard.subfilters.clone(),
        )
    };

    // Persist Condition into a temporary SHCreateMemStream via retail allowlisted CLSID prefix.
    let cond_stm_raw = shlwapi::SHCreateMemStream(null(), 0);
    if cond_stm_raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let cond_stm = match CheckedComPtr::adopt(cond_stm_raw, &[0, 1, 2, 3, 4, 5, 12]) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Err(hr) = save_condition_to_stream(cond_stm.as_ptr(), &cond) {
        return hr;
    }
    let cond_bytes = match stream_read_all_from_start(cond_stm.as_ptr()) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    drop(cond_stm);

    // Persist optional Filters subfilter list when non-empty (retail 0x1803de2c9).
    let filters_bytes = if !subs.is_empty() {
        let fstm_raw = shlwapi::SHCreateMemStream(null(), 0);
        if fstm_raw.is_null() {
            return E_OUTOFMEMORY;
        }
        let fstm = match CheckedComPtr::adopt(fstm_raw, &[0, 1, 2, 3, 4, 5, 12]) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let cnt = (subs.len() as u32).to_le_bytes();
        if let Err(hr) = stream_write_exact(fstm.as_ptr(), &cnt) {
            return hr;
        }
        for sub in &subs {
            let sub_persist = match qi_checked(sub.as_ptr(), &IID_IPERSIST_STREAM, &[0, 1, 2, 6]) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            if !FILTERS.contains(sub_persist.as_ptr() as usize) && charge_filter_object().is_err() {
                return E_FAIL;
            }
            let hr = call_com_slot_checked(
                sub_persist.as_ptr(),
                6, // IPersistStream::Save(fstm, fClearDirty)
                fstm.as_ptr() as u64,
                f_clear_dirty as u32 as u64,
                0,
            );
            if hr < 0 {
                return hr;
            }
            if let Err(hr) = stream_size_checked(fstm.as_ptr()) {
                return hr;
            }
        }
        match stream_read_all_from_start(fstm.as_ptr()) {
            Ok(b) => Some(b),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    let packet = match encode_filter_property_store(
        &name,
        in_folder.as_deref(),
        &pkey,
        flags,
        &cond_bytes,
        filters_bytes.as_deref(),
    ) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Write retail CMemoryPropertyStore::IPersistStream::Save framing (u32 len + packet).
    let prefix = (packet.len() as u32).to_le_bytes();
    if let Err(hr) = stream_write_exact(pstm, &prefix) {
        return hr;
    }
    if let Err(hr) = stream_write_exact(pstm, &packet) {
        return hr;
    }
    S_OK
}

/// Retail `CFilterCondition::GetFilterName` (`0x18031bb20`).
unsafe extern "win64" fn filter_get_filter_name(
    this: *mut c_void,
    fn_type: u32,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if !valid_out(ppsz_name) {
        return E_POINTER;
    }
    ppsz_name.write_unaligned(null_mut());
    let Some(obj) = pin_filter(this) else {
        return E_POINTER;
    };
    let src = {
        let guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        match fn_type {
            FCNF_FILTERNAME => match &guard.name {
                Some(units) => Ok(units.clone()),
                None => Err(E_INVALIDARG),
            },
            FCNF_CLASSNAME => match &guard.in_folder {
                Some(units) => Ok(units.clone()),
                None => Err(E_FAIL),
            },
            _ => Err(E_FAIL),
        }
    };
    let units = match src {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    match alloc_cotask_wide(&units) {
        Ok(mem) => {
            if !valid_out(ppsz_name) {
                CoTaskMemFree(mem.cast());
                return E_POINTER;
            }
            ppsz_name.write_unaligned(mem);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Retail `CFilterCondition::GetTypeFlags` (`0x1803037b0`).
unsafe extern "win64" fn filter_get_type_flags(this: *mut c_void, p_flags: *mut u32) -> HRESULT {
    let Some(obj) = pin_filter(this) else {
        return E_POINTER;
    };
    if !valid_out(p_flags) {
        return E_POINTER;
    }
    let flags = obj.lock().unwrap_or_else(|e| e.into_inner()).flags;
    p_flags.write_unaligned(flags);
    S_OK
}

/// Retail `CFilterCondition::GetPropertyKey` (`0x1803c2440`).
unsafe extern "win64" fn filter_get_property_key(
    this: *mut c_void,
    pkey: *mut PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_filter(this) else {
        return E_POINTER;
    };
    if !valid_out(pkey) {
        return E_POINTER;
    }
    let key = obj.lock().unwrap_or_else(|e| e.into_inner()).pkey;
    pkey.write_unaligned(key);
    S_OK
}

/// Retail `CFilterCondition::GetCondition` (`0x1802cec30`).
unsafe extern "win64" fn filter_get_condition(this: *mut c_void, ppc: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppc) {
        return hr;
    }
    let Some(obj) = pin_filter(this) else {
        return E_POINTER;
    };
    let Some(_work) = WorkGuard::enter() else {
        return E_FAIL;
    };
    let cond = {
        let guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        guard.condition.as_ref().map(Arc::clone)
    };
    let Some(cond) = cond else {
        return E_UNEXPECTED;
    };
    match qi_checked(cond.as_ptr(), &IID_ICONDITION, &[0, 1, 2]) {
        Ok(out) => write_out_ptr_revalidated(ppc, out),
        Err(hr) => hr,
    }
}

// --- Secondary vtable (IObjectCollection / IObjectArray / IUnknown at offset +8) ---

unsafe extern "win64" fn coll_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some((base, _pin)) = pin_collection(this) else {
        let _ = init_out_ptr(ppv);
        return E_POINTER;
    };
    qi_obj(base, riid, ppv)
}

unsafe extern "win64" fn coll_add_ref(this: *mut c_void) -> ULONG {
    let Some((base, _pin)) = pin_collection(this) else {
        return 0;
    };
    FILTERS.add_ref(base)
}

unsafe extern "win64" fn coll_release(this: *mut c_void) -> ULONG {
    let Some((base, pin)) = pin_collection(this) else {
        return 0;
    };
    let (refs, retired) = FILTERS.release(base);
    drop(retired);
    drop(pin);
    refs
}

/// Retail `CFilterCondition::GetCount` (`0x1803ba2c0`).
unsafe extern "win64" fn coll_get_count(this: *mut c_void, pc_objects: *mut UINT) -> HRESULT {
    let Some((_, obj)) = pin_collection(this) else {
        return E_POINTER;
    };
    if !valid_out(pc_objects) {
        return E_POINTER;
    }
    let count = obj
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .subfilters
        .len() as UINT;
    pc_objects.write_unaligned(count);
    S_OK
}

/// Retail `CFilterCondition::GetAt` (`0x1803b9c90`).
unsafe extern "win64" fn coll_get_at(
    this: *mut c_void,
    ui_index: UINT,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_res = read_guid_checked(riid);
    ppv.write_unaligned(null_mut());
    let Some((_, obj)) = pin_collection(this) else {
        return E_POINTER;
    };
    let Ok(iid) = iid_res else {
        return E_INVALIDARG;
    };
    let Some(_work) = WorkGuard::enter() else {
        return E_FAIL;
    };
    let item = {
        let guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        guard.subfilters.get(ui_index as usize).map(Arc::clone)
    };
    let Some(item) = item else {
        return E_FAIL; // Retail 0x1803b9cc2
    };
    match qi_checked(item.as_ptr(), &iid, &[0, 1, 2]) {
        Ok(out) => write_out_ptr_revalidated(ppv, out),
        Err(hr) => hr,
    }
}

/// Retail `CFilterCondition::AddObject` (`0x1803ac2b0`).
unsafe extern "win64" fn coll_add_object(this: *mut c_void, punk: *mut c_void) -> HRESULT {
    let Some((_, obj)) = pin_collection(this) else {
        return E_POINTER;
    };
    if punk.is_null() {
        return E_POINTER;
    }
    let Some(_work) = WorkGuard::enter() else {
        return E_FAIL;
    };
    let sub = match qi_checked(punk, &IID_IFILTER_CONDITION, &[0, 1, 2]) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let sub = Arc::new(sub);
    let full = {
        let mut guard = obj.lock().unwrap_or_else(|e| e.into_inner());
        if guard.subfilters.len() >= MAX_SUBFILTERS {
            true
        } else {
            guard.subfilters.push(Arc::clone(&sub));
            false
        }
    };
    drop(sub);
    if full {
        return E_OUTOFMEMORY;
    }
    S_OK
}

/// Retail `0x180339440`: returns `E_NOTIMPL`.
unsafe extern "win64" fn coll_add_from_array(this: *mut c_void, _poa: *mut c_void) -> HRESULT {
    let Some((_, _pin)) = pin_collection(this) else {
        return E_POINTER;
    };
    E_NOTIMPL
}

/// Retail `0x180339440`: returns `E_NOTIMPL`.
unsafe extern "win64" fn coll_remove_object_at(this: *mut c_void, _ui_index: UINT) -> HRESULT {
    let Some((_, _pin)) = pin_collection(this) else {
        return E_POINTER;
    };
    E_NOTIMPL
}

/// Retail `0x180339440`: returns `E_NOTIMPL`.
unsafe extern "win64" fn coll_clear(this: *mut c_void) -> HRESULT {
    let Some((_, _pin)) = pin_collection(this) else {
        return E_POINTER;
    };
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Public ordinal entry points: #818 SHCreateFilter, #819 SHLoadFilterFromStream
// ---------------------------------------------------------------------------

/// `windows.storage.dll` ordinal `#818`: `SHCreateFilter` (RVA `0x323380`).
///
/// ```c
/// HRESULT WINAPI SHCreateFilter(
///     PCWSTR pszName,
///     PCWSTR pszInFolder,
///     REFPROPERTYKEY key,
///     FC_FLAGS flags,
///     ICondition *pc,
///     REFIID riid,
///     void **ppv);
/// ```
pub(super) unsafe extern "win64" fn sh_create_filter(
    psz_name: LPCWSTR,
    psz_in_folder: LPCWSTR,
    pkey: *const PropertyKey,
    flags: u32,
    pc: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_res = read_guid_checked(riid);
    ppv.write_unaligned(null_mut());
    let Ok(iid) = iid_res else {
        return E_INVALIDARG;
    };
    let Some(_work) = WorkGuard::enter() else {
        return E_FAIL;
    };
    if charge_filter_object().is_err() {
        return E_FAIL;
    }

    // Retail CFilterCondition::s_CreateInstance (0x18008ff5e..0x18008ff8d):
    // Calls _Initialize only when both pszName != NULL and pc != NULL; otherwise
    // creates an uninitialized CFilterCondition suitable for IPersistStream::Load.
    let state = if !psz_name.is_null() && !pc.is_null() {
        let Ok(key_val) = read_propkey_checked(pkey) else {
            return E_INVALIDARG;
        };
        let Ok(name_units) = read_wide_checked(psz_name) else {
            return E_INVALIDARG;
        };
        let in_folder_units = if !psz_in_folder.is_null() {
            match read_wide_checked(psz_in_folder) {
                Ok(u) => Some(u),
                Err(hr) => return hr,
            }
        } else {
            None
        };
        let cond = match qi_checked(pc, &IID_ICONDITION, &[0, 1, 2]) {
            Ok(c) => c,
            Err(hr) => return hr,
        };
        FilterState {
            name: Some(name_units),
            in_folder: in_folder_units,
            pkey: key_val,
            flags,
            condition: Some(Arc::new(cond)),
            subfilters: Vec::new(),
        }
    } else {
        FilterState::default()
    };

    let base = match FILTERS.alloc_interfaces(
        [filter_vtbl(), collection_vtbl()],
        Arc::new(Mutex::new(state)),
    ) {
        Ok(raw) => raw,
        Err(hr) => return hr,
    };
    let hr = qi_obj(base, &iid, ppv);
    let (_, retired) = FILTERS.release(base);
    drop(retired);
    hr
}

/// `windows.storage.dll` ordinal `#819`: `SHLoadFilterFromStream` (RVA `0x302d70`).
///
/// ```c
/// HRESULT WINAPI SHLoadFilterFromStream(
///     IStream *pstm,
///     REFIID riid,
///     void **ppv);
/// ```
pub(super) unsafe extern "win64" fn sh_load_filter_from_stream(
    pstm: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_res = read_guid_checked(riid);
    ppv.write_unaligned(null_mut());
    let Ok(iid) = iid_res else {
        return E_INVALIDARG;
    };
    if pstm.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = checked_com_method(pstm, 3) {
        return hr;
    }

    let state = Arc::new(Mutex::new(FilterState::default()));
    let lhr = load_filter_into(&state, pstm);
    if lhr < 0 {
        drop(state);
        return lhr;
    }
    let base = match FILTERS.alloc_interfaces([filter_vtbl(), collection_vtbl()], state) {
        Ok(raw) => raw,
        Err(hr) => return hr,
    };
    let hr = qi_obj(base, &iid, ppv);
    let (_, retired) = FILTERS.release(base);
    drop(retired);
    hr
}

// ---------------------------------------------------------------------------
// Native unit tests (MUST stay at the bottom for win32-rt/build.rs scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;
    use crate::misc::ole32::{
        CoInitialize, CoRegisterClassObject, CoRevokeClassObject, CoUninitialize,
    };
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::FALSE;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const REGCLS_MULTIPLEUSE: u32 = 1;

    static CO_TEST_LOCK: Mutex<()> = Mutex::new(());

    // Minimal real COM ICondition + IPersistStream test object supporting a
    // configurable CLSID and persisted byte payload, with live refcount tracking.
    #[repr(C)]
    struct MockCondition {
        vtbl: *const usize,
        refs: AtomicU32,
        clsid: Guid,
        support_persist: bool,
        save_hr: HRESULT,
        load_hr: HRESULT,
        payload: Mutex<Vec<u8>>,
        live_counter: *const AtomicUsize,
    }

    static MOCK_COND_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

    fn mock_cond_vtbl() -> *const usize {
        register_vtable_once(&MOCK_COND_VTBL, || {
            [
                mock_cond_qi as *const () as usize,
                mock_cond_add_ref as *const () as usize,
                mock_cond_release as *const () as usize,
                mock_cond_get_class_id as *const () as usize,
                mock_cond_is_dirty as *const () as usize,
                mock_cond_load as *const () as usize,
                mock_cond_save as *const () as usize,
                mock_cond_get_size_max as *const () as usize,
                mock_cond_get_type as *const () as usize,
                mock_cond_stub as *const () as usize,
                mock_cond_stub as *const () as usize,
                mock_cond_stub as *const () as usize,
                mock_cond_stub as *const () as usize,
                mock_cond_stub as *const () as usize,
                mock_cond_stub as *const () as usize,
            ]
        })
    }

    unsafe fn new_mock_cond(
        clsid: Guid,
        payload: &[u8],
        support_persist: bool,
        live_counter: *const AtomicUsize,
    ) -> *mut MockCondition {
        if !live_counter.is_null() {
            (*live_counter).fetch_add(1, Ordering::AcqRel);
        }
        Box::into_raw(Box::new(MockCondition {
            vtbl: mock_cond_vtbl(),
            refs: AtomicU32::new(1),
            clsid,
            support_persist,
            save_hr: S_OK,
            load_hr: S_OK,
            payload: Mutex::new(payload.to_vec()),
            live_counter,
        }))
    }

    unsafe extern "win64" fn mock_cond_qi(
        this: *mut MockCondition,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        let ok = iid == IID_IUnknown
            || iid == IID_ICONDITION
            || ((*this).support_persist && (iid == IID_IPersist || iid == IID_IPERSIST_STREAM));
        if ok {
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_cond_add_ref(this: *mut MockCondition) -> ULONG {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_cond_release(this: *mut MockCondition) -> ULONG {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let ctr = (*this).live_counter;
            drop(Box::from_raw(this));
            if !ctr.is_null() {
                (*ctr).fetch_sub(1, Ordering::AcqRel);
            }
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_cond_get_class_id(
        this: *mut MockCondition,
        out: *mut Guid,
    ) -> HRESULT {
        out.write_unaligned((*this).clsid);
        S_OK
    }

    unsafe extern "win64" fn mock_cond_is_dirty(_this: *mut MockCondition) -> HRESULT {
        S_FALSE
    }

    unsafe extern "win64" fn mock_cond_save(
        this: *mut MockCondition,
        pstm: *mut c_void,
        _clear: BOOL,
    ) -> HRESULT {
        if (*this).save_hr < 0 {
            return (*this).save_hr;
        }
        let data = (*this).payload.lock().unwrap().clone();
        let len = (data.len() as u32).to_le_bytes();
        if let Err(hr) = stream_write_exact(pstm, &len) {
            return hr;
        }
        if let Err(hr) = stream_write_exact(pstm, &data) {
            return hr;
        }
        S_OK
    }

    unsafe extern "win64" fn mock_cond_load(
        this: *mut MockCondition,
        pstm: *mut c_void,
    ) -> HRESULT {
        if (*this).load_hr < 0 {
            return (*this).load_hr;
        }
        let mut len_b = [0u8; 4];
        if let Err(hr) = stream_read_exact(pstm, &mut len_b) {
            return hr;
        }
        let len = u32::from_le_bytes(len_b) as usize;
        if len > 4096 {
            return HRESULT_INVALID_DATA;
        }
        let mut buf = vec![0u8; len];
        if let Err(hr) = stream_read_exact(pstm, &mut buf) {
            return hr;
        }
        *(*this).payload.lock().unwrap() = buf;
        S_OK
    }

    unsafe extern "win64" fn mock_cond_get_size_max(
        _this: *mut MockCondition,
        _out: *mut u64,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_cond_get_type(
        _this: *mut MockCondition,
        out: *mut u32,
    ) -> HRESULT {
        out.write_unaligned(3); // CT_LEAF_CONDITION
        S_OK
    }

    unsafe extern "win64" fn mock_cond_stub(_this: *mut MockCondition) -> HRESULT {
        E_NOTIMPL
    }

    // Class factory for MockCondition used via CoRegisterClassObject.
    #[repr(C)]
    struct MockFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        clsid: Guid,
        load_hr: HRESULT,
        live_counter: *const AtomicUsize,
    }

    static MOCK_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    fn mock_cf_vtbl() -> *const usize {
        register_vtable_once(&MOCK_CF_VTBL, || {
            [
                mock_cf_qi as *const () as usize,
                mock_cf_add_ref as *const () as usize,
                mock_cf_release as *const () as usize,
                mock_cf_create as *const () as usize,
                mock_cf_lock as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn mock_cf_qi(
        this: *mut MockFactory,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IClassFactory {
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_cf_add_ref(this: *mut MockFactory) -> ULONG {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_cf_release(this: *mut MockFactory) -> ULONG {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_cf_create(
        this: *mut MockFactory,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return E_NOINTERFACE;
        }
        let c = new_mock_cond((*this).clsid, &[], true, (*this).live_counter);
        (*c).load_hr = (*this).load_hr;
        let hr = mock_cond_qi(c, riid, ppv);
        mock_cond_release(c);
        hr
    }

    unsafe extern "win64" fn mock_cf_lock(_this: *mut MockFactory, _lock: BOOL) -> HRESULT {
        S_OK
    }

    struct CoGuard {
        cookies: Vec<u32>,
    }

    impl CoGuard {
        unsafe fn new() -> Self {
            assert!(CoInitialize(null_mut()) >= 0);
            Self {
                cookies: Vec::new(),
            }
        }

        unsafe fn register(
            &mut self,
            clsid: Guid,
            load_hr: HRESULT,
            live_counter: *const AtomicUsize,
        ) {
            let cf = Box::into_raw(Box::new(MockFactory {
                vtbl: mock_cf_vtbl(),
                refs: AtomicU32::new(1),
                clsid,
                load_hr,
                live_counter,
            }));
            let mut cookie = 0u32;
            let hr = CoRegisterClassObject(
                clsid.to_bytes().as_ptr(),
                cf.cast(),
                CLSCTX_INPROC_SERVER,
                REGCLS_MULTIPLEUSE,
                &mut cookie,
            );
            mock_cf_release(cf);
            assert_eq!(hr, S_OK);
            self.cookies.push(cookie);
        }
    }

    impl Drop for CoGuard {
        fn drop(&mut self) {
            unsafe {
                for cookie in self.cookies.drain(..) {
                    let _ = CoRevokeClassObject(cookie);
                }
                CoUninitialize();
            }
        }
    }

    // Minimal IUnknown-only object that rejects IID_ICondition and IID_IFilterCondition.
    #[repr(C)]
    struct DummyUnk {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    static DUMMY_UNK_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

    unsafe extern "win64" fn dummy_qi(
        this: *mut DummyUnk,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        if riid.read_unaligned() == IID_IUnknown {
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn dummy_add_ref(this: *mut DummyUnk) -> ULONG {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn dummy_release(this: *mut DummyUnk) -> ULONG {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    #[test]
    fn create_layout_qi_getters_and_collection() {
        unsafe {
            let live = AtomicUsize::new(0);
            let cond = new_mock_cond(CLSID_LEAF_CONDITION, b"leaf-A", true, &live);
            let child_cond = new_mock_cond(CLSID_NOT_CONDITION, b"not-B", true, &live);

            let pkey = PropertyKey {
                fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
                pid: 12,
            };
            let name_w = to_wide_z("Large Files");
            let folder_w = to_wide_z("In Size > 1MB");

            // Exercise unaligned PROPERTYKEY, GUID, and output pointer.
            let mut raw_pkey = [0xAAu8; PROPERTYKEY_SIZE + 2];
            raw_pkey[1..1 + PROPERTYKEY_SIZE].copy_from_slice(std::slice::from_raw_parts(
                (&raw const pkey).cast::<u8>(),
                PROPERTYKEY_SIZE,
            ));
            let mut raw_iid = [0xBBu8; 18];
            raw_iid[1..17].copy_from_slice(&IID_IFILTER_CONDITION.to_bytes());
            let mut raw_out = [0xCCu8; size_of::<*mut c_void>() + 2];

            assert_eq!(
                sh_create_filter(
                    name_w.as_ptr(),
                    folder_w.as_ptr(),
                    raw_pkey.as_ptr().add(1).cast(),
                    0x05,
                    cond.cast(),
                    raw_iid.as_ptr().add(1).cast(),
                    raw_out.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(
                (raw_out[0], raw_out[size_of::<*mut c_void>() + 1]),
                (0xCC, 0xCC)
            );
            let filt = raw_out
                .as_ptr()
                .add(1)
                .cast::<*mut c_void>()
                .read_unaligned();
            assert!(!filt.is_null());

            // Verify dual-vtable layout & COM identity across all 6 QITAB interfaces.
            let mut unk_from_f: *mut c_void = null_mut();
            let mut pers: *mut c_void = null_mut();
            let mut pstm_if: *mut c_void = null_mut();
            let mut arr: *mut c_void = null_mut();
            let mut coll: *mut c_void = null_mut();
            let mut unk_from_c: *mut c_void = null_mut();
            let mut bogus: *mut c_void = null_mut();

            assert_eq!(
                call_com_slot_checked(
                    filt,
                    0,
                    &IID_IUnknown as *const _ as u64,
                    (&raw mut unk_from_f) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_checked(
                    filt,
                    0,
                    &IID_IPersist as *const _ as u64,
                    (&raw mut pers) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_checked(
                    filt,
                    0,
                    &IID_IPERSIST_STREAM as *const _ as u64,
                    (&raw mut pstm_if) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_checked(
                    filt,
                    0,
                    &IID_IOBJECT_ARRAY as *const _ as u64,
                    (&raw mut arr) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_checked(
                    filt,
                    0,
                    &IID_IOBJECT_COLLECTION as *const _ as u64,
                    (&raw mut coll) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_checked(
                    coll,
                    0,
                    &IID_IUnknown as *const _ as u64,
                    (&raw mut unk_from_c) as u64,
                    0
                ),
                S_OK
            );
            let bad_iid = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                call_com_slot_checked(
                    filt,
                    0,
                    (&raw const bad_iid) as u64,
                    (&raw mut bogus) as u64,
                    0
                ),
                E_NOINTERFACE
            );
            assert!(bogus.is_null());

            // Offset 0 for IUnknown/IPersist/IPersistStream/IFilterCondition; offset +8 for IObjectArray/IObjectCollection.
            assert_eq!(unk_from_f, filt);
            assert_eq!(pers, filt);
            assert_eq!(pstm_if, filt);
            assert_eq!(unk_from_c, filt);
            assert_eq!(arr as usize, filt as usize + 8);
            assert_eq!(coll, arr);

            // Retail stubbed methods: GetClassID/GetSizeMax/AddFromArray/RemoveObjectAt/Clear -> E_NOTIMPL; IsDirty -> S_FALSE.
            let mut clsid_out = Guid::ZERO;
            let mut sz_out = 0u64;
            assert_eq!(
                call_com_slot_checked(filt, 3, (&raw mut clsid_out) as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(call_com_slot_checked(filt, 4, 0, 0, 0), S_FALSE);
            assert_eq!(
                call_com_slot_checked(filt, 7, (&raw mut sz_out) as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(call_com_slot_checked(coll, 6, 0, 0, 0), E_NOTIMPL);
            assert_eq!(call_com_slot_checked(coll, 7, 0, 0, 0), E_NOTIMPL);
            assert_eq!(call_com_slot_checked(coll, 8, 0, 0, 0), E_NOTIMPL);

            // GetFilterName(0/1/2), GetTypeFlags, GetPropertyKey, GetCondition.
            let mut s0: LPWSTR = null_mut();
            let mut s1: LPWSTR = null_mut();
            let mut s2: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(
                call_com_slot_checked(filt, 8, FCNF_FILTERNAME as u64, (&raw mut s0) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(s0), "Large Files");
            CoTaskMemFree(s0.cast());

            assert_eq!(
                call_com_slot_checked(filt, 8, FCNF_CLASSNAME as u64, (&raw mut s1) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(s1), "In Size > 1MB");
            CoTaskMemFree(s1.cast());

            assert_eq!(
                call_com_slot_checked(filt, 8, 2, (&raw mut s2) as u64, 0),
                E_FAIL
            );
            assert!(s2.is_null());

            let mut got_flags = 0u32;
            assert_eq!(
                call_com_slot_checked(filt, 9, (&raw mut got_flags) as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_flags, 0x05);

            let mut got_pk = PropertyKey::default();
            assert_eq!(
                call_com_slot_checked(filt, 10, (&raw mut got_pk) as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_pk, pkey);

            let mut got_cond: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(filt, 11, (&raw mut got_cond) as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_cond, cond.cast());
            release_checked(got_cond);

            // IObjectCollection: initially 0, rejects non-IFilterCondition, accepts child filter.
            let mut cnt = 99u32;
            assert_eq!(
                call_com_slot_checked(coll, 3, (&raw mut cnt) as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 0);

            let mut got_at: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(
                    coll,
                    4,
                    0,
                    &IID_IFILTER_CONDITION as *const _ as u64,
                    (&raw mut got_at) as u64
                ),
                E_FAIL
            );

            let dummy_vtbl = register_vtable_once(&DUMMY_UNK_VTBL, || {
                [
                    dummy_qi as *const () as usize,
                    dummy_add_ref as *const () as usize,
                    dummy_release as *const () as usize,
                ]
            });
            let mut dummy = DummyUnk {
                vtbl: dummy_vtbl,
                refs: AtomicU32::new(1),
            };
            assert_eq!(
                call_com_slot_checked(coll, 5, (&raw mut dummy) as u64, 0, 0),
                E_NOINTERFACE
            );

            let child_name = to_wide_z("Child");
            let mut child_filt: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    child_name.as_ptr(),
                    null(),
                    &pkey,
                    2,
                    child_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut child_filt
                ),
                S_OK
            );
            // Child created with pszInFolder == NULL -> GetFilterName(1) must return E_FAIL.
            let mut no_folder: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_checked(
                    child_filt,
                    8,
                    FCNF_CLASSNAME as u64,
                    (&raw mut no_folder) as u64,
                    0
                ),
                E_FAIL
            );
            assert!(no_folder.is_null());

            assert_eq!(
                call_com_slot_checked(coll, 5, child_filt as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                call_com_slot_checked(coll, 3, (&raw mut cnt) as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 1);
            assert_eq!(
                call_com_slot_checked(
                    coll,
                    4,
                    0,
                    &IID_IFILTER_CONDITION as *const _ as u64,
                    (&raw mut got_at) as u64
                ),
                S_OK
            );
            assert_eq!(got_at, child_filt);
            release_checked(got_at);

            // Release all external refs and confirm both mock conditions are destroyed (zero leaks).
            release_checked(unk_from_f);
            release_checked(pers);
            release_checked(pstm_if);
            release_checked(arr);
            release_checked(coll);
            release_checked(unk_from_c);
            release_checked(child_filt);
            release_checked(filt);
            mock_cond_release(cond);
            mock_cond_release(child_cond);
            assert_eq!(live.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn save_and_load_roundtrip_with_subfilters_and_retail_wire_format() {
        let _lock = CO_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let live = AtomicUsize::new(0);
            let mut co = CoGuard::new();
            co.register(CLSID_LEAF_CONDITION, S_OK, &live);
            co.register(CLSID_COMPOUND_CONDITION, S_OK, &live);
            co.register(CLSID_NOT_CONDITION, S_OK, &live);

            let parent_cond = new_mock_cond(CLSID_COMPOUND_CONDITION, b"root-cond-1", true, &live);
            let child_cond = new_mock_cond(CLSID_LEAF_CONDITION, b"child-cond-2", true, &live);

            let pk_parent = PropertyKey {
                fmtid: guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9"),
                pid: 4,
            };
            let pk_child = PropertyKey {
                fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
                pid: 15,
            };

            let mut parent: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Author").as_ptr(),
                    to_wide_z("By Author").as_ptr(),
                    &pk_parent,
                    0x11,
                    parent_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut parent
                ),
                S_OK
            );
            let mut child: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Size").as_ptr(),
                    null(),
                    &pk_child,
                    0x22,
                    child_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut child
                ),
                S_OK
            );

            let mut pcoll: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(
                    parent,
                    0,
                    &IID_IOBJECT_COLLECTION as *const _ as u64,
                    (&raw mut pcoll) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(call_com_slot_checked(pcoll, 5, child as u64, 0, 0), S_OK);
            release_checked(pcoll);

            // Save to an IStream and inspect the retail [MS-PROPSTORE] 1SPS header + VT_STREAM layout.
            let stm = shlwapi::SHCreateMemStream(null(), 0);
            assert!(!stm.is_null());
            assert_eq!(
                call_com_slot_checked(parent, 6, stm as u64, TRUE as u64, 0),
                S_OK
            );

            let raw_bytes = stream_read_all_from_start(stm).unwrap();
            assert!(raw_bytes.len() > 28);
            let cb_outer = u32::from_le_bytes(raw_bytes[0..4].try_into().unwrap()) as usize;
            assert_eq!(cb_outer + 4, raw_bytes.len());
            assert_eq!(&raw_bytes[8..12], b"1SPS");
            assert_eq!(
                &raw_bytes[12..28],
                &FMTID_USER_DEFINED_PROPERTIES.to_bytes()
            );

            // Rewind and load via #819 SHLoadFilterFromStream.
            assert!(stream_reset(stm).is_ok());
            let mut loaded: *mut c_void = null_mut();
            assert_eq!(
                sh_load_filter_from_stream(stm, &IID_IFILTER_CONDITION, &mut loaded),
                S_OK
            );
            assert!(!loaded.is_null());

            // Calling Load a second time on the initialized filter must fail with E_UNEXPECTED.
            assert!(stream_reset(stm).is_ok());
            assert_eq!(
                call_com_slot_checked(loaded, 5, stm as u64, 0, 0),
                E_UNEXPECTED
            );

            // Verify parent fields & recreated guest condition payload.
            let mut s0: LPWSTR = null_mut();
            let mut s1: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_checked(loaded, 8, 0, (&raw mut s0) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(s0), "Author");
            CoTaskMemFree(s0.cast());
            assert_eq!(
                call_com_slot_checked(loaded, 8, 1, (&raw mut s1) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(s1), "By Author");
            CoTaskMemFree(s1.cast());

            let mut flags_out = 0u32;
            let mut pk_out = PropertyKey::default();
            assert_eq!(
                call_com_slot_checked(loaded, 9, (&raw mut flags_out) as u64, 0, 0),
                S_OK
            );
            assert_eq!(flags_out, 0x11);
            assert_eq!(
                call_com_slot_checked(loaded, 10, (&raw mut pk_out) as u64, 0, 0),
                S_OK
            );
            assert_eq!(pk_out, pk_parent);

            let mut loaded_cond: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(loaded, 11, (&raw mut loaded_cond) as u64, 0, 0),
                S_OK
            );
            assert_ne!(loaded_cond, parent_cond.cast());
            let mc = &*(loaded_cond as *const MockCondition);
            assert_eq!(mc.clsid, CLSID_COMPOUND_CONDITION);
            assert_eq!(&*mc.payload.lock().unwrap(), b"root-cond-1");
            release_checked(loaded_cond);

            // Verify nested child subfilter restored via IObjectArray.
            let mut larr: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(
                    loaded,
                    0,
                    &IID_IOBJECT_ARRAY as *const _ as u64,
                    (&raw mut larr) as u64,
                    0
                ),
                S_OK
            );
            let mut sub_cnt = 0u32;
            assert_eq!(
                call_com_slot_checked(larr, 3, (&raw mut sub_cnt) as u64, 0, 0),
                S_OK
            );
            assert_eq!(sub_cnt, 1);

            let mut lchild: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(
                    larr,
                    4,
                    0,
                    &IID_IFILTER_CONDITION as *const _ as u64,
                    (&raw mut lchild) as u64
                ),
                S_OK
            );
            let mut cs0: LPWSTR = null_mut();
            let mut cs1: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_checked(lchild, 8, 0, (&raw mut cs0) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(cs0), "Size");
            CoTaskMemFree(cs0.cast());
            assert_eq!(
                call_com_slot_checked(lchild, 8, 1, (&raw mut cs1) as u64, 0),
                E_FAIL
            );
            let mut cflags = 0u32;
            let mut cpk = PropertyKey::default();
            assert_eq!(
                call_com_slot_checked(lchild, 9, (&raw mut cflags) as u64, 0, 0),
                S_OK
            );
            assert_eq!(cflags, 0x22);
            assert_eq!(
                call_com_slot_checked(lchild, 10, (&raw mut cpk) as u64, 0, 0),
                S_OK
            );
            assert_eq!(cpk, pk_child);
            let mut lchild_cond: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(lchild, 11, (&raw mut lchild_cond) as u64, 0, 0),
                S_OK
            );
            let cmc = &*(lchild_cond as *const MockCondition);
            assert_eq!(cmc.clsid, CLSID_LEAF_CONDITION);
            assert_eq!(&*cmc.payload.lock().unwrap(), b"child-cond-2");
            release_checked(lchild_cond);

            // Also verify uninitialized creation (pszName=NULL) followed by IPersistStream::Load.
            let mut empty_f: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    null(),
                    null(),
                    null(),
                    0,
                    null_mut(),
                    &IID_IFILTER_CONDITION,
                    &mut empty_f
                ),
                S_OK
            );
            // Save on uninitialized filter fails with E_UNEXPECTED.
            let tmp_stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                call_com_slot_checked(empty_f, 6, tmp_stm as u64, FALSE as u64, 0),
                E_UNEXPECTED
            );
            release_checked(tmp_stm);
            assert!(stream_reset(stm).is_ok());
            assert_eq!(call_com_slot_checked(empty_f, 5, stm as u64, 0, 0), S_OK);
            let mut ef_name: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_checked(empty_f, 8, 0, (&raw mut ef_name) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(ef_name), "Author");
            CoTaskMemFree(ef_name.cast());
            release_checked(empty_f);

            release_checked(lchild);
            release_checked(larr);
            release_checked(loaded);
            release_checked(child);
            release_checked(parent);
            release_checked(stm);
            mock_cond_release(parent_cond);
            mock_cond_release(child_cond);
            assert_eq!(live.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn negative_guards_reject_unknown_clsid_corrupt_streams_and_cycles() {
        let _lock = CO_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let live = AtomicUsize::new(0);
            let pk = PropertyKey {
                fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
                pid: 12,
            };

            // 1. Null / invalid pointer guards.
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    null(),
                    null(),
                    null(),
                    0,
                    null_mut(),
                    &IID_IFILTER_CONDITION,
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                sh_create_filter(null(), null(), null(), 0, null_mut(), null(), &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                sh_load_filter_from_stream(null_mut(), &IID_IFILTER_CONDITION, null_mut()),
                E_POINTER
            );
            assert_eq!(
                sh_load_filter_from_stream(null_mut(), &IID_IFILTER_CONDITION, &mut out),
                E_POINTER
            );
            assert_eq!(
                sh_load_filter_from_stream(null_mut(), null(), &mut out),
                E_INVALIDARG
            );

            // 2. Unknown condition CLSID must be rejected on Save with E_INVALIDARG (0x1800b4f71).
            let unknown_clsid = guid("deadbeef-1111-2222-3333-444455556666");
            let bad_clsid_cond = new_mock_cond(unknown_clsid, b"x", true, &live);
            let mut f_bad: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("BadClsid").as_ptr(),
                    null(),
                    &pk,
                    0,
                    bad_clsid_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut f_bad
                ),
                S_OK
            );
            let stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                call_com_slot_checked(f_bad, 6, stm as u64, TRUE as u64, 0),
                E_INVALIDARG
            );
            release_checked(stm);
            release_checked(f_bad);
            mock_cond_release(bad_clsid_cond);

            // 3. Condition lacking IPersistStream must fail Save with E_NOINTERFACE.
            let no_persist_cond = new_mock_cond(CLSID_LEAF_CONDITION, b"x", false, &live);
            let mut f_np: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("NoPersist").as_ptr(),
                    null(),
                    &pk,
                    0,
                    no_persist_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut f_np
                ),
                S_OK
            );
            let stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                call_com_slot_checked(f_np, 6, stm as u64, TRUE as u64, 0),
                E_NOINTERFACE
            );
            release_checked(stm);
            release_checked(f_np);
            mock_cond_release(no_persist_cond);

            // 4. Unregistered allowlisted CLSID during Load honestly returns REGDB_E_CLASSNOTREG.
            let good_cond = new_mock_cond(CLSID_LEAF_CONDITION, b"ok", true, &live);
            let mut f_good: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Good").as_ptr(),
                    null(),
                    &pk,
                    1,
                    good_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut f_good
                ),
                S_OK
            );
            let stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                call_com_slot_checked(f_good, 6, stm as u64, TRUE as u64, 0),
                S_OK
            );
            assert!(stream_reset(stm).is_ok());
            assert_eq!(
                sh_load_filter_from_stream(stm, &IID_IFILTER_CONDITION, &mut out),
                REGDB_E_CLASSNOTREG
            );
            assert!(out.is_null());

            // 5. Corrupt streams: empty, truncated, bogus magic, unknown CLSID in Condition stream.
            let empty_stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                sh_load_filter_from_stream(empty_stm, &IID_IFILTER_CONDITION, &mut out),
                E_FAIL
            );
            release_checked(empty_stm);

            let bogus_magic = [
                24u32.to_le_bytes(),
                20u32.to_le_bytes(),
                *b"NOPE",
                [0u8; 4],
                [0u8; 4],
                [0u8; 4],
                [0u8; 4],
            ]
            .concat();
            let bad_stm =
                shlwapi::SHCreateMemStream(bogus_magic.as_ptr(), bogus_magic.len() as u32);
            assert_eq!(
                sh_load_filter_from_stream(bad_stm, &IID_IFILTER_CONDITION, &mut out),
                HRESULT_INVALID_DATA
            );
            release_checked(bad_stm);

            let forged_cond = unknown_clsid.to_bytes();
            let forged_pkt = encode_filter_property_store(
                &to_wide_z("Forged")[..6],
                None,
                &pk,
                0,
                &forged_cond,
                None,
            )
            .unwrap();
            let mut framed = (forged_pkt.len() as u32).to_le_bytes().to_vec();
            framed.extend_from_slice(&forged_pkt);
            let forged_stm = shlwapi::SHCreateMemStream(framed.as_ptr(), framed.len() as u32);
            assert_eq!(
                sh_load_filter_from_stream(forged_stm, &IID_IFILTER_CONDITION, &mut out),
                E_INVALIDARG
            );
            release_checked(forged_stm);

            // 6. Cyclic self-reference via AddObject must fail cleanly on Save without stack overflow.
            let mut coll: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_checked(
                    f_good,
                    0,
                    &IID_IOBJECT_COLLECTION as *const _ as u64,
                    (&raw mut coll) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(call_com_slot_checked(coll, 5, f_good as u64, 0, 0), S_OK);
            let cyc_stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                call_com_slot_checked(f_good, 6, cyc_stm as u64, TRUE as u64, 0),
                E_FAIL
            );
            release_checked(cyc_stm);
            // Break the self-cycle explicitly via FILTERS.pin before releasing so the test leaks zero memory.
            {
                let state = FILTERS.pin(f_good).unwrap();
                let subs = {
                    let mut g = state.lock().unwrap();
                    std::mem::take(&mut g.subfilters)
                };
                drop(subs);
            }
            release_checked(coll);
            release_checked(f_good);
            release_checked(stm);
            mock_cond_release(good_cond);
            assert_eq!(live.load(Ordering::Acquire), 0);

            // 7. Callback error propagation on Save and Load + zero object leaks.
            let fail_save_cond = new_mock_cond(CLSID_NOT_CONDITION, b"z", true, &live);
            (*fail_save_cond).save_hr = E_ACCESSDENIED;
            let mut f_fs: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("").as_ptr(),
                    to_wide_z("").as_ptr(),
                    &pk,
                    0,
                    fail_save_cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut f_fs
                ),
                S_OK
            );
            let s_err = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(
                call_com_slot_checked(f_fs, 6, s_err as u64, TRUE as u64, 0),
                E_ACCESSDENIED
            );
            // Fix save_hr -> empty Name and empty InFolder round-trip via CLSID_NOT_CONDITION.
            (*fail_save_cond).save_hr = S_OK;
            assert_eq!(
                call_com_slot_checked(f_fs, 6, s_err as u64, TRUE as u64, 0),
                S_OK
            );
            {
                let mut co = CoGuard::new();
                co.register(CLSID_NOT_CONDITION, E_ACCESSDENIED, &live);
                assert!(stream_reset(s_err).is_ok());
                assert_eq!(
                    sh_load_filter_from_stream(s_err, &IID_IFILTER_CONDITION, &mut out),
                    E_ACCESSDENIED
                );
                assert!(out.is_null());
            }
            {
                let mut co = CoGuard::new();
                co.register(CLSID_NOT_CONDITION, S_OK, &live);
                assert!(stream_reset(s_err).is_ok());
                assert_eq!(
                    sh_load_filter_from_stream(s_err, &IID_IFILTER_CONDITION, &mut out),
                    S_OK
                );
                let mut empty_n: LPWSTR = null_mut();
                let mut empty_f: LPWSTR = null_mut();
                assert_eq!(
                    call_com_slot_checked(out, 8, 0, (&raw mut empty_n) as u64, 0),
                    S_OK
                );
                assert_eq!(from_wide(empty_n), "");
                CoTaskMemFree(empty_n.cast());
                assert_eq!(
                    call_com_slot_checked(out, 8, 1, (&raw mut empty_f) as u64, 0),
                    S_OK
                );
                assert_eq!(from_wide(empty_f), "");
                CoTaskMemFree(empty_f.cast());
                release_checked(out);
            }
            release_checked(s_err);
            release_checked(f_fs);
            mock_cond_release(fail_save_cond);

            // 8. Hostile ICondition whose QI returns S_OK with NULL output must be rejected.
            static NULL_QI_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            unsafe extern "win64" fn null_qi(
                _this: *mut c_void,
                _riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ppv.write_unaligned(null_mut());
                S_OK
            }
            unsafe extern "win64" fn noop_ref(_this: *mut c_void) -> ULONG {
                1
            }
            let nvt = register_vtable_once(&NULL_QI_VTBL, || {
                [
                    null_qi as *const () as usize,
                    noop_ref as *const () as usize,
                    noop_ref as *const () as usize,
                ]
            });
            let mut hostile: *const usize = nvt;
            let mut h_out: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Hostile").as_ptr(),
                    null(),
                    &pk,
                    0,
                    (&raw mut hostile).cast(),
                    &IID_IFILTER_CONDITION,
                    &mut h_out
                ),
                E_FAIL
            );
            assert!(h_out.is_null());

            assert_eq!(live.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn forged_headers_output_aliasing_and_non_exec_com_rejected() {
        unsafe {
            let live = AtomicUsize::new(0);
            let cond = new_mock_cond(CLSID_LEAF_CONDITION, b"safe", true, &live);
            let pk = PropertyKey {
                fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
                pid: 7,
            };

            let mut filt: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Guard").as_ptr(),
                    to_wide_z("Folder").as_ptr(),
                    &pk,
                    0x42,
                    cond.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut filt
                ),
                S_OK
            );
            let mut coll: *mut c_void = null_mut();
            assert_eq!(filter_qi(filt, &IID_IOBJECT_COLLECTION, &mut coll), S_OK);
            assert_eq!(coll as usize, filt as usize + size_of::<usize>());

            // 1. Forged dual-vtable header on the stack must be rejected by every method.
            let mut forged = [filter_vtbl(), collection_vtbl()];
            let forged0 = forged.as_mut_ptr().cast::<c_void>();
            let forged8 = forged.as_mut_ptr().add(1).cast::<c_void>();
            let stm = shlwapi::SHCreateMemStream(null(), 0);
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            let mut g_out = Guid::ZERO;
            let mut u64_out = 0u64;
            let mut u32_out = 0u32;
            let mut pk_out = PropertyKey::default();
            let mut w_out: LPWSTR = 0x1234usize as LPWSTR;

            assert_eq!(filter_qi(forged0, &IID_IUnknown, &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(filter_add_ref(forged0), 0);
            assert_eq!(filter_release(forged0), 0);
            assert_eq!(filter_get_class_id(forged0, &mut g_out), E_POINTER);
            assert_eq!(filter_is_dirty(forged0), E_POINTER);
            assert_eq!(filter_load(forged0, stm), E_POINTER);
            assert_eq!(filter_save(forged0, stm, TRUE), E_POINTER);
            assert_eq!(filter_get_size_max(forged0, &mut u64_out), E_POINTER);
            assert_eq!(filter_get_filter_name(forged0, 0, &mut w_out), E_POINTER);
            assert!(w_out.is_null());
            assert_eq!(filter_get_type_flags(forged0, &mut u32_out), E_POINTER);
            assert_eq!(filter_get_property_key(forged0, &mut pk_out), E_POINTER);
            out = 0x1234usize as *mut c_void;
            assert_eq!(filter_get_condition(forged0, &mut out), E_POINTER);
            assert!(out.is_null());

            out = 0x1234usize as *mut c_void;
            assert_eq!(coll_qi(forged8, &IID_IUnknown, &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(coll_add_ref(forged8), 0);
            assert_eq!(coll_release(forged8), 0);
            assert_eq!(coll_get_count(forged8, &mut u32_out), E_POINTER);
            out = 0x1234usize as *mut c_void;
            assert_eq!(
                coll_get_at(forged8, 0, &IID_IFILTER_CONDITION, &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(coll_add_object(forged8, filt), E_POINTER);
            assert_eq!(coll_add_from_array(forged8, null_mut()), E_POINTER);
            assert_eq!(coll_remove_object_at(forged8, 0), E_POINTER);
            assert_eq!(coll_clear(forged8), E_POINTER);

            // Cross-vtable wrong-offset calls must also be rejected.
            assert_eq!(filter_add_ref(coll), 0);
            assert_eq!(filter_release(coll), 0);
            assert_eq!(coll_add_ref(filt), 0);
            assert_eq!(coll_release(filt), 0);

            // 2. Output aliasing with live filter headers (offset 0, offset +8, and partial overlap)
            //    must be rejected with E_POINTER without corrupting the header.
            assert_eq!(filter_qi(filt, &IID_IUnknown, filt.cast()), E_POINTER);
            assert_eq!(filter_qi(filt, &IID_IUnknown, coll.cast()), E_POINTER);
            assert_eq!(coll_qi(coll, &IID_IUnknown, filt.cast()), E_POINTER);
            assert_eq!(coll_qi(coll, &IID_IUnknown, coll.cast()), E_POINTER);
            assert_eq!(filter_qi(forged0, &IID_IUnknown, filt.cast()), E_POINTER);
            assert_eq!(filter_get_filter_name(filt, 0, filt.cast()), E_POINTER);
            assert_eq!(filter_get_type_flags(filt, filt.cast()), E_POINTER);
            assert_eq!(filter_get_property_key(filt, filt.cast()), E_POINTER);
            assert_eq!(filter_get_condition(filt, coll.cast()), E_POINTER);
            assert_eq!(coll_get_count(coll, coll.cast()), E_POINTER);
            assert_eq!(
                coll_get_at(coll, 0, &IID_IFILTER_CONDITION, filt.cast()),
                E_POINTER
            );
            assert_eq!(
                sh_create_filter(
                    null(),
                    null(),
                    null(),
                    0,
                    null_mut(),
                    &IID_IFILTER_CONDITION,
                    filt.cast()
                ),
                E_POINTER
            );
            assert_eq!(
                sh_load_filter_from_stream(stm, &IID_IFILTER_CONDITION, coll.cast()),
                E_POINTER
            );

            // Verify header survived all rejected alias probes intact.
            assert_eq!(filter_get_type_flags(filt, &mut u32_out), S_OK);
            assert_eq!(u32_out, 0x42);

            // 3. riid/ppv aliasing on non-header memory succeeds cleanly.
            #[repr(C)]
            union GuidOrPtr {
                iid: Guid,
                ptr: *mut c_void,
            }
            let mut aliased = GuidOrPtr {
                iid: IID_IFILTER_CONDITION,
            };
            assert_eq!(
                filter_qi(
                    filt,
                    std::ptr::addr_of!(aliased.iid),
                    std::ptr::addr_of_mut!(aliased.ptr),
                ),
                S_OK
            );
            assert_eq!(aliased.ptr, filt);
            release_checked(aliased.ptr);

            // 4. Tampering a live filter header causes immediate rejection until restored.
            let saved_vtbl = filt.cast::<usize>().read_unaligned();
            filt.cast::<usize>().write_unaligned(0);
            assert_eq!(filter_add_ref(filt), 0);
            assert_eq!(filter_get_type_flags(filt, &mut u32_out), E_POINTER);
            assert_eq!(coll_get_count(coll, &mut u32_out), E_POINTER);
            filt.cast::<usize>().write_unaligned(saved_vtbl);

            // 5. Non-executable vtable targets rejected (never called or retained).
            static NON_EXEC_SENTINEL: AtomicU32 = AtomicU32::new(0xDEAD_BEEF);
            let bad_fn = &NON_EXEC_SENTINEL as *const AtomicU32 as usize;
            let bad_vtbl = [bad_fn; 5];
            let mut bad_obj: *const usize = bad_vtbl.as_ptr();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("BadExec").as_ptr(),
                    null(),
                    &pk,
                    0,
                    (&raw mut bad_obj).cast(),
                    &IID_IFILTER_CONDITION,
                    &mut out
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(filter_load(filt, (&raw mut bad_obj).cast()), E_UNEXPECTED);
            assert_eq!(
                filter_save(filt, (&raw mut bad_obj).cast(), TRUE),
                E_POINTER
            );
            assert_eq!(
                sh_load_filter_from_stream(
                    (&raw mut bad_obj).cast(),
                    &IID_IFILTER_CONDITION,
                    &mut out
                ),
                E_POINTER
            );

            // Hostile QI returning an object with non-executable Release must not be retained.
            #[repr(C)]
            struct BadRetQi {
                vtbl: *const usize,
                bad_ret: *mut c_void,
            }
            static BAD_RET_QI_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            unsafe extern "win64" fn bad_ret_qi(
                this: *mut BadRetQi,
                _riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ppv.write_unaligned((*this).bad_ret);
                S_OK
            }
            unsafe extern "win64" fn bad_ret_noop(_this: *mut BadRetQi) -> ULONG {
                1
            }
            let br_vtbl = register_vtable_once(&BAD_RET_QI_VTBL, || {
                [
                    bad_ret_qi as *const () as usize,
                    bad_ret_noop as *const () as usize,
                    bad_ret_noop as *const () as usize,
                ]
            });
            let mut bad_ret_obj = BadRetQi {
                vtbl: br_vtbl,
                bad_ret: (&raw mut bad_obj).cast(),
            };
            assert_eq!(
                sh_create_filter(
                    to_wide_z("BadRet").as_ptr(),
                    null(),
                    &pk,
                    0,
                    (&raw mut bad_ret_obj).cast(),
                    &IID_IFILTER_CONDITION,
                    &mut out
                ),
                E_POINTER
            );
            assert!(out.is_null());

            release_checked(stm);
            release_checked(coll);
            release_checked(filt);
            mock_cond_release(cond);
            assert_eq!(live.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn reentrant_release_pinning_and_cumulative_work_bounds() {
        let _lock = CO_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let live = AtomicUsize::new(0);
            let pk = PropertyKey {
                fmtid: guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9"),
                pid: 4,
            };

            // 1. Reentrant Save callback that invokes getters and drops the caller's last external
            //    ref on the filter must neither deadlock nor UAF.
            #[repr(C)]
            struct ReentrantCond {
                vtbl: *const usize,
                refs: AtomicU32,
                filter_ptr: *mut c_void,
                observed_flags: u32,
            }
            static RE_COND_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
            unsafe extern "win64" fn rc_qi(
                this: *mut ReentrantCond,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ppv.write_unaligned(null_mut());
                let iid = riid.read_unaligned();
                if iid == IID_IUnknown
                    || iid == IID_ICONDITION
                    || iid == IID_IPersist
                    || iid == IID_IPERSIST_STREAM
                {
                    (*this).refs.fetch_add(1, Ordering::Relaxed);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn rc_add_ref(this: *mut ReentrantCond) -> ULONG {
                (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "win64" fn rc_release(this: *mut ReentrantCond) -> ULONG {
                (*this)
                    .refs
                    .fetch_sub(1, Ordering::AcqRel)
                    .saturating_sub(1)
            }
            unsafe extern "win64" fn rc_get_class_id(
                _this: *mut ReentrantCond,
                out: *mut Guid,
            ) -> HRESULT {
                out.write_unaligned(CLSID_LEAF_CONDITION);
                S_OK
            }
            unsafe extern "win64" fn rc_is_dirty(_this: *mut ReentrantCond) -> HRESULT {
                S_FALSE
            }
            unsafe extern "win64" fn rc_load(
                _this: *mut ReentrantCond,
                _pstm: *mut c_void,
            ) -> HRESULT {
                E_NOTIMPL
            }
            unsafe extern "win64" fn rc_save(
                this: *mut ReentrantCond,
                pstm: *mut c_void,
                _clear: BOOL,
            ) -> HRESULT {
                let target = (*this).filter_ptr;
                if !target.is_null() {
                    (*this).filter_ptr = null_mut();
                    let mut fl = 0u32;
                    assert_eq!(filter_get_type_flags(target, &mut fl), S_OK);
                    (*this).observed_flags = fl;
                    // Drop the caller's last external ref while Save is still in flight.
                    assert_eq!(filter_release(target), 0);
                }
                let zero = 0u32.to_le_bytes();
                stream_write_exact(pstm, &zero).err().unwrap_or(S_OK)
            }
            unsafe extern "win64" fn rc_size_max(
                _this: *mut ReentrantCond,
                _out: *mut u64,
            ) -> HRESULT {
                E_NOTIMPL
            }
            let rc_vtbl = register_vtable_once(&RE_COND_VTBL, || {
                [
                    rc_qi as *const () as usize,
                    rc_add_ref as *const () as usize,
                    rc_release as *const () as usize,
                    rc_get_class_id as *const () as usize,
                    rc_is_dirty as *const () as usize,
                    rc_load as *const () as usize,
                    rc_save as *const () as usize,
                    rc_size_max as *const () as usize,
                ]
            });
            let mut rcond = ReentrantCond {
                vtbl: rc_vtbl,
                refs: AtomicU32::new(1),
                filter_ptr: null_mut(),
                observed_flags: 0,
            };
            let mut rf: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Reentrant").as_ptr(),
                    null(),
                    &pk,
                    0x77,
                    (&raw mut rcond).cast(),
                    &IID_IFILTER_CONDITION,
                    &mut rf
                ),
                S_OK
            );
            rcond.filter_ptr = rf;
            let rstm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(filter_save(rf, rstm, TRUE), S_OK);
            assert_eq!(rcond.observed_flags, 0x77);
            assert!(!FILTERS.contains(rf as usize));
            assert_eq!(rcond.refs.load(Ordering::Acquire), 1);
            release_checked(rstm);

            // 2. Recursive callback reentry via QI -> SHCreateFilter must terminate cleanly.
            #[repr(C)]
            struct RecQiObj {
                vtbl: *const usize,
                pk: PropertyKey,
                calls: AtomicUsize,
            }
            static REC_QI_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            unsafe extern "win64" fn rec_qi(
                this: *mut RecQiObj,
                _riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ppv.write_unaligned(null_mut());
                (*this).calls.fetch_add(1, Ordering::Relaxed);
                let mut inner: *mut c_void = null_mut();
                let hr = sh_create_filter(
                    to_wide_z("Rec").as_ptr(),
                    null(),
                    &(*this).pk,
                    0,
                    this.cast(),
                    &IID_IFILTER_CONDITION,
                    &mut inner,
                );
                if !inner.is_null() {
                    release_checked(inner);
                }
                hr
            }
            unsafe extern "win64" fn rec_noop(_this: *mut RecQiObj) -> ULONG {
                1
            }
            let rec_vtbl = register_vtable_once(&REC_QI_VTBL, || {
                [
                    rec_qi as *const () as usize,
                    rec_noop as *const () as usize,
                    rec_noop as *const () as usize,
                ]
            });
            let mut rec_obj = RecQiObj {
                vtbl: rec_vtbl,
                pk,
                calls: AtomicUsize::new(0),
            };
            let mut rec_out: *mut c_void = null_mut();
            assert_eq!(
                sh_create_filter(
                    to_wide_z("Rec").as_ptr(),
                    null(),
                    &pk,
                    0,
                    (&raw mut rec_obj).cast(),
                    &IID_IFILTER_CONDITION,
                    &mut rec_out
                ),
                E_FAIL
            );
            assert!(rec_out.is_null());
            assert!(rec_obj.calls.load(Ordering::Relaxed) <= MAX_CALLBACK_DEPTH);

            // 3. DAG Save amplification (depth 10 < 32, 2^9 = 512 > MAX_CUMULATIVE_FILTERS = 256)
            //    must be stopped by the cumulative filter budget.
            let leaf_cond = new_mock_cond(CLSID_LEAF_CONDITION, b"dag", true, &live);
            let mut dag = Vec::new();
            for i in 0..10 {
                let mut f: *mut c_void = null_mut();
                let label = to_wide_z(&format!("Dag{i}"));
                assert_eq!(
                    sh_create_filter(
                        label.as_ptr(),
                        null(),
                        &pk,
                        i as u32,
                        leaf_cond.cast(),
                        &IID_IFILTER_CONDITION,
                        &mut f
                    ),
                    S_OK
                );
                dag.push(f);
            }
            for i in 0..9 {
                let mut c: *mut c_void = null_mut();
                assert_eq!(filter_qi(dag[i], &IID_IOBJECT_COLLECTION, &mut c), S_OK);
                assert_eq!(coll_add_object(c, dag[i + 1]), S_OK);
                assert_eq!(coll_add_object(c, dag[i + 1]), S_OK);
                release_checked(c);
            }
            let dag_stm = shlwapi::SHCreateMemStream(null(), 0);
            assert_eq!(filter_save(dag[0], dag_stm, TRUE), E_FAIL);
            release_checked(dag_stm);
            for f in dag {
                release_checked(f);
            }

            // 4. Nested serialized Load amplification (> MAX_CUMULATIVE_FILTERS total objects in
            //    a 2-level nested stream: 1 root + 20 mid * 15 leaves = 321 > 256) must fail cleanly.
            let mut co = CoGuard::new();
            co.register(CLSID_LEAF_CONDITION, S_OK, &live);
            let mut cond_payload = CLSID_LEAF_CONDITION.to_bytes().to_vec();
            cond_payload.extend_from_slice(&0u32.to_le_bytes());

            let leaf_pkt = encode_filter_property_store(
                &to_wide_z("L")[..1],
                None,
                &pk,
                0,
                &cond_payload,
                None,
            )
            .unwrap();
            let mut leaf_framed = (leaf_pkt.len() as u32).to_le_bytes().to_vec();
            leaf_framed.extend_from_slice(&leaf_pkt);

            let mut mid_filters_stream = 15u32.to_le_bytes().to_vec();
            for _ in 0..15 {
                mid_filters_stream.extend_from_slice(&leaf_framed);
            }
            let mid_pkt = encode_filter_property_store(
                &to_wide_z("M")[..1],
                None,
                &pk,
                0,
                &cond_payload,
                Some(&mid_filters_stream),
            )
            .unwrap();
            let mut mid_framed = (mid_pkt.len() as u32).to_le_bytes().to_vec();
            mid_framed.extend_from_slice(&mid_pkt);

            let mut root_filters_stream = 20u32.to_le_bytes().to_vec();
            for _ in 0..20 {
                root_filters_stream.extend_from_slice(&mid_framed);
            }
            let root_pkt = encode_filter_property_store(
                &to_wide_z("R")[..1],
                None,
                &pk,
                0,
                &cond_payload,
                Some(&root_filters_stream),
            )
            .unwrap();
            let mut root_framed = (root_pkt.len() as u32).to_le_bytes().to_vec();
            root_framed.extend_from_slice(&root_pkt);

            let amp_stm =
                shlwapi::SHCreateMemStream(root_framed.as_ptr(), root_framed.len() as u32);
            let mut amp_out: *mut c_void = null_mut();
            assert_eq!(
                sh_load_filter_from_stream(amp_stm, &IID_IFILTER_CONDITION, &mut amp_out),
                HRESULT_INVALID_DATA
            );
            assert!(amp_out.is_null());
            release_checked(amp_stm);

            mock_cond_release(leaf_cond);
            assert_eq!(live.load(Ordering::Acquire), 0);
        }
    }
}
