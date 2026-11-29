// Ported from Wine 11.23 dlls/dispex/ (LGPL-2.1-or-later)
//! `dispex.dll`: Dynamic Dispatch Extensions (`IDispatchEx`, `CLSID_PSFactoryBuffer`,
//! reusable dynamic expando `IDispatchEx` object for scripting engines).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::oleaut32::{SysAllocString, SysFreeString, VariantInit};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 include/dispex.idl
pub const IID_IDispatchEx: Guid = guid("a6ef9860-c720-11d0-9337-00a0c90dcaa9");
pub const IID_IDispError: Guid = guid("a6ef9861-c720-11d0-9337-00a0c90dcaa9");
pub const IID_IVariantChangeType: Guid = guid("a6ef9862-c720-11d0-9337-00a0c90dcaa9");
pub const IID_IObjectIdentity: Guid = guid("ca04b7e6-0d21-11d1-8cc5-00c04fc2b085");
pub const IID_IPSFactoryBuffer: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");
// dispex.dll proxy/stub CLSID matches its first interface IID (IDispatchEx).
pub const CLSID_PSFactoryBuffer: Guid = IID_IDispatchEx;

pub const fdexNameCaseSensitive: u32 = 0x0000_0001;
pub const fdexNameEnsure: u32 = 0x0000_0002;
pub const fdexNameImplicit: u32 = 0x0000_0004;
pub const fdexNameCaseInsensitive: u32 = 0x0000_0008;

pub const fdexPropCanGet: u32 = 0x0000_0001;
pub const fdexPropCanPut: u32 = 0x0000_0004;
pub const fdexPropCanPutRef: u32 = 0x0000_0010;
pub const fdexPropCanCall: u32 = 0x0000_0100;
pub const fdexPropDynamicType: u32 = 0x0000_0080;

pub const DISPID_UNKNOWN: i32 = -1;
pub const DISPID_STARTENUM: i32 = -1;

pub const DISPATCH_METHOD: u16 = 0x1;
pub const DISPATCH_PROPERTYGET: u16 = 0x2;
pub const DISPATCH_PROPERTYPUT: u16 = 0x4;
pub const DISPATCH_PROPERTYPUTREF: u16 = 0x8;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
pub(crate) const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
pub(crate) const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
pub(crate) const DISP_E_BADPARAMCOUNT: HRESULT = 0x8002_000Eu32 as i32;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;
const VT_I8: u16 = 20;
const VT_UI4: u16 = 19;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// ScriptVal: lock-safe value representation convertible to/from VARIANT
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum ScriptVal {
    Empty,
    Null,
    Bool(bool),
    Int(i32),
    Float(f64),
    Str(String),
    Dispatch(Arc<ComPtr>),
    Unknown(Arc<ComPtr>),
}

impl Default for ScriptVal {
    fn default() -> Self {
        Self::Empty
    }
}

impl std::fmt::Debug for ScriptVal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "Empty"),
            Self::Null => write!(f, "Null"),
            Self::Bool(b) => write!(f, "Bool({b})"),
            Self::Int(n) => write!(f, "Int({n})"),
            Self::Float(v) => write!(f, "Float({v})"),
            Self::Str(s) => write!(f, "Str({s:?})"),
            Self::Dispatch(p) => write!(f, "Dispatch({:p})", p.as_ptr()),
            Self::Unknown(p) => write!(f, "Unknown({:p})", p.as_ptr()),
        }
    }
}

