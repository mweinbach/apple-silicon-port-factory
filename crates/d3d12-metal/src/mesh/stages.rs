//! One group decision for live creation, portable prewarm and archive lookup.
use super::{MeshDesc, MtlRenderPipeline};
use crate::{
    metal::{pipeline, pso_manifest},
    state::BlendState,
};
use dxil_metal::native_dxil::ComputeWaveRequirement;
use dxil_metal::{
    root_signature::RootSignature, CompileOptions, CompileRequest, CompilerPolicy, MeshStages,
    ShaderPipeline, ShaderStage,
};
use objc2_metal::MTLRenderPipelineState;

pub(super) fn compile(
    rs: &RootSignature,
    d: &MeshDesc<'_>,
    blend: &BlendState,
    immut_opt: bool,
    pso_opt_v2: bool,
) -> Result<MeshStages, String> {
    let shaders = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    // Only mixed selection needs a recipe salt. ICB and direct descriptors use
    // the same stage group, including when the manifest requested both.
    let recipe = if shaders.policy() == CompilerPolicy::PreferNative {
        pso_manifest::mesh_recipe_key(rs, d, false, immut_opt, pso_opt_v2)
    } else {
        0
    };
    let opts = CompileOptions::default();
    let ms_opts = pipeline::portable_mesh_options();
    let ps_opts = pipeline::pixel_options(blend, &d.rtv_formats, d.sample_count, d.sample_mask);
    let a = d
        .amplification
        .map(|b| CompileRequest::new(b, Some(rs), &opts).stage(ShaderStage::Amplification));
    let m = CompileRequest::new(d.mesh, Some(rs), &ms_opts).stage(ShaderStage::Mesh);
    let p = d
        .pixel
        .map(|b| CompileRequest::new(b, Some(rs), &ps_opts).stage(ShaderStage::Fragment));
    let mut fragment = None;
    let stages = shaders
        .compile_mesh(recipe, a.as_ref(), &m, p.as_ref(), || {
            fragment = Some(pipeline::preflight_native_fragment(
                d.pixel,
                &d.blend,
                &d.rtv_formats,
                d.dsv_format,
                d.sample_count,
                d.sample_mask,
            )?);
            Ok(())
        })
        .map_err(|e| format!("mesh shader group: {e}"))?;
    if stages.mesh.producer.is_native() {
        fragment
            .ok_or("native mesh group skipped fragment validation")?
            .validate(stages.pixel.as_deref())?;
        // Encoder-only state is absent from a portable recipe. Reject it after
        // selection so live and prewarm cannot choose different producers.
        if d.raster.unsupported_conservative
            || d.raster.non_aliased_lines
            || d.raster.forced_sample_count != 0
        {
            return Err(
                "unsupported native mesh conservative, wide/AA line or forced-sample rasterization"
                    .into(),
            );
        }
        if d.depth_stencil.depth_bounds {
            return Err("unsupported native mesh depth bounds".into());
        }
    }
    Ok(stages)
}

/// Recover requirements from the original containers, including on cache
/// hits. Every newly acquired pipeline has its own execution widths.
#[derive(Default)]
pub(super) struct Waves {
    object: Option<ComputeWaveRequirement>,
    mesh: Option<ComputeWaveRequirement>,
}

impl Waves {
    pub(super) fn new(d: &MeshDesc<'_>, native: bool) -> Result<Self, String> {
        if !native {
            return Ok(Self::default());
        }
        let requirement =
            |bytes: &[u8]| ComputeWaveRequirement::from_dxil(bytes).map_err(|e| e.to_string());
        Ok(Self {
            object: d.amplification.map(requirement).transpose()?,
            mesh: Some(requirement(d.mesh)?),
        })
    }

