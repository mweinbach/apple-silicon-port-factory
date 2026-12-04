//! Linked DXR dispatch selection and Metal Shader Converter reference members.
//! A single selection covers visible exports, fused groups and generated helpers.
//! All are ordinary checksummed Tier-1 entries. Only the first kind can use the
//! existing worker and standalone shader manifest. The PSO recipe owns the group.

use crate::cache::{self, BackendKind};
use crate::compiler::{
    compile_combined_hit_group, compile_uncached, synthesize_indirect_intersection,
    synthesize_indirect_ray_dispatch, CompileOptions, CompileRequest, CompiledShader,
};
use crate::dxbc::{Container, ProgramKind};
use crate::hash::{hash128, KeyHasher};
use crate::runtime::{
    INDIRECT_PROCEDURAL_INTERSECTION_FUNCTION_NAME, INDIRECT_TRIANGLE_INTERSECTION_FUNCTION_NAME,
};
use crate::{
    CompilerPolicy, Error, RootSignature, ShaderPipeline, ShaderProducer, ShaderReflection,
    ShaderStage, StageInfo,
};
use std::sync::Arc;

mod plan;
pub use plan::{configuration, hit_local, ReferenceExport, ReferencePlan};

/// The dispatch artifact fixes the ABI of the complete state. Only reference
/// links need additional visible functions and intersection helpers.
pub enum Dispatch {
    Native { shader: Arc<CompiledShader>, layout: crate::native_dxil::ray::Layout },
    Reference(Arc<CompiledShader>),
}

pub const PRODUCER: &str = "msc-reference";
pub const RAY_DISPATCH_INDIRECTION_KERNEL_NAME: &str = "RaygenIndirection";

/// Check before even opening the global pipeline. On an MSC-capable machine
/// opening it may load the converter or start a worker.
pub fn require_reference() -> Result<(), Error> {
    check_policy(CompilerPolicy::from_env()?)
}

fn check_policy(policy: CompilerPolicy) -> Result<(), Error> {
    if policy == CompilerPolicy::Native {
        return Err(unsupported(
            "native compiler policy forbids the reference DXR producer",
        ));
    }
    Ok(())
}

fn unsupported(message: &str) -> Error {
    Error::Unsupported(message.into())
}

pub(crate) fn check_fusion_libraries(i: &[u8], a: &[u8]) -> Result<(), Error> {
    if i != a {
        return Err(unsupported(
            "MSC requires the intersection and any-hit entries in a single DXIL library. Cross-library DXR fusion is unsupported",
        ));
    }
    Ok(())
}

/// Also protect callers of the public uncached ray conversion functions.
pub(crate) fn require_conversion() -> Result<(), Error> {
    require_reference()?;
    if cache::build_disabled() {
        return Err(Error::Load(
            "DXR cache-only mode forbids direct MSC conversion".into(),
        ));
    }
    Ok(())
}

/// Includes inline RayQuery in an otherwise ordinary compute/graphics stage.
pub(crate) fn is_ray_request(req: &CompileRequest<'_>, c: &Container<'_>) -> bool {
    const RAYTRACING_TIER_1_1: u64 = 0x10_0000; // SFI0
    req.local_root_signature.is_some()
        || req.options.ray_tracing.is_some()
        || req.options.hit_group_type.is_some()
        || req.expected_stage.is_some_and(ShaderStage::is_ray_tracing)
        || c.feature_flags() & RAYTRACING_TIER_1_1 != 0
        || c.program().is_some_and(|p| {
            matches!(
                p.kind,
                ProgramKind::Library
                    | ProgramKind::RayGeneration
                    | ProgramKind::Miss
                    | ProgramKind::Callable
                    | ProgramKind::ClosestHit
                    | ProgramKind::Intersection
                    | ProgramKind::AnyHit
            )
        })
}

