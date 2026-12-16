//! Recover a loop in one straight-line, read-only paired region. Match on
//! verified SSA, including the decisions that affect its final lowering.
//! The original instruction stream still supplies declarations and bindings.
use super::*;

#[derive(Debug)]
struct Reduction {
    seed: usize,
    terms: Vec<Id>,
    output: Id,
}

#[derive(Debug)]
pub(super) struct Schedule {
    block: usize,
    row: Vec<usize>,
    count: usize,
    replaced: BTreeSet<Id>,
    materialized: BTreeSet<Id>,
    // Original seed -> first iteration result, final result.
    carried: BTreeMap<Id, (Id, Id)>,
    ramps: BTreeMap<Id, (f32, f32)>,
    reductions: Vec<Reduction>,
}

fn same_operation(plan: &Plan, a: &Inst, b: &Inst) -> bool {
    let (Some(x), Some(y)) = (a.result, b.result) else {
        return false;
    };
    let same = match (&a.op, &b.op) {
        (Op::Binary { code, flags }, Op::Binary { code: c, flags: f }) => {
            code == c
                && flags == f
                && plan.reciprocals.contains(&x) == plan.reciprocals.contains(&y)
                && plan.unit_ratios.contains(&x) == plan.unit_ratios.contains(&y)
                && plan.fusions.get(&x).map(std::mem::discriminant)
                    == plan.fusions.get(&y).map(std::mem::discriminant)
        }
        (Op::Extract(i), Op::Extract(j)) => i == j,
        (
            Op::Dx { opcode, callee },
            Op::Dx {
                opcode: o,
                callee: c,
            },
        ) => {
            opcode == o
                && callee == c
                && plan.shared_zero_lod.get(&x) == plan.shared_zero_lod.get(&y)
                && plan.sample_components.get(&x) == plan.sample_components.get(&y)
                && plan.numeric_extrema.contains(&x) == plan.numeric_extrema.contains(&y)
                && plan.bounded_saturates.contains(&x) == plan.bounded_saturates.contains(&y)
                && plan
                    .native_saturates
                    .as_ref()
                    .is_none_or(|ids| ids.contains(&x) == ids.contains(&y))
        }
        _ => false,
    };
    same && a.args.len() == b.args.len()
}

// A common grid makes both the product and sum exact binary32 operations.
// Compare every original bit pattern, including the sign of zero.
fn grid(ir: &Shader, id: Id) -> Option<i32> {
    let Value {
        ty: FLOAT,
        data: Data::Bits(bits),
    } = ir.values[id]
    else {
        return None;
    };
    let f = f32::from_bits(u32::try_from(bits).ok()?);
    let n = (f * 4096.0) as i32;
    (n.unsigned_abs() <= 1 << 22 && (n as f32 / 4096.0).to_bits() == f.to_bits()).then_some(n)
}

fn scale(ir: &Shader, i: &Inst) -> Option<(Id, i32)> {
    if !matches!(i.op, Op::Binary { code: 2, .. }) {
        return None;
    }
    Some((i.args[0], grid(ir, i.args[1])?))
}

impl Schedule {
    pub(super) fn carries(&self, id: Id) -> bool {
        self.carried.contains_key(&id)
    }

