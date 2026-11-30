// Ported from Wine 11.23 dlls/wbemdisp/ (LGPL-2.1-or-later)
//! `wbemdisp.dll`: WMI Scripting COM library (`CLSID_SWbemLocator`,
//! `CLSID_SWbemNamedValueSet`, `CLSID_WinMGMTS`, `ISWbemLocator`, `ISWbemServices`,
//! `ISWbemObjectSet`, `ISWbemObject`, `ISWbemPropertySet`, `ISWbemProperty`,
//! `ISWbemSecurity`, `ISWbemNamedValueSet`, `ISWbemNamedValue`, `IParseDisplayName`)
//! backed by `wbemprox.dll` and `wmiutils.dll`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw,
    com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IDispatch, IID_IUnknown,
};
use crate::misc::oleaut32::{
    SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound, SysAllocString, SysFreeString,
    VariantClear, VariantCopy, VariantInit,
};
use crate::misc::wbemprox::{self, IID_IWbemLocator};
use crate::misc::wmiutils::{
    self, IID_IWbemPath, WBEMPATH_GET_NAMESPACE_ONLY, WBEMPATH_GET_RELATIVE_ONLY,
};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (wbemdisp.idl / wbemdisp_classes.idl)
// ---------------------------------------------------------------------------

pub const CLSID_SWbemLocator: Guid = guid("76a64158-cb41-11d1-8b02-00600806d9b6");
pub const CLSID_SWbemNamedValueSet: Guid = guid("9aed384e-ce8b-11d1-8b05-00600806d9b6");
pub const CLSID_WinMGMTS: Guid = guid("172bddf8-ceea-11d1-8b05-00600806d9b6");

pub const IID_ISWbemLocator: Guid = guid("76a6415b-cb41-11d1-8b02-00600806d9b6");
pub const IID_ISWbemServices: Guid = guid("76a6415c-cb41-11d1-8b02-00600806d9b6");
pub const IID_ISWbemObjectSet: Guid = guid("76a6415f-cb41-11d1-8b02-00600806d9b6");
pub const IID_ISWbemObject: Guid = guid("76a6415a-cb41-11d1-8b02-00600806d9b6");
pub const IID_ISWbemPropertySet: Guid = guid("dea0a7b2-d4ba-11d1-8b09-00600806d9b6");
pub const IID_ISWbemProperty: Guid = guid("1a388f98-d4ba-11d1-8b09-00600806d9b6");
pub const IID_ISWbemSecurity: Guid = guid("b54d66e6-2287-11d2-8b33-00600806d9b6");
pub const IID_ISWbemNamedValueSet: Guid = guid("cf2376ea-ce8c-11d1-8b05-00600806d9b6");
pub const IID_ISWbemNamedValue: Guid = guid("76a64164-cb41-11d1-8b02-00600806d9b6");
pub const IID_IParseDisplayName: Guid = guid("0000011a-0000-0000-c000-000000000046");
pub const IID_IEnumVARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
const MK_E_SYNTAX: HRESULT = 0x8004_01E4u32 as i32;
const WBEM_E_NOT_FOUND: HRESULT = 0x8004_1002u32 as i32;
const WBEM_E_INVALID_PARAMETER: HRESULT = 0x8004_1008u32 as i32;
const WBEM_E_NOT_SUPPORTED: HRESULT = 0x8004_100Cu32 as i32;

const VT_DISPATCH: u16 = 9;
const VT_BSTR: u16 = 8;
const VT_I4: u16 = 3;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

/// Wrapper around an owned COM interface pointer (AddRef'd on creation, Released on Drop).
struct OwnedCom(*mut c_void);
unsafe impl Send for OwnedCom {}
unsafe impl Sync for OwnedCom {}
impl OwnedCom {
    unsafe fn adopt(ptr: *mut c_void) -> Self {
        Self(ptr)
    }
    fn raw(&self) -> *mut c_void {
        self.0
    }
}
impl Drop for OwnedCom {
    fn drop(&mut self) {
        let p = self.0;
        self.0 = std::ptr::null_mut();
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

unsafe fn alloc_bstr_str(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

// Generic IDispatch defaults for COM dual interfaces.
unsafe extern "win64" fn disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names_none<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn disp_invoke_none<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// ISWbemSecurity
// ---------------------------------------------------------------------------

struct SecurityInner {
    state: Mutex<(i32, i32)>, // (impersonation, authentication)
}

impl Drop for SecurityInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn sec_qi(
    this: *mut ComObj<SecurityInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemSecurity])
}

unsafe extern "win64" fn sec_get_imp(
    this: *mut ComObj<SecurityInner>,
    out: *mut i32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn sec_put_imp(this: *mut ComObj<SecurityInner>, val: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0 = val;
    S_OK
}

unsafe extern "win64" fn sec_get_auth(
    this: *mut ComObj<SecurityInner>,
    out: *mut i32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn sec_put_auth(this: *mut ComObj<SecurityInner>, val: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = val;
    S_OK
}

unsafe extern "win64" fn sec_get_privs(
    _this: *mut ComObj<SecurityInner>,
    pp_privs: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_privs);
    E_NOTIMPL
}

fn security_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sec_qi as *const () as usize,
            com_add_ref::<SecurityInner> as *const () as usize,
            com_release::<SecurityInner> as *const () as usize,
            disp_get_type_info_count::<SecurityInner> as *const () as usize,
            disp_get_type_info::<SecurityInner> as *const () as usize,
            disp_get_ids_of_names_none::<SecurityInner> as *const () as usize,
            disp_invoke_none::<SecurityInner> as *const () as usize,
            sec_get_imp as *const () as usize,
            sec_put_imp as *const () as usize,
            sec_get_auth as *const () as usize,
            sec_put_auth as *const () as usize,
            sec_get_privs as *const () as usize,
        ]
    })
}

fn create_swbem_security() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        security_vtbl(),
        SecurityInner {
            state: Mutex::new((3, 0)), // Impersonate, Default
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IEnumVARIANT over Vec<*mut c_void> (IDispatch items)
// ---------------------------------------------------------------------------

struct EnumVarInner {
    items: Vec<OwnedCom>,
    pos: Mutex<usize>,
}

impl Drop for EnumVarInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn ev_qi(
    this: *mut ComObj<EnumVarInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumVARIANT])
}

