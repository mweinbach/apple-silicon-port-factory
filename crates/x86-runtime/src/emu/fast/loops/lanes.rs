//! Ordered independent multiply/add/rotate recurrences. Track the identity
//! of every result through trailing register copies. The next iteration
//! must consume its own lane, even if the compiler shuffled registers.

use super::control::{Step, Stop};
use super::*;

pub(super) struct Lanes {
    load: Address,
    store: Address,
    step: Step,
    stop: Stop,
    inputs: [u8; 4],
    outputs: [u16; 4],
    factors: [u8; 2],
    bits: u8,
    rotate: u8,
    lanes: u8,
}

impl Lanes {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, body) = body.split_last()?;
        let at = body.iter().rposition(|op| op.kind != K_MOV_RR)?;
        if !(6..=24).contains(&at) || at % 6 != 0 {
            return None;
        }
        let step = Step::parse(&body[at])?;
        let stop = Stop::parse(test, cc, step)?;
        let bits = body[0].w;
        if !matches!(bits, 32 | 64) || body[0].kind != K_MOV_RM {
            return None;
        }
        let load = Address::new(&body[0])?;
        let store = Address::new(&body[5])?;
        let factors = [body[1].r1, body[4].r1];
        let rotation = &body[3];
        if factors.iter().any(|&r| r >= 16)
            || rotation.x > 1
            || !(1..u64::from(bits)).contains(&rotation.imm)
        {
            return None;
        }
        let mut inputs = [0; 4];
        let mut result = [None; 16];
        for (lane, chunk) in body[..at].chunks_exact(6).enumerate() {
            let [read, mul, add, rot, scale, write] = chunk else {
                return None;
            };
            let tmp = read.r0;
            let offset = lane as u64 * u64::from(bits / 8);
            if !writable(tmp)
                || chunk.iter().any(|op| op.w != bits)
                || read.kind != K_MOV_RM
                || !Address::new(read)?.follows(&load, offset)
                || (mul.kind, mul.r0, mul.r1) != (K_IMUL_RR, tmp, factors[0])
                || (add.kind, add.r0, add.x) != (K_ALU_RR, tmp, A_ADD)
                || !writable(add.r1)
                || add.r1 == tmp
                || result[add.r1 as usize].is_some()
                || (rot.kind, rot.r0, rot.x, rot.imm) != (K_ROT_RI, tmp, rotation.x, rotation.imm)
                || (scale.kind, scale.r0, scale.r1) != (K_IMUL_RR, tmp, factors[1])
                || write.kind != K_MOV_MR
                || write.r1 != tmp
                || !Address::new(write)?.follows(&store, offset)
            {
                return None;
            }
            inputs[lane] = add.r1;
            result[tmp as usize] = Some(lane);
        }
        for copy in &body[at + 1..] {
            if copy.w != bits || !writable(copy.r0) {
                return None;
            }
            let lane = (*result.get(copy.r1 as usize)?)?;
            result[copy.r0 as usize] = Some(lane);
        }
        let lanes = at / 6;
        for (lane, &reg) in inputs[..lanes].iter().enumerate() {
            if result[reg as usize] != Some(lane) {
                return None;
            }
        }
        let mut outputs = [0; 4];
        for (r, lane) in result.iter().enumerate() {
            if let Some(i) = *lane {
                let reg = r as u8;
                if reg == step.reg
                    || reg == stop.other()
                    || factors.contains(&reg)
                    || load.scale(reg) != 0
                    || store.scale(reg) != 0
                {
                    return None;
                }
                outputs[i] |= 1 << r;
            }
        }
        if factors.iter().any(|&r| r == step.reg || stop.changed(r))
            || [load.base, load.index, store.base, store.index]
                .into_iter()
                .any(|r| stop.changed(r))
        {
            return None;
        }
        Some(Self {
            load,
            store,
            step,
            stop,
            inputs,
            outputs,
            factors,
            bits,
            lanes: lanes as u8,
            rotate: if rotation.x == 0 {
                rotation.imm as u8
            } else {
                bits - rotation.imm as u8
            },
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let src = self.load.at(cpu);
        let dst = self.store.at(cpu);
        let ds = self.load.scale(self.step.reg) * self.step.delta;
        let dd = self.store.scale(self.step.reg) * self.step.delta;
        let bytes = usize::from(self.lanes * (self.bits / 8));
        if n == 0 || !span(src, ds, bytes, n) || !span(dst, dd, bytes, n) {
            return 0;
        }
        let mut acc = self.inputs.map(|r| cpu.rget(r, self.bits));
        let [a, b] = self.factors.map(|r| cpu.rget(r, self.bits));
        // Execute in guest order, including when a store changes a later
        // input. The common four-wide case can be fully unrolled.
        macro_rules! apply {
            ($t:ty, $width:literal, $lanes:expr) => {{
                let mut from = src as usize;
                let mut to = dst as usize;
                for _ in 0..n {
                    for (i, state) in acc[..$lanes].iter_mut().enumerate() {
                        let offset = i * ($width / 8);
                        let x = unsafe { mem::load_acq(from + offset, $width) };
                        let v = (x as $t)
                            .wrapping_mul(a as $t)
                            .wrapping_add(*state as $t)
                            .rotate_left(u32::from(self.rotate))
                            .wrapping_mul(b as $t);
                        *state = v as u64;
                        unsafe { mem::store_rel(to + offset, $width, *state) };
                    }
                    from += ds as usize;
                    to += dd as usize;
                }
            }};
        }
        match (self.bits, self.lanes) {
            (64, 4) => apply!(u64, 64, 4),
            (64, lanes) => apply!(u64, 64, usize::from(lanes)),
            (32, 4) => apply!(u32, 32, 4),
            (_, lanes) => apply!(u32, 32, usize::from(lanes)),
        }
        for (mut mask, value) in self.outputs.into_iter().zip(acc) {
            while mask != 0 {
                cpu.rset(mask.trailing_zeros() as u8, self.bits, value);
                mask &= mask - 1;
            }
        }
        self.stop.finish(cpu, self.step, n);
        n
    }
}
