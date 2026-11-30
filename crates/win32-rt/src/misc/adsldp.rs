// Ported from Wine 11.23 dlls/adsldp/ (LGPL-2.1-or-later)
//! `adsldp.dll`: Active Directory Services LDAP Provider COM server exposing
//! `CLSID_LDAP` (`IParseDisplayName`), `CLSID_LDAPNamespace` (`IADs`,
//! `IADsOpenDSObject`, `IDirectorySearch`, `IDirectoryObject`,
//! `IADsObjectOptions`), and `CLSID_ADSystemInfo` (`IADsADSystemInfo`), plus
//! Wine's RFC 4517 LDAP schema attribute parser and LDAP error mapper.

use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch, IID_IUnknown,
};
use crate::misc::activeds::{
    AdsValue, AllocADsStr, FreeADsMem, Variant, ADSTYPE_BOOLEAN, ADSTYPE_CASE_EXACT_STRING,
    ADSTYPE_CASE_IGNORE_STRING, ADSTYPE_DN_STRING, ADSTYPE_DN_WITH_BINARY, ADSTYPE_INTEGER,
    ADSTYPE_LARGE_INTEGER, ADSTYPE_NT_SECURITY_DESCRIPTOR, ADSTYPE_OCTET_STRING,
    ADSTYPE_PRINTABLE_STRING, ADSTYPE_UTC_TIME, E_ADS_BAD_PARAMETER, E_ADS_BAD_PATHNAME,
    E_ADS_COLUMN_NOT_SET, E_ADS_PROPERTY_NOT_FOUND, E_ADS_PROPERTY_NOT_SUPPORTED,
    IID_IADS_OPEN_DS_OBJECT, S_ADS_NOMORE_COLUMNS, S_ADS_NOMORE_ROWS,
};
use crate::misc::oleaut32::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement,
    SafeArrayUnaccessData, SysAllocStringLen, VariantClear, VariantInit,
};
use crate::misc::wldap32;
use crate::strings::{read_wide_z, read_wide_z_opt, DEFAULT_MAX_STR_LEN};
use crate::types::{
    err::*, BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, HRESULT,
    LCID, LONG, LPCWSTR, LPVOID, LPWSTR, S_FALSE, S_OK, UINT,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// GUIDs & constants (adsldp.idl / iads.idl / winerror.h)
// ---------------------------------------------------------------------------

pub const CLSID_LDAP: Guid = guid("228d9a81-c302-11cf-9aa4-00aa004a5691");
pub const CLSID_LDAP_NAMESPACE: Guid = guid("228d9a82-c302-11cf-9aa4-00aa004a5691");
pub const CLSID_AD_SYSTEM_INFO: Guid = guid("50b6327f-afd1-11d2-9cb9-0000f87a369e");

pub const IID_IPARSE_DISPLAY_NAME: Guid = guid("0000011a-0000-0000-c000-000000000046");
pub const IID_IADS: Guid = guid("fd8256d0-fd15-11ce-abc4-02608c9e7553");
pub const IID_IADS_OBJECT_OPTIONS: Guid = guid("46f14fda-232b-11d1-a808-00c04fd8d5a8");
pub const IID_IDIRECTORY_SEARCH: Guid = guid("109ba8ec-92f0-11d0-a790-00c04fd8d5a8");
pub const IID_IDIRECTORY_OBJECT: Guid = guid("e798de2c-22e4-11d0-84fe-00c04fd8d503");
pub const IID_IADS_AD_SYSTEM_INFO: Guid = guid("5bb11929-afd1-11d2-9cb9-0000f87a369e");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// Win32 directory / network error codes (winerror.h)
const ERROR_CANCELLED: DWORD = 1223;
const ERROR_CONNECTION_UNAVAIL: DWORD = 1201;
const ERROR_LOGON_FAILURE: DWORD = 1326;
const ERROR_NONE_MAPPED: DWORD = 1332;
const ERROR_CANT_ACCESS_DOMAIN_INFO: DWORD = 1351;
const ERROR_DS_NO_ATTRIBUTE_OR_VALUE: DWORD = 8202;
const ERROR_DS_INVALID_ATTRIBUTE_SYNTAX: DWORD = 8203;
const ERROR_DS_ATTRIBUTE_TYPE_UNDEFINED: DWORD = 8204;
const ERROR_DS_ATTRIBUTE_OR_VALUE_EXISTS: DWORD = 8205;
const ERROR_DS_BUSY: DWORD = 8206;
const ERROR_DS_UNAVAILABLE: DWORD = 8207;
const ERROR_DS_OBJ_CLASS_VIOLATION: DWORD = 8212;
const ERROR_DS_CANT_ON_NON_LEAF: DWORD = 8213;
const ERROR_DS_CANT_ON_RDN: DWORD = 8214;
const ERROR_DS_CANT_MOD_OBJ_CLASS: DWORD = 8215;
const ERROR_DS_OPERATIONS_ERROR: DWORD = 8224;
const ERROR_DS_PROTOCOL_ERROR: DWORD = 8225;
const ERROR_DS_TIMELIMIT_EXCEEDED: DWORD = 8226;
const ERROR_DS_SIZELIMIT_EXCEEDED: DWORD = 8227;
const ERROR_DS_ADMIN_LIMIT_EXCEEDED: DWORD = 8228;
const ERROR_DS_COMPARE_FALSE: DWORD = 8229;
const ERROR_DS_COMPARE_TRUE: DWORD = 8230;
const ERROR_DS_AUTH_METHOD_NOT_SUPPORTED: DWORD = 8231;
const ERROR_DS_STRONG_AUTH_REQUIRED: DWORD = 8232;
const ERROR_DS_INAPPROPRIATE_AUTH: DWORD = 8233;
const ERROR_DS_AUTH_UNKNOWN: DWORD = 8234;
const ERROR_DS_REFERRAL: DWORD = 8235;
const ERROR_DS_UNAVAILABLE_CRIT_EXTENSION: DWORD = 8236;
const ERROR_DS_CONFIDENTIALITY_REQUIRED: DWORD = 8237;
const ERROR_DS_INAPPROPRIATE_MATCHING: DWORD = 8238;
const ERROR_DS_CONSTRAINT_VIOLATION: DWORD = 8239;
const ERROR_DS_NO_SUCH_OBJECT: DWORD = 8240;
const ERROR_DS_ALIAS_PROBLEM: DWORD = 8241;
const ERROR_DS_INVALID_DN_SYNTAX: DWORD = 8242;
const ERROR_DS_IS_LEAF: DWORD = 8243;
const ERROR_DS_ALIAS_DEREF_PROBLEM: DWORD = 8244;
const ERROR_DS_UNWILLING_TO_PERFORM: DWORD = 8245;
const ERROR_DS_LOOP_DETECT: DWORD = 8246;
const ERROR_DS_NAMING_VIOLATION: DWORD = 8247;
const ERROR_DS_OBJECT_RESULTS_TOO_LARGE: DWORD = 8248;
const ERROR_DS_AFFECTS_MULTIPLE_DSAS: DWORD = 8249;
const ERROR_DS_SERVER_DOWN: DWORD = 8250;
const ERROR_DS_LOCAL_ERROR: DWORD = 8251;
const ERROR_DS_ENCODING_ERROR: DWORD = 8252;
const ERROR_DS_DECODING_ERROR: DWORD = 8253;
const ERROR_DS_FILTER_UNKNOWN: DWORD = 8254;
const ERROR_DS_PARAM_ERROR: DWORD = 8255;
const ERROR_DS_NOT_SUPPORTED: DWORD = 8256;
const ERROR_DS_NO_RESULTS_RETURNED: DWORD = 8257;
const ERROR_DS_CONTROL_NOT_FOUND: DWORD = 8258;
const ERROR_DS_CLIENT_LOOP: DWORD = 8259;
const ERROR_DS_REFERRAL_LIMIT_EXCEEDED: DWORD = 8260;
const ERROR_DS_SORT_CONTROL_MISSING: DWORD = 8261;
const ERROR_DS_OFFSET_RANGE_ERROR: DWORD = 8262;
const ERROR_DS_INSUFF_ACCESS_RIGHTS: DWORD = 8344;

// ADS_SEARCHPREF_ENUM / ADS_STATUSENUM / ADS_SCOPEENUM / ADS_OPTION_ENUM
const ADS_SEARCHPREF_SIZE_LIMIT: u32 = 2;
const ADS_SEARCHPREF_ATTRIBTYPES_ONLY: u32 = 4;
const ADS_SEARCHPREF_SEARCH_SCOPE: u32 = 5;
const ADS_SEARCHPREF_PAGESIZE: u32 = 7;
const ADS_SEARCHPREF_CHASE_REFERRALS: u32 = 9;
const ADS_SEARCHPREF_CACHE_RESULTS: u32 = 11;
const ADS_SEARCHPREF_TOMBSTONE: u32 = 13;
const ADS_SEARCHPREF_SECURITY_MASK: u32 = 16;

const ADS_STATUS_S_OK: u32 = 0;
const ADS_STATUS_INVALID_SEARCHPREF: u32 = 1;
const ADS_STATUS_INVALID_SEARCHPREFVALUE: u32 = 2;

const ADS_SCOPE_BASE: u32 = 0;
const ADS_SCOPE_ONELEVEL: u32 = 1;
const ADS_SCOPE_SUBTREE: u32 = 2;

const ADS_OPTION_SERVERNAME: LONG = 0;
const ADS_OPTION_REFERRALS: LONG = 1;
const ADS_OPTION_ACCUMULATIVE_MODIFICATION: LONG = 8;

const ADS_CHASE_REFERRALS_ALWAYS: i32 = 0x60;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UI1: u16 = 17;
const VT_I8: u16 = 20;
const VT_ARRAY: u16 = 0x2000;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AdsSearchPrefInfo {
    pub dw_search_pref: u32,
    pub _pad0: u32,
    pub v_value: AdsValue,
    pub dw_status: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<AdsSearchPrefInfo>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AdsSearchColumn {
    pub psz_attr_name: LPWSTR,
    pub dw_ads_type: u32,
    pub _pad0: u32,
    pub p_ads_values: *mut AdsValue,
    pub dw_num_values: DWORD,
    pub _pad1: u32,
    pub h_reserved: LPVOID,
}
const _: () = assert!(std::mem::size_of::<AdsSearchColumn>() == 40);

// ---------------------------------------------------------------------------
// LDAP error code mapper (ported from Wine dlls/adsldp/ldap.c)
// ---------------------------------------------------------------------------

pub fn map_ldap_error(err: DWORD) -> DWORD {
    match err {
        0x00 => ERROR_SUCCESS,
        0x01 => ERROR_DS_OPERATIONS_ERROR,
        0x02 => ERROR_DS_PROTOCOL_ERROR,
        0x03 => ERROR_DS_TIMELIMIT_EXCEEDED,
        0x04 => ERROR_DS_SIZELIMIT_EXCEEDED,
        0x05 => ERROR_DS_COMPARE_FALSE,
        0x06 => ERROR_DS_COMPARE_TRUE,
        0x07 => ERROR_DS_AUTH_METHOD_NOT_SUPPORTED,
        0x08 => ERROR_DS_STRONG_AUTH_REQUIRED,
        0x09 | 0x0A => ERROR_DS_REFERRAL,
        0x0B => ERROR_DS_ADMIN_LIMIT_EXCEEDED,
        0x0C => ERROR_DS_UNAVAILABLE_CRIT_EXTENSION,
        0x0D => ERROR_DS_CONFIDENTIALITY_REQUIRED,
        0x10 => ERROR_DS_NO_ATTRIBUTE_OR_VALUE,
        0x11 => ERROR_DS_ATTRIBUTE_TYPE_UNDEFINED,
        0x12 => ERROR_DS_INAPPROPRIATE_MATCHING,
        0x13 => ERROR_DS_CONSTRAINT_VIOLATION,
        0x14 => ERROR_DS_ATTRIBUTE_OR_VALUE_EXISTS,
        0x15 => ERROR_DS_INVALID_ATTRIBUTE_SYNTAX,
        0x20 => ERROR_DS_NO_SUCH_OBJECT,
        0x21 => ERROR_DS_ALIAS_PROBLEM,
        0x22 => ERROR_DS_INVALID_DN_SYNTAX,
        0x23 => ERROR_DS_IS_LEAF,
        0x24 => ERROR_DS_ALIAS_DEREF_PROBLEM,
        0x30 => ERROR_DS_INAPPROPRIATE_AUTH,
        0x31 => ERROR_LOGON_FAILURE,
        0x32 => ERROR_DS_INSUFF_ACCESS_RIGHTS,
        0x33 => ERROR_DS_BUSY,
        0x34 => ERROR_DS_UNAVAILABLE,
        0x35 => ERROR_DS_UNWILLING_TO_PERFORM,
        0x36 => ERROR_DS_LOOP_DETECT,
        0x3C => ERROR_DS_SORT_CONTROL_MISSING,
        0x3D => ERROR_DS_OFFSET_RANGE_ERROR,
        0x40 => ERROR_DS_NAMING_VIOLATION,
        0x41 => ERROR_DS_OBJ_CLASS_VIOLATION,
        0x42 => ERROR_DS_CANT_ON_NON_LEAF,
        0x43 => ERROR_DS_CANT_ON_RDN,
        0x44 => ERROR_ALREADY_EXISTS,
        0x45 => ERROR_DS_CANT_MOD_OBJ_CLASS,
        0x46 => ERROR_DS_OBJECT_RESULTS_TOO_LARGE,
        0x47 => ERROR_DS_AFFECTS_MULTIPLE_DSAS,
        0x51 => ERROR_DS_SERVER_DOWN,
        0x52 => ERROR_DS_LOCAL_ERROR,
        0x53 => ERROR_DS_ENCODING_ERROR,
        0x54 => ERROR_DS_DECODING_ERROR,
        0x55 => ERROR_TIMEOUT,
        0x56 => ERROR_DS_AUTH_UNKNOWN,
        0x57 => ERROR_DS_FILTER_UNKNOWN,
        0x58 => ERROR_CANCELLED,
        0x59 => ERROR_DS_PARAM_ERROR,
        0x5A => ERROR_NOT_ENOUGH_MEMORY,
        0x5B => ERROR_CONNECTION_UNAVAIL,
        0x5C => ERROR_DS_NOT_SUPPORTED,
        0x5D => ERROR_DS_CONTROL_NOT_FOUND,
        0x5E => ERROR_DS_NO_RESULTS_RETURNED,
        0x5F => ERROR_MORE_DATA,
        0x60 => ERROR_DS_CLIENT_LOOP,
        0x61 => ERROR_DS_REFERRAL_LIMIT_EXCEEDED,
        other => other,
    }
}

// ---------------------------------------------------------------------------
// RFC 4517 schema parser (ported from Wine dlls/adsldp/schema.c)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeTypeDef {
    pub oid: String,
    pub names: Vec<String>,
    pub syntax: Option<String>,
    pub single_value: bool,
}

pub fn parse_attribute_type(input: &str) -> Option<AttributeTypeDef> {
    let s = input.trim();
    let inner = s.strip_prefix('(')?.strip_suffix(')')?.trim();
    let mut rest = inner;

    let oid = next_word_or_quoted(&mut rest)?;
    let mut names = Vec::new();
    let mut syntax = None;
    let mut single_value = false;

    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let kw_end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let kw = rest.get(..kw_end).unwrap_or("");
        rest = rest.get(kw_end..).unwrap_or("").trim_start();

        if kw.eq_ignore_ascii_case("NAME") {
            if let Some(after_lparen) = rest.strip_prefix('(') {
                let close = after_lparen.find(')')?;
                let mut list = after_lparen.get(..close).unwrap_or("").trim();
                while !list.is_empty() {
                    if let Some(n) = next_word_or_quoted(&mut list) {
                        names.push(n);
                    } else {
                        break;
                    }
                    list = list.trim_start();
                }
                rest = after_lparen.get(close + 1..).unwrap_or("");
            } else if let Some(n) = next_word_or_quoted(&mut rest) {
                names.push(n);
            }
        } else if kw.eq_ignore_ascii_case("SYNTAX") {
            syntax = next_word_or_quoted(&mut rest);
        } else if kw.eq_ignore_ascii_case("SINGLE-VALUE") {
            single_value = true;
        } else if kw.eq_ignore_ascii_case("NO-USER-MODIFICATION")
            || kw.eq_ignore_ascii_case("OBSOLETE")
            || kw.eq_ignore_ascii_case("COLLECTIVE")
        {
            // Flag without argument.
        } else {
            // Skip one argument token (quoted or bare word).
            let _ = next_word_or_quoted(&mut rest);
        }
    }

    Some(AttributeTypeDef {
        oid,
        names,
        syntax,
        single_value,
    })
}

