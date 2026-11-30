// Ported from Wine 11.23 dlls/ntdsapi/ (LGPL-2.1-or-later)
//! `ntdsapi.dll`: Active Directory Domain Services client library providing
//! RFC-compliant SPN formatting and parsing (`DsMakeSpnA/W`, `DsCrackSpnA/W`,
//! `DsClientMakeSpnForTargetServerA/W`, `DsGetSpnA/W`, `DsFreeSpnArrayA/W`),
//! syntactical name cracking (`DsCrackNamesA/W`, `DsFreeNameResultA/W`),
//! RDN quoting/unquoting, and directory bind/unbind helpers.

use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::strings::{
    read_ansi_z, read_ansi_z_opt, read_wide_z, read_wide_z_opt, write_ansi_z, write_wide_z,
    DEFAULT_MAX_STR_LEN,
};
use crate::types::{
    err::*, BOOL, DWORD, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & exact Windows x64 (LLP64) structures (ntdsapi.h)
// ---------------------------------------------------------------------------

const ERROR_BUFFER_OVERFLOW: DWORD = 111;
const ERROR_NO_SUCH_DOMAIN: DWORD = 1355;

pub const DS_NAME_NO_FLAGS: DWORD = 0x0;
pub const DS_NAME_FLAG_SYNTACTICAL_ONLY: DWORD = 0x1;

pub const DS_UNKNOWN_NAME: DWORD = 0;
pub const DS_FQDN_1779_NAME: DWORD = 1;
pub const DS_NT4_ACCOUNT_NAME: DWORD = 2;
pub const DS_DISPLAY_NAME: DWORD = 3;
pub const DS_UNIQUE_ID_NAME: DWORD = 6;
pub const DS_CANONICAL_NAME: DWORD = 7;
pub const DS_USER_PRINCIPAL_NAME: DWORD = 8;
pub const DS_CANONICAL_NAME_EX: DWORD = 9;
pub const DS_SERVICE_PRINCIPAL_NAME: DWORD = 10;
pub const DS_SID_OR_SID_HISTORY_NAME: DWORD = 11;
pub const DS_DNS_DOMAIN_NAME: DWORD = 12;

pub const DS_NAME_NO_ERROR: DWORD = 0;
pub const DS_NAME_ERROR_RESOLVING: DWORD = 1;
pub const DS_NAME_ERROR_NOT_FOUND: DWORD = 2;
pub const DS_NAME_ERROR_NO_SYNTACTICAL_MAPPING: DWORD = 6;

pub const DS_SPN_DNS_HOST: DWORD = 0;
pub const DS_SPN_DN_HOST: DWORD = 1;
pub const DS_SPN_NB_HOST: DWORD = 2;
pub const DS_SPN_DOMAIN: DWORD = 3;
pub const DS_SPN_NB_DOMAIN: DWORD = 4;
pub const DS_SPN_SERVICE: DWORD = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsNameResultItemA {
    pub status: DWORD,
    pub _pad: DWORD,
    pub p_domain: LPSTR,
    pub p_name: LPSTR,
}
const _: () = assert!(std::mem::size_of::<DsNameResultItemA>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsNameResultItemW {
    pub status: DWORD,
    pub _pad: DWORD,
    pub p_domain: LPWSTR,
    pub p_name: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<DsNameResultItemW>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsNameResultA {
    pub c_items: DWORD,
    pub _pad: DWORD,
    pub r_items: *mut DsNameResultItemA,
}
const _: () = assert!(std::mem::size_of::<DsNameResultA>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsNameResultW {
    pub c_items: DWORD,
    pub _pad: DWORD,
    pub r_items: *mut DsNameResultItemW,
}
const _: () = assert!(std::mem::size_of::<DsNameResultW>() == 16);

// ---------------------------------------------------------------------------
// Internal helpers: IP address detection, SPN formatting/parsing, allocators
// ---------------------------------------------------------------------------

/// Matches `RtlIpv4StringToAddressExW(s, TRUE, ...)` (strict dotted-quad with optional `:port`).
fn is_ipv4_with_optional_port(s: &str) -> bool {
    let host = match s.split_once(':') {
        Some((h, port_str)) => {
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return false;
            }
            h
        }
        None => s,
    };
    host.parse::<Ipv4Addr>().is_ok()
}

/// Matches `RtlIpv6StringToAddressExW(s, ...)` (IPv6 with optional `%scope` and `[addr]:port`).
fn is_ipv6_with_optional_scope_or_port(s: &str) -> bool {
    let trimmed = if let Some(rest) = s.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty() {
            let Some(port_str) = after.strip_prefix(':') else {
                return false;
            };
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return false;
            }
        }
        inside
    } else {
        s
    };
    let addr_part = match trimmed.split_once('%') {
        Some((addr, scope)) => {
            if scope.is_empty() || scope.parse::<u32>().is_err() {
                return false;
            }
            addr
        }
        None => trimmed,
    };
    addr_part.parse::<Ipv6Addr>().is_ok()
}

fn is_ip_address(s: &str) -> bool {
    is_ipv4_with_optional_port(s) || is_ipv6_with_optional_scope_or_port(s)
}

fn format_spn(
    svc_class: &str,
    svc_name: &str,
    inst_name: Option<&str>,
    inst_port: u16,
    referrer: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str(svc_class);
    out.push('/');
    if let Some(inst) = inst_name {
        out.push_str(inst);
    } else {
        out.push_str(svc_name);
    }
    if inst_port != 0 {
        out.push(':');
        out.push_str(&inst_port.to_string());
    }
    if inst_name.is_some() {
        out.push('/');
        out.push_str(svc_name);
    }
    if let Some(ref_str) = referrer {
        if is_ip_address(svc_name) {
            out.push('/');
            out.push_str(ref_str);
        }
    }
    out
}

struct CrackedSpn {
    service_class: String,
    instance_name: String,
    service_name: String,
    instance_port: u16,
}

/// Parses `<service_class>/<instance_name>[:<port>][/<service_name>]`.
fn parse_spn(spn: &str) -> Option<CrackedSpn> {
    let (svc_class, rest) = spn.split_once('/')?;
    if svc_class.is_empty() || rest.is_empty() {
        return None;
    }
    let (inst_part, explicit_svc_name) = match rest.split_once('/') {
        Some((i, s)) => (i, Some(s)),
        None => (rest, None),
    };
    if inst_part.is_empty() {
        return None;
    }

    // Parse optional :port (handling bracketed IPv6 [addr]:port or host:port).
    let (inst_host, port) = if let Some(after_lbrack) = inst_part.strip_prefix('[') {
        if let Some((inside, after)) = after_lbrack.split_once(']') {
            if let Some(port_s) = after.strip_prefix(':') {
                let p = port_s.parse::<u16>().ok()?;
                (format!("[{inside}]"), p)
            } else if after.is_empty() {
                (inst_part.to_string(), 0)
            } else {
                return None;
            }
        } else {
            return None;
        }
    } else if let Some((h, p_str)) = inst_part.rsplit_once(':') {
        // Only split :port when p_str is numeric and h does not look like raw unbracketed IPv6
        // unless it's a single colon (host:port) or explicit port after IPv6%scope.
        if !h.is_empty() && !p_str.is_empty() && p_str.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(p) = p_str.parse::<u16>() {
                (h.to_string(), p)
            } else {
                return None;
            }
        } else {
            (inst_part.to_string(), 0)
        }
    } else {
        (inst_part.to_string(), 0)
    };

    let service_name = match explicit_svc_name {
        Some(s) if !s.is_empty() => s.to_string(),
        Some(_) => return None,
        None => inst_host.clone(),
    };

    Some(CrackedSpn {
        service_class: svc_class.to_string(),
        instance_name: inst_host,
        service_name,
        instance_port: port,
    })
}

