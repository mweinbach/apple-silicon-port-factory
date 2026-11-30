//! DirectML tensor indexing, IEEE-754 float16 / 4-bit packed conversion,
//! complete DirectML 1.x (FL 1.0..6.4) operator descriptor parsing, and
//! CPU tensor execution engine.

use super::abi::*;
use super::{ops_grad, ops_nn, ops_tensor};
use crate::strings::rd;
use crate::types::{E_INVALIDARG, HRESULT};

// ============================================================================
// Tensor Data Types, IEEE-754 f16, Scalar Union, and Strided Indexing
// ============================================================================

pub(super) fn elem_bit_size(dt: u32) -> Option<usize> {
    match dt {
        DML_TENSOR_DATA_TYPE_FLOAT32 | DML_TENSOR_DATA_TYPE_UINT32 | DML_TENSOR_DATA_TYPE_INT32 => Some(32),
        DML_TENSOR_DATA_TYPE_FLOAT16 | DML_TENSOR_DATA_TYPE_UINT16 | DML_TENSOR_DATA_TYPE_INT16 => Some(16),
        DML_TENSOR_DATA_TYPE_UINT8 | DML_TENSOR_DATA_TYPE_INT8 => Some(8),
        DML_TENSOR_DATA_TYPE_FLOAT64 | DML_TENSOR_DATA_TYPE_UINT64 | DML_TENSOR_DATA_TYPE_INT64 => Some(64),
        DML_TENSOR_DATA_TYPE_UINT4 | DML_TENSOR_DATA_TYPE_INT4 => Some(4),
        _ => None,
    }
}

pub(super) fn is_integer_dt(dt: u32) -> bool {
    matches!(
        dt,
        DML_TENSOR_DATA_TYPE_UINT32
            | DML_TENSOR_DATA_TYPE_UINT16
            | DML_TENSOR_DATA_TYPE_UINT8
            | DML_TENSOR_DATA_TYPE_INT32
            | DML_TENSOR_DATA_TYPE_INT16
            | DML_TENSOR_DATA_TYPE_INT8
            | DML_TENSOR_DATA_TYPE_UINT64
            | DML_TENSOR_DATA_TYPE_INT64
            | DML_TENSOR_DATA_TYPE_UINT4
            | DML_TENSOR_DATA_TYPE_INT4
    )
}

pub(super) fn quantize_saturate(dt: u32, v: f64) -> f64 {
    let r = v.round_ties_even();
    match dt {
        DML_TENSOR_DATA_TYPE_UINT4 => r.clamp(0.0, 15.0),
        DML_TENSOR_DATA_TYPE_INT4 => r.clamp(-8.0, 7.0),
        DML_TENSOR_DATA_TYPE_UINT8 => r.clamp(0.0, 255.0),
        DML_TENSOR_DATA_TYPE_INT8 => r.clamp(-128.0, 127.0),
        DML_TENSOR_DATA_TYPE_UINT16 => r.clamp(0.0, 65535.0),
        DML_TENSOR_DATA_TYPE_INT16 => r.clamp(-32768.0, 32767.0),
        DML_TENSOR_DATA_TYPE_UINT32 => r.clamp(0.0, u32::MAX as f64),
        DML_TENSOR_DATA_TYPE_INT32 => r.clamp(i32::MIN as f64, i32::MAX as f64),
        DML_TENSOR_DATA_TYPE_UINT64 => r.clamp(0.0, u64::MAX as f64),
        DML_TENSOR_DATA_TYPE_INT64 => r.clamp(i64::MIN as f64, i64::MAX as f64),
        _ => v,
    }
}

pub(super) fn scalar_to_f64(dt: u32, u: DML_SCALAR_UNION) -> Result<f64, HRESULT> {
    let raw = u.Raw;
    match dt {
        DML_TENSOR_DATA_TYPE_FLOAT32 => Ok(f32::from_bits(raw as u32) as f64),
        DML_TENSOR_DATA_TYPE_FLOAT16 => Ok(f16_to_f32(raw as u16) as f64),
        DML_TENSOR_DATA_TYPE_FLOAT64 => Ok(f64::from_bits(raw)),
        DML_TENSOR_DATA_TYPE_UINT32 => Ok((raw as u32) as f64),
        DML_TENSOR_DATA_TYPE_INT32 => Ok((raw as u32 as i32) as f64),
        DML_TENSOR_DATA_TYPE_UINT16 => Ok((raw as u16) as f64),
        DML_TENSOR_DATA_TYPE_INT16 => Ok((raw as u16 as i16) as f64),
        DML_TENSOR_DATA_TYPE_UINT8 => Ok((raw as u8) as f64),
        DML_TENSOR_DATA_TYPE_INT8 => Ok((raw as u8 as i8) as f64),
        DML_TENSOR_DATA_TYPE_UINT64 => Ok(raw as f64),
        DML_TENSOR_DATA_TYPE_INT64 => Ok((raw as i64) as f64),
        DML_TENSOR_DATA_TYPE_UINT4 => Ok((raw & 0x0F) as f64),
        DML_TENSOR_DATA_TYPE_INT4 => Ok((((((raw & 0x0F) as u8) << 4) as i8) >> 4) as f64),
        _ => Err(E_INVALIDARG),
    }
}

pub(super) fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    let out = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut m = frac;
            let mut e = 127i32 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | ((e as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (frac << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (frac << 13)
    };
    f32::from_bits(out)
}

pub(super) fn f32_to_f16(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let frac = bits & 0x007F_FFFF;
    if exp == 255 {
        return if frac == 0 {
            sign | 0x7C00
        } else {
            sign | 0x7E00 | ((frac >> 13) as u16)
        };
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (frac | 0x0080_0000) >> (14 - half_exp);
        let round = (m & 1) as u16;
        return sign | ((m >> 1) as u16).saturating_add(round);
    }
    let rounded_frac = frac + 0x0000_1000;
    if rounded_frac >= 0x0080_0000 {
        let next_exp = half_exp + 1;
        if next_exp >= 31 {
            sign | 0x7C00
        } else {
            sign | ((next_exp as u16) << 10)
        }
    } else {
        sign | ((half_exp as u16) << 10) | ((rounded_frac >> 13) as u16)
    }
}

#[derive(Clone, Debug)]
pub(super) struct TensorDesc {
    pub(super) data_type: u32,
    pub(super) flags: u32,
    pub(super) sizes: Vec<u32>,
    pub(super) strides: Vec<u32>,
    pub(super) total_bytes: u64,
}

impl TensorDesc {
    pub(super) unsafe fn parse(p: *const DML_TENSOR_DESC) -> Result<Self, HRESULT> {
        if p.is_null() {
            return Err(E_INVALIDARG);
        }
        let td = rd(p);
        if td.Type != DML_TENSOR_TYPE_BUFFER || td.Desc.is_null() {
            return Err(E_INVALIDARG);
        }
        let bd = rd(td.Desc as *const DML_BUFFER_TENSOR_DESC);
        let elem_bits = elem_bit_size(bd.DataType).ok_or(E_INVALIDARG)?;
        if bd.DimensionCount == 0 || bd.DimensionCount > 8 || bd.Sizes.is_null() {
            return Err(E_INVALIDARG);
        }
        let rank = bd.DimensionCount as usize;
        let mut sizes = Vec::with_capacity(rank);
        for i in 0..rank {
            let s = rd(bd.Sizes.add(i));
            if s == 0 {
                return Err(E_INVALIDARG);
            }
            sizes.push(s);
        }
        let mut strides = vec![0u32; rank];
        if bd.Strides.is_null() {
            let mut acc = 1u32;
            for i in (0..rank).rev() {
                strides[i] = acc;
                acc = acc.saturating_mul(sizes[i]);
            }
        } else {
            for i in 0..rank {
                strides[i] = rd(bd.Strides.add(i));
            }
        }
        let mut max_elem_idx = 0u64;
        for i in 0..rank {
            max_elem_idx = max_elem_idx.saturating_add((sizes[i] as u64 - 1) * strides[i] as u64);
        }
        let min_bytes = max_elem_idx
            .saturating_add(1)
            .saturating_mul(elem_bits as u64)
            .div_ceil(8);
        let total_bytes = bd.TotalTensorSizeInBytes.max(min_bytes);
        Ok(Self {
            data_type: bd.DataType,
            flags: bd.Flags,
            sizes,
            strides,
            total_bytes,
        })
    }

    pub(super) unsafe fn parse_opt(p: *const DML_TENSOR_DESC) -> Result<Option<Self>, HRESULT> {
        if p.is_null() {
            Ok(None)
        } else {
            Ok(Some(Self::parse(p)?))
        }
    }

    pub(super) fn elem_count(&self) -> usize {
        self.sizes.iter().fold(1usize, |a, &b| a.saturating_mul(b as usize))
    }

    pub(super) fn elem_bits(&self) -> usize {
        elem_bit_size(self.data_type).unwrap_or(32)
    }

    pub(super) fn elem_index_coords(&self, coords: &[usize]) -> Option<usize> {
        let mut elem_off = 0usize;
        let r = self.sizes.len();
        let cr = coords.len();
        for d in 0..r {
            // Right-aligned broadcasting when coords has different rank than self.
            let c_idx = if cr >= r {
                coords[cr - r + d]
            } else if d >= r - cr {
                coords[d - (r - cr)]
            } else {
                0
            };
            let idx = if self.sizes[d] == 1 { 0 } else { c_idx.min(self.sizes[d] as usize - 1) };
            let term = idx.checked_mul(self.strides[d] as usize)?;
            elem_off = elem_off.checked_add(term)?;
        }
        Some(elem_off)
    }

    pub(super) fn linear_to_coords(&self, mut flat: usize, out: &mut [usize]) {
        for d in (0..self.sizes.len()).rev() {
            let sz = self.sizes[d] as usize;
            out[d] = flat % sz;
            flat /= sz;
        }
    }

    /// Reads raw element bits (zero-extended into `u64`, masked to `elem_bits()`).
    pub(super) fn read_bits(&self, buf: &[u8], coords: &[usize]) -> u64 {
        let Some(eidx) = self.elem_index_coords(coords) else {
            return 0;
        };
        let bits = self.elem_bits();
        if bits == 4 {
            let byte_off = eidx / 2;
            if byte_off >= buf.len() {
                return 0;
            }
            let shift = (eidx & 1) * 4;
            return ((buf[byte_off] >> shift) & 0x0F) as u64;
        }
        let sz = bits / 8;
        let Some(off) = eidx.checked_mul(sz) else {
            return 0;
        };
        let Some(end) = off.checked_add(sz) else {
            return 0;
        };
        if end > buf.len() {
            return 0;
        }
        match sz {
            1 => buf[off] as u64,
            2 => u16::from_le_bytes(buf[off..off + 2].try_into().unwrap()) as u64,
            4 => u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as u64,
            8 => u64::from_le_bytes(buf[off..off + 8].try_into().unwrap()),
            _ => 0,
        }
    }

    /// Writes raw element bits (low `elem_bits()` of `bits`).
    pub(super) fn write_bits(&self, buf: &mut [u8], coords: &[usize], bits_val: u64) {
        let Some(eidx) = self.elem_index_coords(coords) else {
            return;
        };
        let bits = self.elem_bits();
        if bits == 4 {
            let byte_off = eidx / 2;
            if byte_off >= buf.len() {
                return;
            }
            let nib = (bits_val & 0x0F) as u8;
            if (eidx & 1) == 0 {
                buf[byte_off] = (buf[byte_off] & 0xF0) | nib;
            } else {
                buf[byte_off] = (buf[byte_off] & 0x0F) | (nib << 4);
            }
            return;
        }
        let sz = bits / 8;
        let Some(off) = eidx.checked_mul(sz) else {
            return;
        };
        let Some(end) = off.checked_add(sz) else {
            return;
        };
        if end > buf.len() {
            return;
        }
        match sz {
            1 => buf[off] = bits_val as u8,
            2 => buf[off..off + 2].copy_from_slice(&(bits_val as u16).to_le_bytes()),
            4 => buf[off..off + 4].copy_from_slice(&(bits_val as u32).to_le_bytes()),
            8 => buf[off..off + 8].copy_from_slice(&bits_val.to_le_bytes()),
            _ => {}
        }
    }

    pub(super) fn read_f64(&self, buf: &[u8], coords: &[usize]) -> f64 {
        let raw = self.read_bits(buf, coords);
        match self.data_type {
            DML_TENSOR_DATA_TYPE_FLOAT32 => f32::from_bits(raw as u32) as f64,
            DML_TENSOR_DATA_TYPE_FLOAT16 => f16_to_f32(raw as u16) as f64,
            DML_TENSOR_DATA_TYPE_FLOAT64 => f64::from_bits(raw),
            DML_TENSOR_DATA_TYPE_UINT32 => (raw as u32) as f64,
            DML_TENSOR_DATA_TYPE_INT32 => (raw as u32 as i32) as f64,
            DML_TENSOR_DATA_TYPE_UINT16 => (raw as u16) as f64,
            DML_TENSOR_DATA_TYPE_INT16 => (raw as u16 as i16) as f64,
            DML_TENSOR_DATA_TYPE_UINT8 => (raw as u8) as f64,
            DML_TENSOR_DATA_TYPE_INT8 => (raw as u8 as i8) as f64,
            DML_TENSOR_DATA_TYPE_UINT64 => raw as f64,
            DML_TENSOR_DATA_TYPE_INT64 => (raw as i64) as f64,
            DML_TENSOR_DATA_TYPE_UINT4 => (raw & 0x0F) as f64,
            DML_TENSOR_DATA_TYPE_INT4 => (((((raw & 0x0F) as u8) << 4) as i8) >> 4) as f64,
            _ => 0.0,
        }
    }

    pub(super) fn read_i64(&self, buf: &[u8], coords: &[usize]) -> i64 {
        let raw = self.read_bits(buf, coords);
        match self.data_type {
            DML_TENSOR_DATA_TYPE_INT64 => raw as i64,
            DML_TENSOR_DATA_TYPE_UINT64 => raw as i64,
            DML_TENSOR_DATA_TYPE_INT32 => (raw as u32 as i32) as i64,
            DML_TENSOR_DATA_TYPE_UINT32 => (raw as u32) as i64,
            DML_TENSOR_DATA_TYPE_INT16 => (raw as u16 as i16) as i64,
            DML_TENSOR_DATA_TYPE_UINT16 => (raw as u16) as i64,
            DML_TENSOR_DATA_TYPE_INT8 => (raw as u8 as i8) as i64,
            DML_TENSOR_DATA_TYPE_UINT8 => (raw as u8) as i64,
            DML_TENSOR_DATA_TYPE_INT4 => (((((raw & 0x0F) as u8) << 4) as i8) >> 4) as i64,
            DML_TENSOR_DATA_TYPE_UINT4 => (raw & 0x0F) as i64,
            _ => self.read_f64(buf, coords) as i64,
        }
    }

    pub(super) fn write_f64(&self, buf: &mut [u8], coords: &[usize], v: f64) {
        let bits = match self.data_type {
            DML_TENSOR_DATA_TYPE_FLOAT32 => (v as f32).to_bits() as u64,
            DML_TENSOR_DATA_TYPE_FLOAT16 => f32_to_f16(v as f32) as u64,
            DML_TENSOR_DATA_TYPE_FLOAT64 => v.to_bits(),
            DML_TENSOR_DATA_TYPE_UINT32 => (v as u32) as u64,
            DML_TENSOR_DATA_TYPE_INT32 => ((v as i32) as u32) as u64,
            DML_TENSOR_DATA_TYPE_UINT16 => (v as u16) as u64,
            DML_TENSOR_DATA_TYPE_INT16 => ((v as i16) as u16) as u64,
            DML_TENSOR_DATA_TYPE_UINT8 => (v as u8) as u64,
            DML_TENSOR_DATA_TYPE_INT8 => ((v as i8) as u8) as u64,
            DML_TENSOR_DATA_TYPE_UINT64 => v as u64,
            DML_TENSOR_DATA_TYPE_INT64 => (v as i64) as u64,
            DML_TENSOR_DATA_TYPE_UINT4 => (v.clamp(0.0, 15.0) as u8 & 0x0F) as u64,
            DML_TENSOR_DATA_TYPE_INT4 => (((v.clamp(-8.0, 7.0) as i8) as u8) & 0x0F) as u64,
            _ => return,
        };
        self.write_bits(buf, coords, bits);
    }

    pub(super) fn write_i64(&self, buf: &mut [u8], coords: &[usize], v: i64) {
        if is_integer_dt(self.data_type) {
            let bits = match self.data_type {
                DML_TENSOR_DATA_TYPE_INT64 | DML_TENSOR_DATA_TYPE_UINT64 => v as u64,
                DML_TENSOR_DATA_TYPE_INT32 | DML_TENSOR_DATA_TYPE_UINT32 => (v as u32) as u64,
                DML_TENSOR_DATA_TYPE_INT16 | DML_TENSOR_DATA_TYPE_UINT16 => (v as u16) as u64,
                DML_TENSOR_DATA_TYPE_INT8 | DML_TENSOR_DATA_TYPE_UINT8 => (v as u8) as u64,
                DML_TENSOR_DATA_TYPE_INT4 | DML_TENSOR_DATA_TYPE_UINT4 => (v as u8 & 0x0F) as u64,
                _ => v as u64,
            };
            self.write_bits(buf, coords, bits);
        } else {
            self.write_f64(buf, coords, v as f64);
        }
    }

    /// Reads an element using blockwise coordinate mapping against `ref_sizes`
    /// (handles scalar, per-channel, and blockwise quantization parameter tensors).
    pub(super) fn read_blockwise_f64(
        &self,
        buf: &[u8],
        ref_coords: &[usize],
        ref_sizes: &[u32],
    ) -> f64 {
        let r = self.sizes.len();
        let rr = ref_coords.len();
        let mut q_coords = [0usize; 8];
        for d in 0..r {
            let (rc, rs) = if rr >= r {
                (ref_coords[rr - r + d], ref_sizes[rr - r + d] as usize)
            } else if d >= r - rr {
                (ref_coords[d - (r - rr)], ref_sizes[d - (r - rr)] as usize)
            } else {
                (0, 1)
            };
            let qs = self.sizes[d] as usize;
            q_coords[d] = if qs <= 1 {
                0
            } else if qs >= rs {
                rc.min(qs - 1)
            } else {
                (rc * qs / rs).min(qs - 1)
            };
        }
        self.read_f64(buf, &q_coords[..r])
    }

    pub(super) fn copy_elem_from(
        &self,
        dst: &mut [u8],
        dst_coords: &[usize],
        src_desc: &TensorDesc,
        src: &[u8],
        src_coords: &[usize],
    ) {
        if self.data_type == src_desc.data_type {
            let b = src_desc.read_bits(src, src_coords);
            self.write_bits(dst, dst_coords, b);
        } else {
            let v = src_desc.read_f64(src, src_coords);
            self.write_f64(dst, dst_coords, v);
        }
    }
}

// ============================================================================
// Owned Operator Specs & Activation Functions
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub(super) enum FusedAct {
    Identity,
    Relu,
    Sigmoid,
    Tanh,
    LeakyRelu(f32),
    Elu(f32),
    Linear(f32, f32),
    HardSigmoid(f32, f32),
    ScaledElu(f32, f32),
    ScaledTanh(f32, f32),
    Softplus(f32),
    ParametricSoftplus(f32, f32),
    Softsign,
    ThresholdedRelu(f32),
    Shrink(f32, f32),
    Gelu,
    Celu(f32),
    Swish(f32),
    HardSwish(f32, f32),
    Clip(f64, f64),
}

pub(super) fn erf_approx(x: f64) -> f64 {
    // Abramowitz & Stegun 7.1.26 (max error < 1.5e-7)
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * ax);
    let y = 1.0
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
            + 0.254829592)
            * t
            * (-ax * ax).exp();
    sign * y
}

impl FusedAct {
    pub(super) unsafe fn parse_opt(p: *const DML_OPERATOR_DESC) -> Result<Option<Self>, HRESULT> {
        if p.is_null() {
            return Ok(None);
        }
        Ok(Some(Self::parse_one(p)?))
    }

