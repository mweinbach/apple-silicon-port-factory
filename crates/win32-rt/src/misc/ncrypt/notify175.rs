//! Guest-local `ncrypt.dll` CNG SSL pre-master key generation (`SslGeneratePreMasterKey`).
//!
//! # Corroborated retail Windows x64 ABI & behavior
//! Inspected offline via `reference.py` / `ordinal_symbols.py` + `llvm-objdump -d` against
//! retail x64 `ncrypt.dll` (10.0.10240.16384 `#105`/`#124`, 10.0.19041.662 `#105`/`#135`,
//! 10.0.26100.560 `#107`/`#139`) and `ncryptsslp.dll` (10.0.16299.579, 10.0.26100.1882):
//!
//! - `SslGeneratePreMasterKey` (`ncrypt.dll` 10.0.26100.560 `#139`, RVA `0x19ab0` ->
//!   `ncryptsslp.dll!SPSslGeneratePreMasterKey` RVA `0x14880` -> `TlsEncryptPreMasterKey`
//!   RVA `0x10958`):
//!   `(hSslProvider: NCRYPT_PROV_HANDLE, hPublicKey: NCRYPT_KEY_HANDLE,
//!     phPreMasterKey: *mut NCRYPT_KEY_HANDLE, dwProtocol: u32, dwCipherSuite: u32,
//!     pParameterList: *const NCryptBufferDesc, pbOutput: *mut u8, cbOutput: u32,
//!     pcbResult: *mut u32, dwFlags: u32) -> SECURITY_STATUS`.
//!   1. Validates `hSslProvider` (`NTE_INVALID_HANDLE` `0x80090026`), `phPreMasterKey != NULL`
//!      (`NTE_INVALID_PARAMETER` `0x80090027`), and `dwProtocol` in
//!      `{0x0300..=0x0303, 0xFEFF, 0xFEFD}` (`NTE_NOT_SUPPORTED` `0x80090029`; TLS 1.3 `0x0304`
//!      is rejected).
//!   2. Looks up `(dwProtocol, dwCipherSuite)` and requires RSA key exchange (`kex == 1`,
//!      padding `NCRYPT_PAD_PKCS1_FLAG = 2`; else `NTE_NOT_SUPPORTED`).
//!   3. Validates `pParameterList != NULL` (`NTE_INVALID_PARAMETER`) and
//!      `(dwFlags & !NCRYPT_SSL_CLIENT_FLAG) == 0` (`NTE_BAD_FLAGS` `0x80090009`).
//!   4. Parses `NCryptBufferDesc` (`ulVersion == 0`, `cBuffers <= 64`, `pBuffers != NULL`, every
//!      entry `pvBuffer != NULL && cbBuffer != 0`): requires a 4-byte non-zero
//!      `NCRYPTBUFFER_SSL_HIGHEST_VERSION` (22), validates optional paired 32-byte
//!      `CLIENT_RANDOM` (20) / `SERVER_RANDOM` (21) mutually exclusive with `SESSION_HASH` (25,
//!      length in `{32, 36, 48, 64}`, `dwProtocol >= 0x0301`), and `CLEAR_KEY` (23, `<= 256`).
//!   5. Builds a 48-byte TLS PreMasterSecret (`[highest_version_be_hi, highest_version_be_lo,
//!      46 CSPRNG bytes]`) and encrypts it with `NCryptEncrypt(hPublicKey, pms, 48, NULL,
//!      pbOutput, cbOutput, pcbResult, NCRYPT_PAD_PKCS1_FLAG)`.
//!   6. On success, retains a reference on `hSslProvider`, stores the opaque PreMasterKey
//!      handle (`magic = 'ssl7'` in retail `ncryptsslp.dll`) for later `SslGenerateMasterKey`
//!      and `SslFreeObject` (which zeroes the 48-byte secret and releases the provider ref),
//!      without exposing raw pre-master secret bytes.
//!
//! # Withheld export
//! - `SslChangeNotify` (`ncrypt.dll` 10.0.10240.16384 `#105` RVA `0xa610`, 10.0.19041.662 `#105`
//!   RVA `0xb8d0`, 10.0.26100.560 `#107` RVA `0x19490`): 6-byte failure-only stub
//!   `mov eax, 0x80090029; ret` (`NTE_NOT_SUPPORTED`), explicitly documented by Microsoft Learn
//!   as not implemented and unusable. Withheld as a Wine 12 stub.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    NCryptBuffer, NCryptBufferDesc, NCryptEncrypt, SslDecrementProviderReferenceCount,
    SslIncrementProviderReferenceCount, ERROR_SUCCESS, NCRYPT_PAD_PKCS1_FLAG, NTE_BAD_FLAGS,
    NTE_BUFFER_TOO_SMALL, NTE_INVALID_HANDLE, NTE_INVALID_PARAMETER, NTE_NOT_SUPPORTED,
    NTE_NO_MEMORY, SECURITY_STATUS, STATE,
};
use crate::kernel32::guest::{
    read as guest_read, writable as guest_writable, write as guest_write,
};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{LazyLock, Mutex};

const _: () = {
    assert!(size_of::<NCryptBuffer>() == 16);
    assert!(size_of::<NCryptBufferDesc>() == 16);
    assert!(size_of::<usize>() == 8);
};

// Windows SDK sslprovider.h / ncrypt.h constants
const NCRYPT_SSL_CLIENT_FLAG: u32 = 0x0000_0001;

