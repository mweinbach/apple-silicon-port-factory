//! A native ray state has exactly one portable artifact. It is reconstructed
//! by the complete PSO recipe, never by an individual library export request.
use super::{Backend, ShaderPipeline};
use crate::{
    cache,
    hash::KeyHasher,
    native::{DirectCompiler, NativeBindings},
    native_dxil::{self, ray},
    CompiledShader, CompilerPolicy, Error, ShaderProducer, ShaderReflection, ShaderStage,
    StageInfo,
};
use std::sync::Arc;

fn import(e: native_dxil::Error) -> Error {
    if e.is_unsupported() {
        Error::Unsupported(e.to_string())
    } else {
        Error::InvalidInput(e.to_string())
    }
}

impl ShaderPipeline {
    /// Resolve the whole state in the selected native namespace. On a hit
    /// only the deterministic identifier layout is needed. Cache-only misses
    /// never run a compiler or create negative cache entries.
    pub fn compile_native_ray(
        &self,
        recipe_key: u128,
        p: &ray::Pipeline<'_>,
    ) -> Result<(Arc<CompiledShader>, ray::Layout), Error> {
        if self.policy() != CompilerPolicy::Native {
            return Err(Error::Unsupported(
                "native DXR requires the native compiler policy".into(),
            ));
        }
        let layout = p.layout().map_err(import)?;
        let mut key = KeyHasher::new("port-factory/native-dxr/library/v1");
        key.u128(recipe_key)
            .u128(layout.key)
            .bytes(self.converter_fingerprint().as_bytes())
            .bytes(ray::ENTRY.as_bytes());
        let key = key.finish();
        let build = || {
            let local;
            let compiler = match &self.backend {
                Backend::InProcess(c) => c.as_ref(),
                Backend::Helper(_) => {
                    // The standalone worker protocol cannot carry a linked
                    // state. Use the identical native build on this host.
                    local = DirectCompiler::open(self.policy())?;
                    log::info!(target:"shaders","building linked native DXR {key:032x} on the matching local toolchain");
                    &local
                }
                Backend::CacheOnly => {
                    return Err(Error::Load(
                        "native DXR requires a cached linked library".into(),
                    ))
                }
            };
            if compiler.fingerprint() != self.converter_fingerprint() {
                return Err(Error::Load(
                    "native DXR build host differs from the selected compiler namespace".into(),
                ));
            }
            let t = ray::translate(p).map_err(import)?;
            let globals = t.stages.into_iter().flat_map(|s| s.global).collect();
            let reflection = ShaderReflection {
                stage: ShaderStage::Compute,
                function_name: ray::ENTRY.into(),
                resources: vec![],
                needs_function_constants: false,
                function_constants: vec![],
                // The grid and threadgroup shape are set by DispatchRays.
                info: StageInfo::None,
                json: String::new(),
            };
            Ok(CompiledShader {
                producer: ShaderProducer::NativeDxil,
                native_bindings: Some(NativeBindings::Dxil(globals)),
                metallib: compiler.compile_linked_msl(&t.msl)?,
                function_name: ray::ENTRY.into(),
                stage: ShaderStage::Compute,
                reflection,
                key,
            })
        };
        let load = || self.cache().get_or_compile(key, build);
        let shader = if matches!(self.backend, Backend::CacheOnly) || cache::build_disabled() {
            cache::run_cache_only(load).map_err(|e|Error::Load(format!("native DXR library {key:032x} missing or invalid, rebuild the ray recipe {recipe_key:032x}. {e}")))?
        } else {
            load()?
        };
        if shader.key != key
            || shader.producer != ShaderProducer::NativeDxil
            || shader.stage != ShaderStage::Compute
            || shader.function_name != ray::ENTRY
            || !shader.metallib.starts_with(b"MTLB")
            || shader.reflection.function_name != ray::ENTRY
            || shader.reflection.stage != ShaderStage::Compute
            || shader.reflection.needs_function_constants
            || !shader.reflection.function_constants.is_empty()
            || !matches!(shader.native_bindings, Some(NativeBindings::Dxil(_)))
        {
            return Err(Error::Io(format!(
                "invalid native DXR linked artifact {key:032x}"
            )));
        }
        Ok((shader, layout))
    }
}
