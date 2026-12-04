//! A geometry group uses one ABI throughout. Both recipe coverage and live
//! creation take this path, including original signature checks on cache hits.
use super::*;
use dxil_metal::native_dxil::geometry::{
    VertexFetch, MESH_ENTRY, OBJECT_ENTRY, PAYLOAD_BYTES, ROUTED_FRAGMENT_ENTRY,
};
use dxil_metal::{CompileRequest, LinkedStages, StageVariants};

/// Own the exact stage options used by live rendering, coverage and prewarm.
/// Reference groups additionally synthesize stage-in after obtaining the VS.
pub struct GeometryRequests<'a> {
    rs: &'a RootSignature,
    vs: &'a [u8],
    gs: &'a [u8],
    ps: Option<&'a [u8]>,
    vs_opts: CompileOptions,
    gs_opts: CompileOptions,
    ps_opts: CompileOptions,
}

impl<'a> GeometryRequests<'a> {
    /// Pass the resolved blend state and select a single ABI for the whole group.
    pub fn new(
        d: &GraphicsDesc<'a>,
        gs_bytes: &'a [u8],
        rs: &'a RootSignature,
        blend: &BlendState,
        native: bool,
    ) -> Self {
        let mut ps_opts = pixel_options(blend, &d.rtv_formats, d.sample_count, d.sample_mask);
        if native && d.ps.is_some_and(native::geometry::reads_array_index) {
            ps_opts.geometry_tessellation_emulation = true;
            ps_opts.metal_function_name = Some(ROUTED_FRAGMENT_ENTRY.into());
        }
        Self {
            rs,
            vs: d.vs,
            gs: gs_bytes,
            ps: d.ps,
            vs_opts: CompileOptions {
                geometry_tessellation_emulation: true,
                stage_in_mode: StageInMode::SeparateFunction,
                input_topology: Some(crate::topology::input_topology(d.topology_type)),
                metal_function_name: native.then(|| OBJECT_ENTRY.into()),
                ..Default::default()
            },
            gs_opts: CompileOptions {
                geometry_tessellation_emulation: true,
                metal_function_name: native.then(|| MESH_ENTRY.into()),
                ..Default::default()
            },
            ps_opts,
        }
    }

    /// Pair both ABIs for a single cache decision, including any pixel specialization.
    pub fn variants<'b>(&'b self, native: &'b Self) -> LinkedStages<StageVariants<'b>> {
        LinkedStages {
            vertex: StageVariants {
                reference: self.vertex(),
                native_options: &native.vs_opts,
            },
            tessellation: None,
            geometry: Some(StageVariants {
                reference: self.geometry(),
                native_options: &native.gs_opts,
            }),
            pixel: self.fragment().map(|reference| StageVariants {
                reference,
                native_options: &native.ps_opts,
            }),
        }
    }

    pub fn vertex(&self) -> CompileRequest<'_> {
        CompileRequest::new(self.vs, Some(self.rs), &self.vs_opts).stage(ShaderStage::Vertex)
    }

    pub fn geometry(&self) -> CompileRequest<'_> {
        CompileRequest::new(self.gs, Some(self.rs), &self.gs_opts).stage(ShaderStage::Geometry)
    }

    pub fn fragment(&self) -> Option<CompileRequest<'_>> {
        self.ps.map(|bytes| {
            CompileRequest::new(bytes, Some(self.rs), &self.ps_opts).stage(ShaderStage::Fragment)
        })
    }
}

pub(super) struct Stages {
    pub vs: Arc<CompiledShader>,
    pub gs: Arc<CompiledShader>,
    pub ps: Option<Arc<CompiledShader>>,
    pub stage_in: Option<Arc<CompiledShader>>,
    pub native_fetch: Option<Box<VertexFetch>>,
    pub vertex_slots: u32,
    pub vertex_output_size: u32,
    pub needs_draw_params: bool,
    pub max_input_prims: u32,
    pub gs_instance_count: u32,
}

impl Stages {
    pub fn load(
        rs: &RootSignature,
        d: &GraphicsDesc<'_>,
        gs_bytes: &[u8],
        blend: &BlendState,
        recipe_key: u128,
        coverage: bool,
    ) -> Result<Self, String> {
        let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
        let requests = GeometryRequests::new(d, gs_bytes, rs, blend, false);
        let native = GeometryRequests::new(d, gs_bytes, rs, blend, true);
        let (stages, contract) = sp
            .compile_emulated_graphics(recipe_key, &requests.variants(&native), || {
                preflight_native_geometry(d, gs_bytes).map_err(Into::into)
            })
            .map_err(|e| e.to_string())?;
        let vs = stages.vertex;
        let gs = stages
            .geometry
            .expect("geometry group includes its geometry stage");
        let ps = stages.pixel;
        let StageInfo::Vertex {
            needs_draw_params,
            vertex_output_size_in_bytes,
            inputs,
            ..
        } = &vs.reflection.info
        else {
            return Err(format!(
                "geometry PSO: vertex shader without vertex reflection: {:?}",
                vs.reflection.info
            ));
        };
        let (stage_in, vertex_slots) = if let Some(c) = &contract {
            (None, c.fetch.slots)
        } else {
            reference_layout(sp, d, &vs, inputs, requests.vertex().options, coverage)?
        };
        let StageInfo::Geometry {
            max_input_primitives_per_mesh_threadgroup,
            instance_count,
            ..
        } = gs.reflection.info
        else {
            return Err(format!(
                "geometry PSO: geometry shader without geometry reflection: {:?}",
                gs.reflection.info
            ));
        };
        if let Some(c) = &contract {
            c.validate(&vs, &gs, ps.as_deref())?;
        }
        Ok(Self {
            vertex_output_size: *vertex_output_size_in_bytes,
            needs_draw_params: *needs_draw_params,
            max_input_prims: max_input_primitives_per_mesh_threadgroup.max(1),
            gs_instance_count: instance_count.max(1),
            vs,
            gs,
            ps,
            stage_in,
            vertex_slots,
            native_fetch: contract.map(|c| c.fetch),
        })
    }

