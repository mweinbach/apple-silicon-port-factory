//! DirectML CPU execution for GEMM, integer/quantized MatMul & Convolution,
//! Pooling (Average/QLinearAvg/LP/Max/MaxUnpool/ROI/ROIAlign), RNN/LSTM/GRU,
//! MultiheadAttention (including GQA), and Fold/Unfold.

use super::abi::*;
use super::ops::{quantize_saturate, FusedAct, OpSpec, TensorDesc};

#[cfg(target_vendor = "apple")]
#[link(name = "Accelerate", kind = "framework")]
extern "C" {
    fn cblas_sgemm(
        order: i32,
        trans_a: i32,
        trans_b: i32,
        m: i32,
        n: i32,
        k: i32,
        alpha: f32,
        a: *const f32,
        lda: i32,
        b: *const f32,
        ldb: i32,
        beta: f32,
        c: *mut f32,
        ldc: i32,
    );
}

#[cfg(target_vendor = "apple")]
fn is_contiguous_row_major(td: &TensorDesc) -> bool {
    let mut expected = 1u64;
    for d in (0..td.sizes.len()).rev() {
        let sz = td.sizes[d] as u64;
        if sz > 1 && td.strides[d] as u64 != expected {
            return false;
        }
        let Some(next) = expected.checked_mul(sz) else {
            return false;
        };
        expected = next;
    }
    true
}

#[cfg(target_vendor = "apple")]
fn matches_batch_dims(td: &TensorDesc, batch_dims: &[u32]) -> bool {
    let tb = td.sizes.len().saturating_sub(2);
    let ob = batch_dims.len();
    if tb > ob && td.sizes[..tb - ob].iter().any(|&s| s != 1) {
        return false;
    }
    for rev_i in 0..ob {
        let out_sz = batch_dims[ob - 1 - rev_i];
        let td_sz = if rev_i < tb { td.sizes[tb - 1 - rev_i] } else { 1 };
        if td_sz != out_sz {
            return false;
        }
    }
    true
}

/// Fast path for contiguous row-major `f32` CPU GEMM (no striding or batch broadcast on A/B)
/// backed by Apple Accelerate `cblas_sgemm`, with full support for broadcast `C` and fused
/// activations.
#[cfg(target_vendor = "apple")]
#[allow(clippy::too_many_arguments)]
fn try_gemm_f32_accelerate(
    a: &TensorDesc,
    b: &TensorDesc,
    c: Option<&TensorDesc>,
    output: &TensorDesc,
    trans_a: bool,
    trans_b: bool,
    alpha: f32,
    beta: f32,
    fused: Option<FusedAct>,
    ab: &[u8],
    bb: &[u8],
    cb: Option<&[u8]>,
    out_b: &mut [u8],
) -> bool {
    const CBLAS_ROW_MAJOR: i32 = 101;
    const CBLAS_NO_TRANS: i32 = 111;
    const CBLAS_TRANS: i32 = 112;

    if !cfg!(target_endian = "little")
        || a.data_type != DML_TENSOR_DATA_TYPE_FLOAT32
        || b.data_type != DML_TENSOR_DATA_TYPE_FLOAT32
        || output.data_type != DML_TENSOR_DATA_TYPE_FLOAT32
    {
        return false;
    }
    if !(ab.as_ptr() as usize).is_multiple_of(4)
        || !(bb.as_ptr() as usize).is_multiple_of(4)
        || !(out_b.as_ptr() as usize).is_multiple_of(4)
    {
        return false;
    }
    let (a_rank, b_rank, out_rank) = (a.sizes.len(), b.sizes.len(), output.sizes.len());
    if a_rank < 2 || b_rank < 2 || out_rank < 2 {
        return false;
    }
    let m = output.sizes[out_rank - 2] as usize;
    let n = output.sizes[out_rank - 1] as usize;
    let a_rows = a.sizes[a_rank - 2] as usize;
    let a_cols = a.sizes[a_rank - 1] as usize;
    let b_rows = b.sizes[b_rank - 2] as usize;
    let b_cols = b.sizes[b_rank - 1] as usize;
    let k = if trans_a { a_rows } else { a_cols };
    if (if trans_a { a_cols != m } else { a_rows != m })
        || (if trans_b { b_rows != n || b_cols != k } else { b_rows != k || b_cols != n })
    {
        return false;
    }
    if m == 0 || n == 0 || k == 0 {
        return false;
    }
    if !is_contiguous_row_major(a)
        || !is_contiguous_row_major(b)
        || !is_contiguous_row_major(output)
    {
        return false;
    }
    let batch_dims = &output.sizes[..out_rank - 2];
    let Some(batch_total) = batch_dims
        .iter()
        .try_fold(1usize, |acc, &v| acc.checked_mul(v as usize))
    else {
        return false;
    };
    if batch_total == 0 {
        return true;
    }
    if !matches_batch_dims(a, batch_dims) || !matches_batch_dims(b, batch_dims) {
        return false;
    }
    let (Some(a_mat), Some(b_mat), Some(o_mat)) =
        (m.checked_mul(k), k.checked_mul(n), m.checked_mul(n))
    else {
        return false;
    };
    let (Some(total_a), Some(total_b), Some(total_out)) = (
        batch_total.checked_mul(a_mat),
        batch_total.checked_mul(b_mat),
        batch_total.checked_mul(o_mat),
    ) else {
        return false;
    };
    let (Some(a_need), Some(b_need), Some(o_need)) =
        (total_a.checked_mul(4), total_b.checked_mul(4), total_out.checked_mul(4))
    else {
        return false;
    };
    if ab.len() < a_need || bb.len() < b_need || out_b.len() < o_need {
        return false;
    }
    let (Ok(m_i), Ok(n_i), Ok(k_i), Ok(lda), Ok(ldb), Ok(ldc)) = (
        i32::try_from(m),
        i32::try_from(n),
        i32::try_from(k),
        i32::try_from(a_cols.max(1)),
        i32::try_from(b_cols.max(1)),
        i32::try_from(n.max(1)),
    ) else {
        return false;
    };

    let mut eff_beta = 0.0f32;
    let mut post_add_c = false;
    if let (Some(c_desc), Some(c_buf)) = (c, cb) {
        if beta != 0.0 {
            let cr = c_desc.sizes.len();
            if c_desc.data_type == DML_TENSOR_DATA_TYPE_FLOAT32
                && cr >= 2
                && c_desc.sizes[cr - 2] as usize == m
                && c_desc.sizes[cr - 1] as usize == n
                && is_contiguous_row_major(c_desc)
                && matches_batch_dims(c_desc, batch_dims)
                && c_buf.len() >= o_need
            {
                out_b[..o_need].copy_from_slice(&c_buf[..o_need]);
                eff_beta = beta;
            } else {
                post_add_c = true;
            }
        }
    }

    let ta = if trans_a { CBLAS_TRANS } else { CBLAS_NO_TRANS };
    let tb = if trans_b { CBLAS_TRANS } else { CBLAS_NO_TRANS };
    let a_ptr = ab.as_ptr() as *const f32;
    let b_ptr = bb.as_ptr() as *const f32;
    let out_ptr = out_b.as_mut_ptr() as *mut f32;
    unsafe {
        for bi in 0..batch_total {
            cblas_sgemm(
                CBLAS_ROW_MAJOR,
                ta,
                tb,
                m_i,
                n_i,
                k_i,
                alpha,
                a_ptr.add(bi * a_mat),
                lda,
                b_ptr.add(bi * b_mat),
                ldb,
                eff_beta,
                out_ptr.add(bi * o_mat),
                ldc,
            );
        }
    }
    let out_f32 = unsafe { std::slice::from_raw_parts_mut(out_ptr, total_out) };
    if post_add_c {
        if let (Some(c_desc), Some(c_buf)) = (c, cb) {
            let beta_f64 = beta as f64;
            let mut out_c = vec![0usize; out_rank];
            for bi in 0..batch_total {
                let mut tmp = bi;
                for d in (0..batch_dims.len()).rev() {
                    let sz = batch_dims[d] as usize;
                    out_c[d] = tmp % sz;
                    tmp /= sz;
                }
                let base = bi * o_mat;
                for row in 0..m {
                    out_c[out_rank - 2] = row;
                    let row_base = base + row * n;
                    for col in 0..n {
                        out_c[out_rank - 1] = col;
                        let mut y = (out_f32[row_base + col] as f64)
                            + beta_f64 * c_desc.read_f64(c_buf, &out_c);
                        if let Some(act) = fused {
                            y = act.apply(y);
                        }
                        out_f32[row_base + col] = y as f32;
                    }
                }
            }
        }
    } else if let Some(act) = fused {
        for v in out_f32.iter_mut() {
            *v = act.apply(*v as f64) as f32;
        }
    }
    true
}

/// Shared RoIAlign sampling point computation (reused by `ops_grad::RoiAlignGrad`).
pub(super) struct RoiBinGrid {
    pub(super) roi_x1: f64,
    pub(super) roi_y1: f64,
    pub(super) bin_w: f64,
    pub(super) bin_h: f64,
    pub(super) grid_w: usize,
    pub(super) grid_h: usize,
    pub(super) roi_w: f64,
    pub(super) roi_h: f64,
}

pub(super) fn roi_bin_grid(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    scale_x: f32,
    scale_y: f32,
    in_off: f32,
    pooled_w: usize,
    pooled_h: usize,
    min_samples: u32,
    max_samples: u32,
    align_corners: bool,
) -> RoiBinGrid {
    let roi_x1 = x1 * scale_x as f64 + in_off as f64;
    let roi_y1 = y1 * scale_y as f64 + in_off as f64;
    let roi_x2 = x2 * scale_x as f64 + in_off as f64;
    let roi_y2 = y2 * scale_y as f64 + in_off as f64;
    let mut roi_w = roi_x2 - roi_x1;
    let mut roi_h = roi_y2 - roi_y1;
    if !align_corners {
        roi_w = roi_w.max(1.0);
        roi_h = roi_h.max(1.0);
    }
    let bin_w = roi_w / (pooled_w.max(1) as f64);
    let bin_h = roi_h / (pooled_h.max(1) as f64);
    let grid_w = (bin_w.ceil().max(1.0) as u32).clamp(min_samples, max_samples).max(1) as usize;
    let grid_h = (bin_h.ceil().max(1.0) as u32).clamp(min_samples, max_samples).max(1) as usize;
    RoiBinGrid { roi_x1, roi_y1, bin_w, bin_h, grid_w, grid_h, roi_w, roi_h }
}

pub(super) fn roi_sample_coord(
    grid: &RoiBinGrid,
    ph: usize,
    pw: usize,
    iy: usize,
    ix: usize,
    pooled_h: usize,
    pooled_w: usize,
    out_off: f32,
    align_corners: bool,
) -> (f64, f64) {
    let sy = if align_corners && grid.grid_h == 1 {
        if pooled_h > 1 {
            grid.roi_y1 + (ph as f64) * grid.roi_h / ((pooled_h - 1) as f64)
        } else {
            grid.roi_y1 + 0.5 * grid.roi_h
        }
    } else {
        grid.roi_y1 + (ph as f64 + (iy as f64 + out_off as f64) / (grid.grid_h as f64)) * grid.bin_h
    };
    let sx = if align_corners && grid.grid_w == 1 {
        if pooled_w > 1 {
            grid.roi_x1 + (pw as f64) * grid.roi_w / ((pooled_w - 1) as f64)
        } else {
            grid.roi_x1 + 0.5 * grid.roi_w
        }
    } else {
        grid.roi_x1 + (pw as f64 + (ix as f64 + out_off as f64) / (grid.grid_w as f64)) * grid.bin_w
    };
    (sy, sx)
}

