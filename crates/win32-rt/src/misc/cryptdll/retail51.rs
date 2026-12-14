//! Retail Windows x64 `cryptdll.dll` guest-local Kerberos cryptography manager
//! replacing all 11 remaining Wine 12 stub rows in `db/wine12_exports.tsv`:
//! `CDBuildIntegrityVect`, `CDBuildVect`, `CDFindCommonCSystem`,
//! `CDFindCommonCSystemWithKey`, `CDGenerateRandomBits`, `CDLocateCSystem`,
//! `CDLocateCheckSum`, `CDLocateRng`, `CDRegisterCSystem`,
//! `CDRegisterCheckSum`, and `CDRegisterRng`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p -d -s` against Microsoft x64
//! `cryptdll.dll` (`10.0.17763.503`, SHA-256
//! `26d1a531233fd522e2e558e60fdba784a3e311c18919ce42a8f942539797bdbd`, ImageBase
//! `0x180000000`):
//! - `DllMain` (`0x180001008`) registers 16 builtin `KERB_ECRYPT` (0x80 bytes)
//!   cryptosystems (ETypes `18, 17, 23, -133, -128, 3, 1, -140, -141, 24, -135,
//!   -134, -136, -132, -149, -148`), 16 builtin `KERB_CHECKSUM` (0x40 bytes)
//!   algorithms (types `-137, -138, 2, 7, 1, -134, -135, -133, -132, 4, 5, 15,
//!   16, -150, -151, -131`), and 1 builtin `KERB_RNG` (0x18 bytes, type `1`,
//!   attributes `1`).
//! - `CDRegisterCSystem` (ord `#10`, RVA `0x1210`): copies 0x80-byte
//!   `KERB_ECRYPT`; fails with `STATUS_INSUFFICIENT_RESOURCES` (`0xC000009A`)
//!   once `count + 1 >= 24` (max 23 total entries).
//! - `CDBuildVect` (ord `#2`, RVA `0x1290`): writes total count to `*pulCount`
//!   and, when `pulVect != NULL`, writes every registered `EncryptionType` in
//!   registration order; returns `STATUS_SUCCESS`.
//! - `CDBuildIntegrityVect` (ord `#1`, RVA `0x12d0`): filters entries with
//!   `(Attributes & 0x4) != 0` (9 builtins initially). When `pulVect == NULL`,
//!   writes matching count to `*pulCount` and returns `STATUS_SUCCESS`. When
//!   `pulVect != NULL` and input `*pulCount` is smaller than the match count,
//!   returns `STATUS_BUFFER_TOO_SMALL` (`0xC0000023`) without overwriting
//!   `*pulCount`; otherwise writes matching ETypes and updates `*pulCount`.
//! - `CDLocateCSystem` (ord `#7`, RVA `0x1590`): searches in reverse
//!   registration order (LIFO override); writes descriptor pointer to `*ppcs`
//!   or returns `0x80080341` (`STATUS_KERB_ETYPE_NOT_SUPPORTED`) without
//!   modifying `*ppcs`.
//! - `CDFindCommonCSystem` (ord `#3`, RVA `0x15d0`): zeroes `*pCommonEType`,
//!   scans `ClientETypes[0..ClientCount]` in client preference order against
//!   registered CSystems, returns `STATUS_SUCCESS` on first match or
//!   `0x80080341` on miss.
//! - `CDFindCommonCSystemWithKey` (ord `#4`, RVA `0x1650`): zeroes
//!   `*pCommonEType`, scans `ClientETypes` for the first EType that is both
//!   registered and present in `ServerKeys[0..ServerKeyCount]`, returns
//!   `STATUS_SUCCESS` or `0x80080341`.
//! - `CDGenerateRandomBits` (ord `#5`, RVA `0x1700`): `BOOLEAN`, invokes the
//!   most recently registered `KERB_RNG.GenerateRandomBits(buf, len)`.
//! - `CDRegisterRng` (ord `#12`, RVA `0x1730`): `BOOLEAN`, copies 0x18-byte
//!   `KERB_RNG`; max 4 entries total, returns `FALSE` when full.
//! - `CDLocateRng` (ord `#9`, RVA `0x1770`): `BOOLEAN`, locates by `Type`;
//!   writes pointer and returns `TRUE`, or writes `NULL` and returns `FALSE`.
//! - `CDRegisterCheckSum` (ord `#11`, RVA `0x1800`): copies 0x40-byte
//!   `KERB_CHECKSUM`; max 24 entries total, returns `0xC000009A` when full.
//! - `CDLocateCheckSum` (ord `#8`, RVA `0x1860`): searches in reverse
//!   registration order (LIFO override); writes pointer or returns `0x80080342`
//!   (`STATUS_KERB_CHECKSUM_NOT_SUPPORTED`) without modifying `*ppck`.
//!
//! # Scope and limits
//! - Purely guest-local in-memory Kerberos crypto and registry tables backed by
//!   existing `win32-rt` CommonCrypto/BCrypt digests, AES/DES/RC4 primitives,
//!   and `det_entropy`/`arc4random_buf`.
//! - No host registry policy (`CDGetIntegrityVect` is not a Wine 12 export and
//!   is intentionally excluded), no network, no credentials, no host files.
//! - All guest memory reads/writes use checked unaligned I/O, and all custom
//!   registered callbacks are validated before registration and before dispatch
//!   with table locks released.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::kernel32::threadpool::valid_callback;
use crate::misc::bcrypt::{sym_crypt_block_mode, CipherMode, Digest, Rc4State, SymAlg};
use crate::types::{BOOLEAN, NTSTATUS, ULONG};

// ---------------------------------------------------------------------------
// NTSTATUS / Kerberos constants
// ---------------------------------------------------------------------------

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as i32;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;
const STATUS_INSUFFICIENT_RESOURCES: NTSTATUS = 0xC000_009Au32 as i32;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as i32;
const STATUS_INTERNAL_ERROR: NTSTATUS = 0xC000_00E5u32 as i32;
const STATUS_KERB_ETYPE_NOT_SUPPORTED: NTSTATUS = 0x8008_0341u32 as i32;
const STATUS_KERB_CHECKSUM_NOT_SUPPORTED: NTSTATUS = 0x8008_0342u32 as i32;
const SEC_E_MESSAGE_ALTERED: NTSTATUS = 0x8009_030Fu32 as i32;

const MAX_CSYSTEMS: usize = 23; // retail CDRegisterCSystem: count + 1 < 0x18
const MAX_CHECKSUMS: usize = 24; // retail CDRegisterCheckSum: count < 0x18
const MAX_RNGS: usize = 4; // retail CDRegisterRng: count < 0x4
const MAX_INPUT_BYTES: usize = 16 << 20;

const CSYSTEM_INTEGRITY_PROTECTED: u32 = 0x0000_0004;

// Builtin encryption types
const ETYPE_DES_CBC_CRC: i32 = 1;
const ETYPE_DES_CBC_MD5: i32 = 3;
const ETYPE_AES128_CTS_HMAC_SHA1_96: i32 = 17;
const ETYPE_AES256_CTS_HMAC_SHA1_96: i32 = 18;
const ETYPE_RC4_HMAC: i32 = 23;
const ETYPE_RC4_HMAC_EXP: i32 = 24;
const ETYPE_RC4_MD4: i32 = -128;
const ETYPE_DES_PLAIN: i32 = -132;
const ETYPE_RC4_HMAC_OLD: i32 = -133;
const ETYPE_RC4_PLAIN_OLD: i32 = -134;
const ETYPE_RC4_HMAC_OLD_EXP: i32 = -135;
const ETYPE_RC4_PLAIN_OLD_EXP: i32 = -136;
const ETYPE_RC4_PLAIN: i32 = -140;
const ETYPE_RC4_PLAIN_EXP: i32 = -141;
const ETYPE_AES128_PLAIN: i32 = -148;
const ETYPE_AES256_PLAIN: i32 = -149;

// Builtin checksum types
const CKSUM_CRC32: i32 = 1;
const CKSUM_MD4: i32 = 2;
const CKSUM_DES_MAC: i32 = 4;
const CKSUM_DES_MAC_K: i32 = 5;
const CKSUM_MD5: i32 = 7;
const CKSUM_HMAC_SHA1_96_AES128: i32 = 15;
const CKSUM_HMAC_SHA1_96_AES256: i32 = 16;
const CKSUM_SHA1: i32 = -131;
const CKSUM_REAL_CRC32: i32 = -132;
const CKSUM_DES_MAC_ZERO: i32 = -133;
const CKSUM_MD25: i32 = -134;
const CKSUM_MD5_DES8: i32 = -135;
const CKSUM_HMAC_MD5_OLD: i32 = -137;
const CKSUM_HMAC_MD5: i32 = -138;
const CKSUM_HMAC_SHA1_96_AES128_KI: i32 = -150;
const CKSUM_HMAC_SHA1_96_AES256_KI: i32 = -151;

const KERB_RNG_BUILTIN: u32 = 1;

// ---------------------------------------------------------------------------
// ABI structures (Win64 x86-64 layout verified against cryptdll.dll)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KerbEcrypt {
    pub encryption_type: i32,
    pub block_size: u32,
    pub exportable_encryption_type: i32,
    pub key_size: u32,
    pub size: u32,
    pub preferred_checksum: i32,
    pub attributes: u32,
    pub reserved: u32,
    pub name: *const u16,
    pub initialize: usize,
    pub encrypt: usize,
    pub decrypt: usize,
    pub finish: usize,
    pub hash_password: usize,
    pub random_key: usize,
    pub control: usize,
    pub encrypt_plain: usize,
    pub decrypt_plain: usize,
    pub prf: usize,
    pub prf_plus: usize,
}

unsafe impl Send for KerbEcrypt {}
unsafe impl Sync for KerbEcrypt {}

const _: () = assert!(size_of::<KerbEcrypt>() == 0x80);
const _: () = assert!(offset_of!(KerbEcrypt, attributes) == 0x18);
const _: () = assert!(offset_of!(KerbEcrypt, name) == 0x20);
const _: () = assert!(offset_of!(KerbEcrypt, initialize) == 0x28);
const _: () = assert!(offset_of!(KerbEcrypt, prf_plus) == 0x78);

impl KerbEcrypt {
    const fn zeroed() -> Self {
        Self {
            encryption_type: 0,
            block_size: 0,
            exportable_encryption_type: 0,
            key_size: 0,
            size: 0,
            preferred_checksum: 0,
            attributes: 0,
            reserved: 0,
            name: null(),
            initialize: 0,
            encrypt: 0,
            decrypt: 0,
            finish: 0,
            hash_password: 0,
            random_key: 0,
            control: 0,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        }
    }

    fn callback_slots(&self) -> [usize; 11] {
        [
            self.initialize,
            self.encrypt,
            self.decrypt,
            self.finish,
            self.hash_password,
            self.random_key,
            self.control,
            self.encrypt_plain,
            self.decrypt_plain,
            self.prf,
            self.prf_plus,
        ]
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KerbCheckSum {
    pub checksum_type: i32,
    pub checksum_size: u32,
    pub attributes: u32,
    pub reserved: u32,
    pub initialize: usize,
    pub sum: usize,
    pub finalize: usize,
    pub finish: usize,
    pub initialize_ex: usize,
    pub initialize_ex2: usize,
}

unsafe impl Send for KerbCheckSum {}
unsafe impl Sync for KerbCheckSum {}

const _: () = assert!(size_of::<KerbCheckSum>() == 0x40);
const _: () = assert!(offset_of!(KerbCheckSum, initialize) == 0x10);
const _: () = assert!(offset_of!(KerbCheckSum, initialize_ex) == 0x30);
const _: () = assert!(offset_of!(KerbCheckSum, initialize_ex2) == 0x38);

impl KerbCheckSum {
    const fn zeroed() -> Self {
        Self {
            checksum_type: 0,
            checksum_size: 0,
            attributes: 0,
            reserved: 0,
            initialize: 0,
            sum: 0,
            finalize: 0,
            finish: 0,
            initialize_ex: 0,
            initialize_ex2: 0,
        }
    }

    fn callback_slots(&self) -> [usize; 6] {
        [
            self.initialize,
            self.sum,
            self.finalize,
            self.finish,
            self.initialize_ex,
            self.initialize_ex2,
        ]
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KerbRng {
    pub rng_type: u32,
    pub attributes: u32,
    pub initialize: usize,
    pub generate_random_bits: usize,
}

unsafe impl Send for KerbRng {}
unsafe impl Sync for KerbRng {}

const _: () = assert!(size_of::<KerbRng>() == 0x18);
const _: () = assert!(offset_of!(KerbRng, initialize) == 0x08);
const _: () = assert!(offset_of!(KerbRng, generate_random_bits) == 0x10);

impl KerbRng {
    const fn zeroed() -> Self {
        Self {
            rng_type: 0,
            attributes: 0,
            initialize: 0,
            generate_random_bits: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: *const u16,
}

const _: () = assert!(size_of::<UnicodeString>() == 16);

// Static NUL-terminated UTF-16 algorithm names (matching retail .rdata)
const NAME_AES256: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'A' as u16,
    b'E' as u16,
    b'S' as u16,
    b'2' as u16,
    b'5' as u16,
    b'6' as u16,
    b'-' as u16,
    b'C' as u16,
    b'T' as u16,
    b'S' as u16,
    b'-' as u16,
    b'H' as u16,
    b'M' as u16,
    b'A' as u16,
    b'C' as u16,
    b'-' as u16,
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'1' as u16,
    b'-' as u16,
    b'9' as u16,
    b'6' as u16,
    0,
];
const NAME_AES128: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'A' as u16,
    b'E' as u16,
    b'S' as u16,
    b'1' as u16,
    b'2' as u16,
    b'8' as u16,
    b'-' as u16,
    b'C' as u16,
    b'T' as u16,
    b'S' as u16,
    b'-' as u16,
    b'H' as u16,
    b'M' as u16,
    b'A' as u16,
    b'C' as u16,
    b'-' as u16,
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'1' as u16,
    b'-' as u16,
    b'9' as u16,
    b'6' as u16,
    0,
];
const NAME_AES256_PLAIN: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'A' as u16,
    b'E' as u16,
    b'S' as u16,
    b'2' as u16,
    b'5' as u16,
    b'6' as u16,
    b'-' as u16,
    b'C' as u16,
    b'T' as u16,
    b'S' as u16,
    b'-' as u16,
    b'H' as u16,
    b'M' as u16,
    b'A' as u16,
    b'C' as u16,
    b'-' as u16,
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'1' as u16,
    b'-' as u16,
    b'9' as u16,
    b'6' as u16,
    b'-' as u16,
    b'P' as u16,
    b'L' as u16,
    b'A' as u16,
    b'I' as u16,
    b'N' as u16,
    0,
];
const NAME_AES128_PLAIN: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'A' as u16,
    b'E' as u16,
    b'S' as u16,
    b'1' as u16,
    b'2' as u16,
    b'8' as u16,
    b'-' as u16,
    b'C' as u16,
    b'T' as u16,
    b'S' as u16,
    b'-' as u16,
    b'H' as u16,
    b'M' as u16,
    b'A' as u16,
    b'C' as u16,
    b'-' as u16,
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'1' as u16,
    b'-' as u16,
    b'9' as u16,
    b'6' as u16,
    b'-' as u16,
    b'P' as u16,
    b'L' as u16,
    b'A' as u16,
    b'I' as u16,
    b'N' as u16,
    0,
];
const NAME_RC4_HMAC: &[u16] = &[
    b'R' as u16,
    b'S' as u16,
    b'A' as u16,
    b'D' as u16,
    b'S' as u16,
    b'I' as u16,
    b' ' as u16,
    b'R' as u16,
    b'C' as u16,
    b'4' as u16,
    b'-' as u16,
    b'H' as u16,
    b'M' as u16,
    b'A' as u16,
    b'C' as u16,
    0,
];
const NAME_RC4_MD4: &[u16] = &[
    b'R' as u16,
    b'S' as u16,
    b'A' as u16,
    b'D' as u16,
    b'S' as u16,
    b'I' as u16,
    b' ' as u16,
    b'R' as u16,
    b'C' as u16,
    b'4' as u16,
    b'-' as u16,
    b'M' as u16,
    b'D' as u16,
    b'4' as u16,
    0,
];
const NAME_RC4: &[u16] = &[
    b'R' as u16,
    b'S' as u16,
    b'A' as u16,
    b'D' as u16,
    b'S' as u16,
    b'I' as u16,
    b' ' as u16,
    b'R' as u16,
    b'C' as u16,
    b'4' as u16,
    0,
];
const NAME_RC4_EXP: &[u16] = &[
    b'R' as u16,
    b'S' as u16,
    b'A' as u16,
    b'D' as u16,
    b'S' as u16,
    b'I' as u16,
    b' ' as u16,
    b'R' as u16,
    b'C' as u16,
    b'4' as u16,
    b'-' as u16,
    b'E' as u16,
    b'X' as u16,
    b'P' as u16,
    0,
];
const NAME_DES_CBC_MD5: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'D' as u16,
    b'E' as u16,
    b'S' as u16,
    b'-' as u16,
    b'C' as u16,
    b'B' as u16,
    b'C' as u16,
    b'-' as u16,
    b'M' as u16,
    b'D' as u16,
    b'5' as u16,
    0,
];
const NAME_DES_CBC_CRC: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'D' as u16,
    b'E' as u16,
    b'S' as u16,
    b'-' as u16,
    b'C' as u16,
    b'B' as u16,
    b'C' as u16,
    b'-' as u16,
    b'C' as u16,
    b'R' as u16,
    b'C' as u16,
    0,
];
const NAME_DES_PLAIN: &[u16] = &[
    b'K' as u16,
    b'e' as u16,
    b'r' as u16,
    b'b' as u16,
    b'e' as u16,
    b'r' as u16,
    b'o' as u16,
    b's' as u16,
    b' ' as u16,
    b'D' as u16,
    b'E' as u16,
    b'S' as u16,
    b'-' as u16,
    b'P' as u16,
    b'l' as u16,
    b'a' as u16,
    b'i' as u16,
    b'n' as u16,
    0,
];

