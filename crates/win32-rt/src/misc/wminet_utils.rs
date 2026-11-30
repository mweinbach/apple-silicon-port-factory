// Ported from Wine 11.23 dlls/wminet_utils/ (LGPL-2.1-or-later)
//! `wminet_utils.dll`: .NET `System.Management` native interop bridge forwarding
//! WMI calls onto `IWbemLocator`, `IWbemServices`, `IEnumWbemClassObject`,
//! `IWbemClassObject`, `IWbemObjectAccess`, `IWbemQualifierSet`, and
//! `IComThreadingInfo`.

use crate::com::{com_call_release, com_call_slot, com_call_slot_raw, write_null_out, Guid};
use crate::misc::oleaut32;
use crate::misc::wbemprox::{self, IID_IWbemLocator};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "WriteSingle",
        ptr: crate::Ptr(crate::bridge_entry!(write_single_impl)),
    },
    crate::Export {
        name: "WriteDouble",
        ptr: crate::Ptr(crate::bridge_entry!(write_double_impl)),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

unsafe fn call_vtbl_slot(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    com_call_slot_raw(obj, slot, args)
        .map(|r| r as HRESULT)
        .unwrap_or(E_NOTIMPL)
}

// ---------------------------------------------------------------------------
// Core WMI session & enumeration exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Initialize(_allow_imanagement_object_qi: BOOLEAN) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn ConnectServerWmi(
    network_resource: *const u16,
    user: *const u16,
    password: *const u16,
    locale: *const u16,
    security_flags: i32,
    authority: *const u16,
    ctx: *mut c_void,
    pp_namespace: *mut *mut c_void,
    _imp_level: u32,
    _auth_level: u32,
) -> HRESULT {
    if pp_namespace.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_namespace);

    let mut loc: *mut c_void = std::ptr::null_mut();
    let hr = wbemprox::create_wbem_locator(&IID_IWbemLocator, &mut loc);
    if hr != S_OK || loc.is_null() {
        return hr;
    }
    let vtbl = std::ptr::read_unaligned(loc as *const *const usize);
    let connect_fn = std::ptr::read_unaligned(vtbl.add(3));
    let res = if connect_fn != 0 {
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
            network_resource,
            user,
            password,
            locale,
            security_flags,
            authority,
            ctx,
            pp_namespace,
        )
    } else {
        E_FAIL
    };
    com_call_release(loc);
    res
}

pub unsafe extern "win64" fn CloneEnumWbemClassObject(
    pp_enum: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_enum: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    // IEnumWbemClassObject::Clone (slot 6)
    call_vtbl_slot(cur_enum, 6, &[pp_enum as u64])
}

pub unsafe extern "win64" fn CreateClassEnumWmi(
    superclass: *const u16,
    flags: i32,
    ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_ns: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    // IWbemServices::CreateClassEnum (slot 12)
    call_vtbl_slot(
        cur_ns,
        12,
        &[
            superclass as u64,
            flags as u32 as u64,
            ctx as u64,
            pp_enum as u64,
        ],
    )
}

pub unsafe extern "win64" fn CreateInstanceEnumWmi(
    filter: *const u16,
    flags: i32,
    ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_ns: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    // IWbemServices::CreateInstanceEnum (slot 18)
    call_vtbl_slot(
        cur_ns,
        18,
        &[
            filter as u64,
            flags as u32 as u64,
            ctx as u64,
            pp_enum as u64,
        ],
    )
}

pub unsafe extern "win64" fn ExecQueryWmi(
    lang: *const u16,
    query: *const u16,
    flags: i32,
    ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_ns: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    // IWbemServices::ExecQuery (slot 20)
    call_vtbl_slot(
        cur_ns,
        20,
        &[
            lang as u64,
            query as u64,
            flags as u32 as u64,
            ctx as u64,
            pp_enum as u64,
        ],
    )
}

