//! Map one or two ordered input streams into independent vector sums.
//! Follow the values through register renaming. Each sum must feed its
//! own entry register, use the same map and consume a unique load group.
//! Invariant lookup tables, compare keys and masks are read at execution.

use super::control::Cursor;
use super::*;
use crate::emu::simd_kernels as sk;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    // MOVZX from a word followed by MOVD from the same GPR.
    Pair,
    Vector(packed::Input),
}

impl Input {
    fn bytes(self) -> usize {
        match self {
            Self::Pair => 2,
            Self::Vector(input) => input.bytes as usize,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Map {
    Select {
        key: u8,
        test: u8,
        reverse: bool,
        invert: bool,
    },
    Tables {
        mask: u8,
        lo: u8,
        hi: u8,
        shift: u8,
        bias: u8,
    },
    Distance,
}

impl Map {
    fn invariants(self) -> u16 {
        match self {
            Self::Select { key, .. } => 1 << key,
            Self::Tables {
                mask, lo, hi, bias, ..
            } => (1 << mask) | (1 << lo) | (1 << hi) | (1 << bias),
            Self::Distance => 0,
        }
    }

    fn add(self) -> u8 {
        match self {
            Self::Select { .. } => VI_PADDD,
            _ => VI_PADDQ,
        }
    }
}

#[derive(Clone, Copy)]
enum Term {
    Entry(u8),
    Load(u8),
    Shift(u8, u8),
    Masked(u8, u8, u8),
    Lookup(u8, u8, u8, u8),
    TableSum(u8, u8, u8, u8, u8),
    Comparison(u8, u8, u8, bool),
    Min(u8, u8),
    Max(u8, u8),
    Difference(u8, u8),
    Value(Map, u8, Option<u8>),
    Sum(Map, u8, u8, Option<u8>),
}

impl Term {
    fn binary(a: Self, b: Self, op: &FastOp) -> Option<Self> {
        use Term::*;
        let code = op.x & 63;
        Some(match (op.kind, code, a, b) {
            (K_VINT_RR, VI_PCMPGTD | VI_PCMPEQD, Load(i), Entry(key)) => {
                Comparison(i, key, code, false)
            }
            (K_VINT_RR, VI_PCMPGTD | VI_PCMPEQD, Entry(key), Load(i)) => {
                Comparison(i, key, code, true)
            }
            (K_VSHUF_RR, VS_AND | VS_ANDN, Comparison(i, key, test, reverse), Load(j))
                if i == j =>
            {
                Value(
                    Map::Select {
                        key,
                        test,
                        reverse,
                        invert: code == VS_ANDN,
                    },
                    i,
                    None,
                )
            }
            (K_VSHUF_RR, VS_AND, Load(i), Comparison(j, key, test, reverse)) if i == j => Value(
                Map::Select {
                    key,
                    test,
                    reverse,
                    invert: false,
                },
                i,
                None,
            ),
            (K_VSHUF_RR, VS_AND, Load(i), Entry(mask))
            | (K_VSHUF_RR, VS_AND, Entry(mask), Load(i)) => Masked(i, 0, mask),
            (K_VSHUF_RR, VS_AND, Shift(i, n), Entry(mask))
            | (K_VSHUF_RR, VS_AND, Entry(mask), Shift(i, n)) => Masked(i, n, mask),
            (K_VSHUF_RR, VS_PSHUFB, Entry(table), Masked(i, n, mask)) => Lookup(i, n, mask, table),
            (K_VINT_RR, VI_PADDB, Lookup(i, 0, mask, lo), Lookup(j, shift, m, hi))
            | (K_VINT_RR, VI_PADDB, Lookup(j, shift, m, hi), Lookup(i, 0, mask, lo))
                if i == j && m == mask =>
            {
                TableSum(i, mask, lo, hi, shift)
            }
            (K_VINT_RR, VI_PSADBW, TableSum(i, mask, lo, hi, shift), Entry(bias))
            | (K_VINT_RR, VI_PSADBW, Entry(bias), TableSum(i, mask, lo, hi, shift)) => Value(
                Map::Tables {
                    mask,
                    lo,
                    hi,
                    shift,
                    bias,
                },
                i,
                None,
            ),
            (K_VINT_RR, VI_PMINUB, Load(i), Load(j)) if i != j => Min(i.min(j), i.max(j)),
            (K_VINT_RR, VI_PMAXUB, Load(i), Load(j)) if i != j => Max(i.min(j), i.max(j)),
            (K_VINT_RR, VI_PSUBB, Max(i, j), Min(x, y)) if (i, j) == (x, y) => Difference(i, j),
            (K_VINT_RR, _, Entry(r), Value(map, i, j))
            | (K_VINT_RR, _, Value(map, i, j), Entry(r))
                if code == map.add() =>
            {
                Sum(map, r, i, j)
            }
            _ => return None,
        })
    }
}

pub(super) struct Mapped {
    cursor: Cursor,
    starts: [Address; 2],
    input: Input,
    map: Map,
    mode: u8,
    regs: [u8; 4],
    lanes: u8,
    split: bool,
    tail: Box<[FastOp]>,
}

impl Mapped {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (ops, cursor) = Cursor::split(body, cc)?;
        let first = ops.first()?;
        let (input, mode) = if first.kind == K_MOVZX_RM {
            (Input::Pair, ops.get(1)?.w & 3)
        } else {
            (Input::Vector(packed::Input::parse(first)?), first.w & 3)
        };
        if !matches!(mode, VM_LEG | VM_V128) {
            return None;
        }
        let mut loads = Vec::new();
        let mut terms: [Term; 16] = core::array::from_fn(|r| Term::Entry(r as u8));
        let (mut live, mut written, mut gprs) = (0u16, 0u16, 0u16);
        let mut it = ops.iter();
        while let Some(ins) = it.next() {
            let pair = ins.kind == K_MOVZX_RM;
            let op = if pair {
                let mov = it.next()?;
                if input != Input::Pair
                    || ins.x & 63 != 16
                    || !matches!(ins.w, 32 | 64)
                    || !writable(ins.r0)
                    || cursor.protected(ins.r0)
                    || mov.kind != K_MOVD_XG
                    || mov.r1 != ins.r0
                    || !matches!(mov.imm, 32 | 64)
                {
                    return None;
                }
                gprs |= 1 << ins.r0;
                mov
            } else {
                ins
            };
            if op.r0 >= 16 || op.w & 3 != mode {
                return None;
            }
            let mut read = |r: u8| {
                let v = *terms.get(r as usize)?;
                live |= (1 << r) & !written;
                Some(v)
            };
            let value = match op.kind {
                K_MOVD_XG if pair => {
                    loads.push(Address::new(ins)?);
                    Term::Load((loads.len() - 1) as u8)
                }
                K_PMOVX if op.x & 0x20 == 0 && op.w >> 2 == 5 => {
                    let Term::Difference(i, j) = read(op.r1)? else {
                        return None;
                    };
                    Term::Value(Map::Distance, i, Some(j))
                }
                K_PMOVX | K_VSHUF_RM
                    if (op.kind == K_PMOVX || op.x & 63 == VS_MOV)
                        && input == Input::Vector(packed::Input::parse(op)?) =>
                {
                    loads.push(Address::new(op)?);
                    Term::Load((loads.len() - 1) as u8)
                }
                K_VSHUF_RR if op.x == VS_MOV => read(op.r1)?,
                K_VSHUF_RR if op.x == VS_PSRLW_I => {
                    let Term::Load(i) = read(op.r1)? else {
                        return None;
                    };
                    Term::Shift(i, op.imm as u8)
                }
                K_VSHUF_RR | K_VINT_RR => {
                    Term::binary(read(((op.imm >> 8) & 15) as u8)?, read(op.r1)?, op)?
                }
                _ => return None,
            };
            terms[op.r0 as usize] = value;
            written |= 1 << op.r0;
        }
        let carried = live & written;
        let lanes = carried.count_ones() as usize;
        if !matches!(lanes, 1 | 2 | 4) {
            return None;
        }
        let Term::Sum(map, ..) = terms[carried.trailing_zeros() as usize] else {
            return None;
        };
        let paired = map == Map::Distance;
        if map.invariants() & written != 0
            || paired != (input == Input::Pair)
            || loads.len() != lanes * if paired { 2 } else { 1 }
        {
            return None;
        }
        // Two streams may be interleaved or loaded one at a time. The
        // schedule must account for every original address, in order.
        for split in [false, true] {
            let indices = |i| {
                if !paired {
                    (i, None)
                } else if split {
                    (i, Some(i + lanes))
                } else {
                    (2 * i, Some(2 * i + 1))
                }
            };
            let starts = [loads[0], loads[indices(0).1.unwrap_or(0)]];
            let bytes = input.bytes() as u64;
            if starts.iter().any(|&addr| {
                !cursor.valid_address(addr)
                    || addr.scale(cursor.step.reg) * cursor.step.delta != lanes as u64 * bytes
                    || [addr.base, addr.index]
                        .into_iter()
                        .any(|r| r < 16 && gprs & (1 << r) != 0)
            }) {
                continue;
            }
            let mut regs = [RNONE; 4];
            for (lane, reg) in regs[..lanes].iter_mut().enumerate() {
                let (i, j) = indices(lane);
                let offset = lane as u64 * bytes;
                if !loads[i].follows(&starts[0], offset)
                    || j.is_some_and(|j| !loads[j].follows(&starts[1], offset))
                {
                    break;
                }
                for (r, &value) in terms.iter().enumerate() {
                    if let Term::Sum(m, acc, x, y) = value {
                        if acc as usize == r
                            && m == map
                            && x as usize == i
                            && y.map(usize::from) == j
                        {
                            *reg = acc;
                        }
                    }
                }
            }
            // Every sum whose input is its own entry register is carried.
            // Requiring exactly this many distinct complete lanes excludes
            // stale temporaries and cross-lane aliases on the backedge.
            if !regs[..lanes].contains(&RNONE) {
                return Some(Self {
                    cursor,
                    starts,
                    input,
                    map,
                    mode,
                    regs,
                    lanes: lanes as u8,
                    split,
                    tail: ops.into(),
                });
            }
        }
        None
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursor.trips(cpu, limit);
        let starts = self.starts.map(|addr| addr.at(cpu));
        let bytes = n as usize * self.lanes as usize * self.input.bytes();
        if n == 0 || !mem::tso_vec() || !starts.iter().all(|&p| is_valid_guest_range(p, bytes)) {
            return 0;
        }
        if n > 1 {
            let p = starts.map(|a| a as usize);
            unsafe {
                match self.lanes {
                    1 => self.accumulate::<1>(cpu, p, n - 1),
                    2 => self.accumulate::<2>(cpu, p, n - 1),
                    4 => self.accumulate::<4>(cpu, p, n - 1),
                    _ => unreachable!(),
                }
            }
            self.cursor.finish(cpu, n - 1);
        }
        // Replay the last scheduled loads only once. This restores all
        // temporary GPR widths and all legacy/VEX destination state.
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.cursor.finish(cpu, 1);
        n
    }

    unsafe fn accumulate<const N: usize>(&self, cpu: &mut Cpu, starts: [usize; 2], n: u32) {
        let mut sums: [u128; N] = core::array::from_fn(|i| cpu.xmm[self.regs[i] as usize]);
        let reg = |r: u8| cpu.xmm[r as usize];

        #[inline(never)]
        fn single<const N: usize>(
            sums: &mut [u128; N],
            mut p: usize,
            n: u32,
            bytes: usize,
            read: impl Fn(usize) -> u128,
            update: impl Fn(u128, u128) -> u128,
        ) {
            let mut lanes = *sums;
            for _ in 0..n {
                for lane in &mut lanes {
                    *lane = update(*lane, read(p));
                    p += bytes;
                }
            }
            *sums = lanes;
        }

        match (self.map, self.input) {
            (
                Map::Select {
                    key,
                    test,
                    reverse,
                    invert,
                },
                Input::Vector(input),
            ) => {
                let key = reg(key);
                let update = |acc, x| {
                    let keep = match (test, reverse) {
                        (VI_PCMPEQD, _) => sk::pcmpeqd(x, key),
                        (_, true) => sk::pcmpgtd(key, x),
                        (_, false) => sk::pcmpgtd(x, key),
                    };
                    let data = if invert {
                        sk::v_andn(keep, x)
                    } else {
                        sk::v_and(keep, x)
                    };
                    sk::paddd(acc, data)
                };
                if input.extend == Some(3) && input.bytes == 4 && starts[0] & 3 == 0 {
                    // Select the compare once, keeping every mask and sum
                    // in NEON registers for the whole input stream.
                    let read = |p| unsafe {
                        sk::pmovsx_zx(mem::load_acq_aligned(p, 32) as u128, 3, false).0
                    };
                    macro_rules! select {
                        ($cmp:expr, $keep:expr) => {
                            single(&mut sums, starts[0], n, 4, read, |acc, x| {
                                sk::paddd(acc, $keep($cmp(x, key), x))
                            })
                        };
                    }
                    let below = |x, key| sk::pcmpgtd(key, x);
                    match (test, reverse, invert) {
                        (VI_PCMPEQD, _, true) => select!(sk::pcmpeqd, sk::v_andn),
                        (VI_PCMPEQD, _, false) => select!(sk::pcmpeqd, sk::v_and),
                        (_, true, true) => select!(below, sk::v_andn),
                        (_, true, false) => select!(below, sk::v_and),
                        (_, false, true) => select!(sk::pcmpgtd, sk::v_andn),
                        (_, false, false) => select!(sk::pcmpgtd, sk::v_and),
                    }
                } else {
                    single(
                        &mut sums,
                        starts[0],
                        n,
                        input.bytes as usize,
                        |p| unsafe { input.read(p, false).0 },
                        update,
                    );
                }
            }
            (
                Map::Tables {
                    mask,
                    lo,
                    hi,
                    shift,
                    bias,
                },
                Input::Vector(input),
            ) => {
                let (mask, lo, hi, bias) = (reg(mask), reg(lo), reg(hi), reg(bias));
                let update = |acc, x| {
                    let low = sk::pshufb(lo, x & mask);
                    let high = sk::pshufb(hi, sk::pshift_w(x, u64::from(shift), 1) & mask);
                    sk::paddq(acc, sk::psadbw(sk::paddb(low, high), bias))
                };
                if input.extend == Some(11) && input.bytes == 8 {
                    single(
                        &mut sums,
                        starts[0],
                        n,
                        8,
                        |p| unsafe { sk::pmovsx_zx(mem::load_acq(p, 64) as u128, 11, false).0 },
                        update,
                    );
                } else {
                    single(
                        &mut sums,
                        starts[0],
                        n,
                        input.bytes as usize,
                        |p| unsafe { input.read(p, false).0 },
                        update,
                    );
                }
            }
            (Map::Distance, Input::Pair) => {
                let read = |p| unsafe { mem::load_acq(p, 16) as u128 };
                product::fold(&mut sums, starts, n, 2, self.split, read, |acc, x, y| {
                    let delta = sk::psubb(sk::pmaxub(x, y), sk::pminub(x, y));
                    sk::paddq(acc, sk::pmovsx_zx(delta, 5, false).0)
                });
            }
            _ => unreachable!(),
        }
        for (i, sum) in sums.into_iter().enumerate() {
            vector::put(cpu, self.regs[i], self.mode, sum, 0);
        }
    }
}
