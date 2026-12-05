//! Whole-program lowering for direct MoltenVK modules. This path shares the
//! checked SPIR-V importer with offline builds. Keep cache replay independent
//! of translation, including the checks that produce the driver side data.

use super::{instructions, optimize_spirv, request::*, Failure, ShaderStage};
use crate::spirv_metal::{
    prepare, BoundsCheckPolicy, MslCompileOptions, ShaderOptions, ShaderSource,
};
use spirv::{Decoration, ExecutionMode, Op, StorageClass};
use std::collections::{BTreeMap, BTreeSet};

mod arguments;
mod interface;
mod layout;
mod metal;

const VERTEX: u32 = 1;
const FRAGMENT: u32 = 16;
const COMPUTE: u32 = 32;

fn unsupported(reason: impl Into<String>) -> Failure {
    Failure::Unsupported(reason.into())
}

fn invalid(reason: impl Into<String>) -> Failure {
    Failure::Invalid(reason.into())
}

fn compiler(reason: impl std::fmt::Display) -> Failure {
    Failure::Compiler(reason.to_string())
}

fn stage_kind(stage: u32) -> Result<ShaderStage, Failure> {
    match stage {
        VERTEX => Ok(ShaderStage::Vertex),
        FRAGMENT => Ok(ShaderStage::Fragment),
        COMPUTE => Ok(ShaderStage::Compute),
        _ => Err(unsupported(format!("direct stage {stage:#x}"))),
    }
}

fn check_request<M>(request: &ProgramRequest<M>) -> Result<(), Failure> {
    let d = &request.driver;
    if !matches!(
        (d.version, d.metadata_version),
        ([1, 4, 0], 0 | 1) | ([1, 4, 1 | 2], 0)
    ) {
        return Err(unsupported(format!("unverified MoltenVK ABI {d:?}")));
    }
    if d.argument_buffers && !request.sets.is_empty() && d.metadata_version != 1 {
        return Err(unsupported(
            "direct argument buffers require MoltenVK metadata v1",
        ));
    }
    let stages: Vec<_> = request.stages.iter().map(|s| s.stage).collect();
    match (stages.as_slice(), &request.graphics) {
        ([COMPUTE], None) => Ok(()),
        ([VERTEX] | [VERTEX, FRAGMENT] | [FRAGMENT, VERTEX], Some(g)) => {
            if d.metadata_version != 1 {
                return Err(unsupported("direct vertex requires MoltenVK metadata v1"));
            }
            interface::check_graphics(g)
        }
        _ => Err(unsupported(
            "expected compute, vertex or a vertex/fragment pair",
        )),
    }
}

