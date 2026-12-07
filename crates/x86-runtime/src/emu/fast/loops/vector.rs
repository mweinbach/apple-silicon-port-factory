//! Full-width SSE and AVX moves. Preserve instruction and lane order even
//! when the guest source and destination overlap, including by a single byte.
//! No host memcpy, wider accesses, speculative lookahead or aligned references.

use super::control::Step;
use super::transfer::{Cursors, Range, Stream};
use super::*;

const MAX_ACCESSES: usize = 20;

#[inline(always)]
pub(super) fn put(cpu: &mut Cpu, reg: u8, mode: u8, lo: u128, hi: u128) {
    let d = usize::from(reg);
    cpu.xmm[d] = lo;
    match mode {
        VM_LEG => {}
        VM_V128 => cpu.clear_ymm_hi_reg(d),
        VM_V256 => cpu.set_ymm_hi(d, hi),
        _ => unreachable!(),
    }
}

pub(super) fn full_width(op: &FastOp) -> bool {
    matches!((op.w >> 4, op.w & 3), (4, VM_LEG | VM_V128) | (5, VM_V256))
}

struct Access {
    stream: Stream,
    reg: u8,
    mode: u8,
    store: bool,
}

impl Access {
    fn wide(&self) -> bool {
        self.mode == VM_V256
    }
    fn bytes(&self) -> usize {
        if self.wide() {
            32
        } else {
            16
        }
    }
}

enum Layout {
    Interleaved,
    Copy,
    Fill,
}

impl Layout {
    // Flatten consecutive unrolled runs only when every load is immediately
    // consumed by a matching store, or every store reads one invariant value.
    fn classify(ops: &[Access]) -> Self {
        let first = &ops[0];
        let bytes = first.bytes() as u64;
        if first.store {
            if first.stream.contiguous(bytes * ops.len() as u64)
                && ops.iter().enumerate().all(|(i, a)| {
                    a.store
                        && a.reg == first.reg
                        && a.wide() == first.wide()
                        && a.stream.follows(&first.stream, i as u64 * bytes)
                })
            {
                return Self::Fill;
            }
        } else if ops.len() % 2 == 0 {
            let dst = &ops[1].stream;
            let stride = bytes * (ops.len() / 2) as u64;
            if first.stream.contiguous(stride)
                && dst.contiguous(stride)
                && ops.chunks_exact(2).enumerate().all(|(i, pair)| {
                    let (r, w) = (&pair[0], &pair[1]);
                    !r.store
                        && w.store
                        && r.reg == w.reg
                        && r.wide() == first.wide()
                        && w.wide() == first.wide()
                        && r.stream.follows(&first.stream, i as u64 * bytes)
                        && w.stream.follows(dst, i as u64 * bytes)
                })
            {
                return Self::Copy;
            }
        }
        Self::Interleaved
    }
}

pub(super) struct VectorTransfer {
    cursors: Cursors,
    ops: Box<[Access]>,
    layout: Layout,
}

impl VectorTransfer {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        if !body.iter().any(|op| op.kind == K_VST) {
            return None;
        }
        let cursors = Cursors::parse(body, cc)?;
        let mut advanced = 0;
        let mut ops = Vec::new();
        for op in &body[..body.len() - 1] {
            if let Some(s) = Step::parse(op) {
                advanced |= 1 << s.reg;
                continue;
            }
            let (reg, mode, store) = match op.kind {
                K_VSHUF_RM if op.x & 63 == VS_MOV && full_width(op) => (op.r0, op.w & 3, false),
                K_VST if matches!(op.w >> 4, 4 | 5) => {
                    (op.r1, if op.w >> 4 == 5 { VM_V256 } else { VM_LEG }, true)
                }
                _ => return None,
            };
            if reg >= 16 || ops.len() == MAX_ACCESSES {
                return None;
            }
            ops.push(Access {
                stream: cursors.stream(op, advanced, 0)?,
                reg,
                mode,
                store,
            });
        }
        let layout = Layout::classify(&ops);
        Some(Self {
            cursors,
            ops: ops.into_boxed_slice(),
            layout,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.ops)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursors.trips(cpu, limit);
        if n == 0 || !mem::tso_vec() {
            return 0;
        }
        let mut bound = [Range::default(); MAX_ACCESSES];
        for (op, range) in self.ops.iter().zip(&mut bound) {
            let Some(r) = op.stream.bind(cpu, n, op.bytes()) else {
                return 0;
            };
            *range = r;
        }
        let first = &self.ops[0];
        let start = bound[0].at(0);
        let begin = match self.layout {
            Layout::Interleaved => 0,
            Layout::Fill => {
                let count = n as usize * self.ops.len();
                let reg = usize::from(first.reg);
                let lo = cpu.xmm[reg];
                if first.wide() {
                    for i in 0..count {
                        unsafe { store::<true>(start + i * 32, lo, cpu.ymm_hi[reg]) };
                    }
                } else {
                    for i in 0..count {
                        unsafe { store::<false>(start + i * 16, lo, 0) };
                    }
                }
                n
            }
            Layout::Copy => {
                // Only the last iteration has live-out vector destinations.
                // Replay its accesses in place, never re-read a copied source.
                let count = (n - 1) as usize * (self.ops.len() / 2);
                let dst = bound[1].at(0);
                if first.wide() {
                    unsafe { copy::<true>(start, dst, count) };
                } else {
                    unsafe { copy::<false>(start, dst, count) };
                }
                n - 1
            }
        };
        for i in begin..n {
            for (op, range) in self.ops.iter().zip(&bound) {
                let p = range.at(i);
                if op.store {
                    let d = usize::from(op.reg);
                    if op.wide() {
                        unsafe { store::<true>(p, cpu.xmm[d], cpu.ymm_hi[d]) };
                    } else {
                        unsafe { store::<false>(p, cpu.xmm[d], 0) };
                    }
                } else {
                    let lo = unsafe { mem::load128_acq(p) };
                    let hi = if op.wide() {
                        unsafe { mem::load128_acq(p + 16) }
                    } else {
                        0
                    };
                    put(cpu, op.reg, op.mode, lo, hi);
                }
            }
        }
        self.cursors.finish(cpu, n);
        n
    }
}

#[inline(always)]
unsafe fn store<const WIDE: bool>(p: usize, lo: u128, hi: u128) {
    unsafe { mem::store128_rel(p, lo) };
    if WIDE {
        unsafe { mem::store128_rel(p + 16, hi) };
    }
}

#[inline(always)]
unsafe fn copy<const WIDE: bool>(src: usize, dst: usize, count: usize) {
    for i in 0..count {
        let off = i * if WIDE { 32 } else { 16 };
        let lo = unsafe { mem::load128_acq(src + off) };
        let hi = if WIDE {
            unsafe { mem::load128_acq(src + off + 16) }
        } else {
            0
        };
        unsafe { store::<WIDE>(dst + off, lo, hi) };
    }
}
