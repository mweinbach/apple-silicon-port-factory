//! Attach native Naga stage contracts to the checked invocation bodies.
//! The MSL writer supplies the workgroup rendezvous, object dispatch and
//! cooperative vertex, index and primitive exports after the body returns.

use super::{lower::Adapted, source::Source, *};
use crate::spirv_metal::{
    prepare, BindingOptions, BindingPlan, MetalLimits, ResourceAccess, ShaderOptions, ShaderSource,
};
use naga::{
    back::{msl, TaskDispatchLimits},
    proc::Layouter,
    valid::{Capabilities, ValidationFlags, Validator},
    AddressSpace, Binding, BuiltIn as Bi, Expression as E, Handle, Module, Span, Statement as S,
    Type, TypeInner as T,
};

const SPAN: Span = Span::UNDEFINED;

fn global(module: &Module, name: &str) -> Result<Handle<naga::GlobalVariable>> {
    module
        .global_variables
        .iter()
        .find(|(_, g)| g.name.as_deref() == Some(name))
        .map(|(h, _)| h)
        .ok_or_else(|| unsupported(format!("missing active {name}")))
}

fn bind_record(module: &mut Module, name: &str, fields: &[Binding]) -> Result<()> {
    let handle = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some(name))
        .map(|(h, _)| h)
        .ok_or_else(|| invalid(format!("missing {name}")))?;
    let mut ty = module.types[handle].clone();
    let T::Struct { members, .. } = &mut ty.inner else {
        return Err(invalid("mesh record type"));
    };
    if members.len() != fields.len() {
        return Err(invalid("mesh record size"));
    }
    for (member, binding) in members.iter_mut().zip(fields) {
        member.binding = Some(binding.clone());
    }
    module.types.replace(handle, ty);
    Ok(())
}

fn first_invocation(f: &mut naga::Function, uint: Handle<Type>) -> Handle<E> {
    let local = Binding::BuiltIn(Bi::LocalInvocationIndex);
    let arg = f
        .arguments
        .iter()
        .position(|a| a.binding.as_ref() == Some(&local))
        .unwrap_or_else(|| {
            f.arguments.push(naga::FunctionArgument {
                name: None,
                ty: uint,
                binding: Some(local),
            });
            f.arguments.len() - 1
        });
    let lane = f.expressions.append(E::FunctionArgument(arg as u32), SPAN);
    let zero = f
        .expressions
        .append(E::Literal(naga::Literal::U32(0)), SPAN);
    let first = f.expressions.append(
        E::Binary {
            op: naga::BinaryOperator::Equal,
            left: lane,
            right: zero,
        },
        SPAN,
    );
    f.body
        .push(S::Emit(naga::Range::new_from_bounds(first, first)), SPAN);
    first
}

fn mesh_entry(module: &mut Module, adapted: &Adapted) -> Result<()> {
    bind_record(module, "pfVertex", &adapted.vertex)?;
    bind_record(module, "pfPrimitive", &adapted.primitive)?;
    bind_record(
        module,
        "pfRecords",
        &[
            Bi::Vertices,
            Bi::Primitives,
            Bi::VertexCount,
            Bi::PrimitiveCount,
        ]
        .map(Binding::BuiltIn),
    )?;
    let record = global(module, "pfOutput")?;
    let counts = [
        global(module, "pfVertexCount")?,
        global(module, "pfPrimitiveCount")?,
    ];
    let (info, _, error) = module.analyze_mesh_shader_info(record);
    if let Some(e) = error {
        return Err(invalid(format!("mesh output: {e}")));
    }
    let ep = &mut module.entry_points[0];
    ep.stage = naga::ShaderStage::Mesh;
    ep.mesh_info = Some(info);

    // The SPIR-V reader wraps the entry in one call. Source early returns
    // return to this wrapper. Private counts start at the specified empty
    // mesh and only invocation zero publishes its final pair. No concurrent
    // stores of even identical values to shared count fields are required.
    let f = &mut ep.function;
    let first = first_invocation(f, module.global_variables[counts[0]].ty);
    let base = f.expressions.append(E::GlobalVariable(record), SPAN);
    let src = counts.map(|h| f.expressions.append(E::GlobalVariable(h), SPAN));
    let mut accept = naga::Block::new();
    for (j, ptr) in src.into_iter().enumerate() {
        let pointer = f.expressions.append(
            E::AccessIndex {
                base,
                index: 2 + j as u32,
            },
            SPAN,
        );
        let value = f.expressions.append(E::Load { pointer: ptr }, SPAN);
        accept.push(S::Emit(naga::Range::new_from_bounds(pointer, value)), SPAN);
        accept.push(S::Store { pointer, value }, SPAN);
    }
    f.body.push(
        S::If {
            condition: first,
            accept,
            reject: naga::Block::new(),
        },
        SPAN,
    );
    Ok(())
}