pub(crate) fn validate_input(bytes: &[u8], name: &str, kind: ProgramKind) -> Result<(), Error> {
    if name.is_empty() || name.contains('\0') {
        return Err(Error::InvalidInput(format!(
            "invalid DXR {kind:?} entry name"
        )));
    }
    let c = Container::parse(bytes)?;
    if c.program().is_none_or(|p| p.kind != ProgramKind::Library) {
        return Err(Error::InvalidInput(format!(
            "DXR {kind:?} '{name}' requires a DXIL library"
        )));
    }
    // MSC can crash on a misspelled library export. Check each input separately.
    let exports = c.library_functions();
    if !exports
        .iter()
        .any(|e| e.kind == kind && (e.unmangled_name == name || e.name == name))
    {
        return Err(Error::InvalidInput(format!(
            "DXR library has no {kind:?} export '{name}' in RDAT"
        )));
    }
    Ok(())
}

/// Each optional input has its own tagged position. The ordinary request key
/// already includes the exact entry, roots, lowering revisions and all options.
/// In particular, a pair must never alias a standalone intersection shader.
pub fn combined_key(
    intersection: Option<(&[u8], &str)>,
    any_hit: Option<(&[u8], &str)>,
    global: Option<&RootSignature>,
    local: Option<&RootSignature>,
    options: &CompileOptions,
    fingerprint: &str,
) -> u128 {
    let mut k = KeyHasher::new("dxil-metal/dxr/combined/v1");
    k.bytes(PRODUCER.as_bytes());
    for input in [intersection, any_hit] {
        k.u32(input.is_some() as u32);
        if let Some((dxil, name)) = input {
            let req = CompileRequest {
                local_root_signature: local,
                ..CompileRequest::new(dxil, global, options).entry_point(name)
            };
            k.u128(req.cache_key(fingerprint));
        }
    }
    k.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayHelper {
    Dispatch,
    Triangle,
    Procedural,
}

impl RayHelper {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dispatch => RAY_DISPATCH_INDIRECTION_KERNEL_NAME,
            Self::Triangle => INDIRECT_TRIANGLE_INTERSECTION_FUNCTION_NAME,
            Self::Procedural => INDIRECT_PROCEDURAL_INTERSECTION_FUNCTION_NAME,
        }
    }

    fn stage(self) -> ShaderStage {
        match self {
            Self::Dispatch => ShaderStage::Compute,
            Self::Triangle | Self::Procedural => ShaderStage::Intersection,
        }
    }

    fn options(self, base: &CompileOptions) -> CompileOptions {
        let hit_group_type = match self {
            Self::Dispatch => None,
            Self::Triangle => Some(0),
            Self::Procedural => Some(1),
        };
        CompileOptions {
            hit_group_type,
            ..base.clone()
        }
    }

    pub fn cache_key(self, base: &CompileOptions, fingerprint: &str) -> u128 {
        let mut k = KeyHasher::new("dxil-metal/dxr/generated/v1");
        k.bytes(PRODUCER.as_bytes())
            .bytes(fingerprint.as_bytes())
            .bytes(self.name().as_bytes());
        self.options(base).hash_into(&mut k);
        k.finish()
    }

    fn generate(self, base: &CompileOptions, key: u128) -> Result<CompiledShader, Error> {
        let options = self.options(base);
        let metallib = match self {
            Self::Dispatch => synthesize_indirect_ray_dispatch(&options)?,
            Self::Triangle | Self::Procedural => synthesize_indirect_intersection(&options)?,
        };
        // The synthesis API supplies bytes and a fixed ABI, without IR reflection.
        let function_name = self.name().to_string();
        let stage = self.stage();
        Ok(CompiledShader {
            key,
            producer: ShaderProducer::Msc,
            native_bindings: None,
            stage,
            metallib,
            reflection: ShaderReflection {
                stage,
                function_name: function_name.clone(),
                resources: Vec::new(),
                needs_function_constants: false,
                function_constants: Vec::new(),
                info: StageInfo::None,
                json: String::new(),
            },
            function_name,
        })
    }
}

/// Every member of a link must use the same exact producer. In particular do
/// not re-key a sibling converter's output as the local producer on fallback.
pub struct ReferenceCompiler<'a> {
    pipe: &'a ShaderPipeline,
    local_verified: std::sync::OnceLock<()>,
}

