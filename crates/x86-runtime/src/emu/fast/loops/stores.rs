//! Hoist width, alignment and field-count selection out of an invariant
//! multi-field fill. Each field is still a separate ordered guest store,
//! including duplicate, overlapping and unaligned destinations.

use super::mem;

#[derive(Default, Clone, Copy)]
pub(super) struct Store {
    pub first: u64,
    pub stride: u64,
    pub value: u64,
    pub bits: u32,
}

impl Store {
    #[inline(always)]
    fn aligned(self) -> bool {
        (self.first | self.stride) & u64::from(self.bits / 8 - 1) == 0
    }

    #[inline(always)]
    fn at(self, i: u32) -> usize {
        (self.first + u64::from(i) * self.stride) as usize
    }
}

/// Returns the number of committed records. The stop condition can read an
/// aliased bound, so evaluate it even after the last allowed store group.
/// Each stream's complete address range was preflighted by the caller.
#[inline]
pub(super) unsafe fn repeat(stores: &[Store], n: u32, mut done: impl FnMut(u32) -> bool) -> u32 {
    let aligned = stores.iter().all(|s| s.aligned());
    if let [a, b] = stores {
        if aligned {
            macro_rules! pair {
                ($a:literal, $b:literal) => {{
                    let mut i = 0;
                    loop {
                        unsafe {
                            mem::store_rel_aligned(a.at(i), $a, a.value);
                            mem::store_rel_aligned(b.at(i), $b, b.value);
                        }
                        i += 1;
                        if done(i) || i == n {
                            return i;
                        }
                    }
                }};
            }
            macro_rules! second {
                ($a:literal) => {
                    match b.bits {
                        8 => pair!($a, 8),
                        16 => pair!($a, 16),
                        32 => pair!($a, 32),
                        64 => pair!($a, 64),
                        _ => unreachable!(),
                    }
                };
            }
            match a.bits {
                8 => second!(8),
                16 => second!(16),
                32 => second!(32),
                64 => second!(64),
                _ => unreachable!(),
            }
        }
    }

    // A fixed field count keeps independent pointers and values in registers.
    // Misaligned qwords with a multiple-of-eight stride need a release fence
    // at each store, even if all fields touch the same cache line.
    macro_rules! fields {
        ($count:literal, $bits:literal, $store:ident) => {{
            let fields: &[Store; $count] = stores.try_into().unwrap();
            let mut i = 0;
            loop {
                for s in fields {
                    unsafe { mem::$store(s.at(i), $bits, s.value) };
                }
                i += 1;
                if done(i) || i == n {
                    return i;
                }
            }
        }};
    }
    macro_rules! group {
        ($bits:literal, $store:ident) => {
            match stores.len() {
                1 => fields!(1, $bits, $store),
                2 => fields!(2, $bits, $store),
                3 => fields!(3, $bits, $store),
                4 => fields!(4, $bits, $store),
                5 => fields!(5, $bits, $store),
                6 => fields!(6, $bits, $store),
                7 => fields!(7, $bits, $store),
                8 => fields!(8, $bits, $store),
                _ => {}
            }
        };
    }
    if aligned && stores.iter().all(|s| s.bits == 64) {
        group!(64, store_rel_aligned);
    } else if aligned && stores.iter().all(|s| s.bits == 32) {
        group!(32, store_rel_aligned);
    } else if stores
        .iter()
        .all(|s| s.bits == 64 && s.first & 7 != 0 && s.stride & 7 == 0)
    {
        group!(64, store_rel_misaligned);
    }
    let mut i = 0;
    loop {
        for s in stores {
            let p = s.at(i);
            if p & (s.bits as usize / 8 - 1) == 0 {
                unsafe { mem::store_rel_aligned(p, s.bits, s.value) };
            } else {
                unsafe { mem::store_rel_misaligned(p, s.bits, s.value) };
            }
        }
        i += 1;
        if done(i) || i == n {
            return i;
        }
    }
}
