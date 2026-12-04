//! Keep the default on the production strict-native route. The no-pass
//! control is a private build of the same original request. Never insert
//! its bytes under the production key or permit a compatibility fallback.

use super::*;
use crate::dispatch::{FunctionConstant, Runner};
use dxil_metal::{
    native::{native_target, NativeBindings},
    native_dxil,
    spirv_metal::{ApplePlatform, MetalToolchain},
    BackendKind, CompileOptions, CompileRequest, CompiledShader, RootSignature, RootSignatureDesc,
    ShaderPipeline, ShaderProducer, ShaderStage,
};
use std::sync::Arc;

pub(super) fn kernel(
    bytes: &[u8],
    entry: &str,
    needs_constants: bool,
    constants: &[FunctionConstant],
    masks: (u64, u64),
) -> Value {
    json!({
        "metallib_hash": hash(bytes),
        "metallib_bytes": bytes.len(),
        "entry": entry,
        "needs_constants": needs_constants,
        "constants": constants.iter().map(|c| json!({"name": c.name, "type": c.ty})).collect::<Vec<_>>(),
        "tbuf_masks": [format!("{:016x}", masks.0), format!("{:016x}", masks.1)],
    })
}

pub(super) struct Candidate {
    pub shader: Arc<CompiledShader>,
    pub identity: Value,
}

impl Candidate {
    fn new(shader: Arc<CompiledShader>, masks: (u64, u64), build: Value) -> Self {
        let r = &shader.reflection;
        let mut identity = kernel(
            &shader.metallib,
            &shader.function_name,
            r.needs_function_constants,
            &r.function_constants,
            masks,
        );
        identity["producer"] = json!(shader.producer.as_str());
        identity["key"] = json!(hex(shader.key));
        identity["build"] = build;
        Self { shader, identity }
    }

    pub fn default_native(runner: &Runner<'_>, s: &Snapshot) -> Result<Self, String> {
        let (shader, namespace, backend) = runner.compile_native_identified()?;
        let mut build = json!({
            "route": "strict_native_pipeline", "namespace": namespace, "backend": format!("{backend:?}"),
        });
        if backend == BackendKind::InProcess {
            // Attribute the current frontend's pass counts only if a fresh
            // build reproduces the actual production artifact and contract.
            // The timed PSO always uses the production bytes, even on a hit.
            let rebuild = local(s, |req, tools| {
                let t = native_dxil::translate(req).map_err(|e| e.to_string())?;
                let bytes = tools.compile(&t.msl).map_err(|e| e.to_string())?;
                let mut changes = BTreeMap::new();
                for change in &t.optimizations {
                    *changes.entry(change.pass).or_insert(0usize) += 1;
                }
                let matches = bytes == shader.metallib
                    && t.reflection == shader.reflection
                    && t.reflection.function_name == shader.function_name
                    && shader.native_bindings.as_ref() == Some(&NativeBindings::Dxil(t.access));
                Ok(json!({
                    "matches_production": matches, "toolchain": tools.identity(),
                    "msl_hash": hash(t.msl.as_bytes()), "metallib_hash": hash(&bytes),
                    "rewrites_by_pass": changes,
                }))
            });
            build["rebuild"] = rebuild.unwrap_or_else(|e| json!({"error": e}));
        }
        Ok(Self::new(shader, (0, 0), build))
    }

    pub fn linear(runner: &Runner<'_>, s: &Snapshot) -> Result<Self, String> {
        let shader = runner.compile_linear_msc()?;
        if shader.producer != ShaderProducer::Msc {
            return Err(format!(
                "linear comparison needs a recorded MSC producer, got {:?}",
                shader.producer
            ));
        }
        let pipe = ShaderPipeline::global().map_err(|e| e.to_string())?;
        Ok(Self::new(
            shader,
            s.kernel.tbuf_masks,
            json!({
                "route": "msc_automatic_linear", "namespace": pipe.converter_fingerprint(),
                "backend": format!("{:?}", pipe.backend()),
            }),
        ))
    }

    pub fn unoptimized(s: &Snapshot) -> Result<Self, String> {
        local(s, |req, tools| {
            let t = native_dxil::translate_unoptimized(req).map_err(|e| e.to_string())?;
            let metallib = tools.compile(&t.msl).map_err(|e| e.to_string())?;
            let namespace = format!("replay-only/no-passes/v1/{:032x}", tools.key(&t.msl));
            let build = json!({
                "route": "translate_unoptimized", "namespace": namespace, "persisted": false,
                "toolchain": tools.identity(), "msl_hash": hash(t.msl.as_bytes()),
            });
            let shader = CompiledShader {
                producer: ShaderProducer::NativeDxil,
                native_bindings: Some(NativeBindings::Dxil(t.access)),
                function_name: t.reflection.function_name.clone(),
                stage: t.reflection.stage,
                reflection: t.reflection,
                metallib,
                key: req.cache_key(&namespace),
            };
            Ok(Self::new(Arc::new(shader), (0, 0), build))
        })
    }
}

fn local<T>(
    s: &Snapshot,
    compile: impl FnOnce(&CompileRequest<'_>, &MetalToolchain) -> Result<T, String>,
) -> Result<T, String> {
    if dxil_metal::cache::is_cache_only_mode()
        || dxil_metal::precompiled::active().is_some()
        || BackendKind::from_env() == Some(BackendKind::CacheOnly)
    {
        return Err("cache-only execution cannot build the private unoptimized control".into());
    }
    if BackendKind::from_env() == Some(BackendKind::Helper) {
        return Err("the helper has no unoptimized request, use an in-process measurement build".into());
    }
    let target = native_target().map_err(|e| e.to_string())?;
    if target.platform != ApplePlatform::MacOS {
        return Err("isolated measurement requires a macOS Metal target".into());
    }
    let rs = RootSignature::new_deferred(
        RootSignatureDesc::from_rts0(&s.root_signature).map_err(|e| e.to_string())?,
    );
    let options = CompileOptions::default();
    let req = CompileRequest::new(&s.dxil, Some(&rs), &options).stage(ShaderStage::Compute);
    let tools = MetalToolchain::discover(target).map_err(|e| e.to_string())?;
    compile(&req, &tools)
}
