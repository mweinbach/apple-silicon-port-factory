//! The runtime and the offline replayer build the same Metal descriptor from
//! the same checked recipe. Live source libraries cannot satisfy an archive
//! lookup for a linked portable library, even with identical D3D tokens.

use super::{gpu, pipeline, Object, Result, Shader};
use dxil_metal::{
    hash::{hash128, KeyHasher},
    native_sm13 as sm, precompiled,
    pso_cache::PipelineCache,
    pso_manifest::{sm13::StageRequest, PortablePsoManifest, PsoRecipe, Sm13Recipe},
    spirv_metal::{ApplePlatform, MetalTarget},
    CacheConfig, CompiledShader, ShaderPipeline, ShaderStage,
};
use metal_core::recipes::{self, Sm13Hooks, RECORDS_FILE};
use objc2_foundation::{NSProcessInfo, NSString};
use objc2_metal::*;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, Weak},
};

pub(super) enum Origin {
    Live(Box<[u8]>),
    Portable {
        profile: u128,
        sealed: bool,
        pairs: OnceLock<Result<Arc<Pairs>>>,
    },
}

fn check_target(target: MetalTarget) -> Result<()> {
    if cfg!(target_abi = "macabi") {
        return Err("SM1–3 has no Mac Catalyst deployment profile".into());
    }
    let platform = if cfg!(all(target_os = "ios", target_abi = "sim")) {
        ApplePlatform::IosSimulator
    } else if cfg!(target_os = "ios") {
        ApplePlatform::Ios
    } else {
        ApplePlatform::MacOS
    };
    let os = NSProcessInfo::processInfo().operatingSystemVersion();
    let (major, minor) = target.min_os;
    if target.platform != platform
        || (major as isize, minor as isize) > (os.majorVersion, os.minorVersion)
    {
        return Err(format!(
            "SM1–3 deployment {:?} {major}.{minor} cannot run on {platform:?} {}.{}",
            target.platform, os.majorVersion, os.minorVersion
        ));
    }
    Ok(())
}

/// The iOS packager replays standalone requests twice on a Mac, including
/// its cache-only readback. Verify the requested deployment without asking
/// that Mac to open foreign AIR. Draws and recipe replay always use the GPU.
pub(crate) fn replay_stage(shader: &CompiledShader) -> Result<()> {
    #[cfg(target_os = "macos")]
    if precompiled::active().is_none()
        && std::env::var("PORT_PRECOMPILED_IOS_STAGE_REPLAY").as_deref() == Ok("1")
    {
        let target = dxil_metal::native::native_target().map_err(|e| e.to_string())?;
        let actual = shader.sm13_build().map_err(|e| e.to_string())?.target;
        if target.platform == ApplePlatform::MacOS || actual != target {
            return Err(format!(
                "SM1–3 iOS export needs the exact mobile deployment, requested {target:?}, got {actual:?}"
            ));
        }
        return shader.validate_sm13().map_err(|e| e.to_string());
    }
    Shader::from_artifact(shader).map(drop)
}

fn identity(s: &CompiledShader) -> Result<(&sm::StageMetadata, &sm::Build, u128)> {
    let meta = s.sm13_metadata().map_err(|e| e.to_string())?;
    let build = s.sm13_build().map_err(|e| e.to_string())?;
    check_target(build.target)?;
    let key = KeyHasher::new("port-factory/sm13-library/v1")
        .u128(s.key)
        .u128(meta.stage_key)
        .u128(build.library_hash)
        .finish();
    Ok((meta, build, key))
}

impl Shader {
    pub(crate) fn from_artifact(s: &CompiledShader) -> Result<Self> {
        let (meta, build, key) = identity(s)?;
        let dev = &gpu()?.dev;
        // Also support descriptor export for destination archive tools. Reopen
        // the checked bytes here so a process-wide library under a request key
        // cannot hide a replaced or malformed artifact in strict verification.
        let library = pipeline::exact_library_on(dev, s, "SM1–3")?;
        let function = library
            .newFunctionWithName(&NSString::from_str(&s.function_name))
            .ok_or_else(|| format!("missing SM1–3 entry {}", s.function_name))?;
        if !matches!(
            (s.stage, function.functionType()),
            (ShaderStage::Vertex, MTLFunctionType::Vertex)
                | (ShaderStage::Fragment, MTLFunctionType::Fragment)
        ) {
            return Err(format!("wrong Metal function type for {}", s.function_name));
        }
        Ok(Self {
            translation: meta.translation.clone(),
            library,
            key,
            request: StageRequest {
                hash: meta.original_hash,
                optimize: meta.optimize,
            },
            origin: Origin::Portable {
                profile: build.profile_key(),
                sealed: precompiled::active().is_some(),
                pairs: OnceLock::new(),
            },
        })
    }
}

