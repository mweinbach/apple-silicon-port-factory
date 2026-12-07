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
mod fold;
mod hash;
mod indexed;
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

static SCAN: Counter = Counter::new("scan");
static MULTIPLY: Counter = Counter::new("multiply");
static TABLE: Counter = Counter::new("table");
static TRANSFER: Counter = Counter::new("transfer");
static REDUCTION: Counter = Counter::new("reduction");
static CHASE: Counter = Counter::new("chase");
static REGISTERS: Counter = Counter::new("registers");
static PROBE: Counter = Counter::new("probe");
static NODES: Counter = Counter::new("nodes");
static MASKS: Counter = Counter::new("masks");
static PREDICATE: Counter = Counter::new("predicate");
static PRODUCT: Counter = Counter::new("product");
static AGGREGATE: Counter = Counter::new("aggregate");
static POLL: Counter = Counter::new("poll");
static ADVANCE: Counter = Counter::new("advance");
static RECORDS: Counter = Counter::new("records");
static SCATTER: Counter = Counter::new("scatter");
static RING: Counter = Counter::new("ring");
static WALK: Counter = Counter::new("walk");
static PACKED: Counter = Counter::new("packed");
static VECTOR_TRANSFER: Counter = Counter::new("vector_transfer");
static FOLD: Counter = Counter::new("fold");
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
    for counter in [
        &PROBE,
        &NODES,
        &MASKS,
        &PREDICATE,
        &PRODUCT,
        &AGGREGATE,
        &POLL,
        &ADVANCE,
        &RECORDS,
        &DIAMOND,
        &LEAF,
        &ROW_SCAN,
        &SCATTER,
        &RING,
        &WALK,
        &PACKED,
        &VECTOR_TRANSFER,
        &SCAN,
        &MULTIPLY,
        &TABLE,
        &TRANSFER,
        &REDUCTION,
        &CHASE,
        &REGISTERS,
        &FOLD,
    ] {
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

enum Kernel {
    Scan(scan::Scan),
    Multiply(hash::Multiply),
    Table(hash::Table),
    Transfer(transfer::Transfer),
    Reduction(stream::Reduction),
    Chase(stream::Chase),
    Registers(registers::Registers),
    Probe(indexed::Probe),
    Nodes(nodes::Nodes),
    Masks(masks::Masks),
    Predicate(predicate::Predicate),
    Product(product::Product),
    Aggregate(aggregate::Aggregate),
    Poll(scan::Poll),
    Advance(control::Advance),
    Records(records::Records),
    Scatter(scatter::Scatter),
    Ring(indexed::Ring),
    Walk(indexed::Walk),
    Packed(packed::Packed),
    VectorTransfer(vector::VectorTransfer),
    Fold(fold::Fold),
}

impl Kernel {
    fn compile(ops: &[FastOp]) -> Option<Self> {
        let (branch, body) = ops.split_last()?;
        if body.is_empty() || branch.kind != K_JCC || branch.imm != body[0].ip {
            return None;
        }
        if ops.len() > BLK_MAX_INSNS {
            // Only these proofs admit the larger instruction budget. They
            // explicitly bound their input sets independently of block size.
            return masks::Masks::compile(body, branch.x)
                .map(Self::Masks)
                .or_else(|| packed::Packed::compile(body, branch.x).map(Self::Packed));
        }
        scan::Scan::compile(body, branch.x)
            .map(Self::Scan)
            .or_else(|| hash::Multiply::compile(body, branch.x).map(Self::Multiply))
            .or_else(|| hash::Table::compile(body, branch.x).map(Self::Table))
            .or_else(|| stream::Reduction::compile(body, branch.x).map(Self::Reduction))
            .or_else(|| stream::Chase::compile(body, branch.x).map(Self::Chase))
            .or_else(|| transfer::Transfer::compile(body, branch.x).map(Self::Transfer))
            .or_else(|| registers::Registers::compile(body, branch.x).map(Self::Registers))
            .or_else(|| indexed::Probe::compile(body, branch.x).map(Self::Probe))
            .or_else(|| nodes::Nodes::compile(body, branch.x).map(Self::Nodes))
            .or_else(|| masks::Masks::compile(body, branch.x).map(Self::Masks))
            .or_else(|| predicate::Predicate::compile(body, branch.x).map(Self::Predicate))
            .or_else(|| product::Product::compile(body, branch.x).map(Self::Product))
            .or_else(|| aggregate::Aggregate::compile(body, branch.x).map(Self::Aggregate))
            .or_else(|| scan::Poll::compile(body, branch.x).map(Self::Poll))
            .or_else(|| control::Advance::compile(body, branch.x).map(Self::Advance))
            .or_else(|| records::Records::compile(body, branch.x).map(Self::Records))
            .or_else(|| scatter::Scatter::compile(body, branch.x).map(Self::Scatter))
            .or_else(|| indexed::Ring::compile(body, branch.x).map(Self::Ring))
            .or_else(|| indexed::Walk::compile(body, branch.x).map(Self::Walk))
            .or_else(|| packed::Packed::compile(body, branch.x).map(Self::Packed))
            .or_else(|| vector::VectorTransfer::compile(body, branch.x).map(Self::VectorTransfer))
            .or_else(|| fold::Fold::compile(body, branch.x).map(Self::Fold))
    }

    fn counter(&self) -> &'static Counter {
        match self {
            Self::Scan(_) => &SCAN,
            Self::Multiply(_) => &MULTIPLY,
            Self::Table(_) => &TABLE,
            Self::Transfer(_) => &TRANSFER,
            Self::Reduction(_) => &REDUCTION,
            Self::Chase(_) => &CHASE,
            Self::Registers(_) => &REGISTERS,
            Self::Probe(_) => &PROBE,
            Self::Nodes(_) => &NODES,
            Self::Masks(_) => &MASKS,
            Self::Predicate(_) => &PREDICATE,
            Self::Product(_) => &PRODUCT,
            Self::Aggregate(_) => &AGGREGATE,
            Self::Poll(_) => &POLL,
            Self::Advance(_) => &ADVANCE,
            Self::Records(_) => &RECORDS,
            Self::Scatter(_) => &SCATTER,
            Self::Ring(_) => &RING,
            Self::Walk(_) => &WALK,
            Self::Packed(_) => &PACKED,
            Self::VectorTransfer(_) => &VECTOR_TRANSFER,
            Self::Fold(_) => &FOLD,
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Transfer(t) => t.heap_bytes(),
            Self::Masks(k) => k.heap_bytes(),
            Self::Product(k) => k.heap_bytes(),
            Self::Records(k) => k.heap_bytes(),
            Self::Walk(k) => k.heap_bytes(),
            Self::Packed(k) => k.heap_bytes(),
            Self::VectorTransfer(k) => k.heap_bytes(),
            Self::Fold(k) => k.heap_bytes(),
            _ => 0,
        }
    }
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
        let trips = match &slot.kernel {
            Kernel::Scan(s) => unsafe { s.run(cpu, limit) },
            Kernel::Multiply(m) => unsafe { m.run(cpu, limit) },
            Kernel::Table(t) => unsafe { t.run(cpu, limit) },
            Kernel::Transfer(t) => unsafe { t.run(cpu, limit) },
            Kernel::Reduction(r) => unsafe { r.run(cpu, limit) },
            Kernel::Chase(c) => unsafe { c.run(cpu, limit) },
            Kernel::Registers(r) => r.run(cpu, limit),
            Kernel::Probe(k) => unsafe { k.run(cpu, limit) },
            Kernel::Nodes(k) => unsafe { k.run(cpu, limit) },
            Kernel::Masks(k) => unsafe { k.run(cpu, limit) },
            Kernel::Predicate(k) => unsafe { k.run(cpu, limit) },
            Kernel::Product(k) => unsafe { k.run(cpu, limit) },
            Kernel::Aggregate(k) => unsafe { k.run(cpu, limit) },
            Kernel::Poll(k) => unsafe { k.run(cpu, limit) },
            Kernel::Advance(k) => k.run(cpu, limit),
            Kernel::Records(k) => unsafe { k.run(cpu, limit) },
            Kernel::Scatter(k) => unsafe { k.run(cpu, limit) },
            Kernel::Ring(k) => unsafe { k.run(cpu, limit) },
            Kernel::Walk(k) => unsafe { k.run(cpu, limit) },
            Kernel::Packed(k) => unsafe { k.run(cpu, limit) },
            Kernel::VectorTransfer(k) => unsafe { k.run(cpu, limit) },
            Kernel::Fold(k) => unsafe { k.run(cpu, limit) },
        };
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
