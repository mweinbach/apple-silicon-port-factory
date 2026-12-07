//! Load a pointer, then write one or more fields through that pointer.
//! The source slot may itself be a destination, even on a later trip.
//! Resolve the pointer afresh before each group of stores.

use super::control::{Step, Stop};
use super::*;

const MAX_FIELDS: usize = 4;

struct Field {
    offset: Address,
    stride: u64,
    src: u8,
    width: u8,
    imm: u64,
}

#[derive(Clone, Copy, Default)]
struct Bound {
    offset: u64,
    stride: u64,
    bits: u32,
    value: u64,
}

pub(super) struct Indirect {
    load: Address,
    pointer: u8,
    step: Step,
    stop: Stop,
    fields: Box<[Field]>,
    rest: Box<[FastOp]>,
}

impl Indirect {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [load, ops @ .., test] = body else {
            return None;
        };
        if load.kind != K_MOV_RM || load.w != 64 || !(2..=MAX_FIELDS + 1).contains(&ops.len()) {
            return None;
        }
        let pointer = load.r0;
        let load = Address::new(load)?;
        let step = ops.iter().find_map(Step::parse)?;
        let stop = Stop::parse(test, cc, step)?;
        if !distinct(&[pointer, step.reg])
            || stop.other() == pointer
            || load.scale(pointer) != 0
            || stop.changed(load.base)
            || stop.changed(load.index)
        {
            return None;
        }
        let mut advanced = false;
        let mut fields = Vec::with_capacity(ops.len() - 1);
        for op in ops {
            if Step::parse(op).is_some() {
                if advanced {
                    return None;
                }
                advanced = true;
                continue;
            }
            let src = match op.kind {
                K_MOV_MI => RNONE,
                K_MOV_MR
                    if op.r1 < 16
                        && op.r1 != pointer
                        && op.r1 != step.reg
                        && !stop.changed(op.r1) =>
                {
                    op.r1
                }
                _ => return None,
            };
            let mut offset = Address::new(op)?;
            if offset.scale(pointer) != 1
                || stop.changed(offset.base)
                || stop.changed(offset.index)
                || !matches!(op.w, 8 | 16 | 32 | 64)
            {
                return None;
            }
            if offset.base == pointer {
                offset.base = RNONE;
            } else {
                offset.index = RNONE;
            }
            let stride = offset.scale(step.reg) * step.delta;
            if advanced {
                offset.disp = offset.disp.wrapping_add(stride);
            }
            fields.push(Field {
                offset,
                stride,
                src,
                width: op.w,
                imm: op.imm,
            });
        }
        Some(Self {
            load,
            pointer,
            step,
            stop,
            fields: fields.into(),
            rest: body[1..].into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.fields) + core::mem::size_of_val(&*self.rest)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let addr = self.load.at(cpu);
        let stride = self.load.scale(self.step.reg) * self.step.delta;
        if n == 0 || !span(addr, stride, 8, n) {
            return 0;
        }
        let mut fields = [Bound::default(); MAX_FIELDS];
        for (v, field) in fields.iter_mut().zip(&self.fields) {
            *v = Bound {
                offset: field.offset.at(cpu),
                stride: field.stride,
                bits: u32::from(field.width),
                value: if field.src == RNONE {
                    field.imm
                } else {
                    cpu.rget(field.src, field.width)
                },
            };
        }
        let fields = &fields[..self.fields.len()];
        // Resolve common layouts once so each pointed-to record needs
        // only constant-width bounds checks and stores. Keep the general
        // case for heterogeneous structures with an uncommon layout.
        macro_rules! fixed {
            ($n:literal, $first:literal, $other:literal) => {
                self.fill::<$n, $first, $other>(cpu, addr, stride, n, fields)
            };
        }
        unsafe {
            match fields {
                [x] if x.bits == 8 => fixed!(1, 8, 8),
                [x] if x.bits == 16 => fixed!(1, 16, 16),
                [x] if x.bits == 32 => fixed!(1, 32, 32),
                [x] if x.bits == 64 => fixed!(1, 64, 64),
                [x, y] => match (x.bits, y.bits) {
                    (64, 64) => fixed!(2, 64, 64),
                    (64, 32) => fixed!(2, 64, 32),
                    (32, 64) => fixed!(2, 32, 64),
                    (32, 32) => fixed!(2, 32, 32),
                    (32, 16) => fixed!(2, 32, 16),
                    (16, 32) => fixed!(2, 16, 32),
                    _ => fixed!(2, 0, 0),
                },
                [_, _, _] if fields.iter().all(|f| f.bits == 32) => fixed!(3, 32, 32),
                [_, _, _] if fields.iter().all(|f| f.bits == 64) => fixed!(3, 64, 64),
                [_, _, _, _] if fields.iter().all(|f| f.bits == 32) => fixed!(4, 32, 32),
                [_, _, _, _] if fields.iter().all(|f| f.bits == 64) => fixed!(4, 64, 64),
                _ => fixed!(0, 0, 0),
            }
        }
    }

    #[inline(never)]
    unsafe fn fill<const N: usize, const FIRST: u32, const OTHER: u32>(
        &self,
        cpu: &mut Cpu,
        mut addr: u64,
        stride: u64,
        n: u32,
        fields: &[Bound],
    ) -> u32 {
        let fields = if N == 0 { fields } else { &fields[..N] };
        let mut pointer = 0;
        for i in 0..n {
            pointer = unsafe { mem::load_acq(addr as usize, 64) };
            let target = |f: &Bound| {
                pointer
                    .wrapping_add(f.offset)
                    .wrapping_add(u64::from(i) * f.stride)
            };
            let width = |j: usize, f: &Bound| match (FIRST, j) {
                (0, _) => f.bits,
                (_, 0) => FIRST,
                _ => OTHER,
            };
            // Validate all destinations before the first store, never the
            // next pointer. If a destination needs the ordinary fault path,
            // resume this trip immediately after the already consumed load.
            if fields
                .iter()
                .enumerate()
                .any(|(j, f)| !is_valid_guest_range(target(f), width(j, f) as usize / 8))
            {
                return unsafe { self.finish_one(cpu, i, pointer) };
            }
            for (j, field) in fields.iter().enumerate() {
                unsafe {
                    mem::store_rel(target(field) as usize, width(j, field), field.value);
                }
            }
            addr = addr.wrapping_add(stride);
        }
        cpu.rset(self.pointer, 64, pointer);
        self.stop.finish(cpu, self.step, n);
        n
    }

    #[cold]
    unsafe fn finish_one(&self, cpu: &mut Cpu, done: u32, pointer: u64) -> u32 {
        if done != 0 {
            self.stop.finish(cpu, self.step, done);
        }
        cpu.rset(self.pointer, 64, pointer);
        for op in &self.rest {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done | Fx::FuseJcc));
        }
        done + 1
    }
}
