//! Native Direct3D translation. Importing the original shader and building its
//! binding description require neither a loaded converter nor a Metal device.
mod notes;
pub use notes::SourceNote;

use crate::dxbc::{Container, ProgramKind};
use crate::hash::{hash128, KeyHasher};
use crate::selection::{Route, Selection};
use crate::spirv_metal::{ApplePlatform, MetalTarget, MetalToolchain};
use crate::{
    CompileRequest, CompiledShader, CompilerPolicy, Error, ShaderProducer, ShaderReflection,
};

/// Per-register accesses from the frontend. Several can share one reflected
/// root-table pointer. Preserve them separately from the runtime reflection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeBindings {
    Dxil(Vec<crate::native_dxil::ResourceAccess>),
    Dxbc(Vec<crate::native_dxbc::Binding>),
    Sm13(Box<crate::native_sm13::StageMetadata>),
    OpenGl(Box<crate::spirv_metal::opengl::StageMetadata>),
    Vulkan(Box<crate::spirv_metal::vulkan::StageMetadata>),
    VulkanProgram(Box<crate::spirv_metal::vulkan::ProgramMetadata>),
}

/// Inspectable output before invoking the Apple device toolchain. Native entries
/// use the runtime's root image, descriptor heaps and Metal vertex layout.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeTranslation {
    pub producer: ShaderProducer,
    /// Compute synchronization choices, available before invoking Metal.
    pub group_refinements: Vec<crate::native_dxil::GroupRefinement>,
    /// Original export, before Metal naming. SM4/5 has one implicit entry.
    pub source_entry: String,
    /// Source diagnostics for DXIL, including linked functions. Empty for
    /// other formats. These are independent of the live binding contract.
    pub phi_refinements: Vec<crate::native_dxil::PhiRefinement>,
    pub bindings: NativeBindings,
    /// DXIL coherent UAV ordering diagnostics. Empty for other producers.
    pub uav_ordering: crate::native_dxil::UavOrdering,
    /// DXIL fragment sites widened to preserve quad derivatives.
    pub fragment_gradients: Vec<crate::native_dxil::FragmentGradient>,
    pub msl: String,
    pub reflection: ShaderReflection,
}

fn import_error(unsupported: bool, e: impl std::fmt::Display) -> Error {
    if unsupported {
        Error::Unsupported(e.to_string())
    } else {
        Error::InvalidInput(e.to_string())
    }
}

/// Translate without falling back or invoking the Apple toolchain.
/// Honors `PORT_SHADER_PROFILE` (`strict` default, `compat` opt-in).
pub fn translate_native(req: &CompileRequest<'_>) -> Result<NativeTranslation, Error> {
    let profile = crate::native_dxil::Profile::from_env()
        .map_err(|e| import_error(e.is_unsupported(), e))?;
    let rtz = profile.is_compat()
        && target_for_profile(profile)?.msl.rtz_fp_conversion;
    translate_native_with_profile(req, profile, rtz)
}

/// Translate with an explicit native DXIL [`crate::native_dxil::Profile`].
pub fn translate_native_with_profile(
    req: &CompileRequest<'_>,
    profile: crate::native_dxil::Profile,
    rtz_half_pack: bool,
) -> Result<NativeTranslation, Error> {
    if req.entry_point == Some("") {
        return Err(Error::InvalidInput("empty entry point name".into()));
    }
    let container = Container::parse(req.dxil)?;
    if req.local_root_signature.is_some()
        || req.options.ray_tracing.is_some()
        || req.options.hit_group_type.is_some()
    {
        return Err(Error::Unsupported(
            "native ray state or local root signature".into(),
        ));
    }
    let translated = if container.is_sm4_bytecode() {
        let out = crate::native_dxbc::translate_with_profile(
            req,
            profile.is_compat(),
            profile == crate::native_dxil::Profile::Compat,
            rtz_half_pack,
        )
        .map_err(|e| import_error(e.is_unsupported(), e))?;
        NativeTranslation {
            producer: ShaderProducer::NativeDxbc,
            group_refinements: vec![],
            source_entry: "main".into(),
            phi_refinements: vec![],
            bindings: NativeBindings::Dxbc(out.bindings),
            uav_ordering: Default::default(),
            fragment_gradients: Vec::new(),
            msl: out.msl,
            reflection: out.reflection,
        }
    } else if container.part(crate::dxbc::FOURCC_DXIL).is_some() {
        let out = crate::native_dxil::translate_with_profile(req, profile, rtz_half_pack)
            .map_err(|e| import_error(e.is_unsupported(), e))?;
        NativeTranslation {
            producer: ShaderProducer::NativeDxil,
            group_refinements: out.group_refinements,
            source_entry: out.source_entry,
            phi_refinements: out.phi_refinements,
            bindings: NativeBindings::Dxil(out.access),
            uav_ordering: out.uav_ordering,
            fragment_gradients: out.fragment_gradients,
            msl: out.msl,
            reflection: out.reflection,
        }
    } else {
        return Err(Error::InvalidInput(
            "container has no DXIL or SM4/SM5 bytecode".into(),
        ));
    };
    if let Some(expected) = req.expected_stage {
        let actual = translated.reflection.stage;
        if expected != actual {
            return Err(Error::StageMismatch { expected, actual });
        }
    }
    Ok(translated)
}

