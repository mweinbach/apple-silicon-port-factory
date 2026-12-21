//! Offline shader translation and Apple library compilation.
#![doc = include_str!("../SPIRV_METAL.md")]

mod bindings;
#[doc(hidden)]
pub mod extensions;
mod frontend;
mod metadata;
pub mod opengl;
pub mod vulkan;
mod optimize;
pub(crate) mod spv;
mod spv_opt;
mod toolchain;
mod triangles;

pub use triangles::{Triangle, TriangleAttribute, TriangleTable};

#[cfg(test)]
mod checks;

pub use bindings::{
    BindingOptions, BindingPlan, MetalBinding, MetalBindingType, MetalLimits, MetalSlot,
    PushConstants, ResourceAccess, RuntimeArray, ThreadgroupMemory,
};
pub(crate) use bindings::SplitBindings;
pub(crate) use frontend::legacy as translate_legacy;
pub use frontend::{
    compile, entry_points, load_cached, prepare, translate, BoundsCheckPolicy, PreparedShader,
    ShaderCapabilities, ShaderOptions, ShaderSource, ShaderTranslation,
};
pub use naga::{ImageClass, ImageDimension, ScalarKind, StorageAccess, StorageFormat};
pub use optimize::OptimizationReport;
pub use spv_opt::{optimize_spirv, SpirvOptimization};
pub use toolchain::{
    compile_msl_to_metallib_for_target, ApplePlatform, MetalTarget, MetalToolchain,
};

use std::process::Command;
use std::sync::{Arc, OnceLock};

use crate::cache::ShaderCache;
use crate::compiler::CompiledShader;
use crate::hash::hash128;
use crate::reflection::{ShaderReflection, ShaderStage};
use crate::root_signature::{ErrorCode, ResourceLocation, ResourceType};
use crate::Error;

fn unsupported(message: impl Into<String>) -> Error {
    Error::Convert {
        code: ErrorCode::UnsupportedInstruction,
        message: message.into(),
    }
}

/// Canonical Vulkan `SPIR-V` magic number (`0x07230203`, little-endian bytes `[0x03, 0x02, 0x23, 0x07]`).
pub const SPIRV_MAGIC_LE: u32 = 0x0723_0203;
/// Byte-swapped `SPIR-V` magic number (`0x03022307`, big-endian bytes `[0x07, 0x23, 0x02, 0x03]`).
pub const SPIRV_MAGIC_BE: u32 = 0x0302_2307;
// Match the SPIRV-Tools default universal limit.
const MAX_ID_BOUND: u32 = 0x003f_ffff;

/// Parsed 20-byte (5-word) Vulkan `SPIR-V` binary module header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpirvHeader {
    pub big_endian: bool,
    pub version_major: u8,
    pub version_minor: u8,
    pub generator_magic: u32,
    pub generator_vendor: &'static str,
    pub bound: u32,
    pub schema: u32,
    pub word_count: usize,
}

