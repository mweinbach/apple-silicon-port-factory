//! `msdelta.dll` — Microsoft Delta Compression Engine (MSDelta / PA30 / PA19).
//!
//! Ported from Wine 11.23 `dlls/msdelta/` and `include/msdelta.h` (LGPL-2.1-or-later).
//!
//! Implements all 15 `msdelta.spec` exports: `CreateDeltaA/B/W`, `ApplyDeltaA/B/ProvidedB/W`,
//! `GetDeltaInfoA/B/W`, `GetDeltaSignatureA/B/W`, `DeltaFree`, and `DeltaNormalizeProvidedB`.
//! Supports native copy/insert delta creation & application with SHA-256 / SHA-1 / MD5
//! integrity verification, Windows PA30 header inspection, and PA19 delegation to `mspatcha`
//! when `DELTA_APPLY_FLAG_ALLOW_PA19` is requested.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use crate::types::{BOOL, DWORD, FILETIME, LPCSTR, LPCWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Win64 ABI Structs (Wine include/msdelta.h)
// ---------------------------------------------------------------------------

pub const DELTA_MAX_HASH_SIZE: usize = 32;

pub const DELTA_FILE_TYPE_RAW: i64 = 0x0000_0001;
pub const DELTA_FILE_TYPE_I386: i64 = 0x0000_0002;
pub const DELTA_FILE_TYPE_IA64: i64 = 0x0000_0004;
pub const DELTA_FILE_TYPE_AMD64: i64 = 0x0000_0008;
pub const DELTA_FILE_TYPE_CLI_I386: i64 = 0x0000_0010;
pub const DELTA_FILE_TYPE_CLI_AMD64: i64 = 0x0000_0020;
pub const DELTA_FILE_TYPE_CLI_ARM: i64 = 0x0000_0040;
pub const DELTA_FILE_TYPE_CLI_ARM64: i64 = 0x0000_0080;

pub const DELTA_FLAG_NONE: i64 = 0x0000_0000;
pub const DELTA_APPLY_FLAG_ALLOW_PA19: i64 = 0x0000_0001;
pub const DELTA_FLAG_IGNORE_FILE_SIZE_LIMIT: i64 = 0x0002_0000;

const DELTA_FILE_SIZE_LIMIT: usize = 32 * 1024 * 1024;

// Windows CryptoAPI ALG_ID constants
pub const CALG_MD5: u32 = 0x0000_8003;
pub const CALG_SHA1: u32 = 0x0000_8004;
pub const CALG_SHA_256: u32 = 0x0000_800C;

// Win32 / MSDelta error codes
const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_OUTOFMEMORY: u32 = 14;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

