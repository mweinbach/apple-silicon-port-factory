//! Clean-room native ARM64/Rust Bink 2 (`KB2f`..`KB2n`, integer path) video decoder.
//!
//! Decodes multi-slice macroblock frames (32x32 luma/alpha/HDR, 16x16 Cr/Cb) into
//! caller-registered planar frame buffers (`Y`, `cR`, `cB`, optional `A`, optional `H`).

use super::dsp::{
    add_clamp_16x8, avg_16x8_pavgb, avg_32x8_pavgb, avg_8x8_pavgb, clamp_store_16x8, copy_16x16,
    copy_16x8, deblock_horiz_16, deblock_vert_8, idct8x8, idct8x8_dc, mc_chroma_8x8, mc_luma_16x16,
    smooth_dc_pair, smooth_inter_horiz, smooth_inter_vert,
};
use super::tables::{
    AC_COUNT, AC_RUN, AC_VLC1, AC_VLC2, CBP4_DEFAULT, DC_QUANT, DEBLOCK_LUT_A, DEBLOCK_LUT_B,
    DEBLOCK_LUT_C, MV_CLAMP, MV_VLC, QDELTA_LUT, QMAT_INTER, QMAT_INTRA_CHROMA, QMAT_INTRA_LUMA,
    SLICE_COUNT, ZIGZAG_U8,
};

/// Planar destination/reference view for one Bink 2 frame decode.
pub struct FramePlanes<'a> {
    pub ya_width: usize,
    pub ya_height: usize,
    pub ya_pitch: usize,
    pub crcb_pitch: usize,
    pub dst_y: &'a mut [u8],
    pub dst_cr: &'a mut [u8],
    pub dst_cb: &'a mut [u8],
    pub dst_a: Option<&'a mut [u8]>,
    pub dst_h: Option<&'a mut [u8]>,
    pub ref_y: &'a [u8],
    pub ref_cr: &'a [u8],
    pub ref_cb: &'a [u8],
    pub ref_a: Option<&'a [u8]>,
    pub ref_h: Option<&'a [u8]>,
}

/// Slice partitioning for a Bink 2 video stream (`compute_slices`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliceInfo {
    pub num_slices: u32,
    pub slice_ends: [u32; 8],
}

/// Compute slice count and per-slice ending Y rows (multiples of 32) from the
/// Bink fourCC, open flags, and display dimensions.
pub fn compute_slices(fourcc: u32, open_flags: u32, _width: u32, height: u32) -> SliceInfo {
    let mut info = SliceInfo {
        num_slices: 1,
        slice_ends: [0; 8],
    };
    let kb2f = u32::from_le_bytes(*b"KB2f");
    let kb2g = u32::from_le_bytes(*b"KB2g");
    if fourcc == kb2f {
        info.num_slices = 2;
        let mid = ((height.wrapping_add(32)) >> 1) & !31;
        info.slice_ends[0] = mid;
        if mid != height {
            info.slice_ends[1] = height;
        }
        return info;
    }
    let h_pad = (height.wrapping_add(31)) & !31;
    if fourcc == kb2g {
        if h_pad >= 128 {
            info.num_slices = 2;
            info.slice_ends[0] = (h_pad >> 1) & !31;
            info.slice_ends[1] = h_pad;
            return info;
        }
        info.num_slices = 1;
        info.slice_ends[0] = h_pad;
        return info;
    }
    if h_pad >= 128 {
        let n = SLICE_COUNT[(open_flags & 3) as usize];
        info.num_slices = n;
        if n == 1 {
            info.slice_ends[0] = h_pad;
            return info;
        }
        let mut cur = ((n * 32 - 1 + h_pad) / n) & !31;
        info.slice_ends[0] = cur;
        let mut rem = n - 1;
        if rem == 1 {
            info.slice_ends[1] = h_pad;
            return info;
        }
        let mut idx = 1usize;
        while rem > 1 {
            let step = ((rem * 32 - 1 + h_pad - cur) / rem) & !31;
            cur += step;
            info.slice_ends[idx] = cur;
            idx += 1;
            rem -= 1;
        }
        info.slice_ends[idx] = h_pad;
        return info;
    }
    info.num_slices = 1;
    info.slice_ends[0] = h_pad;
    info
}

#[cold]
#[inline(never)]
fn read_tail_word(data: &[u8], off: usize) -> u32 {
    if off < data.len() {
        let mut b = [0u8; 4];
        let rem = data.len() - off;
        b[..rem].copy_from_slice(&data[off..]);
        u32::from_le_bytes(b)
    } else {
        0
    }
}

/// LSB-first 64-bit buffered word-oriented bitstream reader matching Bink 2's reader layout.
pub struct BitReader<'a> {
    data: &'a [u8],
    base_offset: usize,
    next_word_idx: usize,
    bit_buf: u64,
    bits_left: u32,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8], byte_offset: usize) -> Self {
        let slice = if byte_offset <= data.len() {
            &data[byte_offset..]
        } else {
            &[]
        };
        Self {
            data: slice,
            base_offset: byte_offset,
            next_word_idx: 0,
            bit_buf: 0,
            bits_left: 0,
        }
    }

    #[inline(always)]
    fn word_at(&self, widx: usize) -> u32 {
        let off = widx << 2;
        if off + 4 <= self.data.len() {
            // SAFETY: `off + 4 <= self.data.len()` guarantees 4 valid readable bytes.
            unsafe {
                let ptr = self.data.as_ptr().add(off) as *const [u8; 4];
                u32::from_le_bytes(std::ptr::read_unaligned(ptr))
            }
        } else {
            read_tail_word(self.data, off)
        }
    }

    /// Ensure at least 32 valid bits are buffered in `bit_buf`.
    #[inline(always)]
    fn refill(&mut self) {
        if self.bits_left < 32 {
            let w = self.word_at(self.next_word_idx) as u64;
            self.bit_buf |= w << self.bits_left;
            self.next_word_idx += 1;
            self.bits_left += 32;
        }
    }

    #[inline]
    pub fn byte_pos(&self) -> usize {
        let unread_words = (self.bits_left >> 5) as usize;
        self.base_offset + (self.next_word_idx - unread_words) * 4
    }

    #[inline]
    fn has_partial_word(&self) -> bool {
        (self.bits_left & 31) != 0
    }

    /// Return a copy of this reader bounded to `packet[..end_byte]` without discarding
    /// any already-buffered bits from the current 32-bit word.
    #[inline]
    fn truncated_to(&self, packet: &'a [u8], end_byte: usize) -> Self {
        let limit = end_byte.min(packet.len());
        let data = if self.base_offset <= limit {
            &packet[self.base_offset..limit]
        } else {
            &[]
        };
        Self {
            data,
            base_offset: self.base_offset,
            next_word_idx: self.next_word_idx,
            bit_buf: self.bit_buf,
            bits_left: self.bits_left,
        }
    }

    #[inline]
    pub fn align_u32(&mut self) {
        let rem = self.bits_left & 31;
        if rem != 0 {
            self.bit_buf >>= rem;
            self.bits_left -= rem;
        }
    }

    #[inline(always)]
    pub fn read_bit(&mut self) -> u32 {
        if self.bits_left == 0 {
            let w = self.word_at(self.next_word_idx) as u64;
            self.next_word_idx += 1;
            self.bit_buf = w >> 1;
            self.bits_left = 31;
            (w as u32) & 1
        } else {
            let b = (self.bit_buf as u32) & 1;
            self.bit_buf >>= 1;
            self.bits_left -= 1;
            b
        }
    }

    #[inline(always)]
    pub fn read_bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.bits_left < n {
            let w = self.word_at(self.next_word_idx) as u64;
            self.bit_buf |= w << self.bits_left;
            self.next_word_idx += 1;
            self.bits_left += 32;
        }
        let v = self.bit_buf as u32;
        self.bit_buf >>= n;
        self.bits_left -= n;
        let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
        v & mask
    }

    #[inline(always)]
    pub fn peek_bits(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let mut v = self.bit_buf;
        if self.bits_left < n {
            let next = self.word_at(self.next_word_idx) as u64;
            v |= next << self.bits_left;
        }
        let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
        (v as u32) & mask
    }

    #[inline(always)]
    pub fn skip_bits(&mut self, n: u32) {
        if n == 0 {
            return;
        }
        if self.bits_left < n {
            let w = self.word_at(self.next_word_idx) as u64;
            self.bit_buf |= w << self.bits_left;
            self.next_word_idx += 1;
            self.bits_left += 32;
        }
        self.bit_buf >>= n;
        self.bits_left -= n;
    }

    /// Consume `n` bits (`n <= 32`) when caller already ensured `bits_left >= n` via `refill()`.
    #[inline(always)]
    fn consume_fast(&mut self, n: u32) {
        self.bit_buf >>= n;
        self.bits_left -= n;
    }
}

/// Decode a row-skip or column-skip deblock bitmap (`180022680`).
fn decode_rle_bitmap(out: &mut [u8], mut bit_pos: u32, bs: &mut BitReader, mut count: u32) {
    out.fill(0);
    if count == 0 {
        return;
    }
    let mut byte_idx = 0usize;
    let mut acc = 0u32;

    if bs.read_bit() == 0 {
        while count > 8 {
            let b = bs.read_bits(8);
            acc |= b << bit_pos;
            let next_pos = bit_pos + 8;
            if next_pos > 7 {
                if byte_idx < out.len() {
                    out[byte_idx] = acc as u8;
                }
                byte_idx += 1;
                acc >>= 8;
                bit_pos = next_pos - 8;
            } else {
                bit_pos = next_pos;
            }
            count -= 8;
        }
        if count != 0 {
            let b = bs.read_bits(count);
            acc |= b << bit_pos;
            if byte_idx < out.len() {
                out[byte_idx] = acc as u8;
            }
        }
        return;
    }

    let mut cur_bit = 0u32;
    let mut state = 0i32;

    while count != 0 {
        if bs.read_bit() == 0 {
            if state == 3 {
                cur_bit ^= 1;
            } else {
                cur_bit = bs.read_bit();
            }
            state = 2;
            let rem = count - 1;
            if rem < 4 {
                let extra = bs.read_bits(rem);
                acc |= (cur_bit << bit_pos) | (extra << (bit_pos + 1));
                bit_pos += 1 + rem;
                count = 0;
            } else {
                let extra = bs.read_bits(4);
                acc |= (cur_bit << bit_pos) | (extra << (bit_pos + 1));
                bit_pos += 5;
                count -= 5;
            }
            if bit_pos > 7 {
                if byte_idx < out.len() {
                    out[byte_idx] = acc as u8;
                }
                byte_idx += 1;
                acc >>= 8;
                bit_pos -= 8;
            }
        } else {
            let len_bits = if count < 4 {
                2u32
            } else if count >= 8 && count >= 16 {
                5u32
            } else if count >= 8 {
                4u32
            } else {
                4u32
            };
            let mut run = if state == 3 {
                cur_bit ^= 1;
                len_bits + 1
            } else {
                cur_bit = bs.read_bit();
                len_bits + 2
            };
            if count < run {
                run = count;
            }
            count -= run;
            if count != 0 {
                let extra = bs.read_bits(len_bits);
                state = if extra == (1u32 << len_bits) - 1 {
                    1
                } else {
                    3
                };
                run += extra;
                count = count.saturating_sub(extra);
            }
            let fill_byte = if cur_bit != 0 { 0xffu32 } else { 0u32 };
            while run > 8 {
                acc |= fill_byte << bit_pos;
                if byte_idx < out.len() {
                    out[byte_idx] = acc as u8;
                }
                byte_idx += 1;
                acc >>= 8;
                run -= 8;
            }
            if run != 0 {
                let mask = (1u32 << run) - 1;
                acc |= (fill_byte & mask) << bit_pos;
                bit_pos += run;
                if bit_pos > 7 {
                    if byte_idx < out.len() {
                        out[byte_idx] = acc as u8;
                    }
                    byte_idx += 1;
                    acc >>= 8;
                    bit_pos -= 8;
                }
            }
        }
    }
    if bit_pos != 0 && byte_idx < out.len() {
        out[byte_idx] = acc as u8;
    }
}

/// Move-to-front macroblock mode decoder (`180022ac0`).
#[inline]
fn decode_mode_mtf(bs: &mut BitReader, mtf: &mut [u8; 4]) -> u8 {
    bs.refill();
    let v = (bs.bit_buf as u32) & 7;
    if (v & 1) != 0 {
        bs.consume_fast(1);
        mtf[0]
    } else if (v & 2) != 0 {
        bs.consume_fast(2);
        mtf.swap(0, 1);
        mtf[0]
    } else if v == 0 {
        bs.consume_fast(3);
        mtf.swap(1, 2);
        mtf[1]
    } else {
        bs.consume_fast(3);
        mtf.swap(2, 3);
        mtf[2]
    }
}

/// Decode quantizer delta (`180014ae0`).
#[inline]
fn decode_qdelta(bs: &mut BitReader, prev_q: i32) -> i32 {
    bs.refill();
    let v = (bs.bit_buf as u32) & 0x1ff;
    let mut mag: i32 = if (v & 7) != 0 {
        let m = QDELTA_LUT[(v & 7) as usize] as i32;
        bs.consume_fast((m + 1) as u32);
        m
    } else if (v & 0xf) == 0 {
        bs.consume_fast(9);
        ((v >> 4) + 5) as i32
    } else {
        bs.consume_fast(5);
        (((v >> 4) & 1) + 3) as i32
    };
    if mag != 0 {
        let sign = (bs.bit_buf as u32) & 1;
        bs.consume_fast(1);
        if sign != 0 {
            mag = -mag;
        }
    }
    prev_q.wrapping_add(mag)
}

#[inline]
fn median3_i32(a: i32, b: i32, c: i32) -> i32 {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    c.clamp(lo, hi)
}

#[inline]
fn median3_u8(a: u8, b: u8, c: u8) -> u8 {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    c.clamp(lo, hi)
}

#[inline]
fn pred_grad(a: i16, b: i16, c: i16) -> i16 {
    let mn = a.min(b).min(c);
    let mx = a.max(b).max(c);
    a.wrapping_add(b).wrapping_sub(c).clamp(mn, mx)
}

/// Decode 16-block coded-block-pattern (`1800147b0`).
fn decode_cbp16(bs: &mut BitReader, prev: u32, flags: u32) -> u32 {
    let mut cnt = (prev & 0xffff).count_ones();
    let invert = if cnt > 7 {
        cnt = 16 - cnt;
        0xffffu32
    } else {
        0u32
    };
    let mut cbp = 0u32;
    if bs.read_bit() == 0 {
        if cnt < 4 {
            for _ in 0..4 {
                cbp >>= 4;
                if bs.read_bit() == 0 {
                    cbp |= bs.read_bits(4) << 12;
                }
            }
        } else {
            cbp = bs.read_bits(16);
        }
    }
    cbp ^= invert;
    if ((flags >> 18) & 1) == 0 || (cbp & 0xffff) != 0 {
        if bs.read_bit() != 0 {
            cbp |= cbp << 16;
        }
    }
    cbp
}

/// Decode 4-block coded-block-pattern (`1800149e0`).
fn decode_cbp4(bs: &mut BitReader, prev: u32) -> u32 {
    let def = CBP4_DEFAULT[(prev & 0xf) as usize];
    if bs.read_bit() != 0 {
        return def | (prev & 0xf_0000);
    }
    let mut cbp = bs.read_bits(4);
    if bs.read_bit() != 0 {
        cbp |= cbp << 16;
    }
    cbp
}

/// Decode `N` (4 or 16) dequantized DC deltas (`180012cd0` / `180013af0`).
fn decode_dc_deltas<const N: usize>(bs: &mut BitReader, q: u32) -> ([i16; N], bool) {
    let mut out = [0i16; N];
    if bs.read_bit() == 0 {
        return (out, false);
    }
    let q_idx = (q.max(8) as usize).min(DC_QUANT.len() - 1);
    let scale = DC_QUANT[q_idx] as i32;
    for slot in &mut out {
        bs.refill();
        let peek = (bs.bit_buf as u32) & 0x7ff;
        let k = (!peek).trailing_zeros();
        bs.consume_fast(k + 1);
        if k != 0 {
            let level = if k > 3 {
                let eb = k - 3;
                let extra = (bs.bit_buf as u32) & ((1u32 << eb) - 1);
                bs.consume_fast(eb);
                (extra + 2 + (1u32 << eb)) as i32
            } else {
                k as i32
            };
            let sign = (bs.bit_buf as u32) & 1;
            bs.consume_fast(1);
            let mag = (level.wrapping_mul(scale).wrapping_add(0x200)) >> 10;
            *slot = if sign != 0 { -mag } else { mag } as i16;
        }
    }
    (out, true)
}

/// Decode 16-block DC grid in 4x4 Morton quad order (`180012e70`).
///
/// `dc` holds the left MB's 16 DCs on entry (indices `5, 7, 13, 15` are left edge)
/// and receives the current MB's 16 DCs on exit.
/// `above` holds `[_, _, _, above_left, above0, above1, above2, above3]` if `Some`,
/// or `None` for inter residuals (initial DC prediction = 0).
fn decode_dc16(
    dc: &mut [i32; 16],
    above: Option<&[i32; 8]>,
    q: u32,
    bs: &mut BitReader,
    flags: u32,
    min_dc: i16,
    max_dc: i16,
) {
    let (deltas, nonzero) = decode_dc_deltas::<16>(bs, q);
    if !nonzero && above.is_none() && (flags & 0xa8) == 0xa8 {
        dc.fill(0);
        return;
    }

    let left_edge = (flags & 0x20) != 0;
    let top_edge = (flags & 0x88) != 0;

    let l0 = dc[5] as i16;
    let l1 = dc[7] as i16;
    let l2 = dc[13] as i16;
    let l3 = dc[15] as i16;

    let (al, a0, a1, a2, a3) = match above {
        Some(ab) => (
            ab[3] as i16,
            ab[4] as i16,
            ab[5] as i16,
            ab[6] as i16,
            ab[7] as i16,
        ),
        None => (0, 0, 0, 0, 0),
    };

    let mut v = [0i16; 16];

    // Quad 0 (top-left): blocks 0, 1, 2, 3
    let p0 = match (left_edge, top_edge) {
        (false, false) => pred_grad(l0, a0, al),
        (false, true) => l0,
        (true, false) => a0,
        (true, true) => {
            if above.is_some() {
                0x400
            } else {
                0
            }
        }
    };
    v[0] = p0.wrapping_add(deltas[0]).clamp(min_dc, max_dc);

    let p1 = if !top_edge {
        pred_grad(v[0], a1, a0)
    } else {
        v[0]
    };
    v[1] = p1.wrapping_add(deltas[1]).clamp(min_dc, max_dc);

    let p2 = if !left_edge {
        pred_grad(v[0], l1, l0)
    } else {
        v[0]
    };
    v[2] = p2.wrapping_add(deltas[2]).clamp(min_dc, max_dc);

    v[3] = pred_grad(v[1], v[2], v[0])
        .wrapping_add(deltas[3])
        .clamp(min_dc, max_dc);

    // Quad 1 (top-right): blocks 4, 5, 6, 7
    let p4 = if !top_edge {
        pred_grad(v[1], a2, a1)
    } else {
        v[1]
    };
    v[4] = p4.wrapping_add(deltas[4]).clamp(min_dc, max_dc);

    let p5 = if !top_edge {
        pred_grad(v[4], a3, a2)
    } else {
        v[4]
    };
    v[5] = p5.wrapping_add(deltas[5]).clamp(min_dc, max_dc);

    v[6] = pred_grad(v[4], v[3], v[1])
        .wrapping_add(deltas[6])
        .clamp(min_dc, max_dc);
    v[7] = pred_grad(v[5], v[6], v[4])
        .wrapping_add(deltas[7])
        .clamp(min_dc, max_dc);

    // Quad 2 (bottom-left): blocks 8, 9, 10, 11
    let p8 = if !left_edge {
        pred_grad(v[2], l2, l1)
    } else {
        v[2]
    };
    v[8] = p8.wrapping_add(deltas[8]).clamp(min_dc, max_dc);

    v[9] = pred_grad(v[3], v[8], v[2])
        .wrapping_add(deltas[9])
        .clamp(min_dc, max_dc);

    let p10 = if !left_edge {
        pred_grad(v[8], l3, l2)
    } else {
        v[8]
    };
    v[10] = p10.wrapping_add(deltas[10]).clamp(min_dc, max_dc);

    v[11] = pred_grad(v[9], v[10], v[8])
        .wrapping_add(deltas[11])
        .clamp(min_dc, max_dc);

    // Quad 3 (bottom-right): blocks 12, 13, 14, 15
    v[12] = pred_grad(v[6], v[9], v[3])
        .wrapping_add(deltas[12])
        .clamp(min_dc, max_dc);
    v[13] = pred_grad(v[7], v[12], v[6])
        .wrapping_add(deltas[13])
        .clamp(min_dc, max_dc);
    v[14] = pred_grad(v[12], v[11], v[9])
        .wrapping_add(deltas[14])
        .clamp(min_dc, max_dc);
    v[15] = pred_grad(v[13], v[14], v[12])
        .wrapping_add(deltas[15])
        .clamp(min_dc, max_dc);

    for i in 0..16 {
        dc[i] = v[i] as i32;
    }
}