unsafe extern "win64" fn ev_next(
    this: *mut ComObj<EnumVarInner>,
    celt: u32,
    rgvar: *mut u8,
    pfetched: *mut u32,
) -> HRESULT {
    if this.is_null() || (celt > 0 && rgvar.is_null()) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let raw_ptrs: Vec<*mut c_void> = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.items.len().saturating_sub(*pos);
        let take = (celt as usize).min(avail);
        let v: Vec<*mut c_void> = inner.items[*pos..*pos + take]
            .iter()
            .map(|o| o.raw())
            .collect();
        *pos += take;
        v
    };
    for (i, ptr) in raw_ptrs.iter().enumerate() {
        let dst = rgvar.add(i * 24);
        VariantInit(dst);
        com_call_add_ref(*ptr);
        std::ptr::write_unaligned(dst as *mut u16, VT_DISPATCH);
        std::ptr::write_unaligned(dst.add(8) as *mut *mut c_void, *ptr);
    }
    if !pfetched.is_null() {
        std::ptr::write_unaligned(pfetched, raw_ptrs.len() as u32);
    }
    if (raw_ptrs.len() as u32) < celt {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ev_skip(this: *mut ComObj<EnumVarInner>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.items.len().saturating_sub(*pos);
    if (celt as usize) > avail {
        *pos = inner.items.len();
        S_FALSE
    } else {
        *pos += celt as usize;
        S_OK
    }
}

unsafe extern "win64" fn ev_reset(this: *mut ComObj<EnumVarInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .pos
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ev_clone(
    this: *mut ComObj<EnumVarInner>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if this.is_null() || pp_enum.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = Vec::with_capacity(inner.items.len());
    for item in &inner.items {
        com_call_add_ref(item.raw());
        items.push(OwnedCom::adopt(item.raw()));
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cloned = ComObj::new(
        enum_var_vtbl(),
        EnumVarInner {
            items,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void;
    std::ptr::write_unaligned(pp_enum, cloned);
    S_OK
}

fn enum_var_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ev_qi as *const () as usize,
            com_add_ref::<EnumVarInner> as *const () as usize,
            com_release::<EnumVarInner> as *const () as usize,
            ev_next as *const () as usize,
            ev_skip as *const () as usize,
            ev_reset as *const () as usize,
            ev_clone as *const () as usize,
        ]
    })
}

fn create_enum_variant(items: Vec<OwnedCom>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_var_vtbl(),
        EnumVarInner {
            items,
            pos: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISWbemProperty & ISWbemPropertySet
// ---------------------------------------------------------------------------

struct PropertyInner {
    wbem_obj: OwnedCom,
    name: String,
}

impl Drop for PropertyInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn prop_qi(
    this: *mut ComObj<PropertyInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemProperty])
}

unsafe extern "win64" fn prop_get_value(
    this: *mut ComObj<PropertyInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let w = to_wide_z(&inner.name);
    // IWbemClassObject::Get (slot 4)
    com_call_slot_raw(
        inner.wbem_obj.raw(),
        4,
        &[w.as_ptr() as u64, 0, pvar as u64, 0, 0],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

unsafe extern "win64" fn prop_put_value(
    this: *mut ComObj<PropertyInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let w = to_wide_z(&inner.name);
    // IWbemClassObject::Put (slot 5)
    com_call_slot_raw(
        inner.wbem_obj.raw(),
        5,
        &[w.as_ptr() as u64, 0, pvar as u64, 0],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

unsafe extern "win64" fn prop_get_name(
    this: *mut ComObj<PropertyInner>,
    pname: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pname.is_null() {
        return E_POINTER;
    }
    let b = alloc_bstr_str(&ComObj::inner(this).name);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pname, b);
    S_OK
}

unsafe extern "win64" fn prop_get_is_local(
    _this: *mut ComObj<PropertyInner>,
    pout: *mut i16,
) -> HRESULT {
    if pout.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pout, -1i16);
    S_OK
}

unsafe extern "win64" fn prop_get_origin(
    this: *mut ComObj<PropertyInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let w = to_wide_z(&inner.name);
    // IWbemClassObject::GetPropertyOrigin (slot 17)
    com_call_slot(inner.wbem_obj.raw(), 17, w.as_ptr() as u64, pout as u64, 0)
}

unsafe extern "win64" fn prop_get_cim_type(
    this: *mut ComObj<PropertyInner>,
    pout: *mut i32,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let w = to_wide_z(&inner.name);
    let mut cim: i32 = 0;
    let hr = com_call_slot_raw(
        inner.wbem_obj.raw(),
        4,
        &[w.as_ptr() as u64, 0, 0, &mut cim as *mut i32 as u64, 0],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr == S_OK {
        std::ptr::write_unaligned(pout, cim & 0x0FFF);
    }
    hr
}

unsafe extern "win64" fn prop_get_qualifiers(
    _this: *mut ComObj<PropertyInner>,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_qual);
    E_NOTIMPL
}

unsafe extern "win64" fn prop_get_is_array(
    this: *mut ComObj<PropertyInner>,
    pout: *mut i16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let w = to_wide_z(&inner.name);
    let mut cim: i32 = 0;
    let hr = com_call_slot_raw(
        inner.wbem_obj.raw(),
        4,
        &[w.as_ptr() as u64, 0, 0, &mut cim as *mut i32 as u64, 0],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr == S_OK {
        std::ptr::write_unaligned(pout, if (cim & 0x2000) != 0 { -1i16 } else { 0i16 });
    }
    hr
}

fn property_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            prop_qi as *const () as usize,
            com_add_ref::<PropertyInner> as *const () as usize,
            com_release::<PropertyInner> as *const () as usize,
            disp_get_type_info_count::<PropertyInner> as *const () as usize,
            disp_get_type_info::<PropertyInner> as *const () as usize,
            disp_get_ids_of_names_none::<PropertyInner> as *const () as usize,
            disp_invoke_none::<PropertyInner> as *const () as usize,
            prop_get_value as *const () as usize,
            prop_put_value as *const () as usize,
            prop_get_name as *const () as usize,
            prop_get_is_local as *const () as usize,
            prop_get_origin as *const () as usize,
            prop_get_cim_type as *const () as usize,
            prop_get_qualifiers as *const () as usize,
            prop_get_is_array as *const () as usize,
        ]
    })
}

unsafe fn create_swbem_property(wbem_obj: *mut c_void, name: String) -> *mut c_void {
    com_call_add_ref(wbem_obj);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        property_vtbl(),
        PropertyInner {
            wbem_obj: OwnedCom::adopt(wbem_obj),
            name,
        },
    ) as *mut c_void
}

struct PropertySetInner {
    wbem_obj: OwnedCom,
}

impl Drop for PropertySetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe fn fetch_wbem_prop_names(wbem_obj: *mut c_void) -> Vec<String> {
    let mut sa: *mut u8 = std::ptr::null_mut();
    // IWbemClassObject::GetNames (slot 7): WBEM_FLAG_NONSYSTEM_ONLY = 0x40
    let hr = com_call_slot_raw(
        wbem_obj,
        7,
        &[0, 0x40, 0, &mut sa as *mut *mut u8 as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr != S_OK || sa.is_null() {
        return Vec::new();
    }
    let mut ub: i32 = -1;
    let _ = SafeArrayGetUBound(sa, 1, &mut ub);
    let mut out = Vec::new();
    for i in 0..=(ub.max(-1)) {
        let mut b: *mut u16 = std::ptr::null_mut();
        if SafeArrayGetElement(sa, &i, &mut b as *mut *mut u16 as *mut c_void) == S_OK {
            if !b.is_null() {
                out.push(from_wide(b));
                SysFreeString(b);
            }
        }
    }
    SafeArrayDestroy(sa);
    out
}

unsafe extern "win64" fn pset_qi(
    this: *mut ComObj<PropertySetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemPropertySet])
}

unsafe extern "win64" fn pset_new_enum(
    this: *mut ComObj<PropertySetInner>,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if this.is_null() || pp_unk.is_null() {
        return E_POINTER;
    }
    let raw = ComObj::inner(this).wbem_obj.raw();
    let names = fetch_wbem_prop_names(raw);
    let items: Vec<OwnedCom> = names
        .into_iter()
        .map(|n| OwnedCom::adopt(create_swbem_property(raw, n)))
        .collect();
    std::ptr::write_unaligned(pp_unk, create_enum_variant(items));
    S_OK
}

