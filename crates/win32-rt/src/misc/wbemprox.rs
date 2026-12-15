// Ported from Wine 11.23 dlls/wbemprox/ (LGPL-2.1-or-later)
//! `wbemprox.dll`: Windows Management Instrumentation (WMI) COM provider
//! (`IWbemLocator`, `IWbemServices`, `IEnumWbemClassObject`, `IWbemClassObject`,
//! `IWbemObjectAccess`, `IWbemQualifierSet`, `IWbemContext`, `IClientSecurity`)
//! with a real WQL parser/evaluator backed by live host hardware/OS data.

mod schema575;
mod tables;
mod wql;

pub(crate) use schema575::numeric_map;

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_call_slot, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::oleaut32::{
    SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetUBound, SafeArrayGetVartype,
    SafeArrayPutElement, SafeArrayGetElement, SysAllocString, SysFreeString, VariantClear,
    VariantInit,
};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tables::{known_class_names, query_hostname, query_table_rows, WmiNamespace, WmiRow};
use wql::{
    eval_expr, parse_wql, WmiProperty, WmiVal, WqlQuery, CIM_BOOLEAN, CIM_DATETIME, CIM_EMPTY,
    CIM_FLAG_ARRAY, CIM_REAL32, CIM_REAL64, CIM_REFERENCE, CIM_SINT16, CIM_SINT32, CIM_SINT64,
    CIM_SINT8, CIM_STRING, CIM_UINT16, CIM_UINT32, CIM_UINT64, CIM_UINT8,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (wbemcli.idl / objidl.idl)
// ---------------------------------------------------------------------------

pub const CLSID_WbemLocator: Guid = guid("4590f811-1d3a-11d0-891f-00aa004b2e24");
pub const CLSID_WbemAdministrativeLocator: Guid = guid("cb8555cc-9128-11d1-ad9b-00c04fd8fdff");
pub const CLSID_WbemContext: Guid = guid("674b6698-ee92-11d0-ad71-00c04fd8fdff");
pub const CLSID_WbemClassObject: Guid = guid("9a653086-174f-11d2-b5f9-00104b703efd");

pub const IID_IWbemLocator: Guid = guid("dc12a687-737f-11cf-884d-00aa004b2e24");
pub const IID_IWbemServices: Guid = guid("9556dc99-828c-11cf-a37e-00aa003240c7");
pub const IID_IEnumWbemClassObject: Guid = guid("027947e1-d731-11ce-a357-000000000001");
pub const IID_IWbemClassObject: Guid = guid("dc12a681-737f-11cf-884d-00aa004b2e24");
pub const IID_IWbemObjectAccess: Guid = guid("49353c9a-516b-11d1-aea6-00c04fb68820");
pub const IID_IWbemQualifierSet: Guid = guid("dc12a680-737f-11cf-884d-00aa004b2e24");
pub const IID_IWbemContext: Guid = guid("44aca674-e8fc-11d0-a07c-00c04fb68820");
pub const IID_IClientSecurity: Guid = guid("0000013d-0000-0000-c000-000000000046");

// ---------------------------------------------------------------------------
// WBEMSTATUS HRESULTs & Flags
// ---------------------------------------------------------------------------

pub const WBEM_S_NO_ERROR: HRESULT = 0;
pub const WBEM_S_FALSE: HRESULT = 1;
pub const WBEM_S_NO_MORE_DATA: HRESULT = 0x0004_0005;
pub const WBEM_E_FAILED: HRESULT = 0x8004_1001u32 as i32;
pub const WBEM_E_NOT_FOUND: HRESULT = 0x8004_1002u32 as i32;
pub const WBEM_E_TYPE_MISMATCH: HRESULT = 0x8004_1005u32 as i32;
pub const WBEM_E_OUT_OF_MEMORY: HRESULT = 0x8004_1006u32 as i32;
pub const WBEM_E_INVALID_PARAMETER: HRESULT = 0x8004_1008u32 as i32;
pub const WBEM_E_NOT_SUPPORTED: HRESULT = 0x8004_100Cu32 as i32;
pub const WBEM_E_INVALID_NAMESPACE: HRESULT = 0x8004_100Eu32 as i32;
pub const WBEM_E_INVALID_CLASS: HRESULT = 0x8004_1010u32 as i32;
pub const WBEM_E_TRANSPORT_FAILURE: HRESULT = 0x8004_1015u32 as i32;
pub const WBEM_E_INVALID_QUERY: HRESULT = 0x8004_1017u32 as i32;
pub const WBEM_E_INVALID_QUERY_TYPE: HRESULT = 0x8004_1018u32 as i32;
pub const WBEM_E_INVALID_OBJECT_PATH: HRESULT = 0x8004_103Au32 as i32;
pub const WBEM_E_BUFFER_TOO_SMALL: HRESULT = 0x8004_103Cu32 as i32;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const WBEM_GENUS_CLASS: i32 = 1;
const WBEM_GENUS_INSTANCE: i32 = 2;

const WBEM_FLAG_KEYS_ONLY: i32 = 0x04;
const WBEM_FLAG_SYSTEM_ONLY: i32 = 0x30;
const WBEM_FLAG_NONSYSTEM_ONLY: i32 = 0x40;
const WBEM_MASK_CONDITION_ORIGIN: i32 = 0x70;

const WBEM_FLAG_DIRECT_READ: i32 = 0x200;
const WBEM_FLAG_USE_AMENDED_QUALIFIERS: i32 = 0x0002_0000;

const WBEM_FLAVOR_ORIGIN_LOCAL: i32 = 0x00;
const WBEM_FLAVOR_ORIGIN_SYSTEM: i32 = 0x40;
const WBEM_FLAVOR_AMENDED: i32 = 0x80;

const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_ARRAY: u16 = 0x2000;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// Helpers: BSTR, VARIANT, SAFEARRAY
// ---------------------------------------------------------------------------

unsafe fn alloc_bstr_str(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_variant_bstr(v: *mut u8, s: &str) -> HRESULT {
    if v.is_null() {
        return S_OK;
    }
    VariantInit(v);
    let b = alloc_bstr_str(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(v as *mut u16, VT_BSTR);
    std::ptr::write_unaligned(v.add(8) as *mut *mut u16, b);
    S_OK
}

unsafe fn write_variant_null(v: *mut u8) {
    if !v.is_null() {
        VariantInit(v);
        std::ptr::write_unaligned(v as *mut u16, VT_NULL);
    }
}

unsafe fn write_variant_wmi(v: *mut u8, val: &WmiVal) -> HRESULT {
    if v.is_null() {
        return S_OK;
    }
    VariantInit(v);
    match val {
        WmiVal::Null => {
            std::ptr::write_unaligned(v as *mut u16, VT_NULL);
            S_OK
        }
        WmiVal::Bool(b) => {
            std::ptr::write_unaligned(v as *mut u16, VT_BOOL);
            std::ptr::write_unaligned(v.add(8) as *mut i16, if *b { -1i16 } else { 0i16 });
            S_OK
        }
        WmiVal::SInt8(x) => {
            std::ptr::write_unaligned(v as *mut u16, VT_I1);
            std::ptr::write_unaligned(v.add(8) as *mut i8, *x);
            S_OK
        }
        WmiVal::UInt8(x) => {
            std::ptr::write_unaligned(v as *mut u16, VT_UI1);
            std::ptr::write_unaligned(v.add(8) as *mut u8, *x);
            S_OK
        }
        WmiVal::SInt16(x) => {
            std::ptr::write_unaligned(v as *mut u16, VT_I2);
            std::ptr::write_unaligned(v.add(8) as *mut i16, *x);
            S_OK
        }
        WmiVal::UInt16(x) => {
            // WMI returns CIM_UINT16 as VT_I4 (matches Windows & Wine to_vartype).
            std::ptr::write_unaligned(v as *mut u16, VT_I4);
            std::ptr::write_unaligned(v.add(8) as *mut i32, *x as i32);
            S_OK
        }
        WmiVal::SInt32(x) => {
            std::ptr::write_unaligned(v as *mut u16, VT_I4);
            std::ptr::write_unaligned(v.add(8) as *mut i32, *x);
            S_OK
        }
        WmiVal::UInt32(x) => {
            // WMI returns CIM_UINT32 as VT_I4 (matches Windows & Wine to_vartype).
            std::ptr::write_unaligned(v as *mut u16, VT_I4);
            std::ptr::write_unaligned(v.add(8) as *mut i32, *x as i32);
            S_OK
        }
        WmiVal::SInt64(x) => write_variant_bstr(v, &x.to_string()),
        WmiVal::UInt64(x) => write_variant_bstr(v, &x.to_string()),
        WmiVal::Real32(x) => {
            std::ptr::write_unaligned(v as *mut u16, VT_R4);
            std::ptr::write_unaligned(v.add(8) as *mut f32, *x);
            S_OK
        }
        WmiVal::Real64(x) => {
            std::ptr::write_unaligned(v as *mut u16, VT_R8);
            std::ptr::write_unaligned(v.add(8) as *mut f64, *x);
            S_OK
        }
        WmiVal::String(s) | WmiVal::DateTime(s) | WmiVal::Reference(s) => write_variant_bstr(v, s),
        WmiVal::StringArray(items) => {
            let sa = make_bstr_safearray(items);
            if sa.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(v as *mut u16, VT_BSTR | VT_ARRAY);
            std::ptr::write_unaligned(v.add(8) as *mut *mut u8, sa);
            S_OK
        }
        WmiVal::UInt8Array(items) => {
            let sa = SafeArrayCreateVector(VT_UI1, 0, items.len() as u32);
            if sa.is_null() {
                return E_OUTOFMEMORY;
            }
            for (i, b) in items.iter().enumerate() {
                let idx = i as i32;
                let hr = SafeArrayPutElement(sa, &idx, b as *const u8 as *const c_void);
                if hr != S_OK {
                    SafeArrayDestroy(sa);
                    return hr;
                }
            }
            std::ptr::write_unaligned(v as *mut u16, VT_UI1 | VT_ARRAY);
            std::ptr::write_unaligned(v.add(8) as *mut *mut u8, sa);
            S_OK
        }
        WmiVal::UInt16Array(items) => {
            let sa = SafeArrayCreateVector(VT_I4, 0, items.len() as u32);
            if sa.is_null() {
                return E_OUTOFMEMORY;
            }
            for (i, &val16) in items.iter().enumerate() {
                let idx = i as i32;
                let val32 = val16 as i32;
                let hr = SafeArrayPutElement(sa, &idx, &val32 as *const i32 as *const c_void);
                if hr != S_OK {
                    SafeArrayDestroy(sa);
                    return hr;
                }
            }
            std::ptr::write_unaligned(v as *mut u16, VT_I4 | VT_ARRAY);
            std::ptr::write_unaligned(v.add(8) as *mut *mut u8, sa);
            S_OK
        }
        WmiVal::UInt32Array(items) => {
            let sa = SafeArrayCreateVector(VT_I4, 0, items.len() as u32);
            if sa.is_null() {
                return E_OUTOFMEMORY;
            }
            for (i, &val32) in items.iter().enumerate() {
                let idx = i as i32;
                let v_i32 = val32 as i32;
                let hr = SafeArrayPutElement(sa, &idx, &v_i32 as *const i32 as *const c_void);
                if hr != S_OK {
                    SafeArrayDestroy(sa);
                    return hr;
                }
            }
            std::ptr::write_unaligned(v as *mut u16, VT_I4 | VT_ARRAY);
            std::ptr::write_unaligned(v.add(8) as *mut *mut u8, sa);
            S_OK
        }
    }
}

unsafe fn make_bstr_safearray(items: &[String]) -> *mut u8 {
    let sa = SafeArrayCreateVector(VT_BSTR, 0, items.len() as u32);
    if sa.is_null() {
        return std::ptr::null_mut();
    }
    for (i, s) in items.iter().enumerate() {
        let b = alloc_bstr_str(s);
        if b.is_null() {
            SafeArrayDestroy(sa);
            return std::ptr::null_mut();
        }
        let idx = i as i32;
        let hr = SafeArrayPutElement(sa, &idx, b as *const c_void);
        SysFreeString(b);
        if hr != S_OK {
            SafeArrayDestroy(sa);
            return std::ptr::null_mut();
        }
    }
    sa
}

unsafe fn read_variant_wmi(v: *const u8, hint_cim: u32) -> Result<(WmiVal, u32), HRESULT> {
    if v.is_null() {
        return Ok((WmiVal::Null, if hint_cim != 0 { hint_cim } else { CIM_EMPTY }));
    }
    let vt = std::ptr::read_unaligned(v as *const u16);
    if (vt & VT_ARRAY) != 0 {
        let psa = std::ptr::read_unaligned(v.add(8) as *const *mut u8);
        if psa.is_null() {
            return Ok((WmiVal::Null, hint_cim));
        }
        let mut elem_vt: u16 = 0;
        if SafeArrayGetVartype(psa, &mut elem_vt) != S_OK {
            return Err(WBEM_E_TYPE_MISMATCH);
        }
        let mut ubound: i32 = -1;
        let _ = SafeArrayGetUBound(psa, 1, &mut ubound);
        let count = (ubound + 1).max(0) as usize;
        match elem_vt {
            VT_BSTR => {
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let idx = i as i32;
                    let mut b: *mut u16 = std::ptr::null_mut();
                    if SafeArrayGetElement(psa, &idx, &mut b as *mut *mut u16 as *mut c_void) == S_OK
                    {
                        out.push(if b.is_null() { String::new() } else { from_wide(b) });
                        if !b.is_null() {
                            SysFreeString(b);
                        }
                    }
                }
                return Ok((WmiVal::StringArray(out), CIM_STRING | CIM_FLAG_ARRAY));
            }
            VT_UI1 => {
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let idx = i as i32;
                    let mut b: u8 = 0;
                    if SafeArrayGetElement(psa, &idx, &mut b as *mut u8 as *mut c_void) == S_OK {
                        out.push(b);
                    }
                }
                return Ok((WmiVal::UInt8Array(out), CIM_UINT8 | CIM_FLAG_ARRAY));
            }
            VT_I4 | VT_UI4 => {
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let idx = i as i32;
                    let mut x: u32 = 0;
                    if SafeArrayGetElement(psa, &idx, &mut x as *mut u32 as *mut c_void) == S_OK {
                        out.push(x);
                    }
                }
                return Ok((WmiVal::UInt32Array(out), CIM_UINT32 | CIM_FLAG_ARRAY));
            }
            _ => return Err(WBEM_E_TYPE_MISMATCH),
        }
    }
    match vt {
        0 | VT_NULL => Ok((WmiVal::Null, if hint_cim != 0 { hint_cim } else { CIM_STRING })),
        VT_BOOL => {
            let b = std::ptr::read_unaligned(v.add(8) as *const i16) != 0;
            Ok((WmiVal::Bool(b), CIM_BOOLEAN))
        }
        VT_I1 => Ok((WmiVal::SInt8(std::ptr::read_unaligned(v.add(8) as *const i8)), CIM_SINT8)),
        VT_UI1 => Ok((WmiVal::UInt8(std::ptr::read_unaligned(v.add(8))), CIM_UINT8)),
        VT_I2 => Ok((WmiVal::SInt16(std::ptr::read_unaligned(v.add(8) as *const i16)), CIM_SINT16)),
        VT_UI2 => Ok((WmiVal::UInt16(std::ptr::read_unaligned(v.add(8) as *const u16)), CIM_UINT16)),
        VT_I4 => {
            let x = std::ptr::read_unaligned(v.add(8) as *const i32);
            if hint_cim == CIM_UINT32 {
                Ok((WmiVal::UInt32(x as u32), CIM_UINT32))
            } else if hint_cim == CIM_UINT16 {
                Ok((WmiVal::UInt16(x as u16), CIM_UINT16))
            } else {
                Ok((WmiVal::SInt32(x), CIM_SINT32))
            }
        }
        VT_UI4 => Ok((WmiVal::UInt32(std::ptr::read_unaligned(v.add(8) as *const u32)), CIM_UINT32)),
        VT_I8 => Ok((WmiVal::SInt64(std::ptr::read_unaligned(v.add(8) as *const i64)), CIM_SINT64)),
        VT_UI8 => Ok((WmiVal::UInt64(std::ptr::read_unaligned(v.add(8) as *const u64)), CIM_UINT64)),
        VT_R4 => Ok((WmiVal::Real32(std::ptr::read_unaligned(v.add(8) as *const f32)), CIM_REAL32)),
        VT_R8 => Ok((WmiVal::Real64(std::ptr::read_unaligned(v.add(8) as *const f64)), CIM_REAL64)),
        VT_BSTR => {
            let b = std::ptr::read_unaligned(v.add(8) as *const *const u16);
            let s = if b.is_null() { String::new() } else { from_wide(b) };
            let cim = if hint_cim == CIM_DATETIME || hint_cim == CIM_REFERENCE {
                hint_cim
            } else {
                CIM_STRING
            };
            Ok((WmiVal::String(s), cim))
        }
        _ => Err(WBEM_E_TYPE_MISMATCH),
    }
}

