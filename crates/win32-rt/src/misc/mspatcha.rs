//! `mspatcha.dll` — Windows PatchAPI (PA19 + LZXD patch decoder & signatures).
//!
//! Ported from Wine 11.23 `dlls/mspatcha/` (LGPL-2.1-or-later).
//!
//! Implements all 16 PatchAPI exports (`ApplyPatchToFile*`, `TestApplyPatchToFile*`,
//! `GetFilePatchSignature*`, `NormalizeFileForPatchSignature`) with a complete
//! pure-Rust PA19 container parser, LZXD stream decompressor (verbatim, aligned,
//! uncompressed blocks + E8 call-target reverse transform), ignore/retain range
//! processing, and IEEE CRC32 patch signature calculation.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr;

use crate::types::{BOOL, FILETIME, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, ULONG};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Structs (patchapi.h)
// ---------------------------------------------------------------------------

pub const PA19_FILE_MAGIC: u32 = 0x3931_4150; // "PA19"

const PATCH_OPTION_USE_LZX_A: u32 = 0x0000_0001;
const PATCH_OPTION_USE_LZX_B: u32 = 0x0000_0002;
const PATCH_OPTION_USE_LZX_LARGE: u32 = 0x0000_0004;
const PATCH_OPTION_NO_BINDFIX: u32 = 0x0001_0000;
const PATCH_OPTION_NO_LOCKFIX: u32 = 0x0002_0000;
const PATCH_OPTION_NO_REBASE: u32 = 0x0004_0000;
const PATCH_OPTION_FAIL_IF_SAME_FILE: u32 = 0x0008_0000;
const PATCH_OPTION_FAIL_IF_BIGGER: u32 = 0x0010_0000;
const PATCH_OPTION_NO_CHECKSUM: u32 = 0x0020_0000;
const PATCH_OPTION_NO_RESTIMEFIX: u32 = 0x0040_0000;
const PATCH_OPTION_NO_TIMESTAMP: u32 = 0x0080_0000;
const PATCH_OPTION_EXTRA_FLAGS: u32 = 0x8000_0000;

const PATCH_OPTION_SUPPORTED_FLAGS: u32 = PATCH_OPTION_USE_LZX_A
    | PATCH_OPTION_USE_LZX_B
    | PATCH_OPTION_USE_LZX_LARGE
    | PATCH_OPTION_NO_BINDFIX
    | PATCH_OPTION_NO_LOCKFIX
    | PATCH_OPTION_NO_REBASE
    | PATCH_OPTION_FAIL_IF_SAME_FILE
    | PATCH_OPTION_FAIL_IF_BIGGER
    | PATCH_OPTION_NO_CHECKSUM
    | PATCH_OPTION_NO_RESTIMEFIX
    | PATCH_OPTION_NO_TIMESTAMP
    | PATCH_OPTION_EXTRA_FLAGS;

pub const APPLY_OPTION_FAIL_IF_EXACT: u32 = 0x0000_0001;
pub const APPLY_OPTION_FAIL_IF_CLOSE: u32 = 0x0000_0002;
pub const APPLY_OPTION_TEST_ONLY: u32 = 0x0000_0004;

pub const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_OUTOFMEMORY: u32 = 14;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_CANCELLED: u32 = 1223;
const ERROR_PATCH_PACKAGE_UNSUPPORTED: u32 = 1637;

pub const ERROR_PATCH_DECODE_FAILURE: u32 = 0xC00E_4101;
pub const ERROR_PATCH_CORRUPT: u32 = 0xC00E_4102;
pub const ERROR_PATCH_WRONG_FILE: u32 = 0xC00E_4104;
pub const ERROR_PATCH_NOT_NECESSARY: u32 = 0xC00E_4105;
pub const ERROR_PATCH_NOT_AVAILABLE: u32 = 0xC00E_4106;

const MAX_NORMAL_WINDOW: usize = 8 << 20;
const MAX_LARGE_WINDOW: usize = 32 << 20;