fn read_roi_quad(rois: &TensorDesc, rois_b: &[u8], r_idx: usize, stride_cols: usize) -> [f64; 5] {
    let mut vals = [0.0f64; 5];
    let r = rois.sizes.len();
    let mut c = vec![0usize; r];
    if r >= 2 {
        c[r - 2] = r_idx;
        for col in 0..stride_cols.min(5) {
            c[r - 1] = col;
            vals[col] = rois.read_f64(rois_b, &c);
        }
    } else {
        for col in 0..stride_cols.min(5) {
            c[0] = r_idx * stride_cols + col;
            vals[col] = rois.read_f64(rois_b, &c);
        }
    }
    vals
}

fn read_batch_idx(batch_indices: &TensorDesc, bi_b: &[u8], r_idx: usize) -> usize {
    let mut c = vec![0usize; batch_indices.sizes.len()];
    batch_indices.linear_to_coords(r_idx.min(batch_indices.elem_count().saturating_sub(1)), &mut c);
    batch_indices.read_i64(bi_b, &c).max(0) as usize
}

/// Shared batched 2D matrix multiply helper (used by GEMM, MatMulInt, QLinearMatMul, MatMulIntToFloat).
#[allow(clippy::too_many_arguments)]
fn run_batched_matmul<F>(
    a: &TensorDesc,
    b: &TensorDesc,
    output: &TensorDesc,
    trans_a: bool,
    mut elem_fn: F,
) where
    F: FnMut(&[usize], &[usize], &[usize], usize, usize, usize),
{
    let out_rank = output.sizes.len();
    let m = output.sizes[out_rank - 2] as usize;
    let n = output.sizes[out_rank - 1] as usize;
    let a_rank = a.sizes.len();
    let b_rank = b.sizes.len();
    let k = if trans_a { a.sizes[a_rank - 2] as usize } else { a.sizes[a_rank - 1] as usize };
    let batch_dims = &output.sizes[..out_rank - 2];
    let batch_total = batch_dims.iter().fold(1usize, |acc, &v| acc * v as usize);
    let mut batch_coords = vec![0usize; batch_dims.len()];
    let mut a_coords = vec![0usize; a_rank];
    let mut b_coords = vec![0usize; b_rank];
    let mut out_coords = vec![0usize; out_rank];

    for bi in 0..batch_total {
        let mut tmp = bi;
        for d in (0..batch_dims.len()).rev() {
            let sz = batch_dims[d] as usize;
            batch_coords[d] = tmp % sz;
            tmp /= sz;
        }
        out_coords[..batch_dims.len()].copy_from_slice(&batch_coords);
        let copy_batch = |dst: &mut [usize], dst_rank: usize| {
            let dst_b = dst_rank - 2;
            for d in 0..dst_b {
                let src_d = batch_dims.len().saturating_sub(dst_b) + d;
                dst[d] = if src_d < batch_dims.len() { batch_coords[src_d] } else { 0 };
            }
        };
        copy_batch(&mut a_coords, a_rank);
        copy_batch(&mut b_coords, b_rank);

        for row in 0..m {
            out_coords[out_rank - 2] = row;
            for col in 0..n {
                out_coords[out_rank - 1] = col;
                elem_fn(&a_coords, &b_coords, &out_coords, row, col, k);
            }
        }
    }
}