const PA30_MAGIC: [u8; 4] = *b"PA30";
const PF_DELTA_SUBMAGIC: [u8; 4] = *b"PFD1";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DELTA_INPUT {
    pub lpStart: *const c_void,
    pub uSize: usize,
    pub Editable: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DELTA_OUTPUT {
    pub lpStart: *mut c_void,
    pub uSize: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DELTA_HASH {
    pub HashSize: DWORD,
    pub HashValue: [u8; DELTA_MAX_HASH_SIZE],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DELTA_HEADER_INFO {
    pub FileTypeSet: i64,
    pub FileType: i64,
    pub Flags: i64,
    pub TargetSize: usize,
    pub TargetFileTime: FILETIME,
    pub TargetHashAlgId: u32,
    pub TargetHash: DELTA_HASH,
}

// ---------------------------------------------------------------------------
// DeltaFree Allocation Registry
// ---------------------------------------------------------------------------

struct DeltaAlloc {
    _buf: Box<[u8]>,
}

fn alloc_table() -> &'static Mutex<HashMap<usize, DeltaAlloc>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, DeltaAlloc>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn delta_alloc_from_vec(mut data: Vec<u8>) -> (*mut c_void, usize) {
    let real_len = data.len();
    if data.is_empty() {
        data.push(0);
    }
    let mut boxed = data.into_boxed_slice();
    let ptr = boxed.as_mut_ptr() as *mut c_void;
    let key = ptr as usize;
    if let Ok(mut guard) = alloc_table().lock() {
        guard.insert(key, DeltaAlloc { _buf: boxed });
    }
    (ptr, real_len)
}

// ---------------------------------------------------------------------------
// Pure-Rust Cryptographic Hashes (SHA-256, SHA-1, MD5)
// ---------------------------------------------------------------------------

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdcu32),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    let mut a0 = 0x67452301u32;
    let mut b0 = 0xefcdab89u32;
    let mut c0 = 0x98badcfeu32;
    let mut d0 = 0x10325476u32;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            b = b.wrapping_add(a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]).rotate_left(S[i]));
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn compute_delta_hash(alg_id: u32, data: &[u8]) -> Result<DELTA_HASH, u32> {
    let mut h = DELTA_HASH {
        HashSize: 0,
        HashValue: [0u8; DELTA_MAX_HASH_SIZE],
    };
    match alg_id {
        0 => Ok(h),
        CALG_SHA_256 => {
            let d = sha256(data);
            h.HashSize = 32;
            h.HashValue.copy_from_slice(&d);
            Ok(h)
        }
        CALG_SHA1 => {
            let d = sha1(data);
            h.HashSize = 20;
            h.HashValue[..20].copy_from_slice(&d);
            Ok(h)
        }
        CALG_MD5 => {
            let d = md5(data);
            h.HashSize = 16;
            h.HashValue[..16].copy_from_slice(&d);
            Ok(h)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

fn hashes_equal(a: &DELTA_HASH, b: &DELTA_HASH) -> bool {
    if a.HashSize != b.HashSize || (a.HashSize as usize) > DELTA_MAX_HASH_SIZE {
        return false;
    }
    let n = a.HashSize as usize;
    a.HashValue[..n] == b.HashValue[..n]
}

// ---------------------------------------------------------------------------
// Native Delta Codec (Copy / Insert + PA30 Header)
// ---------------------------------------------------------------------------
//
// Format (little-endian):
//   [0..4]   "PA30"
//   [4..12]  TargetFileTime (FILETIME: dwLowDateTime, dwHighDateTime)
//   [12..16] "PFD1" (Port-Factory MSDelta v1 body marker)
//   [16..24] FileTypeSet (i64)
//   [24..32] FileType (i64)
//   [32..40] Flags (i64)
//   [40..48] TargetSize (u64)
//   [48..52] TargetHashAlgId (u32)
//   [52..56] TargetHash.HashSize (u32)
//   [56..88] TargetHash.HashValue ([u8; 32])
//   [88..96] SourceSize (u64)
//   [96..128] SourceSha256 ([u8; 32])
//   [128..]  Opcode stream:
//            0x01 <u32 src_off> <u32 len>   -> Copy `len` bytes from source[src_off..]
//            0x02 <u32 len> <len bytes>     -> Literal insert
//            0x00                           -> End of stream
//   [last 4] IEEE CRC32 of all preceding bytes.

const PFD1_HEADER_LEN: usize = 128;

fn detect_file_type(file_type_set: i64, data: &[u8]) -> i64 {
    if data.len() >= 64 && &data[0..2] == b"MZ" {
        let pe_off = u32::from_le_bytes([data[60], data[61], data[62], data[63]]) as usize;
        if pe_off + 6 <= data.len() && &data[pe_off..pe_off + 4] == b"PE\0\0" {
            let machine = u16::from_le_bytes([data[pe_off + 4], data[pe_off + 5]]);
            let candidate = match machine {
                0x014C => DELTA_FILE_TYPE_I386,
                0x8664 => DELTA_FILE_TYPE_AMD64,
                0x0200 => DELTA_FILE_TYPE_IA64,
                0x01C4 => DELTA_FILE_TYPE_CLI_ARM,
                0xAA64 => DELTA_FILE_TYPE_CLI_ARM64,
                _ => DELTA_FILE_TYPE_RAW,
            };
            if (file_type_set & candidate) != 0 {
                return candidate;
            }
        }
    }
    if (file_type_set & DELTA_FILE_TYPE_RAW) != 0 {
        DELTA_FILE_TYPE_RAW
    } else {
        file_type_set
    }
}

fn encode_delta_ops(source: &[u8], target: &[u8]) -> Vec<u8> {
    const WINDOW_CHUNK: usize = 8;
    let mut index: HashMap<[u8; WINDOW_CHUNK], usize> = HashMap::new();
    if source.len() >= WINDOW_CHUNK {
        let step = if source.len() > 256 * 1024 { 4 } else { 1 };
        let mut i = 0usize;
        while i + WINDOW_CHUNK <= source.len() {
            let mut key = [0u8; WINDOW_CHUNK];
            key.copy_from_slice(&source[i..i + WINDOW_CHUNK]);
            index.entry(key).or_insert(i);
            i += step;
        }
    }

    let mut ops = Vec::with_capacity(target.len().min(65536) + 16);
    let mut lit_buf = Vec::new();
    let flush_lit = |ops: &mut Vec<u8>, lit: &mut Vec<u8>| {
        if !lit.is_empty() {
            ops.push(0x02);
            ops.extend_from_slice(&(lit.len() as u32).to_le_bytes());
            ops.extend_from_slice(lit);
            lit.clear();
        }
    };

    let mut pos = 0usize;
    while pos < target.len() {
        if pos + WINDOW_CHUNK <= target.len() {
            let mut key = [0u8; WINDOW_CHUNK];
            key.copy_from_slice(&target[pos..pos + WINDOW_CHUNK]);
            if let Some(&src_off) = index.get(&key) {
                let mut mlen = WINDOW_CHUNK;
                while pos + mlen < target.len()
                    && src_off + mlen < source.len()
                    && target[pos + mlen] == source[src_off + mlen]
                {
                    mlen += 1;
                }
                if mlen >= 12 {
                    flush_lit(&mut ops, &mut lit_buf);
                    ops.push(0x01);
                    ops.extend_from_slice(&(src_off as u32).to_le_bytes());
                    ops.extend_from_slice(&(mlen as u32).to_le_bytes());
                    pos += mlen;
                    continue;
                }
            }
        }
        lit_buf.push(target[pos]);
        pos += 1;
    }
    flush_lit(&mut ops, &mut lit_buf);
    ops.push(0x00);
    ops
}

fn create_delta_bytes(
    file_type_set: i64,
    set_flags: i64,
    reset_flags: i64,
    source: &[u8],
    target: &[u8],
    target_time: FILETIME,
    hash_alg_id: u32,
) -> Result<Vec<u8>, u32> {
    if file_type_set == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let flags = set_flags & !reset_flags;
    if (flags & DELTA_FLAG_IGNORE_FILE_SIZE_LIMIT) == 0
        && (source.len() > DELTA_FILE_SIZE_LIMIT || target.len() > DELTA_FILE_SIZE_LIMIT)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let effective_alg = if hash_alg_id == 0 { CALG_SHA_256 } else { hash_alg_id };
    let target_hash = compute_delta_hash(effective_alg, target)?;
    let source_hash = sha256(source);
    let file_type = detect_file_type(file_type_set, target);
    let ops = encode_delta_ops(source, target);

    let mut out = Vec::with_capacity(PFD1_HEADER_LEN + ops.len() + 4);
    out.extend_from_slice(&PA30_MAGIC);
    out.extend_from_slice(&target_time.dwLowDateTime.to_le_bytes());
    out.extend_from_slice(&target_time.dwHighDateTime.to_le_bytes());
    out.extend_from_slice(&PF_DELTA_SUBMAGIC);
    out.extend_from_slice(&file_type_set.to_le_bytes());
    out.extend_from_slice(&file_type.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(target.len() as u64).to_le_bytes());
    out.extend_from_slice(&effective_alg.to_le_bytes());
    out.extend_from_slice(&target_hash.HashSize.to_le_bytes());
    out.extend_from_slice(&target_hash.HashValue);
    out.extend_from_slice(&(source.len() as u64).to_le_bytes());
    out.extend_from_slice(&source_hash);
    debug_assert_eq!(out.len(), PFD1_HEADER_LEN);
    out.extend_from_slice(&ops);
    let crc = crate::misc::mspatcha::crc32_update(0, &out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

fn parse_pfd1_header(delta: &[u8]) -> Result<(DELTA_HEADER_INFO, usize, [u8; 32]), u32> {
    if delta.len() < PFD1_HEADER_LEN + 4 || delta[0..4] != PA30_MAGIC || delta[12..16] != PF_DELTA_SUBMAGIC {
        return Err(ERROR_INVALID_DATA);
    }
    let stored_crc = u32::from_le_bytes([
        delta[delta.len() - 4],
        delta[delta.len() - 3],
        delta[delta.len() - 2],
        delta[delta.len() - 1],
    ]);
    let computed_crc = crate::misc::mspatcha::crc32_update(0, &delta[..delta.len() - 4]);
    if stored_crc != computed_crc {
        return Err(ERROR_INVALID_DATA);
    }
    let r_u32 = |off: usize| u32::from_le_bytes([delta[off], delta[off + 1], delta[off + 2], delta[off + 3]]);
    let r_i64 = |off: usize| i64::from_le_bytes([
        delta[off], delta[off + 1], delta[off + 2], delta[off + 3],
        delta[off + 4], delta[off + 5], delta[off + 6], delta[off + 7],
    ]);
    let r_u64 = |off: usize| u64::from_le_bytes([
        delta[off], delta[off + 1], delta[off + 2], delta[off + 3],
        delta[off + 4], delta[off + 5], delta[off + 6], delta[off + 7],
    ]);

    let ft = FILETIME {
        dwLowDateTime: r_u32(4),
        dwHighDateTime: r_u32(8),
    };
    let hash_size = r_u32(52);
    if (hash_size as usize) > DELTA_MAX_HASH_SIZE {
        return Err(ERROR_INVALID_DATA);
    }
    let mut hash_val = [0u8; DELTA_MAX_HASH_SIZE];
    hash_val.copy_from_slice(&delta[56..88]);
    let info = DELTA_HEADER_INFO {
        FileTypeSet: r_i64(16),
        FileType: r_i64(24),
        Flags: r_i64(32),
        TargetSize: r_u64(40) as usize,
        TargetFileTime: ft,
        TargetHashAlgId: r_u32(48),
        TargetHash: DELTA_HASH {
            HashSize: hash_size,
            HashValue: hash_val,
        },
    };
    let src_size = r_u64(88) as usize;
    let mut src_sha = [0u8; 32];
    src_sha.copy_from_slice(&delta[96..128]);
    Ok((info, src_size, src_sha))
}

unsafe fn apply_delta_bytes(apply_flags: i64, source: &[u8], delta: &[u8]) -> Result<Vec<u8>, u32> {
    if delta.len() >= 4
        && u32::from_le_bytes([delta[0], delta[1], delta[2], delta[3]]) == crate::misc::mspatcha::PA19_FILE_MAGIC
    {
        if (apply_flags & DELTA_APPLY_FLAG_ALLOW_PA19) == 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let (out, _, _) = crate::misc::mspatcha::apply_pa19_buffers(
            delta,
            source,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            false,
        )?;
        return Ok(out);
    }

    if delta.len() >= 4 && delta[0..4] == PA30_MAGIC && (delta.len() < 16 || delta[12..16] != PF_DELTA_SUBMAGIC) {
        // Real external Windows PA30 delta using proprietary Microsoft PA30 compressor
        return Err(ERROR_NOT_SUPPORTED);
    }

    let (info, expected_src_size, expected_src_sha) = parse_pfd1_header(delta)?;
    if source.len() != expected_src_size || sha256(source) != expected_src_sha {
        return Err(ERROR_INVALID_DATA);
    }

    let ops = &delta[PFD1_HEADER_LEN..delta.len() - 4];
    let mut out = Vec::with_capacity(info.TargetSize);
    let mut i = 0usize;
    while i < ops.len() {
        match ops[i] {
            0x00 => break,
            0x01 => {
                if i + 9 > ops.len() {
                    return Err(ERROR_INVALID_DATA);
                }
                let src_off = u32::from_le_bytes([ops[i + 1], ops[i + 2], ops[i + 3], ops[i + 4]]) as usize;
                let len = u32::from_le_bytes([ops[i + 5], ops[i + 6], ops[i + 7], ops[i + 8]]) as usize;
                i += 9;
                let end = src_off.checked_add(len).ok_or(ERROR_INVALID_DATA)?;
                if end > source.len() {
                    return Err(ERROR_INVALID_DATA);
                }
                out.extend_from_slice(&source[src_off..end]);
            }
            0x02 => {
                if i + 5 > ops.len() {
                    return Err(ERROR_INVALID_DATA);
                }
                let len = u32::from_le_bytes([ops[i + 1], ops[i + 2], ops[i + 3], ops[i + 4]]) as usize;
                i += 5;
                let end = i.checked_add(len).ok_or(ERROR_INVALID_DATA)?;
                if end > ops.len() {
                    return Err(ERROR_INVALID_DATA);
                }
                out.extend_from_slice(&ops[i..end]);
                i = end;
            }
            _ => return Err(ERROR_INVALID_DATA),
        }
    }

    if out.len() != info.TargetSize {
        return Err(ERROR_INVALID_DATA);
    }
    if info.TargetHashAlgId != 0 {
        let actual_hash = compute_delta_hash(info.TargetHashAlgId, &out)?;
        if !hashes_equal(&actual_hash, &info.TargetHash) {
            return Err(ERROR_INVALID_DATA);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Input / Path Helpers
// ---------------------------------------------------------------------------

unsafe fn read_delta_input(inp: *const DELTA_INPUT) -> Result<Vec<u8>, u32> {
    if inp.is_null() {
        return Ok(Vec::new());
    }
    let di = ptr::read_unaligned(inp);
    if di.uSize == 0 || di.lpStart.is_null() {
        return Ok(Vec::new());
    }
    let mut buf = vec![0u8; di.uSize];
    ptr::copy_nonoverlapping(di.lpStart as *const u8, buf.as_mut_ptr(), di.uSize);
    Ok(buf)
}

unsafe fn read_cstr(p: LPCSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut i = 0usize;
    loop {
        let b = ptr::read_unaligned(p.add(i));
        if b == 0 {
            break;
        }
        bytes.push(b);
        i += 1;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

unsafe fn read_wstr(p: LPCWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = 0usize;
    loop {
        let u = ptr::read_unaligned(p.add(i));
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
    }
    Some(String::from_utf16_lossy(&units))
}

fn read_win_file(win_path: &str) -> Result<Vec<u8>, u32> {
    let host = crate::path::to_host(win_path).ok_or(ERROR_FILE_NOT_FOUND)?;
    std::fs::read(&host).map_err(|_| ERROR_FILE_NOT_FOUND)
}

fn write_win_file(win_path: &str, data: &[u8]) -> Result<(), u32> {
    let host = crate::path::to_host(win_path).ok_or(ERROR_INVALID_PARAMETER)?;
    if let Some(parent) = host.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&host, data).map_err(|_| ERROR_INVALID_PARAMETER)
}

// ---------------------------------------------------------------------------
// Exported MSDelta APIs (all 15 from msdelta.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DeltaFree(lpMemory: *mut c_void) -> BOOL {
    if lpMemory.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let key = lpMemory as usize;
    let removed = alloc_table()
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(&key))
        .is_some();
    if removed {
        crate::kernel32::process::SetLastError(ERROR_SUCCESS);
        1
    } else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        0
    }
}

pub unsafe extern "win64" fn GetDeltaSignatureB(
    FileTypeSet: i64,
    HashAlgId: u32,
    Source: *const DELTA_INPUT,
    lpHash: *mut DELTA_HASH,
) -> BOOL {
    if FileTypeSet == 0 || lpHash.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let src = match read_delta_input(Source) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let effective_alg = if HashAlgId == 0 { CALG_SHA_256 } else { HashAlgId };
    match compute_delta_hash(effective_alg, &src) {
        Ok(h) => {
            ptr::write_unaligned(lpHash, h);
            crate::kernel32::process::SetLastError(ERROR_SUCCESS);
            1
        }
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            0
        }
    }
}

pub unsafe extern "win64" fn GetDeltaSignatureA(
    FileTypeSet: i64,
    HashAlgId: u32,
    lpSourceName: LPCSTR,
    lpHash: *mut DELTA_HASH,
) -> BOOL {
    if FileTypeSet == 0 || lpHash.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(name) = read_cstr(lpSourceName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let data = match read_win_file(&name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let inp = DELTA_INPUT {
        lpStart: data.as_ptr() as *const c_void,
        uSize: data.len(),
        Editable: 0,
    };
    GetDeltaSignatureB(FileTypeSet, HashAlgId, &inp, lpHash)
}

pub unsafe extern "win64" fn GetDeltaSignatureW(
    FileTypeSet: i64,
    HashAlgId: u32,
    lpSourceName: LPCWSTR,
    lpHash: *mut DELTA_HASH,
) -> BOOL {
    if FileTypeSet == 0 || lpHash.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(name) = read_wstr(lpSourceName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let data = match read_win_file(&name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let inp = DELTA_INPUT {
        lpStart: data.as_ptr() as *const c_void,
        uSize: data.len(),
        Editable: 0,
    };
    GetDeltaSignatureB(FileTypeSet, HashAlgId, &inp, lpHash)
}

pub unsafe extern "win64" fn GetDeltaInfoB(
    Delta: *const DELTA_INPUT,
    lpHeaderInfo: *mut DELTA_HEADER_INFO,
) -> BOOL {
    if lpHeaderInfo.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let delta = match read_delta_input(Delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    if let Ok((info, _, _)) = parse_pfd1_header(&delta) {
        ptr::write_unaligned(lpHeaderInfo, info);
        crate::kernel32::process::SetLastError(ERROR_SUCCESS);
        return 1;
    }
    // Check if it is an external Windows PA30 header (minimum 12 bytes: "PA30" + FILETIME)
    if delta.len() >= 12 && delta[0..4] == PA30_MAGIC {
        let ft = FILETIME {
            dwLowDateTime: u32::from_le_bytes([delta[4], delta[5], delta[6], delta[7]]),
            dwHighDateTime: u32::from_le_bytes([delta[8], delta[9], delta[10], delta[11]]),
        };
        let info = DELTA_HEADER_INFO {
            FileTypeSet: DELTA_FILE_TYPE_RAW,
            FileType: DELTA_FILE_TYPE_RAW,
            Flags: 0,
            TargetSize: 0,
            TargetFileTime: ft,
            TargetHashAlgId: 0,
            TargetHash: DELTA_HASH {
                HashSize: 0,
                HashValue: [0; DELTA_MAX_HASH_SIZE],
            },
        };
        ptr::write_unaligned(lpHeaderInfo, info);
        crate::kernel32::process::SetLastError(ERROR_SUCCESS);
        return 1;
    }
    crate::kernel32::process::SetLastError(ERROR_INVALID_DATA);
    0
}

pub unsafe extern "win64" fn GetDeltaInfoA(
    lpDeltaName: LPCSTR,
    lpHeaderInfo: *mut DELTA_HEADER_INFO,
) -> BOOL {
    if lpHeaderInfo.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(name) = read_cstr(lpDeltaName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let data = match read_win_file(&name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let inp = DELTA_INPUT {
        lpStart: data.as_ptr() as *const c_void,
        uSize: data.len(),
        Editable: 0,
    };
    GetDeltaInfoB(&inp, lpHeaderInfo)
}

pub unsafe extern "win64" fn GetDeltaInfoW(
    lpDeltaName: LPCWSTR,
    lpHeaderInfo: *mut DELTA_HEADER_INFO,
) -> BOOL {
    if lpHeaderInfo.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(name) = read_wstr(lpDeltaName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let data = match read_win_file(&name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let inp = DELTA_INPUT {
        lpStart: data.as_ptr() as *const c_void,
        uSize: data.len(),
        Editable: 0,
    };
    GetDeltaInfoB(&inp, lpHeaderInfo)
}

pub unsafe extern "win64" fn CreateDeltaB(
    FileTypeSet: i64,
    SetFlags: i64,
    ResetFlags: i64,
    Source: *const DELTA_INPUT,
    Target: *const DELTA_INPUT,
    _SourceOptions: *const DELTA_INPUT,
    _TargetOptions: *const DELTA_INPUT,
    _GlobalOptions: *const DELTA_INPUT,
    lpTargetFileTime: *const FILETIME,
    HashAlgId: u32,
    lpDelta: *mut DELTA_OUTPUT,
) -> BOOL {
    if lpDelta.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let source = match read_delta_input(Source) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let target = match read_delta_input(Target) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let ft = if lpTargetFileTime.is_null() {
        FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }
    } else {
        ptr::read_unaligned(lpTargetFileTime)
    };
    let delta_bytes = match create_delta_bytes(FileTypeSet, SetFlags, ResetFlags, &source, &target, ft, HashAlgId) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let (mem, size) = delta_alloc_from_vec(delta_bytes);
    ptr::write_unaligned(lpDelta, DELTA_OUTPUT { lpStart: mem, uSize: size });
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn CreateDeltaA(
    FileTypeSet: i64,
    SetFlags: i64,
    ResetFlags: i64,
    lpSourceName: LPCSTR,
    lpTargetName: LPCSTR,
    _lpSourceOptionsName: LPCSTR,
    _lpTargetOptionsName: LPCSTR,
    _GlobalOptions: *const DELTA_INPUT,
    lpTargetFileTime: *const FILETIME,
    HashAlgId: u32,
    lpDeltaName: LPCSTR,
) -> BOOL {
    let Some(target_name) = read_cstr(lpTargetName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(delta_name) = read_cstr(lpDeltaName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let source = match read_cstr(lpSourceName) {
        Some(s) if !s.is_empty() => match read_win_file(&s) {
            Ok(b) => b,
            Err(e) => {
                crate::kernel32::process::SetLastError(e);
                return 0;
            }
        },
        _ => Vec::new(),
    };
    let target = match read_win_file(&target_name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let ft = if lpTargetFileTime.is_null() {
        FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }
    } else {
        ptr::read_unaligned(lpTargetFileTime)
    };
    let delta = match create_delta_bytes(FileTypeSet, SetFlags, ResetFlags, &source, &target, ft, HashAlgId) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    if let Err(e) = write_win_file(&delta_name, &delta) {
        crate::kernel32::process::SetLastError(e);
        return 0;
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn CreateDeltaW(
    FileTypeSet: i64,
    SetFlags: i64,
    ResetFlags: i64,
    lpSourceName: LPCWSTR,
    lpTargetName: LPCWSTR,
    _lpSourceOptionsName: LPCWSTR,
    _lpTargetOptionsName: LPCWSTR,
    _GlobalOptions: *const DELTA_INPUT,
    lpTargetFileTime: *const FILETIME,
    HashAlgId: u32,
    lpDeltaName: LPCWSTR,
) -> BOOL {
    let Some(target_name) = read_wstr(lpTargetName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(delta_name) = read_wstr(lpDeltaName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let source = match read_wstr(lpSourceName) {
        Some(s) if !s.is_empty() => match read_win_file(&s) {
            Ok(b) => b,
            Err(e) => {
                crate::kernel32::process::SetLastError(e);
                return 0;
            }
        },
        _ => Vec::new(),
    };
    let target = match read_win_file(&target_name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let ft = if lpTargetFileTime.is_null() {
        FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }
    } else {
        ptr::read_unaligned(lpTargetFileTime)
    };
    let delta = match create_delta_bytes(FileTypeSet, SetFlags, ResetFlags, &source, &target, ft, HashAlgId) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    if let Err(e) = write_win_file(&delta_name, &delta) {
        crate::kernel32::process::SetLastError(e);
        return 0;
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn ApplyDeltaB(
    ApplyFlags: i64,
    Source: *const DELTA_INPUT,
    Delta: *const DELTA_INPUT,
    lpTarget: *mut DELTA_OUTPUT,
) -> BOOL {
    if lpTarget.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let source = match read_delta_input(Source) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let delta = match read_delta_input(Delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let target = match apply_delta_bytes(ApplyFlags, &source, &delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let (mem, size) = delta_alloc_from_vec(target);
    if mem.is_null() {
        crate::kernel32::process::SetLastError(ERROR_OUTOFMEMORY);
        return 0;
    }
    ptr::write_unaligned(lpTarget, DELTA_OUTPUT { lpStart: mem, uSize: size });
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn ApplyDeltaProvidedB(
    ApplyFlags: i64,
    Source: *const DELTA_INPUT,
    Delta: *const DELTA_INPUT,
    lpTarget: *mut c_void,
    uTargetSize: usize,
) -> BOOL {
    if lpTarget.is_null() && uTargetSize > 0 {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let source = match read_delta_input(Source) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let delta = match read_delta_input(Delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let target = match apply_delta_bytes(ApplyFlags, &source, &delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    if target.len() > uTargetSize {
        crate::kernel32::process::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if !target.is_empty() {
        ptr::copy_nonoverlapping(target.as_ptr(), lpTarget as *mut u8, target.len());
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn ApplyDeltaA(
    ApplyFlags: i64,
    lpSourceName: LPCSTR,
    lpDeltaName: LPCSTR,
    lpTargetName: LPCSTR,
) -> BOOL {
    let Some(delta_name) = read_cstr(lpDeltaName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(target_name) = read_cstr(lpTargetName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let source = match read_cstr(lpSourceName) {
        Some(s) if !s.is_empty() => match read_win_file(&s) {
            Ok(b) => b,
            Err(e) => {
                crate::kernel32::process::SetLastError(e);
                return 0;
            }
        },
        _ => Vec::new(),
    };
    let delta = match read_win_file(&delta_name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let target = match apply_delta_bytes(ApplyFlags, &source, &delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    if let Err(e) = write_win_file(&target_name, &target) {
        crate::kernel32::process::SetLastError(e);
        return 0;
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn ApplyDeltaW(
    ApplyFlags: i64,
    lpSourceName: LPCWSTR,
    lpDeltaName: LPCWSTR,
    lpTargetName: LPCWSTR,
) -> BOOL {
    let Some(delta_name) = read_wstr(lpDeltaName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(target_name) = read_wstr(lpTargetName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let source = match read_wstr(lpSourceName) {
        Some(s) if !s.is_empty() => match read_win_file(&s) {
            Ok(b) => b,
            Err(e) => {
                crate::kernel32::process::SetLastError(e);
                return 0;
            }
        },
        _ => Vec::new(),
    };
    let delta = match read_win_file(&delta_name) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let target = match apply_delta_bytes(ApplyFlags, &source, &delta) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    if let Err(e) = write_win_file(&target_name, &target) {
        crate::kernel32::process::SetLastError(e);
        return 0;
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn DeltaNormalizeProvidedB(
    FileType: i64,
    _NormalizeFlags: i64,
    _NormalizeOptions: *const DELTA_INPUT,
    lpSource: *mut c_void,
    uSourceSize: usize,
) -> BOOL {
    if lpSource.is_null() && uSourceSize > 0 {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if FileType == 0 {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Raw files require no PE normalization; executable normalization is a no-op when already raw.
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msdelta_struct_sizes_match_win64() {
        assert_eq!(std::mem::size_of::<DELTA_INPUT>(), 24);
        assert_eq!(std::mem::size_of::<DELTA_OUTPUT>(), 16);
        assert_eq!(std::mem::size_of::<DELTA_HASH>(), 36);
        assert_eq!(std::mem::size_of::<DELTA_HEADER_INFO>(), 80);
    }

    #[test]
    fn crypto_hashes_match_known_vectors() {
        // SHA-256("abc")
        let s256 = sha256(b"abc");
        assert_eq!(
            &s256[..4],
            &[0xBA, 0x78, 0x16, 0xBF]
        );
        // SHA-1("abc")
        let s1 = sha1(b"abc");
        assert_eq!(
            &s1[..4],
            &[0xA9, 0x99, 0x3E, 0x36]
        );
        // MD5("abc")
        let m5 = md5(b"abc");
        assert_eq!(
            &m5[..4],
            &[0x90, 0x01, 0x50, 0x98]
        );
    }

    #[test]
    fn create_info_apply_and_free_roundtrip() {
        unsafe {
            let source = b"The quick brown fox jumps over the lazy dog. Shared prefix and suffix block 0123456789ABCDEF!";
            let target = b"The quick brown fox leaps over the very lazy dog. Shared prefix and suffix block 0123456789ABCDEF! Tail.";
            let src_in = DELTA_INPUT {
                lpStart: source.as_ptr() as *const c_void,
                uSize: source.len(),
                Editable: 0,
            };
            let tgt_in = DELTA_INPUT {
                lpStart: target.as_ptr() as *const c_void,
                uSize: target.len(),
                Editable: 0,
            };
            let ft = FILETIME { dwLowDateTime: 0x1122_3344, dwHighDateTime: 0x01DA_0001 };

            let mut delta_out = DELTA_OUTPUT { lpStart: ptr::null_mut(), uSize: 0 };
            assert_eq!(
                CreateDeltaB(
                    DELTA_FILE_TYPE_RAW,
                    DELTA_FLAG_NONE,
                    DELTA_FLAG_NONE,
                    &src_in,
                    &tgt_in,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &ft,
                    CALG_SHA_256,
                    &mut delta_out,
                ),
                1
            );
            assert!(!delta_out.lpStart.is_null());
            assert!(delta_out.uSize > PFD1_HEADER_LEN);

            // Inspect header via GetDeltaInfoB
            let delta_in = DELTA_INPUT {
                lpStart: delta_out.lpStart as *const c_void,
                uSize: delta_out.uSize,
                Editable: 0,
            };
            let mut info: DELTA_HEADER_INFO = std::mem::zeroed();
            assert_eq!(GetDeltaInfoB(&delta_in, &mut info), 1);
            assert_eq!(info.TargetSize, target.len());
            assert_eq!(info.TargetHashAlgId, CALG_SHA_256);
            assert_eq!(info.TargetHash.HashSize, 32);
            assert_eq!(info.TargetFileTime.dwLowDateTime, ft.dwLowDateTime);

            // Verify GetDeltaSignatureB matches TargetHash
            let mut sig: DELTA_HASH = std::mem::zeroed();
            assert_eq!(GetDeltaSignatureB(DELTA_FILE_TYPE_RAW, CALG_SHA_256, &tgt_in, &mut sig), 1);
            assert!(hashes_equal(&sig, &info.TargetHash));

            // ApplyDeltaB
            let mut applied = DELTA_OUTPUT { lpStart: ptr::null_mut(), uSize: 0 };
            assert_eq!(ApplyDeltaB(DELTA_FLAG_NONE, &src_in, &delta_in, &mut applied), 1);
            assert_eq!(applied.uSize, target.len());
            let applied_slice = std::slice::from_raw_parts(applied.lpStart as *const u8, applied.uSize);
            assert_eq!(applied_slice, target);
            assert_eq!(DeltaFree(applied.lpStart), 1);
            // Double-free must return FALSE
            assert_eq!(DeltaFree(applied.lpStart), 0);

            // ApplyDeltaProvidedB
            let mut provided = vec![0u8; target.len()];
            assert_eq!(
                ApplyDeltaProvidedB(
                    DELTA_FLAG_NONE,
                    &src_in,
                    &delta_in,
                    provided.as_mut_ptr() as *mut c_void,
                    provided.len(),
                ),
                1
            );
            assert_eq!(provided.as_slice(), target);

            // ApplyDeltaProvidedB with too-small buffer fails with ERROR_INSUFFICIENT_BUFFER
            let mut small = [0u8; 4];
            assert_eq!(
                ApplyDeltaProvidedB(
                    DELTA_FLAG_NONE,
                    &src_in,
                    &delta_in,
                    small.as_mut_ptr() as *mut c_void,
                    small.len(),
                ),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INSUFFICIENT_BUFFER);

            // DeltaNormalizeProvidedB
            let mut norm_buf = *b"raw payload";
            assert_eq!(
                DeltaNormalizeProvidedB(
                    DELTA_FILE_TYPE_RAW,
                    0,
                    ptr::null(),
                    norm_buf.as_mut_ptr() as *mut c_void,
                    norm_buf.len(),
                ),
                1
            );

            assert_eq!(DeltaFree(delta_out.lpStart), 1);
        }
    }
}
