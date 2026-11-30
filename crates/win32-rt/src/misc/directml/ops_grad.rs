//! DirectML CPU execution for backpropagation gradient operators and the Adam
//! optimizer (`ReluGrad`, `ClipGrad/1`, `AvgPoolGrad`, `MaxPoolGrad`,
//! `ResampleGrad/1`, `SliceGrad`, `LrnGrad`, `BatchNormGrad`,
//! `BatchNormTrainingGrad`, `RoiAlignGrad`, `AdamOptimizer`).

use super::abi::*;
use super::ops::{OpSpec, TensorDesc};
use super::ops_nn::{roi_bin_grid, roi_sample_coord};
use super::ops_tensor::resample_axis_weights;

pub(super) fn execute_grad_op(op: &OpSpec, inputs: &[Option<&[u8]>], outputs: &mut [Option<&mut [u8]>]) {
    match op {
        OpSpec::ReluGrad { input, in_grad, out_grad } => {
            let (Some(in_b), Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = vec![0usize; out_grad.sizes.len()];
            for flat in 0..out_grad.elem_count() {
                out_grad.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let dy = in_grad.read_f64(dy_b, &coords);
                out_grad.write_f64(dx_b, &coords, if x > 0.0 { dy } else { 0.0 });
            }
        }
        OpSpec::ClipGrad { input, in_grad, out_grad, min, max } => {
            let (Some(in_b), Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let mut coords = vec![0usize; out_grad.sizes.len()];
            for flat in 0..out_grad.elem_count() {
                out_grad.linear_to_coords(flat, &mut coords);
                let x = input.read_f64(in_b, &coords);
                let dy = in_grad.read_f64(dy_b, &coords);
                let dx = if x > *min && x < *max { dy } else { 0.0 };
                out_grad.write_f64(dx_b, &coords, dx);
            }
        }
        OpSpec::AvgPoolGrad { in_grad, out_grad, strides, window, start_pad, include_padding } => {
            let (Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            dx_b.fill(0);
            let sdim = strides.len();
            let rank = out_grad.sizes.len();
            let lead = rank - sdim;
            let lead_total = out_grad.sizes[..lead].iter().fold(1usize, |a, &b| a * b as usize);
            let dy_sp: Vec<usize> = in_grad.sizes[lead..].iter().map(|&v| v as usize).collect();
            let dx_sp: Vec<usize> = out_grad.sizes[lead..].iter().map(|&v| v as usize).collect();
            let dy_sp_total = dy_sp.iter().product::<usize>();
            let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);
            let mut dy_coords = vec![0usize; rank];
            let mut dx_coords = vec![0usize; rank];

            for l in 0..lead_total {
                let mut tmp = l;
                for d in (0..lead).rev() {
                    let sz = out_grad.sizes[d] as usize;
                    dy_coords[d] = tmp % sz;
                    dx_coords[d] = dy_coords[d];
                    tmp /= sz;
                }
                for osp in 0..dy_sp_total {
                    let mut tmp = osp;
                    for d in (0..sdim).rev() {
                        dy_coords[lead + d] = tmp % dy_sp[d];
                        tmp /= dy_sp[d];
                    }
                    let dy = in_grad.read_f64(dy_b, &dy_coords);
                    let mut valid_positions = Vec::new();
                    for wi in 0..win_total {
                        let mut wt = wi;
                        let mut ok = true;
                        let mut pos_sp = [0usize; 3];
                        for d in (0..sdim).rev() {
                            let wv = wt % (window[d] as usize);
                            wt /= window[d] as usize;
                            let pos = (dy_coords[lead + d] as isize) * (strides[d] as isize)
                                + (wv as isize)
                                - (start_pad[d] as isize);
                            if pos < 0 || pos >= dx_sp[d] as isize {
                                ok = false;
                            } else {
                                pos_sp[d] = pos as usize;
                            }
                        }
                        if ok {
                            valid_positions.push(pos_sp);
                        }
                    }
                    let denom = if *include_padding { win_total } else { valid_positions.len().max(1) } as f64;
                    let share = dy / denom;
                    for pos_sp in valid_positions {
                        dx_coords[lead..lead + sdim].copy_from_slice(&pos_sp[..sdim]);
                        let cur = out_grad.read_f64(dx_b, &dx_coords);
                        out_grad.write_f64(dx_b, &dx_coords, cur + share);
                    }
                }
            }
        }
        OpSpec::MaxPoolGrad { input, in_grad, out_grad, strides, window, start_pad, dilations } => {
            let (Some(in_b), Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            dx_b.fill(0);
            let sdim = strides.len();
            let rank = out_grad.sizes.len();
            let lead = rank - sdim;
            let lead_total = out_grad.sizes[..lead].iter().fold(1usize, |a, &b| a * b as usize);
            let dy_sp: Vec<usize> = in_grad.sizes[lead..].iter().map(|&v| v as usize).collect();
            let dx_sp: Vec<usize> = out_grad.sizes[lead..].iter().map(|&v| v as usize).collect();
            let dy_sp_total = dy_sp.iter().product::<usize>();
            let win_total = window.iter().fold(1usize, |a, &b| a * b as usize);
            let mut dy_coords = vec![0usize; rank];
            let mut in_coords = vec![0usize; rank];
            let mut best_coords = vec![0usize; rank];

            for l in 0..lead_total {
                let mut tmp = l;
                for d in (0..lead).rev() {
                    let sz = out_grad.sizes[d] as usize;
                    dy_coords[d] = tmp % sz;
                    in_coords[d] = dy_coords[d];
                    best_coords[d] = dy_coords[d];
                    tmp /= sz;
                }
                for osp in 0..dy_sp_total {
                    let mut tmp = osp;
                    for d in (0..sdim).rev() {
                        dy_coords[lead + d] = tmp % dy_sp[d];
                        tmp /= dy_sp[d];
                    }
                    let mut best = f64::NEG_INFINITY;
                    let mut found = false;
                    for wi in 0..win_total {
                        let mut wt = wi;
                        let mut ok = true;
                        for d in (0..sdim).rev() {
                            let wv = wt % (window[d] as usize);
                            wt /= window[d] as usize;
                            let pos = (dy_coords[lead + d] as isize) * (strides[d] as isize)
                                + (wv as isize) * (dilations[d] as isize)
                                - (start_pad[d] as isize);
                            if pos < 0 || pos >= dx_sp[d] as isize {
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
                                best_coords[lead..].copy_from_slice(&in_coords[lead..]);
                            }
                        }
                    }
                    if found {
                        let dy = in_grad.read_f64(dy_b, &dy_coords);
                        let cur = out_grad.read_f64(dx_b, &best_coords);
                        out_grad.write_f64(dx_b, &best_coords, cur + dy);
                    }
                }
            }
        }
        OpSpec::ResampleGrad {
            in_grad,
            out_grad,
            interp_mode,
            rounding_dir,
            scales,
            in_offsets,
            out_offsets,
        } => {
            let (Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            dx_b.fill(0);
            let rank = out_grad.sizes.len();
            // Forward Resample mapped dx -> dy with `scales`, `in_offsets`, `out_offsets`.
            // Adjoint scatters each dy pixel back to its contributing dx pixels weighted by forward weights.
            let axis_tables: Vec<Vec<Vec<(usize, f64)>>> = (0..rank)
                .map(|d| {
                    (0..in_grad.sizes[d] as usize)
                        .map(|o| {
                            resample_axis_weights(
                                o,
                                out_grad.sizes[d] as usize,
                                scales[d],
                                in_offsets[d],
                                out_offsets[d],
                                *interp_mode,
                                *rounding_dir,
                                false,
                            )
                        })
                        .collect()
                })
                .collect();

            let mut dy_coords = vec![0usize; rank];
            let mut dx_coords = vec![0usize; rank];
            for flat in 0..in_grad.elem_count() {
                in_grad.linear_to_coords(flat, &mut dy_coords);
                let dy = in_grad.read_f64(dy_b, &dy_coords);
                let mut total_combos = 1usize;
                for d in 0..rank {
                    total_combos *= axis_tables[d][dy_coords[d]].len();
                }
                for combo in 0..total_combos {
                    let mut tmp = combo;
                    let mut w = 1.0f64;
                    for d in (0..rank).rev() {
                        let tab = &axis_tables[d][dy_coords[d]];
                        let (idx, dw) = tab[tmp % tab.len()];
                        tmp /= tab.len();
                        dx_coords[d] = idx;
                        w *= dw;
                    }
                    let cur = out_grad.read_f64(dx_b, &dx_coords);
                    out_grad.write_f64(dx_b, &dx_coords, cur + dy * w);
                }
            }
        }
        OpSpec::SliceGrad { in_grad, out_grad, offsets, sizes, strides } => {
            let (Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            dx_b.fill(0);
            let rank = in_grad.sizes.len();
            let mut dy_coords = vec![0usize; rank];
            let mut dx_coords = vec![0usize; rank];
            for flat in 0..in_grad.elem_count() {
                in_grad.linear_to_coords(flat, &mut dy_coords);
                let mut valid = true;
                for d in 0..rank {
                    let st = strides[d] as isize;
                    let start = if st > 0 {
                        offsets[d] as isize
                    } else {
                        offsets[d] as isize + sizes[d] as isize - 1
                    };
                    let pos = start + (dy_coords[d] as isize) * st;
                    if pos < 0 || pos >= out_grad.sizes[d] as isize {
                        valid = false;
                        break;
                    }
                    dx_coords[d] = pos as usize;
                }
                if valid {
                    let cur = out_grad.read_f64(dx_b, &dx_coords);
                    let add = in_grad.read_f64(dy_b, &dy_coords);
                    out_grad.write_f64(dx_b, &dx_coords, cur + add);
                }
            }
        }
        OpSpec::LrnGrad { input, in_grad, out_grad, cross_channel, local_size, alpha, beta, bias } => {
            let (Some(in_b), Some(dy_b), Some(dx_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                outputs.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let n_sz = input.sizes[0] as usize;
            let c_sz = input.sizes[1] as usize;
            let h_sz = input.sizes[2] as usize;
            let w_sz = input.sizes[3] as usize;
            let ls = *local_size as isize;
            let half_lo = (ls - 1) / 2;
            let half_hi = ls / 2;
            let norm_denom = if *cross_channel { ls as f64 } else { (ls * ls) as f64 };
            let scale_f = (*alpha as f64) / norm_denom;
            let bf = *beta as f64;
            let bias_f = *bias as f64;

            // Precompute s_i = bias + scale_f * sum_{j in N(i)} x_j^2 for every element.
            let total = n_sz * c_sz * h_sz * w_sz;
            let idx4 = |n: usize, c: usize, h: usize, w: usize| ((n * c_sz + c) * h_sz + h) * w_sz + w;
            let mut s_vals = vec![0.0f64; total];
            for n in 0..n_sz {
                for c in 0..c_sz {
                    for h in 0..h_sz {
                        for w in 0..w_sz {
                            let mut sq_sum = 0.0f64;
                            if *cross_channel {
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
                            s_vals[idx4(n, c, h, w)] = bias_f + scale_f * sq_sum;
                        }
                    }
                }
            }

            // dx_i = dy_i * s_i^(-beta) - 2*beta*scale_f * x_i * sum_{j: i in N(j)} (dy_j * x_j * s_j^(-beta - 1))
            for n in 0..n_sz {
                for c in 0..c_sz {
                    for h in 0..h_sz {
                        for w in 0..w_sz {
                            let x_i = input.read_f64(in_b, &[n, c, h, w]);
                            let dy_i = in_grad.read_f64(dy_b, &[n, c, h, w]);
                            let s_i = s_vals[idx4(n, c, h, w)];
                            let mut acc = 0.0f64;
                            if *cross_channel {
                                // i in N(j) iff j - half_lo <= i <= j + half_hi <=> i - half_hi <= j <= i + half_lo
                                let j0 = (c as isize - half_hi).max(0) as usize;
                                let j1 = (c as isize + half_lo).min(c_sz as isize - 1) as usize;
                                for jc in j0..=j1 {
                                    let x_j = input.read_f64(in_b, &[n, jc, h, w]);
                                    let dy_j = in_grad.read_f64(dy_b, &[n, jc, h, w]);
                                    let s_j = s_vals[idx4(n, jc, h, w)];
                                    acc += dy_j * x_j * s_j.powf(-bf - 1.0);
                                }
                            } else {
                                let jh0 = (h as isize - half_hi).max(0) as usize;
                                let jh1 = (h as isize + half_lo).min(h_sz as isize - 1) as usize;
                                let jw0 = (w as isize - half_hi).max(0) as usize;
                                let jw1 = (w as isize + half_lo).min(w_sz as isize - 1) as usize;
                                for jh in jh0..=jh1 {
                                    for jw in jw0..=jw1 {
                                        let x_j = input.read_f64(in_b, &[n, c, jh, jw]);
                                        let dy_j = in_grad.read_f64(dy_b, &[n, c, jh, jw]);
                                        let s_j = s_vals[idx4(n, c, jh, jw)];
                                        acc += dy_j * x_j * s_j.powf(-bf - 1.0);
                                    }
                                }
                            }
                            let dx = dy_i * s_i.powf(-bf) - 2.0 * bf * scale_f * x_i * acc;
                            out_grad.write_f64(dx_b, &[n, c, h, w], dx);
                        }
                    }
                }
            }
        }
        OpSpec::BatchNormGrad {
            input,
            in_grad,
            mean,
            variance,
            scale,
            out_grad,
            out_scale_grad,
            out_bias_grad,
            epsilon,
            is_training,
        } => {
            let (Some(in_b), Some(dy_b), Some(mn_b), Some(vr_b), Some(sc_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                inputs.get(4).and_then(|x| *x),
            ) else {
                return;
            };
            let (o0, rest1) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (o1, rest2) = match rest1.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (Some(dx_b), Some(dsc_b), Some(dbi_b)) = (
                o0.as_deref_mut(),
                o1.as_deref_mut(),
                rest2.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };

            let rank = input.sizes.len();
            let mut red_dims = Vec::new();
            let mut keep_dims = Vec::new();
            for d in 0..rank {
                let s_sz = if d < scale.sizes.len() { scale.sizes[d] } else { 1 };
                if s_sz == 1 && input.sizes[d] > 1 {
                    red_dims.push(d);
                } else {
                    keep_dims.push(d);
                }
            }
            if red_dims.is_empty() && rank >= 2 {
                keep_dims = vec![1];
                red_dims = (0..rank).filter(|&d| d != 1).collect();
            }
            let keep_total = keep_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let red_total = red_dims.iter().fold(1usize, |a, &d| a * input.sizes[d] as usize);
            let m_f = red_total.max(1) as f64;
            let mut coords = vec![0usize; rank];

            for k in 0..keep_total {
                let mut kt = k;
                for &d in keep_dims.iter().rev() {
                    let sz = input.sizes[d] as usize;
                    coords[d] = kt % sz;
                    kt /= sz;
                }
                for &d in &red_dims {
                    coords[d] = 0;
                }
                let mu = mean.read_f64(mn_b, &coords);
                let var = variance.read_f64(vr_b, &coords);
                let sc = scale.read_f64(sc_b, &coords);
                let inv_std = 1.0 / (var + *epsilon as f64).sqrt();

                let mut dscale = 0.0f64;
                let mut dbias = 0.0f64;
                for r in 0..red_total {
                    let mut rt = r;
                    for &d in red_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        coords[d] = rt % sz;
                        rt /= sz;
                    }
                    let x = input.read_f64(in_b, &coords);
                    let dy = in_grad.read_f64(dy_b, &coords);
                    dbias += dy;
                    dscale += dy * (x - mu) * inv_std;
                }

                let mut stat_c = vec![0usize; out_scale_grad.sizes.len()];
                for d in 0..stat_c.len() {
                    stat_c[d] = if out_scale_grad.sizes[d] == 1 { 0 } else { coords[d] };
                }
                out_scale_grad.write_f64(dsc_b, &stat_c, dscale);
                out_bias_grad.write_f64(dbi_b, &stat_c, dbias);

                for r in 0..red_total {
                    let mut rt = r;
                    for &d in red_dims.iter().rev() {
                        let sz = input.sizes[d] as usize;
                        coords[d] = rt % sz;
                        rt /= sz;
                    }
                    let x = input.read_f64(in_b, &coords);
                    let dy = in_grad.read_f64(dy_b, &coords);
                    let dx = if *is_training {
                        let x_hat = (x - mu) * inv_std;
                        (sc * inv_std / m_f) * (m_f * dy - dbias - x_hat * dscale)
                    } else {
                        dy * sc * inv_std
                    };
                    out_grad.write_f64(dx_b, &coords, dx);
                }
            }
        }
        OpSpec::RoiAlignGrad {
            input,
            in_grad,
            rois,
            batch_indices,
            out_grad,
            out_roi_grad,
            reduction_func,
            interp_mode,
            spatial_scale_x,
            spatial_scale_y,
            input_pixel_offset,
            output_pixel_offset,
            min_samples,
            max_samples,
            align_corners,
        } => {
            exec_roi_align_grad(
                input.as_ref(),
                in_grad,
                rois,
                batch_indices,
                out_grad.as_ref(),
                out_roi_grad.as_ref(),
                *reduction_func,
                *interp_mode,
                *spatial_scale_x,
                *spatial_scale_y,
                *input_pixel_offset,
                *output_pixel_offset,
                *min_samples,
                *max_samples,
                *align_corners,
                inputs,
                outputs,
            );
        }
        OpSpec::AdamOptimizer {
            in_params,
            in_m1,
            in_m2,
            grad,
            step,
            out_params,
            out_m1,
            out_m2,
            lr,
            beta1,
            beta2,
            epsilon,
        } => {
            let (Some(p_b), Some(m1_b), Some(m2_b), Some(g_b), Some(st_b)) = (
                inputs.first().and_then(|x| *x),
                inputs.get(1).and_then(|x| *x),
                inputs.get(2).and_then(|x| *x),
                inputs.get(3).and_then(|x| *x),
                inputs.get(4).and_then(|x| *x),
            ) else {
                return;
            };
            let (o0, rest1) = match outputs.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (o1, rest2) = match rest1.split_first_mut() {
                Some(x) => x,
                None => return,
            };
            let (Some(op_b), Some(om1_b), Some(om2_b)) = (
                o0.as_deref_mut(),
                o1.as_deref_mut(),
                rest2.first_mut().and_then(|x| x.as_deref_mut()),
            ) else {
                return;
            };
            let st_c = vec![0usize; step.sizes.len()];
            let t = step.read_f64(st_b, &st_c).max(1.0);
            let b1 = *beta1 as f64;
            let b2 = *beta2 as f64;
            let lr_f = *lr as f64;
            let eps = *epsilon as f64;
            let corr1 = (1.0 - b1.powf(t)).max(1e-30);
            let corr2 = (1.0 - b2.powf(t)).max(0.0);
            let alpha = corr2.sqrt() / corr1;
            let mut coords = vec![0usize; out_params.sizes.len()];
            for flat in 0..out_params.elem_count() {
                out_params.linear_to_coords(flat, &mut coords);
                let p = in_params.read_f64(p_b, &coords);
                let m1 = in_m1.read_f64(m1_b, &coords);
                let m2 = in_m2.read_f64(m2_b, &coords);
                let g = grad.read_f64(g_b, &coords);
                let new_m1 = b1 * m1 + (1.0 - b1) * g;
                let new_m2 = b2 * m2 + (1.0 - b2) * g * g;
                let new_p = p - lr_f * alpha * new_m1 / (new_m2.sqrt() + eps);
                out_params.write_f64(op_b, &coords, new_p);
                out_m1.write_f64(om1_b, &coords, new_m1);
                out_m2.write_f64(om2_b, &coords, new_m2);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_roi_align_grad(
    input: Option<&TensorDesc>,
    in_grad: &TensorDesc,
    rois: &TensorDesc,
    batch_indices: &TensorDesc,
    out_grad: Option<&TensorDesc>,
    out_roi_grad: Option<&TensorDesc>,
    reduction_func: u32,
    interp_mode: u32,
    spatial_scale_x: f32,
    spatial_scale_y: f32,
    input_pixel_offset: f32,
    output_pixel_offset: f32,
    min_samples: u32,
    max_samples: u32,
    align_corners: bool,
    inputs: &[Option<&[u8]>],
    outputs: &mut [Option<&mut [u8]>],
) {
    let in_b = inputs.first().and_then(|x| *x);
    let (Some(dy_b), Some(roi_b), Some(bi_b)) = (
        inputs.get(1).and_then(|x| *x),
        inputs.get(2).and_then(|x| *x),
        inputs.get(3).and_then(|x| *x),
    ) else {
        return;
    };
    let mut out_it = outputs.iter_mut();
    let mut dx_b = out_it.next().and_then(|x| x.as_deref_mut());
    let mut droi_b = out_it.next().and_then(|x| x.as_deref_mut());
    if let Some(b) = dx_b.as_deref_mut() {
        b.fill(0);
    }
    if let Some(b) = droi_b.as_deref_mut() {
        b.fill(0);
    }

    let ref_in = input.or(out_grad);
    let Some(in_ref) = ref_in else { return };
    let num_rois = in_grad.sizes[0] as usize;
    let channels = in_grad.sizes[1] as usize;
    let pooled_h = in_grad.sizes[2] as usize;
    let pooled_w = in_grad.sizes[3] as usize;
    let in_h = in_ref.sizes[2] as usize;
    let in_w = in_ref.sizes[3] as usize;

    for r in 0..num_rois {
        let mut rq = [0.0f64; 4];
        let rr = rois.sizes.len();
        let mut rc = vec![0usize; rr];
        if rr >= 2 {
            rc[rr - 2] = r;
            for col in 0..4 {
                rc[rr - 1] = col;
                rq[col] = rois.read_f64(roi_b, &rc);
            }
        } else {
            for col in 0..4 {
                rc[0] = r * 4 + col;
                rq[col] = rois.read_f64(roi_b, &rc);
            }
        }
        let mut bic = vec![0usize; batch_indices.sizes.len()];
        batch_indices.linear_to_coords(r.min(batch_indices.elem_count().saturating_sub(1)), &mut bic);
        let batch = (batch_indices.read_i64(bi_b, &bic).max(0) as usize).min(in_ref.sizes[0] as usize - 1);

        let grid = roi_bin_grid(
            rq[0], rq[1], rq[2], rq[3],
            spatial_scale_x, spatial_scale_y, input_pixel_offset,
            pooled_w, pooled_h, min_samples, max_samples, align_corners,
        );
        let sample_cnt = (grid.grid_h * grid.grid_w) as f64;
        let mut droi = [0.0f64; 4]; // dx1, dy1, dx2, dy2

        for c in 0..channels {
            for ph in 0..pooled_h {
                for pw in 0..pooled_w {
                    let dy = in_grad.read_f64(dy_b, &[r, c, ph, pw]);
                    // If MAX reduction, find winning sample first using InputTensor.
                    let mut win_sample = None;
                    if reduction_func == DML_REDUCE_FUNCTION_MAX {
                        if let (Some(id), Some(ib)) = (input, in_b) {
                            let mut best = f64::NEG_INFINITY;
                            for iy in 0..grid.grid_h {
                                for ix in 0..grid.grid_w {
                                    let (sy, sx) = roi_sample_coord(
                                        &grid, ph, pw, iy, ix, pooled_h, pooled_w,
                                        output_pixel_offset, align_corners,
                                    );
                                    if sy < -1.0 || sy > in_h as f64 || sx < -1.0 || sx > in_w as f64 {
                                        continue;
                                    }
                                    let val = if interp_mode == DML_INTERPOLATION_MODE_NEAREST_NEIGHBOR {
                                        let y = sy.round().clamp(0.0, (in_h - 1) as f64) as usize;
                                        let x = sx.round().clamp(0.0, (in_w - 1) as f64) as usize;
                                        id.read_f64(ib, &[batch, c, y, x])
                                    } else {
                                        let cy = sy.clamp(0.0, (in_h - 1) as f64);
                                        let cx = sx.clamp(0.0, (in_w - 1) as f64);
                                        let y0 = cy.floor() as usize;
                                        let x0 = cx.floor() as usize;
                                        let y1 = (y0 + 1).min(in_h - 1);
                                        let x1 = (x0 + 1).min(in_w - 1);
                                        let ly = cy - y0 as f64;
                                        let lx = cx - x0 as f64;
                                        (1.0 - ly) * ((1.0 - lx) * id.read_f64(ib, &[batch, c, y0, x0])
                                            + lx * id.read_f64(ib, &[batch, c, y0, x1]))
                                            + ly * ((1.0 - lx) * id.read_f64(ib, &[batch, c, y1, x0])
                                                + lx * id.read_f64(ib, &[batch, c, y1, x1]))
                                    };
                                    if win_sample.is_none() || val > best {
                                        best = val;
                                        win_sample = Some((iy, ix));
                                    }
                                }
                            }
                        }
                    }

                    let scale_g = if reduction_func == DML_REDUCE_FUNCTION_MAX { dy } else { dy / sample_cnt };
                    for iy in 0..grid.grid_h {
                        for ix in 0..grid.grid_w {
                            if let Some((wy, wx)) = win_sample {
                                if iy != wy || ix != wx {
                                    continue;
                                }
                            }
                            let (sy, sx) = roi_sample_coord(
                                &grid, ph, pw, iy, ix, pooled_h, pooled_w,
                                output_pixel_offset, align_corners,
                            );
                            if sy < -1.0 || sy > in_h as f64 || sx < -1.0 || sx > in_w as f64 {
                                continue;
                            }
                            if interp_mode == DML_INTERPOLATION_MODE_NEAREST_NEIGHBOR {
                                if let (Some(og), Some(ob)) = (out_grad, dx_b.as_deref_mut()) {
                                    let y = sy.round().clamp(0.0, (in_h - 1) as f64) as usize;
                                    let x = sx.round().clamp(0.0, (in_w - 1) as f64) as usize;
                                    let cur = og.read_f64(ob, &[batch, c, y, x]);
                                    og.write_f64(ob, &[batch, c, y, x], cur + scale_g);
                                }
                            } else {
                                let cy = sy.clamp(0.0, (in_h - 1) as f64);
                                let cx = sx.clamp(0.0, (in_w - 1) as f64);
                                let y0 = cy.floor() as usize;
                                let x0 = cx.floor() as usize;
                                let y1 = (y0 + 1).min(in_h - 1);
                                let x1 = (x0 + 1).min(in_w - 1);
                                let ly = cy - y0 as f64;
                                let lx = cx - x0 as f64;
                                if let (Some(og), Some(ob)) = (out_grad, dx_b.as_deref_mut()) {
                                    let pts = [
                                        (y0, x0, (1.0 - ly) * (1.0 - lx)),
                                        (y0, x1, (1.0 - ly) * lx),
                                        (y1, x0, ly * (1.0 - lx)),
                                        (y1, x1, ly * lx),
                                    ];
                                    for (py, px, w) in pts {
                                        let cur = og.read_f64(ob, &[batch, c, py, px]);
                                        og.write_f64(ob, &[batch, c, py, px], cur + scale_g * w);
                                    }
                                }
                                if let (Some(id), Some(ib), Some(_)) = (input, in_b, out_roi_grad) {
                                    let v00 = id.read_f64(ib, &[batch, c, y0, x0]);
                                    let v01 = id.read_f64(ib, &[batch, c, y0, x1]);
                                    let v10 = id.read_f64(ib, &[batch, c, y1, x0]);
                                    let v11 = id.read_f64(ib, &[batch, c, y1, x1]);
                                    let di_dx = (1.0 - ly) * (v01 - v00) + ly * (v11 - v10);
                                    let di_dy = (1.0 - lx) * (v10 - v00) + lx * (v11 - v01);
                                    let fx = (pw as f64 + (ix as f64 + output_pixel_offset as f64) / grid.grid_w as f64)
                                        / pooled_w.max(1) as f64;
                                    let fy = (ph as f64 + (iy as f64 + output_pixel_offset as f64) / grid.grid_h as f64)
                                        / pooled_h.max(1) as f64;
                                    let ssx = spatial_scale_x as f64;
                                    let ssy = spatial_scale_y as f64;
                                    droi[0] += scale_g * di_dx * (1.0 - fx) * ssx;
                                    droi[1] += scale_g * di_dy * (1.0 - fy) * ssy;
                                    droi[2] += scale_g * di_dx * fx * ssx;
                                    droi[3] += scale_g * di_dy * fy * ssy;
                                }
                            }
                        }
                    }
                }
            }
        }
        if let (Some(org), Some(orb)) = (out_roi_grad, droi_b.as_deref_mut()) {
            let rr = org.sizes.len();
            let mut rc = vec![0usize; rr];
            if rr >= 2 {
                rc[rr - 2] = r;
                for (col, &dv) in droi.iter().enumerate() {
                    rc[rr - 1] = col;
                    org.write_f64(orb, &rc, dv);
                }
            } else {
                for (col, &dv) in droi.iter().enumerate() {
                    rc[0] = r * 4 + col;
                    org.write_f64(orb, &rc, dv);
                }
            }
        }
    }
}
