//! Windows.Foundation and Windows.UI.Xaml C++/CX value classes.
//!
//! Point and Size arguments travel in an integer slot, but Size.Empty writes
//! through a hidden return pointer. Larger values use indirect arguments
//! and results. Field writes, special cases and precision checked against
//! the exported x64 methods of vccorlib140 14.51.36247.

use super::{winrt_raise_com_exception, E_INVALIDARG};
use std::cmp::Ordering;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

fn unpack(point: u64) -> (f32, f32) {
    (
        f32::from_bits(point as u32),
        f32::from_bits((point >> 32) as u32),
    )
}

// Select the second operand on ties and unordered comparisons.
fn min(a: f32, b: f32) -> f32 {
    if a < b {
        a
    } else {
        b
    }
}
fn max(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
}

impl Rect {
    const EMPTY: Self = Self {
        x: f32::INFINITY,
        y: f32::INFINITY,
        width: f32::NEG_INFINITY,
        height: f32::NEG_INFINITY,
    };

    fn corners(a: u64, b: u64) -> Self {
        let (ax, ay) = unpack(a);
        let (bx, by) = unpack(b);
        let x = min(ax, bx);
        let y = min(ay, by);
        Self {
            x,
            y,
            width: max(max(ax, bx) - x, 0.),
            height: max(max(ay, by) - y, 0.),
        }
    }

    fn right(self) -> f32 {
        if self.width < 0. {
            f32::NEG_INFINITY
        } else {
            self.x + self.width
        }
    }

    fn bottom(self) -> f32 {
        if self.width < 0. {
            f32::NEG_INFINITY
        } else {
            self.y + self.height
        }
    }

    fn overlaps(self, b: Self) -> bool {
        self.width >= 0.
            && b.width >= 0.
            && self.right() >= b.x
            && b.right() >= self.x
            && self.bottom() >= b.y
            && b.bottom() >= self.y
    }

