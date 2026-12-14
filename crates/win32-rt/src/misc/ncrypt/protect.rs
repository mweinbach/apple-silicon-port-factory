//! Guest-local CNG DPAPI protection descriptor and streaming APIs (`ncryptprotect.h`).
//!
//! Implements the 12 documented `ncrypt.dll` protection descriptor and streaming exports
//! (`NCryptCreateProtectionDescriptor`, `NCryptCloseProtectionDescriptor`,
//! `NCryptGetProtectionDescriptorInfo`, `NCryptRegisterProtectionDescriptorName`,
//! `NCryptQueryProtectionDescriptorName`, `NCryptProtectSecret`, `NCryptUnprotectSecret`,
//! `NCryptStreamOpenToProtect`, `NCryptStreamOpenToUnprotect`,
//! `NCryptStreamOpenToUnprotectEx`, `NCryptStreamUpdate`, `NCryptStreamClose`) backed by
//! process-local authenticated AES-256-GCM encryption (`crate::misc::bcrypt::aes_gcm_crypt`).
//!
//! Security & scope boundaries:
//! - Uses a process-local ephemeral CSPRNG master key (`arc4random_buf`); never reads
//!   host identities, host credentials, host keychains, or host registry/files.
//! - Uses a self-contained authenticated local envelope (`PFNP` v1) and makes no claim of
//!   wire compatibility with Windows DPAPI-NG CMS/ASN.1 blobs.
//! - Supports `LOCAL=user`, `LOCAL=machine`, `LOCAL=logon`, and compound `AND`/`OR` rules
//!   over those local protectors; non-local domain/credential providers (`SID`, `SDDL`,
//!   `WEBCREDENTIALS`, `CERTIFICATE`, `KEYFILE`, `AD`) are honestly rejected with
//!   `NTE_NOT_SUPPORTED`.

use super::{
    ERROR_SUCCESS, NCRYPT_MACHINE_KEY_FLAG, NCRYPT_SILENT_FLAG, NTE_BAD_DATA, NTE_BAD_FLAGS,
    NTE_BAD_KEY_STATE, NTE_BUFFER_TOO_SMALL, NTE_INTERNAL_ERROR, NTE_INVALID_HANDLE,
    NTE_INVALID_PARAMETER, NTE_NOT_FOUND, NTE_NOT_SUPPORTED, NTE_NO_MEMORY, SECURITY_STATUS, STATE,
};
use crate::kernel32::memory::{inaccessible, LocalAlloc, LocalFree};
use crate::misc::bcrypt::{aes_gcm_crypt, Digest};
use crate::thread::defer_lock;
use crate::types::{BOOL, FALSE, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::LazyLock;

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structs (Windows SDK ncryptprotect.h / ncrypt.h)
// ---------------------------------------------------------------------------

const NCRYPT_NAMED_DESCRIPTOR_FLAG: u32 = 0x0000_0001;
const NCRYPT_UNPROTECT_NO_DECRYPT: u32 = 0x0000_0001;
const NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STRING: u32 = 0x0000_0001;

const LPTR: u32 = 0x0040;

const BLOB_MAGIC: &[u8; 4] = b"PFNP";
const BLOB_VERSION: u8 = 1;
const FIXED_HEADER_LEN: usize = 24; // 4 magic + 1 ver + 1 reserved + 2 desc_len + 16 salt
const CHUNK_HEADER_LEN: usize = 5; // 1 flags + 4 plain_len
const GCM_TAG_LEN: usize = 16;
const CHUNK_INTERMEDIATE: u8 = 0;
const CHUNK_FINAL: u8 = 1;
const CHUNK_PLAIN_SIZE: usize = 64 * 1024;

const MAX_DESCRIPTOR_CHARS: usize = 4096;
const MAX_DESC_UTF8_LEN: usize = 8192;
const MAX_REGISTERED_NAMES: usize = 4096;
const MAX_SECRET_SIZE: usize = 64 * 1024 * 1024;
const MAX_PROTECTED_BLOB_SIZE: usize = MAX_SECRET_SIZE + 4 * 1024 * 1024;
const MAX_STREAM_PENDING: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NCryptAllocPara {
    pub cb_size: u32,
    pub pfn_alloc: usize,
    pub pfn_free: usize,
}

const _: () = {
    assert!(std::mem::size_of::<NCryptAllocPara>() == 24);
    assert!(std::mem::offset_of!(NCryptAllocPara, cb_size) == 0);
    assert!(std::mem::offset_of!(NCryptAllocPara, pfn_alloc) == 8);
    assert!(std::mem::offset_of!(NCryptAllocPara, pfn_free) == 16);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NCryptProtectStreamInfo {
    pub pfn_stream_output: usize,
    pub pv_callback_ctxt: *mut c_void,
}

const _: () = {
    assert!(std::mem::size_of::<NCryptProtectStreamInfo>() == 16);
    assert!(std::mem::offset_of!(NCryptProtectStreamInfo, pfn_stream_output) == 0);
    assert!(std::mem::offset_of!(NCryptProtectStreamInfo, pv_callback_ctxt) == 8);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NCryptProtectStreamInfoEx {
    pub pfn_stream_output: usize,
    pub pv_callback_ctxt: *mut c_void,
}

const _: () = {
    assert!(std::mem::size_of::<NCryptProtectStreamInfoEx>() == 16);
    assert!(std::mem::offset_of!(NCryptProtectStreamInfoEx, pfn_stream_output) == 0);
    assert!(std::mem::offset_of!(NCryptProtectStreamInfoEx, pv_callback_ctxt) == 8);
};

// ---------------------------------------------------------------------------
// Process-local ephemeral CSPRNG master key (zero host identity / credentials)
// ---------------------------------------------------------------------------

static LOCAL_MASTER_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut key = [0u8; 32];
    unsafe {
        libc::arc4random_buf(key.as_mut_ptr().cast::<c_void>(), key.len());
    }
    key
});

fn random_salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    unsafe {
        libc::arc4random_buf(salt.as_mut_ptr().cast::<c_void>(), salt.len());
    }
    salt
}

fn derive_session_key(canonical_rule: &str, salt: &[u8; 16]) -> [u8; 32] {
    let mut desc_input = Vec::with_capacity(24 + canonical_rule.len());
    desc_input.extend_from_slice(b"pf-ncrypt-protect-v1\0");
    desc_input.extend_from_slice(canonical_rule.as_bytes());
    let desc_key = Digest::Sha256.hmac(&*LOCAL_MASTER_KEY, &desc_input);

    let mut sess_input = Vec::with_capacity(10 + salt.len());
    sess_input.extend_from_slice(b"chunk-key\0");
    sess_input.extend_from_slice(salt);
    let sess_key = Digest::Sha256.hmac(&desc_key, &sess_input);

    let mut out = [0u8; 32];
    out.copy_from_slice(&sess_key[..32]);
    out
}

fn chunk_nonce(chunk_index: u64, chunk_flags: u8) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..8].copy_from_slice(&chunk_index.to_le_bytes());
    nonce[8] = chunk_flags;
    nonce
}

fn chunk_aad(header: &[u8], chunk_index: u64, chunk_flags: u8, plain_len: u32) -> Vec<u8> {
    let mut aad = Vec::with_capacity(header.len() + 13);
    aad.extend_from_slice(header);
    aad.extend_from_slice(&chunk_index.to_le_bytes());
    aad.push(chunk_flags);
    aad.extend_from_slice(&plain_len.to_le_bytes());
    aad
}

fn encode_header(rule_string: &str, salt: &[u8; 16]) -> Result<Vec<u8>, SECURITY_STATUS> {
    let desc_bytes = rule_string.as_bytes();
    if desc_bytes.is_empty() || desc_bytes.len() > MAX_DESC_UTF8_LEN {
        return Err(NTE_INVALID_PARAMETER);
    }
    let mut hdr = Vec::with_capacity(FIXED_HEADER_LEN + desc_bytes.len());
    hdr.extend_from_slice(BLOB_MAGIC);
    hdr.push(BLOB_VERSION);
    hdr.push(0);
    hdr.extend_from_slice(&(desc_bytes.len() as u16).to_le_bytes());
    hdr.extend_from_slice(salt);
    hdr.extend_from_slice(desc_bytes);
    Ok(hdr)
}

struct ParsedHeader {
    rule_string: String,
    canonical_rule: String,
    salt: [u8; 16],
    header_bytes: Vec<u8>,
}

