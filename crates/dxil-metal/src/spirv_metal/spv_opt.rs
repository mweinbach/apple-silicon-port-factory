//! A deliberately small binary pass. Preserve the original instruction
//! encoding, including every entry, interface, specialization and decoration.

use std::collections::{HashMap, HashSet};

use spirv::Op;

use super::{entry_points, spv, ShaderSource};
use crate::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpirvOptimization {
    /// Same byte order, header, IDs and instruction order as the input.
    pub bytes: Vec<u8>,
    pub removed_nops: usize,
    pub removed_dead_instructions: usize,
}

impl SpirvOptimization {
    pub fn changed(&self) -> bool {
        self.removed_nops != 0 || self.removed_dead_instructions != 0
    }
}

/// Remove Nops and unreferenced integer math from an already valid shader.
///
/// Both input and changed output must pass the checked SPIR-V import and Naga
/// IR validation used by [entry_points]. This restricts the accepted subset.
/// Vulkan environment validation remains the caller's responsibility. No
/// Apple tools, external commands, entry selection or specialization run.
/// There is no automatic interception or fallback to the original bytes.
pub fn optimize_spirv(bytes: &[u8]) -> Result<SpirvOptimization, Error> {
    let entries = entry_points(ShaderSource::Spirv(bytes))?;
    let words = spv::words(bytes)?;
    let mut candidates = Vec::new();
    let mut occurrences = HashMap::new();
    let mut remove = HashSet::new();
    for (at, op, w) in spv::instructions(&words) {
        match (op, w) {
            (Some(Op::Nop), [_]) => {
                remove.insert(at);
            }
            // Every operand after the opcode is an ID. No memory, control
            // flow, subgroup, floating point or exceptional operations.
            (
                Some(
                    Op::IAdd
                    | Op::ISub
                    | Op::IMul
                    | Op::BitwiseAnd
                    | Op::BitwiseOr
                    | Op::BitwiseXor,
                ),
                [_, _, id, _, _],
            )
            | (Some(Op::Not | Op::SNegate), [_, _, id, _]) => {
                occurrences.insert(*id, 0usize);
                candidates.push((at, w));
            }
            _ => {}
        }
    }
    let removed_nops = remove.len();
    // Count every potential reference, even in names, decorations, extension
    // operands or later blocks. A literal equal to an ID can only retain extra
    // code. Allocate by candidate count, independent of the module's ID bound.
    if !candidates.is_empty() {
        for (_, _, w) in spv::instructions(&words) {
            for word in &w[1..] {
                if let Some(n) = occurrences.get_mut(word) {
                    *n += 1;
                }
            }
        }
        for (at, w) in candidates.into_iter().rev() {
            // The only occurrence is the result definition itself. Deleting
            // this instruction can expose dead operands earlier in the block.
            if occurrences[&w[2]] == 1 {
                remove.insert(at);
                for word in &w[1..] {
                    if let Some(n) = occurrences.get_mut(word) {
                        *n -= 1;
                    }
                }
            }
        }
    }
    let mut output = bytes[..20].to_vec();
    for (at, _, w) in spv::instructions(&words) {
        if !remove.contains(&at) {
            output.extend_from_slice(&bytes[at * 4..(at + w.len()) * 4]);
        }
    }
    if !remove.is_empty() && entry_points(ShaderSource::Spirv(&output))? != entries {
        return Err(Error::InvalidInput(
            "SPIR-V cleanup changed the entry interface".into(),
        ));
    }
    Ok(SpirvOptimization {
        bytes: output,
        removed_nops,
        removed_dead_instructions: remove.len() - removed_nops,
    })
}
