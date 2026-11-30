// Ported from Wine 11.23 dlls/dsuiext/ (LGPL-2.1-or-later)
//! `dsuiext.dll`: Directory Service UI Extensions COM server exposing
//! `CLSID_DsDisplaySpecifier` (`IDsDisplaySpecifier`) along with
//! `DsGetFriendlyClassName`, `DsGetIcon`, and `DsBrowseForContainerA/W`.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::misc::activeds::{
    ADSTYPE_BOOLEAN, ADSTYPE_CASE_IGNORE_STRING, ADSTYPE_DN_STRING, ADSTYPE_INTEGER,
    ADSTYPE_INVALID, ADSTYPE_LARGE_INTEGER, ADSTYPE_OCTET_STRING, ADSTYPE_UTC_TIME,
};
use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    err::*, BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HANDLE, HRESULT, INT, LPCWSTR,
    LPVOID, LPWSTR, S_FALSE, S_OK, TRUE, UINT,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// GUIDs & helpers (dsclient.h)
// ---------------------------------------------------------------------------

pub const CLSID_DS_DISPLAY_SPECIFIER: Guid = guid("1ab4a8c0-6a0b-11d2-ad49-00c04fa31a86");
pub const IID_IDS_DISPLAY_SPECIFIER: Guid = CLSID_DS_DISPLAY_SPECIFIER;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn friendly_class_name_for(class_name: &str) -> &str {
    match class_name.to_ascii_lowercase().as_str() {
        "user" => "User",
        "group" => "Group",
        "computer" => "Computer",
        "organizationalunit" => "Organizational Unit",
        "domaindns" | "domain" => "Domain",
        "container" => "Container",
        "contact" => "Contact",
        "printqueue" => "Printer",
        "volume" => "Shared Folder",
        "builtindomain" => "Built-in Domain",
        "site" => "Site",
        "subnet" => "Subnet",
        "trusteddomain" => "Trusted Domain",
        _ => class_name,
    }
}

fn friendly_attribute_name_for<'a>(attr: &'a str) -> &'a str {
    match attr.to_ascii_lowercase().as_str() {
        "cn" => "Common Name",
        "samaccountname" => "Logon Name (pre-Windows 2000)",
        "userprincipalname" => "User Logon Name",
        "distinguishedname" => "Distinguished Name",
        "displayname" => "Display Name",
        "givenname" => "First Name",
        "sn" => "Last Name",
        "mail" => "E-mail Address",
        "description" => "Description",
        "member" => "Members",
        "memberof" => "Member Of",
        "objectclass" => "Object Class",
        "objectguid" => "Object GUID",
        "objectsid" => "Object SID",
        _ => attr,
    }
}

fn is_container_class(class_name: &str) -> bool {
    matches!(
        class_name.to_ascii_lowercase().as_str(),
        "organizationalunit"
            | "container"
            | "domaindns"
            | "domain"
            | "builtindomain"
            | "organization"
            | "locality"
            | "country"
            | "configuration"
            | "sitescontainer"
            | "site"
    )
}

fn attribute_adstype_for(attr: &str) -> u32 {
    match attr.to_ascii_lowercase().as_str() {
        "cn" | "name" | "samaccountname" | "userprincipalname" | "displayname" | "description"
        | "mail" | "givenname" | "sn" | "objectclass" => ADSTYPE_CASE_IGNORE_STRING,
        "distinguishedname" | "member" | "memberof" | "manager" | "managedby" => ADSTYPE_DN_STRING,
        "objectsid" | "objectguid" | "usercertificate" => ADSTYPE_OCTET_STRING,
        "useraccountcontrol" | "primarygroupid" | "grouptype" | "samaccounttype"
        | "badpwdcount" | "logoncount" => ADSTYPE_INTEGER,
        "accountexpires" | "pwdlastset" | "lastlogon" | "lastlogontimestamp" | "usncreated"
        | "usnchanged" => ADSTYPE_LARGE_INTEGER,
        "whencreated" | "whenchanged" => ADSTYPE_UTC_TIME,
        "isdeleted" | "iscriticalsystemobject" => ADSTYPE_BOOLEAN,
        _ => ADSTYPE_INVALID,
    }
}

// ---------------------------------------------------------------------------
// IDsDisplaySpecifier COM implementation (14-slot vtable)
// ---------------------------------------------------------------------------

struct DisplaySpecState {
    server: Option<String>,
    user: Option<String>,
    lang_id: u16,
    flags: DWORD,
}

struct DisplaySpecInner {
    state: Mutex<DisplaySpecState>,
}

unsafe extern "win64" fn dispspec_qi(
    this: *mut ComObj<DisplaySpecInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IDS_DISPLAY_SPECIFIER])
}

