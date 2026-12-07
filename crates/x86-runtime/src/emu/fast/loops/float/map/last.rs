//! Publish the last row of a floating-point map. All the loads are
//! prevalidated and precede all the stores. An expression slot can encode
//! several renamed destinations. Preserve every output and clear the upper
//! lanes of any register touched by a VEX write, even after a legacy move.

use super::*;

const FIRST_READ: usize = 16;
const FIRST_EXPR: usize = FIRST_READ + 8;
const SIZE: usize = FIRST_EXPR + BLK_MAX_INSNS;

impl Value {
    fn slot(self) -> u8 {
        match self {
            Self::Entry(i) => i,
            Self::Read(i) => FIRST_READ as u8 + i,
            Self::Expr(i) => FIRST_EXPR as u8 + i,
        }
    }
}

pub(super) struct Last {
    ops: Box<[[u8; 4]]>,
    outputs: Box<[(u8, u8)]>,
    stores: [u8; 4],
    clear: u16,
}

impl Last {
    pub(super) fn new(t: &Trace) -> Self {
        let ops = t
            .expr
            .iter()
            .map(|e| [e.op, e.a.slot(), e.b.slot(), e.mask.map_or(0, Value::slot)])
            .collect();
        let outputs = t
            .regs
            .iter()
            .enumerate()
            .filter(|(i, _)| t.written & (1 << i) != 0)
            .map(|(i, v)| (i as u8, v.slot()))
            .collect();
        let mut stores = [0; 4];
        for (dst, (_, v)) in stores.iter_mut().zip(&t.stores) {
            *dst = v.slot();
        }
        Self {
            ops,
            outputs,
            stores,
            clear: t.clear,
        }
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.ops) + core::mem::size_of_val(&*self.outputs)
    }

    #[inline(never)]
    pub(super) unsafe fn publish<T: Element>(&self, cpu: &mut Cpu, rows: &Rows) {
        let count = usize::from(rows.count);
        let mut bank = [0u128; SIZE];
        bank[..16].copy_from_slice(&cpu.xmm);
        let mut slot = FIRST_READ;
        for row in [Some(rows.a), rows.b].into_iter().flatten() {
            for i in 0..count {
                bank[slot] = unsafe { T::load(row.at(rows.n) + i * T::BYTES) }.bits();
                slot += 1;
            }
        }
        let flush = T::BYTES != 16 && crate::emu::denorm::minmax_flush();
        for (i, &[op, a, b, m]) in self.ops.iter().enumerate() {
            let (a, b) = (bank[a as usize], bank[b as usize]);
            bank[FIRST_EXPR + i] = match op {
                LT => sk::cmp_ps(a, b, 1),
                BLEND => sk::blendvps(a, b, bank[m as usize]),
                _ => (a & T::HIGH) | T::unpack(a).binary(op, T::unpack(b), flush).bits(),
            };
        }
        for (i, &slot) in self.stores[..count].iter().enumerate() {
            unsafe { T::unpack(bank[slot as usize]).store(rows.out.at(rows.n) + i * T::BYTES) };
        }
        for &(r, slot) in &self.outputs {
            cpu.xmm[r as usize] = bank[slot as usize];
            if self.clear & (1 << r) != 0 {
                cpu.clear_ymm_hi_reg(r as usize);
            }
        }
    }
}
