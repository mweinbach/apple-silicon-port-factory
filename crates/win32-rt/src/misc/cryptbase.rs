// Ported from Wine 11.23 dlls/cryptbase/ (LGPL-2.1-or-later)

//! `cryptbase.dll`: Base cryptographic primitives (`SystemFunction001`..`041`),
//! including 56-bit DES (`SystemFunction001`..`005`), LM/NT/MD4/DES helpers
//! (`SystemFunction006`..`031`), RC4 (`SystemFunction032`/`033`),
//! `RtlGenRandom` (`SystemFunction036` via `arc4random_buf`), and
//! `RtlEncryptMemory`/`RtlDecryptMemory` (`SystemFunction040`/`041` via
//! CommonCrypto 3DES-CBC with 8-byte block granularity).

use crate::misc::bcrypt::{Digest, Rc4State};
use crate::types::{BOOL, FALSE, NTSTATUS, TRUE};
use std::ffi::c_void;
use std::sync::LazyLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as NTSTATUS;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as NTSTATUS;
const STATUS_UNKNOWN_REVISION: NTSTATUS = 0xC000_0058u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER_2: NTSTATUS = 0xC000_00F0u32 as NTSTATUS;

const RTL_ENCRYPT_MEMORY_SIZE: u32 = 8;
const RTL_ENCRYPT_OPTION_SAME_PROCESS: u32 = 0;
const RTL_ENCRYPT_OPTION_CROSS_PROCESS: u32 = 1;
const RTL_ENCRYPT_OPTION_SAME_LOGON: u32 = 2;

const KCC_ENCRYPT: u32 = 0;
const KCC_DECRYPT: u32 = 1;
const KCC_ALGORITHM_3DES: u32 = 2;

extern "C" {
    fn CCCrypt(
        op: u32,
        alg: u32,
        options: u32,
        key: *const c_void,
        key_length: usize,
        iv: *const c_void,
        data_in: *const c_void,
        data_in_length: usize,
        data_out: *mut c_void,
        data_out_available: usize,
        data_out_moved: *mut usize,
    ) -> i32;
}

/// Win64 `USTRING` (`CRYPT_STRING` / `LSA_STRING`-like descriptor used by `SystemFunction004/005/032/033`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ustring {
    pub length: u32,
    pub maximum_length: u32,
    pub buffer: *mut u8,
}
const _: () = assert!(std::mem::size_of::<Ustring>() == 16);

/// Win64 `UNICODE_STRING`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub _pad: u32,
    pub buffer: *const u16,
}
const _: () = assert!(std::mem::size_of::<UnicodeString>() == 16);

// ============================================================================
// Pure-Rust 56-bit DES (matches Windows SystemFunction001..005 / libcifs bit layout)
// ============================================================================

const INITIAL_PERMUTE_MAP: [u8; 64] = [
    57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61, 53, 45, 37, 29, 21, 13, 5,
    63, 55, 47, 39, 31, 23, 15, 7, 56, 48, 40, 32, 24, 16, 8, 0, 58, 50, 42, 34, 26, 18, 10, 2,
    60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
];

const KEY_PERMUTE_MAP: [u8; 56] = [
    49, 42, 35, 28, 21, 14, 7, 0, 50, 43, 36, 29, 22, 15, 8, 1, 51, 44, 37, 30, 23, 16, 9, 2, 52,
    45, 38, 31, 55, 48, 41, 34, 27, 20, 13, 6, 54, 47, 40, 33, 26, 19, 12, 5, 53, 46, 39, 32, 25,
    18, 11, 4, 24, 17, 10, 3,
];