// ---------------------------------------------------------------------------
// IClientSecurity singleton (supports CoSetProxyBlanket on WMI interfaces)
// ---------------------------------------------------------------------------

struct ClientSecurityInner;

unsafe extern "win64" fn cs_qi(
    this: *mut ComObj<ClientSecurityInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClientSecurity])
}

unsafe extern "win64" fn cs_query_blanket(
    _this: *mut ComObj<ClientSecurityInner>,
    _proxy: *mut c_void,
    authn_svc: *mut u32,
    authz_svc: *mut u32,
    server_princ: *mut *mut u16,
    authn_level: *mut u32,
    imp_level: *mut u32,
    auth_info: *mut *mut c_void,
    caps: *mut u32,
) -> HRESULT {
    if !authn_svc.is_null() {
        std::ptr::write_unaligned(authn_svc, 0);
    }
    if !authz_svc.is_null() {
        std::ptr::write_unaligned(authz_svc, 0);
    }
    if !server_princ.is_null() {
        std::ptr::write_unaligned(server_princ, std::ptr::null_mut());
    }
    if !authn_level.is_null() {
        std::ptr::write_unaligned(authn_level, 1);
    }
    if !imp_level.is_null() {
        std::ptr::write_unaligned(imp_level, 3);
    }
    if !auth_info.is_null() {
        std::ptr::write_unaligned(auth_info, std::ptr::null_mut());
    }
    if !caps.is_null() {
        std::ptr::write_unaligned(caps, 0);
    }
    S_OK
}

unsafe extern "win64" fn cs_set_blanket(
    _this: *mut ComObj<ClientSecurityInner>,
    _proxy: *mut c_void,
    _authn_svc: u32,
    _authz_svc: u32,
    _server_princ: *mut u16,
    _authn_level: u32,
    _imp_level: u32,
    _auth_info: *mut c_void,
    _caps: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn cs_copy_proxy(
    _this: *mut ComObj<ClientSecurityInner>,
    _proxy: *mut c_void,
    pp_copy: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_copy);
    WBEM_E_FAILED
}

fn client_security_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cs_qi as *const () as usize,
            com_add_ref::<ClientSecurityInner> as *const () as usize,
            com_release::<ClientSecurityInner> as *const () as usize,
            cs_query_blanket as *const () as usize,
            cs_set_blanket as *const () as usize,
            cs_copy_proxy as *const () as usize,
        ]
    })
}

fn create_client_security() -> *mut c_void {
    ComObj::new(client_security_vtbl(), ClientSecurityInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// IWbemQualifierSet
// ---------------------------------------------------------------------------

struct QualEntry {
    name: String,
    value: WmiVal,
    flavor: i32,
}

struct QualifierSetInner {
    state: Mutex<(Vec<QualEntry>, Option<usize>)>,
}

impl Drop for QualifierSetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn qs_qi(
    this: *mut ComObj<QualifierSetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWbemQualifierSet])
}

unsafe extern "win64" fn qs_get(
    this: *mut ComObj<QualifierSetInner>,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
    pflavor: *mut i32,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let found = {
        let g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        g.0.iter()
            .find(|q| q.name.eq_ignore_ascii_case(&key))
            .map(|q| (q.value.clone(), q.flavor))
    };
    let Some((val, fl)) = found else {
        return WBEM_E_NOT_FOUND;
    };
    if !pflavor.is_null() {
        std::ptr::write_unaligned(pflavor, fl);
    }
    write_variant_wmi(pval, &val)
}

unsafe extern "win64" fn qs_put(
    this: *mut ComObj<QualifierSetInner>,
    name: LPCWSTR,
    pval: *mut u8,
    flavor: i32,
) -> HRESULT {
    if this.is_null() || name.is_null() || pval.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let Ok((val, _)) = read_variant_wmi(pval, 0) else {
        return WBEM_E_TYPE_MISMATCH;
    };
    let inner = ComObj::inner(this);
    let mut g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = g.0.iter_mut().find(|q| q.name.eq_ignore_ascii_case(&key)) {
        existing.value = val;
        existing.flavor = flavor;
    } else {
        g.0.push(QualEntry { name: key, value: val, flavor });
    }
    S_OK
}

unsafe extern "win64" fn qs_delete(
    this: *mut ComObj<QualifierSetInner>,
    name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let mut g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let before = g.0.len();
    g.0.retain(|q| !q.name.eq_ignore_ascii_case(&key));
    if g.0.len() == before {
        WBEM_E_NOT_FOUND
    } else {
        S_OK
    }
}

unsafe extern "win64" fn qs_get_names(
    this: *mut ComObj<QualifierSetInner>,
    _flags: i32,
    pnames: *mut *mut u8,
) -> HRESULT {
    if this.is_null() || pnames.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let names: Vec<String> = {
        let g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        g.0.iter().map(|q| q.name.clone()).collect()
    };
    let sa = make_bstr_safearray(&names);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pnames, sa);
    S_OK
}

unsafe extern "win64" fn qs_begin_enum(
    this: *mut ComObj<QualifierSetInner>,
    _flags: i32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    g.1 = Some(0);
    S_OK
}

unsafe extern "win64" fn qs_next(
    this: *mut ComObj<QualifierSetInner>,
    _flags: i32,
    pname: *mut *mut u16,
    pval: *mut u8,
    pflavor: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let next_item = {
        let mut g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = g.1.unwrap_or(0);
        if idx >= g.0.len() {
            None
        } else {
            g.1 = Some(idx + 1);
            let q = &g.0[idx];
            Some((q.name.clone(), q.value.clone(), q.flavor))
        }
    };
    let Some((name, val, fl)) = next_item else {
        return WBEM_S_NO_MORE_DATA;
    };
    if !pname.is_null() {
        std::ptr::write_unaligned(pname, alloc_bstr_str(&name));
    }
    if !pflavor.is_null() {
        std::ptr::write_unaligned(pflavor, fl);
    }
    write_variant_wmi(pval, &val)
}

unsafe extern "win64" fn qs_end_enum(this: *mut ComObj<QualifierSetInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut g = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    g.1 = None;
    S_OK
}

fn qualifier_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qs_qi as *const () as usize,
            com_add_ref::<QualifierSetInner> as *const () as usize,
            com_release::<QualifierSetInner> as *const () as usize,
            qs_get as *const () as usize,
            qs_put as *const () as usize,
            qs_delete as *const () as usize,
            qs_get_names as *const () as usize,
            qs_begin_enum as *const () as usize,
            qs_next as *const () as usize,
            qs_end_enum as *const () as usize,
        ]
    })
}

fn create_qualifier_set(entries: Vec<QualEntry>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        qualifier_set_vtbl(),
        QualifierSetInner {
            state: Mutex::new((entries, None)),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IWbemClassObject + IWbemObjectAccess
// ---------------------------------------------------------------------------

struct ClassObjState {
    class_name: String,
    namespace: WmiNamespace,
    genus: i32,
    selected_cols: Option<Vec<String>>,
    props: Vec<WmiProperty>,
    schema: Option<&'static schema575::WmiClassSchema>,
    use_amended_qualifiers: bool,
    enum_flags: i32,
    enum_pos: Option<usize>,
    method_enum_pos: Option<usize>,
    locked: bool,
}

impl ClassObjState {
    fn visible_props(&self) -> Vec<WmiProperty> {
        match &self.selected_cols {
            None => self.props.clone(),
            Some(cols) => self
                .props
                .iter()
                .filter(|p| cols.iter().any(|c| c.eq_ignore_ascii_case(&p.name)))
                .cloned()
                .collect(),
        }
    }

    fn relpath(&self) -> Option<String> {
        if self.selected_cols.is_some() {
            return None;
        }
        if self.genus == WBEM_GENUS_CLASS {
            return Some(self.class_name.clone());
        }
        let keys: Vec<String> = self
            .props
            .iter()
            .filter(|p| p.is_key)
            .map(|p| format!("{}={}", p.name, p.value.to_mof_literal()))
            .collect();
        if keys.is_empty() {
            Some(self.class_name.clone())
        } else {
            Some(format!("{}.{}", self.class_name, keys.join(",")))
        }
    }

    fn full_path(&self) -> Option<String> {
        let rel = self.relpath()?;
        Some(format!(
            "\\\\{}\\{}:{}",
            query_hostname(),
            self.namespace.canonical_name(),
            rel
        ))
    }

    fn system_prop_names() -> &'static [&'static str] {
        &[
            "__GENUS",
            "__CLASS",
            "__SUPERCLASS",
            "__DYNASTY",
            "__RELPATH",
            "__PROPERTY_COUNT",
            "__DERIVATION",
            "__SERVER",
            "__NAMESPACE",
            "__PATH",
        ]
    }

    fn get_system_prop(&self, name: &str) -> Option<(WmiVal, u32)> {
        match name.to_ascii_uppercase().as_str() {
            "__GENUS" => Some((WmiVal::SInt32(self.genus), CIM_SINT32)),
            "__CLASS" => Some((WmiVal::String(self.class_name.clone()), CIM_STRING)),
            "__DYNASTY" => {
                let dynasty = self
                    .schema
                    .and_then(|s| s.superclass)
                    .unwrap_or(self.class_name.as_str());
                Some((WmiVal::String(dynasty.to_string()), CIM_STRING))
            }
            "__SUPERCLASS" => match self.schema.and_then(|s| s.superclass) {
                Some(sup) => Some((WmiVal::String(sup.to_string()), CIM_STRING)),
                None => Some((WmiVal::Null, CIM_STRING)),
            },
            "__PROPERTY_COUNT" => {
                let count = self.visible_props().len() as i32;
                Some((WmiVal::SInt32(count), CIM_SINT32))
            }
            "__DERIVATION" => {
                let deriv = match self.schema.and_then(|s| s.superclass) {
                    Some(sup) => vec![sup.to_string()],
                    None => Vec::new(),
                };
                Some((WmiVal::StringArray(deriv), CIM_STRING | CIM_FLAG_ARRAY))
            }
            "__SERVER" => {
                if self.selected_cols.is_some() {
                    Some((WmiVal::Null, CIM_STRING))
                } else {
                    Some((WmiVal::String(query_hostname()), CIM_STRING))
                }
            }
            "__NAMESPACE" => {
                if self.selected_cols.is_some() {
                    Some((WmiVal::Null, CIM_STRING))
                } else {
                    Some((
                        WmiVal::String(self.namespace.canonical_name().to_string()),
                        CIM_STRING,
                    ))
                }
            }
            "__RELPATH" => match self.relpath() {
                Some(r) => Some((WmiVal::String(r), CIM_STRING)),
                None => Some((WmiVal::Null, CIM_STRING)),
            },
            "__PATH" => match self.full_path() {
                Some(p) => Some((WmiVal::String(p), CIM_STRING)),
                None => Some((WmiVal::Null, CIM_STRING)),
            },
            _ => None,
        }
    }

    fn enumeration_list(&self, flags: i32) -> Vec<(String, WmiVal, u32, i32)> {
        let origin_mask = flags & WBEM_MASK_CONDITION_ORIGIN;
        let keys_only = (flags & WBEM_FLAG_KEYS_ONLY) != 0;
        let mut out = Vec::new();
        if origin_mask != WBEM_FLAG_NONSYSTEM_ONLY && !keys_only {
            for &sp in Self::system_prop_names() {
                if let Some((val, cim)) = self.get_system_prop(sp) {
                    out.push((sp.to_string(), val, cim, WBEM_FLAVOR_ORIGIN_SYSTEM));
                }
            }
        }
        if origin_mask != WBEM_FLAG_SYSTEM_ONLY {
            for p in self.visible_props() {
                if keys_only && !p.is_key {
                    continue;
                }
                out.push((p.name, p.value, p.cim_type, WBEM_FLAVOR_ORIGIN_LOCAL));
            }
        }
        out
    }

    fn format_mof(&self) -> String {
        let mut out = format!("\ninstance of {}\n{{\n", self.class_name);
        for p in self.visible_props() {
            if !p.value.is_null() {
                out.push_str(&format!("\t{} = {};\n", p.name, p.value.to_mof_literal()));
            }
        }
        out.push_str("};\n");
        out
    }
}

struct ClassObjInner {
    state: Mutex<ClassObjState>,
}

impl Drop for ClassObjInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn co_qi(
    this: *mut ComObj<ClassObjInner>,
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
    if iid == IID_IClientSecurity {
        std::ptr::write_unaligned(ppv, create_client_security());
        return S_OK;
    }
    qi_helper(this, riid, ppv, &[IID_IWbemClassObject, IID_IWbemObjectAccess])
}

unsafe extern "win64" fn co_get_qualifier_set(
    this: *mut ComObj<ClassObjInner>,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_qual);
    if this.is_null() || pp_qual.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let entries = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(schema) = st.schema {
            schema.class_qualifiers(st.use_amended_qualifiers)
        } else {
            vec![QualEntry {
                name: "dynamic".to_string(),
                value: WmiVal::Bool(true),
                flavor: WBEM_FLAVOR_ORIGIN_LOCAL,
            }]
        }
    };
    std::ptr::write_unaligned(pp_qual, create_qualifier_set(entries));
    S_OK
}

unsafe extern "win64" fn co_get(
    this: *mut ComObj<ClassObjInner>,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
    ptype: *mut i32,
    pflavor: *mut i32,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let found = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if key.starts_with("__") {
            st.get_system_prop(&key)
                .map(|(v, c)| (v, c, WBEM_FLAVOR_ORIGIN_SYSTEM))
        } else {
            let visible = st.visible_props();
            visible
                .into_iter()
                .find(|p| p.name.eq_ignore_ascii_case(&key))
                .map(|p| (p.value, p.cim_type, WBEM_FLAVOR_ORIGIN_LOCAL))
        }
    };
    let Some((val, cim, flavor)) = found else {
        return WBEM_E_NOT_FOUND;
    };
    if !ptype.is_null() {
        std::ptr::write_unaligned(ptype, cim as i32);
    }
    if !pflavor.is_null() {
        std::ptr::write_unaligned(pflavor, flavor);
    }
    write_variant_wmi(pval, &val)
}

unsafe extern "win64" fn co_put(
    this: *mut ComObj<ClassObjInner>,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
    cim_type: i32,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    if key.starts_with("__") {
        return WBEM_E_INVALID_PARAMETER;
    }
    let Ok((val, inferred_cim)) = read_variant_wmi(pval, cim_type as u32) else {
        return WBEM_E_TYPE_MISMATCH;
    };
    let final_cim = if cim_type != 0 {
        cim_type as u32
    } else {
        inferred_cim
    };
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = st.props.iter_mut().find(|p| p.name.eq_ignore_ascii_case(&key)) {
        p.value = val;
        if cim_type != 0 {
            p.cim_type = cim_type as u32;
        }
    } else {
        st.props.push(WmiProperty {
            name: key,
            cim_type: final_cim,
            value: val,
            is_key: false,
        });
    }
    S_OK
}

unsafe extern "win64" fn co_delete(
    this: *mut ComObj<ClassObjInner>,
    name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let before = st.props.len();
    st.props.retain(|p| !p.name.eq_ignore_ascii_case(&key));
    if st.props.len() == before {
        WBEM_E_NOT_FOUND
    } else {
        S_OK
    }
}

unsafe extern "win64" fn co_get_names(
    this: *mut ComObj<ClassObjInner>,
    _qual_name: LPCWSTR,
    flags: i32,
    _qual_val: *mut u8,
    pnames: *mut *mut u8,
) -> HRESULT {
    if this.is_null() || pnames.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let names: Vec<String> = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.enumeration_list(flags)
            .into_iter()
            .map(|(n, _, _, _)| n)
            .collect()
    };
    let sa = make_bstr_safearray(&names);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pnames, sa);
    S_OK
}

unsafe extern "win64" fn co_begin_enum(
    this: *mut ComObj<ClassObjInner>,
    enum_flags: i32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.enum_flags = enum_flags;
    st.enum_pos = Some(0);
    S_OK
}

unsafe extern "win64" fn co_next(
    this: *mut ComObj<ClassObjInner>,
    flags: i32,
    pname: *mut *mut u16,
    pval: *mut u8,
    ptype: *mut i32,
    pflavor: *mut i32,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let item = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let pos = st.enum_pos.unwrap_or(0);
        let list = st.enumeration_list(st.enum_flags);
        if pos >= list.len() {
            None
        } else {
            st.enum_pos = Some(pos + 1);
            Some(list[pos].clone())
        }
    };
    let Some((name, val, cim, flavor)) = item else {
        return WBEM_S_NO_MORE_DATA;
    };
    if !pname.is_null() {
        std::ptr::write_unaligned(pname, alloc_bstr_str(&name));
    }
    if !ptype.is_null() {
        std::ptr::write_unaligned(ptype, cim as i32);
    }
    if !pflavor.is_null() {
        std::ptr::write_unaligned(pflavor, flavor);
    }
    write_variant_wmi(pval, &val)
}