/// Decode 4-block chroma DC grid (`180013c80`).
fn decode_dc4(
    dc: &mut [i32; 4],
    above: Option<&[i32; 4]>,
    q: u32,
    bs: &mut BitReader,
    flags: u32,
    min_dc: i16,
    max_dc: i16,
) {
    let (deltas, _nonzero) = decode_dc_deltas::<4>(bs, q);
    let left_edge = (flags & 0x20) != 0;
    let top_edge = (flags & 0x88) != 0;

    let l0 = dc[1] as i16;
    let l1 = dc[3] as i16;
    let (al, a0, a1) = match above {
        Some(ab) => (ab[1] as i16, ab[2] as i16, ab[3] as i16),
        None => (0, 0, 0),
    };

    let p0 = match (left_edge, top_edge) {
        (false, false) => pred_grad(l0, a0, al),
        (false, true) => l0,
        (true, false) => a0,
        (true, true) => {
            if above.is_some() {
                0x400
            } else {
                0
            }
        }
    };
    let v0 = p0.wrapping_add(deltas[0]).clamp(min_dc, max_dc);
    let p1 = if !top_edge {
        pred_grad(v0, a1, a0)
    } else {
        v0
    };
    let v1 = p1.wrapping_add(deltas[1]).clamp(min_dc, max_dc);
    let p2 = if !left_edge {
        pred_grad(v0, l1, l0)
    } else {
        v0
    };
    let v2 = p2.wrapping_add(deltas[2]).clamp(min_dc, max_dc);
    let v3 = pred_grad(v1, v2, v0)
        .wrapping_add(deltas[3])
        .clamp(min_dc, max_dc);

    dc[0] = v0 as i32;
    dc[1] = v1 as i32;
    dc[2] = v2 as i32;
    dc[3] = v3 as i32;
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn decode_ac_quad_inner<const USE_ALT: bool>(
    mut cbp_bits: u32,
    coeffs: &mut [i16; 256],
    bs: &mut BitReader,
    q: u32,
    qmat: &[[u16; 64]; 4],
    dcs: &[i32; 4],
    info_out: &mut [u16; 4],
    base_flag: u16,
) -> u32 {
    let q_phase = (q & 3) as usize;
    let q_shift = (q >> 2) & 31;
    let qm = &qmat[q_phase];
    let mut last_nz_packed = 0u32;

    for b in 0..4 {
        let blk = &mut coeffs[b * 64..(b + 1) * 64];
        let mut nz_count = 0u32;
        let mut last_nz = 0u32;
        if (cbp_bits & 1) != 0 {
            blk.fill(0);
            let mut rem_nz = 0i32;
            let mut idx = 1usize;
            while idx < 64 {
                rem_nz -= 1;
                let pos = if rem_nz < 1 {
                    bs.refill();
                    let entry = if USE_ALT {
                        AC_VLC2[(bs.bit_buf as usize) & 0xff]
                    } else {
                        AC_VLC1[(bs.bit_buf as usize) & 0x1ff]
                    };
                    let sym = ((entry >> 4) & 0xf) as usize;
                    let blen = (entry & 0xf) as u32;
                    bs.consume_fast(blen);
                    let mut run = AC_RUN[sym];
                    rem_nz = AC_COUNT[sym] as i32;
                    if run == 11 {
                        run = (bs.bit_buf as usize) & 0x3f;
                        bs.consume_fast(6);
                    }
                    let p = idx + run;
                    if p >= 64 {
                        break;
                    }
                    p
                } else {
                    idx
                };

                bs.refill();
                let peek = (bs.bit_buf as u32) & 0x7ff;
                let k = (!peek).trailing_zeros();
                let n = k + 1;
                bs.consume_fast(n);
                let mag = if n > 3 {
                    let eb = k - 2;
                    let extra = (bs.bit_buf as u32) & ((1u32 << eb) - 1);
                    bs.consume_fast(eb);
                    extra + 2 + (1u32 << eb)
                } else {
                    n
                };
                let sign = (bs.bit_buf as u32) & 1;
                bs.consume_fast(1);
                let signed = if sign != 0 { -(mag as i32) } else { mag as i32 };
                let zz = (ZIGZAG_U8[pos] as usize) & 63;
                let deq = ((signed.wrapping_mul(qm[zz] as i32)) << q_shift).wrapping_add(0x40) >> 7;
                blk[zz] = deq as i16;
                nz_count += 1;
                last_nz = pos as u32;
                idx = pos + 1;
            }
        }
        let dc = dcs[b] as u16;
        blk[0] = dc.wrapping_add(4).wrapping_mul(8) as i16;
        last_nz_packed = (last_nz << 24) | (last_nz_packed >> 8);
        let sp =
            (u16::from(nz_count < 4) + u16::from(nz_count < 8) + u16::from(nz_count == 0)) * 0x2000;
        info_out[b] = sp | (dc & 0x1fff) | base_flag;
        cbp_bits = (cbp_bits >> 1) & 0x7fff_ffff;
    }

    last_nz_packed
}

/// Decode AC coefficients for a 4-block (16x16) quad (`1800123a0`).
///
/// Returns packed 4 bytes of `last_nz` (byte `b` = last nonzero zigzag index in block `b`,
/// or `0` if DC-only).
#[allow(clippy::too_many_arguments)]
fn decode_ac_quad(
    cbp_bits: u32,
    coeffs: &mut [i16; 256],
    bs: &mut BitReader,
    q: u32,
    qmat: &[[u16; 64]; 4],
    dcs: &[i32; 4],
    info_out: &mut [u16; 4],
    base_flag: u16,
) -> u32 {
    if (cbp_bits & 0xf) == 0 {
        for b in 0..4 {
            let dc = dcs[b] as u16;
            coeffs[b * 64] = dc.wrapping_add(4).wrapping_mul(8) as i16;
            info_out[b] = (dc & 0x1fff) | base_flag | 0x6000;
        }
        return 0;
    }

    if (cbp_bits & 0xffff_0000) != 0 {
        decode_ac_quad_inner::<true>(cbp_bits, coeffs, bs, q, qmat, dcs, info_out, base_flag)
    } else {
        decode_ac_quad_inner::<false>(cbp_bits, coeffs, bs, q, qmat, dcs, info_out, base_flag)
    }
}

/// Transform a 4-block (16x16) coefficient quad into a 16x16 `i16` buffer (stride `out_stride` in `i16`s).
#[inline]
fn idct_quad(
    coeffs: &[i16; 256],
    mut last_nz_packed: u32,
    out: &mut [i16],
    out_off: usize,
    out_stride: usize,
) {
    let offsets = [0usize, 8, out_stride * 8, out_stride * 8 + 8];
    for b in 0..4 {
        let blk: &[i16; 64] = coeffs[b * 64..(b + 1) * 64].try_into().unwrap();
        let off = out_off + offsets[b];
        if (last_nz_packed & 0xff) == 0 {
            idct8x8_dc(blk[0], out, off, out_stride);
        } else {
            idct8x8(blk, out, off, out_stride);
        }
        last_nz_packed >>= 8;
    }
}

/// Decode a 32x32 intra plane (Y, A, or H) (`180014c80`).
#[allow(clippy::too_many_arguments)]
fn decode_intra_plane16(
    dc: &mut [i32; 16],
    above: &[i32; 8],
    mut dst: Option<(&mut [u8], usize, usize)>,
    bs: &mut BitReader,
    info_out: &mut [u16; 16],
    flags: u32,
    q: u32,
    cbp_state: &mut u32,
) {
    let mut cbp = decode_cbp16(bs, *cbp_state, flags);
    *cbp_state = cbp;
    decode_dc16(dc, Some(above), q, bs, flags, 0, 0x7ff);

    let mut coeffs = [0i16; 256];
    let mut tmp = [0i16; 256];
    for quad in 0..4usize {
        let dcs = [
            dc[quad * 4],
            dc[quad * 4 + 1],
            dc[quad * 4 + 2],
            dc[quad * 4 + 3],
        ];
        let mut qinfo = [0u16; 4];
        let last_nz = decode_ac_quad(
            cbp,
            &mut coeffs,
            bs,
            q,
            &QMAT_INTRA_LUMA,
            &dcs,
            &mut qinfo,
            0x8000,
        );
        info_out[quad * 4..quad * 4 + 4].copy_from_slice(&qinfo);
        cbp >>= 4;

        let is_bot = (quad & 2) != 0;
        let write_this = ((!is_bot && (flags & 4) == 0) || (is_bot && (flags & 3) == 0))
            && last_nz != 0;
        if write_this {
            if let Some((ref mut buf, base_off, stride)) = dst {
                idct_quad(&coeffs, last_nz, &mut tmp, 0, 16);
                let qoff = base_off + (quad & 1) * 16 + if is_bot { stride * 16 } else { 0 };
                clamp_store_16x8(buf, qoff, stride, &tmp, 0, 16);
                clamp_store_16x8(buf, qoff + stride * 8, stride, &tmp, 128, 16);
            }
        }
    }
}

/// Decode a 16x16 intra chroma plane (Cr or Cb) (`180014f00`).
#[allow(clippy::too_many_arguments)]
fn decode_intra_plane4(
    dc: &mut [i32; 4],
    above: &[i32; 4],
    dst: &mut [u8],
    dst_off: usize,
    dst_stride: usize,
    bs: &mut BitReader,
    info_out: &mut [u16; 4],
    flags: u32,
    q: u32,
    cbp_state: &mut u32,
) {
    let cbp = decode_cbp4(bs, *cbp_state);
    *cbp_state = cbp;
    decode_dc4(dc, Some(above), q, bs, flags, 0, 0x7ff);

    let mut coeffs = [0i16; 256];
    let last_nz = decode_ac_quad(
        cbp,
        &mut coeffs,
        bs,
        q,
        &QMAT_INTRA_CHROMA,
        dc,
        info_out,
        0x8000,
    );
    if last_nz != 0 {
        let mut tmp = [0i16; 256];
        idct_quad(&coeffs, last_nz, &mut tmp, 0, 16);
        if (flags & 3) == 0 {
            if (flags & 4) == 0 {
                clamp_store_16x8(dst, dst_off, dst_stride, &tmp, 0, 16);
            }
            clamp_store_16x8(dst, dst_off + dst_stride * 8, dst_stride, &tmp, 128, 16);
        } else {
            clamp_store_16x8(dst, dst_off, dst_stride, &tmp, 0, 16);
        }
    }
}

/// Decode a 32x32 inter plane with residual (Y, A, or H) (`1800152e0`).
#[allow(clippy::too_many_arguments)]
fn decode_inter_plane16(
    mut dst: Option<(&mut [u8], usize, usize)>,
    ref_plane: Option<(&[u8], usize)>,
    bs: &mut BitReader,
    flags: u32,
    clamped_mvs: &[u32; 8],
    q: u32,
    cbp_state: &mut u32,
    scratch: &mut [u8; 256],
) {
    let mut cbp = decode_cbp16(bs, *cbp_state, flags);
    *cbp_state = cbp;

    let ext_bit = (flags >> 18) & 1;
    let min_dc: i16 = if ext_bit != 0 { -2047 } else { -1023 };
    let max_dc: i16 = if ext_bit != 0 { 2047 } else { 1023 };
    let mut dc = [0i32; 16];
    decode_dc16(&mut dc, None, q, bs, 0xa8, min_dc, max_dc);

    let mut res = [0i16; 1024]; // 32x32 residuals (stride 32)
    let mut info = [0u16; 16];
    let mut coeffs = [0i16; 256];

    for quad in 0..4usize {
        let dcs = [
            dc[quad * 4],
            dc[quad * 4 + 1],
            dc[quad * 4 + 2],
            dc[quad * 4 + 3],
        ];
        let mut qinfo = [0u16; 4];
        let last_nz = decode_ac_quad(
            cbp,
            &mut coeffs,
            bs,
            q,
            &QMAT_INTER,
            &dcs,
            &mut qinfo,
            0,
        );
        info[quad * 4..quad * 4 + 4].copy_from_slice(&qinfo);
        cbp >>= 4;

        if ref_plane.is_some() {
            let qoff = (quad & 2) * 256 + (quad & 1) * 16;
            idct_quad(&coeffs, last_nz, &mut res, qoff, 32);

            if (flags & 0x44000) == 0 {
                if (quad & 1) != 0 {
                    // Boundary between left quad's right column and right quad's left column
                    smooth_inter_horiz(
                        &mut res,
                        qoff - 2,
                        32,
                        info[quad * 4 - 3],
                        info[quad * 4],
                    );
                    smooth_inter_horiz(
                        &mut res,
                        qoff + 256 - 2,
                        32,
                        info[quad * 4 - 1],
                        info[quad * 4 + 2],
                    );
                }
                // Internal vertical boundary inside this 16x16 quad
                smooth_inter_horiz(&mut res, qoff + 6, 32, info[quad * 4], info[quad * 4 + 1]);
                smooth_inter_horiz(
                    &mut res,
                    qoff + 256 + 6,
                    32,
                    info[quad * 4 + 2],
                    info[quad * 4 + 3],
                );
            }
        }
    }

    let Some((ref_buf, ref_stride)) = ref_plane else {
        return;
    };

    if (flags & 0x48000) == 0 {
        for col in 0..4usize {
            let x = col * 8;
            let idx_base = (col & 2) * 2 | (col & 1);
            let i0 = info[idx_base];
            let i1 = info[idx_base + 2];
            let i2 = info[idx_base + 8];
            let i3 = info[idx_base + 10];
            smooth_inter_vert(&mut res, 6 * 32 + x, 32, i0, i1);
            smooth_inter_vert(&mut res, 14 * 32 + x, 32, i1, i2);
            smooth_inter_vert(&mut res, 22 * 32 + x, 32, i2, i3);
        }
    }

    let mut pred = [0u8; 256];
    for quad in 0..4usize {
        let to_scratch = if (flags & 7) == 0 {
            false
        } else if (flags & 4) == 0 {
            if quad == 2 {
                continue;
            }
            quad == 3
        } else {
            if quad == 0 {
                continue;
            }
            quad == 1
        };

        let mx = clamped_mvs[quad * 2];
        let my = clamped_mvs[quad * 2 + 1];
        mc_luma_16x16(
            ref_buf,
            ref_stride,
            (mx >> 1) as i32,
            (my >> 1) as i32,
            &mut pred,
            0,
            16,
            (mx & 1) != 0,
            (my & 1) != 0,
        );
        let roff = (quad & 2) * 256 + (quad & 1) * 16;
        if to_scratch {
            add_clamp_16x8(scratch, 0, 16, &res, roff, 32, &pred, 0, 16);
            add_clamp_16x8(scratch, 128, 16, &res, roff + 256, 32, &pred, 128, 16);
        } else if let Some((ref mut dst_buf, dst_base, dst_stride)) = dst {
            let doff = dst_base
                + (quad & 1) * 16
                + if (quad & 2) != 0 { dst_stride * 16 } else { 0 };
            add_clamp_16x8(dst_buf, doff, dst_stride, &res, roff, 32, &pred, 0, 16);
            add_clamp_16x8(
                dst_buf,
                doff + dst_stride * 8,
                dst_stride,
                &res,
                roff + 256,
                32,
                &pred,
                128,
                16,
            );
        }
    }
}

/// Decode a 16x16 inter chroma plane with residual (Cr or Cb) (`180015830`).
#[allow(clippy::too_many_arguments)]
fn decode_inter_plane4(
    dst: &mut [u8],
    dst_off: usize,
    dst_stride: usize,
    ref_buf: &[u8],
    ref_stride: usize,
    bs: &mut BitReader,
    clamped_mvs: &[u32; 8],
    flags: u32,
    q: u32,
    cbp_state: &mut u32,
    scratch: &mut [u8; 128],
) {
    let cbp = decode_cbp4(bs, *cbp_state);
    *cbp_state = cbp;

    let ext_bit = (flags >> 18) & 1;
    let min_dc: i16 = if ext_bit != 0 { -2047 } else { -1023 };
    let max_dc: i16 = if ext_bit != 0 { 2047 } else { 1023 };
    let mut dc = [0i32; 4];
    decode_dc4(&mut dc, None, q, bs, 0x20a8, min_dc, max_dc);

    let mut coeffs = [0i16; 256];
    let mut info = [0u16; 4];
    let last_nz = decode_ac_quad(cbp, &mut coeffs, bs, q, &QMAT_INTER, &dc, &mut info, 0);

    let mut pred = [0u8; 256];
    let pred_offs = [0usize, 8, 128, 136];
    for q_idx in 0..4usize {
        let mx = clamped_mvs[q_idx * 2];
        let my = clamped_mvs[q_idx * 2 + 1];
        mc_chroma_8x8(
            ref_buf,
            ref_stride,
            (mx >> 2) as i32,
            (my >> 2) as i32,
            &mut pred,
            pred_offs[q_idx],
            16,
            mx & 3,
            my & 3,
        );
    }

    let mut res = [0i16; 256];
    idct_quad(&coeffs, last_nz, &mut res, 0, 16);

    if (flags & 0x44000) == 0 {
        smooth_inter_horiz(&mut res, 6, 16, info[0], info[1]);
        smooth_inter_horiz(&mut res, 128 + 6, 16, info[2], info[3]);
    }
    if (flags & 0x48000) == 0 {
        smooth_inter_vert(&mut res, 6 * 16, 16, info[0], info[2]);
        smooth_inter_vert(&mut res, 6 * 16 + 8, 16, info[1], info[3]);
    }

    if (flags & 4) != 0 {
        add_clamp_16x8(scratch, 0, 16, &res, 0, 16, &pred, 0, 16);
    } else {
        add_clamp_16x8(dst, dst_off, dst_stride, &res, 0, 16, &pred, 0, 16);
    }
    if (flags & 3) != 0 {
        add_clamp_16x8(scratch, 0, 16, &res, 128, 16, &pred, 128, 16);
    } else {
        add_clamp_16x8(
            dst,
            dst_off + dst_stride * 8,
            dst_stride,
            &res,
            128,
            16,
            &pred,
            128,
            16,
        );
    }
}

/// Decode motion vector deltas and apply spatial median prediction (`180014140`).
fn decode_mvs(
    bs: &mut BitReader,
    mv_cur: &mut [i32],
    mv_above: &[i32],
    mb_x_idx: usize,
    flags: u32,
) {
    let count = if bs.read_bit() != 0 { 1usize } else { 4usize };
    let base = mb_x_idx * 8;

    for axis in 0..2usize {
        let mut deltas = [0i32; 4];
        for slot in deltas.iter_mut().take(count) {
            bs.refill();
            let v = (bs.bit_buf as u32) & 0xffff;
            if (v & 0xf) != 0 {
                let e = MV_VLC[(v & 0x7f) as usize];
                let blen = (e as u8 & 7) as u32;
                bs.consume_fast(blen);
                *slot = (e >> 3) as i32;
            } else {
                let raw: u32 = if v == 0 {
                    bs.consume_fast(16);
                    bs.read_bits(16).wrapping_add(0xffff)
                } else {
                    let tz = v.trailing_zeros(); // 4..=15
                    let total_bits = tz * 2 + 1;
                    let w = (bs.bit_buf as u32) & ((1u32 << total_bits) - 1);
                    bs.consume_fast(total_bits);
                    (w >> (tz + 1)).wrapping_add((1u32 << tz) - 1)
                };
                let unzz = ((raw >> 1) as i32) ^ -((raw & 1) as i32);
                *slot = unzz;
            }
        }

        let top_edge = (flags & 0x88) != 0;
        let left_edge = (flags & 0x20) != 0;

        let (q0, q1, q2, q3) = if count == 1 {
            let pred = if !top_edge {
                let ab_q2 = mv_above[base + 4 + axis];
                if !left_edge {
                    let al_q3 = mv_above[base - 2 + axis];
                    let l_q1 = mv_cur[base - 6 + axis];
                    median3_i32(ab_q2, al_q3, l_q1)
                } else {
                    let ab_q3 = mv_above[base + 6 + axis];
                    let ab_q0 = mv_above[base + axis];
                    median3_i32(ab_q2, ab_q3, ab_q0)
                }
            } else if left_edge {
                0
            } else {
                let l_q3 = mv_cur[base - 2 + axis];
                let l_q1 = mv_cur[base - 6 + axis];
                let l_q0 = mv_cur[base - 8 + axis];
                median3_i32(l_q1, l_q0, l_q3)
            };
            let val = pred.wrapping_add(deltas[0]);
            (val, val, val, val)
        } else if !top_edge {
            if left_edge {
                let ab_q0 = mv_above[base + axis];
                let ab_q2 = mv_above[base + 4 + axis];
                let ab_q3 = mv_above[base + 6 + axis];
                let q0 = median3_i32(ab_q0, ab_q2, ab_q3).wrapping_add(deltas[0]);
                let q1 = median3_i32(q0, ab_q2, ab_q3).wrapping_add(deltas[1]);
                let q2 = median3_i32(q0, q1, ab_q2).wrapping_add(deltas[2]);
                let q3 = median3_i32(q0, q1, q2).wrapping_add(deltas[3]);
                (q0, q1, q2, q3)
            } else {
                let ab_q2 = mv_above[base + 4 + axis];
                let ab_q3 = mv_above[base + 6 + axis];
                let al_q3 = mv_above[base - 2 + axis];
                let l_q1 = mv_cur[base - 6 + axis];
                let l_q3 = mv_cur[base - 2 + axis];
                let q0 = median3_i32(l_q1, ab_q2, al_q3).wrapping_add(deltas[0]);
                let q1 = median3_i32(q0, ab_q2, ab_q3).wrapping_add(deltas[1]);
                let q2 = median3_i32(q0, l_q1, l_q3).wrapping_add(deltas[2]);
                let q3 = median3_i32(q0, q1, q2).wrapping_add(deltas[3]);
                (q0, q1, q2, q3)
            }
        } else if left_edge {
            let q0 = deltas[0];
            let q1 = deltas[1].wrapping_add(q0);
            let q2 = deltas[2].wrapping_add(q0);
            let q3 = median3_i32(q0, q1, q2).wrapping_add(deltas[3]);
            (q0, q1, q2, q3)
        } else {
            let l_q0 = mv_cur[base - 8 + axis];
            let l_q1 = mv_cur[base - 6 + axis];
            let l_q3 = mv_cur[base - 2 + axis];
            let q0 = median3_i32(l_q1, l_q0, l_q3).wrapping_add(deltas[0]);
            let q2 = median3_i32(q0, l_q1, l_q3).wrapping_add(deltas[2]);
            let q1 = median3_i32(q0, q2, l_q1).wrapping_add(deltas[1]);
            let q3 = median3_i32(q0, q1, q2).wrapping_add(deltas[3]);
            (q0, q1, q2, q3)
        };

        mv_cur[base + axis] = q0;
        mv_cur[base + 2 + axis] = q1;
        mv_cur[base + 4 + axis] = q2;
        mv_cur[base + 6 + axis] = q3;
    }
}

/// Fill MV predictors for an Intra MB in a P-frame (`180022ea0`).
fn intra_mv_median(mv_cur: &mut [i32], mv_above: &[i32], mb_x_idx: usize, flags: u32) {
    let base = mb_x_idx * 8;
    let top_edge = (flags & 0x88) != 0;
    let left_edge = (flags & 0x20) != 0;
    let is_int = (flags & 0x2000) != 0;

    for axis in 0..2usize {
        let (q0, q1, q2, q3) = if !top_edge {
            if !left_edge {
                let ab_q2 = mv_above[base + 4 + axis];
                let ab_q3 = mv_above[base + 6 + axis];
                let al_q3 = mv_above[base - 2 + axis];
                let l_q1 = mv_cur[base - 6 + axis];
                let l_q3 = mv_cur[base - 2 + axis];
                let q0 = median3_i32(l_q1, ab_q2, al_q3);
                let q1 = median3_i32(q0, ab_q3, ab_q2);
                let q2 = if is_int {
                    median3_i32(q0, l_q1, l_q3)
                } else {
                    median3_i32(q0, q1, ab_q2)
                };
                let q3 = median3_i32(q0, q1, q2);
                (q0, q1, q2, q3)
            } else {
                let ab_q0 = mv_above[base + axis];
                let ab_q2 = mv_above[base + 4 + axis];
                let ab_q3 = mv_above[base + 6 + axis];
                let q0 = median3_i32(ab_q0, ab_q2, ab_q3);
                let q1 = median3_i32(q0, ab_q2, ab_q3);
                let q2 = median3_i32(q0, q1, ab_q2);
                let q3 = median3_i32(q0, q1, q2);
                (q0, q1, q2, q3)
            }
        } else if left_edge {
            (0, 0, 0, 0)
        } else {
            let l_q0 = mv_cur[base - 8 + axis];
            let l_q1 = mv_cur[base - 6 + axis];
            let l_q3 = mv_cur[base - 2 + axis];
            let q0 = median3_i32(l_q0, l_q1, l_q3);
            let q2 = median3_i32(q0, l_q1, l_q3);
            let q1 = median3_i32(q0, q2, l_q1);
            let q3 = median3_i32(q0, q1, q2);
            (q0, q1, q2, q3)
        };
        mv_cur[base + axis] = q0;
        mv_cur[base + 2 + axis] = q1;
        mv_cur[base + 4 + axis] = q2;
        mv_cur[base + 6 + axis] = q3;
    }
}

/// Convert relative MVs to clamped absolute half-pel coordinates (`18001dc10`).
fn clamp_mvs(
    mv_cur: &[i32],
    mb_x_idx: usize,
    x_px: i32,
    y_px: i32,
    w2: i32,
    h2: i32,
    flags: u32,
) -> [u32; 8] {
    let base = mb_x_idx * 8;
    let mut out = [0u32; 8];
    let new_clamp = (flags & 0x20000) != 0;

    for q in 0..4usize {
        let qx = mv_cur[base + q * 2]
            .wrapping_add(((q & 1) as i32) * 32)
            .wrapping_add(x_px * 2);
        let qy = mv_cur[base + q * 2 + 1]
            .wrapping_add(((q >> 1) as i32) * 32)
            .wrapping_add(y_px * 2);

        let cx = clamp_axis(qx, w2, new_clamp);
        let cy = clamp_axis(qy, h2, new_clamp);
        out[q * 2] = cx;
        out[q * 2 + 1] = cy;
    }
    out
}

#[inline]
fn clamp_axis(val: i32, limit2: i32, new_clamp: bool) -> u32 {
    let odd = (val & 1) as usize;
    let span = limit2.wrapping_sub(MV_CLAMP[4 + odd]) as u32;
    if !new_clamp {
        let mn = MV_CLAMP[odd] as u32;
        let u = val as u32;
        if u.wrapping_sub(mn) > span {
            if u < mn {
                mn
            } else {
                span
            }
        } else {
            u
        }
    } else {
        let mn = MV_CLAMP[2 + odd];
        if (val.wrapping_sub(mn) as u32) > span {
            if val < mn {
                mn as u32
            } else {
                (mn as u32).wrapping_add(span)
            }
        } else {
            val as u32
        }
    }
}

/// Sliding-window post-filter & in-loop deblocking state (`18001e250`).
struct PostFilterState {
    // 4 rows of 8 u16s + 4 right-edge u16s per luma-sized plane (Y, A, H)
    y_win: [[u16; 8]; 4],
    y_right: [u16; 4],
    a_win: [[u16; 8]; 4],
    a_right: [u16; 4],
    h_win: [[u16; 8]; 4],
    h_right: [u16; 4],
    // 2 rows of 4 u16s + 2 right-edge u16s per chroma plane (Cr, Cb)
    cr_win: [[u16; 4]; 2],
    cr_right: [u16; 2],
    cb_win: [[u16; 4]; 2],
    cb_right: [u16; 2],
    // Delayed horizontal deblock masks (param_1[0x13] = [u32; 3])
    hdeb: [u32; 3],
}

impl PostFilterState {
    fn new() -> Self {
        Self {
            y_win: [[0; 8]; 4],
            y_right: [0; 4],
            a_win: [[0; 8]; 4],
            a_right: [0; 4],
            h_win: [[0; 8]; 4],
            h_right: [0; 4],
            cr_win: [[0; 4]; 2],
            cr_right: [0; 2],
            cb_win: [[0; 4]; 2],
            cb_right: [0; 2],
            hdeb: [0; 3],
        }
    }
}

#[inline]
fn dc_pair_mask(left: u16, right: u16) -> u32 {
    let a = (left as u32).wrapping_add(0x2000) >> 1;
    let b = (right as u32).wrapping_add(0x2000) & 0x10000;
    (a | b) >> 15
}

#[inline]
fn deblock_idx(a: u16, b: u16) -> usize {
    ((((a >> 2) & 0x1800) | (b & 0x6000)) >> 11) as usize
}

#[inline]
fn vert_weight_idx(a: u16, b: u16) -> usize {
    // DEBLOCK_LUT_A returns byte offset into 16-byte weights table divided by 2 (0, 8, 16, ... 112),
    // which is `weight_index * 8`.
    (DEBLOCK_LUT_A[deblock_idx(a, b)] >> 3) as usize
}

#[inline]
fn horiz_pair_byte(a0: u16, b0: u16, a1: u16, b1: u16) -> u8 {
    DEBLOCK_LUT_B[deblock_idx(a0, b0)] | DEBLOCK_LUT_C[deblock_idx(a1, b1)]
}

#[inline]
fn mv_diff_gt1(a: i32, b: i32) -> bool {
    (a.wrapping_sub(b).wrapping_add(1) as u32) > 2
}

#[inline]
fn apply_hdeb_byte(dst: &mut [u8], off: usize, stride: usize, mask_byte: u8) {
    if mask_byte != 0 {
        let lw = (mask_byte & 0xf) as usize;
        let rw = (mask_byte >> 4) as usize;
        deblock_horiz_16(dst, off, stride, lw, rw);
    }
}

/// Apply delayed horizontal deblocks from the previous MB's right half (`18001df20`).
fn flush_delayed_hdeb(
    y_buf: &mut [u8],
    y_off_m2: usize,
    y_stride: usize,
    cr_buf: &mut [u8],
    cr_off_m2: usize,
    cb_buf: &mut [u8],
    cb_off_m2: usize,
    c_stride: usize,
    hdeb: [u32; 3],
    x_right_half: bool,
) {
    // When called mid-row (`x_right_half == false`), `y_off_m2` is at `(x - 32, y - 2)`,
    // and delayed right-half edges sit at `x - 32 - 16` = `(prev_prev_mb.x + 16)`.
    // When called at end-of-row flush (`x_right_half == true`), `y_off_m2` is at `(x, y - 2)`
    // and edges sit at `(x + 16)` (Wait: `pcVar17` was advanced by `+32`, so `pcVar17 + 16`!).
    let y_dx: isize = if x_right_half { 16 } else { -16 };
    let c_dx: isize = if x_right_half { 0 } else { -16 };

    let [d0, d1, d2] = hdeb;
    let y8 = y_stride * 8;
    let c8 = c_stride * 8;

    if d0 != 0 {
        let b0 = (d0 & 0xff) as u8;
        let b1 = ((d0 >> 8) & 0xff) as u8;
        let b2 = ((d0 >> 16) & 0xff) as u8;
        let b3 = ((d0 >> 24) & 0xff) as u8;
        if b0 != 0 {
            apply_hdeb_byte(y_buf, (y_off_m2 as isize - y8 as isize + y_dx) as usize, y_stride, b0);
        }
        if b1 != 0 {
            apply_hdeb_byte(y_buf, (y_off_m2 as isize + y_dx) as usize, y_stride, b1);
        }
        if b2 != 0 {
            apply_hdeb_byte(y_buf, (y_off_m2 as isize + y8 as isize + y_dx) as usize, y_stride, b2);
        }
        if b3 != 0 {
            apply_hdeb_byte(
                y_buf,
                (y_off_m2 as isize + (y8 * 2) as isize + y_dx) as usize,
                y_stride,
                b3,
            );
        }
    }
    if d1 != 0 {
        let b3 = ((d1 >> 24) & 0xff) as u8;
        if b3 != 0 {
            apply_hdeb_byte(
                y_buf,
                (y_off_m2 as isize + (y8 * 3) as isize + y_dx) as usize,
                y_stride,
                b3,
            );
        }
        let c0 = (d1 & 0xff) as u8;
        let c1 = ((d1 >> 8) & 0xff) as u8;
        let c2 = ((d1 >> 16) & 0xff) as u8;
        if c0 != 0 {
            apply_hdeb_byte(cr_buf, (cr_off_m2 as isize - c8 as isize + c_dx) as usize, c_stride, c0);
        }
        if c1 != 0 {
            apply_hdeb_byte(cr_buf, (cr_off_m2 as isize + c_dx) as usize, c_stride, c1);
        }
        if c2 != 0 {
            apply_hdeb_byte(cr_buf, (cr_off_m2 as isize + c8 as isize + c_dx) as usize, c_stride, c2);
        }
    }
    if d2 != 0 {
        let c0 = (d2 & 0xff) as u8;
        let c1 = ((d2 >> 8) & 0xff) as u8;
        let c2 = ((d2 >> 16) & 0xff) as u8;
        if c0 != 0 {
            apply_hdeb_byte(cb_buf, (cb_off_m2 as isize - c8 as isize + c_dx) as usize, c_stride, c0);
        }
        if c1 != 0 {
            apply_hdeb_byte(cb_buf, (cb_off_m2 as isize + c_dx) as usize, c_stride, c1);
        }
        if c2 != 0 {
            apply_hdeb_byte(cb_buf, (cb_off_m2 as isize + c8 as isize + c_dx) as usize, c_stride, c2);
        }
    }
}

/// Load a 16-block plane's info words into the sliding window (shifting previous MB left).
#[inline]
fn shift_luma_win(win: &mut [[u16; 8]; 4], right: &mut [u16; 4], cur: &[u16; 16], is_first: bool) {
    if is_first {
        for r in 0..4 {
            win[r] = [0; 8];
        }
    } else {
        for r in 0..4 {
            // Save old [4..8] -> [0..4] BEFORE overwriting [4..8]
            let prev = [win[r][4], win[r][5], win[r][6], win[r][7]];
            win[r][0..4].copy_from_slice(&prev);
            win[r][4] = right[r];
        }
    }
    // Row 0: blocks 0, 1, 4, 5
    win[0][5] = cur[0];
    win[0][6] = cur[1];
    win[0][7] = cur[4];
    right[0] = cur[5];
    // Row 1: blocks 2, 3, 6, 7
    win[1][5] = cur[2];
    win[1][6] = cur[3];
    win[1][7] = cur[6];
    right[1] = cur[7];
    // Row 2: blocks 8, 9, 12, 13
    win[2][5] = cur[8];
    win[2][6] = cur[9];
    win[2][7] = cur[12];
    right[2] = cur[13];
    // Row 3: blocks 10, 11, 14, 15
    win[3][5] = cur[10];
    win[3][6] = cur[11];
    win[3][7] = cur[14];
    right[3] = cur[15];
}

#[inline]
fn flush_shift_luma_win(win: &mut [[u16; 8]; 4], right: &[u16; 4]) {
    for r in 0..4 {
        let prev = [win[r][4], win[r][5], win[r][6], win[r][7]];
        win[r][0..4].copy_from_slice(&prev);
        win[r][4] = right[r];
        win[r][5] = 0;
    }
}

#[inline]
fn shift_chroma_win(win: &mut [[u16; 4]; 2], right: &mut [u16; 2], cur: &[u16; 4], is_first: bool) {
    if is_first {
        win[0] = [0, 0, 0, cur[0]];
        win[1] = [0, 0, 0, cur[2]];
    } else {
        win[0] = [win[0][2], win[0][3], right[0], cur[0]];
        win[1] = [win[1][2], win[1][3], right[1], cur[2]];
    }
    right[0] = cur[1];
    right[1] = cur[3];
}

#[inline]
fn flush_shift_chroma_win(win: &mut [[u16; 4]; 2], right: &[u16; 2]) {
    win[0] = [win[0][2], win[0][3], right[0], 0];
    win[1] = [win[1][2], win[1][3], right[1], 0];
}

#[inline]
fn smooth_luma_plane_dc(
    win: &[[u16; 8]; 4],
    above2: &[u16],
    above1: &[u16],
    ab_col: usize,
    dst: &mut [u8],
    dst_off: usize,
    stride: usize,
    thresh: i16,
    flags: u32,
) {
    let s8 = stride * 8;
    // Delayed bottom row of MB above (`y - 8`)
    if (flags & 0x84) == 0 && (above1[ab_col + 1] & 0x8000) != 0 {
        let m0 = dc_pair_mask(above1[ab_col + 1], above1[ab_col + 2]);
        let m1 = dc_pair_mask(above1[ab_col + 3], above1[ab_col + 4]);
        if m0 != 0 {
            smooth_dc_pair(
                above2[ab_col..ab_col + 4].try_into().unwrap(),
                above1[ab_col..ab_col + 4].try_into().unwrap(),
                win[0][0..4].try_into().unwrap(),
                thresh,
                dst,
                dst_off - s8,
                stride,
                m0,
            );
        }
        if m1 != 0 {
            smooth_dc_pair(
                above2[ab_col + 2..ab_col + 6].try_into().unwrap(),
                above1[ab_col + 2..ab_col + 6].try_into().unwrap(),
                win[0][2..6].try_into().unwrap(),
                thresh,
                dst,
                dst_off - s8 + 16,
                stride,
                m1,
            );
        }
    }

    if (win[0][1] & 0x8000) == 0 {
        return;
    }

    let top_row = (flags & 0x80) != 0;
    if (flags & 4) == 0 {
        // Row 0 (`y + 0`)
        let m0 = dc_pair_mask(win[0][1], win[0][2]);
        let m1 = dc_pair_mask(win[0][3], win[0][4]);
        if m0 != 0 {
            let r_above: [u16; 4] = if top_row {
                win[0][0..4].try_into().unwrap()
            } else {
                above1[ab_col..ab_col + 4].try_into().unwrap()
            };
            smooth_dc_pair(
                r_above,
                win[0][0..4].try_into().unwrap(),
                win[1][0..4].try_into().unwrap(),
                thresh,
                dst,
                dst_off,
                stride,
                m0,
            );
        }
        if m1 != 0 {
            let r_above: [u16; 4] = if top_row {
                win[0][2..6].try_into().unwrap()
            } else {
                above1[ab_col + 2..ab_col + 6].try_into().unwrap()
            };
            smooth_dc_pair(
                r_above,
                win[0][2..6].try_into().unwrap(),
                win[1][2..6].try_into().unwrap(),
                thresh,
                dst,
                dst_off + 16,
                stride,
                m1,
            );
        }

        // Row 1 (`y + 8`)
        let m0 = dc_pair_mask(win[1][1], win[1][2]);
        let m1 = dc_pair_mask(win[1][3], win[1][4]);
        if m0 != 0 {
            smooth_dc_pair(
                win[0][0..4].try_into().unwrap(),
                win[1][0..4].try_into().unwrap(),
                win[2][0..4].try_into().unwrap(),
                thresh,
                dst,
                dst_off + s8,
                stride,
                m0,
            );
        }
        if m1 != 0 {
            smooth_dc_pair(
                win[0][2..6].try_into().unwrap(),
                win[1][2..6].try_into().unwrap(),
                win[2][2..6].try_into().unwrap(),
                thresh,
                dst,
                dst_off + s8 + 16,
                stride,
                m1,
            );
        }
    }

    if (flags & 3) == 0 {
        // Row 2 (`y + 16`)
        let m0 = dc_pair_mask(win[2][1], win[2][2]);
        let m1 = dc_pair_mask(win[2][3], win[2][4]);
        if m0 != 0 {
            smooth_dc_pair(
                win[1][0..4].try_into().unwrap(),
                win[2][0..4].try_into().unwrap(),
                win[3][0..4].try_into().unwrap(),
                thresh,
                dst,
                dst_off + s8 * 2,
                stride,
                m0,
            );
        }
        if m1 != 0 {
            smooth_dc_pair(
                win[1][2..6].try_into().unwrap(),
                win[2][2..6].try_into().unwrap(),
                win[3][2..6].try_into().unwrap(),
                thresh,
                dst,
                dst_off + s8 * 2 + 16,
                stride,
                m1,
            );
        }

        // Row 3 (`y + 24`, only on last MB row of frame!)
        if (flags & 0x100) != 0 {
            let m0 = dc_pair_mask(win[3][1], win[3][2]);
            let m1 = dc_pair_mask(win[3][3], win[3][4]);
            if m0 != 0 {
                smooth_dc_pair(
                    win[2][0..4].try_into().unwrap(),
                    win[3][0..4].try_into().unwrap(),
                    win[3][0..4].try_into().unwrap(),
                    thresh,
                    dst,
                    dst_off + s8 * 3,
                    stride,
                    m0,
                );
            }
            if m1 != 0 {
                smooth_dc_pair(
                    win[2][2..6].try_into().unwrap(),
                    win[3][2..6].try_into().unwrap(),
                    win[3][2..6].try_into().unwrap(),
                    thresh,
                    dst,
                    dst_off + s8 * 3 + 16,
                    stride,
                    m1,
                );
            }
        }
    }
}

/// Per-MB DC smoothing and in-loop edge deblocking (`18001e250`, single-pass mode).
#[allow(clippy::too_many_arguments)]
fn postfilter_mb(
    pf: &mut PostFilterState,
    y_ab2: &mut [u16],
    y_ab1: &mut [u16],
    a_ab2: &mut [u16],
    a_ab1: &mut [u16],
    h_ab2: &mut [u16],
    h_ab1: &mut [u16],
    cr_ab2: &mut [u16],
    cr_ab1: &mut [u16],
    cb_ab2: &mut [u16],
    cb_ab1: &mut [u16],
    cur_y_info: &[u16; 16],
    cur_cr_info: &[u16; 4],
    cur_cb_info: &[u16; 4],
    cur_a_info: &[u16; 16],
    cur_h_info: &[u16; 16],
    mut flags: u32,
    planes: &mut FramePlanes,
    mb_x_idx: usize,
    y_row_px: usize,
    mv_cur: &[i32],
    mv_above: &[i32],
    thresh: i16,
) {
    let ya_s = planes.ya_pitch;
    let c_s = planes.crcb_pitch;
    let ya_row_off = y_row_px * ya_s;
    let c_row_off = (y_row_px >> 1) * c_s;

    let is_first = (flags & 0x20) != 0;
    if is_first {
        pf.hdeb = [0; 3];
        if planes.dst_a.is_some() {
            shift_luma_win(&mut pf.a_win, &mut pf.a_right, cur_a_info, true);
        }
        if planes.dst_h.is_some() {
            shift_luma_win(&mut pf.h_win, &mut pf.h_right, cur_h_info, true);
        }
        shift_luma_win(&mut pf.y_win, &mut pf.y_right, cur_y_info, true);
        shift_chroma_win(&mut pf.cr_win, &mut pf.cr_right, cur_cr_info, true);
        shift_chroma_win(&mut pf.cb_win, &mut pf.cb_right, cur_cb_info, true);
        if (flags & 0x40) == 0 {
            return;
        }
    } else {
        if planes.dst_a.is_some()
            && ((pf.a_win[0][1] | cur_a_info[0] | pf.a_win[0][5] | pf.a_win[0][0]) & 0x8000) != 0
        {
            shift_luma_win(&mut pf.a_win, &mut pf.a_right, cur_a_info, false);
        }
        if planes.dst_h.is_some()
            && ((pf.h_win[0][1] | pf.h_win[0][5] | pf.h_win[0][0] | cur_h_info[0]) & 0x8000) != 0
        {
            shift_luma_win(&mut pf.h_win, &mut pf.h_right, cur_h_info, false);
        }
        if ((pf.y_win[0][1] | pf.y_win[0][0] | pf.y_win[0][5] | cur_y_info[0]) & 0x8000) != 0 {
            shift_luma_win(&mut pf.y_win, &mut pf.y_right, cur_y_info, false);
            shift_chroma_win(&mut pf.cr_win, &mut pf.cr_right, cur_cr_info, false);
            shift_chroma_win(&mut pf.cb_win, &mut pf.cb_right, cur_cb_info, false);
        }
    }

    // `delayed_mx` is the MB column being post-filtered:
    // - On normal iteration (`!is_first`), starts at `mb_x_idx - 1`
    // - On flush iteration (after `flags & 0x40`), runs once more for `mb_x_idx`!
    let mut delayed_mx: isize = mb_x_idx as isize - 1;
    let mut flushing = is_first; // if single-MB wide row, jump directly to flush step

    loop {
        if flushing {
            if (flags & 0x400) != 0 {
                // Finalize last MB's right-edge saved above-row entries & flush trailing hdebs
                let end_ya = (delayed_mx as usize + 1) * 4;
                let end_c = (delayed_mx as usize + 1) * 2;
                if planes.dst_a.is_some() {
                    a_ab2[end_ya] = pf.a_win[2][4];
                    a_ab1[end_ya] = pf.a_win[3][4];
                }
                if planes.dst_h.is_some() {
                    h_ab2[end_ya] = pf.h_win[2][4];
                    h_ab1[end_ya] = pf.h_win[3][4];
                }
                y_ab2[end_ya] = pf.y_win[2][4];
                y_ab1[end_ya] = pf.y_win[3][4];
                cr_ab2[end_c] = pf.cr_win[0][2];
                cr_ab1[end_c] = pf.cr_win[1][2];
                cb_ab2[end_c] = pf.cb_win[0][2];
                cb_ab1[end_c] = pf.cb_win[1][2];

                if (flags & 0x8000) == 0 {
                    let y_off = ya_row_off + (delayed_mx as usize) * 32;
                    let c_off = c_row_off + (delayed_mx as usize) * 16;
                    flush_delayed_hdeb(
                        planes.dst_y,
                        y_off.wrapping_sub(ya_s * 2),
                        ya_s,
                        planes.dst_cr,
                        c_off.wrapping_sub(c_s * 2),
                        planes.dst_cb,
                        c_off.wrapping_sub(c_s * 2),
                        c_s,
                        pf.hdeb,
                        true,
                    );
                }
                return;
            }
            // Advance to the last MB column and shift window with right-edge sentinel 0
            delayed_mx += 1;
            let mut u = flags | 0x400;
            if (flags & 0x20) != 0 {
                u |= 0x600;
            }
            flags = ((u >> 4) & 0x003c_0000) | (u & 0xfc03_ffff);
            if planes.dst_a.is_some() {
                flush_shift_luma_win(&mut pf.a_win, &pf.a_right);
            }
            if planes.dst_h.is_some() {
                flush_shift_luma_win(&mut pf.h_win, &pf.h_right);
            }
            flush_shift_luma_win(&mut pf.y_win, &pf.y_right);
            flush_shift_chroma_win(&mut pf.cr_win, &pf.cr_right);
            flush_shift_chroma_win(&mut pf.cb_win, &pf.cb_right);
        }

        let dmx = delayed_mx as usize;
        let ya_ab = dmx * 4;
        let c_ab = dmx * 2;
        let y_off = ya_row_off + dmx * 32;
        let c_off = c_row_off + dmx * 16;
        let ya8 = ya_s * 8;
        let c8 = c_s * 8;

        // 1. Alpha & HDR DC smoothing
        if let Some(ref mut dst_a) = planes.dst_a {
            smooth_luma_plane_dc(&pf.a_win, a_ab2, a_ab1, ya_ab, dst_a, y_off, ya_s, thresh, flags);
        }
        if let Some(ref mut dst_h) = planes.dst_h {
            smooth_luma_plane_dc(&pf.h_win, h_ab2, h_ab1, ya_ab, dst_h, y_off, ya_s, thresh, flags);
        }

        // 2. Y, Cr, Cb DC smoothing + vertical/horizontal edge deblocking
        let top_row = (flags & 0x80) != 0;
        let cur_is_intra = (pf.y_win[0][1] & 0x8000) != 0;

        if top_row {
            // Top MB row (`y == 0`): smooth row 0 of Y, Cr, Cb
            let m0 = dc_pair_mask(pf.y_win[0][1], pf.y_win[0][2]);
            let m1 = dc_pair_mask(pf.y_win[0][3], pf.y_win[0][4]);
            let mcr = dc_pair_mask(pf.cr_win[0][1], pf.cr_win[0][2]);
            let mcb = dc_pair_mask(pf.cb_win[0][1], pf.cb_win[0][2]);
            if m0 != 0 {
                let w: [u16; 4] = pf.y_win[0][0..4].try_into().unwrap();
                let wb: [u16; 4] = pf.y_win[1][0..4].try_into().unwrap();
                smooth_dc_pair(w, w, wb, thresh, planes.dst_y, y_off, ya_s, m0);
            }
            if m1 != 0 {
                let w: [u16; 4] = pf.y_win[0][2..6].try_into().unwrap();
                let wb: [u16; 4] = pf.y_win[1][2..6].try_into().unwrap();
                smooth_dc_pair(w, w, wb, thresh, planes.dst_y, y_off + 16, ya_s, m1);
            }
            if mcr != 0 {
                smooth_dc_pair(pf.cr_win[0], pf.cr_win[0], pf.cr_win[1], thresh, planes.dst_cr, c_off, c_s, mcr);
            }
            if mcb != 0 {
                smooth_dc_pair(pf.cb_win[0], pf.cb_win[0], pf.cb_win[1], thresh, planes.dst_cb, c_off, c_s, mcb);
            }
        } else {
            // Non-top row: first finish the delayed bottom row (`y - 8`) of the MB above!
            if (flags & 4) == 0 {
                let ab_intra = (y_ab1[ya_ab + 1] & 0x8000) != 0;
                if !ab_intra {
                    // Above MB was Inter: vertical MV-discontinuity deblocking on row `y - 8`
                    if (flags & 0x4000) == 0 {
                        let mv_ab_base = dmx * 8;
                        if (flags & 0x40200) == 0 {
                            if (y_ab1[ya_ab] & 0x8000) == 0 {
                                // Above-left was also Inter
                                let d0 = mv_diff_gt1(mv_above[mv_ab_base - 2], mv_above[mv_ab_base + 4]);
                                let d1 = mv_diff_gt1(mv_above[mv_ab_base - 1], mv_above[mv_ab_base + 5]);
                                if d0 || d1 {
                                    deblock_vert_8(planes.dst_y, y_off - ya8, ya_s, 10);
                                    deblock_vert_8(planes.dst_cr, c_off - c8, c_s, 10);
                                    deblock_vert_8(planes.dst_cb, c_off - c8, c_s, 10);
                                }
                            } else {
                                let wy = vert_weight_idx(y_ab1[ya_ab], y_ab1[ya_ab + 1]);
                                if wy != 0 {
                                    deblock_vert_8(planes.dst_y, y_off - ya8, ya_s, wy);
                                }
                                let wcr = vert_weight_idx(cr_ab1[c_ab], cr_ab1[c_ab + 1]);
                                if wcr != 0 {
                                    deblock_vert_8(planes.dst_cr, c_off - c8, c_s, wcr);
                                }
                                let wcb = vert_weight_idx(cb_ab1[c_ab], cb_ab1[c_ab + 1]);
                                if wcb != 0 {
                                    deblock_vert_8(planes.dst_cb, c_off - c8, c_s, wcb);
                                }
                            }
                        }
                        if (flags & 0x10_0000) == 0 {
                            let d0 = mv_diff_gt1(mv_above[mv_ab_base + 4], mv_above[mv_ab_base + 6]);
                            let d1 = mv_diff_gt1(mv_above[mv_ab_base + 5], mv_above[mv_ab_base + 7]);
                            if d0 || d1 {
                                deblock_vert_8(planes.dst_y, y_off - ya8 + 16, ya_s, 10);
                                deblock_vert_8(planes.dst_cr, c_off - c8 + 8, c_s, 10);
                                deblock_vert_8(planes.dst_cb, c_off - c8 + 8, c_s, 10);
                            }
                        }
                    }
                } else {
                    // Above MB was Intra: DC smooth row `y - 8` + vertical deblock row `y - 8`
                    let m0 = dc_pair_mask(y_ab1[ya_ab + 1], y_ab1[ya_ab + 2]);
                    let m1 = dc_pair_mask(y_ab1[ya_ab + 3], y_ab1[ya_ab + 4]);
                    let mcr = dc_pair_mask(cr_ab1[c_ab + 1], cr_ab1[c_ab + 2]);
                    let mcb = dc_pair_mask(cb_ab1[c_ab + 1], cb_ab1[c_ab + 2]);
                    if m0 != 0 {
                        smooth_dc_pair(
                            y_ab2[ya_ab..ya_ab + 4].try_into().unwrap(),
                            y_ab1[ya_ab..ya_ab + 4].try_into().unwrap(),
                            pf.y_win[0][0..4].try_into().unwrap(),
                            thresh,
                            planes.dst_y,
                            y_off - ya8,
                            ya_s,
                            m0,
                        );
                    }
                    if m1 != 0 {
                        smooth_dc_pair(
                            y_ab2[ya_ab + 2..ya_ab + 6].try_into().unwrap(),
                            y_ab1[ya_ab + 2..ya_ab + 6].try_into().unwrap(),
                            pf.y_win[0][2..6].try_into().unwrap(),
                            thresh,
                            planes.dst_y,
                            y_off - ya8 + 16,
                            ya_s,
                            m1,
                        );
                    }
                    if mcr != 0 {
                        smooth_dc_pair(
                            cr_ab2[c_ab..c_ab + 4].try_into().unwrap(),
                            cr_ab1[c_ab..c_ab + 4].try_into().unwrap(),
                            pf.cr_win[0],
                            thresh,
                            planes.dst_cr,
                            c_off - c8,
                            c_s,
                            mcr,
                        );
                    }
                    if mcb != 0 {
                        smooth_dc_pair(
                            cb_ab2[c_ab..c_ab + 4].try_into().unwrap(),
                            cb_ab1[c_ab..c_ab + 4].try_into().unwrap(),
                            pf.cb_win[0],
                            thresh,
                            planes.dst_cb,
                            c_off - c8,
                            c_s,
                            mcb,
                        );
                    }
                    if (flags & 0x4000) == 0 {
                        if (flags & 0x40200) == 0 {
                            let wy = vert_weight_idx(y_ab1[ya_ab], y_ab1[ya_ab + 1]);
                            if wy != 0 {
                                deblock_vert_8(planes.dst_y, y_off - ya8, ya_s, wy);
                            }
                            let wcr = vert_weight_idx(cr_ab1[c_ab], cr_ab1[c_ab + 1]);
                            if wcr != 0 {
                                deblock_vert_8(planes.dst_cr, c_off - c8, c_s, wcr);
                            }
                            let wcb = vert_weight_idx(cb_ab1[c_ab], cb_ab1[c_ab + 1]);
                            if wcb != 0 {
                                deblock_vert_8(planes.dst_cb, c_off - c8, c_s, wcb);
                            }
                        }
                        if (flags & 0x08_0000) == 0 {
                            let wy = vert_weight_idx(y_ab1[ya_ab + 1], y_ab1[ya_ab + 2]);
                            if wy != 0 {
                                deblock_vert_8(planes.dst_y, y_off - ya8 + 8, ya_s, wy);
                            }
                        }
                        if (flags & 0x10_0000) == 0 {
                            let wy = vert_weight_idx(y_ab1[ya_ab + 2], y_ab1[ya_ab + 3]);
                            if wy != 0 {
                                deblock_vert_8(planes.dst_y, y_off - ya8 + 16, ya_s, wy);
                            }
                            let wcr = vert_weight_idx(cr_ab1[c_ab + 1], cr_ab1[c_ab + 2]);
                            if wcr != 0 {
                                deblock_vert_8(planes.dst_cr, c_off - c8 + 8, c_s, wcr);
                            }
                            let wcb = vert_weight_idx(cb_ab1[c_ab + 1], cb_ab1[c_ab + 2]);
                            if wcb != 0 {
                                deblock_vert_8(planes.dst_cb, c_off - c8 + 8, c_s, wcb);
                            }
                        }
                        if (flags & 0x20_0000) == 0 {
                            let wy = vert_weight_idx(y_ab1[ya_ab + 3], y_ab1[ya_ab + 4]);
                            if wy != 0 {
                                deblock_vert_8(planes.dst_y, y_off - ya8 + 24, ya_s, wy);
                            }
                        }
                    }
                }
            }

            // Now smooth row 0 of current delayed MB if it is Intra
            if cur_is_intra && (flags & 4) == 0 {
                let m0 = dc_pair_mask(pf.y_win[0][1], pf.y_win[0][2]);
                let m1 = dc_pair_mask(pf.y_win[0][3], pf.y_win[0][4]);
                let mcr = dc_pair_mask(pf.cr_win[0][1], pf.cr_win[0][2]);
                let mcb = dc_pair_mask(pf.cb_win[0][1], pf.cb_win[0][2]);
                if m0 != 0 {
                    smooth_dc_pair(
                        y_ab1[ya_ab..ya_ab + 4].try_into().unwrap(),
                        pf.y_win[0][0..4].try_into().unwrap(),
                        pf.y_win[1][0..4].try_into().unwrap(),
                        thresh,
                        planes.dst_y,
                        y_off,
                        ya_s,
                        m0,
                    );
                }
                if m1 != 0 {
                    smooth_dc_pair(
                        y_ab1[ya_ab + 2..ya_ab + 6].try_into().unwrap(),
                        pf.y_win[0][2..6].try_into().unwrap(),
                        pf.y_win[1][2..6].try_into().unwrap(),
                        thresh,
                        planes.dst_y,
                        y_off + 16,
                        ya_s,
                        m1,
                    );
                }
                if mcr != 0 {
                    smooth_dc_pair(
                        cr_ab1[c_ab..c_ab + 4].try_into().unwrap(),
                        pf.cr_win[0],
                        pf.cr_win[1],
                        thresh,
                        planes.dst_cr,
                        c_off,
                        c_s,
                        mcr,
                    );
                }
                if mcb != 0 {
                    smooth_dc_pair(
                        cb_ab1[c_ab..c_ab + 4].try_into().unwrap(),
                        pf.cb_win[0],
                        pf.cb_win[1],
                        thresh,
                        planes.dst_cb,
                        c_off,
                        c_s,
                        mcb,
                    );
                }
            }
        }

        if cur_is_intra {
            // Rows 1, 2, (3 if bottom) DC smooth + vertical deblocking for Intra MB
            if (flags & 4) == 0 {
                let m0 = dc_pair_mask(pf.y_win[1][1], pf.y_win[1][2]);
                let m1 = dc_pair_mask(pf.y_win[1][3], pf.y_win[1][4]);
                if m0 != 0 {
                    smooth_dc_pair(
                        pf.y_win[0][0..4].try_into().unwrap(),
                        pf.y_win[1][0..4].try_into().unwrap(),
                        pf.y_win[2][0..4].try_into().unwrap(),
                        thresh,
                        planes.dst_y,
                        y_off + ya8,
                        ya_s,
                        m0,
                    );
                }
                if m1 != 0 {
                    smooth_dc_pair(
                        pf.y_win[0][2..6].try_into().unwrap(),
                        pf.y_win[1][2..6].try_into().unwrap(),
                        pf.y_win[2][2..6].try_into().unwrap(),
                        thresh,
                        planes.dst_y,
                        y_off + ya8 + 16,
                        ya_s,
                        m1,
                    );
                }
                if (flags & 0x4000) == 0 {
                    if (flags & 0x40200) == 0 {
                        let w0 = vert_weight_idx(pf.y_win[0][0], pf.y_win[0][1]);
                        if w0 != 0 {
                            deblock_vert_8(planes.dst_y, y_off, ya_s, w0);
                        }
                        let wcr = vert_weight_idx(pf.cr_win[0][0], pf.cr_win[0][1]);
                        if wcr != 0 {
                            deblock_vert_8(planes.dst_cr, c_off, c_s, wcr);
                        }
                        let wcb = vert_weight_idx(pf.cb_win[0][0], pf.cb_win[0][1]);
                        if wcb != 0 {
                            deblock_vert_8(planes.dst_cb, c_off, c_s, wcb);
                        }
                        let w1 = vert_weight_idx(pf.y_win[1][0], pf.y_win[1][1]);
                        if w1 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8, ya_s, w1);
                        }
                    }
                    if (flags & 0x08_0000) == 0 {
                        let w0 = vert_weight_idx(pf.y_win[0][1], pf.y_win[0][2]);
                        if w0 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + 8, ya_s, w0);
                        }
                        let w1 = vert_weight_idx(pf.y_win[1][1], pf.y_win[1][2]);
                        if w1 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 + 8, ya_s, w1);
                        }
                    }
                    if (flags & 0x10_0000) == 0 {
                        let w0 = vert_weight_idx(pf.y_win[0][2], pf.y_win[0][3]);
                        if w0 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + 16, ya_s, w0);
                        }
                        let w1 = vert_weight_idx(pf.y_win[1][2], pf.y_win[1][3]);
                        if w1 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 + 16, ya_s, w1);
                        }
                        let wcr = vert_weight_idx(pf.cr_win[0][1], pf.cr_win[0][2]);
                        if wcr != 0 {
                            deblock_vert_8(planes.dst_cr, c_off + 8, c_s, wcr);
                        }
                        let wcb = vert_weight_idx(pf.cb_win[0][1], pf.cb_win[0][2]);
                        if wcb != 0 {
                            deblock_vert_8(planes.dst_cb, c_off + 8, c_s, wcb);
                        }
                    }
                    if (flags & 0x20_0000) == 0 {
                        let w0 = vert_weight_idx(pf.y_win[0][3], pf.y_win[0][4]);
                        if w0 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + 24, ya_s, w0);
                        }
                        let w1 = vert_weight_idx(pf.y_win[1][3], pf.y_win[1][4]);
                        if w1 != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 + 24, ya_s, w1);
                        }
                    }
                }
            }
            if (flags & 3) == 0 {
                let m0 = dc_pair_mask(pf.y_win[2][1], pf.y_win[2][2]);
                let m1 = dc_pair_mask(pf.y_win[2][3], pf.y_win[2][4]);
                if m0 != 0 {
                    smooth_dc_pair(
                        pf.y_win[1][0..4].try_into().unwrap(),
                        pf.y_win[2][0..4].try_into().unwrap(),
                        pf.y_win[3][0..4].try_into().unwrap(),
                        thresh,
                        planes.dst_y,
                        y_off + ya8 * 2,
                        ya_s,
                        m0,
                    );
                }
                if m1 != 0 {
                    smooth_dc_pair(
                        pf.y_win[1][2..6].try_into().unwrap(),
                        pf.y_win[2][2..6].try_into().unwrap(),
                        pf.y_win[3][2..6].try_into().unwrap(),
                        thresh,
                        planes.dst_y,
                        y_off + ya8 * 2 + 16,
                        ya_s,
                        m1,
                    );
                }
                if (flags & 0x4000) == 0 {
                    if (flags & 0x40200) == 0 {
                        let w = vert_weight_idx(pf.y_win[2][0], pf.y_win[2][1]);
                        if w != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2, ya_s, w);
                        }
                    }
                    if (flags & 0x08_0000) == 0 {
                        let w = vert_weight_idx(pf.y_win[2][1], pf.y_win[2][2]);
                        if w != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2 + 8, ya_s, w);
                        }
                    }
                    if (flags & 0x10_0000) == 0 {
                        let w = vert_weight_idx(pf.y_win[2][2], pf.y_win[2][3]);
                        if w != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2 + 16, ya_s, w);
                        }
                    }
                    if (flags & 0x20_0000) == 0 {
                        let w = vert_weight_idx(pf.y_win[2][3], pf.y_win[2][4]);
                        if w != 0 {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2 + 24, ya_s, w);
                        }
                    }
                }
                if (flags & 0x100) != 0 {
                    let m0 = dc_pair_mask(pf.y_win[3][1], pf.y_win[3][2]);
                    let m1 = dc_pair_mask(pf.y_win[3][3], pf.y_win[3][4]);
                    let mcr = dc_pair_mask(pf.cr_win[1][1], pf.cr_win[1][2]);
                    let mcb = dc_pair_mask(pf.cb_win[1][1], pf.cb_win[1][2]);
                    if m0 != 0 {
                        let w: [u16; 4] = pf.y_win[3][0..4].try_into().unwrap();
                        smooth_dc_pair(
                            pf.y_win[2][0..4].try_into().unwrap(),
                            w,
                            w,
                            thresh,
                            planes.dst_y,
                            y_off + ya8 * 3,
                            ya_s,
                            m0,
                        );
                    }
                    if m1 != 0 {
                        let w: [u16; 4] = pf.y_win[3][2..6].try_into().unwrap();
                        smooth_dc_pair(
                            pf.y_win[2][2..6].try_into().unwrap(),
                            w,
                            w,
                            thresh,
                            planes.dst_y,
                            y_off + ya8 * 3 + 16,
                            ya_s,
                            m1,
                        );
                    }
                    if mcr != 0 {
                        smooth_dc_pair(pf.cr_win[0], pf.cr_win[1], pf.cr_win[1], thresh, planes.dst_cr, c_off + c8, c_s, mcr);
                    }
                    if mcb != 0 {
                        smooth_dc_pair(pf.cb_win[0], pf.cb_win[1], pf.cb_win[1], thresh, planes.dst_cb, c_off + c8, c_s, mcb);
                    }
                    if (flags & 0x4000) == 0 {
                        if (flags & 0x40200) == 0 {
                            let w = vert_weight_idx(pf.y_win[3][0], pf.y_win[3][1]);
                            if w != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3, ya_s, w);
                            }
                            let wcr = vert_weight_idx(pf.cr_win[1][0], pf.cr_win[1][1]);
                            if wcr != 0 {
                                deblock_vert_8(planes.dst_cr, c_off + c8, c_s, wcr);
                            }
                            let wcb = vert_weight_idx(pf.cb_win[1][0], pf.cb_win[1][1]);
                            if wcb != 0 {
                                deblock_vert_8(planes.dst_cb, c_off + c8, c_s, wcb);
                            }
                        }
                        if (flags & 0x08_0000) == 0 {
                            let w = vert_weight_idx(pf.y_win[3][1], pf.y_win[3][2]);
                            if w != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3 + 8, ya_s, w);
                            }
                        }
                        if (flags & 0x10_0000) == 0 {
                            let w = vert_weight_idx(pf.y_win[3][2], pf.y_win[3][3]);
                            if w != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3 + 16, ya_s, w);
                            }
                            let wcr = vert_weight_idx(pf.cr_win[1][1], pf.cr_win[1][2]);
                            if wcr != 0 {
                                deblock_vert_8(planes.dst_cr, c_off + c8 + 8, c_s, wcr);
                            }
                            let wcb = vert_weight_idx(pf.cb_win[1][1], pf.cb_win[1][2]);
                            if wcb != 0 {
                                deblock_vert_8(planes.dst_cb, c_off + c8 + 8, c_s, wcb);
                            }
                        }
                        if (flags & 0x20_0000) == 0 {
                            let w = vert_weight_idx(pf.y_win[3][3], pf.y_win[3][4]);
                            if w != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3 + 24, ya_s, w);
                            }
                        }
                    }
                }
            }

            // Horizontal edge deblocking for Intra MB
            if (flags & 0x8000) == 0 {
                let y_m2 = y_off.wrapping_sub(ya_s * 2);
                let c_m2 = c_off.wrapping_sub(c_s * 2);
                flush_delayed_hdeb(
                    planes.dst_y,
                    y_m2,
                    ya_s,
                    planes.dst_cr,
                    c_m2,
                    planes.dst_cb,
                    c_m2,
                    c_s,
                    pf.hdeb,
                    false,
                );

                let mut next_d0 = 0u32;
                let mut next_d1 = 0u32;
                let mut next_d2 = 0u32;

                if (flags & 0x84) == 0 {
                    let ab_intra = (y_ab1[ya_ab + 1] & 0x8000) != 0;
                    if !ab_intra {
                        if (flags & 0x1000_0000) == 0 {
                            let b = horiz_pair_byte(
                                y_ab1[ya_ab + 1],
                                pf.y_win[0][1],
                                y_ab1[ya_ab + 2],
                                pf.y_win[0][2],
                            );
                            apply_hdeb_byte(planes.dst_y, y_m2, ya_s, b);
                            next_d0 |= (horiz_pair_byte(
                                y_ab1[ya_ab + 3],
                                pf.y_win[0][3],
                                y_ab1[ya_ab + 4],
                                pf.y_win[0][4],
                            ) as u32)
                                << 8;
                        }
                        if (flags & 0x0400_0000) == 0 {
                            let ab_mv = dmx * 8;
                            if mv_diff_gt1(mv_above[ab_mv + 4], mv_above[ab_mv])
                                || mv_diff_gt1(mv_above[ab_mv + 5], mv_above[ab_mv + 1])
                            {
                                next_d1 |= 0x0a;
                                next_d2 |= 0x0a;
                            }
                            if mv_diff_gt1(mv_above[ab_mv + 6], mv_above[ab_mv + 2])
                                || mv_diff_gt1(mv_above[ab_mv + 7], mv_above[ab_mv + 3])
                            {
                                next_d1 |= 0xa0;
                                next_d2 |= 0xa0;
                            }
                        }
                    } else {
                        if (flags & 0x0800_0000) == 0 {
                            let b = horiz_pair_byte(
                                y_ab2[ya_ab + 1],
                                y_ab1[ya_ab + 1],
                                y_ab2[ya_ab + 2],
                                y_ab1[ya_ab + 2],
                            );
                            apply_hdeb_byte(planes.dst_y, y_m2 - ya8, ya_s, b);
                            next_d0 |= horiz_pair_byte(
                                y_ab2[ya_ab + 3],
                                y_ab1[ya_ab + 3],
                                y_ab2[ya_ab + 4],
                                y_ab1[ya_ab + 4],
                            ) as u32;
                        }
                        if (flags & 0x0400_0000) == 0 {
                            next_d1 |= horiz_pair_byte(
                                cr_ab2[c_ab + 1],
                                cr_ab1[c_ab + 1],
                                cr_ab2[c_ab + 2],
                                cr_ab1[c_ab + 2],
                            ) as u32;
                            next_d2 |= horiz_pair_byte(
                                cb_ab2[c_ab + 1],
                                cb_ab1[c_ab + 1],
                                cb_ab2[c_ab + 2],
                                cb_ab1[c_ab + 2],
                            ) as u32;
                        }
                        if (flags & 0x1000_0000) == 0 {
                            let b = horiz_pair_byte(
                                y_ab1[ya_ab + 1],
                                pf.y_win[0][1],
                                y_ab1[ya_ab + 2],
                                pf.y_win[0][2],
                            );
                            apply_hdeb_byte(planes.dst_y, y_m2, ya_s, b);
                            next_d0 |= (horiz_pair_byte(
                                y_ab1[ya_ab + 3],
                                pf.y_win[0][3],
                                y_ab1[ya_ab + 4],
                                pf.y_win[0][4],
                            ) as u32)
                                << 8;
                        }
                    }
                    if (flags & 0x1000_0000) == 0 {
                        next_d1 |= (horiz_pair_byte(
                            cr_ab1[c_ab + 1],
                            pf.cr_win[0][1],
                            cr_ab1[c_ab + 2],
                            pf.cr_win[0][2],
                        ) as u32)
                            << 8;
                        next_d2 |= (horiz_pair_byte(
                            cb_ab1[c_ab + 1],
                            pf.cb_win[0][1],
                            cb_ab1[c_ab + 2],
                            pf.cb_win[0][2],
                        ) as u32)
                            << 8;
                    }
                }
                if (flags & 0x2000_0004) == 0 {
                    let b = horiz_pair_byte(
                        pf.y_win[0][1],
                        pf.y_win[1][1],
                        pf.y_win[0][2],
                        pf.y_win[1][2],
                    );
                    apply_hdeb_byte(planes.dst_y, y_m2.wrapping_add(ya8), ya_s, b);
                    next_d0 |= (horiz_pair_byte(
                        pf.y_win[0][3],
                        pf.y_win[1][3],
                        pf.y_win[0][4],
                        pf.y_win[1][4],
                    ) as u32)
                        << 16;
                }
                if (flags & 3) == 0 {
                    if (flags & 0x4000_0000) == 0 && (flags & 4) == 0 {
                        let b = horiz_pair_byte(
                            pf.y_win[1][1],
                            pf.y_win[2][1],
                            pf.y_win[1][2],
                            pf.y_win[2][2],
                        );
                        apply_hdeb_byte(planes.dst_y, y_m2.wrapping_add(ya8 * 2), ya_s, b);
                        next_d0 |= (horiz_pair_byte(
                            pf.y_win[1][3],
                            pf.y_win[2][3],
                            pf.y_win[1][4],
                            pf.y_win[2][4],
                        ) as u32)
                            << 24;
                    }
                    if (flags & 0x100) != 0 {
                        if (flags & 0x8000_0000) == 0 {
                            let b = horiz_pair_byte(
                                pf.y_win[2][1],
                                pf.y_win[3][1],
                                pf.y_win[2][2],
                                pf.y_win[3][2],
                            );
                            apply_hdeb_byte(planes.dst_y, y_m2.wrapping_add(ya8 * 3), ya_s, b);
                            next_d1 |= (horiz_pair_byte(
                                pf.y_win[2][3],
                                pf.y_win[3][3],
                                pf.y_win[2][4],
                                pf.y_win[3][4],
                            ) as u32)
                                << 24;
                        }
                        if (flags & 0x4000_0000) == 0 {
                            next_d1 |= (horiz_pair_byte(
                                pf.cr_win[0][1],
                                pf.cr_win[1][1],
                                pf.cr_win[0][2],
                                pf.cr_win[1][2],
                            ) as u32)
                                << 16;
                            next_d2 |= (horiz_pair_byte(
                                pf.cb_win[0][1],
                                pf.cb_win[1][1],
                                pf.cb_win[0][2],
                                pf.cb_win[1][2],
                            ) as u32)
                                << 16;
                        }
                    }
                }
                pf.hdeb = [next_d0, next_d1, next_d2];
            }
        } else {
            // Inter MB vertical & horizontal deblocking (`LAB_18001f4b6`)
            let mv_base = dmx * 8;
            if (flags & 0x4000) == 0 {
                let left_intra = (pf.y_win[0][0] & 0x8000) != 0;
                if !left_intra {
                    if (flags & 4) == 0 {
                        if (flags & 0x40200) == 0
                            && (mv_diff_gt1(mv_cur[mv_base - 6], mv_cur[mv_base])
                                || mv_diff_gt1(mv_cur[mv_base - 5], mv_cur[mv_base + 1]))
                        {
                            deblock_vert_8(planes.dst_y, y_off, ya_s, 10);
                            deblock_vert_8(planes.dst_y, y_off + ya8, ya_s, 10);
                            deblock_vert_8(planes.dst_cr, c_off, c_s, 10);
                            deblock_vert_8(planes.dst_cb, c_off, c_s, 10);
                        }
                        if (flags & 0x10_0000) == 0
                            && (mv_diff_gt1(mv_cur[mv_base], mv_cur[mv_base + 2])
                                || mv_diff_gt1(mv_cur[mv_base + 1], mv_cur[mv_base + 3]))
                        {
                            deblock_vert_8(planes.dst_y, y_off + 16, ya_s, 10);
                            deblock_vert_8(planes.dst_y, y_off + ya8 + 16, ya_s, 10);
                            deblock_vert_8(planes.dst_cr, c_off + 8, c_s, 10);
                            deblock_vert_8(planes.dst_cb, c_off + 8, c_s, 10);
                        }
                    }
                    if (flags & 3) == 0 {
                        if (flags & 0x40200) == 0
                            && (mv_diff_gt1(mv_cur[mv_base - 2], mv_cur[mv_base + 4])
                                || mv_diff_gt1(mv_cur[mv_base - 1], mv_cur[mv_base + 5]))
                        {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2, ya_s, 10);
                            if (flags & 0x100) != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3, ya_s, 10);
                                deblock_vert_8(planes.dst_cr, c_off + c8, c_s, 10);
                                deblock_vert_8(planes.dst_cb, c_off + c8, c_s, 10);
                            }
                        }
                        if (flags & 0x10_0000) == 0
                            && (mv_diff_gt1(mv_cur[mv_base + 4], mv_cur[mv_base + 6])
                                || mv_diff_gt1(mv_cur[mv_base + 5], mv_cur[mv_base + 7]))
                        {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2 + 16, ya_s, 10);
                            if (flags & 0x100) != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3 + 16, ya_s, 10);
                                deblock_vert_8(planes.dst_cr, c_off + c8 + 8, c_s, 10);
                                deblock_vert_8(planes.dst_cb, c_off + c8 + 8, c_s, 10);
                            }
                        }
                    }
                } else {
                    if (flags & 4) == 0 {
                        if (flags & 0x40200) == 0 {
                            let w0 = vert_weight_idx(pf.y_win[0][0], pf.y_win[0][1]);
                            if w0 != 0 {
                                deblock_vert_8(planes.dst_y, y_off, ya_s, w0);
                            }
                            let wcr = vert_weight_idx(pf.cr_win[0][0], pf.cr_win[0][1]);
                            if wcr != 0 {
                                deblock_vert_8(planes.dst_cr, c_off, c_s, wcr);
                            }
                            let wcb = vert_weight_idx(pf.cb_win[0][0], pf.cb_win[0][1]);
                            if wcb != 0 {
                                deblock_vert_8(planes.dst_cb, c_off, c_s, wcb);
                            }
                            let w1 = vert_weight_idx(pf.y_win[1][0], pf.y_win[1][1]);
                            if w1 != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8, ya_s, w1);
                            }
                        }
                        if (flags & 0x10_0000) == 0
                            && (mv_diff_gt1(mv_cur[mv_base], mv_cur[mv_base + 2])
                                || mv_diff_gt1(mv_cur[mv_base + 1], mv_cur[mv_base + 3]))
                        {
                            deblock_vert_8(planes.dst_y, y_off + 16, ya_s, 10);
                            deblock_vert_8(planes.dst_y, y_off + ya8 + 16, ya_s, 10);
                            deblock_vert_8(planes.dst_cr, c_off + 8, c_s, 10);
                            deblock_vert_8(planes.dst_cb, c_off + 8, c_s, 10);
                        }
                    }
                    if (flags & 3) == 0 {
                        if (flags & 0x40200) == 0 {
                            let w2 = vert_weight_idx(pf.y_win[2][0], pf.y_win[2][1]);
                            if w2 != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 2, ya_s, w2);
                            }
                            if (flags & 0x100) != 0 {
                                let w3 = vert_weight_idx(pf.y_win[3][0], pf.y_win[3][1]);
                                if w3 != 0 {
                                    deblock_vert_8(planes.dst_y, y_off + ya8 * 3, ya_s, w3);
                                }
                                let wcr = vert_weight_idx(pf.cr_win[1][0], pf.cr_win[1][1]);
                                if wcr != 0 {
                                    deblock_vert_8(planes.dst_cr, c_off + c8, c_s, wcr);
                                }
                                let wcb = vert_weight_idx(pf.cb_win[1][0], pf.cb_win[1][1]);
                                if wcb != 0 {
                                    deblock_vert_8(planes.dst_cb, c_off + c8, c_s, wcb);
                                }
                            }
                        }
                        if (flags & 0x10_0000) == 0
                            && (mv_diff_gt1(mv_cur[mv_base + 4], mv_cur[mv_base + 6])
                                || mv_diff_gt1(mv_cur[mv_base + 5], mv_cur[mv_base + 7]))
                        {
                            deblock_vert_8(planes.dst_y, y_off + ya8 * 2 + 16, ya_s, 10);
                            if (flags & 0x100) != 0 {
                                deblock_vert_8(planes.dst_y, y_off + ya8 * 3 + 16, ya_s, 10);
                                deblock_vert_8(planes.dst_cr, c_off + c8 + 8, c_s, 10);
                                deblock_vert_8(planes.dst_cb, c_off + c8 + 8, c_s, 10);
                            }
                        }
                    }
                }
            }

            if (flags & 0x8000) == 0 {
                let y_m2 = y_off.wrapping_sub(ya_s * 2);
                let c_m2 = c_off.wrapping_sub(c_s * 2);
                flush_delayed_hdeb(
                    planes.dst_y,
                    y_m2,
                    ya_s,
                    planes.dst_cr,
                    c_m2,
                    planes.dst_cb,
                    c_m2,
                    c_s,
                    pf.hdeb,
                    false,
                );

                let mut next_d0 = 0u32;
                let mut next_d1 = 0u32;
                let mut next_d2 = 0u32;

                if (flags & 0x84) == 0 {
                    let ab_intra = (y_ab1[ya_ab + 1] & 0x8000) != 0;
                    if !ab_intra {
                        if (flags & 0x1000_0000) == 0 {
                            if mv_diff_gt1(mv_cur[mv_base], mv_above[mv_base + 4])
                                || mv_diff_gt1(mv_cur[mv_base + 1], mv_above[mv_base + 5])
                            {
                                deblock_horiz_16(planes.dst_y, y_m2, ya_s, 10, 10);
                                next_d1 |= 0x0a00;
                                next_d2 |= 0x0a00;
                            }
                            if mv_diff_gt1(mv_cur[mv_base + 2], mv_above[mv_base + 6])
                                || mv_diff_gt1(mv_cur[mv_base + 3], mv_above[mv_base + 7])
                            {
                                next_d0 |= 0xaa00;
                                next_d1 |= 0xa000;
                                next_d2 |= 0xa000;
                            }
                        }
                        if (flags & 0x0400_0000) == 0 {
                            if mv_diff_gt1(mv_above[mv_base + 4], mv_above[mv_base])
                                || mv_diff_gt1(mv_above[mv_base + 5], mv_above[mv_base + 1])
                            {
                                next_d1 |= 0x0a;
                                next_d2 |= 0x0a;
                            }
                            if mv_diff_gt1(mv_above[mv_base + 6], mv_above[mv_base + 2])
                                || mv_diff_gt1(mv_above[mv_base + 7], mv_above[mv_base + 3])
                            {
                                next_d1 |= 0xa0;
                                next_d2 |= 0xa0;
                            }
                        }
                    } else {
                        if (flags & 0x0800_0000) == 0 {
                            let b = horiz_pair_byte(
                                y_ab2[ya_ab + 1],
                                y_ab1[ya_ab + 1],
                                y_ab2[ya_ab + 2],
                                y_ab1[ya_ab + 2],
                            );
                            apply_hdeb_byte(planes.dst_y, y_m2 - ya8, ya_s, b);
                            next_d0 |= horiz_pair_byte(
                                y_ab2[ya_ab + 3],
                                y_ab1[ya_ab + 3],
                                y_ab2[ya_ab + 4],
                                y_ab1[ya_ab + 4],
                            ) as u32;
                        }
                        if (flags & 0x0400_0000) == 0 {
                            next_d1 |= horiz_pair_byte(
                                cr_ab2[c_ab + 1],
                                cr_ab1[c_ab + 1],
                                cr_ab2[c_ab + 2],
                                cr_ab1[c_ab + 2],
                            ) as u32;
                            next_d2 |= horiz_pair_byte(
                                cb_ab2[c_ab + 1],
                                cb_ab1[c_ab + 1],
                                cb_ab2[c_ab + 2],
                                cb_ab1[c_ab + 2],
                            ) as u32;
                        }
                        if (flags & 0x1000_0000) == 0 {
                            let b = horiz_pair_byte(
                                y_ab1[ya_ab + 1],
                                pf.y_win[0][1],
                                y_ab1[ya_ab + 2],
                                pf.y_win[0][2],
                            );
                            apply_hdeb_byte(planes.dst_y, y_m2, ya_s, b);
                            next_d0 |= (horiz_pair_byte(
                                y_ab1[ya_ab + 3],
                                pf.y_win[0][3],
                                y_ab1[ya_ab + 4],
                                pf.y_win[0][4],
                            ) as u32)
                                << 8;
                            next_d1 |= (horiz_pair_byte(
                                cr_ab1[c_ab + 1],
                                pf.cr_win[0][1],
                                cr_ab1[c_ab + 2],
                                pf.cr_win[0][2],
                            ) as u32)
                                << 8;
                            next_d2 |= (horiz_pair_byte(
                                cb_ab1[c_ab + 1],
                                pf.cb_win[0][1],
                                cb_ab1[c_ab + 2],
                                pf.cb_win[0][2],
                            ) as u32)
                                << 8;
                        }
                    }
                }
                if (flags & 3) == 0 {
                    if (flags & 0x4000_0000) == 0 && (flags & 4) == 0 {
                        if mv_diff_gt1(mv_cur[mv_base], mv_cur[mv_base + 4])
                            || mv_diff_gt1(mv_cur[mv_base + 1], mv_cur[mv_base + 5])
                        {
                            deblock_horiz_16(planes.dst_y, y_m2.wrapping_add(ya8 * 2), ya_s, 10, 10);
                        }
                        if mv_diff_gt1(mv_cur[mv_base + 2], mv_cur[mv_base + 6])
                            || mv_diff_gt1(mv_cur[mv_base + 3], mv_cur[mv_base + 7])
                        {
                            next_d0 |= 0xaa00_0000;
                        }
                    }
                    if (flags & 0x4000_0100) == 0x100 {
                        if mv_diff_gt1(mv_cur[mv_base + 4], mv_cur[mv_base])
                            || mv_diff_gt1(mv_cur[mv_base + 5], mv_cur[mv_base + 1])
                        {
                            next_d1 |= 0x000a_0000;
                            next_d2 |= 0x000a_0000;
                        }
                        if mv_diff_gt1(mv_cur[mv_base + 6], mv_cur[mv_base + 2])
                            || mv_diff_gt1(mv_cur[mv_base + 7], mv_cur[mv_base + 3])
                        {
                            next_d1 |= 0x00a0_0000;
                            next_d2 |= 0x00a0_0000;
                        }
                    }
                }
                pf.hdeb = [next_d0, next_d1, next_d2];
            }
        }

        // Save bottom two rows of delayed MB into `ab2` / `ab1` for the next MB row
        if planes.dst_a.is_some() {
            a_ab2[ya_ab..ya_ab + 4].copy_from_slice(&pf.a_win[2][0..4]);
            a_ab1[ya_ab..ya_ab + 4].copy_from_slice(&pf.a_win[3][0..4]);
        }
        if planes.dst_h.is_some() {
            h_ab2[ya_ab..ya_ab + 4].copy_from_slice(&pf.h_win[2][0..4]);
            h_ab1[ya_ab..ya_ab + 4].copy_from_slice(&pf.h_win[3][0..4]);
        }
        y_ab2[ya_ab..ya_ab + 4].copy_from_slice(&pf.y_win[2][0..4]);
        y_ab1[ya_ab..ya_ab + 4].copy_from_slice(&pf.y_win[3][0..4]);
        cr_ab2[c_ab..c_ab + 2].copy_from_slice(&pf.cr_win[0][0..2]);
        cr_ab1[c_ab..c_ab + 2].copy_from_slice(&pf.cr_win[1][0..2]);
        cb_ab2[c_ab..c_ab + 2].copy_from_slice(&pf.cb_win[0][0..2]);
        cb_ab1[c_ab..c_ab + 2].copy_from_slice(&pf.cb_win[1][0..2]);

        if (flags & 0x40) == 0 {
            return;
        }
        flushing = true;
    }
}

