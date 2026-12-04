//! Preserve the original Direct3D request and the selected root on every path.

use super::*;
use crate::{
    dxbc::{
        build_container, Container, ProgramInfo, ProgramKind, FOURCC_DXIL, FOURCC_SHDR, FOURCC_SHEX,
    },
    native::NativeBindings,
    spirv_metal::ApplePlatform,
    translate_native, CacheConfig, CompileOptions, CompileRequest, CompilerPolicy, GpuFamily,
    RootSignature, RootSignatureDesc,
};

#[derive(Debug, Clone, Copy, Default)]
pub enum RootSelection<'a> {
    /// Honor an embedded signature. With no embedded signature, retain the
    /// diagnostic covering layout for MSC. Native requests need the actual
    /// pipeline signature unless the shader needs no resources.
    #[default]
    Auto,
    /// A serialized DXBC signature or bare RTS0 payload, supplied by the caller.
    Exact(&'a [u8]),
    /// Explicit diagnostic two-table layout, inferred from resource metadata.
    Covering,
    /// Explicitly omit the global root, including any embedded signature.
    Linear,
}

#[derive(Debug, Clone)]
pub struct DirectDetails {
    pub policy: CompilerPolicy,
    pub backend: Option<BackendKind>,
    pub namespace: Option<String>,
    pub min_gpu_family: Option<GpuFamily>,
    pub root_origin: &'static str,
    pub root: Option<RootSignatureDesc>,
    pub overrides_embedded: bool,
    /// Additional source facts recovered by the importer. Use
    /// OfflineShader::native_bindings to include stored cache contracts.
    pub(super) bindings: Option<NativeBindings>,
    pub fallback: Option<String>,
}

fn exact_root(bytes: &[u8]) -> Result<RootSignatureDesc, Error> {
    let bytes = if Container::is_container(bytes) {
        let c = Container::parse(bytes)?;
        crate::formats::embedded_root(&c)?
            .ok_or_else(|| invalid("no embedded root in the supplied DXBC signature"))?
    } else {
        bytes
    };
    let desc = RootSignatureDesc::from_blob(bytes)?;
    if desc.flags & crate::root_signature::flags::LOCAL_ROOT_SIGNATURE != 0 {
        return Err(invalid(
            "a local signature cannot be used as the global root",
        ));
    }
    Ok(desc)
}

fn resolve_root(
    bytes: &[u8],
    c: &Container<'_>,
    embedded: Option<&[u8]>,
    selection: RootSelection<'_>,
    policy: CompilerPolicy,
    read_only: bool,
) -> Result<(&'static str, Option<RootSignatureDesc>), Error> {
    match (selection, embedded) {
        (RootSelection::Exact(blob), _) => return Ok(("explicit", Some(exact_root(blob)?))),
        (RootSelection::Linear, _) => return Ok(("linear", None)),
        (RootSelection::Auto, Some(blob)) => return Ok(("embedded", Some(exact_root(blob)?))),
        (RootSelection::Auto, None) if policy != CompilerPolicy::Msc => {
            return Ok((
                if c.is_sm4_bytecode() {
                    "linear"
                } else {
                    "none"
                },
                None,
            ))
        }
        (RootSelection::Auto | RootSelection::Covering, _) => {}
    }
    // covering_dxil invokes DXILConv for FXC input. Never consult it when a
    // native compiler or cache-only lookup must consume the original bytes.
    if c.is_sm4_bytecode() && (read_only || policy != CompilerPolicy::Msc) {
        return Err(Error::Unsupported(
            "deriving a covering root for SM4/5 needs DXILConv. Supply --root-signature or select --linear explicitly".into(),
        ));
    }
    // Propagate a failed DXILConv call. Its absence must not choose a
    // different layout or discard the converter diagnostic.
    let converted;
    let metadata = if c.is_sm4_bytecode() {
        converted = crate::dxilconv::convert_signed(bytes)?;
        converted.as_slice()
    } else {
        bytes
    };
    match RootSignatureDesc::covering_dxil(metadata) {
        Some(desc) => Ok(("covering", Some(desc))),
        None if matches!(selection, RootSelection::Covering) || c.is_sm4_bytecode() => Err(
            invalid("cannot derive a covering root. Supply --root-signature"),
        ),
        None => Ok(("linear", None)),
    }
}

