//! Check standalone captures using the same request keys as replay. This runs
//! during activation, before there is a global pipeline or access to any tools.

use super::{invalid, Bundle, Platform};
use crate::{
    cache::provenance::Header,
    hash::hash128,
    manifest::{self, Manifest, ManifestKind},
    native_sm13,
    pso_manifest::{read_regular_file_nofollow, OpenGlRecipe},
    spirv_metal::opengl,
    CompileRequest, CompiledShader, CompilerPolicy, RootSignature, RootSignatureDesc,
    ShaderProducer, ShaderStage,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

enum Expected {
    Direct3D(Header),
    Portable(ShaderProducer),
}

#[derive(Default)]
pub(super) struct Requests {
    // Raw file hashes, including the serialized root signatures. Their canonical
    // request hashes need not equal the digest of the stored bytes.
    files: HashMap<PathBuf, u128>,
    // Canonical implicit/explicit entry names may share a library. Each
    // request's expected stage still matters even though it is outside the key.
    required: BTreeMap<u128, Vec<(Expected, Option<ShaderStage>)>>,
}

impl Requests {
    pub fn load(
        bundle: &Bundle,
        legacy: &mut HashSet<u128>,
        mut keys: Option<&mut super::StandaloneKeys>,
    ) -> io::Result<Self> {
        let mut out = Self::default();
        let Some(dir) = bundle.standalone_manifest() else {
            return Ok(out);
        };
        let (mut capture, records_hash) =
            Manifest::load_strict_with_hash(&dir).map_err(io::Error::other)?;
        if capture.entries.len() != bundle.requests {
            return Err(invalid(
                "standalone shader manifest count disagrees with inventory",
            ));
        }
        out.files.insert(dir.join(manifest::RECORDS), records_hash);
        let mut seen = HashSet::new();
        let mut roots = HashMap::new();
        // Many requests share large programs with different roots. Bound the
        // byte buffer to one original when reconstructing the request keys.
        capture.entries.sort_unstable_by_key(|e| e.dxil_hash);
        let mut previous = PathBuf::new();
        let mut bytes = Vec::new();
        let mut direct = None;
        for e in &capture.entries {
            if !seen.insert(e.key) {
                return Err(invalid(format!(
                    "duplicate standalone request {:032x}",
                    e.key
                )));
            }
            let input = dir.join(e.input_path());
            if previous != input {
                bytes = capture.input(e).map_err(io::Error::other)?;
                out.files.insert(input.clone(), e.dxil_hash);
                previous = input;
                direct = None;
            }
            let ns = &bundle.namespace;
            let stage = || {
                e.expected_stage
                    .ok_or_else(|| invalid("missing portable stage"))
            };
            let (key, expected) = match e.kind {
                ManifestKind::Direct3D => {
                    if e.options.min_gpu_family as u32 != bundle.gpu_family {
                        return Err(invalid(format!(
                            "standalone shader {:032x} targets a different GPU family",
                            e.key
                        )));
                    }
                    let mut root = |h| -> io::Result<Arc<RootSignature>> {
                        if let Some(rs) = roots.get(&h) {
                            return Ok(Arc::clone(rs));
                        }
                        let blob = capture.root_signature_blob(h).map_err(io::Error::other)?;
                        let desc = RootSignatureDesc::from_blob(&blob).map_err(io::Error::other)?;
                        let rs = RootSignature::new_deferred(desc);
                        roots.insert(h, Arc::clone(&rs));
                        out.files.insert(manifest::rs_path(&dir, h), hash128(&blob));
                        Ok(rs)
                    };
                    let global = e.root_signature.map(&mut root).transpose()?;
                    let local = e.local_root_signature.map(root).transpose()?;
                    let request = CompileRequest {
                        dxil: &bytes,
                        entry_point: e.entry_point.as_deref(),
                        expected_stage: e.expected_stage,
                        root_signature: global.as_deref(),
                        local_root_signature: local.as_deref(),
                        options: &e.options,
                    };
                    if !matches!(bundle.gpu_family, 1007..=1009) || request.manifest_key_version(e.key).is_none() {
                        return Err(invalid(format!("invalid recorded shader key {:032x}", e.key)));
                    }
                    let (header, lower) = *direct.get_or_insert_with(|| {
                        // The mixed policy can contain opaque MSC inputs. Only the
                        // native provenance path requires a supported header.
                        let header = Header::parse(&bytes).unwrap_or(Header::Unsupported);
                        if matches!(header, Header::Dxbc(_)) {
                            legacy.insert(e.dxil_hash);
                        }
                        // Manifest::input has already computed and checked this hash.
                        let lower =
                            crate::bitcode::needs_fp64_lowering_for_hash(e.dxil_hash, &bytes);
                        (header, lower)
                    });
                    (
                        request.cache_key_with_dxil_hash(e.dxil_hash, lower, ns),
                        Expected::Direct3D(header),
                    )
                }
                ManifestKind::Sm13 { optimize } => (
                    native_sm13::artifact_key(ns, &bytes, stage()?, optimize),
                    Expected::Portable(ShaderProducer::NativeSm13),
                ),
                ManifestKind::OpenGl { optimize } => (
                    opengl::request_key(ns, e.dxil_hash, stage()?, optimize),
                    Expected::Portable(ShaderProducer::Naga),
                ),
                ManifestKind::Vulkan {
                    ref entry,
                    ref specialization,
                    optimize,
                    flip_y,
                    point_size,
                } => {
                    let opts = crate::spirv_metal::vulkan::StageOptions {
                        entry: entry.clone(),
                        specialization: specialization.clone(),
                        optimize,
                        flip_y,
                        point_size,
                    };
                    (
                        crate::spirv_metal::vulkan::request_key(ns, e.dxil_hash, stage()?, &opts),
                        Expected::Portable(ShaderProducer::Naga),
                    )
                }
            };
            if let Some(map) = keys.as_deref_mut() {
                map.requests.insert(
                    e.key,
                    super::RequestKey {
                        input_hash: e.dxil_hash,
                        expected_stage: e.expected_stage,
                        library_key: key,
                    },
                );
            }
            out.required
                .entry(key)
                .or_default()
                .push((expected, e.expected_stage));
        }
        Ok(out)
    }

    /// The inventory pass reads each file again. Reject a replacement between
    /// the request parse and the seal check, even if it has the same length.
    pub fn check_file(&mut self, file: &Path, hash: u128) -> io::Result<bool> {
        match self.files.remove(file) {
            Some(expected) if hash != expected => Err(invalid(format!(
                "standalone input changed during verification: {}",
                file.display()
            ))),
            Some(_) => Ok(true),
            None => Ok(false),
        }
    }

    pub fn check(&mut self, shader: &CompiledShader, linked: bool) -> io::Result<()> {
        let requests = self.required.remove(&shader.key).unwrap_or_default();
        if !linked
            && requests.is_empty()
            && matches!(
                shader.producer,
                ShaderProducer::NativeSm13 | ShaderProducer::Naga
            )
        {
            return Err(invalid(format!(
                "unrecorded portable stage {:032x}",
                shader.key
            )));
        }
        for (expected, stage) in requests {
            match expected {
                Expected::Direct3D(input) => {
                    input.check(shader).map_err(io::Error::other)?;
                }
                Expected::Portable(p) if shader.producer != p => {
                    return Err(invalid(format!(
                        "standalone shader {:032x} requires {}",
                        shader.key,
                        p.as_str()
                    )));
                }
                Expected::Portable(_) => {}
            }
            if stage.is_some_and(|s| s != shader.stage) {
                return Err(invalid(format!(
                    "standalone shader {:032x} disagrees with requested stage",
                    shader.key
                )));
            }
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        if let Some(key) = self.required.keys().next() {
            return Err(invalid(format!(
                "missing standalone shader {key:032x}.aw2s in exact namespace"
            )));
        }
        if !self.files.is_empty() {
            return Err(invalid("missing standalone manifest input"));
        }
        Ok(())
    }
}

/// Like Sm13Recipe::read, resolve only this package's libraries. The shared
/// linker checks the typed metadata against each original hash and the ABI.
pub(super) fn check_gl_link(bundle: &Bundle, state: &OpenGlRecipe) -> io::Result<Vec<u128>> {
    let mut shaders = Vec::new();
    for entry in state.entries() {
        let ManifestKind::OpenGl { optimize } = entry.kind else {
            return Err(invalid("invalid OpenGL recipe stage"));
        };
        let stage = entry
            .expected_stage
            .ok_or_else(|| invalid("missing OpenGL stage"))?;
        let key = opengl::request_key(&bundle.namespace, entry.dxil_hash, stage, optimize);
        let file = native_sm13::artifact_path(&bundle.namespace, key);
        let data = read_regular_file_nofollow(&bundle.root, &file)
            .map_err(|e| invalid(format!("{}: {e}", file.display())))?;
        shaders.push(crate::cache::decode_entry(&data, key).map_err(io::Error::other)?);
    }
    state
        .validate_prepared(&shaders.iter().collect::<Vec<_>>())
        .map_err(invalid)?;
    Ok(shaders.iter().map(|s| s.key).collect())
}

pub(super) fn check_vulkan_link(
    bundle: &Bundle,
    state: &crate::pso_manifest::VulkanRecipe,
) -> io::Result<Vec<u128>> {
    let mut expected_keys = state.artifact_keys(&bundle.namespace).map_err(invalid)?;
    let read = |key| {
        let file = native_sm13::artifact_path(&bundle.namespace, key);
        let data = read_regular_file_nofollow(&bundle.root, &file)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", file.display())))?;
        crate::cache::decode_entry(&data, key).map_err(io::Error::other)
    };
    let shaders = expected_keys
        .iter()
        .map(|&key| read(key).map_err(|e| invalid(e.to_string())))
        .collect::<io::Result<Vec<_>>>()?;
    state
        .validate_prepared(&shaders.iter().collect::<Vec<_>>())
        .map_err(invalid)?;
    // Statistics programs are optional (`PORT_VULKAN_SEALED_STATS`), but never unchecked.
    for s in state.statistics() {
        let key = s.artifact_key(&bundle.namespace);
        match read(key) {
            Ok(shader) => {
                s.validate(&shader).map_err(invalid)?;
                expected_keys.push(key);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(invalid(e.to_string())),
        }
    }
    Ok(expected_keys)
}

/// Direct3D policy alone cannot admit Naga. Only a validated OpenGL artifact
/// with the exact build namespace and deployment can enter a v2 package.
pub(super) fn check_producer(
    policy: CompilerPolicy,
    namespace: &str,
    platform: Platform,
    minimum: [u16; 3],
    shader: &CompiledShader,
) -> io::Result<()> {
    let (built, target) = match shader.producer {
        ShaderProducer::Naga if policy != CompilerPolicy::Msc => {
            match &shader.native_bindings {
                Some(crate::native::NativeBindings::OpenGl(_)) => {
                    let meta = opengl::validate_artifact(shader).map_err(io::Error::other)?;
                    let b = meta
                        .build
                        .as_ref()
                        .ok_or_else(|| invalid("missing OpenGL build"))?;
                    (
                        &b.namespace,
                        crate::native::parse_target(&b.target).map_err(io::Error::other)?,
                    )
                }
                Some(crate::native::NativeBindings::Vulkan(_)) => {
                    let meta = crate::spirv_metal::vulkan::validate_artifact(shader)
                        .map_err(io::Error::other)?;
                    let b = meta
                        .build
                        .as_ref()
                        .ok_or_else(|| invalid("missing Vulkan build"))?;
                    (
                        &b.namespace,
                        crate::native::parse_target(&b.target).map_err(io::Error::other)?,
                    )
                }
                Some(crate::native::NativeBindings::VulkanProgram(_)) => {
                    let meta = crate::spirv_metal::vulkan::validate_program_artifact(shader)
                        .map_err(io::Error::other)?;
                    let b = meta
                        .build
                        .as_ref()
                        .ok_or_else(|| invalid("missing Vulkan program build"))?;
                    (
                        &b.namespace,
                        crate::native::parse_target(&b.target).map_err(io::Error::other)?,
                    )
                }
                _ => return Err(invalid("Naga artifact lacks OpenGL or Vulkan metadata")),
            }
        }
        p if !policy.accepts(p) => {
            return Err(invalid(format!(
                "producer {} is incompatible with {}. Rebuild this shader bundle",
                p.as_str(),
                policy.as_str()
            )))
        }
        ShaderProducer::NativeSm13 => {
            // The wire decoder also checks the key, reflection and library digest.
            let b = shader.sm13_build().map_err(io::Error::other)?;
            (&b.namespace, b.target)
        }
        _ => return Ok(()),
    };
    if built != namespace
        || target.platform != platform
        || target.min_os != (minimum[0], minimum[1])
    {
        return Err(invalid(format!(
            "{} build disagrees with package namespace or deployment",
            shader.producer.as_str()
        )));
    }
    Ok(())
}
