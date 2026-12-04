//! Materialize the cached native link on Metal 4. No reference function
//! tables, function constants or synthesized converter libraries participate.
use super::{identifiers, pipeline, RaytracingPipeline, ShaderIdentifier, StateObjectDesc, Status};
use dxil_metal::{
    hash::{hash128, KeyHasher},
    native_dxil::ray,
    pso_cache::{self, PipelineCache},
    CompiledShader, ShaderPipeline, ShaderProducer,
};
use objc2_metal::MTLDevice;
use std::{collections::HashMap, sync::Arc};

pub(crate) struct Link {
    recipe_key: u128,
    fingerprint: String,
    shader: Arc<CompiledShader>,
    layout: ray::Layout,
}

impl Link {
    pub(crate) fn resolve(
        pipe: &ShaderPipeline,
        desc: &StateObjectDesc,
        recipe_key: u128,
    ) -> Result<Self, String> {
        let p = pipeline(desc)?;
        let (shader, layout) = pipe
            .compile_native_ray(recipe_key, &p)
            .map_err(|e| format!("native DXR recipe {recipe_key:032x} failed. {e}"))?;
        Ok(Self {
            recipe_key,
            fingerprint: pipe.converter_fingerprint().into(),
            shader,
            layout,
        })
    }

    pub(crate) fn key(&self) -> u128 {
        let mut k = KeyHasher::new("d3d12-metal/native-dxr/link/v1");
        k.u128(self.recipe_key)
            .bytes(ShaderProducer::NativeDxil.as_str().as_bytes())
            .bytes(self.fingerprint.as_bytes())
            .u128(self.shader.key)
            .u128(hash128(&self.shader.metallib))
            .bytes(ray::ENTRY.as_bytes());
        k.finish()
    }

    pub(crate) fn load_pipeline(
        &self,
        cache: &PipelineCache,
        key: u128,
    ) -> Result<crate::rt::link::LinkedPipeline, String> {
        let d = crate::metal::device().ok_or("no Metal device")?;
        if !d.dev.supportsRaytracing() {
            return Err("native DispatchRays requires Metal ray tracing".into());
        }
        let lib = if let Some(lib) =
            pso_cache::export_library(&d.dev, &self.shader).map_err(|e| e.to_string())?
        {
            lib
        } else {
            let data = dispatch2::DispatchData::from_bytes(&self.shader.metallib);
            d.dev
                .newLibraryWithData_error(&data)
                .map_err(|e| format!("native DXR library {:032x} failed. {e}", self.shader.key))?
        };
        let pso = cache
            .compute_pipeline_from_function(Some(key), &lib, ray::ENTRY)
            .map_err(|e| format!("native DXR link {key:032x} failed. {e}"))?;
        Ok((pso, vec![lib]))
    }

    pub(crate) fn build(
        &self,
        cache: &PipelineCache,
    ) -> Result<(RaytracingPipeline, HashMap<String, ShaderIdentifier>), String> {
        let key = self.key();
        let (pso, libraries) = self.load_pipeline(cache, key)?;
        let state = RaytracingPipeline {
            recipe_key: self.recipe_key,
            cache_key: key,
            producer: ShaderProducer::NativeDxil.as_str(),
            compiler_fingerprint: self.fingerprint.clone(),
            shader_keys: vec![self.shader.key],
            pso,
            libraries,
            vft: None,
            ift: None,
            vft_gpu_id: 0,
            ift_gpu_id: 0,
            native: Some(Runtime {
                shader: self.shader.clone(),
                status: Arc::default(),
            }),
        };
        Ok((state, identifiers(self.layout.clone())))
    }
}

pub(crate) struct Runtime {
    pub(crate) shader: Arc<CompiledShader>,
    pub(crate) status: Arc<Status>,
}
