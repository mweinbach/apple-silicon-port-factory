//! Microsoft GDeflate v1 codec (`TileStreamHeader` + `tileOffsets[]` + 32-way
//! interleaved Deflate64 bitstreams per 64 KiB tile) and the
//! `IDStorageCompressionCodec` COM object.
//!
//! Format and 2-level Huffman decode-table algorithm follow the open Microsoft
//! DirectStorage GDeflate v1 specification (Apache-2.0) and NVIDIA's GDeflate
//! extension to Eric Biggers's `libdeflate` (MIT / Apache-2.0).

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::OnceLock;

use super::abi::*;
use super::pool::{dstorage_pool, PooledBuf};
use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, Guid};
use crate::strings::{le_u16, le_u32, wr};

pub(super) const GDEFLATE_ID: u8 = 0x04;
pub(super) const GDEFLATE_MAGIC: u8 = GDEFLATE_ID ^ 0xFF; // 0xFB
pub(super) const GDEFLATE_TILE_SIZE_IDX_64K: u32 = 1;
pub const GDEFLATE_TILE_SIZE: usize = 65536;
pub(super) const GDEFLATE_HEADER_SIZE: usize = 8;

const NUM_STREAMS: usize = 32;
const LOW_WATERMARK_BITS: u32 = 32;
const BITS_PER_PACKET: u32 = 32;

const DEFLATE_BLOCKTYPE_UNCOMPRESSED: u32 = 0;
const DEFLATE_BLOCKTYPE_STATIC_HUFFMAN: u32 = 1;
const DEFLATE_BLOCKTYPE_DYNAMIC_HUFFMAN: u32 = 2;

const DEFLATE_NUM_PRECODE_SYMS: usize = 19;
const DEFLATE_NUM_LITLEN_SYMS: usize = 288;
const DEFLATE_NUM_OFFSET_SYMS: usize = 32;
const DEFLATE_MAX_NUM_SYMS: usize = 288;
const DEFLATE_END_OF_BLOCK: usize = 256;
const DEFLATE_MAX_PRE_CODEWORD_LEN: usize = 7;
const DEFLATE_MAX_CODEWORD_LEN: usize = 15;

const PRECODE_TABLEBITS: usize = 7;
const PRECODE_ENOUGH: usize = 128;
const LITLEN_TABLEBITS: usize = 10;
const LITLEN_ENOUGH: usize = 1334;
const OFFSET_TABLEBITS: usize = 8;
const OFFSET_ENOUGH: usize = 402;

// Huffman decode table entry bit layout:
//   bits  0..=7 : codeword length (or subtable index bits when SUBTABLE_POINTER is set)
//   bits  8..=27: payload (shifted by HUFFDEC_RESULT_SHIFT)
//   bit  29     : HUFFDEC_INVALID (unused/illegal symbol or empty offset table)
//   bit  30     : HUFFDEC_LITERAL (literal byte in payload)
//   bit  31     : HUFFDEC_SUBTABLE_POINTER (subtable start index in payload)
const HUFFDEC_LENGTH_MASK: u32 = 0xFF;
const HUFFDEC_RESULT_SHIFT: u32 = 8;
const HUFFDEC_INVALID: u32 = 1 << 29;
const HUFFDEC_LITERAL: u32 = 1 << 30;
const HUFFDEC_SUBTABLE_POINTER: u32 = 1 << 31;

const HUFFDEC_EXTRA_LENGTH_BITS_MASK: u32 = 0xFF;
const HUFFDEC_LENGTH_BASE_SHIFT: u32 = 8;
const HUFFDEC_EXTRA_OFFSET_BITS_SHIFT: u32 = 16;
const HUFFDEC_OFFSET_BASE_MASK: u32 = 0xFFFF;

const PRECODE_LENS_ORDER: [usize; DEFLATE_NUM_PRECODE_SYMS] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Deflate64 length bases for symbols 257..=285 (`sym - 257`).
const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 3,
];

/// Deflate64 length extra-bit counts for symbols 257..=285 (`sym - 257`).
/// Symbol 285 uses 16 extra bits (`3 + extra16`, lengths up to 65,538).
const LENGTH_EXTRA_BITS: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 16,
];

/// Deflate64 distance bases for symbols 0..=31 (window up to 65,536 bytes).
const OFFSET_BASE: [u32; DEFLATE_NUM_OFFSET_SYMS] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577, 32769, 49153,
];

/// Deflate64 distance extra-bit counts for symbols 0..=31 (symbols 30 & 31 use 14 bits).
const OFFSET_EXTRA_BITS: [u8; DEFLATE_NUM_OFFSET_SYMS] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13, 14, 14,
];

const fn make_precode_results() -> [u32; DEFLATE_NUM_PRECODE_SYMS] {
    let mut out = [0u32; DEFLATE_NUM_PRECODE_SYMS];
    let mut i = 0;
    while i < DEFLATE_NUM_PRECODE_SYMS {
        out[i] = (i as u32) << HUFFDEC_RESULT_SHIFT;
        i += 1;
    }
    out
}

const fn make_litlen_results() -> [u32; DEFLATE_NUM_LITLEN_SYMS] {
    let mut out = [0u32; DEFLATE_NUM_LITLEN_SYMS];
    let mut i = 0;
    while i < 256 {
        out[i] = HUFFDEC_LITERAL | ((i as u32) << HUFFDEC_RESULT_SHIFT);
        i += 1;
    }
    // Symbol 256: end-of-block (length_base = 0, extra = 0)
    out[256] = 0;
    let mut slot = 0;
    while slot < 29 {
        let base = LENGTH_BASE[slot] as u32;
        let extra = LENGTH_EXTRA_BITS[slot] as u32;
        out[257 + slot] = ((base << HUFFDEC_LENGTH_BASE_SHIFT) | extra) << HUFFDEC_RESULT_SHIFT;
        slot += 1;
    }
    // Symbols 286 and 287 are unused/illegal in Deflate64/GDeflate streams.
    out[286] = HUFFDEC_INVALID;
    out[287] = HUFFDEC_INVALID;
    out
}

const fn make_offset_results() -> [u32; DEFLATE_NUM_OFFSET_SYMS] {
    let mut out = [0u32; DEFLATE_NUM_OFFSET_SYMS];
    let mut i = 0;
    while i < DEFLATE_NUM_OFFSET_SYMS {
        let base = OFFSET_BASE[i];
        let extra = OFFSET_EXTRA_BITS[i] as u32;
        // Note: OFFSET_BASE[i] <= 49153 (fits in 16 bits); extra <= 14 (fits in 4 bits),
        // total payload = 20 bits, fitting in bits 8..=27 without colliding with flags.
        out[i] = ((extra << HUFFDEC_EXTRA_OFFSET_BITS_SHIFT) | base) << HUFFDEC_RESULT_SHIFT;
        i += 1;
    }
    out
}

static PRECODE_DECODE_RESULTS: [u32; DEFLATE_NUM_PRECODE_SYMS] = make_precode_results();
static LITLEN_DECODE_RESULTS: [u32; DEFLATE_NUM_LITLEN_SYMS] = make_litlen_results();
static OFFSET_DECODE_RESULTS: [u32; DEFLATE_NUM_OFFSET_SYMS] = make_offset_results();

