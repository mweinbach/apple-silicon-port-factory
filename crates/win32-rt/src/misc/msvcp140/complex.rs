// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{math.c,msvcp90.h},
// dlls/msvcp60/msvcp.h and dlls/msvcp{60,80,90}/*.spec.
// Copyright 2011 Alexandre Julliard.

//! VC6, VC8 and VC9 std::complex. All specializations contain two
//! consecutive scalars, with Windows long double using the double ABI.
//! Even an eight-byte complex<float> is a nontrivial C++ class, so a free
//! function returning it receives the result storage before its operands.
//! Real-valued results instead use the ordinary floating-point ABI.

use std::ops::{Add, Div, Mul, Neg, Sub};

type Pair<T> = [T; 2];
const _: () = {
    assert!(size_of::<Pair<f32>>() == 8);
    assert!(size_of::<Pair<f64>>() == 16);
};

// Round each step of the cartesian operations to the guest's precision.
// Wine computes the transcendental functions using double intermediates,
// except that magnitude uses hypotf for the float specialization.
pub(in crate::misc) trait Real:
    Copy
    + From<u8>
    + Into<f64>
    + PartialEq
    + Neg<Output = Self>
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
{
    fn round(x: f64) -> Self;
    fn hypot(x: Self, y: Self) -> Self;
}

impl Real for f32 {
    fn round(x: f64) -> Self {
        x as Self
    }
    fn hypot(x: Self, y: Self) -> Self {
        x.hypot(y)
    }
}

impl Real for f64 {
    fn round(x: f64) -> Self {
        x
    }
    fn hypot(x: Self, y: Self) -> Self {
        x.hypot(y)
    }
}

unsafe fn store<T>(out: *mut Pair<T>, value: Pair<T>) -> *mut Pair<T> {
    out.write_unaligned(value);
    out
}

pub(in crate::misc) unsafe extern "win64" fn ctor<T: Real>(
    this: *mut Pair<T>,
    re: *const T,
    im: *const T,
) -> *mut Pair<T> {
    store(this, [re.read_unaligned(), im.read_unaligned()])
}

pub(in crate::misc) unsafe extern "win64" fn zero<T: Real>(this: *mut Pair<T>) -> *mut Pair<T> {
    store(this, [T::from(0); 2])
}

pub(in crate::misc) unsafe extern "win64" fn convert<T: Real, U: Real>(
    this: *mut Pair<T>,
    src: *const Pair<U>,
) -> *mut Pair<T> {
    let [x, y] = src.read_unaligned();
    store(this, [T::round(x.into()), T::round(y.into())])
}

pub(in crate::misc) unsafe extern "win64" fn copy<T: Real>(
    dst: *mut Pair<T>,
    src: *const Pair<T>,
) -> *mut Pair<T> {
    store(dst, src.read_unaligned())
}

pub(in crate::misc) unsafe extern "win64" fn assign_scalar<T: Real>(
    this: *mut Pair<T>,
    value: *const T,
) -> *mut Pair<T> {
    store(this, [value.read_unaligned(), T::from(0)])
}

pub(in crate::misc) unsafe extern "win64" fn real<T: Real>(src: *const Pair<T>) -> T {
    src.cast::<T>().read_unaligned()
}

pub(in crate::misc) unsafe extern "win64" fn imag<T: Real>(src: *const Pair<T>) -> T {
    src.cast::<T>().add(1).read_unaligned()
}

pub(in crate::misc) unsafe extern "win64" fn set_real<T: Real>(
    this: *mut Pair<T>,
    value: *const T,
) -> T {
    let x = value.read_unaligned();
    this.cast::<T>().write_unaligned(x);
    x
}

pub(in crate::misc) unsafe extern "win64" fn set_imag<T: Real>(
    this: *mut Pair<T>,
    value: *const T,
) -> T {
    let y = value.read_unaligned();
    this.cast::<T>().add(1).write_unaligned(y);
    y
}

pub(in crate::misc) unsafe extern "win64" fn equal<T: Real, const NE: bool>(
    a: *const Pair<T>,
    b: *const Pair<T>,
) -> u8 {
    ((a.read_unaligned() == b.read_unaligned()) != NE) as u8
}

