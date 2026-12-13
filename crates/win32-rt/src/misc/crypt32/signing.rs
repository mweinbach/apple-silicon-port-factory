//! Certificate signatures and SubjectPublicKeyInfo export. CAPI providers
//! supply little-endian RSA signatures, while NCrypt emits big-endian bytes.
//! Only public key blobs cross from a provider into certificate structures.
//!
//! Adapted from Wine 12.0-rc2 dlls/crypt32/{cert,encode,tests/cert,tests/encode}.c,
//! Juan Lang 2004–2008. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    asn1::{self, encode_der_tlv as tlv},
    crypt_error, decode, guest_readable, guest_writable, oid, store,
};
use crate::{
    advapi32 as capi,
    misc::{
        bcrypt::Digest,
        ncrypt,
        wintrust::{self, CertPublicKeyInfo, CryptAlgId, CryptBitBlob, CryptDataBlob},
    },
    strings::to_wide_z,
    types::*,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const BAD_ALG: u32 = 0x8009_0008;
const BAD_KEY: u32 = 0x8009_0003;
const BAD_FLAGS: u32 = 0x8009_0009;
const LIMIT: usize = 16 << 20;
const RSA: &str = "1.2.840.113549.1.1.1";
const EC: &str = "1.2.840.10045.2.1";

pub(super) unsafe fn input<'a>(ptr: *const u8, len: u32) -> Result<&'a [u8], u32> {
    if len == 0 {
        return Ok(&[]);
    }
    if len as usize > LIMIT || !guest_readable(ptr, len as usize) {
        return Err(INVALID);
    }
    Ok(std::slice::from_raw_parts(ptr, len as usize))
}

pub(super) fn blob(bytes: &[u8]) -> CryptDataBlob {
    CryptDataBlob {
        cb_data: bytes.len() as u32,
        pb_data: if bytes.is_empty() {
            null()
        } else {
            bytes.as_ptr()
        },
    }
}

fn capi_ok(result: BOOL) -> Result<(), u32> {
    if result == FALSE {
        Err(crate::teb::last_error())
    } else {
        Ok(())
    }
}
fn cng_ok(status: i32) -> Result<(), u32> {
    if status != 0 {
        Err(status as u32)
    } else {
        Ok(())
    }
}

pub(super) struct PublicKey {
    oid: Vec<u8>,
    pub(super) parameters: Vec<u8>,
    pub(super) bits: Vec<u8>,
}
impl PublicKey {
    fn new(oid: &str, parameters: Vec<u8>, bits: Vec<u8>) -> Self {
        let mut oid = oid.as_bytes().to_vec();
        oid.push(0);
        Self {
            oid,
            parameters,
            bits,
        }
    }
    pub(super) fn info(&self) -> CertPublicKeyInfo {
        CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: self.oid.as_ptr(),
                parameters: blob(&self.parameters),
            },
            public_key: CryptBitBlob {
                cb_data: self.bits.len() as u32,
                pb_data: self.bits.as_ptr(),
                c_unused_bits: 0,
            },
        }
    }
    pub(super) fn rsa(&self) -> bool {
        self.oid.starts_with(RSA.as_bytes()) && self.oid.len() == RSA.len() + 1
    }
    unsafe fn output(&self, out: *mut c_void, size: *mut u32) -> BOOL {
        let needed = size_of::<CertPublicKeyInfo>()
            + self.oid.len()
            + self.parameters.len()
            + self.bits.len();
        if !out.is_null() {
            if !guest_readable(size, 1) {
                return crypt_error(INVALID);
            }
            if (size.read_unaligned() as usize) < needed {
                size.write_unaligned(needed as u32);
                return crypt_error(err::ERROR_MORE_DATA);
            }
            let bytes = out.cast::<u8>();
            if !guest_writable(bytes, needed)
                || ((bytes as usize) < (size as usize).saturating_add(4)
                    && (size as usize) < (bytes as usize).saturating_add(needed))
            {
                return crypt_error(INVALID);
            }
            let oid = bytes.add(size_of::<CertPublicKeyInfo>());
            let params = oid.add(self.oid.len());
            let bits = params.add(self.parameters.len());
            std::ptr::copy_nonoverlapping(self.oid.as_ptr(), oid, self.oid.len());
            std::ptr::copy_nonoverlapping(self.parameters.as_ptr(), params, self.parameters.len());
            std::ptr::copy_nonoverlapping(self.bits.as_ptr(), bits, self.bits.len());
            let mut info = self.info();
            info.algorithm.psz_obj_id = oid;
            if !self.parameters.is_empty() {
                info.algorithm.parameters.pb_data = params;
            }
            info.public_key.pb_data = bits;
            out.cast::<CertPublicKeyInfo>().write_unaligned(info);
        }
        size.write_unaligned(needed as u32);
        TRUE
    }
}