fn next_word_or_quoted(rest: &mut &str) -> Option<String> {
    let s = rest.trim_start();
    if s.is_empty() {
        return None;
    }
    if let Some(after_q) = s.strip_prefix('\'') {
        let end = after_q.find('\'')?;
        let val = after_q.get(..end).unwrap_or("").to_string();
        *rest = after_q.get(end + 1..).unwrap_or("");
        Some(val)
    } else {
        let end = s
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(s.len());
        let val = s.get(..end).unwrap_or("").to_string();
        *rest = s.get(end..).unwrap_or("");
        Some(val)
    }
}

pub fn syntax_oid_to_adstype(oid: &str) -> u32 {
    // Strip optional `{len}` suffix in RFC 4517 syntax OIDs (e.g. "1.3.6.1.4.1.1466.115.121.1.15{64}").
    let base = oid.split('{').next().unwrap_or(oid);
    match base {
        "1.3.6.1.4.1.1466.115.121.1.7" => ADSTYPE_BOOLEAN,
        "1.3.6.1.4.1.1466.115.121.1.12" => ADSTYPE_DN_STRING,
        "1.3.6.1.4.1.1466.115.121.1.15"
        | "1.3.6.1.4.1.1466.115.121.1.26"
        | "1.3.6.1.4.1.1466.115.121.1.38" => ADSTYPE_CASE_IGNORE_STRING,
        "1.3.6.1.4.1.1466.115.121.1.24" => ADSTYPE_UTC_TIME,
        "1.3.6.1.4.1.1466.115.121.1.27" => ADSTYPE_INTEGER,
        "1.3.6.1.4.1.1466.115.121.1.40" => ADSTYPE_OCTET_STRING,
        "1.2.840.113556.1.4.903" => ADSTYPE_DN_WITH_BINARY,
        "1.2.840.113556.1.4.906" => ADSTYPE_LARGE_INTEGER,
        "1.2.840.113556.1.4.907" => ADSTYPE_NT_SECURITY_DESCRIPTOR,
        _ => ADSTYPE_CASE_IGNORE_STRING,
    }
}

pub fn get_schema_type(name: &str, defs: &[AttributeTypeDef]) -> u32 {
    for def in defs {
        if def.names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            if let Some(syn) = def.syntax.as_deref() {
                return syntax_oid_to_adstype(syn);
            }
            return ADSTYPE_CASE_IGNORE_STRING;
        }
    }
    ADSTYPE_CASE_IGNORE_STRING
}

// ---------------------------------------------------------------------------
// LDAP URL parser (ported from Wine dlls/adsldp/adsldp.c parse_path)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLdapPath {
    pub host: Option<String>,
    pub port: u32,
    pub object: Option<String>,
}