unsafe extern "win64" fn co_end_enum(this: *mut ComObj<ClassObjInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.enum_pos = None;
    S_OK
}

unsafe extern "win64" fn co_get_prop_qualifier_set(
    this: *mut ComObj<ClassObjInner>,
    prop: LPCWSTR,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_qual);
    if this.is_null() || prop.is_null() || pp_qual.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(prop);
    let inner = ComObj::inner(this);
    let entries = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.props.iter().find(|p| p.name.eq_ignore_ascii_case(&key)) else {
            return WBEM_E_NOT_FOUND;
        };
        if let Some(ps) = st.schema.and_then(|s| s.find_property(&p.name)) {
            ps.qualifiers_for_com(st.use_amended_qualifiers)
        } else if p.is_key {
            vec![QualEntry {
                name: "key".to_string(),
                value: WmiVal::Bool(true),
                flavor: WBEM_FLAVOR_ORIGIN_LOCAL,
            }]
        } else {
            Vec::new()
        }
    };
    std::ptr::write_unaligned(pp_qual, create_qualifier_set(entries));
    S_OK
}

unsafe extern "win64" fn co_clone(
    this: *mut ComObj<ClassObjInner>,
    pp_copy: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_copy.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let cloned = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        ClassObjState {
            class_name: st.class_name.clone(),
            namespace: st.namespace,
            genus: st.genus,
            selected_cols: st.selected_cols.clone(),
            props: st.props.clone(),
            schema: st.schema,
            use_amended_qualifiers: st.use_amended_qualifiers,
            enum_flags: 0,
            enum_pos: None,
            method_enum_pos: None,
            locked: false,
        }
    };
    std::ptr::write_unaligned(pp_copy, create_class_obj_from_state(cloned));
    S_OK
}

unsafe extern "win64" fn co_get_object_text(
    this: *mut ComObj<ClassObjInner>,
    _flags: i32,
    pstr: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pstr.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mof = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.format_mof()
    };
    let b = alloc_bstr_str(&mof);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pstr, b);
    S_OK
}

unsafe extern "win64" fn co_spawn_derived_class(
    this: *mut ComObj<ClassObjInner>,
    flags: i32,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_new.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    co_clone(this, pp_new)
}

unsafe extern "win64" fn co_spawn_instance(
    this: *mut ComObj<ClassObjInner>,
    flags: i32,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_new.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let spawned = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        ClassObjState {
            class_name: st.class_name.clone(),
            namespace: st.namespace,
            genus: WBEM_GENUS_INSTANCE,
            selected_cols: None,
            props: st
                .props
                .iter()
                .map(|p| WmiProperty {
                    name: p.name.clone(),
                    cim_type: p.cim_type,
                    value: WmiVal::Null,
                    is_key: p.is_key,
                })
                .collect(),
            schema: st.schema,
            use_amended_qualifiers: st.use_amended_qualifiers,
            enum_flags: 0,
            enum_pos: None,
            method_enum_pos: None,
            locked: false,
        }
    };
    std::ptr::write_unaligned(pp_new, create_class_obj_from_state(spawned));
    S_OK
}

unsafe extern "win64" fn co_compare_to(
    this: *mut ComObj<ClassObjInner>,
    _flags: i32,
    other: *mut c_void,
) -> HRESULT {
    if this.is_null() || other.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    if this as *mut c_void == other {
        return WBEM_S_NO_ERROR;
    }
    let Some(other_obj) = ComObj::<ClassObjInner>::from_iface(other, class_obj_vtbl()) else {
        return WBEM_S_FALSE;
    };
    let p_this = this as usize;
    let p_other = other_obj as *const ComObj<ClassObjInner> as usize;
    if p_this == p_other {
        return WBEM_S_NO_ERROR;
    }
    // Canonical pointer-address lock ordering prevents AB-BA deadlock under concurrent
    // CompareTo(a, b) / CompareTo(b, a).
    let (a, b) = if p_this < p_other {
        let g1 = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let g2 = other_obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (g1, g2)
    } else {
        let g2 = other_obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let g1 = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g1, g2)
    };
    if a.class_name.eq_ignore_ascii_case(&b.class_name) && a.props.len() == b.props.len() {
        let all_eq = a.props.iter().zip(b.props.iter()).all(|(pa, pb)| {
            pa.name.eq_ignore_ascii_case(&pb.name) && pa.value == pb.value
        });
        if all_eq {
            return WBEM_S_NO_ERROR;
        }
    }
    WBEM_S_FALSE
}

unsafe extern "win64" fn co_get_property_origin(
    this: *mut ComObj<ClassObjInner>,
    name: LPCWSTR,
    pclass: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || name.is_null() || pclass.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let cls = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.props.iter().any(|p| p.name.eq_ignore_ascii_case(&key)) {
            Some(st.class_name.clone())
        } else {
            None
        }
    };
    let Some(cls_name) = cls else {
        return WBEM_E_NOT_FOUND;
    };
    std::ptr::write_unaligned(pclass, alloc_bstr_str(&cls_name));
    S_OK
}

unsafe extern "win64" fn co_inherits_from(
    this: *mut ComObj<ClassObjInner>,
    ancestor: LPCWSTR,
) -> HRESULT {
    if this.is_null() || ancestor.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let anc = from_wide(ancestor);
    let inner = ComObj::inner(this);
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.class_name.eq_ignore_ascii_case(&anc)
        || st
            .schema
            .and_then(|s| s.superclass)
            .is_some_and(|sup| sup.eq_ignore_ascii_case(&anc))
    {
        WBEM_S_NO_ERROR
    } else {
        WBEM_S_FALSE
    }
}

unsafe extern "win64" fn co_get_method(
    _this: *mut ComObj<ClassObjInner>,
    _name: LPCWSTR,
    _flags: i32,
    pp_in: *mut *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_in);
    write_null_out(pp_out);
    WBEM_E_NOT_FOUND
}

unsafe extern "win64" fn co_put_method(
    _this: *mut ComObj<ClassObjInner>,
    _name: LPCWSTR,
    _flags: i32,
    _p_in: *mut c_void,
    _p_out: *mut c_void,
) -> HRESULT {
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn co_delete_method(
    _this: *mut ComObj<ClassObjInner>,
    _name: LPCWSTR,
) -> HRESULT {
    WBEM_E_NOT_FOUND
}

unsafe extern "win64" fn co_begin_method_enum(
    this: *mut ComObj<ClassObjInner>,
    _flags: i32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.method_enum_pos = Some(0);
    S_OK
}

unsafe extern "win64" fn co_next_method(
    _this: *mut ComObj<ClassObjInner>,
    _flags: i32,
    pname: *mut *mut u16,
    pp_in: *mut *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    if !pname.is_null() {
        std::ptr::write_unaligned(pname, std::ptr::null_mut());
    }
    write_null_out(pp_in);
    write_null_out(pp_out);
    WBEM_S_NO_MORE_DATA
}

unsafe extern "win64" fn co_end_method_enum(this: *mut ComObj<ClassObjInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.method_enum_pos = None;
    S_OK
}

unsafe extern "win64" fn co_get_method_qualifier_set(
    _this: *mut ComObj<ClassObjInner>,
    _method: LPCWSTR,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_qual);
    WBEM_E_NOT_FOUND
}

unsafe extern "win64" fn co_get_method_origin(
    _this: *mut ComObj<ClassObjInner>,
    _method: LPCWSTR,
    pclass: *mut *mut u16,
) -> HRESULT {
    if !pclass.is_null() {
        std::ptr::write_unaligned(pclass, std::ptr::null_mut());
    }
    WBEM_E_NOT_FOUND
}

// IWbemObjectAccess methods (slots 27..37)

unsafe extern "win64" fn co_get_property_handle(
    this: *mut ComObj<ClassObjInner>,
    prop_name: LPCWSTR,
    ptype: *mut i32,
    phandle: *mut i32,
) -> HRESULT {
    if this.is_null() || prop_name.is_null() || phandle.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(prop_name);
    let inner = ComObj::inner(this);
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((idx, p)) = st
        .props
        .iter()
        .enumerate()
        .find(|(_, p)| p.name.eq_ignore_ascii_case(&key))
    {
        if !ptype.is_null() {
            std::ptr::write_unaligned(ptype, p.cim_type as i32);
        }
        std::ptr::write_unaligned(phandle, (idx + 1) as i32);
        S_OK
    } else {
        WBEM_E_NOT_FOUND
    }
}

unsafe extern "win64" fn co_write_property_value(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    num_bytes: i32,
    data: *const u8,
) -> HRESULT {
    if this.is_null() || handle <= 0 || num_bytes < 0 || (num_bytes > 0 && data.is_null()) {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let bytes = if num_bytes == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(data, num_bytes as usize).to_vec()
    };
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.props.get_mut(idx) else {
        return WBEM_E_INVALID_PARAMETER;
    };
    match p.cim_type {
        CIM_UINT8 | CIM_SINT8 if bytes.len() == 1 => {
            p.value = if p.cim_type == CIM_UINT8 {
                WmiVal::UInt8(bytes[0])
            } else {
                WmiVal::SInt8(bytes[0] as i8)
            };
        }
        CIM_UINT16 | CIM_SINT16 if bytes.len() == 2 => {
            let v = u16::from_le_bytes([bytes[0], bytes[1]]);
            p.value = if p.cim_type == CIM_UINT16 {
                WmiVal::UInt16(v)
            } else {
                WmiVal::SInt16(v as i16)
            };
        }
        CIM_BOOLEAN if bytes.len() == 2 => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]);
            p.value = WmiVal::Bool(v != 0);
        }
        CIM_UINT32 | CIM_SINT32 if bytes.len() == 4 => {
            let v = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            p.value = if p.cim_type == CIM_UINT32 {
                WmiVal::UInt32(v)
            } else {
                WmiVal::SInt32(v as i32)
            };
        }
        CIM_UINT64 | CIM_SINT64 if bytes.len() == 8 => {
            let v = u64::from_le_bytes(bytes[..8].try_into().unwrap());
            p.value = if p.cim_type == CIM_UINT64 {
                WmiVal::UInt64(v)
            } else {
                WmiVal::SInt64(v as i64)
            };
        }
        CIM_REAL32 if bytes.len() == 4 => {
            let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            p.value = WmiVal::Real32(v);
        }
        CIM_REAL64 if bytes.len() == 8 => {
            let v = f64::from_le_bytes(bytes[..8].try_into().unwrap());
            p.value = WmiVal::Real64(v);
        }
        CIM_STRING | CIM_DATETIME | CIM_REFERENCE => {
            let mut u16s = Vec::with_capacity(bytes.len() / 2);
            for chunk in bytes.chunks_exact(2) {
                let u = u16::from_le_bytes([chunk[0], chunk[1]]);
                if u == 0 {
                    break;
                }
                u16s.push(u);
            }
            p.value = WmiVal::String(String::from_utf16_lossy(&u16s));
        }
        _ => p.value = WmiVal::UInt8Array(bytes),
    }
    S_OK
}

unsafe extern "win64" fn co_read_property_value(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    buf_size: i32,
    pnum_bytes: *mut i32,
    data: *mut u8,
) -> HRESULT {
    if this.is_null() || handle <= 0 || pnum_bytes.is_null() || buf_size < 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let inner = ComObj::inner(this);
    let raw: Vec<u8> = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.props.get(idx) else {
            return WBEM_E_INVALID_PARAMETER;
        };
        match &p.value {
            WmiVal::UInt32(v) => v.to_le_bytes().to_vec(),
            WmiVal::SInt32(v) => v.to_le_bytes().to_vec(),
            WmiVal::UInt64(v) => v.to_le_bytes().to_vec(),
            WmiVal::SInt64(v) => v.to_le_bytes().to_vec(),
            WmiVal::UInt16(v) => v.to_le_bytes().to_vec(),
            WmiVal::SInt16(v) => v.to_le_bytes().to_vec(),
            WmiVal::UInt8(v) => vec![*v],
            WmiVal::SInt8(v) => vec![*v as u8],
            WmiVal::Real32(v) => v.to_le_bytes().to_vec(),
            WmiVal::Real64(v) => v.to_le_bytes().to_vec(),
            WmiVal::Bool(b) => (if *b { -1i16 } else { 0i16 }).to_le_bytes().to_vec(),
            WmiVal::String(s) | WmiVal::DateTime(s) | WmiVal::Reference(s) => {
                to_wide_z(s).iter().flat_map(|u| u.to_le_bytes()).collect()
            }
            WmiVal::UInt8Array(b) => b.clone(),
            _ => Vec::new(),
        }
    };
    std::ptr::write_unaligned(pnum_bytes, raw.len() as i32);
    if (buf_size as usize) < raw.len() {
        return WBEM_E_BUFFER_TOO_SMALL;
    }
    if !raw.is_empty() {
        if data.is_null() {
            return WBEM_E_INVALID_PARAMETER;
        }
        std::ptr::copy_nonoverlapping(raw.as_ptr(), data, raw.len());
    }
    S_OK
}

unsafe extern "win64" fn co_read_dword(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    pdw: *mut u32,
) -> HRESULT {
    if this.is_null() || handle <= 0 || pdw.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let inner = ComObj::inner(this);
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.props.get(idx) else {
        return WBEM_E_INVALID_PARAMETER;
    };
    let val = p.value.as_i64().unwrap_or(0) as u32;
    std::ptr::write_unaligned(pdw, val);
    S_OK
}

unsafe extern "win64" fn co_write_dword(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    dw: u32,
) -> HRESULT {
    if this.is_null() || handle <= 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.props.get_mut(idx) else {
        return WBEM_E_INVALID_PARAMETER;
    };
    p.value = WmiVal::UInt32(dw);
    S_OK
}

unsafe extern "win64" fn co_read_qword(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    pqw: *mut u64,
) -> HRESULT {
    if this.is_null() || handle <= 0 || pqw.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let inner = ComObj::inner(this);
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.props.get(idx) else {
        return WBEM_E_INVALID_PARAMETER;
    };
    let val = match &p.value {
        WmiVal::UInt64(v) => *v,
        _ => p.value.as_i64().unwrap_or(0) as u64,
    };
    std::ptr::write_unaligned(pqw, val);
    S_OK
}

unsafe extern "win64" fn co_write_qword(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    qw: u64,
) -> HRESULT {
    if this.is_null() || handle <= 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.props.get_mut(idx) else {
        return WBEM_E_INVALID_PARAMETER;
    };
    p.value = WmiVal::UInt64(qw);
    S_OK
}

unsafe extern "win64" fn co_get_prop_info_by_handle(
    this: *mut ComObj<ClassObjInner>,
    handle: i32,
    pname: *mut *mut u16,
    ptype: *mut i32,
) -> HRESULT {
    if this.is_null() || handle <= 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let idx = (handle - 1) as usize;
    let inner = ComObj::inner(this);
    let info = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.props.get(idx).map(|p| (p.name.clone(), p.cim_type))
    };
    let Some((name, cim)) = info else {
        return WBEM_E_INVALID_PARAMETER;
    };
    if !pname.is_null() {
        std::ptr::write_unaligned(pname, alloc_bstr_str(&name));
    }
    if !ptype.is_null() {
        std::ptr::write_unaligned(ptype, cim as i32);
    }
    S_OK
}

unsafe extern "win64" fn co_lock(this: *mut ComObj<ClassObjInner>, _flags: i32) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.locked = true;
    S_OK
}

unsafe extern "win64" fn co_unlock(this: *mut ComObj<ClassObjInner>, _flags: i32) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.locked = false;
    S_OK
}

fn class_obj_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 37]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            co_qi as *const () as usize,                      // 0
            com_add_ref::<ClassObjInner> as *const () as usize, // 1
            com_release::<ClassObjInner> as *const () as usize, // 2
            co_get_qualifier_set as *const () as usize,       // 3
            co_get as *const () as usize,                     // 4
            co_put as *const () as usize,                     // 5
            co_delete as *const () as usize,                  // 6
            co_get_names as *const () as usize,               // 7
            co_begin_enum as *const () as usize,              // 8
            co_next as *const () as usize,                    // 9
            co_end_enum as *const () as usize,                // 10
            co_get_prop_qualifier_set as *const () as usize,  // 11
            co_clone as *const () as usize,                   // 12
            co_get_object_text as *const () as usize,         // 13
            co_spawn_derived_class as *const () as usize,     // 14
            co_spawn_instance as *const () as usize,          // 15
            co_compare_to as *const () as usize,              // 16
            co_get_property_origin as *const () as usize,     // 17
            co_inherits_from as *const () as usize,           // 18
            co_get_method as *const () as usize,              // 19
            co_put_method as *const () as usize,              // 20
            co_delete_method as *const () as usize,           // 21
            co_begin_method_enum as *const () as usize,       // 22
            co_next_method as *const () as usize,             // 23
            co_end_method_enum as *const () as usize,         // 24
            co_get_method_qualifier_set as *const () as usize, // 25
            co_get_method_origin as *const () as usize,       // 26
            // IWbemObjectAccess extension:
            co_get_property_handle as *const () as usize,     // 27
            co_write_property_value as *const () as usize,    // 28
            co_read_property_value as *const () as usize,     // 29
            co_read_dword as *const () as usize,              // 30
            co_write_dword as *const () as usize,             // 31
            co_read_qword as *const () as usize,              // 32
            co_write_qword as *const () as usize,             // 33
            co_get_prop_info_by_handle as *const () as usize, // 34
            co_lock as *const () as usize,                    // 35
            co_unlock as *const () as usize,                  // 36
        ]
    })
}