// ---------------------------------------------------------------------------
// Checked unaligned guest memory helpers
// ---------------------------------------------------------------------------

unsafe fn read_guest_bytes(src: *const u8, len: usize) -> Result<Vec<u8>, NTSTATUS> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len > MAX_INPUT_BYTES || src.is_null() || !guest_io_accessible(src as usize, len, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut buf = vec![0u8; len];
    read_guest_io_bytes(src, &mut buf).map_err(|_| STATUS_INVALID_PARAMETER)?;
    Ok(buf)
}

unsafe fn write_guest_bytes(dst: *mut u8, data: &[u8]) -> Result<(), NTSTATUS> {
    if data.is_empty() {
        return Ok(());
    }
    if dst.is_null() || !guest_io_accessible(dst as usize, data.len(), true) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    write_guest_io_bytes(dst, data).map_err(|_| STATUS_INVALID_PARAMETER)
}

unsafe fn read_guest_copy<T: Copy>(src: *const T) -> Result<T, NTSTATUS> {
    let len = size_of::<T>();
    if src.is_null() || !guest_io_accessible(src as usize, len, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut raw = vec![0u8; len];
    read_guest_io_bytes(src.cast(), &mut raw).map_err(|_| STATUS_INVALID_PARAMETER)?;
    Ok(raw.as_ptr().cast::<T>().read_unaligned())
}

unsafe fn write_guest_copy<T: Copy>(dst: *mut T, value: T) -> Result<(), NTSTATUS> {
    let len = size_of::<T>();
    if dst.is_null() || !guest_io_accessible(dst as usize, len, true) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let bytes = std::slice::from_raw_parts((&value as *const T).cast::<u8>(), len);
    write_guest_io_bytes(dst.cast(), bytes).map_err(|_| STATUS_INVALID_PARAMETER)
}

unsafe fn read_unicode_bytes(ustr_ptr: *const c_void) -> Result<Vec<u8>, NTSTATUS> {
    let us: UnicodeString = read_guest_copy(ustr_ptr.cast())?;
    if us.length == 0 {
        return Ok(Vec::new());
    }
    read_guest_bytes(us.buffer.cast(), us.length as usize)
}

unsafe fn read_unicode_utf8(ustr_ptr: *const c_void) -> Result<Vec<u8>, NTSTATUS> {
    let raw = read_unicode_bytes(ustr_ptr)?;
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units).into_bytes())
}

// ---------------------------------------------------------------------------
// Pure cryptographic helpers (RFC 3961, RFC 3962, RFC 4757, RFC 6113, RFC 1510)
// ---------------------------------------------------------------------------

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

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// RFC 3961 Section 5.1 n-fold.
fn nfold(src: &[u8], out_len: usize) -> Vec<u8> {
    if src.is_empty() || out_len == 0 {
        return vec![0u8; out_len];
    }
    let in_len = src.len();
    let in_bits = in_len * 8;
    let lcm_bytes = (in_len / gcd(in_len, out_len)) * out_len;
    let mut expanded = vec![0u8; lcm_bytes];
    let copies = lcm_bytes / in_len;
    for k in 0..copies {
        let rot = (13 * k) % in_bits;
        for j in 0..in_bits {
            let src_bit = (j + in_bits - rot) % in_bits;
            if ((src[src_bit / 8] >> (7 - (src_bit % 8))) & 1) != 0 {
                let dst_bit = k * in_bits + j;
                expanded[dst_bit / 8] |= 1u8 << (7 - (dst_bit % 8));
            }
        }
    }
    let mut acc = vec![0u8; out_len];
    for chunk in expanded.chunks_exact(out_len) {
        let mut carry = 0u16;
        for i in (0..out_len).rev() {
            let sum = acc[i] as u16 + chunk[i] as u16 + carry;
            acc[i] = (sum & 0xFF) as u8;
            carry = sum >> 8;
        }
        while carry != 0 {
            for i in (0..out_len).rev() {
                let sum = acc[i] as u16 + carry;
                acc[i] = (sum & 0xFF) as u8;
                carry = sum >> 8;
                if carry == 0 {
                    break;
                }
            }
        }
    }
    acc
}

fn pbkdf2_hmac_sha1(password: &[u8], salt: &[u8], iterations: u32, out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len);
    let mut block_idx = 1u32;
    while out.len() < out_len {
        let mut s_blk = Vec::with_capacity(salt.len() + 4);
        s_blk.extend_from_slice(salt);
        s_blk.extend_from_slice(&block_idx.to_be_bytes());
        let mut u = Digest::Sha1.hmac(password, &s_blk);
        let mut t = u.clone();
        for _ in 1..iterations {
            u = Digest::Sha1.hmac(password, &u);
            for (dst, &src) in t.iter_mut().zip(u.iter()) {
                *dst ^= src;
            }
        }
        let need = (out_len - out.len()).min(t.len());
        out.extend_from_slice(&t[..need]);
        block_idx = block_idx.wrapping_add(1);
    }
    out
}

fn aes_ecb_block(encrypt: bool, key: &[u8], block: &[u8; 16]) -> Result<[u8; 16], NTSTATUS> {
    let mut iv = [];
    let out = sym_crypt_block_mode(
        SymAlg::Aes,
        CipherMode::Ecb,
        encrypt,
        false,
        key,
        0,
        &mut iv,
        0,
        block,
    )?;
    out.try_into().map_err(|_| STATUS_INTERNAL_ERROR)
}

fn aes_dk(base_key: &[u8], constant_16: &[u8; 16]) -> Result<Vec<u8>, NTSTATUS> {
    if base_key.len() != 16 && base_key.len() != 32 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut derived = Vec::with_capacity(base_key.len());
    let mut block = *constant_16;
    while derived.len() < base_key.len() {
        block = aes_ecb_block(true, base_key, &block)?;
        derived.extend_from_slice(&block);
    }
    derived.truncate(base_key.len());
    Ok(derived)
}

fn aes_usage_constant(usage: u32, suffix: u8) -> [u8; 16] {
    let mut raw = [0u8; 5];
    raw[0..4].copy_from_slice(&usage.to_be_bytes());
    raw[4] = suffix;
    let folded = nfold(&raw, 16);
    folded.try_into().unwrap_or([0u8; 16])
}

/// RFC 3962 / NIST SP 800-38A CBC-CS3 ciphertext stealing encryption.
fn aes_cts_encrypt(key: &[u8], iv: &mut [u8; 16], plaintext: &[u8]) -> Result<Vec<u8>, NTSTATUS> {
    let len = plaintext.len();
    if len < 16 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 16 {
        let mut blk = [0u8; 16];
        for i in 0..16 {
            blk[i] = plaintext[i] ^ iv[i];
        }
        let ct = aes_ecb_block(true, key, &blk)?;
        *iv = ct;
        return Ok(ct.to_vec());
    }
    let rem = len % 16;
    let last_len = if rem == 0 { 16 } else { rem };
    let penult_off = len - last_len - 16;

    let mut out = vec![0u8; len];
    let mut chain = *iv;
    let mut off = 0usize;
    while off < penult_off {
        let mut blk = [0u8; 16];
        for i in 0..16 {
            blk[i] = plaintext[off + i] ^ chain[i];
        }
        chain = aes_ecb_block(true, key, &blk)?;
        out[off..off + 16].copy_from_slice(&chain);
        off += 16;
    }

    // Encrypt penultimate block P_{n-1}
    let mut p_penult = [0u8; 16];
    for i in 0..16 {
        p_penult[i] = plaintext[penult_off + i] ^ chain[i];
    }
    let e_penult = aes_ecb_block(true, key, &p_penult)?;

    // Zero-pad last partial block P_n, XOR with e_penult, encrypt -> e_last
    let mut p_last = [0u8; 16];
    p_last[..last_len].copy_from_slice(&plaintext[penult_off + 16..]);
    for i in 0..16 {
        p_last[i] ^= e_penult[i];
    }
    let e_last = aes_ecb_block(true, key, &p_last)?;

    // CS3 swap: C_{n-1} = e_last, C_n = e_penult[..last_len]
    out[penult_off..penult_off + 16].copy_from_slice(&e_last);
    out[penult_off + 16..].copy_from_slice(&e_penult[..last_len]);
    *iv = e_last;
    Ok(out)
}