struct StaticDecodeTables {
    litlen: [u32; LITLEN_ENOUGH],
    offset: [u32; OFFSET_ENOUGH],
}

fn static_decode_tables() -> &'static StaticDecodeTables {
    static STATIC_TABLES: OnceLock<StaticDecodeTables> = OnceLock::new();
    STATIC_TABLES.get_or_init(|| {
        let mut litlen_lens = [0u8; DEFLATE_NUM_LITLEN_SYMS];
        for l in &mut litlen_lens[0..144] {
            *l = 8;
        }
        for l in &mut litlen_lens[144..256] {
            *l = 9;
        }
        for l in &mut litlen_lens[256..280] {
            *l = 7;
        }
        for l in &mut litlen_lens[280..288] {
            *l = 8;
        }
        let offset_lens = [5u8; DEFLATE_NUM_OFFSET_SYMS];

        let mut litlen = [0u32; LITLEN_ENOUGH];
        let mut offset = [0u32; OFFSET_ENOUGH];
        let ok_l = build_decode_table(
            &mut litlen,
            &litlen_lens,
            &LITLEN_DECODE_RESULTS,
            LITLEN_TABLEBITS,
            DEFLATE_MAX_CODEWORD_LEN,
            false,
        );
        let ok_o = build_decode_table(
            &mut offset,
            &offset_lens,
            &OFFSET_DECODE_RESULTS,
            OFFSET_TABLEBITS,
            DEFLATE_MAX_CODEWORD_LEN,
            true,
        );
        debug_assert!(ok_l && ok_o);
        StaticDecodeTables { litlen, offset }
    })
}

