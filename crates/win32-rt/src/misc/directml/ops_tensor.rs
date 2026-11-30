//! DirectML CPU execution for tensor shape/layout, sampling, gather/scatter,
//! sorting/selection, generation (including Philox-4x32-10), cumulative ops,
//! and LRN / LpNorm / BatchNormalizationTraining.

use super::abi::*;
use super::ops::{FusedAct, OpSpec, TensorDesc};

#[inline]
fn normalize_index(idx: i64, dim: usize) -> Option<usize> {
    let d = dim as i64;
    let mut i = idx;
    if i < 0 {
        i += d;
    }
    if i >= 0 && i < d {
        Some(i as usize)
    } else {
        None
    }
}

/// Computes `(input_index, weight)` pairs along one axis for DirectML Resample/ResampleGrad.
/// Coordinate mapping (DirectML spec):
/// `OutputTensorX = (InputTensorX + InputPixelOffset) * Scale + OutputPixelOffset`
/// => `InputTensorX = (OutputTensorX - OutputPixelOffset) / Scale - InputPixelOffset`.
pub(super) fn resample_axis_weights(
    out_coord: usize,
    in_size: usize,
    scale: f32,
    in_offset: f32,
    out_offset: f32,
    interp_mode: u32,
    rounding_dir: u32,
    antialiased: bool,
) -> Vec<(usize, f64)> {
    if in_size == 0 || scale == 0.0 {
        return Vec::new();
    }
    let sc = scale as f64;
    let src = (out_coord as f64 - out_offset as f64) / sc - (in_offset as f64);
    let max_i = (in_size - 1) as isize;
    if interp_mode == DML_INTERPOLATION_MODE_NEAREST_NEIGHBOR {
        let idx = if rounding_dir == DML_AXIS_DIRECTION_INCREASING {
            src.ceil() as isize
        } else {
            src.floor() as isize
        };
        return vec![(idx.clamp(0, max_i) as usize, 1.0)];
    }
    // Linear interpolation (with optional antialiasing tent filter when downsampling).
    if antialiased && sc < 1.0 && sc > 0.0 {
        let inv_sc = 1.0 / sc;
        let lo = (src - inv_sc).ceil() as isize;
        let hi = (src + inv_sc).floor() as isize;
        let mut weights = Vec::new();
        let mut sum_w = 0.0f64;
        for i in lo..=hi {
            let clamped = i.clamp(0, max_i) as usize;
            let dist = (src - i as f64).abs() * sc;
            let w = (1.0 - dist).max(0.0);
            if w > 0.0 {
                sum_w += w;
                if let Some(prev) = weights.iter_mut().find(|(idx, _)| *idx == clamped) {
                    prev.1 += w;
                } else {
                    weights.push((clamped, w));
                }
            }
        }
        if sum_w > 0.0 {
            for (_, w) in &mut weights {
                *w /= sum_w;
            }
            return weights;
        }
    }
    let f = src.floor();
    let i0 = (f as isize).clamp(0, max_i) as usize;
    let i1 = (f as isize + 1).clamp(0, max_i) as usize;
    let t = (src - f).clamp(0.0, 1.0);
    if i0 == i1 {
        vec![(i0, 1.0)]
    } else {
        vec![(i0, 1.0 - t), (i1, t)]
    }
}

fn map_pad_coord(idx: isize, dim: usize, mode: u32) -> Option<usize> {
    if idx >= 0 && (idx as usize) < dim {
        return Some(idx as usize);
    }
    let sz = dim as isize;
    match mode {
        DML_PADDING_MODE_CONSTANT => None,
        DML_PADDING_MODE_EDGE => Some(idx.clamp(0, sz - 1) as usize),
        DML_PADDING_MODE_REFLECTION => {
            if sz <= 1 {
                Some(0)
            } else {
                let p = 2 * (sz - 1);
                let mut m = idx.rem_euclid(p);
                if m >= sz {
                    m = p - m;
                }
                Some(m as usize)
            }
        }
        DML_PADDING_MODE_SYMMETRIC => {
            if sz <= 1 {
                Some(0)
            } else {
                let p = 2 * sz;
                let mut m = idx.rem_euclid(p);
                if m >= sz {
                    m = p - 1 - m;
                }
                Some(m as usize)
            }
        }
        DML_PADDING_MODE_WRAP => Some(idx.rem_euclid(sz) as usize),
        _ => None,
    }
}

