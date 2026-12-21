//! Check the instruction framing and inputs that the pinned importer ignores
//! or cannot represent. This complements full Naga IR validation. Vulkan
//! environment validation still belongs to SPIRV-Tools or the Vulkan caller.

pub(super) mod arithmetic;
pub(super) mod barycentric;
pub(super) mod combined;
mod derivatives;
pub(super) mod edit;
pub(super) mod exchange;
mod features;
mod formatless;
mod interface;
mod interface_blocks;
pub(super) mod layout;
pub(super) mod logical;
pub(super) mod push;
pub(super) mod specialize;

pub(super) use specialize::Frozen;

use std::collections::{BTreeMap, BTreeSet};

use spirv::{Decoration as D, ExecutionMode, MemorySemantics as Sem, Op, Scope};

use super::{bindings::SplitBindings, extensions, unsupported, ShaderOptions, SpirvHeader};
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
    check_framing(&words)?;
    Ok(words)
}

fn check_framing(words: &[u32]) -> Result<(), Error> {
    if words.len() < 5
        || words[0] != spirv::MAGIC_NUMBER
        || !(1..=super::MAX_ID_BOUND).contains(&words[3])
    {
        return Err(invalid("bad normalized header"));
    }
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        if n == 0 || n > words.len() - at {
            return Err(invalid(format!("bad instruction length {n} at word {at}")));
        }
        at += n;
    }
    Ok(())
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
        | D::PerPrimitiveEXT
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

// The pinned SPIR-V reader warns and skips unknown image operands. Reject
// them before import so offsets, mip selection and memory flags cannot vanish.
fn check_image(op: Op, w: &[u32], at: usize, zero_lod: &BTreeSet<u32>) -> Result<(), Error> {
    use spirv::ImageOperands as I;
    let (index, allowed, explicit_lod) = match op {
        Op::ImageWrite => (4, I::empty(), false),
        Op::ImageRead | Op::ImageFetch => (5, I::LOD | I::SAMPLE, false),
        Op::ImageGather | Op::ImageDrefGather => (6, I::CONST_OFFSET, false),
        Op::ImageSampleImplicitLod | Op::ImageSampleProjImplicitLod => {
            (5, I::BIAS | I::CONST_OFFSET, false)
        }
        Op::ImageSampleDrefImplicitLod | Op::ImageSampleProjDrefImplicitLod => {
            (6, I::BIAS | I::CONST_OFFSET, false)
        }
        Op::ImageSampleExplicitLod | Op::ImageSampleProjExplicitLod => {
            (5, I::LOD | I::GRAD | I::CONST_OFFSET, true)
        }
        // Naga represents an explicit comparison as level zero. Check
        // the actual specialized scalar before handing it to the reader.
        Op::ImageSampleDrefExplicitLod | Op::ImageSampleProjDrefExplicitLod => {
            if !w.get(7).is_some_and(|id| zero_lod.contains(id)) {
                return Err(unsupported(format!(
                    "SPIR-V {op:?} at word {at}: comparison LOD must be constant zero"
                )));
            }
            (6, I::LOD | I::CONST_OFFSET, true)
        }
        _ => return Ok(()),
    };
    let bits = w.get(index).copied().unwrap_or(0);
    if bits & !allowed.bits() != 0 {
        return Err(unsupported(format!(
            "SPIR-V {op:?} image operands {bits:#x} at word {at}"
        )));
    }
    let mask = I::from_bits_truncate(bits);
    // Each supported bit consumes one ID except Grad, which consumes two.
    let count = bits.count_ones() as usize + usize::from(mask.contains(I::GRAD));
    if w.len() != index + usize::from(w.len() > index) + count
        || (explicit_lod && mask.contains(I::LOD) == mask.contains(I::GRAD))
    {
        return Err(invalid(format!(
            "malformed {op:?} image operands at word {at}"
        )));
    }
    Ok(())
}

#[derive(Default)]
struct Scalars {
    types: BTreeSet<u32>,
    literals: BTreeMap<u32, u32>,
}