unsafe extern "win64" fn pset_item(
    this: *mut ComObj<PropertySetInner>,
    name: *const u16,
    _flags: i32,
    pp_prop: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_prop);
    if this.is_null() || name.is_null() || pp_prop.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let raw = ComObj::inner(this).wbem_obj.raw();
    // Verify property exists via IWbemClassObject::Get with null outputs
    let hr = com_call_slot_raw(raw, 4, &[name as u64, 0, 0, 0, 0])
        .map(|r| r as HRESULT)
        .unwrap_or(WBEM_E_NOT_FOUND);
    if hr != S_OK {
        return hr;
    }
    std::ptr::write_unaligned(pp_prop, create_swbem_property(raw, key));
    S_OK
}

unsafe extern "win64" fn pset_get_count(
    this: *mut ComObj<PropertySetInner>,
    pcount: *mut i32,
) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return E_POINTER;
    }
    let names = fetch_wbem_prop_names(ComObj::inner(this).wbem_obj.raw());
    std::ptr::write_unaligned(pcount, names.len() as i32);
    S_OK
}

unsafe extern "win64" fn pset_add(
    _this: *mut ComObj<PropertySetInner>,
    _name: *const u16,
    _cim_type: i32,
    _is_array: i16,
    _flags: i32,
    pp_prop: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_prop);
    E_NOTIMPL
}

unsafe extern "win64" fn pset_remove(
    this: *mut ComObj<PropertySetInner>,
    name: *const u16,
    _flags: i32,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    // IWbemClassObject::Delete (slot 6)
    com_call_slot(ComObj::inner(this).wbem_obj.raw(), 6, name as u64, 0, 0)
}

fn property_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pset_qi as *const () as usize,
            com_add_ref::<PropertySetInner> as *const () as usize,
            com_release::<PropertySetInner> as *const () as usize,
            disp_get_type_info_count::<PropertySetInner> as *const () as usize,
            disp_get_type_info::<PropertySetInner> as *const () as usize,
            disp_get_ids_of_names_none::<PropertySetInner> as *const () as usize,
            disp_invoke_none::<PropertySetInner> as *const () as usize,
            pset_new_enum as *const () as usize,
            pset_item as *const () as usize,
            pset_get_count as *const () as usize,
            pset_add as *const () as usize,
            pset_remove as *const () as usize,
        ]
    })
}

unsafe fn create_swbem_property_set(wbem_obj: *mut c_void) -> *mut c_void {
    com_call_add_ref(wbem_obj);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        property_set_vtbl(),
        PropertySetInner {
            wbem_obj: OwnedCom::adopt(wbem_obj),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISWbemObject
// ---------------------------------------------------------------------------

struct SWbemObjectInner {
    wbem_obj: OwnedCom,
}

impl Drop for SWbemObjectInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn swo_qi(
    this: *mut ComObj<SWbemObjectInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemObject])
}

unsafe extern "win64" fn swo_not_impl_3(
    _this: *mut ComObj<SWbemObjectInner>,
    _a: usize,
    _b: usize,
    _c: usize,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn swo_clone(
    this: *mut ComObj<SWbemObjectInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_POINTER;
    }
    let mut copy: *mut c_void = std::ptr::null_mut();
    // IWbemClassObject::Clone (slot 12)
    let hr = com_call_slot(
        ComObj::inner(this).wbem_obj.raw(),
        12,
        &mut copy as *mut *mut c_void as u64,
        0,
        0,
    );
    if hr == S_OK && !copy.is_null() {
        std::ptr::write_unaligned(pp_out, create_swbem_object(copy));
        com_call_release(copy);
    }
    hr
}

unsafe extern "win64" fn swo_get_object_text(
    this: *mut ComObj<SWbemObjectInner>,
    flags: i32,
    ptext: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || ptext.is_null() {
        return E_POINTER;
    }
    // IWbemClassObject::GetObjectText (slot 13)
    com_call_slot(
        ComObj::inner(this).wbem_obj.raw(),
        13,
        flags as u32 as u64,
        ptext as u64,
        0,
    )
}

unsafe extern "win64" fn swo_spawn_instance(
    this: *mut ComObj<SWbemObjectInner>,
    flags: i32,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_POINTER;
    }
    let mut inst: *mut c_void = std::ptr::null_mut();
    // IWbemClassObject::SpawnInstance (slot 15)
    let hr = com_call_slot(
        ComObj::inner(this).wbem_obj.raw(),
        15,
        flags as u32 as u64,
        &mut inst as *mut *mut c_void as u64,
        0,
    );
    if hr == S_OK && !inst.is_null() {
        std::ptr::write_unaligned(pp_out, create_swbem_object(inst));
        com_call_release(inst);
    }
    hr
}

unsafe extern "win64" fn swo_properties(
    this: *mut ComObj<SWbemObjectInner>,
    pp_set: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_set);
    if this.is_null() || pp_set.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        pp_set,
        create_swbem_property_set(ComObj::inner(this).wbem_obj.raw()),
    );
    S_OK
}

unsafe extern "win64" fn swo_security(
    _this: *mut ComObj<SWbemObjectInner>,
    pp_sec: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_sec);
    if pp_sec.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_sec, create_swbem_security());
    S_OK
}

fn swbem_object_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 32]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = swo_not_impl_3 as *const () as usize;
        [
            swo_qi as *const () as usize,                                     // 0
            com_add_ref::<SWbemObjectInner> as *const () as usize,            // 1
            com_release::<SWbemObjectInner> as *const () as usize,            // 2
            disp_get_type_info_count::<SWbemObjectInner> as *const () as usize, // 3
            disp_get_type_info::<SWbemObjectInner> as *const () as usize,     // 4
            disp_get_ids_of_names_none::<SWbemObjectInner> as *const () as usize, // 5
            disp_invoke_none::<SWbemObjectInner> as *const () as usize,       // 6
            ni,                                                               // 7 Put_
            ni,                                                               // 8 PutAsync_
            ni,                                                               // 9 Delete_
            ni,                                                               // 10 DeleteAsync_
            ni,                                                               // 11 Instances_
            ni,                                                               // 12 InstancesAsync_
            ni,                                                               // 13 Subclasses_
            ni,                                                               // 14 SubclassesAsync_
            ni,                                                               // 15 Associators_
            ni,                                                               // 16 AssociatorsAsync_
            ni,                                                               // 17 References_
            ni,                                                               // 18 ReferencesAsync_
            ni,                                                               // 19 ExecMethod_
            ni,                                                               // 20 ExecMethodAsync_
            swo_clone as *const () as usize,                                  // 21 Clone_
            swo_get_object_text as *const () as usize,                        // 22 GetObjectText_
            ni,                                                               // 23 SpawnDerivedClass_
            swo_spawn_instance as *const () as usize,                         // 24 SpawnInstance_
            ni,                                                               // 25 CompareTo_
            ni,                                                               // 26 Qualifiers_
            swo_properties as *const () as usize,                             // 27 Properties_
            ni,                                                               // 28 Methods_
            ni,                                                               // 29 Derivation_
            ni,                                                               // 30 Path_
            swo_security as *const () as usize,                               // 31 Security_
        ]
    })
}