/// Standard Salmon et al. (2011) Philox-4x32-10 counter-based PRNG block.
fn philox4x32_10(mut ctr: [u32; 4], mut key: [u32; 2]) -> [u32; 4] {
    const M0: u32 = 0xD251_1F53;
    const M1: u32 = 0xCD9E_8D57;
    const W0: u32 = 0x9E37_79B9;
    const W1: u32 = 0xBB67_AE85;
    for _ in 0..10 {
        let p0 = (M0 as u64) * (ctr[0] as u64);
        let p1 = (M1 as u64) * (ctr[2] as u64);
        let hi0 = (p0 >> 32) as u32;
        let lo0 = p0 as u32;
        let hi1 = (p1 >> 32) as u32;
        let lo1 = p1 as u32;
        ctr = [hi1 ^ ctr[1] ^ key[0], lo1, hi0 ^ ctr[3] ^ key[1], lo0];
        key[0] = key[0].wrapping_add(W0);
        key[1] = key[1].wrapping_add(W1);
    }
    ctr
}

fn inc_ctr128(ctr: &mut [u32; 4]) {
    for word in ctr.iter_mut() {
        let (next, overflow) = word.overflowing_add(1);
        *word = next;
        if !overflow {
            break;
        }
    }
}

pub(super) fn exec_batch_norm_training(
    input: &TensorDesc,
    scale: &TensorDesc,
    bias: &TensorDesc,
    fused_add: Option<&TensorDesc>,
    output: &TensorDesc,
    out_mean: &TensorDesc,
    out_var: &TensorDesc,
    epsilon: f32,
    fused: Option<FusedAct>,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(sc_b), Some(bi_b)) = (
        inputs.first().and_then(|x| *x),
        inputs.get(1).and_then(|x| *x),
        inputs.get(2).and_then(|x| *x),
    ) else {
        return;
    };
    let fa_b = inputs.get(3).and_then(|x| *x);
    let (o0, rest) = match outputs.split_first_mut() {
        Some(x) => x,
        None => return,
    };
    let (o1, rest2) = match rest.split_first_mut() {
        Some(x) => x,
        None => return,
    };
    let (Some(out_b), Some(mean_b), Some(var_b)) = (
        o0.as_deref_mut(),
        o1.as_deref_mut(),
        rest2.first_mut().and_then(|x| x.as_deref_mut()),
    ) else {
        return;
    };

    // Determine normalization axes: every axis where out_mean has size 1 (while input may be >1).
    let rank = input.sizes.len();
    let mut norm_dims = Vec::new();
    let mut keep_dims = Vec::new();
    for d in 0..rank {
        let m_sz = if d < out_mean.sizes.len() { out_mean.sizes[d] } else { 1 };
        if m_sz == 1 && input.sizes[d] > 1 {
            norm_dims.push(d);
        } else {
            keep_dims.push(d);
        }
    }
    if norm_dims.is_empty() && rank >= 2 {
        // Default spatial batch norm: normalize N and spatial dims, keep C (dim 1).
        keep_dims = vec![1];
        norm_dims = (0..rank).filter(|&d| d != 1).collect();
    }

    let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
    let norm_total = norm_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
    let mut coords = vec![0usize; rank];

    for k in 0..keep_total {
        let mut kt = k;
        for &d in keep_dims.iter().rev() {
            let sz = input.sizes[d] as usize;
            coords[d] = kt % sz;
            kt /= sz;
        }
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
        let mean = sum / (norm_total.max(1) as f64);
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
        let var = var_sum / (norm_total.max(1) as f64);
        let inv_std = 1.0 / (var + epsilon as f64).sqrt();

        // Write mean & variance at the broadcast coordinates.
        let mut stat_coords = vec![0usize; out_mean.sizes.len()];
        for d in 0..stat_coords.len() {
            stat_coords[d] = if out_mean.sizes[d] == 1 { 0 } else { coords[d] };
        }
        out_mean.write_f64(mean_b, &stat_coords, mean);
        out_var.write_f64(var_b, &stat_coords, var);

        for r in 0..norm_total {
            let mut rt = r;
            for &d in norm_dims.iter().rev() {
                let sz = input.sizes[d] as usize;
                coords[d] = rt % sz;
                rt /= sz;
            }
            let x = input.read_f64(in_b, &coords);
            let s = scale.read_f64(sc_b, &coords);
            let b = bias.read_f64(bi_b, &coords);
            let mut y = s * (x - mean) * inv_std + b;
            if let (Some(fd), Some(fb)) = (fused_add, fa_b) {
                y += fd.read_f64(fb, &coords);
            }
            if let Some(act) = fused {
                y = act.apply(y);
            }
            output.write_f64(out_b, &coords, y);
        }
    }
}

