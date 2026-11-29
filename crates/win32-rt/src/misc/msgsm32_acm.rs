// Ported from Wine 11.23 dlls/msgsm32.acm/ (LGPL-2.1-or-later)

//! `msgsm32.acm`: Microsoft GSM 06.10 Audio Compression Manager codec driver.
//!
//! Exports `DriverProc` handling standard installable driver lifecycle messages and
//! full `ACMDM_*` codec messages with a pure-Rust GSM 06.10 RPE-LTP (ETSI EN 300 961)
//! Microsoft WAV49 (65-byte 2-frame = 320 samples) encoder and decoder.

use std::ptr;

use crate::misc::imaadp32_acm::acm_drv::{
    def_driver_proc, dispatch_common_drv_msg, fill_driver_details_w, make_wide_fixed,
    read_wfx_bounded, read_wfx_safe, AcmDrvFormatSuggest, AcmDrvStreamInstance, AcmDrvStreamSize,
    Gsm610WaveFormat, ACMDM_DRIVER_DETAILS, ACMDM_FORMATTAG_DETAILS, ACMDM_FORMAT_DETAILS,
    ACMDM_FORMAT_SUGGEST, ACMDM_STREAM_CLOSE, ACMDM_STREAM_CONVERT, ACMDM_STREAM_OPEN,
    ACMDM_STREAM_SIZE, GSM610_WFX_SIZE, MM_MICROSOFT, MM_MSFT_ACM_GSM610, PCM_WFX_SIZE,
    WAVE_FORMAT_GSM610, WAVE_FORMAT_PCM, WAVE_FORMAT_UNKNOWN,
};
use crate::misc::msacm32::{
    AcmDriverDetailsW, AcmFormatDetailsW, AcmFormatTagDetailsW, AcmStreamHeader, MMRESULT,
    PcmWaveFormatPacked, WaveFormatExPacked, ACMDRIVERDETAILS_SUPPORTF_CODEC, ACMERR_NOTPOSSIBLE,
    ACMFORMATDETAILS_FORMAT_CHARS, ACMFORMATTAGDETAILS_FORMATTAG_CHARS, ACM_FORMATDETAILSF_FORMAT,
    ACM_FORMATDETAILSF_INDEX, ACM_FORMATSUGGESTF_NCHANNELS, ACM_FORMATSUGGESTF_NSAMPLESPERSEC,
    ACM_FORMATSUGGESTF_WBITSPERSAMPLE, ACM_FORMATSUGGESTF_WFORMATTAG,
    ACM_FORMATTAGDETAILSF_FORMATTAG, ACM_FORMATTAGDETAILSF_INDEX,
    ACM_FORMATTAGDETAILSF_LARGESTSIZE, ACM_STREAMCONVERTF_BLOCKALIGN, ACM_STREAMCONVERTF_START,
    ACM_STREAMOPENF_ASYNC, ACM_STREAMOPENF_QUERY, ACM_STREAMSIZEF_DESTINATION,
    ACM_STREAMSIZEF_QUERYMASK, ACM_STREAMSIZEF_SOURCE, MMSYSERR_INVALHANDLE, MMSYSERR_INVALPARAM,
    MMSYSERR_NOERROR, MMSYSERR_NOTSUPPORTED,
};
use crate::types::{DWORD, DWORD_PTR, HANDLE, LONG_PTR, UINT};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const GSM_RATES: &[u32] = &[8000, 11025, 22050, 44100, 48000, 96000];
const GSM_BLOCK_BYTES: usize = 65;
const GSM_SAMPLES_PER_BLOCK: usize = 320;
const GSM_PCM_BLOCK_BYTES: usize = GSM_SAMPLES_PER_BLOCK * 2; // 640 bytes

// ============================================================================
// Pure-Rust GSM 06.10 RPE-LTP Codec (Microsoft WAV49 65-Byte 2-Frame Format)
// ============================================================================

const GSM_FAC: [i16; 8] = [18431, 20479, 22527, 24575, 26623, 28671, 30719, 32767];
const GSM_QLB: [i16; 4] = [3277, 11469, 21299, 32767];
const GSM_MIC: [i16; 8] = [-32, -32, -16, -16, -8, -8, -4, -4];
const GSM_MAC: [i16; 8] = [31, 31, 15, 15, 7, 7, 3, 3];
const GSM_INVA: [i16; 8] = [13107, 13107, 13107, 13107, 19223, 17476, 31454, 29708];
const GSM_A: [i16; 8] = [20480, 20480, 20480, 20480, 13964, 15360, 8534, 9036];
const GSM_B: [i16; 8] = [0, 0, 2048, -2560, 94, -1792, -341, -1144];
const GSM_NRFAC: [i16; 8] = [29128, 26215, 23832, 21846, 20165, 18725, 17476, 16384];
const GSM_DLB: [i16; 4] = [6554, 16384, 26214, 32767];
const GSM_H: [i16; 11] = [-134, -374, 0, 2054, 5741, 8192, 5741, 2054, 0, -374, -134];
const LAR_BITS: [u8; 8] = [6, 6, 5, 5, 4, 4, 3, 3];