pub(super) fn execute_nn_op(op: &OpSpec, inputs: &[Option<&[u8]>], outputs: &mut [Option<&mut [u8]>]) {
    match op {
        OpSpec::Gemm { a, b, c, output, trans_a, trans_b, alpha, beta, fused } => {
            let (Some(ab), Some(bb), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let cb = inputs.get(2).and_then(|x| *x);
            #[cfg(target_vendor = "apple")]
            if try_gemm_f32_accelerate(
                a,
                b,
                c.as_ref(),
                output,
                *trans_a,
                *trans_b,
                *alpha,
                *beta,
                *fused,
                ab,
                bb,
                cb,
                out_b,
            ) {
                return;
            }
            let a_rank = a.sizes.len();
            let b_rank = b.sizes.len();
            let mut a_c = vec![0usize; a_rank];
            let mut b_c = vec![0usize; b_rank];
            run_batched_matmul(a, b, output, *trans_a, |ab_c, bb_c, out_c, row, col, k| {
                a_c.copy_from_slice(ab_c);
                b_c.copy_from_slice(bb_c);
                let mut acc = 0.0f64;
                for kk in 0..k {
                    if *trans_a {
                        a_c[a_rank - 2] = kk;
                        a_c[a_rank - 1] = row;
                    } else {
                        a_c[a_rank - 2] = row;
                        a_c[a_rank - 1] = kk;
                    }
                    if *trans_b {
                        b_c[b_rank - 2] = col;
                        b_c[b_rank - 1] = kk;
                    } else {
                        b_c[b_rank - 2] = kk;
                        b_c[b_rank - 1] = col;
                    }
                    acc += a.read_f64(ab, &a_c) * b.read_f64(bb, &b_c);
                }
                let mut y = (*alpha as f64) * acc;
                if let (Some(c_desc), Some(c_buf)) = (c.as_ref(), cb) {
                    if *beta != 0.0 {
                        y += (*beta as f64) * c_desc.read_f64(c_buf, out_c);
                    }
                }
                if let Some(act) = fused {
                    y = act.apply(y);
                }
                output.write_f64(out_b, out_c, y);
            });
        }
        OpSpec::MatMulInt { a, a_zp, b, b_zp, output } => {
            let (Some(ab), Some(bb), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let azb = inputs.get(1).and_then(|x| *x);
            let bzb = inputs.get(3).and_then(|x| *x);
            let a_rank = a.sizes.len();
            let b_rank = b.sizes.len();
            let mut a_c = vec![0usize; a_rank];
            let mut b_c = vec![0usize; b_rank];
            run_batched_matmul(a, b, output, false, |ab_c, bb_c, out_c, row, col, k| {
                a_c.copy_from_slice(ab_c);
                b_c.copy_from_slice(bb_c);
                let mut acc = 0i64;
                for kk in 0..k {
                    a_c[a_rank - 2] = row;
                    a_c[a_rank - 1] = kk;
                    b_c[b_rank - 2] = kk;
                    b_c[b_rank - 1] = col;
                    let av = a.read_i64(ab, &a_c);
                    let za = match (a_zp.as_ref(), azb) {
                        (Some(zd), Some(zb)) => zd.read_i64(zb, &a_c),
                        _ => 0,
                    };
                    let bv = b.read_i64(bb, &b_c);
                    let zb_v = match (b_zp.as_ref(), bzb) {
                        (Some(zd), Some(zb)) => zd.read_i64(zb, &b_c),
                        _ => 0,
                    };
                    acc += (av - za) * (bv - zb_v);
                }
                output.write_i64(out_b, out_c, acc);
            });
        }
        OpSpec::QLinearMatMul { a, a_scale, a_zp, b, b_scale, b_zp, out_scale, out_zp, output } => {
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
            let a_rank = a.sizes.len();
            let b_rank = b.sizes.len();
            let mut a_c = vec![0usize; a_rank];
            let mut b_c = vec![0usize; b_rank];
            run_batched_matmul(a, b, output, false, |ab_c, bb_c, out_c, row, col, k| {
                a_c.copy_from_slice(ab_c);
                b_c.copy_from_slice(bb_c);
                let mut acc = 0.0f64;
                for kk in 0..k {
                    a_c[a_rank - 2] = row;
                    a_c[a_rank - 1] = kk;
                    b_c[b_rank - 2] = kk;
                    b_c[b_rank - 1] = col;
                    let av = a.read_f64(ab, &a_c);
                    let sa = a_scale.read_blockwise_f64(asb, &a_c, &a.sizes);
                    let za = match (a_zp.as_ref(), azb) {
                        (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &a_c, &a.sizes),
                        _ => 0.0,
                    };
                    let bv = b.read_f64(bb, &b_c);
                    let sb = b_scale.read_blockwise_f64(bsb, &b_c, &b.sizes);
                    let zb_v = match (b_zp.as_ref(), bzb) {
                        (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &b_c, &b.sizes),
                        _ => 0.0,
                    };
                    acc += ((av - za) * sa) * ((bv - zb_v) * sb);
                }
                let so = out_scale.read_blockwise_f64(osb, out_c, &output.sizes);
                let zo = match (out_zp.as_ref(), ozb) {
                    (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, out_c, &output.sizes),
                    _ => 0.0,
                };
                let q = quantize_saturate(output.data_type, (acc / so).round_ties_even() + zo);
                output.write_f64(out_b, out_c, q);
            });
        }
        OpSpec::MatMulIntToFloat { a, a_scale, a_zp, b, b_scale, b_zp, bias, output } => {
            let (Some(ab), Some(asb), Some(bb), Some(bsb), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                inputs.get(4).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let azb = inputs.get(2).and_then(|x| *x);
            let bzb = inputs.get(5).and_then(|x| *x);
            let bias_b = inputs.get(6).and_then(|x| *x);
            let a_rank = a.sizes.len();
            let b_rank = b.sizes.len();
            let mut a_c = vec![0usize; a_rank];
            let mut b_c = vec![0usize; b_rank];
            run_batched_matmul(a, b, output, false, |ab_c, bb_c, out_c, row, col, k| {
                a_c.copy_from_slice(ab_c);
                b_c.copy_from_slice(bb_c);
                let mut acc = 0.0f64;
                for kk in 0..k {
                    a_c[a_rank - 2] = row;
                    a_c[a_rank - 1] = kk;
                    b_c[b_rank - 2] = kk;
                    b_c[b_rank - 1] = col;
                    let av = a.read_f64(ab, &a_c);
                    let sa = a_scale.read_blockwise_f64(asb, &a_c, &a.sizes);
                    let za = match (a_zp.as_ref(), azb) {
                        (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &a_c, &a.sizes),
                        _ => 0.0,
                    };
                    let bv = b.read_f64(bb, &b_c);
                    let sb = b_scale.read_blockwise_f64(bsb, &b_c, &b.sizes);
                    let zb_v = match (b_zp.as_ref(), bzb) {
                        (Some(zd), Some(zb)) => zd.read_blockwise_f64(zb, &b_c, &b.sizes),
                        _ => 0.0,
                    };
                    acc += ((av - za) * sa) * ((bv - zb_v) * sb);
                }
                if let (Some(bd), Some(bb_s)) = (bias.as_ref(), bias_b) {
                    acc += bd.read_f64(bb_s, out_c);
                }
                output.write_f64(out_b, out_c, acc);
            });
        }
        OpSpec::Convolution {
            input,
            filter,
            bias,
            output,
            mode,
            direction,
            strides,
            dilations,
            start_pad,
            group_count,
            fused,
        } => {
            let (Some(in_b), Some(flt_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let bias_b = inputs.get(2).and_then(|x| *x);
            let sdim = strides.len();
            let batch = output.sizes[0] as usize;
            let c_out = output.sizes[1] as usize;
            let c_in = input.sizes[1] as usize;
            let groups = (*group_count as usize).max(1);
            let c_in_g = (c_in / groups).max(1);
            let c_out_g = (c_out / groups).max(1);
            let flip_kernel = *mode == DML_CONVOLUTION_MODE_CONVOLUTION;

            let out_spatial: Vec<usize> = output.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let in_spatial: Vec<usize> = input.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let k_spatial: Vec<usize> = filter.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_spatial.iter().product::<usize>();
            let k_sp_total = k_spatial.iter().product::<usize>();

            let mut out_coords = vec![0usize; sdim + 2];
            let mut in_coords = vec![0usize; sdim + 2];
            let mut flt_coords = vec![0usize; sdim + 2];
            let mut k_idx = vec![0usize; sdim];

            for n in 0..batch {
                out_coords[0] = n;
                in_coords[0] = n;
                for oc in 0..c_out {
                    out_coords[1] = oc;
                    let g = oc / c_out_g;
                    let oc_in_g = oc % c_out_g;
                    for osp in 0..out_sp_total {
                        let mut tmp = osp;
                        for d in (0..sdim).rev() {
                            out_coords[2 + d] = tmp % out_spatial[d];
                            tmp /= out_spatial[d];
                        }
                        let mut acc = match (bias.as_ref(), bias_b) {
                            (Some(bd), Some(bb)) => bd.read_f64(bb, &out_coords),
                            _ => 0.0,
                        };
                        for ic_off in 0..c_in_g {
                            let ic = g * c_in_g + ic_off;
                            in_coords[1] = ic;
                            if *direction == DML_CONVOLUTION_DIRECTION_FORWARD {
                                flt_coords[0] = oc;
                                flt_coords[1] = ic_off;
                            } else {
                                flt_coords[0] = ic;
                                flt_coords[1] = oc_in_g;
                            }
                            for ksp in 0..k_sp_total {
                                let mut kt = ksp;
                                for d in (0..sdim).rev() {
                                    k_idx[d] = kt % k_spatial[d];
                                    kt /= k_spatial[d];
                                }
                                let mut in_bounds = true;
                                for d in 0..sdim {
                                    let kd = if flip_kernel { k_spatial[d] - 1 - k_idx[d] } else { k_idx[d] };
                                    flt_coords[2 + d] = kd;
                                    if *direction == DML_CONVOLUTION_DIRECTION_FORWARD {
                                        let pos = (out_coords[2 + d] as isize) * (strides[d] as isize)
                                            + (k_idx[d] as isize) * (dilations[d] as isize)
                                            - (start_pad[d] as isize);
                                        if pos < 0 || pos >= in_spatial[d] as isize {
                                            in_bounds = false;
                                            break;
                                        }
                                        in_coords[2 + d] = pos as usize;
                                    } else {
                                        let num = (out_coords[2 + d] as isize) + (start_pad[d] as isize)
                                            - (k_idx[d] as isize) * (dilations[d] as isize);
                                        let st = strides[d] as isize;
                                        if num < 0 || num % st != 0 {
                                            in_bounds = false;
                                            break;
                                        }
                                        let pos = num / st;
                                        if pos >= in_spatial[d] as isize {
                                            in_bounds = false;
                                            break;
                                        }
                                        in_coords[2 + d] = pos as usize;
                                    }
                                }
                                if in_bounds {
                                    acc += input.read_f64(in_b, &in_coords) * filter.read_f64(flt_b, &flt_coords);
                                }
                            }
                        }
                        if let Some(act) = fused {
                            acc = act.apply(acc);
                        }
                        output.write_f64(out_b, &out_coords, acc);
                    }
                }
            }
        }
        OpSpec::ConvInt { input, in_zp, filter, flt_zp, output, strides, dilations, start_pad, group_count } => {
            let (Some(in_b), Some(flt_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let izp_b = inputs.get(1).and_then(|x| *x);
            let fzp_b = inputs.get(3).and_then(|x| *x);
            let sdim = strides.len();
            let batch = output.sizes[0] as usize;
            let c_out = output.sizes[1] as usize;
            let c_in = input.sizes[1] as usize;
            let groups = (*group_count as usize).max(1);
            let c_in_g = (c_in / groups).max(1);
            let c_out_g = (c_out / groups).max(1);
            let out_sp: Vec<usize> = output.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let in_sp: Vec<usize> = input.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let k_sp: Vec<usize> = filter.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_sp.iter().product::<usize>();
            let k_sp_total = k_sp.iter().product::<usize>();
            let mut out_c = vec![0usize; sdim + 2];
            let mut in_c = vec![0usize; sdim + 2];
            let mut flt_c = vec![0usize; sdim + 2];

            for n in 0..batch {
                out_c[0] = n;
                in_c[0] = n;
                for oc in 0..c_out {
                    out_c[1] = oc;
                    let g = oc / c_out_g;
                    flt_c[0] = oc;
                    for osp in 0..out_sp_total {
                        let mut tmp = osp;
                        for d in (0..sdim).rev() {
                            out_c[2 + d] = tmp % out_sp[d];
                            tmp /= out_sp[d];
                        }
                        let mut acc = 0i64;
                        for ic_off in 0..c_in_g {
                            in_c[1] = g * c_in_g + ic_off;
                            flt_c[1] = ic_off;
                            for ksp in 0..k_sp_total {
                                let mut kt = ksp;
                                let mut ok = true;
                                for d in (0..sdim).rev() {
                                    let kd = kt % k_sp[d];
                                    kt /= k_sp[d];
                                    flt_c[2 + d] = kd;
                                    let pos = (out_c[2 + d] as isize) * (strides[d] as isize)
                                        + (kd as isize) * (dilations[d] as isize)
                                        - (start_pad[d] as isize);
                                    if pos < 0 || pos >= in_sp[d] as isize {
                                        ok = false;
                                    } else {
                                        in_c[2 + d] = pos as usize;
                                    }
                                }
                                if ok {
                                    let iv = input.read_i64(in_b, &in_c);
                                    let iz = match (in_zp.as_ref(), izp_b) {
                                        (Some(zd), Some(zb)) => zd.read_i64(zb, &in_c),
                                        _ => 0,
                                    };
                                    let fv = filter.read_i64(flt_b, &flt_c);
                                    let fz = match (flt_zp.as_ref(), fzp_b) {
                                        (Some(zd), Some(zb)) => zd.read_i64(zb, &out_c),
                                        _ => 0,
                                    };
                                    acc += (iv - iz) * (fv - fz);
                                }
                            }
                        }
                        output.write_i64(out_b, &out_c, acc);
                    }
                }
            }
        }
        OpSpec::QLinearConv {
            input,
            in_scale,
            in_zp,
            filter,
            flt_scale,
            flt_zp,
            bias,
            out_scale,
            out_zp,
            output,
            strides,
            dilations,
            start_pad,
            group_count,
        } => {
            let (Some(in_b), Some(is_b), Some(flt_b), Some(fs_b), Some(os_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                inputs.get(4).and_then(|x| *x),
                inputs.get(7).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let iz_b = inputs.get(2).and_then(|x| *x);
            let fz_b = inputs.get(5).and_then(|x| *x);
            let bias_b = inputs.get(6).and_then(|x| *x);
            let oz_b = inputs.get(8).and_then(|x| *x);
            let sdim = strides.len();
            let batch = output.sizes[0] as usize;
            let c_out = output.sizes[1] as usize;
            let c_in = input.sizes[1] as usize;
            let groups = (*group_count as usize).max(1);
            let c_in_g = (c_in / groups).max(1);
            let c_out_g = (c_out / groups).max(1);
            let out_sp: Vec<usize> = output.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let in_sp: Vec<usize> = input.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let k_sp: Vec<usize> = filter.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_sp.iter().product::<usize>();
            let k_sp_total = k_sp.iter().product::<usize>();
            let mut out_c = vec![0usize; sdim + 2];
            let mut in_c = vec![0usize; sdim + 2];
            let mut flt_c = vec![0usize; sdim + 2];

            for n in 0..batch {
                out_c[0] = n;
                in_c[0] = n;
                for oc in 0..c_out {
                    out_c[1] = oc;
                    let g = oc / c_out_g;
                    flt_c[0] = oc;
                    for osp in 0..out_sp_total {
                        let mut tmp = osp;
                        for d in (0..sdim).rev() {
                            out_c[2 + d] = tmp % out_sp[d];
                            tmp /= out_sp[d];
                        }
                        let mut acc_int = 0.0f64;
                        for ic_off in 0..c_in_g {
                            in_c[1] = g * c_in_g + ic_off;
                            flt_c[1] = ic_off;
                            for ksp in 0..k_sp_total {
                                let mut kt = ksp;
                                let mut ok = true;
                                for d in (0..sdim).rev() {
                                    let kd = kt % k_sp[d];
                                    kt /= k_sp[d];
                                    flt_c[2 + d] = kd;
                                    let pos = (out_c[2 + d] as isize) * (strides[d] as isize)
                                        + (kd as isize) * (dilations[d] as isize)
                                        - (start_pad[d] as isize);
                                    if pos < 0 || pos >= in_sp[d] as isize {
                                        ok = false;
                                    } else {
                                        in_c[2 + d] = pos as usize;
                                    }
                                }
                                if ok {
                                    let iv = input.read_f64(in_b, &in_c);
                                    let iz = match (in_zp.as_ref(), iz_b) {
                                        (Some(zd), Some(zb)) => zd.read_f64(zb, &in_c),
                                        _ => 0.0,
                                    };
                                    let fv = filter.read_f64(flt_b, &flt_c);
                                    let fz = match (flt_zp.as_ref(), fz_b) {
                                        (Some(zd), Some(zb)) => zd.read_f64(zb, &out_c),
                                        _ => 0.0,
                                    };
                                    acc_int += (iv - iz) * (fv - fz);
                                }
                            }
                        }
                        if let (Some(bd), Some(bb)) = (bias.as_ref(), bias_b) {
                            acc_int += bd.read_f64(bb, &out_c);
                        }
                        let s_in = in_scale.read_f64(is_b, &out_c);
                        let s_flt = flt_scale.read_f64(fs_b, &out_c);
                        let s_out = out_scale.read_f64(os_b, &out_c);
                        let z_out = match (out_zp.as_ref(), oz_b) {
                            (Some(zd), Some(zb)) => zd.read_f64(zb, &out_c),
                            _ => 0.0,
                        };
                        let real = acc_int * (s_in * s_flt);
                        let q = quantize_saturate(output.data_type, (real / s_out).round_ties_even() + z_out);
                        output.write_f64(out_b, &out_c, q);
                    }
                }
            }
        }
        OpSpec::AvgPool { input, output, strides, window, start_pad, dilations, include_padding } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let sdim = strides.len();
            let rank = output.sizes.len();
            let lead = rank - sdim;
            let lead_total = output.sizes[..lead].iter().fold(1usize, |a, &b| a * b as usize);
            let out_sp: Vec<usize> = output.sizes[lead..].iter().map(|&v| v as usize).collect();
            let in_sp: Vec<usize> = input.sizes[lead..].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_sp.iter().product::<usize>();
            let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];

            for l in 0..lead_total {
                let mut tmp = l;
                for d in (0..lead).rev() {
                    let sz = output.sizes[d] as usize;
                    out_coords[d] = tmp % sz;
                    in_coords[d] = out_coords[d];
                    tmp /= sz;
                }
                for osp in 0..out_sp_total {
                    let mut tmp = osp;
                    for d in (0..sdim).rev() {
                        out_coords[lead + d] = tmp % out_sp[d];
                        tmp /= out_sp[d];
                    }
                    let mut sum = 0.0f64;
                    let mut cnt = 0usize;
                    for wi in 0..win_total {
                        let mut wt = wi;
                        let mut ok = true;
                        for d in (0..sdim).rev() {
                            let wv = wt % (window[d] as usize);
                            wt /= window[d] as usize;
                            let pos = (out_coords[lead + d] as isize) * (strides[d] as isize)
                                + (wv as isize) * (dilations[d] as isize)
                                - (start_pad[d] as isize);
                            if pos < 0 || pos >= in_sp[d] as isize {
                                ok = false;
                            } else {
                                in_coords[lead + d] = pos as usize;
                            }
                        }
                        if ok {
                            sum += input.read_f64(in_b, &in_coords);
                            cnt += 1;
                        }
                    }
                    let denom = if *include_padding { win_total } else { cnt.max(1) } as f64;
                    output.write_f64(out_b, &out_coords, sum / denom);
                }
            }
        }
        OpSpec::QLinearAvgPool {
            input,
            in_scale,
            in_zp,
            out_scale,
            out_zp,
            output,
            strides,
            window,
            start_pad,
            dilations,
            include_padding,
        } => {
            let (Some(in_b), Some(is_b), Some(os_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let iz_b = inputs.get(2).and_then(|x| *x);
            let oz_b = inputs.get(4).and_then(|x| *x);
            let sdim = strides.len();
            let rank = output.sizes.len();
            let lead = rank - sdim;
            let lead_total = output.sizes[..lead].iter().fold(1usize, |a, &b| a * b as usize);
            let out_sp: Vec<usize> = output.sizes[lead..].iter().map(|&v| v as usize).collect();
            let in_sp: Vec<usize> = input.sizes[lead..].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_sp.iter().product::<usize>();
            let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];

            for l in 0..lead_total {
                let mut tmp = l;
                for d in (0..lead).rev() {
                    let sz = output.sizes[d] as usize;
                    out_coords[d] = tmp % sz;
                    in_coords[d] = out_coords[d];
                    tmp /= sz;
                }
                for osp in 0..out_sp_total {
                    let mut tmp = osp;
                    for d in (0..sdim).rev() {
                        out_coords[lead + d] = tmp % out_sp[d];
                        tmp /= out_sp[d];
                    }
                    let mut sum = 0.0f64;
                    let mut cnt = 0usize;
                    for wi in 0..win_total {
                        let mut wt = wi;
                        let mut ok = true;
                        for d in (0..sdim).rev() {
                            let wv = wt % (window[d] as usize);
                            wt /= window[d] as usize;
                            let pos = (out_coords[lead + d] as isize) * (strides[d] as isize)
                                + (wv as isize) * (dilations[d] as isize)
                                - (start_pad[d] as isize);
                            if pos < 0 || pos >= in_sp[d] as isize {
                                ok = false;
                            } else {
                                in_coords[lead + d] = pos as usize;
                            }
                        }
                        if ok {
                            let x = input.read_f64(in_b, &in_coords);
                            let si = in_scale.read_f64(is_b, &in_coords);
                            let zi = match (in_zp.as_ref(), iz_b) {
                                (Some(zd), Some(zb)) => zd.read_f64(zb, &in_coords),
                                _ => 0.0,
                            };
                            sum += (x - zi) * si;
                            cnt += 1;
                        }
                    }
                    let denom = if *include_padding { win_total } else { cnt.max(1) } as f64;
                    let avg = sum / denom;
                    let so = out_scale.read_f64(os_b, &out_coords);
                    let zo = match (out_zp.as_ref(), oz_b) {
                        (Some(zd), Some(zb)) => zd.read_f64(zb, &out_coords),
                        _ => 0.0,
                    };
                    let q = quantize_saturate(output.data_type, (avg / so).round_ties_even() + zo);
                    output.write_f64(out_b, &out_coords, q);
                }
            }
        }
        OpSpec::LpPool { input, output, strides, window, start_pad, dilations, p } => {
            let (Some(in_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let sdim = strides.len();
            let rank = output.sizes.len();
            let lead = rank - sdim;
            let lead_total = output.sizes[..lead].iter().fold(1usize, |a, &b| a * b as usize);
            let out_sp: Vec<usize> = output.sizes[lead..].iter().map(|&v| v as usize).collect();
            let in_sp: Vec<usize> = input.sizes[lead..].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_sp.iter().product::<usize>();
            let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            let pf = *p as f64;
            let inv_p = 1.0 / pf;

            for l in 0..lead_total {
                let mut tmp = l;
                for d in (0..lead).rev() {
                    let sz = output.sizes[d] as usize;
                    out_coords[d] = tmp % sz;
                    in_coords[d] = out_coords[d];
                    tmp /= sz;
                }
                for osp in 0..out_sp_total {
                    let mut tmp = osp;
                    for d in (0..sdim).rev() {
                        out_coords[lead + d] = tmp % out_sp[d];
                        tmp /= out_sp[d];
                    }
                    let mut sum = 0.0f64;
                    for wi in 0..win_total {
                        let mut wt = wi;
                        let mut ok = true;
                        for d in (0..sdim).rev() {
                            let wv = wt % (window[d] as usize);
                            wt /= window[d] as usize;
                            let pos = (out_coords[lead + d] as isize) * (strides[d] as isize)
                                + (wv as isize) * (dilations[d] as isize)
                                - (start_pad[d] as isize);
                            if pos < 0 || pos >= in_sp[d] as isize {
                                ok = false;
                            } else {
                                in_coords[lead + d] = pos as usize;
                            }
                        }
                        if ok {
                            sum += input.read_f64(in_b, &in_coords).abs().powf(pf);
                        }
                    }
                    output.write_f64(out_b, &out_coords, sum.powf(inv_p));
                }
            }
        }
        OpSpec::MaxPool { input, output, has_indices_slot: _, output_indices, strides, window, start_pad, dilations } => {
            let Some(in_b) = inputs.first().and_then(|x| *x) else { return };
            let (out_first, out_rest) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let Some(out_b) = out_first.as_deref_mut() else { return };
            let mut idx_b = out_rest.first_mut().and_then(|x| x.as_deref_mut());

            let sdim = strides.len();
            let rank = output.sizes.len();
            let lead = rank - sdim;
            let lead_total = output.sizes[..lead].iter().fold(1usize, |a, &b| a * b as usize);
            let out_sp: Vec<usize> = output.sizes[lead..].iter().map(|&v| v as usize).collect();
            let in_sp: Vec<usize> = input.sizes[lead..].iter().map(|&v| v as usize).collect();
            let out_sp_total = out_sp.iter().product::<usize>();
            let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);
            let mut out_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];

            for l in 0..lead_total {
                let mut tmp = l;
                for d in (0..lead).rev() {
                    let sz = output.sizes[d] as usize;
                    out_coords[d] = tmp % sz;
                    in_coords[d] = out_coords[d];
                    tmp /= sz;
                }
                for osp in 0..out_sp_total {
                    let mut tmp = osp;
                    for d in (0..sdim).rev() {
                        out_coords[lead + d] = tmp % out_sp[d];
                        tmp /= out_sp[d];
                    }
                    let mut best = f64::NEG_INFINITY;
                    let mut best_flat = 0usize;
                    let mut found = false;
                    for wi in 0..win_total {
                        let mut wt = wi;
                        let mut ok = true;
                        for d in (0..sdim).rev() {
                            let wv = wt % (window[d] as usize);
                            wt /= window[d] as usize;
                            let pos = (out_coords[lead + d] as isize) * (strides[d] as isize)
                                + (wv as isize) * (dilations[d] as isize)
                                - (start_pad[d] as isize);
                            if pos < 0 || pos >= in_sp[d] as isize {
                                ok = false;
                            } else {
                                in_coords[lead + d] = pos as usize;
                            }
                        }
                        if ok {
                            let v = input.read_f64(in_b, &in_coords);
                            if !found || v > best {
                                best = v;
                                found = true;
                                let mut flat_in = 0usize;
                                for d in 0..rank {
                                    flat_in = flat_in * (input.sizes[d] as usize) + in_coords[d];
                                }
                                best_flat = flat_in;
                            }
                        }
                    }
                    output.write_f64(out_b, &out_coords, if found { best } else { 0.0 });
                    if let (Some(id_desc), Some(ib)) = (output_indices.as_ref(), idx_b.as_deref_mut()) {
                        id_desc.write_i64(ib, &out_coords, best_flat as i64);
                    }
                }
            }
        }
        OpSpec::MaxUnpool { input, indices, output } => {
            let (Some(in_b), Some(idx_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            out_b.fill(0);
            let mut in_coords = vec![0usize; input.sizes.len()];
            let mut out_coords = vec![0usize; output.sizes.len()];
            let out_total = output.elem_count();
            for flat in 0..input.elem_count() {
                input.linear_to_coords(flat, &mut in_coords);
                let dst_flat = indices.read_i64(idx_b, &in_coords);
                if dst_flat >= 0 && (dst_flat as usize) < out_total {
                    output.linear_to_coords(dst_flat as usize, &mut out_coords);
                    output.copy_elem_from(out_b, &out_coords, input, in_b, &in_coords);
                }
            }
        }
        OpSpec::RoiPool { input, rois, output, spatial_scale, pooled_w, pooled_h } => {
            let (Some(in_b), Some(roi_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let num_rois = output.sizes[0] as usize;
            let channels = output.sizes[1] as usize;
            let in_h = input.sizes[2] as isize;
            let in_w = input.sizes[3] as isize;
            let pw_n = *pooled_w as usize;
            let ph_n = *pooled_h as usize;

            for r in 0..num_rois {
                let rq = read_roi_quad(rois, roi_b, r, 5);
                let batch = (rq[0].round() as isize).clamp(0, input.sizes[0] as isize - 1) as usize;
                let rs_w = (rq[1] * *spatial_scale as f64).round() as isize;
                let rs_h = (rq[2] * *spatial_scale as f64).round() as isize;
                let re_w = (rq[3] * *spatial_scale as f64).round() as isize;
                let re_h = (rq[4] * *spatial_scale as f64).round() as isize;
                let roi_h = (re_h - rs_h + 1).max(1) as f64;
                let roi_w = (re_w - rs_w + 1).max(1) as f64;
                let bin_h = roi_h / (ph_n as f64);
                let bin_w = roi_w / (pw_n as f64);

                for c in 0..channels {
                    for ph in 0..ph_n {
                        let hstart = (rs_h + (ph as f64 * bin_h).floor() as isize).clamp(0, in_h);
                        let hend = (rs_h + ((ph + 1) as f64 * bin_h).ceil() as isize).clamp(0, in_h);
                        for pw in 0..pw_n {
                            let wstart = (rs_w + (pw as f64 * bin_w).floor() as isize).clamp(0, in_w);
                            let wend = (rs_w + ((pw + 1) as f64 * bin_w).ceil() as isize).clamp(0, in_w);
                            let mut best = f64::NEG_INFINITY;
                            let mut found = false;
                            for h in hstart..hend {
                                for w in wstart..wend {
                                    let v = input.read_f64(in_b, &[batch, c, h as usize, w as usize]);
                                    if !found || v > best {
                                        best = v;
                                        found = true;
                                    }
                                }
                            }
                            output.write_f64(out_b, &[r, c, ph, pw], if found { best } else { 0.0 });
                        }
                    }
                }
            }
        }
        OpSpec::RoiAlign {
            input,
            rois,
            batch_indices,
            output,
            reduction_func,
            interp_mode,
            spatial_scale_x,
            spatial_scale_y,
            input_pixel_offset,
            output_pixel_offset,
            oob_value,
            min_samples,
            max_samples,
            align_corners,
        } => {
            let (Some(in_b), Some(roi_b), Some(bi_b), Some(out_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let num_rois = output.sizes[0] as usize;
            let channels = output.sizes[1] as usize;
            let pooled_h = output.sizes[2] as usize;
            let pooled_w = output.sizes[3] as usize;
            let in_h = input.sizes[2] as usize;
            let in_w = input.sizes[3] as usize;

            for r in 0..num_rois {
                let rq = read_roi_quad(rois, roi_b, r, 4);
                let batch = read_batch_idx(batch_indices, bi_b, r).min(input.sizes[0] as usize - 1);
                let grid = roi_bin_grid(
                    rq[0], rq[1], rq[2], rq[3],
                    *spatial_scale_x, *spatial_scale_y, *input_pixel_offset,
                    pooled_w, pooled_h, *min_samples, *max_samples, *align_corners,
                );
                let sample_cnt = (grid.grid_h * grid.grid_w) as f64;

                for c in 0..channels {
                    for ph in 0..pooled_h {
                        for pw in 0..pooled_w {
                            let mut acc = 0.0f64;
                            let mut max_v = f64::NEG_INFINITY;
                            for iy in 0..grid.grid_h {
                                for ix in 0..grid.grid_w {
                                    let (sy, sx) = roi_sample_coord(
                                        &grid, ph, pw, iy, ix, pooled_h, pooled_w,
                                        *output_pixel_offset, *align_corners,
                                    );
                                    let val = if sy < -1.0 || sy > in_h as f64 || sx < -1.0 || sx > in_w as f64 {
                                        *oob_value as f64
                                    } else if *interp_mode == DML_INTERPOLATION_MODE_NEAREST_NEIGHBOR {
                                        let y = sy.round().clamp(0.0, (in_h - 1) as f64) as usize;
                                        let x = sx.round().clamp(0.0, (in_w - 1) as f64) as usize;
                                        input.read_f64(in_b, &[batch, c, y, x])
                                    } else {
                                        let cy = sy.clamp(0.0, (in_h - 1) as f64);
                                        let cx = sx.clamp(0.0, (in_w - 1) as f64);
                                        let y0 = cy.floor() as usize;
                                        let x0 = cx.floor() as usize;
                                        let y1 = (y0 + 1).min(in_h - 1);
                                        let x1 = (x0 + 1).min(in_w - 1);
                                        let ly = cy - y0 as f64;
                                        let lx = cx - x0 as f64;
                                        let v00 = input.read_f64(in_b, &[batch, c, y0, x0]);
                                        let v01 = input.read_f64(in_b, &[batch, c, y0, x1]);
                                        let v10 = input.read_f64(in_b, &[batch, c, y1, x0]);
                                        let v11 = input.read_f64(in_b, &[batch, c, y1, x1]);
                                        (1.0 - ly) * ((1.0 - lx) * v00 + lx * v01)
                                            + ly * ((1.0 - lx) * v10 + lx * v11)
                                    };
                                    acc += val;
                                    max_v = max_v.max(val);
                                }
                            }
                            let res = if *reduction_func == DML_REDUCE_FUNCTION_MAX {
                                max_v
                            } else {
                                acc / sample_cnt
                            };
                            output.write_f64(out_b, &[r, c, ph, pw], res);
                        }
                    }
                }
            }
        }
        OpSpec::Rnn {
            input,
            weight,
            recurrence,
            bias,
            hidden_init,
            seq_lengths,
            out_seq,
            out_single,
            activations,
            direction,
        } => {
            exec_rnn(
                input, weight, recurrence, bias.as_ref(), hidden_init.as_ref(), seq_lengths.as_ref(),
                out_seq.as_ref(), out_single.as_ref(), activations, *direction, inputs, outputs,
            );
        }
        OpSpec::Lstm {
            input,
            weight,
            recurrence,
            bias,
            hidden_init,
            cell_init,
            seq_lengths,
            peephole,
            out_seq,
            out_single,
            out_cell,
            activations,
            direction,
            clip_threshold,
            use_clip,
            couple_input_forget,
        } => {
            exec_lstm(
                input, weight, recurrence, bias.as_ref(), hidden_init.as_ref(), cell_init.as_ref(),
                seq_lengths.as_ref(), peephole.as_ref(), out_seq.as_ref(), out_single.as_ref(),
                out_cell.as_ref(), activations, *direction, *clip_threshold, *use_clip,
                *couple_input_forget, inputs, outputs,
            );
        }
        OpSpec::Gru {
            input,
            weight,
            recurrence,
            bias,
            hidden_init,
            seq_lengths,
            out_seq,
            out_single,
            activations,
            direction,
            linear_before_reset,
        } => {
            exec_gru(
                input, weight, recurrence, bias.as_ref(), hidden_init.as_ref(), seq_lengths.as_ref(),
                out_seq.as_ref(), out_single.as_ref(), activations, *direction, *linear_before_reset,
                inputs, outputs,
            );
        }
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
            past_seq_lengths,
            output,
            out_present_key,
            out_present_value,
            scale,
            mask_filter_value,
            query_heads,
            kv_heads,
            mask_type,
            ..
        } => {
            exec_multihead_attention(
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
                past_seq_lengths.as_ref(),
                output,
                out_present_key.as_ref(),
                out_present_value.as_ref(),
                *scale,
                *mask_filter_value,
                *query_heads as usize,
                *kv_heads as usize,
                *mask_type,
                inputs,
                outputs,
            );
        }
        OpSpec::Fold { input, output, window, strides, dilations, start_pad, end_pad } => {
            exec_fold_unfold(false, input, output, window, strides, dilations, start_pad, end_pad, inputs, outputs);
        }
        OpSpec::Unfold { input, output, window, strides, dilations, start_pad, end_pad } => {
            exec_fold_unfold(true, input, output, window, strides, dilations, start_pad, end_pad, inputs, outputs);
        }
        _ => {}
    }
}

// ============================================================================
// Recurrent Networks: RNN, LSTM (IOFC), GRU (ZRH)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn exec_rnn(
    input: &TensorDesc,
    weight: &TensorDesc,
    recurrence: &TensorDesc,
    bias: Option<&TensorDesc>,
    hidden_init: Option<&TensorDesc>,
    seq_lengths: Option<&TensorDesc>,
    out_seq: Option<&TensorDesc>,
    out_single: Option<&TensorDesc>,
    activations: &[FusedAct],
    direction: u32,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(w_b), Some(r_b)) = (
        inputs.first().and_then(|x| *x),
        inputs.get(1).and_then(|x| *x),
        inputs.get(2).and_then(|x| *x),
    ) else {
        return;
    };
    let bias_b = inputs.get(3).and_then(|x| *x);
    let hinit_b = inputs.get(4).and_then(|x| *x);
    let slen_b = inputs.get(5).and_then(|x| *x);

    let seq_len = input.sizes[1] as usize;
    let batch = input.sizes[2] as usize;
    let in_sz = input.sizes[3] as usize;
    let num_dirs = if direction == DML_RECURRENT_NETWORK_DIRECTION_BIDIRECTIONAL { 2 } else { 1 };
    let hidden_sz = recurrence.sizes[3] as usize;

    let mut out_it = outputs.iter_mut();
    let mut oseq_b = out_it.next().and_then(|x| x.as_deref_mut());
    let mut osng_b = out_it.next().and_then(|x| x.as_deref_mut());

    for dir in 0..num_dirs {
        let reverse = direction == DML_RECURRENT_NETWORK_DIRECTION_BACKWARD || dir == 1;
        let act = activations.get(dir).copied().unwrap_or(FusedAct::Tanh);
        for b in 0..batch {
            let valid_len = match (seq_lengths, slen_b) {
                (Some(sd), Some(sb)) => (sd.read_i64(sb, &[0, 0, 0, b]).max(0) as usize).min(seq_len),
                _ => seq_len,
            };
            let mut h = vec![0.0f64; hidden_sz];
            if let (Some(hd), Some(hb)) = (hidden_init, hinit_b) {
                for hi in 0..hidden_sz {
                    h[hi] = hd.read_f64(hb, &[0, dir, b, hi]);
                }
            }
            for step in 0..seq_len {
                let t = if reverse {
                    if step < valid_len { valid_len - 1 - step } else { step }
                } else {
                    step
                };
                if step >= valid_len {
                    if let (Some(osd), Some(osb)) = (out_seq, oseq_b.as_deref_mut()) {
                        for hi in 0..hidden_sz {
                            osd.write_f64(osb, &[t, dir, b, hi], 0.0);
                        }
                    }
                    continue;
                }
                let mut h_next = vec![0.0f64; hidden_sz];
                for hi in 0..hidden_sz {
                    let mut sum = 0.0f64;
                    for xi in 0..in_sz {
                        sum += input.read_f64(in_b, &[0, t, b, xi]) * weight.read_f64(w_b, &[0, dir, hi, xi]);
                    }
                    for hj in 0..hidden_sz {
                        sum += h[hj] * recurrence.read_f64(r_b, &[0, dir, hi, hj]);
                    }
                    if let (Some(bd), Some(bb)) = (bias, bias_b) {
                        sum += bd.read_f64(bb, &[0, 0, dir, hi])
                            + bd.read_f64(bb, &[0, 0, dir, hidden_sz + hi]);
                    }
                    h_next[hi] = act.apply(sum);
                }
                h = h_next;
                if let (Some(osd), Some(osb)) = (out_seq, oseq_b.as_deref_mut()) {
                    for hi in 0..hidden_sz {
                        osd.write_f64(osb, &[t, dir, b, hi], h[hi]);
                    }
                }
            }
            if let (Some(ond), Some(onb)) = (out_single, osng_b.as_deref_mut()) {
                for hi in 0..hidden_sz {
                    ond.write_f64(onb, &[0, dir, b, hi], h[hi]);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_lstm(
    input: &TensorDesc,
    weight: &TensorDesc,
    recurrence: &TensorDesc,
    bias: Option<&TensorDesc>,
    hidden_init: Option<&TensorDesc>,
    cell_init: Option<&TensorDesc>,
    seq_lengths: Option<&TensorDesc>,
    peephole: Option<&TensorDesc>,
    out_seq: Option<&TensorDesc>,
    out_single: Option<&TensorDesc>,
    out_cell: Option<&TensorDesc>,
    activations: &[FusedAct],
    direction: u32,
    clip_threshold: f32,
    use_clip: bool,
    couple_input_forget: bool,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(w_b), Some(r_b)) = (
        inputs.first().and_then(|x| *x),
        inputs.get(1).and_then(|x| *x),
        inputs.get(2).and_then(|x| *x),
    ) else {
        return;
    };
    let bias_b = inputs.get(3).and_then(|x| *x);
    let hinit_b = inputs.get(4).and_then(|x| *x);
    let cinit_b = inputs.get(5).and_then(|x| *x);
    let slen_b = inputs.get(6).and_then(|x| *x);
    let peep_b = inputs.get(7).and_then(|x| *x);

    let seq_len = input.sizes[1] as usize;
    let batch = input.sizes[2] as usize;
    let in_sz = input.sizes[3] as usize;
    let num_dirs = if direction == DML_RECURRENT_NETWORK_DIRECTION_BIDIRECTIONAL { 2 } else { 1 };
    let h_sz = recurrence.sizes[3] as usize;

    let mut out_it = outputs.iter_mut();
    let mut oseq_b = out_it.next().and_then(|x| x.as_deref_mut());
    let mut osng_b = out_it.next().and_then(|x| x.as_deref_mut());
    let mut ocell_b = out_it.next().and_then(|x| x.as_deref_mut());

    let maybe_clip = |v: f64| -> f64 {
        if use_clip {
            let c = clip_threshold.abs() as f64;
            v.clamp(-c, c)
        } else {
            v
        }
    };

    for dir in 0..num_dirs {
        let reverse = direction == DML_RECURRENT_NETWORK_DIRECTION_BACKWARD || dir == 1;
        let act_f = activations.get(dir * 3).copied().unwrap_or(FusedAct::Sigmoid);
        let act_g = activations.get(dir * 3 + 1).copied().unwrap_or(FusedAct::Tanh);
        let act_h = activations.get(dir * 3 + 2).copied().unwrap_or(FusedAct::Tanh);

        for b in 0..batch {
            let valid_len = match (seq_lengths, slen_b) {
                (Some(sd), Some(sb)) => (sd.read_i64(sb, &[0, 0, 0, b]).max(0) as usize).min(seq_len),
                _ => seq_len,
            };
            let mut h = vec![0.0f64; h_sz];
            let mut c = vec![0.0f64; h_sz];
            if let (Some(hd), Some(hb)) = (hidden_init, hinit_b) {
                for hi in 0..h_sz {
                    h[hi] = hd.read_f64(hb, &[0, dir, b, hi]);
                }
            }
            if let (Some(cd), Some(cb)) = (cell_init, cinit_b) {
                for hi in 0..h_sz {
                    c[hi] = cd.read_f64(cb, &[0, dir, b, hi]);
                }
            }

            // Gate packing in DirectML LSTM: IOFC (0=i, 1=o, 2=f, 3=c); Peephole: IOF (0=i, 1=o, 2=f).
            for step in 0..seq_len {
                let t = if reverse {
                    if step < valid_len { valid_len - 1 - step } else { step }
                } else {
                    step
                };
                if step >= valid_len {
                    if let (Some(osd), Some(osb)) = (out_seq, oseq_b.as_deref_mut()) {
                        for hi in 0..h_sz {
                            osd.write_f64(osb, &[t, dir, b, hi], 0.0);
                        }
                    }
                    continue;
                }
                let mut gates = [vec![0.0f64; h_sz], vec![0.0f64; h_sz], vec![0.0f64; h_sz], vec![0.0f64; h_sz]];
                for g_idx in 0..4 {
                    let row_base = g_idx * h_sz;
                    for hi in 0..h_sz {
                        let mut sum = 0.0f64;
                        for xi in 0..in_sz {
                            sum += input.read_f64(in_b, &[0, t, b, xi])
                                * weight.read_f64(w_b, &[0, dir, row_base + hi, xi]);
                        }
                        for hj in 0..h_sz {
                            sum += h[hj] * recurrence.read_f64(r_b, &[0, dir, row_base + hi, hj]);
                        }
                        if let (Some(bd), Some(bb)) = (bias, bias_b) {
                            sum += bd.read_f64(bb, &[0, 0, dir, row_base + hi])
                                + bd.read_f64(bb, &[0, 0, dir, 4 * h_sz + row_base + hi]);
                        }
                        gates[g_idx][hi] = sum;
                    }
                }
                let mut h_next = vec![0.0f64; h_sz];
                let mut c_next = vec![0.0f64; h_sz];
                for hi in 0..h_sz {
                    let (pi, po, pf) = match (peephole, peep_b) {
                        (Some(pd), Some(pb)) => (
                            pd.read_f64(pb, &[0, 0, dir, hi]),
                            pd.read_f64(pb, &[0, 0, dir, h_sz + hi]),
                            pd.read_f64(pb, &[0, 0, dir, 2 * h_sz + hi]),
                        ),
                        _ => (0.0, 0.0, 0.0),
                    };
                    let it = act_f.apply(maybe_clip(gates[0][hi] + pi * c[hi]));
                    let ft = if couple_input_forget {
                        1.0 - it
                    } else {
                        act_f.apply(maybe_clip(gates[2][hi] + pf * c[hi]))
                    };
                    let ct_cand = act_g.apply(maybe_clip(gates[3][hi]));
                    let cn = ft * c[hi] + it * ct_cand;
                    let ot = act_f.apply(maybe_clip(gates[1][hi] + po * cn));
                    c_next[hi] = cn;
                    h_next[hi] = ot * act_h.apply(cn);
                }
                h = h_next;
                c = c_next;
                if let (Some(osd), Some(osb)) = (out_seq, oseq_b.as_deref_mut()) {
                    for hi in 0..h_sz {
                        osd.write_f64(osb, &[t, dir, b, hi], h[hi]);
                    }
                }
            }
            if let (Some(ond), Some(onb)) = (out_single, osng_b.as_deref_mut()) {
                for hi in 0..h_sz {
                    ond.write_f64(onb, &[0, dir, b, hi], h[hi]);
                }
            }
            if let (Some(ocd), Some(ocb)) = (out_cell, ocell_b.as_deref_mut()) {
                for hi in 0..h_sz {
                    ocd.write_f64(ocb, &[0, dir, b, hi], c[hi]);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_gru(
    input: &TensorDesc,
    weight: &TensorDesc,
    recurrence: &TensorDesc,
    bias: Option<&TensorDesc>,
    hidden_init: Option<&TensorDesc>,
    seq_lengths: Option<&TensorDesc>,
    out_seq: Option<&TensorDesc>,
    out_single: Option<&TensorDesc>,
    activations: &[FusedAct],
    direction: u32,
    linear_before_reset: bool,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(w_b), Some(r_b)) = (
        inputs.first().and_then(|x| *x),
        inputs.get(1).and_then(|x| *x),
        inputs.get(2).and_then(|x| *x),
    ) else {
        return;
    };
    let bias_b = inputs.get(3).and_then(|x| *x);
    let hinit_b = inputs.get(4).and_then(|x| *x);
    let slen_b = inputs.get(5).and_then(|x| *x);

    let seq_len = input.sizes[1] as usize;
    let batch = input.sizes[2] as usize;
    let in_sz = input.sizes[3] as usize;
    let num_dirs = if direction == DML_RECURRENT_NETWORK_DIRECTION_BIDIRECTIONAL { 2 } else { 1 };
    let h_sz = recurrence.sizes[3] as usize;

    let mut out_it = outputs.iter_mut();
    let mut oseq_b = out_it.next().and_then(|x| x.as_deref_mut());
    let mut osng_b = out_it.next().and_then(|x| x.as_deref_mut());

    // Gate packing in DirectML GRU: ZRH (0=z update, 1=r reset, 2=h hidden).
    for dir in 0..num_dirs {
        let reverse = direction == DML_RECURRENT_NETWORK_DIRECTION_BACKWARD || dir == 1;
        let act_f = activations.get(dir * 2).copied().unwrap_or(FusedAct::Sigmoid);
        let act_g = activations.get(dir * 2 + 1).copied().unwrap_or(FusedAct::Tanh);

        for b in 0..batch {
            let valid_len = match (seq_lengths, slen_b) {
                (Some(sd), Some(sb)) => (sd.read_i64(sb, &[0, 0, 0, b]).max(0) as usize).min(seq_len),
                _ => seq_len,
            };
            let mut h = vec![0.0f64; h_sz];
            if let (Some(hd), Some(hb)) = (hidden_init, hinit_b) {
                for hi in 0..h_sz {
                    h[hi] = hd.read_f64(hb, &[0, dir, b, hi]);
                }
            }
            for step in 0..seq_len {
                let t = if reverse {
                    if step < valid_len { valid_len - 1 - step } else { step }
                } else {
                    step
                };
                if step >= valid_len {
                    if let (Some(osd), Some(osb)) = (out_seq, oseq_b.as_deref_mut()) {
                        for hi in 0..h_sz {
                            osd.write_f64(osb, &[t, dir, b, hi], 0.0);
                        }
                    }
                    continue;
                }
                let mut zt = vec![0.0f64; h_sz];
                let mut rt = vec![0.0f64; h_sz];
                for hi in 0..h_sz {
                    let (mut sz, mut sr) = (0.0f64, 0.0f64);
                    for xi in 0..in_sz {
                        let xv = input.read_f64(in_b, &[0, t, b, xi]);
                        sz += xv * weight.read_f64(w_b, &[0, dir, hi, xi]);
                        sr += xv * weight.read_f64(w_b, &[0, dir, h_sz + hi, xi]);
                    }
                    for hj in 0..h_sz {
                        sz += h[hj] * recurrence.read_f64(r_b, &[0, dir, hi, hj]);
                        sr += h[hj] * recurrence.read_f64(r_b, &[0, dir, h_sz + hi, hj]);
                    }
                    if let (Some(bd), Some(bb)) = (bias, bias_b) {
                        sz += bd.read_f64(bb, &[0, 0, dir, hi])
                            + bd.read_f64(bb, &[0, 0, dir, 3 * h_sz + hi]);
                        sr += bd.read_f64(bb, &[0, 0, dir, h_sz + hi])
                            + bd.read_f64(bb, &[0, 0, dir, 4 * h_sz + hi]);
                    }
                    zt[hi] = act_f.apply(sz);
                    rt[hi] = act_f.apply(sr);
                }
                let mut h_next = vec![0.0f64; h_sz];
                for hi in 0..h_sz {
                    let mut xw = 0.0f64;
                    for xi in 0..in_sz {
                        xw += input.read_f64(in_b, &[0, t, b, xi])
                            * weight.read_f64(w_b, &[0, dir, 2 * h_sz + hi, xi]);
                    }
                    let (wb_h, rb_h) = match (bias, bias_b) {
                        (Some(bd), Some(bb)) => (
                            bd.read_f64(bb, &[0, 0, dir, 2 * h_sz + hi]),
                            bd.read_f64(bb, &[0, 0, dir, 5 * h_sz + hi]),
                        ),
                        _ => (0.0, 0.0),
                    };
                    let h_cand = if linear_before_reset {
                        let mut hr = rb_h;
                        for hj in 0..h_sz {
                            hr += h[hj] * recurrence.read_f64(r_b, &[0, dir, 2 * h_sz + hi, hj]);
                        }
                        act_g.apply(xw + wb_h + rt[hi] * hr)
                    } else {
                        let mut hr = 0.0f64;
                        for hj in 0..h_sz {
                            hr += (rt[hj] * h[hj]) * recurrence.read_f64(r_b, &[0, dir, 2 * h_sz + hi, hj]);
                        }
                        act_g.apply(xw + hr + wb_h + rb_h)
                    };
                    h_next[hi] = (1.0 - zt[hi]) * h_cand + zt[hi] * h[hi];
                }
                h = h_next;
                if let (Some(osd), Some(osb)) = (out_seq, oseq_b.as_deref_mut()) {
                    for hi in 0..h_sz {
                        osd.write_f64(osb, &[t, dir, b, hi], h[hi]);
                    }
                }
            }
            if let (Some(ond), Some(onb)) = (out_single, osng_b.as_deref_mut()) {
                for hi in 0..h_sz {
                    ond.write_f64(onb, &[0, dir, b, hi], h[hi]);
                }
            }
        }
    }
}

// ============================================================================
// MultiheadAttention & MultiheadAttention1 (Grouped-Query Attention)
// ============================================================================

fn extract_mha_3d_or_4d(
    td: &TensorDesc,
    buf: &[u8],
    heads: usize,
    known_batch: Option<usize>,
    known_d: Option<usize>,
) -> (usize, usize, usize, Vec<f64>) {
    // Returns (B, S, D, data[b][h][s][d]) in canonical [B, H, S, D] layout.
    let r = td.sizes.len();
    let is_bhsd = if r != 4 {
        false
    } else if let Some(b_exp) = known_batch {
        td.sizes[0] as usize == b_exp
            && td.sizes[1] as usize == heads
            && known_d.is_none_or(|d_exp| td.sizes[3] as usize == d_exp)
    } else {
        // Without an external batch hint, leading dim == 1 is canonical DirectML 4D-padded {1, B, S, H*D}.
        td.sizes[0] > 1 && td.sizes[1] as usize == heads && heads > 1
    };
    if r == 3 {
        let b = td.sizes[0] as usize;
        let s = td.sizes[1] as usize;
        let d = (td.sizes[2] as usize) / heads.max(1);
        let mut out = vec![0.0f64; b * heads * s * d];
        for bi in 0..b {
            for si in 0..s {
                for hi in 0..heads {
                    for di in 0..d {
                        out[((bi * heads + hi) * s + si) * d + di] = td.read_f64(buf, &[bi, si, hi * d + di]);
                    }
                }
            }
        }
        (b, s, d, out)
    } else if is_bhsd {
        // [B, H, S, D]
        let b = td.sizes[0] as usize;
        let s = td.sizes[2] as usize;
        let d = td.sizes[3] as usize;
        let mut out = vec![0.0f64; b * heads * s * d];
        for bi in 0..b {
            for hi in 0..heads {
                for si in 0..s {
                    for di in 0..d {
                        out[((bi * heads + hi) * s + si) * d + di] = td.read_f64(buf, &[bi, hi, si, di]);
                    }
                }
            }
        }
        (b, s, d, out)
    } else {
        // 4D [B, 1, S, H*D] or [1, B, S, H*D]
        let b = (td.sizes[0] * td.sizes[1]) as usize;
        let s = td.sizes[r - 2] as usize;
        let d = (td.sizes[r - 1] as usize) / heads.max(1);
        let mut out = vec![0.0f64; b * heads * s * d];
        for bi in 0..b {
            let b0 = bi / (td.sizes[1] as usize);
            let b1 = bi % (td.sizes[1] as usize);
            for si in 0..s {
                for hi in 0..heads {
                    for di in 0..d {
                        out[((bi * heads + hi) * s + si) * d + di] =
                            td.read_f64(buf, &[b0, b1, si, hi * d + di]);
                    }
                }
            }
        }
        (b, s, d, out)
    }
}

fn extract_stacked_5d(
    td: &TensorDesc,
    buf: &[u8],
    slot: usize,
) -> (usize, usize, usize, usize, Vec<f64>) {
    // 5D [B, S, H, N_stacked, D] -> canonical [B, H, S, D]
    let b = td.sizes[0] as usize;
    let s = td.sizes[1] as usize;
    let h = td.sizes[2] as usize;
    let d = td.sizes[4] as usize;
    let mut out = vec![0.0f64; b * h * s * d];
    for bi in 0..b {
        for si in 0..s {
            for hi in 0..h {
                for di in 0..d {
                    out[((bi * h + hi) * s + si) * d + di] = td.read_f64(buf, &[bi, si, hi, slot, di]);
                }
            }
        }
    }
    (b, h, s, d, out)
}

#[allow(clippy::too_many_arguments)]
fn exec_multihead_attention(
    query: Option<&TensorDesc>,
    key: Option<&TensorDesc>,
    value: Option<&TensorDesc>,
    stacked_qk: Option<&TensorDesc>,
    stacked_kv: Option<&TensorDesc>,
    stacked_qkv: Option<&TensorDesc>,
    bias: Option<&TensorDesc>,
    mask: Option<&TensorDesc>,
    rel_pos_bias: Option<&TensorDesc>,
    past_key: Option<&TensorDesc>,
    past_value: Option<&TensorDesc>,
    past_seq_lengths: Option<&TensorDesc>,
    output: &TensorDesc,
    out_present_key: Option<&TensorDesc>,
    out_present_value: Option<&TensorDesc>,
    scale: f32,
    mask_filter_value: f32,
    q_heads: usize,
    kv_heads: usize,
    mask_type: u32,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (q_b, k_b, v_b) = (
        inputs.first().and_then(|x| *x),
        inputs.get(1).and_then(|x| *x),
        inputs.get(2).and_then(|x| *x),
    );
    let (sqk_b, skv_b, sqkv_b) = (
        inputs.get(3).and_then(|x| *x),
        inputs.get(4).and_then(|x| *x),
        inputs.get(5).and_then(|x| *x),
    );
    let bias_b = inputs.get(6).and_then(|x| *x);
    let mask_b = inputs.get(7).and_then(|x| *x);
    let rpb_b = inputs.get(8).and_then(|x| *x);
    let pk_b = inputs.get(9).and_then(|x| *x);
    let pv_b = inputs.get(10).and_then(|x| *x);
    let psl_b = inputs.get(11).and_then(|x| *x);

    let mut out_it = outputs.iter_mut();
    let Some(out_b) = out_it.next().and_then(|x| x.as_deref_mut()) else { return };
    let mut opk_b = out_it.next().and_then(|x| x.as_deref_mut());
    let mut opv_b = out_it.next().and_then(|x| x.as_deref_mut());

    // Infer unambiguous batch size from any 3D Q/K/V/Output or 4D Past/Present KV tensor.
    let known_batch: Option<usize> = [query, key, value, Some(output)]
        .into_iter()
        .flatten()
        .find(|td| td.sizes.len() == 3)
        .map(|td| td.sizes[0] as usize)
        .or_else(|| {
            [past_key, past_value, out_present_key, out_present_value]
                .into_iter()
                .flatten()
                .find(|td| td.sizes.len() == 4)
                .map(|td| td.sizes[0] as usize)
        });

    // Extract canonical [B, H, S, D] arrays for Q, K, V from whichever input combination is bound.
    let (batch, sq, sk_cur, d_qk, d_v, mut q_data, mut k_data, mut v_data) =
        if let (Some(td), Some(buf)) = (stacked_qkv, sqkv_b) {
            let (b, _h, s, d, q) = extract_stacked_5d(td, buf, 0);
            let (_, _, _, _, k) = extract_stacked_5d(td, buf, 1);
            let (_, _, _, _, v) = extract_stacked_5d(td, buf, 2);
            (b, s, s, d, d, q, k, v)
        } else if let (Some(qkd), Some(qkb), Some(vd), Some(vb)) = (stacked_qk, sqk_b, value, v_b) {
            let (b, _h, s, d, q) = extract_stacked_5d(qkd, qkb, 0);
            let (_, _, _, _, k) = extract_stacked_5d(qkd, qkb, 1);
            let (_, _, dv, v) = extract_mha_3d_or_4d(vd, vb, kv_heads, Some(b), None);
            (b, s, s, d, dv, q, k, v)
        } else if let (Some(qd), Some(qb), Some(kvd), Some(kvb)) = (query, q_b, stacked_kv, skv_b) {
            let (b, _h, sk, dk, k) = extract_stacked_5d(kvd, kvb, 0);
            let (_, _, _, dv, v) = extract_stacked_5d(kvd, kvb, 1);
            let (_, sq, d, q) = extract_mha_3d_or_4d(qd, qb, q_heads, Some(b), Some(dk));
            (b, sq, sk, d.min(dk), dv, q, k, v)
        } else if let (Some(qd), Some(qb), Some(kd), Some(kb), Some(vd), Some(vb)) =
            (query, q_b, key, k_b, value, v_b)
        {
            let (b, sq, dq, q) = extract_mha_3d_or_4d(qd, qb, q_heads, known_batch, None);
            let (_, sk, dk, k) = extract_mha_3d_or_4d(kd, kb, kv_heads, Some(b), Some(dq));
            let (_, _, dv, v) = extract_mha_3d_or_4d(vd, vb, kv_heads, Some(b), None);
            (b, sq, sk, dq.min(dk), dv, q, k, v)
        } else {
            return;
        };

    if q_data.len() < batch * q_heads * sq * d_qk
        || k_data.len() < batch * kv_heads * sk_cur * d_qk
        || v_data.len() < batch * kv_heads * sk_cur * d_v
    {
        return;
    }

    // Optional QKV bias: flat [q_heads*d_qk + kv_heads*d_qk + kv_heads*d_v].
    if let (Some(bd), Some(bb)) = (bias, bias_b) {
        let mut bc = vec![0usize; bd.sizes.len()];
        let q_hidden = q_heads * d_qk;
        let k_hidden = kv_heads * d_qk;
        for bi in 0..batch {
            for hi in 0..q_heads {
                for si in 0..sq {
                    for di in 0..d_qk {
                        bd.linear_to_coords(hi * d_qk + di, &mut bc);
                        q_data[((bi * q_heads + hi) * sq + si) * d_qk + di] += bd.read_f64(bb, &bc);
                    }
                }
            }
            for hi in 0..kv_heads {
                for si in 0..sk_cur {
                    for di in 0..d_qk {
                        bd.linear_to_coords(q_hidden + hi * d_qk + di, &mut bc);
                        k_data[((bi * kv_heads + hi) * sk_cur + si) * d_qk + di] += bd.read_f64(bb, &bc);
                    }
                    for di in 0..d_v {
                        bd.linear_to_coords(q_hidden + k_hidden + hi * d_v + di, &mut bc);
                        v_data[((bi * kv_heads + hi) * sk_cur + si) * d_v + di] += bd.read_f64(bb, &bc);
                    }
                }
            }
        }
    }

    // Concatenate PastKey/PastValue if present -> present_k / present_v [B, Hkv, S_tot, D].
    let past_len_max = past_key.map_or(0, |pk| pk.sizes[pk.sizes.len() - 2] as usize);
    let s_tot = if past_seq_lengths.is_some() {
        out_present_key.map_or(past_len_max.max(sk_cur), |opk| opk.sizes[opk.sizes.len() - 2] as usize)
    } else {
        past_len_max + sk_cur
    };

    let mut pres_k = vec![0.0f64; batch * kv_heads * s_tot * d_qk];
    let mut pres_v = vec![0.0f64; batch * kv_heads * s_tot * d_v];
    let mut valid_kv_lens = vec![s_tot; batch];

    for bi in 0..batch {
        let past_len = match (past_seq_lengths, psl_b) {
            (Some(pd), Some(pb)) => {
                let mut pc = vec![0usize; pd.sizes.len()];
                pd.linear_to_coords(bi.min(pd.elem_count().saturating_sub(1)), &mut pc);
                (pd.read_i64(pb, &pc).max(0) as usize).min(s_tot.saturating_sub(sk_cur))
            }
            _ => past_len_max,
        };
        if past_seq_lengths.is_some() {
            valid_kv_lens[bi] = (past_len + sk_cur).min(s_tot);
        }
        if let (Some(pkd), Some(pkb)) = (past_key, pk_b) {
            for hi in 0..kv_heads {
                for si in 0..past_len.min(past_len_max) {
                    for di in 0..d_qk {
                        pres_k[((bi * kv_heads + hi) * s_tot + si) * d_qk + di] =
                            pkd.read_f64(pkb, &[bi, hi, si, di]);
                    }
                }
            }
        }
        if let (Some(pvd), Some(pvb)) = (past_value, pv_b) {
            for hi in 0..kv_heads {
                for si in 0..past_len.min(past_len_max) {
                    for di in 0..d_v {
                        pres_v[((bi * kv_heads + hi) * s_tot + si) * d_v + di] =
                            pvd.read_f64(pvb, &[bi, hi, si, di]);
                    }
                }
            }
        }
        for hi in 0..kv_heads {
            for si in 0..sk_cur {
                let dst_s = past_len + si;
                if dst_s < s_tot {
                    for di in 0..d_qk {
                        pres_k[((bi * kv_heads + hi) * s_tot + dst_s) * d_qk + di] =
                            k_data[((bi * kv_heads + hi) * sk_cur + si) * d_qk + di];
                    }
                    for di in 0..d_v {
                        pres_v[((bi * kv_heads + hi) * s_tot + dst_s) * d_v + di] =
                            v_data[((bi * kv_heads + hi) * sk_cur + si) * d_v + di];
                    }
                }
            }
        }
    }

    // Write OutputPresentKey / OutputPresentValue if bound.
    if let (Some(opkd), Some(opkb)) = (out_present_key, opk_b.as_deref_mut()) {
        for bi in 0..batch {
            for hi in 0..kv_heads {
                for si in 0..s_tot {
                    for di in 0..d_qk {
                        opkd.write_f64(
                            opkb,
                            &[bi, hi, si, di],
                            pres_k[((bi * kv_heads + hi) * s_tot + si) * d_qk + di],
                        );
                    }
                }
            }
        }
    }
    if let (Some(opvd), Some(opvb)) = (out_present_value, opv_b.as_deref_mut()) {
        for bi in 0..batch {
            for hi in 0..kv_heads {
                for si in 0..s_tot {
                    for di in 0..d_v {
                        opvd.write_f64(
                            opvb,
                            &[bi, hi, si, di],
                            pres_v[((bi * kv_heads + hi) * s_tot + si) * d_v + di],
                        );
                    }
                }
            }
        }
    }

    let head_ratio = (q_heads / kv_heads.max(1)).max(1);
    let sc = scale as f64;
    let mfv = mask_filter_value as f64;
    let out_is_bhsd = output.sizes.len() == 4
        && output.sizes[0] as usize == batch
        && output.sizes[1] as usize == q_heads
        && output.sizes[3] as usize == d_v;

    for bi in 0..batch {
        let kv_len = valid_kv_lens[bi];
        for qh in 0..q_heads {
            let kvh = qh / head_ratio;
            for qi in 0..sq {
                let mut scores = vec![0.0f64; kv_len];
                let mut max_s = f64::NEG_INFINITY;
                for ki in 0..kv_len {
                    let mut dot = 0.0f64;
                    let q_off = ((bi * q_heads + qh) * sq + qi) * d_qk;
                    let k_off = ((bi * kv_heads + kvh) * s_tot + ki) * d_qk;
                    for di in 0..d_qk {
                        dot += q_data[q_off + di] * pres_k[k_off + di];
                    }
                    let mut s = dot * sc;
                    if let (Some(rpd), Some(rpb)) = (rel_pos_bias, rpb_b) {
                        s += rpd.read_f64(rpb, &[bi, qh, qi, ki]);
                    }
                    if let (Some(md), Some(mb)) = (mask, mask_b) {
                        let read_mask_1d = |idx: usize| -> i64 {
                            let mut mc = vec![0usize; md.sizes.len()];
                            md.linear_to_coords(idx.min(md.elem_count().saturating_sub(1)), &mut mc);
                            md.read_i64(mb, &mc)
                        };
                        let masked = match mask_type {
                            DML_MULTIHEAD_ATTENTION_MASK_TYPE_NONE => false,
                            DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_SEQUENCE_LENGTH => {
                                let klen = read_mask_1d(bi).max(0) as usize;
                                ki >= klen
                            }
                            DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_SEQUENCE_END_START => {
                                let end = read_mask_1d(bi).max(0) as usize;
                                let start = read_mask_1d(batch + bi).max(0) as usize;
                                ki >= end || ki < start
                            }
                            DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_QUERY_SEQUENCE_LENGTH_START_END => {
                                // 1D packed layout of shape [3 * batch + 2]:
                                //   [keyLength[0..B], queryStart[0..=B], keyStart[0..=B]]
                                let key_len = read_mask_1d(bi).max(0) as usize;
                                let mut m = ki >= key_len;
                                if md.elem_count() >= 3 * batch + 2 {
                                    if read_mask_1d(2 * batch) > 0 {
                                        let q_start = read_mask_1d(batch + bi);
                                        let q_end = read_mask_1d(batch + bi + 1);
                                        let q_len = (q_end - q_start).max(0) as usize;
                                        if qi >= q_len {
                                            m = true;
                                        }
                                    }
                                    if read_mask_1d(3 * batch + 1) > 0 && past_key.is_none() {
                                        let k_start = read_mask_1d(2 * batch + 1 + bi);
                                        let k_end = read_mask_1d(2 * batch + 2 + bi);
                                        let k_len = (k_end - k_start).max(0) as usize;
                                        if ki >= k_len {
                                            m = true;
                                        }
                                    }
                                }
                                m
                            }
                            DML_MULTIHEAD_ATTENTION_MASK_TYPE_BOOLEAN => {
                                md.read_f64(mb, &[bi, qh, qi, ki]) == 0.0
                            }
                            _ => false,
                        };
                        if masked {
                            s += mfv;
                        }
                    }
                    scores[ki] = s;
                    max_s = max_s.max(s);
                }
                let mut sum_e = 0.0f64;
                for s in &mut scores {
                    *s = (*s - max_s).exp();
                    sum_e += *s;
                }
                let inv_e = if sum_e > 0.0 { 1.0 / sum_e } else { 0.0 };
                for di in 0..d_v {
                    let mut acc = 0.0f64;
                    for (ki, &w) in scores.iter().enumerate() {
                        let v_off = ((bi * kv_heads + kvh) * s_tot + ki) * d_v + di;
                        acc += (w * inv_e) * pres_v[v_off];
                    }
                    if output.sizes.len() == 3 {
                        output.write_f64(out_b, &[bi, qi, qh * d_v + di], acc);
                    } else if out_is_bhsd {
                        output.write_f64(out_b, &[bi, qh, qi, di], acc);
                    } else {
                        let b0 = bi / (output.sizes[1] as usize);
                        let b1 = bi % (output.sizes[1] as usize);
                        output.write_f64(out_b, &[b0, b1, qi, qh * d_v + di], acc);
                    }
                }
            }
        }
    }
}

// ============================================================================
// Fold (Col2Im) and Unfold (Im2Col)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn exec_fold_unfold(
    is_unfold: bool,
    input: &TensorDesc,
    output: &TensorDesc,
    window: &[u32],
    strides: &[u32],
    dilations: &[u32],
    start_pad: &[u32],
    end_pad: &[u32],
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let (Some(in_b), Some(out_b)) = (
        inputs.first().and_then(|x| *x),
        outputs.first_mut().and_then(|x| x.as_deref_mut()),
    ) else {
        return;
    };
    let sdim = window.len();
    let img_desc = if is_unfold { input } else { output };
    let col_desc = if is_unfold { output } else { input };
    let img_rank = img_desc.sizes.len();
    let col_rank = col_desc.sizes.len();
    if img_rank < sdim + 2 || col_rank < 3 {
        return;
    }
    let batch = img_desc.sizes[0] as usize;
    let channels = img_desc.sizes[1] as usize;
    let sp_sizes: Vec<usize> = img_desc.sizes[2..2 + sdim].iter().map(|&v| v as usize).collect();
    let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);

    let out_sp: Vec<usize> = (0..sdim)
        .map(|d| {
            let eff_k = (dilations[d] as usize) * (window[d] as usize - 1) + 1;
            let numer = sp_sizes[d] + start_pad[d] as usize + end_pad[d] as usize;
            if numer >= eff_k {
                (numer - eff_k) / (strides[d] as usize) + 1
            } else {
                0
            }
        })
        .collect();
    let l_total = out_sp.iter().product::<usize>();
    let mut img_coords = vec![0usize; img_rank];
    let mut col_coords = vec![0usize; col_rank];

    if !is_unfold {
        // Fold accumulates into output; zero-init first.
        out_b.fill(0);
    }

    for n in 0..batch {
        img_coords[0] = n;
        col_coords[col_rank - 3] = n;
        for c in 0..channels {
            img_coords[1] = c;
            for wf in 0..win_total {
                col_coords[col_rank - 2] = c * win_total + wf;
                for l in 0..l_total {
                    col_coords[col_rank - 1] = l;
                    let mut wt = wf;
                    let mut lt = l;
                    let mut ok = true;
                    for d in (0..sdim).rev() {
                        let wv = wt % (window[d] as usize);
                        wt /= window[d] as usize;
                        let ov = lt % out_sp[d];
                        lt /= out_sp[d];
                        let pos = (ov as isize) * (strides[d] as isize)
                            + (wv as isize) * (dilations[d] as isize)
                            - (start_pad[d] as isize);
                        if pos < 0 || pos >= sp_sizes[d] as isize {
                            ok = false;
                        } else {
                            img_coords[2 + d] = pos as usize;
                        }
                    }
                    if is_unfold {
                        let val = if ok { input.read_f64(in_b, &img_coords) } else { 0.0 };
                        output.write_f64(out_b, &col_coords, val);
                    } else if ok {
                        let cur = output.read_f64(out_b, &img_coords);
                        let add = input.read_f64(in_b, &col_coords);
                        output.write_f64(out_b, &img_coords, cur + add);
                    }
                }
            }
        }
    }
}
