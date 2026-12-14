//! Retail Windows 10/11 x64 `mscms.dll` PostScript Level 2 soft-proof CRD
//! export (`mscms::colors187`):
//! - `InternalGetPS2PreviewCRD` (`ord #62`)
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against three retail Microsoft x64 `mscms.dll` binaries (no execution):
//! - Windows 10 `10.0.17763.1075` (SHA-256
//!   `d0ffcbf8f52aa32b140462ae97d426c1d576d019a546b93583d157c7a84989fe`,
//!   `mscms.pdb` `0D367B5E368A5954EDA6A4F57B1C9F681`):
//!   `InternalGetPS2PreviewCRD` ord `#62`, export RVA `0x26cf0..0x26d26` forwarding
//!   to `InternalGetPS2PreviewCRD2` (ord `#201`, RVA `0x26d30`).
//! - Windows 10 `10.0.19041.264` (SHA-256
//!   `72b1ee45b39de4927157d3ffcf0b943db43667bf911a7aea1598b7fcf7a898d5`,
//!   `mscms.pdb` `7F91B2DB8F87B5CB0B6134667F9475301`):
//!   `InternalGetPS2PreviewCRD` ord `#62`, export RVA `0x28f50..0x28f86` forwarding
//!   to `InternalGetPS2PreviewCRD2` (ord `#201`, RVA `0x28f90`).
//! - Windows 11 `10.0.26100.712` (SHA-256
//!   `3793e6240a299b54c724304fb0abd07f738ce206b5ee811810492873940075e7`,
//!   `mscms.pdb` `BBEBEA8CC6F387F0B6166F53AF84DDDA1`):
//!   `InternalGetPS2PreviewCRD` ord `#62`, export RVA `0x35f20..0x35f56` forwarding
//!   to `InternalGetPS2PreviewCRD2` (ord `#201`, RVA `0x35f60..0x36960`).
//!
//! # Verified x64 ABI & semantics (identical across all three builds)
//! - Signature:
//!   `BOOL WINAPI InternalGetPS2PreviewCRD(const BYTE *lpOutputProfile, const BYTE *lpTargetProfile, DWORD dwIntent, BYTE *lpBuffer, DWORD *lpcbSize, BOOL *lpbBinary)`
//!   (`rcx`, `rdx`, `r8d`, `r9`, `[rsp+0x28]`, `[rsp+0x30]` -> `eax`).
//! - Forwards to `InternalGetPS2PreviewCRD2(lpOutputProfile, -1, lpTargetProfile, -1, dwIntent, lpBuffer, lpcbSize, lpbBinary)`.
//! - Validates both raw big-endian ICC profile memory buffers (`>= 132` bytes, `'acsp'`
//!   signature, bounded header and tag table), intent `0..=3` (`Perceptual`,
//!   `RelativeColorimetric`, `Saturation`, `AbsoluteColorimetric`), and output pointers.
//! - Composes the soft-proof 3D `/RenderTable` lattice (`N = max(16, g1, g2)` bounded)
//!   by routing each normalized PCS grid point through:
//!   `PCS -> lpTargetProfile (B2A/CRD) -> lpTargetProfile (A2B/CSA) -> lpOutputProfile (B2A/CRD)`
//!   so out-of-gamut colors and device responses of `lpTargetProfile` are simulated on
//!   `lpOutputProfile`, emitting a valid PostScript Level 2 Color Rendering Dictionary
//!   (`/ColorRenderingType 1`, `/RenderingIntent`, `/WhitePoint`, `/RangePQR`,
//!   `/TransformPQR`, `/RangeLMN`, `/MatrixABC`, `/RangeABC`, `/EncodeABC`,
//!   `/RenderTable [N N N [...] m T_0 ... T_{m-1}]`).
//! - Emits ASCII hex `<...>` slices (240-byte line wraps) when `*lpbBinary == FALSE` and
//!   PostScript Level 2 binary string tokens (`0x8F len_hi len_lo <raw bytes>`,
//!   `WriteStringToken` RVA `0x38fb4`) when `*lpbBinary != FALSE`.
//!
//! # Documented audited omission
//! - `InternalRefreshCalibration` (`ord #63`, RVAs `0x8e20` / `0x9840` / `0x1e440`,
//!   `HRESULT WINAPI InternalRefreshCalibration(LPCWSTR pwszMonitorName, BOOL bIgnoreCalibrationState)`):
//!   pushes monitor calibration LUTs (`vcgt`/`MHC2`/WCS CDM) to the OS display calibration
//!   LUT (`ModernColorSetGDILut` / `ApplyCalibrationCurvesThroughGDI`). Without shared
//!   `gdi32.rs` per-display calibration LUT wiring, `gdi32::GetDeviceGammaRamp` only
//!   consults per-HDC `dc.gamma_ramp` (discarded on `DeleteDC`) or KMT exclusive-owner
//!   `kmt::gamma_for_dc` (which requires exclusive VidPnSource ownership and would block
//!   DXGI/KMT), and Wine 12 `mscms.dll` exports no applied-calibration getter. Omitted
//!   rather than writing to unconsumed state or mutating host display hardware.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::matrix::IccTags;
use super::*;
use crate::misc::gdi32::guest_buffer;
use crate::user32::guest::valid;
use std::fmt::Write as _;

const INTENTS: [&str; 4] = [
    "/Perceptual",
    "/RelativeColorimetric",
    "/Saturation",
    "/AbsoluteColorimetric",
];
const INTENT_ABSOLUTE: usize = 3;

const MAX_ICC_BYTES: usize = 64 * 1024 * 1024;
const MAX_CLUT_SAMPLES: usize = 4 * 1024 * 1024;
const MIN_PREVIEW_GRID: usize = 16;
const MAX_PREVIEW_GRID: usize = 33;

const XYZ_SCALE: f64 = 65535.0 / 32768.0;
const IDENTITY_MAT: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

const TAG_A2B0: u32 = u32::from_be_bytes(*b"A2B0");
const TAG_B2A0: u32 = u32::from_be_bytes(*b"B2A0");

const CLAMP_PROC: &str = "{ dup 0 lt { pop 0 } if dup 1 gt { pop 1 } if } bind";

#[inline]
fn fail_bool(code: u32) -> BOOL {
    set_last_error(code);
    FALSE
}

/// Safely snapshots a raw big-endian ICC memory profile from guest memory into an
/// owned buffer so parsing and CLUT evaluation are immune to concurrent mutation
/// and unaligned guest pointers.
unsafe fn read_raw_icc_snapshot(ptr: *const u8) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !valid(ptr as usize, 132, false) {
        return Err(ERROR_INVALID_PROFILE);
    }
    let mut prefix = [0u8; 132];
    std::ptr::copy_nonoverlapping(ptr, prefix.as_mut_ptr(), 132);

    let declared_len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
    let sig = u32::from_be_bytes([prefix[36], prefix[37], prefix[38], prefix[39]]);
    let tag_count =
        u32::from_be_bytes([prefix[128], prefix[129], prefix[130], prefix[131]]) as usize;
    let Some(table_end) = tag_count
        .checked_mul(12)
        .and_then(|n| 132usize.checked_add(n))
    else {
        return Err(ERROR_INVALID_PROFILE);
    };
    if sig != ICC_SIGNATURE
        || declared_len < 132
        || declared_len > MAX_ICC_BYTES
        || table_end > declared_len
        || !valid(ptr as usize, declared_len, false)
    {
        return Err(ERROR_INVALID_PROFILE);
    }

    let mut copy = vec![0u8; declared_len];
    std::ptr::copy_nonoverlapping(ptr, copy.as_mut_ptr(), declared_len);
    if !is_valid_icc_profile(&copy) {
        return Err(ERROR_INVALID_PROFILE);
    }
    Ok(copy)
}

