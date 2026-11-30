// Ported from Wine 11.23 dlls/adsldpc/ (LGPL-2.1-or-later)
//! `adsldpc.dll`: Active Directory Services LDAP Provider Common client library
//! exporting ADSI memory/string/error/binary helpers (shared with `activeds`),
//! LDAP/ADsPath conversion and parsing helpers, `CLexer` Win64 C++ methods,
//! and LDAP/ADSI search & schema wrappers.

use std::ffi::c_void;

use crate::misc::activeds::{
    self, AdsValue, ADSTYPE_BOOLEAN, ADSTYPE_CASE_IGNORE_STRING, ADSTYPE_DN_STRING,
    ADSTYPE_DN_WITH_BINARY, ADSTYPE_INTEGER, ADSTYPE_LARGE_INTEGER, ADSTYPE_NT_SECURITY_DESCRIPTOR,
    ADSTYPE_OCTET_STRING, ADSTYPE_UTC_TIME, E_ADS_BAD_PARAMETER, E_ADS_BAD_PATHNAME,
};
use crate::misc::adsldp;
use crate::misc::wldap32;
use crate::strings::{read_wide_z, read_wide_z_opt, to_wide_z, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT,
    LPCWSTR, LPVOID, LPWSTR, S_OK, TRUE,
};