pub(in crate::misc) unsafe extern "win64" fn equal_scalar<T: Real, const NE: bool>(
    a: *const Pair<T>,
    b: *const T,
) -> u8 {
    let [re, im] = a.read_unaligned();
    ((re == b.read_unaligned() && im == T::from(0)) != NE) as u8
}

pub(in crate::misc) unsafe extern "win64" fn scalar_equal<T: Real, const NE: bool>(
    a: *const T,
    b: *const Pair<T>,
) -> u8 {
    equal_scalar::<T, NE>(b, a)
}

fn product<T: Real>([a, b]: Pair<T>, [c, d]: Pair<T>) -> Pair<T> {
    [a * c - b * d, b * c + a * d]
}

fn quotient<T: Real>([a, b]: Pair<T>, [c, d]: Pair<T>) -> Pair<T> {
    let zero = T::from(0);
    if (c == zero && d == zero) || [a, b, c, d].into_iter().any(|x| x.into().is_nan()) {
        return [T::round(f64::NAN); 2];
    }
    // Divide by the larger component first. Squaring the denominator
    // components would overflow even for many finite quotients.
    if c.into().abs() >= d.into().abs() {
        let ratio = d / c;
        let denom = c + d * ratio;
        [(a + b * ratio) / denom, (b - a * ratio) / denom]
    } else {
        let ratio = c / d;
        let denom = c * ratio + d;
        [(a * ratio + b) / denom, (b * ratio - a) / denom]
    }
}

// All operand reads precede the write. This matters for a *= a and
// a /= a, as well as a scalar reference to one component of a.
macro_rules! binary {
    ($name:ident, $left:ty, $right:ty, $l:pat, $r:pat, $result:expr) => {
        pub(in crate::misc) unsafe extern "win64" fn $name<T: Real>(
            out: *mut Pair<T>,
            left: *const $left,
            right: *const $right,
        ) -> *mut Pair<T> {
            let $l = left.read_unaligned();
            let $r = right.read_unaligned();
            store(out, $result)
        }
    };
}

binary!(add, Pair<T>, Pair<T>, [a, b], [c, d], [a + c, b + d]);
binary!(add_scalar, Pair<T>, T, [a, b], x, [a + x, b]);
binary!(scalar_add, T, Pair<T>, x, [a, b], [x + a, b]);
binary!(sub, Pair<T>, Pair<T>, [a, b], [c, d], [a - c, b - d]);
binary!(sub_scalar, Pair<T>, T, [a, b], x, [a - x, b]);
binary!(scalar_sub, T, Pair<T>, x, [a, b], [x - a, -b]);
binary!(mul, Pair<T>, Pair<T>, a, b, product(a, b));
binary!(mul_scalar, Pair<T>, T, [a, b], x, [a * x, b * x]);
binary!(scalar_mul, T, Pair<T>, x, [a, b], [x * a, x * b]);
binary!(div, Pair<T>, Pair<T>, a, b, quotient(a, b));
binary!(div_scalar, Pair<T>, T, [a, b], x, [a / x, b / x]);
binary!(scalar_div, T, Pair<T>, x, z, quotient([x, T::from(0)], z));

macro_rules! compound {
    ($name:ident,$op:ident,$rhs:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn $name<T: Real>(
            this: *mut Pair<T>,
            rhs: *const $rhs,
        ) -> *mut Pair<T> {
            $op(this, this, rhs)
        }
    };
}
compound!(add_assign, add, Pair<T>);
compound!(sub_assign, sub, Pair<T>);
compound!(mul_assign, mul, Pair<T>);
compound!(div_assign, div, Pair<T>);
compound!(add_assign_scalar, add_scalar, T);
compound!(sub_assign_scalar, sub_scalar, T);
compound!(mul_assign_scalar, mul_scalar, T);
compound!(div_assign_scalar, div_scalar, T);

fn phase<T: Real>([x, y]: Pair<T>) -> T {
    T::round(y.into().atan2(x.into()))
}

pub(in crate::misc) unsafe extern "win64" fn arg<T: Real>(z: *const Pair<T>) -> T {
    phase(z.read_unaligned())
}

pub(in crate::misc) unsafe extern "win64" fn abs<T: Real>(z: *const Pair<T>) -> T {
    let [x, y] = z.read_unaligned();
    T::hypot(x, y)
}

