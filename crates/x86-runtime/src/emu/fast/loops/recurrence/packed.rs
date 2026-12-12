//! Exact iteration composition for byte selection and modular reductions.
//! No floating point, saturation of the running sum, memory or flag inputs.

use super::*;
use crate::emu::simd_kernels as sk;

pub(super) fn xmm(op: &FastOp) -> bool {
    matches!(op.kind, K_VSHUF_RR | K_VINT_RR)
        && matches!(op.w & 3, VM_LEG | VM_V128)
        && op.r0 < 16
        && op.r1 < 16
}

pub(super) fn lhs(op: &FastOp) -> u8 {
    ((op.imm >> 8) & 15) as u8
}

#[derive(Clone, Copy)]
pub(in crate::emu) struct Shuffle {
    pub dst: u8,
    /// Labels 1 through 16 refer to input bytes. Label 0 selects zero.
    labels: u128,
    vex: bool,
}

impl Shuffle {
    const ID: u128 = 0x100f_0e0d_0c0b_0a09_0807_0605_0403_0201;

    pub(super) fn parse(expr: &[FastOp]) -> Option<Self> {
        let dst = expr.first()?.r0;
        let mut labels = Self::ID;
        let mut vex = false;
        for op in expr {
            if !xmm(op) || op.kind != K_VSHUF_RR || op.r0 != dst || op.r1 != dst {
                return None;
            }
            let sub = op.x & 63;
            match sub {
                VS_PSHUFD | VS_PSHUFLW | VS_PSHUFHW | VS_PSRLDQ_I | VS_PSLLDQ_I | VS_DDUP
                | VS_VPERMILPD_I => {}
                VS_PALIGNR | VS_SHUFPS | VS_SHUFPD | VS_UNPCKLBW..=VS_UNPCKHQDQ
                    if lhs(op) == dst => {}
                _ => return None,
            }
            // Applying any permitted shuffle to labels recovers its map,
            // including duplicated bytes and the zero-filled region.
            labels = crate::emu::fast::exec::vshuf(sub, labels, labels, op.imm as u8);
            vex |= op.w & 3 == VM_V128;
        }
        Some(Self { dst, labels, vex })
    }

    #[inline]
    fn indices(labels: u128) -> u128 {
        // 0 becomes 0xff. Both PSHUFB and a one-vector TBL select zero.
        sk::psubb(labels, u128::MAX / 255)
    }

    /// A byte rotation can be composed for a runtime trip count with
    /// one lookup. Checking the whole map excludes duplicates and zeros.
    pub(in crate::emu) fn byte_rotation(self) -> Option<u32> {
        let bytes = u32::from((self.labels as u8).checked_sub(1)?);
        (Self::ID.rotate_right(8 * bytes) == self.labels).then_some(bytes)
    }

    pub(in crate::emu) fn folded_indices(self, mut trips: u32) -> Option<u128> {
        let mut out = Self::ID;
        let mut power = self.labels;
        while trips != 0 {
            let indices = Self::indices(power);
            if trips & 1 != 0 {
                out = sk::pshufb(out, indices);
            }
            power = sk::pshufb(power, indices);
            trips >>= 1;
        }
        (out != Self::ID).then(|| Self::indices(out))
    }

    pub(super) fn run(self, cpu: &mut Cpu, trips: u32) {
        let d = self.dst as usize;
        if let Some(idx) = self.folded_indices(trips) {
            cpu.xmm[d] = sk::pshufb(cpu.xmm[d], idx);
        }
        if self.vex {
            cpu.clear_ymm_hi_reg(d);
        }
    }
}

pub(in crate::emu) struct Packed {
    /// Execute the invariant prefix once. The original consumer and
    /// trailing copies run once after accumulating the extra contributions.
    expr: Box<[FastOp]>,
    pub slot: usize,
    pub sum: Sum,
}

#[derive(Clone, Copy)]
pub(in crate::emu) enum Sum {
    Lanes {
        dst: u8,
        src: u8,
        size: u8,
        sub: bool,
    },
    Mask {
        dst: u8,
        src: u8,
        wide: bool,
        sub: bool,
    },
}

