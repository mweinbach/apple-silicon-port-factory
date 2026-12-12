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
use crate::emu::block_cache::{BlkEntry, BlockCache};
use crate::emu::{mem, regfile_ext::is_valid_guest_range, Cpu, BLK_MAX_INSNS};
use core::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

mod aggregate;
mod batch;
mod bit_tables;
mod bitfields;
mod control;
mod coupled;
mod float;
mod fold;
pub(in crate::emu) mod frame;
mod hash;
#[cfg(target_os = "macos")]
mod hw_tso;
mod indexed;
mod indirect;
mod lanes;
mod mapped;
mod masks;
mod nodes;
mod normalize;
mod packed;
pub(in crate::emu) use packed::prefix;
mod predicate;
mod product;
pub(in crate::emu) mod recurrence;
mod records;
pub(in crate::emu) mod region;
mod registers;
pub(in crate::emu) mod scalar;
mod scan;
mod scatter;
mod stores;
mod stream;
#[cfg(test)]
mod tests;
mod transfer;
mod vector;
mod weighted;

pub(in crate::emu) const MODE_BIT: u64 = 1 << 32;
pub(in crate::emu) const TAG: u8 = u8::MAX;
pub(in crate::emu) const SPLIT_TAG: u8 = region::TAG - 1;
pub(in crate::emu) const ENTRY_TAG: u8 = SPLIT_TAG - 1;
pub(in crate::emu) const VECTOR_TAG: u8 = ENTRY_TAG - 1;
pub(in crate::emu) const MAX_LOOP_INSNS: usize = 3 * BLK_MAX_INSNS;
// Bound the auxiliary allocation on worker-heavy games. Round the slot
// size up so the table can grow geometrically without exceeding the cap.
const TABLE_BYTES: usize = 256 << 10;
// Include a free-list entry for every slot, even when all are occupied.
const SLOT_BYTES: usize = core::mem::size_of::<Option<Slot>>() + core::mem::size_of::<u16>();
pub(in crate::emu) const MAX_PLANS: usize = TABLE_BYTES / SLOT_BYTES.next_power_of_two();
const _: () = assert!(MAX_LOOP_INSNS < VECTOR_TAG as usize && MAX_PLANS <= u16::MAX as usize);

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
static VECTOR_PREFIX: Counter = Counter::new("vector_prefix");
static SCALAR_PREFIX: Counter = Counter::new("scalar_prefix");
static SCALAR_LINK: Counter = Counter::new("scalar_link");
// Transitions inside the table are a subset of SCALAR_LINK. Keep the
// host invocation count separate from retired guest instructions.
static TABLE_ENTRIES: AtomicU64 = AtomicU64::new(0);
static TABLE_LINKS: AtomicU64 = AtomicU64::new(0);
static FRAME: Counter = Counter::new("frame");
static FILTER: Counter = Counter::new("filter");
static EXPAND: Counter = Counter::new("byte_expand");
static ROW_SCAN: Counter = Counter::new("row_scan");
static STREAMS: Counter = Counter::new("bit_streams");
static REPLACEMENTS: AtomicU64 = AtomicU64::new(0);
static REGION_OPS: AtomicU64 = AtomicU64::new(0);

/// Count interpreted instructions, including work outside any plan. Publish
/// before transferring to a host function, which may terminate the process
/// without returning to this interpreter frame.
#[inline]
pub(in crate::emu) fn record_interpreted(steps: usize) {
    REGION_OPS.fetch_add(steps as u64, Ordering::Relaxed);
}

fn report() {
    #[cfg(target_os = "macos")]
    hw_tso::report();
    log::info!(
        "emu: loop-profile region_guest_ops={}",
        REGION_OPS.load(Ordering::Relaxed)
    );
    log::info!(
        "emu: loop-cache replacements={}",
        REPLACEMENTS.load(Ordering::Relaxed)
    );
    let entries = TABLE_ENTRIES.load(Ordering::Relaxed);
    if entries != 0 {
        log::info!(
            "emu: loop-scalar table_entries={} table_links={}",
            entries,
            TABLE_LINKS.load(Ordering::Relaxed)
        );
    }
    for counter in KERNEL_COUNTERS {
        let ops = counter.guest_ops.load(Ordering::Relaxed);
        if ops != 0 {
            log::info!("emu: loop-kernel {} guest_ops={ops}", counter.name);
        }
    }
}

