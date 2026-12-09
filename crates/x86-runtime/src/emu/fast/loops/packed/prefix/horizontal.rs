//! Fold two XMM or four YMM inputs and finish with the guest's horizontal
//! shuffle tree. Reassociation is limited to integer reductions. Keep every
//! surviving intermediate, including the non-result lanes and shuffle temps.

use super::*;

// The four lengths are 4/6 (XMM) and 8/10 (YMM). A cached fold keeps
// the input register numbers in the 16-bit payload, four bits each.
pub(in crate::emu) const FIRST: u8 = VECTOR_TAG - 8;
pub(super) const FINAL_PAIR: u8 = FIRST + 4;
const _: () = assert!(scalar::LAST < FIRST);

fn lhs(op: &FastOp) -> u8 {
    (op.imm >> 8) as u8 & 15
}

// Called only after register-prefix validation, including the destination
// and source range checks. The shuffle stages may rename their outputs.
pub(super) fn prepare(ops: &[FastOp]) -> Option<(u8, u16)> {
    if !matches!(ops.len(), 4 | 6 | 8 | 10) {
        return None;
    }
    let wide = ops.len() >= 8;
    let kind = ops[0].x;
    if !matches!(
        kind,
        VI_PADDQ | VI_PADDD | VI_PMINUD | VI_PMAXUD | VI_PMINSD | VI_PMAXSD
    ) {
        return None;
    }
    let binary = |op: &FastOp, mode| (op.kind, op.x, op.w) == (K_VINT_RR, kind, mode);
    let n = if wide { 3 } else { 1 };
    let mut live: [u16; 16] = core::array::from_fn(|i| 1 << i);
    let mut written = 0u16;
    for op in &ops[..n] {
        if !binary(op, if wide { VM_V256 } else { VM_LEG }) {
            return None;
        }
        let (a, b) = (live[lhs(op) as usize], live[op.r1 as usize]);
        if a & b != 0 {
            return None;
        }
        written |= 1 << op.r0;
        live[op.r0 as usize] = a | b;
    }
    let mut value = ops[n - 1].r0;
    let mut sources = live[value as usize];
    if sources.count_ones() != n as u32 + 1 {
        return None;
    }
    let mode = if wide { VM_V128 } else { VM_LEG };
    let uses = |op: &FastOp, a, b| {
        binary(op, mode) && ((lhs(op), op.r1) == (a, b) || (lhs(op), op.r1) == (b, a))
    };
    if wide {
        let (extract, combine) = (&ops[3], &ops[4]);
        // These two VEX.128 writes replace all prior YMM destinations.
        if (extract.kind, extract.w, extract.x, extract.r1, extract.imm)
            != (K_YMM_LANE, 0, 4, value, 1)
            || extract.r0 == value
            || written & !((1 << value) | (1 << extract.r0)) != 0
            || combine.r0 != value
            || !uses(combine, value, extract.r0)
        {
            return None;
        }
    }
    let start = if wide { 5 } else { 1 };
    let last = ops.last()?;
    for (step, pair) in ops[start..ops.len() - 1].chunks_exact(2).enumerate() {
        let (shuffle, combine) = (&pair[0], &pair[1]);
        let imm = if step == 0 { 0xee } else { 0x55 };
        if (
            shuffle.kind,
            shuffle.w,
            shuffle.x,
            shuffle.r1,
            shuffle.imm as u8,
        ) != (K_VSHUF_RR, mode, VS_PSHUFD, value, imm)
            || shuffle.r0 == value
            || !uses(combine, value, shuffle.r0)
        {
            return None;
        }
        value = combine.r0;
    }
    if last.kind != K_MOVD_GX || last.r1 != value {
        return None;
    }
    let mut regs = 0;
    for i in 0..=n {
        regs |= (sources.trailing_zeros() as u16) << (i * 4);
        sources &= sources - 1;
    }
    // In a two-register tree the final shuffle and combine overwrite
    // every earlier destination. Their mode also determines both upper
    // halves. Other trees must still publish renamed temporaries.
    let scratch = ops[ops.len() - 3].r0;
    let pair = scratch != value
        && ops[..ops.len() - 1]
            .iter()
            .all(|op| op.r0 == value || op.r0 == scratch);
    let tag = if pair { FINAL_PAIR } else { FIRST };
    Some((tag + (ops.len() as u8 - 4) / 2, regs))
}

#[inline(always)]
fn tree(
    cpu: &mut Cpu,
    ops: &[FastOp],
    regs: u16,
    pair: bool,
    combine: impl Fn(u128, u128) -> u128,
) {
    let [a, b, c, d] = [0, 4, 8, 12].map(|shift| usize::from((regs >> shift) & 15));
    let wide = ops.len() >= 8;
    let (mut acc, start, mode) = if wide {
        let fold = |v: &[u128; 16]| combine(combine(v[a], v[b]), combine(v[c], v[d]));
        let (lo, hi) = (fold(&cpu.xmm), fold(&cpu.ymm_hi));
        if !pair {
            vector::put(cpu, ops[3].r0, VM_V128, hi, 0);
        }
        (combine(lo, hi), 5, VM_V128)
    } else {
        (combine(cpu.xmm[a], cpu.xmm[b]), 1, VM_LEG)
    };
    if !pair {
        vector::put(cpu, ops[start - 1].r0, mode, acc, 0);
    }
    let mut shuffled = sk::pshufd(acc, 0xee);
    acc = combine(acc, shuffled);
    if ops.len() == start + 5 {
        if !pair {
            vector::put(cpu, ops[start].r0, mode, shuffled, 0);
            vector::put(cpu, ops[start + 1].r0, mode, acc, 0);
        }
        shuffled = sk::pshufd(acc, 0x55);
        acc = combine(acc, shuffled);
    }
    vector::put(cpu, ops[ops.len() - 3].r0, mode, shuffled, 0);
    vector::put(cpu, ops[ops.len() - 2].r0, mode, acc, 0);
    let last = ops.last().unwrap();
    cpu.rset(last.r0, last.w, acc as u64);
}

#[inline(never)]
pub(super) fn run(cpu: &mut Cpu, ops: &[FastOp], regs: u16, pair: bool) {
    match ops[0].x {
        VI_PADDQ => tree(cpu, ops, regs, pair, sk::paddq),
        VI_PADDD => tree(cpu, ops, regs, pair, sk::paddd),
        VI_PMINUD => tree(cpu, ops, regs, pair, sk::pminud),
        VI_PMAXUD => tree(cpu, ops, regs, pair, sk::pmaxud),
        VI_PMINSD => tree(cpu, ops, regs, pair, sk::pminsd),
        VI_PMAXSD => tree(cpu, ops, regs, pair, sk::pmaxsd),
        _ => unreachable!(),
    }
    VECTOR_PREFIX.record(ops.len() as u64);
}
