//! A single preparation path for live builds and exact archive lookup.
//! A group uses one ABI throughout. The reference requests and stage-in
//! layout are also the historical portable cache keys.
use super::*;
use dxil_metal::{
    native_dxil::{self, geometry::VertexFetch, tessellation as tess},
    CompileRequest, LinkedStages, StageVariants,
};

/// Portable expectations for the whole linked group, including absent stages.
#[derive(Debug)]
pub struct NativeTessellation {
    fetch: Box<VertexFetch>,
    link: tess::Link,
    fragment: NativeFragment,
    routed_fragment: bool,
}

fn error(e: native_dxil::Error) -> NativeGraphicsError {
    match e {
        native_dxil::Error::Invalid(s) => NativeGraphicsError::Invalid(s),
        native_dxil::Error::Unsupported(s) => NativeGraphicsError::Unsupported(s),
    }
}

/// Validate original signatures, topology, input layout and portable output
/// state without a compiler or a Metal device.
pub fn preflight_native_tessellation(
    d: &GraphicsDesc<'_>,
    hs: &[u8],
    ds: &[u8],
    gs: Option<&[u8]>,
) -> Result<NativeTessellation, NativeGraphicsError> {
    if d.topology_type != crate::topology::topology_type::PATCH {
        return Err(NativeGraphicsError::Invalid(
            "tessellation requires patch topology".into(),
        ));
    }
    if d.strip_cut > 2 {
        return Err(NativeGraphicsError::Invalid(format!(
            "invalid strip cut {}",
            d.strip_cut
        )));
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
    Ok(NativeTessellation {
        link,
        fetch: Box::new(fetch),
        fragment,
        routed_fragment: d.ps.is_some_and(native::geometry::reads_array_index),
    })
}

impl NativeTessellation {
    pub fn vertex_fetch(&self) -> &VertexFetch {
        &self.fetch
    }

    /// Check artifact producers, reflection and the complete link ABI on both
    /// cold compilation and cache hits.
    pub fn validate(
        &self,
        vs: &CompiledShader,
        hs: &CompiledShader,
        ds: &CompiledShader,
        gs: Option<&CompiledShader>,
        ps: Option<&CompiledShader>,
    ) -> Result<(), String> {
        self.link
            .validate(vs, hs, ds, gs)
            .map_err(|e| e.to_string())?;
        self.fragment.validate(ps)?;
        if self.routed_fragment
            != ps.is_some_and(|p| p.function_name == native_dxil::geometry::ROUTED_FRAGMENT_ENTRY)
        {
            return Err("incompatible tessellation fragment array indices".into());
        }
        Ok(())
    }
}

/// Stage requests shared by native selection, reference replay and live builds.
/// The reference path additionally uses its historical stage-in request.
pub struct TessellationRequests<'a> {
    rs: &'a RootSignature,
    vs: &'a [u8],
    hs: &'a [u8],
    ds: &'a [u8],
    gs: Option<&'a [u8]>,
    ps: Option<&'a [u8]>,
    vs_opts: CompileOptions,
    hs_opts: CompileOptions,
    ds_opts: CompileOptions,
    gs_opts: CompileOptions,
    ps_opts: CompileOptions,
}

impl<'a> TessellationRequests<'a> {
    /// Pass the resolved blend state. Select a single ABI for the entire group.
    pub fn new(
        d: &GraphicsDesc<'a>,
        hs: &'a [u8],
        ds: &'a [u8],
        gs: Option<&'a [u8]>,
        rs: &'a RootSignature,
        blend: &BlendState,
        native: bool,
    ) -> Self {
        let opts = if native {
            tess::stage_options
        } else {
            tess::reference_options
        };
        let (mut hs_opts, mut ds_opts) = if native && gs.is_none() {
            if crate::metal::native::compat_relaxed_placements() {
                tess::check_link(d.vs, hs, ds, None, d.ps)
                    .ok()
                    .map(|l| l.native_compat_pair_options())
            } else if cfg!(feature = "experimental-compact-tessellation") {
                tess::check_link(d.vs, hs, ds, None, d.ps)
                    .ok()
                    .map(|l| l.native_pair_options())
            } else {
                None
            }
        } else {
            None
        }
        .unwrap_or_else(|| (opts(ShaderStage::Hull), opts(ShaderStage::Domain)));
        let mut vs_opts = opts(ShaderStage::Vertex);
        let mut gs_opts = opts(ShaderStage::Geometry);
        // Apple MSC statically links VS+stage_in+HS and GS/DS+HS+DS and embeds
        // `irc.compat.vertex_position_inf_to_nan` as a module flag, so all
        // stages in a tessellation group must agree on it. Our native compiler
        // still sanitizes only the final rasterizing `[[position]]` output.
        for o in [&mut vs_opts, &mut hs_opts, &mut ds_opts, &mut gs_opts] {
            o.compatibility_flags |= dxil_metal::compat::VERTEX_POSITION_INF_TO_NAN;
        }
        Self {
            rs,
            vs: d.vs,
            hs,
            ds,
            gs,
            ps: d.ps,
            vs_opts,
            hs_opts,
            ds_opts,
            gs_opts,
            ps_opts: prepare::emulated_pixel_options(d, blend, native),
        }
    }
    /// Use the same ordered stages for capture, build, and cache-only lookup.
    pub fn variants<'b>(&'b self, native: &'b Self) -> LinkedStages<StageVariants<'b>> {
        LinkedStages {
            vertex: StageVariants {
                reference: self.vertex(),
                native_options: &native.vs_opts,
            },
            tessellation: Some((
                StageVariants {
                    reference: self.hull(),
                    native_options: &native.hs_opts,
                },
                StageVariants {
                    reference: self.domain(),
                    native_options: &native.ds_opts,
                },
            )),
            geometry: self.geometry().map(|reference| StageVariants {
                reference,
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
    pub fn hull(&self) -> CompileRequest<'_> {
        CompileRequest::new(self.hs, Some(self.rs), &self.hs_opts).stage(ShaderStage::Hull)
    }
    pub fn domain(&self) -> CompileRequest<'_> {
        CompileRequest::new(self.ds, Some(self.rs), &self.ds_opts).stage(ShaderStage::Domain)
    }
    pub fn geometry(&self) -> Option<CompileRequest<'_>> {
        self.gs.map(|b| {
            CompileRequest::new(b, Some(self.rs), &self.gs_opts).stage(ShaderStage::Geometry)
        })
    }
    pub fn fragment(&self) -> Option<CompileRequest<'_>> {
        self.ps.map(|b| {
            CompileRequest::new(b, Some(self.rs), &self.ps_opts).stage(ShaderStage::Fragment)
        })
    }
}