impl Scalars {
    fn literal(&self, id: u32) -> Result<u32, Error> {
        self.literals.get(&id).copied().ok_or_else(|| {
            unsupported(format!(
                "expected ordinary 32-bit SPIR-V integer constant %{id}"
            ))
        })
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
                if w.iter().skip(i).any(|&mask| mask != 0) {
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
            // Naga's MSL helper performs a single weak compare/exchange. SPIR-V's
            // strong operation must retry spurious failures.
            Op::AtomicCompareExchange => {
                return Err(unsupported(format!(
                    "SPIR-V AtomicCompareExchange at word {at} requires strong compare/exchange"
                )))
            }
            // Naga drops memory-order operands on atomics. Its MSL atomics are relaxed.
            Op::AtomicLoad
            | Op::AtomicStore
            | Op::AtomicExchange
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

pub(super) struct Imported {
    pub module: naga::Module,
    pub caps: Vec<u32>,
    pub frozen: Vec<Frozen>,
    pub barycentric: BTreeMap<String, u32>,
    pub notes: Vec<String>,
    pub split: SplitBindings,
    pub extensions: Vec<Box<dyn extensions::Extension>>,
}

impl From<naga::Module> for Imported {
    fn from(module: naga::Module) -> Self {
        Self {
            module,
            caps: Vec::new(),
            frozen: Vec::new(),
            barycentric: BTreeMap::new(),
            notes: Vec::new(),
            split: SplitBindings::default(),
            extensions: Vec::new(),
        }
    }
}

/// Resolve workgroup dimensions for Naga, which reads literal LocalSize.
/// Resolve specializations before building array types and entry interfaces.
pub(super) fn import(bytes: &[u8], options: &ShaderOptions) -> Result<Imported, Error> {
    parse(bytes, options, true)
}

// Inventory can still report resources for modules that cannot be emitted as
// MSL. Never use this permissive route to compile.
pub(super) fn inspect(bytes: &[u8]) -> Result<Imported, Error> {
    parse(bytes, &ShaderOptions::default(), false)
}

fn parse(bytes: &[u8], options: &ShaderOptions, strict: bool) -> Result<Imported, Error> {
    let mut words = words(bytes)?;
    let values = &options.constants;
    // Preserve the declarations from the original even when a lowering
    // implements an operation outside Naga's native capability vocabulary.
    let caps = instructions(&words)
        .filter_map(|(_, op, w)| match (op, w) {
            (Some(Op::Capability), [_, cap]) => Some(*cap),
            _ => None,
        })
        .collect();
    let mut extensions = if strict {
        extensions::lower(&mut words, values, &options.input_attachments)?
    } else {
        Vec::new()
    };
    check_framing(&words)?;
    let mut notes = Vec::new();
    let frozen = specialize::freeze(&mut words, values)?;
    if strict {
        exchange::lower(&mut words, &mut extensions)?;
        derivatives::lower(&mut words, &mut extensions)?;
        formatless::lower(&mut words, &mut extensions)?;
    }
    push::lower(&mut words, &mut notes)?;
    notes.extend(features::lower(&mut words)?);
    logical::lower(&mut words)?;
    arithmetic::lower(&mut words)?;
    let pairs = extensions.iter().flat_map(|e| e.paired_samplers()).copied();
    let split = combined::lower(&mut words, pairs)?;
    let mut scalars = Scalars::default();
    let mut floats = BTreeSet::new();
    let mut zero_lod = BTreeSet::new();
    let mut shader = false;
    let mut entries = BTreeSet::new();
    let mut memory_model = false;
    let mut builtin_id = None;
    let mut vec3 = BTreeMap::new();
    let mut builtin = None;
    for (at, op, w) in instructions(&words) {
        let malformed = || invalid(format!("malformed {op:?} at word {at}"));
        match (op, w) {
            (Some(Op::Capability), [_, cap]) => {
                shader |= *cap == spirv::Capability::Shader as u32
                    || *cap == spirv::Capability::MeshShadingEXT as u32;
            }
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
                Some(D::BuiltIn) if rest == [spirv::BuiltIn::WorkgroupSize as u32] => {
                    if builtin_id.is_some() {
                        return Err(unsupported("multiple SPIR-V WorkgroupSize builtins"));
                    }
                    builtin_id = Some(*id);
                }
                _ => {}
            },
            (Some(Op::MemberDecorate), [_, _, _, kind, ..]) => {
                if strict && decoration(*kind, at)? == D::Coherent {
                    return Err(unsupported(format!(
                        "SPIR-V member Coherent decoration at word {at}"
                    )));
                }
            }
            (Some(Op::TypeFloat), [_, id, 32]) => {
                floats.insert(*id);
            }
            (Some(Op::Constant), [_, ty, id, 0 | 0x8000_0000])
            | (Some(Op::ConstantNull), [_, ty, id])
                if floats.contains(ty) =>
            {
                zero_lod.insert(*id);
            }
            (Some(Op::TypeInt), [_, id, 32, _]) => {
                scalars.types.insert(*id);
            }
            (Some(Op::TypeVector), [_, id, ty, 3]) if scalars.types.contains(ty) => {
                vec3.insert(*id, *ty);
            }
            (Some(Op::Constant), [_, ty, id, v]) if scalars.types.contains(ty) => {
                scalars.literals.insert(*id, *v);
            }
            (Some(Op::ConstantComposite), [_, ty, id, x, y, z]) if Some(*id) == builtin_id => {
                vec3.get(ty).ok_or_else(|| {
                    invalid("expected a three-component 32-bit integer WorkgroupSize")
                })?;
                let size = [
                    scalars.literal(*x)?,
                    scalars.literal(*y)?,
                    scalars.literal(*z)?,
                ];
                builtin = Some(size);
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
    if !memory_model || !shader || entries.is_empty() {
        return Err(invalid(
            "expected Shader capability, memory model and at least one entry point",
        ));
    }
    if builtin_id.is_some() && builtin.is_none() {
        return Err(unsupported(
            "SPIR-V WorkgroupSize requires a three-scalar constant composite",
        ));
    }
    let mut normalized = words[..5].to_vec();
    let mut sized = BTreeSet::new();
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
            if !entries.contains(&id) || !sized.insert(id) {
                return Err(invalid(format!(
                    "duplicate or unknown workgroup entry %{id} at word {at}"
                )));
            }
            let size = if let Some(size) = builtin {
                size
            } else if op == Op::ExecutionModeId {
                [
                    scalars.literal(x)?,
                    scalars.literal(y)?,
                    scalars.literal(z)?,
                ]
            } else {
                [x, y, z]
            };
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
            check_image(op, w, at, &zero_lod)?;
        }
        normalized.extend_from_slice(w);
    }
    if strict {
        interface_blocks::check_offsets(&normalized)?;
        layout::lower(&mut normalized)?;
    }
    interface_blocks::for_reader(&mut normalized)?;
    let options = naga::front::spv::Options {
        adjust_coordinate_space: options.flip_spirv_y,
        strict_capabilities: strict,
        block_ctx_dump_prefix: None,
    };
    let mut module = naga::front::spv::Frontend::new(normalized.into_iter(), &options)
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
    // Vulkan's WorkgroupSize builtin takes precedence even when no execution
    // mode is present. Naga otherwise leaves that entry's size at zero.
    if let Some(size) = builtin {
        for ep in &mut module.entry_points {
            if ep.stage == naga::ShaderStage::Compute {
                ep.workgroup_size = size;
            }
        }
    }
    for (_, var) in module.global_variables.iter_mut() {
        if let Some(rb) = var.binding {
            if let Some(original) = split.0.get(&rb) {
                var.name.get_or_insert_with(|| {
                    format!("set{}_binding{}", original.group, original.binding)
                });
            }
        }
    }
    for extension in &extensions {
        extension.after_import(&mut module)?;
    }
    interface::lower(&mut module)?;
    let barycentric = barycentric::lower(&mut module)?;
    features::storage(&mut module)?;
    Ok(Imported {
        barycentric,
        notes,
        module,
        caps,
        frozen,
        split,
        extensions,
    })
}