/// Shared translation check for selection, coverage and single-stage builds.
/// Execution also requires admission of all final bindings. In particular,
/// non-null atomic textures need the live view and allocation usage checked
/// by the renderer before it submits the command buffer.
pub fn translate_for_dispatch(req: &CompileRequest<'_>) -> Result<NativeTranslation, Error> {
    translate_native(req)
}

fn version(s: &str) -> Result<(u16, u16), Error> {
    let bad = || {
        Error::InvalidInput(format!(
            "expected a deployment version such as 27.0, got {s:?}"
        ))
    };
    let mut words = s.split('.');
    let major = words
        .next()
        .and_then(|v| v.parse().ok())
        .filter(|&v: &u16| v > 0)
        .ok_or_else(bad)?;
    let minor = words.next().unwrap_or("0").parse().map_err(|_| bad())?;
    if words.next().is_some_and(|v| v != "0") || words.next().is_some() {
        return Err(bad());
    }
    Ok((major, minor))
}

use std::sync::atomic::{AtomicU8, Ordering};

const RTZ_PROBE_UNKNOWN: u8 = 0;
const RTZ_PROBE_UNSUPPORTED: u8 = 1;
const RTZ_PROBE_SUPPORTED: u8 = 2;

static PROBED_RTZ_FP: AtomicU8 = AtomicU8::new(RTZ_PROBE_UNKNOWN);

/// Record the one-time Metal 4.1 RTZ float-conversion compile probe from
/// `Device` initialization. Callers skip this when source compilation is
/// disabled (e.g. sealed cache-only bundles) so the probe stays unknown.
pub fn set_probed_rtz_fp_conversion(supported: bool) {
    let val = if supported {
        RTZ_PROBE_SUPPORTED
    } else {
        RTZ_PROBE_UNSUPPORTED
    };
    PROBED_RTZ_FP.store(val, Ordering::Relaxed);
}

/// Result of [`set_probed_rtz_fp_conversion`], or `None` when not probed.
#[inline]
pub fn probed_rtz_fp_conversion() -> Option<bool> {
    match PROBED_RTZ_FP.load(Ordering::Relaxed) {
        RTZ_PROBE_SUPPORTED => Some(true),
        RTZ_PROBE_UNSUPPORTED => Some(false),
        _ => None,
    }
}

fn env_bool(name: &str) -> Option<bool> {
    let v = std::env::var(name).ok()?;
    let t = v.trim();
    if t.is_empty() {
        return None;
    }
    Some(!matches!(
        t.to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    ))
}

pub(crate) fn env_rtz_fp_conversion() -> Option<bool> {
    env_bool("PORT_METAL41_RTZ_FP").or_else(|| env_bool("PORT_METAL41"))
}

#[inline]
fn resolve_rtz_fp_with(env: Option<bool>, probed: Option<bool>, default: bool) -> bool {
    env.or(probed).unwrap_or(default)
}

fn apply_profile_target(target: &mut MetalTarget, profile: crate::native_dxil::Profile) {
    if profile.is_compat() {
        if target.min_os.0 >= 27 {
            let rtz =
                resolve_rtz_fp_with(env_rtz_fp_conversion(), probed_rtz_fp_conversion(), true);
            target.msl = crate::spirv_metal::MslCompileOptions::metal41(rtz);
        }
        target.msl.fast_math = true;
    }
}

/// Offline cross-compilation target adjusted for a native DXIL profile.
/// Under [`crate::native_dxil::Profile::Compat`] on macOS/iOS 27+, enables
/// MSL 4.1 `-fmetal-rtz-fp-conversion` for hardware `f32 -> f16` RTZ packing
/// unless overridden via `PORT_METAL41_RTZ_FP` / `PORT_METAL41` or reported
/// unsupported by [`set_probed_rtz_fp_conversion`].
pub fn target_for_profile(profile: crate::native_dxil::Profile) -> Result<MetalTarget, Error> {
    let mut target = native_target()?;
    apply_profile_target(&mut target, profile);
    Ok(target)
}

