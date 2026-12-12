//! Proof shared by data-only execution and the ARM64 block translator.
//! Only complete register loops qualify. A final arithmetic countdown
//! overwrites all status flags and no earlier op can observe them.

use super::control::Count;
use super::*;

mod bits;
mod induction;
mod packed;
mod scalar;
pub(in crate::emu) mod scale;
pub(in crate::emu) use self::bits::{Bits, Transform, INDEX_MASKS};
pub(super) use self::induction::Induction;
pub(in crate::emu) use self::induction::PackedSeries;
pub(in crate::emu) use self::packed::{Packed, Shuffle, Sum};
pub(in crate::emu) use self::scalar::Scalar;

/// Besides bounding native work per backedge, this is a complete period
/// of every x86 shift index and an even number of scalar FP steps.
pub(in crate::emu) const WINDOW: u32 = 256;

pub(in crate::emu) struct Plan {
    count: Count,
    pub(in crate::emu) kind: Kind,
}

pub(in crate::emu) enum Kind {
    Bits(Bits),
    Scalar(Scalar),
    Shuffle(Shuffle),
    Packed(Packed),
}

pub(in crate::emu) fn countdown(last: &FastOp) -> Option<(u8, bool)> {
    let count = Count::parse(last, 6)?;
    (count.delta() == -1).then_some((count.reg, count.width == 64))
}

impl Plan {
    pub(in crate::emu) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (last, expr) = body.split_last()?;
        let count = Count::parse(last, cc)?;
        if count.delta() != -1 {
            return None;
        }
        let kind = if let Some(b) = Bits::parse(expr, count.reg) {
            Kind::Bits(b)
        } else if let Some(s) = Scalar::parse(expr) {
            Kind::Scalar(s)
        } else if let Some(s) = Shuffle::parse(expr) {
            Kind::Shuffle(s)
        } else {
            Kind::Packed(Packed::parse(expr, count.reg)?)
        };
        Some(Self { count, kind })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        match &self.kind {
            Kind::Bits(b) => b.heap_bytes(),
            Kind::Packed(p) => p.heap_bytes(),
            _ => 0,
        }
    }

    pub(in crate::emu) fn counter(&self) -> (u8, bool) {
        (self.count.reg, self.count.width == 64)
    }

    /// The regular lowering always publishes the original flag producer.
    /// Scalar FP runs the first ordinary step before collecting more.
    pub(in crate::emu) fn slot(&self) -> usize {
        match self.kind {
            Kind::Bits(_) | Kind::Shuffle(_) => 0,
            Kind::Packed(ref p) => p.slot,
            Kind::Scalar(s) => 1 + usize::from(s.binary.is_some() && s.sqrt),
        }
    }

    pub(super) fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let trips = self.count.trips(cpu, limit);
        if trips == 0 {
            return 0;
        }
        match self.kind {
            Kind::Bits(ref b) => b.run(cpu, self.count, trips),
            Kind::Scalar(s) => s.run(cpu, trips),
            Kind::Shuffle(s) => s.run(cpu, trips),
            Kind::Packed(ref p) => p.run(cpu, trips),
        }
        self.count.finish(cpu, trips);
        trips
    }
}
