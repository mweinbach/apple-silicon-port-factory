//! A single preparation path for live builds and exact archive lookup.
//! A group uses one ABI throughout. The reference requests and stage-in
//! layout are also the historical portable cache keys.
use super::*;
use dxil_metal::{
    native_dxil::{self, geometry::VertexFetch, tessellation as tess},
    CompilerPolicy,
};

struct Contract {
    fetch: VertexFetch,
    link: tess::Link,
    fragment: NativeFragment,
}

fn error(e: native_dxil::Error) -> NativeGraphicsError {
    match e {
        native_dxil::Error::Invalid(s) => NativeGraphicsError::Invalid(s),
        native_dxil::Error::Unsupported(s) => NativeGraphicsError::Unsupported(s),
    }
}

fn inspect(
    d: &GraphicsDesc<'_>,
    hs: &[u8],
    ds: &[u8],
    gs: Option<&[u8]>,
) -> Result<Contract, NativeGraphicsError> {
    if d.topology_type != crate::topology::topology_type::PATCH {
        return Err(NativeGraphicsError::Invalid(
            "tessellation requires patch topology".into(),
        ));
    }
    let link = tess::check_link(d.vs, hs, ds, gs, d.ps).map_err(error)?;
    let fetch = VertexFetch::new(d.vs, &d.input_layout).map_err(error)?;
    let fragment = preflight_native_fragment(
        d.ps,
        &d.blend,
        &d.rtv_formats,
        d.dsv_format,
        d.sample_count,
        d.sample_mask,
    )?;
    Ok(Contract {
        link,
        fetch,
        fragment,
    })
}

/// Check original signatures, topology, input layout and portable output
/// state. Instruction translation and Metal static linking are separate.
pub fn preflight_native_tessellation(
    d: &GraphicsDesc<'_>,
    hs: &[u8],
    ds: &[u8],
    gs: Option<&[u8]>,
) -> Result<(), NativeGraphicsError> {
    inspect(d, hs, ds, gs).map(drop)
}

pub(super) struct Prepared {
    pub vs: Arc<CompiledShader>,
    pub ps: Option<Arc<CompiledShader>>,
    pub emulation: TessellationEmulation,
    pub vertex_slots: u32,
    pub needs_draw_params: bool,
}