impl<'a> ReferenceCompiler<'a> {
    pub fn new(pipe: &'a ShaderPipeline) -> Result<Self, Error> {
        require_reference()?;
        check_policy(pipe.policy())?;
        let compiler = Self {
            pipe,
            local_verified: std::sync::OnceLock::new(),
        };
        let ns = pipe.converter_fingerprint();
        let requested = std::env::var("PORT_SHADER_FINGERPRINT")
            .or_else(|_| std::env::var("AW2_SHADER_FINGERPRINT"))
            .unwrap_or_default();
        let actual = if let Some(bundle) = crate::precompiled::active() {
            bundle.namespace.as_str()
        } else if let Some(helper) = pipe.helper() {
            helper.fingerprint()
        } else if pipe.backend() == BackendKind::InProcess && !cache::build_disabled() {
            compiler.check_local_converter()?;
            ns
        } else if !requested.trim().is_empty() {
            requested.trim()
        } else {
            ns
        };
        if actual != ns {
            return Err(Error::Load(format!(
                "DXR producer mismatch ({actual} vs cache {ns}). Select an exact {PRODUCER} cache or rebuild in a fresh directory"
            )));
        }
        log::info!(target: "shaders", "DXR producer={PRODUCER} fingerprint={ns} backend={:?}", pipe.backend());
        Ok(compiler)
    }

    fn read_only(&self) -> bool {
        self.pipe.backend() == BackendKind::CacheOnly || cache::build_disabled()
    }

    fn get(
        &self,
        key: u128,
        name: &str,
        fused: bool,
        historical_export: bool,
        build: impl FnOnce() -> Result<CompiledShader, Error>,
    ) -> Result<Arc<CompiledShader>, Error> {
        require_reference()?;
        let load = || {
            self.pipe.cache().get_or_compile(key, || {
                let shader = build()?;
                validate_artifact(&shader, name, fused, key, false)?;
                Ok(shader)
            })
        };
        let shader = if self.read_only() {
            // A miss is a lookup failure, never a conversion attempt or a cached failure.
            cache::run_cache_only(load).map_err(|e| Error::Load(format!(
                "DXR {PRODUCER} '{name}' key {key:032x} missing or invalid. Recapture and rebuild the ray pipeline. {e}"
            )))?
        } else {
            load()?
        };
        validate_artifact(
            &shader,
            name,
            fused,
            key,
            historical_export && self.pipe.policy() == CompilerPolicy::Msc,
        )?;
        Ok(shader)
    }

    fn check_local_converter(&self) -> Result<(), Error> {
        require_conversion()?;
        if self.local_verified.get().is_some() {
            return Ok(());
        }
        let local = crate::native::compiler_fingerprint(self.pipe.policy())?;
        if local != self.pipe.converter_fingerprint() {
            return Err(Error::Load(format!(
                "DXR local generator {local} does not match selected producer {}",
                self.pipe.converter_fingerprint()
            )));
        }
        let _ = self.local_verified.set(());
        if self.pipe.backend() == BackendKind::Helper {
            log::info!(target: "shaders", "DXR synthesis and fusion use matching in-process {PRODUCER} on cache misses");
        }
        Ok(())
    }

    // Mixed dispatch uses its canonical recipe key. Generate the actual
    // library directly under that key, without a second cached copy.
    pub(crate) fn build_dispatch(&self, base: &CompileOptions, key: u128) -> Result<CompiledShader, Error> {
        self.check_local_converter()?;
        let shader = RayHelper::Dispatch.generate(base, key)?;
        check_reference_dispatch(&shader, key)?;
        Ok(shader)
    }

    pub fn helper(
        &self,
        kind: RayHelper,
        base: &CompileOptions,
    ) -> Result<Arc<CompiledShader>, Error> {
        require_reference()?;
        if base.ray_tracing.is_none() {
            return Err(Error::InvalidInput(
                "DXR helper requires a ray configuration".into(),
            ));
        }
        let key = kind.cache_key(base, self.pipe.converter_fingerprint());
        let shader = self.get(key, kind.name(), false, false, || {
            self.check_local_converter()?;
            kind.generate(base, key)
        })?;
        expect_stage(shader, kind.stage())
    }

