//! Direct3D, SPIR-V and WGSL shader translation for Metal. Direct3D's
//! [`CompilerPolicy`] selects the producer independently of [`BackendKind`].
//! Precompiled libraries retain their actual producer across cache-only reads.
//!
//! Typical D3D12 usage:
//! ```no_run
//! # fn demo(rs_blob: &[u8], vs: &[u8], ps: &[u8]) -> Result<(), dxil_metal::Error> {
//! use dxil_metal::{CompileOptions, ShaderPipeline, ShaderStage};
//! let p = ShaderPipeline::global()?;                      // AW2_SHADER_CACHE-configured
//! let rs = p.root_signature(rs_blob)?;                    // CreateRootSignature
//! let layout = rs.layout();                               // top-level argument buffer layout
//! let opts = CompileOptions::default();
//! let vs = p.compile_stage(ShaderStage::Vertex, vs, Some(&rs), &opts)?;   // CreateGraphicsPipelineState
//! let ps = p.compile_stage(ShaderStage::Fragment, ps, Some(&rs), &opts)?;
//! // vs.metallib -> newLibraryWithData:, vs.function_name -> newFunctionWithName:
//! # let _ = (layout, ps); Ok(()) }
//! ```

pub mod air_tbuf;
pub mod bitcode;
pub mod cache;
pub mod compiler;
pub mod dxbc;
pub mod dxilconv;
pub mod ffi;
pub mod formats;
mod fragment;
pub mod hash;
pub mod helper;
pub mod linear;
pub mod manifest;
pub mod native;
pub mod native_dxbc;
pub mod native_dxil;
pub mod native_sm13;
pub mod pe;
pub mod precompiled;
pub mod producer;
#[cfg(feature = "metal")]
pub mod pso_cache;
pub mod pso_manifest;
pub mod ray;
pub mod reflection;
pub mod rfx;
pub mod root_signature;
pub mod runtime;
mod selection;
pub mod signature;
pub mod spirv_metal;
pub mod vulkan_bundle;
pub mod vulkan_shader;
pub mod vulkan_store;
mod wire;

pub use cache::{BackendKind, CacheConfig, CacheStats, LinkedStages, MeshStages, ShaderCache, ShaderPipeline, StageVariants};
pub use fragment::{FragmentComponent, FragmentDepth, FragmentOutputs, FragmentProjection, FragmentTarget, FragmentTargets, OrderedFragmentInputs, StandaloneOutputs};
pub use native::{translate_native, NativeTranslation};
pub use producer::{CompilerPolicy, ShaderProducer};
pub use compiler::{
    compat, compile_combined_hit_group, compile_uncached, gather_raytracing_intrinsics, resolve_append_aligned, stage_in_shader,
    synthesize_indirect_intersection, synthesize_indirect_ray_dispatch, synthesize_stage_in, validation, CompileOptions,
    CompileRequest, CompiledShader, GpuFamily, InputElement, InputTopology, RayTracingConfig, StageInMode, Tristate,
};
pub use reflection::{FunctionConstant, ShaderReflection, ShaderStage, StageInfo, VertexAttribute};
pub use root_signature::{
    DescriptorRange, DescriptorRangeType, ErrorCode, ResourceLocation, ResourceType, RootDescriptor, RootDescriptorKind,
    RootParameter, RootParameterKind, RootParameterLayout, RootParameterLayoutKind, RootSignature, RootSignatureDesc,
    RootSignatureLayout, RootSignatureVersion, StaticSampler, StaticSamplerTableLayout, TableRangeLayout, TopLevelArgumentBuffer,
};

/// Check original mesh stage linkage without importing shader bodies or
/// opening Metal. Callers also check each translation and renderer state.
pub fn preflight_native_mesh(
    amplification: Option<&[u8]>,
    mesh: &[u8],
    pixel: Option<&[u8]>,
) -> Result<(), Error> {
    native_dxil::mesh::check_link(amplification, mesh, pixel).map(drop)
}

/// Errors from this crate. Cloneable so cached failures can be handed to every requester.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// A required compiler, tool or precompiled shader could not be loaded.
    Load(String),
    /// Malformed DXIL / root signature / arguments.
    InvalidInput(String),
    /// Valid source semantics that the requested implementation cannot preserve.
    Unsupported(String),
    /// The converter rejected the input.
    Convert { code: ErrorCode, message: String },
    /// The DXIL is not the stage the caller asked for.
    StageMismatch { expected: ShaderStage, actual: ShaderStage },
    /// Cache I/O problem.
    Io(String),
    /// The `dxil-metald` helper could not be started, or died while converting (e.g. a
    /// converter crash on this input).
    Helper(String),
    /// A Metal API call failed (`pso_cache`).
    Metal(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Load(m) => write!(f, "shader load failed: {m}"),
            Error::InvalidInput(m) => write!(f, "invalid input: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported shader: {m}"),
            Error::Convert { message, .. } => write!(f, "conversion failed: {message}"),
            Error::StageMismatch { expected, actual } => write!(f, "expected {expected:?} shader, got {actual:?}"),
            Error::Io(m) => write!(f, "{m}"),
            Error::Helper(m) => write!(f, "shader helper: {m}"),
            Error::Metal(m) => write!(f, "metal: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// True when the converter library can be loaded (tests skip otherwise).
pub fn converter_available() -> bool {
    ffi::api().is_ok()
}