fn parse_header_prefix(buf: &[u8]) -> Result<Option<ParsedHeader>, SECURITY_STATUS> {
    if buf.len() < FIXED_HEADER_LEN {
        return Ok(None);
    }
    if &buf[0..4] != BLOB_MAGIC || buf[4] != BLOB_VERSION || buf[5] != 0 {
        return Err(NTE_BAD_DATA);
    }
    let desc_len = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if desc_len == 0 || desc_len > MAX_DESC_UTF8_LEN {
        return Err(NTE_BAD_DATA);
    }
    let total_len = FIXED_HEADER_LEN + desc_len;
    if buf.len() < total_len {
        return Ok(None);
    }
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&buf[8..24]);
    let rule_string = std::str::from_utf8(&buf[24..total_len])
        .map_err(|_| NTE_BAD_DATA)?
        .to_owned();
    let canonical_rule = parse_descriptor_rule(&rule_string).map_err(|_| NTE_BAD_DATA)?;
    Ok(Some(ParsedHeader {
        rule_string,
        canonical_rule,
        salt,
        header_bytes: buf[..total_len].to_vec(),
    }))
}

fn encrypt_chunk_frame(
    session_key: &[u8; 32],
    header: &[u8],
    chunk_index: u64,
    chunk_flags: u8,
    plain: &[u8],
) -> Result<Vec<u8>, SECURITY_STATUS> {
    if plain.len() > CHUNK_PLAIN_SIZE {
        return Err(NTE_INTERNAL_ERROR);
    }
    let plain_len = plain.len() as u32;
    let nonce = chunk_nonce(chunk_index, chunk_flags);
    let aad = chunk_aad(header, chunk_index, chunk_flags, plain_len);
    let (cipher, tag) = aes_gcm_crypt(true, session_key, &nonce, &aad, plain, GCM_TAG_LEN, None)
        .map_err(|_| NTE_INTERNAL_ERROR)?;
    if cipher.len() != plain.len() || tag.len() != GCM_TAG_LEN {
        return Err(NTE_INTERNAL_ERROR);
    }
    let mut frame = Vec::with_capacity(CHUNK_HEADER_LEN + cipher.len() + GCM_TAG_LEN);
    frame.push(chunk_flags);
    frame.extend_from_slice(&plain_len.to_le_bytes());
    frame.extend_from_slice(&cipher);
    frame.extend_from_slice(&tag);
    Ok(frame)
}

fn decrypt_chunk_frame(
    session_key: &[u8; 32],
    header: &[u8],
    chunk_index: u64,
    buf: &[u8],
) -> Result<Option<(usize, u8, Vec<u8>)>, SECURITY_STATUS> {
    if buf.len() < CHUNK_HEADER_LEN {
        return Ok(None);
    }
    let chunk_flags = buf[0];
    if chunk_flags != CHUNK_INTERMEDIATE && chunk_flags != CHUNK_FINAL {
        return Err(NTE_BAD_DATA);
    }
    let plain_len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if plain_len > CHUNK_PLAIN_SIZE {
        return Err(NTE_BAD_DATA);
    }
    let total_len = CHUNK_HEADER_LEN + plain_len + GCM_TAG_LEN;
    if buf.len() < total_len {
        return Ok(None);
    }
    let cipher = &buf[CHUNK_HEADER_LEN..CHUNK_HEADER_LEN + plain_len];
    let tag = &buf[CHUNK_HEADER_LEN + plain_len..total_len];
    let nonce = chunk_nonce(chunk_index, chunk_flags);
    let aad = chunk_aad(header, chunk_index, chunk_flags, plain_len as u32);
    let (plain, _) =
        aes_gcm_crypt(false, session_key, &nonce, &aad, cipher, GCM_TAG_LEN, Some(tag))
            .map_err(|_| NTE_BAD_DATA)?;
    Ok(Some((total_len, chunk_flags, plain)))
}

// ---------------------------------------------------------------------------
// Descriptor grammar parser (Windows CNG DPAPI rule syntax)
// ---------------------------------------------------------------------------

/// Parse and validate a protection descriptor rule string:
/// `Term *( ("AND" | "OR") Term )` where `Term = Provider "=" Value`.
/// Returns the normalized canonical rule string for key derivation.
fn parse_descriptor_rule(rule: &str) -> Result<String, SECURITY_STATUS> {
    let trimmed = rule.trim();
    if trimmed.is_empty()
        || rule.len() > MAX_DESC_UTF8_LEN
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(NTE_INVALID_PARAMETER);
    }
    let tokens: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    if tokens.is_empty() || tokens.len() % 2 == 0 {
        return Err(NTE_INVALID_PARAMETER);
    }
    let mut canonical = Vec::with_capacity(tokens.len());
    let mut saw_unsupported_provider = false;
    for (idx, tok) in tokens.iter().enumerate() {
        if idx % 2 == 1 {
            match *tok {
                "AND" | "OR" => canonical.push((*tok).to_owned()),
                _ => return Err(NTE_INVALID_PARAMETER),
            }
        } else {
            let Some((prov, val)) = tok.split_once('=') else {
                return Err(NTE_INVALID_PARAMETER);
            };
            if prov.is_empty() || val.is_empty() {
                return Err(NTE_INVALID_PARAMETER);
            }
            let prov_upper = prov.to_ascii_uppercase();
            match prov_upper.as_str() {
                "LOCAL" => {
                    let val_lower = val.to_ascii_lowercase();
                    match val_lower.as_str() {
                        "user" | "machine" | "logon" => {
                            canonical.push(format!("LOCAL={val_lower}"));
                        }
                        _ => return Err(NTE_INVALID_PARAMETER),
                    }
                }
                "SID" | "SDDL" | "WEBCREDENTIALS" | "CERTIFICATE" | "KEYFILE" | "AD" => {
                    saw_unsupported_provider = true;
                }
                _ => return Err(NTE_INVALID_PARAMETER),
            }
        }
    }
    if saw_unsupported_provider {
        return Err(NTE_NOT_SUPPORTED);
    }
    Ok(canonical.join(" "))
}

// ---------------------------------------------------------------------------
// Internal state (stored inside NcryptState, distinct handle ownership)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ProtectionDescriptor {
    rule_string: String,
    canonical_rule: String,
}

struct ProtectStreamState {
    callback: usize,
    ctx: usize,
    header_bytes: Vec<u8>,
    session_key: [u8; 32],
    header_emitted: bool,
    chunk_index: u64,
    pending_plain: Vec<u8>,
    finished: bool,
    failed: bool,
}

struct UnprotectStreamState {
    ex: bool,
    callback: usize,
    ctx: usize,
    pending_cipher: Vec<u8>,
    header_bytes: Option<Vec<u8>>,
    session_key: Option<[u8; 32]>,
    unprotect_descriptor: Option<usize>,
    chunk_index: u64,
    saw_final_chunk: bool,
    held_final_plain: Option<Vec<u8>>,
    finished: bool,
    failed: bool,
}

enum ProtectionStream {
    Protect(ProtectStreamState),
    Unprotect(UnprotectStreamState),
}

enum StreamSlot {
    Active(ProtectionStream),
    InUse,
}

#[derive(Default)]
pub(super) struct ProtectState {
    descriptors: HashMap<usize, ProtectionDescriptor>,
    streams: HashMap<usize, StreamSlot>,
    /// Keyed by `(machine_scope, display_name.to_lowercase())` -> rule string.
    registered_names: HashMap<(bool, String), String>,
}

// ---------------------------------------------------------------------------
// Guest pointer, access-check, unaligned read/write, and allocator helpers
// ---------------------------------------------------------------------------

