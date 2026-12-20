//! Coalesce only complete groups of four scalar TGSM transfers. Do not
//! speculate a memory operation, cross a branch/barrier or change storage
//! if a scalar alias remains. Addresses are wrapping byte offsets.
//! A 16-byte aligned offset + {0,4,8,12} is either wholly valid or wholly
//! invalid for a multiple-of-four allocation, including near u32::MAX.
use super::super::{optimize::bits, Optimization};
use super::*;

#[derive(Default)]
pub(super) struct Plan {
    pub(super) arrays: BTreeSet<Id>,
    pub(super) omit: BTreeSet<Id>,
    events: BTreeMap<Location, Event>,
}

enum Event {
    Load { name: Id, lane: usize, base: Id },
    Store(Id, [Id; 4]),
    Merged,
}

// Prove that a word index starts a four-word record. Recognize both
// multiply/add and shift/or. DXC can apply a lane permutation after the
// shift, e.g. (lane << 2) ^ 148. Bound recursion even on very deep IR.
fn aligned(ir: &Shader, defs: &[Option<&Inst>], id: Id, depth: u8) -> bool {
    if let Some(word) = bits(&ir.values, id) {
        return word & 3 == 0;
    }
    if depth == 0 || ir.values[id].ty != UINT {
        return false;
    }
    let Some(inst) = defs[id] else {
        return false;
    };
    let Op::Binary { code, .. } = inst.op else {
        return false;
    };
    let known = |x| aligned(ir, defs, x, depth - 1);
    let (x, y) = (inst.args[0], inst.args[1]);
    match code {
        // add, subtract, OR and XOR preserve common trailing zeroes.
        0 | 1 | 11 | 12 => known(x) && known(y),
        // A multiple of four suffices for either operand of multiply or AND.
        2 | 10 => known(x) || known(y),
        7 => matches!(bits(&ir.values, y), Some(2..=31)),
        _ => false,
    }
}

fn slot(ir: &Shader, defs: &[Option<&Inst>], ptr: Id, mem: Id) -> Option<(Id, u32)> {
    let gep = defs[ptr]?;
    let Op::Memory(Access::Offset {
        bytes: 0,
        ref strides,
    }) = gep.op
    else {
        return None;
    };
    if strides.as_slice() != [4] || gep.args.len() != 2 {
        return None;
    }
    let source = gep.args[0];
    if source != mem && !matches!(ir.values[source].data, Data::Address{base,bytes:0} if base==mem)
    {
        return None;
    }
    let idx = gep.args[1];
    if let Some(inst) = defs[idx] {
        if matches!(inst.op, Op::Binary { code: 0 | 11, .. }) {
            let (x, y) = (inst.args[0], inst.args[1]);
            for (base, k) in [(x, y), (y, x)] {
                if let Some(lane @ 1..=3) = bits(&ir.values, k) {
                    // The proof makes OR and addition interchangeable here.
                    if aligned(ir, defs, base, 4) {
                        return Some((base, lane));
                    }
                }
            }
        }
    }
    aligned(ir, defs, idx, 4).then_some((idx, 0))
}

// Integer address calculations can occur between consecutive transfers.
// The grouping proof makes no assumptions about texture, pointer or wave operations.
fn address_arithmetic(ir: &Shader, i: &Inst) -> bool {
    match i.op {
        Op::Binary {
            code: 0..=2 | 7 | 10..=12,
            ..
        } => i.result.is_some_and(|id| ir.values[id].ty == UINT),
        Op::Memory(Access::Offset { .. } | Access::Bitcast) => true,
        _ => false,
    }
}

// Frontends can repeat the arithmetic for each lane instead of reusing
// one SSA value. Compare only short, pure integer expressions with identical
// operand order and flags. A bounded walk avoids expanding arbitrary DAGs.
fn same_index(ir: &Shader, defs: &[Option<&Inst>], a: Id, b: Id, depth: u8) -> bool {
    if a == b {
        return true;
    }
    if ir.values[a].ty != UINT || ir.values[b].ty != UINT {
        return false;
    }
    let (Some(x), Some(y)) = (defs[a], defs[b]) else {
        return matches!((bits(&ir.values, a), bits(&ir.values, b)),
            (Some(m), Some(n)) if m == n);
    };
    if depth == 0 || !address_arithmetic(ir, x) {
        return false;
    }
    let binary = |i: &Inst| match i.op {
        Op::Binary { code, flags } => Some((code, flags)),
        _ => None,
    };
    binary(x).is_some_and(|op| Some(op) == binary(y))
        && x.args
            .iter()
            .zip(&y.args)
            .all(|(&u, &v)| same_index(ir, defs, u, v, depth - 1))
}