const MAX_SLICES: usize = 8;

/// Reusable per-slice Pass 1 scratch and recorded Pass 2 post-filter metadata.
#[derive(Default)]
struct SliceScratch {
    q_row_a: Vec<[u8; 2]>,
    q_row_b: Vec<[u8; 2]>,
    y_info: Vec<[u16; 16]>,
    cr_info: Vec<[u16; 4]>,
    cb_info: Vec<[u16; 4]>,
    a_info: Vec<[u16; 16]>,
    h_info: Vec<[u16; 16]>,
    mv_rows: Vec<i32>,
    end_pos: usize,
}

impl SliceScratch {
    fn prepare(
        &mut self,
        mb_cols: usize,
        mb_rows: usize,
        is_keyframe: bool,
        alpha_coded: bool,
        hdr_coded: bool,
    ) {
        let total_mbs = mb_cols * mb_rows;
        reset_scratch_vec(&mut self.q_row_a, mb_cols, [16u8; 2]);
        reset_scratch_vec(&mut self.q_row_b, mb_cols, [16u8; 2]);
        // Every active slot in `*_info` and `mv_rows` is unconditionally written by Pass 1,
        // so `resize` preserves allocated capacity and avoids zeroing stale bytes every frame.
        self.y_info.resize(total_mbs, [0u16; 16]);
        self.cr_info.resize(total_mbs, [0u16; 4]);
        self.cb_info.resize(total_mbs, [0u16; 4]);
        if alpha_coded {
            self.a_info.resize(total_mbs, [0u16; 16]);
        }
        if hdr_coded {
            self.h_info.resize(total_mbs, [0u16; 16]);
        }
        if !is_keyframe {
            self.mv_rows.resize(total_mbs * 8, 0i32);
        }
        self.end_pos = 0;
    }
}