const NCRYPTBUFFER_VERSION: u32 = 0;
const NCRYPTBUFFER_SSL_CLIENT_RANDOM: u32 = 20;
const NCRYPTBUFFER_SSL_SERVER_RANDOM: u32 = 21;
const NCRYPTBUFFER_SSL_HIGHEST_VERSION: u32 = 22;
const NCRYPTBUFFER_SSL_CLEAR_KEY: u32 = 23;
const NCRYPTBUFFER_SSL_SESSION_HASH: u32 = 25;

// Protocol bitmasks from retail ncryptsslp.dll table (`0x18001fe40`).
const PROTO_SSL3_MASK: u32 = 0x0000_0030; // 0x0300
const PROTO_TLS10_MASK: u32 = 0x0000_00C0; // 0x0301
const PROTO_TLS11_MASK: u32 = 0x0000_0300; // 0x0302
const PROTO_TLS12_MASK: u32 = 0x0000_0C00; // 0x0303
const PROTO_DTLS10_MASK: u32 = 0x0003_0000; // 0xFEFF
const PROTO_DTLS12_MASK: u32 = 0x000C_0000; // 0xFEFD

const MASK_TLS12_DTLS12: u32 = PROTO_TLS12_MASK | PROTO_DTLS12_MASK; // 0x0C0C00
const MASK_TLS10_TO_12_DTLS: u32 =
    PROTO_TLS10_MASK | PROTO_TLS11_MASK | PROTO_TLS12_MASK | PROTO_DTLS10_MASK | PROTO_DTLS12_MASK; // 0x0F0FC0
const MASK_SSL3_TO_12_DTLS: u32 = PROTO_SSL3_MASK | MASK_TLS10_TO_12_DTLS; // 0x0F0FF0

const MAX_PARAM_BUFFERS: u32 = 64;
const MAX_PARAM_BUFFER_BYTES: usize = 4096;
const MAX_RSA_CIPHERTEXT_BYTES: u32 = 4096;
const MAX_PRE_MASTER_KEYS: usize = 4096;
const PRE_MASTER_SECRET_LEN: usize = 48;

struct ZeroingPreMaster([u8; PRE_MASTER_SECRET_LEN]);

impl Drop for ZeroingPreMaster {
    fn drop(&mut self) {
        for b in &mut self.0 {
            unsafe { ptr::write_volatile(b, 0) };
        }
    }
}

struct PreMasterKeyEntry {
    provider: usize,
    protocol: u32,
    suite: u32,
    secret: ZeroingPreMaster,
}

static PRE_MASTER_KEYS: LazyLock<Mutex<HashMap<usize, PreMasterKeyEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct ProviderRefGuard {
    provider: usize,
    armed: bool,
}

impl ProviderRefGuard {
    fn acquire(provider: usize) -> Result<Self, SECURITY_STATUS> {
        let st = SslIncrementProviderReferenceCount(provider);
        if st != ERROR_SUCCESS {
            return Err(st);
        }
        Ok(Self {
            provider,
            armed: true,
        })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ProviderRefGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = SslDecrementProviderReferenceCount(self.provider);
        }
    }
}

fn protocol_mask(protocol: u32) -> Option<u32> {
    match protocol {
        0x0300 => Some(PROTO_SSL3_MASK),
        0x0301 => Some(PROTO_TLS10_MASK),
        0x0302 => Some(PROTO_TLS11_MASK),
        0x0303 => Some(PROTO_TLS12_MASK),
        0xFEFF => Some(PROTO_DTLS10_MASK),
        0xFEFD => Some(PROTO_DTLS12_MASK),
        _ => None,
    }
}

/// RSA key-exchange cipher suites corroborated against retail `ncryptsslp.dll` (`kex == 1`).
fn rsa_suite_protocol_mask(suite: u32) -> Option<u32> {
    match suite {
        // TLS_RSA_WITH_AES_128_GCM_SHA256 / TLS_RSA_WITH_AES_256_GCM_SHA384
        0x009C | 0x009D => Some(MASK_TLS12_DTLS12),
        // TLS_RSA_WITH_AES_128_CBC_SHA256 / TLS_RSA_WITH_AES_256_CBC_SHA256
        0x003C | 0x003D => Some(MASK_TLS12_DTLS12),
        // TLS_RSA_WITH_AES_128_CBC_SHA / TLS_RSA_WITH_AES_256_CBC_SHA
        0x002F | 0x0035 => Some(MASK_TLS10_TO_12_DTLS),
        // TLS_RSA_WITH_3DES_EDE_CBC_SHA
        0x000A => Some(MASK_SSL3_TO_12_DTLS),
        _ => None,
    }
}