pub(super) fn exec_lrn(
    input: &TensorDesc,
    output: &TensorDesc,
    cross_channel: bool,
    local_size: u32,
    alpha: f32,
    beta: f32,
    bias: f32,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(out_b)) = (
        inputs.first().and_then(|x| *x),
        outputs.first_mut().and_then(|x| x.as_deref_mut()),
    ) else {
        return;
    };
    let n_sz = input.sizes[0] as usize;
    let c_sz = input.sizes[1] as usize;
    let h_sz = input.sizes[2] as usize;
    let w_sz = input.sizes[3] as usize;
    let ls = local_size as isize;
    let half_lo = (ls - 1) / 2;
    let half_hi = ls / 2;
    let norm_denom = if cross_channel { ls as f64 } else { (ls * ls) as f64 };
    let scale_f = (alpha as f64) / norm_denom;

    for n in 0..n_sz {
        for c in 0..c_sz {
            for h in 0..h_sz {
                for w in 0..w_sz {
                    let mut sq_sum = 0.0f64;
                    if cross_channel {
                        let c0 = (c as isize - half_lo).max(0) as usize;
                        let c1 = (c as isize + half_hi).min(c_sz as isize - 1) as usize;
                        for cc in c0..=c1 {
                            let v = input.read_f64(in_b, &[n, cc, h, w]);
                            sq_sum += v * v;
                        }
                    } else {
                        let h0 = (h as isize - half_lo).max(0) as usize;
                        let h1 = (h as isize + half_hi).min(h_sz as isize - 1) as usize;
                        let w0 = (w as isize - half_lo).max(0) as usize;
                        let w1 = (w as isize + half_hi).min(w_sz as isize - 1) as usize;
                        for hh in h0..=h1 {
                            for ww in w0..=w1 {
                                let v = input.read_f64(in_b, &[n, c, hh, ww]);
                                sq_sum += v * v;
                            }
                        }
                    }
                    let denom = ((bias as f64) + scale_f * sq_sum).powf(beta as f64);
                    let x = input.read_f64(in_b, &[n, c, h, w]);
                    output.write_f64(out_b, &[n, c, h, w], x / denom);
                }
            }
        }
    }
}

pub(super) fn exec_lp_norm(
    input: &TensorDesc,
    output: &TensorDesc,
    axis: usize,
    epsilon: f32,
    p: u32,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(out_b)) = (
        inputs.first().and_then(|x| *x),
        outputs.first_mut().and_then(|x| x.as_deref_mut()),
    ) else {
        return;
    };
    let rank = input.sizes.len();
    let ax_len = input.sizes[axis] as usize;
    let keep_dims: Vec<usize> = (0..rank).filter(|&d| d != axis).collect();
    let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
    let mut coords = vec![0usize; rank];
    let pf = p as f64;
    let inv_p = 1.0 / pf;
    let eps = epsilon as f64;

    for k in 0..keep_total {
        let mut kt = k;
        for &d in keep_dims.iter().rev() {
            let sz = input.sizes[d] as usize;
            coords[d] = kt % sz;
            kt /= sz;
        }
        let mut sum = 0.0f64;
        for i in 0..ax_len {
            coords[axis] = i;
            let v = input.read_f64(in_b, &coords).abs();
            sum += if p == 1 { v } else if p == 2 { v * v } else { v.powf(pf) };
        }
        let norm = (sum.powf(inv_p)).max(eps);
        for i in 0..ax_len {
            coords[axis] = i;
            let v = input.read_f64(in_b, &coords);
            output.write_f64(out_b, &coords, v / norm);
        }
    }
}