unsafe fn create_swbem_object(wbem_obj: *mut c_void) -> *mut c_void {
    com_call_add_ref(wbem_obj);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        swbem_object_vtbl(),
        SWbemObjectInner {
            wbem_obj: OwnedCom::adopt(wbem_obj),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISWbemObjectSet
// ---------------------------------------------------------------------------

struct SWbemObjectSetInner {
    objects: Vec<OwnedCom>, // each is an ISWbemObject
}

impl Drop for SWbemObjectSetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn oset_qi(
    this: *mut ComObj<SWbemObjectSetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemObjectSet])
}

unsafe extern "win64" fn oset_new_enum(
    this: *mut ComObj<SWbemObjectSetInner>,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if this.is_null() || pp_unk.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let mut clones = Vec::with_capacity(inner.objects.len());
    for obj in &inner.objects {
        com_call_add_ref(obj.raw());
        clones.push(OwnedCom::adopt(obj.raw()));
    }
    std::ptr::write_unaligned(pp_unk, create_enum_variant(clones));
    S_OK
}

unsafe extern "win64" fn oset_item(
    this: *mut ComObj<SWbemObjectSetInner>,
    obj_path: *const u16,
    _flags: i32,
    pp_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_obj);
    if this.is_null() || obj_path.is_null() || pp_obj.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let target = from_wide(obj_path);
    let inner = ComObj::inner(this);
    let rel_w = to_wide_z("__RELPATH");
    for obj in &inner.objects {
        let swo = &*(obj.raw() as *const ComObj<SWbemObjectInner>);
        let mut var = [0u8; 24];
        let hr = com_call_slot_raw(
            swo.inner.wbem_obj.raw(),
            4,
            &[rel_w.as_ptr() as u64, 0, var.as_mut_ptr() as u64, 0, 0],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL);
        if hr == S_OK {
            let vt = std::ptr::read_unaligned(var.as_ptr() as *const u16);
            let matched = if vt == VT_BSTR {
                let b = std::ptr::read_unaligned(var.as_ptr().add(8) as *const *const u16);
                !b.is_null() && from_wide(b).eq_ignore_ascii_case(&target)
            } else {
                false
            };
            VariantClear(var.as_mut_ptr());
            if matched {
                com_call_add_ref(obj.raw());
                std::ptr::write_unaligned(pp_obj, obj.raw());
                return S_OK;
            }
        }
    }
    WBEM_E_NOT_FOUND
}

unsafe extern "win64" fn oset_get_count(
    this: *mut ComObj<SWbemObjectSetInner>,
    pcount: *mut i32,
) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pcount, ComObj::inner(this).objects.len() as i32);
    S_OK
}

unsafe extern "win64" fn oset_get_security(
    _this: *mut ComObj<SWbemObjectSetInner>,
    pp_sec: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_sec);
    if pp_sec.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_sec, create_swbem_security());
    S_OK
}

unsafe extern "win64" fn oset_item_index(
    this: *mut ComObj<SWbemObjectSetInner>,
    idx: i32,
    pp_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_obj);
    if this.is_null() || pp_obj.is_null() || idx < 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let inner = ComObj::inner(this);
    let Some(obj) = inner.objects.get(idx as usize) else {
        return WBEM_E_NOT_FOUND;
    };
    com_call_add_ref(obj.raw());
    std::ptr::write_unaligned(pp_obj, obj.raw());
    S_OK
}

fn swbem_object_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            oset_qi as *const () as usize,
            com_add_ref::<SWbemObjectSetInner> as *const () as usize,
            com_release::<SWbemObjectSetInner> as *const () as usize,
            disp_get_type_info_count::<SWbemObjectSetInner> as *const () as usize,
            disp_get_type_info::<SWbemObjectSetInner> as *const () as usize,
            disp_get_ids_of_names_none::<SWbemObjectSetInner> as *const () as usize,
            disp_invoke_none::<SWbemObjectSetInner> as *const () as usize,
            oset_new_enum as *const () as usize,
            oset_item as *const () as usize,
            oset_get_count as *const () as usize,
            oset_get_security as *const () as usize,
            oset_item_index as *const () as usize,
        ]
    })
}

