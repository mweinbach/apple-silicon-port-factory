//! CNG KDF handles and CryptoAPI-compatible hash expansion.
//! Contracts cross-checked against Wine 12.0-rc2 dlls/bcrypt/bcrypt_main.c
//! (Henri Verbeet, CodeWeavers) and tests/bcrypt.c (Bruno Jesus),
//! LGPL-2.1-or-later, bcrypt.h and Microsoft Learn BCryptKeyDerivation.
//! Hashes and HMACs use the same Digest implementation as BCryptHash.

use super::*;
use crate::kernel32::memory::inaccessible;

const KDF_LABEL: u32 = 13;
const KDF_CONTEXT: u32 = 14;
const KDF_SALT: u32 = 15;
const KDF_ITERATIONS: u32 = 16;
const KDF_GENERIC: u32 = 17;
const KDF_HKDF_INFO: u32 = 20;
const BCRYPT_CAPI_AES_FLAG: u32 = 16;
const _: () = assert!(std::mem::size_of::<BcryptBufferDesc>() == 16);
const _: () = assert!(std::mem::size_of::<BcryptBuffer>() == 16);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Algorithm {
    Capi,
    Pbkdf2,
    Counter,
    Concat,
    Tls11,
    Tls12,
    Hkdf,
}

impl Algorithm {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Capi => "CAPI_KDF",
            Self::Pbkdf2 => "PBKDF2",
            Self::Counter => "SP800_108_CTR_HMAC",
            Self::Concat => "SP800_56A_CONCAT",
            Self::Tls11 => "TLS1_1_KDF",
            Self::Tls12 => "TLS1_2_KDF",
            Self::Hkdf => "HKDF",
        }
    }

    const fn provider(self) -> Alg {
        pseudo_alg_entry(
            AlgKind::Derivation(self),
            false,
            CipherMode::Cbc,
            0,
            None,
            self.name(),
        )
    }
}

static PROVIDERS: [(usize, Alg); 7] = [
    (0x321, Algorithm::Capi.provider()),
    (0x331, Algorithm::Pbkdf2.provider()),
    (0x341, Algorithm::Counter.provider()),
    (0x351, Algorithm::Concat.provider()),
    (0x361, Algorithm::Tls11.provider()),
    (0x371, Algorithm::Tls12.provider()),
    (0x391, Algorithm::Hkdf.provider()),
];

pub(super) fn pseudo(id: usize) -> Option<&'static Alg> {
    PROVIDERS
        .iter()
        .find(|(handle, _)| *handle == id)
        .map(|(_, alg)| alg)
}

pub(super) fn by_name(name: &str) -> Option<AlgKind> {
    PROVIDERS
        .iter()
        .find(|(_, alg)| alg.name == name)
        .map(|(_, alg)| alg.kind)
}