fn task_entry(module: &mut Module) -> Result<()> {
    let grid = global(module, "pfGrid")?;
    let ep = &mut module.entry_points[0];
    ep.stage = naga::ShaderStage::Task;
    let f = &mut ep.function;
    let pointer = f.expressions.append(E::GlobalVariable(grid), SPAN);
    let mut size = f.expressions.append(E::Load { pointer }, SPAN);
    f.body
        .push(S::Emit(naga::Range::new_from_bounds(size, size)), SPAN);
    if ep.task_payload.is_none() {
        // Naga task entries always have object data. With no Vulkan payload,
        // use it to broadcast the first invocation's actual dispatch grid.
        // There is no matching input in the independent mesh stage.
        let uint = module.types.insert(
            Type {
                name: None,
                inner: T::Scalar(naga::Scalar::U32),
            },
            SPAN,
        );
        let condition = first_invocation(f, uint);
        let scratch = module.global_variables.append(
            naga::GlobalVariable {
                name: Some("pfDispatch".into()),
                space: AddressSpace::TaskPayload,
                binding: None,
                ty: module.global_variables[grid].ty,
                init: None,
                memory_decorations: Default::default(),
            },
            SPAN,
        );
        ep.task_payload = Some(scratch);
        let pointer = f.expressions.append(E::GlobalVariable(scratch), SPAN);
        let mut accept = naga::Block::new();
        accept.push(
            S::Store {
                pointer,
                value: size,
            },
            SPAN,
        );
        f.body.push(
            S::If {
                condition,
                accept,
                reject: naga::Block::new(),
            },
            SPAN,
        );
        f.body
            .push(S::ControlBarrier(naga::Barrier::WORK_GROUP), SPAN);
        size = f.expressions.append(E::Load { pointer }, SPAN);
        f.body
            .push(S::Emit(naga::Range::new_from_bounds(size, size)), SPAN);
    }
    f.body.push(S::Return { value: Some(size) }, SPAN);
    f.result = Some(naga::FunctionResult {
        ty: module.global_variables[grid].ty,
        binding: Some(Binding::BuiltIn(Bi::MeshTaskSize)),
    });
    Ok(())
}

fn fragment_entry(module: &mut Module, adapted: &Adapted) -> Result<()> {
    let f = &mut module.entry_points[0].function;
    if !f.result.as_ref().is_some_and(|r| {
        matches!(r.binding, Some(Binding::Location { location: 0, .. }))
            && module.types[r.ty].inner
                == T::Vector {
                    size: naga::VectorSize::Quad,
                    scalar: naga::Scalar::F32,
                }
    }) {
        return Err(unsupported(
            "mesh fragment requires one float4 color at location zero",
        ));
    }
    for a in &mut f.arguments {
        let Some(Binding::Location {
            location,
            per_primitive,
            interpolation,
            sampling,
            ..
        }) = &mut a.binding
        else {
            return Err(unsupported("mesh fragment built-in or aggregate input"));
        };
        *per_primitive = *adapted
            .fragment_rate
            .get(location)
            .ok_or_else(|| invalid("fragment rate"))?;
        if *per_primitive {
            *interpolation = Some(naga::Interpolation::Flat);
            *sampling = None;
        }
    }
    Ok(())
}