pub(super) fn execute_tensor_op(op: &OpSpec, inputs: &[Option<&[u8]>], outputs: &mut [Option<&mut [u8]>]) {
    match op {
        OpSpec::Slice { input, output, offsets, sizes, strides } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                let mut valid = true;
                for d in 0..rank {
                    let st = strides[d] as isize;
                    let start = if st > 0 {
                        offsets[d] as isize
                    } else {
                        offsets[d] as isize + sizes[d] as isize - 1
                    };
                    let pos = start + (out_coords[d] as isize) * st;
                    if pos < 0 || pos >= input.sizes[d] as isize {
                        valid = false;
                        break;
                    }
                    in_coords[d] = pos as usize;
                }
                if valid {
                    output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                }
            }
        }
        OpSpec::Padding { input, output, mode, pad_value, start_pad } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                let mut in_bounds = true;
                for d in 0..rank {
                    let rel = out_coords[d] as isize - start_pad[d] as isize;
                    if let Some(mapped) = map_pad_coord(rel, input.sizes[d] as usize, *mode) {
                        in_coords[d] = mapped;
                    } else {
                        in_bounds = false;
                        break;
                    }
                }
                if in_bounds {
                    output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                } else {
                    output.write_f64(out_b, &out_coords, *pad_value);
                }
            }
        }
        OpSpec::ValueScale2d { input, output, scale, bias } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = [0usize; 4];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let c = coords[1];
                let b = bias.get(c).copied().unwrap_or(0.0) as f64;
                let x = input.read_f64(in_b, &coords);
                output.write_f64(out_b, &coords, x * (*scale as f64) + b);
            }
        }
        OpSpec::Resample {
            input,
            output,
            interp_mode,
            rounding_dir,
            scales,
            in_offsets,
            out_offsets,
            antialiased,
        } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            // Precompute per-axis sample tables for speed.
            let axis_tables: Vec<Vec<Vec<(usize, f64)>>> = (0..rank)
                .map(|d| {
                    (0..output.sizes[d] as usize)
                        .map(|o| {
                            resample_axis_weights(
                                o,
                                input.sizes[d] as usize,
                                scales[d],
                                in_offsets[d],
                                out_offsets[d],
                                *interp_mode,
                                *rounding_dir,
                                *antialiased,
                            )
                        })
                        .collect()
                })
                .collect();

            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                // Recursive/iterative tensor product over per-axis samples.
                let mut total_combos = 1usize;
                for d in 0..rank {
                    total_combos *= axis_tables[d][out_coords[d]].len();
                }
                let mut acc = 0.0f64;
                for combo in 0..total_combos {
                    let mut tmp = combo;
                    let mut w = 1.0f64;
                    for d in (0..rank).rev() {
                        let tab = &axis_tables[d][out_coords[d]];
                        let (idx, dw) = tab[tmp % tab.len()];
                        tmp /= tab.len();
                        in_coords[d] = idx;
                        w *= dw;
                    }
                    acc += w * input.read_f64(in_b, &in_coords);
                }
                output.write_f64(out_b, &out_coords, acc);
            }
        }
        OpSpec::Gather { input, indices, output, axis, index_dims } => {
            let (Some(in_b), Some(idx_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let r_in = input.sizes.len();
            let r_idx = indices.sizes.len();
            let r_out = output.sizes.len();
            let k = *index_dims;
            let tail = r_in - 1 - *axis;
            let idx_start_out = r_out.saturating_sub(tail + k);
            let mut out_coords = vec![0usize; r_out];
            let mut idx_coords = vec![0usize; r_idx];
            let mut in_coords = vec![0usize; r_in];

            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                // Build indices coords from the k index dims in output (right-aligned in indices).
                idx_coords.fill(0);
                for j in 0..k {
                    if idx_start_out + j < r_out {
                        idx_coords[r_idx - k + j] = out_coords[idx_start_out + j];
                    }
                }
                let raw_idx = indices.read_i64(idx_b, &idx_coords);
                let Some(norm_i) = normalize_index(raw_idx, input.sizes[*axis] as usize) else {
                    output.write_f64(out_b, &out_coords, 0.0);
                    continue;
                };
                // Fill input coords: head (right-aligned into 0..axis), gathered axis, tail (axis+1..r_in).
                in_coords.fill(0);
                for d in 0..*axis {
                    let from_end = *axis - d;
                    if from_end <= idx_start_out {
                        in_coords[d] = out_coords[idx_start_out - from_end];
                    }
                }
                in_coords[*axis] = norm_i;
                for t in 0..tail {
                    in_coords[*axis + 1 + t] = out_coords[r_out - tail + t];
                }
                output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
            }
        }
        OpSpec::GatherElements { input, indices, output, axis } => {
            let (Some(in_b), Some(idx_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                in_coords.copy_from_slice(&out_coords);
                let raw_idx = indices.read_i64(idx_b, &out_coords);
                if let Some(ni) = normalize_index(raw_idx, input.sizes[*axis] as usize) {
                    in_coords[*axis] = ni;
                    output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                } else {
                    output.write_f64(out_b, &out_coords, 0.0);
                }
            }
        }
        OpSpec::GatherNd { input, indices, output, input_dims, indices_dims, batch_dims } => {
            let (Some(in_b), Some(idx_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let r_in = input.sizes.len();
            let r_idx = indices.sizes.len();
            let r_out = output.sizes.len();
            let in_dims = *input_dims;
            let idx_dims = *indices_dims;
            let b = *batch_dims;
            let k = indices.sizes[r_idx - 1] as usize;
            if in_dims == 0
                || in_dims > r_in
                || idx_dims == 0
                || idx_dims > r_idx
                || b >= idx_dims
                || b + k > in_dims
            {
                return;
            }
            let in_pad = r_in - in_dims;
            let idx_pad = r_idx - idx_dims;
            let prefix_dims = &indices.sizes[idx_pad..r_idx - 1];
            let prefix_total = prefix_dims.iter().fold(1usize, |a, &v| a * v as usize);
            let slice_dims = &input.sizes[in_pad + b + k..r_in];
            let slice_total = slice_dims.iter().fold(1usize, |a, &v| a * v as usize);

            let mut idx_coords = vec![0usize; r_idx];
            let mut in_coords = vec![0usize; r_in];
            let mut out_coords = vec![0usize; r_out];

            for pt in 0..prefix_total {
                idx_coords.fill(0);
                let mut tmp = pt;
                for d in (0..prefix_dims.len()).rev() {
                    let sz = prefix_dims[d] as usize;
                    idx_coords[idx_pad + d] = tmp % sz;
                    tmp /= sz;
                }
                in_coords.fill(0);
                let mut ok = true;
                for d in 0..b {
                    in_coords[in_pad + d] = idx_coords[idx_pad + d];
                }
                for j in 0..k {
                    idx_coords[r_idx - 1] = j;
                    let raw = indices.read_i64(idx_b, &idx_coords);
                    if let Some(ni) = normalize_index(raw, input.sizes[in_pad + b + j] as usize) {
                        in_coords[in_pad + b + j] = ni;
                    } else {
                        ok = false;
                        break;
                    }
                }
                for st in 0..slice_total {
                    let mut stmp = st;
                    for d in (0..slice_dims.len()).rev() {
                        let sz = slice_dims[d] as usize;
                        in_coords[in_pad + b + k + d] = stmp % sz;
                        stmp /= sz;
                    }
                    // Map (prefix_coords, slice_coords) into output coords (right-aligned).
                    out_coords.fill(0);
                    let total_logical = prefix_dims.len() + slice_dims.len();
                    for ld in 0..total_logical {
                        let val = if ld < prefix_dims.len() {
                            idx_coords[idx_pad + ld]
                        } else {
                            in_coords[in_pad + b + k + (ld - prefix_dims.len())]
                        };
                        let from_end = total_logical - ld;
                        if from_end <= r_out {
                            out_coords[r_out - from_end] = val;
                        }
                    }
                    if ok {
                        output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                    } else {
                        output.write_f64(out_b, &out_coords, 0.0);
                    }
                }
            }
        }
        OpSpec::ScatterElements { input, indices, updates, output, axis } => {
            let (Some(in_b), Some(idx_b), Some(upd_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                output.copy_elem_from(out_b, &coords, input, in_b, &coords);
            }
            let mut dst_coords = vec![0usize; rank];
            for flat in 0..indices.elem_count() {
                indices.linear_to_coords(flat, &mut coords);
                dst_coords.copy_from_slice(&coords);
                let raw = indices.read_i64(idx_b, &coords);
                if let Some(ni) = normalize_index(raw, output.sizes[*axis] as usize) {
                    dst_coords[*axis] = ni;
                    output.copy_elem_from(out_b, &dst_coords, updates, upd_b, &coords);
                }
            }
        }
        OpSpec::ScatterNd { input, indices, updates, output, input_dims, indices_dims } => {
            let (Some(in_b), Some(idx_b), Some(upd_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let r_out = output.sizes.len();
            let mut out_coords = vec![0usize; r_out];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                output.copy_elem_from(out_b, &out_coords, input, in_b, &out_coords);
            }
            let r_idx = indices.sizes.len();
            let r_upd = updates.sizes.len();
            let in_dims = *input_dims;
            let idx_dims = *indices_dims;
            let k = indices.sizes[r_idx - 1] as usize;
            if in_dims == 0 || in_dims > r_out || idx_dims == 0 || idx_dims > r_idx || k > in_dims {
                return;
            }
            let out_pad = r_out - in_dims;
            let idx_pad = r_idx - idx_dims;
            let prefix_dims = &indices.sizes[idx_pad..r_idx - 1];
            let prefix_total = prefix_dims.iter().fold(1usize, |a, &v| a * v as usize);
            let slice_dims = &output.sizes[out_pad + k..r_out];
            let slice_total = slice_dims.iter().fold(1usize, |a, &v| a * v as usize);
            let mut idx_coords = vec![0usize; r_idx];
            let mut upd_coords = vec![0usize; r_upd];

            for pt in 0..prefix_total {
                idx_coords.fill(0);
                let mut tmp = pt;
                for d in (0..prefix_dims.len()).rev() {
                    let sz = prefix_dims[d] as usize;
                    idx_coords[idx_pad + d] = tmp % sz;
                    tmp /= sz;
                }
                out_coords.fill(0);
                let mut ok = true;
                for j in 0..k {
                    idx_coords[r_idx - 1] = j;
                    let raw = indices.read_i64(idx_b, &idx_coords);
                    if let Some(ni) = normalize_index(raw, output.sizes[out_pad + j] as usize) {
                        out_coords[out_pad + j] = ni;
                    } else {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                for st in 0..slice_total {
                    let mut stmp = st;
                    for d in (0..slice_dims.len()).rev() {
                        let sz = slice_dims[d] as usize;
                        out_coords[out_pad + k + d] = stmp % sz;
                        stmp /= sz;
                    }
                    upd_coords.fill(0);
                    let total_logical = prefix_dims.len() + slice_dims.len();
                    for ld in 0..total_logical {
                        let val = if ld < prefix_dims.len() {
                            idx_coords[idx_pad + ld]
                        } else {
                            out_coords[out_pad + k + (ld - prefix_dims.len())]
                        };
                        let from_end = total_logical - ld;
                        if from_end <= r_upd {
                            upd_coords[r_upd - from_end] = val;
                        }
                    }
                    output.copy_elem_from(out_b, &out_coords, updates, upd_b, &upd_coords);
                }
            }
        }
        OpSpec::SpaceToDepth { input, output, block_size, order } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let n_sz = input.sizes[0] as usize;
            let c_in = input.sizes[1] as usize;
            let h_out = output.sizes[2] as usize;
            let w_out = output.sizes[3] as usize;
            let b = *block_size;
            for n in 0..n_sz {
                for c in 0..c_in {
                    for oh in 0..h_out {
                        for ow in 0..w_out {
                            for bh in 0..b {
                                for bw in 0..b {
                                    let oc = if *order == DML_DEPTH_SPACE_ORDER_COLUMN_ROW_DEPTH {
                                        c * (b * b) + bh * b + bw
                                    } else {
                                        (bh * b + bw) * c_in + c
                                    };
                                    output.copy_elem_from(
                                        out_b,
                                        &[n, oc, oh, ow],
                                        input,
                                        in_b,
                                        &[n, c, oh * b + bh, ow * b + bw],
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        OpSpec::DepthToSpace { input, output, block_size, order } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let n_sz = output.sizes[0] as usize;
            let c_out = output.sizes[1] as usize;
            let h_in = input.sizes[2] as usize;
            let w_in = input.sizes[3] as usize;
            let b = *block_size;
            for n in 0..n_sz {
                for c in 0..c_out {
                    for ih in 0..h_in {
                        for iw in 0..w_in {
                            for bh in 0..b {
                                for bw in 0..b {
                                    let ic = if *order == DML_DEPTH_SPACE_ORDER_COLUMN_ROW_DEPTH {
                                        c * (b * b) + bh * b + bw
                                    } else {
                                        (bh * b + bw) * c_out + c
                                    };
                                    output.copy_elem_from(
                                        out_b,
                                        &[n, c, ih * b + bh, iw * b + bw],
                                        input,
                                        in_b,
                                        &[n, ic, ih, iw],
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        OpSpec::Tile { input, output } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = output.sizes.len();
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                for d in 0..rank {
                    in_coords[d] = out_coords[d] % (input.sizes[d] as usize);
                }
                output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
            }
        }
        OpSpec::TopK { input, out_values, out_indices, axis, k, direction } => {
            let Some(in_b) = inputs.first().and_then(|x| *x) else { return };
            let (o0, rest) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (Some(val_b), Some(idx_b)) = (
                o0.as_deref_mut(),
                rest.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let ax_len = input.sizes[*axis] as usize;
            let keep_dims: Vec<usize> = (0..rank).filter(|&d| d != *axis).collect();
            let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let mut coords = vec![0usize; rank];
            let mut items: Vec<(f64, usize)> = Vec::with_capacity(ax_len);

            for ki in 0..keep_total {
                let mut kt = ki;
                for &d in keep_dims.iter().rev() {
                    let sz = input.sizes[d] as usize;
                    coords[d] = kt % sz;
                    kt /= sz;
                }
                items.clear();
                for i in 0..ax_len {
                    coords[*axis] = i;
                    items.push((input.read_f64(in_b, &coords), i));
                }
                items.sort_by(|(va, ia), (vb, ib)| {
                    let ord = if *direction == DML_AXIS_DIRECTION_INCREASING {
                        va.total_cmp(vb)
                    } else {
                        vb.total_cmp(va)
                    };
                    ord.then_with(|| ia.cmp(ib))
                });
                for j in 0..(*k).min(ax_len) {
                    let (v, orig_idx) = items[j];
                    coords[*axis] = j;
                    out_values.write_f64(val_b, &coords, v);
                    out_indices.write_i64(idx_b, &coords, orig_idx as i64);
                }
            }
        }
        OpSpec::ArgExtremum { input, output, axes, direction, is_max } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let mut is_red = vec![false; rank];
            for &a in axes {
                if a < rank {
                    is_red[a] = true;
                }
            }
            let red_dims: Vec<usize> = (0..rank).filter(|&d| is_red[d]).collect();
            let red_total = red_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            let pick_last = *direction == DML_AXIS_DIRECTION_DECREASING;

            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                in_coords.copy_from_slice(&out_coords);
                let mut best_v = if *is_max { f64::NEG_INFINITY } else { f64::INFINITY };
                let mut best_idx = 0usize;
                for r in 0..red_total {
                    let mut tmp = r;
                    for &d in red_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        in_coords[d] = tmp % sz;
                        tmp /= sz;
                    }
                    let v = input.read_f64(in_b, &in_coords);
                    let better = if r == 0 {
                        true
                    } else if *is_max {
                        if pick_last { v >= best_v } else { v > best_v }
                    } else if pick_last {
                        v <= best_v
                    } else {
                        v < best_v
                    };
                    if better {
                        best_v = v;
                        best_idx = r;
                    }
                }
                output.write_i64(out_b, &out_coords, best_idx as i64);
            }
        }
        OpSpec::OneHot { indices, values, output, axis } => {
            let (Some(idx_b), Some(val_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut v0_coords = vec![0usize; values.sizes.len()];
            let mut v1_coords = vec![0usize; values.sizes.len()];
            values.linear_to_coords(0, &mut v0_coords);
            values.linear_to_coords(1, &mut v1_coords);
            let depth = output.sizes[*axis] as i64;
            let rank = output.sizes.len();
            let mut out_coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut out_coords);
                let mut idx = indices.read_i64(idx_b, &out_coords);
                if idx < 0 {
                    idx += depth;
                }
                let is_on = idx == out_coords[*axis] as i64;
                if is_on {
                    output.copy_elem_from(out_b, &out_coords, values, val_b, &v1_coords);
                } else {
                    output.copy_elem_from(out_b, &out_coords, values, val_b, &v0_coords);
                }
            }
        }
        OpSpec::DiagonalMatrix { input, output, value, diag_begin, diag_end, .. } => {
            let Some(out_b) = outputs.first_mut().and_then(|x| x.as_deref_mut()) else { return };
            let in_b = inputs.first().and_then(|x| *x);
            let rank = output.sizes.len();
            let mut coords = vec![0usize; rank];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                let row = coords[rank - 2] as i64;
                let col = coords[rank - 1] as i64;
                let diag = col - row;
                // DirectML half-open [DiagonalFillBegin, DiagonalFillEnd), reversed when begin > end.
                let use_value = (*diag_end >= *diag_begin) ^ (diag >= *diag_begin) ^ (diag < *diag_end);
                if use_value {
                    output.write_f64(out_b, &coords, *value);
                } else if let (Some(id), Some(ib)) = (input.as_ref(), in_b) {
                    output.copy_elem_from(out_b, &coords, id, ib, &coords);
                } else {
                    output.write_f64(out_b, &coords, 0.0);
                }
            }
        }
        OpSpec::FillConstant { output, value } => {
            let Some(out_b) = outputs.first_mut().and_then(|x| x.as_deref_mut()) else { return };
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                output.write_f64(out_b, &coords, *value);
            }
        }
        OpSpec::FillSequence { output, start, delta } => {
            let Some(out_b) = outputs.first_mut().and_then(|x| x.as_deref_mut()) else { return };
            let mut coords = vec![0usize; output.sizes.len()];
            for flat in 0..output.elem_count() {
                output.linear_to_coords(flat, &mut coords);
                output.write_f64(out_b, &coords, *start + (flat as f64) * (*delta));
            }
        }
        OpSpec::Cumulative { input, output, axis, direction, exclusive, is_product } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let ax_len = input.sizes[*axis] as usize;
            let keep_dims: Vec<usize> = (0..rank).filter(|&d| d != *axis).collect();
            let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let mut coords = vec![0usize; rank];
            let reverse = *direction == DML_AXIS_DIRECTION_DECREASING;

            for k in 0..keep_total {
                let mut kt = k;
                for &d in keep_dims.iter().rev() {
                    let sz = input.sizes[d] as usize;
                    coords[d] = kt % sz;
                    kt /= sz;
                }
                let mut acc = if *is_product { 1.0 } else { 0.0 };
                for step in 0..ax_len {
                    let i = if reverse { ax_len - 1 - step } else { step };
                    coords[*axis] = i;
                    let x = input.read_f64(in_b, &coords);
                    if *exclusive {
                        output.write_f64(out_b, &coords, acc);
                        if *is_product { acc *= x; } else { acc += x; }
                    } else {
                        if *is_product { acc *= x; } else { acc += x; }
                        output.write_f64(out_b, &coords, acc);
                    }
                }
            }
        }
        OpSpec::ReverseSubsequences { input, seq_lengths, output, axis } => {
            let (Some(in_b), Some(sl_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let ax_len = input.sizes[*axis] as usize;
            let keep_dims: Vec<usize> = (0..rank).filter(|&d| d != *axis).collect();
            let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];

            for k in 0..keep_total {
                let mut kt = k;
                for &d in keep_dims.iter().rev() {
                    let sz = input.sizes[d] as usize;
                    out_coords[d] = kt % sz;
                    kt /= sz;
                }
                out_coords[*axis] = 0;
                let rev_len = (seq_lengths.read_i64(sl_b, &out_coords).max(0) as usize).min(ax_len);
                in_coords.copy_from_slice(&out_coords);
                for i in 0..ax_len {
                    out_coords[*axis] = i;
                    in_coords[*axis] = if i < rev_len { rev_len - 1 - i } else { i };
                    output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                }
            }
        }
        OpSpec::RandomGenerator { input_state, output, output_state } => {
            let Some(st_in_b) = inputs.first().and_then(|x| *x) else { return };
            let (o0, rest) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let Some(out_b) = o0.as_deref_mut() else { return };
            let mut st_out_b = rest.first_mut().and_then(|x| x.as_deref_mut());

            // Read 6 u32 state values: [ctr0, ctr1, ctr2, ctr3, key0, key1].
            let mut st_coords = vec![0usize; input_state.sizes.len()];
            let mut st_vals = [0u32; 6];
            for (i, slot) in st_vals.iter_mut().enumerate() {
                if i < input_state.elem_count() {
                    input_state.linear_to_coords(i, &mut st_coords);
                    *slot = input_state.read_bits(st_in_b, &st_coords) as u32;
                }
            }
            let mut ctr = [st_vals[0], st_vals[1], st_vals[2], st_vals[3]];
            let key = [st_vals[4], st_vals[5]];

            let mut out_coords = vec![0usize; output.sizes.len()];
            let n = output.elem_count();
            let elem_bits = output.elem_bits();
            let mut block = [0u32; 4];
            let mut word_idx = 4usize;

            for flat in 0..n {
                output.linear_to_coords(flat, &mut out_coords);
                if elem_bits == 64 {
                    if word_idx + 2 > 4 {
                        block = philox4x32_10(ctr, key);
                        inc_ctr128(&mut ctr);
                        word_idx = 0;
                    }
                    let lo = block[word_idx] as u64;
                    let hi = block[word_idx + 1] as u64;
                    word_idx += 2;
                    output.write_bits(out_b, &out_coords, lo | (hi << 32));
                } else {
                    if word_idx >= 4 {
                        block = philox4x32_10(ctr, key);
                        inc_ctr128(&mut ctr);
                        word_idx = 0;
                    }
                    let w = block[word_idx] as u64;
                    word_idx += 1;
                    output.write_bits(out_b, &out_coords, w);
                }
            }

            if let (Some(ost_desc), Some(ost_b)) = (output_state.as_ref(), st_out_b.as_deref_mut()) {
                let mut sc = vec![0usize; ost_desc.sizes.len()];
                let final_st = [ctr[0], ctr[1], ctr[2], ctr[3], key[0], key[1]];
                for (i, &w) in final_st.iter().enumerate() {
                    if i < ost_desc.elem_count() {
                        ost_desc.linear_to_coords(i, &mut sc);
                        ost_desc.write_bits(ost_b, &sc, w as u64);
                    }
                }
            }
        }
        OpSpec::NonZeroCoordinates { input, out_count, out_coords } => {
            let Some(in_b) = inputs.first().and_then(|x| *x) else { return };
            let (o0, rest) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (Some(cnt_b), Some(crd_b)) = (
                o0.as_deref_mut(),
                rest.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let rank = input.sizes.len();
            let crd_rank = out_coords.sizes.len();
            let mut in_coords = vec![0usize; rank];
            let mut dst_coords = vec![0usize; crd_rank];
            let max_rows = if crd_rank >= 2 { out_coords.sizes[crd_rank - 2] as usize } else { 0 };
            let mut found = 0usize;
            for flat in 0..input.elem_count() {
                input.linear_to_coords(flat, &mut in_coords);
                if input.read_f64(in_b, &in_coords) != 0.0 {
                    if found < max_rows && crd_rank >= 2 {
                        dst_coords.fill(0);
                        dst_coords[crd_rank - 2] = found;
                        for (d, &cval) in in_coords.iter().enumerate() {
                            if d < out_coords.sizes[crd_rank - 1] as usize {
                                dst_coords[crd_rank - 1] = d;
                                out_coords.write_i64(crd_b, &dst_coords, cval as i64);
                            }
                        }
                    }
                    found += 1;
                }
            }
            let z = vec![0usize; out_count.sizes.len()];
            out_count.write_i64(cnt_b, &z, found as i64);
        }
        _ => {}
    }
}