pub unsafe extern "win64" fn ExecNotificationQueryWmi(
    lang: *const u16,
    query: *const u16,
    flags: i32,
    ctx: *mut c_void,
    pp_enum: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_ns: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    // IWbemServices::ExecNotificationQuery (slot 22)
    call_vtbl_slot(
        cur_ns,
        22,
        &[
            lang as u64,
            query as u64,
            flags as u32 as u64,
            ctx as u64,
            pp_enum as u64,
        ],
    )
}

pub unsafe extern "win64" fn PutClassWmi(
    obj: *mut c_void,
    flags: i32,
    ctx: *mut c_void,
    pp_res: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_ns: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    // IWbemServices::PutClass (slot 8)
    call_vtbl_slot(
        cur_ns,
        8,
        &[obj as u64, flags as u32 as u64, ctx as u64, pp_res as u64],
    )
}

pub unsafe extern "win64" fn PutInstanceWmi(
    inst: *mut c_void,
    flags: i32,
    ctx: *mut c_void,
    pp_res: *mut *mut c_void,
    _auth_level: u32,
    _imp_level: u32,
    cur_ns: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
) -> HRESULT {
    // IWbemServices::PutInstance (slot 14)
    call_vtbl_slot(
        cur_ns,
        14,
        &[inst as u64, flags as u32 as u64, ctx as u64, pp_res as u64],
    )
}

// ---------------------------------------------------------------------------
// IWbemClassObject method forwarders (vFunc, ptr, ...)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetQualifierSet(
    _vfunc: i32,
    ptr: *mut c_void,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 3, &[pp_qual as u64])
}

pub unsafe extern "win64" fn Get(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
    ptype: *mut i32,
    pflavor: *mut i32,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        4,
        &[
            name as u64,
            flags as u32 as u64,
            pval as u64,
            ptype as u64,
            pflavor as u64,
        ],
    )
}

pub unsafe extern "win64" fn Put(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
    cim_type: i32,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        5,
        &[
            name as u64,
            flags as u32 as u64,
            pval as u64,
            cim_type as u32 as u64,
        ],
    )
}

pub unsafe extern "win64" fn Delete(_vfunc: i32, ptr: *mut c_void, name: LPCWSTR) -> HRESULT {
    call_vtbl_slot(ptr, 6, &[name as u64])
}

pub unsafe extern "win64" fn GetNames(
    _vfunc: i32,
    ptr: *mut c_void,
    qual_name: LPCWSTR,
    flags: i32,
    qual_val: *mut u8,
    pnames: *mut *mut u8,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        7,
        &[
            qual_name as u64,
            flags as u32 as u64,
            qual_val as u64,
            pnames as u64,
        ],
    )
}

pub unsafe extern "win64" fn BeginEnumeration(
    _vfunc: i32,
    ptr: *mut c_void,
    enum_flags: i32,
) -> HRESULT {
    call_vtbl_slot(ptr, 8, &[enum_flags as u32 as u64])
}

pub unsafe extern "win64" fn Next(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pname: *mut *mut u16,
    pval: *mut u8,
    ptype: *mut i32,
    pflavor: *mut i32,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        9,
        &[
            flags as u32 as u64,
            pname as u64,
            pval as u64,
            ptype as u64,
            pflavor as u64,
        ],
    )
}

pub unsafe extern "win64" fn EndEnumeration(_vfunc: i32, ptr: *mut c_void) -> HRESULT {
    call_vtbl_slot(ptr, 10, &[])
}

pub unsafe extern "win64" fn GetPropertyQualifierSet(
    _vfunc: i32,
    ptr: *mut c_void,
    prop: LPCWSTR,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 11, &[prop as u64, pp_qual as u64])
}

pub unsafe extern "win64" fn Clone(
    _vfunc: i32,
    ptr: *mut c_void,
    pp_copy: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 12, &[pp_copy as u64])
}

pub unsafe extern "win64" fn GetObjectText(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pstr: *mut *mut u16,
) -> HRESULT {
    call_vtbl_slot(ptr, 13, &[flags as u32 as u64, pstr as u64])
}

