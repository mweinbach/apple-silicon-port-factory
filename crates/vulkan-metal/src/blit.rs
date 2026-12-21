//! Fullscreen Metal 4 blit pipelines for `vkCmdBlitImage[2]` (scaling, flips,
//! format conversion, nearest/linear filtering, 2D/2D-array/3D, color & depth).
//!
//! [`BLIT_MSL`] is compiled into the shared `utilities*.metallib` during offline
//! prewarm (`port-loader/src/shader_prewarm.rs`) so sealed macOS and iOS bundles
//! execute blits without runtime MSL compilation. Unsealed sessions fall back to
//! compiling [`BLIT_MSL`] once via `metal-core`.

use metal_core::{pipeline as mc_pipe, Device};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Portable MSL 4.0 vertex and fragment entry points for `vkCmdBlitImage`.
/// Prefixed with `vk_blit_` so it appends cleanly onto `clear::bundled_source()`.
pub const BLIT_MSL: &str = r#"
#include <metal_stdlib>

struct vk_blit_params {
    float4 uv_rect; // (u0, v0, u1 - u0, v1 - v0)
    float  slice_or_z;
    float  mip;
    uint   layer;
    uint   _pad;
};

struct vk_blit_vs_out {
    float4 pos [[position]];
    float2 uv;
};

vertex vk_blit_vs_out vk_blit_vs(uint vid [[vertex_id]],
                                 constant vk_blit_params& p [[buffer(0)]]) {
    const float2 corners[3] = {
        float2(0.0, 0.0),
        float2(2.0, 0.0),
        float2(0.0, 2.0),
    };
    float2 t = corners[vid];
    vk_blit_vs_out o;
    o.pos = float4(t.x * 2.0 - 1.0, 1.0 - t.y * 2.0, 0.0, 1.0);
    o.uv  = p.uv_rect.xy + t * p.uv_rect.zw;
    return o;
}

fragment float4 vk_blit_fs_2d_f_near(vk_blit_vs_out in [[stage_in]],
                                     constant vk_blit_params& p [[buffer(0)]],
                                     metal::texture2d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    return tex.sample(s, in.uv, metal::level(p.mip));
}

fragment float4 vk_blit_fs_2d_f_lin(vk_blit_vs_out in [[stage_in]],
                                    constant vk_blit_params& p [[buffer(0)]],
                                    metal::texture2d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::linear);
    return tex.sample(s, in.uv, metal::level(p.mip));
}

fragment uint4 vk_blit_fs_2d_u(vk_blit_vs_out in [[stage_in]],
                               constant vk_blit_params& p [[buffer(0)]],
                               metal::texture2d<uint> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, mip);
}

fragment int4 vk_blit_fs_2d_i(vk_blit_vs_out in [[stage_in]],
                              constant vk_blit_params& p [[buffer(0)]],
                              metal::texture2d<int> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, mip);
}

fragment float4 vk_blit_fs_2da_f_near(vk_blit_vs_out in [[stage_in]],
                                      constant vk_blit_params& p [[buffer(0)]],
                                      metal::texture2d_array<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    return tex.sample(s, in.uv, p.layer, metal::level(p.mip));
}

fragment float4 vk_blit_fs_2da_f_lin(vk_blit_vs_out in [[stage_in]],
                                     constant vk_blit_params& p [[buffer(0)]],
                                     metal::texture2d_array<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::linear);
    return tex.sample(s, in.uv, p.layer, metal::level(p.mip));
}

fragment uint4 vk_blit_fs_2da_u(vk_blit_vs_out in [[stage_in]],
                                constant vk_blit_params& p [[buffer(0)]],
                                metal::texture2d_array<uint> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, p.layer, mip);
}