fn channel_count(space: u32) -> Option<usize> {
    match space {
        SPACE_GRAY => Some(1),
        SPACE_RGB => Some(3),
        SPACE_CMYK => Some(4),
        _ => None,
    }
}

fn media_white(tags: &IccTags<'_>, intent: usize) -> Result<[f64; 3], u32> {
    if intent != INTENT_ABSOLUTE {
        return Ok(D50_WHITE);
    }
    let [x, y, z] = tags.xyz(TAG_WTPT).ok_or(ERROR_INVALID_PROFILE)?;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() || x <= 0.0 || y <= 0.0 || z <= 0.0 {
        return Err(ERROR_INVALID_PROFILE);
    }
    Ok([x / y, 1.0, z / y])
}

#[derive(Clone, Debug)]
struct IccLut<'a> {
    is_v4: bool,
    in_ch: usize,
    out_ch: usize,
    pcs: u32,
    legacy_lab: bool,
    matrix: [[f64; 3]; 3],
    bias: [f64; 3],
    has_matrix: bool,
    a_curves: Vec<ToneCurve>,
    m_curves: Vec<ToneCurve>,
    b_curves: Vec<ToneCurve>,
    grid: Vec<usize>,
    stride: usize,
    lattice: &'a [u8],
}

fn parse_1d_tables(data: &[u8], entries: usize, stride: usize) -> Result<Vec<ToneCurve>, u32> {
    let mut curves = Vec::new();
    for channel in data.chunks_exact(entries * stride) {
        let mut samples = Vec::with_capacity(entries);
        for bytes in channel.chunks_exact(stride) {
            let v = if stride == 1 {
                u16::from(bytes[0]) * 257
            } else {
                u16::from_be_bytes([bytes[0], bytes[1]])
            };
            samples.push(f64::from(v) / 65535.0);
        }
        curves.push(ToneCurve::Lut(samples));
    }
    Ok(curves)
}

fn parse_v4_curves(mut block: &[u8], count: usize) -> Result<Vec<ToneCurve>, u32> {
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        let (curve, bytes) = IccTags::curve_element(block).ok_or(ERROR_INVALID_PROFILE)?;
        result.push(curve);
        if i + 1 != count {
            let next = (bytes + 3) & !3;
            if block
                .get(bytes..next)
                .is_none_or(|pad| pad.iter().any(|&b| b != 0))
            {
                return Err(ERROR_INVALID_PROFILE);
            }
            block = &block[next..];
        }
    }
    Ok(result)
}

impl<'a> IccLut<'a> {
    fn parse(
        data: &'a [u8],
        in_ch: usize,
        out_ch: usize,
        is_b2a: bool,
        pcs: u32,
    ) -> Result<Self, u32> {
        match data.get(..4) {
            Some(b"mAB " | b"mBA ") => Self::parse_v4(data, in_ch, out_ch, is_b2a, pcs),
            Some(b"mft1") => Self::parse_legacy(data, in_ch, out_ch, is_b2a, pcs, 1),
            Some(b"mft2") => Self::parse_legacy(data, in_ch, out_ch, is_b2a, pcs, 2),
            _ => Err(ERROR_NOT_SUPPORTED),
        }
    }