impl SpirvHeader {
    /// Checks whether `bytes` starts with the `SPIR-V` magic (`0x07230203` LE or `0x03022307` BE)
    /// and has a valid 5-word header.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 20 || !bytes.len().is_multiple_of(4) {
            return None;
        }
        let w0 = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
        let big_endian = match w0 {
            SPIRV_MAGIC_LE => false,
            SPIRV_MAGIC_BE => true,
            _ => return None,
        };
        let rd = |off: usize| -> u32 {
            let b: [u8; 4] = bytes[off..off + 4].try_into().unwrap();
            if big_endian {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }
        };
        let ver = rd(4);
        let version_major = ((ver >> 16) & 0xFF) as u8;
        let version_minor = ((ver >> 8) & 0xFF) as u8;
        if version_major != 1 || version_minor > 6 || ver & 0xff00_00ff != 0 {
            return None;
        }
        let generator_magic = rd(8);
        let bound = rd(12);
        let schema = rd(16);
        if bound == 0 || bound > MAX_ID_BOUND || schema != 0 {
            return None;
        }
        let tool_id = (generator_magic >> 16) as u16;
        let generator_vendor = match tool_id {
            0 => "Khronos",
            1 => "LunarG",
            2 => "Valve",
            3 => "Codeplay",
            4 => "NVIDIA",
            5 => "ARM",
            6 => "Khronos LLVM/SPIR-V Translator",
            7 => "Khronos SPIR-V Tools Assembler",
            8 => "Khronos Glslang Reference Front End",
            9 => "Qualcomm",
            10 => "AMD",
            11 => "Intel",
            12 => "Imagination",
            13 => "Google Shaderc over Glslang",
            14 => "Google Spiregg / DXC SPIR-V",
            15 => "Google rspirv",
            16 => "X-LEGEND / Mesa-IR",
            17 => "Khronos SPIR-V Tools Linker",
            18 => "Wine VKD3D Shader Compiler",
            19 => "Clay",
            20 => "W3C WebGPU / Tint",
            21 => "Clspv",
            22 => "MLIR SPIR-V Serializer",
            23 => "Tint Compiler",
            24 => "ANGLE Shader Compiler",
            25 => "Messiah",
            26 => "Xenia Emulator",
            27 => "Rust GPU (rustc_codegen_spirv)",
            28 => "Naga SPIR-V Backend",
            29 => "MSP Shader Compiler",
            30 => "SpvGenTwo",
            40 => "ShaderConductor / Slang",
            _ => "Custom / Unknown SPIR-V Generator",
        };
        Some(Self {
            big_endian,
            version_major,
            version_minor,
            generator_magic,
            generator_vendor,
            bound,
            schema,
            word_count: bytes.len() / 4,
        })
    }

    pub fn version_string(&self) -> String {
        format!("SPIR-V {}.{}", self.version_major, self.version_minor)
    }
}

/// Normalizes a `SPIR-V` byte slice to little-endian words if it was stored big-endian.
pub fn normalize_spirv_le(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let hdr = SpirvHeader::parse(bytes)
        .ok_or_else(|| Error::InvalidInput("SPIR-V: invalid 20-byte header or magic".into()))?;
    if !hdr.big_endian {
        return Ok(bytes.to_vec());
    }
    let mut out = Vec::with_capacity(bytes.len());
    for chunk in bytes.chunks_exact(4) {
        let w = u32::from_be_bytes(chunk.try_into().unwrap());
        out.extend_from_slice(&w.to_le_bytes());
    }
    Ok(out)
}

/// One entry point discovered inside a `SPIR-V` or `WGSL` module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpirvEntryPointInfo {
    pub name: String,
    pub stage: ShaderStage,
    pub profile: String,
    pub workgroup_size: [u32; 3],
}

/// Summary of a parsed `SPIR-V` module (header, entry points, resources, push constants).
#[derive(Debug, Clone)]
pub struct SpirvSummary {
    pub header: SpirvHeader,
    pub entry_points: Vec<SpirvEntryPointInfo>,
    pub resources: Vec<ResourceLocation>,
    pub has_push_constants: bool,
    pub push_constant_size: u64,
}

fn map_naga_stage(stage: naga::ShaderStage) -> ShaderStage {
    match stage {
        naga::ShaderStage::Vertex => ShaderStage::Vertex,
        naga::ShaderStage::Fragment => ShaderStage::Fragment,
        naga::ShaderStage::Compute => ShaderStage::Compute,
        naga::ShaderStage::Task => ShaderStage::Amplification,
        naga::ShaderStage::Mesh => ShaderStage::Mesh,
        naga::ShaderStage::RayGeneration => ShaderStage::RayGeneration,
        naga::ShaderStage::Miss => ShaderStage::Miss,
        naga::ShaderStage::AnyHit => ShaderStage::AnyHit,
        naga::ShaderStage::ClosestHit => ShaderStage::ClosestHit,
    }
}

fn profile_for_stage(stage: ShaderStage, ver_major: u8, ver_minor: u8) -> String {
    let prefix = match stage {
        ShaderStage::Vertex => "spv_vs",
        ShaderStage::Fragment => "spv_ps",
        ShaderStage::Compute => "spv_cs",
        ShaderStage::Mesh => "spv_ms",
        ShaderStage::Amplification => "spv_as",
        _ => "spv",
    };
    format!("{prefix}_{ver_major}_{ver_minor}")
}

