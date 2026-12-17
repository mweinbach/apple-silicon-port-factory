//! Collapse a dense, workgroup-uniform switch of equivalent gather runs.
//! Prove the projection for each outgoing PHI separately, including repeats.
use super::*;
use crate::native_dxil::{arrays, bindings::Binding, emit::flow};

// Declarations precede control flow. Keep their byte ranges until we know
// whether the entire structured candidate succeeded. In a folded switch
// only the first arm's vectors survive: PHIs read their lanes directly.
#[derive(Default)]
pub(in crate::native_dxil::emit) struct Declarations {
    spans: Vec<(usize, bool, std::ops::Range<usize>)>,
}

impl Declarations {
    pub(in crate::native_dxil::emit) fn record(
        &mut self,
        block: usize,
        op: &Op,
        span: std::ops::Range<usize>,
    ) {
        match op {
            Op::Extract(_) => self.spans.push((block, false, span)),
            Op::Dx { opcode: 73, .. } => self.spans.push((block, true, span)),
            _ => {}
        }
    }

    pub(in crate::native_dxil::emit) fn commit(
        self,
        out: &mut String,
        ir: &Shader,
        folded: &[usize],
    ) {
        if folded.is_empty() {
            return;
        }
        let mut arms = BTreeMap::new();
        for &block in folded {
            let Exit::Switch { cases, .. } = &ir.blocks[block].exit else {
                unreachable!()
            };
            for (index, &(_, arm)) in cases.iter().enumerate() {
                arms.insert(arm, index == 0);
            }
        }
        // Compact once in emission order, without parsing generated MSL.
        let mut keep = String::new();
        let mut start = 0;
        for (block, vector, span) in self.spans {
            if arms.get(&block).is_some_and(|&first| !(first && vector)) {
                keep.push_str(&out[start..span.start]);
                start = span.end;
            }
        }
        keep.push_str(&out[start..]);
        *out = keep;
    }
}

struct Arm<'a> {
    samples: Vec<fixed_level::Level<'a>>,
    projections: Vec<(Id, usize, u32)>,
}

fn arm<'a>(ir: &'a Shader, plan: &'a Plan, block: usize, join: usize) -> Option<Arm<'a>> {
    let b = &ir.blocks[block];
    if !matches!(b.exit, Exit::Jump(to) if to == join) || b.code.len() > 96 {
        return None;
    }
    let mut samples = Vec::new();
    let mut extracts = BTreeMap::new();
    let mut vectors = BTreeMap::new();
    let mut sites = vec![];
    for (pos, i) in b.code.iter().enumerate() {
        let id = i.result?;
        if fixed_level::symbolic(ir, i) {
            continue;
        }
        if let Op::Extract(lane @ 0..=3) = i.op {
            extracts.insert(id, (*vectors.get(&i.args[0])?, lane));
        } else {
            let g = fixed_level::Level::gather(ir, plan, i)?;
            vectors.insert(id, samples.len());
            sites.push(pos);
            samples.push(g);
        }
    }
    let first = samples.first()?.sample.result?;
    if plan.gather_runs.first.get(&first)? != &sites {
        return None;
    }
    let mut projections = vec![];
    for i in &ir.blocks[join].code {
        let Op::Phi(pred) = &i.op else { break };
        let src = i.args[pred.iter().position(|&p| p == block)?];
        let &(index, lane) = extracts.get(&src)?;
        if ir.refined.contains_key(&src) || projections.len() >= 128 {
            return None;
        }
        projections.push((i.result?, index, lane));
    }
    (!projections.is_empty()).then_some(Arm {
        samples,
        projections,
    })
}

pub(in crate::native_dxil::emit) fn selected(
    ir: &Shader,
    plan: &Plan,
    pred: &[Vec<usize>],
    from: usize,
    join: usize,
    depth: usize,
) -> Option<String> {
    let Exit::Switch {
        selector,
        cases,
        default,
    } = &ir.blocks[from].exit
    else {
        return None;
    };
    if *default != join || join == from || !(2..=16).contains(&cases.len()) || depth > 62 {
        return None;
    }
    let tid = ir.blocks[0]
        .code
        .iter()
        .find(|i| i.result == Some(*selector))?;
    if !matches!(tid.op, Op::Dx { opcode: 93, .. })
        || ir.threads.get(ir.uint(tid.args[0]).ok()? as usize) != Some(&1)
    {
        return None;
    }
    let first = cases[0].1;
    let base = arm(ir, plan, first, join)?;
    let slot = base.samples[0].slot;
    let mut seen = BTreeSet::new();
    for (expected, &(label, block)) in cases.iter().enumerate() {
        if label != expected as u32 || !seen.insert(block) || pred[block] != [from] || block == join
        {
            return None;
        }
        let candidate = arm(ir, plan, block, join)?;
        let absolute = slot.checked_add(label)?;
        if candidate.projections != base.projections
            || candidate.samples.len() != base.samples.len()
            || !base
                .samples
                .iter()
                .zip(&candidate.samples)
                .all(|(a, b)| b.slot == absolute && a.compatible(b))
        {
            return None;
        }
    }
    let image = base.samples[0].image;
    let Binding::Table { offset, .. } = image.binding else {
        return None;
    };
    let v = super::super::value(ir, *selector).ok()?;
    let descriptor = arrays::table_slot(
        offset,
        &texture::descriptor_type(image, false).ok()?,
        &format!("{slot}u + {v}"),
    );
    let mut body = String::new();
    let code = &ir.blocks[first].code;
    let id = base.samples[0].sample.result?;
    if !plan
        .gather_runs
        .emit_at(&mut body, ir, plan, code, id, Some(descriptor))
        .ok()?
    {
        return None;
    }
    // All RHS values refer to freshly gathered vectors, disjoint from the
    // scalar destinations, so these assignments implement parallel copies.
    for (dst, idx, lane) in base.projections {
        writeln!(
            body,
            "v{dst} = v{}[{lane}];",
            base.samples[idx].sample.result?
        )
        .ok()?;
    }
    let mut fallback = String::new();
    flow::copy_values(&mut fallback, ir, from, join).ok()?;
    let mut out = String::new();
    flow::indented(&mut out, &format!("if ({v} < {}u) {{", cases.len()), depth);
    flow::indented(&mut out, &body, depth + 1);
    flow::indented(&mut out, "} else {", depth);
    flow::indented(&mut out, &fallback, depth + 1);
    flow::indented(&mut out, "}", depth);
    Some(out)
}
