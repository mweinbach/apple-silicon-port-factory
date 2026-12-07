//! Integer reductions and dependent pointer walks. A walk can only check
//! its next address after consuming the previous load. Stop at the last
//! complete trip on a bad address and let the normal fault path resume.

use super::control::{Count, Step, Stop};
use super::*;
use crate::emu::features::{host, HostFeatures};

// FEAT_LSE2 permits an unaligned non-exclusive acquire within one aligned
// 16-byte granule. A crossing load must still use the ordinary read + DMB.
// These are addresses, never unaligned Rust references. The asm has a
// compiler memory clobber as well as the architectural acquire.
#[inline(always)]
unsafe fn load_inside_granule<const W: u32>(p: usize) -> u64 {
    debug_assert!(matches!(W, 16 | 32 | 64) && host().has(HostFeatures::LSE2));
    debug_assert_ne!(p % (W as usize / 8), 0);
    if (p & 15) + W as usize / 8 > 16 {
        return unsafe { mem::load_acq_misaligned(p, W) };
    }
    let v: u64;
    unsafe {
        use core::arch::asm;
        match W {
            16 => {
                asm!("ldarh {v:w}, [{p}]", v = out(reg) v, p = in(reg) p, options(nostack, preserves_flags))
            }
            32 => {
                asm!("ldar {v:w}, [{p}]", v = out(reg) v, p = in(reg) p, options(nostack, preserves_flags))
            }
            64 => {
                asm!("ldar {v}, [{p}]", v = out(reg) v, p = in(reg) p, options(nostack, preserves_flags))
            }
            _ => unreachable!(),
        }
    }
    v
}

/// The caller has proved the entire span readable by the guest and all
/// addresses misaligned by the same amount. Unroll the granule check so
/// a periodic crossing falls on a predictable branch. No read is widened,
/// merged, reordered or performed after the last requested element.
pub(super) unsafe fn packed_words<const W: u32>(
    first: u64,
    stride: u64,
    n: u32,
    seed: u64,
    op: u8,
) -> Option<u64> {
    if W == 8 || n < 8 || !host().has(HostFeatures::LSE2) {
        return None;
    }
    debug_assert!(first % u64::from(W / 8) != 0 && stride % u64::from(W / 8) == 0);
    let reduce = |mut acc: u64, f: fn(u64, u64) -> u64| {
        let mut p = first as usize;
        for _ in 0..n / 8 {
            for i in 0..8 {
                let value = unsafe { load_inside_granule::<W>(p + i * stride as usize) };
                acc = f(acc, value);
            }
            p += 8 * stride as usize;
        }
        for _ in 0..n % 8 {
            acc = f(acc, unsafe { load_inside_granule::<W>(p) });
            p += stride as usize;
        }
        acc
    };
    match op {
        A_ADD => Some(reduce(seed, u64::wrapping_add)),
        A_SUB => Some(seed.wrapping_sub(reduce(0, u64::wrapping_add))),
        A_XOR => Some(reduce(seed, |a, b| a ^ b)),
        _ => None,
    }
}

pub(super) struct Reduction {
    addr: Address,
    step: Step,
    stop: Stop,
    endpoint: Option<Address>,
    dst: u8,
    width: u8,
    op: u8,
}