/// Inventory of all declared bindings and default workgroup sizes. Parsing here
/// is deliberately more permissive than compilation. Use [`translate`] to check
/// capabilities and obtain an actual per-entry binding plan.
pub fn summarize_spirv(bytes: &[u8]) -> Result<SpirvSummary, Error> {
    let header = SpirvHeader::parse(bytes)
        .ok_or_else(|| Error::InvalidInput("SPIR-V: invalid magic or header".into()))?;
    let imported = spv::inspect(bytes)?;
    let module = imported.module;

    let entry_points = module
        .entry_points
        .iter()
        .map(|ep| {
            let stage = map_naga_stage(ep.stage);
            SpirvEntryPointInfo {
                name: ep.name.clone(),
                stage,
                profile: profile_for_stage(stage, header.version_major, header.version_minor),
                workgroup_size: ep.workgroup_size,
            }
        })
        .collect();

    let mut layouts = naga::proc::Layouter::default();
    layouts
        .update(module.to_ctx())
        .map_err(|e| Error::InvalidInput(format!("SPIR-V layout: {e}")))?;
    let mut resources = Vec::new();
    let mut push = None;
    for (_, var) in module.global_variables.iter() {
        if var.space == naga::AddressSpace::Immediate {
            push = Some(u64::from(layouts[var.ty].size));
        }
        let Some(rb) = var.binding else { continue };
        let rb = imported.split.original(rb);
        let inner = match module.types[var.ty].inner {
            naga::TypeInner::BindingArray { base, .. } => &module.types[base].inner,
            ref ty => ty,
        };
        let resource_type =
            bindings::classify(var.space, inner).map_or(ResourceType::Invalid, |(class, _)| class);
        resources.push(ResourceLocation {
            resource_type,
            space: rb.group,
            slot: rb.binding,
            top_level_offset: u32::MAX,
            size_bytes: if var.space == naga::AddressSpace::Handle {
                0
            } else {
                layouts[var.ty].size.into()
            },
            name: var
                .name
                .clone()
                .unwrap_or_else(|| format!("set{}_binding{}", rb.group, rb.binding)),
        });
    }

    Ok(SpirvSummary {
        header,
        entry_points,
        resources,
        has_push_constants: push.is_some(),
        push_constant_size: push.unwrap_or(0),
    })
}

/// Output of translating a `SPIR-V` or `WGSL` module to Metal Shading Language (`.msl`).
#[derive(Debug, Clone)]
pub struct MslTranslation {
    pub msl_source: String,
    pub entry_point_name: String,
    pub metal_function_name: String,
    pub stage: ShaderStage,
    pub reflection: ShaderReflection,
}

/// Options controlling `naga` MSL generation and `xcrun metal` compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MslCompileOptions {
    /// Naga MSL target `(major, minor)`: `(3, 1)` legacy default, `(4, 0)` enables MSL 4.0
    /// `metal::vertex_value<T>` (`PerVertex` / `VK_KHR_fragment_shader_barycentric`).
    pub naga_lang_version: (u8, u8),
    /// Standard passed to the Apple compiler, for example `"metal4.0"`.
    /// Only the legacy helpers fall back to an earlier language standard.
    pub std_version: &'static str,
    /// Pass MSL 4.1 `-fmetal-rtz-fp-conversion` (Spec §1.6.3) to use round-toward-zero narrowing
    /// float conversions for non-Metal API compatibility when compiling under `metal4.1`.
    pub rtz_fp_conversion: bool,
    /// Pass `-ffast-math -ffp-contract=fast` for opt-in `compat` translation units that emit
    /// the kernel-level fast-math pragma (honoring per-op `#pragma METAL fp math_mode(safe)`
    /// and falling back to `-fno-fast-math -ffp-contract=off` when the TU omits it).
    pub fast_math: bool,
}

impl Default for MslCompileOptions {
    fn default() -> Self {
        Self::legacy_msl31()
    }
}