pub fn parse_ldap_path(path: &str) -> Result<ParsedLdapPath, HRESULT> {
    let Some(prefix) = path.get(..5) else {
        return Err(E_ADS_BAD_PATHNAME);
    };
    if !prefix.eq_ignore_ascii_case("LDAP:") {
        return Err(E_ADS_BAD_PATHNAME);
    }
    let rest = path.get(5..).unwrap_or("");
    if rest.is_empty() {
        return Ok(ParsedLdapPath {
            host: None,
            port: 0,
            object: None,
        });
    }
    let Some(after) = rest.strip_prefix("//") else {
        return Err(E_ADS_BAD_PATHNAME);
    };
    if after.is_empty() {
        return Err(E_ADS_BAD_PATHNAME);
    }
    let (host_port, obj_opt) = match after.split_once('/') {
        None => (after, None),
        Some((hp, obj)) => {
            if obj.is_empty() {
                return Err(E_ADS_BAD_PATHNAME);
            }
            (hp, Some(obj.to_string()))
        }
    };
    if host_port.is_empty() {
        return Err(E_ADS_BAD_PATHNAME);
    }
    let (host, port) = match host_port.split_once(':') {
        None => (host_port.to_string(), 0u32),
        Some((h, p_str)) => {
            if h.is_empty() || p_str.is_empty() {
                return Err(E_ADS_BAD_PATHNAME);
            }
            let p = p_str.parse::<u32>().map_err(|_| E_ADS_BAD_PATHNAME)?;
            (h.to_string(), p)
        }
    };
    Ok(ParsedLdapPath {
        host: Some(host),
        port,
        object: obj_opt,
    })
}

unsafe fn bstr_from_str(s: &str) -> LPWSTR {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.is_empty() {
        SysAllocStringLen(std::ptr::null(), 0)
    } else {
        SysAllocStringLen(units.as_ptr(), units.len() as u32)
    }
}

// ---------------------------------------------------------------------------
// Shared stub IDispatch slots (Wine returns E_NOTIMPL for IDispatch methods)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn disp_get_type_info_count(_this: *mut c_void, count: *mut UINT) -> HRESULT {
    if !count.is_null() {
        std::ptr::write_unaligned(count, 0);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_type_info(
    _this: *mut c_void,
    _idx: UINT,
    _lcid: LCID,
    info: *mut *mut c_void,
) -> HRESULT {
    write_null_out(info);
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_ids_of_names(
    _this: *mut c_void,
    _riid: *const Guid,
    _names: *const LPWSTR,
    _count: UINT,
    _lcid: LCID,
    _dispids: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn disp_invoke(
    _this: *mut c_void,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut Variant,
    _excep: *mut c_void,
    _argerr: *mut UINT,
) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// CLSID_ADSystemInfo -> IADsADSystemInfo (20-slot vtable)
// ---------------------------------------------------------------------------

struct AdSysInfoInner;

unsafe extern "win64" fn sysinfo_qi(
    this: *mut ComObj<AdSysInfoInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IADS_AD_SYSTEM_INFO])
}

unsafe extern "win64" fn sysinfo_get_user_name(
    _this: *mut ComObj<AdSysInfoInner>,
    retval: *mut LPWSTR,
) -> HRESULT {
    if retval.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(retval, std::ptr::null_mut());
    hresult_from_win32(ERROR_NONE_MAPPED)
}

unsafe extern "win64" fn sysinfo_get_computer_name(
    _this: *mut ComObj<AdSysInfoInner>,
    retval: *mut LPWSTR,
) -> HRESULT {
    if retval.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(retval, std::ptr::null_mut());
    hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
}

unsafe extern "win64" fn sysinfo_domain_bstr(
    _this: *mut ComObj<AdSysInfoInner>,
    retval: *mut LPWSTR,
) -> HRESULT {
    if retval.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(retval, std::ptr::null_mut());
    hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
}

unsafe extern "win64" fn sysinfo_get_is_native_mode(
    _this: *mut ComObj<AdSysInfoInner>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(retval, 0);
    hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
}

unsafe extern "win64" fn sysinfo_get_dc_site_name(
    _this: *mut ComObj<AdSysInfoInner>,
    _server: LPWSTR,
    retval: *mut LPWSTR,
) -> HRESULT {
    if retval.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(retval, std::ptr::null_mut());
    hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
}

unsafe extern "win64" fn sysinfo_refresh_schema_cache(_this: *mut ComObj<AdSysInfoInner>) -> HRESULT {
    hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
}

unsafe extern "win64" fn sysinfo_get_trees(
    _this: *mut ComObj<AdSysInfoInner>,
    retval: *mut Variant,
) -> HRESULT {
    if retval.is_null() {
        return E_INVALIDARG;
    }
    VariantInit(retval as *mut u8);
    hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
}

fn sysinfo_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sysinfo_qi as *const () as usize,
            com_add_ref::<AdSysInfoInner> as *const () as usize,
            com_release::<AdSysInfoInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            sysinfo_get_user_name as *const () as usize,
            sysinfo_get_computer_name as *const () as usize,
            sysinfo_domain_bstr as *const () as usize, // get_SiteName
            sysinfo_domain_bstr as *const () as usize, // get_DomainShortName
            sysinfo_domain_bstr as *const () as usize, // get_DomainDNSName
            sysinfo_domain_bstr as *const () as usize, // get_ForestDNSName
            sysinfo_domain_bstr as *const () as usize, // get_PDCRoleOwner
            sysinfo_domain_bstr as *const () as usize, // get_SchemaRoleOwner
            sysinfo_get_is_native_mode as *const () as usize,
            sysinfo_domain_bstr as *const () as usize, // GetAnyDCName
            sysinfo_get_dc_site_name as *const () as usize,
            sysinfo_refresh_schema_cache as *const () as usize,
            sysinfo_get_trees as *const () as usize,
        ]
    })
}

unsafe fn create_ad_sysinfo(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(sysinfo_vtbl(), AdSysInfoInner);
    let hr = sysinfo_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_LDAPNamespace -> multi-interface COM object
//   (IADs + IADsOpenDSObject + IDirectorySearch + IDirectoryObject + IADsObjectOptions)
// ---------------------------------------------------------------------------

struct CachedAttr {
    name: String,
    ads_type: u32,
    values: Vec<String>,
}

struct LdapSearchPrefs {
    scope: u32,
    pagesize: i32,
    size_limit: i32,
    cache_results: bool,
    attribtypes_only: bool,
    tombstone: bool,
    referrals: i32,
}

struct LdapNsState {
    ld: usize,
    host: Option<String>,
    object: Option<String>,
    schema_class: Option<String>,
    port: u32,
    attrs: Vec<CachedAttr>,
    schema_defs: Vec<AttributeTypeDef>,
    search: LdapSearchPrefs,
}

impl Drop for LdapNsState {
    fn drop(&mut self) {
        if self.ld != 0 {
            unsafe {
                wldap32::ldap_unbind_s(self.ld);
            }
            self.ld = 0;
        }
    }
}

/// Multi-vtable COM object layout with canonical `IUnknown` at offset 0 (`vtbl_iads`).
#[repr(C)]
struct LdapNamespaceObj {
    vtbl_iads: *const usize,
    vtbl_open: *const usize,
    vtbl_search: *const usize,
    vtbl_dirobj: *const usize,
    vtbl_options: *const usize,
    refs: AtomicU32,
    state: Mutex<LdapNsState>,
}

impl LdapNamespaceObj {
    unsafe fn from_open(iface: *mut c_void) -> *mut Self {
        if iface.is_null() {
            return std::ptr::null_mut();
        }
        (iface as *mut u8).sub(std::mem::offset_of!(Self, vtbl_open)) as *mut Self
    }
    unsafe fn from_search(iface: *mut c_void) -> *mut Self {
        if iface.is_null() {
            return std::ptr::null_mut();
        }
        (iface as *mut u8).sub(std::mem::offset_of!(Self, vtbl_search)) as *mut Self
    }
    unsafe fn from_dirobj(iface: *mut c_void) -> *mut Self {
        if iface.is_null() {
            return std::ptr::null_mut();
        }
        (iface as *mut u8).sub(std::mem::offset_of!(Self, vtbl_dirobj)) as *mut Self
    }
    unsafe fn from_options(iface: *mut c_void) -> *mut Self {
        if iface.is_null() {
            return std::ptr::null_mut();
        }
        (iface as *mut u8).sub(std::mem::offset_of!(Self, vtbl_options)) as *mut Self
    }

    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe fn query_interface(this: *mut Self, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
        if !out.is_null() {
            write_null_out(out);
        }
        if this.is_null() || riid.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_INVALIDARG;
        };
        if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IADS {
            Self::add_ref(this);
            std::ptr::write_unaligned(out, &mut (*this).vtbl_iads as *mut *const usize as *mut c_void);
            return S_OK;
        }
        if iid == IID_IADS_OPEN_DS_OBJECT {
            Self::add_ref(this);
            std::ptr::write_unaligned(out, &mut (*this).vtbl_open as *mut *const usize as *mut c_void);
            return S_OK;
        }
        if iid == IID_IDIRECTORY_OBJECT {
            Self::add_ref(this);
            std::ptr::write_unaligned(out, &mut (*this).vtbl_dirobj as *mut *const usize as *mut c_void);
            return S_OK;
        }
        if iid == IID_IDIRECTORY_SEARCH {
            let allow = {
                let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                st.ld != 0
                    && !st
                        .object
                        .as_deref()
                        .is_some_and(|o| o.eq_ignore_ascii_case("rootDSE"))
            };
            if !allow {
                return E_NOINTERFACE;
            }
            Self::add_ref(this);
            std::ptr::write_unaligned(out, &mut (*this).vtbl_search as *mut *const usize as *mut c_void);
            return S_OK;
        }
        if iid == IID_IADS_OBJECT_OPTIONS {
            let allow = {
                let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                st.ld != 0
                    && st
                        .object
                        .as_deref()
                        .is_none_or(|o| o.eq_ignore_ascii_case("rootDSE"))
            };
            if !allow {
                return E_NOINTERFACE;
            }
            Self::add_ref(this);
            std::ptr::write_unaligned(out, &mut (*this).vtbl_options as *mut *const usize as *mut c_void);
            return S_OK;
        }
        E_NOINTERFACE
    }
}