unsafe fn capi_public(handle: usize, spec: u32) -> Result<PublicKey, u32> {
    let mut key = 0;
    capi_ok(capi::CryptGetUserKey(handle, spec, &mut key))?;
    let mut public = vec![0u8; 8192];
    let mut size = public.len() as u32;
    let result = capi_ok(capi::CryptExportKey(
        key,
        0,
        6,
        0,
        public.as_mut_ptr(),
        &mut size,
    ));
    capi::CryptDestroyKey(key);
    result?;
    let n = u32::from_le_bytes(public[12..16].try_into().unwrap()) as usize;
    if n % 8 != 0 || n / 8 + 20 != size as usize || size as usize > public.len() {
        return Err(BAD_KEY);
    }
    let der = asn1::encode_x509_object(
        asn1::RSA_CSP_PUBLICKEYBLOB as LPCSTR,
        public.as_ptr().cast(),
    )?;
    Ok(PublicKey::new(RSA, Vec::new(), der))
}

unsafe fn cng_public(handle: usize) -> Result<PublicKey, u32> {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    cng_ok(ncrypt::NCryptExportKey(
        handle,
        0,
        to_wide_z("PUBLICBLOB").as_ptr(),
        null(),
        buf.as_mut_ptr(),
        buf.len() as u32,
        &mut len,
        0,
    ))?;
    if len < 8 || len as usize > buf.len() {
        return Err(BAD_KEY);
    }
    if &buf[..4] == b"RSA1" {
        let e = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        let n = u32::from_le_bytes(buf[12..16].try_into().unwrap()) as usize;
        if 24 + e + n != len as usize {
            return Err(BAD_KEY);
        }
        let bits = asn1::encode_x509_object(
            decode::CNG_RSA_PUBLIC_KEY_BLOB as LPCSTR,
            buf.as_ptr().cast(),
        )?;
        return Ok(PublicKey::new(RSA, Vec::new(), bits));
    }
    let (width, curve) = match &buf[..4] {
        b"ECS1" | b"ECK1" => (32, "1.2.840.10045.3.1.7"),
        b"ECS3" | b"ECK3" => (48, "1.3.132.0.34"),
        b"ECS5" | b"ECK5" => (66, "1.3.132.0.35"),
        _ => return Err(BAD_ALG),
    };
    if 8 + 2 * width != len || u32::from_le_bytes(buf[4..8].try_into().unwrap()) != width {
        return Err(BAD_KEY);
    }
    let mut point = vec![4u8];
    point.extend_from_slice(&buf[8..len as usize]);
    Ok(PublicKey::new(
        EC,
        tlv(6, &wintrust::encode_oid_str(curve).ok_or(BAD_ALG)?),
        point,
    ))
}

pub(super) unsafe fn public(handle: usize, spec: u32) -> Result<PublicKey, u32> {
    if handle == 0 {
        return Err(INVALID);
    }
    if ncrypt::NCryptIsKeyHandle(handle) != FALSE {
        cng_public(handle)
    } else {
        capi_public(handle, spec)
    }
}

pub unsafe extern "win64" fn CryptExportPublicKeyInfo(
    handle: usize,
    spec: u32,
    encoding: u32,
    out: *mut c_void,
    size: *mut u32,
) -> BOOL {
    CryptExportPublicKeyInfoEx(handle, spec, encoding, null(), 0, null(), out, size)
}

