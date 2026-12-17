//! Tolerant comparison helpers for the `PORT_SHADER_PROFILE=compat` verification
//! gate (ULP / normalized-code tolerances against a recorded MSC replay).
//!
//! `Profile::Strict` continues to gate on exact byte equality.

use super::Snapshot;

/// Per-format tolerance thresholds used by [`compare_compat`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompatTolerance {
    /// Maximum allowed finite ULP delta for FP16 channels (`R16*_FLOAT`).
    pub f16_ulp: u32,
    /// Maximum allowed finite ULP delta for `R11G11B10_FLOAT` channels.
    pub f11_f10_ulp: u32,
    /// Maximum allowed finite ULP delta for FP32 channels (`R32*_FLOAT`).
    pub f32_ulp: u32,
    /// Maximum allowed quantized integer-code delta for UNORM/SNORM channels.
    pub norm_codes: u32,
    /// Maximum allowed fraction of differing elements per resource (`0.0..=1.0`).
    pub max_diff_fraction: f64,
    /// When true, integer, typeless, compressed, and raw buffer resources must match byte-for-byte.
    pub exact_untyped: bool,
}

impl Default for CompatTolerance {
    fn default() -> Self {
        Self {
            f16_ulp: 5,
            f11_f10_ulp: 2,
            f32_ulp: 4,
            norm_codes: 1,
            max_diff_fraction: 0.01,
            exact_untyped: true,
        }
    }
}

impl CompatTolerance {
    /// Require exact byte-for-byte equality across every resource.
    pub const fn exact() -> Self {
        Self {
            f16_ulp: 0,
            f11_f10_ulp: 0,
            f32_ulp: 0,
            norm_codes: 0,
            max_diff_fraction: 0.0,
            exact_untyped: true,
        }
    }
}

/// Comparison summary for one captured resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceDiff {
    pub resource_index: usize,
    pub dxgi_format: u32,
    pub diff_bytes: usize,
    pub total_bytes: usize,
    pub diff_elements: usize,
    pub total_elements: usize,
    /// Maximum per-element ULP or quantized-code delta (`u32::MAX` on non-finite mismatch).
    pub max_ulp: u32,
    pub non_finite_mismatch: bool,
    pub passed: bool,
}

impl ResourceDiff {
    pub fn diff_fraction(&self) -> f64 {
        if self.total_elements == 0 {
            if self.total_bytes == 0 {
                0.0
            } else {
                self.diff_bytes as f64 / self.total_bytes as f64
            }
        } else {
            self.diff_elements as f64 / self.total_elements as f64
        }
    }
}

/// Aggregate comparison summary across all resources of a snapshot replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatReport {
    pub total_bytes: usize,
    pub diff_bytes: usize,
    pub total_elements: usize,
    pub diff_elements: usize,
    pub max_ulp: u32,
    pub non_finite_mismatch: bool,
    pub passed: bool,
    pub diffs: Vec<ResourceDiff>,
}

#[inline]
fn ord_f16(u: u16) -> i32 {
    let m = (u & 0x7fff) as i32;
    if u & 0x8000 != 0 { -m } else { m }
}

#[inline]
fn ord_f32(u: u32) -> i64 {
    let m = (u & 0x7fff_ffff) as i64;
    if u & 0x8000_0000 != 0 { -m } else { m }
}

