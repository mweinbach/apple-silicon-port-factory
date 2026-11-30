// Ported from Wine 11.23 dlls/msacm32/pcmconverter.c, dlls/msg711.acm/msg711.c,
// dlls/imaadp32.acm/imaadp32.c, and dlls/msadp32.acm/msadp32.c (LGPL-2.1-or-later)

//! Pure-Rust audio codecs for `msacm32.dll`:
//! - PCM bit-depth (8u/16s/24s/32s/32f), channel (mono <-> stereo / passthrough), and
//!   linear-interpolated sample-rate conversion.
//! - ITU-T G.711 A-law (`WAVE_FORMAT_ALAW`) and u-law (`WAVE_FORMAT_MULAW`) decode/encode
//!   and direct A-law <-> u-law transcoding.
//! - Intel IMA/DVI ADPCM (`WAVE_FORMAT_IMA_ADPCM`) mono/stereo block decode & encode.
//! - Microsoft ADPCM (`WAVE_FORMAT_ADPCM`) mono/stereo block decode with custom coefficient sets.

pub const WAVE_FORMAT_UNKNOWN: u16 = 0x0000;
pub const WAVE_FORMAT_PCM: u16 = 0x0001;
pub const WAVE_FORMAT_ADPCM: u16 = 0x0002;
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
pub const WAVE_FORMAT_ALAW: u16 = 0x0006;
pub const WAVE_FORMAT_MULAW: u16 = 0x0007;
pub const WAVE_FORMAT_IMA_ADPCM: u16 = 0x0011;

/// Standard MS-ADPCM 7-entry predictor coefficient table (`iCoef1`, `iCoef2`).
pub const MSADPCM_DEFAULT_COEFS: [(i16, i16); 7] = [
    (256, 0),
    (512, -256),
    (0, 0),
    (192, 64),
    (240, 0),
    (460, -208),
    (392, -232),
];

/// MS-ADPCM delta adaptation table.
const MS_DELTA: [i32; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614,
    768, 614, 512, 409, 307, 230, 230, 230,
];

/// IMA/DVI ADPCM step size table (89 entries).
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14,
    16, 17, 19, 21, 23, 25, 28, 31,
    34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143,
    157, 173, 190, 209, 230, 253, 279, 307,
    337, 371, 408, 449, 494, 544, 598, 658,
    724, 796, 876, 963, 1060, 1166, 1282, 1411,
    1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024,
    3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484,
    7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899,
    15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

/// IMA/DVI ADPCM step index delta table.
const IMA_INDEX_TABLE: [i32; 16] = [
    -1, -1, -1, -1, 2, 4, 6, 8,
    -1, -1, -1, -1, 2, 4, 6, 8,
];

/// Parsed format descriptor owned by an open ACM stream.
#[derive(Clone, Debug)]
pub struct AcmFormatDesc {
    pub tag: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub block_align: u16,
    pub bits_per_sample: u16,
    pub samples_per_block: u16,
    pub msadpcm_coefs: Vec<(i16, i16)>,
}

/// Active conversion kernel for an open ACM stream.
#[derive(Clone, Debug)]
pub enum StreamCodec {
    Pcm {
        /// Fractional source frame accumulator for sample-rate conversion (`[0, dst_rate)`).
        rate_error: u64,
    },
    G711,
    ImaAdpcm {
        step_index_l: i32,
        step_index_r: i32,
    },
    MsAdpcm,
}

impl StreamCodec {
    pub fn reset(&mut self, src_rate: u32) {
        match self {
            StreamCodec::Pcm { rate_error } => *rate_error = (src_rate as u64) / 2,
            StreamCodec::G711 | StreamCodec::MsAdpcm => {}
            StreamCodec::ImaAdpcm {
                step_index_l,
                step_index_r,
            } => {
                *step_index_l = 0;
                *step_index_r = 0;
            }
        }
    }
}

// ============================================================================
// Sample Reading / Writing Helpers
// ============================================================================

#[inline]
fn read_i16_le(b: &[u8]) -> i16 {
    i16::from_le_bytes([b[0], b[1]])
}

#[inline]
fn write_i16_le(dst: &mut [u8], s: i16) {
    let b = s.to_le_bytes();
    dst[0] = b[0];
    dst[1] = b[1];
}

#[inline]
fn i16_to_u8(s: i16) -> u8 {
    (((s as i32) + 32768) >> 8) as u8
}