fn raw_recipe_dirs() -> Vec<PathBuf> {
    let mut dirs = recipes::discover_warm_launch_pso_dirs();
    // Turning off a recording destination must still allow a read-only pack
    // with its own recipes and a separate writable device archive directory.
    if let Some(root) = CacheConfig::from_env().disk_dir {
        let dir = root.join(precompiled::RECIPES);
        if dir.join(RECORDS_FILE).is_file() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for dir in recipes::discover_fallback_dirs() {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub(super) struct Pairs {
    dirs: Vec<PathBuf>,
    sealed: bool,
    keys: HashSet<u128>,
}

fn recorded_pairs() -> Result<Arc<Pairs>> {
    // Activation fixes a single verified package. A writable or fallback
    // directory must never add another pair to it.
    let (dirs, sealed) = match precompiled::active() {
        Some(bundle) => (vec![bundle.root.join(precompiled::RECIPES)], true),
        None => (raw_recipe_dirs(), false),
    };
    // Share one checked index across vertex handles, without pinning a raw
    // capture after those handles have gone away.
    static CURRENT: Mutex<Weak<Pairs>> = Mutex::new(Weak::new());
    let mut current = CURRENT.lock().unwrap();
    if let Some(index) = current
        .upgrade()
        .filter(|index| index.sealed == sealed && index.dirs == dirs)
    {
        return Ok(index);
    }
    let mut keys = HashSet::new();
    for dir in &dirs {
        let m = PortablePsoManifest::load(dir)?;
        if !m.clean_tail {
            return Err(format!(
                "torn or corrupt SM1–3 recipe manifest {}",
                dir.display()
            ));
        }
        let mut blobs = HashSet::new();
        for entry in &m.entries {
            if let PsoRecipe::Sm13 { state } = &entry.recipe {
                for hash in [state.vs.hash, state.ps.hash] {
                    if blobs.insert(hash) {
                        m.read_blob(hash)?;
                    }
                }
                keys.insert(entry.key);
            }
        }
    }
    let index = Arc::new(Pairs { dirs, sealed, keys });
    *current = Arc::downgrade(&index);
    Ok(index)
}

fn require_pair(pairs: &OnceLock<Result<Arc<Pairs>>>, key: u128) -> Result<()> {
    let index = pairs
        .get_or_init(recorded_pairs)
        .as_ref()
        .map_err(Clone::clone)?;
    if !index.keys.contains(&key) {
        return Err(format!("missing exact SM1–3 pair/layout {key:032x} in records.p2m (cache-only or archive-only)"));
    }
    Ok(())
}

fn vertex_format(format: u8) -> Result<MTLVertexFormat> {
    use MTLVertexFormat as V;
    Ok(match format {
        0 => V::Float,
        1 => V::Float2,
        2 => V::Float3,
        3 => V::Float4,
        4 => V::UChar4Normalized_BGRA,
        5 => V::UChar4,
        6 => V::Short2,
        7 => V::Short4,
        8 => V::UChar4Normalized,
        9 => V::Short2Normalized,
        10 => V::Short4Normalized,
        11 => V::UShort2Normalized,
        12 => V::UShort4Normalized,
        15 => V::Half2,
        16 => V::Half4,
        f => return Err(format!("unsupported vertex declaration type {f}")),
    })
}

fn d3d_blend_factor(b: u32) -> Option<MTLBlendFactor> {
    use MTLBlendFactor as F;
    Some(match b {
        1 => F::Zero,
        2 => F::One,
        3 => F::SourceColor,
        4 => F::OneMinusSourceColor,
        5 => F::SourceAlpha,
        6 => F::OneMinusSourceAlpha,
        7 => F::DestinationAlpha,
        8 => F::OneMinusDestinationAlpha,
        9 => F::DestinationColor,
        10 => F::OneMinusDestinationColor,
        11 => F::SourceAlphaSaturated,
        _ => return None,
    })
}

fn d3d_blend_op(op: u32) -> Option<MTLBlendOperation> {
    (1..=5)
        .contains(&op)
        .then(|| MTLBlendOperation(op as usize - 1))
}

fn d3d_write_mask(m: u8) -> MTLColorWriteMask {
    let mut out = MTLColorWriteMask::None;
    for (bit, mtl) in [
        (1, MTLColorWriteMask::Red),
        (2, MTLColorWriteMask::Green),
        (4, MTLColorWriteMask::Blue),
        (8, MTLColorWriteMask::Alpha),
    ] {
        if m & bit != 0 {
            out |= mtl;
        }
    }
    out
}

fn apply_blend_state(
    ca: &MTL4RenderPipelineColorAttachmentDescriptor,
    recipe: &Sm13Recipe,
) -> Result<()> {
    ca.setWriteMask(d3d_write_mask(recipe.effective_mask()?));
    if let Some(b) = recipe.blend {
        let channel = |[src, dst, op]: [u32; 3]| {
            Ok::<_, String>((
                d3d_blend_factor(src)
                    .ok_or_else(|| format!("unsupported source blend {src}"))?,
                d3d_blend_factor(dst)
                    .ok_or_else(|| format!("unsupported destination blend {dst}"))?,
                d3d_blend_op(op).ok_or_else(|| format!("unsupported blend operation {op}"))?,
            ))
        };
        let (src_rgb, dst_rgb, op_rgb) = channel(b.rgb)?;
        let (src_alpha, dst_alpha, op_alpha) = channel(b.alpha)?;
        ca.setBlendingState(MTL4BlendState::Enabled);
        ca.setSourceRGBBlendFactor(src_rgb);
        ca.setDestinationRGBBlendFactor(dst_rgb);
        ca.setRgbBlendOperation(op_rgb);
        ca.setSourceAlphaBlendFactor(src_alpha);
        ca.setDestinationAlphaBlendFactor(dst_alpha);
        ca.setAlphaBlendOperation(op_alpha);
    } else {
        ca.setBlendingState(MTL4BlendState::Disabled);
        ca.setSourceRGBBlendFactor(MTLBlendFactor::One);
        ca.setDestinationRGBBlendFactor(MTLBlendFactor::Zero);
        ca.setRgbBlendOperation(MTLBlendOperation::Add);
        ca.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        ca.setDestinationAlphaBlendFactor(MTLBlendFactor::Zero);
        ca.setAlphaBlendOperation(MTLBlendOperation::Add);
    }
    Ok(())
}

fn render_key(recipe: u128, vs: u128, ps: u128) -> u128 {
    KeyHasher::new("port-factory/sm13-render/v1")
        .u128(recipe)
        .u128(vs)
        .u128(ps)
        .finish()
}

fn create(
    cache: &PipelineCache,
    recipe: &Sm13Recipe,
    key: u128,
    vs: &Shader,
    ps: &Shader,
) -> Result<Object<dyn MTLRenderPipelineState>> {
    recipe.validate(vs.translation(), ps.translation())?;
    let layout = MTLVertexDescriptor::new();
    for a in &recipe.attributes {
        let binding = sm::FIRST_VERTEX_BUFFER + a.stream as usize;
        // Validation bounds the D3D attribute and stream numbers to 0..16.
        unsafe {
            let attr = layout
                .attributes()
                .objectAtIndexedSubscript(a.register as usize);
            attr.setFormat(vertex_format(a.format)?);
            attr.setBufferIndex(binding);
            attr.setOffset(a.offset as usize);
            layout
                .layouts()
                .objectAtIndexedSubscript(binding)
                .setStride(a.stride as usize);
        }
    }
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&pipeline::function_descriptor(
        &vs.library,
        vs.translation.entry_point,
    )));
    desc.setFragmentFunctionDescriptor(Some(&pipeline::function_descriptor(
        &ps.library,
        ps.translation.entry_point,
    )));
    desc.setVertexDescriptor(Some(&layout));
    let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    ca.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    apply_blend_state(&ca, recipe)?;
    unsafe { desc.setRasterSampleCount(1) };
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
    desc.setAlphaToOneState(MTL4AlphaToOneState::Disabled);
    unsafe { desc.setMaxVertexAmplificationCount(1) };
    pipeline::apply_immutable_pipeline_options(&desc);
    cache
        .render_pipeline(Some(render_key(key, vs.key, ps.key)), &desc)
        .map_err(|e| format!("SM1–3 pipeline: {e}"))
}

pub(super) fn draw_pipeline(
    vs: &Shader,
    ps: &Shader,
    recipe: Sm13Recipe,
) -> Result<Object<dyn MTLRenderPipelineState>> {
    let state = &recipe;
    let payload = state.payload();
    let key = hash128(&payload);
    match (&vs.origin, &ps.origin) {
        (Origin::Live(v), Origin::Live(p)) => {
            if ShaderPipeline::sm13_requires_cache() {
                return Err(
                    "live SM1–3 handles cannot be drawn in cache-only or archive-only mode".into(),
                );
            }
            let pipeline = create(pipeline::pso_cache()?, state, key, vs, ps)?;
            if let Some(writer) = recipes::global_writer() {
                if let Err(e) =
                    writer.record_sm13(key, &payload, [(state.vs.hash, v), (state.ps.hash, p)])
                {
                    log::warn!(target: "d3d", "SM1–3 pair capture failed: {e}");
                }
            }
            Ok(pipeline)
        }
        (
            Origin::Portable {
                profile,
                sealed,
                pairs,
            },
            Origin::Portable {
                profile: p,
                sealed: s,
                ..
            },
        ) if profile == p && sealed == s && *sealed == precompiled::active().is_some() => {
            if let Err(missing) = require_pair(pairs, key) {
                // An invalid link can never be captured. Give the guest the
                // same diagnostic as a live draw before suggesting a rebuild.
                state.validate(vs.translation(), ps.translation())?;
                return Err(missing);
            }
            create(pipeline::pso_cache()?, state, key, vs, ps)
        }
        _ => Err("incompatible SM1–3 stage origins or deployment targets".into()),
    }
}

/// Link two prepared native libraries through the real draw descriptor and
/// return the device key. This offline check does not establish that a package
/// contains these artifacts. Sealed replay still loads every dependency.
pub fn link_prepared(
    cache: &PipelineCache,
    state: &Sm13Recipe,
    vs: &CompiledShader,
    ps: &CompiledShader,
) -> Result<u128> {
    register_pso_hooks();
    // The offline linker also accepts caller-owned values that did not pass
    // through the cache decoder. Check the same evidence before using them.
    vs.validate_sm13().map_err(|e| e.to_string())?;
    ps.validate_sm13().map_err(|e| e.to_string())?;
    let (_, v, _) = identity(vs)?;
    let (_, p, _) = identity(ps)?;
    if v.profile_key() != p.profile_key()
        || v.target != p.target
        || vs.stage != ShaderStage::Vertex
        || ps.stage != ShaderStage::Fragment
    {
        return Err("incompatible prepared SM1–3 libraries".into());
    }
    let vs = Shader::from_artifact(vs)?;
    let ps = Shader::from_artifact(ps)?;
    if vs.request != state.vs || ps.request != state.ps {
        return Err("prepared SM1–3 stage requests differ from the recipe".into());
    }
    let key = hash128(&state.payload());
    create(cache, state, key, &vs, &ps)?;
    Ok(render_key(key, vs.key, ps.key))
}

/// Register `sm13-metal` callbacks with `metal-core` so `PsoRecipe::Sm13` and
/// `ManifestKind::Sm13` participate in unified prewarming and verification.
pub fn register_pso_hooks() {
    recipes::register_sm13_hooks(Sm13Hooks {
        expected_key: |state, recipe, read_blob| expected_key(state, recipe, read_blob),
        replay: |cache, state, recipe, read_blob| replay(cache, state, recipe, read_blob),
        replay_stage,
    });
}

fn expected_key(
    state: &Sm13Recipe,
    recipe: u128,
    read_blob: impl Fn(u128) -> Result<Vec<u8>>,
) -> Result<u128> {
    let [vs, ps] = state.load(read_blob)?;
    Ok(render_key(recipe, identity(&vs)?.2, identity(&ps)?.2))
}

fn replay(
    cache: &PipelineCache,
    state: &Sm13Recipe,
    recipe: u128,
    read_blob: impl Fn(u128) -> Result<Vec<u8>>,
) -> Result<()> {
    let [vs, ps] = if ShaderPipeline::sm13_requires_cache() {
        state.load(read_blob)?
    } else {
        state.prepare(
            ShaderPipeline::global().map_err(|e| e.to_string())?,
            read_blob,
        )?
    };
    let vs = Shader::from_artifact(&vs)?;
    let ps = Shader::from_artifact(&ps)?;
    create(cache, state, recipe, &vs, &ps)?;
    Ok(())
}
