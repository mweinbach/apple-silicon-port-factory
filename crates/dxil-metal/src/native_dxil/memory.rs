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
}

impl Layout {
    pub(super) fn plan_vectors(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        self.vectors = vectors::derive(ir, self, changes);
    }

    pub(super) fn plan_channels(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        self.channels = channels::derive(ir, self, changes);
    }

    pub(super) fn plan_private_tables(&mut self, ir: &Shader, changes: &mut Vec<super::Optimization>) {
        self.tables = private_tables::derive(ir, self, changes);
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
            writeln!(s, "  threadgroup uint4 pf_mem{id}[{}];", g.words / 4).unwrap();
        } else {
            let word = if l.atomics.contains(&id) {
                "atomic_uint"
            } else {
                "uint"
            };
            writeln!(s, "  threadgroup {word} pf_mem{id}[{}];", g.words).unwrap();
        }
    }
    for (&id, words) in &l.locals {
        if l.omitted_value(id) {
            continue;
        }
        writeln!(s, "  uint pf_mem{id}[{words}];").unwrap();
    }
    if !l.entry_words.is_empty() {
        s.push_str("  // Chosen representation for unspecified initial append storage.\n");
        s.push_str("  if (local_index == 0u) {\n");
        for &(base, word) in &l.entry_words {
            let cell = format!("pf_mem{base}[{word}]");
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
        s.push_str(
            "  }\n  threadgroup_barrier(mem_flags::mem_threadgroup, thread_scope_threadgroup);\n",
        );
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
            let cell = format!("pf_mem{base}[{index}]");
            let atomic = l.atomics.contains(&base);
            let immutable = ir.globals.get(&base).is_some_and(|g| g.initial.is_some());
            let payload = l.payload.is_some_and(|(b, _)| b == base);
            let shared = ir.globals.get(&base).is_some_and(|g| g.initial.is_none());
            let unchecked_scratch = compat && !atomic && !immutable && !payload && words > 0;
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
            match op {
                Access::Load => {
                    let raw_ty = ir.ty(i.result.unwrap())?;
                    let word = if let (Some(w), false) = (const_word, atomic) {
                        format!("pf_mem{base}[{w}u]")
                    } else if unchecked_scratch {
                        // In HLSL/DXIL, out-of-bounds indexing into groupshared
                        // and local private arrays is undefined (matching MSC).
                        // Omitting the guard eliminates branches and lets Metal
                        // coalesce adjacent shared loads and SROA private arrays.
                        cell
                    } else if compat && !atomic && !shared && words > 0 {
                        // Clamp the index into the non-empty immutable/payload
                        // array and select zero when out of bounds to stay branchless.
                        format!("select(0u, pf_mem{base}[min({index}, {}u)], {valid})", words - 1)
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
                    if atomic {
                        writeln!(s, "  if ({valid}) atomic_store_explicit(&{cell}, {bits}, memory_order_relaxed);").unwrap();
                    } else if let Some(w) = const_word {
                        writeln!(s, "  pf_mem{base}[{w}u] = {bits};").unwrap();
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
