//! One canonical recipe chooses one producer for the entire linked state.
//! In a mixed namespace the actual dispatch library occupies the same key
//! for either route. A player reads its checked provenance even if no build
//! selection or compiler is installed. Missing entries never imply fallback.
use super::{Backend, ShaderPipeline};
use crate::{
    cache,
    hash::KeyHasher,
    native::{DirectCompiler, NativeBindings},
    native_dxil::{self, ray},
    ray::{Dispatch, RayHelper, ReferenceCompiler},
    CompileOptions, CompiledShader, CompilerPolicy, Error, ShaderProducer, ShaderReflection,
    ShaderStage, StageInfo,
};
use std::cell::LazyCell;

/// Exact linked dispatch lookup for a native or mixed namespace. The legacy
/// reference namespace keeps its independent export and helper keys.
pub fn ray_dispatch_key(recipe: u128, fingerprint: &str, base: &CompileOptions) -> u128 {
    let mut k = KeyHasher::new("port-factory/ray-dispatch/v4");
    k.u128(recipe)
        .bytes(fingerprint.as_bytes())
        .bytes(ray::ENTRY.as_bytes())
        .bytes(ray::abi::DISPATCH.as_bytes());
    base.hash_into(&mut k);
    k.finish()
}

fn import(e: native_dxil::Error) -> Error {
    if e.is_unsupported() {
        Error::Unsupported(e.to_string())
    } else {
        Error::InvalidInput(e.to_string())
    }
}

fn validate_native(shader: &CompiledShader, key: u128) -> Result<(), Error> {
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
    Ok(())
}

impl ShaderPipeline {
    fn build_native_ray(&self, key: u128, t: ray::Translation) -> Result<CompiledShader, Error> {
        let local;
        let compiler = match &self.backend {
            Backend::InProcess(c) => c.as_ref(),
            Backend::Helper(_) => {
                // The standalone worker protocol carries individual requests.
                // Match the selected worker's exact build for whole-state MSL.
                local = DirectCompiler::open(self.policy())?;
                log::info!(target:"shaders","building linked native DXR {key:032x} on the matching local toolchain");
                &local
            }
            Backend::CacheOnly => {
                return Err(Error::Load("missing cached native DXR library".into()))
            }
        };
        if compiler.fingerprint() != self.converter_fingerprint() {
            return Err(Error::Load(
                "native DXR build host differs from the selected compiler namespace".into(),
            ));
        }
        let globals = t.stages.into_iter().flat_map(|s| s.global).collect();
        let shader = CompiledShader {
            producer: ShaderProducer::NativeDxil,
            native_bindings: Some(NativeBindings::Dxil(globals)),
            metallib: compiler.compile_linked_msl(&t.msl)?,
            function_name: ray::ENTRY.into(),
            stage: ShaderStage::Compute,
            reflection: ShaderReflection {
                stage: ShaderStage::Compute,
                function_name: ray::ENTRY.into(),
                resources: vec![],
                needs_function_constants: false,
                function_constants: vec![],
                // DispatchRays supplies both grid and threadgroup shape.
                info: StageInfo::None,
                json: String::new(),
            },
            key,
        };
        validate_native(&shader, key)?;
        Ok(shader)
    }

    /// Resolve the dispatch library for one complete portable ray recipe.
    /// Supply its canonical key, its ray configuration and a lazy projection
    /// of that same state into native records. Reference-only links need no
    /// projection. On native hits it reconstructs identifiers without imports.
    pub fn compile_ray_dispatch<'a>(
        &self,
        recipe_key: u128,
        base: &CompileOptions,
        native: impl FnOnce() -> Result<ray::Pipeline<'a>, Error>,
    ) -> Result<Dispatch, Error> {
        if base.ray_tracing.is_none() || base.hit_group_type.is_some() {
            return Err(Error::InvalidInput(
                "expected a whole ray state configuration".into(),
            ));
        }
        if self.policy() == CompilerPolicy::Msc {
            // Preserve the historical helper, export and device keys.
            return ReferenceCompiler::new(self)?
                .helper(RayHelper::Dispatch, base)
                .map(Dispatch::Reference);
        }
        let key = ray_dispatch_key(recipe_key, self.converter_fingerprint(), base);
        let approved = self.approved(recipe_key);
        let input = LazyCell::new(native);
        let pipeline = || input.as_ref().map_err(Clone::clone);
        let build = || {
            if approved != Some(false) {
                let translated = pipeline().and_then(|p| ray::translate(p).map_err(import));
                match translated {
                    Ok(t) => return self.build_native_ray(key, t),
                    Err(Error::Unsupported(reason))
                        if self.policy() == CompilerPolicy::PreferNative && approved.is_none() =>
                    {
                        log::info!(target:"shaders","ray recipe {recipe_key:032x} uses MSC: {reason}");
                    }
                    Err(e) => return Err(e),
                }
            }
            ReferenceCompiler::new(self)?.build_dispatch(base, key)
        };
        let load = || self.cache().get_or_compile(key, build);
        let shader = if matches!(self.backend, Backend::CacheOnly) || cache::build_disabled() {
            cache::run_cache_only(load).map_err(|e|Error::Load(format!(
                "DXR dispatch library {key:032x} missing or invalid for recipe {recipe_key:032x}. Rebuild that recipe. {e}"
            )))?
        } else {
            load()?
        };
        self.check_approval(recipe_key, &shader)?;
        if shader.producer == ShaderProducer::Msc && self.policy() == CompilerPolicy::PreferNative {
            ReferenceCompiler::new(self)?.check_dispatch(&shader, key)?;
            return Ok(Dispatch::Reference(shader));
        }
        validate_native(&shader, key)?;
        let layout = pipeline()?.layout().map_err(import)?;
        Ok(Dispatch::Native { shader, layout })
    }
}