fn local_computer_name() -> String {
    let cfg = crate::config::app_config().computer_name;
    if !cfg.is_empty() {
        return cfg;
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let raw = String::from_utf8_lossy(&buf[..end]);
        let short = raw.split('.').next().unwrap_or(&raw);
        if !short.is_empty() {
            return short.to_ascii_uppercase();
        }
    }
    "WORKSTATION".to_string()
}

unsafe fn alloc_wide_heap(s: &str) -> LPWSTR {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let p = crate::heap::alloc(units.len() * 2, false) as LPWSTR;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), u);
    }
    p
}

unsafe fn alloc_ansi_heap(s: &str) -> LPSTR {
    let bytes = s.as_bytes();
    let p = crate::heap::alloc(bytes.len() + 1, false) as LPSTR;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    }
    std::ptr::write_unaligned(p.add(bytes.len()), 0u8);
    p
}

/// Syntactical conversion between `DS_FQDN_1779_NAME` and `DS_CANONICAL_NAME` /
/// `DS_CANONICAL_NAME_EX` / `DS_DNS_DOMAIN_NAME`.
fn crack_name_syntactical(
    name: &str,
    offered: DWORD,
    desired: DWORD,
) -> (DWORD, Option<String>, Option<String>) {
    if offered == DS_FQDN_1779_NAME
        && matches!(
            desired,
            DS_CANONICAL_NAME | DS_CANONICAL_NAME_EX | DS_DNS_DOMAIN_NAME
        )
    {
        let mut dcs: Vec<String> = Vec::new();
        let mut rdns: Vec<String> = Vec::new();
        for part in name.split(',') {
            let trimmed = part.trim();
            let Some((k, v)) = trimmed.split_once('=') else {
                return (DS_NAME_ERROR_NO_SYNTACTICAL_MAPPING, None, None);
            };
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("DC") {
                dcs.push(v.to_string());
            } else {
                rdns.push(v.to_string());
            }
        }
        if dcs.is_empty() {
            return (DS_NAME_ERROR_NO_SYNTACTICAL_MAPPING, None, None);
        }
        let domain = dcs.join(".");
        if desired == DS_DNS_DOMAIN_NAME {
            return (DS_NAME_NO_ERROR, Some(domain.clone()), Some(domain));
        }
        rdns.reverse();
        let canon = if rdns.is_empty() {
            format!("{domain}/")
        } else if desired == DS_CANONICAL_NAME_EX {
            let last = rdns.pop().unwrap_or_default();
            if rdns.is_empty() {
                format!("{domain}\n{last}")
            } else {
                format!("{domain}/{}\n{last}", rdns.join("/"))
            }
        } else {
            format!("{domain}/{}", rdns.join("/"))
        };
        return (DS_NAME_NO_ERROR, Some(domain), Some(canon));
    }
    if offered == DS_NT4_ACCOUNT_NAME && desired == DS_NT4_ACCOUNT_NAME {
        if let Some((dom, _)) = name.split_once('\\') {
            return (
                DS_NAME_NO_ERROR,
                Some(dom.to_string()),
                Some(name.to_string()),
            );
        }
    }
    if offered == DS_USER_PRINCIPAL_NAME && desired == DS_USER_PRINCIPAL_NAME {
        if let Some((_, dom)) = name.split_once('@') {
            return (
                DS_NAME_NO_ERROR,
                Some(dom.to_string()),
                Some(name.to_string()),
            );
        }
    }
    (DS_NAME_ERROR_NO_SYNTACTICAL_MAPPING, None, None)
}