#[inline]
fn read_pcm_sample_f32(tag: u16, bits: u16, b: &[u8]) -> f32 {
    match (tag, bits) {
        (WAVE_FORMAT_PCM, 8) => (b[0] as f32 - 128.0) / 128.0,
        (WAVE_FORMAT_PCM, 16) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
        (WAVE_FORMAT_PCM, 24) => {
            (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0
        }
        (WAVE_FORMAT_PCM, 32) => {
            i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
        }
        (WAVE_FORMAT_IEEE_FLOAT, 32) => {
            let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            if v.is_finite() { v } else { 0.0 }
        }
        _ => 0.0,
    }
}

#[inline]
fn write_pcm_sample_f32(tag: u16, bits: u16, dst: &mut [u8], v: f32) {
    let c = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
    match (tag, bits) {
        (WAVE_FORMAT_PCM, 8) => {
            let u = ((c * 128.0 + 128.0).round() as i32).clamp(0, 255) as u8;
            dst[0] = u;
        }
        (WAVE_FORMAT_PCM, 16) => {
            let s = ((c * 32768.0).round() as i32).clamp(-32768, 32767) as i16;
            dst[0..2].copy_from_slice(&s.to_le_bytes());
        }
        (WAVE_FORMAT_PCM, 24) => {
            let s = ((c * 8_388_608.0).round() as i32).clamp(-8_388_608, 8_388_607);
            let le = s.to_le_bytes();
            dst[0] = le[0];
            dst[1] = le[1];
            dst[2] = le[2];
        }
        (WAVE_FORMAT_PCM, 32) => {
            let s = ((c as f64 * 2_147_483_648.0).round() as i64)
                .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            dst[0..4].copy_from_slice(&s.to_le_bytes());
        }
        (WAVE_FORMAT_IEEE_FLOAT, 32) => {
            let out = if v.is_finite() { v } else { 0.0 };
            dst[0..4].copy_from_slice(&out.to_le_bytes());
        }
        _ => {}
    }
}

// ============================================================================
// 1. PCM Bit-Depth, Channel & Sample-Rate Converter
// ============================================================================

#[inline]
fn read_frame_channels(fmt: &AcmFormatDesc, frame_bytes: &[u8], out: &mut [f32]) {
    let bps = (fmt.bits_per_sample / 8) as usize;
    let ch = fmt.channels as usize;
    for c in 0..ch {
        out[c] = read_pcm_sample_f32(fmt.tag, fmt.bits_per_sample, &frame_bytes[c * bps..(c + 1) * bps]);
    }
}

#[inline]
fn write_adapted_frame(
    src_ch: usize,
    src_frame: &[f32],
    dst_fmt: &AcmFormatDesc,
    dst_bytes: &mut [u8],
) {
    let dst_ch = dst_fmt.channels as usize;
    let bps = (dst_fmt.bits_per_sample / 8) as usize;
    if src_ch == dst_ch {
        for c in 0..dst_ch {
            write_pcm_sample_f32(
                dst_fmt.tag,
                dst_fmt.bits_per_sample,
                &mut dst_bytes[c * bps..(c + 1) * bps],
                src_frame[c],
            );
        }
    } else if src_ch == 1 && dst_ch == 2 {
        let s = src_frame[0];
        write_pcm_sample_f32(dst_fmt.tag, dst_fmt.bits_per_sample, &mut dst_bytes[0..bps], s);
        write_pcm_sample_f32(dst_fmt.tag, dst_fmt.bits_per_sample, &mut dst_bytes[bps..2 * bps], s);
    } else if src_ch == 2 && dst_ch == 1 {
        // Stereo -> Mono: average (with clipping protection).
        let m = (src_frame[0] + src_frame[1]) * 0.5;
        write_pcm_sample_f32(dst_fmt.tag, dst_fmt.bits_per_sample, &mut dst_bytes[0..bps], m);
    } else if dst_ch == 1 {
        let inv = 1.0 / (src_ch.max(1) as f32);
        let sum: f32 = src_frame[..src_ch].iter().copied().sum();
        write_pcm_sample_f32(dst_fmt.tag, dst_fmt.bits_per_sample, &mut dst_bytes[0..bps], sum * inv);
    } else {
        for c in 0..dst_ch {
            let v = if c < src_ch { src_frame[c] } else { 0.0 };
            write_pcm_sample_f32(
                dst_fmt.tag,
                dst_fmt.bits_per_sample,
                &mut dst_bytes[c * bps..(c + 1) * bps],
                v,
            );
        }
    }
}

/// Convert PCM/IEEE-float audio across bit depths, channel counts, and sample rates.
/// Returns `(src_bytes_used, dst_bytes_used)`.
pub fn convert_pcm(
    src_fmt: &AcmFormatDesc,
    dst_fmt: &AcmFormatDesc,
    rate_error: &mut u64,
    src: &[u8],
    dst: &mut [u8],
) -> (usize, usize) {
    let src_ba = src_fmt.block_align.max(1) as usize;
    let dst_ba = dst_fmt.block_align.max(1) as usize;
    let max_src_frames = src.len() / src_ba;
    let max_dst_frames = dst.len() / dst_ba;
    if max_src_frames == 0 || max_dst_frames == 0 {
        return (0, 0);
    }

    let src_ch = src_fmt.channels as usize;
    let mut frame_buf = [0.0f32; 32];
    let mut next_buf = [0.0f32; 32];
    let mut interp_buf = [0.0f32; 32];
    let clamped_ch = src_ch.min(32);

    if src_fmt.sample_rate == dst_fmt.sample_rate {
        let frames = max_src_frames.min(max_dst_frames);
        // Fast path for identical format copy.
        if src_fmt.tag == dst_fmt.tag
            && src_fmt.bits_per_sample == dst_fmt.bits_per_sample
            && src_fmt.channels == dst_fmt.channels
        {
            let bytes = frames * src_ba;
            dst[..bytes].copy_from_slice(&src[..bytes]);
            return (bytes, bytes);
        }
        for f in 0..frames {
            read_frame_channels(src_fmt, &src[f * src_ba..(f + 1) * src_ba], &mut frame_buf[..clamped_ch]);
            write_adapted_frame(
                clamped_ch,
                &frame_buf[..clamped_ch],
                dst_fmt,
                &mut dst[f * dst_ba..(f + 1) * dst_ba],
            );
        }
        return (frames * src_ba, frames * dst_ba);
    }

    // Sample-rate conversion using Bresenham accumulator with linear interpolation between
    // adjacent input frames (matching Wine's exact frame consumption contract while avoiding
    // staircase aliasing on upsampling).
    //
    // Invariant across chunked calls:
    // - If `err <= sr`, no residual output frames remain for `src[0]`; consume a new source
    //   frame by adding `dr` to `err`.
    // - If `err > sr`, the previous call stopped mid-frame because the destination buffer filled
    //   up; keep emitting remaining output frames for `src[0]` WITHOUT re-adding `dr`, and only
    //   advance `src_used` once `err <= sr`.
    let sr = src_fmt.sample_rate.max(1) as u64;
    let dr = dst_fmt.sample_rate.max(1) as u64;
    let mut err = *rate_error;
    let mut src_used = 0usize;
    let mut dst_used = 0usize;

    while src_used < max_src_frames {
        if err <= sr {
            // Only start a new source frame if it either skips output (downsampling) or we have
            // destination capacity for at least one output frame.
            if err + dr > sr && dst_used == max_dst_frames {
                break;
            }
            err += dr;
        }

        if err > sr {
            if dst_used == max_dst_frames {
                break;
            }
            read_frame_channels(
                src_fmt,
                &src[src_used * src_ba..(src_used + 1) * src_ba],
                &mut frame_buf[..clamped_ch],
            );
            let has_next = src_used + 1 < max_src_frames;
            if has_next {
                read_frame_channels(
                    src_fmt,
                    &src[(src_used + 1) * src_ba..(src_used + 2) * src_ba],
                    &mut next_buf[..clamped_ch],
                );
            } else {
                next_buf[..clamped_ch].copy_from_slice(&frame_buf[..clamped_ch]);
            }

            while err > sr {
                if dst_used == max_dst_frames {
                    *rate_error = err;
                    return (src_used * src_ba, dst_used * dst_ba);
                }
                err -= sr;
                // Fractional position within [src_used, src_used + 1]
                let frac = 1.0 - (err as f32 / dr as f32).clamp(0.0, 1.0);
                for c in 0..clamped_ch {
                    interp_buf[c] = frame_buf[c] + (next_buf[c] - frame_buf[c]) * frac;
                }
                write_adapted_frame(
                    clamped_ch,
                    &interp_buf[..clamped_ch],
                    dst_fmt,
                    &mut dst[dst_used * dst_ba..(dst_used + 1) * dst_ba],
                );
                dst_used += 1;
            }
        }
        src_used += 1;
    }

    *rate_error = err;
    (src_used * src_ba, dst_used * dst_ba)
}

// ============================================================================
// 2. ITU-T G.711 A-Law & u-Law Codec (Wine dlls/msg711.acm/msg711.c)
// ============================================================================

const SEG_AEND: [i32; 8] = [0x1F, 0x3F, 0x7F, 0x0FF, 0x1FF, 0x3FF, 0x7FF, 0x0FFF];
const SEG_UEND: [i32; 8] = [0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF, 0x1FFF];
const ULAW_BIAS: i32 = 0x84;
const ULAW_CLIP: i32 = 8159;

#[inline]
pub fn alaw_to_linear(a_val: u8) -> i16 {
    let a = a_val ^ 0x55;
    let mut t = ((a & 0x0F) as i32) << 4;
    let seg = ((a & 0x70) >> 4) as u32;
    match seg {
        0 => t += 8,
        1 => t += 0x108,
        _ => {
            t += 0x108;
            t <<= seg - 1;
        }
    }
    if (a & 0x80) != 0 {
        t as i16
    } else {
        (-t) as i16
    }
}

#[inline]
pub fn linear_to_alaw(pcm_val: i16) -> u8 {
    let mut v = (pcm_val as i32) >> 3;
    let mask: u8;
    if v >= 0 {
        mask = 0xD5;
    } else {
        mask = 0x55;
        v = -v - 1;
    }
    let seg = SEG_AEND.iter().position(|&end| v <= end).unwrap_or(8);
    if seg >= 8 {
        0x7F ^ mask
    } else {
        let mut aval = (seg as u8) << 4;
        if seg < 2 {
            aval |= ((v >> 1) & 0x0F) as u8;
        } else {
            aval |= ((v >> seg) & 0x0F) as u8;
        }
        aval ^ mask
    }
}

#[inline]
pub fn ulaw_to_linear(u_val: u8) -> i16 {
    let u = !u_val;
    let mut t = (((u & 0x0F) as i32) << 3) + ULAW_BIAS;
    t <<= ((u & 0x70) >> 4) as u32;
    if (u & 0x80) != 0 {
        (ULAW_BIAS - t) as i16
    } else {
        (t - ULAW_BIAS) as i16
    }
}

#[inline]
pub fn linear_to_ulaw(pcm_val: i16) -> u8 {
    let mut v = (pcm_val as i32) >> 2;
    let mask: u8;
    if v < 0 {
        v = -v;
        mask = 0x7F;
    } else {
        mask = 0xFF;
    }
    if v > ULAW_CLIP {
        v = ULAW_CLIP;
    }
    v += ULAW_BIAS >> 2;
    let seg = SEG_UEND.iter().position(|&end| v <= end).unwrap_or(8);
    if seg >= 8 {
        0x7F ^ mask
    } else {
        let uval = ((seg as u8) << 4) | (((v >> (seg + 1)) & 0x0F) as u8);
        uval ^ mask
    }
}

/// Convert between G.711 A-law, u-law, and 8/16-bit PCM.
pub fn convert_g711(
    src_fmt: &AcmFormatDesc,
    dst_fmt: &AcmFormatDesc,
    src: &[u8],
    dst: &mut [u8],
) -> (usize, usize) {
    let ch = src_fmt.channels.max(1) as usize;
    match (src_fmt.tag, dst_fmt.tag) {
        (WAVE_FORMAT_ALAW, WAVE_FORMAT_PCM) => {
            let dst_bps = (dst_fmt.bits_per_sample / 8) as usize;
            let samples = (src.len() / ch).min(dst.len() / (ch * dst_bps)) * ch;
            if dst_bps == 2 {
                for i in 0..samples {
                    write_i16_le(&mut dst[i * 2..i * 2 + 2], alaw_to_linear(src[i]));
                }
            } else {
                for i in 0..samples {
                    dst[i] = i16_to_u8(alaw_to_linear(src[i]));
                }
            }
            (samples, samples * dst_bps)
        }
        (WAVE_FORMAT_MULAW, WAVE_FORMAT_PCM) => {
            let dst_bps = (dst_fmt.bits_per_sample / 8) as usize;
            let samples = (src.len() / ch).min(dst.len() / (ch * dst_bps)) * ch;
            if dst_bps == 2 {
                for i in 0..samples {
                    write_i16_le(&mut dst[i * 2..i * 2 + 2], ulaw_to_linear(src[i]));
                }
            } else {
                for i in 0..samples {
                    dst[i] = i16_to_u8(ulaw_to_linear(src[i]));
                }
            }
            (samples, samples * dst_bps)
        }
        (WAVE_FORMAT_PCM, WAVE_FORMAT_ALAW) => {
            let src_bps = (src_fmt.bits_per_sample / 8) as usize;
            let samples = (src.len() / (ch * src_bps)).min(dst.len() / ch) * ch;
            for i in 0..samples {
                let s = if src_bps == 2 {
                    read_i16_le(&src[i * 2..i * 2 + 2])
                } else {
                    ((src[i] as i32 - 128) << 8) as i16
                };
                dst[i] = linear_to_alaw(s);
            }
            (samples * src_bps, samples)
        }
        (WAVE_FORMAT_PCM, WAVE_FORMAT_MULAW) => {
            let src_bps = (src_fmt.bits_per_sample / 8) as usize;
            let samples = (src.len() / (ch * src_bps)).min(dst.len() / ch) * ch;
            for i in 0..samples {
                let s = if src_bps == 2 {
                    read_i16_le(&src[i * 2..i * 2 + 2])
                } else {
                    ((src[i] as i32 - 128) << 8) as i16
                };
                dst[i] = linear_to_ulaw(s);
            }
            (samples * src_bps, samples)
        }
        (WAVE_FORMAT_ALAW, WAVE_FORMAT_MULAW) => {
            let samples = (src.len() / ch).min(dst.len() / ch) * ch;
            for i in 0..samples {
                dst[i] = linear_to_ulaw(alaw_to_linear(src[i]));
            }
            (samples, samples)
        }
        (WAVE_FORMAT_MULAW, WAVE_FORMAT_ALAW) => {
            let samples = (src.len() / ch).min(dst.len() / ch) * ch;
            for i in 0..samples {
                dst[i] = linear_to_alaw(ulaw_to_linear(src[i]));
            }
            (samples, samples)
        }
        _ => (0, 0),
    }
}

// ============================================================================
// 3. Intel IMA / DVI ADPCM Codec (Wine dlls/imaadp32.acm/imaadp32.c)
// ============================================================================

#[inline]
fn ima_process_nibble(code: u8, step_index: &mut i32, sample: &mut i32) {
    let code = (code & 0x0F) as usize;
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut diff = step >> 3;
    if (code & 1) != 0 {
        diff += step >> 2;
    }
    if (code & 2) != 0 {
        diff += step >> 1;
    }
    if (code & 4) != 0 {
        diff += step;
    }
    if (code & 8) != 0 {
        *sample -= diff;
    } else {
        *sample += diff;
    }
    *sample = (*sample).clamp(-32768, 32767);
    *step_index = (*step_index + IMA_INDEX_TABLE[code]).clamp(0, 88);
}

#[inline]
fn ima_generate_nibble(target: i32, step_index: &mut i32, sample: &mut i32) -> u8 {
    let mut diff = target - *sample;
    let mut code: u8;
    if diff < 0 {
        diff = -diff;
        code = 8;
    } else {
        code = 0;
    }
    let mut step = IMA_STEP_TABLE[*step_index as usize];
    let mut effdiff = step >> 3;
    if diff >= step {
        code |= 4;
        diff -= step;
        effdiff += step;
    }
    step >>= 1;
    if diff >= step {
        code |= 2;
        diff -= step;
        effdiff += step;
    }
    step >>= 1;
    if diff >= step {
        code |= 1;
        effdiff += step;
    }
    if (code & 8) != 0 {
        *sample -= effdiff;
    } else {
        *sample += effdiff;
    }
    *sample = (*sample).clamp(-32768, 32767);
    *step_index = (*step_index + IMA_INDEX_TABLE[code as usize]).clamp(0, 88);
    code
}

#[inline]
pub fn ima_default_samples_per_block(block_align: u16, channels: u16) -> u16 {
    let ch = channels.max(1) as u32;
    let ba = block_align as u32;
    let hdr = 4 * ch;
    if ba <= hdr {
        return 1;
    }
    (((ba - hdr) * 2) / ch + 1) as u16
}

/// Decode or encode IMA ADPCM blocks <-> 8/16-bit PCM.
pub fn convert_ima_adpcm(
    src_fmt: &AcmFormatDesc,
    dst_fmt: &AcmFormatDesc,
    step_index_l: &mut i32,
    step_index_r: &mut i32,
    src: &[u8],
    dst: &mut [u8],
) -> (usize, usize) {
    if src_fmt.tag == WAVE_FORMAT_IMA_ADPCM && dst_fmt.tag == WAVE_FORMAT_PCM {
        let ba = src_fmt.block_align as usize;
        let ch = src_fmt.channels as usize;
        let dst_bps = (dst_fmt.bits_per_sample / 8) as usize;
        let spb = src_fmt.samples_per_block as usize;
        if ba < 4 * ch || spb == 0 || (ch != 1 && ch != 2) {
            return (0, 0);
        }
        let dst_block_bytes = spb * ch * dst_bps;
        let nblocks = (src.len() / ba).min(dst.len() / dst_block_bytes);
        if nblocks == 0 {
            return (0, 0);
        }

        let write_out = |out: &mut [u8], s: i32| {
            let s16 = s.clamp(-32768, 32767) as i16;
            if dst_bps == 2 {
                write_i16_le(out, s16);
            } else {
                out[0] = i16_to_u8(s16);
            }
        };

        for b in 0..nblocks {
            let blk = &src[b * ba..(b + 1) * ba];
            let out_blk = &mut dst[b * dst_block_bytes..(b + 1) * dst_block_bytes];
            if ch == 1 {
                let mut sample = read_i16_le(&blk[0..2]) as i32;
                let mut step_idx = (blk[2] as i32).clamp(0, 88);
                write_out(&mut out_blk[0..dst_bps], sample);
                let mut out_pos = dst_bps;
                let mut in_pos = 4usize;
                let mut rem = spb - 1;
                while rem > 0 && in_pos < ba {
                    let byte = blk[in_pos];
                    in_pos += 1;
                    ima_process_nibble(byte & 0x0F, &mut step_idx, &mut sample);
                    write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample);
                    out_pos += dst_bps;
                    rem -= 1;
                    if rem > 0 {
                        ima_process_nibble(byte >> 4, &mut step_idx, &mut sample);
                        write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample);
                        out_pos += dst_bps;
                        rem -= 1;
                    }
                }
            } else {
                // Stereo IMA ADPCM: 4-byte L header, 4-byte R header, then interleaved
                // 4-byte (8-sample) L chunk followed by 4-byte (8-sample) R chunk.
                let mut sample_l = read_i16_le(&blk[0..2]) as i32;
                let mut step_l = (blk[2] as i32).clamp(0, 88);
                let mut sample_r = read_i16_le(&blk[4..6]) as i32;
                let mut step_r = (blk[6] as i32).clamp(0, 88);

                let frame_stride = 2 * dst_bps;
                write_out(&mut out_blk[0..dst_bps], sample_l);
                write_out(&mut out_blk[dst_bps..frame_stride], sample_r);

                let mut frame_idx = 1usize;
                let mut in_pos = 8usize;
                while frame_idx < spb && in_pos + 8 <= ba {
                    let chunk_frames = (spb - frame_idx).min(8);
                    // 4 bytes left channel -> up to 8 samples
                    let mut l_samps = [0i32; 8];
                    for i in 0..4 {
                        let byte = blk[in_pos + i];
                        ima_process_nibble(byte & 0x0F, &mut step_l, &mut sample_l);
                        l_samps[2 * i] = sample_l;
                        ima_process_nibble(byte >> 4, &mut step_l, &mut sample_l);
                        l_samps[2 * i + 1] = sample_l;
                    }
                    in_pos += 4;
                    // 4 bytes right channel -> up to 8 samples
                    let mut r_samps = [0i32; 8];
                    for i in 0..4 {
                        let byte = blk[in_pos + i];
                        ima_process_nibble(byte & 0x0F, &mut step_r, &mut sample_r);
                        r_samps[2 * i] = sample_r;
                        ima_process_nibble(byte >> 4, &mut step_r, &mut sample_r);
                        r_samps[2 * i + 1] = sample_r;
                    }
                    in_pos += 4;
                    for k in 0..chunk_frames {
                        let off = (frame_idx + k) * frame_stride;
                        write_out(&mut out_blk[off..off + dst_bps], l_samps[k]);
                        write_out(&mut out_blk[off + dst_bps..off + frame_stride], r_samps[k]);
                    }
                    frame_idx += chunk_frames;
                }
            }
        }
        return (nblocks * ba, nblocks * dst_block_bytes);
    }

    if src_fmt.tag == WAVE_FORMAT_PCM && dst_fmt.tag == WAVE_FORMAT_IMA_ADPCM {
        let ba = dst_fmt.block_align as usize;
        let ch = dst_fmt.channels as usize;
        let spb = dst_fmt.samples_per_block as usize;
        if src_fmt.bits_per_sample != 16 || ba < 4 * ch || spb == 0 || (ch != 1 && ch != 2) {
            return (0, 0);
        }
        let src_block_bytes = spb * ch * 2;
        let nblocks = (src.len() / src_block_bytes).min(dst.len() / ba);
        if nblocks == 0 {
            return (0, 0);
        }

        let mut st_l = (*step_index_l).clamp(0, 88);
        let mut st_r = (*step_index_r).clamp(0, 88);

        for b in 0..nblocks {
            let in_blk = &src[b * src_block_bytes..(b + 1) * src_block_bytes];
            let out_blk = &mut dst[b * ba..(b + 1) * ba];
            out_blk.fill(0);
            if ch == 1 {
                let mut sample = read_i16_le(&in_blk[0..2]) as i32;
                write_i16_le(&mut out_blk[0..2], sample as i16);
                out_blk[2] = st_l as u8;
                out_blk[3] = 0;
                let mut out_pos = 4usize;
                let mut s_idx = 1usize;
                while s_idx + 1 < spb && out_pos < ba {
                    let c1 = ima_generate_nibble(
                        read_i16_le(&in_blk[s_idx * 2..s_idx * 2 + 2]) as i32,
                        &mut st_l,
                        &mut sample,
                    );
                    let c2 = ima_generate_nibble(
                        read_i16_le(&in_blk[(s_idx + 1) * 2..(s_idx + 1) * 2 + 2]) as i32,
                        &mut st_l,
                        &mut sample,
                    );
                    out_blk[out_pos] = (c2 << 4) | c1;
                    out_pos += 1;
                    s_idx += 2;
                }
            } else {
                let mut sample_l = read_i16_le(&in_blk[0..2]) as i32;
                let mut sample_r = read_i16_le(&in_blk[2..4]) as i32;
                write_i16_le(&mut out_blk[0..2], sample_l as i16);
                out_blk[2] = st_l as u8;
                out_blk[3] = 0;
                write_i16_le(&mut out_blk[4..6], sample_r as i16);
                out_blk[6] = st_r as u8;
                out_blk[7] = 0;
                let mut out_pos = 8usize;
                let mut f_idx = 1usize;
                while f_idx + 7 < spb && out_pos + 8 <= ba {
                    for i in 0..4 {
                        let f0 = f_idx + 2 * i;
                        let f1 = f0 + 1;
                        let c1 = ima_generate_nibble(
                            read_i16_le(&in_blk[f0 * 4..f0 * 4 + 2]) as i32,
                            &mut st_l,
                            &mut sample_l,
                        );
                        let c2 = ima_generate_nibble(
                            read_i16_le(&in_blk[f1 * 4..f1 * 4 + 2]) as i32,
                            &mut st_l,
                            &mut sample_l,
                        );
                        out_blk[out_pos + i] = (c2 << 4) | c1;
                    }
                    out_pos += 4;
                    for i in 0..4 {
                        let f0 = f_idx + 2 * i;
                        let f1 = f0 + 1;
                        let c1 = ima_generate_nibble(
                            read_i16_le(&in_blk[f0 * 4 + 2..f0 * 4 + 4]) as i32,
                            &mut st_r,
                            &mut sample_r,
                        );
                        let c2 = ima_generate_nibble(
                            read_i16_le(&in_blk[f1 * 4 + 2..f1 * 4 + 4]) as i32,
                            &mut st_r,
                            &mut sample_r,
                        );
                        out_blk[out_pos + i] = (c2 << 4) | c1;
                    }
                    out_pos += 4;
                    f_idx += 8;
                }
            }
        }
        *step_index_l = st_l;
        *step_index_r = st_r;
        return (nblocks * src_block_bytes, nblocks * ba);
    }

    (0, 0)
}

