//! Check the instruction framing and inputs that the pinned importer ignores
//! or cannot represent. This complements full Naga IR validation. Vulkan
//! environment validation still belongs to SPIRV-Tools or the Vulkan caller.

use std::collections::{BTreeMap, BTreeSet};

use spirv::{Decoration as D, ExecutionMode, MemorySemantics as Sem, Op, Scope};

use super::{unsupported, SpirvHeader};
use crate::Error;

fn invalid(message: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPIR-V: {message}"))
}

pub(super) fn words(bytes: &[u8]) -> Result<Vec<u32>, Error> {
    let header = SpirvHeader::parse(bytes)
        .ok_or_else(|| invalid("invalid header, version, length or endianness"))?;
    let read = if header.big_endian {
        u32::from_be_bytes
    } else {
        u32::from_le_bytes
    };
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|b| read(b.try_into().unwrap()))
        .collect();
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        if n == 0 || n > words.len() - at {
            return Err(invalid(format!("bad instruction length {n} at word {at}")));
        }
        at += n;
    }
    Ok(words)
}

/// Only call on the output of words(), which has already checked all lengths.
pub(super) fn instructions(words: &[u32]) -> impl Iterator<Item = (usize, Option<Op>, &[u32])> {
    let mut at = 5;
    std::iter::from_fn(move || {
        let first = *words.get(at)?;
        let start = at;
        at += (first >> 16) as usize;
        Some((start, Op::from_u32(first & 0xffff), &words[start..at]))
    })
}

// Naga logs and continues for unrecognized decorations. Accept its supported
// layout/interpolation set plus hints that are safe to leave unused. In particular,
// do not drop component packing, nonuniform indexing or FP constraints.
fn decoration(word: u32, at: usize) -> Result<D, Error> {
    let d = D::from_u32(word)
        .ok_or_else(|| unsupported(format!("SPIR-V decoration {word} at word {at}")))?;
    match d {
        D::BuiltIn
        | D::Location
        | D::Index
        | D::DescriptorSet
        | D::Binding
        | D::Block
        | D::BufferBlock
        | D::Offset
        | D::ArrayStride
        | D::MatrixStride
        | D::Invariant
        | D::NoPerspective
        | D::Flat
        | D::PerVertexKHR
        | D::Centroid
        | D::Sample
        | D::NonReadable
        | D::NonWritable
        | D::Coherent
        | D::ColMajor
        | D::RowMajor
        | D::SpecId
        | D::RelaxedPrecision
        | D::Restrict
        | D::NoSignedWrap
        | D::NoUnsignedWrap => Ok(d),
        _ => Err(unsupported(format!("SPIR-V decoration {d:?} at word {at}"))),
    }
}

#[derive(Default)]
struct Scalars {
    types: BTreeSet<u32>,
    literals: BTreeMap<u32, u32>,
    defaults: BTreeMap<u32, u32>,
    spec_ids: BTreeMap<u32, u32>,
}

impl Scalars {
    fn literal(&self, id: u32) -> Result<u32, Error> {
        self.literals.get(&id).copied().ok_or_else(|| {
            unsupported(format!(
                "expected ordinary 32-bit SPIR-V integer constant %{id}"
            ))
        })
    }

    fn dimension(&self, id: u32, values: &BTreeMap<String, f64>) -> Result<u32, Error> {
        if let Some(&default) = self.defaults.get(&id) {
            if let Some(value) = self
                .spec_ids
                .get(&id)
                .and_then(|n| values.get(&n.to_string()))
            {
                // The general override type check also runs before specialization.
                if !value.is_finite()
                    || value.fract() != 0.0
                    || *value < 1.0
                    || *value > u32::MAX as f64
                {
                    return Err(invalid(format!("bad LocalSizeId value {value} for %{id}")));
                }
                return Ok(*value as u32);
            }
            return Ok(default);
        }
        self.literal(id)
    }

