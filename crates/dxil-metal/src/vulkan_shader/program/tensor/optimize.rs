//! Share bit-identical declarations in an already checked TOSA graph.
//! Tensor bindings, including inline dispatch operands, keep their SSA IDs.

use super::{import, Failure, Stage};
use crate::vulkan_shader::{Instruction, OptimizedSpirv};
use spirv::Op;
use std::collections::{HashMap, HashSet};

fn constant(i: Instruction<'_>) -> bool {
    matches!(
        i.op,
        Some(Op::Constant | Op::ConstantTrue | Op::ConstantFalse | Op::ConstantComposite)
    )
}

// Offsets in args(), excluding the instruction header. The graph importer
// accepts only TOSA.001000.1 and checks the exact arities. In these four
// operations every operand *after* the instruction number is an ID.
fn references(i: Instruction<'_>) -> Option<std::ops::RangeFrom<usize>> {
    match (i.op, i.args()) {
        (Some(Op::ConstantComposite), _) => Some(2..),
        (Some(Op::TypeArray | Op::TypeTensorARM), _) => Some(2..),
        (Some(Op::ExtInst), [_, _, _, 1 | 2 | 64 | 65, ..]) => Some(4..),
        _ => None,
    }
}

pub(in crate::vulkan_shader) fn optimize(
    words: &[u32],
    insts: &[Instruction<'_>],
    entry: &str,
) -> Result<OptimizedSpirv, Failure> {
    // The caller checked the single GraphEntryPointARM and its exact name.
    let read = |words: &[u32]| {
        import::graph(&Stage {
            words,
            model: None,
            entry,
            specialization: &[],
        })
    };
    let mut original = read(words)?;
    let mut keep: HashSet<_> = original.tensors.keys().copied().collect();
    for &i in insts {
        if !constant(i) && references(i).is_none() {
            // Includes names, decorations, graph outputs and external model
            // constants. A literal matching a candidate ID only costs a fold.
            keep.extend(i.args());
        }
    }

    let mut ids = HashMap::new();
    let mut aliases = HashMap::new();
    let mut out = words[..5].to_vec();
    for &i in insts {
        let start = out.len();
        out.extend_from_slice(i.words);
        let args = &mut out[start + 1..];
        if let Some(range) = references(i) {
            for operand in &mut args[range] {
                if let Some(&earlier) = aliases.get(operand) {
                    *operand = earlier;
                }
            }
        }
        if constant(i) && !keep.contains(&args[1]) {
            // Match the declared type, opcode and all bits, including NaN
            // payloads and the sign of zero. Only refer to earlier definitions.
            let key = (i.op, args[0], args[2..].to_vec());
            let earlier = *ids.entry(key).or_insert(args[1]);
            if earlier != args[1] {
                aliases.insert(args[1], earlier);
                out.truncate(start);
            }
        }
    }
    let optimized = read(&out)?;
    original.source_sha256 = optimized.source_sha256.clone();
    if original != optimized {
        return Err(Failure::Compiler(
            "graph constant sharing changed the execution plan".into(),
        ));
    }
    Ok(OptimizedSpirv {
        words: out,
        rewrites: aliases.len(),
    })
}
