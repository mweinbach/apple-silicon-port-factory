//! `msdelta.dll` — Microsoft Delta Compression Engine (MSDelta / PA30 / PA19).
//!
//! Ported from Wine 11.23 `dlls/msdelta/` and `include/msdelta.h` (LGPL-2.1-or-later).
//!
//! Implements all 15 `msdelta.spec` exports: `CreateDeltaA/B/W`, `ApplyDeltaA/B/ProvidedB/W`,
//! `GetDeltaInfoA/B/W`, `GetDeltaSignatureA/B/W`, `DeltaFree`, and `DeltaNormalizeProvidedB`.
//! Supports SHA-256 / SHA-1 / MD5 signature computation (`GetDeltaSignature*`), raw buffer
//! normalization (`DeltaNormalizeProvidedB`), allocation management (`DeltaFree`), and real
//! Windows `PA19` delta application via `mspatcha` when `DELTA_APPLY_FLAG_ALLOW_PA19` is set.
//! Proprietary Microsoft `PA30` delta creation, header inspection, and decompression fail
//! honestly with `ERROR_NOT_SUPPORTED` rather than emitting an incompatible private format.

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

// ---------------------------------------------------------------------------
// Delta Validation & PA19 / PA30 Dispatch
// ---------------------------------------------------------------------------