#[inline]
fn gsm_add(a: i16, b: i16) -> i16 {
    ((a as i32) + (b as i32)).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn gsm_sub(a: i16, b: i16) -> i16 {
    ((a as i32) - (b as i32)).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn gsm_mult_r(a: i16, b: i16) -> i16 {
    if a == i16::MIN && b == i16::MIN {
        return i16::MAX;
    }
    let prod = (a as i32) * (b as i32) + 16384;
    (prod >> 15).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn gsm_mult(a: i16, b: i16) -> i16 {
    if a == i16::MIN && b == i16::MIN {
        return i16::MAX;
    }
    (((a as i32) * (b as i32)) >> 15).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn gsm_asr(a: i16, n: i32) -> i16 {
    if n >= 16 {
        if a < 0 { -1 } else { 0 }
    } else if n <= -16 {
        0
    } else if n < 0 {
        ((a as i32) << (-n)).clamp(i16::MIN as i32, i16::MAX as i32) as i16
    } else {
        a >> n
    }
}

#[derive(Clone, Copy, Default)]
struct GsmSubframeParams {
    nc: u8,
    bc: u8,
    mc: u8,
    xmaxc: u8,
    xmc: [u8; 13],
}

#[derive(Clone, Copy, Default)]
struct GsmFrameParams {
    larc: [u8; 8],
    sub: [GsmSubframeParams; 4],
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_lsb(&mut self, bits: u8) -> u8 {
        let mut val = 0u16;
        for i in 0..bits {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            if byte_idx < self.data.len() && ((self.data[byte_idx] >> bit_idx) & 1) != 0 {
                val |= 1u16 << i;
            }
            self.bit_pos += 1;
        }
        val as u8
    }
}

struct BitWriter<'a> {
    data: &'a mut [u8],
    bit_pos: usize,
}

impl<'a> BitWriter<'a> {
    fn new(data: &'a mut [u8]) -> Self {
        data.fill(0);
        Self { data, bit_pos: 0 }
    }

    fn write_lsb(&mut self, val: u8, bits: u8) {
        for i in 0..bits {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            if byte_idx < self.data.len() && ((val >> i) & 1) != 0 {
                self.data[byte_idx] |= 1u8 << bit_idx;
            }
            self.bit_pos += 1;
        }
    }
}

fn unpack_wav49_block(blk: &[u8; GSM_BLOCK_BYTES]) -> [GsmFrameParams; 2] {
    let mut br = BitReader::new(blk);
    let mut frames = [GsmFrameParams::default(); 2];
    for frame in &mut frames {
        for (slot, &w) in frame.larc.iter_mut().zip(LAR_BITS.iter()) {
            *slot = br.read_lsb(w);
        }
        for sub in &mut frame.sub {
            sub.nc = br.read_lsb(7);
            sub.bc = br.read_lsb(2);
            sub.mc = br.read_lsb(2);
            sub.xmaxc = br.read_lsb(6);
            for x in &mut sub.xmc {
                *x = br.read_lsb(3);
            }
        }
    }
    frames
}

fn pack_wav49_block(frames: &[GsmFrameParams; 2], blk: &mut [u8; GSM_BLOCK_BYTES]) {
    let mut bw = BitWriter::new(blk);
    for frame in frames {
        for (&v, &w) in frame.larc.iter().zip(LAR_BITS.iter()) {
            bw.write_lsb(v, w);
        }
        for sub in &frame.sub {
            bw.write_lsb(sub.nc, 7);
            bw.write_lsb(sub.bc, 2);
            bw.write_lsb(sub.mc, 2);
            bw.write_lsb(sub.xmaxc, 6);
            for &x in &sub.xmc {
                bw.write_lsb(x, 3);
            }
        }
    }
}

fn decode_lar(larc: &[u8; 8]) -> [i16; 8] {
    let mut larpp = [0i16; 8];
    for i in 0..8 {
        let mut temp1 = gsm_add(larc[i] as i16, GSM_MIC[i]) << 10;
        let temp2 = GSM_B[i].wrapping_shl(1);
        temp1 = gsm_sub(temp1, temp2);
        temp1 = gsm_mult_r(GSM_INVA[i], temp1);
        larpp[i] = gsm_add(temp1, temp1);
    }
    larpp
}

fn larp_to_rp(larp: &[i16; 8]) -> [i16; 8] {
    let mut rp = [0i16; 8];
    for i in 0..8 {
        let mut temp = larp[i];
        let neg = temp < 0;
        if neg {
            temp = if temp == i16::MIN { i16::MAX } else { -temp };
        }
        let mut out = if temp < 11059 {
            temp << 1
        } else if temp < 20070 {
            gsm_add(temp, 11059)
        } else {
            gsm_add(temp >> 2, 26112)
        };
        if neg {
            out = -out;
        }
        rp[i] = out;
    }
    rp
}

fn interpolate_lar(prev: &[i16; 8], cur: &[i16; 8], seg: usize) -> [i16; 8] {
    let mut out = [0i16; 8];
    for i in 0..8 {
        out[i] = match seg {
            0 => gsm_add(gsm_add(prev[i] >> 2, cur[i] >> 2), prev[i] >> 1),
            1 => gsm_add(prev[i] >> 1, cur[i] >> 1),
            2 => gsm_add(gsm_add(prev[i] >> 2, cur[i] >> 2), cur[i] >> 1),
            _ => cur[i],
        };
    }
    out
}

fn apcm_exp_mant(xmaxc: u8) -> (i16, i16) {
    let xc = xmaxc as i16;
    let mut exp = if xc > 15 { (xc >> 3) - 1 } else { 0 };
    let mut mant = xc - (exp << 3);
    if mant == 0 {
        exp = -4;
        mant = 7;
    } else {
        while mant <= 7 {
            mant = (mant << 1) | 1;
            exp -= 1;
        }
        mant -= 8;
    }
    (exp.clamp(-4, 6), mant.clamp(0, 7))
}

fn rpe_decode_subframe(sub: &GsmSubframeParams) -> [i16; 40] {
    let (exp, mant) = apcm_exp_mant(sub.xmaxc);
    let temp1 = GSM_FAC[mant as usize];
    let temp2 = 6 - exp;
    let temp3 = if temp2 > 0 { 1i16 << (temp2 - 1) } else { 0 };

    let mut ep = [0i16; 40];
    let mc = (sub.mc & 3) as usize;
    for i in 0..13 {
        let mut t = ((sub.xmc[i] as i16) << 1) - 7;
        t <<= 12;
        t = gsm_mult_r(temp1, t);
        t = gsm_add(t, temp3);
        let sample = gsm_asr(t, temp2 as i32);
        let pos = mc + 3 * i;
        if pos < 40 {
            ep[pos] = sample;
        }
    }
    ep
}

struct GsmCodecState {
    // Decoder state
    dp0: [i16; 280],
    dec_larpp_prev: [i16; 8],
    v: [i16; 9],
    msr: i16,
    nrp: i16,
    // Encoder state
    z1: i16,
    l_z2: i32,
    mp: i16,
    enc_larpp_prev: [i16; 8],
    u: [i16; 8],
    enc_dp0: [i16; 280],
}

impl GsmCodecState {
    fn new() -> Self {
        Self {
            dp0: [0; 280],
            dec_larpp_prev: [0; 8],
            v: [0; 9],
            msr: 0,
            nrp: 40,
            z1: 0,
            l_z2: 0,
            mp: 0,
            enc_larpp_prev: [0; 8],
            u: [0; 8],
            enc_dp0: [0; 280],
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn decode_frame(&mut self, params: &GsmFrameParams, out: &mut [i16; 160]) {
        let mut wt = [0i16; 160];

        // 4 subframes: RPE decoding + Long-Term Synthesis
        for (sf, sub) in params.sub.iter().enumerate() {
            let erp = rpe_decode_subframe(sub);
            let nr = if (40..=120).contains(&sub.nc) {
                sub.nc as i16
            } else {
                self.nrp
            };
            self.nrp = nr;
            let brp = GSM_QLB[(sub.bc & 3) as usize];

            // drp points at dp0[120..]
            for k in 0..40 {
                let drpp = gsm_mult_r(brp, self.dp0[120 + k - nr as usize]);
                let val = gsm_add(erp[k], drpp);
                self.dp0[120 + k] = val;
                wt[sf * 40 + k] = val;
            }
            for k in 0..120 {
                self.dp0[k] = self.dp0[k + 40];
            }
        }

        // Short-Term Synthesis Filtering (4 interpolation segments: 13, 14, 13, 120)
        let larpp_cur = decode_lar(&params.larc);
        let segs: [(usize, usize, usize); 4] = [(0, 13, 0), (13, 27, 1), (27, 40, 2), (40, 160, 3)];
        let mut s = [0i16; 160];

        for &(start, end, seg_idx) in &segs {
            let larp = interpolate_lar(&self.dec_larpp_prev, &larpp_cur, seg_idx);
            let rp = larp_to_rp(&larp);
            for k in start..end {
                let mut sri = wt[k];
                for i in (0..8).rev() {
                    let rpi = rp[i];
                    let tmp = gsm_mult_r(rpi, self.v[i]);
                    sri = gsm_sub(sri, tmp);
                    let tmp2 = gsm_mult_r(rpi, sri);
                    self.v[i + 1] = gsm_add(self.v[i], tmp2);
                }
                self.v[0] = sri;
                s[k] = sri;
            }
        }
        self.dec_larpp_prev = larpp_cur;

        // De-emphasis + truncation/upscaling post-processing
        for k in 0..160 {
            let tmp = gsm_mult_r(self.msr, 28180);
            self.msr = gsm_add(s[k], tmp);
            let doubled = gsm_add(self.msr, self.msr);
            out[k] = doubled & !7;
        }
    }

    fn encode_frame(&mut self, pcm: &[i16; 160]) -> GsmFrameParams {
        // 1. Offset compensation + pre-emphasis
        let mut so = [0i16; 160];
        for k in 0..160 {
            let s1 = (pcm[k] >> 3) << 2;
            let msp = (self.l_z2 >> 15) as i16;
            let lsp = (self.l_z2 - ((msp as i32) << 15)) as i16;
            let temp = gsm_mult_r(lsp, 32735);
            let l_s2 = ((s1 as i32 - self.z1 as i32) << 15) + (msp as i32) * 32735 + temp as i32;
            self.z1 = s1;
            self.l_z2 = l_s2;
            let sof = ((l_s2 + 16384) >> 15).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let pre = gsm_add(sof, gsm_mult_r(self.mp, -28180));
            self.mp = sof;
            so[k] = pre;
        }

        // 2. 8th-order autocorrelation & Levinson-Durbin reflection coefficients
        let mut r = [0.0f64; 9];
        for lag in 0..=8 {
            let mut acc = 0.0f64;
            for k in lag..160 {
                acc += (so[k] as f64) * (so[k - lag] as f64);
            }
            r[lag] = acc;
        }

        let mut rc = [0.0f64; 8];
        if r[0] > 1e-6 {
            let mut a = [0.0f64; 9];
            let mut err = r[0];
            for m in 1..=8 {
                let mut num = r[m];
                for j in 1..m {
                    num -= a[j] * r[m - j];
                }
                let km = (num / err).clamp(-0.999, 0.999);
                rc[m - 1] = -km;
                let mut a_new = [0.0f64; 9];
                a_new[m] = km;
                for j in 1..m {
                    a_new[j] = a[j] - km * a[m - j];
                }
                a = a_new;
                err *= 1.0 - km * km;
                if err <= 1e-6 {
                    break;
                }
            }
        }

        // Convert reflection coefficients -> LAR -> quantized LARc
        let mut params = GsmFrameParams::default();
        for i in 0..8 {
            let ri = (rc[i] * 32767.0).round().clamp(-32767.0, 32767.0) as i16;
            let abs_r = ri.unsigned_abs() as i32;
            let mut lar = if abs_r < 22118 {
                abs_r >> 1
            } else if abs_r < 31130 {
                abs_r - 11059
            } else {
                (abs_r - 26112) << 2
            };
            if ri < 0 {
                lar = -lar;
            }
            let lar16 = lar.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let mut q = gsm_mult(GSM_A[i], lar16);
            q = gsm_add(q, GSM_B[i]);
            q = gsm_add(q, 256);
            q >>= 9;
            let clamped = q.clamp(GSM_MIC[i], GSM_MAC[i]);
            params.larc[i] = (clamped - GSM_MIC[i]) as u8;
        }

        // 3. Short-term analysis filtering using decoded quantized LARs
        let larpp_cur = decode_lar(&params.larc);
        let segs: [(usize, usize, usize); 4] = [(0, 13, 0), (13, 27, 1), (27, 40, 2), (40, 160, 3)];
        let mut d = [0i16; 160];
        for &(start, end, seg_idx) in &segs {
            let larp = interpolate_lar(&self.enc_larpp_prev, &larpp_cur, seg_idx);
            let rp = larp_to_rp(&larp);
            for k in start..end {
                let mut di = so[k];
                let mut sav = di;
                for i in 0..8 {
                    let ui = self.u[i];
                    let rpi = rp[i];
                    self.u[i] = sav;
                    let zzz = gsm_mult_r(rpi, di);
                    sav = gsm_add(ui, zzz);
                    let zzz2 = gsm_mult_r(rpi, ui);
                    di = gsm_add(di, zzz2);
                }
                d[k] = di;
            }
        }
        self.enc_larpp_prev = larpp_cur;

        // 4. Four subframes: LTP analysis + RPE encoding + local reconstruction
        for sf in 0..4 {
            let d_sub = &d[sf * 40..(sf + 1) * 40];

            // LTP lag search over 40..=120
            let mut best_lag = 40usize;
            let mut best_corr = i64::MIN;
            for lag in 40..=120 {
                let mut corr = 0i64;
                for k in 0..40 {
                    corr += (d_sub[k] as i64) * (self.enc_dp0[120 + k - lag] as i64);
                }
                if corr > best_corr {
                    best_corr = corr;
                    best_lag = lag;
                }
            }
            let mut energy = 0i64;
            for k in 0..40 {
                let v = self.enc_dp0[120 + k - best_lag] as i64;
                energy += v * v;
            }

            let bc: u8 = if best_corr <= 0 || energy == 0 {
                0
            } else {
                let gain_q15 = ((best_corr.saturating_mul(32768)) / energy)
                    .clamp(0, 32767) as i16;
                if gain_q15 <= GSM_DLB[0] {
                    0
                } else if gain_q15 <= GSM_DLB[1] {
                    1
                } else if gain_q15 <= GSM_DLB[2] {
                    2
                } else {
                    3
                }
            };
            let bp = GSM_QLB[bc as usize];

            // Compute LTP residual e[40]
            let mut e = [0i16; 40];
            for k in 0..40 {
                let dpp = gsm_mult_r(bp, self.enc_dp0[120 + k - best_lag]);
                e[k] = gsm_sub(d_sub[k], dpp);
            }

            // Weighting filter
            let mut x = [0i16; 40];
            for k in 0..40 {
                let mut acc = 4096i32;
                for (j, &hj) in GSM_H.iter().enumerate() {
                    let idx = k as isize + j as isize - 5;
                    if (0..40).contains(&idx) {
                        acc += (e[idx as usize] as i32) * (hj as i32);
                    }
                }
                x[k] = (acc >> 13).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }

            // RPE grid selection (Mc in 0..4)
            let mut best_mc = 0usize;
            let mut best_em = -1i64;
            for m in 0..4 {
                let mut em = 0i64;
                for i in 0..13 {
                    let pos = m + 3 * i;
                    if pos < 40 {
                        let v = (x[pos] >> 2) as i64;
                        em += v * v;
                    }
                }
                if em > best_em {
                    best_em = em;
                    best_mc = m;
                }
            }
            let mut xm = [0i16; 13];
            let mut xmax = 0i16;
            for i in 0..13 {
                let pos = best_mc + 3 * i;
                let v = if pos < 40 { x[pos] } else { 0 };
                xm[i] = v;
                let a = if v == i16::MIN { i16::MAX } else { v.abs() };
                if a > xmax {
                    xmax = a;
                }
            }

            // APCM quantization of xmax -> xmaxc (0..63)
            let mut exp = 0i16;
            let mut temp = xmax >> 9;
            while temp > 0 {
                exp += 1;
                temp >>= 1;
            }
            let itest = exp.clamp(0, 6);
            let xmaxc = if itest == 0 {
                (xmax >> 6).clamp(0, 7) as u8
            } else {
                let mant_q = ((xmax >> (itest + 5)) & 7) as i16;
                (((itest + 1) << 3) + mant_q).clamp(0, 63) as u8
            };
            let (qexp, qmant) = apcm_exp_mant(xmaxc);
            let temp1 = 6 - qexp;
            let temp2 = GSM_NRFAC[qmant as usize];

            let mut xmc = [0u8; 13];
            for i in 0..13 {
                let shifted = gsm_asr(xm[i], -temp1 as i32);
                let scaled = gsm_mult(shifted, temp2);
                let q = (((scaled >> 12) + 4) as i32).clamp(0, 7) as u8;
                xmc[i] = q;
            }

            let sub_params = GsmSubframeParams {
                nc: best_lag as u8,
                bc,
                mc: best_mc as u8,
                xmaxc,
                xmc,
            };
            params.sub[sf] = sub_params;

            // Update local LTP history using reconstructed excitation
            let ep = rpe_decode_subframe(&sub_params);
            for k in 0..40 {
                let dpp = gsm_mult_r(bp, self.enc_dp0[120 + k - best_lag]);
                self.enc_dp0[120 + k] = gsm_add(ep[k], dpp);
            }
            for k in 0..120 {
                self.enc_dp0[k] = self.enc_dp0[k + 40];
            }
        }

        params
    }

    fn decode_wav49(&mut self, src: &[u8; GSM_BLOCK_BYTES], dst_pcm: &mut [u8; GSM_PCM_BLOCK_BYTES]) {
        let frames = unpack_wav49_block(src);
        let mut s0 = [0i16; 160];
        let mut s1 = [0i16; 160];
        self.decode_frame(&frames[0], &mut s0);
        self.decode_frame(&frames[1], &mut s1);
        for (i, &s) in s0.iter().chain(s1.iter()).enumerate() {
            dst_pcm[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
    }

    fn encode_wav49(&mut self, src_pcm: &[u8; GSM_PCM_BLOCK_BYTES], dst: &mut [u8; GSM_BLOCK_BYTES]) {
        let mut s0 = [0i16; 160];
        let mut s1 = [0i16; 160];
        for i in 0..160 {
            s0[i] = i16::from_le_bytes([src_pcm[i * 2], src_pcm[i * 2 + 1]]);
            s1[i] = i16::from_le_bytes([src_pcm[(160 + i) * 2], src_pcm[(160 + i) * 2 + 1]]);
        }
        let f0 = self.encode_frame(&s0);
        let f1 = self.encode_frame(&s1);
        pack_wav49_block(&[f0, f1], dst);
    }
}

// ============================================================================
// ACM Format Validation, Queries & DriverProc
// ============================================================================

unsafe fn validate_format(pwfx: *const WaveFormatExPacked, cb_limit: Option<u32>) -> bool {
    let Some(wfx) = (match cb_limit {
        Some(cb) => read_wfx_bounded(pwfx, cb),
        None => read_wfx_safe(pwfx),
    }) else {
        return false;
    };
    if wfx.n_channels != 1 || wfx.n_samples_per_sec == 0 {
        return false;
    }
    match wfx.w_format_tag {
        WAVE_FORMAT_PCM => {
            wfx.w_bits_per_sample == 16
                && wfx.n_block_align == 2
                && wfx.n_avg_bytes_per_sec == wfx.n_samples_per_sec.saturating_mul(2)
        }
        WAVE_FORMAT_GSM610 => {
            if let Some(cb) = cb_limit {
                if cb < GSM610_WFX_SIZE {
                    return false;
                }
            }
            if wfx.cb_size < 2 || wfx.w_bits_per_sample != 0 || wfx.n_block_align != 65 {
                return false;
            }
            let spb = ptr::read_unaligned((pwfx as *const u8).add(18) as *const u16);
            spb == 320
                && wfx.n_avg_bytes_per_sec == (wfx.n_samples_per_sec as u64 * 65 / 320) as u32
        }
        _ => false,
    }
}

unsafe fn format_tag_details(paftd: *mut AcmFormatTagDetailsW, dw_query: DWORD) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = ptr::read_unaligned(paftd);
    let idx: u32 = match dw_query {
        ACM_FORMATTAGDETAILSF_INDEX => {
            if d.dw_format_tag_index > 1 {
                return ACMERR_NOTPOSSIBLE;
            }
            d.dw_format_tag_index
        }
        ACM_FORMATTAGDETAILSF_LARGESTSIZE => match d.dw_format_tag as u16 {
            WAVE_FORMAT_UNKNOWN | WAVE_FORMAT_GSM610 => 1,
            WAVE_FORMAT_PCM => 0,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        ACM_FORMATTAGDETAILSF_FORMATTAG => match d.dw_format_tag as u16 {
            WAVE_FORMAT_PCM => 0,
            WAVE_FORMAT_GSM610 => 1,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        _ => return MMSYSERR_NOTSUPPORTED,
    };

    d.dw_format_tag_index = idx;
    d.fdw_support = ACMDRIVERDETAILS_SUPPORTF_CODEC;
    if idx == 0 {
        d.dw_format_tag = WAVE_FORMAT_PCM as u32;
        d.cb_format_size = PCM_WFX_SIZE;
        d.c_standard_formats = GSM_RATES.len() as u32;
        d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("PCM");
    } else {
        d.dw_format_tag = WAVE_FORMAT_GSM610 as u32;
        d.cb_format_size = GSM610_WFX_SIZE;
        d.c_standard_formats = GSM_RATES.len() as u32;
        d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("GSM 6.10");
    }
    ptr::write_unaligned(paftd, d);
    MMSYSERR_NOERROR
}

unsafe fn format_details(pafd: *mut AcmFormatDetailsW, dw_query: DWORD) -> MMRESULT {
    if pafd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = ptr::read_unaligned(pafd);
    if d.pwfx.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    match dw_query {
        ACM_FORMATDETAILSF_FORMAT => {
            if !validate_format(d.pwfx, Some(d.cbwfx)) {
                return ACMERR_NOTPOSSIBLE;
            }
        }
        ACM_FORMATDETAILSF_INDEX => {
            let Some(&rate) = GSM_RATES.get(d.dw_format_index as usize) else {
                return ACMERR_NOTPOSSIBLE;
            };
            match d.dw_format_tag as u16 {
                WAVE_FORMAT_PCM => {
                    if d.cbwfx < PCM_WFX_SIZE {
                        return ACMERR_NOTPOSSIBLE;
                    }
                    let pcm = PcmWaveFormatPacked {
                        w_format_tag: WAVE_FORMAT_PCM,
                        n_channels: 1,
                        n_samples_per_sec: rate,
                        n_avg_bytes_per_sec: rate * 2,
                        n_block_align: 2,
                        w_bits_per_sample: 16,
                    };
                    ptr::write_unaligned(d.pwfx as *mut PcmWaveFormatPacked, pcm);
                }
                WAVE_FORMAT_GSM610 => {
                    if d.cbwfx < GSM610_WFX_SIZE {
                        return ACMERR_NOTPOSSIBLE;
                    }
                    let gsm = Gsm610WaveFormat {
                        wfx: WaveFormatExPacked {
                            w_format_tag: WAVE_FORMAT_GSM610,
                            n_channels: 1,
                            n_samples_per_sec: rate,
                            n_avg_bytes_per_sec: (rate as u64 * 65 / 320) as u32,
                            n_block_align: 65,
                            w_bits_per_sample: 0,
                            cb_size: 2,
                        },
                        w_samples_per_block: 320,
                    };
                    ptr::write_unaligned(d.pwfx as *mut Gsm610WaveFormat, gsm);
                }
                _ => return MMSYSERR_INVALPARAM,
            }
        }
        _ => return MMSYSERR_NOTSUPPORTED,
    }
    d.fdw_support = ACMDRIVERDETAILS_SUPPORTF_CODEC;
    d.sz_format = [0u16; ACMFORMATDETAILS_FORMAT_CHARS];
    ptr::write_unaligned(pafd, d);
    MMSYSERR_NOERROR
}

unsafe fn format_suggest(padfs: *mut AcmDrvFormatSuggest) -> MMRESULT {
    if padfs.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let adfs = ptr::read_unaligned(padfs);
    if adfs.pwfx_src.is_null()
        || adfs.pwfx_dst.is_null()
        || adfs.cbwfx_src < PCM_WFX_SIZE
        || adfs.cbwfx_dst < PCM_WFX_SIZE
    {
        return ACMERR_NOTPOSSIBLE;
    }
    if !validate_format(adfs.pwfx_src, Some(adfs.cbwfx_src)) {
        return ACMERR_NOTPOSSIBLE;
    }
    let src = read_wfx_bounded(adfs.pwfx_src, adfs.cbwfx_src).unwrap();
    let dst_cur = read_wfx_bounded(adfs.pwfx_dst, adfs.cbwfx_dst).unwrap_or_default();

    let dst_ch = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_NCHANNELS) != 0 {
        dst_cur.n_channels
    } else {
        src.n_channels
    };
    let dst_rate = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_NSAMPLESPERSEC) != 0 {
        dst_cur.n_samples_per_sec
    } else {
        src.n_samples_per_sec
    };
    let dst_tag = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) != 0 {
        dst_cur.w_format_tag
    } else if src.w_format_tag == WAVE_FORMAT_PCM {
        WAVE_FORMAT_GSM610
    } else {
        WAVE_FORMAT_PCM
    };
    let dst_bits = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_WBITSPERSAMPLE) != 0 {
        dst_cur.w_bits_per_sample
    } else if dst_tag == WAVE_FORMAT_PCM {
        16
    } else {
        0
    };

    if dst_ch != 1 || dst_rate != src.n_samples_per_sec || dst_tag == src.w_format_tag {
        return ACMERR_NOTPOSSIBLE;
    }

    match dst_tag {
        WAVE_FORMAT_PCM => {
            if dst_bits != 16 {
                return ACMERR_NOTPOSSIBLE;
            }
            let pcm = PcmWaveFormatPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: dst_rate,
                n_avg_bytes_per_sec: dst_rate.saturating_mul(2),
                n_block_align: 2,
                w_bits_per_sample: 16,
            };
            ptr::write_unaligned(adfs.pwfx_dst as *mut PcmWaveFormatPacked, pcm);
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_GSM610 => {
            if adfs.cbwfx_dst < GSM610_WFX_SIZE || dst_bits != 0 {
                return ACMERR_NOTPOSSIBLE;
            }
            let gsm = Gsm610WaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_GSM610,
                    n_channels: 1,
                    n_samples_per_sec: dst_rate,
                    n_avg_bytes_per_sec: (dst_rate as u64 * 65 / 320) as u32,
                    n_block_align: 65,
                    w_bits_per_sample: 0,
                    cb_size: 2,
                },
                w_samples_per_block: 320,
            };
            ptr::write_unaligned(adfs.pwfx_dst as *mut Gsm610WaveFormat, gsm);
            MMSYSERR_NOERROR
        }
        _ => ACMERR_NOTPOSSIBLE,
    }
}

unsafe fn stream_open(adsi: *mut AcmDrvStreamInstance) -> MMRESULT {
    if adsi.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut inst = ptr::read_unaligned(adsi);
    if (inst.fdw_open & ACM_STREAMOPENF_ASYNC) != 0 {
        return ACMERR_NOTPOSSIBLE;
    }
    let Some(src) = read_wfx_safe(inst.pwfx_src) else {
        return MMSYSERR_INVALPARAM;
    };
    let Some(dst) = read_wfx_safe(inst.pwfx_dst) else {
        return MMSYSERR_INVALPARAM;
    };
    if src.w_format_tag != WAVE_FORMAT_GSM610 && dst.w_format_tag != WAVE_FORMAT_GSM610 {
        return MMSYSERR_NOTSUPPORTED;
    }
    if src.w_format_tag == dst.w_format_tag {
        return MMSYSERR_NOTSUPPORTED;
    }
    if !validate_format(inst.pwfx_src, None) || !validate_format(inst.pwfx_dst, None) {
        return MMSYSERR_NOTSUPPORTED;
    }
    if src.n_samples_per_sec != dst.n_samples_per_sec {
        return MMSYSERR_NOTSUPPORTED;
    }
    if (inst.fdw_open & ACM_STREAMOPENF_QUERY) != 0 {
        return MMSYSERR_NOERROR;
    }
    let state = Box::new(GsmCodecState::new());
    inst.dw_driver = Box::into_raw(state) as DWORD_PTR;
    ptr::write_unaligned(adsi, inst);
    MMSYSERR_NOERROR
}

unsafe fn stream_close(adsi: *mut AcmDrvStreamInstance) -> MMRESULT {
    if adsi.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut inst = ptr::read_unaligned(adsi);
    if inst.dw_driver != 0 {
        drop(Box::from_raw(inst.dw_driver as *mut GsmCodecState));
        inst.dw_driver = 0;
        ptr::write_unaligned(adsi, inst);
    }
    MMSYSERR_NOERROR
}

unsafe fn stream_size(
    adsi: *const AcmDrvStreamInstance,
    adss: *mut AcmDrvStreamSize,
) -> MMRESULT {
    if adsi.is_null() || adss.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let inst = ptr::read_unaligned(adsi);
    let mut ss = ptr::read_unaligned(adss);
    let Some(src) = read_wfx_safe(inst.pwfx_src) else {
        return MMSYSERR_INVALPARAM;
    };
    let Some(dst) = read_wfx_safe(inst.pwfx_dst) else {
        return MMSYSERR_INVALPARAM;
    };

    match ss.fdw_size & ACM_STREAMSIZEF_QUERYMASK {
        ACM_STREAMSIZEF_DESTINATION => {
            if src.w_format_tag == WAVE_FORMAT_PCM && dst.w_format_tag == WAVE_FORMAT_GSM610 {
                ss.cb_src_length = ((ss.cb_dst_length as u64 / 65) * 640).min(u32::MAX as u64) as u32;
            } else if src.w_format_tag == WAVE_FORMAT_GSM610 && dst.w_format_tag == WAVE_FORMAT_PCM {
                ss.cb_src_length = ((ss.cb_dst_length as u64 / 640) * 65).min(u32::MAX as u64) as u32;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        ACM_STREAMSIZEF_SOURCE => {
            if src.w_format_tag == WAVE_FORMAT_PCM && dst.w_format_tag == WAVE_FORMAT_GSM610 {
                ss.cb_dst_length =
                    (((ss.cb_src_length as u64 + 639) / 640) * 65).min(u32::MAX as u64) as u32;
            } else if src.w_format_tag == WAVE_FORMAT_GSM610 && dst.w_format_tag == WAVE_FORMAT_PCM {
                ss.cb_dst_length = ((ss.cb_src_length as u64 / 65) * 640).min(u32::MAX as u64) as u32;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        _ => return MMSYSERR_NOTSUPPORTED,
    }
    ptr::write_unaligned(adss, ss);
    MMSYSERR_NOERROR
}

unsafe fn stream_convert(
    adsi: *const AcmDrvStreamInstance,
    adsh: *mut AcmStreamHeader,
) -> MMRESULT {
    if adsi.is_null() || adsh.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let inst = ptr::read_unaligned(adsi);
    if inst.dw_driver == 0 {
        return MMSYSERR_INVALHANDLE;
    }
    let state = &mut *(inst.dw_driver as *mut GsmCodecState);
    let Some(src_wfx) = read_wfx_safe(inst.pwfx_src) else {
        return MMSYSERR_INVALPARAM;
    };
    let mut hdr = ptr::read_unaligned(adsh);
    hdr.cb_src_length_used = 0;
    hdr.cb_dst_length_used = 0;

    if (hdr.fdw_convert & ACM_STREAMCONVERTF_START) != 0 {
        state.reset();
    }

    let src_len = hdr.cb_src_length as usize;
    let dst_len = hdr.cb_dst_length as usize;
    if src_len == 0 {
        ptr::write_unaligned(adsh, hdr);
        return MMSYSERR_NOERROR;
    }
    if hdr.pb_src.is_null() || hdr.pb_dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }

    let mut nsrc = 0usize;
    let mut ndst = 0usize;

    if src_wfx.w_format_tag == WAVE_FORMAT_GSM610 {
        let req_dst = (src_len / GSM_BLOCK_BYTES) * GSM_PCM_BLOCK_BYTES;
        if req_dst > dst_len {
            ptr::write_unaligned(adsh, hdr);
            return ACMERR_NOTPOSSIBLE;
        }
        while nsrc + GSM_BLOCK_BYTES <= src_len {
            let mut in_blk = [0u8; GSM_BLOCK_BYTES];
            ptr::copy_nonoverlapping(hdr.pb_src.add(nsrc), in_blk.as_mut_ptr(), GSM_BLOCK_BYTES);
            let mut out_blk = [0u8; GSM_PCM_BLOCK_BYTES];
            state.decode_wav49(&in_blk, &mut out_blk);
            ptr::copy_nonoverlapping(out_blk.as_ptr(), hdr.pb_dst.add(ndst), GSM_PCM_BLOCK_BYTES);
            nsrc += GSM_BLOCK_BYTES;
            ndst += GSM_PCM_BLOCK_BYTES;
        }
    } else {
        let req_dst = ((src_len + GSM_PCM_BLOCK_BYTES - 1) / GSM_PCM_BLOCK_BYTES) * GSM_BLOCK_BYTES;
        if req_dst > dst_len {
            ptr::write_unaligned(adsh, hdr);
            return ACMERR_NOTPOSSIBLE;
        }
        while nsrc + GSM_PCM_BLOCK_BYTES <= src_len {
            let mut in_blk = [0u8; GSM_PCM_BLOCK_BYTES];
            ptr::copy_nonoverlapping(hdr.pb_src.add(nsrc), in_blk.as_mut_ptr(), GSM_PCM_BLOCK_BYTES);
            let mut out_blk = [0u8; GSM_BLOCK_BYTES];
            state.encode_wav49(&in_blk, &mut out_blk);
            ptr::copy_nonoverlapping(out_blk.as_ptr(), hdr.pb_dst.add(ndst), GSM_BLOCK_BYTES);
            nsrc += GSM_PCM_BLOCK_BYTES;
            ndst += GSM_BLOCK_BYTES;
        }
        // Pad partial tail block with silence when BLOCKALIGN is not set (matches Wine msgsm32.c)
        if (hdr.fdw_convert & ACM_STREAMCONVERTF_BLOCKALIGN) == 0 && nsrc < src_len {
            let rem = src_len - nsrc;
            let mut in_blk = [0u8; GSM_PCM_BLOCK_BYTES];
            ptr::copy_nonoverlapping(hdr.pb_src.add(nsrc), in_blk.as_mut_ptr(), rem);
            let mut out_blk = [0u8; GSM_BLOCK_BYTES];
            state.encode_wav49(&in_blk, &mut out_blk);
            ptr::copy_nonoverlapping(out_blk.as_ptr(), hdr.pb_dst.add(ndst), GSM_BLOCK_BYTES);
            nsrc = src_len;
            ndst += GSM_BLOCK_BYTES;
        }
    }

    hdr.cb_src_length_used = nsrc as u32;
    hdr.cb_dst_length_used = ndst as u32;
    ptr::write_unaligned(adsh, hdr);
    MMSYSERR_NOERROR
}

/// Exported ACM driver entry point (`msgsm32.acm!DriverProc`).
pub unsafe extern "win64" fn DriverProc(
    _dw_dev_id: DWORD_PTR,
    _h_driv: HANDLE,
    w_msg: UINT,
    l_param1: LONG_PTR,
    l_param2: LONG_PTR,
) -> LONG_PTR {
    if let Some(res) = dispatch_common_drv_msg(w_msg) {
        return res;
    }
    match w_msg {
        ACMDM_DRIVER_DETAILS => fill_driver_details_w(
            l_param1 as *mut AcmDriverDetailsW,
            MM_MICROSOFT,
            MM_MSFT_ACM_GSM610,
            0x0332_0000,
            0x0400_0000,
            2,
            "Microsoft GSM 6.10",
            "Microsoft GSM 6.10 Audio CODEC",
        ) as LONG_PTR,
        ACMDM_FORMATTAG_DETAILS => {
            format_tag_details(l_param1 as *mut AcmFormatTagDetailsW, l_param2 as DWORD) as LONG_PTR
        }
        ACMDM_FORMAT_DETAILS => {
            format_details(l_param1 as *mut AcmFormatDetailsW, l_param2 as DWORD) as LONG_PTR
        }
        ACMDM_FORMAT_SUGGEST => {
            format_suggest(l_param1 as *mut AcmDrvFormatSuggest) as LONG_PTR
        }
        ACMDM_STREAM_OPEN => stream_open(l_param1 as *mut AcmDrvStreamInstance) as LONG_PTR,
        ACMDM_STREAM_CLOSE => stream_close(l_param1 as *mut AcmDrvStreamInstance) as LONG_PTR,
        ACMDM_STREAM_SIZE => stream_size(
            l_param1 as *const AcmDrvStreamInstance,
            l_param2 as *mut AcmDrvStreamSize,
        ) as LONG_PTR,
        ACMDM_STREAM_CONVERT => stream_convert(
            l_param1 as *const AcmDrvStreamInstance,
            l_param2 as *mut AcmStreamHeader,
        ) as LONG_PTR,
        _ => def_driver_proc(w_msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_tags_and_suggest() {
        unsafe {
            let mut det: AcmDriverDetailsW = std::mem::zeroed();
            det.cb_struct = std::mem::size_of::<AcmDriverDetailsW>() as u32;
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_DRIVER_DETAILS, (&mut det as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ det.w_pid }, MM_MSFT_ACM_GSM610);

            let mut gsm_wfx: Gsm610WaveFormat = std::mem::zeroed();
            let mut afd: AcmFormatDetailsW = std::mem::zeroed();
            afd.cb_struct = std::mem::size_of::<AcmFormatDetailsW>() as u32;
            afd.dw_format_tag = WAVE_FORMAT_GSM610 as u32;
            afd.dw_format_index = 0; // 8000 Hz
            afd.pwfx = &mut gsm_wfx.wfx;
            afd.cbwfx = GSM610_WFX_SIZE;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_FORMAT_DETAILS,
                    (&mut afd as *mut _) as LONG_PTR,
                    ACM_FORMATDETAILSF_INDEX as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ gsm_wfx.wfx.n_block_align }, 65);
            assert_eq!({ gsm_wfx.w_samples_per_block }, 320);

            let mut pcm_wfx: WaveFormatExPacked = std::mem::zeroed();
            let mut suggest = AcmDrvFormatSuggest {
                cb_struct: std::mem::size_of::<AcmDrvFormatSuggest>() as u32,
                fdw_suggest: 0,
                pwfx_src: &mut gsm_wfx.wfx,
                cbwfx_src: GSM610_WFX_SIZE,
                pwfx_dst: &mut pcm_wfx,
                cbwfx_dst: PCM_WFX_SIZE,
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_FORMAT_SUGGEST, (&mut suggest as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ pcm_wfx.w_format_tag }, WAVE_FORMAT_PCM);
            assert_eq!({ pcm_wfx.n_samples_per_sec }, 8000);
            assert_eq!({ pcm_wfx.w_bits_per_sample }, 16);
        }
    }

    #[test]
    fn wav49_encode_decode_roundtrip() {
        unsafe {
            let mut pcm_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: 8000,
                n_avg_bytes_per_sec: 16000,
                n_block_align: 2,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            let mut gsm_wfx = Gsm610WaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_GSM610,
                    n_channels: 1,
                    n_samples_per_sec: 8000,
                    n_avg_bytes_per_sec: 1625,
                    n_block_align: 65,
                    w_bits_per_sample: 0,
                    cb_size: 2,
                },
                w_samples_per_block: 320,
            };

            // 640-byte (320 samples) sine tone at 400 Hz
            let mut src_pcm = vec![0u8; GSM_PCM_BLOCK_BYTES];
            for i in 0..GSM_SAMPLES_PER_BLOCK {
                let phase = 2.0 * std::f64::consts::PI * 400.0 * (i as f64) / 8000.0;
                let s = (phase.sin() * 12000.0) as i16;
                src_pcm[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
            }

            // Encode PCM -> GSM 6.10 WAV49
            let mut enc = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut pcm_wfx,
                pwfx_dst: &mut gsm_wfx.wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut enc as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            let mut ss = AcmDrvStreamSize {
                cb_struct: std::mem::size_of::<AcmDrvStreamSize>() as u32,
                fdw_size: ACM_STREAMSIZEF_SOURCE,
                cb_src_length: GSM_PCM_BLOCK_BYTES as u32,
                cb_dst_length: 0,
            };
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_SIZE,
                    (&enc as *const _) as LONG_PTR,
                    (&mut ss as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!(ss.cb_dst_length as usize, GSM_BLOCK_BYTES);

            let mut encoded = vec![0u8; GSM_BLOCK_BYTES];
            let mut ehdr: AcmStreamHeader = std::mem::zeroed();
            ehdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            ehdr.pb_src = src_pcm.as_mut_ptr();
            ehdr.cb_src_length = src_pcm.len() as u32;
            ehdr.pb_dst = encoded.as_mut_ptr();
            ehdr.cb_dst_length = encoded.len() as u32;
            ehdr.fdw_convert = ACM_STREAMCONVERTF_START;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&enc as *const _) as LONG_PTR,
                    (&mut ehdr as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ ehdr.cb_src_length_used } as usize, GSM_PCM_BLOCK_BYTES);
            assert_eq!({ ehdr.cb_dst_length_used } as usize, GSM_BLOCK_BYTES);
            assert!(encoded.iter().any(|&b| b != 0));
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut enc as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // Decode GSM 6.10 WAV49 -> PCM
            let mut dec = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut gsm_wfx.wfx,
                pwfx_dst: &mut pcm_wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut dec as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            let mut decoded = vec![0u8; GSM_PCM_BLOCK_BYTES];
            let mut dhdr: AcmStreamHeader = std::mem::zeroed();
            dhdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            dhdr.pb_src = encoded.as_mut_ptr();
            dhdr.cb_src_length = encoded.len() as u32;
            dhdr.pb_dst = decoded.as_mut_ptr();
            dhdr.cb_dst_length = decoded.len() as u32;
            dhdr.fdw_convert = ACM_STREAMCONVERTF_START;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&dec as *const _) as LONG_PTR,
                    (&mut dhdr as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ dhdr.cb_src_length_used } as usize, GSM_BLOCK_BYTES);
            assert_eq!({ dhdr.cb_dst_length_used } as usize, GSM_PCM_BLOCK_BYTES);

            // Decoded signal must contain significant non-zero energy
            let energy: i64 = (0..GSM_SAMPLES_PER_BLOCK)
                .map(|i| {
                    let s = i16::from_le_bytes([decoded[i * 2], decoded[i * 2 + 1]]) as i64;
                    s * s
                })
                .sum();
            assert!(energy > 1_000_000, "decoded energy too low: {energy}");

            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut dec as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
        }
    }
}
