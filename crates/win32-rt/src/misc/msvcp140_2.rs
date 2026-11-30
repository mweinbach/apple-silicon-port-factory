// Ported from Wine 11.23 dlls/msvcp140_2/ (LGPL-2.1-or-later)
//! `msvcp140_2.dll`: MSVC C++17 mathematical special functions (`<cmath>`).
//!
//! Implements all 44 x64 `__std_smf_*` double and float exports using pure-Rust
//! numerical algorithms (Carlson symmetric forms for elliptic integrals,
//! Steed/Temme method for cylindrical Bessel/Neumann functions, Borwein
//! alternating series + reflection formula for Riemann zeta, series + Lentz
//! continued fraction for exponential integral, and numerically stable
//! recurrences for Laguerre, Legendre, Hermite, and spherical harmonics).
//!
//! Every export is routed through `win64_bridge!` + `EXTRA_EXPORTS` so Win64
//! positional GPR/XMM argument and return marshaling is exact on ARM64.

use std::f64::consts::{FRAC_PI_2, PI};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Core special-math numerical routines (f64)
// ---------------------------------------------------------------------------

/// Euler-Mascheroni constant γ.
const EULER_GAMMA: f64 = 0.577_215_664_901_532_860_6;

/// Lanczos approximation for `ln(|Gamma(x)|)` and `sign(Gamma(x))`.
fn lgamma_sign(x: f64) -> (f64, f64) {
    // Lanczos g = 7, n = 9 coefficients (Paul Godfrey, full IEEE-754 f64 accuracy).
    const G: f64 = 7.0;
    const COEFFS: [f64; 9] = [
        0.999_999_999_999_809_93,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    if x.is_nan() {
        return (f64::NAN, 1.0);
    }
    if x <= 0.0 && x == x.floor() {
        return (f64::INFINITY, 1.0);
    }
    if x < 0.5 {
        // Reflection: Gamma(x) * Gamma(1 - x) = pi / sin(pi * x)
        let s = (PI * x).sin();
        let (lg1, _) = lgamma_sign(1.0 - x);
        let sign = if s < 0.0 { -1.0 } else { 1.0 };
        return ((PI / s.abs()).ln() - lg1, sign);
    }
    let z = x - 1.0;
    let mut sum = COEFFS[0];
    for (i, &c) in COEFFS.iter().enumerate().skip(1) {
        sum += c / (z + i as f64);
    }
    let t = z + G + 0.5;
    let half_ln_2pi = 0.5 * (2.0 * PI).ln();
    let lg = half_ln_2pi + (z + 0.5) * t.ln() - t + sum.ln();
    (lg, 1.0)
}

fn tgamma_f64(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 {
        return if x.is_sign_negative() { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    if x < 0.0 && x == x.floor() {
        return f64::NAN;
    }
    let (lg, sign) = lgamma_sign(x);
    sign * lg.exp()
}

fn smf_hypot3(x: f64, y: f64, z: f64) -> f64 {
    if x.is_infinite() || y.is_infinite() || z.is_infinite() {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() || z.is_nan() {
        return f64::NAN;
    }
    let ax = x.abs();
    let ay = y.abs();
    let az = z.abs();
    let m = ax.max(ay).max(az);
    if m == 0.0 {
        return 0.0;
    }
    let sx = ax / m;
    let sy = ay / m;
    let sz = az / m;
    m * (sx * sx + sy * sy + sz * sz).sqrt()
}

fn smf_assoc_laguerre(n: u32, m: u32, x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if n == 0 {
        return 1.0;
    }
    let mf = m as f64;
    let mut l_prev = 1.0;
    let mut l_curr = 1.0 + mf - x;
    if n == 1 {
        return l_curr;
    }
    for k in 1..n {
        let kf = k as f64;
        let l_next = ((2.0 * kf + 1.0 + mf - x) * l_curr - (kf + mf) * l_prev) / (kf + 1.0);
        l_prev = l_curr;
        l_curr = l_next;
    }
    l_curr
}

fn smf_laguerre(n: u32, x: f64) -> f64 {
    smf_assoc_laguerre(n, 0, x)
}

fn smf_legendre(l: u32, x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if l == 0 {
        return 1.0;
    }
    if l == 1 {
        return x;
    }
    let mut p_prev = 1.0;
    let mut p_curr = x;
    for k in 1..l {
        let kf = k as f64;
        let p_next = ((2.0 * kf + 1.0) * x * p_curr - kf * p_prev) / (kf + 1.0);
        p_prev = p_curr;
        p_curr = p_next;
    }
    p_curr
}

/// Associated Legendre polynomial $P_l^m(x)$ per C++17 (no Condon-Shortley $(-1)^m$ phase).
fn smf_assoc_legendre(l: u32, m: u32, x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return f64::NAN;
    }
    if m > l {
        return 0.0;
    }
    if m == 0 {
        return smf_legendre(l, x);
    }
    let s = (1.0 - x * x).max(0.0).sqrt();
    let mut p_mm = 1.0;
    for k in 1..=m {
        p_mm *= (2 * k - 1) as f64 * s;
    }
    if l == m {
        return p_mm;
    }
    let mut p_prev = p_mm;
    let mut p_curr = x * (2 * m + 1) as f64 * p_mm;
    if l == m + 1 {
        return p_curr;
    }
    let mf = m as f64;
    for k in (m + 1)..l {
        let kf = k as f64;
        let p_next = ((2.0 * kf + 1.0) * x * p_curr - (kf + mf) * p_prev) / (kf + 1.0 - mf);
        p_prev = p_curr;
        p_curr = p_next;
    }
    p_curr
}

/// Spherical associated Legendre function $Y_l^m(\theta, 0)$ per C++17 (includes $(-1)^m$).
fn smf_sph_legendre(l: u32, m: u32, theta: f64) -> f64 {
    if theta.is_nan() {
        return f64::NAN;
    }
    if m > l {
        return 0.0;
    }
    let x = theta.cos();
    let s = theta.sin().abs();
    let mut y_mm = (1.0 / (4.0 * PI)).sqrt();
    if m > 0 {
        let mut prod = 1.0;
        for k in 1..=m {
            let kf = k as f64;
            prod *= (2.0 * kf - 1.0) / (2.0 * kf);
        }
        y_mm = ((2 * m + 1) as f64 * prod / (4.0 * PI)).sqrt() * s.powi(m as i32);
        if (m & 1) != 0 {
            y_mm = -y_mm;
        }
    }
    if l == m {
        return y_mm;
    }
    let mut y_prev = y_mm;
    let mut y_curr = x * ((2 * m + 3) as f64).sqrt() * y_mm;
    if l == m + 1 {
        return y_curr;
    }
    let mf = m as f64;
    for k in (m + 1)..l {
        let kf = k as f64;
        let a = ((2.0 * kf + 3.0) / ((kf + 1.0) * (kf + 1.0) - mf * mf)).sqrt();
        let b = (2.0 * kf + 1.0).sqrt();
        let c = ((kf * kf - mf * mf) / (2.0 * kf - 1.0)).sqrt();
        let y_next = a * (b * x * y_curr - c * y_prev);
        y_prev = y_curr;
        y_curr = y_next;
    }
    y_curr
}

fn smf_hermite(n: u32, x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if n == 0 {
        return 1.0;
    }
    let mut h_prev = 1.0;
    let mut h_curr = 2.0 * x;
    if n == 1 {
        return h_curr;
    }
    for k in 1..n {
        let h_next = 2.0 * x * h_curr - 2.0 * (k as f64) * h_prev;
        h_prev = h_curr;
        h_curr = h_next;
    }
    h_curr
}

fn smf_beta(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x > 0.0 && y > 0.0 {
        let (lx, _) = lgamma_sign(x);
        let (ly, _) = lgamma_sign(y);
        let (lxy, _) = lgamma_sign(x + y);
        return (lx + ly - lxy).exp();
    }
    let x_neg_int = x <= 0.0 && x == x.floor();
    let y_neg_int = y <= 0.0 && y == y.floor();
    let xy_neg_int = (x + y) <= 0.0 && (x + y) == (x + y).floor();
    if x_neg_int && y_neg_int {
        return f64::NAN;
    }
    if (x_neg_int || y_neg_int) && !xy_neg_int {
        return f64::INFINITY;
    }
    if !(x_neg_int || y_neg_int) && xy_neg_int {
        return 0.0;
    }
    let (lx, sx) = lgamma_sign(x);
    let (ly, sy) = lgamma_sign(y);
    let (lxy, sxy) = lgamma_sign(x + y);
    (sx * sy / sxy) * (lx + ly - lxy).exp()
}

// ---------------------------------------------------------------------------
// Carlson symmetric elliptic integrals R_F, R_C, R_D, R_J
// ---------------------------------------------------------------------------

fn carlson_rf(mut x: f64, mut y: f64, mut z: f64) -> f64 {
    for _ in 0..64 {
        let sx = x.sqrt();
        let sy = y.sqrt();
        let sz = z.sqrt();
        let lam = sx * (sy + sz) + sy * sz;
        x = 0.25 * (x + lam);
        y = 0.25 * (y + lam);
        z = 0.25 * (z + lam);
        let avg = (x + y + z) / 3.0;
        let dx = (avg - x) / avg;
        let dy = (avg - y) / avg;
        let dz = (avg - z) / avg;
        if dx.abs().max(dy.abs()).max(dz.abs()) < 1e-4 {
            let e2 = dx * dy - dz * dz;
            let e3 = dx * dy * dz;
            return (1.0 - e2 / 10.0 + e3 / 14.0 + e2 * e2 / 24.0 - 3.0 * e2 * e3 / 44.0) / avg.sqrt();
        }
    }
    let avg = (x + y + z) / 3.0;
    1.0 / avg.sqrt()
}

fn carlson_rc(mut x: f64, mut y: f64) -> f64 {
    let (w, mut y_pos) = if y < 0.0 {
        let old_x = x;
        let old_y = y;
        x = old_x - old_y;
        y = -old_y;
        ((old_x / x).sqrt(), y)
    } else {
        (1.0, y)
    };
    for _ in 0..64 {
        let lam = 2.0 * x.sqrt() * y_pos.sqrt() + y_pos;
        x = 0.25 * (x + lam);
        y_pos = 0.25 * (y_pos + lam);
        let avg = (x + 2.0 * y_pos) / 3.0;
        let s = (y_pos - avg) / avg;
        if s.abs() < 1e-4 {
            let poly = 1.0 + s * s * (0.3 + s * (1.0 / 7.0 + s * (0.375 + s * (9.0 / 22.0))));
            return w * poly / avg.sqrt();
        }
    }
    w / ((x + 2.0 * y_pos) / 3.0).sqrt()
}

fn carlson_rd(mut x: f64, mut y: f64, mut z: f64) -> f64 {
    let mut sum = 0.0;
    let mut fac = 1.0;
    for _ in 0..64 {
        let sx = x.sqrt();
        let sy = y.sqrt();
        let sz = z.sqrt();
        let lam = sx * (sy + sz) + sy * sz;
        sum += fac / (sz * (z + lam));
        fac *= 0.25;
        x = 0.25 * (x + lam);
        y = 0.25 * (y + lam);
        z = 0.25 * (z + lam);
        let avg = 0.2 * (x + y + 3.0 * z);
        let dx = (avg - x) / avg;
        let dy = (avg - y) / avg;
        let dz = (avg - z) / avg;
        if dx.abs().max(dy.abs()).max(dz.abs()) < 1e-4 {
            let ea = dx * dy;
            let eb = dz * dz;
            let ec = ea - eb;
            let ed = ea - 6.0 * eb;
            let ee = ed + ec + ec;
            let poly = 1.0
                + ed * (-3.0 / 14.0 + (9.0 / 88.0) * ed - (4.5 / 26.0) * dz * ee)
                + dz * (ec / 6.0 + dz * (-(9.0 / 22.0) * ee + (3.0 / 26.0) * dz * ea));
            return 3.0 * sum + fac * poly / (avg * avg.sqrt());
        }
    }
    let avg = 0.2 * (x + y + 3.0 * z);
    3.0 * sum + fac / (avg * avg.sqrt())
}

fn carlson_rj(x: f64, y: f64, z: f64, p: f64) -> f64 {
    if p == 0.0 {
        return f64::INFINITY;
    }
    if p < 0.0 {
        // Cauchy principal value transformation (Carlson 1995 eq. 32).
        // Sort x <= y <= z so y is the middle argument.
        let mut a = [x, y, z];
        if a[0] > a[1] {
            a.swap(0, 1);
        }
        if a[1] > a[2] {
            a.swap(1, 2);
        }
        if a[0] > a[1] {
            a.swap(0, 1);
        }
        let (x0, y0, z0) = (a[0], a[1], a[2]);
        let q = -p;
        let p_pos = ((z0 - y0) * (y0 - x0)) / (y0 + q) + y0;
        let num = (p_pos - y0) * carlson_rj(x0, y0, z0, p_pos)
            - 3.0 * carlson_rf(x0, y0, z0)
            + 3.0 * ((x0 * y0 * z0) / (x0 * z0 + p_pos * q)).sqrt()
                * carlson_rc(x0 * z0 + p_pos * q, p_pos * q);
        return num / (y0 + q);
    }
    let mut xt = x;
    let mut yt = y;
    let mut zt = z;
    let mut pt = p;
    let mut sum = 0.0;
    let mut fac = 1.0;
    for _ in 0..64 {
        let sx = xt.sqrt();
        let sy = yt.sqrt();
        let sz = zt.sqrt();
        let lam = sx * (sy + sz) + sy * sz;
        let alpha = (pt * (sx + sy + sz) + sx * sy * sz).powi(2);
        let beta = pt * (pt + lam).powi(2);
        sum += fac * carlson_rc(alpha, beta);
        fac *= 0.25;
        xt = 0.25 * (xt + lam);
        yt = 0.25 * (yt + lam);
        zt = 0.25 * (zt + lam);
        pt = 0.25 * (pt + lam);
        let avg = 0.2 * (xt + yt + zt + 2.0 * pt);
        let dx = (avg - xt) / avg;
        let dy = (avg - yt) / avg;
        let dz = (avg - zt) / avg;
        let dp = (avg - pt) / avg;
        if dx.abs().max(dy.abs()).max(dz.abs()).max(dp.abs()) < 1e-4 {
            let ea = dx * (dy + dz) + dy * dz;
            let eb = dx * dy * dz;
            let ec = dp * dp;
            let ed = ea - 3.0 * ec;
            let ee = eb + 2.0 * dp * (ea - ec);
            let poly = 1.0
                + ed * (-3.0 / 14.0 + (9.0 / 88.0) * ed - (9.0 / 52.0) * ee)
                + eb * (1.0 / 6.0 + dp * (-(9.0 / 22.0) + (3.0 / 26.0) * dp))
                - dp * ea * (3.0 / 11.0 - (3.0 / 26.0) * dp)
                + (3.0 / 22.0) * dp * ec;
            return 3.0 * sum + fac * poly / (avg * avg.sqrt());
        }
    }
    let avg = 0.2 * (xt + yt + zt + 2.0 * pt);
    3.0 * sum + fac / (avg * avg.sqrt())
}

fn smf_comp_ellint_1(k: f64) -> f64 {
    if k.is_nan() || k.abs() > 1.0 {
        return f64::NAN;
    }
    if k.abs() == 1.0 {
        return f64::INFINITY;
    }
    carlson_rf(0.0, (1.0 - k) * (1.0 + k), 1.0)
}

fn smf_comp_ellint_2(k: f64) -> f64 {
    if k.is_nan() || k.abs() > 1.0 {
        return f64::NAN;
    }
    if k.abs() == 1.0 {
        return 1.0;
    }
    let kp2 = (1.0 - k) * (1.0 + k);
    carlson_rf(0.0, kp2, 1.0) - (k * k / 3.0) * carlson_rd(0.0, kp2, 1.0)
}

fn smf_comp_ellint_3(k: f64, nu: f64) -> f64 {
    if k.is_nan() || nu.is_nan() || k.abs() > 1.0 {
        return f64::NAN;
    }
    if k.abs() == 1.0 || nu == 1.0 {
        return f64::INFINITY;
    }
    let kp2 = (1.0 - k) * (1.0 + k);
    carlson_rf(0.0, kp2, 1.0) + (nu / 3.0) * carlson_rj(0.0, kp2, 1.0, 1.0 - nu)
}

fn reduce_ellint_phi(phi: f64) -> (f64, f64) {
    let n = (phi / PI).round();
    let psi = phi - n * PI;
    (n, psi)
}

fn smf_ellint_1(k: f64, phi: f64) -> f64 {
    if k.is_nan() || phi.is_nan() || k.abs() > 1.0 {
        return f64::NAN;
    }
    if phi == 0.0 {
        return phi;
    }
    let (n, psi) = reduce_ellint_phi(phi);
    let s = psi.sin();
    let c = psi.cos();
    let c2 = c * c;
    let d = 1.0 - k * k * s * s;
    let base = if d <= 0.0 {
        if s >= 0.0 { f64::INFINITY } else { f64::NEG_INFINITY }
    } else {
        s * carlson_rf(c2, d, 1.0)
    };
    if n == 0.0 { base } else { 2.0 * n * smf_comp_ellint_1(k) + base }
}

fn smf_ellint_2(k: f64, phi: f64) -> f64 {
    if k.is_nan() || phi.is_nan() || k.abs() > 1.0 {
        return f64::NAN;
    }
    if phi == 0.0 {
        return phi;
    }
    let (n, psi) = reduce_ellint_phi(phi);
    let s = psi.sin();
    let c = psi.cos();
    let c2 = c * c;
    let k2s2 = k * k * s * s;
    let d = (1.0 - k2s2).max(0.0);
    let base = if k.abs() == 1.0 {
        s
    } else {
        s * carlson_rf(c2, d, 1.0) - (k * k * s * s * s / 3.0) * carlson_rd(c2, d, 1.0)
    };
    if n == 0.0 { base } else { 2.0 * n * smf_comp_ellint_2(k) + base }
}

fn smf_ellint_3(k: f64, nu: f64, phi: f64) -> f64 {
    if k.is_nan() || nu.is_nan() || phi.is_nan() || k.abs() > 1.0 {
        return f64::NAN;
    }
    if phi == 0.0 {
        return phi;
    }
    let (n, psi) = reduce_ellint_phi(phi);
    let s = psi.sin();
    let c = psi.cos();
    let c2 = c * c;
    let d = 1.0 - k * k * s * s;
    let p = 1.0 - nu * s * s;
    let base = if d <= 0.0 || p == 0.0 {
        if s >= 0.0 { f64::INFINITY } else { f64::NEG_INFINITY }
    } else {
        s * carlson_rf(c2, d, 1.0) + (nu * s * s * s / 3.0) * carlson_rj(c2, d, 1.0, p)
    };
    if n == 0.0 { base } else { 2.0 * n * smf_comp_ellint_3(k, nu) + base }
}

// ---------------------------------------------------------------------------
// Exponential integral Ei(x)
// ---------------------------------------------------------------------------

fn smf_expint(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x == f64::INFINITY {
        return f64::INFINITY;
    }
    if x == f64::NEG_INFINITY {
        return 0.0;
    }
    if x > 0.0 {
        if x <= 40.0 {
            let mut sum = 0.0;
            let mut term = 1.0;
            for k in 1..=200 {
                term *= x / (k as f64);
                let add = term / (k as f64);
                sum += add;
                if add.abs() <= sum.abs() * 1e-16 {
                    break;
                }
            }
            return EULER_GAMMA + x.ln() + sum;
        }
        // Asymptotic series for large positive x: exp(x)/x * sum k! / x^k
        let mut sum = 1.0;
        let mut term = 1.0;
        for k in 1..=100 {
            let next = term * (k as f64) / x;
            if next > term {
                break;
            }
            term = next;
            sum += term;
            if term < 1e-16 {
                break;
            }
        }
        return (x.exp() / x) * sum;
    }
    // x < 0: Ei(x) = -E1(-x)
    let t = -x;
    if t <= 1.0 {
        let mut sum = 0.0;
        let mut term = 1.0;
        for k in 1..=100 {
            term *= -t / (k as f64);
            let add = term / (k as f64);
            sum += add;
            if add.abs() <= 1e-16 {
                break;
            }
        }
        return EULER_GAMMA + t.ln() + sum;
    }
    // Lentz continued fraction for E1(t) = exp(-t) / (t + 1/(1 + 1/(t + 2/(1 + ...))))
    let tiny = 1e-300;
    let mut b = t + 1.0;
    let mut c = 1.0 / tiny;
    let mut d = 1.0 / b;
    let mut h = d;
    for i in 1..=200 {
        let fi = i as f64;
        let a = -fi * fi;
        b += 2.0;
        d = a * d + b;
        if d.abs() < tiny {
            d = tiny;
        }
        c = b + a / c;
        if c.abs() < tiny {
            c = tiny;
        }
        d = 1.0 / d;
        let del = d * c;
        h *= del;
        if (del - 1.0).abs() < 1e-15 {
            break;
        }
    }
    -(-t).exp() * h
}

// ---------------------------------------------------------------------------
// Riemann zeta function ζ(x)
// ---------------------------------------------------------------------------

/// Borwein's alternating series for the Dirichlet eta function η(s),
/// valid for all real s > -1 with full f64 precision (N = 24).
fn dirichlet_eta_borwein(s: f64) -> f64 {
    const N: usize = 24;
    let mut d = [0.0f64; N + 1];
    // d_k = N * sum_{i=0}^k ((N+i-1)! * 4^i) / ((N-i)! * (2i)!)
    let mut acc = 0.0;
    let mut term = 1.0 / (N as f64); // i = 0: (N-1)! / N! = 1/N
    for (k, slot) in d.iter_mut().enumerate() {
        acc += term;
        *slot = (N as f64) * acc;
        let kf = k as f64;
        let nf = N as f64;
        term *= 4.0 * (nf + kf) * (nf - kf) / ((2.0 * kf + 1.0) * (2.0 * kf + 2.0));
    }
    let dn = d[N];
    let mut sum = 0.0;
    for k in 0..N {
        let sign = if (k & 1) == 0 { 1.0 } else { -1.0 };
        sum += sign * (d[k] - dn) / ((k + 1) as f64).powf(s);
    }
    -sum / dn
}

fn smf_riemann_zeta(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x == f64::INFINITY {
        return 1.0;
    }
    if x == f64::NEG_INFINITY {
        return f64::NAN;
    }
    if x == 1.0 {
        return f64::INFINITY;
    }
    if x == 0.0 {
        return -0.5;
    }
    if x > 55.0 {
        return 1.0 + 2.0f64.powf(-x) + 3.0f64.powf(-x);
    }
    if x >= 0.5 {
        let eta = dirichlet_eta_borwein(x);
        return eta / (1.0 - 2.0f64.powf(1.0 - x));
    }
    // Negative even integers are trivial zeros.
    if x < 0.0 && x == x.floor() && ((x as i64) & 1) == 0 {
        return 0.0;
    }
    // Reflection formula: zeta(x) = 2^x * pi^(x-1) * sin(pi*x/2) * Gamma(1-x) * zeta(1-x)
    let sin_term = (FRAC_PI_2 * x).sin();
    let z_ref = smf_riemann_zeta(1.0 - x);
    let (lg, sign) = lgamma_sign(1.0 - x);
    let log_mag = x * std::f64::consts::LN_2 + (x - 1.0) * PI.ln() + lg;
    sign * sin_term * z_ref * log_mag.exp()
}

// ---------------------------------------------------------------------------
// Cylindrical Bessel functions J_ν, Y_ν, I_ν, K_ν (Steed / Temme method)
// ---------------------------------------------------------------------------

/// Compute `(J_nu(x), Y_nu(x), J'_nu(x), Y'_nu(x))` for `nu >= 0`, `x > 0`.
fn bessjy_pos(nu: f64, x: f64) -> (f64, f64, f64, f64) {
    const EPS: f64 = 1e-16;
    const FPMIN: f64 = 1e-300;
    const MAXIT: usize = 10_000;
    const XMIN: f64 = 2.0;
    const MAX_RECURRENCE_STEPS: i64 = 1_000_000;

    if !nu.is_finite() || !x.is_finite() || nu < 0.0 || x <= 0.0 {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let nl_f = if x < XMIN {
        (nu + 0.5).floor()
    } else {
        (nu - x + 1.5).floor().max(0.0)
    };
    if nl_f > MAX_RECURRENCE_STEPS as f64 {
        // Huge order with x << nu: J_nu(x) underflows to 0, Y_nu(x) overflows to -inf.
        if x < nu {
            return (0.0, f64::NEG_INFINITY, 0.0, f64::INFINITY);
        }
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let nl = nl_f as i64;
    let xmu = nu - nl as f64;
    let xmu2 = xmu * xmu;
    let xi = 1.0 / x;
    let xi2 = 2.0 * xi;
    let w = xi2 / PI;
    let mut isign: f64 = 1.0;

    let mut h = nu * xi;
    if h < FPMIN {
        h = FPMIN;
    }
    let mut b = xi2 * nu;
    let mut d = 0.0;
    let mut c = h;
    for _ in 1..=MAXIT {
        b += xi2;
        d = b - d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = b - 1.0 / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let del = c * d;
        h *= del;
        if d < 0.0 {
            isign = -isign;
        }
        if (del - 1.0).abs() < EPS {
            break;
        }
    }

    let mut rjl = isign * FPMIN;
    let mut rjpl = h * rjl;
    let rjl1 = rjl;
    let rjp1 = rjpl;
    let mut fact = nu * xi;
    for _ in (1..=nl).rev() {
        let rjtemp = fact * rjl + rjpl;
        fact -= xi;
        rjpl = fact * rjtemp - rjl;
        rjl = rjtemp;
    }
    if rjl == 0.0 {
        rjl = EPS;
    }
    let f = rjpl / rjl;

    let (rjmu, rymu, rymup, rjpl_final) = if x < XMIN {
        let x2 = 0.5 * x;
        let pimu = PI * xmu;
        let fact_s = if pimu.abs() < EPS { 1.0 } else { pimu / pimu.sin() };
        let d_ln = -x2.ln();
        let e = xmu * d_ln;
        let fact2 = if e.abs() < EPS { 1.0 } else { e.sinh() / e };
        let (gam1, gam2, gampl, gammi) = beschb(xmu);
        let ff = (2.0 / PI) * fact_s * (gam1 * e.cosh() + gam2 * fact2 * d_ln);
        let e_exp = e.exp();
        let mut p = e_exp / (gampl * PI);
        let mut q = 1.0 / (e_exp * PI * gammi);
        let pimu2 = 0.5 * pimu;
        let fact3 = if pimu2.abs() < EPS { 1.0 } else { pimu2.sin() / pimu2 };
        let r = PI * pimu2 * fact3 * fact3;
        let mut c_s = 1.0;
        let d_s = -x2 * x2;
        let mut sum = ff + r * q;
        let mut sum1 = p;
        // Temme series for Y_xmu(x) and Y_{xmu+1}(x).
        let mut ff_t = ff;
        for i in 1..=MAXIT {
            let fi = i as f64;
            ff_t = (fi * ff_t + p + q) / (fi * fi - xmu2);
            c_s *= d_s / fi;
            p /= fi - xmu;
            q /= fi + xmu;
            let del = c_s * (ff_t + r * q);
            sum += del;
            let del1 = c_s * p - fi * del;
            sum1 += del1;
            if del.abs() < (1.0 + sum.abs()) * EPS {
                break;
            }
        }
        let rymu = -sum;
        let ry1 = -sum1 * xi2;
        let rymup = xmu * xi * rymu - ry1;
        let rjmu = w / (rymup - f * rymu);
        (rjmu, rymu, rymup, rjpl)
    } else {
        // Steed's CF2 for moderate/large x >= 2.
        let mut a = 0.25 - xmu2;
        let mut pq_re = -0.5 * xi;
        let mut pq_im = 1.0;
        let br = 2.0 * x;
        let mut bi = 2.0;
        let fact_cf = a * xi / (pq_re * pq_re + pq_im * pq_im);
        let mut cr = br + pq_im * fact_cf;
        let mut ci = bi + pq_re * fact_cf;
        let mut den = br * br + bi * bi;
        let mut dr = br / den;
        let mut di = -bi / den;
        let mut dlr = cr * dr - ci * di;
        let mut dli = cr * di + ci * dr;
        let temp0 = pq_re * dlr - pq_im * dli;
        pq_im = pq_re * dli + pq_im * dlr;
        pq_re = temp0;
        for i in 2..=MAXIT {
            a += 2.0 * (i as f64 - 1.0);
            bi += 2.0;
            dr = a * dr + br;
            di = a * di + bi;
            if dr.abs() + di.abs() < FPMIN {
                dr = FPMIN;
            }
            let cden = cr * cr + ci * ci;
            cr = br + a * cr / cden;
            ci = bi - a * ci / cden;
            if cr.abs() + ci.abs() < FPMIN {
                cr = FPMIN;
            }
            den = dr * dr + di * di;
            dr /= den;
            di = -di / den;
            dlr = cr * dr - ci * di;
            dli = cr * di + ci * dr;
            let temp = pq_re * dlr - pq_im * dli;
            pq_im = pq_re * dli + pq_im * dlr;
            pq_re = temp;
            if (dlr - 1.0).abs() + dli.abs() < EPS {
                break;
            }
        }
        let gam = (pq_re - f) / pq_im;
        let mut rjmu = (w / ((pq_re - f) * gam + pq_im)).sqrt();
        rjmu = rjmu.copysign(rjl);
        let rymu = rjmu * gam;
        let rymup = rymu * (pq_re + pq_im / gam);
        (rjmu, rymu, rymup, rjpl)
    };

    let scale = rjmu / rjl;
    let rj = rjl1 * scale;
    let rjp = rjp1 * scale;
    let mut ry_prev = rymu;
    let mut ry_curr = xmu * xi * rymu - rymup;
    for i in 1..=nl {
        let ry_temp = (xmu + i as f64) * xi2 * ry_curr - ry_prev;
        ry_prev = ry_curr;
        ry_curr = ry_temp;
    }
    let ry = ry_prev;
    let ryp = nu * xi * ry - ry_curr;
    let _ = rjpl_final;
    (rj, ry, rjp, ryp)
}

/// Evaluate Chebyshev-free exact `gam1, gam2, gampl, gammi` for `|x| <= 0.5`:
/// - `gampl = 1 / Gamma(1 + x)`
/// - `gammi = 1 / Gamma(1 - x)`
/// - `gam1 = (gammi - gampl) / (2 * x)`
/// - `gam2 = (gammi + gampl) / 2`
fn beschb(x: f64) -> (f64, f64, f64, f64) {
    let gampl = 1.0 / tgamma_f64(1.0 + x);
    let gammi = 1.0 / tgamma_f64(1.0 - x);
    let gam2 = 0.5 * (gammi + gampl);
    let gam1 = if x.abs() < 1e-8 {
        // Limit as x -> 0 of (1/Gamma(1-x) - 1/Gamma(1+x))/(2x) = -gamma_E + ...
        // Using central series: 1/Gamma(1+x) = 1 + gamma*x + (gamma^2 - pi^2/6)/2 * x^2 + ...
        // so (1/Gamma(1-x) - 1/Gamma(1+x))/(2x) = -gamma - c3*x^2
        -EULER_GAMMA
    } else {
        0.5 * (gammi - gampl) / x
    };
    (gam1, gam2, gampl, gammi)
}

/// Compute `(I_nu(x), K_nu(x), I'_nu(x), K'_nu(x))` for `nu >= 0`, `x > 0`.
fn bessik_pos(nu: f64, x: f64) -> (f64, f64, f64, f64) {
    const EPS: f64 = 1e-16;
    const FPMIN: f64 = 1e-300;
    const MAXIT: usize = 10_000;
    const XMIN: f64 = 2.0;
    const MAX_RECURRENCE_STEPS: i64 = 1_000_000;

    if !nu.is_finite() || !x.is_finite() || nu < 0.0 || x <= 0.0 {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let nl_f = (nu + 0.5).floor();
    if nl_f > MAX_RECURRENCE_STEPS as f64 {
        // Huge order: I_nu(x) underflows to 0 for x < nu, K_nu(x) overflows to +inf.
        if x < nu {
            return (0.0, f64::INFINITY, 0.0, f64::NEG_INFINITY);
        }
        return (f64::INFINITY, 0.0, f64::INFINITY, 0.0);
    }
    let nl = nl_f as i64;
    let xmu = nu - nl as f64;
    let xmu2 = xmu * xmu;
    let xi = 1.0 / x;
    let xi2 = 2.0 * xi;
    let mut h = nu * xi;
    if h < FPMIN {
        h = FPMIN;
    }
    let mut b = xi2 * nu;
    let mut d = 0.0;
    let mut c = h;
    for _ in 1..=MAXIT {
        b += xi2;
        d = 1.0 / (b + d);
        c = b + 1.0 / c;
        let del = c * d;
        h *= del;
        if (del - 1.0).abs() < EPS {
            break;
        }
    }

    let mut ril = FPMIN;
    let mut ripl = h * ril;
    let ril1 = ril;
    let rip1 = ripl;
    let mut fact = nu * xi;
    for _ in (1..=nl).rev() {
        let ritemp = fact * ril + ripl;
        fact -= xi;
        ripl = fact * ritemp + ril;
        ril = ritemp;
    }
    let f = ripl / ril;

    let (rkmu, rk1) = if x < XMIN {
        let x2 = 0.5 * x;
        let pimu = PI * xmu;
        let fact_s = if pimu.abs() < EPS { 1.0 } else { pimu / pimu.sin() };
        let d_ln = -x2.ln();
        let e = xmu * d_ln;
        let fact2 = if e.abs() < EPS { 1.0 } else { e.sinh() / e };
        let (gam1, gam2, gampl, gammi) = beschb(xmu);
        let mut ff = fact_s * (gam1 * e.cosh() + gam2 * fact2 * d_ln);
        let mut sum = ff;
        let e_exp = e.exp();
        let mut p = 0.5 * e_exp / gampl;
        let mut q = 0.5 / (e_exp * gammi);
        let mut c_s = 1.0;
        let d_s = x2 * x2;
        let mut sum1 = p;
        for i in 1..=MAXIT {
            let fi = i as f64;
            ff = (fi * ff + p + q) / (fi * fi - xmu2);
            c_s *= d_s / fi;
            p /= fi - xmu;
            q /= fi + xmu;
            let del = c_s * ff;
            sum += del;
            let del1 = c_s * (p - fi * ff);
            sum1 += del1;
            if del.abs() < sum.abs() * EPS {
                break;
            }
        }
        (sum, sum1 * xi2)
    } else {
        let mut b_cf = 2.0 * (1.0 + x);
        let mut d_cf = 1.0 / b_cf;
        let mut delh = d_cf;
        let mut h_cf = delh;
        let mut q1 = 0.0;
        let mut q2 = 1.0;
        let a1 = 0.25 - xmu2;
        let mut c_cf = a1;
        let mut q_cf = c_cf;
        let mut a_cf = -a1;
        let mut s = 1.0 + q_cf * delh;
        for i in 2..=MAXIT {
            let fi = i as f64;
            a_cf -= 2.0 * (fi - 1.0);
            c_cf = -a_cf * c_cf / fi;
            let qnew = (q1 - b_cf * q2) / a_cf;
            q1 = q2;
            q2 = qnew;
            q_cf += c_cf * qnew;
            b_cf += 2.0;
            d_cf = 1.0 / (b_cf + a_cf * d_cf);
            delh = (b_cf * d_cf - 1.0) * delh;
            h_cf += delh;
            let dels = q_cf * delh;
            s += dels;
            if dels.abs() < s.abs() * EPS {
                break;
            }
        }
        h_cf = a1 * h_cf;
        let rkmu = (PI / (2.0 * x)).sqrt() * (-x).exp() / s;
        let rk1 = rkmu * (xmu + x + 0.5 - h_cf) * xi;
        (rkmu, rk1)
    };

    let rkmup = xmu * xi * rkmu - rk1;
    let rimu = xi / (f * rkmu - rkmup);
    let ri = (rimu * ril1) / ril;
    let rip = (rimu * rip1) / ril;
    let mut rk_prev = rkmu;
    let mut rk_curr = rk1;
    for i in 1..=nl {
        let rk_temp = (xmu + i as f64) * xi2 * rk_curr + rk_prev;
        rk_prev = rk_curr;
        rk_curr = rk_temp;
    }
    let rk = rk_prev;
    let rkp = nu * xi * rk - rk_curr;
    (ri, rk, rip, rkp)
}

fn smf_cyl_bessel_j(nu: f64, x: f64) -> f64 {
    if nu.is_nan() || nu.is_infinite() || x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return if nu == 0.0 {
            1.0
        } else if nu > 0.0 || (nu < 0.0 && nu == nu.floor()) {
            0.0
        } else {
            f64::INFINITY
        };
    }
    if x == f64::INFINITY {
        return 0.0;
    }
    if nu >= 0.0 {
        bessjy_pos(nu, x).0
    } else {
        let n = -nu;
        let (j, y, _, _) = bessjy_pos(n, x);
        if n == n.floor() {
            if ((n as i64) & 1) != 0 { -j } else { j }
        } else {
            (n * PI).cos() * j - (n * PI).sin() * y
        }
    }
}

fn smf_cyl_neumann(nu: f64, x: f64) -> f64 {
    if nu.is_nan() || nu.is_infinite() || x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x == f64::INFINITY {
        return 0.0;
    }
    if nu >= 0.0 {
        bessjy_pos(nu, x).1
    } else {
        let n = -nu;
        let (j, y, _, _) = bessjy_pos(n, x);
        if n == n.floor() {
            if ((n as i64) & 1) != 0 { -y } else { y }
        } else {
            (n * PI).sin() * j + (n * PI).cos() * y
        }
    }
}

fn smf_cyl_bessel_i(nu: f64, x: f64) -> f64 {
    if nu.is_nan() || nu.is_infinite() || x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return if nu == 0.0 {
            1.0
        } else if nu > 0.0 || (nu < 0.0 && nu == nu.floor()) {
            0.0
        } else {
            f64::INFINITY
        };
    }
    if x == f64::INFINITY {
        return f64::INFINITY;
    }
    if nu >= 0.0 {
        bessik_pos(nu, x).0
    } else {
        let n = -nu;
        let (i, k, _, _) = bessik_pos(n, x);
        if n == n.floor() { i } else { i + (2.0 / PI) * (n * PI).sin() * k }
    }
}

fn smf_cyl_bessel_k(nu: f64, x: f64) -> f64 {
    if nu.is_nan() || nu.is_infinite() || x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::INFINITY;
    }
    if x == f64::INFINITY {
        return 0.0;
    }
    bessik_pos(nu.abs(), x).1
}

fn smf_sph_bessel(n: u32, x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return if n == 0 { 1.0 } else { 0.0 };
    }
    if n == 0 {
        return x.sin() / x;
    }
    if n == 1 && x > 1e-3 {
        return (x.sin() / x - x.cos()) / x;
    }
    (FRAC_PI_2 / x).sqrt() * bessjy_pos(n as f64 + 0.5, x).0
}

fn smf_sph_neumann(n: u32, x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    let y0 = -x.cos() / x;
    if n == 0 {
        return y0;
    }
    let y1 = -(x.cos() / x + x.sin()) / x;
    if n == 1 {
        return y1;
    }
    let mut prev = y0;
    let mut curr = y1;
    for k in 1..n {
        let next = (2 * k + 1) as f64 / x * curr - prev;
        prev = curr;
        curr = next;
    }
    curr
}

// ---------------------------------------------------------------------------
// Win64 bridged implementations (all 44 x64 exports use win64_bridge!)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn smf_assoc_laguerre_impl(n: u32, m: u32, x: f64) -> f64 {
    smf_assoc_laguerre(n, m, x)
}
crate::win64_bridge!(fn smf_assoc_laguerre_impl(u32, u32, f64) -> f64);

unsafe extern "win64" fn smf_assoc_laguerref_impl(n: u32, m: u32, x: f32) -> f32 {
    smf_assoc_laguerre(n, m, x as f64) as f32
}
crate::win64_bridge!(fn smf_assoc_laguerref_impl(u32, u32, f32) -> f32);

unsafe extern "win64" fn smf_assoc_legendre_impl(l: u32, m: u32, x: f64) -> f64 {
    smf_assoc_legendre(l, m, x)
}
crate::win64_bridge!(fn smf_assoc_legendre_impl(u32, u32, f64) -> f64);

unsafe extern "win64" fn smf_assoc_legendref_impl(l: u32, m: u32, x: f32) -> f32 {
    smf_assoc_legendre(l, m, x as f64) as f32
}
crate::win64_bridge!(fn smf_assoc_legendref_impl(u32, u32, f32) -> f32);

unsafe extern "win64" fn smf_beta_impl(x: f64, y: f64) -> f64 {
    smf_beta(x, y)
}
crate::win64_bridge!(fn smf_beta_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_betaf_impl(x: f32, y: f32) -> f32 {
    smf_beta(x as f64, y as f64) as f32
}
crate::win64_bridge!(fn smf_betaf_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_comp_ellint_1_impl(k: f64) -> f64 {
    smf_comp_ellint_1(k)
}
crate::win64_bridge!(fn smf_comp_ellint_1_impl(f64) -> f64);

unsafe extern "win64" fn smf_comp_ellint_1f_impl(k: f32) -> f32 {
    smf_comp_ellint_1(k as f64) as f32
}
crate::win64_bridge!(fn smf_comp_ellint_1f_impl(f32) -> f32);

unsafe extern "win64" fn smf_comp_ellint_2_impl(k: f64) -> f64 {
    smf_comp_ellint_2(k)
}
crate::win64_bridge!(fn smf_comp_ellint_2_impl(f64) -> f64);

unsafe extern "win64" fn smf_comp_ellint_2f_impl(k: f32) -> f32 {
    smf_comp_ellint_2(k as f64) as f32
}
crate::win64_bridge!(fn smf_comp_ellint_2f_impl(f32) -> f32);

unsafe extern "win64" fn smf_comp_ellint_3_impl(k: f64, nu: f64) -> f64 {
    smf_comp_ellint_3(k, nu)
}
crate::win64_bridge!(fn smf_comp_ellint_3_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_comp_ellint_3f_impl(k: f32, nu: f32) -> f32 {
    smf_comp_ellint_3(k as f64, nu as f64) as f32
}
crate::win64_bridge!(fn smf_comp_ellint_3f_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_cyl_bessel_i_impl(nu: f64, x: f64) -> f64 {
    smf_cyl_bessel_i(nu, x)
}
crate::win64_bridge!(fn smf_cyl_bessel_i_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_cyl_bessel_if_impl(nu: f32, x: f32) -> f32 {
    smf_cyl_bessel_i(nu as f64, x as f64) as f32
}
crate::win64_bridge!(fn smf_cyl_bessel_if_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_cyl_bessel_j_impl(nu: f64, x: f64) -> f64 {
    smf_cyl_bessel_j(nu, x)
}
crate::win64_bridge!(fn smf_cyl_bessel_j_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_cyl_bessel_jf_impl(nu: f32, x: f32) -> f32 {
    smf_cyl_bessel_j(nu as f64, x as f64) as f32
}
crate::win64_bridge!(fn smf_cyl_bessel_jf_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_cyl_bessel_k_impl(nu: f64, x: f64) -> f64 {
    smf_cyl_bessel_k(nu, x)
}
crate::win64_bridge!(fn smf_cyl_bessel_k_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_cyl_bessel_kf_impl(nu: f32, x: f32) -> f32 {
    smf_cyl_bessel_k(nu as f64, x as f64) as f32
}
crate::win64_bridge!(fn smf_cyl_bessel_kf_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_cyl_neumann_impl(nu: f64, x: f64) -> f64 {
    smf_cyl_neumann(nu, x)
}
crate::win64_bridge!(fn smf_cyl_neumann_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_cyl_neumannf_impl(nu: f32, x: f32) -> f32 {
    smf_cyl_neumann(nu as f64, x as f64) as f32
}
crate::win64_bridge!(fn smf_cyl_neumannf_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_ellint_1_impl(k: f64, phi: f64) -> f64 {
    smf_ellint_1(k, phi)
}
crate::win64_bridge!(fn smf_ellint_1_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_ellint_1f_impl(k: f32, phi: f32) -> f32 {
    smf_ellint_1(k as f64, phi as f64) as f32
}
crate::win64_bridge!(fn smf_ellint_1f_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_ellint_2_impl(k: f64, phi: f64) -> f64 {
    smf_ellint_2(k, phi)
}
crate::win64_bridge!(fn smf_ellint_2_impl(f64, f64) -> f64);

unsafe extern "win64" fn smf_ellint_2f_impl(k: f32, phi: f32) -> f32 {
    smf_ellint_2(k as f64, phi as f64) as f32
}
crate::win64_bridge!(fn smf_ellint_2f_impl(f32, f32) -> f32);

unsafe extern "win64" fn smf_ellint_3_impl(k: f64, nu: f64, phi: f64) -> f64 {
    smf_ellint_3(k, nu, phi)
}
crate::win64_bridge!(fn smf_ellint_3_impl(f64, f64, f64) -> f64);

unsafe extern "win64" fn smf_ellint_3f_impl(k: f32, nu: f32, phi: f32) -> f32 {
    smf_ellint_3(k as f64, nu as f64, phi as f64) as f32
}
crate::win64_bridge!(fn smf_ellint_3f_impl(f32, f32, f32) -> f32);

unsafe extern "win64" fn smf_expint_impl(x: f64) -> f64 {
    smf_expint(x)
}
crate::win64_bridge!(fn smf_expint_impl(f64) -> f64);

unsafe extern "win64" fn smf_expintf_impl(x: f32) -> f32 {
    smf_expint(x as f64) as f32
}
crate::win64_bridge!(fn smf_expintf_impl(f32) -> f32);

unsafe extern "win64" fn smf_hermite_impl(n: u32, x: f64) -> f64 {
    smf_hermite(n, x)
}
crate::win64_bridge!(fn smf_hermite_impl(u32, f64) -> f64);

unsafe extern "win64" fn smf_hermitef_impl(n: u32, x: f32) -> f32 {
    smf_hermite(n, x as f64) as f32
}
crate::win64_bridge!(fn smf_hermitef_impl(u32, f32) -> f32);

unsafe extern "win64" fn smf_hypot3_impl(x: f64, y: f64, z: f64) -> f64 {
    smf_hypot3(x, y, z)
}
crate::win64_bridge!(fn smf_hypot3_impl(f64, f64, f64) -> f64);

unsafe extern "win64" fn smf_hypot3f_impl(x: f32, y: f32, z: f32) -> f32 {
    smf_hypot3(x as f64, y as f64, z as f64) as f32
}
crate::win64_bridge!(fn smf_hypot3f_impl(f32, f32, f32) -> f32);

unsafe extern "win64" fn smf_laguerre_impl(n: u32, x: f64) -> f64 {
    smf_laguerre(n, x)
}
crate::win64_bridge!(fn smf_laguerre_impl(u32, f64) -> f64);

unsafe extern "win64" fn smf_laguerref_impl(n: u32, x: f32) -> f32 {
    smf_laguerre(n, x as f64) as f32
}
crate::win64_bridge!(fn smf_laguerref_impl(u32, f32) -> f32);

unsafe extern "win64" fn smf_legendre_impl(l: u32, x: f64) -> f64 {
    smf_legendre(l, x)
}
crate::win64_bridge!(fn smf_legendre_impl(u32, f64) -> f64);

unsafe extern "win64" fn smf_legendref_impl(l: u32, x: f32) -> f32 {
    smf_legendre(l, x as f64) as f32
}
crate::win64_bridge!(fn smf_legendref_impl(u32, f32) -> f32);

unsafe extern "win64" fn smf_riemann_zeta_impl(x: f64) -> f64 {
    smf_riemann_zeta(x)
}
crate::win64_bridge!(fn smf_riemann_zeta_impl(f64) -> f64);

unsafe extern "win64" fn smf_riemann_zetaf_impl(x: f32) -> f32 {
    smf_riemann_zeta(x as f64) as f32
}
crate::win64_bridge!(fn smf_riemann_zetaf_impl(f32) -> f32);

unsafe extern "win64" fn smf_sph_bessel_impl(n: u32, x: f64) -> f64 {
    smf_sph_bessel(n, x)
}
crate::win64_bridge!(fn smf_sph_bessel_impl(u32, f64) -> f64);

unsafe extern "win64" fn smf_sph_besself_impl(n: u32, x: f32) -> f32 {
    smf_sph_bessel(n, x as f64) as f32
}
crate::win64_bridge!(fn smf_sph_besself_impl(u32, f32) -> f32);

unsafe extern "win64" fn smf_sph_legendre_impl(l: u32, m: u32, theta: f64) -> f64 {
    smf_sph_legendre(l, m, theta)
}
crate::win64_bridge!(fn smf_sph_legendre_impl(u32, u32, f64) -> f64);

unsafe extern "win64" fn smf_sph_legendref_impl(l: u32, m: u32, theta: f32) -> f32 {
    smf_sph_legendre(l, m, theta as f64) as f32
}
crate::win64_bridge!(fn smf_sph_legendref_impl(u32, u32, f32) -> f32);

unsafe extern "win64" fn smf_sph_neumann_impl(n: u32, x: f64) -> f64 {
    smf_sph_neumann(n, x)
}
crate::win64_bridge!(fn smf_sph_neumann_impl(u32, f64) -> f64);

unsafe extern "win64" fn smf_sph_neumannf_impl(n: u32, x: f32) -> f32 {
    smf_sph_neumann(n, x as f64) as f32
}
crate::win64_bridge!(fn smf_sph_neumannf_impl(u32, f32) -> f32);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "__std_smf_assoc_laguerre", ptr: crate::Ptr(crate::bridge_entry!(smf_assoc_laguerre_impl)) },
    crate::Export { name: "__std_smf_assoc_laguerref", ptr: crate::Ptr(crate::bridge_entry!(smf_assoc_laguerref_impl)) },
    crate::Export { name: "__std_smf_assoc_legendre", ptr: crate::Ptr(crate::bridge_entry!(smf_assoc_legendre_impl)) },
    crate::Export { name: "__std_smf_assoc_legendref", ptr: crate::Ptr(crate::bridge_entry!(smf_assoc_legendref_impl)) },
    crate::Export { name: "__std_smf_beta", ptr: crate::Ptr(crate::bridge_entry!(smf_beta_impl)) },
    crate::Export { name: "__std_smf_betaf", ptr: crate::Ptr(crate::bridge_entry!(smf_betaf_impl)) },
    crate::Export { name: "__std_smf_comp_ellint_1", ptr: crate::Ptr(crate::bridge_entry!(smf_comp_ellint_1_impl)) },
    crate::Export { name: "__std_smf_comp_ellint_1f", ptr: crate::Ptr(crate::bridge_entry!(smf_comp_ellint_1f_impl)) },
    crate::Export { name: "__std_smf_comp_ellint_2", ptr: crate::Ptr(crate::bridge_entry!(smf_comp_ellint_2_impl)) },
    crate::Export { name: "__std_smf_comp_ellint_2f", ptr: crate::Ptr(crate::bridge_entry!(smf_comp_ellint_2f_impl)) },
    crate::Export { name: "__std_smf_comp_ellint_3", ptr: crate::Ptr(crate::bridge_entry!(smf_comp_ellint_3_impl)) },
    crate::Export { name: "__std_smf_comp_ellint_3f", ptr: crate::Ptr(crate::bridge_entry!(smf_comp_ellint_3f_impl)) },
    crate::Export { name: "__std_smf_cyl_bessel_i", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_bessel_i_impl)) },
    crate::Export { name: "__std_smf_cyl_bessel_if", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_bessel_if_impl)) },
    crate::Export { name: "__std_smf_cyl_bessel_j", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_bessel_j_impl)) },
    crate::Export { name: "__std_smf_cyl_bessel_jf", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_bessel_jf_impl)) },
    crate::Export { name: "__std_smf_cyl_bessel_k", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_bessel_k_impl)) },
    crate::Export { name: "__std_smf_cyl_bessel_kf", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_bessel_kf_impl)) },
    crate::Export { name: "__std_smf_cyl_neumann", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_neumann_impl)) },
    crate::Export { name: "__std_smf_cyl_neumannf", ptr: crate::Ptr(crate::bridge_entry!(smf_cyl_neumannf_impl)) },
    crate::Export { name: "__std_smf_ellint_1", ptr: crate::Ptr(crate::bridge_entry!(smf_ellint_1_impl)) },
    crate::Export { name: "__std_smf_ellint_1f", ptr: crate::Ptr(crate::bridge_entry!(smf_ellint_1f_impl)) },
    crate::Export { name: "__std_smf_ellint_2", ptr: crate::Ptr(crate::bridge_entry!(smf_ellint_2_impl)) },
    crate::Export { name: "__std_smf_ellint_2f", ptr: crate::Ptr(crate::bridge_entry!(smf_ellint_2f_impl)) },
    crate::Export { name: "__std_smf_ellint_3", ptr: crate::Ptr(crate::bridge_entry!(smf_ellint_3_impl)) },
    crate::Export { name: "__std_smf_ellint_3f", ptr: crate::Ptr(crate::bridge_entry!(smf_ellint_3f_impl)) },
    crate::Export { name: "__std_smf_expint", ptr: crate::Ptr(crate::bridge_entry!(smf_expint_impl)) },
    crate::Export { name: "__std_smf_expintf", ptr: crate::Ptr(crate::bridge_entry!(smf_expintf_impl)) },
    crate::Export { name: "__std_smf_hermite", ptr: crate::Ptr(crate::bridge_entry!(smf_hermite_impl)) },
    crate::Export { name: "__std_smf_hermitef", ptr: crate::Ptr(crate::bridge_entry!(smf_hermitef_impl)) },
    crate::Export { name: "__std_smf_hypot3", ptr: crate::Ptr(crate::bridge_entry!(smf_hypot3_impl)) },
    crate::Export { name: "__std_smf_hypot3f", ptr: crate::Ptr(crate::bridge_entry!(smf_hypot3f_impl)) },
    crate::Export { name: "__std_smf_laguerre", ptr: crate::Ptr(crate::bridge_entry!(smf_laguerre_impl)) },
    crate::Export { name: "__std_smf_laguerref", ptr: crate::Ptr(crate::bridge_entry!(smf_laguerref_impl)) },
    crate::Export { name: "__std_smf_legendre", ptr: crate::Ptr(crate::bridge_entry!(smf_legendre_impl)) },
    crate::Export { name: "__std_smf_legendref", ptr: crate::Ptr(crate::bridge_entry!(smf_legendref_impl)) },
    crate::Export { name: "__std_smf_riemann_zeta", ptr: crate::Ptr(crate::bridge_entry!(smf_riemann_zeta_impl)) },
    crate::Export { name: "__std_smf_riemann_zetaf", ptr: crate::Ptr(crate::bridge_entry!(smf_riemann_zetaf_impl)) },
    crate::Export { name: "__std_smf_sph_bessel", ptr: crate::Ptr(crate::bridge_entry!(smf_sph_bessel_impl)) },
    crate::Export { name: "__std_smf_sph_besself", ptr: crate::Ptr(crate::bridge_entry!(smf_sph_besself_impl)) },
    crate::Export { name: "__std_smf_sph_legendre", ptr: crate::Ptr(crate::bridge_entry!(smf_sph_legendre_impl)) },
    crate::Export { name: "__std_smf_sph_legendref", ptr: crate::Ptr(crate::bridge_entry!(smf_sph_legendref_impl)) },
    crate::Export { name: "__std_smf_sph_neumann", ptr: crate::Ptr(crate::bridge_entry!(smf_sph_neumann_impl)) },
    crate::Export { name: "__std_smf_sph_neumannf", ptr: crate::Ptr(crate::bridge_entry!(smf_sph_neumannf_impl)) },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol, "expected {b} (±{tol}), got {a} (diff={})", (a - b).abs());
    }

    #[test]
    fn hypot3_and_polynomials() {
        approx(smf_hypot3(0.0, 0.0, 0.0), 0.0, 1e-15);
        approx(smf_hypot3(9.0, 12.0, 20.0), 25.0, 1e-14);
        approx(smf_hypot3(3e200, 4e200, 0.0), 5e200, 1e186);
        assert_eq!(smf_hypot3(f64::INFINITY, f64::NAN, 1.0), f64::INFINITY);

        // Hermite: H_0=1, H_1=2x, H_2=4x^2-2, H_3=8x^3-12x, H_4=16x^4-48x^2+12
        approx(smf_hermite(0, 2.5), 1.0, 1e-15);
        approx(smf_hermite(3, 2.0), 40.0, 1e-13);
        approx(smf_hermite(4, 1.5), 16.0 * 1.5f64.powi(4) - 48.0 * 2.25 + 12.0, 1e-12);

        // Laguerre & associated Laguerre
        approx(smf_laguerre(2, 1.5), 0.5 * (2.25 - 6.0 + 2.0), 1e-14);
        approx(smf_assoc_laguerre(2, 3, 2.0), 0.5 * (4.0 - 20.0 + 20.0), 1e-14);

        // Legendre & associated Legendre (C++17 without Condon-Shortley phase)
        approx(smf_legendre(3, 0.5), 0.5 * (5.0 * 0.125 - 3.0 * 0.5), 1e-14);
        approx(smf_assoc_legendre(2, 1, 0.5), 3.0 * 0.5 * 0.75f64.sqrt(), 1e-14);
        assert_eq!(smf_assoc_legendre(1, 2, 0.5), 0.0);
        assert!(smf_assoc_legendre(2, 1, 1.5).is_nan());

        // Spherical Legendre (includes Condon-Shortley phase)
        let theta = 1.0;
        approx(smf_sph_legendre(0, 0, theta), (1.0 / (4.0 * PI)).sqrt(), 1e-15);
        approx(smf_sph_legendre(1, 1, theta), -(3.0 / (8.0 * PI)).sqrt() * theta.sin(), 1e-14);
        approx(
            smf_sph_legendre(2, 1, theta),
            -(15.0 / (8.0 * PI)).sqrt() * theta.cos() * theta.sin(),
            1e-14,
        );
    }

    #[test]
    fn beta_ellint_expint_zeta_and_bessels() {
        // Beta: B(2, 3) = 1!2!/4! = 1/12; B(0.5, 0.5) = pi
        approx(smf_beta(2.0, 3.0), 1.0 / 12.0, 1e-14);
        approx(smf_beta(0.5, 0.5), PI, 1e-13);

        // Elliptic integrals: K(0) = pi/2, E(0) = pi/2, E(1) = 1, K(0.5) = 1.685750354812596
        approx(smf_comp_ellint_1(0.0), FRAC_PI_2, 1e-14);
        approx(smf_comp_ellint_2(0.0), FRAC_PI_2, 1e-14);
        approx(smf_comp_ellint_2(1.0), 1.0, 1e-15);
        approx(smf_comp_ellint_1(0.5), 1.685_750_354_812_596, 1e-12);
        approx(smf_comp_ellint_2(0.5), 1.467_462_209_339_427_2, 1e-12);
        approx(smf_comp_ellint_3(0.5, 0.5), 2.413_671_504_201_194_5, 1e-12);
        approx(smf_ellint_1(0.5, FRAC_PI_2), smf_comp_ellint_1(0.5), 1e-13);
        approx(smf_ellint_2(0.5, FRAC_PI_2), smf_comp_ellint_2(0.5), 1e-13);
        approx(smf_ellint_3(0.5, 0.5, FRAC_PI_2), smf_comp_ellint_3(0.5, 0.5), 1e-12);

        // Exponential integral: Ei(1) = 1.8951178163559368, Ei(-1) = -0.21938393439552027
        approx(smf_expint(1.0), 1.895_117_816_355_936_8, 1e-13);
        approx(smf_expint(-1.0), -0.219_383_934_395_520_27, 1e-13);
        approx(smf_expint(-5.0), -0.001_148_295_591_275_325_7, 1e-13);

        // Riemann zeta: zeta(2)=pi^2/6, zeta(4)=pi^4/90, zeta(0)=-0.5, zeta(-1)=-1/12, zeta(-2)=0
        approx(smf_riemann_zeta(2.0), PI * PI / 6.0, 1e-13);
        approx(smf_riemann_zeta(4.0), PI.powi(4) / 90.0, 1e-13);
        approx(smf_riemann_zeta(0.0), -0.5, 1e-15);
        approx(smf_riemann_zeta(-1.0), -1.0 / 12.0, 1e-13);
        approx(smf_riemann_zeta(-2.0), 0.0, 1e-15);
        assert_eq!(smf_riemann_zeta(1.0), f64::INFINITY);

        // Cylindrical Bessel functions: J_0(1), J_1(2.5), Y_0(1), I_0(1), K_0(1)
        approx(smf_cyl_bessel_j(0.0, 1.0), 0.765_197_686_557_966_6, 1e-12);
        approx(smf_cyl_bessel_j(1.0, 2.5), 0.497_094_102_464_274_03, 1e-12);
        approx(smf_cyl_neumann(0.0, 1.0), 0.088_256_964_215_676_96, 1e-12);
        approx(smf_cyl_bessel_i(0.0, 1.0), 1.266_065_877_752_008_4, 1e-12);
        approx(smf_cyl_bessel_k(0.0, 1.0), 0.421_024_438_240_708_34, 1e-12);
        approx(smf_cyl_bessel_k(1.0, 3.0), 0.040_156_431_128_194_19, 1e-12);

        // Spherical Bessel/Neumann: j_0(x) = sin(x)/x, n_0(x) = -cos(x)/x
        approx(smf_sph_bessel(0, 1.5), 1.5f64.sin() / 1.5, 1e-14);
        approx(
            smf_sph_bessel(2, 2.0),
            (3.0 / 4.0 - 1.0) * 2.0f64.sin() / 2.0 - 3.0 * 2.0f64.cos() / 4.0,
            1e-14,
        );
        approx(smf_sph_neumann(0, 1.5), -1.5f64.cos() / 1.5, 1e-14);
        approx(
            smf_sph_neumann(2, 2.0),
            (-3.0 / 4.0 + 1.0) * 2.0f64.cos() / 2.0 - 3.0 * 2.0f64.sin() / 4.0,
            1e-14,
        );

        // Infinite & huge Bessel orders must terminate immediately without hanging.
        for nu in [f64::INFINITY, f64::NEG_INFINITY] {
            assert!(smf_cyl_bessel_j(nu, 1.0).is_nan());
            assert!(smf_cyl_neumann(nu, 1.0).is_nan());
            assert!(smf_cyl_bessel_i(nu, 1.0).is_nan());
            assert!(smf_cyl_bessel_k(nu, 1.0).is_nan());
        }
        assert_eq!(smf_cyl_bessel_j(1e12, 1.0), 0.0);
        assert_eq!(smf_cyl_neumann(1e12, 1.0), f64::NEG_INFINITY);
        assert_eq!(smf_cyl_bessel_i(1e12, 1.0), 0.0);
        assert_eq!(smf_cyl_bessel_k(1e12, 1.0), f64::INFINITY);
    }

    #[test]
    fn exports_and_arm64_bridge_slots() {
        assert_eq!(EXTRA_EXPORTS.len(), 44);
        assert!(crate::lookup("msvcp140_2.dll", "__std_smf_hypot3").is_some());
        assert!(crate::lookup("msvcp140_2.dll", "__std_smf_riemann_zeta").is_some());
        assert!(crate::lookup("msvcp140_2.dll", "__std_smf_sph_legendref").is_some());

        #[cfg(target_arch = "aarch64")]
        unsafe {
            // Verify mixed int+float Win64 slot extraction: hermite(3, 2.0) -> 40.0
            // Slot 0 = rcx (3), Slot 1 = xmm1 (2.0)
            let v = smf_hermite_impl::bridge(
                3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0.0, 2.0, 0.0, 0.0,
            );
            approx(v, 40.0, 1e-13);

            // Verify assoc_laguerre(2, 3, 2.0): rcx=2, rdx=3, xmm2=2.0 -> 2.0
            let v2 = smf_assoc_laguerre_impl::bridge(
                2, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0.0, 0.0, 2.0, 0.0,
            );
            approx(v2, 2.0, 1e-13);
        }
    }
}
