// SPDX-License-Identifier: MIT OR Apache-2.0
//! Order 5 and 6 products for D3DX9 and D3DX10.
//!
//! Wine 12.0-rc2's dlls/d3dx9_43/d3dx9_43.spec and dlls/d3dx10_43/d3dx10_43.spec
//! list these as stubs. This independently implements the integral documented at
//! https://learn.microsoft.com/windows/win32/direct3d9/d3dxshmultiply2.

use std::f64::consts::PI;
use std::sync::OnceLock;

// A real D3DX harmonic at index l*(l+1)+m uses sin(|m|*phi) for m<0 and
// cos(m*phi) otherwise. Its polar part is proportional to the |m|-th
// derivative of the Legendre polynomial times (1-z^2)^(|m|/2).
struct Harmonic {
    l: usize,
    m: i32,
    polynomial: [i64; 6],
    scale: f64,
}

impl Harmonic {
    fn new(l: usize, m: i32) -> Self {
        // Integer numerators of P_0 through P_5 in ascending powers of z.
        let mut polynomial = [
            [1, 0, 0, 0, 0, 0],
            [0, 1, 0, 0, 0, 0],
            [-1, 0, 3, 0, 0, 0],
            [0, -3, 0, 5, 0, 0],
            [3, 0, -30, 0, 35, 0],
            [0, 15, 0, -70, 0, 63],
        ][l];
        let denominator = [1., 1., 2., 2., 8., 8.][l];
        let k = m.unsigned_abs() as usize;
        for _ in 0..k {
            for j in 1..6 {
                polynomial[j - 1] = polynomial[j] * j as i64;
            }
            polynomial[5] = 0;
        }
        let ratio = (l + 1 - k..=l + k).product::<usize>() as f64;
        let real_factor = if k == 0 { 1. } else { 2. };
        let scale = (real_factor * (2 * l + 1) as f64 / (4. * PI * ratio)).sqrt() / denominator;
        Self {
            l,
            m,
            polynomial,
            scale,
        }
    }
}

// Integral of three harmonics over the sphere, with a.l <= b.l <= c.l.
fn gaunt(a: &Harmonic, b: &Harmonic, c: &Harmonic) -> f64 {
    if a.l + b.l < c.l || (a.l + b.l + c.l) & 1 != 0 {
        return 0.;
    }

    // The azimuth integral vanishes unless there are zero or two sines
    // and the largest frequency equals the sum of the other two. The
    // Condon-Shortley signs then cancel. Express the integral in units
    // of pi/2. Two sines give a negative sum-frequency cosine.
    let mut modes = [a.m, b.m, c.m];
    modes.sort_unstable_by_key(|m| m.abs());
    let [u, v, w] = modes;
    if (u < 0) ^ (v < 0) ^ (w < 0) || u.abs() + v.abs() != w.abs() {
        return 0.;
    }
    let azimuth = if w == 0 {
        4.
    } else if u == 0 {
        2.
    } else if u < 0 && v < 0 {
        -1.
    } else {
        1.
    };

    // Multiply the three derivatives and (1-z^2)^|w|. Integrate the
    // resulting degree <= 15 polynomial exactly so forbidden couplings
    // stay zero even for very large input coefficients.
    let mut p = [0_i64; 16];
    for (i, &x) in a.polynomial.iter().enumerate() {
        if x == 0 {
            continue;
        }
        for (j, &y) in b.polynomial.iter().enumerate() {
            if y != 0 {
                for (k, &z) in c.polynomial.iter().enumerate() {
                    p[i + j + k] += x * y * z;
                }
            }
        }
    }
    for _ in 0..w.abs() {
        for i in (2..p.len()).rev() {
            p[i] -= p[i - 2];
        }
    }

    // Half the integral from -1 to 1 of z^(2k) is 1/(2k+1). The common
    // denominator is lcm(1,3,...,15). The absolute numerator is bounded by
    // 7560^3 * 2^5 * 45045, within i64 for all six bands.
    const DEN: i64 = 45_045;
    let polar: i64 = (0..p.len())
        .step_by(2)
        .map(|i| p[i] * (DEN / (i as i64 + 1)))
        .sum();
    a.scale * b.scale * c.scale * azimuth * PI * polar as f64 / DEN as f64
}

// The tensor is symmetric in all three indices. Store just one copy of
// each nonzero entry, ordered by the highest index for order-5 truncation.
fn coefficients() -> &'static [([usize; 3], f64)] {
    static TABLE: OnceLock<Vec<([usize; 3], f64)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut basis = Vec::with_capacity(36);
        for l in 0..6_i32 {
            for m in -l..=l {
                basis.push(Harmonic::new(l as usize, m));
            }
        }
        let mut table = Vec::new();
        for k in 0..basis.len() {
            for j in 0..=k {
                for i in 0..=j {
                    let weight = gaunt(&basis[i], &basis[j], &basis[k]);
                    if weight != 0. {
                        table.push(([i, j, k], weight));
                    }
                }
            }
        }
        table
    })
}