    fn parse_legacy(
        data: &'a [u8],
        in_ch: usize,
        out_ch: usize,
        is_b2a: bool,
        pcs: u32,
        stride: usize,
    ) -> Result<Self, u32> {
        let (header, in_count, out_count) = if stride == 1 {
            (48usize, 256usize, 256usize)
        } else {
            (
                52usize,
                read_be_u16(data, 48).ok_or(ERROR_INVALID_PROFILE)? as usize,
                read_be_u16(data, 50).ok_or(ERROR_INVALID_PROFILE)? as usize,
            )
        };
        if data.len() < header
            || data[4..8] != [0; 4]
            || data[11] != 0
            || data[8] as usize != in_ch
            || data[9] as usize != out_ch
            || !(2..=4096).contains(&in_count)
            || !(2..=4096).contains(&out_count)
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let grid = data[10] as usize;
        if grid < 2 {
            return Err(ERROR_INVALID_PROFILE);
        }
        let mut matrix = [[0.0; 3]; 3];
        for (i, v) in matrix.iter_mut().flatten().enumerate() {
            *v = f64::from(read_be_i32(data, 12 + i * 4).ok_or(ERROR_INVALID_PROFILE)?) / 65536.0;
        }
        let input_is_xyz = is_b2a && pcs == SPACE_XYZ;
        if !input_is_xyz && matrix != IDENTITY_MAT {
            return Err(ERROR_INVALID_PROFILE);
        }
        let samples = grid
            .checked_pow(in_ch as u32)
            .and_then(|n| n.checked_mul(out_ch))
            .ok_or(ERROR_INVALID_PROFILE)?;
        if samples > MAX_CLUT_SAMPLES {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let clut_bytes = samples.checked_mul(stride).ok_or(ERROR_INVALID_PROFILE)?;
        let in_bytes = in_ch
            .checked_mul(in_count)
            .and_then(|n| n.checked_mul(stride))
            .ok_or(ERROR_INVALID_PROFILE)?;
        let out_bytes = out_ch
            .checked_mul(out_count)
            .and_then(|n| n.checked_mul(stride))
            .ok_or(ERROR_INVALID_PROFILE)?;
        let lattice_start = header.checked_add(in_bytes).ok_or(ERROR_INVALID_PROFILE)?;
        let lattice_end = lattice_start
            .checked_add(clut_bytes)
            .ok_or(ERROR_INVALID_PROFILE)?;
        let table_end = lattice_end
            .checked_add(out_bytes)
            .ok_or(ERROR_INVALID_PROFILE)?;
        if table_end > data.len() {
            return Err(ERROR_INVALID_PROFILE);
        }

        let in_curves = parse_1d_tables(&data[header..lattice_start], in_count, stride)?;
        let out_curves = parse_1d_tables(&data[lattice_end..table_end], out_count, stride)?;
        let (a_curves, b_curves) = if is_b2a {
            (out_curves, in_curves)
        } else {
            (in_curves, out_curves)
        };

        Ok(Self {
            is_v4: false,
            in_ch,
            out_ch,
            pcs,
            legacy_lab: stride == 2,
            matrix,
            bias: [0.0; 3],
            has_matrix: input_is_xyz && matrix != IDENTITY_MAT,
            a_curves,
            m_curves: Vec::new(),
            b_curves,
            grid: vec![grid; in_ch],
            stride,
            lattice: &data[lattice_start..lattice_end],
        })
    }

    fn parse_v4(
        data: &'a [u8],
        in_ch: usize,
        out_ch: usize,
        is_b2a: bool,
        pcs: u32,
    ) -> Result<Self, u32> {
        if data.len() < 32
            || (data[..4] == *b"mBA ") != is_b2a
            || data[4..8] != [0; 4]
            || data[8..12] != [in_ch as u8, out_ch as u8, 0, 0]
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let mut offsets = [0usize; 5];
        for (i, offset) in offsets.iter_mut().enumerate() {
            *offset = read_be_u32(data, 12 + 4 * i).ok_or(ERROR_INVALID_PROFILE)? as usize;
            if *offset != 0 && (*offset < 32 || *offset % 4 != 0 || *offset >= data.len()) {
                return Err(ERROR_INVALID_PROFILE);
            }
        }
        let [b_off, mat_off, m_off, clut_off, a_off] = offsets;
        if b_off == 0
            || (mat_off == 0) != (m_off == 0)
            || (a_off == 0) != (clut_off == 0)
            || ((in_ch != 3 || out_ch != 3) && clut_off == 0)
            || (clut_off != 0 && [a_off, b_off, m_off, mat_off].contains(&clut_off))
            || (mat_off != 0 && [a_off, b_off, m_off].contains(&mat_off))
        {
            return Err(ERROR_INVALID_PROFILE);
        }
        let block = |start: usize| -> &'a [u8] {
            let end = offsets
                .into_iter()
                .filter(|&o| o > start)
                .min()
                .unwrap_or(data.len());
            &data[start..end]
        };

        let mut matrix = IDENTITY_MAT;
        let mut bias = [0.0; 3];
        let m_curves = if mat_off == 0 {
            Vec::new()
        } else {
            let matrix_data = block(mat_off);
            if matrix_data.len() < 48 {
                return Err(ERROR_INVALID_PROFILE);
            }
            for (i, v) in matrix
                .iter_mut()
                .flatten()
                .chain(bias.iter_mut())
                .enumerate()
            {
                *v = f64::from(read_be_i32(matrix_data, i * 4).ok_or(ERROR_INVALID_PROFILE)?)
                    / 65536.0;
            }
            parse_v4_curves(block(m_off), 3)?
        };
        let b_curves = parse_v4_curves(block(b_off), 3)?;
        let mut grid = Vec::new();
        let mut stride = 1usize;
        let mut lattice: &'a [u8] = &[];
        let a_curves = if clut_off == 0 {
            Vec::new()
        } else {
            let table = block(clut_off);
            if table.len() < 20
                || table[..in_ch].iter().any(|&g| g < 2)
                || table[in_ch..16].iter().any(|&g| g != 0)
                || !matches!(table[16], 1 | 2)
                || table[17..20] != [0; 3]
            {
                return Err(ERROR_INVALID_PROFILE);
            }
            stride = usize::from(table[16]);
            grid.extend(table[..in_ch].iter().map(|&g| usize::from(g)));
            let samples = grid
                .iter()
                .try_fold(out_ch, |acc, &g| acc.checked_mul(g))
                .ok_or(ERROR_INVALID_PROFILE)?;
            if samples > MAX_CLUT_SAMPLES {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let end = samples
                .checked_mul(stride)
                .and_then(|n| n.checked_add(20))
                .ok_or(ERROR_INVALID_PROFILE)?;
            lattice = table.get(20..end).ok_or(ERROR_INVALID_PROFILE)?;
            parse_v4_curves(block(a_off), if is_b2a { out_ch } else { in_ch })?
        };

        Ok(Self {
            is_v4: true,
            in_ch,
            out_ch,
            pcs,
            legacy_lab: false,
            matrix,
            bias,
            has_matrix: mat_off != 0,
            a_curves,
            m_curves,
            b_curves,
            grid,
            stride,
            lattice,
        })
    }

    fn grid_hint(&self) -> usize {
        self.grid.iter().copied().max().unwrap_or(2)
    }

    fn read_clut_sample(&self, flat_index: usize) -> f64 {
        let off = flat_index * self.stride;
        if self.stride == 1 {
            f64::from(self.lattice[off]) / 255.0
        } else {
            f64::from(u16::from_be_bytes([self.lattice[off], self.lattice[off + 1]])) / 65535.0
        }
    }

    /// Multilinear interpolation across 1..=4 input dimensions into `out_ch` channels.
    fn eval_clut(&self, input: &[f64]) -> [f64; 4] {
        let dims = self.grid.len();
        debug_assert!((1..=4).contains(&dims));
        let mut lo = [0usize; 4];
        let mut hi = [0usize; 4];
        let mut frac = [0.0f64; 4];
        let mut strides = [0usize; 4];

        let mut stride_acc = self.out_ch;
        for d in (0..dims).rev() {
            strides[d] = stride_acc;
            stride_acc *= self.grid[d];
            let max_idx = self.grid[d] - 1;
            let pos = input[d].clamp(0.0, 1.0) * (max_idx as f64);
            let i0 = (pos.floor() as usize).min(max_idx);
            let i1 = (i0 + 1).min(max_idx);
            lo[d] = i0;
            hi[d] = i1;
            frac[d] = pos - (i0 as f64);
        }

        let mut out = [0.0f64; 4];
        let corners = 1usize << dims;
        for mask in 0..corners {
            let mut weight = 1.0;
            let mut base = 0usize;
            for d in 0..dims {
                if (mask & (1 << d)) != 0 {
                    weight *= frac[d];
                    base += hi[d] * strides[d];
                } else {
                    weight *= 1.0 - frac[d];
                    base += lo[d] * strides[d];
                }
            }
            if weight == 0.0 {
                continue;
            }
            for (c, slot) in out.iter_mut().take(self.out_ch).enumerate() {
                *slot += weight * self.read_clut_sample(base + c);
            }
        }
        for slot in out.iter_mut().take(self.out_ch) {
            *slot = slot.clamp(0.0, 1.0);
        }
        out
    }

    fn encode_pcs(&self, xyz: [f64; 3]) -> [f64; 3] {
        if self.pcs == SPACE_XYZ {
            [
                (xyz[0] / XYZ_SCALE).clamp(0.0, 1.0),
                (xyz[1] / XYZ_SCALE).clamp(0.0, 1.0),
                (xyz[2] / XYZ_SCALE).clamp(0.0, 1.0),
            ]
        } else {
            let [l, a, b] = xyz_d50_to_lab(xyz);
            if self.legacy_lab {
                [
                    (l * 652.80 / 65535.0).clamp(0.0, 1.0),
                    ((a + 128.0) * 256.0 / 65535.0).clamp(0.0, 1.0),
                    ((b + 128.0) * 256.0 / 65535.0).clamp(0.0, 1.0),
                ]
            } else {
                [
                    (l / 100.0).clamp(0.0, 1.0),
                    ((a + 128.0) / 255.0).clamp(0.0, 1.0),
                    ((b + 128.0) / 255.0).clamp(0.0, 1.0),
                ]
            }
        }
    }

    fn decode_pcs(&self, enc: [f64; 3]) -> [f64; 3] {
        if self.pcs == SPACE_XYZ {
            [enc[0] * XYZ_SCALE, enc[1] * XYZ_SCALE, enc[2] * XYZ_SCALE]
        } else if self.legacy_lab {
            let l = enc[0] * (65535.0 / 652.80);
            let a = enc[1] * (65535.0 / 256.0) - 128.0;
            let b = enc[2] * (65535.0 / 256.0) - 128.0;
            lab_to_xyz_d50([l, a, b])
        } else {
            let l = enc[0] * 100.0;
            let a = enc[1] * 255.0 - 128.0;
            let b = enc[2] * 255.0 - 128.0;
            lab_to_xyz_d50([l, a, b])
        }
    }

    fn eval_b2a(&self, xyz: [f64; 3]) -> [f64; 4] {
        let mut v3 = self.encode_pcs(xyz);
        if !self.is_v4 {
            if self.has_matrix {
                let m = mul_3x3_vec(self.matrix, v3);
                v3 = [m[0].clamp(0.0, 1.0), m[1].clamp(0.0, 1.0), m[2].clamp(0.0, 1.0)];
            }
            for i in 0..3 {
                v3[i] = self.b_curves[i].eval(v3[i]);
            }
            let mut out = self.eval_clut(&v3);
            for (c, slot) in out.iter_mut().take(self.out_ch).enumerate() {
                *slot = self.a_curves[c].eval(*slot).clamp(0.0, 1.0);
            }
            return out;
        }
        // v4 mBA: B curves -> (Matrix + Bias -> M curves) -> (CLUT -> A curves)
        for i in 0..3 {
            v3[i] = self.b_curves[i].eval(v3[i]);
        }
        if self.has_matrix {
            let m = mul_3x3_vec(self.matrix, v3);
            for i in 0..3 {
                v3[i] = self.m_curves[i].eval((m[i] + self.bias[i]).clamp(0.0, 1.0));
            }
        }
        let mut out = if !self.grid.is_empty() {
            let mut lut_out = self.eval_clut(&v3);
            for (c, slot) in lut_out.iter_mut().take(self.out_ch).enumerate() {
                *slot = self.a_curves[c].eval(*slot).clamp(0.0, 1.0);
            }
            lut_out
        } else {
            [v3[0], v3[1], v3[2], 0.0]
        };
        for slot in out.iter_mut().take(self.out_ch) {
            *slot = slot.clamp(0.0, 1.0);
        }
        out
    }

    fn eval_a2b(&self, dev: &[f64]) -> [f64; 3] {
        if !self.is_v4 {
            let mut inp = [0.0f64; 4];
            for c in 0..self.in_ch {
                inp[c] = self.a_curves[c].eval(dev[c]);
            }
            let mid = self.eval_clut(&inp[..self.in_ch]);
            let enc = [
                self.b_curves[0].eval(mid[0]),
                self.b_curves[1].eval(mid[1]),
                self.b_curves[2].eval(mid[2]),
            ];
            return self.decode_pcs(enc);
        }
        // v4 mAB: (A curves -> CLUT) -> (M curves -> Matrix + Bias) -> B curves
        let mut v3 = if !self.grid.is_empty() {
            let mut inp = [0.0f64; 4];
            for c in 0..self.in_ch {
                inp[c] = self.a_curves[c].eval(dev[c]);
            }
            let mid = self.eval_clut(&inp[..self.in_ch]);
            [mid[0], mid[1], mid[2]]
        } else {
            [dev[0], dev[1], dev[2]]
        };
        if self.has_matrix {
            for i in 0..3 {
                v3[i] = self.m_curves[i].eval(v3[i]);
            }
            let m = mul_3x3_vec(self.matrix, v3);
            for i in 0..3 {
                v3[i] = (m[i] + self.bias[i]).clamp(0.0, 1.0);
            }
        }
        for i in 0..3 {
            v3[i] = self.b_curves[i].eval(v3[i]);
        }
        self.decode_pcs(v3)
    }
}

enum PcsToDevice<'a> {
    Lut(IccLut<'a>),
    RgbMatrix(ParsedColorModel),
    GrayTrc(ToneCurve),
}

enum DeviceToPcs<'a> {
    Lut(IccLut<'a>),
    RgbMatrix(ParsedColorModel),
    GrayTrc(ToneCurve),
}

impl<'a> PcsToDevice<'a> {
    fn parse(tags: &IccTags<'a>, intent: usize) -> Result<(Self, usize, usize), u32> {
        let pcs = tags.header.ph_connection_space;
        if !matches!(pcs, SPACE_XYZ | SPACE_LAB) {
            return Err(ERROR_INVALID_PROFILE);
        }
        let channels = channel_count(tags.header.ph_data_color_space).ok_or(ERROR_NOT_SUPPORTED)?;
        let idx = if intent == INTENT_ABSOLUTE { 1 } else { intent } as u32;
        if let Some(raw_lut) = tags.tag(TAG_B2A0 + idx).or_else(|| tags.tag(TAG_B2A0)) {
            let lut = IccLut::parse(raw_lut, 3, channels, true, pcs)?;
            let hint = lut.grid_hint();
            return Ok((Self::Lut(lut), channels, hint));
        }
        if pcs != SPACE_XYZ {
            return Err(ERROR_NOT_SUPPORTED);
        }
        match tags.header.ph_data_color_space {
            SPACE_RGB => {
                let model = tags.rgb().ok_or(ERROR_INVALID_PROFILE)?;
                Ok((Self::RgbMatrix(model), 3, 2))
            }
            SPACE_GRAY => {
                let curve = tags.curve(TAG_KTRC).ok_or(ERROR_INVALID_PROFILE)?;
                Ok((Self::GrayTrc(curve), 1, 2))
            }
            _ => Err(ERROR_NOT_SUPPORTED),
        }
    }

