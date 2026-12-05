//! Optional binary cleanup for checked SPIR-V. Keep the original header,
//! entry interfaces, specialization, instruction order and retained IDs.
//! Sharing is limited to address arithmetic. No memory access is moved,
//! merged or deleted.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use spirv::Op;

use super::{entry_points, spv, ShaderSource};
use crate::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpirvOptimization {
    /// Same byte order as the original.
    pub bytes: Vec<u8>,
    pub removed_nops: usize,
    /// Includes redundant address calculations made dead by redirecting all
    /// of their uses to an identical earlier calculation in the same block.
    pub removed_dead_instructions: usize,
}

impl SpirvOptimization {
    pub fn changed(&self) -> bool {
        self.removed_nops != 0 || self.removed_dead_instructions != 0
    }
}

fn chain(op: Option<Op>) -> bool {
    matches!(op, Some(Op::AccessChain | Op::InBoundsAccessChain))
}

/// Positions in the complete instruction, including the opcode word. Unknown
/// operands are barriers to sharing an ID, even if they are only literals.
fn pointers(op: Option<Op>) -> Range<usize> {
    match op {
        Some(Op::Load | Op::AccessChain | Op::InBoundsAccessChain | Op::ArrayLength) => 3..4,
        Some(Op::Store) => 1..2,
        Some(Op::CopyMemory) => 1..3,
        _ => 0..0,
    }
}

/// Access chains compute addresses from SSA operands. The pointee can change
/// between two instructions, so share only the pointer itself. Keep decorated
/// IDs (including NonUniform), names, escapes, other blocks' definitions and
/// every operand we cannot classify. Even the in-bounds promise must match.
fn redundant_addresses(words: &[u32]) -> HashMap<u32, u32> {
    let mut eligible: HashSet<_> = spv::instructions(words)
        .filter(|(_, op, w)| chain(*op) && w.len() >= 4)
        .map(|(_, _, w)| w[2])
        .collect();
    if eligible.is_empty() {
        return HashMap::new();
    }
    for (_, op, w) in spv::instructions(words) {
        let uses = pointers(op);
        for (i, id) in w.iter().enumerate().skip(1) {
            if !(uses.contains(&i) || (chain(op) && i == 2)) {
                eligible.remove(id);
            }
        }
    }
    let mut aliases = HashMap::new();
    let mut block = HashMap::new();
    for (_, op, w) in spv::instructions(words) {
        if matches!(op, Some(Op::Label | Op::FunctionEnd)) {
            block.clear();
        }
        if !chain(op) || w.len() < 4 || !eligible.contains(&w[2]) {
            continue;
        }
        let base = aliases.get(&w[3]).copied().unwrap_or(w[3]);
        let key = (w[0], w[1], base, &w[4..]);
        let first = *block.entry(key).or_insert(w[2]);
        if first != w[2] {
            aliases.insert(w[2], first);
        }
    }
    aliases
}

fn removable(op: Option<Op>, w: &[u32]) -> bool {
    // Pure SSA operations only. In particular a load with an unused result
    // still executes. No floating-point arithmetic or control-flow changes.
    match op {
        Some(Op::IAdd | Op::ISub | Op::IMul | Op::BitwiseAnd | Op::BitwiseOr | Op::BitwiseXor) => {
            w.len() == 5
        }
        Some(Op::Not | Op::SNegate | Op::Transpose | Op::CopyObject | Op::CopyLogical) => {
            w.len() == 4
        }
        Some(
            Op::CompositeConstruct
            | Op::CompositeExtract
            | Op::CompositeInsert
            | Op::VectorExtractDynamic
            | Op::VectorInsertDynamic
            | Op::VectorShuffle
            | Op::AccessChain
            | Op::InBoundsAccessChain,
        ) => w.len() >= 3,
        _ => false,
    }
}

/// Count every potential reference, even names, decorations, literal
/// indices, extension operands and uses in other blocks. Allocate by actual
/// candidate count, independent of the declared ID bound.
fn dead(words: &[u32]) -> HashSet<usize> {
    let mut candidates = Vec::new();
    let mut occurrences = HashMap::new();
    for (at, op, w) in spv::instructions(words) {
        if removable(op, w) {
            occurrences.insert(w[2], 0usize);
            candidates.push((at, w));
        }
    }
    let mut remove = HashSet::new();
    if !candidates.is_empty() {
        for (_, _, w) in spv::instructions(words) {
            for word in &w[1..] {
                if let Some(n) = occurrences.get_mut(word) {
                    *n += 1;
                }
            }
        }
        for (at, w) in candidates.into_iter().rev() {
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
    remove
}

/// Remove Nops and unused integer, aggregate and address operations from
/// already valid SPIR-V. Redirect known pointer operands of duplicate access
/// chains within a basic block. Specialization stays in the original module.
///
/// Both input and changed output must pass the checked import and Naga IR
/// validation used by [entry_points]. Vulkan environment validation remains
/// the caller's responsibility. No Apple tools or external commands run.
pub fn optimize_spirv(bytes: &[u8]) -> Result<SpirvOptimization, Error> {
    let entries = entry_points(ShaderSource::Spirv(bytes))?;
    let mut words = spv::words(bytes)?;
    let mut removed_nops = 0;
    let mut removed_dead_instructions = 0;
    loop {
        let aliases = redundant_addresses(&words);
        // A canonical address that used to be dead can gain new references.
        // Count potential references on the rewritten words in that case.
        let remove = if aliases.is_empty() {
            dead(&words)
        } else {
            HashSet::new()
        };
        let mut next = words[..5].to_vec();
        for (at, op, w) in spv::instructions(&words) {
            if op == Some(Op::Nop) {
                removed_nops += 1;
                continue;
            }
            if (chain(op) && w.get(2).is_some_and(|id| aliases.contains_key(id)))
                || remove.contains(&at)
            {
                removed_dead_instructions += 1;
                continue;
            }
            let start = next.len();
            next.extend_from_slice(w);
            for i in pointers(op).filter(|&i| i < w.len()) {
                if let Some(&id) = aliases.get(&w[i]) {
                    next[start + i] = id;
                }
            }
        }
        // Removing an instruction can free another ID previously retained
        // by an ambiguous literal. Each non-final iteration strictly shrinks.
        if next.len() == words.len() {
            break;
        }
        words = next;
    }
    let output = if bytes[..4] == spirv::MAGIC_NUMBER.to_le_bytes() {
        words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
    } else {
        words
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>()
    };
    if (removed_nops != 0 || removed_dead_instructions != 0)
        && entry_points(ShaderSource::Spirv(&output))? != entries
    {
        return Err(Error::InvalidInput(
            "SPIR-V cleanup changed the entry interface".into(),
        ));
    }
    Ok(SpirvOptimization {
        bytes: output,
        removed_nops,
        removed_dead_instructions,
    })
}
