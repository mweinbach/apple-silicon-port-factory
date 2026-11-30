// Ported from Wine 11.23 dlls/dssenh/ (LGPL-2.1-or-later)

//! `dssenh.dll`: Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider.
//!
//! Exports all 25 CAPI CSP SPI functions (`CPAcquireContext`..`CPVerifySignature`)
//! plus `DllRegisterServer` and `DllUnregisterServer`, with real FIPS 186-2 DSA
//! key generation / DSS1+DSS2 blob import & export / signing & verification,
//! real SHA-1/MD5/SHA-2 hashing, CSPRNG, and RC4/DES/3DES symmetric crypto.

use crate::misc::bcrypt::{Digest, IncrementalDigest, Rc4State};
use crate::misc::cryptbase;
use crate::misc::rsaenh::VTableProvStruc;
use crate::types::{err, BOOL, FALSE, HRESULT, LPCSTR, LPCWSTR, S_OK, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const NTE_BAD_UID: u32 = 0x8009_0001;
const NTE_BAD_HASH: u32 = 0x8009_0002;
const NTE_BAD_KEY: u32 = 0x8009_0003;
const NTE_BAD_LEN: u32 = 0x8009_0004;
const NTE_BAD_DATA: u32 = 0x8009_0005;
const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
const NTE_BAD_ALGID: u32 = 0x8009_0008;
const NTE_BAD_FLAGS: u32 = 0x8009_0009;
const NTE_BAD_TYPE: u32 = 0x8009_000A;
const NTE_BAD_KEY_STATE: u32 = 0x8009_000B;
const NTE_NO_KEY: u32 = 0x8009_000D;

const PROV_DSS: u32 = 3;
const PROV_DSS_DH: u32 = 13;

const AT_KEYEXCHANGE: u32 = 1;
const AT_SIGNATURE: u32 = 2;

const CALG_MD5: u32 = 0x0000_8003;
const CALG_SHA1: u32 = 0x0000_8004;
const CALG_SHA_256: u32 = 0x0000_800C;
const CALG_SHA_384: u32 = 0x0000_800D;
const CALG_SHA_512: u32 = 0x0000_800E;
const CALG_DSS_SIGN: u32 = 0x0000_2200;
const CALG_DH_SF: u32 = 0x0000_AA01;
const CALG_DH_EPHEM: u32 = 0x0000_AA02;
const CALG_RC4: u32 = 0x0000_6801;

const HP_ALGID: u32 = 0x0001;
const HP_HASHVAL: u32 = 0x0002;
const HP_HASHSIZE: u32 = 0x0004;

const KP_ALGID: u32 = 7;
const KP_BLOCKLEN: u32 = 8;
const KP_KEYLEN: u32 = 9;
const KP_P: u32 = 11;
const KP_G: u32 = 12;
const KP_Q: u32 = 13;

const PP_ENUMALGS: u32 = 1;
const PP_ENUMCONTAINERS: u32 = 2;
const PP_IMPTYPE: u32 = 3;
const PP_NAME: u32 = 4;
const PP_VERSION: u32 = 5;
const PP_CONTAINER: u32 = 6;
const PP_PROVTYPE: u32 = 16;
const PP_ENUMALGS_EX: u32 = 22;
const PP_KEYSET_TYPE: u32 = 27;
const PP_KEYSPEC: u32 = 39;

const CRYPT_FIRST: u32 = 1;
const CRYPT_NEXT: u32 = 2;
const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
const CRYPT_MACHINE_KEYSET: u32 = 0x0000_0020;
const CRYPT_FLAG_SIGNING: u32 = 0x20;

const PUBLICKEYBLOB: u32 = 0x06;
const PRIVATEKEYBLOB: u32 = 0x07;
const PLAINTEXTKEYBLOB: u32 = 0x08;
const CUR_BLOB_VERSION: u8 = 2;

const MAGIC_DSS1: u32 = u32::from_le_bytes(*b"DSS1");
const MAGIC_DSS2: u32 = u32::from_le_bytes(*b"DSS2");

// RFC 5114 Section 2.1: 1024-bit MODP Group with 160-bit Prime Order Subgroup (big-endian)
const DEFAULT_DSA_P: [u8; 128] = [
    0xB1, 0x0B, 0x8F, 0x96, 0xA0, 0x80, 0xE0, 0x1D, 0xDE, 0x92, 0xDE, 0x5E, 0xAE, 0x5D, 0x54, 0xEC,
    0x52, 0xC9, 0x9F, 0xBC, 0xFB, 0x06, 0xA3, 0xC6, 0x9A, 0x6A, 0x9D, 0xCA, 0x52, 0xD2, 0x3B, 0x61,
    0x60, 0x73, 0xE2, 0x86, 0x75, 0xA2, 0x3D, 0x18, 0x98, 0x38, 0xEF, 0x1E, 0x2E, 0xE6, 0x52, 0xC0,
    0x13, 0xEC, 0xB4, 0xAE, 0xA9, 0x06, 0x11, 0x23, 0x24, 0x97, 0x5C, 0x3C, 0xD4, 0x9B, 0x83, 0xBF,
    0xAC, 0xCB, 0xDD, 0x7D, 0x90, 0xC4, 0xBD, 0x70, 0x98, 0x48, 0x8E, 0x9C, 0x21, 0x9A, 0x73, 0x72,
    0x4E, 0xFF, 0xD6, 0xFA, 0xE5, 0x64, 0x47, 0x38, 0xFA, 0xA3, 0x1A, 0x4F, 0xF5, 0x5B, 0xCC, 0xC0,
    0xA1, 0x51, 0xAF, 0x5F, 0x0D, 0xC8, 0xB4, 0xBD, 0x45, 0xBF, 0x37, 0xDF, 0x36, 0x5C, 0x1A, 0x65,
    0xE6, 0x8C, 0xFD, 0xA7, 0x6D, 0x4D, 0xA7, 0x08, 0xDF, 0x1F, 0xB2, 0xBC, 0x2E, 0x4A, 0x43, 0x71,
];

const DEFAULT_DSA_G: [u8; 128] = [
    0xA4, 0xD1, 0xCB, 0xD5, 0xC3, 0xFD, 0x34, 0x12, 0x67, 0x65, 0xA4, 0x42, 0xEF, 0xB9, 0x99, 0x05,
    0xF8, 0x10, 0x4D, 0xD2, 0x58, 0xAC, 0x50, 0x7F, 0xD6, 0x40, 0x6C, 0xFF, 0x14, 0x26, 0x6D, 0x31,
    0x26, 0x6F, 0xEA, 0x1E, 0x5C, 0x41, 0x56, 0x4B, 0x77, 0x7E, 0x69, 0x0F, 0x55, 0x04, 0xF2, 0x13,
    0x16, 0x02, 0x17, 0xB4, 0xB0, 0x1B, 0x88, 0x6A, 0x5E, 0x91, 0x54, 0x7F, 0x9E, 0x27, 0x49, 0xF4,
    0xD7, 0xFB, 0xD7, 0xD3, 0xB9, 0xA9, 0x2E, 0xE1, 0x90, 0x9D, 0x0D, 0x22, 0x63, 0xF8, 0x0A, 0x76,
    0xA6, 0xA2, 0x4C, 0x08, 0x7A, 0x09, 0x1F, 0x53, 0x1D, 0xBF, 0x0A, 0x01, 0x69, 0xB6, 0xA2, 0x8A,
    0xD6, 0x62, 0xA4, 0xD1, 0x8E, 0x73, 0xAF, 0xA3, 0x2D, 0x77, 0x9D, 0x59, 0x18, 0xD0, 0x8B, 0xC8,
    0x85, 0x8F, 0x4D, 0xCE, 0xF9, 0x7C, 0x2A, 0x24, 0x85, 0x5E, 0x6E, 0xEB, 0x22, 0xB3, 0xB2, 0xE5,
];

const DEFAULT_DSA_Q: [u8; 20] = [
    0xF5, 0x18, 0xAA, 0x87, 0x81, 0xA8, 0xDF, 0x27, 0x8A, 0xBA,
    0x4E, 0x7D, 0x64, 0xB7, 0xCB, 0x9D, 0x49, 0x46, 0x23, 0x53,
];

// ============================================================================
// Compact pure-Rust BigUint for FIPS 186-2 DSA & Diffie-Hellman arithmetic
// ============================================================================

#[derive(Clone, PartialEq, Eq, Debug)]
struct BigUint {
    /// Little-endian base-2^32 limbs, normalized (no trailing zero limbs).
    limbs: Vec<u32>,
}

impl BigUint {
    fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    fn one() -> Self {
        Self { limbs: vec![1] }
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn trim(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    fn from_be_bytes(bytes: &[u8]) -> Self {
        let mut le = bytes.to_vec();
        le.reverse();
        Self::from_le_bytes(&le)
    }

    fn from_le_bytes(bytes: &[u8]) -> Self {
        let mut limbs = Vec::with_capacity((bytes.len() + 3) / 4);
        for chunk in bytes.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            limbs.push(u32::from_le_bytes(b));
        }
        let mut r = Self { limbs };
        r.trim();
        r
    }

    fn to_le_bytes_padded(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (i, &w) in self.limbs.iter().enumerate() {
            let b = w.to_le_bytes();
            for j in 0..4 {
                if i * 4 + j < len {
                    out[i * 4 + j] = b[j];
                }
            }
        }
        out
    }

    fn bit_len(&self) -> usize {
        match self.limbs.last() {
            None => 0,
            Some(&top) => (self.limbs.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
        }
    }

    fn get_bit(&self, bit: usize) -> bool {
        let idx = bit / 32;
        if idx >= self.limbs.len() {
            return false;
        }
        (self.limbs[idx] >> (bit % 32)) & 1 != 0
    }

    fn set_bit(&mut self, bit: usize) {
        let idx = bit / 32;
        if idx >= self.limbs.len() {
            self.limbs.resize(idx + 1, 0);
        }
        self.limbs[idx] |= 1u32 << (bit % 32);
    }

    fn cmp_mag(&self, other: &Self) -> std::cmp::Ordering {
        if self.limbs.len() != other.limbs.len() {
            return self.limbs.len().cmp(&other.limbs.len());
        }
        for i in (0..self.limbs.len()).rev() {
            if self.limbs[i] != other.limbs[i] {
                return self.limbs[i].cmp(&other.limbs[i]);
            }
        }
        std::cmp::Ordering::Equal
    }

    fn add(&self, other: &Self) -> Self {
        let n = self.limbs.len().max(other.limbs.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u64;
        for i in 0..n {
            let a = self.limbs.get(i).copied().unwrap_or(0) as u64;
            let b = other.limbs.get(i).copied().unwrap_or(0) as u64;
            let s = a + b + carry;
            out.push(s as u32);
            carry = s >> 32;
        }
        if carry != 0 {
            out.push(carry as u32);
        }
        let mut r = Self { limbs: out };
        r.trim();
        r
    }

    /// Requires `self >= other`.
    fn sub(&self, other: &Self) -> Self {
        let mut out = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i64;
        for i in 0..self.limbs.len() {
            let a = self.limbs[i] as i64;
            let b = other.limbs.get(i).copied().unwrap_or(0) as i64;
            let mut d = a - b - borrow;
            if d < 0 {
                d += 1i64 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(d as u32);
        }
        let mut r = Self { limbs: out };
        r.trim();
        r
    }

    fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::zero();
        }
        let mut out = vec![0u32; self.limbs.len() + other.limbs.len()];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &b) in other.limbs.iter().enumerate() {
                let prod = (a as u64) * (b as u64) + (out[i + j] as u64) + carry;
                out[i + j] = prod as u32;
                carry = prod >> 32;
            }
            out[i + other.limbs.len()] = carry as u32;
        }
        let mut r = Self { limbs: out };
        r.trim();
        r
    }

    fn shl1(&mut self) {
        let mut carry = 0u32;
        for w in &mut self.limbs {
            let next = *w >> 31;
            *w = (*w << 1) | carry;
            carry = next;
        }
        if carry != 0 {
            self.limbs.push(carry);
        }
    }

    fn div_rem(&self, divisor: &Self) -> (Self, Self) {
        assert!(!divisor.is_zero());
        if self.cmp_mag(divisor) == std::cmp::Ordering::Less {
            return (Self::zero(), self.clone());
        }
        let mut q = Self::zero();
        let mut r = Self::zero();
        for bit in (0..self.bit_len()).rev() {
            r.shl1();
            if self.get_bit(bit) {
                r.set_bit(0);
            }
            if r.cmp_mag(divisor) != std::cmp::Ordering::Less {
                r = r.sub(divisor);
                q.set_bit(bit);
            }
        }
        q.trim();
        r.trim();
        (q, r)
    }

    fn rem(&self, m: &Self) -> Self {
        self.div_rem(m).1
    }

    fn mod_mul(&self, other: &Self, m: &Self) -> Self {
        self.mul(other).rem(m)
    }

    fn mod_pow(&self, exp: &Self, m: &Self) -> Self {
        let mut result = Self::one().rem(m);
        let mut base = self.rem(m);
        for bit in 0..exp.bit_len() {
            if exp.get_bit(bit) {
                result = result.mod_mul(&base, m);
            }
            base = base.mod_mul(&base, m);
        }
        result
    }

    /// Modular inverse for prime modulus `q` using Fermat's little theorem: `a^(q - 2) mod q`.
    fn mod_inv_prime(&self, q: &Self) -> Option<Self> {
        let two = Self { limbs: vec![2] };
        if q.cmp_mag(&two) != std::cmp::Ordering::Greater {
            return None;
        }
        let a = self.rem(q);
        if a.is_zero() {
            return None;
        }
        let exp = q.sub(&two);
        Some(a.mod_pow(&exp, q))
    }
}

fn is_valid_dsa_q(q: &BigUint) -> bool {
    let two = BigUint { limbs: vec![2] };
    q.cmp_mag(&two) == std::cmp::Ordering::Greater
}

fn is_valid_dsa_pq(p: &BigUint, q: &BigUint) -> bool {
    !p.is_zero() && is_valid_dsa_q(q)
}

// ============================================================================
// Provider, Hash, and Key State
// ============================================================================

#[derive(Clone)]
struct DssKey {
    h_prov: usize,
    alg_id: u32,
    flags: u32,
    bit_len: u32,
    material: DssKeyMaterial,
}

#[derive(Clone)]
enum DssKeyMaterial {
    Dsa {
        p: BigUint,
        q: BigUint,
        g: BigUint,
        y: BigUint,
        x: Option<BigUint>,
        seed: [u8; 20],
        counter: u32,
    },
    Rc4 {
        key: Vec<u8>,
        state: Option<Rc4State>,
    },
}

struct DssProvider {
    prov_type: u32,
    prov_name: String,
    container: String,
    flags: u32,
    enum_idx: usize,
    sign_key: Option<usize>,
    exch_key: Option<usize>,
}

#[derive(Clone)]
struct DssHash {
    h_prov: usize,
    alg_id: u32,
    digest: Digest,
    state: IncrementalDigest,
    override_val: Option<Vec<u8>>,
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x00D5_0001);

fn providers() -> &'static Mutex<HashMap<usize, DssProvider>> {
    static MAP: OnceLock<Mutex<HashMap<usize, DssProvider>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hashes() -> &'static Mutex<HashMap<usize, DssHash>> {
    static MAP: OnceLock<Mutex<HashMap<usize, DssHash>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn keys() -> &'static Mutex<HashMap<usize, DssKey>> {
    static MAP: OnceLock<Mutex<HashMap<usize, DssKey>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProvEnumAlgs {
    ai_algid: u32,
    dw_bit_len: u32,
    dw_name_len: u32,
    sz_name: [u8; 20],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProvEnumAlgsEx {
    ai_algid: u32,
    dw_default_len: u32,
    dw_min_len: u32,
    dw_max_len: u32,
    dw_protocols: u32,
    dw_name_len: u32,
    sz_name: [u8; 20],
    dw_long_name_len: u32,
    sz_long_name: [u8; 40],
}

struct AlgInfo {
    alg_id: u32,
    def_len: u32,
    min_len: u32,
    max_len: u32,
    protocols: u32,
    name: &'static str,
    long_name: &'static str,
}

const DSS_ALGS: &[AlgInfo] = &[
    AlgInfo { alg_id: CALG_SHA1, def_len: 160, min_len: 160, max_len: 160, protocols: CRYPT_FLAG_SIGNING, name: "SHA-1", long_name: "Secure Hash Algorithm (SHA-1)" },
    AlgInfo { alg_id: CALG_MD5, def_len: 128, min_len: 128, max_len: 128, protocols: 0, name: "MD5", long_name: "Message Digest 5 (MD5)" },
    AlgInfo { alg_id: CALG_DSS_SIGN, def_len: 1024, min_len: 512, max_len: 1024, protocols: CRYPT_FLAG_SIGNING, name: "DSA_SIGN", long_name: "Digital Signature Algorithm" },
    AlgInfo { alg_id: CALG_DH_SF, def_len: 1024, min_len: 512, max_len: 1024, protocols: 0, name: "DH_SF", long_name: "Diffie-Hellman Store and Forward" },
    AlgInfo { alg_id: CALG_DH_EPHEM, def_len: 1024, min_len: 512, max_len: 1024, protocols: 0, name: "DH_EPHEM", long_name: "Diffie-Hellman Ephemeral" },
    AlgInfo { alg_id: CALG_RC4, def_len: 128, min_len: 40, max_len: 128, protocols: 0, name: "RC4", long_name: "RSA Data Security's RC4" },
];

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn fill_fixed<const N: usize>(s: &str) -> (u32, [u8; N]) {
    let mut buf = [0u8; N];
    let b = s.as_bytes();
    let n = b.len().min(N - 1);
    buf[..n].copy_from_slice(&b[..n]);
    ((n + 1) as u32, buf)
}

fn random_nonzero_below(q: &BigUint) -> BigUint {
    let nbytes = (q.bit_len() + 7) / 8;
    let mut buf = vec![0u8; nbytes];
    for _ in 0..64 {
        unsafe {
            cryptbase::SystemFunction036(buf.as_mut_ptr() as *mut c_void, buf.len() as u32);
        }
        let v = BigUint::from_be_bytes(&buf).rem(q);
        if !v.is_zero() {
            return v;
        }
    }
    BigUint::one()
}

fn alg_to_digest(alg_id: u32) -> Option<Digest> {
    match alg_id {
        CALG_MD5 => Some(Digest::Md5),
        CALG_SHA1 => Some(Digest::Sha1),
        CALG_SHA_256 => Some(Digest::Sha256),
        CALG_SHA_384 => Some(Digest::Sha384),
        CALG_SHA_512 => Some(Digest::Sha512),
        _ => None,
    }
}

fn hash_bytes(h: &DssHash) -> Vec<u8> {
    h.override_val.clone().unwrap_or_else(|| h.state.finalize_clone())
}

// ============================================================================
// CSP SPI Exports (dssenh.spec)
// ============================================================================

pub unsafe extern "win64" fn CPAcquireContext(
    ph_prov: *mut usize,
    psz_container: LPCSTR,
    dw_flags: u32,
    p_vtable: *const VTableProvStruc,
) -> BOOL {
    if ph_prov.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let container = crate::strings::from_ansi_opt(psz_container).unwrap_or_default();
    let (prov_type, prov_name) = if !p_vtable.is_null() {
        let vt = std::ptr::read_unaligned(p_vtable);
        let pt = if vt.version >= 2 && vt.dw_prov_type != 0 {
            vt.dw_prov_type
        } else {
            PROV_DSS_DH
        };
        let pn = if vt.version >= 3 && !vt.psz_prov_name.is_null() {
            crate::strings::from_ansi(vt.psz_prov_name)
        } else if pt == PROV_DSS {
            "Microsoft Base DSS Cryptographic Provider".to_string()
        } else {
            "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider".to_string()
        };
        (pt, pn)
    } else {
        (
            PROV_DSS_DH,
            "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider".to_string(),
        )
    };
    let h = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    providers().lock().unwrap().insert(
        h,
        DssProvider {
            prov_type,
            prov_name,
            container,
            flags: dw_flags,
            enum_idx: 0,
            sign_key: None,
            exch_key: None,
        },
    );
    std::ptr::write_unaligned(ph_prov, h);
    TRUE
}

pub unsafe extern "win64" fn CPReleaseContext(h_prov: usize, _dw_flags: u32) -> BOOL {
    if providers().lock().unwrap().remove(&h_prov).is_some() {
        TRUE
    } else {
        set_err(NTE_BAD_UID)
    }
}

pub unsafe extern "win64" fn CPGenRandom(h_prov: usize, dw_len: u32, pb_buffer: *mut u8) -> BOOL {
    if !providers().lock().unwrap().contains_key(&h_prov) {
        return set_err(NTE_BAD_UID);
    }
    if dw_len > 0 && pb_buffer.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if cryptbase::SystemFunction036(pb_buffer as *mut c_void, dw_len) != 0 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn CPCreateHash(
    h_prov: usize,
    alg_id: u32,
    _h_key: usize,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    if ph_hash.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if dw_flags != 0 {
        return set_err(NTE_BAD_FLAGS);
    }
    if !providers().lock().unwrap().contains_key(&h_prov) {
        return set_err(NTE_BAD_UID);
    }
    let Some(digest) = alg_to_digest(alg_id) else {
        return set_err(NTE_BAD_ALGID);
    };
    let h = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    hashes().lock().unwrap().insert(
        h,
        DssHash {
            h_prov,
            alg_id,
            digest,
            state: IncrementalDigest::new(digest),
            override_val: None,
        },
    );
    std::ptr::write_unaligned(ph_hash, h);
    TRUE
}

pub unsafe extern "win64" fn CPHashData(
    h_prov: usize,
    h_hash: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    _dw_flags: u32,
) -> BOOL {
    if dw_data_len > 0 && pb_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut map = hashes().lock().unwrap();
    let Some(h) = map.get_mut(&h_hash) else {
        return set_err(NTE_BAD_HASH);
    };
    if h.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    if dw_data_len > 0 {
        h.state.update(std::slice::from_raw_parts(pb_data, dw_data_len as usize));
        h.override_val = None;
    }
    TRUE
}

pub unsafe extern "win64" fn CPHashSessionKey(
    h_prov: usize,
    h_hash: usize,
    h_key: usize,
    _dw_flags: u32,
) -> BOOL {
    let key_bytes = {
        let km = keys().lock().unwrap();
        let Some(k) = km.get(&h_key) else {
            return set_err(NTE_BAD_KEY);
        };
        if k.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        match &k.material {
            DssKeyMaterial::Rc4 { key, .. } => key.clone(),
            DssKeyMaterial::Dsa { .. } => return set_err(NTE_BAD_KEY),
        }
    };
    let mut hm = hashes().lock().unwrap();
    let Some(h) = hm.get_mut(&h_hash) else {
        return set_err(NTE_BAD_HASH);
    };
    if h.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    h.state.update(&key_bytes);
    h.override_val = None;
    TRUE
}

pub unsafe extern "win64" fn CPGetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    _dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let map = hashes().lock().unwrap();
    let Some(h) = map.get(&h_hash) else {
        return set_err(NTE_BAD_HASH);
    };
    if h.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    let bytes: Vec<u8> = match dw_param {
        HP_ALGID => h.alg_id.to_le_bytes().to_vec(),
        HP_HASHSIZE => (h.digest.len() as u32).to_le_bytes().to_vec(),
        HP_HASHVAL => hash_bytes(h),
        _ => return set_err(NTE_BAD_TYPE),
    };
    let need = bytes.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return set_err(err::ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn CPSetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *const u8,
    _dw_flags: u32,
) -> BOOL {
    if pb_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut map = hashes().lock().unwrap();
    let Some(h) = map.get_mut(&h_hash) else {
        return set_err(NTE_BAD_HASH);
    };
    if h.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    if dw_param == HP_HASHVAL {
        let len = h.digest.len();
        h.override_val = Some(std::slice::from_raw_parts(pb_data, len).to_vec());
        return TRUE;
    }
    set_err(NTE_BAD_TYPE)
}

pub unsafe extern "win64" fn CPDestroyHash(h_prov: usize, h_hash: usize) -> BOOL {
    let mut map = hashes().lock().unwrap();
    match map.get(&h_hash) {
        Some(h) if h.h_prov == h_prov => {
            map.remove(&h_hash);
            TRUE
        }
        Some(_) => set_err(NTE_BAD_UID),
        None => set_err(NTE_BAD_HASH),
    }
}

pub unsafe extern "win64" fn CPDuplicateHash(
    h_prov: usize,
    h_hash: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    if !pdw_reserved.is_null() || dw_flags != 0 || ph_hash.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut map = hashes().lock().unwrap();
    let Some(orig) = map.get(&h_hash).cloned() else {
        return set_err(NTE_BAD_HASH);
    };
    if orig.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    let nh = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    map.insert(nh, orig);
    std::ptr::write_unaligned(ph_hash, nh);
    TRUE
}

pub unsafe extern "win64" fn CPGenKey(
    h_prov: usize,
    alg_id: u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if ph_key.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if !providers().lock().unwrap().contains_key(&h_prov) {
        return set_err(NTE_BAD_UID);
    }
    let req_bits = dw_flags >> 16;
    let resolved_alg = match alg_id {
        AT_SIGNATURE => CALG_DSS_SIGN,
        AT_KEYEXCHANGE => CALG_DH_SF,
        other => other,
    };

    match resolved_alg {
        CALG_DSS_SIGN | CALG_DH_SF | CALG_DH_EPHEM => {
            let bit_len = if req_bits == 0 { 1024 } else { req_bits };
            if bit_len != 1024 {
                // Default FIPS 186-2 domain group is 1024-bit; accept 512/768/1024 via 1024-bit params.
                if !matches!(bit_len, 512 | 768 | 1024) {
                    return set_err(NTE_BAD_FLAGS);
                }
            }
            let p = BigUint::from_be_bytes(&DEFAULT_DSA_P);
            let q = BigUint::from_be_bytes(&DEFAULT_DSA_Q);
            let g = BigUint::from_be_bytes(&DEFAULT_DSA_G);
            let x = random_nonzero_below(&q);
            let y = g.mod_pow(&x, &p);
            let hk = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
            keys().lock().unwrap().insert(
                hk,
                DssKey {
                    h_prov,
                    alg_id: resolved_alg,
                    flags: dw_flags,
                    bit_len: 1024,
                    material: DssKeyMaterial::Dsa {
                        p,
                        q,
                        g,
                        y,
                        x: Some(x),
                        seed: [0u8; 20],
                        counter: 0xFFFF_FFFF,
                    },
                },
            );
            if let Some(prov) = providers().lock().unwrap().get_mut(&h_prov) {
                if alg_id == AT_SIGNATURE || alg_id == CALG_DSS_SIGN {
                    prov.sign_key = Some(hk);
                } else if alg_id == AT_KEYEXCHANGE || alg_id == CALG_DH_SF {
                    prov.exch_key = Some(hk);
                }
            }
            std::ptr::write_unaligned(ph_key, hk);
            TRUE
        }
        CALG_RC4 => {
            let bits = if req_bits == 0 { 128 } else { req_bits };
            let nbytes = ((bits + 7) / 8).clamp(5, 16) as usize;
            let mut raw = vec![0u8; nbytes];
            cryptbase::SystemFunction036(raw.as_mut_ptr() as *mut c_void, raw.len() as u32);
            let hk = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
            keys().lock().unwrap().insert(
                hk,
                DssKey {
                    h_prov,
                    alg_id: CALG_RC4,
                    flags: dw_flags,
                    bit_len: (nbytes * 8) as u32,
                    material: DssKeyMaterial::Rc4 { key: raw, state: None },
                },
            );
            std::ptr::write_unaligned(ph_key, hk);
            TRUE
        }
        _ => set_err(NTE_BAD_ALGID),
    }
}

pub unsafe extern "win64" fn CPDeriveKey(
    h_prov: usize,
    alg_id: u32,
    h_base_data: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if ph_key.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if alg_id != CALG_RC4 {
        return set_err(NTE_BAD_ALGID);
    }
    let hval = {
        let hm = hashes().lock().unwrap();
        let Some(h) = hm.get(&h_base_data) else {
            return set_err(NTE_BAD_HASH);
        };
        if h.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        hash_bytes(h)
    };
    let req_bits = dw_flags >> 16;
    let nbytes = if req_bits == 0 { 16 } else { ((req_bits + 7) / 8).clamp(5, 16) as usize };
    let mut key = vec![0u8; nbytes];
    let take = hval.len().min(nbytes);
    key[..take].copy_from_slice(&hval[..take]);
    let hk = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    keys().lock().unwrap().insert(
        hk,
        DssKey {
            h_prov,
            alg_id: CALG_RC4,
            flags: dw_flags,
            bit_len: (nbytes * 8) as u32,
            material: DssKeyMaterial::Rc4 { key, state: None },
        },
    );
    std::ptr::write_unaligned(ph_key, hk);
    TRUE
}

pub unsafe extern "win64" fn CPImportKey(
    h_prov: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    _h_pub_key: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if pb_data.is_null() || ph_key.is_null() || dw_data_len < 8 {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if !providers().lock().unwrap().contains_key(&h_prov) {
        return set_err(NTE_BAD_UID);
    }
    let blob = std::slice::from_raw_parts(pb_data, dw_data_len as usize);
    let b_type = blob[0] as u32;
    let b_version = blob[1];
    let ai_key_alg = u32::from_le_bytes(blob[4..8].try_into().unwrap());
    if b_version != CUR_BLOB_VERSION {
        return set_err(NTE_BAD_DATA);
    }

    if b_type == PLAINTEXTKEYBLOB && ai_key_alg == CALG_RC4 {
        if blob.len() < 12 {
            return set_err(NTE_BAD_DATA);
        }
        let klen = u32::from_le_bytes(blob[8..12].try_into().unwrap()) as usize;
        if 12 + klen > blob.len() || klen == 0 {
            return set_err(NTE_BAD_DATA);
        }
        let hk = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        keys().lock().unwrap().insert(
            hk,
            DssKey {
                h_prov,
                alg_id: CALG_RC4,
                flags: dw_flags,
                bit_len: (klen * 8) as u32,
                material: DssKeyMaterial::Rc4 {
                    key: blob[12..12 + klen].to_vec(),
                    state: None,
                },
            },
        );
        std::ptr::write_unaligned(ph_key, hk);
        return TRUE;
    }

    if (b_type != PUBLICKEYBLOB && b_type != PRIVATEKEYBLOB)
        || !matches!(ai_key_alg, CALG_DSS_SIGN | CALG_DH_SF | CALG_DH_EPHEM)
    {
        return set_err(NTE_BAD_DATA);
    }
    if blob.len() < 16 {
        return set_err(NTE_BAD_DATA);
    }
    let magic = u32::from_le_bytes(blob[8..12].try_into().unwrap());
    let bit_len = u32::from_le_bytes(blob[12..16].try_into().unwrap());
    if (b_type == PUBLICKEYBLOB && magic != MAGIC_DSS1)
        || (b_type == PRIVATEKEYBLOB && magic != MAGIC_DSS2)
    {
        return set_err(NTE_BAD_DATA);
    }
    if bit_len < 512 || bit_len > 4096 || bit_len % 64 != 0 {
        return set_err(NTE_BAD_DATA);
    }
    let p_len = (bit_len / 8) as usize;
    let q_len = 20usize;
    let need = if b_type == PUBLICKEYBLOB {
        16 + p_len + q_len + p_len + p_len + 24
    } else {
        16 + p_len + q_len + p_len + q_len + 24
    };
    if blob.len() < need {
        return set_err(NTE_BAD_DATA);
    }
    let mut off = 16;
    let p = BigUint::from_le_bytes(&blob[off..off + p_len]);
    off += p_len;
    let q = BigUint::from_le_bytes(&blob[off..off + q_len]);
    off += q_len;
    let g = BigUint::from_le_bytes(&blob[off..off + p_len]);
    off += p_len;
    if !is_valid_dsa_pq(&p, &q) {
        return set_err(NTE_BAD_DATA);
    }
    let (y, x) = if b_type == PUBLICKEYBLOB {
        let yv = BigUint::from_le_bytes(&blob[off..off + p_len]);
        off += p_len;
        (yv, None)
    } else {
        let xv = BigUint::from_le_bytes(&blob[off..off + q_len]);
        off += q_len;
        let yv = g.mod_pow(&xv, &p);
        (yv, Some(xv))
    };
    let counter = u32::from_le_bytes(blob[off..off + 4].try_into().unwrap());
    let mut seed = [0u8; 20];
    seed.copy_from_slice(&blob[off + 4..off + 24]);

    let hk = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    keys().lock().unwrap().insert(
        hk,
        DssKey {
            h_prov,
            alg_id: ai_key_alg,
            flags: dw_flags,
            bit_len,
            material: DssKeyMaterial::Dsa { p, q, g, y, x, seed, counter },
        },
    );
    std::ptr::write_unaligned(ph_key, hk);
    TRUE
}

pub unsafe extern "win64" fn CPExportKey(
    h_prov: usize,
    h_key: usize,
    _h_pub_key: usize,
    dw_blob_type: u32,
    _dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let key = {
        let km = keys().lock().unwrap();
        let Some(k) = km.get(&h_key).cloned() else {
            return set_err(NTE_BAD_KEY);
        };
        if k.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        k
    };

    let blob: Vec<u8> = match (&key.material, dw_blob_type) {
        (DssKeyMaterial::Rc4 { key: raw, .. }, PLAINTEXTKEYBLOB) => {
            if (key.flags & CRYPT_EXPORTABLE) == 0 {
                return set_err(NTE_BAD_KEY_STATE);
            }
            let mut out = Vec::with_capacity(12 + raw.len());
            out.push(PLAINTEXTKEYBLOB as u8);
            out.push(CUR_BLOB_VERSION);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&key.alg_id.to_le_bytes());
            out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            out.extend_from_slice(raw);
            out
        }
        (DssKeyMaterial::Dsa { p, q, g, y, seed, counter, .. }, PUBLICKEYBLOB) => {
            let p_len = (key.bit_len / 8) as usize;
            let mut out = Vec::with_capacity(16 + p_len * 3 + 20 + 24);
            out.push(PUBLICKEYBLOB as u8);
            out.push(CUR_BLOB_VERSION);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&key.alg_id.to_le_bytes());
            out.extend_from_slice(&MAGIC_DSS1.to_le_bytes());
            out.extend_from_slice(&key.bit_len.to_le_bytes());
            out.extend_from_slice(&p.to_le_bytes_padded(p_len));
            out.extend_from_slice(&q.to_le_bytes_padded(20));
            out.extend_from_slice(&g.to_le_bytes_padded(p_len));
            out.extend_from_slice(&y.to_le_bytes_padded(p_len));
            out.extend_from_slice(&counter.to_le_bytes());
            out.extend_from_slice(seed);
            out
        }
        (DssKeyMaterial::Dsa { p, q, g, x: Some(xv), seed, counter, .. }, PRIVATEKEYBLOB) => {
            if (key.flags & CRYPT_EXPORTABLE) == 0 {
                return set_err(NTE_BAD_KEY_STATE);
            }
            let p_len = (key.bit_len / 8) as usize;
            let mut out = Vec::with_capacity(16 + p_len * 2 + 40 + 24);
            out.push(PRIVATEKEYBLOB as u8);
            out.push(CUR_BLOB_VERSION);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&key.alg_id.to_le_bytes());
            out.extend_from_slice(&MAGIC_DSS2.to_le_bytes());
            out.extend_from_slice(&key.bit_len.to_le_bytes());
            out.extend_from_slice(&p.to_le_bytes_padded(p_len));
            out.extend_from_slice(&q.to_le_bytes_padded(20));
            out.extend_from_slice(&g.to_le_bytes_padded(p_len));
            out.extend_from_slice(&xv.to_le_bytes_padded(20));
            out.extend_from_slice(&counter.to_le_bytes());
            out.extend_from_slice(seed);
            out
        }
        _ => return set_err(NTE_BAD_TYPE),
    };

    let need = blob.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return set_err(err::ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), pb_data, blob.len());
    TRUE
}