/// Offline cross-compilation target. Cache-only consumers use the exact namespace
/// from the package, without running Xcode tools or consulting the build host.
pub fn native_target() -> Result<MetalTarget, Error> {
    match configured_target()? {
        Some(target) => Ok(target),
        None => parse_target(&format!("macos-{}", crate::compiler::DEFAULT_MIN_MACOS)),
    }
}

/// Inspect an explicit build target without inventing a target for legacy
/// requests or consulting the installed compiler.
pub fn configured_target() -> Result<Option<MetalTarget>, Error> {
    match std::env::var("PORT_SHADER_TARGET") {
        Ok(raw) => parse_target(&raw).map(Some),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(Error::InvalidInput(
            "PORT_SHADER_TARGET must be UTF-8".into(),
        )),
    }
}

/// Inspect the selected offline build identity without compiling a shader.
pub fn compiler_fingerprint(policy: CompilerPolicy) -> Result<String, Error> {
    Ok(DirectCompiler::open(policy)?.fingerprint)
}

fn build_key(
    policy: CompilerPolicy,
    build: &str,
    tools: u128,
    profile: crate::native_dxil::Profile,
) -> KeyHasher {
    let mut key = KeyHasher::new("port-factory/direct-compiler/v2");
    key.bytes(build.as_bytes())
        .bytes(policy.as_str().as_bytes())
        .u128(tools);
    if profile != crate::native_dxil::Profile::Strict {
        key.bytes(b"profile=").bytes(profile.as_str().as_bytes());
    }
    key
}

/// The same native namespace for explicit SDK builds and the configured pipeline.
/// Does not load a converter or probe the host.
pub fn native_namespace(tools: &MetalToolchain) -> String {
    recorded_native_namespace(env!("PORT_SHADER_BUILD"), tools.fingerprint())
}

/// Producer identity independent of deployment target and installed Metal tools.
pub const COMPILER_ID: &str = env!("PORT_SHADER_BUILD");
pub const SDK_SHADER_ABI: &str = concat!("aspf-shader-v1:", env!("PORT_SHADER_BUILD"));

pub fn recorded_native_namespace(build: &str, tools: u128) -> String {
    recorded_native_namespace_for(build, tools, crate::native_dxil::Profile::Strict)
}

pub(crate) fn recorded_native_namespace_for(
    build: &str,
    tools: u128,
    profile: crate::native_dxil::Profile,
) -> String {
    let key = build_key(CompilerPolicy::Native, build, tools, profile);
    format!("pf2-native-{:032x}", key.finish())
}

/// Parse a `PORT_SHADER_TARGET` value without changing the environment or probing tools.
/// OS 27+ targets use MSL 4.1 unless `PORT_METAL41_SPIRV=0` (or `PORT_METAL41=0`) pins 4.0.
pub fn parse_target(raw: &str) -> Result<MetalTarget, Error> {
    let bad = || {
        Error::InvalidInput(format!("unknown PORT_SHADER_TARGET {raw:?}, expected macos-27.0, ios-26.0 or ios-simulator-26.0"))
    };
    let (platform, v) = raw.rsplit_once('-').ok_or_else(bad)?;
    let (major, minor) = version(v)?;
    let target = match platform {
        "macos" => MetalTarget::macos(major, minor),
        "ios" => MetalTarget::ios(major, minor),
        "ios-simulator" => MetalTarget::ios_simulator(major, minor),
        _ => return Err(bad()),
    };
    let msl41 = env_bool("PORT_METAL41_SPIRV").or_else(|| env_bool("PORT_METAL41"));
    Ok(if msl41 == Some(false) {
        target.with_msl40()
    } else {
        target
    })
}

pub(crate) fn mixed_target() -> Result<MetalTarget, Error> {
    let target = native_target()?;
    if target.platform != ApplePlatform::MacOS {
        return Err(Error::Unsupported(
            "mixed MSC and native libraries require a common macOS target".into(),
        ));
    }
    Ok(target)
}

fn check_target(req: &CompileRequest<'_>, target: MetalTarget) -> Result<(), Error> {
    if target.platform == ApplePlatform::MacOS {
        if let Some(os) = req.options.min_macos.as_deref() {
            if version(os)? != target.min_os {
                return Err(Error::InvalidInput(format!(
                    "request targets macOS {os}, native tools selected {}.{}",
                    target.min_os.0, target.min_os.1
                )));
            }
        }
    }
    Ok(())
}