/// Reusable per-frame row/bitmap scratch buffers for [`decode_frame_with_scratch`].
///
/// Reusing one `DecodeScratch` across frames eliminates the ~16 per-frame `Vec` allocations
/// (and skips allocating `a_ab*` / `h_ab*` altogether when alpha / HDR destination planes are
/// absent, and skips allocating `workers` altogether on single-slice streams).
#[derive(Default)]
pub struct DecodeScratch {
    row_skip: Vec<u8>,
    col_skip: Vec<u8>,
    mv_row_a: Vec<i32>,
    mv_row_b: Vec<i32>,
    q_row_a: Vec<[u8; 2]>,
    q_row_b: Vec<[u8; 2]>,
    y_ab2: Vec<u16>,
    y_ab1: Vec<u16>,
    a_ab2: Vec<u16>,
    a_ab1: Vec<u16>,
    h_ab2: Vec<u16>,
    h_ab1: Vec<u16>,
    cr_ab2: Vec<u16>,
    cr_ab1: Vec<u16>,
    cb_ab2: Vec<u16>,
    cb_ab1: Vec<u16>,
    workers: Vec<SliceScratch>,
}

#[inline]
fn reset_scratch_vec<T: Copy>(buf: &mut Vec<T>, len: usize, val: T) {
    buf.clear();
    buf.resize(len, val);
}