pub unsafe extern "win64" fn SpawnDerivedClass(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 14, &[flags as u32 as u64, pp_new as u64])
}

pub unsafe extern "win64" fn SpawnInstance(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 15, &[flags as u32 as u64, pp_new as u64])
}

pub unsafe extern "win64" fn CompareTo(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    other: *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 16, &[flags as u32 as u64, other as u64])
}

pub unsafe extern "win64" fn GetPropertyOrigin(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    pclass: *mut *mut u16,
) -> HRESULT {
    call_vtbl_slot(ptr, 17, &[name as u64, pclass as u64])
}

pub unsafe extern "win64" fn InheritsFrom(
    _vfunc: i32,
    ptr: *mut c_void,
    ancestor: LPCWSTR,
) -> HRESULT {
    call_vtbl_slot(ptr, 18, &[ancestor as u64])
}

pub unsafe extern "win64" fn GetMethod(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    flags: i32,
    pp_in: *mut *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        19,
        &[
            name as u64,
            flags as u32 as u64,
            pp_in as u64,
            pp_out as u64,
        ],
    )
}

pub unsafe extern "win64" fn PutMethod(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    flags: i32,
    p_in: *mut c_void,
    p_out: *mut c_void,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        20,
        &[name as u64, flags as u32 as u64, p_in as u64, p_out as u64],
    )
}

pub unsafe extern "win64" fn DeleteMethod(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
) -> HRESULT {
    call_vtbl_slot(ptr, 21, &[name as u64])
}

pub unsafe extern "win64" fn BeginMethodEnumeration(
    _vfunc: i32,
    ptr: *mut c_void,
    enum_flags: i32,
) -> HRESULT {
    call_vtbl_slot(ptr, 22, &[enum_flags as u32 as u64])
}

pub unsafe extern "win64" fn NextMethod(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pname: *mut *mut u16,
    pp_in: *mut *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        23,
        &[
            flags as u32 as u64,
            pname as u64,
            pp_in as u64,
            pp_out as u64,
        ],
    )
}

pub unsafe extern "win64" fn EndMethodEnumeration(_vfunc: i32, ptr: *mut c_void) -> HRESULT {
    call_vtbl_slot(ptr, 24, &[])
}

pub unsafe extern "win64" fn GetMethodQualifierSet(
    _vfunc: i32,
    ptr: *mut c_void,
    method: LPCWSTR,
    pp_qual: *mut *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 25, &[method as u64, pp_qual as u64])
}

pub unsafe extern "win64" fn GetMethodOrigin(
    _vfunc: i32,
    ptr: *mut c_void,
    method: LPCWSTR,
    pclass: *mut *mut u16,
) -> HRESULT {
    call_vtbl_slot(ptr, 26, &[method as u64, pclass as u64])
}

// ---------------------------------------------------------------------------
// IWbemObjectAccess forwarders (slots 27..36)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetPropertyHandle(
    _vfunc: i32,
    ptr: *mut c_void,
    prop_name: LPCWSTR,
    ptype: *mut i32,
    phandle: *mut i32,
) -> HRESULT {
    call_vtbl_slot(ptr, 27, &[prop_name as u64, ptype as u64, phandle as u64])
}

pub unsafe extern "win64" fn WritePropertyValue(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    num_bytes: i32,
    data: *const u8,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        28,
        &[handle as u32 as u64, num_bytes as u32 as u64, data as u64],
    )
}

pub unsafe extern "win64" fn ReadPropertyValue(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    buf_size: i32,
    pnum_bytes: *mut i32,
    data: *mut u8,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        29,
        &[
            handle as u32 as u64,
            buf_size as u32 as u64,
            pnum_bytes as u64,
            data as u64,
        ],
    )
}

pub unsafe extern "win64" fn ReadDWORD(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    pdw: *mut u32,
) -> HRESULT {
    call_vtbl_slot(ptr, 30, &[handle as u32 as u64, pdw as u64])
}