    fn union(self, b: Self) -> Self {
        // C++/CX normalizes an empty receiver even when b is nonempty.
        if self.width < 0. {
            return Self::EMPTY;
        }
        if b.width < 0. {
            return self;
        }
        let x = min(self.x, b.x);
        let y = min(self.y, b.y);
        let width = max(max(self.right(), b.right()) - x, 0.);
        let height = if self.height == f32::NEG_INFINITY || b.height == f32::NEG_INFINITY {
            f32::NEG_INFINITY
        } else {
            max(max(self.bottom(), b.bottom()) - y, 0.)
        };
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

pub(super) unsafe extern "win64" fn empty_size(out: *mut [f32; 2]) -> *mut [f32; 2] {
    out.write_unaligned([f32::NEG_INFINITY; 2]);
    out
}

pub(super) unsafe extern "win64" fn empty_rect(out: *mut Rect) -> *mut Rect {
    out.write_unaligned(Rect::EMPTY);
    out
}

pub(super) unsafe extern "win64" fn rect_points(out: *mut Rect, a: u64, b: u64) -> *mut Rect {
    out.write_unaligned(Rect::corners(a, b));
    out
}

pub(super) unsafe extern "win64" fn rect_size(out: *mut Rect, point: u64, size: u64) -> *mut Rect {
    let (x, y) = unpack(point);
    let (width, height) = unpack(size);
    out.write_unaligned(if width < 0. {
        Rect::EMPTY
    } else {
        Rect {
            x,
            y,
            width,
            height,
        }
    });
    out
}

pub(super) unsafe extern "win64" fn rect_bottom(this: *const Rect) -> f32 {
    this.read_unaligned().bottom()
}
crate::win64_bridge!(fn rect_bottom(*const Rect) -> f32);

pub(super) unsafe extern "win64" fn rect_right(this: *const Rect) -> f32 {
    this.read_unaligned().right()
}
crate::win64_bridge!(fn rect_right(*const Rect) -> f32);

pub(super) unsafe extern "win64" fn contains(this: *const Rect, point: u64) -> u8 {
    let (x, y) = unpack(point);
    let r = this.read_unaligned();
    u8::from(x >= r.x && x - r.width <= r.x && y >= r.y && y - r.height <= r.y)
}

pub(super) unsafe extern "win64" fn intersects(this: *const Rect, other: *const Rect) -> u8 {
    u8::from(this.read_unaligned().overlaps(other.read_unaligned()))
}

pub(super) unsafe extern "win64" fn intersect(this: *mut Rect, other: *const Rect) {
    let a = this.read_unaligned();
    let b = other.read_unaligned();
    let r = if a.overlaps(b) {
        let x = max(a.x, b.x);
        let y = max(a.y, b.y);
        Rect {
            x,
            y,
            width: max(min(a.right(), b.right()) - x, 0.),
            height: max(min(a.bottom(), b.bottom()) - y, 0.),
        }
    } else {
        Rect {
            width: -1.,
            height: -1.,
            ..a
        }
    };
    this.write_unaligned(r);
}

pub(super) unsafe extern "win64" fn union_rect(this: *mut Rect, other: *const Rect) {
    this.write_unaligned(this.read_unaligned().union(other.read_unaligned()));
}

pub(super) unsafe extern "win64" fn union_point(this: *mut Rect, point: u64) {
    this.write_unaligned(this.read_unaligned().union(Rect::corners(point, point)));
}

// GridLength and RepeatBehavior have trailing padding. Leave it untouched.
pub(super) unsafe extern "win64" fn grid_length(out: *mut u8, value: f64, unit: i32) -> *mut u8 {
    if !value.is_finite() || value < 0. || !(0..=2).contains(&unit) {
        winrt_raise_com_exception(E_INVALIDARG);
    }
    out.cast::<f64>()
        .write_unaligned(if unit == 0 { 1. } else { value });
    out.add(8).cast::<i32>().write_unaligned(unit);
    out
}
crate::win64_bridge!(fn grid_length(*mut u8, f64, i32) -> *mut u8);

pub(super) unsafe extern "win64" fn repeat_count(out: *mut u8, count: f64) -> *mut u8 {
    if !count.is_finite() || count <= 0. {
        winrt_raise_com_exception(E_INVALIDARG);
    }
    out.cast::<f64>().write_unaligned(count);
    out.add(8).cast::<i64>().write_unaligned(0);
    out.add(16).cast::<i32>().write_unaligned(0);
    out
}
crate::win64_bridge!(fn repeat_count(*mut u8, f64) -> *mut u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Duration {
    Automatic,
    Ticks(i64),
    Forever,
}

impl Duration {
    // Only the TimeSpan case owns the first eight bytes. Automatic and
    // Forever results preserve both those bytes and the tail padding.
    unsafe fn get(raw: *const u8) -> Self {
        match raw.add(8).cast::<i32>().read_unaligned() {
            1 => Self::Ticks(raw.cast::<i64>().read_unaligned()),
            2 => Self::Forever,
            _ => Self::Automatic,
        }
    }

    unsafe fn put(self, raw: *mut u8) -> *mut u8 {
        let tag = match self {
            Self::Automatic => 0,
            Self::Ticks(n) => {
                raw.cast::<i64>().write_unaligned(n);
                1
            }
            Self::Forever => 2,
        };
        raw.add(8).cast::<i32>().write_unaligned(tag);
        raw
    }
}

pub(super) unsafe extern "win64" fn duration_add(
    out: *mut u8,
    a: *const u8,
    b: *const u8,
) -> *mut u8 {
    use Duration::*;
    match (Duration::get(a), Duration::get(b)) {
        (Ticks(x), Ticks(y)) => Ticks(x.wrapping_add(y)),
        (Automatic, _) | (_, Automatic) => Automatic,
        _ => Forever,
    }
    .put(out)
}

pub(super) unsafe extern "win64" fn duration_sub(
    out: *mut u8,
    a: *const u8,
    b: *const u8,
) -> *mut u8 {
    use Duration::*;
    match (Duration::get(a), Duration::get(b)) {
        (Ticks(x), Ticks(y)) => Ticks(x.wrapping_sub(y)),
        (Forever, Ticks(_)) => Forever,
        _ => Automatic,
    }
    .put(out)
}

pub(super) unsafe extern "win64" fn duration_compare(a: *const u8, b: *const u8) -> i32 {
    Duration::get(a).cmp(&Duration::get(b)) as i32
}

// Compare defines a total order. The relational operators treat Automatic
// as unordered with every other duration.
pub(super) unsafe extern "win64" fn duration_relation<const GREATER: bool, const EQUAL: bool>(
    a: *const u8,
    b: *const u8,
) -> u8 {
    let x = Duration::get(a);
    let y = Duration::get(b);
    if (x == Duration::Automatic) != (y == Duration::Automatic) {
        return 0;
    }
    let wanted = if GREATER {
        Ordering::Greater
    } else {
        Ordering::Less
    };
    u8::from(x.cmp(&y) == wanted || (EQUAL && x == y))
}

type Matrix = [[f64; 4]; 4];

fn product(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + a[i][3] * b[3][j]
        })
    })
}