unsafe fn drain_enum_to_object_set(enum_wbem: *mut c_void) -> *mut c_void {
    let mut objects = Vec::new();
    loop {
        let mut obj: *mut c_void = std::ptr::null_mut();
        let mut fetched: u32 = 0;
        // IEnumWbemClassObject::Next (slot 4)
        let hr = com_call_slot_raw(
            enum_wbem,
            4,
            &[
                0xFFFF_FFFFu32 as u64,
                1,
                &mut obj as *mut *mut c_void as u64,
                &mut fetched as *mut u32 as u64,
            ],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(S_FALSE);
        if fetched == 0 || obj.is_null() {
            break;
        }
        let swo = create_swbem_object(obj);
        com_call_release(obj);
        objects.push(OwnedCom::adopt(swo));
        if hr != S_OK {
            break;
        }
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(swbem_object_set_vtbl(), SWbemObjectSetInner { objects }) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISWbemServices
// ---------------------------------------------------------------------------

struct SWbemServicesInner {
    services: OwnedCom, // IWbemServices
}

impl Drop for SWbemServicesInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn sws_qi(
    this: *mut ComObj<SWbemServicesInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemServices])
}

unsafe extern "win64" fn sws_get(
    this: *mut ComObj<SWbemServicesInner>,
    path: *const u16,
    flags: i32,
    _nvs: *mut c_void,
    pp_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_obj);
    if this.is_null() || pp_obj.is_null() {
        return E_POINTER;
    }
    let mut raw_obj: *mut c_void = std::ptr::null_mut();
    // IWbemServices::GetObject (slot 6)
    let hr = com_call_slot_raw(
        ComObj::inner(this).services.raw(),
        6,
        &[
            path as u64,
            flags as u32 as u64,
            0,
            &mut raw_obj as *mut *mut c_void as u64,
            0,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr == S_OK && !raw_obj.is_null() {
        std::ptr::write_unaligned(pp_obj, create_swbem_object(raw_obj));
        com_call_release(raw_obj);
    }
    hr
}

unsafe extern "win64" fn sws_instances_of(
    this: *mut ComObj<SWbemServicesInner>,
    cls: *const u16,
    flags: i32,
    _nvs: *mut c_void,
    pp_set: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_set);
    if this.is_null() || cls.is_null() || pp_set.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut enm: *mut c_void = std::ptr::null_mut();
    // IWbemServices::CreateInstanceEnum (slot 18)
    let hr = com_call_slot_raw(
        ComObj::inner(this).services.raw(),
        18,
        &[
            cls as u64,
            flags as u32 as u64,
            0,
            &mut enm as *mut *mut c_void as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr == S_OK && !enm.is_null() {
        let set = drain_enum_to_object_set(enm);
        com_call_release(enm);
        std::ptr::write_unaligned(pp_set, set);
    }
    hr
}

unsafe extern "win64" fn sws_subclasses_of(
    this: *mut ComObj<SWbemServicesInner>,
    superclass: *const u16,
    flags: i32,
    _nvs: *mut c_void,
    pp_set: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_set);
    if this.is_null() || pp_set.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut enm: *mut c_void = std::ptr::null_mut();
    // IWbemServices::CreateClassEnum (slot 12)
    let hr = com_call_slot_raw(
        ComObj::inner(this).services.raw(),
        12,
        &[
            superclass as u64,
            flags as u32 as u64,
            0,
            &mut enm as *mut *mut c_void as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr == S_OK && !enm.is_null() {
        let set = drain_enum_to_object_set(enm);
        com_call_release(enm);
        std::ptr::write_unaligned(pp_set, set);
    }
    hr
}

unsafe extern "win64" fn sws_exec_query(
    this: *mut ComObj<SWbemServicesInner>,
    query: *const u16,
    lang: *const u16,
    flags: i32,
    _nvs: *mut c_void,
    pp_set: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_set);
    if this.is_null() || query.is_null() || pp_set.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let default_lang = if lang.is_null() || std::ptr::read_unaligned(lang) == 0 {
        Some(alloc_bstr_str("WQL"))
    } else {
        None
    };
    let lang_ptr = default_lang.unwrap_or(lang as *mut u16);
    let mut enm: *mut c_void = std::ptr::null_mut();
    // IWbemServices::ExecQuery (slot 20): (strQueryLanguage, strQuery, lFlags, pCtx, ppEnum)
    let hr = com_call_slot_raw(
        ComObj::inner(this).services.raw(),
        20,
        &[
            lang_ptr as u64,
            query as u64,
            flags as u32 as u64,
            0,
            &mut enm as *mut *mut c_void as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if let Some(b) = default_lang {
        SysFreeString(b);
    }
    if hr == S_OK && !enm.is_null() {
        let set = drain_enum_to_object_set(enm);
        com_call_release(enm);
        std::ptr::write_unaligned(pp_set, set);
    }
    hr
}

unsafe extern "win64" fn sws_security(
    _this: *mut ComObj<SWbemServicesInner>,
    pp_sec: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_sec);
    if pp_sec.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_sec, create_swbem_security());
    S_OK
}

unsafe extern "win64" fn sws_not_impl(
    _this: *mut ComObj<SWbemServicesInner>,
    _a: usize,
    _b: usize,
    _c: usize,
) -> HRESULT {
    WBEM_E_NOT_SUPPORTED
}

fn swbem_services_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = sws_not_impl as *const () as usize;
        [
            sws_qi as *const () as usize,                                        // 0
            com_add_ref::<SWbemServicesInner> as *const () as usize,             // 1
            com_release::<SWbemServicesInner> as *const () as usize,             // 2
            disp_get_type_info_count::<SWbemServicesInner> as *const () as usize, // 3
            disp_get_type_info::<SWbemServicesInner> as *const () as usize,      // 4
            disp_get_ids_of_names_none::<SWbemServicesInner> as *const () as usize, // 5
            disp_invoke_none::<SWbemServicesInner> as *const () as usize,        // 6
            sws_get as *const () as usize,                                       // 7 Get
            ni,                                                                  // 8 GetAsync
            ni,                                                                  // 9 Delete
            ni,                                                                  // 10 DeleteAsync
            sws_instances_of as *const () as usize,                              // 11 InstancesOf
            ni,                                                                  // 12 InstancesOfAsync
            sws_subclasses_of as *const () as usize,                             // 13 SubclassesOf
            ni,                                                                  // 14 SubclassesOfAsync
            sws_exec_query as *const () as usize,                                // 15 ExecQuery
            ni,                                                                  // 16 ExecQueryAsync
            ni,                                                                  // 17 AssociatorsOf
            ni,                                                                  // 18 AssociatorsOfAsync
            ni,                                                                  // 19 ReferencesTo
            ni,                                                                  // 20 ReferencesToAsync
            ni,                                                                  // 21 ExecNotificationQuery
            ni,                                                                  // 22 ExecNotificationQueryAsync
            ni,                                                                  // 23 ExecMethod
            ni,                                                                  // 24 ExecMethodAsync
            sws_security as *const () as usize,                                  // 25 Security_
        ]
    })
}

unsafe fn create_swbem_services(wbem_svc: *mut c_void) -> *mut c_void {
    com_call_add_ref(wbem_svc);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        swbem_services_vtbl(),
        SWbemServicesInner {
            services: OwnedCom::adopt(wbem_svc),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISWbemLocator
// ---------------------------------------------------------------------------

struct SWbemLocatorInner;

impl Drop for SWbemLocatorInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn swl_qi(
    this: *mut ComObj<SWbemLocatorInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemLocator])
}

unsafe extern "win64" fn swl_connect_server(
    _this: *mut ComObj<SWbemLocatorInner>,
    server: *const u16,
    namespace: *const u16,
    user: *const u16,
    password: *const u16,
    locale: *const u16,
    authority: *const u16,
    sec_flags: i32,
    _nvs: *mut c_void,
    pp_services: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_services);
    if pp_services.is_null() {
        return E_POINTER;
    }
    let srv = if server.is_null() {
        ".".to_string()
    } else {
        let s = from_wide(server);
        if s.trim().is_empty() {
            ".".to_string()
        } else {
            s
        }
    };
    let ns = if namespace.is_null() {
        "root\\cimv2".to_string()
    } else {
        let s = from_wide(namespace);
        if s.trim().is_empty() {
            "root\\cimv2".to_string()
        } else {
            s
        }
    };
    let full = format!("\\\\{srv}\\{}", ns.trim_start_matches(['\\', '/']));
    let full_bstr = alloc_bstr_str(&full);
    if full_bstr.is_null() {
        return E_OUTOFMEMORY;
    }

    let mut loc: *mut c_void = std::ptr::null_mut();
    let hr = wbemprox::create_wbem_locator(&IID_IWbemLocator, &mut loc);
    if hr != S_OK || loc.is_null() {
        SysFreeString(full_bstr);
        return hr;
    }

    let mut svc: *mut c_void = std::ptr::null_mut();
    // IWbemLocator::ConnectServer (slot 3): 8 arguments beyond this
    let vtbl = std::ptr::read_unaligned(loc as *const *const usize);
    let connect_fn = std::ptr::read_unaligned(vtbl.add(3));
    let call_hr = if connect_fn != 0 {
        let f: unsafe extern "win64" fn(
            *mut c_void,
            *const u16,
            *const u16,
            *const u16,
            *const u16,
            i32,
            *const u16,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(connect_fn);
        f(
            loc,
            full_bstr,
            user,
            password,
            locale,
            sec_flags,
            authority,
            std::ptr::null_mut(),
            &mut svc,
        )
    } else {
        E_FAIL
    };

    SysFreeString(full_bstr);
    com_call_release(loc);

    if call_hr == S_OK && !svc.is_null() {
        std::ptr::write_unaligned(pp_services, create_swbem_services(svc));
        com_call_release(svc);
    }
    call_hr
}

unsafe extern "win64" fn swl_security(
    _this: *mut ComObj<SWbemLocatorInner>,
    pp_sec: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_sec);
    if pp_sec.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_sec, create_swbem_security());
    S_OK
}