// A single unsupported reference vetoes changing the representation,
// even for complete groups in an earlier block.
fn transfer(
    ir: &Shader,
    defs: &[Option<&Inst>],
    layout: &Layout,
    valid: &mut BTreeSet<Id>,
    i: &Inst,
) -> Option<(Id, bool, Id, u32)> {
    let (store, word) = match i.op {
        Op::Memory(Access::Store) => (true, i.args[1]),
        Op::Memory(Access::Load) => (false, i.result?),
        _ => return None,
    };
    let ptr = i.args[0];
    let mem = layout.origins[&ptr];
    if !valid.contains(&mem) {
        return None;
    }
    if let (UINT | FLOAT, Some((base, lane))) = (ir.values[word].ty, slot(ir, defs, ptr, mem)) {
        Some((mem, store, base, lane))
    } else {
        valid.remove(&mem);
        None
    }
}

pub(super) fn derive(
    ir: &Shader,
    l: &Layout,
    changes: &mut Vec<Optimization>,
) -> Option<Box<Plan>> {
    if ir.disable_optimizations
        || ir.globals.is_empty()
        || l.masked_sync.is_some()
        || l.payload.is_some()
        // Leave space for any ordering of the more strictly aligned arrays.
        || ir.globals.values().filter(|g| g.initial.is_none())
            .map(|g| u64::from(g.words).next_multiple_of(4)).sum::<u64>() > MAX_SHARED_WORDS
    {
        return None;
    }
    let mut valid: BTreeSet<Id> = ir
        .globals
        .iter()
        .filter_map(|(&id, g)| {
            (g.initial.is_none()
                && g.words > 0
                && g.words % 4 == 0
                && !l.atomics.contains(&id)
                && !l.entry_words.iter().any(|&(a, _)| a == id))
            .then_some(id)
        })
        .collect();
    if valid.is_empty() {
        return None;
    }
    let mut defs = vec![None; ir.values.len()];
    let mut locations = BTreeSet::new();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
        if matches!(i.op, Op::Memory(_)) && !locations.insert(i.loc) {
            return None;
        }
    }
    let mut groups = vec![];
    for b in &ir.blocks {
        let mut chain = Vec::new();
        let mut expected = None;
        for i in &b.code {
            if address_arithmetic(ir, i) {
                continue;
            }
            let mut access = transfer(ir, &defs, l, &mut valid, i);
            if let Some((mem, store, base, lane)) = expected {
                if access.is_some_and(|(m, s, b, n)| {
                    (m, s, n) == (mem, store, lane) && same_index(ir, &defs, base, b, 5)
                }) {
                    // The first index dominates the complete transfer.
                    access = expected;
                } else {
                    valid.remove(&mem);
                    expected = None;
                    chain.clear();
                }
            }
            if let Some((mem, store, base, lane)) = access {
                if lane as usize != chain.len() {
                    valid.remove(&mem);
                    continue;
                }
                chain.push(i);
                if lane == 3 {
                    let four: [&Inst; 4] = chain.as_slice().try_into().ok()?;
                    groups.push((mem, store, base, four));
                    chain.clear();
                    expected = None;
                } else {
                    expected = Some((mem, store, base, lane + 1));
                }
            }
        }
        if let Some((mem, _, _, _)) = expected {
            valid.remove(&mem);
        }
    }
    let mut plan = Plan::default();
    let mut dropped = vec![];
    let mut retained = vec![];
    for (mem, store, base, group) in groups {
        if !valid.contains(&mem) {
            continue;
        }
        plan.arrays.insert(mem);
        retained.push(base);
        dropped.extend(group.iter().map(|i| i.args[0]));
        let ptr = group[0].args[0];
        let name = group[0].result.unwrap_or(ptr);
        for (lane, inst) in group.iter().enumerate() {
            let event = if !store {
                Event::Load { name, lane, base }
            } else if lane < 3 {
                Event::Merged
            } else {
                Event::Store(base, std::array::from_fn(|j| group[j].args[1]))
            };
            plan.events.insert(inst.loc, event);
        }
        changes.push(Optimization {
            pass: "shared_vectors",
            block: group[0].loc.block,
            instruction: Some(group[0].loc.instruction),
            value: Some(name),
            reason: format!(
                "{} four adjacent aligned words of shared array %{mem}",
                if store { "write" } else { "read" }
            ),
        });
    }
    if plan.arrays.is_empty() {
        return None;
    }
    plan.omit = dead_addresses(ir, &defs, dropped, retained);
    Some(Box::new(plan))
}

