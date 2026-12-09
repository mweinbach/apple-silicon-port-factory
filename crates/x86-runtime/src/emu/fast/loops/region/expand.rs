//! Compile a conditional byte expansion to table lookups. A record reads
//! up to 16 bytes using the original scalar accesses. Each output byte is
//! either a constant or an input byte ORed with a constant. The condition,
//! masks and all address bases except the induction variable are invariant.
//! A store can modify the next record. Never batch or widen the reads.

use super::*;
use crate::emu::fast::loops::control::{Step, Stop};
use crate::emu::simd_kernels as sk;

pub(super) fn candidate(ops: &[FastOp]) -> bool {
    matches!(ops, [load, mov, .., cmp, branch]
        if matches!(load.kind, K_MOVZX_RM | K_MOV_RM)
            && mov.kind == K_MOVD_XG && mov.r1 == load.r0
            && cmp.kind == K_CMPJ_RI && matches!(cmp.x, A_CMP | A_TEST)
            && matches!(cmp.w, 32 | 64) && cmp.r0 < 16
            && branch.kind == K_JCC && matches!(branch.x, 5 | 6))
}

#[derive(Clone, Copy, Default)]
struct Bytes {
    // Zero means constant. Number input bytes 1..=16 so zero extension,
    // shifts and shuffles transform both words with the same instruction.
    source: u128,
    bits: u128,
}

impl Bytes {
    fn map(self, f: impl Fn(u128) -> u128) -> Self {
        Self {
            source: f(self.source),
            bits: f(self.bits),
        }
    }

    fn or(self, other: Self) -> Option<Self> {
        if self.source != 0 && other.source != 0 && self.source != other.source {
            return None;
        }
        Some(Self {
            source: self.source | other.source,
            bits: self.bits | other.bits,
        })
    }

