//! Strong-name key generation, in-process key containers, public key
//! extraction, and PE assembly signing.
//!
//! Contracts follow Microsoft Learn's unmanaged Strong Naming reference
//! (`StrongName.h` / `ICLRStrongName`), ECMA-335 II.23.1.1 / II.25, and
//! `coreclr` `src/strongname/api/strongname.cpp`. Key containers are
//! guest-local in-process maps backed by ephemeral Apple Security RSA keys;
//! no host keychain or CSP store is touched.

use super::hash::{algorithm, local_path};
use super::runtime::file_error;
use super::strong::{writable, Manifest, INVALID_IMAGE};
use super::tokens::{
    outputs, public_key, publish, read_image, success, Hr, ECMA_KEY, INVALID_KEY, MAX_KEY,
    MISSING_NAME,
};
use crate::kernel32::{
    file::{CreateFileW, SetEndOfFile, WriteFile},
    memory::{inaccessible, read_guest_io_bytes, read_terminated_bytes},
    threads::CloseHandle,
};
use crate::misc::bcrypt::{Digest, RsaKey, RsaPublicKey};
use crate::strings::le_u32;
use crate::types::{
    E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HANDLE, HRESULT, INVALID_HANDLE_VALUE, LPCWSTR,
};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

const CALG_RSA_SIGN: u32 = 0x0000_2400;
const CALG_SHA1: u32 = 0x0000_8004;

const SN_LEAVE_KEY: u32 = 0x0000_0001;
const SN_SIGN_ALL_FILES: u32 = 0x0000_0001;
const SN_TEST_SIGN: u32 = 0x0000_0002;
const COMIMAGE_FLAGS_STRONGNAMESIGNED: u32 = 0x0000_0008;

const NTE_BAD_DATA: HRESULT = 0x8009_0005u32 as i32;
const NTE_EXISTS: HRESULT = 0x8009_000fu32 as i32;
const NTE_BAD_KEYSET: HRESULT = 0x8009_0016u32 as i32;
const CORSEC_E_CRYPTO: HRESULT = 0x8013_1430u32 as i32;

const MAX_PRIV_KEY: usize = 16384;
const METADATA_TABLE_FILE: usize = 0x26;

static CONTAINERS: LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn normalize_container(name: &str) -> String {
    name.to_lowercase()
}

unsafe fn read_optional_container(name: LPCWSTR) -> Hr<Option<String>> {
    if name.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(name as usize, 1024).map_err(|_| E_POINTER)?;
    if bytes.is_empty() {
        return Err(E_INVALIDARG);
    }
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let text = String::from_utf16_lossy(&words);
    if text.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(Some(text))
}

unsafe fn read_required_container(name: LPCWSTR) -> Hr<String> {
    read_optional_container(name)?.ok_or(E_INVALIDARG)
}

unsafe fn read_guest_blob(ptr: *const u8, len: u32, max_len: usize) -> Hr<Vec<u8>> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let size = len as usize;
    if size == 0 || size > max_len {
        return Err(INVALID_KEY);
    }
    if inaccessible(ptr as usize, size, false).is_some() {
        return Err(E_POINTER);
    }
    let mut bytes = vec![0u8; size];
    read_guest_io_bytes(ptr, &mut bytes).map_err(|_| E_POINTER)?;
    Ok(bytes)
}

fn valid_rsa_modulus(rsa: &RsaKey) -> bool {
    (64..=RsaPublicKey::MAX_MODULUS_BYTES).contains(&rsa.k())
        && rsa.pub_key.n.last().is_some_and(|b| b & 1 == 1)
}

fn wrap_public_key_blob(rsa: &RsaKey) -> Hr<Vec<u8>> {
    if !valid_rsa_modulus(rsa) {
        return Err(INVALID_KEY);
    }
    let capi = rsa
        .to_capi_public_blob(CALG_RSA_SIGN)
        .ok_or(INVALID_KEY)?;
    let mut out = Vec::with_capacity(12 + capi.len());
    out.extend_from_slice(&CALG_RSA_SIGN.to_le_bytes());
    out.extend_from_slice(&CALG_SHA1.to_le_bytes());
    out.extend_from_slice(&(capi.len() as u32).to_le_bytes());
    out.extend_from_slice(&capi);
    public_key(&out)?;
    Ok(out)
}