    fn check_memory(&self, op: Op, w: &[u32], at: usize) -> Result<(), Error> {
        let bad = || {
            unsupported(format!(
                "SPIR-V {op:?} memory scope, ordering or access at word {at}"
            ))
        };
        let operand = |i| {
            w.get(i)
                .copied()
                .ok_or_else(|| invalid(format!("short {op:?} at word {at}")))
        };
        match op {
            Op::Load | Op::Store | Op::CopyMemory => {
                let i = if op == Op::Load { 4 } else { 3 };
                if w.get(i).is_some_and(|&mask| mask != 0) {
                    return Err(bad());
                }
            }
            Op::ControlBarrier => {
                let exec = self.literal(operand(1)?)?;
                let memory = self.literal(operand(2)?)?;
                let bits = self.literal(operand(3)?)?;
                let allowed = Sem::ACQUIRE_RELEASE
                    | Sem::UNIFORM_MEMORY
                    | Sem::WORKGROUP_MEMORY
                    | Sem::IMAGE_MEMORY;
                if exec != Scope::Workgroup as u32
                    || (bits != 0 && memory != Scope::Workgroup as u32)
                    || bits & !allowed.bits() != 0
                {
                    return Err(bad());
                }
            }
            // Naga drops memory-order operands on atomics. Its MSL atomics are relaxed.
            Op::AtomicLoad
            | Op::AtomicStore
            | Op::AtomicExchange
            | Op::AtomicCompareExchange
            | Op::AtomicIIncrement
            | Op::AtomicIDecrement
            | Op::AtomicIAdd
            | Op::AtomicISub
            | Op::AtomicSMin
            | Op::AtomicUMin
            | Op::AtomicSMax
            | Op::AtomicUMax
            | Op::AtomicAnd
            | Op::AtomicOr
            | Op::AtomicXor
            | Op::AtomicFAddEXT => {
                let scope = if op == Op::AtomicStore { 2 } else { 4 };
                let s = Scope::from_u32(self.literal(operand(scope)?)?);
                if !matches!(s, Some(Scope::Device | Scope::Workgroup))
                    || self.literal(operand(scope + 1)?)? != 0
                    || (op == Op::AtomicCompareExchange && self.literal(operand(scope + 2)?)? != 0)
                {
                    return Err(bad());
                }
            }
            Op::MemoryBarrier => return Err(bad()),
            _ => {}
        }
        Ok(())
    }
}

/// Resolve scalar LocalSizeId operands for Naga, which only accepts literal
/// LocalSize. Keep the constants themselves so arithmetic sees the same overrides.
pub(super) fn import(
    bytes: &[u8],
    flip_y: bool,
    values: &BTreeMap<String, f64>,
) -> Result<(naga::Module, Vec<u32>), Error> {
    parse(bytes, flip_y, values, true)
}

// Inventory can still report resources for modules that cannot be emitted as
// MSL. Never use this permissive route to compile.
pub(super) fn inspect(bytes: &[u8]) -> Result<naga::Module, Error> {
    Ok(parse(bytes, false, &BTreeMap::new(), false)?.0)
}