pub(super) unsafe extern "win64" fn multiply(
    out: *mut Matrix,
    a: *const Matrix,
    b: *const Matrix,
) -> *mut Matrix {
    out.write_unaligned(product(a.read_unaligned(), b.read_unaligned()));
    out
}

fn affine(m: &Matrix) -> bool {
    m[0][3] == 0. && m[1][3] == 0. && m[2][3] == 0. && m[3][3] == 1.
}

// Expand a minor along its first column. Reusing these cofactors gives
// both the determinant and the transpose of the adjugate.
fn cofactor(m: &Matrix, row: usize, col: usize) -> f64 {
    const OMIT: [[usize; 3]; 4] = [[1, 2, 3], [0, 2, 3], [0, 1, 3], [0, 1, 2]];
    let [i, j, k] = OMIT[row];
    let [x, y, z] = OMIT[col];
    let a = m[i][x] * (m[j][y] * m[k][z] - m[k][y] * m[j][z]);
    let b = m[j][x] * (m[i][y] * m[k][z] - m[k][y] * m[i][z]);
    let c = m[k][x] * (m[i][y] * m[j][z] - m[j][y] * m[i][z]);
    let minor = a - b + c;
    if (row + col) % 2 == 0 {
        minor
    } else {
        -minor
    }
}

fn determinant(m: &Matrix) -> f64 {
    if affine(m) {
        cofactor(m, 3, 3)
    } else {
        m[3][0] * cofactor(m, 3, 0)
            + m[2][0] * cofactor(m, 2, 0)
            + m[1][0] * cofactor(m, 1, 0)
            + m[0][0] * cofactor(m, 0, 0)
    }
}

fn singular(d: f64) -> bool {
    d.abs() < f64::from_bits(0x3cd4_0000_0000_0001)
}

fn inverse(mut m: Matrix) -> Option<Matrix> {
    let det = determinant(&m);
    if singular(det) {
        return None;
    }
    let reciprocal = 1. / det;
    if affine(&m) {
        // Keep the implicit last column exact and avoid mixing translation
        // into the linear part, even for very large translations.
        let t = m[3];
        m[3] = [0., 0., 0., 1.];
        let mut out = m;
        for i in 0..3 {
            for j in 0..3 {
                out[i][j] = cofactor(&m, j, i) * reciprocal;
            }
        }
        for j in 0..3 {
            out[3][j] = -(t[0] * out[0][j] + t[1] * out[1][j] + t[2] * out[2][j]);
        }
        Some(out)
    } else {
        Some(std::array::from_fn(|i| {
            std::array::from_fn(|j| cofactor(&m, j, i) * reciprocal)
        }))
    }
}

pub(super) unsafe extern "win64" fn has_inverse(this: *const Matrix) -> u8 {
    u8::from(!singular(determinant(&this.read_unaligned())))
}