    fn eval(&self, xyz: [f64; 3]) -> [f64; 4] {
        match self {
            Self::Lut(lut) => lut.eval_b2a(xyz),
            Self::RgbMatrix(model) => {
                let [r, g, b] = model.xyz_to_rgb(xyz);
                [r, g, b, 0.0]
            }
            Self::GrayTrc(curve) => [curve.eval_inv(xyz[1].clamp(0.0, 1.0)).clamp(0.0, 1.0), 0.0, 0.0, 0.0],
        }
    }
}

impl<'a> DeviceToPcs<'a> {
    fn parse(tags: &IccTags<'a>, intent: usize) -> Result<(Self, usize), u32> {
        let pcs = tags.header.ph_connection_space;
        if !matches!(pcs, SPACE_XYZ | SPACE_LAB) {
            return Err(ERROR_INVALID_PROFILE);
        }
        let channels = channel_count(tags.header.ph_data_color_space).ok_or(ERROR_NOT_SUPPORTED)?;
        let idx = if intent == INTENT_ABSOLUTE { 1 } else { intent } as u32;
        if let Some(raw_lut) = tags.tag(TAG_A2B0 + idx).or_else(|| tags.tag(TAG_A2B0)) {
            let lut = IccLut::parse(raw_lut, channels, 3, false, pcs)?;
            let hint = lut.grid_hint();
            return Ok((Self::Lut(lut), hint));
        }
        if pcs != SPACE_XYZ {
            return Err(ERROR_NOT_SUPPORTED);
        }
        match tags.header.ph_data_color_space {
            SPACE_RGB => {
                let model = tags.rgb().ok_or(ERROR_INVALID_PROFILE)?;
                Ok((Self::RgbMatrix(model), 2))
            }
            SPACE_GRAY => {
                let curve = tags.curve(TAG_KTRC).ok_or(ERROR_INVALID_PROFILE)?;
                Ok((Self::GrayTrc(curve), 2))
            }
            _ => Err(ERROR_NOT_SUPPORTED),
        }
    }

