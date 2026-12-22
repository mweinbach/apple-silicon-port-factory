//! The native group boundary is wider than the set of recipes eligible for
//! measured promotion. Use the renderer's original-signature contracts for
//! each kind, and retain the exact recorded PSO creation options for linking.
use crate::{
    report::{Blocker, Category, Key, Phase, Recipe, Stage},
    requests::{blob, Blobs},
    validate::{check_linked, link_error},
};
use d3d12_metal::{
    mesh::{MeshDesc, MeshPipeline},
    metal::{
        pipeline::{
            portable_blend_state, portable_graphics_options, portable_mesh_options,
            portable_pixel_options,
            preflight_native_fragment,
            preflight_native_geometry, preflight_native_graphics, preflight_native_tessellation,
            pso_cache, ComputePipeline, GeometryRequests, GraphicsDesc, GraphicsPipeline,
            NativeFragment, TessellationRequests,
        },
        pso_manifest::blend_from_portable,
    },
};
use dxil_metal::{
    preflight_native_mesh, pso_manifest::PsoRecipe, CompileOptions, CompileRequest, CompiledShader,
    Error, LinkedStages, RootSignature, ShaderPipeline, ShaderStage, StageVariants,
};
use objc2_metal::MTLRenderPipelineState;
use std::sync::Arc;

pub enum Group<'a> {
    Compute {
        cs: &'a [u8],
        pin_tg: bool,
        immut: bool,
    },
    Graphics {
        d: GraphicsDesc<'a>,
        lazy: bool,
        icb: bool,
        immut: bool,
        v2: bool,
    },
    Mesh {
        d: MeshDesc<'a>,
        icb: bool,
        immut: bool,
        v2: bool,
    },
    Geometry {
        d: GraphicsDesc<'a>,
        gs: &'a [u8],
        immut: bool,
        v2: bool,
    },
    Tessellation {
        d: GraphicsDesc<'a>,
        hs: &'a [u8],
        ds: &'a [u8],
        gs: Option<&'a [u8]>,
        immut: bool,
        v2: bool,
    },
}

fn input_error(e: impl Into<String>) -> Blocker {
    Blocker::new(Category::Invalid, Phase::Input, e)
}

impl<'a> Group<'a> {
    pub fn new(recipe: &PsoRecipe, blobs: &'a Blobs) -> Result<Self, Blocker> {
        let bytes = |h| blob(blobs, h);
        Ok(match recipe {
            PsoRecipe::Compute {
                cs_hash,
                pin_tg,
                immut_opt,
                ..
            } => Self::Compute {
                cs: bytes(*cs_hash)?,
                pin_tg: *pin_tg,
                immut: *immut_opt,
            },
            PsoRecipe::Mesh {
                as_hash,
                ms_hash,
                ps_hash,
                blend,
                sample_mask,
                rtv_formats,
                dsv_format,
                sample_count,
                with_icb,
                immut_opt,
                pso_opt_v2,
                ..
            } => Self::Mesh {
                d: MeshDesc {
                    amplification: as_hash.map(bytes).transpose()?,
                    mesh: bytes(*ms_hash)?,
                    pixel: ps_hash.map(bytes).transpose()?,
                    blend: blend_from_portable(*blend),
                    sample_mask: *sample_mask,
                    raster: Default::default(),
                    depth_stencil: Default::default(),
                    rtv_formats: rtv_formats.clone(),
                    dsv_format: *dsv_format,
                    sample_count: *sample_count,
                },
                icb: *with_icb,
                immut: *immut_opt,
                v2: *pso_opt_v2,
            },
            PsoRecipe::Graphics {
                lazy_icb,
                with_icb,
                immut_opt,
                pso_opt_v2,
                ..
            } => Self::Graphics {
                d: graphics_desc(recipe, blobs)?,
                lazy: *lazy_icb,
                icb: *with_icb,
                immut: *immut_opt,
                v2: *pso_opt_v2,
            },
            PsoRecipe::Geometry {
                gs_hash,
                immut_opt,
                pso_opt_v2,
                ..
            } => Self::Geometry {
                d: graphics_desc(recipe, blobs)?,
                gs: bytes(*gs_hash)?,
                immut: *immut_opt,
                v2: *pso_opt_v2,
            },
            PsoRecipe::Tessellation {
                hs_hash,
                ds_hash,
                gs_hash,
                immut_opt,
                pso_opt_v2,
                ..
            } => Self::Tessellation {
                d: graphics_desc(recipe, blobs)?,
                hs: bytes(*hs_hash)?,
                ds: bytes(*ds_hash)?,
                gs: gs_hash.map(bytes).transpose()?,
                immut: *immut_opt,
                v2: *pso_opt_v2,
            },
            _ => return Err(input_error("unexpected portable stage group")),
        })
    }

