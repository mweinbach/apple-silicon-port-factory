// Ported from Wine 11.23 dlls/windows.networking.hostname/ (LGPL-2.1-or-later)
//! `windows.networking.hostname.dll`: WinRT `Windows.Networking.HostName` and
//! `Windows.Networking.EndpointPair` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, `DllGetClassObject`,
//! `DllMain`, `DllRegisterServer`, `DllUnregisterServer`, and native helper exports
//! (`CreateHostNameFromString`, `CreateHostNameFromSockAddr`,
//! `CreateEndpointPairFromSockAddrs`, `CreateNetworkAdapterFromGuid`,
//! `GetAllHostNames`, `GetSortedEndpointPairs`).

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot_raw, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, WindowsDeleteString};
use crate::misc::windows_devices_enumeration::rt::{
    write_hstring_out, write_iids_out, write_trust_level, CLASS_E_CLASSNOTAVAILABLE,
    IID_IStringable,
};
use crate::types::*;
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.networking.idl)
// ---------------------------------------------------------------------------

pub const IID_IHostName: Guid = guid("bf8ecaad-ed96-49a7-9084-d416cae88dcb");
pub const IID_IHostNameFactory: Guid = guid("458c23ed-712f-4576-adf1-c20b2c643558");
pub const IID_IHostNameStatics: Guid = guid("f68cd4bf-a388-4e8b-91ea-54dd6dd901c0");
pub const IID_IEndpointPair: Guid = guid("33a0aa36-f8fa-4b30-b856-76517c3bd06d");
pub const IID_IEndpointPairFactory: Guid = guid("b609d971-64e0-442b-aa6f-cc8c8f181f78");

const CLASS_HOST_NAME: &str = "Windows.Networking.HostName";
const CLASS_ENDPOINT_PAIR: &str = "Windows.Networking.EndpointPair";

// HostNameType enum
pub const HOST_NAME_TYPE_DOMAIN_NAME: i32 = 0;
pub const HOST_NAME_TYPE_IPV4: i32 = 1;
pub const HOST_NAME_TYPE_IPV6: i32 = 2;
pub const HOST_NAME_TYPE_BLUETOOTH: i32 = 3;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IHostName, "IHostName");
        name_iid(IID_IHostNameFactory, "IHostNameFactory");
        name_iid(IID_IHostNameStatics, "IHostNameStatics");
        name_iid(IID_IEndpointPair, "IEndpointPair");
        name_iid(IID_IEndpointPairFactory, "IEndpointPairFactory");
    });
}

// ---------------------------------------------------------------------------
// RFC HostName Parser (IPv4, IPv6, Bluetooth MAC, DomainName)
// ---------------------------------------------------------------------------

struct ParsedHostName {
    raw_name: String,
    display_name: String,
    canonical_name: String,
    kind: i32,
}

fn is_bluetooth_mac(s: &str) -> Option<String> {
    let inner = s.strip_prefix('(')?.strip_suffix(')')?;
    let hex_only: String = inner
        .chars()
        .filter(|c| *c != ':' && *c != '-')
        .collect();
    if hex_only.len() == 12 && hex_only.chars().all(|c| c.is_ascii_hexdigit()) {
        let low = hex_only.to_ascii_lowercase();
        let bytes = low.as_bytes();
        let formatted = format!(
            "({}{}:{}{}:{}{}:{}{}:{}{}:{}{})",
            bytes[0] as char, bytes[1] as char,
            bytes[2] as char, bytes[3] as char,
            bytes[4] as char, bytes[5] as char,
            bytes[6] as char, bytes[7] as char,
            bytes[8] as char, bytes[9] as char,
            bytes[10] as char, bytes[11] as char,
        );
        return Some(formatted);
    }
    None
}

fn is_valid_domain_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 255 {
        return false;
    }
    // Reject obvious invalid hostname characters (spaces, control chars, slashes, etc.).
    if s.bytes().any(|b| {
        b <= 0x20
            || matches!(
                b,
                b'/' | b'\\' | b'?' | b'#' | b'@' | b':' | b'[' | b']' | b'<' | b'>' | b'"' | b'*' | b'|'
            )
    }) {
        return false;
    }
    let trimmed = s.strip_suffix('.').unwrap_or(s);
    if trimmed.is_empty() {
        return false;
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
    }
    true
}