unsafe fn load_signing_key(
    container: LPCWSTR,
    blob: *const u8,
    len: u32,
) -> Hr<RsaKey> {
    let bytes = if !blob.is_null() {
        read_guest_blob(blob, len, MAX_PRIV_KEY)?
    } else {
        let name = normalize_container(&read_required_container(container)?);
        CONTAINERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&name)
            .cloned()
            .ok_or(NTE_BAD_KEYSET)?
    };
    let (rsa, _, is_priv) = RsaKey::from_capi_blob(&bytes).ok_or(INVALID_KEY)?;
    if !is_priv || !valid_rsa_modulus(&rsa) {
        return Err(INVALID_KEY);
    }
    Ok(rsa)
}

struct WriteHandle(HANDLE);

impl Drop for WriteHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

unsafe fn write_image(name: LPCWSTR, bytes: &[u8]) -> Hr<()> {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    let path = local_path(name as usize, true)?;
    let h = CreateFileW(
        path.as_ptr(),
        GENERIC_WRITE,
        0,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return Err(file_error(crate::teb::last_error()));
    }
    let file = WriteHandle(h);
    let mut offset = 0usize;
    while offset < bytes.len() {
        let chunk = (bytes.len() - offset).min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        if WriteFile(
            file.0,
            bytes.as_ptr().add(offset).cast(),
            chunk,
            &mut written,
            null_mut(),
        ) == FALSE
        {
            return Err(file_error(crate::teb::last_error()));
        }
        if written == 0 {
            return Err(INVALID_IMAGE);
        }
        offset += written as usize;
    }
    if SetEndOfFile(file.0) == FALSE {
        return Err(file_error(crate::teb::last_error()));
    }
    Ok(())
}

unsafe fn keygen_impl(
    container: LPCWSTR,
    flags: u32,
    key_size: u32,
    out_blob: *mut *mut u8,
    out_len: *mut u32,
) -> Hr<()> {
    if flags & !SN_LEAVE_KEY != 0 {
        return Err(E_INVALIDARG);
    }
    if !out_blob.is_null() {
        outputs((out_blob, out_len), None)?;
        out_blob.write_unaligned(null_mut());
        out_len.write_unaligned(0);
    } else if !out_len.is_null() {
        writable(out_len)?;
        out_len.write_unaligned(0);
    }
    let name = read_optional_container(container)?;
    if out_blob.is_null() && name.is_none() {
        return Err(E_INVALIDARG);
    }
    let store_name = if out_blob.is_null() || (flags & SN_LEAVE_KEY) != 0 {
        name.as_deref().map(normalize_container)
    } else {
        None
    };
    if let Some(ref key) = store_name {
        if CONTAINERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(key)
        {
            return Err(NTE_EXISTS);
        }
    }
    let bits = if key_size == 0 { 1024 } else { key_size };
    if !(384..=16384).contains(&bits) || bits % 8 != 0 {
        return Err(E_INVALIDARG);
    }
    let rsa = RsaKey::generate(bits).map_err(|_| CORSEC_E_CRYPTO)?;
    let priv_blob = rsa
        .to_capi_private_blob(CALG_RSA_SIGN)
        .ok_or(CORSEC_E_CRYPTO)?;
    if let Some(key) = store_name {
        let mut map = CONTAINERS.lock().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(&key) {
            return Err(NTE_EXISTS);
        }
        map.insert(key, priv_blob.clone());
    }
    if !out_blob.is_null() {
        outputs((out_blob, out_len), None)?;
        publish((out_blob, out_len), &priv_blob);
    }
    Ok(())
}

pub unsafe extern "win64" fn StrongNameKeyGen(
    container: LPCWSTR,
    flags: u32,
    out_blob: *mut *mut u8,
    out_len: *mut u32,
) -> u8 {
    success(keygen_impl(container, flags, 1024, out_blob, out_len))
}

pub unsafe extern "win64" fn StrongNameKeyGenEx(
    container: LPCWSTR,
    flags: u32,
    key_size: u32,
    out_blob: *mut *mut u8,
    out_len: *mut u32,
) -> u8 {
    success(keygen_impl(container, flags, key_size, out_blob, out_len))
}

