//! Conservative GPU enumeration of a finite family of indexed selectors.
//! This module only analyzes verified, live integer IR. A lane-varying branch
//! shrinks the dynamic domain. It never proves an address or permits a hole.
use super::super::{Binding, Class, Kind, Op, Plan, Shader, ShaderStage};
use crate::native_dxil::{
    cfg, indexed,
    ir::{Exit, Id, Inst, Scalar, Ty, BOOL, UINT},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

mod batches;
mod reads;

/// The verifier has already checked types, SSA dominance and
/// the binding of every handle. Only reconstruct the closed subset below.
/// Evaluating more selectors than a particular pixel visits is intentional.
/// An unproved selector disables the entire pass.
pub(in crate::native_dxil::indexed::draw) struct Domain {
    pub instructions: String,
    pub offset: u32,
    pub base: u32,
    pub width: u32,
    pub sites: usize,
    pub cached_sites: usize,
    pub reads: BTreeSet<Id>,
    /// Only counters that are actually walked from the root. A cached
    /// range from an abandoned analysis need not have a runtime check.
    pub counters: BTreeMap<usize, Id>,
}

// The checked fragment may pack a zero-based iteration and a site
// rank into a uint. Reserve all ones for a lane with no fault.
const MAX_LOOP_TRIPS: u32 = 1024;
const _: () = assert!(MAX_LOOP_TRIPS < (1 << 16));

type Node = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Term {
    Word(u32),
    Iteration(Id),
    Binary(u32, Node, Node),
    Root {
        offset: u32,
        size: u32,
        byte: u32,
    },
    Field {
        table: u32,
        slot: u32,
        stride: u32,
        row: Node,
        byte: u32,
    },
}

struct Analysis<'a> {
    ir: &'a Shader,
    plan: &'a Plan,
    defs: Vec<Option<(usize, &'a Inst)>>,
    pred: Vec<Vec<usize>>,
    loops: cfg::Loops,
    nodes: Vec<Term>,
    keys: BTreeMap<Term, Node>,
    known: BTreeMap<Id, Node>,
    bounds: BTreeMap<Id, Node>,
    budget: usize,
}

impl<'a> Analysis<'a> {
    fn new(ir: &'a Shader, plan: &'a Plan) -> Option<Self> {
        if ir.disable_optimizations
            || !ir.refined.is_empty()
            || plan.indexed_draw() != Some(ShaderStage::Fragment)
        {
            return None;
        }
        let pred = cfg::predecessors(&ir.blocks).ok()?;
        let order = cfg::order(&ir.blocks).ok()?;
        let loops = cfg::natural_loops(&ir.blocks, &order, &pred)?;
        let mut defs = vec![None; ir.values.len()];
        for (b, block) in ir.blocks.iter().enumerate() {
            for i in &block.code {
                if let Some(id) = i.result {
                    if defs[id].replace((b, i)).is_some() {
                        return None;
                    }
                }
            }
        }
        Some(Self {
            ir,
            plan,
            defs,
            pred,
            loops,
            nodes: vec![],
            keys: BTreeMap::new(),
            known: BTreeMap::new(),
            bounds: BTreeMap::new(),
            budget: 4096,
        })
    }

    fn node(&mut self, id: Id, depth: usize) -> Option<Node> {
        if depth == 0 || id >= self.defs.len() || self.ir.ty(id).ok()? != UINT {
            return None;
        }
        if let Some(&n) = self.known.get(&id) {
            return Some(n);
        }
        self.budget = self.budget.checked_sub(1)?;
        let term = if let Ok(x) = self.ir.uint(id) {
            Term::Word(x)
        } else {
            let (_, def) = self.defs[id]?;
            match def.op {
                Op::Phi(_) => Term::Iteration(id),
                Op::Binary {
                    code: op @ (0 | 1 | 7 | 8 | 10..=12),
                    ..
                } => {
                    let &[a, b] = def.args.as_slice() else {
                        return None;
                    };
                    if matches!(op, 7 | 8) && self.ir.uint(b).ok()? >= 32 {
                        return None;
                    }
                    Term::Binary(op, self.node(a, depth - 1)?, self.node(b, depth - 1)?)
                }
                Op::Extract(lane) if lane < 4 => self.load(*def.args.first()?, lane, depth - 1)?,
                _ => return None,
            }
        };
        let key = *self.keys.entry(term).or_insert_with(|| {
            self.nodes.push(term);
            self.nodes.len() - 1
        });
        self.known.insert(id, key);
        Some(key)
    }

    fn load(&mut self, value: Id, lane: u32, depth: usize) -> Option<Term> {
        let (_, i) = self.defs[value]?;
        let r = self
            .plan
            .access
            .get(*self.plan.handles.get(i.args.first()?)?)?;
        if r.count != Some(1)
            || r.index_value.is_some()
            || !r.read
            || r.guarded_index()
            || self.plan.load_lanes.get(&value)? & (1 << lane) == 0
        {
            return None;
        }
        let row = *i.args.get(1)?;
        match (&i.op, self.ir.ty(value).ok()?, r.class, r.binding, r.kind) {
            (
                Op::Dx { opcode: 59, .. },
                Ty::CBuffer(Scalar::U32),
                Class::Cbv,
                Binding::Root { offset },
                Kind::ConstantBuffer { bytes },
            ) if self.plan.constant_cbv.contains(&value) && offset % 4 == 0 => {
                let byte = self
                    .ir
                    .uint(row)
                    .ok()?
                    .checked_mul(16)?
                    .checked_add(lane * 4)?;
                (byte.checked_add(4)? <= bytes).then_some(Term::Root {
                    offset,
                    size: bytes,
                    byte,
                })
            }
            (
                Op::Dx { opcode: 139, .. },
                Ty::Resource(Scalar::U32),
                Class::Srv,
                Binding::Table { offset, index },
                kind,
            ) if self.plan.constant_srvs.contains(value) && offset % 4 == 0 => {
                let (stride, byte) = match kind {
                    Kind::Structured { stride }
                        if (4..=2048).contains(&stride) && stride % 4 == 0 =>
                    {
                        let off = self.ir.uint(*i.args.get(2)?).ok()?.checked_add(lane * 4)?;
                        if off % 4 != 0 || off.checked_add(4)? > stride {
                            return None;
                        }
                        (stride, off)
                    }
                    Kind::Raw => (0, lane * 4),
                    _ => return None,
                };
                Some(Term::Field {
                    table: offset,
                    slot: index,
                    stride,
                    row: self.node(row, depth)?,
                    byte,
                })
            }
            _ => None,
        }
    }

    // Reaching this edge implies every term recovered here. Only split
    // true conjunctions. Never infer one disjunct or invert a conjunction.
    fn facts(&self, from: usize, to: usize) -> Option<Vec<(u32, Id, Id)>> {
        let Exit::Branch { cond, yes, no } = self.ir.blocks[from].exit else {
            return None;
        };
        if (yes == to) == (no == to) {
            return None;
        }
        let positive = yes == to;
        let mut todo = vec![cond];
        let mut seen = BTreeSet::new();
        let mut facts = vec![];
        while let Some(v) = todo.pop() {
            if !seen.insert(v) {
                continue;
            }
            if seen.len() > 32 || self.ir.ty(v).ok()? != BOOL {
                return None;
            }
            let Some((_, i)) = self.defs[v] else {
                continue;
            };
            match i.op {
                Op::Binary { code: 10, .. } if positive => todo.extend(i.args.iter().copied()),
                Op::Compare {
                    predicate: p @ 32..=37,
                    ..
                } => {
                    let &[a, b] = i.args.as_slice() else {
                        return None;
                    };
                    if self.ir.ty(a).ok()? != UINT || self.ir.ty(b).ok()? != UINT {
                        continue;
                    }
                    let test = if positive {
                        p
                    } else {
                        match p {
                            32 => 33,
                            33 => 32,
                            34 => 37,
                            35 => 36,
                            36 => 35,
                            37 => 34,
                            _ => return None,
                        }
                    };
                    facts.push((test, a, b));
                }
                _ => {}
            }
        }
        Some(facts)
    }

    // Only a single-entry natural loop, one latch, zero initialization,
    // ++iteration and a matching nonzero entry test. The count expression
    // may use outer iterations but must be invariant for this whole loop.
    fn range(&mut self, id: Id) -> Option<Node> {
        if let Some(&bound) = self.bounds.get(&id) {
            return Some(bound);
        }
        let (head, i) = self.defs[id]?;
        let Op::Phi(ref incoming) = i.op else {
            return None;
        };
        let members = self.loops.get(&head)?;
        if head == 0 || incoming.len() != 2 || i.args.len() != 2 || self.pred[head].len() != 2 {
            return None;
        }
        let mut start = None;
        let mut step = None;
        for (&from, &operand) in incoming.iter().zip(&i.args) {
            if !self.pred[head].contains(&from) {
                return None;
            }
            if members.contains(&from) {
                let (_, inc) = self.defs[operand]?;
                if !matches!(inc.op, Op::Binary { code: 0, .. })
                    || inc.args.len() != 2
                    || inc.args[0] != id
                    || self.ir.uint(inc.args[1]).ok()? != 1
                {
                    return None;
                }
                step = Some((from, operand));
            } else {
                if self.ir.uint(operand).ok()? != 0 {
                    return None;
                }
                start = Some(from);
            }
        }
        let (latch, next) = step?;
        // On the taken edge either next < count or next != count.
        // The latter is sufficient only with a unit step starting at
        // zero and a matching nonzero entry test. Reject other recurrences.
        let count = self
            .facts(latch, head)?
            .into_iter()
            .find_map(|(p, a, b)| ((p == 36 || p == 33) && a == next).then_some(b))?;
        let mut dest = head;
        let mut from = start?;
        let mut limit = 8;
        while matches!(self.ir.blocks[from].exit,Exit::Jump(to) if to==dest) {
            if from == 0 || self.pred[from].len() != 1 || limit == 0 {
                return None;
            }
            limit -= 1;
            dest = from;
            from = self.pred[dest][0];
        }
        if members.contains(&from) {
            return None;
        }
        let entry = self
            .facts(from, dest)?
            .into_iter()
            .find_map(|(p, a, b)| (p == 33 && self.ir.uint(b).ok() == Some(0)).then_some(a))?;
        // Compare interned operation trees, including the exact table,
        // field, lane, element stride and induction variable identities.
        let bound = self.node(count, 48)?;
        if self.node(entry, 48)? != bound {
            return None;
        }
        let mut vars = BTreeSet::new();
        self.variables(bound, &mut vars);
        for &outer in &vars {
            let (parent, _) = self.defs[outer]?;
            if parent == head
                || !self.loops.get(&parent)?.contains(&head)
                || self.loops.get(&head)?.contains(&parent)
            {
                return None;
            }
        }
        self.bounds.insert(id, bound);
        Some(bound)
    }

    fn variables(&self, root: Node, vars: &mut BTreeSet<Id>) {
        let mut seen = BTreeSet::new();
        let mut todo = vec![root];
        while let Some(n) = todo.pop() {
            if !seen.insert(n) {
                continue;
            }
            match self.nodes[n] {
                Term::Iteration(id) => {
                    vars.insert(id);
                }
                Term::Binary(_, a, b) => todo.extend([a, b]),
                Term::Field { row, .. } => todo.push(row),
                _ => {}
            }
        }
    }

    fn domain(&mut self, root: Node) -> Option<Vec<(Id, Node)>> {
        let mut vars = BTreeSet::new();
        self.variables(root, &mut vars);
        let mut order = Vec::new();
        while !vars.is_empty() {
            if order.len() >= 3 {
                return None;
            }
            // Innermost first. Reject cases where there is no unique
            // enclosing chain or two independently carried header values.
            let &next = vars.iter().min_by_key(|&&id| {
                self.defs[id]
                    .and_then(|(h, _)| self.loops.get(&h))
                    .map(BTreeSet::len)
            })?;
            let (head, _) = self.defs[next]?;
            let count = self.range(next)?;
            self.variables(count, &mut vars);
            vars.remove(&next);
            for &other in &vars {
                let (outer, _) = self.defs[other]?;
                if head == outer || !self.loops.get(&outer)?.contains(&head) {
                    return None;
                }
            }
            order.push((next, count));
        }
        order.reverse();
        Some(order)
    }
}

#[derive(Default)]
struct Group {
    checks: reads::Checks,
    sites: Vec<(Node, u32, u32, bool)>,
    children: BTreeMap<(Id, Node), Group>,
}

struct Emitter<'a> {
    distinguish_nulls: bool,
    reuse_batches: bool,
    cached_sites: usize,
    nodes: &'a [Term],
    output: String,
    limit: usize,
}