fragment int4 vk_blit_fs_2da_i(vk_blit_vs_out in [[stage_in]],
                               constant vk_blit_params& p [[buffer(0)]],
                               metal::texture2d_array<int> tex [[texture(0)]]) {
    uint mip = uint(p.mip);
    uint w = metal::max(tex.get_width(mip), 1u);
    uint h = metal::max(tex.get_height(mip), 1u);
    uint2 c = uint2(metal::clamp(int(metal::floor(in.uv.x * float(w))), 0, int(w) - 1),
                    metal::clamp(int(metal::floor(in.uv.y * float(h))), 0, int(h) - 1));
    return tex.read(c, p.layer, mip);
}

fragment float4 vk_blit_fs_3d_f_near(vk_blit_vs_out in [[stage_in]],
                                     constant vk_blit_params& p [[buffer(0)]],
                                     metal::texture3d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    return tex.sample(s, float3(in.uv, p.slice_or_z), metal::level(p.mip));
}

fragment float4 vk_blit_fs_3d_f_lin(vk_blit_vs_out in [[stage_in]],
                                    constant vk_blit_params& p [[buffer(0)]],
                                    metal::texture3d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::linear);
    return tex.sample(s, float3(in.uv, p.slice_or_z), metal::level(p.mip));
}

struct vk_blit_depth_out {
    float depth [[depth(any)]];
};