    pub(super) unsafe fn parse_one(p: *const DML_OPERATOR_DESC) -> Result<Self, HRESULT> {
        if p.is_null() {
            return Err(E_INVALIDARG);
        }
        let d = rd(p);
        if d.Desc.is_null() {
            return Err(E_INVALIDARG);
        }
        let act = match d.Type {
            DML_OPERATOR_ACTIVATION_IDENTITY | DML_OPERATOR_ELEMENT_WISE_IDENTITY => FusedAct::Identity,
            DML_OPERATOR_ACTIVATION_RELU => FusedAct::Relu,
            DML_OPERATOR_ACTIVATION_SIGMOID => FusedAct::Sigmoid,
            DML_OPERATOR_ACTIVATION_TANH | DML_OPERATOR_ELEMENT_WISE_TANH => FusedAct::Tanh,
            DML_OPERATOR_ACTIVATION_LEAKY_RELU => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                FusedAct::LeakyRelu(s.Alpha)
            }
            DML_OPERATOR_ACTIVATION_ELU => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                FusedAct::Elu(s.Alpha)
            }
            DML_OPERATOR_ACTIVATION_LINEAR => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::Linear(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ACTIVATION_HARD_SIGMOID => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::HardSigmoid(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ACTIVATION_SCALED_ELU => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::ScaledElu(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ACTIVATION_SCALED_TANH => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::ScaledTanh(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ACTIVATION_SOFTPLUS => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                FusedAct::Softplus(s.Alpha)
            }
            DML_OPERATOR_ACTIVATION_PARAMETRIC_SOFTPLUS => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::ParametricSoftplus(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ACTIVATION_SOFTSIGN => FusedAct::Softsign,
            DML_OPERATOR_ACTIVATION_THRESHOLDED_RELU => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                FusedAct::ThresholdedRelu(s.Alpha)
            }
            DML_OPERATOR_ACTIVATION_SHRINK => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::Shrink(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ACTIVATION_GELU => FusedAct::Gelu,
            DML_OPERATOR_ACTIVATION_CELU => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                FusedAct::Celu(s.Alpha)
            }
            DML_OPERATOR_ACTIVATION_SWISH => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                FusedAct::Swish(s.Alpha)
            }
            DML_OPERATOR_ACTIVATION_HARD_SWISH => {
                let s = rd(d.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                FusedAct::HardSwish(s.Alpha, s.Beta)
            }
            DML_OPERATOR_ELEMENT_WISE_CLIP => {
                let s = rd(d.Desc as *const DML_ELEMENT_WISE_CLIP_OPERATOR_DESC);
                let lo = s.Min as f64;
                let hi = s.Max as f64;
                if lo.is_nan() || hi.is_nan() || lo > hi {
                    return Err(E_INVALIDARG);
                }
                FusedAct::Clip(lo, hi)
            }
            DML_OPERATOR_ELEMENT_WISE_CLIP1 => {
                let s = rd(d.Desc as *const DML_ELEMENT_WISE_CLIP1_OPERATOR_DESC);
                let lo = scalar_to_f64(s.MinMaxDataType, s.Min)?;
                let hi = scalar_to_f64(s.MinMaxDataType, s.Max)?;
                if lo.is_nan() || hi.is_nan() || lo > hi {
                    return Err(E_INVALIDARG);
                }
                FusedAct::Clip(lo, hi)
            }
            _ => return Err(E_INVALIDARG),
        };
        Ok(act)
    }

    #[inline]
    pub(super) fn apply(self, x: f64) -> f64 {
        match self {
            FusedAct::Identity => x,
            FusedAct::Relu => x.max(0.0),
            FusedAct::Sigmoid => 1.0 / (1.0 + (-x).exp()),
            FusedAct::Tanh => x.tanh(),
            FusedAct::LeakyRelu(a) => if x >= 0.0 { x } else { (a as f64) * x },
            FusedAct::Elu(a) => if x >= 0.0 { x } else { (a as f64) * (x.exp() - 1.0) },
            FusedAct::Linear(a, b) => (a as f64) * x + (b as f64),
            FusedAct::HardSigmoid(a, b) => ((a as f64) * x + (b as f64)).clamp(0.0, 1.0),
            FusedAct::ScaledElu(a, g) => {
                (g as f64) * if x > 0.0 { x } else { (a as f64) * (x.exp() - 1.0) }
            }
            FusedAct::ScaledTanh(a, b) => (a as f64) * ((b as f64) * x).tanh(),
            FusedAct::Softplus(st) => {
                let s = st as f64;
                let sx = s * x;
                if sx > 40.0 { x } else { (sx.exp() + 1.0).ln() / s }
            }
            FusedAct::ParametricSoftplus(a, b) => {
                let bx = (b as f64) * x;
                let sp = if bx > 40.0 { bx } else { (bx.exp() + 1.0).ln() };
                (a as f64) * sp
            }
            FusedAct::Softsign => x / (1.0 + x.abs()),
            FusedAct::ThresholdedRelu(a) => if x > a as f64 { x } else { 0.0 },
            FusedAct::Shrink(bias, threshold) => {
                let b = bias as f64;
                let t = threshold as f64;
                if x < -t {
                    x + b
                } else if x > t {
                    x - b
                } else {
                    0.0
                }
            }
            FusedAct::Gelu => 0.5 * x * (1.0 + erf_approx(x * std::f64::consts::FRAC_1_SQRT_2)),
            FusedAct::Celu(a) => {
                let af = a as f64;
                x.max(0.0) + (af * ((x / af).exp() - 1.0)).min(0.0)
            }
            FusedAct::Swish(scale) => x / (1.0 + (-(scale as f64) * x).exp()),
            FusedAct::HardSwish(a, b) => x * ((a as f64) * x + (b as f64)).clamp(0.0, 1.0),
            FusedAct::Clip(lo, hi) => x.clamp(lo, hi),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum UnaryOp {
    Identity,
    Abs,
    Exp,
    Log,
    Sqrt,
    Neg,
    Clip(f64, f64),
    Recip,
    Floor,
    Ceil,
    Round(u32),
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Asinh,
    Acosh,
    Atanh,
    Erf,
    Sign,
    IsNan,
    IsInfinity(u32),
    LogicalNot,
    BitNot,
    BitCount,
    ConstPow(f32),
    Threshold(f32),
    Activation(FusedAct),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Mean,
    Pow,
    ModTrunc,
    ModFloor,
    AtanYx,
    DiffSquare,
    LogicalAnd,
    LogicalOr,
    LogicalXor,
    LogicalEq,
    LogicalGt,
    LogicalLt,
    LogicalGe,
    LogicalLe,
    BitAnd,
    BitOr,
    BitXor,
    BitShiftLeft,
    BitShiftRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SoftmaxMode {
    Softmax,
    LogSoftmax,
    Hardmax,
}

#[derive(Clone, Debug)]
pub(super) enum OpSpec {
    Unary {
        op: UnaryOp,
        input: TensorDesc,
        output: TensorDesc,
        scale_bias: Option<(f32, f32)>,
    },
    Binary {
        op: BinaryOp,
        a: TensorDesc,
        b: TensorDesc,
        output: TensorDesc,
        scale_bias: Option<(f32, f32)>,
        fused: Option<FusedAct>,
    },
    If {
        cond: TensorDesc,
        a: TensorDesc,
        b: TensorDesc,
        output: TensorDesc,
    },
    PRelu {
        input: TensorDesc,
        slope: TensorDesc,
        output: TensorDesc,
    },
    Softmax {
        input: TensorDesc,
        output: TensorDesc,
        axes: Vec<usize>,
        mode: SoftmaxMode,
    },
    QuantizeLinear {
        input: TensorDesc,
        scale: TensorDesc,
        zero_point: Option<TensorDesc>,
        output: TensorDesc,
    },
    DequantizeLinear {
        input: TensorDesc,
        scale: TensorDesc,
        zero_point: Option<TensorDesc>,
        output: TensorDesc,
    },
    QLinearAdd {
        a: TensorDesc,
        a_scale: TensorDesc,
        a_zp: Option<TensorDesc>,
        b: TensorDesc,
        b_scale: TensorDesc,
        b_zp: Option<TensorDesc>,
        out_scale: TensorDesc,
        out_zp: Option<TensorDesc>,
        output: TensorDesc,
    },
    DynamicQuantizeLinear {
        input: TensorDesc,
        output: TensorDesc,
        out_scale: TensorDesc,
        out_zp: TensorDesc,
    },
    Quantize {
        input: TensorDesc,
        quant_type: u32,
        quant_tensors: Vec<TensorDesc>,
        output: TensorDesc,
    },
    Dequantize {
        input: TensorDesc,
        quant_type: u32,
        quant_tensors: Vec<TensorDesc>,
        output: TensorDesc,
    },
    Gemm {
        a: TensorDesc,
        b: TensorDesc,
        c: Option<TensorDesc>,
        output: TensorDesc,
        trans_a: bool,
        trans_b: bool,
        alpha: f32,
        beta: f32,
        fused: Option<FusedAct>,
    },
    MatMulInt {
        a: TensorDesc,
        a_zp: Option<TensorDesc>,
        b: TensorDesc,
        b_zp: Option<TensorDesc>,
        output: TensorDesc,
    },
    QLinearMatMul {
        a: TensorDesc,
        a_scale: TensorDesc,
        a_zp: Option<TensorDesc>,
        b: TensorDesc,
        b_scale: TensorDesc,
        b_zp: Option<TensorDesc>,
        out_scale: TensorDesc,
        out_zp: Option<TensorDesc>,
        output: TensorDesc,
    },
    MatMulIntToFloat {
        a: TensorDesc,
        a_scale: TensorDesc,
        a_zp: Option<TensorDesc>,
        b: TensorDesc,
        b_scale: TensorDesc,
        b_zp: Option<TensorDesc>,
        bias: Option<TensorDesc>,
        output: TensorDesc,
    },
    Convolution {
        input: TensorDesc,
        filter: TensorDesc,
        bias: Option<TensorDesc>,
        output: TensorDesc,
        mode: u32,
        direction: u32,
        strides: Vec<u32>,
        dilations: Vec<u32>,
        start_pad: Vec<u32>,
        group_count: u32,
        fused: Option<FusedAct>,
    },
    ConvInt {
        input: TensorDesc,
        in_zp: Option<TensorDesc>,
        filter: TensorDesc,
        flt_zp: Option<TensorDesc>,
        output: TensorDesc,
        strides: Vec<u32>,
        dilations: Vec<u32>,
        start_pad: Vec<u32>,
        group_count: u32,
    },
    QLinearConv {
        input: TensorDesc,
        in_scale: TensorDesc,
        in_zp: Option<TensorDesc>,
        filter: TensorDesc,
        flt_scale: TensorDesc,
        flt_zp: Option<TensorDesc>,
        bias: Option<TensorDesc>,
        out_scale: TensorDesc,
        out_zp: Option<TensorDesc>,
        output: TensorDesc,
        strides: Vec<u32>,
        dilations: Vec<u32>,
        start_pad: Vec<u32>,
        group_count: u32,
    },
    AvgPool {
        input: TensorDesc,
        output: TensorDesc,
        strides: Vec<u32>,
        window: Vec<u32>,
        start_pad: Vec<u32>,
        dilations: Vec<u32>,
        include_padding: bool,
    },
    QLinearAvgPool {
        input: TensorDesc,
        in_scale: TensorDesc,
        in_zp: Option<TensorDesc>,
        out_scale: TensorDesc,
        out_zp: Option<TensorDesc>,
        output: TensorDesc,
        strides: Vec<u32>,
        window: Vec<u32>,
        start_pad: Vec<u32>,
        dilations: Vec<u32>,
        include_padding: bool,
    },
    LpPool {
        input: TensorDesc,
        output: TensorDesc,
        strides: Vec<u32>,
        window: Vec<u32>,
        start_pad: Vec<u32>,
        dilations: Vec<u32>,
        p: u32,
    },
    MaxPool {
        input: TensorDesc,
        output: TensorDesc,
        has_indices_slot: bool,
        output_indices: Option<TensorDesc>,
        strides: Vec<u32>,
        window: Vec<u32>,
        start_pad: Vec<u32>,
        dilations: Vec<u32>,
    },
    MaxUnpool {
        input: TensorDesc,
        indices: TensorDesc,
        output: TensorDesc,
    },
    RoiPool {
        input: TensorDesc,
        rois: TensorDesc,
        output: TensorDesc,
        spatial_scale: f32,
        pooled_w: u32,
        pooled_h: u32,
    },
    RoiAlign {
        input: TensorDesc,
        rois: TensorDesc,
        batch_indices: TensorDesc,
        output: TensorDesc,
        reduction_func: u32,
        interp_mode: u32,
        spatial_scale_x: f32,
        spatial_scale_y: f32,
        input_pixel_offset: f32,
        output_pixel_offset: f32,
        oob_value: f32,
        min_samples: u32,
        max_samples: u32,
        align_corners: bool,
    },
    Cast {
        input: TensorDesc,
        output: TensorDesc,
    },
    Join {
        inputs: Vec<TensorDesc>,
        output: TensorDesc,
        axis: usize,
    },
    Split {
        input: TensorDesc,
        outputs: Vec<TensorDesc>,
        axis: usize,
    },
    Slice {
        input: TensorDesc,
        output: TensorDesc,
        offsets: Vec<u32>,
        sizes: Vec<u32>,
        strides: Vec<i32>,
    },
    Padding {
        input: TensorDesc,
        output: TensorDesc,
        mode: u32,
        pad_value: f64,
        start_pad: Vec<u32>,
    },
    ValueScale2d {
        input: TensorDesc,
        output: TensorDesc,
        scale: f32,
        bias: Vec<f32>,
    },
    Resample {
        input: TensorDesc,
        output: TensorDesc,
        interp_mode: u32,
        rounding_dir: u32,
        scales: Vec<f32>,
        in_offsets: Vec<f32>,
        out_offsets: Vec<f32>,
        antialiased: bool,
    },
    Gather {
        input: TensorDesc,
        indices: TensorDesc,
        output: TensorDesc,
        axis: usize,
        index_dims: usize,
    },
    GatherElements {
        input: TensorDesc,
        indices: TensorDesc,
        output: TensorDesc,
        axis: usize,
    },
    GatherNd {
        input: TensorDesc,
        indices: TensorDesc,
        output: TensorDesc,
        input_dims: usize,
        indices_dims: usize,
        batch_dims: usize,
    },
    ScatterElements {
        input: TensorDesc,
        indices: TensorDesc,
        updates: TensorDesc,
        output: TensorDesc,
        axis: usize,
    },
    ScatterNd {
        input: TensorDesc,
        indices: TensorDesc,
        updates: TensorDesc,
        output: TensorDesc,
        input_dims: usize,
        indices_dims: usize,
    },
    SpaceToDepth {
        input: TensorDesc,
        output: TensorDesc,
        block_size: usize,
        order: u32,
    },
    DepthToSpace {
        input: TensorDesc,
        output: TensorDesc,
        block_size: usize,
        order: u32,
    },
    Tile {
        input: TensorDesc,
        output: TensorDesc,
    },
    TopK {
        input: TensorDesc,
        out_values: TensorDesc,
        out_indices: TensorDesc,
        axis: usize,
        k: usize,
        direction: u32,
    },
    ArgExtremum {
        input: TensorDesc,
        output: TensorDesc,
        axes: Vec<usize>,
        direction: u32,
        is_max: bool,
    },
    Reduce {
        func: u32,
        input: TensorDesc,
        output: TensorDesc,
        axes: Vec<usize>,
    },
    OneHot {
        indices: TensorDesc,
        values: TensorDesc,
        output: TensorDesc,
        axis: usize,
    },
    DiagonalMatrix {
        has_input_slot: bool,
        input: Option<TensorDesc>,
        output: TensorDesc,
        value: f64,
        diag_begin: i64,
        diag_end: i64,
    },
    FillConstant {
        output: TensorDesc,
        value: f64,
    },
    FillSequence {
        output: TensorDesc,
        start: f64,
        delta: f64,
    },
    Cumulative {
        input: TensorDesc,
        output: TensorDesc,
        axis: usize,
        direction: u32,
        exclusive: bool,
        is_product: bool,
    },
    ReverseSubsequences {
        input: TensorDesc,
        seq_lengths: TensorDesc,
        output: TensorDesc,
        axis: usize,
    },
    RandomGenerator {
        input_state: TensorDesc,
        output: TensorDesc,
        output_state: Option<TensorDesc>,
    },
    NonZeroCoordinates {
        input: TensorDesc,
        out_count: TensorDesc,
        out_coords: TensorDesc,
    },
    Fold {
        input: TensorDesc,
        output: TensorDesc,
        window: Vec<u32>,
        strides: Vec<u32>,
        dilations: Vec<u32>,
        start_pad: Vec<u32>,
        end_pad: Vec<u32>,
    },
    Unfold {
        input: TensorDesc,
        output: TensorDesc,
        window: Vec<u32>,
        strides: Vec<u32>,
        dilations: Vec<u32>,
        start_pad: Vec<u32>,
        end_pad: Vec<u32>,
    },
    Mvn {
        input: TensorDesc,
        scale: Option<TensorDesc>,
        bias: Option<TensorDesc>,
        output: TensorDesc,
        axes: Vec<usize>,
        use_mean: bool,
        normalize_variance: bool,
        epsilon: f32,
        fused: Option<FusedAct>,
    },
    BatchNorm {
        input: TensorDesc,
        mean: TensorDesc,
        variance: TensorDesc,
        scale: TensorDesc,
        bias: TensorDesc,
        output: TensorDesc,
        epsilon: f32,
        fused: Option<FusedAct>,
    },
    BatchNormTraining {
        input: TensorDesc,
        scale: TensorDesc,
        bias: TensorDesc,
        fused_add: Option<TensorDesc>,
        output: TensorDesc,
        out_mean: TensorDesc,
        out_var: TensorDesc,
        epsilon: f32,
        fused: Option<FusedAct>,
    },
    Lrn {
        input: TensorDesc,
        output: TensorDesc,
        cross_channel: bool,
        local_size: u32,
        alpha: f32,
        beta: f32,
        bias: f32,
    },
    LpNorm {
        input: TensorDesc,
        output: TensorDesc,
        axis: usize,
        epsilon: f32,
        p: u32,
    },
    Rnn {
        input: TensorDesc,
        weight: TensorDesc,
        recurrence: TensorDesc,
        bias: Option<TensorDesc>,
        hidden_init: Option<TensorDesc>,
        seq_lengths: Option<TensorDesc>,
        out_seq: Option<TensorDesc>,
        out_single: Option<TensorDesc>,
        activations: Vec<FusedAct>,
        direction: u32,
    },
    Lstm {
        input: TensorDesc,
        weight: TensorDesc,
        recurrence: TensorDesc,
        bias: Option<TensorDesc>,
        hidden_init: Option<TensorDesc>,
        cell_init: Option<TensorDesc>,
        seq_lengths: Option<TensorDesc>,
        peephole: Option<TensorDesc>,
        out_seq: Option<TensorDesc>,
        out_single: Option<TensorDesc>,
        out_cell: Option<TensorDesc>,
        activations: Vec<FusedAct>,
        direction: u32,
        clip_threshold: f32,
        use_clip: bool,
        couple_input_forget: bool,
    },
    Gru {
        input: TensorDesc,
        weight: TensorDesc,
        recurrence: TensorDesc,
        bias: Option<TensorDesc>,
        hidden_init: Option<TensorDesc>,
        seq_lengths: Option<TensorDesc>,
        out_seq: Option<TensorDesc>,
        out_single: Option<TensorDesc>,
        activations: Vec<FusedAct>,
        direction: u32,
        linear_before_reset: bool,
    },
    MultiheadAttention {
        query: Option<TensorDesc>,
        key: Option<TensorDesc>,
        value: Option<TensorDesc>,
        stacked_qk: Option<TensorDesc>,
        stacked_kv: Option<TensorDesc>,
        stacked_qkv: Option<TensorDesc>,
        bias: Option<TensorDesc>,
        mask: Option<TensorDesc>,
        rel_pos_bias: Option<TensorDesc>,
        past_key: Option<TensorDesc>,
        past_value: Option<TensorDesc>,
        has_past_seq_slot: bool,
        past_seq_lengths: Option<TensorDesc>,
        output: TensorDesc,
        out_present_key: Option<TensorDesc>,
        out_present_value: Option<TensorDesc>,
        scale: f32,
        mask_filter_value: f32,
        query_heads: u32,
        kv_heads: u32,
        mask_type: u32,
    },
    ReluGrad {
        input: TensorDesc,
        in_grad: TensorDesc,
        out_grad: TensorDesc,
    },
    ClipGrad {
        input: TensorDesc,
        in_grad: TensorDesc,
        out_grad: TensorDesc,
        min: f64,
        max: f64,
    },
    AvgPoolGrad {
        in_grad: TensorDesc,
        out_grad: TensorDesc,
        strides: Vec<u32>,
        window: Vec<u32>,
        start_pad: Vec<u32>,
        include_padding: bool,
    },
    MaxPoolGrad {
        input: TensorDesc,
        in_grad: TensorDesc,
        out_grad: TensorDesc,
        strides: Vec<u32>,
        window: Vec<u32>,
        start_pad: Vec<u32>,
        dilations: Vec<u32>,
    },
    ResampleGrad {
        in_grad: TensorDesc,
        out_grad: TensorDesc,
        interp_mode: u32,
        rounding_dir: u32,
        scales: Vec<f32>,
        in_offsets: Vec<f32>,
        out_offsets: Vec<f32>,
    },
    SliceGrad {
        in_grad: TensorDesc,
        out_grad: TensorDesc,
        offsets: Vec<u32>,
        sizes: Vec<u32>,
        strides: Vec<i32>,
    },
    LrnGrad {
        input: TensorDesc,
        in_grad: TensorDesc,
        out_grad: TensorDesc,
        cross_channel: bool,
        local_size: u32,
        alpha: f32,
        beta: f32,
        bias: f32,
    },
    BatchNormGrad {
        input: TensorDesc,
        in_grad: TensorDesc,
        mean: TensorDesc,
        variance: TensorDesc,
        scale: TensorDesc,
        out_grad: TensorDesc,
        out_scale_grad: TensorDesc,
        out_bias_grad: TensorDesc,
        epsilon: f32,
        is_training: bool,
    },
    RoiAlignGrad {
        input: Option<TensorDesc>,
        in_grad: TensorDesc,
        rois: TensorDesc,
        batch_indices: TensorDesc,
        out_grad: Option<TensorDesc>,
        out_roi_grad: Option<TensorDesc>,
        reduction_func: u32,
        interp_mode: u32,
        spatial_scale_x: f32,
        spatial_scale_y: f32,
        input_pixel_offset: f32,
        output_pixel_offset: f32,
        min_samples: u32,
        max_samples: u32,
        align_corners: bool,
    },
    AdamOptimizer {
        in_params: TensorDesc,
        in_m1: TensorDesc,
        in_m2: TensorDesc,
        grad: TensorDesc,
        step: TensorDesc,
        out_params: TensorDesc,
        out_m1: TensorDesc,
        out_m2: TensorDesc,
        lr: f32,
        beta1: f32,
        beta2: f32,
        epsilon: f32,
    },
}

impl OpSpec {
    pub(super) fn input_descs(&self) -> Vec<Option<&TensorDesc>> {
        match self {
            OpSpec::FillConstant { .. } | OpSpec::FillSequence { .. } => vec![],
            OpSpec::DiagonalMatrix { has_input_slot, input, .. } => {
                if *has_input_slot {
                    vec![input.as_ref()]
                } else {
                    vec![]
                }
            }
            OpSpec::Unary { input, .. }
            | OpSpec::Softmax { input, .. }
            | OpSpec::DynamicQuantizeLinear { input, .. }
            | OpSpec::AvgPool { input, .. }
            | OpSpec::LpPool { input, .. }
            | OpSpec::MaxPool { input, .. }
            | OpSpec::Cast { input, .. }
            | OpSpec::Split { input, .. }
            | OpSpec::Slice { input, .. }
            | OpSpec::Padding { input, .. }
            | OpSpec::ValueScale2d { input, .. }
            | OpSpec::Resample { input, .. }
            | OpSpec::SpaceToDepth { input, .. }
            | OpSpec::DepthToSpace { input, .. }
            | OpSpec::Tile { input, .. }
            | OpSpec::TopK { input, .. }
            | OpSpec::ArgExtremum { input, .. }
            | OpSpec::Reduce { input, .. }
            | OpSpec::Cumulative { input, .. }
            | OpSpec::NonZeroCoordinates { input, .. }
            | OpSpec::Fold { input, .. }
            | OpSpec::Unfold { input, .. }
            | OpSpec::Lrn { input, .. }
            | OpSpec::LpNorm { input, .. } => vec![Some(input)],
            OpSpec::AvgPoolGrad { in_grad, .. }
            | OpSpec::ResampleGrad { in_grad, .. }
            | OpSpec::SliceGrad { in_grad, .. } => vec![Some(in_grad)],
            OpSpec::RandomGenerator { input_state, .. } => vec![Some(input_state)],
            OpSpec::Binary { a, b, .. } => vec![Some(a), Some(b)],
            OpSpec::PRelu { input, slope, .. } => vec![Some(input), Some(slope)],
            OpSpec::MaxUnpool { input, indices, .. }
            | OpSpec::Gather { input, indices, .. }
            | OpSpec::GatherElements { input, indices, .. }
            | OpSpec::GatherNd { input, indices, .. } => vec![Some(input), Some(indices)],
            OpSpec::RoiPool { input, rois, .. } => vec![Some(input), Some(rois)],
            OpSpec::OneHot { indices, values, .. } => vec![Some(indices), Some(values)],
            OpSpec::ReverseSubsequences { input, seq_lengths, .. } => vec![Some(input), Some(seq_lengths)],
            OpSpec::ReluGrad { input, in_grad, .. }
            | OpSpec::ClipGrad { input, in_grad, .. }
            | OpSpec::MaxPoolGrad { input, in_grad, .. }
            | OpSpec::LrnGrad { input, in_grad, .. } => vec![Some(input), Some(in_grad)],
            OpSpec::If { cond, a, b, .. } => vec![Some(cond), Some(a), Some(b)],
            OpSpec::QuantizeLinear { input, scale, zero_point, .. }
            | OpSpec::DequantizeLinear { input, scale, zero_point, .. } => {
                vec![Some(input), Some(scale), zero_point.as_ref()]
            }
            OpSpec::Quantize { input, quant_tensors, .. }
            | OpSpec::Dequantize { input, quant_tensors, .. } => {
                let mut v = Vec::with_capacity(1 + quant_tensors.len());
                v.push(Some(input));
                for qt in quant_tensors {
                    v.push(Some(qt));
                }
                v
            }
            OpSpec::QLinearAdd { a, a_scale, a_zp, b, b_scale, b_zp, out_scale, out_zp, .. }
            | OpSpec::QLinearMatMul { a, a_scale, a_zp, b, b_scale, b_zp, out_scale, out_zp, .. } => vec![
                Some(a),
                Some(a_scale),
                a_zp.as_ref(),
                Some(b),
                Some(b_scale),
                b_zp.as_ref(),
                Some(out_scale),
                out_zp.as_ref(),
            ],
            OpSpec::Gemm { a, b, c, .. } => vec![Some(a), Some(b), c.as_ref()],
            OpSpec::MatMulInt { a, a_zp, b, b_zp, .. } => vec![Some(a), a_zp.as_ref(), Some(b), b_zp.as_ref()],
            OpSpec::MatMulIntToFloat { a, a_scale, a_zp, b, b_scale, b_zp, bias, .. } => vec![
                Some(a),
                Some(a_scale),
                a_zp.as_ref(),
                Some(b),
                Some(b_scale),
                b_zp.as_ref(),
                bias.as_ref(),
            ],
            OpSpec::Convolution { input, filter, bias, .. } => vec![Some(input), Some(filter), bias.as_ref()],
            OpSpec::ConvInt { input, in_zp, filter, flt_zp, .. } => {
                vec![Some(input), in_zp.as_ref(), Some(filter), flt_zp.as_ref()]
            }
            OpSpec::QLinearConv {
                input, in_scale, in_zp, filter, flt_scale, flt_zp, bias, out_scale, out_zp, ..
            } => vec![
                Some(input),
                Some(in_scale),
                in_zp.as_ref(),
                Some(filter),
                Some(flt_scale),
                flt_zp.as_ref(),
                bias.as_ref(),
                Some(out_scale),
                out_zp.as_ref(),
            ],
            OpSpec::QLinearAvgPool { input, in_scale, in_zp, out_scale, out_zp, .. } => vec![
                Some(input),
                Some(in_scale),
                in_zp.as_ref(),
                Some(out_scale),
                out_zp.as_ref(),
            ],
            OpSpec::RoiAlign { input, rois, batch_indices, .. } => {
                vec![Some(input), Some(rois), Some(batch_indices)]
            }
            OpSpec::RoiAlignGrad { input, in_grad, rois, batch_indices, .. } => {
                vec![input.as_ref(), Some(in_grad), Some(rois), Some(batch_indices)]
            }
            OpSpec::ScatterElements { input, indices, updates, .. }
            | OpSpec::ScatterNd { input, indices, updates, .. } => {
                vec![Some(input), Some(indices), Some(updates)]
            }
            OpSpec::Join { inputs, .. } => inputs.iter().map(Some).collect(),
            OpSpec::Mvn { input, scale, bias, .. } => vec![Some(input), scale.as_ref(), bias.as_ref()],
            OpSpec::BatchNorm { input, mean, variance, scale, bias, .. } => {
                vec![Some(input), Some(mean), Some(variance), Some(scale), Some(bias)]
            }
            OpSpec::BatchNormTraining { input, scale, bias, fused_add, .. } => {
                vec![Some(input), Some(scale), Some(bias), fused_add.as_ref()]
            }
            OpSpec::BatchNormGrad { input, in_grad, mean, variance, scale, .. } => {
                vec![Some(input), Some(in_grad), Some(mean), Some(variance), Some(scale)]
            }
            OpSpec::Rnn { input, weight, recurrence, bias, hidden_init, seq_lengths, .. }
            | OpSpec::Gru { input, weight, recurrence, bias, hidden_init, seq_lengths, .. } => vec![
                Some(input),
                Some(weight),
                Some(recurrence),
                bias.as_ref(),
                hidden_init.as_ref(),
                seq_lengths.as_ref(),
            ],
            OpSpec::Lstm {
                input, weight, recurrence, bias, hidden_init, cell_init, seq_lengths, peephole, ..
            } => vec![
                Some(input),
                Some(weight),
                Some(recurrence),
                bias.as_ref(),
                hidden_init.as_ref(),
                cell_init.as_ref(),
                seq_lengths.as_ref(),
                peephole.as_ref(),
            ],
            OpSpec::MultiheadAttention {
                query,
                key,
                value,
                stacked_qk,
                stacked_kv,
                stacked_qkv,
                bias,
                mask,
                rel_pos_bias,
                past_key,
                past_value,
                has_past_seq_slot,
                past_seq_lengths,
                ..
            } => {
                let mut v = vec![
                    query.as_ref(),
                    key.as_ref(),
                    value.as_ref(),
                    stacked_qk.as_ref(),
                    stacked_kv.as_ref(),
                    stacked_qkv.as_ref(),
                    bias.as_ref(),
                    mask.as_ref(),
                    rel_pos_bias.as_ref(),
                    past_key.as_ref(),
                    past_value.as_ref(),
                ];
                if *has_past_seq_slot {
                    v.push(past_seq_lengths.as_ref());
                }
                v
            }
            OpSpec::AdamOptimizer { in_params, in_m1, in_m2, grad, step, .. } => {
                vec![Some(in_params), Some(in_m1), Some(in_m2), Some(grad), Some(step)]
            }
        }
    }

    pub(super) fn output_descs(&self) -> Vec<Option<&TensorDesc>> {
        match self {
            OpSpec::Unary { output, .. }
            | OpSpec::Binary { output, .. }
            | OpSpec::If { output, .. }
            | OpSpec::PRelu { output, .. }
            | OpSpec::Softmax { output, .. }
            | OpSpec::QuantizeLinear { output, .. }
            | OpSpec::DequantizeLinear { output, .. }
            | OpSpec::QLinearAdd { output, .. }
            | OpSpec::Quantize { output, .. }
            | OpSpec::Dequantize { output, .. }
            | OpSpec::Gemm { output, .. }
            | OpSpec::MatMulInt { output, .. }
            | OpSpec::QLinearMatMul { output, .. }
            | OpSpec::MatMulIntToFloat { output, .. }
            | OpSpec::Convolution { output, .. }
            | OpSpec::ConvInt { output, .. }
            | OpSpec::QLinearConv { output, .. }
            | OpSpec::AvgPool { output, .. }
            | OpSpec::QLinearAvgPool { output, .. }
            | OpSpec::LpPool { output, .. }
            | OpSpec::MaxUnpool { output, .. }
            | OpSpec::RoiPool { output, .. }
            | OpSpec::RoiAlign { output, .. }
            | OpSpec::Cast { output, .. }
            | OpSpec::Join { output, .. }
            | OpSpec::Slice { output, .. }
            | OpSpec::Padding { output, .. }
            | OpSpec::ValueScale2d { output, .. }
            | OpSpec::Resample { output, .. }
            | OpSpec::Gather { output, .. }
            | OpSpec::GatherElements { output, .. }
            | OpSpec::GatherNd { output, .. }
            | OpSpec::ScatterElements { output, .. }
            | OpSpec::ScatterNd { output, .. }
            | OpSpec::SpaceToDepth { output, .. }
            | OpSpec::DepthToSpace { output, .. }
            | OpSpec::Tile { output, .. }
            | OpSpec::ArgExtremum { output, .. }
            | OpSpec::Reduce { output, .. }
            | OpSpec::OneHot { output, .. }
            | OpSpec::DiagonalMatrix { output, .. }
            | OpSpec::FillConstant { output, .. }
            | OpSpec::FillSequence { output, .. }
            | OpSpec::Cumulative { output, .. }
            | OpSpec::ReverseSubsequences { output, .. }
            | OpSpec::Fold { output, .. }
            | OpSpec::Unfold { output, .. }
            | OpSpec::Mvn { output, .. }
            | OpSpec::BatchNorm { output, .. }
            | OpSpec::Lrn { output, .. }
            | OpSpec::LpNorm { output, .. } => vec![Some(output)],
            OpSpec::ReluGrad { out_grad, .. }
            | OpSpec::ClipGrad { out_grad, .. }
            | OpSpec::AvgPoolGrad { out_grad, .. }
            | OpSpec::MaxPoolGrad { out_grad, .. }
            | OpSpec::ResampleGrad { out_grad, .. }
            | OpSpec::SliceGrad { out_grad, .. }
            | OpSpec::LrnGrad { out_grad, .. } => vec![Some(out_grad)],
            OpSpec::MaxPool { output, has_indices_slot, output_indices, .. } => {
                if *has_indices_slot {
                    vec![Some(output), output_indices.as_ref()]
                } else {
                    vec![Some(output)]
                }
            }
            OpSpec::TopK { out_values, out_indices, .. } => vec![Some(out_values), Some(out_indices)],
            OpSpec::NonZeroCoordinates { out_count, out_coords, .. } => vec![Some(out_count), Some(out_coords)],
            OpSpec::RandomGenerator { output, output_state, .. } => {
                vec![Some(output), output_state.as_ref()]
            }
            OpSpec::DynamicQuantizeLinear { output, out_scale, out_zp, .. } => {
                vec![Some(output), Some(out_scale), Some(out_zp)]
            }
            OpSpec::BatchNormTraining { output, out_mean, out_var, .. } => {
                vec![Some(output), Some(out_mean), Some(out_var)]
            }
            OpSpec::BatchNormGrad { out_grad, out_scale_grad, out_bias_grad, .. } => {
                vec![Some(out_grad), Some(out_scale_grad), Some(out_bias_grad)]
            }
            OpSpec::RoiAlignGrad { out_grad, out_roi_grad, .. } => {
                vec![out_grad.as_ref(), out_roi_grad.as_ref()]
            }
            OpSpec::Rnn { out_seq, out_single, .. } | OpSpec::Gru { out_seq, out_single, .. } => {
                vec![out_seq.as_ref(), out_single.as_ref()]
            }
            OpSpec::Lstm { out_seq, out_single, out_cell, .. } => {
                vec![out_seq.as_ref(), out_single.as_ref(), out_cell.as_ref()]
            }
            OpSpec::MultiheadAttention { output, out_present_key, out_present_value, .. } => {
                vec![Some(output), out_present_key.as_ref(), out_present_value.as_ref()]
            }
            OpSpec::AdamOptimizer { out_params, out_m1, out_m2, .. } => {
                vec![Some(out_params), Some(out_m1), Some(out_m2)]
            }
            OpSpec::Split { outputs, .. } => outputs.iter().map(Some).collect(),
        }
    }

    /// Owned-by-DML input layout inside persistent resource: `(input_idx, persistent_offset, byte_len)`.
    pub(super) fn persistent_layout(&self) -> (Vec<(usize, u64, u64)>, u64) {
        let mut layout = Vec::new();
        let mut cursor = 0u64;
        for (i, td) in self.input_descs().into_iter().enumerate() {
            if let Some(t) = td {
                if (t.flags & DML_TENSOR_FLAG_OWNED_BY_DML) != 0 {
                    let aligned = cursor.next_multiple_of(16);
                    layout.push((i, aligned, t.total_bytes));
                    cursor = aligned.saturating_add(t.total_bytes);
                }
            }
        }
        (layout, cursor)
    }

    pub(super) unsafe fn parse(desc_ptr: *const DML_OPERATOR_DESC) -> Result<Self, HRESULT> {
        if desc_ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        let od = rd(desc_ptr);
        if od.Desc.is_null() {
            return Err(E_INVALIDARG);
        }

        let read_sb = |p: *const DML_SCALE_BIAS| -> Option<(f32, f32)> {
            if p.is_null() {
                None
            } else {
                let sb = rd(p);
                Some((sb.Scale, sb.Bias))
            }
        };
        let read_u32_vec = |p: *const u32, n: usize, default_val: u32| -> Result<Vec<u32>, HRESULT> {
            if n == 0 {
                return Ok(Vec::new());
            }
            if p.is_null() {
                return Ok(vec![default_val; n]);
            }
            let mut v = Vec::with_capacity(n);
            for i in 0..n {
                v.push(rd(p.add(i)));
            }
            Ok(v)
        };
        let read_i32_vec = |p: *const i32, n: usize, default_val: i32| -> Result<Vec<i32>, HRESULT> {
            if n == 0 {
                return Ok(Vec::new());
            }
            if p.is_null() {
                return Ok(vec![default_val; n]);
            }
            let mut v = Vec::with_capacity(n);
            for i in 0..n {
                v.push(rd(p.add(i)));
            }
            Ok(v)
        };
        let read_f32_vec = |p: *const f32, n: usize, default_val: f32| -> Result<Vec<f32>, HRESULT> {
            if n == 0 {
                return Ok(Vec::new());
            }
            if p.is_null() {
                return Ok(vec![default_val; n]);
            }
            let mut v = Vec::with_capacity(n);
            for i in 0..n {
                v.push(rd(p.add(i)));
            }
            Ok(v)
        };
        let read_resample_scales = |p: *const f32, n: usize| -> Result<Vec<f32>, HRESULT> {
            let scales = read_f32_vec(p, n, 1.0)?;
            if !scales.iter().all(|&s| s.is_finite() && s > 0.0) {
                return Err(E_INVALIDARG);
            }
            Ok(scales)
        };
        let read_axes = |p: *const u32, n: u32, rank: usize| -> Result<Vec<usize>, HRESULT> {
            if n == 0 || (n as usize) > rank || p.is_null() {
                return Err(E_INVALIDARG);
            }
            let mut axes = Vec::with_capacity(n as usize);
            for i in 0..n as usize {
                let a = rd(p.add(i)) as usize;
                if a >= rank {
                    return Err(E_INVALIDARG);
                }
                axes.push(a);
            }
            Ok(axes)
        };
        let read_acts = |p: *const DML_OPERATOR_DESC, n: u32, max_acts: u32| -> Result<Vec<FusedAct>, HRESULT> {
            if n == 0 {
                return Ok(Vec::new());
            }
            if n > max_acts || p.is_null() {
                return Err(E_INVALIDARG);
            }
            let mut acts = Vec::with_capacity(n as usize);
            for i in 0..n as usize {
                acts.push(FusedAct::parse_one(p.add(i))?);
            }
            Ok(acts)
        };

        match od.Type {
            // ---- Element-wise unary with optional ScaleBias ----
            DML_OPERATOR_ELEMENT_WISE_IDENTITY
            | DML_OPERATOR_ELEMENT_WISE_ABS
            | DML_OPERATOR_ELEMENT_WISE_ACOS
            | DML_OPERATOR_ELEMENT_WISE_ASIN
            | DML_OPERATOR_ELEMENT_WISE_ATAN
            | DML_OPERATOR_ELEMENT_WISE_CEIL
            | DML_OPERATOR_ELEMENT_WISE_COS
            | DML_OPERATOR_ELEMENT_WISE_EXP
            | DML_OPERATOR_ELEMENT_WISE_FLOOR
            | DML_OPERATOR_ELEMENT_WISE_LOG
            | DML_OPERATOR_ELEMENT_WISE_RECIP
            | DML_OPERATOR_ELEMENT_WISE_SIN
            | DML_OPERATOR_ELEMENT_WISE_SQRT
            | DML_OPERATOR_ELEMENT_WISE_TAN
            | DML_OPERATOR_ELEMENT_WISE_ERF
            | DML_OPERATOR_ELEMENT_WISE_SINH
            | DML_OPERATOR_ELEMENT_WISE_COSH
            | DML_OPERATOR_ELEMENT_WISE_TANH
            | DML_OPERATOR_ELEMENT_WISE_ASINH
            | DML_OPERATOR_ELEMENT_WISE_ACOSH
            | DML_OPERATOR_ELEMENT_WISE_ATANH => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_UNARY_DESC);
                let op = match od.Type {
                    DML_OPERATOR_ELEMENT_WISE_IDENTITY => UnaryOp::Identity,
                    DML_OPERATOR_ELEMENT_WISE_ABS => UnaryOp::Abs,
                    DML_OPERATOR_ELEMENT_WISE_ACOS => UnaryOp::Acos,
                    DML_OPERATOR_ELEMENT_WISE_ASIN => UnaryOp::Asin,
                    DML_OPERATOR_ELEMENT_WISE_ATAN => UnaryOp::Atan,
                    DML_OPERATOR_ELEMENT_WISE_CEIL => UnaryOp::Ceil,
                    DML_OPERATOR_ELEMENT_WISE_COS => UnaryOp::Cos,
                    DML_OPERATOR_ELEMENT_WISE_EXP => UnaryOp::Exp,
                    DML_OPERATOR_ELEMENT_WISE_FLOOR => UnaryOp::Floor,
                    DML_OPERATOR_ELEMENT_WISE_LOG => UnaryOp::Log,
                    DML_OPERATOR_ELEMENT_WISE_RECIP => UnaryOp::Recip,
                    DML_OPERATOR_ELEMENT_WISE_SIN => UnaryOp::Sin,
                    DML_OPERATOR_ELEMENT_WISE_SQRT => UnaryOp::Sqrt,
                    DML_OPERATOR_ELEMENT_WISE_TAN => UnaryOp::Tan,
                    DML_OPERATOR_ELEMENT_WISE_ERF => UnaryOp::Erf,
                    DML_OPERATOR_ELEMENT_WISE_SINH => UnaryOp::Sinh,
                    DML_OPERATOR_ELEMENT_WISE_COSH => UnaryOp::Cosh,
                    DML_OPERATOR_ELEMENT_WISE_TANH => UnaryOp::Activation(FusedAct::Tanh),
                    DML_OPERATOR_ELEMENT_WISE_ASINH => UnaryOp::Asinh,
                    DML_OPERATOR_ELEMENT_WISE_ACOSH => UnaryOp::Acosh,
                    DML_OPERATOR_ELEMENT_WISE_ATANH => UnaryOp::Atanh,
                    _ => unreachable!(),
                };
                Ok(OpSpec::Unary {
                    op,
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: read_sb(d.ScaleBias),
                })
            }

            // ---- Element-wise simple unary (no ScaleBias) ----
            DML_OPERATOR_ELEMENT_WISE_NEGATE
            | DML_OPERATOR_ELEMENT_WISE_SIGN
            | DML_OPERATOR_ELEMENT_WISE_IS_NAN
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_NOT
            | DML_OPERATOR_ELEMENT_WISE_BIT_NOT
            | DML_OPERATOR_ELEMENT_WISE_BIT_COUNT => {
                let d = rd(od.Desc as *const DML_SIMPLE_UNARY_DESC);
                let op = match od.Type {
                    DML_OPERATOR_ELEMENT_WISE_NEGATE => UnaryOp::Neg,
                    DML_OPERATOR_ELEMENT_WISE_SIGN => UnaryOp::Sign,
                    DML_OPERATOR_ELEMENT_WISE_IS_NAN => UnaryOp::IsNan,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_NOT => UnaryOp::LogicalNot,
                    DML_OPERATOR_ELEMENT_WISE_BIT_NOT => UnaryOp::BitNot,
                    DML_OPERATOR_ELEMENT_WISE_BIT_COUNT => UnaryOp::BitCount,
                    _ => unreachable!(),
                };
                Ok(OpSpec::Unary {
                    op,
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                })
            }

            DML_OPERATOR_ELEMENT_WISE_ROUND => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_ROUND_OPERATOR_DESC);
                if d.RoundingMode > DML_ROUNDING_MODE_TOWARD_INFINITY {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Unary {
                    op: UnaryOp::Round(d.RoundingMode),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_IS_INFINITY => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_IS_INFINITY_OPERATOR_DESC);
                if d.InfinityMode > DML_IS_INFINITY_MODE_NEGATIVE {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Unary {
                    op: UnaryOp::IsInfinity(d.InfinityMode),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_CLIP => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_CLIP_OPERATOR_DESC);
                let lo = d.Min as f64;
                let hi = d.Max as f64;
                if lo.is_nan() || hi.is_nan() || lo > hi {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Unary {
                    op: UnaryOp::Clip(lo, hi),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: read_sb(d.ScaleBias),
                })
            }
            DML_OPERATOR_ELEMENT_WISE_CLIP1 => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_CLIP1_OPERATOR_DESC);
                let lo = scalar_to_f64(d.MinMaxDataType, d.Min)?;
                let hi = scalar_to_f64(d.MinMaxDataType, d.Max)?;
                if lo.is_nan() || hi.is_nan() || lo > hi {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Unary {
                    op: UnaryOp::Clip(lo, hi),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: read_sb(d.ScaleBias),
                })
            }
            DML_OPERATOR_ELEMENT_WISE_CONSTANT_POW => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_CONSTANT_POW_OPERATOR_DESC);
                Ok(OpSpec::Unary {
                    op: UnaryOp::ConstPow(d.Exponent),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: read_sb(d.ScaleBias),
                })
            }
            DML_OPERATOR_ELEMENT_WISE_THRESHOLD => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_THRESHOLD_OPERATOR_DESC);
                Ok(OpSpec::Unary {
                    op: UnaryOp::Threshold(d.Min),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: read_sb(d.ScaleBias),
                })
            }

            // ---- Element-wise binary & ternary ----
            DML_OPERATOR_ELEMENT_WISE_ADD
            | DML_OPERATOR_ELEMENT_WISE_SUBTRACT
            | DML_OPERATOR_ELEMENT_WISE_MULTIPLY
            | DML_OPERATOR_ELEMENT_WISE_DIVIDE
            | DML_OPERATOR_ELEMENT_WISE_MIN
            | DML_OPERATOR_ELEMENT_WISE_MAX
            | DML_OPERATOR_ELEMENT_WISE_MEAN
            | DML_OPERATOR_ELEMENT_WISE_MODULUS_TRUNCATE
            | DML_OPERATOR_ELEMENT_WISE_MODULUS_FLOOR
            | DML_OPERATOR_ELEMENT_WISE_ATAN_YX
            | DML_OPERATOR_ELEMENT_WISE_DIFFERENCE_SQUARE
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_AND
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_EQUALS
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_OR
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_XOR
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN_OR_EQUAL
            | DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN_OR_EQUAL
            | DML_OPERATOR_ELEMENT_WISE_BIT_AND
            | DML_OPERATOR_ELEMENT_WISE_BIT_OR
            | DML_OPERATOR_ELEMENT_WISE_BIT_XOR
            | DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_LEFT
            | DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_RIGHT => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_BINARY_DESC);
                let op = match od.Type {
                    DML_OPERATOR_ELEMENT_WISE_ADD => BinaryOp::Add,
                    DML_OPERATOR_ELEMENT_WISE_SUBTRACT => BinaryOp::Sub,
                    DML_OPERATOR_ELEMENT_WISE_MULTIPLY => BinaryOp::Mul,
                    DML_OPERATOR_ELEMENT_WISE_DIVIDE => BinaryOp::Div,
                    DML_OPERATOR_ELEMENT_WISE_MIN => BinaryOp::Min,
                    DML_OPERATOR_ELEMENT_WISE_MAX => BinaryOp::Max,
                    DML_OPERATOR_ELEMENT_WISE_MEAN => BinaryOp::Mean,
                    DML_OPERATOR_ELEMENT_WISE_MODULUS_TRUNCATE => BinaryOp::ModTrunc,
                    DML_OPERATOR_ELEMENT_WISE_MODULUS_FLOOR => BinaryOp::ModFloor,
                    DML_OPERATOR_ELEMENT_WISE_ATAN_YX => BinaryOp::AtanYx,
                    DML_OPERATOR_ELEMENT_WISE_DIFFERENCE_SQUARE => BinaryOp::DiffSquare,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_AND => BinaryOp::LogicalAnd,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_EQUALS => BinaryOp::LogicalEq,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN => BinaryOp::LogicalGt,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN => BinaryOp::LogicalLt,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_OR => BinaryOp::LogicalOr,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_XOR => BinaryOp::LogicalXor,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN_OR_EQUAL => BinaryOp::LogicalGe,
                    DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN_OR_EQUAL => BinaryOp::LogicalLe,
                    DML_OPERATOR_ELEMENT_WISE_BIT_AND => BinaryOp::BitAnd,
                    DML_OPERATOR_ELEMENT_WISE_BIT_OR => BinaryOp::BitOr,
                    DML_OPERATOR_ELEMENT_WISE_BIT_XOR => BinaryOp::BitXor,
                    DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_LEFT => BinaryOp::BitShiftLeft,
                    DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_RIGHT => BinaryOp::BitShiftRight,
                    _ => unreachable!(),
                };
                Ok(OpSpec::Binary {
                    op,
                    a: TensorDesc::parse(d.ATensor)?,
                    b: TensorDesc::parse(d.BTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                    fused: None,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_ADD1 => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_ADD1_OPERATOR_DESC);
                Ok(OpSpec::Binary {
                    op: BinaryOp::Add,
                    a: TensorDesc::parse(d.ATensor)?,
                    b: TensorDesc::parse(d.BTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_POW => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_POW_OPERATOR_DESC);
                Ok(OpSpec::Binary {
                    op: BinaryOp::Pow,
                    a: TensorDesc::parse(d.InputTensor)?,
                    b: TensorDesc::parse(d.ExponentTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: read_sb(d.ScaleBias),
                    fused: None,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_IF => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_IF_OPERATOR_DESC);
                Ok(OpSpec::If {
                    cond: TensorDesc::parse(d.ConditionTensor)?,
                    a: TensorDesc::parse(d.ATensor)?,
                    b: TensorDesc::parse(d.BTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }

            // ---- Quantization & Dequantization ----
            DML_OPERATOR_ELEMENT_WISE_QUANTIZE_LINEAR => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_QUANTIZE_LINEAR_OPERATOR_DESC);
                Ok(OpSpec::QuantizeLinear {
                    input: TensorDesc::parse(d.InputTensor)?,
                    scale: TensorDesc::parse(d.ScaleTensor)?,
                    zero_point: TensorDesc::parse_opt(d.ZeroPointTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_DEQUANTIZE_LINEAR => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_DEQUANTIZE_LINEAR_OPERATOR_DESC);
                Ok(OpSpec::DequantizeLinear {
                    input: TensorDesc::parse(d.InputTensor)?,
                    scale: TensorDesc::parse(d.ScaleTensor)?,
                    zero_point: TensorDesc::parse_opt(d.ZeroPointTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_QUANTIZED_LINEAR_ADD => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_QUANTIZED_LINEAR_ADD_OPERATOR_DESC);
                Ok(OpSpec::QLinearAdd {
                    a: TensorDesc::parse(d.ATensor)?,
                    a_scale: TensorDesc::parse(d.AScaleTensor)?,
                    a_zp: TensorDesc::parse_opt(d.AZeroPointTensor)?,
                    b: TensorDesc::parse(d.BTensor)?,
                    b_scale: TensorDesc::parse(d.BScaleTensor)?,
                    b_zp: TensorDesc::parse_opt(d.BZeroPointTensor)?,
                    out_scale: TensorDesc::parse(d.OutputScaleTensor)?,
                    out_zp: TensorDesc::parse_opt(d.OutputZeroPointTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }
            DML_OPERATOR_DYNAMIC_QUANTIZE_LINEAR => {
                let d = rd(od.Desc as *const DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if output.sizes != input.sizes {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::DynamicQuantizeLinear {
                    input,
                    output,
                    out_scale: TensorDesc::parse(d.OutputScaleTensor)?,
                    out_zp: TensorDesc::parse(d.OutputZeroPointTensor)?,
                })
            }
            DML_OPERATOR_QUANTIZE | DML_OPERATOR_DEQUANTIZE => {
                let d = rd(od.Desc as *const DML_QUANTIZE_OPERATOR_DESC);
                let expected_qcnt = match d.QuantizationType {
                    DML_QUANTIZATION_TYPE_NONE => 0usize,
                    DML_QUANTIZATION_TYPE_SCALE => 1usize,
                    DML_QUANTIZATION_TYPE_SCALE_ZERO_POINT => 2usize,
                    _ => return Err(E_INVALIDARG),
                };
                let qcnt = d.QuantizationTensorCount as usize;
                if qcnt != expected_qcnt || (qcnt > 0 && d.QuantizationTensors.is_null()) {
                    return Err(E_INVALIDARG);
                }
                let mut quant_tensors = Vec::with_capacity(qcnt);
                for i in 0..qcnt {
                    quant_tensors.push(TensorDesc::parse(d.QuantizationTensors.add(i))?);
                }
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if od.Type == DML_OPERATOR_QUANTIZE {
                    Ok(OpSpec::Quantize { input, quant_type: d.QuantizationType, quant_tensors, output })
                } else {
                    Ok(OpSpec::Dequantize { input, quant_type: d.QuantizationType, quant_tensors, output })
                }
            }

            // ---- Activations ----
            DML_OPERATOR_ACTIVATION_IDENTITY
            | DML_OPERATOR_ACTIVATION_RELU
            | DML_OPERATOR_ACTIVATION_SIGMOID
            | DML_OPERATOR_ACTIVATION_TANH
            | DML_OPERATOR_ACTIVATION_SOFTSIGN
            | DML_OPERATOR_ACTIVATION_GELU => {
                let d = rd(od.Desc as *const DML_SIMPLE_UNARY_DESC);
                let act = match od.Type {
                    DML_OPERATOR_ACTIVATION_IDENTITY => FusedAct::Identity,
                    DML_OPERATOR_ACTIVATION_RELU => FusedAct::Relu,
                    DML_OPERATOR_ACTIVATION_SIGMOID => FusedAct::Sigmoid,
                    DML_OPERATOR_ACTIVATION_TANH => FusedAct::Tanh,
                    DML_OPERATOR_ACTIVATION_SOFTSIGN => FusedAct::Softsign,
                    DML_OPERATOR_ACTIVATION_GELU => FusedAct::Gelu,
                    _ => unreachable!(),
                };
                Ok(OpSpec::Unary {
                    op: UnaryOp::Activation(act),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                })
            }
            DML_OPERATOR_ACTIVATION_LEAKY_RELU
            | DML_OPERATOR_ACTIVATION_ELU
            | DML_OPERATOR_ACTIVATION_SOFTPLUS
            | DML_OPERATOR_ACTIVATION_THRESHOLDED_RELU
            | DML_OPERATOR_ACTIVATION_CELU
            | DML_OPERATOR_ACTIVATION_SWISH => {
                let d = rd(od.Desc as *const DML_ACTIVATION_ALPHA_DESC);
                let act = match od.Type {
                    DML_OPERATOR_ACTIVATION_LEAKY_RELU => FusedAct::LeakyRelu(d.Alpha),
                    DML_OPERATOR_ACTIVATION_ELU => FusedAct::Elu(d.Alpha),
                    DML_OPERATOR_ACTIVATION_SOFTPLUS => FusedAct::Softplus(d.Alpha),
                    DML_OPERATOR_ACTIVATION_THRESHOLDED_RELU => FusedAct::ThresholdedRelu(d.Alpha),
                    DML_OPERATOR_ACTIVATION_CELU => FusedAct::Celu(d.Alpha),
                    DML_OPERATOR_ACTIVATION_SWISH => FusedAct::Swish(d.Alpha),
                    _ => unreachable!(),
                };
                Ok(OpSpec::Unary {
                    op: UnaryOp::Activation(act),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                })
            }
            DML_OPERATOR_ACTIVATION_LINEAR
            | DML_OPERATOR_ACTIVATION_HARD_SIGMOID
            | DML_OPERATOR_ACTIVATION_SCALED_ELU
            | DML_OPERATOR_ACTIVATION_SCALED_TANH
            | DML_OPERATOR_ACTIVATION_PARAMETRIC_SOFTPLUS
            | DML_OPERATOR_ACTIVATION_SHRINK
            | DML_OPERATOR_ACTIVATION_HARD_SWISH => {
                let d = rd(od.Desc as *const DML_ACTIVATION_ALPHA_BETA_DESC);
                let act = match od.Type {
                    DML_OPERATOR_ACTIVATION_LINEAR => FusedAct::Linear(d.Alpha, d.Beta),
                    DML_OPERATOR_ACTIVATION_HARD_SIGMOID => FusedAct::HardSigmoid(d.Alpha, d.Beta),
                    DML_OPERATOR_ACTIVATION_SCALED_ELU => FusedAct::ScaledElu(d.Alpha, d.Beta),
                    DML_OPERATOR_ACTIVATION_SCALED_TANH => FusedAct::ScaledTanh(d.Alpha, d.Beta),
                    DML_OPERATOR_ACTIVATION_PARAMETRIC_SOFTPLUS => FusedAct::ParametricSoftplus(d.Alpha, d.Beta),
                    DML_OPERATOR_ACTIVATION_SHRINK => FusedAct::Shrink(d.Alpha, d.Beta),
                    DML_OPERATOR_ACTIVATION_HARD_SWISH => FusedAct::HardSwish(d.Alpha, d.Beta),
                    _ => unreachable!(),
                };
                Ok(OpSpec::Unary {
                    op: UnaryOp::Activation(act),
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    scale_bias: None,
                })
            }
            DML_OPERATOR_ACTIVATION_PARAMETERIZED_RELU => {
                let d = rd(od.Desc as *const DML_ACTIVATION_PRELU_DESC);
                Ok(OpSpec::PRelu {
                    input: TensorDesc::parse(d.InputTensor)?,
                    slope: TensorDesc::parse(d.SlopeTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }
            DML_OPERATOR_ACTIVATION_SOFTMAX
            | DML_OPERATOR_ACTIVATION_LOG_SOFTMAX
            | DML_OPERATOR_ACTIVATION_HARDMAX => {
                let d = rd(od.Desc as *const DML_SIMPLE_UNARY_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let last = input.sizes.len() - 1;
                let mode = match od.Type {
                    DML_OPERATOR_ACTIVATION_SOFTMAX => SoftmaxMode::Softmax,
                    DML_OPERATOR_ACTIVATION_LOG_SOFTMAX => SoftmaxMode::LogSoftmax,
                    _ => SoftmaxMode::Hardmax,
                };
                Ok(OpSpec::Softmax { input, output, axes: vec![last], mode })
            }
            DML_OPERATOR_ACTIVATION_SOFTMAX1
            | DML_OPERATOR_ACTIVATION_LOG_SOFTMAX1
            | DML_OPERATOR_ACTIVATION_HARDMAX1 => {
                let d = rd(od.Desc as *const DML_ACTIVATION_SOFTMAX1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let axes = read_axes(d.Axes, d.AxisCount, input.sizes.len())?;
                let mode = match od.Type {
                    DML_OPERATOR_ACTIVATION_SOFTMAX1 => SoftmaxMode::Softmax,
                    DML_OPERATOR_ACTIVATION_LOG_SOFTMAX1 => SoftmaxMode::LogSoftmax,
                    _ => SoftmaxMode::Hardmax,
                };
                Ok(OpSpec::Softmax { input, output, axes, mode })
            }

            // ---- GEMM & Matrix Multiply ----
            DML_OPERATOR_GEMM => {
                let d = rd(od.Desc as *const DML_GEMM_OPERATOR_DESC);
                let a = TensorDesc::parse(d.ATensor)?;
                let b = TensorDesc::parse(d.BTensor)?;
                let c = TensorDesc::parse_opt(d.CTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if a.sizes.len() < 2 || b.sizes.len() < 2 || output.sizes.len() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Gemm {
                    a,
                    b,
                    c,
                    output,
                    trans_a: d.TransA == DML_MATRIX_TRANSFORM_TRANSPOSE,
                    trans_b: d.TransB == DML_MATRIX_TRANSFORM_TRANSPOSE,
                    alpha: d.Alpha,
                    beta: d.Beta,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_MATRIX_MULTIPLY_INTEGER => {
                let d = rd(od.Desc as *const DML_MATRIX_MULTIPLY_INTEGER_OPERATOR_DESC);
                let a = TensorDesc::parse(d.ATensor)?;
                let b = TensorDesc::parse(d.BTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if a.sizes.len() < 2 || b.sizes.len() < 2 || output.sizes.len() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::MatMulInt {
                    a,
                    a_zp: TensorDesc::parse_opt(d.AZeroPointTensor)?,
                    b,
                    b_zp: TensorDesc::parse_opt(d.BZeroPointTensor)?,
                    output,
                })
            }
            DML_OPERATOR_QUANTIZED_LINEAR_MATRIX_MULTIPLY => {
                let d = rd(od.Desc as *const DML_QUANTIZED_LINEAR_MATRIX_MULTIPLY_OPERATOR_DESC);
                let a = TensorDesc::parse(d.ATensor)?;
                let b = TensorDesc::parse(d.BTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if a.sizes.len() < 2 || b.sizes.len() < 2 || output.sizes.len() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::QLinearMatMul {
                    a,
                    a_scale: TensorDesc::parse(d.AScaleTensor)?,
                    a_zp: TensorDesc::parse_opt(d.AZeroPointTensor)?,
                    b,
                    b_scale: TensorDesc::parse(d.BScaleTensor)?,
                    b_zp: TensorDesc::parse_opt(d.BZeroPointTensor)?,
                    out_scale: TensorDesc::parse(d.OutputScaleTensor)?,
                    out_zp: TensorDesc::parse_opt(d.OutputZeroPointTensor)?,
                    output,
                })
            }
            DML_OPERATOR_MATRIX_MULTIPLY_INTEGER_TO_FLOAT => {
                let d = rd(od.Desc as *const DML_MATRIX_MULTIPLY_INTEGER_TO_FLOAT_OPERATOR_DESC);
                let a = TensorDesc::parse(d.ATensor)?;
                let b = TensorDesc::parse(d.BTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if a.sizes.len() < 2 || b.sizes.len() < 2 || output.sizes.len() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::MatMulIntToFloat {
                    a,
                    a_scale: TensorDesc::parse(d.AScaleTensor)?,
                    a_zp: TensorDesc::parse_opt(d.AZeroPointTensor)?,
                    b,
                    b_scale: TensorDesc::parse(d.BScaleTensor)?,
                    b_zp: TensorDesc::parse_opt(d.BZeroPointTensor)?,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    output,
                })
            }

            // ---- Convolution ----
            DML_OPERATOR_CONVOLUTION => {
                let d = rd(od.Desc as *const DML_CONVOLUTION_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let filter = TensorDesc::parse(d.FilterTensor)?;
                let bias = TensorDesc::parse_opt(d.BiasTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0
                    || sdim > 3
                    || input.sizes.len() != sdim + 2
                    || filter.sizes.len() != sdim + 2
                    || output.sizes.len() != sdim + 2
                {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let dilations = read_u32_vec(d.Dilations, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let _ = read_u32_vec(d.EndPadding, sdim, 0)?;
                if strides.iter().any(|&s| s == 0) || dilations.iter().any(|&s| s == 0) || d.GroupCount == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Convolution {
                    input,
                    filter,
                    bias,
                    output,
                    mode: d.Mode,
                    direction: d.Direction,
                    strides,
                    dilations,
                    start_pad,
                    group_count: d.GroupCount,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_CONVOLUTION_INTEGER => {
                let d = rd(od.Desc as *const DML_CONVOLUTION_INTEGER_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let filter = TensorDesc::parse(d.FilterTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0 || sdim > 3 || input.sizes.len() != sdim + 2 || filter.sizes.len() != sdim + 2 || output.sizes.len() != sdim + 2 {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let dilations = read_u32_vec(d.Dilations, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let _ = read_u32_vec(d.EndPadding, sdim, 0)?;
                if strides.iter().any(|&s| s == 0) || dilations.iter().any(|&s| s == 0) || d.GroupCount == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ConvInt {
                    input,
                    in_zp: TensorDesc::parse_opt(d.InputZeroPointTensor)?,
                    filter,
                    flt_zp: TensorDesc::parse_opt(d.FilterZeroPointTensor)?,
                    output,
                    strides,
                    dilations,
                    start_pad,
                    group_count: d.GroupCount,
                })
            }
            DML_OPERATOR_QUANTIZED_LINEAR_CONVOLUTION => {
                let d = rd(od.Desc as *const DML_QUANTIZED_LINEAR_CONVOLUTION_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let filter = TensorDesc::parse(d.FilterTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0 || sdim > 3 || input.sizes.len() != sdim + 2 || filter.sizes.len() != sdim + 2 || output.sizes.len() != sdim + 2 {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let dilations = read_u32_vec(d.Dilations, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let _ = read_u32_vec(d.EndPadding, sdim, 0)?;
                if strides.iter().any(|&s| s == 0) || dilations.iter().any(|&s| s == 0) || d.GroupCount == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::QLinearConv {
                    input,
                    in_scale: TensorDesc::parse(d.InputScaleTensor)?,
                    in_zp: TensorDesc::parse_opt(d.InputZeroPointTensor)?,
                    filter,
                    flt_scale: TensorDesc::parse(d.FilterScaleTensor)?,
                    flt_zp: TensorDesc::parse_opt(d.FilterZeroPointTensor)?,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    out_scale: TensorDesc::parse(d.OutputScaleTensor)?,
                    out_zp: TensorDesc::parse_opt(d.OutputZeroPointTensor)?,
                    output,
                    strides,
                    dilations,
                    start_pad,
                    group_count: d.GroupCount,
                })
            }

            // ---- Pooling & ROI ----
            DML_OPERATOR_AVERAGE_POOLING | DML_OPERATOR_AVERAGE_POOLING1 => {
                let (in_p, out_p, dim_c, st_p, win_p, sp_p, ep_p, dil_p, inc) = if od.Type == DML_OPERATOR_AVERAGE_POOLING {
                    let d = rd(od.Desc as *const DML_AVERAGE_POOLING_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, std::ptr::null(), d.IncludePadding)
                } else {
                    let d = rd(od.Desc as *const DML_AVERAGE_POOLING1_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, d.Dilations, d.IncludePadding)
                };
                let input = TensorDesc::parse(in_p)?;
                let output = TensorDesc::parse(out_p)?;
                let sdim = dim_c as usize;
                if sdim == 0 || sdim > 3 || input.sizes.len() < sdim + 2 || output.sizes.len() != input.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(st_p, sdim, 1)?;
                let window = read_u32_vec(win_p, sdim, 1)?;
                let start_pad = read_u32_vec(sp_p, sdim, 0)?;
                let _ = read_u32_vec(ep_p, sdim, 0)?;
                let dilations = read_u32_vec(dil_p, sdim, 1)?;
                if strides.iter().any(|&v| v == 0) || window.iter().any(|&v| v == 0) || dilations.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::AvgPool {
                    input,
                    output,
                    strides,
                    window,
                    start_pad,
                    dilations,
                    include_padding: inc != 0,
                })
            }
            DML_OPERATOR_QUANTIZED_LINEAR_AVERAGE_POOLING => {
                let d = rd(od.Desc as *const DML_QUANTIZED_LINEAR_AVERAGE_POOLING_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0 || sdim > 3 || input.sizes.len() < sdim + 2 || output.sizes.len() != input.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let window = read_u32_vec(d.WindowSize, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let _ = read_u32_vec(d.EndPadding, sdim, 0)?;
                let dilations = read_u32_vec(d.Dilations, sdim, 1)?;
                if strides.iter().any(|&v| v == 0) || window.iter().any(|&v| v == 0) || dilations.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::QLinearAvgPool {
                    input,
                    in_scale: TensorDesc::parse(d.InputScaleTensor)?,
                    in_zp: TensorDesc::parse_opt(d.InputZeroPointTensor)?,
                    out_scale: TensorDesc::parse(d.OutputScaleTensor)?,
                    out_zp: TensorDesc::parse_opt(d.OutputZeroPointTensor)?,
                    output,
                    strides,
                    window,
                    start_pad,
                    dilations,
                    include_padding: d.IncludePadding != 0,
                })
            }
            DML_OPERATOR_LP_POOLING | DML_OPERATOR_LP_POOLING1 => {
                let (in_p, out_p, dim_c, st_p, win_p, sp_p, ep_p, dil_p, p_val) = if od.Type == DML_OPERATOR_LP_POOLING {
                    let d = rd(od.Desc as *const DML_LP_POOLING_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, std::ptr::null(), d.P)
                } else {
                    let d = rd(od.Desc as *const DML_LP_POOLING1_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, d.Dilations, d.P)
                };
                let input = TensorDesc::parse(in_p)?;
                let output = TensorDesc::parse(out_p)?;
                let sdim = dim_c as usize;
                if sdim == 0 || sdim > 3 || input.sizes.len() < sdim + 2 || output.sizes.len() != input.sizes.len() || p_val == 0 {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(st_p, sdim, 1)?;
                let window = read_u32_vec(win_p, sdim, 1)?;
                let start_pad = read_u32_vec(sp_p, sdim, 0)?;
                let _ = read_u32_vec(ep_p, sdim, 0)?;
                let dilations = read_u32_vec(dil_p, sdim, 1)?;
                if strides.iter().any(|&v| v == 0) || window.iter().any(|&v| v == 0) || dilations.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::LpPool {
                    input,
                    output,
                    strides,
                    window,
                    start_pad,
                    dilations,
                    p: p_val,
                })
            }
            DML_OPERATOR_MAX_POOLING | DML_OPERATOR_MAX_POOLING1 | DML_OPERATOR_MAX_POOLING2 => {
                let (in_p, out_p, idx_p, dim_c, st_p, win_p, sp_p, ep_p, dil_p) = match od.Type {
                    DML_OPERATOR_MAX_POOLING => {
                        let d = rd(od.Desc as *const DML_MAX_POOLING_OPERATOR_DESC);
                        (d.InputTensor, d.OutputTensor, std::ptr::null(), d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, std::ptr::null())
                    }
                    DML_OPERATOR_MAX_POOLING1 => {
                        let d = rd(od.Desc as *const DML_MAX_POOLING1_OPERATOR_DESC);
                        (d.InputTensor, d.OutputTensor, d.OutputIndicesTensor, d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, std::ptr::null())
                    }
                    _ => {
                        let d = rd(od.Desc as *const DML_MAX_POOLING2_OPERATOR_DESC);
                        (d.InputTensor, d.OutputTensor, d.OutputIndicesTensor, d.DimensionCount, d.Strides, d.WindowSize, d.StartPadding, d.EndPadding, d.Dilations)
                    }
                };
                let input = TensorDesc::parse(in_p)?;
                let output = TensorDesc::parse(out_p)?;
                let output_indices = TensorDesc::parse_opt(idx_p)?;
                let sdim = dim_c as usize;
                if sdim == 0
                    || sdim > 3
                    || input.sizes.len() < sdim + 2
                    || output.sizes.len() != input.sizes.len()
                    || output_indices.as_ref().is_some_and(|idx| idx.sizes.len() != output.sizes.len())
                {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(st_p, sdim, 1)?;
                let window = read_u32_vec(win_p, sdim, 1)?;
                let start_pad = read_u32_vec(sp_p, sdim, 0)?;
                let _ = read_u32_vec(ep_p, sdim, 0)?;
                let dilations = read_u32_vec(dil_p, sdim, 1)?;
                if strides.iter().any(|&v| v == 0) || window.iter().any(|&v| v == 0) || dilations.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::MaxPool {
                    input,
                    output,
                    has_indices_slot: od.Type != DML_OPERATOR_MAX_POOLING,
                    output_indices,
                    strides,
                    window,
                    start_pad,
                    dilations,
                })
            }
            DML_OPERATOR_MAX_UNPOOLING => {
                let d = rd(od.Desc as *const DML_MAX_UNPOOLING_OPERATOR_DESC);
                Ok(OpSpec::MaxUnpool {
                    input: TensorDesc::parse(d.InputTensor)?,
                    indices: TensorDesc::parse(d.IndicesTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }
            DML_OPERATOR_ROI_POOLING => {
                let d = rd(od.Desc as *const DML_ROI_POOLING_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let rois = TensorDesc::parse(d.ROITensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if input.sizes.len() != 4 || output.sizes.len() != 4 || d.PooledSize.Width == 0 || d.PooledSize.Height == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::RoiPool {
                    input,
                    rois,
                    output,
                    spatial_scale: d.SpatialScale,
                    pooled_w: d.PooledSize.Width,
                    pooled_h: d.PooledSize.Height,
                })
            }
            DML_OPERATOR_ROI_ALIGN => {
                let d = rd(od.Desc as *const DML_ROI_ALIGN_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if input.sizes.len() != 4
                    || output.sizes.len() != 4
                    || d.MinimumSamplesPerOutput == 0
                    || d.MaximumSamplesPerOutput == 0
                    || d.MinimumSamplesPerOutput > d.MaximumSamplesPerOutput
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::RoiAlign {
                    input,
                    rois: TensorDesc::parse(d.ROITensor)?,
                    batch_indices: TensorDesc::parse(d.BatchIndicesTensor)?,
                    output,
                    reduction_func: d.ReductionFunction,
                    interp_mode: d.InterpolationMode,
                    spatial_scale_x: d.SpatialScaleX,
                    spatial_scale_y: d.SpatialScaleY,
                    input_pixel_offset: 0.0,
                    output_pixel_offset: 0.5,
                    oob_value: d.OutOfBoundsInputValue,
                    min_samples: d.MinimumSamplesPerOutput,
                    max_samples: d.MaximumSamplesPerOutput,
                    align_corners: false,
                })
            }
            DML_OPERATOR_ROI_ALIGN1 => {
                let d = rd(od.Desc as *const DML_ROI_ALIGN1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if input.sizes.len() != 4
                    || output.sizes.len() != 4
                    || d.MinimumSamplesPerOutput == 0
                    || d.MaximumSamplesPerOutput == 0
                    || d.MinimumSamplesPerOutput > d.MaximumSamplesPerOutput
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::RoiAlign {
                    input,
                    rois: TensorDesc::parse(d.ROITensor)?,
                    batch_indices: TensorDesc::parse(d.BatchIndicesTensor)?,
                    output,
                    reduction_func: d.ReductionFunction,
                    interp_mode: d.InterpolationMode,
                    spatial_scale_x: d.SpatialScaleX,
                    spatial_scale_y: d.SpatialScaleY,
                    input_pixel_offset: d.InputPixelOffset,
                    output_pixel_offset: d.OutputPixelOffset,
                    oob_value: d.OutOfBoundsInputValue,
                    min_samples: d.MinimumSamplesPerOutput,
                    max_samples: d.MaximumSamplesPerOutput,
                    align_corners: d.AlignRegionsToCorners != 0,
                })
            }

            // ---- Shape, Layout, Sampling, Gather/Scatter, Generation ----
            DML_OPERATOR_CAST => {
                let d = rd(od.Desc as *const DML_SIMPLE_UNARY_DESC);
                Ok(OpSpec::Cast {
                    input: TensorDesc::parse(d.InputTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                })
            }
            DML_OPERATOR_JOIN => {
                let d = rd(od.Desc as *const DML_JOIN_OPERATOR_DESC);
                if d.InputCount == 0 || d.InputTensors.is_null() {
                    return Err(E_INVALIDARG);
                }
                let output = TensorDesc::parse(d.OutputTensor)?;
                let axis = d.Axis as usize;
                if axis >= output.sizes.len() || d.InputCount > output.sizes[axis] {
                    return Err(E_INVALIDARG);
                }
                let mut inputs = Vec::with_capacity(d.InputCount as usize);
                for i in 0..d.InputCount as usize {
                    let td = TensorDesc::parse(d.InputTensors.add(i))?;
                    if td.sizes.len() != output.sizes.len() {
                        return Err(E_INVALIDARG);
                    }
                    inputs.push(td);
                }
                Ok(OpSpec::Join { inputs, output, axis })
            }
            DML_OPERATOR_SPLIT => {
                let d = rd(od.Desc as *const DML_SPLIT_OPERATOR_DESC);
                if d.OutputCount == 0 || d.OutputTensors.is_null() {
                    return Err(E_INVALIDARG);
                }
                let input = TensorDesc::parse(d.InputTensor)?;
                let axis = d.Axis as usize;
                if axis >= input.sizes.len() || d.OutputCount > input.sizes[axis] {
                    return Err(E_INVALIDARG);
                }
                let mut outputs = Vec::with_capacity(d.OutputCount as usize);
                for i in 0..d.OutputCount as usize {
                    let td = TensorDesc::parse(d.OutputTensors.add(i))?;
                    if td.sizes.len() != input.sizes.len() {
                        return Err(E_INVALIDARG);
                    }
                    outputs.push(td);
                }
                Ok(OpSpec::Split { input, outputs, axis })
            }
            DML_OPERATOR_SLICE => {
                let d = rd(od.Desc as *const DML_SLICE_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let offsets = read_u32_vec(d.Offsets, n, 0)?;
                let sizes = read_u32_vec(d.Sizes, n, 1)?;
                let strides_u = read_u32_vec(d.Strides, n, 1)?;
                if strides_u.iter().any(|&s| s == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Slice {
                    input,
                    output,
                    offsets,
                    sizes,
                    strides: strides_u.into_iter().map(|s| s as i32).collect(),
                })
            }
            DML_OPERATOR_SLICE1 => {
                let d = rd(od.Desc as *const DML_SLICE1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let offsets = read_u32_vec(d.InputWindowOffsets, n, 0)?;
                let sizes = read_u32_vec(d.InputWindowSizes, n, 1)?;
                let strides = read_i32_vec(d.InputWindowStrides, n, 1)?;
                if strides.iter().any(|&s| s == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Slice { input, output, offsets, sizes, strides })
            }
            DML_OPERATOR_PADDING => {
                let d = rd(od.Desc as *const DML_PADDING_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() || d.PaddingMode > DML_PADDING_MODE_WRAP {
                    return Err(E_INVALIDARG);
                }
                let start_pad = read_u32_vec(d.StartPadding, n, 0)?;
                let _ = read_u32_vec(d.EndPadding, n, 0)?;
                Ok(OpSpec::Padding {
                    input,
                    output,
                    mode: d.PaddingMode,
                    pad_value: d.PaddingValue as f64,
                    start_pad,
                })
            }
            DML_OPERATOR_PADDING1 => {
                let d = rd(od.Desc as *const DML_PADDING1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() || d.PaddingMode > DML_PADDING_MODE_WRAP {
                    return Err(E_INVALIDARG);
                }
                let pad_value = if d.PaddingMode == DML_PADDING_MODE_CONSTANT {
                    scalar_to_f64(d.PaddingValueDataType, d.PaddingValue)?
                } else {
                    0.0
                };
                let start_pad = read_u32_vec(d.StartPadding, n, 0)?;
                let _ = read_u32_vec(d.EndPadding, n, 0)?;
                Ok(OpSpec::Padding { input, output, mode: d.PaddingMode, pad_value, start_pad })
            }
            DML_OPERATOR_VALUE_SCALE_2D => {
                let d = rd(od.Desc as *const DML_VALUE_SCALE_2D_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if input.sizes.len() != 4 || output.sizes.len() != 4 {
                    return Err(E_INVALIDARG);
                }
                let c_in = input.sizes[1];
                if d.Bias.is_null() {
                    if d.ChannelCount != 0 && d.ChannelCount != c_in {
                        return Err(E_INVALIDARG);
                    }
                } else if d.ChannelCount != c_in {
                    return Err(E_INVALIDARG);
                }
                let bias = if d.Bias.is_null() {
                    Vec::new()
                } else {
                    read_f32_vec(d.Bias, d.ChannelCount as usize, 0.0)?
                };
                Ok(OpSpec::ValueScale2d { input, output, scale: d.Scale, bias })
            }
            DML_OPERATOR_UPSAMPLE_2D => {
                let d = rd(od.Desc as *const DML_UPSAMPLE_2D_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if input.sizes.len() != 4 || output.sizes.len() != 4 || d.ScaleSize.Width == 0 || d.ScaleSize.Height == 0 {
                    return Err(E_INVALIDARG);
                }
                let scales = vec![1.0, 1.0, d.ScaleSize.Height as f32, d.ScaleSize.Width as f32];
                let (in_off, out_off) = if d.InterpolationMode == DML_INTERPOLATION_MODE_LINEAR {
                    (vec![0.5; 4], vec![-0.5; 4])
                } else {
                    (vec![0.0; 4], vec![0.0; 4])
                };
                Ok(OpSpec::Resample {
                    input,
                    output,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: DML_AXIS_DIRECTION_DECREASING,
                    scales,
                    in_offsets: in_off,
                    out_offsets: out_off,
                    antialiased: false,
                })
            }
            DML_OPERATOR_RESAMPLE => {
                let d = rd(od.Desc as *const DML_RESAMPLE_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.ScaleCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let scales = read_resample_scales(d.Scales, n)?;
                let (in_off, out_off) = if d.InterpolationMode == DML_INTERPOLATION_MODE_LINEAR {
                    (vec![0.5; n], vec![-0.5; n])
                } else {
                    (vec![0.0; n], vec![0.0; n])
                };
                Ok(OpSpec::Resample {
                    input,
                    output,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: DML_AXIS_DIRECTION_DECREASING,
                    scales,
                    in_offsets: in_off,
                    out_offsets: out_off,
                    antialiased: false,
                })
            }
            DML_OPERATOR_RESAMPLE1 => {
                let d = rd(od.Desc as *const DML_RESAMPLE1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Resample {
                    input,
                    output,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: DML_AXIS_DIRECTION_DECREASING,
                    scales: read_resample_scales(d.Scales, n)?,
                    in_offsets: read_f32_vec(d.InputPixelOffsets, n, 0.5)?,
                    out_offsets: read_f32_vec(d.OutputPixelOffsets, n, -0.5)?,
                    antialiased: false,
                })
            }
            DML_OPERATOR_RESAMPLE2 => {
                let d = rd(od.Desc as *const DML_RESAMPLE2_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Resample {
                    input,
                    output,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: d.RoundingDirection,
                    scales: read_resample_scales(d.Scales, n)?,
                    in_offsets: read_f32_vec(d.InputPixelOffsets, n, 0.5)?,
                    out_offsets: read_f32_vec(d.OutputPixelOffsets, n, -0.5)?,
                    antialiased: false,
                })
            }
            DML_OPERATOR_RESAMPLE3 => {
                let d = rd(od.Desc as *const DML_RESAMPLE3_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Resample {
                    input,
                    output,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: d.RoundingDirection,
                    scales: read_resample_scales(d.Scales, n)?,
                    in_offsets: read_f32_vec(d.InputPixelOffsets, n, 0.5)?,
                    out_offsets: read_f32_vec(d.OutputPixelOffsets, n, -0.5)?,
                    antialiased: d.Antialiased != 0,
                })
            }
            DML_OPERATOR_GATHER => {
                let d = rd(od.Desc as *const DML_GATHER_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let axis = d.Axis as usize;
                let index_dims = d.IndexDimensions as usize;
                if axis >= input.sizes.len()
                    || index_dims > indices.sizes.len()
                    || output.sizes.len() < input.sizes.len() - 1 - axis
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Gather { input, indices, output, axis, index_dims })
            }
            DML_OPERATOR_GATHER_ELEMENTS => {
                let d = rd(od.Desc as *const DML_GATHER_ELEMENTS_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if (d.Axis as usize) >= input.sizes.len()
                    || indices.sizes.len() != input.sizes.len()
                    || output.sizes.len() != input.sizes.len()
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::GatherElements { input, indices, output, axis: d.Axis as usize })
            }
            DML_OPERATOR_GATHER_ND => {
                let d = rd(od.Desc as *const DML_GATHER_ND_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let input_dims = d.InputDimensionCount as usize;
                let indices_dims = d.IndicesDimensionCount as usize;
                let k = indices.sizes[indices.sizes.len() - 1] as usize;
                if input_dims == 0
                    || input_dims > input.sizes.len()
                    || indices_dims == 0
                    || indices_dims > indices.sizes.len()
                    || k > input_dims
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::GatherNd { input, indices, output, input_dims, indices_dims, batch_dims: 0 })
            }
            DML_OPERATOR_GATHER_ND1 => {
                let d = rd(od.Desc as *const DML_GATHER_ND1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let input_dims = d.InputDimensionCount as usize;
                let indices_dims = d.IndicesDimensionCount as usize;
                let batch_dims = d.BatchDimensionCount as usize;
                let k = indices.sizes[indices.sizes.len() - 1] as usize;
                if input_dims == 0
                    || input_dims > input.sizes.len()
                    || indices_dims == 0
                    || indices_dims > indices.sizes.len()
                    || batch_dims >= indices_dims
                    || batch_dims.checked_add(k).is_none_or(|s| s > input_dims)
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::GatherNd { input, indices, output, input_dims, indices_dims, batch_dims })
            }
            DML_OPERATOR_SCATTER_ELEMENTS => {
                let d = rd(od.Desc as *const DML_SCATTER_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let updates = TensorDesc::parse(d.UpdatesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if (d.Axis as usize) >= input.sizes.len()
                    || indices.sizes.len() != input.sizes.len()
                    || updates.sizes.len() != input.sizes.len()
                    || output.sizes.len() != input.sizes.len()
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ScatterElements { input, indices, updates, output, axis: d.Axis as usize })
            }
            DML_OPERATOR_SCATTER_ND => {
                let d = rd(od.Desc as *const DML_SCATTER_ND_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let updates = TensorDesc::parse(d.UpdatesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let input_dims = d.InputDimensionCount as usize;
                let indices_dims = d.IndicesDimensionCount as usize;
                let k = indices.sizes[indices.sizes.len() - 1] as usize;
                if input_dims == 0
                    || input_dims > input.sizes.len()
                    || input_dims > output.sizes.len()
                    || indices_dims == 0
                    || indices_dims > indices.sizes.len()
                    || k > input_dims
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ScatterNd { input, indices, updates, output, input_dims, indices_dims })
            }
            DML_OPERATOR_SPACE_TO_DEPTH | DML_OPERATOR_SPACE_TO_DEPTH1 => {
                let (in_p, out_p, bs, order) = if od.Type == DML_OPERATOR_SPACE_TO_DEPTH {
                    let d = rd(od.Desc as *const DML_SPACE_TO_DEPTH_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.BlockSize, DML_DEPTH_SPACE_ORDER_DEPTH_COLUMN_ROW)
                } else {
                    let d = rd(od.Desc as *const DML_SPACE_TO_DEPTH1_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.BlockSize, d.Order)
                };
                let input = TensorDesc::parse(in_p)?;
                let output = TensorDesc::parse(out_p)?;
                if input.sizes.len() != 4 || output.sizes.len() != 4 || bs == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::SpaceToDepth { input, output, block_size: bs as usize, order })
            }
            DML_OPERATOR_DEPTH_TO_SPACE | DML_OPERATOR_DEPTH_TO_SPACE1 => {
                let (in_p, out_p, bs, order) = if od.Type == DML_OPERATOR_DEPTH_TO_SPACE {
                    let d = rd(od.Desc as *const DML_DEPTH_TO_SPACE_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.BlockSize, DML_DEPTH_SPACE_ORDER_DEPTH_COLUMN_ROW)
                } else {
                    let d = rd(od.Desc as *const DML_DEPTH_TO_SPACE1_OPERATOR_DESC);
                    (d.InputTensor, d.OutputTensor, d.BlockSize, d.Order)
                };
                let input = TensorDesc::parse(in_p)?;
                let output = TensorDesc::parse(out_p)?;
                if input.sizes.len() != 4 || output.sizes.len() != 4 || bs == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::DepthToSpace { input, output, block_size: bs as usize, order })
            }
            DML_OPERATOR_TILE => {
                let d = rd(od.Desc as *const DML_TILE_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let n = d.RepeatsCount as usize;
                if n != input.sizes.len() || n != output.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let repeats = read_u32_vec(d.Repeats, n, 1)?;
                for d_i in 0..n {
                    if repeats[d_i] == 0 || input.sizes[d_i].checked_mul(repeats[d_i]) != Some(output.sizes[d_i]) {
                        return Err(E_INVALIDARG);
                    }
                }
                Ok(OpSpec::Tile { input, output })
            }
            DML_OPERATOR_TOP_K | DML_OPERATOR_TOP_K1 => {
                let (in_p, val_p, idx_p, axis, k, dir) = if od.Type == DML_OPERATOR_TOP_K {
                    let d = rd(od.Desc as *const DML_TOP_K_OPERATOR_DESC);
                    (d.InputTensor, d.OutputValueTensor, d.OutputIndexTensor, d.Axis, d.K, DML_AXIS_DIRECTION_DECREASING)
                } else {
                    let d = rd(od.Desc as *const DML_TOP_K1_OPERATOR_DESC);
                    (d.InputTensor, d.OutputValueTensor, d.OutputIndexTensor, d.Axis, d.K, d.AxisDirection)
                };
                let input = TensorDesc::parse(in_p)?;
                if (axis as usize) >= input.sizes.len() || k == 0 || k > input.sizes[axis as usize] {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::TopK {
                    input,
                    out_values: TensorDesc::parse(val_p)?,
                    out_indices: TensorDesc::parse(idx_p)?,
                    axis: axis as usize,
                    k: k as usize,
                    direction: dir,
                })
            }
            DML_OPERATOR_ARGMIN | DML_OPERATOR_ARGMAX => {
                let d = rd(od.Desc as *const DML_ARGMIN_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if output.sizes.len() != input.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let axes = read_axes(d.Axes, d.AxisCount, input.sizes.len())?;
                Ok(OpSpec::ArgExtremum {
                    input,
                    output,
                    axes,
                    direction: d.AxisDirection,
                    is_max: od.Type == DML_OPERATOR_ARGMAX,
                })
            }
            DML_OPERATOR_REDUCE => {
                let d = rd(od.Desc as *const DML_REDUCE_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if output.sizes.len() != input.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let axes = read_axes(d.Axes, d.AxisCount, input.sizes.len())?;
                Ok(OpSpec::Reduce { func: d.Function, input, output, axes })
            }
            DML_OPERATOR_ONE_HOT => {
                let d = rd(od.Desc as *const DML_ONE_HOT_OPERATOR_DESC);
                let indices = TensorDesc::parse(d.IndicesTensor)?;
                let values = TensorDesc::parse(d.ValuesTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if (d.Axis as usize) >= output.sizes.len() || values.elem_count() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::OneHot { indices, values, output, axis: d.Axis as usize })
            }
            DML_OPERATOR_DIAGONAL_MATRIX => {
                let d = rd(od.Desc as *const DML_DIAGONAL_MATRIX_OPERATOR_DESC);
                let output = TensorDesc::parse(d.OutputTensor)?;
                if output.sizes.len() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::DiagonalMatrix {
                    has_input_slot: false,
                    input: None,
                    output,
                    value: d.Value as f64,
                    diag_begin: d.Offset as i64,
                    diag_end: d.Offset as i64 + 1,
                })
            }
            DML_OPERATOR_DIAGONAL_MATRIX1 => {
                let d = rd(od.Desc as *const DML_DIAGONAL_MATRIX1_OPERATOR_DESC);
                let output = TensorDesc::parse(d.OutputTensor)?;
                if output.sizes.len() < 2 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::DiagonalMatrix {
                    has_input_slot: true,
                    input: TensorDesc::parse_opt(d.InputTensor)?,
                    output,
                    value: scalar_to_f64(d.ValueDataType, d.Value)?,
                    diag_begin: d.DiagonalFillBegin as i64,
                    diag_end: d.DiagonalFillEnd as i64,
                })
            }
            DML_OPERATOR_FILL_VALUE_CONSTANT => {
                let d = rd(od.Desc as *const DML_FILL_VALUE_CONSTANT_OPERATOR_DESC);
                Ok(OpSpec::FillConstant {
                    output: TensorDesc::parse(d.OutputTensor)?,
                    value: scalar_to_f64(d.ValueDataType, d.Value)?,
                })
            }
            DML_OPERATOR_FILL_VALUE_SEQUENCE => {
                let d = rd(od.Desc as *const DML_FILL_VALUE_SEQUENCE_OPERATOR_DESC);
                Ok(OpSpec::FillSequence {
                    output: TensorDesc::parse(d.OutputTensor)?,
                    start: scalar_to_f64(d.ValueDataType, d.ValueStart)?,
                    delta: scalar_to_f64(d.ValueDataType, d.ValueDelta)?,
                })
            }
            DML_OPERATOR_CUMULATIVE_SUMMATION | DML_OPERATOR_CUMULATIVE_PRODUCT => {
                let d = rd(od.Desc as *const DML_CUMULATIVE_SUMMATION_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if (d.Axis as usize) >= input.sizes.len() || output.sizes.len() != input.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Cumulative {
                    input,
                    output,
                    axis: d.Axis as usize,
                    direction: d.AxisDirection,
                    exclusive: d.HasExclusiveSum != 0,
                    is_product: od.Type == DML_OPERATOR_CUMULATIVE_PRODUCT,
                })
            }
            DML_OPERATOR_REVERSE_SUBSEQUENCES => {
                let d = rd(od.Desc as *const DML_REVERSE_SUBSEQUENCES_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let seq_lengths = TensorDesc::parse(d.SequenceLengthsTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if (d.Axis as usize) >= input.sizes.len() || output.sizes.len() != input.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ReverseSubsequences { input, seq_lengths, output, axis: d.Axis as usize })
            }
            DML_OPERATOR_RANDOM_GENERATOR => {
                let d = rd(od.Desc as *const DML_RANDOM_GENERATOR_OPERATOR_DESC);
                if d.Type != DML_RANDOM_GENERATOR_TYPE_PHILOX_4X32_10 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::RandomGenerator {
                    input_state: TensorDesc::parse(d.InputStateTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    output_state: TensorDesc::parse_opt(d.OutputStateTensor)?,
                })
            }
            DML_OPERATOR_NONZERO_COORDINATES => {
                let d = rd(od.Desc as *const DML_NONZERO_COORDINATES_OPERATOR_DESC);
                Ok(OpSpec::NonZeroCoordinates {
                    input: TensorDesc::parse(d.InputTensor)?,
                    out_count: TensorDesc::parse(d.OutputCountTensor)?,
                    out_coords: TensorDesc::parse(d.OutputCoordinatesTensor)?,
                })
            }
            DML_OPERATOR_FOLD | DML_OPERATOR_UNFOLD => {
                let d = rd(od.Desc as *const DML_FOLD_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0 || sdim > 3 {
                    return Err(E_INVALIDARG);
                }
                let window = read_u32_vec(d.WindowSizes, sdim, 1)?;
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let dilations = read_u32_vec(d.Dilations, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let end_pad = read_u32_vec(d.EndPadding, sdim, 0)?;
                if window.iter().any(|&v| v == 0) || strides.iter().any(|&v| v == 0) || dilations.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                if od.Type == DML_OPERATOR_FOLD {
                    Ok(OpSpec::Fold { input, output, window, strides, dilations, start_pad, end_pad })
                } else {
                    Ok(OpSpec::Unfold { input, output, window, strides, dilations, start_pad, end_pad })
                }
            }

            // ---- Normalization ----
            DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION => {
                let d = rd(od.Desc as *const DML_MEAN_VARIANCE_NORMALIZATION_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let rank = input.sizes.len();
                let axes = if d.CrossChannel != 0 {
                    (1..rank).collect()
                } else if rank >= 2 {
                    (2..rank).collect()
                } else {
                    vec![0]
                };
                Ok(OpSpec::Mvn {
                    input,
                    scale: TensorDesc::parse_opt(d.ScaleTensor)?,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    axes,
                    use_mean: true,
                    normalize_variance: d.NormalizeVariance != 0,
                    epsilon: d.Epsilon,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION1 => {
                let d = rd(od.Desc as *const DML_MEAN_VARIANCE_NORMALIZATION1_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let axes = if d.AxisCount > 0 {
                    read_axes(d.Axes, d.AxisCount, input.sizes.len())?
                } else {
                    Vec::new()
                };
                Ok(OpSpec::Mvn {
                    input,
                    scale: TensorDesc::parse_opt(d.ScaleTensor)?,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    axes,
                    use_mean: true,
                    normalize_variance: d.NormalizeVariance != 0,
                    epsilon: d.Epsilon,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION2 => {
                let d = rd(od.Desc as *const DML_MEAN_VARIANCE_NORMALIZATION2_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let axes = if d.AxisCount > 0 {
                    read_axes(d.Axes, d.AxisCount, input.sizes.len())?
                } else {
                    Vec::new()
                };
                Ok(OpSpec::Mvn {
                    input,
                    scale: TensorDesc::parse_opt(d.ScaleTensor)?,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    axes,
                    use_mean: d.UseMean != 0,
                    normalize_variance: d.UseVariance != 0,
                    epsilon: d.Epsilon,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_BATCH_NORMALIZATION => {
                let d = rd(od.Desc as *const DML_BATCH_NORMALIZATION_OPERATOR_DESC);
                Ok(OpSpec::BatchNorm {
                    input: TensorDesc::parse(d.InputTensor)?,
                    mean: TensorDesc::parse(d.MeanTensor)?,
                    variance: TensorDesc::parse(d.VarianceTensor)?,
                    scale: TensorDesc::parse(d.ScaleTensor)?,
                    bias: TensorDesc::parse(d.BiasTensor)?,
                    output: TensorDesc::parse(d.OutputTensor)?,
                    epsilon: d.Epsilon,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_BATCH_NORMALIZATION_TRAINING => {
                let d = rd(od.Desc as *const DML_BATCH_NORMALIZATION_TRAINING_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let out_mean = TensorDesc::parse(d.OutputMeanTensor)?;
                let out_var = TensorDesc::parse(d.OutputVarianceTensor)?;
                if output.sizes.len() != input.sizes.len()
                    || out_mean.sizes.len() != input.sizes.len()
                    || out_var.sizes.len() != input.sizes.len()
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::BatchNormTraining {
                    input,
                    scale: TensorDesc::parse(d.ScaleTensor)?,
                    bias: TensorDesc::parse(d.BiasTensor)?,
                    fused_add: TensorDesc::parse_opt(d.FusedAddTensor)?,
                    output,
                    out_mean,
                    out_var,
                    epsilon: d.Epsilon,
                    fused: FusedAct::parse_opt(d.FusedActivation)?,
                })
            }
            DML_OPERATOR_LOCAL_RESPONSE_NORMALIZATION => {
                let d = rd(od.Desc as *const DML_LOCAL_RESPONSE_NORMALIZATION_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if input.sizes.len() != 4 || output.sizes.len() != 4 || d.LocalSize == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Lrn {
                    input,
                    output,
                    cross_channel: d.CrossChannel != 0,
                    local_size: d.LocalSize,
                    alpha: d.Alpha,
                    beta: d.Beta,
                    bias: d.Bias,
                })
            }
            DML_OPERATOR_LP_NORMALIZATION => {
                let d = rd(od.Desc as *const DML_LP_NORMALIZATION_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                if (d.Axis as usize) >= input.sizes.len() || output.sizes.len() != input.sizes.len() || d.P == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::LpNorm {
                    input,
                    output,
                    axis: d.Axis as usize,
                    epsilon: d.Epsilon,
                    p: d.P,
                })
            }

            // ---- Recurrent & Attention ----
            DML_OPERATOR_RNN => {
                let d = rd(od.Desc as *const DML_RNN_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let weight = TensorDesc::parse(d.WeightTensor)?;
                let recurrence = TensorDesc::parse(d.RecurrenceTensor)?;
                let out_seq = TensorDesc::parse_opt(d.OutputSequenceTensor)?;
                let out_single = TensorDesc::parse_opt(d.OutputSingleTensor)?;
                if input.sizes.len() != 4
                    || weight.sizes.len() != 4
                    || recurrence.sizes.len() != 4
                    || (out_seq.is_none() && out_single.is_none())
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Rnn {
                    input,
                    weight,
                    recurrence,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    hidden_init: TensorDesc::parse_opt(d.HiddenInitTensor)?,
                    seq_lengths: TensorDesc::parse_opt(d.SequenceLengthsTensor)?,
                    out_seq,
                    out_single,
                    activations: read_acts(d.ActivationDescs, d.ActivationDescCount, 2)?,
                    direction: d.Direction,
                })
            }
            DML_OPERATOR_LSTM => {
                let d = rd(od.Desc as *const DML_LSTM_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let weight = TensorDesc::parse(d.WeightTensor)?;
                let recurrence = TensorDesc::parse(d.RecurrenceTensor)?;
                let out_seq = TensorDesc::parse_opt(d.OutputSequenceTensor)?;
                let out_single = TensorDesc::parse_opt(d.OutputSingleTensor)?;
                let out_cell = TensorDesc::parse_opt(d.OutputCellSingleTensor)?;
                if input.sizes.len() != 4
                    || weight.sizes.len() != 4
                    || recurrence.sizes.len() != 4
                    || (out_seq.is_none() && out_single.is_none() && out_cell.is_none())
                    || (d.UseClipThreshold != 0 && d.ClipThreshold.is_nan())
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Lstm {
                    input,
                    weight,
                    recurrence,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    hidden_init: TensorDesc::parse_opt(d.HiddenInitTensor)?,
                    cell_init: TensorDesc::parse_opt(d.CellMemInitTensor)?,
                    seq_lengths: TensorDesc::parse_opt(d.SequenceLengthsTensor)?,
                    peephole: TensorDesc::parse_opt(d.PeepholeTensor)?,
                    out_seq,
                    out_single,
                    out_cell,
                    activations: read_acts(d.ActivationDescs, d.ActivationDescCount, 6)?,
                    direction: d.Direction,
                    clip_threshold: d.ClipThreshold,
                    use_clip: d.UseClipThreshold != 0,
                    couple_input_forget: d.CoupleInputForget != 0,
                })
            }
            DML_OPERATOR_GRU => {
                let d = rd(od.Desc as *const DML_GRU_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let weight = TensorDesc::parse(d.WeightTensor)?;
                let recurrence = TensorDesc::parse(d.RecurrenceTensor)?;
                let out_seq = TensorDesc::parse_opt(d.OutputSequenceTensor)?;
                let out_single = TensorDesc::parse_opt(d.OutputSingleTensor)?;
                if input.sizes.len() != 4
                    || weight.sizes.len() != 4
                    || recurrence.sizes.len() != 4
                    || (out_seq.is_none() && out_single.is_none())
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::Gru {
                    input,
                    weight,
                    recurrence,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    hidden_init: TensorDesc::parse_opt(d.HiddenInitTensor)?,
                    seq_lengths: TensorDesc::parse_opt(d.SequenceLengthsTensor)?,
                    out_seq,
                    out_single,
                    activations: read_acts(d.ActivationDescs, d.ActivationDescCount, 4)?,
                    direction: d.Direction,
                    linear_before_reset: d.LinearBeforeReset != 0,
                })
            }
            DML_OPERATOR_MULTIHEAD_ATTENTION => {
                let d = rd(od.Desc as *const DML_MULTIHEAD_ATTENTION_OPERATOR_DESC);
                if d.HeadCount == 0 || d.MaskType > DML_MULTIHEAD_ATTENTION_MASK_TYPE_BOOLEAN {
                    return Err(E_INVALIDARG);
                }
                let query = TensorDesc::parse_opt(d.QueryTensor)?;
                let key = TensorDesc::parse_opt(d.KeyTensor)?;
                let value = TensorDesc::parse_opt(d.ValueTensor)?;
                let stacked_qk = TensorDesc::parse_opt(d.StackedQueryKeyTensor)?;
                let stacked_kv = TensorDesc::parse_opt(d.StackedKeyValueTensor)?;
                let stacked_qkv = TensorDesc::parse_opt(d.StackedQueryKeyValueTensor)?;
                let past_key = TensorDesc::parse_opt(d.PastKeyTensor)?;
                let past_value = TensorDesc::parse_opt(d.PastValueTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let out_present_key = TensorDesc::parse_opt(d.OutputPresentKeyTensor)?;
                let out_present_value = TensorDesc::parse_opt(d.OutputPresentValueTensor)?;
                let valid_3_4 = |t: &Option<TensorDesc>| t.as_ref().is_none_or(|td| (3..=4).contains(&td.sizes.len()));
                let valid_ge2 = |t: &Option<TensorDesc>| t.as_ref().is_none_or(|td| td.sizes.len() >= 2);
                if !(3..=4).contains(&output.sizes.len())
                    || !valid_3_4(&query)
                    || !valid_3_4(&key)
                    || !valid_3_4(&value)
                    || stacked_qk.as_ref().is_some_and(|td| td.sizes.len() != 5 || td.sizes[3] < 2)
                    || stacked_kv.as_ref().is_some_and(|td| td.sizes.len() != 5 || td.sizes[3] < 2)
                    || stacked_qkv.as_ref().is_some_and(|td| td.sizes.len() != 5 || td.sizes[3] < 3)
                    || !valid_ge2(&past_key)
                    || !valid_ge2(&past_value)
                    || !valid_ge2(&out_present_key)
                    || !valid_ge2(&out_present_value)
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::MultiheadAttention {
                    query,
                    key,
                    value,
                    stacked_qk,
                    stacked_kv,
                    stacked_qkv,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    mask: TensorDesc::parse_opt(d.MaskTensor)?,
                    rel_pos_bias: TensorDesc::parse_opt(d.RelativePositionBiasTensor)?,
                    past_key,
                    past_value,
                    has_past_seq_slot: false,
                    past_seq_lengths: None,
                    output,
                    out_present_key,
                    out_present_value,
                    scale: d.Scale,
                    mask_filter_value: d.MaskFilterValue,
                    query_heads: d.HeadCount,
                    kv_heads: d.HeadCount,
                    mask_type: d.MaskType,
                })
            }
            DML_OPERATOR_MULTIHEAD_ATTENTION1 => {
                let d = rd(od.Desc as *const DML_MULTIHEAD_ATTENTION1_OPERATOR_DESC);
                if d.QueryHeadCount == 0
                    || d.KeyValueHeadCount == 0
                    || d.QueryHeadCount % d.KeyValueHeadCount != 0
                    || d.MaskType > DML_MULTIHEAD_ATTENTION_MASK_TYPE_BOOLEAN
                {
                    return Err(E_INVALIDARG);
                }
                let query = TensorDesc::parse_opt(d.QueryTensor)?;
                let key = TensorDesc::parse_opt(d.KeyTensor)?;
                let value = TensorDesc::parse_opt(d.ValueTensor)?;
                let stacked_qk = TensorDesc::parse_opt(d.StackedQueryKeyTensor)?;
                let stacked_kv = TensorDesc::parse_opt(d.StackedKeyValueTensor)?;
                let stacked_qkv = TensorDesc::parse_opt(d.StackedQueryKeyValueTensor)?;
                let past_key = TensorDesc::parse_opt(d.PastKeyTensor)?;
                let past_value = TensorDesc::parse_opt(d.PastValueTensor)?;
                let output = TensorDesc::parse(d.OutputTensor)?;
                let out_present_key = TensorDesc::parse_opt(d.OutputPresentKeyTensor)?;
                let out_present_value = TensorDesc::parse_opt(d.OutputPresentValueTensor)?;
                let valid_3_4 = |t: &Option<TensorDesc>| t.as_ref().is_none_or(|td| (3..=4).contains(&td.sizes.len()));
                let valid_ge2 = |t: &Option<TensorDesc>| t.as_ref().is_none_or(|td| td.sizes.len() >= 2);
                if !(3..=4).contains(&output.sizes.len())
                    || !valid_3_4(&query)
                    || !valid_3_4(&key)
                    || !valid_3_4(&value)
                    || stacked_qk.as_ref().is_some_and(|td| td.sizes.len() != 5 || td.sizes[3] < 2)
                    || stacked_kv.as_ref().is_some_and(|td| td.sizes.len() != 5 || td.sizes[3] < 2)
                    || stacked_qkv.as_ref().is_some_and(|td| td.sizes.len() != 5 || td.sizes[3] < 3)
                    || !valid_ge2(&past_key)
                    || !valid_ge2(&past_value)
                    || !valid_ge2(&out_present_key)
                    || !valid_ge2(&out_present_value)
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::MultiheadAttention {
                    query,
                    key,
                    value,
                    stacked_qk,
                    stacked_kv,
                    stacked_qkv,
                    bias: TensorDesc::parse_opt(d.BiasTensor)?,
                    mask: TensorDesc::parse_opt(d.MaskTensor)?,
                    rel_pos_bias: TensorDesc::parse_opt(d.RelativePositionBiasTensor)?,
                    past_key,
                    past_value,
                    has_past_seq_slot: true,
                    past_seq_lengths: TensorDesc::parse_opt(d.PastSequenceLengthsTensor)?,
                    output,
                    out_present_key,
                    out_present_value,
                    scale: d.Scale,
                    mask_filter_value: d.MaskFilterValue,
                    query_heads: d.QueryHeadCount,
                    kv_heads: d.KeyValueHeadCount,
                    mask_type: d.MaskType,
                })
            }

            // ---- Gradients & Optimizer ----
            DML_OPERATOR_ACTIVATION_RELU_GRAD => {
                let d = rd(od.Desc as *const DML_ACTIVATION_RELU_GRAD_OPERATOR_DESC);
                Ok(OpSpec::ReluGrad {
                    input: TensorDesc::parse(d.InputTensor)?,
                    in_grad: TensorDesc::parse(d.InputGradientTensor)?,
                    out_grad: TensorDesc::parse(d.OutputGradientTensor)?,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_CLIP_GRAD => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_CLIP_GRAD_OPERATOR_DESC);
                let min = d.Min as f64;
                let max = d.Max as f64;
                if min.is_nan() || max.is_nan() || min > max {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ClipGrad {
                    input: TensorDesc::parse(d.InputTensor)?,
                    in_grad: TensorDesc::parse(d.InputGradientTensor)?,
                    out_grad: TensorDesc::parse(d.OutputGradientTensor)?,
                    min,
                    max,
                })
            }
            DML_OPERATOR_ELEMENT_WISE_CLIP_GRAD1 => {
                let d = rd(od.Desc as *const DML_ELEMENT_WISE_CLIP_GRAD1_OPERATOR_DESC);
                let min = scalar_to_f64(d.MinMaxDataType, d.Min)?;
                let max = scalar_to_f64(d.MinMaxDataType, d.Max)?;
                if min.is_nan() || max.is_nan() || min > max {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ClipGrad {
                    input: TensorDesc::parse(d.InputTensor)?,
                    in_grad: TensorDesc::parse(d.InputGradientTensor)?,
                    out_grad: TensorDesc::parse(d.OutputGradientTensor)?,
                    min,
                    max,
                })
            }
            DML_OPERATOR_AVERAGE_POOLING_GRAD => {
                let d = rd(od.Desc as *const DML_AVERAGE_POOLING_GRAD_OPERATOR_DESC);
                let in_grad = TensorDesc::parse(d.InputTensor)?;
                let out_grad = TensorDesc::parse(d.OutputTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0 || sdim > 3 || in_grad.sizes.len() < sdim + 2 || out_grad.sizes.len() != in_grad.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let window = read_u32_vec(d.WindowSize, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let _ = read_u32_vec(d.EndPadding, sdim, 0)?;
                if strides.iter().any(|&v| v == 0) || window.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::AvgPoolGrad {
                    in_grad,
                    out_grad,
                    strides,
                    window,
                    start_pad,
                    include_padding: d.IncludePadding != 0,
                })
            }
            DML_OPERATOR_MAX_POOLING_GRAD => {
                let d = rd(od.Desc as *const DML_MAX_POOLING_GRAD_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let in_grad = TensorDesc::parse(d.InputGradientTensor)?;
                let out_grad = TensorDesc::parse(d.OutputGradientTensor)?;
                let sdim = d.DimensionCount as usize;
                if sdim == 0
                    || sdim > 3
                    || input.sizes.len() < sdim + 2
                    || in_grad.sizes.len() != input.sizes.len()
                    || out_grad.sizes.len() != input.sizes.len()
                {
                    return Err(E_INVALIDARG);
                }
                let strides = read_u32_vec(d.Strides, sdim, 1)?;
                let window = read_u32_vec(d.WindowSize, sdim, 1)?;
                let start_pad = read_u32_vec(d.StartPadding, sdim, 0)?;
                let _ = read_u32_vec(d.EndPadding, sdim, 0)?;
                let dilations = read_u32_vec(d.Dilations, sdim, 1)?;
                if strides.iter().any(|&v| v == 0) || window.iter().any(|&v| v == 0) || dilations.iter().any(|&v| v == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::MaxPoolGrad {
                    input,
                    in_grad,
                    out_grad,
                    strides,
                    window,
                    start_pad,
                    dilations,
                })
            }
            DML_OPERATOR_RESAMPLE_GRAD => {
                let d = rd(od.Desc as *const DML_RESAMPLE_GRAD_OPERATOR_DESC);
                let in_grad = TensorDesc::parse(d.InputTensor)?;
                let out_grad = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != in_grad.sizes.len() || n != out_grad.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ResampleGrad {
                    in_grad,
                    out_grad,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: DML_AXIS_DIRECTION_DECREASING,
                    scales: read_resample_scales(d.Scales, n)?,
                    in_offsets: read_f32_vec(d.InputPixelOffsets, n, 0.5)?,
                    out_offsets: read_f32_vec(d.OutputPixelOffsets, n, -0.5)?,
                })
            }
            DML_OPERATOR_RESAMPLE_GRAD1 => {
                let d = rd(od.Desc as *const DML_RESAMPLE_GRAD1_OPERATOR_DESC);
                let in_grad = TensorDesc::parse(d.InputTensor)?;
                let out_grad = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != in_grad.sizes.len() || n != out_grad.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::ResampleGrad {
                    in_grad,
                    out_grad,
                    interp_mode: d.InterpolationMode,
                    rounding_dir: d.RoundingDirection,
                    scales: read_resample_scales(d.Scales, n)?,
                    in_offsets: read_f32_vec(d.InputPixelOffsets, n, 0.5)?,
                    out_offsets: read_f32_vec(d.OutputPixelOffsets, n, -0.5)?,
                })
            }
            DML_OPERATOR_SLICE_GRAD => {
                let d = rd(od.Desc as *const DML_SLICE_GRAD_OPERATOR_DESC);
                let in_grad = TensorDesc::parse(d.InputTensor)?;
                let out_grad = TensorDesc::parse(d.OutputTensor)?;
                let n = d.DimensionCount as usize;
                if n != in_grad.sizes.len() || n != out_grad.sizes.len() {
                    return Err(E_INVALIDARG);
                }
                let strides = read_i32_vec(d.InputWindowStrides, n, 1)?;
                if strides.iter().any(|&s| s == 0) {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::SliceGrad {
                    in_grad,
                    out_grad,
                    offsets: read_u32_vec(d.InputWindowOffsets, n, 0)?,
                    sizes: read_u32_vec(d.InputWindowSizes, n, 1)?,
                    strides,
                })
            }
            DML_OPERATOR_LOCAL_RESPONSE_NORMALIZATION_GRAD => {
                let d = rd(od.Desc as *const DML_LOCAL_RESPONSE_NORMALIZATION_GRAD_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let in_grad = TensorDesc::parse(d.InputGradientTensor)?;
                let out_grad = TensorDesc::parse(d.OutputGradientTensor)?;
                if input.sizes.len() != 4 || in_grad.sizes.len() != 4 || out_grad.sizes.len() != 4 || d.LocalSize == 0 {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::LrnGrad {
                    input,
                    in_grad,
                    out_grad,
                    cross_channel: d.CrossChannel != 0,
                    local_size: d.LocalSize,
                    alpha: d.Alpha,
                    beta: d.Beta,
                    bias: d.Bias,
                })
            }
            DML_OPERATOR_BATCH_NORMALIZATION_GRAD | DML_OPERATOR_BATCH_NORMALIZATION_TRAINING_GRAD => {
                let d = rd(od.Desc as *const DML_BATCH_NORMALIZATION_GRAD_OPERATOR_DESC);
                let input = TensorDesc::parse(d.InputTensor)?;
                let in_grad = TensorDesc::parse(d.InputGradientTensor)?;
                let out_grad = TensorDesc::parse(d.OutputGradientTensor)?;
                let out_scale_grad = TensorDesc::parse(d.OutputScaleGradientTensor)?;
                let out_bias_grad = TensorDesc::parse(d.OutputBiasGradientTensor)?;
                if in_grad.sizes.len() != input.sizes.len()
                    || out_grad.sizes.len() != input.sizes.len()
                    || out_scale_grad.sizes.len() != input.sizes.len()
                    || out_bias_grad.sizes.len() != input.sizes.len()
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::BatchNormGrad {
                    input,
                    in_grad,
                    mean: TensorDesc::parse(d.MeanTensor)?,
                    variance: TensorDesc::parse(d.VarianceTensor)?,
                    scale: TensorDesc::parse(d.ScaleTensor)?,
                    out_grad,
                    out_scale_grad,
                    out_bias_grad,
                    epsilon: d.Epsilon,
                    is_training: od.Type == DML_OPERATOR_BATCH_NORMALIZATION_TRAINING_GRAD,
                })
            }
            DML_OPERATOR_ROI_ALIGN_GRAD => {
                let d = rd(od.Desc as *const DML_ROI_ALIGN_GRAD_OPERATOR_DESC);
                let input = TensorDesc::parse_opt(d.InputTensor)?;
                let in_grad = TensorDesc::parse(d.InputGradientTensor)?;
                let out_grad = TensorDesc::parse_opt(d.OutputGradientTensor)?;
                let out_roi_grad = TensorDesc::parse_opt(d.OutputROIGradientTensor)?;
                if in_grad.sizes.len() != 4
                    || input.as_ref().is_some_and(|t| t.sizes.len() != 4)
                    || out_grad.as_ref().is_some_and(|t| t.sizes.len() != 4)
                    || (out_grad.is_none() && out_roi_grad.is_none())
                    || (input.is_none() && out_grad.is_none())
                    || d.MinimumSamplesPerOutput == 0
                    || d.MaximumSamplesPerOutput == 0
                    || d.MinimumSamplesPerOutput > d.MaximumSamplesPerOutput
                {
                    return Err(E_INVALIDARG);
                }
                Ok(OpSpec::RoiAlignGrad {
                    input,
                    in_grad,
                    rois: TensorDesc::parse(d.ROITensor)?,
                    batch_indices: TensorDesc::parse(d.BatchIndicesTensor)?,
                    out_grad,
                    out_roi_grad,
                    reduction_func: d.ReductionFunction,
                    interp_mode: d.InterpolationMode,
                    spatial_scale_x: d.SpatialScaleX,
                    spatial_scale_y: d.SpatialScaleY,
                    input_pixel_offset: d.InputPixelOffset,
                    output_pixel_offset: d.OutputPixelOffset,
                    min_samples: d.MinimumSamplesPerOutput,
                    max_samples: d.MaximumSamplesPerOutput,
                    align_corners: d.AlignRegionsToCorners != 0,
                })
            }
            DML_OPERATOR_ADAM_OPTIMIZER => {
                let d = rd(od.Desc as *const DML_ADAM_OPTIMIZER_OPERATOR_DESC);
                Ok(OpSpec::AdamOptimizer {
                    in_params: TensorDesc::parse(d.InputParametersTensor)?,
                    in_m1: TensorDesc::parse(d.InputFirstMomentTensor)?,
                    in_m2: TensorDesc::parse(d.InputSecondMomentTensor)?,
                    grad: TensorDesc::parse(d.GradientTensor)?,
                    step: TensorDesc::parse(d.TrainingStepTensor)?,
                    out_params: TensorDesc::parse(d.OutputParametersTensor)?,
                    out_m1: TensorDesc::parse(d.OutputFirstMomentTensor)?,
                    out_m2: TensorDesc::parse(d.OutputSecondMomentTensor)?,
                    lr: d.LearningRate,
                    beta1: d.Beta1,
                    beta2: d.Beta2,
                    epsilon: d.Epsilon,
                })
            }

            // DML_OPERATOR_INVALID (0) and any out-of-range enum value
            _ => Err(E_INVALIDARG),
        }
    }
}

// ============================================================================
// CPU Tensor Execution Engine (Core Ops + Dispatch to Submodules)
// ============================================================================

pub(super) fn execute_op(op: &OpSpec, inputs: &[Option<&[u8]>], outputs: &mut [Option<&mut [u8]>]) {
    match op {
        OpSpec::Unary { op, input, output, scale_bias } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut coords = vec![0usize; rank];
            let n = output.elem_count();
            let bit_w = input.elem_bits();
            let bit_mask = if bit_w >= 64 { u64::MAX } else { (1u64 << bit_w) - 1 };
            for flat in 0..n {
                output.linear_to_coords(flat, &mut coords);
                match *op {
                    UnaryOp::BitNot => {
                        let b = input.read_bits(in_b, &coords);
                        output.write_bits(out_b, &coords, (!b) & bit_mask);
                        continue;
                    }
                    UnaryOp::BitCount => {
                        let b = input.read_bits(in_b, &coords) & bit_mask;
                        output.write_i64(out_b, &coords, b.count_ones() as i64);
                        continue;
                    }
                    _ => {}
                }
                let mut x = input.read_f64(in_b, &coords);
                if let Some((sc, bi)) = scale_bias {
                    x = x * (*sc as f64) + (*bi as f64);
                }
                let y = match *op {
                    UnaryOp::Identity => x,
                    UnaryOp::Abs => x.abs(),
                    UnaryOp::Exp => x.exp(),
                    UnaryOp::Log => x.ln(),
                    UnaryOp::Sqrt => x.sqrt(),
                    UnaryOp::Neg => -x,
                    UnaryOp::Clip(lo, hi) => x.clamp(lo, hi),
                    UnaryOp::Recip => 1.0 / x,
                    UnaryOp::Floor => x.floor(),
                    UnaryOp::Ceil => x.ceil(),
                    UnaryOp::Round(mode) => match mode {
                        DML_ROUNDING_MODE_TOWARD_ZERO => x.trunc(),
                        DML_ROUNDING_MODE_TOWARD_INFINITY => x.round(),
                        _ => x.round_ties_even(),
                    },
                    UnaryOp::Sin => x.sin(),
                    UnaryOp::Cos => x.cos(),
                    UnaryOp::Tan => x.tan(),
                    UnaryOp::Asin => x.asin(),
                    UnaryOp::Acos => x.acos(),
                    UnaryOp::Atan => x.atan(),
                    UnaryOp::Sinh => x.sinh(),
                    UnaryOp::Cosh => x.cosh(),
                    UnaryOp::Asinh => x.asinh(),
                    UnaryOp::Acosh => x.acosh(),
                    UnaryOp::Atanh => x.atanh(),
                    UnaryOp::Erf => erf_approx(x),
                    UnaryOp::Sign => {
                        if x.is_nan() {
                            f64::NAN
                        } else if x > 0.0 {
                            1.0
                        } else if x < 0.0 {
                            -1.0
                        } else {
                            0.0
                        }
                    }
                    UnaryOp::IsNan => if x.is_nan() { 1.0 } else { 0.0 },
                    UnaryOp::IsInfinity(mode) => {
                        let is_inf = match mode {
                            DML_IS_INFINITY_MODE_POSITIVE => x.is_infinite() && x.is_sign_positive(),
                            DML_IS_INFINITY_MODE_NEGATIVE => x.is_infinite() && x.is_sign_negative(),
                            _ => x.is_infinite(),
                        };
                        if is_inf { 1.0 } else { 0.0 }
                    }
                    UnaryOp::LogicalNot => if x == 0.0 { 1.0 } else { 0.0 },
                    UnaryOp::ConstPow(e) => x.powf(e as f64),
                    UnaryOp::Threshold(m) => if x > m as f64 { x } else { m as f64 },
                    UnaryOp::Activation(a) => a.apply(x),
                    UnaryOp::BitNot | UnaryOp::BitCount => unreachable!(),
                };
                output.write_f64(out_b, &coords, y);
            }
        }
        OpSpec::Binary { op, a, b, output, scale_bias, fused } => {
            let (Some(ab), Some(bb), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut coords = vec![0usize; rank];
            let n = output.elem_count();
            let int_out = is_integer_dt(output.data_type);
            let bit_w = output.elem_bits();
            let bit_mask = if bit_w >= 64 { u64::MAX } else { (1u64 << bit_w) - 1 };
            for flat in 0..n {
                output.linear_to_coords(flat, &mut coords);
                match *op {
                    BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor | BinaryOp::BitShiftLeft | BinaryOp::BitShiftRight => {
                        let ba = a.read_bits(ab, &coords) & bit_mask;
                        let bb_v = b.read_bits(bb, &coords);
                        let res = match *op {
                            BinaryOp::BitAnd => ba & (bb_v & bit_mask),
                            BinaryOp::BitOr => ba | (bb_v & bit_mask),
                            BinaryOp::BitXor => ba ^ (bb_v & bit_mask),
                            BinaryOp::BitShiftLeft => {
                                if bb_v >= bit_w as u64 { 0 } else { (ba << (bb_v as u32)) & bit_mask }
                            }
                            BinaryOp::BitShiftRight => {
                                if bb_v >= bit_w as u64 { 0 } else { ba >> (bb_v as u32) }
                            }
                            _ => unreachable!(),
                        };
                        output.write_bits(out_b, &coords, res);
                        continue;
                    }
                    _ => {}
                }
                let mut av = a.read_f64(ab, &coords);
                if let Some((sc, bi)) = scale_bias {
                    av = av * (*sc as f64) + (*bi as f64);
                }
                let bv = b.read_f64(bb, &coords);
                let mut y = match *op {
                    BinaryOp::Add => av + bv,
                    BinaryOp::Sub => av - bv,
                    BinaryOp::Mul => av * bv,
                    BinaryOp::Div => {
                        if int_out {
                            if bv == 0.0 { 0.0 } else { (av / bv).trunc() }
                        } else {
                            av / bv
                        }
                    }
                    BinaryOp::Min => av.min(bv),
                    BinaryOp::Max => av.max(bv),
                    BinaryOp::Mean => 0.5 * (av + bv),
                    BinaryOp::Pow => av.powf(bv),
                    BinaryOp::ModTrunc => {
                        if bv == 0.0 {
                            if int_out { 0.0 } else { f64::NAN }
                        } else {
                            av % bv
                        }
                    }
                    BinaryOp::ModFloor => {
                        if bv == 0.0 {
                            if int_out { 0.0 } else { f64::NAN }
                        } else {
                            av - (av / bv).floor() * bv
                        }
                    }
                    BinaryOp::AtanYx => av.atan2(bv),
                    BinaryOp::DiffSquare => {
                        let d = av - bv;
                        d * d
                    }
                    BinaryOp::LogicalAnd => if av != 0.0 && bv != 0.0 { 1.0 } else { 0.0 },
                    BinaryOp::LogicalOr => if av != 0.0 || bv != 0.0 { 1.0 } else { 0.0 },
                    BinaryOp::LogicalXor => if (av != 0.0) ^ (bv != 0.0) { 1.0 } else { 0.0 },
                    BinaryOp::LogicalEq => if av == bv { 1.0 } else { 0.0 },
                    BinaryOp::LogicalGt => if av > bv { 1.0 } else { 0.0 },
                    BinaryOp::LogicalLt => if av < bv { 1.0 } else { 0.0 },
                    BinaryOp::LogicalGe => if av >= bv { 1.0 } else { 0.0 },
                    BinaryOp::LogicalLe => if av <= bv { 1.0 } else { 0.0 },
                    BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor | BinaryOp::BitShiftLeft | BinaryOp::BitShiftRight => {
                        unreachable!()
                    }
                };
                if let Some(act) = fused {
                    y = act.apply(y);
                }
                output.write_f64(out_b, &coords, y);
            }
        }
        OpSpec::If { cond, a, b, output } => {
            let (Some(cb), Some(ab), Some(bb), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                if cond.read_f64(cb, &coords) != 0.0 {
                    output.copy_elem_from(out_b, &coords, a, ab, &coords);
                } else {
                    output.copy_elem_from(out_b, &coords, b, bb, &coords);
                }
            }
        }
        OpSpec::PRelu { input, slope, output } => {
            let (Some(in_b), Some(sl_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let s = slope.read_f64(sl_b, &coords);
                output.write_f64(out_b, &coords, if x >= 0.0 { x } else { s * x });
            }
        }
        OpSpec::Softmax { input, output, axes, mode } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let mut is_ax = vec![false; rank];
            for &a in axes {
                if a < rank {
                    is_ax[a] = true;
                }
            }
            let ax_dims: Vec<usize> = (0..rank).filter(|&d| is_ax[d]).collect();
            let keep_dims: Vec<usize> = (0..rank).filter(|&d| !is_ax[d]).collect();
            let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let ax_total = ax_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let mut coords = vec![0usize; rank];

            for k in 0..keep_total {
                let mut kt = k;
                for &d in keep_dims.iter().rev() {
                    let sz = input.sizes[d] as usize;
                    coords[d] = kt % sz;
                    kt /= sz;
                }
                let mut max_v = f64::NEG_INFINITY;
                let mut best_r = 0usize;
                for r in 0..ax_total {
                    let mut rt = r;
                    for &d in ax_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        coords[d] = rt % sz;
                        rt /= sz;
                    }
                    let v = input.read_f64(in_b, &coords);
                    if r == 0 || v > max_v {
                        max_v = v;
                        best_r = r;
                    }
                }
                if *mode == SoftmaxMode::Hardmax {
                    for r in 0..ax_total {
                        let mut rt = r;
                        for &d in ax_dims.iter().rev() {
                            let sz = input.sizes[d] as usize;
                            coords[d] = rt % sz;
                            rt /= sz;
                        }
                        output.write_f64(out_b, &coords, if r == best_r { 1.0 } else { 0.0 });
                    }
                    continue;
                }
                let mut sum_exp = 0.0f64;
                let mut vals = Vec::with_capacity(ax_total);
                for r in 0..ax_total {
                    let mut rt = r;
                    for &d in ax_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        coords[d] = rt % sz;
                        rt /= sz;
                    }
                    let shifted = input.read_f64(in_b, &coords) - max_v;
                    let e = shifted.exp();
                    sum_exp += e;
                    vals.push((shifted, e));
                }
                let log_sum = sum_exp.ln();
                for (r, (shifted, e)) in vals.into_iter().enumerate() {
                    let mut rt = r;
                    for &d in ax_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        coords[d] = rt % sz;
                        rt /= sz;
                    }
                    let y = if *mode == SoftmaxMode::LogSoftmax { shifted - log_sum } else { e / sum_exp };
                    output.write_f64(out_b, &coords, y);
                }
            }
        }
        OpSpec::QuantizeLinear { input, scale, zero_point, output } => {
            let (Some(in_b), Some(sc_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let zp_b = inputs.get(2).and_then(|x| *x);
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let s = scale.read_blockwise_f64(sc_b, &coords, &output.sizes);
                let zp = match (zero_point.as_ref(), zp_b) {
                    (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                    _ => 0.0,
                };
                let q = quantize_saturate(output.data_type, (x / s).round_ties_even() + zp);
                output.write_f64(out_b, &coords, q);
            }
        }
        OpSpec::DequantizeLinear { input, scale, zero_point, output } => {
            let (Some(in_b), Some(sc_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let zp_b = inputs.get(2).and_then(|x| *x);
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let s = scale.read_blockwise_f64(sc_b, &coords, &output.sizes);
                let zp = match (zero_point.as_ref(), zp_b) {
                    (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                    _ => 0.0,
                };
                output.write_f64(out_b, &coords, (x - zp) * s);
            }
        }
        OpSpec::QLinearAdd { a, a_scale, a_zp, b, b_scale, b_zp, out_scale, out_zp, output } => {
            let (Some(ab), Some(asb), Some(bb), Some(bsb), Some(osb), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                inputs.get(4).and_then(|x| *x),
                inputs.get(6).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let azb = inputs.get(2).and_then(|x| *x);
            let bzb = inputs.get(5).and_then(|x| *x);
            let ozb = inputs.get(7).and_then(|x| *x);
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let av = a.read_f64(ab, &coords);
                let sa = a_scale.read_blockwise_f64(asb, &coords, &output.sizes);
                let za = match (a_zp.as_ref(), azb) {
                    (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                    _ => 0.0,
                };
                let bv = b.read_f64(bb, &coords);
                let sb = b_scale.read_blockwise_f64(bsb, &coords, &output.sizes);
                let zb_v = match (b_zp.as_ref(), bzb) {
                    (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                    _ => 0.0,
                };
                let so = out_scale.read_blockwise_f64(osb, &coords, &output.sizes);
                let zo = match (out_zp.as_ref(), ozb) {
                    (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                    _ => 0.0,
                };
                let sum = (av - za) * sa + (bv - zb_v) * sb;
                let q = quantize_saturate(output.data_type, (sum / so).round_ties_even() + zo);
                output.write_f64(out_b, &coords, q);
            }
        }
        OpSpec::DynamicQuantizeLinear { input, output, out_scale, out_zp } => {
            let Some(in_b) = inputs.first().and_then(|x| *x) else { return };
            let (o0, rest) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (o1, rest2) = match rest.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (Some(out_b), Some(sc_b), Some(zp_b)) = (
                o0.as_deref_mut(),
                o1.as_deref_mut(),
                rest2.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let n = input.elem_count();
            let mut coords = vec![0usize; input.sizes.len()];
            let mut min_v = 0.0f64;
            let mut max_v = 0.0f64;
            for flat in 0..n {
                input.linear_to_coords(flat, &mut coords);
                let v = input.read_f64(in_b, &coords);
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
            let scale = (max_v - min_v) / 255.0;
            let zp = if scale == 0.0 {
                0.0
            } else {
                (-min_v / scale).round_ties_even().clamp(0.0, 255.0)
            };
            let z_coord = vec![0usize; out_scale.sizes.len()];
            out_scale.write_f64(sc_b, &z_coord, scale);
            let zp_coord = vec![0usize; out_zp.sizes.len()];
            out_zp.write_f64(zp_b, &zp_coord, zp);
            for flat in 0..n {
                output.linear_to_coords(flat, &mut coords);
                let v = input.read_f64(in_b, &coords);
                let q = if scale == 0.0 {
                    zp
                } else {
                    ((v / scale).round_ties_even() + zp).clamp(0.0, 255.0)
                };
                output.write_f64(out_b, &coords, q);
            }
        }
        OpSpec::Quantize { input, quant_type, quant_tensors, output } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let sc_desc = quant_tensors.first();
            let zp_desc = quant_tensors.get(1);
            let sc_b = inputs.get(1).and_then(|x| *x);
            let zp_b = inputs.get(2).and_then(|x| *x);
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let s = if *quant_type >= DML_QUANTIZATION_TYPE_SCALE {
                    match (sc_desc, sc_b) {
                        (Some(sd), Some(sb)) => sd.read_blockwise_f64(sb, &coords, &output.sizes),
                        _ => 1.0,
                    }
                } else {
                    1.0
                };
                let zp = if *quant_type == DML_QUANTIZATION_TYPE_SCALE_ZERO_POINT {
                    match (zp_desc, zp_b) {
                        (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                        _ => 0.0,
                    }
                } else {
                    0.0
                };
                let q = quantize_saturate(output.data_type, (x / s).round_ties_even() + zp);
                output.write_f64(out_b, &coords, q);
            }
        }
        OpSpec::Dequantize { input, quant_type, quant_tensors, output } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let sc_desc = quant_tensors.first();
            let zp_desc = quant_tensors.get(1);
            let sc_b = inputs.get(1).and_then(|x| *x);
            let zp_b = inputs.get(2).and_then(|x| *x);
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let s = if *quant_type >= DML_QUANTIZATION_TYPE_SCALE {
                    match (sc_desc, sc_b) {
                        (Some(sd), Some(sb)) => sd.read_blockwise_f64(sb, &coords, &output.sizes),
                        _ => 1.0,
                    }
                } else {
                    1.0
                };
                let zp = if *quant_type == DML_QUANTIZATION_TYPE_SCALE_ZERO_POINT {
                    match (zp_desc, zp_b) {
                        (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &coords, &output.sizes),
                        _ => 0.0,
                    }
                } else {
                    0.0
                };
                output.write_f64(out_b, &coords, (x - zp) * s);
            }
        }
        OpSpec::Cast { input, output } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let v = input.read_f64(in_b, &coords);
                output.write_f64(out_b, &coords, v);
            }
        }
        OpSpec::Join { inputs: in_descs, output, axis } => {
            let Some(out_b) = outputs.first_mut().and_then(|x| x.as_deref_mut()) else { return };
            let mut axis_offset = 0usize;
            for (idx, td) in in_descs.iter().enumerate() {
                if let Some(in_b) = inputs.get(idx).and_then(|x| *x) {
                    let mut in_coords = vec![0usize; td.sizes.len()];
                    let mut out_coords = vec![0usize; output.sizes.len()];
                    for flat in 0..td.elem_count() {
                        td.linear_to_coords(flat, &mut in_coords);
                        out_coords.copy_from_slice(&in_coords);
                        out_coords[*axis] += axis_offset;
                        output.copy_elem_from(out_b, &out_coords, td, in_b, &in_coords);
                    }
                }
                axis_offset += td.sizes[*axis] as usize;
            }
        }
        OpSpec::Split { input, outputs: out_descs, axis } => {
            let Some(in_b) = inputs.first().and_then(|x| *x) else { return };
            let mut axis_offset = 0usize;
            for (idx, td) in out_descs.iter().enumerate() {
                if let Some(out_b) = outputs.get_mut(idx).and_then(|x| x.as_deref_mut()) {
                    let mut out_coords = vec![0usize; td.sizes.len()];
                    let mut in_coords = vec![0usize; input.sizes.len()];
                    for flat in 0..td.elem_count() {
                        td.linear_to_coords(flat, &mut out_coords);
                        in_coords.copy_from_slice(&out_coords);
                        in_coords[*axis] += axis_offset;
                        td.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                    }
                }
                axis_offset += td.sizes[*axis] as usize;
            }
        }
        OpSpec::Reduce { func, input, output, axes } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let mut is_reduced = vec![false; rank];
            for &a in axes {
                if a < rank {
                    is_reduced[a] = true;
                }
            }
            let red_dims: Vec<usize> = (0..rank).filter(|&d| is_reduced[d]).collect();
            let red_total = red_dims.iter().fold(1usize, |acc, &d| acc * input.sizes[d] as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];

            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                in_coords.copy_from_slice(&out_coords);
                let mut sum = 0.0f64;
                let mut prod = 1.0f64;
                let mut max_v = f64::NEG_INFINITY;
                let mut min_v = f64::INFINITY;
                let mut best_idx = 0usize;
                let mut vals = if *func == DML_REDUCE_FUNCTION_LOG_SUM_EXP {
                    Vec::with_capacity(red_total)
                } else {
                    Vec::new()
                };
                for r in 0..red_total {
                    let mut tmp = r;
                    for &d in red_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        in_coords[d] = tmp % sz;
                        tmp /= sz;
                    }
                    let v = input.read_f64(in_b, &in_coords);
                    match *func {
                        DML_REDUCE_FUNCTION_SUM | DML_REDUCE_FUNCTION_AVERAGE | DML_REDUCE_FUNCTION_LOG_SUM => sum += v,
                        DML_REDUCE_FUNCTION_SUM_SQUARE | DML_REDUCE_FUNCTION_L2 => sum += v * v,
                        DML_REDUCE_FUNCTION_L1 => sum += v.abs(),
                        DML_REDUCE_FUNCTION_MULTIPLY => prod *= v,
                        DML_REDUCE_FUNCTION_MAX => max_v = max_v.max(v),
                        DML_REDUCE_FUNCTION_MIN => min_v = min_v.min(v),
                        DML_REDUCE_FUNCTION_ARGMAX => {
                            if r == 0 || v > max_v {
                                max_v = v;
                                best_idx = r;
                            }
                        }
                        DML_REDUCE_FUNCTION_ARGMIN => {
                            if r == 0 || v < min_v {
                                min_v = v;
                                best_idx = r;
                            }
                        }
                        DML_REDUCE_FUNCTION_LOG_SUM_EXP => {
                            max_v = max_v.max(v);
                            vals.push(v);
                        }
                        _ => sum += v,
                    }
                }
                let res = match *func {
                    DML_REDUCE_FUNCTION_SUM | DML_REDUCE_FUNCTION_L1 | DML_REDUCE_FUNCTION_SUM_SQUARE => sum,
                    DML_REDUCE_FUNCTION_AVERAGE => sum / (red_total.max(1) as f64),
                    DML_REDUCE_FUNCTION_L2 => sum.sqrt(),
                    DML_REDUCE_FUNCTION_LOG_SUM => sum.ln(),
                    DML_REDUCE_FUNCTION_LOG_SUM_EXP => {
                        let se: f64 = vals.into_iter().map(|v| (v - max_v).exp()).sum();
                        max_v + se.ln()
                    }
                    DML_REDUCE_FUNCTION_MAX => max_v,
                    DML_REDUCE_FUNCTION_MIN => min_v,
                    DML_REDUCE_FUNCTION_MULTIPLY => prod,
                    DML_REDUCE_FUNCTION_ARGMAX | DML_REDUCE_FUNCTION_ARGMIN => best_idx as f64,
                    _ => sum,
                };
                output.write_f64(out_b, &out_coords, res);
            }
        }
        OpSpec::Mvn { input, scale, bias, output, axes, use_mean, normalize_variance, epsilon, fused } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let sc_b = inputs.get(1).and_then(|x| *x);
            let bi_b = inputs.get(2).and_then(|x| *x);
            let rank = input.sizes.len();
            let mut is_norm = vec![false; rank];
            for &a in axes {
                if a < rank {
                    is_norm[a] = true;
                }
            }
            let norm_dims: Vec<usize> = (0..rank).filter(|&d| is_norm[d]).collect();
            let keep_dims: Vec<usize> = (0..rank).filter(|&d| !is_norm[d]).collect();
            let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let norm_total = norm_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let mut coords = vec![0usize; rank];

            for k in 0..keep_total {
                let mut tmp = k;
                for &d in keep_dims.iter().rev() {
                    let sz = input.sizes[d] as usize;
                    coords[d] = tmp % sz;
                    tmp /= sz;
                }
                let mean = if *use_mean {
                    let mut sum = 0.0f64;
                    for r in 0..norm_total {
                        let mut rt = r;
                        for &d in norm_dims.iter().rev() {
                            let sz = input.sizes[d] as usize;
                            coords[d] = rt % sz;
                            rt /= sz;
                        }
                        sum += input.read_f64(in_b, &coords);
                    }
                    sum / (norm_total.max(1) as f64)
                } else {
                    0.0
                };
                let inv_std = if *normalize_variance {
                    let mut var_sum = 0.0f64;
                    for r in 0..norm_total {
                        let mut rt = r;
                        for &d in norm_dims.iter().rev() {
                            let sz = input.sizes[d] as usize;
                            coords[d] = rt % sz;
                            rt /= sz;
                        }
                        let diff = input.read_f64(in_b, &coords) - mean;
                        var_sum += diff * diff;
                    }
                    1.0 / (var_sum / (norm_total.max(1) as f64) + (*epsilon as f64)).sqrt()
                } else {
                    1.0
                };
                for r in 0..norm_total {
                    let mut rt = r;
                    for &d in norm_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        coords[d] = rt % sz;
                        rt /= sz;
                    }
                    let mut y = (input.read_f64(in_b, &coords) - mean) * inv_std;
                    if let (Some(sd), Some(sb)) = (scale.as_ref(), sc_b) {
                        y *= sd.read_f64(sb, &coords);
                    }
                    if let (Some(bd), Some(bb)) = (bias.as_ref(), bi_b) {
                        y += bd.read_f64(bb, &coords);
                    }
                    if let Some(act) = fused {
                        y = act.apply(y);
                    }
                    output.write_f64(out_b, &coords, y);
                }
            }
        }
        OpSpec::BatchNorm { input, mean, variance, scale, bias, output, epsilon, fused } => {
            let (Some(in_b), Some(mn_b), Some(vr_b), Some(sc_b), Some(bi_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                inputs.get(4).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let m = mean.read_f64(mn_b, &coords);
                let v = variance.read_f64(vr_b, &coords);
                let s = scale.read_f64(sc_b, &coords);
                let b = bias.read_f64(bi_b, &coords);
                let mut y = s * (x - m) / (v + (*epsilon as f64)).sqrt() + b;
                if let Some(act) = fused {
                    y = act.apply(y);
                }
                output.write_f64(out_b, &coords, y);
            }
        }
        OpSpec::BatchNormTraining { input, scale, bias, fused_add, output, out_mean, out_var, epsilon, fused } => {
            ops_tensor::exec_batch_norm_training(
                input, scale, bias, fused_add.as_ref(), output, out_mean, out_var, *epsilon, *fused, inputs, outputs,
            );
        }
        OpSpec::Lrn { input, output, cross_channel, local_size, alpha, beta, bias } => {
            ops_tensor::exec_lrn(input, output, *cross_channel, *local_size, *alpha, *beta, *bias, inputs, outputs);
        }
        OpSpec::LpNorm { input, output, axis, epsilon, p } => {
            ops_tensor::exec_lp_norm(input, output, *axis, *epsilon, *p, inputs, outputs);
        }
        // ---- Tensor / Layout / Sampling / Gather / Scatter / Generation ----
        OpSpec::Slice { .. }
        | OpSpec::Padding { .. }
        | OpSpec::ValueScale2d { .. }
        | OpSpec::Resample { .. }
        | OpSpec::Gather { .. }
        | OpSpec::GatherElements { .. }
        | OpSpec::GatherNd { .. }
        | OpSpec::ScatterElements { .. }
        | OpSpec::ScatterNd { .. }
        | OpSpec::SpaceToDepth { .. }
        | OpSpec::DepthToSpace { .. }
        | OpSpec::Tile { .. }
        | OpSpec::TopK { .. }
        | OpSpec::ArgExtremum { .. }
        | OpSpec::OneHot { .. }
        | OpSpec::DiagonalMatrix { .. }
        | OpSpec::FillConstant { .. }
        | OpSpec::FillSequence { .. }
        | OpSpec::Cumulative { .. }
        | OpSpec::ReverseSubsequences { .. }
        | OpSpec::RandomGenerator { .. }
        | OpSpec::NonZeroCoordinates { .. } => ops_tensor::execute_tensor_op(op, inputs, outputs),

        // ---- Neural Network / Pooling / RNN / Attention / Fold / Unfold ----
        OpSpec::Gemm { .. }
        | OpSpec::MatMulInt { .. }
        | OpSpec::QLinearMatMul { .. }
        | OpSpec::MatMulIntToFloat { .. }
        | OpSpec::Convolution { .. }
        | OpSpec::ConvInt { .. }
        | OpSpec::QLinearConv { .. }
        | OpSpec::AvgPool { .. }
        | OpSpec::QLinearAvgPool { .. }
        | OpSpec::LpPool { .. }
        | OpSpec::MaxPool { .. }
        | OpSpec::MaxUnpool { .. }
        | OpSpec::RoiPool { .. }
        | OpSpec::RoiAlign { .. }
        | OpSpec::Rnn { .. }
        | OpSpec::Lstm { .. }
        | OpSpec::Gru { .. }
        | OpSpec::MultiheadAttention { .. }
        | OpSpec::Fold { .. }
        | OpSpec::Unfold { .. } => ops_nn::execute_nn_op(op, inputs, outputs),

        // ---- Training Gradients & Adam Optimizer ----
        OpSpec::ReluGrad { .. }
        | OpSpec::ClipGrad { .. }
        | OpSpec::AvgPoolGrad { .. }
        | OpSpec::MaxPoolGrad { .. }
        | OpSpec::ResampleGrad { .. }
        | OpSpec::SliceGrad { .. }
        | OpSpec::LrnGrad { .. }
        | OpSpec::BatchNormGrad { .. }
        | OpSpec::RoiAlignGrad { .. }
        | OpSpec::AdamOptimizer { .. } => ops_grad::execute_grad_op(op, inputs, outputs),
    }
}