// IADs methods
unsafe extern "win64" fn ldapns_qi(this: *mut LdapNamespaceObj, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    LdapNamespaceObj::query_interface(this, riid, out)
}
unsafe extern "win64" fn ldapns_add_ref(this: *mut LdapNamespaceObj) -> u32 {
    LdapNamespaceObj::add_ref(this)
}
unsafe extern "win64" fn ldapns_release(this: *mut LdapNamespaceObj) -> u32 {
    LdapNamespaceObj::release(this)
}

unsafe extern "win64" fn ldapns_get_name(this: *mut LdapNamespaceObj, retval: *mut LPWSTR) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_INVALIDARG;
    }
    let name = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match &st.object {
            Some(obj) => obj.split(',').next().unwrap_or(obj).to_string(),
            None => "LDAP:".to_string(),
        }
    };
    let b = bstr_from_str(&name);
    std::ptr::write_unaligned(retval, b);
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn ldapns_get_class(this: *mut LdapNamespaceObj, retval: *mut LPWSTR) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_INVALIDARG;
    }
    let cls = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.schema_class
            .clone()
            .unwrap_or_else(|| if st.object.is_none() { "Namespace".to_string() } else { "Top".to_string() })
    };
    let b = bstr_from_str(&cls);
    std::ptr::write_unaligned(retval, b);
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn ldapns_get_guid(_this: *mut LdapNamespaceObj, retval: *mut LPWSTR) -> HRESULT {
    if !retval.is_null() {
        std::ptr::write_unaligned(retval, std::ptr::null_mut());
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ldapns_get_adspath(this: *mut LdapNamespaceObj, retval: *mut LPWSTR) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_INVALIDARG;
    }
    let path = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let host_with_port = st.host.as_ref().map(|h| {
            if st.port != 0 && st.port != 389 {
                format!("{h}:{}", st.port)
            } else {
                h.clone()
            }
        });
        match (host_with_port, &st.object) {
            (None, None) => "LDAP:".to_string(),
            (Some(h), None) => format!("LDAP://{h}"),
            (None, Some(o)) => format!("LDAP://{o}"),
            (Some(h), Some(o)) => format!("LDAP://{h}/{o}"),
        }
    };
    let b = bstr_from_str(&path);
    std::ptr::write_unaligned(retval, b);
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn ldapns_get_parent(this: *mut LdapNamespaceObj, retval: *mut LPWSTR) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_INVALIDARG;
    }
    let parent = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match (&st.host, &st.object) {
            (_, None) => "ADs:".to_string(),
            (Some(h), Some(o)) => match o.split_once(',') {
                Some((_, p)) => format!("LDAP://{h}/{p}"),
                None => format!("LDAP://{h}"),
            },
            (None, Some(o)) => match o.split_once(',') {
                Some((_, p)) => format!("LDAP://{p}"),
                None => "LDAP:".to_string(),
            },
        }
    };
    let b = bstr_from_str(&parent);
    std::ptr::write_unaligned(retval, b);
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn ldapns_get_schema(this: *mut LdapNamespaceObj, retval: *mut LPWSTR) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_INVALIDARG;
    }
    let cls = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.schema_class.clone()
    };
    let Some(schema) = cls else {
        return E_ADS_PROPERTY_NOT_SUPPORTED;
    };
    let full = format!("LDAP://schema/{schema}");
    let b = bstr_from_str(&full);
    std::ptr::write_unaligned(retval, b);
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn ldapns_get_info(this: *mut LdapNamespaceObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ld = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ld;
    if ld == 0 {
        return E_NOTIMPL;
    }
    S_OK
}

unsafe extern "win64" fn ldapns_set_info(_this: *mut LdapNamespaceObj) -> HRESULT {
    E_NOTIMPL
}

unsafe fn attr_to_variant(attr: &CachedAttr, force_array: bool, out: *mut Variant) -> HRESULT {
    VariantInit(out as *mut u8);
    if attr.values.is_empty() {
        std::ptr::write_unaligned(
            out,
            Variant {
                vt: VT_BSTR,
                ..Variant::default()
            },
        );
        return S_OK;
    }
    if !force_array && attr.values.len() == 1 {
        let v = &attr.values[0];
        let var = match attr.ads_type {
            ADSTYPE_BOOLEAN => Variant {
                vt: VT_BOOL,
                val1: if v.eq_ignore_ascii_case("TRUE") { 0xFFFF } else { 0 },
                ..Variant::default()
            },
            ADSTYPE_INTEGER => Variant {
                vt: VT_I4,
                val1: v.parse::<i32>().unwrap_or(0) as u32 as u64,
                ..Variant::default()
            },
            ADSTYPE_LARGE_INTEGER => Variant {
                vt: VT_I8,
                val1: v.parse::<i64>().unwrap_or(0) as u64,
                ..Variant::default()
            },
            ADSTYPE_OCTET_STRING | ADSTYPE_NT_SECURITY_DESCRIPTOR => {
                let bytes = v.as_bytes();
                let sa = SafeArrayCreateVector(VT_UI1, 0, bytes.len() as u32);
                if sa.is_null() {
                    return E_OUTOFMEMORY;
                }
                if !bytes.is_empty() {
                    let mut data: *mut c_void = std::ptr::null_mut();
                    let hr = SafeArrayAccessData(sa, &mut data);
                    if hr != S_OK {
                        SafeArrayDestroy(sa);
                        return hr;
                    }
                    if !data.is_null() {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data as *mut u8, bytes.len());
                    }
                    SafeArrayUnaccessData(sa);
                }
                Variant {
                    vt: VT_ARRAY | VT_UI1,
                    val1: sa as usize as u64,
                    ..Variant::default()
                }
            }
            _ => {
                let b = bstr_from_str(v);
                if b.is_null() {
                    return E_OUTOFMEMORY;
                }
                Variant {
                    vt: VT_BSTR,
                    val1: b as usize as u64,
                    ..Variant::default()
                }
            }
        };
        std::ptr::write_unaligned(out, var);
        return S_OK;
    }
    let sa = SafeArrayCreateVector(VT_VARIANT, 0, attr.values.len() as u32);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, val) in attr.values.iter().enumerate() {
        let b = bstr_from_str(val);
        let mut item = Variant {
            vt: VT_BSTR,
            val1: b as usize as u64,
            ..Variant::default()
        };
        let i = idx as i32;
        let hr = SafeArrayPutElement(sa, &i, &item as *const Variant as *const c_void);
        VariantClear(&mut item as *mut Variant as *mut u8);
        if hr != S_OK {
            SafeArrayDestroy(sa);
            return hr;
        }
    }
    std::ptr::write_unaligned(
        out,
        Variant {
            vt: VT_ARRAY | VT_VARIANT,
            val1: sa as usize as u64,
            ..Variant::default()
        },
    );
    S_OK
}

unsafe extern "win64" fn ldapns_get(
    this: *mut LdapNamespaceObj,
    name: LPWSTR,
    prop: *mut Variant,
) -> HRESULT {
    if this.is_null() || name.is_null() || prop.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let found = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.attrs
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(&key))
            .map(|a| CachedAttr {
                name: a.name.clone(),
                ads_type: a.ads_type,
                values: a.values.clone(),
            })
    };
    match found {
        Some(a) => attr_to_variant(&a, false, prop),
        None => E_ADS_PROPERTY_NOT_FOUND,
    }
}

unsafe extern "win64" fn ldapns_put(
    _this: *mut LdapNamespaceObj,
    _name: LPWSTR,
    _prop: *const Variant,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ldapns_get_ex(
    this: *mut LdapNamespaceObj,
    name: LPWSTR,
    prop: *mut Variant,
) -> HRESULT {
    if this.is_null() || name.is_null() || prop.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let found = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.attrs
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(&key))
            .map(|a| CachedAttr {
                name: a.name.clone(),
                ads_type: a.ads_type,
                values: a.values.clone(),
            })
    };
    match found {
        Some(a) => attr_to_variant(&a, true, prop),
        None => E_ADS_PROPERTY_NOT_FOUND,
    }
}