/// Compare two flat byte buffers interpreted under `dxgi_format`.
pub fn compare_resource(
    resource_index: usize,
    dxgi_format: u32,
    expected: &[u8],
    actual: &[u8],
    tol: &CompatTolerance,
) -> ResourceDiff {
    let total_bytes = expected.len().max(actual.len());
    if expected.len() != actual.len() {
        return ResourceDiff {
            resource_index,
            dxgi_format,
            diff_bytes: total_bytes,
            total_bytes,
            diff_elements: total_bytes,
            total_elements: total_bytes,
            max_ulp: u32::MAX,
            non_finite_mismatch: false,
            passed: false,
        };
    }
    if expected == actual {
        return ResourceDiff {
            resource_index,
            dxgi_format,
            diff_bytes: 0,
            total_bytes,
            diff_elements: 0,
            total_elements: 0,
            max_ulp: 0,
            non_finite_mismatch: false,
            passed: true,
        };
    }

    let diff_bytes = expected.iter().zip(actual).filter(|(a, b)| a != b).count();
    let mut diff_elements = 0usize;
    let mut total_elements = 0usize;
    let mut max_ulp = 0u32;
    let mut non_finite_mismatch = false;

    let limit = match dxgi_format {
        // R16G16B16A16_FLOAT, R16G16_FLOAT, R16_FLOAT
        10 | 34 | 54 => {
            for (ac, bc) in expected.chunks_exact(2).zip(actual.chunks_exact(2)) {
                total_elements += 1;
                let au = u16::from_le_bytes([ac[0], ac[1]]);
                let bu = u16::from_le_bytes([bc[0], bc[1]]);
                if au == bu {
                    continue;
                }
                let a_fin = (au & 0x7fff) < 0x7c00;
                let b_fin = (bu & 0x7fff) < 0x7c00;
                if a_fin && b_fin {
                    let d = (ord_f16(au) - ord_f16(bu)).unsigned_abs();
                    if d > 0 {
                        diff_elements += 1;
                        max_ulp = max_ulp.max(d);
                    }
                } else {
                    diff_elements += 1;
                    non_finite_mismatch = true;
                    max_ulp = u32::MAX;
                }
            }
            Some(tol.f16_ulp)
        }
        // R11G11B10_FLOAT (unsigned 5-bit exponent: 0x1f is Inf/NaN)
        26 => {
            for (ac, bc) in expected.chunks_exact(4).zip(actual.chunks_exact(4)) {
                let au = u32::from_le_bytes([ac[0], ac[1], ac[2], ac[3]]);
                let bu = u32::from_le_bytes([bc[0], bc[1], bc[2], bc[3]]);
                for (sh, mask, exp_sh) in [(0u32, 0x7ffu32, 6u32), (11, 0x7ff, 6), (22, 0x3ff, 5)] {
                    total_elements += 1;
                    let x = (au >> sh) & mask;
                    let y = (bu >> sh) & mask;
                    if x == y {
                        continue;
                    }
                    diff_elements += 1;
                    if (x >> exp_sh) < 0x1f && (y >> exp_sh) < 0x1f {
                        max_ulp = max_ulp.max(x.abs_diff(y));
                    } else {
                        non_finite_mismatch = true;
                        max_ulp = u32::MAX;
                    }
                }
            }
            Some(tol.f11_f10_ulp)
        }
        // R10G10B10A2_UNORM
        24 => {
            for (ac, bc) in expected.chunks_exact(4).zip(actual.chunks_exact(4)) {
                let au = u32::from_le_bytes([ac[0], ac[1], ac[2], ac[3]]);
                let bu = u32::from_le_bytes([bc[0], bc[1], bc[2], bc[3]]);
                for (sh, mask) in [(0u32, 0x3ffu32), (10, 0x3ff), (20, 0x3ff), (30, 0x3)] {
                    total_elements += 1;
                    let x = (au >> sh) & mask;
                    let y = (bu >> sh) & mask;
                    if x != y {
                        diff_elements += 1;
                        max_ulp = max_ulp.max(x.abs_diff(y));
                    }
                }
            }
            Some(tol.norm_codes)
        }
        // R32G32B32A32_FLOAT, R32G32B32_FLOAT, R32G32_FLOAT, R32_FLOAT
        2 | 6 | 16 | 41 => {
            for (ac, bc) in expected.chunks_exact(4).zip(actual.chunks_exact(4)) {
                total_elements += 1;
                let au = u32::from_le_bytes([ac[0], ac[1], ac[2], ac[3]]);
                let bu = u32::from_le_bytes([bc[0], bc[1], bc[2], bc[3]]);
                if au == bu {
                    continue;
                }
                if f32::from_bits(au).is_finite() && f32::from_bits(bu).is_finite() {
                    let d = (ord_f32(au) - ord_f32(bu)).unsigned_abs().min(u32::MAX as u64) as u32;
                    if d > 0 {
                        diff_elements += 1;
                        max_ulp = max_ulp.max(d);
                    }
                } else {
                    diff_elements += 1;
                    non_finite_mismatch = true;
                    max_ulp = u32::MAX;
                }
            }
            Some(tol.f32_ulp)
        }
        // R8*_UNORM / UNORM_SRGB / B8G8R8A8_UNORM(_SRGB) / A8_UNORM
        28 | 29 | 49 | 61 | 65 | 87 | 91 => {
            for (&a, &b) in expected.iter().zip(actual) {
                total_elements += 1;
                if a != b {
                    diff_elements += 1;
                    max_ulp = max_ulp.max(u32::from(a.abs_diff(b)));
                }
            }
            Some(tol.norm_codes)
        }
        // R8*_SNORM
        31 | 51 | 63 => {
            for (&a, &b) in expected.iter().zip(actual) {
                total_elements += 1;
                if a != b {
                    diff_elements += 1;
                    max_ulp = max_ulp.max(u32::from((a as i8).abs_diff(b as i8)));
                }
            }
            Some(tol.norm_codes)
        }
        // R16*_UNORM
        11 | 35 | 56 => {
            for (ac, bc) in expected.chunks_exact(2).zip(actual.chunks_exact(2)) {
                total_elements += 1;
                let au = u16::from_le_bytes([ac[0], ac[1]]);
                let bu = u16::from_le_bytes([bc[0], bc[1]]);
                if au != bu {
                    diff_elements += 1;
                    max_ulp = max_ulp.max(u32::from(au.abs_diff(bu)));
                }
            }
            Some(tol.norm_codes)
        }
        // R16*_SNORM
        13 | 37 | 58 => {
            for (ac, bc) in expected.chunks_exact(2).zip(actual.chunks_exact(2)) {
                total_elements += 1;
                let au = i16::from_le_bytes([ac[0], ac[1]]);
                let bu = i16::from_le_bytes([bc[0], bc[1]]);
                if au != bu {
                    diff_elements += 1;
                    max_ulp = max_ulp.max(u32::from(au.abs_diff(bu)));
                }
            }
            Some(tol.norm_codes)
        }
        // Raw buffers, integer UAVs, typeless/compressed blocks: require exact match when exact_untyped.
        _ => {
            total_elements = total_bytes;
            diff_elements = diff_bytes;
            max_ulp = expected
                .iter()
                .zip(actual)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                .max()
                .unwrap_or(0);
            None
        }
    };

    let frac = if total_elements == 0 {
        0.0
    } else {
        diff_elements as f64 / total_elements as f64
    };
    let passed = match limit {
        Some(lim) => !non_finite_mismatch && max_ulp <= lim && frac <= tol.max_diff_fraction,
        None => !tol.exact_untyped && frac <= tol.max_diff_fraction,
    };
    ResourceDiff {
        resource_index,
        dxgi_format,
        diff_bytes,
        total_bytes,
        diff_elements,
        total_elements,
        max_ulp,
        non_finite_mismatch,
        passed,
    }
}

