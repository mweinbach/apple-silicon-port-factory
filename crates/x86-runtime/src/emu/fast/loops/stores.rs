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
    if stores.iter().all(|s| s.aligned()) {
        if let [a, b] = stores {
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
            match (a.bits, b.bits) {
                (64, 64) => pair!(64, 64),
                (64, 32) => pair!(64, 32),
                (32, 64) => pair!(32, 64),
                (32, 32) => pair!(32, 32),
                _ => {}
            }
        }
        if stores.iter().all(|s| s.bits == 64) {
            // A known-length group lets LLVM keep the pointers and values
            // in registers even for out-of-order or repeated fields.
            macro_rules! fields {
                ($count:literal) => {{
                    let fields: &[Store; $count] = stores.try_into().unwrap();
                    let mut i = 0;
                    loop {
                        for s in fields {
                            unsafe { mem::store_rel_aligned(s.at(i), 64, s.value) };
                        }
                        i += 1;
                        if done(i) || i == n {
                            return i;
                        }
                    }
                }};
            }
            match stores.len() {
                1 => fields!(1),
                3 => fields!(3),
                4 => fields!(4),
                5 => fields!(5),
                6 => fields!(6),
                7 => fields!(7),
                8 => fields!(8),
                _ => {}
            }
        }
    }
    let mut i = 0;
    loop {
        for s in stores {
            unsafe { mem::store_rel(s.at(i), s.bits, s.value) };
        }
        i += 1;
        if done(i) || i == n {
            return i;
        }
    }
}