unsafe extern "win64" fn ldapns_put_ex(
    _this: *mut LdapNamespaceObj,
    _code: LONG,
    _name: LPWSTR,
    _prop: *const Variant,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ldapns_get_info_ex(
    this: *mut LdapNamespaceObj,
    prop: *const Variant,
    _reserved: LONG,
) -> HRESULT {
    if this.is_null() || prop.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let ld = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ld;
    if ld == 0 {
        return E_NOTIMPL;
    }
    let v = std::ptr::read_unaligned(prop);
    if v.vt != (VT_ARRAY | VT_VARIANT) {
        return E_ADS_BAD_PARAMETER;
    }
    S_OK
}

// IADsOpenDSObject methods
unsafe extern "win64" fn openobj_qi(iface: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    LdapNamespaceObj::query_interface(LdapNamespaceObj::from_open(iface), riid, out)
}
unsafe extern "win64" fn openobj_add_ref(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::add_ref(LdapNamespaceObj::from_open(iface))
}
unsafe extern "win64" fn openobj_release(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::release(LdapNamespaceObj::from_open(iface))
}

unsafe fn bind_ldap_host(
    host: Option<&str>,
    port: u32,
    user: Option<&str>,
    password: Option<&str>,
) -> Result<usize, HRESULT> {
    let Some(h) = host else {
        return Err(hresult_from_win32(ERROR_DS_SERVER_DOWN));
    };
    let c_host = CString::new(h).map_err(|_| E_ADS_BAD_PATHNAME)?;
    let ld = wldap32::ldap_initA(c_host.as_ptr() as *const u8, if port == 0 { 389 } else { port });
    if ld == 0 {
        return Err(hresult_from_win32(ERROR_DS_SERVER_DOWN));
    }
    let mut ver: i32 = 3;
    let _ = wldap32::ldap_set_optionA(ld, 0x0011, &mut ver as *mut i32 as *const c_void);
    let c_user = user.and_then(|u| CString::new(u).ok());
    let c_pass = password.and_then(|p| CString::new(p).ok());
    let err = wldap32::ldap_simple_bind_sA(
        ld,
        c_user.as_ref().map_or(std::ptr::null(), |c| c.as_ptr() as *const u8),
        c_pass.as_ref().map_or(std::ptr::null(), |c| c.as_ptr() as *const u8),
    );
    if err != 0 {
        wldap32::ldap_unbind_s(ld);
        return Err(hresult_from_win32(map_ldap_error(err)));
    }
    Ok(ld)
}

unsafe extern "win64" fn openobj_open_ds_object(
    _iface: *mut c_void,
    path: LPWSTR,
    user: LPWSTR,
    password: LPWSTR,
    flags: LONG,
    obj: *mut *mut c_void,
) -> HRESULT {
    open_ldap_object(path, user, password, flags, &IID_IDispatch, obj)
}

/// Shared entry point called by both `IADsOpenDSObject::OpenDSObject` and `activeds::ADsOpenObject`.
pub(crate) unsafe fn open_ldap_object(
    path: LPCWSTR,
    user: LPCWSTR,
    password: LPCWSTR,
    _flags: LONG,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if path.is_null() || riid.is_null() || obj.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(obj);
    let path_str = read_wide_z(path, DEFAULT_MAX_STR_LEN);
    let parsed = match parse_ldap_path(&path_str) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let mut host = parsed.host;
    let port = parsed.port;
    let mut object = parsed.object;
    let mut ld: usize = 0;

    if let Some(ref h) = host {
        if h.eq_ignore_ascii_case("rootDSE") {
            if object.is_some() {
                return E_ADS_BAD_PATHNAME;
            }
            object = host.take();
        }
        let user_opt = read_wide_z_opt(user, DEFAULT_MAX_STR_LEN);
        let pass_opt = read_wide_z_opt(password, DEFAULT_MAX_STR_LEN);
        match bind_ldap_host(host.as_deref(), port, user_opt.as_deref(), pass_opt.as_deref()) {
            Ok(conn) => ld = conn,
            Err(hr) => {
                if host.is_some() && hr == hresult_from_win32(ERROR_DS_SERVER_DOWN) && object.is_some() {
                    // Virtual LDAP object fallback matching Wine adsldp.c lines 1247-1253.
                    host = None;
                    object = path_str.get(7..).map(str::to_string);
                } else {
                    return hr;
                }
            }
        }
    }

    let ns = new_ldap_namespace_obj(ld, host, object, port);
    let hr = LdapNamespaceObj::query_interface(ns, riid, obj);
    LdapNamespaceObj::release(ns);
    hr
}

// IDirectorySearch methods
struct SearchContext {
    res: usize,
    entry: usize,
    ber: usize,
    add_adspath: bool,
    started: bool,
}

unsafe extern "win64" fn search_qi(iface: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    LdapNamespaceObj::query_interface(LdapNamespaceObj::from_search(iface), riid, out)
}
unsafe extern "win64" fn search_add_ref(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::add_ref(LdapNamespaceObj::from_search(iface))
}
unsafe extern "win64" fn search_release(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::release(LdapNamespaceObj::from_search(iface))
}

unsafe extern "win64" fn search_set_pref(
    iface: *mut c_void,
    prefs: *mut AdsSearchPrefInfo,
    count: DWORD,
) -> HRESULT {
    if count > 0 && prefs.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let this = LdapNamespaceObj::from_search(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..(count as usize) {
        let mut p = std::ptr::read_unaligned(prefs.add(i));
        match p.dw_search_pref {
            ADS_SEARCHPREF_SEARCH_SCOPE => {
                if p.v_value.dw_type == ADSTYPE_INTEGER
                    && matches!(p.v_value.data1 as u32, ADS_SCOPE_BASE | ADS_SCOPE_ONELEVEL | ADS_SCOPE_SUBTREE)
                {
                    st.search.scope = p.v_value.data1 as u32;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_PAGESIZE => {
                if p.v_value.dw_type == ADSTYPE_INTEGER {
                    st.search.pagesize = p.v_value.data1 as i32;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_SIZE_LIMIT => {
                if p.v_value.dw_type == ADSTYPE_INTEGER {
                    st.search.size_limit = p.v_value.data1 as i32;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_CACHE_RESULTS => {
                if p.v_value.dw_type == ADSTYPE_BOOLEAN {
                    st.search.cache_results = (p.v_value.data1 as u32) != 0;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_ATTRIBTYPES_ONLY => {
                if p.v_value.dw_type == ADSTYPE_BOOLEAN {
                    st.search.attribtypes_only = (p.v_value.data1 as u32) != 0;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_TOMBSTONE => {
                if p.v_value.dw_type == ADSTYPE_BOOLEAN {
                    st.search.tombstone = (p.v_value.data1 as u32) != 0;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_CHASE_REFERRALS => {
                let v = p.v_value.data1 as i32;
                if p.v_value.dw_type == ADSTYPE_INTEGER && (v & !ADS_CHASE_REFERRALS_ALWAYS) == 0 {
                    st.search.referrals = v;
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            ADS_SEARCHPREF_SECURITY_MASK => {
                if p.v_value.dw_type == ADSTYPE_INTEGER {
                    p.dw_status = ADS_STATUS_S_OK;
                } else {
                    p.dw_status = ADS_STATUS_INVALID_SEARCHPREFVALUE;
                }
            }
            _ => {
                p.dw_status = ADS_STATUS_INVALID_SEARCHPREF;
            }
        }
        std::ptr::write_unaligned(prefs.add(i), p);
    }
    S_OK
}

unsafe extern "win64" fn search_execute(
    iface: *mut c_void,
    filter: LPWSTR,
    names: *const LPWSTR,
    count: DWORD,
    res_out: *mut LPVOID,
) -> HRESULT {
    if res_out.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    write_null_out(res_out);
    if count != u32::MAX && count > 0 && names.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let this = LdapNamespaceObj::from_search(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (ld, base_dn, scope, attrsonly) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let obj = st
            .object
            .clone()
            .filter(|o| !o.eq_ignore_ascii_case("rootDSE"));
        (
            st.ld,
            obj,
            st.search.scope,
            if st.search.attribtypes_only { 1 } else { 0 },
        )
    };
    if ld == 0 {
        return hresult_from_win32(ERROR_DS_SERVER_DOWN);
    }
    let filter_str = read_wide_z_opt(filter, DEFAULT_MAX_STR_LEN)
        .unwrap_or_else(|| "(objectClass=*)".to_string());
    let c_filter = match CString::new(filter_str) {
        Ok(c) => c,
        Err(_) => return E_ADS_BAD_PARAMETER,
    };
    let c_base = base_dn.and_then(|b| CString::new(b).ok());
    let mut c_attrs: Vec<CString> = Vec::new();
    let mut attr_ptrs: Vec<*const u8> = Vec::new();
    if count != u32::MAX && count > 0 {
        for i in 0..(count as usize) {
            let p_name = std::ptr::read_unaligned(names.add(i)) as LPCWSTR;
            let s = read_wide_z(p_name, DEFAULT_MAX_STR_LEN);
            if let Ok(cs) = CString::new(s) {
                c_attrs.push(cs);
            }
        }
        for cs in &c_attrs {
            attr_ptrs.push(cs.as_ptr() as *const u8);
        }
        attr_ptrs.push(std::ptr::null());
    }
    let mut ldap_res: usize = 0;
    let err = wldap32::ldap_search_sA(
        ld,
        c_base.as_ref().map_or(std::ptr::null(), |c| c.as_ptr() as *const u8),
        scope,
        c_filter.as_ptr() as *const u8,
        if attr_ptrs.is_empty() {
            std::ptr::null()
        } else {
            attr_ptrs.as_ptr()
        },
        attrsonly,
        &mut ldap_res,
    );
    if err != 0 {
        if ldap_res != 0 {
            wldap32::ldap_msgfree(ldap_res);
        }
        return hresult_from_win32(map_ldap_error(err));
    }
    let ctx = Box::into_raw(Box::new(SearchContext {
        res: ldap_res,
        entry: 0,
        ber: 0,
        add_adspath: false,
        started: false,
    }));
    std::ptr::write_unaligned(res_out, ctx as LPVOID);
    S_OK
}

unsafe extern "win64" fn search_abandon(_iface: *mut c_void, _res: LPVOID) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn search_get_first_row(iface: *mut c_void, res: LPVOID) -> HRESULT {
    if res.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let ctx = &mut *(res as *mut SearchContext);
    ctx.started = false;
    ctx.entry = 0;
    search_get_next_row(iface, res)
}

unsafe extern "win64" fn search_get_next_row(iface: *mut c_void, res: LPVOID) -> HRESULT {
    if res.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let this = LdapNamespaceObj::from_search(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ld = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ld;
    let ctx = &mut *(res as *mut SearchContext);
    if !ctx.started {
        ctx.started = true;
        ctx.entry = wldap32::ldap_first_entry(ld, ctx.res);
    } else if ctx.entry != 0 {
        ctx.entry = wldap32::ldap_next_entry(ld, ctx.entry);
    }
    if ctx.ber != 0 {
        wldap32::ber_free(ctx.ber, 0);
        ctx.ber = 0;
    }
    if ctx.entry == 0 {
        S_ADS_NOMORE_ROWS
    } else {
        S_OK
    }
}

unsafe extern "win64" fn search_get_prev_row(_iface: *mut c_void, _res: LPVOID) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn search_get_next_col_name(
    iface: *mut c_void,
    res: LPVOID,
    name_out: *mut LPWSTR,
) -> HRESULT {
    if res.is_null() || name_out.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_unaligned(name_out, std::ptr::null_mut());
    let this = LdapNamespaceObj::from_search(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ld = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ld;
    let ctx = &mut *(res as *mut SearchContext);
    if ctx.entry == 0 {
        return E_ADS_BAD_PARAMETER;
    }
    let attr_a = if ctx.ber == 0 {
        ctx.add_adspath = true;
        wldap32::ldap_first_attributeA(ld, ctx.entry, &mut ctx.ber)
    } else {
        wldap32::ldap_next_attributeA(ld, ctx.entry, ctx.ber)
    };
    if !attr_a.is_null() {
        let s = crate::strings::read_ansi_z(attr_a, DEFAULT_MAX_STR_LEN);
        wldap32::ldap_memfreeA(attr_a);
        let w = crate::strings::to_wide_z(&s);
        let alloc = AllocADsStr(w.as_ptr() as LPWSTR);
        std::ptr::write_unaligned(name_out, alloc);
        return if alloc.is_null() { E_OUTOFMEMORY } else { S_OK };
    }
    if ctx.add_adspath {
        ctx.add_adspath = false;
        let w = crate::strings::to_wide_z("ADsPath");
        let alloc = AllocADsStr(w.as_ptr() as LPWSTR);
        std::ptr::write_unaligned(name_out, alloc);
        return if alloc.is_null() { E_OUTOFMEMORY } else { S_OK };
    }
    S_ADS_NOMORE_COLUMNS
}

unsafe extern "win64" fn search_get_column(
    iface: *mut c_void,
    res: LPVOID,
    name: LPWSTR,
    col_out: *mut AdsSearchColumn,
) -> HRESULT {
    if res.is_null() || name.is_null() || col_out.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_bytes(col_out as *mut u8, 0, std::mem::size_of::<AdsSearchColumn>());
    let ctx = &mut *(res as *mut SearchContext);
    if ctx.entry == 0 {
        return E_ADS_BAD_PARAMETER;
    }
    let col_name = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let this = LdapNamespaceObj::from_search(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (ld, host, ads_type) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.ld, st.host.clone(), get_schema_type(&col_name, &st.schema_defs))
    };

    if col_name.eq_ignore_ascii_case("ADsPath") {
        let dn_a = wldap32::ldap_get_dnA(ld, ctx.entry);
        let dn = if dn_a.is_null() {
            String::new()
        } else {
            let s = crate::strings::read_ansi_z(dn_a, DEFAULT_MAX_STR_LEN);
            wldap32::ldap_memfreeA(dn_a);
            s
        };
        let adspath = match host {
            Some(h) => format!("LDAP://{h}/{dn}"),
            None => format!("LDAP://{dn}"),
        };
        let w_val = crate::strings::to_wide_z(&adspath);
        let val_ptr = AllocADsStr(w_val.as_ptr() as LPWSTR);
        let arr = crate::heap::alloc(std::mem::size_of::<AdsValue>(), true) as *mut AdsValue;
        if val_ptr.is_null() || arr.is_null() {
            FreeADsMem(val_ptr as LPVOID);
            if !arr.is_null() {
                crate::heap::free(arr as LPVOID);
            }
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(
            arr,
            AdsValue {
                dw_type: ADSTYPE_CASE_IGNORE_STRING,
                _pad: 0,
                data1: val_ptr as usize as u64,
                data2: 0,
            },
        );
        let w_name = crate::strings::to_wide_z(&col_name);
        std::ptr::write_unaligned(
            col_out,
            AdsSearchColumn {
                psz_attr_name: AllocADsStr(w_name.as_ptr() as LPWSTR),
                dw_ads_type: ADSTYPE_CASE_IGNORE_STRING,
                _pad0: 0,
                p_ads_values: arr,
                dw_num_values: 1,
                _pad1: 0,
                h_reserved: std::ptr::null_mut(),
            },
        );
        return S_OK;
    }

    let c_attr = match CString::new(col_name.clone()) {
        Ok(c) => c,
        Err(_) => return E_ADS_COLUMN_NOT_SET,
    };
    let bvals = wldap32::ldap_get_values_lenA(ld, ctx.entry, c_attr.as_ptr() as *const u8);
    if bvals.is_null() {
        return E_ADS_COLUMN_NOT_SET;
    }
    let mut count = 0usize;
    while !std::ptr::read_unaligned(bvals.add(count)).is_null() {
        count += 1;
    }
    if count == 0 {
        wldap32::ldap_value_free_len(bvals);
        return E_ADS_COLUMN_NOT_SET;
    }
    let arr = crate::heap::alloc(count * std::mem::size_of::<AdsValue>(), true) as *mut AdsValue;
    if arr.is_null() {
        wldap32::ldap_value_free_len(bvals);
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        let bv_ptr = std::ptr::read_unaligned(bvals.add(i)) as *const wldap32::BerVal;
        let bv = std::ptr::read_unaligned(bv_ptr);
        let raw = if bv.bv_val.is_null() || bv.bv_len == 0 {
            Vec::new()
        } else {
            let mut v = vec![0u8; bv.bv_len as usize];
            std::ptr::copy_nonoverlapping(bv.bv_val, v.as_mut_ptr(), bv.bv_len as usize);
            v
        };
        let s = String::from_utf8_lossy(&raw).into_owned();
        let val = match ads_type {
            ADSTYPE_BOOLEAN => AdsValue {
                dw_type: ads_type,
                _pad: 0,
                data1: if s.eq_ignore_ascii_case("TRUE") { 1 } else { 0 },
                data2: 0,
            },
            ADSTYPE_INTEGER => AdsValue {
                dw_type: ads_type,
                _pad: 0,
                data1: s.trim().parse::<i32>().unwrap_or(0) as u32 as u64,
                data2: 0,
            },
            ADSTYPE_LARGE_INTEGER => AdsValue {
                dw_type: ads_type,
                _pad: 0,
                data1: s.trim().parse::<i64>().unwrap_or(0) as u64,
                data2: 0,
            },
            ADSTYPE_OCTET_STRING | ADSTYPE_NT_SECURITY_DESCRIPTOR => {
                let buf = if raw.is_empty() {
                    std::ptr::null_mut()
                } else {
                    let p = crate::heap::alloc(raw.len(), false) as *mut u8;
                    if !p.is_null() {
                        std::ptr::copy_nonoverlapping(raw.as_ptr(), p, raw.len());
                    }
                    p
                };
                AdsValue {
                    dw_type: ads_type,
                    _pad: 0,
                    data1: raw.len() as u64,
                    data2: buf as usize as u64,
                }
            }
            _ => {
                let w = crate::strings::to_wide_z(&s);
                let p = AllocADsStr(w.as_ptr() as LPWSTR);
                AdsValue {
                    dw_type: ADSTYPE_CASE_IGNORE_STRING,
                    _pad: 0,
                    data1: p as usize as u64,
                    data2: 0,
                }
            }
        };
        std::ptr::write_unaligned(arr.add(i), val);
    }
    wldap32::ldap_value_free_len(bvals);

    let w_name = crate::strings::to_wide_z(&col_name);
    std::ptr::write_unaligned(
        col_out,
        AdsSearchColumn {
            psz_attr_name: AllocADsStr(w_name.as_ptr() as LPWSTR),
            dw_ads_type: ads_type,
            _pad0: 0,
            p_ads_values: arr,
            dw_num_values: count as DWORD,
            _pad1: 0,
            h_reserved: std::ptr::null_mut(),
        },
    );
    S_OK
}

unsafe extern "win64" fn search_free_column(_iface: *mut c_void, col: *mut AdsSearchColumn) -> HRESULT {
    if col.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let c = std::ptr::read_unaligned(col);
    if !c.p_ads_values.is_null() {
        for i in 0..(c.dw_num_values as usize) {
            let v = std::ptr::read_unaligned(c.p_ads_values.add(i));
            match v.dw_type {
                ADSTYPE_DN_STRING
                | ADSTYPE_CASE_EXACT_STRING
                | ADSTYPE_CASE_IGNORE_STRING
                | ADSTYPE_PRINTABLE_STRING => {
                    if v.data1 != 0 {
                        FreeADsMem(v.data1 as usize as LPVOID);
                    }
                }
                ADSTYPE_OCTET_STRING | ADSTYPE_NT_SECURITY_DESCRIPTOR => {
                    if v.data2 != 0 {
                        crate::heap::free(v.data2 as usize as LPVOID);
                    }
                }
                _ => {}
            }
        }
        crate::heap::free(c.p_ads_values as LPVOID);
    }
    if !c.psz_attr_name.is_null() {
        FreeADsMem(c.psz_attr_name as LPVOID);
    }
    S_OK
}

unsafe extern "win64" fn search_close_handle(_iface: *mut c_void, res: LPVOID) -> HRESULT {
    if res.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let ctx = Box::from_raw(res as *mut SearchContext);
    if ctx.ber != 0 {
        wldap32::ber_free(ctx.ber, 0);
    }
    if ctx.res != 0 {
        wldap32::ldap_msgfree(ctx.res);
    }
    S_OK
}

// IDirectoryObject methods
unsafe extern "win64" fn dirobj_qi(iface: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    LdapNamespaceObj::query_interface(LdapNamespaceObj::from_dirobj(iface), riid, out)
}
unsafe extern "win64" fn dirobj_add_ref(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::add_ref(LdapNamespaceObj::from_dirobj(iface))
}
unsafe extern "win64" fn dirobj_release(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::release(LdapNamespaceObj::from_dirobj(iface))
}
unsafe extern "win64" fn dirobj_get_obj_info(_iface: *mut c_void, info: *mut LPVOID) -> HRESULT {
    write_null_out(info);
    E_NOTIMPL
}
unsafe extern "win64" fn dirobj_get_obj_attrs(_iface: *mut c_void, _n: *const LPWSTR, _c: DWORD, attrs: *mut LPVOID, ret: *mut DWORD) -> HRESULT {
    write_null_out(attrs);
    if !ret.is_null() { std::ptr::write_unaligned(ret, 0); }
    E_NOTIMPL
}
unsafe extern "win64" fn dirobj_set_obj_attrs(_iface: *mut c_void, _a: LPVOID, _c: DWORD, set: *mut DWORD) -> HRESULT {
    if !set.is_null() { std::ptr::write_unaligned(set, 0); }
    E_NOTIMPL
}
unsafe extern "win64" fn dirobj_create_ds_obj(_iface: *mut c_void, _n: LPWSTR, _a: LPVOID, _c: DWORD, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn dirobj_delete_ds_obj(_iface: *mut c_void, _n: LPWSTR) -> HRESULT {
    E_NOTIMPL
}

// IADsObjectOptions methods
unsafe extern "win64" fn options_qi(iface: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    LdapNamespaceObj::query_interface(LdapNamespaceObj::from_options(iface), riid, out)
}
unsafe extern "win64" fn options_add_ref(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::add_ref(LdapNamespaceObj::from_options(iface))
}
unsafe extern "win64" fn options_release(iface: *mut c_void) -> u32 {
    LdapNamespaceObj::release(LdapNamespaceObj::from_options(iface))
}

unsafe extern "win64" fn options_get_option(
    iface: *mut c_void,
    option: LONG,
    var: *mut Variant,
) -> HRESULT {
    if var.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let this = LdapNamespaceObj::from_options(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (ld, host, referrals) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.ld, st.host.clone(), st.search.referrals)
    };
    if ld == 0 {
        return E_NOTIMPL;
    }
    match option {
        ADS_OPTION_SERVERNAME => {
            let b = bstr_from_str(host.as_deref().unwrap_or(""));
            if b.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(
                var,
                Variant {
                    vt: VT_BSTR,
                    val1: b as usize as u64,
                    ..Variant::default()
                },
            );
            S_OK
        }
        ADS_OPTION_REFERRALS => {
            std::ptr::write_unaligned(
                var,
                Variant {
                    vt: VT_I4,
                    val1: referrals as u32 as u64,
                    ..Variant::default()
                },
            );
            S_OK
        }
        ADS_OPTION_ACCUMULATIVE_MODIFICATION => {
            std::ptr::write_unaligned(
                var,
                Variant {
                    vt: VT_BOOL,
                    val1: 0,
                    ..Variant::default()
                },
            );
            S_OK
        }
        _ => E_ADS_BAD_PARAMETER,
    }
}

unsafe extern "win64" fn options_set_option(
    iface: *mut c_void,
    option: LONG,
    var: *const Variant,
) -> HRESULT {
    if var.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let this = LdapNamespaceObj::from_options(iface);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.ld == 0 {
        return E_NOTIMPL;
    }
    let v = std::ptr::read_unaligned(var);
    match option {
        ADS_OPTION_REFERRALS => {
            let val = v.val1 as i32;
            if v.vt != VT_I4 || (val & !ADS_CHASE_REFERRALS_ALWAYS) != 0 {
                return E_ADS_BAD_PARAMETER;
            }
            st.search.referrals = val;
            S_OK
        }
        ADS_OPTION_ACCUMULATIVE_MODIFICATION => S_OK,
        _ => E_ADS_BAD_PARAMETER,
    }
}

fn iads_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ldapns_qi as *const () as usize,
            ldapns_add_ref as *const () as usize,
            ldapns_release as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            ldapns_get_name as *const () as usize,
            ldapns_get_class as *const () as usize,
            ldapns_get_guid as *const () as usize,
            ldapns_get_adspath as *const () as usize,
            ldapns_get_parent as *const () as usize,
            ldapns_get_schema as *const () as usize,
            ldapns_get_info as *const () as usize,
            ldapns_set_info as *const () as usize,
            ldapns_get as *const () as usize,
            ldapns_put as *const () as usize,
            ldapns_get_ex as *const () as usize,
            ldapns_put_ex as *const () as usize,
            ldapns_get_info_ex as *const () as usize,
        ]
    })
}

fn openobj_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            openobj_qi as *const () as usize,
            openobj_add_ref as *const () as usize,
            openobj_release as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            openobj_open_ds_object as *const () as usize,
        ]
    })
}

fn search_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            search_qi as *const () as usize,
            search_add_ref as *const () as usize,
            search_release as *const () as usize,
            search_set_pref as *const () as usize,
            search_execute as *const () as usize,
            search_abandon as *const () as usize,
            search_get_first_row as *const () as usize,
            search_get_next_row as *const () as usize,
            search_get_prev_row as *const () as usize,
            search_get_next_col_name as *const () as usize,
            search_get_column as *const () as usize,
            search_free_column as *const () as usize,
            search_close_handle as *const () as usize,
        ]
    })
}

fn dirobj_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dirobj_qi as *const () as usize,
            dirobj_add_ref as *const () as usize,
            dirobj_release as *const () as usize,
            dirobj_get_obj_info as *const () as usize,
            dirobj_get_obj_attrs as *const () as usize,
            dirobj_set_obj_attrs as *const () as usize,
            dirobj_create_ds_obj as *const () as usize,
            dirobj_delete_ds_obj as *const () as usize,
        ]
    })
}

fn options_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            options_qi as *const () as usize,
            options_add_ref as *const () as usize,
            options_release as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            options_get_option as *const () as usize,
            options_set_option as *const () as usize,
        ]
    })
}