pub unsafe extern "win64" fn CryptExportPublicKeyInfoEx(
    handle: usize,
    spec: u32,
    encoding: u32,
    object: LPCSTR,
    flags: u32,
    aux: *const c_void,
    out: *mut c_void,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) || handle == 0 || !aux.is_null() {
        return crypt_error(INVALID);
    }
    if encoding & 1 == 0 {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    }
    if flags & !0x2000_0000 != 0 {
        return crypt_error(BAD_FLAGS);
    }
    let mut key = match public(handle, spec) {
        Ok(k) => k,
        Err(e) => return crypt_error(e),
    };
    if !object.is_null() {
        let Ok(mut oid) = oid::text_bounded(object, 256) else {
            return crypt_error(INVALID);
        };
        if std::str::from_utf8(&oid)
            .ok()
            .and_then(wintrust::encode_oid_str)
            .is_none()
        {
            return crypt_error(BAD_ALG);
        }
        oid.push(0);
        key.oid = oid;
    }
    key.output(out, size)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Hash,
    Rsa,
    Ecdsa,
}
pub(super) struct Algorithm {
    kind: Kind,
    pub(super) digest: Digest,
    pub(super) der: Vec<u8>,
}

impl Algorithm {
    pub(super) fn new(oid: &str, params: &[u8]) -> Result<Self, u32> {
        use Digest::*;
        use Kind::*;
        let (kind, digest) = match oid {
            "1.2.840.113549.1.1.4" => (Rsa, Md5),
            "1.2.840.113549.1.1.5" | "1.3.14.3.2.29" => (Rsa, Sha1),
            "1.2.840.113549.1.1.11" => (Rsa, Sha256),
            "1.2.840.113549.1.1.12" => (Rsa, Sha384),
            "1.2.840.113549.1.1.13" => (Rsa, Sha512),
            "1.2.840.10045.4.1" => (Ecdsa, Sha1),
            "1.2.840.10045.4.3.2" => (Ecdsa, Sha256),
            "1.2.840.10045.4.3.3" => (Ecdsa, Sha384),
            "1.2.840.10045.4.3.4" => (Ecdsa, Sha512),
            "1.2.840.113549.2.5" => (Hash, Md5),
            "1.3.14.3.2.26" => (Hash, Sha1),
            "2.16.840.1.101.3.4.2.1" => (Hash, Sha256),
            "2.16.840.1.101.3.4.2.2" => (Hash, Sha384),
            "2.16.840.1.101.3.4.2.3" => (Hash, Sha512),
            _ => return Err(BAD_ALG),
        };
        if !matches!(params, [] | [5, 0]) || (kind == Ecdsa && !params.is_empty()) {
            return Err(BAD_ALG);
        }
        let mut der = tlv(6, &wintrust::encode_oid_str(oid).ok_or(BAD_ALG)?);
        der.extend_from_slice(params);
        Ok(Self {
            kind,
            digest,
            der: tlv(0x30, &der),
        })
    }
    pub(super) unsafe fn read(alg: *const c_void) -> Result<Self, u32> {
        let ptr = alg.cast::<CryptAlgId>();
        if !guest_readable(ptr, 1) {
            return Err(INVALID);
        }
        let alg = ptr.read_unaligned();
        let oid = oid::text_bounded(alg.psz_obj_id, 256).map_err(|_| BAD_ALG)?;
        let params = input(alg.parameters.pb_data, alg.parameters.cb_data)?;
        Self::new(std::str::from_utf8(&oid).map_err(|_| BAD_ALG)?, params)
    }
    pub(super) fn asymmetric(&self) -> bool {
        self.kind != Kind::Hash
    }
    pub(super) fn rsa(&self) -> bool {
        self.kind == Kind::Rsa
    }