fn swbem_locator_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            swl_qi as *const () as usize,
            com_add_ref::<SWbemLocatorInner> as *const () as usize,
            com_release::<SWbemLocatorInner> as *const () as usize,
            disp_get_type_info_count::<SWbemLocatorInner> as *const () as usize,
            disp_get_type_info::<SWbemLocatorInner> as *const () as usize,
            disp_get_ids_of_names_none::<SWbemLocatorInner> as *const () as usize,
            disp_invoke_none::<SWbemLocatorInner> as *const () as usize,
            swl_connect_server as *const () as usize,
            swl_security as *const () as usize,
        ]
    })
}

fn create_swbem_locator() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(swbem_locator_vtbl(), SWbemLocatorInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISWbemNamedValue & ISWbemNamedValueSet
// ---------------------------------------------------------------------------

struct OwnedVariant([u8; 24]);

impl OwnedVariant {
    unsafe fn empty() -> Self {
        let mut raw = [0u8; 24];
        VariantInit(raw.as_mut_ptr());
        Self(raw)
    }

    unsafe fn from_copy(src: *const u8) -> Result<Self, HRESULT> {
        let mut v = Self::empty();
        if !src.is_null() {
            let hr = VariantCopy(v.0.as_mut_ptr(), src);
            if hr != S_OK {
                return Err(hr);
            }
        }
        Ok(v)
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }
}

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(self.0.as_mut_ptr());
        }
    }
}

struct OwnedNamedValue(*mut ComObj<NamedValueInner>);
unsafe impl Send for OwnedNamedValue {}
unsafe impl Sync for OwnedNamedValue {}

impl Drop for OwnedNamedValue {
    fn drop(&mut self) {
        let p = self.0;
        self.0 = std::ptr::null_mut();
        if !p.is_null() {
            unsafe {
                com_release::<NamedValueInner>(p);
            }
        }
    }
}

struct NamedValueInner {
    name: String,
    val: Mutex<std::sync::Arc<OwnedVariant>>,
}

impl Drop for NamedValueInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn nv_qi(
    this: *mut ComObj<NamedValueInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemNamedValue])
}

unsafe extern "win64" fn nv_get_value(
    this: *mut ComObj<NamedValueInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_POINTER;
    }
    let val_arc = std::sync::Arc::clone(
        &ComObj::inner(this)
            .val
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    );
    VariantInit(pvar);
    let hr = VariantCopy(pvar, val_arc.as_ptr());
    drop(val_arc);
    hr
}

unsafe extern "win64" fn nv_put_value(
    this: *mut ComObj<NamedValueInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_POINTER;
    }
    let new_val = match OwnedVariant::from_copy(pvar) {
        Ok(v) => std::sync::Arc::new(v),
        Err(hr) => return hr,
    };
    let old = {
        let mut g = ComObj::inner(this).val.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, new_val)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn nv_get_name(
    this: *mut ComObj<NamedValueInner>,
    pname: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pname.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pname, alloc_bstr_str(&ComObj::inner(this).name));
    S_OK
}

fn named_value_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nv_qi as *const () as usize,
            com_add_ref::<NamedValueInner> as *const () as usize,
            com_release::<NamedValueInner> as *const () as usize,
            disp_get_type_info_count::<NamedValueInner> as *const () as usize,
            disp_get_type_info::<NamedValueInner> as *const () as usize,
            disp_get_ids_of_names_none::<NamedValueInner> as *const () as usize,
            disp_invoke_none::<NamedValueInner> as *const () as usize,
            nv_get_value as *const () as usize,
            nv_put_value as *const () as usize,
            nv_get_name as *const () as usize,
        ]
    })
}

unsafe fn create_named_value(
    name: String,
    src_var: *const u8,
) -> Result<*mut ComObj<NamedValueInner>, HRESULT> {
    let owned = std::sync::Arc::new(OwnedVariant::from_copy(src_var)?);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Ok(ComObj::new(
        named_value_vtbl(),
        NamedValueInner {
            name,
            val: Mutex::new(owned),
        },
    ))
}

struct NamedValueSetInner {
    items: Mutex<Vec<(String, OwnedNamedValue)>>,
}

impl Drop for NamedValueSetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn nvs_qi(
    this: *mut ComObj<NamedValueSetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISWbemNamedValueSet])
}

unsafe extern "win64" fn nvs_new_enum(
    this: *mut ComObj<NamedValueSetInner>,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if this.is_null() || pp_unk.is_null() {
        return E_POINTER;
    }
    let items: Vec<OwnedCom> = {
        let g = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(g.len());
        for (_, item) in g.iter() {
            // Pure atomic AddRef on our own ComObj<NamedValueInner>; no guest code runs.
            com_add_ref::<NamedValueInner>(item.0);
            out.push(OwnedCom::adopt(item.0 as *mut c_void));
        }
        out
    };
    std::ptr::write_unaligned(pp_unk, create_enum_variant(items));
    S_OK
}

unsafe extern "win64" fn nvs_item(
    this: *mut ComObj<NamedValueSetInner>,
    name: *const u16,
    _flags: i32,
    pp_nv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_nv);
    if this.is_null() || name.is_null() || pp_nv.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let found = {
        let g = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key))
            .map(|(_, item)| {
                // Pure atomic AddRef on our own ComObj<NamedValueInner>; no guest code runs.
                com_add_ref::<NamedValueInner>(item.0);
                item.0 as *mut c_void
            })
    };
    let Some(ptr) = found else {
        return WBEM_E_NOT_FOUND;
    };
    std::ptr::write_unaligned(pp_nv, ptr);
    S_OK
}

unsafe extern "win64" fn nvs_get_count(
    this: *mut ComObj<NamedValueSetInner>,
    pcount: *mut i32,
) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return E_POINTER;
    }
    let len = ComObj::inner(this)
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    std::ptr::write_unaligned(pcount, len as i32);
    S_OK
}