pub(super) unsafe extern "win64" fn invert(this: *mut Matrix) {
    let Some(result) = inverse(this.read_unaligned()) else {
        winrt_raise_com_exception(E_INVALIDARG);
    };
    this.write_unaligned(result);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f32, y: f32) -> u64 {
        u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32)
    }

    #[test]
    fn rectangle_touch_and_disjoint_have_distinct_results() {
        unsafe {
            let mut raw = [0x55u8; 18];
            let r = raw.as_mut_ptr().add(1).cast::<Rect>();
            let mut b = Rect::EMPTY;
            rect_points(r, point(5., 4.), point(1., 2.));
            assert_eq!(rect_right(r), 5.);
            assert_eq!(rect_bottom(r), 4.);
            assert_eq!(contains(r, point(5., 4.)), 1);
            assert_eq!(contains(r, point(f32::NAN, 4.)), 0);
            rect_size(&mut b, point(5., 3.), point(1., 5.));
            assert_eq!(intersects(r, &b), 1);
            intersect(r, &b);
            assert_eq!(
                r.read_unaligned(),
                Rect {
                    x: 5.,
                    y: 3.,
                    width: 0.,
                    height: 1.
                }
            );
            union_point(r, point(-1., 1.));
            assert_eq!(
                r.read_unaligned(),
                Rect {
                    x: -1.,
                    y: 1.,
                    width: 6.,
                    height: 3.
                }
            );
            b.x = 6.;
            intersect(r, &b);
            assert_eq!(
                r.read_unaligned(),
                Rect {
                    x: -1.,
                    y: 1.,
                    width: -1.,
                    height: -1.
                }
            );
            assert_eq!(rect_right(r), f32::NEG_INFINITY);
            union_rect(r, &b);
            assert_eq!(r.read_unaligned(), Rect::EMPTY);
            assert_eq!((raw[0], raw[17]), (0x55, 0x55));
        }
    }

    #[test]
    fn duration_relations_preserve_inactive_union_fields() {
        use Duration::*;
        unsafe {
            let mut a = [0; 16];
            let mut b = [0; 16];
            let mut raw = [0xab; 18];
            let out = raw.as_mut_ptr().add(1);
            let x = Automatic.put(a.as_mut_ptr());
            let y = Ticks(2).put(b.as_mut_ptr());
            assert_eq!(duration_compare(x, y), -1);
            assert_eq!(duration_relation::<false, true>(x, y), 0);
            assert_eq!(duration_relation::<false, true>(x, x), 1);
            duration_add(out, x, y);
            assert_eq!(Duration::get(out), Automatic);
            assert_eq!(&raw[..9], &[0xab; 9]);
            assert_eq!(&raw[13..], &[0xab; 5]);
            Forever.put(x);
            assert_eq!(duration_relation::<true, false>(x, y), 1);
            duration_sub(out, x, y);
            assert_eq!(Duration::get(out), Forever);
            Ticks(i64::MAX).put(x);
            duration_add(out, x, y);
            assert_eq!(Duration::get(out), Ticks(i64::MIN + 1));
            duration_sub(out, x, y);
            assert_eq!(Duration::get(out), Ticks(i64::MAX - 2));
        }
    }

    #[test]
    fn xaml_layout_and_auto_normalization() {
        unsafe {
            let mut out = [0xa5; 25];
            let p = out.as_mut_ptr().add(1);
            assert_eq!(grid_length(p, 25., 0), p);
            assert_eq!(p.cast::<f64>().read_unaligned(), 1.);
            assert_eq!(&out[13..], &[0xa5; 12]);
            assert_eq!(repeat_count(p, 2.5), p);
            assert_eq!(p.cast::<f64>().read_unaligned(), 2.5);
            assert_eq!(&out[9..21], &[0; 12]);
            assert_eq!(&out[21..], &[0xa5; 4]);
        }
    }

    #[test]
    fn matrix_inverse_affine_projective_and_singular_boundary() {
        let id = [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ];
        for m in [
            [
                [1., 2., 0., 0.],
                [3., 1., 0., 0.],
                [0., 0., 0.5, 0.],
                [4., 5., 8., 1.],
            ],
            [
                [2., 0., 1., 0.1],
                [1., 3., 0., 0.],
                [0., 0., 2., 0.],
                [5., 2., 4., 1.],
            ],
        ] {
            let inv = inverse(m).unwrap();
            for result in [product(m, inv), product(inv, m)] {
                for i in 0..4 {
                    for j in 0..4 {
                        assert!((result[i][j] - id[i][j]).abs() < 1e-12);
                    }
                }
            }
        }
        let mut m = id;
        m[0][0] = 5. * f64::EPSILON;
        assert!(inverse(m).is_none());
        m[0][0] = 6. * f64::EPSILON;
        assert!(inverse(m).is_some());
        m[0][0] = 0.;
        assert!(inverse(m).is_none());
    }
}