impl DecodeScratch {
    /// Allocate an empty scratch instance (buffers grow lazily to match the decoded resolution).
    pub fn new() -> Self {
        Self::default()
    }

    fn prepare_bitmaps(&mut self, ya_w: usize, ya_h: usize) {
        let row_skip_len = ((ya_h >> 3) + 7) >> 3;
        let col_skip_len = ((ya_w >> 3) + 7) >> 3;
        reset_scratch_vec(&mut self.row_skip, row_skip_len.max(1) + 4, 0u8);
        reset_scratch_vec(&mut self.col_skip, col_skip_len.max(1) + 4, 0u8);
    }

    fn prepare_seq_rows(&mut self, ya_w: usize) {
        let mb_cols = ya_w >> 5;
        reset_scratch_vec(&mut self.mv_row_a, mb_cols * 8, 0i32);
        reset_scratch_vec(&mut self.mv_row_b, mb_cols * 8, 0i32);
        reset_scratch_vec(&mut self.q_row_a, mb_cols, [16u8; 2]);
        reset_scratch_vec(&mut self.q_row_b, mb_cols, [16u8; 2]);
    }

    fn prepare_postfilter(&mut self, ya_w: usize, need_alpha: bool, need_hdr: bool) {
        let mb_cols = ya_w >> 5;
        let ya_info_len = mb_cols * 4 + 2;
        let c_info_len = mb_cols * 2 + 2;
        reset_scratch_vec(&mut self.y_ab2, ya_info_len, 0u16);
        reset_scratch_vec(&mut self.y_ab1, ya_info_len, 0u16);
        if need_alpha {
            reset_scratch_vec(&mut self.a_ab2, ya_info_len, 0u16);
            reset_scratch_vec(&mut self.a_ab1, ya_info_len, 0u16);
        }
        if need_hdr {
            reset_scratch_vec(&mut self.h_ab2, ya_info_len, 0u16);
            reset_scratch_vec(&mut self.h_ab1, ya_info_len, 0u16);
        }
        reset_scratch_vec(&mut self.cr_ab2, c_info_len, 0u16);
        reset_scratch_vec(&mut self.cr_ab1, c_info_len, 0u16);
        reset_scratch_vec(&mut self.cb_ab2, c_info_len, 0u16);
        reset_scratch_vec(&mut self.cb_ab1, c_info_len, 0u16);
    }

    #[cfg(test)]
    fn prepare(&mut self, ya_w: usize, ya_h: usize, need_alpha: bool, need_hdr: bool) {
        self.prepare_bitmaps(ya_w, ya_h);
        self.prepare_seq_rows(ya_w);
        self.prepare_postfilter(ya_w, need_alpha, need_hdr);
    }
}

#[derive(Clone, Copy, Default)]
struct SlicePlan {
    /// Starting luma pixel row (always a multiple of 32).
    row_start: usize,
    /// Exclusive ending luma pixel row in MB-row units (`row_start + mb_rows * 32`).
    row_end: usize,
    /// Number of 32-pixel MB rows decoded by this slice.
    mb_rows: usize,
    /// First luma pixel row inside the destination plane (clamped to `ya_h`).
    px_start: usize,
    /// Exclusive last luma pixel row inside the destination plane (clamped to `ya_h`).
    px_end: usize,
    /// Starting byte offset in `packet` (`hdr_offset` for slice 0; slice 0 starts after bitmaps).
    byte_start: usize,
    /// Exclusive ending byte offset in `packet`.
    byte_end: usize,
    /// Whether `bs.align_u32(); bs.byte_pos()` must equal `byte_end` (`k + 1 < num_slices`).
    check_end: bool,
}

/// Immutable per-frame context shared across Pass 1 slice workers (and sequential decode).
struct FrameDecodeCtx<'a> {
    ya_w: usize,
    ya_h: usize,
    ya_s: usize,
    c_s: usize,
    mb_cols: usize,
    w2: i32,
    h2: i32,
    frame_flags: u32,
    base_flags: u32,
    is_keyframe: bool,
    alpha_coded: bool,
    const_alpha: bool,
    const_alpha_val: u8,
    hdr_coded: bool,
    row_skip: &'a [u8],
    col_skip: &'a [u8],
    ref_y: &'a [u8],
    ref_cr: &'a [u8],
    ref_cb: &'a [u8],
    ref_a: Option<&'a [u8]>,
    ref_h: Option<&'a [u8]>,
}

/// Mutable destination stripes owned exclusively by one slice (or the full frame sequentially).
struct DstStripes<'a> {
    y: &'a mut [u8],
    cr: &'a mut [u8],
    cb: &'a mut [u8],
    a: Option<&'a mut [u8]>,
    h: Option<&'a mut [u8]>,
}

struct MbRowState {
    mtf: [u8; 4],
    cbp_intra_y: u32,
    cbp_intra_cr: u32,
    cbp_intra_cb: u32,
    cbp_intra_a: u32,
    cbp_intra_h: u32,
    cbp_inter_y: u32,
    cbp_inter_cr: u32,
    cbp_inter_cb: u32,
    cbp_inter_a: u32,
    cbp_inter_h: u32,
    dc_y: [i32; 16],
    dc_a: [i32; 16],
    dc_h: [i32; 16],
    dc_cr: [i32; 4],
    dc_cb: [i32; 4],
    prev_intra: bool,
}

impl MbRowState {
    #[inline]
    fn new() -> Self {
        Self {
            mtf: [2, 3, 1, 0],
            cbp_intra_y: 0,
            cbp_intra_cr: 0,
            cbp_intra_cb: 0,
            cbp_intra_a: 0,
            cbp_intra_h: 0,
            cbp_inter_y: 0,
            cbp_inter_cr: 0,
            cbp_inter_cb: 0,
            cbp_inter_a: 0,
            cbp_inter_h: 0,
            dc_y: [0; 16],
            dc_a: [0; 16],
            dc_h: [0; 16],
            dc_cr: [0; 4],
            dc_cb: [0; 4],
            prev_intra: false,
        }
    }
}

struct EdgeScratch {
    y: [u8; 256],
    a: [u8; 256],
    h: [u8; 256],
    cr: [u8; 128],
    cb: [u8; 128],
}

impl EdgeScratch {
    #[inline]
    fn new() -> Self {
        Self {
            y: [0; 256],
            a: [0; 256],
            h: [0; 256],
            cr: [0; 128],
            cb: [0; 128],
        }
    }
}

struct MbInfo {
    y: [u16; 16],
    cr: [u16; 4],
    cb: [u16; 4],
    a: [u16; 16],
    h: [u16; 16],
}

struct AboveRowInfo {
    y: [u16; 5],
    a: [u16; 5],
    h: [u16; 5],
    cr: [u16; 3],
    cb: [u16; 3],
}

#[inline]
fn slice_init_flags(row_start: usize, row_skip: &[u8], base_flags: u32, is_keyframe: bool) -> u32 {
    // Bit 0x80 marks the top of the frame (`y == 0`); bit 0x08 marks the top of a subsequent
    // slice (`y > 0`). All Pass 1 predictors (`q_cur`, `decode_dc*`, `decode_mvs`,
    // `intra_mv_median`, and `avg_*_pavgb` above-row DC derivation) test `(flags & 0x88) != 0`
    // and therefore never cross a slice boundary, while Pass 2 (`postfilter_mb`) tests only
    // `(flags & 0x80) != 0` and still filters smoothly across slice boundaries using the
    // prior slice's bottom-row info, MVs, and `row_skip` nibble (bits 26..27).
    let mut flags = if row_start == 0 {
        0x80u32
    } else {
        let prev_y = row_start - 32;
        let nib = (row_skip[prev_y >> 6] >> (((prev_y >> 3) & 4) as u32)) as u32;
        (nib << 28) | 8
    };
    flags |= base_flags;
    if is_keyframe {
        flags |= 0x10000;
    }
    flags
}

#[inline]
fn step_row_flags(row_flags_state: &mut u32, row_skip: &[u8], y_px: usize, ya_h: usize) -> u32 {
    let nib = (row_skip[y_px >> 6] >> (((y_px >> 3) & 4) as u32)) as u32;
    *row_flags_state =
        (nib << 28) | ((*row_flags_state >> 4) & 0x0c00_0000) | (*row_flags_state & 0x03ff_ffff);
    let mut row_flags = *row_flags_state;
    let next_y = y_px + 32;
    if ya_h <= next_y {
        row_flags |= 0x100;
        if ya_h < next_y {
            row_flags |= 0x101;
        }
    }
    row_flags
}

#[inline]
fn compute_mb_flags(
    col_carry: u32,
    row_flags: u32,
    col_skip: &[u8],
    mx: usize,
    mb_cols: usize,
) -> (u32, u32) {
    let x_px = mx * 32;
    let mut f = (col_carry & 0x03fc_0000) | row_flags;
    if mx == 0 {
        f |= 0x20;
    }
    if mx + 1 >= mb_cols {
        f |= 0x40;
    }
    if mx == 1 {
        f |= 0x200;
    }
    let cnib = ((col_skip[x_px >> 6] >> (((x_px >> 3) & 4) as u32)) & 0xf) as u32;
    let mb_flags = (cnib << 22) | ((f >> 4) & 0x003c_0000) | (f & 0xfc03_ffff);
    (f, mb_flags)
}

#[inline]
fn fill_const_alpha_row(
    dst_a: Option<&mut [u8]>,
    local_y_px: usize,
    ya_w: usize,
    ya_s: usize,
    row_flags: u32,
    val: u8,
) {
    if let Some(buf) = dst_a {
        if (row_flags & 4) == 0 {
            for r in 0..16 {
                let off = (local_y_px + r) * ya_s;
                buf[off..off + ya_w].fill(val);
            }
        }
        if (row_flags & 3) == 0 {
            for r in 16..32 {
                let off = (local_y_px + r) * ya_s;
                buf[off..off + ya_w].fill(val);
            }
        }
    }
}

/// Decode one macroblock (Pass 1 — pre-postfilter pixel reconstruction, MVs, and block info).
///
/// `y_px` is the global frame row (used for reference-plane addressing and MV clamping);
/// `local_y_px` is relative to the start of `dst`'s disjoint stripe (`== y_px` when sequential).
/// In single-pass execution `postfilter_mb` lags by 1 MB horizontally and 1 block row (`y - 8`)
/// vertically, so the `avg_*_pavgb` reads below always observe pre-postfilter pixels; deferring
/// `postfilter_mb` to Pass 2 is therefore bit-exact.
#[allow(clippy::too_many_arguments)]
#[inline]
fn decode_macroblock(
    ctx: &FrameDecodeCtx<'_>,
    bs: &mut BitReader<'_>,
    dst: &mut DstStripes<'_>,
    row_state: &mut MbRowState,
    edge: &mut EdgeScratch,
    mv_cur: &mut [i32],
    mv_above: &[i32],
    q_cur: &mut [[u8; 2]],
    mx: usize,
    y_px: usize,
    local_y_px: usize,
    f: u32,
    mb_flags: u32,
    get_above: impl FnOnce() -> AboveRowInfo,
) -> MbInfo {
    let ya_s = ctx.ya_s;
    let c_s = ctx.c_s;
    let x_px = mx * 32;
    let plane_flags = (f & 0x3ffff) | (ctx.frame_flags & 0x40000);
    let dst_y_off = local_y_px * ya_s + x_px;
    let dst_c_off = (local_y_px >> 1) * c_s + (x_px >> 1);
    let ref_y_off = y_px * ya_s + x_px;
    let ref_c_off = (y_px >> 1) * c_s + (x_px >> 1);

    let mode = if ctx.is_keyframe {
        0u8
    } else {
        decode_mode_mtf(bs, &mut row_state.mtf)
    };

    let mut cur_y_info = [0u16; 16];
    let mut cur_cr_info = [0u16; 4];
    let mut cur_cb_info = [0u16; 4];
    let mut cur_a_info = [0u16; 16];
    let mut cur_h_info = [0u16; 16];

    match mode {
        0 => {
            // Intra MB
            let mut above_y = [0i32; 8];
            let mut above_a = [0i32; 8];
            let mut above_h = [0i32; 8];
            let mut above_cr = [0i32; 4];
            let mut above_cb = [0i32; 4];

            if (f & 0x88) == 0 {
                let ab = get_above();
                // Sign-extend 12-bit DCs from above row info (`180022c20`)
                for k in 0..5 {
                    above_y[3 + k] = ((ab.y[k] << 4) as i16 >> 4) as i32;
                }
                for k in 0..3 {
                    above_cr[1 + k] = ((ab.cr[k] << 4) as i16 >> 4) as i32;
                    above_cb[1 + k] = ((ab.cb[k] << 4) as i16 >> 4) as i32;
                }
                if ctx.alpha_coded {
                    for k in 0..5 {
                        above_a[3 + k] = ((ab.a[k] << 4) as i16 >> 4) as i32;
                    }
                }
                if ctx.hdr_coded {
                    for k in 0..5 {
                        above_h[3 + k] = ((ab.h[k] << 4) as i16 >> 4) as i32;
                    }
                }

                let ya8 = ya_s * 8;
                let c8 = c_s * 8;
                if (ab.y[0] & 0x8000) == 0 && (mb_flags & 0x20) == 0 {
                    above_y[3] = avg_8x8_pavgb(dst.y, dst_y_off - ya8 - 8, ya_s);
                    above_cr[1] = avg_8x8_pavgb(dst.cr, dst_c_off - c8 - 8, c_s);
                    above_cb[1] = avg_8x8_pavgb(dst.cb, dst_c_off - c8 - 8, c_s);
                    if ctx.alpha_coded {
                        if let Some(ref buf) = dst.a {
                            above_a[3] = avg_8x8_pavgb(buf, dst_y_off - ya8 - 8, ya_s);
                        }
                    }
                    if ctx.hdr_coded {
                        if let Some(ref buf) = dst.h {
                            above_h[3] = avg_8x8_pavgb(buf, dst_y_off - ya8 - 8, ya_s);
                        }
                    }
                }
                if (ab.y[1] & 0x8000) == 0 {
                    let av_y = avg_32x8_pavgb(dst.y, dst_y_off - ya8, ya_s);
                    above_y[4..8].copy_from_slice(&av_y);
                    let av_cr = avg_16x8_pavgb(dst.cr, dst_c_off - c8, c_s);
                    above_cr[2..4].copy_from_slice(&av_cr);
                    let av_cb = avg_16x8_pavgb(dst.cb, dst_c_off - c8, c_s);
                    above_cb[2..4].copy_from_slice(&av_cb);
                    if ctx.alpha_coded {
                        if let Some(ref buf) = dst.a {
                            let av_a = avg_32x8_pavgb(buf, dst_y_off - ya8, ya_s);
                            above_a[4..8].copy_from_slice(&av_a);
                        }
                    }
                    if ctx.hdr_coded {
                        if let Some(ref buf) = dst.h {
                            let av_h = avg_32x8_pavgb(buf, dst_y_off - ya8, ya_s);
                            above_h[4..8].copy_from_slice(&av_h);
                        }
                    }
                }
            }

            // If previous MB on this row was Inter, derive left-edge DCs via pavgb averages
            if mx > 0 && !row_state.prev_intra {
                let use_top_scratch = (f & 4) != 0;
                let use_bot_scratch = !use_top_scratch && (f & 3) != 0;
                if use_top_scratch {
                    row_state.dc_y[5] = avg_8x8_pavgb(&edge.y, 8, 16);
                    row_state.dc_y[7] = avg_8x8_pavgb(&edge.y, 8 + 128, 16);
                    row_state.dc_cr[1] = avg_8x8_pavgb(&edge.cr, 8, 16);
                    row_state.dc_cb[1] = avg_8x8_pavgb(&edge.cb, 8, 16);
                    if ctx.alpha_coded {
                        row_state.dc_a[5] = avg_8x8_pavgb(&edge.a, 8, 16);
                        row_state.dc_a[7] = avg_8x8_pavgb(&edge.a, 8 + 128, 16);
                    }
                    if ctx.hdr_coded {
                        row_state.dc_h[5] = avg_8x8_pavgb(&edge.h, 8, 16);
                        row_state.dc_h[7] = avg_8x8_pavgb(&edge.h, 8 + 128, 16);
                    }
                } else {
                    row_state.dc_y[5] = avg_8x8_pavgb(dst.y, dst_y_off - 8, ya_s);
                    row_state.dc_y[7] = avg_8x8_pavgb(dst.y, dst_y_off + ya_s * 8 - 8, ya_s);
                    row_state.dc_cr[1] = avg_8x8_pavgb(dst.cr, dst_c_off - 8, c_s);
                    row_state.dc_cb[1] = avg_8x8_pavgb(dst.cb, dst_c_off - 8, c_s);
                    if ctx.alpha_coded {
                        if let Some(ref buf) = dst.a {
                            row_state.dc_a[5] = avg_8x8_pavgb(buf, dst_y_off - 8, ya_s);
                            row_state.dc_a[7] = avg_8x8_pavgb(buf, dst_y_off + ya_s * 8 - 8, ya_s);
                        }
                    }
                    if ctx.hdr_coded {
                        if let Some(ref buf) = dst.h {
                            row_state.dc_h[5] = avg_8x8_pavgb(buf, dst_y_off - 8, ya_s);
                            row_state.dc_h[7] = avg_8x8_pavgb(buf, dst_y_off + ya_s * 8 - 8, ya_s);
                        }
                    }
                }

                if use_bot_scratch {
                    row_state.dc_y[13] = avg_8x8_pavgb(&edge.y, 8, 16);
                    row_state.dc_y[15] = avg_8x8_pavgb(&edge.y, 8 + 128, 16);
                    row_state.dc_cr[3] = avg_8x8_pavgb(&edge.cr, 8, 16);
                    row_state.dc_cb[3] = avg_8x8_pavgb(&edge.cb, 8, 16);
                    if ctx.alpha_coded {
                        row_state.dc_a[13] = avg_8x8_pavgb(&edge.a, 8, 16);
                        row_state.dc_a[15] = avg_8x8_pavgb(&edge.a, 8 + 128, 16);
                    }
                    if ctx.hdr_coded {
                        row_state.dc_h[13] = avg_8x8_pavgb(&edge.h, 8, 16);
                        row_state.dc_h[15] = avg_8x8_pavgb(&edge.h, 8 + 128, 16);
                    }
                } else {
                    row_state.dc_y[13] = avg_8x8_pavgb(dst.y, dst_y_off + ya_s * 16 - 8, ya_s);
                    row_state.dc_y[15] = avg_8x8_pavgb(dst.y, dst_y_off + ya_s * 24 - 8, ya_s);
                    row_state.dc_cr[3] = avg_8x8_pavgb(dst.cr, dst_c_off + c_s * 8 - 8, c_s);
                    row_state.dc_cb[3] = avg_8x8_pavgb(dst.cb, dst_c_off + c_s * 8 - 8, c_s);
                    if ctx.alpha_coded {
                        if let Some(ref buf) = dst.a {
                            row_state.dc_a[13] =
                                avg_8x8_pavgb(buf, dst_y_off + ya_s * 16 - 8, ya_s);
                            row_state.dc_a[15] =
                                avg_8x8_pavgb(buf, dst_y_off + ya_s * 24 - 8, ya_s);
                        }
                    }
                    if ctx.hdr_coded {
                        if let Some(ref buf) = dst.h {
                            row_state.dc_h[13] =
                                avg_8x8_pavgb(buf, dst_y_off + ya_s * 16 - 8, ya_s);
                            row_state.dc_h[15] =
                                avg_8x8_pavgb(buf, dst_y_off + ya_s * 24 - 8, ya_s);
                        }
                    }
                }
            }

            let q_val = (decode_qdelta(bs, q_cur[mx][0] as i32) & 0xff) as u32;
            q_cur[mx][0] = q_val as u8;

            decode_intra_plane16(
                &mut row_state.dc_y,
                &above_y,
                Some((dst.y, dst_y_off, ya_s)),
                bs,
                &mut cur_y_info,
                plane_flags,
                q_val,
                &mut row_state.cbp_intra_y,
            );
            decode_intra_plane4(
                &mut row_state.dc_cr,
                &above_cr,
                dst.cr,
                dst_c_off,
                c_s,
                bs,
                &mut cur_cr_info,
                mb_flags,
                q_val,
                &mut row_state.cbp_intra_cr,
            );
            decode_intra_plane4(
                &mut row_state.dc_cb,
                &above_cb,
                dst.cb,
                dst_c_off,
                c_s,
                bs,
                &mut cur_cb_info,
                mb_flags,
                q_val,
                &mut row_state.cbp_intra_cb,
            );
            if ctx.alpha_coded {
                let dst_a_opt = dst.a.as_deref_mut().map(|b| (b, dst_y_off, ya_s));
                decode_intra_plane16(
                    &mut row_state.dc_a,
                    &above_a,
                    dst_a_opt,
                    bs,
                    &mut cur_a_info,
                    plane_flags,
                    q_val,
                    &mut row_state.cbp_intra_a,
                );
            }
            if ctx.hdr_coded {
                let dst_h_opt = dst.h.as_deref_mut().map(|b| (b, dst_y_off, ya_s));
                decode_intra_plane16(
                    &mut row_state.dc_h,
                    &above_h,
                    dst_h_opt,
                    bs,
                    &mut cur_h_info,
                    plane_flags,
                    q_val,
                    &mut row_state.cbp_intra_h,
                );
            }
            if !ctx.is_keyframe {
                intra_mv_median(mv_cur, mv_above, mx, mb_flags);
            }
        }
        1 => {
            // Skip / Copy from previous frame (zero MV)
            if (f & 4) == 0 {
                copy_16x16(ctx.ref_y, ref_y_off, ya_s, dst.y, dst_y_off, ya_s);
                copy_16x16(ctx.ref_y, ref_y_off + 16, ya_s, dst.y, dst_y_off + 16, ya_s);
                copy_16x8(ctx.ref_cr, ref_c_off, c_s, dst.cr, dst_c_off, c_s);
                copy_16x8(ctx.ref_cb, ref_c_off, c_s, dst.cb, dst_c_off, c_s);
            } else {
                copy_16x16(ctx.ref_y, ref_y_off + 16, ya_s, &mut edge.y, 0, 16);
                copy_16x8(ctx.ref_cr, ref_c_off, c_s, &mut edge.cr, 0, 16);
                copy_16x8(ctx.ref_cb, ref_c_off, c_s, &mut edge.cb, 0, 16);
            }
            if (f & 3) == 0 {
                let y16 = ya_s * 16;
                let c8 = c_s * 8;
                copy_16x16(ctx.ref_y, ref_y_off + y16, ya_s, dst.y, dst_y_off + y16, ya_s);
                copy_16x16(
                    ctx.ref_y,
                    ref_y_off + y16 + 16,
                    ya_s,
                    dst.y,
                    dst_y_off + y16 + 16,
                    ya_s,
                );
                copy_16x8(ctx.ref_cr, ref_c_off + c8, c_s, dst.cr, dst_c_off + c8, c_s);
                copy_16x8(ctx.ref_cb, ref_c_off + c8, c_s, dst.cb, dst_c_off + c8, c_s);
            } else if (f & 1) == 0 {
                copy_16x16(
                    ctx.ref_y,
                    ref_y_off + ya_s * 16 + 16,
                    ya_s,
                    &mut edge.y,
                    0,
                    16,
                );
                copy_16x8(ctx.ref_cr, ref_c_off + c_s * 8, c_s, &mut edge.cr, 0, 16);
                copy_16x8(ctx.ref_cb, ref_c_off + c_s * 8, c_s, &mut edge.cb, 0, 16);
            } else {
                copy_16x16(ctx.ref_y, ref_y_off + 16, ya_s, &mut edge.y, 0, 16);
                copy_16x8(ctx.ref_cr, ref_c_off, c_s, &mut edge.cr, 0, 16);
                copy_16x8(ctx.ref_cb, ref_c_off, c_s, &mut edge.cb, 0, 16);
            }
            if ctx.alpha_coded {
                if let (Some(da), Some(ra)) = (dst.a.as_deref_mut(), ctx.ref_a) {
                    copy_skip_plane16(ra, ref_y_off, da, dst_y_off, ya_s, f, &mut edge.a);
                }
            }
            if ctx.hdr_coded {
                if let (Some(dh), Some(rh)) = (dst.h.as_deref_mut(), ctx.ref_h) {
                    copy_skip_plane16(rh, ref_y_off, dh, dst_y_off, ya_s, f, &mut edge.h);
                }
            }
            mv_cur[mx * 8..mx * 8 + 8].fill(0);
        }
        2 => {
            // Inter MC-only (zero residual)
            decode_mvs(bs, mv_cur, mv_above, mx, mb_flags);
            let cmv = clamp_mvs(mv_cur, mx, x_px as i32, y_px as i32, ctx.w2, ctx.h2, mb_flags);
            mc_only_plane16(ctx.ref_y, dst.y, dst_y_off, ya_s, &cmv, f, &mut edge.y);
            mc_only_chroma(
                ctx.ref_cr,
                dst.cr,
                ctx.ref_cb,
                dst.cb,
                dst_c_off,
                c_s,
                &cmv,
                f,
                &mut edge.cr,
                &mut edge.cb,
            );
            if ctx.alpha_coded {
                if let (Some(da), Some(ra)) = (dst.a.as_deref_mut(), ctx.ref_a) {
                    mc_only_plane16(ra, da, dst_y_off, ya_s, &cmv, f, &mut edge.a);
                }
            }
            if ctx.hdr_coded {
                if let (Some(dh), Some(rh)) = (dst.h.as_deref_mut(), ctx.ref_h) {
                    mc_only_plane16(rh, dh, dst_y_off, ya_s, &cmv, f, &mut edge.h);
                }
            }
        }
        3 => {
            // Inter MC + residual
            decode_mvs(bs, mv_cur, mv_above, mx, mb_flags);
            let cmv = clamp_mvs(mv_cur, mx, x_px as i32, y_px as i32, ctx.w2, ctx.h2, mb_flags);
            let q_val = (decode_qdelta(bs, q_cur[mx][1] as i32) & 0xff) as u32;
            q_cur[mx][1] = q_val as u8;

            decode_inter_plane16(
                Some((dst.y, dst_y_off, ya_s)),
                Some((ctx.ref_y, ya_s)),
                bs,
                plane_flags,
                &cmv,
                q_val,
                &mut row_state.cbp_inter_y,
                &mut edge.y,
            );

            if bs.read_bit() == 0 {
                row_state.cbp_inter_cr = 0;
                row_state.cbp_inter_cb = 0;
                mc_only_chroma(
                    ctx.ref_cr,
                    dst.cr,
                    ctx.ref_cb,
                    dst.cb,
                    dst_c_off,
                    c_s,
                    &cmv,
                    f,
                    &mut edge.cr,
                    &mut edge.cb,
                );
            } else {
                decode_inter_plane4(
                    dst.cr,
                    dst_c_off,
                    c_s,
                    ctx.ref_cr,
                    c_s,
                    bs,
                    &cmv,
                    plane_flags,
                    q_val,
                    &mut row_state.cbp_inter_cr,
                    &mut edge.cr,
                );
                decode_inter_plane4(
                    dst.cb,
                    dst_c_off,
                    c_s,
                    ctx.ref_cb,
                    c_s,
                    bs,
                    &cmv,
                    plane_flags,
                    q_val,
                    &mut row_state.cbp_inter_cb,
                    &mut edge.cb,
                );
            }

            if ctx.alpha_coded {
                let da_opt = dst.a.as_deref_mut().map(|b| (b, dst_y_off, ya_s));
                let ra_opt = ctx.ref_a.map(|b| (b, ya_s));
                decode_inter_plane16(
                    da_opt,
                    ra_opt,
                    bs,
                    plane_flags,
                    &cmv,
                    q_val,
                    &mut row_state.cbp_inter_a,
                    &mut edge.a,
                );
            }
            if ctx.hdr_coded {
                let dh_opt = dst.h.as_deref_mut().map(|b| (b, dst_y_off, ya_s));
                let rh_opt = ctx.ref_h.map(|b| (b, ya_s));
                decode_inter_plane16(
                    dh_opt,
                    rh_opt,
                    bs,
                    plane_flags,
                    &cmv,
                    q_val,
                    &mut row_state.cbp_inter_h,
                    &mut edge.h,
                );
            }
        }
        _ => unreachable!(),
    }

    row_state.prev_intra = (cur_y_info[0] & 0x8000) != 0;
    MbInfo {
        y: cur_y_info,
        cr: cur_cr_info,
        cb: cur_cb_info,
        a: cur_a_info,
        h: cur_h_info,
    }
}