/// Standalone manifest requests have no group approval. Only exploratory
/// compute can still choose either producer. Check its target (and that of
/// exploratory graphics) before sharing a build with a forced route.
pub(crate) fn mixed_default(
    req: &CompileRequest<'_>,
    selected: bool,
    target: MetalTarget,
) -> Result<Route, Error> {
    if selected {
        return Ok(Route::Reference);
    }
    check_target(req, target)?;
    if Container::parse(req.dxil)?
        .program()
        .is_some_and(|p| p.kind == ProgramKind::Compute)
    {
        Ok(Route::Default)
    } else {
        log::info!(target: "shaders", "using MSC for {:032x}: linked stages require a group decision", hash128(req.dxil));
        Ok(Route::Reference)
    }
}

/// Loaded only on an actual compilation host. The client and the player use
/// the returned identity as an opaque exact namespace.
pub(crate) struct DirectCompiler {
    policy: CompilerPolicy,
    profile: crate::native_dxil::Profile,
    fingerprint: String,
    pub(crate) selection: Option<Selection>,
    native: Option<(MetalTarget, MetalToolchain)>,
}

impl DirectCompiler {
    pub(crate) fn open(policy: CompilerPolicy) -> Result<Self, Error> {
        if crate::cache::build_disabled() {
            return Err(Error::Load(
                "compiler discovery is disabled during cache-only execution".into(),
            ));
        }
        if policy == CompilerPolicy::Msc {
            return Ok(Self {
                policy,
                profile: crate::native_dxil::Profile::Strict,
                selection: Selection::load(policy, "")?,
                fingerprint: crate::ffi::api()?.fingerprint.clone(),
                native: None,
            });
        }
        let profile = crate::native_dxil::Profile::from_env()
            .map_err(|e| import_error(e.is_unsupported(), e))?;
        let mut target = if policy == CompilerPolicy::PreferNative {
            mixed_target()?
        } else {
            native_target()?
        };
        apply_profile_target(&mut target, profile);
        Self::with_tools_profile(policy, profile, MetalToolchain::discover(target)?)
    }

    pub(crate) fn for_native_tools(tools: &MetalToolchain) -> Result<Self, Error> {
        if crate::cache::source_compilation_disabled() {
            return Err(Error::Load("native export requires an enabled build host".into()));
        }
        let profile = crate::native_dxil::Profile::from_env()
            .map_err(|e| import_error(e.is_unsupported(), e))?;
        Self::with_tools_profile(CompilerPolicy::Native, profile, tools.clone())
    }

    fn with_tools_profile(
        policy: CompilerPolicy,
        profile: crate::native_dxil::Profile,
        tools: MetalToolchain,
    ) -> Result<Self, Error> {
        let target = tools.target().ok_or_else(|| {
            Error::InvalidInput("native compilation requires a deployment target".into())
        })?;
        let fingerprint = if policy == CompilerPolicy::Native {
            let key = build_key(policy, env!("PORT_SHADER_BUILD"), tools.fingerprint(), profile);
            format!("pf2-native-{:032x}", key.finish())
        } else {
            let mut key = build_key(policy, env!("PORT_SHADER_BUILD"), tools.fingerprint(), profile);
            key.bytes(crate::ffi::api()?.fingerprint.as_bytes());
            if let Some(file) = crate::dxilconv::library_path() {
                if let Some(uuid) = crate::ffi::macho_uuid(file) {
                    key.bytes(b"dxilconv-uuid").bytes(&uuid);
                } else {
                    let bytes = std::fs::read(file)
                        .map_err(|e| Error::Io(format!("fingerprinting DXILConv: {e}")))?;
                    key.bytes(b"dxilconv-content").u128(hash128(&bytes));
                }
            }
            format!("pf2-mixed-{:032x}", key.finish())
        };
        let selection = Selection::load(policy, &fingerprint)?;
        let fingerprint = selection
            .as_ref()
            .map(Selection::fingerprint)
            .unwrap_or(fingerprint);
        Ok(Self {
            policy,
            profile,
            fingerprint,
            selection,
            native: Some((target, tools)),
        })
    }

    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub(crate) fn policy(&self) -> CompilerPolicy {
        self.policy
    }

    pub(crate) fn compile_linked_msl(&self, source: &str) -> Result<Vec<u8>, Error> {
        self.native_tools()?.compile(source)
    }

