//! AK's software mixer core, reimplemented from `FUN_141658fc0` (reached from the exported
//! `AkMixer::MixOneInNChannels` / `MixNinNChannels` SSE paths `0x141657660` / `0x141657300`) [V].
//!
//! For each (input channel, output channel) pair the gain ramps linearly from
//! `prev_matrix * prev_gain` to `next_matrix * next_gain` over the frame:
//! ```text
//! start = prevMx[j] * prevGain;  diff = nextMx[j] * nextGain - start;  delta = diff * (1/frames)
//! if |diff| > FLT_EPSILON:  g[k] = delta*(k+1) + start, k = 0..15; out[n] += in[n]*g[n%16];
//!                            after every 16 samples g[k] += delta*16      (accumulated, f32)
//! elif |start| > FLT_EPSILON: out[n] += in[n]*start
//! ```
//! The AVX2 variants (`0x14165fca0`, `0x141660020`, selected when `0x143931f80 == 1`) are not yet
//! decompiled; `fma = true` assumes they fuse `in*g + out` [A].

const EPS: f32 = 1.192_092_9e-7;

/// Mix one input channel into one output channel with AK's per-frame gain ramp.
pub fn mix_channel(input: &[f32], out: &mut [f32], start: f32, target: f32, fma: bool) {
    #[cfg(target_arch = "aarch64")]
    {
        if fma {
            mix_channel_neon::<true>(input, out, start, target);
        } else {
            mix_channel_neon::<false>(input, out, start, target);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if fma {
            mix_channel_scalar::<true>(input, out, start, target);
        } else {
            mix_channel_scalar::<false>(input, out, start, target);
        }
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn mix_channel_scalar<const FMA: bool>(input: &[f32], out: &mut [f32], start: f32, target: f32) {
    let frames = input.len();
    debug_assert_eq!(frames, out.len());
    if frames == 0 {
        return;
    }
    let inv = 1.0f32 / frames as f32;
    let diff = target - start;
    if diff.abs() > EPS {
        let delta = diff * inv;
        let mut g = [0f32; 16];
        for (k, gk) in g.iter_mut().enumerate() {
            *gk = delta * (k as f32 + 1.0) + start;
        }
        let d16 = delta * 16.0;
        let d4 = delta * 4.0;
        let full = frames & !15;
        let mut n = 0;
        while n < full {
            for k in 0..16 {
                out[n + k] = mul_add::<FMA>(input[n + k], g[k], out[n + k]);
                g[k] += d16;
            }
            n += 16;
        }
        // tail in groups of 4 using lanes 0..3 (increment delta*4)
        while n < frames {
            for k in 0..4.min(frames - n) {
                out[n + k] = mul_add::<FMA>(input[n + k], g[k], out[n + k]);
                g[k] += d4;
            }
            n += 4;
        }
    } else if start.abs() > EPS {
        for n in 0..frames {
            out[n] = mul_add::<FMA>(input[n], start, out[n]);
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn vmac_f32<const FMA: bool>(
    acc: core::arch::aarch64::float32x4_t,
    x: core::arch::aarch64::float32x4_t,
    g: core::arch::aarch64::float32x4_t,
) -> core::arch::aarch64::float32x4_t {
    use core::arch::aarch64::*;
    if FMA {
        vfmaq_f32(acc, x, g)
    } else {
        vaddq_f32(acc, vmulq_f32(x, g))
    }
}

#[cfg(target_arch = "aarch64")]
fn mix_channel_neon<const FMA: bool>(input: &[f32], out: &mut [f32], start: f32, target: f32) {
    use core::arch::aarch64::*;
    let frames = input.len();
    debug_assert_eq!(frames, out.len());
    assert!(out.len() >= frames);
    if frames == 0 {
        return;
    }
    let ip = input.as_ptr();
    let op = out.as_mut_ptr();
    let inv = 1.0f32 / frames as f32;
    let diff = target - start;
    if diff.abs() > EPS {
        let delta = diff * inv;
        let mut g = [0f32; 16];
        for (k, gk) in g.iter_mut().enumerate() {
            *gk = delta * (k as f32 + 1.0) + start;
        }
        let d16 = delta * 16.0;
        let d4 = delta * 4.0;
        let full = frames & !15;
        let mut n = 0;
        unsafe {
            let mut g0 = vld1q_f32(g.as_ptr());
            let mut g1 = vld1q_f32(g.as_ptr().add(4));
            let mut g2 = vld1q_f32(g.as_ptr().add(8));
            let mut g3 = vld1q_f32(g.as_ptr().add(12));
            let vd16 = vdupq_n_f32(d16);
            while n < full {
                let x0 = vld1q_f32(ip.add(n));
                let x1 = vld1q_f32(ip.add(n + 4));
                let x2 = vld1q_f32(ip.add(n + 8));
                let x3 = vld1q_f32(ip.add(n + 12));
                let y0 = vmac_f32::<FMA>(vld1q_f32(op.add(n)), x0, g0);
                let y1 = vmac_f32::<FMA>(vld1q_f32(op.add(n + 4)), x1, g1);
                let y2 = vmac_f32::<FMA>(vld1q_f32(op.add(n + 8)), x2, g2);
                let y3 = vmac_f32::<FMA>(vld1q_f32(op.add(n + 12)), x3, g3);
                vst1q_f32(op.add(n), y0);
                vst1q_f32(op.add(n + 4), y1);
                vst1q_f32(op.add(n + 8), y2);
                vst1q_f32(op.add(n + 12), y3);
                g0 = vaddq_f32(g0, vd16);
                g1 = vaddq_f32(g1, vd16);
                g2 = vaddq_f32(g2, vd16);
                g3 = vaddq_f32(g3, vd16);
                n += 16;
            }
            let vd4 = vdupq_n_f32(d4);
            while n + 4 <= frames {
                let x0 = vld1q_f32(ip.add(n));
                let y0 = vmac_f32::<FMA>(vld1q_f32(op.add(n)), x0, g0);
                vst1q_f32(op.add(n), y0);
                g0 = vaddq_f32(g0, vd4);
                n += 4;
            }
            if n < frames {
                let mut g_tail = [0f32; 4];
                vst1q_f32(g_tail.as_mut_ptr(), g0);
                for (k, &gk) in g_tail.iter().enumerate().take(frames - n) {
                    out[n + k] = mul_add::<FMA>(input[n + k], gk, out[n + k]);
                }
            }
        }
    } else if start.abs() > EPS {
        let mut n = 0;
        let full = frames & !15;
        unsafe {
            let vg = vdupq_n_f32(start);
            while n < full {
                let x0 = vld1q_f32(ip.add(n));
                let x1 = vld1q_f32(ip.add(n + 4));
                let x2 = vld1q_f32(ip.add(n + 8));
                let x3 = vld1q_f32(ip.add(n + 12));
                vst1q_f32(op.add(n), vmac_f32::<FMA>(vld1q_f32(op.add(n)), x0, vg));
                vst1q_f32(op.add(n + 4), vmac_f32::<FMA>(vld1q_f32(op.add(n + 4)), x1, vg));
                vst1q_f32(op.add(n + 8), vmac_f32::<FMA>(vld1q_f32(op.add(n + 8)), x2, vg));
                vst1q_f32(op.add(n + 12), vmac_f32::<FMA>(vld1q_f32(op.add(n + 12)), x3, vg));
                n += 16;
            }
            while n + 4 <= frames {
                let x0 = vld1q_f32(ip.add(n));
                vst1q_f32(op.add(n), vmac_f32::<FMA>(vld1q_f32(op.add(n)), x0, vg));
                n += 4;
            }
        }
        while n < frames {
            out[n] = mul_add::<FMA>(input[n], start, out[n]);
            n += 1;
        }
    }
}

#[inline(always)]
fn mul_add<const FMA: bool>(x: f32, g: f32, acc: f32) -> f32 {
    if FMA { x.mul_add(g, acc) } else { x * g + acc }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_gain_and_ramp() {
        let input = vec![1.0f32; 512];
        let mut out = vec![0.0f32; 512];
        mix_channel(&input, &mut out, 0.5, 0.5, false);
        assert!(out.iter().all(|&v| v == 0.5));
        let mut out = vec![0.0f32; 512];
        mix_channel(&input, &mut out, 0.0, 1.0, false);
        assert_eq!(out[0], 1.0 / 512.0);
        assert!((out[511] - 1.0).abs() < 1e-6);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn neon_matches_scalar_bit_exact() {
        for len in [0usize, 1, 3, 4, 5, 15, 16, 17, 23, 31, 32, 512, 519] {
            let input: Vec<f32> = (0..len).map(|i| ((i as f32) * 0.37 - 1.2).sin() * 0.9).collect();
            let base: Vec<f32> = (0..len).map(|i| ((i as f32) * 0.19 + 0.4).cos() * 0.5).collect();
            for &(start, target) in &[(0.0, 0.0), (0.37, 0.37), (-0.75, 0.85), (1.0, 0.0), (0.0, 1e-9)] {
                let mut s0 = base.clone();
                let mut n0 = base.clone();
                mix_channel_scalar::<false>(&input, &mut s0, start, target);
                mix_channel_neon::<false>(&input, &mut n0, start, target);
                assert_eq!(
                    n0.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    s0.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "fma=false len={len} start={start} target={target}"
                );
                let mut s1 = base.clone();
                let mut n1 = base.clone();
                mix_channel_scalar::<true>(&input, &mut s1, start, target);
                mix_channel_neon::<true>(&input, &mut n1, start, target);
                assert_eq!(
                    n1.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    s1.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "fma=true len={len} start={start} target={target}"
                );
            }
        }
    }
}