    fn eval(&self, dev: &[f64]) -> [f64; 3] {
        match self {
            Self::Lut(lut) => lut.eval_a2b(dev),
            Self::RgbMatrix(model) => model.rgb_to_xyz([dev[0], dev[1], dev[2]]),
            Self::GrayTrc(curve) => {
                let y = curve.eval(dev[0]).clamp(0.0, 1.0);
                [D50_WHITE[0] * y, D50_WHITE[1] * y, D50_WHITE[2] * y]
            }
        }
    }
}

fn ps_number(v: f64) -> String {
    let s = format!("{v:.12}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        String::from("0")
    } else {
        trimmed.to_owned()
    }
}

fn ps_array(values: impl IntoIterator<Item = f64>) -> String {
    let parts = values.into_iter().map(ps_number).collect::<Vec<_>>();
    format!("[{}]", parts.join(" "))
}

fn ps_transform_pqr(intent: usize) -> String {
    let mut out = String::from("[");
    for index in 3..6 {
        out.push_str("{ ");
        if intent != INTENT_ABSOLUTE {
            let _ = write!(
                &mut out,
                "2 index {index} get mul 4 index {index} get div "
            );
        }
        out.push_str("5 1 roll pop pop pop pop } bind ");
    }
    out.push(']');
    out
}

/// Composes a PostScript Level 2 soft-proof Color Rendering Dictionary from
/// `output_tags` (proofing/rendering device) and `target_tags` (simulated device).
fn build_preview_crd(
    output_tags: &IccTags<'_>,
    target_tags: &IccTags<'_>,
    intent: usize,
    use_binary: bool,
) -> Result<Vec<u8>, u32> {
    let (out_b2a, out_channels, out_grid) = PcsToDevice::parse(output_tags, intent)?;
    let (tgt_b2a, tgt_channels, tgt_grid_b2a) = PcsToDevice::parse(target_tags, intent)?;
    let (tgt_a2b, tgt_grid_a2b) = DeviceToPcs::parse(target_tags, intent)?;

    let out_white = media_white(output_tags, intent)?;
    let tgt_white = media_white(target_tags, intent)?;

    let grid = out_grid
        .max(tgt_grid_b2a)
        .max(tgt_grid_a2b)
        .clamp(MIN_PREVIEW_GRID, MAX_PREVIEW_GRID);

    let slice_bytes = grid * grid * out_channels;
    if slice_bytes > u16::MAX as usize {
        return Err(ERROR_NOT_SUPPORTED);
    }

    let crd_white = out_white;
    let limits = ps_array(crd_white.into_iter().flat_map(|w| [0.0, w.max(1.0)]));
    let inv_white_mat = ps_array([
        1.0 / crd_white[0],
        0.0,
        0.0,
        0.0,
        1.0 / crd_white[1],
        0.0,
        0.0,
        0.0,
        1.0 / crd_white[2],
    ]);

    let estimated = 1024
        + grid
            * if use_binary {
                slice_bytes + 8
            } else {
                slice_bytes * 2 + (slice_bytes / 120) * 2 + 8
            };
    let mut ps: Vec<u8> = Vec::with_capacity(estimated);

    let mut header = String::with_capacity(768);
    let _ = write!(
        &mut header,
        "\r\n%** CRD Begin \r\n<<\r\n/ColorRenderingType 1 \r\n/RenderingIntent {}\r\n\
         /WhitePoint {}\r\n/RangePQR {limits}\r\n/TransformPQR {}\r\n/RangeLMN {limits}\r\n\
         /MatrixABC {inv_white_mat}\r\n/RangeABC [0 1 0 1 0 1]\r\n\
         /EncodeABC [{CLAMP_PROC} {CLAMP_PROC} {CLAMP_PROC}]\r\n\
         /RenderTable [{grid} {grid} {grid}\r\n[",
        INTENTS[intent],
        ps_array(crd_white),
        ps_transform_pqr(intent),
    );
    ps.extend_from_slice(header.as_bytes());

    let denom = (grid - 1) as f64;
    let hex_digits = b"0123456789ABCDEF";
    let mut slice_buf = vec![0u8; slice_bytes];

    for i in 0..grid {
        let a = (i as f64) / denom;
        let mut pos = 0usize;
        for j in 0..grid {
            let b = (j as f64) / denom;
            for k in 0..grid {
                let c = (k as f64) / denom;
                let xyz_in = [a * crd_white[0], b * crd_white[1], c * crd_white[2]];

                let xyz_for_tgt = if intent == INTENT_ABSOLUTE {
                    [
                        xyz_in[0] * (D50_WHITE[0] / tgt_white[0]),
                        xyz_in[1] * (D50_WHITE[1] / tgt_white[1]),
                        xyz_in[2] * (D50_WHITE[2] / tgt_white[2]),
                    ]
                } else {
                    xyz_in
                };

                let dev2 = tgt_b2a.eval(xyz_for_tgt);
                let xyz_sim_rel = tgt_a2b.eval(&dev2[..tgt_channels]);

                let xyz_for_out = if intent == INTENT_ABSOLUTE {
                    [
                        xyz_sim_rel[0] * (tgt_white[0] / out_white[0]),
                        xyz_sim_rel[1] * (tgt_white[1] / out_white[1]),
                        xyz_sim_rel[2] * (tgt_white[2] / out_white[2]),
                    ]
                } else {
                    xyz_sim_rel
                };

                let dev1 = out_b2a.eval(xyz_for_out);
                for &val in dev1.iter().take(out_channels) {
                    slice_buf[pos] = (val.clamp(0.0, 1.0) * 255.0).round() as u8;
                    pos += 1;
                }
            }
        }

        ps.extend_from_slice(b"\r\n");
        if use_binary {
            // PostScript Level 2 homogeneous binary string token (0x8F, len_hi, len_lo).
            let len16 = slice_bytes as u16;
            ps.push(0x8f);
            ps.push((len16 >> 8) as u8);
            ps.push((len16 & 0xff) as u8);
            ps.extend_from_slice(&slice_buf);
        } else {
            ps.push(b'<');
            let mut line_len = 1usize;
            for &byte in &slice_buf {
                ps.push(hex_digits[(byte >> 4) as usize]);
                ps.push(hex_digits[(byte & 0x0f) as usize]);
                line_len += 2;
                if line_len > 240 {
                    ps.extend_from_slice(b"\r\n");
                    line_len = 0;
                }
            }
            ps.push(b'>');
        }
    }

    ps.extend_from_slice(b"\r\n] ");
    let mut tail = String::with_capacity(256);
    let _ = write!(&mut tail, "{out_channels}");
    for _ in 0..out_channels {
        tail.push(' ');
        tail.push_str(CLAMP_PROC);
    }
    tail.push_str("\r\n]>>\r\n%** CRD End ");
    ps.extend_from_slice(tail.as_bytes());
    Ok(ps)
}

/// Retail `mscms.dll!InternalGetPS2PreviewCRD` (Win10 17763/19041 & Win11 26100 x64 ord `#62`).
///
/// Generates a PostScript Level 2 soft-proofing Color Rendering Dictionary (CRD)
/// that simulates `lp_target_profile` on `lp_output_profile` for `intent` (`0..=3`).
pub unsafe extern "win64" fn InternalGetPS2PreviewCRD(
    lp_output_profile: *const u8,
    lp_target_profile: *const u8,
    intent: u32,
    buffer: *mut u8,
    size: *mut u32,
    binary: *mut BOOL,
) -> BOOL {
    if lp_output_profile.is_null()
        || lp_target_profile.is_null()
        || (intent as usize) >= INTENTS.len()
        || !valid(size as usize, std::mem::size_of::<u32>(), true)
        || !valid(binary as usize, std::mem::size_of::<BOOL>(), true)
    {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }

    let output_bytes = match read_raw_icc_snapshot(lp_output_profile) {
        Ok(b) => b,
        Err(err) => return fail_bool(err),
    };
    let target_bytes = match read_raw_icc_snapshot(lp_target_profile) {
        Ok(b) => b,
        Err(err) => return fail_bool(err),
    };

    let Some(output_tags) = IccTags::parse(&output_bytes) else {
        return fail_bool(ERROR_INVALID_PROFILE);
    };
    let Some(target_tags) = IccTags::parse(&target_bytes) else {
        return fail_bool(ERROR_INVALID_PROFILE);
    };

    let use_binary = binary.read_unaligned() != FALSE;
    let crd = match build_preview_crd(&output_tags, &target_tags, intent as usize, use_binary) {
        Ok(bytes) => bytes,
        Err(err) => return fail_bool(err),
    };

    let Ok(required) = u32::try_from(crd.len()) else {
        return fail_bool(ERROR_INSUFFICIENT_BUFFER);
    };

    if !buffer.is_null() {
        let cap = size.read_unaligned();
        if cap < required {
            size.write_unaligned(required);
            return fail_bool(ERROR_INSUFFICIENT_BUFFER);
        }
        if !guest_buffer(buffer, required as usize, true) {
            return fail_bool(ERROR_INVALID_PARAMETER);
        }
        std::ptr::copy_nonoverlapping(crd.as_ptr(), buffer, crd.len());
    }

    size.write_unaligned(required);
    binary.write_unaligned(if use_binary { TRUE } else { FALSE });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect,
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    fn fixture_profile(space: u32, pcs: u32, tags: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut data = builtin_srgb_icc_bytes()[..128].to_vec();
        data[16..20].copy_from_slice(&space.to_be_bytes());
        data[20..24].copy_from_slice(&pcs.to_be_bytes());
        data.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        data.resize(132 + 12 * tags.len(), 0);
        for (i, (sig, body)) in tags.iter().enumerate() {
            let start = 132 + i * 12;
            let offset = data.len() as u32;
            data[start..start + 4].copy_from_slice(&sig.to_be_bytes());
            data[start + 4..start + 8].copy_from_slice(&offset.to_be_bytes());
            data[start + 8..start + 12].copy_from_slice(&(body.len() as u32).to_be_bytes());
            data.extend_from_slice(body);
            data.resize((data.len() + 3) & !3, 0);
        }
        let total = data.len() as u32;
        data[..4].copy_from_slice(&total.to_be_bytes());
        data
    }

    fn make_gray_profile(gamma: f64, wtpt: [f64; 3]) -> Vec<u8> {
        fixture_profile(
            SPACE_GRAY,
            SPACE_XYZ,
            &[
                (TAG_KTRC, make_gamma_curv_tag(gamma)),
                (TAG_WTPT, make_xyz_tag(wtpt[0], wtpt[1], wtpt[2])),
            ],
        )
    }

    fn make_mft1_constant(in_ch: u8, out_ch: u8, grid: u8, fill: &[u8]) -> Vec<u8> {
        let mut data = b"mft1".to_vec();
        data.resize(48, 0);
        data[8..12].copy_from_slice(&[in_ch, out_ch, grid, 0]);
        for off in [12, 28, 44] {
            data[off..off + 4].copy_from_slice(&65536u32.to_be_bytes());
        }
        let ramp: Vec<u8> = (0..=255u8).collect();
        for _ in 0..in_ch {
            data.extend_from_slice(&ramp);
        }
        let points = (grid as usize).pow(in_ch as u32);
        for _ in 0..points {
            data.extend_from_slice(&fill[..out_ch as usize]);
        }
        for _ in 0..out_ch {
            data.extend_from_slice(&ramp);
        }
        data
    }

    fn make_mft2_identity_lab(in_ch: u8, out_ch: u8, grid: u8) -> Vec<u8> {
        let mut data = b"mft2".to_vec();
        data.resize(52, 0);
        data[8..12].copy_from_slice(&[in_ch, out_ch, grid, 0]);
        for off in [12, 28, 44] {
            data[off..off + 4].copy_from_slice(&65536u32.to_be_bytes());
        }
        data[48..50].copy_from_slice(&2u16.to_be_bytes());
        data[50..52].copy_from_slice(&2u16.to_be_bytes());
        for _ in 0..in_ch {
            data.extend_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        }
        let g = grid as usize;
        let denom = (g - 1) as f64;
        let total_pts = g.pow(in_ch as u32);
        for idx in 0..total_pts {
            let mut rem = idx;
            let mut coords = [0usize; 4];
            for d in (0..in_ch as usize).rev() {
                coords[d] = rem % g;
                rem /= g;
            }
            for c in 0..out_ch as usize {
                let v = if c < in_ch as usize {
                    ((coords[c] as f64 / denom) * 65535.0).round() as u16
                } else {
                    0u16
                };
                data.extend_from_slice(&v.to_be_bytes());
            }
        }
        for _ in 0..out_ch {
            data.extend_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        }
        data
    }

    /// Parses the `/RenderTable [N N N [ ... ] m ...]` section of a generated Preview CRD,
    /// returning `(grid_n, out_channels, slices)` for both ASCII hex and binary `0x8F` modes.
    fn parse_render_table(crd: &[u8], binary: bool) -> (usize, usize, Vec<Vec<u8>>) {
        let marker = b"/RenderTable [";
        let start = crd
            .windows(marker.len())
            .position(|w| w == marker)
            .expect("missing /RenderTable")
            + marker.len();
        let after = &crd[start..];
        let bracket = after.iter().position(|&b| b == b'[').expect("missing slice array");
        let dims: Vec<usize> = std::str::from_utf8(&after[..bracket])
            .unwrap()
            .split_whitespace()
            .map(|tok| tok.parse::<usize>().unwrap())
            .collect();
        assert_eq!(dims.len(), 3);
        assert_eq!(dims[0], dims[1]);
        assert_eq!(dims[1], dims[2]);
        let n = dims[0];

        let mut p = start + bracket + 1;
        let mut slices = Vec::with_capacity(n);
        for _ in 0..n {
            while p < crd.len() && crd[p].is_ascii_whitespace() {
                p += 1;
            }
            if binary {
                assert_eq!(crd[p], 0x8f, "expected PS2 binary string token 0x8F");
                let len = u16::from_be_bytes([crd[p + 1], crd[p + 2]]) as usize;
                p += 3;
                slices.push(crd[p..p + len].to_vec());
                p += len;
            } else {
                assert_eq!(crd[p], b'<', "expected ASCII hex string start '<'");
                p += 1;
                let mut hex = Vec::new();
                while crd[p] != b'>' {
                    if !crd[p].is_ascii_whitespace() {
                        hex.push(crd[p]);
                    }
                    p += 1;
                }
                p += 1;
                assert_eq!(hex.len() % 2, 0);
                let mut bytes = Vec::with_capacity(hex.len() / 2);
                for pair in hex.chunks_exact(2) {
                    let s = std::str::from_utf8(pair).unwrap();
                    bytes.push(u8::from_str_radix(s, 16).unwrap());
                }
                slices.push(bytes);
            }
        }
        while p < crd.len() && crd[p].is_ascii_whitespace() {
            p += 1;
        }
        assert_eq!(crd[p], b']', "expected closing ']' of slice array");
        p += 1;
        while p < crd.len() && crd[p].is_ascii_whitespace() {
            p += 1;
        }
        let end_num = crd[p..]
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap();
        let out_ch = std::str::from_utf8(&crd[p..p + end_num])
            .unwrap()
            .parse::<usize>()
            .unwrap();
        for s in &slices {
            assert_eq!(s.len(), n * n * out_ch);
        }
        (n, out_ch, slices)
    }

    fn lattice_entry(
        slices: &[Vec<u8>],
        n: usize,
        ch: usize,
        i: usize,
        j: usize,
        k: usize,
    ) -> &[u8] {
        let off = (j * n + k) * ch;
        &slices[i][off..off + ch]
    }

    unsafe fn call_preview_unaligned(
        out_prof: &[u8],
        tgt_prof: &[u8],
        intent: u32,
        allow_binary: bool,
    ) -> (Vec<u8>, BOOL) {
        let mut p1_slab = vec![0xA1u8; out_prof.len() + 2];
        p1_slab[1..1 + out_prof.len()].copy_from_slice(out_prof);
        let mut p2_slab = vec![0xB2u8; tgt_prof.len() + 2];
        p2_slab[1..1 + tgt_prof.len()].copy_from_slice(tgt_prof);

        let mut meta = [0xEEu8; 12];
        let sz_ptr = meta.as_mut_ptr().add(1).cast::<u32>();
        let bin_ptr = meta.as_mut_ptr().add(5).cast::<BOOL>();
        sz_ptr.write_unaligned(0);
        bin_ptr.write_unaligned(if allow_binary { 7 } else { FALSE });

        set_last_error(0x1357_2468);
        assert_eq!(
            InternalGetPS2PreviewCRD(
                p1_slab.as_ptr().add(1),
                p2_slab.as_ptr().add(1),
                intent,
                null_mut(),
                sz_ptr,
                bin_ptr,
            ),
            TRUE
        );
        assert_eq!(last_error(), 0x1357_2468);
        let required = sz_ptr.read_unaligned();
        let norm_bin = bin_ptr.read_unaligned();
        assert_eq!(norm_bin, if allow_binary { TRUE } else { FALSE });
        assert!(required > 1024);

        // Short buffer fails cleanly with ERROR_INSUFFICIENT_BUFFER without touching payload.
        let mut out_slab = vec![0xCCu8; required as usize + 2];
        sz_ptr.write_unaligned(required - 1);
        bin_ptr.write_unaligned(if allow_binary { TRUE } else { FALSE });
        assert_eq!(
            InternalGetPS2PreviewCRD(
                p1_slab.as_ptr().add(1),
                p2_slab.as_ptr().add(1),
                intent,
                out_slab.as_mut_ptr().add(1),
                sz_ptr,
                bin_ptr,
            ),
            FALSE
        );
        assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(sz_ptr.read_unaligned(), required);
        assert!(out_slab.iter().all(|&b| b == 0xCC));

        // Exact odd-aligned output buffer succeeds and preserves canaries + LastError.
        set_last_error(0x2468_1357);
        assert_eq!(
            InternalGetPS2PreviewCRD(
                p1_slab.as_ptr().add(1),
                p2_slab.as_ptr().add(1),
                intent,
                out_slab.as_mut_ptr().add(1),
                sz_ptr,
                bin_ptr,
            ),
            TRUE
        );
        assert_eq!(last_error(), 0x2468_1357);
        assert_eq!(sz_ptr.read_unaligned(), required);
        assert_eq!(bin_ptr.read_unaligned(), norm_bin);
        assert_eq!(meta[0], 0xEE);
        assert_eq!(&meta[9..], &[0xEE; 3]);
        assert_eq!(out_slab[0], 0xCC);
        assert_eq!(out_slab[1 + required as usize], 0xCC);
        (out_slab[1..1 + required as usize].to_vec(), norm_bin)
    }

    #[test]
    fn preview_crd_rgb_gamma_ascii_binary_parity_and_unaligned_io() {
        unsafe {
            let srgb = builtin_srgb_icc_bytes();
            let scrgb = builtin_scrgb_icc_bytes();

            let (srgb_ascii, bin_a) = call_preview_unaligned(srgb, srgb, 1, false);
            assert_eq!(bin_a, FALSE);
            let text = std::str::from_utf8(&srgb_ascii).unwrap();
            assert!(text.starts_with("\r\n%** CRD Begin \r\n<<"));
            assert!(text.contains("/ColorRenderingType 1 "));
            assert!(text.contains("/RenderingIntent /RelativeColorimetric"));
            assert!(text.contains("/TransformPQR [{ 2 index 3 get mul"));
            assert!(text.ends_with("\r\n%** CRD End "));

            let (srgb_bin, bin_b) = call_preview_unaligned(srgb, srgb, 1, true);
            assert_eq!(bin_b, TRUE);
            assert!(srgb_bin.len() < srgb_ascii.len());

            let (n_a, ch_a, slices_a) = parse_render_table(&srgb_ascii, false);
            let (n_b, ch_b, slices_b) = parse_render_table(&srgb_bin, true);
            assert_eq!((n_a, ch_a), (16, 3));
            assert_eq!((n_b, ch_b), (16, 3));
            assert_eq!(slices_a, slices_b);

            assert_eq!(lattice_entry(&slices_a, 16, 3, 0, 0, 0), &[0, 0, 0]);
            assert_eq!(lattice_entry(&slices_a, 16, 3, 15, 15, 15), &[255, 255, 255]);
            // Mid-gray (8/15 linear = 0.5333): sRGB OETF -> ~0.758 -> ~193 (0xC1).
            let mid_srgb = lattice_entry(&slices_a, 16, 3, 8, 8, 8);
            assert!((mid_srgb[0] as i32 - 193).abs() <= 2);
            assert_eq!(mid_srgb[0], mid_srgb[1]);
            assert_eq!(mid_srgb[1], mid_srgb[2]);

            // Proofing sRGB on linear scRGB shifts mid-gray to linear 8/15 * 255 = 136 (0x88).
            let (lin_crd, _) = call_preview_unaligned(scrgb, srgb, 1, false);
            let (n_l, ch_l, slices_l) = parse_render_table(&lin_crd, false);
            assert_eq!((n_l, ch_l), (16, 3));
            let mid_lin = lattice_entry(&slices_l, 16, 3, 8, 8, 8);
            assert!((mid_lin[0] as i32 - 136).abs() <= 1);
            assert_ne!(mid_lin, mid_srgb);
        }
    }

    #[test]
    fn preview_crd_asymmetry_gray_cmyk_intents_and_absolute_paper_simulation() {
        unsafe {
            let srgb = builtin_srgb_icc_bytes();
            let gray = make_gray_profile(2.0, D50_WHITE);

            // (output = sRGB, target = Gray): simulates grayscale printer on RGB display (3 ch).
            let (rgb_proof_gray, _) = call_preview_unaligned(srgb, &gray, 0, false);
            let (n1, ch1, sl1) = parse_render_table(&rgb_proof_gray, false);
            assert_eq!((n1, ch1), (16, 3));
            // Pure X with Y=0 collapses to black on grayscale target; pure Y=1 becomes white.
            assert_eq!(lattice_entry(&sl1, 16, 3, 15, 0, 0), &[0, 0, 0]);
            assert_eq!(lattice_entry(&sl1, 16, 3, 0, 15, 0), &[255, 255, 255]);

            // Swapped (output = Gray, target = sRGB): emits 1-channel Gray CRD.
            let (gray_proof_rgb, _) = call_preview_unaligned(&gray, srgb, 0, false);
            let (n2, ch2, sl2) = parse_render_table(&gray_proof_rgb, false);
            assert_eq!((n2, ch2), (16, 1));
            assert_eq!(lattice_entry(&sl2, 16, 1, 0, 0, 0), &[0]);
            assert_eq!(lattice_entry(&sl2, 16, 1, 15, 15, 15), &[255]);

            // CMYK LUT profile with distinct B2A0 (perceptual) vs B2A1 (relative) intents.
            let cmyk = fixture_profile(
                SPACE_CMYK,
                SPACE_XYZ,
                &[
                    (TAG_A2B0, make_mft1_constant(4, 3, 2, &[64, 64, 64])),
                    (TAG_B2A0, make_mft1_constant(3, 4, 2, &[10, 20, 30, 40])),
                    (TAG_B2A0 + 1, make_mft1_constant(3, 4, 2, &[200, 150, 100, 50])),
                ],
            );
            let (cmyk_per, _) = call_preview_unaligned(&cmyk, srgb, 0, true);
            let (nc0, chc0, slc0) = parse_render_table(&cmyk_per, true);
            assert_eq!((nc0, chc0), (16, 4));
            assert_eq!(lattice_entry(&slc0, 16, 4, 8, 8, 8), &[10, 20, 30, 40]);

            let (cmyk_rel, _) = call_preview_unaligned(&cmyk, srgb, 1, true);
            let (_, _, slc1) = parse_render_table(&cmyk_rel, true);
            assert_eq!(lattice_entry(&slc1, 16, 4, 8, 8, 8), &[200, 150, 100, 50]);

            // Lab PCS mft2 profile composed with XYZ sRGB profile.
            let lab_rgb = fixture_profile(
                SPACE_RGB,
                SPACE_LAB,
                &[
                    (TAG_A2B0, make_mft2_identity_lab(3, 3, 3)),
                    (TAG_B2A0, make_mft2_identity_lab(3, 3, 3)),
                ],
            );
            let (lab_crd, _) = call_preview_unaligned(srgb, &lab_rgb, 2, false);
            let lab_text = std::str::from_utf8(&lab_crd).unwrap();
            assert!(lab_text.contains("/RenderingIntent /Saturation"));
            let (nl, chl, _) = parse_render_table(&lab_crd, false);
            assert_eq!((nl, chl), (16, 3));

            // AbsoluteColorimetric (intent 3) simulates a warm paper whitepoint on target.
            let warm_gray = make_gray_profile(1.0, [0.90, 1.0, 0.55]);
            let (abs_crd, _) = call_preview_unaligned(srgb, &warm_gray, 3, false);
            let abs_text = std::str::from_utf8(&abs_crd).unwrap();
            assert!(abs_text.contains("/RenderingIntent /AbsoluteColorimetric"));
            assert!(abs_text.contains("/TransformPQR [{ 5 1 roll"));
            let (_, _, sl_abs) = parse_render_table(&abs_crd, false);
            let white_px = lattice_entry(&sl_abs, 16, 3, 15, 15, 15);
            // Warm paper white reduces blue well below red/green.
            assert!(white_px[0] > 235 && white_px[1] > 235 && white_px[2] < 225);
        }
    }

    #[test]
    fn preview_crd_rejects_invalid_args_corrupt_profiles_and_unwritable_memory() {
        unsafe {
            let srgb = builtin_srgb_icc_bytes();
            let mut sz: u32 = 0x1122_3344;
            let mut bin: BOOL = 0x5566_7788;

            // Null / bad pointers and out-of-range intent.
            assert_eq!(
                InternalGetPS2PreviewCRD(null(), srgb.as_ptr(), 0, null_mut(), &mut sz, &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), null(), 0, null_mut(), &mut sz, &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 4, null_mut(), &mut sz, &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), null_mut(), &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), &mut sz, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!((sz, bin), (0x1122_3344, 0x5566_7788));

            // Corrupt ICC signature in either profile -> ERROR_INVALID_PROFILE.
            let mut bad_sig = srgb.clone();
            bad_sig[36] = b'X';
            assert_eq!(
                InternalGetPS2PreviewCRD(bad_sig.as_ptr(), srgb.as_ptr(), 0, null_mut(), &mut sz, &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), bad_sig.as_ptr(), 0, null_mut(), &mut sz, &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE);
            assert_eq!((sz, bin), (0x1122_3344, 0x5566_7788));

            // Truncated v4 LUT tag rejected with ERROR_INVALID_PROFILE.
            let bad_lut = fixture_profile(
                SPACE_CMYK,
                SPACE_XYZ,
                &[(TAG_B2A0, b"mBA \0\0\0\0".to_vec())],
            );
            assert_eq!(
                InternalGetPS2PreviewCRD(bad_lut.as_ptr(), srgb.as_ptr(), 0, null_mut(), &mut sz, &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE);

            // Undersized 3-byte heap slots for size / binary.
            let tiny = HeapAlloc(GetProcessHeap(), 0, 3) as *mut u8;
            assert!(!tiny.is_null());
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), tiny.cast(), &mut bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), &mut sz, tiny.cast()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(HeapFree(GetProcessHeap(), 0, tiny.cast()), TRUE);

            // Query real size, then test read-only / NOACCESS / straddling pages.
            let mut need = 0u32;
            let mut bin_flag = TRUE;
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), &mut need, &mut bin_flag),
                TRUE
            );
            let span = 0x20000usize;
            let half = 0x10000usize;
            let pages = VirtualAlloc(null_mut(), span, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(pages.add(half).cast(), half, PAGE_READONLY, &mut old_prot), TRUE);

            // Read-only output buffer with sufficient *size fails cleanly.
            let mut cap = need;
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, pages.add(half), &mut cap, &mut bin_flag),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            // Straddling RW -> RO output buffer fails cleanly.
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, pages.add(half - 64), &mut cap, &mut bin_flag),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            // Read-only size / binary pointers fail cleanly.
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), pages.add(half).cast(), &mut bin_flag),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2PreviewCRD(srgb.as_ptr(), srgb.as_ptr(), 0, null_mut(), &mut cap, pages.add(half).cast()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Profile straddling RW -> NOACCESS fails cleanly with ERROR_INVALID_PROFILE.
            assert_eq!(VirtualProtect(pages.add(half).cast(), half, PAGE_NOACCESS, &mut old_prot), TRUE);
            let straddle_prof = pages.add(half - 160);
            std::ptr::copy_nonoverlapping(srgb.as_ptr(), straddle_prof, 160);
            assert_eq!(
                InternalGetPS2PreviewCRD(straddle_prof, srgb.as_ptr(), 0, null_mut(), &mut cap, &mut bin_flag),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE);

            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
