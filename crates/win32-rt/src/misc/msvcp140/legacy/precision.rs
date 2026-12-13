// SPDX-License-Identifier: LGPL-2.1-or-later
// Interfaces: Wine 12.0-rc2 dlls/msvcp{110,120}/*.spec, Microsoft STL
// stl/src/xmath.hpp. Arithmetic reference: stl/src/xxxprec.hpp and
// xxxdtent.hpp, Copyright Microsoft Corporation, Apache-2.0 WITH LLVM-exception.
// The older VC11/12 Win64 ABI uses three accumulator words for _Dtento.

//! Variable-precision floating point in a descending series of binary
//! words. Each ordinary word holds half of a native mantissa. A zero
//! terminates the series, so storage beyond the terminator can be stale.
//! Keep guest loads unaligned and never use a wider Rust slice for them.

use std::ptr;

trait Word: Copy {
    const BITS: i32;
    fn round(n: f64) -> Self;
    fn value(self) -> f64;
    fn sticky(self) -> Self;
    unsafe fn scale(self, power: i32) -> Self;
}

impl Word for f64 {
    const BITS: i32 = 26;
    fn round(n: f64) -> Self {
        n
    }
    fn value(self) -> f64 {
        self
    }
    fn sticky(self) -> Self {
        Self::from_bits(self.to_bits() | 1)
    }
    unsafe fn scale(self, power: i32) -> Self {
        super::ldexp(self, power)
    }
}

impl Word for f32 {
    const BITS: i32 = 12;
    fn round(n: f64) -> Self {
        n as Self
    }
    fn value(self) -> f64 {
        f64::from(self)
    }
    fn sticky(self) -> Self {
        Self::from_bits(self.to_bits() | 1)
    }
    unsafe fn scale(self, power: i32) -> Self {
        super::ldexpf(self, power)
    }
}

// Number of bits needed to place the binary point immediately to
// the left of a finite nonzero value's leading one. A cast from f32
// to f64 is exact, even for subnormal f32 inputs.
fn exponent(x: f64) -> i32 {
    let bits = x.abs().to_bits();
    let biased = (bits >> 52) as i32;
    if biased != 0 {
        biased - 1022
    } else {
        64 - bits.leading_zeros() as i32 - 1074
    }
}

fn leading(x: f64, bits: i32) -> f64 {
    let width = if x.is_subnormal() {
        exponent(x) + 1074
    } else {
        53
    };
    let clear = (width - bits).max(0);
    f64::from_bits(x.to_bits() & (u64::MAX << clear))
}

#[derive(Clone, Copy)]
struct Series<T> {
    data: *mut T,
    n: usize,
}

impl<T: Word> Series<T> {
    fn new(data: *mut T, n: i32) -> Self {
        Self {
            data,
            n: if data.is_null() { 0 } else { n.max(0) as usize },
        }
    }

    unsafe fn at(self, i: usize) -> f64 {
        debug_assert!(i < self.n);
        self.data.add(i).read_unaligned().value()
    }

    unsafe fn store(self, i: usize, x: f64) {
        debug_assert!(i < self.n);
        self.data.add(i).write_unaligned(T::round(x));
    }

    unsafe fn terminate(self, i: usize) {
        if i < self.n {
            self.store(i, 0.0);
        }
    }

    unsafe fn set(self, x: f64) {
        if self.n == 0 {
            return;
        }
        if self.n == 1 || x == 0.0 || !x.is_finite() {
            self.store(0, x);
            if !x.is_finite() {
                self.terminate(1);
            }
            return;
        }
        let first = leading(x, T::BITS);
        let tail = x - first;
        self.store(0, first);
        if self.n > 2 && T::BITS == 26 && tail != 0.0 {
            let second = leading(tail, T::BITS);
            self.store(1, second);
            self.store(2, tail - second);
            if tail != second {
                self.terminate(3);
            }
        } else {
            self.store(1, tail);
            self.terminate(2);
        }
    }