fn create_class_obj_from_state(state: ClassObjState) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(class_obj_vtbl(), ClassObjInner { state: Mutex::new(state) }) as *mut c_void
}

fn create_class_obj_from_row(
    row: WmiRow,
    selected_cols: Option<Vec<String>>,
    genus: i32,
) -> *mut c_void {
    create_class_obj_from_state(ClassObjState {
        class_name: row.class_name,
        namespace: row.namespace,
        genus,
        selected_cols,
        props: row.props,
        schema: None,
        use_amended_qualifiers: false,
        enum_flags: 0,
        enum_pos: None,
        method_enum_pos: None,
        locked: false,
    })
}

// ---------------------------------------------------------------------------
// IEnumWbemClassObject
// ---------------------------------------------------------------------------

struct EnumInner {
    rows: Arc<Vec<WmiRow>>,
    selected_cols: Option<Vec<String>>,
    genus: i32,
    pos: Mutex<usize>,
}

impl Drop for EnumInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn enum_qi(
    this: *mut ComObj<EnumInner>,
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
    if iid == IID_IClientSecurity {
        std::ptr::write_unaligned(ppv, create_client_security());
        return S_OK;
    }
    qi_helper(this, riid, ppv, &[IID_IEnumWbemClassObject])
}

unsafe extern "win64" fn enum_reset(this: *mut ComObj<EnumInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    *inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn enum_next(
    this: *mut ComObj<EnumInner>,
    _timeout: i32,
    count: u32,
    ap_objects: *mut *mut c_void,
    pu_returned: *mut u32,
) -> HRESULT {
    if this.is_null() || ap_objects.is_null() || pu_returned.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pu_returned, 0);
    let inner = ComObj::inner(this);
    let slice: Vec<WmiRow> = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.rows.len().saturating_sub(*pos);
        let take = (count as usize).min(avail);
        let out = inner.rows[*pos..*pos + take].to_vec();
        *pos += take;
        out
    };
    for (i, row) in slice.iter().enumerate() {
        let obj = create_class_obj_from_row(row.clone(), inner.selected_cols.clone(), inner.genus);
        std::ptr::write_unaligned(ap_objects.add(i), obj);
    }
    std::ptr::write_unaligned(pu_returned, slice.len() as u32);
    if (slice.len() as u32) < count {
        WBEM_S_FALSE
    } else {
        WBEM_S_NO_ERROR
    }
}

unsafe extern "win64" fn enum_next_async(
    this: *mut ComObj<EnumInner>,
    count: u32,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let slice: Vec<WmiRow> = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.rows.len().saturating_sub(*pos);
        let take = (count as usize).min(avail);
        let out = inner.rows[*pos..*pos + take].to_vec();
        *pos += take;
        out
    };
    let mut objs: Vec<*mut c_void> = slice
        .into_iter()
        .map(|row| create_class_obj_from_row(row, inner.selected_cols.clone(), inner.genus))
        .collect();
    if !objs.is_empty() {
        // IWbemObjectSink::Indicate (slot 3)
        let _ = com_call_slot(sink, 3, objs.len() as u64, objs.as_mut_ptr() as u64, 0);
        for o in objs {
            com_call_release(o);
        }
    }
    // IWbemObjectSink::SetStatus (slot 4): WBEM_STATUS_COMPLETE=0, S_OK
    let _ = crate::com::com_call_slot_raw(sink, 4, &[0, 0, 0, 0]);
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn enum_clone(
    this: *mut ComObj<EnumInner>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_enum.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cloned = ComObj::new(
        enum_vtbl(),
        EnumInner {
            rows: Arc::clone(&inner.rows),
            selected_cols: inner.selected_cols.clone(),
            genus: inner.genus,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void;
    std::ptr::write_unaligned(pp_enum, cloned);
    S_OK
}

unsafe extern "win64" fn enum_skip(
    this: *mut ComObj<EnumInner>,
    _timeout: i32,
    n_count: u32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.rows.len().saturating_sub(*pos);
    if (n_count as usize) > avail {
        *pos = inner.rows.len();
        WBEM_S_FALSE
    } else {
        *pos += n_count as usize;
        WBEM_S_NO_ERROR
    }
}

fn enum_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<EnumInner> as *const () as usize,
            com_release::<EnumInner> as *const () as usize,
            enum_reset as *const () as usize,
            enum_next as *const () as usize,
            enum_next_async as *const () as usize,
            enum_clone as *const () as usize,
            enum_skip as *const () as usize,
        ]
    })
}

fn create_enum_object(
    rows: Vec<WmiRow>,
    selected_cols: Option<Vec<String>>,
    genus: i32,
) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_vtbl(),
        EnumInner {
            rows: Arc::new(rows),
            selected_cols,
            genus,
            pos: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IWbemContext
// ---------------------------------------------------------------------------

struct ContextInner {
    state: Mutex<(Vec<(String, WmiVal)>, Option<usize>)>,
}

impl Drop for ContextInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn ctx_qi(
    this: *mut ComObj<ContextInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWbemContext])
}

unsafe extern "win64" fn ctx_clone(
    this: *mut ComObj<ContextInner>,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_new.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let items = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .0
        .clone();
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        context_vtbl(),
        ContextInner {
            state: Mutex::new((items, None)),
        },
    ) as *mut c_void;
    std::ptr::write_unaligned(pp_new, obj);
    S_OK
}

unsafe extern "win64" fn ctx_get_names(
    this: *mut ComObj<ContextInner>,
    flags: i32,
    pnames: *mut *mut u8,
) -> HRESULT {
    if this.is_null() || pnames.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let names: Vec<String> = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.0.iter().map(|(k, _)| k.clone()).collect()
    };
    let sa = make_bstr_safearray(&names);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pnames, sa);
    S_OK
}

unsafe extern "win64" fn ctx_begin_enum(this: *mut ComObj<ContextInner>, flags: i32) -> HRESULT {
    if this.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.1 = Some(0);
    S_OK
}

unsafe extern "win64" fn ctx_next(
    this: *mut ComObj<ContextInner>,
    flags: i32,
    pname: *mut *mut u16,
    pval: *mut u8,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let item = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let idx = g.1.unwrap_or(0);
        if idx >= g.0.len() {
            None
        } else {
            g.1 = Some(idx + 1);
            Some(g.0[idx].clone())
        }
    };
    let Some((k, v)) = item else {
        return WBEM_S_NO_MORE_DATA;
    };
    if !pname.is_null() {
        std::ptr::write_unaligned(pname, alloc_bstr_str(&k));
    }
    write_variant_wmi(pval, &v)
}

unsafe extern "win64" fn ctx_end_enum(this: *mut ComObj<ContextInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.1 = None;
    S_OK
}

unsafe extern "win64" fn ctx_set_value(
    this: *mut ComObj<ContextInner>,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 || pval.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let Ok((val, _)) = read_variant_wmi(pval, 0) else {
        return WBEM_E_TYPE_MISMATCH;
    };
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some((_, existing)) = g.0.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&key)) {
        *existing = val;
    } else {
        g.0.push((key, val));
    }
    S_OK
}

unsafe extern "win64" fn ctx_get_value(
    this: *mut ComObj<ContextInner>,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 || pval.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let found = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.0.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key))
            .map(|(_, v)| v.clone())
    };
    let Some(v) = found else {
        write_variant_null(pval);
        return WBEM_E_NOT_FOUND;
    };
    write_variant_wmi(pval, &v)
}

unsafe extern "win64" fn ctx_delete_value(
    this: *mut ComObj<ContextInner>,
    name: LPCWSTR,
    flags: i32,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let before = g.0.len();
    g.0.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    if g.0.len() == before {
        WBEM_E_NOT_FOUND
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ctx_delete_all(this: *mut ComObj<ContextInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.0.clear();
    g.1 = None;
    S_OK
}

fn context_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ctx_qi as *const () as usize,
            com_add_ref::<ContextInner> as *const () as usize,
            com_release::<ContextInner> as *const () as usize,
            ctx_clone as *const () as usize,
            ctx_get_names as *const () as usize,
            ctx_begin_enum as *const () as usize,
            ctx_next as *const () as usize,
            ctx_end_enum as *const () as usize,
            ctx_set_value as *const () as usize,
            ctx_get_value as *const () as usize,
            ctx_delete_value as *const () as usize,
            ctx_delete_all as *const () as usize,
        ]
    })
}

fn create_wbem_context() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        context_vtbl(),
        ContextInner {
            state: Mutex::new((Vec::new(), None)),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IWbemServices
// ---------------------------------------------------------------------------

struct ServicesInner {
    ns: WmiNamespace,
    custom_instances: Mutex<HashMap<String, Vec<WmiRow>>>,
}

impl Drop for ServicesInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn exec_wql_on_services(
    inner: &ServicesInner,
    query_str: &str,
) -> Result<(Vec<WmiRow>, Option<Vec<String>>), HRESULT> {
    let parsed = parse_wql(query_str).map_err(|_| WBEM_E_INVALID_QUERY)?;
    match parsed {
        WqlQuery::Select {
            columns,
            class_name,
            where_clause,
        } => {
            let mut rows = query_table_rows(inner.ns, &class_name).unwrap_or_default();
            let custom = inner
                .custom_instances
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(extra) = custom.get(&class_name.to_ascii_lowercase()) {
                rows.extend(extra.iter().cloned());
            } else if query_table_rows(inner.ns, &class_name).is_none() {
                return Err(WBEM_E_INVALID_CLASS);
            }
            drop(custom);

            if let Some(ref expr) = where_clause {
                rows.retain(|r| eval_expr(expr, &r.props));
            }
            Ok((rows, columns))
        }
        WqlQuery::AssociatorsOf {
            object_path,
            keywords,
        } => {
            let target_cls = keywords
                .get("resultclass")
                .and_then(|v| v.as_deref())
                .map(|s| s.to_string());
            let mut out = Vec::new();
            let upper = object_path.to_ascii_uppercase();
            if let Some(rc) = target_cls {
                if let Some(rows) = query_table_rows(inner.ns, &rc) {
                    out.extend(rows);
                }
            } else if upper.contains("WIN32_DISKDRIVE") {
                if let Some(rows) = query_table_rows(inner.ns, "Win32_DiskPartition") {
                    out.extend(rows);
                }
            } else if upper.contains("WIN32_DISKPARTITION") {
                if let Some(rows) = query_table_rows(inner.ns, "Win32_LogicalDisk") {
                    out.extend(rows);
                }
            }
            Ok((out, None))
        }
    }
}

fn parse_object_path_class_and_keys(path: &str) -> Option<(String, Vec<(String, String)>)> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip optional `\\server` or `//server` prefix first so dots in server names
    // (e.g. `\\.\ROOT\CIMV2:...` or `\\host.local\ROOT\CIMV2:...`) are not confused with
    // the class/key `.` separator.
    let (had_server, after_server) = if let Some(after) =
        trimmed.strip_prefix("\\\\").or_else(|| trimmed.strip_prefix("//"))
    {
        let end = after.find(['\\', '/']).unwrap_or(after.len());
        (true, &after[end..])
    } else {
        (false, trimmed)
    };
    // Recognize `:` as a namespace separator ONLY when it appears before any `.`, `=`, `"`, `'`.
    let head_end = after_server
        .find(['.', '=', '"', '\''])
        .unwrap_or(after_server.len());
    let head = &after_server[..head_end];
    let rel = if let Some(idx) = head.find(':') {
        &after_server[idx + 1..]
    } else if had_server || head.contains(['\\', '/']) {
        // Namespace-only path without a `:Class` suffix
        return None;
    } else {
        after_server
    };
    let rel = rel.trim();
    if rel.is_empty() {
        return None;
    }
    if let Some(dot) = rel.find('.') {
        let cls = rel[..dot].trim().to_string();
        let rest = &rel[dot + 1..];
        let mut parts = Vec::new();
        let mut start = 0usize;
        let mut in_quote: Option<char> = None;
        let mut prev_bs = false;
        for (i, ch) in rest.char_indices() {
            if let Some(q) = in_quote {
                if ch == q && !prev_bs {
                    in_quote = None;
                }
                prev_bs = ch == '\\' && !prev_bs;
            } else if ch == '"' || ch == '\'' {
                in_quote = Some(ch);
                prev_bs = false;
            } else if ch == ',' {
                parts.push(&rest[start..i]);
                start = i + 1;
            }
        }
        parts.push(&rest[start..]);
        let mut keys = Vec::new();
        for part in parts {
            if let Some((k, v)) = part.split_once('=') {
                let k = k.trim().to_string();
                let v = v
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .replace("\\\\", "\\");
                keys.push((k, v));
            }
        }
        Some((cls, keys))
    } else if let Some(eq) = rel.find('=') {
        let cls = rel[..eq].trim().to_string();
        let val = rel[eq + 1..]
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .replace("\\\\", "\\");
        Some((cls, vec![(String::new(), val)]))
    } else {
        Some((rel.to_string(), Vec::new()))
    }
}

unsafe extern "win64" fn svc_qi(
    this: *mut ComObj<ServicesInner>,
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
    if iid == IID_IClientSecurity {
        std::ptr::write_unaligned(ppv, create_client_security());
        return S_OK;
    }
    qi_helper(this, riid, ppv, &[IID_IWbemServices])
}

unsafe extern "win64" fn svc_open_namespace(
    this: *mut ComObj<ServicesInner>,
    ns_bstr: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_working: *mut *mut c_void,
    pp_result: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_working);
    write_null_out(pp_result);
    if this.is_null() || ns_bstr.is_null() || pp_working.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let ns_s = from_wide(ns_bstr);
    let Some(ns) = WmiNamespace::from_name(&ns_s) else {
        return WBEM_E_INVALID_NAMESPACE;
    };
    std::ptr::write_unaligned(pp_working, create_services(ns));
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn svc_cancel_async_call(
    _this: *mut ComObj<ServicesInner>,
    sink: *mut c_void,
) -> HRESULT {
    if sink.is_null() {
        WBEM_E_INVALID_PARAMETER
    } else {
        WBEM_S_NO_ERROR
    }
}

unsafe extern "win64" fn svc_query_object_sink(
    _this: *mut ComObj<ServicesInner>,
    _flags: i32,
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_handler);
    WBEM_E_NOT_SUPPORTED
}

#[derive(Debug, PartialEq, Eq)]
enum WmiObjectTarget {
    Class,
    Singleton,
    Keys(Vec<(String, String)>),
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedWmiObjectPath {
    server: Option<String>,
    namespace: Option<Vec<String>>,
    class_name: String,
    target: WmiObjectTarget,
}

fn is_wmi_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_local_wmi_server(server: &str) -> bool {
    !server.is_empty()
        && !server.chars().any(|c| c.is_whitespace() || c.is_control())
        && (server == "."
            || server.eq_ignore_ascii_case("localhost")
            || server.eq_ignore_ascii_case(&query_hostname()))
}

fn parse_wmi_key_value(s: &str) -> Option<(String, &str)> {
    let first = s.chars().next()?;
    if first == '"' || first == '\'' {
        let quote = first;
        let mut out = String::new();
        let mut escaped = false;
        let body = &s[quote.len_utf8()..];
        for (idx, ch) in body.char_indices() {
            if escaped {
                match ch {
                    '\\' | '"' | '\'' => out.push(ch),
                    _ => {
                        out.push('\\');
                        out.push(ch);
                    }
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                let after = &body[idx + ch.len_utf8()..];
                return Some((out, after));
            } else {
                out.push(ch);
            }
        }
        return None;
    }

    let end = s
        .find(|c: char| c == ',' || c == ' ' || c == '\t')
        .unwrap_or(s.len());
    let token = &s[..end];
    if token.is_empty() {
        return None;
    }
    if token.eq_ignore_ascii_case("TRUE") || token.eq_ignore_ascii_case("FALSE") {
        return Some((token.to_string(), &s[end..]));
    }
    let digits = token
        .strip_prefix('+')
        .or_else(|| token.strip_prefix('-'))
        .unwrap_or(token);
    let is_num = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit())
    } else {
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
    };
    if is_num {
        Some((token.to_string(), &s[end..]))
    } else {
        None
    }
}

