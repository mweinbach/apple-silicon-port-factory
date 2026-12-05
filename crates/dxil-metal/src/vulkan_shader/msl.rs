//! MoltenVK 1.4 direct-source adapter. Direct modules have no SPIRV-Cross
//! conversion metadata. Accept only interfaces for which no implicit binding,
//! subgroup policy, code injection or cross-stage varying remap is needed.

use super::{instructions, opcode, optimize_spirv, Failure, ShaderStage};
use crate::spirv_metal::{
    translate, BindingOptions, MetalSlot, MslCompileOptions, ShaderCapabilities, ShaderOptions,
    ShaderSource,
};
use naga::{AddressSpace, Binding, TypeInner};
use spirv::{BuiltIn, Decoration, ExecutionMode, Op};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Uniform,
    Storage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    pub set: u32,
    pub binding: u32,
    pub kind: BufferKind,
}

/// Complete stage-visible *discrete* layout in (set, binding) order, including
/// unused bindings. A push range, if present, must start at byte zero. The caller
/// must independently establish the driver version, binding mode and fixed state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MoltenVkLayout {
    pub buffers: Vec<Buffer>,
    pub push_bytes: u32,
}

#[derive(Debug)]
pub struct MoltenVkMsl {
    /// NUL-terminated, word-padded MSL with MVKMSLSPIRVHeader. Pass only
    /// directly to the checked MoltenVK driver, never to a Vulkan loader.
    pub words: Vec<u32>,
    pub metal_entry: String,
    /// Set this with vkSetWorkgroupSizeMVK before compute pipeline creation.
    pub workgroup: Option<[u32; 3]>,
    /// Rewrites by the independent Vulkan binary pass.
    pub rewrites: usize,
    pub removed_nops: usize,
    pub removed_dead_instructions: usize,
    pub optimization: crate::spirv_metal::OptimizationReport,
}

fn supported_decoration(args: &[u32], member: bool) -> bool {
    let Some((&kind, rest)) = args.split_first() else {
        return false;
    };
    match Decoration::from_u32(kind) {
        Some(
            Decoration::Block
            | Decoration::BufferBlock
            | Decoration::NonWritable
            | Decoration::NonReadable
            | Decoration::DescriptorSet
            | Decoration::Binding
            | Decoration::Offset
            | Decoration::ArrayStride
            | Decoration::Location,
        ) => true,
        Some(Decoration::BuiltIn) if !member && rest.len() == 1 => matches!(
            BuiltIn::from_u32(rest[0]),
            Some(
                BuiltIn::GlobalInvocationId
                    | BuiltIn::LocalInvocationId
                    | BuiltIn::LocalInvocationIndex
                    | BuiltIn::WorkgroupId
                    | BuiltIn::WorkgroupSize
            )
        ),
        _ => false,
    }
}

// The driver selects floating-point compiler flags. Only emit f32 literals
// whose payload survives ordinary MSL source conversion and fast math.
fn check_literal(float_type: Option<u32>, ty: u32, bits: u32) -> Result<(), Failure> {
    if Some(ty) == float_type && bits != 0 && !f32::from_bits(bits).is_normal() {
        return Err(Failure::Unsupported(
            "exceptional floating-point literal or specialization".into(),
        ));
    }
    Ok(())
}