    unsafe fn total(self, legacy: bool) -> T {
        if self.n == 0 {
            return T::round(0.0);
        }
        let first = self.data.read_unaligned();
        let a = first.value();
        if self.n == 1 || a == 0.0 {
            return first;
        }
        let b = self.at(1);
        if b == 0.0 {
            return first;
        }
        let top = T::round(a + b);
        if self.n == 2 || self.at(2) == 0.0 {
            return top;
        }
        let mut low = self.data.add(2).read_unaligned();
        // A nonzero fourth term is a sticky rounding bit. VC11 updates
        // the third word, while VC12 uses a local copy. A three-word
        // caller never grants permission to read an adjacent fourth word.
        if self.n >= 4 && self.at(3) != 0.0 {
            low = low.sticky();
            if legacy {
                self.data.add(2).write_unaligned(low);
            }
        }
        if T::round(top.value() - a).value() == b {
            T::round(top.value() + low.value())
        } else {
            T::round(a + T::round(b + low.value()).value())
        }
    }

    unsafe fn erase(self, index: usize) {
        let mut dst = index;
        while dst + 1 < self.n {
            let next = self.at(dst + 1);
            self.store(dst, next);
            if next == 0.0 {
                return;
            }
            dst += 1;
        }
        self.store(dst, 0.0);
    }

    unsafe fn insert(self, index: usize, x: f64) {
        let mut displaced = x;
        for i in index..self.n {
            let previous = self.at(i);
            self.store(i, displaced);
            if previous == 0.0 {
                self.terminate(i + 1);
                break;
            }
            displaced = previous;
        }
    }

    // Insert one half-mantissa number. Non-overlapping terms stay in
    // signed form. A carry crossing the preceding term's weight must
    // be folded back into that term before processing the remainder.
    unsafe fn add(self, mut x: f64) {
        if self.n == 0 || x == 0.0 {
            return;
        }
        let head = self.at(0);
        if !x.is_finite() {
            if x.is_nan() || head.is_finite() {
                self.store(0, x);
                self.terminate(1);
            } else if head == -x {
                invalid();
                self.store(0, f64::NAN);
                self.terminate(1);
            }
            return;
        }
        let mut i = 0;
        while i < self.n {
            let v = self.at(i);
            if !v.is_finite() {
                break;
            }
            if v == 0.0 {
                if x != 0.0 {
                    self.store(i, x);
                    self.terminate(i + 1);
                }
                break;
            }
            let sum = if x == 0.0 {
                v
            } else {
                let distance = exponent(v) - exponent(x);
                if distance >= T::BITS {
                    i += 1;
                    continue;
                }
                if distance <= -T::BITS {
                    self.insert(i, x);
                    x
                } else {
                    T::round(v + x).value()
                }
            };
            if sum == 0.0 {
                self.erase(i);
                x = 0.0;
                continue;
            }
            if !sum.is_finite() {
                self.store(i, sum);
                self.terminate(i + 1);
                break;
            }
            if i > 0 {
                let carry_bits = exponent(sum) - exponent(self.at(i - 1)) + T::BITS;
                if carry_bits > 0 {
                    x = leading(sum, carry_bits);
                    if x == sum {
                        self.erase(i);
                    } else {
                        self.store(i, sum - x);
                    }
                    i -= 1;
                    continue;
                }
            }
            if i + 1 == self.n {
                self.store(i, sum);
                break;
            }
            let part = leading(sum, T::BITS);
            self.store(i, part);
            x = sum - part;
            i += 1;
        }
    }

    unsafe fn add_series(self, other: *const T, count: i32, subtract: bool) {
        if other.is_null() || self.n == 0 {
            return;
        }
        for i in 0..count.max(0) as usize {
            let value = other.add(i).read_unaligned().value();
            if value == 0.0 {
                break;
            }
            self.add(if subtract { -value } else { value });
        }
    }