pub unsafe extern "win64" fn WriteDWORD(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    dw: u32,
) -> HRESULT {
    call_vtbl_slot(ptr, 31, &[handle as u32 as u64, dw as u64])
}

pub unsafe extern "win64" fn ReadQWORD(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    pqw: *mut u64,
) -> HRESULT {
    call_vtbl_slot(ptr, 32, &[handle as u32 as u64, pqw as u64])
}

pub unsafe extern "win64" fn WriteQWORD(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    qw: u64,
) -> HRESULT {
    call_vtbl_slot(ptr, 33, &[handle as u32 as u64, qw])
}

unsafe extern "win64" fn write_single_impl(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    val: f32,
) -> HRESULT {
    let bytes = val.to_le_bytes();
    call_vtbl_slot(
        ptr,
        28,
        &[handle as u32 as u64, 4, bytes.as_ptr() as u64],
    )
}
crate::win64_bridge!(fn write_single_impl(i32, *mut c_void, i32, f32) -> HRESULT);

unsafe extern "win64" fn write_double_impl(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    val: f64,
) -> HRESULT {
    let bytes = val.to_le_bytes();
    call_vtbl_slot(
        ptr,
        28,
        &[handle as u32 as u64, 8, bytes.as_ptr() as u64],
    )
}
crate::win64_bridge!(fn write_double_impl(i32, *mut c_void, i32, f64) -> HRESULT);

pub unsafe extern "win64" fn GetPropertyInfoByHandle(
    _vfunc: i32,
    ptr: *mut c_void,
    handle: i32,
    pname: *mut *mut u16,
    ptype: *mut i32,
) -> HRESULT {
    call_vtbl_slot(ptr, 34, &[handle as u32 as u64, pname as u64, ptype as u64])
}

pub unsafe extern "win64" fn Lock(_vfunc: i32, ptr: *mut c_void, flags: i32) -> HRESULT {
    call_vtbl_slot(ptr, 35, &[flags as u32 as u64])
}

pub unsafe extern "win64" fn Unlock(_vfunc: i32, ptr: *mut c_void, flags: i32) -> HRESULT {
    call_vtbl_slot(ptr, 36, &[flags as u32 as u64])
}

// ---------------------------------------------------------------------------
// IWbemQualifierSet forwarders (slots 3..9)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn QualifierSet_Get(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    flags: i32,
    pval: *mut u8,
    pflavor: *mut i32,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        3,
        &[
            name as u64,
            flags as u32 as u64,
            pval as u64,
            pflavor as u64,
        ],
    )
}

pub unsafe extern "win64" fn QualifierSet_Put(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
    pval: *mut u8,
    flavor: i32,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        4,
        &[name as u64, pval as u64, flavor as u32 as u64],
    )
}

pub unsafe extern "win64" fn QualifierSet_Delete(
    _vfunc: i32,
    ptr: *mut c_void,
    name: LPCWSTR,
) -> HRESULT {
    call_vtbl_slot(ptr, 5, &[name as u64])
}

pub unsafe extern "win64" fn QualifierSet_GetNames(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pnames: *mut *mut u8,
) -> HRESULT {
    call_vtbl_slot(ptr, 6, &[flags as u32 as u64, pnames as u64])
}

pub unsafe extern "win64" fn QualifierSet_BeginEnumeration(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
) -> HRESULT {
    call_vtbl_slot(ptr, 7, &[flags as u32 as u64])
}

pub unsafe extern "win64" fn QualifierSet_Next(
    _vfunc: i32,
    ptr: *mut c_void,
    flags: i32,
    pname: *mut *mut u16,
    pval: *mut u8,
    pflavor: *mut i32,
) -> HRESULT {
    call_vtbl_slot(
        ptr,
        8,
        &[
            flags as u32 as u64,
            pname as u64,
            pval as u64,
            pflavor as u64,
        ],
    )
}

pub unsafe extern "win64" fn QualifierSet_EndEnumeration(
    _vfunc: i32,
    ptr: *mut c_void,
) -> HRESULT {
    call_vtbl_slot(ptr, 9, &[])
}