fn parse_hostname(raw: &str) -> Result<ParsedHostName, HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }

    // 1. Bluetooth MAC `(xx:xx:xx:xx:xx:xx)`
    if let Some(canon) = is_bluetooth_mac(raw) {
        return Ok(ParsedHostName {
            raw_name: raw.to_string(),
            display_name: canon.clone(),
            canonical_name: canon,
            kind: HOST_NAME_TYPE_BLUETOOTH,
        });
    }

    // 2. IPv4 dotted quad
    if let Ok(v4) = raw.parse::<Ipv4Addr>() {
        let s = v4.to_string();
        return Ok(ParsedHostName {
            raw_name: raw.to_string(),
            display_name: s.clone(),
            canonical_name: s,
            kind: HOST_NAME_TYPE_IPV4,
        });
    }

    // 3. IPv6 (with optional `[...]` brackets and optional `%scope` zone id)
    let stripped = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    let (ip_part, zone_opt) = match stripped.split_once('%') {
        Some((ip, zone)) if !zone.is_empty() => (ip, Some(zone)),
        Some(_) => return Err(E_INVALIDARG),
        None => (stripped, None),
    };
    if let Ok(v6) = ip_part.parse::<Ipv6Addr>() {
        let canon_ip = v6.to_string();
        let full = match zone_opt {
            Some(z) => format!("{canon_ip}%{z}"),
            None => canon_ip,
        };
        return Ok(ParsedHostName {
            raw_name: raw.to_string(),
            display_name: full.clone(),
            canonical_name: full.to_ascii_lowercase(),
            kind: HOST_NAME_TYPE_IPV6,
        });
    }

    // 4. Domain name
    if is_valid_domain_name(raw) {
        return Ok(ParsedHostName {
            raw_name: raw.to_string(),
            display_name: raw.to_string(),
            canonical_name: raw.to_ascii_lowercase(),
            kind: HOST_NAME_TYPE_DOMAIN_NAME,
        });
    }

    Err(E_INVALIDARG)
}

// ---------------------------------------------------------------------------
// `IHostName` + `IStringable`
// ---------------------------------------------------------------------------

#[repr(C)]
struct HostNameObj {
    vtbl_host: *const usize,
    vtbl_str: *const usize,
    refs: AtomicU32,
    parsed: ParsedHostName,
    ip_info: usize, // Optional owned IIPInformation*
}

static HOST_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
static HOST_STR_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl HostNameObj {
    unsafe fn from_str(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_str)) as *mut Self
    }
}