// MSC can infer a second, local signature for uncovered DXR library resources.
// A single-file export has no hit-group state to describe that extra layout.
fn check_library_root(c: &Container<'_>, desc: &RootSignatureDesc) -> Result<(), Error> {
    if desc.parameters.is_empty() && desc.static_samplers.is_empty() {
        return Ok(());
    }
    for r in c.resource_bindings().unwrap_or_default() {
        if let Some(class) = crate::DescriptorRangeType::from_raw(r.range_type) {
            if !crate::compiler::root_sig_covers(desc, class, r.space, r.lower_bound) {
                return Err(Error::Unsupported(format!(
                    "library {class:?} register {} in space {} is outside the selected global root. Use the ray pipeline for local signatures",
                    r.lower_bound, r.space
                )));
            }
        }
    }
    Ok(())
}

fn wrap_program(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    if ProgramInfo::parse(bytes).is_none() {
        return Err(Error::Unsupported(
            "headerless bitcode has no DXIL program header. Supply the original DXBC container"
                .into(),
        ));
    }
    let words = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if words * 4 != bytes.len()
        || !crate::bitcode::dxil_part_bitcode(bytes).is_some_and(|bc| bc.starts_with(b"BC\xc0\xde"))
    {
        return Err(invalid("bad bare DXIL program length or bitcode"));
    }
    Ok(build_container(&[(FOURCC_DXIL, bytes)]))
}

