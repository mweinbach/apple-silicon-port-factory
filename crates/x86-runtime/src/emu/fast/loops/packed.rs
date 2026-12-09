//! Vector reductions with one, two or four independent accumulators.
//! Track the exact input set and live-in register for each expression. Only
//! integer operations associative and commutative at the guest lane width are
//! eligible. Reads keep their instruction order even when arithmetic moves.

use super::control::Cursor;
use super::*;
use crate::emu::simd_kernels as sk;

pub(in crate::emu) mod prefix;

#[derive(Clone, Copy)]
struct Value {
    origin: u16,
    inputs: u64,
    kind: Option<Binary>,
}

impl Value {
    fn combine(self, rhs: Self, kind: Binary) -> Option<Self> {
        // Bitsets represent terms with multiplicity one, including for XOR.
        if self.origin & rhs.origin != 0
            || self.inputs & rhs.inputs != 0
            || self.kind.is_some_and(|k| k != kind)
            || rhs.kind.is_some_and(|k| k != kind)
        {
            return None;
        }
        Some(Self {
            origin: self.origin | rhs.origin,
            inputs: self.inputs | rhs.inputs,
            kind: Some(kind),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Binary {
    Int(u8),
    Logic(u8),
}

impl Binary {
    fn parse(op: &FastOp) -> Option<Self> {
        let sub = op.x & 63;
        match op.kind {
            K_VINT_RR | K_VINT_RM
                if matches!(
                    sub,
                    VI_PADDB
                        | VI_PADDW
                        | VI_PADDD
                        | VI_PADDQ
                        | VI_PMINUB
                        | VI_PMAXUB
                        | VI_PMINSW
                        | VI_PMAXSW
                        | VI_PMINSB
                        | VI_PMAXSB
                        | VI_PMINUW
                        | VI_PMAXUW
                        | VI_PMINUD
                        | VI_PMAXUD
                        | VI_PMINSD
                        | VI_PMAXSD
                ) =>
            {
                Some(Self::Int(sub))
            }
            K_VSHUF_RR | K_VSHUF_RM if matches!(sub, VS_XOR | VS_AND | VS_OR) => {
                Some(Self::Logic(sub))
            }
            _ => None,
        }
    }

    #[inline(always)]
    fn combine(self, a: u128, b: u128) -> u128 {
        match self {
            Self::Int(VI_PADDB) => sk::paddb(a, b),
            Self::Int(VI_PADDW) => sk::paddw(a, b),
            Self::Int(VI_PADDD) => sk::paddd(a, b),
            Self::Int(VI_PADDQ) => sk::paddq(a, b),
            Self::Int(VI_PMINUB) => sk::pminub(a, b),
            Self::Int(VI_PMAXUB) => sk::pmaxub(a, b),
            Self::Int(VI_PMINSW) => sk::pminsw(a, b),
            Self::Int(VI_PMAXSW) => sk::pmaxsw(a, b),
            Self::Int(VI_PMINSB) => sk::pminsb(a, b),
            Self::Int(VI_PMAXSB) => sk::pmaxsb(a, b),
            Self::Int(VI_PMINUW) => sk::pminuw(a, b),
            Self::Int(VI_PMAXUW) => sk::pmaxuw(a, b),
            Self::Int(VI_PMINUD) => sk::pminud(a, b),
            Self::Int(VI_PMAXUD) => sk::pmaxud(a, b),
            Self::Int(VI_PMINSD) => sk::pminsd(a, b),
            Self::Int(VI_PMAXSD) => sk::pmaxsd(a, b),
            Self::Logic(VS_XOR) => a ^ b,
            Self::Logic(VS_AND) => a & b,
            Self::Logic(VS_OR) => a | b,
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Input {
    pub bytes: u8,
    pub extend: Option<u8>,
}

impl Input {
    pub fn parse(op: &FastOp) -> Option<Self> {
        match op.kind {
            K_VSHUF_RM | K_VINT_RM if vector::full_width(op) => Some(Self {
                bytes: 1 << (op.w >> 4),
                extend: None,
            }),
            K_PMOVX
                if op.x & 0x20 != 0 && matches!(op.imm, 16 | 32 | 64 | 128) && op.w >> 2 < 12 =>
            {
                Some(Self {
                    bytes: op.imm as u8 / 8,
                    extend: Some(op.w >> 2),
                })
            }
            _ => None,
        }
    }

    #[inline(always)]
    pub unsafe fn read(self, p: usize, wide: bool) -> (u128, u128) {
        if let Some(code) = self.extend {
            let raw = if self.bytes == 16 {
                unsafe { mem::load128_acq(p) }
            } else {
                unsafe { mem::load_acq(p, u32::from(self.bytes) * 8) as u128 }
            };
            sk::pmovsx_zx(raw, code, wide)
        } else {
            unsafe { vector::load(p, wide) }
        }
    }
}

/// Only the final values of non-carried registers need to be reconstructed.
/// A direct load can be published as we consume it, even if its register
/// held other inputs earlier in the iteration. Any computed temporary
/// requires the original final instruction stream.
enum Tail {
    Complete,
    Loads(Box<[u8]>),
    Replay(Box<[FastOp]>),
}

impl Tail {
    fn plan(ops: &[FastOp], values: &[Value; 16], temps: u16, loads: u32) -> Self {
        if temps == 0 {
            return Self::Complete;
        }
        let mut destinations = [RNONE; MAX_LOOP_INSNS];
        for (r, value) in values.iter().enumerate() {
            if temps & (1 << r) == 0 {
                continue;
            }
            if value.origin != 0 || value.kind.is_some() || !value.inputs.is_power_of_two() {
                return Self::Replay(ops.into());
            }
            let dest = &mut destinations[value.inputs.trailing_zeros() as usize];
            if *dest != RNONE {
                return Self::Replay(ops.into());
            }
            *dest = r as u8;
        }
        Self::Loads(destinations[..loads as usize].into())
    }
}

pub(super) struct Packed {
    addr: Address,
    cursor: Cursor,
    kind: Binary,
    input: Input,
    mode: u8,
    loads: u32,
    regs: [u8; 4],
    second: Option<(Binary, [u8; 4])>,
    count: u32,
    tail: Tail,
}

impl Packed {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (arithmetic, cursor) = Cursor::split(body, cc)?;
        let first = arithmetic.first()?;
        let mode = first.w & 3;
        let input = Input::parse(first)?;
        let addr = Address::new(first)?;
        let step = cursor.step;
        if mode > VM_V256 || !cursor.valid_address(addr) {
            return None;
        }
        let mut regs: [Value; 16] = core::array::from_fn(|r| Value {
            origin: 1 << r,
            inputs: 0,
            kind: None,
        });
        let (mut loads, mut writes, mut live) = (0u32, 0u16, 0u16);
        for op in arithmetic {
            if op.w & 3 != mode || op.r0 >= 16 {
                return None;
            }
            let mut read = |r: u8| {
                let v = *regs.get(r as usize)?;
                live |= (1 << r) & !writes;
                Some(v)
            };
            let src = if matches!(op.kind, K_VINT_RR | K_VSHUF_RR) {
                read(op.r1)?
            } else {
                if loads >= 64
                    || Input::parse(op)? != input
                    || !Address::new(op)?.follows(&addr, u64::from(loads) * u64::from(input.bytes))
                {
                    return None;
                }
                loads += 1;
                Value {
                    origin: 0,
                    inputs: 1 << (loads - 1),
                    kind: None,
                }
            };
            let value = if op.kind == K_PMOVX || op.kind == K_VSHUF_RM && op.x & 63 == VS_MOV {
                src
            } else {
                read(((op.imm >> 8) & 15) as u8)?.combine(src, Binary::parse(op)?)?
            };
            writes |= 1 << op.r0;
            regs[op.r0 as usize] = value;
        }
        let carry = live & writes;
        let kind = regs.get(carry.trailing_zeros() as usize)?.kind?;
        let count = regs
            .iter()
            .enumerate()
            .filter(|(r, v)| carry & (1 << r) != 0 && v.kind == Some(kind))
            .count() as u32;
        if !matches!(count, 1 | 2 | 4)
            || loads % count != 0
            || addr.scale(step.reg) * step.delta != u64::from(loads) * u64::from(input.bytes)
        {
            return None;
        }
        // Prove that a round-robin pass consumes every term in each output
        // once and sends it back to the same register across the backedge.
        let mut primary = [RNONE; 4];
        let mut second = None;
        for (r, value) in regs
            .iter()
            .enumerate()
            .filter(|(r, _)| carry & (1 << r) != 0)
        {
            // A second operation on the same loads (for example min and
            // max) must independently cover exactly the same input stream.
            let k = value.kind?;
            let order = if k == kind {
                &mut primary
            } else {
                let (other, order) = second.get_or_insert((k, [RNONE; 4]));
                if k != *other || mode == VM_V256 || input.extend.is_some() {
                    return None;
                }
                order
            };
            let lane = value.inputs.trailing_zeros();
            if value.origin != 1 << r || lane >= count || order[lane as usize] != RNONE {
                return None;
            }
            let expected = (lane..loads)
                .step_by(count as usize)
                .fold(0u64, |mask, i| mask | (1 << i));
            if expected != value.inputs {
                return None;
            }
            order[lane as usize] = r as u8;
        }
        if second.is_some_and(|(_, order)| order[..count as usize].contains(&RNONE)) {
            return None;
        }
        Some(Self {
            addr,
            cursor,
            kind,
            input,
            mode,
            loads,
            regs: primary,
            second,
            count,
            tail: Tail::plan(arithmetic, &regs, writes & !carry, loads),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        match &self.tail {
            Tail::Complete => 0,
            Tail::Loads(regs) => regs.len(),
            Tail::Replay(ops) => core::mem::size_of_val(&**ops),
        }
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursor.trips(cpu, limit);
        let start = self.addr.at(cpu);
        let bytes = (n * self.loads) as usize * usize::from(self.input.bytes);
        if n == 0 || !mem::tso_vec() || !is_valid_guest_range(start, bytes) {
            return 0;
        }
        let folded = n - u32::from(!matches!(self.tail, Tail::Complete));
        if folded != 0 {
            let groups = folded * self.loads / self.count;
            unsafe {
                match self.count {
                    1 => self.reduce::<1>(cpu, start as usize, groups),
                    2 => self.reduce::<2>(cpu, start as usize, groups),
                    4 => self.reduce::<4>(cpu, start as usize, groups),
                    _ => unreachable!(),
                }
            }
            self.cursor.finish(cpu, folded);
            if folded == n {
                return n;
            }
        }
        match &self.tail {
            Tail::Complete => unreachable!(),
            Tail::Loads(destinations) => {
                let end = start as usize + bytes;
                let p = end - destinations.len() * usize::from(self.input.bytes);
                unsafe { self.finish_loads(cpu, p, destinations) };
            }
            Tail::Replay(ops) => {
                for op in ops {
                    let fx = unsafe { exec(cpu, op) };
                    debug_assert!(matches!(fx, Fx::Done));
                }
            }
        }
        self.cursor.finish(cpu, 1);
        n
    }

    unsafe fn finish_loads(&self, cpu: &mut Cpu, mut p: usize, destinations: &[u8]) {
        let wide = self.mode == VM_V256;
        for (index, &temp) in destinations.iter().enumerate() {
            let (lo, hi) = unsafe { self.input.read(p, wide) };
            p += usize::from(self.input.bytes);
            if temp != RNONE {
                vector::put(cpu, temp, self.mode, lo, hi);
            }
            let lane = index & (self.count as usize - 1);
            let acc = self.regs[lane];
            let a = self.kind.combine(cpu.xmm[acc as usize], lo);
            let b = if wide {
                self.kind.combine(cpu.ymm_hi[acc as usize], hi)
            } else {
                0
            };
            vector::put(cpu, acc, self.mode, a, b);
            if let Some((kind, regs)) = self.second {
                let acc = regs[lane];
                let value = kind.combine(cpu.xmm[acc as usize], lo);
                vector::put(cpu, acc, self.mode, value, 0);
            }
        }
    }

    unsafe fn reduce<const N: usize>(&self, cpu: &mut Cpu, p: usize, groups: u32) {
        if let Some((other, regs)) = self.second {
            let mut a: [u128; N] = core::array::from_fn(|i| cpu.xmm[self.regs[i] as usize]);
            let mut b: [u128; N] = core::array::from_fn(|i| cpu.xmm[regs[i] as usize]);
            #[inline(never)]
            unsafe fn pair<const N: usize>(
                a: &mut [u128; N],
                b: &mut [u128; N],
                mut p: usize,
                groups: u32,
                first: impl Fn(u128, u128) -> u128,
                second: impl Fn(u128, u128) -> u128,
            ) {
                // Keep the accumulators local across the backedge.
                let (mut x, mut y) = (*a, *b);
                for _ in 0..groups {
                    for i in 0..N {
                        let v = unsafe { mem::load128_acq(p) };
                        p += 16;
                        x[i] = first(x[i], v);
                        y[i] = second(y[i], v);
                    }
                }
                (*a, *b) = (x, y);
            }
            use Binary::Int;
            unsafe {
                match (self.kind, other) {
                    (Int(VI_PMINUD), Int(VI_PMAXUD)) => {
                        pair(&mut a, &mut b, p, groups, sk::pminud, sk::pmaxud)
                    }
                    (Int(VI_PMAXUD), Int(VI_PMINUD)) => {
                        pair(&mut b, &mut a, p, groups, sk::pminud, sk::pmaxud)
                    }
                    (first, second) => pair(
                        &mut a,
                        &mut b,
                        p,
                        groups,
                        |a, b| first.combine(a, b),
                        |a, b| second.combine(a, b),
                    ),
                }
            }
            for i in 0..N {
                vector::put(cpu, self.regs[i], self.mode, a[i], 0);
                vector::put(cpu, regs[i], self.mode, b[i], 0);
            }
            return;
        }
        let wide = self.mode == VM_V256;
        let mut sums: [(u128, u128); N] = core::array::from_fn(|i| {
            let r = usize::from(self.regs[i]);
            (cpu.xmm[r], cpu.ymm_hi[r])
        });
        unsafe { self.input.fold(&mut sums, p, groups, self.kind, wide) };
        for (i, (lo, hi)) in sums.into_iter().enumerate() {
            vector::put(cpu, self.regs[i], self.mode, lo, hi);
        }
    }
}

impl Input {
    // The caller bound all N * groups inputs at the decoded width.
    #[inline(always)]
    unsafe fn fold<const N: usize>(
        self,
        sums: &mut [(u128, u128); N],
        p: usize,
        groups: u32,
        kind: Binary,
        wide: bool,
    ) {
        // Give each common operation a small independent loop. Combining
        // all cases in one function makes the compiler spill accumulators
        // across the backedge. The infrequent combinations share a fallback.
        #[inline(never)]
        fn narrow<const N: usize>(
            sums: &mut [(u128, u128); N],
            mut p: usize,
            groups: u32,
            load: impl Fn(usize) -> u128,
            bytes: usize,
            combine: impl Fn(u128, u128) -> u128,
        ) {
            let mut lanes: [u128; N] = core::array::from_fn(|i| sums[i].0);
            for _ in 0..groups {
                for lane in &mut lanes {
                    let lo = load(p);
                    p += bytes;
                    *lane = combine(*lane, lo);
                }
            }
            for (sum, lane) in sums.iter_mut().zip(lanes) {
                sum.0 = lane;
            }
        }
        #[inline(never)]
        fn halves<const N: usize>(
            sums: &mut [(u128, u128); N],
            mut p: usize,
            groups: u32,
            read: impl Fn(usize) -> (u128, u128),
            bytes: usize,
            combine: impl Fn(u128, u128) -> u128,
        ) {
            let mut lanes = *sums;
            for _ in 0..groups {
                for (low, high) in &mut lanes {
                    let (x, y) = read(p);
                    p += bytes;
                    *low = combine(*low, x);
                    *high = combine(*high, y);
                }
            }
            *sums = lanes;
        }
        let load128 = |p| unsafe { mem::load128_acq(p) };
        macro_rules! ordinary {
            ($($op:ident),*) => {
                match kind {
                    $(Binary::Int($op) => {
                        narrow(sums, p, groups, load128, 16, |a, b| Binary::Int($op).combine(a, b))
                    },)*
                    other => narrow(sums, p, groups, load128, 16, |a, b| other.combine(a, b)),
                }
            }
        }
        match (wide, self.extend, kind) {
            (false, None, _) => ordinary!(
                VI_PADDB, VI_PADDW, VI_PADDD, VI_PADDQ, VI_PMINUB, VI_PMAXUB, VI_PMINUW, VI_PMAXUW,
                VI_PMINUD, VI_PMAXUD, VI_PMINSB, VI_PMAXSB, VI_PMINSW, VI_PMAXSW, VI_PMINSD,
                VI_PMAXSD
            ),
            (false, Some(5), Binary::Int(VI_PADDQ)) if self.bytes == 2 => unsafe {
                narrow(
                    sums,
                    p,
                    groups,
                    |p| {
                        let v = mem::load_acq(p, 16);
                        u128::from(v & 255) | (u128::from(v >> 8) << 64)
                    },
                    2,
                    sk::paddq,
                )
            },
            (false, Some(3), Binary::Int(VI_PADDD)) if self.bytes == 4 => unsafe {
                narrow(
                    sums,
                    p,
                    groups,
                    |p| sk::pmovsx_zx(mem::load_acq(p, 32) as u128, 3, false).0,
                    4,
                    sk::paddd,
                )
            },
            (false, _, _) => unsafe {
                narrow(
                    sums,
                    p,
                    groups,
                    |p| self.read(p, false).0,
                    usize::from(self.bytes),
                    |a, b| kind.combine(a, b),
                )
            },
            (true, Some(5), Binary::Int(VI_PADDQ)) if self.bytes == 4 => halves(
                sums,
                p,
                groups,
                |p| unsafe { sk::pmovsx_zx(mem::load_acq(p, 32) as u128, 5, true) },
                4,
                sk::paddq,
            ),
            (true, Some(3), Binary::Int(VI_PADDD)) if self.bytes == 8 => halves(
                sums,
                p,
                groups,
                |p| unsafe { sk::pmovsx_zx(mem::load_acq(p, 64) as u128, 3, true) },
                8,
                sk::paddd,
            ),
            (true, None, kind) => {
                let read = |p| unsafe { vector::load(p, true) };
                match kind {
                    Binary::Int(VI_PMAXUD) => halves(sums, p, groups, read, 32, sk::pmaxud),
                    Binary::Int(VI_PMINUD) => halves(sums, p, groups, read, 32, sk::pminud),
                    Binary::Int(VI_PADDD) => halves(sums, p, groups, read, 32, sk::paddd),
                    Binary::Int(VI_PADDQ) => halves(sums, p, groups, read, 32, sk::paddq),
                    _ => halves(sums, p, groups, read, 32, |a, b| kind.combine(a, b)),
                }
            }
            (true, _, kind) => halves(
                sums,
                p,
                groups,
                |p| unsafe { self.read(p, true) },
                usize::from(self.bytes),
                |a, b| kind.combine(a, b),
            ),
        }
    }
}