const INVALID_HANDLE_VALUE: HANDLE = (-1isize) as HANDLE;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const FILE_BEGIN: u32 = 0;
const INVALID_SET_FILE_POINTER: u32 = 0xFFFF_FFFF;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const PAGE_READWRITE: u32 = 0x04;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PATCH_IGNORE_RANGE {
    pub OffsetInOldFile: ULONG,
    pub LengthInBytes: ULONG,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PATCH_RETAIN_RANGE {
    pub OffsetInOldFile: ULONG,
    pub LengthInBytes: ULONG,
    pub OffsetInNewFile: ULONG,
}

// ---------------------------------------------------------------------------
// IEEE 802.3 CRC32 (matches Windows RtlComputeCrc32)
// ---------------------------------------------------------------------------

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            if (c & 1) != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

pub(crate) fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        c = CRC32_TABLE[((c ^ (b as u32)) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

fn crc32_update_zeros(mut crc: u32, mut len: usize) -> u32 {
    const ZEROS: [u8; 1024] = [0u8; 1024];
    while len > 0 {
        let n = len.min(ZEROS.len());
        crc = crc32_update(crc, &ZEROS[..n]);
        len -= n;
    }
    crc
}

// ---------------------------------------------------------------------------
// LZXD Decompressor (ported from Wine 11.23 dlls/mspatcha/lzxd_dec.c)
// ---------------------------------------------------------------------------

const MAX_CODE_LEN: usize = 16;
const MAX_ALIGN_CODE_LEN: usize = 7;
const PRE_LEN_BITS: u32 = 4;
const MAX_PRE_CODE_LEN: usize = (1 << PRE_LEN_BITS) - 1;
const MAIN_TABLE_SIZE: usize = 1 << MAX_CODE_LEN;
const ALIGN_TABLE_SIZE: usize = 1 << MAX_ALIGN_CODE_LEN;
const HUFF_ERROR: u16 = 0xFFFF;
const REP_COUNT: usize = 3;
const MAX_POS_SLOTS: usize = 290;
const ALIGN_CODE_COUNT: usize = 8;
const PRE_LEN_CODE_COUNT: usize = 20;
const MAX_MAIN_CODES: usize = 256 + 8 * MAX_POS_SLOTS;
const LEN_CODE_COUNT: usize = 249;
const MAX_CHUNK_UNCOMPRESSED_SIZE: usize = 0x8000;
const E8_TRANSFORM_LIMIT_BITS: usize = 30;
const E8_TRANSFORM_DEAD_ZONE: usize = 10;

struct LongMatch {
    code_len: u32,
    extra_bits: u32,
    base: usize,
}

const LONG_MATCH_TABLE: [LongMatch; 8] = [
    LongMatch { code_len: 1, extra_bits: 8, base: 0x101 },
    LongMatch { code_len: 1, extra_bits: 8, base: 0x101 },
    LongMatch { code_len: 1, extra_bits: 8, base: 0x101 },
    LongMatch { code_len: 1, extra_bits: 8, base: 0x101 },
    LongMatch { code_len: 2, extra_bits: 10, base: 0x201 },
    LongMatch { code_len: 2, extra_bits: 10, base: 0x201 },
    LongMatch { code_len: 3, extra_bits: 12, base: 0x601 },
    LongMatch { code_len: 3, extra_bits: 15, base: 0x101 },
];

struct LzxdDec<'a> {
    stream: &'a [u8],
    src_pos: usize,
    chunk_end: usize,
    uncomp_chunk_end: usize,
    bits: u32,
    bit_pos: u32,
    tail_bits: u32,
    reps: [usize; REP_COUNT],
    dist_slot_count: usize,
    align_lengths: [u8; ALIGN_CODE_COUNT],
    main_lengths: Vec<u8>,
    len_lengths: [u8; LEN_CODE_COUNT],
    align_table: [u16; ALIGN_TABLE_SIZE],
    main_table: Vec<u16>,
    len_table: Vec<u16>,
}

impl<'a> LzxdDec<'a> {
    fn new(stream: &'a [u8], predef_size: usize, output_size: usize, large_window: bool) -> Self {
        let max_window = if large_window { MAX_LARGE_WINDOW } else { MAX_NORMAL_WINDOW };
        let mut window: usize = 1 << 17;
        let total = ((predef_size + 0x7FFF) & !0x7FFF) + output_size;
        let mut dist_slot_count = 34usize;
        while window < total && window < (1 << 19) {
            dist_slot_count += 2;
            window <<= 1;
        }
        let mut delta = 4usize;
        while window < total && window < max_window {
            dist_slot_count += delta;
            delta <<= 1;
            window <<= 1;
        }
        Self {
            stream,
            src_pos: 0,
            chunk_end: 0,
            uncomp_chunk_end: 0,
            bits: 0,
            bit_pos: 0,
            tail_bits: 0,
            reps: [1, 1, 1],
            dist_slot_count: dist_slot_count.min(MAX_POS_SLOTS),
            align_lengths: [0; ALIGN_CODE_COUNT],
            main_lengths: vec![0u8; MAX_MAIN_CODES],
            len_lengths: [0; LEN_CODE_COUNT],
            align_table: [HUFF_ERROR; ALIGN_TABLE_SIZE],
            main_table: vec![HUFF_ERROR; MAIN_TABLE_SIZE],
            len_table: vec![HUFF_ERROR; MAIN_TABLE_SIZE],
        }
    }

    #[inline]
    fn read_u16(&mut self) -> u16 {
        let lo = self.stream[self.src_pos] as u16;
        let hi = self.stream[self.src_pos + 1] as u16;
        self.src_pos += 2;
        lo | (hi << 8)
    }

    fn init_chunk(&mut self, index: usize, buf_limit: usize) -> Result<(), ()> {
        if self.src_pos + 2 > self.stream.len() {
            return Err(());
        }
        if self.bit_pos < self.tail_bits {
            return Err(());
        }
        let chunk_size = self.read_u16() as usize;
        let end = self.src_pos.checked_add(chunk_size).ok_or(())?;
        if end > self.stream.len() {
            return Err(());
        }
        self.chunk_end = end;
        self.bit_pos = 0;
        self.tail_bits = 0;
        self.uncomp_chunk_end = buf_limit.min(index.saturating_add(MAX_CHUNK_UNCOMPRESSED_SIZE));
        Ok(())
    }

    #[inline]
    fn prime_bits(&mut self) {
        while self.bit_pos < 17 {
            if self.src_pos + 2 <= self.chunk_end {
                let w = self.read_u16() as u32;
                self.bits = (self.bits << 16) | w;
            } else {
                self.bits = (self.bits << 16) | 0xFFFF;
                self.tail_bits += 16;
            }
            self.bit_pos += 16;
        }
    }

    #[inline]
    fn read_bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.bit_pos -= n;
        let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
        let val = (self.bits >> self.bit_pos) & mask;
        self.prime_bits();
        val
    }

    #[inline]
    fn peek_bits(&self, n: u32) -> u32 {
        let mask = (1u32 << n) - 1;
        (self.bits >> (self.bit_pos - n)) & mask
    }

    #[inline]
    fn advance_bits(&mut self, len: u32) {
        self.bit_pos -= len;
        self.prime_bits();
    }

    fn align_16_or_maybe_advance(&mut self) {
        self.bit_pos &= 0x30;
        if self.bit_pos == 0x20 && (self.bits >> 16) == 0 {
            self.bit_pos = 0x10;
        }
    }

    fn read_u32_aligned(&mut self) -> u32 {
        let mut u = 0u32;
        let mut n = 0u32;
        while self.bit_pos >= 16 {
            self.bit_pos -= 16;
            u |= ((self.bits >> self.bit_pos) & 0xFFFF) << n;
            n += 16;
        }
        while n < 32 && self.src_pos + 2 <= self.chunk_end {
            u |= (self.read_u16() as u32) << n;
            n += 16;
        }
        u
    }

    fn prime_next_chunk(&mut self, index: usize, buf_limit: usize) -> Result<(), ()> {
        if self.src_pos < self.chunk_end {
            return Err(());
        }
        self.init_chunk(index, buf_limit)?;
        self.prime_bits();
        Ok(())
    }

    fn make_huffman_codes(codes: &mut [u32], lengths: &[u8]) -> Result<(), ()> {
        let mut len_count = [0u32; MAX_CODE_LEN + 1];
        let mut next_code = [0u32; MAX_CODE_LEN + 1];
        for &l in lengths {
            if (l as usize) > MAX_CODE_LEN {
                return Err(());
            }
            len_count[l as usize] += 1;
        }
        len_count[0] = 0;
        let mut code = 0u32;
        for i in 1..=MAX_CODE_LEN {
            code = (code + len_count[i - 1]) << 1;
            next_code[i] = code;
        }
        for (i, &l) in lengths.iter().enumerate() {
            let len = l as usize;
            if len > 0 {
                if next_code[len] >= (1u32 << len) {
                    return Err(());
                }
                codes[i] = next_code[len];
                next_code[len] += 1;
            }
        }
        Ok(())
    }

    fn make_decode_table(table: &mut [u16], codes: &[u32], lengths: &[u8], max_len: usize) {
        let table_size = 1usize << max_len;
        table[..table_size].fill(HUFF_ERROR);
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let diff = max_len - (l as usize);
                let start = (codes[sym] as usize) << diff;
                let end = start + (1usize << diff);
                if end <= table_size {
                    table[start..end].fill(sym as u16);
                }
            }
        }
    }

    fn decode_lengths(&mut self, target_main: bool, start: usize, end: usize) -> Result<(), ()> {
        let mut pre_lens = [0u8; PRE_LEN_CODE_COUNT];
        let mut codes = [0u32; PRE_LEN_CODE_COUNT];
        for p in &mut pre_lens {
            *p = self.read_bits(PRE_LEN_BITS) as u8;
        }
        Self::make_huffman_codes(&mut codes, &pre_lens)?;
        Self::make_decode_table(&mut self.main_table, &codes, &pre_lens, MAX_PRE_CODE_LEN);

        let mut index = start;
        let mut repeats = 1usize;
        while index < end {
            let bits = self.peek_bits(MAX_PRE_CODE_LEN as u32) as usize;
            let sym = self.main_table[bits];
            if sym == HUFF_ERROR {
                return Err(());
            }
            self.advance_bits(pre_lens[sym as usize] as u32);
            if sym < 17 {
                let prev = if target_main {
                    self.main_lengths[index]
                } else {
                    self.len_lengths[index]
                };
                let val = (((prev as u16) + 17 - sym) % 17) as u8;
                while repeats > 0 && index < end {
                    if target_main {
                        self.main_lengths[index] = val;
                    } else {
                        self.len_lengths[index] = val;
                    }
                    index += 1;
                    repeats -= 1;
                }
                repeats = 1;
            } else if sym < 19 {
                let extra = (sym - 13) as u32;
                let mut zeros = (self.read_bits(extra) as usize) + (1usize << extra) - 12;
                while zeros > 0 && index < end {
                    if target_main {
                        self.main_lengths[index] = 0;
                    } else {
                        self.len_lengths[index] = 0;
                    }
                    index += 1;
                    zeros -= 1;
                }
            } else {
                repeats = 4 + (self.read_bits(1) as usize);
            }
        }
        Ok(())
    }

    fn decode_dist_verbatim(&mut self, dist_slot: usize) -> usize {
        let (dist, footer_bits) = if dist_slot < 38 {
            let fb = (dist_slot >> 1) - 1;
            ((2 + (dist_slot & 1)) << fb, fb as u32)
        } else {
            ((1usize << 19) + (1usize << 17) * (dist_slot - 38), 17u32)
        };
        dist + (self.read_bits(footer_bits) as usize)
    }

    fn decode_dist_aligned(&mut self, dist_slot: usize) -> Result<usize, ()> {
        let (mut dist, mut footer_bits) = if dist_slot < 38 {
            let fb = (dist_slot >> 1) - 1;
            ((2 + (dist_slot & 1)) << fb, fb as u32)
        } else {
            ((1usize << 19) + (1usize << 17) * (dist_slot - 38), 17u32)
        };
        if footer_bits >= 3 {
            footer_bits -= 3;
            if footer_bits > 0 {
                dist += (self.read_bits(footer_bits) as usize) << 3;
            }
            let bits = self.peek_bits(MAX_ALIGN_CODE_LEN as u32) as usize;
            let sym = self.align_table[bits];
            if sym == HUFF_ERROR {
                return Err(());
            }
            self.advance_bits(self.align_lengths[sym as usize] as u32);
            dist += sym as usize;
        } else {
            dist += self.read_bits(footer_bits) as usize;
        }
        Ok(dist)
    }

    fn copy_uncompressed(&mut self, base: &mut [u8], index: &mut usize, block_size: usize) -> Result<(), ()> {
        let buf_limit = base.len();
        let end = index.checked_add(block_size).ok_or(())?;
        if end > buf_limit {
            return Err(());
        }
        let realign = self.src_pos & 1;
        let mut idx = *index;
        while self.src_pos < self.stream.len() {
            let to_copy = (end - idx)
                .min(self.uncomp_chunk_end.saturating_sub(idx))
                .min(self.stream.len() - self.src_pos);
            base[idx..idx + to_copy].copy_from_slice(&self.stream[self.src_pos..self.src_pos + to_copy]);
            idx += to_copy;
            self.src_pos += to_copy;
            if idx == end {
                self.src_pos = (self.src_pos + ((self.src_pos & 1) ^ realign)).min(self.stream.len());
                self.prime_bits();
                break;
            }
            self.init_chunk(idx, buf_limit)?;
        }
        if idx != end {
            return Err(());
        }
        *index = idx;
        Ok(())
    }

    fn decode_block(&mut self, base: &mut [u8], index: &mut usize) -> Result<(), ()> {
        let buf_limit = base.len();
        if *index >= self.uncomp_chunk_end {
            self.prime_next_chunk(*index, buf_limit)?;
        }
        let block_type = self.read_bits(3);
        if block_type == 0 || block_type > 3 {
            return Err(());
        }
        let b0 = self.read_bits(8);
        let b1 = self.read_bits(8);
        let b2 = self.read_bits(8);
        let block_size = ((b0 << 16) | (b1 << 8) | b2) as usize;

        if block_type == 3 {
            self.align_16_or_maybe_advance();
            for i in 0..REP_COUNT {
                let v = self.read_u32_aligned() as usize;
                if v == 0 {
                    return Err(());
                }
                self.reps[i] = v;
            }
            return self.copy_uncompressed(base, index, block_size);
        }

        if block_type == 2 {
            for i in 0..ALIGN_CODE_COUNT {
                self.align_lengths[i] = self.read_bits(3) as u8;
            }
        }

        let main_code_count = 256 + 8 * self.dist_slot_count;
        self.decode_lengths(true, 0, 256)?;
        self.decode_lengths(true, 256, main_code_count)?;
        self.decode_lengths(false, 0, LEN_CODE_COUNT)?;

        let mut codes = vec![0u32; MAX_MAIN_CODES];
        if block_type == 2 {
            Self::make_huffman_codes(&mut codes[..ALIGN_CODE_COUNT], &self.align_lengths)?;
            Self::make_decode_table(&mut self.align_table, &codes[..ALIGN_CODE_COUNT], &self.align_lengths, MAX_ALIGN_CODE_LEN);
        }
        Self::make_huffman_codes(&mut codes[..main_code_count], &self.main_lengths[..main_code_count])?;
        Self::make_decode_table(&mut self.main_table, &codes[..main_code_count], &self.main_lengths[..main_code_count], MAX_CODE_LEN);

        Self::make_huffman_codes(&mut codes[..LEN_CODE_COUNT], &self.len_lengths)?;
        Self::make_decode_table(&mut self.len_table, &codes[..LEN_CODE_COUNT], &self.len_lengths, MAX_CODE_LEN);

        let block_limit = buf_limit.min(index.saturating_add(block_size));
        let mut idx = *index;
        while idx < block_limit {
            if idx >= self.uncomp_chunk_end {
                self.prime_next_chunk(idx, buf_limit)?;
            }
            let bits = self.peek_bits(MAX_CODE_LEN as u32) as usize;
            let sym = self.main_table[bits];
            if sym == HUFF_ERROR {
                return Err(());
            }
            self.advance_bits(self.main_lengths[sym as usize] as u32);
            if sym < 256 {
                base[idx] = sym as u8;
                idx += 1;
            } else {
                let ms = (sym - 256) as usize;
                let mut length = (ms & 7) + 2;
                let dist_slot = ms >> 3;
                if length == 9 {
                    let lbits = self.peek_bits(MAX_CODE_LEN as u32) as usize;
                    let lsym = self.len_table[lbits];
                    if lsym == HUFF_ERROR {
                        return Err(());
                    }
                    self.advance_bits(self.len_lengths[lsym as usize] as u32);
                    length += lsym as usize;
                }
                let mut dist = if dist_slot > 3 {
                    if block_type == 2 {
                        self.decode_dist_aligned(dist_slot)?
                    } else {
                        self.decode_dist_verbatim(dist_slot)
                    }
                } else {
                    dist_slot
                };
                if length == 257 {
                    let lmbits = self.peek_bits(3) as usize;
                    let lm = &LONG_MATCH_TABLE[lmbits];
                    self.advance_bits(lm.code_len);
                    length = lm.base + (self.read_bits(lm.extra_bits) as usize);
                }
                if dist < 3 {
                    let rep = dist;
                    dist = self.reps[rep];
                    self.reps[rep] = self.reps[0];
                } else {
                    dist -= REP_COUNT - 1;
                    self.reps[2] = self.reps[1];
                    self.reps[1] = self.reps[0];
                }
                self.reps[0] = dist;

                while dist > idx && length > 0 && idx < block_limit {
                    base[idx] = 0;
                    idx += 1;
                    length -= 1;
                }
                let end = (idx + length).min(block_limit);
                while idx < end {
                    base[idx] = base[idx - dist];
                    idx += 1;
                }
            }
        }
        if self.bit_pos < self.tail_bits {
            return Err(());
        }
        *index = idx;
        Ok(())
    }
}