    fn prove(
        ir: &Shader,
        plan: &Plan,
        block: usize,
        positions: &[usize],
        width: usize,
        count: usize,
    ) -> Option<Self> {
        let code = &ir.blocks[block].code;
        let positions = &positions[..width * count];
        let rows: Vec<_> = positions.iter().map(|&j| &code[j]).collect();
        let mut offsets = BTreeMap::new();
        for (pos, i) in rows.iter().enumerate() {
            let id = i.result?;
            if !(scalar(ir, i) || pair(ir, plan, i).is_some())
                || plan.memory.omitted_value(id)
                || plan.load_lanes.get(&id) == Some(&0)
                || plan.coordinate_clamps.contains_key(&id)
                || !same_operation(plan, rows[pos % width], i)
                || matches!(
                    plan.fusions.get(&id),
                    Some(fused::Action::Intermediate | fused::Action::Chain(_))
                )
            {
                return None;
            }
            if offsets.insert(id, pos).is_some() {
                return None;
            }
        }
        let mut schedule = Self {
            block,
            row: positions[..width].to_vec(),
            count,
            replaced: offsets.keys().copied().collect(),
            materialized: BTreeSet::new(),
            carried: BTreeMap::new(),
            ramps: BTreeMap::new(),
            reductions: Vec::new(),
        };
        let mut invariant = BTreeSet::new();
        let mut live = BTreeSet::new();
        for (col, template) in rows[..width].iter().enumerate() {
            let id = template.result?;
            for (arg, &x) in template.args.iter().enumerate() {
                let input = |k: usize| rows[k * width + col].args[arg];
                if ir.values[x].ty == Ty::Handle {
                    // Repeated annotateHandle calls may use different SSA
                    // IDs. The fixed sample check rules out dynamic indices.
                    let slot = plan.handles.get(&x)?;
                    if !(1..count).all(|k| plan.handles.get(&input(k)) == Some(slot)) {
                        return None;
                    }
                } else if let Some(&local) = offsets.get(&x) {
                    if local >= col
                        || !(1..count).all(|k| rows[k * width + local].result == Some(input(k)))
                    {
                        return None;
                    }
                } else if (1..count).all(|k| input(k) == x) {
                    invariant.insert(x);
                } else if let Some(&prev) = offsets.get(&input(1)) {
                    if prev >= width
                        || ir.values[x].ty != FLOAT
                        || !matches!(ir.values[x].data, Data::Result)
                        || !(1..count)
                            .all(|k| rows[(k - 1) * width + prev].result == Some(input(k)))
                    {
                        return None;
                    }
                    let last = rows[(count - 1) * width + prev].result?;
                    let carry = (input(1), last);
                    if schedule
                        .carried
                        .insert(x, carry)
                        .is_some_and(|old| old != carry)
                    {
                        return None;
                    }
                    live.insert(last);
                } else {
                    if arg != 1 || scale(ir, template).is_none() || plan.fusions.contains_key(&id) {
                        return None;
                    }
                    let base = grid(ir, x)?;
                    let step = grid(ir, input(1))? - base;
                    for k in 1..count {
                        if grid(ir, input(k))? != base + step * k as i32 {
                            return None;
                        }
                    }
                    schedule
                        .ramps
                        .insert(id, (base as f32 / 4096.0, step as f32 / 4096.0));
                }
            }
        }
        if schedule.ramps.is_empty()
            || schedule.carried.is_empty()
            || live.len() != schedule.carried.len()
            || schedule.carried.keys().any(|id| invariant.contains(id))
        {
            return None;
        }
        // A contracted product is single-use. Its sum must be in the
        // same iteration, so contraction can't hide a loop input or exit.
        let mut contracted = BTreeSet::new();
        for (pos, i) in rows.iter().enumerate() {
            let mut product = None;
            for x in &i.args {
                if matches!(plan.fusions.get(x), Some(fused::Action::Product)) {
                    let j = offsets.get(x)?;
                    if j / width != pos / width || product.is_some() || !contracted.insert(*x) {
                        return None;
                    }
                    product = Some(rows[*j]);
                }
            }
            match (product, plan.fusions.get(&i.result?)) {
                (Some(mul), Some(fused::Action::Sum(sum))) if sum.matches(i, mul) => {}
                (None, None | Some(fused::Action::Product)) => {}
                _ => return None,
            }
        }
        if offsets.keys().any(|x| {
            matches!(plan.fusions.get(x), Some(fused::Action::Product)) && !contracted.contains(x)
        }) {
            return None;
        }
        schedule.collect_reductions(ir, plan, &offsets, &mut live, positions.last()? + 1)?;
        for b in &ir.blocks {
            let escapes = |x: Id| schedule.replaced.contains(&x) && !live.contains(&x);
            if b.exit.operand().is_some_and(escapes)
                || b.code.iter().any(|i| {
                    !i.result.is_some_and(|id| schedule.replaced.contains(&id))
                        && i.args.iter().copied().any(escapes)
                })
            {
                return None;
            }
        }
        // Both branches reuse the template row's storage. Only the final
        // carries and reductions escape. Keep the seeds for initialization.
        live.extend(rows[..width].iter().filter_map(|i| i.result));
        live.extend(
            schedule
                .reductions
                .iter()
                .filter_map(|r| code[r.seed].result),
        );
        schedule.materialized = live;
        Some(schedule)
    }