pub(super) struct Prepared {
    pub vs: Arc<CompiledShader>,
    pub ps: Option<Arc<CompiledShader>>,
    pub emulation: TessellationEmulation,
    pub vertex_slots: u32,
    pub needs_draw_params: bool,
}

impl Prepared {
    pub(super) fn new(
        rs: &RootSignature,
        d: &GraphicsDesc<'_>,
        hs_dxil: &[u8],
        ds_dxil: &[u8],
        gs_dxil: Option<&[u8]>,
        blend: &BlendState,
        recipe: u128,
        coverage: bool,
    ) -> Result<Self, String> {
        let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
        let requests = TessellationRequests::new(d, hs_dxil, ds_dxil, gs_dxil, rs, blend, false);
        let native = TessellationRequests::new(d, hs_dxil, ds_dxil, gs_dxil, rs, blend, true);
        let (stages, contract) = sp
            .compile_emulated_graphics(recipe, &requests.variants(&native), || {
                preflight_native_tessellation(d, hs_dxil, ds_dxil, gs_dxil).map_err(Into::into)
            })
            .map_err(|e| e.to_string())?;
        let vs = stages.vertex;
        let (hs, ds) = stages
            .tessellation
            .expect("hull and domain requests supplied");
        let gs = stages.geometry;
        let ps = stages.pixel;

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
            c.validate(&vs, &hs, &ds, gs.as_deref(), ps.as_deref())?;
            let slots = c.fetch.slots;
            (Some(c.fetch), None, slots)
        } else {
            let (si, slots) = geometry::reference_layout(
                sp,
                d,
                &vs,
                inputs,
                requests.vertex().options,
                coverage,
            )?;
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
        let native_direct = native_fetch.is_some()
            && crate::metal::native::policy::initial_graphics_admission(
                crate::metal::native::policy::AdmissionMode::active(),
                [
                    Some(vs.as_ref()),
                    Some(hs.as_ref()),
                    Some(ds.as_ref()),
                    gs.as_deref(),
                    ps.as_deref(),
                ]
                .into_iter()
                .flatten(),
                false,
            ) == crate::metal::native::policy::DIRECT_ALWAYS;
        let emulation = TessellationEmulation {
            hs,
            ds,
            gs,
            stage_in,
            native_fetch,
            native_direct,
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
                let function = shader_function_descriptor(&gs, g);
                desc.setMeshFunctionDescriptor(Some(&function));
                let linking = MTL4StaticLinkingDescriptor::new();
                linking.setFunctionDescriptors(Some(&NSArray::from_retained_slice(&[
                    shader_function_descriptor(&ds, &e.ds),
                ])));
                desc.setMeshStaticLinkingDescriptor(Some(&linking));
            } else {
                let name = tess::mesh_entry(e.output_primitive).map_err(|e| e.to_string())?;
                let function = specialized_function_descriptor(&ds, name, &e.ds, &[]);
                desc.setMeshFunctionDescriptor(Some(&function));
            }
            // Link::validate checked the two stage names and both reflected sizes.
            let StageInfo::Hull {
                max_patches_per_object_threadgroup,
                static_payload_size,
                payload_size_per_patch,
                ..
            } = e.hs.reflection.info
            else {
                return Err("missing linked HS payload size".into());
            };
            let total_payload = static_payload_size
                + payload_size_per_patch * max_patches_per_object_threadgroup.max(1);
            desc.setPayloadMemoryLength(total_payload as usize);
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
}