fn erase(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

#[derive(Clone)]
pub(super) struct KdfKey {
    pub(super) algorithm: Algorithm,
    pub(super) bits: u32,
    bytes: Vec<u8>,
    digest: Option<Digest>,
    finalized: bool,
}

impl Drop for KdfKey {
    fn drop(&mut self) {
        erase(&mut self.bytes);
    }
}

fn parse_digest(data: &[u8]) -> Result<Digest, i32> {
    if data.is_empty() || data.len() > 32 || data.len() % 2 != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut units: Vec<_> = data
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    if units.last() == Some(&0) {
        units.pop();
    }
    let name = String::from_utf16(&units).map_err(|_| STATUS_INVALID_PARAMETER)?;
    Digest::from_name(&name).ok_or(STATUS_INVALID_PARAMETER)
}

impl KdfKey {
    pub(super) fn new(algorithm: Algorithm, bytes: &[u8]) -> Self {
        Self {
            algorithm,
            bytes: bytes.to_vec(),
            bits: bytes.len() as u32 * 8,
            digest: None,
            finalized: false,
        }
    }

    pub(super) fn set(&mut self, name: &str, data: &[u8]) -> i32 {
        if self.algorithm != Algorithm::Hkdf {
            return STATUS_NOT_SUPPORTED;
        }
        if self.finalized {
            return STATUS_INVALID_PARAMETER;
        }
        if name == "HkdfHashAlgorithm" {
            let Ok(hash) = parse_digest(data) else {
                return STATUS_INVALID_PARAMETER;
            };
            self.digest = Some(hash);
            return STATUS_SUCCESS;
        }
        let Some(digest) = self.digest else {
            return STATUS_INVALID_PARAMETER;
        };
        match name {
            "HkdfSaltAndFinalize" => {
                // RFC 5869 extract. An absent salt and a string of HashLen
                // zero bytes yield the same HMAC key after block padding.
                let prk = digest.hmac(data, &self.bytes);
                erase(&mut self.bytes);
                self.bytes = prk;
            }
            "HkdfPrkAndFinalize" if data.is_empty() => {}
            _ => return STATUS_INVALID_PARAMETER,
        }
        self.finalized = true;
        STATUS_SUCCESS
    }

    fn derive(&self, params: &Parameters<'_>, count: usize, flags: u32) -> Result<Vec<u8>, i32> {
        if flags != 0 && !(self.algorithm == Algorithm::Capi && flags == BCRYPT_CAPI_AES_FLAG) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let secret = &self.bytes;
        let get = |kind| params.get(kind).ok_or(STATUS_INVALID_PARAMETER);
        let digest = || parse_digest(get(KDF_HASH_ALGORITHM)?);
        match self.algorithm {
            Algorithm::Pbkdf2 => {
                params.allow(&[KDF_HASH_ALGORITHM, KDF_SALT, KDF_GENERIC, KDF_ITERATIONS])?;
                let salt = params.one_of(KDF_SALT, KDF_GENERIC)?;
                let rounds = match params.get(KDF_ITERATIONS) {
                    None => 10000,
                    Some(data) => {
                        u64::from_le_bytes(data.try_into().map_err(|_| STATUS_INVALID_PARAMETER)?)
                    }
                };
                if rounds == 0 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                if rounds > u32::MAX as u64 {
                    return Err(STATUS_NOT_SUPPORTED);
                }
                Ok(crate::misc::ncrypt::pbkdf2_hmac(
                    digest()?,
                    secret,
                    salt,
                    rounds,
                    count,
                ))
            }
            Algorithm::Capi => {
                params.allow(&[KDF_HASH_ALGORITHM])?;
                let digest = digest()?;
                capi(digest, digest.hash(secret), count, flags != 0)
            }
            Algorithm::Tls11 | Algorithm::Tls12 => {
                params.allow(&[KDF_HASH_ALGORITHM, KDF_TLS_PRF_LABEL, KDF_TLS_PRF_SEED])?;
                let label = params.get(KDF_TLS_PRF_LABEL).unwrap_or_default();
                let seed = [label, get(KDF_TLS_PRF_SEED)?].concat();
                if self.algorithm == Algorithm::Tls12 {
                    return Ok(p_hash(digest()?, secret, &seed, count));
                }
                // TLS 1.0 and 1.1 share the middle byte for odd lengths.
                let half = secret.len().div_ceil(2);
                let mut left = p_hash(Digest::Md5, &secret[..half], &seed, count);
                let right = p_hash(Digest::Sha1, &secret[secret.len() - half..], &seed, count);
                for (byte, other) in left.iter_mut().zip(right) {
                    *byte ^= other;
                }
                Ok(left)
            }
            Algorithm::Hkdf => {
                params.allow(&[KDF_HKDF_INFO])?;
                let hash = self.digest.ok_or(STATUS_INVALID_PARAMETER)?;
                if !self.finalized || count > 255 * hash.len() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let info = params.get(KDF_HKDF_INFO).unwrap_or_default();
                let mut out = Vec::with_capacity(count);
                let mut block = Vec::new();
                for index in 1..=count.div_ceil(hash.len()) {
                    block.extend_from_slice(info);
                    block.push(index as u8);
                    block = hash.hmac(secret, &block);
                    out.extend_from_slice(&block);
                }
                out.truncate(count);
                Ok(out)
            }
            Algorithm::Counter | Algorithm::Concat => {
                let hash = digest()?;
                let counter = self.algorithm == Algorithm::Counter;
                let fixed = if let Some(all) = params.get(KDF_GENERIC) {
                    params.allow(&[KDF_HASH_ALGORITHM, KDF_GENERIC])?;
                    all.to_vec()
                } else if counter {
                    params.allow(&[KDF_HASH_ALGORITHM, KDF_LABEL, KDF_CONTEXT])?;
                    [get(KDF_LABEL)?, &[0], get(KDF_CONTEXT)?].concat()
                } else {
                    params.allow(&[
                        KDF_HASH_ALGORITHM,
                        KDF_ALGORITHMID,
                        KDF_PARTYUINFO,
                        KDF_PARTYVINFO,
                        KDF_SUPPPUBINFO,
                        KDF_SUPPPRIVINFO,
                    ])?;
                    [
                        get(KDF_ALGORITHMID)?,
                        get(KDF_PARTYUINFO)?,
                        get(KDF_PARTYVINFO)?,
                        params.get(KDF_SUPPPUBINFO).unwrap_or_default(),
                        params.get(KDF_SUPPPRIVINFO).unwrap_or_default(),
                    ]
                    .concat()
                };
                let mut out = Vec::with_capacity(count);
                for index in 1..=count.div_ceil(hash.len()) {
                    let i = (index as u32).to_be_bytes();
                    let block = if counter {
                        // SP 800-108 uses the requested length in bits.
                        let bits = ((count * 8) as u32).to_be_bytes();
                        hash.hmac(secret, &[&i[..], &fixed, &bits].concat())
                    } else {
                        hash.hash_slices(&[&i, secret, &fixed])
                    };
                    out.extend_from_slice(&block);
                }
                out.truncate(count);
                Ok(out)
            }
        }
    }
}

#[derive(Default)]
struct Parameters<'a> {
    values: Vec<(u32, &'a [u8])>,
}

impl<'a> Parameters<'a> {
    unsafe fn read(raw: *const c_void) -> Result<Self, i32> {
        let mut result = Self::default();
        if raw.is_null() {
            return Ok(result);
        }
        if inaccessible(raw as usize, 16, false).is_some() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let desc = raw.cast::<BcryptBufferDesc>().read_unaligned();
        if desc.ul_version != 0
            || desc.c_buffers > 21
            || (desc.c_buffers > 0
                && (desc.p_buffers.is_null()
                    || inaccessible(desc.p_buffers as usize, desc.c_buffers as usize * 16, false)
                        .is_some()))
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut total = 0usize;
        for index in 0..desc.c_buffers as usize {
            let buf = desc.p_buffers.add(index).read_unaligned();
            let size = buf.cb_buffer as usize;
            total += size;
            if result.get(buf.buffer_type).is_some()
                || (size != 0
                    && (buf.pv_buffer.is_null()
                        || inaccessible(buf.pv_buffer as usize, size, false).is_some()))
            {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if total > 16 * 1024 * 1024 {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            result
                .values
                .push((buf.buffer_type, bytes(buf.pv_buffer.cast(), buf.cb_buffer)));
        }
        Ok(result)
    }

    fn get(&self, kind: u32) -> Option<&'a [u8]> {
        self.values
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, bytes)| *bytes)
    }

    fn allow(&self, kinds: &[u32]) -> Result<(), i32> {
        if self.values.iter().all(|(k, _)| kinds.contains(k)) {
            Ok(())
        } else {
            Err(STATUS_INVALID_PARAMETER)
        }
    }

    fn one_of(&self, a: u32, b: u32) -> Result<&'a [u8], i32> {
        match (self.get(a), self.get(b)) {
            (Some(s), None) | (None, Some(s)) => Ok(s),
            _ => Err(STATUS_INVALID_PARAMETER),
        }
    }
}

