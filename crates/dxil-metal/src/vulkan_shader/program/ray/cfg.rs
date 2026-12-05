//! Check the def-use and call graphs before generating the per-function
//! block switch. Phi operands are uses on predecessor edges, including loops.
use super::*;

impl Inst {
    fn edges(&self) -> Result<Option<Vec<Id>>> {
        use Op::*;
        Ok(Some(match (self.op, self.a.as_slice()) {
            (Branch, &[label]) => vec![label],
            (BranchConditional, [_, t, f, weights @ ..]) if matches!(weights.len(), 0 | 2) => {
                vec![*t, *f]
            }
            (Switch, [_, default, arms @ ..]) if arms.len() % 2 == 0 => std::iter::once(*default)
                .chain(arms.chunks_exact(2).map(|x| x[1]))
                .collect(),
            (Return | IgnoreIntersectionKHR | TerminateRayKHR, []) | (ReturnValue, [_]) => vec![],
            (
                Branch
                | BranchConditional
                | Switch
                | Return
                | ReturnValue
                | IgnoreIntersectionKHR
                | TerminateRayKHR,
                _,
            ) => return Err(invalid("malformed terminator")),
            _ => return Ok(None),
        }))
    }

    // The emitter separately checks each opcode, arity and type. This list
    // excludes literals, type IDs, block labels, function/import IDs and phis.
    fn uses(&self) -> Result<Vec<Id>> {
        use Op::*;
        let a = self.a.as_slice();
        Ok(match (self.op, a) {
            (
                Branch
                | Return
                | IgnoreIntersectionKHR
                | TerminateRayKHR
                | SelectionMerge
                | LoopMerge
                | Phi,
                _,
            ) => vec![],
            (Switch | BranchConditional, [x, ..]) => vec![*x],
            (Store, [p, v, ..]) => vec![*p, *v],
            (ImageWrite, [im, xy, v, ..]) => vec![*im, *xy, *v],
            (
                ReturnValue
                | TraceRayKHR
                | ExecuteCallableKHR
                | HitObjectTraceRayNV
                | HitObjectExecuteShaderNV
                | ReorderThreadWithHitObjectNV
                | ReorderThreadWithHintNV,
                _,
            ) => a.to_vec(),
            (Variable, [_, _, _, init @ ..]) => init.to_vec(),
            (ExtInst, [_, _, _, _, ids @ ..]) | (FunctionCall, [_, _, _, ids @ ..]) => ids.to_vec(),
            (Load | CompositeExtract, [_, _, p, ..]) => vec![*p],
            (VectorShuffle | CompositeInsert, [_, _, x, y, ..]) => vec![*x, *y],
            (ImageSampleExplicitLod, [_, _, im, xy, _, lod]) => vec![*im, *xy, *lod],
            (_, [_, _, ids @ ..]) => ids.to_vec(),
            _ => return Err(invalid(format!("short {:?}", self.op))),
        })
    }
}

