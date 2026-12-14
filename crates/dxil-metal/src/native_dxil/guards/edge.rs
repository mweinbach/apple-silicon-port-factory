//! Prove the uses of a single phi input during one execution of its join.
//! The value can be read only in blocks dominated by the join, or copied
//! out on their outgoing edges. At another phi (even a self copy), start a
//! fresh proof for that transfer. Never use a previous iteration's facts.
use super::*;

// Integer facts distinguish zero from nonzero. In particular a mesh count
// of zero rules out every unsigned lane < count, including lane zero.
fn compare(p: u32, x: Option<bool>, y: Option<bool>) -> Option<bool> {
    match (p, x, y) {
        (32, Some(false), n) | (32, n, Some(false)) => n.map(|v| !v),
        (33, Some(false), n) | (33, n, Some(false)) => n,
        (34, Some(false), _) | (36, _, Some(false)) => Some(false),
        (35, _, Some(false)) | (37, Some(false), _) => Some(true),
        (34, n, Some(false)) | (36, Some(false), n) => n,
        (35, Some(false), n) | (37, n, Some(false)) => n.map(|v| !v),
        _ => None,
    }
}

pub(super) fn equality(i: &Inst) -> Option<(Id, Id, bool)> {
    let Op::Compare {
        predicate: p @ (32 | 33),
        ..
    } = i.op
    else {
        return None;
    };
    let (x, y) = (i.args[0], i.args[1]);
    Some((x.min(y), x.max(y), p == 32))
}

fn literal(ir: &Shader, v: Id) -> Option<u32> {
    match (ir.values[v].ty, &ir.values[v].data) {
        (UINT, Data::Zero) => Some(0),
        (UINT, Data::Bits(n)) => (*n).try_into().ok(),
        _ => None,
    }
}

fn masked(ir: &Shader, i: &Inst) -> Option<(Id, u32)> {
    if !matches!(i.op, Op::Binary { code: 10, .. }) {
        return None;
    }
    let (a, b) = (i.args[0], i.args[1]);
    literal(ir, b)
        .map(|m| (a, m))
        .or_else(|| literal(ir, a).map(|m| (b, m)))
}

#[derive(Default)]
struct Bits {
    set: u32,
    clear: u32,
    // At least one of these bits is set. Keep one such mask per word
    // so queries stay bounded even along a long chain of decisions.
    any_set: Option<u32>,
}

impl Bits {
    fn require_nonzero(&mut self, mask: u32) {
        if mask != 0 && self.any_set.is_none_or(|old| mask & !old == 0) {
            self.any_set = Some(mask);
        }
    }

