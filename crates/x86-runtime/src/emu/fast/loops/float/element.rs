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
    fn binary(self, op: u8, b: Self, flush: bool) -> Self;
}

macro_rules! scalar {
    ($ty:ty, $bits:ty, $double:expr, $nan:path) => {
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
                        let take = if op == 4 { self < b } else { self > b };
                        let selected = if take { self } else { b };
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

scalar!(f32, u32, false, cpu::x86_nan32);
scalar!(f64, u64, true, cpu::x86_nan64);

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