impl ScriptVal {
    /// Convert a raw Windows `VARIANT` into an owned `ScriptVal`.
    /// Must NOT be called while holding a `Mutex` (may call `AddRef` on COM pointers).
    pub(crate) unsafe fn from_variant(v: *const u8) -> Self {
        if v.is_null() {
            return Self::Empty;
        }
        let vt = std::ptr::read_unaligned(v as *const u16);
        match vt {
            VT_EMPTY => Self::Empty,
            VT_NULL => Self::Null,
            VT_BOOL => Self::Bool(std::ptr::read_unaligned(v.add(8) as *const i16) != 0),
            VT_I2 => Self::Int(std::ptr::read_unaligned(v.add(8) as *const i16) as i32),
            VT_I4 => Self::Int(std::ptr::read_unaligned(v.add(8) as *const i32)),
            VT_UI4 => {
                let u = std::ptr::read_unaligned(v.add(8) as *const u32);
                if u <= i32::MAX as u32 {
                    Self::Int(u as i32)
                } else {
                    Self::Float(u as f64)
                }
            }
            VT_I8 => {
                let n = std::ptr::read_unaligned(v.add(8) as *const i64);
                if n >= i32::MIN as i64 && n <= i32::MAX as i64 {
                    Self::Int(n as i32)
                } else {
                    Self::Float(n as f64)
                }
            }
            VT_R4 => Self::Float(std::ptr::read_unaligned(v.add(8) as *const f32) as f64),
            VT_R8 => Self::Float(std::ptr::read_unaligned(v.add(8) as *const f64)),
            VT_BSTR => {
                let b = std::ptr::read_unaligned(v.add(8) as *const *const u16);
                Self::Str(if b.is_null() { String::new() } else { from_wide(b) })
            }
            VT_DISPATCH => {
                let p = std::ptr::read_unaligned(v.add(8) as *const *mut c_void);
                if p.is_null() {
                    Self::Null
                } else {
                    com_call_add_ref(p);
                    ComPtr::from_raw(p).map(Arc::new).map(Self::Dispatch).unwrap_or(Self::Null)
                }
            }
            VT_UNKNOWN => {
                let p = std::ptr::read_unaligned(v.add(8) as *const *mut c_void);
                if p.is_null() {
                    Self::Null
                } else {
                    com_call_add_ref(p);
                    ComPtr::from_raw(p).map(Arc::new).map(Self::Unknown).unwrap_or(Self::Null)
                }
            }
            _ => Self::Empty,
        }
    }

    /// Write `self` into an uninitialized/caller-owned Windows `VARIANT` buffer.
    /// Must NOT be called while holding a `Mutex` (may call `AddRef` on COM pointers).
    pub(crate) unsafe fn write_to_variant(&self, dst: *mut u8) -> HRESULT {
        if dst.is_null() {
            return E_POINTER;
        }
        VariantInit(dst);
        match self {
            Self::Empty => S_OK,
            Self::Null => {
                std::ptr::write_unaligned(dst as *mut u16, VT_NULL);
                S_OK
            }
            Self::Bool(b) => {
                std::ptr::write_unaligned(dst as *mut u16, VT_BOOL);
                std::ptr::write_unaligned(
                    dst.add(8) as *mut i16,
                    if *b { VARIANT_TRUE } else { VARIANT_FALSE },
                );
                S_OK
            }
            Self::Int(n) => {
                std::ptr::write_unaligned(dst as *mut u16, VT_I4);
                std::ptr::write_unaligned(dst.add(8) as *mut i32, *n);
                S_OK
            }
            Self::Float(v) => {
                std::ptr::write_unaligned(dst as *mut u16, VT_R8);
                std::ptr::write_unaligned(dst.add(8) as *mut f64, *v);
                S_OK
            }
            Self::Str(s) => {
                let w = to_wide_z(s);
                let b = SysAllocString(w.as_ptr());
                if b.is_null() {
                    return E_OUTOFMEMORY;
                }
                std::ptr::write_unaligned(dst as *mut u16, VT_BSTR);
                std::ptr::write_unaligned(dst.add(8) as *mut *mut u16, b);
                S_OK
            }
            Self::Dispatch(p) => {
                let raw = p.as_ptr();
                com_call_add_ref(raw);
                std::ptr::write_unaligned(dst as *mut u16, VT_DISPATCH);
                std::ptr::write_unaligned(dst.add(8) as *mut *mut c_void, raw);
                S_OK
            }
            Self::Unknown(p) => {
                let raw = p.as_ptr();
                com_call_add_ref(raw);
                std::ptr::write_unaligned(dst as *mut u16, VT_UNKNOWN);
                std::ptr::write_unaligned(dst.add(8) as *mut *mut c_void, raw);
                S_OK
            }
        }
    }