    unsafe fn scale(self, power: i32) {
        for i in 0..self.n {
            let p = self.data.add(i);
            let v = p.read_unaligned().scale(power);
            p.write_unaligned(v);
            if v.value() == 0.0 {
                break;
            }
        }
    }

    unsafe fn multiply(self, factor: f64) {
        if self.n == 0 {
            return;
        }
        let first = T::round(self.at(0) * factor).value();
        if !first.is_finite() || first == 0.0 {
            if first.is_nan() {
                invalid();
            }
            self.set(first);
            return;
        }
        // A product of two half mantissas fits a single full-precision
        // register. Gather only live terms before rebuilding the sum.
        let mut terms = Vec::new();
        for i in 0..self.n {
            let v = self.at(i);
            if v == 0.0 {
                break;
            }
            let term = T::round(v * factor).value();
            if term == 0.0 {
                break;
            }
            terms.push(term);
        }
        self.store(0, 0.0);
        for product in terms {
            let part = leading(product, T::BITS);
            self.add(part);
            self.add(product - part);
        }
    }

    unsafe fn copy_from(self, other: *const T) {
        if self.n > 0 && !other.is_null() {
            ptr::copy(
                other.cast::<u8>(),
                self.data.cast::<u8>(),
                self.n * size_of::<T>(),
            );
        }
    }

    // Multiplication accepts two caller-provided scratch banks. Avoid
    // touching either when the multiplier consists of a single word.
    unsafe fn product(self, other: *const T, count: i32, scratch: *mut T) -> bool {
        if self.n == 0 || count <= 0 {
            return true;
        }
        if other.is_null() {
            return false;
        }
        let first = other.read_unaligned().value();
        if first == 0.0 || count == 1 || other.add(1).read_unaligned().value() == 0.0 {
            self.multiply(first);
            return true;
        }
        if scratch.is_null() {
            return false;
        }
        let original = Self {
            data: scratch,
            n: self.n,
        };
        let tmp = Self {
            data: scratch.add(self.n),
            n: self.n,
        };
        original.copy_from(self.data);
        // Squaring may use the destination as the multiplier.
        let q = if ptr::eq(other, self.data) && count as usize <= self.n {
            original.data.cast_const()
        } else {
            other
        };
        self.multiply(first);
        for i in 1..count as usize {
            let term = q.add(i).read_unaligned().value();
            if term == 0.0 {
                break;
            }
            tmp.copy_from(original.data);
            tmp.multiply(term);
            self.add_series(tmp.data, self.n as i32, false);
        }
        true
    }

    // Refine a reciprocal or inverse square root by doubling the number
    // of accurate words on each iteration. VC11 and VC12 both supply
    // four banks: correction, saved factor, and a multiplication pair.
    unsafe fn refine(self, scratch: *mut T, root: bool) -> bool {
        if self.n == 0 {
            return true;
        }
        let x = self.at(0);
        if x.is_nan() {
            return true;
        }
        if root && x < 0.0 {
            invalid();
            self.set(f64::NAN);
            return true;
        }
        if x == 0.0 || x.is_infinite() {
            if !root {
                self.set(if x == 0.0 { f64::INFINITY } else { 0.0 });
            }
            return true;
        }
        if scratch.is_null() {
            return false;
        }
        let n = self.n as i32;
        let a = Self::new(scratch, n);
        let b = Self::new(scratch.add(self.n), n);
        let work = scratch.add(2 * self.n);
        let base = if self.n > 1 {
            T::round(x + self.at(1)).value()
        } else {
            x
        };
        if root {
            let guess = T::round(1.0 / T::round(base.sqrt()).value());
            b.set(guess.value());
            let mut done = 2;
            while done < self.n {
                // b <- b (3 - x b²) / 2
                a.copy_from(b.data);
                a.multiply(-0.5);
                a.product(self.data, n, work);
                a.product(b.data, n, work);
                a.add(1.5);
                b.product(a.data, n, work);
                done *= 2;
            }
            self.product(b.data, n, work);
        } else {
            b.copy_from(self.data);
            b.multiply(-1.0);
            self.set(T::round(1.0 / base).value());
            let mut done = 1;
            while done < self.n {
                // y <- y + y (1 - x y)
                a.copy_from(self.data);
                a.product(b.data, n, work);
                a.add(1.0);
                a.product(self.data, n, work);
                self.add_series(a.data, n, false);
                done *= 2;
            }
        }
        true
    }
}

