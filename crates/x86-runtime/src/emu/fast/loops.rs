//! Data-only loop specialization for the ARM64 interpreter.
//!
//! A cached plan describes a complete, decoded, single-entry loop ending
//! in a conditional branch to its own head. The preparation pass proves
//! all register dependencies. A kernel must execute the original ordered
//! accesses, preserve the final flag producer and commit only complete
//! iterations. Zero trips means no state or memory was changed. Short
//! multi-block regions are formed from independently stamped, immutable
//! blocks at burst entry. These also handle an observed return to a different IP.
//!
//! The outer burst owns the final Jcc, including its precise guest IP,
//! near-branch exit policy and successor lookup. No generated instructions,
//! executable mappings, resolved data pointers or function addresses are cached.

use super::*;
use crate::emu::{mem, regfile_ext::is_valid_guest_range, Cpu, BLK_MAX_INSNS};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

mod aggregate;
mod control;
mod coupled;
mod fold;
mod hash;
mod indexed;
mod indirect;
mod mapped;
mod masks;
mod nodes;
mod packed;
mod predicate;
mod product;
mod records;
pub(in crate::emu) mod region;
mod registers;
mod scan;
mod scatter;
mod stores;
mod stream;
#[cfg(test)]
mod tests;
mod transfer;
mod vector;

pub(in crate::emu) const MODE_BIT: u64 = 1 << 32;
pub(in crate::emu) const TAG: u8 = u8::MAX;
pub(in crate::emu) const SPLIT_TAG: u8 = region::TAG - 1;
pub(in crate::emu) const ENTRY_TAG: u8 = SPLIT_TAG - 1;
pub(in crate::emu) const MAX_LOOP_INSNS: usize = 2 * BLK_MAX_INSNS;
// Bound the auxiliary allocation on worker-heavy games. Round the slot
// size up so the table can grow geometrically without exceeding the cap.
const TABLE_BYTES: usize = 256 << 10;
const MAX_PLANS: usize = TABLE_BYTES / core::mem::size_of::<Slot>().next_power_of_two();
const _: () = assert!(MAX_LOOP_INSNS < ENTRY_TAG as usize && MAX_PLANS <= u16::MAX as usize);

#[cfg(test)]
std::thread_local! {
    pub(in crate::emu) static FORCE: core::cell::Cell<Option<bool>> = const { core::cell::Cell::new(None) };
    pub(in crate::emu) static EXECUTED: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

pub(in crate::emu) fn enabled() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCE.with(|f| f.get()) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| port_manifest::knobs::get_bool("PORT_INTERP_LOOPS"))
}

struct Counter {
    name: &'static str,
    guest_ops: AtomicU64,
}

impl Counter {
    #[inline]
    fn record(&self, ops: u64) {
        if stats() {
            self.guest_ops.fetch_add(ops, Ordering::Relaxed);
        }
        #[cfg(test)]
        EXECUTED.with(|n| n.set(n.get().wrapping_add(ops)));
    }

    const fn new(name: &'static str) -> Self {
        Self {
            name,
            guest_ops: AtomicU64::new(0),
        }
    }
}

static DIAMOND: Counter = Counter::new("diamond");
static LEAF: Counter = Counter::new("leaf");
static ROW_SCAN: Counter = Counter::new("row_scan");
static REGION_OPS: AtomicU64 = AtomicU64::new(0);

/// Region totals include the instructions executed outside any plan. This
/// gives diagnostics a denominator without enabling per-instruction tracing.
#[inline]
pub(in crate::emu) fn record_region(steps: u64) {
    if stats() {
        REGION_OPS.fetch_add(steps, Ordering::Relaxed);
    }
}

fn report() {
    log::info!(
        "emu: loop-profile region_guest_ops={}",
        REGION_OPS.load(Ordering::Relaxed)
    );
    for counter in KERNEL_COUNTERS {
        let ops = counter.guest_ops.load(Ordering::Relaxed);
        if ops != 0 {
            log::info!("emu: loop-kernel {} guest_ops={ops}", counter.name);
        }
    }
}

fn stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = port_manifest::knobs::get_bool("PORT_INTERP_LOOP_STATS");
        if on {
            win32_rt::process::register_exit_hook(report);
        }
        on
    })
}