fn new_ldap_namespace_obj(
    ld: usize,
    host: Option<String>,
    object: Option<String>,
    port: u32,
) -> *mut LdapNamespaceObj {
    Box::into_raw(Box::new(LdapNamespaceObj {
        vtbl_iads: iads_vtbl(),
        vtbl_open: openobj_vtbl(),
        vtbl_search: search_vtbl(),
        vtbl_dirobj: dirobj_vtbl(),
        vtbl_options: options_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(LdapNsState {
            ld,
            host,
            object,
            schema_class: None,
            port,
            attrs: Vec::new(),
            schema_defs: Vec::new(),
            search: LdapSearchPrefs {
                scope: ADS_SCOPE_SUBTREE,
                pagesize: 0,
                size_limit: 0,
                cache_results: true,
                attribtypes_only: false,
                tombstone: false,
                referrals: 0,
            },
        }),
    }))
}

unsafe fn create_ldap_namespace(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let ns = new_ldap_namespace_obj(0, None, None, 0);
    let hr = LdapNamespaceObj::query_interface(ns, riid, out);
    LdapNamespaceObj::release(ns);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_LDAP -> IParseDisplayName (4-slot vtable)
// ---------------------------------------------------------------------------

struct LdapParseInner;

unsafe extern "win64" fn parse_qi(
    this: *mut ComObj<LdapParseInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IPARSE_DISPLAY_NAME])
}

