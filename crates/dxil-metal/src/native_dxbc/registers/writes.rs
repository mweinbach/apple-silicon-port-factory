//! A union of written lanes is insufficient for linked stages. Intersect
//! definite writes on every incoming path, including loop back edges. A GS
//! emit invalidates the output registers, even for an incomplete strip.
use super::super::{
    ir::{Dest, Jump, Op, Program, Step},
    operand::Local,
    tess::{self, HullPhase},
    Error,
};
use crate::ShaderStage;
use std::collections::VecDeque;

struct Block {
    begin: usize,
    alternate: Option<usize>,
    has_default: bool,
    breaks: Vec<usize>,
}

// The decoder already checked block nesting, case uniqueness and jump scopes.
fn edges(code: &[Step]) -> Vec<Vec<usize>> {
    let mut next: Vec<_> = (1..=code.len()).map(|i| vec![i]).collect();
    let mut stack = Vec::<Block>::new();
    for (i, step) in code.iter().enumerate() {
        match &step.op {
            Op::If(_) | Op::Switch(_) | Op::Loop => {
                if matches!(step.op, Op::Switch(_)) {
                    next[i].clear();
                }
                stack.push(Block {
                    begin: i,
                    alternate: None,
                    has_default: false,
                    breaks: vec![],
                });
            }
            Op::Else => stack.last_mut().unwrap().alternate = Some(i),
            Op::Case(label) => {
                let b = stack.last_mut().unwrap();
                b.has_default |= label.is_none();
                next[b.begin].push(i + 1);
            }
            Op::End => {
                let b = stack.pop().unwrap();
                match &code[b.begin].op {
                    Op::If(_) => {
                        next[b.begin].push(b.alternate.unwrap_or(i) + 1);
                        if let Some(e) = b.alternate {
                            next[e] = vec![i + 1];
                        }
                    }
                    Op::Loop => next[i] = vec![b.begin + 1],
                    Op::Switch(_) if !b.has_default => next[b.begin].push(i + 1),
                    _ => (),
                }
                for j in b.breaks {
                    next[j].push(i + 1);
                }
            }
            Op::Jump(j, condition) => {
                if condition.is_none() {
                    next[i].clear();
                }
                match j {
                    Jump::Break => stack
                        .iter_mut()
                        .rev()
                        .find(|b| matches!(code[b.begin].op, Op::Loop | Op::Switch(_)))
                        .unwrap()
                        .breaks
                        .push(i),
                    Jump::Continue => {
                        let b = stack
                            .iter()
                            .rev()
                            .find(|b| matches!(code[b.begin].op, Op::Loop))
                            .unwrap();
                        next[i].push(b.begin + 1);
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }
    next
}

pub(in crate::native_dxbc) fn check(
    p: &Program,
    pixel: Option<&crate::FragmentOutputs>,
) -> Result<(), Error> {
    // Every destination must be covered by an original output declaration.
    if p.outputs
        .iter()
        .any(|f| f.register >= 32 && !(pixel.is_some() && f.local(false) == Local::Depth))
    {
        return Err(Error::Unsupported(
            "linked outputs require registers o0 through o31".into(),
        ));
    }
    let next = edges(&p.code);
    let mut incoming = vec![None; p.code.len() + 1];
    // The separate scalar depth register never aliases an ordinary o#.
    incoming[0] = Some([0u8; 33]);
    let mut pending = VecDeque::from([0]);
    while let Some(i) = pending.pop_front() {
        let step = p
            .code
            .get(i)
            .ok_or_else(|| Error::Invalid("linked entry falls through without ret".into()))?;
        let mut written = incoming[i].unwrap();
        let mut write = |d: &Dest| {
            match d.local {
                Local::Output(n) => written[n as usize] |= d.mask,
                Local::Depth => written[32] |= d.mask,
                _ => (),
            }
        };
        match &step.op {
            Op::Alu { dst, .. } => dst.iter().flatten().for_each(write),
            Op::Memory(m) => {
                if let Some((d, _)) = &m.result {
                    write(d);
                }
            }
            Op::Jump(Jump::Return, _) if p.stage == ShaderStage::Geometry => (),
            Op::Stream { emit: true, .. } | Op::Jump(Jump::Return, _) => {
                for f in &p.outputs {
                    let i = if f.local(false) == Local::Depth {
                        32
                    } else {
                        f.register as usize
                    };
                    let required = match pixel {
                        Some(o) if i < 8 => o.source_mask(i),
                        _ => f.mask,
                    };
                    if written[i] & required != required {
                        return Err(Error::Unsupported(format!(
                            "word {} can publish incomplete {}{}",
                            step.word, f.semantic_name, f.semantic_index
                        )));
                    }
                }
                if p.stage == ShaderStage::Geometry {
                    written.fill(0);
                }
            }
            _ => (),
        }
        for &j in &next[i] {
            let mut merged = written;
            if let Some(previous) = incoming[j] {
                for (m, old) in merged.iter_mut().zip(previous) {
                    *m &= old;
                }
                if previous == merged {
                    continue;
                }
            }
            incoming[j] = Some(merged);
            pending.push_back(j);
        }
    }
    Ok(())
}

/// Return output register masks definitely written across all reachable returns
/// of one hull phase. Dynamic writes keyed by the phase's own instance index
/// cover `base..base + instances` once the entire phase instance loop finishes.
pub(in crate::native_dxbc) fn hull_phase(phase: &HullPhase) -> Result<[u8; 32], Error> {
    let next = edges(&phase.code);
    let mut incoming = vec![None; phase.code.len() + 1];
    incoming[0] = Some([0u8; 32]);
    let mut pending = VecDeque::from([0]);
    let mut at_return: Option<[u8; 32]> = None;
    while let Some(i) = pending.pop_front() {
        let step = phase
            .code
            .get(i)
            .ok_or_else(|| Error::Invalid("hull phase falls through without ret".into()))?;
        let mut written = incoming[i].unwrap();
        let mut write = |d: &Dest| match d.local {
            Local::Output(n) if n < 32 => written[n as usize] |= d.mask,
            Local::IndexedOutput(base, reg, 0)
                if tess::instance_index_for(phase.kind, reg) =>
            {
                for k in 0..phase.instances {
                    if let Some(slot) = base.checked_add(k).filter(|&s| s < 32) {
                        written[slot as usize] |= d.mask;
                    }
                }
            }
            _ => (),
        };
        match &step.op {
            Op::Alu { dst, .. } => dst.iter().flatten().for_each(write),
            Op::Memory(m) => {
                if let Some((d, _)) = &m.result {
                    write(d);
                }
            }
            Op::Jump(Jump::Return, _) => {
                at_return = Some(match at_return {
                    None => written,
                    Some(prev) => std::array::from_fn(|k| prev[k] & written[k]),
                });
            }
            _ => (),
        }
        for &j in &next[i] {
            let mut merged = written;
            if let Some(previous) = incoming[j] {
                for (m, old) in merged.iter_mut().zip(previous) {
                    *m &= old;
                }
                if previous == merged {
                    continue;
                }
            }
            incoming[j] = Some(merged);
            pending.push_back(j);
        }
    }
    Ok(at_return.unwrap_or([0; 32]))
}

pub(in crate::native_dxbc) fn check_hull(p: &Program) -> Result<(), Error> {
    let mut patch_written = [0u8; 32];
    for phase in &p.phases {
        let written = hull_phase(phase)?;
        match phase.kind {
            tess::PhaseKind::ControlPoint => {
                for f in &p.outputs {
                    if f.register >= 32 || written[f.register as usize] & f.mask != f.mask {
                        return Err(Error::Unsupported(format!(
                            "hull control-point phase can publish incomplete {}{}",
                            f.semantic_name, f.semantic_index
                        )));
                    }
                }
            }
            tess::PhaseKind::Fork | tess::PhaseKind::Join => {
                if phase.has_indexed_output
                    && phase.code.iter().any(|s| match &s.op {
                        Op::Alu { dst, .. } => dst.iter().flatten().any(|d| {
                            matches!(d.local, Local::IndexedOutput(_, r, l)
                                if l != 0 || !tess::instance_index_for(phase.kind, r))
                        }),
                        Op::Memory(m) => m.result.is_some_and(|(d, _)| {
                            matches!(d.local, Local::IndexedOutput(_, r, l)
                                if l != 0 || !tess::instance_index_for(phase.kind, r))
                        }),
                        _ => false,
                    })
                {
                    return Err(Error::Unsupported(
                        "hull phase indexed output requires the phase instance ID".into(),
                    ));
                }
                for k in 0..32 {
                    patch_written[k] |= written[k];
                }
            }
            _ => (),
        }
    }
    for f in &p.patch_constants {
        let required = f.mask & !f.read_write_mask;
        if required != 0 && (f.register >= 32 || patch_written[f.register as usize] & required != required) {
            return Err(Error::Unsupported(format!(
                "hull shader can publish incomplete patch constant {}{}",
                f.semantic_name, f.semantic_index
            )));
        }
    }
    Ok(())
}