    /// Ordinary exports retain their v1 request keys and standalone manifest
    /// capture. Use the exact-key lookup above for all members of the link.
    pub fn visible(
        &self,
        req: &CompileRequest<'_>,
        stage: ShaderStage,
    ) -> Result<Arc<CompiledShader>, Error> {
        require_reference()?;
        let name = metal_name(req.options)?;
        if !stage.is_ray_tracing() || req.options.ray_tracing.is_none() || req.entry_point.is_none()
        {
            return Err(Error::InvalidInput(
                "DXR visible export needs a ray stage, configuration and entry".into(),
            ));
        }
        // Stage expectations do not affect the artifact key and must not
        // poison the shared negative cache if a caller expects the wrong one.
        if let Some(expected) = req.expected_stage {
            if expected != stage {
                return Err(Error::StageMismatch {
                    expected,
                    actual: stage,
                });
            }
        }
        let hash = hash128(req.dxil);
        let fp64 = crate::bitcode::needs_fp64_lowering_for_hash(hash, req.dxil);
        if !self.read_only() {
            if let Some(m) = self.pipe.manifest() {
                if let Err(e) = m.record_with_dxil_hash(req, hash, fp64) {
                    log::warn!(target: "shaders", "DXR shader manifest: {e}");
                }
            }
        }
        let req = CompileRequest {
            expected_stage: None,
            ..*req
        };
        let key = req.cache_key_with_dxil_hash(hash, fp64, self.pipe.converter_fingerprint());
        let shader = self.get(key, name, false, true, || match self.pipe.helper() {
            Some(helper) => helper.compile(&req, key),
            None => compile_uncached(&req),
        })?;
        expect_stage(shader, stage)
    }

    pub fn combined(
        &self,
        intersection: (&[u8], &str),
        any_hit: (&[u8], &str),
        global: Option<&RootSignature>,
        local: Option<&RootSignature>,
        options: &CompileOptions,
    ) -> Result<Arc<CompiledShader>, Error> {
        require_reference()?;
        if options.ray_tracing.is_none() || options.hit_group_type != Some(1) {
            return Err(Error::InvalidInput(
                "DXR fusion requires a procedural group and a ray configuration".into(),
            ));
        }
        check_fusion_libraries(intersection.0, any_hit.0)?;
        let name = metal_name(options)?;
        let key = combined_key(
            Some(intersection),
            Some(any_hit),
            global,
            local,
            options,
            self.pipe.converter_fingerprint(),
        );
        let shader = self.get(key, name, true, false, || {
            self.check_local_converter()?;
            compile_combined_hit_group(Some(intersection), Some(any_hit), global, local, options)
        })?;
        // MSC 4.0.1 reflects a fused intersection/any-hit entry as AnyHit.
        match shader.stage {
            ShaderStage::Intersection | ShaderStage::AnyHit => Ok(shader),
            actual => Err(Error::InvalidInput(format!(
                "unexpected fused DXR stage {actual:?}"
            ))),
        }
    }
}

fn validate_artifact(
    shader: &CompiledShader,
    name: &str,
    fused: bool,
    key: u128,
    allow_historical: bool,
) -> Result<(), Error> {
    // When combining entries, MSC can disambiguate the shared requested
    // name with an LLVM numeric suffix (e.g. ".1"). Link by the exact
    // reflected spelling, and include that spelling in the device key.
    let numbered = fused
        && shader
            .function_name
            .strip_prefix(name)
            .and_then(|s| s.strip_prefix('.'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let msc = shader.producer == ShaderProducer::Msc
        || (allow_historical && shader.producer == ShaderProducer::Unrecorded);
    if !msc
        || shader.native_bindings.is_some()
        || (shader.function_name != name && !numbered)
        || shader.reflection.function_name != shader.function_name
        || shader.stage != shader.reflection.stage
        || !shader.metallib.starts_with(b"MTLB")
    {
        return Err(Error::InvalidInput(format!(
            "invalid DXR {PRODUCER} artifact '{name}' key {key:032x}. Rebuild the ray pipeline"
        )));
    }
    Ok(())
}

fn metal_name(options: &CompileOptions) -> Result<&str, Error> {
    options
        .metal_function_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::InvalidInput("linked DXR function requires a Metal entry name".into())
        })
}