pub(in crate::misc) unsafe extern "win64" fn scaled_abs<T: Real>(
    z: *const Pair<T>,
    scale: *mut i32,
) -> T {
    let r = abs(z);
    let (value, exponent) = if r == T::from(0) || r.into().is_nan() {
        (r, 0)
    } else if r.into() >= 1.0 {
        (r / T::from(4), 2)
    } else {
        (r * T::from(4), -2)
    };
    scale.write_unaligned(exponent);
    value
}

pub(in crate::misc) unsafe extern "win64" fn norm<T: Real>(z: *const Pair<T>) -> T {
    let [x, y] = z.read_unaligned();
    x * x + y * y
}

fn cartesian<T: Real>(r: T, angle: T) -> Pair<T> {
    [
        T::round(r.into() * angle.into().cos()),
        T::round(r.into() * angle.into().sin()),
    ]
}

binary!(polar, T, T, r, angle, cartesian(r, angle));

pub(in crate::misc) unsafe extern "win64" fn polar_real<T: Real>(
    out: *mut Pair<T>,
    r: *const T,
) -> *mut Pair<T> {
    assign_scalar(out, r)
}

fn tangent<T: Real>([x, y]: Pair<T>) -> Pair<T> {
    let x = (x + x).into();
    let y = (y + y).into();
    let den = x.cos() + y.cosh();
    [T::round(x.sin() / den), T::round(y.sinh() / den)]
}

fn logarithm<T: Real>(z: Pair<T>) -> Pair<T> {
    [T::round(T::hypot(z[0], z[1]).into().ln()), phase(z)]
}

fn power<T: Real>(z: Pair<T>, [re, im]: Pair<T>) -> Pair<T> {
    let magnitude = T::hypot(z[0], z[1]);
    let angle = phase(z);
    let mut radius = T::round(magnitude.into().powf(re.into()));
    let mut theta = re * angle;
    if im != T::from(0) {
        radius = T::round(radius.into() * (-im * angle).into().exp());
        theta = T::round(theta.into() + im.into() * magnitude.into().ln());
    }
    cartesian(radius, theta)
}

binary!(pow, Pair<T>, Pair<T>, z, p, power(z, p));
binary!(pow_scalar, Pair<T>, T, z, p, power(z, [p, T::from(0)]));
binary!(scalar_pow, T, Pair<T>, z, p, power([z, T::from(0)], p));

pub(in crate::misc) unsafe extern "win64" fn pow_int<T: Real>(
    out: *mut Pair<T>,
    src: *const Pair<T>,
    exponent: i32,
) -> *mut Pair<T> {
    let mut z = src.read_unaligned();
    let mut result = [T::from(1), T::from(0)];
    if exponent < 0 {
        z = quotient(result, z);
    }
    // unsigned_abs also covers the full range of negative int exponents.
    let mut exponent = exponent.unsigned_abs();
    while exponent != 0 {
        if exponent & 1 != 0 {
            result = product(result, z);
        }
        exponent >>= 1;
        if exponent != 0 {
            z = product(z, z);
        }
    }
    store(out, result)
}