fn overlapping_span(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

unsafe fn parse_pre_master_params(
    desc_ptr: *const NCryptBufferDesc,
    protocol: u32,
) -> Result<u16, SECURITY_STATUS> {
    if desc_ptr.is_null() {
        return Err(NTE_INVALID_PARAMETER);
    }
    let desc_bytes = guest_read::<16>(desc_ptr.cast()).map_err(|_| NTE_INVALID_PARAMETER)?;
    let ul_version = u32::from_le_bytes([
        desc_bytes[0],
        desc_bytes[1],
        desc_bytes[2],
        desc_bytes[3],
    ]);
    let c_buffers = u32::from_le_bytes([
        desc_bytes[4],
        desc_bytes[5],
        desc_bytes[6],
        desc_bytes[7],
    ]);
    let p_buffers = usize::from_le_bytes([
        desc_bytes[8],
        desc_bytes[9],
        desc_bytes[10],
        desc_bytes[11],
        desc_bytes[12],
        desc_bytes[13],
        desc_bytes[14],
        desc_bytes[15],
    ]);
    if ul_version != NCRYPTBUFFER_VERSION || c_buffers > MAX_PARAM_BUFFERS || p_buffers == 0 {
        return Err(NTE_INVALID_PARAMETER);
    }
    let count = c_buffers as usize;
    let total_desc_bytes = count
        .checked_mul(size_of::<NCryptBuffer>())
        .ok_or(NTE_INVALID_PARAMETER)?;
    if count > 0 && !guest_io_accessible(p_buffers, total_desc_bytes, false) {
        return Err(NTE_INVALID_PARAMETER);
    }

    let mut has_client_random = false;
    let mut has_server_random = false;
    let mut has_session_hash = false;
    let mut highest_version: u32 = 0;

    for i in 0..count {
        let entry_addr = p_buffers
            .checked_add(i * size_of::<NCryptBuffer>())
            .ok_or(NTE_INVALID_PARAMETER)?;
        let entry_bytes =
            guest_read::<16>(entry_addr as *const u8).map_err(|_| NTE_INVALID_PARAMETER)?;
        let cb_buffer = u32::from_le_bytes([
            entry_bytes[0],
            entry_bytes[1],
            entry_bytes[2],
            entry_bytes[3],
        ]);
        let buffer_type = u32::from_le_bytes([
            entry_bytes[4],
            entry_bytes[5],
            entry_bytes[6],
            entry_bytes[7],
        ]);
        let pv_buffer = usize::from_le_bytes([
            entry_bytes[8],
            entry_bytes[9],
            entry_bytes[10],
            entry_bytes[11],
            entry_bytes[12],
            entry_bytes[13],
            entry_bytes[14],
            entry_bytes[15],
        ]);

        let len = cb_buffer as usize;
        if pv_buffer == 0 || len == 0 || len > MAX_PARAM_BUFFER_BYTES {
            return Err(NTE_INVALID_PARAMETER);
        }
        if !guest_io_accessible(pv_buffer, len, false) {
            return Err(NTE_INVALID_PARAMETER);
        }

        match buffer_type {
            NCRYPTBUFFER_SSL_CLIENT_RANDOM => {
                if has_session_hash || len != 32 {
                    return Err(NTE_INVALID_PARAMETER);
                }
                has_client_random = true;
            }
            NCRYPTBUFFER_SSL_SERVER_RANDOM => {
                if has_session_hash || len != 32 {
                    return Err(NTE_INVALID_PARAMETER);
                }
                has_server_random = true;
            }
            NCRYPTBUFFER_SSL_HIGHEST_VERSION => {
                if len == 4 {
                    let mut ver_bytes = [0u8; 4];
                    read_guest_io_bytes(pv_buffer as *const u8, &mut ver_bytes)
                        .map_err(|_| NTE_INVALID_PARAMETER)?;
                    highest_version = u32::from_le_bytes(ver_bytes);
                }
            }
            NCRYPTBUFFER_SSL_CLEAR_KEY => {
                if len > 256 {
                    return Err(NTE_INVALID_PARAMETER);
                }
            }
            NCRYPTBUFFER_SSL_SESSION_HASH => {
                if has_client_random
                    || has_server_random
                    || protocol < 0x0301
                    || !matches!(len, 32 | 36 | 48 | 64)
                {
                    return Err(NTE_INVALID_PARAMETER);
                }
                has_session_hash = true;
            }
            _ => {}
        }
    }

    if has_client_random != has_server_random {
        return Err(NTE_INVALID_PARAMETER);
    }
    if highest_version == 0 || highest_version > 0xFFFF {
        return Err(NTE_INVALID_PARAMETER);
    }
    Ok(highest_version as u16)
}

/// Releases a pre-master key handle created by `SslGeneratePreMasterKey`, zeroing its secret
/// material and dropping its provider reference. Called from `ssl::SslFreeObject`.
pub(super) fn free_pre_master_key(handle: usize) -> bool {
    let removed = {
        let mut keys = defer_lock(&PRE_MASTER_KEYS);
        keys.remove(&handle)
    };
    if let Some(entry) = removed {
        let provider = entry.provider;
        drop(entry);
        let _ = SslDecrementProviderReferenceCount(provider);
        true
    } else {
        false
    }
}

/// Looks up a live pre-master key handle for `ssl::SslGenerateMasterKey` RSA key exchange.
/// Returns `None` if `handle` is not a pre-master key handle; returns `Some(Err(..))` when
/// `handle` is a pre-master key whose provider, cipher suite, or role flags do not match.
pub(super) fn lookup_pre_master_secret(
    provider: usize,
    handle: usize,
    protocol: u32,
    suite: u32,
    is_server: bool,
) -> Option<Result<Vec<u8>, SECURITY_STATUS>> {
    if handle == 0 {
        return None;
    }
    let keys = defer_lock(&PRE_MASTER_KEYS);
    let entry = keys.get(&handle)?;
    if entry.provider != provider || entry.protocol != protocol || entry.suite != suite {
        return Some(Err(NTE_INVALID_HANDLE));
    }
    if is_server {
        return Some(Err(NTE_NOT_SUPPORTED));
    }
    Some(Ok(entry.secret.0.to_vec()))
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn SslGeneratePreMasterKey(
    h_ssl_provider: usize,
    h_public_key: usize,
    ph_pre_master_key: *mut usize,
    dw_protocol: u32,
    dw_cipher_suite: u32,
    p_parameter_list: *const NCryptBufferDesc,
    pb_output: *mut u8,
    cb_output: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    // 1. Validate SChannel provider handle (retains a ref until committed or rolled back).
    let mut prov_guard = match ProviderRefGuard::acquire(h_ssl_provider) {
        Ok(g) => g,
        Err(st) => return st,
    };

    // 2. Validate output handle pointer is non-NULL and writable.
    if ph_pre_master_key.is_null() || !guest_writable(ph_pre_master_key, size_of::<usize>()) {
        return NTE_INVALID_PARAMETER;
    }

    // 3. Validate protocol and RSA key-exchange cipher suite compatibility.
    let Some(proto_bit) = protocol_mask(dw_protocol) else {
        return NTE_NOT_SUPPORTED;
    };
    let Some(suite_mask) = rsa_suite_protocol_mask(dw_cipher_suite) else {
        return NTE_NOT_SUPPORTED;
    };
    if (suite_mask & proto_bit) == 0 {
        return NTE_NOT_SUPPORTED;
    }

    // 4. Validate parameter list presence and flags (only 0 or NCRYPT_SSL_CLIENT_FLAG).
    if p_parameter_list.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_SSL_CLIENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }

    // 5. Parse NCryptBufferDesc and extract mandatory NCRYPTBUFFER_SSL_HIGHEST_VERSION.
    let highest_version = match parse_pre_master_params(p_parameter_list, dw_protocol) {
        Ok(v) => v,
        Err(st) => return st,
    };

    // 6. Validate pcbResult and pbOutput guest memory & non-overlap.
    if pcb_result.is_null()
        || !guest_writable(pcb_result, size_of::<u32>())
        || overlapping_span(
            ph_pre_master_key as usize,
            size_of::<usize>(),
            pcb_result as usize,
            size_of::<u32>(),
        )
    {
        return NTE_INVALID_PARAMETER;
    }
    if !pb_output.is_null() && cb_output > 0 {
        let out_len = cb_output as usize;
        if !guest_writable(pb_output, out_len)
            || overlapping_span(
                pb_output as usize,
                out_len,
                ph_pre_master_key as usize,
                size_of::<usize>(),
            )
            || overlapping_span(
                pb_output as usize,
                out_len,
                pcb_result as usize,
                size_of::<u32>(),
            )
        {
            return NTE_INVALID_PARAMETER;
        }
    }

    // 7. Build 48-byte TLS PreMasterSecret: big-endian highest_version || 46 CSPRNG bytes.
    let mut pms = ZeroingPreMaster([0u8; PRE_MASTER_SECRET_LEN]);
    pms.0[0..2].copy_from_slice(&highest_version.to_be_bytes());
    libc::arc4random_buf(
        pms.0.as_mut_ptr().add(2).cast::<c_void>(),
        PRE_MASTER_SECRET_LEN - 2,
    );

    // 8. Query required RSA PKCS#1 v1.5 ciphertext length via NCryptEncrypt (validates hPublicKey).
    let mut need: u32 = 0;
    let st_sz = NCryptEncrypt(
        h_public_key,
        pms.0.as_ptr(),
        PRE_MASTER_SECRET_LEN as u32,
        ptr::null_mut(),
        ptr::null_mut(),
        0,
        &mut need,
        NCRYPT_PAD_PKCS1_FLAG,
    );
    if st_sz != ERROR_SUCCESS {
        return st_sz;
    }
    if need == 0 || need > MAX_RSA_CIPHERTEXT_BYTES {
        return NTE_INVALID_PARAMETER;
    }

    // 9. Perform RSA PKCS#1 v1.5 encryption when pbOutput is provided.
    let ciphertext = if pb_output.is_null() {
        None
    } else {
        if cb_output < need {
            if guest_write(pcb_result, &need.to_le_bytes()).is_err() {
                return NTE_INVALID_PARAMETER;
            }
            return NTE_BUFFER_TOO_SMALL;
        }
        let mut ct = vec![0u8; need as usize];
        let mut written: u32 = 0;
        let st_enc = NCryptEncrypt(
            h_public_key,
            pms.0.as_ptr(),
            PRE_MASTER_SECRET_LEN as u32,
            ptr::null_mut(),
            ct.as_mut_ptr(),
            need,
            &mut written,
            NCRYPT_PAD_PKCS1_FLAG,
        );
        if st_enc != ERROR_SUCCESS {
            return st_enc;
        }
        if written != need {
            return NTE_INVALID_PARAMETER;
        }
        ct.truncate(written as usize);
        Some(ct)
    };

    // 10. Allocate opaque PreMasterKey handle in NCrypt handle namespace and store secret.
    let handle = defer_lock(&STATE).alloc_handle();
    // Reserve before copyout. Neither a racing free nor a key derivation
    // may see this handle before the last write commits.
    let mut keys = defer_lock(&PRE_MASTER_KEYS);
    if keys.len() >= MAX_PRE_MASTER_KEYS || keys.try_reserve(1).is_err() {
        return NTE_NO_MEMORY;
    }

    // 11. Commit outputs to validated guest memory.
    let result_len = ciphertext.as_ref().map_or(need, |ct| ct.len() as u32);
    if let Some(ref ct) = ciphertext {
        if guest_write(pb_output, ct).is_err() {
            return NTE_INVALID_PARAMETER;
        }
    }
    if guest_write(pcb_result, &result_len.to_le_bytes()).is_err()
        || guest_write(ph_pre_master_key, &handle.to_le_bytes()).is_err()
    {
        return NTE_INVALID_PARAMETER;
    }

    // Provider reference is now owned by the live PreMasterKey entry.
    keys.insert(handle, PreMasterKeyEntry {
        provider: h_ssl_provider,
        protocol: dw_protocol,
        suite: dw_cipher_suite,
        secret: pms,
    });
    prov_guard.disarm();
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree};
    use crate::misc::crypt32::{CertCreateSelfSignCertificate, CertFreeCertificateContext};
    use crate::misc::ncrypt::{
        NCryptCreatePersistedKey, NCryptDecrypt, NCryptExportKey, NCryptFinalizeKey,
        NCryptFreeObject, NCryptImportKey, NCryptOpenStorageProvider, SslComputeFinishedHash,
        SslCreateHandshakeHash, SslDecryptPacket, SslEncryptPacket, SslExportKey, SslFreeObject,
        SslGenerateMasterKey, SslGenerateSessionKeys, SslGetKeyProperty, SslHashHandshake,
        SslImportMasterKey, SslOpenPrivateKey, SslOpenProvider, NTE_BAD_DATA, NTE_BAD_KEY_STATE,
    };
    use crate::misc::wintrust::{CryptAlgId, CryptDataBlob};
    use crate::strings::to_wide_z as w;
    use crate::types::TRUE;

    const NCRYPT_SSL_SERVER_FLAG: u32 = 0x0000_0002;
    const CT_APPLICATIONDATA: usize = 23;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;

    unsafe fn make_rsa_pair(ksp: usize) -> (usize, usize) {
        let mut priv_k = 0usize;
        assert_eq!(
            NCryptCreatePersistedKey(ksp, &mut priv_k, w("RSA").as_ptr(), ptr::null(), 0, 0),
            ERROR_SUCCESS
        );
        assert_eq!(
            crate::misc::ncrypt::NCryptSetProperty(
                priv_k, w("Length").as_ptr(), 2048u32.to_le_bytes().as_ptr(), 4, 0,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(NCryptFinalizeKey(priv_k, 0), ERROR_SUCCESS);

        let blob_w = w("RSAPUBLICBLOB");
        let mut pub_len = 0u32;
        assert_eq!(
            NCryptExportKey(
                priv_k,
                0,
                blob_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                0,
                &mut pub_len,
                0
            ),
            ERROR_SUCCESS
        );
        let mut pub_blob = vec![0u8; pub_len as usize];
        assert_eq!(
            NCryptExportKey(
                priv_k,
                0,
                blob_w.as_ptr(),
                ptr::null(),
                pub_blob.as_mut_ptr(),
                pub_len,
                &mut pub_len,
                0
            ),
            ERROR_SUCCESS
        );
        let mut pub_k = 0usize;
        assert_eq!(
            NCryptImportKey(
                ksp,
                0,
                blob_w.as_ptr(),
                ptr::null(),
                &mut pub_k,
                pub_blob.as_ptr(),
                pub_len,
                0
            ),
            ERROR_SUCCESS
        );
        (priv_k, pub_k)
    }

    #[test]
    fn premaster_rsa_encrypt_decrypt_randomness_and_tls12_handshake() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(SslOpenProvider(&mut prov, ptr::null(), 0), ERROR_SUCCESS);
            let mut ksp = 0usize;
            assert_eq!(
                NCryptOpenStorageProvider(&mut ksp, ptr::null(), 0),
                ERROR_SUCCESS
            );
            let (rsa_priv, rsa_pub) = make_rsa_pair(ksp);

            // Bind server RSA key to a guest self-signed certificate for SslImportMasterKey.
            let empty_seq = [0x30u8, 0x00];
            let name_blob = CryptDataBlob {
                cb_data: 2,
                pb_data: empty_seq.as_ptr(),
            };
            let null_param = [0x05u8, 0x00];
            let rsa_alg = CryptAlgId {
                psz_obj_id: b"1.2.840.113549.1.1.11\0".as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: 2,
                    pb_data: null_param.as_ptr(),
                },
            };
            let cert = CertCreateSelfSignCertificate(
                rsa_priv,
                (&name_blob as *const CryptDataBlob).cast(),
                0,
                ptr::null(),
                (&rsa_alg as *const CryptAlgId).cast(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            );
            assert!(!cert.is_null());
            let mut ssl_rsa_priv = 0usize;
            assert_eq!(
                SslOpenPrivateKey(prov, &mut ssl_rsa_priv, cert, 0),
                ERROR_SUCCESS
            );
            assert_eq!(CertFreeCertificateContext(cert), TRUE);

            let mut ver: u32 = 0x0303;
            let mut bufs = [NCryptBuffer {
                cb_buffer: 4,
                buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                pv_buffer: (&mut ver as *mut u32).cast(),
            }];
            let desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 1,
                p_buffers: bufs.as_mut_ptr(),
            };

            // 1. Size query (pbOutput == NULL) returns modulus size and valid freeable handle.
            let mut h_query = 0usize;
            let mut need = 0u32;
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_query,
                    0x0303,
                    0x009C,
                    &desc,
                    ptr::null_mut(),
                    0,
                    &mut need,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_ne!(h_query, 0);
            assert_eq!(need, 256);
            assert_eq!(SslFreeObject(h_query, 0), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(h_query, 0), NTE_INVALID_HANDLE);

            // 2. Buffer too small writes required size without touching output or handle.
            let mut small = [0xA5u8; 64];
            let mut h_small = 0x1122_3344usize;
            let mut small_need = 0u32;
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_small,
                    0x0303,
                    0x009C,
                    &desc,
                    small.as_mut_ptr(),
                    small.len() as u32,
                    &mut small_need,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_BUFFER_TOO_SMALL
            );
            assert_eq!(small_need, 256);
            assert_eq!(h_small, 0x1122_3344);
            assert!(small.iter().all(|&b| b == 0xA5));

            // 3. Generate two PreMasterKeys; verify real RSA PKCS#1 decrypt + CSPRNG entropy.
            let mut h_pms1 = 0usize;
            let mut ct1 = vec![0u8; need as usize];
            let mut ct1_len = 0u32;
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms1,
                    0x0303,
                    0x009C,
                    &desc,
                    ct1.as_mut_ptr(),
                    ct1.len() as u32,
                    &mut ct1_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_ne!(h_pms1, 0);
            assert_eq!(ct1_len, 256);

            let mut h_pms2 = 0usize;
            let mut ct2 = vec![0u8; need as usize];
            let mut ct2_len = 0u32;
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms2,
                    0x0303,
                    0x009C,
                    &desc,
                    ct2.as_mut_ptr(),
                    ct2.len() as u32,
                    &mut ct2_len,
                    0, // dwFlags == 0 is accepted per retail SPSslGeneratePreMasterKey
                ),
                ERROR_SUCCESS
            );
            assert_ne!(h_pms2, 0);
            assert_ne!(h_pms1, h_pms2);
            assert_ne!(ct1, ct2);

            let mut dec1 = [0u8; 256];
            let mut dec1_len = 0u32;
            assert_eq!(
                NCryptDecrypt(
                    rsa_priv,
                    ct1.as_ptr(),
                    ct1_len,
                    ptr::null_mut(),
                    dec1.as_mut_ptr(),
                    dec1.len() as u32,
                    &mut dec1_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(dec1_len, 48);
            assert_eq!(&dec1[0..2], &[0x03, 0x03]);

            let mut dec2 = [0u8; 256];
            let mut dec2_len = 0u32;
            assert_eq!(
                NCryptDecrypt(
                    rsa_priv,
                    ct2.as_ptr(),
                    ct2_len,
                    ptr::null_mut(),
                    dec2.as_mut_ptr(),
                    dec2.len() as u32,
                    &mut dec2_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(dec2_len, 48);
            assert_eq!(&dec2[0..2], &[0x03, 0x03]);
            assert_ne!(&dec1[2..48], &dec2[2..48]);

            // No raw secret disclosure through export or property APIs.
            let mut exp_len = 0u32;
            assert_eq!(
                SslExportKey(
                    prov,
                    h_pms1,
                    w("OpaqueTransport").as_ptr(),
                    ptr::null_mut(),
                    0,
                    &mut exp_len,
                    0,
                ),
                NTE_INVALID_HANDLE
            );
            let mut prop_buf: *mut u8 = ptr::null_mut();
            let mut prop_len = 0u32;
            assert_eq!(
                SslGetKeyProperty(
                    h_pms1,
                    w("Algorithm Name").as_ptr(),
                    &mut prop_buf,
                    &mut prop_len,
                    0,
                ),
                NTE_INVALID_HANDLE
            );

            // 4. End-to-end TLS 1.2 RSA handshake: SslGeneratePreMasterKey ->
            //    SslGenerateMasterKey (client) vs SslImportMasterKey (server) ->
            //    SslComputeFinishedHash + SslGenerateSessionKeys + AEAD packet round-trip.
            let mut cr = [0x11u8; 32];
            let mut sr = [0x22u8; 32];
            let mut kex_bufs = [
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_CLIENT_RANDOM,
                    pv_buffer: cr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_SERVER_RANDOM,
                    pv_buffer: sr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 4,
                    buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                    pv_buffer: (&mut ver as *mut u32).cast(),
                },
            ];
            let kex_desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 3,
                p_buffers: kex_bufs.as_mut_ptr(),
            };

            let mut m_client = 0usize;
            let mut m_server = 0usize;
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    h_pms1,
                    0,
                    &mut m_client,
                    0x0303,
                    0x009C,
                    &kex_desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslImportMasterKey(
                    prov,
                    ssl_rsa_priv,
                    &mut m_server,
                    0x0303,
                    0x009C,
                    &kex_desc,
                    ct1.as_ptr(),
                    ct1_len,
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                ERROR_SUCCESS
            );

            // Tampered ciphertext rejected by server.
            let mut bad_ct = ct1.clone();
            bad_ct[0] ^= 0xFF;
            let mut bad_m = 0usize;
            assert_eq!(
                SslImportMasterKey(
                    prov,
                    ssl_rsa_priv,
                    &mut bad_m,
                    0x0303,
                    0x009C,
                    &kex_desc,
                    bad_ct.as_ptr(),
                    ct1_len,
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                NTE_BAD_DATA
            );

            let mut hh = 0usize;
            assert_eq!(
                SslCreateHandshakeHash(prov, &mut hh, 0x0303, 0x009C, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslHashHandshake(prov, hh, b"premaster-handshake".as_ptr(), 19, 0),
                ERROR_SUCCESS
            );
            let mut fin_c = [0u8; 12];
            let mut fin_s = [0u8; 12];
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    m_client,
                    hh,
                    fin_c.as_mut_ptr(),
                    12,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    m_server,
                    hh,
                    fin_s.as_mut_ptr(),
                    12,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(fin_c, fin_s);

            let mut c_read = 0usize;
            let mut c_write = 0usize;
            let mut s_read = 0usize;
            let mut s_write = 0usize;
            assert_eq!(
                SslGenerateSessionKeys(prov, m_client, &mut c_read, &mut c_write, &kex_desc, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslGenerateSessionKeys(prov, m_server, &mut s_read, &mut s_write, &kex_desc, 0),
                ERROR_SUCCESS
            );
            let msg = b"TLS 1.2 RSA PreMasterKey payload";
            let mut wire = [0u8; 128];
            let mut wire_len = 0u32;
            assert_eq!(
                SslEncryptPacket(
                    prov,
                    c_write,
                    msg.as_ptr(),
                    msg.len() as u32,
                    wire.as_mut_ptr(),
                    wire.len() as u32,
                    &mut wire_len,
                    7,
                    CT_APPLICATIONDATA,
                    0,
                ),
                ERROR_SUCCESS
            );
            let mut pt = [0u8; 128];
            let mut pt_len = 0u32;
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    s_read,
                    wire.as_ptr(),
                    wire_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    7,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&pt[..pt_len as usize], msg);

            // 5. Extended Master Secret (RFC 7627) with SHA-384 suite 0x009D.
            let mut sh48 = [0x5Au8; 48];
            let mut ems_bufs = [
                NCryptBuffer {
                    cb_buffer: 48,
                    buffer_type: NCRYPTBUFFER_SSL_SESSION_HASH,
                    pv_buffer: sh48.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 4,
                    buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                    pv_buffer: (&mut ver as *mut u32).cast(),
                },
            ];
            let ems_desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 2,
                p_buffers: ems_bufs.as_mut_ptr(),
            };
            let mut h_ems_pms = 0usize;
            let mut ct_ems = vec![0u8; 256];
            let mut ct_ems_len = 0u32;
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_ems_pms,
                    0x0303,
                    0x009D,
                    &ems_desc,
                    ct_ems.as_mut_ptr(),
                    ct_ems.len() as u32,
                    &mut ct_ems_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            let mut ems_c = 0usize;
            let mut ems_s = 0usize;
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    h_ems_pms,
                    0,
                    &mut ems_c,
                    0x0303,
                    0x009D,
                    &ems_desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslImportMasterKey(
                    prov,
                    ssl_rsa_priv,
                    &mut ems_s,
                    0x0303,
                    0x009D,
                    &ems_desc,
                    ct_ems.as_ptr(),
                    ct_ems_len,
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                ERROR_SUCCESS
            );
            let mut hh384 = 0usize;
            assert_eq!(
                SslCreateHandshakeHash(prov, &mut hh384, 0x0303, 0x009D, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslHashHandshake(prov, hh384, b"ems-384".as_ptr(), 7, 0),
                ERROR_SUCCESS
            );
            let mut efc = [0u8; 12];
            let mut efs = [0u8; 12];
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    ems_c,
                    hh384,
                    efc.as_mut_ptr(),
                    12,
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    ems_s,
                    hh384,
                    efs.as_mut_ptr(),
                    12,
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(efc, efs);

            // Cross-provider / wrong-suite / server-flag rejection on h_pms1.
            let mut other = 0usize;
            assert_eq!(SslOpenProvider(&mut other, ptr::null(), 0), ERROR_SUCCESS);
            let mut reject_m = 0usize;
            assert_eq!(
                SslGenerateMasterKey(
                    other,
                    h_pms1,
                    0,
                    &mut reject_m,
                    0x0303,
                    0x009C,
                    &kex_desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    h_pms1,
                    0,
                    &mut reject_m,
                    0x0303,
                    0xC02F,
                    &kex_desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    h_pms1,
                    0,
                    &mut reject_m,
                    0x0303,
                    0x009C,
                    &kex_desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                NTE_NOT_SUPPORTED
            );

            for h in [
                h_pms1,
                h_pms2,
                h_ems_pms,
                m_client,
                m_server,
                ems_c,
                ems_s,
                c_read,
                c_write,
                s_read,
                s_write,
                hh,
                hh384,
                ssl_rsa_priv,
                other,
                prov,
            ] {
                assert_eq!(SslFreeObject(h, 0), ERROR_SUCCESS);
            }
            assert_eq!(SslFreeObject(prov, 0), NTE_INVALID_HANDLE);
            assert_eq!(NCryptFreeObject(rsa_pub), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(rsa_priv), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(ksp), ERROR_SUCCESS);
        }
    }

    #[test]
    fn premaster_negative_validation_provider_refcount_and_memory_safety() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(SslOpenProvider(&mut prov, ptr::null(), 0), ERROR_SUCCESS);
            let mut ksp = 0usize;
            assert_eq!(
                NCryptOpenStorageProvider(&mut ksp, ptr::null(), 0),
                ERROR_SUCCESS
            );
            let (rsa_priv, rsa_pub) = make_rsa_pair(ksp);

            // Unfinalized RSA key, ECDSA key, AES key for negative key checks.
            let mut unfin = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(ksp, &mut unfin, w("RSA").as_ptr(), ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            let mut ec_key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(
                    ksp,
                    &mut ec_key,
                    w("ECDSA_P256").as_ptr(),
                    ptr::null(),
                    0,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(ec_key, 0), ERROR_SUCCESS);
            let mut aes_key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(ksp, &mut aes_key, w("AES").as_ptr(), ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(aes_key, 0), ERROR_SUCCESS);

            let mut ver: u32 = 0x0303;
            let mut bufs = [NCryptBuffer {
                cb_buffer: 4,
                buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                pv_buffer: (&mut ver as *mut u32).cast(),
            }];
            let desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 1,
                p_buffers: bufs.as_mut_ptr(),
            };
            let mut out = [0u8; 256];
            let mut out_len = 0u32;
            let mut h_pms = 0usize;

            // Invalid provider handle & NULL output handle.
            assert_eq!(
                SslGeneratePreMasterKey(
                    0,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    ptr::null_mut(),
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );

            // Unsupported protocols, non-RSA suites, protocol/suite mismatches, bad flags.
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0304,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_NOT_SUPPORTED
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0xC02F,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_NOT_SUPPORTED
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0301,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_NOT_SUPPORTED
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_SERVER_FLAG,
                ),
                NTE_BAD_FLAGS
            );

            // Parameter list errors: NULL, bad version, missing/zero highest version, unpaired random.
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    ptr::null(),
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            let bad_ver_desc = NCryptBufferDesc {
                ul_version: 1,
                c_buffers: 1,
                p_buffers: bufs.as_mut_ptr(),
            };
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &bad_ver_desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            let mut zero_ver: u32 = 0;
            let mut zero_bufs = [NCryptBuffer {
                cb_buffer: 4,
                buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                pv_buffer: (&mut zero_ver as *mut u32).cast(),
            }];
            let zero_desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 1,
                p_buffers: zero_bufs.as_mut_ptr(),
            };
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &zero_desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );

            let mut cr = [0x33u8; 32];
            let mut unpaired = [
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_CLIENT_RANDOM,
                    pv_buffer: cr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 4,
                    buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                    pv_buffer: (&mut ver as *mut u32).cast(),
                },
            ];
            let unpaired_desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 2,
                p_buffers: unpaired.as_mut_ptr(),
            };
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &unpaired_desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );

            // Key errors: zero, unfinalized, ECDSA, AES.
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    0,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    unfin,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_BAD_KEY_STATE
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    ec_key,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_NOT_SUPPORTED
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    aes_key,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_BAD_FLAGS
            );

            // Guarded / read-only guest memory protection checks.
            let ro = VirtualAlloc(ptr::null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READONLY);
            let noacc = VirtualAlloc(ptr::null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            assert!(!ro.is_null() && !noacc.is_null());
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    ro.cast::<usize>(),
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    noacc.cast::<NCryptBufferDesc>(),
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    ro.cast::<u8>(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    ro.cast::<u32>(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            // Overlapping output spans rejected before touching crypto or handles.
            let mut overlap_buf = [0u8; 300];
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    overlap_buf.as_mut_ptr().cast::<usize>(),
                    0x0303,
                    0x009C,
                    &desc,
                    overlap_buf.as_mut_ptr().add(16),
                    256,
                    overlap_buf.as_mut_ptr().add(4).cast::<u32>(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0x0303,
                    0x009C,
                    &desc,
                    overlap_buf.as_mut_ptr(),
                    256,
                    overlap_buf.as_mut_ptr().add(254).cast::<u32>(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                NTE_INVALID_PARAMETER
            );

            // Unaligned guest pointers (+1 byte) succeed without clobbering adjacent sentinels.
            let mut u_handle_raw = [0xCCu8; 10];
            let mut u_len_raw = [0xDDu8; 6];
            let mut u_ct_raw = [0xEEu8; 258];
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    u_handle_raw.as_mut_ptr().add(1).cast::<usize>(),
                    0x0303,
                    0x009C,
                    &desc,
                    u_ct_raw.as_mut_ptr().add(1),
                    256,
                    u_len_raw.as_mut_ptr().add(1).cast::<u32>(),
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(u_handle_raw[0], 0xCC);
            assert_eq!(u_handle_raw[9], 0xCC);
            assert_eq!(u_len_raw[0], 0xDD);
            assert_eq!(u_len_raw[5], 0xDD);
            assert_eq!(u_ct_raw[0], 0xEE);
            assert_eq!(u_ct_raw[257], 0xEE);
            let u_handle = usize::from_le_bytes(u_handle_raw[1..9].try_into().unwrap());
            let u_len = u32::from_le_bytes(u_len_raw[1..5].try_into().unwrap());
            assert_ne!(u_handle, 0);
            assert_eq!(u_len, 256);
            assert_eq!(SslFreeObject(u_handle, 0), ERROR_SUCCESS);

            // Provider refcount lifecycle: freeing prov while h_pms is live keeps prov valid
            // until h_pms is freed.
            assert_eq!(
                SslGeneratePreMasterKey(
                    prov,
                    rsa_pub,
                    &mut h_pms,
                    0xFEFD,
                    0x009C,
                    &desc,
                    out.as_mut_ptr(),
                    256,
                    &mut out_len,
                    NCRYPT_SSL_CLIENT_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(SslFreeObject(prov, 0), ERROR_SUCCESS); // refcount 2 -> 1
            assert_eq!(SslFreeObject(h_pms, 0), ERROR_SUCCESS); // refcount 1 -> 0
            assert_eq!(SslFreeObject(prov, 0), NTE_INVALID_HANDLE);

            assert_eq!(NCryptFreeObject(aes_key), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(ec_key), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(unfin), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(rsa_pub), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(rsa_priv), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(ksp), ERROR_SUCCESS);
        }
    }
}