// ---------------------------------------------------------------------------
// Core SPN formatting & parsing exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DsMakeSpnW(
    svc_class: LPCWSTR,
    svc_name: LPCWSTR,
    inst_name: LPCWSTR,
    inst_port: u16,
    referrer: LPCWSTR,
    spn_length: *mut DWORD,
    spn: LPWSTR,
) -> DWORD {
    if svc_class.is_null() || svc_name.is_null() || spn_length.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cls = read_wide_z(svc_class, DEFAULT_MAX_STR_LEN);
    let name = read_wide_z(svc_name, DEFAULT_MAX_STR_LEN);
    let inst = read_wide_z_opt(inst_name, DEFAULT_MAX_STR_LEN);
    let ref_opt = read_wide_z_opt(referrer, DEFAULT_MAX_STR_LEN);
    let formatted = format_spn(&cls, &name, inst.as_deref(), inst_port, ref_opt.as_deref());
    let needed = (formatted.encode_utf16().count() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(spn_length);
    std::ptr::write_unaligned(spn_length, needed);
    if avail < needed || spn.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    write_wide_z(spn, avail as usize, &formatted);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsMakeSpnA(
    svc_class: LPCSTR,
    svc_name: LPCSTR,
    inst_name: LPCSTR,
    inst_port: u16,
    referrer: LPCSTR,
    spn_length: *mut DWORD,
    spn: LPSTR,
) -> DWORD {
    if svc_class.is_null() || svc_name.is_null() || spn_length.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cls = read_ansi_z(svc_class, DEFAULT_MAX_STR_LEN);
    let name = read_ansi_z(svc_name, DEFAULT_MAX_STR_LEN);
    let inst = read_ansi_z_opt(inst_name, DEFAULT_MAX_STR_LEN);
    let ref_opt = read_ansi_z_opt(referrer, DEFAULT_MAX_STR_LEN);
    let formatted = format_spn(&cls, &name, inst.as_deref(), inst_port, ref_opt.as_deref());
    let needed = (formatted.len() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(spn_length);
    std::ptr::write_unaligned(spn_length, needed);
    if avail < needed || spn.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    write_ansi_z(spn, avail as usize, &formatted);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsClientMakeSpnForTargetServerW(
    class: LPCWSTR,
    name: LPCWSTR,
    buflen: *mut DWORD,
    buf: LPWSTR,
) -> DWORD {
    if class.is_null() || name.is_null() || buflen.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cls = read_wide_z(class, DEFAULT_MAX_STR_LEN);
    let target = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let formatted = format!("{cls}/{target}");
    let needed = (formatted.encode_utf16().count() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(buflen);
    std::ptr::write_unaligned(buflen, needed);
    if avail < needed || buf.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    write_wide_z(buf, avail as usize, &formatted);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsClientMakeSpnForTargetServerA(
    class: LPCSTR,
    name: LPCSTR,
    buflen: *mut DWORD,
    buf: LPSTR,
) -> DWORD {
    if class.is_null() || name.is_null() || buflen.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cls = read_ansi_z(class, DEFAULT_MAX_STR_LEN);
    let target = read_ansi_z(name, DEFAULT_MAX_STR_LEN);
    let formatted = format!("{cls}/{target}");
    let needed = (formatted.len() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(buflen);
    std::ptr::write_unaligned(buflen, needed);
    if avail < needed || buf.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    write_ansi_z(buf, avail as usize, &formatted);
    ERROR_SUCCESS
}

unsafe fn write_cracked_w(
    val: &str,
    pc_len: *mut DWORD,
    out_buf: LPWSTR,
    overflow: &mut bool,
) {
    if pc_len.is_null() {
        return;
    }
    let needed = (val.encode_utf16().count() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(pc_len);
    std::ptr::write_unaligned(pc_len, needed);
    if out_buf.is_null() {
        return;
    }
    if avail < needed {
        *overflow = true;
    } else {
        write_wide_z(out_buf, avail as usize, val);
    }
}

unsafe fn write_cracked_a(val: &str, pc_len: *mut DWORD, out_buf: LPSTR, overflow: &mut bool) {
    if pc_len.is_null() {
        return;
    }
    let needed = (val.len() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(pc_len);
    std::ptr::write_unaligned(pc_len, needed);
    if out_buf.is_null() {
        return;
    }
    if avail < needed {
        *overflow = true;
    } else {
        write_ansi_z(out_buf, avail as usize, val);
    }
}

pub unsafe extern "win64" fn DsCrackSpnW(
    psz_spn: LPCWSTR,
    pc_service_class: *mut DWORD,
    service_class: LPWSTR,
    pc_service_name: *mut DWORD,
    service_name: LPWSTR,
    pc_instance_name: *mut DWORD,
    instance_name: LPWSTR,
    p_instance_port: *mut u16,
) -> DWORD {
    if psz_spn.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let spn = read_wide_z(psz_spn, DEFAULT_MAX_STR_LEN);
    let Some(cracked) = parse_spn(&spn) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut overflow = false;
    write_cracked_w(&cracked.service_class, pc_service_class, service_class, &mut overflow);
    write_cracked_w(&cracked.service_name, pc_service_name, service_name, &mut overflow);
    write_cracked_w(&cracked.instance_name, pc_instance_name, instance_name, &mut overflow);
    if !p_instance_port.is_null() {
        std::ptr::write_unaligned(p_instance_port, cracked.instance_port);
    }
    if overflow {
        ERROR_BUFFER_OVERFLOW
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn DsCrackSpnA(
    psz_spn: LPCSTR,
    pc_service_class: *mut DWORD,
    service_class: LPSTR,
    pc_service_name: *mut DWORD,
    service_name: LPSTR,
    pc_instance_name: *mut DWORD,
    instance_name: LPSTR,
    p_instance_port: *mut u16,
) -> DWORD {
    if psz_spn.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let spn = read_ansi_z(psz_spn, DEFAULT_MAX_STR_LEN);
    let Some(cracked) = parse_spn(&spn) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut overflow = false;
    write_cracked_a(&cracked.service_class, pc_service_class, service_class, &mut overflow);
    write_cracked_a(&cracked.service_name, pc_service_name, service_name, &mut overflow);
    write_cracked_a(&cracked.instance_name, pc_instance_name, instance_name, &mut overflow);
    if !p_instance_port.is_null() {
        std::ptr::write_unaligned(p_instance_port, cracked.instance_port);
    }
    if overflow {
        ERROR_BUFFER_OVERFLOW
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn DsCrackSpn2W(
    psz_spn: LPCWSTR,
    c_spn: DWORD,
    pc_service_class: *mut DWORD,
    service_class: LPWSTR,
    pc_service_name: *mut DWORD,
    service_name: LPWSTR,
    pc_instance_name: *mut DWORD,
    instance_name: LPWSTR,
    p_instance_port: *mut u16,
) -> DWORD {
    if psz_spn.is_null() || c_spn == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let spn = crate::strings::read_wide_len(psz_spn, c_spn as usize);
    let Some(cracked) = parse_spn(&spn) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut overflow = false;
    write_cracked_w(&cracked.service_class, pc_service_class, service_class, &mut overflow);
    write_cracked_w(&cracked.service_name, pc_service_name, service_name, &mut overflow);
    write_cracked_w(&cracked.instance_name, pc_instance_name, instance_name, &mut overflow);
    if !p_instance_port.is_null() {
        std::ptr::write_unaligned(p_instance_port, cracked.instance_port);
    }
    if overflow {
        ERROR_BUFFER_OVERFLOW
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn DsCrackSpn2A(
    psz_spn: LPCSTR,
    c_spn: DWORD,
    pc_service_class: *mut DWORD,
    service_class: LPSTR,
    pc_service_name: *mut DWORD,
    service_name: LPSTR,
    pc_instance_name: *mut DWORD,
    instance_name: LPSTR,
    p_instance_port: *mut u16,
) -> DWORD {
    if psz_spn.is_null() || c_spn == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let spn = crate::strings::read_ansi_len(psz_spn, c_spn as usize);
    let Some(cracked) = parse_spn(&spn) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut overflow = false;
    write_cracked_a(&cracked.service_class, pc_service_class, service_class, &mut overflow);
    write_cracked_a(&cracked.service_name, pc_service_name, service_name, &mut overflow);
    write_cracked_a(&cracked.instance_name, pc_instance_name, instance_name, &mut overflow);
    if !p_instance_port.is_null() {
        std::ptr::write_unaligned(p_instance_port, cracked.instance_port);
    }
    if overflow {
        ERROR_BUFFER_OVERFLOW
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn DsCrackSpn3W(
    psz_spn: LPCWSTR,
    c_spn: DWORD,
    pc_host_name: *mut DWORD,
    host_name: LPWSTR,
    pc_instance_name: *mut DWORD,
    instance_name: LPWSTR,
    p_port_number: *mut u16,
    pc_domain_name: *mut DWORD,
    domain_name: LPWSTR,
    pc_realm_name: *mut DWORD,
    realm_name: LPWSTR,
) -> DWORD {
    if psz_spn.is_null() || c_spn == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let spn = crate::strings::read_wide_len(psz_spn, c_spn as usize);
    let Some(cracked) = parse_spn(&spn) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut overflow = false;
    write_cracked_w(&cracked.instance_name, pc_host_name, host_name, &mut overflow);
    write_cracked_w(&cracked.service_class, pc_instance_name, instance_name, &mut overflow);
    write_cracked_w(&cracked.service_name, pc_domain_name, domain_name, &mut overflow);
    write_cracked_w("", pc_realm_name, realm_name, &mut overflow);
    if !p_port_number.is_null() {
        std::ptr::write_unaligned(p_port_number, cracked.instance_port);
    }
    if overflow {
        ERROR_BUFFER_OVERFLOW
    } else {
        ERROR_SUCCESS
    }
}

// ---------------------------------------------------------------------------
// DsGetSpnA/W & DsFreeSpnArrayA/W
// ---------------------------------------------------------------------------

fn build_spn_list(
    service_type: DWORD,
    service_class: &str,
    service_name: Option<&str>,
    instance_port: u16,
    instances: &[String],
    ports: Option<&[u16]>,
) -> Result<Vec<String>, DWORD> {
    if service_class.is_empty() || service_type > DS_SPN_SERVICE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let default_host = local_computer_name();
    let svc_name = service_name
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_host);

    if instances.is_empty() {
        return Ok(vec![format_spn(
            service_class,
            svc_name,
            None,
            instance_port,
            None,
        )]);
    }

    let mut out = Vec::with_capacity(instances.len());
    for (i, inst) in instances.iter().enumerate() {
        let port = ports.and_then(|ps| ps.get(i).copied()).unwrap_or(instance_port);
        let spn = match service_type {
            DS_SPN_DNS_HOST | DS_SPN_NB_HOST => {
                format_spn(service_class, inst, None, port, None)
            }
            _ => format_spn(service_class, svc_name, Some(inst), port, None),
        };
        out.push(spn);
    }
    Ok(out)
}

pub unsafe extern "win64" fn DsGetSpnW(
    service_type: DWORD,
    service_class: LPCWSTR,
    service_name: LPCWSTR,
    instance_port: u16,
    c_instance_names: u16,
    p_instance_names: *const LPCWSTR,
    p_instance_ports: *const u16,
    pc_spn: *mut DWORD,
    prpsz_spn: *mut *mut LPWSTR,
) -> DWORD {
    if service_class.is_null() || pc_spn.is_null() || prpsz_spn.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pc_spn, 0);
    std::ptr::write_unaligned(prpsz_spn, std::ptr::null_mut());
    if c_instance_names > 0 && p_instance_names.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let cls = read_wide_z(service_class, DEFAULT_MAX_STR_LEN);
    let sname = read_wide_z_opt(service_name, DEFAULT_MAX_STR_LEN);
    let mut insts = Vec::with_capacity(c_instance_names as usize);
    for i in 0..(c_instance_names as usize) {
        let ptr = std::ptr::read_unaligned(p_instance_names.add(i));
        insts.push(read_wide_z(ptr, DEFAULT_MAX_STR_LEN));
    }
    let ports = if !p_instance_ports.is_null() && c_instance_names > 0 {
        let mut v = Vec::with_capacity(c_instance_names as usize);
        for i in 0..(c_instance_names as usize) {
            v.push(std::ptr::read_unaligned(p_instance_ports.add(i)));
        }
        Some(v)
    } else {
        None
    };

    let list = match build_spn_list(
        service_type,
        &cls,
        sname.as_deref(),
        instance_port,
        &insts,
        ports.as_deref(),
    ) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let arr = crate::heap::alloc(list.len() * std::mem::size_of::<LPWSTR>(), true) as *mut LPWSTR;
    if arr.is_null() {
        return ERROR_OUTOFMEMORY;
    }
    for (i, s) in list.iter().enumerate() {
        let ws = alloc_wide_heap(s);
        if ws.is_null() {
            DsFreeSpnArrayW(i as DWORD, arr);
            return ERROR_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(arr.add(i), ws);
    }
    std::ptr::write_unaligned(pc_spn, list.len() as DWORD);
    std::ptr::write_unaligned(prpsz_spn, arr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsGetSpnA(
    service_type: DWORD,
    service_class: LPCSTR,
    service_name: LPCSTR,
    instance_port: u16,
    c_instance_names: u16,
    p_instance_names: *const LPCSTR,
    p_instance_ports: *const u16,
    pc_spn: *mut DWORD,
    prpsz_spn: *mut *mut LPSTR,
) -> DWORD {
    if service_class.is_null() || pc_spn.is_null() || prpsz_spn.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pc_spn, 0);
    std::ptr::write_unaligned(prpsz_spn, std::ptr::null_mut());
    if c_instance_names > 0 && p_instance_names.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let cls = read_ansi_z(service_class, DEFAULT_MAX_STR_LEN);
    let sname = read_ansi_z_opt(service_name, DEFAULT_MAX_STR_LEN);
    let mut insts = Vec::with_capacity(c_instance_names as usize);
    for i in 0..(c_instance_names as usize) {
        let ptr = std::ptr::read_unaligned(p_instance_names.add(i));
        insts.push(read_ansi_z(ptr, DEFAULT_MAX_STR_LEN));
    }
    let ports = if !p_instance_ports.is_null() && c_instance_names > 0 {
        let mut v = Vec::with_capacity(c_instance_names as usize);
        for i in 0..(c_instance_names as usize) {
            v.push(std::ptr::read_unaligned(p_instance_ports.add(i)));
        }
        Some(v)
    } else {
        None
    };

    let list = match build_spn_list(
        service_type,
        &cls,
        sname.as_deref(),
        instance_port,
        &insts,
        ports.as_deref(),
    ) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let arr = crate::heap::alloc(list.len() * std::mem::size_of::<LPSTR>(), true) as *mut LPSTR;
    if arr.is_null() {
        return ERROR_OUTOFMEMORY;
    }
    for (i, s) in list.iter().enumerate() {
        let cs = alloc_ansi_heap(s);
        if cs.is_null() {
            DsFreeSpnArrayA(i as DWORD, arr);
            return ERROR_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(arr.add(i), cs);
    }
    std::ptr::write_unaligned(pc_spn, list.len() as DWORD);
    std::ptr::write_unaligned(prpsz_spn, arr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsFreeSpnArrayW(c_spn: DWORD, rpsz_spn: *mut LPWSTR) {
    if rpsz_spn.is_null() {
        return;
    }
    for i in 0..(c_spn as usize) {
        let s = std::ptr::read_unaligned(rpsz_spn.add(i));
        if !s.is_null() {
            crate::heap::free(s as LPVOID);
        }
    }
    crate::heap::free(rpsz_spn as LPVOID);
}

pub unsafe extern "win64" fn DsFreeSpnArrayA(c_spn: DWORD, rpsz_spn: *mut LPSTR) {
    if rpsz_spn.is_null() {
        return;
    }
    for i in 0..(c_spn as usize) {
        let s = std::ptr::read_unaligned(rpsz_spn.add(i));
        if !s.is_null() {
            crate::heap::free(s as LPVOID);
        }
    }
    crate::heap::free(rpsz_spn as LPVOID);
}

// ---------------------------------------------------------------------------
// DsBind / DsUnBind / DsCrackNames / DsFreeNameResult
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DsBindA(
    _controller: LPCSTR,
    _domain: LPCSTR,
    handle: *mut HANDLE,
) -> DWORD {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(handle, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsBindW(
    _controller: LPCWSTR,
    _domain: LPCWSTR,
    handle: *mut HANDLE,
) -> DWORD {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(handle, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsBindWithCredA(
    _controller: LPCSTR,
    _domain: LPCSTR,
    _cred: HANDLE,
    handle: *mut HANDLE,
) -> DWORD {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(handle, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsBindWithCredW(
    _controller: LPCWSTR,
    _domain: LPCWSTR,
    _cred: HANDLE,
    handle: *mut HANDLE,
) -> DWORD {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(handle, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsBindWithSpnA(
    _controller: LPCSTR,
    _domain: LPCSTR,
    _cred: HANDLE,
    _spn: LPCSTR,
    handle: *mut HANDLE,
) -> DWORD {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(handle, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsBindWithSpnW(
    _controller: LPCWSTR,
    _domain: LPCWSTR,
    _cred: HANDLE,
    _spn: LPCWSTR,
    handle: *mut HANDLE,
) -> DWORD {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(handle, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsUnBindW(ph_ds: *mut HANDLE) -> DWORD {
    if ph_ds.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_ds, std::ptr::null_mut());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsUnBindA(ph_ds: *mut HANDLE) -> DWORD {
    DsUnBindW(ph_ds)
}

pub unsafe extern "win64" fn DsCrackNamesW(
    handle: HANDLE,
    flags: DWORD,
    offered: DWORD,
    desired: DWORD,
    num: DWORD,
    names: *const LPCWSTR,
    result: *mut *mut DsNameResultW,
) -> DWORD {
    if result.is_null() || (num > 0 && names.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(result, std::ptr::null_mut());
    let syntactical = (flags & DS_NAME_FLAG_SYNTACTICAL_ONLY) != 0;
    if !syntactical && handle.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if !syntactical {
        return ERROR_NO_SUCH_DOMAIN;
    }

    let res = crate::heap::alloc(std::mem::size_of::<DsNameResultW>(), true) as *mut DsNameResultW;
    if res.is_null() {
        return ERROR_OUTOFMEMORY;
    }
    let items = if num > 0 {
        let p = crate::heap::alloc(
            (num as usize) * std::mem::size_of::<DsNameResultItemW>(),
            true,
        ) as *mut DsNameResultItemW;
        if p.is_null() {
            crate::heap::free(res as LPVOID);
            return ERROR_OUTOFMEMORY;
        }
        p
    } else {
        std::ptr::null_mut()
    };

    for i in 0..(num as usize) {
        let raw_ptr = std::ptr::read_unaligned(names.add(i));
        let input = read_wide_z(raw_ptr, DEFAULT_MAX_STR_LEN);
        let (st, dom, mapped) = crack_name_syntactical(&input, offered, desired);
        let item = DsNameResultItemW {
            status: st,
            _pad: 0,
            p_domain: dom
                .as_deref()
                .map_or(std::ptr::null_mut(), |s| alloc_wide_heap(s)),
            p_name: mapped
                .as_deref()
                .map_or(std::ptr::null_mut(), |s| alloc_wide_heap(s)),
        };
        std::ptr::write_unaligned(items.add(i), item);
    }

    std::ptr::write_unaligned(
        res,
        DsNameResultW {
            c_items: num,
            _pad: 0,
            r_items: items,
        },
    );
    std::ptr::write_unaligned(result, res);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsCrackNamesA(
    handle: HANDLE,
    flags: DWORD,
    offered: DWORD,
    desired: DWORD,
    num: DWORD,
    names: *const LPCSTR,
    result: *mut *mut DsNameResultA,
) -> DWORD {
    if result.is_null() || (num > 0 && names.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(result, std::ptr::null_mut());
    let syntactical = (flags & DS_NAME_FLAG_SYNTACTICAL_ONLY) != 0;
    if !syntactical && handle.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if !syntactical {
        return ERROR_NO_SUCH_DOMAIN;
    }

    let res = crate::heap::alloc(std::mem::size_of::<DsNameResultA>(), true) as *mut DsNameResultA;
    if res.is_null() {
        return ERROR_OUTOFMEMORY;
    }
    let items = if num > 0 {
        let p = crate::heap::alloc(
            (num as usize) * std::mem::size_of::<DsNameResultItemA>(),
            true,
        ) as *mut DsNameResultItemA;
        if p.is_null() {
            crate::heap::free(res as LPVOID);
            return ERROR_OUTOFMEMORY;
        }
        p
    } else {
        std::ptr::null_mut()
    };

    for i in 0..(num as usize) {
        let raw_ptr = std::ptr::read_unaligned(names.add(i));
        let input = read_ansi_z(raw_ptr, DEFAULT_MAX_STR_LEN);
        let (st, dom, mapped) = crack_name_syntactical(&input, offered, desired);
        let item = DsNameResultItemA {
            status: st,
            _pad: 0,
            p_domain: dom
                .as_deref()
                .map_or(std::ptr::null_mut(), |s| alloc_ansi_heap(s)),
            p_name: mapped
                .as_deref()
                .map_or(std::ptr::null_mut(), |s| alloc_ansi_heap(s)),
        };
        std::ptr::write_unaligned(items.add(i), item);
    }

    std::ptr::write_unaligned(
        res,
        DsNameResultA {
            c_items: num,
            _pad: 0,
            r_items: items,
        },
    );
    std::ptr::write_unaligned(result, res);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsFreeNameResultW(p_result: *mut DsNameResultW) {
    if p_result.is_null() {
        return;
    }
    let r = std::ptr::read_unaligned(p_result);
    if !r.r_items.is_null() {
        for i in 0..(r.c_items as usize) {
            let item = std::ptr::read_unaligned(r.r_items.add(i));
            if !item.p_domain.is_null() {
                crate::heap::free(item.p_domain as LPVOID);
            }
            if !item.p_name.is_null() {
                crate::heap::free(item.p_name as LPVOID);
            }
        }
        crate::heap::free(r.r_items as LPVOID);
    }
    crate::heap::free(p_result as LPVOID);
}

pub unsafe extern "win64" fn DsFreeNameResultA(p_result: *mut DsNameResultA) {
    if p_result.is_null() {
        return;
    }
    let r = std::ptr::read_unaligned(p_result);
    if !r.r_items.is_null() {
        for i in 0..(r.c_items as usize) {
            let item = std::ptr::read_unaligned(r.r_items.add(i));
            if !item.p_domain.is_null() {
                crate::heap::free(item.p_domain as LPVOID);
            }
            if !item.p_name.is_null() {
                crate::heap::free(item.p_name as LPVOID);
            }
        }
        crate::heap::free(r.r_items as LPVOID);
    }
    crate::heap::free(p_result as LPVOID);
}

// ---------------------------------------------------------------------------
// RDN quoting / unquoting helpers (RFC 2253)
// ---------------------------------------------------------------------------

fn quote_rdn_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let chars: Vec<char> = input.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let escape = matches!(c, ',' | '+' | '"' | '\\' | '<' | '>' | ';')
            || (i == 0 && (c == ' ' || c == '#'))
            || (i + 1 == chars.len() && c == ' ');
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn unquote_rdn_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub unsafe extern "win64" fn DsQuoteRdnValueW(
    unquoted_len: DWORD,
    unquoted: LPCWSTR,
    quoted_len: *mut DWORD,
    quoted: LPWSTR,
) -> DWORD {
    if quoted_len.is_null() || (unquoted_len > 0 && unquoted.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let src = crate::strings::read_wide_len(unquoted, unquoted_len as usize);
    let q = quote_rdn_str(&src);
    let units: Vec<u16> = q.encode_utf16().collect();
    let avail = std::ptr::read_unaligned(quoted_len);
    std::ptr::write_unaligned(quoted_len, units.len() as DWORD);
    if (avail as usize) < units.len() || quoted.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(quoted.add(i), u);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsQuoteRdnValueA(
    unquoted_len: DWORD,
    unquoted: LPCSTR,
    quoted_len: *mut DWORD,
    quoted: LPSTR,
) -> DWORD {
    if quoted_len.is_null() || (unquoted_len > 0 && unquoted.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let src = crate::strings::read_ansi_len(unquoted, unquoted_len as usize);
    let q = quote_rdn_str(&src);
    let bytes = q.as_bytes();
    let avail = std::ptr::read_unaligned(quoted_len);
    std::ptr::write_unaligned(quoted_len, bytes.len() as DWORD);
    if (avail as usize) < bytes.len() || quoted.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), quoted, bytes.len());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsUnquoteRdnValueW(
    quoted_len: DWORD,
    quoted: LPCWSTR,
    unquoted_len: *mut DWORD,
    unquoted: LPWSTR,
) -> DWORD {
    if unquoted_len.is_null() || (quoted_len > 0 && quoted.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let src = crate::strings::read_wide_len(quoted, quoted_len as usize);
    let u = unquote_rdn_str(&src);
    let units: Vec<u16> = u.encode_utf16().collect();
    let avail = std::ptr::read_unaligned(unquoted_len);
    std::ptr::write_unaligned(unquoted_len, units.len() as DWORD);
    if (avail as usize) < units.len() || unquoted.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    for (i, &ch) in units.iter().enumerate() {
        std::ptr::write_unaligned(unquoted.add(i), ch);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DsUnquoteRdnValueA(
    quoted_len: DWORD,
    quoted: LPCSTR,
    unquoted_len: *mut DWORD,
    unquoted: LPSTR,
) -> DWORD {
    if unquoted_len.is_null() || (quoted_len > 0 && quoted.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let src = crate::strings::read_ansi_len(quoted, quoted_len as usize);
    let u = unquote_rdn_str(&src);
    let bytes = u.as_bytes();
    let avail = std::ptr::read_unaligned(unquoted_len);
    std::ptr::write_unaligned(unquoted_len, bytes.len() as DWORD);
    if (avail as usize) < bytes.len() || unquoted.is_null() {
        return ERROR_BUFFER_OVERFLOW;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), unquoted, bytes.len());
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Remaining ntdsapi.spec exports (honest documented error codes)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DsAddSidHistoryA(_h: HANDLE, _f: DWORD, _sd: LPCSTR, _sp: LPCSTR, _sdc: LPCSTR, _c: HANDLE, _dd: LPCSTR, _dp: LPCSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsAddSidHistoryW(_h: HANDLE, _f: DWORD, _sd: LPCWSTR, _sp: LPCWSTR, _sdc: LPCWSTR, _c: HANDLE, _dd: LPCWSTR, _dp: LPCWSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsCrackUnquotedMangledRdnA(_r: LPCSTR, _l: DWORD, _g: *mut c_void, _f: *mut DWORD) -> BOOL { FALSE }
pub unsafe extern "win64" fn DsCrackUnquotedMangledRdnW(_r: LPCWSTR, _l: DWORD, _g: *mut c_void, _f: *mut DWORD) -> BOOL { FALSE }
pub unsafe extern "win64" fn DsFreeDomainControllerInfoA(_l: DWORD, _c: DWORD, p: LPVOID) { if !p.is_null() { crate::heap::free(p); } }
pub unsafe extern "win64" fn DsFreeDomainControllerInfoW(_l: DWORD, _c: DWORD, p: LPVOID) { if !p.is_null() { crate::heap::free(p); } }
pub unsafe extern "win64" fn DsFreePasswordCredentials(auth: HANDLE) { if !auth.is_null() { crate::heap::free(auth); } }
pub unsafe extern "win64" fn DsFreeSchemaGuidMapA(p: LPVOID) { if !p.is_null() { crate::heap::free(p); } }
pub unsafe extern "win64" fn DsFreeSchemaGuidMapW(p: LPVOID) { if !p.is_null() { crate::heap::free(p); } }
pub unsafe extern "win64" fn DsGetDomainControllerInfoA(_h: HANDLE, _d: LPCSTR, _l: DWORD, c: *mut DWORD, info: *mut LPVOID) -> DWORD {
    if !c.is_null() { std::ptr::write_unaligned(c, 0); }
    if !info.is_null() { std::ptr::write_unaligned(info, std::ptr::null_mut()); }
    ERROR_NO_SUCH_DOMAIN
}
pub unsafe extern "win64" fn DsGetDomainControllerInfoW(_h: HANDLE, _d: LPCWSTR, _l: DWORD, c: *mut DWORD, info: *mut LPVOID) -> DWORD {
    if !c.is_null() { std::ptr::write_unaligned(c, 0); }
    if !info.is_null() { std::ptr::write_unaligned(info, std::ptr::null_mut()); }
    ERROR_NO_SUCH_DOMAIN
}
pub unsafe extern "win64" fn DsGetRdnW(_dn: *mut LPCWSTR, _cdn: *mut DWORD, _key: *mut LPCWSTR, _ckey: *mut DWORD, _val: *mut LPCWSTR, _cval: *mut DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsInheritSecurityIdentityA(_h: HANDLE, _f: DWORD, _s: LPCSTR, _d: LPCSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsInheritSecurityIdentityW(_h: HANDLE, _f: DWORD, _s: LPCWSTR, _d: LPCWSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsIsMangledDnA(dn: LPCSTR, _f: DWORD) -> BOOL {
    if dn.is_null() { return FALSE; }
    let s = read_ansi_z(dn, DEFAULT_MAX_STR_LEN);
    if s.contains("\nDEL:") || s.contains("\nCNF:") { TRUE } else { FALSE }
}
pub unsafe extern "win64" fn DsIsMangledDnW(dn: LPCWSTR, _f: DWORD) -> BOOL {
    if dn.is_null() { return FALSE; }
    let s = read_wide_z(dn, DEFAULT_MAX_STR_LEN);
    if s.contains("\nDEL:") || s.contains("\nCNF:") { TRUE } else { FALSE }
}
pub unsafe extern "win64" fn DsIsMangledRdnValueA(rdn: LPCSTR, len: DWORD, _f: DWORD) -> BOOL {
    if rdn.is_null() || len == 0 { return FALSE; }
    let s = crate::strings::read_ansi_len(rdn, len as usize);
    if s.contains("\nDEL:") || s.contains("\nCNF:") { TRUE } else { FALSE }
}
pub unsafe extern "win64" fn DsIsMangledRdnValueW(rdn: LPCWSTR, len: DWORD, _f: DWORD) -> BOOL {
    if rdn.is_null() || len == 0 { return FALSE; }
    let s = crate::strings::read_wide_len(rdn, len as usize);
    if s.contains("\nDEL:") || s.contains("\nCNF:") { TRUE } else { FALSE }
}
pub unsafe extern "win64" fn DsListDomainsInSiteA(_h: HANDLE, _s: LPCSTR, r: *mut *mut DsNameResultA) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListDomainsInSiteW(_h: HANDLE, _s: LPCWSTR, r: *mut *mut DsNameResultW) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListInfoForServerA(_h: HANDLE, _s: LPCSTR, r: *mut *mut DsNameResultA) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListInfoForServerW(_h: HANDLE, _s: LPCWSTR, r: *mut *mut DsNameResultW) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListRolesA(_h: HANDLE, r: *mut *mut DsNameResultA) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListRolesW(_h: HANDLE, r: *mut *mut DsNameResultW) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListServersForDomainInSiteA(_h: HANDLE, _d: LPCSTR, _s: LPCSTR, r: *mut *mut DsNameResultA) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListServersForDomainInSiteW(_h: HANDLE, _d: LPCWSTR, _s: LPCWSTR, r: *mut *mut DsNameResultW) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListServersInSiteA(_h: HANDLE, _s: LPCSTR, r: *mut *mut DsNameResultA) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListServersInSiteW(_h: HANDLE, _s: LPCWSTR, r: *mut *mut DsNameResultW) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListSitesA(_h: HANDLE, r: *mut *mut DsNameResultA) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsListSitesW(_h: HANDLE, r: *mut *mut DsNameResultW) -> DWORD { if !r.is_null() { std::ptr::write_unaligned(r, std::ptr::null_mut()); } ERROR_NO_SUCH_DOMAIN }
pub unsafe extern "win64" fn DsLogEntry(_a: DWORD, _b: DWORD, _c: LPCWSTR, _d: LPCWSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsMakePasswordCredentialsA(_u: LPCSTR, _d: LPCSTR, _p: LPCSTR, out: *mut HANDLE) -> DWORD { if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); } ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsMakePasswordCredentialsW(_u: LPCWSTR, _d: LPCWSTR, _p: LPCWSTR, out: *mut HANDLE) -> DWORD { if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); } ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsMapSchemaGuidsA(_h: HANDLE, _c: DWORD, _g: *const c_void, m: *mut LPVOID) -> DWORD { if !m.is_null() { std::ptr::write_unaligned(m, std::ptr::null_mut()); } ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsMapSchemaGuidsW(_h: HANDLE, _c: DWORD, _g: *const c_void, m: *mut LPVOID) -> DWORD { if !m.is_null() { std::ptr::write_unaligned(m, std::ptr::null_mut()); } ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsRemoveDsDomainA(_h: HANDLE, _d: LPCSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsRemoveDsDomainW(_h: HANDLE, _d: LPCWSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsRemoveDsServerA(_h: HANDLE, _s: LPCSTR, _d: LPCSTR, _l: *mut BOOL, _c: BOOL) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsRemoveDsServerW(_h: HANDLE, _s: LPCWSTR, _d: LPCWSTR, _l: *mut BOOL, _c: BOOL) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaAddA(_h: HANDLE, _nc: LPCSTR, _s: LPCSTR, _t: LPCSTR, _sa: LPCSTR, _c: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaAddW(_h: HANDLE, _nc: LPCWSTR, _s: LPCWSTR, _t: LPCWSTR, _sa: LPCWSTR, _c: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaConsistencyCheck(_h: HANDLE, _t: DWORD, _f: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaDelA(_h: HANDLE, _nc: LPCSTR, _s: LPCSTR, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaDelW(_h: HANDLE, _nc: LPCWSTR, _s: LPCWSTR, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaFreeInfo(_t: DWORD, p: LPVOID) { if !p.is_null() { crate::heap::free(p); } }
pub unsafe extern "win64" fn DsReplicaGetInfoW(_h: HANDLE, _t: DWORD, _o: LPCWSTR, _g: *const c_void, info: *mut LPVOID) -> DWORD { if !info.is_null() { std::ptr::write_unaligned(info, std::ptr::null_mut()); } ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaGetInfo2W(_h: HANDLE, _t: DWORD, _o: LPCWSTR, _g: *const c_void, _a: LPCWSTR, _v: LPCWSTR, _f: DWORD, _c: DWORD, info: *mut LPVOID) -> DWORD { if !info.is_null() { std::ptr::write_unaligned(info, std::ptr::null_mut()); } ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaModifyA(_h: HANDLE, _nc: LPCSTR, _g: *const c_void, _t: LPCSTR, _sa: LPCSTR, _s: *const c_void, _r: DWORD, _f: DWORD, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaModifyW(_h: HANDLE, _nc: LPCWSTR, _g: *const c_void, _t: LPCWSTR, _sa: LPCWSTR, _s: *const c_void, _r: DWORD, _f: DWORD, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaSyncA(_h: HANDLE, _nc: LPCSTR, _g: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaSyncW(_h: HANDLE, _nc: LPCWSTR, _g: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaSyncAllA(_h: HANDLE, _nc: LPCSTR, _f: DWORD, _cb: *const c_void, _d: LPVOID, _e: *mut LPVOID) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaSyncAllW(_h: HANDLE, _nc: LPCWSTR, _f: DWORD, _cb: *const c_void, _d: LPVOID, _e: *mut LPVOID) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaUpdateRefsA(_h: HANDLE, _nc: LPCSTR, _d: LPCSTR, _g: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaUpdateRefsW(_h: HANDLE, _nc: LPCWSTR, _d: LPCWSTR, _g: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaVerifyObjectsA(_h: HANDLE, _nc: LPCSTR, _g: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsReplicaVerifyObjectsW(_h: HANDLE, _nc: LPCWSTR, _g: *const c_void, _o: DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsServerRegisterSpnA(_op: DWORD, _cls: LPCSTR, _dn: LPCSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsServerRegisterSpnW(_op: DWORD, _cls: LPCWSTR, _dn: LPCWSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsWriteAccountSpnA(_h: HANDLE, _op: DWORD, _a: LPCSTR, _c: DWORD, _s: *const LPCSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsWriteAccountSpnW(_h: HANDLE, _op: DWORD, _a: LPCWSTR, _c: DWORD, _s: *const LPCWSTR) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsaopBind(_a: LPCWSTR, _b: *mut HANDLE) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsaopBindWithCred(_a: LPCWSTR, _b: HANDLE, _c: *mut HANDLE) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsaopBindWithSpn(_a: LPCWSTR, _b: LPCWSTR, _c: HANDLE, _d: *mut HANDLE) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsaopExecuteScript(_h: HANDLE, _cb: DWORD, _p: *const u8, _o: *mut DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsaopPrepareScript(_h: HANDLE, _o: *mut DWORD) -> DWORD { ERROR_CALL_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn DsaopUnBind(ph: *mut HANDLE) -> DWORD { DsUnBindW(ph) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn ds_make_spn_matches_wine_conformance() {
        unsafe {
            let mut spn_w = [0u16; 256];
            let mut spn_a = [0u8; 256];

            // Null checks.
            let mut len = 256u32;
            assert_eq!(
                DsMakeSpnW(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &mut len,
                    spn_w.as_mut_ptr(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DsMakeSpnA(
                    std::ptr::null(),
                    c"host".as_ptr() as LPCSTR,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &mut len,
                    spn_a.as_mut_ptr(),
                ),
                ERROR_INVALID_PARAMETER
            );

            // Standard cases mirroring Wine ntdsapi/tests/ntdsapi.c.
            let cases: &[(&str, &str, Option<&str>, u16, Option<&str>, &str)] = &[
                ("class", "host", None, 0, None, "class/host"),
                ("class", "host", Some("instance"), 0, None, "class/instance/host"),
                ("class", "host", Some("instance"), 555, None, "class/instance:555/host"),
                (
                    "class",
                    "host",
                    Some("instance"),
                    555,
                    Some("referrer"),
                    "class/instance:555/host",
                ),
                ("class", "host", None, 555, Some("referrer"), "class/host:555"),
                (
                    "class",
                    "127.0.0.1",
                    None,
                    555,
                    Some("referrer"),
                    "class/127.0.0.1:555/referrer",
                ),
                (
                    "class",
                    "127.0.0.1:22",
                    None,
                    555,
                    Some("referrer"),
                    "class/127.0.0.1:22:555/referrer",
                ),
                (
                    "class",
                    "127.0.0.1garbage",
                    None,
                    555,
                    Some("referrer"),
                    "class/127.0.0.1garbage:555",
                ),
                (
                    "class",
                    "21DA:00D3:0000:2F3B:02AA:00FF:FE28:9C5A%2",
                    None,
                    555,
                    Some("referrer"),
                    "class/21DA:00D3:0000:2F3B:02AA:00FF:FE28:9C5A%2:555/referrer",
                ),
            ];

            for &(cls, host, inst, port, refr, expected) in cases {
                let cw = to_wide_z(cls);
                let hw = to_wide_z(host);
                let iw = inst.map(to_wide_z);
                let rw = refr.map(to_wide_z);
                let mut l = spn_w.len() as u32;
                assert_eq!(
                    DsMakeSpnW(
                        cw.as_ptr(),
                        hw.as_ptr(),
                        iw.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                        port,
                        rw.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                        &mut l,
                        spn_w.as_mut_ptr(),
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(read_wide_z(spn_w.as_ptr(), spn_w.len()), expected);
                assert_eq!(l as usize, expected.len() + 1);

                let ca = std::ffi::CString::new(cls).unwrap();
                let ha = std::ffi::CString::new(host).unwrap();
                let ia = inst.map(|s| std::ffi::CString::new(s).unwrap());
                let ra = refr.map(|s| std::ffi::CString::new(s).unwrap());
                let mut la = spn_a.len() as u32;
                assert_eq!(
                    DsMakeSpnA(
                        ca.as_ptr() as LPCSTR,
                        ha.as_ptr() as LPCSTR,
                        ia.as_ref().map_or(std::ptr::null(), |v| v.as_ptr() as LPCSTR),
                        port,
                        ra.as_ref().map_or(std::ptr::null(), |v| v.as_ptr() as LPCSTR),
                        &mut la,
                        spn_a.as_mut_ptr(),
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(read_ansi_z(spn_a.as_ptr(), spn_a.len()), expected);
                assert_eq!(la as usize, expected.len() + 1);
            }
        }
    }

    #[test]
    fn ds_crack_spn_get_spn_and_crack_names() {
        unsafe {
            // DsCrackSpnW round-trip on 3-part SPN with port.
            let spn = to_wide_z("HTTP/web01.corp.local:8443/corp.local");
            let mut c_cls = 64u32;
            let mut c_svc = 64u32;
            let mut c_inst = 64u32;
            let mut b_cls = [0u16; 64];
            let mut b_svc = [0u16; 64];
            let mut b_inst = [0u16; 64];
            let mut port = 0u16;
            assert_eq!(
                DsCrackSpnW(
                    spn.as_ptr(),
                    &mut c_cls,
                    b_cls.as_mut_ptr(),
                    &mut c_svc,
                    b_svc.as_mut_ptr(),
                    &mut c_inst,
                    b_inst.as_mut_ptr(),
                    &mut port,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(b_cls.as_ptr(), 64), "HTTP");
            assert_eq!(read_wide_z(b_inst.as_ptr(), 64), "web01.corp.local");
            assert_eq!(read_wide_z(b_svc.as_ptr(), 64), "corp.local");
            assert_eq!(port, 8443);

            // DsCrackSpnA on 2-part SPN.
            let spn_a = c"MSSQLSvc/db01:1433";
            let mut ca_cls = 32u32;
            let mut ca_svc = 32u32;
            let mut ca_inst = 32u32;
            let mut ba_cls = [0u8; 32];
            let mut ba_svc = [0u8; 32];
            let mut ba_inst = [0u8; 32];
            let mut port_a = 0u16;
            assert_eq!(
                DsCrackSpnA(
                    spn_a.as_ptr() as LPCSTR,
                    &mut ca_cls,
                    ba_cls.as_mut_ptr(),
                    &mut ca_svc,
                    ba_svc.as_mut_ptr(),
                    &mut ca_inst,
                    ba_inst.as_mut_ptr(),
                    &mut port_a,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(ba_cls.as_ptr(), 32), "MSSQLSvc");
            assert_eq!(read_ansi_z(ba_inst.as_ptr(), 32), "db01");
            assert_eq!(read_ansi_z(ba_svc.as_ptr(), 32), "db01");
            assert_eq!(port_a, 1433);

            // DsGetSpnW + DsFreeSpnArrayW.
            let cls = to_wide_z("ldap");
            let svc = to_wide_z("contoso.com");
            let i1 = to_wide_z("dc1.contoso.com");
            let i2 = to_wide_z("dc2.contoso.com");
            let insts = [i1.as_ptr(), i2.as_ptr()];
            let ports = [389u16, 636u16];
            let mut count = 0u32;
            let mut arr: *mut LPWSTR = std::ptr::null_mut();
            assert_eq!(
                DsGetSpnW(
                    DS_SPN_SERVICE,
                    cls.as_ptr(),
                    svc.as_ptr(),
                    0,
                    2,
                    insts.as_ptr(),
                    ports.as_ptr(),
                    &mut count,
                    &mut arr,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(count, 2);
            assert_eq!(
                read_wide_z(std::ptr::read_unaligned(arr.add(0)) as LPCWSTR, 128),
                "ldap/dc1.contoso.com:389/contoso.com"
            );
            assert_eq!(
                read_wide_z(std::ptr::read_unaligned(arr.add(1)) as LPCWSTR, 128),
                "ldap/dc2.contoso.com:636/contoso.com"
            );
            DsFreeSpnArrayW(count, arr);

            // DsClientMakeSpnForTargetServerW overflow + success.
            let c_w = to_wide_z("class");
            let h_w = to_wide_z("host.domain");
            let mut blen = 0u32;
            assert_eq!(
                DsClientMakeSpnForTargetServerW(c_w.as_ptr(), h_w.as_ptr(), &mut blen, std::ptr::null_mut()),
                ERROR_BUFFER_OVERFLOW
            );
            assert_eq!(blen, 18);
            let mut out_w = [0u16; 32];
            blen = 32;
            assert_eq!(
                DsClientMakeSpnForTargetServerW(c_w.as_ptr(), h_w.as_ptr(), &mut blen, out_w.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out_w.as_ptr(), 32), "class/host.domain");

            // DsCrackNamesW syntactical DN -> Canonical Name + DsFreeNameResultW.
            let dn = to_wide_z("CN=Alice,OU=Eng,DC=example,DC=com");
            let dn_arr = [dn.as_ptr()];
            let mut res: *mut DsNameResultW = std::ptr::null_mut();
            assert_eq!(
                DsCrackNamesW(
                    std::ptr::null_mut(),
                    DS_NAME_FLAG_SYNTACTICAL_ONLY,
                    DS_FQDN_1779_NAME,
                    DS_CANONICAL_NAME,
                    1,
                    dn_arr.as_ptr(),
                    &mut res,
                ),
                ERROR_SUCCESS
            );
            let r = std::ptr::read_unaligned(res);
            assert_eq!(r.c_items, 1);
            let item = std::ptr::read_unaligned(r.r_items);
            assert_eq!(item.status, DS_NAME_NO_ERROR);
            assert_eq!(read_wide_z(item.p_domain, 128), "example.com");
            assert_eq!(read_wide_z(item.p_name, 128), "example.com/Eng/Alice");
            DsFreeNameResultW(res);

            // DsBind returns honest ERROR_NO_SUCH_DOMAIN; DsUnBind clears handle.
            let mut hds: HANDLE = 0x1234usize as HANDLE;
            assert_eq!(DsBindW(std::ptr::null(), std::ptr::null(), &mut hds), ERROR_NO_SUCH_DOMAIN);
            assert!(hds.is_null());
            hds = 0x1234usize as HANDLE;
            assert_eq!(DsUnBindW(&mut hds), ERROR_SUCCESS);
            assert!(hds.is_null());

            // RDN quote & unquote round-trip.
            let raw = to_wide_z("Smith, John + Jr.");
            let mut qlen = 64u32;
            let mut qbuf = [0u16; 64];
            assert_eq!(
                DsQuoteRdnValueW((raw.len() - 1) as u32, raw.as_ptr(), &mut qlen, qbuf.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                crate::strings::read_wide_len(qbuf.as_ptr(), qlen as usize),
                "Smith\\, John \\+ Jr."
            );
            let mut ulen = 64u32;
            let mut ubuf = [0u16; 64];
            assert_eq!(
                DsUnquoteRdnValueW(qlen, qbuf.as_ptr(), &mut ulen, ubuf.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                crate::strings::read_wide_len(ubuf.as_ptr(), ulen as usize),
                "Smith, John + Jr."
            );
        }
    }
}