macro_rules! unary {
    ($name:ident,$operand:pat,$result:expr) => {
        pub(in crate::misc) unsafe extern "win64" fn $name<T: Real>(
            out: *mut Pair<T>,
            src: *const Pair<T>,
        ) -> *mut Pair<T> {
            let $operand = src.read_unaligned();
            store(out, $result)
        }
    };
}
unary!(neg, [x, y], [-x, -y]);
unary!(conj, [x, y], [x, -y]);
unary!(log, z, logarithm(z));
unary!(log10, z, {
    let value = logarithm(z);
    value.map(|x| T::round(x.into() * std::f64::consts::LOG10_E))
});
unary!(sqrt, z, power(z, [T::round(0.5), T::from(0)]));
unary!(exp, [x, y], cartesian(T::round(x.into().exp()), y));
unary!(tan, z, tangent(z));
unary!(tanh, [x, y], {
    let [real, imag] = tangent([-y, x]);
    [imag, -real]
});
unary!(
    cos,
    [x, y],
    [
        T::round(x.into().cos() * y.into().cosh()),
        T::round(-x.into().sin() * y.into().sinh()),
    ]
);
unary!(
    sin,
    [x, y],
    [
        T::round(x.into().sin() * y.into().cosh()),
        T::round(x.into().cos() * y.into().sinh()),
    ]
);
unary!(
    cosh,
    [x, y],
    [
        T::round(x.into().cosh() * y.into().cos()),
        T::round(x.into().sinh() * y.into().sin()),
    ]
);
unary!(
    sinh,
    [x, y],
    [
        T::round(x.into().sinh() * y.into().cos()),
        T::round(x.into().cosh() * y.into().sin()),
    ]
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Debug;
    use std::mem::transmute;

    #[derive(Clone, Copy)]
    struct Class(u32, char);
    impl Class {
        fn lookup(self, sym: &str) -> *const () {
            let dll = format!("msvcp{}.dll", self.0);
            crate::lookup(&dll, sym).unwrap_or_else(|| panic!("missing {dll}!{sym}"))
        }
        fn class(self) -> String {
            format!("?$complex@{}@std@@", self.1)
        }
        fn base(self) -> String {
            let Self(v, t) = self;
            if v == 60 {
                format!("?$_Complex_base@{t}@std@@")
            } else {
                let c = match t {
                    'M' => "float",
                    'N' => "double",
                    _ => "ldouble",
                };
                format!("?$_Complex_base@{t}U_C_{c}_complex@@@std@@")
            }
        }

        // VC6 exports template and ordinary overloads side by side.
        fn operators(self, op: &str, tail: &str) -> Vec<*const ()> {
            let Self(v, t) = self;
            let mut entries = vec![self.lookup(&format!("??$?{op}{t}@std@@{tail}"))];
            if v == 60 {
                entries.push(self.lookup(&format!("??{op}std@@{tail}")));
            }
            entries
        }
        fn math(self, op: &str, tail: &str) -> Vec<*const ()> {
            let Self(v, t) = self;
            let mut entries = vec![self.lookup(&format!("??${op}@{t}@std@@{tail}"))];
            if v == 60 {
                let tail = tail.replacen("@0@", "@1@", 1).replace("V10@", "V21@");
                entries.push(self.lookup(&format!("??${op}@{t}@std@@{tail}")));
                entries.push(self.lookup(&format!("?{op}@std@@{tail}")));
            }
            entries
        }
    }

    fn pair<T: Real>(a: f64, b: f64) -> Pair<T> {
        [T::round(a), T::round(b)]
    }
    unsafe fn check<T: Real + Debug>(out: *const Pair<T>, expected: [f64; 2]) {
        let got = out.read_unaligned().map(Into::<f64>::into);
        let tolerance = if size_of::<T>() == 4 { 2e-6 } else { 5e-13 };
        for i in 0..2 {
            assert!(
                (got[i] - expected[i]).abs() < tolerance,
                "{got:?} expected {expected:?}"
            );
        }
    }

    unsafe fn class_cases<T: Real + Debug>(c: Class) {
        let Class(v, t) = c;
        let class = c.class();
        let base = c.base();
        let mut storage = [0xa5u8; 18];
        let this = storage.as_mut_ptr().add(1).cast::<Pair<T>>();
        let mut source = [0u8; 18];
        let re = source.as_mut_ptr().add(1).cast::<T>();
        let im = re.add(1);
        re.write_unaligned(T::from(3));
        im.write_unaligned(T::from(4));
        let zero: unsafe extern "win64" fn(*mut Pair<T>) -> *mut Pair<T> =
            transmute(c.lookup(&format!("??_F{class}QEAAXXZ")));
        assert_eq!(zero(this), this);
        check(this, [0., 0.]);
        for name in [&class, &base] {
            let ctor: unsafe extern "win64" fn(*mut Pair<T>, *const T, *const T) -> *mut Pair<T> =
                transmute(c.lookup(&format!("??0{name}QEAA@AEB{t}0@Z")));
            let assign: unsafe extern "win64" fn(*mut Pair<T>, *const Pair<T>) -> *mut Pair<T> =
                transmute(c.lookup(&format!("??4{name}QEAAAEAV01@AEBV01@@Z")));
            assert_eq!(ctor(this, re, im), this);
            check(this, [3., 4.]);
            assert_eq!(assign(this, this), this);
            check(this, [3., 4.]);
        }
        for (field, initial) in [("real", 3u8), ("imag", 4u8)] {
            let get: unsafe extern "win64" fn(*const Pair<T>) -> T =
                transmute(c.lookup(&format!("?{field}@{base}QEBA{t}XZ")));
            let set: unsafe extern "win64" fn(*mut Pair<T>, *const T) -> T =
                transmute(c.lookup(&format!("?{field}@{base}QEAA{t}AEB{t}@Z")));
            assert_eq!(get(this), T::from(initial));
            assert_eq!(set(this, &T::from(5)), T::from(5));
            assert_eq!(get(this), T::from(5));
        }
        let assign: unsafe extern "win64" fn(*mut Pair<T>, *const T) -> *mut Pair<T> =
            transmute(c.lookup(&format!("??4{class}QEAAAEAV01@AEB{t}@Z")));
        assert_eq!(assign(this, re), this);
        check(this, [3., 0.]);
        for (other, unit) in [('M', "float"), ('N', "double"), ('O', "ldouble")] {
            let mut tails = Vec::new();
            if t != other {
                tails.push(format!("V?$complex@{other}@1@@Z"));
            }
            if v >= 80 && (other == t || (v == 90 && other > t)) {
                tails.push(format!("U_C_{unit}_complex@@@Z"));
            }
            for tail in tails {
                let ctor = c.lookup(&format!("??0{class}QEAA@AEB{tail}"));
                if other == 'M' {
                    let convert: unsafe extern "win64" fn(
                        *mut Pair<T>,
                        *const [f32; 2],
                    ) -> *mut Pair<T> = transmute(ctor);
                    assert_eq!(convert(this, &[1.25, -7.5]), this);
                } else {
                    let convert: unsafe extern "win64" fn(
                        *mut Pair<T>,
                        *const [f64; 2],
                    ) -> *mut Pair<T> = transmute(ctor);
                    assert_eq!(convert(this, &[1.25, -7.5]), this);
                }
                check(this, [1.25, -7.5]);
            }
        }
        assert_eq!(storage[0], 0xa5);
        assert_eq!(storage[1 + size_of::<Pair<T>>()], 0xa5);
    }

    #[test]
    fn class_layout_conversions_and_property_return_types() {
        unsafe {
            for v in [60, 80, 90] {
                class_cases::<f32>(Class(v, 'M'));
                class_cases::<f64>(Class(v, 'N'));
                class_cases::<f64>(Class(v, 'O'));
            }
        }
    }

    type Unary<T> = unsafe extern "win64" fn(*mut Pair<T>, *const Pair<T>) -> *mut Pair<T>;
    type Binary<T, L, R> =
        unsafe extern "win64" fn(*mut Pair<T>, *const L, *const R) -> *mut Pair<T>;
    type Compound<T, R> = unsafe extern "win64" fn(*mut Pair<T>, *const R) -> *mut Pair<T>;

    unsafe fn arithmetic<T: Real + Debug>(c: Class) {
        let Class(v, t) = c;
        let class = c.class();
        let base = if v == 60 { c.base() } else { c.class() };
        let value = format!("YA?AV?$complex@{t}@0@");
        let left = pair::<T>(3., 4.);
        let right = pair::<T>(2., -1.);
        let scalar = T::from(2);
        let mut storage = [0xccu8; 18];
        let out = storage.as_mut_ptr().add(1).cast::<Pair<T>>();
        for (op, code, cc, cs, sc) in [
            ("D", "X", [10., 5.], [6., 8.], [6., 8.]),
            ("G", "Z", [1., 5.], [1., 4.], [-1., -4.]),
            ("H", "Y", [5., 3.], [5., 4.], [5., 4.]),
            ("K", "_0", [0.4, 2.2], [1.5, 2.], [0.24, -0.32]),
        ] {
            for p in c.operators(op, &format!("{value}AEBV10@0@Z")) {
                let f: Binary<T, Pair<T>, Pair<T>> = transmute(p);
                assert_eq!(f(out, &left, &right), out);
                check(out, cc);
                if op == "K" {
                    f(out, &left, &pair(0., 0.));
                    assert!(out
                        .read_unaligned()
                        .iter()
                        .all(|x| Into::<f64>::into(*x).is_nan()));
                }
            }
            for p in c.operators(op, &format!("{value}AEBV10@AEB{t}@Z")) {
                let f: Binary<T, Pair<T>, T> = transmute(p);
                assert_eq!(f(out, &left, &scalar), out);
                check(out, cs);
            }
            for p in c.operators(op, &format!("{value}AEB{t}AEBV10@@Z")) {
                let f: Binary<T, T, Pair<T>> = transmute(p);
                assert_eq!(f(out, &scalar, &left), out);
                check(out, sc);
            }
            let compound = if v == 60 {
                let tail = format!("YAAEAV?$complex@{t}@0@AEAV10@AEBV10@@Z");
                vec![
                    c.lookup(&format!("??$?{code}{t}{t}@std@@{tail}")),
                    c.lookup(&format!("??{code}std@@{tail}")),
                ]
            } else {
                vec![c.lookup(&format!("??{code}{class}QEAAAEAV01@AEBV01@@Z"))]
            };
            for p in compound {
                let f: Compound<T, Pair<T>> = transmute(p);
                out.write_unaligned(left);
                assert_eq!(f(out, &right), out);
                check(out, cc);
                if op == "D" {
                    out.write_unaligned(left);
                    f(out, out);
                    check(out, [-7., 24.]);
                }
            }
            let f: Compound<T, T> =
                transmute(c.lookup(&format!("??{code}{base}QEAAAEAV01@AEB{t}@Z")));
            out.write_unaligned(left);
            assert_eq!(f(out, &scalar), out);
            check(out, cs);
        }
        for (op, expect) in [("G", [-3., -4.]), ("H", [3., 4.])] {
            for p in c.operators(op, &format!("{value}AEBV10@@Z")) {
                let f: Unary<T> = transmute(p);
                assert_eq!(f(out, &left), out);
                check(out, expect);
            }
        }
        let exactly_two = pair::<T>(2., -0.);
        for (op, eq) in [("8", 1), ("9", 0)] {
            for p in c.operators(op, &format!("YA_NAEBV?$complex@{t}@0@0@Z")) {
                let f: unsafe extern "win64" fn(*const Pair<T>, *const Pair<T>) -> u8 =
                    transmute(p);
                assert_eq!(f(&left, &left), eq);
                assert_ne!(f(&left, &right), eq);
            }
            for p in c.operators(op, &format!("YA_NAEBV?$complex@{t}@0@AEB{t}@Z")) {
                let f: unsafe extern "win64" fn(*const Pair<T>, *const T) -> u8 = transmute(p);
                assert_eq!(f(&exactly_two, &scalar), eq);
                assert_ne!(f(&right, &scalar), eq);
            }
            for p in c.operators(op, &format!("YA_NAEB{t}AEBV?$complex@{t}@0@@Z")) {
                let f: unsafe extern "win64" fn(*const T, *const Pair<T>) -> u8 = transmute(p);
                assert_eq!(f(&scalar, &exactly_two), eq);
                assert_ne!(f(&scalar, &right), eq);
            }
        }
        assert_eq!(storage[0], 0xcc);
        assert_eq!(storage[1 + size_of::<Pair<T>>()], 0xcc);
    }

    #[test]
    fn arithmetic_scalar_orders_compound_aliases_and_zero_divisor() {
        unsafe {
            for v in [60, 80, 90] {
                arithmetic::<f32>(Class(v, 'M'));
                arithmetic::<f64>(Class(v, 'N'));
                arithmetic::<f64>(Class(v, 'O'));
            }
        }
    }

    unsafe fn math_cases<T: Real + Debug>(c: Class) {
        let Class(v, t) = c;
        let value = format!("YA?AV?$complex@{t}@0@");
        let z = pair::<T>(0.5, -1.25);
        let p = pair::<T>(0.75, 0.125);
        let mut storage = [0xcdu8; 18];
        let out = storage.as_mut_ptr().add(1).cast::<Pair<T>>();
        let mut scale = [0xcdu8; 6];
        let exponent = scale.as_mut_ptr().add(1).cast::<i32>();
        for (name, expected) in [
            ("abs", 1.346291201783626),
            ("arg", -1.1902899496825317),
            ("real", 0.5),
            ("imag", -1.25),
            ("norm", 1.8125),
        ] {
            for ptr in c.math(name, &format!("YA{t}AEBV?$complex@{t}@0@@Z")) {
                let f: unsafe extern "win64" fn(*const Pair<T>) -> T = transmute(ptr);
                let result: f64 = f(&z).into();
                let tolerance = if size_of::<T>() == 4 { 2e-6 } else { 5e-13 };
                assert!((result - expected).abs() < tolerance);
            }
        }
        for ptr in c.math("_Fabs", &format!("YA{t}AEBV?$complex@{t}@0@PEAH@Z")) {
            let f: unsafe extern "win64" fn(*const Pair<T>, *mut i32) -> T = transmute(ptr);
            for (arg, result, s) in [(0.5, 2., -2), (0., 0., 0), (5., 1.25, 2)] {
                assert_eq!(f(&pair(arg, 0.), exponent), T::round(result));
                assert_eq!(exponent.read_unaligned(), s);
            }
            assert!(Into::<f64>::into(f(&pair(f64::NAN, 1.), exponent)).is_nan());
            assert_eq!(exponent.read_unaligned(), 0);
        }
        // Independent complex-valued reference points for z = 1/2 - 5i/4.
        for (op, expected) in [
            ("conj", [0.5, 1.25]),
            ("cos", [1.6572478640539148, 0.7680009178735728]),
            ("cosh", [0.355565683247121, -0.49451143013196674]),
            ("exp", [0.5198786860084937, -1.5646111274988195]),
            ("log", [0.2973535538733464, -1.1902899496825317]),
            ("log10", [0.12913900762151564, -0.5169363570120227]),
            ("sin", [0.9053586344209573, -1.4058162504314684]),
            ("sinh", [0.16431300276137265, -1.0700996973668526]),
            ("sqrt", [0.9608046632337985, -0.6504964265019547]),
            ("tan", [0.1261085664842344, -0.906724804319431]),
            ("tanh", [1.5839635482844239, -0.8066346988510739]),
        ] {
            if v == 60 && matches!(op, "tan" | "tanh") {
                continue;
            }
            for ptr in c.math(op, &format!("{value}AEBV10@@Z")) {
                let f: Unary<T> = transmute(ptr);
                assert_eq!(f(out, &z), out);
                check(out, expected);
                if op == "sqrt" {
                    f(out, &pair(-4., -0.));
                    check(out, [0., -2.]);
                }
            }
        }
        for ptr in c.math("polar", &format!("{value}AEB{t}0@Z")) {
            let f: Binary<T, T, T> = transmute(ptr);
            assert_eq!(f(out, &p[0], &p[1]), out);
            check(out, [0.7441482504219967, 0.09350605003892076]);
        }
        for ptr in c.math("polar", &format!("{value}AEB{t}@Z")) {
            let f: Compound<T, T> = transmute(ptr);
            assert_eq!(f(out, &p[0]), out);
            check(out, [0.75, 0.]);
        }
        for ptr in c.math("pow", &format!("{value}AEBV10@0@Z")) {
            let f: Binary<T, Pair<T>, Pair<T>> = transmute(ptr);
            assert_eq!(f(out, &z, &p), out);
            check(out, [0.9511430258504735, -1.0949097464349893]);
        }
        for ptr in c.math("pow", &format!("{value}AEBV10@AEB{t}@Z")) {
            let f: Binary<T, Pair<T>, T> = transmute(ptr);
            assert_eq!(f(out, &z, &p[0]), out);
            check(out, [0.7840218887339787, -0.9733491272531862]);
        }
        for ptr in c.math("pow", &format!("{value}AEB{t}AEBV10@@Z")) {
            let f: Binary<T, T, Pair<T>> = transmute(ptr);
            assert_eq!(f(out, &p[0], &z), out);
            check(out, [0.8106316016679981, 0.3047563065420895]);
        }
        for ptr in c.math("pow", &format!("{value}AEBV10@H@Z")) {
            let f: unsafe extern "win64" fn(*mut Pair<T>, *const Pair<T>, i32) -> *mut Pair<T> =
                transmute(ptr);
            assert_eq!(f(out, &z, -3), out);
            check(out, [-0.37262700397720283, -0.17056869900364918]);
            f(out, &pair(1., 0.), i32::MIN);
            check(out, [1., 0.]);
        }
        assert_eq!(storage[0], 0xcd);
        assert_eq!(storage[1 + size_of::<Pair<T>>()], 0xcd);
        assert_eq!((scale[0], scale[5]), (0xcd, 0xcd));
    }

    #[test]
    fn scalar_and_class_returns_powers_polar_and_transcendentals() {
        unsafe {
            for v in [60, 80, 90] {
                math_cases::<f32>(Class(v, 'M'));
                math_cases::<f64>(Class(v, 'N'));
                math_cases::<f64>(Class(v, 'O'));
            }
        }
    }

    unsafe fn exceptional<T: Real + Debug>(c: Class) {
        let Class(v, t) = c;
        let value = format!("YA?AV?$complex@{t}@0@");
        let mut storage = [0x5au8; 34];
        let src = storage.as_mut_ptr().add(1).cast::<Pair<T>>();
        let out = src.add(1);
        let as_f64 = |p: *const Pair<T>| p.read_unaligned().map(Into::<f64>::into);
        let div: Binary<T, Pair<T>, Pair<T>> =
            transmute(c.operators("K", &format!("{value}AEBV10@0@Z"))[0]);
        // Squaring either of these denominators in the guest precision
        // would overflow. Exercise both quotient branches with odd addresses.
        let a = if size_of::<T>() == 4 { 1e25 } else { 1e175 };
        src.write_unaligned(pair(a, -2. * a));
        for denom in [pair(a, 2. * a), pair(2. * a, a)] {
            div(out, src, &denom);
            check(
                out,
                if denom[0] == T::round(a) {
                    [-0.6, -0.8]
                } else {
                    [0., -1.]
                },
            );
        }
        div(out, src, &pair(f64::NAN, 1.));
        assert!(as_f64(out).into_iter().all(f64::is_nan));

        let unary =
            |name: &str| -> Unary<T> { transmute(c.math(name, &format!("{value}AEBV10@@Z"))[0]) };
        src.write_unaligned(pair(-0., -0.));
        assert_eq!(unary("log")(out, src), out);
        let [re, im] = as_f64(out);
        assert_eq!(re, f64::NEG_INFINITY);
        assert_eq!(im, T::round(-std::f64::consts::PI).into());
        src.write_unaligned(pair(0., -0.));
        unary("sqrt")(out, src);
        assert_eq!(as_f64(out).map(f64::to_bits), [0, (-0.0f64).to_bits()]);
        src.write_unaligned(pair(1000., 0.));
        unary("exp")(out, src);
        let [re, im] = as_f64(out);
        // Wine first rounds exp(real) to T and then multiplies by each
        // trigonometric factor. Overflow multiplied by zero is NaN.
        assert_eq!(re, f64::INFINITY);
        assert!(im.is_nan());
        if v >= 80 {
            src.write_unaligned(pair(0., f64::INFINITY));
            unary("tan")(out, src);
            let [re, im] = as_f64(out);
            assert_eq!(re, 0.);
            assert!(im.is_nan());
        }
        src.write_unaligned(pair(f64::INFINITY, 1.));
        let f: unsafe extern "win64" fn(*const Pair<T>, *mut i32) -> T =
            transmute(c.math("_Fabs", &format!("YA{t}AEBV?$complex@{t}@0@PEAH@Z"))[0]);
        let mut scale = 0;
        assert_eq!(Into::<f64>::into(f(src, &mut scale)), f64::INFINITY);
        assert_eq!(scale, 2);
        assert_eq!(storage[0], 0x5a);
        assert_eq!(storage[1 + 2 * size_of::<Pair<T>>()], 0x5a);
    }

    #[test]
    fn odd_input_and_result_stores_preserve_ieee_special_values() {
        unsafe {
            for v in [60, 80, 90] {
                exceptional::<f32>(Class(v, 'M'));
                exceptional::<f64>(Class(v, 'N'));
                exceptional::<f64>(Class(v, 'O'));
            }
        }
    }
}
