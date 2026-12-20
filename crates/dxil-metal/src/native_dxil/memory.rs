//! Checked storage shared by stage importers. A pointer is an allocation and
//! a wrapping 32-bit byte offset. Only the offset is a runtime SSA value.
//! Keep a single word representation across type punning and all aliases.
//! The source must obey DXIL's bounds and initialization rules for local
//! memory. The only chosen initial representation is for a checked append
//! with an unspecified first ticket (see barrier/publication.rs).
use super::{
    emit::{msl_type, value, value_for},
    invalid,
    ir::*,
    unsupported, Result,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub(super) mod atomic;
pub(super) mod barrier;
mod channels;
mod private_tables;
pub(super) mod uav;
mod vectors;

pub(super) const PRIVATE: u32 = 0;
pub(super) const SHARED: u32 = 3;
pub(super) const MAX_SHARED_WORDS: u64 = 8192;

#[derive(Debug)]
pub(super) struct Global {
    pub name: String,
    pub words: u32,
    /// AS0 immutable data in emitted word representation. AS3 is uninitialized.
    pub initial: Option<Vec<u32>>,
}

#[derive(Debug)]
pub(super) enum Access {
    /// Import only. An external library array uses logical descriptor
    /// indices. Resolve its binding before checking ordinary byte addresses.
    DescriptorIndex,
    /// A checked library declaration and optional absolute register in SSA.
    DescriptorLoad,
    Alloca {
        words: u32,
    },
    /// The base is args[0]. Each remaining i32 operand has a byte stride.
    Offset {
        bytes: u32,
        strides: Vec<u32>,
    },
    Bitcast,
    Load,
    Store,
    Atomic(atomic::Shared),
    /// A checked llvm.lifetime.start/end marker conveys an optimization
    /// opportunity. Keeping storage live for the entire invocation is legal.
    Lifetime,
}

fn pointer(ty: Ty) -> Result<(u32, Option<Scalar>)> {
    match ty {
        Ty::Pointer {
            space: space @ (PRIVATE | SHARED),
            scalar,
        } => Ok((space, scalar)),
        Ty::Pointer { space, .. } => Err(unsupported(format!("pointer address space {space}"))),
        _ => Err(invalid(format!("expected storage pointer, got {ty:?}"))),
    }
}

pub(super) fn check(ir: &Shader, i: &Inst, ty: Ty, op: &Access) -> Result<()> {
    let mismatch = || invalid(format!("storage operand or result type for {op:?}"));
    match (op, &i.args[..]) {
        (Access::Alloca { words }, []) if pointer(ty)?.0 == PRIVATE => {
            if i.loc.block != 0 || *words == 0 {
                return Err(unsupported("empty or non-entry alloca"));
            }
        }
        (Access::Bitcast, [id]) if pointer(ty)?.0 == pointer(ir.ty(*id)?)?.0 => (),
        (Access::Offset { bytes, strides }, [base, indices @ ..])
            if pointer(ty)?.0 == pointer(ir.ty(*base)?)?.0
                && indices.len() == strides.len()
                && bytes % 4 == 0 =>
        {
            for (&id, &stride) in indices.iter().zip(strides) {
                if ir.ty(id)? != UINT || stride == 0 || stride % 4 != 0 {
                    return Err(mismatch());
                }
            }
        }
        (Access::Load, [ptr]) | (Access::Store, [ptr, _]) => {
            let word = match pointer(ir.ty(*ptr)?)?.1 {
                Some(s @ (Scalar::U32 | Scalar::F32 | Scalar::MinFloat)) => Ty::Scalar(s),
                _ => return Err(unsupported("unsupported storage pointee")),
            };
            let valid = if i.args.len() == 1 {
                ty == word
            } else {
                ty == Ty::Void && ir.ty(i.args[1])? == word
            };
            if !valid {
                return Err(mismatch());
            }
        }
        (Access::Atomic(a), _) => a.check(ir, i, ty)?,
        (Access::Lifetime, [size, ptr])
            if ty == Ty::Void
                && ir.ty(*size)? == Ty::Scalar(Scalar::U64)
                && pointer(ir.ty(*ptr)?)? == (PRIVATE, Some(Scalar::U8)) =>
        {
            ir.bits(*size)?;
        }
        _ => return Err(mismatch()),
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Layout {
    vectors: Option<Box<vectors::Plan>>,
    channels: Option<Box<channels::Plan>>,
    tables: Option<Box<private_tables::Plan>>,
    /// Every executable alias, including loop-carried pointers, resolves to
    /// a single allocation. Pointers to unrelated objects cannot be merged.
    pub origins: BTreeMap<Id, Id>,
    pub group_sync: bool,
    /// Current block and instruction indices, recomputed after CFG edits.
    pub masked_sync: Option<(usize, usize)>,
    /// Only words with unspecified entry bits needed by a checked append.
    entry_words: BTreeSet<(Id, u32)>,
    /// Plain shared allocations promoted to atomic storage for publication.
    serialized: BTreeSet<Id>,
    /// Read-only object data has an allocation identity and byte-offset
    /// aliases like any other storage, but comes from an entry argument.
    pub payload: Option<(Id, u32)>,
    locals: BTreeMap<Id, u32>,
    borrowed: BTreeMap<Id, u32>,
    /// An allocation with even one atomic alias must use the same atomic
    /// word type for every access, including initialization and final reads.
    pub atomics: BTreeSet<Id>,
    /// Result IDs whose updates and memory ordering must still be emitted.
    pub discarded_atomics: BTreeSet<Id>,
    /// Dynamically indexed private arrays promoted to bank-conflict-free
    /// `threadgroup uint pf_mem<id>[words][tg_threads]` SRAM in `compat`.
    /// Each thread accesses only its own `local_index` column (no barriers needed).
    pub tg_locals: BTreeMap<Id, u32>,
    /// Small (`2..=4`-word) private arrays written only at constant word offsets
    /// and read with at least one dynamic index, promoted in `compat` to scalar
    /// `uint pf_mem<id>_<w>` registers with branchless `select` loads (all stages).
    pub scalar_locals: BTreeMap<Id, u32>,
    scalar_const_offsets: BTreeMap<Id, u32>,
    /// Replication count for shared (`threadgroup`) globals when `compat`
    /// packs multiple logical threadgroups into one physical threadgroup.
    pub group_pack: u32,
    /// True when each packed logical group is a single 32-lane SIMDgroup, so
    /// entry-word initialization synchronizes via `simdgroup_barrier`.
    pub single_simd_pack: bool,
}

impl Layout {
    pub(super) fn initializes_group_words(&self) -> bool {
        !self.entry_words.is_empty()
    }

    pub(super) fn plan_vectors(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        self.vectors = vectors::derive(ir, self, changes);
    }

    pub(super) fn plan_channels(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        self.channels = channels::derive(ir, self, changes);
    }

    pub(super) fn plan_private_tables(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        self.tables = private_tables::derive(ir, self, changes);
    }

    /// Promote small (`2..=4`-word) dynamically read private arrays whose stores
    /// all target statically known constant word offsets into scalar `uint`
    /// registers with branchless `select` loads (safe across all shader stages).
    pub(super) fn plan_scalar_locals(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        if self.locals.is_empty() || ir.disable_optimizations {
            return;
        }
        let mut eligible: BTreeMap<Id, (u32, bool)> = self
            .locals
            .iter()
            .filter_map(|(&id, &words)| {
                ((2..=4).contains(&words)
                    && !self.omitted_value(id)
                    && !self.atomics.contains(&id)
                    && !self.tg_locals.contains_key(&id)
                    && self.payload.is_none_or(|(b, _)| b != id)
                    && self.tables.as_ref().is_none_or(|t| !t.uses_base(id)))
                .then_some((id, (words, false)))
            })
            .collect();
        if eligible.is_empty() {
            return;
        }
        let mut defs: Vec<Option<&Inst>> = vec![None; ir.values.len()];
        for block in &ir.blocks {
            for i in &block.code {
                if let Some(id) = i.result {
                    defs[id] = Some(i);
                }
            }
        }
        fn const_byte_offset(ir: &Shader, defs: &[Option<&Inst>], ptr: Id, base: Id, depth: u8) -> Option<u32> {
            if ptr == base {
                return Some(0);
            }
            if depth == 0 {
                return None;
            }
            let inst = (*defs.get(ptr)?)?;
            match &inst.op {
                Op::Memory(Access::Bitcast) => const_byte_offset(ir, defs, inst.args[0], base, depth - 1),
                Op::Memory(Access::Offset { bytes, strides }) => {
                    let mut off = const_byte_offset(ir, defs, inst.args[0], base, depth - 1)?
                        .checked_add(*bytes)?;
                    for (n, &stride) in strides.iter().enumerate() {
                        let idx = ir.uint(inst.args[n + 1]).ok()?;
                        off = off.checked_add(idx.checked_mul(stride)?)?;
                    }
                    Some(off)
                }
                _ => None,
            }
        }
        let mut offsets: BTreeMap<Id, (Id, u32)> = BTreeMap::new();
        for block in &ir.blocks {
            for i in &block.code {
                for &arg in &i.args {
                    let Some(&base) = self.origins.get(&arg) else {
                        continue;
                    };
                    if !eligible.contains_key(&base) {
                        continue;
                    }
                    let allowed = matches!(
                        i.op,
                        Op::Memory(
                            Access::Alloca { .. }
                                | Access::Offset { .. }
                                | Access::Bitcast
                                | Access::Lifetime
                                | Access::Load
                                | Access::Store
                        ) | Op::Phi(_)
                            | Op::Select
                    );
                    if !allowed {
                        eligible.remove(&base);
                        continue;
                    }
                }
                match i.op {
                    Op::Memory(Access::Load) => {
                        let ptr = i.args[0];
                        let Some(&base) = self.origins.get(&ptr) else {
                            continue;
                        };
                        let Some(&(words, _)) = eligible.get(&base) else {
                            continue;
                        };
                        if let Some(bytes) = const_byte_offset(ir, &defs, ptr, base, 16) {
                            if bytes % 4 == 0 && (bytes >> 2) < words {
                                offsets.insert(ptr, (base, bytes >> 2));
                            } else {
                                eligible.get_mut(&base).unwrap().1 = true;
                            }
                        } else {
                            eligible.get_mut(&base).unwrap().1 = true;
                        }
                    }
                    Op::Memory(Access::Store) => {
                        let ptr = i.args[0];
                        let Some(&base) = self.origins.get(&ptr) else {
                            continue;
                        };
                        let Some(&(words, _)) = eligible.get(&base) else {
                            continue;
                        };
                        match const_byte_offset(ir, &defs, ptr, base, 16) {
                            Some(bytes) if bytes % 4 == 0 && (bytes >> 2) < words => {
                                offsets.insert(ptr, (base, bytes >> 2));
                            }
                            _ => {
                                eligible.remove(&base);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for (id, (words, has_dyn_load)) in eligible {
            if !has_dyn_load {
                continue;
            }
            self.scalar_locals.insert(id, words);
            if let Some(inst) = ir
                .blocks
                .first()
                .and_then(|b| b.code.iter().find(|i| i.result == Some(id)))
            {
                changes.push(super::Optimization::inst(
                    "scalar_local_select",
                    inst,
                    "promote constant-written small private array to scalar registers with select loads",
                ));
            }
        }
        if !self.scalar_locals.is_empty() {
            for (ptr, (base, word)) in offsets {
                if self.scalar_locals.contains_key(&base) {
                    self.scalar_const_offsets.insert(ptr, word);
                }
            }
        }
    }

    /// Promote dynamically indexed private `thread` arrays into interleaved
    /// `threadgroup uint pf_mem<id>[words][tg_threads]` SRAM in `compat` when
    /// total threadgroup storage stays within 16 KiB (preserving >=2 concurrent
    /// threadgroups per 32 KiB Apple Silicon SRAM bank and eliminating private
    /// stack spill traffic). Prioritizes arrays referenced inside deeper loops.
    pub(super) fn plan_tg_locals(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        const MAX_TG_BYTES: u64 = 16_384;
        if self.locals.is_empty() || ir.disable_optimizations {
            return;
        }
        let tg_threads = ir
            .threads
            .into_iter()
            .try_fold(1u32, u32::checked_mul)
            .unwrap_or(0);
        if !(1..=256).contains(&tg_threads) {
            return;
        }
        let mut used_bytes: u64 = ir
            .globals
            .values()
            .filter(|g| g.initial.is_none())
            .map(|g| u64::from(g.words).saturating_mul(4))
            .sum();
        if used_bytes >= MAX_TG_BYTES {
            return;
        }
        let Ok(order) = super::cfg::order(&ir.blocks) else {
            return;
        };
        let Ok(pred) = super::cfg::predecessors(&ir.blocks) else {
            return;
        };
        let Some(loops) = super::cfg::natural_loops(&ir.blocks, &order, &pred) else {
            return;
        };
        let mut depth = vec![0u32; ir.blocks.len()];
        for body in loops.values() {
            for &b in body {
                depth[b] = depth[b].saturating_add(1);
            }
        }
        #[derive(Default)]
        struct Stats {
            has_dyn: bool,
            max_depth: u32,
            weighted: u64,
            dyn_writes: u64,
        }
        let mut stats: BTreeMap<Id, Stats> = BTreeMap::new();
        for (b, block) in ir.blocks.iter().enumerate() {
            let d = depth[b];
            let w = 1u64 << (d.min(6) * 3);
            for i in &block.code {
                let is_store = match i.op {
                    Op::Memory(Access::Load) => false,
                    Op::Memory(Access::Store) => true,
                    _ => continue,
                };
                let ptr = i.args[0];
                let Some(&base) = self.origins.get(&ptr) else {
                    continue;
                };
                if !self.locals.contains_key(&base) {
                    continue;
                }
                let is_const = ptr == base
                    || ir
                        .value(ptr)
                        .is_ok_and(|v| matches!(v.data, Data::Address { base: o, .. } if o == base));
                if !is_const {
                    let st = stats.entry(base).or_default();
                    st.has_dyn = true;
                    st.max_depth = st.max_depth.max(d);
                    st.weighted = st.weighted.saturating_add(w);
                    if is_store {
                        st.dyn_writes = st.dyn_writes.saturating_add(w);
                    }
                }
            }
        }
        let mut candidates: Vec<(Id, u32, u32, u64, u64)> = self
            .locals
            .iter()
            .filter_map(|(&id, &words)| {
                if words < 4
                    || self.omitted_value(id)
                    || self.atomics.contains(&id)
                    || self.scalar_locals.contains_key(&id)
                    || self.payload.is_some_and(|(b, _)| b == id)
                    || self.tables.as_ref().is_some_and(|t| t.uses_base(id))
                {
                    return None;
                }
                let st = stats.get(&id)?;
                if !st.has_dyn {
                    return None;
                }
                Some((id, words, st.max_depth, st.weighted, st.dyn_writes))
            })
            .collect();
        candidates.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| b.4.cmp(&a.4))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        for (id, words, _, _, _) in candidates {
            let need = u64::from(words)
                .saturating_mul(u64::from(tg_threads))
                .saturating_mul(4);
            if used_bytes.saturating_add(need) <= MAX_TG_BYTES {
                used_bytes += need;
                self.tg_locals.insert(id, tg_threads);
                if let Some(inst) = ir.blocks.first().and_then(|b| b.code.iter().find(|i| i.result == Some(id))) {
                    changes.push(super::Optimization::inst(
                        "tg_local_scratch",
                        inst,
                        "promote dynamically indexed private array to bank-conflict-free threadgroup SRAM",
                    ));
                }
            }
        }
    }

    pub(super) fn verify_private_tables(&self, ir: &Shader) -> Result<()> {
        if self.tables.is_some() && self.tables != private_tables::derive(ir, self, &mut Vec::new()) {
            return Err(invalid("stale private table bounds"));
        }
        Ok(())
    }

    pub(super) fn sampled_channel(&self, id: Id) -> Option<(Id, Id)> {
        self.channels.as_ref()?.loads.get(&id).copied()
    }

    // DXC may put the start in the header and the end in the latch.
    // A lifetime marker is inert only for an alias of a private array
    // already eliminated by the channel proof.
    pub(super) fn promoted_channel_lifetime(&self, i: &Inst) -> bool {
        matches!(i.op, Op::Memory(Access::Lifetime))
            && self.channels.as_ref().is_some_and(|p| p.omit.contains(&i.args[1]))
    }

    pub(super) fn promoted_channel_access(&self, i: &Inst, load: Id) -> bool {
        let Some(plan) = &self.channels else { return false };
        match i.op {
            Op::Memory(Access::Load) => i.result == Some(load) && plan.loads.contains_key(&load),
            Op::Memory(Access::Store) => plan.omit.contains(&i.args[0]),
            Op::Memory(Access::Offset { .. } | Access::Bitcast) => {
                i.result.is_some_and(|id| plan.omit.contains(&id))
            }
            _ => self.promoted_channel_lifetime(i),
        }
    }

    /// Only address arithmetic made dead by a coalesced or directly indexed load.
    pub(super) fn omitted_address(&self, id: Id) -> bool {
        self.vectors.as_ref().is_some_and(|p| p.omit.contains(&id))
            || self.tables.as_ref().is_some_and(|p| p.omit.contains(&id))
    }

    /// Private array promotion can also consume single-use scalar extractions.
    pub(super) fn omitted_value(&self, id: Id) -> bool {
        self.omitted_address(id) || self.channels.as_ref().is_some_and(|p| p.omit.contains(&id))
    }

    /// Discard only the return value of an update with no live consumer.
    pub(super) fn atomic_destination(&self, i: &Inst) -> Result<Option<Id>> {
        let id = i.result.ok_or_else(|| invalid("missing atomic result"))?;
        Ok((!self.discarded_atomics.contains(&id)).then_some(id))
    }

    /// SSA allocation IDs survive optimization. Even if a dependent branch
    /// disappears, keep the storage choices already made for this entry.
    /// Reprove all publication, mask and convergence facts on the new CFG.
    pub(super) fn retain_storage(&mut self, old: &Self) {
        self.serialized.extend(&old.serialized);
        self.atomics.extend(&old.serialized);
        self.entry_words.extend(&old.entry_words);
    }

    pub(super) fn refinements(&self, ir: &Shader) -> Vec<super::GroupRefinement> {
        use super::GroupRefinement::*;
        let mut result = Vec::new();
        if let Some((b, n)) = self.masked_sync {
            let loc = ir.blocks[b].code[n].loc;
            result.push(PaddedBarrier {
                block: loc.block,
                instruction: loc.instruction,
            });
        }
        result.extend(
            self.serialized
                .iter()
                .map(|&allocation| SerializedStores { allocation }),
        );
        result.extend(
            self.entry_words
                .iter()
                .map(|&(allocation, word)| UnspecifiedSharedWord { allocation, word }),
        );
        result
    }

    pub(super) fn words(&self, ir: &Shader, base: Id) -> Result<u32> {
        ir.globals
            .get(&base)
            .map(|g| g.words)
            .or_else(|| self.payload.filter(|&(id, _)| id == base).map(|(_, words)| words))
            .or_else(|| self.locals.get(&base).copied())
            .or_else(|| self.borrowed.get(&base).copied())
            .ok_or_else(|| invalid(format!("missing allocation %{base}")))
    }
}

pub(super) fn layout(ir: &Shader) -> Result<Layout> {
    layout_with_inputs(ir, &[])
}

/// Function arguments borrow caller storage. Track their aliases as usual,
/// leaving the actual storage declaration to the entry wrapper.
pub(super) fn layout_with_inputs(ir: &Shader, inputs: &[(Id, u32)]) -> Result<Layout> {
    let mut l = Layout::default();
    for &(id, words) in inputs {
        if words == 0
            || l.borrowed.insert(id, words).is_some()
            || pointer(ir.ty(id)?)?.0 != PRIVATE
            || !matches!(ir.value(id)?.data, Data::Address {base, bytes:0} if base == id)
            || ir.globals.contains_key(&id)
        {
            return Err(invalid(format!("invalid storage argument %{id}")));
        }
    }
    let mut shared = 0u64;
    let mut private = 0u64;
    for (&base, g) in &ir.globals {
        if g.words == 0
            || !matches!(ir.value(base)?.data, Data::Address { base: id, bytes: 0 } if id == base)
        {
            return Err(invalid(format!("bad global allocation %{base}")));
        }
        match (pointer(ir.ty(base)?)?.0, &g.initial) {
            (SHARED, None) => shared += u64::from(g.words),
            (PRIVATE, Some(v)) if v.len() == g.words as usize => (),
            _ => {
                return Err(invalid(format!(
                    "global %{base} initializer or storage class"
                )))
            }
        }
    }
    if shared > MAX_SHARED_WORDS {
        return Err(unsupported(format!(
            "{} bytes of threadgroup storage exceeds 32 KiB",
            shared * 4
        )));
    }
    if shared != 0 && ir.threads.contains(&0) {
        return Err(unsupported(
            "threadgroup storage requires a stage with group dimensions",
        ));
    }
    for (id, v) in ir.values.iter().enumerate() {
        if let Data::Address { base, bytes } = v.data {
            if (!ir.globals.contains_key(&base) && !l.borrowed.contains_key(&base))
                || pointer(v.ty)?.0 != pointer(ir.ty(base)?)?.0
                || bytes % 4 != 0
            {
                return Err(invalid(format!("bad constant address %{id}")));
            }
            l.origins.insert(id, base);
        }
    }
    let instructions = || ir.blocks.iter().flat_map(|b| &b.code);
    let mut aliases = BTreeMap::<Id, Vec<Id>>::new();
    for i in instructions() {
        let Some(id) = i.result else { continue };
        if !matches!(ir.ty(id)?, Ty::Pointer { .. }) {
            continue;
        }
        let sources = match i.op {
            Op::Dx { opcode: 170, .. } if ir.mesh.is_some() => {
                let words = ir.mesh.as_ref().unwrap().payload_words();
                let (base, _) = *l.payload.get_or_insert((id, words));
                l.origins.insert(id, base);
                continue;
            }
            Op::Memory(Access::Alloca { words }) => {
                private += u64::from(words);
                l.locals.insert(id, words);
                l.origins.insert(id, id);
                continue;
            }
            Op::Memory(Access::Offset { .. } | Access::Bitcast) => &i.args[..1],
            Op::Phi(_) => &i.args[..],
            Op::Select => &i.args[1..],
            _ => return Err(unsupported("unknown pointer producer").at(i.loc)),
        };
        for &src in sources {
            aliases.entry(src).or_default().push(id);
        }
    }
    if private > 1 << 18 {
        return Err(unsupported("private storage expansion limit"));
    }
    let mut queue: Vec<_> = l.origins.keys().copied().collect();
    while let Some(src) = queue.pop() {
        let base = l.origins[&src];
        for &alias in aliases.get(&src).into_iter().flatten() {
            match l.origins.insert(alias, base) {
                None => queue.push(alias),
                Some(old) if old != base => {
                    return Err(unsupported(format!(
                        "pointer %{alias} merges distinct allocations"
                    )))
                }
                Some(_) => (),
            }
        }
    }
    for i in instructions() {
        for &id in &i.args {
            if matches!(ir.ty(id)?, Ty::Pointer { .. }) && !l.origins.contains_key(&id) {
                return Err(
                    unsupported(format!("pointer %{id} without a known allocation")).at(i.loc),
                );
            }
        }
        if let Some((base, _)) = l.payload {
            if i.args.iter().any(|id| l.origins.get(id) == Some(&base))
                && !matches!(i.op, Op::Memory(Access::Load | Access::Offset { .. } | Access::Bitcast)
                    | Op::Phi(_) | Op::Select)
            {
                return Err(invalid("mesh payload is read-only").at(i.loc));
            }
        }
        if matches!(i.op, Op::Memory(Access::Atomic(_))) {
            l.atomics.insert(l.origins[&i.args[0]]);
        }
        if matches!(i.op, Op::Memory(Access::Store)) {
            let base = l.origins[&i.args[0]];
            if ir.globals.get(&base).is_some_and(|g| g.initial.is_some()) {
                return Err(invalid(format!("store through immutable global %{base}")).at(i.loc));
            }
        }
    }
    Ok(l)
}

pub(super) fn constant_declarations(s: &mut String, ir: &Shader, scope: &str) {
    let mut opened = false;
    for (&id, g) in &ir.globals {
        if let Some(data) = &g.initial {
            if !std::mem::replace(&mut opened, true) {
                writeln!(s, "namespace pf_lut_{scope} {{").unwrap();
            }
            write!(s, "constant uint pf_mem{id}[] = {{").unwrap();
            for word in data {
                write!(s, "0x{word:08x}u,").unwrap();
            }
            s.push_str("};\n");
        }
    }
    if opened {
        s.push_str("}\n");
    }
}

pub(super) fn declarations_in(s: &mut String, ir: &Shader, l: &Layout, const_scope: Option<&str>) {
    for (&id, g) in &ir.globals {
        if let Some(data) = &g.initial {
            if let Some(scope) = const_scope {
                writeln!(s, "  using pf_lut_{scope}::pf_mem{id};").unwrap();
            } else {
                write!(s, "  const uint pf_mem{id}[] = {{").unwrap();
                for word in data {
                    write!(s, "0x{word:08x}u,").unwrap();
                }
                s.push_str("};\n");
            }
        } else if l.vectors.as_ref().is_some_and(|p| p.arrays.contains(&id)) {
            if l.group_pack > 1 {
                writeln!(
                    s,
                    "  threadgroup uint4 pf_mem{id}[{}][{}];",
                    l.group_pack,
                    g.words / 4
                )
                .unwrap();
            } else {
                writeln!(s, "  threadgroup uint4 pf_mem{id}[{}];", g.words / 4).unwrap();
            }
        } else {
            let word = if l.atomics.contains(&id) {
                "atomic_uint"
            } else {
                "uint"
            };
            if l.group_pack > 1 {
                writeln!(
                    s,
                    "  threadgroup {word} pf_mem{id}[{}][{}];",
                    l.group_pack, g.words
                )
                .unwrap();
            } else {
                writeln!(s, "  threadgroup {word} pf_mem{id}[{}];", g.words).unwrap();
            }
        }
    }
    for (&id, words) in &l.locals {
        if l.omitted_value(id) {
            continue;
        }
        if let Some(&stride) = l.tg_locals.get(&id) {
            writeln!(s, "  threadgroup uint pf_mem{id}[{words}][{stride}];").unwrap();
        } else if l.scalar_locals.contains_key(&id) {
            for w in 0..*words {
                writeln!(s, "  uint pf_mem{id}_{w} = 0u;").unwrap();
            }
        } else {
            writeln!(s, "  uint pf_mem{id}[{words}];").unwrap();
        }
    }
    if l.initializes_group_words() {
        s.push_str("  // Chosen representation for unspecified initial append storage.\n");
        s.push_str("  if (local_index == 0u) {\n");
        for &(base, word) in &l.entry_words {
            let cell = if l.group_pack > 1 {
                format!("pf_mem{base}[pf_sub][{word}]")
            } else {
                format!("pf_mem{base}[{word}]")
            };
            if l.atomics.contains(&base) {
                writeln!(
                    s,
                    "    atomic_store_explicit(&{cell}, 0u, memory_order_relaxed);"
                )
                .unwrap();
            } else {
                writeln!(s, "    {cell} = 0u;").unwrap();
            }
        }
        if l.single_simd_pack {
            s.push_str("  }\n  simdgroup_barrier(mem_flags::mem_threadgroup);\n");
        } else {
            s.push_str(
                "  }\n  threadgroup_barrier(mem_flags::mem_threadgroup, thread_scope_threadgroup);\n",
            );
        }
    }
}

pub(super) fn emit(
    s: &mut String,
    ir: &Shader,
    l: &Layout,
    i: &Inst,
    op: &Access,
    compat: bool,
    native_half: bool,
) -> Result<()> {
    if let Some(plan) = &l.channels {
        if matches!(op, Access::Store) && plan.omit.contains(&i.args[0]) {
            return Ok(());
        }
        if let Some(id) = i.result {
            if let Some((src, index)) = plan.loads.get(&id) {
                writeln!(s, "  v{id} = v{src}[v{index}]; // sampled channel").unwrap();
                return Ok(());
            }
        }
    }
    if let Some(tables) = &l.tables {
        if tables.emit(s, ir, i, native_half)? {
            return Ok(());
        }
    }
    if let Some(plan) = &l.vectors {
        if plan.emit(s, ir, l, i, native_half)? {
            return Ok(());
        }
    }
    let v = |n: usize| value_for(ir, i.args[n], native_half);
    let expr = match op {
        Access::DescriptorIndex | Access::DescriptorLoad => {
            return Err(invalid("unresolved library descriptor access"));
        }
        Access::Lifetime => return Ok(()),
        Access::Alloca { .. } => "0u".into(),
        Access::Bitcast => v(0)?,
        Access::Offset { bytes, strides } => {
            let mut offset = format!("{} + {bytes}u", v(0)?);
            for (n, stride) in strides.iter().enumerate() {
                write!(offset, " + {} * {stride}u", v(n + 1)?).unwrap();
            }
            offset
        }
        Access::Load | Access::Store | Access::Atomic(_) => {
            let base = l.origins[&i.args[0]];
            let words = l.words(ir, base)?;
            let index = format!("(({}) >> 2)", v(0)?);
            let valid = format!("{index} < {words}u");
            let atomic = l.atomics.contains(&base);
            let payload = l.payload.is_some_and(|(b, _)| b == base);
            let shared = ir.globals.get(&base).is_some_and(|g| g.initial.is_none());
            let tg_local = l.tg_locals.contains_key(&base);
            let packed_shared = shared && l.group_pack > 1;
            let slot = |idx: &str| -> String {
                if tg_local {
                    format!("pf_mem{base}[{idx}][local_index]")
                } else if packed_shared {
                    format!("pf_mem{base}[pf_sub][{idx}]")
                } else {
                    format!("pf_mem{base}[{idx}]")
                }
            };
            let cell = slot(&index);
            let unchecked_scratch = compat && !atomic && !payload && words > 0;
            let const_word = if compat {
                match ir.value(i.args[0])?.data {
                    Data::Address { base: origin, bytes }
                        if origin == base && (bytes >> 2) < words =>
                    {
                        Some(bytes >> 2)
                    }
                    _ if i.args[0] == base && words > 0 => Some(0),
                    _ => None,
                }
            } else {
                None
            };
            let scalar_local = l.scalar_locals.get(&base).copied();
            match op {
                Access::Load => {
                    let res = i.result.unwrap();
                    let raw_ty = ir.ty(res)?;
                    let word = if let Some(sw) = scalar_local {
                        if let Some(&w) = l.scalar_const_offsets.get(&i.args[0]) {
                            format!("pf_mem{base}_{w}")
                        } else if i.args[0] == base {
                            format!("pf_mem{base}_0")
                        } else {
                            let idx = format!("pf_sidx{res}");
                            writeln!(s, "  uint {idx} = {index};").unwrap();
                            match sw {
                                2 => format!("select(pf_mem{base}_0, pf_mem{base}_1, {idx} == 1u)"),
                                3 => format!(
                                    "select(select(pf_mem{base}_0, pf_mem{base}_1, {idx} == 1u), pf_mem{base}_2, {idx} >= 2u)"
                                ),
                                _ => format!(
                                    "select(select(pf_mem{base}_0, pf_mem{base}_1, {idx} == 1u), select(pf_mem{base}_2, pf_mem{base}_3, {idx} == 3u), {idx} >= 2u)"
                                ),
                            }
                        }
                    } else if let (Some(w), false) = (const_word, atomic) {
                        slot(&format!("{w}u"))
                    } else if unchecked_scratch {
                        // In HLSL/DXIL, out-of-bounds indexing into groupshared
                        // and local private arrays is undefined (matching MSC).
                        // Omitting the guard eliminates branches and lets Metal
                        // coalesce adjacent shared loads and SROA private arrays.
                        cell
                    } else if compat && !atomic && !shared && words > 0 {
                        // Clamp the index into the non-empty immutable/payload
                        // array and select zero when out of bounds to stay branchless.
                        let clamped = slot(&format!("min({index}, {}u)", words - 1));
                        format!("select(0u, {clamped}, {valid})")
                    } else {
                        let load = if atomic {
                            format!("atomic_load_explicit(&{cell}, memory_order_relaxed)")
                        } else {
                            cell
                        };
                        format!("({valid} ? {load} : 0u)")
                    };
                    if raw_ty == MIN_FLOAT && native_half {
                        format!("half(as_type<float>({word}))")
                    } else {
                        format!("as_type<{}>({word})", msl_type(raw_ty)?)
                    }
                }
                Access::Store => {
                    let bits = if ir.ty(i.args[1])? == MIN_FLOAT && native_half {
                        format!("as_type<uint>(float({}))", v(1)?)
                    } else {
                        format!("as_type<uint>({})", v(1)?)
                    };
                    if scalar_local.is_some() {
                        let w = l.scalar_const_offsets.get(&i.args[0]).copied().unwrap_or(0);
                        writeln!(s, "  pf_mem{base}_{w} = {bits};").unwrap();
                    } else if atomic {
                        writeln!(s, "  if ({valid}) atomic_store_explicit(&{cell}, {bits}, memory_order_relaxed);").unwrap();
                    } else if let Some(w) = const_word {
                        writeln!(s, "  {} = {bits};", slot(&format!("{w}u"))).unwrap();
                    } else if unchecked_scratch {
                        writeln!(s, "  {cell} = {bits};").unwrap();
                    } else {
                        writeln!(s, "  if ({valid}) {cell} = {bits};").unwrap();
                    }
                    return Ok(());
                }
                Access::Atomic(a) => {
                    let dest = l.atomic_destination(i)?;
                    return a.emit(s, ir, i, dest, &cell, &valid, compat);
                }
                _ => unreachable!(),
            }
        }
    };
    writeln!(s, "  v{} = {expr};", i.result.unwrap()).unwrap();
    Ok(())
}