struct SliceJob<'pkt, 'buf> {
    plan: SlicePlan,
    bs: BitReader<'pkt>,
    dst: DstStripes<'buf>,
    ws: &'buf mut SliceScratch,
}

#[inline]
fn take_opt_stripe<'a>(opt: &mut Option<&'a mut [u8]>, len: usize) -> Option<&'a mut [u8]> {
    let buf = opt.take()?;
    let (head, tail) = buf.split_at_mut(len);
    *opt = Some(tail);
    Some(head)
}

#[inline]
fn luma_above_from_row(row: &[[u16; 16]], mx: usize) -> [u16; 5] {
    let left = if mx == 0 { 0 } else { row[mx - 1][15] };
    let cur = &row[mx];
    [left, cur[10], cur[11], cur[14], cur[15]]
}

#[inline]
fn chroma_above_from_row(row: &[[u16; 4]], mx: usize) -> [u16; 3] {
    let left = if mx == 0 { 0 } else { row[mx - 1][3] };
    let cur = &row[mx];
    [left, cur[2], cur[3]]
}

/// Pass 1 worker: decode one independent KB2 slice into its disjoint destination stripe and
/// record per-MB filter info + MVs into `job.ws` for the whole-frame Pass 2 post-filter.
fn decode_slice_pass1(mut job: SliceJob<'_, '_>, ctx: &FrameDecodeCtx<'_>) {
    let mb_cols = ctx.mb_cols;
    let row_mv_len = mb_cols * 8;
    let mut edge = EdgeScratch::new();
    let mut cur_is_a = true;
    let mut row_flags_state =
        slice_init_flags(job.plan.row_start, ctx.row_skip, ctx.base_flags, ctx.is_keyframe);
    let mut y_px = job.plan.row_start;
    let mut empty_mv_cur: [i32; 0] = [];

    for local_my in 0..job.plan.mb_rows {
        let local_y_px = y_px - job.plan.row_start;
        let row_flags = step_row_flags(&mut row_flags_state, ctx.row_skip, y_px, ctx.ya_h);

        if ctx.const_alpha {
            fill_const_alpha_row(
                job.dst.a.as_deref_mut(),
                local_y_px,
                ctx.ya_w,
                ctx.ya_s,
                row_flags,
                ctx.const_alpha_val,
            );
        }

        let (q_cur, q_above) = if cur_is_a {
            (&mut job.ws.q_row_a[..], &job.ws.q_row_b[..])
        } else {
            (&mut job.ws.q_row_b[..], &job.ws.q_row_a[..])
        };
        if (row_flags & 0x88) == 0 {
            q_cur[0] = q_above[0];
        } else {
            q_cur[0] = [16, 16];
        }

        let (mv_cur, mv_above): (&mut [i32], &[i32]) = if ctx.is_keyframe {
            (&mut empty_mv_cur[..], &[])
        } else {
            let (prev_all, cur_rest) = job.ws.mv_rows.split_at_mut(local_my * row_mv_len);
            let ab = if local_my == 0 {
                &[]
            } else {
                &prev_all[(local_my - 1) * row_mv_len..]
            };
            (&mut cur_rest[..row_mv_len], ab)
        };

        let mb_base = local_my * mb_cols;
        let (y_prev_all, y_cur_rest) = job.ws.y_info.split_at_mut(mb_base);
        let (cr_prev_all, cr_cur_rest) = job.ws.cr_info.split_at_mut(mb_base);
        let (cb_prev_all, cb_cur_rest) = job.ws.cb_info.split_at_mut(mb_base);
        let y_prev = if local_my == 0 {
            &y_prev_all[..0]
        } else {
            &y_prev_all[mb_base - mb_cols..]
        };
        let cr_prev = if local_my == 0 {
            &cr_prev_all[..0]
        } else {
            &cr_prev_all[mb_base - mb_cols..]
        };
        let cb_prev = if local_my == 0 {
            &cb_prev_all[..0]
        } else {
            &cb_prev_all[mb_base - mb_cols..]
        };
        let y_cur = &mut y_cur_rest[..mb_cols];
        let cr_cur = &mut cr_cur_rest[..mb_cols];
        let cb_cur = &mut cb_cur_rest[..mb_cols];

        let (a_prev, a_cur) = if ctx.alpha_coded {
            let (p, c) = job.ws.a_info.split_at_mut(mb_base);
            let prev = if local_my == 0 {
                &p[..0]
            } else {
                &p[mb_base - mb_cols..]
            };
            (prev, &mut c[..mb_cols])
        } else {
            let (p, c) = job.ws.a_info.split_at_mut(0);
            (&*p, &mut c[..0])
        };
        let (h_prev, h_cur) = if ctx.hdr_coded {
            let (p, c) = job.ws.h_info.split_at_mut(mb_base);
            let prev = if local_my == 0 {
                &p[..0]
            } else {
                &p[mb_base - mb_cols..]
            };
            (prev, &mut c[..mb_cols])
        } else {
            let (p, c) = job.ws.h_info.split_at_mut(0);
            (&*p, &mut c[..0])
        };

        let mut row_state = MbRowState::new();
        let mut col_carry = 0u32;

        for mx in 0..mb_cols {
            let (f, mb_flags) = compute_mb_flags(col_carry, row_flags, ctx.col_skip, mx, mb_cols);
            col_carry = mb_flags;

            let info = decode_macroblock(
                ctx,
                &mut job.bs,
                &mut job.dst,
                &mut row_state,
                &mut edge,
                mv_cur,
                mv_above,
                q_cur,
                mx,
                y_px,
                local_y_px,
                f,
                mb_flags,
                || AboveRowInfo {
                    y: luma_above_from_row(y_prev, mx),
                    a: if ctx.alpha_coded {
                        luma_above_from_row(a_prev, mx)
                    } else {
                        [0; 5]
                    },
                    h: if ctx.hdr_coded {
                        luma_above_from_row(h_prev, mx)
                    } else {
                        [0; 5]
                    },
                    cr: chroma_above_from_row(cr_prev, mx),
                    cb: chroma_above_from_row(cb_prev, mx),
                },
            );

            y_cur[mx] = info.y;
            cr_cur[mx] = info.cr;
            cb_cur[mx] = info.cb;
            if ctx.alpha_coded {
                a_cur[mx] = info.a;
            }
            if ctx.hdr_coded {
                h_cur[mx] = info.h;
            }

            if mx + 1 < mb_cols {
                if (mb_flags & 0x88) == 0 {
                    q_cur[mx + 1][0] =
                        median3_u8(q_above[mx][0], q_above[mx + 1][0], q_cur[mx][0]);
                    q_cur[mx + 1][1] =
                        median3_u8(q_above[mx][1], q_above[mx + 1][1], q_cur[mx][1]);
                } else {
                    q_cur[mx + 1] = q_cur[mx];
                }
            }
        }

        cur_is_a = !cur_is_a;
        row_flags_state = ((row_flags & 4) << 2) | (row_flags & 0xffff_fe60);
        y_px += 32;
    }

    job.bs.align_u32();
    job.ws.end_pos = job.bs.byte_pos();
}

thread_local! {
    static TLS_DECODE_SCRATCH: std::cell::RefCell<DecodeScratch> =
        std::cell::RefCell::new(DecodeScratch::new());
}

/// Decode one complete Bink 2 (`KB2f`..`KB2n`, integer path) video packet into `planes`.
///
/// Reuses a thread-local [`DecodeScratch`] to avoid per-frame allocations; callers that hold
/// their own decoder state can invoke [`decode_frame_with_scratch`] directly.
/// Returns `Ok(())` on success or `Err(&'static str)` if the packet is malformed or uses
/// the legacy floating-point path (`frame_flags & 0x2000 == 0`).
pub fn decode_frame(
    packet: &[u8],
    slices: &SliceInfo,
    is_keyframe: bool,
    has_alpha: bool,
    has_hdr: bool,
    planes: &mut FramePlanes,
) -> Result<(), &'static str> {
    TLS_DECODE_SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            decode_frame_with_scratch(packet, slices, is_keyframe, has_alpha, has_hdr, planes, &mut scratch)
        }
        Err(_) => {
            let mut scratch = DecodeScratch::new();
            decode_frame_with_scratch(packet, slices, is_keyframe, has_alpha, has_hdr, planes, &mut scratch)
        }
    })
}

/// Decode one complete Bink 2 (`KB2f`..`KB2n`, integer path) video packet into `planes`,
/// reusing caller-supplied `scratch` buffers.
///
/// Multi-slice packets with strictly valid, 4-byte-aligned slice offset tables and independent
/// row partitions are decoded concurrently across disjoint destination row stripes (Pass 1)
/// followed by a bit-exact full-frame post-filter sweep (Pass 2). Single-slice packets (and
/// degenerate slice layouts with only one active slice, non-monotonic ends, or unaligned
/// interior slice boundaries) stay on the zero-overhead single-pass sequential path.
pub fn decode_frame_with_scratch(
    packet: &[u8],
    slices: &SliceInfo,
    is_keyframe: bool,
    has_alpha: bool,
    has_hdr: bool,
    planes: &mut FramePlanes,
    scratch: &mut DecodeScratch,
) -> Result<(), &'static str> {
    let max_threads = if slices.num_slices >= 2 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        1
    };
    decode_frame_with_scratch_inner(
        packet,
        slices,
        is_keyframe,
        has_alpha,
        has_hdr,
        planes,
        scratch,
        max_threads,
    )
}

#[allow(clippy::too_many_arguments)]
fn decode_frame_with_scratch_inner(
    packet: &[u8],
    slices: &SliceInfo,
    is_keyframe: bool,
    has_alpha: bool,
    has_hdr: bool,
    planes: &mut FramePlanes,
    scratch: &mut DecodeScratch,
    max_threads: usize,
) -> Result<(), &'static str> {
    if packet.len() < 8 {
        return Err("bink2 packet too short");
    }
    let mut frame_flags = u32::from_le_bytes([packet[0], packet[1], packet[2], packet[3]]);
    if (frame_flags & 0x2000) == 0 {
        return Err("bink2 legacy float path (bit 13 == 0) is not supported");
    }

    let ya_w = planes.ya_width;
    let ya_h = planes.ya_height;
    let ya_s = planes.ya_pitch;
    let c_s = planes.crcb_pitch;
    if ya_w == 0 || ya_h == 0 || (ya_w & 31) != 0 || (ya_h & 15) != 0 {
        return Err("bink2 invalid plane dimensions");
    }

    let mut alpha_coded = has_alpha && planes.dst_a.is_some();
    let const_alpha = (frame_flags & 0x80000) != 0;
    let const_alpha_val = (frame_flags >> 24) as u8;
    if const_alpha {
        alpha_coded = false;
        if planes.dst_a.is_none() {
            frame_flags &= !0x80000;
        }
    }
    let hdr_coded = has_hdr && planes.dst_h.is_some();

    let c_w = ya_w >> 1;
    let c_h = ya_h >> 1;
    let ya_bytes = ya_h.checked_mul(ya_s).ok_or("bink2 plane size overflow")?;
    let c_bytes = c_h.checked_mul(c_s).ok_or("bink2 plane size overflow")?;
    if ya_s < ya_w
        || c_s < c_w
        || planes.dst_y.len() < ya_bytes
        || planes.dst_cr.len() < c_bytes
        || planes.dst_cb.len() < c_bytes
        || planes.dst_a.as_ref().is_some_and(|b| b.len() < ya_bytes)
        || planes.dst_h.as_ref().is_some_and(|b| b.len() < ya_bytes)
        || (!is_keyframe
            && (planes.ref_y.len() < ya_bytes
                || planes.ref_cr.len() < c_bytes
                || planes.ref_cb.len() < c_bytes
                || (alpha_coded && planes.ref_a.as_ref().is_some_and(|b| b.len() < ya_bytes))
                || (hdr_coded && planes.ref_h.as_ref().is_some_and(|b| b.len() < ya_bytes))))
    {
        return Err("bink2 plane buffer too small");
    }

    let num_slices = slices.num_slices as usize;
    if num_slices == 0 || num_slices > slices.slice_ends.len() {
        return Err("bink2 invalid slice count");
    }

    let hdr_offset = if num_slices < 3 { 8usize } else { num_slices * 4 };
    if hdr_offset > packet.len() {
        return Err("bink2 slice header truncated");
    }

    let ya_h_pad32 = (ya_h + 31) & !31;
    let mut plans = [SlicePlan::default(); MAX_SLICES];
    let mut y_cursor = 0usize;
    let mut active_slices = 0usize;
    let mut last_non_empty = 0usize;
    let mut interior_aligned = true;
    let mut monotonic_ends = true;
    let mut prev_raw_end = 0usize;
    for (k, plan) in plans.iter_mut().take(num_slices).enumerate() {
        let slice_end = slices.slice_ends[k] as usize;
        if k > 0 && slice_end < prev_raw_end {
            monotonic_ends = false;
        }
        prev_raw_end = slice_end;
        let mb_rows = slice_end.saturating_sub(y_cursor).div_ceil(32);
        let row_end = y_cursor + mb_rows * 32;
        if row_end > ya_h_pad32 {
            return Err("bink2 slice end exceeds frame height");
        }
        if k + 1 < num_slices && (slice_end & 31) != 0 {
            interior_aligned = false;
        }
        *plan = SlicePlan {
            row_start: y_cursor,
            row_end,
            mb_rows,
            px_start: y_cursor.min(ya_h),
            px_end: row_end.min(ya_h),
            byte_start: 0,
            byte_end: packet.len(),
            check_end: false,
        };
        if mb_rows > 0 {
            active_slices += 1;
            last_non_empty = k;
        }
        y_cursor = row_end;
    }

    let mb_cols = ya_w >> 5;
    let w2 = (ya_w * 2) as i32;
    let h2 = (ya_h * 2) as i32;

    let mut bs = BitReader::new(packet, hdr_offset);

    // Decode whole-frame deblock skip bitmaps before branching so `min_slice1_off` reflects
    // any bytes consumed ahead of slice 0's payload.
    scratch.prepare_bitmaps(ya_w, ya_h);
    if (frame_flags & 0x10000) != 0 {
        if (frame_flags & 0x8000) == 0 && (ya_h >> 3) > 1 {
            decode_rle_bitmap(&mut scratch.row_skip, 1, &mut bs, ((ya_h >> 3) - 1) as u32);
        }
        if (frame_flags & 0x4000) == 0 && (ya_w >> 3) > 1 {
            decode_rle_bitmap(&mut scratch.col_skip, 1, &mut bs, ((ya_w >> 3) - 1) as u32);
        }
    }

    // KB2 multi-slice packets store `num_slices - 1` 4-byte-aligned absolute byte offsets
    // (relative to `packet[0]`) at `packet[4..hdr_offset]`, matching `bs.align_u32(); bs.byte_pos()`
    // at the end of each slice. Validate strictly whenever 2+ slices have MB rows.
    let mut slice_offsets_valid = false;
    if num_slices >= 2 && active_slices >= 2 {
        let min_slice1_off = bs.byte_pos();
        let has_partial_bitmap_word = bs.has_partial_word();
        if min_slice1_off > packet.len() {
            return Err("bink2 slice header truncated");
        }
        let mut prev = min_slice1_off;
        plans[0].byte_start = hdr_offset;
        for k in 1..num_slices {
            let off_pos = 4 + (k - 1) * 4;
            let start = u32::from_le_bytes([
                packet[off_pos],
                packet[off_pos + 1],
                packet[off_pos + 2],
                packet[off_pos + 3],
            ]) as usize;
            if start > packet.len() {
                return Err("bink2 slice offset out of bounds");
            }
            if (start & 3) != 0 || start < hdr_offset || start < min_slice1_off || start < prev {
                return Err("bink2 invalid slice offset");
            }
            if plans[k - 1].mb_rows == 0 {
                if start != prev {
                    return Err("bink2 invalid slice offset");
                }
            } else if (k > 1 || !has_partial_bitmap_word) && start == prev {
                return Err("bink2 slice payload truncated");
            }
            plans[k - 1].byte_end = start;
            plans[k - 1].check_end = true;
            plans[k].byte_start = start;
            prev = start;
        }
        plans[num_slices - 1].byte_end = packet.len();
        plans[num_slices - 1].check_end = false;
        if plans[last_non_empty].byte_start >= plans[last_non_empty].byte_end
            && !(last_non_empty == 0 && has_partial_bitmap_word)
        {
            return Err("bink2 slice payload truncated");
        }
        slice_offsets_valid = true;
    }

    let thresh = ((frame_flags & 0xff) << 3) as i16;
    let base_flags = frame_flags & 0x2e000;
    let num_threads = max_threads.min(active_slices);
    let use_parallel =
        slice_offsets_valid && monotonic_ends && interior_aligned && active_slices >= 2 && num_threads >= 2;

    // `postfilter_mb` indexes `a_ab*`/`h_ab*` whenever `planes.dst_a`/`dst_h` is `Some`
    // (including `const_alpha` frames), and skips them completely when `None`.
    scratch.prepare_postfilter(ya_w, planes.dst_a.is_some(), planes.dst_h.is_some());
    if !use_parallel {
        scratch.prepare_seq_rows(ya_w);
    } else if scratch.workers.len() < num_slices {
        scratch.workers.resize_with(num_slices, SliceScratch::default);
    }

    let DecodeScratch {
        row_skip,
        col_skip,
        mv_row_a,
        mv_row_b,
        q_row_a,
        q_row_b,
        y_ab2,
        y_ab1,
        a_ab2,
        a_ab1,
        h_ab2,
        h_ab1,
        cr_ab2,
        cr_ab1,
        cb_ab2,
        cb_ab1,
        workers,
    } = scratch;

    let ctx = FrameDecodeCtx {
        ya_w,
        ya_h,
        ya_s,
        c_s,
        mb_cols,
        w2,
        h2,
        frame_flags,
        base_flags,
        is_keyframe,
        alpha_coded,
        const_alpha,
        const_alpha_val,
        hdr_coded,
        row_skip,
        col_skip,
        ref_y: planes.ref_y,
        ref_cr: planes.ref_cr,
        ref_cb: planes.ref_cb,
        ref_a: planes.ref_a,
        ref_h: planes.ref_h,
    };

    if use_parallel {
        // Pass 1: decode disjoint slice row stripes concurrently.
        {
            let mut rem_y = &mut *planes.dst_y;
            let mut rem_cr = &mut *planes.dst_cr;
            let mut rem_cb = &mut *planes.dst_cb;
            let mut rem_a = if alpha_coded || const_alpha {
                planes.dst_a.as_deref_mut()
            } else {
                None
            };
            let mut rem_h = if hdr_coded {
                planes.dst_h.as_deref_mut()
            } else {
                None
            };
            let mut rem_workers = &mut workers[..num_slices];
            let mut jobs: [Option<SliceJob<'_, '_>>; MAX_SLICES] = [const { None }; MAX_SLICES];
            let mut job_count = 0usize;

            for (k, &plan) in plans.iter().take(num_slices).enumerate() {
                let (ws, rest_workers) = rem_workers.split_first_mut().unwrap();
                rem_workers = rest_workers;
                if plan.mb_rows == 0 {
                    continue;
                }
                ws.prepare(mb_cols, plan.mb_rows, is_keyframe, alpha_coded, hdr_coded);
                let ya_stripe_bytes = (plan.px_end - plan.px_start) * ya_s;
                let c_stripe_bytes = ((plan.px_end - plan.px_start) >> 1) * c_s;
                let (dst_y, next_y) = rem_y.split_at_mut(ya_stripe_bytes);
                rem_y = next_y;
                let (dst_cr, next_cr) = rem_cr.split_at_mut(c_stripe_bytes);
                rem_cr = next_cr;
                let (dst_cb, next_cb) = rem_cb.split_at_mut(c_stripe_bytes);
                rem_cb = next_cb;
                let dst_a = take_opt_stripe(&mut rem_a, ya_stripe_bytes);
                let dst_h = take_opt_stripe(&mut rem_h, ya_stripe_bytes);
                let slice_bs = if k == 0 {
                    bs.truncated_to(packet, plan.byte_end)
                } else {
                    BitReader::new(&packet[..plan.byte_end], plan.byte_start)
                };
                jobs[job_count] = Some(SliceJob {
                    plan,
                    bs: slice_bs,
                    dst: DstStripes {
                        y: dst_y,
                        cr: dst_cr,
                        cb: dst_cb,
                        a: dst_a,
                        h: dst_h,
                    },
                    ws,
                });
                job_count += 1;
            }

            let queue = std::sync::Mutex::new(jobs[..job_count].iter_mut());
            let ctx_ref = &ctx;
            let run_worker = || loop {
                let next = {
                    let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
                    guard.next().and_then(Option::take)
                };
                let Some(job) = next else { break };
                decode_slice_pass1(job, ctx_ref);
            };
            std::thread::scope(|s| {
                for _ in 1..num_threads {
                    s.spawn(run_worker);
                }
                run_worker();
            });
        }

        for (k, &plan) in plans.iter().take(num_slices).enumerate() {
            if plan.mb_rows > 0 && plan.check_end {
                let actual = workers[k].end_pos;
                if actual != plan.byte_end {
                    log::warn!(
                        "bink2: slice {} pos={actual:#x}, header_val={:#x} (pkt_len={:#x})",
                        k + 1,
                        plan.byte_end,
                        packet.len()
                    );
                    return Err("bink2 slice offset mismatch");
                }
            }
        }

        // Pass 2: run `postfilter_mb` across the full frame in exact raster order so
        // horizontal/vertical deblocking, delayed `y - 8` DC smoothing, and cross-slice
        // `*_ab1`/`*_ab2` and `mv_above` propagation match the single-pass decoder bit-for-bit.
        let mut pf = PostFilterState::new();
        let zero_info16 = [0u16; 16];
        let row_mv_len = mb_cols * 8;
        let mut prev_mv_row: &[i32] = &[];

        for (k, &plan) in plans.iter().take(num_slices).enumerate() {
            if plan.mb_rows == 0 {
                continue;
            }
            let ws = &workers[k];
            let mut row_flags_state =
                slice_init_flags(plan.row_start, row_skip, base_flags, is_keyframe);
            let mut y_px = plan.row_start;
            for local_my in 0..plan.mb_rows {
                let row_flags = step_row_flags(&mut row_flags_state, row_skip, y_px, ya_h);
                let row_mb_base = local_my * mb_cols;
                let mv_cur: &[i32] = if is_keyframe {
                    &[]
                } else {
                    &ws.mv_rows[local_my * row_mv_len..(local_my + 1) * row_mv_len]
                };
                let mv_above: &[i32] = if is_keyframe || y_px == 0 {
                    &[]
                } else if local_my > 0 {
                    &ws.mv_rows[(local_my - 1) * row_mv_len..local_my * row_mv_len]
                } else {
                    prev_mv_row
                };

                let mut col_carry = 0u32;
                for mx in 0..mb_cols {
                    let (_, mb_flags) = compute_mb_flags(col_carry, row_flags, col_skip, mx, mb_cols);
                    col_carry = mb_flags;
                    let idx = row_mb_base + mx;
                    let cur_a_info = if alpha_coded { &ws.a_info[idx] } else { &zero_info16 };
                    let cur_h_info = if hdr_coded { &ws.h_info[idx] } else { &zero_info16 };

                    postfilter_mb(
                        &mut pf,
                        y_ab2,
                        y_ab1,
                        a_ab2,
                        a_ab1,
                        h_ab2,
                        h_ab1,
                        cr_ab2,
                        cr_ab1,
                        cb_ab2,
                        cb_ab1,
                        &ws.y_info[idx],
                        &ws.cr_info[idx],
                        &ws.cb_info[idx],
                        cur_a_info,
                        cur_h_info,
                        mb_flags,
                        planes,
                        mx,
                        y_px,
                        mv_cur,
                        mv_above,
                        thresh,
                    );
                }

                if !is_keyframe {
                    prev_mv_row = mv_cur;
                }
                row_flags_state = ((row_flags & 4) << 2) | (row_flags & 0xffff_fe60);
                y_px += 32;
            }
        }

        return Ok(());
    }

    // Single-pass sequential path (single-slice, single-thread, or non-parallelizable layout).
    let mut cur_is_a = true;
    let mut pf = PostFilterState::new();
    let mut edge = EdgeScratch::new();
    let mut y_px = 0usize;

    for (cur_slice, &plan) in plans.iter().take(num_slices).enumerate() {
        let mut row_flags_state = slice_init_flags(y_px, row_skip, base_flags, is_keyframe);

        while y_px < plan.row_end {
            let row_flags = step_row_flags(&mut row_flags_state, row_skip, y_px, ya_h);

            if const_alpha {
                fill_const_alpha_row(
                    planes.dst_a.as_deref_mut(),
                    y_px,
                    ya_w,
                    ya_s,
                    row_flags,
                    const_alpha_val,
                );
            }

            // Split current/above MV and Q rows cleanly
            let (mv_cur, mv_above, q_cur, q_above) = if cur_is_a {
                (&mut mv_row_a[..], &mv_row_b[..], &mut q_row_a[..], &q_row_b[..])
            } else {
                (&mut mv_row_b[..], &mv_row_a[..], &mut q_row_b[..], &q_row_a[..])
            };

            if (row_flags & 0x88) == 0 {
                q_cur[0] = q_above[0];
            } else {
                q_cur[0] = [16, 16];
            }

            let mut row_state = MbRowState::new();
            let mut col_carry = 0u32;

            for mx in 0..mb_cols {
                let (f, mb_flags) = compute_mb_flags(col_carry, row_flags, col_skip, mx, mb_cols);
                col_carry = mb_flags;

                let info = {
                    let mut dst = DstStripes {
                        y: planes.dst_y,
                        cr: planes.dst_cr,
                        cb: planes.dst_cb,
                        a: planes.dst_a.as_deref_mut(),
                        h: planes.dst_h.as_deref_mut(),
                    };
                    decode_macroblock(
                        &ctx,
                        &mut bs,
                        &mut dst,
                        &mut row_state,
                        &mut edge,
                        mv_cur,
                        mv_above,
                        q_cur,
                        mx,
                        y_px,
                        y_px,
                        f,
                        mb_flags,
                        || {
                            let ya_idx = mx * 4;
                            let c_idx = mx * 2;
                            AboveRowInfo {
                                y: [
                                    y_ab1[ya_idx],
                                    y_ab1[ya_idx + 1],
                                    y_ab1[ya_idx + 2],
                                    y_ab1[ya_idx + 3],
                                    y_ab1[ya_idx + 4],
                                ],
                                a: if alpha_coded {
                                    [
                                        a_ab1[ya_idx],
                                        a_ab1[ya_idx + 1],
                                        a_ab1[ya_idx + 2],
                                        a_ab1[ya_idx + 3],
                                        a_ab1[ya_idx + 4],
                                    ]
                                } else {
                                    [0; 5]
                                },
                                h: if hdr_coded {
                                    [
                                        h_ab1[ya_idx],
                                        h_ab1[ya_idx + 1],
                                        h_ab1[ya_idx + 2],
                                        h_ab1[ya_idx + 3],
                                        h_ab1[ya_idx + 4],
                                    ]
                                } else {
                                    [0; 5]
                                },
                                cr: [cr_ab1[c_idx], cr_ab1[c_idx + 1], cr_ab1[c_idx + 2]],
                                cb: [cb_ab1[c_idx], cb_ab1[c_idx + 1], cb_ab1[c_idx + 2]],
                            }
                        },
                    )
                };

                postfilter_mb(
                    &mut pf,
                    y_ab2,
                    y_ab1,
                    a_ab2,
                    a_ab1,
                    h_ab2,
                    h_ab1,
                    cr_ab2,
                    cr_ab1,
                    cb_ab2,
                    cb_ab1,
                    &info.y,
                    &info.cr,
                    &info.cb,
                    &info.a,
                    &info.h,
                    mb_flags,
                    planes,
                    mx,
                    y_px,
                    mv_cur,
                    mv_above,
                    thresh,
                );

                // Predict Q for next MB on this row
                if mx + 1 < mb_cols {
                    if (mb_flags & 0x88) == 0 {
                        q_cur[mx + 1][0] =
                            median3_u8(q_above[mx][0], q_above[mx + 1][0], q_cur[mx][0]);
                        q_cur[mx + 1][1] =
                            median3_u8(q_above[mx][1], q_above[mx + 1][1], q_cur[mx][1]);
                    } else {
                        q_cur[mx + 1] = q_cur[mx];
                    }
                }
            }

            cur_is_a = !cur_is_a;
            row_flags_state = ((row_flags & 4) << 2) | (row_flags & 0xffff_fe60);
            y_px += 32;
        }

        let next_slice = cur_slice + 1;
        bs.align_u32();
        if next_slice < num_slices {
            let expected_off = 4 + cur_slice * 4;
            if expected_off + 4 <= hdr_offset {
                let hdr_slice_end = u32::from_le_bytes([
                    packet[expected_off],
                    packet[expected_off + 1],
                    packet[expected_off + 2],
                    packet[expected_off + 3],
                ]) as usize;
                let actual = bs.byte_pos();
                if actual != hdr_slice_end {
                    log::warn!(
                        "bink2: slice {next_slice} pos={actual:#x}, header_val={hdr_slice_end:#x} (pkt_len={:#x})",
                        packet.len()
                    );
                    if slice_offsets_valid {
                        return Err("bink2 slice offset mismatch");
                    }
                }
            }
        }
    }

    Ok(())
}

