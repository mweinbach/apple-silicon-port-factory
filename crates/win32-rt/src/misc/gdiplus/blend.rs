//! Shared gradient ramps and alpha-weighted color interpolation.
//! Adapted from Wine 12.0-rc2 dlls/gdiplus/{brush,graphics}.c.
//! Copyright (C) 2007 Google (Evan Stade), 2003-2004, 2007 Novell, Inc.
//! (Ravindra) and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

// Immutable ramps keep a cloned pen/brush independent of subsequent setters
// without copying its entire table on each draw.
#[derive(Clone)]
pub(super) struct Blend {
    factors: Arc<Vec<(f32, f32)>>,
    colors: Arc<Vec<(f32, u32)>>,
}

impl Default for Blend {
    fn default() -> Self {
        Self {
            factors: Arc::new(vec![(1.0, 1.0)]),
            colors: Arc::default(),
        }
    }
}

unsafe fn stops<T: Copy>(
    values: *const T,
    positions: *const f32,
    count: i32,
) -> Result<Vec<(f32, T)>, GpStatus> {
    let n = count as usize;
    if count <= 0 || values.is_null() || positions.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if n > MAX_OWNED_BYTES / std::mem::size_of::<(f32, T)>() {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if !guest_buffer(values, n, false) || !guest_buffer(positions, n, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if n > 1 && (positions.read_unaligned() != 0.0 || positions.add(n - 1).read_unaligned() != 1.0)
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut result = Vec::new();
    result
        .try_reserve_exact(n)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let mut last = f32::NEG_INFINITY;
    for i in 0..n {
        let p = positions.add(i).read_unaligned();
        if !p.is_finite() || p < last {
            return Err(STATUS_INVALID_PARAMETER);
        }
        last = p;
        result.push((p, values.add(i).read_unaligned()));
    }
    Ok(result)
}

unsafe fn write_stops<T: Copy>(
    stops: &[(f32, T)],
    values: *mut T,
    positions: *mut f32,
    count: i32,
    skip_position: bool,
) -> GpStatus {
    if count <= 0 || values.is_null() || positions.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if (count as usize) < stops.len() {
        return STATUS_INSUFFICIENT_BUFFER;
    }
    if !guest_buffer(values, stops.len(), true)
        || (!skip_position && !guest_buffer(positions, stops.len(), true))
    {
        return STATUS_INVALID_PARAMETER;
    }
    for (i, &(p, value)) in stops.iter().enumerate() {
        values.add(i).write_unaligned(value);
        if !skip_position {
            positions.add(i).write_unaligned(p);
        }
    }
    STATUS_OK
}

// Only called with two or more stops. Repeated positions describe a hard
// transition. At the transition itself choose the first stop at that position.
fn bracket<T: Copy>(stops: &[(f32, T)], p: f32) -> (T, T, f32) {
    let right = stops
        .partition_point(|&(x, _)| x < p)
        .clamp(1, stops.len() - 1);
    let (x0, left) = stops[right - 1];
    let (x1, right) = stops[right];
    let t = if x1 > x0 { (p - x0) / (x1 - x0) } else { 0.0 };
    (left, right, t.clamp(0.0, 1.0))
}

impl Blend {
    pub(super) fn components(&self) -> (&[(f32, f32)], &[(f32, u32)]) {
        (&self.factors, &self.colors)
    }

    pub(super) fn count(&self) -> i32 {
        self.factors.len() as i32
    }

    pub(super) fn preset_count(&self) -> i32 {
        self.colors.len() as i32
    }

    pub(super) unsafe fn set(&mut self, v: *const f32, p: *const f32, count: i32) -> GpStatus {
        match stops(v, p, count) {
            Ok(stops) if stops.iter().all(|&(_, v)| v.is_finite()) => {
                self.factors = Arc::new(stops);
                STATUS_OK
            }
            Ok(_) => STATUS_INVALID_PARAMETER,
            Err(status) => status,
        }
    }

    pub(super) unsafe fn get(&self, v: *mut f32, p: *mut f32, count: i32, path: bool) -> GpStatus {
        write_stops(&self.factors, v, p, count, path && self.factors.len() == 1)
    }

    pub(super) unsafe fn set_preset(
        &mut self,
        v: *const u32,
        p: *const f32,
        count: i32,
    ) -> GpStatus {
        if count < 2 {
            return STATUS_INVALID_PARAMETER;
        }
        match stops(v, p, count) {
            Ok(stops) => {
                self.colors = Arc::new(stops);
                STATUS_OK
            }
            Err(status) => status,
        }
    }

    pub(super) unsafe fn get_preset(
        &self,
        v: *mut u32,
        p: *mut f32,
        count: i32,
        path: bool,
    ) -> GpStatus {
        if path && count < 0 {
            return STATUS_OUT_OF_MEMORY;
        }
        if count < 2 || v.is_null() || p.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        if self.colors.is_empty() {
            return STATUS_GENERIC_ERROR;
        }
        if path && count != self.preset_count() {
            return STATUS_INVALID_PARAMETER;
        }
        write_stops(&self.colors, v, p, count, false)
    }

    pub(super) fn linear(&mut self, focus: f32, scale: f32) -> GpStatus {
        if !(0.0..=1.0).contains(&focus) || !scale.is_finite() {
            return STATUS_INVALID_PARAMETER;
        }
        let mut curve = Vec::with_capacity(3);
        if focus > 0.0 {
            curve.push((0.0, 0.0));
        }
        curve.push((focus, scale));
        if focus < 1.0 {
            curve.push((1.0, 0.0));
        }
        self.factors = Arc::new(curve);
        STATUS_OK
    }

    pub(super) fn sigma(&mut self, focus: f32, scale: f32) -> GpStatus {
        if !(0.0..=1.0).contains(&focus) || !(0.0..=1.0).contains(&scale) {
            return STATUS_INVALID_PARAMETER;
        }
        // Each side samples a normal CDF across +/- two standard deviations,
        // normalized so the peak and both end points are exact.
        let range = std::f64::consts::SQRT_2;
        let top = crate::ucrt::math::erf(range);
        let normal = |t: f32| {
            let value = crate::ucrt::math::erf(range * (2.0 * f64::from(t) - 1.0));
            (f64::from(scale) * (value + top) / (2.0 * top)) as f32
        };
        let mut curve = Vec::with_capacity(33);
        if focus > 0.0 {
            for i in 0..16 {
                let t = i as f32 / 16.0;
                curve.push((focus * t, normal(t)));
            }
        }
        curve.push((focus, scale));
        if focus < 1.0 {
            for i in 1..=16 {
                let t = i as f32 / 16.0;
                curve.push((focus + (1.0 - focus) * t, normal(1.0 - t)));
            }
        }
        self.factors = Arc::new(curve);
        STATUS_OK
    }

    pub(super) fn sample(&self, start: u32, end: u32, t: f32, gamma: bool) -> u32 {
        let mut t = t.clamp(0.0, 1.0);
        if self.factors.len() > 1 {
            let (a, b, u) = bracket(&self.factors, t);
            t = (a * (1.0 - u) + b * u).clamp(0.0, 1.0);
        }
        let (a, b, u) = if self.colors.is_empty() {
            (start, end, t)
        } else {
            bracket(&self.colors, t)
        };
        blend_colors(a, b, u, gamma)
    }
}

pub(super) fn blend_colors(start: u32, end: u32, t: f32, gamma: bool) -> u32 {
    let weight = (t.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (start >> 24) * (255 - weight);
    let b = (end >> 24) * weight;
    let sum = a + b;
    if sum < 255 {
        return 0;
    }
    let component = |shift: u32| {
        let x = (start >> shift) & 255;
        let y = (end >> shift) & 255;
        if !gamma {
            return (x * a + y * b) / sum;
        }
        let decode = |v: u32| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let v = (decode(x) * a as f32 + decode(y) * b as f32) / sum as f32;
        let encoded = if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (255.0 * encoded).round().clamp(0.0, 255.0) as u32
    };
    ((sum / 255) << 24) | (component(16) << 16) | (component(8) << 8) | component(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramps_preserve_unaligned_data_and_do_not_partially_update() {
        unsafe {
            let mut buf = [0u8; 41];
            let v = buf.as_mut_ptr().add(1).cast::<f32>();
            let p = v.add(4);
            let mut b = Blend::default();
            p.write_unaligned(99.0);
            assert_eq!(b.get(v, p, 1, true), STATUS_OK);
            assert_eq!(p.read_unaligned(), 99.0);
            assert_eq!(b.get(v, p, 1, false), STATUS_OK);
            assert_eq!(p.read_unaligned(), 1.0);
            for (i, (pos, value)) in [(0.0, 0.0), (0.25, 0.5), (1.0, 1.0)]
                .into_iter()
                .enumerate()
            {
                p.add(i).write_unaligned(pos);
                v.add(i).write_unaligned(value);
            }
            assert_eq!(b.set(v, p, 3), STATUS_OK);
            let old = b.clone();
            p.write_unaligned(0.2);
            assert_eq!(b.set(v, p, 3), STATUS_INVALID_PARAMETER);
            assert_eq!(b.get(v, p, 2, false), STATUS_INSUFFICIENT_BUFFER);
            assert_eq!(p.read_unaligned(), 0.2);
            assert_eq!(b.sample(0xff000000, 0xffffffff, 0.25, false), 0xff808080);
            assert_eq!(b.linear(0.5, 1.0), STATUS_OK);
            assert_eq!(old.count(), 3);
            assert_eq!(old.sample(0xff000000, 0xffffffff, 0.5, false), 0xffaaaaaa);
            assert_eq!(b.sample(0xff000000, 0xffffffff, 0.5, false), 0xffffffff);
        }
    }

    #[test]
    fn alpha_weighted_ramps_and_sigmoid() {
        let mut b = Blend::default();
        assert_eq!(b.sigma(0.5, 0.75), STATUS_OK);
        assert_eq!(b.count(), 33);
        assert_eq!(b.factors[8], (0.25, 0.375));
        assert_eq!(b.factors[16], (0.5, 0.75));
        assert_eq!(b.factors[24], (0.75, 0.375));
        assert_eq!(b.sigma(f32::NAN, 1.0), STATUS_INVALID_PARAMETER);
        assert_eq!(b.sigma(0.0, 1.0), STATUS_OK);
        assert_eq!(b.count(), 17);
        assert_eq!(blend_colors(0x00ff0000, 0xff00ff00, 0.5, false), 0x8000ff00);
        assert_eq!(blend_colors(0xff000000, 0xffffffff, 0.5, true), 0xffbcbcbc);
        assert_eq!(
            sample_argb_snapshot(&[0x00ff0000, 0xff00ff00], 2, 1, 1.0, 0.5, false, None),
            0x8000ff00
        );
    }
}