    pub(crate) fn as_f64(&self) -> f64 {
        match self {
            Self::Empty => 0.0,
            Self::Null => 0.0,
            Self::Bool(b) => if *b { 1.0 } else { 0.0 },
            Self::Int(n) => *n as f64,
            Self::Float(v) => *v,
            Self::Str(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
            Self::Dispatch(_) | Self::Unknown(_) => f64::NAN,
        }
    }

    pub(crate) fn as_bool(&self) -> bool {
        match self {
            Self::Empty | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Float(v) => *v != 0.0 && !v.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::Dispatch(_) | Self::Unknown(_) => true,
        }
    }

    pub(crate) fn to_js_string(&self) -> String {
        match self {
            Self::Empty => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
            Self::Int(n) => n.to_string(),
            Self::Float(v) => {
                if v.is_nan() {
                    "NaN".to_string()
                } else if v.is_infinite() {
                    if *v > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() }
                } else if v.fract() == 0.0 && v.abs() < 1e15 {
                    format!("{}", *v as i64)
                } else {
                    format!("{v}")
                }
            }
            Self::Str(s) => s.clone(),
            Self::Dispatch(_) | Self::Unknown(_) => "[object Object]".to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Shared DispatchEx Expando Backing Store
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DispMember {
    dispid: i32,
    name: String,
    value: ScriptVal,
    deleted: bool,
}

#[derive(Default)]
pub(crate) struct DispatchExStore {
    members: Vec<DispMember>,
    next_dispid: i32,
    case_insensitive_default: bool,
}

impl DispatchExStore {
    pub(crate) fn new(case_insensitive_default: bool) -> Self {
        Self {
            members: Vec::new(),
            next_dispid: 1,
            case_insensitive_default,
        }
    }

    fn find_idx(&self, name: &str, case_insensitive: bool) -> Option<usize> {
        self.members.iter().position(|m| {
            !m.deleted
                && if case_insensitive {
                    m.name.eq_ignore_ascii_case(name)
                } else {
                    m.name == name
                }
        })
    }

    pub(crate) fn get_or_ensure(&mut self, name: &str, ensure: bool, case_insensitive: bool) -> Option<i32> {
        if let Some(idx) = self.find_idx(name, case_insensitive) {
            return Some(self.members[idx].dispid);
        }
        if !ensure {
            return None;
        }
        let id = self.next_dispid;
        self.next_dispid = self.next_dispid.saturating_add(1);
        self.members.push(DispMember {
            dispid: id,
            name: name.to_string(),
            value: ScriptVal::Empty,
            deleted: false,
        });
        Some(id)
    }

    pub(crate) fn set_by_name(&mut self, name: &str, val: ScriptVal) -> Option<ScriptVal> {
        let ci = self.case_insensitive_default;
        if let Some(idx) = self.find_idx(name, ci) {
            return Some(std::mem::replace(&mut self.members[idx].value, val));
        }
        let id = self.next_dispid;
        self.next_dispid = self.next_dispid.saturating_add(1);
        self.members.push(DispMember {
            dispid: id,
            name: name.to_string(),
            value: val,
            deleted: false,
        });
        None
    }

    pub(crate) fn get_by_name(&self, name: &str) -> Option<ScriptVal> {
        let ci = self.case_insensitive_default;
        self.find_idx(name, ci).map(|i| self.members[i].value.clone())
    }

    pub(crate) fn get_by_id(&self, dispid: i32) -> Option<ScriptVal> {
        self.members
            .iter()
            .find(|m| !m.deleted && m.dispid == dispid)
            .map(|m| m.value.clone())
    }

    pub(crate) fn set_by_id(&mut self, dispid: i32, val: ScriptVal) -> Result<ScriptVal, ScriptVal> {
        if let Some(m) = self.members.iter_mut().find(|m| !m.deleted && m.dispid == dispid) {
            Ok(std::mem::replace(&mut m.value, val))
        } else {
            Err(val)
        }
    }

    pub(crate) fn delete_by_name(&mut self, name: &str, case_insensitive: bool) -> Option<ScriptVal> {
        let idx = self.find_idx(name, case_insensitive)?;
        self.members[idx].deleted = true;
        Some(std::mem::take(&mut self.members[idx].value))
    }

    pub(crate) fn delete_by_id(&mut self, dispid: i32) -> Option<ScriptVal> {
        let m = self.members.iter_mut().find(|m| !m.deleted && m.dispid == dispid)?;
        m.deleted = true;
        Some(std::mem::take(&mut m.value))
    }

    pub(crate) fn member_name(&self, dispid: i32) -> Option<String> {
        self.members
            .iter()
            .find(|m| !m.deleted && m.dispid == dispid)
            .map(|m| m.name.clone())
    }

    pub(crate) fn next_dispid(&self, cur: i32) -> Option<i32> {
        if cur == DISPID_STARTENUM {
            self.members.iter().find(|m| !m.deleted).map(|m| m.dispid)
        } else {
            let mut found = false;
            for m in &self.members {
                if found {
                    if !m.deleted {
                        return Some(m.dispid);
                    }
                } else if m.dispid == cur {
                    found = true;
                }
            }
            None
        }
    }
}

// ---------------------------------------------------------------------------
// IDispatchEx COM Object (15 slots: 0..7 IDispatch + 7..14 IDispatchEx)
// ---------------------------------------------------------------------------

#[repr(C)]
struct DispParams {
    rgvarg: *mut u8,
    rgdispid_named_args: *mut i32,
    c_args: u32,
    c_named_args: u32,
}

struct DispatchExInner {
    store: Arc<Mutex<DispatchExStore>>,
}

impl Drop for DispatchExInner {
    fn drop(&mut self) {
        // Take all values out before releasing the lock so COM releases happen outside Mutex.
        let old_vals: Vec<ScriptVal> = {
            let mut g = self.store.lock().unwrap_or_else(|e| e.into_inner());
            if Arc::strong_count(&self.store) == 1 {
                g.members.drain(..).map(|m| m.value).collect()
            } else {
                Vec::new()
            }
        };
        drop(old_vals);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDispEx = *mut ComObj<DispatchExInner>;

unsafe extern "win64" fn dex_qi(this: PDispEx, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IDispatchEx])
}

unsafe extern "win64" fn dex_get_type_info_count(_this: PDispEx, pctinfo: *mut u32) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn dex_get_type_info(
    _this: PDispEx,
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}

unsafe extern "win64" fn dex_get_ids_of_names(
    this: PDispEx,
    _riid: *const Guid,
    names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if this.is_null() || rgdispid.is_null() || (cnames > 0 && names.is_null()) {
        return E_POINTER;
    }
    if cnames == 0 {
        return S_OK;
    }
    let mut g = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let ci = g.case_insensitive_default;
    let mut hr = S_OK;
    for i in 0..cnames as usize {
        let name_ptr = std::ptr::read_unaligned(names.add(i));
        let name = if name_ptr.is_null() { String::new() } else { from_wide(name_ptr) };
        if let Some(id) = g.get_or_ensure(&name, false, ci) {
            std::ptr::write_unaligned(rgdispid.add(i), id);
        } else {
            std::ptr::write_unaligned(rgdispid.add(i), DISPID_UNKNOWN);
            hr = DISP_E_UNKNOWNNAME;
        }
    }
    hr
}

unsafe extern "win64" fn dex_invoke(
    this: PDispEx,
    dispid: i32,
    _riid: *const Guid,
    lcid: u32,
    flags: u16,
    params: *mut c_void,
    result: *mut u8,
    excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    dex_invoke_ex(this, dispid, lcid, flags, params, result, excep, std::ptr::null_mut())
}

unsafe extern "win64" fn dex_get_disp_id(
    this: PDispEx,
    bstr_name: *const u16,
    grfdex: u32,
    pid: *mut i32,
) -> HRESULT {
    if this.is_null() || pid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pid, DISPID_UNKNOWN);
    if bstr_name.is_null() {
        return DISP_E_UNKNOWNNAME;
    }
    let name = from_wide(bstr_name);
    let ensure = (grfdex & fdexNameEnsure) != 0;
    let mut g = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let ci = if (grfdex & fdexNameCaseSensitive) != 0 {
        false
    } else if (grfdex & fdexNameCaseInsensitive) != 0 {
        true
    } else {
        g.case_insensitive_default
    };
    match g.get_or_ensure(&name, ensure, ci) {
        Some(id) => {
            std::ptr::write_unaligned(pid, id);
            S_OK
        }
        None => DISP_E_UNKNOWNNAME,
    }
}

unsafe extern "win64" fn dex_invoke_ex(
    this: PDispEx,
    dispid: i32,
    _lcid: u32,
    flags: u16,
    params: *mut c_void,
    result: *mut u8,
    _excep: *mut c_void,
    _psp_caller: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (flags & (DISPATCH_PROPERTYPUT | DISPATCH_PROPERTYPUTREF)) != 0 {
        if params.is_null() {
            return DISP_E_BADPARAMCOUNT;
        }
        let dp = std::ptr::read_unaligned(params as *const DispParams);
        if dp.c_args < 1 || dp.rgvarg.is_null() {
            return DISP_E_BADPARAMCOUNT;
        }
        // Convert VARIANT outside the Mutex!
        let new_val = ScriptVal::from_variant(dp.rgvarg);
        let old = {
            let mut g = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
            g.set_by_id(dispid, new_val)
        };
        match old {
            Ok(prev) => {
                drop(prev); // Release previous COM ref outside Mutex!
                S_OK
            }
            Err(unused) => {
                drop(unused); // Release unused COM ref outside Mutex!
                DISP_E_MEMBERNOTFOUND
            }
        }
    } else if (flags & (DISPATCH_PROPERTYGET | DISPATCH_METHOD)) != 0 {
        let val = {
            let g = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
            g.get_by_id(dispid)
        };
        let Some(v) = val else {
            return DISP_E_MEMBERNOTFOUND;
        };
        if !result.is_null() {
            // Write VARIANT outside the Mutex!
            return v.write_to_variant(result);
        }
        S_OK
    } else {
        DISP_E_MEMBERNOTFOUND
    }
}

unsafe extern "win64" fn dex_delete_member_by_name(
    this: PDispEx,
    bstr_name: *const u16,
    grfdex: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if bstr_name.is_null() {
        return S_OK;
    }
    let name = from_wide(bstr_name);
    let old = {
        let mut g = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
        let ci = if (grfdex & fdexNameCaseSensitive) != 0 {
            false
        } else if (grfdex & fdexNameCaseInsensitive) != 0 {
            true
        } else {
            g.case_insensitive_default
        };
        g.delete_by_name(&name, ci)
    };
    drop(old); // Release outside Mutex
    S_OK
}

unsafe extern "win64" fn dex_delete_member_by_dispid(this: PDispEx, dispid: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut g = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
        g.delete_by_id(dispid)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn dex_get_member_properties(
    this: PDispEx,
    dispid: i32,
    grfdex_fetch: u32,
    pgrfdex: *mut u32,
) -> HRESULT {
    if this.is_null() || pgrfdex.is_null() {
        return E_POINTER;
    }
    let exists = ComObj::inner(this)
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_by_id(dispid)
        .is_some();
    if !exists {
        std::ptr::write_unaligned(pgrfdex, 0);
        return DISP_E_MEMBERNOTFOUND;
    }
    let props = (fdexPropCanGet | fdexPropCanPut | fdexPropCanPutRef | fdexPropDynamicType)
        & grfdex_fetch;
    std::ptr::write_unaligned(pgrfdex, props);
    S_OK
}

unsafe extern "win64" fn dex_get_member_name(
    this: PDispEx,
    dispid: i32,
    pbstr_name: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pbstr_name.is_null() {
        return E_POINTER;
    }
    write_null_out(pbstr_name);
    let name = ComObj::inner(this)
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .member_name(dispid);
    let Some(n) = name else {
        return DISP_E_MEMBERNOTFOUND;
    };
    let w = to_wide_z(&n);
    let b = SysAllocString(w.as_ptr());
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pbstr_name, b);
    S_OK
}

unsafe extern "win64" fn dex_get_next_dispid(
    this: PDispEx,
    _grfdex: u32,
    id: i32,
    pid: *mut i32,
) -> HRESULT {
    if this.is_null() || pid.is_null() {
        return E_POINTER;
    }
    let next = ComObj::inner(this)
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .next_dispid(id);
    match next {
        Some(n) => {
            std::ptr::write_unaligned(pid, n);
            S_OK
        }
        None => {
            std::ptr::write_unaligned(pid, DISPID_UNKNOWN);
            S_FALSE
        }
    }
}

unsafe extern "win64" fn dex_get_namespace_parent(
    _this: PDispEx,
    ppunk: *mut *mut c_void,
) -> HRESULT {
    if ppunk.is_null() {
        return E_POINTER;
    }
    write_null_out(ppunk);
    S_OK
}

fn dispatch_ex_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dex_qi as *const () as usize,                         // 0: QueryInterface
            com_add_ref::<DispatchExInner> as *const () as usize, // 1: AddRef
            com_release::<DispatchExInner> as *const () as usize, // 2: Release
            dex_get_type_info_count as *const () as usize,        // 3: GetTypeInfoCount
            dex_get_type_info as *const () as usize,              // 4: GetTypeInfo
            dex_get_ids_of_names as *const () as usize,           // 5: GetIDsOfNames
            dex_invoke as *const () as usize,                     // 6: Invoke
            dex_get_disp_id as *const () as usize,                // 7: GetDispID
            dex_invoke_ex as *const () as usize,                  // 8: InvokeEx
            dex_delete_member_by_name as *const () as usize,      // 9: DeleteMemberByName
            dex_delete_member_by_dispid as *const () as usize,    // 10: DeleteMemberByDispID
            dex_get_member_properties as *const () as usize,      // 11: GetMemberProperties
            dex_get_member_name as *const () as usize,            // 12: GetMemberName
            dex_get_next_dispid as *const () as usize,            // 13: GetNextDispID
            dex_get_namespace_parent as *const () as usize,       // 14: GetNameSpaceParent
        ]
    })
}