    #[inline(always)]
    fn apply(self, input: u128) -> u128 {
        use core::arch::aarch64::*;
        unsafe {
            let bytes = |v| core::mem::transmute::<u128, uint8x16_t>(v);
            // A zero selector wraps to 255, which TBL maps to zero.
            let index = vsubq_u8(bytes(self.source), vdupq_n_u8(1));
            let result = vqtbl1q_u8(bytes(input), index);
            core::mem::transmute::<uint8x16_t, u128>(result) | self.bits
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Column {
    first: u64,
    stride: u64,
}

impl Column {
    fn bind(
        op: &FastOp,
        cpu: &Cpu,
        step: Step,
        rows: u32,
        mutable: u16,
        bytes: usize,
    ) -> Option<Self> {
        let addr = Address::new(op)?;
        if [addr.base, addr.index]
            .into_iter()
            .any(|r| r < 16 && mutable & (1 << r) != 0)
        {
            return None;
        }
        let first = addr.at(cpu);
        let stride = addr.scale(step.reg) * step.delta;
        span(first, stride, bytes, rows).then_some(Self { first, stride })
    }

    #[inline(always)]
    fn at(self, row: u32) -> usize {
        (self.first + self.stride * u64::from(row)) as usize
    }
}

#[derive(Clone, Copy, Default)]
struct Read {
    addr: Column,
    reg: u8,
    width: u8,
    bits: u8,
    shift: u8,
}

#[derive(Default)]
struct Map {
    reads: [Read; 4],
    stores: [(Column, Bytes); 4],
    nread: usize,
    nstore: usize,
    input_bytes: u8,
    gpr: [u128; 16],
    vectors: [Bytes; 16],
    incoming: u16,
    written: u16,
    clear: u16,
}

impl Map {
    fn load(&mut self, op: &FastOp, addr: Column, bits: u8) -> Option<()> {
        if self.nstore != 0 || self.input_bytes + bits / 8 > 16 {
            return None;
        }
        let shift = self.input_bytes * 8;
        *self.reads.get_mut(self.nread)? = Read {
            addr,
            reg: op.r0,
            width: op.w,
            bits,
            shift,
        };
        self.nread += 1;
        self.input_bytes += bits / 8;
        let indices = 0x100f0e0d0c0b0a090807060504030201u128;
        self.gpr[op.r0 as usize] = (indices >> shift) & ((1u128 << bits) - 1);
        Some(())
    }

    fn read(&mut self, cpu: &Cpu, reg: u8) -> Option<Bytes> {
        let value = *self.vectors.get(usize::from(reg))?;
        if self.written & (1 << reg) != 0 {
            return Some(value);
        }
        self.incoming |= 1 << reg;
        Some(Bytes {
            source: 0,
            bits: cpu.xmm[reg as usize],
        })
    }

    fn vector(&mut self, cpu: &Cpu, op: &FastOp) -> Option<()> {
        if op.r0 >= 16 || self.incoming & (1 << op.r0) != 0 {
            return None;
        }
        let mode = if op.kind == K_PMOVX { op.w & 3 } else { op.w };
        if !matches!(mode, VM_LEG | VM_V128) {
            return None;
        }
        let value = match op.kind {
            K_MOVD_XG if op.imm == 32 => {
                let source = *self.gpr.get(op.r1 as usize)?;
                if source == 0 {
                    return None;
                }
                Bytes { source, bits: 0 }
            }
            K_PMOVX if op.x == 0 && matches!(op.w >> 2, 1 | 3 | 5 | 7 | 9 | 11) => self
                .read(cpu, op.r1)?
                .map(|x| sk::pmovsx_zx(x, op.w >> 2, false).0),
            K_VSHUF_RR => {
                let b = self.read(cpu, op.r1)?;
                let imm = op.imm as u8;
                match op.x {
                    VS_MOV => b,
                    VS_OR => self.read(cpu, ((op.imm >> 8) & 15) as u8)?.or(b)?,
                    VS_PSHUFD => b.map(|x| sk::pshufd(x, imm)),
                    VS_PSLLD_I | VS_PSRLD_I if imm % 8 == 0 => {
                        b.map(|x| sk::pshift_d(x, u64::from(imm), u8::from(op.x == VS_PSRLD_I)))
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        // A read of an entry vector followed by a write creates a
        // dependence between rows, even if both refer to this instruction.
        if self.incoming & (1 << op.r0) != 0 {
            return None;
        }
        self.vectors[op.r0 as usize] = value;
        self.written |= 1 << op.r0;
        if mode == VM_V128 {
            self.clear |= 1 << op.r0;
        }
        Some(())
    }

    #[inline(never)]
    unsafe fn execute(&self, cpu: &mut Cpu, rows: u32) {
        let reads = &self.reads[..self.nread];
        let stores = &self.stores[..self.nstore];
        let mut record = 0;
        for i in 0..rows {
            record = 0;
            for load in reads {
                let v = unsafe { mem::load_acq(load.addr.at(i), u32::from(load.bits)) };
                record |= u128::from(v) << load.shift;
            }
            for &(addr, value) in stores {
                unsafe { mem::store128_rel(addr.at(i), value.apply(record)) };
            }
        }
        // Recover every last write from the actual last loads. A replay
        // from memory would observe intervening stores on overlap.
        for load in reads {
            let val = (record >> load.shift) as u64 & W_MASK[(load.bits >> 4) as usize];
            cpu.rset(load.reg, load.width, val);
        }
        let mut live = self.written;
        while live != 0 {
            let reg = live.trailing_zeros() as u8;
            live &= live - 1;
            let mode = if self.clear & (1 << reg) == 0 {
                VM_LEG
            } else {
                VM_V128
            };
            vector::put(cpu, reg, mode, self.vectors[reg as usize].apply(record), 0);
        }
    }
}

pub(super) unsafe fn run(
    cpu: &mut Cpu,
    blocks: &Blocks<'_>,
    ops: &[FastOp],
    budget: u32,
) -> Option<Progress> {
    if !mem::tso() || !mem::tso_vec() {
        return None;
    }
    let [inputs @ .., cmp, branch] = ops else {
        return None;
    };
    let (slot, latch) = blocks.get(branch.imm)?;
    let (jump, side) = blocks.get(next(branch))?.1.split_last()?;
    if jump.kind != K_JMP || jump.imm != branch.imm {
        return None;
    }
    let [outputs @ .., inc, test, back] = latch else {
        return None;
    };
    if back.kind != K_JCC || !matches!(test.kind, K_CMPJ_RR | K_CMPJ_RI) {
        return None;
    }
    let cc = if back.imm == ops[0].ip {
        back.x
    } else if next(back) == ops[0].ip && (1..=16).contains(&back.x) {
        ((back.x - 1) ^ 1) + 1
    } else {
        return None;
    };
    let step = Step::parse(inc)?;
    let stop = Stop::parse(test, cc, step)?;
    let val = cpu.rget(cmp.r0, cmp.w);
    let imm = cmp.imm & W_MASK[(cmp.w >> 4) as usize];
    let zero = if cmp.x == A_TEST {
        val & imm == 0
    } else {
        val == imm
    };
    let skip = zero == (branch.x == 5);
    let cost = (ops.len() + latch.len() + if skip { 0 } else { side.len() + 1 }) as u32;
    let limit = (budget / cost).min(u32::from(u16::MAX));
    let rows = stop.trips(cpu, step, limit);
    if rows == 0 {
        return None;
    }
    let selected = if skip { &[][..] } else { side };
    let body = || inputs.iter().chain(selected).chain(outputs);
    let mut mutable = 0u16;
    for op in body().filter(|op| matches!(op.kind, K_MOVZX_RM | K_MOV_RM)) {
        if !writable(op.r0) || op.r0 == step.reg || op.r0 == stop.other() {
            return None;
        }
        mutable |= 1 << op.r0;
    }
    if cmp.r0 == step.reg || mutable & (1 << cmp.r0) != 0 {
        return None;
    }
    let mut plan = Map::default();
    for op in body() {
        let bind = |size| Column::bind(op, cpu, step, rows, mutable, size);
        match op.kind {
            K_MOVZX_RM | K_MOV_RM => {
                let bits = match (op.kind, op.w, op.x & 63) {
                    (K_MOVZX_RM, 32 | 64, bits @ (8 | 16)) => bits,
                    (K_MOV_RM, 32, _) => 32,
                    _ => return None,
                };
                plan.load(op, bind(usize::from(bits / 8))?, bits)?;
            }
            K_VST if op.w == 4 << 4 => {
                let value = plan.read(cpu, op.r1)?;
                *plan.stores.get_mut(plan.nstore)? = (bind(16)?, value);
                plan.nstore += 1;
            }
            _ => plan.vector(cpu, op)?,
        }
    }
    if plan.nstore == 0 {
        return None;
    }
    unsafe { plan.execute(cpu, rows) };
    stop.finish(cpu, step, rows);
    let chains = if skip { 2 } else { 3 };
    Some(progress(
        &EXPAND,
        cost * rows - 1,
        chains * rows - 1,
        Resume::Branch(slot),
    ))
}