// Vulkan map entries use SpecId (including zero), not SPIR-V result IDs.
// Unmatched IDs are ignored by Vulkan. Pass only actual typed values to
// Naga, including those used in LocalSizeId or WorkgroupSize.
fn constants(stage: &StageRequest) -> Result<BTreeMap<String, f64>, Failure> {
    let mut values = BTreeMap::new();
    for &(id, bits) in &stage.specialization {
        if values.insert(id, bits).is_some() {
            return Err(invalid(format!("duplicate SpecId {id}")));
        }
    }
    let mut ids = BTreeMap::new();
    let mut types = BTreeMap::new();
    let mut result = BTreeMap::new();
    for inst in instructions(&stage.words)? {
        match (inst.op, inst.args()) {
            (Some(Op::TypeInt), [id, 32, signed]) => {
                types.insert(
                    *id,
                    if *signed == 0 {
                        naga::Scalar::U32
                    } else {
                        naga::Scalar::I32
                    },
                );
            }
            (Some(Op::TypeFloat), [id, 32]) => {
                types.insert(*id, naga::Scalar::F32);
            }
            (Some(Op::TypeBool), [id]) => {
                types.insert(*id, naga::Scalar::BOOL);
            }
            (Some(Op::Decorate), [id, d, spec]) if *d == Decoration::SpecId as u32 => {
                ids.insert(*id, *spec);
            }
            (
                Some(Op::SpecConstant | Op::SpecConstantTrue | Op::SpecConstantFalse),
                [ty, id, ..],
            ) => {
                let Some(spec) = ids.get(id) else { continue };
                let Some(&bits) = values.get(spec) else {
                    continue;
                };
                let value = match types.get(ty).copied() {
                    Some(naga::Scalar::U32) => bits as f64,
                    Some(naga::Scalar::I32) => (bits as i32) as f64,
                    Some(naga::Scalar::BOOL) => u32::from(bits != 0) as f64,
                    Some(naga::Scalar::F32) if bits == 0 || f32::from_bits(bits).is_normal() => {
                        f32::from_bits(bits) as f64
                    }
                    _ => {
                        return Err(unsupported(format!(
                            "specialization type or payload for SpecId {spec}"
                        )))
                    }
                };
                result.insert(spec.to_string(), value);
            }
            (Some(Op::Variable), [_, _, space, _, ..])
                if *space == StorageClass::Workgroup as u32 =>
            {
                return Err(unsupported("explicit Workgroup initializer"));
            }
            (Some(Op::ExecutionMode | Op::ExecutionModeId), [_, mode, ..]) => {
                if !matches!(
                    ExecutionMode::from_u32(*mode),
                    Some(
                        ExecutionMode::LocalSize
                            | ExecutionMode::LocalSizeId
                            | ExecutionMode::OriginUpperLeft
                            | ExecutionMode::EarlyFragmentTests
                            | ExecutionMode::DepthReplacing
                    )
                ) {
                    return Err(unsupported(format!(
                        "execution mode {mode} needs a driver contract"
                    )));
                }
            }
            (Some(Op::Decorate), [_, d, ..]) | (Some(Op::MemberDecorate), [_, _, d, ..])
                if matches!(
                    Decoration::from_u32(*d),
                    Some(Decoration::Invariant | Decoration::RowMajor | Decoration::Coherent)
                ) =>
            {
                return Err(unsupported(format!(
                    "direct decoration {:?}",
                    Decoration::from_u32(*d)
                )));
            }
            _ => {}
        }
    }
    Ok(result)
}

/// Compile the original, Vulkan-valid stage group in submission order. The
/// caller must supply the complete layout and reject unsupported device and
/// pipeline state before constructing this request. No driver or Apple tool
/// runs here. Success means that direct sources and their ABI are available.
pub fn compile_program(request: &ProgramRequest) -> Result<Vec<DirectStage>, Failure> {
    check_request(request)?;
    let mut result = Vec::new();
    let mut vertex = None;
    let mut fragment = None;
    for stage in &request.stages {
        let kind = stage_kind(stage.stage)?;
        let optimized = optimize_spirv(&stage.words, kind, &stage.entry)?;
        let bytes: Vec<_> = optimized
            .words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let options = ShaderOptions {
            stage: Some(kind),
            entry_point: Some(stage.entry.clone()),
            constants: constants(stage)?,
            flip_spirv_y: stage.stage == VERTEX && request.driver.flip_y,
            point_size: stage.stage == VERTEX
                && request.graphics.as_ref().is_some_and(|g| g.topology == 0),
            // The bridge excludes robust buffer access. In particular a Vulkan
            // runtime array may contain zero complete elements.
            bounds: BoundsCheckPolicy::Unchecked,
            ..Default::default()
        };
        let shader = prepare(ShaderSource::Spirv(&bytes), &options).map_err(compiler)?;
        if shader.has_extensions() {
            return Err(unsupported("unverified SPIR-V extension interface"));
        }
        let io = interface::reflect(shader.module(), request.graphics.as_ref())?;
        let slots = layout::Slots::new(request, stage.stage)?;
        let bindings = slots.assign(&shader)?;
        let emitted = shader
            .emit_vulkan(&bindings, MslCompileOptions::legacy_msl31())
            .map_err(compiler)?;
        let msl = emitted.translation();
        if !emitted.requirements().is_empty() || msl.reflection.needs_function_constants {
            return Err(unsupported("unresolved direct shader requirements"));
        }
        let plan = emitted.bindings();
        let used = slots.check_plan(plan)?;
        let source = metal::adapt(&shader, &emitted)?;
        let source = if let Some(arguments) = &slots.arguments {
            arguments.emit(source, &msl.metal_function_name, plan)?
        } else {
            source
        };
        let source = metal::vertex_fetch(source, &io.fetch_widths)?;
        let info = DirectInfo {
            metal_entry: msl.metal_function_name.clone(),
            workgroup: (stage.stage == COMPUTE)
                .then_some(shader.module().entry_points[0].workgroup_size),
            sizes_buffer: plan
                .sizes_buffer
                .filter(|_| slots.arguments.is_none())
                .map(u32::from),
            used_bindings: used.into_iter().collect(),
            used_attributes: if stage.stage == VERTEX {
                io.inputs.keys().copied().collect()
            } else {
                vec![]
            },
            rewrites: optimized.rewrites,
        };
        driver_bindings(request, result.len(), &info)?;
        match stage.stage {
            VERTEX => vertex = Some(io),
            FRAGMENT => fragment = Some(io),
            _ => {}
        }
        result.push(DirectStage {
            words: super::msl::source_envelope(&source)?,
            info,
        });
    }
    if let (Some(v), Some(f)) = (vertex, fragment) {
        interface::link(&v, &f)?;
    }
    Ok(result)
}

