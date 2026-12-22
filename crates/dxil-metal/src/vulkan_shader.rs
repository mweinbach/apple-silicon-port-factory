//! In-memory shader processing for the Windows Vulkan bridge.
//!
//! The SPIR-V path preserves the whole module, including every entry, interface,
//! specialization instruction and externally visible memory operation. It assumes Vulkan-valid input.
//! The stricter MSL path needs the *pipeline's* binding plan. MoltenVK still owns
//! Vulkan objects, compilation of MSL and all command encoding. Neither path uses
//! the offline Direct3D cache or invokes a tool.

use crate::spirv_metal::{SpirvHeader, SPIRV_MAGIC_LE};
use crate::ShaderStage;
use spirv::{ExecutionModel, Op};
use std::collections::{HashMap, HashSet};

mod direct;
mod msl;
pub mod program;
mod request;
mod shared_msl;
pub use direct::{compile_program, driver_bindings};
pub use msl::{compile_moltenvk_msl, Buffer, BufferKind, MoltenVkLayout, MoltenVkMsl};
pub use request::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Invalid(String),
    Unsupported(String),
    Compiler(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid input: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported: {s}"),
            Self::Compiler(s) => write!(f, "compiler error: {s}"),
        }
    }
}

impl std::error::Error for Failure {}

#[derive(Debug)]
pub struct OptimizedSpirv {
    pub words: Vec<u32>,
    /// Zero means the requested entry was checked and the module is byte-identical.
    pub rewrites: usize,
}

#[derive(Clone, Copy)]
struct Instruction<'a> {
    op: Option<Op>,
    words: &'a [u32],
}

impl Instruction<'_> {
    fn args(&self) -> &[u32] {
        &self.words[1..]
    }
}

fn instructions(words: &[u32]) -> Result<Vec<Instruction<'_>>, Failure> {
    if words.first() != Some(&SPIRV_MAGIC_LE) {
        return Err(Failure::Unsupported("expected Vulkan SPIR-V".into()));
    }
    let header: Vec<u8> = words.iter().take(5).flat_map(|w| w.to_le_bytes()).collect();
    if SpirvHeader::parse(&header).is_none() {
        return Err(Failure::Invalid("SPIR-V header".into()));
    }
    let mut result = Vec::new();
    let mut offset = 5;
    while let Some(&first) = words.get(offset) {
        let len = (first >> 16) as usize;
        if len == 0 || len > words.len() - offset {
            return Err(Failure::Invalid(format!(
                "instruction length {len} at word {offset}"
            )));
        }
        result.push(Instruction {
            op: Op::from_u32(first & 0xffff),
            words: &words[offset..offset + len],
        });
        offset += len;
    }
    Ok(result)
}

fn opcode(op: Op, words: u32) -> u32 {
    (words << 16) | op as u32
}

// A new constant can be shared by rewrites, including ones in other entries.
// Insert it after the unsigned type, keeping line markers attached to functions.
#[derive(Default)]
struct Constants {
    bound: u32,
    ids: HashMap<(u32, u32), u32>,
    declarations: Vec<u32>,
}

impl Constants {
    fn id(&mut self, ty: u32, value: u32) -> Result<u32, Failure> {
        if let Some(&old) = self.ids.get(&(ty, value)) {
            return Ok(old);
        }
        if self.bound >= 0x003f_ffff {
            return Err(Failure::Unsupported("SPIR-V ID bound exhausted".into()));
        }
        let new = self.bound;
        self.bound += 1;
        self.declarations
            .extend([opcode(Op::Constant, 4), ty, new, value]);
        self.ids.insert((ty, value), new);
        Ok(new)
    }
}

fn fold(op: Op, x: u32, y: u32) -> Option<u32> {
    match op {
        Op::IAdd => Some(x.wrapping_add(y)),
        Op::ISub => Some(x.wrapping_sub(y)),
        Op::IMul => Some(x.wrapping_mul(y)),
        Op::UDiv => x.checked_div(y),
        Op::UMod => x.checked_rem(y),
        Op::BitwiseAnd => Some(x & y),
        Op::BitwiseOr => Some(x | y),
        Op::BitwiseXor => Some(x ^ y),
        _ => None,
    }
}

fn reduce(op: Op, rhs: u32) -> Option<(Op, u32)> {
    if !rhs.is_power_of_two() {
        return None;
    }
    match op {
        Op::UDiv => Some((Op::ShiftRightLogical, rhs.trailing_zeros())),
        Op::UMod => Some((Op::BitwiseAnd, rhs - 1)),
        Op::IMul => Some((Op::ShiftLeftLogical, rhs.trailing_zeros())),
        _ => None,
    }
}