    // A later left fold may consume one or more values from each row.
    // Only move a complete chain with a seed available at loop entry.
    fn collect_reductions(
        &mut self,
        ir: &Shader,
        plan: &Plan,
        offsets: &BTreeMap<Id, usize>,
        live: &mut BTreeSet<Id>,
        mut n: usize,
    ) -> Option<()> {
        let code = &ir.blocks[self.block].code;
        let width = self.row.len();
        let later: BTreeSet<_> = code[self.row[0]..]
            .iter()
            .filter_map(|i| i.result)
            .collect();
        let add = |i: &Inst| {
            matches!(i.op, Op::Binary { code: 0, .. })
                && i.result.is_some_and(|v| {
                    ir.values[v].ty == FLOAT
                        && !plan.fusions.contains_key(&v)
                        && !plan.memory.omitted_value(v)
                        && plan.load_lanes.get(&v) != Some(&0)
                })
        };
        while n + 1 < code.len() {
            let seed = &code[n];
            if !add(seed)
                || seed.args.iter().any(|v| later.contains(v))
                || !add(&code[n + 1])
                || Some(code[n + 1].args[0]) != seed.result
                || !offsets
                    .get(&code[n + 1].args[1])
                    .is_some_and(|&i| i < width)
            {
                n += 1;
                continue;
            }
            let terms: Vec<_> = code[n + 1..]
                .iter()
                .take_while(|i| add(i) && offsets.get(&i.args[1]).is_some_and(|&p| p < width))
                .map(|i| i.args[1])
                .collect();
            let last = n + terms.len() * self.count;
            let mut prev = seed.result?;
            self.replaced.insert(prev);
            for (k, i) in code.get(n + 1..=last)?.iter().enumerate() {
                let term = terms[k % terms.len()];
                if !add(i)
                    || !same_operation(plan, &code[n + 1 + k % terms.len()], i)
                    || i.args[0] != prev
                    || offsets.get(&i.args[1]).copied()
                        != Some(offsets[&term] + k / terms.len() * width)
                {
                    return None;
                }
                prev = i.result?;
                self.replaced.insert(prev);
            }
            live.insert(prev);
            self.reductions.push(Reduction {
                seed: n,
                terms,
                output: prev,
            });
            n = last + 1;
        }
        Some(())
    }

    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        id: Id,
        point: Option<(Pair, Option<&hot::Hot>)>,
    ) -> Result<bool> {
        let code = &ir.blocks[self.block].code;
        if code[self.row[0]].result != Some(id) {
            return Ok(self.replaced.contains(&id));
        }
        for r in &self.reductions {
            let seed = &code[r.seed];
            instruction(s, ir, plan, seed)?;
            writeln!(s, "  v{} = v{};", r.output, seed.result.unwrap()).unwrap();
        }
        for (seed, (_, last)) in &self.carried {
            writeln!(s, "  v{last} = v{seed};").unwrap();
        }
        s.push_str("#pragma clang loop unroll(disable)\n");
        writeln!(
            s,
            "  for (uint pf_base = 0u; pf_base < {}u; pf_base += 2u) {{",
            self.count
        )
        .unwrap();
        for lane in 0..2 {
            writeln!(s, "    {{\n      float pf_i = float(pf_base + {lane}u);").unwrap();
            for (seed, (_, last)) in &self.carried {
                writeln!(s, "      float v{seed} = v{last};").unwrap();
            }
            for &index in &self.row {
                let i = &code[index];
                let dst = i.result.unwrap();
                if let Some((base, step)) = self.ramps.get(&dst) {
                    let lhs = super::super::value(ir, i.args[0])?;
                    writeln!(s, "      v{dst} = {lhs} * ({base:?}f + pf_i * {step:?}f);").unwrap();
                } else if let Some((first, hot)) = point {
                    fast(s, ir, plan, i, first, hot)?;
                } else if !matches!(plan.fusions.get(&dst), Some(fused::Action::Product)) {
                    instruction(s, ir, plan, i)?;
                }
            }
            for r in &self.reductions {
                for term in &r.terms {
                    writeln!(s, "      v{0} = v{0} + v{term};", r.output).unwrap();
                }
            }
            for (next, last) in self.carried.values() {
                writeln!(s, "      v{last} = v{next};").unwrap();
            }
            s.push_str("    }\n");
        }
        s.push_str("  }\n");
        Ok(true)
    }
}

