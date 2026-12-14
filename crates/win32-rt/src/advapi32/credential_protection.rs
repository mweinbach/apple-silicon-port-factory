//! Process-local guest credential protection (`CredProtect`, `CredUnprotect`,
//! `CredIsProtected` A/W).
//!
//! Uses a self-contained authenticated encryption envelope (`$PFCP1$` + Base64url
//! over AES-256-GCM + HMAC-SHA256 via `crate::misc::bcrypt`) keyed from a
//! per-process CSPRNG master key (`libc::arc4random_buf`) with a random salt
//! and 96-bit nonce per protection call.
//!
//! Security & scope boundaries:
//! - Never reads host credentials, host keychains, host identities, or files.
//! - Makes no claim of wire interoperability with Windows DPAPI / LSA blobs.
//! - Only emits `CredUserProtection` (1); `CredTrustedProtection` (2) and
//!   unknown/foreign formats are rejected.
//! - Enforces guest token restrictions (`fAsSelf`, impersonation level,
//!   anonymous tokens, Safer levels, deny-only user SID, restricted SIDs, and
//!   mandatory integrity level) and binds keys/AAD to the effective guest
//!   identity.
//!
//! Win64 ABI and `CRED_PROTECTION_TYPE` values follow Microsoft Learn
//! `wincred.h` (`CredProtectA/W`, `CredUnprotectA/W`, `CredIsProtectedA/W`).

use super::{
    current_thread_impersonation_token, guest_io as io, new_process_token_handle, token_user_sid,
    SECURITY_IMPERSONATION, TOKEN_IMPERSONATION,
};
use crate::kernel32::memory::{read_guest_io_bytes, read_terminated_bytes};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::bcrypt::{aes_gcm_crypt, Digest};
use crate::types::{err::*, BOOL, LPCSTR, LPCWSTR, LPSTR, LPWSTR};
use std::ffi::c_void;
use std::sync::LazyLock;

const CRED_UNPROTECTED: u32 = 0;
const CRED_USER_PROTECTION: u32 = 1;

const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;
const MB_ERR_INVALID_CHARS: u32 = 8;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 16;
const SAFER_CONSTRAINED: u32 = 0x10000;
const INTEGRITY_MEDIUM_RID: u32 = 0x2000;

const PREFIX: &[u8] = b"$PFCP1$";
const MAGIC: &[u8; 4] = b"PFCP";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 40; // 4 magic + 1 ver + 1 type + 2 rsv + 4 plain_bytes + 16 salt + 12 nonce
const GCM_TAG_LEN: usize = 16;
const ENVELOPE_MAC_LEN: usize = 16;
const OVERHEAD_BYTES: usize = HEADER_LEN + GCM_TAG_LEN + ENVELOPE_MAC_LEN;

const MAX_CRED_CHARS: usize = 65536;
const MAX_PLAIN_BYTES: usize = MAX_CRED_CHARS * 2;
const MAX_PROTECTED_CHARS: usize = PREFIX.len() + ((OVERHEAD_BYTES + MAX_PLAIN_BYTES) * 4).div_ceil(3) + 2;

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

static PROCESS_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut key = [0u8; 32];
    fill_random(&mut key);
    key
});

static ENVELOPE_AUTH_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mac = Digest::Sha256.hmac(&*PROCESS_KEY, b"pf-credprotect-envelope-v1");
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac[..32]);
    out
});

fn fill_random(dst: &mut [u8]) {
    unsafe {
        libc::arc4random_buf(dst.as_mut_ptr().cast::<c_void>(), dst.len());
    }
}