    pub(super) fn check(&self, pso: &MtlRenderPipeline) -> Result<(), String> {
        if let Some(r) = self.object {
            r.check(pso.objectThreadExecutionWidth())
                .map_err(|e| format!("object stage: {e}"))?;
        }
        if let Some(r) = self.mesh {
            r.check(pso.meshThreadExecutionWidth())
                .map_err(|e| format!("mesh stage: {e}"))?;
        }
        Ok(())
    }
}

impl super::MeshPipeline {
    pub(super) fn pending_icb_key(&self) -> Option<u128> {
        self.icb_desc
            .as_ref()
            .map(|(_, key, _)| *key)
            .or_else(|| self.tbuf_spec.as_ref().map(|s| s.base_icb_key))
    }

    /// Called on a freshly created primary pipeline, before runtime
    /// respecialization. Use its actual ICB descriptor and initial masks.
    pub(crate) fn prewarm_icb_in_cache(
        &self,
        cache: &dxil_metal::pso_cache::PipelineCache,
    ) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let result = if let Some(spec) = &self.tbuf_spec {
            let desc = spec.icb_mu.lock().unwrap();
            let read = spec.spec_read.load(Ordering::Acquire);
            let write = spec.spec_write.load(Ordering::Acquire);
            self.apply_tbuf_function_descriptors(spec, &desc, read, write);
            let key = pipeline::mix_tbuf_cache_key(
                spec.base_icb_key,
                spec.has_read,
                spec.has_write,
                read,
                write,
            );
            cache.render_pipeline(Some(key), &desc)
        } else {
            let (desc, key, _) = self
                .icb_desc
                .as_ref()
                .ok_or("mesh pipeline missing ICB descriptor")?;
            cache.render_pipeline(Some(*key), &desc.0)
        };
        let pso = result.map_err(|e| format!("prewarm mesh ICB pipeline: {e}"))?;
        self.waves.check(&pso)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::{mesh::MeshPipeline, metal, state::*};
    use dxil_metal::{
        pso_cache::{PipelineCache, PipelineCacheConfig},
        RootSignatureDesc,
    };

