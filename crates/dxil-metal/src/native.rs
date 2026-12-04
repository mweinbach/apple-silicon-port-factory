//! Native Direct3D translation. Importing the original shader and building its
//! binding description require neither a loaded converter nor a Metal device.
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
}

/// Inspectable output before invoking the Apple device toolchain. Native entries
/// use the runtime's root image, descriptor heaps and Metal vertex layout.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeTranslation {
    pub producer: ShaderProducer,
    /// Original export, before Metal naming. SM4/5 has one implicit entry.
    pub source_entry: String,
    pub bindings: NativeBindings,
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
pub fn translate_native(req: &CompileRequest<'_>) -> Result<NativeTranslation, Error> {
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
        let out =
            crate::native_dxbc::translate(req).map_err(|e| import_error(e.is_unsupported(), e))?;
        NativeTranslation {
            producer: ShaderProducer::NativeDxbc,
            source_entry: "main".into(),
            bindings: NativeBindings::Dxbc(out.bindings),
            msl: out.msl,
            reflection: out.reflection,
        }
    } else if container.part(crate::dxbc::FOURCC_DXIL).is_some() {
        let out =
            crate::native_dxil::translate(req).map_err(|e| import_error(e.is_unsupported(), e))?;
        NativeTranslation {
            producer: ShaderProducer::NativeDxil,
            source_entry: out.source_entry,
            bindings: NativeBindings::Dxil(out.access),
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

/// Apply the same dispatch admission in linked preflight and single-stage
/// builds, before mixed policy picks a producer. Direct translation exposes
/// the contract to callers that validate every possible live texture view.
pub fn translate_for_dispatch(req: &CompileRequest<'_>) -> Result<NativeTranslation, Error> {
    let t = translate_native(req)?;
    if matches!(&t.bindings, NativeBindings::Dxil(views)
        if views.iter().any(|r| r.atomic && r.kind.texture_component().is_some()))
    {
        return Err(Error::Unsupported(
            "automatic dispatch cannot verify atomic texture format and ShaderAtomic usage".into(),
        ));
    }
    Ok(t)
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

/// Offline cross-compilation target. Cache-only consumers use the exact namespace
/// from the package, without running Xcode tools or consulting the build host.
pub fn native_target() -> Result<MetalTarget, Error> {
    let raw = match std::env::var("PORT_SHADER_TARGET") {
        Ok(s) => s,
        Err(std::env::VarError::NotPresent) => {
            format!("macos-{}", crate::compiler::DEFAULT_MIN_MACOS)
        }
        Err(_) => {
            return Err(Error::InvalidInput(
                "PORT_SHADER_TARGET must be UTF-8".into(),
            ))
        }
    };
    parse_target(&raw)
}

/// Inspect the selected offline build identity without compiling a shader.
pub fn compiler_fingerprint(policy: CompilerPolicy) -> Result<String, Error> {
    Ok(DirectCompiler::open(policy)?.fingerprint)
}

fn build_key(policy: CompilerPolicy, build: &str, tools: u128) -> KeyHasher {
    let mut key = KeyHasher::new("port-factory/direct-compiler/v2");
    key.bytes(build.as_bytes())
        .bytes(policy.as_str().as_bytes())
        .u128(tools);
    key
}

/// The same native namespace for explicit SDK builds and the configured pipeline.
/// Does not load a converter or probe the host.
pub fn native_namespace(tools: &MetalToolchain) -> String {
    recorded_native_namespace(env!("PORT_SHADER_BUILD"), tools.fingerprint())
}

pub(crate) fn recorded_native_namespace(build: &str, tools: u128) -> String {
    let key = build_key(CompilerPolicy::Native, build, tools);
    format!("pf2-native-{:032x}", key.finish())
}

/// Parse a `PORT_SHADER_TARGET` value without changing the environment or probing tools.
pub fn parse_target(raw: &str) -> Result<MetalTarget, Error> {
    let bad = || {
        Error::InvalidInput(format!("unknown PORT_SHADER_TARGET {raw:?}, expected macos-27.0, ios-26.0 or ios-simulator-26.0"))
    };
    let (platform, v) = raw.rsplit_once('-').ok_or_else(bad)?;
    let (major, minor) = version(v)?;
    match platform {
        "macos" => Ok(MetalTarget::macos(major, minor)),
        "ios" => Ok(MetalTarget::ios(major, minor)),
        "ios-simulator" => Ok(MetalTarget::ios_simulator(major, minor)),
        _ => Err(bad()),
    }
}

/// Loaded only on an actual compilation host. The client and the player use
/// the returned identity as an opaque exact namespace.
pub(crate) struct DirectCompiler {
    policy: CompilerPolicy,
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
                selection: Selection::load(policy, "")?,
                fingerprint: crate::ffi::api()?.fingerprint.clone(),
                native: None,
            });
        }
        let target = native_target()?;
        if policy == CompilerPolicy::PreferNative && target.platform != ApplePlatform::MacOS {
            return Err(Error::Unsupported(
                "mixed MSC and native libraries require a common macOS target".into(),
            ));
        }
        let tools = MetalToolchain::discover(target)?;
        let fingerprint = if policy == CompilerPolicy::Native {
            native_namespace(&tools)
        } else {
            let mut key = build_key(policy, env!("PORT_SHADER_BUILD"), tools.fingerprint());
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

    pub(crate) fn compile(
        &self,
        req: &CompileRequest<'_>,
        route: Route,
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
        if route == Route::Reference || (route == Route::Default && self.selection.is_some()) {
            return reference();
        }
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
        // Mixed builds opt in by complete group. Until a linked group is
        // approved together, keep all its stages and synthesized helpers on MSC.
        let mixed = self.policy == CompilerPolicy::PreferNative && route == Route::Default;
        let candidate = if mixed
            && Container::parse(req.dxil)?
                .program()
                .is_none_or(|p| p.kind != ProgramKind::Compute)
        {
            Err(Error::Unsupported(
                "linked stages require a group decision".into(),
            ))
        } else {
            translate_for_dispatch(req)
        };
        let translated = match candidate {
            Err(Error::Unsupported(reason)) if mixed => {
                log::info!(target: "shaders", "using MSC for {:032x}: {reason}", hash128(req.dxil));
                return reference();
            }
            other => other?,
        };
        let metallib = tools.compile(&translated.msl)?;
        Ok(CompiledShader {
            producer: translated.producer,
            native_bindings: Some(translated.bindings),
            function_name: translated.reflection.function_name.clone(),
            stage: translated.reflection.stage,
            reflection: translated.reflection,
            metallib,
            key: req.cache_key(self.fingerprint()),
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
}