impl Module {
    pub fn check_flow(&mut self) -> Result<()> {
        let entry = self
            .funcs
            .get(&self.entry)
            .ok_or_else(|| invalid("entry has no body"))?;
        ensure(
            entry.params.is_empty() && self.ty(entry.ret)? == &Ty::Void,
            "ray entry must be void()",
        )?;
        let mut module_ids: Set<_> = self.constants.iter().map(|i| i.a[1]).collect();
        module_ids.extend(self.globals.keys());
        let mut calls = Map::<Id, Set<Id>>::new();
        for f in self.funcs.values_mut() {
            let signature = std::iter::once(f.ret)
                .chain(f.params.iter().map(|p| self.values[p]))
                .collect();
            ensure(
                self.types.get(&f.proto) == Some(&Ty::Function(signature)),
                "function signature mismatch",
            )?;
            ensure(
                !f.blocks.is_empty() && f.blocks.len() <= 1024,
                "empty or oversized function",
            )?;
            let entry = f.blocks[0].label;
            let mut pred: Map<_, Set<Id>> =
                f.blocks.iter().map(|b| (b.label, Set::new())).collect();
            let mut succ = Map::new();
            let mut defs = Map::new();
            let mut available = module_ids.clone();
            available.extend(&f.params);
            let callees = calls.entry(f.id).or_default();
            for b in &f.blocks {
                ensure(!b.code.is_empty(), "empty block")?;
                let mut saw_body = false;
                let mut after_locals = false;
                for (n, i) in b.code.iter().enumerate() {
                    let edges = i.edges()?;
                    ensure(
                        edges.is_some() == (n + 1 == b.code.len()),
                        "block needs exactly one final terminator",
                    )?;
                    if let Some(edges) = edges {
                        for t in &edges {
                            pred.get_mut(t)
                                .ok_or_else(|| invalid("branch outside function"))?
                                .insert(b.label);
                        }
                        succ.insert(b.label, edges);
                    }
                    if let Some((_, v)) = i.result() {
                        defs.insert(v, (b.label, n));
                    }
                    match (i.op, i.a.as_slice()) {
                        (Op::Phi, _) => ensure(!saw_body && b.label != entry, "misplaced phi")?,
                        (Op::FunctionCall, [_, _, target, ..]) => {
                            callees.insert(*target);
                        }
                        (Op::Variable, _) => ensure(
                            b.label == entry && !after_locals,
                            "misplaced function variable",
                        )?,
                        (Op::SelectionMerge, [merge, 0]) => ensure(
                            pred.contains_key(merge) && n + 2 == b.code.len(),
                            "selection merge",
                        )?,
                        (Op::LoopMerge, [merge, cont, 0]) => ensure(
                            pred.contains_key(merge)
                                && pred.contains_key(cont)
                                && n + 2 == b.code.len(),
                            "loop merge",
                        )?,
                        (Op::SelectionMerge | Op::LoopMerge, _) => {
                            return Err(unsupported("merge controls"))
                        }
                        _ => {}
                    }
                    after_locals |= i.op != Op::Variable;
                    saw_body |= i.op != Op::Phi;
                }
            }
            ensure(pred[&entry].is_empty(), "branch to entry")?;
            let mut order = vec![entry];
            let mut seen = Set::from([entry]);
            let mut pos = 0;
            while pos < order.len() {
                for &t in &succ[&order[pos]] {
                    if seen.insert(t) {
                        order.push(t);
                    }
                }
                pos += 1;
            }
            ensure(seen.len() == pred.len(), "unreachable block")?;
            let mut dom: Map<_, _> = order
                .iter()
                .map(|&b| {
                    (
                        b,
                        if b == entry {
                            Set::from([entry])
                        } else {
                            seen.clone()
                        },
                    )
                })
                .collect();
            loop {
                let mut changed = false;
                for &b in &order[1..] {
                    let mut next = dom[&pred[&b].first().copied().unwrap()].clone();
                    next.retain(|x| pred[&b].iter().all(|p| dom[p].contains(x)));
                    next.insert(b);
                    if next != dom[&b] {
                        dom.insert(b, next);
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
            let check = |id, b, n| {
                ensure(
                    available.contains(&id)
                        || defs.get(&id).is_some_and(|&(from, at)| {
                            if from == b {
                                at < n
                            } else {
                                dom[&b].contains(&from)
                            }
                        }),
                    format!("value %{id} does not dominate use in %{b}"),
                )
            };
            for b in &f.blocks {
                for (n, i) in b.code.iter().enumerate() {
                    if i.op == Op::Phi {
                        ensure(i.a.len() >= 4 && i.a.len() % 2 == 0, "phi operand pairs")?;
                        let mut parents = Set::new();
                        for pair in i.a[2..].chunks_exact(2) {
                            let (id, p) = (pair[0], pair[1]);
                            ensure(
                                pred[&b.label].contains(&p) && parents.insert(p),
                                "bad phi predecessor",
                            )?;
                            check(id, p, usize::MAX)?;
                            ensure(self.values.get(&id) == Some(&i.a[0]), "phi type")?;
                        }
                        ensure(parents == pred[&b.label], "missing phi edge")?;
                    }
                    for v in i.uses()? {
                        check(v, b.label, n)?;
                    }
                }
            }
            // A dominator always precedes its uses in breadth-first order.
            let rank: Map<_, _> = order.iter().enumerate().map(|(i, &id)| (id, i)).collect();
            f.blocks.sort_by_key(|b| rank[&b.label]);
        }
        let mut reached = Set::from([self.entry]);
        loop {
            let before = reached.len();
            for id in reached.clone() {
                reached.extend(calls.get(&id).ok_or_else(|| invalid("unknown function"))?);
            }
            if reached.len() == before {
                break;
            }
        }
        ensure(reached.len() == calls.len(), "unused function")?;
        while !calls.is_empty() {
            let leaves: Set<_> = calls
                .iter()
                .filter_map(|(&id, edges)| edges.is_empty().then_some(id))
                .collect();
            ensure(!leaves.is_empty(), "recursive SPIR-V function")?;
            calls.retain(|id, edges| {
                edges.retain(|v| !leaves.contains(v));
                !leaves.contains(id)
            });
        }
        Ok(())
    }
}
