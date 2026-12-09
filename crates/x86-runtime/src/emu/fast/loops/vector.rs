//! Full-width SSE and AVX moves. Preserve instruction and lane order even
//! when the guest source and destination overlap, including by a single byte.
//! No host memcpy, wider accesses, speculative lookahead or aligned references.

use super::control::Step;
use super::transfer::{Cursors, Range, Stream};
use super::*;

mod scheduled;
pub(super) use scheduled::{read as load_lane, write as store_lane};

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

/// Load one guest vector. A YMM memory operand has one ordering
/// boundary, like the JIT's vec256_mem_op. Keep separate x86 accesses
/// separate, even if two adjacent XMM reads happen to cover 32 bytes.
#[inline(always)]
pub(super) unsafe fn load(p: usize, wide: bool) -> (u128, u128) {
    if wide {
        use core::arch::aarch64::uint8x16_t;
        let bits = |v| unsafe { core::mem::transmute::<uint8x16_t, u128>(v) };
        let (lo, hi) = unsafe { scheduled::read_pair(p) };
        (bits(lo), bits(hi))
    } else {
        (unsafe { mem::load128_acq(p) }, 0)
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
    Scheduled(scheduled::Schedule),
    Copy {
        wide: u8,
        narrow: u8,
        contiguous: bool,
    },
    Fill {
        flat: bool,
    },
}

impl Layout {
    // Flatten consecutive unrolled runs only when every load is immediately
    // consumed by a matching store, or every store reads one invariant value.
    fn classify(ops: &[Access]) -> Self {
        let first = &ops[0];
        let bytes = first.bytes() as u64;
        if first.store {
            if !ops.iter().all(|op| op.store) {
                return Self::Interleaved;
            }
            let flat = first.stream.contiguous(bytes * ops.len() as u64)
                && ops.iter().enumerate().all(|(i, a)| {
                    a.reg == first.reg
                        && a.wide() == first.wide()
                        && a.stream.follows(&first.stream, i as u64 * bytes)
                });
            return Self::Fill { flat };
        } else if ops.len() % 2 == 0 {
            if !ops[1].store {
                return scheduled::Schedule::prove(ops).map_or(Self::Interleaved, Self::Scheduled);
            }
            // One run of wide moves may be followed by narrow tails.
            // The two streams can each have a separate (even zero) stride.
            let dst = &ops[1].stream;
            let (mut off, mut wide, mut narrow) = (0, 0, 0);
            for pair in ops.chunks_exact(2) {
                let (r, w) = (&pair[0], &pair[1]);
                if r.store
                    || !w.store
                    || r.reg != w.reg
                    || r.wide() != w.wide()
                    || !r.stream.follows(&first.stream, off)
                    || !w.stream.follows(dst, off)
                    || (r.wide() && narrow != 0)
                {
                    return Self::Interleaved;
                }
                if r.wide() {
                    wide += 1;
                } else {
                    narrow += 1;
                }
                off += r.bytes() as u64;
            }
            return Self::Copy {
                wide,
                narrow,
                contiguous: first.stream.contiguous(off) && dst.contiguous(off),
            };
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
        let (cursors, body) = Cursors::split(body, cc)?;
        let mut advanced = 0;
        let mut ops = Vec::new();
        for op in body {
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

    #[cfg(test)]
    pub(super) fn scheduled(&self) -> bool {
        matches!(self.layout, Layout::Scheduled(_))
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
            Layout::Scheduled(ref plan) => {
                // Both schedules start with two loads and a store. All
                // vector live-outs are materialized by the final row.
                unsafe { plan.run(bound[0], bound[2], n - 1) };
                n - 1
            }
            Layout::Fill { flat } => {
                // No guest loads or register writes occur in a pure fill.
                // Order prior accesses once, then use the JIT's ISHST and
                // Q-register store for each guest instruction in order.
                core::sync::atomic::fence(Ordering::Release);
                if flat {
                    let count = n as usize * self.ops.len();
                    let reg = usize::from(first.reg);
                    let lo = cpu.xmm[reg];
                    let hi = cpu.ymm_hi[reg];
                    unsafe {
                        if first.wide() {
                            fill_run::<true>(start, count, lo, hi);
                        } else {
                            fill_run::<false>(start, count, lo, 0);
                        }
                    }
                } else if self.ops.len() <= 4 && self.ops.iter().all(|op| !op.wide()) {
                    unsafe {
                        match self.ops.len() {
                            1 => fill_fields::<1>(&self.ops, &bound, cpu, n),
                            2 => fill_fields::<2>(&self.ops, &bound, cpu, n),
                            3 => fill_fields::<3>(&self.ops, &bound, cpu, n),
                            4 => fill_fields::<4>(&self.ops, &bound, cpu, n),
                            _ => unreachable!(),
                        }
                    }
                } else {
                    for i in 0..n {
                        for (op, range) in self.ops.iter().zip(&bound) {
                            let d = usize::from(op.reg);
                            let p = range.at(i);
                            if op.wide() {
                                unsafe { fill::<true>(p, cpu.xmm[d], cpu.ymm_hi[d]) };
                            } else {
                                unsafe { fill::<false>(p, cpu.xmm[d], 0) };
                            }
                        }
                    }
                }
                n
            }
            Layout::Copy {
                wide,
                narrow,
                contiguous,
            } => {
                // Only the last iteration has live-out vector destinations.
                // Replay its accesses in place, never re-read a copied source.
                let (w, t) = (usize::from(wide), usize::from(narrow));
                let count = (n - 1) as usize;
                if contiguous && t == 0 {
                    unsafe { copy::<true>(start, bound[1].at(0), count * w) };
                } else if contiguous && w == 0 {
                    unsafe { copy::<false>(start, bound[1].at(0), count * t) };
                } else {
                    unsafe { copy_records(bound[0], bound[1], w, t, n - 1) };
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
                    let (lo, hi) = unsafe { load(p, op.wide()) };
                    put(cpu, op.reg, op.mode, lo, hi);
                }
            }
        }
        self.cursors.finish(cpu, n);
        n
    }
}

// Keep eight separately fenced Q stores between taken backedges. On
// Apple Silicon a one-store loop can spend most of its time in the
// barrier, even when the value and memory order are identical.
#[inline(never)]
unsafe fn fill_run<const WIDE: bool>(p: usize, count: usize, lo: u128, hi: u128) {
    let size = if WIDE { 32 } else { 16 };
    let bulk = count & !7;
    for i in (0..bulk).step_by(8) {
        for j in 0..8 {
            unsafe { fill::<WIDE>(p + (i + j) * size, lo, hi) };
        }
    }
    for i in bulk..count {
        unsafe { fill::<WIDE>(p + i * size, lo, hi) };
    }
}

#[inline(never)]
unsafe fn fill_fields<const N: usize>(ops: &[Access], bound: &[Range], cpu: &Cpu, count: u32) {
    let values: [(Range, u128); N] =
        core::array::from_fn(|j| (bound[j], cpu.xmm[usize::from(ops[j].reg)]));
    let row = |i| {
        for &(addr, value) in &values {
            unsafe { fill::<false>(addr.at(i), value, 0) };
        }
    };
    let group = if N == 1 { 8 } else { 4 };
    let bulk = count / group * group;
    for i in (0..bulk).step_by(group as usize) {
        for j in 0..group {
            row(i + j);
        }
    }
    for i in bulk..count {
        row(i);
    }
}

#[inline(always)]
unsafe fn fill<const WIDE: bool>(p: usize, lo: u128, hi: u128) {
    use core::arch::aarch64::uint8x16_t;
    let lane = |v| unsafe { core::mem::transmute::<u128, uint8x16_t>(v) };
    if WIDE {
        unsafe { scheduled::write_pair(p, lane(lo), lane(hi)) };
    } else {
        unsafe { scheduled::write(p, lane(lo)) };
    }
}

#[inline(always)]
unsafe fn store<const WIDE: bool>(p: usize, lo: u128, hi: u128) {
    unsafe { mem::store128_rel(p, lo) };
    if WIDE {
        unsafe { mem::store128_rel(p + 16, hi) };
    }
}

// Short strided records often use wide moves and a one- or two-lane
// narrow tail. Give each pair a fixed displacement outside the trip loop.
// This also handles a zero-stride source that is modified by a store.
unsafe fn copy_records(src: Range, dst: Range, w: usize, t: usize, trips: u32) {
    macro_rules! group {
        ($w:literal, $t:literal) => {{
            for i in 0..trips {
                let (a, b) = (src.at(i), dst.at(i));
                unsafe {
                    if $w >= 1 {
                        wide::<0>(a, b)
                    }
                    if $w >= 2 {
                        wide::<32>(a, b)
                    }
                    if $w >= 3 {
                        wide::<64>(a, b)
                    }
                    if $w >= 4 {
                        wide::<96>(a, b)
                    }
                    if $t >= 1 {
                        narrow::<{ $w * 32 }>(a, b)
                    }
                    if $t >= 2 {
                        narrow::<{ $w * 32 + 16 }>(a, b)
                    }
                }
            }
        }};
    }
    macro_rules! tail {
        ($w:literal) => {
            match t {
                0 => group!($w, 0),
                1 => group!($w, 1),
                2 => group!($w, 2),
                _ => unreachable!(),
            }
        };
    }
    if w <= 4 && t <= 2 {
        match w {
            0 => tail!(0),
            1 => tail!(1),
            2 => tail!(2),
            3 => tail!(3),
            4 => tail!(4),
            _ => unreachable!(),
        }
    } else {
        for i in 0..trips {
            let (a, b) = (src.at(i), dst.at(i));
            unsafe {
                copy::<true>(a, b, w);
                copy::<false>(a + w * 32, b + w * 32, t);
            }
        }
    }
}

#[inline(always)]
unsafe fn copy<const WIDE: bool>(src: usize, dst: usize, count: usize) {
    let size = if WIDE { 32 } else { 16 };
    let chunk = 128 / size;
    let bulk = count / chunk * chunk;
    let mut i = 0;
    while i < bulk {
        let (src, dst) = (src + i * size, dst + i * size);
        unsafe {
            // Give each ordered move its own constant displacement, as
            // in the translated unrolled loop. Only complete groups fit.
            if WIDE {
                wide::<0>(src, dst);
                wide::<32>(src, dst);
                wide::<64>(src, dst);
                wide::<96>(src, dst);
            } else {
                narrow::<0>(src, dst);
                narrow::<16>(src, dst);
                narrow::<32>(src, dst);
                narrow::<48>(src, dst);
                narrow::<64>(src, dst);
                narrow::<80>(src, dst);
                narrow::<96>(src, dst);
                narrow::<112>(src, dst);
            }
        }
        i += chunk;
    }
    for i in bulk..count {
        let (src, dst) = (src + i * size, dst + i * size);
        if WIDE {
            unsafe { wide::<0>(src, dst) };
        } else {
            unsafe { narrow::<0>(src, dst) };
        }
    }
}

// Keep the copy in Q registers and use the JIT's vector TSO sequence
// (jit/xmm.rs). The asm blocks intentionally clobber memory. They cannot
// read a future pair early or eliminate a self-copy.
#[inline(always)]
unsafe fn narrow<const OFF: usize>(src: usize, dst: usize) {
    unsafe {
        core::arch::asm!(
            "ldr q0, [{src}, #{off}]", "dmb ishld",
            "dmb ishst", "str q0, [{dst}, #{off}]",
            src = in(reg) src, dst = in(reg) dst, off = const OFF,
            out("v0") _, options(nostack, preserves_flags),
        )
    }
}

#[inline(always)]
unsafe fn wide<const OFF: usize>(src: usize, dst: usize) {
    // Both halves of a wide guest register must be loaded before writing
    // either, even on a one-byte overlap. Match JIT vec256_mem_op.
    unsafe {
        core::arch::asm!(
            "ldp q0, q1, [{src}, #{off}]", "dmb ishld",
            "dmb ishst", "stp q0, q1, [{dst}, #{off}]",
            src = in(reg) src, dst = in(reg) dst, off = const OFF,
            out("v0") _, out("v1") _, options(nostack, preserves_flags),
        )
    }
}