    // Borrow both option sets from the live request builders. Never compile
    // the reference variant. Its identity is part of the mixed group key.
    fn with_variants<T>(
        &self,
        rs: &RootSignature,
        f: impl FnOnce(&LinkedStages<StageVariants<'_>>) -> Result<T, Blocker>,
    ) -> Result<T, Blocker> {
        match self {
            Self::Geometry { d, gs, .. } => {
                let blend = portable_blend_state(&d.blend, &d.rtv_formats, d.sample_count)
                    .map_err(input_error)?;
                let pair = |native| GeometryRequests::new(d, gs, rs, &blend, native);
                f(&pair(false).variants(&pair(true)))
            }
            Self::Tessellation { d, hs, ds, gs, .. } => {
                let blend = portable_blend_state(&d.blend, &d.rtv_formats, d.sample_count)
                    .map_err(input_error)?;
                let pair = |native| TessellationRequests::new(d, hs, ds, *gs, rs, &blend, native);
                f(&pair(false).variants(&pair(true)))
            }
            _ => Err(input_error("unexpected emulated group")),
        }
    }

    // Geometry and tessellation use the historical request for the on-disk
    // lookup. Both option sets participate in the shared compiler group key.
    pub fn lookup_keys(
        &self,
        rs: &RootSignature,
        key: Key,
        fp: Option<&str>,
        requests: &[CompileRequest<'_>],
        row: &mut Recipe,
    ) -> Result<(), Blocker> {
        use dxil_metal::cache::{graphics_group_key, group_stage_key, mesh_group_key};
        if matches!(self, Self::Geometry { .. } | Self::Tessellation { .. }) {
            return self.with_variants(rs, |v| {
                let group = fp
                    .map(|f| v.mixed_key(key.0, f))
                    .transpose()
                    .map_err(|e| Blocker::compiler(Phase::Preflight, e))?;
                row.mixed_group_key = group.map(Key);
                for (s, r) in row.stages.iter_mut().zip(v.iter()) {
                    s.reference_request_key = Some(Key(r.reference.cache_key("")));
                    if let (Some(k), Some(f)) = (group, fp) {
                        s.mixed_stage_key = Some(Key(group_stage_key(k, r.reference.cache_key(f))));
                    }
                }
                Ok(())
            });
        }
        // Ordinary raster groups carry the linked native options in the
        // common request. Only standalone MSC capture drops those extensions.
        // The mixed lookup below must keep the original, specialized request.
        for (s, r) in row.stages.iter_mut().zip(requests) {
            s.reference_request_key = if let Some(legacy) = r.options.reference_options() {
                Some(Key(CompileRequest {
                    options: &legacy,
                    ..*r
                }
                .cache_key("")))
            } else {
                s.request_key
            };
        }
        let Some(fp) = fp else { return Ok(()) };
        let group = match self {
            Self::Compute { .. } => key.0,
            Self::Graphics { .. } => graphics_group_key(key.0, fp, &requests[0], requests.get(1)),
            Self::Mesh { .. } => {
                let get = |stage| requests.iter().find(|r| r.expected_stage == Some(stage));
                let mesh =
                    get(ShaderStage::Mesh).ok_or_else(|| input_error("missing mesh request"))?;
                mesh_group_key(
                    key.0,
                    fp,
                    get(ShaderStage::Amplification),
                    mesh,
                    get(ShaderStage::Fragment),
                )
            }
            _ => unreachable!(),
        };
        row.mixed_group_key = Some(Key(group));
        for (s, r) in row.stages.iter_mut().zip(requests) {
            s.mixed_stage_key = Some(Key(group_stage_key(group, r.cache_key(fp))));
        }
        Ok(())
    }

    pub fn options(
        &self,
        rs: &RootSignature,
        stage: ShaderStage,
    ) -> Result<CompileOptions, Blocker> {
        match self {
            Self::Geometry { .. } | Self::Tessellation { .. } => self.with_variants(rs, |v| {
                v.iter()
                    .find(|s| s.native().expected_stage == Some(stage))
                    .map(|s| s.native_options.clone())
                    .ok_or_else(|| input_error("unexpected emulated group member"))
            }),
            Self::Graphics { d, .. } => {
                let (vs, ps) = portable_graphics_options(d).map_err(input_error)?;
                Ok(if stage == ShaderStage::Vertex { vs } else { ps })
            }
            Self::Mesh { d, .. } if stage == ShaderStage::Fragment => {
                portable_pixel_options(&d.blend, &d.rtv_formats, d.sample_count, d.sample_mask)
                    .map_err(input_error)
            }
            Self::Mesh { .. } if stage == ShaderStage::Mesh => Ok(portable_mesh_options()),
            _ => Ok(CompileOptions::default()),
        }
    }

    pub fn preflight(&self) -> Result<(), Error> {
        match self {
            Self::Compute { .. } => (),
            Self::Graphics { d, .. } => preflight_native_graphics(d)?,
            Self::Mesh { d, .. } => {
                preflight_native_mesh(d.amplification, d.mesh, d.pixel)?;
                preflight_native_fragment(
                    d.pixel,
                    &d.blend,
                    &d.rtv_formats,
                    d.dsv_format,
                    d.sample_count,
                    d.sample_mask,
                )?;
            }
            Self::Geometry { d, gs, .. } => {
                preflight_native_geometry(d, gs)?;
            }
            Self::Tessellation { d, hs, ds, gs, .. } => {
                preflight_native_tessellation(d, hs, ds, *gs)?;
            }
        }
        Ok(())
    }

    pub fn build(
        &self,
        p: &ShaderPipeline,
        key: Key,
        requests: &[CompileRequest<'_>],
        rs: &RootSignature,
    ) -> Result<Vec<Arc<CompiledShader>>, Blocker> {
        let failure = |e| Blocker::compiler(Phase::Metallib, e);
        let error = |e: String| Blocker::new(Category::Error, Phase::Metallib, e);
        match self {
            Self::Compute { .. } => Ok(vec![p
                .compile_compute(key.0, &requests[0])
                .map_err(|e| failure(e).at("cs"))?]),
            Self::Graphics { d, .. } => {
                // The standalone fragment check used by mesh lacks the ordinary
                // graphics primitive order proof. Keep the group contract on hits too.
                let mut fragment = None;
                let (vs, ps) = p
                    .compile_graphics(key.0, &requests[0], requests.get(1), || {
                        fragment = Some(NativeFragment::for_graphics(d)?);
                        Ok(())
                    })
                    .map_err(failure)?;
                fragment
                    .ok_or_else(|| error("missing native graphics fragment contract".into()))?
                    .validate(ps.as_deref())
                    .map_err(error)?;
                Ok(std::iter::once(vs).chain(ps).collect())
            }
            Self::Mesh { d, .. } => {
                let get = |stage| requests.iter().find(|r| r.expected_stage == Some(stage));
                let m =
                    get(ShaderStage::Mesh).ok_or_else(|| error("missing mesh request".into()))?;
                let mut fragment = None;
                let shaders = p
                    .compile_mesh(
                        key.0,
                        get(ShaderStage::Amplification),
                        m,
                        get(ShaderStage::Fragment),
                        || {
                            fragment = Some(preflight_native_fragment(
                                d.pixel,
                                &d.blend,
                                &d.rtv_formats,
                                d.dsv_format,
                                d.sample_count,
                                d.sample_mask,
                            )?);
                            Ok(())
                        },
                    )
                    .map_err(failure)?;
                fragment
                    .ok_or_else(|| error("missing native mesh fragment contract".into()))?
                    .validate(shaders.pixel.as_deref())
                    .map_err(error)?;
                Ok(shaders
                    .amplification
                    .into_iter()
                    .chain([shaders.mesh])
                    .chain(shaders.pixel)
                    .collect())
            }
            Self::Geometry { d, gs, .. } => self.with_variants(rs, |v| {
                let (shaders, contract) = p
                    .compile_emulated_graphics(key.0, v, || {
                        preflight_native_geometry(d, gs).map_err(Into::into)
                    })
                    .map_err(failure)?;
                contract
                    .ok_or_else(|| error("missing native geometry contract".into()))?
                    .validate(
                        &shaders.vertex,
                        shaders
                            .geometry
                            .as_deref()
                            .ok_or_else(|| error("missing geometry shader".into()))?,
                        shaders.pixel.as_deref(),
                    )
                    .map_err(error)?;
                Ok(shaders.iter().cloned().collect())
            }),
            Self::Tessellation { d, hs, ds, gs, .. } => self.with_variants(rs, |v| {
                let (shaders, contract) = p
                    .compile_emulated_graphics(key.0, v, || {
                        preflight_native_tessellation(d, hs, ds, *gs).map_err(Into::into)
                    })
                    .map_err(failure)?;
                let (h, d) = shaders
                    .tessellation
                    .as_ref()
                    .ok_or_else(|| error("missing tessellation stages".into()))?;
                contract
                    .ok_or_else(|| error("missing native tessellation contract".into()))?
                    .validate(
                        &shaders.vertex,
                        h,
                        d,
                        shaders.geometry.as_deref(),
                        shaders.pixel.as_deref(),
                    )
                    .map_err(error)?;
                Ok(shaders.iter().cloned().collect())
            }),
        }
    }

    pub fn link(&self, rs: Arc<RootSignature>, stages: &[Stage]) -> Result<(), Blocker> {
        let label = "native-coverage";
        match self {
            Self::Compute { cs, pin_tg, immut } => {
                let p = ComputePipeline::new_with_all_opts(rs, cs, label, *pin_tg, *immut)
                    .map_err(link_error)?;
                check_linked(stages, [p.shader.as_ref()])
            }
            Self::Graphics {
                d,
                lazy,
                icb,
                immut,
                v2,
            } => {
                let p = GraphicsPipeline::new_with_pso_opts(rs, d, label, *lazy, *immut, *v2)
                    .map_err(link_error)?;
                check_linked(
                    stages,
                    std::iter::once(p.vs.as_ref()).chain(p.ps.as_deref()),
                )?;
                if *icb
                    && !p
                        .icb_pso()
                        .map_err(link_error)?
                        .supportIndirectCommandBuffers()
                {
                    return Err(link_error("missing graphics ICB variant"));
                }
                Ok(())
            }
            Self::Mesh { d, icb, immut, v2 } => {
                let p = MeshPipeline::new_with_all_opts(rs, d, label, *immut, *v2)
                    .map_err(link_error)?;
                check_linked(
                    stages,
                    p.amplification
                        .as_deref()
                        .into_iter()
                        .chain([p.mesh.as_ref()])
                        .chain(p.pixel.as_deref()),
                )?;
                if *icb
                    && !p
                        .icb_pso()
                        .map_err(link_error)?
                        .supportIndirectCommandBuffers()
                {
                    return Err(link_error("missing mesh ICB variant"));
                }
                Ok(())
            }
            Self::Geometry { d, gs, immut, v2 } => {
                let p = GraphicsPipeline::new_geometry_in_cache(
                    pso_cache().map_err(link_error)?,
                    rs,
                    d,
                    gs,
                    label,
                    *immut,
                    *v2,
                )
                .map_err(link_error)?;
                let g = p
                    .gs_emu
                    .as_ref()
                    .ok_or_else(|| link_error("missing geometry linkage"))?;
                if g.stage_in.is_some() {
                    return Err(link_error("unexpected geometry stage-in helper"));
                }
                check_linked(
                    stages,
                    [p.vs.as_ref(), g.gs.as_ref()]
                        .into_iter()
                        .chain(p.ps.as_deref()),
                )
            }
            Self::Tessellation {
                d,
                hs,
                ds,
                gs,
                immut,
                v2,
            } => {
                let p = GraphicsPipeline::new_tessellation_in_cache(
                    pso_cache().map_err(link_error)?,
                    rs,
                    d,
                    hs,
                    ds,
                    *gs,
                    label,
                    *immut,
                    *v2,
                )
                .map_err(link_error)?;
                let t = p
                    .tess_emu
                    .as_ref()
                    .ok_or_else(|| link_error("missing tessellation linkage"))?;
                if t.stage_in.is_some() || t.native_fetch.is_none() {
                    return Err(link_error("unexpected tessellation stage-in path"));
                }
                check_linked(
                    stages,
                    [p.vs.as_ref(), t.hs.as_ref(), t.ds.as_ref()]
                        .into_iter()
                        .chain(t.gs.as_deref())
                        .chain(p.ps.as_deref()),
                )
            }
        }
    }
}

fn graphics_desc<'a>(recipe: &PsoRecipe, blobs: &'a Blobs) -> Result<GraphicsDesc<'a>, Blocker> {
    match recipe {
        PsoRecipe::Graphics {
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        }
        | PsoRecipe::Geometry {
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        }
        | PsoRecipe::Tessellation {
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        } => Ok(GraphicsDesc {
            vs: blob(blobs, *vs_hash)?,
            ps: ps_hash.map(|h| blob(blobs, h)).transpose()?,
            blend: blend_from_portable(*blend),
            sample_mask: *sample_mask,
            raster: Default::default(),
            depth_stencil: Default::default(),
            input_layout: input_layout.clone(),
            strip_cut: *strip_cut,
            topology_type: *topology_type,
            rtv_formats: rtv_formats.clone(),
            dsv_format: *dsv_format,
            sample_count: *sample_count,
        }),
        _ => Err(input_error("unexpected render group")),
    }
}
