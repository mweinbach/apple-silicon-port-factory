//! RFC 7292 password-integrity PFX packets. Export includes public
//! certificates and optional friendly names, never provider key material.
//! The wrapper ABI follows Wine 12.0-rc2 dlls/crypt32/pfx.c, Hans Leidekker
//! for CodeWeavers 2019. SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{asn1, crypt_error, guest_readable, guest_writable, headers, signing, store};
use super::*;
use std::ptr::null_mut;

const BAD: u32 = err::ERROR_INVALID_DATA;
const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const ROUNDS: u32 = 10_000;
const MAX_BYTES: usize = 16 << 20;

pub(super) fn seq(items: &[Vec<u8>]) -> Vec<u8> {
    encode_der_tlv(0x30, &items.concat())
}
pub(super) fn id(oid: &[u8]) -> Vec<u8> {
    encode_der_tlv(6, oid)
}
pub(super) fn num(n: u32) -> Vec<u8> {
    asn1::encode_der_uint_be(&n.to_be_bytes())
}
fn data(bytes: &[u8]) -> Vec<u8> {
    encode_der_tlv(4, bytes)
}
pub(super) fn info(oid: &[u8], value: &[u8]) -> Vec<u8> {
    seq(&[id(oid), encode_der_tlv(0xa0, value)])
}

pub(super) fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
}

pub(super) fn random<const N: usize>() -> Result<[u8; N], u32> {
    let mut bytes = [0u8; N];
    unsafe {
        if crate::advapi32::CryptGenRandom(0, N as u32, bytes.as_mut_ptr()) == FALSE {
            return Err(crate::teb::last_error());
        }
    }
    Ok(bytes)
}