fn validate_create_delta_args(
    file_type_set: i64,
    set_flags: i64,
    reset_flags: i64,
    source_len: usize,
    target_len: usize,
    hash_alg_id: u32,
) -> u32 {
    if file_type_set == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let flags = set_flags & !reset_flags;
    if (flags & DELTA_FLAG_IGNORE_FILE_SIZE_LIMIT) == 0
        && (source_len > DELTA_FILE_SIZE_LIMIT || target_len > DELTA_FILE_SIZE_LIMIT)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(hash_alg_id, 0 | CALG_MD5 | CALG_SHA1 | CALG_SHA_256) {
        return ERROR_INVALID_PARAMETER;
    }
    log::warn!(
        target: "msdelta",
        "CreateDelta*: Windows PA30 delta encoding is not supported"
    );
    ERROR_NOT_SUPPORTED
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

    if delta.len() >= 4 && delta[0..4] == PA30_MAGIC {
        log::warn!(
            target: "msdelta",
            "ApplyDelta*: Windows PA30 delta decompression is not supported"
        );
        return Err(ERROR_NOT_SUPPORTED);
    }

    Err(ERROR_INVALID_DATA)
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
    if delta.len() >= 4 && delta[0..4] == PA30_MAGIC {
        log::warn!(
            target: "msdelta",
            "GetDeltaInfo*: Windows PA30 delta header inspection is not supported"
        );
        crate::kernel32::process::SetLastError(ERROR_NOT_SUPPORTED);
        return 0;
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
    _lpTargetFileTime: *const FILETIME,
    HashAlgId: u32,
    lpDelta: *mut DELTA_OUTPUT,
) -> BOOL {
    if lpDelta.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    ptr::write_unaligned(lpDelta, DELTA_OUTPUT { lpStart: ptr::null_mut(), uSize: 0 });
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
    let err = validate_create_delta_args(
        FileTypeSet,
        SetFlags,
        ResetFlags,
        source.len(),
        target.len(),
        HashAlgId,
    );
    crate::kernel32::process::SetLastError(err);
    0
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
    _lpTargetFileTime: *const FILETIME,
    HashAlgId: u32,
    lpDeltaName: LPCSTR,
) -> BOOL {
    let Some(target_name) = read_cstr(lpTargetName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if read_cstr(lpDeltaName).is_none() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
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
    let err = validate_create_delta_args(
        FileTypeSet,
        SetFlags,
        ResetFlags,
        source.len(),
        target.len(),
        HashAlgId,
    );
    crate::kernel32::process::SetLastError(err);
    0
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
    _lpTargetFileTime: *const FILETIME,
    HashAlgId: u32,
    lpDeltaName: LPCWSTR,
) -> BOOL {
    let Some(target_name) = read_wstr(lpTargetName) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if read_wstr(lpDeltaName).is_none() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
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
    let err = validate_create_delta_args(
        FileTypeSet,
        SetFlags,
        ResetFlags,
        source.len(),
        target.len(),
        HashAlgId,
    );
    crate::kernel32::process::SetLastError(err);
    0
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
    if FileType != DELTA_FILE_TYPE_RAW {
        log::warn!(
            target: "msdelta",
            "DeltaNormalizeProvidedB: executable normalization for FileType {FileType:#x} is not supported"
        );
        crate::kernel32::process::SetLastError(ERROR_NOT_SUPPORTED);
        return 0;
    }
    // Raw files require no executable normalization.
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
    fn apply_pa19_delta_and_free_roundtrip() {
        unsafe {
            let source = b"Hello, PatchAPI v1 world!";
            let target = b"Hello, PatchAPI v2 updated world via MSDelta PA19!";
            let patch = crate::misc::mspatcha::tests::build_pa19_patch(source, target, Some(1_700_000_000));
            let src_in = DELTA_INPUT {
                lpStart: source.as_ptr() as *const c_void,
                uSize: source.len(),
                Editable: 0,
            };
            let delta_in = DELTA_INPUT {
                lpStart: patch.as_ptr() as *const c_void,
                uSize: patch.len(),
                Editable: 0,
            };

            // PA19 without DELTA_APPLY_FLAG_ALLOW_PA19 must fail with ERROR_NOT_SUPPORTED.
            let mut applied = DELTA_OUTPUT { lpStart: ptr::null_mut(), uSize: 0 };
            assert_eq!(ApplyDeltaB(DELTA_FLAG_NONE, &src_in, &delta_in, &mut applied), 0);
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_NOT_SUPPORTED);

            // ApplyDeltaB with DELTA_APPLY_FLAG_ALLOW_PA19 produces exact target bytes.
            assert_eq!(ApplyDeltaB(DELTA_APPLY_FLAG_ALLOW_PA19, &src_in, &delta_in, &mut applied), 1);
            assert_eq!(applied.uSize, target.len());
            let applied_slice = std::slice::from_raw_parts(applied.lpStart as *const u8, applied.uSize);
            assert_eq!(applied_slice, target);
            assert_eq!(DeltaFree(applied.lpStart), 1);
            // Double-free must return FALSE.
            assert_eq!(DeltaFree(applied.lpStart), 0);

            // ApplyDeltaProvidedB succeeds with sufficient buffer and rejects too-small buffer.
            let mut provided = vec![0u8; target.len()];
            assert_eq!(
                ApplyDeltaProvidedB(
                    DELTA_APPLY_FLAG_ALLOW_PA19,
                    &src_in,
                    &delta_in,
                    provided.as_mut_ptr() as *mut c_void,
                    provided.len(),
                ),
                1
            );
            assert_eq!(provided.as_slice(), target);

            let mut small = [0u8; 4];
            assert_eq!(
                ApplyDeltaProvidedB(
                    DELTA_APPLY_FLAG_ALLOW_PA19,
                    &src_in,
                    &delta_in,
                    small.as_mut_ptr() as *mut c_void,
                    small.len(),
                ),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INSUFFICIENT_BUFFER);

            // Windows PA30 deltas fail honestly with ERROR_NOT_SUPPORTED; garbage fails with ERROR_INVALID_DATA.
            let pa30_stub = b"PA30\x00\x00\x00\x00\x00\x00\x00\x00\x01\x02\x03\x04";
            let pa30_in = DELTA_INPUT {
                lpStart: pa30_stub.as_ptr() as *const c_void,
                uSize: pa30_stub.len(),
                Editable: 0,
            };
            assert_eq!(ApplyDeltaB(DELTA_FLAG_NONE, &src_in, &pa30_in, &mut applied), 0);
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_NOT_SUPPORTED);

            let bad = b"NOT_A_DELTA";
            let bad_in = DELTA_INPUT {
                lpStart: bad.as_ptr() as *const c_void,
                uSize: bad.len(),
                Editable: 0,
            };
            assert_eq!(ApplyDeltaB(DELTA_FLAG_NONE, &src_in, &bad_in, &mut applied), 0);
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INVALID_DATA);
        }
    }

    #[test]
    fn create_delta_info_signatures_and_normalize_honest_semantics() {
        unsafe {
            let source = b"source payload";
            let target = b"target payload";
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

            // Invalid arguments still report ERROR_INVALID_PARAMETER.
            let mut delta_out = DELTA_OUTPUT { lpStart: 0x1234 as *mut c_void, uSize: 99 };
            assert_eq!(
                CreateDeltaB(0, 0, 0, &src_in, &tgt_in, ptr::null(), ptr::null(), ptr::null(), &ft, CALG_SHA_256, &mut delta_out),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INVALID_PARAMETER);
            assert!(delta_out.lpStart.is_null() && delta_out.uSize == 0);

            assert_eq!(
                CreateDeltaB(DELTA_FILE_TYPE_RAW, 0, 0, &src_in, &tgt_in, ptr::null(), ptr::null(), ptr::null(), &ft, 0xFFFF, &mut delta_out),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INVALID_PARAMETER);

            // Valid CreateDeltaB fails honestly with ERROR_NOT_SUPPORTED instead of emitting a private format.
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
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_NOT_SUPPORTED);
            assert!(delta_out.lpStart.is_null() && delta_out.uSize == 0);

            // GetDeltaInfoB fails honestly for PA30 (ERROR_NOT_SUPPORTED) and invalid bytes (ERROR_INVALID_DATA).
            let pa30_hdr = b"PA30\x00\x00\x00\x00\x00\x00\x00\x00";
            let pa30_in = DELTA_INPUT {
                lpStart: pa30_hdr.as_ptr() as *const c_void,
                uSize: pa30_hdr.len(),
                Editable: 0,
            };
            let mut info: DELTA_HEADER_INFO = std::mem::zeroed();
            assert_eq!(GetDeltaInfoB(&pa30_in, &mut info), 0);
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_NOT_SUPPORTED);

            let junk = b"JUNK";
            let junk_in = DELTA_INPUT {
                lpStart: junk.as_ptr() as *const c_void,
                uSize: junk.len(),
                Editable: 0,
            };
            assert_eq!(GetDeltaInfoB(&junk_in, &mut info), 0);
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_INVALID_DATA);

            // GetDeltaSignatureB computes exact SHA-256 hash.
            let mut sig: DELTA_HASH = std::mem::zeroed();
            assert_eq!(GetDeltaSignatureB(DELTA_FILE_TYPE_RAW, CALG_SHA_256, &tgt_in, &mut sig), 1);
            assert_eq!(sig.HashSize, 32);
            assert_eq!(sig.HashValue, sha256(target));

            // DeltaNormalizeProvidedB supports raw normalization and rejects unsupported PE normalization.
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
            assert_eq!(
                DeltaNormalizeProvidedB(
                    DELTA_FILE_TYPE_AMD64,
                    0,
                    ptr::null(),
                    norm_buf.as_mut_ptr() as *mut c_void,
                    norm_buf.len(),
                ),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_NOT_SUPPORTED);
        }
    }
}