pub(super) fn process(
    format: Format,
    original: &[u8],
    opts: &OfflineOptions<'_>,
    supplied: Option<&ShaderPipeline>,
    target: Option<MetalTarget>,
) -> Result<OfflineShader, Error> {
    let wrapped;
    let bytes = if format == Format::DxilRawBitcode {
        wrapped = wrap_program(original)?;
        &wrapped[..]
    } else {
        original
    };
    let c = Container::parse(bytes)?;
    if c.parts
        .iter()
        .filter(|p| matches!(p.fourcc, FOURCC_DXIL | FOURCC_SHDR | FOURCC_SHEX))
        .count()
        != 1
    {
        return Err(invalid("expected exactly one DXIL, SHDR or SHEX program"));
    }
    let program = c
        .program()
        .ok_or_else(|| invalid("invalid Direct3D program header"))?;
    let requested = opts.shader.entry_point.as_deref();
    let recorded = if program.kind == ProgramKind::Library {
        Some(
            requested
                .ok_or_else(|| invalid("DXIL libraries require --entry EXPORT"))?
                .to_owned(),
        )
    } else {
        c.entry_point()
            .or_else(|| c.is_sm4_bytecode().then(|| "main".into()))
    };
    if let (Some(want), Some(name)) = (requested, recorded.as_deref()) {
        if want != name {
            return Err(invalid(format!(
                "requested entry {want:?}, module defines {name:?}"
            )));
        }
    }
    // Keep MSC's historical default for a nameless request without reporting
    // a guessed function as the original export.
    let entry = requested.or(recorded.as_deref()).unwrap_or("main");

    let config = CacheConfig::from_env();
    let mut read_only = cache_only(supplied);
    // Hold an opening error until we have validated the input and, for a
    // strict native request, can give the original importer diagnostic.
    let opened = if opts.msl_only || supplied.is_some() {
        None
    } else if read_only {
        Some(ShaderPipeline::with_backend(config, BackendKind::CacheOnly))
    } else {
        Some(ShaderPipeline::new(config))
    };
    let pipe = supplied.or_else(|| opened.as_ref()?.as_ref().ok());
    read_only |= pipe.is_some_and(|p| p.backend() == BackendKind::CacheOnly);
    let policy = match pipe {
        Some(p) => p.policy(),
        None if opts.msl_only && std::env::var_os("PORT_SHADER_COMPILER").is_none() => {
            CompilerPolicy::Native
        }
        None => CompilerPolicy::from_env()?,
    };
    if opts.msl_only && policy != CompilerPolicy::Native {
        return Err(invalid(
            "Direct3D MSL-only translation requires --compiler native. MSC does not emit MSL",
        ));
    }

    let target = match target {
        None if policy != CompilerPolicy::Msc && !read_only => Some(native::native_target()?),
        other => other,
    };
    let mut options = CompileOptions::default();
    if let Some(t) = target {
        if policy != CompilerPolicy::Native && t.platform != ApplePlatform::MacOS {
            return Err(Error::Unsupported(
                "MSC and mixed policies require a macOS target".into(),
            ));
        }
        if policy != CompilerPolicy::Msc
            && !opts.msl_only
            && !read_only
            && t != native::native_target()?
        {
            return Err(invalid(
                "native pipeline target differs from PORT_SHADER_TARGET",
            ));
        }
        if t.platform == ApplePlatform::MacOS {
            options.min_macos = Some(format!("{}.{}.0", t.min_os.0, t.min_os.1));
        }
    }

    let embedded = crate::formats::embedded_root(&c)?;
    let (origin, desc) = resolve_root(bytes, &c, embedded, opts.root, policy, read_only)?;
    if program.kind == ProgramKind::Library && policy != CompilerPolicy::Native {
        let functions = c.library_functions();
        if functions
            .iter()
            .filter(|f| f.name == entry || f.unmangled_name == entry)
            .count()
            != 1
        {
            return Err(invalid(format!(
                "expected exactly one RDAT export matching {entry:?}. Use shader-inspect to list library entries"
            )));
        }
        if let Some(root) = &desc {
            check_library_root(&c, root)?;
        }
    }
    let root = desc.clone().map(RootSignature::new_deferred);
    let mut req = CompileRequest::new(bytes, root.as_deref(), &options);
    // Keep the original offline MSC key on a cold build. On a cache-only read
    // the runtime checks both its implicit single-stage key and this historical
    // spelling. Native namespaces already canonicalize the two spellings.
    if program.kind == ProgramKind::Library
        || !read_only
        || (recorded.is_none() && requested.is_some())
    {
        req.entry_point = Some(entry);
    }
    req.expected_stage = opts.shader.stage;
    if let Some(Err(e)) = &opened {
        if policy == CompilerPolicy::Native && !read_only {
            translate_native(&req)?;
        }
        return Err(e.clone());
    }
    let pipe = pipe.filter(|_| !opts.msl_only);
    let mut details = DirectDetails {
        policy,
        backend: pipe.map(ShaderPipeline::backend),
        namespace: pipe.map(|p| p.converter_fingerprint().to_owned()),
        min_gpu_family: Some(options.min_gpu_family),
        root_origin: origin,
        root: desc,
        overrides_embedded: embedded.is_some() && origin != "embedded",
        bindings: None,
        fallback: None,
    };
    let mut source_entry = recorded.clone();
    let mut msl = None;
    let (action, product) = if let Some(p) = pipe {
        let lib = if read_only {
            cache::run_cache_only(|| p.compile(&req))?
        } else {
            p.compile(&req)?
        };
        if lib.producer.is_native() && !read_only {
            // The library comes from the real pipeline, including helper and
            // disk hits. Recover inspectable source from the identical request.
            let t = translate_native(&req)?;
            if t.producer != lib.producer
                || t.reflection != lib.reflection
                || lib
                    .native_bindings
                    .as_ref()
                    .is_some_and(|b| *b != t.bindings)
            {
                return Err(invalid(
                    "native translation disagrees with the pipeline artifact",
                ));
            }
            source_entry = Some(t.source_entry);
            details.bindings = Some(t.bindings);
            msl = Some(t.msl);
        } else if policy == CompilerPolicy::PreferNative && lib.producer == ShaderProducer::Msc {
            details.fallback = Some(if read_only {
                "MSC selected. The original decline is not recorded in the cache".into()
            } else {
                match translate_native(&req) {
                    Err(e) => format!("MSC selected. Current native diagnostic: {e}"),
                    Ok(_) => {
                        "MSC selected by pipeline policy despite standalone native support".into()
                    }
                }
            });
        }
        let action = pipeline_action(p, supplied.is_some(), read_only);
        (action, ShaderProduct::Library((*lib).clone()))
    } else {
        let t = translate_native(&req)?;
        source_entry = Some(t.source_entry);
        details.bindings = Some(t.bindings);
        msl = Some(t.msl);
        (
            OfflineAction::Translate,
            ShaderProduct::Source {
                producer: t.producer,
                reflection: t.reflection,
            },
        )
    };
    Ok(OfflineShader {
        source_format: format,
        source_entry,
        action,
        product,
        msl_source: msl,
        direct: Some(details),
        toolchain: None,
        requested_target: target,
    })
}