// ---------------------------------------------------------------------------
// Threading, Security, ErrorInfo & COM DLL entrypoints
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetCurrentApartmentType(
    _vfunc: i32,
    ptr: *mut c_void,
    apt_type: *mut i32,
) -> HRESULT {
    if apt_type.is_null() {
        return E_POINTER;
    }
    if !ptr.is_null() {
        // IComThreadingInfo::GetCurrentApartmentType (slot 3)
        return com_call_slot(ptr, 3, apt_type as u64, 0, 0);
    }
    // APTTYPE_MTA = 1
    std::ptr::write_unaligned(apt_type, 1);
    S_OK
}

pub unsafe extern "win64" fn GetErrorInfo() -> *mut c_void {
    let mut err: *mut c_void = std::ptr::null_mut();
    let hr = oleaut32::GetErrorInfo(0, &mut err);
    if hr < 0 {
        std::ptr::null_mut()
    } else {
        err
    }
}

pub unsafe extern "win64" fn BlessIWbemServices(
    _svc: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
    _imp_level: u32,
    _auth_level: u32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn BlessIWbemServicesObject(
    _obj: *mut c_void,
    _user: *const u16,
    _password: *const u16,
    _authority: *const u16,
    _imp_level: u32,
    _auth_level: u32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn SetSecurity(
    need_reset: *mut BOOL,
    p_handle: *mut HANDLE,
) -> HRESULT {
    if !need_reset.is_null() {
        std::ptr::write_unaligned(need_reset, FALSE);
    }
    if !p_handle.is_null() {
        std::ptr::write_unaligned(p_handle, std::ptr::null_mut());
    }
    S_OK
}

pub unsafe extern "win64" fn ResetSecurity(_h_token: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn GetDemultiplexedStub(
    obj: *mut c_void,
    _is_local: BOOL,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if pp_out.is_null() {
        return E_POINTER;
    }
    if obj.is_null() {
        return E_INVALIDARG;
    }
    crate::com::com_call_add_ref(obj);
    std::ptr::write_unaligned(pp_out, obj);
    S_OK
}

pub unsafe extern "win64" fn VerifyClientKey() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn UFunc() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::{SysAllocString, SysFreeString, VariantClear};
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn wminet_utils_end_to_end_query() {
        unsafe {
            assert_eq!(Initialize(1), S_OK);
            let ns_w = to_wide_z("ROOT\\CIMV2");
            let ns = SysAllocString(ns_w.as_ptr());
            let mut svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ConnectServerWmi(
                    ns,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut svc,
                    3,
                    0
                ),
                S_OK
            );
            SysFreeString(ns);
            assert!(!svc.is_null());

            let lang_w = to_wide_z("WQL");
            let lang = SysAllocString(lang_w.as_ptr());
            let q_w = to_wide_z("SELECT * FROM Win32_BIOS");
            let q = SysAllocString(q_w.as_ptr());
            let mut enm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ExecQueryWmi(
                    lang,
                    q,
                    0,
                    std::ptr::null_mut(),
                    &mut enm,
                    0,
                    3,
                    svc,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null()
                ),
                S_OK
            );
            SysFreeString(lang);
            SysFreeString(q);

            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CloneEnumWbemClassObject(
                    &mut cloned,
                    0,
                    3,
                    enm,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null()
                ),
                S_OK
            );
            assert!(!cloned.is_null());

            // Fetch one IWbemClassObject via IEnumWbemClassObject::Next (slot 4)
            let mut obj: *mut c_void = std::ptr::null_mut();
            let mut ret = 0u32;
            let hr = com_call_slot_raw(
                enm,
                4,
                &[
                    0xFFFF_FFFFu32 as u64,
                    1,
                    &mut obj as *mut *mut c_void as u64,
                    &mut ret as *mut u32 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(ret, 1);

            let mut var = [0u8; 24];
            let prop_w = to_wide_z("Manufacturer");
            assert_eq!(
                Get(
                    0,
                    obj,
                    prop_w.as_ptr(),
                    0,
                    var.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                S_OK
            );
            let b = std::ptr::read_unaligned(var.as_ptr().add(8) as *const *const u16);
            assert_eq!(from_wide(b), "Apple Inc.");
            VariantClear(var.as_mut_ptr());

            // Property handle + WriteSingle/WriteDouble/ReadPropertyValue via bridge impl
            let mut handle: i32 = 0;
            let mut cim: i32 = 0;
            let ver_w = to_wide_z("SMBIOSMajorVersion");
            assert_eq!(GetPropertyHandle(0, obj, ver_w.as_ptr(), &mut cim, &mut handle), S_OK);
            assert!(handle > 0);
            assert_eq!(WriteDWORD(0, obj, handle, 7), S_OK);
            let mut dw: u32 = 0;
            assert_eq!(ReadDWORD(0, obj, handle, &mut dw), S_OK);
            assert_eq!(dw, 7);

            // Verify WriteSingle / WriteDouble + ReadPropertyValue round-trip for CIM_REAL32/CIM_REAL64
            assert!(EXTRA_EXPORTS.iter().any(|e| e.name == "WriteSingle"));
            assert!(EXTRA_EXPORTS.iter().any(|e| e.name == "WriteDouble"));

            let mut v_r4 = [0u8; 24];
            oleaut32::VariantInit(v_r4.as_mut_ptr());
            std::ptr::write_unaligned(v_r4.as_mut_ptr() as *mut u16, 4u16); // VT_R4
            std::ptr::write_unaligned(v_r4.as_mut_ptr().add(8) as *mut f32, 0.0f32);
            let w_f32 = to_wide_z("FloatProp");
            assert_eq!(Put(0, obj, w_f32.as_ptr(), 0, v_r4.as_mut_ptr(), 4), S_OK); // CIM_REAL32 = 4

            let mut v_r8 = [0u8; 24];
            oleaut32::VariantInit(v_r8.as_mut_ptr());
            std::ptr::write_unaligned(v_r8.as_mut_ptr() as *mut u16, 5u16); // VT_R8
            std::ptr::write_unaligned(v_r8.as_mut_ptr().add(8) as *mut f64, 0.0f64);
            let w_f64 = to_wide_z("DoubleProp");
            assert_eq!(Put(0, obj, w_f64.as_ptr(), 0, v_r8.as_mut_ptr(), 5), S_OK); // CIM_REAL64 = 5

            let (mut h_f32, mut h_f64) = (0i32, 0i32);
            assert_eq!(
                GetPropertyHandle(0, obj, w_f32.as_ptr(), std::ptr::null_mut(), &mut h_f32),
                S_OK
            );
            assert_eq!(
                GetPropertyHandle(0, obj, w_f64.as_ptr(), std::ptr::null_mut(), &mut h_f64),
                S_OK
            );

            assert_eq!(write_single_impl(0, obj, h_f32, 3.25f32), S_OK);
            let mut raw4 = [0u8; 4];
            let mut n4 = 0i32;
            assert_eq!(
                ReadPropertyValue(0, obj, h_f32, 4, &mut n4, raw4.as_mut_ptr()),
                S_OK
            );
            assert_eq!(n4, 4);
            assert_eq!(f32::from_le_bytes(raw4), 3.25f32);

            assert_eq!(write_double_impl(0, obj, h_f64, -42.875f64), S_OK);
            let mut raw8 = [0u8; 8];
            let mut n8 = 0i32;
            assert_eq!(
                ReadPropertyValue(0, obj, h_f64, 8, &mut n8, raw8.as_mut_ptr()),
                S_OK
            );
            assert_eq!(n8, 8);
            assert_eq!(f64::from_le_bytes(raw8), -42.875f64);

            com_call_release(obj);
            com_call_release(cloned);
            com_call_release(enm);
            com_call_release(svc);
        }
    }
}