/// RFC 3962 / NIST SP 800-38A CBC-CS3 ciphertext stealing decryption.
fn aes_cts_decrypt(key: &[u8], iv: &mut [u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, NTSTATUS> {
    let len = ciphertext.len();
    if len < 16 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 16 {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(ciphertext);
        let dec = aes_ecb_block(false, key, &blk)?;
        let mut pt = [0u8; 16];
        for i in 0..16 {
            pt[i] = dec[i] ^ iv[i];
        }
        *iv = blk;
        return Ok(pt.to_vec());
    }
    let rem = len % 16;
    let last_len = if rem == 0 { 16 } else { rem };
    let penult_off = len - last_len - 16;

    let mut out = vec![0u8; len];
    let mut chain = *iv;
    let mut off = 0usize;
    while off < penult_off {
        let mut cblk = [0u8; 16];
        cblk.copy_from_slice(&ciphertext[off..off + 16]);
        let dec = aes_ecb_block(false, key, &cblk)?;
        for i in 0..16 {
            out[off + i] = dec[i] ^ chain[i];
        }
        chain = cblk;
        off += 16;
    }

    let mut c_penult = [0u8; 16];
    c_penult.copy_from_slice(&ciphertext[penult_off..penult_off + 16]);
    let c_last = &ciphertext[penult_off + 16..];

    let d_penult = aes_ecb_block(false, key, &c_penult)?;
    for i in 0..last_len {
        out[penult_off + 16 + i] = d_penult[i] ^ c_last[i];
    }

    let mut e_penult = [0u8; 16];
    e_penult[..last_len].copy_from_slice(c_last);
    e_penult[last_len..].copy_from_slice(&d_penult[last_len..]);

    let p_penult_raw = aes_ecb_block(false, key, &e_penult)?;
    for i in 0..16 {
        out[penult_off + i] = p_penult_raw[i] ^ chain[i];
    }
    *iv = c_penult;
    Ok(out)
}

fn des_cbc_crypt(
    encrypt: bool,
    key: &[u8; 8],
    iv: &mut [u8; 8],
    data: &[u8],
) -> Result<Vec<u8>, NTSTATUS> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    sym_crypt_block_mode(
        SymAlg::Des,
        CipherMode::Cbc,
        encrypt,
        false,
        key,
        0,
        iv,
        0,
        data,
    )
}

fn des_ecb_block(encrypt: bool, key: &[u8; 8], block: &[u8; 8]) -> Result<[u8; 8], NTSTATUS> {
    let mut iv = [];
    let out = sym_crypt_block_mode(
        SymAlg::Des,
        CipherMode::Ecb,
        encrypt,
        false,
        key,
        0,
        &mut iv,
        0,
        block,
    )?;
    out.try_into().map_err(|_| STATUS_INTERNAL_ERROR)
}

const DES_WEAK_KEYS: [[u8; 8]; 16] = [
    [0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01],
    [0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE],
    [0x1F, 0x1F, 0x1F, 0x1F, 0x0E, 0x0E, 0x0E, 0x0E],
    [0xE0, 0xE0, 0xE0, 0xE0, 0xF1, 0xF1, 0xF1, 0xF1],
    [0x01, 0xFE, 0x01, 0xFE, 0x01, 0xFE, 0x01, 0xFE],
    [0xFE, 0x01, 0xFE, 0x01, 0xFE, 0x01, 0xFE, 0x01],
    [0x1F, 0xE0, 0x1F, 0xE0, 0x0E, 0xF1, 0x0E, 0xF1],
    [0xE0, 0x1F, 0xE0, 0x1F, 0xF1, 0x0E, 0xF1, 0x0E],
    [0x01, 0xE0, 0x01, 0xE0, 0x01, 0xF1, 0x01, 0xF1],
    [0xE0, 0x01, 0xE0, 0x01, 0xF1, 0x01, 0xF1, 0x01],
    [0x1F, 0xFE, 0x1F, 0xFE, 0x0E, 0xFE, 0x0E, 0xFE],
    [0xFE, 0x1F, 0xFE, 0x1F, 0xFE, 0x0E, 0xFE, 0x0E],
    [0x01, 0x1F, 0x01, 0x1F, 0x01, 0x0E, 0x01, 0x0E],
    [0x1F, 0x01, 0x1F, 0x01, 0x0E, 0x01, 0x0E, 0x01],
    [0xE0, 0xFE, 0xE0, 0xFE, 0xF1, 0xFE, 0xF1, 0xFE],
    [0xFE, 0xE0, 0xFE, 0xE0, 0xFE, 0xF1, 0xFE, 0xF1],
];

fn des_fix_parity(key: &mut [u8; 8]) {
    for byte in key.iter_mut() {
        let top = *byte & 0xFE;
        let odd_bit = if (top.count_ones() & 1) == 0 { 1 } else { 0 };
        *byte = top | odd_bit;
    }
}

fn des_is_weak_key(key: &[u8; 8]) -> bool {
    DES_WEAK_KEYS.iter().any(|wk| wk == key)
}

fn des_fix_key(key: &mut [u8; 8]) {
    des_fix_parity(key);
    if des_is_weak_key(key) {
        key[7] ^= 0xF0;
    }
}

fn reverse_7bits(b: u8) -> u8 {
    let mut v = b & 0x7F;
    let mut r = 0u8;
    for _ in 0..7 {
        r = (r << 1) | (v & 1);
        v >>= 1;
    }
    r
}

/// RFC 1510 / MIT DES `string_to_key` (zero-padded 8-byte blocks, fan-fold, DES-CBC).
fn mit_des_string_to_key(data: &[u8]) -> Result<[u8; 8], NTSTATUS> {
    let padded_len = if data.is_empty() {
        8
    } else {
        (data.len() + 7) & !7
    };
    let mut padded = vec![0u8; padded_len];
    padded[..data.len()].copy_from_slice(data);

    let mut temp = [0u8; 8];
    let mut forward = true;
    for chunk in padded.chunks_exact(8) {
        if forward {
            for i in 0..8 {
                temp[i] ^= (chunk[i] & 0x7F) << 1;
            }
        } else {
            for i in 0..8 {
                temp[7 - i] ^= reverse_7bits(chunk[i]) << 1;
            }
        }
        forward = !forward;
    }

    des_fix_key(&mut temp);
    let mut iv = temp;
    let enc = des_cbc_crypt(true, &temp, &mut iv, &padded)?;
    let mut key: [u8; 8] = enc[enc.len() - 8..].try_into().unwrap_or([0u8; 8]);
    des_fix_key(&mut key);
    Ok(key)
}

/// Reflected IEEE 802.3 CRC-32 polynomial `0xEDB88320`.
fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

// ---------------------------------------------------------------------------
// Global cryptdll registry state & opaque context tables
// ---------------------------------------------------------------------------

struct CryptDllState {
    csystems: Box<[KerbEcrypt; MAX_CSYSTEMS]>,
    csystem_count: usize,
    checksums: Box<[KerbCheckSum; MAX_CHECKSUMS]>,
    checksum_count: usize,
    rngs: Box<[KerbRng; MAX_RNGS]>,
    rng_count: usize,
}

impl CryptDllState {
    fn new_with_builtins() -> Self {
        let mut csystems = Box::new([KerbEcrypt::zeroed(); MAX_CSYSTEMS]);
        let builtins_cs = &builtin_tables().0;
        let csystem_count = builtins_cs.len();
        csystems[..csystem_count].copy_from_slice(builtins_cs);

        let mut checksums = Box::new([KerbCheckSum::zeroed(); MAX_CHECKSUMS]);
        let builtins_ck = &builtin_tables().1;
        let checksum_count = builtins_ck.len();
        checksums[..checksum_count].copy_from_slice(builtins_ck);

        let mut rngs = Box::new([KerbRng::zeroed(); MAX_RNGS]);
        rngs[0] = KerbRng {
            rng_type: KERB_RNG_BUILTIN,
            attributes: 1,
            initialize: 0,
            generate_random_bits: builtin_tables().2,
        };

        Self {
            csystems,
            csystem_count,
            checksums,
            checksum_count,
            rngs,
            rng_count: 1,
        }
    }
}

fn state() -> &'static Mutex<CryptDllState> {
    static STATE: OnceLock<Mutex<CryptDllState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(CryptDllState::new_with_builtins()))
}

enum CheckSumCtx {
    Crc32 {
        state: u32,
        final_invert: bool,
    },
    PlainDigest {
        digest: Digest,
        data: Vec<u8>,
    },
    HmacMd5 {
        key: Vec<u8>,
        data: Vec<u8>,
    },
    HmacSha1Aes {
        key: Vec<u8>,
        data: Vec<u8>,
    },
    DesMac {
        key: [u8; 8],
        iv: [u8; 8],
    },
    DesMacEx2 {
        key: [u8; 8],
        key_xor: [u8; 8],
        confounder: [u8; 8],
        iv: [u8; 8],
    },
    Md25 {
        key: [u8; 8],
        data: Vec<u8>,
    },
    Md5Des8 {
        data: Vec<u8>,
    },
}

enum CryptCtx {
    Aes {
        ke: Vec<u8>,
        ki: Vec<u8>,
        iv: [u8; 16],
        plain: bool,
    },
    Rc4Hmac {
        k1: [u8; 16],
        export_mode: bool,
    },
    Rc4Md4 {
        key: [u8; 16],
    },
    Rc4Plain {
        state: Rc4State,
    },
    Des {
        key: [u8; 8],
        iv: [u8; 8],
        kind: DesKind,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesKind {
    CbcMd5,
    CbcCrc,
    Plain,
}

fn next_handle() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x4344_0001);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn cksum_table() -> &'static Mutex<HashMap<usize, CheckSumCtx>> {
    static TBL: OnceLock<Mutex<HashMap<usize, CheckSumCtx>>> = OnceLock::new();
    TBL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn crypt_table() -> &'static Mutex<HashMap<usize, CryptCtx>> {
    static TBL: OnceLock<Mutex<HashMap<usize, CryptCtx>>> = OnceLock::new();
    TBL.get_or_init(|| Mutex::new(HashMap::new()))
}

// Registration must use the exact pointers published to the guest. Different
// codegen units can produce separate copies of a small Rust function. Never
// derive this allowlist from the writable registry or user-supplied entries.
type BuiltinTables = ([KerbEcrypt; 16], [KerbCheckSum; 16], usize);

fn builtin_tables() -> &'static BuiltinTables {
    static TABLES: OnceLock<BuiltinTables> = OnceLock::new();
    TABLES.get_or_init(|| (builtin_csystems(), builtin_checksums(), rng_builtin_generate as *const () as usize))
}

fn builtin_fn_list() -> &'static [usize] {
    static FNS: OnceLock<Vec<usize>> = OnceLock::new();
    FNS.get_or_init(|| {
        let (systems, checksums, rng) = builtin_tables();
        let mut slots = vec![*rng];
        slots.extend(systems.iter().flat_map(KerbEcrypt::callback_slots));
        slots.extend(checksums.iter().flat_map(KerbCheckSum::callback_slots));
        slots.retain(|&address| address != 0);
        slots.sort_unstable();
        slots.dedup();
        slots
    })
}

fn ensure_builtin_vas_registered() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    if crate::has_native_va_registrar() {
        REGISTERED.call_once(|| {
            for &f in builtin_fn_list() {
                crate::register_native_va(f as u64, f);
            }
        });
    }
}

fn is_builtin_fn(addr: usize) -> bool {
    addr != 0 && builtin_fn_list().contains(&addr)
}

fn is_valid_cd_callback(addr: usize) -> bool {
    addr != 0 && (is_builtin_fn(addr) || valid_callback(addr))
}

/// Generate random bytes through the currently active RNG (respecting custom
/// `CDRegisterRng` overrides just like retail `cryptdll.dll`).
unsafe fn active_random_bytes(len: usize) -> Result<Vec<u8>, NTSTATUS> {
    let mut buf = vec![0u8; len];
    if len == 0 {
        return Ok(buf);
    }
    if CDGenerateRandomBits(buf.as_mut_ptr(), len as u32) == 0 {
        return Err(STATUS_INTERNAL_ERROR);
    }
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Builtin RNG callback
// ---------------------------------------------------------------------------

unsafe extern "win64" fn rng_builtin_generate(buf: *mut u8, len: ULONG) -> BOOLEAN {
    if len == 0 {
        return 1;
    }
    let n = len as usize;
    if n > MAX_INPUT_BYTES || buf.is_null() || !guest_io_accessible(buf as usize, n, true) {
        return 0;
    }
    let mut tmp = vec![0u8; n];
    if !crate::det_entropy::fill(tmp.as_mut_ptr(), n) {
        libc::arc4random_buf(tmp.as_mut_ptr().cast::<c_void>(), n);
    }
    if write_guest_io_bytes(buf, &tmp).is_err() {
        return 0;
    }
    1
}

// ---------------------------------------------------------------------------
// Builtin KERB_CHECKSUM callbacks (all 16 builtin checksum types)
// ---------------------------------------------------------------------------

unsafe fn store_cksum_ctx(ctx: CheckSumCtx, out_ctx: *mut *mut c_void) -> NTSTATUS {
    let handle = next_handle();
    if write_guest_copy(out_ctx, handle as *mut c_void).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    cksum_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, ctx);
    STATUS_SUCCESS
}

unsafe extern "win64" fn ck_not_impl() -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

