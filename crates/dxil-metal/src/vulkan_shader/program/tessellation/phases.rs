//! Without barriers, serial execution permits equal per-patch writes without
//! creating a Metal race. With barriers, use real cooperating threads. Prove
//! distinct point writers and a single patch writer in the validated IR.
//! Decline other ownership patterns, even if a particular draw is benign.
use super::*;
use naga::{Expression as E, Handle, Literal, Statement as S};
use std::collections::{BTreeMap, BTreeSet};

type Expr = Handle<E>;
type Global = Handle<naga::GlobalVariable>;

// Conservative across branches. A read from outside the writing lane
// is safe only in a phase with no writes to this field. This prevents a
// Vulkan poison read from turning into a Metal threadgroup data race.
#[derive(Default)]
struct Phase {
    writes: BTreeSet<Global>,
    other_reads: BTreeSet<Global>,
}

struct Check<'a> {
    module: &'a naga::Module,
    fields: &'a BTreeMap<Global, Field>,
    fun: &'a naga::Function,
    owner: bool,
    phase: Phase,
}

impl Check<'_> {
    fn invocation(&self, id: Expr) -> bool {
        match self.fun.expressions[id] {
            E::As {
                expr,
                kind: naga::ScalarKind::Sint | naga::ScalarKind::Uint,
                convert: None,
                ..
            } => self.invocation(expr),
            E::Load { pointer } => matches!(self.fun.expressions[pointer],
                E::GlobalVariable(g) if self.fields.get(&g).is_some_and(|f|f.semantic==Semantic::Invocation)),
            _ => false,
        }
    }
    fn zero(&self, id: Expr) -> bool {
        let e = match self.fun.expressions[id] {
            E::As {
                expr,
                kind: naga::ScalarKind::Sint | naga::ScalarKind::Uint,
                convert: None,
                ..
            } => return self.zero(expr),
            E::Constant(c) => &self.module.global_expressions[self.module.constants[c].init],
            ref e => e,
        };
        matches!(
            e,
            E::ZeroValue(_) | E::Literal(Literal::I32(0) | Literal::U32(0))
        )
    }
    fn first_lane(&self, id: Expr) -> bool {
        matches!(self.fun.expressions[id],
            E::Binary { op:naga::BinaryOperator::Equal,left,right }
                if self.invocation(left) && self.zero(right) || self.invocation(right) && self.zero(left))
    }
    fn access(&mut self, mut ptr: Expr, first: bool, write: bool) -> Result<()> {
        let mut own = false;
        loop {
            match self.fun.expressions[ptr] {
                E::Access { base, index } => {
                    own = self.invocation(index);
                    ptr = base;
                }
                E::AccessIndex { base, .. } => {
                    own = false;
                    ptr = base;
                }
                E::GlobalVariable(g) => {
                    if self.module.global_variables[g].space != naga::AddressSpace::WorkGroup {
                        break;
                    }
                    let f = self
                        .fields
                        .get(&g)
                        .ok_or_else(|| invalid("unknown shared output"))?;
                    // The original entry is the only function allowed to
                    // contain a barrier. Keep all shared accesses there.
                    if !self.owner {
                        return Err(unsupported("shared output in control helper"));
                    }
                    let local =
                        f.points.is_some() && own || f.semantic.patch_slot().is_some() && first;
                    if write {
                        if !local {
                            return Err(unsupported(format!(
                                "cannot prove disjoint control writes to {:?}",
                                f.semantic
                            )));
                        }
                        self.phase.writes.insert(g);
                    } else if !local {
                        self.phase.other_reads.insert(g);
                    }
                    if self.phase.writes.contains(&g) && self.phase.other_reads.contains(&g) {
                        return Err(unsupported(format!(
                            "possible cross-invocation read and write of {:?} in one phase",
                            f.semantic
                        )));
                    }
                    break;
                }
                E::LocalVariable(_) | E::FunctionArgument(_) => break,
                _ => return Err(unsupported("indirect control access")),
            }
        }
        Ok(())
    }
    fn block(&mut self, block: &naga::Block, first: bool, top: bool) -> Result<()> {
        for (index, s) in block.iter().enumerate() {
            match s {
                S::Emit(range) => {
                    for expr in range.clone() {
                        if let E::Load { pointer } = self.fun.expressions[expr] {
                            self.access(pointer, first, false)?;
                        }
                    }
                }
                S::Store { pointer, .. } => self.access(*pointer, first, true)?,
                S::If {
                    condition,
                    accept,
                    reject,
                } => {
                    self.block(accept, first || self.first_lane(*condition), false)?;
                    self.block(reject, first, false)?;
                }
                S::Block(b) => self.block(b, first, false)?,
                S::Loop {
                    body, continuing, ..
                } => {
                    self.block(body, first, false)?;
                    self.block(continuing, first, false)?;
                }
                S::Switch { cases, .. } => {
                    for c in cases {
                        self.block(&c.body, first, false)?;
                    }
                }
                S::ControlBarrier(flags) if top && *flags == naga::Barrier::WORK_GROUP => {
                    self.phase = Phase::default();
                }
                S::Return { .. } if !self.owner || top && index + 1 == block.len() => {}
                S::ControlBarrier(_) | S::Return { .. } => {
                    return Err(unsupported("conditional control barrier or early return"))
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) fn check(module: &naga::Module, fields: &BTreeMap<Global, Field>) -> Result<()> {
    for (_, fun) in module.functions.iter() {
        Check {
            module,
            fields,
            fun,
            owner: fun.body.iter().any(|s| matches!(s, S::ControlBarrier(_))),
            phase: Phase::default(),
        }
        .block(&fun.body, false, true)?;
    }
    Ok(())
}