fn parse_wmi_key_list(mut s: &str) -> Option<Vec<(String, String)>> {
    if s.is_empty() {
        return None;
    }
    let mut keys: Vec<(String, String)> = Vec::new();
    loop {
        let key_end = s
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(s.len());
        let key = &s[..key_end];
        if !is_wmi_ident(key) {
            return None;
        }
        if keys
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(key))
        {
            return None;
        }
        let after_key = s[key_end..].trim_start_matches([' ', '\t']);
        let after_eq = after_key.strip_prefix('=')?.trim_start_matches([' ', '\t']);
        let (val, next) = parse_wmi_key_value(after_eq)?;
        keys.push((key.to_string(), val));
        if next.is_empty() {
            break;
        }
        let after_ws = next.trim_start_matches([' ', '\t']);
        let after_comma = after_ws.strip_prefix(',')?;
        s = after_comma.trim_start_matches([' ', '\t']);
        if s.is_empty() {
            return None;
        }
    }
    Some(keys)
}

fn parse_wmi_object_path(path: &str) -> Option<ParsedWmiObjectPath> {
    if path.is_empty() {
        return None;
    }
    let (server, after_server) = if let Some(rest) = path
        .strip_prefix("\\\\")
        .or_else(|| path.strip_prefix("//"))
    {
        let sep = rest.find(['\\', '/'])?;
        let srv = &rest[..sep];
        if srv.is_empty()
            || srv.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(c, ':' | '"' | '\'' | '=' | ',')
            })
        {
            return None;
        }
        (Some(srv.to_string()), &rest[sep + 1..])
    } else {
        (None, path)
    };

    let head_end = after_server
        .find(['.', '=', '"', '\''])
        .unwrap_or(after_server.len());
    let head = &after_server[..head_end];
    let (namespace, rel) = if let Some(colon) = head.find(':') {
        let ns_raw = &after_server[..colon];
        let ns_body = if server.is_none() {
            ns_raw
                .strip_prefix('\\')
                .or_else(|| ns_raw.strip_prefix('/'))
                .unwrap_or(ns_raw)
        } else {
            ns_raw
        };
        if ns_body.is_empty() {
            return None;
        }
        let segments: Vec<String> = ns_body.split(['\\', '/']).map(str::to_string).collect();
        if segments.is_empty() || !segments.iter().all(|seg| is_wmi_ident(seg)) {
            return None;
        }
        (Some(segments), &after_server[colon + 1..])
    } else if server.is_some() || head.contains(['\\', '/']) {
        return None;
    } else {
        (None, after_server)
    };

    let cls_end = rel.find(['.', '=']).unwrap_or(rel.len());
    let class_name = &rel[..cls_end];
    if !is_wmi_ident(class_name) {
        return None;
    }
    let rest = &rel[cls_end..];
    let target = if rest.is_empty() {
        WmiObjectTarget::Class
    } else if let Some(after_dot) = rest.strip_prefix('.') {
        WmiObjectTarget::Keys(parse_wmi_key_list(after_dot)?)
    } else if let Some(after_eq) = rest.strip_prefix('=') {
        if after_eq == "@" {
            WmiObjectTarget::Singleton
        } else {
            let (val, rem) = parse_wmi_key_value(after_eq)?;
            if !rem.is_empty() {
                return None;
            }
            WmiObjectTarget::Keys(vec![(String::new(), val)])
        }
    } else {
        return None;
    };

    Some(ParsedWmiObjectPath {
        server,
        namespace,
        class_name: class_name.to_string(),
        target,
    })
}

fn match_table_row_by_keys(rows: Vec<WmiRow>, keys: &[(String, String)]) -> Option<WmiRow> {
    for row in rows {
        let matched = keys.iter().all(|(k, v)| {
            if k.is_empty() {
                row.props.iter().any(|p| {
                    p.is_key
                        && p.value
                            .as_cmp_string()
                            .is_some_and(|s| s.eq_ignore_ascii_case(v))
                })
            } else {
                row.props.iter().any(|p| {
                    p.name.eq_ignore_ascii_case(k)
                        && p.value
                            .as_cmp_string()
                            .is_some_and(|s| s.eq_ignore_ascii_case(v))
                })
            }
        });
        if matched {
            return Some(row);
        }
    }
    None
}

// IWbemServices::GetObject takes a BSTR, not a NUL-delimited LPCWSTR.
// Keep the length prefix and the complete string in the same generation.
unsafe fn wmi_object_path(path: *const u16) -> Option<String> {
    if path.is_null() {
        return Some(String::new());
    }
    let base = (path as usize).checked_sub(4)?;
    let input = crate::kernel32::guest::RecordInput::new(base, 4)?;
    let mut prefix = [0; 4];
    if !input.copy(base as *const u8, &mut prefix) {
        return None;
    }
    let len = u32::from_le_bytes(prefix) as usize;
    if len > 2 * 8192 || len % 2 != 0 {
        return None;
    }
    let mut bytes = vec![0; len + 6];
    if !input.copy(base as *const u8, &mut bytes)
        || bytes[..4] != prefix
        || bytes[len + 4..] != [0, 0]
    {
        return None;
    }
    let units: Vec<_> = bytes[4..len + 4]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    if units.contains(&0) {
        return None;
    }
    String::from_utf16(&units).ok()
}

unsafe fn svc_get_object_wmi(
    path_bstr: *const u16,
    flags: i32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if (flags & !(WBEM_FLAG_USE_AMENDED_QUALIFIERS | WBEM_FLAG_DIRECT_READ)) != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let Some(path_str) = wmi_object_path(path_bstr) else {
        return WBEM_E_INVALID_OBJECT_PATH;
    };
    if path_str.is_empty() {
        let obj = create_class_obj_from_state(ClassObjState {
            class_name: String::new(),
            namespace: WmiNamespace::Wmi,
            genus: WBEM_GENUS_CLASS,
            selected_cols: None,
            props: Vec::new(),
            schema: None,
            use_amended_qualifiers: (flags & WBEM_FLAG_USE_AMENDED_QUALIFIERS) != 0,
            enum_flags: 0,
            enum_pos: None,
            method_enum_pos: None,
            locked: false,
        });
        std::ptr::write_unaligned(pp_object, obj);
        return WBEM_S_NO_ERROR;
    }
    let Some(parsed) = parse_wmi_object_path(&path_str) else {
        return WBEM_E_INVALID_OBJECT_PATH;
    };
    if let Some(ref srv) = parsed.server {
        if !is_local_wmi_server(srv) {
            return WBEM_E_INVALID_OBJECT_PATH;
        }
    }
    if let Some(ref ns_parts) = parsed.namespace {
        let is_root_wmi = ns_parts.len() == 2
            && ns_parts[0].eq_ignore_ascii_case("ROOT")
            && ns_parts[1].eq_ignore_ascii_case("WMI");
        if !is_root_wmi {
            return WBEM_E_INVALID_OBJECT_PATH;
        }
    }
    if let Some(schema) = schema575::find_wmi_class(&parsed.class_name) {
        return match parsed.target {
            WmiObjectTarget::Class => {
                let obj = create_class_obj_from_state(ClassObjState {
                    class_name: schema.name.to_string(),
                    namespace: WmiNamespace::Wmi,
                    genus: WBEM_GENUS_CLASS,
                    selected_cols: None,
                    props: schema.to_wmi_properties(),
                    schema: Some(schema),
                    use_amended_qualifiers: (flags & WBEM_FLAG_USE_AMENDED_QUALIFIERS) != 0,
                    enum_flags: 0,
                    enum_pos: None,
                    method_enum_pos: None,
                    locked: false,
                });
                std::ptr::write_unaligned(pp_object, obj);
                WBEM_S_NO_ERROR
            }
            WmiObjectTarget::Singleton | WmiObjectTarget::Keys(_) => WBEM_E_NOT_FOUND,
        };
    }
    let Some(rows) = query_table_rows(WmiNamespace::Wmi, &parsed.class_name) else {
        return WBEM_E_NOT_FOUND;
    };
    match parsed.target {
        WmiObjectTarget::Class => {
            if let Some(first) = rows.into_iter().next() {
                std::ptr::write_unaligned(
                    pp_object,
                    create_class_obj_from_row(first, None, WBEM_GENUS_CLASS),
                );
                return WBEM_S_NO_ERROR;
            }
            let empty = create_class_obj_from_state(ClassObjState {
                class_name: parsed.class_name,
                namespace: WmiNamespace::Wmi,
                genus: WBEM_GENUS_CLASS,
                selected_cols: None,
                props: Vec::new(),
                schema: None,
                use_amended_qualifiers: false,
                enum_flags: 0,
                enum_pos: None,
                method_enum_pos: None,
                locked: false,
            });
            std::ptr::write_unaligned(pp_object, empty);
            WBEM_S_NO_ERROR
        }
        WmiObjectTarget::Singleton => {
            if let Some(row) = rows
                .into_iter()
                .find(|r| r.props.iter().all(|p| !p.is_key))
            {
                std::ptr::write_unaligned(
                    pp_object,
                    create_class_obj_from_row(row, None, WBEM_GENUS_INSTANCE),
                );
                WBEM_S_NO_ERROR
            } else {
                WBEM_E_NOT_FOUND
            }
        }
        WmiObjectTarget::Keys(ref keys) => {
            if let Some(row) = match_table_row_by_keys(rows, keys) {
                std::ptr::write_unaligned(
                    pp_object,
                    create_class_obj_from_row(row, None, WBEM_GENUS_INSTANCE),
                );
                WBEM_S_NO_ERROR
            } else {
                WBEM_E_NOT_FOUND
            }
        }
    }
}

unsafe extern "win64" fn svc_get_object(
    this: *mut ComObj<ServicesInner>,
    path_bstr: *const u16,
    flags: i32,
    _ctx: *mut c_void,
    pp_object: *mut *mut c_void,
    pp_call_result: *mut *mut c_void,
) -> HRESULT {
    if !this.is_null() && ComObj::inner(this).ns == WmiNamespace::Wmi {
        use crate::kernel32::guest::OutputBatch;
        let mut object = std::ptr::null_mut();
        let mut lookup = || svc_get_object_wmi(path_bstr, flags, &mut object);
        let (hr, published) = if pp_call_result.is_null() {
            let Some(out) = OutputBatch::capture([(pp_object as usize, 8)]) else {
                return WBEM_E_INVALID_PARAMETER;
            };
            let hr = lookup();
            (hr, out.publish([&(object as usize).to_le_bytes()]))
        } else {
            let Some(out) = OutputBatch::capture([(pp_object as usize, 8), (pp_call_result as usize, 8)]) else {
                return WBEM_E_INVALID_PARAMETER;
            };
            let hr = lookup();
            (hr, out.publish([&(object as usize).to_le_bytes(), &[0; 8]]))
        };
        if !published {
            if !object.is_null() {
                com_call_release(object);
            }
            return WBEM_E_INVALID_PARAMETER;
        }
        return hr;
    }
    write_null_out(pp_object);
    write_null_out(pp_call_result);
    if this.is_null() || pp_object.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    if path_bstr.is_null() || from_wide(path_bstr).trim().is_empty() {
        let obj = create_class_obj_from_state(ClassObjState {
            class_name: String::new(),
            namespace: inner.ns,
            genus: WBEM_GENUS_CLASS,
            selected_cols: None,
            props: Vec::new(),
            schema: None,
            use_amended_qualifiers: false,
            enum_flags: 0,
            enum_pos: None,
            method_enum_pos: None,
            locked: false,
        });
        std::ptr::write_unaligned(pp_object, obj);
        return WBEM_S_NO_ERROR;
    }
    let path_str = from_wide(path_bstr);
    let Some((class_name, keys)) = parse_object_path_class_and_keys(&path_str) else {
        return WBEM_E_INVALID_OBJECT_PATH;
    };
    let Some(rows) = query_table_rows(inner.ns, &class_name) else {
        return WBEM_E_NOT_FOUND;
    };
    if keys.is_empty() {
        // Class definition request (e.g. `GetObject("Win32_Process")`)
        if let Some(first) = rows.into_iter().next() {
            std::ptr::write_unaligned(
                pp_object,
                create_class_obj_from_row(first, None, WBEM_GENUS_CLASS),
            );
            return WBEM_S_NO_ERROR;
        }
        let empty = create_class_obj_from_state(ClassObjState {
            class_name,
            namespace: inner.ns,
            genus: WBEM_GENUS_CLASS,
            selected_cols: None,
            props: Vec::new(),
            schema: None,
            use_amended_qualifiers: false,
            enum_flags: 0,
            enum_pos: None,
            method_enum_pos: None,
            locked: false,
        });
        std::ptr::write_unaligned(pp_object, empty);
        return WBEM_S_NO_ERROR;
    }

    if let Some(row) = match_table_row_by_keys(rows, &keys) {
        std::ptr::write_unaligned(
            pp_object,
            create_class_obj_from_row(row, None, WBEM_GENUS_INSTANCE),
        );
        return WBEM_S_NO_ERROR;
    }
    WBEM_E_NOT_FOUND
}

unsafe extern "win64" fn svc_get_object_async(
    this: *mut ComObj<ServicesInner>,
    path_bstr: *const u16,
    flags: i32,
    ctx: *mut c_void,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut obj: *mut c_void = std::ptr::null_mut();
    let hr = svc_get_object(this, path_bstr, flags, ctx, &mut obj, std::ptr::null_mut());
    if hr == S_OK && !obj.is_null() {
        let _ = com_call_slot(sink, 3, 1, &mut obj as *mut *mut c_void as u64, 0);
        com_call_release(obj);
    }
    let _ = crate::com::com_call_slot_raw(sink, 4, &[0, hr as u32 as u64, 0, 0]);
    S_OK
}

