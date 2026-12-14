//! Verified `windows.storage.dll` structured query condition construction
//! ordinals:
//! - `#814`: `SHCreateLeafConditionEx`
//! - `#815`: `SHCreateAndOrConditionEx`
//! - `#816`: `SHCreateAndOrCondition`
//! - `#817`: `SHCreateLeafCondition`
//! - `#825`: `SHCombineMultipleConditions`
//! - `#830`: `SHCreateNotConditionEx`
//! - `#844`: `SHCreateNotCondition`
//! - `#845`: `CreateConditionRange`
//! - `#847`: `SHCombineMultipleConditionsEx`
//! - `#849`: `SHCreateConditionFactory`
//!
//! ABI, vtable slot offsets, and semantics verified read-only via
//! `llvm-objdump -p/-d` against the Windows x64 `windows.storage.dll` reference,
//! Microsoft public PDB RVA map (`storage1.map`), and Windows SDK
//! `structuredquerycondition.h` / `structuredquery.h` / `objectarray.h`.
//!
//! All `*Ex` entry points dispatch through the caller-supplied guest or native
//! `IConditionFactory2` COM vtable. The non-`Ex` helpers and
//! `SHCreateConditionFactory` first query `ole32::CoCreateInstance` for
//! `CLSID_ConditionFactory` (so guest `CoRegisterClassObject` factories take
//! precedence) and fall back to a built-in native `IConditionFactory2` /
//! `ICondition2` / `IObjectCollection` / `IEnumUnknown` implementation only
//! when `CLSID_ConditionFactory` is unregistered (`REGDB_E_CLASSNOTREG`).

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, register_vtable_once, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::ole32::{self, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::propsys;
use crate::misc::shell32;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT,
    LPCWSTR, LPWSTR, S_FALSE, S_OK, UINT, ULONG,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified COM CLSIDs, IIDs, and structured-query constants
// ---------------------------------------------------------------------------

/// `CLSID_ConditionFactory` (`windows.storage.dll` `.rdata` `0x1806b5c00`).
pub(crate) const CLSID_CONDITION_FACTORY: Guid = guid("934d4698-6a59-48f8-9f29-9fb30670320e");
/// `IID_IConditionFactory` (`structuredquery.h`).
pub(crate) const IID_ICONDITION_FACTORY: Guid = guid("a5efe073-b16f-474f-9f3e-9f8b497a3e08");
/// `IID_IConditionFactory2` (`windows.storage.dll` `.rdata` `0x1806b5bf0`).
pub(crate) const IID_ICONDITION_FACTORY2: Guid = guid("71d222e1-432f-429e-8c13-b6dafde5077a");
/// `IID_ICondition` (`windows.storage.dll` `.rdata` `0x1806ba3d0`).
pub(crate) const IID_ICONDITION: Guid = guid("0fc988d4-c935-4b97-a973-46282ea175c8");
/// `IID_ICondition2` (`windows.storage.dll` `.rdata` `0x1806bd988`).
pub(crate) const IID_ICONDITION2: Guid = guid("0db8851d-2e5b-47eb-9208-d28c325a01d7");
/// `IID_IRichChunk` (`structuredquerycondition.h`).
pub(crate) const IID_IRICH_CHUNK: Guid = guid("4fdef69c-dbc9-454e-9910-b34f3c64b510");
/// `IID_IObjectArray` (`objectarray.idl`).
pub(crate) const IID_IOBJECT_ARRAY: Guid = guid("92ca9dcd-5622-4bba-a805-5e9f541bd8c9");
/// `IID_IObjectCollection` (`windows.storage.dll` `.rdata` `0x1806b63d8`).
pub(crate) const IID_IOBJECT_COLLECTION: Guid = guid("5632b1a4-e38a-400a-928a-d4cd63230295");
/// `IID_IEnumUnknown` (`unknwn.idl`).
const IID_IENUM_UNKNOWN: Guid = guid("00000100-0000-0000-c000-000000000046");
/// `IID_IPersist` (`objidl.idl`).
const IID_IPERSIST: Guid = guid("0000010c-0000-0000-c000-000000000046");
/// `IID_IPersistStream` (`objidl.idl`).
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");

const CLSCTX_INPROC_SERVER: u32 = 1;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;

const CT_AND_CONDITION: u32 = 0;
const CT_OR_CONDITION: u32 = 1;
const CT_NOT_CONDITION: u32 = 2;
const CT_LEAF_CONDITION: u32 = 3;

const COP_IMPLICIT: u32 = 0;
const COP_LESSTHAN: u32 = 3;
const COP_GREATERTHAN: u32 = 4;
const COP_LESSTHANOREQUAL: u32 = 5;
const COP_GREATERTHANOREQUAL: u32 = 6;
const COP_APPLICATION_SPECIFIC: u32 = 14;

const CONDITION_CREATION_DEFAULT: u32 = 0;
const CONDITION_CREATION_SIMPLIFY: u32 = 0x1;

const SQRO_DONT_RESOLVE_DATETIME: u32 = 0x1;
const SQRO_DONT_SIMPLIFY_CONDITION_TREES: u32 = 0x4;
const SQRO_DONT_RESOLVE_RANGES: u32 = 0x10;

const VT_EMPTY: u16 = 0;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R8: u16 = 5;
const VT_BOOL: u16 = 11;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;

const PROPVARIANT_SIZE: usize = 24;
const PROPERTYKEY_SIZE: usize = 20;
const MAX_WIDE_INPUT: usize = 32768;
const MAX_RANGE_CHARS: usize = 1023;
const MAX_CONDITION_DEPTH: usize = 64;

/// Semantic types excluded from range-notation folding in `CreateConditionRange`
/// (`windows.storage.dll` helper `0x180373b4c`, table `0x18068fa20`).
const NON_RANGE_SEMANTIC_TYPES: &[&str] = &[
    "System.StructuredQueryType.SortKeyDescription",
    "System.StructuredQueryType.AnyBitsSet",
    "System.StructuredQueryType.AllBitsSet",
];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct PropertyKey {
    pub fmtid: Guid,
    pub pid: u32,
}

const _: () = assert!(std::mem::size_of::<PropertyKey>() == PROPERTYKEY_SIZE);

// ---------------------------------------------------------------------------
// Guest memory, pointer, string, and COM vtable validation helpers
// ---------------------------------------------------------------------------

#[inline]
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

#[inline]
unsafe fn init_out_ptr(ppv: *mut *mut c_void) -> Result<(), HRESULT> {
    if ppv.is_null()
        || !shell32::accessible(ppv.cast::<u8>(), std::mem::size_of::<*mut c_void>(), true)
    {
        return Err(E_POINTER);
    }
    ppv.write_unaligned(null_mut());
    Ok(())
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

#[inline]
unsafe fn read_propvar_bytes_checked(ptr: *const u8) -> Result<[u8; PROPVARIANT_SIZE], HRESULT> {
    if ptr.is_null() || !shell32::accessible(ptr, PROPVARIANT_SIZE, false) {
        return Err(E_INVALIDARG);
    }
    let mut raw = [0u8; PROPVARIANT_SIZE];
    std::ptr::copy_nonoverlapping(ptr, raw.as_mut_ptr(), PROPVARIANT_SIZE);
    let vt = u16::from_le_bytes([raw[0], raw[1]]);
    if vt == VT_LPWSTR {
        let p = u64::from_le_bytes(raw[8..16].try_into().unwrap()) as LPCWSTR;
        if !p.is_null() {
            shell32::checked_units(p, MAX_WIDE_INPUT).map_err(|_| E_INVALIDARG)?;
        }
    } else if vt == VT_LPSTR {
        let p = u64::from_le_bytes(raw[8..16].try_into().unwrap()) as *const u8;
        if !p.is_null() {
            shell32::checked_units(p, MAX_WIDE_INPUT).map_err(|_| E_INVALIDARG)?;
        }
    } else if !matches!(vt, 0..=7 | 10 | 11 | 14 | 16..=23 | 64) {
        // Only inline scalar types (including FILETIME) and the checked
        // strings above. PropVariantCopy would follow arbitrary nested
        // pointers or invoke a guest AddRef for other discriminants.
        return Err(E_INVALIDARG);
    }
    Ok(raw)
}

unsafe fn read_optional_wide(ptr: LPCWSTR) -> Result<Option<Vec<u16>>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let units = shell32::checked_units(ptr, MAX_WIDE_INPUT).map_err(|_| E_INVALIDARG)?;
    Ok(Some(units))
}

unsafe fn alloc_cotask_wide_units(units: &[u16]) -> Result<LPWSTR, HRESULT> {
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

unsafe fn alloc_cotask_str(s: &str) -> Result<LPWSTR, HRESULT> {
    let units: Vec<u16> = s.encode_utf16().collect();
    alloc_cotask_wide_units(&units)
}

/// Invoke a 12-argument COM vtable slot (such as `IConditionFactory2::CreateLeaf`,
/// slot 14 = offset `0x70`) through `crate::call_guest12`.
unsafe fn call_com_slot12(obj: *mut c_void, slot: usize, args: [u64; 11]) -> HRESULT {
    if !readable_iface(obj, slot + 1) {
        return E_INVALIDARG;
    }
    let vtbl = (obj as *const *const usize).read_unaligned();
    let method = vtbl.add(slot).read_unaligned();
    if method == 0 {
        return E_NOTIMPL;
    }
    let full = [
        obj as u64, args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7],
        args[8], args[9], args[10],
    ];
    match crate::call_guest12(method, full) {
        Some(ret) => ret as HRESULT,
        None => E_NOTIMPL,
    }
}

/// Invoke a COM vtable slot with up to 7 arguments beyond `this`.
unsafe fn call_com_slot_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    if !readable_iface(obj, slot + 1) {
        return E_INVALIDARG;
    }
    match com_call_slot_raw(obj, slot, args) {
        Some(ret) => ret as HRESULT,
        None => E_NOTIMPL,
    }
}

/// Format an `f64` matching MSVC `%g` (6 significant digits, strip trailing fractional zeros).
fn format_msvc_g(val: f64) -> String {
    if val.is_nan() {
        return "nan".to_string();
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            "-inf"
        } else {
            "inf"
        }
        .to_string();
    }
    if val == 0.0 {
        return if val.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let neg = val.is_sign_negative();
    let abs = val.abs();
    let exp = abs.log10().floor() as i32;
    let body = if (-4..6).contains(&exp) {
        let frac = (5 - exp).max(0) as usize;
        let mut s = format!("{abs:.frac$}");
        if s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
        }
        s
    } else {
        let sci = format!("{abs:.5e}");
        if let Some((mant, epart)) = sci.split_once('e') {
            let mut m = mant.to_string();
            if m.contains('.') {
                while m.ends_with('0') {
                    m.pop();
                }
                if m.ends_with('.') {
                    m.pop();
                }
            }
            let e_val: i32 = epart.parse().unwrap_or(0);
            let sign = if e_val < 0 { '-' } else { '+' };
            format!("{m}e{sign}{:02}", e_val.abs())
        } else {
            sci
        }
    };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

// ---------------------------------------------------------------------------
// Deep-owned 24-byte Win64 PROPVARIANT wrapper
// ---------------------------------------------------------------------------

struct OwnedPropVariant([u8; PROPVARIANT_SIZE]);

impl Drop for OwnedPropVariant {
    fn drop(&mut self) {
        unsafe {
            let _ = ole32::PropVariantClear(self.0.as_mut_ptr());
        }
    }
}

impl OwnedPropVariant {
    const fn empty() -> Self {
        Self([0u8; PROPVARIANT_SIZE])
    }

    fn from_i32(v: i32) -> Self {
        let mut raw = [0u8; PROPVARIANT_SIZE];
        raw[0..2].copy_from_slice(&VT_I4.to_le_bytes());
        raw[8..12].copy_from_slice(&v.to_le_bytes());
        Self(raw)
    }

    fn from_i64(v: i64) -> Self {
        let mut raw = [0u8; PROPVARIANT_SIZE];
        raw[0..2].copy_from_slice(&VT_I8.to_le_bytes());
        raw[8..16].copy_from_slice(&v.to_le_bytes());
        Self(raw)
    }

    fn from_u64(v: u64) -> Self {
        let mut raw = [0u8; PROPVARIANT_SIZE];
        raw[0..2].copy_from_slice(&VT_UI8.to_le_bytes());
        raw[8..16].copy_from_slice(&v.to_le_bytes());
        Self(raw)
    }

    fn from_f64(v: f64) -> Self {
        let mut raw = [0u8; PROPVARIANT_SIZE];
        raw[0..2].copy_from_slice(&VT_R8.to_le_bytes());
        raw[8..16].copy_from_slice(&v.to_bits().to_le_bytes());
        Self(raw)
    }

    fn from_bool(v: bool) -> Self {
        let mut raw = [0u8; PROPVARIANT_SIZE];
        raw[0..2].copy_from_slice(&VT_BOOL.to_le_bytes());
        let vb: i16 = if v { -1 } else { 0 };
        raw[8..10].copy_from_slice(&vb.to_le_bytes());
        Self(raw)
    }

    unsafe fn from_wide_units(units: &[u16]) -> Result<Self, HRESULT> {
        let mem = alloc_cotask_wide_units(units)?;
        let mut raw = [0u8; PROPVARIANT_SIZE];
        raw[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
        raw[8..16].copy_from_slice(&(mem as u64).to_le_bytes());
        Ok(Self(raw))
    }

    unsafe fn copy_from_guest(src: *const u8) -> Result<Self, HRESULT> {
        let aligned_src = read_propvar_bytes_checked(src)?;
        let mut dst = [0u8; PROPVARIANT_SIZE];
        let hr = ole32::PropVariantCopy(dst.as_mut_ptr(), aligned_src.as_ptr());
        if hr < 0 {
            return Err(hr);
        }
        Ok(Self(dst))
    }

    unsafe fn try_clone(&self) -> Result<Self, HRESULT> {
        let mut dst = [0u8; PROPVARIANT_SIZE];
        let hr = ole32::PropVariantCopy(dst.as_mut_ptr(), self.0.as_ptr());
        if hr < 0 {
            return Err(hr);
        }
        Ok(Self(dst))
    }

    unsafe fn copy_to_guest(&self, dst: *mut u8) -> Result<(), HRESULT> {
        if dst.is_null() || !shell32::accessible(dst, PROPVARIANT_SIZE, true) {
            return Err(E_POINTER);
        }
        let mut tmp = [0u8; PROPVARIANT_SIZE];
        let hr = ole32::PropVariantCopy(tmp.as_mut_ptr(), self.0.as_ptr());
        if hr < 0 {
            return Err(hr);
        }
        std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, PROPVARIANT_SIZE);
        Ok(())
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }
}