fn value(scalar: naga::Scalar, lanes: u32) -> Result<Layout> {
    let name = match scalar {
        naga::Scalar::F32 => "f32",
        naga::Scalar::U32 => "u32",
        naga::Scalar::I32 => "i32",
        _ => return Err(unsupported("expected f32, u32 or i32 interface value")),
    };
    Ok(Layout::Value {
        scalar: name.into(),
        lanes,
    })
}

// Require identical byte layouts. In particular Naga's MSL arrays use
// natural element stride. Explicit Vulkan padding must never disappear.
fn layout(m: &Module, l: &Layouter, ty: Handle<Type>, depth: u32) -> Result<Layout> {
    if depth > 16 {
        return Err(unsupported("deep mesh interface type"));
    }
    match &m.types[ty].inner {
        T::Scalar(s) => value(*s, 1),
        T::Vector { size, scalar } => value(*scalar, *size as u32),
        T::Matrix {
            columns,
            rows,
            scalar,
        } if *scalar == naga::Scalar::F32 => Ok(Layout::Matrix {
            columns: *columns as u32,
            rows: *rows as u32,
            stride: l[ty].size / *columns as u32,
        }),
        T::Array { base, size, stride } if *stride == l[*base].to_stride() => {
            let count = match size {
                naga::ArraySize::Constant(n) => Some(n.get()),
                naga::ArraySize::Dynamic => None,
                _ => return Err(unsupported("unresolved array size")),
            };
            Ok(Layout::Array {
                count,
                stride: *stride,
                element: Box::new(layout(m, l, *base, depth + 1)?),
            })
        }
        T::Struct { members, span } => {
            let mut fields = vec![];
            let mut end = 0;
            for member in members {
                let child = l[member.ty];
                if member.offset != child.alignment.round_up(end) {
                    return Err(unsupported("non-natural mesh buffer member offset"));
                }
                end = member
                    .offset
                    .checked_add(child.to_stride())
                    .ok_or_else(|| invalid("layout overflow"))?;
                fields.push(Member {
                    offset: member.offset,
                    layout: layout(m, l, member.ty, depth + 1)?,
                });
            }
            if *span != l[ty].alignment.round_up(end) {
                return Err(unsupported("non-natural mesh struct span"));
            }
            Ok(Layout::Struct {
                bytes: *span,
                members: fields,
            })
        }
        _ => Err(unsupported(
            "unsupported mesh buffer type or non-natural array stride",
        )),
    }
}

fn varying(m: &Module, l: &Layouter, ty: Handle<Type>, binding: &Binding) -> Result<Varying> {
    let Binding::Location {
        location,
        interpolation,
        per_primitive,
        ..
    } = binding
    else {
        return Err(invalid("varying without location"));
    };
    let interpolation = match interpolation {
        Some(naga::Interpolation::Flat) => "flat",
        Some(naga::Interpolation::Perspective) => "center_perspective",
        Some(naga::Interpolation::Linear) => "center_no_perspective",
        _ => return Err(unsupported("mesh interpolation")),
    };
    let layout = layout(m, l, ty, 0)?;
    if !matches!(layout, Layout::Value { .. }) {
        return Err(unsupported("aggregate mesh varying"));
    }
    Ok(Varying {
        location: *location,
        metal_attribute: format!("user(loc{location})"),
        layout,
        per_primitive: *per_primitive,
        interpolation: interpolation.into(),
    })
}