unsafe extern "win64" fn nvs_add(
    this: *mut ComObj<NamedValueSetInner>,
    name: *const u16,
    pvar: *mut u8,
    _flags: i32,
    pp_nv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_nv);
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let nv = match create_named_value(key.clone(), pvar) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    // Add the caller's ref before inserting into `items` so a concurrent Remove/DeleteAll
    // cannot free `nv` before we hand it back in `*pp_nv`.
    if !pp_nv.is_null() {
        com_add_ref::<NamedValueInner>(nv);
    }
    let old_removed: Option<OwnedNamedValue> = {
        let mut g = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let old = if let Some(idx) = g.iter().position(|(k, _)| k.eq_ignore_ascii_case(&key)) {
            Some(g.remove(idx).1)
        } else {
            None
        };
        g.push((key, OwnedNamedValue(nv)));
        old
    };
    drop(old_removed);
    if !pp_nv.is_null() {
        std::ptr::write_unaligned(pp_nv, nv as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn nvs_remove(
    this: *mut ComObj<NamedValueSetInner>,
    name: *const u16,
    _flags: i32,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = from_wide(name);
    let removed: Option<OwnedNamedValue> = {
        let mut g = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.iter()
            .position(|(k, _)| k.eq_ignore_ascii_case(&key))
            .map(|idx| g.remove(idx).1)
    };
    if removed.is_none() {
        return WBEM_E_NOT_FOUND;
    }
    drop(removed);
    S_OK
}

unsafe extern "win64" fn nvs_clone(
    this: *mut ComObj<NamedValueSetInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_POINTER;
    }
    let cloned = create_named_value_set();
    let entries: Vec<(String, OwnedNamedValue)> = {
        let g = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(g.len());
        for (k, item) in g.iter() {
            // Pure atomic AddRef on our own ComObj<NamedValueInner>; release happens outside lock.
            com_add_ref::<NamedValueInner>(item.0);
            out.push((k.clone(), OwnedNamedValue(item.0)));
        }
        out
    };
    for (k, nv) in entries {
        let mut v = [0u8; 24];
        if nv_get_value(nv.0, v.as_mut_ptr()) == S_OK {
            let wk = to_wide_z(&k);
            let _ = nvs_add(
                cloned as *mut ComObj<NamedValueSetInner>,
                wk.as_ptr(),
                v.as_mut_ptr(),
                0,
                std::ptr::null_mut(),
            );
            let _ = VariantClear(v.as_mut_ptr());
        }
        drop(nv);
    }
    std::ptr::write_unaligned(pp_out, cloned);
    S_OK
}

unsafe extern "win64" fn nvs_delete_all(this: *mut ComObj<NamedValueSetInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old: Vec<(String, OwnedNamedValue)> = {
        let mut g = ComObj::inner(this)
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    drop(old);
    S_OK
}

fn named_value_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nvs_qi as *const () as usize,
            com_add_ref::<NamedValueSetInner> as *const () as usize,
            com_release::<NamedValueSetInner> as *const () as usize,
            disp_get_type_info_count::<NamedValueSetInner> as *const () as usize,
            disp_get_type_info::<NamedValueSetInner> as *const () as usize,
            disp_get_ids_of_names_none::<NamedValueSetInner> as *const () as usize,
            disp_invoke_none::<NamedValueSetInner> as *const () as usize,
            nvs_new_enum as *const () as usize,
            nvs_item as *const () as usize,
            nvs_get_count as *const () as usize,
            nvs_add as *const () as usize,
            nvs_remove as *const () as usize,
            nvs_clone as *const () as usize,
            nvs_delete_all as *const () as usize,
        ]
    })
}

fn create_named_value_set() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        named_value_set_vtbl(),
        NamedValueSetInner {
            items: Mutex::new(Vec::new()),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// WinMGMTS (IParseDisplayName for `winmgmts:` monikers)
// ---------------------------------------------------------------------------

struct WinMgmtsInner;

impl Drop for WinMgmtsInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn winmgmts_qi(
    this: *mut ComObj<WinMgmtsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IParseDisplayName])
}

unsafe extern "win64" fn winmgmts_parse_display_name(
    _this: *mut ComObj<WinMgmtsInner>,
    _pbc: *mut c_void,
    display_name: LPWSTR,
    pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk_out);
    if display_name.is_null() || ppmk_out.is_null() {
        return E_INVALIDARG;
    }
    let full = from_wide(display_name);
    let lower = full.to_ascii_lowercase();
    let Some(rest_idx) = lower.strip_prefix("winmgmts:").map(|_| "winmgmts:".len()) else {
        return MK_E_SYNTAX;
    };
    let mut rest = &full[rest_idx..];
    if let Some(after_brace) = rest.strip_prefix('{') {
        if let Some(close) = after_brace.find('}') {
            rest = &after_brace[close + 1..];
            rest = rest.strip_prefix('!').unwrap_or(rest);
        }
    }

    let mut path_obj: *mut c_void = std::ptr::null_mut();
    let hr = wmiutils::create_wbem_path(&IID_IWbemPath, &mut path_obj);
    if hr != S_OK || path_obj.is_null() {
        return hr;
    }
    let w_rest = to_wide_z(rest);
    // IWbemPath::SetText (slot 3)
    let _ = com_call_slot(path_obj, 3, 4, w_rest.as_ptr() as u64, 0);

    let mut ns_buf = [0u16; 256];
    let mut ns_len = 256u32;
    let _ = com_call_slot(
        path_obj,
        4,
        WBEMPATH_GET_NAMESPACE_ONLY as u64,
        &mut ns_len as *mut u32 as u64,
        ns_buf.as_mut_ptr() as u64,
    );
    let mut rel_buf = [0u16; 256];
    let mut rel_len = 256u32;
    let _ = com_call_slot(
        path_obj,
        4,
        WBEMPATH_GET_RELATIVE_ONLY as u64,
        &mut rel_len as *mut u32 as u64,
        rel_buf.as_mut_ptr() as u64,
    );
    com_call_release(path_obj);

    let loc = create_swbem_locator();
    let mut svc: *mut c_void = std::ptr::null_mut();
    let ns_s = from_wide(ns_buf.as_ptr());
    let ns_b = alloc_bstr_str(if ns_s.is_empty() { "root\\cimv2" } else { &ns_s });
    let hr_conn = swl_connect_server(
        loc as *mut ComObj<SWbemLocatorInner>,
        std::ptr::null(),
        ns_b,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        0,
        std::ptr::null_mut(),
        &mut svc,
    );
    SysFreeString(ns_b);
    com_call_release(loc);
    if hr_conn != S_OK || svc.is_null() {
        return hr_conn;
    }

    let rel_s = from_wide(rel_buf.as_ptr());
    let target_unk = if rel_s.is_empty() {
        svc
    } else {
        let rel_b = alloc_bstr_str(&rel_s);
        let mut obj: *mut c_void = std::ptr::null_mut();
        let hr_get = sws_get(
            svc as *mut ComObj<SWbemServicesInner>,
            rel_b,
            0,
            std::ptr::null_mut(),
            &mut obj,
        );
        SysFreeString(rel_b);
        com_call_release(svc);
        if hr_get != S_OK || obj.is_null() {
            return hr_get;
        }
        obj
    };

    if !pch_eaten.is_null() {
        std::ptr::write_unaligned(pch_eaten, full.encode_utf16().count() as u32);
    }
    // Hand back the resolved COM object pointer via CreatePointerMoniker if available, or
    // directly return E_NOTIMPL if moniker wrapping isn't required. Wait: we can return our
    // pointer moniker cleanly via a lightweight IMoniker wrapper right here!
    std::ptr::write_unaligned(ppmk_out, create_pointer_moniker(target_unk));
    com_call_release(target_unk);
    S_OK
}

struct PtrMonikerInner {
    target: OwnedCom,
}

impl Drop for PtrMonikerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

const IID_IMoniker: Guid = guid("0000000f-0000-0000-c000-000000000046");

unsafe extern "win64" fn pmk_qi(
    this: *mut ComObj<PtrMonikerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMoniker])
}

unsafe extern "win64" fn pmk_not_impl(_this: *mut ComObj<PtrMonikerInner>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn pmk_bind_to_object(
    this: *mut ComObj<PtrMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    com_call_qi(ComObj::inner(this).target.raw(), riid, ppv)
}

fn ptr_moniker_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = pmk_not_impl as *const () as usize;
        [
            pmk_qi as *const () as usize,                      // 0 QueryInterface
            com_add_ref::<PtrMonikerInner> as *const () as usize, // 1 AddRef
            com_release::<PtrMonikerInner> as *const () as usize, // 2 Release
            ni,                                                // 3 IPersist::GetClassID
            ni,                                                // 4 IPersistStream::IsDirty
            ni,                                                // 5 IPersistStream::Load
            ni,                                                // 6 IPersistStream::Save
            ni,                                                // 7 IPersistStream::GetSizeMax
            pmk_bind_to_object as *const () as usize,          // 8 IMoniker::BindToObject
            ni, ni, ni, ni, ni, ni, ni, ni, ni, ni, ni, ni, ni, ni,
        ]
    })
}

