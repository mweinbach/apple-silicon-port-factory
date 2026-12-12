//! A vectorized copy often reads two or four registers, then writes the
//! entire group in order. A row can contain groups of different lengths.
//! Preserve that exact lookahead, even when the ranges partially overlap.

use super::*;
use core::arch::{aarch64::uint8x16_t as Lane, asm};

pub(super) struct Groups {
    sizes: [u8; MAX_ACCESSES / 4],
    len: u8,
    pairs: u8,
}

impl Groups {
    pub(super) fn prove(ops: &[Access]) -> Option<Self> {
        let first = &ops[0];
        let bytes = first.bytes() as u64;
        let dst = ops.iter().find(|op| op.store)?.stream;
        let pairs = ops.len() / 2;
        let stride = bytes * pairs as u64;
        if !first.stream.contiguous(stride) || !dst.contiguous(stride) {
            return None;
        }
        let mut plan = Self {
            sizes: [0; MAX_ACCESSES / 4],
            len: 0,
            pairs: pairs as u8,
        };
        let mut at = 0;
        while at < ops.len() {
            let rest = &ops[at..];
            let n = rest.iter().position(|op| op.store)?;
            if !matches!(n, 2 | 4) || rest.len() < n * 2 {
                return None;
            }
            let mut written = 0u16;
            for i in 0..n {
                let (load, store) = (&rest[i], &rest[n + i]);
                let offset = (at / 2 + i) as u64 * bytes;
                if written & (1 << load.reg) != 0
                    || load.wide() != first.wide()
                    || !scheduled::pair(load, store, first.stream, dst, offset)
                {
                    return None;
                }
                written |= 1 << load.reg;
            }
            plan.sizes[usize::from(plan.len)] = n as u8;
            plan.len += 1;
            at += 2 * n;
        }
        Some(plan)
    }

    pub(super) fn first_store(&self) -> usize {
        usize::from(self.sizes[0])
    }

    pub(super) unsafe fn run<const WIDE: bool>(&self, src: usize, dst: usize, trips: u32) {
        let sizes = &self.sizes[..usize::from(self.len)];
        let count = trips as usize * usize::from(self.pairs);
        #[cfg(target_os = "macos")]
        if hw_tso::vectors(count, move || unsafe {
            rows::<WIDE, true>(src, dst, sizes, trips);
        }) {
            return;
        }
        if sizes == [2] && count >= 512 {
            unsafe { repeat::<2, WIDE, false>(src, dst, count / 2) };
        } else {
            unsafe { rows::<WIDE, false>(src, dst, sizes, trips) };
        }
    }
}

// The direct copy schedule has one load immediately followed by its store.
// On large YMM streams two release-ordered halves avoid sustained stalls
// from the paired store and store barrier on Apple Silicon.
pub(super) unsafe fn contiguous<const WIDE: bool>(src: usize, dst: usize, count: usize) -> bool {
    #[cfg(target_os = "macos")]
    if hw_tso::vectors(count, move || unsafe {
        repeat::<1, WIDE, true>(src, dst, count)
    }) {
        return true;
    }
    if WIDE && count >= 1024 {
        unsafe { repeat::<1, true, false>(src, dst, count) };
        return true;
    }
    false
}

unsafe fn repeat<const N: usize, const WIDE: bool, const HW: bool>(
    src: usize,
    dst: usize,
    groups: usize,
) {
    transfer::unrolled(groups, |i| {
        let offset = i * N * if WIDE { 32 } else { 16 };
        unsafe { group::<N, WIDE, HW>(src + offset, dst + offset) };
    });
}

unsafe fn rows<const WIDE: bool, const HW: bool>(src: usize, dst: usize, sizes: &[u8], trips: u32) {
    let mut off = 0;
    for _ in 0..trips {
        for &n in sizes {
            unsafe {
                if n == 4 {
                    group::<4, WIDE, HW>(src + off, dst + off);
                } else {
                    group::<2, WIDE, HW>(src + off, dst + off);
                }
            }
            off += usize::from(n) * if WIDE { 32 } else { 16 };
        }
    }
}

#[inline(always)]
unsafe fn group<const N: usize, const WIDE: bool, const HW: bool>(src: usize, dst: usize) {
    // Each asm block clobbers memory. All N guest loads must complete in
    // program order before the first of the N stores, including on aliases.
    let size = if WIDE { 32 } else { 16 };
    let values: [(Lane, Lane); N] = core::array::from_fn(|i| unsafe {
        let p = src + i * size;
        if WIDE {
            if HW {
                let (lo, hi);
                asm!("ldp {lo:q}, {hi:q}, [{p}]", lo = out(vreg) lo, hi = out(vreg) hi,
                    p = in(reg) p, options(nostack, preserves_flags));
                (lo, hi)
            } else {
                scheduled::read_pair(p)
            }
        } else {
            let lo = load_lane::<HW>(p);
            (lo, lo)
        }
    });
    for (i, (lo, hi)) in values.into_iter().enumerate() {
        let p = dst + i * size;
        unsafe {
            if WIDE {
                if HW {
                    store_pair_hw(p, lo, hi);
                } else {
                    // Match the interpreter's two release-ordered halves.
                    let bits = |v| core::mem::transmute::<Lane, u128>(v);
                    store::<true>(p, bits(lo), bits(hi));
                }
            } else {
                store_lane::<HW>(p, lo);
            }
        }
    }
}
