// Ported from Wine 11.23 dlls/cryptnet/ (LGPL-2.1-or-later)
//! cryptnet.dll: CryptoAPI URL object extraction (`CryptGetObjectUrl`), network/file
//! retrieval (`CryptRetrieveObjectByUrlA/W`), cancellation hooks
//! (`CryptInstallCancelRetrieval`, `CryptUninstallCancelRetrieval`,
//! `CryptCancelAsyncRetrieval`/`CryptCancelAsynchronousRetrieval`), time-valid object
//! caching (`CryptGetTimeValidObject`, `CryptFlushTimeValidObject`), and revocation
//! checking (`CertDllVerifyRevocation`/`CryptVerifyRevocation`).

use crate::misc::crypt32;
use crate::misc::wintrust::CertContext;
use crate::net_tls::{
    self, build_tls_config, find_header_end, is_chunked_encoding, parse_content_length,
    read_chunked_body_streaming, HttpStream, TlsVerifyPolicy,
};
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, HRESULT, LPCSTR, LPCWSTR, S_OK, TRUE};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::{BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{LazyLock, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod ctl;
mod retail;
pub use retail::{I_CryptNetEnumUrlCacheEntry, I_CryptNetGetHostNameFromUrl};
// @exports I_CryptNetEnumUrlCacheEntry I_CryptNetGetHostNameFromUrl
mod ldap;
mod registration;
pub use ldap::LdapProvOpenStore;
// @exports LdapProvOpenStore
pub use ctl::CertDllVerifyCTLUsage;
// @exports CertDllVerifyCTLUsage

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structures
// ---------------------------------------------------------------------------

const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;

const X509_AUTHORITY_INFO_ACCESS: usize = 32;
const X509_CRL_DIST_POINTS: usize = 35;

const CRYPT_DECODE_ALLOC_FLAG: u32 = 0x0000_8000;
const CRYPT_STRING_BASE64_ANY: u32 = 0x0000_0006;

const CERT_STORE_PROV_MEMORY: usize = 2;
const CERT_STORE_CREATE_NEW_FLAG: u32 = 0x0000_2000;
const CERT_STORE_ADD_ALWAYS: u32 = 4;

const CERT_QUERY_OBJECT_BLOB: u32 = 2;
const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED: u32 = 1 << 8;
const CERT_QUERY_CONTENT_FLAG_PKCS7_UNSIGNED: u32 = 1 << 7;
const CERT_QUERY_FORMAT_FLAG_BINARY: u32 = 1 << 1;

const CERT_ALT_NAME_URL: u32 = 7;
const CRL_DIST_POINT_FULL_NAME: u32 = 1;

const URL_OID_CERTIFICATE_ISSUER: usize = 1;
const URL_OID_CERTIFICATE_CRL_DIST_POINT: usize = 2;
const URL_OID_CRL_ISSUER: usize = 5;
const URL_OID_CERTIFICATE_FRESHEST_CRL: usize = 6;
const URL_OID_CRL_FRESHEST_CRL: usize = 7;
const URL_OID_CERTIFICATE_OCSP: usize = 9;
const URL_OID_CERTIFICATE_OCSP_AND_CRL_DIST_POINT: usize = 10;
const URL_OID_CERTIFICATE_CRL_DIST_POINT_AND_OCSP: usize = 11;

const CONTEXT_OID_CERTIFICATE: usize = 1;
const CONTEXT_OID_CRL: usize = 2;
const CONTEXT_OID_CTL: usize = 3;
const CONTEXT_OID_PKCS7: usize = 4;
const CONTEXT_OID_CAPI2_ANY: usize = 5;

const TIME_VALID_OID_GET_CTL: usize = 1;
const TIME_VALID_OID_GET_CRL: usize = 2;
const TIME_VALID_OID_GET_CRL_FROM_CERT: usize = 3;
const TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CERT: usize = 4;
const TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CRL: usize = 5;

const TIME_VALID_OID_FLUSH_CTL: usize = 1;
const TIME_VALID_OID_FLUSH_CRL: usize = 2;
const TIME_VALID_OID_FLUSH_CRL_FROM_CERT: usize = 3;
const TIME_VALID_OID_FLUSH_FRESHEST_CRL_FROM_CERT: usize = 4;
const TIME_VALID_OID_FLUSH_FRESHEST_CRL_FROM_CRL: usize = 5;

const DEFAULT_MAX_URL_RETRIEVAL_BYTES: usize = 16 * 1024 * 1024;
const HARD_MAX_URL_RETRIEVAL_BYTES: usize = 64 * 1024 * 1024;

const CRYPT_GET_URL_FROM_EXTENSION: u32 = 0x0000_0002;
const CRYPT_CACHE_ONLY_RETRIEVAL: u32 = 0x0000_0002;
const CRYPT_WIRE_ONLY_RETRIEVAL: u32 = 0x0000_0004;
const CRYPT_DONT_CACHE_RESULT: u32 = 0x0000_0008;

const CERT_CONTEXT_REVOCATION_TYPE: u32 = 1;
const CERT_VERIFY_CACHE_ONLY_BASED_REVOCATION: u32 = 0x0000_0002;
const CERT_VERIFY_REV_ACCUMULATIVE_TIMEOUT_FLAG: u32 = 0x0000_0004;

const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const CRYPT_E_NO_MATCH: u32 = 0x8009_2009;
const CRYPT_E_REVOKED: u32 = 0x8009_2010;
const CRYPT_E_NO_REVOCATION_CHECK: u32 = 0x8009_2012;
const CRYPT_E_REVOCATION_OFFLINE: u32 = 0x8009_2013;
const ERROR_CANCELLED: u32 = 1223;

const OID_AUTHORITY_INFO_ACCESS: &[u8] = b"1.3.6.1.5.5.7.1.1\0";
const OID_CRL_DIST_POINTS: &[u8] = b"2.5.29.31\0";
const OID_FRESHEST_CRL: &[u8] = b"2.5.29.46\0";
const OID_PKIX_OCSP: &str = "1.3.6.1.5.5.7.48.1";
const OID_PKIX_CA_ISSUERS: &str = "1.3.6.1.5.5.7.48.2";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptDataBlob {
    pub cb_data: u32,
    pub pb_data: *const u8,
}
const _: () = assert!(std::mem::size_of::<CryptDataBlob>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptAlgId {
    psz_obj_id: *const u8,
    parameters: CryptDataBlob,
}
const _: () = assert!(std::mem::size_of::<CryptAlgId>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertExtension {
    psz_obj_id: *const u8,
    f_critical: BOOL,
    value: CryptDataBlob,
}
const _: () = assert!(std::mem::size_of::<CertExtension>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertAltNameEntry {
    dw_alt_name_choice: u32,
    pwsz_url: *const u16,
    _pad: usize,
}
const _: () = assert!(std::mem::size_of::<CertAltNameEntry>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertAltNameInfo {
    c_alt_entry: u32,
    rg_alt_entry: *const CertAltNameEntry,
}
const _: () = assert!(std::mem::size_of::<CertAltNameInfo>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertAccessDescription {
    psz_access_method: *const u8,
    access_location: CertAltNameEntry,
}
const _: () = assert!(std::mem::size_of::<CertAccessDescription>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertAuthorityInfoAccess {
    c_acc_descr: u32,
    rg_acc_descr: *const CertAccessDescription,
}
const _: () = assert!(std::mem::size_of::<CertAuthorityInfoAccess>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlDistPointName {
    dw_dist_point_name_choice: u32,
    full_name: CertAltNameInfo,
}
const _: () = assert!(std::mem::size_of::<CrlDistPointName>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlDistPoint {
    dist_point_name: CrlDistPointName,
    _reason_flags: [u8; 24],
    _crl_issuer: [u8; 16],
}
const _: () = assert!(std::mem::size_of::<CrlDistPoint>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlDistPointsInfo {
    c_dist_point: u32,
    rg_dist_point: *const CrlDistPoint,
}
const _: () = assert!(std::mem::size_of::<CrlDistPointsInfo>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUrlArray {
    pub c_url: u32,
    pub rgwsz_url: *mut *mut u16,
}
const _: () = assert!(std::mem::size_of::<CryptUrlArray>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUrlInfo {
    pub cb_size: u32,
    pub dw_sync_delta_time: u32,
    pub c_group: u32,
    pub rgc_group_entry: *mut u32,
}
const _: () = assert!(std::mem::size_of::<CryptUrlInfo>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptBlobArray {
    pub c_blob: u32,
    pub rg_blob: *mut CryptDataBlob,
}
const _: () = assert!(std::mem::size_of::<CryptBlobArray>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptRetrieveAuxInfo {
    cb_size: u32,
    p_last_sync_time: *mut u64,
    dw_max_url_retrieval_byte_count: u32,
    p_cache_resync_time: *mut u64,
    p_error_status: *mut u32,
}
const _: () = assert!(std::mem::size_of::<CryptRetrieveAuxInfo>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlContext {
    dw_cert_encoding_type: u32,
    pb_crl_encoded: *const u8,
    cb_crl_encoded: u32,
    p_crl_info: *const CrlInfo,
    h_cert_store: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CrlContext>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlEntry {
    serial_number: CryptDataBlob,
    revocation_date: u64,
    c_extension: u32,
    rg_extension: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CrlEntry>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlInfo {
    dw_version: u32,
    signature_algorithm: CryptAlgId,
    issuer: CryptDataBlob,
    this_update: u64,
    next_update: u64,
    c_crl_entry: u32,
    rg_crl_entry: *const CrlEntry,
    c_extension: u32,
    rg_extension: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CrlInfo>() == 96);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CertRevocationPara {
    pub cb_size: u32,
    pub p_issuer_cert: *const CertContext,
    pub c_cert_store: u32,
    pub rg_cert_store: *const *mut c_void,
    pub h_crl_store: *mut c_void,
    pub pft_time_to_use: *const u64,
    pub dw_url_retrieval_timeout: u32,
    pub f_check_freshness_time: BOOL,
    pub dw_freshness_time: u32,
    pub pft_current_time: *const u64,
    pub p_crl_info: *mut c_void,
    pub hft_cache_resync: *const u64,
    pub p_chain_element: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CertRevocationStatus {
    pub cb_size: u32,
    pub dw_index: u32,
    pub dw_error: u32,
    pub dw_reason: u32,
    pub f_has_freshness_time: BOOL,
    pub dw_freshness_time: u32,
}
const _: () = assert!(std::mem::size_of::<CertRevocationStatus>() == 24);
const OLD_CERT_REVOCATION_STATUS_SIZE: u32 = 16;
const CERT_REVOCATION_PARA_NO_EXTRA_SIZE: u32 = 48;

// ---------------------------------------------------------------------------
// Process-wide URL cache, cancel hooks, and async cancellation state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CachedUrlObject {
    bytes: Vec<u8>,
    sync_time: u64,
    expires_filetime: u64,
}

#[derive(Clone, Copy)]
struct CancelHook {
    pfn_cancel: usize,
    pv_arg: usize,
}

struct CryptNetState {
    cache_generation: u64,
    url_cache: HashMap<String, CachedUrlObject>,
    cancel_hooks: HashMap<ThreadId, CancelHook>,
    cancelled_async: HashSet<usize>,
}

static NET_STATE: LazyLock<Mutex<CryptNetState>> = LazyLock::new(|| {
    Mutex::new(CryptNetState {
        cache_generation: 0,
        url_cache: HashMap::new(),
        cancel_hooks: HashMap::new(),
        cancelled_async: HashSet::new(),
    })
});

// Legacy Winlogon notification ABI, winwlx.h WLX_NOTIFICATION_INFO.
// This is a guest-callable callback only. No Winlogon registration is
// performed. A process hosts one virtual user and has a memory-only
// URL cache. Do not follow any identity pointers from the notification,
// invoke a status callback, or disturb active cancellation hooks.
pub unsafe extern "win64" fn CryptnetWlxLogoffEvent(info: *const c_void) {
    let event = crate::misc::wintrust::guest::Guest::new(info);
    if event.u32(0) != Ok(56) || event.span(56, false).is_err() {
        return;
    }
    let mut state = NET_STATE.lock().unwrap();
    state.cache_generation = state.cache_generation.wrapping_add(1);
    state.url_cache.clear();
}

fn cache_response(generation: u64, url: String, value: CachedUrlObject) {
    let mut state = NET_STATE.lock().unwrap();
    // A fetch started before a guest cache reset must not repopulate it.
    if state.cache_generation == generation {
        state.url_cache.insert(url, value);
    }
}

fn now_filetime() -> u64 {
    const WINDOWS_EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (secs.as_secs() + WINDOWS_EPOCH_DIFF_SECS) * 10_000_000 + (secs.subsec_nanos() as u64 / 100)
}

fn system_time_to_filetime(t: SystemTime) -> u64 {
    const WINDOWS_EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    (d.as_secs() + WINDOWS_EPOCH_DIFF_SECS) * 10_000_000 + (d.subsec_nanos() as u64 / 100)
}

unsafe fn check_cancelled(h_async_retrieve: *mut c_void) -> bool {
    let hook = {
        let st = NET_STATE.lock().unwrap();
        if !h_async_retrieve.is_null() && st.cancelled_async.contains(&(h_async_retrieve as usize)) {
            return true;
        }
        st.cancel_hooks.get(&std::thread::current().id()).copied()
    };
    if let Some(h) = hook {
        // Never hold mutex across guest callback invocation.
        let r = crate::call_guest8(h.pfn_cancel, 0, h.pv_arg as u64, 0, 0, 0, 0, 0, 0);
        return (r as i32) != 0;
    }
    false
}

fn is_int_oid(p: LPCSTR) -> bool {
    ((p as usize) >> 16) == 0
}

// ---------------------------------------------------------------------------
// Extension URL extraction helpers
// ---------------------------------------------------------------------------

fn parse_der_tlv(buf: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    if buf.len() < 2 {
        return None;
    }
    let tag = buf[0];
    let lb = buf[1];
    let (len, hdr) = if (lb & 0x80) == 0 {
        (lb as usize, 2usize)
    } else {
        let n = (lb & 0x7F) as usize;
        if n == 0 || n > 4 || buf.len() < 2 + n {
            return None;
        }
        let mut v = 0usize;
        for i in 0..n {
            v = (v << 8) | (buf[2 + i] as usize);
        }
        (v, 2 + n)
    };
    let end = hdr.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((tag, &buf[hdr..end], &buf[end..]))
}

fn find_der_extension_value(der: &[u8], is_crl: bool, target_oid: &str) -> Option<Vec<u8>> {
    let (tag, outer_val, _) = parse_der_tlv(der)?;
    if tag != 0x30 {
        return None;
    }
    let (tbs_tag, mut tbs_rem, _) = parse_der_tlv(outer_val)?;
    if tbs_tag != 0x30 {
        return None;
    }
    let ext_wrapper_tag = if is_crl { 0xA0 } else { 0xA3 };
    let mut ext_seq_bytes = None;
    for _ in 0..16 {
        if tbs_rem.is_empty() {
            break;
        }
        let (t, v, rest) = parse_der_tlv(tbs_rem)?;
        tbs_rem = rest;
        if t == ext_wrapper_tag {
            let (st, sv, _) = parse_der_tlv(v)?;
            if st == 0x30 {
                ext_seq_bytes = Some(sv);
                break;
            }
        }
    }
    let mut rem = ext_seq_bytes?;
    for _ in 0..64 {
        if rem.is_empty() {
            break;
        }
        let (et, ev, rest) = parse_der_tlv(rem)?;
        rem = rest;
        if et != 0x30 {
            continue;
        }
        let (oid_t, oid_v, after_oid) = parse_der_tlv(ev)?;
        if oid_t != 0x06 {
            continue;
        }
        let (mut next_t, mut next_v, after_next) = parse_der_tlv(after_oid)?;
        if next_t == 0x01 {
            let (vt, vv, _) = parse_der_tlv(after_next)?;
            next_t = vt;
            next_v = vv;
        }
        if next_t == 0x04 && crate::misc::wintrust::decode_oid_str(oid_v) == target_oid {
            return Some(next_v.to_vec());
        }
    }
    None
}

unsafe fn find_context_ext_value(
    c_ext: u32,
    rg_ext: *mut c_void,
    encoded_der: Option<&[u8]>,
    is_crl: bool,
    oid_cstr: &[u8],
) -> Option<Vec<u8>> {
    let ep = crypt32::CertFindExtension(oid_cstr.as_ptr(), c_ext, rg_ext);
    if !ep.is_null() {
        let ext = std::ptr::read_unaligned(ep as *const CertExtension);
        if !ext.value.pb_data.is_null() && ext.value.cb_data > 0 {
            return Some(
                std::slice::from_raw_parts(ext.value.pb_data, ext.value.cb_data as usize).to_vec(),
            );
        }
    }
    let der = encoded_der?;
    let oid_str = std::str::from_utf8(oid_cstr.split(|&b| b == 0).next().unwrap_or(b"")).ok()?;
    find_der_extension_value(der, is_crl, oid_str)
}

unsafe fn extract_aia_urls(ext_val: &CryptDataBlob, target_method: &str) -> Result<Vec<String>, u32> {
    let mut aia_ptr: *mut c_void = std::ptr::null_mut();
    let mut aia_sz = 0u32;
    let ok = crypt32::CryptDecodeObjectEx(
        X509_ASN_ENCODING,
        X509_AUTHORITY_INFO_ACCESS as *const u8,
        ext_val.pb_data,
        ext_val.cb_data,
        CRYPT_DECODE_ALLOC_FLAG,
        std::ptr::null(),
        &mut aia_ptr as *mut *mut c_void as *mut c_void,
        &mut aia_sz,
    );
    if ok == FALSE || aia_ptr.is_null() {
        return Err(crate::teb::last_error());
    }
    let aia = std::ptr::read_unaligned(aia_ptr as *const CertAuthorityInfoAccess);
    let mut urls = Vec::new();
    if !aia.rg_acc_descr.is_null() {
        for i in 0..aia.c_acc_descr as usize {
            let desc = std::ptr::read_unaligned(aia.rg_acc_descr.add(i));
            if let Some(method) = crate::strings::from_ansi_opt(desc.psz_access_method) {
                if method == target_method
                    && desc.access_location.dw_alt_name_choice == CERT_ALT_NAME_URL
                {
                    if let Some(u) = crate::strings::from_wide_opt(desc.access_location.pwsz_url) {
                        if !u.is_empty() {
                            urls.push(u);
                        }
                    }
                }
            }
        }
    }
    crate::kernel32::memory::LocalFree(aia_ptr);
    Ok(urls)
}

unsafe fn extract_cdp_urls(ext_val: &CryptDataBlob) -> Result<Vec<String>, u32> {
    let mut cdp_ptr: *mut c_void = std::ptr::null_mut();
    let mut cdp_sz = 0u32;
    let ok = crypt32::CryptDecodeObjectEx(
        X509_ASN_ENCODING,
        X509_CRL_DIST_POINTS as *const u8,
        ext_val.pb_data,
        ext_val.cb_data,
        CRYPT_DECODE_ALLOC_FLAG,
        std::ptr::null(),
        &mut cdp_ptr as *mut *mut c_void as *mut c_void,
        &mut cdp_sz,
    );
    if ok == FALSE || cdp_ptr.is_null() {
        return Err(crate::teb::last_error());
    }
    let info = std::ptr::read_unaligned(cdp_ptr as *const CrlDistPointsInfo);
    let mut urls = Vec::new();
    if !info.rg_dist_point.is_null() {
        for i in 0..info.c_dist_point as usize {
            let dp = std::ptr::read_unaligned(info.rg_dist_point.add(i));
            if dp.dist_point_name.dw_dist_point_name_choice == CRL_DIST_POINT_FULL_NAME
                && !dp.dist_point_name.full_name.rg_alt_entry.is_null()
            {
                let entries = dp.dist_point_name.full_name;
                for j in 0..entries.c_alt_entry as usize {
                    let e = std::ptr::read_unaligned(entries.rg_alt_entry.add(j));
                    if e.dw_alt_name_choice == CERT_ALT_NAME_URL {
                        if let Some(u) = crate::strings::from_wide_opt(e.pwsz_url) {
                            if !u.is_empty() {
                                urls.push(u);
                            }
                        }
                    }
                }
            }
        }
    }
    crate::kernel32::memory::LocalFree(cdp_ptr);
    Ok(urls)
}

unsafe fn write_url_array_and_info(
    urls: &[String],
    p_url_array: *mut c_void,
    pcb_url_array: *mut u32,
    p_url_info: *mut c_void,
    pcb_url_info: *mut u32,
) -> BOOL {
    if pcb_url_array.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let wide_urls: Vec<Vec<u16>> = urls.iter().map(|s| crate::strings::to_wide_z(s)).collect();
    let hdr_sz = std::mem::size_of::<CryptUrlArray>();
    let ptrs_sz = wide_urls.len() * std::mem::size_of::<*mut u16>();
    let strs_sz: usize = wide_urls.iter().map(|w| w.len() * 2).sum();
    let bytes_needed = (hdr_sz + ptrs_sz + strs_sz) as u32;

    if p_url_array.is_null() {
        std::ptr::write_unaligned(pcb_url_array, bytes_needed);
    } else {
        let cap = std::ptr::read_unaligned(pcb_url_array);
        std::ptr::write_unaligned(pcb_url_array, bytes_needed);
        if cap < bytes_needed {
            crate::teb::set_last_error(err::ERROR_MORE_DATA);
            return FALSE;
        }
        let base = p_url_array as *mut u8;
        let ptrs_base = base.add(hdr_sz) as *mut *mut u16;
        let mut str_off = hdr_sz + ptrs_sz;
        for (i, w) in wide_urls.iter().enumerate() {
            let dst = base.add(str_off) as *mut u16;
            for (j, &u) in w.iter().enumerate() {
                std::ptr::write_unaligned(dst.add(j), u);
            }
            std::ptr::write_unaligned(ptrs_base.add(i), dst);
            str_off += w.len() * 2;
        }
        std::ptr::write_unaligned(
            p_url_array as *mut CryptUrlArray,
            CryptUrlArray {
                c_url: wide_urls.len() as u32,
                rgwsz_url: ptrs_base,
            },
        );
    }

    if !pcb_url_info.is_null() {
        let info_sz = std::mem::size_of::<CryptUrlInfo>() as u32;
        if p_url_info.is_null() {
            std::ptr::write_unaligned(pcb_url_info, info_sz);
        } else {
            let cap = std::ptr::read_unaligned(pcb_url_info);
            std::ptr::write_unaligned(pcb_url_info, info_sz);
            if cap < info_sz {
                crate::teb::set_last_error(err::ERROR_MORE_DATA);
                return FALSE;
            }
            std::ptr::write_unaligned(
                p_url_info as *mut CryptUrlInfo,
                CryptUrlInfo {
                    cb_size: info_sz,
                    dw_sync_delta_time: 0,
                    c_group: 0,
                    rgc_group_entry: std::ptr::null_mut(),
                },
            );
        }
    }

    TRUE
}

// ---------------------------------------------------------------------------
// File and HTTP/HTTPS URL fetching
// ---------------------------------------------------------------------------

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex_str, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn fetch_file_url(url: &str, max_bytes: usize) -> Result<(Vec<u8>, u64), u32> {
    let rest = url
        .strip_prefix("file://")
        .or_else(|| url.strip_prefix("FILE://"))
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    let decoded = percent_decode(rest);

    // Strip optional localhost prefix (`file://localhost/...`).
    let stripped = decoded
        .strip_prefix("localhost/")
        .map(|p| format!("/{p}"))
        .unwrap_or(decoded);

    // Candidate paths:
    // 1. Direct POSIX path if it exists on host (e.g. `file:///tmp/cert.der` or `file://C:/...` mapped via path::to_host)
    // 2. Stripped leading `/` for Windows drive paths (`file:///C:/foo` -> `C:/foo`)
    let mut candidates = Vec::new();
    let trimmed_drive = stripped.strip_prefix('/').unwrap_or(&stripped);
    if trimmed_drive.len() >= 2 && trimmed_drive.as_bytes()[1] == b':' {
        if let Some(host) = crate::path::to_host(trimmed_drive) {
            candidates.push(host);
        }
    }
    if stripped.starts_with('/') {
        candidates.push(std::path::PathBuf::from(&stripped));
    } else {
        candidates.push(std::path::PathBuf::from(&stripped));
        if let Some(host) = crate::path::to_host(&stripped) {
            candidates.push(host);
        }
    }

    for cand in candidates {
        if let Ok(meta) = std::fs::metadata(&cand) {
            if meta.len() > max_bytes as u64 {
                return Err(err::ERROR_INVALID_DATA);
            }
            if let Ok(data) = std::fs::read(&cand) {
                if data.len() > max_bytes {
                    return Err(err::ERROR_INVALID_DATA);
                }
                let mtime = meta
                    .modified()
                    .map(system_time_to_filetime)
                    .unwrap_or_else(|_| now_filetime());
                return Ok((data, mtime));
            }
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

fn parse_http_url(url: &str) -> Option<(bool, String, u16, String)> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://").or_else(|| url.strip_prefix("HTTPS://")) {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://").or_else(|| url.strip_prefix("HTTP://")) {
        (false, r)
    } else {
        return None;
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let default_port = if https { 443u16 } else { 80u16 };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']')?;
        let h = &stripped[..end];
        let after = &stripped[end + 1..];
        let p = after
            .strip_prefix(':')
            .and_then(|ps| ps.parse::<u16>().ok())
            .unwrap_or(default_port);
        (h.to_string(), p)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let p = ps.parse::<u16>().ok().unwrap_or(default_port);
        (h.to_string(), p)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return None;
    }
    Some((https, host, port, path.to_string()))
}

fn fetch_http_url(url: &str, timeout_ms: u32, max_bytes: usize) -> Result<(Vec<u8>, u64), u32> {
    let timeout = Duration::from_millis(if timeout_ms == 0 { 15_000 } else { timeout_ms as u64 });
    let mut current_url = url.to_string();

    for _hop in 0..5 {
        let (https, host, port, path) =
            parse_http_url(&current_url).ok_or(err::ERROR_INVALID_PARAMETER)?;
        let addr = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|_| err::ERROR_FILE_NOT_FOUND)?
            .next()
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|_| err::ERROR_TIMEOUT)?;
        let _ = tcp.set_read_timeout(Some(timeout));
        let _ = tcp.set_write_timeout(Some(timeout));

        let mut stream = if https {
            let cfg = build_tls_config(TlsVerifyPolicy::default(), &[b"http/1.1"]);
            let server_name = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|_| err::ERROR_INVALID_PARAMETER)?;
            let conn = rustls::ClientConnection::new(cfg, server_name)
                .map_err(|_| err::ERROR_GEN_FAILURE)?;
            HttpStream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
        } else {
            HttpStream::Plain(tcp)
        };

        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Microsoft-CryptoAPI/10.0\r\nAccept: */*\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).map_err(|_| err::ERROR_GEN_FAILURE)?;
        stream.flush().map_err(|_| err::ERROR_GEN_FAILURE)?;

        let mut reader = BufReader::new(stream);
        let mut raw_head = Vec::new();
        let mut tmp = [0u8; 4096];
        let (header_end, sep_len) = loop {
            let n = reader.read(&mut tmp).map_err(|_| err::ERROR_TIMEOUT)?;
            if n == 0 {
                return Err(err::ERROR_INVALID_DATA);
            }
            raw_head.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_header_end(&raw_head) {
                break pos;
            }
            if raw_head.len() > 64 * 1024 {
                return Err(err::ERROR_INVALID_DATA);
            }
        };
        let body_start = header_end + sep_len;

        let header_str = String::from_utf8_lossy(&raw_head[..header_end]);
        let mut lines = header_str.lines();
        let status_line = lines.next().unwrap_or("");
        let status_code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut headers = Vec::new();
        let mut location: Option<String> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_string();
                let val = v.trim().to_string();
                if key.eq_ignore_ascii_case("location") {
                    location = Some(val.clone());
                }
                headers.push((key, val));
            }
        }

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = location {
                let base_scheme = if https { "https" } else { "http" };
                if let Some(next) =
                    net_tls::resolve_redirect_url(base_scheme, &host, Some(port), &path, &loc)
                {
                    current_url = next;
                    continue;
                }
            }
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        if status_code != 200 {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }

        let initial_body = &raw_head[body_start..];
        let body = if is_chunked_encoding(&headers) {
            let mut chain = std::io::Cursor::new(initial_body).chain(reader);
            let mut br = BufReader::new(&mut chain);
            let mut out = Vec::new();
            read_chunked_body_streaming(&mut br, max_bytes, |chunk| {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "HTTP chunked body exceeds max retrieval size",
                    ));
                }
                out.extend_from_slice(chunk);
                Ok(())
            })
            .map_err(|_| err::ERROR_INVALID_DATA)?;
            out
        } else if let Some(cl) = parse_content_length(&headers) {
            if cl > max_bytes {
                return Err(err::ERROR_INVALID_DATA);
            }
            let mut out = Vec::with_capacity(cl.min(64 * 1024));
            let take = initial_body.len().min(cl);
            out.extend_from_slice(&initial_body[..take]);
            while out.len() < cl {
                let want = (cl - out.len()).min(tmp.len());
                let n = reader.read(&mut tmp[..want]).map_err(|_| err::ERROR_TIMEOUT)?;
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&tmp[..n]);
            }
            out
        } else {
            if initial_body.len() > max_bytes {
                return Err(err::ERROR_INVALID_DATA);
            }
            let mut out = Vec::with_capacity(initial_body.len().min(64 * 1024));
            out.extend_from_slice(initial_body);
            loop {
                let n = reader.read(&mut tmp).map_err(|_| err::ERROR_TIMEOUT)?;
                if n == 0 {
                    break;
                }
                if out.len().saturating_add(n) > max_bytes {
                    return Err(err::ERROR_INVALID_DATA);
                }
                out.extend_from_slice(&tmp[..n]);
            }
            out
        };

        return Ok((body, now_filetime()));
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

unsafe fn try_decode_base64_or_raw(raw: &[u8]) -> Vec<u8> {
    let mut len = raw.len();
    while len > 0 && raw[len - 1] == 0 {
        len -= 1;
    }
    if len == 0 {
        return Vec::new();
    }
    let mut out_len = 0u32;
    if crypt32::CryptStringToBinaryA(
        raw.as_ptr(),
        len as u32,
        CRYPT_STRING_BASE64_ANY,
        std::ptr::null_mut(),
        &mut out_len,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ) == TRUE
        && out_len > 0
    {
        let mut decoded = vec![0u8; out_len as usize];
        if crypt32::CryptStringToBinaryA(
            raw.as_ptr(),
            len as u32,
            CRYPT_STRING_BASE64_ANY,
            decoded.as_mut_ptr(),
            &mut out_len,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == TRUE
        {
            decoded.truncate(out_len as usize);
            return decoded;
        }
    }
    raw.to_vec()
}

unsafe fn build_retrieved_context(
    psz_object_oid: LPCSTR,
    raw: &[u8],
    ppv_object: *mut *mut c_void,
) -> Result<u64, u32> {
    if !is_int_oid(psz_object_oid) {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    match (psz_object_oid as usize) & 0xFFFF {
        0 => {
            // Raw CRYPT_BLOB_ARRAY allocated with CryptMemAlloc
            let hdr_sz = std::mem::size_of::<CryptBlobArray>();
            let blob_sz = std::mem::size_of::<CryptDataBlob>();
            let total = hdr_sz
                .checked_add(blob_sz)
                .and_then(|v| v.checked_add(raw.len()))
                .ok_or(err::ERROR_OUTOFMEMORY)?;
            let total_u32 = u32::try_from(total).map_err(|_| err::ERROR_OUTOFMEMORY)?;
            let raw_len_u32 = u32::try_from(raw.len()).map_err(|_| err::ERROR_OUTOFMEMORY)?;
            let mem = crypt32::CryptMemAlloc(total_u32) as *mut u8;
            if mem.is_null() {
                return Err(err::ERROR_OUTOFMEMORY);
            }
            let blob_ptr = mem.add(hdr_sz) as *mut CryptDataBlob;
            let data_ptr = mem.add(hdr_sz + blob_sz);
            if !raw.is_empty() {
                std::ptr::copy_nonoverlapping(raw.as_ptr(), data_ptr, raw.len());
            }
            std::ptr::write_unaligned(
                blob_ptr,
                CryptDataBlob {
                    cb_data: raw_len_u32,
                    pb_data: data_ptr,
                },
            );
            std::ptr::write_unaligned(
                mem as *mut CryptBlobArray,
                CryptBlobArray {
                    c_blob: 1,
                    rg_blob: blob_ptr,
                },
            );
            std::ptr::write_unaligned(ppv_object, mem as *mut c_void);
            Ok(0)
        }
        CONTEXT_OID_CERTIFICATE => {
            let der = try_decode_base64_or_raw(raw);
            let ctx = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            if ctx.is_null() {
                return Err(CRYPT_E_NO_MATCH);
            }
            let c = std::ptr::read_unaligned(ctx as *const CertContext);
            let expires = if !c.p_cert_info.is_null() {
                std::ptr::read_unaligned(c.p_cert_info).not_after
            } else {
                0
            };
            std::ptr::write_unaligned(ppv_object, ctx);
            Ok(expires)
        }
        CONTEXT_OID_CRL => {
            let der = try_decode_base64_or_raw(raw);
            let ctx = crypt32::CertCreateCRLContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            if ctx.is_null() {
                return Err(CRYPT_E_NO_MATCH);
            }
            let c = std::ptr::read_unaligned(ctx as *const CrlContext);
            let expires = if !c.p_crl_info.is_null() {
                std::ptr::read_unaligned(c.p_crl_info).next_update
            } else {
                0
            };
            std::ptr::write_unaligned(ppv_object, ctx);
            Ok(expires)
        }
        CONTEXT_OID_CTL => {
            let der = try_decode_base64_or_raw(raw);
            let ctx = crypt32::CertCreateCTLContext(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            if ctx.is_null() {
                return Err(CRYPT_E_NO_MATCH);
            }
            std::ptr::write_unaligned(ppv_object, ctx);
            Ok(0)
        }
        CONTEXT_OID_PKCS7 => {
            let der = try_decode_base64_or_raw(raw);
            let blob = CryptDataBlob {
                cb_data: der.len() as u32,
                pb_data: der.as_ptr(),
            };
            let mut store: *mut c_void = std::ptr::null_mut();
            let ok = crypt32::CryptQueryObject(
                CERT_QUERY_OBJECT_BLOB,
                &blob as *const _ as *const c_void,
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED | CERT_QUERY_CONTENT_FLAG_PKCS7_UNSIGNED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut store,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if ok == FALSE || store.is_null() {
                return Err(CRYPT_E_NO_MATCH);
            }
            std::ptr::write_unaligned(ppv_object, store);
            Ok(0)
        }
        CONTEXT_OID_CAPI2_ANY => {
            let der = try_decode_base64_or_raw(raw);
            // Try PKCS#7 first, then single X.509 certificate
            let blob = CryptDataBlob {
                cb_data: der.len() as u32,
                pb_data: der.as_ptr(),
            };
            let mut store: *mut c_void = std::ptr::null_mut();
            let ok = crypt32::CryptQueryObject(
                CERT_QUERY_OBJECT_BLOB,
                &blob as *const _ as *const c_void,
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED
                    | CERT_QUERY_CONTENT_FLAG_PKCS7_UNSIGNED
                    | (1 << 1), // CERT_QUERY_CONTENT_FLAG_CERT
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut store,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if ok == TRUE && !store.is_null() {
                std::ptr::write_unaligned(ppv_object, store);
                return Ok(0);
            }
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            if !cert.is_null() {
                let mem_store = crypt32::CertOpenStore(
                    CERT_STORE_PROV_MEMORY as *const u8,
                    0,
                    0,
                    CERT_STORE_CREATE_NEW_FLAG,
                    std::ptr::null(),
                );
                if mem_store.is_null() {
                    crypt32::CertFreeCertificateContext(cert);
                    return Err(err::ERROR_OUTOFMEMORY);
                }
                crypt32::CertAddCertificateContextToStore(
                    mem_store,
                    cert,
                    CERT_STORE_ADD_ALWAYS,
                    std::ptr::null_mut(),
                );
                crypt32::CertFreeCertificateContext(cert);
                std::ptr::write_unaligned(ppv_object, mem_store);
                return Ok(0);
            }
            Err(CRYPT_E_NO_MATCH)
        }
        _ => Err(err::ERROR_FILE_NOT_FOUND),
    }
}

// ---------------------------------------------------------------------------
// Revocation checking helpers
// ---------------------------------------------------------------------------

unsafe fn cert_in_crl(cert: &CertContext, crl: &CrlContext) -> bool {
    if cert.p_cert_info.is_null() || crl.p_crl_info.is_null() {
        return false;
    }
    let ci = std::ptr::read_unaligned(cert.p_cert_info);
    let crl_info = std::ptr::read_unaligned(crl.p_crl_info);
    if crl_info.c_crl_entry == 0 || crl_info.rg_crl_entry.is_null() {
        return false;
    }
    for i in 0..crl_info.c_crl_entry as usize {
        let entry = std::ptr::read_unaligned(crl_info.rg_crl_entry.add(i));
        if crypt32::CertCompareIntegerBlob(
            &ci.serial_number as *const _ as *const c_void,
            &entry.serial_number as *const _ as *const c_void,
        ) == TRUE
        {
            return true;
        }
    }
    false
}

unsafe fn verify_single_cert_revocation(
    cert_ptr: *const CertContext,
    check_time: u64,
    dw_flags: u32,
    p_rev_para: *const CertRevocationPara,
) -> u32 {
    if cert_ptr.is_null() {
        return CRYPT_E_NO_REVOCATION_CHECK;
    }
    let cert = std::ptr::read_unaligned(cert_ptr);
    if cert.p_cert_info.is_null() {
        return CRYPT_E_NO_REVOCATION_CHECK;
    }
    let ci = std::ptr::read_unaligned(cert.p_cert_info);

    let mut timeout = 0u32;
    let mut has_issuer = false;
    if !p_rev_para.is_null() {
        let cb = std::ptr::read_unaligned(p_rev_para as *const u32);
        if cb >= 16 {
            let issuer = std::ptr::read_unaligned((p_rev_para as *const u8).add(8) as *const *const CertContext);
            has_issuer = !issuer.is_null();
        }
        if cb >= 52 {
            timeout = std::ptr::read_unaligned((p_rev_para as *const u8).add(48) as *const u32);
        }
    }

    let encoded_der = if !cert.pb_cert_encoded.is_null() && cert.cb_cert_encoded > 0 {
        Some(std::slice::from_raw_parts(
            cert.pb_cert_encoded,
            cert.cb_cert_encoded as usize,
        ))
    } else {
        None
    };

    // 1. Check CRL Distribution Points extension
    if let Some(cdp_bytes) = find_context_ext_value(
        ci.c_extension,
        ci.rg_extension,
        encoded_der,
        false,
        OID_CRL_DIST_POINTS,
    ) {
        if !has_issuer {
            return CRYPT_E_REVOCATION_OFFLINE;
        }
        let blob = CryptDataBlob {
            cb_data: cdp_bytes.len() as u32,
            pb_data: cdp_bytes.as_ptr(),
        };
        if let Ok(urls) = extract_cdp_urls(&blob) {
            let mut retrieve_flags = 0u32;
            if (dw_flags & CERT_VERIFY_CACHE_ONLY_BASED_REVOCATION) != 0 {
                retrieve_flags |= CRYPT_CACHE_ONLY_RETRIEVAL;
            }
            if (dw_flags & CERT_VERIFY_REV_ACCUMULATIVE_TIMEOUT_FLAG) != 0 {
                timeout /= 2;
            }
            for u in &urls {
                let w_url = crate::strings::to_wide_z(u);
                let mut crl_ptr: *mut c_void = std::ptr::null_mut();
                if CryptRetrieveObjectByUrlW(
                    w_url.as_ptr(),
                    CONTEXT_OID_CRL as LPCSTR,
                    retrieve_flags,
                    timeout,
                    &mut crl_ptr,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == TRUE
                    && !crl_ptr.is_null()
                {
                    let crl = std::ptr::read_unaligned(crl_ptr as *const CrlContext);
                    let res = if !crl.p_crl_info.is_null() {
                        let crl_info = std::ptr::read_unaligned(crl.p_crl_info);
                        if check_time < crl_info.this_update {
                            CRYPT_E_REVOCATION_OFFLINE
                        } else if cert_in_crl(&cert, &crl) {
                            CRYPT_E_REVOKED
                        } else {
                            err::ERROR_SUCCESS
                        }
                    } else {
                        CRYPT_E_REVOCATION_OFFLINE
                    };
                    crypt32::CertFreeCRLContext(crl_ptr);
                    return res;
                }
                if (dw_flags & CERT_VERIFY_REV_ACCUMULATIVE_TIMEOUT_FLAG) != 0
                    && crate::teb::last_error() == err::ERROR_TIMEOUT
                {
                    timeout /= 2;
                }
            }
            return CRYPT_E_REVOCATION_OFFLINE;
        }
    }

    // 2. Check AIA OCSP extension (honest offline result when cache-only or no responder reachable)
    if let Some(aia_bytes) = find_context_ext_value(
        ci.c_extension,
        ci.rg_extension,
        encoded_der,
        false,
        OID_AUTHORITY_INFO_ACCESS,
    ) {
        let blob = CryptDataBlob {
            cb_data: aia_bytes.len() as u32,
            pb_data: aia_bytes.as_ptr(),
        };
        if let Ok(ocsp_urls) = extract_aia_urls(&blob, OID_PKIX_OCSP) {
            if !ocsp_urls.is_empty() {
                return CRYPT_E_REVOCATION_OFFLINE;
            }
        }
    }

    CRYPT_E_NO_REVOCATION_CHECK
}

// ---------------------------------------------------------------------------
// Exported Win64 cryptnet.dll functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptGetObjectUrl(
    psz_url_oid: LPCSTR,
    pv_para: *mut c_void,
    dw_flags: u32,
    p_url_array: *mut c_void,
    pcb_url_array: *mut u32,
    p_url_info: *mut c_void,
    pcb_url_info: *mut u32,
    _pv_reserved: *mut c_void,
) -> BOOL {
    if psz_url_oid.is_null() || !is_int_oid(psz_url_oid) {
        crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
        return FALSE;
    }
    let oid = (psz_url_oid as usize) & 0xFFFF;
    if !matches!(
        oid,
        URL_OID_CERTIFICATE_ISSUER
            | URL_OID_CERTIFICATE_CRL_DIST_POINT
            | URL_OID_CRL_ISSUER
            | URL_OID_CERTIFICATE_FRESHEST_CRL
            | URL_OID_CRL_FRESHEST_CRL
            | URL_OID_CERTIFICATE_OCSP
            | URL_OID_CERTIFICATE_OCSP_AND_CRL_DIST_POINT
            | URL_OID_CERTIFICATE_CRL_DIST_POINT_AND_OCSP
    ) {
        crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
        return FALSE;
    }
    if pv_para.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if dw_flags != 0 && (dw_flags & CRYPT_GET_URL_FROM_EXTENSION) == 0 {
        crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
        return FALSE;
    }

    let (c_ext, rg_ext, encoded_der, is_crl) = match oid {
        URL_OID_CRL_ISSUER | URL_OID_CRL_FRESHEST_CRL => {
            let crl = std::ptr::read_unaligned(pv_para as *const CrlContext);
            if crl.p_crl_info.is_null() {
                crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
                return FALSE;
            }
            let info = std::ptr::read_unaligned(crl.p_crl_info);
            let der = if !crl.pb_crl_encoded.is_null() && crl.cb_crl_encoded > 0 {
                Some(std::slice::from_raw_parts(
                    crl.pb_crl_encoded,
                    crl.cb_crl_encoded as usize,
                ))
            } else {
                None
            };
            (info.c_extension, info.rg_extension, der, true)
        }
        _ => {
            let cert = std::ptr::read_unaligned(pv_para as *const CertContext);
            if cert.p_cert_info.is_null() {
                crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
                return FALSE;
            }
            let info = std::ptr::read_unaligned(cert.p_cert_info);
            let der = if !cert.pb_cert_encoded.is_null() && cert.cb_cert_encoded > 0 {
                Some(std::slice::from_raw_parts(
                    cert.pb_cert_encoded,
                    cert.cb_cert_encoded as usize,
                ))
            } else {
                None
            };
            (info.c_extension, info.rg_extension, der, false)
        }
    };

    let mut urls = Vec::new();
    let mut found_ext = false;

    let collect_aia = |method: &str, found: &mut bool, out: &mut Vec<String>| {
        if let Some(val_bytes) = find_context_ext_value(
            c_ext,
            rg_ext,
            encoded_der,
            is_crl,
            OID_AUTHORITY_INFO_ACCESS,
        ) {
            *found = true;
            let blob = CryptDataBlob {
                cb_data: val_bytes.len() as u32,
                pb_data: val_bytes.as_ptr(),
            };
            if let Ok(u) = extract_aia_urls(&blob, method) {
                out.extend(u);
            }
        }
    };
    let collect_cdp = |oid_bytes: &[u8], found: &mut bool, out: &mut Vec<String>| {
        if let Some(val_bytes) =
            find_context_ext_value(c_ext, rg_ext, encoded_der, is_crl, oid_bytes)
        {
            *found = true;
            let blob = CryptDataBlob {
                cb_data: val_bytes.len() as u32,
                pb_data: val_bytes.as_ptr(),
            };
            if let Ok(u) = extract_cdp_urls(&blob) {
                out.extend(u);
            }
        }
    };

    match oid {
        URL_OID_CERTIFICATE_ISSUER | URL_OID_CRL_ISSUER => {
            collect_aia(OID_PKIX_CA_ISSUERS, &mut found_ext, &mut urls)
        }
        URL_OID_CERTIFICATE_CRL_DIST_POINT => {
            collect_cdp(OID_CRL_DIST_POINTS, &mut found_ext, &mut urls)
        }
        URL_OID_CERTIFICATE_FRESHEST_CRL | URL_OID_CRL_FRESHEST_CRL => {
            collect_cdp(OID_FRESHEST_CRL, &mut found_ext, &mut urls)
        }
        URL_OID_CERTIFICATE_OCSP => collect_aia(OID_PKIX_OCSP, &mut found_ext, &mut urls),
        URL_OID_CERTIFICATE_OCSP_AND_CRL_DIST_POINT => {
            collect_aia(OID_PKIX_OCSP, &mut found_ext, &mut urls);
            collect_cdp(OID_CRL_DIST_POINTS, &mut found_ext, &mut urls);
        }
        URL_OID_CERTIFICATE_CRL_DIST_POINT_AND_OCSP => {
            collect_cdp(OID_CRL_DIST_POINTS, &mut found_ext, &mut urls);
            collect_aia(OID_PKIX_OCSP, &mut found_ext, &mut urls);
        }
        _ => {}
    }

    if !found_ext {
        crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
        return FALSE;
    }

    write_url_array_and_info(&urls, p_url_array, pcb_url_array, p_url_info, pcb_url_info)
}

pub unsafe extern "win64" fn CryptRetrieveObjectByUrlW(
    psz_url: LPCWSTR,
    psz_object_oid: LPCSTR,
    dw_retrieval_flags: u32,
    dw_timeout: u32,
    ppv_object: *mut *mut c_void,
    h_async_retrieve: *mut c_void,
    _p_credentials: *const c_void,
    _pv_verify: *mut c_void,
    p_aux_info: *mut c_void,
) -> BOOL {
    if !ppv_object.is_null() {
        std::ptr::write_unaligned(ppv_object, std::ptr::null_mut());
    }
    if psz_url.is_null() || ppv_object.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let cache_generation = NET_STATE.lock().unwrap().cache_generation;
    if check_cancelled(h_async_retrieve) {
        crate::teb::set_last_error(ERROR_CANCELLED);
        return FALSE;
    }

    let url = crate::strings::from_wide(psz_url);
    let lower = url.to_ascii_lowercase();

    // Honor optional CRYPT_RETRIEVE_AUX_INFO::dwMaxUrlRetrievalByteCount (offset 16) with a safe upper bound.
    let mut max_bytes = DEFAULT_MAX_URL_RETRIEVAL_BYTES;
    if !p_aux_info.is_null() {
        let cb = std::ptr::read_unaligned(p_aux_info as *const u32);
        if cb >= 20 {
            let aux_max = std::ptr::read_unaligned((p_aux_info as *const u8).add(16) as *const u32);
            if aux_max > 0 {
                max_bytes = (aux_max as usize).min(HARD_MAX_URL_RETRIEVAL_BYTES);
            }
        }
    }

    let (raw_bytes, sync_time, from_file) = if lower.starts_with("file://") {
        match fetch_file_url(&url, max_bytes) {
            Ok((b, t)) => (b, t, true),
            Err(e) => {
                crate::teb::set_last_error(e);
                return FALSE;
            }
        }
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        let wire_only = (dw_retrieval_flags & CRYPT_WIRE_ONLY_RETRIEVAL) != 0;
        let cache_only = (dw_retrieval_flags & CRYPT_CACHE_ONLY_RETRIEVAL) != 0;
        let cached = if !wire_only {
            let st = NET_STATE.lock().unwrap();
            let now = now_filetime();
            st.url_cache
                .get(&url)
                .filter(|c| c.expires_filetime == 0 || c.expires_filetime >= now)
                .cloned()
        } else {
            None
        };
        if let Some(c) = cached {
            if c.bytes.len() > max_bytes {
                crate::teb::set_last_error(err::ERROR_INVALID_DATA);
                return FALSE;
            }
            (c.bytes, c.sync_time, false)
        } else if cache_only && !wire_only {
            crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
            return FALSE;
        } else {
            match fetch_http_url(&url, dw_timeout, max_bytes) {
                Ok((b, t)) => (b, t, false),
                Err(e) => {
                    crate::teb::set_last_error(e);
                    return FALSE;
                }
            }
        }
    } else {
        crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
        return FALSE;
    };

    if check_cancelled(h_async_retrieve) {
        crate::teb::set_last_error(ERROR_CANCELLED);
        return FALSE;
    }

    let expires = match build_retrieved_context(psz_object_oid, &raw_bytes, ppv_object) {
        Ok(exp) => exp,
        Err(e) => {
            crate::teb::set_last_error(e);
            return FALSE;
        }
    };

    // Update optional CRYPT_RETRIEVE_AUX_INFO::pLastSyncTime
    if !p_aux_info.is_null() {
        let cb = std::ptr::read_unaligned(p_aux_info as *const u32);
        if cb >= 16 {
            let p_sync =
                std::ptr::read_unaligned((p_aux_info as *const u8).add(8) as *const *mut u64);
            if !p_sync.is_null() {
                std::ptr::write_unaligned(p_sync, sync_time);
            }
        }
    }

    if !from_file && (dw_retrieval_flags & CRYPT_DONT_CACHE_RESULT) == 0 {
        cache_response(
            cache_generation,
            url,
            CachedUrlObject {
                bytes: raw_bytes,
                sync_time,
                expires_filetime: expires,
            },
        );
    }

    TRUE
}

pub unsafe extern "win64" fn CryptRetrieveObjectByUrlA(
    psz_url: LPCSTR,
    psz_object_oid: LPCSTR,
    dw_retrieval_flags: u32,
    dw_timeout: u32,
    ppv_object: *mut *mut c_void,
    h_async_retrieve: *mut c_void,
    p_credentials: *const c_void,
    pv_verify: *mut c_void,
    p_aux_info: *mut c_void,
) -> BOOL {
    if !ppv_object.is_null() {
        std::ptr::write_unaligned(ppv_object, std::ptr::null_mut());
    }
    if psz_url.is_null() || ppv_object.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let url = crate::strings::from_ansi(psz_url);
    let w_url = crate::strings::to_wide_z(&url);
    CryptRetrieveObjectByUrlW(
        w_url.as_ptr(),
        psz_object_oid,
        dw_retrieval_flags,
        dw_timeout,
        ppv_object,
        h_async_retrieve,
        p_credentials,
        pv_verify,
        p_aux_info,
    )
}

pub unsafe extern "win64" fn CryptInstallCancelRetrieval(
    pfn_cancel: *const c_void,
    pv_arg: *const c_void,
    dw_flags: u32,
    pv_reserved: *mut c_void,
) -> BOOL {
    if pfn_cancel.is_null() || dw_flags != 0 || !pv_reserved.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let tid = std::thread::current().id();
    let mut st = NET_STATE.lock().unwrap();
    if st.cancel_hooks.contains_key(&tid) {
        crate::teb::set_last_error(err::ERROR_ALREADY_EXISTS);
        return FALSE;
    }
    st.cancel_hooks.insert(
        tid,
        CancelHook {
            pfn_cancel: pfn_cancel as usize,
            pv_arg: pv_arg as usize,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn CryptUninstallCancelRetrieval(
    dw_flags: u32,
    pv_reserved: *mut c_void,
) -> BOOL {
    if dw_flags != 0 || !pv_reserved.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let tid = std::thread::current().id();
    let mut st = NET_STATE.lock().unwrap();
    if st.cancel_hooks.remove(&tid).is_some() {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_NOT_FOUND);
        FALSE
    }
}

pub unsafe extern "win64" fn CryptCancelAsyncRetrieval(h_async_retrieve: *mut c_void) -> BOOL {
    if h_async_retrieve.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    NET_STATE
        .lock()
        .unwrap()
        .cancelled_async
        .insert(h_async_retrieve as usize);
    TRUE
}

pub unsafe extern "win64" fn CryptCancelAsynchronousRetrieval(
    h_async_retrieve: *mut c_void,
) -> BOOL {
    CryptCancelAsyncRetrieval(h_async_retrieve)
}

pub unsafe extern "win64" fn CryptFlushTimeValidObject(
    psz_flush_time_valid_oid: LPCSTR,
    pv_para: *mut c_void,
    _p_issuer: *const c_void,
    _dw_flags: u32,
    _pv_reserved: *mut c_void,
) -> BOOL {
    if psz_flush_time_valid_oid.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !is_int_oid(psz_flush_time_valid_oid) {
        crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
        return FALSE;
    }
    let oid = (psz_flush_time_valid_oid as usize) & 0xFFFF;
    let mut urls_to_remove = Vec::new();
    match oid {
        TIME_VALID_OID_FLUSH_CTL | TIME_VALID_OID_FLUSH_CRL => {
            // pv_para is a CTL/CRL context (not a CertContext); clear cache safely without dereferencing.
        }
        TIME_VALID_OID_FLUSH_CRL_FROM_CERT | TIME_VALID_OID_FLUSH_FRESHEST_CRL_FROM_CERT => {
            if !pv_para.is_null() {
                let ext_oid = if oid == TIME_VALID_OID_FLUSH_CRL_FROM_CERT {
                    OID_CRL_DIST_POINTS
                } else {
                    OID_FRESHEST_CRL
                };
                let cert = std::ptr::read_unaligned(pv_para as *const CertContext);
                if !cert.p_cert_info.is_null() {
                    let ci = std::ptr::read_unaligned(cert.p_cert_info);
                    let encoded_der =
                        if !cert.pb_cert_encoded.is_null() && cert.cb_cert_encoded > 0 {
                            Some(std::slice::from_raw_parts(
                                cert.pb_cert_encoded,
                                cert.cb_cert_encoded as usize,
                            ))
                        } else {
                            None
                        };
                    if let Some(ext_bytes) = find_context_ext_value(
                        ci.c_extension,
                        ci.rg_extension,
                        encoded_der,
                        false,
                        ext_oid,
                    ) {
                        let blob = CryptDataBlob {
                            cb_data: ext_bytes.len() as u32,
                            pb_data: ext_bytes.as_ptr(),
                        };
                        if let Ok(u) = extract_cdp_urls(&blob) {
                            urls_to_remove.extend(u);
                        }
                    }
                }
            }
        }
        TIME_VALID_OID_FLUSH_FRESHEST_CRL_FROM_CRL => {
            if !pv_para.is_null() {
                let crl = std::ptr::read_unaligned(pv_para as *const CrlContext);
                if !crl.p_crl_info.is_null() {
                    let ci = std::ptr::read_unaligned(crl.p_crl_info);
                    let encoded_der = if !crl.pb_crl_encoded.is_null() && crl.cb_crl_encoded > 0 {
                        Some(std::slice::from_raw_parts(
                            crl.pb_crl_encoded,
                            crl.cb_crl_encoded as usize,
                        ))
                    } else {
                        None
                    };
                    if let Some(ext_bytes) = find_context_ext_value(
                        ci.c_extension,
                        ci.rg_extension,
                        encoded_der,
                        true,
                        OID_FRESHEST_CRL,
                    ) {
                        let blob = CryptDataBlob {
                            cb_data: ext_bytes.len() as u32,
                            pb_data: ext_bytes.as_ptr(),
                        };
                        if let Ok(u) = extract_cdp_urls(&blob) {
                            urls_to_remove.extend(u);
                        }
                    }
                }
            }
        }
        _ => {
            crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
            return FALSE;
        }
    }

    let mut st = NET_STATE.lock().unwrap();
    if urls_to_remove.is_empty() {
        st.cache_generation = st.cache_generation.wrapping_add(1);
        st.url_cache.clear();
    } else {
        for u in urls_to_remove {
            st.url_cache.remove(&u);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CryptGetTimeValidObject(
    psz_time_valid_oid: LPCSTR,
    pv_para: *mut c_void,
    _p_issuer: *const c_void,
    pft_valid_for: *const u64,
    dw_flags: u32,
    dw_timeout: u32,
    ppv_object: *mut *mut c_void,
    p_credentials: *const c_void,
    _p_extra_info: *mut c_void,
) -> BOOL {
    if !ppv_object.is_null() {
        std::ptr::write_unaligned(ppv_object, std::ptr::null_mut());
    }
    if psz_time_valid_oid.is_null() || pv_para.is_null() || ppv_object.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !is_int_oid(psz_time_valid_oid) {
        crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
        return FALSE;
    }
    let oid = (psz_time_valid_oid as usize) & 0xFFFF;
    let url_oid = match oid {
        TIME_VALID_OID_GET_CRL_FROM_CERT => URL_OID_CERTIFICATE_CRL_DIST_POINT,
        TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CERT => URL_OID_CERTIFICATE_FRESHEST_CRL,
        TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CRL => URL_OID_CRL_FRESHEST_CRL,
        TIME_VALID_OID_GET_CTL | TIME_VALID_OID_GET_CRL => {
            crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
            return FALSE;
        }
        _ => {
            crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
            return FALSE;
        }
    };

    let mut arr_sz = 0u32;
    if CryptGetObjectUrl(
        url_oid as LPCSTR,
        pv_para,
        0,
        std::ptr::null_mut(),
        &mut arr_sz,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ) == FALSE
        || arr_sz == 0
    {
        return FALSE;
    }
    let mut buf = vec![0u8; arr_sz as usize];
    if CryptGetObjectUrl(
        url_oid as LPCSTR,
        pv_para,
        0,
        buf.as_mut_ptr() as *mut c_void,
        &mut arr_sz,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ) == FALSE
    {
        return FALSE;
    }
    let arr = std::ptr::read_unaligned(buf.as_ptr() as *const CryptUrlArray);
    let check_time = if !pft_valid_for.is_null() {
        std::ptr::read_unaligned(pft_valid_for)
    } else {
        now_filetime()
    };

    for i in 0..arr.c_url as usize {
        let u_ptr = std::ptr::read_unaligned(arr.rgwsz_url.add(i));
        let mut obj: *mut c_void = std::ptr::null_mut();
        if CryptRetrieveObjectByUrlW(
            u_ptr,
            CONTEXT_OID_CRL as LPCSTR,
            dw_flags,
            dw_timeout,
            &mut obj,
            std::ptr::null_mut(),
            p_credentials,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == TRUE
            && !obj.is_null()
        {
            let crl = std::ptr::read_unaligned(obj as *const CrlContext);
            let time_ok = if !crl.p_crl_info.is_null() {
                let info = std::ptr::read_unaligned(crl.p_crl_info);
                info.next_update == 0 || check_time <= info.next_update
            } else {
                true
            };
            if time_ok {
                std::ptr::write_unaligned(ppv_object, obj);
                return TRUE;
            }
            crypt32::CertFreeCRLContext(obj);
        }
    }

    crate::teb::set_last_error(CRYPT_E_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn CertDllVerifyRevocation(
    _dw_encoding_type: u32,
    dw_rev_type: u32,
    c_context: u32,
    rgpv_context: *const *mut c_void,
    dw_flags: u32,
    p_rev_para: *const c_void,
    p_rev_status: *mut c_void,
) -> BOOL {
    if p_rev_status.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let status_cb = std::ptr::read_unaligned(p_rev_status as *const u32);
    if status_cb != OLD_CERT_REVOCATION_STATUS_SIZE
        && status_cb != std::mem::size_of::<CertRevocationStatus>() as u32
    {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    // Zero all fields after cbSize
    std::ptr::write_bytes(
        (p_rev_status as *mut u8).add(4),
        0,
        (status_cb as usize) - 4,
    );

    if c_context == 0 || rgpv_context.is_null() {
        std::ptr::write_unaligned((p_rev_status as *mut u8).add(8) as *mut u32, E_INVALIDARG as u32);
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let check_time = if !p_rev_para.is_null() {
        let para_cb = std::ptr::read_unaligned(p_rev_para as *const u32);
        if para_cb >= CERT_REVOCATION_PARA_NO_EXTRA_SIZE {
            let pft = std::ptr::read_unaligned(
                (p_rev_para as *const u8).add(40) as *const *const u64,
            );
            if !pft.is_null() {
                std::ptr::read_unaligned(pft)
            } else {
                now_filetime()
            }
        } else {
            now_filetime()
        }
    } else {
        now_filetime()
    };

    let mut error = err::ERROR_SUCCESS;
    let mut err_idx = 0u32;
    if dw_rev_type != CERT_CONTEXT_REVOCATION_TYPE {
        error = CRYPT_E_NO_REVOCATION_CHECK;
    } else {
        for i in 0..c_context {
            let ctx = std::ptr::read_unaligned(rgpv_context.add(i as usize));
            let res = verify_single_cert_revocation(
                ctx as *const CertContext,
                check_time,
                dw_flags,
                p_rev_para as *const CertRevocationPara,
            );
            if res != err::ERROR_SUCCESS {
                error = res;
                err_idx = i;
                break;
            }
        }
    }

    if error != err::ERROR_SUCCESS {
        std::ptr::write_unaligned((p_rev_status as *mut u8).add(4) as *mut u32, err_idx);
        std::ptr::write_unaligned((p_rev_status as *mut u8).add(8) as *mut u32, error);
        crate::teb::set_last_error(error);
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn CryptVerifyRevocation(
    dw_encoding_type: u32,
    dw_rev_type: u32,
    c_context: u32,
    rgpv_context: *const *mut c_void,
    dw_flags: u32,
    p_rev_para: *const c_void,
    p_rev_status: *mut c_void,
) -> BOOL {
    CertDllVerifyRevocation(
        dw_encoding_type,
        dw_rev_type,
        c_context,
        rgpv_context,
        dw_flags,
        p_rev_para,
        p_rev_status,
    )
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    registration::change(true)
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    registration::change(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_logoff_forgets_cached_public_objects_including_in_flight_responses() {
        let key = "https://fixture.invalid/test".to_string();
        let response = CachedUrlObject {
            bytes: vec![1, 2],
            sync_time: 1,
            expires_filetime: 0,
        };
        let generation = NET_STATE.lock().unwrap().cache_generation;
        cache_response(generation, key.clone(), response.clone());
        let mut record = [0xa5u8; 58];
        let event = record[1..].as_mut_ptr().cast();
        record[1..5].copy_from_slice(&55u32.to_le_bytes());
        unsafe { CryptnetWlxLogoffEvent(event) };
        assert!(NET_STATE.lock().unwrap().url_cache.contains_key(&key));
        record[1..5].copy_from_slice(&56u32.to_le_bytes());
        let saved = record;
        unsafe { CryptnetWlxLogoffEvent(event) };
        assert_eq!(saved, record);
        assert!(!NET_STATE.lock().unwrap().url_cache.contains_key(&key));
        cache_response(generation, key.clone(), response);
        assert!(!NET_STATE.lock().unwrap().url_cache.contains_key(&key));
    }

    // Wine test vectors: cert with CRL Dist Point (http://winehq.org) and cert with AIA CA Issuers (http://winehq.org)
    const CERT_WITH_CRL_DIST_POINT: &[u8] = &[
        0x30, 0x81, 0x9b, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01, 0x30, 0x0d, 0x06, 0x09,
        0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05, 0x00, 0x30, 0x14, 0x31, 0x12,
        0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x09, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c,
        0x61, 0x6e, 0x67, 0x30, 0x22, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x31,
        0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31,
        0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10,
        0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x09, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e,
        0x67, 0x30, 0x07, 0x30, 0x02, 0x06, 0x00, 0x03, 0x01, 0x00, 0xa3, 0x29, 0x30, 0x27, 0x30,
        0x25, 0x06, 0x03, 0x55, 0x1d, 0x1f, 0x01, 0x01, 0xff, 0x04, 0x1b, 0x30, 0x19, 0x30, 0x17,
        0xa0, 0x15, 0xa0, 0x13, 0x86, 0x11, 0x68, 0x74, 0x74, 0x70, 0x3a, 0x2f, 0x2f, 0x77, 0x69,
        0x6e, 0x65, 0x68, 0x71, 0x2e, 0x6f, 0x72, 0x67,
    ];

    const CERT_WITH_AIA_CA_ISSUERS: &[u8] = &[
        0x30, 0x82, 0x01, 0x3c, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01, 0x30, 0x0b, 0x06,
        0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x30, 0x14, 0x31, 0x12, 0x30,
        0x10, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x09, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61,
        0x6e, 0x67, 0x30, 0x1e, 0x17, 0x0d, 0x30, 0x39, 0x31, 0x30, 0x32, 0x38, 0x30, 0x30, 0x30,
        0x30, 0x30, 0x30, 0x5a, 0x17, 0x0d, 0x32, 0x30, 0x31, 0x31, 0x32, 0x37, 0x30, 0x30, 0x30,
        0x30, 0x30, 0x30, 0x5a, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x03,
        0x13, 0x09, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e, 0x67, 0x30, 0x81, 0xa5, 0x30,
        0x0b, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x03, 0x81, 0x95,
        0x00, 0x06, 0x02, 0x00, 0x00, 0x00, 0x24, 0x00, 0x00, 0x52, 0x53, 0x41, 0x31, 0x00, 0x04,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x2f, 0xb2, 0x8c, 0xff, 0x6c, 0xf1, 0xb1, 0x61, 0x9c,
        0x3a, 0x8f, 0x5e, 0x35, 0x2f, 0x1f, 0xd5, 0xcf, 0x2a, 0xf6, 0x9e, 0x37, 0xe8, 0x89, 0xa2,
        0xb1, 0x1c, 0xc0, 0x1c, 0xb6, 0x72, 0x45, 0x97, 0xe5, 0x88, 0x3d, 0xfe, 0xa6, 0x27, 0xea,
        0xd6, 0x07, 0x0f, 0xcd, 0xba, 0x49, 0x06, 0x16, 0xdb, 0xad, 0x06, 0x76, 0x39, 0x4c, 0x15,
        0xdf, 0xe2, 0x07, 0xc5, 0x99, 0x1b, 0x98, 0x4b, 0xc3, 0x8e, 0x89, 0x12, 0x95, 0x9e, 0x3b,
        0xb9, 0x59, 0xfe, 0x91, 0x33, 0xc1, 0x1f, 0xce, 0x8f, 0xab, 0x93, 0x25, 0x01, 0x3e, 0xde,
        0xf1, 0x58, 0x3b, 0xe7, 0x7a, 0x03, 0x14, 0x07, 0x09, 0x0a, 0x21, 0x2d, 0x12, 0x11, 0x08,
        0x78, 0x07, 0x9e, 0x34, 0xc3, 0xc5, 0xde, 0xb2, 0xd8, 0xd7, 0x86, 0x0d, 0x0d, 0xcd, 0x81,
        0xa4, 0x2d, 0x7c, 0x82, 0x50, 0xca, 0x2a, 0xc2, 0x99, 0xe5, 0xf3, 0xca, 0x7e, 0xad, 0xa3,
        0x31, 0x30, 0x2f, 0x30, 0x2d, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01,
        0x04, 0x21, 0x30, 0x1f, 0x30, 0x1d, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30,
        0x02, 0x86, 0x11, 0x68, 0x74, 0x74, 0x70, 0x3a, 0x2f, 0x2f, 0x77, 0x69, 0x6e, 0x65, 0x68,
        0x71, 0x2e, 0x6f, 0x72, 0x67,
    ];

    const ROOT_SIGNED_CRL: &[u8] = &[
        0x30, 0x81, 0xe6, 0x30, 0x53, 0x30, 0x0b, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d,
        0x01, 0x01, 0x05, 0x30, 0x10, 0x31, 0x0e, 0x30, 0x0c, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13,
        0x05, 0x43, 0x65, 0x72, 0x74, 0x31, 0x17, 0x0d, 0x30, 0x37, 0x30, 0x35, 0x30, 0x31, 0x30,
        0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x17, 0x0d, 0x30, 0x37, 0x31, 0x32, 0x33, 0x31, 0x32,
        0x33, 0x35, 0x39, 0x35, 0x39, 0x5a, 0x30, 0x14, 0x30, 0x12, 0x02, 0x01, 0x01, 0x17, 0x0d,
        0x30, 0x37, 0x31, 0x30, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x0b,
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x03, 0x81, 0x81, 0x00,
        0x94, 0x84, 0x0a, 0xad, 0x63, 0xe3, 0x05, 0xc1, 0xd8, 0x94, 0x44, 0xeb, 0x30, 0x03, 0xa1,
        0xb4, 0x7b, 0x09, 0x2f, 0xf6, 0xef, 0x0f, 0xe5, 0x58, 0x70, 0x67, 0xac, 0x32, 0x91, 0xc0,
        0x9d, 0xf1, 0x2b, 0xf4, 0xb3, 0xcf, 0xdd, 0x1d, 0x74, 0x7b, 0x6f, 0x59, 0x36, 0x73, 0xca,
        0xcd, 0x9c, 0xb6, 0xd9, 0x35, 0x39, 0x45, 0x8d, 0xfd, 0xf9, 0x65, 0xf3, 0x42, 0x2c, 0x2c,
        0xa6, 0xfc, 0xd2, 0x23, 0x6c, 0x73, 0x28, 0x21, 0x47, 0x22, 0x88, 0x36, 0x7d, 0xd8, 0xf0,
        0xd0, 0xca, 0x11, 0x20, 0x50, 0x6b, 0x1e, 0xb1, 0x16, 0x16, 0xde, 0xa6, 0xc1, 0x8d, 0x18,
        0xf1, 0x42, 0x22, 0x1d, 0x95, 0x11, 0xd7, 0xa9, 0x8f, 0x90, 0xe5, 0x2f, 0x71, 0x52, 0x47,
        0xe0, 0x45, 0xb1, 0x5a, 0x2c, 0x72, 0x8a, 0x25, 0xca, 0xd6, 0x96, 0xa2, 0x7b, 0x83, 0x4c,
        0xa3, 0x24, 0x7e, 0xdd, 0x45, 0xa1, 0x38, 0xf8,
    ];

    fn wrap_tbs_as_x509_cert(tbs: &[u8]) -> Vec<u8> {
        let sig_alg: &[u8] = &[
            0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05,
            0x00,
        ];
        let sig_val: &[u8] = &[0x03, 0x05, 0x00, 0x01, 0x02, 0x03, 0x04];
        let body_len = tbs.len() + sig_alg.len() + sig_val.len();
        let mut out = Vec::with_capacity(body_len + 4);
        out.push(0x30);
        if body_len < 0x80 {
            out.push(body_len as u8);
        } else if body_len <= 0xFF {
            out.push(0x81);
            out.push(body_len as u8);
        } else {
            out.push(0x82);
            out.push((body_len >> 8) as u8);
            out.push((body_len & 0xFF) as u8);
        }
        out.extend_from_slice(tbs);
        out.extend_from_slice(sig_alg);
        out.extend_from_slice(sig_val);
        out
    }

    #[test]
    fn get_object_url_cdp_and_aia() {
        unsafe {
            assert_eq!(
                CryptGetObjectUrl(
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // CRL Dist Point cert
            let cert_cdp_der = wrap_tbs_as_x509_cert(CERT_WITH_CRL_DIST_POINT);
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_cdp_der.as_ptr(),
                cert_cdp_der.len() as u32,
            );
            assert!(!cert.is_null());

            let mut sz = 0u32;
            assert_eq!(
                CryptGetObjectUrl(
                    URL_OID_CERTIFICATE_CRL_DIST_POINT as LPCSTR,
                    cert,
                    0,
                    std::ptr::null_mut(),
                    &mut sz,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            let mut buf = vec![0u8; sz as usize];
            assert_eq!(
                CryptGetObjectUrl(
                    URL_OID_CERTIFICATE_CRL_DIST_POINT as LPCSTR,
                    cert,
                    CRYPT_GET_URL_FROM_EXTENSION,
                    buf.as_mut_ptr() as *mut c_void,
                    &mut sz,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            let arr = std::ptr::read_unaligned(buf.as_ptr() as *const CryptUrlArray);
            assert_eq!(arr.c_url, 1);
            let u0 = std::ptr::read_unaligned(arr.rgwsz_url);
            assert_eq!(crate::strings::from_wide(u0), "http://winehq.org");
            crypt32::CertFreeCertificateContext(cert);

            // AIA CA Issuers cert
            let cert_aia_der = wrap_tbs_as_x509_cert(CERT_WITH_AIA_CA_ISSUERS);
            let cert2 = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_aia_der.as_ptr(),
                cert_aia_der.len() as u32,
            );
            assert!(!cert2.is_null());
            let mut sz2 = 0u32;
            assert_eq!(
                CryptGetObjectUrl(
                    URL_OID_CERTIFICATE_ISSUER as LPCSTR,
                    cert2,
                    0,
                    std::ptr::null_mut(),
                    &mut sz2,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            let mut buf2 = vec![0u8; sz2 as usize];
            assert_eq!(
                CryptGetObjectUrl(
                    URL_OID_CERTIFICATE_ISSUER as LPCSTR,
                    cert2,
                    0,
                    buf2.as_mut_ptr() as *mut c_void,
                    &mut sz2,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            let arr2 = std::ptr::read_unaligned(buf2.as_ptr() as *const CryptUrlArray);
            assert_eq!(arr2.c_url, 1);
            let u2 = std::ptr::read_unaligned(arr2.rgwsz_url);
            assert_eq!(crate::strings::from_wide(u2), "http://winehq.org");
            crypt32::CertFreeCertificateContext(cert2);
        }
    }

    #[test]
    fn retrieve_object_by_url_file_and_cancel_and_revocation() {
        unsafe {
            let tmp_dir = std::env::temp_dir();
            let cert_path = tmp_dir.join(format!("port_factory_cryptnet_test_{}.cer", std::process::id()));
            let crl_path = tmp_dir.join(format!("port_factory_cryptnet_test_{}.crl", std::process::id()));
            let cert_der = wrap_tbs_as_x509_cert(CERT_WITH_CRL_DIST_POINT);
            std::fs::write(&cert_path, &cert_der).unwrap();
            std::fs::write(&crl_path, ROOT_SIGNED_CRL).unwrap();

            let cert_url = format!("file://{}\0", cert_path.display());
            let crl_url = format!("file://{}\0", crl_path.display());

            // 1. Retrieve raw CRYPT_BLOB_ARRAY via CryptRetrieveObjectByUrlA
            let mut blob_arr_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptRetrieveObjectByUrlA(
                    cert_url.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    &mut blob_arr_ptr,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert!(!blob_arr_ptr.is_null());
            let arr = std::ptr::read_unaligned(blob_arr_ptr as *const CryptBlobArray);
            assert_eq!(arr.c_blob, 1);
            let b0 = std::ptr::read_unaligned(arr.rg_blob);
            assert_eq!(b0.cb_data as usize, cert_der.len());
            crypt32::CryptMemFree(blob_arr_ptr);

            // 2. Retrieve certificate context + aux last sync time
            let mut sync_ft = 0u64;
            let mut aux = CryptRetrieveAuxInfo {
                cb_size: std::mem::size_of::<CryptRetrieveAuxInfo>() as u32,
                p_last_sync_time: &mut sync_ft,
                dw_max_url_retrieval_byte_count: 0,
                p_cache_resync_time: std::ptr::null_mut(),
                p_error_status: std::ptr::null_mut(),
            };
            let mut cert_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptRetrieveObjectByUrlA(
                    cert_url.as_ptr(),
                    CONTEXT_OID_CERTIFICATE as LPCSTR,
                    0,
                    0,
                    &mut cert_ctx,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut aux as *mut _ as *mut c_void,
                ),
                TRUE
            );
            assert!(!cert_ctx.is_null());
            assert_ne!(sync_ft, 0);

            // 3. Retrieve CRL context
            let mut crl_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptRetrieveObjectByUrlA(
                    crl_url.as_ptr(),
                    CONTEXT_OID_CRL as LPCSTR,
                    0,
                    0,
                    &mut crl_ctx,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert!(!crl_ctx.is_null());
            crypt32::CertFreeCRLContext(crl_ctx);

            // 4. Async cancellation blocks retrieval
            let async_h = 0x1234usize as *mut c_void;
            assert_eq!(CryptCancelAsynchronousRetrieval(async_h), TRUE);
            let mut cancelled_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptRetrieveObjectByUrlA(
                    cert_url.as_ptr(),
                    CONTEXT_OID_CERTIFICATE as LPCSTR,
                    0,
                    0,
                    &mut cancelled_obj,
                    async_h,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CANCELLED);

            // 5. CryptFlushTimeValidObject
            assert_eq!(
                CryptFlushTimeValidObject(
                    TIME_VALID_OID_GET_CRL as LPCSTR,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                ),
                TRUE
            );

            // 6. CertDllVerifyRevocation / CryptVerifyRevocation validation & status
            let mut rev_status = CertRevocationStatus {
                cb_size: std::mem::size_of::<CertRevocationStatus>() as u32,
                dw_index: 99,
                dw_error: 99,
                dw_reason: 99,
                f_has_freshness_time: 0,
                dw_freshness_time: 0,
            };
            assert_eq!(
                CryptVerifyRevocation(
                    X509_ASN_ENCODING,
                    CERT_CONTEXT_REVOCATION_TYPE,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &mut rev_status as *mut _ as *mut c_void,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
            assert_eq!(rev_status.dw_error, E_INVALIDARG as u32);

            let contexts = [cert_ctx];
            assert_eq!(
                CertDllVerifyRevocation(
                    X509_ASN_ENCODING,
                    CERT_CONTEXT_REVOCATION_TYPE,
                    1,
                    contexts.as_ptr(),
                    CERT_VERIFY_CACHE_ONLY_BASED_REVOCATION,
                    std::ptr::null(),
                    &mut rev_status as *mut _ as *mut c_void,
                ),
                FALSE
            );
            assert_eq!(rev_status.dw_error, CRYPT_E_REVOCATION_OFFLINE);
            assert_eq!(rev_status.dw_index, 0);

            crypt32::CertFreeCertificateContext(cert_ctx);
            let _ = std::fs::remove_file(&cert_path);
            let _ = std::fs::remove_file(&crl_path);
        }
    }

    #[test]
    fn retrieve_object_by_url_http_loopback_with_redirect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut req = [0u8; 1024];
                    let n = s.read(&mut req).unwrap_or(0);
                    let req_s = String::from_utf8_lossy(&req[..n]);
                    if req_s.starts_with("GET /redirect ") {
                        let resp = "HTTP/1.1 302 Found\r\nLocation: /ca.crl\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(resp.as_bytes());
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/pkix-crl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            ROOT_SIGNED_CRL.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(ROOT_SIGNED_CRL);
                    }
                    let _ = s.flush();
                }
            }
        });

        unsafe {
            let url_w = crate::strings::to_wide_z(&format!("http://127.0.0.1:{port}/redirect"));
            let mut crl_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptRetrieveObjectByUrlW(
                    url_w.as_ptr(),
                    CONTEXT_OID_CRL as LPCSTR,
                    CRYPT_WIRE_ONLY_RETRIEVAL,
                    5000,
                    &mut crl_ctx,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert!(!crl_ctx.is_null());
            crypt32::CertFreeCRLContext(crl_ctx);
        }
        let _ = server.join();
    }

    #[test]
    fn time_valid_oids_and_http_size_cap_safety() {
        unsafe {
            // 1. Verify TIME_VALID_OID_* constants match wincrypt.h values (4 = cert freshest, 5 = crl freshest)
            assert_eq!(TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CERT, 4);
            assert_eq!(TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CRL, 5);

            // Passing a real CRL_CONTEXT (96-byte CrlInfo, NOT 208-byte CertInfo) to OIDs 1/2/5
            // in CryptFlushTimeValidObject and OIDs 2/5 in CryptGetTimeValidObject must never over-read.
            let crl = crypt32::CertCreateCRLContext(
                X509_ASN_ENCODING,
                ROOT_SIGNED_CRL.as_ptr(),
                ROOT_SIGNED_CRL.len() as u32,
            );
            assert!(!crl.is_null());

            // Flush with CRL context on OID 1, 2, 5 must succeed safely
            assert_eq!(
                CryptFlushTimeValidObject(
                    TIME_VALID_OID_FLUSH_CTL as LPCSTR,
                    crl,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(
                CryptFlushTimeValidObject(
                    TIME_VALID_OID_FLUSH_CRL as LPCSTR,
                    crl,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(
                CryptFlushTimeValidObject(
                    TIME_VALID_OID_FLUSH_FRESHEST_CRL_FROM_CRL as LPCSTR,
                    crl,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                ),
                TRUE
            );

            // CryptGetTimeValidObject with OID 2 (non-cert) returns CRYPT_E_NOT_FOUND without casting to CertContext
            let mut out_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptGetTimeValidObject(
                    TIME_VALID_OID_GET_CRL as LPCSTR,
                    crl,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    &mut out_obj,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);

            // OID 5 routes to URL_OID_CRL_FRESHEST_CRL (CrlContext); ROOT_SIGNED_CRL has no Freshest CRL ext -> CRYPT_E_NOT_FOUND
            assert_eq!(
                CryptGetTimeValidObject(
                    TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CRL as LPCSTR,
                    crl,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    &mut out_obj,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
            crypt32::CertFreeCRLContext(crl);

            // OID 4 routes to URL_OID_CERTIFICATE_FRESHEST_CRL (CertContext)
            let cert_der = wrap_tbs_as_x509_cert(CERT_WITH_CRL_DIST_POINT);
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!cert.is_null());
            assert_eq!(
                CryptGetTimeValidObject(
                    TIME_VALID_OID_GET_FRESHEST_CRL_FROM_CERT as LPCSTR,
                    cert,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    &mut out_obj,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
            crypt32::CertFreeCertificateContext(cert);

            // 2. HTTP size cap: huge Content-Length and unbounded body > dw_max_url_retrieval_byte_count are rejected cleanly
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                for _ in 0..2 {
                    if let Ok((mut s, _)) = listener.accept() {
                        let mut req = [0u8; 512];
                        let n = s.read(&mut req).unwrap_or(0);
                        let req_s = String::from_utf8_lossy(&req[..n]);
                        if req_s.starts_with("GET /huge-cl ") {
                            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 999999999999\r\nConnection: close\r\n\r\nhello";
                            let _ = s.write_all(resp.as_bytes());
                        } else {
                            let resp = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
                            let _ = s.write_all(resp.as_bytes());
                            let _ = s.write_all(&[0x41u8; 256]);
                        }
                        let _ = s.flush();
                    }
                }
            });

            let huge_url = crate::strings::to_wide_z(&format!("http://127.0.0.1:{port}/huge-cl"));
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptRetrieveObjectByUrlW(
                    huge_url.as_ptr(),
                    std::ptr::null(),
                    CRYPT_WIRE_ONLY_RETRIEVAL,
                    5000,
                    &mut obj,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);

            let small_limit_url =
                crate::strings::to_wide_z(&format!("http://127.0.0.1:{port}/unbounded"));
            let mut aux = CryptRetrieveAuxInfo {
                cb_size: std::mem::size_of::<CryptRetrieveAuxInfo>() as u32,
                p_last_sync_time: std::ptr::null_mut(),
                dw_max_url_retrieval_byte_count: 64,
                p_cache_resync_time: std::ptr::null_mut(),
                p_error_status: std::ptr::null_mut(),
            };
            assert_eq!(
                CryptRetrieveObjectByUrlW(
                    small_limit_url.as_ptr(),
                    std::ptr::null(),
                    CRYPT_WIRE_ONLY_RETRIEVAL,
                    5000,
                    &mut obj,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut aux as *mut _ as *mut c_void,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            let _ = server.join();
        }
    }
}