unsafe extern "win64" fn ck_crc32_init(_flags: ULONG, ctx: *mut *mut c_void) -> NTSTATUS {
    store_cksum_ctx(
        CheckSumCtx::Crc32 {
            state: 0,
            final_invert: false,
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_crc32_init_ex(
    _key: *const u8,
    _key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_crc32_init(0, ctx)
}

unsafe extern "win64" fn ck_real_crc32_init(_flags: ULONG, ctx: *mut *mut c_void) -> NTSTATUS {
    store_cksum_ctx(
        CheckSumCtx::Crc32 {
            state: 0xFFFF_FFFF,
            final_invert: true,
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_real_crc32_init_ex(
    _key: *const u8,
    _key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_real_crc32_init(0, ctx)
}

unsafe extern "win64" fn ck_md4_init(_flags: ULONG, ctx: *mut *mut c_void) -> NTSTATUS {
    store_cksum_ctx(
        CheckSumCtx::PlainDigest {
            digest: Digest::Md4,
            data: Vec::new(),
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_md4_init_ex(
    _key: *const u8,
    _key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_md4_init(0, ctx)
}

unsafe extern "win64" fn ck_md5_init(_flags: ULONG, ctx: *mut *mut c_void) -> NTSTATUS {
    store_cksum_ctx(
        CheckSumCtx::PlainDigest {
            digest: Digest::Md5,
            data: Vec::new(),
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_md5_init_ex(
    _key: *const u8,
    _key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_md5_init(0, ctx)
}

unsafe extern "win64" fn ck_sha1_init(_flags: ULONG, ctx: *mut *mut c_void) -> NTSTATUS {
    store_cksum_ctx(
        CheckSumCtx::PlainDigest {
            digest: Digest::Sha1,
            data: Vec::new(),
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_sha1_init_ex(
    _key: *const u8,
    _key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_sha1_init(0, ctx)
}

unsafe extern "win64" fn ck_hmac_md5_init_ex(
    key: *const u8,
    key_len: ULONG,
    usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    let Ok(raw_key) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let ksign = Digest::Md5.hmac(&raw_key, b"signaturekey\0");
    let data = usage.to_le_bytes().to_vec();
    store_cksum_ctx(CheckSumCtx::HmacMd5 { key: ksign, data }, ctx)
}

unsafe extern "win64" fn ck_hmac_md5_old_init_ex(
    key: *const u8,
    key_len: ULONG,
    usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    let Ok(raw_key) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let data = usage.to_le_bytes().to_vec();
    store_cksum_ctx(CheckSumCtx::HmacMd5 { key: raw_key, data }, ctx)
}

unsafe fn ck_aes_init_common(
    key: *const u8,
    key_len: ULONG,
    usage: ULONG,
    suffix: u8,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    if key_len != 16 && key_len != 32 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let derived = if usage == 0 {
        raw_key
    } else {
        let c = aes_usage_constant(usage, suffix);
        match aes_dk(&raw_key, &c) {
            Ok(k) => k,
            Err(st) => return st,
        }
    };
    store_cksum_ctx(
        CheckSumCtx::HmacSha1Aes {
            key: derived,
            data: Vec::new(),
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_aes_kc_init_ex(
    key: *const u8,
    key_len: ULONG,
    usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_aes_init_common(key, key_len, usage, 0x99, ctx)
}

unsafe extern "win64" fn ck_aes_ki_init_ex(
    key: *const u8,
    key_len: ULONG,
    usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    ck_aes_init_common(key, key_len, usage, 0x55, ctx)
}

unsafe extern "win64" fn ck_des_mac_k_init_ex(
    key: *const u8,
    key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = raw_key.try_into().unwrap();
    store_cksum_ctx(CheckSumCtx::DesMac { key: k, iv: k }, ctx)
}

unsafe extern "win64" fn ck_des_mac_zero_init_ex(
    key: *const u8,
    key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = raw_key.try_into().unwrap();
    store_cksum_ctx(
        CheckSumCtx::DesMac {
            key: k,
            iv: [0u8; 8],
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_des_mac_init_ex2(
    key: *const u8,
    key_len: ULONG,
    verify_cksum: *const u8,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = raw_key.try_into().unwrap();
    let mut k_xor = k;
    for b in k_xor.iter_mut() {
        *b ^= 0xF0;
    }
    let confounder: [u8; 8] = if !verify_cksum.is_null() {
        let Ok(enc_conf) = read_guest_bytes(verify_cksum, 8) else {
            return STATUS_INVALID_PARAMETER;
        };
        let enc_blk: [u8; 8] = enc_conf.try_into().unwrap();
        match des_ecb_block(false, &k_xor, &enc_blk) {
            Ok(c) => c,
            Err(st) => return st,
        }
    } else {
        match active_random_bytes(8) {
            Ok(v) => v.try_into().unwrap(),
            Err(st) => return st,
        }
    };
    let mut iv = [0u8; 8];
    if let Err(st) = des_cbc_crypt(true, &k, &mut iv, &confounder) {
        return st;
    }
    store_cksum_ctx(
        CheckSumCtx::DesMacEx2 {
            key: k,
            key_xor: k_xor,
            confounder,
            iv,
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_md25_init_ex(
    key: *const u8,
    key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = raw_key.try_into().unwrap();
    store_cksum_ctx(
        CheckSumCtx::Md25 {
            key: k,
            data: Vec::new(),
        },
        ctx,
    )
}

unsafe extern "win64" fn ck_md5_des8_init_ex(
    key: *const u8,
    key_len: ULONG,
    _usage: ULONG,
    ctx: *mut *mut c_void,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut rev_key = [0u8; 8];
    for i in 0..8 {
        rev_key[i] = raw_key[7 - i];
    }
    let mut iv = [0u8; 8];
    let zeros = [0u8; 16];
    let Ok(seed) = des_cbc_crypt(true, &rev_key, &mut iv, &zeros) else {
        return STATUS_INTERNAL_ERROR;
    };
    store_cksum_ctx(CheckSumCtx::Md5Des8 { data: seed }, ctx)
}

fn des_mac_feed(key: &[u8; 8], iv: &mut [u8; 8], data: &[u8]) -> Result<(), NTSTATUS> {
    if data.is_empty() {
        return Ok(());
    }
    let padded_len = (data.len() + 7) & !7;
    let mut padded = vec![0u8; padded_len];
    padded[..data.len()].copy_from_slice(data);
    let _ = des_cbc_crypt(true, key, iv, &padded)?;
    Ok(())
}

unsafe extern "win64" fn ck_sum(ctx: *mut c_void, size: ULONG, buf: *const u8) -> NTSTATUS {
    let Ok(input) = read_guest_bytes(buf, size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut guard = cksum_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = guard.get_mut(&(ctx as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    match entry {
        CheckSumCtx::Crc32 { state, .. } => {
            *state = crc32_update(*state, &input);
            STATUS_SUCCESS
        }
        CheckSumCtx::PlainDigest { data, .. }
        | CheckSumCtx::HmacMd5 { data, .. }
        | CheckSumCtx::HmacSha1Aes { data, .. }
        | CheckSumCtx::Md25 { data, .. }
        | CheckSumCtx::Md5Des8 { data } => {
            data.extend_from_slice(&input);
            STATUS_SUCCESS
        }
        CheckSumCtx::DesMac { key, iv } | CheckSumCtx::DesMacEx2 { key, iv, .. } => {
            match des_mac_feed(key, iv, &input) {
                Ok(()) => STATUS_SUCCESS,
                Err(st) => st,
            }
        }
    }
}

unsafe extern "win64" fn ck_finalize(ctx: *mut c_void, out_buf: *mut u8) -> NTSTATUS {
    let digest_bytes: Vec<u8> = {
        let guard = cksum_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(&(ctx as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        match entry {
            CheckSumCtx::Crc32 {
                state,
                final_invert,
            } => {
                let v = if *final_invert { !*state } else { *state };
                v.to_le_bytes().to_vec()
            }
            CheckSumCtx::PlainDigest { digest, data } => digest.hash(data),
            CheckSumCtx::HmacMd5 { key, data } => {
                let inner = Digest::Md5.hash(data);
                Digest::Md5.hmac(key, &inner)
            }
            CheckSumCtx::HmacSha1Aes { key, data } => {
                let mac = Digest::Sha1.hmac(key, data);
                mac[..12].to_vec()
            }
            CheckSumCtx::DesMac { iv, .. } => iv.to_vec(),
            CheckSumCtx::DesMacEx2 {
                key_xor,
                confounder,
                iv,
                ..
            } => {
                let mut combined = [0u8; 16];
                combined[0..8].copy_from_slice(confounder);
                combined[8..16].copy_from_slice(iv);
                let mut z_iv = [0u8; 8];
                match des_cbc_crypt(true, key_xor, &mut z_iv, &combined) {
                    Ok(v) => v,
                    Err(st) => return st,
                }
            }
            CheckSumCtx::Md25 { key, data } => {
                let md = Digest::Md5.hash(data);
                let mut z_iv = [0u8; 8];
                match des_cbc_crypt(true, key, &mut z_iv, &md) {
                    Ok(v) => v[8..16].to_vec(),
                    Err(st) => return st,
                }
            }
            CheckSumCtx::Md5Des8 { data } => {
                let md = Digest::Md5.hash(data);
                md[..8].to_vec()
            }
        }
    };
    match write_guest_bytes(out_buf, &digest_bytes) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn ck_finish(ctx_ptr: *mut *mut c_void) -> NTSTATUS {
    let Ok(handle) = read_guest_copy(ctx_ptr) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !handle.is_null() {
        let mut guard = cksum_table().lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&(handle as usize));
    }
    match write_guest_copy(ctx_ptr, null_mut()) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

// ---------------------------------------------------------------------------
// Builtin KERB_ECRYPT callbacks (all 16 builtin CSystems)
// ---------------------------------------------------------------------------

unsafe fn store_crypt_ctx(ctx: CryptCtx, out_ctx: *mut *mut c_void) -> NTSTATUS {
    let handle = next_handle();
    if write_guest_copy(out_ctx, handle as *mut c_void).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    crypt_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, ctx);
    STATUS_SUCCESS
}

unsafe extern "win64" fn crypt_finish(ctx_ptr: *mut *mut c_void) -> NTSTATUS {
    let Ok(handle) = read_guest_copy(ctx_ptr) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !handle.is_null() {
        let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&(handle as usize));
    }
    match write_guest_copy(ctx_ptr, null_mut()) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

// --- AES-128 / AES-256 CTS-HMAC-SHA1-96 and PLAIN ---

unsafe fn aes_init_common(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
    plain: bool,
) -> NTSTATUS {
    if write_guest_copy(ctx_out, null_mut()).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if key_size != 16 && key_size != 32 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, key_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (ke, ki) = if plain {
        (raw_key, Vec::new())
    } else {
        let Ok(ke) = aes_dk(&raw_key, &aes_usage_constant(usage, 0xAA)) else {
            return STATUS_INTERNAL_ERROR;
        };
        let Ok(ki) = aes_dk(&raw_key, &aes_usage_constant(usage, 0x55)) else {
            return STATUS_INTERNAL_ERROR;
        };
        (ke, ki)
    };
    store_crypt_ctx(
        CryptCtx::Aes {
            ke,
            ki,
            iv: [0u8; 16],
            plain,
        },
        ctx_out,
    )
}

unsafe extern "win64" fn aes_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    aes_init_common(key, key_size, usage, ctx_out, false)
}

unsafe extern "win64" fn aes_plain_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    aes_init_common(key, key_size, usage, ctx_out, true)
}

unsafe extern "win64" fn aes_encrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(out_cap) = read_guest_copy(output_size_ptr) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(total_len) = (input_size as usize).checked_add(28) else {
        return STATUS_INVALID_PARAMETER;
    };
    if (out_cap as usize) < total_len {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(plain) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (ke, ki) = {
        let guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(CryptCtx::Aes {
            ke,
            ki,
            plain: false,
            ..
        }) = guard.get(&(ctx as usize))
        else {
            return STATUS_INVALID_PARAMETER;
        };
        (ke.clone(), ki.clone())
    };
    let Ok(confounder) = active_random_bytes(16) else {
        return STATUS_INTERNAL_ERROR;
    };
    let mut msg = Vec::with_capacity(16 + plain.len());
    msg.extend_from_slice(&confounder);
    msg.extend_from_slice(&plain);
    let mac = Digest::Sha1.hmac(&ki, &msg);
    let mut iv = [0u8; 16];
    let Ok(mut ct) = aes_cts_encrypt(&ke, &mut iv, &msg) else {
        return STATUS_INTERNAL_ERROR;
    };
    ct.extend_from_slice(&mac[..12]);
    if write_guest_bytes(output, &ct).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, ct.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes_decrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(out_cap) = read_guest_copy(output_size_ptr) else {
        return STATUS_INVALID_PARAMETER;
    };
    if input_size < 28 {
        return STATUS_INVALID_PARAMETER;
    }
    let plain_len = (input_size - 28) as usize;
    if (out_cap as usize) < plain_len {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_in) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (ke, ki) = {
        let guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(CryptCtx::Aes {
            ke,
            ki,
            plain: false,
            ..
        }) = guard.get(&(ctx as usize))
        else {
            return STATUS_INVALID_PARAMETER;
        };
        (ke.clone(), ki.clone())
    };
    let ct_len = raw_in.len() - 12;
    let expected_tag = &raw_in[ct_len..];
    let mut iv = [0u8; 16];
    let Ok(dec) = aes_cts_decrypt(&ke, &mut iv, &raw_in[..ct_len]) else {
        return STATUS_INTERNAL_ERROR;
    };
    let actual_tag = Digest::Sha1.hmac(&ki, &dec);
    if !ct_eq(&actual_tag[..12], expected_tag) {
        return SEC_E_MESSAGE_ALTERED;
    }
    if write_guest_bytes(output, &dec[16..]).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, plain_len as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes_plain_encrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(out_cap) = read_guest_copy(output_size_ptr) else {
        return STATUS_INVALID_PARAMETER;
    };
    if out_cap < input_size || input_size < 16 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(plain) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(CryptCtx::Aes {
        ke,
        iv,
        plain: true,
        ..
    }) = guard.get_mut(&(ctx as usize))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(ct) = aes_cts_encrypt(ke, iv, &plain) else {
        return STATUS_INVALID_PARAMETER;
    };
    drop(guard);
    if write_guest_bytes(output, &ct).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, ct.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes_plain_decrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(out_cap) = read_guest_copy(output_size_ptr) else {
        return STATUS_INVALID_PARAMETER;
    };
    if out_cap < input_size || input_size < 16 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(ct) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(CryptCtx::Aes {
        ke,
        iv,
        plain: true,
        ..
    }) = guard.get_mut(&(ctx as usize))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(pt) = aes_cts_decrypt(ke, iv, &ct) else {
        return STATUS_INVALID_PARAMETER;
    };
    drop(guard);
    if write_guest_bytes(output, &pt).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, pt.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes_control_unsupported(
    _function: ULONG,
    _ctx: *mut c_void,
    _buf: *mut u8,
    _buf_size: ULONG,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "win64" fn aes_plain_control(
    function: ULONG,
    ctx: *mut c_void,
    buf: *mut u8,
    buf_size: ULONG,
) -> NTSTATUS {
    if function != 1 || buf_size != 4 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw) = read_guest_bytes(buf.cast_const(), 4) else {
        return STATUS_INVALID_PARAMETER;
    };
    let folded: [u8; 16] = nfold(&raw, 16).try_into().unwrap();
    let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(CryptCtx::Aes {
        ke,
        iv,
        plain: true,
        ..
    }) = guard.get_mut(&(ctx as usize))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    match aes_dk(ke, &folded) {
        Ok(new_key) => {
            *ke = new_key;
            *iv = [0u8; 16];
            STATUS_SUCCESS
        }
        Err(st) => st,
    }
}

unsafe fn aes_hash_password_common(
    password: *const c_void,
    salt: *const c_void,
    iter_count: ULONG,
    key_out: *mut u8,
    key_len: usize,
) -> NTSTATUS {
    if iter_count == 0 || iter_count > 1_000_000 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(pw_utf8) = read_unicode_utf8(password) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(salt_utf8) = read_unicode_utf8(salt) else {
        return STATUS_INVALID_PARAMETER;
    };
    let tkey = pbkdf2_hmac_sha1(&pw_utf8, &salt_utf8, iter_count, key_len);
    let constant: [u8; 16] = nfold(b"kerberos", 16).try_into().unwrap();
    let Ok(final_key) = aes_dk(&tkey, &constant) else {
        return STATUS_INTERNAL_ERROR;
    };
    match write_guest_bytes(key_out, &final_key) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes128_hash_password(
    password: *const c_void,
    salt: *const c_void,
    iter_count: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    aes_hash_password_common(password, salt, iter_count, key_out, 16)
}

unsafe extern "win64" fn aes256_hash_password(
    password: *const c_void,
    salt: *const c_void,
    iter_count: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    aes_hash_password_common(password, salt, iter_count, key_out, 32)
}

unsafe fn aes_random_key_common(
    seed: *const u8,
    seed_len: ULONG,
    key_out: *mut u8,
    key_len: usize,
) -> NTSTATUS {
    let bytes = if seed_len == 0 {
        match active_random_bytes(key_len) {
            Ok(v) => v,
            Err(st) => return st,
        }
    } else if seed_len as usize == key_len {
        match read_guest_bytes(seed, key_len) {
            Ok(v) => v,
            Err(st) => return st,
        }
    } else {
        return STATUS_NOT_SUPPORTED;
    };
    match write_guest_bytes(key_out, &bytes) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes128_random_key(
    seed: *const u8,
    seed_len: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    aes_random_key_common(seed, seed_len, key_out, 16)
}

unsafe extern "win64" fn aes256_random_key(
    seed: *const u8,
    seed_len: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    aes_random_key_common(seed, seed_len, key_out, 32)
}

fn aes_prf_bytes(key: &[u8], data: &[u8]) -> Result<[u8; 16], NTSTATUS> {
    let sha1 = Digest::Sha1.hash(data);
    let tmp1: [u8; 16] = sha1[..16].try_into().unwrap();
    let prf_const: [u8; 16] = nfold(b"prf", 16).try_into().unwrap();
    let kp = aes_dk(key, &prf_const)?;
    aes_ecb_block(true, &kp, &tmp1)
}

unsafe extern "win64" fn aes_prf(
    key: *const u8,
    key_len: ULONG,
    input: *const u8,
    input_len: ULONG,
    output: *mut u8,
) -> NTSTATUS {
    if key_len != 16 && key_len != 32 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(k) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(data) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(blk) = aes_prf_bytes(&k, &data) else {
        return STATUS_INTERNAL_ERROR;
    };
    match write_guest_bytes(output, &blk) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn aes_prf_plus(
    key: *const u8,
    key_len: ULONG,
    input: *const u8,
    input_len: ULONG,
    output: *mut u8,
    output_len: ULONG,
) -> NTSTATUS {
    if key_len != 16 && key_len != 32 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(k) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(data) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let want = output_len as usize;
    let mut out = Vec::with_capacity(want);
    let mut counter = 1u8;
    let mut buf = Vec::with_capacity(1 + data.len());
    buf.push(0);
    buf.extend_from_slice(&data);
    while out.len() < want {
        if counter == 0 {
            return STATUS_INVALID_PARAMETER;
        }
        buf[0] = counter;
        let Ok(blk) = aes_prf_bytes(&k, &buf) else {
            return STATUS_INTERNAL_ERROR;
        };
        let take = (want - out.len()).min(blk.len());
        out.extend_from_slice(&blk[..take]);
        counter = counter.wrapping_add(1);
    }
    match write_guest_bytes(output, &out) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

// --- RC4-HMAC / RC4-HMAC-EXP / RC4-MD4 / RC4-PLAIN ---

unsafe fn rc4_hmac_init_common(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
    export_mode: bool,
) -> NTSTATUS {
    let Ok(raw_key) = read_guest_bytes(key, key_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let usage_le = usage.to_le_bytes();
    let k1_vec = if export_mode {
        let mut msg = Vec::with_capacity(14);
        msg.extend_from_slice(b"fortybits\0");
        msg.extend_from_slice(&usage_le);
        let mut k = Digest::Md5.hmac(&raw_key, &msg);
        for b in k[7..16].iter_mut() {
            *b = 0xAB;
        }
        k
    } else {
        Digest::Md5.hmac(&raw_key, &usage_le)
    };
    let k1: [u8; 16] = k1_vec.try_into().unwrap();
    store_crypt_ctx(CryptCtx::Rc4Hmac { k1, export_mode }, ctx_out)
}

unsafe extern "win64" fn rc4_hmac_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    rc4_hmac_init_common(key, key_size, usage, ctx_out, false)
}

unsafe extern "win64" fn rc4_hmac_exp_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    rc4_hmac_init_common(key, key_size, usage, ctx_out, true)
}

unsafe extern "win64" fn rc4_hmac_old_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    rc4_hmac_init_common(key, key_size, usage, ctx_out, false)
}

unsafe extern "win64" fn rc4_hmac_old_exp_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    rc4_hmac_init_common(key, key_size, usage, ctx_out, true)
}

unsafe extern "win64" fn rc4_md4_initialize(
    key: *const u8,
    key_size: ULONG,
    _usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    if key_size != 16 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 16) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 16] = raw_key.try_into().unwrap();
    store_crypt_ctx(CryptCtx::Rc4Md4 { key: k }, ctx_out)
}

unsafe fn rc4_plain_init_common(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
    export_mode: bool,
) -> NTSTATUS {
    let Ok(raw_key) = read_guest_bytes(key, key_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let usage_le = usage.to_le_bytes();
    let derived = if export_mode {
        let mut msg = Vec::with_capacity(14);
        msg.extend_from_slice(b"fortybits\0");
        msg.extend_from_slice(&usage_le);
        let mut k = Digest::Md5.hmac(&raw_key, &msg);
        for b in k[7..16].iter_mut() {
            *b = 0xAB;
        }
        k
    } else {
        Digest::Md5.hmac(&raw_key, &usage_le)
    };
    store_crypt_ctx(
        CryptCtx::Rc4Plain {
            state: Rc4State::new(&derived),
        },
        ctx_out,
    )
}

unsafe extern "win64" fn rc4_plain_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    rc4_plain_init_common(key, key_size, usage, ctx_out, false)
}

unsafe extern "win64" fn rc4_plain_exp_initialize(
    key: *const u8,
    key_size: ULONG,
    usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    rc4_plain_init_common(key, key_size, usage, ctx_out, true)
}

unsafe extern "win64" fn rc4_encrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(plain) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let snapshot = {
        let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(&(ctx as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        match entry {
            CryptCtx::Rc4Plain { state } => {
                let ct = state.apply(&plain);
                drop(guard);
                if write_guest_bytes(output, &ct).is_err() {
                    return STATUS_INVALID_PARAMETER;
                }
                return match write_guest_copy(output_size_ptr, ct.len() as ULONG) {
                    Ok(()) => STATUS_SUCCESS,
                    Err(st) => st,
                };
            }
            CryptCtx::Rc4Hmac { k1, export_mode } => Some((*k1, *export_mode, false)),
            CryptCtx::Rc4Md4 { key } => Some((*key, false, true)),
            _ => return STATUS_INVALID_PARAMETER,
        }
    };
    let Some((k1, export_mode, is_md4)) = snapshot else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(confounder) = active_random_bytes(8) else {
        return STATUS_INTERNAL_ERROR;
    };
    let mut conf_and_plain = Vec::with_capacity(8 + plain.len());
    conf_and_plain.extend_from_slice(&confounder);
    conf_and_plain.extend_from_slice(&plain);

    let out = if is_md4 {
        let cksum = Digest::Md4.hash(&conf_and_plain);
        let mut rc4 = Rc4State::new(&k1);
        let mut body = Vec::with_capacity(16 + conf_and_plain.len());
        body.extend_from_slice(&cksum);
        body.extend_from_slice(&conf_and_plain);
        rc4.apply(&body)
    } else {
        let mut k1_use = k1;
        if export_mode {
            for b in k1_use[7..16].iter_mut() {
                *b = 0xAB;
            }
        }
        let cksum = Digest::Md5.hmac(&k1_use, &conf_and_plain);
        let k3 = Digest::Md5.hmac(&k1_use, &cksum);
        let mut rc4 = Rc4State::new(&k3);
        let ct = rc4.apply(&conf_and_plain);
        let mut combined = Vec::with_capacity(16 + ct.len());
        combined.extend_from_slice(&cksum);
        combined.extend_from_slice(&ct);
        combined
    };
    if write_guest_bytes(output, &out).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, out.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn rc4_decrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(ct) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let snapshot = {
        let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(&(ctx as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        match entry {
            CryptCtx::Rc4Plain { state } => {
                let pt = state.apply(&ct);
                drop(guard);
                if write_guest_bytes(output, &pt).is_err() {
                    return STATUS_INVALID_PARAMETER;
                }
                return match write_guest_copy(output_size_ptr, pt.len() as ULONG) {
                    Ok(()) => STATUS_SUCCESS,
                    Err(st) => st,
                };
            }
            CryptCtx::Rc4Hmac { k1, export_mode } => Some((*k1, *export_mode, false)),
            CryptCtx::Rc4Md4 { key } => Some((*key, false, true)),
            _ => return STATUS_INVALID_PARAMETER,
        }
    };
    let Some((k1, export_mode, is_md4)) = snapshot else {
        return STATUS_INVALID_PARAMETER;
    };
    if ct.len() < 24 {
        return STATUS_INVALID_PARAMETER;
    }
    let plain_bytes = if is_md4 {
        let mut rc4 = Rc4State::new(&k1);
        let dec = rc4.apply(&ct);
        let expected = &dec[..16];
        let body = &dec[16..];
        let actual = Digest::Md4.hash(body);
        if !ct_eq(&actual, expected) {
            return STATUS_UNSUCCESSFUL;
        }
        body[8..].to_vec()
    } else {
        let mut k1_use = k1;
        if export_mode {
            for b in k1_use[7..16].iter_mut() {
                *b = 0xAB;
            }
        }
        let expected_cksum = &ct[..16];
        let k3 = Digest::Md5.hmac(&k1_use, expected_cksum);
        let mut rc4 = Rc4State::new(&k3);
        let dec = rc4.apply(&ct[16..]);
        let actual_cksum = Digest::Md5.hmac(&k1_use, &dec);
        if !ct_eq(&actual_cksum, expected_cksum) {
            return STATUS_UNSUCCESSFUL;
        }
        dec[8..].to_vec()
    };
    if write_guest_bytes(output, &plain_bytes).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, plain_bytes.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn rc4_hash_password(
    password: *const c_void,
    _salt: *const c_void,
    _iter_count: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    let Ok(pw_bytes) = read_unicode_bytes(password) else {
        return STATUS_INVALID_PARAMETER;
    };
    let hash = Digest::Md4.hash(&pw_bytes);
    match write_guest_bytes(key_out, &hash) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn rc4_random_key(
    seed: *const u8,
    seed_len: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    let bytes = if seed_len == 0 {
        match active_random_bytes(16) {
            Ok(v) => v,
            Err(st) => return st,
        }
    } else if seed_len == 16 {
        match read_guest_bytes(seed, 16) {
            Ok(v) => v,
            Err(st) => return st,
        }
    } else {
        return STATUS_NOT_SUPPORTED;
    };
    match write_guest_bytes(key_out, &bytes) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn rc4_md4_random_key(
    _seed: *const u8,
    _seed_len: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    let mut key = [0xABu8; 16];
    let Ok(rand5) = active_random_bytes(5) else {
        return STATUS_INTERNAL_ERROR;
    };
    key[..5].copy_from_slice(&rand5);
    match write_guest_bytes(key_out, &key) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn rc4_control(
    _function: ULONG,
    _ctx: *mut c_void,
    _buf: *mut u8,
    _buf_size: ULONG,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

unsafe extern "win64" fn rc4_prf(
    key: *const u8,
    key_len: ULONG,
    input: *const u8,
    input_len: ULONG,
    output: *mut u8,
) -> NTSTATUS {
    let Ok(k) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(data) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mac = Digest::Sha1.hmac(&k, &data);
    match write_guest_bytes(output, &mac) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn rc4_prf_plus(
    key: *const u8,
    key_len: ULONG,
    input: *const u8,
    input_len: ULONG,
    output: *mut u8,
    output_len: ULONG,
) -> NTSTATUS {
    let Ok(k) = read_guest_bytes(key, key_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(data) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let want = output_len as usize;
    let mut out = Vec::with_capacity(want);
    let mut counter = 1u8;
    let mut buf = Vec::with_capacity(1 + data.len());
    buf.push(0);
    buf.extend_from_slice(&data);
    while out.len() < want {
        if counter == 0 {
            return STATUS_INVALID_PARAMETER;
        }
        buf[0] = counter;
        let mac = Digest::Sha1.hmac(&k, &buf);
        let take = (want - out.len()).min(mac.len());
        out.extend_from_slice(&mac[..take]);
        counter = counter.wrapping_add(1);
    }
    match write_guest_bytes(output, &out) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

// --- DES-CBC-MD5 / DES-CBC-CRC / DES-Plain ---

unsafe fn des_init_common(
    key: *const u8,
    key_size: ULONG,
    ctx_out: *mut *mut c_void,
    kind: DesKind,
) -> NTSTATUS {
    if key_size != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw_key) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = raw_key.try_into().unwrap();
    let iv = if kind == DesKind::CbcCrc { k } else { [0u8; 8] };
    store_crypt_ctx(CryptCtx::Des { key: k, iv, kind }, ctx_out)
}

unsafe extern "win64" fn des_md5_initialize(
    key: *const u8,
    key_size: ULONG,
    _usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    des_init_common(key, key_size, ctx_out, DesKind::CbcMd5)
}

unsafe extern "win64" fn des_crc_initialize(
    key: *const u8,
    key_size: ULONG,
    _usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    des_init_common(key, key_size, ctx_out, DesKind::CbcCrc)
}

unsafe extern "win64" fn des_plain_initialize(
    key: *const u8,
    key_size: ULONG,
    _usage: ULONG,
    ctx_out: *mut *mut c_void,
) -> NTSTATUS {
    des_init_common(key, key_size, ctx_out, DesKind::Plain)
}

unsafe extern "win64" fn des_encrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(plain) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (key, mut iv, kind) = {
        let guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(CryptCtx::Des { key, iv, kind }) = guard.get(&(ctx as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        (*key, *iv, *kind)
    };
    let ct = match kind {
        DesKind::Plain => {
            if plain.len() % 8 != 0 {
                return STATUS_INVALID_PARAMETER;
            }
            match des_cbc_crypt(true, &key, &mut iv, &plain) {
                Ok(v) => v,
                Err(st) => return st,
            }
        }
        DesKind::CbcMd5 | DesKind::CbcCrc => {
            let cksum_len = if kind == DesKind::CbcMd5 { 16 } else { 4 };
            let raw_len = 8 + cksum_len + plain.len();
            let padded_len = (raw_len + 7) & !7;
            let Ok(confounder) = active_random_bytes(8) else {
                return STATUS_INTERNAL_ERROR;
            };
            let mut block = vec![0u8; padded_len];
            block[0..8].copy_from_slice(&confounder);
            block[8 + cksum_len..8 + cksum_len + plain.len()].copy_from_slice(&plain);
            if kind == DesKind::CbcMd5 {
                let md = Digest::Md5.hash(&block);
                block[8..24].copy_from_slice(&md);
            } else {
                let crc = crc32_update(0, &block);
                block[8..12].copy_from_slice(&crc.to_le_bytes());
            }
            let mut enc_iv = if kind == DesKind::CbcCrc {
                key
            } else {
                [0u8; 8]
            };
            match des_cbc_crypt(true, &key, &mut enc_iv, &block) {
                Ok(v) => v,
                Err(st) => return st,
            }
        }
    };
    if kind == DesKind::Plain {
        let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(CryptCtx::Des { iv: stored_iv, .. }) = guard.get_mut(&(ctx as usize)) {
            *stored_iv = iv;
        }
    }
    if write_guest_bytes(output, &ct).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, ct.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn des_decrypt(
    ctx: *mut c_void,
    input: *const u8,
    input_size: ULONG,
    output: *mut u8,
    output_size_ptr: *mut ULONG,
) -> NTSTATUS {
    let Ok(ct) = read_guest_bytes(input, input_size as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    if ct.len() % 8 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let (key, mut iv, kind) = {
        let guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(CryptCtx::Des { key, iv, kind }) = guard.get(&(ctx as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        (*key, *iv, *kind)
    };
    let pt = match kind {
        DesKind::Plain => match des_cbc_crypt(false, &key, &mut iv, &ct) {
            Ok(v) => v,
            Err(st) => return st,
        },
        DesKind::CbcMd5 | DesKind::CbcCrc => {
            let cksum_len = if kind == DesKind::CbcMd5 { 16 } else { 4 };
            if ct.len() < 8 + cksum_len {
                return SEC_E_MESSAGE_ALTERED;
            }
            let mut dec_iv = if kind == DesKind::CbcCrc {
                key
            } else {
                [0u8; 8]
            };
            let Ok(mut dec) = des_cbc_crypt(false, &key, &mut dec_iv, &ct) else {
                return STATUS_INTERNAL_ERROR;
            };
            let stored = dec[8..8 + cksum_len].to_vec();
            for b in dec[8..8 + cksum_len].iter_mut() {
                *b = 0;
            }
            let valid = if kind == DesKind::CbcMd5 {
                ct_eq(&Digest::Md5.hash(&dec), &stored)
            } else {
                ct_eq(&crc32_update(0, &dec).to_le_bytes(), &stored)
            };
            if !valid {
                return SEC_E_MESSAGE_ALTERED;
            }
            dec[8 + cksum_len..].to_vec()
        }
    };
    if kind == DesKind::Plain {
        let mut guard = crypt_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(CryptCtx::Des { iv: stored_iv, .. }) = guard.get_mut(&(ctx as usize)) {
            *stored_iv = iv;
        }
    }
    if write_guest_bytes(output, &pt).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match write_guest_copy(output_size_ptr, pt.len() as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn des_hash_password(
    password: *const c_void,
    salt: *const c_void,
    _iter_count: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    let Ok(pw) = read_unicode_utf8(password) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut combined = pw;
    if !salt.is_null() {
        if let Ok(s) = read_unicode_utf8(salt) {
            combined.extend_from_slice(&s);
        }
    }
    let Ok(key) = mit_des_string_to_key(&combined) else {
        return STATUS_INTERNAL_ERROR;
    };
    match write_guest_bytes(key_out, &key) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn des_random_key(
    seed: *const u8,
    seed_len: ULONG,
    key_out: *mut u8,
) -> NTSTATUS {
    let key = if seed_len == 0 {
        let mut chosen = [0u8; 8];
        for _ in 0..32 {
            let Ok(raw) = active_random_bytes(16) else {
                return STATUS_INTERNAL_ERROR;
            };
            let Ok(cand) = mit_des_string_to_key(&raw) else {
                return STATUS_INTERNAL_ERROR;
            };
            if !des_is_weak_key(&cand) {
                chosen = cand;
                break;
            }
        }
        chosen
    } else if seed_len == 8 {
        let Ok(raw) = read_guest_bytes(seed, 8) else {
            return STATUS_INVALID_PARAMETER;
        };
        let mut k: [u8; 8] = raw.try_into().unwrap();
        des_fix_key(&mut k);
        k
    } else {
        return STATUS_NOT_SUPPORTED;
    };
    match write_guest_bytes(key_out, &key) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn des_control(
    _function: ULONG,
    _ctx: *mut c_void,
    _buf: *mut u8,
    _buf_size: ULONG,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

fn des_prf_bytes(key: &[u8; 8], data: &[u8]) -> Result<[u8; 8], NTSTATUS> {
    let md = Digest::Md5.hash(data);
    let mut iv = [0u8; 8];
    let enc = des_cbc_crypt(true, key, &mut iv, &md[..8])?;
    enc.try_into().map_err(|_| STATUS_INTERNAL_ERROR)
}

unsafe extern "win64" fn des_prf(
    key: *const u8,
    key_len: ULONG,
    input: *const u8,
    input_len: ULONG,
    output: *mut u8,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(k_vec) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(data) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = k_vec.try_into().unwrap();
    let Ok(blk) = des_prf_bytes(&k, &data) else {
        return STATUS_INTERNAL_ERROR;
    };
    match write_guest_bytes(output, &blk) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

unsafe extern "win64" fn des_prf_plus(
    key: *const u8,
    key_len: ULONG,
    input: *const u8,
    input_len: ULONG,
    output: *mut u8,
    output_len: ULONG,
) -> NTSTATUS {
    if key_len != 8 {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(k_vec) = read_guest_bytes(key, 8) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(data) = read_guest_bytes(input, input_len as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let k: [u8; 8] = k_vec.try_into().unwrap();
    let want = output_len as usize;
    let mut out = Vec::with_capacity(want);
    let mut counter = 1u8;
    let mut buf = Vec::with_capacity(1 + data.len());
    buf.push(0);
    buf.extend_from_slice(&data);
    while out.len() < want {
        if counter == 0 {
            return STATUS_INVALID_PARAMETER;
        }
        buf[0] = counter;
        let Ok(blk) = des_prf_bytes(&k, &buf) else {
            return STATUS_INTERNAL_ERROR;
        };
        let take = (want - out.len()).min(blk.len());
        out.extend_from_slice(&blk[..take]);
        counter = counter.wrapping_add(1);
    }
    match write_guest_bytes(output, &out) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

// ---------------------------------------------------------------------------
// Builtin descriptor tables (exact retail order and attributes)
// ---------------------------------------------------------------------------

fn builtin_csystems() -> [KerbEcrypt; 16] {
    [
        KerbEcrypt {
            encryption_type: ETYPE_AES256_CTS_HMAC_SHA1_96,
            block_size: 1,
            exportable_encryption_type: ETYPE_AES256_CTS_HMAC_SHA1_96,
            key_size: 32,
            size: 28,
            preferred_checksum: CKSUM_HMAC_SHA1_96_AES256,
            attributes: 0x0d,
            reserved: 0,
            name: NAME_AES256.as_ptr(),
            initialize: aes_initialize as *const () as usize,
            encrypt: aes_encrypt as *const () as usize,
            decrypt: aes_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: aes256_hash_password as *const () as usize,
            random_key: aes256_random_key as *const () as usize,
            control: aes_control_unsupported as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: aes_prf as *const () as usize,
            prf_plus: aes_prf_plus as *const () as usize,
        },
        KerbEcrypt {
            encryption_type: ETYPE_AES128_CTS_HMAC_SHA1_96,
            block_size: 1,
            exportable_encryption_type: ETYPE_AES128_CTS_HMAC_SHA1_96,
            key_size: 16,
            size: 28,
            preferred_checksum: CKSUM_HMAC_SHA1_96_AES128,
            attributes: 0x0d,
            reserved: 0,
            name: NAME_AES128.as_ptr(),
            initialize: aes_initialize as *const () as usize,
            encrypt: aes_encrypt as *const () as usize,
            decrypt: aes_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: aes128_hash_password as *const () as usize,
            random_key: aes128_random_key as *const () as usize,
            control: aes_control_unsupported as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: aes_prf as *const () as usize,
            prf_plus: aes_prf_plus as *const () as usize,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_HMAC,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_HMAC_EXP,
            key_size: 16,
            size: 24,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x04,
            reserved: 0,
            name: NAME_RC4_HMAC.as_ptr(),
            initialize: rc4_hmac_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: rc4_prf as *const () as usize,
            prf_plus: rc4_prf_plus as *const () as usize,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_HMAC_OLD,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_HMAC_OLD_EXP,
            key_size: 16,
            size: 24,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x04,
            reserved: 0,
            name: NAME_RC4_HMAC.as_ptr(),
            initialize: rc4_hmac_old_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_MD4,
            block_size: 1,
            exportable_encryption_type: 0,
            key_size: 16,
            size: 24,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x04,
            reserved: 0,
            name: NAME_RC4_MD4.as_ptr(),
            initialize: rc4_md4_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_md4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_DES_CBC_MD5,
            block_size: 8,
            exportable_encryption_type: ETYPE_DES_CBC_MD5,
            key_size: 8,
            size: 24,
            preferred_checksum: CKSUM_MD5,
            attributes: 0x07,
            reserved: 0,
            name: NAME_DES_CBC_MD5.as_ptr(),
            initialize: des_md5_initialize as *const () as usize,
            encrypt: des_encrypt as *const () as usize,
            decrypt: des_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: des_hash_password as *const () as usize,
            random_key: des_random_key as *const () as usize,
            control: des_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: des_prf as *const () as usize,
            prf_plus: des_prf_plus as *const () as usize,
        },
        KerbEcrypt {
            encryption_type: ETYPE_DES_CBC_CRC,
            block_size: 8,
            exportable_encryption_type: ETYPE_DES_CBC_CRC,
            key_size: 8,
            size: 24,
            preferred_checksum: CKSUM_CRC32,
            attributes: 0x07,
            reserved: 0,
            name: NAME_DES_CBC_CRC.as_ptr(),
            initialize: des_crc_initialize as *const () as usize,
            encrypt: des_encrypt as *const () as usize,
            decrypt: des_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: des_hash_password as *const () as usize,
            random_key: des_random_key as *const () as usize,
            control: des_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: des_prf as *const () as usize,
            prf_plus: des_prf_plus as *const () as usize,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_PLAIN,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_PLAIN_EXP,
            key_size: 16,
            size: 0,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x00,
            reserved: 0,
            name: NAME_RC4.as_ptr(),
            initialize: rc4_plain_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_PLAIN_EXP,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_PLAIN_EXP,
            key_size: 16,
            size: 0,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x02,
            reserved: 0,
            name: NAME_RC4_EXP.as_ptr(),
            initialize: rc4_plain_exp_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_HMAC_EXP,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_HMAC_EXP,
            key_size: 16,
            size: 24,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x06,
            reserved: 0,
            name: NAME_RC4_HMAC.as_ptr(),
            initialize: rc4_hmac_exp_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: rc4_prf as *const () as usize,
            prf_plus: rc4_prf_plus as *const () as usize,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_HMAC_OLD_EXP,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_HMAC_OLD_EXP,
            key_size: 16,
            size: 24,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x06,
            reserved: 0,
            name: NAME_RC4_HMAC.as_ptr(),
            initialize: rc4_hmac_old_exp_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_PLAIN_OLD,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_PLAIN_OLD_EXP,
            key_size: 16,
            size: 0,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x00,
            reserved: 0,
            name: NAME_RC4.as_ptr(),
            initialize: rc4_plain_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_RC4_PLAIN_OLD_EXP,
            block_size: 1,
            exportable_encryption_type: ETYPE_RC4_PLAIN_OLD_EXP,
            key_size: 16,
            size: 0,
            preferred_checksum: CKSUM_MD4,
            attributes: 0x02,
            reserved: 0,
            name: NAME_RC4_EXP.as_ptr(),
            initialize: rc4_plain_exp_initialize as *const () as usize,
            encrypt: rc4_encrypt as *const () as usize,
            decrypt: rc4_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: rc4_hash_password as *const () as usize,
            random_key: rc4_random_key as *const () as usize,
            control: rc4_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_DES_PLAIN,
            block_size: 8,
            exportable_encryption_type: ETYPE_DES_PLAIN,
            key_size: 8,
            size: 0,
            preferred_checksum: CKSUM_CRC32,
            attributes: 0x03,
            reserved: 0,
            name: NAME_DES_PLAIN.as_ptr(),
            initialize: des_plain_initialize as *const () as usize,
            encrypt: des_encrypt as *const () as usize,
            decrypt: des_decrypt as *const () as usize,
            finish: crypt_finish as *const () as usize,
            hash_password: des_hash_password as *const () as usize,
            random_key: des_random_key as *const () as usize,
            control: des_control as *const () as usize,
            encrypt_plain: 0,
            decrypt_plain: 0,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_AES256_PLAIN,
            block_size: 16,
            exportable_encryption_type: ETYPE_AES256_PLAIN,
            key_size: 32,
            size: 0,
            preferred_checksum: CKSUM_HMAC_SHA1_96_AES256,
            attributes: 0x09,
            reserved: 0,
            name: NAME_AES256_PLAIN.as_ptr(),
            initialize: aes_plain_initialize as *const () as usize,
            encrypt: 0,
            decrypt: 0,
            finish: crypt_finish as *const () as usize,
            hash_password: aes256_hash_password as *const () as usize,
            random_key: aes256_random_key as *const () as usize,
            control: aes_plain_control as *const () as usize,
            encrypt_plain: aes_plain_encrypt as *const () as usize,
            decrypt_plain: aes_plain_decrypt as *const () as usize,
            prf: 0,
            prf_plus: 0,
        },
        KerbEcrypt {
            encryption_type: ETYPE_AES128_PLAIN,
            block_size: 16,
            exportable_encryption_type: ETYPE_AES128_PLAIN,
            key_size: 16,
            size: 0,
            preferred_checksum: CKSUM_HMAC_SHA1_96_AES128,
            attributes: 0x09,
            reserved: 0,
            name: NAME_AES128_PLAIN.as_ptr(),
            initialize: aes_plain_initialize as *const () as usize,
            encrypt: 0,
            decrypt: 0,
            finish: crypt_finish as *const () as usize,
            hash_password: aes128_hash_password as *const () as usize,
            random_key: aes128_random_key as *const () as usize,
            control: aes_plain_control as *const () as usize,
            encrypt_plain: aes_plain_encrypt as *const () as usize,
            decrypt_plain: aes_plain_decrypt as *const () as usize,
            prf: 0,
            prf_plus: 0,
        },
    ]
}

fn builtin_checksums() -> [KerbCheckSum; 16] {
    let sum = ck_sum as *const () as usize;
    let finalize = ck_finalize as *const () as usize;
    let finish = ck_finish as *const () as usize;
    let not_impl = ck_not_impl as *const () as usize;
    [
        KerbCheckSum {
            checksum_type: CKSUM_HMAC_MD5_OLD,
            checksum_size: 16,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_hmac_md5_old_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_HMAC_MD5,
            checksum_size: 16,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_hmac_md5_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_MD4,
            checksum_size: 16,
            attributes: 0x00,
            reserved: 0,
            initialize: ck_md4_init as *const () as usize,
            sum,
            finalize,
            finish,
            initialize_ex: ck_md4_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_MD5,
            checksum_size: 16,
            attributes: 0x00,
            reserved: 0,
            initialize: ck_md5_init as *const () as usize,
            sum,
            finalize,
            finish,
            initialize_ex: ck_md5_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_CRC32,
            checksum_size: 4,
            attributes: 0x00,
            reserved: 0,
            initialize: ck_crc32_init as *const () as usize,
            sum,
            finalize,
            finish,
            initialize_ex: ck_crc32_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_MD25,
            checksum_size: 8,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_md25_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_MD5_DES8,
            checksum_size: 8,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_md5_des8_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_DES_MAC_ZERO,
            checksum_size: 8,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_des_mac_zero_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_REAL_CRC32,
            checksum_size: 4,
            attributes: 0x00,
            reserved: 0,
            initialize: ck_real_crc32_init as *const () as usize,
            sum,
            finalize,
            finish,
            initialize_ex: ck_real_crc32_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_DES_MAC,
            checksum_size: 16,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: not_impl,
            initialize_ex2: ck_des_mac_init_ex2 as *const () as usize,
        },
        KerbCheckSum {
            checksum_type: CKSUM_DES_MAC_K,
            checksum_size: 8,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_des_mac_k_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_HMAC_SHA1_96_AES128,
            checksum_size: 12,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_aes_kc_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_HMAC_SHA1_96_AES256,
            checksum_size: 12,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_aes_kc_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_HMAC_SHA1_96_AES128_KI,
            checksum_size: 12,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_aes_ki_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_HMAC_SHA1_96_AES256_KI,
            checksum_size: 12,
            attributes: 0x02,
            reserved: 0,
            initialize: not_impl,
            sum,
            finalize,
            finish,
            initialize_ex: ck_aes_ki_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
        KerbCheckSum {
            checksum_type: CKSUM_SHA1,
            checksum_size: 20,
            attributes: 0x01,
            reserved: 0,
            initialize: ck_sha1_init as *const () as usize,
            sum,
            finalize,
            finish,
            initialize_ex: ck_sha1_init_ex as *const () as usize,
            initialize_ex2: 0,
        },
    ]
}

// ---------------------------------------------------------------------------
// Exported cryptdll.dll functions (11 Wine 12 stub replacements)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CDRegisterCSystem(csystem: *const KerbEcrypt) -> NTSTATUS {
    ensure_builtin_vas_registered();
    let Ok(entry) = read_guest_copy(csystem) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !entry.name.is_null() && !guest_io_accessible(entry.name as usize, 2, false) {
        return STATUS_INVALID_PARAMETER;
    }
    for slot in entry.callback_slots() {
        if slot != 0 && !is_valid_cd_callback(slot) {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.csystem_count >= MAX_CSYSTEMS {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    let idx = guard.csystem_count;
    guard.csystems[idx] = entry;
    guard.csystem_count = idx + 1;
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CDBuildVect(
    csystem_count: *mut ULONG,
    csystem_array: *mut i32,
) -> NTSTATUS {
    ensure_builtin_vas_registered();
    if csystem_count.is_null()
        || !guest_io_accessible(csystem_count as usize, size_of::<ULONG>(), true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let etypes: Vec<i32> = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.csystems[..guard.csystem_count]
            .iter()
            .map(|cs| cs.encryption_type)
            .collect()
    };
    let count = etypes.len();
    if !csystem_array.is_null() && count > 0 {
        let byte_len = count * size_of::<i32>();
        if !guest_io_accessible(csystem_array as usize, byte_len, true) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut raw = Vec::with_capacity(byte_len);
        for et in &etypes {
            raw.extend_from_slice(&et.to_le_bytes());
        }
        if write_guest_io_bytes(csystem_array.cast(), &raw).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }
    match write_guest_copy(csystem_count, count as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

pub unsafe extern "win64" fn CDBuildIntegrityVect(
    csystem_count: *mut ULONG,
    csystem_array: *mut i32,
) -> NTSTATUS {
    ensure_builtin_vas_registered();
    let Ok(in_cap) = read_guest_copy(csystem_count) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !guest_io_accessible(csystem_count as usize, size_of::<ULONG>(), true) {
        return STATUS_INVALID_PARAMETER;
    }
    let etypes: Vec<i32> = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.csystems[..guard.csystem_count]
            .iter()
            .filter(|cs| (cs.attributes & CSYSTEM_INTEGRITY_PROTECTED) != 0)
            .map(|cs| cs.encryption_type)
            .collect()
    };
    let found = etypes.len();
    if !csystem_array.is_null() {
        if (in_cap as usize) < found {
            return STATUS_BUFFER_TOO_SMALL;
        }
        if found > 0 {
            let byte_len = found * size_of::<i32>();
            if !guest_io_accessible(csystem_array as usize, byte_len, true) {
                return STATUS_INVALID_PARAMETER;
            }
            let mut raw = Vec::with_capacity(byte_len);
            for et in &etypes {
                raw.extend_from_slice(&et.to_le_bytes());
            }
            if write_guest_io_bytes(csystem_array.cast(), &raw).is_err() {
                return STATUS_INVALID_PARAMETER;
            }
        }
    }
    match write_guest_copy(csystem_count, found as ULONG) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

pub unsafe extern "win64" fn CDLocateCSystem(
    etype: i32,
    csystem_out: *mut *const KerbEcrypt,
) -> NTSTATUS {
    ensure_builtin_vas_registered();
    if csystem_out.is_null()
        || !guest_io_accessible(csystem_out as usize, size_of::<*const KerbEcrypt>(), true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let found_ptr = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let mut hit: Option<*const KerbEcrypt> = None;
        for i in (0..guard.csystem_count).rev() {
            if guard.csystems[i].encryption_type == etype {
                hit = Some(&guard.csystems[i] as *const KerbEcrypt);
                break;
            }
        }
        hit
    };
    let Some(ptr) = found_ptr else {
        return STATUS_KERB_ETYPE_NOT_SUPPORTED;
    };
    match write_guest_copy(csystem_out, ptr) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

pub unsafe extern "win64" fn CDFindCommonCSystem(
    client_count: ULONG,
    client_etypes: *const i32,
    common_etype: *mut i32,
) -> NTSTATUS {
    ensure_builtin_vas_registered();
    if write_guest_copy(common_etype, 0i32).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if client_count == 0 {
        return STATUS_KERB_ETYPE_NOT_SUPPORTED;
    }
    let Some(byte_len) = (client_count as usize).checked_mul(size_of::<i32>()) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(raw_client) = read_guest_bytes(client_etypes.cast(), byte_len) else {
        return STATUS_INVALID_PARAMETER;
    };
    let registered: Vec<i32> = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.csystems[..guard.csystem_count]
            .iter()
            .map(|cs| cs.encryption_type)
            .collect()
    };
    for chunk in raw_client.chunks_exact(4) {
        let candidate = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if registered.contains(&candidate) {
            return match write_guest_copy(common_etype, candidate) {
                Ok(()) => STATUS_SUCCESS,
                Err(st) => st,
            };
        }
    }
    STATUS_KERB_ETYPE_NOT_SUPPORTED
}

pub unsafe extern "win64" fn CDFindCommonCSystemWithKey(
    client_count: ULONG,
    client_etypes: *const i32,
    server_count: ULONG,
    server_etypes: *const i32,
    common_etype: *mut i32,
) -> NTSTATUS {
    ensure_builtin_vas_registered();
    if write_guest_copy(common_etype, 0i32).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if client_count == 0 || server_count == 0 {
        return STATUS_KERB_ETYPE_NOT_SUPPORTED;
    }
    let Some(c_bytes) = (client_count as usize).checked_mul(size_of::<i32>()) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(s_bytes) = (server_count as usize).checked_mul(size_of::<i32>()) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(raw_client) = read_guest_bytes(client_etypes.cast(), c_bytes) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Ok(raw_server) = read_guest_bytes(server_etypes.cast(), s_bytes) else {
        return STATUS_INVALID_PARAMETER;
    };
    let server_list: std::collections::HashSet<i32> = raw_server
        .chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let registered: Vec<i32> = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.csystems[..guard.csystem_count]
            .iter()
            .map(|cs| cs.encryption_type)
            .collect()
    };
    for chunk in raw_client.chunks_exact(4) {
        let candidate = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if registered.contains(&candidate) && server_list.contains(&candidate) {
            return match write_guest_copy(common_etype, candidate) {
                Ok(()) => STATUS_SUCCESS,
                Err(st) => st,
            };
        }
    }
    STATUS_KERB_ETYPE_NOT_SUPPORTED
}

pub unsafe extern "win64" fn CDGenerateRandomBits(buffer: *mut u8, buffer_size: ULONG) -> BOOLEAN {
    ensure_builtin_vas_registered();
    if buffer_size as usize > MAX_INPUT_BYTES
        || (buffer_size != 0 && !guest_io_accessible(buffer as usize, buffer_size as usize, true))
    {
        return 0;
    }
    let cb = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        if guard.rng_count == 0 {
            0
        } else {
            guard.rngs[guard.rng_count - 1].generate_random_bits
        }
    };
    if cb == 0 {
        return 0;
    }
    if cb == rng_builtin_generate as *const () as usize {
        return rng_builtin_generate(buffer, buffer_size);
    }
    if !valid_callback(cb) {
        return 0;
    }
    crate::call_guest8(cb, buffer as u64, buffer_size as u64, 0, 0, 0, 0, 0, 0) as BOOLEAN
}

pub unsafe extern "win64" fn CDRegisterRng(rng: *const KerbRng) -> BOOLEAN {
    ensure_builtin_vas_registered();
    let Ok(entry) = read_guest_copy(rng) else {
        return 0;
    };
    if !is_valid_cd_callback(entry.generate_random_bits) {
        return 0;
    }
    if entry.initialize != 0 && !is_valid_cd_callback(entry.initialize) {
        return 0;
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.rng_count >= MAX_RNGS {
        return 0;
    }
    let idx = guard.rng_count;
    guard.rngs[idx] = entry;
    guard.rng_count = idx + 1;
    1
}

pub unsafe extern "win64" fn CDLocateRng(rng_type: ULONG, rng_out: *mut *const KerbRng) -> BOOLEAN {
    ensure_builtin_vas_registered();
    if rng_out.is_null()
        || !guest_io_accessible(rng_out as usize, size_of::<*const KerbRng>(), true)
    {
        return 0;
    }
    let found_ptr = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let mut hit: Option<*const KerbRng> = None;
        for i in 0..guard.rng_count {
            if guard.rngs[i].rng_type == rng_type {
                hit = Some(&guard.rngs[i] as *const KerbRng);
                break;
            }
        }
        hit
    };
    match found_ptr {
        Some(ptr) => {
            if write_guest_copy(rng_out, ptr).is_err() {
                0
            } else {
                1
            }
        }
        None => {
            let _ = write_guest_copy(rng_out, null());
            0
        }
    }
}

pub unsafe extern "win64" fn CDRegisterCheckSum(checksum: *const KerbCheckSum) -> NTSTATUS {
    ensure_builtin_vas_registered();
    let Ok(entry) = read_guest_copy(checksum) else {
        return STATUS_INVALID_PARAMETER;
    };
    for slot in entry.callback_slots() {
        if slot != 0 && !is_valid_cd_callback(slot) {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.checksum_count >= MAX_CHECKSUMS {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    let idx = guard.checksum_count;
    guard.checksums[idx] = entry;
    guard.checksum_count = idx + 1;
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CDLocateCheckSum(
    checksum_type: i32,
    checksum_out: *mut *const KerbCheckSum,
) -> NTSTATUS {
    ensure_builtin_vas_registered();
    if checksum_out.is_null()
        || !guest_io_accessible(
            checksum_out as usize,
            size_of::<*const KerbCheckSum>(),
            true,
        )
    {
        return STATUS_INVALID_PARAMETER;
    }
    let found_ptr = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let mut hit: Option<*const KerbCheckSum> = None;
        for i in (0..guard.checksum_count).rev() {
            if guard.checksums[i].checksum_type == checksum_type {
                hit = Some(&guard.checksums[i] as *const KerbCheckSum);
                break;
            }
        }
        hit
    };
    let Some(ptr) = found_ptr else {
        return STATUS_KERB_CHECKSUM_NOT_SUPPORTED;
    };
    match write_guest_copy(checksum_out, ptr) {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_serial_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    struct StateGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl StateGuard {
        fn acquire() -> Self {
            let lock = test_serial_lock().lock().unwrap_or_else(|e| e.into_inner());
            reset_state();
            Self { _lock: lock }
        }
    }

    impl Drop for StateGuard {
        fn drop(&mut self) {
            reset_state();
        }
    }

    fn reset_state() {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let fresh = CryptDllState::new_with_builtins();
        guard.csystems.copy_from_slice(&*fresh.csystems);
        guard.csystem_count = fresh.csystem_count;
        guard.checksums.copy_from_slice(&*fresh.checksums);
        guard.checksum_count = fresh.checksum_count;
        guard.rngs.copy_from_slice(&*fresh.rngs);
        guard.rng_count = fresh.rng_count;
        cksum_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        crypt_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn make_ustr(units: &[u16]) -> UnicodeString {
        UnicodeString {
            length: (units.len() * 2) as u16,
            maximum_length: (units.len() * 2) as u16,
            _pad: 0,
            buffer: units.as_ptr(),
        }
    }

    fn to_u16_vec(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn rfc3961_nfold_vectors() {
        assert_eq!(nfold(b"012345", 8), hex_bytes("be072631276b1955"));
        assert_eq!(nfold(b"password", 7), hex_bytes("78a07b6caf85fa"));
        assert_eq!(
            nfold(b"Rough Consensus, and Running Code", 8),
            hex_bytes("bb6ed30870b7f0e0")
        );
        assert_eq!(
            nfold(b"password", 21),
            hex_bytes("59e4a8ca7c0385c3c37b3f6d2000247cb6e6bd5b3e")
        );
        assert_eq!(
            nfold(b"MASSACHVSETTS INSTITVTE OF TECHNOLOGY", 24),
            hex_bytes("db3b0d8f0b061e603282b308a50841229ad798fab9540c1b")
        );
        assert_eq!(
            nfold(b"kerberos", 16),
            hex_bytes("6b65726265726f737b9b5b2b93132b93")
        );
    }

    #[test]
    fn build_vect_integrity_vect_and_common_csystem() {
        let _g = StateGuard::acquire();
        unsafe {
            let mut count: ULONG = 0;
            assert_eq!(CDBuildVect(&mut count, null_mut()), STATUS_SUCCESS);
            assert_eq!(count, 16);

            // Unaligned output buffer (offset +1)
            let mut raw = [0xA5u8; 16 * 4 + 2];
            let mut count2: ULONG = 0;
            assert_eq!(
                CDBuildVect(&mut count2, raw.as_mut_ptr().add(1).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(count2, 16);
            assert_eq!(raw[0], 0xA5);
            assert_eq!(raw[raw.len() - 1], 0xA5);
            let got: Vec<i32> = raw[1..1 + 64]
                .chunks_exact(4)
                .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            assert_eq!(
                got,
                vec![
                    18, 17, 23, -133, -128, 3, 1, -140, -141, 24, -135, -134, -136, -132, -149,
                    -148
                ]
            );

            // Integrity vector query, too-small buffer preserves count, full fill
            let mut icount: ULONG = 0;
            assert_eq!(
                CDBuildIntegrityVect(&mut icount, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(icount, 9);

            let mut small: ULONG = 4;
            let mut small_buf = [0i32; 4];
            assert_eq!(
                CDBuildIntegrityVect(&mut small, small_buf.as_mut_ptr()),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(small, 4);

            let mut full_cap: ULONG = 12;
            let mut ibuf = [0i32; 12];
            assert_eq!(
                CDBuildIntegrityVect(&mut full_cap, ibuf.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(full_cap, 9);
            assert_eq!(&ibuf[..9], &[18, 17, 23, -133, -128, 3, 1, 24, -135]);

            // CDFindCommonCSystem preserves client preference order
            let client = [999i32, 23, 18];
            let mut common = 777i32;
            assert_eq!(
                CDFindCommonCSystem(3, client.as_ptr(), &mut common),
                STATUS_SUCCESS
            );
            assert_eq!(common, 23);

            let unknown = [999i32, 1000];
            common = 777;
            assert_eq!(
                CDFindCommonCSystem(2, unknown.as_ptr(), &mut common),
                STATUS_KERB_ETYPE_NOT_SUPPORTED
            );
            assert_eq!(common, 0);

            // CDFindCommonCSystemWithKey intersects client, server, and registered
            let server = [18i32, 17];
            common = 777;
            assert_eq!(
                CDFindCommonCSystemWithKey(3, client.as_ptr(), 2, server.as_ptr(), &mut common),
                STATUS_SUCCESS
            );
            assert_eq!(common, 18);

            let disjoint = [1i32, 3];
            common = 777;
            assert_eq!(
                CDFindCommonCSystemWithKey(3, client.as_ptr(), 2, disjoint.as_ptr(), &mut common),
                STATUS_KERB_ETYPE_NOT_SUPPORTED
            );
            assert_eq!(common, 0);
        }
    }

    #[test]
    fn aes128_and_aes256_rfc3962_vectors_and_roundtrip() {
        let _g = StateGuard::acquire();
        unsafe {
            let mut p128: *const KerbEcrypt = null();
            let mut p256: *const KerbEcrypt = null();
            assert_eq!(
                CDLocateCSystem(ETYPE_AES128_CTS_HMAC_SHA1_96, &mut p128),
                STATUS_SUCCESS
            );
            assert_eq!(
                CDLocateCSystem(ETYPE_AES256_CTS_HMAC_SHA1_96, &mut p256),
                STATUS_SUCCESS
            );
            let cs128 = *p128;
            let cs256 = *p256;
            assert_eq!(cs128.key_size, 16);
            assert_eq!(cs128.size, 28);
            assert_eq!(cs256.key_size, 32);
            assert_eq!(cs256.size, 28);

            // RFC 3962 Appendix B iter=1 vectors
            let pw_u16 = to_u16_vec("password");
            let salt_u16 = to_u16_vec("ATHENA.MIT.EDUraeburn");
            let pw_us = make_ustr(&pw_u16);
            let salt_us = make_ustr(&salt_u16);

            let mut k128 = [0u8; 16];
            let mut k256 = [0u8; 32];
            assert_eq!(
                aes128_hash_password(
                    (&pw_us as *const UnicodeString).cast(),
                    (&salt_us as *const UnicodeString).cast(),
                    1,
                    k128.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                k128,
                hex_bytes("42263c6e89f4fc28b8df68ee09799f15").as_slice()
            );

            assert_eq!(
                aes256_hash_password(
                    (&pw_us as *const UnicodeString).cast(),
                    (&salt_us as *const UnicodeString).cast(),
                    1,
                    k256.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                k256,
                hex_bytes("fe697b52bc0d3ce14432ba036a92e65bbb52280990a2fa27883998d72af30161")
                    .as_slice()
            );

            // AES-128 PRF & PRF+
            let mut prf_out = [0u8; 16];
            assert_eq!(
                aes_prf(k128.as_ptr(), 16, b"01".as_ptr(), 2, prf_out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                prf_out,
                hex_bytes("98412b85805ab7fff583e418c66cc99b").as_slice()
            );

            let mut prfp_out = [0u8; 32];
            assert_eq!(
                aes_prf_plus(
                    k128.as_ptr(),
                    16,
                    b"pepper".as_ptr(),
                    6,
                    prfp_out.as_mut_ptr(),
                    32
                ),
                STATUS_SUCCESS
            );
            assert_ne!(&prfp_out[..16], &prfp_out[16..]);

            // Encrypt / Decrypt across lengths (0, 1, 16, 17, 32, 45 bytes) + tamper check
            let mut ctx: *mut c_void = null_mut();
            assert_eq!(
                aes_initialize(k128.as_ptr(), 16, 11, &mut ctx),
                STATUS_SUCCESS
            );
            assert!(!ctx.is_null());

            for msg in [
                &b""[..],
                &b"A"[..],
                &b"0123456789abcdef"[..],
                &b"0123456789abcdefX"[..],
                &b"0123456789abcdef0123456789abcdef"[..],
                &b"The quick brown fox jumps over the lazy dog!!"[..],
            ] {
                let mut ct = vec![0u8; msg.len() + 28];
                let mut ct_len = ct.len() as ULONG;
                assert_eq!(
                    aes_encrypt(
                        ctx,
                        msg.as_ptr(),
                        msg.len() as ULONG,
                        ct.as_mut_ptr(),
                        &mut ct_len
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(ct_len as usize, msg.len() + 28);

                let mut pt = vec![0u8; msg.len()];
                let mut pt_len = pt.len() as ULONG;
                assert_eq!(
                    aes_decrypt(ctx, ct.as_ptr(), ct_len, pt.as_mut_ptr(), &mut pt_len),
                    STATUS_SUCCESS
                );
                assert_eq!(pt_len as usize, msg.len());
                assert_eq!(pt.as_slice(), msg);

                // Flip 1 bit in ciphertext tag -> SEC_E_MESSAGE_ALTERED
                ct[ct_len as usize - 1] ^= 0x01;
                let mut bad_len = pt.len() as ULONG;
                assert_eq!(
                    aes_decrypt(ctx, ct.as_ptr(), ct_len, pt.as_mut_ptr(), &mut bad_len),
                    SEC_E_MESSAGE_ALTERED
                );
            }
            assert_eq!(crypt_finish(&mut ctx), STATUS_SUCCESS);
            assert!(ctx.is_null());
        }
    }

    #[test]
    fn rc4_hmac_and_des_roundtrips() {
        let _g = StateGuard::acquire();
        unsafe {
            // RFC 4757 RC4-HMAC NT hash of "password"
            let pw_u16 = to_u16_vec("password");
            let pw_us = make_ustr(&pw_u16);
            let mut nt_key = [0u8; 16];
            assert_eq!(
                rc4_hash_password(
                    (&pw_us as *const UnicodeString).cast(),
                    null(),
                    0,
                    nt_key.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                nt_key,
                hex_bytes("8846f7eaee8fb117ad06bdd830b7586c").as_slice()
            );

            let mut ctx: *mut c_void = null_mut();
            assert_eq!(
                rc4_hmac_initialize(nt_key.as_ptr(), 16, 2, &mut ctx),
                STATUS_SUCCESS
            );
            let msg = b"kerberos rc4-hmac payload";
            let mut ct = vec![0u8; msg.len() + 24];
            let mut ct_len = ct.len() as ULONG;
            assert_eq!(
                rc4_encrypt(
                    ctx,
                    msg.as_ptr(),
                    msg.len() as ULONG,
                    ct.as_mut_ptr(),
                    &mut ct_len
                ),
                STATUS_SUCCESS
            );
            assert_eq!(ct_len as usize, msg.len() + 24);
            let mut pt = vec![0u8; msg.len()];
            let mut pt_len = pt.len() as ULONG;
            assert_eq!(
                rc4_decrypt(ctx, ct.as_ptr(), ct_len, pt.as_mut_ptr(), &mut pt_len),
                STATUS_SUCCESS
            );
            assert_eq!(pt.as_slice(), msg);
            ct[0] ^= 0x80;
            assert_eq!(
                rc4_decrypt(ctx, ct.as_ptr(), ct_len, pt.as_mut_ptr(), &mut pt_len),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(crypt_finish(&mut ctx), STATUS_SUCCESS);

            // DES-CBC-MD5 & DES-CBC-CRC roundtrip + weak key fixup
            let weak_seed = DES_WEAK_KEYS[0];
            let mut fixed_des = [0u8; 8];
            assert_eq!(
                des_random_key(weak_seed.as_ptr(), 8, fixed_des.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert!(!des_is_weak_key(&fixed_des));
            let mut dctx: *mut c_void = null_mut();
            assert_eq!(
                des_md5_initialize(fixed_des.as_ptr(), 8, 0, &mut dctx),
                STATUS_SUCCESS
            );
            let dmsg = b"des-cbc-md5-test";
            let mut dct = [0u8; 64];
            let mut dct_len = dct.len() as ULONG;
            assert_eq!(
                des_encrypt(
                    dctx,
                    dmsg.as_ptr(),
                    dmsg.len() as ULONG,
                    dct.as_mut_ptr(),
                    &mut dct_len
                ),
                STATUS_SUCCESS
            );
            let mut dpt = [0u8; 64];
            let mut dpt_len = dpt.len() as ULONG;
            assert_eq!(
                des_decrypt(dctx, dct.as_ptr(), dct_len, dpt.as_mut_ptr(), &mut dpt_len),
                STATUS_SUCCESS
            );
            assert_eq!(&dpt[..dmsg.len()], dmsg);
            dct[0] ^= 0x01;
            assert_eq!(
                des_decrypt(dctx, dct.as_ptr(), dct_len, dpt.as_mut_ptr(), &mut dpt_len),
                SEC_E_MESSAGE_ALTERED
            );
            assert_eq!(crypt_finish(&mut dctx), STATUS_SUCCESS);
        }
    }

    #[test]
    fn checksum_vectors_and_lifo_registration() {
        let _g = StateGuard::acquire();
        unsafe {
            // IEEE CRC32 (-132) vs Kerberos CRC32 (1)
            let mut p_crc: *const KerbCheckSum = null();
            assert_eq!(CDLocateCheckSum(CKSUM_CRC32, &mut p_crc), STATUS_SUCCESS);
            assert_eq!((*p_crc).checksum_size, 4);
            let mut ctx: *mut c_void = null_mut();
            assert_eq!(ck_crc32_init(0, &mut ctx), STATUS_SUCCESS);
            assert_eq!(ck_sum(ctx, 9, b"123456789".as_ptr()), STATUS_SUCCESS);
            let mut out4 = [0u8; 4];
            assert_eq!(ck_finalize(ctx, out4.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(u32::from_le_bytes(out4), 0x2dfd_2d88);
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);
            assert!(ctx.is_null());

            assert_eq!(ck_real_crc32_init(0, &mut ctx), STATUS_SUCCESS);
            assert_eq!(ck_sum(ctx, 9, b"123456789".as_ptr()), STATUS_SUCCESS);
            assert_eq!(ck_finalize(ctx, out4.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(u32::from_le_bytes(out4), 0xcbf4_3926);
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);

            // HMAC-MD5 (-138) and HMAC-MD5-OLD (-137)
            let key = hex_bytes("00112233445566778899aabbccddeeff");
            assert_eq!(
                ck_hmac_md5_init_ex(key.as_ptr(), 16, 1, &mut ctx),
                STATUS_SUCCESS
            );
            assert_eq!(ck_sum(ctx, 14, b"hello kerberos".as_ptr()), STATUS_SUCCESS);
            let mut out16 = [0u8; 16];
            assert_eq!(ck_finalize(ctx, out16.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(
                out16,
                hex_bytes("93421f7b7954b1d27c22e6eb91080ffc").as_slice()
            );
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);

            assert_eq!(
                ck_hmac_md5_old_init_ex(key.as_ptr(), 16, 1, &mut ctx),
                STATUS_SUCCESS
            );
            assert_eq!(ck_sum(ctx, 14, b"hello kerberos".as_ptr()), STATUS_SUCCESS);
            assert_eq!(ck_finalize(ctx, out16.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(
                out16,
                hex_bytes("4189394c6b674a2ca9263089ef495aba").as_slice()
            );
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);

            // AES-128 HMAC-SHA1-96 (15)
            let k128 = hex_bytes("42263c6e89f4fc28b8df68ee09799f15");
            assert_eq!(
                ck_aes_kc_init_ex(k128.as_ptr(), 16, 1, &mut ctx),
                STATUS_SUCCESS
            );
            assert_eq!(ck_sum(ctx, 14, b"hello kerberos".as_ptr()), STATUS_SUCCESS);
            let mut out12 = [0u8; 12];
            assert_eq!(ck_finalize(ctx, out12.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(out12, hex_bytes("10882fc712923f934879fb52").as_slice());
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);

            // DES-MAC (4) sign & verify via InitializeEx2
            let dkey = [0x13u8, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
            assert_eq!(
                ck_des_mac_init_ex2(dkey.as_ptr(), 8, null(), 0, &mut ctx),
                STATUS_SUCCESS
            );
            assert_eq!(ck_sum(ctx, 10, b"0123456789".as_ptr()), STATUS_SUCCESS);
            let mut mac1 = [0u8; 16];
            assert_eq!(ck_finalize(ctx, mac1.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);
            assert_eq!(
                ck_des_mac_init_ex2(dkey.as_ptr(), 8, mac1.as_ptr(), 0, &mut ctx),
                STATUS_SUCCESS
            );
            assert_eq!(ck_sum(ctx, 10, b"0123456789".as_ptr()), STATUS_SUCCESS);
            let mut mac2 = [0u8; 16];
            assert_eq!(ck_finalize(ctx, mac2.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(ck_finish(&mut ctx), STATUS_SUCCESS);
            assert_eq!(mac1, mac2);

            // Unknown checksum returns 0x80080342 without clobbering out-ptr
            let sentinel = 0x1234usize as *const KerbCheckSum;
            let mut miss = sentinel;
            assert_eq!(
                CDLocateCheckSum(9999, &mut miss),
                STATUS_KERB_CHECKSUM_NOT_SUPPORTED
            );
            assert_eq!(miss, sentinel);

            // Invalid callback rejected; valid LIFO override succeeds; capacity 24 enforced
            let mut bad_ck = KerbCheckSum::zeroed();
            bad_ck.checksum_type = 5001;
            bad_ck.initialize = 0x1234_5678;
            assert_eq!(CDRegisterCheckSum(&bad_ck), STATUS_INVALID_PARAMETER);

            for i in 0..8 {
                let mut custom = KerbCheckSum::zeroed();
                custom.checksum_type = if i == 0 { CKSUM_CRC32 } else { 6000 + i };
                custom.checksum_size = 99;
                custom.initialize = ck_crc32_init as *const () as usize;
                assert_eq!(CDRegisterCheckSum(&custom), STATUS_SUCCESS);
            }
            let mut overridden: *const KerbCheckSum = null();
            assert_eq!(
                CDLocateCheckSum(CKSUM_CRC32, &mut overridden),
                STATUS_SUCCESS
            );
            assert_eq!((*overridden).checksum_size, 99);

            let mut overflow = KerbCheckSum::zeroed();
            overflow.checksum_type = 7000;
            assert_eq!(CDRegisterCheckSum(&overflow), STATUS_INSUFFICIENT_RESOURCES);
        }
    }

    unsafe extern "win64" fn custom_rng_cb(buf: *mut u8, len: ULONG) -> BOOLEAN {
        for i in 0..len as usize {
            buf.add(i).write_unaligned(0x5Au8.wrapping_add(i as u8));
        }
        1
    }

    #[test]
    fn rng_locate_generate_override_and_limits() {
        let _g = StateGuard::acquire();
        unsafe {
            let mut prng: *const KerbRng = null();
            assert_eq!(CDLocateRng(KERB_RNG_BUILTIN, &mut prng), 1);
            assert!(!prng.is_null());
            assert_eq!((*prng).rng_type, KERB_RNG_BUILTIN);
            assert_eq!((*prng).attributes, 1);

            let mut miss = prng;
            assert_eq!(CDLocateRng(99, &mut miss), 0);
            assert!(miss.is_null());

            // Builtin RNG produces non-zero entropy
            let mut rnd = [0u8; 32];
            assert_eq!(CDGenerateRandomBits(rnd.as_mut_ptr(), 32), 1);
            assert!(rnd.iter().any(|&b| b != 0));
            assert_eq!(CDGenerateRandomBits(null_mut(), 0), 1);
            assert_eq!(CDGenerateRandomBits(null_mut(), 8), 0);

            // Reject invalid / NULL callbacks
            let bad_rng = KerbRng {
                rng_type: 2,
                attributes: 0,
                initialize: 0,
                generate_random_bits: 0,
            };
            assert_eq!(CDRegisterRng(&bad_rng), 0);
            let bad_rng2 = KerbRng {
                rng_type: 2,
                attributes: 0,
                initialize: 0,
                generate_random_bits: 0xdead_beef,
            };
            assert_eq!(CDRegisterRng(&bad_rng2), 0);

            // Register custom RNG -> CDGenerateRandomBits dispatches to newest RNG
            let custom = KerbRng {
                rng_type: 42,
                attributes: 3,
                initialize: 0,
                generate_random_bits: custom_rng_cb as *const () as usize,
            };
            assert_eq!(CDRegisterRng(&custom), 1);
            let mut located: *const KerbRng = null();
            assert_eq!(CDLocateRng(42, &mut located), 1);
            assert_eq!((*located).attributes, 3);

            let mut det = [0u8; 8];
            assert_eq!(CDGenerateRandomBits(det.as_mut_ptr(), 8), 1);
            assert_eq!(det, [0x5A, 0x5B, 0x5C, 0x5D, 0x5E, 0x5F, 0x60, 0x61]);

            // Capacity is 4 total (1 builtin + 3 custom)
            assert_eq!(CDRegisterRng(&custom), 1);
            assert_eq!(CDRegisterRng(&custom), 1);
            assert_eq!(CDRegisterRng(&custom), 0);
        }
    }

    #[test]
    fn csystem_register_capacity_and_callback_validation() {
        let _g = StateGuard::acquire();
        unsafe {
            let mut bad = KerbEcrypt::zeroed();
            bad.encryption_type = 8888;
            bad.initialize = 0x1001;
            assert_eq!(CDRegisterCSystem(&bad), STATUS_INVALID_PARAMETER);

            // 16 builtins + 7 custom = 23 max; 8th returns STATUS_INSUFFICIENT_RESOURCES
            for i in 0..7 {
                let mut cs = KerbEcrypt::zeroed();
                cs.encryption_type = if i == 0 {
                    ETYPE_AES128_CTS_HMAC_SHA1_96
                } else {
                    8000 + i
                };
                cs.key_size = 77;
                cs.attributes = CSYSTEM_INTEGRITY_PROTECTED;
                cs.initialize = aes_initialize as *const () as usize;
                assert_eq!(CDRegisterCSystem(&cs), STATUS_SUCCESS);
            }
            let mut loc: *const KerbEcrypt = null();
            assert_eq!(
                CDLocateCSystem(ETYPE_AES128_CTS_HMAC_SHA1_96, &mut loc),
                STATUS_SUCCESS
            );
            assert_eq!((*loc).key_size, 77);

            let mut overflow = KerbEcrypt::zeroed();
            overflow.encryption_type = 9000;
            assert_eq!(CDRegisterCSystem(&overflow), STATUS_INSUFFICIENT_RESOURCES);
        }
    }

    fn hex_bytes(s: &str) -> Vec<u8> {
        s.as_bytes()
            .chunks_exact(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect()
    }
}