unsafe fn invalid() {
    crate::ucrt::runtime::msvcr120_feraiseexcept(0x10);
}

unsafe fn decimal<T: Word>(p: *mut T, power: i32, error: *mut i32) -> T {
    let acc = Series::new(p, 3);
    if acc.n == 0 || power == 0 || acc.at(0) == 0.0 {
        return acc.total(false);
    }
    let mut x = [T::round(0.0); 3];
    let factor = Series::new(x.as_mut_ptr(), 3);
    let mut scratch = [T::round(0.0); 6];
    if power > 0 {
        factor.set(10.0);
    } else {
        // Generate three base-2^BITS digits of 1/10 by long division.
        let mut rem = 1u64;
        for i in 0..3 {
            rem <<= T::BITS;
            let component = (rem / 10) as f64;
            factor.store(i, super::ldexp(component, -((i + 1) as i32) * T::BITS));
            rem %= 10;
        }
    }
    let mut n = power.unsigned_abs();
    while n != 0 {
        if n & 1 != 0 {
            acc.product(factor.data, 3, scratch.as_mut_ptr());
        }
        n >>= 1;
        if n != 0 {
            factor.product(factor.data, 3, scratch.as_mut_ptr());
        }
    }
    let result = acc.total(false);
    if result.value() == 0.0 || result.value().is_infinite() {
        crate::ucrt::errno::_set_errno(34);
        if !error.is_null() {
            error.write_unaligned(error.read_unaligned() | 1);
        }
    }
    result
}

