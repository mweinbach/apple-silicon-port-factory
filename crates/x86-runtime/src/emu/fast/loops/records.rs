//! Record initialization through an affine index. Recover the scale of each
//! address temporary from LEA, IMUL, SHL and ADD. Field stores always occur
//! in program order. The loop bound can be in memory, including in a field
//! written by the loop itself, so re-read it after every group of stores.

use super::*;

const MAX_FIELDS: usize = 8;

#[derive(Clone, Copy)]
struct Term {
    reg: u8,
    factor: u64,
}

#[derive(Default)]
struct Scale {
    terms: Vec<Term>,
}

impl Scale {
    fn find(&self, r: u8) -> Option<u64> {
        if r == RNONE {
            return Some(0);
        }
        self.terms
            .iter()
            .rev()
            .find(|t| t.reg == r)
            .map(|t| t.factor)
    }

    fn changed(&self, r: u8, idx: u8) -> bool {
        r < 16 && (r == idx || self.find(r).is_some())
    }

    fn lower(&mut self, op: &FastOp, idx: u8) -> Option<()> {
        if op.w != 64 || !writable(op.r0) || op.r0 == idx {
            return None;
        }
        let factor = match op.kind {
            K_LEA if op.disp == 0 => {
                let addr = Address::new(op)?;
                self.find(addr.base)? + (self.find(addr.index)? << addr.shift)
            }
            K_IMUL_RRI => self.find(op.r1)?.checked_mul(op.imm)?,
            K_SHIFT_RI if op.x == S_SHL && op.imm < 16 => self.find(op.r0)? << op.imm,
            K_ALU_RR if op.x == A_ADD => self.find(op.r0)? + self.find(op.r1)?,
            K_MOV_RR => self.find(op.r1)?,
            _ => return None,
        };
        if !(1..=u16::MAX as u64).contains(&factor) {
            return None;
        }
        self.terms.push(Term { reg: op.r0, factor });
        Some(())
    }

    fn field(&self, op: &FastOp, idx: u8) -> Option<Field> {
        let src = match op.kind {
            K_MOV_MR if op.r1 < 16 && !self.changed(op.r1, idx) => op.r1,
            K_MOV_MI => RNONE,
            _ => return None,
        };
        let mut addr = Address::new(op)?;
        if !matches!(op.w, 8 | 16 | 32 | 64) || addr.scale(idx) != 0 {
            return None;
        }
        let mut stride = 0;
        if let Some(k) = self.find(addr.base) {
            addr.base = RNONE;
            stride += k;
        }
        if let Some(k) = self.find(addr.index) {
            addr.index = RNONE;
            stride += k << addr.shift;
        }
        (stride != 0).then_some(Field {
            addr,
            stride,
            src,
            value: op.imm,
            bits: op.w,
        })
    }
}

struct Field {
    addr: Address,
    stride: u64,
    src: u8,
    value: u64,
    bits: u8,
}

#[derive(Default, Clone, Copy)]
struct Store {
    first: u64,
    stride: u64,
    value: u64,
    bits: u32,
}

enum End {
    Memory(Address),
    Register(u8),
    Immediate(u64),
}

pub(super) struct Records {
    reg: u8,
    width: u8,
    cc: u8,
    end: End,
    terms: Box<[Term]>,
    fields: Box<[Field]>,
}

impl Records {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [copy, advance, rest @ .., test] = body else {
            return None;
        };
        let reg = advance.r0;
        let width = advance.w;
        if copy.kind != K_MOV_RR
            || copy.r1 != reg
            || copy.w != width
            || advance.kind != K_INC_R
            || !matches!(width, 32 | 64)
            || !distinct(&[copy.r0, reg])
            || !matches!(cc, 3 | 6 | 13)
            || test.r0 != reg
            || test.w != width
            || test.x & 63 != A_CMP
        {
            return None;
        }
        let split = rest
            .iter()
            .position(|op| matches!(op.kind, K_MOV_MR | K_MOV_MI))?;
        let (calc, stores) = rest.split_at(split);
        if stores.len() > MAX_FIELDS {
            return None;
        }
        let mut scale = Scale::default();
        scale.terms.push(Term {
            reg: copy.r0,
            factor: 1,
        });
        for op in calc {
            scale.lower(op, reg)?;
        }
        let fields: Option<Box<[_]>> = stores.iter().map(|op| scale.field(op, reg)).collect();
        let end = match test.kind {
            K_CMPJ_RM => {
                let addr = Address::new(test)?;
                if scale.changed(addr.base, reg) || scale.changed(addr.index, reg) {
                    return None;
                }
                End::Memory(addr)
            }
            K_CMPJ_RR if test.r1 < 16 && !scale.changed(test.r1, reg) => End::Register(test.r1),
            K_CMPJ_RI => End::Immediate(test.imm),
            _ => return None,
        };
        Some(Self {
            reg,
            width,
            cc,
            end,
            terms: scale.terms.into_boxed_slice(),
            fields: fields?,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.terms) + core::mem::size_of_val(&*self.fields)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let start = cpu.rget(self.reg, self.width);
        let mask = W_MASK[(self.width >> 4) as usize];
        // A wrapping final increment is fine. Earlier wrap would invalidate
        // the increasing-address proof for any remaining trip.
        let n = u64::from(limit).min((mask - start).saturating_add(1)) as u32;
        let (bound, constant) = match self.end {
            End::Register(r) => (0, cpu.rget(r, self.width)),
            End::Immediate(k) => (0, k & mask),
            End::Memory(a) => {
                let p = a.at(cpu);
                if !is_valid_guest_range(p, usize::from(self.width / 8)) {
                    return 0;
                }
                (p as usize, 0)
            }
        };
        let mut stores = [Store::default(); MAX_FIELDS];
        let stores = &mut stores[..self.fields.len()];
        for (field, slot) in self.fields.iter().zip(&mut *stores) {
            let first = field
                .addr
                .at(cpu)
                .wrapping_add(start.wrapping_mul(field.stride));
            if !span(first, field.stride, usize::from(field.bits / 8), n) {
                return 0;
            }
            let value = if field.src == RNONE {
                field.value
            } else {
                cpu.rget(field.src, field.bits)
            };
            *slot = Store {
                first,
                stride: field.stride,
                value,
                bits: u32::from(field.bits),
            };
        }
        let sign = if self.cc == 13 {
            1u64 << (self.width - 1)
        } else {
            0
        };
        let mut done = 0;
        let (final_value, final_bound) = loop {
            for s in &*stores {
                let dest = s.first + u64::from(done) * s.stride;
                unsafe { mem::store_rel(dest as usize, s.bits, s.value) };
            }
            done += 1;
            let x = start.wrapping_add(u64::from(done)) & mask;
            let end = if bound == 0 {
                constant
            } else {
                unsafe { mem::load_acq(bound, u32::from(self.width)) }
            };
            let again = if self.cc == 6 {
                x != end
            } else {
                (x ^ sign) < (end ^ sign)
            };
            if !again || done == n {
                break (x, end);
            }
        };
        let last = start + u64::from(done - 1);
        for t in &self.terms {
            cpu.rset(t.reg, 64, last.wrapping_mul(t.factor));
        }
        cpu.rset(self.reg, self.width, final_value);
        cpu.update_flags_sub(final_value, final_bound, u32::from(self.width));
        done
    }
}