#[derive(Default)]
pub(in crate::emu) struct Plans {
    slots: Vec<Slot>,
    heap_bytes: usize,
}

struct Slot {
    off: u32,
    tail_off: u32,
    len: u8,
    kernel: Kernel,
}

// A plan's proof, executor, counter and heap accounting must stay in sync.
// The order here is the admission order. Only kernels explicitly marked
// "split" have audited their bounds for two full decoder blocks.
macro_rules! kernels {
    ($($name:ident($ty:ty) => $counter:ident($label:literal) $($option:ident)*;)*) => {
        $(static $counter: Counter = Counter::new($label);)*
        static KERNEL_COUNTERS: &[&Counter] = &[$(&$counter,)* &DIAMOND, &LEAF, &ROW_SCAN];

        enum Kernel {
            $($name($ty),)*
        }

        impl Kernel {
            fn compile(ops: &[FastOp]) -> Option<Self> {
                let (branch, body) = ops.split_last()?;
                if body.is_empty() || branch.kind != K_JCC || branch.imm != body[0].ip {
                    return None;
                }
                let split = ops.len() > BLK_MAX_INSNS;
                $(
                    if !split || kernels!(@split $($option)*) {
                        if let Some(plan) = <$ty>::compile(body, branch.x) {
                            return Some(Self::$name(plan));
                        }
                    }
                )*
                None
            }

            fn counter(&self) -> &'static Counter {
                match self {
                    $(Self::$name(_) => &$counter,)*
                }
            }

            fn heap_bytes(&self) -> usize {
                match self {
                    $(Self::$name(plan) => kernels!(@bytes plan $($option)*),)*
                }
            }

            unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
                // The caller validated the slot and budget. Memory plans
                // validate their own guest access ranges before execution.
                unsafe {
                    match self {
                        $(Self::$name(plan) => plan.run(cpu, limit),)*
                    }
                }
            }
        }
    };
    (@split heap split) => { true };
    (@split heap) => { false };
    (@split) => { false };
    (@bytes $plan:ident heap $($option:ident)*) => { $plan.heap_bytes() };
    (@bytes $plan:ident) => {{ let _ = $plan; 0 }};
}

kernels! {
    Scan(scan::Scan) => SCAN("scan");
    Multiply(hash::Multiply) => MULTIPLY("multiply");
    Table(hash::Table) => TABLE("table");
    Reduction(stream::Reduction) => REDUCTION("reduction");
    Chase(stream::Chase) => CHASE("chase");
    Transfer(transfer::Transfer) => TRANSFER("transfer") heap;
    Registers(registers::Registers) => REGISTERS("registers");
    Probe(indexed::Probe) => PROBE("probe");
    Nodes(nodes::Nodes) => NODES("nodes");
    Masks(masks::Masks) => MASKS("masks") heap split;
    Predicate(predicate::Predicate) => PREDICATE("predicate");
    Runs(predicate::Runs) => RUNS("runs");
    Product(product::Product) => PRODUCT("product") heap;
    Aggregate(aggregate::Aggregate) => AGGREGATE("aggregate");
    Poll(scan::Poll) => POLL("poll");
    Advance(control::Advance) => ADVANCE("advance");
    Records(records::Records) => RECORDS("records") heap;
    Indirect(indirect::Indirect) => INDIRECT("indirect") heap;
    Scatter(scatter::Scatter) => SCATTER("scatter");
    Ring(indexed::Ring) => RING("ring");
    Gather(indexed::Gather) => GATHER("gather") heap;
    Walk(indexed::Walk) => WALK("walk") heap;
    Packed(packed::Packed) => PACKED("packed") heap split;
    Mapped(mapped::Mapped) => MAPPED("mapped") heap split;
    VectorTransfer(vector::VectorTransfer) => VECTOR_TRANSFER("vector_transfer") heap;
    Fold(fold::Fold) => FOLD("fold") heap;
    Coupled(coupled::Coupled) => COUPLED("coupled") heap split;
}