// Consider only non-escaping Function variables. A matching *word* in any
// other position (including an unknown instruction, decoration, pointer use
// or a load/store with memory operands) excludes the variable. Literal/ID
// collisions can therefore only lose an optimization. No alias speculation.
fn private_locals(insts: &[Instruction<'_>]) -> HashSet<u32> {
    let mut locals: HashSet<_> = insts
        .iter()
        .filter_map(|i| match (i.op, i.args()) {
            (Some(Op::Variable), [_, id, storage, ..])
                if *storage == spirv::StorageClass::Function as u32 =>
            {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    if locals.is_empty() {
        return locals;
    }
    for i in insts {
        let allowed = match (i.op, i.args()) {
            (Some(Op::Variable), _) => Some(1),
            (Some(Op::Load), [_, _, _]) => Some(2),
            (Some(Op::Store), [_, _]) | (Some(Op::Name), _) => Some(0),
            _ => None,
        };
        for (index, word) in i.args().iter().enumerate() {
            if Some(index) != allowed {
                locals.remove(word);
            }
        }
    }
    locals
}

/// Reuse identical reads of non-escaping function locals within a basic block,
/// fold exact scalar u32 arithmetic and reduce power-of-two operations. Assume
/// Vulkan-valid input. Check framing and entry identity, not full validity.
/// Function result IDs stay in place. Unknown operands, debug references, other entries,
/// externally visible memory and synchronization survive. The default value
/// of an OpSpecConstant is never treated as a known constant.
pub fn optimize_spirv(
    words: &[u32],
    stage: ShaderStage,
    entry: &str,
) -> Result<OptimizedSpirv, Failure> {
    // The bridge only supplies layouts for these stages. Offline optimization
    // has no such restriction and grants no permission to dispatch a module.
    let model = match stage {
        ShaderStage::Compute => ExecutionModel::GLCompute,
        ShaderStage::Vertex => ExecutionModel::Vertex,
        ShaderStage::Fragment => ExecutionModel::Fragment,
        _ => return Err(Failure::Unsupported(format!("{stage:?} stage"))),
    };
    optimize_entry(words, Some(model), entry)
}

/// Check the requested declaration, then optimize the whole Vulkan module.
/// Pass `None` for an ARM graph. As with [`optimize_spirv`], validate the
/// input and output separately under the application's Vulkan features.
pub fn optimize_entry(
    words: &[u32],
    model: Option<ExecutionModel>,
    entry: &str,
) -> Result<OptimizedSpirv, Failure> {
    optimize(words, Some((model, entry)))
}

/// Optimize all declared functions together or intern equal constants in
/// one supported ARM graph. The output retains the original entry list.
pub fn optimize_module(words: &[u32]) -> Result<OptimizedSpirv, Failure> {
    optimize(words, None)
}

fn optimize(
    words: &[u32],
    requested: Option<(Option<ExecutionModel>, &str)>,
) -> Result<OptimizedSpirv, Failure> {
    let insts = instructions(words)?;
    let entries = program::declarations(&insts, words[3])?;
    if let Some((model, name)) = requested {
        if !entries.iter().any(|(m, _, n)| *m == model && n == name) {
            return Err(Failure::Invalid(format!(
                "missing {model:?} entry {name:?}"
            )));
        }
    }
    if let [(None, _, name)] = entries.as_slice() {
        return program::tensor::optimize(words, &insts, name);
    }
    if entries.is_empty()
        || !insts.iter().any(|i| i.op == Some(Op::MemoryModel))
        || !insts.iter().any(|i| i.op == Some(Op::FunctionEnd))
    {
        return Err(Failure::Invalid("missing module or entry".into()));
    }
    let functions: HashSet<u32> = insts
        .iter()
        .filter_map(|i| match (i.op, i.args()) {
            (Some(Op::Function), [_, id, _, _]) => Some(*id),
            _ => None,
        })
        .collect();
    for (model, id, name) in entries {
        use ExecutionModel::*;
        if !matches!(
            model,
            Some(
                Vertex
                    | TessellationControl
                    | TessellationEvaluation
                    | Geometry
                    | Fragment
                    | GLCompute
                    | TaskEXT
                    | MeshEXT
                    | TaskNV
                    | MeshNV
                    | RayGenerationKHR
                    | IntersectionKHR
                    | AnyHitKHR
                    | ClosestHitKHR
                    | MissKHR
                    | CallableKHR
            )
        ) {
            return Err(Failure::Unsupported(format!("execution model {model:?}")));
        }
        if !functions.contains(&id) {
            return Err(Failure::Invalid(format!(
                "missing function for {model:?} entry {name:?}"
            )));
        }
    }
    optimize_functions(words, insts)
}

fn optimize_functions(
    words: &[u32],
    insts: Vec<Instruction<'_>>,
) -> Result<OptimizedSpirv, Failure> {
    let locals = private_locals(&insts);
    let mut decorated = HashSet::new();
    let mut uint = HashSet::new();
    let mut copyable = HashSet::new();
    for i in &insts {
        match (i.op, i.args()) {
            (Some(Op::Decorate | Op::DecorateId | Op::DecorateString), [id, ..]) => {
                decorated.insert(*id);
            }
            (Some(Op::GroupDecorate), [_, ids @ ..]) => decorated.extend(ids),
            (Some(Op::TypeInt), [id, 32, signed]) => {
                if *signed == 0 {
                    uint.insert(*id);
                }
                copyable.insert(*id);
            }
            (Some(Op::TypeFloat), [id, 32]) | (Some(Op::TypeBool), [id]) => {
                copyable.insert(*id);
            }
            (Some(Op::TypeVector), [id, component, _]) if copyable.contains(component) => {
                copyable.insert(*id);
            }
            _ => {}
        }
    }

    let mut loads = HashMap::new();
    let mut types = HashMap::new();
    let mut literals = HashMap::new();
    let mut constants = Constants {
        bound: words[3],
        ..Default::default()
    };
    let mut out = Vec::with_capacity(words.len());
    out.extend_from_slice(&words[..5]);
    let mut insert_at = 5;
    let mut rewrites = 0;
    for i in insts {
        let Some(op) = i.op else {
            out.extend_from_slice(i.words);
            continue;
        };
        match (op, i.args()) {
            (Op::TypeInt, [_, 32, 0]) => insert_at = out.len() + i.words.len(),
            (Op::Label | Op::FunctionCall | Op::ControlBarrier | Op::MemoryBarrier, _) => {
                loads.clear()
            }
            (Op::Store, [ptr, _]) => {
                loads.remove(ptr);
            }
            (Op::Load, [ty, id, ptr])
                if locals.contains(ptr) && copyable.contains(ty) && !decorated.contains(id) =>
            {
                if let Some(&(_, previous)) =
                    loads.get(ptr).filter(|(previous_ty, _)| previous_ty == ty)
                {
                    out.extend([opcode(Op::CopyObject, 4), *ty, *id, previous]);
                    // Keep integer type facts for subsequent arithmetic.
                    if uint.contains(ty) {
                        types.insert(*id, *ty);
                    }
                    rewrites += 1;
                    continue;
                }
                loads.insert(*ptr, (*ty, *id));
            }
            _ => {}
        }
        let binary = matches!(
            op,
            Op::IAdd
                | Op::ISub
                | Op::IMul
                | Op::UDiv
                | Op::UMod
                | Op::BitwiseAnd
                | Op::BitwiseOr
                | Op::BitwiseXor
        );
        // Some SPIR-V integer operations allow different signedness. Require
        // exact known types before emitting OpCopyObject or logical shifts.
        if (binary
            || matches!(
                op,
                Op::Constant
                    | Op::Load
                    | Op::CompositeExtract
                    | Op::CopyObject
                    | Op::FunctionParameter
                    | Op::Phi
                    | Op::Select
                    | Op::Bitcast
                    | Op::UConvert
                    | Op::ShiftLeftLogical
                    | Op::ShiftRightLogical
            ))
            && i.words.len() >= 3
            && uint.contains(&i.words[1])
            && !decorated.contains(&i.words[2])
        {
            types.insert(i.words[2], i.words[1]);
        }
        if let (Op::Constant, &[ty, id, value]) = (op, i.args()) {
            if types.get(&id) == Some(&ty) {
                literals.insert(id, value);
                constants.ids.insert((ty, value), id);
            }
        }
        if let &[ty, id, lhs, rhs] = i.args() {
            if binary && [id, lhs, rhs].iter().all(|key| types.get(key) == Some(&ty)) {
                if let Some(&y) = literals.get(&rhs) {
                    if let Some(value) = literals.get(&lhs).and_then(|&x| fold(op, x, y)) {
                        out.extend([opcode(Op::CopyObject, 4), ty, id, constants.id(ty, value)?]);
                        literals.insert(id, value);
                        rewrites += 1;
                        continue;
                    }
                    if let Some((new_op, literal)) = reduce(op, y) {
                        out.extend([opcode(new_op, 5), ty, id, lhs, constants.id(ty, literal)?]);
                        rewrites += 1;
                        continue;
                    }
                }
            }
        }
        out.extend_from_slice(i.words);
    }
    out.splice(insert_at..insert_at, constants.declarations);
    out[3] = constants.bound;
    Ok(OptimizedSpirv {
        words: out,
        rewrites,
    })
}

#[cfg(test)]
mod tests;