    pub(crate) fn native_tools(&self) -> Result<&MetalToolchain, Error> {
        self.native.as_ref().map(|(_, tools)| tools).ok_or_else(|| {
            Error::Unsupported("this stage requires a native Metal toolchain".into())
        })
    }

    pub(crate) fn target(&self) -> Option<MetalTarget> {
        self.native.as_ref().map(|(target, _)| *target)
    }

    pub(crate) fn compile(
        &self,
        req: &CompileRequest<'_>,
        route: Route,
        libraries: Option<&crate::cache::MslReuse>,
    ) -> Result<CompiledShader, Error> {
        let rtz = self.target().is_some_and(|t| t.msl.rtz_fp_conversion);
        self.compile_with(req, route, libraries, || {
            translate_native_with_profile(req, self.profile, rtz)
        })
    }

    pub(crate) fn compile_with(
        &self,
        req: &CompileRequest<'_>,
        route: Route,
        libraries: Option<&crate::cache::MslReuse>,
        translate: impl FnOnce() -> Result<NativeTranslation, Error>,
    ) -> Result<CompiledShader, Error> {
        if route != Route::Default && self.policy != CompilerPolicy::PreferNative {
            return Err(Error::InvalidInput(
                "a forced group route requires a mixed compiler".into(),
            ));
        }
        let Some((target, tools)) = &self.native else {
            return crate::compile_uncached(req);
        };
        let reference = || {
            let mut shader = crate::compile_uncached(req)?;
            shader.key = req.cache_key(self.fingerprint());
            Ok(shader)
        };
        let route = if self.policy == CompilerPolicy::PreferNative && route == Route::Default {
            mixed_default(req, self.selection.is_some(), *target)?
        } else {
            route
        };
        if route == Route::Reference {
            return reference();
        }
        check_target(req, *target)?;
        let translated = match translate() {
            Err(Error::Unsupported(reason))
                if self.policy == CompilerPolicy::PreferNative && route == Route::Default =>
            {
                log::info!(target: "shaders", "using MSC for {:032x}: {reason}", hash128(req.dxil));
                return reference();
            }
            other => other?,
        };
        let key = req.cache_key(self.fingerprint());
        let metallib = match libraries {
            Some(cache) if self.policy == CompilerPolicy::Native => {
                match cache.standalone_library(key, req.dxil, &translated, *target) {
                    Some(result) => result?,
                    None => cache.compile(translated.msl, |source| tools.compile(source))?,
                }
            }
            _ => tools.compile(&translated.msl)?,
        };
        Ok(CompiledShader {
            producer: translated.producer,
            native_bindings: Some(translated.bindings),
            function_name: translated.reflection.function_name.clone(),
            stage: translated.reflection.stage,
            reflection: translated.reflection,
            metallib,
            key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_entry_and_access_survive_shared_translation() {
        let bytes = include_bytes!("../tests/fixtures/static_samplers.cs.dxil");
        let root = crate::RootSignature::new_deferred(
            crate::RootSignatureDesc::covering_dxil(bytes).unwrap(),
        );
        let opts = crate::CompileOptions::default();
        let req = CompileRequest::new(bytes, Some(&root), &opts);
        let t = translate_native(&req).unwrap();
        assert_eq!(t.source_entry, "main");
        let NativeBindings::Dxil(access) = t.bindings else {
            panic!("expected DXIL accesses")
        };
        assert_eq!(access.len(), 4);
        assert!(access.iter().any(|a| a.read));
        assert!(access.iter().any(|a| a.write));
    }

    #[test]
    fn explicit_destination_parsing() {
        assert_eq!(
            parse_target("macos-27.0.0").unwrap(),
            MetalTarget::macos(27, 0)
        );
        assert_eq!(parse_target("ios-26.1").unwrap(), MetalTarget::ios(26, 1));
        assert_eq!(
            parse_target("ios-simulator-26").unwrap(),
            MetalTarget::ios_simulator(26, 0)
        );
        for bad in ["ios", "other-26", "ios-0", "macos-27.0.1", "macos-27.0.0.0"] {
            assert!(parse_target(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rtz_resolution_prefers_env_then_probe_then_default() {
        assert!(!resolve_rtz_fp_with(Some(false), Some(true), true));
        assert!(resolve_rtz_fp_with(Some(true), Some(false), false));
        assert!(!resolve_rtz_fp_with(None, Some(false), true));
        assert!(resolve_rtz_fp_with(None, Some(true), false));
        assert!(resolve_rtz_fp_with(None, None, true));
        assert!(!resolve_rtz_fp_with(None, None, false));
    }
}
