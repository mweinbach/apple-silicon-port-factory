//! Indexed scalar streams. The first index may be outside the mask, and an
//! index narrowed by a 32-bit write only loses its high bits at that write.
//! Check the entire numeric address domain, then issue only actual accesses.

use super::control::Count;
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Table(Address);

impl Table {
    pub(super) fn same(self, other: Self) -> bool {
        self.0.follows(&other.0, 0)
    }

    pub(super) fn parse(op: &FastOp, index: u8, changed: &[u8]) -> Option<Self> {
        let mut addr = Address::new(op)?;
        if addr.index != index && addr.base == index && addr.shift == 0 {
            core::mem::swap(&mut addr.base, &mut addr.index);
        }
        if addr.index != index || addr.base == index || changed.contains(&addr.base) {
            return None;
        }
        addr.index = RNONE;
        Some(Self(addr))
    }

    pub(super) fn bind(&self, cpu: &Cpu, max: u64, bytes: usize) -> Option<Bound> {
        let first = self.0.at(cpu);
        let stride = 1usize << self.0.shift;
        let span = (max as usize).checked_mul(stride)?.checked_add(bytes)?;
        is_valid_guest_range(first, span).then_some(Bound {
            first: first as usize,
            stride,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Bound {
    first: usize,
    stride: usize,
}

impl Bound {
    pub(super) fn unit_stride(self) -> bool {
        self.stride == 1
    }

    #[inline(always)]
    pub(super) fn at(self, index: u64) -> usize {
        self.first + index as usize * self.stride
    }

    pub(super) fn aligned(self, bits: u32) -> bool {
        (self.first | self.stride) & (bits as usize / 8 - 1) == 0
    }
}

#[derive(Clone, Copy)]
enum Operand {
    Reg(u8),
    Imm(u64),
}

impl Operand {
    fn parse(op: &FastOp) -> Option<Self> {
        match op.kind {
            K_ALU_RR if op.r1 < 16 => Some(Self::Reg(op.r1)),
            K_ALU_RI => Some(Self::Imm(op.imm)),
            _ => None,
        }
    }

    fn get(self, cpu: &Cpu, width: u8) -> u64 {
        match self {
            Self::Reg(r) => cpu.rget(r, width),
            Self::Imm(x) => x & W_MASK[(width >> 4) as usize],
        }
    }
}

const MAX_LINKS: usize = (BLK_MAX_INSNS - 2) / 2;

pub(super) struct Walk {
    table: Table,
    count: Count,
    reg: u8,
    width: u8,
    narrow: bool,
    masks: Box<[Operand]>,
}

impl Walk {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, body) = body.split_last()?;
        let count = Count::after(test, cc, body)?;
        // A self-move at the head can explicitly zero-extend a 32-bit index.
        let (narrow, body) = match body {
            [op, rest @ ..]
                if op.kind == K_MOV_RR
                    && op.w == 32
                    && op.r0 == op.r1
                    && rest.first()?.r0 == op.r0 =>
            {
                (true, rest)
            }
            _ => (false, body),
        };
        let first = body.first()?;
        let reg = first.r0;
        let width = first.w;
        if !distinct(&[reg, count.reg])
            || !matches!(width, 32 | 64)
            || narrow && width != 32
            || body.len() % 2 != 0
            || body.len() > MAX_LINKS * 2
        {
            return None;
        }
        let table = Table::parse(first, reg, &[count.reg])?;
        let mut masks = Vec::new();
        for pair in body.chunks_exact(2) {
            let (load, and) = (&pair[0], &pair[1]);
            if load.kind != K_MOV_RM
                || load.r0 != reg
                || load.w != width
                || and.r0 != reg
                || and.w != width
                || and.x != A_AND
                || !Table::parse(load, reg, &[count.reg])?
                    .0
                    .follows(&table.0, 0)
            {
                return None;
            }
            let mask = Operand::parse(and)?;
            if matches!(mask,Operand::Reg(r) if r == reg || r == count.reg) {
                return None;
            }
            masks.push(mask);
        }
        Some(Self {
            table,
            count,
            reg,
            width,
            narrow,
            masks: masks.into_boxed_slice(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.masks)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.count.trips(cpu, limit);
        let index = cpu.rget(self.reg, if self.narrow { 32 } else { 64 });
        let mut masks = [0u64; MAX_LINKS];
        let masks = &mut masks[..self.masks.len()];
        let mut max = index;
        for (mask, op) in masks.iter_mut().zip(&self.masks) {
            *mask = op.get(cpu, self.width);
            max = max.max(*mask);
        }
        let Some(table) = self.table.bind(cpu, max, usize::from(self.width / 8)) else {
            return 0;
        };
        let same = masks.iter().all(|&m| m == masks[0]);
        #[inline(always)]
        unsafe fn walk<const W: u32>(
            mut x: u64,
            table: Bound,
            masks: &[u64],
            same: bool,
            n: u32,
        ) -> u64 {
            if same && table.aligned(W) {
                for _ in 0..n as usize * masks.len() {
                    x = unsafe { mem::load_acq_aligned(table.at(x), W) } & masks[0];
                }
            } else {
                for _ in 0..n {
                    for &mask in masks {
                        x = unsafe { mem::load_acq(table.at(x), W) } & mask;
                    }
                }
            }
            x
        }
        let x = unsafe {
            if self.width == 32 {
                walk::<32>(index, table, masks, same, n)
            } else {
                walk::<64>(index, table, masks, same, n)
            }
        };
        cpu.rset(self.reg, self.width, x);
        self.count.finish(cpu, n);
        n
    }
}

pub(super) struct Ring {
    src: Table,
    dst: Table,
    count: Count,
    index: u8,
    index_width: u8,
    temp: u8,
    width: u8,
    delta: u64,
    mask: Operand,
    op: u8,
    rhs: Operand,
}

impl Ring {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [load, mix, store, advance, and, test] = body else {
            return None;
        };
        let count = Count::after(test, cc, &body[..body.len() - 1])?;
        let index = advance.r0;
        let temp = load.r0;
        let changed = [temp, index, count.reg];
        if !distinct(&changed)
            || !matches!(advance.w, 32 | 64)
            || and.r0 != index
            || and.w != advance.w
            || and.x != A_AND
            || load.kind != K_MOV_RM
            || !matches!(load.w, 32 | 64)
            || mix.r0 != temp
            || mix.w != load.w
            || !matches!(mix.x, A_ADD | A_SUB | A_XOR | A_AND | A_OR)
            || store.kind != K_MOV_MR
            || store.r1 != temp
            || store.w != load.w
        {
            return None;
        }
        let delta = match advance.kind {
            K_INC_R => 1,
            K_DEC_R => u64::MAX,
            K_ALU_RI if advance.x == A_ADD => advance.imm,
            K_ALU_RI if advance.x == A_SUB => advance.imm.wrapping_neg(),
            _ => return None,
        };
        let mask = Operand::parse(and)?;
        let rhs = Operand::parse(mix)?;
        if matches!(mask,Operand::Reg(r) if changed.contains(&r))
            || matches!(rhs,Operand::Reg(r) if r == temp || r == index)
        {
            return None;
        }
        Some(Self {
            src: Table::parse(load, index, &changed)?,
            dst: Table::parse(store, index, &changed)?,
            count,
            index,
            index_width: advance.w,
            temp,
            width: load.w,
            delta,
            mask,
            op: mix.x,
            rhs,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.count.trips(cpu, limit);
        let mut index = cpu.gpr[self.index as usize];
        let mask = self.mask.get(cpu, self.index_width);
        let max = mask.max(index);
        let bytes = usize::from(self.width / 8);
        let (Some(src), Some(dst)) = (
            self.src.bind(cpu, max, bytes),
            self.dst.bind(cpu, max, bytes),
        ) else {
            return 0;
        };
        // The first use can observe the full 64-bit counter even when the
        // loop control instruction subsequently writes its 32-bit subregister.
        let mut rhs = self.rhs.get(cpu, self.width);
        let counter = matches!(self.rhs, Operand::Reg(r) if r == self.count.reg);
        let delta = if counter { self.count.delta() } else { 0 };
        let truncate = if counter {
            W_MASK[(self.count.width >> 4) as usize]
        } else {
            u64::MAX
        };
        let mut value = 0;
        macro_rules! transform {
            ($w:literal, $load:ident, $store:ident) => {
                for _ in 0..n {
                    let x = unsafe { mem::$load(src.at(index), $w) };
                    value = match self.op {
                        A_ADD => x.wrapping_add(rhs),
                        A_SUB => x.wrapping_sub(rhs),
                        A_XOR => x ^ rhs,
                        A_AND => x & rhs,
                        A_OR => x | rhs,
                        _ => unreachable!(),
                    };
                    unsafe { mem::$store(dst.at(index), $w, value) };
                    index = index.wrapping_add(self.delta) & mask;
                    rhs = rhs.wrapping_add_signed(delta) & truncate;
                }
            };
        }
        match (
            self.width,
            src.aligned(u32::from(self.width)) && dst.aligned(u32::from(self.width)),
        ) {
            (32, true) => transform!(32, load_acq_aligned, store_rel_aligned),
            (64, true) => transform!(64, load_acq_aligned, store_rel_aligned),
            (32, false) => transform!(32, load_acq, store_rel),
            (64, false) => transform!(64, load_acq, store_rel),
            _ => unreachable!(),
        }
        cpu.rset(self.temp, self.width, value);
        cpu.rset(self.index, self.index_width, index);
        self.count.finish(cpu, n);
        n
    }
}

// A triangular probe advances its stride, wraps the index with a mask and
// tests the high bits of one vector (optionally after a byte comparison).
// Keep the original vector loads. Only the final mask is live outside the
// loop, so the inner branch can test for any high bit directly.
pub(super) struct Probe {
    data: Table,
    delta: u64,
    index: u8,
    stride: u8,
    width: u8,
    mask: Operand,
    mode: u8,
    compare: Option<(u8, u8)>,
    vector: u8,
    dest: u8,
    dest_width: u8,
    test_width: u8,
    repeat_zero: bool,
}

impl Probe {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [step, advance, and, load, mov, test] = body else {
            return None;
        };
        let (index, stride) = (advance.r0, step.r0);
        let changed = [index, stride, mov.r0];
        let mode = load.w & 3;
        if !matches!(cc, 5 | 6)
            || !distinct(&changed)
            || !matches!(step.w, 32 | 64)
            || step.kind != K_ALU_RI
            || step.x != A_ADD
            || advance.kind != K_ALU_RR
            || advance.w != step.w
            || advance.x != A_ADD
            || advance.r1 != stride
            || and.r0 != index
            || and.w != step.w
            || and.x != A_AND
            || !vector::full_width(load)
            || load.r0 >= 16
            || mov.kind != K_MOVMSK
            || mov.x != u8::from(mode == VM_V256)
            || mov.r1 != load.r0
            || !matches!(mov.w, 32 | 64)
            || test.kind != K_CMPJ_RR
            || test.x != A_TEST
            || !matches!(test.w, 32 | 64)
            || test.r0 != mov.r0
            || test.r1 != mov.r0
        {
            return None;
        }
        let mask = Operand::parse(and)?;
        if matches!(mask, Operand::Reg(r) if changed.contains(&r)) {
            return None;
        }
        let lhs = ((load.imm >> 8) & 15) as u8;
        let compare = match (load.kind, load.x & 63) {
            (K_VSHUF_RM, VS_MOV) => None,
            (K_VINT_RM, op @ (VI_PCMPEQB | VI_PCMPGTB)) if lhs != load.r0 => Some((op, lhs)),
            _ => return None,
        };
        Some(Self {
            data: Table::parse(load, index, &changed)?,
            delta: step.imm,
            index,
            stride,
            width: step.w,
            mask,
            mode,
            compare,
            vector: load.r0,
            dest: mov.r0,
            dest_width: mov.w,
            test_width: test.w,
            repeat_zero: cc == 5,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        use crate::emu::simd_kernels as sk;
        if !mem::tso_vec() {
            return 0;
        }
        let mask = self.mask.get(cpu, self.width);
        let wide = self.mode == VM_V256;
        let Some(data) = self.data.bind(cpu, mask, if wide { 32 } else { 16 }) else {
            return 0;
        };
        let mut index = cpu.rget(self.index, self.width);
        let mut stride = cpu.rget(self.stride, self.width);
        let (op, reg) = self.compare.unwrap_or((u8::MAX, 0));
        let lhs = (cpu.xmm[reg as usize], cpu.ymm_hi[reg as usize]);
        let transform = |x, y| match op {
            VI_PCMPGTB => sk::pcmpgtb(x, y),
            VI_PCMPEQB => sk::pcmpeqb(x, y),
            _ => y,
        };
        let (mut lo, mut hi, mut n) = (0, 0, 0);
        let sign = u128::from_le_bytes([0x80; 16]);
        while n < limit {
            // A 32-bit stride write discards high bits. Only the low
            // part feeds the masked 32-bit sum or the final register.
            stride = stride.wrapping_add(self.delta);
            index = index.wrapping_add(stride) & mask;
            let p = data.at(index);
            let (low, high) = unsafe { vector::load(p, wide) };
            lo = transform(lhs.0, low);
            if wide {
                hi = transform(lhs.1, high);
            }
            n += 1;
            if ((lo | hi) & sign == 0) != self.repeat_zero {
                break;
            }
        }
        let result = if wide {
            sk::pmovmskb_ymm(lo, hi)
        } else {
            sk::pmovmskb(lo)
        };
        cpu.rset(self.stride, self.width, stride);
        cpu.rset(self.index, self.width, index);
        vector::put(cpu, self.vector, self.mode, lo, hi);
        cpu.rset(self.dest, self.dest_width, result);
        cpu.update_flags_logic(result, u32::from(self.test_width));
        n
    }
}

/// One or more independently scaled indices derived from the same incoming
/// key. Only the final masked key is carried into the next iteration.
struct GatherInput {
    table: Table,
    factor: u32,
    offset: u32,
    mask: u32,
    dst: u8,
}

pub(super) struct Gather {
    count: Count,
    inputs: Box<[GatherInput]>,
    key: u8,
    acc: u8,
    width: u8,
    xor: bool,
}

impl Gather {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, ops) = body.split_last()?;
        let count = Count::after(test, cc, ops)?;
        let arms = ops.len() / 5;
        if !matches!(arms, 1 | 2 | 4) || ops.len() != arms * 5 {
            return None;
        }
        let key = ops[0].r1;
        let mix = ops.last()?;
        let acc = mix.r0;
        if !matches!(mix.w, 32 | 64) || !matches!(mix.x, A_ADD | A_XOR) {
            return None;
        }
        let mut changed = vec![key, acc, count.reg];
        // With one arm the load needs a separate temporary, otherwise it
        // would erase the incoming sum before the first combination.
        changed.extend(
            ops.chunks_exact(5)
                .take((arms - 1).max(1))
                .map(|stage| stage[3].r0),
        );
        if !distinct(&changed) {
            return None;
        }
        let mut inputs = Vec::with_capacity(arms);
        let mut prev = acc;
        for (i, stage) in ops.chunks_exact(5).enumerate() {
            let [scale, add, mask, load, combine] = stage else {
                unreachable!()
            };
            let index = if i + 1 == arms { key } else { load.r0 };
            if scale.kind != K_IMUL_RRI
                || scale.w != 32
                || scale.r1 != key
                || scale.r0 != index
                || add.kind != K_ALU_RI
                || add.w != 32
                || add.r0 != index
                || !matches!(add.x, A_ADD | A_SUB)
                || mask.kind != K_ALU_RI
                || mask.x != A_AND
                || mask.w != 32
                || mask.r0 != index
                || load.kind != K_MOV_RM
                || load.w != 32
                || combine.kind != K_ALU_RR
                || combine.x != mix.x
                || combine.w != mix.w
                || (combine.r0, combine.r1)
                    != if arms == 1 {
                        (acc, load.r0)
                    } else {
                        (load.r0, prev)
                    }
            {
                return None;
            }
            inputs.push(GatherInput {
                table: Table::parse(load, index, &changed)?,
                factor: scale.imm as u32,
                offset: if add.x == A_ADD {
                    add.imm as u32
                } else {
                    (add.imm as u32).wrapping_neg()
                },
                mask: mask.imm as u32,
                dst: load.r0,
            });
            prev = load.r0;
        }
        Some(Self {
            count,
            inputs: inputs.into(),
            key,
            acc,
            width: mix.w,
            xor: mix.x == A_XOR,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.inputs)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.count.trips(cpu, limit);
        if n == 0 {
            return 0;
        }
        unsafe {
            match self.inputs.len() {
                1 => self.gather::<1>(cpu, n),
                2 => self.gather::<2>(cpu, n),
                4 => self.gather::<4>(cpu, n),
                _ => unreachable!(),
            }
        }
    }

    unsafe fn gather<const N: usize>(&self, cpu: &mut Cpu, n: u32) -> u32 {
        let mut bound = [Bound {
            first: 0,
            stride: 0,
        }; N];
        let mut aligned = true;
        for (addr, arm) in bound.iter_mut().zip(self.inputs.iter()) {
            let Some(table) = arm.table.bind(cpu, u64::from(arm.mask), 4) else {
                return 0;
            };
            // An index mask may establish alignment even at byte scale.
            aligned &= (table.first | (table.stride * arm.mask as usize)) & 3 == 0;
            *addr = table;
        }
        let mut key = cpu.rget(self.key, 32) as u32;
        let mut acc = cpu.rget(self.acc, self.width);
        let mut partials = [0u64; N];
        let mut run = |aligned, xor| {
            for _ in 0..n {
                let seed = key;
                for j in 0..N {
                    let arm = &self.inputs[j];
                    key = seed.wrapping_mul(arm.factor).wrapping_add(arm.offset) & arm.mask;
                    let addr = bound[j].at(u64::from(key));
                    let value = unsafe {
                        if aligned {
                            mem::load_acq_aligned(addr, 32)
                        } else {
                            mem::load_acq(addr, 32)
                        }
                    };
                    acc = if xor {
                        acc ^ value
                    } else {
                        acc.wrapping_add(value)
                    };
                    partials[j] = if N == 1 { value } else { acc };
                }
            }
        };
        match (aligned, self.xor) {
            (true, true) => run(true, true),
            (true, false) => run(true, false),
            (false, xor) => run(false, xor),
        }
        cpu.rset(self.key, 32, u64::from(key));
        for (arm, value) in self.inputs.iter().zip(partials) {
            cpu.rset(arm.dst, if N == 1 { 32 } else { self.width }, value);
        }
        if N == 1 {
            cpu.rset(self.acc, self.width, acc);
        }
        self.count.finish(cpu, n);
        n
    }
}
