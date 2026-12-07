//! Keep the accumulator in a native floating-point register. Branch to the
//! interpreter's NaN correction only on an unordered result. FPCR is fixed
//! throughout each plan, so scalar MIN/MAX can share its flush decision.

use super::*;
use crate::emu::{cpu, denorm};

pub(super) trait Element: Copy {
    const BYTES: usize;
    const HIGH: u128;
    fn unpack(value: u128) -> Self;
    fn bits(self) -> u128;
    unsafe fn load(p: usize) -> Self;
    #[inline(always)]
    unsafe fn store(self, p: usize) {
        if Self::BYTES == 16 {
            unsafe { mem::store128_rel(p, self.bits()) }
        } else {
            unsafe { mem::store_rel(p, (Self::BYTES * 8) as u32, self.bits() as u64) }
        }
    }
    fn binary(self, op: u8, b: Self, flush: bool) -> Self;
}

macro_rules! scalar {
    ($ty:ty, $bits:ty, $double:expr, $nan:path, $width:literal) => {
        impl Element for $ty {
            const BYTES: usize = core::mem::size_of::<Self>();
            const HIGH: u128 = !(<$bits>::MAX as u128);

            #[inline(always)]
            fn unpack(value: u128) -> Self {
                Self::from_bits(value as $bits)
            }

            #[inline(always)]
            fn bits(self) -> u128 {
                self.to_bits() as u128
            }

            #[inline(always)]
            unsafe fn load(p: usize) -> Self {
                Self::from_bits(unsafe { mem::load_acq(p, <$bits>::BITS) } as $bits)
            }

            #[inline(always)]
            fn binary(self, op: u8, b: Self, flush: bool) -> Self {
                #[cold]
                #[inline(never)]
                fn fix(a: $ty, b: $ty, r: $ty) -> $ty {
                    $nan(a, b, r)
                }
                let r = match op {
                    0 => self + b,
                    1 => self - b,
                    2 => self * b,
                    3 => self / b,
                    _ => {
                        // Keep two independent extrema in separate scalar
                        // registers. SLP otherwise shuffles them into a
                        // vector and back on every dependent iteration.
                        // Equal and unordered both select the second input.
                        let selected: Self;
                        macro_rules! choose {
                            ($cc:literal) => {
                                unsafe {
                                    core::arch::asm!(
                                        concat!("fcmp {a:", $width, "}, {b:", $width, "}"),
                                        concat!("fcsel {v:", $width, "}, {a:", $width, "}, {b:", $width, "}, ", $cc),
                                        a = in(vreg) self, b = in(vreg) b,
                                        v = lateout(vreg) selected,
                                        options(nomem, nostack)
                                    )
                                }
                            };
                        }
                        if op == 4 { choose!("mi") } else { choose!("gt") }
                        return if flush {
                            Self::unpack(denorm::flush_lanes(selected.bits(), $double))
                        } else {
                            selected
                        };
                    }
                };
                if r.is_nan() {
                    fix(self, b, r)
                } else {
                    r
                }
            }
        }
    };
}

scalar!(f32, u32, false, cpu::x86_nan32, "s");
scalar!(f64, u64, true, cpu::x86_nan64, "d");

#[derive(Clone, Copy)]
pub(super) struct Packed<const DOUBLE: bool>(u128);

impl<const DOUBLE: bool> Element for Packed<DOUBLE> {
    const BYTES: usize = 16;
    const HIGH: u128 = 0;

    #[inline(always)]
    fn unpack(value: u128) -> Self {
        Self(value)
    }

    #[inline(always)]
    fn bits(self) -> u128 {
        self.0
    }

    #[inline(always)]
    unsafe fn load(p: usize) -> Self {
        Self(unsafe { mem::load128_acq(p) })
    }

    #[inline(always)]
    fn binary(self, op: u8, b: Self, _flush: bool) -> Self {
        Self(if DOUBLE {
            sk::fp_bin_pd(op, self.0, b.0)
        } else {
            sk::fp_bin_ps(op, self.0, b.0)
        })
    }
}

#[test]
fn scalar_selection_keeps_second_operand_priority_for_both_widths() {
    macro_rules! check {
        ($ty:ty, $nan:expr, $ref:path) => {{
            let inputs = [
                0.0,
                -0.0,
                -2.0,
                1.0,
                <$ty>::MAX,
                <$ty>::MIN_POSITIVE,
                <$ty>::from_bits(1),
                -<$ty>::from_bits(4),
                <$ty>::from_bits($nan),
                <$ty>::NAN,
                -<$ty>::NAN,
                <$ty>::INFINITY,
                <$ty>::NEG_INFINITY,
            ];
            for a in inputs {
                for b in inputs {
                    for op in [4, 5] {
                        let a = core::hint::black_box(a);
                        let b = core::hint::black_box(b);
                        let actual = a.binary(op, b, denorm::minmax_flush());
                        assert_eq!(actual.to_bits(), $ref(op, a, b).to_bits());
                    }
                }
            }
        }};
    }
    for flush in [0, 1 << 6, 1 << 15, (1 << 6) | (1 << 15)] {
        let mxcsr = 0x1f80 | flush;
        if denorm::software_mode(mxcsr) {
            continue;
        }
        let _guard = unsafe { cpu::GuestFpcrGuard::enter(&raw const mxcsr) };
        check!(f32, 0x7f80_0123, cpu::sse_arith32);
        check!(f64, 0xfff0_0000_0000_0123, cpu::sse_arith64);
    }
}
