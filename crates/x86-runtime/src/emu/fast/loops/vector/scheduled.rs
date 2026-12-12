//! Vector copies whose second load precedes the first store. A compiler
//! can pipeline consecutive lanes or hold the last lane in a spare register.
//! The schedules differ for overlapping buffers. Prove the register and
//! address of every access, then preserve that order even on self-copies.

use super::*;
use core::arch::{aarch64::uint8x16_t as Lane, asm};

pub(super) enum Schedule {
    Pipeline(usize),
    SavedTail { wide: usize, narrow: usize },
}

pub(super) fn pair(load: &Access, store: &Access, src: Stream, dst: Stream, off: u64) -> bool {
    !load.store
        && store.store
        && load.reg == store.reg
        && load.wide() == store.wide()
        && load.stream.follows(&src, off)
        && store.stream.follows(&dst, off)
}

impl Schedule {
    pub(super) fn prove(ops: &[Access]) -> Option<Self> {
        if ops.len() < 4 || ops.len() % 2 != 0 {
            return None;
        }
        let (src, dst) = (ops[0].stream, ops[2].stream);
        let count = ops.len() / 2;
        // Load 0, then (load i, store i-1), then store the last lane.
        // Consecutive loads must use distinct registers.
        if (0..count).all(|i| {
            let read = (2 * i).saturating_sub(1);
            let store = (2 * i + 2).min(ops.len() - 1);
            !ops[read].wide()
                && pair(&ops[read], &ops[store], src, dst, i as u64 * 16)
                && (i == 0 || ops[read].reg != ops[read.saturating_sub(2)].reg)
        }) {
            return Some(Self::Pipeline(count));
        }
        // Load 0, save final narrow lane, store 0, copy the remaining
        // adjacent pairs, then store the saved lane. No intermediate
        // register can overwrite the saved value, even through a YMM alias.
        let saved = &ops[1];
        if saved.wide() {
            return None;
        }
        let (mut wide, mut narrow) = (0, 0);
        for i in 0..count - 1 {
            let load = &ops[if i == 0 { 0 } else { 2 * i + 1 }];
            if load.reg == saved.reg
                || load.wide() && narrow != 0
                || !pair(load, &ops[2 * i + 2], src, dst, 32 * wide + 16 * narrow)
            {
                return None;
            }
            if load.wide() {
                wide += 1;
            } else {
                narrow += 1;
            }
        }
        pair(saved, ops.last()?, src, dst, 32 * wide + 16 * narrow).then_some(Self::SavedTail {
            wide: wide as usize,
            narrow: narrow as usize,
        })
    }

    pub(super) unsafe fn run(&self, src: Range, dst: Range, trips: u32) {
        match *self {
            Self::Pipeline(count) => {
                // Unroll complete, constant-size records. A partially
                // overlapping store must only see one lane of lookahead.
                #[inline(never)]
                unsafe fn pipeline<const N: usize>(src: Range, dst: Range, trips: u32) {
                    for i in 0..trips {
                        let (a, b) = (src.at(i), dst.at(i));
                        let mut previous = unsafe { read(a) };
                        for j in 1..N {
                            let next = unsafe { read(a + j * 16) };
                            unsafe { write(b + (j - 1) * 16, previous) };
                            previous = next;
                        }
                        unsafe { write(b + (N - 1) * 16, previous) };
                    }
                }
                macro_rules! dispatch {
                    ($($n:literal),+) => {
                        match count {
                            $($n => unsafe { pipeline::<$n>(src, dst, trips) },)+
                            _ => unreachable!(),
                        }
                    };
                }
                const _: () = assert!(MAX_ACCESSES == 20);
                dispatch!(2, 3, 4, 5, 6, 7, 8, 9, 10);
            }
            Self::SavedTail { wide, narrow } => {
                // Select the common record geometry once. In the dynamic
                // version a branch between every ordered pair inhibits load
                // overlap on short rows.
                macro_rules! widths {
                    ($w:literal) => {
                        match narrow {
                            0 => save_tail(src, dst, trips, $w, 0),
                            1 => save_tail(src, dst, trips, $w, 1),
                            2 => save_tail(src, dst, trips, $w, 2),
                            _ => save_tail(src, dst, trips, $w, narrow),
                        }
                    };
                }
                unsafe {
                    match wide {
                        1 => widths!(1),
                        2 => widths!(2),
                        3 => widths!(3),
                        4 => widths!(4),
                        _ => save_tail(src, dst, trips, wide, narrow),
                    }
                }
            }
        }
    }
}

#[inline(always)]
unsafe fn save_tail(src: Range, dst: Range, trips: u32, wide: usize, narrow: usize) {
    let tail = 32 * wide + 16 * narrow;
    for i in 0..trips {
        let (a, b) = (src.at(i), dst.at(i));
        unsafe {
            let saved = if wide != 0 {
                let (lo, hi) = read_pair(a);
                let last = read(a + tail);
                write_pair(b, lo, hi);
                copy::<true>(a + 32, b + 32, wide - 1);
                copy::<false>(a + 32 * wide, b + 32 * wide, narrow);
                last
            } else {
                let head = read(a);
                let last = read(a + tail);
                write(b, head);
                copy::<false>(a + 16, b + 16, narrow - 1);
                last
            };
            write(b + tail, saved);
        }
    }
}

// The same ordered transfers as narrow/wide, with explicit Q-register
// operands so that an intervening load can stay live across a store.
#[inline(always)]
pub(in crate::emu::fast::loops) unsafe fn read(p: usize) -> Lane {
    let lane;
    unsafe {
        asm!("ldr {lane:q}, [{p}]", "dmb ishld", lane = out(vreg) lane,
            p = in(reg) p, options(nostack, preserves_flags));
    }
    lane
}

#[inline(always)]
pub(in crate::emu::fast::loops) unsafe fn write(p: usize, lane: Lane) {
    unsafe {
        asm!("dmb ishst", "str {lane:q}, [{p}]", lane = in(vreg) lane,
            p = in(reg) p, options(nostack, preserves_flags));
    }
}

#[inline(always)]
pub(super) unsafe fn read_pair(p: usize) -> (Lane, Lane) {
    let (lo, hi);
    unsafe {
        asm!("ldp {lo:q}, {hi:q}, [{p}]", "dmb ishld",
            lo = out(vreg) lo, hi = out(vreg) hi, p = in(reg) p,
            options(nostack, preserves_flags));
    }
    (lo, hi)
}

#[inline(always)]
pub(super) unsafe fn write_pair(p: usize, lo: Lane, hi: Lane) {
    unsafe {
        asm!("dmb ishst", "stp {lo:q}, {hi:q}, [{p}]",
            lo = in(vreg) lo, hi = in(vreg) hi, p = in(reg) p,
            options(nostack, preserves_flags));
    }
}