const KEY_ROTATION: [u8; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

const KEY_COMPRESSION: [u8; 48] = [
    13, 16, 10, 23, 0, 4, 2, 27, 14, 5, 20, 9, 22, 18, 11, 3, 25, 7, 15, 6, 26, 19, 12, 1, 40, 51,
    30, 36, 46, 54, 29, 39, 50, 44, 32, 47, 43, 48, 38, 55, 33, 52, 45, 41, 49, 35, 28, 31,
];

const DATA_EXPANSION: [u8; 48] = [
    31, 0, 1, 2, 3, 4, 3, 4, 5, 6, 7, 8, 7, 8, 9, 10, 11, 12, 11, 12, 13, 14, 15, 16, 15, 16, 17,
    18, 19, 20, 19, 20, 21, 22, 23, 24, 23, 24, 25, 26, 27, 28, 27, 28, 29, 30, 31, 0,
];

const SBOX: [[u8; 64]; 8] = [
    [
        14, 0, 4, 15, 13, 7, 1, 4, 2, 14, 15, 2, 11, 13, 8, 1, 3, 10, 10, 6, 6, 12, 12, 11, 5, 9,
        9, 5, 0, 3, 7, 8, 4, 15, 1, 12, 14, 8, 8, 2, 13, 4, 6, 9, 2, 1, 11, 7, 15, 5, 12, 11, 9,
        3, 7, 14, 3, 10, 10, 0, 5, 6, 0, 13,
    ],
    [
        15, 3, 1, 13, 8, 4, 14, 7, 6, 15, 11, 2, 3, 8, 4, 14, 9, 12, 7, 0, 2, 1, 13, 10, 12, 6, 0,
        9, 5, 11, 10, 5, 0, 13, 14, 8, 7, 10, 11, 1, 10, 3, 4, 15, 13, 4, 1, 2, 5, 11, 8, 6, 12,
        7, 6, 12, 9, 0, 3, 5, 2, 14, 15, 9,
    ],
    [
        10, 13, 0, 7, 9, 0, 14, 9, 6, 3, 3, 4, 15, 6, 5, 10, 1, 2, 13, 8, 12, 5, 7, 14, 11, 12, 4,
        11, 2, 15, 8, 1, 13, 1, 6, 10, 4, 13, 9, 0, 8, 6, 15, 9, 3, 8, 0, 7, 11, 4, 1, 15, 2, 14,
        12, 3, 5, 11, 10, 5, 14, 2, 7, 12,
    ],
    [
        7, 13, 13, 8, 14, 11, 3, 5, 0, 6, 6, 15, 9, 0, 10, 3, 1, 4, 2, 7, 8, 2, 5, 12, 11, 1, 12,
        10, 4, 14, 15, 9, 10, 3, 6, 15, 9, 0, 0, 6, 12, 10, 11, 1, 7, 13, 13, 8, 15, 9, 1, 4, 3,
        5, 14, 11, 5, 12, 2, 7, 8, 2, 4, 14,
    ],
    [
        2, 14, 12, 11, 4, 2, 1, 12, 7, 4, 10, 7, 11, 13, 6, 1, 8, 5, 5, 0, 3, 15, 15, 10, 13, 3,
        0, 9, 14, 8, 9, 6, 4, 11, 2, 8, 1, 12, 11, 7, 10, 1, 13, 14, 7, 2, 8, 13, 15, 6, 9, 15,
        12, 0, 5, 9, 6, 10, 3, 4, 0, 5, 14, 3,
    ],
    [
        12, 10, 1, 15, 10, 4, 15, 2, 9, 7, 2, 12, 6, 9, 8, 5, 0, 6, 13, 1, 3, 13, 4, 14, 14, 0, 7,
        11, 5, 3, 11, 8, 9, 4, 14, 3, 15, 2, 5, 12, 2, 9, 8, 5, 12, 15, 3, 10, 7, 11, 0, 14, 4, 1,
        10, 7, 1, 6, 13, 0, 11, 8, 6, 13,
    ],
    [
        4, 13, 11, 0, 2, 11, 14, 7, 15, 4, 0, 9, 8, 1, 13, 10, 3, 14, 12, 3, 9, 5, 7, 12, 5, 2,
        10, 15, 6, 8, 1, 6, 1, 6, 4, 11, 11, 13, 13, 8, 12, 1, 3, 4, 7, 10, 14, 7, 10, 9, 15, 5,
        6, 0, 8, 15, 0, 14, 5, 2, 9, 3, 2, 12,
    ],
    [
        13, 1, 2, 15, 8, 13, 4, 8, 6, 10, 15, 3, 11, 7, 1, 4, 10, 12, 9, 5, 3, 6, 14, 11, 5, 0, 0,
        14, 12, 9, 7, 2, 7, 2, 11, 1, 4, 14, 1, 7, 9, 4, 12, 10, 14, 8, 2, 13, 0, 15, 6, 12, 10,
        9, 13, 0, 15, 3, 3, 5, 5, 6, 8, 11,
    ],
];

const PBOX: [u8; 32] = [
    15, 6, 19, 20, 28, 11, 27, 16, 0, 14, 22, 25, 4, 17, 30, 9, 1, 7, 23, 13, 31, 26, 2, 8, 18,
    12, 29, 5, 21, 10, 3, 24,
];

const FINAL_PERMUTE_MAP: [u8; 64] = [
    7, 39, 15, 47, 23, 55, 31, 63, 6, 38, 14, 46, 22, 54, 30, 62, 5, 37, 13, 45, 21, 53, 29, 61,
    4, 36, 12, 44, 20, 52, 28, 60, 3, 35, 11, 43, 19, 51, 27, 59, 2, 34, 10, 42, 18, 50, 26, 58,
    1, 33, 9, 41, 17, 49, 25, 57, 0, 32, 8, 40, 16, 48, 24, 56,
];

const LMHASH_MAGIC: [u8; 8] = *b"KGS!@#$%";

#[inline]
fn get_bit(buf: &[u8], idx: usize) -> u8 {
    (buf[idx / 8] >> (7 - (idx % 8))) & 1
}

#[inline]
fn set_bit(buf: &mut [u8], idx: usize) {
    buf[idx / 8] |= 1u8 << (7 - (idx % 8));
}

#[inline]
fn clr_bit(buf: &mut [u8], idx: usize) {
    buf[idx / 8] &= !(1u8 << (7 - (idx % 8)));
}

fn permute(dst: &mut [u8], src: &[u8], map: &[u8]) {
    dst.fill(0);
    for (i, &m) in map.iter().enumerate() {
        if get_bit(src, m as usize) != 0 {
            set_bit(dst, i);
        }
    }
}

fn key_shift_left(key: &mut [u8; 7], numbits: u8) {
    let mut keep = key[0];
    for _ in 0..numbits {
        for j in 0..7 {
            if j > 0 && (key[j] & 0x80) != 0 {
                key[j - 1] |= 0x01;
            }
            key[j] <<= 1;
        }
        if get_bit(key, 27) != 0 {
            clr_bit(key, 27);
            set_bit(key, 55);
        }
        if (keep & 0x80) != 0 {
            set_bit(key, 27);
        }
        keep <<= 1;
    }
}

fn key_shift_right(key: &mut [u8; 7], numbits: u8) {
    let mut keep = key[6];
    for _ in 0..numbits {
        for j in (0..7).rev() {
            if j != 6 && (key[j] & 0x01) != 0 {
                key[j + 1] |= 0x80;
            }
            key[j] >>= 1;
        }
        if get_bit(key, 28) != 0 {
            clr_bit(key, 28);
            set_bit(key, 0);
        }
        if (keep & 0x01) != 0 {
            set_bit(key, 28);
        }
        keep >>= 1;
    }
}

fn sbox(dst: &mut [u8; 4], src: &[u8; 6]) {
    *dst = [0u8; 4];
    for i in 0..8 {
        let mut snum = 0usize;
        for j in 0..6 {
            snum = (snum << 1) | (get_bit(src, i * 6 + j) as usize);
        }
        if i % 2 == 0 {
            dst[i / 2] |= SBOX[i][snum] << 4;
        } else {
            dst[i / 2] |= SBOX[i][snum];
        }
    }
}

pub(crate) fn des_hash(key: &[u8; 7], src: &[u8; 8]) -> [u8; 8] {
    let mut k = [0u8; 7];
    let mut d = [0u8; 8];
    permute(&mut k, key, &KEY_PERMUTE_MAP);
    permute(&mut d, src, &INITIAL_PERMUTE_MAP);

    for &rot in &KEY_ROTATION {
        key_shift_left(&mut k, rot);
        let mut subk = [0u8; 6];
        permute(&mut subk, &k, &KEY_COMPRESSION);

        let mut rexp = [0u8; 6];
        permute(&mut rexp, &d[4..8], &DATA_EXPANSION);
        for j in 0..6 {
            rexp[j] ^= subk[j];
        }

        let mut rn = [0u8; 4];
        sbox(&mut rn, &rexp);
        let mut p_out = [0u8; 4];
        permute(&mut p_out, &rn, &PBOX);
        for j in 0..4 {
            rn[j] = d[j] ^ p_out[j];
        }
        for j in 0..4 {
            d[j] = d[4 + j];
            d[4 + j] = rn[j];
        }
    }

    let mut dst = [0u8; 8];
    permute(&mut dst, &d, &FINAL_PERMUTE_MAP);
    dst
}

pub(crate) fn des_unhash(key: &[u8; 7], src: &[u8; 8]) -> [u8; 8] {
    let mut k = [0u8; 7];
    let mut d = [0u8; 8];
    permute(&mut k, key, &KEY_PERMUTE_MAP);
    permute(&mut d, src, &INITIAL_PERMUTE_MAP);

    for i in 0..16 {
        let mut subk = [0u8; 6];
        permute(&mut subk, &k, &KEY_COMPRESSION);

        let mut rexp = [0u8; 6];
        permute(&mut rexp, &d[4..8], &DATA_EXPANSION);
        for j in 0..6 {
            rexp[j] ^= subk[j];
        }

        let mut rn = [0u8; 4];
        sbox(&mut rn, &rexp);
        let mut p_out = [0u8; 4];
        permute(&mut p_out, &rn, &PBOX);
        for j in 0..4 {
            rn[j] = d[j] ^ p_out[j];
        }
        for j in 0..4 {
            d[j] = d[4 + j];
            d[4 + j] = rn[j];
        }

        key_shift_right(&mut k, KEY_ROTATION[15 - i]);
    }

    let mut dst = [0u8; 8];
    permute(&mut dst, &d, &FINAL_PERMUTE_MAP);
    dst
}

// ============================================================================
// Memory encryption keys for SystemFunction040 / SystemFunction041 (3DES-CBC)
// ============================================================================

static SAME_PROCESS_KEY: LazyLock<[u8; 24]> = LazyLock::new(|| {
    let mut k = [0u8; 24];
    unsafe {
        libc::arc4random_buf(k.as_mut_ptr() as *mut c_void, k.len());
    }
    k
});

static CROSS_PROCESS_KEY: LazyLock<[u8; 24]> = LazyLock::new(|| {
    let uid = unsafe { libc::geteuid() };
    let mut seed = b"port-factory-rtl-mem-cross-process-v1:".to_vec();
    seed.extend_from_slice(&uid.to_le_bytes());
    let h = Digest::Sha256.hash(&seed);
    let mut k = [0u8; 24];
    k.copy_from_slice(&h[..24]);
    k
});

static SAME_LOGON_KEY: LazyLock<[u8; 24]> = LazyLock::new(|| {
    let uid = unsafe { libc::geteuid() };
    let mut seed = b"port-factory-rtl-mem-same-logon-v1:".to_vec();
    seed.extend_from_slice(&uid.to_le_bytes());
    let h = Digest::Sha256.hash(&seed);
    let mut k = [0u8; 24];
    k.copy_from_slice(&h[..24]);
    k
});

fn rtl_mem_key(flags: u32) -> Option<&'static [u8; 24]> {
    match flags {
        RTL_ENCRYPT_OPTION_SAME_PROCESS => Some(&*SAME_PROCESS_KEY),
        RTL_ENCRYPT_OPTION_CROSS_PROCESS => Some(&*CROSS_PROCESS_KEY),
        RTL_ENCRYPT_OPTION_SAME_LOGON => Some(&*SAME_LOGON_KEY),
        _ => None,
    }
}