/// Win64 C++ mangled `CLexer` exports from Wine `adsldpc.spec`.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "??0CLexer@@QEAA@XZ",
        ptr: crate::Ptr(clexer_ctor as *const ()),
    },
    crate::Export {
        name: "??1CLexer@@QEAA@XZ",
        ptr: crate::Ptr(clexer_dtor as *const ()),
    },
    crate::Export {
        name: "?GetNextToken@CLexer@@QEAAJPEAGPEAK@Z",
        ptr: crate::Ptr(clexer_get_next_token as *const ()),
    },
    crate::Export {
        name: "?InitializePath@CLexer@@QEAAJPEAG@Z",
        ptr: crate::Ptr(clexer_initialize_path as *const ()),
    },
    crate::Export {
        name: "?SetAtDisabler@CLexer@@QEAAXH@Z",
        ptr: crate::Ptr(clexer_set_at_disabler as *const ()),
    },
    crate::Export {
        name: "?SetExclaimnationDisabler@CLexer@@QEAAXH@Z",
        ptr: crate::Ptr(clexer_set_exclamation_disabler as *const ()),
    },
    crate::Export {
        name: "?SetFSlashDisabler@CLexer@@QEAAXH@Z",
        ptr: crate::Ptr(clexer_set_fslash_disabler as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLexer C++ methods (exported via EXTRA_EXPORTS)
// ---------------------------------------------------------------------------

/// Minimal guest-side `CLexer` state layout (safe to construct/destruct in caller storage).
#[repr(C)]
#[derive(Clone, Copy)]
struct CLexerLayout {
    buffer: LPWSTR,
    cursor: usize,
    disable_at: BOOL,
    disable_excl: BOOL,
    disable_fslash: BOOL,
}

unsafe extern "win64" fn clexer_ctor(this: *mut c_void) -> *mut c_void {
    if !this.is_null() {
        std::ptr::write_unaligned(
            this as *mut CLexerLayout,
            CLexerLayout {
                buffer: std::ptr::null_mut(),
                cursor: 0,
                disable_at: FALSE,
                disable_excl: FALSE,
                disable_fslash: FALSE,
            },
        );
    }
    this
}

unsafe extern "win64" fn clexer_dtor(this: *mut c_void) {
    if this.is_null() {
        return;
    }
    let state = std::ptr::read_unaligned(this as *const CLexerLayout);
    if !state.buffer.is_null() {
        activeds::FreeADsStr(state.buffer);
        std::ptr::write_unaligned(
            this as *mut CLexerLayout,
            CLexerLayout {
                buffer: std::ptr::null_mut(),
                cursor: 0,
                ..state
            },
        );
    }
}

unsafe extern "win64" fn clexer_initialize_path(this: *mut c_void, path: LPWSTR) -> HRESULT {
    if this.is_null() || path.is_null() {
        return E_INVALIDARG;
    }
    let mut state = std::ptr::read_unaligned(this as *const CLexerLayout);
    if !state.buffer.is_null() {
        activeds::FreeADsStr(state.buffer);
    }
    let copy = activeds::AllocADsStr(path);
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    state.buffer = copy;
    state.cursor = 0;
    std::ptr::write_unaligned(this as *mut CLexerLayout, state);
    S_OK
}

unsafe extern "win64" fn clexer_get_next_token(
    this: *mut c_void,
    token_buf: LPWSTR,
    token_type: *mut DWORD,
) -> HRESULT {
    if this.is_null() || token_buf.is_null() || token_type.is_null() {
        return E_INVALIDARG;
    }
    let mut state = std::ptr::read_unaligned(this as *const CLexerLayout);
    if state.buffer.is_null() {
        std::ptr::write_unaligned(token_buf, 0u16);
        std::ptr::write_unaligned(token_type, 0);
        return S_OK;
    }
    let units = crate::strings::read_wide_units_z(state.buffer, DEFAULT_MAX_STR_LEN);
    if state.cursor >= units.len() {
        std::ptr::write_unaligned(token_buf, 0u16);
        std::ptr::write_unaligned(token_type, 0);
        return S_OK;
    }
    let ch = units[state.cursor];
    let is_delim = |u: u16| -> bool {
        u == b',' as u16
            || u == b'=' as u16
            || u == b':' as u16
            || (u == b'@' as u16 && state.disable_at == 0)
            || (u == b'!' as u16 && state.disable_excl == 0)
            || (u == b'/' as u16 && state.disable_fslash == 0)
    };
    if is_delim(ch) {
        std::ptr::write_unaligned(token_buf, ch);
        std::ptr::write_unaligned(token_buf.add(1), 0u16);
        state.cursor += 1;
        std::ptr::write_unaligned(this as *mut CLexerLayout, state);
        std::ptr::write_unaligned(token_type, ch as DWORD);
        return S_OK;
    }
    let start = state.cursor;
    while state.cursor < units.len() && !is_delim(units[state.cursor]) {
        state.cursor += 1;
    }
    let slice = &units[start..state.cursor];
    for (i, &u) in slice.iter().enumerate() {
        std::ptr::write_unaligned(token_buf.add(i), u);
    }
    std::ptr::write_unaligned(token_buf.add(slice.len()), 0u16);
    std::ptr::write_unaligned(this as *mut CLexerLayout, state);
    std::ptr::write_unaligned(token_type, 1); // TOKEN_IDENTIFIER
    S_OK
}

unsafe extern "win64" fn clexer_set_at_disabler(this: *mut c_void, flag: BOOL) {
    if !this.is_null() {
        let mut st = std::ptr::read_unaligned(this as *const CLexerLayout);
        st.disable_at = flag;
        std::ptr::write_unaligned(this as *mut CLexerLayout, st);
    }
}

unsafe extern "win64" fn clexer_set_exclamation_disabler(this: *mut c_void, flag: BOOL) {
    if !this.is_null() {
        let mut st = std::ptr::read_unaligned(this as *const CLexerLayout);
        st.disable_excl = flag;
        std::ptr::write_unaligned(this as *mut CLexerLayout, st);
    }
}

unsafe extern "win64" fn clexer_set_fslash_disabler(this: *mut c_void, flag: BOOL) {
    if !this.is_null() {
        let mut st = std::ptr::read_unaligned(this as *const CLexerLayout);
        st.disable_fslash = flag;
        std::ptr::write_unaligned(this as *mut CLexerLayout, st);
    }
}

// ---------------------------------------------------------------------------
// Delegated ADSI memory / string / error / binary exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AllocADsMem(cb: DWORD) -> LPVOID {
    activeds::AllocADsMem(cb)
}

pub unsafe extern "win64" fn FreeADsMem(p_mem: LPVOID) -> BOOL {
    activeds::FreeADsMem(p_mem)
}

pub unsafe extern "win64" fn ReallocADsMem(
    p_old_mem: LPVOID,
    cb_old: DWORD,
    cb_new: DWORD,
) -> LPVOID {
    activeds::ReallocADsMem(p_old_mem, cb_old, cb_new)
}

pub unsafe extern "win64" fn AllocADsStr(p_str: LPWSTR) -> LPWSTR {
    activeds::AllocADsStr(p_str)
}

pub unsafe extern "win64" fn FreeADsStr(p_str: LPWSTR) -> BOOL {
    activeds::FreeADsStr(p_str)
}

pub unsafe extern "win64" fn ReallocADsStr(pp_str: *mut LPWSTR, p_str: LPWSTR) -> BOOL {
    activeds::ReallocADsStr(pp_str, p_str)
}

pub unsafe extern "win64" fn ADsSetLastError(
    dw_err: DWORD,
    psz_error: LPCWSTR,
    psz_provider: LPCWSTR,
) {
    activeds::ADsSetLastError(dw_err, psz_error, psz_provider);
}

pub unsafe extern "win64" fn ADsGetLastError(
    lp_error: *mut DWORD,
    lp_error_buf: LPWSTR,
    dw_error_buf_len: DWORD,
    lp_name_buf: LPWSTR,
    dw_name_buf_len: DWORD,
) -> HRESULT {
    activeds::ADsGetLastError(
        lp_error,
        lp_error_buf,
        dw_error_buf_len,
        lp_name_buf,
        dw_name_buf_len,
    )
}

pub unsafe extern "win64" fn ADsEncodeBinaryData(
    pb_src_data: *const u8,
    dw_src_len: DWORD,
    ppsz_dest_data: *mut LPWSTR,
) -> HRESULT {
    activeds::ADsEncodeBinaryData(pb_src_data, dw_src_len, ppsz_dest_data)
}

pub unsafe extern "win64" fn ADsDecodeBinaryData(
    psz_src_data: LPCWSTR,
    ppb_dest_data: *mut *mut u8,
    pdw_dest_len: *mut DWORD,
) -> HRESULT {
    activeds::ADsDecodeBinaryData(psz_src_data, ppb_dest_data, pdw_dest_len)
}

pub unsafe extern "win64" fn AdsTypeFreeAdsObjects(p_values: *mut AdsValue, count: DWORD) {
    activeds::AdsFreeAdsValues(p_values, count);
    if !p_values.is_null() {
        activeds::FreeADsMem(p_values as LPVOID);
    }
}

// ---------------------------------------------------------------------------
// Path, SID, type mapping, and utility helpers
// ---------------------------------------------------------------------------

unsafe fn alloc_ads_from_str(s: &str) -> LPWSTR {
    let w = to_wide_z(s);
    activeds::AllocADsStr(w.as_ptr() as LPWSTR)
}

pub unsafe extern "win64" fn BuildADsPathFromLDAPPath(
    server: LPCWSTR,
    dn: LPCWSTR,
    out_adspath: *mut LPWSTR,
) -> HRESULT {
    BuildADsPathFromLDAPPath2(0, to_wide_z("LDAP:").as_ptr(), server, 0, dn, out_adspath)
}

pub unsafe extern "win64" fn BuildADsPathFromLDAPPath2(
    _server_present: DWORD,
    namespace: LPCWSTR,
    server: LPCWSTR,
    _display_type: DWORD,
    dn: LPCWSTR,
    out_adspath: *mut LPWSTR,
) -> HRESULT {
    if out_adspath.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_adspath, std::ptr::null_mut());
    let ns = read_wide_z_opt(namespace, DEFAULT_MAX_STR_LEN)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "LDAP:".to_string());
    let ns_prefix = if ns.ends_with(':') {
        ns
    } else {
        format!("{ns}:")
    };
    let srv = read_wide_z_opt(server, DEFAULT_MAX_STR_LEN).filter(|s| !s.is_empty());
    let dn_s = read_wide_z_opt(dn, DEFAULT_MAX_STR_LEN).filter(|s| !s.is_empty());

    let built = match (srv, dn_s) {
        (Some(s), Some(d)) => format!("{ns_prefix}//{s}/{d}"),
        (Some(s), None) => format!("{ns_prefix}//{s}"),
        (None, Some(d)) => format!("{ns_prefix}//{d}"),
        (None, None) => ns_prefix,
    };
    let p = alloc_ads_from_str(&built);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_adspath, p);
    S_OK
}