unsafe fn create_pointer_moniker(target: *mut c_void) -> *mut c_void {
    com_call_add_ref(target);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        ptr_moniker_vtbl(),
        PtrMonikerInner {
            target: OwnedCom::adopt(target),
        },
    ) as *mut c_void
}

fn winmgmts_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            winmgmts_qi as *const () as usize,
            com_add_ref::<WinMgmtsInner> as *const () as usize,
            com_release::<WinMgmtsInner> as *const () as usize,
            winmgmts_parse_display_name as *const () as usize,
        ]
    })
}

fn create_winmgmts() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(winmgmts_vtbl(), WinMgmtsInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    Locator,
    NamedValueSet,
    WinMgmts,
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
    let obj = match ComObj::inner(this).kind {
        FactoryKind::Locator => create_swbem_locator(),
        FactoryKind::NamedValueSet => create_named_value_set(),
        FactoryKind::WinMgmts => create_winmgmts(),
    };
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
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
    let kind = if clsid == CLSID_SWbemLocator {
        FactoryKind::Locator
    } else if clsid == CLSID_SWbemNamedValueSet {
        FactoryKind::NamedValueSet
    } else if clsid == CLSID_WinMGMTS {
        FactoryKind::WinMgmts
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

#[allow(dead_code)]
fn _touch() {
    let _ = (IID_IUnknown, VT_I4);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swbem_locator_query_and_properties() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_SWbemLocator, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut loc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<FactoryInner>,
                    std::ptr::null_mut(),
                    &IID_ISWbemLocator,
                    &mut loc
                ),
                S_OK
            );
            com_call_release(cf);

            let ns = alloc_bstr_str("root\\cimv2");
            let mut svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                swl_connect_server(
                    loc as *mut ComObj<SWbemLocatorInner>,
                    std::ptr::null(),
                    ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut svc
                ),
                S_OK
            );
            SysFreeString(ns);

            let query = alloc_bstr_str("SELECT * FROM Win32_OperatingSystem");
            let mut set: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                sws_exec_query(
                    svc as *mut ComObj<SWbemServicesInner>,
                    query,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut set
                ),
                S_OK
            );
            SysFreeString(query);

            let mut count = 0i32;
            assert_eq!(
                oset_get_count(set as *mut ComObj<SWbemObjectSetInner>, &mut count),
                S_OK
            );
            assert_eq!(count, 1);

            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                oset_item_index(set as *mut ComObj<SWbemObjectSetInner>, 0, &mut obj),
                S_OK
            );
            let mut pset: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                swo_properties(obj as *mut ComObj<SWbemObjectInner>, &mut pset),
                S_OK
            );
            let prop_name = alloc_bstr_str("Caption");
            let mut prop: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                pset_item(
                    pset as *mut ComObj<PropertySetInner>,
                    prop_name,
                    0,
                    &mut prop
                ),
                S_OK
            );
            SysFreeString(prop_name);

            let mut var = [0u8; 24];
            assert_eq!(
                prop_get_value(prop as *mut ComObj<PropertyInner>, var.as_mut_ptr()),
                S_OK
            );
            let vt = std::ptr::read_unaligned(var.as_ptr() as *const u16);
            assert_eq!(vt, VT_BSTR);
            let b = std::ptr::read_unaligned(var.as_ptr().add(8) as *const *const u16);
            assert!(from_wide(b).contains("Windows"));
            VariantClear(var.as_mut_ptr());

            com_call_release(prop);
            com_call_release(pset);
            com_call_release(obj);
            com_call_release(set);
            com_call_release(svc);
            com_call_release(loc);
        }
    }

    #[test]
    fn swbem_named_value_set_roundtrip() {
        unsafe {
            let nvs = create_named_value_set();
            let k = alloc_bstr_str("KeyA");
            let mut v = [0u8; 24];
            VariantInit(v.as_mut_ptr());
            std::ptr::write_unaligned(v.as_mut_ptr() as *mut u16, VT_I4);
            std::ptr::write_unaligned(v.as_mut_ptr().add(8) as *mut i32, 42);
            let mut nv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                nvs_add(
                    nvs as *mut ComObj<NamedValueSetInner>,
                    k,
                    v.as_mut_ptr(),
                    0,
                    &mut nv
                ),
                S_OK
            );
            assert!(!nv.is_null());
            let mut out_v = [0u8; 24];
            assert_eq!(
                nv_get_value(nv as *mut ComObj<NamedValueInner>, out_v.as_mut_ptr()),
                S_OK
            );
            assert_eq!(
                std::ptr::read_unaligned(out_v.as_ptr().add(8) as *const i32),
                42
            );
            VariantClear(out_v.as_mut_ptr());

            // Put a BSTR value, read it back, clone the set, enumerate, and remove
            let mut bv = [0u8; 24];
            VariantInit(bv.as_mut_ptr());
            let bstr_val = alloc_bstr_str("hello-wmi");
            std::ptr::write_unaligned(bv.as_mut_ptr() as *mut u16, VT_BSTR);
            std::ptr::write_unaligned(bv.as_mut_ptr().add(8) as *mut *mut u16, bstr_val);
            assert_eq!(
                nv_put_value(nv as *mut ComObj<NamedValueInner>, bv.as_mut_ptr()),
                S_OK
            );
            VariantClear(bv.as_mut_ptr());

            let mut cloned_set: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                nvs_clone(nvs as *mut ComObj<NamedValueSetInner>, &mut cloned_set),
                S_OK
            );
            assert!(!cloned_set.is_null());

            let mut item_nv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                nvs_item(
                    cloned_set as *mut ComObj<NamedValueSetInner>,
                    k,
                    0,
                    &mut item_nv
                ),
                S_OK
            );
            let mut out_bv = [0u8; 24];
            assert_eq!(
                nv_get_value(item_nv as *mut ComObj<NamedValueInner>, out_bv.as_mut_ptr()),
                S_OK
            );
            assert_eq!(
                std::ptr::read_unaligned(out_bv.as_ptr() as *const u16),
                VT_BSTR
            );
            let out_b = std::ptr::read_unaligned(out_bv.as_ptr().add(8) as *const *const u16);
            assert_eq!(from_wide(out_b), "hello-wmi");
            VariantClear(out_bv.as_mut_ptr());

            let mut enm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                nvs_new_enum(cloned_set as *mut ComObj<NamedValueSetInner>, &mut enm),
                S_OK
            );
            assert!(!enm.is_null());
            com_call_release(enm);

            assert_eq!(
                nvs_remove(cloned_set as *mut ComObj<NamedValueSetInner>, k, 0),
                S_OK
            );
            com_call_release(item_nv);
            com_call_release(cloned_set);

            SysFreeString(k);
            com_call_release(nv);
            com_call_release(nvs);
        }
    }
}