/// Build a canonical 2-level bit-reversed Huffman decode table (adapted from
/// Eric Biggers's MIT-licensed `libdeflate` `build_decode_table`).
fn build_decode_table(
    decode_table: &mut [u32],
    lens: &[u8],
    decode_results: &[u32],
    table_bits: usize,
    max_codeword_len: usize,
    allow_empty: bool,
) -> bool {
    let num_syms = lens.len();
    debug_assert!(num_syms <= DEFLATE_MAX_NUM_SYMS);
    debug_assert!(max_codeword_len <= DEFLATE_MAX_CODEWORD_LEN);

    let mut len_counts = [0usize; DEFLATE_MAX_CODEWORD_LEN + 1];
    for &l in lens {
        let lu = l as usize;
        if lu > max_codeword_len {
            return false;
        }
        len_counts[lu] += 1;
    }

    let mut offsets = [0usize; DEFLATE_MAX_CODEWORD_LEN + 1];
    offsets[0] = 0;
    offsets[1] = len_counts[0];
    let mut codespace_used: u32 = 0;
    for len in 1..max_codeword_len {
        offsets[len + 1] = offsets[len] + len_counts[len];
        codespace_used = (codespace_used << 1) + len_counts[len] as u32;
    }
    codespace_used = (codespace_used << 1) + len_counts[max_codeword_len] as u32;

    let mut sorted_syms = [0u16; DEFLATE_MAX_NUM_SYMS];
    for (sym, &l) in lens.iter().enumerate() {
        let lu = l as usize;
        sorted_syms[offsets[lu]] = sym as u16;
        offsets[lu] += 1;
    }
    let used_syms = &sorted_syms[offsets[0]..num_syms];

    let full_codespace = 1u32 << max_codeword_len;
    if codespace_used > full_codespace {
        return false;
    }

    if codespace_used < full_codespace {
        let entry = if codespace_used == 0 {
            if !allow_empty {
                return false;
            }
            // Empty offset code: legal for literal-only dynamic blocks; reject if ever decoded.
            HUFFDEC_INVALID | 1
        } else {
            // Single used symbol of length 1 (matches zlib & libdeflate).
            if codespace_used != (1u32 << (max_codeword_len - 1)) || len_counts[1] != 1 {
                return false;
            }
            decode_results[used_syms[0] as usize] | 1
        };
        for slot in &mut decode_table[..(1usize << table_bits)] {
            *slot = entry;
        }
        return true;
    }

    // Complete Huffman tree: populate direct entries (len <= table_bits).
    let mut sym_idx = 0usize;
    let mut codeword = 0usize;
    let mut len = 1usize;
    while len_counts[len] == 0 {
        len += 1;
    }
    let mut count = len_counts[len];
    let mut cur_table_end = 1usize << len;

    while len <= table_bits {
        loop {
            decode_table[codeword] = decode_results[used_syms[sym_idx] as usize] | (len as u32);
            sym_idx += 1;

            if codeword == cur_table_end - 1 {
                while len < table_bits {
                    decode_table.copy_within(0..cur_table_end, cur_table_end);
                    cur_table_end <<= 1;
                    len += 1;
                }
                return true;
            }

            let diff = (codeword ^ (cur_table_end - 1)) as u32;
            let bit = 1usize << (31 - diff.leading_zeros());
            codeword &= bit - 1;
            codeword |= bit;

            count -= 1;
            if count == 0 {
                break;
            }
        }

        loop {
            len += 1;
            if len <= table_bits {
                decode_table.copy_within(0..cur_table_end, cur_table_end);
                cur_table_end <<= 1;
            }
            count = len_counts[len];
            if count != 0 {
                break;
            }
        }
    }

    // Populate subtables for codewords with len > table_bits.
    cur_table_end = 1usize << table_bits;
    let mut subtable_prefix = usize::MAX;
    let mut subtable_start = 0usize;
    let main_mask = (1usize << table_bits) - 1;

    loop {
        if (codeword & main_mask) != subtable_prefix {
            subtable_prefix = codeword & main_mask;
            subtable_start = cur_table_end;
            let mut subtable_bits = len - table_bits;
            let mut sub_used = count;
            while sub_used < (1usize << subtable_bits) {
                subtable_bits += 1;
                sub_used = (sub_used << 1) + len_counts[table_bits + subtable_bits];
            }
            cur_table_end = subtable_start + (1usize << subtable_bits);
            if cur_table_end > decode_table.len() {
                return false;
            }
            decode_table[subtable_prefix] = HUFFDEC_SUBTABLE_POINTER
                | ((subtable_start as u32) << HUFFDEC_RESULT_SHIFT)
                | (subtable_bits as u32);
        }

        let entry = decode_results[used_syms[sym_idx] as usize] | ((len - table_bits) as u32);
        sym_idx += 1;
        let mut i = subtable_start + (codeword >> table_bits);
        let stride = 1usize << (len - table_bits);
        while i < cur_table_end {
            decode_table[i] = entry;
            i += stride;
        }

        if codeword == (1usize << len) - 1 {
            return true;
        }
        let diff = (codeword ^ ((1usize << len) - 1)) as u32;
        let bit = 1usize << (31 - diff.leading_zeros());
        codeword &= bit - 1;
        codeword |= bit;

        count -= 1;
        while count == 0 {
            len += 1;
            count = len_counts[len];
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DeferredCopy {
    length: usize,
    out_pos: usize,
}

/// 32-stream interleaved GDeflate v1 bit reader.
struct GDeflateReader<'a> {
    src: &'a [u8],
    in_pos: usize,
    bitbuf: [u64; NUM_STREAMS],
    bitsleft: [u32; NUM_STREAMS],
    /// High zero-padded bits in each lane read past `src.len()`.
    /// Consuming into `overrun_bits` immediately fails with `E_DSTORAGE_DECOMPRESSION_ERROR`.
    overrun_bits: [u32; NUM_STREAMS],
    copies: [DeferredCopy; NUM_STREAMS],
    idx: usize,
    is_copy: u32,
    has_overrun: bool,
}

impl<'a> GDeflateReader<'a> {
    fn new(src: &'a [u8]) -> Self {
        let mut r = Self {
            src,
            in_pos: 0,
            bitbuf: [0; NUM_STREAMS],
            bitsleft: [0; NUM_STREAMS],
            overrun_bits: [0; NUM_STREAMS],
            copies: [DeferredCopy::default(); NUM_STREAMS],
            idx: 0,
            is_copy: 0,
            has_overrun: false,
        };
        for _ in 0..NUM_STREAMS {
            r.advance();
        }
        r
    }

    #[inline(always)]
    fn reset(&mut self) {
        debug_assert_eq!(self.is_copy, 0);
        self.idx = 0;
    }

    #[inline(always)]
    fn ensure_bits_32(&mut self) {
        let i = self.idx;
        if self.bitsleft[i] < LOW_WATERMARK_BITS {
            let p = self.in_pos;
            if p + 4 <= self.src.len() {
                let word = u32::from_le_bytes(self.src[p..p + 4].try_into().unwrap());
                self.in_pos = p + 4;
                self.bitbuf[i] |= (word as u64) << self.bitsleft[i];
                self.bitsleft[i] += BITS_PER_PACKET;
            } else {
                self.refill_tail(i);
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn refill_tail(&mut self, i: usize) {
        let avail = self.src.len() - self.in_pos;
        let mut w = 0u32;
        for b in 0..avail {
            w |= (self.src[self.in_pos + b] as u32) << (b * 8);
        }
        self.in_pos = self.src.len();
        self.bitbuf[i] |= (w as u64) << self.bitsleft[i];
        self.bitsleft[i] += BITS_PER_PACKET;
        self.overrun_bits[i] += (4 - avail) as u32 * 8;
        self.has_overrun = true;
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.ensure_bits_32();
        self.idx = (self.idx + 1) & (NUM_STREAMS - 1);
        self.is_copy = self.is_copy.rotate_right(1);
    }

    #[inline(always)]
    fn bits_const<const N: u32>(&self) -> usize {
        ((self.bitbuf[self.idx] as u32) & ((1u32 << N) - 1)) as usize
    }

    #[inline(always)]
    fn bits(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        (self.bitbuf[self.idx] as u32) & ((1u32 << n) - 1)
    }

    #[inline(always)]
    fn remove_bits(&mut self, n: u32) -> Result<(), i32> {
        let i = self.idx;
        let left = self.bitsleft[i];
        if n > left || (self.has_overrun && left - n < self.overrun_bits[i]) {
            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
        }
        self.bitbuf[i] >>= n;
        self.bitsleft[i] = left - n;
        Ok(())
    }

    #[inline(always)]
    fn pop_bits(&mut self, n: u32) -> Result<u32, i32> {
        let v = self.bits(n);
        self.remove_bits(n)?;
        Ok(v)
    }

    #[inline(always)]
    fn is_copy_active(&self) -> bool {
        (self.is_copy & 1) != 0
    }

    #[inline(always)]
    fn store_copy(&mut self, length: usize, out_pos: usize) {
        self.copies[self.idx] = DeferredCopy { length, out_pos };
        self.is_copy |= 1;
    }

    #[inline(always)]
    fn copy_complete(&mut self) {
        self.is_copy &= !1;
    }
}

/// Thread-local reusable Huffman decode tables so per-tile decode never zeroes
/// ~7.5 KiB on the stack per 64 KiB tile.
struct TileDecodeScratch {
    dyn_litlen: [u32; LITLEN_ENOUGH],
    dyn_offset: [u32; OFFSET_ENOUGH],
    precode_table: [u32; PRECODE_ENOUGH],
}

impl TileDecodeScratch {
    fn new() -> Box<Self> {
        Box::new(Self {
            dyn_litlen: [0u32; LITLEN_ENOUGH],
            dyn_offset: [0u32; OFFSET_ENOUGH],
            precode_table: [0u32; PRECODE_ENOUGH],
        })
    }
}

thread_local! {
    static TILE_SCRATCH: RefCell<Option<Box<TileDecodeScratch>>> = const { RefCell::new(None) };
}

#[inline(always)]
fn do_deferred_copy(
    r: &mut GDeflateReader<'_>,
    offset_table: &[u32; OFFSET_ENOUGH],
    dst: &mut [MaybeUninit<u8>],
) -> Result<(), i32> {
    let copy = r.copies[r.idx];
    let mut entry = offset_table[r.bits_const::<{ OFFSET_TABLEBITS as u32 }>()];
    if (entry & HUFFDEC_SUBTABLE_POINTER) != 0 {
        r.remove_bits(OFFSET_TABLEBITS as u32)?;
        let sub_start = ((entry >> HUFFDEC_RESULT_SHIFT) & 0xFFFF) as usize;
        let sub_bits = entry & HUFFDEC_LENGTH_MASK;
        entry = offset_table[sub_start + r.bits(sub_bits) as usize];
    }
    if (entry & HUFFDEC_INVALID) != 0 {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    r.remove_bits(entry & HUFFDEC_LENGTH_MASK)?;

    let res = entry >> HUFFDEC_RESULT_SHIFT;
    let base = res & HUFFDEC_OFFSET_BASE_MASK;
    let extra_bits = res >> HUFFDEC_EXTRA_OFFSET_BITS_SHIFT;
    let offset = (base + r.pop_bits(extra_bits)?) as usize;

    if offset == 0 || offset > copy.out_pos || copy.out_pos + copy.length > dst.len() {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }

    let src_pos = copy.out_pos - offset;
    let dst_pos = copy.out_pos;
    let len = copy.length;
    if offset >= len {
        if len <= 16 {
            // Fast inline copy for short non-overlapping matches (avoids libc memmove call).
            for k in 0..len {
                dst[dst_pos + k] = dst[src_pos + k];
            }
        } else {
            dst.copy_within(src_pos..src_pos + len, dst_pos);
        }
    } else if offset == 1 {
        let b = dst[src_pos];
        dst[dst_pos..dst_pos + len].fill(b);
    } else {
        // Overlapping LZ77 copy: copy in doubling chunks after the initial period.
        dst.copy_within(src_pos..src_pos + offset, dst_pos);
        let mut copied = offset;
        while copied < len {
            let step = copied.min(len - copied);
            dst.copy_within(dst_pos..dst_pos + step, dst_pos + copied);
            copied += step;
        }
    }
    Ok(())
}

/// Decompress one GDeflate v1 tile (up to 64 KiB) into `dst`.
///
/// On `Ok(n)`, every byte in `dst[..dst.len()]` has been initialized (and `n == dst.len()`).
fn decompress_gdeflate_tile(tile_src: &[u8], dst: &mut [MaybeUninit<u8>]) -> Result<usize, i32> {
    TILE_SCRATCH.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let scratch = borrow.get_or_insert_with(TileDecodeScratch::new);
        decompress_gdeflate_tile_with_scratch(tile_src, dst, scratch)
    })
}

fn decompress_gdeflate_tile_with_scratch(
    tile_src: &[u8],
    dst: &mut [MaybeUninit<u8>],
    scratch: &mut TileDecodeScratch,
) -> Result<usize, i32> {
    if tile_src.is_empty() {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }

    let mut r = GDeflateReader::new(tile_src);
    let mut out_pos = 0usize;

    loop {
        r.reset();

        let is_final = r.pop_bits(1)? != 0;
        let btype = r.pop_bits(2)?;
        r.ensure_bits_32();

        match btype {
            DEFLATE_BLOCKTYPE_UNCOMPRESSED => {
                let len = r.pop_bits(16)? as usize;
                if len > dst.len() - out_pos {
                    return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                }
                for _ in 0..len {
                    dst[out_pos].write(r.pop_bits(8)? as u8);
                    out_pos += 1;
                    r.advance();
                }
                // Match libdeflate/GDeflate block_done refill pass across all 32 lanes.
                for _ in 0..NUM_STREAMS {
                    r.advance();
                }
            }
            DEFLATE_BLOCKTYPE_STATIC_HUFFMAN | DEFLATE_BLOCKTYPE_DYNAMIC_HUFFMAN => {
                let (litlen_table, offset_table): (
                    &[u32; LITLEN_ENOUGH],
                    &[u32; OFFSET_ENOUGH],
                ) = if btype == DEFLATE_BLOCKTYPE_STATIC_HUFFMAN {
                    let st = static_decode_tables();
                    (&st.litlen, &st.offset)
                } else {
                    let num_litlen = r.pop_bits(5)? as usize + 257;
                    let num_offset = r.pop_bits(5)? as usize + 1;
                    let num_precode = r.pop_bits(4)? as usize + 4;
                    r.ensure_bits_32();

                    let mut precode_lens = [0u8; DEFLATE_NUM_PRECODE_SYMS];
                    for &sym in &PRECODE_LENS_ORDER[..num_precode] {
                        precode_lens[sym] = r.pop_bits(3)? as u8;
                        r.advance();
                    }
                    if !build_decode_table(
                        &mut scratch.precode_table,
                        &precode_lens,
                        &PRECODE_DECODE_RESULTS,
                        PRECODE_TABLEBITS,
                        DEFLATE_MAX_PRE_CODEWORD_LEN,
                        false,
                    ) {
                        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                    }

                    r.reset();
                    let total_lens = num_litlen + num_offset;
                    let mut lens = [0u8; DEFLATE_NUM_LITLEN_SYMS + DEFLATE_NUM_OFFSET_SYMS];
                    let mut i = 0usize;
                    while i < total_lens {
                        let entry = scratch.precode_table
                            [r.bits_const::<{ PRECODE_TABLEBITS as u32 }>()];
                        r.remove_bits(entry & HUFFDEC_LENGTH_MASK)?;
                        let presym = (entry >> HUFFDEC_RESULT_SHIFT) as usize;
                        if presym < 16 {
                            lens[i] = presym as u8;
                            i += 1;
                        } else if presym == 16 {
                            if i == 0 {
                                return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                            }
                            let rep_val = lens[i - 1];
                            let rep = 3 + r.pop_bits(2)? as usize;
                            if i + rep > total_lens {
                                return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                            }
                            lens[i..i + rep].fill(rep_val);
                            i += rep;
                        } else if presym == 17 {
                            let rep = 3 + r.pop_bits(3)? as usize;
                            if i + rep > total_lens {
                                return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                            }
                            lens[i..i + rep].fill(0);
                            i += rep;
                        } else if presym == 18 {
                            let rep = 11 + r.pop_bits(7)? as usize;
                            if i + rep > total_lens {
                                return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                            }
                            lens[i..i + rep].fill(0);
                            i += rep;
                        } else {
                            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                        }
                        r.advance();
                    }

                    // EOB symbol (256) must be present in every Huffman block.
                    if lens[DEFLATE_END_OF_BLOCK] == 0 {
                        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                    }
                    if !build_decode_table(
                        &mut scratch.dyn_offset,
                        &lens[num_litlen..total_lens],
                        &OFFSET_DECODE_RESULTS,
                        OFFSET_TABLEBITS,
                        DEFLATE_MAX_CODEWORD_LEN,
                        true,
                    ) {
                        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                    }
                    if !build_decode_table(
                        &mut scratch.dyn_litlen,
                        &lens[..num_litlen],
                        &LITLEN_DECODE_RESULTS,
                        LITLEN_TABLEBITS,
                        DEFLATE_MAX_CODEWORD_LEN,
                        false,
                    ) {
                        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                    }
                    (&scratch.dyn_litlen, &scratch.dyn_offset)
                };

                r.reset();
                loop {
                    if !r.is_copy_active() {
                        let mut entry =
                            litlen_table[r.bits_const::<{ LITLEN_TABLEBITS as u32 }>()];
                        if (entry & HUFFDEC_SUBTABLE_POINTER) != 0 {
                            r.remove_bits(LITLEN_TABLEBITS as u32)?;
                            let sub_start = ((entry >> HUFFDEC_RESULT_SHIFT) & 0xFFFF) as usize;
                            let sub_bits = entry & HUFFDEC_LENGTH_MASK;
                            entry = litlen_table[sub_start + r.bits(sub_bits) as usize];
                        }
                        if (entry & HUFFDEC_INVALID) != 0 {
                            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                        }
                        r.remove_bits(entry & HUFFDEC_LENGTH_MASK)?;

                        if (entry & HUFFDEC_LITERAL) != 0 {
                            if out_pos == dst.len() {
                                return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                            }
                            dst[out_pos].write((entry >> HUFFDEC_RESULT_SHIFT) as u8);
                            out_pos += 1;
                            r.advance();
                            continue;
                        }

                        let res = entry >> HUFFDEC_RESULT_SHIFT;
                        let base = (res >> HUFFDEC_LENGTH_BASE_SHIFT) as usize;
                        if base == 0 {
                            // Symbol 256: end-of-block. Do NOT advance before block_done.
                            break;
                        }
                        let extra_bits = res & HUFFDEC_EXTRA_LENGTH_BITS_MASK;
                        let length = base + r.pop_bits(extra_bits)? as usize;
                        if length > dst.len() - out_pos {
                            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                        }
                        r.store_copy(length, out_pos);
                        out_pos += length;
                    } else {
                        do_deferred_copy(&mut r, offset_table, dst)?;
                        r.copy_complete();
                    }
                    r.advance();
                }

                // Drain all pending deferred copies in round-robin order starting from current idx.
                for _ in 0..NUM_STREAMS {
                    if r.is_copy_active() {
                        do_deferred_copy(&mut r, offset_table, dst)?;
                        r.copy_complete();
                    }
                    r.advance();
                }
                if r.is_copy != 0 {
                    return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
                }
            }
            _ => return Err(E_DSTORAGE_DECOMPRESSION_ERROR),
        }

        if is_final {
            break;
        }
    }

    if out_pos != dst.len() {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    Ok(out_pos)
}

// ============================================================================
// GDeflate v1 32-stream compressor (Static Huffman + LZ77 + Uncompressed)
// ============================================================================

struct StaticEncodeTables {
    litlen_code: [u16; DEFLATE_NUM_LITLEN_SYMS],
    litlen_len: [u8; DEFLATE_NUM_LITLEN_SYMS],
    offset_code: [u16; DEFLATE_NUM_OFFSET_SYMS],
    offset_len: [u8; DEFLATE_NUM_OFFSET_SYMS],
}

fn bit_reverse(mut v: u16, bits: u8) -> u16 {
    let mut r = 0u16;
    for _ in 0..bits {
        r = (r << 1) | (v & 1);
        v >>= 1;
    }
    r
}

fn static_encode_tables() -> &'static StaticEncodeTables {
    static STATIC_ENC: OnceLock<StaticEncodeTables> = OnceLock::new();
    STATIC_ENC.get_or_init(|| {
        let mut litlen_len = [0u8; DEFLATE_NUM_LITLEN_SYMS];
        for l in &mut litlen_len[0..144] {
            *l = 8;
        }
        for l in &mut litlen_len[144..256] {
            *l = 9;
        }
        for l in &mut litlen_len[256..280] {
            *l = 7;
        }
        for l in &mut litlen_len[280..288] {
            *l = 8;
        }

        let mut bl_count = [0u16; 16];
        for &l in &litlen_len {
            bl_count[l as usize] += 1;
        }
        let mut next_code = [0u16; 16];
        let mut code = 0u16;
        for bits in 1..=15 {
            code = (code + bl_count[bits - 1]) << 1;
            next_code[bits] = code;
        }
        let mut litlen_code = [0u16; DEFLATE_NUM_LITLEN_SYMS];
        for sym in 0..DEFLATE_NUM_LITLEN_SYMS {
            let l = litlen_len[sym];
            litlen_code[sym] = bit_reverse(next_code[l as usize], l);
            next_code[l as usize] += 1;
        }

        let offset_len = [5u8; DEFLATE_NUM_OFFSET_SYMS];
        let mut offset_code = [0u16; DEFLATE_NUM_OFFSET_SYMS];
        for sym in 0..DEFLATE_NUM_OFFSET_SYMS {
            offset_code[sym] = bit_reverse(sym as u16, 5);
        }

        StaticEncodeTables {
            litlen_code,
            litlen_len,
            offset_code,
            offset_len,
        }
    })
}

/// 32-stream GDeflate v1 packet writer mirroring `NVIDIA/libdeflate`'s
/// `deflate_output_bitstream` serialization order.
struct GDeflateWriter {
    out: Vec<u8>,
    bitbuf: [u64; NUM_STREAMS],
    bitcount: [u32; NUM_STREAMS],
    write_off: [usize; NUM_STREAMS],
    next_off: [Option<usize>; NUM_STREAMS],
    input_bitcount: [u32; NUM_STREAMS],
    idx: usize,
}

impl GDeflateWriter {
    fn new(capacity: usize) -> Self {
        let mut out = Vec::with_capacity(capacity.max(NUM_STREAMS * 4));
        let mut write_off = [0usize; NUM_STREAMS];
        for (n, slot) in write_off.iter_mut().enumerate() {
            *slot = n * 4;
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        Self {
            out,
            bitbuf: [0; NUM_STREAMS],
            bitcount: [0; NUM_STREAMS],
            write_off,
            next_off: [None; NUM_STREAMS],
            input_bitcount: [BITS_PER_PACKET; NUM_STREAMS],
            idx: 0,
        }
    }

    #[inline(always)]
    fn reset(&mut self) {
        self.idx = 0;
    }

    #[inline(always)]
    fn advance(&mut self) -> u32 {
        self.idx = (self.idx + 1) & (NUM_STREAMS - 1);
        u32::from(self.idx == 0)
    }

    #[inline(always)]
    fn flush_bitpacket(&mut self) {
        let i = self.idx;
        let off = self.write_off[i];
        self.out[off..off + 4].copy_from_slice(&(self.bitbuf[i] as u32).to_le_bytes());
        self.bitbuf[i] >>= BITS_PER_PACKET;
        self.bitcount[i] = self.bitcount[i].saturating_sub(BITS_PER_PACKET);
        if let Some(next) = self.next_off[i].take() {
            self.write_off[i] = next;
        }
    }

    #[inline(always)]
    fn add_bits(&mut self, bits: u64, num_bits: u32) {
        if num_bits == 0 {
            return;
        }
        let i = self.idx;
        self.bitbuf[i] |= bits << self.bitcount[i];
        self.bitcount[i] += num_bits;
        self.input_bitcount[i] -= num_bits;

        if self.bitcount[i] >= LOW_WATERMARK_BITS {
            self.flush_bitpacket();
        }
        if self.input_bitcount[i] < LOW_WATERMARK_BITS && self.next_off[i].is_none() {
            let off = self.out.len();
            self.out.extend_from_slice(&0u32.to_le_bytes());
            self.next_off[i] = Some(off);
            self.input_bitcount[i] += BITS_PER_PACKET;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        for _ in 0..NUM_STREAMS {
            self.flush_bitpacket();
            self.advance();
        }
        self.out
    }
}

#[derive(Clone, Copy, Default)]
struct PendingEncCopy {
    round: u32,
    offset_bits: u32,
    offset_bitcount: u32,
}

#[inline]
fn length_to_slot(len: usize) -> usize {
    if len <= 10 {
        len - 3
    } else if len <= 258 {
        for slot in 8..28 {
            let base = LENGTH_BASE[slot] as usize;
            let span = 1usize << LENGTH_EXTRA_BITS[slot];
            if len < base + span {
                return slot;
            }
        }
        28
    } else {
        28
    }
}

#[inline]
fn offset_to_slot(offset: usize) -> usize {
    debug_assert!((1..=GDEFLATE_TILE_SIZE).contains(&offset));
    if offset <= 4 {
        offset - 1
    } else {
        let v = (offset - 1) as u32;
        let msb = 31 - v.leading_zeros() as usize;
        let slot = (msb << 1) + ((v >> (msb - 1)) as usize & 1);
        debug_assert!(slot < DEFLATE_NUM_OFFSET_SYMS);
        slot
    }
}

enum Token {
    Lit(u8),
    Match { len: u16, dist: u32 },
}

fn lz77_tokenize(src: &[u8], max_chain: usize) -> Vec<Token> {
    const HASH_BITS: usize = 14;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    let mut head = [u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; src.len()];
    let mut tokens = Vec::with_capacity(src.len() / 2 + 16);

    let hash3 = |p: usize| -> usize {
        let v = (src[p] as u32) | ((src[p + 1] as u32) << 8) | ((src[p + 2] as u32) << 16);
        ((v.wrapping_mul(0x1E35_A7BD)) >> (32 - HASH_BITS)) as usize
    };

    let n = src.len();
    let mut pos = 0usize;
    while pos < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if pos + 3 <= n && max_chain > 0 {
            let h = hash3(pos);
            let mut cur = head[h];
            prev[pos] = cur;
            head[h] = pos as u32;

            let max_len = (n - pos).min(65535);
            let mut steps = 0usize;
            while cur != u32::MAX && steps < max_chain {
                let cand = cur as usize;
                let dist = pos - cand;
                if dist == 0 || dist > GDEFLATE_TILE_SIZE {
                    break;
                }
                if best_len < 3
                    || (cand + best_len < n
                        && src[cand + best_len] == src[pos + best_len]
                        && src[cand] == src[pos])
                {
                    let mut mlen = 0usize;
                    while mlen < max_len && src[cand + mlen] == src[pos + mlen] {
                        mlen += 1;
                    }
                    if mlen >= 3 && mlen > best_len {
                        best_len = mlen;
                        best_dist = dist;
                        if best_len >= 128 || best_len == max_len {
                            break;
                        }
                    }
                }
                cur = prev[cand];
                steps += 1;
            }
        }

        if best_len >= 3 {
            tokens.push(Token::Match {
                len: best_len as u16,
                dist: best_dist as u32,
            });
            // Insert interior positions into hash table for moderate chains.
            let insert_limit = (pos + best_len).min(n.saturating_sub(2));
            if max_chain > 1 {
                for p in (pos + 1)..insert_limit {
                    let h = hash3(p);
                    prev[p] = head[h];
                    head[h] = p as u32;
                }
            }
            pos += best_len;
        } else {
            tokens.push(Token::Lit(src[pos]));
            pos += 1;
        }
    }
    tokens
}

fn encode_tile_uncompressed(src: &[u8]) -> Vec<u8> {
    let mut w = GDeflateWriter::new(src.len() + 256);
    let mut off = 0usize;
    loop {
        let rem = src.len() - off;
        let chunk_len = rem.min(u16::MAX as usize);
        let is_final = off + chunk_len == src.len();
        w.reset();
        w.add_bits(u64::from(is_final), 1);
        w.add_bits(DEFLATE_BLOCKTYPE_UNCOMPRESSED as u64, 2);
        w.add_bits(chunk_len as u64, 16);
        for &b in &src[off..off + chunk_len] {
            w.add_bits(b as u64, 8);
            w.advance();
        }
        off += chunk_len;
        if is_final {
            break;
        }
    }
    w.finish()
}

fn encode_tile_static_huffman(src: &[u8], tokens: &[Token]) -> Vec<u8> {
    let enc = static_encode_tables();
    let mut w = GDeflateWriter::new(src.len() + 256);
    w.reset();
    w.add_bits(1, 1); // BFINAL = 1
    w.add_bits(DEFLATE_BLOCKTYPE_STATIC_HUFFMAN as u64, 2);

    let mut copies = [PendingEncCopy::default(); NUM_STREAMS];
    let mut round = 1u32;

    let write_prev_round_copies =
        |w: &mut GDeflateWriter, copies: &mut [PendingEncCopy; NUM_STREAMS], mut round: u32| {
            while round > 1 && copies[w.idx].round == round - 1 {
                let c = copies[w.idx];
                copies[w.idx].round = 0;
                w.add_bits(c.offset_bits as u64, c.offset_bitcount);
                round += w.advance();
            }
            round
        };

    w.reset();
    for tok in tokens {
        round = write_prev_round_copies(&mut w, &mut copies, round);
        match *tok {
            Token::Lit(b) => {
                let sym = b as usize;
                w.add_bits(enc.litlen_code[sym] as u64, enc.litlen_len[sym] as u32);
                round += w.advance();
            }
            Token::Match { len, dist } => {
                let lslot = length_to_slot(len as usize);
                let lsym = 257 + lslot;
                w.add_bits(enc.litlen_code[lsym] as u64, enc.litlen_len[lsym] as u32);
                let lextra = LENGTH_EXTRA_BITS[lslot] as u32;
                if lextra > 0 {
                    w.add_bits((len - LENGTH_BASE[lslot]) as u64, lextra);
                }

                let oslot = offset_to_slot(dist as usize);
                let ocode = enc.offset_code[oslot] as u32;
                let olen = enc.offset_len[oslot] as u32;
                let oextra = OFFSET_EXTRA_BITS[oslot] as u32;
                let obits = ocode | ((dist - OFFSET_BASE[oslot]) << olen);
                copies[w.idx] = PendingEncCopy {
                    round,
                    offset_bits: obits,
                    offset_bitcount: olen + oextra,
                };
                round += w.advance();
            }
        }
    }

    round = write_prev_round_copies(&mut w, &mut copies, round);
    // Write EOB symbol 256
    w.add_bits(
        enc.litlen_code[DEFLATE_END_OF_BLOCK] as u64,
        enc.litlen_len[DEFLATE_END_OF_BLOCK] as u32,
    );
    round += w.advance();

    // Flush pending tail copies in exact GDeflate round-robin order
    let split = w.idx;
    for (n, c) in copies.iter().enumerate().skip(split) {
        if round > 1 && c.round == round - 1 {
            w.idx = n;
            w.add_bits(c.offset_bits as u64, c.offset_bitcount);
        }
    }
    for (n, c) in copies.iter().enumerate().take(split) {
        if c.round == round {
            w.idx = n;
            w.add_bits(c.offset_bits as u64, c.offset_bitcount);
        }
    }
    w.finish()
}

fn compress_gdeflate_tile(src: &[u8], compression_setting: i32) -> Vec<u8> {
    let max_chain = match compression_setting {
        DSTORAGE_COMPRESSION_FASTEST => 4,
        DSTORAGE_COMPRESSION_BEST_RATIO => 32,
        _ => 12,
    };
    let tokens = lz77_tokenize(src, max_chain);
    let huff = encode_tile_static_huffman(src, &tokens);
    let uncomp_est = src.len() + 140;
    if huff.len() <= uncomp_est {
        huff
    } else {
        let stored = encode_tile_uncompressed(src);
        if stored.len() < huff.len() {
            stored
        } else {
            huff
        }
    }
}

// ============================================================================
// TileStream container parsing, compression, and decompression
// ============================================================================

struct GDeflateHeader {
    num_tiles: usize,
    last_tile_uncomp: usize,
    total_uncomp: usize,
    data_start: usize,
}

fn parse_gdeflate_header(src: &[u8]) -> Result<GDeflateHeader, i32> {
    if src.len() < GDEFLATE_HEADER_SIZE {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    let id = src[0];
    let magic = src[1];
    if id != GDEFLATE_ID || magic != GDEFLATE_MAGIC {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    let num_tiles = le_u16(src, 2).ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)? as usize;
    let bitfield = le_u32(src, 4).ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?;
    let tile_size_idx = bitfield & 0x3;
    let last_tile_size_field = ((bitfield >> 2) & 0x3_FFFF) as usize;
    let reserved = bitfield >> 20;

    if reserved != 0 || tile_size_idx != GDEFLATE_TILE_SIZE_IDX_64K {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    if last_tile_size_field >= GDEFLATE_TILE_SIZE {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    if num_tiles == 0 {
        if last_tile_size_field != 0 {
            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
        }
        return Ok(GDeflateHeader {
            num_tiles: 0,
            last_tile_uncomp: 0,
            total_uncomp: 0,
            data_start: GDEFLATE_HEADER_SIZE,
        });
    }
    let table_bytes = num_tiles
        .checked_mul(4)
        .ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?;
    let data_start = GDEFLATE_HEADER_SIZE
        .checked_add(table_bytes)
        .ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?;
    if src.len() < data_start {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    let last_tile_uncomp = if last_tile_size_field == 0 {
        GDEFLATE_TILE_SIZE
    } else {
        last_tile_size_field
    };
    let total_uncomp = (num_tiles - 1)
        .checked_mul(GDEFLATE_TILE_SIZE)
        .and_then(|v| v.checked_add(last_tile_uncomp))
        .ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?;
    Ok(GDeflateHeader {
        num_tiles,
        last_tile_uncomp,
        total_uncomp,
        data_start,
    })
}

/// Conservative upper bound on the compressed byte length of a GDeflate v1 stream.
pub fn compress_gdeflate_bound(uncompressed_size: usize) -> usize {
    if uncompressed_size == 0 {
        return GDEFLATE_HEADER_SIZE;
    }
    let num_tiles = uncompressed_size.div_ceil(GDEFLATE_TILE_SIZE);
    // Each tile worst case: stored block(s) + 32 initial 4-byte packets + 32 tail packets + overhead.
    GDEFLATE_HEADER_SIZE
        .saturating_add(num_tiles.saturating_mul(4 + 512))
        .saturating_add(uncompressed_size)
}

/// Compress `src` into a Microsoft GDeflate v1 `TileStream` using 64 KiB tiles
/// with 32-way interleaved Deflate64 bitstreams.
pub fn compress_gdeflate(src: &[u8], compression_setting: i32) -> Result<Vec<u8>, i32> {
    if src.is_empty() {
        let mut out = Vec::with_capacity(GDEFLATE_HEADER_SIZE);
        out.push(GDEFLATE_ID);
        out.push(GDEFLATE_MAGIC);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&GDEFLATE_TILE_SIZE_IDX_64K.to_le_bytes());
        return Ok(out);
    }
    let num_tiles = src.len().div_ceil(GDEFLATE_TILE_SIZE);
    let num_tiles_u16 = u16::try_from(num_tiles).map_err(|_| E_INVALIDARG)?;
    let mut tile_offsets = vec![0u32; num_tiles];
    let mut tile_data = Vec::with_capacity(src.len().min(GDEFLATE_TILE_SIZE * 4));
    for (i, chunk) in src.chunks(GDEFLATE_TILE_SIZE).enumerate() {
        let rel_off = u32::try_from(tile_data.len()).map_err(|_| E_INVALIDARG)?;
        let comp = compress_gdeflate_tile(chunk, compression_setting);
        if i > 0 {
            tile_offsets[i] = rel_off;
        }
        if i + 1 == num_tiles {
            tile_offsets[0] = u32::try_from(comp.len()).map_err(|_| E_INVALIDARG)?;
        }
        tile_data.extend_from_slice(&comp);
    }
    let last_len = src.len() - (num_tiles - 1) * GDEFLATE_TILE_SIZE;
    let last_tile_field = if last_len == GDEFLATE_TILE_SIZE {
        0u32
    } else {
        last_len as u32
    };
    let bitfield = (GDEFLATE_TILE_SIZE_IDX_64K & 0x3) | ((last_tile_field & 0x3_FFFF) << 2);

    let mut out = Vec::with_capacity(GDEFLATE_HEADER_SIZE + num_tiles * 4 + tile_data.len());
    out.push(GDEFLATE_ID);
    out.push(GDEFLATE_MAGIC);
    out.extend_from_slice(&num_tiles_u16.to_le_bytes());
    out.extend_from_slice(&bitfield.to_le_bytes());
    for off in tile_offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }
    out.extend_from_slice(&tile_data);
    Ok(out)
}

/// Minimum number of independent 64 KiB tiles before fanning out across
/// `dstorage_pool()` workers (below 4 tiles = <= 192 KiB, inline decode avoids
/// synchronization overhead).
const PARALLEL_TILE_THRESHOLD: usize = 4;

/// Validate tile offset table and decode all tiles into `out[..hdr.total_uncomp]`,
/// fanning out across the shared DirectStorage worker pool for multi-tile streams.
///
/// On `Ok(n)`, `n == hdr.total_uncomp` and every byte in `out[..hdr.total_uncomp]`
/// has been initialized.
fn decompress_gdeflate_tiles_into(
    src: &[u8],
    hdr: &GDeflateHeader,
    out: &mut [MaybeUninit<u8>],
) -> Result<usize, i32> {
    if hdr.num_tiles == 0 {
        return Ok(0);
    }
    debug_assert!(out.len() >= hdr.total_uncomp);

    let read_tile_entry = |idx: usize| -> Result<u32, i32> {
        let off = GDEFLATE_HEADER_SIZE + idx * 4;
        le_u32(src, off).ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)
    };
    let last_tile_comp_size = read_tile_entry(0)? as usize;

    // Validate every tile's compressed byte range upfront so corrupt headers
    // fail immediately without spawning parallel work.
    let mut ranges: Vec<(usize, usize, usize)> = Vec::with_capacity(hdr.num_tiles);
    for i in 0..hdr.num_tiles {
        let rel_start = if i == 0 {
            0usize
        } else {
            read_tile_entry(i)? as usize
        };
        let rel_end = if i + 1 < hdr.num_tiles {
            read_tile_entry(i + 1)? as usize
        } else {
            rel_start
                .checked_add(last_tile_comp_size)
                .ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?
        };
        if rel_start >= rel_end {
            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
        }
        let abs_start = hdr
            .data_start
            .checked_add(rel_start)
            .ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?;
        let abs_end = hdr
            .data_start
            .checked_add(rel_end)
            .ok_or(E_DSTORAGE_DECOMPRESSION_ERROR)?;
        if abs_end > src.len() {
            return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
        }
        let tile_uncomp_len = if i + 1 < hdr.num_tiles {
            GDEFLATE_TILE_SIZE
        } else {
            hdr.last_tile_uncomp
        };
        ranges.push((abs_start, abs_end, tile_uncomp_len));
    }

    if hdr.num_tiles < PARALLEL_TILE_THRESHOLD {
        for (i, &(abs_start, abs_end, tile_uncomp_len)) in ranges.iter().enumerate() {
            let tile_src = &src[abs_start..abs_end];
            let out_off = i * GDEFLATE_TILE_SIZE;
            let tile_dst = &mut out[out_off..out_off + tile_uncomp_len];
            let written = decompress_gdeflate_tile(tile_src, tile_dst)?;
            if written != tile_uncomp_len {
                return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
            }
        }
        return Ok(hdr.total_uncomp);
    }

    // Parallel multi-tile decode: each tile `i` owns a strictly disjoint slice
    // `out[i * GDEFLATE_TILE_SIZE .. i * GDEFLATE_TILE_SIZE + tile_uncomp_len]`.
    let out_base = out.as_mut_ptr() as usize;
    let first_err = AtomicI32::new(0);
    let ranges_ref = &ranges;
    let first_err_ref = &first_err;

    dstorage_pool().run_scoped(hdr.num_tiles, &move |i| {
        if first_err_ref.load(Ordering::Relaxed) != 0 {
            return;
        }
        let (abs_start, abs_end, tile_uncomp_len) = ranges_ref[i];
        let tile_src = &src[abs_start..abs_end];
        let out_off = i * GDEFLATE_TILE_SIZE;
        // SAFETY: `i` is unique per task in `0..hdr.num_tiles`, each tile occupies
        // `[i * 65536 .. i * 65536 + tile_uncomp_len]` with `tile_uncomp_len <= 65536`
        // and `out_off + tile_uncomp_len <= hdr.total_uncomp <= out.len()`, so all
        // mutable slices are strictly non-overlapping and live for the entire `run_scoped`.
        let tile_dst = unsafe {
            std::slice::from_raw_parts_mut(
                (out_base as *mut MaybeUninit<u8>).add(out_off),
                tile_uncomp_len,
            )
        };
        match decompress_gdeflate_tile(tile_src, tile_dst) {
            Ok(written) if written == tile_uncomp_len => {}
            Ok(_) => {
                let _ = first_err_ref.compare_exchange(
                    0,
                    E_DSTORAGE_DECOMPRESSION_ERROR,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            }
            Err(hr) => {
                let _ = first_err_ref.compare_exchange(0, hr, Ordering::AcqRel, Ordering::Relaxed);
            }
        }
    });

    let err = first_err.load(Ordering::Acquire);
    if err != 0 {
        return Err(err);
    }
    Ok(hdr.total_uncomp)
}

/// Decompress a Microsoft GDeflate v1 `TileStream` into a recycled [`PooledBuf`].
/// Writes directly into uninitialized pooled storage without prior zero-fill,
/// promoting to [`PooledBuf`] only after every tile writes its exact expected length.
pub(super) fn decompress_gdeflate_to_pooled(src: &[u8]) -> Result<PooledBuf, i32> {
    let hdr = parse_gdeflate_header(src)?;
    if hdr.num_tiles == 0 {
        return Ok(PooledBuf::empty());
    }
    let mut out = PooledBuf::acquire_uninit(hdr.total_uncomp);
    let written = decompress_gdeflate_tiles_into(src, &hdr, out.as_mut_uninit())?;
    debug_assert_eq!(written, hdr.total_uncomp);
    // SAFETY: `decompress_gdeflate_tiles_into` succeeded only after every tile
    // initialized its full contiguous range covering `0..hdr.total_uncomp`.
    Ok(unsafe { out.assume_init() })
}

/// Decompress a Microsoft GDeflate v1 `TileStream` into a newly allocated `Vec<u8>`.
/// Never falls back to `memcpy` on corrupt streams.
pub fn decompress_gdeflate_to_vec(src: &[u8]) -> Result<Vec<u8>, i32> {
    let hdr = parse_gdeflate_header(src)?;
    if hdr.num_tiles == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(hdr.total_uncomp);
    let written = decompress_gdeflate_tiles_into(
        src,
        &hdr,
        &mut out.spare_capacity_mut()[..hdr.total_uncomp],
    )?;
    debug_assert_eq!(written, hdr.total_uncomp);
    // SAFETY: `decompress_gdeflate_tiles_into` initialized all `hdr.total_uncomp` bytes.
    unsafe {
        out.set_len(hdr.total_uncomp);
    }
    Ok(out)
}

/// Decompress a Microsoft GDeflate v1 `TileStream` into `dst` atomically.
/// On any failure, `dst` is left untouched and an error `HRESULT` is returned.
pub fn decompress_gdeflate(src: &[u8], dst: &mut [u8]) -> Result<usize, i32> {
    let hdr = parse_gdeflate_header(src)?;
    if hdr.total_uncomp > dst.len() {
        return Err(E_DSTORAGE_DECOMPRESSION_ERROR);
    }
    if hdr.num_tiles == 0 {
        return Ok(0);
    }
    let decompressed = decompress_gdeflate_to_pooled(src)?;
    dst[..decompressed.len()].copy_from_slice(&decompressed);
    Ok(decompressed.len())
}

// ============================================================================
// IDStorageCompressionCodec (IUnknown + CompressBuffer + DecompressBuffer + CompressBufferBound)
// ============================================================================

struct CompressionCodecObj;

unsafe extern "win64" fn ds_codec_qi(
    this: *mut ComObj<CompressionCodecObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    qi_helper(this, riid, ppv, CODEC_IIDS)
}

unsafe extern "win64" fn ds_codec_compress_buffer(
    _this: *mut c_void,
    uncompressed: *const u8,
    uncompressed_size: usize,
    setting: i32,
    compressed: *mut u8,
    compressed_buf_size: usize,
    compressed_size_out: *mut usize,
) -> i32 {
    if compressed_size_out.is_null() {
        return E_INVALIDARG;
    }
    wr(compressed_size_out, 0);
    if (uncompressed_size > 0 && uncompressed.is_null())
        || (compressed_buf_size > 0 && compressed.is_null())
    {
        return E_INVALIDARG;
    }
    let src = if uncompressed_size == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(uncompressed, uncompressed_size)
    };
    let out = match compress_gdeflate(src, setting) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if out.len() > compressed_buf_size {
        return E_INVALIDARG;
    }
    if !out.is_empty() {
        std::ptr::copy_nonoverlapping(out.as_ptr(), compressed, out.len());
    }
    wr(compressed_size_out, out.len());
    S_OK
}

unsafe extern "win64" fn ds_codec_decompress_buffer(
    _this: *mut c_void,
    compressed: *const u8,
    compressed_size: usize,
    uncompressed: *mut u8,
    uncompressed_buf_size: usize,
    uncompressed_size_out: *mut usize,
) -> i32 {
    if uncompressed_size_out.is_null() {
        return E_INVALIDARG;
    }
    wr(uncompressed_size_out, 0);
    if (compressed_size > 0 && compressed.is_null())
        || (uncompressed_buf_size > 0 && uncompressed.is_null())
    {
        return E_INVALIDARG;
    }
    let src = if compressed_size == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(compressed, compressed_size)
    };
    let dst = if uncompressed_buf_size == 0 {
        &mut [][..]
    } else {
        std::slice::from_raw_parts_mut(uncompressed, uncompressed_buf_size)
    };
    match decompress_gdeflate(src, dst) {
        Ok(written) => {
            wr(uncompressed_size_out, written);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ds_codec_compress_buffer_bound(
    _this: *mut c_void,
    uncompressed_size: usize,
) -> usize {
    compress_gdeflate_bound(uncompressed_size)
}

fn codec_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ds_codec_qi as *const () as usize,
            com_add_ref::<CompressionCodecObj> as *const () as usize,
            com_release::<CompressionCodecObj> as *const () as usize,
            ds_codec_compress_buffer as *const () as usize,
            ds_codec_decompress_buffer as *const () as usize,
            ds_codec_compress_buffer_bound as *const () as usize,
        ]
    })
}

pub(super) fn create_compression_codec() -> usize {
    ComObj::new(codec_vtable(), CompressionCodecObj) as usize
}