pub(super) unsafe fn encrypt_cbc(
    alg: u32,
    key: &[u8],
    iv: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, u32> {
    if !matches!(
        (alg, key.len(), iv.len()),
        (K_CC_ALGORITHM_AES, 16 | 24 | 32, 16) | (K_CC_ALGORITHM_3DES, 24, 8)
    ) {
        return Err(INVALID);
    }
    let mut output = vec![0; plain.len() + 16];
    let mut moved = 0;
    if CCCrypt(
        0,
        alg,
        K_CC_OPTION_PKCS7_PADDING,
        key.as_ptr().cast(),
        key.len(),
        iv.as_ptr().cast(),
        plain.as_ptr().cast(),
        plain.len(),
        output.as_mut_ptr().cast(),
        output.len(),
        &mut moved,
    ) != 0
    {
        return Err(BAD);
    }
    output.truncate(moved);
    Ok(output)
}

unsafe fn encrypted_safe(plain: &[u8], pass: &str) -> Result<Vec<u8>, u32> {
    let salt = random::<16>()?;
    let iv = random::<16>()?;
    let mut key = [0; 32];
    let status = CCKeyDerivationPBKDF(
        K_CC_PBKDF2,
        pass.as_ptr(),
        pass.len(),
        salt.as_ptr(),
        salt.len(),
        K_CC_PRF_HMAC_SHA256,
        ROUNDS,
        key.as_mut_ptr(),
        key.len(),
    );
    if status != 0 {
        wipe(&mut key);
        return Err(BAD);
    }
    let ciphertext = encrypt_cbc(K_CC_ALGORITHM_AES, &key, &iv, plain);
    wipe(&mut key);
    let prf = seq(&[id(OID_HMAC_SHA256), vec![5, 0]]);
    let kdf = seq(&[id(OID_PBKDF2), seq(&[data(&salt), num(ROUNDS), prf])]);
    let cipher = seq(&[id(OID_AES_256_CBC), data(&iv)]);
    let pbes2 = seq(&[id(OID_PBES2), seq(&[kdf, cipher])]);
    let content = seq(&[id(OID_DATA), pbes2, encode_der_tlv(0x80, &ciphertext?)]);
    Ok(info(OID_ENCRYPTED_DATA, &seq(&[num(0), content])))
}

fn bag(der: &[u8], friendly: Option<Vec<u8>>) -> Result<Vec<u8>, u32> {
    let cert = info(OID_X509_CERT_TYPE, &data(der));
    let mut fields = vec![id(OID_CERT_BAG), encode_der_tlv(0xa0, &cert)];
    if let Some(value) = friendly {
        if value.len() % 2 != 0 {
            return Err(BAD);
        }
        let mut units: Vec<u16> = value
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        if units
            .iter()
            .any(|&u| u == 0 || (0xd800..=0xdfff).contains(&u))
        {
            return Err(BAD);
        }
        let bmp: Vec<u8> = units.into_iter().flat_map(u16::to_be_bytes).collect();
        let values = encode_der_tlv(0x31, &encode_der_tlv(0x1e, &bmp));
        fields.push(encode_der_tlv(0x31, &seq(&[id(OID_FRIENDLY_NAME), values])));
    }
    Ok(seq(&fields))
}

fn mac(
    digest: Digest,
    pass: &[u8],
    salt: &[u8],
    iters: u32,
    bytes: &[u8],
    budget: &mut u64,
) -> Result<Vec<u8>, u32> {
    let mut key = pkcs12_kdf(digest, pass, salt, iters, 3, digest.len(), budget)?;
    let result = digest.hmac(&key, bytes);
    wipe(&mut key);
    Ok(result)
}

// Verify the authenticated bytes before inspecting safe contents. A null
// versus an empty BMPString is the only compatibility alternative.
pub(super) fn check_mac(
    element: &DerItem<'_>,
    bytes: &[u8],
    pass: &mut Vec<u8>,
    budget: &mut u64,
) -> Result<(), u32> {
    if element.tag != 0x30 {
        return Err(BAD);
    }
    let fields = asn1::strict_der_children(element.val, 3).ok_or(BAD)?;
    let [digest_info, salt, iterations @ ..] = fields.as_slice() else {
        return Err(BAD);
    };
    if digest_info.tag != 0x30 || salt.tag != 4 || salt.val.len() > 65536 {
        return Err(BAD);
    }
    let digest_info = asn1::strict_der_children(digest_info.val, 2).ok_or(BAD)?;
    let [alg, expected] = digest_info.as_slice() else {
        return Err(BAD);
    };
    if expected.tag != 4 || alg.tag != 0x30 {
        return Err(BAD);
    }
    let (oid, params) = parse_alg_id(*alg).ok_or(BAD)?;
    if params.is_some_and(|p| p.raw != [5, 0]) {
        return Err(BAD);
    }
    let digest = digest_from_oid(oid).ok_or(BAD)?;
    if expected.val.len() != digest.len() {
        return Err(BAD);
    }
    let iters = match iterations {
        [] => 1,
        [value] if value.tag == 2 => parse_der_u32_val(value.val).ok_or(BAD)?,
        _ => return Err(BAD),
    };
    let matches = |bmp: &[u8], budget: &mut u64| -> Result<bool, u32> {
        let actual = mac(digest, bmp, salt.val, iters, bytes, budget)?;
        let mut diff = 0u8;
        for (a, b) in actual.iter().zip(expected.val) {
            diff |= *a ^ *b;
        }
        Ok(diff == 0)
    };
    if matches(pass, budget)? {
        return Ok(());
    }
    let alt = match pass.as_slice() {
        [] => vec![0, 0],
        [0, 0] => Vec::new(),
        _ => return Err(ERROR_INVALID_PASSWORD),
    };
    if matches(&alt, budget)? {
        *pass = alt;
        Ok(())
    } else {
        Err(ERROR_INVALID_PASSWORD)
    }
}

unsafe fn password(input: LPCWSTR) -> Result<Option<String>, u32> {
    if input.is_null() {
        return Ok(None);
    }
    let name = headers::read_name(input.cast())?;
    if name.len() > 65536 {
        return Err(INVALID);
    }
    Ok(Some(name))
}

unsafe fn export(store: *mut c_void, pass: Option<&str>, flags: u32) -> Result<Vec<u8>, u32> {
    let entries = store::pfx_certificates(store, flags)?;
    let mut bags = Vec::new();
    let mut remaining = MAX_BYTES - 1024;
    for (der, friendly) in entries {
        let encoded = bag(&der, friendly)?;
        remaining = remaining
            .checked_sub(encoded.len())
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        bags.push(encoded);
    }
    let contents = seq(&bags);
    let safe = if flags & 0x100 != 0 {
        info(OID_DATA, &data(&contents))
    } else {
        encrypted_safe(&contents, pass.unwrap_or(""))?
    };
    let authenticated = seq(&[safe]);
    let salt = random::<16>()?;
    let mut bmp = password_to_bmp_string(pass);
    let mut budget = MAX_PFX_TOTAL_KDF_ITERATIONS;
    let tag = mac(
        Digest::Sha256,
        &bmp,
        &salt,
        ROUNDS,
        &authenticated,
        &mut budget,
    );
    wipe(&mut bmp);
    let digest_info = seq(&[seq(&[id(OID_SHA256), vec![5, 0]]), data(&tag?)]);
    let mac_data = seq(&[digest_info, data(&salt), num(ROUNDS)]);
    Ok(seq(&[
        num(3),
        info(OID_DATA, &data(&authenticated)),
        mac_data,
    ]))
}

pub unsafe extern "win64" fn PFXExportCertStore(
    store: *mut c_void,
    blob: *mut c_void,
    pass: LPCWSTR,
    flags: u32,
) -> BOOL {
    PFXExportCertStoreEx(store, blob, pass, null_mut(), flags)
}

pub unsafe extern "win64" fn PFXExportCertStoreEx(
    store: *mut c_void,
    blob: *mut c_void,
    pass: LPCWSTR,
    params: *mut c_void,
    flags: u32,
) -> BOOL {
    let b = blob.cast::<CryptDataBlob>();
    if store.is_null() || !guest_readable(b, 1) || !guest_writable(blob.cast::<u32>(), 1) {
        return crypt_error(INVALID);
    }
    if !params.is_null() || flags & !0x357 != 0 || flags & 0x300 == 0x300 {
        return crypt_error(err::ERROR_NOT_SUPPORTED);
    }
    let result = password(pass).and_then(|secret| export(store, secret.as_deref(), flags));
    let data = b.read_unaligned().pb_data.cast_mut();
    match result {
        Ok(bytes) => store::write_bytes(&bytes, data, blob.cast()),
        Err(e) => crypt_error(e),
    }
}

unsafe fn verify(blob: *const c_void, input: LPCWSTR) -> Result<(), u32> {
    let b = blob.cast::<CryptDataBlob>();
    if !guest_readable(b, 1) {
        return Err(INVALID);
    }
    let b = b.read_unaligned();
    let bytes = signing::input(b.pb_data, b.cb_data)?;
    let (outer, []) = parse_der_item(bytes).ok_or(BAD)? else {
        return Err(BAD);
    };
    if outer.tag != 0x30 || !asn1::minimal_der_length(&outer) {
        return Err(BAD);
    }
    let fields = asn1::strict_der_children(outer.val, 3).ok_or(BAD)?;
    let [version, safe, mac] = fields.as_slice() else {
        return Err(BAD);
    };
    if version.raw != [2, 1, 3] || safe.tag != 0x30 {
        return Err(BAD);
    }
    let content = asn1::strict_der_children(safe.val, 2).ok_or(BAD)?;
    let [oid, value] = content.as_slice() else {
        return Err(BAD);
    };
    if oid.tag != 6 || oid.val != OID_DATA || value.tag != 0xa0 {
        return Err(BAD);
    }
    let (octets, []) = parse_der_item(value.val).ok_or(BAD)? else {
        return Err(BAD);
    };
    let auth = extract_octet_string(octets).ok_or(BAD)?;
    let mut bmp = password_to_bmp_string(password(input)?.as_deref());
    let mut budget = MAX_PFX_TOTAL_KDF_ITERATIONS;
    let result = check_mac(mac, &auth, &mut bmp, &mut budget);
    wipe(&mut bmp);
    result
}

pub unsafe extern "win64" fn PFXVerifyPassword(
    blob: *const c_void,
    pass: LPCWSTR,
    flags: u32,
) -> BOOL {
    if flags != 0 {
        return crypt_error(INVALID);
    }
    verify(blob, pass).map_or_else(crypt_error, |()| TRUE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{
        CertAddEncodedCertificateToStore, CertCloseStore, CertOpenStore, PFXImportCertStore,
    };
    use crate::misc::secur32::tests::TEST_LEAF_DER;
    use std::ptr::{addr_of_mut, null};

    #[test]
    fn public_certificate_pfx_query_short_write_verify_import_and_tamper() {
        unsafe {
            let store = CertOpenStore(2usize as LPCSTR, 0, 0, 0, null());
            assert!(!store.is_null());
            assert_eq!(
                CertAddEncodedCertificateToStore(
                    store,
                    1,
                    TEST_LEAF_DER.as_ptr(),
                    TEST_LEAF_DER.len() as u32,
                    4,
                    null_mut()
                ),
                TRUE
            );
            let pw = crate::strings::to_wide_z("fixture Ω");
            let mut blob = CryptDataBlob {
                cb_data: 0,
                pb_data: null(),
            };
            let request = addr_of_mut!(blob).cast();
            assert_eq!(PFXExportCertStore(store, request, pw.as_ptr(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
            for flags in [0, 0x100] {
                blob.pb_data = null();
                assert_eq!(PFXExportCertStore(store, request, pw.as_ptr(), flags), TRUE);
                let mut packet = vec![0xcc; blob.cb_data as usize + 1];
                blob.pb_data = packet.as_mut_ptr().add(1);
                blob.cb_data -= 1;
                assert_eq!(
                    PFXExportCertStore(store, request, pw.as_ptr(), flags),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
                assert!(packet.iter().all(|&v| v == 0xcc));
                assert_eq!(PFXExportCertStore(store, request, pw.as_ptr(), flags), TRUE);
                assert_eq!(packet[0], 0xcc);
                assert_eq!(
                    packet
                        .windows(TEST_LEAF_DER.len())
                        .any(|part| part == TEST_LEAF_DER),
                    flags != 0
                );
                assert_eq!(PFXVerifyPassword(request, pw.as_ptr(), 0), TRUE);
                assert_eq!(PFXVerifyPassword(request, null(), 0), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PASSWORD);
                let restored = PFXImportCertStore(request, pw.as_ptr(), 0x8000);
                assert!(!restored.is_null(), "{:x}", crate::teb::last_error());
                assert_eq!(
                    store::store_certs_der(restored),
                    vec![TEST_LEAF_DER.to_vec()]
                );
                assert_eq!(CertCloseStore(restored, 0), TRUE);
                let i = packet.len() - 8;
                packet[i] ^= 1;
                assert_eq!(PFXVerifyPassword(request, pw.as_ptr(), 0), FALSE);
            }
            assert_eq!(CertCloseStore(store, 0), TRUE);
        }
    }
}