impl Plans {
    pub(in crate::emu) fn name(&self, id: u16) -> &'static str {
        self.slots[usize::from(id)].kernel.counter().name
    }

    pub(in crate::emu) fn clear(&mut self) {
        self.slots.clear();
        self.heap_bytes = 0;
    }

    /// Prepared only after the normal sticky-interpreter and routing checks.
    /// Exhaustion leaves the original interpreter (and any prefix) available.
    pub(in crate::emu) fn prepare(&mut self, ops: &[FastOp], off: u32) -> Option<u16> {
        let id = self.slots.len();
        if id >= MAX_PLANS || ops.len() > MAX_LOOP_INSNS {
            return None;
        }
        let kernel = Kernel::compile(ops)?;
        let bytes = self.heap_bytes + kernel.heap_bytes();
        if bytes > TABLE_BYTES {
            return None;
        }
        self.heap_bytes = bytes;
        self.slots.push(Slot {
            off,
            tail_off: u32::MAX,
            len: ops.len() as u8,
            kernel,
        });
        Some(id as u16)
    }

    /// # Safety
    /// The caller owns the current epoch and has the same guest memory
    /// guarantees as fast::exec. Precise fault and single-step modes are off.
    #[inline(never)]
    pub(in crate::emu) unsafe fn run(
        &self,
        cpu: &mut Cpu,
        id: u16,
        off: u32,
        len: usize,
        budget: u32,
    ) -> u32 {
        let Some(slot) = self.slots.get(usize::from(id)) else {
            return 0;
        };
        if slot.off != off || usize::from(slot.len) != len || budget < len as u32 {
            return 0;
        }
        // This also bounds the arithmetic in 32-bit counter proofs when
        // a diagnostic caller supplies a larger budget than a normal burst.
        let limit = (budget / len as u32).min(u32::from(u16::MAX));
        // The ARM64 memory kernels use the same acquire/release helpers
        // as FastOp. Respect an explicit request for the plain memory path.
        if !matches!(slot.kernel, Kernel::Registers(_) | Kernel::Advance(_)) && !mem::tso() {
            return 0;
        }
        let trips = unsafe { slot.kernel.run(cpu, limit) };
        debug_assert!(trips <= limit);
        if trips != 0 {
            let ops = u64::from(trips * len as u32 - 1);
            slot.kernel.counter().record(ops);
        }
        trips
    }
}

#[inline]
fn writable(reg: u8) -> bool {
    reg < 16 && reg != 4
}

/// An ordinary 64-bit effective address, with no GS or address-size override.
#[derive(Clone, Copy)]
struct Address {
    disp: u64,
    base: u8,
    index: u8,
    shift: u8,
}

impl Address {
    fn new(op: &FastOp) -> Option<Self> {
        if op.base > RNONE || op.index > RNONE {
            return None;
        }
        Some(Self {
            disp: op.disp as u64,
            base: op.base,
            index: op.index,
            shift: op.x >> 6,
        })
    }

    fn follows(&self, first: &Self, offset: u64) -> bool {
        self.base == first.base
            && self.index == first.index
            && self.shift == first.shift
            && self.disp == first.disp.wrapping_add(offset)
    }

    #[inline]
    fn at(&self, cpu: &Cpu) -> u64 {
        self.at_regs(&cpu.gpr)
    }

    #[inline]
    fn at_regs(&self, gpr: &[u64; 16]) -> u64 {
        let read = |r| if r == RNONE { 0 } else { gpr[r as usize] };
        self.disp
            .wrapping_add(read(self.base))
            .wrapping_add(read(self.index) << self.shift)
    }

    /// Change in this address per unit increment of register r.
    fn scale(&self, r: u8) -> u64 {
        u64::from(self.base == r) + (u64::from(self.index == r) << self.shift)
    }
}

fn distinct(regs: &[u8]) -> bool {
    let mut seen = 0u16;
    for &reg in regs {
        if !writable(reg) || seen & (1 << reg) != 0 {
            return false;
        }
        seen |= 1 << reg;
    }
    true
}

/// Numeric range proof only. Does not issue a speculative read or write.
/// Steps are bounded at preparation and trips by the enclosing burst.
#[inline]
fn span(first: u64, stride: u64, bytes: usize, n: u32) -> bool {
    debug_assert!(n != 0 && stride <= 9 * u64::from(u16::MAX));
    is_valid_guest_range(first, stride as usize * (n as usize - 1) + bytes)
}