unsafe extern "win64" fn parse_display_name(
    _this: *mut ComObj<LdapParseInner>,
    _bc: *mut c_void,
    name: LPWSTR,
    eaten: *mut DWORD,
    mk: *mut *mut c_void,
) -> HRESULT {
    if !eaten.is_null() {
        std::ptr::write_unaligned(eaten, 0);
    }
    write_null_out(mk);
    if name.is_null() || mk.is_null() {
        return E_INVALIDARG;
    }
    let s = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    if let Err(hr) = parse_ldap_path(&s) {
        return hr;
    }
    let mut disp: *mut c_void = std::ptr::null_mut();
    let hr = open_ldap_object(name, std::ptr::null(), std::ptr::null(), 0, &IID_IDispatch, &mut disp);
    if hr != S_OK {
        return hr;
    }
    // Without CreatePointerMoniker in ole32, release bound disp and return E_NOTIMPL honestly.
    crate::com::com_call_release(disp);
    E_NOTIMPL
}

fn parse_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            parse_qi as *const () as usize,
            com_add_ref::<LdapParseInner> as *const () as usize,
            com_release::<LdapParseInner> as *const () as usize,
            parse_display_name as *const () as usize,
        ]
    })
}

unsafe fn create_ldap_parse(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(parse_vtbl(), LdapParseInner);
    let hr = parse_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory + standard COM DLL exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum AdsLdpClass {
    AdSysInfo,
    Ldap,
    LdapNamespace,
}

struct AdsLdpFactory {
    kind: AdsLdpClass,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<AdsLdpFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<AdsLdpFactory>,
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
    match ComObj::inner(this).kind {
        AdsLdpClass::AdSysInfo => create_ad_sysinfo(riid, ppv),
        AdsLdpClass::Ldap => create_ldap_parse(riid, ppv),
        AdsLdpClass::LdapNamespace => create_ldap_namespace(riid, ppv),
    }
}

unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<AdsLdpFactory>, _lock: BOOL) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<AdsLdpFactory> as *const () as usize,
            com_release::<AdsLdpFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || riid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let Some(c) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let kind = if c == CLSID_AD_SYSTEM_INFO {
        AdsLdpClass::AdSysInfo
    } else if c == CLSID_LDAP {
        AdsLdpClass::Ldap
    } else if c == CLSID_LDAP_NAMESPACE {
        AdsLdpClass::LdapNamespace
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let factory = ComObj::new(cf_vtbl(), AdsLdpFactory { kind });
    let hr = cf_qi(factory, riid, out);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::SysFreeString;
    use crate::strings::to_wide_z;

    #[test]
    fn ldap_path_schema_and_error_mapping() {
        // Error mapping (verified against winerror.h).
        assert_eq!(map_ldap_error(0x00), ERROR_SUCCESS);
        assert_eq!(map_ldap_error(0x0B), 8228); // ERROR_DS_ADMIN_LIMIT_EXCEEDED
        assert_eq!(map_ldap_error(0x0C), 8236); // ERROR_DS_UNAVAILABLE_CRIT_EXTENSION
        assert_eq!(map_ldap_error(0x0D), 8237); // ERROR_DS_CONFIDENTIALITY_REQUIRED
        assert_eq!(map_ldap_error(0x12), 8238); // ERROR_DS_INAPPROPRIATE_MATCHING
        assert_eq!(map_ldap_error(0x14), 8205); // ERROR_DS_ATTRIBUTE_OR_VALUE_EXISTS
        assert_eq!(map_ldap_error(0x15), 8203); // ERROR_DS_INVALID_ATTRIBUTE_SYNTAX
        assert_eq!(map_ldap_error(0x20), ERROR_DS_NO_SUCH_OBJECT);
        assert_eq!(map_ldap_error(0x30), 8233); // ERROR_DS_INAPPROPRIATE_AUTH
        assert_eq!(map_ldap_error(0x31), 1326); // ERROR_LOGON_FAILURE
        assert_eq!(map_ldap_error(0x33), 8206); // ERROR_DS_BUSY
        assert_eq!(map_ldap_error(0x34), 8207); // ERROR_DS_UNAVAILABLE
        assert_eq!(map_ldap_error(0x35), 8245); // ERROR_DS_UNWILLING_TO_PERFORM
        assert_eq!(map_ldap_error(0x51), ERROR_DS_SERVER_DOWN);
        assert_eq!(map_ldap_error(0x56), 8234); // ERROR_DS_AUTH_UNKNOWN
        assert_eq!(map_ldap_error(0x57), 8254); // ERROR_DS_FILTER_UNKNOWN
        assert_eq!(map_ldap_error(0x59), 8255); // ERROR_DS_PARAM_ERROR
        assert_eq!(map_ldap_error(0x5C), 8256); // ERROR_DS_NOT_SUPPORTED
        assert_eq!(map_ldap_error(0x5D), 8258); // ERROR_DS_CONTROL_NOT_FOUND
        assert_eq!(map_ldap_error(0x5E), 8257); // ERROR_DS_NO_RESULTS_RETURNED
        assert_eq!(map_ldap_error(0x60), 8259); // ERROR_DS_CLIENT_LOOP
        assert_eq!(map_ldap_error(0x61), 8260); // ERROR_DS_REFERRAL_LIMIT_EXCEEDED

        // LDAP path parsing.
        assert_eq!(
            parse_ldap_path("LDAP:").unwrap(),
            ParsedLdapPath { host: None, port: 0, object: None }
        );
        assert_eq!(
            parse_ldap_path("LDAP://dc01:389/CN=Users,DC=corp").unwrap(),
            ParsedLdapPath {
                host: Some("dc01".to_string()),
                port: 389,
                object: Some("CN=Users,DC=corp".to_string()),
            }
        );
        assert_eq!(parse_ldap_path("WinNT://host"), Err(E_ADS_BAD_PATHNAME));
        assert_eq!(parse_ldap_path("LDAP://"), Err(E_ADS_BAD_PATHNAME));
        assert_eq!(parse_ldap_path("LDAP://host/"), Err(E_ADS_BAD_PATHNAME));

        // RFC 4517 schema parsing.
        let def = parse_attribute_type(
            "( 1.2.840.113556.1.4.221 NAME ( 'sAMAccountName' 'sam' ) SYNTAX 1.3.6.1.4.1.1466.115.121.1.15 SINGLE-VALUE )",
        )
        .unwrap();
        assert_eq!(def.oid, "1.2.840.113556.1.4.221");
        assert_eq!(def.names, vec!["sAMAccountName", "sam"]);
        assert!(def.single_value);
        assert_eq!(get_schema_type("sam", &[def]), ADSTYPE_CASE_IGNORE_STRING);
        assert_eq!(syntax_oid_to_adstype("1.3.6.1.4.1.1466.115.121.1.7"), ADSTYPE_BOOLEAN);
        assert_eq!(syntax_oid_to_adstype("1.2.840.113556.1.4.906"), ADSTYPE_LARGE_INTEGER);
    }

    #[test]
    fn com_classes_and_ldap_root_open() {
        unsafe {
            // CLSID_ADSystemInfo standalone workstation errors.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_AD_SYSTEM_INFO, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut si: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<AdsLdpFactory>,
                    std::ptr::null_mut(),
                    &IID_IADS_AD_SYSTEM_INFO,
                    &mut si,
                ),
                S_OK
            );
            ComObj::release(cf as *mut ComObj<AdsLdpFactory>);
            let mut bstr: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                sysinfo_get_computer_name(si as *mut ComObj<AdSysInfoInner>, &mut bstr),
                hresult_from_win32(ERROR_CANT_ACCESS_DOMAIN_INFO)
            );
            assert_eq!(
                sysinfo_get_user_name(si as *mut ComObj<AdSysInfoInner>, &mut bstr),
                hresult_from_win32(ERROR_NONE_MAPPED)
            );
            ComObj::release(si as *mut ComObj<AdSysInfoInner>);

            // CLSID_LDAPNamespace open root "LDAP:" via activeds::ADsOpenObject.
            let ldap_root = to_wide_z("LDAP:");
            let mut ns_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                open_ldap_object(
                    ldap_root.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    &IID_IADS,
                    &mut ns_raw,
                ),
                S_OK
            );
            let ns = ns_raw as *mut LdapNamespaceObj;
            let mut adspath: LPWSTR = std::ptr::null_mut();
            assert_eq!(ldapns_get_adspath(ns, &mut adspath), S_OK);
            assert_eq!(read_wide_z(adspath, 64), "LDAP:");
            SysFreeString(adspath);

            // IDirectorySearch is unavailable on unbound namespace root (matches Wine).
            let mut srch: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                LdapNamespaceObj::query_interface(ns, &IID_IDIRECTORY_SEARCH, &mut srch),
                E_NOINTERFACE
            );
            // IADsOpenDSObject IS available; verify COM identity & symmetry through openobj_qi.
            let mut open_if: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                LdapNamespaceObj::query_interface(ns, &IID_IADS_OPEN_DS_OBJECT, &mut open_if),
                S_OK
            );
            assert_ne!(open_if, ns_raw);
            let mut unk_from_open: *mut c_void = std::ptr::null_mut();
            assert_eq!(openobj_qi(open_if, &IID_IUnknown, &mut unk_from_open), S_OK);
            assert_eq!(unk_from_open, ns_raw); // COM identity: canonical IUnknown == &vtbl_iads
            LdapNamespaceObj::release(unk_from_open as *mut LdapNamespaceObj);

            let mut dir_from_open: *mut c_void = std::ptr::null_mut();
            assert_eq!(openobj_qi(open_if, &IID_IDIRECTORY_OBJECT, &mut dir_from_open), S_OK);
            assert!(!dir_from_open.is_null());
            dirobj_release(dir_from_open);

            // Null interface and null riid guards must zero *out and return E_INVALIDARG.
            let mut sentinel: *mut c_void = 0xDEADusize as *mut c_void;
            assert_eq!(openobj_qi(std::ptr::null_mut(), &IID_IUnknown, &mut sentinel), E_INVALIDARG);
            assert!(sentinel.is_null());
            let mut sentinel2: *mut c_void = 0xDEADusize as *mut c_void;
            assert_eq!(openobj_qi(open_if, std::ptr::null(), &mut sentinel2), E_INVALIDARG);
            assert!(sentinel2.is_null());
            let mut sentinel3: *mut c_void = 0xDEADusize as *mut c_void;
            assert_eq!(search_qi(std::ptr::null_mut(), &IID_IUnknown, &mut sentinel3), E_INVALIDARG);
            assert!(sentinel3.is_null());

            openobj_release(open_if);
            LdapNamespaceObj::release(ns);

            // Empty octet string must not leave the SAFEARRAY locked on VariantClear.
            let empty_octet = CachedAttr {
                name: "objectSid".to_string(),
                ads_type: ADSTYPE_OCTET_STRING,
                values: vec![String::new()],
            };
            let mut v = Variant::default();
            assert_eq!(attr_to_variant(&empty_octet, false, &mut v), S_OK);
            assert_eq!(v.vt, VT_ARRAY | VT_UI1);
            assert_eq!(VariantClear(&mut v as *mut Variant as *mut u8), S_OK);

            // Non-empty octet string round-trips and unlocks cleanly.
            let nonempty_octet = CachedAttr {
                name: "objectSid".to_string(),
                ads_type: ADSTYPE_OCTET_STRING,
                values: vec!["ABCD".to_string()],
            };
            assert_eq!(attr_to_variant(&nonempty_octet, false, &mut v), S_OK);
            assert_eq!(v.vt, VT_ARRAY | VT_UI1);
            assert_eq!(VariantClear(&mut v as *mut Variant as *mut u8), S_OK);

            // Unknown CLSID returns CLASS_E_CLASSNOTAVAILABLE.
            let unknown = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                DllGetClassObject(&unknown, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
        }
    }
}