/// Create an `IDispatchEx` COM object backed by `store` (shared with script engines).
pub(crate) fn create_dispatch_ex_with_store(store: Arc<Mutex<DispatchExStore>>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(dispatch_ex_vtbl(), DispatchExInner { store }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IPSFactoryBuffer / IClassFactory for dispex.dll
// ---------------------------------------------------------------------------

struct DispExPsFactoryInner;

impl Drop for DispExPsFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPs = *mut ComObj<DispExPsFactoryInner>;

unsafe extern "win64" fn ps_qi(this: PPs, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPSFactoryBuffer])
}

unsafe extern "win64" fn ps_create_proxy(
    _this: PPs,
    _outer: *mut c_void,
    _riid: *const Guid,
    pp_proxy: *mut *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_proxy);
    write_null_out(ppv);
    E_NOTIMPL
}

unsafe extern "win64" fn ps_create_stub(
    _this: PPs,
    _riid: *const Guid,
    _server: *mut c_void,
    pp_stub: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_stub);
    E_NOTIMPL
}

fn ps_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            com_add_ref::<DispExPsFactoryInner> as *const () as usize,
            com_release::<DispExPsFactoryInner> as *const () as usize,
            ps_create_proxy as *const () as usize,
            ps_create_stub as *const () as usize,
        ]
    })
}

