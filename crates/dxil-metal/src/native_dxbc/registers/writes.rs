//! A union of written lanes is insufficient for linked stages. Intersect
//! definite writes on every incoming path, including loop back edges. A GS
//! emit invalidates the output registers, even for an incomplete strip.
use super::super::{
    ir::{Dest, Jump, Op, Program},
    operand::Local,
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
fn edges(p: &Program) -> Vec<Vec<usize>> {
    let mut next: Vec<_> = (1..=p.code.len()).map(|i| vec![i]).collect();
    let mut stack = Vec::<Block>::new();
    for (i, step) in p.code.iter().enumerate() {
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
                match &p.code[b.begin].op {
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
                        .find(|b| matches!(p.code[b.begin].op, Op::Loop | Op::Switch(_)))
                        .unwrap()
                        .breaks
                        .push(i),
                    Jump::Continue => {
                        let b = stack
                            .iter()
                            .rev()
                            .find(|b| matches!(p.code[b.begin].op, Op::Loop))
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
    let next = edges(p);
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
                        Some(o) if i < 8 => o.colors[i].map_or(0, |t| t.mask),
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