fn parse(
    bytes: &[u8],
    flip_y: bool,
    values: &BTreeMap<String, f64>,
    strict: bool,
) -> Result<(naga::Module, Vec<u32>), Error> {
    let words = words(bytes)?;
    let mut scalars = Scalars::default();
    let mut caps = Vec::new();
    let mut entries = BTreeSet::new();
    let mut memory_model = false;
    let mut builtin_size = None;
    let mut composites = BTreeMap::new();
    for (at, op, w) in instructions(&words) {
        let malformed = || invalid(format!("malformed {op:?} at word {at}"));
        match (op, w) {
            (Some(Op::Capability), [_, cap]) => caps.push(*cap),
            (Some(Op::MemoryModel), [_, addressing, model]) => {
                if memory_model {
                    return Err(malformed());
                }
                if strict
                    && (*addressing != spirv::AddressingModel::Logical as u32
                        || *model != spirv::MemoryModel::GLSL450 as u32)
                {
                    return Err(unsupported(format!("SPIR-V memory model {addressing}/{model} at word {at}, expected Logical GLSL450")));
                }
                memory_model = true;
            }
            (Some(Op::EntryPoint), [_, _, id, _, ..]) => {
                if *id == 0 || *id >= words[3] {
                    return Err(malformed());
                }
                if !entries.insert(*id) {
                    return Err(unsupported(format!(
                        "multiple SPIR-V entries alias function %{id}"
                    )));
                }
            }
            (Some(Op::Decorate), [_, id, kind, rest @ ..]) => match if strict {
                Some(decoration(*kind, at)?)
            } else {
                D::from_u32(*kind)
            } {
                Some(D::SpecId) => {
                    scalars
                        .spec_ids
                        .insert(*id, *rest.first().ok_or_else(malformed)?);
                }
                Some(D::BuiltIn) if strict && rest == [spirv::BuiltIn::WorkgroupSize as u32] => {
                    if builtin_size.replace(*id).is_some() {
                        return Err(unsupported("multiple SPIR-V WorkgroupSize builtins"));
                    }
                }
                _ => {}
            },
            (Some(Op::MemberDecorate), [_, _, _, kind, ..]) => {
                if strict {
                    decoration(*kind, at)?;
                }
            }
            (Some(Op::TypeInt), [_, id, 32, _]) => {
                scalars.types.insert(*id);
            }
            (Some(Op::Constant), [_, ty, id, v]) if scalars.types.contains(ty) => {
                scalars.literals.insert(*id, *v);
            }
            (Some(Op::SpecConstant), [_, ty, id, v]) if scalars.types.contains(ty) => {
                scalars.defaults.insert(*id, *v);
            }
            (Some(Op::ConstantComposite), [_, _, id, x, y, z]) => {
                composites.insert(*id, [*x, *y, *z]);
            }
            (Some(Op::Nop), [_]) => {}
            (
                Some(
                    Op::Nop
                    | Op::EntryPoint
                    | Op::MemoryModel
                    | Op::Decorate
                    | Op::MemberDecorate
                    | Op::Capability,
                ),
                _,
            ) => return Err(malformed()),
            _ => {}
        }
    }
    if !memory_model || !caps.contains(&(spirv::Capability::Shader as u32)) || entries.is_empty() {
        return Err(invalid(
            "expected Shader capability, memory model and at least one entry point",
        ));
    }
    // WorkgroupSize takes precedence over LocalSize in Vulkan. Do not ignore
    // specialization of the older composite builtin or a conflicting size.
    let builtin_size = if let Some(id) = builtin_size {
        let [x, y, z] = *composites.get(&id).ok_or_else(|| {
            unsupported("specialized or nonliteral SPIR-V WorkgroupSize builtin. Use LocalSizeId")
        })?;
        Some([
            scalars.literal(x)?,
            scalars.literal(y)?,
            scalars.literal(z)?,
        ])
    } else {
        None
    };
    let mut normalized = words[..5].to_vec();
    for (at, op, w) in instructions(&words) {
        let op =
            op.ok_or_else(|| unsupported(format!("SPIR-V opcode {} at word {at}", w[0] & 0xffff)))?;
        if op == Op::Nop {
            continue;
        }
        if op == Op::ExecutionModeId
            || (op == Op::ExecutionMode && w.get(2) == Some(&(ExecutionMode::LocalSize as u32)))
        {
            if op == Op::ExecutionModeId && w.get(2) != Some(&(ExecutionMode::LocalSizeId as u32)) {
                return Err(unsupported(format!(
                    "SPIR-V OpExecutionModeId at word {at}, expected LocalSizeId"
                )));
            }
            let [_, id, _, x, y, z] = *w else {
                return Err(invalid(format!("bad workgroup size at word {at}")));
            };
            let size = if op == Op::ExecutionModeId {
                [
                    scalars.dimension(x, values)?,
                    scalars.dimension(y, values)?,
                    scalars.dimension(z, values)?,
                ]
            } else {
                [x, y, z]
            };
            if builtin_size.is_some_and(|v| v != size) {
                return Err(unsupported(format!(
                    "conflicting SPIR-V WorkgroupSize and LocalSize at word {at}"
                )));
            }
            normalized.extend([
                (6 << 16) | Op::ExecutionMode as u32,
                id,
                ExecutionMode::LocalSize as u32,
            ]);
            normalized.extend(size);
            continue;
        }
        if strict {
            scalars.check_memory(op, w, at)?;
        }
        normalized.extend_from_slice(w);
    }
    let options = naga::front::spv::Options {
        adjust_coordinate_space: flip_y,
        strict_capabilities: strict,
        block_ctx_dump_prefix: None,
    };
    let module = naga::front::spv::Frontend::new(normalized.into_iter(), &options)
        .parse()
        .map_err(|e| {
            use naga::front::spv::Error as E;
            match e {
                E::UnsupportedInstruction(..)
                | E::UnsupportedCapability(_)
                | E::UnknownCapability(_)
                | E::UnsupportedExtension(_)
                | E::UnsupportedExecutionMode(_)
                | E::UnsupportedExecutionModel(_)
                | E::UnsupportedBuiltIn(_)
                | E::UnsupportedStorageClass(_)
                | E::UnsupportedMatrixStride { .. } => unsupported(format!("SPIR-V import: {e}")),
                _ => invalid(format!("import failed: {e}")),
            }
        })?;
    if module.entry_points.len() != entries.len() {
        return Err(invalid("missing entry function"));
    }
    Ok((module, caps))
}