// ---------------------------------------------------------------------------
// Object 1: `IObjectCollection` / `IObjectArray` (9 vtable slots)
// ---------------------------------------------------------------------------

struct ObjectCollectionInner {
    items: Mutex<Vec<Arc<ComPtr>>>,
}

type ObjectCollectionObj = ComObj<ObjectCollectionInner>;

static OBJECT_COLLECTION_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

fn object_collection_vtbl() -> *const usize {
    register_vtable_once(&OBJECT_COLLECTION_VTBL, || {
        [
            oc_qi as *const () as usize,
            com_add_ref::<ObjectCollectionInner> as *const () as usize,
            com_release::<ObjectCollectionInner> as *const () as usize,
            oc_get_count as *const () as usize,
            oc_get_at as *const () as usize,
            oc_add_object as *const () as usize,
            oc_add_from_array as *const () as usize,
            oc_remove_object_at as *const () as usize,
            oc_clear as *const () as usize,
        ]
    })
}

fn create_object_collection(items: Vec<ComPtr>) -> *mut ObjectCollectionObj {
    let wrapped = items.into_iter().map(Arc::new).collect();
    ComObj::new(
        object_collection_vtbl(),
        ObjectCollectionInner {
            items: Mutex::new(wrapped),
        },
    )
}

unsafe extern "win64" fn oc_qi(
    this: *mut ObjectCollectionObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let mut out: *mut c_void = null_mut();
    let hr = qi_helper(
        this,
        &iid,
        &mut out,
        &[IID_IOBJECT_ARRAY, IID_IOBJECT_COLLECTION],
    );
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

unsafe extern "win64" fn oc_get_count(
    this: *mut ObjectCollectionObj,
    pc_objects: *mut UINT,
) -> HRESULT {
    if pc_objects.is_null() || !shell32::accessible(pc_objects, 1, true) {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let count = ComObj::inner(this)
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len() as UINT;
    pc_objects.write_unaligned(count);
    S_OK
}

unsafe extern "win64" fn oc_get_at(
    this: *mut ObjectCollectionObj,
    ui_index: UINT,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if this.is_null() {
        return E_INVALIDARG;
    }
    let entry = {
        let guard = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(ui_index as usize) else {
            return E_INVALIDARG;
        };
        Arc::clone(entry)
    };
    let mut out: *mut c_void = null_mut();
    let hr = com_call_qi(entry.as_ptr(), &iid, &mut out);
    drop(entry);
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

unsafe extern "win64" fn oc_add_object(
    this: *mut ObjectCollectionObj,
    punk: *mut c_void,
) -> HRESULT {
    if this.is_null() || !readable_iface(punk, 3) {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(punk) else {
        return E_INVALIDARG;
    };
    ComObj::inner(this)
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(retained));
    S_OK
}

unsafe extern "win64" fn oc_add_from_array(
    this: *mut ObjectCollectionObj,
    poa_source: *mut c_void,
) -> HRESULT {
    if this.is_null() || !readable_iface(poa_source, 5) {
        return E_INVALIDARG;
    }
    let mut count: UINT = 0;
    let hr = call_com_slot_hr(poa_source, 3, &[&mut count as *mut UINT as u64]);
    if hr < 0 {
        return hr;
    }
    let mut fetched: Vec<Arc<ComPtr>> = Vec::with_capacity(count as usize);
    let iid_unk = IID_IUnknown;
    for i in 0..count {
        let mut item: *mut c_void = null_mut();
        let hr = call_com_slot_hr(
            poa_source,
            4,
            &[
                i as u64,
                &iid_unk as *const Guid as u64,
                &mut item as *mut *mut c_void as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        if let Some(cp) = ComPtr::from_raw(item) {
            fetched.push(Arc::new(cp));
        }
    }
    ComObj::inner(this)
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(fetched);
    S_OK
}

unsafe extern "win64" fn oc_remove_object_at(
    this: *mut ObjectCollectionObj,
    ui_index: UINT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut guard = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if (ui_index as usize) >= guard.len() {
            return E_INVALIDARG;
        }
        guard.remove(ui_index as usize)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn oc_clear(this: *mut ObjectCollectionObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let drained = {
        let mut guard = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    drop(drained);
    S_OK
}

// ---------------------------------------------------------------------------
// Object 2: `IEnumUnknown` (7 vtable slots) for `ICondition::GetSubConditions`
// ---------------------------------------------------------------------------

struct EnumUnknownInner {
    items: Arc<Vec<ComPtr>>,
    pos: Mutex<usize>,
}

type EnumUnknownObj = ComObj<EnumUnknownInner>;

static ENUM_UNKNOWN_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn enum_unknown_vtbl() -> *const usize {
    register_vtable_once(&ENUM_UNKNOWN_VTBL, || {
        [
            eu_qi as *const () as usize,
            com_add_ref::<EnumUnknownInner> as *const () as usize,
            com_release::<EnumUnknownInner> as *const () as usize,
            eu_next as *const () as usize,
            eu_skip as *const () as usize,
            eu_reset as *const () as usize,
            eu_clone as *const () as usize,
        ]
    })
}

fn create_enum_unknown(items: Arc<Vec<ComPtr>>, pos: usize) -> *mut EnumUnknownObj {
    ComObj::new(
        enum_unknown_vtbl(),
        EnumUnknownInner {
            items,
            pos: Mutex::new(pos),
        },
    )
}

unsafe extern "win64" fn eu_qi(
    this: *mut EnumUnknownObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let mut out: *mut c_void = null_mut();
    let hr = qi_helper(this, &iid, &mut out, &[IID_IENUM_UNKNOWN]);
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

unsafe extern "win64" fn eu_next(
    this: *mut EnumUnknownObj,
    celt: ULONG,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut ULONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    if !pcelt_fetched.is_null() {
        if !shell32::accessible(pcelt_fetched, 1, true) {
            return E_POINTER;
        }
        pcelt_fetched.write_unaligned(0);
    }
    if celt > 0 && (rgelt.is_null() || !shell32::accessible(rgelt, celt as usize, true)) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let (start, count) = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.items.len().saturating_sub(*pos);
        let take = avail.min(celt as usize);
        let start = *pos;
        *pos += take;
        (start, take)
    };
    for i in 0..count {
        let raw = inner.items[start + i].as_ptr();
        com_call_add_ref(raw);
        rgelt.add(i).write_unaligned(raw);
    }
    if !pcelt_fetched.is_null() {
        pcelt_fetched.write_unaligned(count as ULONG);
    }
    if count == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn eu_skip(this: *mut EnumUnknownObj, celt: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.items.len().saturating_sub(*pos);
    let step = avail.min(celt as usize);
    *pos += step;
    if step == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn eu_reset(this: *mut EnumUnknownObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .pos
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn eu_clone(this: *mut EnumUnknownObj, ppenum: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppenum) {
        return hr;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let clone = create_enum_unknown(Arc::clone(&inner.items), pos);
    ppenum.write_unaligned(clone as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// Object 3: `ICondition2` / `ICondition` / `IPersistStream` (17 vtable slots)
// ---------------------------------------------------------------------------

enum ConditionKind {
    And(Arc<Vec<ComPtr>>),
    Or(Arc<Vec<ComPtr>>),
    Not(ComPtr),
    Leaf {
        propkey: PropertyKey,
        prop_name: Option<Vec<u16>>,
        op: u32,
        value: OwnedPropVariant,
        value_type: Option<Vec<u16>>,
        locale: Option<Vec<u16>>,
        prop_term: Option<ComPtr>,
        op_term: Option<ComPtr>,
        val_term: Option<ComPtr>,
    },
}

struct ConditionInner {
    kind: ConditionKind,
}

type ConditionObj = ComObj<ConditionInner>;

static CONDITION_VTBL: OnceLock<[usize; 17]> = OnceLock::new();

fn condition_vtbl() -> *const usize {
    register_vtable_once(&CONDITION_VTBL, || {
        [
            cond_qi as *const () as usize,
            com_add_ref::<ConditionInner> as *const () as usize,
            com_release::<ConditionInner> as *const () as usize,
            cond_get_class_id as *const () as usize,
            cond_is_dirty as *const () as usize,
            cond_load as *const () as usize,
            cond_save as *const () as usize,
            cond_get_size_max as *const () as usize,
            cond_get_condition_type as *const () as usize,
            cond_get_sub_conditions as *const () as usize,
            cond_get_comparison_info as *const () as usize,
            cond_get_value_type as *const () as usize,
            cond_get_value_normalization as *const () as usize,
            cond_get_input_terms as *const () as usize,
            cond_clone as *const () as usize,
            cond_get_locale as *const () as usize,
            cond_get_leaf_condition_info as *const () as usize,
        ]
    })
}

unsafe fn create_condition_for_iid(
    kind: ConditionKind,
    riid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(condition_vtbl(), ConditionInner { kind });
    let mut out: *mut c_void = null_mut();
    let hr = qi_helper(
        obj,
        riid,
        &mut out,
        &[
            IID_IPERSIST,
            IID_IPERSIST_STREAM,
            IID_ICONDITION,
            IID_ICONDITION2,
        ],
    );
    ComObj::release(obj);
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

unsafe extern "win64" fn cond_qi(
    this: *mut ConditionObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let mut out: *mut c_void = null_mut();
    let hr = qi_helper(
        this,
        &iid,
        &mut out,
        &[
            IID_IPERSIST,
            IID_IPERSIST_STREAM,
            IID_ICONDITION,
            IID_ICONDITION2,
        ],
    );
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

unsafe extern "win64" fn cond_get_class_id(
    _this: *mut ConditionObj,
    p_class_id: *mut Guid,
) -> HRESULT {
    if p_class_id.is_null() || !shell32::accessible(p_class_id.cast::<u8>(), 16, true) {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cond_is_dirty(_this: *mut ConditionObj) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn cond_load(_this: *mut ConditionObj, _p_stm: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cond_save(
    _this: *mut ConditionObj,
    _p_stm: *mut c_void,
    _f_clear_dirty: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cond_get_size_max(
    _this: *mut ConditionObj,
    _pcb_size: *mut u64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cond_get_condition_type(
    this: *mut ConditionObj,
    p_node_type: *mut u32,
) -> HRESULT {
    if p_node_type.is_null() || !shell32::accessible(p_node_type, 1, true) {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ct = match ComObj::inner(this).kind {
        ConditionKind::And(_) => CT_AND_CONDITION,
        ConditionKind::Or(_) => CT_OR_CONDITION,
        ConditionKind::Not(_) => CT_NOT_CONDITION,
        ConditionKind::Leaf { .. } => CT_LEAF_CONDITION,
    };
    p_node_type.write_unaligned(ct);
    S_OK
}

unsafe extern "win64" fn cond_get_sub_conditions(
    this: *mut ConditionObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if this.is_null() {
        return E_INVALIDARG;
    }
    match &ComObj::inner(this).kind {
        ConditionKind::Leaf { .. } => E_FAIL,
        ConditionKind::Not(sub) => {
            if iid == IID_IENUM_UNKNOWN {
                let items = Arc::new(vec![sub.clone()]);
                let en = create_enum_unknown(items, 0);
                ppv.write_unaligned(en as *mut c_void);
                S_OK
            } else if iid == IID_IOBJECT_ARRAY || iid == IID_IOBJECT_COLLECTION {
                let col = create_object_collection(vec![sub.clone()]);
                ppv.write_unaligned(col as *mut c_void);
                S_OK
            } else {
                let mut out: *mut c_void = null_mut();
                let hr = com_call_qi(sub.as_ptr(), &iid, &mut out);
                if hr >= 0 {
                    ppv.write_unaligned(out);
                }
                hr
            }
        }
        ConditionKind::And(items) | ConditionKind::Or(items) => {
            if iid == IID_IENUM_UNKNOWN || iid == IID_IUnknown {
                let en = create_enum_unknown(Arc::clone(items), 0);
                ppv.write_unaligned(en as *mut c_void);
                S_OK
            } else if iid == IID_IOBJECT_ARRAY || iid == IID_IOBJECT_COLLECTION {
                let mut cloned = Vec::with_capacity(items.len());
                for item in items.iter() {
                    cloned.push(item.clone());
                }
                let col = create_object_collection(cloned);
                ppv.write_unaligned(col as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
    }
}

unsafe fn format_property_name(
    propkey: &PropertyKey,
    explicit: Option<&[u16]>,
) -> Result<LPWSTR, HRESULT> {
    if let Some(units) = explicit {
        return alloc_cotask_wide_units(units);
    }
    if propkey.fmtid == Guid::ZERO && propkey.pid == 0 {
        return Ok(null_mut());
    }
    let mut name: LPWSTR = null_mut();
    let hr =
        propsys::PSGetNameFromPropertyKey(propkey as *const PropertyKey as *const u8, &mut name);
    if hr >= 0 && !name.is_null() {
        return Ok(name);
    }
    let g = propkey.fmtid;
    let formatted = format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}} {}",
        g.d1,
        g.d2,
        g.d3,
        g.d4[0],
        g.d4[1],
        g.d4[2],
        g.d4[3],
        g.d4[4],
        g.d4[5],
        g.d4[6],
        g.d4[7],
        propkey.pid
    );
    alloc_cotask_str(&formatted)
}

unsafe extern "win64" fn cond_get_comparison_info(
    this: *mut ConditionObj,
    ppsz_property_name: *mut LPWSTR,
    pcop: *mut u32,
    ppropvar: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !ppsz_property_name.is_null() {
        if !shell32::accessible(ppsz_property_name, 1, true) {
            return E_POINTER;
        }
        ppsz_property_name.write_unaligned(null_mut());
    }
    if !pcop.is_null() && !shell32::accessible(pcop, 1, true) {
        return E_POINTER;
    }
    if !ppropvar.is_null() && !shell32::accessible(ppropvar, PROPVARIANT_SIZE, true) {
        return E_POINTER;
    }
    let ConditionKind::Leaf {
        propkey,
        prop_name,
        op,
        value,
        ..
    } = &ComObj::inner(this).kind
    else {
        return E_FAIL;
    };
    let allocated_name = if !ppsz_property_name.is_null() {
        match format_property_name(propkey, prop_name.as_deref()) {
            Ok(p) => p,
            Err(hr) => return hr,
        }
    } else {
        null_mut()
    };
    if !ppropvar.is_null() {
        if let Err(hr) = value.copy_to_guest(ppropvar) {
            if !allocated_name.is_null() {
                CoTaskMemFree(allocated_name as *mut c_void);
            }
            return hr;
        }
    }
    if !ppsz_property_name.is_null() {
        ppsz_property_name.write_unaligned(allocated_name);
    }
    if !pcop.is_null() {
        pcop.write_unaligned(*op);
    }
    S_OK
}

unsafe extern "win64" fn cond_get_value_type(
    this: *mut ConditionObj,
    ppsz_value_type_name: *mut LPWSTR,
) -> HRESULT {
    if ppsz_value_type_name.is_null() || !shell32::accessible(ppsz_value_type_name, 1, true) {
        return E_POINTER;
    }
    ppsz_value_type_name.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ConditionKind::Leaf { value_type, .. } = &ComObj::inner(this).kind else {
        return E_FAIL;
    };
    if let Some(units) = value_type {
        match alloc_cotask_wide_units(units) {
            Ok(mem) => ppsz_value_type_name.write_unaligned(mem),
            Err(hr) => return hr,
        }
    }
    S_OK
}

unsafe extern "win64" fn cond_get_value_normalization(
    this: *mut ConditionObj,
    ppsz_normalization: *mut LPWSTR,
) -> HRESULT {
    if ppsz_normalization.is_null() || !shell32::accessible(ppsz_normalization, 1, true) {
        return E_POINTER;
    }
    ppsz_normalization.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ConditionKind::Leaf { value, .. } = &ComObj::inner(this).kind else {
        return E_FAIL;
    };
    let mut mem: LPWSTR = null_mut();
    let hr = propsys::PropVariantToStringAlloc(value.as_ptr(), &mut mem);
    if hr >= 0 {
        if mem.is_null() {
            match alloc_cotask_wide_units(&[]) {
                Ok(empty) => ppsz_normalization.write_unaligned(empty),
                Err(eh) => return eh,
            }
        } else {
            ppsz_normalization.write_unaligned(mem);
        }
        S_OK
    } else {
        match alloc_cotask_wide_units(&[]) {
            Ok(empty) => {
                ppsz_normalization.write_unaligned(empty);
                S_OK
            }
            Err(eh) => eh,
        }
    }
}

unsafe extern "win64" fn cond_get_input_terms(
    this: *mut ConditionObj,
    pp_property_term: *mut *mut c_void,
    pp_operation_term: *mut *mut c_void,
    pp_value_term: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    for out in [pp_property_term, pp_operation_term, pp_value_term] {
        if !out.is_null() {
            if !shell32::accessible(out, 1, true) {
                return E_POINTER;
            }
            out.write_unaligned(null_mut());
        }
    }
    let ConditionKind::Leaf {
        prop_term,
        op_term,
        val_term,
        ..
    } = &ComObj::inner(this).kind
    else {
        return E_FAIL;
    };
    if !pp_property_term.is_null() {
        if let Some(t) = prop_term {
            com_call_add_ref(t.as_ptr());
            pp_property_term.write_unaligned(t.as_ptr());
        }
    }
    if !pp_operation_term.is_null() {
        if let Some(t) = op_term {
            com_call_add_ref(t.as_ptr());
            pp_operation_term.write_unaligned(t.as_ptr());
        }
    }
    if !pp_value_term.is_null() {
        if let Some(t) = val_term {
            com_call_add_ref(t.as_ptr());
            pp_value_term.write_unaligned(t.as_ptr());
        }
    }
    S_OK
}

thread_local! {
    static CLONE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct CloneDepthGuard;

impl CloneDepthGuard {
    fn enter() -> Option<Self> {
        CLONE_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_CONDITION_DEPTH {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for CloneDepthGuard {
    fn drop(&mut self) {
        CLONE_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

unsafe fn clone_child_condition(ptr: *mut c_void) -> Result<ComPtr, HRESULT> {
    if !readable_iface(ptr, 15) {
        return Err(E_INVALIDARG);
    }
    let mut cloned: *mut c_void = null_mut();
    let hr = call_com_slot_hr(ptr, 14, &[&mut cloned as *mut *mut c_void as u64]);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(cloned).ok_or(E_FAIL)
}

unsafe extern "win64" fn cond_clone(this: *mut ConditionObj, ppc: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppc) {
        return hr;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(_depth_guard) = CloneDepthGuard::enter() else {
        return E_FAIL;
    };
    let cloned_kind = match &ComObj::inner(this).kind {
        ConditionKind::And(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match clone_child_condition(item.as_ptr()) {
                    Ok(c) => out.push(c),
                    Err(hr) => return hr,
                }
            }
            ConditionKind::And(Arc::new(out))
        }
        ConditionKind::Or(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match clone_child_condition(item.as_ptr()) {
                    Ok(c) => out.push(c),
                    Err(hr) => return hr,
                }
            }
            ConditionKind::Or(Arc::new(out))
        }
        ConditionKind::Not(sub) => match clone_child_condition(sub.as_ptr()) {
            Ok(c) => ConditionKind::Not(c),
            Err(hr) => return hr,
        },
        ConditionKind::Leaf {
            propkey,
            prop_name,
            op,
            value,
            value_type,
            locale,
            prop_term,
            op_term,
            val_term,
        } => {
            let value_copy = match value.try_clone() {
                Ok(v) => v,
                Err(hr) => return hr,
            };
            ConditionKind::Leaf {
                propkey: *propkey,
                prop_name: prop_name.clone(),
                op: *op,
                value: value_copy,
                value_type: value_type.clone(),
                locale: locale.clone(),
                prop_term: prop_term.clone(),
                op_term: op_term.clone(),
                val_term: val_term.clone(),
            }
        }
    };
    let iid = IID_ICONDITION;
    create_condition_for_iid(cloned_kind, &iid, ppc)
}

unsafe extern "win64" fn cond_get_locale(
    this: *mut ConditionObj,
    ppsz_locale_name: *mut LPWSTR,
) -> HRESULT {
    if ppsz_locale_name.is_null() || !shell32::accessible(ppsz_locale_name, 1, true) {
        return E_POINTER;
    }
    ppsz_locale_name.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ConditionKind::Leaf { locale, .. } = &ComObj::inner(this).kind else {
        return E_FAIL;
    };
    let units: &[u16] = locale.as_deref().unwrap_or(&[]);
    match alloc_cotask_wide_units(units) {
        Ok(mem) => {
            ppsz_locale_name.write_unaligned(mem);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn cond_get_leaf_condition_info(
    this: *mut ConditionObj,
    ppropkey: *mut PropertyKey,
    pcop: *mut u32,
    ppropvar: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !ppropkey.is_null() && !shell32::accessible(ppropkey.cast::<u8>(), PROPERTYKEY_SIZE, true) {
        return E_POINTER;
    }
    if !pcop.is_null() && !shell32::accessible(pcop, 1, true) {
        return E_POINTER;
    }
    if !ppropvar.is_null() && !shell32::accessible(ppropvar, PROPVARIANT_SIZE, true) {
        return E_POINTER;
    }
    let ConditionKind::Leaf {
        propkey, op, value, ..
    } = &ComObj::inner(this).kind
    else {
        return E_FAIL;
    };
    if !ppropvar.is_null() {
        if let Err(hr) = value.copy_to_guest(ppropvar) {
            return hr;
        }
    }
    if !ppropkey.is_null() {
        ppropkey.write_unaligned(*propkey);
    }
    if !pcop.is_null() {
        pcop.write_unaligned(*op);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Object 4: Built-in `IConditionFactory2` / `IConditionFactory` (16 slots)
// ---------------------------------------------------------------------------

struct ConditionFactoryInner;

type ConditionFactoryObj = ComObj<ConditionFactoryInner>;

static CONDITION_FACTORY_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

fn condition_factory_vtbl() -> *const usize {
    register_vtable_once(&CONDITION_FACTORY_VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ConditionFactoryInner> as *const () as usize,
            com_release::<ConditionFactoryInner> as *const () as usize,
            cf_make_not as *const () as usize,
            cf_make_and_or as *const () as usize,
            cf_make_leaf as *const () as usize,
            cf_resolve as *const () as usize,
            cf_create_true_false as *const () as usize,
            cf_create_negation as *const () as usize,
            cf_create_compound_from_object_array as *const () as usize,
            cf_create_compound_from_array as *const () as usize,
            cf_create_string_leaf as *const () as usize,
            cf_create_integer_leaf as *const () as usize,
            cf_create_boolean_leaf as *const () as usize,
            cf_create_leaf as *const () as usize,
            cf_resolve_condition as *const () as usize,
        ]
    })
}

/// Create a built-in `ConditionFactoryObj` and `QueryInterface` it for `riid`.
/// Can optionally be wired into `ole32::create_resolved` for `CLSID_ConditionFactory`.
pub(crate) unsafe fn create_condition_factory_instance(
    clsid: &Guid,
    riid: &Guid,
    outer: *mut c_void,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    if *clsid != CLSID_CONDITION_FACTORY {
        return None;
    }
    if !outer.is_null() {
        return Some(0x8004_0110u32 as HRESULT); // CLASS_E_NOAGGREGATION
    }
    if let Err(hr) = init_out_ptr(ppv) {
        return Some(hr);
    }
    let obj = ComObj::new(condition_factory_vtbl(), ConditionFactoryInner);
    let mut out: *mut c_void = null_mut();
    let hr = qi_helper(
        obj,
        riid,
        &mut out,
        &[IID_ICONDITION_FACTORY, IID_ICONDITION_FACTORY2],
    );
    ComObj::release(obj);
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    Some(hr)
}

unsafe extern "win64" fn cf_qi(
    this: *mut ConditionFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let mut out: *mut c_void = null_mut();
    let hr = qi_helper(
        this,
        &iid,
        &mut out,
        &[IID_ICONDITION_FACTORY, IID_ICONDITION_FACTORY2],
    );
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

unsafe extern "win64" fn cf_make_not(
    this: *mut ConditionFactoryObj,
    pc_sub: *mut c_void,
    f_simplify: BOOL,
    ppc_result: *mut *mut c_void,
) -> HRESULT {
    let cco = if f_simplify != FALSE {
        CONDITION_CREATION_SIMPLIFY
    } else {
        CONDITION_CREATION_DEFAULT
    };
    let iid = IID_ICONDITION;
    cf_create_negation(this, pc_sub, cco, &iid, ppc_result)
}

unsafe extern "win64" fn cf_make_and_or(
    _this: *mut ConditionFactoryObj,
    ct: u32,
    peu_subs: *mut c_void,
    f_simplify: BOOL,
    ppc_result: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppc_result) {
        return hr;
    }
    if ct != CT_AND_CONDITION && ct != CT_OR_CONDITION {
        return E_INVALIDARG;
    }
    if !readable_iface(peu_subs, 7) {
        return E_INVALIDARG;
    }
    let mut subs: Vec<ComPtr> = Vec::new();
    let iid_cond = IID_ICONDITION;
    loop {
        let mut raw_item: *mut c_void = null_mut();
        let mut fetched: ULONG = 0;
        let hr = call_com_slot_hr(
            peu_subs,
            3, // IEnumUnknown::Next
            &[
                1u64,
                &mut raw_item as *mut *mut c_void as u64,
                &mut fetched as *mut ULONG as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        if fetched == 0 || raw_item.is_null() {
            break;
        }
        let Some(unk) = ComPtr::from_raw(raw_item) else {
            break;
        };
        let cond = match unk.query_interface(&iid_cond) {
            Ok(c) => c,
            Err(eh) => return eh,
        };
        subs.push(cond);
        if hr == S_FALSE {
            break;
        }
    }
    let cco = if f_simplify != FALSE {
        CONDITION_CREATION_SIMPLIFY
    } else {
        CONDITION_CREATION_DEFAULT
    };
    create_compound_from_vec(ct, subs, cco, &iid_cond, ppc_result)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn cf_make_leaf(
    _this: *mut ConditionFactoryObj,
    psz_property_name: LPCWSTR,
    cop: u32,
    psz_value_type: LPCWSTR,
    ppropvar: *const u8,
    p_prop_term: *mut c_void,
    p_op_term: *mut c_void,
    p_val_term: *mut c_void,
    _f_expand: BOOL,
    ppc_result: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppc_result) {
        return hr;
    }
    if cop > COP_APPLICATION_SPECIFIC {
        return E_INVALIDARG;
    }
    let prop_name = match read_optional_wide(psz_property_name) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let value_type = match read_optional_wide(psz_value_type) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let value = match OwnedPropVariant::copy_from_guest(ppropvar) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let prop_term = match retain_optional_rich_chunk(p_prop_term) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let op_term = match retain_optional_rich_chunk(p_op_term) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let val_term = match retain_optional_rich_chunk(p_val_term) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut propkey = PropertyKey::default();
    if let Some(ref name_units) = prop_name {
        let mut z = name_units.clone();
        z.push(0);
        let _ = propsys::PSGetPropertyKeyFromName(
            z.as_ptr(),
            &mut propkey as *mut PropertyKey as *mut u8,
        );
    }
    let iid = IID_ICONDITION;
    create_condition_for_iid(
        ConditionKind::Leaf {
            propkey,
            prop_name,
            op: cop,
            value,
            value_type,
            locale: None,
            prop_term,
            op_term,
            val_term,
        },
        &iid,
        ppc_result,
    )
}

unsafe extern "win64" fn cf_resolve(
    this: *mut ConditionFactoryObj,
    pc: *mut c_void,
    sqro: u32,
    pst_reference_time: *const u8,
    ppc_resolved: *mut *mut c_void,
) -> HRESULT {
    let iid = IID_ICONDITION;
    cf_resolve_condition(this, pc, sqro, pst_reference_time, &iid, ppc_resolved)
}

unsafe extern "win64" fn cf_create_true_false(
    _this: *mut ConditionFactoryObj,
    f_val: BOOL,
    _cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let kind = if f_val != FALSE {
        ConditionKind::And(Arc::new(Vec::new()))
    } else {
        ConditionKind::Or(Arc::new(Vec::new()))
    };
    create_condition_for_iid(kind, &iid, ppv)
}

unsafe extern "win64" fn cf_create_negation(
    _this: *mut ConditionFactoryObj,
    pc_sub: *mut c_void,
    cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if !readable_iface(pc_sub, 9) {
        return E_INVALIDARG;
    }
    if (cco & CONDITION_CREATION_SIMPLIFY) != 0 {
        let mut sub_type: u32 = u32::MAX;
        let hr = call_com_slot_hr(pc_sub, 8, &[&mut sub_type as *mut u32 as u64]);
        if hr >= 0 && sub_type == CT_NOT_CONDITION {
            let mut inner_out: *mut c_void = null_mut();
            let hr_inner = call_com_slot_hr(
                pc_sub,
                9,
                &[
                    &iid as *const Guid as u64,
                    &mut inner_out as *mut *mut c_void as u64,
                ],
            );
            if hr_inner >= 0 && !inner_out.is_null() {
                ppv.write_unaligned(inner_out);
                return hr_inner;
            }
        }
    }
    let mut sub_cond: *mut c_void = null_mut();
    let hr = com_call_qi(pc_sub, &IID_ICONDITION, &mut sub_cond);
    if hr < 0 {
        return hr;
    }
    let Some(sub_ptr) = ComPtr::from_raw(sub_cond) else {
        return E_NOINTERFACE;
    };
    create_condition_for_iid(ConditionKind::Not(sub_ptr), &iid, ppv)
}

unsafe fn create_compound_from_vec(
    ct: u32,
    subs: Vec<ComPtr>,
    cco: u32,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if (cco & CONDITION_CREATION_SIMPLIFY) != 0 && subs.len() == 1 {
        let mut out: *mut c_void = null_mut();
        let hr = com_call_qi(subs[0].as_ptr(), iid, &mut out);
        if hr >= 0 {
            ppv.write_unaligned(out);
        }
        return hr;
    }
    let kind = if ct == CT_AND_CONDITION {
        ConditionKind::And(Arc::new(subs))
    } else {
        ConditionKind::Or(Arc::new(subs))
    };
    create_condition_for_iid(kind, iid, ppv)
}

unsafe extern "win64" fn cf_create_compound_from_object_array(
    _this: *mut ConditionFactoryObj,
    ct: u32,
    poa_subs: *mut c_void,
    cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if ct != CT_AND_CONDITION && ct != CT_OR_CONDITION {
        return E_INVALIDARG;
    }
    let mut subs: Vec<ComPtr> = Vec::new();
    if !poa_subs.is_null() {
        if !readable_iface(poa_subs, 5) {
            return E_INVALIDARG;
        }
        let mut count: UINT = 0;
        let hr = call_com_slot_hr(poa_subs, 3, &[&mut count as *mut UINT as u64]);
        if hr < 0 {
            return hr;
        }
        subs.reserve(count as usize);
        let iid_cond = IID_ICONDITION;
        for i in 0..count {
            let mut item: *mut c_void = null_mut();
            let hr = call_com_slot_hr(
                poa_subs,
                4,
                &[
                    i as u64,
                    &iid_cond as *const Guid as u64,
                    &mut item as *mut *mut c_void as u64,
                ],
            );
            if hr < 0 {
                return hr;
            }
            let Some(cp) = ComPtr::from_raw(item) else {
                return E_NOINTERFACE;
            };
            subs.push(cp);
        }
    }
    create_compound_from_vec(ct, subs, cco, &iid, ppv)
}

unsafe extern "win64" fn cf_create_compound_from_array(
    _this: *mut ConditionFactoryObj,
    ct: u32,
    ppcond_source: *const *mut c_void,
    c_conditions: ULONG,
    cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if ct != CT_AND_CONDITION && ct != CT_OR_CONDITION {
        return E_INVALIDARG;
    }
    let mut subs: Vec<ComPtr> = Vec::with_capacity(c_conditions as usize);
    if c_conditions > 0 {
        if ppcond_source.is_null()
            || !shell32::accessible(ppcond_source, c_conditions as usize, false)
        {
            return E_INVALIDARG;
        }
        for i in 0..c_conditions as usize {
            let raw = ppcond_source.add(i).read_unaligned();
            if raw.is_null() || !readable_iface(raw, 3) {
                return E_INVALIDARG;
            }
            let mut cond: *mut c_void = null_mut();
            let hr = com_call_qi(raw, &IID_ICONDITION, &mut cond);
            if hr < 0 {
                return hr;
            }
            let Some(cp) = ComPtr::from_raw(cond) else {
                return E_NOINTERFACE;
            };
            subs.push(cp);
        }
    }
    create_compound_from_vec(ct, subs, cco, &iid, ppv)
}

unsafe extern "win64" fn cf_create_string_leaf(
    this: *mut ConditionFactoryObj,
    propkey: *const PropertyKey,
    cop: u32,
    psz_value: LPCWSTR,
    psz_locale_name: LPCWSTR,
    cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let units = match read_optional_wide(psz_value) {
        Ok(Some(u)) => u,
        Ok(None) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let pv = match OwnedPropVariant::from_wide_units(&units) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    cf_create_leaf(
        this,
        propkey,
        cop,
        pv.as_ptr(),
        null(),
        psz_locale_name,
        null_mut(),
        null_mut(),
        null_mut(),
        cco,
        riid,
        ppv,
    )
}

unsafe extern "win64" fn cf_create_integer_leaf(
    this: *mut ConditionFactoryObj,
    propkey: *const PropertyKey,
    cop: u32,
    l_value: i32,
    cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let pv = OwnedPropVariant::from_i32(l_value);
    cf_create_leaf(
        this,
        propkey,
        cop,
        pv.as_ptr(),
        null(),
        null(),
        null_mut(),
        null_mut(),
        null_mut(),
        cco,
        riid,
        ppv,
    )
}

unsafe extern "win64" fn cf_create_boolean_leaf(
    this: *mut ConditionFactoryObj,
    propkey: *const PropertyKey,
    cop: u32,
    f_value: BOOL,
    cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let pv = OwnedPropVariant::from_bool(f_value != FALSE);
    cf_create_leaf(
        this,
        propkey,
        cop,
        pv.as_ptr(),
        null(),
        null(),
        null_mut(),
        null_mut(),
        null_mut(),
        cco,
        riid,
        ppv,
    )
}

unsafe fn retain_optional_rich_chunk(ptr: *mut c_void) -> Result<Option<ComPtr>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    if !readable_iface(ptr, 4) {
        return Err(E_INVALIDARG);
    }
    let mut out: *mut c_void = null_mut();
    let hr = com_call_qi(ptr, &IID_IRICH_CHUNK, &mut out);
    if hr >= 0 && !out.is_null() {
        return Ok(ComPtr::from_raw(out));
    }
    // Some callers pass a minimal guest IRichChunk whose QI only accepts IUnknown;
    // preserve the interface pointer cleanly via AddRef if QI returned E_NOINTERFACE.
    if hr == E_NOINTERFACE {
        return Ok(ComPtr::retain(ptr));
    }
    Err(hr)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn cf_create_leaf(
    _this: *mut ConditionFactoryObj,
    propkey: *const PropertyKey,
    cop: u32,
    propvar: *const u8,
    psz_semantic_type: LPCWSTR,
    psz_locale_name: LPCWSTR,
    p_prop_term: *mut c_void,
    p_op_term: *mut c_void,
    p_val_term: *mut c_void,
    _cco: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(pk) = read_propkey_checked(propkey) else {
        return E_INVALIDARG;
    };
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if cop > COP_APPLICATION_SPECIFIC {
        return E_INVALIDARG;
    }
    let value = match OwnedPropVariant::copy_from_guest(propvar) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let value_type = match read_optional_wide(psz_semantic_type) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let locale = match read_optional_wide(psz_locale_name) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let prop_term = match retain_optional_rich_chunk(p_prop_term) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let op_term = match retain_optional_rich_chunk(p_op_term) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let val_term = match retain_optional_rich_chunk(p_val_term) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    create_condition_for_iid(
        ConditionKind::Leaf {
            propkey: pk,
            prop_name: None,
            op: cop,
            value,
            value_type,
            locale,
            prop_term,
            op_term,
            val_term,
        },
        &iid,
        ppv,
    )
}

unsafe fn parse_range_scalar(token: &str, semantic_type: &str) -> Option<OwnedPropVariant> {
    if token.is_empty() {
        return None;
    }
    if semantic_type == "System.StructuredQueryType.Integer" {
        if let Ok(v) = token.parse::<i64>() {
            return Some(OwnedPropVariant::from_i64(v));
        }
        if let Ok(v) = token.parse::<u64>() {
            return Some(OwnedPropVariant::from_u64(v));
        }
        return None;
    }
    if semantic_type == "System.StructuredQueryType.FloatingPoint"
        || semantic_type == "System.StructuredQueryType.Double"
    {
        return token.parse::<f64>().ok().map(OwnedPropVariant::from_f64);
    }
    if let Ok(v) = token.parse::<i64>() {
        return Some(OwnedPropVariant::from_i64(v));
    }
    if let Ok(v) = token.parse::<u64>() {
        return Some(OwnedPropVariant::from_u64(v));
    }
    if let Ok(v) = token.parse::<f64>() {
        return Some(OwnedPropVariant::from_f64(v));
    }
    let units: Vec<u16> = token.encode_utf16().collect();
    OwnedPropVariant::from_wide_units(&units).ok()
}

/// Parse Windows structured-query range notation emitted by `CreateConditionRange`:
/// `('[' | '(') <min> ('|+F' | '|' ('[' | '(') <max> '|F')`.
unsafe fn parse_range_notation(
    s: &str,
    semantic_type: &str,
) -> Option<(u32, OwnedPropVariant, Option<(u32, OwnedPropVariant)>)> {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    let cop_min = match bytes[0] {
        b'[' => COP_GREATERTHANOREQUAL,
        b'(' => COP_GREATERTHAN,
        _ => return None,
    };
    let rest_after_open = &s[1..];
    let pipe_idx = rest_after_open.find('|')?;
    let min_tok = &rest_after_open[..pipe_idx];
    let tail = &rest_after_open[pipe_idx + 1..];
    let min_pv = parse_range_scalar(min_tok, semantic_type)?;
    if tail == "+F" {
        return Some((cop_min, min_pv, None));
    }
    let tbytes = tail.as_bytes();
    if tbytes.len() < 4 || !tail.ends_with("|F") {
        return None;
    }
    let cop_max = match tbytes[0] {
        b'[' => COP_LESSTHANOREQUAL,
        b'(' => COP_LESSTHAN,
        _ => return None,
    };
    let max_tok = &tail[1..tail.len() - 2];
    let max_pv = parse_range_scalar(max_tok, semantic_type)?;
    Some((cop_min, min_pv, Some((cop_max, max_pv))))
}

unsafe fn resolve_condition_depth(
    this: *mut ConditionFactoryObj,
    pc: *mut c_void,
    sqro: u32,
    pst_reference_time: *const u8,
    iid: &Guid,
    ppv: *mut *mut c_void,
    depth: usize,
) -> HRESULT {
    if depth >= MAX_CONDITION_DEPTH {
        return E_FAIL;
    }
    if !readable_iface(pc, 15) {
        return E_INVALIDARG;
    }
    let mut ct: u32 = u32::MAX;
    let hr = call_com_slot_hr(pc, 8, &[&mut ct as *mut u32 as u64]);
    if hr < 0 {
        return hr;
    }
    let simplify = if (sqro & SQRO_DONT_SIMPLIFY_CONDITION_TREES) != 0 {
        CONDITION_CREATION_DEFAULT
    } else {
        CONDITION_CREATION_SIMPLIFY
    };
    match ct {
        CT_LEAF_CONDITION => {
            if (sqro & SQRO_DONT_RESOLVE_RANGES) == 0 {
                // Attempt structured-query range expansion when `pc` is a COP_IMPLICIT
                // VT_LPWSTR leaf carrying a non-empty semantic type.
                let mut pc2: *mut c_void = null_mut();
                if com_call_qi(pc, &IID_ICONDITION2, &mut pc2) >= 0 && !pc2.is_null() {
                    let _pc2_guard = ComPtr::from_raw(pc2);
                    let mut pk = PropertyKey::default();
                    let mut op: u32 = u32::MAX;
                    let mut pv = OwnedPropVariant::empty();
                    let hr_info = call_com_slot_hr(
                        pc2,
                        16, // ICondition2::GetLeafConditionInfo
                        &[
                            &mut pk as *mut PropertyKey as u64,
                            &mut op as *mut u32 as u64,
                            pv.0.as_mut_ptr() as u64,
                        ],
                    );
                    let vt = u16::from_le_bytes([pv.0[0], pv.0[1]]);
                    if hr_info >= 0 && op == COP_IMPLICIT && vt == VT_LPWSTR {
                        let mut vt_ptr: LPWSTR = null_mut();
                        let hr_vt = call_com_slot_hr(
                            pc2,
                            11, // ICondition::GetValueType
                            &[&mut vt_ptr as *mut LPWSTR as u64],
                        );
                        let sem_str = if hr_vt >= 0 && !vt_ptr.is_null() {
                            let s = shell32::checked_units(vt_ptr, MAX_WIDE_INPUT)
                                .ok()
                                .map(|u| String::from_utf16_lossy(&u));
                            CoTaskMemFree(vt_ptr as *mut c_void);
                            s
                        } else {
                            None
                        };
                        if let Some(sem) = sem_str.filter(|s| !s.is_empty()) {
                            let pwsz =
                                u64::from_le_bytes(pv.0[8..16].try_into().unwrap()) as LPCWSTR;
                            if let Ok(Some(units)) = read_optional_wide(pwsz) {
                                let text = String::from_utf16_lossy(&units);
                                if let Some((cop_min, pv_min, upper)) =
                                    parse_range_notation(&text, &sem)
                                {
                                    let sem_units: Vec<u16> = sem.encode_utf16().collect();
                                    let min_kind = ConditionKind::Leaf {
                                        propkey: pk,
                                        prop_name: None,
                                        op: cop_min,
                                        value: pv_min,
                                        value_type: Some(sem_units.clone()),
                                        locale: None,
                                        prop_term: None,
                                        op_term: None,
                                        val_term: None,
                                    };
                                    if let Some((cop_max, pv_max)) = upper {
                                        let mut c_min: *mut c_void = null_mut();
                                        let mut c_max: *mut c_void = null_mut();
                                        let hr1 = create_condition_for_iid(
                                            min_kind,
                                            &IID_ICONDITION,
                                            &mut c_min,
                                        );
                                        if hr1 < 0 {
                                            return hr1;
                                        }
                                        let Some(min_ptr) = ComPtr::from_raw(c_min) else {
                                            return E_FAIL;
                                        };
                                        let max_kind = ConditionKind::Leaf {
                                            propkey: pk,
                                            prop_name: None,
                                            op: cop_max,
                                            value: pv_max,
                                            value_type: Some(sem_units),
                                            locale: None,
                                            prop_term: None,
                                            op_term: None,
                                            val_term: None,
                                        };
                                        let hr2 = create_condition_for_iid(
                                            max_kind,
                                            &IID_ICONDITION,
                                            &mut c_max,
                                        );
                                        if hr2 < 0 {
                                            return hr2;
                                        }
                                        let Some(max_ptr) = ComPtr::from_raw(c_max) else {
                                            return E_FAIL;
                                        };
                                        return create_compound_from_vec(
                                            CT_AND_CONDITION,
                                            vec![min_ptr, max_ptr],
                                            simplify,
                                            iid,
                                            ppv,
                                        );
                                    } else {
                                        return create_condition_for_iid(min_kind, iid, ppv);
                                    }
                                } else if text.starts_with('[') || text.starts_with('(') {
                                    // Unrecognized range syntax (e.g. VT_BOOL "[TRUE[FALSE"):
                                    // fail so CreateConditionRange cleanly falls back to Path B.
                                    return E_FAIL;
                                }
                            }
                        }
                    }
                }
            }
            let cloned = match clone_child_condition(pc) {
                Ok(c) => c,
                Err(eh) => return eh,
            };
            let mut out: *mut c_void = null_mut();
            let hr_qi = com_call_qi(cloned.as_ptr(), iid, &mut out);
            if hr_qi >= 0 {
                ppv.write_unaligned(out);
            }
            hr_qi
        }
        CT_NOT_CONDITION => {
            let mut sub: *mut c_void = null_mut();
            let hr_sub = call_com_slot_hr(
                pc,
                9, // GetSubConditions
                &[
                    &IID_ICONDITION as *const Guid as u64,
                    &mut sub as *mut *mut c_void as u64,
                ],
            );
            if hr_sub < 0 {
                return hr_sub;
            }
            let Some(sub_ptr) = ComPtr::from_raw(sub) else {
                return E_FAIL;
            };
            let mut resolved_sub: *mut c_void = null_mut();
            let hr_res = resolve_condition_depth(
                this,
                sub_ptr.as_ptr(),
                sqro,
                pst_reference_time,
                &IID_ICONDITION,
                &mut resolved_sub,
                depth + 1,
            );
            if hr_res < 0 {
                return hr_res;
            }
            let Some(res_ptr) = ComPtr::from_raw(resolved_sub) else {
                return E_FAIL;
            };
            cf_create_negation(this, res_ptr.as_ptr(), simplify, iid, ppv)
        }
        CT_AND_CONDITION | CT_OR_CONDITION => {
            let mut en: *mut c_void = null_mut();
            let hr_en = call_com_slot_hr(
                pc,
                9, // GetSubConditions(IID_IEnumUnknown)
                &[
                    &IID_IENUM_UNKNOWN as *const Guid as u64,
                    &mut en as *mut *mut c_void as u64,
                ],
            );
            if hr_en < 0 {
                return hr_en;
            }
            let Some(en_ptr) = ComPtr::from_raw(en) else {
                return E_FAIL;
            };
            let mut resolved_subs: Vec<ComPtr> = Vec::new();
            loop {
                let mut raw: *mut c_void = null_mut();
                let mut fetched: ULONG = 0;
                let hr_next = call_com_slot_hr(
                    en_ptr.as_ptr(),
                    3, // IEnumUnknown::Next
                    &[
                        1u64,
                        &mut raw as *mut *mut c_void as u64,
                        &mut fetched as *mut ULONG as u64,
                    ],
                );
                if hr_next < 0 {
                    return hr_next;
                }
                if fetched == 0 || raw.is_null() {
                    break;
                }
                let Some(unk) = ComPtr::from_raw(raw) else {
                    break;
                };
                let cond = match unk.query_interface(&IID_ICONDITION) {
                    Ok(c) => c,
                    Err(eh) => return eh,
                };
                let mut child_out: *mut c_void = null_mut();
                let hr_child = resolve_condition_depth(
                    this,
                    cond.as_ptr(),
                    sqro,
                    pst_reference_time,
                    &IID_ICONDITION,
                    &mut child_out,
                    depth + 1,
                );
                if hr_child < 0 {
                    return hr_child;
                }
                if let Some(cp) = ComPtr::from_raw(child_out) {
                    resolved_subs.push(cp);
                }
                if hr_next == S_FALSE {
                    break;
                }
            }
            create_compound_from_vec(ct, resolved_subs, simplify, iid, ppv)
        }
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn cf_resolve_condition(
    this: *mut ConditionFactoryObj,
    pc: *mut c_void,
    sqro: u32,
    pst_reference_time: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if !pst_reference_time.is_null() && !shell32::accessible(pst_reference_time, 16, false) {
        return E_INVALIDARG;
    }
    let mut out: *mut c_void = null_mut();
    let hr = resolve_condition_depth(this, pc, sqro, pst_reference_time, &iid, &mut out, 0);
    if hr >= 0 {
        ppv.write_unaligned(out);
    }
    hr
}

// ---------------------------------------------------------------------------
// Internal helpers shared by the 10 exported ordinals
// ---------------------------------------------------------------------------

unsafe fn acquire_condition_factory(riid: &Guid) -> Result<ComPtr, HRESULT> {
    let clsid_bytes = CLSID_CONDITION_FACTORY.to_bytes();
    let iid_bytes = riid.to_bytes();
    let mut out: *mut c_void = null_mut();
    let hr = ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid_bytes.as_ptr(),
        &mut out,
    );
    if hr >= 0 {
        return ComPtr::from_raw(out).ok_or(E_NOINTERFACE);
    }
    if hr == REGDB_E_CLASSNOTREG {
        let mut fallback: *mut c_void = null_mut();
        let hr_fb = create_condition_factory_instance(
            &CLSID_CONDITION_FACTORY,
            riid,
            null_mut(),
            &mut fallback,
        )
        .unwrap_or(REGDB_E_CLASSNOTREG);
        if hr_fb >= 0 {
            return ComPtr::from_raw(fallback).ok_or(E_NOINTERFACE);
        }
        return Err(hr_fb);
    }
    Err(hr)
}

/// Retail helper `0x180373b4c`: returns `true` if `psz_semantic_type` supports
/// structured-query range notation folding in `CreateConditionRange`.
fn can_use_range_notation(semantic_type: &str) -> bool {
    !NON_RANGE_SEMANTIC_TYPES.contains(&semantic_type)
}

/// Retail helper `0x180348164`: formats a scalar `PROPVARIANT` into range
/// notation with `prefix` and `suffix`. Unsupported types (e.g. `VT_FILETIME`)
/// return `Err(E_FAIL)` so `CreateConditionRange` falls back to Path B.
unsafe fn format_propvariant_for_range(
    propvar: *const u8,
    prefix: &str,
    suffix: &str,
) -> Result<String, HRESULT> {
    let raw = read_propvar_bytes_checked(propvar)?;
    let vt = u16::from_le_bytes([raw[0], raw[1]]);
    match vt {
        VT_I1 | VT_I2 | VT_I4 | VT_I8 => {
            let mut v: i64 = 0;
            let hr = propsys::PropVariantToInt64(raw.as_ptr(), &mut v);
            if hr < 0 {
                return Err(hr);
            }
            Ok(format!("{prefix}{v}{suffix}"))
        }
        VT_UI1 | VT_UI2 | VT_UI4 | VT_UI8 => {
            let mut v: u64 = 0;
            let hr = propsys::PropVariantToUInt64(raw.as_ptr(), &mut v);
            if hr < 0 {
                return Err(hr);
            }
            Ok(format!("{prefix}{v}{suffix}"))
        }
        VT_R8 => {
            let v = f64::from_bits(u64::from_le_bytes(raw[8..16].try_into().unwrap()));
            let formatted = format_msvc_g(v);
            Ok(format!("{prefix}{formatted}{suffix}"))
        }
        VT_BOOL => {
            let b = i16::from_le_bytes([raw[8], raw[9]]) != 0;
            // Retail 0x180348245 formats "%s%s" with (prefix, "TRUE" | "FALSE").
            Ok(format!("{prefix}{}", if b { "TRUE" } else { "FALSE" }))
        }
        VT_LPWSTR => {
            let p = u64::from_le_bytes(raw[8..16].try_into().unwrap()) as LPCWSTR;
            if p.is_null() {
                return Err(E_FAIL);
            }
            let units = shell32::checked_units(p, MAX_RANGE_CHARS).map_err(|_| E_FAIL)?;
            // Retail 0x1803482b0 formats "%s" with pwszVal directly.
            Ok(String::from_utf16_lossy(&units))
        }
        _ => Err(E_FAIL),
    }
}

// ---------------------------------------------------------------------------
// Exported `windows.storage.dll` ordinal implementations
// ---------------------------------------------------------------------------

/// `windows.storage.dll` `#849` — `SHCreateConditionFactory` (`0x1802d38f0`).
///
/// Instantiates `CLSID_ConditionFactory` (`CLSCTX_INPROC_SERVER`) via
/// `CoCreateInstance`, falling back to the built-in `ConditionFactoryObj` when
/// no guest class factory is registered for `CLSID_ConditionFactory`.
pub(super) unsafe extern "win64" fn sh_create_condition_factory(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    let Ok(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    match acquire_condition_factory(&iid) {
        Ok(ptr) => {
            ppv.write_unaligned(ptr.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `windows.storage.dll` `#814` — `SHCreateLeafConditionEx` (`0x18028adc0`).
///
/// Delegates directly to `pcf->CreateLeaf(..., CONDITION_CREATION_DEFAULT, riid, ppv)`
/// (vtable slot 14 = offset `0x70`).
#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "win64" fn sh_create_leaf_condition_ex(
    propkey: *const PropertyKey,
    cop: u32,
    propvar: *const u8,
    psz_value_type: LPCWSTR,
    psz_locale_name: LPCWSTR,
    p_prop_term: *mut c_void,
    p_op_term: *mut c_void,
    p_val_term: *mut c_void,
    pcf: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if !readable_iface(pcf, 15) {
        return E_INVALIDARG;
    }
    if read_propkey_checked(propkey).is_err()
        || read_propvar_bytes_checked(propvar).is_err()
        || read_guid_checked(riid).is_err()
    {
        return E_INVALIDARG;
    }
    if read_optional_wide(psz_value_type).is_err() || read_optional_wide(psz_locale_name).is_err() {
        return E_INVALIDARG;
    }
    for term in [p_prop_term, p_op_term, p_val_term] {
        if !term.is_null() && !readable_iface(term, 4) {
            return E_INVALIDARG;
        }
    }
    let mut local_out: *mut c_void = null_mut();
    let hr = call_com_slot12(
        pcf,
        14, // IConditionFactory2::CreateLeaf (offset 0x70)
        [
            propkey as u64,
            cop as u64,
            propvar as u64,
            psz_value_type as u64,
            psz_locale_name as u64,
            p_prop_term as u64,
            p_op_term as u64,
            p_val_term as u64,
            CONDITION_CREATION_DEFAULT as u64,
            riid as u64,
            &mut local_out as *mut *mut c_void as u64,
        ],
    );
    if hr >= 0 {
        ppv.write_unaligned(local_out);
    }
    hr
}

/// `windows.storage.dll` `#817` — `SHCreateLeafCondition` (`0x18015cbb0`).
///
/// Acquires `IConditionFactory2` and calls `CreateLeaf` with `pszSemanticType = NULL`
/// and the 4th parameter forwarded as `pszLocaleName` (verified at `0x18015cc8f..0x18015cc9a`).
pub(super) unsafe extern "win64" fn sh_create_leaf_condition(
    propkey: *const PropertyKey,
    cop: u32,
    propvar: *const u8,
    psz_locale_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if read_propkey_checked(propkey).is_err()
        || read_propvar_bytes_checked(propvar).is_err()
        || read_guid_checked(riid).is_err()
        || read_optional_wide(psz_locale_name).is_err()
    {
        return E_INVALIDARG;
    }
    let pcf = match acquire_condition_factory(&IID_ICONDITION_FACTORY2) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut local_out: *mut c_void = null_mut();
    let hr = call_com_slot12(
        pcf.as_ptr(),
        14, // IConditionFactory2::CreateLeaf (offset 0x70)
        [
            propkey as u64,
            cop as u64,
            propvar as u64,
            0, // pszSemanticType = NULL
            psz_locale_name as u64,
            0, // pPropertyNameTerm = NULL
            0, // pOperationTerm = NULL
            0, // pValueTerm = NULL
            CONDITION_CREATION_DEFAULT as u64,
            riid as u64,
            &mut local_out as *mut *mut c_void as u64,
        ],
    );
    if hr >= 0 {
        ppv.write_unaligned(local_out);
    }
    hr
}

/// `windows.storage.dll` `#815` — `SHCreateAndOrConditionEx` (`0x1802ac220`).
///
/// Delegates directly to `pcf->CreateCompoundFromObjectArray(ct, poa_subs, 0, riid, ppv)`
/// (vtable slot 9 = offset `0x48`).
pub(super) unsafe extern "win64" fn sh_create_and_or_condition_ex(
    ct: u32,
    poa_subs: *mut c_void,
    pcf: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if !readable_iface(pcf, 10) || read_guid_checked(riid).is_err() {
        return E_INVALIDARG;
    }
    if !poa_subs.is_null() && !readable_iface(poa_subs, 5) {
        return E_INVALIDARG;
    }
    let mut local_out: *mut c_void = null_mut();
    let hr = call_com_slot_hr(
        pcf,
        9, // IConditionFactory2::CreateCompoundFromObjectArray (offset 0x48)
        &[
            ct as u64,
            poa_subs as u64,
            CONDITION_CREATION_DEFAULT as u64,
            riid as u64,
            &mut local_out as *mut *mut c_void as u64,
        ],
    );
    if hr >= 0 {
        ppv.write_unaligned(local_out);
    }
    hr
}

/// `windows.storage.dll` `#816` — `SHCreateAndOrCondition` (`0x180385530`).
///
/// Acquires `IConditionFactory2` and delegates to `SHCreateAndOrConditionEx`.
pub(super) unsafe extern "win64" fn sh_create_and_or_condition(
    ct: u32,
    poa_subs: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if read_guid_checked(riid).is_err() {
        return E_INVALIDARG;
    }
    if !poa_subs.is_null() && !readable_iface(poa_subs, 5) {
        return E_INVALIDARG;
    }
    let pcf = match acquire_condition_factory(&IID_ICONDITION_FACTORY2) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    sh_create_and_or_condition_ex(ct, poa_subs, pcf.as_ptr(), riid, ppv)
}

/// `windows.storage.dll` `#830` — `SHCreateNotConditionEx` (`0x18028e010`).
///
/// Queries `pc_sub` for `IID_ICondition2`, passes that `ICondition2*` to
/// `pcf->CreateNegation(pc2, CONDITION_CREATION_DEFAULT, riid, &out)` (slot 8 =
/// offset `0x40`), and releases `pc2`.
pub(super) unsafe extern "win64" fn sh_create_not_condition_ex(
    pc_sub: *mut c_void,
    pcf: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if !readable_iface(pc_sub, 3) || !readable_iface(pcf, 9) || read_guid_checked(riid).is_err() {
        return E_INVALIDARG;
    }
    let mut pc2: *mut c_void = null_mut();
    let hr_qi = com_call_qi(pc_sub, &IID_ICONDITION2, &mut pc2);
    if hr_qi < 0 {
        return hr_qi;
    }
    let Some(pc2_guard) = ComPtr::from_raw(pc2) else {
        return E_NOINTERFACE;
    };
    let mut local_out: *mut c_void = null_mut();
    let hr = call_com_slot_hr(
        pcf,
        8, // IConditionFactory2::CreateNegation (offset 0x40)
        &[
            pc2_guard.as_ptr() as u64,
            CONDITION_CREATION_DEFAULT as u64,
            riid as u64,
            &mut local_out as *mut *mut c_void as u64,
        ],
    );
    if hr >= 0 {
        ppv.write_unaligned(local_out);
    }
    hr
}

/// `windows.storage.dll` `#844` — `SHCreateNotCondition` (`0x1803855e0`).
///
/// Acquires `IConditionFactory2` and delegates to `SHCreateNotConditionEx`.
pub(super) unsafe extern "win64" fn sh_create_not_condition(
    pc_sub: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if !readable_iface(pc_sub, 3) || read_guid_checked(riid).is_err() {
        return E_INVALIDARG;
    }
    let pcf = match acquire_condition_factory(&IID_ICONDITION_FACTORY2) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    sh_create_not_condition_ex(pc_sub, pcf.as_ptr(), riid, ppv)
}

/// `windows.storage.dll` `#847` — `SHCombineMultipleConditionsEx` (`0x1800ad8a0`).
///
/// Validates `ct <= 1`, collects non-null elements from `ppcond_source[0..c_conditions]`
/// into an `IObjectCollection`, then:
/// - `0` non-null entries -> `E_INVALIDARG`
/// - `1` non-null entry -> `poc->GetAt(0, riid, ppv)` (no redundant compound wrapper)
/// - `>= 2` non-null entries -> `SHCreateAndOrConditionEx(ct, poc, pcf, riid, ppv)`
pub(super) unsafe extern "win64" fn sh_combine_multiple_conditions_ex(
    ct: u32,
    ppcond_source: *const *mut c_void,
    c_conditions: UINT,
    pcf: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if ct > CT_OR_CONDITION || read_guid_checked(riid).is_err() {
        return E_INVALIDARG;
    }
    if c_conditions > 0
        && (ppcond_source.is_null()
            || !shell32::accessible(ppcond_source, c_conditions as usize, false))
    {
        return E_INVALIDARG;
    }
    let col_raw = create_object_collection(Vec::new()) as *mut c_void;
    let Some(col) = ComPtr::from_raw(col_raw) else {
        return E_OUTOFMEMORY;
    };
    let mut non_null_count: u32 = 0;
    for i in 0..c_conditions as usize {
        let elem = ppcond_source.add(i).read_unaligned();
        if elem.is_null() {
            continue;
        }
        if !readable_iface(elem, 3) {
            return E_INVALIDARG;
        }
        let hr_add = oc_add_object(col.as_ptr() as *mut ObjectCollectionObj, elem);
        if hr_add < 0 {
            return hr_add;
        }
        non_null_count += 1;
    }
    match non_null_count {
        0 => E_INVALIDARG,
        1 => oc_get_at(col.as_ptr() as *mut ObjectCollectionObj, 0, riid, ppv),
        _ => sh_create_and_or_condition_ex(ct, col.as_ptr(), pcf, riid, ppv),
    }
}

/// `windows.storage.dll` `#825` — `SHCombineMultipleConditions` (`0x18002fbf0`).
///
/// Acquires `IConditionFactory2` and delegates to `SHCombineMultipleConditionsEx`.
pub(super) unsafe extern "win64" fn sh_combine_multiple_conditions(
    ct: u32,
    ppcond_source: *const *mut c_void,
    c_conditions: UINT,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppv) {
        return hr;
    }
    if ct > CT_OR_CONDITION || read_guid_checked(riid).is_err() {
        return E_INVALIDARG;
    }
    if c_conditions > 0
        && (ppcond_source.is_null()
            || !shell32::accessible(ppcond_source, c_conditions as usize, false))
    {
        return E_INVALIDARG;
    }
    let pcf = match acquire_condition_factory(&IID_ICONDITION_FACTORY2) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut local_out: *mut c_void = null_mut();
    let hr = sh_combine_multiple_conditions_ex(
        ct,
        ppcond_source,
        c_conditions,
        pcf.as_ptr(),
        riid,
        &mut local_out,
    );
    if hr >= 0 {
        ppv.write_unaligned(local_out);
    }
    hr
}

/// `windows.storage.dll` `#845` — `CreateConditionRange` (`0x1803851c0`).
///
/// Path A: when `psz_semantic_type` is non-null and not one of the 3 excluded
/// semantic types (`SortKeyDescription`, `AnyBitsSet`, `AllBitsSet`), formats
/// `propvar_min` and `propvar_max` into structured-query range notation, builds
/// a `COP_IMPLICIT` leaf with empty locale `L""`, and calls
/// `pcf->ResolveCondition(pcTemp, SQRO_DONT_RESOLVE_DATETIME (1), NULL, &IID_ICondition, ppc)`.
///
/// Path B (fallback whenever `*ppc == NULL`): builds two leaf conditions
/// `(propkey, cop_min, propvar_min)` and `(propkey, cop_max, propvar_max)` with
/// `psz_semantic_type` and `psz_locale_name`, and combines them via
/// `SHCombineMultipleConditionsEx(CT_AND_CONDITION, [pc_min, pc_max], 2, pcf, &IID_ICondition, ppc)`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "win64" fn create_condition_range(
    propkey: *const PropertyKey,
    cop_min: u32,
    propvar_min: *const u8,
    cop_max: u32,
    propvar_max: *const u8,
    psz_semantic_type: LPCWSTR,
    psz_locale_name: LPCWSTR,
    ppc: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = init_out_ptr(ppc) {
        return hr;
    }
    if read_propkey_checked(propkey).is_err()
        || read_propvar_bytes_checked(propvar_min).is_err()
        || read_propvar_bytes_checked(propvar_max).is_err()
        || read_optional_wide(psz_locale_name).is_err()
    {
        return E_INVALIDARG;
    }
    let sem_units = match read_optional_wide(psz_semantic_type) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let pcf = match acquire_condition_factory(&IID_ICONDITION_FACTORY2) {
        Ok(f) => f,
        Err(hr) => return hr,
    };

    let mut result_out: *mut c_void = null_mut();
    let mut hr: HRESULT = S_OK;

    // Path A: semantic range notation + ResolveCondition.
    if let Some(ref su) = sem_units {
        let sem_str = String::from_utf16_lossy(su);
        if can_use_range_notation(&sem_str) {
            let min_prefix = if cop_min == COP_GREATERTHANOREQUAL {
                "["
            } else {
                "("
            };
            if let Ok(mut range_str) = format_propvariant_for_range(propvar_min, min_prefix, "|") {
                let max_vt = propvar_max.cast::<u16>().read_unaligned();
                let tail_res = if max_vt == VT_EMPTY {
                    range_str.push_str("+F");
                    Ok(())
                } else {
                    let max_prefix = if cop_max == COP_LESSTHANOREQUAL {
                        "["
                    } else {
                        "("
                    };
                    match format_propvariant_for_range(propvar_max, max_prefix, "|F") {
                        Ok(max_part) => {
                            range_str.push_str(&max_part);
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
                };
                if tail_res.is_ok() {
                    let range_units: Vec<u16> = range_str.encode_utf16().collect();
                    if range_units.len() <= MAX_RANGE_CHARS {
                        if let Ok(pv_range) = OwnedPropVariant::from_wide_units(&range_units) {
                            let empty_locale: [u16; 1] = [0];
                            let iid_cond = IID_ICONDITION;
                            let mut pc_temp: *mut c_void = null_mut();
                            let hr_leaf = sh_create_leaf_condition_ex(
                                propkey,
                                COP_IMPLICIT,
                                pv_range.as_ptr(),
                                psz_semantic_type,
                                empty_locale.as_ptr(),
                                null_mut(),
                                null_mut(),
                                null_mut(),
                                pcf.as_ptr(),
                                &iid_cond,
                                &mut pc_temp,
                            );
                            if hr_leaf >= 0 {
                                if let Some(temp_guard) = ComPtr::from_raw(pc_temp) {
                                    let hr_res = call_com_slot_hr(
                                        pcf.as_ptr(),
                                        15, // IConditionFactory2::ResolveCondition (offset 0x78)
                                        &[
                                            temp_guard.as_ptr() as u64,
                                            SQRO_DONT_RESOLVE_DATETIME as u64,
                                            0, // pstReferenceTime = NULL
                                            &iid_cond as *const Guid as u64,
                                            &mut result_out as *mut *mut c_void as u64,
                                        ],
                                    );
                                    hr = hr_res;
                                    if hr_res < 0 && !result_out.is_null() {
                                        com_call_release(result_out);
                                        result_out = null_mut();
                                    }
                                }
                            } else {
                                hr = hr_leaf;
                            }
                        }
                    }
                }
            }
        }
    }

    // Path B: fallback whenever Path A did not produce a non-null condition.
    if result_out.is_null() {
        let iid_cond = IID_ICONDITION;
        let mut pc_min: *mut c_void = null_mut();
        hr = sh_create_leaf_condition_ex(
            propkey,
            cop_min,
            propvar_min,
            psz_semantic_type,
            psz_locale_name,
            null_mut(),
            null_mut(),
            null_mut(),
            pcf.as_ptr(),
            &iid_cond,
            &mut pc_min,
        );
        if hr >= 0 {
            let Some(min_guard) = ComPtr::from_raw(pc_min) else {
                return E_FAIL;
            };
            let mut pc_max: *mut c_void = null_mut();
            hr = sh_create_leaf_condition_ex(
                propkey,
                cop_max,
                propvar_max,
                psz_semantic_type,
                psz_locale_name,
                null_mut(),
                null_mut(),
                null_mut(),
                pcf.as_ptr(),
                &iid_cond,
                &mut pc_max,
            );
            if hr >= 0 {
                let Some(max_guard) = ComPtr::from_raw(pc_max) else {
                    return E_FAIL;
                };
                let pair = [min_guard.as_ptr(), max_guard.as_ptr()];
                hr = sh_combine_multiple_conditions_ex(
                    CT_AND_CONDITION,
                    pair.as_ptr(),
                    2,
                    pcf.as_ptr(),
                    &iid_cond,
                    &mut result_out,
                );
            }
        }
    }

    if hr >= 0 {
        ppc.write_unaligned(result_out);
    }
    hr
}

// ---------------------------------------------------------------------------
// Native unit tests (kept at bottom for `win32-rt/build.rs` export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    const COP_EQUAL: u32 = 1;
    const COP_VALUE_CONTAINS: u32 = 9;

    struct RevokeGuard(u32);

    impl Drop for RevokeGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = ole32::CoRevokeClassObject(self.0);
                }
            }
        }
    }

    const PKEY_SIZE: PropertyKey = PropertyKey {
        fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
        pid: 12,
    };

    const PKEY_CUSTOM: PropertyKey = PropertyKey {
        fmtid: guid("12345678-9abc-def0-1234-56789abcdef0"),
        pid: 42,
    };

    unsafe fn read_and_free_cotask_wstr(p: LPWSTR) -> String {
        assert!(!p.is_null());
        let s = strings::from_wide(p);
        CoTaskMemFree(p as *mut c_void);
        s
    }

    // Minimal native IRichChunk mock to verify refcounting and GetInputTerms.
    #[repr(C)]
    struct MockRichChunk {
        vtbl: *const usize,
        refs: AtomicU32,
        first: u32,
        len: u32,
    }

    static MOCK_CHUNK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn mc_qi(
        this: *mut MockRichChunk,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IRICH_CHUNK {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mc_add_ref(this: *mut MockRichChunk) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mc_release(this: *mut MockRichChunk) -> u32 {
        (*this)
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            .saturating_sub(1)
    }

    unsafe extern "win64" fn mc_get_data(
        this: *mut MockRichChunk,
        p_first: *mut u32,
        p_len: *mut u32,
        ppsz: *mut LPWSTR,
        p_val: *mut u8,
    ) -> HRESULT {
        if !p_first.is_null() {
            p_first.write_unaligned((*this).first);
        }
        if !p_len.is_null() {
            p_len.write_unaligned((*this).len);
        }
        if !ppsz.is_null() {
            ppsz.write_unaligned(null_mut());
        }
        if !p_val.is_null() {
            std::ptr::write_bytes(p_val, 0, PROPVARIANT_SIZE);
        }
        S_OK
    }

    fn make_mock_chunk(first: u32, len: u32) -> MockRichChunk {
        let vtbl = register_vtable_once(&MOCK_CHUNK_VTBL, || {
            [
                mc_qi as *const () as usize,
                mc_add_ref as *const () as usize,
                mc_release as *const () as usize,
                mc_get_data as *const () as usize,
            ]
        });
        MockRichChunk {
            vtbl,
            refs: AtomicU32::new(1),
            first,
            len,
        }
    }

    // Minimal ICondition-only object (rejects IID_ICondition2) to verify #830 QI behavior.
    #[repr(C)]
    struct ConditionV1Only {
        vtbl: *const usize,
        refs: AtomicU32,
        qi_calls: AtomicU32,
    }

    static COND_V1_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

    unsafe extern "win64" fn cv1_qi(
        this: *mut ConditionV1Only,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        (*this).qi_calls.fetch_add(1, Ordering::AcqRel);
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_ICONDITION {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn cv1_add_ref(this: *mut ConditionV1Only) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn cv1_release(this: *mut ConditionV1Only) -> u32 {
        (*this)
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            .saturating_sub(1)
    }

    unsafe extern "win64" fn cv1_notimpl(_this: *mut ConditionV1Only) -> HRESULT {
        E_NOTIMPL
    }

    // Recording IConditionFactory2 + IClassFactory for verifying CoRegisterClassObject
    // delegation, exact slot/arg forwarding, and CreateConditionRange Path A -> B fallback.
    #[repr(C)]
    struct RecordingFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        delegate: *mut c_void,
        leaf_calls: AtomicU32,
        last_cop: AtomicU32,
        last_sem: Mutex<Option<String>>,
        last_locale: Mutex<Option<String>>,
        last_leaf_text: Mutex<Option<String>>,
        resolve_calls: AtomicU32,
        last_sqro: AtomicU32,
        resolve_hr: AtomicI32,
        compound_calls: AtomicU32,
        last_compound_count: AtomicU32,
    }

    static REC_FACTORY_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

    unsafe extern "win64" fn rf_qi(
        this: *mut RecordingFactory,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_ICONDITION_FACTORY || iid == IID_ICONDITION_FACTORY2 {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn rf_add_ref(this: *mut RecordingFactory) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn rf_release(this: *mut RecordingFactory) -> u32 {
        (*this)
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            .saturating_sub(1)
    }

    unsafe extern "win64" fn rf_notimpl(_this: *mut RecordingFactory) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn rf_create_negation(
        this: *mut RecordingFactory,
        pc_sub: *mut c_void,
        cco: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        cf_create_negation(
            (*this).delegate as *mut ConditionFactoryObj,
            pc_sub,
            cco,
            riid,
            ppv,
        )
    }

    unsafe extern "win64" fn rf_create_compound_from_oa(
        this: *mut RecordingFactory,
        ct: u32,
        poa: *mut c_void,
        cco: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).compound_calls.fetch_add(1, Ordering::AcqRel);
        let mut count: u32 = 0;
        if !poa.is_null() {
            let _ = call_com_slot_hr(poa, 3, &[&mut count as *mut u32 as u64]);
        }
        (*this).last_compound_count.store(count, Ordering::Release);
        cf_create_compound_from_object_array(
            (*this).delegate as *mut ConditionFactoryObj,
            ct,
            poa,
            cco,
            riid,
            ppv,
        )
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "win64" fn rf_create_leaf(
        this: *mut RecordingFactory,
        propkey: *const PropertyKey,
        cop: u32,
        propvar: *const u8,
        psz_sem: LPCWSTR,
        psz_loc: LPCWSTR,
        p_pt: *mut c_void,
        p_ot: *mut c_void,
        p_vt: *mut c_void,
        cco: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).leaf_calls.fetch_add(1, Ordering::AcqRel);
        (*this).last_cop.store(cop, Ordering::Release);
        *(*this).last_sem.lock().unwrap() = if psz_sem.is_null() {
            None
        } else {
            Some(strings::from_wide(psz_sem))
        };
        *(*this).last_locale.lock().unwrap() = if psz_loc.is_null() {
            None
        } else {
            Some(strings::from_wide(psz_loc))
        };
        if !propvar.is_null() && propvar.cast::<u16>().read_unaligned() == VT_LPWSTR {
            let s = propvar.add(8).cast::<LPCWSTR>().read_unaligned();
            *(*this).last_leaf_text.lock().unwrap() = if s.is_null() {
                None
            } else {
                Some(strings::from_wide(s))
            };
        }
        cf_create_leaf(
            (*this).delegate as *mut ConditionFactoryObj,
            propkey,
            cop,
            propvar,
            psz_sem,
            psz_loc,
            p_pt,
            p_ot,
            p_vt,
            cco,
            riid,
            ppv,
        )
    }

    unsafe extern "win64" fn rf_resolve_condition(
        this: *mut RecordingFactory,
        pc: *mut c_void,
        sqro: u32,
        pst: *const u8,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).resolve_calls.fetch_add(1, Ordering::AcqRel);
        (*this).last_sqro.store(sqro, Ordering::Release);
        let forced = (*this).resolve_hr.load(Ordering::Acquire);
        if forced < 0 {
            if !ppv.is_null() {
                ppv.write_unaligned(null_mut());
            }
            return forced;
        }
        cf_resolve_condition(
            (*this).delegate as *mut ConditionFactoryObj,
            pc,
            sqro,
            pst,
            riid,
            ppv,
        )
    }

    #[repr(C)]
    struct MockClassFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        target: *mut RecordingFactory,
    }

    static MOCK_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn mcf_qi(
        this: *mut MockClassFactory,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == crate::com::IID_IClassFactory {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mcf_add_ref(this: *mut MockClassFactory) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mcf_release(this: *mut MockClassFactory) -> u32 {
        (*this)
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            .saturating_sub(1)
    }

    unsafe extern "win64" fn mcf_create_instance(
        this: *mut MockClassFactory,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return 0x8004_0110u32 as HRESULT;
        }
        rf_qi((*this).target, riid, ppv)
    }

    unsafe extern "win64" fn mcf_lock_server(_this: *mut MockClassFactory, _lock: BOOL) -> HRESULT {
        S_OK
    }

    #[test]
    fn factory_and_leaf_conditions_roundtrip_and_unaligned() {
        unsafe {
            // #849 SHCreateConditionFactory: negative + positive + unaligned output.
            assert_eq!(
                sh_create_condition_factory(&IID_ICONDITION_FACTORY2, null_mut()),
                E_POINTER
            );
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(sh_create_condition_factory(null(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(
                sh_create_condition_factory(&IID_ICONDITION, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            let mut raw_out = [0x5Au8; 12];
            assert_eq!(
                sh_create_condition_factory(
                    &IID_ICONDITION_FACTORY2,
                    raw_out.as_mut_ptr().add(1) as *mut *mut c_void,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0x5A, 0x5A));
            let pcf = (raw_out.as_ptr().add(1) as *const *mut c_void).read_unaligned();
            assert!(!pcf.is_null());

            // #814 SHCreateLeafConditionEx with IRichChunk terms + unaligned PROPERTYKEY/PROPVARIANT.
            let mut chunk_prop = make_mock_chunk(0, 4);
            let mut chunk_op = make_mock_chunk(5, 2);
            let mut chunk_val = make_mock_chunk(8, 3);
            let sem_w = strings::to_wide_z("System.StructuredQueryType.Integer");
            let loc_w = strings::to_wide_z("en-US");

            let mut raw_pk = [0u8; PROPERTYKEY_SIZE + 2];
            (raw_pk.as_mut_ptr().add(1) as *mut PropertyKey).write_unaligned(PKEY_SIZE);
            let pv_in = OwnedPropVariant::from_i32(1024);
            let mut raw_pv = [0u8; PROPVARIANT_SIZE + 2];
            std::ptr::copy_nonoverlapping(
                pv_in.as_ptr(),
                raw_pv.as_mut_ptr().add(1),
                PROPVARIANT_SIZE,
            );

            let mut cond2: *mut c_void = null_mut();
            assert_eq!(
                sh_create_leaf_condition_ex(
                    raw_pk.as_ptr().add(1) as *const PropertyKey,
                    COP_GREATERTHANOREQUAL,
                    raw_pv.as_ptr().add(1),
                    sem_w.as_ptr(),
                    loc_w.as_ptr(),
                    &mut chunk_prop as *mut MockRichChunk as *mut c_void,
                    &mut chunk_op as *mut MockRichChunk as *mut c_void,
                    &mut chunk_val as *mut MockRichChunk as *mut c_void,
                    pcf,
                    &IID_ICONDITION2,
                    &mut cond2,
                ),
                S_OK
            );
            assert!(!cond2.is_null());
            assert_eq!(chunk_prop.refs.load(Ordering::Acquire), 2);
            assert_eq!(chunk_op.refs.load(Ordering::Acquire), 2);
            assert_eq!(chunk_val.refs.load(Ordering::Acquire), 2);

            let mut ct: u32 = 99;
            assert_eq!(
                call_com_slot_hr(cond2, 8, &[&mut ct as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(ct, CT_LEAF_CONDITION);

            let mut pk_out = PropertyKey::default();
            let mut op_out: u32 = 0;
            let mut pv_out = OwnedPropVariant::empty();
            assert_eq!(
                call_com_slot_hr(
                    cond2,
                    16,
                    &[
                        &mut pk_out as *mut PropertyKey as u64,
                        &mut op_out as *mut u32 as u64,
                        pv_out.0.as_mut_ptr() as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(pk_out, PKEY_SIZE);
            assert_eq!(op_out, COP_GREATERTHANOREQUAL);
            let mut int_out = 0i64;
            assert_eq!(
                propsys::PropVariantToInt64(pv_out.as_ptr(), &mut int_out),
                S_OK
            );
            assert_eq!(int_out, 1024);

            let mut pname: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_hr(cond2, 10, &[&mut pname as *mut LPWSTR as u64, 0, 0]),
                S_OK
            );
            assert_eq!(read_and_free_cotask_wstr(pname), "System.Size");

            let mut vt_name: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_hr(cond2, 11, &[&mut vt_name as *mut LPWSTR as u64]),
                S_OK
            );
            assert_eq!(
                read_and_free_cotask_wstr(vt_name),
                "System.StructuredQueryType.Integer"
            );

            let mut loc_out: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_hr(cond2, 15, &[&mut loc_out as *mut LPWSTR as u64]),
                S_OK
            );
            assert_eq!(read_and_free_cotask_wstr(loc_out), "en-US");

            let mut t0: *mut c_void = null_mut();
            let mut t1: *mut c_void = null_mut();
            let mut t2: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    cond2,
                    13,
                    &[
                        &mut t0 as *mut *mut c_void as u64,
                        &mut t1 as *mut *mut c_void as u64,
                        &mut t2 as *mut *mut c_void as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(t0, &mut chunk_prop as *mut MockRichChunk as *mut c_void);
            assert_eq!(t1, &mut chunk_op as *mut MockRichChunk as *mut c_void);
            assert_eq!(t2, &mut chunk_val as *mut MockRichChunk as *mut c_void);
            com_call_release(t0);
            com_call_release(t1);
            com_call_release(t2);

            // Leaves have no subconditions.
            let mut sub_out: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    cond2,
                    9,
                    &[
                        &IID_IENUM_UNKNOWN as *const Guid as u64,
                        &mut sub_out as *mut *mut c_void as u64
                    ],
                ),
                E_FAIL
            );

            // Release cond2 -> chunk refs drop back to 1.
            assert_eq!(com_call_release(cond2), 0);
            assert_eq!(chunk_prop.refs.load(Ordering::Acquire), 1);
            assert_eq!(chunk_op.refs.load(Ordering::Acquire), 1);
            assert_eq!(chunk_val.refs.load(Ordering::Acquire), 1);

            // #817 SHCreateLeafCondition with custom PKEY and locale.
            let val_w = strings::to_wide_z("alpha");
            let pv_str = OwnedPropVariant::from_wide_units(&val_w[..val_w.len() - 1]).unwrap();
            let mut leaf: *mut c_void = null_mut();
            assert_eq!(
                sh_create_leaf_condition(
                    &PKEY_CUSTOM,
                    COP_VALUE_CONTAINS,
                    pv_str.as_ptr(),
                    loc_w.as_ptr(),
                    &IID_ICONDITION2,
                    &mut leaf,
                ),
                S_OK
            );
            let mut vt_null: LPWSTR = 1usize as LPWSTR;
            assert_eq!(
                call_com_slot_hr(leaf, 11, &[&mut vt_null as *mut LPWSTR as u64]),
                S_OK
            );
            assert!(vt_null.is_null());
            let mut loc2: LPWSTR = null_mut();
            assert_eq!(
                call_com_slot_hr(leaf, 15, &[&mut loc2 as *mut LPWSTR as u64]),
                S_OK
            );
            assert_eq!(read_and_free_cotask_wstr(loc2), "en-US");
            assert_eq!(com_call_release(leaf), 0);
            assert_eq!(com_call_release(pcf), 0);
        }
    }

    #[test]
    fn and_or_not_and_combine_conditions() {
        unsafe {
            let mut pcf: *mut c_void = null_mut();
            assert_eq!(
                sh_create_condition_factory(&IID_ICONDITION_FACTORY2, &mut pcf),
                S_OK
            );

            let pv1 = OwnedPropVariant::from_i32(10);
            let pv2 = OwnedPropVariant::from_i32(20);
            let mut c1: *mut c_void = null_mut();
            let mut c2: *mut c_void = null_mut();
            assert_eq!(
                sh_create_leaf_condition(
                    &PKEY_SIZE,
                    COP_GREATERTHAN,
                    pv1.as_ptr(),
                    null(),
                    &IID_ICONDITION,
                    &mut c1
                ),
                S_OK
            );
            assert_eq!(
                sh_create_leaf_condition(
                    &PKEY_SIZE,
                    COP_LESSTHAN,
                    pv2.as_ptr(),
                    null(),
                    &IID_ICONDITION,
                    &mut c2
                ),
                S_OK
            );

            // #830 SHCreateNotConditionEx requires QI(IID_ICondition2) on pcSub.
            let v1_vtbl = register_vtable_once(&COND_V1_VTBL, || {
                [
                    cv1_qi as *const () as usize,
                    cv1_add_ref as *const () as usize,
                    cv1_release as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                    cv1_notimpl as *const () as usize,
                ]
            });
            let mut v1_only = ConditionV1Only {
                vtbl: v1_vtbl,
                refs: AtomicU32::new(1),
                qi_calls: AtomicU32::new(0),
            };
            let mut neg_bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                sh_create_not_condition_ex(
                    &mut v1_only as *mut ConditionV1Only as *mut c_void,
                    pcf,
                    &IID_ICONDITION,
                    &mut neg_bad,
                ),
                E_NOINTERFACE
            );
            assert!(neg_bad.is_null());
            assert_eq!(v1_only.qi_calls.load(Ordering::Acquire), 1);
            assert_eq!(v1_only.refs.load(Ordering::Acquire), 1);

            // #844 SHCreateNotCondition positive round-trip.
            let mut not_c: *mut c_void = null_mut();
            assert_eq!(
                sh_create_not_condition(c1, &IID_ICONDITION, &mut not_c),
                S_OK
            );
            let mut ct = 0u32;
            assert_eq!(
                call_com_slot_hr(not_c, 8, &[&mut ct as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(ct, CT_NOT_CONDITION);
            let mut inner_c: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    not_c,
                    9,
                    &[
                        &IID_ICONDITION as *const Guid as u64,
                        &mut inner_c as *mut *mut c_void as u64
                    ],
                ),
                S_OK
            );
            assert_eq!(inner_c, c1);
            com_call_release(inner_c);
            assert_eq!(com_call_release(not_c), 0);

            // #847 SHCombineMultipleConditionsEx: empty/all-null -> E_INVALIDARG,
            // sparse single -> unwraps directly even with pcf == NULL, sparse multi -> OR.
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                sh_combine_multiple_conditions_ex(
                    CT_AND_CONDITION,
                    null(),
                    0,
                    pcf,
                    &IID_ICONDITION,
                    &mut out
                ),
                E_INVALIDARG
            );
            let all_null = [null_mut(), null_mut()];
            assert_eq!(
                sh_combine_multiple_conditions_ex(
                    CT_AND_CONDITION,
                    all_null.as_ptr(),
                    2,
                    pcf,
                    &IID_ICONDITION,
                    &mut out
                ),
                E_INVALIDARG
            );
            assert_eq!(
                sh_combine_multiple_conditions_ex(
                    CT_NOT_CONDITION,
                    &c1,
                    1,
                    pcf,
                    &IID_ICONDITION,
                    &mut out
                ),
                E_INVALIDARG
            );

            let sparse_one = [null_mut(), c1, null_mut()];
            assert_eq!(
                sh_combine_multiple_conditions_ex(
                    CT_OR_CONDITION,
                    sparse_one.as_ptr(),
                    3,
                    null_mut(), // unused for count == 1
                    &IID_ICONDITION,
                    &mut out,
                ),
                S_OK
            );
            assert_eq!(out, c1);
            com_call_release(out);

            // #825 SHCombineMultipleConditions with sparse 2 non-null conditions.
            let sparse_two = [null_mut(), c1, null_mut(), c2];
            let mut combined: *mut c_void = null_mut();
            assert_eq!(
                sh_combine_multiple_conditions(
                    CT_OR_CONDITION,
                    sparse_two.as_ptr(),
                    4,
                    &IID_ICONDITION,
                    &mut combined,
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_hr(combined, 8, &[&mut ct as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(ct, CT_OR_CONDITION);

            // Enumerate via IObjectArray and IEnumUnknown.
            let mut oa: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    combined,
                    9,
                    &[
                        &IID_IOBJECT_ARRAY as *const Guid as u64,
                        &mut oa as *mut *mut c_void as u64
                    ],
                ),
                S_OK
            );
            let mut cnt: u32 = 0;
            assert_eq!(
                call_com_slot_hr(oa, 3, &[&mut cnt as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(cnt, 2);

            // #816 SHCreateAndOrCondition reusing that IObjectArray.
            let mut and_c: *mut c_void = null_mut();
            assert_eq!(
                sh_create_and_or_condition(CT_AND_CONDITION, oa, &IID_ICONDITION, &mut and_c),
                S_OK
            );
            assert_eq!(
                call_com_slot_hr(and_c, 8, &[&mut ct as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(ct, CT_AND_CONDITION);
            let mut en: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    and_c,
                    9,
                    &[
                        &IID_IENUM_UNKNOWN as *const Guid as u64,
                        &mut en as *mut *mut c_void as u64
                    ],
                ),
                S_OK
            );
            let mut batch = [null_mut(); 3];
            let mut fetched: ULONG = 0;
            assert_eq!(
                call_com_slot_hr(
                    en,
                    3,
                    &[
                        3u64,
                        batch.as_mut_ptr() as u64,
                        &mut fetched as *mut ULONG as u64
                    ],
                ),
                S_FALSE
            );
            assert_eq!(fetched, 2);
            com_call_release(batch[0]);
            com_call_release(batch[1]);
            com_call_release(en);
            com_call_release(and_c);
            com_call_release(oa);
            com_call_release(combined);
            assert_eq!(com_call_release(c1), 0);
            assert_eq!(com_call_release(c2), 0);
            assert_eq!(com_call_release(pcf), 0);
        }
    }

    #[test]
    fn create_condition_range_and_registered_factory_override() {
        unsafe {
            // 1. Built-in Path A bounded and unbounded range.
            let sem_int = strings::to_wide_z("System.StructuredQueryType.Integer");
            let pv_lo = OwnedPropVariant::from_i32(10);
            let pv_hi = OwnedPropVariant::from_i32(25);
            let pv_empty = OwnedPropVariant::empty();

            let mut range_bounded: *mut c_void = null_mut();
            assert_eq!(
                create_condition_range(
                    &PKEY_SIZE,
                    COP_GREATERTHANOREQUAL,
                    pv_lo.as_ptr(),
                    COP_LESSTHAN,
                    pv_hi.as_ptr(),
                    sem_int.as_ptr(),
                    null(),
                    &mut range_bounded,
                ),
                S_OK
            );
            let mut ct = 0u32;
            assert_eq!(
                call_com_slot_hr(range_bounded, 8, &[&mut ct as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(ct, CT_AND_CONDITION);
            let mut oa: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    range_bounded,
                    9,
                    &[
                        &IID_IOBJECT_ARRAY as *const Guid as u64,
                        &mut oa as *mut *mut c_void as u64
                    ],
                ),
                S_OK
            );
            let mut sub0: *mut c_void = null_mut();
            let mut sub1: *mut c_void = null_mut();
            assert_eq!(
                call_com_slot_hr(
                    oa,
                    4,
                    &[
                        0,
                        &IID_ICONDITION2 as *const Guid as u64,
                        &mut sub0 as *mut *mut c_void as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_hr(
                    oa,
                    4,
                    &[
                        1,
                        &IID_ICONDITION2 as *const Guid as u64,
                        &mut sub1 as *mut *mut c_void as u64
                    ]
                ),
                S_OK
            );
            let mut op0 = 0u32;
            let mut op1 = 0u32;
            let mut v0 = OwnedPropVariant::empty();
            let mut v1 = OwnedPropVariant::empty();
            assert_eq!(
                call_com_slot_hr(
                    sub0,
                    16,
                    &[0, &mut op0 as *mut u32 as u64, v0.0.as_mut_ptr() as u64]
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_hr(
                    sub1,
                    16,
                    &[0, &mut op1 as *mut u32 as u64, v1.0.as_mut_ptr() as u64]
                ),
                S_OK
            );
            assert_eq!((op0, op1), (COP_GREATERTHANOREQUAL, COP_LESSTHAN));
            let (mut i0, mut i1) = (0i64, 0i64);
            assert_eq!(propsys::PropVariantToInt64(v0.as_ptr(), &mut i0), S_OK);
            assert_eq!(propsys::PropVariantToInt64(v1.as_ptr(), &mut i1), S_OK);
            assert_eq!((i0, i1), (10, 25));
            com_call_release(sub0);
            com_call_release(sub1);
            com_call_release(oa);
            com_call_release(range_bounded);

            // Unbounded upper (VT_EMPTY) -> single leaf via "+F".
            let mut range_unbounded: *mut c_void = null_mut();
            assert_eq!(
                create_condition_range(
                    &PKEY_SIZE,
                    COP_GREATERTHAN,
                    pv_lo.as_ptr(),
                    COP_LESSTHANOREQUAL,
                    pv_empty.as_ptr(),
                    sem_int.as_ptr(),
                    null(),
                    &mut range_unbounded,
                ),
                S_OK
            );
            assert_eq!(
                call_com_slot_hr(range_unbounded, 8, &[&mut ct as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(ct, CT_LEAF_CONDITION);
            com_call_release(range_unbounded);

            // 2. Register a custom CLSID_ConditionFactory via CoRegisterClassObject
            // to verify #817 locale forwarding, #845 exact range string "[10|(25|F",
            // and Path A -> Path B fallback when ResolveCondition returns E_FAIL.
            let mut builtin_cf: *mut c_void = null_mut();
            assert_eq!(
                create_condition_factory_instance(
                    &CLSID_CONDITION_FACTORY,
                    &IID_ICONDITION_FACTORY2,
                    null_mut(),
                    &mut builtin_cf,
                )
                .unwrap(),
                S_OK
            );
            let rf_vtbl = register_vtable_once(&REC_FACTORY_VTBL, || {
                [
                    rf_qi as *const () as usize,
                    rf_add_ref as *const () as usize,
                    rf_release as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_create_negation as *const () as usize,
                    rf_create_compound_from_oa as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_notimpl as *const () as usize,
                    rf_create_leaf as *const () as usize,
                    rf_resolve_condition as *const () as usize,
                ]
            });
            let mut rec = RecordingFactory {
                vtbl: rf_vtbl,
                refs: AtomicU32::new(1),
                delegate: builtin_cf,
                leaf_calls: AtomicU32::new(0),
                last_cop: AtomicU32::new(0),
                last_sem: Mutex::new(None),
                last_locale: Mutex::new(None),
                last_leaf_text: Mutex::new(None),
                resolve_calls: AtomicU32::new(0),
                last_sqro: AtomicU32::new(0),
                resolve_hr: AtomicI32::new(S_OK),
                compound_calls: AtomicU32::new(0),
                last_compound_count: AtomicU32::new(0),
            };
            let mcf_vtbl = register_vtable_once(&MOCK_CF_VTBL, || {
                [
                    mcf_qi as *const () as usize,
                    mcf_add_ref as *const () as usize,
                    mcf_release as *const () as usize,
                    mcf_create_instance as *const () as usize,
                    mcf_lock_server as *const () as usize,
                ]
            });
            let mut mcf = MockClassFactory {
                vtbl: mcf_vtbl,
                refs: AtomicU32::new(1),
                target: &mut rec,
            };
            let clsid_bytes = CLSID_CONDITION_FACTORY.to_bytes();
            let mut cookie: u32 = 0;
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    &mut mcf as *mut MockClassFactory as *mut c_void,
                    CLSCTX_INPROC_SERVER,
                    1, // REGCLS_MULTIPLEUSE
                    &mut cookie,
                ),
                S_OK
            );
            let revoke_guard = RevokeGuard(cookie);

            // Verify #817 passes 4th arg as pszLocaleName and pszSemanticType = NULL.
            let loc_de = strings::to_wide_z("de-DE");
            let mut c_leaf: *mut c_void = null_mut();
            assert_eq!(
                sh_create_leaf_condition(
                    &PKEY_SIZE,
                    COP_EQUAL,
                    pv_lo.as_ptr(),
                    loc_de.as_ptr(),
                    &IID_ICONDITION,
                    &mut c_leaf,
                ),
                S_OK
            );
            assert_eq!(rec.leaf_calls.load(Ordering::Acquire), 1);
            assert_eq!(*rec.last_sem.lock().unwrap(), None);
            assert_eq!(rec.last_locale.lock().unwrap().as_deref(), Some("de-DE"));
            com_call_release(c_leaf);

            // Verify #845 Path A formats "[10|(25|F" and calls ResolveCondition(sqro=1),
            // and when ResolveCondition returns E_FAIL it falls back to Path B (2 leaves + AND).
            rec.leaf_calls.store(0, Ordering::Release);
            rec.resolve_calls.store(0, Ordering::Release);
            rec.compound_calls.store(0, Ordering::Release);
            rec.resolve_hr.store(E_FAIL, Ordering::Release);
            let mut fallback_range: *mut c_void = null_mut();
            assert_eq!(
                create_condition_range(
                    &PKEY_SIZE,
                    COP_GREATERTHANOREQUAL,
                    pv_lo.as_ptr(),
                    COP_LESSTHAN,
                    pv_hi.as_ptr(),
                    sem_int.as_ptr(),
                    loc_de.as_ptr(),
                    &mut fallback_range,
                ),
                S_OK
            );
            assert_eq!(rec.resolve_calls.load(Ordering::Acquire), 1);
            assert_eq!(
                rec.last_sqro.load(Ordering::Acquire),
                SQRO_DONT_RESOLVE_DATETIME
            );
            assert_eq!(
                rec.last_leaf_text.lock().unwrap().as_deref(),
                Some("[10|(25|F")
            );
            // 1 leaf from Path A + 2 leaves from Path B = 3 total CreateLeaf calls.
            assert_eq!(rec.leaf_calls.load(Ordering::Acquire), 3);
            assert_eq!(rec.compound_calls.load(Ordering::Acquire), 1);
            assert_eq!(rec.last_compound_count.load(Ordering::Acquire), 2);
            assert_eq!(rec.last_locale.lock().unwrap().as_deref(), Some("de-DE"));
            com_call_release(fallback_range);

            // Verify excluded semantic type skips Path A directly (0 ResolveCondition calls).
            rec.leaf_calls.store(0, Ordering::Release);
            rec.resolve_calls.store(0, Ordering::Release);
            rec.compound_calls.store(0, Ordering::Release);
            let sem_excl = strings::to_wide_z("System.StructuredQueryType.AllBitsSet");
            let mut excl_range: *mut c_void = null_mut();
            assert_eq!(
                create_condition_range(
                    &PKEY_SIZE,
                    COP_GREATERTHANOREQUAL,
                    pv_lo.as_ptr(),
                    COP_LESSTHANOREQUAL,
                    pv_hi.as_ptr(),
                    sem_excl.as_ptr(),
                    loc_de.as_ptr(),
                    &mut excl_range,
                ),
                S_OK
            );
            assert_eq!(rec.resolve_calls.load(Ordering::Acquire), 0);
            assert_eq!(rec.leaf_calls.load(Ordering::Acquire), 2);
            assert_eq!(rec.compound_calls.load(Ordering::Acquire), 1);
            com_call_release(excl_range);

            assert_eq!(ole32::CoRevokeClassObject(revoke_guard.0), S_OK);
            std::mem::forget(revoke_guard);
            assert_eq!(rec.refs.load(Ordering::Acquire), 1);
            assert_eq!(mcf.refs.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(builtin_cf), 0);
        }
    }
}