fn overlapping_span(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn overlapping<T, U>(a: *mut T, b: *mut U) -> bool {
    overlapping_span(
        a as usize,
        std::mem::size_of::<T>(),
        b as usize,
        std::mem::size_of::<U>(),
    )
}

unsafe fn check_write<T>(ptr: *mut T) -> Result<(), SECURITY_STATUS> {
    if ptr.is_null() || inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_some() {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn read_checked<T: Copy>(ptr: *const T) -> Result<T, SECURITY_STATUS> {
    if ptr.is_null() || inaccessible(ptr as usize, std::mem::size_of::<T>(), false).is_some() {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn check_read_bytes(ptr: *const u8, len: usize) -> Result<(), SECURITY_STATUS> {
    if len == 0 {
        return Ok(());
    }
    if ptr.is_null() || inaccessible(ptr as usize, len, false).is_some() {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn check_write_bytes(ptr: *mut u8, len: usize) -> Result<(), SECURITY_STATUS> {
    if len == 0 {
        return Ok(());
    }
    if ptr.is_null() || inaccessible(ptr as usize, len, true).is_some() {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn read_wide_guest(ptr: *const u16, max_units: usize) -> Result<String, SECURITY_STATUS> {
    if ptr.is_null() {
        return Err(NTE_INVALID_PARAMETER);
    }
    let mut units = Vec::new();
    let mut addr = ptr as usize;
    let mut verified_end = addr;
    for _ in 0..max_units {
        let Some(next) = addr.checked_add(2) else {
            return Err(NTE_INVALID_PARAMETER);
        };
        if next > verified_end {
            if inaccessible(addr, 2, false).is_some() {
                return Err(NTE_INVALID_PARAMETER);
            }
            let page_end = (addr & !0xFFF).checked_add(0x1000).unwrap_or(usize::MAX);
            verified_end = if page_end > next && inaccessible(addr, page_end - addr, false).is_none()
            {
                page_end
            } else {
                next
            };
        }
        let unit = (addr as *const u16).read_unaligned();
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| NTE_INVALID_PARAMETER);
        }
        units.push(unit);
        addr = next;
    }
    Err(NTE_INVALID_PARAMETER)
}

unsafe fn read_alloc_para(
    p_mem_para: *const NCryptAllocPara,
) -> Result<Option<NCryptAllocPara>, SECURITY_STATUS> {
    if p_mem_para.is_null() {
        return Ok(None);
    }
    let para = read_checked(p_mem_para)?;
    if para.cb_size != std::mem::size_of::<NCryptAllocPara>() as u32
        || para.pfn_alloc == 0
        || para.pfn_free == 0
    {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(Some(para))
}

unsafe fn alloc_output(
    mem_para: Option<NCryptAllocPara>,
    bytes: &[u8],
) -> Result<*mut u8, SECURITY_STATUS> {
    let alloc_len = bytes.len().max(1);
    let out = match mem_para {
        Some(para) => {
            let ptr = crate::call_guest8(para.pfn_alloc, alloc_len as u64, 0, 0, 0, 0, 0, 0, 0)
                as usize as *mut u8;
            if ptr.is_null() {
                return Err(NTE_NO_MEMORY);
            }
            if inaccessible(ptr as usize, alloc_len, true).is_some() {
                return Err(NTE_NO_MEMORY);
            }
            ptr
        }
        None => {
            let ptr = LocalAlloc(LPTR, alloc_len) as *mut u8;
            if ptr.is_null() {
                return Err(NTE_NO_MEMORY);
            }
            ptr
        }
    };
    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    }
    Ok(out)
}

unsafe fn free_output(mem_para: Option<NCryptAllocPara>, ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    match mem_para {
        Some(para) => {
            let _ = crate::call_guest8(para.pfn_free, ptr as usize as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        None => {
            let _ = LocalFree(ptr.cast::<c_void>());
        }
    }
}

unsafe fn invoke_stream_cb(
    callback: usize,
    ctx: usize,
    data: &[u8],
    f_final: bool,
) -> SECURITY_STATUS {
    let data_ptr = if data.is_empty() {
        ptr::null()
    } else {
        data.as_ptr()
    };
    let final_flag: BOOL = if f_final { TRUE } else { FALSE };
    crate::call_guest8(
        callback,
        ctx as u64,
        data_ptr as usize as u64,
        data.len() as u64,
        final_flag as u64,
        0,
        0,
        0,
        0,
    ) as SECURITY_STATUS
}

unsafe fn invoke_stream_cb_ex(
    callback: usize,
    ctx: usize,
    data: &[u8],
    h_descriptor: usize,
    f_final: bool,
) -> SECURITY_STATUS {
    let data_ptr = if data.is_empty() {
        ptr::null()
    } else {
        data.as_ptr()
    };
    let final_flag: BOOL = if f_final { TRUE } else { FALSE };
    crate::call_guest8(
        callback,
        ctx as u64,
        data_ptr as usize as u64,
        data.len() as u64,
        h_descriptor as u64,
        final_flag as u64,
        0,
        0,
        0,
    ) as SECURITY_STATUS
}

// ---------------------------------------------------------------------------
// Exported Win64 CNG DPAPI protection descriptor & streaming functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NCryptCreateProtectionDescriptor(
    pwsz_descriptor_string: *const u16,
    dw_flags: u32,
    ph_descriptor: *mut *mut c_void,
) -> SECURITY_STATUS {
    if check_write(ph_descriptor).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    ph_descriptor.write_unaligned(ptr::null_mut());
    if (dw_flags & !(NCRYPT_NAMED_DESCRIPTOR_FLAG | NCRYPT_MACHINE_KEY_FLAG)) != 0 {
        return NTE_BAD_FLAGS;
    }
    let input = match read_wide_guest(pwsz_descriptor_string, MAX_DESCRIPTOR_CHARS) {
        Ok(s) if !s.is_empty() => s,
        _ => return NTE_INVALID_PARAMETER,
    };

    let rule_string = if (dw_flags & NCRYPT_NAMED_DESCRIPTOR_FLAG) != 0 {
        let machine = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;
        let state = defer_lock(&STATE);
        match state.protect.registered_names.get(&(machine, input.to_lowercase())) {
            Some(found) => found.clone(),
            None => return NTE_NOT_FOUND,
        }
    } else {
        input
    };

    let canonical_rule = match parse_descriptor_rule(&rule_string) {
        Ok(c) => c,
        Err(st) => return st,
    };

    let handle = {
        let mut state = defer_lock(&STATE);
        if state.protect.descriptors.try_reserve(1).is_err() {
            return NTE_NO_MEMORY;
        }
        let handle = state.alloc_handle();
        state.protect.descriptors.insert(
            handle,
            ProtectionDescriptor {
                rule_string,
                canonical_rule,
            },
        );
        handle
    };
    ph_descriptor.write_unaligned(handle as *mut c_void);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptCloseProtectionDescriptor(
    h_descriptor: *mut c_void,
) -> SECURITY_STATUS {
    if h_descriptor.is_null() {
        return NTE_INVALID_HANDLE;
    }
    let mut state = defer_lock(&STATE);
    if state.protect.descriptors.remove(&(h_descriptor as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        NTE_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn NCryptGetProtectionDescriptorInfo(
    h_descriptor: *mut c_void,
    p_mem_para: *const NCryptAllocPara,
    dw_info_type: u32,
    ppv_info: *mut *mut c_void,
) -> SECURITY_STATUS {
    let mem_para = match read_alloc_para(p_mem_para) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if check_write(ppv_info).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    ppv_info.write_unaligned(ptr::null_mut());
    if dw_info_type != NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STRING {
        return NTE_INVALID_PARAMETER;
    }
    if h_descriptor.is_null() {
        return NTE_INVALID_HANDLE;
    }
    let rule_string = {
        let state = defer_lock(&STATE);
        match state.protect.descriptors.get(&(h_descriptor as usize)) {
            Some(desc) => desc.rule_string.clone(),
            None => return NTE_INVALID_HANDLE,
        }
    };
    let wide = super::wide_bytes(&rule_string);
    let out = match alloc_output(mem_para, &wide) {
        Ok(p) => p,
        Err(st) => return st,
    };
    ppv_info.write_unaligned(out.cast::<c_void>());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptRegisterProtectionDescriptorName(
    pwsz_name: *const u16,
    pwsz_descriptor_string: *const u16,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if (dw_flags & !NCRYPT_MACHINE_KEY_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    let name = match read_wide_guest(pwsz_name, MAX_DESCRIPTOR_CHARS) {
        Ok(s) if !s.trim().is_empty() && !s.chars().any(|c| c.is_control()) => s,
        _ => return NTE_INVALID_PARAMETER,
    };
    let machine = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;
    let key = (machine, name.to_lowercase());

    if !pwsz_descriptor_string.is_null() {
        let rule = match read_wide_guest(pwsz_descriptor_string, MAX_DESCRIPTOR_CHARS) {
            Ok(s) => s,
            Err(st) => return st,
        };
        if !rule.is_empty() {
            if let Err(st) = parse_descriptor_rule(&rule) {
                return st;
            }
            let mut state = defer_lock(&STATE);
            if !state.protect.registered_names.contains_key(&key)
                && state.protect.registered_names.len() >= MAX_REGISTERED_NAMES
            {
                return NTE_NO_MEMORY;
            }
            state.protect.registered_names.insert(key, rule);
            return ERROR_SUCCESS;
        }
    }

    let mut state = defer_lock(&STATE);
    if state.protect.registered_names.remove(&key).is_some() {
        ERROR_SUCCESS
    } else {
        NTE_NOT_FOUND
    }
}

pub unsafe extern "win64" fn NCryptQueryProtectionDescriptorName(
    pwsz_name: *const u16,
    pwsz_descriptor_string: *mut u16,
    pc_descriptor_string: *mut usize,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if check_write(pc_descriptor_string).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_MACHINE_KEY_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    let name = match read_wide_guest(pwsz_name, MAX_DESCRIPTOR_CHARS) {
        Ok(s) if !s.trim().is_empty() => s,
        _ => return NTE_INVALID_PARAMETER,
    };
    let cap = pc_descriptor_string.read_unaligned();
    if !pwsz_descriptor_string.is_null() && cap > 0 {
        let Some(byte_cap) = cap.checked_mul(2) else {
            return NTE_INVALID_PARAMETER;
        };
        if overlapping_span(
            pwsz_descriptor_string as usize,
            byte_cap,
            pc_descriptor_string as usize,
            std::mem::size_of::<usize>(),
        ) {
            return NTE_INVALID_PARAMETER;
        }
    }

    let machine = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;
    let rule = {
        let state = defer_lock(&STATE);
        match state.protect.registered_names.get(&(machine, name.to_lowercase())) {
            Some(found) => found.clone(),
            None => return NTE_NOT_FOUND,
        }
    };

    let wide_le = super::wide_bytes(&rule);
    let needed = wide_le.len() / 2;
    if pwsz_descriptor_string.is_null() {
        pc_descriptor_string.write_unaligned(needed);
        return ERROR_SUCCESS;
    }
    if cap < needed {
        pc_descriptor_string.write_unaligned(needed);
        return NTE_BUFFER_TOO_SMALL;
    }
    let needed_bytes = wide_le.len();
    if check_write_bytes(pwsz_descriptor_string.cast::<u8>(), needed_bytes).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    ptr::copy_nonoverlapping(wide_le.as_ptr(), pwsz_descriptor_string.cast::<u8>(), needed_bytes);
    pc_descriptor_string.write_unaligned(needed);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptProtectSecret(
    h_descriptor: *mut c_void,
    dw_flags: u32,
    pb_data: *const u8,
    cb_data: u32,
    p_mem_para: *const NCryptAllocPara,
    _h_wnd: *mut c_void,
    ppb_protected_blob: *mut *mut u8,
    pcb_protected_blob: *mut u32,
) -> SECURITY_STATUS {
    let mem_para = match read_alloc_para(p_mem_para) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if check_write(ppb_protected_blob).is_err()
        || check_write(pcb_protected_blob).is_err()
        || overlapping(ppb_protected_blob, pcb_protected_blob)
    {
        return NTE_INVALID_PARAMETER;
    }
    ppb_protected_blob.write_unaligned(ptr::null_mut());
    pcb_protected_blob.write_unaligned(0);

    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    let data_len = cb_data as usize;
    if data_len == 0 || data_len > MAX_SECRET_SIZE || check_read_bytes(pb_data, data_len).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    if h_descriptor.is_null() {
        return NTE_INVALID_HANDLE;
    }
    let desc = {
        let state = defer_lock(&STATE);
        match state.protect.descriptors.get(&(h_descriptor as usize)) {
            Some(d) => d.clone(),
            None => return NTE_INVALID_HANDLE,
        }
    };

    let mut plain = vec![0u8; data_len];
    ptr::copy_nonoverlapping(pb_data, plain.as_mut_ptr(), data_len);

    let salt = random_salt();
    let header = match encode_header(&desc.rule_string, &salt) {
        Ok(h) => h,
        Err(st) => return st,
    };
    let session_key = derive_session_key(&desc.canonical_rule, &salt);

    let mut blob = header.clone();
    let mut offset = 0usize;
    let mut chunk_index = 0u64;
    while offset < plain.len() {
        let remaining = plain.len() - offset;
        let take = remaining.min(CHUNK_PLAIN_SIZE);
        let is_last = offset + take == plain.len();
        let flags = if is_last { CHUNK_FINAL } else { CHUNK_INTERMEDIATE };
        let frame = match encrypt_chunk_frame(
            &session_key,
            &header,
            chunk_index,
            flags,
            &plain[offset..offset + take],
        ) {
            Ok(f) => f,
            Err(st) => return st,
        };
        blob.extend_from_slice(&frame);
        offset += take;
        chunk_index += 1;
    }

    let Ok(blob_len_u32) = u32::try_from(blob.len()) else {
        return NTE_NO_MEMORY;
    };
    let out = match alloc_output(mem_para, &blob) {
        Ok(p) => p,
        Err(st) => return st,
    };
    ppb_protected_blob.write_unaligned(out);
    pcb_protected_blob.write_unaligned(blob_len_u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptUnprotectSecret(
    ph_descriptor: *mut *mut c_void,
    dw_flags: u32,
    pb_protected_blob: *const u8,
    cb_protected_blob: u32,
    p_mem_para: *const NCryptAllocPara,
    _h_wnd: *mut c_void,
    ppb_data: *mut *mut u8,
    pcb_data: *mut u32,
) -> SECURITY_STATUS {
    let mem_para = match read_alloc_para(p_mem_para) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if (dw_flags & !(NCRYPT_SILENT_FLAG | NCRYPT_UNPROTECT_NO_DECRYPT)) != 0 {
        return NTE_BAD_FLAGS;
    }
    let no_decrypt = (dw_flags & NCRYPT_UNPROTECT_NO_DECRYPT) != 0;

    if !ph_descriptor.is_null() && check_write(ph_descriptor).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    if !no_decrypt {
        if check_write(ppb_data).is_err() || check_write(pcb_data).is_err() {
            return NTE_INVALID_PARAMETER;
        }
    } else {
        if !ppb_data.is_null() && check_write(ppb_data).is_err() {
            return NTE_INVALID_PARAMETER;
        }
        if !pcb_data.is_null() && check_write(pcb_data).is_err() {
            return NTE_INVALID_PARAMETER;
        }
    }

    if !ppb_data.is_null() && !pcb_data.is_null() && overlapping(ppb_data, pcb_data) {
        return NTE_INVALID_PARAMETER;
    }
    if !ph_descriptor.is_null() && !ppb_data.is_null() && overlapping(ph_descriptor, ppb_data) {
        return NTE_INVALID_PARAMETER;
    }
    if !ph_descriptor.is_null() && !pcb_data.is_null() && overlapping(ph_descriptor, pcb_data) {
        return NTE_INVALID_PARAMETER;
    }

    if !ph_descriptor.is_null() {
        ph_descriptor.write_unaligned(ptr::null_mut());
    }
    if !ppb_data.is_null() {
        ppb_data.write_unaligned(ptr::null_mut());
    }
    if !pcb_data.is_null() {
        pcb_data.write_unaligned(0);
    }

    let blob_len = cb_protected_blob as usize;
    if blob_len == 0
        || blob_len > MAX_PROTECTED_BLOB_SIZE
        || check_read_bytes(pb_protected_blob, blob_len).is_err()
    {
        return NTE_INVALID_PARAMETER;
    }

    let mut blob = vec![0u8; blob_len];
    ptr::copy_nonoverlapping(pb_protected_blob, blob.as_mut_ptr(), blob_len);

    let parsed = match parse_header_prefix(&blob) {
        Ok(Some(h)) => h,
        Ok(None) | Err(_) => return NTE_BAD_DATA,
    };

    if no_decrypt {
        if !ph_descriptor.is_null() {
            let handle = {
                let mut state = defer_lock(&STATE);
                if state.protect.descriptors.try_reserve(1).is_err() {
                    return NTE_NO_MEMORY;
                }
                let handle = state.alloc_handle();
                state.protect.descriptors.insert(
                    handle,
                    ProtectionDescriptor {
                        rule_string: parsed.rule_string,
                        canonical_rule: parsed.canonical_rule,
                    },
                );
                handle
            };
            ph_descriptor.write_unaligned(handle as *mut c_void);
        }
        return ERROR_SUCCESS;
    }

    let session_key = derive_session_key(&parsed.canonical_rule, &parsed.salt);
    let mut cursor = parsed.header_bytes.len();
    let mut chunk_index = 0u64;
    let mut plaintext = Vec::new();
    let mut saw_final = false;

    while cursor < blob.len() {
        if saw_final {
            return NTE_BAD_DATA;
        }
        let Some((consumed, chunk_flags, chunk_plain)) =
            (match decrypt_chunk_frame(&session_key, &parsed.header_bytes, chunk_index, &blob[cursor..]) {
                Ok(v) => v,
                Err(st) => return st,
            })
        else {
            return NTE_BAD_DATA;
        };
        if plaintext.len().saturating_add(chunk_plain.len()) > MAX_SECRET_SIZE {
            return NTE_BAD_DATA;
        }
        plaintext.extend_from_slice(&chunk_plain);
        cursor += consumed;
        chunk_index += 1;
        if chunk_flags == CHUNK_FINAL {
            saw_final = true;
        }
    }

    if !saw_final || cursor != blob.len() {
        return NTE_BAD_DATA;
    }

    let Ok(plain_len_u32) = u32::try_from(plaintext.len()) else {
        return NTE_NO_MEMORY;
    };
    let out_buf = match alloc_output(mem_para, &plaintext) {
        Ok(p) => p,
        Err(st) => return st,
    };

    if !ph_descriptor.is_null() {
        let handle = {
            let mut state = defer_lock(&STATE);
            if state.protect.descriptors.try_reserve(1).is_err() {
                drop(state);
                free_output(mem_para, out_buf);
                return NTE_NO_MEMORY;
            }
            let handle = state.alloc_handle();
            state.protect.descriptors.insert(
                handle,
                ProtectionDescriptor {
                    rule_string: parsed.rule_string,
                    canonical_rule: parsed.canonical_rule,
                },
            );
            handle
        };
        ph_descriptor.write_unaligned(handle as *mut c_void);
    }

    ppb_data.write_unaligned(out_buf);
    pcb_data.write_unaligned(plain_len_u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptStreamOpenToProtect(
    h_descriptor: *mut c_void,
    dw_flags: u32,
    _h_wnd: *mut c_void,
    p_stream_info: *const NCryptProtectStreamInfo,
    ph_stream: *mut *mut c_void,
) -> SECURITY_STATUS {
    if check_write(ph_stream).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    let info = match read_checked(p_stream_info) {
        Ok(v) => v,
        Err(st) => {
            ph_stream.write_unaligned(ptr::null_mut());
            return st;
        }
    };
    ph_stream.write_unaligned(ptr::null_mut());
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    if info.pfn_stream_output == 0 {
        return NTE_INVALID_PARAMETER;
    }
    if h_descriptor.is_null() {
        return NTE_INVALID_HANDLE;
    }
    let desc = {
        let state = defer_lock(&STATE);
        match state.protect.descriptors.get(&(h_descriptor as usize)) {
            Some(d) => d.clone(),
            None => return NTE_INVALID_HANDLE,
        }
    };

    let salt = random_salt();
    let header_bytes = match encode_header(&desc.rule_string, &salt) {
        Ok(h) => h,
        Err(st) => return st,
    };
    let session_key = derive_session_key(&desc.canonical_rule, &salt);

    let handle = {
        let mut state = defer_lock(&STATE);
        if state.protect.streams.try_reserve(1).is_err() {
            return NTE_NO_MEMORY;
        }
        let handle = state.alloc_handle();
        state.protect.streams.insert(
            handle,
            StreamSlot::Active(ProtectionStream::Protect(ProtectStreamState {
                callback: info.pfn_stream_output,
                ctx: info.pv_callback_ctxt as usize,
                header_bytes,
                session_key,
                header_emitted: false,
                chunk_index: 0,
                pending_plain: Vec::new(),
                finished: false,
                failed: false,
            })),
        );
        handle
    };
    ph_stream.write_unaligned(handle as *mut c_void);
    ERROR_SUCCESS
}

unsafe fn open_unprotect_stream(
    ex: bool,
    callback: usize,
    ctx: usize,
    dw_flags: u32,
    ph_stream: *mut *mut c_void,
) -> SECURITY_STATUS {
    if check_write(ph_stream).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    ph_stream.write_unaligned(ptr::null_mut());
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    if callback == 0 {
        return NTE_INVALID_PARAMETER;
    }
    let handle = {
        let mut state = defer_lock(&STATE);
        if state.protect.streams.try_reserve(1).is_err() {
            return NTE_NO_MEMORY;
        }
        let handle = state.alloc_handle();
        state.protect.streams.insert(
            handle,
            StreamSlot::Active(ProtectionStream::Unprotect(UnprotectStreamState {
                ex,
                callback,
                ctx,
                pending_cipher: Vec::new(),
                header_bytes: None,
                session_key: None,
                unprotect_descriptor: None,
                chunk_index: 0,
                saw_final_chunk: false,
                held_final_plain: None,
                finished: false,
                failed: false,
            })),
        );
        handle
    };
    ph_stream.write_unaligned(handle as *mut c_void);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptStreamOpenToUnprotect(
    p_stream_info: *const NCryptProtectStreamInfo,
    dw_flags: u32,
    _h_wnd: *mut c_void,
    ph_stream: *mut *mut c_void,
) -> SECURITY_STATUS {
    if check_write(ph_stream).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    let info = match read_checked(p_stream_info) {
        Ok(v) => v,
        Err(st) => {
            ph_stream.write_unaligned(ptr::null_mut());
            return st;
        }
    };
    open_unprotect_stream(
        false,
        info.pfn_stream_output,
        info.pv_callback_ctxt as usize,
        dw_flags,
        ph_stream,
    )
}

pub unsafe extern "win64" fn NCryptStreamOpenToUnprotectEx(
    p_stream_info: *const NCryptProtectStreamInfoEx,
    dw_flags: u32,
    _h_wnd: *mut c_void,
    ph_stream: *mut *mut c_void,
) -> SECURITY_STATUS {
    if check_write(ph_stream).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    let info = match read_checked(p_stream_info) {
        Ok(v) => v,
        Err(st) => {
            ph_stream.write_unaligned(ptr::null_mut());
            return st;
        }
    };
    open_unprotect_stream(
        true,
        info.pfn_stream_output,
        info.pv_callback_ctxt as usize,
        dw_flags,
        ph_stream,
    )
}

unsafe fn update_protect_stream(
    s: &mut ProtectStreamState,
    input: &[u8],
    is_final: bool,
) -> SECURITY_STATUS {
    if s.finished || s.failed {
        return NTE_BAD_KEY_STATE;
    }
    if s.pending_plain.len().saturating_add(input.len()) > MAX_STREAM_PENDING {
        s.failed = true;
        return NTE_NO_MEMORY;
    }
    s.pending_plain.extend_from_slice(input);

    // Emit full intermediate chunks while we have enough buffered data.
    // On a final call, leave the last chunk (which may be up to CHUNK_PLAIN_SIZE bytes)
    // to be emitted with CHUNK_FINAL.
    while (!is_final && s.pending_plain.len() >= CHUNK_PLAIN_SIZE)
        || (is_final && s.pending_plain.len() > CHUNK_PLAIN_SIZE)
    {
        let chunk_plain: Vec<u8> = s.pending_plain.drain(..CHUNK_PLAIN_SIZE).collect();
        let frame = match encrypt_chunk_frame(
            &s.session_key,
            &s.header_bytes,
            s.chunk_index,
            CHUNK_INTERMEDIATE,
            &chunk_plain,
        ) {
            Ok(f) => f,
            Err(st) => {
                s.failed = true;
                return st;
            }
        };
        s.chunk_index += 1;

        let out = if !s.header_emitted {
            s.header_emitted = true;
            let mut combined = Vec::with_capacity(s.header_bytes.len() + frame.len());
            combined.extend_from_slice(&s.header_bytes);
            combined.extend_from_slice(&frame);
            combined
        } else {
            frame
        };

        let st = invoke_stream_cb(s.callback, s.ctx, &out, false);
        if st != ERROR_SUCCESS {
            s.failed = true;
            return st;
        }
    }

    if is_final {
        let final_plain: Vec<u8> = std::mem::take(&mut s.pending_plain);
        let frame = match encrypt_chunk_frame(
            &s.session_key,
            &s.header_bytes,
            s.chunk_index,
            CHUNK_FINAL,
            &final_plain,
        ) {
            Ok(f) => f,
            Err(st) => {
                s.failed = true;
                return st;
            }
        };
        s.chunk_index += 1;

        let out = if !s.header_emitted {
            s.header_emitted = true;
            let mut combined = Vec::with_capacity(s.header_bytes.len() + frame.len());
            combined.extend_from_slice(&s.header_bytes);
            combined.extend_from_slice(&frame);
            combined
        } else {
            frame
        };

        s.finished = true;
        let st = invoke_stream_cb(s.callback, s.ctx, &out, true);
        if st != ERROR_SUCCESS {
            s.failed = true;
            return st;
        }
    }

    ERROR_SUCCESS
}

unsafe fn update_unprotect_stream(
    s: &mut UnprotectStreamState,
    input: &[u8],
    is_final: bool,
) -> SECURITY_STATUS {
    if s.finished || s.failed {
        return NTE_BAD_KEY_STATE;
    }
    if s.saw_final_chunk {
        if !input.is_empty() {
            s.failed = true;
            return NTE_BAD_DATA;
        }
    } else {
        if s.pending_cipher.len().saturating_add(input.len()) > MAX_STREAM_PENDING {
            s.failed = true;
            return NTE_NO_MEMORY;
        }
        s.pending_cipher.extend_from_slice(input);
    }

    // Step 1: Parse header once enough bytes have arrived.
    if s.header_bytes.is_none() {
        match parse_header_prefix(&s.pending_cipher) {
            Ok(Some(parsed)) => {
                let consumed = parsed.header_bytes.len();
                s.pending_cipher.drain(..consumed);
                let session_key = derive_session_key(&parsed.canonical_rule, &parsed.salt);
                if s.ex {
                    let h_desc = {
                        let mut state = defer_lock(&STATE);
                        if state.protect.descriptors.try_reserve(1).is_err() {
                            s.failed = true;
                            return NTE_NO_MEMORY;
                        }
                        let handle = state.alloc_handle();
                        state.protect.descriptors.insert(
                            handle,
                            ProtectionDescriptor {
                                rule_string: parsed.rule_string,
                                canonical_rule: parsed.canonical_rule,
                            },
                        );
                        handle
                    };
                    s.unprotect_descriptor = Some(h_desc);
                }
                s.header_bytes = Some(parsed.header_bytes);
                s.session_key = Some(session_key);
            }
            Ok(None) => {
                if is_final {
                    s.failed = true;
                    return NTE_BAD_DATA;
                }
                return ERROR_SUCCESS;
            }
            Err(st) => {
                s.failed = true;
                return st;
            }
        }
    }

    // Step 2: Decrypt complete chunk frames as they arrive.
    let (Some(header), Some(session_key)) = (s.header_bytes.as_deref(), s.session_key) else {
        s.failed = true;
        return NTE_INTERNAL_ERROR;
    };

    let mut cursor = 0usize;
    while !s.saw_final_chunk && cursor < s.pending_cipher.len() {
        match decrypt_chunk_frame(&session_key, header, s.chunk_index, &s.pending_cipher[cursor..]) {
            Ok(Some((consumed, chunk_flags, plain))) => {
                cursor += consumed;
                s.chunk_index += 1;
                if chunk_flags == CHUNK_FINAL {
                    s.saw_final_chunk = true;
                    if cursor < s.pending_cipher.len() {
                        s.failed = true;
                        return NTE_BAD_DATA;
                    }
                    s.held_final_plain = Some(plain);
                } else {
                    let st = if s.ex {
                        invoke_stream_cb_ex(
                            s.callback,
                            s.ctx,
                            &plain,
                            s.unprotect_descriptor.unwrap_or(0),
                            false,
                        )
                    } else {
                        invoke_stream_cb(s.callback, s.ctx, &plain, false)
                    };
                    if st != ERROR_SUCCESS {
                        s.pending_cipher.drain(..cursor);
                        s.failed = true;
                        return st;
                    }
                }
            }
            Ok(None) => break,
            Err(st) => {
                s.failed = true;
                return st;
            }
        }
    }
    if cursor > 0 {
        s.pending_cipher.drain(..cursor);
    }

    if is_final {
        if !s.saw_final_chunk || !s.pending_cipher.is_empty() {
            s.failed = true;
            return NTE_BAD_DATA;
        }
        let final_plain = s.held_final_plain.take().unwrap_or_default();
        s.finished = true;
        let st = if s.ex {
            invoke_stream_cb_ex(
                s.callback,
                s.ctx,
                &final_plain,
                s.unprotect_descriptor.unwrap_or(0),
                true,
            )
        } else {
            invoke_stream_cb(s.callback, s.ctx, &final_plain, true)
        };
        if st != ERROR_SUCCESS {
            s.failed = true;
            return st;
        }
    }

    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptStreamUpdate(
    h_stream: *mut c_void,
    pb_data: *const u8,
    cb_data: usize,
    f_final: BOOL,
) -> SECURITY_STATUS {
    if h_stream.is_null() {
        return NTE_INVALID_HANDLE;
    }
    if cb_data > MAX_SECRET_SIZE || check_read_bytes(pb_data, cb_data).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    let mut input = Vec::new();
    if cb_data > 0 {
        input.resize(cb_data, 0);
        ptr::copy_nonoverlapping(pb_data, input.as_mut_ptr(), cb_data);
    }

    let key = h_stream as usize;
    let mut stream = {
        let mut state = defer_lock(&STATE);
        let Some(slot) = state.protect.streams.get_mut(&key) else {
            return NTE_INVALID_HANDLE;
        };
        match std::mem::replace(slot, StreamSlot::InUse) {
            StreamSlot::Active(s) => s,
            StreamSlot::InUse => return NTE_BAD_KEY_STATE,
        }
    };

    let is_final = f_final != FALSE;
    let status = match &mut stream {
        ProtectionStream::Protect(p) => update_protect_stream(p, &input, is_final),
        ProtectionStream::Unprotect(u) => update_unprotect_stream(u, &input, is_final),
    };

    {
        let mut state = defer_lock(&STATE);
        if let Some(slot) = state.protect.streams.get_mut(&key) {
            *slot = StreamSlot::Active(stream);
        }
    }

    status
}

pub unsafe extern "win64" fn NCryptStreamClose(h_stream: *mut c_void) -> SECURITY_STATUS {
    if h_stream.is_null() {
        return NTE_INVALID_HANDLE;
    }
    let key = h_stream as usize;
    let mut state = defer_lock(&STATE);
    match state.protect.streams.get(&key) {
        None => return NTE_INVALID_HANDLE,
        Some(StreamSlot::InUse) => return NTE_BAD_KEY_STATE,
        Some(StreamSlot::Active(_)) => {}
    }
    if let Some(StreamSlot::Active(ProtectionStream::Unprotect(u))) =
        state.protect.streams.remove(&key)
    {
        if let Some(h_desc) = u.unprotect_descriptor {
            state.protect.descriptors.remove(&h_desc);
        }
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ncrypt::{NCryptFreeObject, NCryptOpenStorageProvider, MS_KEY_STORAGE_PROVIDER};
    use crate::strings::{from_wide, to_wide_z as w};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn protection_exports_keep_the_win64_abi() {
        macro_rules! check {
            ($name:ident, $($arg:ty),+) => {{
                let handler: unsafe extern "win64" fn($($arg),+) -> SECURITY_STATUS = $name;
                assert_eq!(crate::lookup("ncrypt.dll", stringify!($name)), Some(handler as *const ()));
            }};
        }
        check!(NCryptCreateProtectionDescriptor, *const u16, u32, *mut *mut c_void);
        check!(NCryptCloseProtectionDescriptor, *mut c_void);
        check!(
            NCryptGetProtectionDescriptorInfo,
            *mut c_void,
            *const NCryptAllocPara,
            u32,
            *mut *mut c_void
        );
        check!(NCryptRegisterProtectionDescriptorName, *const u16, *const u16, u32);
        check!(NCryptQueryProtectionDescriptorName, *const u16, *mut u16, *mut usize, u32);
        check!(
            NCryptProtectSecret,
            *mut c_void,
            u32,
            *const u8,
            u32,
            *const NCryptAllocPara,
            *mut c_void,
            *mut *mut u8,
            *mut u32
        );
        check!(
            NCryptUnprotectSecret,
            *mut *mut c_void,
            u32,
            *const u8,
            u32,
            *const NCryptAllocPara,
            *mut c_void,
            *mut *mut u8,
            *mut u32
        );
        check!(
            NCryptStreamOpenToProtect,
            *mut c_void,
            u32,
            *mut c_void,
            *const NCryptProtectStreamInfo,
            *mut *mut c_void
        );
        check!(
            NCryptStreamOpenToUnprotect,
            *const NCryptProtectStreamInfo,
            u32,
            *mut c_void,
            *mut *mut c_void
        );
        check!(
            NCryptStreamOpenToUnprotectEx,
            *const NCryptProtectStreamInfoEx,
            u32,
            *mut c_void,
            *mut *mut c_void
        );
        check!(NCryptStreamUpdate, *mut c_void, *const u8, usize, BOOL);
        check!(NCryptStreamClose, *mut c_void);
    }

    #[test]
    fn named_descriptor_register_query_scope_and_delete() {
        unsafe {
            let name = w("UnitTestDescriptorScope");
            let user_rule = w("LOCAL=user");
            let mach_rule = w("LOCAL=machine OR LOCAL=logon");

            // Register distinct rules in user and machine scopes.
            assert_eq!(
                NCryptRegisterProtectionDescriptorName(name.as_ptr(), user_rule.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptRegisterProtectionDescriptorName(
                    name.as_ptr(),
                    mach_rule.as_ptr(),
                    NCRYPT_MACHINE_KEY_FLAG
                ),
                ERROR_SUCCESS
            );

            // Size query + short buffer + exact query (user scope).
            let mut chars = 0usize;
            assert_eq!(
                NCryptQueryProtectionDescriptorName(name.as_ptr(), ptr::null_mut(), &mut chars, 0),
                ERROR_SUCCESS
            );
            assert_eq!(chars, "LOCAL=user".len() + 1);

            let mut small = [0u16; 4];
            let mut small_cap = small.len();
            assert_eq!(
                NCryptQueryProtectionDescriptorName(
                    name.as_ptr(),
                    small.as_mut_ptr(),
                    &mut small_cap,
                    0
                ),
                NTE_BUFFER_TOO_SMALL
            );
            assert_eq!(small_cap, chars);

            let mut out = vec![0u16; chars];
            assert_eq!(
                NCryptQueryProtectionDescriptorName(name.as_ptr(), out.as_mut_ptr(), &mut chars, 0),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(out.as_ptr()), "LOCAL=user");

            // Create descriptor from named registration in machine scope.
            let mut h_desc = ptr::null_mut();
            assert_eq!(
                NCryptCreateProtectionDescriptor(
                    name.as_ptr(),
                    NCRYPT_NAMED_DESCRIPTOR_FLAG | NCRYPT_MACHINE_KEY_FLAG,
                    &mut h_desc
                ),
                ERROR_SUCCESS
            );
            assert!(!h_desc.is_null());

            let mut info_ptr = ptr::null_mut();
            assert_eq!(
                NCryptGetProtectionDescriptorInfo(
                    h_desc,
                    ptr::null(),
                    NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STRING,
                    &mut info_ptr
                ),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(info_ptr.cast::<u16>()), "LOCAL=machine OR LOCAL=logon");
            assert!(LocalFree(info_ptr).is_null());
            assert_eq!(NCryptCloseProtectionDescriptor(h_desc), ERROR_SUCCESS);
            assert_eq!(NCryptCloseProtectionDescriptor(h_desc), NTE_INVALID_HANDLE);

            // Delete user entry with NULL, machine entry with empty string.
            assert_eq!(
                NCryptRegisterProtectionDescriptorName(name.as_ptr(), ptr::null(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptRegisterProtectionDescriptorName(name.as_ptr(), ptr::null(), 0),
                NTE_NOT_FOUND
            );
            let empty = w("");
            assert_eq!(
                NCryptRegisterProtectionDescriptorName(
                    name.as_ptr(),
                    empty.as_ptr(),
                    NCRYPT_MACHINE_KEY_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptQueryProtectionDescriptorName(name.as_ptr(), ptr::null_mut(), &mut chars, 0),
                NTE_NOT_FOUND
            );
        }
    }

    #[test]
    fn protect_unprotect_secret_roundtrip_tamper_and_no_decrypt() {
        unsafe {
            let rule = w("LOCAL=user AND LOCAL=logon");
            let mut h_desc = ptr::null_mut();
            assert_eq!(NCryptCreateProtectionDescriptor(rule.as_ptr(), 0, &mut h_desc), ERROR_SUCCESS);

            // Multi-chunk secret (> 64 KiB) to exercise chunk chaining.
            let secret: Vec<u8> = (0..(CHUNK_PLAIN_SIZE + 137)).map(|i| (i.wrapping_mul(37) ^ 0x5A) as u8).collect();
            let mut blob1 = ptr::null_mut();
            let mut blob1_len = 0u32;
            assert_eq!(
                NCryptProtectSecret(
                    h_desc,
                    NCRYPT_SILENT_FLAG,
                    secret.as_ptr(),
                    secret.len() as u32,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut blob1,
                    &mut blob1_len
                ),
                ERROR_SUCCESS
            );
            assert!(!blob1.is_null() && blob1_len as usize > secret.len());

            // Randomized salt: second encryption of identical plaintext produces distinct ciphertext.
            let mut blob2 = ptr::null_mut();
            let mut blob2_len = 0u32;
            assert_eq!(
                NCryptProtectSecret(
                    h_desc,
                    0,
                    secret.as_ptr(),
                    secret.len() as u32,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut blob2,
                    &mut blob2_len
                ),
                ERROR_SUCCESS
            );
            let s1 = std::slice::from_raw_parts(blob1, blob1_len as usize);
            let s2 = std::slice::from_raw_parts(blob2, blob2_len as usize);
            assert_eq!(s1.len(), s2.len());
            assert_ne!(s1, s2);

            // Unprotect and recover both plaintext and descriptor handle.
            let mut out_desc = ptr::null_mut();
            let mut plain_ptr = ptr::null_mut();
            let mut plain_len = 0u32;
            assert_eq!(
                NCryptUnprotectSecret(
                    &mut out_desc,
                    NCRYPT_SILENT_FLAG,
                    blob1,
                    blob1_len,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut plain_ptr,
                    &mut plain_len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(plain_len as usize, secret.len());
            assert_eq!(std::slice::from_raw_parts(plain_ptr, plain_len as usize), secret.as_slice());

            let mut desc_info = ptr::null_mut();
            assert_eq!(
                NCryptGetProtectionDescriptorInfo(
                    out_desc,
                    ptr::null(),
                    NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STRING,
                    &mut desc_info
                ),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(desc_info.cast::<u16>()), "LOCAL=user AND LOCAL=logon");
            assert!(LocalFree(desc_info).is_null());
            assert_eq!(NCryptCloseProtectionDescriptor(out_desc), ERROR_SUCCESS);
            assert!(LocalFree(plain_ptr.cast()).is_null());

            // NCRYPT_UNPROTECT_NO_DECRYPT decodes descriptor without decrypting payload.
            let mut hdr_desc = ptr::null_mut();
            assert_eq!(
                NCryptUnprotectSecret(
                    &mut hdr_desc,
                    NCRYPT_UNPROTECT_NO_DECRYPT,
                    blob1,
                    blob1_len,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                ERROR_SUCCESS
            );
            assert!(!hdr_desc.is_null());
            assert_eq!(NCryptCloseProtectionDescriptor(hdr_desc), ERROR_SUCCESS);

            // Tampering any byte fails with NTE_BAD_DATA.
            let mut tampered = s1.to_vec();
            let mid = tampered.len() / 2;
            tampered[mid] ^= 0x01;
            assert_eq!(
                NCryptUnprotectSecret(
                    ptr::null_mut(),
                    0,
                    tampered.as_ptr(),
                    tampered.len() as u32,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut plain_ptr,
                    &mut plain_len
                ),
                NTE_BAD_DATA
            );

            // Trailing byte fails with NTE_BAD_DATA.
            let mut trailing = s1.to_vec();
            trailing.push(0xEE);
            assert_eq!(
                NCryptUnprotectSecret(
                    ptr::null_mut(),
                    0,
                    trailing.as_ptr(),
                    trailing.len() as u32,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut plain_ptr,
                    &mut plain_len
                ),
                NTE_BAD_DATA
            );

            // Truncated blob fails with NTE_BAD_DATA.
            assert_eq!(
                NCryptUnprotectSecret(
                    ptr::null_mut(),
                    0,
                    s1.as_ptr(),
                    (s1.len() - 1) as u32,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut plain_ptr,
                    &mut plain_len
                ),
                NTE_BAD_DATA
            );

            assert!(LocalFree(blob1.cast()).is_null());
            assert!(LocalFree(blob2.cast()).is_null());
            assert_eq!(NCryptCloseProtectionDescriptor(h_desc), ERROR_SUCCESS);
        }
    }

    #[test]
    fn custom_alloc_para_and_streaming_with_ex_callback() {
        static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
        static FREE_CALLS: AtomicUsize = AtomicUsize::new(0);

        struct StreamBuf {
            bytes: Vec<u8>,
            finals: usize,
            seen_rule: Option<String>,
            fail_status: SECURITY_STATUS,
        }

        macro_rules! native_cbs {
            ($abi:literal) => {
                unsafe extern $abi fn test_alloc(sz: usize) -> *mut c_void {
                    ALLOC_CALLS.fetch_add(1, Ordering::SeqCst);
                    LocalAlloc(LPTR, sz)
                }
                unsafe extern $abi fn test_free(p: *mut c_void) {
                    FREE_CALLS.fetch_add(1, Ordering::SeqCst);
                    let _ = LocalFree(p);
                }
                unsafe extern $abi fn stream_out(
                    ctx: *mut c_void,
                    pb: *const u8,
                    cb: usize,
                    f_final: BOOL,
                ) -> SECURITY_STATUS {
                    let st = &mut *(ctx as *mut StreamBuf);
                    if st.fail_status != ERROR_SUCCESS {
                        return st.fail_status;
                    }
                    if cb > 0 && !pb.is_null() {
                        st.bytes.extend_from_slice(std::slice::from_raw_parts(pb, cb));
                    }
                    if f_final != FALSE {
                        st.finals += 1;
                    }
                    ERROR_SUCCESS
                }
                unsafe extern $abi fn stream_out_ex(
                    ctx: *mut c_void,
                    pb: *const u8,
                    cb: usize,
                    h_desc: *mut c_void,
                    f_final: BOOL,
                ) -> SECURITY_STATUS {
                    let st = &mut *(ctx as *mut StreamBuf);
                    if st.fail_status != ERROR_SUCCESS {
                        return st.fail_status;
                    }
                    if st.seen_rule.is_none() {
                        let mut info = ptr::null_mut();
                        let rc = NCryptGetProtectionDescriptorInfo(
                            h_desc,
                            ptr::null(),
                            NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STRING,
                            &mut info,
                        );
                        if rc != ERROR_SUCCESS {
                            return rc;
                        }
                        st.seen_rule = Some(from_wide(info.cast::<u16>()));
                        let _ = LocalFree(info);
                    }
                    if cb > 0 && !pb.is_null() {
                        st.bytes.extend_from_slice(std::slice::from_raw_parts(pb, cb));
                    }
                    if f_final != FALSE {
                        st.finals += 1;
                    }
                    ERROR_SUCCESS
                }
            };
        }
        #[cfg(target_arch = "x86_64")]
        native_cbs!("win64");
        #[cfg(not(target_arch = "x86_64"))]
        native_cbs!("C");

        unsafe {
            let rule = w("LOCAL=machine");
            let mut h_desc = ptr::null_mut();
            assert_eq!(NCryptCreateProtectionDescriptor(rule.as_ptr(), 0, &mut h_desc), ERROR_SUCCESS);

            // Custom NCRYPT_ALLOC_PARA on NCryptGetProtectionDescriptorInfo.
            let alloc_before = ALLOC_CALLS.load(Ordering::SeqCst);
            let para = NCryptAllocPara {
                cb_size: std::mem::size_of::<NCryptAllocPara>() as u32,
                pfn_alloc: test_alloc as *const () as usize,
                pfn_free: test_free as *const () as usize,
            };
            let mut info = ptr::null_mut();
            assert_eq!(
                NCryptGetProtectionDescriptorInfo(
                    h_desc,
                    &para,
                    NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STRING,
                    &mut info
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ALLOC_CALLS.load(Ordering::SeqCst), alloc_before + 1);
            assert_eq!(from_wide(info.cast::<u16>()), "LOCAL=machine");
            test_free(info);
            assert!(FREE_CALLS.load(Ordering::SeqCst) >= 1);

            // Custom NCRYPT_ALLOC_PARA on NCryptProtectSecret & NCryptUnprotectSecret.
            let sample = b"custom-alloc-secret";
            let mut c_blob = ptr::null_mut();
            let mut c_blob_len = 0u32;
            assert_eq!(
                NCryptProtectSecret(
                    h_desc,
                    0,
                    sample.as_ptr(),
                    sample.len() as u32,
                    &para,
                    ptr::null_mut(),
                    &mut c_blob,
                    &mut c_blob_len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ALLOC_CALLS.load(Ordering::SeqCst), alloc_before + 2);
            let mut c_plain = ptr::null_mut();
            let mut c_plain_len = 0u32;
            assert_eq!(
                NCryptUnprotectSecret(
                    ptr::null_mut(),
                    0,
                    c_blob,
                    c_blob_len,
                    &para,
                    ptr::null_mut(),
                    &mut c_plain,
                    &mut c_plain_len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ALLOC_CALLS.load(Ordering::SeqCst), alloc_before + 3);
            assert_eq!(std::slice::from_raw_parts(c_plain, c_plain_len as usize), sample);
            test_free(c_blob.cast());
            test_free(c_plain.cast());

            // Stream protect -> unprotect -> unprotect_ex (small chunks) + interop with NCryptUnprotectSecret.
            let mut enc_buf = StreamBuf {
                bytes: Vec::new(),
                finals: 0,
                seen_rule: None,
                fail_status: ERROR_SUCCESS,
            };
            let enc_info = NCryptProtectStreamInfo {
                pfn_stream_output: stream_out as *const () as usize,
                pv_callback_ctxt: (&mut enc_buf as *mut StreamBuf).cast(),
            };
            let mut h_enc = ptr::null_mut();
            assert_eq!(
                NCryptStreamOpenToProtect(h_desc, 0, ptr::null_mut(), &enc_info, &mut h_enc),
                ERROR_SUCCESS
            );
            // Descriptor can be closed after stream opens; stream holds its own copy.
            assert_eq!(NCryptCloseProtectionDescriptor(h_desc), ERROR_SUCCESS);

            let msg = b"streaming authenticated payload across chunks! 0123456789";
            assert_eq!(NCryptStreamUpdate(h_enc, msg.as_ptr(), 13, FALSE), ERROR_SUCCESS);
            assert_eq!(NCryptStreamUpdate(h_enc, msg[13..].as_ptr(), msg.len() - 13, FALSE), ERROR_SUCCESS);
            assert_eq!(NCryptStreamUpdate(h_enc, ptr::null(), 0, TRUE), ERROR_SUCCESS);
            assert_eq!(NCryptStreamUpdate(h_enc, msg.as_ptr(), 1, TRUE), NTE_BAD_KEY_STATE);
            assert_eq!(NCryptStreamClose(h_enc), ERROR_SUCCESS);
            assert_eq!(NCryptStreamClose(h_enc), NTE_INVALID_HANDLE);
            assert_eq!(enc_buf.finals, 1);

            // UnprotectEx feeding 7-byte chunks and verifying re-entrant NCryptGetProtectionDescriptorInfo.
            let mut dec_ex = StreamBuf {
                bytes: Vec::new(),
                finals: 0,
                seen_rule: None,
                fail_status: ERROR_SUCCESS,
            };
            let dec_ex_info = NCryptProtectStreamInfoEx {
                pfn_stream_output: stream_out_ex as *const () as usize,
                pv_callback_ctxt: (&mut dec_ex as *mut StreamBuf).cast(),
            };
            let mut h_dec = ptr::null_mut();
            assert_eq!(
                NCryptStreamOpenToUnprotectEx(&dec_ex_info, 0, ptr::null_mut(), &mut h_dec),
                ERROR_SUCCESS
            );
            for chunk in enc_buf.bytes.chunks(7) {
                assert_eq!(NCryptStreamUpdate(h_dec, chunk.as_ptr(), chunk.len(), FALSE), ERROR_SUCCESS);
            }
            assert_eq!(NCryptStreamUpdate(h_dec, ptr::null(), 0, TRUE), ERROR_SUCCESS);
            assert_eq!(NCryptStreamClose(h_dec), ERROR_SUCCESS);
            assert_eq!(dec_ex.bytes.as_slice(), msg.as_slice());
            assert_eq!(dec_ex.finals, 1);
            assert_eq!(dec_ex.seen_rule.as_deref(), Some("LOCAL=machine"));

            // Stream blob also decrypts via one-shot NCryptUnprotectSecret.
            let mut plain_ptr = ptr::null_mut();
            let mut plain_len = 0u32;
            assert_eq!(
                NCryptUnprotectSecret(
                    ptr::null_mut(),
                    0,
                    enc_buf.bytes.as_ptr(),
                    enc_buf.bytes.len() as u32,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut plain_ptr,
                    &mut plain_len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(std::slice::from_raw_parts(plain_ptr, plain_len as usize), msg.as_slice());
            assert!(LocalFree(plain_ptr.cast()).is_null());

            // Callback error aborts stream and propagates exact SECURITY_STATUS.
            let mut abort_buf = StreamBuf {
                bytes: Vec::new(),
                finals: 0,
                seen_rule: None,
                fail_status: NTE_NO_MEMORY,
            };
            let abort_info = NCryptProtectStreamInfo {
                pfn_stream_output: stream_out as *const () as usize,
                pv_callback_ctxt: (&mut abort_buf as *mut StreamBuf).cast(),
            };
            let mut h_abort = ptr::null_mut();
            assert_eq!(
                NCryptStreamOpenToUnprotect(&abort_info, 0, ptr::null_mut(), &mut h_abort),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptStreamUpdate(h_abort, enc_buf.bytes.as_ptr(), enc_buf.bytes.len(), TRUE),
                NTE_NO_MEMORY
            );
            assert_eq!(NCryptStreamClose(h_abort), ERROR_SUCCESS);
        }
    }

    #[test]
    fn negative_validation_nonlocal_providers_and_handle_isolation() {
        unsafe {
            let mut h_desc = ptr::null_mut();
            // Bad flags and malformed rules.
            let ok_rule = w("LOCAL=user");
            assert_eq!(
                NCryptCreateProtectionDescriptor(ok_rule.as_ptr(), 0x100, &mut h_desc),
                NTE_BAD_FLAGS
            );
            for bad in ["", "LOCAL=", "=user", "LOCAL=bogus", "LOCAL=user and LOCAL=machine", "UNKNOWN=x"] {
                let s = w(bad);
                assert_eq!(
                    NCryptCreateProtectionDescriptor(s.as_ptr(), 0, &mut h_desc),
                    NTE_INVALID_PARAMETER,
                    "expected invalid parameter for {bad:?}"
                );
            }
            // Non-local providers honestly report NTE_NOT_SUPPORTED.
            for unsupported in [
                "SID=S-1-5-18",
                "SDDL=O:SY",
                "WEBCREDENTIALS=acct",
                "LOCAL=user OR SID=S-1-5-18",
            ] {
                let s = w(unsupported);
                assert_eq!(
                    NCryptCreateProtectionDescriptor(s.as_ptr(), 0, &mut h_desc),
                    NTE_NOT_SUPPORTED,
                    "expected NTE_NOT_SUPPORTED for {unsupported:?}"
                );
            }

            // Cross-handle isolation: KSP provider handle != descriptor handle != stream handle.
            let ksp_name = w(MS_KEY_STORAGE_PROVIDER);
            let mut prov = 0usize;
            assert_eq!(NCryptOpenStorageProvider(&mut prov, ksp_name.as_ptr(), 0), ERROR_SUCCESS);
            assert_eq!(NCryptCloseProtectionDescriptor(prov as *mut c_void), NTE_INVALID_HANDLE);
            assert_eq!(NCryptStreamClose(prov as *mut c_void), NTE_INVALID_HANDLE);
            assert_eq!(NCryptFreeObject(prov), ERROR_SUCCESS);

            assert_eq!(NCryptCreateProtectionDescriptor(ok_rule.as_ptr(), 0, &mut h_desc), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(h_desc as usize), NTE_INVALID_HANDLE);
            assert_eq!(NCryptStreamClose(h_desc), NTE_INVALID_HANDLE);
            assert_eq!(NCryptCloseProtectionDescriptor(h_desc), ERROR_SUCCESS);
        }
    }
}