fn reverse_e8_transform(buf: &mut [u8], e8_file_size: i64) {
    let limit = buf.len().min(1usize << E8_TRANSFORM_LIMIT_BITS);
    let mut i = 0usize;
    while i < limit {
        let end = (i + MAX_CHUNK_UNCOMPRESSED_SIZE)
            .min(limit)
            .saturating_sub(E8_TRANSFORM_DEAD_ZONE);
        let next = i + MAX_CHUNK_UNCOMPRESSED_SIZE;
        while i < end {
            if buf[i] == 0xE8 {
                let raw = i32::from_le_bytes([buf[i + 1], buf[i + 2], buf[i + 3], buf[i + 4]]) as i64;
                let pos = i as i64;
                if raw >= -pos && raw < e8_file_size {
                    let delta = if raw >= 0 { raw - pos } else { raw + e8_file_size } as i32;
                    let bytes = delta.to_le_bytes();
                    buf[i + 1..i + 5].copy_from_slice(&bytes);
                }
                i += 4;
            }
            i += 1;
        }
        i = next;
    }
}

unsafe fn invoke_progress(progress_fn: *mut c_void, progress_ctx: *mut c_void, current: u32, max: u32) -> bool {
    if progress_fn.is_null() {
        return true;
    }
    crate::call_guest8(
        progress_fn as usize,
        progress_ctx as u64,
        current as u64,
        max as u64,
        0,
        0,
        0,
        0,
        0,
    ) != 0
}