pub(in crate::emu) fn stats() -> bool {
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
    slots: Vec<Option<Slot>>,
    pub(in crate::emu) streams: region::streams::Cache,
    free: Vec<u16>,
    hand: usize,
    heap_bytes: usize,
}

struct Slot {
    off: u32,
    middle_off: u32,
    tail_off: u32,
    len: u8,
    recent: Cell<bool>,
    kernel: Kernel,
}

// A plan's proof, executor, counter and heap accounting must stay in sync.
// The order here is the admission order. The last option limits each
// compiler to the number of decoder blocks its bounds have been audited for.
macro_rules! kernels {
    ($($name:ident($ty:ty) => $counter:ident($label:literal) $($option:ident)*;)*) => {
        $(static $counter: Counter = Counter::new($label);)*
        static KERNEL_COUNTERS: &[&Counter] = &[$(&$counter,)* &DIAMOND, &LEAF, &ROW_SCAN, &FILTER, &EXPAND, &VECTOR_PREFIX, &SCALAR_PREFIX, &SCALAR_LINK, &FRAME, &STREAMS];

        enum Kernel {
            $($name($ty),)*
        }

        impl Kernel {
            fn compile(ops: &[FastOp]) -> Option<Self> {
                let (branch, body) = ops.split_last()?;
                if body.is_empty() || branch.kind != K_JCC || branch.imm != body[0].ip {
                    return None;
                }
                let blocks = ops.len().div_ceil(BLK_MAX_INSNS);
                $(
                    if blocks <= kernels!(@blocks $($option)*) {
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
    (@blocks heap triple) => { 3 };
    (@blocks heap split) => { 2 };
    (@blocks heap) => { 1 };
    (@blocks) => { 1 };
    (@bytes $plan:ident heap $($option:ident)*) => { $plan.heap_bytes() };
    (@bytes $plan:ident) => {{ let _ = $plan; 0 }};
}

kernels! {
    Scan(scan::Scan) => SCAN("scan");
    Multiply(hash::Multiply) => MULTIPLY("multiply");
    Lanes(lanes::Lanes) => LANES("lanes");
    Table(hash::Table) => TABLE("table");
    Reduction(stream::Reduction) => REDUCTION("reduction");
    Chase(stream::Chase) => CHASE("chase");
    Transfer(transfer::Transfer) => TRANSFER("transfer") heap;
    Recurrence(recurrence::Plan) => RECURRENCE("recurrence") heap;
    Induction(recurrence::Induction) => INDUCTION("induction") heap;
    Registers(registers::Registers) => REGISTERS("registers");
    Probe(indexed::Probe) => PROBE("probe");
    Nodes(nodes::Nodes) => NODES("nodes");
    Masks(masks::Masks) => MASKS("masks") heap split;
    Predicate(predicate::Predicate) => PREDICATE("predicate");
    Runs(predicate::Runs) => RUNS("runs");
    Product(product::Product) => PRODUCT("product") heap;
    Aggregate(aggregate::Aggregate) => AGGREGATE("aggregate") heap triple;
    Poll(scan::Poll) => POLL("poll");
    Advance(control::Advance) => ADVANCE("advance");
    Records(records::Records) => RECORDS("records") heap;
    Indirect(indirect::Indirect) => INDIRECT("indirect") heap;
    Normalize(normalize::Normalize) => NORMALIZE("normalize") heap;
    Scatter(scatter::Scatter) => SCATTER("scatter");
    Spread(scatter::Spread) => SPREAD("spread");
    Extrema(scatter::Extrema) => EXTREMA("extrema");
    Ring(indexed::Ring) => RING("ring");
    Gather(indexed::Gather) => GATHER("gather") heap;
    Walk(indexed::Walk) => WALK("walk") heap;
    Packed(packed::Packed) => PACKED("packed") heap split;
    Mapped(mapped::Mapped) => MAPPED("mapped") heap split;
    VectorTransfer(vector::VectorTransfer) => VECTOR_TRANSFER("vector_transfer") heap;
    Fold(fold::Fold) => FOLD("fold") heap;
    Coupled(coupled::Coupled) => COUPLED("coupled") heap split;
    Batch(batch::Batch) => BATCH("batch") heap split;
    Weighted(weighted::Weighted) => WEIGHTED("weighted") heap;
    BitFields(bitfields::BitFields) => BIT_FIELDS("bit_fields") heap;
    BitTables(bit_tables::BitTables) => BIT_TABLES("bit_tables") heap triple;
    Float(float::Float) => FLOAT("float") heap;
}

impl Plans {
    pub(in crate::emu) fn name(&self, id: u16) -> &'static str {
        self.slots[usize::from(id)]
            .as_ref()
            .unwrap()
            .kernel
            .counter()
            .name
    }

    pub(in crate::emu) fn clear(&mut self) {
        self.slots.clear();
        self.streams = Default::default();
        self.free.clear();
        self.hand = 0;
        self.heap_bytes = 0;
    }

    /// Offline verification owns its plan directly and has no chain stamps.
    pub(in crate::emu) fn prepare(&mut self, ops: &[FastOp], off: u32) -> Option<u16> {
        self.insert(ops, off, |_, _| {})
    }

    /// Only the checked owner of a retired plan needs to pass through the
    /// normal dispatch and routing checks again. A direct-mapped collision
    /// may have already replaced that entry, even within the current epoch.
    pub(in crate::emu) fn prepare_cached(
        &mut self,
        ops: &[FastOp],
        off: u32,
        arena: &[FastOp],
        index: &mut [BlkEntry],
        epoch: u32,
    ) -> Option<u16> {
        self.insert(ops, off, |id, old| {
            if old == off {
                return; // The caller is about to stamp this same head.
            }
            let Some(op) = arena.get(old as usize) else {
                return;
            };
            let ip = op.ip;
            let Some(entry) = index.get_mut(BlockCache::slot(ip)) else {
                return;
            };
            if entry.ip == ip
                && entry.off == old
                && entry.fast_gen == epoch
                && matches!(entry.burst_tag, TAG | SPLIT_TAG)
                && entry.burst_data == id
            {
                entry.fast_gen = 0;
            }
        })
    }

    /// Keep admitting new loops after both the slot and variable-sized
    /// payload limits. Successful execution earns a second chance. Only
    /// preparation moves the clock hand or changes the contents of a slot.
    fn insert(
        &mut self,
        ops: &[FastOp],
        off: u32,
        mut retire: impl FnMut(u16, u32),
    ) -> Option<u16> {
        if ops.len() > MAX_LOOP_INSNS {
            return None;
        }
        let kernel = Kernel::compile(ops)?;
        let bytes = kernel.heap_bytes();
        if bytes > TABLE_BYTES {
            return None;
        }
        while self.heap_bytes + bytes > TABLE_BYTES
            || (self.slots.len() == MAX_PLANS && self.free.is_empty())
        {
            let id = self.hand;
            self.hand = (id + 1) % self.slots.len();
            let Some(old) = &self.slots[id] else { continue };
            if old.recent.replace(false) {
                continue;
            }
            self.heap_bytes -= old.kernel.heap_bytes();
            retire(id as u16, old.off);
            self.slots[id] = None;
            self.free.push(id as u16);
            if stats() {
                REPLACEMENTS.fetch_add(1, Ordering::Relaxed);
            }
        }
        let id = self.free.pop().unwrap_or_else(|| {
            self.slots.push(None);
            (self.slots.len() - 1) as u16
        });
        self.heap_bytes += bytes;
        self.slots[usize::from(id)] = Some(Slot {
            off,
            middle_off: u32::MAX,
            tail_off: u32::MAX,
            len: ops.len() as u8,
            recent: Cell::new(false),
            kernel,
        });
        Some(id)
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
        let Some(Some(slot)) = self.slots.get(usize::from(id)) else {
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
        if !matches!(
            slot.kernel,
            Kernel::Registers(_) | Kernel::Recurrence(_) | Kernel::Induction(_) | Kernel::Advance(_)
        ) && !mem::tso()
        {
            return 0;
        }
        let trips = unsafe { slot.kernel.run(cpu, limit) };
        debug_assert!(trips <= limit);
        if trips != 0 {
            slot.recent.set(true);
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