    pub fn key(
        &self,
        d: &GraphicsDesc<'_>,
        blend: BlendState,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> u128 {
        GraphicsPipeline::geometry_pso_cache_key(
            self.vs.key,
            self.gs.key,
            self.stage_in.as_ref().map_or(0, |s| s.key),
            self.ps.as_ref().map_or(0, |s| s.key),
            self.vertex_output_size,
            blend,
            d,
            immut_opt,
            pso_opt_v2,
        )
    }

    pub fn functions(&self, desc: &MTL4MeshRenderPipelineDescriptor) -> Result<(), String> {
        let vlib = library(&self.vs)?;
        let glib = library(&self.gs)?;
        if self.native_fetch.is_some() {
            desc.setObjectFunctionDescriptor(Some(&shader_function_descriptor(&vlib, &self.vs)));
            desc.setMeshFunctionDescriptor(Some(&shader_function_descriptor(&glib, &self.gs)));
            desc.setPayloadMemoryLength(PAYLOAD_BYTES as usize);
            desc.setMaxTotalThreadsPerObjectThreadgroup(
                dxil_metal::native_dxil::geometry::ASSEMBLY_THREADS,
            );
            desc.setMaxTotalThreadsPerMeshThreadgroup(1);
            desc.setMaxTotalThreadgroupsPerMeshGrid(self.gs_instance_count as usize);
        } else {
            let obj_name = format!("{}.dxil_irconverter_object_shader", self.vs.function_name);
            let off: [u8; 1] = [0];
            let obj_fn = specialized_function_descriptor(
                &vlib,
                &obj_name,
                &self.vs,
                &[("tessellationEnabled", MTLDataType::Bool, &off)],
            );
            desc.setObjectFunctionDescriptor(Some(&obj_fn));
            if let Some(si) = &self.stage_in {
                let silib = library(si)?;
                let sifn: Retained<MTL4FunctionDescriptor> =
                    Retained::into_super(function_descriptor(&silib, &si.function_name));
                let linked = NSArray::from_retained_slice(&[sifn]);
                let linking = MTL4StaticLinkingDescriptor::new();
                linking.setFunctionDescriptors(Some(&linked));
                desc.setObjectStaticLinkingDescriptor(Some(&linking));
            }
            let vs_out_bytes = (self.vertex_output_size as i32).to_ne_bytes();
            let mesh_fn = specialized_function_descriptor(
                &glib,
                &self.gs.function_name,
                &self.gs,
                &[
                    ("tessellationEnabled", MTLDataType::Bool, &off),
                    ("streamOutEnabled", MTLDataType::Bool, &off),
                    (
                        "vertex_shader_output_size_fc",
                        MTLDataType::Int,
                        &vs_out_bytes,
                    ),
                ],
            );
            desc.setMeshFunctionDescriptor(Some(&mesh_fn));
            desc.setPayloadMemoryLength(16384);
            desc.setMaxTotalThreadgroupsPerMeshGrid(
                crate::mesh::MAX_MESH_GRID_THREADGROUPS as usize,
            );
        }
        if let Some(ps) = &self.ps {
            let plib = library(ps)?;
            desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor(&plib, ps)));
        }
        Ok(())
    }
}

pub(super) fn reference_layout(
    sp: &ShaderPipeline,
    d: &GraphicsDesc<'_>,
    vs: &CompiledShader,
    inputs: &[dxil_metal::VertexAttribute],
    opts: &CompileOptions,
    coverage: bool,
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
    // Preserve the historical optional stage-in request for input-less MSC
    // shaders. Coverage must still report a missing cached library.
    let stage_in = match sp.stage_in(vs, &layout, opts) {
        Ok(si) => Some(si),
        Err(e) if !inputs.is_empty() || !layout.is_empty() => {
            return Err(format!("stage-in synthesis: {e}"))
        }
        Err(dxil_metal::Error::Load(msg)) if coverage => return Err(msg),
        Err(_) => None,
    };
    validate_stage_in(stage_in.as_deref())?;
    Ok((stage_in, slots))
}
