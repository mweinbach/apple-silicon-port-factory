//! Increment and compare with a scalar sentinel. Never read ahead or
//! collapse accesses, including when the sentinel is in the first element.

use super::*;

pub(super) struct Scan {
    pub(super) addr: Address,
    pub(super) step: u64,
    needle: u64,
    pub(super) source: u8,
    pub(super) cursor: u8,
    pub(super) width: u8,
    pub(super) repeat_equal: bool,
}

impl Scan {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [a, b] = body else { return None };
        // A post-increment must preserve the flags from the memory
        // compare. ADD and INC are only eligible before that compare.
        let post = b.kind == K_LEA;
        let (inc, cmp) = if post { (b, a) } else { (a, b) };
        let lea = inc.kind == K_LEA && inc.base == inc.r0 && inc.index == RNONE && inc.disp == 1;
        if !matches!(cc, 5 | 6)
            || inc.w != 64
            || !writable(inc.r0)
            || !(lea
                || inc.kind == K_INC_R
                || (inc.kind == K_ALU_RI && inc.x == A_ADD && inc.imm == 1))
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
        let mut addr = Address::new(cmp)?;
        let step = addr.scale(inc.r0);
        if step == 0 {
            return None;
        }
        if post {
            addr.disp = addr.disp.wrapping_sub(step);
        }
        Some(Self {
            addr,
            step,
            needle: cmp.imm & W_MASK[(cmp.w >> 4) as usize],
            source,
            cursor: inc.r0,
            width: cmp.w,
            repeat_equal: cc == 5,
        })
    }

    #[inline]
    pub(super) fn needle(&self, gpr: &[u64; 16]) -> u64 {
        if self.source == RNONE {
            self.needle
        } else {
            gpr[self.source as usize] & W_MASK[(self.width >> 4) as usize]
        }
    }

    #[inline]
    pub(super) fn span(&self, limit: u32) -> u64 {
        self.step * u64::from(limit - 1) + u64::from(self.width / 8)
    }

    #[inline]
    pub(super) unsafe fn read(&self, first: u64, limit: u32, needle: u64) -> (u32, u64) {
        // SAFETY: each access is the original memory compare, with
        // alignment/fence handling identical to Cpu::read_mem.
        unsafe {
            match self.width {
                8 => self.walk::<8>(first, limit, needle),
                16 => self.walk::<16>(first, limit, needle),
                32 => self.walk::<32>(first, limit, needle),
                64 => self.walk::<64>(first, limit, needle),
                _ => unreachable!(),
            }
        }
    }

    #[inline]
    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let first = self.addr.at(cpu).wrapping_add(self.step);
        // Only an arithmetic canonical-range check. No bytes past the
        // current x86 iteration are fetched or assumed to be mapped.
        if !is_valid_guest_range(first, self.span(limit) as usize) {
            return 0;
        }
        let needle = self.needle(&cpu.gpr);
        let (n, value) = unsafe { self.read(first, limit, needle) };
        let result = cpu.gpr[self.cursor as usize].wrapping_add(u64::from(n));
        cpu.rset(self.cursor, 64, result);
        cpu.update_flags_sub(value, needle, u32::from(self.width));
        n
    }

    #[inline(always)]
    unsafe fn walk<const W: u32>(&self, mut addr: u64, limit: u32, needle: u64) -> (u32, u64) {
        // The first address and stride can prove natural alignment
        // for the entire scan. Retain one acquire per guest compare,
        // including the sentinel, without reading any later element.
        macro_rules! scan {
            ($load:ident) => {{
                let mut n = 0;
                loop {
                    let value = unsafe { mem::$load(addr as usize, W) };
                    n += 1;
                    if (value == needle) != self.repeat_equal || n == limit {
                        return (n, value);
                    }
                    addr += self.step;
                }
            }};
        }
        let mask = u64::from(W / 8 - 1);
        if (addr | self.step) & mask == 0 {
            scan!(load_acq_aligned);
        }
        scan!(load_acq);
    }
}

/// Repeated tests of a shared scalar. A flag set by another guest thread
/// may change on any trip. Do not hoist or coalesce the acquire loads.
pub(super) struct Poll {
    addr: Address,
    dest: u8,
    width: u8,
    bits: u8,
    test_width: u8,
    rhs: u64,
    op: u8,
    repeat_equal: bool,
}

impl Poll {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [padding @ .., load, test] = body else {
            return None;
        };
        if !matches!(cc, 5 | 6)
            || padding.iter().any(|op| op.kind != K_NOP)
            || !matches!(load.kind, K_MOV_RM | K_MOVZX_RM)
            || !matches!(load.w, 32 | 64)
            || !writable(load.r0)
            || test.r0 != load.r0
            || !matches!(test.w, 8 | 16 | 32 | 64)
            || !matches!(test.x, A_TEST | A_CMP)
        {
            return None;
        }
        let addr = Address::new(load)?;
        if addr.scale(load.r0) != 0 {
            return None;
        }
        let bits = if load.kind == K_MOVZX_RM {
            load.x & 63
        } else {
            load.w
        };
        if !matches!(bits, 8 | 16 | 32 | 64) || bits > load.w {
            return None;
        }
        let mask = W_MASK[(test.w >> 4) as usize];
        let rhs = match test.kind {
            K_CMPJ_RI => test.imm & mask,
            K_CMPJ_RR if test.r1 == test.r0 && test.x == A_TEST => mask,
            _ => return None,
        };
        Some(Self {
            addr,
            dest: load.r0,
            width: load.w,
            bits,
            test_width: test.w,
            rhs,
            op: test.x,
            repeat_equal: cc == 5,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let p = self.addr.at(cpu);
        if !is_valid_guest_range(p, usize::from(self.bits / 8)) {
            return 0;
        }
        let mask = W_MASK[(self.test_width >> 4) as usize];
        let mut n = 0;
        let last = loop {
            let x = unsafe { mem::load_acq(p as usize, u32::from(self.bits)) };
            let zero = if self.op == A_TEST {
                x & self.rhs == 0
            } else {
                x & mask == self.rhs
            };
            n += 1;
            if zero != self.repeat_equal || n == limit {
                break x;
            }
        };
        cpu.rset(self.dest, self.width, last);
        cpu.cmp_or_test(self.op, last & mask, self.rhs, u32::from(self.test_width));
        n
    }
}