unsafe extern "win64" fn dispspec_set_server(
    this: *mut ComObj<DisplaySpecInner>,
    server: LPCWSTR,
    user: LPCWSTR,
    _password: LPCWSTR,
    flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let srv = read_wide_z_opt(server, DEFAULT_MAX_STR_LEN);
    let usr = read_wide_z_opt(user, DEFAULT_MAX_STR_LEN);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.server = srv;
    st.user = usr;
    st.flags = flags;
    S_OK
}

unsafe extern "win64" fn dispspec_set_language_id(
    this: *mut ComObj<DisplaySpecInner>,
    lang: u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.lang_id = lang;
    S_OK
}

unsafe extern "win64" fn dispspec_get_display_specifier(
    _this: *mut ComObj<DisplaySpecInner>,
    _object: LPCWSTR,
    _iid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(obj);
    E_NOTIMPL
}

unsafe extern "win64" fn dispspec_get_icon_location(
    _this: *mut ComObj<DisplaySpecInner>,
    _object: LPCWSTR,
    _flags: DWORD,
    _buffer: LPWSTR,
    _size: INT,
    id: *mut INT,
) -> HRESULT {
    if !id.is_null() {
        std::ptr::write_unaligned(id, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn dispspec_get_icon(
    _this: *mut ComObj<DisplaySpecInner>,
    _object: LPCWSTR,
    _flags: DWORD,
    _cx: INT,
    _cy: INT,
) -> HANDLE {
    std::ptr::null_mut()
}

unsafe extern "win64" fn dispspec_get_friendly_class_name(
    _this: *mut ComObj<DisplaySpecInner>,
    object: LPCWSTR,
    buffer: LPWSTR,
    size: INT,
) -> HRESULT {
    if object.is_null() || buffer.is_null() || size <= 0 {
        return E_INVALIDARG;
    }
    let cls = read_wide_z(object, DEFAULT_MAX_STR_LEN);
    if cls.is_empty() {
        return E_INVALIDARG;
    }
    let friendly = friendly_class_name_for(&cls);
    let needed = friendly.encode_utf16().count() + 1;
    if (size as usize) < needed {
        std::ptr::write_unaligned(buffer, 0u16);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(buffer, size as usize, friendly);
    S_OK
}

unsafe extern "win64" fn dispspec_get_friendly_attribute_name(
    _this: *mut ComObj<DisplaySpecInner>,
    _object: LPCWSTR,
    name: LPCWSTR,
    buffer: LPWSTR,
    size: UINT,
) -> HRESULT {
    if name.is_null() || buffer.is_null() || size == 0 {
        return E_INVALIDARG;
    }
    let attr = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    if attr.is_empty() {
        return E_INVALIDARG;
    }
    let friendly = friendly_attribute_name_for(&attr);
    let needed = friendly.encode_utf16().count() + 1;
    if (size as usize) < needed {
        std::ptr::write_unaligned(buffer, 0u16);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(buffer, size as usize, friendly);
    S_OK
}

unsafe extern "win64" fn dispspec_is_class_container(
    _this: *mut ComObj<DisplaySpecInner>,
    object: LPCWSTR,
    _path: LPCWSTR,
    _flags: DWORD,
) -> BOOL {
    let Some(cls) = read_wide_z_opt(object, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    if is_container_class(&cls) {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn dispspec_get_class_creation_info(
    _this: *mut ComObj<DisplaySpecInner>,
    _object: LPCWSTR,
    info: *mut LPVOID,
) -> HRESULT {
    write_null_out(info);
    E_NOTIMPL
}

unsafe extern "win64" fn dispspec_enum_class_attributes(
    _this: *mut ComObj<DisplaySpecInner>,
    _object: LPCWSTR,
    _cb: *const c_void,
    _param: isize,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn dispspec_get_attribute_ads_type(
    _this: *mut ComObj<DisplaySpecInner>,
    name: LPCWSTR,
) -> u32 {
    let Some(attr) = read_wide_z_opt(name, DEFAULT_MAX_STR_LEN) else {
        return ADSTYPE_INVALID;
    };
    attribute_adstype_for(&attr)
}

fn dispspec_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dispspec_qi as *const () as usize,
            com_add_ref::<DisplaySpecInner> as *const () as usize,
            com_release::<DisplaySpecInner> as *const () as usize,
            dispspec_set_server as *const () as usize,
            dispspec_set_language_id as *const () as usize,
            dispspec_get_display_specifier as *const () as usize,
            dispspec_get_icon_location as *const () as usize,
            dispspec_get_icon as *const () as usize,
            dispspec_get_friendly_class_name as *const () as usize,
            dispspec_get_friendly_attribute_name as *const () as usize,
            dispspec_is_class_container as *const () as usize,
            dispspec_get_class_creation_info as *const () as usize,
            dispspec_enum_class_attributes as *const () as usize,
            dispspec_get_attribute_ads_type as *const () as usize,
        ]
    })
}

unsafe fn create_display_specifier(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        dispspec_vtbl(),
        DisplaySpecInner {
            state: Mutex::new(DisplaySpecState {
                server: None,
                user: None,
                lang_id: 0x0409,
                flags: 0,
            }),
        },
    );
    let hr = dispspec_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory + standard COM & UI exports
// ---------------------------------------------------------------------------

struct DsUiExtFactory;

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<DsUiExtFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<DsUiExtFactory>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_display_specifier(riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<DsUiExtFactory>, _lock: BOOL) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DsUiExtFactory> as *const () as usize,
            com_release::<DsUiExtFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    clsid: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let Some(c) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    if c != CLSID_DS_DISPLAY_SPECIFIER {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory = ComObj::new(cf_vtbl(), DsUiExtFactory);
    let hr = cf_qi(factory, iid, out);
    ComObj::release(factory);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllInstall(_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DsBrowseForContainerA(_info: LPVOID) -> INT {
    -1
}

pub unsafe extern "win64" fn DsBrowseForContainerW(_info: LPVOID) -> INT {
    -1
}

pub unsafe extern "win64" fn DsGetFriendlyClassName(
    object_class: LPCWSTR,
    buffer: LPWSTR,
    cch_buffer: UINT,
) -> HRESULT {
    if object_class.is_null() || buffer.is_null() || cch_buffer == 0 {
        return E_POINTER;
    }
    let cls = read_wide_z(object_class, DEFAULT_MAX_STR_LEN);
    let friendly = friendly_class_name_for(&cls);
    let needed = friendly.encode_utf16().count() + 1;
    if (cch_buffer as usize) < needed {
        std::ptr::write_unaligned(buffer, 0u16);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(buffer, cch_buffer as usize, friendly);
    S_OK
}

pub unsafe extern "win64" fn DsGetIcon(
    _flags: DWORD,
    _object_class: LPCWSTR,
    _cx: INT,
    _cy: INT,
) -> HANDLE {
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn display_specifier_and_friendly_names() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DS_DISPLAY_SPECIFIER, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let cf_obj = cf as *mut ComObj<DsUiExtFactory>;
            let mut ds_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf_obj,
                    std::ptr::null_mut(),
                    &IID_IDS_DISPLAY_SPECIFIER,
                    &mut ds_raw,
                ),
                S_OK
            );
            ComObj::release(cf_obj);

            let ds = ds_raw as *mut ComObj<DisplaySpecInner>;
            let srv = to_wide_z("dc01.corp");
            assert_eq!(
                dispspec_set_server(ds, srv.as_ptr(), std::ptr::null(), std::ptr::null(), 0),
                S_OK
            );
            assert_eq!(dispspec_set_language_id(ds, 0x0409), S_OK);

            // Friendly class name & container checks.
            let ou = to_wide_z("organizationalUnit");
            let mut buf = [0u16; 64];
            assert_eq!(
                dispspec_get_friendly_class_name(ds, ou.as_ptr(), buf.as_mut_ptr(), 64),
                S_OK
            );
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "Organizational Unit");
            assert_eq!(
                dispspec_is_class_container(ds, ou.as_ptr(), std::ptr::null(), 0),
                TRUE
            );

            let user = to_wide_z("user");
            assert_eq!(
                dispspec_is_class_container(ds, user.as_ptr(), std::ptr::null(), 0),
                FALSE
            );

            // Friendly attribute name & ADSTYPE lookup.
            let attr = to_wide_z("distinguishedName");
            assert_eq!(
                dispspec_get_friendly_attribute_name(
                    ds,
                    user.as_ptr(),
                    attr.as_ptr(),
                    buf.as_mut_ptr(),
                    64,
                ),
                S_OK
            );
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "Distinguished Name");
            assert_eq!(
                dispspec_get_attribute_ads_type(ds, attr.as_ptr()),
                ADSTYPE_DN_STRING
            );

            ComObj::release(ds);

            // Standalone C export DsGetFriendlyClassName.
            let comp = to_wide_z("computer");
            assert_eq!(DsGetFriendlyClassName(comp.as_ptr(), buf.as_mut_ptr(), 64), S_OK);
            assert_eq!(read_wide_z(buf.as_ptr(), 64), "Computer");
            assert_eq!(DsBrowseForContainerW(std::ptr::null_mut()), -1);
            assert!(DsGetIcon(0, comp.as_ptr(), 16, 16).is_null());
        }
    }
}