// Restrict the input *before* Naga import. An importer can accept and discard
// decorations or execution modes that its IR does not represent. Bake only
// scalar 32-bit constants in a per-pipeline copy, using SpecId, never result ID.
fn specialize(words: &[u32], values: &[(u32, u32)]) -> Result<Vec<u32>, Failure> {
    let mut overrides = HashMap::new();
    for &(id, bits) in values {
        if overrides.insert(id, bits).is_some() {
            return Err(Failure::Invalid(format!("duplicate SpecId {id}")));
        }
    }
    let mut out = words[..5].to_vec();
    let mut spec_ids = HashMap::new();
    let mut scalar_types = Vec::new();
    let mut float_type = None;
    let mut literals = HashMap::new();
    let mut local_size = None;
    let mut builtin_size = None;
    let mut composite_size = None;
    for inst in instructions(words)? {
        let Some(op) = inst.op else {
            return Err(Failure::Unsupported(format!(
                "MSL opcode {}",
                inst.words[0] & 0xffff
            )));
        };
        let allowed = match (op, inst.args()) {
            (Op::Capability, [1]) | (Op::MemoryModel, [0, 1]) => true,
            (Op::ExecutionMode, [_, mode, x, y, z]) if *mode == ExecutionMode::LocalSize as u32 => {
                local_size = Some([*x, *y, *z]);
                true
            }
            (Op::ExecutionMode, [_, mode]) => *mode == ExecutionMode::OriginUpperLeft as u32,
            (Op::Decorate, [id, dec, spec]) if *dec == Decoration::SpecId as u32 => {
                spec_ids.insert(*id, *spec);
                continue;
            }
            (Op::Decorate, [id, dec, rest @ ..]) => {
                if *dec == Decoration::BuiltIn as u32 && rest == [BuiltIn::WorkgroupSize as u32] {
                    builtin_size = Some(*id);
                }
                supported_decoration(&inst.args()[1..], false)
            }
            (Op::MemberDecorate, [_, _, dec @ ..]) => supported_decoration(dec, true),
            (Op::TypeInt, [id, 32, _]) | (Op::TypeFloat, [id, 32]) => {
                if op == Op::TypeFloat {
                    float_type = Some(*id);
                }
                scalar_types.push(*id);
                true
            }
            (Op::SpecConstant, [ty, id, default]) if scalar_types.contains(ty) => {
                let spec = spec_ids.remove(id);
                let value = spec
                    .and_then(|key| overrides.get(&key))
                    .copied()
                    .unwrap_or(*default);
                check_literal(float_type, *ty, value)?;
                out.extend([opcode(Op::Constant, 4), *ty, *id, value]);
                continue;
            }
            (Op::Bitcast, _) => float_type.is_none(),
            (Op::Constant, [ty, id, bits]) => {
                check_literal(float_type, *ty, *bits)?;
                literals.insert(*id, *bits);
                true
            }
            (Op::ConstantComposite, [_, id, x, y, z]) if Some(*id) == builtin_size => {
                composite_size = Some([*x, *y, *z].map(|k| literals.get(&k).copied().unwrap_or(0)));
                true
            }
            // No memory operands (volatile, visibility scopes, etc.) or barriers.
            (Op::Load, [_, _, _]) | (Op::Store, [_, _]) => true,
            (
                Op::Nop
                | Op::Source
                | Op::SourceContinued
                | Op::SourceExtension
                | Op::Name
                | Op::MemberName
                | Op::String
                | Op::Line
                | Op::NoLine
                | Op::ModuleProcessed
                | Op::ExtInstImport
                | Op::EntryPoint
                | Op::TypeVoid
                | Op::TypeBool
                | Op::TypeVector
                | Op::TypeArray
                | Op::TypeStruct
                | Op::TypePointer
                | Op::TypeFunction
                | Op::ConstantTrue
                | Op::ConstantFalse
                | Op::ConstantNull
                | Op::ConstantComposite
                | Op::Variable
                | Op::Function
                | Op::FunctionParameter
                | Op::FunctionCall
                | Op::FunctionEnd
                | Op::Label
                | Op::Return
                | Op::ReturnValue
                | Op::AccessChain
                | Op::InBoundsAccessChain
                | Op::CopyObject
                | Op::CompositeConstruct
                | Op::CompositeExtract
                | Op::CompositeInsert
                | Op::VectorShuffle
                | Op::ConvertUToF
                | Op::ConvertSToF
                | Op::IAdd
                | Op::ISub
                | Op::IMul
                | Op::UDiv
                | Op::UMod
                | Op::ShiftLeftLogical
                | Op::ShiftRightLogical
                | Op::BitwiseAnd
                | Op::BitwiseOr
                | Op::BitwiseXor
                | Op::Not
                | Op::IEqual
                | Op::INotEqual
                | Op::ULessThan
                | Op::UGreaterThan
                | Op::ULessThanEqual
                | Op::UGreaterThanEqual
                | Op::LogicalAnd
                | Op::LogicalOr
                | Op::LogicalNot
                | Op::Select
                | Op::Phi
                | Op::SelectionMerge
                | Op::Branch
                | Op::BranchConditional,
                _,
            ) => true,
            _ => false,
        };
        if !allowed {
            return Err(Failure::Unsupported(format!(
                "direct MSL Op{op:?} (first operands {:?})",
                &inst.args()[..inst.args().len().min(3)]
            )));
        }
        out.extend_from_slice(inst.words);
    }
    if !spec_ids.is_empty() {
        return Err(Failure::Unsupported("non-scalar specialization".into()));
    }
    // In Vulkan a WorkgroupSize built-in takes precedence over LocalSize.
    if builtin_size.is_some() && (composite_size.is_none() || composite_size != local_size) {
        return Err(Failure::Unsupported(
            "nonliteral or conflicting WorkgroupSize".into(),
        ));
    }
    Ok(out)
}