unsafe fn rtl_crypt_memory(op: u32, memory: *mut c_void, length: u32, flags: u32) -> NTSTATUS {
    let Some(key) = rtl_mem_key(flags) else {
        return STATUS_INVALID_PARAMETER;
    };
    if length % RTL_ENCRYPT_MEMORY_SIZE != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if length == 0 {
        return STATUS_SUCCESS;
    }
    if memory.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let len = length as usize;
    let mut tmp = vec![0u8; len];
    std::ptr::copy_nonoverlapping(memory as *const u8, tmp.as_mut_ptr(), len);
    let mut out = vec![0u8; len];
    let iv = [0u8; 8];
    let mut moved: usize = 0;
    let rc = CCCrypt(
        op,
        KCC_ALGORITHM_3DES,
        0,
        key.as_ptr() as *const c_void,
        key.len(),
        iv.as_ptr() as *const c_void,
        tmp.as_ptr() as *const c_void,
        len,
        out.as_mut_ptr() as *mut c_void,
        len,
        &mut moved,
    );
    if rc != 0 || moved != len {
        return STATUS_UNSUCCESSFUL;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), memory as *mut u8, len);
    STATUS_SUCCESS
}

// ============================================================================
// Exported Win64 APIs (SystemFunction001..041)
// ============================================================================