fn parse_env_bool(name: &str) -> Option<bool> {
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

impl MslCompileOptions {
    /// Legacy MSL 3.1 options (`lang_version: (3, 1)`, `-std=metal3.1`, RTNE narrowing).
    pub const fn legacy_msl31() -> Self {
        Self {
            naga_lang_version: (3, 1),
            std_version: "metal3.1",
            rtz_fp_conversion: false,
            fast_math: false,
        }
    }

    /// Metal 4.1 options (`naga` MSL 4.0 + `-std=metal4.1` with toolchain fallback, optional RTZ).
    pub const fn metal41(rtz_fp_conversion: bool) -> Self {
        Self {
            naga_lang_version: (4, 0),
            std_version: "metal4.1",
            rtz_fp_conversion,
            fast_math: false,
        }
    }

    /// Resolves options from `PORT_METAL41`, `PORT_METAL41_SPIRV`, and `PORT_METAL41_RTZ_FP`.
    /// Defaults to [`Self::legacy_msl31`] when none are enabled.
    pub fn from_env() -> Self {
        let master = parse_env_bool("PORT_METAL41").unwrap_or(false);
        let spirv_m41 = parse_env_bool("PORT_METAL41_SPIRV").unwrap_or(master);
        let rtz = parse_env_bool("PORT_METAL41_RTZ_FP").unwrap_or(master);
        if spirv_m41 || rtz {
            Self::metal41(rtz)
        } else {
            Self::legacy_msl31()
        }
    }
}

/// Translates a Vulkan `SPIR-V` binary module into Metal Shading Language (`.msl`) + `ShaderReflection`.
pub fn translate_spirv_to_msl(
    spirv_bytes: &[u8],
    entry_point: Option<&str>,
) -> Result<MslTranslation, Error> {
    translate_spirv_to_msl_with_opts(spirv_bytes, entry_point, MslCompileOptions::from_env())
}

/// Like [`translate_spirv_to_msl`], with explicit [`MslCompileOptions`].
pub fn translate_spirv_to_msl_with_opts(
    spirv_bytes: &[u8],
    entry_point: Option<&str>,
    opts: MslCompileOptions,
) -> Result<MslTranslation, Error> {
    Ok(frontend::legacy(ShaderSource::Spirv(spirv_bytes), entry_point, opts)?.output)
}

/// Translates a WebGPU `WGSL` source shader into Metal Shading Language (`.msl`) + `ShaderReflection`.
pub fn translate_wgsl_to_msl(
    wgsl_source: &str,
    entry_point: Option<&str>,
) -> Result<MslTranslation, Error> {
    translate_wgsl_to_msl_with_opts(wgsl_source, entry_point, MslCompileOptions::from_env())
}

/// Like [`translate_wgsl_to_msl`], with explicit [`MslCompileOptions`].
pub fn translate_wgsl_to_msl_with_opts(
    wgsl_source: &str,
    entry_point: Option<&str>,
    opts: MslCompileOptions,
) -> Result<MslTranslation, Error> {
    Ok(frontend::legacy(ShaderSource::Wgsl(wgsl_source), entry_point, opts)?.output)
}

/// Returns the version string of the host Apple Metal compiler (`xcrun -sdk macosx metal --version`),
/// if available.
pub fn metal_toolchain_version() -> Option<&'static str> {
    toolchain::require_host().ok()?;
    static VER: OnceLock<Option<String>> = OnceLock::new();
    VER.get_or_init(|| {
        let out = Command::new("xcrun")
            .args(["-sdk", "macosx", "metal", "--version"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout);
        let first_line = s.lines().next()?.trim().to_string();
        (!first_line.is_empty()).then_some(first_line)
    })
    .as_deref()
}

/// True when Apple's native Metal compiler (`xcrun -sdk macosx metal`) is installed on this host.
pub fn metal_toolchain_available() -> bool {
    metal_toolchain_version().is_some()
}

/// Probes whether the host `xcrun -sdk macosx metal` accepts `-std=<std_ver>`.
fn probe_metal_std(std_ver: &str) -> bool {
    let std_flag = format!("-std={std_ver}");
    Command::new("xcrun")
        .args([
            "-sdk",
            "macosx",
            "metal",
            "-x",
            "metal",
            &std_flag,
            "-E",
            "/dev/null",
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// True when the host Metal CLI toolchain supports `-std=metal4.1`.
pub fn metal_toolchain_supports_4_1() -> bool {
    if toolchain::require_host().is_err() {
        return false;
    }
    static SUPPORTS: OnceLock<bool> = OnceLock::new();
    *SUPPORTS.get_or_init(|| metal_toolchain_available() && probe_metal_std("metal4.1"))
}

/// True when the host Metal CLI toolchain supports `-std=metal4.0`.
pub fn metal_toolchain_supports_4_0() -> bool {
    if toolchain::require_host().is_err() {
        return false;
    }
    static SUPPORTS: OnceLock<bool> = OnceLock::new();
    *SUPPORTS.get_or_init(|| metal_toolchain_available() && probe_metal_std("metal4.0"))
}

/// Resolves the effective `-std=` value for `requested`, falling back cleanly on older toolchains.
fn effective_metal_std(requested: &str) -> &str {
    match requested {
        "metal4.1" => {
            if metal_toolchain_supports_4_1() {
                "metal4.1"
            } else if metal_toolchain_supports_4_0() {
                "metal4.0"
            } else {
                "metal3.1"
            }
        }
        "metal4.0" => {
            if metal_toolchain_supports_4_0() {
                "metal4.0"
            } else {
                "metal3.1"
            }
        }
        other => other,
    }
}

/// Compiles Metal Shading Language (`.msl`) source code into a native Apple `.metallib` binary
/// (`MTLB` container magic) using `xcrun -sdk macosx metal` + `xcrun -sdk macosx metallib`.
pub fn compile_msl_to_metallib(msl_source: &str) -> Result<Vec<u8>, Error> {
    compile_msl_to_metallib_with_opts(msl_source, MslCompileOptions::from_env())
}

/// Like [`compile_msl_to_metallib`], with explicit [`MslCompileOptions`] (supporting `-std=metal4.1`
/// and MSL 4.1 `-fmetal-rtz-fp-conversion`).
pub fn compile_msl_to_metallib_with_opts(
    msl_source: &str,
    opts: MslCompileOptions,
) -> Result<Vec<u8>, Error> {
    toolchain::legacy_tools(opts)?.compile(msl_source)
}

/// Compiles a Vulkan `SPIR-V` binary module into a [`CompiledShader`] (`.metallib` + `ShaderReflection`).
pub fn compile_spirv_uncached(
    spirv_bytes: &[u8],
    entry_point: Option<&str>,
) -> Result<(CompiledShader, String), Error> {
    compile_spirv_uncached_with_opts(spirv_bytes, entry_point, MslCompileOptions::from_env())
}

/// Like [`compile_spirv_uncached`], with explicit [`MslCompileOptions`].
pub fn compile_spirv_uncached_with_opts(
    spirv_bytes: &[u8],
    entry_point: Option<&str>,
    opts: MslCompileOptions,
) -> Result<(CompiledShader, String), Error> {
    let tools = toolchain::legacy_tools(opts)?;
    let shader = frontend::legacy(
        ShaderSource::Spirv(spirv_bytes),
        entry_point,
        tools.msl_options(),
    )?;
    Ok((shader.compile(&tools)?, shader.output.msl_source))
}

/// Compiles a WebGPU `WGSL` source shader into a [`CompiledShader`] (`.metallib` + `ShaderReflection`).
pub fn compile_wgsl_uncached(
    wgsl_source: &str,
    entry_point: Option<&str>,
) -> Result<(CompiledShader, String), Error> {
    compile_wgsl_uncached_with_opts(wgsl_source, entry_point, MslCompileOptions::from_env())
}

/// Like [`compile_wgsl_uncached`], with explicit [`MslCompileOptions`].
pub fn compile_wgsl_uncached_with_opts(
    wgsl_source: &str,
    entry_point: Option<&str>,
    opts: MslCompileOptions,
) -> Result<(CompiledShader, String), Error> {
    let tools = toolchain::legacy_tools(opts)?;
    let shader = frontend::legacy(
        ShaderSource::Wgsl(wgsl_source),
        entry_point,
        tools.msl_options(),
    )?;
    Ok((shader.compile(&tools)?, shader.output.msl_source))
}

/// Compile through the caller's cache using the resolved legacy Mac toolchain.
/// For a fresh cache-only process, persist the artifact key and use [`load_cached`].
pub fn compile_spirv_cached(
    cache: &ShaderCache,
    spirv_bytes: &[u8],
    entry_point: Option<&str>,
) -> Result<Arc<CompiledShader>, Error> {
    let tools = toolchain::legacy_tools(MslCompileOptions::from_env())?;
    let shader = frontend::legacy(
        ShaderSource::Spirv(spirv_bytes),
        entry_point,
        tools.msl_options(),
    )?;
    shader.compile_cached(cache, &tools)
}

/// Open the standalone SPIR-V cache without initializing a Direct3D
/// compiler. Each library key also includes its exact request, emitted
/// source and resolved Metal toolchain. This is not a Vulkan pipeline store.
pub fn standalone_cache(config: crate::CacheConfig) -> ShaderCache {
    let fp = format!("naga30-{}", metal_toolchain_version().unwrap_or("msl3_1"));
    ShaderCache::new(config, &fp)
}

/// Process-wide cached Vulkan `SPIR-V` -> Metal pipeline backed by `~/Translator/ShaderCache`.
pub fn compile_spirv_global(
    spirv_bytes: &[u8],
    entry_point: Option<&str>,
) -> Result<Arc<CompiledShader>, Error> {
    static SPIRV_CACHE: OnceLock<ShaderCache> = OnceLock::new();
    let cache = SPIRV_CACHE.get_or_init(|| standalone_cache(crate::CacheConfig::from_env()));
    compile_spirv_cached(cache, spirv_bytes, entry_point)
}

/// One embedded Vulkan `SPIR-V` binary module extracted from a PE binary (`.exe` / `.dll`).
#[derive(Debug, Clone)]
pub struct PeEmbeddedSpirvShader {
    pub binary_name: String,
    pub file_offset: usize,
    pub spirv_hash: u128,
    pub spirv_bytes: Vec<u8>,
    pub header: SpirvHeader,
    pub entry_points: Vec<SpirvEntryPointInfo>,
}

/// Attempts to determine the exact byte length of a `SPIR-V` binary module starting at `bytes[0..]`
/// by walking its 32-bit instruction stream (`word_count = word >> 16`, `opcode = word & 0xFFFF`).
fn probe_embedded_spirv_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 28 {
        return None;
    }
    let w0 = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    if w0 != SPIRV_MAGIC_LE {
        return None;
    }
    let ver = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let ver_maj = (ver >> 16) & 0xFF;
    let ver_min = (ver >> 8) & 0xFF;
    let ver_low = ver & 0xFF;
    if ver_maj != 1 || ver_min > 6 || ver_low != 0 {
        return None;
    }
    let bound = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    let schema = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    if !(2..=MAX_ID_BOUND).contains(&bound) || schema != 0 {
        return None;
    }
    // First instruction in a valid SPIR-V shader must be OpCapability (opcode 17, word_count 2)
    // or OpExtension (10) / OpExtInstImport (11) / OpMemoryModel (14).
    let first_inst = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
    let first_op = first_inst & 0xFFFF;
    let first_wc = (first_inst >> 16) as usize;
    if first_op != 17 || first_wc != 2 {
        return None;
    }

    let max_words = (bytes.len() / 4).min(512 * 1024);
    let mut w_idx = 5usize;
    let mut saw_entry_point = false;
    let mut saw_memory_model = false;
    let mut function_depth = 0i32;
    let mut last_function_end_word = 0usize;

    while w_idx < max_words {
        let off = w_idx * 4;
        let word = u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?);
        let opcode = (word & 0xFFFF) as u16;
        let wc = (word >> 16) as usize;
        if wc == 0 || w_idx + wc > max_words {
            break;
        }
        match opcode {
            14 => saw_memory_model = true, // OpMemoryModel
            15 => saw_entry_point = true,  // OpEntryPoint
            54 => function_depth += 1,     // OpFunction
            56 => {
                // OpFunctionEnd
                if wc != 1 || function_depth <= 0 {
                    break;
                }
                function_depth -= 1;
                if function_depth == 0 && saw_memory_model && saw_entry_point {
                    last_function_end_word = w_idx + 1;
                }
            }
            // A one-word OpNop is legal in a function and should survive extraction.
            0 if wc != 1 => break,
            6000..=u16::MAX if spirv::Op::from_u32(opcode.into()).is_none() => break,
            _ => {}
        }
        w_idx += wc;
    }

    if last_function_end_word >= 7 {
        Some(last_function_end_word * 4)
    } else {
        None
    }
}

/// Scans `bytes` (e.g., a `.exe` or `.dll` image) for embedded Vulkan `SPIR-V` shader modules
/// (`0x07230203`), parses them with `naga::front::spv`, and returns all discovered modules.
pub fn extract_pe_spirv_shaders(
    binary_name: impl Into<String>,
    bytes: &[u8],
) -> Vec<PeEmbeddedSpirvShader> {
    let binary_name = binary_name.into();
    let mut out = Vec::new();
    let magic = SPIRV_MAGIC_LE.to_le_bytes();
    let mut idx = 0usize;

    while idx + 28 <= bytes.len() {
        let Some(rel) = bytes[idx..].windows(4).position(|w| w == magic) else {
            break;
        };
        idx += rel;
        if let Some(byte_len) = probe_embedded_spirv_len(&bytes[idx..]) {
            let slice = &bytes[idx..idx + byte_len];
            if let Ok(summary) = summarize_spirv(slice) {
                if !summary.entry_points.is_empty() {
                    out.push(PeEmbeddedSpirvShader {
                        binary_name: binary_name.clone(),
                        file_offset: idx,
                        spirv_hash: hash128(slice),
                        spirv_bytes: slice.to_vec(),
                        header: summary.header,
                        entry_points: summary.entry_points,
                    });
                    idx += byte_len;
                    continue;
                }
            }
        }
        idx += 4;
    }

    out
}

/// Synthesizes a minimal valid Vulkan `SPIR-V` 1.3 Compute shader (`[numthreads(64, 1, 1)]`)
/// with an empty body and no resources for testing header and entry handling.
pub fn sample_vulkan_compute_spirv() -> Vec<u8> {
    let words: &[u32] = &[
        0x07230203, // Magic
        0x00010300, // Version 1.3
        0x00080001, // Generator (Khronos Glslang)
        0x00000006, // Bound: 6
        0x00000000, // Schema: 0
        // OpCapability Shader (1)
        (2 << 16) | 17,
        1,
        // OpMemoryModel Logical (0) GLSL450 (1)
        (3 << 16) | 14,
        0,
        1,
        // OpEntryPoint GLCompute (5) %4 "main\0" (5 words total)
        (5 << 16) | 15,
        5,
        4,
        u32::from_le_bytes(*b"main"),
        0,
        // OpExecutionMode %4 LocalSize 64 1 1
        (6 << 16) | 16,
        4,
        17,
        64,
        1,
        1,
        // %1 = OpTypeVoid
        (2 << 16) | 19,
        1,
        // %2 = OpTypeFunction %1
        (3 << 16) | 33,
        2,
        1,
        // %4 = OpFunction %1 None %2
        (5 << 16) | 54,
        1,
        4,
        0,
        2,
        // %5 = OpLabel
        (2 << 16) | 248,
        5,
        // OpReturn
        (1 << 16) | 253,
        // OpFunctionEnd
        (1 << 16) | 56,
    ];
    let mut bytes = Vec::with_capacity(words.len() * 4);
    for w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spirv_to_msl_and_metallib_pipeline_works() {
        let spv = sample_vulkan_compute_spirv();
        let summary = summarize_spirv(&spv).expect("summarize_spirv");
        assert_eq!(summary.header.version_major, 1);
        assert_eq!(summary.header.version_minor, 3);
        assert_eq!(summary.entry_points.len(), 1);
        assert_eq!(summary.entry_points[0].name, "main");
        assert_eq!(summary.entry_points[0].stage, ShaderStage::Compute);
        assert_eq!(summary.entry_points[0].workgroup_size, [64, 1, 1]);

        let trans = translate_spirv_to_msl(&spv, Some("main")).expect("translate_spirv_to_msl");
        assert!(trans.msl_source.contains("#include <metal_stdlib>"));
        assert!(trans.msl_source.contains("kernel void"));
        assert_eq!(trans.stage, ShaderStage::Compute);
        assert_eq!(trans.reflection.threadgroup_size(), Some([64, 1, 1]));

        if metal_toolchain_available() {
            let (compiled, msl) =
                compile_spirv_uncached(&spv, Some("main")).expect("compile_spirv");
            assert!(msl.contains("kernel void"));
            assert_eq!(compiled.stage, ShaderStage::Compute);
            assert!(
                compiled.metallib.starts_with(b"MTLB"),
                "expected native MTLB metallib header, got {:?}",
                &compiled.metallib[..4.min(compiled.metallib.len())]
            );
        } else {
            assert!(matches!(
                compile_spirv_uncached(&spv, Some("main")),
                Err(Error::Load(_))
            ));
        }

        // Verify PE embedded SPIR-V scanner finds the module inside a padded image buffer
        let mut fake_pe = vec![0x90u8; 256];
        fake_pe.extend_from_slice(&spv);
        fake_pe.extend_from_slice(&[0xCCu8; 128]);
        let extracted = extract_pe_spirv_shaders("vulkan_test.exe", &fake_pe);
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0].file_offset, 256);
        assert_eq!(extracted[0].spirv_bytes, spv);
    }

    #[test]
    fn wgsl_to_msl_and_metallib_pipeline_works() {
        let wgsl = r#"
            struct Params {
                scale: f32,
            };
            @group(0) @binding(0) var<uniform> params: Params;
            @group(0) @binding(1) var<storage, read_write> data: array<f32>;

            @compute @workgroup_size(32, 1, 1)
            fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
                data[gid.x] = data[gid.x] * params.scale;
            }
        "#;
        let trans = translate_wgsl_to_msl(wgsl, Some("cs_main")).expect("translate_wgsl_to_msl");
        assert!(trans.msl_source.contains("kernel void cs_main"));
        assert_eq!(trans.stage, ShaderStage::Compute);
        assert_eq!(trans.reflection.resources.len(), 2);

        if metal_toolchain_available() {
            let (compiled, msl) =
                compile_wgsl_uncached(wgsl, Some("cs_main")).expect("compile_wgsl");
            assert!(msl.contains("kernel void cs_main"));
            assert_eq!(compiled.stage, ShaderStage::Compute);
            assert!(compiled.metallib.starts_with(b"MTLB"));
        } else {
            assert!(matches!(
                compile_wgsl_uncached(wgsl, Some("cs_main")),
                Err(Error::Load(_))
            ));
        }
    }

    #[test]
    fn metal41_msl_and_spirv_options_compile_cleanly() {
        let spv = sample_vulkan_compute_spirv();
        let m41_opts = MslCompileOptions::metal41(true);
        let trans = translate_spirv_to_msl_with_opts(&spv, Some("main"), m41_opts)
            .expect("translate_spirv_to_msl_with_opts(metal41)");
        assert!(trans.msl_source.contains("kernel void"));

        if !metal_toolchain_supports_4_1() {
            return;
        }
        let (compiled, _) = compile_spirv_uncached_with_opts(&spv, Some("main"), m41_opts)
            .expect("compile_spirv metal4.1 + rtz");
        assert!(compiled.metallib.starts_with(b"MTLB"));

        // Verify MSL 4.1-only constructs (block_read, interleave, acquire/release atomics/barriers,
        // threadgroup atomic_float) compile to a native MTLB library under MslCompileOptions::metal41(true).
        let msl41_src = r#"
#include <metal_stdlib>
using namespace metal;
kernel void k_m41(
    texture2d<float, access::read> tex [[texture(0)]],
    device float4* out [[buffer(0)]],
    device atomic_uint* flag [[buffer(1)]],
    uint2 gid [[thread_position_in_grid]])
{
    threadgroup atomic_float tg_acc;
    constexpr sampler s(address::clamp_to_edge);
    auto b = tex.block_read<2, 1>(s, int2(gid));
    float4 v = b.value<0, 0>() + b.value<1, 0>();
    uint m = interleave(ushort(gid.x), ushort(gid.y));
    atomic_fetch_add_explicit(&tg_acc, v.x, memory_order_relaxed);
    threadgroup_barrier(mem_flags::mem_threadgroup, memory_order_acq_rel, thread_scope_threadgroup);
    atomic_store_explicit(flag, m, memory_order_release, mem_flags::mem_device);
    out[gid.x] = v;
}
"#;
        let metallib = compile_msl_to_metallib_with_opts(msl41_src, m41_opts)
            .expect("compile MSL 4.1 features");
        assert!(metallib.starts_with(b"MTLB"));
    }
}