impl Reduction {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (first, second, test, endpoint) = match body {
            [a, b, test] => (a, b, test, None),
            [load, a, b, test] if load.kind == K_ALU_RM && test.kind == K_CMPJ_RR => {
                let (bound, update) = if a.kind == K_LEA && a.r0 == test.r1 {
                    (a, b)
                } else {
                    (b, a)
                };
                if bound.kind != K_LEA
                    || bound.w != 64
                    || bound.r0 != test.r1
                    || !writable(bound.r0)
                {
                    return None;
                }
                (load, update, test, Some(Address::new(bound)?))
            }
            _ => return None,
        };
        let (load, update) = if first.kind == K_ALU_RM {
            (first, second)
        } else {
            (second, first)
        };
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        let op = load.x & 63;
        let dst = load.r0;
        if load.kind != K_ALU_RM
            || !matches!(op, A_ADD | A_SUB | A_XOR | A_OR | A_AND)
            || !matches!(load.w, 8 | 16 | 32 | 64)
            || !writable(dst)
            || dst == step.reg
            || dst == stop.other()
        {
            return None;
        }
        let mut addr = Address::new(load)?;
        if let Some(bound) = endpoint {
            if test.r1 != stop.other()
                || addr.scale(stop.other()) != 0
                || [dst, step.reg, stop.other()]
                    .into_iter()
                    .any(|r| bound.scale(r) != 0)
            {
                return None;
            }
        }
        let stride = addr.scale(step.reg) * step.delta;
        if stride == 0
            || addr.scale(dst) != 0
            || stop.changed(addr.base)
            || stop.changed(addr.index)
        {
            return None;
        }
        if first.kind != K_ALU_RM {
            addr.disp = addr.disp.wrapping_add(stride);
        }
        Some(Self {
            addr,
            step,
            stop,
            endpoint,
            dst,
            width: load.w,
            op,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        // The endpoint may be recalculated from invariant registers on
        // every trip. Bind it without changing state before the range check.
        let stop = match (self.endpoint, self.stop) {
            (
                Some(addr),
                Stop::Compare {
                    cc, width, reverse, ..
                },
            ) => Stop::Compare {
                end: RNONE,
                imm: addr.at(cpu),
                cc,
                width,
                reverse,
            },
            _ => self.stop,
        };
        let n = stop.trips(cpu, self.step, limit);
        let first = self.addr.at(cpu);
        let stride = self.addr.scale(self.step.reg) * self.step.delta;
        if n == 0 || !span(first, stride, usize::from(self.width / 8), n) {
            return 0;
        }
        let value = cpu.rget(self.dst, self.width);
        // Dispatch on width and operator outside the loop. These operations
        // never feed high result bits back into a narrower low part.
        let result = unsafe {
            match self.width {
                8 => self.reduce::<8>(first, stride, n, value),
                16 => self.reduce::<16>(first, stride, n, value),
                32 => self.reduce::<32>(first, stride, n, value),
                64 => self.reduce::<64>(first, stride, n, value),
                _ => unreachable!(),
            }
        };
        cpu.rset(self.dst, self.width, result);
        if let Some(bound) = self.endpoint {
            cpu.rset(self.stop.other(), 64, bound.at(cpu));
        }
        stop.finish(cpu, self.step, n);
        n
    }

    #[inline(always)]
    unsafe fn reduce<const W: u32>(&self, first: u64, stride: u64, n: u32, value: u64) -> u64 {
        let addresses = (0..n).map(|i| (first + stride * u64::from(i)) as usize);
        let mask = u64::from(W / 8 - 1);
        if stride & mask != 0 {
            self.fold(value, addresses.map(|p| unsafe { mem::load_acq(p, W) }))
        } else if first & mask != 0 {
            if let Some(v) = unsafe { packed_words::<W>(first, stride, n, value, self.op) } {
                return v;
            }
            self.fold(
                value,
                addresses.map(|p| unsafe { mem::load_acq_misaligned(p, W) }),
            )
        } else {
            self.fold(
                value,
                addresses.map(|p| unsafe { mem::load_acq_aligned(p, W) }),
            )
        }
    }

    #[inline(always)]
    fn fold(&self, value: u64, words: impl Iterator<Item = u64>) -> u64 {
        match self.op {
            A_ADD => words.fold(value, u64::wrapping_add),
            // Reduce with an associative operator. A release ARM64 build
            // unrolled a subtraction fold into four independent chains
            // and combined those chains with the wrong signs.
            A_SUB => value.wrapping_sub(words.fold(0u64, u64::wrapping_add)),
            A_XOR => words.fold(value, |a, b| a ^ b),
            A_OR => words.fold(value, |a, b| a | b),
            A_AND => words.fold(value, |a, b| a & b),
            _ => unreachable!(),
        }
    }
}

pub(super) struct Chase {
    addr: Address,
    link: u8,
    stop: ChaseStop,
}

enum ChaseStop {
    Count(Count),
    NonNull { increment: Option<(u8, u8)> },
}

impl Chase {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [load, extra @ .., test] = body else {
            return None;
        };
        let link = load.r0;
        if load.kind != K_MOV_RM || load.w != 64 || !writable(link) || cc != 6 {
            return None;
        }
        let mut addr = Address::new(load)?;
        // Pull out an optional invariant base/index. The link itself must
        // contribute exactly once, at unit scale.
        if addr.scale(link) != 1 {
            return None;
        }
        if addr.base == link {
            addr.base = RNONE;
        } else {
            addr.index = RNONE;
        }
        let stop = if let Some(count) = Count::after(test, cc, &body[..body.len() - 1]) {
            if !extra.is_empty() || count.reg == link || addr.scale(count.reg) != 0 {
                return None;
            }
            ChaseStop::Count(count)
        } else {
            if test.kind != K_CMPJ_RR
                || test.x != A_TEST
                || test.w != 64
                || test.r0 != link
                || test.r1 != link
            {
                return None;
            }
            let increment = match extra {
                [] => None,
                [inc]
                    if inc.kind == K_INC_R
                        && matches!(inc.w, 32 | 64)
                        && writable(inc.r0)
                        && inc.r0 != link
                        && addr.scale(inc.r0) == 0 =>
                {
                    Some((inc.r0, inc.w))
                }
                _ => return None,
            };
            ChaseStop::NonNull { increment }
        };
        Some(Self { addr, link, stop })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let offset = self.addr.at(cpu);
        let mut link = cpu.gpr[self.link as usize];
        let n = match self.stop {
            ChaseStop::Count(count) => count.trips(cpu, limit),
            ChaseStop::NonNull { .. } => limit,
        };
        let mut trips = 0;
        while trips < n {
            let next = link.wrapping_add(offset);
            if !is_valid_guest_range(next, 8) {
                break;
            }
            link = unsafe { mem::load_acq(next as usize, 64) };
            trips += 1;
            if matches!(self.stop, ChaseStop::NonNull { .. }) && link == 0 {
                break;
            }
        }
        if trips != 0 {
            cpu.rset(self.link, 64, link);
            match self.stop {
                ChaseStop::Count(count) => count.finish(cpu, trips),
                ChaseStop::NonNull { increment } => {
                    if let Some((reg, width)) = increment {
                        cpu.rset(
                            reg,
                            width,
                            cpu.gpr[reg as usize].wrapping_add(u64::from(trips)),
                        );
                    }
                    cpu.update_flags_logic(link, 64);
                }
            }
        }
        trips
    }
}