macro_rules! exports {
    ($module:ident,$t:ty) => {
        pub(in crate::misc) mod $module {
            use super::{Series, Word};
            use std::ptr::null_mut;

            pub(in crate::misc) unsafe extern "win64" fn setw(
                p: *mut $t,
                n: i32,
                x: $t,
            ) -> *mut $t {
                Series::new(p, n).set(x.value());
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn setn(
                p: *mut $t,
                n: i32,
                x: i32,
            ) -> *mut $t {
                let dst = Series::new(p, n);
                if <$t as Word>::BITS == 12 {
                    // Avoid converting all 32 bits to a single float.
                    dst.set(f64::from(x / 10000));
                    dst.multiply(10000.0);
                    dst.add(f64::from(x % 10000));
                } else {
                    dst.set(f64::from(x));
                }
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn addh(
                p: *mut $t,
                n: i32,
                x: $t,
            ) -> *mut $t {
                Series::new(p, n).add(x.value());
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn mulh(
                p: *mut $t,
                n: i32,
                x: $t,
            ) -> *mut $t {
                Series::new(p, n).multiply(x.value());
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn movx(
                p: *mut $t,
                n: i32,
                q: *const $t,
            ) -> *mut $t {
                if n > 0 && q.is_null() {
                    return null_mut();
                }
                Series::new(p, n).copy_from(q);
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn addx(
                p: *mut $t,
                n: i32,
                q: *const $t,
                m: i32,
            ) -> *mut $t {
                if m > 0 && n > 0 && q.is_null() {
                    return null_mut();
                }
                Series::new(p, n).add_series(q, m, false);
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn subx(
                p: *mut $t,
                n: i32,
                q: *const $t,
                m: i32,
            ) -> *mut $t {
                if m > 0 && n > 0 && q.is_null() {
                    return null_mut();
                }
                Series::new(p, n).add_series(q, m, true);
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn ldexpx(
                p: *mut $t,
                n: i32,
                power: i32,
            ) -> *mut $t {
                Series::new(p, n).scale(power);
                p
            }
            pub(in crate::misc) unsafe extern "win64" fn mulx(
                p: *mut $t,
                n: i32,
                q: *const $t,
                m: i32,
                tmp: *mut $t,
            ) -> *mut $t {
                if Series::new(p, n).product(q, m, tmp) {
                    p
                } else {
                    null_mut()
                }
            }
            pub(in crate::misc) unsafe extern "win64" fn invx(
                p: *mut $t,
                n: i32,
                tmp: *mut $t,
            ) -> *mut $t {
                if Series::new(p, n).refine(tmp, false) {
                    p
                } else {
                    null_mut()
                }
            }
            pub(in crate::misc) unsafe extern "win64" fn sqrtx(
                p: *mut $t,
                n: i32,
                tmp: *mut $t,
            ) -> *mut $t {
                if Series::new(p, n).refine(tmp, true) {
                    p
                } else {
                    null_mut()
                }
            }
            pub(in crate::misc) unsafe extern "win64" fn getw110(p: *mut $t, n: i32) -> $t {
                Series::new(p, n).total(true)
            }
            pub(in crate::misc) unsafe extern "win64" fn getw120(p: *const $t, n: i32) -> $t {
                Series::new(p.cast_mut(), n).total(false)
            }
            pub(in crate::misc) unsafe extern "win64" fn dtento(
                p: *mut $t,
                n: i32,
                error: *mut i32,
            ) -> $t {
                super::decimal(p, n, error)
            }

            crate::win64_bridge!(fn setw(*mut $t,i32,$t) -> *mut $t);
            crate::win64_bridge!(fn addh(*mut $t,i32,$t) -> *mut $t);
            crate::win64_bridge!(fn mulh(*mut $t,i32,$t) -> *mut $t);
            crate::win64_bridge!(fn getw110(*mut $t,i32) -> $t);
            crate::win64_bridge!(fn getw120(*const $t,i32) -> $t);
            crate::win64_bridge!(fn dtento(*mut $t,i32,*mut i32) -> $t);
        }
    };
}

exports!(double, f64);
exports!(single, f32);

#[cfg(test)]
mod tests {
    use super::{double as d, single as f};
    use crate::ucrt::{errno, runtime};
    use std::ptr::{null, null_mut};

    #[test]
    fn odd_series_addresses_preserve_cancelled_low_words_and_terminators() {
        unsafe {
            let mut storage = [0xa5u8; 34];
            let p = storage.as_mut_ptr().add(1).cast::<f64>();
            let tiny = 2.0f64.powi(-75);
            assert_eq!(d::setw(p, 4, 1.0), p);
            assert_eq!(d::addh(p, 4, tiny), p);
            assert_eq!(d::getw120(p, 4), 1.0);
            assert_eq!(d::subx(p, 4, &1.0, 1), p);
            assert_eq!(d::getw110(p, 4), tiny);
            assert_eq!(d::ldexpx(p, 4, 76), p);
            assert_eq!(p.read_unaligned(), 2.0);
            assert_eq!(d::mulh(p, 4, -0.5), p);
            assert_eq!(d::getw120(p, 4), -1.0);
            assert_eq!(d::setw(p, 1, 0.125), p);
            let prior = storage;
            assert_eq!(d::setw(p, 0, 4.0), p);
            assert_eq!(d::movx(p, 0, null()), p);
            assert_eq!(d::getw120(null(), 0), 0.0);
            assert_eq!(storage, prior);
            assert_eq!([storage[0], storage[33]], [0xa5; 2]);
        }
    }

    #[test]
    fn word_limit_and_sticky_rounding_are_version_sensitive() {
        unsafe {
            let mut a = [1.0, 2.0f64.powi(-27), 2.0f64.powi(-55), 2.0f64.powi(-82)];
            let p = a.as_mut_ptr();
            let before = a[2].to_bits();
            d::getw120(p, 4);
            assert_eq!(a[2].to_bits(), before);
            d::getw110(p, 3);
            assert_eq!(a[2].to_bits(), before);
            d::getw110(p, 4);
            assert_eq!(a[2].to_bits(), before | 1);

            // VC11/12 split the signed 32-bit input into two base-10000
            // pieces. The final half-word addition can itself round.
            let mut q = [0.0f32; 4];
            f::setn(q.as_mut_ptr(), 4, 29_288_967);
            assert_eq!(&q[..3], &[29_286_400.0, 2568.0, 0.0]);
            f::setn(q.as_mut_ptr(), 4, i32::MAX);
            assert_eq!(
                q.iter().map(|&v| f64::from(v)).sum::<f64>(),
                i32::MAX as f64
            );
        }
    }

    #[test]
    fn correction_iterations_use_the_supplied_scratch_without_writing_past_it() {
        unsafe {
            let mut work = [0xabu8; 194];
            let tmp = work.as_mut_ptr().add(1).cast::<f64>();
            let mut x = [0.; 6];
            let mut y = [0.; 6];
            let p = x.as_mut_ptr();
            let q = y.as_mut_ptr();
            for value in [2.0f64, 3.0, 17.0, 0.01, 1e-78, 1e73] {
                d::setw(p, 6, value);
                assert_eq!(d::movx(q, 6, p), q);
                assert_eq!(d::invx(p, 6, tmp), p);
                assert_eq!(d::getw120(p, 6), 1.0 / value);
                assert_eq!(d::mulx(q, 6, p, 6, tmp), q);
                assert_eq!(d::getw120(q, 6), 1.0);
                d::setw(p, 6, value);
                assert_eq!(d::sqrtx(p, 6, tmp), p);
                assert_eq!(d::getw120(p, 6), value.sqrt());
            }
            assert_eq!([work[0], work[193]], [0xab; 2]);
            assert!(d::invx(p, 6, null_mut()).is_null());
            assert!(d::mulx(p, 6, [1.0, 0.5].as_ptr(), 2, null_mut()).is_null());
            assert_eq!(d::mulx(p, 6, &2.0, 1, null_mut()), p);
        }
    }

    #[test]
    fn decimal_scales_three_words_and_merges_range_flags() {
        unsafe {
            let mut storage = [0u8; 6];
            let flags = storage.as_mut_ptr().add(1).cast::<i32>();
            flags.write_unaligned(0x20);
            let mut prior = 0;
            errno::_get_errno(&mut prior);
            let mut a = [0.0f64, 0.0, 0.0, 98.0];
            let p = a.as_mut_ptr();
            d::setn(p, 3, 125);
            assert_eq!(d::dtento(p, -2, flags), 1.25);
            assert_eq!(flags.read_unaligned(), 0x20);
            assert_eq!(d::dtento(p, 400, flags), f64::INFINITY);
            assert_eq!(flags.read_unaligned(), 0x21);
            let mut current = 0;
            errno::_get_errno(&mut current);
            assert_eq!(current, 34);
            errno::_set_errno(prior);
            assert_eq!(a[3], 98.0);
            assert_eq!([storage[0], storage[5]], [0; 2]);

            let old = runtime::fetestexcept(0x10);
            runtime::feclearexcept(0x10);
            d::setw(p, 3, -2.0);
            d::sqrtx(p, 3, null_mut());
            assert!(p.read_unaligned().is_nan());
            assert_eq!(runtime::fetestexcept(0x10), 0x10);
            runtime::feclearexcept(0x10);
            runtime::msvcr120_feraiseexcept(old);
        }
    }
}