fn reference_input(
    sp: &ShaderPipeline,
    d: &GraphicsDesc<'_>,
    vs: &CompiledShader,
    inputs: &[dxil_metal::VertexAttribute],
    opts: &CompileOptions,
) -> Result<(Option<Arc<CompiledShader>>, u32), String> {
    let mut layout = d.input_layout.clone();
    dxil_metal::compiler::resolve_append_aligned(
        &mut layout,
        crate::format_ext::vertex_format_size,
    );
    let mut slots = 0;
    for inp in inputs {
        let slot = if let Some(e) = layout
            .iter()
            .find(|e| semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
        {
            e.input_slot
        } else {
            layout.push(InputElement {
                semantic_name: inp.name.clone(),
                semantic_index: 0,
                format: infer_vertex_input_format(d.vs, &inp.name),
                input_slot: MAX_VERTEX_SLOTS - 1,
                aligned_byte_offset: 0,
                input_slot_class: 1,
                instance_data_step_rate: 0,
            });
            MAX_VERTEX_SLOTS - 1
        };
        if slot < MAX_VERTEX_SLOTS {
            slots |= 1 << slot;
        }
    }
    let stage_in = match sp.stage_in(vs, &layout, opts) {
        Ok(si) => Some(si),
        // Some reference libraries have no stage-in when the IA is empty.
        // A cache load error must still fail in both live and expected paths.
        Err(e)
            if inputs.is_empty()
                && layout.is_empty()
                && !matches!(e, dxil_metal::Error::Load(_)) =>
        {
            None
        }
        Err(e) => return Err(format!("stage-in synthesis: {e}")),
    };
    validate_stage_in(stage_in.as_deref())?;
    Ok((stage_in, slots))
}

impl Prepared {
    pub(super) fn new(
        rs: &RootSignature,
        d: &GraphicsDesc<'_>,
        hs_dxil: &[u8],
        ds_dxil: &[u8],
        gs_dxil: Option<&[u8]>,
        blend: &BlendState,
    ) -> Result<Self, String> {
        let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
        let contract = if sp.policy() == CompilerPolicy::Native {
            Some(inspect(d, hs_dxil, ds_dxil, gs_dxil).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let compile = |stage, bytes: &[u8], opts: &CompileOptions| {
            if contract.is_some() {
                sp.compile_stage(stage, bytes, Some(rs), opts)
                    .map_err(|e| format!("tessellation {stage:?}: {e}"))
            } else {
                compile_msc_link_stage(stage, bytes, rs, opts)
            }
        };
        let vs_opts = tess::stage_options(ShaderStage::Vertex);
        let vs = compile(ShaderStage::Vertex, d.vs, &vs_opts)?;
        let hs = compile(
            ShaderStage::Hull,
            hs_dxil,
            &tess::stage_options(ShaderStage::Hull),
        )?;
        let ds = compile(
            ShaderStage::Domain,
            ds_dxil,
            &tess::stage_options(ShaderStage::Domain),
        )?;
        let gs = gs_dxil
            .map(|b| {
                compile(
                    ShaderStage::Geometry,
                    b,
                    &tess::stage_options(ShaderStage::Geometry),
                )
            })
            .transpose()?;
        let ps_opts = pixel_options(blend, &d.rtv_formats, d.sample_count, d.sample_mask);
        let ps =
            d.ps.map(|b| compile(ShaderStage::Fragment, b, &ps_opts))
                .transpose()?;

        let StageInfo::Vertex {
            needs_draw_params,
            vertex_output_size_in_bytes,
            ref inputs,
            ..
        } = vs.reflection.info
        else {
            return Err("tessellation PSO lacks vertex reflection".into());
        };
        let (native_fetch, stage_in, vertex_slots) = if let Some(c) = contract {
            c.link
                .validate(&vs, &hs, &ds, gs.as_deref())
                .map_err(|e| e.to_string())?;
            c.fragment.validate(ps.as_deref())?;
            let slots = c.fetch.slots;
            (Some(Box::new(c.fetch)), None, slots)
        } else {
            let (si, slots) = reference_input(sp, d, &vs, inputs, &vs_opts)?;
            (None, si, slots)
        };
        let StageInfo::Hull {
            max_patches_per_object_threadgroup,
            max_object_threads_per_patch,
            input_control_point_count,
            tessellator_output_primitive,
            max_tessellation_factor,
            ..
        } = hs.reflection.info
        else {
            return Err("tessellation PSO lacks hull reflection".into());
        };
        let StageInfo::Domain {
            max_input_prims_per_mesh_threadgroup: ds_prims,
            ..
        } = ds.reflection.info
        else {
            return Err("tessellation PSO lacks domain reflection".into());
        };
        let (prims, instances) = match gs.as_deref().map(|s| &s.reflection.info) {
            Some(StageInfo::Geometry {
                max_input_primitives_per_mesh_threadgroup,
                instance_count,
                ..
            }) => (
                (*max_input_primitives_per_mesh_threadgroup).max(1),
                (*instance_count).max(1),
            ),
            Some(_) => return Err("tessellation PSO lacks geometry reflection".into()),
            None => (ds_prims.max(1), if native_fetch.is_some() { 0 } else { 1 }),
        };
        let emulation = TessellationEmulation {
            hs,
            ds,
            gs,
            stage_in,
            native_fetch,
            output_primitive: tessellator_output_primitive,
            vs_output_size_in_bytes: vertex_output_size_in_bytes,
            gs_max_input_primitives_per_mesh_threadgroup: prims,
            hs_max_patches_per_object_threadgroup: max_patches_per_object_threadgroup.max(1),
            hs_input_control_point_count: input_control_point_count.max(1),
            hs_max_object_threads_per_patch: max_object_threads_per_patch.max(1),
            hs_max_tessellation_factor: if max_tessellation_factor.is_finite()
                && max_tessellation_factor > 0.0
            {
                max_tessellation_factor
            } else {
                64.0
            },
            gs_instance_count: instances,
        };
        Ok(Self {
            vs,
            ps,
            emulation,
            vertex_slots,
            needs_draw_params,
        })
    }

    pub(super) fn key(
        &self,
        blend: BlendState,
        d: &GraphicsDesc<'_>,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> u128 {
        let e = &self.emulation;
        GraphicsPipeline::tessellation_pso_cache_key(
            self.vs.key,
            e.hs.key,
            e.ds.key,
            e.gs.as_ref().map_or(0, |s| s.key),
            e.stage_in.as_ref().map_or(0, |s| s.key),
            self.ps.as_ref().map_or(0, |s| s.key),
            e.vs_output_size_in_bytes,
            e.output_primitive,
            e.hs_max_tessellation_factor,
            blend,
            d,
            immut_opt,
            pso_opt_v2,
        )
    }

    pub(super) fn configure(&self, desc: &MTL4MeshRenderPipelineDescriptor) -> Result<(), String> {
        if self.emulation.native_fetch.is_some() {
            let e = &self.emulation;
            let vs = library(&self.vs)?;
            let hs = library(&e.hs)?;
            let ds = library(&e.ds)?;
            desc.setObjectFunctionDescriptor(Some(&shader_function_descriptor(&hs, &e.hs)));
            let linking = MTL4StaticLinkingDescriptor::new();
            linking.setFunctionDescriptors(Some(&NSArray::from_retained_slice(&[
                shader_function_descriptor(&vs, &self.vs),
            ])));
            desc.setObjectStaticLinkingDescriptor(Some(&linking));
            if let Some(g) = &e.gs {
                let gs = library(g)?;
                let function = Retained::into_super(function_descriptor(&gs, tess::GEOMETRY_ENTRY));
                desc.setMeshFunctionDescriptor(Some(&function));
                let linking = MTL4StaticLinkingDescriptor::new();
                linking.setFunctionDescriptors(Some(&NSArray::from_retained_slice(&[
                    shader_function_descriptor(&ds, &e.ds),
                ])));
                desc.setMeshStaticLinkingDescriptor(Some(&linking));
            } else {
                let name = tess::mesh_entry(e.output_primitive).map_err(|e| e.to_string())?;
                let function = Retained::into_super(function_descriptor(&ds, name));
                desc.setMeshFunctionDescriptor(Some(&function));
            }
            desc.setPayloadMemoryLength(tess::PAYLOAD_BYTES as usize);
        } else {
            self.configure_reference(desc)?;
            desc.setPayloadMemoryLength(16384);
        }
        if let Some(ps) = &self.ps {
            let plib = library(ps)?;
            desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor(&plib, ps)));
        }
        Ok(())
    }

    fn configure_reference(&self, desc: &MTL4MeshRenderPipelineDescriptor) -> Result<(), String> {
        let vs = &self.vs;
        let e = &self.emulation;
        let hs = &e.hs;
        let ds = &e.ds;
        let gs = &e.gs;
        let stage_in = &e.stage_in;
        let output_primitive = e.output_primitive;
        let vertex_output_size = e.vs_output_size_in_bytes;
        let max_tess_factor = e.hs_max_tessellation_factor;
        let vlib = library(vs)?;
        let hlib = library(hs)?;
        let dlib = library(ds)?;

        // Object stage: VS wrapper specialized with tessellationEnabled = true,
        // statically linked with stage-in function + irconverter_hull_shader.
        let tess_on: [u8; 1] = [1];
        let obj_name = format!("{}.dxil_irconverter_object_shader", vs.function_name);
        let obj_fn = specialized_function_descriptor(
            &vlib,
            &obj_name,
            vs,
            &[("tessellationEnabled", MTLDataType::Bool, &tess_on)],
        );
        desc.setObjectFunctionDescriptor(Some(&obj_fn));

        let vs_out_bytes = (vertex_output_size as i32).to_ne_bytes();
        let max_tess_bytes = max_tess_factor.to_ne_bytes();
        let hull_fn = specialized_function_descriptor(
            &hlib,
            "irconverter_hull_shader",
            hs,
            &[
                (
                    "vertex_shader_output_size_fc",
                    MTLDataType::Int,
                    &vs_out_bytes,
                ),
                (
                    "max_tessellation_factor_fc",
                    MTLDataType::Float,
                    &max_tess_bytes,
                ),
            ],
        );
        let mut obj_linked: Vec<Retained<MTL4FunctionDescriptor>> = Vec::with_capacity(2);
        if let Some(si) = stage_in {
            let silib = library(si)?;
            obj_linked.push(Retained::into_super(function_descriptor(
                &silib,
                &si.function_name,
            )));
        }
        obj_linked.push(hull_fn);
        let obj_linking = MTL4StaticLinkingDescriptor::new();
        obj_linking.setFunctionDescriptors(Some(&NSArray::from_retained_slice(&obj_linked)));
        desc.setObjectStaticLinkingDescriptor(Some(&obj_linking));

        // Mesh stage: either real GS (tessellationEnabled = true) or MSC's passthrough
        // geometry shader inside domainLibrary, statically linked with irconverter_tessellator
        // + irconverter_dxil_domain_shader.
        let mesh_fn = if let Some(g) = gs {
            let glib = library(g)?;
            let so_off: [u8; 1] = [0];
            specialized_function_descriptor(
                &glib,
                &g.function_name,
                g,
                &[
                    ("tessellationEnabled", MTLDataType::Bool, &tess_on),
                    ("streamOutEnabled", MTLDataType::Bool, &so_off),
                    (
                        "vertex_shader_output_size_fc",
                        MTLDataType::Int,
                        &vs_out_bytes,
                    ),
                ],
            )
        } else {
            let passthrough_name = match output_primitive {
                1 => dxil_metal::runtime::POINT_PASSTHROUGH_GEOMETRY_SHADER,
                2 => dxil_metal::runtime::LINE_PASSTHROUGH_GEOMETRY_SHADER,
                _ => dxil_metal::runtime::TRIANGLE_PASSTHROUGH_GEOMETRY_SHADER,
            };
            Retained::into_super(function_descriptor(&dlib, passthrough_name))
        };
        desc.setMeshFunctionDescriptor(Some(&mesh_fn));

        let tess_fn = specialized_function_descriptor(
            &hlib,
            "irconverter_tessellator",
            hs,
            &[
                (
                    "vertex_shader_output_size_fc",
                    MTLDataType::Int,
                    &vs_out_bytes,
                ),
                (
                    "max_tessellation_factor_fc",
                    MTLDataType::Float,
                    &max_tess_bytes,
                ),
            ],
        );
        let domain_fn =
            specialized_function_descriptor(&dlib, "irconverter_dxil_domain_shader", ds, &[]);
        let mesh_linked = NSArray::from_retained_slice(&[tess_fn, domain_fn]);
        let mesh_linking = MTL4StaticLinkingDescriptor::new();
        mesh_linking.setFunctionDescriptors(Some(&mesh_linked));
        desc.setMeshStaticLinkingDescriptor(Some(&mesh_linking));

        Ok(())
    }
}

impl TessellationEmulation {
    pub(crate) fn check_patch_size(&self, topology: u32) -> Result<(), String> {
        if self.native_fetch.is_some() {
            let actual = crate::topology::topology(topology).map_or(0, |t| t.patch_control_points);
            if actual != self.hs_input_control_point_count {
                return Err(format!(
                    "tessellation draw has {actual} control points per patch, hull requires {}",
                    self.hs_input_control_point_count
                ));
            }
        }
        Ok(())
    }

    // Each object may launch 1024 groups. A linked GS needs one per
    // invocation, including each instance of all 8192 possible triangles.
    pub(crate) fn geometry_batches(&self) -> Option<u32> {
        (self.native_fetch.is_some() && self.gs.is_some()).then(|| {
            (tess::MAX_PRIMITIVES * self.gs_instance_count).div_ceil(tess::GROUPS_PER_OBJECT)
        })
    }

    pub(crate) fn vertices<'a>(
        &self,
        vbs: &[(u64, u32, u32)],
        bytes: &'a mut [u8; 1008],
    ) -> &'a [u8] {
        for (slot, dst) in bytes[..31 * 16].chunks_exact_mut(16).enumerate() {
            let (addr, length, stride) = vbs.get(slot).copied().unwrap_or_default();
            dst.copy_from_slice(
                &dxil_metal::runtime::RuntimeVertexBuffer {
                    addr,
                    length,
                    stride,
                }
                .to_bytes(),
            );
        }
        if let Some(fetch) = &self.native_fetch {
            bytes[31 * 16..].copy_from_slice(fetch.bytes());
            bytes
        } else {
            &bytes[..31 * 16]
        }
    }

    pub(crate) fn draw_info<'a>(
        &self,
        info: dxil_metal::runtime::RuntimeDrawInfo,
        index_bytes: u32,
        bytes: &'a mut [u8; 32],
    ) -> &'a [u8] {
        bytes[..24].copy_from_slice(&info.to_bytes());
        if self.native_fetch.is_some() {
            bytes[24..28].copy_from_slice(&index_bytes.to_le_bytes());
            bytes
        } else {
            &bytes[..24]
        }
    }
}