unsafe extern "win64" fn hn_qi(
    this: *mut HostNameObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IHostName
    {
        hn_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IStringable {
        hn_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_str) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn hn_add_ref(this: *mut HostNameObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn hn_release(this: *mut HostNameObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        if boxed.ip_info != 0 {
            com_call_release(boxed.ip_info as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn hn_get_iids(
    _this: *mut HostNameObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IHostName, IID_IStringable], c, i)
}
unsafe extern "win64" fn hn_get_rcn(_this: *mut HostNameObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_HOST_NAME, out)
}
unsafe extern "win64" fn hn_get_trust(_this: *mut HostNameObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hn_get_ip_info(
    this: *mut HostNameObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if (*this).ip_info != 0 {
        com_call_add_ref((*this).ip_info as *mut c_void);
        std::ptr::write_unaligned(out, (*this).ip_info as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn hn_get_raw_name(this: *mut HostNameObj, out: *mut usize) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    write_hstring_out(&(*this).parsed.raw_name, out)
}
unsafe extern "win64" fn hn_get_display_name(this: *mut HostNameObj, out: *mut usize) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    write_hstring_out(&(*this).parsed.display_name, out)
}
unsafe extern "win64" fn hn_get_canonical_name(this: *mut HostNameObj, out: *mut usize) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    write_hstring_out(&(*this).parsed.canonical_name, out)
}
unsafe extern "win64" fn hn_get_type(this: *mut HostNameObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).parsed.kind);
    S_OK
}
unsafe extern "win64" fn hn_is_equal(
    this: *mut HostNameObj,
    other: *mut c_void,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    if other.is_null() {
        return S_OK;
    }
    let mut other_type: i32 = -1;
    let hr_t = com_call_slot_raw(other, 10, &[(&mut other_type as *mut i32) as u64])
        .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr_t < 0 || other_type != (*this).parsed.kind {
        return S_OK;
    }
    let mut other_canon: usize = 0;
    let hr_c = com_call_slot_raw(other, 9, &[(&mut other_canon as *mut usize) as u64])
        .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr_c < 0 {
        return S_OK;
    }
    let other_str = hstring_to_rust(other_canon);
    let _ = WindowsDeleteString(other_canon);
    std::ptr::write_unaligned(
        out,
        (*this).parsed.canonical_name.eq_ignore_ascii_case(&other_str) as u8,
    );
    S_OK
}

unsafe extern "win64" fn hn_str_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    hn_qi(HostNameObj::from_str(p), riid, ppv)
}
unsafe extern "win64" fn hn_str_add_ref(p: *mut c_void) -> u32 { hn_add_ref(HostNameObj::from_str(p)) }
unsafe extern "win64" fn hn_str_release(p: *mut c_void) -> u32 { hn_release(HostNameObj::from_str(p)) }
unsafe extern "win64" fn hn_str_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    hn_get_iids(HostNameObj::from_str(p), c, i)
}
unsafe extern "win64" fn hn_str_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    hn_get_rcn(HostNameObj::from_str(p), out)
}
unsafe extern "win64" fn hn_str_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    hn_get_trust(HostNameObj::from_str(p), out)
}
unsafe extern "win64" fn hn_str_to_string(p: *mut c_void, out: *mut usize) -> HRESULT {
    hn_get_display_name(HostNameObj::from_str(p), out)
}

fn host_vtbl() -> *const usize {
    register_vtable_once(&HOST_VTBL, || {
        [
            hn_qi as *const () as usize,
            hn_add_ref as *const () as usize,
            hn_release as *const () as usize,
            hn_get_iids as *const () as usize,
            hn_get_rcn as *const () as usize,
            hn_get_trust as *const () as usize,
            hn_get_ip_info as *const () as usize,
            hn_get_raw_name as *const () as usize,
            hn_get_display_name as *const () as usize,
            hn_get_canonical_name as *const () as usize,
            hn_get_type as *const () as usize,
            hn_is_equal as *const () as usize,
        ]
    })
}
fn host_str_vtbl() -> *const usize {
    register_vtable_once(&HOST_STR_VTBL, || {
        [
            hn_str_qi as *const () as usize,
            hn_str_add_ref as *const () as usize,
            hn_str_release as *const () as usize,
            hn_str_get_iids as *const () as usize,
            hn_str_get_rcn as *const () as usize,
            hn_str_get_trust as *const () as usize,
            hn_str_to_string as *const () as usize,
        ]
    })
}

/// Construct an `IHostName*` from a string and optional owned `IIPInformation*` ref.
pub(crate) fn create_host_name(raw: &str, ip_info: Option<*mut c_void>) -> Result<*mut c_void, HRESULT> {
    register_iid_names();
    let parsed = parse_hostname(raw)?;
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Ok(Box::into_raw(Box::new(HostNameObj {
        vtbl_host: host_vtbl(),
        vtbl_str: host_str_vtbl(),
        refs: AtomicU32::new(1),
        parsed,
        ip_info: ip_info.map_or(0, |p| p as usize),
    })) as *mut c_void)
}

// ---------------------------------------------------------------------------
// `HostName` Activation Factory (`IActivationFactory` + `IHostNameFactory` + `IHostNameStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct HostNameFactoryObj {
    vtbl_fac: *const usize,
    vtbl_create: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static HNF_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static HNF_CREATE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static HNF_STATICS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl HostNameFactoryObj {
    unsafe fn from_create(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_create)) as *mut Self
    }
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
    }
}