// ============================================================================
// 4. Microsoft ADPCM Decoder (Wine dlls/msadp32.acm/msadp32.c)
// ============================================================================

#[inline]
fn ms_process_nibble(
    nibble: u8,
    idelta: &mut i32,
    sample1: &mut i32,
    sample2: &mut i32,
    coef: (i16, i16),
) {
    let nib = (nibble & 0x0F) as usize;
    let snib = if (nib & 8) != 0 {
        (nib as i64) - 16
    } else {
        nib as i64
    };
    let delta = *idelta as i64;
    let pred = ((*sample1 as i64) * (coef.0 as i64) + (*sample2 as i64) * (coef.1 as i64)) / 256;
    let sample = (pred + snib * delta).clamp(-32768, 32767) as i32;
    *sample2 = *sample1;
    *sample1 = sample;
    let next_delta = ((MS_DELTA[nib] as i64) * delta) / 256;
    *idelta = next_delta.clamp(16, i16::MAX as i64) as i32;
}

#[inline]
pub fn msadpcm_default_samples_per_block(block_align: u16, channels: u16) -> u16 {
    let ch = channels.max(1) as u32;
    let ba = block_align as u32;
    let s = (ba * 2) / ch;
    s.saturating_sub(12).max(2) as u16
}

/// Decode MS-ADPCM blocks to 8-bit or 16-bit PCM.
pub fn convert_ms_adpcm(
    src_fmt: &AcmFormatDesc,
    dst_fmt: &AcmFormatDesc,
    src: &[u8],
    dst: &mut [u8],
) -> (usize, usize) {
    if src_fmt.tag != WAVE_FORMAT_ADPCM || dst_fmt.tag != WAVE_FORMAT_PCM {
        return (0, 0);
    }
    let ba = src_fmt.block_align as usize;
    let ch = src_fmt.channels as usize;
    let dst_bps = (dst_fmt.bits_per_sample / 8) as usize;
    let spb = src_fmt.samples_per_block as usize;
    let hdr_bytes = 7 * ch;
    if ba < hdr_bytes || spb < 2 || (ch != 1 && ch != 2) {
        return (0, 0);
    }

    let coefs: &[(i16, i16)] = if src_fmt.msadpcm_coefs.is_empty() {
        &MSADPCM_DEFAULT_COEFS
    } else {
        &src_fmt.msadpcm_coefs
    };
    let dst_block_bytes = spb * ch * dst_bps;
    let nblocks = (src.len() / ba).min(dst.len() / dst_block_bytes);
    if nblocks == 0 {
        return (0, 0);
    }

    let write_out = |out: &mut [u8], s: i32| {
        let s16 = s.clamp(-32768, 32767) as i16;
        if dst_bps == 2 {
            write_i16_le(out, s16);
        } else {
            out[0] = i16_to_u8(s16);
        }
    };

    let mut blocks_done = 0usize;
    let mut dst_written = 0usize;
    for b in 0..nblocks {
        let blk = &src[b * ba..(b + 1) * ba];
        let out_blk = &mut dst[b * dst_block_bytes..(b + 1) * dst_block_bytes];
        if ch == 1 {
            let pred_idx = blk[0] as usize;
            if pred_idx >= coefs.len() {
                break;
            }
            let coef = coefs[pred_idx];
            let mut idelta = read_i16_le(&blk[1..3]) as i32;
            let mut sample1 = read_i16_le(&blk[3..5]) as i32;
            let mut sample2 = read_i16_le(&blk[5..7]) as i32;

            write_out(&mut out_blk[0..dst_bps], sample2);
            write_out(&mut out_blk[dst_bps..2 * dst_bps], sample1);
            let mut out_pos = 2 * dst_bps;
            let mut in_pos = 7usize;
            let mut rem = spb - 2;
            while rem > 0 && in_pos < ba {
                let byte = blk[in_pos];
                in_pos += 1;
                ms_process_nibble(byte >> 4, &mut idelta, &mut sample1, &mut sample2, coef);
                write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample1);
                out_pos += dst_bps;
                rem -= 1;
                if rem > 0 {
                    ms_process_nibble(byte & 0x0F, &mut idelta, &mut sample1, &mut sample2, coef);
                    write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample1);
                    out_pos += dst_bps;
                    rem -= 1;
                }
            }
        } else {
            let pred_l = blk[0] as usize;
            let pred_r = blk[1] as usize;
            if pred_l >= coefs.len() || pred_r >= coefs.len() {
                break;
            }
            let coef_l = coefs[pred_l];
            let coef_r = coefs[pred_r];
            let mut idelta_l = read_i16_le(&blk[2..4]) as i32;
            let mut idelta_r = read_i16_le(&blk[4..6]) as i32;
            let mut sample1_l = read_i16_le(&blk[6..8]) as i32;
            let mut sample1_r = read_i16_le(&blk[8..10]) as i32;
            let mut sample2_l = read_i16_le(&blk[10..12]) as i32;
            let mut sample2_r = read_i16_le(&blk[12..14]) as i32;

            let mut out_pos = 0usize;
            write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample2_l);
            out_pos += dst_bps;
            write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample2_r);
            out_pos += dst_bps;
            write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample1_l);
            out_pos += dst_bps;
            write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample1_r);
            out_pos += dst_bps;

            let mut in_pos = 14usize;
            let mut rem = spb - 2;
            while rem > 0 && in_pos < ba {
                let byte = blk[in_pos];
                in_pos += 1;
                ms_process_nibble(byte >> 4, &mut idelta_l, &mut sample1_l, &mut sample2_l, coef_l);
                write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample1_l);
                out_pos += dst_bps;
                ms_process_nibble(byte & 0x0F, &mut idelta_r, &mut sample1_r, &mut sample2_r, coef_r);
                write_out(&mut out_blk[out_pos..out_pos + dst_bps], sample1_r);
                out_pos += dst_bps;
                rem -= 1;
            }
        }
        blocks_done += 1;
        dst_written += dst_block_bytes;
    }

    (blocks_done * ba, dst_written)
}