fn outputs(
    s: &Source<'_>,
    m: &Module,
    l: &Layouter,
    info: &naga::MeshStageInfo,
) -> Result<MeshOutput> {
    let topology = match info.topology {
        naga::MeshOutputTopology::Points => Topology::Points,
        naga::MeshOutputTopology::Lines => Topology::Lines,
        naga::MeshOutputTopology::Triangles => Topology::Triangles,
    };
    if Some(topology) != s.topology
        || info.max_vertices != s.vertices
        || info.max_primitives != s.primitives
    {
        return Err(invalid("mesh execution modes differ from the typed output"));
    }
    let mut out = MeshOutput {
        topology,
        max_vertices: s.vertices,
        max_primitives: s.primitives,
        cull_primitive: false,
        point_size: false,
        varyings: vec![],
    };
    let mut position = false;
    let mut locations = BTreeSet::new();
    for ty in [info.vertex_output_type, info.primitive_output_type] {
        let T::Struct { ref members, .. } = m.types[ty].inner else {
            return Err(invalid("mesh record"));
        };
        for member in members {
            match member
                .binding
                .as_ref()
                .ok_or_else(|| invalid("missing output binding"))?
            {
                Binding::BuiltIn(Bi::Position { .. }) => position = true,
                Binding::BuiltIn(Bi::PointSize) => out.point_size = true,
                Binding::BuiltIn(Bi::CullPrimitive) => out.cull_primitive = true,
                Binding::BuiltIn(Bi::PointIndex | Bi::LineIndices | Bi::TriangleIndices) => (),
                b @ Binding::Location { location, .. } => {
                    if !locations.insert(*location) {
                        return Err(invalid("duplicate mesh varying"));
                    }
                    out.varyings.push(varying(m, l, member.ty, b)?);
                }
                _ => return Err(unsupported("mesh output binding")),
            }
        }
    }
    if !position || (topology == Topology::Points) != out.point_size {
        return Err(unsupported(
            "expected position and an explicit size for points",
        ));
    }
    // Conservative upper bound. The staged primitive record includes its
    // full-width indices. Include the separate packed Metal index stream too.
    let bytes = l[info.vertex_output_type].to_stride() * s.vertices
        + (l[info.primitive_output_type].to_stride() + topology.width()) * s.primitives;
    if bytes > MAX_OUTPUT {
        return Err(unsupported("mesh output exceeds 16 KiB"));
    }
    Ok(out)
}