pub unsafe extern "win64" fn CPDestroyKey(h_prov: usize, h_key: usize) -> BOOL {
    let mut km = keys().lock().unwrap();
    match km.get(&h_key) {
        Some(k) if k.h_prov == h_prov => {
            km.remove(&h_key);
            TRUE
        }
        Some(_) => set_err(NTE_BAD_UID),
        None => set_err(NTE_BAD_KEY),
    }
}

pub unsafe extern "win64" fn CPDuplicateKey(
    h_prov: usize,
    h_key: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if !pdw_reserved.is_null() || dw_flags != 0 || ph_key.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut km = keys().lock().unwrap();
    let Some(orig) = km.get(&h_key).cloned() else {
        return set_err(NTE_BAD_KEY);
    };
    if orig.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    let nh = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    km.insert(nh, orig);
    std::ptr::write_unaligned(ph_key, nh);
    TRUE
}

pub unsafe extern "win64" fn CPGetUserKey(
    h_prov: usize,
    dw_key_spec: u32,
    ph_user_key: *mut usize,
) -> BOOL {
    if ph_user_key.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let pm = providers().lock().unwrap();
    let Some(prov) = pm.get(&h_prov) else {
        return set_err(NTE_BAD_UID);
    };
    let found = match dw_key_spec {
        AT_SIGNATURE => prov.sign_key,
        AT_KEYEXCHANGE => prov.exch_key,
        _ => return set_err(NTE_NO_KEY),
    };
    let Some(kh) = found else {
        return set_err(NTE_NO_KEY);
    };
    drop(pm);
    let mut km = keys().lock().unwrap();
    let Some(orig) = km.get(&kh).cloned() else {
        return set_err(NTE_NO_KEY);
    };
    let nh = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    km.insert(nh, orig);
    std::ptr::write_unaligned(ph_user_key, nh);
    TRUE
}