    // Return the wire-format signature. Only the raw CryptSignCertificate
    // entry point uses CryptoAPI's reversed integer byte order.
    pub(super) unsafe fn sign(
        &self,
        handle: usize,
        spec: u32,
        bytes: &[u8],
    ) -> Result<Vec<u8>, u32> {
        if self.kind == Kind::Hash {
            return Ok(self.digest.hash(bytes));
        }
        if handle == 0 {
            return Err(INVALID);
        }
        let (algid, name) = match self.digest {
            Digest::Md5 => (0x8003, "MD5"),
            Digest::Sha1 => (0x8004, "SHA1"),
            Digest::Sha256 => (0x800c, "SHA256"),
            Digest::Sha384 => (0x800d, "SHA384"),
            Digest::Sha512 => (0x800e, "SHA512"),
            _ => return Err(BAD_ALG),
        };
        let mut out = vec![0; 4096];
        let mut size = out.len() as u32;
        if ncrypt::NCryptIsKeyHandle(handle) != FALSE {
            let key = cng_public(handle)?;
            if self.rsa() != key.rsa() {
                return Err(BAD_ALG);
            }
            let digest = self.digest.hash(bytes);
            let id = to_wide_z(name);
            let mut padding = id.as_ptr();
            let (params, flags) = if self.rsa() {
                (std::ptr::addr_of_mut!(padding).cast(), 2)
            } else {
                (null_mut(), 0)
            };
            cng_ok(ncrypt::NCryptSignHash(
                handle,
                params,
                digest.as_ptr(),
                digest.len() as u32,
                out.as_mut_ptr(),
                size,
                &mut size,
                flags,
            ))?;
            out.truncate(size as usize);
            if self.kind == Kind::Ecdsa {
                if !matches!(size, 64 | 96 | 132) {
                    return Err(BAD_KEY);
                }
                let (r, s) = out.split_at(out.len() / 2);
                return Ok(tlv(
                    0x30,
                    &[asn1::encode_der_uint_be(r), asn1::encode_der_uint_be(s)].concat(),
                ));
            }
        } else {
            if !self.rsa() {
                return Err(BAD_ALG);
            }
            let mut hash = 0;
            capi_ok(capi::CryptCreateHash(handle, algid, 0, 0, &mut hash))?;
            let signed = capi_ok(capi::CryptHashData(
                hash,
                bytes.as_ptr(),
                bytes.len() as u32,
                0,
            ))
            .and_then(|_| {
                capi_ok(capi::CryptSignHashW(
                    hash,
                    spec,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut size,
                ))
            });
            capi::CryptDestroyHash(hash);
            signed?;
            out.truncate(size as usize);
            out.reverse();
        }
        Ok(out)
    }
    pub(super) unsafe fn wrap(&self, handle: usize, spec: u32, tbs: &[u8]) -> Result<Vec<u8>, u32> {
        let mut bits = vec![0];
        bits.extend(self.sign(handle, spec, tbs)?);
        Ok(tlv(
            0x30,
            &[tbs, self.der.as_slice(), tlv(3, &bits).as_slice()].concat(),
        ))
    }
}

pub unsafe extern "win64" fn CryptSignCertificate(
    handle: usize,
    spec: u32,
    _encoding: u32,
    data: *const u8,
    len: u32,
    algorithm: *const c_void,
    aux: *const c_void,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) || !aux.is_null() {
        return crypt_error(INVALID);
    }
    let result = (|| {
        let alg = Algorithm::read(algorithm)?;
        let mut sig = alg.sign(handle, spec, input(data, len)?)?;
        if alg.asymmetric() {
            sig.reverse();
        }
        Ok(sig)
    })();
    match result {
        Ok(sig) => store::write_bytes(&sig, out, size),
        Err(e) => crypt_error(e),
    }
}

pub unsafe extern "win64" fn CryptSignAndEncodeCertificate(
    handle: usize,
    spec: u32,
    encoding: u32,
    kind: LPCSTR,
    info: *const c_void,
    algorithm: *const c_void,
    aux: *const c_void,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1)
        || !aux.is_null()
        || kind.is_null()
        || !guest_readable(info.cast::<u8>(), 1)
    {
        return crypt_error(INVALID);
    }
    let result = (|| {
        let alg = Algorithm::read(algorithm)?;
        let mut len = 0;
        capi_ok(super::CryptEncodeObject(
            encoding,
            kind,
            info,
            null_mut(),
            &mut len,
        ))?;
        if len == 0 || len as usize > LIMIT {
            return Err(INVALID);
        }
        let mut tbs = vec![0; len as usize];
        capi_ok(super::CryptEncodeObject(
            encoding,
            kind,
            info,
            tbs.as_mut_ptr(),
            &mut len,
        ))?;
        if len as usize > tbs.len() {
            return Err(INVALID);
        }
        alg.wrap(handle, spec, &tbs[..len as usize])
    })();
    match result {
        Ok(sig) => store::write_bytes(&sig, out, size),
        Err(e) => crypt_error(e),
    }
}