pub unsafe extern "win64" fn StrongNameKeyInstall(
    container: LPCWSTR,
    blob: *const u8,
    len: u32,
) -> u8 {
    success((|| {
        let name = normalize_container(&read_required_container(container)?);
        let bytes = read_guest_blob(blob, len, MAX_PRIV_KEY)?;
        let (rsa, _, is_priv) = RsaKey::from_capi_blob(&bytes).ok_or(NTE_BAD_DATA)?;
        if !is_priv || !valid_rsa_modulus(&rsa) {
            return Err(NTE_BAD_DATA);
        }
        CONTAINERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name, bytes);
        Ok(())
    })())
}

pub unsafe extern "win64" fn StrongNameKeyDelete(container: LPCWSTR) -> u8 {
    success((|| {
        let name = normalize_container(&read_required_container(container)?);
        CONTAINERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&name)
            .ok_or(NTE_BAD_KEYSET)?;
        Ok(())
    })())
}

pub unsafe extern "win64" fn StrongNameGetPublicKey(
    container: LPCWSTR,
    blob: *const u8,
    len: u32,
    out_pub: *mut *mut u8,
    out_len: *mut u32,
) -> u8 {
    success((|| {
        outputs((out_pub, out_len), None)?;
        out_pub.write_unaligned(null_mut());
        out_len.write_unaligned(0);
        let pub_blob = if !blob.is_null() {
            let bytes = read_guest_blob(blob, len, MAX_PRIV_KEY)?;
            if bytes.len() <= MAX_KEY && public_key(&bytes).is_ok() {
                bytes
            } else {
                let (rsa, _, _) = RsaKey::from_capi_blob(&bytes).ok_or(INVALID_KEY)?;
                wrap_public_key_blob(&rsa)?
            }
        } else {
            let name = normalize_container(&read_required_container(container)?);
            let bytes = CONTAINERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&name)
                .cloned()
                .ok_or(NTE_BAD_KEYSET)?;
            let (rsa, _, _) = RsaKey::from_capi_blob(&bytes).ok_or(INVALID_KEY)?;
            wrap_public_key_blob(&rsa)?
        };
        outputs((out_pub, out_len), None)?;
        publish((out_pub, out_len), &pub_blob);
        Ok(())
    })())
}