    #[test]
    fn mesh_icb_recipe_hits_both_real_archives() {
        let policy = CompilerPolicy::from_env().unwrap();
        let dev = metal::device();
        if dev.is_none() || policy == CompilerPolicy::Msc && !dxil_metal::converter_available() {
            assert!(std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none());
            return;
        }
        let dev = dev.unwrap();
        let signed = |src: &[u8]| {
            let mut bytes = src.to_vec();
            dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
            bytes
        };
        let m = signed(include_bytes!("../../tests/fixtures/mesh_direct.ms.dxil"));
        let p = signed(include_bytes!("../../tests/fixtures/mesh.ps.dxil"));
        let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&m).unwrap());
        let d = MeshDesc {
            amplification: None,
            mesh: &m,
            pixel: Some(&p),
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            rtv_formats: vec![28],
            dsv_format: 0,
            sample_count: 1,
        };
        for immutable in [false, true] {
            let dir =
                std::env::temp_dir().join(format!("mesh-icb-{}-{immutable}", std::process::id()));
            let manifest = dir.join("manifest");
            let archives = dir.join("archives");
            let _ = std::fs::remove_dir_all(&dir);
            let writer = pso_manifest::PsoManifestWriter::open(&manifest).unwrap();
            writer
                .record_mesh_with_icb(&rs, &d, true, immutable, false)
                .unwrap();
            drop(writer);
            let cfg = PipelineCacheConfig {
                dir: Some(archives.clone()),
                max_archives: 16,
                flush_on_drop: false,
            };
            let cold = PipelineCache::open(&dev.dev, &cfg).unwrap();
            let dirs = [manifest];
            let report = pso_manifest::prewarm_into_cache(&cold, &dirs, 1).unwrap();
            assert_eq!(
                (report.pso_compiled, report.pso_failed),
                (1, 0),
                "{report:?}"
            );
            assert_eq!(cold.stats().compiles, 2);
            drop(cold);
            let expected = dxil_metal::cache::run_cache_only(|| {
                MeshPipeline::expected_cache_keys(&rs, &d, true, immutable, false)
            })
            .unwrap();
            assert_eq!(expected.len(), 2);
            assert_ne!(expected[0], expected[1]);
            let warm = PipelineCache::open(&dev.dev, &cfg).unwrap();
            for key in expected {
                let pso_manifest::ExpectedCacheKey::Render(key) = key else {
                    panic!("non-indexed mesh unexpectedly requested a compute companion");
                };
                assert!(
                    warm.has_indexed_render_key(key),
                    "missing mesh key {key:032x}"
                );
            }
            drop(warm);
            let report = pso_manifest::verify_cache_hits_in_dir(&archives, &dirs, 1).unwrap();
            assert!(report.passed(), "{report:?}");
            assert_eq!((report.archive_hits, report.compiles), (2, 0));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn mesh_depth_only_elides_null_pixel_and_color_rtv_keeps_fragment() {
        let policy = CompilerPolicy::from_env().unwrap();
        let Some(dev) = metal::device() else {
            return;
        };
        if policy == CompilerPolicy::Msc && !dxil_metal::converter_available() {
            return;
        }
        let signed = |src: &[u8]| {
            let mut bytes = src.to_vec();
            dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
            bytes
        };
        let m = signed(include_bytes!("../../tests/fixtures/mesh_direct.ms.dxil"));
        let p = signed(include_bytes!("../../tests/fixtures/mesh.ps.dxil"));
        let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&m).unwrap());
        let dir = std::env::temp_dir().join(format!("mesh-null-ps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = PipelineCache::open(
            &dev.dev,
            &PipelineCacheConfig {
                dir: Some(dir.clone()),
                max_archives: 8,
                flush_on_drop: false,
            },
        )
        .unwrap();
        // Depth-only mesh PSO: no valid color attachments, so side-effect-free PS elides
        // whenever the active compiler/profile allows elision (MSC or native Compat).
        let depth_desc = MeshDesc {
            amplification: None,
            mesh: &m,
            pixel: Some(&p),
            blend: BlendDesc::default(),
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: DepthStencilState::default(),
            rtv_formats: vec![],
            dsv_format: 40,
            sample_count: 1,
        };
        let depth_pso =
            MeshPipeline::new_in_cache(&cache, rs.clone(), &depth_desc, "mesh_depth", true, false)
                .unwrap();
        let compat_or_msc = !depth_pso.mesh.producer.is_native()
            || dxil_metal::native_dxil::Profile::from_env().unwrap_or_default()
                == dxil_metal::native_dxil::Profile::Compat;
        assert_eq!(depth_pso.pixel.is_none(), compat_or_msc);
        let expected =
            MeshPipeline::expected_cache_keys(&rs, &depth_desc, false, true, false).unwrap();

        // Non-Invalid color attachment with write_mask == None must keep fragmentFunction
        // because MTL4MeshRenderPipelineDescriptor forbids a nil fragment with any RTV.
        let rtv_desc = MeshDesc {
            rtv_formats: vec![28],
            dsv_format: 0,
            ..depth_desc
        };
        let rtv_pso =
            MeshPipeline::new_in_cache(&cache, rs, &rtv_desc, "mesh_rtv_nomask", true, false)
                .unwrap();
        assert!(rtv_pso.pixel.is_some());
        cache.flush().unwrap();
        drop(cache);
        let warm = PipelineCache::open(
            &dev.dev,
            &PipelineCacheConfig {
                dir: Some(dir.clone()),
                max_archives: 8,
                flush_on_drop: false,
            },
        )
        .unwrap();
        assert!(expected.iter().all(|k| matches!(
            k,
            pso_manifest::ExpectedCacheKey::Render(key) if warm.has_indexed_render_key(*key)
        )));
        drop(warm);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod captures;