impl Emitter<'_> {
    fn materialize(&mut self, scope: &mut BTreeSet<Node>, n: Node, depth: usize) -> Option<()> {
        // Previously interned nodes can join several short expression trees.
        // Cap this walk independently of the recursion limit in node().
        if depth == 0 {
            return None;
        }
        if !scope.insert(n) {
            return Some(());
        }
        self.limit = self.limit.checked_sub(1)?;
        let line = match self.nodes[n] {
            Term::Word(x) => format!("{x}u"),
            Term::Iteration(var) => format!("counter{var}"),
            Term::Binary(code,a,b) => {
                self.materialize(scope, a, depth - 1)?;
                self.materialize(scope, b, depth - 1)?;
                let op = match code {
                    0 => "+", 1 => "-", 7 => "<<", 8 => ">>", 10 => "&", 11 => "|", 12 => "^",
                    _ => return None,
                };
                format!("(word{a} {op} word{b})")
            }
            Term::Root { offset,size,byte } => format!(
                "pf_const_load(reinterpret_cast<constant PFConstantAddress*>(root + {})->data, {size}ul, {byte}ul)", offset / 4),
            Term::Field { table,slot,stride,row,byte } => {
                self.materialize(scope, row, depth - 1)?;
                writeln!(self.output,
                    "constant PFReadBuffer& field{n} = reinterpret_cast<constant PFTable<PFReadBuffer>*>(root + {})->slots[{slot}u];", table/4).ok()?;
                if stride != 0 {
                    writeln!(self.output, "if (uint(field{n}.meta) % {stride}u != 0u) return 8u;").ok()?;
                }
                let mul = stride.max(1);
                format!("pf_const_load(field{n}.data, uint(field{n}.meta), ulong(word{row}) * {mul}ul + {byte}ul)")
            }
        };
        writeln!(self.output, "const uint word{n} = {line};").ok()
    }

    fn body(&mut self, group: &Group, mut scope: BTreeSet<Node>) -> Option<()> {
        self.read_checks(&mut scope, &group.checks)?;
        let cache = if self.reuse_batches && self.cached_sites == 0 {
            batches::shared_base(self.nodes, group)
        } else {
            None
        };
        if let Some((base, bits)) = cache {
            // Emit the entire first selector before the lookup. All later
            // selectors differ only by literal low bits. No checked load or
            // early return moves across a visit.
            self.materialize(&mut scope, group.sites[0].0, 64)?;
            self.cached_sites = group.sites.len();
            // The shift drops known zeroes. At least one bit is free for
            // the empty sentinel. Compare the full key after indexing.
            // A hit retains the previous maximum mip count and consumes
            // every test. At the cap, run the original ordered checks so
            // an earlier error still takes precedence.
            writeln!(
                self.output,
                "const uint pf_group = word{base} >> {bits}u;
const uint pf_tag = pf_group + 1u;
const uint pf_index = (pf_group * 0x9e3779b9u) >> 27u;
if ((pf_seen[pf_index] == pf_tag) & ((tested + {n}u) <= 16384u)) {{
    tested += {n}u;
}} else {{",
                n = self.cached_sites
            )
            .ok()?;
        }
        for &(n, reg, count, required) in &group.sites {
            let arg = match (self.distinguish_nulls, required) {
                (false, _) => "",
                (true, false) => ", false",
                (true, true) => ", true",
            };
            self.materialize(&mut scope, n, 64)?;
            writeln!(
                self.output,
                "if (uint error = visit(word{n}, {reg}u, {count}u{arg})) return error;"
            )
            .ok()?;
        }
        if cache.is_some() {
            // Only executed after every visit in this group succeeded.
            self.output.push_str("    pf_seen[pf_index] = pf_tag;\n}\n");
        }
        for (&(id, count), inner) in &group.children {
            self.materialize(&mut scope, count, 64)?;
            writeln!(
                self.output,
                "if (word{count} > {MAX_LOOP_TRIPS}u) return 6u;
for (uint counter{id}=0u; counter{id}<word{count}; ++counter{id}) {{
if (++iterations > 4096u) return 7u;"
            )
            .ok()?;
            self.body(inner, scope.clone())?;
            self.output.push_str("}\n");
        }
        Some(())
    }
}

pub(super) fn derive(
    ir: &Shader,
    plan: &Plan,
    prepare_reads: bool,
    reuse_batches: bool,
    required: &BTreeSet<usize>,
) -> Option<Domain> {
    let mut check = Analysis::new(ir, plan)?;
    let range = indexed::texture_range(&plan.access).ok()??;
    let Binding::Table { offset, .. } = range.binding else {
        return None;
    };
    let base = range.register;
    let width = range.count?;
    if !(1..=1_048_576).contains(&width) || offset % 8 != 0 {
        return None;
    }
    let mut group = Group::default();
    let mut count = 0usize;
    let mut must_visit = required.clone();
    for (row_id, row) in plan.access.iter().enumerate() {
        if !row.guarded_texture {
            continue;
        }
        if row.indexed_draw != Some(ShaderStage::Fragment)
            || row.register < base
            || row.register.checked_sub(base)?.checked_add(row.count?)? != width
        {
            return None;
        }
        let n = check.node(row.index_value? as Id, 48)?;
        let mut here = &mut group;
        for key in check.domain(n)? {
            here = here.children.entry(key).or_default();
        }
        here.sites
            .push((n, row.register, row.count?, must_visit.remove(&row_id)));
        count += 1;
        if count > 128 {
            return None;
        }
    }
    // Avoid scheduling a preflight for straight-line or constant-only selections.
    if count == 0 || group.children.is_empty() || !must_visit.is_empty() {
        return None;
    }
    let reads = if prepare_reads {
        check.check_reads(&mut group)
    } else {
        BTreeSet::new()
    };
    let mut emitter = Emitter {
        distinguish_nulls: !required.is_empty(),
        reuse_batches,
        cached_sites: 0,
        nodes: &check.nodes,
        output: String::new(),
        limit: 1024,
    };
    emitter.body(&group, BTreeSet::new())?;
    if emitter.cached_sites != 0 {
        // The directory and views stay immutable for this dispatch. No
        // state survives a draw, a new shadow root or a descriptor update.
        emitter.output.insert_str(0, "    uint pf_seen[32] = {};\n");
    }
    let mut counters = BTreeMap::new();
    for &(id, _) in group.children.keys() {
        // range() requires the zero-based phi in the natural header.
        // Every top-level loop, even one whose count is zero, passed
        // the same 1024-trip limit before the checked entry can run.
        counters.insert(check.defs[id]?.0, id);
    }
    Some(Domain {
        instructions: emitter.output,
        offset: offset / 4,
        base,
        width,
        sites: count,
        cached_sites: emitter.cached_sites,
        reads,
        counters,
    })
}