fn dead_addresses(
    ir: &Shader,
    defs: &[Option<&Inst>],
    mut dropped: Vec<Id>,
    retained: Vec<Id>,
) -> BTreeSet<Id> {
    let mut omit = BTreeSet::new();
    // Each group reads its first word index directly. Account for every
    // remaining user, including terminators, phi copies and other groups.
    // Only prune offsets and the integer adds/multiplies that fed them.
    let mut uses = vec![0usize; defs.len()];
    for block in &ir.blocks {
        for id in block
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(block.exit.operand())
        {
            uses[id] += 1;
        }
    }
    for id in retained {
        uses[id] += 1;
    }
    while let Some(id) = dropped.pop() {
        uses[id] -= 1;
        if uses[id] == 0 {
            if let Some(def) = defs[id].filter(|def| address_arithmetic(ir, def)) {
                omit.insert(id);
                dropped.extend_from_slice(&def.args);
            }
        }
    }
    omit
}

impl Plan {
    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        l: &Layout,
        i: &Inst,
        native_half: bool,
    ) -> Result<bool> {
        let Some(event) = self.events.get(&i.loc) else {
            return Ok(false);
        };
        let mem = l.origins[&i.args[0]];
        let size = ir.globals[&mem].words / 4;
        let slot = |index: &str| {
            if l.group_pack > 1 {
                format!("pf_mem{mem}[pf_sub][{index}]")
            } else {
                format!("pf_mem{mem}[{index}]")
            }
        };
        match *event {
            Event::Merged => {}
            Event::Load {
                name: id,
                lane,
                base,
            } => {
                if lane == 0 {
                    let index = group_index(ir, base)?;
                    let elem = slot(&index);
                    writeln!(
                        s,
                        "  const uint4 pf_shared{id} = {index} < {size}u ? {elem} : uint4(0u);"
                    ).unwrap();
                }
                let result = i.result.unwrap();
                let raw_ty = ir.ty(result)?;
                if raw_ty == MIN_FLOAT && native_half {
                    writeln!(s, "  v{result} = half(as_type<float>(pf_shared{id}[{lane}]));")
                        .unwrap();
                } else {
                    let ty = msl_type(raw_ty)?;
                    writeln!(s, "  v{result} = as_type<{ty}>(pf_shared{id}[{lane}]);").unwrap();
                }
            }
            Event::Store(base, args) => {
                let index = group_index(ir, base)?;
                let data = args
                    .into_iter()
                    .map(|k| {
                        let expr = value_for(ir, k, native_half)?;
                        if ir.ty(k)? == MIN_FLOAT && native_half {
                            Ok(format!("as_type<uint>(float({expr}))"))
                        } else {
                            Ok(format!("as_type<uint>({expr})"))
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                let elem = slot(&index);
                writeln!(
                    s,
                    "  if ({index} < {size}u) {elem} = uint4({});",
                    data.join(", ")
                )
                .unwrap();
            }
        }
        Ok(true)
    }
}

// (word * 4u) >> 4 wraps at 32 bits before the shift. In particular,
// retaining the high bits of a dynamic root would alter the bounds test.
fn group_index(ir: &Shader, base: Id) -> Result<String> {
    Ok(format!("(({} & 0x3fffffffu) >> 2)", value(ir, base)?))
}