pub(super) fn emit(s: &Source<'_>, adapted: Adapted) -> Result<(StageInfo, String)> {
    let options = ShaderOptions {
        optimize: false,
        ..Default::default()
    };
    let prepared = prepare(ShaderSource::Spirv(&adapted.bytes), &options)
        .map_err(|e| unsupported(format!("mesh body import: {e}")))?;
    if prepared.has_extensions() {
        return Err(unsupported(
            "additional lowering requires a different mesh interface",
        ));
    }
    let mut m = prepared.module().clone();
    if s.payload.is_some() {
        let payload = global(&m, "pfPayload")?;
        m.global_variables[payload].space = AddressSpace::TaskPayload;
        m.entry_points[0].task_payload = Some(payload);
    }
    match s.model {
        Model::MeshEXT => mesh_entry(&mut m, &adapted)?,
        Model::TaskEXT => task_entry(&mut m)?,
        Model::Fragment => fragment_entry(&mut m, &adapted)?,
        _ => return Err(unsupported("mesh model")),
    }
    let caps = msl::supported_capabilities()
        | Capabilities::MESH_SHADER
        | Capabilities::MESH_SHADER_POINT_TOPOLOGY;
    let info = Validator::new(ValidationFlags::all(), caps)
        .validate_resolved_overrides(&m)
        .map_err(|e| unsupported(format!("native mesh validation: {e:?}")))?;
    let uses = info.get_entry_point(0);
    let mut l = Layouter::default();
    l.update(m.to_ctx()).map_err(|e| invalid(e.to_string()))?;
    let ep = &m.entry_points[0];
    let threads = s.threads;
    if threads.is_some_and(|size| size != ep.workgroup_size) {
        return Err(invalid("resolved workgroup size differs from source"));
    }
    let payload = ep
        .task_payload
        .filter(|_| s.payload.is_some())
        .map(|id| {
            let ty = m.global_variables[id].ty;
            let allocation_bytes = l[ty]
                .size
                .checked_next_multiple_of(16)
                .filter(|&n| n > 0 && n <= MAX_PAYLOAD)
                .ok_or_else(|| unsupported("mesh payload allocation"))?;
            Ok(Payload {
                layout: layout(&m, &l, ty, 0)?,
                allocation_bytes,
            })
        })
        .transpose()?;
    // This host binds discrete slots and supplies no descriptor array tables.
    let plan = BindingPlan::for_entry(
        &m,
        uses,
        &BindingOptions::default(),
        MetalLimits::default(),
        false,
    )
    .map_err(|e| unsupported(e.to_string()))?;
    // The mesh wrapper declares WorkGroup variables statically. Object
    // entries use the normal dynamic threadgroup arguments in declaration order.
    let shared_bytes = plan.threadgroup_memory.iter().map(|v| v.length).sum();
    if shared_bytes > MAX_SHARED || plan.push_constants.is_some() {
        return Err(unsupported("mesh shared storage or push constants"));
    }
    let object_threadgroup_lengths = plan
        .threadgroup_memory
        .iter()
        .filter(|_| s.model == Model::TaskEXT)
        .map(|v| v.length)
        .collect();
    let object_grid_scratch_bytes = if s.model == Model::TaskEXT && s.payload.is_none() {
        16
    } else {
        0
    };
    let mut buffers = vec![];
    for b in &plan.resources {
        let rb = naga::ResourceBinding {
            group: b.source.space,
            binding: b.source.slot,
        };
        let (_, var) = m
            .global_variables
            .iter()
            .find(|(h, v)| v.binding == Some(rb) && !uses[*h].is_empty())
            .ok_or_else(|| invalid("unresolved mesh descriptor"))?;
        let storage = match var.space {
            AddressSpace::Uniform => false,
            AddressSpace::Storage { .. } => true,
            _ => return Err(unsupported("mesh descriptor kind")),
        };
        buffers.push(Buffer {
            set: rb.group,
            binding: rb.binding,
            metal_slot: b.slot.index(),
            storage,
            read: b.access.contains(ResourceAccess::READ),
            write: b.access.contains(ResourceAccess::WRITE),
            alignment: b.alignment,
            minimum_bytes: l[var.ty].size,
            layout: layout(&m, &l, var.ty, 0)?,
            size_word: b.runtime_array.as_ref().map(|a| a.size_index),
        });
    }
    let fragment_inputs = if s.model == Model::Fragment {
        ep.function
            .arguments
            .iter()
            .map(|a| {
                varying(
                    &m,
                    &l,
                    a.ty,
                    a.binding
                        .as_ref()
                        .ok_or_else(|| invalid("fragment binding"))?,
                )
            })
            .collect::<Result<_>>()?
    } else {
        vec![]
    };
    let original: Vec<_> = s
        .stage
        .words
        .iter()
        .copied()
        .flat_map(u32::to_le_bytes)
        .collect();
    let facts = StageInfo {
        model: s.model as u32,
        entry: s.stage.entry.to_owned(),
        source_sha256: crate::vulkan_store::digest(&original),
        specialization: s.specs.clone(),
        threads,
        required_simd_width: adapted.needs_simd32.then_some(32),
        shared_bytes,
        object_threadgroup_lengths,
        object_grid_scratch_bytes,
        payload,
        child_grid_upper_bound: s.grid_bound,
        buffers,
        sizes_buffer: plan.sizes_buffer,
        sizes_words: plan.sizes_word_count,
        mesh_output: ep
            .mesh_info
            .as_ref()
            .map(|i| outputs(s, &m, &l, i))
            .transpose()?,
        fragment_inputs,
        warnings: s.warnings.clone(),
    };
    let (namespace, entry, _) = facts.symbol()?;
    m.entry_points[0].name = entry.into();
    let writer = msl::Options {
        lang_version: MSL.into(),
        per_entry_point_map: [(entry.into(), plan.naga_resources())].into(),
        fake_missing_bindings: false,
        zero_initialize_workgroup_memory: false,
        force_loop_bounding: false,
        task_dispatch_limits: Some(TaskDispatchLimits {
            max_mesh_workgroups_per_dim: MAX_GRID,
            max_mesh_workgroups_total: MAX_GRID,
        }),
        ..Default::default()
    };
    let pipeline = msl::PipelineOptions {
        allow_and_force_point_size: s.topology == Some(Topology::Points),
        ..Default::default()
    };
    let (msl, names) = msl::write_string(&m, &info, &writer, &pipeline)
        .map_err(|e| unsupported(format!("mesh MSL: {e}")))?;
    if !matches!(names.entry_point_names.as_slice(), [Ok(name)] if name == entry) {
        return Err(unsupported(format!(
            "mesh MSL exports: {:?}",
            names.entry_point_names
        )));
    }
    // The Metal compiler imports SDK modules only at file scope. These exact
    // includes have already been emitted by the translation unit.
    let msl = strip_naga_msl_prologue(&msl)
        .ok_or_else(|| unsupported("unexpected Naga Metal prologue"))?;
    Ok((
        facts,
        format!("namespace {namespace} {{\nusing metal::uint3;\n{msl}\n}}\n"),
    ))
}