unsafe fn decode_lzxd_stream(
    src: &[u8],
    dst: &mut [u8],
    predef_size: usize,
    output_size: usize,
    large_window: bool,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
) -> u32 {
    if src.is_empty() {
        return if output_size == 0 { ERROR_SUCCESS } else { ERROR_PATCH_CORRUPT };
    }
    if !invoke_progress(progress_fn, progress_ctx, 0, output_size as u32) {
        return ERROR_CANCELLED;
    }
    let mut dec = LzxdDec::new(src, predef_size, output_size, large_window);
    let buf_size = predef_size + output_size;
    if dec.init_chunk(predef_size, buf_size).is_err() {
        return ERROR_PATCH_DECODE_FAILURE;
    }
    dec.prime_bits();
    let e8 = dec.read_bits(1);
    let e8_file_size = if e8 != 0 {
        let hi = dec.read_bits(16);
        let lo = dec.read_bits(16);
        ((hi << 16) | lo) as i32 as i64
    } else {
        0
    };
    let mut index = predef_size;
    while dec.src_pos < dec.stream.len() && index < buf_size {
        if dec.decode_block(&mut dst[..buf_size], &mut index).is_err() {
            return ERROR_PATCH_DECODE_FAILURE;
        }
        if !invoke_progress(progress_fn, progress_ctx, (index - predef_size) as u32, output_size as u32) {
            return ERROR_CANCELLED;
        }
    }
    if e8 != 0 {
        reverse_e8_transform(&mut dst[predef_size..predef_size + output_size], e8_file_size);
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// PA19 Container Parser & Applier (ported from Wine 11.23 dlls/mspatcha/pa19.c)
// ---------------------------------------------------------------------------

struct InputFileInfo {
    input_size: usize,
    crc32: u32,
    ignore_ranges: Vec<PATCH_IGNORE_RANGE>,
    retain_ranges: Vec<PATCH_RETAIN_RANGE>,
    stream_start: usize,
    stream_size: usize,
}

struct PatchHeader {
    flags: u32,
    timestamp: u32,
    patched_size: usize,
    patched_crc32: u32,
    files: Vec<InputFileInfo>,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn read_u8(&mut self) -> Result<u8, u32> {
        if self.pos >= self.buf.len() {
            return Err(ERROR_PATCH_CORRUPT);
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_u32(&mut self) -> Result<u32, u32> {
        if self.pos + 4 > self.buf.len() {
            return Err(ERROR_PATCH_CORRUPT);
        }
        let v = u32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }

    fn read_uvli(&mut self) -> Result<u64, u32> {
        if self.pos >= self.buf.len() {
            return Err(ERROR_PATCH_CORRUPT);
        }
        let avail = (self.buf.len() - self.pos).min(9);
        let slice = &self.buf[self.pos..self.pos + avail];
        let mut n = (slice[0] & 0x7F) as u64;
        let mut i = 1usize;
        while i < avail && slice[i - 1] < 0x80 {
            n += ((slice[i] & 0x7F) as u64) << (7 * i);
            i += 1;
        }
        if slice[i - 1] < 0x80 {
            return Err(ERROR_PATCH_CORRUPT);
        }
        self.pos += i;
        Ok(n)
    }

    fn read_svli(&mut self) -> Result<i64, u32> {
        if self.pos >= self.buf.len() {
            return Err(ERROR_PATCH_CORRUPT);
        }
        let avail = (self.buf.len() - self.pos).min(9);
        let slice = &self.buf[self.pos..self.pos + avail];
        let mut n = (slice[0] & 0x3F) as i64;
        let mut i = 1usize;
        while i < avail && slice[i - 1] < 0x80 {
            n += ((slice[i] & 0x7F) as i64) << (7 * i - 1);
            i += 1;
        }
        if slice[i - 1] < 0x80 {
            return Err(ERROR_PATCH_CORRUPT);
        }
        if (slice[0] & 0x40) != 0 {
            n = -n;
        }
        self.pos += i;
        Ok(n)
    }
}

fn parse_pa19_header(buf: &[u8]) -> Result<PatchHeader, u32> {
    let mut r = Reader { buf, pos: 0 };
    if r.read_u32()? != PA19_FILE_MAGIC {
        return Err(ERROR_PATCH_CORRUPT);
    }
    let flags = r.read_u32()?;
    if (flags & PATCH_OPTION_SUPPORTED_FLAGS) != flags {
        return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
    }
    if (flags & PATCH_OPTION_EXTRA_FLAGS) != 0 {
        let _ = r.read_u32()?;
    }
    let timestamp = if (flags & PATCH_OPTION_NO_TIMESTAMP) != 0 {
        r.read_u32()?
    } else {
        0
    };
    if (flags & PATCH_OPTION_NO_REBASE) == 0 {
        let _ = r.read_uvli()?;
    }
    let patched_size = r.read_uvli()? as usize;
    let patched_crc32 = r.read_u32()?;
    let input_count = r.read_u8()? as usize;
    if input_count == 0 {
        return Err(ERROR_PATCH_CORRUPT);
    }

    let mut files = Vec::with_capacity(input_count);
    for fileno in 0..input_count {
        let delta = r.read_svli()?;
        let input_size = (patched_size as i64).checked_add(delta).ok_or(ERROR_PATCH_CORRUPT)?;
        if input_size < 0 {
            return Err(ERROR_PATCH_CORRUPT);
        }
        let input_size = input_size as usize;
        let crc32 = r.read_u32()?;

        let ig_count = r.read_u8()? as usize;
        let mut ignore_ranges: Vec<PATCH_IGNORE_RANGE> = Vec::with_capacity(ig_count);
        for i in 0..ig_count {
            let mut off = r.read_svli()?;
            let len = r.read_uvli()? as usize;
            if i != 0 {
                let prev = ignore_ranges[i - 1];
                off += (prev.OffsetInOldFile as i64) + (prev.LengthInBytes as i64);
            }
            if off < 0 || (off as usize) > input_size || (off as usize).saturating_add(len) > input_size {
                return Err(ERROR_PATCH_CORRUPT);
            }
            ignore_ranges.push(PATCH_IGNORE_RANGE {
                OffsetInOldFile: off as u32,
                LengthInBytes: len as u32,
            });
        }

        let ret_count = r.read_u8()? as usize;
        let mut retain_ranges: Vec<PATCH_RETAIN_RANGE> = Vec::with_capacity(ret_count);
        for i in 0..ret_count {
            let mut off_old = r.read_svli()?;
            if i != 0 {
                let prev = retain_ranges[i - 1];
                off_old += (prev.OffsetInOldFile as i64) + (prev.LengthInBytes as i64);
            }
            let off_new = off_old + r.read_svli()?;
            let len = r.read_uvli()? as usize;
            if off_old < 0
                || off_new < 0
                || (off_old as usize).saturating_add(len) > input_size
                || (off_new as usize).saturating_add(len) > patched_size
            {
                return Err(ERROR_PATCH_CORRUPT);
            }
            let rr = PATCH_RETAIN_RANGE {
                OffsetInOldFile: off_old as u32,
                LengthInBytes: len as u32,
                OffsetInNewFile: off_new as u32,
            };
            if fileno != 0 {
                let first: &InputFileInfo = &files[0];
                if i >= first.retain_ranges.len()
                    || first.retain_ranges[i].OffsetInNewFile != rr.OffsetInNewFile
                    || first.retain_ranges[i].LengthInBytes != rr.LengthInBytes
                {
                    return Err(ERROR_PATCH_CORRUPT);
                }
            }
            retain_ranges.push(rr);
        }

        let unknown_count = r.read_uvli()?;
        if unknown_count != 0 {
            return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
        }
        let stream_size = r.read_uvli()? as usize;
        files.push(InputFileInfo {
            input_size,
            crc32,
            ignore_ranges,
            retain_ranges,
            stream_start: 0,
            stream_size,
        });
    }

    for fi in &mut files {
        fi.ignore_ranges.sort_by_key(|x| x.OffsetInOldFile);
        fi.retain_ranges.sort_by_key(|x| x.OffsetInOldFile);
        fi.stream_start = r.pos;
        r.pos = r.pos.saturating_add(fi.stream_size);
    }

    // Verify whole-patch CRC32 with 4-byte adjustment trailer (sums to 0xFFFFFFFF -> ^ 0xFFFFFFFF == 0).
    let end_with_crc = r.pos.saturating_add(4).min(buf.len());
    let check_crc = crc32_update(0, &buf[..end_with_crc]) ^ 0xFFFF_FFFF;
    if check_crc != 0 {
        return Err(ERROR_PATCH_CORRUPT);
    }

    Ok(PatchHeader {
        flags,
        timestamp,
        patched_size,
        patched_crc32,
        files,
    })
}

fn crc32_with_zeroed_ranges(data: &[u8], zero_spans: &[(usize, usize)]) -> u32 {
    let mut spans = zero_spans.to_vec();
    spans.sort_by_key(|&(s, _)| s);
    let mut crc = 0u32;
    let mut idx = 0usize;
    for (s, e) in spans {
        let start = s.max(idx).min(data.len());
        let end = e.max(start).min(data.len());
        if start > idx {
            crc = crc32_update(crc, &data[idx..start]);
        }
        if end > start {
            crc = crc32_update_zeros(crc, end - start);
        }
        idx = end;
    }
    if idx < data.len() {
        crc = crc32_update(crc, &data[idx..]);
    }
    crc
}

fn find_matching_old_file<'a>(ph: &'a PatchHeader, old_data: &[u8]) -> Option<&'a InputFileInfo> {
    for fi in &ph.files {
        if fi.input_size != old_data.len() {
            continue;
        }
        let mut spans = Vec::with_capacity(fi.ignore_ranges.len() + fi.retain_ranges.len());
        if fi.stream_size != 0 {
            for ig in &fi.ignore_ranges {
                let s = ig.OffsetInOldFile as usize;
                spans.push((s, s.saturating_add(ig.LengthInBytes as usize)));
            }
        }
        for rt in &fi.retain_ranges {
            let s = rt.OffsetInOldFile as usize;
            spans.push((s, s.saturating_add(rt.LengthInBytes as usize)));
        }
        if crc32_with_zeroed_ranges(old_data, &spans) == fi.crc32 {
            return Some(fi);
        }
    }
    None
}

fn posix_time_to_filetime(ts: u32) -> FILETIME {
    const TICKS_PER_SEC: u64 = 10_000_000;
    const SEC_TO_UNIX_EPOCH: u64 = (369 * 365 + 89) * 86_400;
    let ticks = (ts as u64 + SEC_TO_UNIX_EPOCH).saturating_mul(TICKS_PER_SEC);
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

pub(crate) unsafe fn apply_pa19_buffers(
    patch_bytes: &[u8],
    old_bytes: &[u8],
    apply_flags: u32,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
    test_header_only: bool,
) -> Result<(Vec<u8>, Option<FILETIME>, usize), u32> {
    let ph = parse_pa19_header(patch_bytes)?;
    let fi = find_matching_old_file(&ph, old_bytes).ok_or(ERROR_PATCH_WRONG_FILE)?;
    if fi.stream_size == 0 && (apply_flags & APPLY_OPTION_FAIL_IF_EXACT) != 0 {
        return Err(ERROR_PATCH_NOT_NECESSARY);
    }
    let max_win = if (ph.flags & PATCH_OPTION_USE_LZX_LARGE) != 0 {
        MAX_LARGE_WINDOW
    } else {
        MAX_NORMAL_WINDOW
    };
    if fi.stream_size != 0 && fi.input_size > max_win {
        return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
    }

    let filetime = if (ph.flags & PATCH_OPTION_NO_TIMESTAMP) != 0 {
        Some(posix_time_to_filetime(ph.timestamp))
    } else {
        None
    };

    if test_header_only {
        return Ok((Vec::new(), filetime, ph.patched_size));
    }

    let stream_end = fi.stream_start.checked_add(fi.stream_size).ok_or(ERROR_PATCH_NOT_AVAILABLE)?;
    if stream_end > patch_bytes.len() {
        return Err(ERROR_PATCH_NOT_AVAILABLE);
    }

    let mut decode_buf = vec![0u8; old_bytes.len() + ph.patched_size];
    if !old_bytes.is_empty() {
        decode_buf[..old_bytes.len()].copy_from_slice(old_bytes);
    }
    for ig in &fi.ignore_ranges {
        let s = ig.OffsetInOldFile as usize;
        let e = s + (ig.LengthInBytes as usize);
        decode_buf[s..e].fill(0);
    }
    for rt in &fi.retain_ranges {
        let s = rt.OffsetInOldFile as usize;
        let e = s + (rt.LengthInBytes as usize);
        decode_buf[s..e].fill(0);
    }

    if fi.stream_size != 0 {
        let err = decode_lzxd_stream(
            &patch_bytes[fi.stream_start..stream_end],
            &mut decode_buf,
            old_bytes.len(),
            ph.patched_size,
            (ph.flags & PATCH_OPTION_USE_LZX_LARGE) != 0,
            progress_fn,
            progress_ctx,
        );
        if err != ERROR_SUCCESS {
            return Err(err);
        }
    } else if fi.input_size == ph.patched_size {
        decode_buf.copy_within(0..ph.patched_size, old_bytes.len());
    } else {
        return Err(ERROR_PATCH_CORRUPT);
    }

    // Apply retained ranges from the original un-zeroed old buffer
    for rt in &fi.retain_ranges {
        let os = rt.OffsetInOldFile as usize;
        let ns = old_bytes.len() + (rt.OffsetInNewFile as usize);
        let len = rt.LengthInBytes as usize;
        decode_buf[ns..ns + len].copy_from_slice(&old_bytes[os..os + len]);
    }

    // Verify target CRC32 (with retained ranges treated as zero)
    let new_slice = &decode_buf[old_bytes.len()..old_bytes.len() + ph.patched_size];
    let target_spans: Vec<(usize, usize)> = fi
        .retain_ranges
        .iter()
        .map(|rt| {
            let s = rt.OffsetInNewFile as usize;
            (s, s + (rt.LengthInBytes as usize))
        })
        .collect();
    if crc32_with_zeroed_ranges(new_slice, &target_spans) != ph.patched_crc32 {
        return Err(ERROR_PATCH_CORRUPT);
    }

    if (apply_flags & APPLY_OPTION_FAIL_IF_EXACT) != 0
        && fi.input_size == ph.patched_size
        && decode_buf[..ph.patched_size] == decode_buf[old_bytes.len()..old_bytes.len() + ph.patched_size]
    {
        return Err(ERROR_PATCH_NOT_NECESSARY);
    }

    let out = if (apply_flags & APPLY_OPTION_TEST_ONLY) != 0 {
        Vec::new()
    } else {
        new_slice.to_vec()
    };
    Ok((out, filetime, ph.patched_size))
}

unsafe fn read_handle_all(h: HANDLE) -> Result<Vec<u8>, u32> {
    let mut size = 0i64;
    if crate::kernel32::file::GetFileSizeEx(h, &mut size) == 0 {
        return Err(crate::kernel32::process::GetLastError());
    }
    if size < 0 || size > 256 * 1024 * 1024 {
        return Err(ERROR_OUTOFMEMORY);
    }
    crate::kernel32::file::SetFilePointer(h, 0, ptr::null_mut(), FILE_BEGIN);
    let len = size as usize;
    let mut buf = vec![0u8; len];
    let mut total = 0usize;
    while total < len {
        let mut got = 0u32;
        let chunk = (len - total).min(u32::MAX as usize) as u32;
        if crate::kernel32::file::ReadFile(
            h,
            buf.as_mut_ptr().add(total) as *mut c_void,
            chunk,
            &mut got,
            ptr::null_mut(),
        ) == 0
        {
            return Err(crate::kernel32::process::GetLastError());
        }
        if got == 0 {
            break;
        }
        total += got as usize;
    }
    buf.truncate(total);
    Ok(buf)
}

unsafe fn apply_by_handles_impl(
    patch_h: HANDLE,
    old_h: HANDLE,
    mut new_h: HANDLE,
    apply_flags: u32,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
    test_header_only: bool,
) -> BOOL {
    if test_header_only || (apply_flags & APPLY_OPTION_TEST_ONLY) != 0 {
        new_h = INVALID_HANDLE_VALUE;
    } else {
        if crate::kernel32::file::SetFilePointer(new_h, 0, ptr::null_mut(), FILE_BEGIN) == INVALID_SET_FILE_POINTER
            || crate::kernel32::file::SetEndOfFile(new_h) == 0
        {
            return 0;
        }
    }
    if patch_h == INVALID_HANDLE_VALUE || patch_h.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_HANDLE);
        return 0;
    }
    let patch_bytes = match read_handle_all(patch_h) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    let old_bytes = if old_h != INVALID_HANDLE_VALUE && !old_h.is_null() {
        match read_handle_all(old_h) {
            Ok(b) => b,
            Err(e) => {
                crate::kernel32::process::SetLastError(e);
                return 0;
            }
        }
    } else {
        Vec::new()
    };

    let (out, ft, _sz) = match apply_pa19_buffers(
        &patch_bytes,
        &old_bytes,
        apply_flags,
        progress_fn,
        progress_ctx,
        test_header_only,
    ) {
        Ok(v) => v,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };

    if new_h != INVALID_HANDLE_VALUE && !new_h.is_null() {
        let mut written = 0u32;
        if !out.is_empty()
            && crate::kernel32::file::WriteFile(
                new_h,
                out.as_ptr() as *const c_void,
                out.len() as u32,
                &mut written,
                ptr::null_mut(),
            ) == 0
        {
            return 0;
        }
        if let Some(ft_val) = ft {
            crate::kernel32::file::SetFileTime(new_h, &ft_val, ptr::null(), &ft_val);
        }
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

unsafe fn ansi_to_wide_z(s: LPCSTR) -> Option<Vec<u16>> {
    if s.is_null() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut i = 0usize;
    loop {
        let b = ptr::read_unaligned(s.add(i));
        if b == 0 {
            break;
        }
        bytes.push(b);
        i += 1;
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut w: Vec<u16> = text.encode_utf16().collect();
    w.push(0);
    Some(w)
}

unsafe fn apply_to_file_w_impl(
    patch_file: LPCWSTR,
    old_file: LPCWSTR,
    new_file: LPCWSTR,
    apply_flags: u32,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
    test_header_only: bool,
) -> BOOL {
    if patch_file.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let patch_h = crate::kernel32::file::CreateFileW(
        patch_file,
        GENERIC_READ,
        FILE_SHARE_READ,
        ptr::null_mut(),
        OPEN_EXISTING,
        0,
        ptr::null_mut(),
    );
    if patch_h == INVALID_HANDLE_VALUE {
        return 0;
    }
    let old_h = if !old_file.is_null() {
        let h = crate::kernel32::file::CreateFileW(
            old_file,
            GENERIC_READ,
            FILE_SHARE_READ,
            ptr::null_mut(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            let err = crate::kernel32::process::GetLastError();
            crate::kernel32::threads::CloseHandle(patch_h);
            crate::kernel32::process::SetLastError(err);
            return 0;
        }
        h
    } else {
        INVALID_HANDLE_VALUE
    };

    let need_new = !test_header_only && (apply_flags & APPLY_OPTION_TEST_ONLY) == 0;
    let new_h = if need_new {
        if new_file.is_null() {
            if old_h != INVALID_HANDLE_VALUE {
                crate::kernel32::threads::CloseHandle(old_h);
            }
            crate::kernel32::threads::CloseHandle(patch_h);
            crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let h = crate::kernel32::file::CreateFileW(
            new_file,
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            0,
            ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            let err = crate::kernel32::process::GetLastError();
            if old_h != INVALID_HANDLE_VALUE {
                crate::kernel32::threads::CloseHandle(old_h);
            }
            crate::kernel32::threads::CloseHandle(patch_h);
            crate::kernel32::process::SetLastError(err);
            return 0;
        }
        h
    } else {
        INVALID_HANDLE_VALUE
    };

    let res = apply_by_handles_impl(
        patch_h,
        old_h,
        new_h,
        apply_flags,
        progress_fn,
        progress_ctx,
        test_header_only,
    );
    let err = if res != 0 {
        ERROR_SUCCESS
    } else {
        crate::kernel32::process::GetLastError()
    };

    if new_h != INVALID_HANDLE_VALUE {
        crate::kernel32::threads::CloseHandle(new_h);
        if res == 0 && !new_file.is_null() {
            crate::kernel32::file::DeleteFileW(new_file);
        }
    }
    if old_h != INVALID_HANDLE_VALUE {
        crate::kernel32::threads::CloseHandle(old_h);
    }
    crate::kernel32::threads::CloseHandle(patch_h);
    crate::kernel32::process::SetLastError(err);
    res
}

// ---------------------------------------------------------------------------
// Exported PatchAPI Functions (all 16 from mspatcha.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ApplyPatchToFileByBuffers(
    patch_file_view: *const u8,
    patch_file_size: ULONG,
    old_file_view: *const u8,
    old_file_size: ULONG,
    new_file_buf: *mut *mut u8,
    new_file_buf_size: ULONG,
    new_file_size: *mut ULONG,
    new_file_time: *mut FILETIME,
    apply_option_flags: ULONG,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
) -> BOOL {
    let test_only = (apply_option_flags & APPLY_OPTION_TEST_ONLY) != 0;
    if new_file_buf.is_null() && !test_only {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if patch_file_view.is_null() || patch_file_size == 0 {
        crate::kernel32::process::SetLastError(ERROR_PATCH_CORRUPT);
        return 0;
    }
    let mut patch_bytes = vec![0u8; patch_file_size as usize];
    ptr::copy_nonoverlapping(patch_file_view, patch_bytes.as_mut_ptr(), patch_bytes.len());

    let old_bytes = if !old_file_view.is_null() && old_file_size > 0 {
        let mut v = vec![0u8; old_file_size as usize];
        ptr::copy_nonoverlapping(old_file_view, v.as_mut_ptr(), v.len());
        v
    } else {
        Vec::new()
    };

    let caller_buf = if !new_file_buf.is_null() {
        ptr::read_unaligned(new_file_buf)
    } else {
        ptr::null_mut()
    };

    let (out, ft, target_size) = match apply_pa19_buffers(
        &patch_bytes,
        &old_bytes,
        apply_option_flags,
        progress_fn,
        progress_ctx,
        false,
    ) {
        Ok(v) => v,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };

    if !new_file_size.is_null() {
        ptr::write_unaligned(new_file_size, target_size as ULONG);
    }
    if !new_file_time.is_null() {
        let val = ft.unwrap_or(FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 });
        ptr::write_unaligned(new_file_time, val);
    }

    if !test_only {
        if !caller_buf.is_null() {
            if (new_file_buf_size as usize) < out.len() {
                crate::kernel32::process::SetLastError(ERROR_INSUFFICIENT_BUFFER);
                return 0;
            }
            if !out.is_empty() {
                ptr::copy_nonoverlapping(out.as_ptr(), caller_buf, out.len());
            }
        } else {
            let alloc_sz = out.len().max(1);
            let dst = crate::kernel32::memory::VirtualAlloc(
                ptr::null_mut(),
                alloc_sz,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            if dst.is_null() {
                crate::kernel32::process::SetLastError(ERROR_OUTOFMEMORY);
                return 0;
            }
            if !out.is_empty() {
                ptr::copy_nonoverlapping(out.as_ptr(), dst, out.len());
            }
            ptr::write_unaligned(new_file_buf, dst);
        }
    }

    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn TestApplyPatchToFileByBuffers(
    patch_file_buf: *const u8,
    patch_file_size: ULONG,
    old_file_buf: *const u8,
    old_file_size: ULONG,
    new_file_size: *mut ULONG,
    apply_option_flags: ULONG,
) -> BOOL {
    if patch_file_buf.is_null() || patch_file_size == 0 {
        crate::kernel32::process::SetLastError(ERROR_PATCH_CORRUPT);
        return 0;
    }
    let mut patch_bytes = vec![0u8; patch_file_size as usize];
    ptr::copy_nonoverlapping(patch_file_buf, patch_bytes.as_mut_ptr(), patch_bytes.len());

    let old_bytes = if !old_file_buf.is_null() && old_file_size > 0 {
        let mut v = vec![0u8; old_file_size as usize];
        ptr::copy_nonoverlapping(old_file_buf, v.as_mut_ptr(), v.len());
        v
    } else {
        Vec::new()
    };

    match apply_pa19_buffers(
        &patch_bytes,
        &old_bytes,
        apply_option_flags,
        ptr::null_mut(),
        ptr::null_mut(),
        true,
    ) {
        Ok((_, _, sz)) => {
            if !new_file_size.is_null() {
                ptr::write_unaligned(new_file_size, sz as ULONG);
            }
            crate::kernel32::process::SetLastError(ERROR_SUCCESS);
            1
        }
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            0
        }
    }
}

pub unsafe extern "win64" fn ApplyPatchToFileByHandles(
    patch_h: HANDLE,
    old_h: HANDLE,
    new_h: HANDLE,
    apply_flags: ULONG,
) -> BOOL {
    apply_by_handles_impl(patch_h, old_h, new_h, apply_flags, ptr::null_mut(), ptr::null_mut(), false)
}

pub unsafe extern "win64" fn ApplyPatchToFileByHandlesEx(
    patch_h: HANDLE,
    old_h: HANDLE,
    new_h: HANDLE,
    apply_flags: ULONG,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
) -> BOOL {
    apply_by_handles_impl(patch_h, old_h, new_h, apply_flags, progress_fn, progress_ctx, false)
}

pub unsafe extern "win64" fn TestApplyPatchToFileByHandles(
    patch_h: HANDLE,
    old_h: HANDLE,
    apply_flags: ULONG,
) -> BOOL {
    apply_by_handles_impl(
        patch_h,
        old_h,
        INVALID_HANDLE_VALUE,
        apply_flags,
        ptr::null_mut(),
        ptr::null_mut(),
        true,
    )
}

pub unsafe extern "win64" fn ApplyPatchToFileW(
    patch_file: LPCWSTR,
    old_file: LPCWSTR,
    new_file: LPCWSTR,
    apply_flags: ULONG,
) -> BOOL {
    apply_to_file_w_impl(patch_file, old_file, new_file, apply_flags, ptr::null_mut(), ptr::null_mut(), false)
}

pub unsafe extern "win64" fn ApplyPatchToFileExW(
    patch_file: LPCWSTR,
    old_file: LPCWSTR,
    new_file: LPCWSTR,
    apply_flags: ULONG,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
) -> BOOL {
    apply_to_file_w_impl(patch_file, old_file, new_file, apply_flags, progress_fn, progress_ctx, false)
}

pub unsafe extern "win64" fn ApplyPatchToFileExA(
    patch_file: LPCSTR,
    old_file: LPCSTR,
    new_file: LPCSTR,
    apply_flags: ULONG,
    progress_fn: *mut c_void,
    progress_ctx: *mut c_void,
) -> BOOL {
    let Some(pw) = ansi_to_wide_z(patch_file) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let ow = ansi_to_wide_z(old_file);
    let nw = ansi_to_wide_z(new_file);
    apply_to_file_w_impl(
        pw.as_ptr(),
        ow.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
        nw.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
        apply_flags,
        progress_fn,
        progress_ctx,
        false,
    )
}

pub unsafe extern "win64" fn ApplyPatchToFileA(
    patch_file: LPCSTR,
    old_file: LPCSTR,
    new_file: LPCSTR,
    apply_flags: ULONG,
) -> BOOL {
    ApplyPatchToFileExA(patch_file, old_file, new_file, apply_flags, ptr::null_mut(), ptr::null_mut())
}

pub unsafe extern "win64" fn TestApplyPatchToFileW(
    patch_file: LPCWSTR,
    old_file: LPCWSTR,
    apply_flags: ULONG,
) -> BOOL {
    apply_to_file_w_impl(patch_file, old_file, ptr::null(), apply_flags, ptr::null_mut(), ptr::null_mut(), true)
}

pub unsafe extern "win64" fn TestApplyPatchToFileA(
    patch_file: LPCSTR,
    old_file: LPCSTR,
    apply_flags: ULONG,
) -> BOOL {
    let Some(pw) = ansi_to_wide_z(patch_file) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let ow = ansi_to_wide_z(old_file);
    apply_to_file_w_impl(
        pw.as_ptr(),
        ow.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
        ptr::null(),
        apply_flags,
        ptr::null_mut(),
        ptr::null_mut(),
        true,
    )
}

// ---------------------------------------------------------------------------
// File Patch Signatures & Normalization
// ---------------------------------------------------------------------------

unsafe fn collect_zero_spans(
    ignore_count: ULONG,
    ignore_ranges: *const PATCH_IGNORE_RANGE,
    retain_count: ULONG,
    retain_ranges: *const PATCH_RETAIN_RANGE,
) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if !ignore_ranges.is_null() {
        for i in 0..(ignore_count as usize) {
            let r = ptr::read_unaligned(ignore_ranges.add(i));
            let s = r.OffsetInOldFile as usize;
            spans.push((s, s.saturating_add(r.LengthInBytes as usize)));
        }
    }
    if !retain_ranges.is_null() {
        for i in 0..(retain_count as usize) {
            let r = ptr::read_unaligned(retain_ranges.add(i));
            let s = r.OffsetInOldFile as usize;
            spans.push((s, s.saturating_add(r.LengthInBytes as usize)));
        }
    }
    spans
}

pub unsafe extern "win64" fn NormalizeFileForPatchSignature(
    file_buffer: *mut c_void,
    file_size: ULONG,
    _option_flags: ULONG,
    _option_data: *mut c_void,
    _new_coff_base: ULONG,
    _new_coff_time: ULONG,
    ignore_range_count: ULONG,
    ignore_range_array: *const PATCH_IGNORE_RANGE,
    retain_range_count: ULONG,
    retain_range_array: *const PATCH_RETAIN_RANGE,
) -> i32 {
    if file_buffer.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let buf = file_buffer as *mut u8;
    let total = file_size as usize;
    let spans = collect_zero_spans(
        ignore_range_count,
        ignore_range_array,
        retain_range_count,
        retain_range_array,
    );
    let mut modified = false;
    for (s, e) in spans {
        let start = s.min(total);
        let end = e.min(total);
        for idx in start..end {
            if ptr::read_unaligned(buf.add(idx)) != 0 {
                ptr::write_unaligned(buf.add(idx), 0);
                modified = true;
            }
        }
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    if modified { 1 } else { 0 }
}

pub unsafe extern "win64" fn GetFilePatchSignatureByBuffer(
    file_buf: *const u8,
    file_size: ULONG,
    _option_flags: ULONG,
    _option_data: *mut c_void,
    ignore_range_count: ULONG,
    ignore_range_array: *const PATCH_IGNORE_RANGE,
    retain_range_count: ULONG,
    retain_range_array: *const PATCH_RETAIN_RANGE,
    signature_buf_size: ULONG,
    signature_buf: LPSTR,
) -> BOOL {
    if signature_buf.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if signature_buf_size < 9 {
        crate::kernel32::process::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let data = if !file_buf.is_null() && file_size > 0 {
        let mut v = vec![0u8; file_size as usize];
        ptr::copy_nonoverlapping(file_buf, v.as_mut_ptr(), v.len());
        v
    } else {
        Vec::new()
    };
    let spans = collect_zero_spans(
        ignore_range_count,
        ignore_range_array,
        retain_range_count,
        retain_range_array,
    );
    let crc = crc32_with_zeroed_ranges(&data, &spans);
    let hex = format!("{crc:08x}\0");
    ptr::copy_nonoverlapping(hex.as_ptr(), signature_buf, hex.len());
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn GetFilePatchSignatureByHandle(
    handle: HANDLE,
    option_flags: ULONG,
    option_data: *mut c_void,
    ignore_range_count: ULONG,
    ignore_range_array: *const PATCH_IGNORE_RANGE,
    retain_range_count: ULONG,
    retain_range_array: *const PATCH_RETAIN_RANGE,
    signature_buf_size: ULONG,
    signature_buf: LPSTR,
) -> BOOL {
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_HANDLE);
        return 0;
    }
    let data = match read_handle_all(handle) {
        Ok(b) => b,
        Err(e) => {
            crate::kernel32::process::SetLastError(e);
            return 0;
        }
    };
    GetFilePatchSignatureByBuffer(
        data.as_ptr(),
        data.len() as ULONG,
        option_flags,
        option_data,
        ignore_range_count,
        ignore_range_array,
        retain_range_count,
        retain_range_array,
        signature_buf_size,
        signature_buf,
    )
}

pub unsafe extern "win64" fn GetFilePatchSignatureW(
    filename: LPCWSTR,
    option_flags: ULONG,
    option_data: *mut c_void,
    ignore_range_count: ULONG,
    ignore_range_array: *const PATCH_IGNORE_RANGE,
    retain_range_count: ULONG,
    retain_range_array: *const PATCH_RETAIN_RANGE,
    signature_buf_size: ULONG,
    signature_buf: LPWSTR,
) -> BOOL {
    if filename.is_null() || signature_buf.is_null() {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if signature_buf_size < 18 {
        crate::kernel32::process::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let h = crate::kernel32::file::CreateFileW(
        filename,
        GENERIC_READ,
        FILE_SHARE_READ,
        ptr::null_mut(),
        OPEN_EXISTING,
        0,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        if crate::kernel32::process::GetLastError() == 0 {
            crate::kernel32::process::SetLastError(ERROR_FILE_NOT_FOUND);
        }
        return 0;
    }
    let mut sig_a = [0u8; 16];
    let ok = GetFilePatchSignatureByHandle(
        h,
        option_flags,
        option_data,
        ignore_range_count,
        ignore_range_array,
        retain_range_count,
        retain_range_array,
        sig_a.len() as ULONG,
        sig_a.as_mut_ptr(),
    );
    let err = crate::kernel32::process::GetLastError();
    crate::kernel32::threads::CloseHandle(h);
    if ok == 0 {
        crate::kernel32::process::SetLastError(err);
        return 0;
    }
    for (i, &b) in sig_a.iter().take(9).enumerate() {
        ptr::write_unaligned(signature_buf.add(i), b as u16);
    }
    crate::kernel32::process::SetLastError(ERROR_SUCCESS);
    1
}

pub unsafe extern "win64" fn GetFilePatchSignatureA(
    filename: LPCSTR,
    option_flags: ULONG,
    option_data: *mut c_void,
    ignore_range_count: ULONG,
    ignore_range_array: *const PATCH_IGNORE_RANGE,
    retain_range_count: ULONG,
    retain_range_array: *const PATCH_RETAIN_RANGE,
    signature_buf_size: ULONG,
    signature_buf: LPSTR,
) -> BOOL {
    let Some(fw) = ansi_to_wide_z(filename) else {
        crate::kernel32::process::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let h = crate::kernel32::file::CreateFileW(
        fw.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ,
        ptr::null_mut(),
        OPEN_EXISTING,
        0,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return 0;
    }
    let ok = GetFilePatchSignatureByHandle(
        h,
        option_flags,
        option_data,
        ignore_range_count,
        ignore_range_array,
        retain_range_count,
        retain_range_array,
        signature_buf_size,
        signature_buf,
    );
    let err = crate::kernel32::process::GetLastError();
    crate::kernel32::threads::CloseHandle(h);
    crate::kernel32::process::SetLastError(err);
    ok
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn push_uvli(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                b |= 0x80;
                out.push(b);
                break;
            }
            out.push(b);
        }
    }

    fn push_svli(out: &mut Vec<u8>, v: i64) {
        let neg = v < 0;
        let mut mag = if neg { (-v) as u64 } else { v as u64 };
        let mut b0 = (mag & 0x3F) as u8;
        if neg {
            b0 |= 0x40;
        }
        mag >>= 6;
        if mag == 0 {
            out.push(b0 | 0x80);
            return;
        }
        out.push(b0);
        push_uvli(out, mag);
    }

    /// Compute 4-byte trailer such that `crc32_update(0, data || trailer) == 0xFFFFFFFF`.
    fn append_pa19_crc_hack(buf: &mut Vec<u8>) {
        // After processing `buf`, internal state is `s = !crc32_update(0, buf)`.
        // We want the final internal state after 4 bytes to be `0` (so `!0 == 0xFFFFFFFF`).
        // Reversing 4 CRC32 steps from target state 0 yields the exact 4 bytes to append.
        let mut s = !crc32_update(0, buf);
        // Build reverse table: given high byte `h` of `CRC32_TABLE[idx]`, find `idx`.
        let mut inv_idx = [0u8; 256];
        for (idx, &entry) in CRC32_TABLE.iter().enumerate() {
            inv_idx[(entry >> 24) as usize] = idx as u8;
        }
        let mut target = 0u32;
        let mut indices = [0u8; 4];
        for k in (0..4).rev() {
            let idx = inv_idx[(target >> 24) as usize];
            indices[k] = idx;
            target = (target ^ CRC32_TABLE[idx as usize]) << 8;
        }
        for k in 0..4 {
            let byte = (s & 0xFF) as u8 ^ indices[k];
            buf.push(byte);
            s = CRC32_TABLE[((s ^ (byte as u32)) & 0xFF) as usize] ^ (s >> 8);
        }
        debug_assert_eq!(crc32_update(0, buf) ^ 0xFFFF_FFFF, 0);
    }

    /// Build a minimal valid LZXD stream containing a single uncompressed (type 3) block.
    fn build_lzxd_uncompressed(payload: &[u8]) -> Vec<u8> {
        // Bitstream (16-bit LE words, MSB-first within each word):
        //   1 bit: e8 = 0
        //   3 bits: block_type = 3 (0b011)
        //  24 bits: block_size = payload.len()
        //  -> 28 bits total; align to 16-bit boundary (+4 zero padding bits = 32 bits = 2 words)
        //  Followed by 3 x u32 little-endian repeat offsets (1, 1, 1), then raw payload bytes
        //  padded to even byte count.
        let sz = payload.len() as u32;
        let w0: u16 = ((0u16) << 15) | ((3u16) << 12) | (((sz >> 12) & 0x0FFF) as u16);
        let w1: u16 = (((sz & 0x0FFF) << 4) & 0xFFF0) as u16;

        let mut chunk = Vec::new();
        chunk.extend_from_slice(&w0.to_le_bytes());
        chunk.extend_from_slice(&w1.to_le_bytes());
        for _ in 0..3 {
            chunk.extend_from_slice(&1u32.to_le_bytes());
        }
        chunk.extend_from_slice(payload);
        if chunk.len() % 2 != 0 {
            chunk.push(0);
        }

        let mut stream = Vec::new();
        stream.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        stream.extend_from_slice(&chunk);
        stream
    }

    pub(crate) fn build_pa19_patch(old: &[u8], new: &[u8], timestamp: Option<u32>) -> Vec<u8> {
        let mut flags = PATCH_OPTION_USE_LZX_A | PATCH_OPTION_NO_REBASE;
        if timestamp.is_some() {
            flags |= PATCH_OPTION_NO_TIMESTAMP;
        }
        let lzxd = if old == new { Vec::new() } else { build_lzxd_uncompressed(new) };
        let mut p = Vec::new();
        p.extend_from_slice(&PA19_FILE_MAGIC.to_le_bytes());
        p.extend_from_slice(&flags.to_le_bytes());
        if let Some(ts) = timestamp {
            p.extend_from_slice(&ts.to_le_bytes());
        }
        push_uvli(&mut p, new.len() as u64);
        p.extend_from_slice(&crc32_update(0, new).to_le_bytes());
        p.push(1); // 1 input file
        push_svli(&mut p, (old.len() as i64) - (new.len() as i64));
        p.extend_from_slice(&crc32_update(0, old).to_le_bytes());
        p.push(0); // 0 ignore ranges
        p.push(0); // 0 retain ranges
        push_uvli(&mut p, 0); // unknown_count
        push_uvli(&mut p, lzxd.len() as u64);
        p.extend_from_slice(&lzxd);
        append_pa19_crc_hack(&mut p);
        p
    }

    #[test]
    fn pa19_apply_and_test_by_buffers() {
        unsafe {
            let old = b"Hello, PatchAPI v1 world!";
            let new = b"Hello, PatchAPI v2 updated world with LZXD!";
            let patch = build_pa19_patch(old, new, Some(1_700_000_000));

            let mut out_sz = 0u32;
            assert_eq!(
                TestApplyPatchToFileByBuffers(
                    patch.as_ptr(),
                    patch.len() as u32,
                    old.as_ptr(),
                    old.len() as u32,
                    &mut out_sz,
                    0,
                ),
                1
            );
            assert_eq!(out_sz as usize, new.len());

            // Wrong old file must fail with ERROR_PATCH_WRONG_FILE
            let wrong = b"Completely different data";
            assert_eq!(
                TestApplyPatchToFileByBuffers(
                    patch.as_ptr(),
                    patch.len() as u32,
                    wrong.as_ptr(),
                    wrong.len() as u32,
                    &mut out_sz,
                    0,
                ),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_PATCH_WRONG_FILE);

            // Apply into caller-supplied buffer
            let mut out_buf = vec![0u8; new.len()];
            let mut out_ptr = out_buf.as_mut_ptr();
            let mut ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            assert_eq!(
                ApplyPatchToFileByBuffers(
                    patch.as_ptr(),
                    patch.len() as u32,
                    old.as_ptr(),
                    old.len() as u32,
                    &mut out_ptr,
                    out_buf.len() as u32,
                    &mut out_sz,
                    &mut ft,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                1
            );
            assert_eq!(&out_buf[..out_sz as usize], new);
            assert!(ft.dwHighDateTime != 0);

            // Apply with auto-allocated VirtualAlloc buffer
            let mut alloc_ptr: *mut u8 = ptr::null_mut();
            assert_eq!(
                ApplyPatchToFileByBuffers(
                    patch.as_ptr(),
                    patch.len() as u32,
                    old.as_ptr(),
                    old.len() as u32,
                    &mut alloc_ptr,
                    0,
                    &mut out_sz,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                1
            );
            assert!(!alloc_ptr.is_null());
            let slice = std::slice::from_raw_parts(alloc_ptr, out_sz as usize);
            assert_eq!(slice, new);
            crate::kernel32::memory::VirtualFree(alloc_ptr as *mut c_void, 0, 0x8000);

            // Corrupt patch must fail with ERROR_PATCH_CORRUPT
            let mut bad_patch = patch.clone();
            bad_patch[8] ^= 0xFF;
            assert_eq!(
                TestApplyPatchToFileByBuffers(
                    bad_patch.as_ptr(),
                    bad_patch.len() as u32,
                    old.as_ptr(),
                    old.len() as u32,
                    &mut out_sz,
                    0,
                ),
                0
            );
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_PATCH_CORRUPT);
        }
    }

    #[test]
    fn signature_and_normalize() {
        unsafe {
            let mut data = *b"AAAABBBBCCCC";
            let ig = PATCH_IGNORE_RANGE { OffsetInOldFile: 4, LengthInBytes: 4 };
            let mut sig1 = [0u8; 16];
            assert_eq!(
                GetFilePatchSignatureByBuffer(
                    data.as_ptr(),
                    data.len() as u32,
                    0,
                    ptr::null_mut(),
                    1,
                    &ig,
                    0,
                    ptr::null(),
                    sig1.len() as u32,
                    sig1.as_mut_ptr(),
                ),
                1
            );
            // Changing ignored bytes must yield the exact same signature
            data[4..8].copy_from_slice(b"XXXX");
            let mut sig2 = [0u8; 16];
            assert_eq!(
                GetFilePatchSignatureByBuffer(
                    data.as_ptr(),
                    data.len() as u32,
                    0,
                    ptr::null_mut(),
                    1,
                    &ig,
                    0,
                    ptr::null(),
                    sig2.len() as u32,
                    sig2.as_mut_ptr(),
                ),
                1
            );
            assert_eq!(&sig1[..8], &sig2[..8]);

            // NormalizeFileForPatchSignature zeroes ignored bytes in place
            assert_eq!(
                NormalizeFileForPatchSignature(
                    data.as_mut_ptr() as *mut c_void,
                    data.len() as u32,
                    0,
                    ptr::null_mut(),
                    0,
                    0,
                    1,
                    &ig,
                    0,
                    ptr::null(),
                ),
                1
            );
            assert_eq!(&data[4..8], &[0, 0, 0, 0]);
        }
    }
}