fragment vk_blit_depth_out vk_blit_fs_depth_2d(vk_blit_vs_out in [[stage_in]],
                                               constant vk_blit_params& p [[buffer(0)]],
                                               metal::depth2d<float> tex [[texture(0)]]) {
    constexpr metal::sampler s(metal::coord::normalized,
                               metal::address::clamp_to_edge,
                               metal::filter::nearest);
    vk_blit_depth_out o;
    o.depth = tex.sample(s, in.uv, metal::level(p.mip));
    return o;
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BlitParams {
    pub uv_rect: [f32; 4],
    pub slice_or_z: f32,
    pub mip: f32,
    pub layer: u32,
    pub _pad: u32,
}

impl BlitParams {
    pub fn as_bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                self as *const Self as *const u8,
                std::mem::size_of::<Self>(),
            )
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleKind {
    Float,
    Uint,
    Sint,
    Depth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SrcDim {
    D2,
    D2Array,
    D3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct BlitKey {
    dim: SrcDim,
    kind: SampleKind,
    linear: bool,
    dst_format: usize,
    dst_samples: usize,
}

struct BlitState {
    library: dxil_metal::pso_cache::Library,
    psos: Mutex<HashMap<BlitKey, dxil_metal::pso_cache::RenderPipeline>>,
    depth_write_dss: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
}

unsafe impl Send for BlitState {}
unsafe impl Sync for BlitState {}

static BLIT_STATE: OnceLock<Result<BlitState, String>> = OnceLock::new();

fn state(dev: &Device) -> Result<&'static BlitState, String> {
    BLIT_STATE
        .get_or_init(|| {
            let library = if let Some(file) = dxil_metal::pso_cache::utility_library_path() {
                let lib = dxil_metal::pso_cache::library_from_file(&dev.dev, &file)
                    .map_err(|e| format!("load bundled utility library {}: {e}", file.display()))?;
                if lib
                    .newFunctionWithName(&objc2_foundation::NSString::from_str("vk_blit_vs"))
                    .is_some()
                {
                    lib
                } else {
                    if dxil_metal::cache::source_compilation_disabled()
                        || dxil_metal::precompiled::active().is_some()
                    {
                        return Err(format!(
                            "bundled utility library {} is missing vk_blit_vs",
                            file.display()
                        ));
                    }
                    compile_blit_library(dev)?
                }
            } else {
                if dxil_metal::cache::source_compilation_disabled()
                    || dxil_metal::precompiled::active().is_some()
                {
                    return Err(
                        "vkCmdBlitImage requires a precompiled utility library in sealed playback"
                            .into(),
                    );
                }
                compile_blit_library(dev)?
            };
            let dsd = MTLDepthStencilDescriptor::new();
            dsd.setDepthCompareFunction(MTLCompareFunction::Always);
            dsd.setDepthWriteEnabled(true);
            let depth_write_dss = dev
                .dev
                .newDepthStencilStateWithDescriptor(&dsd)
                .ok_or("failed to create depth-write state for vkCmdBlitImage")?;
            Ok(BlitState {
                library,
                psos: Mutex::new(HashMap::new()),
                depth_write_dss,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn compile_blit_library(dev: &Device) -> Result<dxil_metal::pso_cache::Library, String> {
    let opts = MTLCompileOptions::new();
    opts.setLanguageVersion(MTLLanguageVersion::Version4_0);
    dev.dev
        .newLibraryWithSource_options_error(
            &objc2_foundation::NSString::from_str(BLIT_MSL),
            Some(&opts),
        )
        .map_err(|e| format!("compile vkCmdBlitImage utility MSL: {e}"))
}

fn fragment_name(dim: SrcDim, kind: SampleKind, linear: bool) -> Result<&'static str, String> {
    Ok(match (dim, kind, linear) {
        (SrcDim::D2, SampleKind::Float, false) => "vk_blit_fs_2d_f_near",
        (SrcDim::D2, SampleKind::Float, true) => "vk_blit_fs_2d_f_lin",
        (SrcDim::D2, SampleKind::Uint, _) => "vk_blit_fs_2d_u",
        (SrcDim::D2, SampleKind::Sint, _) => "vk_blit_fs_2d_i",
        (SrcDim::D2, SampleKind::Depth, false) => "vk_blit_fs_depth_2d",
        (SrcDim::D2Array, SampleKind::Float, false) => "vk_blit_fs_2da_f_near",
        (SrcDim::D2Array, SampleKind::Float, true) => "vk_blit_fs_2da_f_lin",
        (SrcDim::D2Array, SampleKind::Uint, _) => "vk_blit_fs_2da_u",
        (SrcDim::D2Array, SampleKind::Sint, _) => "vk_blit_fs_2da_i",
        (SrcDim::D3, SampleKind::Float, false) => "vk_blit_fs_3d_f_near",
        (SrcDim::D3, SampleKind::Float, true) => "vk_blit_fs_3d_f_lin",
        _ => {
            return Err(format!(
                "unsupported vkCmdBlitImage combination dim={dim:?} kind={kind:?} linear={linear}"
            ));
        }
    })
}

pub fn pipeline_for(
    dev: &Device,
    dim: SrcDim,
    kind: SampleKind,
    linear: bool,
    dst_format: MTLPixelFormat,
    dst_samples: usize,
) -> Result<
    (
        dxil_metal::pso_cache::RenderPipeline,
        Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
    ),
    String,
> {
    let linear = linear && kind == SampleKind::Float;
    let st = state(dev)?;
    let key = BlitKey {
        dim,
        kind,
        linear,
        dst_format: dst_format.0,
        dst_samples: dst_samples.max(1),
    };
    let dss = (kind == SampleKind::Depth).then(|| st.depth_write_dss.clone());
    if let Some(p) = st.psos.lock().unwrap().get(&key) {
        return Ok((p.clone(), dss));
    }
    let fs_name = fragment_name(dim, kind, linear)?;
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&mc_pipe::function_descriptor(&st.library, "vk_blit_vs")));
    desc.setFragmentFunctionDescriptor(Some(&mc_pipe::function_descriptor(&st.library, fs_name)));
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    unsafe { desc.setRasterSampleCount(key.dst_samples) };
    if kind != SampleKind::Depth {
        let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        ca.setPixelFormat(dst_format);
    }
    let cache = mc_pipe::pso_cache()?;
    let pso = cache
        .render_pipeline(None, &desc)
        .map_err(|e| format!("vkCmdBlitImage PSO ({fs_name}, fmt={}): {e}", dst_format.0))?;
    st.psos.lock().unwrap().insert(key, pso.clone());
    Ok((pso, dss))
}