/// Compare two full resource snapshots produced by `TimedReplay::sample` or `execute`.
pub fn compare_compat(
    snapshot: &Snapshot,
    expected: &[Vec<u8>],
    actual: &[Vec<u8>],
    tol: &CompatTolerance,
) -> CompatReport {
    let mut report = CompatReport {
        total_bytes: 0,
        diff_bytes: 0,
        total_elements: 0,
        diff_elements: 0,
        max_ulp: 0,
        non_finite_mismatch: false,
        passed: expected.len() == actual.len(),
        diffs: Vec::new(),
    };
    for (idx, (rb, nb)) in expected.iter().zip(actual).enumerate() {
        let fmt = snapshot.resources.get(idx).map_or(0, |r| r.desc.Format);
        let d = compare_resource(idx, fmt, rb, nb, tol);
        report.total_bytes += d.total_bytes;
        report.diff_bytes += d.diff_bytes;
        report.total_elements += d.total_elements;
        report.diff_elements += d.diff_elements;
        report.max_ulp = report.max_ulp.max(d.max_ulp);
        report.non_finite_mismatch |= d.non_finite_mismatch;
        report.passed &= d.passed;
        if d.diff_bytes > 0 || !d.passed {
            report.diffs.push(d);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_f16_ulp_including_signed_zero_and_nan() {
        let tol = CompatTolerance { f16_ulp: 2, max_diff_fraction: 1.0, ..Default::default() };
        let a = [0x00u8, 0x3c, 0x00, 0x00]; // 1.0h, +0.0h
        let b = [0x02u8, 0x3c, 0x00, 0x80]; // 1.0h + 2 ULP, -0.0h
        let d = compare_resource(0, 10, &a, &b, &tol);
        assert!(d.passed);
        assert_eq!(d.max_ulp, 2);
        assert_eq!(d.diff_elements, 1);

        let c = [0x03u8, 0x3c, 0x00, 0x00]; // +3 ULP
        assert!(!compare_resource(0, 10, &a, &c, &tol).passed);

        let nan = [0x01u8, 0x7e, 0x00, 0x00];
        let dn = compare_resource(0, 10, &a, &nan, &tol);
        assert!(!dn.passed && dn.non_finite_mismatch && dn.max_ulp == u32::MAX);
    }

    #[test]
    fn r11g11b10_r10g10b10a2_f32_and_norm_formats() {
        let tol = CompatTolerance { max_diff_fraction: 1.0, ..Default::default() };
        // R11G11B10_FLOAT: 1 ULP on R, 2 ULP on B.
        let a = (0x3c0u32) | (0x3c0 << 11) | (0x1e0 << 22);
        let b = (0x3c1u32) | (0x3c0 << 11) | (0x1e2 << 22);
        let d = compare_resource(0, 26, &a.to_le_bytes(), &b.to_le_bytes(), &tol);
        assert!(d.passed && d.max_ulp == 2);
        let inf = (0x7c0u32) | (0x3c0 << 11) | (0x1e0 << 22);
        assert!(compare_resource(0, 26, &a.to_le_bytes(), &inf.to_le_bytes(), &tol).non_finite_mismatch);

        // R10G10B10A2_UNORM: 1 code ok, 2 codes rejected.
        let u0 = 100u32 | (200 << 10) | (300 << 20) | (3 << 30);
        let u1 = 101u32 | (200 << 10) | (299 << 20) | (3 << 30);
        assert!(compare_resource(0, 24, &u0.to_le_bytes(), &u1.to_le_bytes(), &tol).passed);
        let u2 = 102u32 | (200 << 10) | (300 << 20) | (3 << 30);
        assert!(!compare_resource(0, 24, &u0.to_le_bytes(), &u2.to_le_bytes(), &tol).passed);

        // F32: 4 ULP ok, 5 rejected.
        let f0 = 1.0f32.to_bits();
        assert!(compare_resource(0, 41, &f0.to_le_bytes(), &(f0 + 4).to_le_bytes(), &tol).passed);
        assert!(!compare_resource(0, 41, &f0.to_le_bytes(), &(f0 + 5).to_le_bytes(), &tol).passed);

        // UNORM8 and SNORM8 (wrap across -128..127).
        assert!(compare_resource(0, 28, &[10, 20], &[11, 19], &tol).passed);
        assert!(!compare_resource(0, 28, &[10, 20], &[12, 20], &tol).passed);
        assert!(compare_resource(0, 31, &[(-1i8) as u8], &[0], &tol).passed);
        assert!(!compare_resource(0, 31, &[(-128i8) as u8], &[127], &tol).passed);

        // Raw/integer fallback obeys exact_untyped.
        assert!(!compare_resource(0, 0, &[1, 2, 3, 4], &[1, 2, 3, 5], &tol).passed);
        let loose = CompatTolerance { exact_untyped: false, max_diff_fraction: 0.5, ..tol };
        assert!(compare_resource(0, 0, &[1, 2, 3, 4], &[1, 2, 3, 5], &loose).passed);
    }

    #[test]
    fn fraction_limit_and_length_mismatch() {
        let tol = CompatTolerance::default();
        let a = vec![10u8; 200];
        let mut b = a.clone();
        b[0] = 11;
        b[1] = 11;
        assert!(compare_resource(0, 28, &a, &b, &tol).passed); // 1.0% <= 1.0%
        b[2] = 11;
        assert!(!compare_resource(0, 28, &a, &b, &tol).passed); // 1.5% > 1.0%
        assert!(!compare_resource(0, 28, &[0; 4], &[0; 8], &tol).passed);
        assert!(!compare_resource(0, 28, &[0; 4], &[1, 0, 0, 0], &CompatTolerance::exact()).passed);
    }
}
