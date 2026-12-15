// Ported from Wine 11.23 dlls/credui/ (LGPL-2.1-or-later)
//! credui.dll: Windows Credential UI, username parsing, authentication buffer
//! packing/unpacking (`KERB_INTERACTIVE_LOGON` + DPAPI-protected buffers),
//! pending credential confirmation, SSO credential storage, and honest headless
//! `ERROR_CANCELLED` interactive prompts.

use crate::advapi32;
use crate::misc::crypt32;
use crate::types::{err, BOOL, FALSE, HRESULT, LPCSTR, LPCWSTR, LPSTR, LPWSTR, S_OK, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

mod factory485;
pub use factory485::DllGetClassObject;
// @exports DllGetClassObject

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structures (wincred.h / ntsecapi.h)
// ---------------------------------------------------------------------------

const ERROR_CANCELLED: u32 = 1223;
const ERROR_NO_SUCH_PACKAGE: u32 = 1364;
const ERROR_NOT_CAPABLE: u32 = 775;

const CRED_PACK_PROTECTED_CREDENTIALS: u32 = 0x0000_0001;
const CRED_PACK_ID_PROVIDER_CREDENTIALS: u32 = 0x0000_0002;
const CRED_PACK_GENERIC_CREDENTIALS: u32 = 0x0000_0004;
const CRED_PACK_WOW_BUFFER: u32 = 0x8000_0000;

const CREDUI_FLAGS_INCORRECT_PASSWORD: u32 = 0x0000_0001;
const CREDUI_FLAGS_SHOW_SAVE_CHECK_BOX: u32 = 0x0000_0040;
const CREDUI_FLAGS_ALWAYS_SHOW_UI: u32 = 0x0000_0080;
const CREDUI_FLAGS_GENERIC_CREDENTIALS: u32 = 0x0004_0000;

const CRED_TYPE_GENERIC: u32 = 1;
const CRED_TYPE_DOMAIN_PASSWORD: u32 = 2;
const CRED_PERSIST_ENTERPRISE: u32 = 3;

const KERB_INTERACTIVE_LOGON_MSG_TYPE: u32 = 2;
const KERB_WORKSTATION_UNLOCK_LOGON_MSG_TYPE: u32 = 11;

const PROTECTED_AUTH_MAGIC: [u8; 4] = *b"CPRO";
const PROTECTED_AUTH_VERSION: u32 = 1;
const PROTECTED_AUTH_ENTROPY: &[u8] = b"CredPackAuthenticationBuffer-v1";

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString64 {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: usize,
}
const _: () = assert!(std::mem::size_of::<UnicodeString64>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct KerbInteractiveLogon64 {
    message_type: u32,
    _pad: u32,
    logon_domain_name: UnicodeString64,
    user_name: UnicodeString64,
    password: UnicodeString64,
}
const _: () = assert!(std::mem::size_of::<KerbInteractiveLogon64>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
struct AdvapiCredentialW {
    flags: u32,
    ty: u32,
    target_name: LPWSTR,
    comment: LPWSTR,
    last_written: u64,
    credential_blob_size: u32,
    credential_blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *mut c_void,
    target_alias: LPWSTR,
    user_name: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<AdvapiCredentialW>() == 80);

// ---------------------------------------------------------------------------
// Internal state (pending confirmations & SSO credentials)
// ---------------------------------------------------------------------------

struct PendingCred {
    target: String,
    username: String,
    password: String,
    generic: bool,
}

impl Drop for PendingCred {
    fn drop(&mut self) {
        // Best-effort zeroization of plaintext password in memory.
        unsafe {
            for b in self.password.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
    }
}

struct SsoEntry {
    username: String,
    password: String,
}

impl Drop for SsoEntry {
    fn drop(&mut self) {
        unsafe {
            for b in self.password.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
    }
}

struct CredUiState {
    pending: HashMap<String, PendingCred>,
    sso: HashMap<String, SsoEntry>,
}

static CREDUI_STATE: LazyLock<Mutex<CredUiState>> = LazyLock::new(|| {
    Mutex::new(CredUiState {
        pending: HashMap::new(),
        sso: HashMap::new(),
    })
});

// ---------------------------------------------------------------------------
// Username parsing & authentication buffer pack/unpack helpers
// ---------------------------------------------------------------------------

fn split_user_and_domain(raw: &str) -> (String, String) {
    if let Some(pos) = raw.find('\\') {
        let domain = &raw[..pos];
        let user = &raw[pos + 1..];
        (user.to_string(), domain.to_string())
    } else if let Some(pos) = raw.rfind('@') {
        let user = &raw[..pos];
        let domain = &raw[pos + 1..];
        (user.to_string(), domain.to_string())
    } else {
        (raw.to_string(), String::new())
    }
}

fn pack_kerb_interactive_logon(domain: &str, user: &str, password: &str) -> Vec<u8> {
    let dom_u16: Vec<u16> = domain.encode_utf16().collect();
    let usr_u16: Vec<u16> = user.encode_utf16().collect();
    let pwd_u16: Vec<u16> = password.encode_utf16().collect();

    let hdr_sz = std::mem::size_of::<KerbInteractiveLogon64>();
    let dom_bytes = dom_u16.len() * 2;
    let usr_bytes = usr_u16.len() * 2;
    let pwd_bytes = pwd_u16.len() * 2;

    let dom_off = hdr_sz;
    let usr_off = dom_off + dom_bytes + 2;
    let pwd_off = usr_off + usr_bytes + 2;
    let total = pwd_off + pwd_bytes + 2;

    let mut buf = vec![0u8; total];
    let hdr = KerbInteractiveLogon64 {
        message_type: KERB_INTERACTIVE_LOGON_MSG_TYPE,
        _pad: 0,
        logon_domain_name: UnicodeString64 {
            length: dom_bytes as u16,
            maximum_length: (dom_bytes + 2) as u16,
            _pad: 0,
            buffer: dom_off,
        },
        user_name: UnicodeString64 {
            length: usr_bytes as u16,
            maximum_length: (usr_bytes + 2) as u16,
            _pad: 0,
            buffer: usr_off,
        },
        password: UnicodeString64 {
            length: pwd_bytes as u16,
            maximum_length: (pwd_bytes + 2) as u16,
            _pad: 0,
            buffer: pwd_off,
        },
    };
    unsafe {
        std::ptr::write_unaligned(buf.as_mut_ptr() as *mut KerbInteractiveLogon64, hdr);
    }

    let write_u16_slice = |dst: &mut [u8], off: usize, units: &[u16]| {
        for (i, &u) in units.iter().enumerate() {
            let le = u.to_le_bytes();
            dst[off + i * 2] = le[0];
            dst[off + i * 2 + 1] = le[1];
        }
    };
    write_u16_slice(&mut buf, dom_off, &dom_u16);
    write_u16_slice(&mut buf, usr_off, &usr_u16);
    write_u16_slice(&mut buf, pwd_off, &pwd_u16);
    buf
}

fn read_unicode_string_from_buf(
    buf: &[u8],
    buf_base_addr: usize,
    us: UnicodeString64,
) -> Option<String> {
    let byte_len = us.length as usize;
    if byte_len == 0 {
        return Some(String::new());
    }
    if byte_len % 2 != 0 {
        return None;
    }
    // Accept either self-relative byte offset OR in-buffer absolute address.
    let offset = if us.buffer <= buf.len() && us.buffer.checked_add(byte_len)? <= buf.len() {
        us.buffer
    } else if us.buffer >= buf_base_addr {
        let rel = us.buffer - buf_base_addr;
        if rel.checked_add(byte_len)? <= buf.len() {
            rel
        } else {
            return None;
        }
    } else {
        return None;
    };
    let slice = &buf[offset..offset + byte_len];
    let units: Vec<u16> = slice
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
}

fn unpack_kerb_interactive_logon(buf: &[u8], buf_base_addr: usize) -> Option<(String, String, String)> {
    if buf.len() < std::mem::size_of::<KerbInteractiveLogon64>() {
        return None;
    }
    let hdr = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const KerbInteractiveLogon64) };
    if hdr.message_type != KERB_INTERACTIVE_LOGON_MSG_TYPE
        && hdr.message_type != KERB_WORKSTATION_UNLOCK_LOGON_MSG_TYPE
    {
        return None;
    }
    let domain = read_unicode_string_from_buf(buf, buf_base_addr, hdr.logon_domain_name)?;
    let user = read_unicode_string_from_buf(buf, buf_base_addr, hdr.user_name)?;
    let password = read_unicode_string_from_buf(buf, buf_base_addr, hdr.password)?;
    Some((domain, user, password))
}

unsafe fn save_cred_to_advapi(target: &str, username: &str, password: &str, generic: bool) -> u32 {
    let mut w_target = crate::strings::to_wide_z(target);
    let mut w_user = crate::strings::to_wide_z(username);
    let mut pwd_bytes: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let cred = AdvapiCredentialW {
        flags: 0,
        ty: if generic { CRED_TYPE_GENERIC } else { CRED_TYPE_DOMAIN_PASSWORD },
        target_name: w_target.as_mut_ptr(),
        comment: std::ptr::null_mut(),
        last_written: 0,
        credential_blob_size: pwd_bytes.len() as u32,
        credential_blob: if pwd_bytes.is_empty() {
            std::ptr::null_mut()
        } else {
            pwd_bytes.as_mut_ptr()
        },
        persist: CRED_PERSIST_ENTERPRISE,
        attribute_count: 0,
        attributes: std::ptr::null_mut(),
        target_alias: std::ptr::null_mut(),
        user_name: w_user.as_mut_ptr(),
    };
    let ok = advapi32::CredWriteW(&cred as *const _ as *const c_void, 0);
    for b in &mut pwd_bytes {
        std::ptr::write_volatile(b, 0);
    }
    if ok == TRUE {
        err::ERROR_SUCCESS
    } else {
        crate::teb::last_error()
    }
}

unsafe fn try_read_existing_cred(
    target: &str,
    generic: bool,
    cur_user: &str,
) -> Option<(String, String)> {
    // A redacted domain password is not an empty password. Only generic
    // credentials can supply an application-readable password for this prompt.
    if !generic {
        return None;
    }
    let w_target = crate::strings::to_wide_z(target);
    let ty = CRED_TYPE_GENERIC;
    let mut out_ptr: *mut c_void = std::ptr::null_mut();
    if advapi32::CredReadW(w_target.as_ptr(), ty, 0, &mut out_ptr) == FALSE || out_ptr.is_null() {
        return None;
    }
    let cred = std::ptr::read_unaligned(out_ptr as *const AdvapiCredentialW);
    let user = crate::strings::from_wide_opt(cred.user_name).unwrap_or_default();
    let pwd = if !cred.credential_blob.is_null() && cred.credential_blob_size >= 2 {
        let bytes = std::slice::from_raw_parts(cred.credential_blob, cred.credential_blob_size as usize);
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::new()
    };
    advapi32::CredFree(out_ptr);
    if !cur_user.is_empty() && !cur_user.eq_ignore_ascii_case(&user) {
        return None;
    }
    Some((user, pwd))
}

unsafe fn pack_auth_buffer_common(
    dw_flags: u32,
    username_str: &str,
    password_str: &str,
    p_packed: *mut u8,
    pcb_packed: *mut u32,
) -> BOOL {
    let allowed = CRED_PACK_PROTECTED_CREDENTIALS
        | CRED_PACK_ID_PROVIDER_CREDENTIALS
        | CRED_PACK_GENERIC_CREDENTIALS
        | CRED_PACK_WOW_BUFFER;
    if (dw_flags & !allowed) != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_FLAGS);
        return FALSE;
    }

    let (user, domain) = if (dw_flags & CRED_PACK_GENERIC_CREDENTIALS) != 0 {
        (username_str.to_string(), String::new())
    } else {
        split_user_and_domain(username_str)
    };

    let raw_kerb = pack_kerb_interactive_logon(&domain, &user, password_str);
    let final_blob = if (dw_flags & CRED_PACK_PROTECTED_CREDENTIALS) != 0 {
        let Some(enc) = crypt32::dpapi_protect_bytes(
            false,
            "CredPackAuthBuf",
            PROTECTED_AUTH_ENTROPY,
            &raw_kerb,
        ) else {
            crate::teb::set_last_error(err::ERROR_INVALID_DATA);
            return FALSE;
        };
        let mut wrapped = Vec::with_capacity(12 + enc.len());
        wrapped.extend_from_slice(&PROTECTED_AUTH_MAGIC);
        wrapped.extend_from_slice(&PROTECTED_AUTH_VERSION.to_le_bytes());
        wrapped.extend_from_slice(&(enc.len() as u32).to_le_bytes());
        wrapped.extend_from_slice(&enc);
        wrapped
    } else {
        raw_kerb
    };

    let needed = final_blob.len() as u32;
    let cap = std::ptr::read_unaligned(pcb_packed);
    std::ptr::write_unaligned(pcb_packed, needed);
    if p_packed.is_null() || cap < needed {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(final_blob.as_ptr(), p_packed, final_blob.len());
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

unsafe fn unpack_auth_buffer_common(
    dw_flags: u32,
    p_auth_buffer: *const c_void,
    cb_auth_buffer: u32,
) -> Result<(String, String, String), u32> {
    if p_auth_buffer.is_null() || cb_auth_buffer < 12 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let slice = std::slice::from_raw_parts(p_auth_buffer as *const u8, cb_auth_buffer as usize);
    if slice.len() >= 12 && slice[0..4] == PROTECTED_AUTH_MAGIC {
        if (dw_flags & CRED_PACK_PROTECTED_CREDENTIALS) == 0 {
            return Err(ERROR_NOT_CAPABLE);
        }
        let ver = u32::from_le_bytes(slice[4..8].try_into().unwrap());
        let enc_len = u32::from_le_bytes(slice[8..12].try_into().unwrap()) as usize;
        if ver != PROTECTED_AUTH_VERSION || slice.len() < 12 + enc_len {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let Some((_descr, plain_kerb)) =
            crypt32::dpapi_unprotect_bytes(PROTECTED_AUTH_ENTROPY, &slice[12..12 + enc_len])
        else {
            return Err(ERROR_NOT_CAPABLE);
        };
        return unpack_kerb_interactive_logon(&plain_kerb, plain_kerb.as_ptr() as usize)
            .ok_or(err::ERROR_INVALID_PARAMETER);
    }
    unpack_kerb_interactive_logon(slice, p_auth_buffer as usize)
        .ok_or(err::ERROR_INVALID_PARAMETER)
}

// ---------------------------------------------------------------------------
// Exported Win64 credui.dll APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CredPackAuthenticationBufferW(
    dw_flags: u32,
    psz_user_name: LPWSTR,
    psz_password: LPWSTR,
    p_packed_credentials: *mut u8,
    pcb_packed_credentials: *mut u32,
) -> BOOL {
    if psz_user_name.is_null() || psz_password.is_null() || pcb_packed_credentials.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let user = crate::strings::from_wide(psz_user_name);
    let pass = crate::strings::from_wide(psz_password);
    pack_auth_buffer_common(dw_flags, &user, &pass, p_packed_credentials, pcb_packed_credentials)
}

pub unsafe extern "win64" fn CredPackAuthenticationBufferA(
    dw_flags: u32,
    psz_user_name: LPSTR,
    psz_password: LPSTR,
    p_packed_credentials: *mut u8,
    pcb_packed_credentials: *mut u32,
) -> BOOL {
    if psz_user_name.is_null() || psz_password.is_null() || pcb_packed_credentials.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let user = crate::strings::from_ansi(psz_user_name);
    let pass = crate::strings::from_ansi(psz_password);
    pack_auth_buffer_common(dw_flags, &user, &pass, p_packed_credentials, pcb_packed_credentials)
}

pub unsafe extern "win64" fn CredUnPackAuthenticationBufferW(
    dw_flags: u32,
    p_auth_buffer: *const c_void,
    cb_auth_buffer: u32,
    psz_user_name: LPWSTR,
    pcch_max_user_name: *mut u32,
    psz_domain_name: LPWSTR,
    pcch_max_domain_name: *mut u32,
    psz_password: LPWSTR,
    pcch_max_password: *mut u32,
) -> BOOL {
    if pcch_max_user_name.is_null() && pcch_max_domain_name.is_null() && pcch_max_password.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (domain, user, password) = match unpack_auth_buffer_common(dw_flags, p_auth_buffer, cb_auth_buffer) {
        Ok(v) => v,
        Err(code) => {
            crate::teb::set_last_error(code);
            return FALSE;
        }
    };

    // Per Microsoft Learn: if pcchMaxDomainName is NULL and domain is present, combine as DOMAIN\User in pszUserName.
    let out_user = if pcch_max_domain_name.is_null() && !domain.is_empty() {
        format!("{domain}\\{user}")
    } else {
        user
    };

    let user_w = crate::strings::to_wide_z(&out_user);
    let dom_w = crate::strings::to_wide_z(&domain);
    let pwd_w = crate::strings::to_wide_z(&password);

    let mut insufficient = false;
    if !pcch_max_user_name.is_null() {
        let cap = std::ptr::read_unaligned(pcch_max_user_name) as usize;
        if psz_user_name.is_null() || cap < user_w.len() {
            insufficient = true;
        }
    }
    if !pcch_max_domain_name.is_null() {
        let cap = std::ptr::read_unaligned(pcch_max_domain_name) as usize;
        if psz_domain_name.is_null() || cap < dom_w.len() {
            insufficient = true;
        }
    }
    if !pcch_max_password.is_null() {
        let cap = std::ptr::read_unaligned(pcch_max_password) as usize;
        if psz_password.is_null() || cap < pwd_w.len() {
            insufficient = true;
        }
    }

    if insufficient {
        if !pcch_max_user_name.is_null() {
            std::ptr::write_unaligned(pcch_max_user_name, user_w.len() as u32);
        }
        if !pcch_max_domain_name.is_null() {
            std::ptr::write_unaligned(pcch_max_domain_name, dom_w.len() as u32);
        }
        if !pcch_max_password.is_null() {
            std::ptr::write_unaligned(pcch_max_password, pwd_w.len() as u32);
        }
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }

    if !pcch_max_user_name.is_null() {
        for (i, &u) in user_w.iter().enumerate() {
            std::ptr::write_unaligned(psz_user_name.add(i), u);
        }
        std::ptr::write_unaligned(pcch_max_user_name, user_w.len() as u32);
    }
    if !pcch_max_domain_name.is_null() {
        for (i, &u) in dom_w.iter().enumerate() {
            std::ptr::write_unaligned(psz_domain_name.add(i), u);
        }
        std::ptr::write_unaligned(pcch_max_domain_name, dom_w.len() as u32);
    }
    if !pcch_max_password.is_null() {
        for (i, &u) in pwd_w.iter().enumerate() {
            std::ptr::write_unaligned(psz_password.add(i), u);
        }
        std::ptr::write_unaligned(pcch_max_password, pwd_w.len() as u32);
    }

    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CredUnPackAuthenticationBufferA(
    dw_flags: u32,
    p_auth_buffer: *const c_void,
    cb_auth_buffer: u32,
    psz_user_name: LPSTR,
    pcch_max_user_name: *mut u32,
    psz_domain_name: LPSTR,
    pcch_max_domain_name: *mut u32,
    psz_password: LPSTR,
    pcch_max_password: *mut u32,
) -> BOOL {
    if pcch_max_user_name.is_null() && pcch_max_domain_name.is_null() && pcch_max_password.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (domain, user, password) = match unpack_auth_buffer_common(dw_flags, p_auth_buffer, cb_auth_buffer) {
        Ok(v) => v,
        Err(code) => {
            crate::teb::set_last_error(code);
            return FALSE;
        }
    };

    let out_user = if pcch_max_domain_name.is_null() && !domain.is_empty() {
        format!("{domain}\\{user}")
    } else {
        user
    };

    let user_a: Vec<u8> = out_user.bytes().chain(std::iter::once(0)).collect();
    let dom_a: Vec<u8> = domain.bytes().chain(std::iter::once(0)).collect();
    let pwd_a: Vec<u8> = password.bytes().chain(std::iter::once(0)).collect();

    let mut insufficient = false;
    if !pcch_max_user_name.is_null() {
        let cap = std::ptr::read_unaligned(pcch_max_user_name) as usize;
        if psz_user_name.is_null() || cap < user_a.len() {
            insufficient = true;
        }
    }
    if !pcch_max_domain_name.is_null() {
        let cap = std::ptr::read_unaligned(pcch_max_domain_name) as usize;
        if psz_domain_name.is_null() || cap < dom_a.len() {
            insufficient = true;
        }
    }
    if !pcch_max_password.is_null() {
        let cap = std::ptr::read_unaligned(pcch_max_password) as usize;
        if psz_password.is_null() || cap < pwd_a.len() {
            insufficient = true;
        }
    }

    if insufficient {
        if !pcch_max_user_name.is_null() {
            std::ptr::write_unaligned(pcch_max_user_name, user_a.len() as u32);
        }
        if !pcch_max_domain_name.is_null() {
            std::ptr::write_unaligned(pcch_max_domain_name, dom_a.len() as u32);
        }
        if !pcch_max_password.is_null() {
            std::ptr::write_unaligned(pcch_max_password, pwd_a.len() as u32);
        }
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }

    if !pcch_max_user_name.is_null() {
        std::ptr::copy_nonoverlapping(user_a.as_ptr(), psz_user_name, user_a.len());
        std::ptr::write_unaligned(pcch_max_user_name, user_a.len() as u32);
    }
    if !pcch_max_domain_name.is_null() {
        std::ptr::copy_nonoverlapping(dom_a.as_ptr(), psz_domain_name, dom_a.len());
        std::ptr::write_unaligned(pcch_max_domain_name, dom_a.len() as u32);
    }
    if !pcch_max_password.is_null() {
        std::ptr::copy_nonoverlapping(pwd_a.as_ptr(), psz_password, pwd_a.len());
        std::ptr::write_unaligned(pcch_max_password, pwd_a.len() as u32);
    }

    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CredUIParseUserNameW(
    psz_user_name: LPCWSTR,
    psz_user: LPWSTR,
    ul_max_user_chars: u32,
    psz_domain: LPWSTR,
    ul_max_domain_chars: u32,
) -> u32 {
    if psz_user_name.is_null()
        || psz_user.is_null()
        || ul_max_user_chars == 0
        || psz_domain.is_null()
        || ul_max_domain_chars == 0
    {
        return err::ERROR_INVALID_PARAMETER;
    }
    let raw = crate::strings::from_wide(psz_user_name);
    let (user, domain) = split_user_and_domain(&raw);
    let user_w = crate::strings::to_wide_z(&user);
    let dom_w = crate::strings::to_wide_z(&domain);
    if user_w.len() > ul_max_user_chars as usize || dom_w.len() > ul_max_domain_chars as usize {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    for (i, &u) in user_w.iter().enumerate() {
        std::ptr::write_unaligned(psz_user.add(i), u);
    }
    for (i, &u) in dom_w.iter().enumerate() {
        std::ptr::write_unaligned(psz_domain.add(i), u);
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CredUIParseUserNameA(
    psz_user_name: LPCSTR,
    psz_user: LPSTR,
    ul_max_user_chars: u32,
    psz_domain: LPSTR,
    ul_max_domain_chars: u32,
) -> u32 {
    if psz_user_name.is_null()
        || psz_user.is_null()
        || ul_max_user_chars == 0
        || psz_domain.is_null()
        || ul_max_domain_chars == 0
    {
        return err::ERROR_INVALID_PARAMETER;
    }
    let raw = crate::strings::from_ansi(psz_user_name);
    let (user, domain) = split_user_and_domain(&raw);
    if user.len() + 1 > ul_max_user_chars as usize || domain.len() + 1 > ul_max_domain_chars as usize {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(user.as_ptr(), psz_user, user.len());
    std::ptr::write_unaligned(psz_user.add(user.len()), 0);
    std::ptr::copy_nonoverlapping(domain.as_ptr(), psz_domain, domain.len());
    std::ptr::write_unaligned(psz_domain.add(domain.len()), 0);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CredUIConfirmCredentialsW(
    psz_target_name: LPCWSTR,
    b_confirm: BOOL,
) -> u32 {
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let target = crate::strings::from_wide(psz_target_name);
    let entry = {
        let mut st = CREDUI_STATE.lock().unwrap();
        st.pending.remove(&target.to_ascii_lowercase())
    };
    let Some(entry) = entry else {
        return err::ERROR_NOT_FOUND;
    };
    if b_confirm != 0 {
        save_cred_to_advapi(&entry.target, &entry.username, &entry.password, entry.generic)
    } else {
        err::ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn CredUIConfirmCredentialsA(
    psz_target_name: LPCSTR,
    b_confirm: BOOL,
) -> u32 {
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let target = crate::strings::from_ansi(psz_target_name);
    let w = crate::strings::to_wide_z(&target);
    CredUIConfirmCredentialsW(w.as_ptr(), b_confirm)
}

pub unsafe extern "win64" fn CredUIStoreSSOCredW(
    psz_realm: LPCWSTR,
    psz_username: LPCWSTR,
    psz_password: LPCWSTR,
    b_persist: BOOL,
) -> u32 {
    let realm = crate::strings::from_wide_opt(psz_realm).unwrap_or_default();
    let key = realm.to_ascii_lowercase();
    let user = crate::strings::from_wide_opt(psz_username).unwrap_or_default();
    if user.is_empty() {
        CREDUI_STATE.lock().unwrap().sso.remove(&key);
        return err::ERROR_SUCCESS;
    }
    let pwd = crate::strings::from_wide_opt(psz_password).unwrap_or_default();
    if b_persist != 0 {
        let target = format!("SSO:{realm}");
        let _ = save_cred_to_advapi(&target, &user, &pwd, true);
    }
    CREDUI_STATE.lock().unwrap().sso.insert(
        key,
        SsoEntry {
            username: user,
            password: pwd,
        },
    );
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CredUIStoreSSOCredA(
    psz_realm: LPCSTR,
    psz_username: LPCSTR,
    psz_password: LPCSTR,
    b_persist: BOOL,
) -> u32 {
    let w_realm = crate::strings::from_ansi_opt(psz_realm).map(|s| crate::strings::to_wide_z(&s));
    let w_user = crate::strings::from_ansi_opt(psz_username).map(|s| crate::strings::to_wide_z(&s));
    let w_pwd = crate::strings::from_ansi_opt(psz_password).map(|s| crate::strings::to_wide_z(&s));
    CredUIStoreSSOCredW(
        w_realm.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        w_user.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        w_pwd.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        b_persist,
    )
}

pub unsafe extern "win64" fn CredUIReadSSOCredW(
    psz_realm: LPCWSTR,
    ppsz_username: *mut LPWSTR,
) -> u32 {
    if ppsz_username.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ppsz_username, std::ptr::null_mut());
    let realm = crate::strings::from_wide_opt(psz_realm).unwrap_or_default();
    let key = realm.to_ascii_lowercase();
    let user = {
        let st = CREDUI_STATE.lock().unwrap();
        st.sso.get(&key).map(|e| e.username.clone())
    };
    let Some(user) = user else {
        return err::ERROR_NOT_FOUND;
    };
    let w = crate::strings::to_wide_z(&user);
    let buf = crate::heap::alloc(w.len() * 2, false) as *mut u16;
    if buf.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    for (i, &u) in w.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), u);
    }
    std::ptr::write_unaligned(ppsz_username, buf);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CredUIReadSSOCredA(
    psz_realm: LPCSTR,
    ppsz_username: *mut LPSTR,
) -> u32 {
    if ppsz_username.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ppsz_username, std::ptr::null_mut());
    let realm = crate::strings::from_ansi_opt(psz_realm).unwrap_or_default();
    let key = realm.to_ascii_lowercase();
    let user = {
        let st = CREDUI_STATE.lock().unwrap();
        st.sso.get(&key).map(|e| e.username.clone())
    };
    let Some(user) = user else {
        return err::ERROR_NOT_FOUND;
    };
    let bytes: Vec<u8> = user.bytes().chain(std::iter::once(0)).collect();
    let buf = crate::heap::alloc(bytes.len(), false) as *mut u8;
    if buf.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    std::ptr::write_unaligned(ppsz_username, buf);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CredUIPromptForCredentialsW(
    _p_ui_info: *const c_void,
    psz_target_name: LPCWSTR,
    _reserved: *mut c_void,
    _dw_auth_error: u32,
    psz_user_name: LPWSTR,
    ul_user_name_max_chars: u32,
    psz_password: LPWSTR,
    ul_password_max_chars: u32,
    pf_save: *mut BOOL,
    dw_flags: u32,
) -> u32 {
    if (dw_flags & (CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_GENERIC_CREDENTIALS))
        == CREDUI_FLAGS_ALWAYS_SHOW_UI
    {
        return err::ERROR_INVALID_FLAGS;
    }
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if (dw_flags & CREDUI_FLAGS_SHOW_SAVE_CHECK_BOX) != 0 && pf_save.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }

    if (dw_flags & (CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_INCORRECT_PASSWORD)) == 0
        && !psz_user_name.is_null()
        && !psz_password.is_null()
        && ul_user_name_max_chars > 0
        && ul_password_max_chars > 0
    {
        let target = crate::strings::from_wide(psz_target_name);
        let cur_user = crate::strings::from_wide(psz_user_name);
        let generic = (dw_flags & CREDUI_FLAGS_GENERIC_CREDENTIALS) != 0;
        if let Some((user, pwd)) = try_read_existing_cred(&target, generic, &cur_user) {
            let uw = crate::strings::to_wide_z(&user);
            let pw = crate::strings::to_wide_z(&pwd);
            if uw.len() <= ul_user_name_max_chars as usize
                && pw.len() <= ul_password_max_chars as usize
            {
                for (i, &u) in uw.iter().enumerate() {
                    std::ptr::write_unaligned(psz_user_name.add(i), u);
                }
                for (i, &u) in pw.iter().enumerate() {
                    std::ptr::write_unaligned(psz_password.add(i), u);
                }
                return err::ERROR_SUCCESS;
            }
        }
    }

    ERROR_CANCELLED
}

pub unsafe extern "win64" fn CredUIPromptForCredentialsA(
    _p_ui_info: *const c_void,
    psz_target_name: LPCSTR,
    _reserved: *mut c_void,
    _dw_auth_error: u32,
    psz_user_name: LPSTR,
    ul_user_name_max_chars: u32,
    psz_password: LPSTR,
    ul_password_max_chars: u32,
    pf_save: *mut BOOL,
    dw_flags: u32,
) -> u32 {
    if (dw_flags & (CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_GENERIC_CREDENTIALS))
        == CREDUI_FLAGS_ALWAYS_SHOW_UI
    {
        return err::ERROR_INVALID_FLAGS;
    }
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if (dw_flags & CREDUI_FLAGS_SHOW_SAVE_CHECK_BOX) != 0 && pf_save.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }

    if (dw_flags & (CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_INCORRECT_PASSWORD)) == 0
        && !psz_user_name.is_null()
        && !psz_password.is_null()
        && ul_user_name_max_chars > 0
        && ul_password_max_chars > 0
    {
        let target = crate::strings::from_ansi(psz_target_name);
        let cur_user = crate::strings::from_ansi(psz_user_name);
        let generic = (dw_flags & CREDUI_FLAGS_GENERIC_CREDENTIALS) != 0;
        if let Some((user, pwd)) = try_read_existing_cred(&target, generic, &cur_user) {
            if user.len() + 1 <= ul_user_name_max_chars as usize
                && pwd.len() + 1 <= ul_password_max_chars as usize
            {
                std::ptr::copy_nonoverlapping(user.as_ptr(), psz_user_name, user.len());
                std::ptr::write_unaligned(psz_user_name.add(user.len()), 0);
                std::ptr::copy_nonoverlapping(pwd.as_ptr(), psz_password, pwd.len());
                std::ptr::write_unaligned(psz_password.add(pwd.len()), 0);
                return err::ERROR_SUCCESS;
            }
        }
    }

    ERROR_CANCELLED
}

pub unsafe extern "win64" fn CredUIPromptForWindowsCredentialsW(
    _p_ui_info: *const c_void,
    _dw_auth_error: u32,
    _pul_auth_package: *mut u32,
    _pv_in_auth_buffer: *const c_void,
    _ul_in_auth_buffer_size: u32,
    ppv_out_auth_buffer: *mut *mut c_void,
    pul_out_auth_buffer_size: *mut u32,
    _pf_save: *mut BOOL,
    _dw_flags: u32,
) -> u32 {
    if !ppv_out_auth_buffer.is_null() {
        std::ptr::write_unaligned(ppv_out_auth_buffer, std::ptr::null_mut());
    }
    if !pul_out_auth_buffer_size.is_null() {
        std::ptr::write_unaligned(pul_out_auth_buffer_size, 0);
    }
    if ppv_out_auth_buffer.is_null() || pul_out_auth_buffer_size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    ERROR_CANCELLED
}

pub unsafe extern "win64" fn CredUIPromptForWindowsCredentialsA(
    p_ui_info: *const c_void,
    dw_auth_error: u32,
    pul_auth_package: *mut u32,
    pv_in_auth_buffer: *const c_void,
    ul_in_auth_buffer_size: u32,
    ppv_out_auth_buffer: *mut *mut c_void,
    pul_out_auth_buffer_size: *mut u32,
    pf_save: *mut BOOL,
    dw_flags: u32,
) -> u32 {
    CredUIPromptForWindowsCredentialsW(
        p_ui_info,
        dw_auth_error,
        pul_auth_package,
        pv_in_auth_buffer,
        ul_in_auth_buffer_size,
        ppv_out_auth_buffer,
        pul_out_auth_buffer_size,
        pf_save,
        dw_flags,
    )
}

pub unsafe extern "win64" fn CredUICmdLinePromptForCredentialsW(
    psz_target_name: LPCWSTR,
    _reserved: *mut c_void,
    _dw_auth_error: u32,
    _psz_user_name: LPWSTR,
    _ul_user_name_max_chars: u32,
    _psz_password: LPWSTR,
    _ul_password_max_chars: u32,
    _pf_save: *mut BOOL,
    _dw_flags: u32,
) -> u32 {
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    ERROR_CANCELLED
}

pub unsafe extern "win64" fn CredUICmdLinePromptForCredentialsA(
    psz_target_name: LPCSTR,
    _reserved: *mut c_void,
    _dw_auth_error: u32,
    _psz_user_name: LPSTR,
    _ul_user_name_max_chars: u32,
    _psz_password: LPSTR,
    _ul_password_max_chars: u32,
    _pf_save: *mut BOOL,
    _dw_flags: u32,
) -> u32 {
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    ERROR_CANCELLED
}

pub unsafe extern "win64" fn SspiPromptForCredentialsW(
    psz_target_name: LPCWSTR,
    _p_ui_info: *const c_void,
    _dw_auth_error: u32,
    psz_package: LPCWSTR,
    _p_input_auth_identity: *const c_void,
    pp_auth_identity: *mut *mut c_void,
    _pf_save: *mut BOOL,
    _dw_flags: u32,
) -> u32 {
    if !pp_auth_identity.is_null() {
        std::ptr::write_unaligned(pp_auth_identity, std::ptr::null_mut());
    }
    if psz_target_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let Some(pkg) = crate::strings::from_wide_opt(psz_package) else {
        return ERROR_NO_SUCH_PACKAGE;
    };
    if !matches!(
        pkg.to_ascii_lowercase().as_str(),
        "basic" | "ntlm" | "negotiate" | "kerberos"
    ) {
        return ERROR_NO_SUCH_PACKAGE;
    }
    ERROR_CANCELLED
}

pub unsafe extern "win64" fn CredUIInitControls() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    factory485::can_unload()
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

    #[test]
    fn parse_username_w_and_a_formats() {
        unsafe {
            let mut user_w = [0u16; 64];
            let mut dom_w = [0u16; 64];

            // DOMAIN\user
            let s1 = crate::strings::to_wide_z("CORP\\alice");
            assert_eq!(
                CredUIParseUserNameW(s1.as_ptr(), user_w.as_mut_ptr(), 64, dom_w.as_mut_ptr(), 64),
                err::ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(user_w.as_ptr()), "alice");
            assert_eq!(crate::strings::from_wide(dom_w.as_ptr()), "CORP");

            // UPN user@domain.example
            let s2 = crate::strings::to_wide_z("bob@example.com");
            assert_eq!(
                CredUIParseUserNameW(s2.as_ptr(), user_w.as_mut_ptr(), 64, dom_w.as_mut_ptr(), 64),
                err::ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(user_w.as_ptr()), "bob");
            assert_eq!(crate::strings::from_wide(dom_w.as_ptr()), "example.com");

            // Plain username
            let s3 = crate::strings::to_wide_z("charlie");
            assert_eq!(
                CredUIParseUserNameW(s3.as_ptr(), user_w.as_mut_ptr(), 64, dom_w.as_mut_ptr(), 64),
                err::ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(user_w.as_ptr()), "charlie");
            assert_eq!(crate::strings::from_wide(dom_w.as_ptr()), "");

            // Insufficient buffer & invalid parameter
            assert_eq!(
                CredUIParseUserNameW(s1.as_ptr(), user_w.as_mut_ptr(), 3, dom_w.as_mut_ptr(), 64),
                err::ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(
                CredUIParseUserNameW(std::ptr::null(), user_w.as_mut_ptr(), 64, dom_w.as_mut_ptr(), 64),
                err::ERROR_INVALID_PARAMETER
            );

            // ANSI variant
            let mut user_a = [0u8; 64];
            let mut dom_a = [0u8; 64];
            assert_eq!(
                CredUIParseUserNameA(
                    b"CONTOSO\\dana\0".as_ptr(),
                    user_a.as_mut_ptr(),
                    64,
                    dom_a.as_mut_ptr(),
                    64,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_ansi(user_a.as_ptr()), "dana");
            assert_eq!(crate::strings::from_ansi(dom_a.as_ptr()), "CONTOSO");
        }
    }

    #[test]
    fn pack_and_unpack_auth_buffer_plain_and_protected() {
        unsafe {
            let mut w_user = crate::strings::to_wide_z("MYDOM\\jdoe");
            let mut w_pwd = crate::strings::to_wide_z("S3cr3t!Pass");

            // 1. Plain KERB_INTERACTIVE_LOGON pack & unpack (W)
            let mut cb = 0u32;
            assert_eq!(
                CredPackAuthenticationBufferW(
                    0,
                    w_user.as_mut_ptr(),
                    w_pwd.as_mut_ptr(),
                    std::ptr::null_mut(),
                    &mut cb,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(cb >= std::mem::size_of::<KerbInteractiveLogon64>() as u32);

            let mut packed = vec![0u8; cb as usize];
            assert_eq!(
                CredPackAuthenticationBufferW(
                    0,
                    w_user.as_mut_ptr(),
                    w_pwd.as_mut_ptr(),
                    packed.as_mut_ptr(),
                    &mut cb,
                ),
                TRUE
            );

            // Unpack with separate domain buffer
            let mut out_u = [0u16; 64];
            let mut out_d = [0u16; 64];
            let mut out_p = [0u16; 64];
            let mut cch_u = 64u32;
            let mut cch_d = 64u32;
            let mut cch_p = 64u32;
            assert_eq!(
                CredUnPackAuthenticationBufferW(
                    0,
                    packed.as_ptr() as *const c_void,
                    cb,
                    out_u.as_mut_ptr(),
                    &mut cch_u,
                    out_d.as_mut_ptr(),
                    &mut cch_d,
                    out_p.as_mut_ptr(),
                    &mut cch_p,
                ),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out_u.as_ptr()), "jdoe");
            assert_eq!(crate::strings::from_wide(out_d.as_ptr()), "MYDOM");
            assert_eq!(crate::strings::from_wide(out_p.as_ptr()), "S3cr3t!Pass");

            // Unpack without domain buffer merges DOMAIN\User into pszUserName
            let mut combined_u = [0u16; 64];
            let mut cch_comb = 64u32;
            assert_eq!(
                CredUnPackAuthenticationBufferW(
                    0,
                    packed.as_ptr() as *const c_void,
                    cb,
                    combined_u.as_mut_ptr(),
                    &mut cch_comb,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(combined_u.as_ptr()), "MYDOM\\jdoe");

            // 2. Protected credentials (CRED_PACK_PROTECTED_CREDENTIALS)
            let mut cb_prot = 0u32;
            assert_eq!(
                CredPackAuthenticationBufferW(
                    CRED_PACK_PROTECTED_CREDENTIALS,
                    w_user.as_mut_ptr(),
                    w_pwd.as_mut_ptr(),
                    std::ptr::null_mut(),
                    &mut cb_prot,
                ),
                FALSE
            );
            let mut prot_buf = vec![0u8; cb_prot as usize];
            assert_eq!(
                CredPackAuthenticationBufferW(
                    CRED_PACK_PROTECTED_CREDENTIALS,
                    w_user.as_mut_ptr(),
                    w_pwd.as_mut_ptr(),
                    prot_buf.as_mut_ptr(),
                    &mut cb_prot,
                ),
                TRUE
            );
            // Password must NOT appear in plaintext inside protected buffer
            let pwd_le: Vec<u8> = "S3cr3t!Pass".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(!prot_buf.windows(pwd_le.len()).any(|w| w == pwd_le.as_slice()));

            // Unpacking without CRED_PACK_PROTECTED_CREDENTIALS fails with ERROR_NOT_CAPABLE
            cch_u = 64;
            cch_d = 64;
            cch_p = 64;
            assert_eq!(
                CredUnPackAuthenticationBufferW(
                    0,
                    prot_buf.as_ptr() as *const c_void,
                    cb_prot,
                    out_u.as_mut_ptr(),
                    &mut cch_u,
                    out_d.as_mut_ptr(),
                    &mut cch_d,
                    out_p.as_mut_ptr(),
                    &mut cch_p,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_CAPABLE);

            // Unpacking with CRED_PACK_PROTECTED_CREDENTIALS succeeds (ANSI test too!)
            let mut au = [0u8; 64];
            let mut ad = [0u8; 64];
            let mut ap = [0u8; 64];
            let mut cau = 64u32;
            let mut cad = 64u32;
            let mut cap = 64u32;
            assert_eq!(
                CredUnPackAuthenticationBufferA(
                    CRED_PACK_PROTECTED_CREDENTIALS,
                    prot_buf.as_ptr() as *const c_void,
                    cb_prot,
                    au.as_mut_ptr(),
                    &mut cau,
                    ad.as_mut_ptr(),
                    &mut cad,
                    ap.as_mut_ptr(),
                    &mut cap,
                ),
                TRUE
            );
            assert_eq!(crate::strings::from_ansi(au.as_ptr()), "jdoe");
            assert_eq!(crate::strings::from_ansi(ad.as_ptr()), "MYDOM");
            assert_eq!(crate::strings::from_ansi(ap.as_ptr()), "S3cr3t!Pass");
        }
    }

    #[test]
    fn sso_store_read_confirm_and_headless_prompts() {
        unsafe {
            // SSO Store & Read roundtrip (W and A)
            let realm = crate::strings::to_wide_z("TestRealm");
            let user = crate::strings::to_wide_z("sso_user");
            let pwd = crate::strings::to_wide_z("sso_pass");
            let mut out_user: LPWSTR = std::ptr::null_mut();

            assert_eq!(CredUIReadSSOCredW(realm.as_ptr(), &mut out_user), err::ERROR_NOT_FOUND);
            assert_eq!(CredUIStoreSSOCredW(realm.as_ptr(), user.as_ptr(), pwd.as_ptr(), FALSE), err::ERROR_SUCCESS);
            assert_eq!(CredUIReadSSOCredW(realm.as_ptr(), &mut out_user), err::ERROR_SUCCESS);
            assert_eq!(crate::strings::from_wide(out_user), "sso_user");
            crate::kernel32::memory::LocalFree(out_user as *mut c_void);

            // Clear SSO cred with NULL username
            assert_eq!(CredUIStoreSSOCredW(realm.as_ptr(), std::ptr::null(), std::ptr::null(), FALSE), err::ERROR_SUCCESS);
            assert_eq!(CredUIReadSSOCredW(realm.as_ptr(), &mut out_user), err::ERROR_NOT_FOUND);

            // Confirm credentials validation
            assert_eq!(CredUIConfirmCredentialsW(std::ptr::null(), TRUE), err::ERROR_INVALID_PARAMETER);
            let target = crate::strings::to_wide_z("NonexistentTarget");
            assert_eq!(CredUIConfirmCredentialsW(target.as_ptr(), TRUE), err::ERROR_NOT_FOUND);

            // Prompt validation matching Wine tests + headless ERROR_CANCELLED
            let mut ubuf = [0u16; 64];
            let mut pbuf = [0u16; 64];
            assert_eq!(
                CredUIPromptForCredentialsW(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    ubuf.as_mut_ptr(),
                    64,
                    pbuf.as_mut_ptr(),
                    64,
                    std::ptr::null_mut(),
                    CREDUI_FLAGS_ALWAYS_SHOW_UI,
                ),
                err::ERROR_INVALID_FLAGS
            );
            assert_eq!(
                CredUIPromptForCredentialsW(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    ubuf.as_mut_ptr(),
                    64,
                    pbuf.as_mut_ptr(),
                    64,
                    std::ptr::null_mut(),
                    CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_GENERIC_CREDENTIALS,
                ),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                CredUIPromptForCredentialsW(
                    std::ptr::null(),
                    target.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    ubuf.as_mut_ptr(),
                    64,
                    pbuf.as_mut_ptr(),
                    64,
                    std::ptr::null_mut(),
                    CREDUI_FLAGS_SHOW_SAVE_CHECK_BOX,
                ),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                CredUIPromptForCredentialsW(
                    std::ptr::null(),
                    target.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    ubuf.as_mut_ptr(),
                    64,
                    pbuf.as_mut_ptr(),
                    64,
                    std::ptr::null_mut(),
                    CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_GENERIC_CREDENTIALS,
                ),
                ERROR_CANCELLED
            );

            let mut out_auth: *mut c_void = std::ptr::null_mut();
            let mut out_auth_sz = 0u32;
            assert_eq!(
                CredUIPromptForWindowsCredentialsW(
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    &mut out_auth,
                    &mut out_auth_sz,
                    std::ptr::null_mut(),
                    0,
                ),
                ERROR_CANCELLED
            );

            // SspiPromptForCredentialsW validation
            let mut sspi_id: *mut c_void = std::ptr::null_mut();
            let pkg_basic = crate::strings::to_wide_z("Basic");
            assert_eq!(
                SspiPromptForCredentialsW(
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    pkg_basic.as_ptr(),
                    std::ptr::null(),
                    &mut sspi_id,
                    std::ptr::null_mut(),
                    0,
                ),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SspiPromptForCredentialsW(
                    target.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut sspi_id,
                    std::ptr::null_mut(),
                    0,
                ),
                ERROR_NO_SUCH_PACKAGE
            );
            assert_eq!(
                SspiPromptForCredentialsW(
                    target.as_ptr(),
                    std::ptr::null(),
                    0,
                    pkg_basic.as_ptr(),
                    std::ptr::null(),
                    &mut sspi_id,
                    std::ptr::null_mut(),
                    0,
                ),
                ERROR_CANCELLED
            );
        }
    }
}