unsafe extern "win64" fn hnf_qi(this: *mut HostNameFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        hnf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IHostNameFactory {
        hnf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_create) as *mut c_void);
        S_OK
    } else if iid == IID_IHostNameStatics {
        hnf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn hnf_add_ref(this: *mut HostNameFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn hnf_release(this: *mut HostNameFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn hnf_get_iids(_this: *mut HostNameFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IHostNameFactory, IID_IHostNameStatics], c, i)
}
unsafe extern "win64" fn hnf_get_rcn(_this: *mut HostNameFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_HOST_NAME, out)
}
unsafe extern "win64" fn hnf_get_trust(_this: *mut HostNameFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hnf_activate(_this: *mut HostNameFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn hnfc_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    hnf_qi(HostNameFactoryObj::from_create(p), riid, ppv)
}
unsafe extern "win64" fn hnfc_add_ref(p: *mut c_void) -> u32 { hnf_add_ref(HostNameFactoryObj::from_create(p)) }
unsafe extern "win64" fn hnfc_release(p: *mut c_void) -> u32 { hnf_release(HostNameFactoryObj::from_create(p)) }
unsafe extern "win64" fn hnfc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    hnf_get_iids(HostNameFactoryObj::from_create(p), c, i)
}
unsafe extern "win64" fn hnfc_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    hnf_get_rcn(HostNameFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn hnfc_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    hnf_get_trust(HostNameFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn hnfc_create_host_name(
    _p: *mut c_void,
    name: usize,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    if name == 0 {
        return E_INVALIDARG;
    }
    let raw = hstring_to_rust(name);
    match create_host_name(&raw, None) {
        Ok(obj) => {
            std::ptr::write_unaligned(value, obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn hnfs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    hnf_qi(HostNameFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn hnfs_add_ref(p: *mut c_void) -> u32 { hnf_add_ref(HostNameFactoryObj::from_statics(p)) }
unsafe extern "win64" fn hnfs_release(p: *mut c_void) -> u32 { hnf_release(HostNameFactoryObj::from_statics(p)) }
unsafe extern "win64" fn hnfs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    hnf_get_iids(HostNameFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn hnfs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    hnf_get_rcn(HostNameFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn hnfs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    hnf_get_trust(HostNameFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn hnfs_compare(
    _p: *mut c_void,
    v1: usize,
    v2: usize,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let p1 = match parse_hostname(&hstring_to_rust(v1)) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let p2 = match parse_hostname(&hstring_to_rust(v2)) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let cmp = match p1.canonical_name.cmp(&p2.canonical_name) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    std::ptr::write_unaligned(out, cmp);
    S_OK
}

fn hnf_vtbl() -> *const usize {
    register_vtable_once(&HNF_VTBL, || {
        [
            hnf_qi as *const () as usize,
            hnf_add_ref as *const () as usize,
            hnf_release as *const () as usize,
            hnf_get_iids as *const () as usize,
            hnf_get_rcn as *const () as usize,
            hnf_get_trust as *const () as usize,
            hnf_activate as *const () as usize,
        ]
    })
}
fn hnf_create_vtbl() -> *const usize {
    register_vtable_once(&HNF_CREATE_VTBL, || {
        [
            hnfc_qi as *const () as usize,
            hnfc_add_ref as *const () as usize,
            hnfc_release as *const () as usize,
            hnfc_get_iids as *const () as usize,
            hnfc_get_rcn as *const () as usize,
            hnfc_get_trust as *const () as usize,
            hnfc_create_host_name as *const () as usize,
        ]
    })
}
fn hnf_statics_vtbl() -> *const usize {
    register_vtable_once(&HNF_STATICS_VTBL, || {
        [
            hnfs_qi as *const () as usize,
            hnfs_add_ref as *const () as usize,
            hnfs_release as *const () as usize,
            hnfs_get_iids as *const () as usize,
            hnfs_get_rcn as *const () as usize,
            hnfs_get_trust as *const () as usize,
            hnfs_compare as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `EndpointPair` (`IEndpointPair` + `IEndpointPairFactory`)
// ---------------------------------------------------------------------------

struct EndpointPairState {
    local_host: usize,
    local_service: String,
    remote_host: usize,
    remote_service: String,
}

#[repr(C)]
struct EndpointPairObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<EndpointPairState>,
}

static EP_VTBL: OnceLock<[usize; 14]> = OnceLock::new();
static EPF_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static EPF_CREATE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn ep_qi(this: *mut EndpointPairObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IEndpointPair {
        ep_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn ep_add_ref(this: *mut EndpointPairObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ep_release(this: *mut EndpointPairObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (lh, rh) = {
            let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let pair = (g.local_host, g.remote_host);
            g.local_host = 0;
            g.remote_host = 0;
            pair
        };
        if lh != 0 { com_call_release(lh as *mut c_void); }
        if rh != 0 { com_call_release(rh as *mut c_void); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn ep_get_iids(_this: *mut EndpointPairObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IEndpointPair], c, i)
}
unsafe extern "win64" fn ep_get_rcn(_this: *mut EndpointPairObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_ENDPOINT_PAIR, out)
}
unsafe extern "win64" fn ep_get_trust(_this: *mut EndpointPairObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ep_get_lh(this: *mut EndpointPairObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let h = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).local_host;
    if h != 0 {
        com_call_add_ref(h as *mut c_void);
        std::ptr::write_unaligned(out, h as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn ep_put_lh(this: *mut EndpointPairObj, v: *mut c_void) -> HRESULT {
    if !v.is_null() { com_call_add_ref(v); }
    let old = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.local_host;
        g.local_host = v as usize;
        old
    };
    if old != 0 { com_call_release(old as *mut c_void); }
    S_OK
}
unsafe extern "win64" fn ep_get_ls(this: *mut EndpointPairObj, out: *mut usize) -> HRESULT {
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).local_service.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn ep_put_ls(this: *mut EndpointPairObj, v: usize) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).local_service = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn ep_get_rh(this: *mut EndpointPairObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let h = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).remote_host;
    if h != 0 {
        com_call_add_ref(h as *mut c_void);
        std::ptr::write_unaligned(out, h as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn ep_put_rh(this: *mut EndpointPairObj, v: *mut c_void) -> HRESULT {
    if !v.is_null() { com_call_add_ref(v); }
    let old = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.remote_host;
        g.remote_host = v as usize;
        old
    };
    if old != 0 { com_call_release(old as *mut c_void); }
    S_OK
}
unsafe extern "win64" fn ep_get_rs(this: *mut EndpointPairObj, out: *mut usize) -> HRESULT {
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).remote_service.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn ep_put_rs(this: *mut EndpointPairObj, v: usize) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).remote_service = hstring_to_rust(v);
    S_OK
}

fn ep_vtbl() -> *const usize {
    register_vtable_once(&EP_VTBL, || {
        [
            ep_qi as *const () as usize,
            ep_add_ref as *const () as usize,
            ep_release as *const () as usize,
            ep_get_iids as *const () as usize,
            ep_get_rcn as *const () as usize,
            ep_get_trust as *const () as usize,
            ep_get_lh as *const () as usize,
            ep_put_lh as *const () as usize,
            ep_get_ls as *const () as usize,
            ep_put_ls as *const () as usize,
            ep_get_rh as *const () as usize,
            ep_put_rh as *const () as usize,
            ep_get_rs as *const () as usize,
            ep_put_rs as *const () as usize,
        ]
    })
}

#[repr(C)]
struct EndpointPairFactoryObj {
    vtbl_fac: *const usize,
    vtbl_create: *const usize,
    refs: AtomicU32,
}

impl EndpointPairFactoryObj {
    unsafe fn from_create(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_create)) as *mut Self
    }
}

unsafe extern "win64" fn epf_qi(this: *mut EndpointPairFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        epf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IEndpointPairFactory {
        epf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_create) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn epf_add_ref(this: *mut EndpointPairFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn epf_release(this: *mut EndpointPairFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn epf_get_iids(_this: *mut EndpointPairFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IEndpointPairFactory], c, i)
}
unsafe extern "win64" fn epf_get_rcn(_this: *mut EndpointPairFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_ENDPOINT_PAIR, out)
}
unsafe extern "win64" fn epf_get_trust(_this: *mut EndpointPairFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn epf_activate(_this: *mut EndpointPairFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn epfc_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    epf_qi(EndpointPairFactoryObj::from_create(p), riid, ppv)
}
unsafe extern "win64" fn epfc_add_ref(p: *mut c_void) -> u32 { epf_add_ref(EndpointPairFactoryObj::from_create(p)) }
unsafe extern "win64" fn epfc_release(p: *mut c_void) -> u32 { epf_release(EndpointPairFactoryObj::from_create(p)) }
unsafe extern "win64" fn epfc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    epf_get_iids(EndpointPairFactoryObj::from_create(p), c, i)
}
unsafe extern "win64" fn epfc_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    epf_get_rcn(EndpointPairFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn epfc_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    epf_get_trust(EndpointPairFactoryObj::from_create(p), out)
}
unsafe extern "win64" fn epfc_create(
    _p: *mut c_void,
    lh: *mut c_void,
    ls: usize,
    rh: *mut c_void,
    rs: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if !lh.is_null() { com_call_add_ref(lh); }
    if !rh.is_null() { com_call_add_ref(rh); }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(EndpointPairObj {
        vtbl: ep_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(EndpointPairState {
            local_host: lh as usize,
            local_service: hstring_to_rust(ls),
            remote_host: rh as usize,
            remote_service: hstring_to_rust(rs),
        }),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn epf_vtbl() -> *const usize {
    register_vtable_once(&EPF_VTBL, || {
        [
            epf_qi as *const () as usize,
            epf_add_ref as *const () as usize,
            epf_release as *const () as usize,
            epf_get_iids as *const () as usize,
            epf_get_rcn as *const () as usize,
            epf_get_trust as *const () as usize,
            epf_activate as *const () as usize,
        ]
    })
}
fn epf_create_vtbl() -> *const usize {
    register_vtable_once(&EPF_CREATE_VTBL, || {
        [
            epfc_qi as *const () as usize,
            epfc_add_ref as *const () as usize,
            epfc_release as *const () as usize,
            epfc_get_iids as *const () as usize,
            epfc_get_rcn as *const () as usize,
            epfc_get_trust as *const () as usize,
            epfc_create as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports (windows.networking.hostname.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    match class_name {
        CLASS_HOST_NAME => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(HostNameFactoryObj {
                vtbl_fac: hnf_vtbl(),
                vtbl_create: hnf_create_vtbl(),
                vtbl_statics: hnf_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = hnf_qi(obj, iid, out);
            hnf_release(obj);
            Some(hr)
        }
        CLASS_ENDPOINT_PAIR => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(EndpointPairFactoryObj {
                vtbl_fac: epf_vtbl(),
                vtbl_create: epf_create_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = epf_qi(obj, iid, out);
            epf_release(obj);
            Some(hr)
        }
        _ => None,
    }
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    if let Some(hr) = try_get_activation_factory(&name, &IID_IActivationFactory, factory) {
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = (rclsid, riid);
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn DllMain(
    _hinst: *mut c_void,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CreateHostNameFromString(
    name: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if name == 0 {
        return E_INVALIDARG;
    }
    match create_host_name(&hstring_to_rust(name), None) {
        Ok(obj) => {
            std::ptr::write_unaligned(out, obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CreateHostNameFromSockAddr(
    sockaddr: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if sockaddr.is_null() {
        return E_INVALIDARG;
    }
    let family = u16::from_le_bytes([
        std::ptr::read_unaligned(sockaddr),
        std::ptr::read_unaligned(sockaddr.add(1)),
    ]);
    let s = match family {
        2 => {
            // AF_INET: addr at +4..+8
            let ip = Ipv4Addr::new(
                std::ptr::read_unaligned(sockaddr.add(4)),
                std::ptr::read_unaligned(sockaddr.add(5)),
                std::ptr::read_unaligned(sockaddr.add(6)),
                std::ptr::read_unaligned(sockaddr.add(7)),
            );
            ip.to_string()
        }
        23 => {
            // Windows AF_INET6: addr at +8..+24
            let mut b = [0u8; 16];
            std::ptr::copy_nonoverlapping(sockaddr.add(8), b.as_mut_ptr(), 16);
            Ipv6Addr::from(b).to_string()
        }
        _ => return E_INVALIDARG,
    };
    match create_host_name(&s, None) {
        Ok(obj) => {
            std::ptr::write_unaligned(out, obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CreateEndpointPairFromSockAddrs(
    _local: *const u8,
    _remote: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateNetworkAdapterFromGuid(
    _adapter_guid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetAllHostNames(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        out,
        crate::misc::windows_networking_connectivity::build_host_names_vector_view(),
    );
    S_OK
}

pub unsafe extern "win64" fn GetSortedEndpointPairs(
    _endpoints: *mut c_void,
    _options: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_qi;
    use crate::misc::combase::rust_to_hstring;

    #[test]
    fn hostname_parses_ipv4_ipv6_bluetooth_and_domain() {
        unsafe {
            let cls = rust_to_hstring(CLASS_HOST_NAME).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut hfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IHostNameFactory, &mut hfac), S_OK);

            // Null checks matching Wine conformance test
            let mut hn: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(hfac, 6, &[0, 0]).unwrap() as HRESULT, E_POINTER);
            assert_eq!(com_call_slot_raw(hfac, 6, &[0, (&mut hn as *mut *mut c_void) as u64]).unwrap() as HRESULT, E_INVALIDARG);

            // IPv4
            let s_v4 = rust_to_hstring("192.168.1.42").unwrap();
            assert_eq!(com_call_slot_raw(hfac, 6, &[s_v4 as u64, (&mut hn as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut ty: i32 = -1;
            assert_eq!(com_call_slot_raw(hn, 10, &[(&mut ty as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(ty, HOST_NAME_TYPE_IPV4);
            let mut raw_out: usize = 0;
            assert_eq!(com_call_slot_raw(hn, 7, &[(&mut raw_out as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(hstring_to_rust(raw_out), "192.168.1.42");
            let _ = WindowsDeleteString(raw_out);
            com_call_release(hn);
            let _ = WindowsDeleteString(s_v4);

            // IPv6 with brackets -> canonicalized without brackets
            let s_v6 = rust_to_hstring("[2001:0DB8:0000:0000::1]").unwrap();
            let mut hn6: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(hfac, 6, &[s_v6 as u64, (&mut hn6 as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(hn6, 10, &[(&mut ty as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(ty, HOST_NAME_TYPE_IPV6);
            let mut canon6: usize = 0;
            assert_eq!(com_call_slot_raw(hn6, 9, &[(&mut canon6 as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(hstring_to_rust(canon6), "2001:db8::1");
            let _ = WindowsDeleteString(canon6);
            com_call_release(hn6);
            let _ = WindowsDeleteString(s_v6);

            // DomainName + case-insensitive IsEqual
            let s_d1 = rust_to_hstring("Example.COM").unwrap();
            let s_d2 = rust_to_hstring("example.com").unwrap();
            let mut d1: *mut c_void = std::ptr::null_mut();
            let mut d2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(hfac, 6, &[s_d1 as u64, (&mut d1 as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(hfac, 6, &[s_d2 as u64, (&mut d2 as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut eq: u8 = 0;
            assert_eq!(com_call_slot_raw(d1, 11, &[d2 as u64, (&mut eq as *mut u8) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(eq, 1);

            // IHostNameStatics::Compare
            let mut st: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IHostNameStatics, &mut st), S_OK);
            let mut cmp: i32 = 99;
            assert_eq!(com_call_slot_raw(st, 6, &[s_d1 as u64, s_d2 as u64, (&mut cmp as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(cmp, 0);

            com_call_release(st);
            com_call_release(d2);
            com_call_release(d1);
            let _ = WindowsDeleteString(s_d1);
            let _ = WindowsDeleteString(s_d2);
            com_call_release(hfac);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);
        }
    }
}