pub(crate) fn check_native_dispatch(shader: &CompiledShader, key: u128) -> Result<(), Error> {
    if shader.key != key
        || shader.producer != ShaderProducer::NativeDxil
        || shader.stage != ShaderStage::Compute
        || shader.function_name != crate::native_dxil::ray::ENTRY
        || !shader.metallib.starts_with(b"MTLB")
        || shader.reflection.function_name != crate::native_dxil::ray::ENTRY
        || shader.reflection.stage != ShaderStage::Compute
        || shader.reflection.needs_function_constants
        || !shader.reflection.function_constants.is_empty()
        || !matches!(shader.native_bindings, Some(crate::native::NativeBindings::Dxil(_)))
    {
        return Err(Error::Io(format!(
            "invalid native DXR linked artifact {key:032x}"
        )));
    }
    Ok(())
}

pub(crate) fn check_reference_dispatch(shader: &CompiledShader, key: u128) -> Result<(), Error> {
    validate_artifact(shader, RayHelper::Dispatch.name(), false, key, false)?;
    if shader.key != key {
        return Err(Error::InvalidInput(format!("invalid DXR dispatch key {key:032x}")));
    }
    check_stage(shader, ShaderStage::Compute)
}

fn check_stage(shader: &CompiledShader, expected: ShaderStage) -> Result<(), Error> {
    if shader.stage != expected {
        return Err(Error::StageMismatch { expected, actual: shader.stage });
    }
    Ok(())
}

fn expect_stage(
    shader: Arc<CompiledShader>,
    expected: ShaderStage,
) -> Result<Arc<CompiledShader>, Error> {
    check_stage(&shader, expected)?;
    Ok(shader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RayTracingConfig, RootSignatureDesc};

    #[test]
    fn fusion_binds_both_roles_entries_roots_options_and_producer() {
        let options = CompileOptions {
            hit_group_type: Some(1),
            ray_tracing: Some(RayTracingConfig::default()),
            metal_function_name: Some("visible".into()),
            ..Default::default()
        };
        let mut desc = RootSignatureDesc::covering(&[]);
        let global = RootSignature::new_deferred(desc.clone());
        desc.flags = crate::root_signature::flags::LOCAL_ROOT_SIGNATURE;
        let local = RootSignature::new_deferred(desc);
        let i = Some((&b"module"[..], "Intersection"));
        let a = Some((&b"module"[..], "AnyHit"));
        let g = Some(global.as_ref());
        let l = Some(local.as_ref());
        let key = |i, a, g, l, o: &CompileOptions, f: &str| combined_key(i, a, g, l, o, f);
        let original = key(i, a, g, l, &options, "producer");
        let mut changed = options.clone();
        changed.ray_tracing.as_mut().unwrap().max_recursive_depth += 1;
        for other in [
            key(i, None, g, l, &options, "producer"),
            key(None, a, g, l, &options, "producer"),
            key(a, i, g, l, &options, "producer"),
            key(
                Some((b"different", "Intersection")),
                a,
                g,
                l,
                &options,
                "producer",
            ),
            key(
                i,
                Some((b"different", "AnyHit")),
                g,
                l,
                &options,
                "producer",
            ),
            key(i, Some((b"module", "Other")), g, l, &options, "producer"),
            key(i, a, None, l, &options, "producer"),
            key(i, a, g, None, &options, "producer"),
            key(i, a, g, l, &changed, "producer"),
            key(i, a, g, l, &options, "other"),
            CompileRequest::new(b"module", g, &options)
                .entry_point("Intersection")
                .local_root_signature(&local)
                .cache_key("producer"),
        ] {
            assert_ne!(original, other);
        }
    }

    #[test]
    fn helpers_key_kind_target_and_complete_ray_configuration() {
        let base = CompileOptions {
            ray_tracing: Some(RayTracingConfig::default()),
            ..Default::default()
        };
        let mut seen = std::collections::HashSet::new();
        for helper in [
            RayHelper::Dispatch,
            RayHelper::Triangle,
            RayHelper::Procedural,
        ] {
            let key = helper.cache_key(&base, "converter");
            assert!(seen.insert(key));
            assert_ne!(key, helper.cache_key(&base, "other"));
            let mut changed = base.clone();
            changed.ray_tracing.as_mut().unwrap().any_hit_intrinsics ^= 1;
            assert_ne!(key, helper.cache_key(&changed, "converter"));
            let mut changed = base.clone();
            changed.min_macos = Some("99.0".into());
            assert_ne!(key, helper.cache_key(&changed, "converter"));
        }
    }
}