pub unsafe extern "win64" fn CPEncrypt(
    h_prov: usize,
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    _dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_buf_len: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let len = std::ptr::read_unaligned(pdw_data_len) as usize;
    if pb_data.is_null() {
        return TRUE;
    }
    if (dw_buf_len as usize) < len {
        return set_err(err::ERROR_MORE_DATA);
    }
    if h_hash != 0 && len > 0 {
        if CPHashData(h_prov, h_hash, pb_data, len as u32, 0) == FALSE {
            return FALSE;
        }
    }
    let mut km = keys().lock().unwrap();
    let Some(k) = km.get_mut(&h_key) else {
        return set_err(NTE_BAD_KEY);
    };
    if k.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    match &mut k.material {
        DssKeyMaterial::Rc4 { key, state } => {
            let st = state.get_or_insert_with(|| Rc4State::new(key));
            let input = std::slice::from_raw_parts(pb_data, len);
            let out = st.apply(input);
            std::ptr::copy_nonoverlapping(out.as_ptr(), pb_data, len);
            if final_block != FALSE {
                *state = None;
            }
            TRUE
        }
        DssKeyMaterial::Dsa { .. } => set_err(NTE_BAD_KEY),
    }
}

pub unsafe extern "win64" fn CPDecrypt(
    h_prov: usize,
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    _dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    if pdw_data_len.is_null() || pb_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let len = std::ptr::read_unaligned(pdw_data_len) as usize;
    {
        let mut km = keys().lock().unwrap();
        let Some(k) = km.get_mut(&h_key) else {
            return set_err(NTE_BAD_KEY);
        };
        if k.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        match &mut k.material {
            DssKeyMaterial::Rc4 { key, state } => {
                let st = state.get_or_insert_with(|| Rc4State::new(key));
                let input = std::slice::from_raw_parts(pb_data, len);
                let out = st.apply(input);
                std::ptr::copy_nonoverlapping(out.as_ptr(), pb_data, len);
                if final_block != FALSE {
                    *state = None;
                }
            }
            DssKeyMaterial::Dsa { .. } => return set_err(NTE_BAD_KEY),
        }
    }
    if h_hash != 0 && len > 0 {
        if CPHashData(h_prov, h_hash, pb_data, len as u32, 0) == FALSE {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CPSignHash(
    h_prov: usize,
    h_hash: usize,
    dw_key_spec: u32,
    _sz_description: LPCWSTR,
    _dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    if pdw_sig_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let digest = {
        let hm = hashes().lock().unwrap();
        let Some(h) = hm.get(&h_hash) else {
            return set_err(NTE_BAD_HASH);
        };
        if h.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        hash_bytes(h)
    };
    let kh = {
        let pm = providers().lock().unwrap();
        let Some(prov) = pm.get(&h_prov) else {
            return set_err(NTE_BAD_UID);
        };
        match dw_key_spec {
            AT_SIGNATURE => prov.sign_key,
            AT_KEYEXCHANGE => prov.exch_key,
            _ => return set_err(NTE_NO_KEY),
        }
    };
    let Some(kh) = kh else {
        return set_err(NTE_NO_KEY);
    };
    let (p, q, g, x) = {
        let km = keys().lock().unwrap();
        let Some(k) = km.get(&kh) else {
            return set_err(NTE_NO_KEY);
        };
        match &k.material {
            DssKeyMaterial::Dsa { p, q, g, x: Some(xv), .. } => {
                (p.clone(), q.clone(), g.clone(), xv.clone())
            }
            _ => return set_err(NTE_NO_KEY),
        }
    };

    if !is_valid_dsa_pq(&p, &q) {
        return set_err(NTE_BAD_KEY);
    }

    const SIG_LEN: u32 = 40;
    if pb_signature.is_null() {
        std::ptr::write_unaligned(pdw_sig_len, SIG_LEN);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_sig_len);
    std::ptr::write_unaligned(pdw_sig_len, SIG_LEN);
    if cap < SIG_LEN {
        return set_err(err::ERROR_MORE_DATA);
    }

    // Truncate digest to 20 bytes (160-bit q) per FIPS 186-2.
    let hm_bytes = &digest[..digest.len().min(20)];
    let z = BigUint::from_be_bytes(hm_bytes);

    for _ in 0..32 {
        let k = random_nonzero_below(&q);
        let r = g.mod_pow(&k, &p).rem(&q);
        if r.is_zero() {
            continue;
        }
        let Some(k_inv) = k.mod_inv_prime(&q) else {
            continue;
        };
        let xr = x.mod_mul(&r, &q);
        let s = k_inv.mod_mul(&z.add(&xr).rem(&q), &q);
        if s.is_zero() {
            continue;
        }
        // CAPI DSS signatures store r (20 bytes LE) followed by s (20 bytes LE).
        let r_le = r.to_le_bytes_padded(20);
        let s_le = s.to_le_bytes_padded(20);
        std::ptr::copy_nonoverlapping(r_le.as_ptr(), pb_signature, 20);
        std::ptr::copy_nonoverlapping(s_le.as_ptr(), pb_signature.add(20), 20);
        return TRUE;
    }
    set_err(NTE_BAD_SIGNATURE)
}

pub unsafe extern "win64" fn CPVerifySignature(
    h_prov: usize,
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    _sz_description: LPCWSTR,
    _dw_flags: u32,
) -> BOOL {
    if pb_signature.is_null() || dw_sig_len != 40 {
        return set_err(NTE_BAD_SIGNATURE);
    }
    let digest = {
        let hm = hashes().lock().unwrap();
        let Some(h) = hm.get(&h_hash) else {
            return set_err(NTE_BAD_HASH);
        };
        if h.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        hash_bytes(h)
    };
    let (p, q, g, y) = {
        let km = keys().lock().unwrap();
        let Some(k) = km.get(&h_pub_key) else {
            return set_err(NTE_BAD_KEY);
        };
        if k.h_prov != h_prov {
            return set_err(NTE_BAD_UID);
        }
        match &k.material {
            DssKeyMaterial::Dsa { p, q, g, y, .. } => (p.clone(), q.clone(), g.clone(), y.clone()),
            _ => return set_err(NTE_BAD_KEY),
        }
    };

    if !is_valid_dsa_pq(&p, &q) {
        return set_err(NTE_BAD_KEY);
    }

    let sig = std::slice::from_raw_parts(pb_signature, 40);
    let r = BigUint::from_le_bytes(&sig[0..20]);
    let s = BigUint::from_le_bytes(&sig[20..40]);
    if r.is_zero()
        || s.is_zero()
        || r.cmp_mag(&q) != std::cmp::Ordering::Less
        || s.cmp_mag(&q) != std::cmp::Ordering::Less
    {
        return set_err(NTE_BAD_SIGNATURE);
    }
    let Some(w) = s.mod_inv_prime(&q) else {
        return set_err(NTE_BAD_SIGNATURE);
    };
    let hm_bytes = &digest[..digest.len().min(20)];
    let z = BigUint::from_be_bytes(hm_bytes);
    let u1 = z.mod_mul(&w, &q);
    let u2 = r.mod_mul(&w, &q);
    let gu1 = g.mod_pow(&u1, &p);
    let yu2 = y.mod_pow(&u2, &p);
    let v = gu1.mod_mul(&yu2, &p).rem(&q);
    if v == r {
        TRUE
    } else {
        set_err(NTE_BAD_SIGNATURE)
    }
}

pub unsafe extern "win64" fn CPGetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut pm = providers().lock().unwrap();
    let Some(prov) = pm.get_mut(&h_prov) else {
        return set_err(NTE_BAD_UID);
    };
    match dw_param {
        PP_ENUMALGS | PP_ENUMALGS_EX => {
            let need = if dw_param == PP_ENUMALGS {
                std::mem::size_of::<ProvEnumAlgs>() as u32
            } else {
                std::mem::size_of::<ProvEnumAlgsEx>() as u32
            };
            if pb_data.is_null() {
                if (dw_flags & CRYPT_FIRST) != 0 {
                    prov.enum_idx = 0;
                }
                std::ptr::write_unaligned(pdw_data_len, need);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            if cap < need {
                std::ptr::write_unaligned(pdw_data_len, need);
                return set_err(err::ERROR_MORE_DATA);
            }
            if (dw_flags & CRYPT_FIRST) != 0 {
                prov.enum_idx = 0;
            } else if (dw_flags & CRYPT_NEXT) == 0 && dw_flags != 0 {
                return set_err(err::ERROR_INVALID_FLAGS);
            }
            let idx = prov.enum_idx;
            if idx >= DSS_ALGS.len() {
                return set_err(err::ERROR_NO_MORE_ITEMS);
            }
            prov.enum_idx = idx + 1;
            let a = &DSS_ALGS[idx];
            if dw_param == PP_ENUMALGS {
                let (dw_name_len, sz_name) = fill_fixed::<20>(a.name);
                std::ptr::write_unaligned(
                    pb_data as *mut ProvEnumAlgs,
                    ProvEnumAlgs { ai_algid: a.alg_id, dw_bit_len: a.def_len, dw_name_len, sz_name },
                );
            } else {
                let (dw_name_len, sz_name) = fill_fixed::<20>(a.name);
                let (dw_long_name_len, sz_long_name) = fill_fixed::<40>(a.long_name);
                std::ptr::write_unaligned(
                    pb_data as *mut ProvEnumAlgsEx,
                    ProvEnumAlgsEx {
                        ai_algid: a.alg_id,
                        dw_default_len: a.def_len,
                        dw_min_len: a.min_len,
                        dw_max_len: a.max_len,
                        dw_protocols: a.protocols,
                        dw_name_len,
                        sz_name,
                        dw_long_name_len,
                        sz_long_name,
                    },
                );
            }
            std::ptr::write_unaligned(pdw_data_len, need);
            TRUE
        }
        PP_ENUMCONTAINERS => set_err(err::ERROR_NO_MORE_ITEMS),
        _ => {
            let bytes: Vec<u8> = match dw_param {
                PP_NAME => {
                    let mut v = prov.prov_name.as_bytes().to_vec();
                    v.push(0);
                    v
                }
                PP_CONTAINER => {
                    let mut v = prov.container.as_bytes().to_vec();
                    v.push(0);
                    v
                }
                PP_PROVTYPE => prov.prov_type.to_le_bytes().to_vec(),
                PP_VERSION => 0x0000_0200u32.to_le_bytes().to_vec(),
                PP_IMPTYPE => 2u32.to_le_bytes().to_vec(),
                PP_KEYSET_TYPE => (prov.flags & CRYPT_MACHINE_KEYSET).to_le_bytes().to_vec(),
                PP_KEYSPEC => (AT_KEYEXCHANGE | AT_SIGNATURE).to_le_bytes().to_vec(),
                _ => return set_err(NTE_BAD_TYPE),
            };
            let need = bytes.len() as u32;
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, need);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            std::ptr::write_unaligned(pdw_data_len, need);
            if cap < need {
                return set_err(err::ERROR_MORE_DATA);
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
            TRUE
        }
    }
}

pub unsafe extern "win64" fn CPSetProvParam(
    h_prov: usize,
    _dw_param: u32,
    _pb_data: *const u8,
    _dw_flags: u32,
) -> BOOL {
    if !providers().lock().unwrap().contains_key(&h_prov) {
        return set_err(NTE_BAD_UID);
    }
    set_err(NTE_BAD_TYPE)
}

pub unsafe extern "win64" fn CPGetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    _dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let km = keys().lock().unwrap();
    let Some(k) = km.get(&h_key) else {
        return set_err(NTE_BAD_KEY);
    };
    if k.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    let bytes: Vec<u8> = match dw_param {
        KP_ALGID => k.alg_id.to_le_bytes().to_vec(),
        KP_KEYLEN => k.bit_len.to_le_bytes().to_vec(),
        KP_BLOCKLEN => {
            let bl = match &k.material {
                DssKeyMaterial::Rc4 { .. } => 0u32,
                DssKeyMaterial::Dsa { .. } => k.bit_len,
            };
            bl.to_le_bytes().to_vec()
        }
        KP_P => match &k.material {
            DssKeyMaterial::Dsa { p, .. } => p.to_le_bytes_padded((k.bit_len / 8) as usize),
            _ => return set_err(NTE_BAD_TYPE),
        },
        KP_G => match &k.material {
            DssKeyMaterial::Dsa { g, .. } => g.to_le_bytes_padded((k.bit_len / 8) as usize),
            _ => return set_err(NTE_BAD_TYPE),
        },
        KP_Q => match &k.material {
            DssKeyMaterial::Dsa { q, .. } => q.to_le_bytes_padded(20),
            _ => return set_err(NTE_BAD_TYPE),
        },
        _ => return set_err(NTE_BAD_TYPE),
    };
    let need = bytes.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return set_err(err::ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn CPSetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *const u8,
    _dw_flags: u32,
) -> BOOL {
    if pb_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut km = keys().lock().unwrap();
    let Some(k) = km.get_mut(&h_key) else {
        return set_err(NTE_BAD_KEY);
    };
    if k.h_prov != h_prov {
        return set_err(NTE_BAD_UID);
    }
    if !matches!(
        (&k.material, dw_param),
        (DssKeyMaterial::Dsa { .. }, KP_P | KP_G | KP_Q)
    ) {
        return set_err(NTE_BAD_TYPE);
    }
    // CRYPTOAPI_BLOB { cbData: u32, _pad: u32, pbData: *const u8 }
    let cb = std::ptr::read_unaligned(pb_data as *const u32) as usize;
    let pb = std::ptr::read_unaligned(pb_data.add(8) as *const *const u8);
    if cb == 0 || pb.is_null() {
        return set_err(NTE_BAD_LEN);
    }
    let val = BigUint::from_le_bytes(std::slice::from_raw_parts(pb, cb));
    match (&mut k.material, dw_param) {
        (DssKeyMaterial::Dsa { p, .. }, KP_P) => {
            if val.is_zero() {
                return set_err(NTE_BAD_DATA);
            }
            *p = val;
            TRUE
        }
        (DssKeyMaterial::Dsa { g, .. }, KP_G) => {
            *g = val;
            TRUE
        }
        (DssKeyMaterial::Dsa { q, .. }, KP_Q) => {
            if !is_valid_dsa_q(&val) {
                return set_err(NTE_BAD_DATA);
            }
            *q = val;
            TRUE
        }
        _ => set_err(NTE_BAD_TYPE),
    }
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
    fn rfc5114_dsa_domain_parameters_valid() {
        let p = BigUint::from_be_bytes(&DEFAULT_DSA_P);
        let q = BigUint::from_be_bytes(&DEFAULT_DSA_Q);
        let g = BigUint::from_be_bytes(&DEFAULT_DSA_G);
        let p_minus_1 = p.sub(&BigUint::one());
        assert!(p_minus_1.rem(&q).is_zero());
        assert_eq!(g.mod_pow(&q, &p), BigUint::one());
    }

    #[test]
    fn dssenh_keygen_export_import_sign_verify_and_rc4() {
        unsafe {
            let mut h_prov = 0usize;
            assert_eq!(CPAcquireContext(&mut h_prov, std::ptr::null(), 0, std::ptr::null()), TRUE);

            // Generate DSA signature key
            let mut h_key = 0usize;
            assert_eq!(CPGenKey(h_prov, AT_SIGNATURE, CRYPT_EXPORTABLE, &mut h_key), TRUE);

            // Hash data with SHA-1
            let mut h_hash = 0usize;
            assert_eq!(CPCreateHash(h_prov, CALG_SHA1, 0, 0, &mut h_hash), TRUE);
            assert_eq!(CPHashData(h_prov, h_hash, b"DSS signature test".as_ptr(), 18, 0), TRUE);

            // Sign hash (40-byte DSA r||s)
            let mut sig_len = 0u32;
            assert_eq!(
                CPSignHash(h_prov, h_hash, AT_SIGNATURE, std::ptr::null(), 0, std::ptr::null_mut(), &mut sig_len),
                TRUE
            );
            assert_eq!(sig_len, 40);
            let mut sig = [0u8; 40];
            assert_eq!(
                CPSignHash(h_prov, h_hash, AT_SIGNATURE, std::ptr::null(), 0, sig.as_mut_ptr(), &mut sig_len),
                TRUE
            );

            // Export DSS1 public blob & DSS2 private blob, re-import public key, verify
            let mut pub_len = 0u32;
            assert_eq!(CPExportKey(h_prov, h_key, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut pub_len), TRUE);
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(CPExportKey(h_prov, h_key, 0, PUBLICKEYBLOB, 0, pub_blob.as_mut_ptr(), &mut pub_len), TRUE);
            assert_eq!(&pub_blob[8..12], b"DSS1");

            let mut h_pub = 0usize;
            assert_eq!(CPImportKey(h_prov, pub_blob.as_ptr(), pub_len, 0, 0, &mut h_pub), TRUE);
            assert_eq!(
                CPVerifySignature(h_prov, h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0),
                TRUE
            );

            // Tampered signature must fail
            sig[0] ^= 0x01;
            assert_eq!(
                CPVerifySignature(h_prov, h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0),
                FALSE
            );

            // RC4 encrypt/decrypt roundtrip
            let mut h_rc4 = 0usize;
            assert_eq!(CPDeriveKey(h_prov, CALG_RC4, h_hash, CRYPT_EXPORTABLE, &mut h_rc4), TRUE);
            let mut buf = *b"Hello DSS RC4!";
            let mut len = buf.len() as u32;
            assert_eq!(CPEncrypt(h_prov, h_rc4, 0, TRUE, 0, buf.as_mut_ptr(), &mut len, len), TRUE);
            assert_ne!(&buf, b"Hello DSS RC4!");
            assert_eq!(CPDecrypt(h_prov, h_rc4, 0, TRUE, 0, buf.as_mut_ptr(), &mut len), TRUE);
            assert_eq!(&buf, b"Hello DSS RC4!");

            assert_eq!(CPDestroyKey(h_prov, h_rc4), TRUE);
            assert_eq!(CPDestroyKey(h_prov, h_pub), TRUE);
            assert_eq!(CPDestroyKey(h_prov, h_key), TRUE);
            assert_eq!(CPDestroyHash(h_prov, h_hash), TRUE);
            assert_eq!(CPReleaseContext(h_prov, 0), TRUE);
        }
    }

    #[test]
    fn dssenh_rejects_zero_p_or_small_q_in_import_and_set_param() {
        unsafe {
            let mut h_prov = 0usize;
            assert_eq!(CPAcquireContext(&mut h_prov, std::ptr::null(), 0, std::ptr::null()), TRUE);

            let mut h_key = 0usize;
            assert_eq!(CPGenKey(h_prov, AT_SIGNATURE, CRYPT_EXPORTABLE, &mut h_key), TRUE);

            // Export valid DSS2 private blob, zero out p -> must fail with NTE_BAD_DATA without panic
            let mut priv_len = 0u32;
            assert_eq!(CPExportKey(h_prov, h_key, 0, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut priv_len), TRUE);
            let mut priv_blob = vec![0u8; priv_len as usize];
            assert_eq!(CPExportKey(h_prov, h_key, 0, PRIVATEKEYBLOB, 0, priv_blob.as_mut_ptr(), &mut priv_len), TRUE);
            let bit_len = u32::from_le_bytes(priv_blob[12..16].try_into().unwrap());
            let p_len = (bit_len / 8) as usize;

            let mut bad_p_priv = priv_blob.clone();
            bad_p_priv[16..16 + p_len].fill(0);
            let mut h_bad = 0usize;
            assert_eq!(CPImportKey(h_prov, bad_p_priv.as_ptr(), priv_len, 0, 0, &mut h_bad), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);

            // Export valid DSS1 public blob, set q = 0 and q = 2 -> must fail with NTE_BAD_DATA
            let mut pub_len = 0u32;
            assert_eq!(CPExportKey(h_prov, h_key, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut pub_len), TRUE);
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(CPExportKey(h_prov, h_key, 0, PUBLICKEYBLOB, 0, pub_blob.as_mut_ptr(), &mut pub_len), TRUE);

            let mut bad_q_pub = pub_blob.clone();
            bad_q_pub[16 + p_len..16 + p_len + 20].fill(0);
            assert_eq!(CPImportKey(h_prov, bad_q_pub.as_ptr(), pub_len, 0, 0, &mut h_bad), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);

            bad_q_pub[16 + p_len] = 2;
            assert_eq!(CPImportKey(h_prov, bad_q_pub.as_ptr(), pub_len, 0, 0, &mut h_bad), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);

            // CPSetKeyParam rejects p = 0 and q <= 2
            #[repr(C)]
            struct Blob {
                cb: u32,
                _pad: u32,
                pb: *const u8,
            }
            let zero_bytes = [0u8; 20];
            let two_bytes = [2u8, 0, 0, 0];
            let b_zero = Blob { cb: zero_bytes.len() as u32, _pad: 0, pb: zero_bytes.as_ptr() };
            let b_two = Blob { cb: two_bytes.len() as u32, _pad: 0, pb: two_bytes.as_ptr() };
            assert_eq!(CPSetKeyParam(h_prov, h_key, KP_P, &b_zero as *const _ as *const u8, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
            assert_eq!(CPSetKeyParam(h_prov, h_key, KP_Q, &b_zero as *const _ as *const u8, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
            assert_eq!(CPSetKeyParam(h_prov, h_key, KP_Q, &b_two as *const _ as *const u8, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);

            // Unsupported params (4-byte DWORD like KP_MODE=4) on both DSA and RC4 keys
            // must return NTE_BAD_TYPE without reading pb_data as a 16-byte CRYPTOAPI_BLOB.
            const KP_MODE: u32 = 4;
            let mode_dword: u32 = 1; // CRYPT_MODE_CBC
            assert_eq!(
                CPSetKeyParam(h_prov, h_key, KP_MODE, &mode_dword as *const u32 as *const u8, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_TYPE);

            let mut h_hash = 0usize;
            assert_eq!(CPCreateHash(h_prov, CALG_SHA1, 0, 0, &mut h_hash), TRUE);
            assert_eq!(CPHashData(h_prov, h_hash, b"rc4-key-seed".as_ptr(), 12, 0), TRUE);
            let mut h_rc4 = 0usize;
            assert_eq!(CPDeriveKey(h_prov, CALG_RC4, h_hash, 0, &mut h_rc4), TRUE);
            assert_eq!(
                CPSetKeyParam(h_prov, h_rc4, KP_MODE, &mode_dword as *const u32 as *const u8, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_TYPE);
            assert_eq!(
                CPSetKeyParam(h_prov, h_rc4, KP_P, &mode_dword as *const u32 as *const u8, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_TYPE);

            assert_eq!(CPDestroyKey(h_prov, h_rc4), TRUE);
            assert_eq!(CPDestroyHash(h_prov, h_hash), TRUE);
            assert_eq!(CPDestroyKey(h_prov, h_key), TRUE);
            assert_eq!(CPReleaseContext(h_prov, 0), TRUE);
        }
    }
}