fn strip_naga_msl_prologue(msl: &str) -> Option<&str> {
    msl.strip_prefix("// language: metal4.0\n#include <metal_stdlib>\n#include <simd/simd.h>\n")
        .or_else(|| {
            msl.strip_prefix(
                "// language: metal4.1\n#include <metal_stdlib>\n#include <simd/simd.h>\n",
            )
        })
}

pub(super) fn emit_vulkan(
    s: &Source<'_>,
    adapted: Adapted,
    push_buf: u8,
    sizes_buf: u8,
    max_group: u32,
) -> Result<VulkanMeshStage> {
    let options = ShaderOptions {
        optimize: false,
        bindings: BindingOptions {
            push_constant_buffer: push_buf,
            sizes_buffer: sizes_buf,
            ..Default::default()
        },
        limits: MetalLimits {
            buffers: 31,
            textures: 128,
            samplers: 16,
            threads_per_group: max_group,
        },
        ..Default::default()
    };
    let prepared = prepare(ShaderSource::Spirv(&adapted.bytes), &options)
        .map_err(|e| unsupported(format!("mesh body import: {e}")))?;
    if prepared.has_extensions() {
        return Err(unsupported(
            "additional lowering requires a different mesh interface",
        ));
    }
    let mut m = prepared.module().clone();
    if s.payload.is_some() {
        let payload = global(&m, "pfPayload")?;
        m.global_variables[payload].space = AddressSpace::TaskPayload;
        m.entry_points[0].task_payload = Some(payload);
    }
    match s.model {
        Model::MeshEXT => mesh_entry(&mut m, &adapted)?,
        Model::TaskEXT => task_entry(&mut m)?,
        _ => return Err(unsupported("expected TaskEXT or MeshEXT model")),
    }
    let caps = msl::supported_capabilities()
        | Capabilities::MESH_SHADER
        | Capabilities::MESH_SHADER_POINT_TOPOLOGY;
    let info = Validator::new(ValidationFlags::all(), caps)
        .validate_resolved_overrides(&m)
        .map_err(|e| unsupported(format!("native mesh validation: {e:?}")))?;
    let uses = info.get_entry_point(0);
    let mut l = Layouter::default();
    l.update(m.to_ctx()).map_err(|e| invalid(e.to_string()))?;
    let threads = s.threads.ok_or_else(|| invalid("missing mesh workgroup"))?;
    if threads != m.entry_points[0].workgroup_size {
        return Err(invalid("resolved workgroup size differs from source"));
    }
    let payload_bytes = m.entry_points[0]
        .task_payload
        .filter(|_| s.payload.is_some())
        .map(|id| {
            let ty = m.global_variables[id].ty;
            l[ty]
                .size
                .checked_next_multiple_of(16)
                .filter(|&n| n > 0 && n <= MAX_PAYLOAD)
                .ok_or_else(|| unsupported("mesh payload allocation exceeds Metal limit"))
        })
        .transpose()?
        .unwrap_or(0);
    let task_payload_bytes = if s.model == Model::TaskEXT {
        if payload_bytes > 0 {
            payload_bytes
        } else {
            16
        }
    } else {
        0
    };
    let plan = BindingPlan::for_entry(&m, uses, &options.bindings, options.limits, false)
        .map_err(|e| unsupported(e.to_string()))?;
    let shared_bytes: u32 = plan.threadgroup_memory.iter().map(|v| v.length).sum();
    if shared_bytes > MAX_SHARED {
        return Err(unsupported("mesh shared storage exceeds 32 KiB"));
    }
    let object_threadgroup_lengths = plan
        .threadgroup_memory
        .iter()
        .filter(|_| s.model == Model::TaskEXT)
        .map(|v| v.length)
        .collect();
    let (topology, max_vertices, max_primitives) = if let Some(ref mi) = m.entry_points[0].mesh_info
    {
        let mo = outputs(s, &m, &l, mi)?;
        (Some(mo.topology), mo.max_vertices, mo.max_primitives)
    } else {
        (None, 0, 0)
    };
    let entry = if s.model == Model::TaskEXT {
        "vk_object"
    } else {
        "vk_mesh"
    };
    m.entry_points[0].name = entry.into();
    let writer = msl::Options {
        lang_version: MSL.into(),
        per_entry_point_map: [(entry.into(), plan.naga_resources())].into(),
        fake_missing_bindings: false,
        zero_initialize_workgroup_memory: false,
        force_loop_bounding: false,
        // Apple9+ supports up to 1,048,575 total mesh threadgroups (65,535 per dim);
        // Apple7/8 stays bounded at 1,024 via the device properties and pipeline descriptor.
        task_dispatch_limits: Some(TaskDispatchLimits {
            max_mesh_workgroups_per_dim: 65_535,
            max_mesh_workgroups_total: 1_048_575,
        }),
        ..Default::default()
    };
    let pipeline = msl::PipelineOptions {
        allow_and_force_point_size: s.topology == Some(Topology::Points),
        ..Default::default()
    };
    let (msl_body, names) = msl::write_string(&m, &info, &writer, &pipeline)
        .map_err(|e| unsupported(format!("mesh MSL: {e}")))?;
    if !matches!(names.entry_point_names.as_slice(), [Ok(name)] if name == entry) {
        return Err(unsupported(format!(
            "mesh MSL exports: {:?}",
            names.entry_point_names
        )));
    }
    let stripped = strip_naga_msl_prologue(&msl_body)
        .ok_or_else(|| unsupported("unexpected Naga Metal prologue"))?;
    let ns = format!("pf_{}", crate::vulkan_store::digest(stripped.as_bytes()));
    let msl = format!(
        "#include <metal_stdlib>\n#include <simd/simd.h>\nnamespace {ns} {{\nusing metal::uint3;\n{stripped}\n}}\n"
    );
    Ok(VulkanMeshStage {
        msl,
        function_name: format!("{ns}::{entry}"),
        threads,
        payload_bytes,
        task_payload_bytes,
        object_threadgroup_lengths,
        plan,
        topology,
        max_vertices,
        max_primitives,
    })
}