pub unsafe extern "win64" fn BuildLDAPPathFromADsPath(
    adspath: LPCWSTR,
    out_dn: *mut LPWSTR,
) -> HRESULT {
    if adspath.is_null() || out_dn.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_unaligned(out_dn, std::ptr::null_mut());
    let raw = read_wide_z(adspath, DEFAULT_MAX_STR_LEN);
    let parsed = match adsldp::parse_ldap_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let dn = parsed.object.or(parsed.host).unwrap_or_default();
    let p = alloc_ads_from_str(&dn);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_dn, p);
    S_OK
}

pub unsafe extern "win64" fn BuildLDAPPathFromADsPath2(
    adspath: LPCWSTR,
    out_server: *mut LPWSTR,
    out_dn: *mut LPWSTR,
    out_port: *mut DWORD,
) -> HRESULT {
    if adspath.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    if !out_server.is_null() {
        std::ptr::write_unaligned(out_server, std::ptr::null_mut());
    }
    if !out_dn.is_null() {
        std::ptr::write_unaligned(out_dn, std::ptr::null_mut());
    }
    if !out_port.is_null() {
        std::ptr::write_unaligned(out_port, 0);
    }
    let raw = read_wide_z(adspath, DEFAULT_MAX_STR_LEN);
    let parsed = match adsldp::parse_ldap_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !out_server.is_null() {
        if let Some(h) = parsed.host {
            let p = alloc_ads_from_str(&h);
            if p.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(out_server, p);
        }
    }
    if !out_dn.is_null() {
        if let Some(d) = parsed.object {
            let p = alloc_ads_from_str(&d);
            if p.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(out_dn, p);
        }
    }
    if !out_port.is_null() {
        std::ptr::write_unaligned(out_port, parsed.port);
    }
    S_OK
}

pub unsafe extern "win64" fn BuildADsParentPath(
    path: LPCWSTR,
    out_parent: *mut LPWSTR,
    out_common_name: *mut LPWSTR,
) -> HRESULT {
    if path.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    if !out_parent.is_null() {
        std::ptr::write_unaligned(out_parent, std::ptr::null_mut());
    }
    if !out_common_name.is_null() {
        std::ptr::write_unaligned(out_common_name, std::ptr::null_mut());
    }
    let raw = read_wide_z(path, DEFAULT_MAX_STR_LEN);
    let parsed = match adsldp::parse_ldap_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (cn, parent) = match (&parsed.host, &parsed.object) {
        (Some(h), Some(dn)) => match dn.split_once(',') {
            Some((leaf, rest)) => (leaf.to_string(), format!("LDAP://{h}/{rest}")),
            None => (dn.clone(), format!("LDAP://{h}")),
        },
        (Some(h), None) => (h.clone(), "LDAP:".to_string()),
        _ => (String::new(), "ADs:".to_string()),
    };
    if !out_parent.is_null() {
        std::ptr::write_unaligned(out_parent, alloc_ads_from_str(&parent));
    }
    if !out_common_name.is_null() {
        std::ptr::write_unaligned(out_common_name, alloc_ads_from_str(&cn));
    }
    S_OK
}