fn zeroize<T: Copy + Default>(buf: &mut [T]) {
    for b in buf {
        unsafe {
            std::ptr::write_volatile(b, T::default());
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn base64url_len(raw_len: usize) -> usize {
    (raw_len * 4).div_ceil(3)
}

fn base64url_encode(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PREFIX.len() + base64url_len(raw.len()));
    out.extend_from_slice(PREFIX);
    let mut i = 0;
    while i + 3 <= raw.len() {
        let v = ((raw[i] as u32) << 16) | ((raw[i + 1] as u32) << 8) | (raw[i + 2] as u32);
        out.push(B64URL[((v >> 18) & 63) as usize]);
        out.push(B64URL[((v >> 12) & 63) as usize]);
        out.push(B64URL[((v >> 6) & 63) as usize]);
        out.push(B64URL[(v & 63) as usize]);
        i += 3;
    }
    match raw.len() - i {
        1 => {
            let v = (raw[i] as u32) << 16;
            out.push(B64URL[((v >> 18) & 63) as usize]);
            out.push(B64URL[((v >> 12) & 63) as usize]);
        }
        2 => {
            let v = ((raw[i] as u32) << 16) | ((raw[i + 1] as u32) << 8);
            out.push(B64URL[((v >> 18) & 63) as usize]);
            out.push(B64URL[((v >> 12) & 63) as usize]);
            out.push(B64URL[((v >> 6) & 63) as usize]);
        }
        _ => {}
    }
    out
}

fn b64url_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as u32),
        b'a'..=b'z' => Some((b - b'a' + 26) as u32),
        b'0'..=b'9' => Some((b - b'0' + 52) as u32),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn base64url_decode(encoded: &[u8]) -> Option<Vec<u8>> {
    let body = encoded.strip_prefix(PREFIX)?;
    if body.is_empty() || body.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((body.len() * 3) / 4);
    let mut i = 0;
    while i + 4 <= body.len() {
        let a = b64url_val(body[i])?;
        let b = b64url_val(body[i + 1])?;
        let c = b64url_val(body[i + 2])?;
        let d = b64url_val(body[i + 3])?;
        let v = (a << 18) | (b << 12) | (c << 6) | d;
        out.push((v >> 16) as u8);
        out.push((v >> 8) as u8);
        out.push(v as u8);
        i += 4;
    }
    match body.len() - i {
        2 => {
            let a = b64url_val(body[i])?;
            let b = b64url_val(body[i + 1])?;
            // Reject non-canonical trailing bits.
            if (b & 0x0f) != 0 {
                return None;
            }
            out.push(((a << 2) | (b >> 4)) as u8);
        }
        3 => {
            let a = b64url_val(body[i])?;
            let b = b64url_val(body[i + 1])?;
            let c = b64url_val(body[i + 2])?;
            if (c & 0x03) != 0 {
                return None;
            }
            out.push(((a << 2) | (b >> 4)) as u8);
            out.push((((b & 0x0f) << 4) | (c >> 2)) as u8);
        }
        _ => {}
    }
    Some(out)
}

fn integrity_rid(sid: &[u8]) -> Option<u32> {
    if sid.len() < 12 || sid[0] != 1 {
        return None;
    }
    let count = sid[1] as usize;
    if count == 0 || sid.len() != 8 + count * 4 {
        return None;
    }
    let start = sid.len() - 4;
    Some(u32::from_le_bytes(sid[start..].try_into().ok()?))
}

/// Resolve the effective guest security context for `fAsSelf`, enforcing token
/// restrictions, and serialize the canonical guest identity binding bytes.
fn caller_identity(as_self: BOOL) -> Result<Vec<u8>, u32> {
    let token = if as_self != 0 {
        new_process_token_handle(0x0008)
    } else {
        current_thread_impersonation_token().unwrap_or_else(|| new_process_token_handle(0x0008))
    };
    if token.anonymous {
        return Err(ERROR_ACCESS_DENIED);
    }
    if token.token_type == TOKEN_IMPERSONATION && token.imp_level < SECURITY_IMPERSONATION {
        return Err(ERROR_BAD_IMPERSONATION_LEVEL);
    }
    let state = token.snapshot();
    if state
        .software_level
        .is_some_and(|level| level <= SAFER_CONSTRAINED)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    if state.user_attrs & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    if let Some(rid) = integrity_rid(state.integrity()) {
        if rid < INTEGRITY_MEDIUM_RID {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    let user_sid = token_user_sid();
    if !state.restricted.is_empty()
        && !state
            .restricted
            .iter()
            .any(|(sid, attrs)| *sid == user_sid && (attrs & SE_GROUP_USE_FOR_DENY_ONLY) == 0)
    {
        return Err(ERROR_ACCESS_DENIED);
    }

    let mut restricted: Vec<&[u8]> = state
        .restricted
        .iter()
        .filter(|(_, attrs)| (attrs & SE_GROUP_USE_FOR_DENY_ONLY) == 0)
        .map(|(sid, _)| sid.as_slice())
        .collect();
    restricted.sort_unstable();
    restricted.dedup();

    let mut id = Vec::with_capacity(32 + user_sid.len());
    id.extend_from_slice(&(user_sid.len() as u32).to_le_bytes());
    id.extend_from_slice(&user_sid);
    id.extend_from_slice(&token.auth_id.to_le_bytes());
    id.extend_from_slice(&(restricted.len() as u32).to_le_bytes());
    for sid in restricted {
        id.extend_from_slice(&(sid.len() as u32).to_le_bytes());
        id.extend_from_slice(sid);
    }
    Ok(id)
}

fn derive_aead_key(protection_type: u8, identity: &[u8], salt: &[u8; 16]) -> [u8; 32] {
    let mut input = Vec::with_capacity(24 + identity.len() + salt.len());
    input.extend_from_slice(b"pf-credprotect-aead-v1\0");
    input.push(protection_type);
    input.extend_from_slice(identity);
    input.extend_from_slice(salt);
    let derived = Digest::Sha256.hmac(&*PROCESS_KEY, &input);
    let mut key = [0u8; 32];
    key.copy_from_slice(&derived[..32]);
    key
}

fn build_aad(header: &[u8], identity: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(header.len() + identity.len());
    aad.extend_from_slice(header);
    aad.extend_from_slice(identity);
    aad
}

fn compute_envelope_mac(body: &[u8]) -> [u8; ENVELOPE_MAC_LEN] {
    let full = Digest::Sha256.hmac(&*ENVELOPE_AUTH_KEY, body);
    let mut mac = [0u8; ENVELOPE_MAC_LEN];
    mac.copy_from_slice(&full[..ENVELOPE_MAC_LEN]);
    mac
}

fn protected_string_len(plain_bytes: usize) -> usize {
    PREFIX.len() + base64url_len(OVERHEAD_BYTES + plain_bytes)
}

fn seal_envelope(identity: &[u8], plain_bytes: &[u8]) -> Result<Vec<u8>, u32> {
    if plain_bytes.is_empty() || plain_bytes.len() % 2 != 0 || plain_bytes.len() > MAX_PLAIN_BYTES {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    fill_random(&mut salt);
    fill_random(&mut nonce);

    let mut header = [0u8; HEADER_LEN];
    header[0..4].copy_from_slice(MAGIC);
    header[4] = VERSION;
    header[5] = CRED_USER_PROTECTION as u8;
    header[6..8].copy_from_slice(&[0, 0]);
    header[8..12].copy_from_slice(&(plain_bytes.len() as u32).to_le_bytes());
    header[12..28].copy_from_slice(&salt);
    header[28..40].copy_from_slice(&nonce);

    let mut key = derive_aead_key(CRED_USER_PROTECTION as u8, identity, &salt);
    let aad = build_aad(&header, identity);
    let result = aes_gcm_crypt(true, &key, &nonce, &aad, plain_bytes, GCM_TAG_LEN, None);
    zeroize(&mut key);
    let (ciphertext, gcm_tag) = result.map_err(|_| ERROR_GEN_FAILURE)?;
    if ciphertext.len() != plain_bytes.len() || gcm_tag.len() != GCM_TAG_LEN {
        return Err(ERROR_GEN_FAILURE);
    }

    let mut raw = Vec::with_capacity(OVERHEAD_BYTES + plain_bytes.len());
    raw.extend_from_slice(&header);
    raw.extend_from_slice(&ciphertext);
    raw.extend_from_slice(&gcm_tag);
    let env_mac = compute_envelope_mac(&raw);
    raw.extend_from_slice(&env_mac);
    Ok(base64url_encode(&raw))
}

struct VerifiedEnvelope {
    protection_type: u32,
    header: [u8; HEADER_LEN],
    salt: [u8; 16],
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
    gcm_tag: [u8; GCM_TAG_LEN],
}

fn parse_and_verify_envelope(encoded: &[u8]) -> Option<VerifiedEnvelope> {
    let raw = base64url_decode(encoded)?;
    if raw.len() < OVERHEAD_BYTES + 2 {
        return None;
    }
    let body_end = raw.len() - ENVELOPE_MAC_LEN;
    let expected_mac = compute_envelope_mac(&raw[..body_end]);
    if !ct_eq(&expected_mac, &raw[body_end..]) {
        return None;
    }
    if &raw[0..4] != MAGIC || raw[4] != VERSION || raw[6] != 0 || raw[7] != 0 {
        return None;
    }
    let protection_type = raw[5] as u32;
    if protection_type != CRED_USER_PROTECTION {
        return None;
    }
    let plain_len = u32::from_le_bytes(raw[8..12].try_into().ok()?) as usize;
    if plain_len == 0
        || plain_len % 2 != 0
        || plain_len > MAX_PLAIN_BYTES
        || raw.len() != OVERHEAD_BYTES + plain_len
    {
        return None;
    }
    let mut header = [0u8; HEADER_LEN];
    header.copy_from_slice(&raw[..HEADER_LEN]);
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&raw[12..28]);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&raw[28..40]);
    let ct_end = HEADER_LEN + plain_len;
    let ciphertext = raw[HEADER_LEN..ct_end].to_vec();
    let mut gcm_tag = [0u8; GCM_TAG_LEN];
    gcm_tag.copy_from_slice(&raw[ct_end..ct_end + GCM_TAG_LEN]);
    Some(VerifiedEnvelope {
        protection_type,
        header,
        salt,
        nonce,
        ciphertext,
        gcm_tag,
    })
}

fn open_envelope(identity: &[u8], encoded: &[u8]) -> Result<Vec<u8>, u32> {
    let env = parse_and_verify_envelope(encoded).ok_or(ERROR_INVALID_DATA)?;
    let mut key = derive_aead_key(env.protection_type as u8, identity, &env.salt);
    let aad = build_aad(&env.header, identity);
    let result = aes_gcm_crypt(
        false,
        &key,
        &env.nonce,
        &aad,
        &env.ciphertext,
        GCM_TAG_LEN,
        Some(&env.gcm_tag),
    );
    zeroize(&mut key);
    let (plain, _) = result.map_err(|_| ERROR_INVALID_DATA)?;
    if plain.len() != env.ciphertext.len() || plain.len() % 2 != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(plain)
}

fn check_disjoint_outputs(ranges: &[(usize, usize)]) -> Result<(), u32> {
    for (i, &(addr, len)) in ranges.iter().enumerate() {
        if addr == 0 || len == 0 {
            continue;
        }
        io::check(addr, len, true)?;
        let end = addr.checked_add(len).ok_or(ERROR_NOACCESS)?;
        for &(other, olen) in &ranges[..i] {
            if other == 0 || olen == 0 {
                continue;
            }
            let oend = other.checked_add(olen).ok_or(ERROR_NOACCESS)?;
            if other < end && addr < oend {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
    }
    Ok(())
}

unsafe fn read_guest_slice(ptr: *const u8, len: usize) -> Result<Vec<u8>, u32> {
    io::check(ptr as usize, len, false)?;
    let mut buf = vec![0u8; len];
    read_guest_io_bytes(ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
    Ok(buf)
}

fn ascii_from_guest_chars(raw: &[u8], wide: bool) -> Option<Vec<u8>> {
    if wide {
        if raw.len() % 2 != 0 {
            return None;
        }
        let mut out = Vec::with_capacity(raw.len() / 2);
        let mut chunks = raw.chunks_exact(2).peekable();
        while let Some(pair) = chunks.next() {
            let u = u16::from_le_bytes([pair[0], pair[1]]);
            if u == 0 {
                // Accept at most one trailing NUL (e.g. caller passed cch including NUL).
                if chunks.peek().is_none() {
                    break;
                }
                return None;
            }
            if u > 0x7f {
                return None;
            }
            out.push(u as u8);
        }
        Some(out)
    } else {
        let mut out = Vec::with_capacity(raw.len());
        let mut iter = raw.iter().copied().peekable();
        while let Some(b) = iter.next() {
            if b == 0 {
                if iter.peek().is_none() {
                    break;
                }
                return None;
            }
            if b > 0x7f {
                return None;
            }
            out.push(b);
        }
        Some(out)
    }
}

unsafe fn protect_impl(
    as_self: BOOL,
    credentials: *const u8,
    cch_credentials: u32,
    out: *mut u8,
    max_chars: *mut u32,
    protection_type: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if credentials.is_null()
        || max_chars.is_null()
        || cch_credentials == 0
        || (cch_credentials as usize) > MAX_CRED_CHARS
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    check_disjoint_outputs(&[
        (max_chars as usize, 4),
        (protection_type as usize, if protection_type.is_null() { 0 } else { 4 }),
    ])?;
    let cap = u32::from_le_bytes(io::read::<4>(max_chars.cast())?);
    if out.is_null() && cap != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let unit = if wide { 2 } else { 1 };
    let input_len = (cch_credentials as usize)
        .checked_mul(unit)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let mut raw_input = read_guest_slice(credentials, input_len)?;
    let identity = caller_identity(as_self)?;

    let mut plain_bytes = if wide {
        raw_input
    } else {
        let units = mb_to_wide(0, MB_ERR_INVALID_CHARS, &raw_input);
        zeroize(&mut raw_input);
        let mut units = units?;
        if units.is_empty() || units.len() > MAX_CRED_CHARS {
            zeroize(&mut units);
            return Err(ERROR_INVALID_PARAMETER);
        }
        let bytes = units.iter().copied().flat_map(u16::to_le_bytes).collect();
        zeroize(&mut units);
        bytes
    };

    let required_chars = protected_string_len(plain_bytes.len()) + 1; // include NUL terminator
    if out.is_null() || (cap as usize) < required_chars {
        zeroize(&mut plain_bytes);
        io::write(max_chars.cast(), &(required_chars as u32).to_le_bytes())?;
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }

    let out_byte_len = required_chars
        .checked_mul(unit)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let check_res = check_disjoint_outputs(&[
        (out as usize, out_byte_len),
        (max_chars as usize, 4),
        (protection_type as usize, if protection_type.is_null() { 0 } else { 4 }),
    ]);
    if let Err(e) = check_res {
        zeroize(&mut plain_bytes);
        return Err(e);
    }

    let encoded = seal_envelope(&identity, &plain_bytes);
    zeroize(&mut plain_bytes);
    let encoded = encoded?;
    debug_assert_eq!(encoded.len() + 1, required_chars);

    let out_bytes: Vec<u8> = if wide {
        encoded
            .into_iter()
            .chain(std::iter::once(0u8))
            .flat_map(|b| (b as u16).to_le_bytes())
            .collect()
    } else {
        let mut v = encoded;
        v.push(0);
        v
    };

    io::write(out, &out_bytes)?;
    io::write(max_chars.cast(), &(required_chars as u32).to_le_bytes())?;
    if !protection_type.is_null() {
        io::write(protection_type.cast(), &CRED_USER_PROTECTION.to_le_bytes())?;
    }
    Ok(())
}

unsafe fn unprotect_impl(
    as_self: BOOL,
    protected: *const u8,
    cch_credentials: u32,
    out: *mut u8,
    max_chars: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if protected.is_null()
        || max_chars.is_null()
        || cch_credentials == 0
        || (cch_credentials as usize) > MAX_PROTECTED_CHARS
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::output(max_chars)?;
    let cap = u32::from_le_bytes(io::read::<4>(max_chars.cast())?);
    if out.is_null() && cap != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let unit = if wide { 2 } else { 1 };
    let input_len = (cch_credentials as usize)
        .checked_mul(unit)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let raw_input = read_guest_slice(protected, input_len)?;
    let identity = caller_identity(as_self)?;

    let ascii = ascii_from_guest_chars(&raw_input, wide).ok_or(ERROR_INVALID_DATA)?;
    let mut plain_utf16_bytes = open_envelope(&identity, &ascii)?;

    let (mut out_bytes, required_chars) = if wide {
        let chars = plain_utf16_bytes.len() / 2;
        (plain_utf16_bytes, chars)
    } else {
        let mut units: Vec<u16> = plain_utf16_bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        zeroize(&mut plain_utf16_bytes);
        let converted = wide_to_mb(0, 0, &units, None);
        zeroize(&mut units);
        let (ansi, lossy) = converted?;
        if lossy {
            let mut ansi = ansi;
            zeroize(&mut ansi);
            return Err(ERROR_NO_UNICODE_TRANSLATION);
        }
        let chars = ansi.len();
        (ansi, chars)
    };

    if out.is_null() || (cap as usize) < required_chars {
        zeroize(&mut out_bytes);
        io::write(max_chars.cast(), &(required_chars as u32).to_le_bytes())?;
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }

    let check_res = check_disjoint_outputs(&[
        (out as usize, out_bytes.len()),
        (max_chars as usize, 4),
    ]);
    if let Err(e) = check_res {
        zeroize(&mut out_bytes);
        return Err(e);
    }

    let write_res = io::write(out, &out_bytes);
    zeroize(&mut out_bytes);
    write_res?;
    io::write(max_chars.cast(), &(required_chars as u32).to_le_bytes())?;
    Ok(())
}

unsafe fn is_protected_impl(
    protected: *const u8,
    protection_type: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if protected.is_null() || protection_type.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::output(protection_type)?;
    let raw = if wide {
        read_terminated_bytes::<2>(protected as usize, MAX_PROTECTED_CHARS)
    } else {
        read_terminated_bytes::<1>(protected as usize, MAX_PROTECTED_CHARS)
    };
    let kind = match raw {
        Ok(bytes) => match ascii_from_guest_chars(&bytes, wide)
            .and_then(|ascii| parse_and_verify_envelope(&ascii))
        {
            Some(env) => env.protection_type,
            None => CRED_UNPROTECTED,
        },
        // Readable string exceeding maximum protected length cannot be protected.
        Err(ERROR_INSUFFICIENT_BUFFER) => CRED_UNPROTECTED,
        Err(e) => return Err(e),
    };
    io::write(protection_type.cast(), &kind.to_le_bytes())
}

pub unsafe extern "win64" fn CredProtectA(
    as_self: BOOL,
    credentials: LPCSTR,
    cch_credentials: u32,
    protected_credentials: LPSTR,
    max_chars: *mut u32,
    protection_type: *mut u32,
) -> BOOL {
    io::boolean(protect_impl(
        as_self,
        credentials,
        cch_credentials,
        protected_credentials,
        max_chars,
        protection_type,
        false,
    ))
}

pub unsafe extern "win64" fn CredProtectW(
    as_self: BOOL,
    credentials: LPCWSTR,
    cch_credentials: u32,
    protected_credentials: LPWSTR,
    max_chars: *mut u32,
    protection_type: *mut u32,
) -> BOOL {
    io::boolean(protect_impl(
        as_self,
        credentials.cast(),
        cch_credentials,
        protected_credentials.cast(),
        max_chars,
        protection_type,
        true,
    ))
}

pub unsafe extern "win64" fn CredUnprotectA(
    as_self: BOOL,
    protected_credentials: LPCSTR,
    cch_credentials: u32,
    credentials: LPSTR,
    max_chars: *mut u32,
) -> BOOL {
    io::boolean(unprotect_impl(
        as_self,
        protected_credentials,
        cch_credentials,
        credentials,
        max_chars,
        false,
    ))
}

pub unsafe extern "win64" fn CredUnprotectW(
    as_self: BOOL,
    protected_credentials: LPCWSTR,
    cch_credentials: u32,
    credentials: LPWSTR,
    max_chars: *mut u32,
) -> BOOL {
    io::boolean(unprotect_impl(
        as_self,
        protected_credentials.cast(),
        cch_credentials,
        credentials.cast(),
        max_chars,
        true,
    ))
}

pub unsafe extern "win64" fn CredIsProtectedA(
    protected_credentials: LPCSTR,
    protection_type: *mut u32,
) -> BOOL {
    io::boolean(is_protected_impl(protected_credentials, protection_type, false))
}

pub unsafe extern "win64" fn CredIsProtectedW(
    protected_credentials: LPCWSTR,
    protection_type: *mut u32,
) -> BOOL {
    io::boolean(is_protected_impl(
        protected_credentials.cast(),
        protection_type,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        build_sid, set_current_thread_impersonation_token, token_state::State, TokenObj,
        NEXT_LUID, SE_GROUP_INTEGRITY, SE_GROUP_INTEGRITY_ENABLED,
    };
    use crate::teb::last_error;
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};
    use std::sync::{atomic::Ordering, Arc, Mutex};

    struct ImpersonationGuard;
    impl Drop for ImpersonationGuard {
        fn drop(&mut self) {
            set_current_thread_impersonation_token(None);
        }
    }

    fn install_impersonation(
        imp_level: u32,
        auth_id: u64,
        anonymous: bool,
        state: State,
    ) -> ImpersonationGuard {
        let tok = Arc::new(TokenObj {
            token_type: TOKEN_IMPERSONATION,
            imp_level,
            access: 0x000f_01ff,
            token_id: NEXT_LUID.fetch_add(1, Ordering::Relaxed),
            auth_id,
            state: Arc::new(Mutex::new(state)),
            anonymous,
        });
        set_current_thread_impersonation_token(Some(tok));
        ImpersonationGuard
    }

    #[test]
    fn wide_and_ansi_roundtrip_sizes_and_random_nonces() {
        unsafe {
            let plain: Vec<u16> = "Secret-\u{2603}-42".encode_utf16().collect();
            let mut need = 0u32;
            let mut kind = 99u32;
            assert_eq!(
                CredProtectW(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut need, &mut kind),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(need > plain.len() as u32);
            assert_eq!(kind, 99);

            // Too-small buffer leaves contents untouched and reports required length.
            let mut small = vec![0x5a5au16; need as usize];
            let mut small_cap = need - 1;
            assert_eq!(
                CredProtectW(FALSE, plain.as_ptr(), plain.len() as u32, small.as_mut_ptr(), &mut small_cap, &mut kind),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(small_cap, need);
            assert!(small.iter().all(|&u| u == 0x5a5a));

            let mut enc1 = vec![0u16; need as usize];
            let mut cap1 = need;
            assert_eq!(
                CredProtectW(FALSE, plain.as_ptr(), plain.len() as u32, enc1.as_mut_ptr(), &mut cap1, &mut kind),
                TRUE
            );
            assert_eq!(cap1, need);
            assert_eq!(kind, CRED_USER_PROTECTION);
            assert_eq!(*enc1.last().unwrap(), 0);

            let mut enc2 = vec![0u16; need as usize];
            let mut cap2 = need;
            assert_eq!(
                CredProtectW(FALSE, plain.as_ptr(), plain.len() as u32, enc2.as_mut_ptr(), &mut cap2, null_mut()),
                TRUE
            );
            assert_ne!(enc1, enc2, "fresh random salt/nonce must produce distinct envelopes");

            let mut check = 0u32;
            assert_eq!(CredIsProtectedW(enc1.as_ptr(), &mut check), TRUE);
            assert_eq!(check, CRED_USER_PROTECTION);

            // Both cch including NUL and excluding NUL must unprotect.
            for &cch in &[need, need - 1] {
                let mut out_need = 0u32;
                assert_eq!(CredUnprotectW(FALSE, enc1.as_ptr(), cch, null_mut(), &mut out_need), FALSE);
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(out_need, plain.len() as u32);

                let mut out = vec![0u16; out_need as usize];
                assert_eq!(CredUnprotectW(FALSE, enc1.as_ptr(), cch, out.as_mut_ptr(), &mut out_need), TRUE);
                assert_eq!(out_need, plain.len() as u32);
                assert_eq!(out, plain);
            }

            // The guest ACP is UTF-8. A valid snowman takes three bytes.
            let enc_ascii: Vec<u8> = enc1.iter().map(|&u| u as u8).collect();
            let mut a_need = 0u32;
            assert_eq!(
                CredUnprotectA(FALSE, enc_ascii.as_ptr(), enc_ascii.len() as u32, null_mut(), &mut a_need),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut utf8 = vec![0u8; a_need as usize];
            assert_eq!(
                CredUnprotectA(FALSE, enc_ascii.as_ptr(), enc_ascii.len() as u32, utf8.as_mut_ptr(), &mut a_need),
                TRUE
            );
            assert_eq!(utf8, "Secret-\u{2603}-42".as_bytes());
            let invalid = [0xd800u16];
            let mut invalid_cap = need;
            assert_eq!(
                CredProtectW(FALSE, invalid.as_ptr(), 1, enc2.as_mut_ptr(), &mut invalid_cap, null_mut()),
                TRUE
            );
            let invalid_ascii: Vec<u8> = enc2[..invalid_cap as usize].iter().map(|&u| u as u8).collect();
            a_need = 0;
            assert_eq!(
                CredUnprotectA(FALSE, invalid_ascii.as_ptr(), invalid_cap, null_mut(), &mut a_need),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NO_UNICODE_TRANSLATION);

            // ANSI round-trip + cross-encoding A -> W.
            let ansi_plain = b"Ansi-Secret-99";
            let mut a_cap = 0u32;
            assert_eq!(
                CredProtectA(FALSE, ansi_plain.as_ptr(), ansi_plain.len() as u32, null_mut(), &mut a_cap, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut a_enc = vec![0u8; a_cap as usize];
            assert_eq!(
                CredProtectA(FALSE, ansi_plain.as_ptr(), ansi_plain.len() as u32, a_enc.as_mut_ptr(), &mut a_cap, &mut kind),
                TRUE
            );
            assert_eq!(kind, CRED_USER_PROTECTION);
            assert_eq!(CredIsProtectedA(a_enc.as_ptr(), &mut check), TRUE);
            assert_eq!(check, CRED_USER_PROTECTION);

            let mut a_out = vec![0u8; ansi_plain.len()];
            let mut a_out_cch = a_out.len() as u32;
            assert_eq!(
                CredUnprotectA(FALSE, a_enc.as_ptr(), a_cap, a_out.as_mut_ptr(), &mut a_out_cch),
                TRUE
            );
            assert_eq!(a_out_cch as usize, ansi_plain.len());
            assert_eq!(a_out.as_slice(), ansi_plain);

            let w_from_a: Vec<u16> = a_enc.iter().map(|&b| b as u16).collect();
            let mut w_out = vec![0u16; ansi_plain.len()];
            let mut w_out_cch = w_out.len() as u32;
            assert_eq!(
                CredUnprotectW(FALSE, w_from_a.as_ptr(), a_cap - 1, w_out.as_mut_ptr(), &mut w_out_cch),
                TRUE
            );
            let expected_w: Vec<u16> = "Ansi-Secret-99".encode_utf16().collect();
            assert_eq!(w_out, expected_w);
        }
    }

    #[test]
    fn unaligned_buffers_and_guard_bytes() {
        unsafe {
            let mut src_raw = [0xaa_u8; 1 + 12];
            for (i, u) in "UnAl1g".encode_utf16().enumerate() {
                src_raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut meta = [0xbb_u8; 16];
            meta[1..5].copy_from_slice(&0u32.to_le_bytes());
            let max_ptr = meta.as_mut_ptr().add(1).cast::<u32>();
            let kind_ptr = meta.as_mut_ptr().add(7).cast::<u32>();

            assert_eq!(
                CredProtectW(FALSE, src_raw.as_ptr().add(1).cast(), 6, null_mut(), max_ptr, kind_ptr),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let need = u32::from_le_bytes(meta[1..5].try_into().unwrap()) as usize;

            let mut enc_raw = vec![0xcc_u8; 1 + need * 2 + 1];
            assert_eq!(
                CredProtectW(
                    FALSE,
                    src_raw.as_ptr().add(1).cast(),
                    6,
                    enc_raw.as_mut_ptr().add(1).cast(),
                    max_ptr,
                    kind_ptr,
                ),
                TRUE
            );
            assert_eq!((enc_raw[0], *enc_raw.last().unwrap()), (0xcc, 0xcc));
            assert_eq!(u32::from_le_bytes(meta[7..11].try_into().unwrap()), CRED_USER_PROTECTION);
            assert_eq!((meta[0], meta[5], meta[6], meta[11]), (0xbb, 0xbb, 0xbb, 0xbb));

            let mut is_raw = [0xdd_u8; 6];
            assert_eq!(
                CredIsProtectedW(enc_raw.as_ptr().add(1).cast(), is_raw.as_mut_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!(u32::from_le_bytes(is_raw[1..5].try_into().unwrap()), CRED_USER_PROTECTION);
            assert_eq!((is_raw[0], is_raw[5]), (0xdd, 0xdd));

            let mut dec_raw = [0xee_u8; 1 + 12 + 1];
            meta[1..5].copy_from_slice(&6u32.to_le_bytes());
            let max_ptr = meta.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                CredUnprotectW(
                    FALSE,
                    enc_raw.as_ptr().add(1).cast(),
                    need as u32,
                    dec_raw.as_mut_ptr().add(1).cast(),
                    max_ptr,
                ),
                TRUE
            );
            assert_eq!((dec_raw[0], dec_raw[13]), (0xee, 0xee));
            assert_eq!(&dec_raw[1..13], &src_raw[1..13]);
        }
    }

    #[test]
    fn rejects_tampering_unknown_formats_and_bad_args() {
        unsafe {
            let plain = b"tamper-check";
            let mut cap = 0u32;
            assert_eq!(
                CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut cap, null_mut()),
                FALSE
            );
            let mut enc = vec![0u8; cap as usize];
            assert_eq!(
                CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, enc.as_mut_ptr(), &mut cap, null_mut()),
                TRUE
            );

            // Flip a character inside the Base64url payload.
            let mut tampered = enc.clone();
            let pos = PREFIX.len() + 10;
            tampered[pos] = if tampered[pos] == b'A' { b'B' } else { b'A' };
            let mut out = [0u8; 32];
            let mut out_cap = out.len() as u32;
            assert_eq!(
                CredUnprotectA(FALSE, tampered.as_ptr(), cap, out.as_mut_ptr(), &mut out_cap),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            let mut kind = 99u32;
            assert_eq!(CredIsProtectedA(tampered.as_ptr(), &mut kind), TRUE);
            assert_eq!(kind, CRED_UNPROTECTED);

            // Truncated, extended, foreign, and empty formats.
            let bad_cases: [&[u8]; 5] = [
                b"",
                b"plain-text",
                b"@@BBEQAAAAAAAAAAAAAAAAAAAAAAAA",
                b"$PFCP2$AAAA",
                &enc[..cap as usize - 3],
            ];
            for bad in bad_cases {
                let mut z = bad.to_vec();
                z.push(0);
                kind = 99;
                assert_eq!(CredIsProtectedA(z.as_ptr(), &mut kind), TRUE);
                assert_eq!(kind, CRED_UNPROTECTED);
                if !bad.is_empty() {
                    out_cap = out.len() as u32;
                    assert_eq!(
                        CredUnprotectA(FALSE, bad.as_ptr(), bad.len() as u32, out.as_mut_ptr(), &mut out_cap),
                        FALSE
                    );
                    assert_eq!(last_error(), ERROR_INVALID_DATA);
                }
            }

            // Invalid arguments & overlapping output pointers.
            let mut c = 0u32;
            assert_eq!(CredProtectA(FALSE, null(), 4, null_mut(), &mut c, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CredProtectA(FALSE, plain.as_ptr(), 0, null_mut(), &mut c, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CredProtectA(FALSE, plain.as_ptr(), 4, null_mut(), null_mut(), null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            c = 10;
            assert_eq!(CredProtectA(FALSE, plain.as_ptr(), 4, null_mut(), &mut c, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            c = 0;
            let c_ptr = &mut c as *mut u32;
            assert_eq!(CredProtectA(FALSE, plain.as_ptr(), 4, null_mut(), c_ptr, c_ptr), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CredIsProtectedA(null(), &mut kind), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CredIsProtectedA(b"x\0".as_ptr(), null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn enforces_token_restrictions_and_identity_binding() {
        unsafe {
            let plain = b"identity-secret";
            let mut cap = 0u32;
            assert_eq!(
                CredProtectA(TRUE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut cap, null_mut()),
                FALSE
            );
            let mut proc_enc = vec![0u8; cap as usize];
            assert_eq!(
                CredProtectA(TRUE, plain.as_ptr(), plain.len() as u32, proc_enc.as_mut_ptr(), &mut cap, null_mut()),
                TRUE
            );

            // Identification-level impersonation fails for fAsSelf=FALSE, succeeds for fAsSelf=TRUE.
            {
                let _g = install_impersonation(1, 0x3e7, false, State::process());
                let mut c = 0u32;
                assert_eq!(CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut c, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_BAD_IMPERSONATION_LEVEL);
                assert_eq!(CredUnprotectA(FALSE, proc_enc.as_ptr(), cap, null_mut(), &mut c), FALSE);
                assert_eq!(last_error(), ERROR_BAD_IMPERSONATION_LEVEL);

                let mut out = [0u8; 32];
                let mut out_c = out.len() as u32;
                assert_eq!(CredUnprotectA(TRUE, proc_enc.as_ptr(), cap, out.as_mut_ptr(), &mut out_c), TRUE);
                assert_eq!(&out[..out_c as usize], plain);
            }

            // Anonymous, Safer-constrained, deny-only user, restricted-without-user, low integrity.
            {
                let _g = install_impersonation(SECURITY_IMPERSONATION, 0x3e6, true, State::process());
                let mut c = 0u32;
                assert_eq!(CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut c, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            }
            {
                let mut st = State::process();
                st.software_level = Some(SAFER_CONSTRAINED);
                let _g = install_impersonation(SECURITY_IMPERSONATION, 0x3e7, false, st);
                let mut c = 0u32;
                assert_eq!(CredUnprotectA(FALSE, proc_enc.as_ptr(), cap, null_mut(), &mut c), FALSE);
                assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            }
            {
                let mut st = State::process();
                st.user_attrs = SE_GROUP_USE_FOR_DENY_ONLY;
                let _g = install_impersonation(SECURITY_IMPERSONATION, 0x3e7, false, st);
                let mut c = 0u32;
                assert_eq!(CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut c, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            }
            {
                let mut st = State::process();
                st.restricted = vec![(build_sid(5, &[12]), 7)];
                let _g = install_impersonation(SECURITY_IMPERSONATION, 0x3e7, false, st);
                let mut c = 0u32;
                assert_eq!(CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut c, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            }
            {
                let mut st = State::process();
                for (sid, flags) in &mut st.groups {
                    if *flags & SE_GROUP_INTEGRITY != 0 {
                        *sid = build_sid(16, &[0x1000]);
                        *flags = SE_GROUP_INTEGRITY | SE_GROUP_INTEGRITY_ENABLED;
                    }
                }
                let _g = install_impersonation(SECURITY_IMPERSONATION, 0x3e7, false, st);
                let mut c = 0u32;
                assert_eq!(CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut c, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            }

            // Distinct logon session auth_id binds a distinct key: cross-identity unprotect fails.
            {
                let _g = install_impersonation(SECURITY_IMPERSONATION, 0x9999, false, State::process());
                let mut other_cap = 0u32;
                assert_eq!(
                    CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, null_mut(), &mut other_cap, null_mut()),
                    FALSE
                );
                let mut other_enc = vec![0u8; other_cap as usize];
                assert_eq!(
                    CredProtectA(FALSE, plain.as_ptr(), plain.len() as u32, other_enc.as_mut_ptr(), &mut other_cap, null_mut()),
                    TRUE
                );
                let mut out = [0u8; 32];
                let mut out_c = out.len() as u32;
                assert_eq!(
                    CredUnprotectA(FALSE, proc_enc.as_ptr(), cap, out.as_mut_ptr(), &mut out_c),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INVALID_DATA);
                out_c = out.len() as u32;
                assert_eq!(
                    CredUnprotectA(TRUE, other_enc.as_ptr(), other_cap, out.as_mut_ptr(), &mut out_c),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INVALID_DATA);
                out_c = out.len() as u32;
                assert_eq!(
                    CredUnprotectA(FALSE, other_enc.as_ptr(), other_cap, out.as_mut_ptr(), &mut out_c),
                    TRUE
                );
                assert_eq!(&out[..out_c as usize], plain);
            }
        }
    }
}