impl Packed {
    pub(super) fn parse(expr: &[FastOp], counter: u8) -> Option<Self> {
        // Extra live-out copies are permitted, provided their incoming
        // values cannot carry a dependence around the backedge.
        let slot = expr
            .iter()
            .rposition(|op| !(xmm(op) && op.kind == K_VSHUF_RR && op.x & 63 == VS_MOV))?;
        let op = &expr[slot];
        let dst = op.r0;
        let src = op.r1;
        if dst == src || dst >= 16 || src >= 16 {
            return None;
        }
        let (sum, prefix, input, acc) = match op.kind {
            K_VINT_RR if xmm(op) && op.x & 63 <= VI_PSUBQ && lhs(op) == dst => (
                Sum::Lanes {
                    dst,
                    src,
                    size: op.x & 3,
                    sub: op.x & 63 >= VI_PSUBB,
                },
                &expr[..slot],
                src,
                1u16 << dst,
            ),
            K_ALU_RR
                if matches!(op.w, 32 | 64)
                    && matches!(op.x, A_ADD | A_SUB)
                    && writable(dst)
                    && writable(src)
                    && dst != counter
                    && src != counter =>
            {
                let (mask, prefix) = expr[..slot].split_last()?;
                if mask.kind != K_MOVMSK
                    || mask.r0 != src
                    || mask.r1 >= 16
                    || !matches!(mask.w, 32 | 64)
                    || !matches!(mask.x, 0 | 2 | 4)
                {
                    return None;
                }
                (
                    Sum::Mask {
                        dst,
                        src,
                        wide: op.w == 64,
                        sub: op.x == A_SUB,
                    },
                    prefix,
                    mask.r1,
                    0,
                )
            }
            _ => return None,
        };
        let tail = &expr[slot + 1..];
        let mut changed = 0u16;
        for o in prefix.iter().chain(tail) {
            if !xmm(o) {
                return None;
            }
            changed |= 1 << o.r0;
        }
        if changed & acc != 0 {
            return None;
        }
        let mut available = !(changed | acc);
        for o in prefix {
            // Conservatively require both operands except for a full MOV.
            let unary = o.kind == K_VSHUF_RR && o.x & 63 == VS_MOV;
            if available & (1 << o.r1) == 0 || (!unary && available & (1 << lhs(o)) == 0) {
                return None;
            }
            available |= 1 << o.r0;
        }
        if available & (1 << input) == 0 {
            return None;
        }
        available |= acc;
        for o in tail {
            if available & (1 << o.r1) == 0 {
                return None;
            }
            available |= 1 << o.r0;
        }
        Some(Self {
            expr: expr.into(),
            slot,
            sum,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.expr)
    }

    pub(super) fn run(&self, cpu: &mut Cpu, trips: u32) {
        // All these decoded ops are register-only, non-branching and
        // cannot fault. The caller issues the final counter update.
        let apply = |cpu: &mut Cpu, ops: &[FastOp]| {
            for op in ops {
                let fx = unsafe { exec(cpu, op) };
                debug_assert!(matches!(fx, Fx::Done));
            }
        };
        apply(cpu, &self.expr[..self.slot]);
        self.sum.advance(cpu, trips - 1);
        apply(cpu, &self.expr[self.slot..]);
    }
}

impl Sum {
    fn advance(self, cpu: &mut Cpu, extra: u32) {
        match self {
            Sum::Lanes {
                dst,
                src,
                size,
                sub,
            } => {
                let a = cpu.xmm[dst as usize];
                let b = cpu.xmm[src as usize];
                let n = if sub {
                    u64::from(extra).wrapping_neg()
                } else {
                    u64::from(extra)
                };
                cpu.xmm[dst as usize] = add_scaled(size, a, b, n);
            }
            Sum::Mask {
                dst,
                src,
                wide,
                sub,
            } => {
                let v = cpu.gpr[src as usize].wrapping_mul(u64::from(extra));
                let a = cpu.gpr[dst as usize];
                cpu.rset(
                    dst,
                    if wide { 64 } else { 32 },
                    if sub {
                        a.wrapping_sub(v)
                    } else {
                        a.wrapping_add(v)
                    },
                );
            }
        }
    }
}

/// Add n identical vectors to a in the specified wrapping lane width.
pub(super) fn add_scaled(size: u8, a: u128, b: u128, n: u64) -> u128 {
    // Multiplication and addition wrap separately in each
    // lane. No carries may flow into the adjacent element.
    fn scale<const BITS: u32>(a: u128, b: u128, n: u64) -> u128 {
        let mask = (1u128 << BITS) - 1;
        let mut out = 0u128;
        for i in 0..128 / BITS {
            let x = (a >> (BITS * i)) as u64;
            let y = (b >> (BITS * i)) as u64;
            let z = x.wrapping_add(y.wrapping_mul(n));
            out |= (u128::from(z) & mask) << (BITS * i);
        }
        out
    }
    match size {
        0 => scale::<8>(a, b, n),
        1 => scale::<16>(a, b, n),
        2 => scale::<32>(a, b, n),
        _ => scale::<64>(a, b, n),
    }
}