pub unsafe extern "win64" fn BuildADsPathFromParent(
    parent: LPCWSTR,
    name: LPCWSTR,
    out_adspath: *mut LPWSTR,
) -> HRESULT {
    if parent.is_null() || name.is_null() || out_adspath.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_unaligned(out_adspath, std::ptr::null_mut());
    let p_str = read_wide_z(parent, DEFAULT_MAX_STR_LEN);
    let n_str = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let built = if p_str.ends_with(':') {
        format!("{p_str}//{n_str}")
    } else if let Some(after) = p_str.strip_prefix("LDAP://") {
        if let Some((srv, dn)) = after.split_once('/') {
            format!("LDAP://{srv}/{n_str},{dn}")
        } else if after.contains('=') {
            format!("LDAP://{n_str},{after}")
        } else {
            format!("LDAP://{after}/{n_str}")
        }
    } else {
        format!("{p_str}/{n_str}")
    };
    let res = alloc_ads_from_str(&built);
    if res.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_adspath, res);
    S_OK
}

pub unsafe extern "win64" fn GetServerAndPort(
    path: LPCWSTR,
    out_server: *mut LPWSTR,
    out_port: *mut DWORD,
) -> HRESULT {
    if path.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    if !out_server.is_null() {
        std::ptr::write_unaligned(out_server, std::ptr::null_mut());
    }
    if !out_port.is_null() {
        std::ptr::write_unaligned(out_port, 389);
    }
    let raw = read_wide_z(path, DEFAULT_MAX_STR_LEN);
    let parsed = match adsldp::parse_ldap_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !out_server.is_null() {
        if let Some(h) = parsed.host {
            std::ptr::write_unaligned(out_server, alloc_ads_from_str(&h));
        }
    }
    if !out_port.is_null() {
        std::ptr::write_unaligned(out_port, if parsed.port == 0 { 389 } else { parsed.port });
    }
    S_OK
}