fn capi(hash: Digest, mut digest: Vec<u8>, count: usize, force: bool) -> Result<Vec<u8>, i32> {
    if count == 0 || count > digest.len() * 2 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if count > digest.len() || force {
        let mut expanded = Vec::with_capacity(2 * digest.len());
        for mask in [0x36, 0x5c] {
            let mut block = [mask; 64];
            for (slot, value) in block.iter_mut().zip(&digest) {
                *slot ^= value;
            }
            expanded.extend(hash.hash(&block));
            erase(&mut block);
        }
        erase(&mut digest);
        digest = expanded;
    }
    digest.truncate(count);
    Ok(digest)
}

fn readable_handle<T>(h: *mut c_void) -> bool {
    !is_low_or_unaligned_handle(h)
        && (h as usize) % std::mem::align_of::<T>() == 0
        && inaccessible(h as usize, std::mem::size_of::<T>(), false).is_none()
}

pub unsafe extern "win64" fn BCryptDeriveKeyCapi(
    h_hash: *mut c_void,
    target: *mut c_void,
    out: *mut u8,
    count: u32,
    flags: u32,
) -> i32 {
    if !readable_handle::<Hash>(h_hash) {
        return STATUS_INVALID_HANDLE;
    }
    let Some(h) = hash_obj(h_hash) else {
        return STATUS_INVALID_HANDLE;
    };
    if h.finished {
        return STATUS_INVALID_HANDLE;
    }
    if flags != 0
        || out.is_null()
        || count == 0
        || count as usize > 2 * h.kind.len()
        || inaccessible(out as usize, count as usize, true).is_some()
    {
        return STATUS_INVALID_PARAMETER;
    }
    let HashKind::Digest(digest) = h.kind else {
        return STATUS_NOT_SUPPORTED;
    };
    if h.key.is_some() {
        return STATUS_NOT_SUPPORTED;
    }
    let expand = match target as usize {
        0 | 0x6601 | 0x6602 | 0x6801 => false, // no target, DES, RC2 or RC4
        0x6603 | 0x6609 | 0x660e..=0x6611 => true, // 3DES or AES
        _ => {
            if pseudo_alg(target).is_none() && !readable_handle::<Alg>(target) {
                return STATUS_INVALID_HANDLE;
            }
            let Some(a) = alg(target) else {
                return STATUS_INVALID_HANDLE;
            };
            let AlgKind::Symmetric(cipher) = a.kind else {
                return STATUS_NOT_SUPPORTED;
            };
            matches!(cipher, SymAlg::Aes | SymAlg::Des3 | SymAlg::Des3_112)
        }
    };
    let force = expand && !matches!(digest, Digest::Sha256 | Digest::Sha384 | Digest::Sha512);
    let mut value = match capi(digest, digest.hash(&h.data), count as usize, force) {
        Ok(bytes) => bytes,
        Err(status) => return status,
    };
    std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
    erase(&mut value);
    h.data.clear();
    h.finished = !h.reusable;
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BCryptKeyDerivation(
    h_key: *mut c_void,
    desc: *const c_void,
    out: *mut u8,
    count: u32,
    result: *mut u32,
    flags: u32,
) -> i32 {
    if !readable_handle::<Key>(h_key) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(k) = key(h_key) else {
        return STATUS_INVALID_PARAMETER;
    };
    let KeyData::Derivation(key) = &k.data else {
        return STATUS_NOT_SUPPORTED;
    };
    if out.is_null()
        || count == 0
        || result.is_null()
        || configuration::overlaps(result, out, count as usize)
        || inaccessible(result as usize, 4, true).is_some()
        || inaccessible(out as usize, count as usize, true).is_some()
    {
        return STATUS_INVALID_PARAMETER;
    }
    if count > 16 * 1024 * 1024 {
        return STATUS_INVALID_BUFFER_SIZE;
    }
    let mut value = match Parameters::read(desc).and_then(|p| key.derive(&p, count as usize, flags))
    {
        Err(status) => return status,
        Ok(bytes) => bytes,
    };
    std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
    erase(&mut value);
    result.write_unaligned(count);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn hex(input: &str) -> Vec<u8> {
        (0..input.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&input[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn capi_hash_consumes_only_after_valid_request() {
        unsafe {
            let mut h = null_mut();
            assert_eq!(
                BCryptCreateHash(0x31usize as _, &mut h, null_mut(), 0, null_mut(), 0, 0),
                0
            );
            let mut input = *b"abcde";
            assert_eq!(BCryptHashData(h, input.as_mut_ptr(), 5, 0), 0);
            let mut out = [0x5a; 42];
            let dest = out.as_mut_ptr().add(1);
            assert_eq!(
                BCryptDeriveKeyCapi(h, null_mut(), dest, 41, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                BCryptDeriveKeyCapi(h, null_mut(), dest, 40, 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, [0x5a; 42]);
            assert_eq!(BCryptDeriveKeyCapi(h, null_mut(), dest, 40, 0), 0);
            assert_eq!(&out[1..41], &hex("3fde2df74c9bc6f3de80058ce88337a4bedcc148805416f3122d0499f3cbebb66b9fe0a1f6443731"));
            assert_eq!((out[0], out[41]), (0x5a, 0x5a));
            assert_eq!(
                BCryptDeriveKeyCapi(h, null_mut(), dest, 20, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(BCryptHashData(h, null_mut(), 0, 0), STATUS_INVALID_HANDLE);
            assert_eq!(BCryptDestroyHash(h), 0);
        }
    }

    #[test]
    fn pbkdf2_unaligned_buffers_duplicate_and_failed_request_is_atomic() {
        unsafe {
            let mut h = null_mut();
            let mut k = null_mut();
            assert_eq!(
                BCryptGenerateSymmetricKey(
                    0x331usize as _,
                    &mut h,
                    null_mut(),
                    0,
                    b"password".as_ptr(),
                    8,
                    0
                ),
                0
            );
            assert_eq!(BCryptDuplicateKey(h, &mut k, null_mut(), 0, 0), 0);
            assert_eq!(BCryptDestroyKey(h), 0);
            let mut backing = [0u8; 74];
            let desc = backing.as_mut_ptr().add(1).cast::<BcryptBufferDesc>();
            let params = backing.as_mut_ptr().add(17).cast::<BcryptBuffer>();
            let count = backing.as_mut_ptr().add(65).cast::<u64>();
            count.write_unaligned(2);
            desc.write_unaligned(BcryptBufferDesc {
                ul_version: 0,
                c_buffers: 3,
                p_buffers: params,
            });
            let mut digest = wide_bytes("SHA1");
            params.write_unaligned(BcryptBuffer {
                cb_buffer: digest.len() as u32,
                buffer_type: KDF_HASH_ALGORITHM,
                pv_buffer: digest.as_mut_ptr().cast(),
            });
            params.add(1).write_unaligned(BcryptBuffer {
                cb_buffer: 4,
                buffer_type: KDF_SALT,
                pv_buffer: b"salt".as_ptr().cast_mut().cast(),
            });
            params.add(2).write_unaligned(BcryptBuffer {
                cb_buffer: 4,
                buffer_type: KDF_ITERATIONS,
                pv_buffer: count.cast(),
            });
            let mut out = [0xccu8; 27];
            let dest = out.as_mut_ptr().add(1);
            let used = dest.add(20).cast::<u32>();
            assert_eq!(
                BCryptKeyDerivation(k, desc.cast(), dest, 20, used, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, [0xcc; 27]);
            params.add(2).cast::<u32>().write_unaligned(8);
            assert_eq!(BCryptKeyDerivation(k, desc.cast(), dest, 20, used, 0), 0);
            // RFC 6070 case 2.
            assert_eq!(
                &out[1..21],
                &hex("ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957")
            );
            assert_eq!(used.read_unaligned(), 20);
            assert_eq!((out[0], out[25], out[26]), (0xcc, 0xcc, 0xcc));
            assert_eq!(BCryptDestroyKey(k), 0);
        }
    }

    #[test]
    fn hkdf_rfc5869_case_1_finalization_is_required() {
        let mut key = KdfKey::new(Algorithm::Hkdf, &[0x0b; 22]);
        let salt = hex("000102030405060708090a0b0c");
        let info = hex("f0f1f2f3f4f5f6f7f8f9");
        let params = Parameters {
            values: vec![(KDF_HKDF_INFO, &info)],
        };
        assert_eq!(key.set("HkdfHashAlgorithm", &wide_bytes("SHA256")), 0);
        assert_eq!(key.derive(&params, 42, 0), Err(STATUS_INVALID_PARAMETER));
        assert_eq!(key.set("HkdfSaltAndFinalize", &salt), 0);
        let expected = hex(
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865",
        );
        assert_eq!(key.derive(&params, 42, 0).unwrap(), expected);
        assert_eq!(
            key.derive(&params, 255 * 32 + 1, 0),
            Err(STATUS_INVALID_PARAMETER)
        );
        let mut prk = KdfKey::new(
            Algorithm::Hkdf,
            &hex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"),
        );
        assert_eq!(prk.set("HkdfHashAlgorithm", &wide_bytes("SHA256")), 0);
        assert_eq!(prk.set("HkdfPrkAndFinalize", &[]), 0);
        assert_eq!(prk.derive(&params, 42, 0).unwrap(), expected);
    }

    #[test]
    fn counter_concat_and_tls_vectors() {
        let digest = wide_bytes("SHA256");
        let hash = (KDF_HASH_ALGORITHM, digest.as_slice());
        let params = Parameters {
            values: vec![hash, (KDF_LABEL, b"label"), (KDF_CONTEXT, b"seed")],
        };
        let key = KdfKey::new(Algorithm::Counter, b"abcde");
        assert_eq!(
            key.derive(&params, 32, 0).unwrap(),
            hex("8a3345c1613d2f93c123188e90c67ce97215839a0ff1801f02f7568deb602213")
        );
        let params = Parameters {
            values: vec![hash, (KDF_GENERIC, b"labelseed")],
        };
        let key = KdfKey::new(Algorithm::Concat, b"abcde");
        assert_eq!(
            key.derive(&params, 32, 0).unwrap(),
            hex("311433b9b9e7b473ea42ad7f050aefbe35089cec24af0f3f8ead0ff963929de8")
        );
        let params = Parameters {
            values: vec![
                hash,
                (KDF_TLS_PRF_LABEL, b"label"),
                (KDF_TLS_PRF_SEED, b"seed"),
            ],
        };
        let key = KdfKey::new(Algorithm::Tls11, b"abcde");
        assert_eq!(
            key.derive(&params, 16, 0).unwrap(),
            hex("8afeb45509ed5b5775fc52cdb079e10d")
        );
        let key = KdfKey::new(Algorithm::Tls12, b"abcde");
        assert_eq!(
            key.derive(&params, 32, 0).unwrap(),
            hex("14a9db4b9fc12668a3723995e8571c8e71ea76330f84b4dfcd94af13bb9fe9c1")
        );
        unsafe {
            assert_eq!(
                BCryptKeyDerivation(null_mut(), null(), null_mut(), 0, null_mut(), 0),
                STATUS_INVALID_PARAMETER
            );
        }
    }
}