impl DirectStage {
    /// Require the expected private envelope and return its exact byte size.
    /// A cache lookup must never turn into a driver source compilation.
    pub fn submission_size(&self, compiled: bool) -> Result<usize, Failure> {
        let expected = if compiled { MSL_COMPILED } else { MSL_SOURCE };
        if self.words.first() != Some(&expected) {
            return Err(invalid("wrong direct module envelope for Vulkan mode"));
        }
        self.code_size()
    }
}

/// Validate saved metadata against the requested layout without compiling.
/// Each row is the V1 driver's [set, binding, buffer, texture, sampler].
/// Missing indices are UINT32_MAX. In the reserved UINT32_MAX set, binding
/// zero represents push constants, UINT32_MAX marks tier-2 argument buffers
/// and binding one verifies a dynamic offset as [set, binding, index].
pub fn driver_bindings<M>(
    request: &ProgramRequest<M>,
    index: usize,
    info: &DirectInfo,
) -> Result<Vec<[u32; 5]>, Failure> {
    check_request(request)?;
    let stage = request
        .stages
        .get(index)
        .ok_or_else(|| invalid("missing direct stage"))?;
    let valid_group = match info.workgroup {
        Some(dims) => {
            stage.stage == COMPUTE
                && matches!(
                    dims.into_iter().try_fold(1u32, u32::checked_mul),
                    Some(1..=1024)
                )
        }
        None => stage.stage != COMPUTE,
    };
    if !valid_group || info.metal_entry.is_empty() || info.metal_entry.contains('\0') {
        return Err(invalid("direct Metal entry or workgroup"));
    }
    let mut seen = BTreeSet::new();
    for loc in &info.used_attributes {
        if stage.stage != VERTEX
            || !seen.insert(*loc)
            || !request
                .graphics
                .as_ref()
                .is_some_and(|g| g.attributes.iter().any(|a| a.location == *loc))
        {
            return Err(invalid("direct vertex usage disagrees with input layout"));
        }
    }
    let slots = layout::Slots::new(request, stage.stage)?;
    if let Some(size) = info.sizes_buffer {
        if request.driver.metadata_version != 1 {
            return Err(unsupported("runtime sizes require MoltenVK metadata v1"));
        }
        if slots.arguments.is_some() {
            return Err(invalid("argument buffers carry sizes in each set"));
        }
        slots.check_sizes(size)?;
    }
    let mut rows = slots.driver_rows(&info.used_bindings)?;
    if request.driver.metadata_version == 1
        && request.driver.argument_buffers
        && request.sets.is_empty()
    {
        // MVKPipeline takes its conversion mode from the device even with
        // zero sets. MVKPipelineLayout reserves set slots only when a set
        // uses argument buffers, so a push-only layout still uses slot 0.
        rows.insert(0, [u32::MAX; 5]);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests;