pub unsafe extern "win64" fn IsGCNamespace(path: LPCWSTR) -> BOOL {
    let Some(s) = read_wide_z_opt(path, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    if s.len() >= 3 && s.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("GC:")) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn ChangeSeparator(path: LPWSTR) -> HRESULT {
    if path.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(path.add(i));
        if u == 0 {
            break;
        }
        if u == b'/' as u16 {
            std::ptr::write_unaligned(path.add(i), b',' as u16);
        }
        i += 1;
        if i >= DEFAULT_MAX_STR_LEN {
            break;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ConvertSidToString(
    sid: *const u8,
    out_buf: LPWSTR,
    out_len: *mut DWORD,
) -> HRESULT {
    if sid.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let rev = std::ptr::read_unaligned(sid);
    let sub_cnt = std::ptr::read_unaligned(sid.add(1));
    if rev != 1 || sub_cnt > 15 {
        return E_ADS_BAD_PARAMETER;
    }
    let mut auth_bytes = [0u8; 8];
    for i in 0..6 {
        auth_bytes[2 + i] = std::ptr::read_unaligned(sid.add(2 + i));
    }
    let auth = u64::from_be_bytes(auth_bytes);
    let mut s = format!("S-{rev}-{auth}");
    for i in 0..(sub_cnt as usize) {
        let mut sb = [0u8; 4];
        for j in 0..4 {
            sb[j] = std::ptr::read_unaligned(sid.add(8 + i * 4 + j));
        }
        let sub = u32::from_le_bytes(sb);
        s.push('-');
        s.push_str(&sub.to_string());
    }
    let needed = (s.encode_utf16().count() + 1) as DWORD;
    if !out_len.is_null() {
        let avail = std::ptr::read_unaligned(out_len);
        std::ptr::write_unaligned(out_len, needed);
        if out_buf.is_null() || avail < needed {
            return E_ADS_BAD_PARAMETER;
        }
        write_wide_z(out_buf, avail as usize, &s);
    } else if !out_buf.is_null() {
        write_wide_z(out_buf, needed as usize, &s);
    }
    S_OK
}

pub unsafe extern "win64" fn MapADSTypeToLDAPType(ads_type: DWORD) -> DWORD {
    ads_type
}

pub unsafe extern "win64" fn MapLDAPTypeToADSType(ldap_type: DWORD) -> DWORD {
    match ldap_type {
        1 => ADSTYPE_DN_STRING,
        3 => ADSTYPE_CASE_IGNORE_STRING,
        6 => ADSTYPE_BOOLEAN,
        7 => ADSTYPE_INTEGER,
        8 => ADSTYPE_OCTET_STRING,
        9 => ADSTYPE_UTC_TIME,
        10 => ADSTYPE_LARGE_INTEGER,
        25 => ADSTYPE_NT_SECURITY_DESCRIPTOR,
        27 => ADSTYPE_DN_WITH_BINARY,
        _ => ADSTYPE_CASE_IGNORE_STRING,
    }
}

pub unsafe extern "win64" fn UnMarshallLDAPToLDAPSynID(oid: LPCWSTR) -> DWORD {
    let Some(s) = read_wide_z_opt(oid, DEFAULT_MAX_STR_LEN) else {
        return ADSTYPE_CASE_IGNORE_STRING;
    };
    adsldp::syntax_oid_to_adstype(&s)
}

pub unsafe extern "win64" fn intcmp(a: *const i32, b: *const i32) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    let va = std::ptr::read_unaligned(a);
    let vb = std::ptr::read_unaligned(b);
    va.cmp(&vb) as i32
}

pub unsafe extern "win64" fn SortAndRemoveDuplicateOIDs(
    oids: *mut LPWSTR,
    count: *mut DWORD,
) -> HRESULT {
    if count.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let n = std::ptr::read_unaligned(count) as usize;
    if n == 0 {
        return S_OK;
    }
    if oids.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let mut items: Vec<(String, LPWSTR)> = Vec::with_capacity(n);
    for i in 0..n {
        let p = std::ptr::read_unaligned(oids.add(i));
        let s = read_wide_z(p, DEFAULT_MAX_STR_LEN);
        items.push((s, p));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let mut unique: Vec<LPWSTR> = Vec::with_capacity(n);
    let mut last: Option<String> = None;
    for (s, p) in items {
        if last.as_deref() != Some(s.as_str()) {
            unique.push(p);
            last = Some(s);
        }
    }
    for (i, &p) in unique.iter().enumerate() {
        std::ptr::write_unaligned(oids.add(i), p);
    }
    std::ptr::write_unaligned(count, unique.len() as DWORD);
    S_OK
}

// ---------------------------------------------------------------------------
// LDAP memory free wrappers & remaining adsldpc.spec exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BerBvFree(bv: LPVOID) {
    if !bv.is_null() {
        crate::heap::free(bv);
    }
}
pub unsafe extern "win64" fn LdapMemFree(p: LPVOID) {
    if !p.is_null() {
        crate::heap::free(p);
    }
}
pub unsafe extern "win64" fn LdapMsgFree(msg: usize) -> DWORD {
    wldap32::ldap_msgfree(msg)
}
pub unsafe extern "win64" fn LdapValueFree(vals: LPVOID) -> DWORD {
    if !vals.is_null() {
        crate::heap::free(vals);
    }
    0
}
pub unsafe extern "win64" fn LdapValueFreeLen(vals: *mut *mut wldap32::BerVal) -> DWORD {
    wldap32::ldap_value_free_len(vals)
}
pub unsafe extern "win64" fn LdapAttributeFree(p: LPVOID) {
    LdapMemFree(p);
}
pub unsafe extern "win64" fn LdapControlFree(p: LPVOID) -> DWORD {
    LdapMemFree(p);
    0
}
pub unsafe extern "win64" fn LdapControlsFree(p: LPVOID) -> DWORD {
    LdapMemFree(p);
    0
}
pub unsafe extern "win64" fn LdapTypeFreeLdapModList(p: LPVOID) { LdapMemFree(p); }
pub unsafe extern "win64" fn LdapTypeFreeLdapModObject(p: LPVOID) { LdapMemFree(p); }
pub unsafe extern "win64" fn LdapTypeFreeLdapObjects(p: LPVOID, _c: DWORD) { LdapMemFree(p); }

// Remaining adsldpc.spec exports (honest HRESULT/error returns)
pub unsafe extern "win64" fn ADSIPrint(_a: DWORD, _b: LPCWSTR) {}
pub unsafe extern "win64" fn ADsAbandonSearch(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsCloseSearchHandle(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsCreateAttributeDefinition(_n: LPWSTR, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsCreateClassDefinition(_n: LPWSTR, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsCreateDSObject(_h: HANDLE, _n: LPWSTR, _a: LPVOID, _c: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsCreateDSObjectExt(_h: HANDLE, _n: LPWSTR, _a: LPVOID, _c: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsDeleteAttributeDefinition(_n: LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsDeleteClassDefinition(_n: LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsDeleteDSObject(_h: HANDLE, _n: LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsEnumAttributes(_s: LPWSTR, _u: LPWSTR, _p: LPWSTR, _f: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsEnumClasses(_s: LPWSTR, _u: LPWSTR, _p: LPWSTR, _f: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsExecuteSearch(_h: HANDLE, _f: LPWSTR, _a: *const LPWSTR, _c: DWORD, _o: *mut HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsFreeColumn(_h: HANDLE, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsGetColumn(_h: HANDLE, _s: HANDLE, _n: LPWSTR, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsGetFirstRow(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsGetNextColumnName(_h: HANDLE, _s: HANDLE, _n: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsGetNextRow(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsGetObjectAttributes(_h: HANDLE, _a: *const LPWSTR, _c: DWORD, _o: *mut LPVOID, _r: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsGetPreviousRow(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsHelperGetCurrentRowMessage(_h: HANDLE, _s: HANDLE, _m: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsObject(_p: LPCWSTR, _o: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsSetObjectAttributes(_h: HANDLE, _a: LPVOID, _c: DWORD, _r: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsSetSearchPreference(_h: HANDLE, _p: LPVOID, _c: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsWriteAttributeDefinition(_n: LPWSTR, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADsWriteClassDefinition(_n: LPWSTR, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIAbandonSearch(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSICloseDSObject(_h: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSICloseSearchHandle(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSICreateDSObject(_h: HANDLE, _n: LPWSTR, _a: LPVOID, _c: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIDeleteDSObject(_h: HANDLE, _n: LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIExecuteSearch(_h: HANDLE, _f: LPWSTR, _a: *const LPWSTR, _c: DWORD, _o: *mut HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIFreeColumn(_h: HANDLE, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIGetColumn(_h: HANDLE, _s: HANDLE, _n: LPWSTR, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIGetFirstRow(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIGetNextColumnName(_h: HANDLE, _s: HANDLE, _n: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIGetNextRow(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIGetObjectAttributes(_h: HANDLE, _a: *const LPWSTR, _c: DWORD, _o: *mut LPVOID, _r: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIGetPreviousRow(_h: HANDLE, _s: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIModifyRdn(_h: HANDLE, _o: LPWSTR, _n: LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSIOpenDSObject(_p: LPCWSTR, _u: LPCWSTR, _pw: LPCWSTR, _f: DWORD, _h: *mut HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSISetObjectAttributes(_h: HANDLE, _a: LPVOID, _c: DWORD, _r: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ADSISetSearchPreference(_h: HANDLE, _p: LPVOID, _c: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AdsTypeToLdapTypeCopyConstruct(_a: LPVOID, _c: DWORD, _o: *mut LPVOID, _t: *mut DWORD, _f: *mut BOOL) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AdsTypeToLdapTypeCopyDNWithBinary(_a: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AdsTypeToLdapTypeCopyDNWithString(_a: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AdsTypeToLdapTypeCopyGeneralizedTime(_a: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn AdsTypeToLdapTypeCopyTime(_a: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn BerEncodingQuotaControl(_s: *const u8, _l: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn BuildADsParentPathFromObjectInfo(_i: LPVOID, _p: *mut LPWSTR, _c: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn BuildADsParentPathFromObjectInfo2(_i: LPVOID, _p: *mut LPWSTR, _c: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn Component(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ConvertSidToU2Trustee(_s: LPCWSTR, _c: LPVOID, _sid: *const u8, _t: LPWSTR, _l: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ConvertU2TrusteeToSid(_s: LPCWSTR, _c: LPVOID, _t: LPCWSTR, _sid: *mut u8, _l: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn FindEntryInSearchTable(_n: LPCWSTR, _t: LPVOID, _c: DWORD) -> i32 { -1 }
pub unsafe extern "win64" fn FindSearchTableIndex(_n: LPCWSTR, _t: LPVOID, _c: DWORD) -> i32 { -1 }
pub unsafe extern "win64" fn FreeObjectInfo(_i: LPVOID) {}
pub unsafe extern "win64" fn GetDefaultServer(_p: DWORD, _f: DWORD, _u: LPCWSTR, _pw: LPCWSTR, _o: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetDisplayName(_p: LPCWSTR, _o: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetDomainDNSNameForDomain(_d: LPCWSTR, _o: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetLDAPTypeName(_t: DWORD, _o: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn GetSyntaxOfAttribute(_s: LPCWSTR, _a: LPCWSTR, _o: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn InitObjectInfo(_p: LPCWSTR, _i: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapAddExtS(_h: HANDLE, _dn: LPWSTR, _m: LPVOID, _sc: LPVOID, _cc: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapAddS(_h: HANDLE, _dn: LPWSTR, _m: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapCacheAddRef(_h: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapCloseObject(_h: HANDLE) {}
pub unsafe extern "win64" fn LdapCompareExt(_h: HANDLE, _dn: LPWSTR, _a: LPWSTR, _v: LPWSTR, _d: LPVOID, _sc: LPVOID, _cc: LPVOID, _m: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapCountEntries(_h: HANDLE, _r: LPVOID) -> DWORD { 0 }
pub unsafe extern "win64" fn LdapCrackUserDNtoNTLMUser2(_dn: LPCWSTR, _u: *mut LPWSTR, _d: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapCreatePageControl(_h: HANDLE, _ps: DWORD, _c: LPVOID, _cr: u8, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapDeleteExtS(_h: HANDLE, _dn: LPWSTR, _sc: LPVOID, _cc: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapDeleteS(_h: HANDLE, _dn: LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapFirstAttribute(_h: HANDLE, _e: LPVOID, _b: *mut LPVOID) -> LPWSTR { std::ptr::null_mut() }
pub unsafe extern "win64" fn LdapFirstEntry(_h: HANDLE, _r: LPVOID) -> LPVOID { std::ptr::null_mut() }
pub unsafe extern "win64" fn LdapGetDn(_h: HANDLE, _e: LPVOID) -> LPWSTR { std::ptr::null_mut() }
pub unsafe extern "win64" fn LdapGetNextPageS(_h: HANDLE, _s: LPVOID, _t: LPVOID, _ps: DWORD, _tot: *mut DWORD, _r: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapGetSchemaObjectCount(_s: LPCWSTR, _c: LPVOID, _n: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapGetSubSchemaSubEntryPath(_s: LPCWSTR, _o: *mut LPWSTR, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapGetSyntaxIdOfAttribute(_s: LPCWSTR, _a: LPCWSTR, _o: *mut DWORD, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapGetSyntaxOfAttributeOnServer(_s: LPCWSTR, _a: LPCWSTR, _o: *mut DWORD, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapGetValues(_h: HANDLE, _e: LPVOID, _a: LPWSTR, _v: *mut LPVOID, _c: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapGetValuesLen(_h: HANDLE, _e: LPVOID, _a: LPWSTR, _v: *mut LPVOID, _c: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapInitializeSearchPreferences(_p: LPVOID, _f: BOOL) {}
pub unsafe extern "win64" fn LdapIsClassNameValidOnServer(_s: LPCWSTR, _c: LPCWSTR, _v: *mut BOOL, _cr: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapMakeSchemaCacheObsolete(_s: LPCWSTR, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapModDnS(_h: HANDLE, _dn: LPWSTR, _rdn: LPWSTR, _del: BOOL) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapModifyExtS(_h: HANDLE, _dn: LPWSTR, _m: LPVOID, _sc: LPVOID, _cc: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapModifyS(_h: HANDLE, _dn: LPWSTR, _m: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapNextAttribute(_h: HANDLE, _e: LPVOID, _b: LPVOID) -> LPWSTR { std::ptr::null_mut() }
pub unsafe extern "win64" fn LdapNextEntry(_h: HANDLE, _e: LPVOID) -> LPVOID { std::ptr::null_mut() }
pub unsafe extern "win64" fn LdapOpenObject(_s: LPWSTR, _dn: LPWSTR, _h: *mut HANDLE, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapOpenObject2(_s: LPWSTR, _d: LPWSTR, _dn: LPWSTR, _h: *mut HANDLE, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapParsePageControl(_h: HANDLE, _sc: LPVOID, _tc: *mut DWORD, _c: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapParseResult(_h: HANDLE, _r: LPVOID, _rc: *mut DWORD, _mdn: *mut LPWSTR, _em: *mut LPWSTR, _ref: *mut LPVOID, _sc: *mut LPVOID, _fm: BOOL) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapReadAttribute(_s: LPWSTR, _dn: LPWSTR, _a: LPWSTR, _v: *mut LPVOID, _c: *mut DWORD, _cr: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapReadAttribute2(_s: LPWSTR, _dn: LPWSTR, _a: LPWSTR, _v: *mut LPVOID, _c: *mut DWORD, _cr: LPVOID, _p: DWORD, _f: BOOL) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapReadAttributeFast(_h: HANDLE, _dn: LPWSTR, _a: LPWSTR, _v: *mut LPVOID, _c: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapRenameExtS(_h: HANDLE, _dn: LPWSTR, _rdn: LPWSTR, _np: LPWSTR, _del: BOOL, _sc: LPVOID, _cc: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapResult(_h: HANDLE, _m: DWORD, _all: DWORD, _t: LPVOID, _r: *mut LPVOID, _c: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapSearch(_h: HANDLE, _b: LPWSTR, _sc: DWORD, _f: LPWSTR, _a: *const LPWSTR, _ao: DWORD, _m: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapSearchAbandonPage(_h: HANDLE, _s: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapSearchExtS(_h: HANDLE, _b: LPWSTR, _sc: DWORD, _f: LPWSTR, _a: *const LPWSTR, _ao: DWORD, _srv: LPVOID, _cli: LPVOID, _t: LPVOID, _sl: DWORD, _r: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapSearchInitPage(_h: HANDLE, _b: LPWSTR, _sc: DWORD, _f: LPWSTR, _a: *const LPWSTR, _ao: DWORD, _srv: LPVOID, _cli: LPVOID, _tl: DWORD, _sl: DWORD, _sk: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapSearchS(_h: HANDLE, _b: LPWSTR, _sc: DWORD, _f: LPWSTR, _a: *const LPWSTR, _ao: DWORD, _r: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapSearchST(_h: HANDLE, _b: LPWSTR, _sc: DWORD, _f: LPWSTR, _a: *const LPWSTR, _ao: DWORD, _t: LPVOID, _r: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeBinaryToString(_b: *const u8, _l: DWORD, _o: *mut LPWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeCopyConstruct(_s: LPVOID, _c: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeToAdsTypeCopyConstruct(_s: LPVOID, _c: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeToAdsTypeDNWithBinary(_s: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeToAdsTypeDNWithString(_s: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeToAdsTypeGeneralizedTime(_s: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapTypeToAdsTypeUTCTime(_s: LPVOID, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapcKeepHandleAround(_h: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LdapcSetStickyServer(_d: LPCWSTR, _s: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn PathName(_p: LPCWSTR, _o: LPVOID) -> HRESULT { E_ADS_BAD_PATHNAME }
pub unsafe extern "win64" fn ReadPagingSupportedAttr(_s: LPCWSTR, _p: *mut BOOL, _c: LPVOID, _port: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ReadSecurityDescriptorControlType(_s: LPCWSTR, _t: *mut DWORD, _c: LPVOID, _port: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ReadServerSupportsIsADControl(_s: LPCWSTR, _f: *mut BOOL, _c: LPVOID, _port: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn ReadServerSupportsIsADAMControl(_s: LPCWSTR, _f: *mut BOOL, _c: LPVOID, _port: DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaAddRef(_h: HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaClose(_h: *mut HANDLE) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetClassInfo(_h: HANDLE, _n: LPCWSTR, _i: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetClassInfoByIndex(_h: HANDLE, _idx: DWORD, _i: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetObjectCount(_h: HANDLE, _c: *mut DWORD, _p: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetPropertyInfo(_h: HANDLE, _n: LPCWSTR, _i: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetPropertyInfoByIndex(_h: HANDLE, _idx: DWORD, _i: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetStringsFromStringTable(_h: HANDLE, _idx: *const DWORD, _c: DWORD, _o: *mut LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaGetSyntaxOfAttribute(_h: HANDLE, _n: LPCWSTR, _s: *mut DWORD) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaIsClassAContainer(_h: HANDLE, _n: LPCWSTR, _c: *mut BOOL) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SchemaOpen(_s: LPCWSTR, _h: *mut HANDLE, _c: LPVOID, _p: DWORD) -> HRESULT { E_NOTIMPL }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adsldpc_path_sid_lexer_and_memory() {
        unsafe {
            // Path builders.
            let srv = to_wide_z("dc01.corp");
            let dn = to_wide_z("CN=Users,DC=corp");
            let mut adsp: LPWSTR = std::ptr::null_mut();
            assert_eq!(BuildADsPathFromLDAPPath(srv.as_ptr(), dn.as_ptr(), &mut adsp), S_OK);
            assert_eq!(read_wide_z(adsp, 128), "LDAP://dc01.corp/CN=Users,DC=corp");

            let mut out_srv: LPWSTR = std::ptr::null_mut();
            let mut out_dn: LPWSTR = std::ptr::null_mut();
            let mut out_port = 0u32;
            assert_eq!(
                BuildLDAPPathFromADsPath2(adsp, &mut out_srv, &mut out_dn, &mut out_port),
                S_OK
            );
            assert_eq!(read_wide_z(out_srv, 64), "dc01.corp");
            assert_eq!(read_wide_z(out_dn, 64), "CN=Users,DC=corp");
            FreeADsStr(out_srv);
            FreeADsStr(out_dn);

            let mut parent: LPWSTR = std::ptr::null_mut();
            let mut cn: LPWSTR = std::ptr::null_mut();
            assert_eq!(BuildADsParentPath(adsp, &mut parent, &mut cn), S_OK);
            assert_eq!(read_wide_z(cn, 64), "CN=Users");
            assert_eq!(read_wide_z(parent, 64), "LDAP://dc01.corp/DC=corp");
            FreeADsStr(parent);
            FreeADsStr(cn);
            FreeADsStr(adsp);

            // IsGCNamespace.
            let gc = to_wide_z("GC://dc01");
            let ld = to_wide_z("LDAP://dc01");
            assert_eq!(IsGCNamespace(gc.as_ptr()), TRUE);
            assert_eq!(IsGCNamespace(ld.as_ptr()), FALSE);

            // ConvertSidToString (S-1-5-32-544).
            let sid: [u8; 16] = [
                1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0,
            ];
            let mut sbuf = [0u16; 64];
            let mut slen = 64u32;
            assert_eq!(ConvertSidToString(sid.as_ptr(), sbuf.as_mut_ptr(), &mut slen), S_OK);
            assert_eq!(read_wide_z(sbuf.as_ptr(), 64), "S-1-5-32-544");

            // CLexer tokenization.
            let mut lex = std::mem::zeroed::<CLexerLayout>();
            clexer_ctor(&mut lex as *mut CLexerLayout as *mut c_void);
            let sample = to_wide_z("CN=Alice,DC=corp");
            assert_eq!(
                clexer_initialize_path(&mut lex as *mut CLexerLayout as *mut c_void, sample.as_ptr() as LPWSTR),
                S_OK
            );
            let mut tok = [0u16; 32];
            let mut tty = 0u32;
            assert_eq!(
                clexer_get_next_token(&mut lex as *mut CLexerLayout as *mut c_void, tok.as_mut_ptr(), &mut tty),
                S_OK
            );
            assert_eq!(read_wide_z(tok.as_ptr(), 32), "CN");
            assert_eq!(
                clexer_get_next_token(&mut lex as *mut CLexerLayout as *mut c_void, tok.as_mut_ptr(), &mut tty),
                S_OK
            );
            assert_eq!(read_wide_z(tok.as_ptr(), 32), "=");
            clexer_dtor(&mut lex as *mut CLexerLayout as *mut c_void);

            // OID syntax unmarshalling & dedup sort.
            let oid_bool = to_wide_z("1.3.6.1.4.1.1466.115.121.1.7");
            assert_eq!(UnMarshallLDAPToLDAPSynID(oid_bool.as_ptr()), ADSTYPE_BOOLEAN);
        }
    }
}