struct DispExClassFactory;

impl Drop for DispExClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PCF = *mut ComObj<DispExClassFactory>;

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PCF,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IDispatch || iid == IID_IDispatchEx {
        let obj = create_dispatch_ex_with_store(Arc::new(Mutex::new(DispatchExStore::new(false))));
        std::ptr::write_unaligned(ppv, obj);
        return S_OK;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(ps_factory_vtbl(), DispExPsFactoryInner);
    let hr = ps_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PCF, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DispExClassFactory> as *const () as usize,
            com_release::<DispExClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 dispex.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_PSFactoryBuffer {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IPSFactoryBuffer {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(ps_factory_vtbl(), DispExPsFactoryInner);
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), DispExClassFactory);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = SysFreeString;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::oleaut32::VariantClear;

    #[test]
    fn exports_present_in_dispex_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "dispex.dll").expect("dispex.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn dispatch_ex_dynamic_expando_lifecycle() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IClassFactory, &mut cf), S_OK);
            let mut dex: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IDispatchEx as *const Guid as u64, &mut dex as *mut _ as u64),
                S_OK
            );
            assert!(!dex.is_null());

            // GetDispID with fdexNameEnsure creates property
            let name_w = to_wide_z("answer");
            let b_name = SysAllocString(name_w.as_ptr());
            let mut dispid = DISPID_UNKNOWN;
            assert_eq!(
                com_call_slot(dex, 7, b_name as u64, fdexNameEnsure as u64, &mut dispid as *mut _ as u64),
                S_OK
            );
            assert!(dispid > 0);

            // InvokeEx PROPERTYPUT -> 42
            let mut arg = [0u8; 24];
            ScriptVal::Int(42).write_to_variant(arg.as_mut_ptr());
            let mut dp = DispParams {
                rgvarg: arg.as_mut_ptr(),
                rgdispid_named_args: std::ptr::null_mut(),
                c_args: 1,
                c_named_args: 0,
            };
            assert_eq!(
                com_call_slot_raw(
                    dex,
                    8,
                    &[
                        dispid as u64,
                        0,
                        DISPATCH_PROPERTYPUT as u64,
                        &mut dp as *mut _ as u64,
                        0,
                        0,
                        0
                    ]
                ),
                Some(S_OK as u64)
            );

            // InvokeEx PROPERTYGET -> 42
            let mut res = [0u8; 24];
            VariantInit(res.as_mut_ptr());
            assert_eq!(
                com_call_slot_raw(
                    dex,
                    8,
                    &[
                        dispid as u64,
                        0,
                        DISPATCH_PROPERTYGET as u64,
                        0,
                        res.as_mut_ptr() as u64,
                        0,
                        0
                    ]
                ),
                Some(S_OK as u64)
            );
            assert_eq!(std::ptr::read_unaligned(res.as_ptr() as *const u16), VT_I4);
            assert_eq!(std::ptr::read_unaligned(res.as_ptr().add(8) as *const i32), 42);
            let _ = VariantClear(res.as_mut_ptr());

            // GetNextDispID & GetMemberName
            let mut next_id = DISPID_UNKNOWN;
            assert_eq!(
                com_call_slot(dex, 13, 0, DISPID_STARTENUM as u32 as u64, &mut next_id as *mut _ as u64),
                S_OK
            );
            assert_eq!(next_id, dispid);
            let mut out_name: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(dex, 12, dispid as u64, &mut out_name as *mut _ as u64, 0), S_OK);
            assert_eq!(from_wide(out_name), "answer");
            SysFreeString(out_name);

            // DeleteMemberByName & verify gone
            assert_eq!(com_call_slot(dex, 9, b_name as u64, fdexNameCaseSensitive as u64, 0), S_OK);
            let mut check_id = 0i32;
            assert_eq!(
                com_call_slot(dex, 7, b_name as u64, 0, &mut check_id as *mut _ as u64),
                DISP_E_UNKNOWNNAME
            );
            SysFreeString(b_name);

            com_call_release(dex);
            com_call_release(cf);
        }
    }

    #[test]
    fn class_factory_rejects_psfactory_qi_and_unknown_dispid_put_returns_err_val() {
        unsafe {
            // IClassFactory must not advertise IID_IPSFactoryBuffer directly.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut bad: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    0,
                    &[&IID_IPSFactoryBuffer as *const Guid as u64, &mut bad as *mut _ as u64]
                ),
                Some(E_NOINTERFACE as u32 as u64)
            );
            assert!(bad.is_null());
            com_call_release(cf);

            // Direct DllGetClassObject for IID_IPSFactoryBuffer still succeeds.
            let mut psf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IPSFactoryBuffer, &mut psf),
                S_OK
            );
            assert!(!psf.is_null());
            com_call_release(psf);

            // set_by_id returns Err(val) so callers drop COM refs outside the Mutex.
            let mut store = DispatchExStore::new(false);
            let res = store.set_by_id(9999, ScriptVal::Int(7));
            assert!(matches!(res, Err(ScriptVal::Int(7))));
        }
    }
}