unsafe extern "win64" fn svc_put_class(
    _this: *mut ComObj<ServicesInner>,
    _obj: *mut c_void,
    _flags: i32,
    _ctx: *mut c_void,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_res);
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_put_class_async(
    _this: *mut ComObj<ServicesInner>,
    _obj: *mut c_void,
    _flags: i32,
    _ctx: *mut c_void,
    _sink: *mut c_void,
) -> HRESULT {
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_delete_class(
    _this: *mut ComObj<ServicesInner>,
    _cls: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_res);
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_delete_class_async(
    _this: *mut ComObj<ServicesInner>,
    _cls: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    _sink: *mut c_void,
) -> HRESULT {
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_create_class_enum(
    this: *mut ComObj<ServicesInner>,
    superclass: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if this.is_null() || pp_enum.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let sup = if superclass.is_null() {
        String::new()
    } else {
        from_wide(superclass)
    };
    let mut rows = Vec::new();
    if sup.trim().is_empty() {
        for &name in known_class_names(inner.ns) {
            if let Some(mut tbl) = query_table_rows(inner.ns, name) {
                if let Some(first) = tbl.drain(..).next() {
                    rows.push(first);
                }
            }
        }
    }
    std::ptr::write_unaligned(pp_enum, create_enum_object(rows, None, WBEM_GENUS_CLASS));
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn svc_create_class_enum_async(
    this: *mut ComObj<ServicesInner>,
    superclass: *const u16,
    flags: i32,
    ctx: *mut c_void,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut enm: *mut c_void = std::ptr::null_mut();
    let hr = svc_create_class_enum(this, superclass, flags, ctx, &mut enm);
    if hr == S_OK && !enm.is_null() {
        let _ = enum_next_async(enm as *mut ComObj<EnumInner>, u32::MAX, sink);
        com_call_release(enm);
        return S_OK;
    }
    let _ = crate::com::com_call_slot_raw(sink, 4, &[0, hr as u32 as u64, 0, 0]);
    hr
}

unsafe extern "win64" fn svc_put_instance(
    this: *mut ComObj<ServicesInner>,
    inst: *mut c_void,
    _flags: i32,
    _ctx: *mut c_void,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_res);
    if this.is_null() || inst.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let Some(co) = ComObj::<ClassObjInner>::from_iface(inst, class_obj_vtbl()) else {
        return WBEM_E_INVALID_PARAMETER;
    };
    let row = {
        let st = co.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        WmiRow {
            class_name: st.class_name.clone(),
            namespace: st.namespace,
            props: st.props.clone(),
        }
    };
    let key = row.class_name.to_ascii_lowercase();
    let inner = ComObj::inner(this);
    let mut map = inner
        .custom_instances
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.entry(key).or_default().push(row);
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn svc_put_instance_async(
    this: *mut ComObj<ServicesInner>,
    inst: *mut c_void,
    flags: i32,
    ctx: *mut c_void,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let hr = svc_put_instance(this, inst, flags, ctx, std::ptr::null_mut());
    let _ = crate::com::com_call_slot_raw(sink, 4, &[0, hr as u32 as u64, 0, 0]);
    hr
}

unsafe extern "win64" fn svc_delete_instance(
    _this: *mut ComObj<ServicesInner>,
    _path: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_res);
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_delete_instance_async(
    _this: *mut ComObj<ServicesInner>,
    _path: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    _sink: *mut c_void,
) -> HRESULT {
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_create_instance_enum(
    this: *mut ComObj<ServicesInner>,
    filter: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if this.is_null() || filter.is_null() || pp_enum.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let cls = from_wide(filter);
    let inner = ComObj::inner(this);
    let mut rows = query_table_rows(inner.ns, &cls).unwrap_or_default();
    let has_builtin = query_table_rows(inner.ns, &cls).is_some();
    let custom = inner
        .custom_instances
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(extra) = custom.get(&cls.to_ascii_lowercase()) {
        rows.extend(extra.iter().cloned());
    } else if !has_builtin {
        return WBEM_E_INVALID_CLASS;
    }
    drop(custom);
    std::ptr::write_unaligned(pp_enum, create_enum_object(rows, None, WBEM_GENUS_INSTANCE));
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn svc_create_instance_enum_async(
    this: *mut ComObj<ServicesInner>,
    filter: *const u16,
    flags: i32,
    ctx: *mut c_void,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut enm: *mut c_void = std::ptr::null_mut();
    let hr = svc_create_instance_enum(this, filter, flags, ctx, &mut enm);
    if hr == S_OK && !enm.is_null() {
        let _ = enum_next_async(enm as *mut ComObj<EnumInner>, u32::MAX, sink);
        com_call_release(enm);
        return S_OK;
    }
    let _ = crate::com::com_call_slot_raw(sink, 4, &[0, hr as u32 as u64, 0, 0]);
    hr
}

unsafe extern "win64" fn svc_exec_query(
    this: *mut ComObj<ServicesInner>,
    lang: *const u16,
    query: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if this.is_null() || lang.is_null() || query.is_null() || pp_enum.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let lang_s = from_wide(lang);
    if !lang_s.eq_ignore_ascii_case("WQL") {
        return WBEM_E_INVALID_QUERY_TYPE;
    }
    let query_s = from_wide(query);
    let inner = ComObj::inner(this);
    match exec_wql_on_services(inner, &query_s) {
        Ok((rows, cols)) => {
            std::ptr::write_unaligned(
                pp_enum,
                create_enum_object(rows, cols, WBEM_GENUS_INSTANCE),
            );
            WBEM_S_NO_ERROR
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn svc_exec_query_async(
    this: *mut ComObj<ServicesInner>,
    lang: *const u16,
    query: *const u16,
    flags: i32,
    ctx: *mut c_void,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut enm: *mut c_void = std::ptr::null_mut();
    let hr = svc_exec_query(this, lang, query, flags, ctx, &mut enm);
    if hr == S_OK && !enm.is_null() {
        let _ = enum_next_async(enm as *mut ComObj<EnumInner>, u32::MAX, sink);
        com_call_release(enm);
        return S_OK;
    }
    let _ = crate::com::com_call_slot_raw(sink, 4, &[0, hr as u32 as u64, 0, 0]);
    hr
}

unsafe extern "win64" fn svc_exec_notification_query(
    this: *mut ComObj<ServicesInner>,
    lang: *const u16,
    query: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if this.is_null() || lang.is_null() || query.is_null() || pp_enum.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    if !from_wide(lang).eq_ignore_ascii_case("WQL") {
        return WBEM_E_INVALID_QUERY_TYPE;
    }
    std::ptr::write_unaligned(pp_enum, create_enum_object(Vec::new(), None, WBEM_GENUS_INSTANCE));
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn svc_exec_notification_query_async(
    _this: *mut ComObj<ServicesInner>,
    lang: *const u16,
    query: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    sink: *mut c_void,
) -> HRESULT {
    if lang.is_null() || query.is_null() || sink.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    if !from_wide(lang).eq_ignore_ascii_case("WQL") {
        return WBEM_E_INVALID_QUERY_TYPE;
    }
    WBEM_S_NO_ERROR
}

unsafe extern "win64" fn svc_exec_method(
    _this: *mut ComObj<ServicesInner>,
    _path: *const u16,
    _method: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    _in_params: *mut c_void,
    pp_out: *mut *mut c_void,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    write_null_out(pp_res);
    WBEM_E_NOT_SUPPORTED
}

unsafe extern "win64" fn svc_exec_method_async(
    _this: *mut ComObj<ServicesInner>,
    _path: *const u16,
    _method: *const u16,
    _flags: i32,
    _ctx: *mut c_void,
    _in_params: *mut c_void,
    _sink: *mut c_void,
) -> HRESULT {
    WBEM_E_NOT_SUPPORTED
}

fn services_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            svc_qi as *const () as usize,                              // 0
            com_add_ref::<ServicesInner> as *const () as usize,        // 1
            com_release::<ServicesInner> as *const () as usize,        // 2
            svc_open_namespace as *const () as usize,                  // 3
            svc_cancel_async_call as *const () as usize,               // 4
            svc_query_object_sink as *const () as usize,               // 5
            svc_get_object as *const () as usize,                      // 6
            svc_get_object_async as *const () as usize,                // 7
            svc_put_class as *const () as usize,                       // 8
            svc_put_class_async as *const () as usize,                 // 9
            svc_delete_class as *const () as usize,                    // 10
            svc_delete_class_async as *const () as usize,              // 11
            svc_create_class_enum as *const () as usize,               // 12
            svc_create_class_enum_async as *const () as usize,         // 13
            svc_put_instance as *const () as usize,                    // 14
            svc_put_instance_async as *const () as usize,              // 15
            svc_delete_instance as *const () as usize,                 // 16
            svc_delete_instance_async as *const () as usize,           // 17
            svc_create_instance_enum as *const () as usize,            // 18
            svc_create_instance_enum_async as *const () as usize,      // 19
            svc_exec_query as *const () as usize,                      // 20
            svc_exec_query_async as *const () as usize,                // 21
            svc_exec_notification_query as *const () as usize,         // 22
            svc_exec_notification_query_async as *const () as usize,   // 23
            svc_exec_method as *const () as usize,                     // 24
            svc_exec_method_async as *const () as usize,               // 25
        ]
    })
}

fn create_services(ns: WmiNamespace) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        services_vtbl(),
        ServicesInner {
            ns,
            custom_instances: Mutex::new(HashMap::new()),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IWbemLocator
// ---------------------------------------------------------------------------

struct LocatorInner;

impl Drop for LocatorInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn is_local_server(server: &str) -> bool {
    let s = server.trim();
    s.is_empty()
        || s == "."
        || s.eq_ignore_ascii_case("localhost")
        || s.eq_ignore_ascii_case(&query_hostname())
}

fn parse_network_resource(res: &str) -> Result<(Option<String>, WmiNamespace), HRESULT> {
    let norm = res.trim().replace('/', "\\");
    if norm.is_empty() {
        return Err(WBEM_E_INVALID_NAMESPACE);
    }
    let (server, ns_part) = if let Some(rest) = norm.strip_prefix("\\\\") {
        if rest.is_empty() || rest.starts_with('\\') {
            return Err(WBEM_E_INVALID_PARAMETER);
        }
        let Some((srv, tail)) = rest.split_once('\\') else {
            return Err(WBEM_E_INVALID_NAMESPACE);
        };
        (Some(srv.to_string()), tail)
    } else if let Some(rest) = norm.strip_prefix('\\') {
        if rest.is_empty() {
            return Err(WBEM_E_INVALID_NAMESPACE);
        }
        if rest.to_ascii_uppercase().starts_with("ROOT") {
            (None, rest)
        } else {
            let Some((srv, tail)) = rest.split_once('\\') else {
                return Err(WBEM_E_INVALID_NAMESPACE);
            };
            (Some(srv.to_string()), tail)
        }
    } else {
        (None, norm.as_str())
    };

    let ns_upper = ns_part.trim_matches('\\').to_ascii_uppercase();
    if ns_upper != "ROOT" && !ns_upper.starts_with("ROOT\\") {
        return Err(WBEM_E_INVALID_NAMESPACE);
    }
    let Some(ns) = WmiNamespace::from_name(ns_part) else {
        return Err(WBEM_E_INVALID_NAMESPACE);
    };
    Ok((server, ns))
}

unsafe extern "win64" fn loc_qi(
    this: *mut ComObj<LocatorInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWbemLocator])
}

unsafe extern "win64" fn loc_connect_server(
    this: *mut ComObj<LocatorInner>,
    network_resource: *const u16,
    _user: *const u16,
    _password: *const u16,
    _locale: *const u16,
    _security_flags: i32,
    _authority: *const u16,
    _ctx: *mut c_void,
    pp_namespace: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_namespace);
    if this.is_null() || network_resource.is_null() || pp_namespace.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let res = from_wide(network_resource);
    let (server, ns) = match parse_network_resource(&res) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if let Some(ref srv) = server {
        if !is_local_server(srv) {
            return WBEM_E_TRANSPORT_FAILURE;
        }
    }
    std::ptr::write_unaligned(pp_namespace, create_services(ns));
    WBEM_S_NO_ERROR
}

fn locator_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            loc_qi as *const () as usize,
            com_add_ref::<LocatorInner> as *const () as usize,
            com_release::<LocatorInner> as *const () as usize,
            loc_connect_server as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_wbem_locator(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(locator_vtbl(), LocatorInner);
    let hr = loc_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    Locator,
    Context,
    ClassObject,
}

struct FactoryInner {
    kind: FactoryKind,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<FactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<FactoryInner>,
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
    if this.is_null() {
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        FactoryKind::Locator => create_wbem_locator(riid, ppv),
        FactoryKind::Context => {
            let obj = create_wbem_context();
            let hr = ctx_qi(obj as *mut ComObj<ContextInner>, riid, ppv);
            com_call_release(obj);
            hr
        }
        FactoryKind::ClassObject => {
            let obj = create_class_obj_from_state(ClassObjState {
                class_name: String::new(),
                namespace: WmiNamespace::CimV2,
                genus: WBEM_GENUS_CLASS,
                selected_cols: None,
                props: Vec::new(),
                schema: None,
                use_amended_qualifiers: false,
                enum_flags: 0,
                enum_pos: None,
                method_enum_pos: None,
                locked: false,
            });
            let hr = co_qi(obj as *mut ComObj<ClassObjInner>, riid, ppv);
            com_call_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<FactoryInner>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<FactoryInner> as *const () as usize,
            com_release::<FactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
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
        return E_POINTER;
    };
    let kind = if clsid == CLSID_WbemLocator || clsid == CLSID_WbemAdministrativeLocator {
        FactoryKind::Locator
    } else if clsid == CLSID_WbemContext {
        FactoryKind::Context
    } else if clsid == CLSID_WbemClassObject {
        FactoryKind::ClassObject
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), FactoryInner { kind });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// Keep unused imports clean if needed
#[allow(dead_code)]
fn _touch_helpers() {
    let _ = (com_call_add_ref, VariantClear, IID_IUnknown);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::{SafeArrayGetUBound, VariantClear};

    unsafe fn bstr(s: &str) -> *mut u16 {
        let w = to_wide_z(s);
        SysAllocString(w.as_ptr())
    }

    unsafe fn read_var_str(v: &[u8; 24]) -> String {
        let vt = std::ptr::read_unaligned(v.as_ptr() as *const u16);
        assert_eq!(vt, VT_BSTR);
        let p = std::ptr::read_unaligned(v.as_ptr().add(8) as *const *const u16);
        assert!(!p.is_null());
        from_wide(p)
    }

    #[test]
    fn wql_parser_and_evaluator_work() {
        let q = parse_wql(
            "SELECT Name, DeviceID FROM Win32_LogicalDisk WHERE DriveType = 3 AND DeviceID LIKE 'C%'",
        )
        .unwrap();
        match q {
            WqlQuery::Select {
                columns,
                class_name,
                where_clause,
            } => {
                assert_eq!(columns.unwrap(), vec!["Name", "DeviceID"]);
                assert_eq!(class_name, "Win32_LogicalDisk");
                let rows = query_table_rows(WmiNamespace::CimV2, &class_name).unwrap();
                assert_eq!(rows.len(), 1);
                assert!(eval_expr(&where_clause.unwrap(), &rows[0].props));
            }
            _ => panic!("expected SELECT"),
        }

        assert!(wql::wql_like("Apple M3 Max", "%m3%"));
        assert!(wql::wql_like("C:", "C_"));
        assert!(!wql::wql_like("D:", "C%"));
        assert!(parse_wql("INVALID QUERY").is_err());
    }

    #[test]
    fn full_wmi_query_flow_all_core_classes() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_WbemLocator, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let mut loc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<FactoryInner>,
                    std::ptr::null_mut(),
                    &IID_IWbemLocator,
                    &mut loc
                ),
                S_OK
            );
            com_call_release(cf);

            let ns_bstr = bstr("ROOT\\CIMV2");
            let mut svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                loc_connect_server(
                    loc as *mut ComObj<LocatorInner>,
                    ns_bstr,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut svc
                ),
                S_OK
            );
            SysFreeString(ns_bstr);
            com_call_release(loc);

            // Verify IClientSecurity QI works (needed by CoSetProxyBlanket)
            let mut cs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                svc_qi(svc as *mut ComObj<ServicesInner>, &IID_IClientSecurity, &mut cs),
                S_OK
            );
            assert!(!cs.is_null());
            com_call_release(cs);

            let lang = bstr("WQL");
            for (cls, prop) in [
                ("Win32_OperatingSystem", "Caption"),
                ("Win32_Processor", "Name"),
                ("Win32_VideoController", "Name"),
                ("Win32_ComputerSystem", "TotalPhysicalMemory"),
                ("Win32_PhysicalMemory", "Capacity"),
                ("Win32_BaseBoard", "Manufacturer"),
                ("Win32_BIOS", "SMBIOSBIOSVersion"),
                ("Win32_LogicalDisk", "DeviceID"),
                ("Win32_DiskDrive", "Model"),
                ("Win32_NetworkAdapter", "Name"),
                ("Win32_NetworkAdapterConfiguration", "Description"),
                ("Win32_SoundDevice", "Name"),
                ("Win32_Process", "Name"),
                ("Win32_DesktopMonitor", "Name"),
            ] {
                let q = bstr(&format!("SELECT * FROM {cls}"));
                let mut enm: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    svc_exec_query(
                        svc as *mut ComObj<ServicesInner>,
                        lang,
                        q,
                        0,
                        std::ptr::null_mut(),
                        &mut enm
                    ),
                    S_OK,
                    "ExecQuery failed for {cls}"
                );
                SysFreeString(q);

                let mut obj: *mut c_void = std::ptr::null_mut();
                let mut ret: u32 = 0;
                assert_eq!(
                    enum_next(enm as *mut ComObj<EnumInner>, -1, 1, &mut obj, &mut ret),
                    S_OK,
                    "Next returned 0 rows for {cls}"
                );
                assert_eq!(ret, 1);

                let mut v = [0u8; 24];
                let mut cim: i32 = 0;
                let wprop = to_wide_z(prop);
                assert_eq!(
                    co_get(
                        obj as *mut ComObj<ClassObjInner>,
                        wprop.as_ptr(),
                        0,
                        v.as_mut_ptr(),
                        &mut cim,
                        std::ptr::null_mut()
                    ),
                    S_OK,
                    "Get({cls}.{prop}) failed"
                );
                let s = read_var_str(&v);
                assert!(!s.is_empty(), "{cls}.{prop} was empty");
                VariantClear(v.as_mut_ptr());

                // Check __CLASS system property
                let mut v2 = [0u8; 24];
                let wcls = to_wide_z("__CLASS");
                assert_eq!(
                    co_get(
                        obj as *mut ComObj<ClassObjInner>,
                        wcls.as_ptr(),
                        0,
                        v2.as_mut_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut()
                    ),
                    S_OK
                );
                assert!(read_var_str(&v2).eq_ignore_ascii_case(cls));
                VariantClear(v2.as_mut_ptr());

                // Check GetNames returns a non-empty SAFEARRAY
                let mut sa: *mut u8 = std::ptr::null_mut();
                assert_eq!(
                    co_get_names(
                        obj as *mut ComObj<ClassObjInner>,
                        std::ptr::null(),
                        WBEM_FLAG_NONSYSTEM_ONLY,
                        std::ptr::null_mut(),
                        &mut sa
                    ),
                    S_OK
                );
                let mut ub: i32 = -1;
                assert_eq!(SafeArrayGetUBound(sa, 1, &mut ub), S_OK);
                assert!(ub >= 0);
                SafeArrayDestroy(sa);

                com_call_release(obj);
                com_call_release(enm);
            }

            // Test SpawnInstance + Put + Get + GetObjectText
            let cls_bstr = bstr("Win32_BaseBoard");
            let mut cls_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                svc_get_object(
                    svc as *mut ComObj<ServicesInner>,
                    cls_bstr,
                    0,
                    std::ptr::null_mut(),
                    &mut cls_obj,
                    std::ptr::null_mut()
                ),
                S_OK
            );
            SysFreeString(cls_bstr);

            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                co_spawn_instance(cls_obj as *mut ComObj<ClassObjInner>, 0, &mut inst),
                S_OK
            );
            let mut put_v = [0u8; 24];
            write_variant_bstr(put_v.as_mut_ptr(), "CustomBoard");
            let wname = to_wide_z("Product");
            assert_eq!(
                co_put(
                    inst as *mut ComObj<ClassObjInner>,
                    wname.as_ptr(),
                    0,
                    put_v.as_mut_ptr(),
                    CIM_STRING as i32
                ),
                S_OK
            );
            VariantClear(put_v.as_mut_ptr());

            let mut mof_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                co_get_object_text(inst as *mut ComObj<ClassObjInner>, 0, &mut mof_bstr),
                S_OK
            );
            let mof = from_wide(mof_bstr);
            assert!(mof.contains("CustomBoard"));
            SysFreeString(mof_bstr);

            com_call_release(inst);
            com_call_release(cls_obj);
            SysFreeString(lang);
            com_call_release(svc);
        }
    }

    #[test]
    fn object_path_colons_compare_to_and_real_property_access() {
        // 1. Object path parsing with colons / backslashes inside key values
        let (c1, k1) = parse_object_path_class_and_keys(
            r#"\\MYHOST\ROOT\CIMV2:Win32_LogicalDisk.DeviceID="C:""#,
        )
        .unwrap();
        assert_eq!(c1, "Win32_LogicalDisk");
        assert_eq!(k1, vec![("DeviceID".to_string(), "C:".to_string())]);

        let (c2, k2) = parse_object_path_class_and_keys(
            r#"\\.\ROOT\CIMV2:Win32_LogicalDisk.DeviceID="C:""#,
        )
        .unwrap();
        assert_eq!(c2, "Win32_LogicalDisk");
        assert_eq!(k2, vec![("DeviceID".to_string(), "C:".to_string())]);

        let (c3, k3) =
            parse_object_path_class_and_keys(r#"Win32_LogicalDisk.DeviceID="C:""#).unwrap();
        assert_eq!(c3, "Win32_LogicalDisk");
        assert_eq!(k3, vec![("DeviceID".to_string(), "C:".to_string())]);

        let (c4, k4) =
            parse_object_path_class_and_keys(r#"Win32_Directory.Name="C:\\Windows""#).unwrap();
        assert_eq!(c4, "Win32_Directory");
        assert_eq!(k4, vec![("Name".to_string(), "C:\\Windows".to_string())]);

        assert!(parse_object_path_class_and_keys(r#"\\MYHOST\ROOT\CIMV2"#).is_none());

        unsafe {
            let mut loc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_wbem_locator(&IID_IWbemLocator, &mut loc), S_OK);
            let ns = bstr("ROOT\\CIMV2");
            let mut svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                loc_connect_server(
                    loc as *mut ComObj<LocatorInner>,
                    ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut svc
                ),
                S_OK
            );
            SysFreeString(ns);
            com_call_release(loc);

            // 2. Round-trip Win32_LogicalDisk __PATH (which contains `DeviceID="C:"`) via GetObject
            let lang = bstr("WQL");
            let q = bstr("SELECT * FROM Win32_LogicalDisk");
            let mut enm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                svc_exec_query(
                    svc as *mut ComObj<ServicesInner>,
                    lang,
                    q,
                    0,
                    std::ptr::null_mut(),
                    &mut enm
                ),
                S_OK
            );
            SysFreeString(q);
            SysFreeString(lang);

            let mut disk1: *mut c_void = std::ptr::null_mut();
            let mut ret = 0u32;
            assert_eq!(
                enum_next(enm as *mut ComObj<EnumInner>, -1, 1, &mut disk1, &mut ret),
                S_OK
            );
            com_call_release(enm);

            let mut path_v = [0u8; 24];
            let wpath = to_wide_z("__PATH");
            assert_eq!(
                co_get(
                    disk1 as *mut ComObj<ClassObjInner>,
                    wpath.as_ptr(),
                    0,
                    path_v.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                S_OK
            );
            let full_path_str = read_var_str(&path_v);
            assert!(full_path_str.contains("Win32_LogicalDisk.DeviceID=\"C:\""));
            VariantClear(path_v.as_mut_ptr());

            let full_path_bstr = bstr(&full_path_str);
            let mut disk2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                svc_get_object(
                    svc as *mut ComObj<ServicesInner>,
                    full_path_bstr,
                    0,
                    std::ptr::null_mut(),
                    &mut disk2,
                    std::ptr::null_mut()
                ),
                S_OK
            );
            SysFreeString(full_path_bstr);

            // 3. Both queries sample statvfs independently. FreeSpace can
            // change between them, even with a private drive directory.
            // Check the path, prove a missing property compares unequal,
            // then compare all stable properties in both pointer orders.
            assert_eq!(
                co_get(
                    disk2.cast(),
                    wpath.as_ptr(),
                    0,
                    path_v.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(read_var_str(&path_v), full_path_str);
            VariantClear(path_v.as_mut_ptr());
            let free_space = to_wide_z("FreeSpace");
            assert_eq!(co_delete(disk1.cast(), free_space.as_ptr()), S_OK);
            assert_eq!(co_compare_to(disk1.cast(), 0, disk2), WBEM_S_FALSE);
            assert_eq!(co_compare_to(disk2.cast(), 0, disk1), WBEM_S_FALSE);
            assert_eq!(co_delete(disk2.cast(), free_space.as_ptr()), S_OK);
            assert_eq!(
                co_compare_to(disk1 as *mut ComObj<ClassObjInner>, 0, disk2),
                WBEM_S_NO_ERROR
            );
            assert_eq!(
                co_compare_to(disk2 as *mut ComObj<ClassObjInner>, 0, disk1),
                WBEM_S_NO_ERROR
            );

            // 4. CIM_REAL32 & CIM_REAL64 via WritePropertyValue / ReadPropertyValue
            let mut r4_var = [0u8; 24];
            VariantInit(r4_var.as_mut_ptr());
            std::ptr::write_unaligned(r4_var.as_mut_ptr() as *mut u16, VT_R4);
            std::ptr::write_unaligned(r4_var.as_mut_ptr().add(8) as *mut f32, 1.5f32);
            let w_r4 = to_wide_z("TestReal32");
            assert_eq!(
                co_put(
                    disk1 as *mut ComObj<ClassObjInner>,
                    w_r4.as_ptr(),
                    0,
                    r4_var.as_mut_ptr(),
                    CIM_REAL32 as i32
                ),
                S_OK
            );

            let mut r8_var = [0u8; 24];
            VariantInit(r8_var.as_mut_ptr());
            std::ptr::write_unaligned(r8_var.as_mut_ptr() as *mut u16, VT_R8);
            std::ptr::write_unaligned(r8_var.as_mut_ptr().add(8) as *mut f64, -2.25f64);
            let w_r8 = to_wide_z("TestReal64");
            assert_eq!(
                co_put(
                    disk1 as *mut ComObj<ClassObjInner>,
                    w_r8.as_ptr(),
                    0,
                    r8_var.as_mut_ptr(),
                    CIM_REAL64 as i32
                ),
                S_OK
            );

            let (mut h4, mut h8) = (0i32, 0i32);
            assert_eq!(
                co_get_property_handle(
                    disk1 as *mut ComObj<ClassObjInner>,
                    w_r4.as_ptr(),
                    std::ptr::null_mut(),
                    &mut h4
                ),
                S_OK
            );
            assert_eq!(
                co_get_property_handle(
                    disk1 as *mut ComObj<ClassObjInner>,
                    w_r8.as_ptr(),
                    std::ptr::null_mut(),
                    &mut h8
                ),
                S_OK
            );

            let f32_bytes = 6.75f32.to_le_bytes();
            assert_eq!(
                co_write_property_value(
                    disk1 as *mut ComObj<ClassObjInner>,
                    h4,
                    4,
                    f32_bytes.as_ptr()
                ),
                S_OK
            );
            let mut out4 = [0u8; 4];
            let mut got4 = 0i32;
            assert_eq!(
                co_read_property_value(
                    disk1 as *mut ComObj<ClassObjInner>,
                    h4,
                    4,
                    &mut got4,
                    out4.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(got4, 4);
            assert_eq!(f32::from_le_bytes(out4), 6.75f32);

            let f64_bytes = (-123.625f64).to_le_bytes();
            assert_eq!(
                co_write_property_value(
                    disk1 as *mut ComObj<ClassObjInner>,
                    h8,
                    8,
                    f64_bytes.as_ptr()
                ),
                S_OK
            );
            let mut out8 = [0u8; 8];
            let mut got8 = 0i32;
            assert_eq!(
                co_read_property_value(
                    disk1 as *mut ComObj<ClassObjInner>,
                    h8,
                    8,
                    &mut got8,
                    out8.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(got8, 8);
            assert_eq!(f64::from_le_bytes(out8), -123.625f64);

            com_call_release(disk2);
            com_call_release(disk1);
            com_call_release(svc);
        }
    }

    unsafe fn read_var_bstr_array(v: &[u8; 24]) -> Vec<String> {
        let vt = std::ptr::read_unaligned(v.as_ptr() as *const u16);
        assert_eq!(vt, VT_BSTR | VT_ARRAY);
        let psa = std::ptr::read_unaligned(v.as_ptr().add(8) as *const *mut u8);
        assert!(!psa.is_null());
        let mut elem_vt: u16 = 0;
        assert_eq!(SafeArrayGetVartype(psa, &mut elem_vt), S_OK);
        assert_eq!(elem_vt, VT_BSTR);
        let mut ubound: i32 = -1;
        assert_eq!(SafeArrayGetUBound(psa, 1, &mut ubound), S_OK);
        let count = (ubound + 1).max(0) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let idx = i as i32;
            let mut elem: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                SafeArrayGetElement(psa, &idx, &mut elem as *mut *mut u16 as *mut c_void),
                S_OK
            );
            assert!(!elem.is_null());
            out.push(from_wide(elem));
            SysFreeString(elem);
        }
        out
    }

    #[test]
    fn root_wmi_wmicore_mof_class_definitions_and_qualifiers() {
        unsafe {
            let mut loc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_wbem_locator(&IID_IWbemLocator, &mut loc), S_OK);

            // Remote ROOT\WMI fails closed.
            let remote_ns = bstr(r"\\REMOTEHOST\ROOT\WMI");
            let mut remote_svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                loc_connect_server(
                    loc as *mut ComObj<LocatorInner>,
                    remote_ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut remote_svc
                ),
                WBEM_E_TRANSPORT_FAILURE
            );
            assert!(remote_svc.is_null());
            SysFreeString(remote_ns);

            // Connect to local ROOT\WMI and ROOT\CIMV2.
            let wmi_ns = bstr(r"ROOT\WMI");
            let mut wmi_svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                loc_connect_server(
                    loc as *mut ComObj<LocatorInner>,
                    wmi_ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut wmi_svc
                ),
                S_OK
            );
            SysFreeString(wmi_ns);

            let cim_ns = bstr(r"ROOT\CIMV2");
            let mut cim_svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                loc_connect_server(
                    loc as *mut ComObj<LocatorInner>,
                    cim_ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut cim_svc
                ),
                S_OK
            );
            SysFreeString(cim_ns);
            com_call_release(loc);

            let cases: &[(&str, &str, Option<&str>, &str, &[(&str, u32)], &str)] = &[
                (
                    "MSStorageDriver_FailurePredictStatus",
                    "MSStorageDriver_FailurePredictStatus",
                    Some("MSStorageDriver"),
                    "{78ebc102-4cf9-11d2-ba4a-00a0c9062910}",
                    &[
                        ("InstanceName", CIM_STRING),
                        ("Active", CIM_BOOLEAN),
                        ("Reason", CIM_UINT32),
                        ("PredictFailure", CIM_BOOLEAN),
                    ],
                    "Reason",
                ),
                (
                    r"\\.\ROOT\WMI:RegisteredGuids",
                    "RegisteredGuids",
                    None,
                    "{e3dff7bd-3915-11d2-9103-00c04fb998a2}",
                    &[
                        ("InstanceName", CIM_STRING),
                        ("Active", CIM_BOOLEAN),
                        ("GuidType", CIM_UINT32),
                        ("LoggerId", CIM_UINT32),
                        ("EnableLevel", CIM_UINT32),
                        ("EnableFlags", CIM_UINT32),
                        ("IsEnabled", CIM_BOOLEAN),
                    ],
                    "GuidType",
                ),
            ];

            for &(req_path, cls_name, expected_super, expected_guid, expected_props, map_prop) in
                cases
            {
                let expected_map = numeric_map(cls_name, map_prop).expect("shared numeric_map");
                for &flags in &[0i32, WBEM_FLAG_USE_AMENDED_QUALIFIERS] {
                    let path_b = bstr(req_path);
                    let mut cls_obj: *mut c_void = std::ptr::null_mut();
                    assert_eq!(
                        svc_get_object(
                            wmi_svc as *mut ComObj<ServicesInner>,
                            path_b,
                            flags,
                            std::ptr::null_mut(),
                            &mut cls_obj,
                            std::ptr::null_mut()
                        ),
                        WBEM_S_NO_ERROR,
                        "GetObject({req_path}, {flags:#x}) failed"
                    );
                    SysFreeString(path_b);
                    assert!(!cls_obj.is_null());

                    // Verify class genus, class name, superclass, and relpath.
                    let mut v = [0u8; 24];
                    let w_genus = to_wide_z("__GENUS");
                    assert_eq!(
                        co_get(
                            cls_obj as *mut ComObj<ClassObjInner>,
                            w_genus.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut()
                        ),
                        S_OK
                    );
                    assert_eq!(std::ptr::read_unaligned(v.as_ptr() as *const u16), VT_I4);
                    assert_eq!(
                        std::ptr::read_unaligned(v.as_ptr().add(8) as *const i32),
                        WBEM_GENUS_CLASS
                    );
                    VariantClear(v.as_mut_ptr());

                    let w_cls = to_wide_z("__CLASS");
                    assert_eq!(
                        co_get(
                            cls_obj as *mut ComObj<ClassObjInner>,
                            w_cls.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut()
                        ),
                        S_OK
                    );
                    assert_eq!(read_var_str(&v), cls_name);
                    VariantClear(v.as_mut_ptr());

                    let w_rel = to_wide_z("__RELPATH");
                    assert_eq!(
                        co_get(
                            cls_obj as *mut ComObj<ClassObjInner>,
                            w_rel.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut()
                        ),
                        S_OK
                    );
                    assert_eq!(read_var_str(&v), cls_name);
                    VariantClear(v.as_mut_ptr());

                    let w_sup = to_wide_z("__SUPERCLASS");
                    assert_eq!(
                        co_get(
                            cls_obj as *mut ComObj<ClassObjInner>,
                            w_sup.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut()
                        ),
                        S_OK
                    );
                    match expected_super {
                        Some(sup) => {
                            assert_eq!(read_var_str(&v), sup);
                            let w_anc = to_wide_z(sup);
                            assert_eq!(
                                co_inherits_from(
                                    cls_obj as *mut ComObj<ClassObjInner>,
                                    w_anc.as_ptr()
                                ),
                                WBEM_S_NO_ERROR
                            );
                        }
                        None => {
                            assert_eq!(
                                std::ptr::read_unaligned(v.as_ptr() as *const u16),
                                VT_NULL
                            );
                        }
                    }
                    VariantClear(v.as_mut_ptr());

                    // Class qualifier set exposes authentic MOF GUID.
                    let mut cls_qs: *mut c_void = std::ptr::null_mut();
                    assert_eq!(
                        co_get_qualifier_set(cls_obj as *mut ComObj<ClassObjInner>, &mut cls_qs),
                        S_OK
                    );
                    let w_guid = to_wide_z("guid");
                    assert_eq!(
                        qs_get(
                            cls_qs as *mut ComObj<QualifierSetInner>,
                            w_guid.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            std::ptr::null_mut()
                        ),
                        S_OK
                    );
                    assert_eq!(read_var_str(&v), expected_guid);
                    VariantClear(v.as_mut_ptr());
                    com_call_release(cls_qs);

                    // Every schema property reports its real CIM type and VT_NULL default.
                    for &(prop_name, expected_cim) in expected_props {
                        let w_prop = to_wide_z(prop_name);
                        let mut got_cim: i32 = 0;
                        assert_eq!(
                            co_get(
                                cls_obj as *mut ComObj<ClassObjInner>,
                                w_prop.as_ptr(),
                                0,
                                v.as_mut_ptr(),
                                &mut got_cim,
                                std::ptr::null_mut()
                            ),
                            S_OK,
                            "Get({cls_name}.{prop_name}) failed"
                        );
                        assert_eq!(got_cim as u32, expected_cim);
                        assert_eq!(
                            std::ptr::read_unaligned(v.as_ptr() as *const u16),
                            VT_NULL
                        );
                        VariantClear(v.as_mut_ptr());
                    }

                    // Property qualifier set returns ValueMap & Values BSTR SAFEARRAYs
                    // backed by the same schema data as numeric_map.
                    let w_map_prop = to_wide_z(map_prop);
                    let mut prop_qs: *mut c_void = std::ptr::null_mut();
                    assert_eq!(
                        co_get_prop_qualifier_set(
                            cls_obj as *mut ComObj<ClassObjInner>,
                            w_map_prop.as_ptr(),
                            &mut prop_qs
                        ),
                        S_OK
                    );
                    assert!(!prop_qs.is_null());

                    let w_vm = to_wide_z("ValueMap");
                    let mut vm_flavor: i32 = -1;
                    assert_eq!(
                        qs_get(
                            prop_qs as *mut ComObj<QualifierSetInner>,
                            w_vm.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            &mut vm_flavor
                        ),
                        S_OK
                    );
                    assert_eq!(vm_flavor, WBEM_FLAVOR_ORIGIN_LOCAL);
                    let vm_strs = read_var_bstr_array(&v);
                    VariantClear(v.as_mut_ptr());

                    let w_vs = to_wide_z("Values");
                    let mut vs_flavor: i32 = -1;
                    assert_eq!(
                        qs_get(
                            prop_qs as *mut ComObj<QualifierSetInner>,
                            w_vs.as_ptr(),
                            0,
                            v.as_mut_ptr(),
                            &mut vs_flavor
                        ),
                        S_OK
                    );
                    let expected_vs_flavor = if flags == WBEM_FLAG_USE_AMENDED_QUALIFIERS {
                        WBEM_FLAVOR_ORIGIN_LOCAL | WBEM_FLAVOR_AMENDED
                    } else {
                        WBEM_FLAVOR_ORIGIN_LOCAL
                    };
                    assert_eq!(vs_flavor, expected_vs_flavor);
                    let vs_strs = read_var_bstr_array(&v);
                    VariantClear(v.as_mut_ptr());

                    assert_eq!(vm_strs.len(), vs_strs.len());
                    let com_pairs: Vec<(u32, String)> = vm_strs
                        .iter()
                        .zip(vs_strs.iter())
                        .map(|(k, val)| (k.parse::<u32>().unwrap(), val.clone()))
                        .collect();
                    let schema_pairs: Vec<(u32, String)> = expected_map
                        .iter()
                        .map(|&(k, val)| (k, val.to_string()))
                        .collect();
                    assert_eq!(com_pairs, schema_pairs);

                    com_call_release(prop_qs);
                    com_call_release(cls_obj);
                }

                // Never invent instances or expose on ROOT\CIMV2.
                let inst_path = bstr(&format!(r#"{cls_name}.InstanceName="fake""#));
                let mut out_obj: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    svc_get_object(
                        wmi_svc as *mut ComObj<ServicesInner>,
                        inst_path,
                        0,
                        std::ptr::null_mut(),
                        &mut out_obj,
                        std::ptr::null_mut()
                    ),
                    WBEM_E_NOT_FOUND
                );
                assert!(out_obj.is_null());
                SysFreeString(inst_path);

                let cls_b = bstr(cls_name);
                let mut enm: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    svc_create_instance_enum(
                        wmi_svc as *mut ComObj<ServicesInner>,
                        cls_b,
                        0,
                        std::ptr::null_mut(),
                        &mut enm
                    ),
                    WBEM_E_INVALID_CLASS
                );
                assert!(enm.is_null());

                let lang = bstr("WQL");
                let wql = bstr(&format!("SELECT * FROM {cls_name}"));
                assert_eq!(
                    svc_exec_query(
                        wmi_svc as *mut ComObj<ServicesInner>,
                        lang,
                        wql,
                        0,
                        std::ptr::null_mut(),
                        &mut enm
                    ),
                    WBEM_E_INVALID_CLASS
                );
                assert!(enm.is_null());
                SysFreeString(wql);
                SysFreeString(lang);

                assert_eq!(
                    svc_get_object(
                        cim_svc as *mut ComObj<ServicesInner>,
                        cls_b,
                        0,
                        std::ptr::null_mut(),
                        &mut out_obj,
                        std::ptr::null_mut()
                    ),
                    WBEM_E_NOT_FOUND
                );
                assert!(out_obj.is_null());
                SysFreeString(cls_b);
            }

            // Remote or cross-namespace object paths and unsupported flags fail closed.
            let bad_remote = bstr(r"\\REMOTE\ROOT\WMI:RegisteredGuids");
            let mut out_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                svc_get_object(
                    wmi_svc as *mut ComObj<ServicesInner>,
                    bad_remote,
                    0,
                    std::ptr::null_mut(),
                    &mut out_obj,
                    std::ptr::null_mut()
                ),
                WBEM_E_INVALID_OBJECT_PATH
            );
            SysFreeString(bad_remote);

            let bad_ns = bstr(r"\\.\ROOT\CIMV2:RegisteredGuids");
            assert_eq!(
                svc_get_object(
                    wmi_svc as *mut ComObj<ServicesInner>,
                    bad_ns,
                    0,
                    std::ptr::null_mut(),
                    &mut out_obj,
                    std::ptr::null_mut()
                ),
                WBEM_E_INVALID_OBJECT_PATH
            );
            SysFreeString(bad_ns);

            let rg = bstr("RegisteredGuids");
            assert_eq!(
                svc_get_object(
                    wmi_svc as *mut ComObj<ServicesInner>,
                    rg,
                    0x1000,
                    std::ptr::null_mut(),
                    &mut out_obj,
                    std::ptr::null_mut()
                ),
                WBEM_E_INVALID_PARAMETER
            );
            SysFreeString(rg);

            com_call_release(cim_svc);
            com_call_release(wmi_svc);
        }
    }

    #[test]
    fn root_wmi_get_object_path_syntax_and_guard_regressions() {
        // Direct parser syntax checks for real WMI object path grammar.
        assert_eq!(
            parse_wmi_object_path(r#"\\.\ROOT\WMI:RegisteredGuids.InstanceName="a\\b\"c:d""#),
            Some(ParsedWmiObjectPath {
                server: Some(".".to_string()),
                namespace: Some(vec!["ROOT".to_string(), "WMI".to_string()]),
                class_name: "RegisteredGuids".to_string(),
                target: WmiObjectTarget::Keys(vec![(
                    "InstanceName".to_string(),
                    r#"a\b"c:d"#.to_string(),
                )]),
            })
        );
        assert_eq!(
            parse_wmi_object_path(r"ROOT\WMI:RegisteredGuids=@"),
            Some(ParsedWmiObjectPath {
                server: None,
                namespace: Some(vec!["ROOT".to_string(), "WMI".to_string()]),
                class_name: "RegisteredGuids".to_string(),
                target: WmiObjectTarget::Singleton,
            })
        );
        assert_eq!(
            parse_wmi_object_path(r#"RegisteredGuids.Active=TRUE,EnableFlags=0xFF"#),
            Some(ParsedWmiObjectPath {
                server: None,
                namespace: None,
                class_name: "RegisteredGuids".to_string(),
                target: WmiObjectTarget::Keys(vec![
                    ("Active".to_string(), "TRUE".to_string()),
                    ("EnableFlags".to_string(), "0xFF".to_string()),
                ]),
            })
        );

        unsafe {
            let mut loc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_wbem_locator(&IID_IWbemLocator, &mut loc), S_OK);
            let wmi_ns = bstr(r"ROOT\WMI");
            let mut wmi_svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                loc_connect_server(
                    loc as *mut ComObj<LocatorInner>,
                    wmi_ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut wmi_svc
                ),
                S_OK
            );
            SysFreeString(wmi_ns);
            com_call_release(loc);

            let check_hr = |path: &str, flags: i32, expected: HRESULT| {
                let p = bstr(path);
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = svc_get_object(
                    wmi_svc as *mut ComObj<ServicesInner>,
                    p,
                    flags,
                    std::ptr::null_mut(),
                    &mut obj,
                    std::ptr::null_mut(),
                );
                SysFreeString(p);
                assert_eq!(
                    hr, expected,
                    "GetObject({path:?}, {flags:#x}) returned {hr:#x}, expected {expected:#x}"
                );
                if hr == WBEM_S_NO_ERROR {
                    assert!(!obj.is_null(), "GetObject({path:?}) returned null object");
                    com_call_release(obj);
                } else {
                    assert!(obj.is_null(), "GetObject({path:?}) leaked non-null object");
                }
            };

            // 1. Valid local ROOT\WMI class paths (including server/namespace variants and flags).
            let host_path = format!(r"\\{}\ROOT\WMI:RegisteredGuids", query_hostname());
            for path in [
                "RegisteredGuids",
                r"ROOT\WMI:RegisteredGuids",
                r"\ROOT\WMI:RegisteredGuids",
                r"root/wmi:MSStorageDriver_FailurePredictStatus",
                r"\\.\ROOT\WMI:RegisteredGuids",
                r"//./ROOT/WMI:RegisteredGuids",
                r"\\localhost\ROOT\WMI:RegisteredGuids",
                host_path.as_str(),
                "MSSmBios_RawSMBiosTables",
                r"\\.\ROOT\WMI:MSSmBios_RawSMBiosTables",
                r#"\\.\ROOT\WMI:MSSmBios_RawSMBiosTables.InstanceName="SMBiosData""#,
            ] {
                check_hr(path, 0, WBEM_S_NO_ERROR);
            }
            check_hr(
                r"\\.\ROOT\WMI:RegisteredGuids",
                WBEM_FLAG_DIRECT_READ | WBEM_FLAG_USE_AMENDED_QUALIFIERS,
                WBEM_S_NO_ERROR,
            );

            // Empty / NULL object paths still return a blank class object with valid flags,
            // and reject unsupported flags.
            check_hr("", 0, WBEM_S_NO_ERROR);
            check_hr("", 0x1000, WBEM_E_INVALID_PARAMETER);
            let hidden: Vec<_> = "RegisteredGuids\0.Trailing".encode_utf16().collect();
            let invalid = crate::misc::oleaut32::SysAllocStringLen(hidden.as_ptr(), hidden.len() as u32);
            assert!(!invalid.is_null());
            for path in [invalid as *const u16, 1usize as *const u16] {
                let mut obj = 1usize as *mut c_void;
                let mut call = obj;
                assert_eq!(
                    svc_get_object(wmi_svc.cast(), path, 0, std::ptr::null_mut(), &mut obj, &mut call),
                    WBEM_E_INVALID_OBJECT_PATH
                );
                assert!(obj.is_null() && call.is_null());
            }
            SysFreeString(invalid);
            let mut shared = 1usize as *mut c_void;
            let slot = &raw mut shared;
            assert_eq!(
                svc_get_object(wmi_svc.cast(), std::ptr::null(), 0, std::ptr::null_mut(), slot, slot),
                WBEM_E_INVALID_PARAMETER
            );
            assert_eq!(shared as usize, 1);
            let mut blank_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                svc_get_object(
                    wmi_svc as *mut ComObj<ServicesInner>,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut blank_obj,
                    std::ptr::null_mut()
                ),
                WBEM_S_NO_ERROR
            );
            assert!(!blank_obj.is_null());
            com_call_release(blank_obj);
            assert_eq!(
                svc_get_object(
                    wmi_svc as *mut ComObj<ServicesInner>,
                    std::ptr::null(),
                    0x1000,
                    std::ptr::null_mut(),
                    &mut blank_obj,
                    std::ptr::null_mut()
                ),
                WBEM_E_INVALID_PARAMETER
            );
            assert!(blank_obj.is_null());

            // 2. Malformed dotted class/instance paths must fail with WBEM_E_INVALID_OBJECT_PATH.
            for bad_dotted in [
                "RegisteredGuids.",
                "RegisteredGuids.GuidType",
                "RegisteredGuids.InstanceName",
                "MSStorageDriver_FailurePredictStatus.Reason",
                r"\\.\ROOT\WMI:RegisteredGuids.GuidType",
                "MSSmBios_RawSMBiosTables.SMBiosData",
                "RegisteredGuids.InstanceName=",
                "RegisteredGuids.=1",
                r#"RegisteredGuids.InstanceName="a",Bogus"#,
                r#"RegisteredGuids.InstanceName="a","#,
                r#"RegisteredGuids.InstanceName="unterminated"#,
                r#"RegisteredGuids.InstanceName="a"trailing"#,
                r#"RegisteredGuids.InstanceName="a",InstanceName="b""#,
                "RegisteredGuids.InstanceName=bareword",
                "RegisteredGuids=",
                "RegisteredGuids=@extra",
                "RegisteredGuids.InstanceName=@",
                r#".InstanceName="a""#,
            ] {
                check_hr(bad_dotted, 0, WBEM_E_INVALID_OBJECT_PATH);
            }

            // 3. Empty namespace before colon, malformed prefixes, and whitespace-padded paths.
            for bad_prefix in [
                ":RegisteredGuids",
                " :RegisteredGuids",
                r"\:RegisteredGuids",
                "/:RegisteredGuids",
                r"\\.\:RegisteredGuids",
                r"\\.:RegisteredGuids",
                r"\\\ROOT\WMI:RegisteredGuids",
                r"\\.\\ROOT\WMI:RegisteredGuids",
                r"ROOT\WMI\:RegisteredGuids",
                r"ROOT\\WMI:RegisteredGuids",
                r"ROOT\WMI::RegisteredGuids",
                "WMI:RegisteredGuids",
                r"\\.\WMI:RegisteredGuids",
                ":MSSmBios_RawSMBiosTables",
                " RegisteredGuids",
                "RegisteredGuids ",
                r"ROOT\WMI: RegisteredGuids",
                "   ",
            ] {
                check_hr(bad_prefix, 0, WBEM_E_INVALID_OBJECT_PATH);
            }

            // 4. Wrong-namespace / remote server paths cannot bypass validation via instance syntax
            //    or non-schema575 classes.
            for bad_target in [
                r#"\\REMOTE\ROOT\WMI:RegisteredGuids.InstanceName="fake""#,
                r#"\\.\ROOT\CIMV2:RegisteredGuids.InstanceName="fake""#,
                r#"ROOT\CIMV2:MSStorageDriver_FailurePredictStatus.InstanceName="fake""#,
                r#":RegisteredGuids.InstanceName="fake""#,
                r"\\REMOTE\ROOT\WMI:RegisteredGuids=@",
                r#"\\.\ROOT\CIMV2:RegisteredGuids="fake""#,
                r"\\REMOTE\ROOT\WMI:MSSmBios_RawSMBiosTables",
                r#"\\REMOTE\ROOT\WMI:MSSmBios_RawSMBiosTables.InstanceName="SMBiosData""#,
                r"\\.\ROOT\CIMV2:MSSmBios_RawSMBiosTables",
                r"\\.\ROOT\CIMV2:Win32_OperatingSystem",
                r"\\REMOTE\ROOT\WMI:NoSuchClass",
            ] {
                check_hr(bad_target, 0, WBEM_E_INVALID_OBJECT_PATH);
            }

            // 5. Unsupported flags cannot be bypassed by instance paths, remote/wrong-namespace
            //    paths, table classes, or unknown classes.
            for path in [
                r#"RegisteredGuids.InstanceName="fake""#,
                r#"\\REMOTE\ROOT\WMI:RegisteredGuids.InstanceName="fake""#,
                r#"\\.\ROOT\CIMV2:RegisteredGuids.InstanceName="fake""#,
                "MSSmBios_RawSMBiosTables",
                "NoSuchClass",
            ] {
                check_hr(path, 0x1000, WBEM_E_INVALID_PARAMETER);
            }

            // 6. Valid local instance/singleton paths on schema575 classes still return NOT_FOUND.
            for inst_path in [
                r#"RegisteredGuids.InstanceName="fake""#,
                r#"\\.\ROOT\WMI:RegisteredGuids.InstanceName="fake""#,
                r#"RegisteredGuids="fake""#,
                "RegisteredGuids=@",
                "MSSmBios_RawSMBiosTables=@",
            ] {
                check_hr(inst_path, 0, WBEM_E_NOT_FOUND);
            }
            check_hr(
                r#"RegisteredGuids.InstanceName="fake""#,
                WBEM_FLAG_DIRECT_READ,
                WBEM_E_NOT_FOUND,
            );

            com_call_release(wmi_svc);
        }
    }
}