pub unsafe extern "win64" fn SystemFunction001(
    data: *const u8,
    key: *const u8,
    output: *mut u8,
) -> NTSTATUS {
    if data.is_null() || key.is_null() || output.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut d = [0u8; 8];
    let mut k = [0u8; 7];
    std::ptr::copy_nonoverlapping(data, d.as_mut_ptr(), 8);
    std::ptr::copy_nonoverlapping(key, k.as_mut_ptr(), 7);
    let out = des_hash(&k, &d);
    std::ptr::copy_nonoverlapping(out.as_ptr(), output, 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction002(
    data: *const u8,
    key: *const u8,
    output: *mut u8,
) -> NTSTATUS {
    if data.is_null() || key.is_null() || output.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut d = [0u8; 8];
    let mut k = [0u8; 7];
    std::ptr::copy_nonoverlapping(data, d.as_mut_ptr(), 8);
    std::ptr::copy_nonoverlapping(key, k.as_mut_ptr(), 7);
    let out = des_unhash(&k, &d);
    std::ptr::copy_nonoverlapping(out.as_ptr(), output, 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction003(key: *const u8, output: *mut u8) -> NTSTATUS {
    if key.is_null() || output.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut k = [0u8; 7];
    std::ptr::copy_nonoverlapping(key, k.as_mut_ptr(), 7);
    let out = des_hash(&k, &LMHASH_MAGIC);
    std::ptr::copy_nonoverlapping(out.as_ptr(), output, 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction004(
    in_str: *const Ustring,
    key_str: *const Ustring,
    out_str: *mut Ustring,
) -> NTSTATUS {
    if in_str.is_null() || key_str.is_null() || out_str.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inp = std::ptr::read_unaligned(in_str);
    let key = std::ptr::read_unaligned(key_str);
    let mut out = std::ptr::read_unaligned(out_str);

    if key.length == 0 || key.buffer.is_null() {
        return STATUS_INVALID_PARAMETER_2;
    }
    if inp.length > 0 && inp.buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let Some(crypt_len) = inp.length.checked_add(7).map(|v| v & !7) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    let Some(total_len) = crypt_len.checked_add(8) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    if out.maximum_length < total_len {
        out.length = total_len;
        std::ptr::write_unaligned(out_str, out);
        return STATUS_BUFFER_TOO_SMALL;
    }
    if out.buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut deskey = [0u8; 7];
    let copy_k = (key.length as usize).min(7);
    std::ptr::copy_nonoverlapping(key.buffer, deskey.as_mut_ptr(), copy_k);

    let mut hdr = [0u8; 8];
    hdr[0..4].copy_from_slice(&inp.length.to_le_bytes());
    hdr[4..8].copy_from_slice(&1u32.to_le_bytes());
    let enc_hdr = des_hash(&deskey, &hdr);
    std::ptr::copy_nonoverlapping(enc_hdr.as_ptr(), out.buffer, 8);

    if crypt_len > 0 {
        let mut ofs = 0usize;
        let full_end = (crypt_len as usize) - 8;
        while ofs < full_end {
            let mut blk = [0u8; 8];
            std::ptr::copy_nonoverlapping(inp.buffer.add(ofs), blk.as_mut_ptr(), 8);
            let enc = des_hash(&deskey, &blk);
            std::ptr::copy_nonoverlapping(enc.as_ptr(), out.buffer.add(8 + ofs), 8);
            ofs += 8;
        }
        let rem = (inp.length as usize) - ofs;
        let mut last = [0u8; 8];
        if rem > 0 {
            std::ptr::copy_nonoverlapping(inp.buffer.add(ofs), last.as_mut_ptr(), rem);
        }
        let enc = des_hash(&deskey, &last);
        std::ptr::copy_nonoverlapping(enc.as_ptr(), out.buffer.add(8 + ofs), 8);
    }

    out.length = total_len;
    std::ptr::write_unaligned(out_str, out);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction005(
    in_str: *const Ustring,
    key_str: *const Ustring,
    out_str: *mut Ustring,
) -> NTSTATUS {
    if in_str.is_null() || key_str.is_null() || out_str.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inp = std::ptr::read_unaligned(in_str);
    let key = std::ptr::read_unaligned(key_str);
    let mut out = std::ptr::read_unaligned(out_str);

    if key.length == 0 || key.buffer.is_null() {
        return STATUS_INVALID_PARAMETER_2;
    }
    if inp.length < 8 || inp.buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut deskey = [0u8; 7];
    let copy_k = (key.length as usize).min(7);
    std::ptr::copy_nonoverlapping(key.buffer, deskey.as_mut_ptr(), copy_k);

    let mut hdr_enc = [0u8; 8];
    std::ptr::copy_nonoverlapping(inp.buffer, hdr_enc.as_mut_ptr(), 8);
    let hdr = des_unhash(&deskey, &hdr_enc);

    let crypt_len = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
    let rev = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
    if rev != 1 {
        return STATUS_UNKNOWN_REVISION;
    }
    if crypt_len > out.maximum_length {
        out.length = crypt_len;
        std::ptr::write_unaligned(out_str, out);
        return STATUS_BUFFER_TOO_SMALL;
    }
    let padded_in = ((crypt_len as usize) + 7) & !7;
    if (inp.length as usize) < 8 + padded_in {
        return STATUS_INVALID_PARAMETER;
    }
    if crypt_len > 0 && out.buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut ofs = 0usize;
    let total = crypt_len as usize;
    while ofs + 8 < total {
        let mut blk = [0u8; 8];
        std::ptr::copy_nonoverlapping(inp.buffer.add(8 + ofs), blk.as_mut_ptr(), 8);
        let dec = des_unhash(&deskey, &blk);
        std::ptr::copy_nonoverlapping(dec.as_ptr(), out.buffer.add(ofs), 8);
        ofs += 8;
    }
    if ofs < total {
        let mut blk = [0u8; 8];
        std::ptr::copy_nonoverlapping(inp.buffer.add(8 + ofs), blk.as_mut_ptr(), 8);
        let dec = des_unhash(&deskey, &blk);
        std::ptr::copy_nonoverlapping(dec.as_ptr(), out.buffer.add(ofs), total - ofs);
    }

    out.length = crypt_len;
    std::ptr::write_unaligned(out_str, out);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction006(password: *const u8, hash: *mut u8) -> NTSTATUS {
    if password.is_null() || hash.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let len = crate::strings::strlen(password).min(14);
    let mut tmp_pwd = [0u8; 14];
    if len > 0 {
        std::ptr::copy_nonoverlapping(password, tmp_pwd.as_mut_ptr(), len);
    }
    let k1: [u8; 7] = tmp_pwd[0..7].try_into().unwrap();
    let k2: [u8; 7] = tmp_pwd[7..14].try_into().unwrap();
    let h1 = des_hash(&k1, &LMHASH_MAGIC);
    let h2 = des_hash(&k2, &LMHASH_MAGIC);
    std::ptr::copy_nonoverlapping(h1.as_ptr(), hash, 8);
    std::ptr::copy_nonoverlapping(h2.as_ptr(), hash.add(8), 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction007(
    string: *const UnicodeString,
    hash: *mut u8,
) -> NTSTATUS {
    if string.is_null() || hash.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let us = std::ptr::read_unaligned(string);
    let data = if us.length == 0 {
        &[][..]
    } else if us.buffer.is_null() {
        return STATUS_UNSUCCESSFUL;
    } else {
        std::slice::from_raw_parts(us.buffer as *const u8, us.length as usize)
    };
    let digest = Digest::Md4.hash(data);
    std::ptr::copy_nonoverlapping(digest.as_ptr(), hash, 16);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction008(
    challenge: *const u8,
    hash: *const u8,
    response: *mut u8,
) -> NTSTATUS {
    if challenge.is_null() || hash.is_null() || response.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut key = [0u8; 21];
    std::ptr::copy_nonoverlapping(hash, key.as_mut_ptr(), 16);
    let mut ch = [0u8; 8];
    std::ptr::copy_nonoverlapping(challenge, ch.as_mut_ptr(), 8);

    let r0 = des_hash(key[0..7].try_into().unwrap(), &ch);
    let r1 = des_hash(key[7..14].try_into().unwrap(), &ch);
    let r2 = des_hash(key[14..21].try_into().unwrap(), &ch);
    std::ptr::copy_nonoverlapping(r0.as_ptr(), response, 8);
    std::ptr::copy_nonoverlapping(r1.as_ptr(), response.add(8), 8);
    std::ptr::copy_nonoverlapping(r2.as_ptr(), response.add(16), 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction009(
    challenge: *const u8,
    hash: *const u8,
    response: *mut u8,
) -> NTSTATUS {
    SystemFunction008(challenge, hash, response)
}

pub unsafe extern "win64" fn SystemFunction010(
    _unknown: *mut c_void,
    data: *const u8,
    hash: *mut u8,
) -> NTSTATUS {
    if data.is_null() || hash.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let slice = std::slice::from_raw_parts(data, 16);
    let digest = Digest::Md4.hash(slice);
    std::ptr::copy_nonoverlapping(digest.as_ptr(), hash, 16);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction011(
    unknown: *mut c_void,
    data: *const u8,
    hash: *mut u8,
) -> NTSTATUS {
    SystemFunction010(unknown, data, hash)
}

pub unsafe extern "win64" fn SystemFunction012(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    if inp.is_null() || key.is_null() || out.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut d = [0u8; 16];
    let mut k = [0u8; 14];
    std::ptr::copy_nonoverlapping(inp, d.as_mut_ptr(), 16);
    std::ptr::copy_nonoverlapping(key, k.as_mut_ptr(), 14);
    let o0 = des_hash(k[0..7].try_into().unwrap(), d[0..8].try_into().unwrap());
    let o1 = des_hash(k[7..14].try_into().unwrap(), d[8..16].try_into().unwrap());
    std::ptr::copy_nonoverlapping(o0.as_ptr(), out, 8);
    std::ptr::copy_nonoverlapping(o1.as_ptr(), out.add(8), 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction013(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    if inp.is_null() || key.is_null() || out.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut d = [0u8; 16];
    let mut k = [0u8; 14];
    std::ptr::copy_nonoverlapping(inp, d.as_mut_ptr(), 16);
    std::ptr::copy_nonoverlapping(key, k.as_mut_ptr(), 14);
    let o0 = des_unhash(k[0..7].try_into().unwrap(), d[0..8].try_into().unwrap());
    let o1 = des_unhash(k[7..14].try_into().unwrap(), d[8..16].try_into().unwrap());
    std::ptr::copy_nonoverlapping(o0.as_ptr(), out, 8);
    std::ptr::copy_nonoverlapping(o1.as_ptr(), out.add(8), 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction014(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction012(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction015(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction013(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction016(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction012(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction017(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction013(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction018(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction012(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction019(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction013(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction020(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction012(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction021(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction013(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction022(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction012(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction023(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction013(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction024(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    if inp.is_null() || key.is_null() || out.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut k4 = [0u8; 4];
    std::ptr::copy_nonoverlapping(key, k4.as_mut_ptr(), 4);
    let mut deskey = [0u8; 16];
    for chunk in deskey.chunks_exact_mut(4) {
        chunk.copy_from_slice(&k4);
    }
    let mut d = [0u8; 16];
    std::ptr::copy_nonoverlapping(inp, d.as_mut_ptr(), 16);
    let o0 = des_hash(deskey[0..7].try_into().unwrap(), d[0..8].try_into().unwrap());
    let o1 = des_hash(deskey[7..14].try_into().unwrap(), d[8..16].try_into().unwrap());
    std::ptr::copy_nonoverlapping(o0.as_ptr(), out, 8);
    std::ptr::copy_nonoverlapping(o1.as_ptr(), out.add(8), 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction025(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    if inp.is_null() || key.is_null() || out.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    let mut k4 = [0u8; 4];
    std::ptr::copy_nonoverlapping(key, k4.as_mut_ptr(), 4);
    let mut deskey = [0u8; 16];
    for chunk in deskey.chunks_exact_mut(4) {
        chunk.copy_from_slice(&k4);
    }
    let mut d = [0u8; 16];
    std::ptr::copy_nonoverlapping(inp, d.as_mut_ptr(), 16);
    let o0 = des_unhash(deskey[0..7].try_into().unwrap(), d[0..8].try_into().unwrap());
    let o1 = des_unhash(deskey[7..14].try_into().unwrap(), d[8..16].try_into().unwrap());
    std::ptr::copy_nonoverlapping(o0.as_ptr(), out, 8);
    std::ptr::copy_nonoverlapping(o1.as_ptr(), out.add(8), 8);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction026(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction024(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction027(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    SystemFunction025(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction028(
    _ctx: *mut c_void,
    _session_key: *mut c_void,
) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SystemFunction029(
    _ctx: *mut c_void,
    _session_key: *mut c_void,
) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SystemFunction030(b1: *const u8, b2: *const u8) -> BOOL {
    if b1.is_null() || b2.is_null() {
        return FALSE;
    }
    let s1 = std::slice::from_raw_parts(b1, 16);
    let s2 = std::slice::from_raw_parts(b2, 16);
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= s1[i] ^ s2[i];
    }
    if diff == 0 { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn SystemFunction031(b1: *const u8, b2: *const u8) -> BOOL {
    SystemFunction030(b1, b2)
}

pub unsafe extern "win64" fn SystemFunction032(
    data: *mut Ustring,
    key: *const Ustring,
) -> NTSTATUS {
    if data.is_null() || key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let d = std::ptr::read_unaligned(data);
    let k = std::ptr::read_unaligned(key);
    if k.length == 0 || k.buffer.is_null() {
        return STATUS_INVALID_PARAMETER_2;
    }
    if d.length == 0 {
        return STATUS_SUCCESS;
    }
    if d.buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let key_slice = std::slice::from_raw_parts(k.buffer, k.length as usize);
    let mut rc4 = Rc4State::new(key_slice);
    let data_slice = std::slice::from_raw_parts(d.buffer, d.length as usize);
    let processed = rc4.apply(data_slice);
    std::ptr::copy_nonoverlapping(processed.as_ptr(), d.buffer, processed.len());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SystemFunction033(
    data: *mut Ustring,
    key: *const Ustring,
) -> NTSTATUS {
    // RC4 is involutive (encryption == decryption).
    SystemFunction032(data, key)
}

pub unsafe extern "win64" fn SystemFunction034(_a: *mut c_void, _b: *mut c_void) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SystemFunction035(file: *const u8) -> BOOL {
    if !matches!(
        crate::kernel32::memory::read_terminated_bytes::<1>(file as usize, 4096),
        Ok(name) if !name.is_empty()
    ) {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // An ordinary Authenticode result does not establish CSP trust.
    log::warn!("SystemFunction035: no CSP file-signature policy, refusing verification");
    crate::teb::set_last_error(crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

/// `RtlGenRandom` (`SystemFunction036`): cryptographically secure random bytes.
pub unsafe extern "win64" fn SystemFunction036(buffer: *mut c_void, len: u32) -> u8 {
    if len == 0 {
        return 1;
    }
    if buffer.is_null() {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if crate::det_entropy::fill(buffer as *mut u8, len as usize) {
        return 1;
    }
    libc::arc4random_buf(buffer, len as usize);
    1
}

/// `RtlEncryptMemory` (`SystemFunction040`).
pub unsafe extern "win64" fn SystemFunction040(
    memory: *mut c_void,
    length: u32,
    flags: u32,
) -> NTSTATUS {
    rtl_crypt_memory(KCC_ENCRYPT, memory, length, flags)
}

/// `RtlDecryptMemory` (`SystemFunction041`).
pub unsafe extern "win64" fn SystemFunction041(
    memory: *mut c_void,
    length: u32,
    flags: u32,
) -> NTSTATUS {
    rtl_crypt_memory(KCC_DECRYPT, memory, length, flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_single_block_roundtrip_and_lm_vectors() {
        unsafe {
            let key = *b"1234567";
            let plain = *b"ABCDEFGH";
            let mut enc = [0u8; 8];
            let mut dec = [0u8; 8];
            assert_eq!(SystemFunction001(plain.as_ptr(), key.as_ptr(), enc.as_mut_ptr()), STATUS_SUCCESS);
            assert_ne!(enc, plain);
            assert_eq!(SystemFunction002(enc.as_ptr(), key.as_ptr(), dec.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(dec, plain);

            // Standard LM hash test vector: "PASSWORD" -> E52CAC67419A9A224A3B108F3FA6CB6D
            let mut lm = [0u8; 16];
            assert_eq!(SystemFunction006(b"PASSWORD\0".as_ptr(), lm.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(
                lm,
                [
                    0xE5, 0x2C, 0xAC, 0x67, 0x41, 0x9A, 0x9A, 0x22,
                    0x4A, 0x3B, 0x10, 0x8F, 0x3F, 0xA6, 0xCB, 0x6D
                ]
            );

            // Empty password LM hash -> AAD3B435B51404EEAAD3B435B51404EE
            let mut empty_lm = [0u8; 16];
            assert_eq!(SystemFunction006(b"\0".as_ptr(), empty_lm.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(
                empty_lm,
                [
                    0xAA, 0xD3, 0xB4, 0x35, 0xB5, 0x14, 0x04, 0xEE,
                    0xAA, 0xD3, 0xB4, 0x35, 0xB5, 0x14, 0x04, 0xEE
                ]
            );
        }
    }

    #[test]
    fn des_ecb_ustring_roundtrip_and_zero_length() {
        unsafe {
            let mut key_bytes = *b"secretK";
            let key_u = Ustring { length: 7, maximum_length: 7, buffer: key_bytes.as_mut_ptr() };

            // Non-empty non-block-aligned payload
            let mut plain = *b"Hello DES ECB!";
            let in_u = Ustring {
                length: plain.len() as u32,
                maximum_length: plain.len() as u32,
                buffer: plain.as_mut_ptr(),
            };
            let mut ct = [0u8; 32];
            let mut out_u = Ustring { length: 0, maximum_length: ct.len() as u32, buffer: ct.as_mut_ptr() };
            assert_eq!(SystemFunction004(&in_u, &key_u, &mut out_u), STATUS_SUCCESS);
            assert_eq!(out_u.length, 24);

            let mut pt = [0u8; 32];
            let mut dec_u = Ustring { length: 0, maximum_length: pt.len() as u32, buffer: pt.as_mut_ptr() };
            assert_eq!(SystemFunction005(&out_u, &key_u, &mut dec_u), STATUS_SUCCESS);
            assert_eq!(dec_u.length as usize, plain.len());
            assert_eq!(&pt[..dec_u.length as usize], &plain[..]);

            // Zero-length payload must not underflow
            let empty_in = Ustring { length: 0, maximum_length: 0, buffer: std::ptr::null_mut() };
            let mut ct0 = [0u8; 16];
            let mut out0 = Ustring { length: 0, maximum_length: 16, buffer: ct0.as_mut_ptr() };
            assert_eq!(SystemFunction004(&empty_in, &key_u, &mut out0), STATUS_SUCCESS);
            assert_eq!(out0.length, 8);
            let mut dec0 = Ustring { length: 99, maximum_length: 0, buffer: std::ptr::null_mut() };
            assert_eq!(SystemFunction005(&out0, &key_u, &mut dec0), STATUS_SUCCESS);
            assert_eq!(dec0.length, 0);
        }
    }

    #[test]
    fn nt_hash_md4_and_double_block_des_and_rc4() {
        unsafe {
            // MD4(UTF-16LE("Password")) == A4F49C406510BDCAB6824EE7C30FD852
            let w: Vec<u16> = "Password".encode_utf16().collect();
            let us = UnicodeString {
                length: (w.len() * 2) as u16,
                maximum_length: (w.len() * 2) as u16,
                _pad: 0,
                buffer: w.as_ptr(),
            };
            let mut nt = [0u8; 16];
            assert_eq!(SystemFunction007(&us, nt.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(
                nt,
                [
                    0xA4, 0xF4, 0x9C, 0x40, 0x65, 0x10, 0xBD, 0xCA,
                    0xB6, 0x82, 0x4E, 0xE7, 0xC3, 0x0F, 0xD8, 0x52
                ]
            );

            // SystemFunction012 / 013 roundtrip + SystemFunction030 compare
            let key14 = *b"0123456789abcd";
            let blk16 = *b"0123456789ABCDEF";
            let mut enc16 = [0u8; 16];
            let mut dec16 = [0u8; 16];
            assert_eq!(SystemFunction012(blk16.as_ptr(), key14.as_ptr(), enc16.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(SystemFunction030(blk16.as_ptr(), enc16.as_ptr()), FALSE);
            assert_eq!(SystemFunction013(enc16.as_ptr(), key14.as_ptr(), dec16.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(SystemFunction030(blk16.as_ptr(), dec16.as_ptr()), TRUE);

            // RC4 RFC test vector: key="Key", plaintext="Plaintext"
            let mut rc4_key = *b"Key";
            let mut rc4_data = *b"Plaintext";
            let k_u = Ustring { length: 3, maximum_length: 3, buffer: rc4_key.as_mut_ptr() };
            let mut d_u = Ustring { length: 9, maximum_length: 9, buffer: rc4_data.as_mut_ptr() };
            assert_eq!(SystemFunction032(&mut d_u, &k_u), STATUS_SUCCESS);
            assert_eq!(rc4_data, [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
            assert_eq!(SystemFunction033(&mut d_u, &k_u), STATUS_SUCCESS);
            assert_eq!(&rc4_data, b"Plaintext");
        }
    }

    #[test]
    fn rtl_gen_random_and_encrypt_decrypt_memory() {
        unsafe {
            let mut rnd = [0u8; 32];
            assert_eq!(SystemFunction036(rnd.as_mut_ptr() as *mut c_void, 32), 1);
            assert!(rnd.iter().any(|&b| b != 0));
            assert_eq!(SystemFunction036(std::ptr::null_mut(), 16), 0);

            // RtlEncryptMemory / RtlDecryptMemory with 8-byte block size
            for flags in [
                RTL_ENCRYPT_OPTION_SAME_PROCESS,
                RTL_ENCRYPT_OPTION_CROSS_PROCESS,
                RTL_ENCRYPT_OPTION_SAME_LOGON,
            ] {
                let orig = *b"SecretPassword1234567890";
                let mut buf = orig;
                assert_eq!(
                    SystemFunction040(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, flags),
                    STATUS_SUCCESS
                );
                assert_ne!(buf, orig);
                assert_eq!(
                    SystemFunction041(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, flags),
                    STATUS_SUCCESS
                );
                assert_eq!(buf, orig);
            }

            // Misaligned length fails with STATUS_INVALID_PARAMETER
            let mut bad = [0u8; 10];
            assert_eq!(
                SystemFunction040(bad.as_mut_ptr() as *mut c_void, 10, 0),
                STATUS_INVALID_PARAMETER
            );
            // Invalid flags fails
            let mut ok8 = [0u8; 8];
            assert_eq!(
                SystemFunction040(ok8.as_mut_ptr() as *mut c_void, 8, 99),
                STATUS_INVALID_PARAMETER
            );

            // SystemFunction004 rejects overflowing inp.length cleanly
            let mut dummy_in = [0u8; 8];
            let mut dummy_key = *b"1234567";
            let mut dummy_out = [0u8; 16];
            let inp_u = Ustring { length: u32::MAX, maximum_length: u32::MAX, buffer: dummy_in.as_mut_ptr() };
            let key_u = Ustring { length: 7, maximum_length: 7, buffer: dummy_key.as_mut_ptr() };
            let mut out_u = Ustring { length: 0, maximum_length: 16, buffer: dummy_out.as_mut_ptr() };
            assert_eq!(SystemFunction004(&inp_u, &key_u, &mut out_u), STATUS_BUFFER_TOO_SMALL);
        }
    }

    #[test]
    fn system_function_035_validates_path_and_fails_closed() {
        unsafe {
            assert_eq!(SystemFunction035(std::ptr::null()), FALSE);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(SystemFunction035(b"\0".as_ptr()), FALSE);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_INVALID_PARAMETER
            );
            let unterminated = [b'a'; 4096];
            assert_eq!(SystemFunction035(unterminated.as_ptr()), FALSE);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(SystemFunction035(b"unverified.dll\0".as_ptr()), FALSE);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_CALL_NOT_IMPLEMENTED
            );
        }
    }
}