impl PairedZero {
    pub(in crate::native_dxil) fn reconstruct(
        &mut self,
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) {
        // Bound search even for adversarial straight-line shaders.
        let mut budget = 32;
        for (block, b) in ir.blocks.iter().enumerate() {
            for (begin, head) in b.code.iter().enumerate() {
                let Some(&(len, _)) = head.result.and_then(|id| self.starts.get(&id)) else {
                    continue;
                };
                // Keep both endpoints and ignore only symbolic handles,
                // which never emit code. Compare their slots at each use.
                let positions: Vec<_> = (begin + 1..begin + len - 1)
                    .filter(|&j| !fixed_level::symbolic(ir, &b.code[j]))
                    .collect();
                for (first, &index) in positions.iter().enumerate() {
                    let Some((x, base)) = scale(ir, &b.code[index]) else {
                        continue;
                    };
                    let tail = &positions[first..];
                    for width in 8..=(tail.len() / 4).min(128) {
                        let Some((y, second)) = scale(ir, &b.code[tail[width]]) else {
                            continue;
                        };
                        if x != y
                            || base == second
                            || scale(ir, &b.code[tail[2 * width]]) != Some((x, second * 2 - base))
                            || !tail[..width]
                                .iter()
                                .any(|&j| pair(ir, plan, &b.code[j]).is_some())
                        {
                            continue;
                        }
                        let pairs = tail.len() / width / 2;
                        for n in (2..=pairs).rev().take(2) {
                            if budget == 0 {
                                return;
                            }
                            budget -= 1;
                            if let Some(schedule) =
                                Schedule::prove(ir, plan, block, tail, width, 2 * n)
                            {
                                let count = schedule.count;
                                let carries = schedule.carried.len();
                                let sums = schedule.reductions.len();
                                changes.push(Optimization::inst(
                                    "sample_loop",
                                    &b.code[index],
                                    format!("roll {count} rows of {width} instructions with {carries} carries and {sums} delayed reductions"),
                                ));
                                self.schedule = Some(schedule);
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    pub(in crate::native_dxil::emit) fn elided(&self, id: Id) -> bool {
        self.schedule
            .as_ref()
            .is_some_and(|s| s.replaced.contains(&id) && !s.materialized.contains(&id))
    }

    pub(in crate::native_dxil::emit) fn fallback(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        id: Id,
    ) -> Result<bool> {
        match &self.schedule {
            Some(schedule) => schedule.emit(s, ir, plan, id, None),
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A carry, a contracted subtraction and a delayed sum with two
    // terms per row. The pass must preserve each operand's role.
    fn example() -> (Shader, Plan) {
        let mut ir = Shader {
            can_refactor_float: true,
            blocks: vec![Block::default()],
            values: (0..8)
                .map(|i| Value {
                    ty: FLOAT,
                    data: if i < 4 {
                        Data::Result
                    } else {
                        Data::Bits(u64::from((i as f32 / 8.).to_bits()))
                    },
                })
                .collect(),
            ..Default::default()
        };
        let mut binary = |code, a, b| {
            let id = ir.values.len();
            ir.values.push(Value {
                ty: FLOAT,
                data: Data::Result,
            });
            ir.blocks[0].code.push(Inst {
                loc: Location {
                    block: 0,
                    instruction: id - 8,
                },
                result: Some(id),
                op: Op::Binary { code, flags: 31 },
                args: vec![a, b],
            });
            id
        };
        let mut prev = 0;
        let mut terms = Vec::new();
        for k in 0..4 {
            let scale = binary(2, 1, k + 4);
            let product = binary(2, 2, scale);
            prev = binary(1, prev, product);
            terms.extend([scale, prev]);
        }
        let mut sum = binary(0, 2, 3);
        for term in terms {
            sum = binary(0, sum, term);
        }
        binary(0, sum, prev);
        let mut plan = Plan::new(&[], None, 0).unwrap();
        plan.fusions = fused::derive(&ir, &mut Vec::new());
        (ir, plan)
    }

    fn prove(ir: &Shader, plan: &Plan) -> Option<Schedule> {
        Schedule::prove(ir, plan, 0, &(0..12).collect::<Vec<_>>(), 3, 4)
    }

    #[test]
    fn sample_loop_preserves_order_and_live_outputs() {
        let (ir, plan) = example();
        let schedule = prove(&ir, &plan).unwrap();
        assert_eq!(schedule.carried[&0], (10, 19));
        assert_eq!(schedule.ramps[&8], (0.5, 0.125));
        assert_eq!(schedule.reductions.len(), 1);
        assert_eq!(schedule.reductions[0].terms, [8, 10]);
        assert_eq!(schedule.reductions[0].output, 28);
        let paired = PairedZero {
            schedule: Some(schedule),
            ..Default::default()
        };
        for v in 0..ir.values.len() {
            assert_eq!(paired.elided(v), matches!(v, 11..=18 | 21..=27), "v{v}");
        }
        for (instruction, arg, value) in [
            (6, 1, 7),   // non-linear step
            (5, 0, 8),   // wrong feedback source
            (7, 1, 11),  // dependency in a different row
            (16, 1, 11), // changed reduction order
            (18, 0, 23), // skipped a partial sum
            (21, 1, 8),  // escaped row temporary
            (21, 1, 23), // escaped reduction temporary
        ] {
            let (mut ir, plan) = example();
            ir.blocks[0].code[instruction].args[arg] = value;
            assert!(prove(&ir, &plan).is_none(), "{instruction}");
        }
    }

    #[test]
    fn sample_loop_checks_fused_operands_and_sign() {
        let (ir, mut plan) = example();
        let wrong = plan.fusions[&10].clone();
        plan.fusions.insert(13, wrong);
        assert!(prove(&ir, &plan).is_none());
        let (mut ir, plan) = example();
        for row in 0..4 {
            ir.blocks[0].code[3 * row + 2].args.swap(0, 1);
        }
        assert!(prove(&ir, &plan).is_none());
        let (mut ir, _) = example();
        ir.values[4].data = Data::Bits(u64::from((-0.0f32).to_bits()));
        assert!(grid(&ir, 4).is_none());
    }
}