unsafe fn sign_impl(
    path: LPCWSTR,
    container: LPCWSTR,
    blob: *const u8,
    len: u32,
    out_sig: *mut *mut u8,
    out_len: *mut u32,
    flags: u32,
) -> Hr<()> {
    if flags & !(SN_SIGN_ALL_FILES | SN_TEST_SIGN) != 0 {
        return Err(E_INVALIDARG);
    }
    if !out_sig.is_null() {
        outputs((out_sig, out_len), None)?;
        out_sig.write_unaligned(null_mut());
        out_len.write_unaligned(0);
    } else if !out_len.is_null() {
        writable(out_len)?;
        out_len.write_unaligned(0);
    }
    let rsa = load_signing_key(container, blob, len)?;
    if path.is_null() {
        writable(out_len)?;
        out_len.write_unaligned(rsa.k() as u32);
        return Ok(());
    }
    let (mut raw, _) = read_image(path)?;
    let parsed = Manifest::parse(&raw)?;
    if (flags & SN_SIGN_ALL_FILES) != 0 && parsed.image.table_counts[METADATA_TABLE_FILE] > 0 {
        log::warn!("StrongNameSignatureGenerationEx: linked multi-module SN_SIGN_ALL_FILES unsupported");
        return Err(E_NOTIMPL);
    }
    if parsed.signature.is_empty() {
        return Err(MISSING_NAME);
    }
    if parsed.signature.len() != rsa.k() {
        return Err(INVALID_IMAGE);
    }
    let row = &parsed.image.assemblies[0];
    let test_sign = (flags & SN_TEST_SIGN) != 0;
    let hash_alg = if row.public_key != 0 {
        let embedded = parsed.image.get_blob(row.public_key);
        public_key(embedded)?;
        if embedded == ECMA_KEY {
            if !test_sign {
                return Err(INVALID_KEY);
            }
            Digest::Sha1
        } else {
            if !test_sign {
                let expected = rsa
                    .to_capi_public_blob(CALG_RSA_SIGN)
                    .ok_or(CORSEC_E_CRYPTO)?;
                if embedded.len() < 12 || embedded[12..] != expected[..] {
                    return Err(INVALID_KEY);
                }
            }
            algorithm(le_u32(embedded, 4).ok_or(INVALID_KEY)?)?
        }
    } else if test_sign {
        Digest::Sha1
    } else {
        return Err(MISSING_NAME);
    };
    let sig_range = parsed.signature.clone();
    let flags_offset = parsed.flags;
    if !test_sign {
        let current = le_u32(&raw, flags_offset).ok_or(INVALID_IMAGE)?;
        raw[flags_offset..flags_offset + 4]
            .copy_from_slice(&(current | COMIMAGE_FLAGS_STRONGNAMESIGNED).to_le_bytes());
    }
    let updated = Manifest::parse(&raw)?;
    let digest = updated.digest(hash_alg);
    let mut sig = rsa
        .sign_pkcs1(Some(hash_alg), &digest)
        .map_err(|_| CORSEC_E_CRYPTO)?;
    // CryptoAPI stores RSA signatures least-significant byte first.
    sig.reverse();
    if sig.len() != sig_range.len() {
        return Err(CORSEC_E_CRYPTO);
    }
    if !out_sig.is_null() {
        outputs((out_sig, out_len), None)?;
        publish((out_sig, out_len), &sig);
    } else {
        raw[sig_range].copy_from_slice(&sig);
        write_image(path, &raw)?;
        if !out_len.is_null() {
            writable(out_len)?;
            out_len.write_unaligned(sig.len() as u32);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn StrongNameSignatureGeneration(
    path: LPCWSTR,
    container: LPCWSTR,
    blob: *const u8,
    len: u32,
    out_sig: *mut *mut u8,
    out_len: *mut u32,
) -> u8 {
    success(sign_impl(path, container, blob, len, out_sig, out_len, 0))
}

pub unsafe extern "win64" fn StrongNameSignatureGenerationEx(
    path: LPCWSTR,
    container: LPCWSTR,
    blob: *const u8,
    len: u32,
    out_sig: *mut *mut u8,
    out_len: *mut u32,
    flags: u32,
) -> u8 {
    success(sign_impl(
        path, container, blob, len, out_sig, out_len, flags,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;
    use crate::misc::mscoree::{
        StrongNameErrorInfo, StrongNameFreeBuffer, StrongNameSignatureSize,
        StrongNameSignatureVerification, StrongNameSignatureVerificationFromImage,
        StrongNameTokenFromPublicKey,
    };
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    fn unsigned_assembly(public_key_blob: &[u8], sig_len: usize) -> Vec<u8> {
        let mut b = TestAsmBuilder::new("DelaySigned");
        b.is_pe32_plus = true;
        let index = b.add_blob(public_key_blob);
        let mut pe = b.build();
        let mut marker = [0; 18];
        marker[..6].copy_from_slice(&[4, 128, 0, 0, 1, 0]);
        let row = pe.windows(18).position(|p| p == marker).unwrap();
        pe[row + 12] = 1;
        pe[row + 16..row + 18].copy_from_slice(&(index as u16).to_le_bytes());
        let opt = 0x98;
        let section = opt + 240;
        let raw = le_u32(&pe, section + 20).unwrap() as usize;
        let sig = pe.len();
        let rva = le_u32(&pe, section + 12).unwrap() + (sig - raw) as u32;
        pe.resize(sig + sig_len.max(512), 0);
        let length = (pe.len() - raw) as u32;
        for offset in [8, 16] {
            pe[section + offset..section + offset + 4].copy_from_slice(&length.to_le_bytes());
        }
        pe[raw + 32..raw + 36].copy_from_slice(&rva.to_le_bytes());
        pe[raw + 36..raw + 40].copy_from_slice(&(sig_len as u32).to_le_bytes());
        pe
    }

    #[test]
    fn keygen_containers_public_key_and_assembly_signing_roundtrip() {
        let pid = std::process::id();
        let root = std::env::temp_dir().join(format!("clr_sn_gen_{pid}"));
        let _ = std::fs::create_dir_all(&root);
        let prefix = format!(r"C:\test_clr_sn_gen_{pid}");
        crate::path::add_mount(&prefix, &root);
        let asm_host = root.join("signed.dll");
        let asm_win = to_wide_z(&format!(r"{prefix}\signed.dll"));
        let container = to_wide_z(&format!("port_test_sn_container_{pid}"));
        let container_upper = to_wide_z(&format!("PORT_TEST_SN_CONTAINER_{pid}"));
        let installed = to_wide_z(&format!("port_test_sn_installed_{pid}"));
        let missing = to_wide_z(&format!("port_test_sn_missing_{pid}"));

        unsafe {
            // Invalid arguments & missing container errors.
            assert_eq!(StrongNameKeyGen(null(), 0, null_mut(), null_mut()), 0);
            assert_eq!(StrongNameErrorInfo(), E_INVALIDARG);
            assert_eq!(StrongNameKeyDelete(missing.as_ptr()), 0);
            assert_eq!(StrongNameErrorInfo(), NTE_BAD_KEYSET);
            let mut bad_ptr: *mut u8 = null_mut();
            let mut bad_len = 0u32;
            assert_eq!(StrongNameKeyGenEx(null(), 0, 128, &mut bad_ptr, &mut bad_len), 0);
            assert_eq!(StrongNameErrorInfo(), E_INVALIDARG);

            // Generate 1024-bit keypair, leave in container, and also receive blob.
            let mut key_ptr: *mut u8 = null_mut();
            let mut key_len = 0u32;
            assert_eq!(
                StrongNameKeyGen(container.as_ptr(), SN_LEAVE_KEY, &mut key_ptr, &mut key_len),
                1
            );
            assert!(!key_ptr.is_null() && key_len == 596);
            // Duplicate container creation fails with NTE_EXISTS.
            assert_eq!(
                StrongNameKeyGen(container_upper.as_ptr(), SN_LEAVE_KEY, null_mut(), null_mut()),
                0
            );
            assert_eq!(StrongNameErrorInfo(), NTE_EXISTS);

            // Extract public key from both raw blob and container and compare.
            let mut pub_from_blob: *mut u8 = null_mut();
            let mut pub_blob_len = 0u32;
            assert_eq!(
                StrongNameGetPublicKey(
                    null(),
                    key_ptr,
                    key_len,
                    &mut pub_from_blob,
                    &mut pub_blob_len
                ),
                1
            );
            assert_eq!(pub_blob_len, 160);
            let mut pub_from_cont: *mut u8 = null_mut();
            let mut pub_cont_len = 0u32;
            assert_eq!(
                StrongNameGetPublicKey(
                    container_upper.as_ptr(),
                    null(),
                    0,
                    &mut pub_from_cont,
                    &mut pub_cont_len
                ),
                1
            );
            assert_eq!(pub_cont_len, pub_blob_len);
            let pub_slice = std::slice::from_raw_parts(pub_from_blob, pub_blob_len as usize);
            assert_eq!(
                pub_slice,
                std::slice::from_raw_parts(pub_from_cont, pub_cont_len as usize)
            );

            // Public key works with StrongNameSignatureSize & StrongNameTokenFromPublicKey.
            let mut unaligned = [0x5au8; 6];
            let sig_size_ptr = unaligned.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                StrongNameSignatureSize(pub_from_blob, pub_blob_len, sig_size_ptr),
                1
            );
            assert_eq!(sig_size_ptr.read_unaligned(), 128);
            assert_eq!([unaligned[0], unaligned[5]], [0x5a, 0x5a]);

            let mut tok_ptr: *mut u8 = null_mut();
            let mut tok_len = 0u32;
            assert_eq!(
                StrongNameTokenFromPublicKey(pub_from_blob, pub_blob_len, &mut tok_ptr, &mut tok_len),
                1
            );
            assert_eq!(tok_len, 8);
            StrongNameFreeBuffer(tok_ptr);

            // Install into a second container and verify size-query path (NULL file path).
            assert_eq!(StrongNameKeyInstall(installed.as_ptr(), key_ptr, key_len), 1);
            let mut queried_len = 0u32;
            assert_eq!(
                StrongNameSignatureGeneration(
                    null(),
                    installed.as_ptr(),
                    null(),
                    0,
                    null_mut(),
                    &mut queried_len
                ),
                1
            );
            assert_eq!(queried_len, 128);

            // Build delay-signed assembly, verify it fails before signing, sign in-place, verify!
            let delay = unsigned_assembly(pub_slice, 128);
            std::fs::write(&asm_host, &delay).unwrap();
            let mut ver_out = 99u32;
            assert_eq!(StrongNameSignatureVerification(asm_win.as_ptr(), 1, &mut ver_out), 0);
            assert_eq!(ver_out, 0);

            // Detached signature query returns bytes without altering file on disk.
            let mut detached_ptr: *mut u8 = null_mut();
            let mut detached_len = 0u32;
            assert_eq!(
                StrongNameSignatureGeneration(
                    asm_win.as_ptr(),
                    installed.as_ptr(),
                    null(),
                    0,
                    &mut detached_ptr,
                    &mut detached_len
                ),
                1
            );
            assert!(!detached_ptr.is_null() && detached_len == 128);
            assert_eq!(std::fs::read(&asm_host).unwrap(), delay);

            // In-place signing writes the exact same signature and sets STRONGNAMESIGNED.
            let mut written_len = 0u32;
            assert_eq!(
                StrongNameSignatureGenerationEx(
                    asm_win.as_ptr(),
                    null(),
                    key_ptr,
                    key_len,
                    null_mut(),
                    &mut written_len,
                    SN_SIGN_ALL_FILES
                ),
                1
            );
            assert_eq!(written_len, 128);
            assert_eq!(StrongNameSignatureVerification(asm_win.as_ptr(), 1, &mut ver_out), 1);
            assert_eq!(ver_out, 1);

            let signed_disk = std::fs::read(&asm_host).unwrap();
            let parsed = Manifest::parse(&signed_disk).unwrap();
            assert_eq!(
                &signed_disk[parsed.signature.clone()],
                std::slice::from_raw_parts(detached_ptr, detached_len as usize)
            );
            assert_eq!(
                StrongNameSignatureVerificationFromImage(
                    signed_disk.as_ptr(),
                    signed_disk.len() as u32,
                    1,
                    &mut ver_out
                ),
                1
            );

            // Reject signing with a mismatched key unless SN_TEST_SIGN is set.
            let mut other_key: *mut u8 = null_mut();
            let mut other_len = 0u32;
            assert_eq!(StrongNameKeyGenEx(null(), 0, 1024, &mut other_key, &mut other_len), 1);
            assert_eq!(
                StrongNameSignatureGenerationEx(
                    asm_win.as_ptr(),
                    null(),
                    other_key,
                    other_len,
                    null_mut(),
                    null_mut(),
                    0
                ),
                0
            );
            assert_eq!(StrongNameErrorInfo(), INVALID_KEY);
            let mut test_sig: *mut u8 = null_mut();
            let mut test_sig_len = 0u32;
            assert_eq!(
                StrongNameSignatureGenerationEx(
                    asm_win.as_ptr(),
                    null(),
                    other_key,
                    other_len,
                    &mut test_sig,
                    &mut test_sig_len,
                    SN_TEST_SIGN
                ),
                1
            );
            assert_eq!(test_sig_len, 128);

            // Cleanup buffers and containers.
            StrongNameFreeBuffer(test_sig);
            StrongNameFreeBuffer(other_key);
            StrongNameFreeBuffer(detached_ptr);
            StrongNameFreeBuffer(pub_from_blob);
            StrongNameFreeBuffer(pub_from_cont);
            StrongNameFreeBuffer(key_ptr);
            assert_eq!(StrongNameKeyDelete(container.as_ptr()), 1);
            assert_eq!(StrongNameKeyDelete(installed.as_ptr()), 1);
            assert_eq!(StrongNameKeyDelete(container.as_ptr()), 0);
            assert_eq!(StrongNameErrorInfo(), NTE_BAD_KEYSET);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
