//! A dependent link load followed by a sentinel test in the new node.
//! Map register copies to their original values. Only the previous and
//! current pointers may feed next-iteration state. Preserve both loads,
//! including the final marker, even for a cycle of length one.

use super::*;

pub(super) struct Nodes {
    link: u8,
    prev_regs: u16,
    next_regs: u16,
    link_disp: u64,
    marker_disp: u64,
    width: u8,
    sentinel: u64,
    repeat_equal: bool,
}

impl Nodes {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, ops) = body.split_last()?;
        if !matches!(cc, 5 | 6)
            || test.kind != K_ALU_MI
            || test.x & 63 != A_CMP
            || !matches!(test.w, 8 | 16 | 32 | 64)
            || test.base >= 16
            || test.index != RNONE
        {
            return None;
        }
        const LOADED: u8 = 16;
        let mut origin: [u8; 16] = core::array::from_fn(|r| r as u8);
        let mut read = None;
        let mut writes = 0u16;
        for op in ops {
            if op.w != 64 || !writable(op.r0) {
                return None;
            }
            let from = match op.kind {
                K_MOV_RM if read.is_none() && op.base < 16 && op.index == RNONE => {
                    read = Some((origin[op.base as usize], op.disp as u64));
                    LOADED
                }
                K_MOV_RR if op.r1 < 16 => origin[op.r1 as usize],
                _ => return None,
            };
            origin[op.r0 as usize] = from;
            writes |= 1 << op.r0;
        }
        let (link, link_disp) = read?;
        if !writable(link)
            || origin[link as usize] != LOADED
            || origin[test.base as usize] != LOADED
        {
            return None;
        }
        let (mut prev_regs, mut next_regs) = (0, 0);
        for (reg, source) in origin.into_iter().enumerate() {
            if writes & (1 << reg) == 0 {
                continue;
            }
            if source == link {
                prev_regs |= 1 << reg;
            } else if source == LOADED {
                next_regs |= 1 << reg;
            } else {
                return None;
            }
        }
        Some(Self {
            link,
            prev_regs,
            next_regs,
            link_disp,
            marker_disp: test.disp as u64,
            width: test.w,
            sentinel: test.imm,
            repeat_equal: cc == 5,
        })
    }

    fn commit(&self, cpu: &mut Cpu, previous: u64, current: u64) {
        for (mut regs, value) in [(self.prev_regs, previous), (self.next_regs, current)] {
            while regs != 0 {
                cpu.rset(regs.trailing_zeros() as u8, 64, value);
                regs &= regs - 1;
            }
        }
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let mut current = cpu.gpr[self.link as usize];
        let (mut previous, mut value, mut trips) = (0, 0, 0);
        let width = u32::from(self.width);
        while trips < limit {
            let p = current.wrapping_add(self.link_disp);
            if !is_valid_guest_range(p, 8) {
                break;
            }
            previous = current;
            current = unsafe { mem::load_acq(p as usize, 64) };
            trips += 1;
            let marker = current.wrapping_add(self.marker_disp);
            if !is_valid_guest_range(marker, (width / 8) as usize) {
                // The link was consumed. Use the normal diagnostic/fault
                // path for the compare instead of reading the link twice.
                self.commit(cpu, previous, current);
                value = unsafe { cpu.read_mem(marker, width) };
                cpu.update_flags_sub(value, self.sentinel, width);
                return trips;
            }
            value = unsafe { mem::load_acq(marker as usize, width) };
            if (value == self.sentinel) != self.repeat_equal {
                break;
            }
        }
        if trips != 0 {
            self.commit(cpu, previous, current);
            cpu.update_flags_sub(value, self.sentinel, width);
        }
        trips
    }
}