// Admit identical Vulkan and MSL byte layouts. In particular a runtime array
// would require Naga's sizes buffer, which direct MoltenVK cannot populate.
fn block_size(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Result<u32, Failure> {
    let unsupported =
        || Failure::Unsupported("buffer requires a different layout or sizes buffer".into());
    let TypeInner::Struct { members, span } = &module.types[ty].inner else {
        return Err(unsupported());
    };
    let mut end = 0u32;
    for member in members {
        let scalar = |ty: naga::Handle<naga::Type>| {
            matches!(
                module.types[ty].inner,
                TypeInner::Scalar(naga::Scalar { width: 4, .. })
            )
        };
        let count = match module.types[member.ty].inner {
            _ if scalar(member.ty) => 1,
            TypeInner::Array {
                base,
                size: naga::ArraySize::Constant(n),
                stride: 4,
            } if scalar(base) => n.get(),
            _ => return Err(unsupported()),
        };
        if member.offset != end {
            return Err(unsupported());
        }
        end = end
            .checked_add(count.checked_mul(4).ok_or_else(unsupported)?)
            .ok_or_else(unsupported)?;
    }
    if *span != end {
        return Err(unsupported());
    }
    Ok(end)
}

fn binding_plan(
    module: &naga::Module,
    layout: &MoltenVkLayout,
    fragment: bool,
) -> Result<BindingOptions, Failure> {
    let mut plan = BindingOptions {
        push_constant_buffer: 0,
        ..Default::default()
    };
    let first = usize::from(layout.push_bytes != 0);
    if layout.buffers.len() + first > 31
        || !layout
            .buffers
            .windows(2)
            .all(|w| (w[0].set, w[0].binding) < (w[1].set, w[1].binding))
    {
        return Err(Failure::Unsupported(
            "discrete buffer count or ordering".into(),
        ));
    }
    for (_, var) in module.global_variables.iter() {
        let kind = match var.space {
            AddressSpace::Private => continue,
            AddressSpace::WorkGroup => {
                return Err(Failure::Unsupported(
                    "direct MoltenVK cannot bind Naga threadgroup memory".into(),
                ))
            }
            AddressSpace::Immediate => {
                if layout.push_bytes == 0 || block_size(module, var.ty)? > layout.push_bytes {
                    return Err(Failure::Unsupported("push constant range".into()));
                }
                continue;
            }
            AddressSpace::Uniform => BufferKind::Uniform,
            AddressSpace::Storage { .. } if !fragment => BufferKind::Storage,
            _ => {
                return Err(Failure::Unsupported(format!(
                    "MSL address space {:?}",
                    var.space
                )))
            }
        };
        block_size(module, var.ty)?;
        let rb = var
            .binding
            .ok_or_else(|| Failure::Invalid("missing descriptor binding".into()))?;
        let slot = layout
            .buffers
            .iter()
            .position(|b| b.set == rb.group && b.binding == rb.binding && b.kind == kind)
            .ok_or_else(|| {
                Failure::Unsupported(format!(
                    "layout has no matching {kind:?} set={} binding={}",
                    rb.group, rb.binding
                ))
            })?;
        let target = MetalSlot::Buffer((first + slot) as u8);
        if plan.slots.insert((rb.group, rb.binding), target).is_some() {
            return Err(Failure::Unsupported("aliased descriptor binding".into()));
        }
    }
    Ok(plan)
}

/// Compile one original stage to the direct MoltenVK 1.4 source envelope.
/// Specialization values are (constantID, exact 32-bit bits). The caller must
/// reject other widths. The stage has no remaining function constants.
pub fn compile_moltenvk_msl(
    words: &[u32],
    stage: ShaderStage,
    entry: &str,
    layout: &MoltenVkLayout,
    specialization: &[(u32, u32)],
) -> Result<MoltenVkMsl, Failure> {
    if !matches!(stage, ShaderStage::Compute | ShaderStage::Fragment) {
        return Err(Failure::Unsupported(
            "MoltenVK reflects vertex outputs from SPIR-V".into(),
        ));
    }
    let optimized = optimize_spirv(words, stage, entry)?;
    let specialized = specialize(&optimized.words, specialization)?;
    let bytes: Vec<_> = specialized.iter().flat_map(|w| w.to_le_bytes()).collect();
    // Checked cleanup needs a Naga-representable module. Keep that restriction
    // local to this route so the independent SPIR-V pass can retain extensions.
    let cleanup = crate::spirv_metal::optimize_spirv(&bytes)
        .map_err(|e| Failure::Compiler(format!("checked SPIR-V cleanup: {e}")))?;
    // Inspect byte offsets, strides and the original fragment interface before
    // compaction. The shared translator exposes only the final binding plan.
    let options = naga::front::spv::Options {
        adjust_coordinate_space: false,
        strict_capabilities: true,
        block_ctx_dump_prefix: None,
    };
    let module = naga::front::spv::parse_u8_slice(&cleanup.bytes, &options)
        .map_err(|e| Failure::Unsupported(format!("Naga SPIR-V import: {e}")))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::IMMEDIATES,
    )
    .validate(&module)
    .map_err(|e| Failure::Unsupported(format!("Naga validation: {e:?}")))?;
    let [ep] = module.entry_points.as_slice() else {
        return Err(Failure::Unsupported(
            "direct MSL needs a single entry per module".into(),
        ));
    };
    let fragment = stage == ShaderStage::Fragment;
    if fragment {
        let color = ep.function.result.as_ref().is_some_and(|r| {
            matches!(
                r.binding,
                Some(Binding::Location {
                    location: 0,
                    blend_src: None,
                    ..
                })
            ) && matches!(
                module.types[r.ty].inner,
                TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    scalar: naga::Scalar::F32
                }
            )
        });
        if !ep.function.arguments.is_empty() || !color {
            return Err(Failure::Unsupported(
                "fragment requires no inputs and one float4 color at location 0".into(),
            ));
        }
    } else if ep.workgroup_size.contains(&0) || ep.workgroup_size_overrides.is_some() {
        return Err(Failure::Unsupported(
            "compute requires literal LocalSize".into(),
        ));
    }
    let options = ShaderOptions {
        entry_point: Some(entry.to_owned()),
        stage: Some(stage),
        bindings: binding_plan(&module, layout, fragment)?,
        capabilities: ShaderCapabilities::IMMEDIATES,
        ..Default::default()
    };
    // Use the same optimizing frontend as the offline path, but deliver source.
    // MoltenVK selects the Apple compiler and flags. Never discover host tools.
    let translated = translate(
        ShaderSource::Spirv(&cleanup.bytes),
        &options,
        MslCompileOptions::legacy_msl31(),
    )
    .map_err(|e| Failure::Compiler(format!("Vulkan to MSL: {e}")))?;
    let plan = translated.bindings();
    // The encoder belongs to MoltenVK. Even a compiler-generated allocation
    // would need setThreadgroupMemoryLength for each emitted index.
    if !plan.threadgroup_memory.is_empty() {
        return Err(Failure::Unsupported(
            "emitted MSL requires explicit threadgroup memory bindings".into(),
        ));
    }
    if plan.sizes_buffer.is_some()
        || plan
            .push_constants
            .is_some_and(|p| p.buffer != 0 || p.size > layout.push_bytes)
        || plan
            .resources
            .iter()
            .any(|r| options.bindings.slots.get(&(r.source.space, r.source.slot)) != Some(&r.slot))
    {
        return Err(Failure::Compiler(
            "emitted binding plan differs from MoltenVK layout".into(),
        ));
    }
    let result = translated.translation();
    let metal_entry = result.metal_function_name.clone();
    if !translated.requirements().is_empty()
        || metal_entry.is_empty()
        || result.reflection.needs_function_constants
    {
        return Err(Failure::Compiler(
            "invalid direct MSL source or unresolved entry".into(),
        ));
    }
    let code = source_envelope(&result.msl_source)?;
    Ok(MoltenVkMsl {
        words: code,
        metal_entry,
        workgroup: (!fragment).then_some(ep.workgroup_size),
        rewrites: optimized.rewrites,
        removed_nops: cleanup.removed_nops,
        removed_dead_instructions: cleanup.removed_dead_instructions,
        optimization: translated.optimization(),
    })
}

pub(super) fn source_envelope(source: &str) -> Result<Vec<u32>, Failure> {
    if source.is_empty() || source.contains('\0') {
        return Err(Failure::Compiler("invalid MSL text".into()));
    }
    let mut bytes = source.as_bytes().to_vec();
    bytes.push(0);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    let mut words = vec![super::MSL_SOURCE];
    words.extend(
        bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap())),
    );
    Ok(words)
}