#[inline]
fn copy_skip_plane16(
    ref_buf: &[u8],
    ref_off: usize,
    dst_buf: &mut [u8],
    dst_off: usize,
    stride: usize,
    f: u32,
    scratch: &mut [u8; 256],
) {
    if (f & 4) == 0 {
        copy_16x16(ref_buf, ref_off, stride, dst_buf, dst_off, stride);
        copy_16x16(ref_buf, ref_off + 16, stride, dst_buf, dst_off + 16, stride);
    } else {
        copy_16x16(ref_buf, ref_off + 16, stride, scratch, 0, 16);
    }
    if (f & 3) == 0 {
        let s16 = stride * 16;
        copy_16x16(ref_buf, ref_off + s16, stride, dst_buf, dst_off + s16, stride);
        copy_16x16(
            ref_buf,
            ref_off + s16 + 16,
            stride,
            dst_buf,
            dst_off + s16 + 16,
            stride,
        );
    } else if (f & 1) == 0 {
        copy_16x16(ref_buf, ref_off + stride * 16 + 16, stride, scratch, 0, 16);
    } else {
        copy_16x16(ref_buf, ref_off + 16, stride, scratch, 0, 16);
    }
}

#[inline]
fn mc_only_plane16(
    ref_buf: &[u8],
    dst_buf: &mut [u8],
    off: usize,
    stride: usize,
    cmv: &[u32; 8],
    f: u32,
    scratch: &mut [u8; 256],
) {
    if (f & 4) == 0 {
        mc_luma_16x16(
            ref_buf,
            stride,
            (cmv[0] >> 1) as i32,
            (cmv[1] >> 1) as i32,
            dst_buf,
            off,
            stride,
            (cmv[0] & 1) != 0,
            (cmv[1] & 1) != 0,
        );
        mc_luma_16x16(
            ref_buf,
            stride,
            (cmv[2] >> 1) as i32,
            (cmv[3] >> 1) as i32,
            dst_buf,
            off + 16,
            stride,
            (cmv[2] & 1) != 0,
            (cmv[3] & 1) != 0,
        );
    } else {
        mc_luma_16x16(
            ref_buf,
            stride,
            (cmv[2] >> 1) as i32,
            (cmv[3] >> 1) as i32,
            scratch,
            0,
            16,
            (cmv[2] & 1) != 0,
            (cmv[3] & 1) != 0,
        );
    }
    if (f & 3) == 0 {
        let s16 = stride * 16;
        mc_luma_16x16(
            ref_buf,
            stride,
            (cmv[4] >> 1) as i32,
            (cmv[5] >> 1) as i32,
            dst_buf,
            off + s16,
            stride,
            (cmv[4] & 1) != 0,
            (cmv[5] & 1) != 0,
        );
        mc_luma_16x16(
            ref_buf,
            stride,
            (cmv[6] >> 1) as i32,
            (cmv[7] >> 1) as i32,
            dst_buf,
            off + s16 + 16,
            stride,
            (cmv[6] & 1) != 0,
            (cmv[7] & 1) != 0,
        );
    } else {
        mc_luma_16x16(
            ref_buf,
            stride,
            (cmv[6] >> 1) as i32,
            (cmv[7] >> 1) as i32,
            scratch,
            0,
            16,
            (cmv[6] & 1) != 0,
            (cmv[7] & 1) != 0,
        );
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn mc_only_chroma(
    ref_cr: &[u8],
    dst_cr: &mut [u8],
    ref_cb: &[u8],
    dst_cb: &mut [u8],
    off: usize,
    stride: usize,
    cmv: &[u32; 8],
    f: u32,
    scratch_cr: &mut [u8; 128],
    scratch_cb: &mut [u8; 128],
) {
    if (f & 4) == 0 {
        mc_chroma_8x8(
            ref_cr,
            stride,
            (cmv[0] >> 2) as i32,
            (cmv[1] >> 2) as i32,
            dst_cr,
            off,
            stride,
            cmv[0] & 3,
            cmv[1] & 3,
        );
        mc_chroma_8x8(
            ref_cr,
            stride,
            (cmv[2] >> 2) as i32,
            (cmv[3] >> 2) as i32,
            dst_cr,
            off + 8,
            stride,
            cmv[2] & 3,
            cmv[3] & 3,
        );
        mc_chroma_8x8(
            ref_cb,
            stride,
            (cmv[0] >> 2) as i32,
            (cmv[1] >> 2) as i32,
            dst_cb,
            off,
            stride,
            cmv[0] & 3,
            cmv[1] & 3,
        );
        mc_chroma_8x8(
            ref_cb,
            stride,
            (cmv[2] >> 2) as i32,
            (cmv[3] >> 2) as i32,
            dst_cb,
            off + 8,
            stride,
            cmv[2] & 3,
            cmv[3] & 3,
        );
    } else {
        mc_chroma_8x8(
            ref_cr,
            stride,
            (cmv[2] >> 2) as i32,
            (cmv[3] >> 2) as i32,
            scratch_cr,
            8,
            16,
            cmv[2] & 3,
            cmv[3] & 3,
        );
        mc_chroma_8x8(
            ref_cb,
            stride,
            (cmv[2] >> 2) as i32,
            (cmv[3] >> 2) as i32,
            scratch_cb,
            8,
            16,
            cmv[2] & 3,
            cmv[3] & 3,
        );
    }
    if (f & 3) == 0 {
        let s8 = stride * 8;
        mc_chroma_8x8(
            ref_cr,
            stride,
            (cmv[4] >> 2) as i32,
            (cmv[5] >> 2) as i32,
            dst_cr,
            off + s8,
            stride,
            cmv[4] & 3,
            cmv[5] & 3,
        );
        mc_chroma_8x8(
            ref_cr,
            stride,
            (cmv[6] >> 2) as i32,
            (cmv[7] >> 2) as i32,
            dst_cr,
            off + s8 + 8,
            stride,
            cmv[6] & 3,
            cmv[7] & 3,
        );
        mc_chroma_8x8(
            ref_cb,
            stride,
            (cmv[4] >> 2) as i32,
            (cmv[5] >> 2) as i32,
            dst_cb,
            off + s8,
            stride,
            cmv[4] & 3,
            cmv[5] & 3,
        );
        mc_chroma_8x8(
            ref_cb,
            stride,
            (cmv[6] >> 2) as i32,
            (cmv[7] >> 2) as i32,
            dst_cb,
            off + s8 + 8,
            stride,
            cmv[6] & 3,
            cmv[7] & 3,
        );
    } else {
        mc_chroma_8x8(
            ref_cr,
            stride,
            (cmv[6] >> 2) as i32,
            (cmv[7] >> 2) as i32,
            scratch_cr,
            8,
            16,
            cmv[6] & 3,
            cmv[7] & 3,
        );
        mc_chroma_8x8(
            ref_cb,
            stride,
            (cmv[6] >> 2) as i32,
            (cmv[7] >> 2) as i32,
            scratch_cb,
            8,
            16,
            cmv[6] & 3,
            cmv[7] & 3,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_match_bink2_rules() {
        let kb2n = u32::from_le_bytes(*b"KB2n");
        let s1080 = compute_slices(kb2n, 0, 1920, 1080);
        assert_eq!(s1080.num_slices, 2);
        assert_eq!(&s1080.slice_ends[..2], &[544, 1088]);

        let s4k = compute_slices(kb2n, 0, 3840, 2160);
        assert_eq!(s4k.num_slices, 2);
        assert_eq!(&s4k.slice_ends[..2], &[1088, 2176]);

        let s4k_4 = compute_slices(kb2n, 2, 3840, 2160);
        assert_eq!(s4k_4.num_slices, 4);
        assert_eq!(&s4k_4.slice_ends[..4], &[544, 1088, 1632, 2176]);

        let small = compute_slices(kb2n, 0, 64, 64);
        assert_eq!(small.num_slices, 1);
        assert_eq!(small.slice_ends[0], 64);
    }

    #[test]
    fn bit_reader_cross_word_and_align() {
        let data = [0xAA, 0x55, 0xF0, 0x0F, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF1];
        let mut bs = BitReader::new(&data, 0);
        assert_eq!(bs.read_bits(4), 0xA);
        assert_eq!(bs.peek_bits(8), 0x5A);
        assert_eq!(bs.read_bits(12), 0x55A);
        assert_eq!(bs.read_bits(20), 0x20FF0);
        bs.align_u32();
        assert_eq!(bs.byte_pos(), 8);

        // Verify refill() followed by align_u32() preserves unread full word and exact byte_pos.
        let mut bs2 = BitReader::new(&data, 0);
        assert_eq!(bs2.read_bits(5), 0x0A);
        bs2.refill(); // loads second 32-bit word while first is partially consumed
        bs2.align_u32(); // discards remaining 27 bits of word 0, preserves word 1
        assert_eq!(bs2.byte_pos(), 4);
        assert_eq!(bs2.read_bits(8), 0x12);
        assert_eq!(bs2.read_bits(24), 0x785634);
        assert_eq!(bs2.byte_pos(), 8);
        assert_eq!(bs2.read_bits(32), 0xF1DEBC9A);
        assert_eq!(bs2.byte_pos(), 12);
    }

    #[test]
    fn decode_scratch_skips_alpha_hdr_when_absent_and_reuses_capacity() {
        let mut s = DecodeScratch::new();
        s.prepare(1920, 1088, false, false);
        assert_eq!(s.a_ab1.capacity(), 0);
        assert_eq!(s.a_ab2.capacity(), 0);
        assert_eq!(s.h_ab1.capacity(), 0);
        assert_eq!(s.h_ab2.capacity(), 0);
        let y_ptr = s.y_ab1.as_ptr();
        let mv_ptr = s.mv_row_a.as_ptr();
        s.y_ab1[0] = 0x1234;
        s.q_row_a[0] = [3, 9];
        s.prepare(1920, 1088, false, false);
        assert_eq!(s.y_ab1.as_ptr(), y_ptr, "scratch must reuse allocation");
        assert_eq!(s.mv_row_a.as_ptr(), mv_ptr, "scratch must reuse allocation");
        assert_eq!(s.y_ab1[0], 0);
        assert_eq!(s.q_row_a[0], [16, 16]);
        s.prepare(1920, 1088, true, true);
        assert!(!s.a_ab1.is_empty() && !s.a_ab2.is_empty());
        assert!(!s.h_ab1.is_empty() && !s.h_ab2.is_empty());
    }

    struct BitWriter {
        bytes: Vec<u8>,
        cur_word: u32,
        bits_used: u32,
    }

    impl BitWriter {
        fn new_with_header(hdr_bytes: usize) -> Self {
            Self {
                bytes: vec![0u8; hdr_bytes],
                cur_word: 0,
                bits_used: 0,
            }
        }

        fn write_bit(&mut self, b: u32) {
            self.cur_word |= (b & 1) << self.bits_used;
            self.bits_used += 1;
            if self.bits_used == 32 {
                self.bytes.extend_from_slice(&self.cur_word.to_le_bytes());
                self.cur_word = 0;
                self.bits_used = 0;
            }
        }

        fn write_bits(&mut self, val: u32, n: u32) {
            for i in 0..n {
                self.write_bit((val >> i) & 1);
            }
        }

        fn align_u32(&mut self) -> usize {
            if self.bits_used != 0 {
                self.bytes.extend_from_slice(&self.cur_word.to_le_bytes());
                self.cur_word = 0;
                self.bits_used = 0;
            }
            self.bytes.len()
        }

        fn set_u32(&mut self, off: usize, val: u32) {
            self.bytes[off..off + 4].copy_from_slice(&val.to_le_bytes());
        }

        fn finish(mut self) -> Vec<u8> {
            self.align_u32();
            self.bytes
        }
    }

    fn encode_mode_mtf(bw: &mut BitWriter, mtf: &mut [u8; 4], mode: u8) {
        if mtf[0] == mode {
            bw.write_bit(1);
        } else if mtf[1] == mode {
            bw.write_bits(0b10, 2);
            mtf.swap(0, 1);
        } else if mtf[2] == mode {
            bw.write_bits(0b000, 3);
            mtf.swap(1, 2);
        } else {
            assert_eq!(mtf[3], mode);
            bw.write_bits(0b100, 3);
            mtf.swap(2, 3);
        }
    }

    fn encode_qdelta(bw: &mut BitWriter, delta: i32) {
        let mag = delta.unsigned_abs();
        let sign = u32::from(delta < 0);
        match mag {
            0 => bw.write_bit(1),
            1 => {
                bw.write_bits(0b10, 2);
                bw.write_bit(sign);
            }
            2 => {
                bw.write_bits(0b100, 3);
                bw.write_bit(sign);
            }
            3 => {
                bw.write_bits(0b01000, 5);
                bw.write_bit(sign);
            }
            4 => {
                bw.write_bits(0b11000, 5);
                bw.write_bit(sign);
            }
            5..=36 => {
                bw.write_bits((mag - 5) << 4, 9);
                bw.write_bit(sign);
            }
            _ => panic!("delta out of range: {delta}"),
        }
    }

    fn encode_cbp16(bw: &mut BitWriter, prev: u32, cbp16: u32, alt: bool, flags: u32) -> u32 {
        let mut cnt = (prev & 0xffff).count_ones();
        let invert = if cnt > 7 {
            cnt = 16 - cnt;
            0xffff
        } else {
            0
        };
        let raw = (cbp16 ^ invert) & 0xffff;
        if raw == 0 {
            bw.write_bit(1);
        } else {
            bw.write_bit(0);
            if cnt < 4 {
                for q in 0..4 {
                    let nib = (raw >> (q * 4)) & 0xf;
                    if nib == 0 {
                        bw.write_bit(1);
                    } else {
                        bw.write_bit(0);
                        bw.write_bits(nib, 4);
                    }
                }
            } else {
                bw.write_bits(raw, 16);
            }
        }
        let mut out = cbp16 & 0xffff;
        if ((flags >> 18) & 1) == 0 || out != 0 {
            bw.write_bit(u32::from(alt));
            if alt {
                out |= out << 16;
            }
        }
        out
    }

    fn encode_cbp4(bw: &mut BitWriter, cbp4: u32, alt: bool) -> u32 {
        let low = cbp4 & 0xf;
        bw.write_bit(0);
        bw.write_bits(low, 4);
        bw.write_bit(u32::from(alt));
        if alt {
            low | (low << 16)
        } else {
            low
        }
    }

    fn encode_dc_deltas(bw: &mut BitWriter, levels: &[i32]) {
        if levels.iter().all(|&v| v == 0) {
            bw.write_bit(0);
            return;
        }
        bw.write_bit(1);
        for &v in levels {
            if v == 0 {
                bw.write_bit(0);
                continue;
            }
            let mag = v.unsigned_abs();
            let sign = u32::from(v < 0);
            if mag <= 3 {
                bw.write_bits((1u32 << mag) - 1, mag);
                bw.write_bit(0);
            } else {
                let mut eb = 1u32;
                while mag >= 2 + (2u32 << eb) {
                    eb += 1;
                }
                let k = eb + 3;
                bw.write_bits((1u32 << k) - 1, k);
                bw.write_bit(0);
                bw.write_bits(mag - (2 + (1u32 << eb)), eb);
            }
            bw.write_bit(sign);
        }
    }

    fn encode_ac_block(bw: &mut BitWriter, use_alt: bool, nz_count: usize, seed: u32) {
        for i in 0..nz_count {
            // `sym = 0` (`run = 0`, `count = 0`) is bit `1` in both `AC_VLC1` and `AC_VLC2`.
            bw.write_bit(1);
            let mag = (seed.wrapping_add(i as u32) % 3) + 1;
            let k = mag - 1;
            if k > 0 {
                bw.write_bits((1u32 << k) - 1, k);
            }
            bw.write_bit(0);
            bw.write_bit((seed.wrapping_shr((i as u32) & 15)) & 1);
        }
        // `sym = 12` (EOB)
        if use_alt {
            bw.write_bits(0b110, 3);
        } else {
            bw.write_bits(0b10, 2);
        }
    }

    fn encode_mv_delta(bw: &mut BitWriter, d: i32) {
        if (-7..=7).contains(&d) {
            for (idx, &entry) in MV_VLC.iter().enumerate() {
                if (idx & 0xf) != 0 && (entry >> 3) as i32 == d {
                    let blen = (entry as u8 & 7) as u32;
                    bw.write_bits(idx as u32, blen);
                    return;
                }
            }
        }
        let raw = if d >= 0 {
            (d as u32) << 1
        } else {
            (((-d) as u32) << 1) - 1
        };
        let mut tz = 4u32;
        while raw >= (1u32 << (tz + 1)) - 1 {
            tz += 1;
        }
        bw.write_bits(0, tz);
        bw.write_bit(1);
        bw.write_bits(raw - ((1u32 << tz) - 1), tz);
    }

    fn encode_plane16_blocks(
        bw: &mut BitWriter,
        cbp_state: &mut u32,
        cbp16: u32,
        alt: bool,
        plane_flags: u32,
        dc_levels: &[i32; 16],
        nz_counts: &[usize; 16],
        seed: u32,
    ) {
        let mut cbp = encode_cbp16(bw, *cbp_state, cbp16, alt, plane_flags);
        *cbp_state = cbp;
        encode_dc_deltas(bw, dc_levels);
        let use_alt = (cbp & 0xffff_0000) != 0;
        for q in 0..4 {
            if (cbp & 0xf) != 0 {
                for b in 0..4 {
                    if ((cbp >> b) & 1) != 0 {
                        let idx = q * 4 + b;
                        encode_ac_block(bw, use_alt, nz_counts[idx], seed ^ (idx as u32 * 17));
                    }
                }
            }
            cbp >>= 4;
        }
    }

    fn encode_plane4_blocks(
        bw: &mut BitWriter,
        cbp_state: &mut u32,
        cbp4: u32,
        alt: bool,
        dc_levels: &[i32; 4],
        nz_counts: &[usize; 4],
        seed: u32,
    ) {
        let cbp = encode_cbp4(bw, cbp4, alt);
        *cbp_state = cbp;
        encode_dc_deltas(bw, dc_levels);
        let use_alt = (cbp & 0xffff_0000) != 0;
        if (cbp & 0xf) != 0 {
            for b in 0..4 {
                if ((cbp >> b) & 1) != 0 {
                    encode_ac_block(bw, use_alt, nz_counts[b], seed ^ (b as u32 * 31));
                }
            }
        }
    }

    fn next_rng(state: &mut u32) -> u32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *state = x;
        x
    }

    #[allow(clippy::too_many_arguments)]
    fn build_synthetic_packet(
        ya_w: usize,
        ya_h: usize,
        slices: &SliceInfo,
        frame_flags: u32,
        is_keyframe: bool,
        has_alpha: bool,
        has_hdr: bool,
        skip_only_slice0: bool,
        seed: u32,
    ) -> (Vec<u8>, Vec<usize>) {
        let num_slices = slices.num_slices as usize;
        let hdr_offset = if num_slices < 3 { 8 } else { num_slices * 4 };
        let mut bw = BitWriter::new_with_header(hdr_offset);
        bw.set_u32(0, frame_flags);

        let mut rng = seed | 1;
        if (frame_flags & 0x10000) != 0 {
            if (frame_flags & 0x8000) == 0 && (ya_h >> 3) > 1 {
                bw.write_bit(0); // raw bitmap
                for i in 0..((ya_h >> 3) - 1) {
                    // Keep boundary rows mostly unskipped (0) so cross-slice deblocking runs.
                    let bit = u32::from(i % 7 == 3 && !skip_only_slice0);
                    bw.write_bit(bit);
                }
            }
            if (frame_flags & 0x4000) == 0 && (ya_w >> 3) > 1 {
                bw.write_bit(0); // raw bitmap
                for i in 0..((ya_w >> 3) - 1) {
                    let bit = u32::from(i % 5 == 2 && !skip_only_slice0);
                    bw.write_bit(bit);
                }
            }
        }

        let mb_cols = ya_w >> 5;
        let const_alpha = (frame_flags & 0x80000) != 0;
        let alpha_coded = has_alpha && !const_alpha;
        let plane_flags = (frame_flags & 0x2e000) | (frame_flags & 0x40000);
        let mut y_px = 0usize;
        let mut recorded_offsets = Vec::new();

        for cur_slice in 0..num_slices {
            let slice_end = slices.slice_ends[cur_slice] as usize;
            let mut local_my = 0usize;
            while y_px < slice_end {
                let mut mtf = [2u8, 3, 1, 0];
                let mut cbp_iy = 0u32;
                let mut cbp_icr = 0u32;
                let mut cbp_icb = 0u32;
                let mut cbp_ia = 0u32;
                let mut cbp_ih = 0u32;
                let mut cbp_py = 0u32;
                let mut cbp_pcr = 0u32;
                let mut cbp_pcb = 0u32;
                let mut cbp_pa = 0u32;
                let mut cbp_ph = 0u32;

                for mx in 0..mb_cols {
                    let r = next_rng(&mut rng);
                    let mode = if is_keyframe {
                        0u8
                    } else if skip_only_slice0 && cur_slice == 0 {
                        1u8
                    } else {
                        // Deterministic mix ensuring all 4 modes meet across slice and row edges.
                        match (cur_slice * 3 + local_my * 5 + mx * 7 + (r as usize & 3)) & 3 {
                            0 => 0,
                            1 => 1,
                            2 => 2,
                            _ => 3,
                        }
                    };
                    if !is_keyframe {
                        encode_mode_mtf(&mut bw, &mut mtf, mode);
                    }

                    match mode {
                        0 => {
                            let qd = ((r & 3) as i32) - 1;
                            encode_qdelta(&mut bw, qd);
                            // Alternate DC-only (cbp=0 -> smooth_dc_pair across slice edges)
                            // and AC-coded blocks (various sparsity classes -> edge deblocking).
                            let dc_only = ((local_my + mx + cur_slice) & 1) == 0;
                            let cbp16 = if dc_only { 0 } else { next_rng(&mut rng) & 0xffff | 0x0f0f };
                            let alt = (r & 0x10) != 0;
                            let mut dc_y = [0i32; 16];
                            let mut nz_y = [0usize; 16];
                            for i in 0..16 {
                                dc_y[i] = ((next_rng(&mut rng) % 13) as i32) - 6;
                                nz_y[i] = match (i + mx + cur_slice) & 3 {
                                    0 => 0,
                                    1 => 1,
                                    2 => 5,
                                    _ => 9,
                                };
                            }
                            encode_plane16_blocks(
                                &mut bw,
                                &mut cbp_iy,
                                cbp16,
                                alt,
                                plane_flags,
                                &dc_y,
                                &nz_y,
                                r,
                            );
                            let dc_cr = [((r & 7) as i32) - 3, 2, -4, 5];
                            let dc_cb = [-2, ((r >> 3) & 7) as i32 - 3, 3, -1];
                            let nz_c = [1, 5, 0, 9];
                            let c_cbp = if dc_only { 0 } else { (next_rng(&mut rng) & 0xf) | 0x5 };
                            encode_plane4_blocks(
                                &mut bw,
                                &mut cbp_icr,
                                c_cbp,
                                !alt,
                                &dc_cr,
                                &nz_c,
                                r ^ 1,
                            );
                            encode_plane4_blocks(
                                &mut bw,
                                &mut cbp_icb,
                                c_cbp,
                                alt,
                                &dc_cb,
                                &nz_c,
                                r ^ 2,
                            );
                            if alpha_coded {
                                encode_plane16_blocks(
                                    &mut bw,
                                    &mut cbp_ia,
                                    cbp16 ^ 0x5555,
                                    false,
                                    plane_flags,
                                    &dc_y,
                                    &nz_y,
                                    r ^ 3,
                                );
                            }
                            if has_hdr {
                                encode_plane16_blocks(
                                    &mut bw,
                                    &mut cbp_ih,
                                    cbp16 ^ 0xaaaa,
                                    true,
                                    plane_flags,
                                    &dc_y,
                                    &nz_y,
                                    r ^ 4,
                                );
                            }
                        }
                        1 => {}
                        2 | 3 => {
                            let one_mv = (r & 0x20) != 0;
                            bw.write_bit(u32::from(one_mv));
                            let count = if one_mv { 1 } else { 4 };
                            for axis in 0..2 {
                                for q in 0..count {
                                    let mv_r = next_rng(&mut rng);
                                    // Include large vertical/horizontal deltas so MC crosses slices
                                    // and `mv_diff_gt1` fires across slice boundaries.
                                    let delta = if (mv_r & 3) == 0 {
                                        if axis == 1 && cur_slice > 0 {
                                            -72 + (q as i32 * 9)
                                        } else {
                                            70 - (q as i32 * 7)
                                        }
                                    } else {
                                        ((mv_r % 15) as i32) - 7
                                    };
                                    encode_mv_delta(&mut bw, delta);
                                }
                            }
                            if mode == 3 {
                                let qd = ((r >> 6) & 3) as i32 - 1;
                                encode_qdelta(&mut bw, qd);
                                let cbp16 = next_rng(&mut rng) & 0xffff | 0x3333;
                                let mut dc_y = [0i32; 16];
                                let mut nz_y = [0usize; 16];
                                for i in 0..16 {
                                    dc_y[i] = ((next_rng(&mut rng) % 11) as i32) - 5;
                                    nz_y[i] = [1, 3, 6, 9][(i + local_my) & 3];
                                }
                                encode_plane16_blocks(
                                    &mut bw,
                                    &mut cbp_py,
                                    cbp16,
                                    (r & 0x100) != 0,
                                    plane_flags,
                                    &dc_y,
                                    &nz_y,
                                    r ^ 5,
                                );
                                let coded_chroma = (r & 0x200) != 0;
                                bw.write_bit(u32::from(coded_chroma));
                                if !coded_chroma {
                                    cbp_pcr = 0;
                                    cbp_pcb = 0;
                                } else {
                                    let dc_c = [3, -2, 1, -4];
                                    let nz_c = [1, 4, 2, 8];
                                    encode_plane4_blocks(
                                        &mut bw,
                                        &mut cbp_pcr,
                                        0xf,
                                        false,
                                        &dc_c,
                                        &nz_c,
                                        r ^ 6,
                                    );
                                    encode_plane4_blocks(
                                        &mut bw,
                                        &mut cbp_pcb,
                                        0x9,
                                        true,
                                        &dc_c,
                                        &nz_c,
                                        r ^ 7,
                                    );
                                }
                                if alpha_coded {
                                    encode_plane16_blocks(
                                        &mut bw,
                                        &mut cbp_pa,
                                        cbp16,
                                        false,
                                        plane_flags,
                                        &dc_y,
                                        &nz_y,
                                        r ^ 8,
                                    );
                                }
                                if has_hdr {
                                    encode_plane16_blocks(
                                        &mut bw,
                                        &mut cbp_ph,
                                        cbp16,
                                        true,
                                        plane_flags,
                                        &dc_y,
                                        &nz_y,
                                        r ^ 9,
                                    );
                                }
                            }
                        }
                        _ => unreachable!(),
                    }
                }
                y_px += 32;
                local_my += 1;
            }

            let aligned = bw.align_u32();
            if cur_slice + 1 < num_slices {
                bw.set_u32(4 + cur_slice * 4, aligned as u32);
                recorded_offsets.push(aligned);
            }
        }

        (bw.finish(), recorded_offsets)
    }

    struct OwnedPlanes {
        y: Vec<u8>,
        cr: Vec<u8>,
        cb: Vec<u8>,
        a: Option<Vec<u8>>,
        h: Option<Vec<u8>>,
    }

    fn make_patterned_planes(
        ya_pitch: usize,
        ya_h: usize,
        crcb_pitch: usize,
        with_alpha: bool,
        with_hdr: bool,
        fill_seed: u8,
    ) -> OwnedPlanes {
        let ya_len = ya_pitch * ya_h;
        let c_len = crcb_pitch * (ya_h >> 1);
        let gen = |len: usize, salt: u8| -> Vec<u8> {
            (0..len)
                .map(|i| {
                    ((i.wrapping_mul(37) ^ (i >> 3).wrapping_mul(13)) as u8)
                        .wrapping_add(fill_seed)
                        .wrapping_add(salt)
                })
                .collect()
        };
        OwnedPlanes {
            y: gen(ya_len, 11),
            cr: gen(c_len, 53),
            cb: gen(c_len, 97),
            a: with_alpha.then(|| gen(ya_len, 131)),
            h: with_hdr.then(|| gen(ya_len, 179)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_decode(
        packet: &[u8],
        slices: &SliceInfo,
        ya_w: usize,
        ya_h: usize,
        ya_pitch: usize,
        crcb_pitch: usize,
        is_keyframe: bool,
        has_alpha: bool,
        has_hdr: bool,
        with_dst_alpha: bool,
        with_dst_hdr: bool,
        refs: &OwnedPlanes,
        scratch: &mut DecodeScratch,
        max_threads: usize,
    ) -> Result<OwnedPlanes, &'static str> {
        let ya_len = ya_pitch * ya_h;
        let c_len = crcb_pitch * (ya_h >> 1);
        let mut dst = OwnedPlanes {
            y: vec![0x5Au8; ya_len],
            cr: vec![0x6Bu8; c_len],
            cb: vec![0x7Cu8; c_len],
            a: with_dst_alpha.then(|| vec![0x8Du8; ya_len]),
            h: with_dst_hdr.then(|| vec![0x9Eu8; ya_len]),
        };
        let mut planes = FramePlanes {
            ya_width: ya_w,
            ya_height: ya_h,
            ya_pitch,
            crcb_pitch,
            dst_y: &mut dst.y,
            dst_cr: &mut dst.cr,
            dst_cb: &mut dst.cb,
            dst_a: dst.a.as_deref_mut(),
            dst_h: dst.h.as_deref_mut(),
            ref_y: &refs.y,
            ref_cr: &refs.cr,
            ref_cb: &refs.cb,
            ref_a: refs.a.as_deref(),
            ref_h: refs.h.as_deref(),
        };
        decode_frame_with_scratch_inner(
            packet,
            slices,
            is_keyframe,
            has_alpha,
            has_hdr,
            &mut planes,
            scratch,
            max_threads,
        )?;
        Ok(dst)
    }

    fn assert_planes_eq(a: &OwnedPlanes, b: &OwnedPlanes, label: &str) {
        assert_eq!(a.y, b.y, "{label}: Y plane mismatch");
        assert_eq!(a.cr, b.cr, "{label}: Cr plane mismatch");
        assert_eq!(a.cb, b.cb, "{label}: Cb plane mismatch");
        assert_eq!(a.a, b.a, "{label}: A plane mismatch");
        assert_eq!(a.h, b.h, "{label}: H plane mismatch");
    }

    #[test]
    fn parallel_matches_sequential_intra_and_inter_across_slice_boundary() {
        let ya_w = 160usize; // 5 MB cols
        let ya_h = 192usize; // 6 MB rows
        let ya_pitch = ya_w + 32; // non-tight stride
        let crcb_pitch = (ya_w >> 1) + 16;
        let refs = make_patterned_planes(ya_pitch, ya_h, crcb_pitch, true, true, 0x20);
        let configs = [
            SliceInfo {
                num_slices: 2,
                slice_ends: [96, 192, 0, 0, 0, 0, 0, 0],
            },
            SliceInfo {
                num_slices: 3,
                slice_ends: [64, 128, 192, 0, 0, 0, 0, 0],
            },
            SliceInfo {
                num_slices: 4,
                slice_ends: [64, 128, 160, 192, 0, 0, 0, 0],
            },
        ];

        for (ci, slices) in configs.iter().enumerate() {
            // Keyframe with alpha, HDR, row/col skip bitmaps, extended flags, max DC threshold.
            let key_flags = 0x2000 | 0x10000 | 0x20000 | 0x40000 | 0xFF;
            let (key_pkt, _) = build_synthetic_packet(
                ya_w,
                ya_h,
                slices,
                key_flags,
                true,
                true,
                true,
                false,
                0x1357_0001 + ci as u32,
            );
            let mut seq_scratch = DecodeScratch::new();
            let seq_key = run_decode(
                &key_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, true, true, true, true, true,
                &refs, &mut seq_scratch, 1,
            )
            .expect("seq keyframe decode");

            // Confirm the synthetic 2-slice keyframe actually exercises cross-slice deblocking
            // and/or DC smoothing by comparing boundary rows against deblock-disabled flags.
            if ci == 0 {
                let (nofilt_pkt, _) = build_synthetic_packet(
                    ya_w,
                    ya_h,
                    slices,
                    0x2000 | 0x4000 | 0x8000 | 0x20000 | 0x40000,
                    true,
                    true,
                    true,
                    false,
                    0x1357_0001,
                );
                let mut nf_scratch = DecodeScratch::new();
                let nf_key = run_decode(
                    &nofilt_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, true, true, true, true,
                    true, &refs, &mut nf_scratch, 1,
                )
                .expect("nofilt keyframe decode");
                let bnd = slices.slice_ends[0] as usize;
                assert_ne!(
                    &seq_key.y[(bnd - 2) * ya_pitch..(bnd + 2) * ya_pitch],
                    &nf_key.y[(bnd - 2) * ya_pitch..(bnd + 2) * ya_pitch],
                    "synthetic keyframe must exercise cross-slice postfiltering"
                );
            }

            let mut par_scratch = DecodeScratch::new();
            for &threads in &[2usize, 3, 4, 8] {
                let par_key = run_decode(
                    &key_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, true, true, true, true,
                    true, &refs, &mut par_scratch, threads,
                )
                .expect("par keyframe decode");
                assert_planes_eq(&seq_key, &par_key, &format!("cfg={ci} key threads={threads}"));
            }

            // Also confirm the public `decode_frame` entry point matches.
            {
                let mut pub_dst = OwnedPlanes {
                    y: vec![0x5Au8; ya_pitch * ya_h],
                    cr: vec![0x6Bu8; crcb_pitch * (ya_h >> 1)],
                    cb: vec![0x7Cu8; crcb_pitch * (ya_h >> 1)],
                    a: Some(vec![0x8Du8; ya_pitch * ya_h]),
                    h: Some(vec![0x9Eu8; ya_pitch * ya_h]),
                };
                let mut planes = FramePlanes {
                    ya_width: ya_w,
                    ya_height: ya_h,
                    ya_pitch,
                    crcb_pitch,
                    dst_y: &mut pub_dst.y,
                    dst_cr: &mut pub_dst.cr,
                    dst_cb: &mut pub_dst.cb,
                    dst_a: pub_dst.a.as_deref_mut(),
                    dst_h: pub_dst.h.as_deref_mut(),
                    ref_y: &refs.y,
                    ref_cr: &refs.cr,
                    ref_cb: &refs.cb,
                    ref_a: refs.a.as_deref(),
                    ref_h: refs.h.as_deref(),
                };
                decode_frame(&key_pkt, slices, true, true, true, &mut planes)
                    .expect("public decode_frame");
                assert_planes_eq(&seq_key, &pub_dst, &format!("cfg={ci} public decode_frame"));
            }

            // Inter P-frame referencing patterned planes (mixing all 4 MB modes, 1/4-MV,
            // cross-slice MVs, and intra-next-to/below-inter `avg_*_pavgb` reads).
            let p_flags = 0x2000 | 0x20000 | 0xFF;
            let (p_pkt, _) = build_synthetic_packet(
                ya_w,
                ya_h,
                slices,
                p_flags,
                false,
                true,
                true,
                false,
                0x2468_0001 + ci as u32,
            );
            let seq_p = run_decode(
                &p_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, false, true, true, true, true,
                &seq_key, &mut seq_scratch, 1,
            )
            .expect("seq p-frame decode");
            for &threads in &[2usize, 3, 4, 8] {
                let par_p = run_decode(
                    &p_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, false, true, true, true,
                    true, &seq_key, &mut par_scratch, threads,
                )
                .expect("par p-frame decode");
                assert_planes_eq(&seq_p, &par_p, &format!("cfg={ci} pframe threads={threads}"));
            }

            // Constant-alpha P-frame (exercises `const_alpha` stripe fill with `dst_a = Some`
            // while skipping `alpha_coded` metadata allocation).
            let ca_flags = 0x2000 | 0x80000 | (0xA5u32 << 24) | 0x40;
            let (ca_pkt, _) = build_synthetic_packet(
                ya_w,
                ya_h,
                slices,
                ca_flags,
                false,
                true,
                false,
                false,
                0x369C_0001 + ci as u32,
            );
            let mut ca_par_scratch = DecodeScratch::new();
            let seq_ca = run_decode(
                &ca_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, false, true, false, true, false,
                &refs, &mut seq_scratch, 1,
            )
            .expect("seq const-alpha decode");
            let par_ca = run_decode(
                &ca_pkt, slices, ya_w, ya_h, ya_pitch, crcb_pitch, false, true, false, true, false,
                &refs, &mut ca_par_scratch, 4,
            )
            .expect("par const-alpha decode");
            assert_planes_eq(&seq_ca, &par_ca, &format!("cfg={ci} const-alpha"));
            assert!(ca_par_scratch.workers.iter().all(|w| w.a_info.capacity() == 0));
        }

        // Single-MB-wide (32 px) multi-slice frame (exercises `is_first && (flags & 0x40)` flush).
        let narrow_slices = SliceInfo {
            num_slices: 3,
            slice_ends: [32, 96, 128, 0, 0, 0, 0, 0],
        };
        let narrow_refs = make_patterned_planes(32, 128, 16, false, false, 7);
        let (narrow_pkt, _) = build_synthetic_packet(
            32,
            128,
            &narrow_slices,
            0x2000 | 0x10000 | 0xC0,
            false,
            false,
            false,
            false,
            0x9999,
        );
        let mut s1 = DecodeScratch::new();
        let mut s2 = DecodeScratch::new();
        let seq_n = run_decode(
            &narrow_pkt, &narrow_slices, 32, 128, 32, 16, false, false, false, false, false,
            &narrow_refs, &mut s1, 1,
        )
        .expect("seq narrow");
        let par_n = run_decode(
            &narrow_pkt, &narrow_slices, 32, 128, 32, 16, false, false, false, false, false,
            &narrow_refs, &mut s2, 3,
        )
        .expect("par narrow");
        assert_planes_eq(&seq_n, &par_n, "single-MB-wide 3-slice");
    }

    #[test]
    fn parallel_matches_sequential_odd_and_non_divisible_slice_rows() {
        let kb2n = u32::from_le_bytes(*b"KB2n");
        let kb2f = u32::from_le_bytes(*b"KB2f");
        let cases = [
            // Odd 5 MB rows (ya_h = 160) across 2, 3, 4, and 8 slices (3 trailing empty slices).
            ("160_2s", 96, 160, compute_slices(kb2n, 0, 96, 160)),
            ("160_3s", 96, 160, compute_slices(kb2n, 1, 96, 160)),
            ("160_4s", 96, 160, compute_slices(kb2n, 2, 96, 160)),
            ("160_8s", 96, 160, compute_slices(kb2n, 3, 96, 160)),
            // Half-height trailing MB row (ya_h = 144, ya_h % 32 == 16, like 720p).
            ("144_2s", 128, 144, compute_slices(kb2n, 0, 128, 144)),
            ("144_3s", 128, 144, compute_slices(kb2n, 1, 128, 144)),
            ("144_8s", 128, 144, compute_slices(kb2n, 3, 128, 144)),
            // KB2f height = 100 -> ya_h = 112, slice_ends = [64, 100] (non-32-aligned final end).
            ("kb2f_112", 64, 112, compute_slices(kb2f, 0, 64, 100)),
            // Empty leading and middle slices.
            (
                "empty_lead_3s",
                64,
                128,
                SliceInfo {
                    num_slices: 3,
                    slice_ends: [0, 64, 128, 0, 0, 0, 0, 0],
                },
            ),
            (
                "empty_mid_3s",
                64,
                96,
                SliceInfo {
                    num_slices: 3,
                    slice_ends: [32, 32, 96, 0, 0, 0, 0, 0],
                },
            ),
        ];

        let mut seq_scratch = DecodeScratch::new();
        let mut par_scratch = DecodeScratch::new();
        for (idx, &(name, ya_w, ya_h, slices)) in cases.iter().enumerate() {
            let ya_pitch = (ya_w + 15) & !15;
            let crcb_pitch = ((ya_w >> 1) + 15) & !15;
            let refs = make_patterned_planes(ya_pitch, ya_h, crcb_pitch, true, false, 0x41);
            for &is_key in &[true, false] {
                let flags = 0x2000 | 0x10000 | 0x20000 | 0x80;
                let (pkt, _) = build_synthetic_packet(
                    ya_w,
                    ya_h,
                    &slices,
                    flags,
                    is_key,
                    true,
                    false,
                    false,
                    0x5151_0000 + (idx as u32) * 16 + u32::from(is_key),
                );
                let seq = run_decode(
                    &pkt, &slices, ya_w, ya_h, ya_pitch, crcb_pitch, is_key, true, false, true,
                    false, &refs, &mut seq_scratch, 1,
                )
                .unwrap_or_else(|e| panic!("{name} key={is_key} seq failed: {e}"));
                // Also test `threads = 2` on 8-slice frames to exercise capped worker count.
                for &threads in &[2usize, 3, 8] {
                    let par = run_decode(
                        &pkt, &slices, ya_w, ya_h, ya_pitch, crcb_pitch, is_key, true, false, true,
                        false, &refs, &mut par_scratch, threads,
                    )
                    .unwrap_or_else(|e| panic!("{name} key={is_key} t={threads} failed: {e}"));
                    assert_planes_eq(&seq, &par, &format!("{name} key={is_key} t={threads}"));
                }
            }
        }
    }

    #[test]
    fn slice_0_fits_inside_partial_bitmap_word() {
        let slices = SliceInfo {
            num_slices: 2,
            slice_ends: [32, 64, 0, 0, 0, 0, 0, 0],
        };
        let refs = make_patterned_planes(32, 64, 16, false, false, 0x12);
        // `row_skip` (1 + 7 = 8 bits) + `col_skip` (1 + 3 = 4 bits) = 12 bits; slice 0 is a
        // single Skip MB (2 bits) -> 14 bits total, so slice 1 starts at byte 12 (same word).
        let (pkt, offs) = build_synthetic_packet(
            32,
            64,
            &slices,
            0x2000 | 0x10000 | 0x80,
            false,
            false,
            false,
            true,
            0x7777,
        );
        assert_eq!(offs, vec![12]);
        let mut s1 = DecodeScratch::new();
        let mut s2 = DecodeScratch::new();
        let seq = run_decode(
            &pkt, &slices, 32, 64, 32, 16, false, false, false, false, false, &refs, &mut s1, 1,
        )
        .expect("seq partial bitmap word");
        let par = run_decode(
            &pkt, &slices, 32, 64, 32, 16, false, false, false, false, false, &refs, &mut s2, 2,
        )
        .expect("par partial bitmap word");
        assert_planes_eq(&seq, &par, "slice 0 inside partial bitmap word");
    }

    #[test]
    fn parallel_reuses_worker_scratch_and_single_slice_allocates_none() {
        let refs_1 = make_patterned_planes(64, 64, 32, false, false, 1);
        let one = SliceInfo {
            num_slices: 1,
            slice_ends: [64, 0, 0, 0, 0, 0, 0, 0],
        };
        let (pkt_1, _) =
            build_synthetic_packet(64, 64, &one, 0x2000, false, false, false, false, 11);
        let mut s_single = DecodeScratch::new();
        run_decode(
            &pkt_1, &one, 64, 64, 64, 32, false, false, false, false, false, &refs_1, &mut s_single,
            8,
        )
        .expect("single-slice decode");
        assert_eq!(s_single.workers.capacity(), 0);

        let refs_2 = make_patterned_planes(128, 128, 64, false, false, 2);
        let two = SliceInfo {
            num_slices: 2,
            slice_ends: [64, 128, 0, 0, 0, 0, 0, 0],
        };
        let (pkt_2, _) =
            build_synthetic_packet(128, 128, &two, 0x2000, false, false, false, false, 22);
        let mut s_par = DecodeScratch::new();
        run_decode(
            &pkt_2, &two, 128, 128, 128, 64, false, false, false, false, false, &refs_2,
            &mut s_par, 2,
        )
        .expect("par decode 1");
        assert_eq!(s_par.workers.len(), 2);
        assert_eq!(s_par.workers[0].a_info.capacity(), 0);
        assert_eq!(s_par.workers[0].h_info.capacity(), 0);
        let workers_ptr = s_par.workers.as_ptr();
        let y0_ptr = s_par.workers[0].y_info.as_ptr();
        let mv1_ptr = s_par.workers[1].mv_rows.as_ptr();

        run_decode(
            &pkt_2, &two, 128, 128, 128, 64, false, false, false, false, false, &refs_2,
            &mut s_par, 2,
        )
        .expect("par decode 2");
        assert_eq!(s_par.workers.as_ptr(), workers_ptr);
        assert_eq!(s_par.workers[0].y_info.as_ptr(), y0_ptr);
        assert_eq!(s_par.workers[1].mv_rows.as_ptr(), mv1_ptr);
    }

    #[test]
    fn invalid_and_truncated_slice_offsets_return_error() {
        let slices3 = SliceInfo {
            num_slices: 3,
            slice_ends: [32, 64, 96, 0, 0, 0, 0, 0],
        };
        let refs = make_patterned_planes(64, 96, 32, false, false, 3);
        let (good, offs) = build_synthetic_packet(
            64,
            96,
            &slices3,
            0x2000 | 0x10000,
            false,
            false,
            false,
            false,
            42,
        );
        assert_eq!(offs.len(), 2);
        let mut scratch = DecodeScratch::new();

        let expect_err = |pkt: &[u8], sl: &SliceInfo, label: &str, sc: &mut DecodeScratch| {
            for &t in &[1usize, 3] {
                assert!(
                    run_decode(pkt, sl, 64, 96, 64, 32, false, false, false, false, false, &refs, sc, t)
                        .is_err(),
                    "{label} (threads={t}) must return Err"
                );
            }
        };

        // Invalid slice counts (0 and > 8).
        expect_err(&good, &SliceInfo { num_slices: 0, slice_ends: [0; 8] }, "num_slices=0", &mut scratch);
        expect_err(&good, &SliceInfo { num_slices: 9, slice_ends: [96; 8] }, "num_slices=9", &mut scratch);

        // Slice end past padded frame height.
        expect_err(
            &good,
            &SliceInfo {
                num_slices: 2,
                slice_ends: [64, 128, 0, 0, 0, 0, 0, 0],
            },
            "slice_end > ya_h",
            &mut scratch,
        );

        // Truncated slice header (< num_slices * 4).
        expect_err(&good[..8], &slices3, "truncated slice header", &mut scratch);

        // Truncated inside bitmap word.
        expect_err(&good[..13], &slices3, "truncated bitmap word", &mut scratch);

        // Truncated packet so slice 2 offset is past EOF.
        expect_err(&good[..offs[1] - 4], &slices3, "offset past EOF", &mut scratch);

        // Slice 1 offset == 0 (inside header).
        let mut zero_off = good.clone();
        zero_off[4..8].copy_from_slice(&0u32.to_le_bytes());
        expect_err(&zero_off, &slices3, "offset 0", &mut scratch);

        // Slice 1 offset == 12 (overlaps bitmap word, since bitmaps occupy bytes 12..16).
        let mut overlap_bmp = good.clone();
        overlap_bmp[4..8].copy_from_slice(&12u32.to_le_bytes());
        expect_err(&overlap_bmp, &slices3, "offset overlaps bitmap", &mut scratch);

        // Misaligned offset.
        let mut misalign = good.clone();
        misalign[4..8].copy_from_slice(&((offs[0] + 1) as u32).to_le_bytes());
        expect_err(&misalign, &slices3, "misaligned offset", &mut scratch);

        // Non-monotonic / decreasing offsets.
        let mut non_mono = good.clone();
        non_mono[4..8].copy_from_slice(&(offs[1] as u32).to_le_bytes());
        non_mono[8..12].copy_from_slice(&(offs[0] as u32).to_le_bytes());
        expect_err(&non_mono, &slices3, "decreasing offsets", &mut scratch);

        // Empty byte range for non-empty final slice (slice 2 starts at packet.len()).
        expect_err(&good[..offs[1]], &slices3, "empty trailing slice", &mut scratch);

        // Empty byte range for non-empty slice 0 with no bitmaps (`frame_flags = 0x2000`).
        let (no_bmp, _) =
            build_synthetic_packet(64, 96, &slices3, 0x2000, false, false, false, false, 43);
        let mut empty_s0 = no_bmp.clone();
        empty_s0[4..8].copy_from_slice(&12u32.to_le_bytes());
        expect_err(&empty_s0, &slices3, "empty slice 0", &mut scratch);

        // In-bounds, 4-byte-aligned, monotonic, yet mismatched offset.
        let mut shifted = good.clone();
        shifted[4..8].copy_from_slice(&((offs[0] + 4) as u32).to_le_bytes());
        if offs[0] + 4 < offs[1] {
            expect_err(&shifted, &slices3, "mismatched aligned offset", &mut scratch);
        } else {
            let mut shifted2 = good.clone();
            shifted2.extend_from_slice(&[0u8; 8]);
            shifted2[8..12].copy_from_slice(&((offs[1] + 4) as u32).to_le_bytes());
            expect_err(&shifted2, &slices3, "mismatched aligned offset 2", &mut scratch);
        }

        // Undersized destination plane buffer must return Err instead of panicking.
        let mut short_y = vec![0u8; 64 * 96 - 1];
        let mut cr = vec![0u8; 32 * 48];
        let mut cb = vec![0u8; 32 * 48];
        let mut planes = FramePlanes {
            ya_width: 64,
            ya_height: 96,
            ya_pitch: 64,
            crcb_pitch: 32,
            dst_y: &mut short_y,
            dst_cr: &mut cr,
            dst_cb: &mut cb,
            dst_a: None,
            dst_h: None,
            ref_y: &refs.y,
            ref_cr: &refs.cr,
            ref_cb: &refs.cb,
            ref_a: None,
            ref_h: None,
        };
        assert!(decode_frame_with_scratch(&good, &slices3, false, false, false, &mut planes, &mut scratch).is_err());
    }

    #[test]
    fn non_parallelizable_slice_layouts_match_sequential() {
        // KB2f 32x32 produces `num_slices = 2, slice_ends = [32, 0]` (1 active slice).
        let kb2f = u32::from_le_bytes(*b"KB2f");
        let s32 = compute_slices(kb2f, 0, 32, 32);
        assert_eq!(s32.num_slices, 2);
        assert_eq!(&s32.slice_ends[..2], &[32, 0]);
        let (mut pkt32, _) =
            build_synthetic_packet(32, 32, &s32, 0x2000, true, false, false, false, 101);
        // Zeroing the trailing empty slice offset still succeeds on the sequential path.
        pkt32[4..8].copy_from_slice(&0u32.to_le_bytes());
        let refs32 = make_patterned_planes(32, 32, 16, false, false, 5);
        let mut sc = DecodeScratch::new();
        run_decode(
            &pkt32, &s32, 32, 32, 32, 16, true, false, false, false, false, &refs32, &mut sc, 4,
        )
        .expect("single-active-slice kb2f");
        assert_eq!(sc.workers.capacity(), 0);

        // Unaligned interior slice end (`48`) falls back to the sequential path identically.
        let unaligned = SliceInfo {
            num_slices: 2,
            slice_ends: [48, 128, 0, 0, 0, 0, 0, 0],
        };
        let refs128 = make_patterned_planes(64, 128, 32, false, false, 9);
        let (pkt128, _) =
            build_synthetic_packet(64, 128, &unaligned, 0x2000 | 0x40, false, false, false, false, 202);
        let mut s1 = DecodeScratch::new();
        let mut s2 = DecodeScratch::new();
        let seq = run_decode(
            &pkt128, &unaligned, 64, 128, 64, 32, false, false, false, false, false, &refs128,
            &mut s1, 1,
        )
        .expect("seq unaligned interior");
        let par = run_decode(
            &pkt128, &unaligned, 64, 128, 64, 32, false, false, false, false, false, &refs128,
            &mut s2, 4,
        )
        .expect("par fallback unaligned interior");
        assert_planes_eq(&seq, &par, "unaligned interior slice fallback");
        assert_eq!(s2.workers.capacity(), 0);
    }
}
