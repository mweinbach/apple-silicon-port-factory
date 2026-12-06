//! Increment and compare with a scalar sentinel. Never read ahead or
//! collapse accesses, including when the sentinel is in the first element.

use super::*;

pub(super) struct Scan {
    addr: Address,
    step: u64,
    needle: u64,
    source: u8,
    cursor: u8,
    width: u8,
    repeat_equal: bool,
}

impl Scan {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [inc, cmp] = body else { return None };
        if !matches!(cc, 5 | 6)
            || inc.w != 64
            || !writable(inc.r0)
            || !(inc.kind == K_INC_R || (inc.kind == K_ALU_RI && inc.x == A_ADD && inc.imm == 1))
            || !matches!(cmp.w, 8 | 16 | 32 | 64)
            || cmp.x & 63 != A_CMP
        {
            return None;
        }
        let source = match cmp.kind {
            K_ALU_MI => RNONE,
            K_ALU_MR if cmp.r1 < 16 && cmp.r1 != inc.r0 => cmp.r1,
            _ => return None,
        };
        let addr = Address::new(cmp)?;
        let step = addr.scale(inc.r0);
        if step == 0 {
            return None;
        }
        Some(Self {
            addr,
            step,
            needle: cmp.imm,
            source,
            cursor: inc.r0,
            width: cmp.w,
            repeat_equal: cc == 5,
        })
    }

    #[inline]
    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let first = self.addr.at(cpu).wrapping_add(self.step);
        // Only an arithmetic canonical-range check. No bytes past the
        // current x86 iteration are fetched or assumed to be mapped.
        let span = self.step * u64::from(limit - 1) + u64::from(self.width / 8);
        if !is_valid_guest_range(first, span as usize) {
            return 0;
        }
        let needle = if self.source == RNONE {
            self.needle
        } else {
            cpu.rget(self.source, self.width)
        };
        // SAFETY: each access is the original memory compare, with
        // alignment/fence handling identical to Cpu::read_mem.
        let (n, value) = unsafe {
            match self.width {
                8 => self.walk::<8>(first, limit, needle),
                16 => self.walk::<16>(first, limit, needle),
                32 => self.walk::<32>(first, limit, needle),
                64 => self.walk::<64>(first, limit, needle),
                _ => unreachable!(),
            }
        };
        let result = cpu.gpr[self.cursor as usize].wrapping_add(u64::from(n));
        cpu.rset(self.cursor, 64, result);
        cpu.update_flags_sub(value, needle, u32::from(self.width));
        n
    }

    #[inline(always)]
    unsafe fn walk<const W: u32>(&self, mut addr: u64, limit: u32, needle: u64) -> (u32, u64) {
        let mut n = 0;
        loop {
            let value = unsafe { mem::load_acq(addr as usize, W) };
            n += 1;
            if (value == needle) != self.repeat_equal || n == limit {
                return (n, value);
            }
            addr += self.step;
        }
    }
}