unsafe fn multiply<const N: usize>(
    out: *mut f32,
    a: *const f32,
    b: *const f32,
    name: &str,
) -> *mut f32 {
    // XMSHMultiply5 and XMSHMultiply6 in Microsoft's DirectXSH.cpp
    // return null on missing input. Validate each entire guest array
    // before reading either input or writing any coefficients.
    if super::checked_range(out, N, true).is_err()
        || super::checked_range(a, N, false).is_err()
        || (a != b && super::checked_range(b, N, false).is_err())
    {
        return std::ptr::null_mut();
    }

    // As in the lower orders, snapshot both arrays before writing any
    // output. Guest pointers may be unaligned and can overlap.
    let read = |ptr: *const f32| {
        let input = unsafe { ptr.cast::<[f32; N]>().read_unaligned() };
        if input.iter().any(|x| !x.is_finite()) {
            crate::report_boundary_nan(
                name,
                ptr as usize,
                std::mem::size_of_val(&input),
                "non-finite SH input",
            );
        }
        input.map(f64::from)
    };
    let a = read(a);
    let b = read(b);
    let pair = |i: usize, j: usize| {
        let product = a[i] * b[j];
        if i == j {
            product
        } else {
            product + a[j] * b[i]
        }
    };
    let mut result = [0_f64; N];
    for &([i, j, k], weight) in coefficients() {
        if k >= N {
            break;
        }
        result[k] += weight * pair(i, j);
        if j != k {
            result[j] += weight * pair(i, k);
        }
        if i != j {
            result[i] += weight * pair(j, k);
        }
    }
    unsafe {
        out.cast::<[f32; N]>()
            .write_unaligned(result.map(|x| x as f32))
    };
    out
}

pub(crate) unsafe fn sh_multiply5(out: *mut f32, a: *const f32, b: *const f32) -> *mut f32 {
    unsafe { multiply::<25>(out, a, b, "D3DXSHMultiply5") }
}

pub(crate) unsafe fn sh_multiply6(out: *mut f32, a: *const f32, b: *const f32) -> *mut f32 {
    unsafe { multiply::<36>(out, a, b, "D3DXSHMultiply6") }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Product = unsafe fn(*mut f32, *const f32, *const f32) -> *mut f32;
    const PRODUCTS: [(usize, Product); 2] = [(25, sh_multiply5), (36, sh_multiply6)];

    #[test]
    fn registered_products_include_the_top_band_and_preserve_the_tail() {
        // Y(1,-1) * Y(l,-l) has azimuth proportional to
        // cos((l-1)*phi) - cos((l+1)*phi). Expanding the polar factor
        // gives only the following three terms for each l.
        for (name, n, other, terms) in [
            (
                "D3DXSHMultiply5",
                25,
                9,
                [(8, 0.22617902), (22, -0.04352817), (24, -0.23032944)],
            ),
            (
                "D3DXSHMultiply6",
                36,
                16,
                [(15, 0.23032944), (33, -0.03472347), (35, -0.2329321)],
            ),
        ] {
            let mut a = [0_f32; 36];
            let mut b = [0_f32; 36];
            a[1] = 1.;
            b[other] = 1.;
            let mut expected = [0_f32; 36];
            for (index, value) in terms {
                expected[index] = value;
            }
            for dll in [
                "d3dx9_32.dll",
                "d3dx9_43.dll",
                "d3dx10_33.dll",
                "d3dx10_43.dll",
            ] {
                let address = crate::lookup(dll, name).expect(name);
                let product: unsafe extern "win64" fn(
                    *mut f32,
                    *const f32,
                    *const f32,
                ) -> *mut f32 = unsafe { std::mem::transmute(address) };
                let mut out = [42_f32; 37];
                let p = out.as_mut_ptr();
                assert_eq!(unsafe { product(p, a.as_ptr(), b.as_ptr()) }, p);
                for i in 0..n {
                    assert!((out[i] - expected[i]).abs() < 1e-7, "{dll}!{name} [{i}]");
                }
                assert!(out[n..].iter().all(|&x| x == 42.));
            }
        }
    }

    #[test]
    fn highest_mode_squared_in_place_has_only_zonal_terms() {
        // The 2*l frequency is truncated. The remaining (1-z^2)^l
        // density has moments E[z^2]=1/d and E[z^4]=3/(d*(d+2)).
        for (n, product) in PRODUCTS {
            let mut data = [0_f32; 36];
            data[n - 1] = 1.;
            let p = data.as_mut_ptr();
            assert_eq!(unsafe { product(p, p, p) }, p);
            let d = if n == 25 { 11. } else { 13. };
            let mut expected = [0_f64; 36];
            expected[0] = 0.5 / PI.sqrt();
            expected[6] = (5. / PI).sqrt() * (3. / d - 1.) / 4.;
            expected[20] = 3. * (105. / (d * (d + 2.)) - 30. / d + 3.) / (16. * PI.sqrt());
            assert_eq!(data, expected.map(|x| x as f32));
        }
    }

    #[test]
    fn unaligned_partial_overlap_and_invalid_arguments() {
        for (n, product) in PRODUCTS {
            let mut lhs = [0_u32; 38];
            let mut rhs = [0_u32; 38];
            unsafe {
                let a = lhs.as_mut_ptr().byte_add(1).cast::<f32>();
                let b = rhs.as_mut_ptr().byte_add(3).cast::<f32>();
                let out = a.byte_add(1);
                for i in 0..n {
                    a.add(i).write_unaligned(i as f32 - 15.);
                }
                // A constant function equal to 1 leaves every mode intact.
                b.write_unaligned((4. * PI).sqrt() as f32);
                out.add(n).write_unaligned(37.);
                let saved = lhs;
                assert!(product(std::ptr::null_mut(), a, b).is_null());
                assert!(product(out, std::ptr::null(), b).is_null());
                assert!(product(out, a, std::ptr::null()).is_null());
                let truncated = std::ptr::without_provenance_mut(usize::MAX - 8);
                assert!(product(truncated, a, b).is_null());
                assert!(product(out, truncated, b).is_null());
                assert!(product(out, a, truncated).is_null());
                assert_eq!(lhs, saved);

                assert_eq!(product(out, a, b), out);
                for i in 0..n {
                    let actual = out.add(i).read_unaligned();
                    assert!((actual - (i as f32 - 15.)).abs() < 2e-6, "{n} [{i}]");
                }
                assert_eq!(out.add(n).read_unaligned(), 37.);
            }
        }
    }
}