    fn nonzero(&self, mask: u32) -> Option<bool> {
        if self.set & mask != 0 || self.any_set.is_some_and(|m| m & !mask == 0) {
            Some(true)
        } else if self.clear & mask == mask {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Decisions {
    equal: BTreeMap<(Id, Id), bool>,
    bits: BTreeMap<Id, Bits>,
}

/// Recover the decisions that necessarily led to this edge. Stop at the
/// first merge. While walking backwards, also forget definitions that ran
/// again between the earlier decision and the edge. Never invert a phi.
fn decisions(
    g: &Graph<'_>,
    mut from: usize,
    mut to: usize,
    inside: &[bool],
    known: &mut [Option<bool>],
) -> Decisions {
    let mut facts = Decisions::default();
    let mut stale = inside.to_vec();
    let mut visited = vec![false; known.len()];
    let mut stack = Vec::new();
    // A reachable chain of unique predecessors must end at entry or a
    // merge. A cycle with no other incoming edge would be unreachable.
    loop {
        let stable = |v: Id| g.defs[v].is_none_or(|(b, _)| !stale[b]);
        if let Exit::Branch { cond, yes, no } = g.ir.blocks[from].exit {
            if yes != no {
                stack.push((cond, yes == to));
            }
        }
        while let Some((v, nonzero)) = stack.pop() {
            if std::mem::replace(&mut visited[v], true) {
                continue;
            }
            if stable(v) {
                known[v] = Some(nonzero);
            }
            let Some((_, i)) = g.defs[v] else { continue };
            if nonzero {
                if let Some((word, mask)) = masked(g.ir, i) {
                    if stable(word) {
                        facts.bits.entry(word).or_default().require_nonzero(mask);
                    }
                }
            }
            if let Some((x, y, eq)) = equality(i) {
                let same = nonzero == eq;
                if stable(x) && stable(y) {
                    facts.equal.insert((x, y), same);
                }
                for (constant, other) in [(x, y), (y, x)] {
                    if matches!(g.ir.values[constant].data, Data::Zero | Data::Bits(0)) {
                        stack.push((other, !same));
                    }
                    // (word & mask) == value fixes only the masked bits.
                    // Inequality generally does not identify any one bit.
                    if same {
                        let Some(value) = literal(g.ir, constant) else {
                            continue;
                        };
                        let Some((word, mask)) = g.defs[other].and_then(|(_, i)| masked(g.ir, i))
                        else {
                            continue;
                        };
                        if stable(word) {
                            let bits = facts.bits.entry(word).or_default();
                            bits.set |= value & mask;
                            bits.clear |= !value & mask;
                        }
                    }
                }
            } else if matches!(i.op, Op::Cast(1 | 2))
                || (nonzero && matches!(i.op, Op::Binary { code: 10, .. }))
                || (!nonzero && matches!(i.op, Op::Binary { code: 11, .. }))
            {
                // A nonzero AND requires both operands nonzero. A zero OR
                // requires both zero. Neither converse holds for words.
                stack.extend(i.args.iter().map(|&a| (a, nonzero)));
            }
        }
        let &[p] = g.pred[from].as_slice() else { break };
        stale[from] = true;
        (from, to) = (p, from);
    }
    facts
}

/// The only consumers of `known` are branches, select conditions and guarded
/// stores. Compute their backward slice once, including every possible phi
/// input. This limits fact propagation, never the search for missing uses.
pub(super) struct Predicates<'a> {
    constants: Vec<Option<bool>>,
    blocks: Vec<Vec<&'a Inst>>,
}

impl<'a> Predicates<'a> {
    pub(super) fn new(
        ir: &'a Shader,
        defs: &[Option<(usize, &Inst)>],
        stores: &BTreeMap<Id, shared::Guard>,
    ) -> Self {
        let mut pending: Vec<_> = stores.values().map(|guard| guard.flag).collect();
        for block in &ir.blocks {
            if let Exit::Branch { cond, .. } = block.exit {
                pending.push(cond);
            }
            for i in &block.code {
                if matches!(i.op, Op::Select) {
                    pending.push(i.args[0]);
                }
            }
        }
        let mut visited = vec![false; defs.len()];
        let mut needed = vec![false; defs.len()];
        while let Some(v) = pending.pop() {
            if std::mem::replace(&mut visited[v], true) {
                continue;
            }
            if let Some((_, i)) = defs[v] {
                // Other instructions can still have facts from `decisions`,
                // but their operands never contribute to `fact` below.
                if matches!(
                    i.op,
                    Op::Phi(_)
                        | Op::Cast(1 | 2)
                        | Op::Compare {
                            predicate: 32..=37,
                            ..
                        }
                        | Op::Binary { code: 10..=12, .. }
                        | Op::Select
                ) {
                    needed[v] = true;
                    pending.extend_from_slice(&i.args);
                }
            }
        }
        let blocks = ir
            .blocks
            .iter()
            .map(|block| {
                block
                    .code
                    .iter()
                    .filter(|i| i.result.is_some_and(|v| needed[v]))
                    .collect()
            })
            .collect();
        let constants = ir
            .values
            .iter()
            .map(|v| match (v.ty, &v.data) {
                (BOOL | UINT | ULONG, Data::Zero) => Some(false),
                (BOOL | UINT | ULONG, Data::Bits(n)) => Some(*n != 0),
                _ => None,
            })
            .collect();
        Self { constants, blocks }
    }
}

fn fact(ir: &Shader, i: &Inst, known: &[Option<bool>], facts: &Decisions) -> Option<bool> {
    let a = &i.args;
    match i.op {
        Op::Cast(1 | 2) => known[a[0]], // zero/sign extension preserves zero
        Op::Compare { predicate, .. } => {
            if let Some((x, y, eq)) = equality(i) {
                if let Some(&same) = facts.equal.get(&(x, y)) {
                    return Some(eq == same);
                }
            }
            compare(predicate, known[a[0]], known[a[1]])
        }
        Op::Binary { code, .. } => match (code, known[a[0]], known[a[1]]) {
            (10, Some(false), _) | (10, _, Some(false)) => Some(false),
            (11, Some(true), _) | (11, _, Some(true)) => Some(true),
            (11, Some(false), Some(false)) => Some(false),
            (10, Some(x), Some(y)) if ir.values[a[0]].ty == BOOL => Some(x && y),
            (10, _, _) => {
                let (word, mask) = masked(ir, i)?;
                facts.bits.get(&word)?.nonzero(mask)
            }
            (12, Some(x), Some(y)) if ir.values[a[0]].ty == BOOL => Some(x ^ y),
            _ => None,
        },
        Op::Select => match known[a[0]] {
            Some(true) => known[a[1]],
            Some(false) => known[a[2]],
            None if known[a[1]] == known[a[2]] => known[a[1]],
            _ => None,
        },
        _ => None,
    }
}

fn targets(g: &Graph<'_>, b: usize, known: &[Option<bool>]) -> Vec<usize> {
    match &g.ir.blocks[b].exit {
        Exit::Branch { cond, yes, no } => match known[*cond] {
            Some(true) => vec![*yes],
            Some(false) => vec![*no],
            None => vec![*yes, *no],
        },
        Exit::Switch {
            selector,
            default,
            cases,
        } => {
            let Bounds { lo, hi } = g.bounds[*selector];
            let mut next: Vec<_> = cases
                .iter()
                .filter(|(n, _)| (lo..=hi).contains(n))
                .map(|&(_, b)| b)
                .collect();
            // The CFG verifier checked case uniqueness. A named arm may
            // share its destination with the default and must still count.
            if next.len() as u64 != u64::from(hi) - u64::from(lo) + 1 {
                next.push(*default);
            }
            next
        }
        exit => exit.targets(),
    }
}

/// A negative filter for repeated single-phi searches on the same SSA graph.
/// Colliding result IDs only cause extra scans. No bit proves a use, permits
/// a store or substitutes for the per-edge `missing` check.
#[derive(Clone, Copy, Default)]
pub(super) struct PhiUses {
    ordinary: u64,
    copies: u64,
}

impl PhiUses {
    fn bit(id: Id) -> u64 {
        1 << (id % 64)
    }

    pub(super) fn collect(ir: &Shader, order: &[usize]) -> Vec<Self> {
        let mut uses = vec![Self::default(); ir.blocks.len()];
        let mut sources = vec![0; ir.values.len()];
        // Like follow, visit ordinary uses in dominance order. Start a new
        // lifetime at every phi. Ignore reachability and take both select arms.
        for &b in order {
            let block = &ir.blocks[b];
            for i in &block.code {
                if matches!(i.op, Op::Phi(_)) {
                    let id = i.result.unwrap();
                    sources[id] = Self::bit(id);
                } else {
                    let mask = i.args.iter().fold(0, |m, &v| m | sources[v]);
                    uses[b].ordinary |= mask;
                    if mask != 0 && transports(i) {
                        sources[i.result.unwrap()] = mask;
                    }
                }
            }
            if let Some(id) = block.exit.operand() {
                uses[b].ordinary |= sources[id];
            }
        }
        // A back-edge input may be defined after the phi. Copy uses are
        // independent of whether the destination is live in this lifetime.
        for &b in order {
            for i in &ir.blocks[b].code {
                let Op::Phi(_) = i.op else { break };
                for &v in &i.args {
                    uses[b].copies |= sources[v];
                }
            }
        }
        uses
    }
}

pub(super) struct Flow {
    known: Vec<Option<bool>>,
    live: Vec<bool>,
    outgoing: Vec<BTreeSet<usize>>,
}

impl Flow {
    pub(super) fn new(g: &Graph<'_>, from: usize, to: usize) -> Self {
        let ir = g.ir;
        let mut f = Self {
            known: g.predicates.constants.clone(),
            live: vec![false; ir.blocks.len()],
            outgoing: vec![BTreeSet::new(); ir.blocks.len()],
        };
        if !targets(g, from, &f.known).contains(&to) {
            return f;
        }
        let mut inside = vec![false; ir.blocks.len()];
        let mut stack = vec![to];
        while let Some(b) = stack.pop() {
            inside[b] = true;
            stack.extend(&g.children[b]);
        }
        // These definitions cannot execute again during this lifetime.
        let stable = |v: Id| g.defs[v].is_none_or(|(b, _)| !inside[b]);
        let facts = decisions(g, from, to, &inside, &mut f.known);
        // Include predicates computed before taking the edge, for example
        // an extended flag copied alongside a skipped mesh record.
        for &b in &g.order {
            if !inside[b] {
                for &i in &g.predicates.blocks[b] {
                    let v = i.result.unwrap();
                    if f.known[v].is_none() {
                        f.known[v] = fact(ir, i, &f.known, &facts);
                    }
                }
            }
        }

        // At inner loops assume every back edge possible before deriving
        // facts. Later definitions are still unknown. This also covers
        // irreducible control flow without assuming a first iteration.
        let mut incoming = vec![BTreeSet::new(); ir.blocks.len()];
        for &b in &g.order {
            if inside[b] {
                for n in ir.blocks[b].exit.targets() {
                    if g.position[n] <= g.position[b] {
                        incoming[n].insert(b);
                    }
                }
            }
        }
        for &b in &g.order {
            if !inside[b] || (b != to && incoming[b].is_empty()) {
                continue;
            }
            for &i in &g.predicates.blocks[b] {
                let v = i.result.unwrap();
                f.known[v] = if let Op::Phi(pred) = &i.op {
                    // All inputs refer to the predecessor's values. Never
                    // use a newly computed sibling on a parallel back edge.
                    let feasible = |p| {
                        if b == to {
                            p == from
                        } else {
                            incoming[b].contains(&p)
                        }
                    };
                    let mut inputs =
                        pred.iter()
                            .zip(&i.args)
                            .filter(|(p, _)| feasible(**p))
                            .map(|(_, &src)| {
                                if (b == to && !stable(src))
                                    || g.defs[src].is_some_and(|(def, _)| def == b)
                                {
                                    None
                                } else {
                                    f.known[src]
                                }
                            });
                    let first = inputs.next().flatten();
                    if inputs.all(|x| x == first) {
                        first
                    } else {
                        None
                    }
                } else {
                    fact(ir, i, &f.known, &facts)
                };
            }
            for n in targets(g, b, &f.known) {
                incoming[n].insert(b);
            }
        }

        // A conservatively included back edge does not itself make an
        // inner loop reachable. Walk from the real incoming edge.
        stack.push(to);
        while let Some(b) = stack.pop() {
            if !inside[b] || std::mem::replace(&mut f.live[b], true) {
                continue;
            }
            for n in targets(g, b, &f.known) {
                f.outgoing[b].insert(n);
                stack.push(n);
            }
        }
        f
    }

    /// Non-phi operands are dominated by their definitions, so one RPO
    /// pass follows every ordinary use. Charge phi uses on the actual copy,
    /// even if its destination leaves this lifetime or re-enters the join.
    pub(super) fn follow(
        &self,
        g: &Graph<'_>,
        id: Id,
        pending: &mut Vec<(usize, usize, Id)>,
        proof: &mut Proof,
    ) -> std::result::Result<bool, String> {
        let ir = g.ir;
        let mut missing = vec![false; ir.values.len()];
        missing[id] = true;
        let bit = PhiUses::bit(id);
        let mut read = false;
        for &b in &g.order {
            if !self.live[b] || g.uses[b].ordinary & bit == 0 {
                continue;
            }
            let block = &ir.blocks[b];
            for i in &block.code {
                if matches!(i.op, Op::Phi(_)) || !i.args.iter().any(|&v| missing[v]) {
                    continue;
                }
                if matches!(i.op, Op::Memory(Access::Store)) {
                    if let Some(&guard) = g.stores.get(&i.args[0]) {
                        if self.known[guard.flag] == Some(!guard.nonzero) {
                            proof.stores.insert(i.args[0], guard);
                            continue;
                        }
                    }
                }
                if matches!(i.op, Op::Select) {
                    let a = &i.args;
                    if missing[a[0]] {
                        return Err(format!("select condition at {}", i.loc));
                    }
                    if let Some(taken) = self.known[a[0]] {
                        if !missing[if taken { a[1] } else { a[2] }] {
                            continue; // MSL ?: evaluates only the selected arm.
                        }
                    }
                }
                if !transports(i) {
                    let op = match i.op {
                        Op::Dx { callee, opcode } => match ir.values.get(callee).map(|v| &v.data) {
                            Some(Data::Function(name)) => name.clone(),
                            _ => format!("DXIL opcode {opcode}"),
                        },
                        Op::Memory(Access::Store) => "store".into(),
                        _ => format!("{:?}", i.op),
                    };
                    return Err(format!("{op} at {}", i.loc));
                }
                read = true;
                missing[i.result.unwrap()] = true;
            }
            if block.exit.operand().is_some_and(|v| missing[v]) {
                return Err(format!("terminator of block {b}"));
            }
        }
        for &b in &g.order {
            if g.uses[b].copies & bit == 0 {
                continue;
            }
            for i in &ir.blocks[b].code {
                let Op::Phi(pred) = &i.op else { break };
                for (&p, &v) in pred.iter().zip(&i.args) {
                    if missing[v] && self.outgoing[p].contains(&b) {
                        read = true;
                        pending.push((p, b, i.result.unwrap()));
                    }
                }
            }
        }
        Ok(read)
    }
}

#[test]
fn sliced_and_dense_phi_searches_agree() {
    use crate::{
        bitcode, dxbc,
        native_dxil::{decode, stream},
    };

    let fixtures: &[&[u8]] = &[
        include_bytes!("../fixtures/guard_carry.dxil"),
        include_bytes!("../fixtures/guard_publish.dxil"),
        include_bytes!("../fixtures/guard_edges.dxil"),
        include_bytes!("../fixtures/guard_pick.dxil"),
        include_bytes!("../../../tests/fixtures/guard_masked.ps.dxil"),
    ];
    let mut saw_store = false;
    let mut saw_back_edge = false;
    let mut followed = 0;
    let mut copies = 0;
    for bytes in fixtures {
        let c = dxbc::Container::parse(bytes).unwrap();
        let bits = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        let ir = decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap();
        let sliced = Graph::new(&ir).unwrap();
        let mut dense = Graph::new(&ir).unwrap();
        dense.uses.fill(PhiUses {
            ordinary: u64::MAX,
            copies: u64::MAX,
        });
        // The original algorithm visited every result, in block order.
        // Collect consumers independently of which definitions survived.
        let mut consumers: Vec<_> = dense.stores.values().map(|g| g.flag).collect();
        saw_store |= !consumers.is_empty();
        for (b, block) in ir.blocks.iter().enumerate() {
            dense.predicates.blocks[b] = block.code.iter().filter(|i| i.result.is_some()).collect();
            if let Exit::Branch { cond, .. } = block.exit {
                consumers.push(cond);
            }
            for i in &block.code {
                if matches!(i.op, Op::Select) {
                    consumers.push(i.args[0]);
                }
            }
        }
        for &from in &dense.order {
            for to in ir.blocks[from].exit.targets() {
                saw_back_edge |= dense.position[to] <= dense.position[from];
                let a = Flow::new(&dense, from, to);
                let b = Flow::new(&sliced, from, to);
                assert_eq!(a.live, b.live);
                assert_eq!(a.outgoing, b.outgoing);
                for &id in &consumers {
                    assert_eq!(a.known[id], b.known[id], "{from} -> {to}, v{id}");
                }
                for i in &ir.blocks[to].code {
                    let Op::Phi(_) = i.op else { break };
                    let id = i.result.unwrap();
                    let follow = |flow: &Flow, graph: &Graph<'_>| {
                        let mut pending = vec![];
                        let mut proof = Proof::default();
                        let result = flow.follow(graph, id, &mut pending, &mut proof);
                        let stores: Vec<_> = proof
                            .stores
                            .iter()
                            .map(|(&p, g)| (p, g.flag, g.nonzero))
                            .collect();
                        (result, pending, stores)
                    };
                    let expected = follow(&a, &dense);
                    followed += 1;
                    copies += expected.1.len();
                    assert_eq!(follow(&b, &sliced), expected, "{from} -> {to}, v{id}");
                }
            }
        }
    }
    assert!(saw_store && saw_back_edge && followed > 0 && copies > 0);
}

#[test]
fn comparisons_hold_for_every_represented_pair() {
    // Equal, ordered and high-bit nonzero operands share the same fact.
    // A missing fact represents both zero and nonzero.
    let facts = [None, Some(false), Some(true)];
    let values = [0, 1, 2, u64::MAX];
    for x in facts {
        for y in facts {
            for a in values
                .into_iter()
                .filter(|&v| x.is_none_or(|b| b == (v != 0)))
            {
                for b in values
                    .into_iter()
                    .filter(|&v| y.is_none_or(|b| b == (v != 0)))
                {
                    let results = [a == b, a != b, a > b, a >= b, a < b, a <= b];
                    for (i, expected) in results.into_iter().enumerate() {
                        if let Some(got) = compare(32 + i as u32, x, y) {
                            assert_eq!(got, expected, "predicate {}, {a} and {b}", 32 + i);
                        }
                    }
                    for signed in 38..=41 {
                        assert_eq!(compare(signed, x, y), None);
                    }
                }
            }
        }
    }
}
