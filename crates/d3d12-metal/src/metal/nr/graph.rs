//! Metal 4.1 pipeline compilation, lifetime-aliased activation pool, and
//! 71/31-block graph encoder for OpenDLSS-NR.
//!
//! Ported from `maanHimself/OpenDLSS-NR` (MIT License, `src/nr_graph.cpp`).
//! Every kernel executes inside a single caller-supplied `MTL4ComputeCommandEncoder`
//! using `MTLStages::Dispatch` device barriers and one batched 256-byte-aligned
//! parameter slab uploaded through the command list's `UploadRing`.

use std::sync::OnceLock;

use dxil_metal::pso_cache::SourceCompileOptions;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use super::geometry::{align_rows, window_phase, Format, Geometry, Level};
use super::model::{
    DeferredBuf, FusedBlockWeights, Model, MtlBuf, QuantizedBank, SendBuf, Split512Weights,
};
use super::NrPrecision;
use crate::metal::binding::MtlArgumentTable;
use crate::metal::pipeline::MtlComputePipeline;

pub(crate) const F_RESIDUAL: u32 = 1;
pub(crate) const F_SCALE_RESIDUAL: u32 = 2;
pub(crate) const F_SILU: u32 = 8;
pub(crate) const F_QUANTIZE: u32 = 16;
pub(crate) const F_DUAL: u32 = 32;
pub(crate) const F_RESIDUAL_E4: u32 = 64;
pub(crate) const F_BROADCAST_INPUT: u32 = 128;
pub(crate) const F_OUT_F32: u32 = 256;

pub(crate) const FB_SKIP_F16: u32 = 1;
pub(crate) const FB_OUT_E4: u32 = 2;
pub(crate) const FB_OUT_F16: u32 = 4;

pub(crate) const FRAME_HISTORY_VALID: u32 = 1 << 0;
pub(crate) const FRAME_HAS_MOTION: u32 = 1 << 1;
pub(crate) const FRAME_HAS_EXPOSURE: u32 = 1 << 2;
pub(crate) const FRAME_FLOAT_HDR: u32 = 1 << 3;
pub(crate) const FRAME_LINEAR_LDR: u32 = 1 << 4;

const PARAM_STRIDE: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrGemmFp8Params {
    pub a_va: u64,
    pub b_va: u64,
    pub out_f16_va: u64,
    pub out_e4_va: u64,
    pub res_va: u64,
    pub aux_va: u64,
    pub rows: u32,
    pub k: u32,
    pub n: u32,
    pub input_stride: u32,
    pub output_stride: u32,
    pub batches: u32,
    pub partition: u32,
    pub flags: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<NrGemmFp8Params>() == 88);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrGemmF16Params {
    pub a_va: u64,
    pub b_va: u64,
    pub out_va: u64,
    pub out_e4_va: u64,
    pub rows: u32,
    pub k: u32,
    pub n: u32,
    pub padded_n: u32,
    pub flags: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<NrGemmF16Params>() == 56);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrOpsParams {
    pub in32_va: u64,
    pub in16_va: u64,
    pub in8_va: u64,
    pub skip8_va: u64,
    pub aux_a_va: u64,
    pub aux_b_va: u64,
    pub out8_va: u64,
    pub out16_va: u64,
    pub count: u32,
    pub channels: u32,
    pub in_w: u32,
    pub in_h: u32,
    pub out_w: u32,
    pub out_h: u32,
    pub dual: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<NrOpsParams>() == 96);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrNormParams {
    pub qkv_va: u64,
    pub scale_va: u64,
    pub out_va: u64,
    pub tokens: u32,
    pub padded_tokens: u32,
    pub heads: u32,
    pub channels: u32,
}
const _: () = assert!(std::mem::size_of::<NrNormParams>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrWinAttnParams {
    pub qkv_va: u64,
    pub prior_va: u64,
    pub out_va: u64,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub heads: u32,
    pub shift_x: u32,
    pub shift_y: u32,
    pub windows_x: u32,
    pub window_count: u32,
}
const _: () = assert!(std::mem::size_of::<NrWinAttnParams>() == 56);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrGlobAttnParams {
    pub qkv_va: u64,
    pub out_va: u64,
    pub tokens: u32,
    pub padded_tokens: u32,
    pub heads: u32,
    pub channels: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<NrGlobAttnParams>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrPreprocessProxyParams {
    pub proxy_va: u64,
    pub features_va: u64,
    pub full_w: u32,
    pub full_h: u32,
    pub valid_w: u32,
    pub valid_h: u32,
    pub src_w: u32,
    pub src_h: u32,
    pub seed: u32,
    pub auto_mask: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
    pub style: f32,
}
const _: () = assert!(std::mem::size_of::<NrPreprocessProxyParams>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrFrameParams {
    pub buf_va: u64,
    pub full_w: u32,
    pub full_h: u32,
    pub valid_w: u32,
    pub valid_h: u32,
    pub src_origin_x: u32,
    pub src_origin_y: u32,
    pub mv_origin_x: u32,
    pub mv_origin_y: u32,
    pub mv_max_x: u32,
    pub mv_max_y: u32,
    pub out_origin_x: u32,
    pub out_origin_y: u32,
    pub mv_uv_scale_x: f32,
    pub mv_uv_scale_y: f32,
    pub mv_jitter_x: f32,
    pub mv_jitter_y: f32,
    pub auto_mask: f32,
    pub paper_white: f32,
    pub color_strength: f32,
    pub intensity: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
    pub style: f32,
    pub blend_scale: f32,
    pub seed: u32,
    pub flags: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<NrFrameParams>() == 120);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrFusedWinAttnParams {
    pub qkv_va: u64,
    pub scale_va: u64,
    pub prior_va: u64,
    pub out_va: u64,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub heads: u32,
    pub shift_x: u32,
    pub shift_y: u32,
    pub windows_x: u32,
    pub window_count: u32,
}
const _: () = assert!(std::mem::size_of::<NrFusedWinAttnParams>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrFusedMlpParams {
    pub in_va: u64,
    pub in_s_va: u64,
    pub w1_va: u64,
    pub w2_va: u64,
    pub w1_s_va: u64,
    pub w2_s_va: u64,
    pub out_va: u64,
    pub rows: u32,
    pub k: u32,
    pub hidden: u32,
    pub n: u32,
    pub input_stride: u32,
    pub output_stride: u32,
    pub batches: u32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<NrFusedMlpParams>() == 88);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrFusedBlock32Params {
    pub in_va: u64,
    pub skip_va: u64,
    pub w1_va: u64,
    pub w2_va: u64,
    pub qkv_va: u64,
    pub proj_va: u64,
    pub w1_s_va: u64,
    pub w2_s_va: u64,
    pub qkv_s_va: u64,
    pub proj_s_va: u64,
    pub ffn_skip_va: u64,
    pub attn_skip_va: u64,
    pub attn_scale_va: u64,
    pub prior_va: u64,
    pub out_e4_va: u64,
    pub out_f16_va: u64,
    pub width: u32,
    pub height: u32,
    pub shift_x: u32,
    pub shift_y: u32,
    pub windows_x: u32,
    pub window_count: u32,
    pub flags: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<NrFusedBlock32Params>() == 160);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrQuantParams {
    pub in_va: u64,
    pub out_va: u64,
    pub scale_va: u64,
    pub rows: u32,
    pub k: u32,
    pub in_stride: u32,
    pub out_stride: u32,
    pub batches: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<NrQuantParams>() == 48);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrGemmI8Params {
    pub a_va: u64,
    pub a_s_va: u64,
    pub b_va: u64,
    pub b_s_va: u64,
    pub out_va: u64,
    pub res_va: u64,
    pub aux_va: u64,
    pub rows: u32,
    pub k: u32,
    pub n: u32,
    pub input_stride: u32,
    pub output_stride: u32,
    pub batches: u32,
    pub flags: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<NrGemmI8Params>() == 88);

#[cfg(test)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NrSelftestParams {
    pub in_va: u64,
    pub out_va: u64,
    pub count: u32,
    pub _pad0: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PsoId {
    OpsF32ToF16,
    OpsDownsampleFp8,
    OpsPostBlend,
    OpsUpsampleResidual,
    WindowNorm,
    GlobalNorm,
    ExactGemmFp8,
    ExactGemmF16,
    ExactWinAttn,
    ExactGlobAttn,
    // Fast Metal 4.1 FP8 MPP (0=64x32, 1=64x64, 2=32x64)
    FastGemmFp8Plain(usize),
    FastGemmFp8Epi(usize),
    FastGemmF16_16x32,
    FastGemmF16_32x16,
    FastFusedBlock32,
    FastFusedMlpExpert,
    FastFusedMlpS512,
    FastFusedNormWinAttn,
    FastGlobNorm,
    FastGlobAttn,
    FastOpsDownsampleFp8,
    FastOpsPostBlend,
    FastOpsUpsampleResidual,
    // Metal 4.0+ INT8 MPP (0=64x32, 1=64x64, 2=32x64) + FP16-only helpers
    OpsF32ToF16Fast,
    OpsDownsampleF16,
    OpsPostBlendF16,
    OpsUpsampleResidualF16,
    OpsF16ToE4Soft,
    GemmF16M4_16x32,
    GemmF16M4_32x16,
    QuantI8Sg,
    QuantI8Tg,
    GemmI8(usize),
    FusedBlock32I8,
    FusedMlpExpertI8,
    FusedNormWinAttnI8,
    FusedGlobAttnI8,
    // Metal 4.1 27.3+ OCP MXINT8 (block-32 UE8M0)
    QuantMxI8,
    GemmMxI8(usize),
}

pub(crate) struct FastKernels {
    pub gemm_plain: [Retained<MtlComputePipeline>; 3],
    pub gemm_epi: [Retained<MtlComputePipeline>; 3],
    pub gemm_f16_16x32: Retained<MtlComputePipeline>,
    pub gemm_f16_32x16: Retained<MtlComputePipeline>,
    pub fused_block32: Retained<MtlComputePipeline>,
    pub fused_mlp_expert: Retained<MtlComputePipeline>,
    pub fused_mlp_s512: Retained<MtlComputePipeline>,
    pub fused_norm_win_attn: Retained<MtlComputePipeline>,
    pub glob_norm: Retained<MtlComputePipeline>,
    pub glob_attn: Retained<MtlComputePipeline>,
    pub ops_downsample: Retained<MtlComputePipeline>,
    pub ops_post_blend: Retained<MtlComputePipeline>,
    pub ops_upsample_res: Retained<MtlComputePipeline>,
}

pub(crate) struct Int8Kernels {
    pub ops_f32_to_f16_fast: Retained<MtlComputePipeline>,
    pub ops_downsample_f16: Retained<MtlComputePipeline>,
    pub ops_post_blend_f16: Retained<MtlComputePipeline>,
    pub ops_upsample_res_f16: Retained<MtlComputePipeline>,
    pub ops_f16_to_e4_soft: Retained<MtlComputePipeline>,
    pub gemm_f16_16x32: Retained<MtlComputePipeline>,
    pub gemm_f16_32x16: Retained<MtlComputePipeline>,
    pub quant_sg: Retained<MtlComputePipeline>,
    pub quant_tg: Retained<MtlComputePipeline>,
    pub gemm: [Retained<MtlComputePipeline>; 3],
    pub fused_block32: Retained<MtlComputePipeline>,
    pub fused_mlp_expert: Retained<MtlComputePipeline>,
    pub fused_norm_win_attn: Retained<MtlComputePipeline>,
    pub fused_glob_attn: Retained<MtlComputePipeline>,
}

pub(crate) struct MxInt8Kernels {
    pub quant: Retained<MtlComputePipeline>,
    pub gemm: [Retained<MtlComputePipeline>; 3],
}

pub(crate) struct ExactKernels {
    pub gemm_fp8: Retained<MtlComputePipeline>,
    pub gemm_f16: Retained<MtlComputePipeline>,
    pub win_attn: Retained<MtlComputePipeline>,
    pub glob_attn: Retained<MtlComputePipeline>,
}

pub(crate) struct OpsKernels {
    pub f32_to_f16: Retained<MtlComputePipeline>,
    pub downsample_fp8: Retained<MtlComputePipeline>,
    pub post_blend: Retained<MtlComputePipeline>,
    pub upsample_residual: Retained<MtlComputePipeline>,
    pub window_norm: Retained<MtlComputePipeline>,
    pub global_norm: Retained<MtlComputePipeline>,
    pub preprocess_proxy: Retained<MtlComputePipeline>,
    pub preprocess_frame: Retained<MtlComputePipeline>,
    pub composite_frame: Retained<MtlComputePipeline>,
}

pub(crate) struct Kernels {
    #[cfg(test)]
    pub lib: Retained<crate::metal::pipeline::MtlLibrary>,
    pub ops: OpsKernels,
    pub exact: ExactKernels,
    pub fast: Result<FastKernels, String>,
    pub int8: Result<Int8Kernels, String>,
    pub mxint8: Result<MxInt8Kernels, String>,
}

// SAFETY: Compiled Metal compute pipeline states and libraries are immutable and thread-safe.
unsafe impl Send for Kernels {}
unsafe impl Sync for Kernels {}

fn combined_msl_source() -> String {
    let mut s = String::with_capacity(96 * 1024);
    s.push_str(include_str!("nr_common.metal"));
    s.push('\n');
    s.push_str(include_str!("nr_ops.metal"));
    s.push('\n');
    s.push_str(include_str!("nr_exact.metal"));
    s.push('\n');
    s.push_str(include_str!("nr_fast.metal"));
    s.push('\n');
    s.push_str(include_str!("nr_int8.metal"));
    s
}

pub(crate) fn kernels() -> Result<&'static Kernels, String> {
    static SLOT: OnceLock<Result<Kernels, String>> = OnceLock::new();
    SLOT.get_or_init(|| {
        let src = combined_msl_source();
        // Force IEEE RNE and disable fast-math contraction so every f16 publication
        // stays exact even when PORT_METAL41=1 enables RTZ globally.
        let lib = crate::metal::pipeline::pso_cache()?
            .library_from_source_with_compile_opts(
                "port nr",
                &src,
                SourceCompileOptions { fast_math: false, rtz_fp_conversion: false },
            )
            .map_err(|e| format!("nr: compile MSL failed: {e}"))?;
        let mk = |name: &str, tg: [u32; 3]| {
            crate::metal::pipeline::compute_pipeline_from_function_tg(&lib, name, Some(tg))
                .map_err(|e| format!("nr: PSO {name}: {e}"))
        };
        let ops = OpsKernels {
            f32_to_f16: mk("nr_ops_f32_to_f16", [256, 1, 1])?,
            downsample_fp8: mk("nr_ops_downsample_fp8", [256, 1, 1])?,
            post_blend: mk("nr_ops_post_blend", [256, 1, 1])?,
            upsample_residual: mk("nr_ops_upsample_residual", [256, 1, 1])?,
            window_norm: mk("nr_window_normalize", [256, 1, 1])?,
            global_norm: mk("nr_global_normalize", [256, 1, 1])?,
            preprocess_proxy: mk("nr_preprocess_proxy", [8, 8, 1])?,
            preprocess_frame: mk("nr_preprocess_frame", [8, 8, 1])?,
            composite_frame: mk("nr_composite_frame", [8, 8, 1])?,
        };
        let exact = ExactKernels {
            gemm_fp8: mk("nr_gemm_fp8_exact", [16, 16, 1])?,
            gemm_f16: mk("nr_gemm_f16_exact", [16, 16, 1])?,
            win_attn: mk("nr_window_attend_exact", [128, 1, 1])?,
            glob_attn: mk("nr_global_attend_exact", [128, 1, 1])?,
        };
        let names = lib.functionNames();
        let has_fn = |n: &str| names.containsObject(&NSString::from_str(n));
        let fast = if has_fn("nr_gemm_fp8_fast_plain_64x32") {
            (|| -> Result<FastKernels, String> {
                Ok(FastKernels {
                    gemm_plain: [
                        mk("nr_gemm_fp8_fast_plain_64x32", [128, 1, 1])?,
                        mk("nr_gemm_fp8_fast_plain_64x64", [128, 1, 1])?,
                        mk("nr_gemm_fp8_fast_plain_32x64", [128, 1, 1])?,
                    ],
                    gemm_epi: [
                        mk("nr_gemm_fp8_fast_epi_64x32", [128, 1, 1])?,
                        mk("nr_gemm_fp8_fast_epi_64x64", [128, 1, 1])?,
                        mk("nr_gemm_fp8_fast_epi_32x64", [128, 1, 1])?,
                    ],
                    gemm_f16_16x32: mk("nr_gemm_f16_fast_16x32", [128, 1, 1])?,
                    gemm_f16_32x16: mk("nr_gemm_f16_fast_32x16", [128, 1, 1])?,
                    fused_block32: mk("nr_fused_block32_fast", [128, 1, 1])?,
                    fused_mlp_expert: mk("nr_fused_mlp_expert_fast", [128, 1, 1])?,
                    fused_mlp_s512: mk("nr_fused_mlp_s512_fast", [128, 1, 1])?,
                    fused_norm_win_attn: mk("nr_fused_norm_winattn_fast", [128, 1, 1])?,
                    glob_norm: mk("nr_global_normalize_fast", [128, 1, 1])?,
                    glob_attn: mk("nr_global_attend_fast", [128, 1, 1])?,
                    ops_downsample: mk("nr_ops_downsample_fp8_fast", [8, 4, 4])?,
                    ops_post_blend: mk("nr_ops_post_blend_fast", [8, 4, 4])?,
                    ops_upsample_res: mk("nr_ops_upsample_residual_fast", [8, 4, 4])?,
                })
            })()
        } else {
            Err("nr: fast MPP FP8 E4M3 kernels require Metal 4.1 (macOS/iOS 27+)".into())
        };
        let int8 = if has_fn("nr_gemm_i8_64x32") {
            (|| -> Result<Int8Kernels, String> {
                Ok(Int8Kernels {
                    ops_f32_to_f16_fast: mk("nr_ops_f32_to_f16_fast", [256, 1, 1])?,
                    ops_downsample_f16: mk("nr_ops_downsample_f16", [8, 4, 4])?,
                    ops_post_blend_f16: mk("nr_ops_post_blend_f16", [8, 4, 4])?,
                    ops_upsample_res_f16: mk("nr_ops_upsample_residual_f16", [8, 4, 4])?,
                    ops_f16_to_e4_soft: mk("nr_ops_f16_to_e4_soft", [256, 1, 1])?,
                    gemm_f16_16x32: mk("nr_gemm_f16_m4_16x32", [128, 1, 1])?,
                    gemm_f16_32x16: mk("nr_gemm_f16_m4_32x16", [128, 1, 1])?,
                    quant_sg: mk("nr_quant_f16_to_i8_sg", [128, 1, 1])?,
                    quant_tg: mk("nr_quant_f16_to_i8_tg", [128, 1, 1])?,
                    gemm: [
                        mk("nr_gemm_i8_64x32", [128, 1, 1])?,
                        mk("nr_gemm_i8_64x64", [128, 1, 1])?,
                        mk("nr_gemm_i8_32x64", [128, 1, 1])?,
                    ],
                    fused_block32: mk("nr_fused_block32_i8", [128, 1, 1])?,
                    fused_mlp_expert: mk("nr_fused_mlp_expert_i8", [128, 1, 1])?,
                    fused_norm_win_attn: mk("nr_fused_norm_winattn_i8", [128, 1, 1])?,
                    fused_glob_attn: mk("nr_fused_global_attn_i8", [128, 1, 1])?,
                })
            })()
        } else {
            Err("nr: INT8 MPP kernels require Metal 4.0+ TensorOps (macOS/iOS 26+)".into())
        };
        let mxint8 = if has_fn("nr_gemm_mxi8_64x32") {
            (|| -> Result<MxInt8Kernels, String> {
                Ok(MxInt8Kernels {
                    quant: mk("nr_quant_f16_to_mxi8", [128, 1, 1])?,
                    gemm: [
                        mk("nr_gemm_mxi8_64x32", [128, 1, 1])?,
                        mk("nr_gemm_mxi8_64x64", [128, 1, 1])?,
                        mk("nr_gemm_mxi8_32x64", [128, 1, 1])?,
                    ],
                })
            })()
        } else {
            Err("nr: MXINT8 block-scaled kernels require Metal 4.1 multiplane tensors (macOS/iOS 27.3+)".into())
        };
        Ok(Kernels {
            #[cfg(test)]
            lib,
            ops,
            exact,
            fast,
            int8,
            mxint8,
        })
    })
    .as_ref()
    .map_err(Clone::clone)
}

impl Kernels {
    pub(crate) fn check_precision(&self, p: NrPrecision) -> Result<(), String> {
        match p {
            NrPrecision::Exact => Ok(()),
            NrPrecision::Fast => {
                self.fast.as_ref().map_err(|e| format!("{e} (set PORT_NR_PRECISION=int8 or exact)"))?;
                self.int8.as_ref().map_err(Clone::clone)?;
                Ok(())
            }
            NrPrecision::Int8 => self.int8.as_ref().map(|_| ()).map_err(Clone::clone),
            NrPrecision::MxInt8 => {
                self.int8.as_ref().map_err(Clone::clone)?;
                self.mxint8.as_ref().map(|_| ()).map_err(Clone::clone)
            }
        }
    }

    pub(crate) fn pso(&self, id: PsoId) -> Result<&MtlComputePipeline, String> {
        match id {
            PsoId::OpsF32ToF16 => Ok(&self.ops.f32_to_f16),
            PsoId::OpsDownsampleFp8 => Ok(&self.ops.downsample_fp8),
            PsoId::OpsPostBlend => Ok(&self.ops.post_blend),
            PsoId::OpsUpsampleResidual => Ok(&self.ops.upsample_residual),
            PsoId::WindowNorm => Ok(&self.ops.window_norm),
            PsoId::GlobalNorm => Ok(&self.ops.global_norm),
            PsoId::ExactGemmFp8 => Ok(&self.exact.gemm_fp8),
            PsoId::ExactGemmF16 => Ok(&self.exact.gemm_f16),
            PsoId::ExactWinAttn => Ok(&self.exact.win_attn),
            PsoId::ExactGlobAttn => Ok(&self.exact.glob_attn),
            PsoId::FastGemmFp8Plain(i) => self.fast.as_ref().map(|f| &*f.gemm_plain[i]).map_err(Clone::clone),
            PsoId::FastGemmFp8Epi(i) => self.fast.as_ref().map(|f| &*f.gemm_epi[i]).map_err(Clone::clone),
            PsoId::FastGemmF16_16x32 => self.fast.as_ref().map(|f| &*f.gemm_f16_16x32).map_err(Clone::clone),
            PsoId::FastGemmF16_32x16 => self.fast.as_ref().map(|f| &*f.gemm_f16_32x16).map_err(Clone::clone),
            PsoId::FastFusedBlock32 => self.fast.as_ref().map(|f| &*f.fused_block32).map_err(Clone::clone),
            PsoId::FastFusedMlpExpert => self.fast.as_ref().map(|f| &*f.fused_mlp_expert).map_err(Clone::clone),
            PsoId::FastFusedMlpS512 => self.fast.as_ref().map(|f| &*f.fused_mlp_s512).map_err(Clone::clone),
            PsoId::FastFusedNormWinAttn => self.fast.as_ref().map(|f| &*f.fused_norm_win_attn).map_err(Clone::clone),
            PsoId::FastGlobNorm => self.fast.as_ref().map(|f| &*f.glob_norm).map_err(Clone::clone),
            PsoId::FastGlobAttn => self.fast.as_ref().map(|f| &*f.glob_attn).map_err(Clone::clone),
            PsoId::FastOpsDownsampleFp8 => self.fast.as_ref().map(|f| &*f.ops_downsample).map_err(Clone::clone),
            PsoId::FastOpsPostBlend => self.fast.as_ref().map(|f| &*f.ops_post_blend).map_err(Clone::clone),
            PsoId::FastOpsUpsampleResidual => self.fast.as_ref().map(|f| &*f.ops_upsample_res).map_err(Clone::clone),
            PsoId::OpsF32ToF16Fast => self.int8.as_ref().map(|f| &*f.ops_f32_to_f16_fast).map_err(Clone::clone),
            PsoId::OpsDownsampleF16 => self.int8.as_ref().map(|f| &*f.ops_downsample_f16).map_err(Clone::clone),
            PsoId::OpsPostBlendF16 => self.int8.as_ref().map(|f| &*f.ops_post_blend_f16).map_err(Clone::clone),
            PsoId::OpsUpsampleResidualF16 => self.int8.as_ref().map(|f| &*f.ops_upsample_res_f16).map_err(Clone::clone),
            PsoId::OpsF16ToE4Soft => self.int8.as_ref().map(|f| &*f.ops_f16_to_e4_soft).map_err(Clone::clone),
            PsoId::GemmF16M4_16x32 => self.int8.as_ref().map(|f| &*f.gemm_f16_16x32).map_err(Clone::clone),
            PsoId::GemmF16M4_32x16 => self.int8.as_ref().map(|f| &*f.gemm_f16_32x16).map_err(Clone::clone),
            PsoId::QuantI8Sg => self.int8.as_ref().map(|f| &*f.quant_sg).map_err(Clone::clone),
            PsoId::QuantI8Tg => self.int8.as_ref().map(|f| &*f.quant_tg).map_err(Clone::clone),
            PsoId::GemmI8(i) => self.int8.as_ref().map(|f| &*f.gemm[i]).map_err(Clone::clone),
            PsoId::FusedBlock32I8 => self.int8.as_ref().map(|f| &*f.fused_block32).map_err(Clone::clone),
            PsoId::FusedMlpExpertI8 => self.int8.as_ref().map(|f| &*f.fused_mlp_expert).map_err(Clone::clone),
            PsoId::FusedNormWinAttnI8 => self.int8.as_ref().map(|f| &*f.fused_norm_win_attn).map_err(Clone::clone),
            PsoId::FusedGlobAttnI8 => self.int8.as_ref().map(|f| &*f.fused_glob_attn).map_err(Clone::clone),
            PsoId::QuantMxI8 => self.mxint8.as_ref().map(|f| &*f.quant).map_err(Clone::clone),
            PsoId::GemmMxI8(i) => self.mxint8.as_ref().map(|f| &*f.gemm[i]).map_err(Clone::clone),
        }
    }
}

struct PoolSlot {
    buf: Option<SendBuf>,
    gpu_va: u64,
    bytes: usize,
    in_use: bool,
}

/// Lifetime-aliased pool of private GPU activation buffers (best-fit reuse).
#[derive(Default)]
pub(crate) struct ActivationPool {
    slots: Vec<PoolSlot>,
    live_bytes: usize,
    peak_live_bytes: usize,
}

impl Drop for ActivationPool {
    fn drop(&mut self) {
        self.clear();
    }
}

impl ActivationPool {
    pub fn clear(&mut self) {
        for mut s in self.slots.drain(..) {
            if let Some(b) = s.buf.take() {
                crate::metal::queue::defer_release_all(DeferredBuf(b));
            }
        }
        self.live_bytes = 0;
    }

    pub fn acquire(&mut self, bytes: usize) -> Result<usize, String> {
        let want = ((bytes.max(256)) + 4095) & !4095;
        let mut best: Option<(usize, usize)> = None;
        for (i, s) in self.slots.iter().enumerate() {
            if !s.in_use && s.bytes >= want {
                if best.is_none_or(|(_, b)| s.bytes < b) {
                    best = Some((i, s.bytes));
                }
            }
        }
        let idx = if let Some((i, _)) = best {
            i
        } else {
            let dev = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
            let buf = dev
                .dev
                .newBufferWithLength_options(want, MTLResourceOptions::StorageModePrivate)
                .ok_or_else(|| format!("nr: failed to allocate {want} B activation buffer"))?;
            buf.setLabel(Some(&NSString::from_str("port_nr_act")));
            dev.add_resident(ProtocolObject::from_ref(&*buf));
            let gpu_va = buf.gpuAddress();
            self.slots.push(PoolSlot { buf: Some(SendBuf(buf)), gpu_va, bytes: want, in_use: false });
            self.slots.len() - 1
        };
        self.slots[idx].in_use = true;
        self.live_bytes += self.slots[idx].bytes;
        self.peak_live_bytes = self.peak_live_bytes.max(self.live_bytes);
        Ok(idx)
    }

    pub fn release(&mut self, idx: usize) {
        if let Some(s) = self.slots.get_mut(idx) {
            if s.in_use {
                s.in_use = false;
                self.live_bytes = self.live_bytes.saturating_sub(s.bytes);
            }
        }
    }

    #[inline]
    pub fn va(&self, idx: usize) -> u64 {
        self.slots[idx].gpu_va
    }

    #[inline]
    pub fn buffer(&self, idx: usize) -> &MtlBuf {
        &self.slots[idx].buf.as_ref().unwrap().0
    }

    pub fn total_allocated_bytes(&self) -> usize {
        self.slots.iter().map(|s| s.bytes).sum()
    }

    pub fn peak_live_bytes(&self) -> usize {
        self.peak_live_bytes
    }

    pub fn in_use_count(&self) -> usize {
        self.slots.iter().filter(|s| s.in_use).count()
    }
}

#[derive(Clone, Copy)]
struct Act {
    slot: usize,
    va: u64,
    rows: u32,
    channels: u32,
    format: Format,
}

impl Act {
    fn valid_bytes(self) -> usize {
        (self.rows as usize) * (self.channels as usize) * self.format.bytes()
    }
}

#[derive(Default)]
pub(crate) struct ParamSlab {
    pub bytes: Vec<u8>,
}

impl ParamSlab {
    pub fn push<T: Copy>(&mut self, val: &T) -> u64 {
        let sz = std::mem::size_of::<T>();
        debug_assert!(sz <= PARAM_STRIDE);
        let off = self.bytes.len();
        self.bytes.resize(off + PARAM_STRIDE, 0);
        // SAFETY: `val` is a `#[repr(C)]` POD `Copy` struct with no padding invariants violated.
        let src = unsafe { std::slice::from_raw_parts(val as *const T as *const u8, sz) };
        self.bytes[off..off + sz].copy_from_slice(src);
        off as u64
    }
}

pub(crate) enum RecordedOp {
    Dispatch {
        pso: PsoId,
        param_off: u64,
        grid: MTLSize,
        tg: MTLSize,
    },
    CopyBoundary {
        capture_idx: usize,
        src_slot: usize,
        valid_bytes: usize,
    },
}

pub(crate) struct CapturedBoundary {
    pub name: String,
    pub valid_bytes: usize,
    buf: Option<SendBuf>,
}

impl Drop for CapturedBoundary {
    fn drop(&mut self) {
        if let Some(b) = self.buf.take() {
            crate::metal::queue::defer_release_all(DeferredBuf(b));
        }
    }
}

impl CapturedBoundary {
    pub fn read_bytes(&self) -> Vec<u8> {
        let b = &self.buf.as_ref().unwrap().0;
        let ptr = b.contents().as_ptr() as *const u8;
        // SAFETY: caller waits for GPU completion before reading shared buffer.
        unsafe { std::slice::from_raw_parts(ptr, self.valid_bytes) }.to_vec()
    }
}

pub(crate) struct GraphPlan {
    pub dispatches: u32,
    pub ops: Vec<RecordedOp>,
    pub slab: ParamSlab,
    pub captures: Vec<CapturedBoundary>,
}

#[inline]
fn split_grid(total: u32) -> (usize, usize) {
    if total <= 65_535 {
        (total.max(1) as usize, 1)
    } else {
        (65_535, total.div_ceil(65_535) as usize)
    }
}

#[inline]
pub(crate) fn select_mpp_tile(rows: u32, n: u32) -> (usize, u32, u32) {
    // 0 = 64x32, 1 = 64x64, 2 = 32x64
    if n % 64 != 0 {
        (0, 64, 32)
    } else if rows <= 256 {
        (2, 32, 64)
    } else {
        (1, 64, 64)
    }
}

struct Recorder<'a> {
    pool: &'a mut ActivationPool,
    precision: NrPrecision,
    quant: Option<&'a QuantizedBank>,
    capture_boundaries: bool,
    ops: Vec<RecordedOp>,
    slab: ParamSlab,
    captures: Vec<CapturedBoundary>,
    dispatches: u32,
    window_phases: [u32; 6], // 0..=4 are levels 0..=4, 5 is full-res level
}

const FULL_LEVEL: usize = 5;

impl<'a> Recorder<'a> {
    fn alloc(&mut self, rows: u32, channels: u32, format: Format) -> Result<Act, String> {
        let alloc_rows = align_rows(rows) as usize;
        let bytes = alloc_rows * (channels as usize) * format.bytes();
        let slot = self.pool.acquire(bytes)?;
        let va = self.pool.va(slot);
        Ok(Act { slot, va, rows, channels, format })
    }

    fn alloc_raw(&mut self, bytes: usize) -> Result<(usize, u64), String> {
        let slot = self.pool.acquire(bytes.max(16))?;
        Ok((slot, self.pool.va(slot)))
    }

    fn free(&mut self, act: Act) {
        self.pool.release(act.slot);
    }

    fn take_phase(&mut self, level_idx: usize) -> u32 {
        let p = self.window_phases[level_idx];
        self.window_phases[level_idx] = p + 1;
        p
    }

    fn emit(&mut self, pso: PsoId, param_off: u64, grid: MTLSize, tg: MTLSize) {
        self.ops.push(RecordedOp::Dispatch { pso, param_off, grid, tg });
        self.dispatches += 1;
    }

    fn capture(&mut self, name: String, act: Act) -> Result<(), String> {
        if !self.capture_boundaries {
            return Ok(());
        }
        let mut temp_e4: Option<Act> = None;
        let src_act = if act.format == Format::F16 {
            let tmp = self.alloc(act.rows, act.channels, Format::E4)?;
            let count = act.rows * act.channels;
            let p = NrOpsParams { in16_va: act.va, out8_va: tmp.va, count, ..Default::default() };
            let off = self.slab.push(&p);
            let (gx, gy) = split_grid(count.div_ceil(256));
            self.emit(
                PsoId::OpsF16ToE4Soft,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 256, height: 1, depth: 1 },
            );
            temp_e4 = Some(tmp);
            tmp
        } else {
            act
        };
        let dev = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
        let vb = src_act.valid_bytes();
        let buf = dev
            .dev
            .newBufferWithLength_options(vb.max(16), MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| format!("nr: failed to allocate {vb} B capture buffer for {name}"))?;
        buf.setLabel(Some(&NSString::from_str("port_nr_capture")));
        dev.add_resident(ProtocolObject::from_ref(&*buf));
        let capture_idx = self.captures.len();
        self.captures.push(CapturedBoundary {
            name,
            valid_bytes: vb,
            buf: Some(SendBuf(buf)),
        });
        self.ops.push(RecordedOp::CopyBoundary { capture_idx, src_slot: src_act.slot, valid_bytes: vb });
        if let Some(tmp) = temp_e4 {
            self.free(tmp);
        }
        Ok(())
    }

    fn f32_to_f16(&mut self, src_va: u64, dst: Act) {
        let count = dst.rows * dst.channels;
        let p = NrOpsParams {
            in32_va: src_va,
            out16_va: dst.va,
            count,
            channels: dst.channels,
            ..Default::default()
        };
        let off = self.slab.push(&p);
        if self.precision == NrPrecision::Exact {
            let (gx, gy) = split_grid(count.div_ceil(256));
            self.emit(
                PsoId::OpsF32ToF16,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 256, height: 1, depth: 1 },
            );
        } else {
            let (gx, gy) = split_grid((count / 4).div_ceil(256));
            self.emit(
                PsoId::OpsF32ToF16Fast,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 256, height: 1, depth: 1 },
            );
        }
    }

    fn emit_ops_3d(&mut self, pso: PsoId, off: u64, channels: u32, out_w: u32, out_h: u32) {
        let ch4 = channels >> 2;
        self.emit(
            pso,
            off,
            MTLSize {
                width: ch4.div_ceil(8).max(1) as usize,
                height: out_w.div_ceil(4).max(1) as usize,
                depth: out_h.div_ceil(4).max(1) as usize,
            },
            MTLSize { width: 8, height: 4, depth: 4 },
        );
    }

    fn downsample_fp8(&mut self, src: Act, dst: Act, in_lv: Level, out_lv: Level) {
        let count = dst.rows * dst.channels;
        let p = NrOpsParams {
            in16_va: src.va,
            out8_va: dst.va,
            count,
            channels: dst.channels,
            in_w: in_lv.width,
            in_h: in_lv.height,
            out_w: out_lv.width,
            out_h: out_lv.height,
            ..Default::default()
        };
        let off = self.slab.push(&p);
        if self.precision == NrPrecision::Fast {
            self.emit_ops_3d(PsoId::FastOpsDownsampleFp8, off, dst.channels, out_lv.width, out_lv.height);
        } else {
            let (gx, gy) = split_grid(count.div_ceil(256));
            self.emit(
                PsoId::OpsDownsampleFp8,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 256, height: 1, depth: 1 },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn upsample_residual(
        &mut self,
        proj: Act,
        skip: Act,
        scale_va: u64,
        out_e4: Act,
        out_f16: Option<Act>,
        low: Level,
        high: Level,
    ) {
        let count = out_e4.rows * out_e4.channels;
        let p = NrOpsParams {
            in16_va: proj.va,
            skip8_va: skip.va,
            aux_a_va: scale_va,
            out8_va: out_e4.va,
            out16_va: out_f16.map_or(0, |a| a.va),
            count,
            channels: out_e4.channels,
            in_w: low.width,
            in_h: low.height,
            out_w: high.width,
            out_h: high.height,
            dual: u32::from(out_f16.is_some()),
            ..Default::default()
        };
        let off = self.slab.push(&p);
        if self.precision == NrPrecision::Fast {
            self.emit_ops_3d(PsoId::FastOpsUpsampleResidual, off, out_e4.channels, high.width, high.height);
        } else {
            let (gx, gy) = split_grid(count.div_ceil(256));
            self.emit(
                PsoId::OpsUpsampleResidual,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 256, height: 1, depth: 1 },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn post_blend(
        &mut self,
        low: Act,
        adapter: Act,
        scale_a_va: u64,
        scale_b_va: u64,
        out_f16: Act,
        out_e4: Act,
        low_lv: Level,
        full_lv: Level,
    ) {
        let count = out_e4.rows * out_e4.channels;
        let p = NrOpsParams {
            in8_va: low.va,
            skip8_va: adapter.va,
            aux_a_va: scale_a_va,
            aux_b_va: scale_b_va,
            out8_va: out_e4.va,
            out16_va: out_f16.va,
            count,
            channels: out_e4.channels,
            in_w: low_lv.width,
            in_h: low_lv.height,
            out_w: full_lv.width,
            out_h: full_lv.height,
            dual: 1,
            ..Default::default()
        };
        let off = self.slab.push(&p);
        if self.precision == NrPrecision::Fast {
            self.emit_ops_3d(PsoId::FastOpsPostBlend, off, out_e4.channels, full_lv.width, full_lv.height);
        } else {
            let (gx, gy) = split_grid(count.div_ceil(256));
            self.emit(
                PsoId::OpsPostBlend,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 256, height: 1, depth: 1 },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn gemm_fp8(
        &mut self,
        input: Act,
        weights_va: u64,
        k: u32,
        n: u32,
        batches: u32,
        broadcast: bool,
        partition: u32,
        silu: bool,
        residual: Option<Act>,
        scale_va: Option<u64>,
        out_f16: Option<Act>,
        out_e4: Option<Act>,
    ) {
        let out_ref = out_f16.or(out_e4).expect("gemm_fp8 needs at least one output");
        let mut flags = 0u32;
        if silu {
            flags |= F_SILU;
        }
        if broadcast {
            flags |= F_BROADCAST_INPUT;
        }
        match (out_f16, out_e4) {
            (None, Some(_)) => flags |= F_QUANTIZE,
            (Some(_), Some(_)) => flags |= F_DUAL,
            (Some(_), None) => {}
            (None, None) => unreachable!(),
        }
        let res_va = if let Some(r) = residual {
            flags |= F_RESIDUAL;
            if r.format == Format::E4 {
                flags |= F_RESIDUAL_E4;
            }
            if scale_va.is_some() {
                flags |= F_SCALE_RESIDUAL;
            }
            r.va
        } else {
            0
        };
        let p = NrGemmFp8Params {
            a_va: input.va,
            b_va: weights_va,
            out_f16_va: out_f16.map_or(0, |a| a.va),
            out_e4_va: out_e4.map_or(0, |a| a.va),
            res_va,
            aux_va: scale_va.unwrap_or(0),
            rows: input.rows,
            k,
            n,
            input_stride: input.channels,
            output_stride: out_ref.channels,
            batches,
            partition,
            flags,
            _pad0: 0,
            _pad1: 0,
        };
        let off = self.slab.push(&p);
        match self.precision {
            NrPrecision::Exact => {
                let col_groups = n.div_ceil(16);
                let (gy, gz) = split_grid(input.rows.div_ceil(16));
                self.emit(
                    PsoId::ExactGemmFp8,
                    off,
                    MTLSize { width: (batches * col_groups) as usize, height: gy, depth: gz },
                    MTLSize { width: 16, height: 16, depth: 1 },
                );
            }
            NrPrecision::Fast => {
                let (tidx, bm, bn) = select_mpp_tile(input.rows, n);
                let col_groups = n.div_ceil(bn);
                let (gy, gz) = split_grid(input.rows.div_ceil(bm));
                let is_plain = out_f16.is_some()
                    && out_e4.is_none()
                    && residual.is_none()
                    && !silu;
                let pso = if is_plain {
                    PsoId::FastGemmFp8Plain(tidx)
                } else {
                    PsoId::FastGemmFp8Epi(tidx)
                };
                self.emit(
                    pso,
                    off,
                    MTLSize { width: (batches * col_groups) as usize, height: gy, depth: gz },
                    MTLSize { width: 128, height: 1, depth: 1 },
                );
            }
            NrPrecision::Int8 | NrPrecision::MxInt8 => unreachable!("use gemm_quant"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn gemm_f16(
        &mut self,
        input: Act,
        weights_va: u64,
        k: u32,
        n: u32,
        padded_n: u32,
        out_va: u64,
        out_e4_va: u64,
        flags: u32,
    ) {
        let p = NrGemmF16Params {
            a_va: input.va,
            b_va: weights_va,
            out_va,
            out_e4_va,
            rows: input.rows,
            k,
            n,
            padded_n,
            flags,
            _pad0: 0,
        };
        let off = self.slab.push(&p);
        match self.precision {
            NrPrecision::Exact => {
                let (gy, gz) = split_grid(input.rows.div_ceil(16));
                self.emit(
                    PsoId::ExactGemmF16,
                    off,
                    MTLSize { width: n.div_ceil(16) as usize, height: gy, depth: gz },
                    MTLSize { width: 16, height: 16, depth: 1 },
                );
            }
            NrPrecision::Fast => {
                let (pso, bn) = if k == 16 && padded_n == 32 {
                    (PsoId::FastGemmF16_16x32, 32u32)
                } else {
                    (PsoId::FastGemmF16_32x16, 16u32)
                };
                let (gy, gz) = split_grid(input.rows.div_ceil(64));
                self.emit(
                    pso,
                    off,
                    MTLSize { width: n.div_ceil(bn) as usize, height: gy, depth: gz },
                    MTLSize { width: 128, height: 1, depth: 1 },
                );
            }
            NrPrecision::Int8 | NrPrecision::MxInt8 => {
                let (pso, bn) = if k == 16 && padded_n == 32 {
                    (PsoId::GemmF16M4_16x32, 32u32)
                } else {
                    (PsoId::GemmF16M4_32x16, 16u32)
                };
                let (gy, gz) = split_grid(input.rows.div_ceil(64));
                self.emit(
                    pso,
                    off,
                    MTLSize { width: n.div_ceil(bn) as usize, height: gy, depth: gz },
                    MTLSize { width: 128, height: 1, depth: 1 },
                );
            }
        }
    }

    fn window_norm(&mut self, qkv: Act, scale_va: u64, out: Act, heads: u32, channels: u32) {
        let p = NrNormParams {
            qkv_va: qkv.va,
            scale_va,
            out_va: out.va,
            tokens: qkv.rows,
            padded_tokens: qkv.rows,
            heads,
            channels,
        };
        let off = self.slab.push(&p);
        let (gx, gy) = split_grid((qkv.rows * heads).div_ceil(256));
        self.emit(
            PsoId::WindowNorm,
            off,
            MTLSize { width: gx, height: gy, depth: 1 },
            MTLSize { width: 256, height: 1, depth: 1 },
        );
    }

    fn window_attend(
        &mut self,
        norm: Act,
        prior_va: u64,
        out: Act,
        lv: Level,
        channels: u32,
        heads: u32,
        phase: u32,
    ) {
        let (shift_x, shift_y) = window_phase(phase);
        let windows_x = (lv.width + shift_x).div_ceil(8);
        let windows_y = (lv.height + shift_y).div_ceil(8);
        let window_count = windows_x * windows_y;
        let p = NrWinAttnParams {
            qkv_va: norm.va,
            prior_va,
            out_va: out.va,
            width: lv.width,
            height: lv.height,
            channels,
            heads,
            shift_x,
            shift_y,
            windows_x,
            window_count,
        };
        let off = self.slab.push(&p);
        let (gy, gz) = split_grid(window_count);
        let pso = PsoId::ExactWinAttn;
        self.emit(
            pso,
            off,
            MTLSize { width: heads as usize, height: gy, depth: gz },
            MTLSize { width: 128, height: 1, depth: 1 },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn fused_norm_window_attend(
        &mut self,
        pso: PsoId,
        qkv: Act,
        scale_va: u64,
        prior_va: u64,
        out: Act,
        lv: Level,
        channels: u32,
        heads: u32,
        phase: u32,
    ) {
        let (shift_x, shift_y) = window_phase(phase);
        let windows_x = (lv.width + shift_x).div_ceil(8);
        let windows_y = (lv.height + shift_y).div_ceil(8);
        let window_count = windows_x * windows_y;
        let p = NrFusedWinAttnParams {
            qkv_va: qkv.va,
            scale_va,
            prior_va,
            out_va: out.va,
            width: lv.width,
            height: lv.height,
            channels,
            heads,
            shift_x,
            shift_y,
            windows_x,
            window_count,
        };
        let off = self.slab.push(&p);
        let (gy, gz) = split_grid(window_count);
        self.emit(
            pso,
            off,
            MTLSize { width: heads as usize, height: gy, depth: gz },
            MTLSize { width: 128, height: 1, depth: 1 },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_fused_block(
        &mut self,
        state: Act,
        bw: FusedBlockWeights,
        lv: Level,
        phase: u32,
        ffn_skip_override: Option<Act>,
        want_e4: bool,
        want_f16: bool,
    ) -> Result<(Option<Act>, Option<Act>), String> {
        let rows = lv.rows();
        let ch = bw.channels;
        let residual = ffn_skip_override.unwrap_or(state);
        let is_expert = bw.expert_count > 0;

        // Fast C=32 path: collapse all 6 dispatches into one 16 KB TG fused Swin block.
        if self.precision == NrPrecision::Fast && !is_expert {
            let out_e4 = if want_e4 { Some(self.alloc(rows, ch, Format::E4)?) } else { None };
            let out_f16 = if want_f16 { Some(self.alloc(rows, ch, Format::F16)?) } else { None };
            let (shift_x, shift_y) = window_phase(phase);
            let windows_x = (lv.width + shift_x).div_ceil(8);
            let windows_y = (lv.height + shift_y).div_ceil(8);
            let window_count = windows_x * windows_y;
            let mut flags = 0u32;
            if residual.format == Format::F16 {
                flags |= FB_SKIP_F16;
            }
            if out_e4.is_some() {
                flags |= FB_OUT_E4;
            }
            if out_f16.is_some() {
                flags |= FB_OUT_F16;
            }
            let p = NrFusedBlock32Params {
                in_va: state.va,
                skip_va: residual.va,
                w1_va: bw.w1_va,
                w2_va: bw.w2_va,
                qkv_va: bw.qkv_va,
                proj_va: bw.proj_va,
                ffn_skip_va: bw.ffn_skip_scale_va,
                attn_skip_va: bw.attn_skip_scale_va,
                attn_scale_va: bw.attn_scale_va,
                prior_va: bw.prior_va,
                out_e4_va: out_e4.map_or(0, |a| a.va),
                out_f16_va: out_f16.map_or(0, |a| a.va),
                width: lv.width,
                height: lv.height,
                shift_x,
                shift_y,
                windows_x,
                window_count,
                flags,
                ..Default::default()
            };
            let off = self.slab.push(&p);
            let (gx, gy) = split_grid(window_count);
            self.emit(
                PsoId::FastFusedBlock32,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
            return Ok((out_e4, out_f16));
        }

        let ffn_f16 = if !is_expert { Some(self.alloc(rows, ch, Format::F16)?) } else { None };
        let ffn_e4 = self.alloc(rows, ch, Format::E4)?;

        if is_expert {
            let e = bw.expert_count;
            let ffn_narrow = self.alloc(rows, ch, Format::E4)?;
            if self.precision == NrPrecision::Fast {
                let p = NrFusedMlpParams {
                    in_va: state.va,
                    w1_va: bw.w1_va,
                    w2_va: bw.w2_va,
                    out_va: ffn_narrow.va,
                    rows,
                    k: ch,
                    hidden: 128,
                    n: 32,
                    input_stride: ch,
                    output_stride: ch,
                    batches: e,
                    ..Default::default()
                };
                let off = self.slab.push(&p);
                let (gy, gz) = split_grid(rows.div_ceil(64));
                self.emit(
                    PsoId::FastFusedMlpExpert,
                    off,
                    MTLSize { width: e as usize, height: gy, depth: gz },
                    MTLSize { width: 128, height: 1, depth: 1 },
                );
            } else {
                let ffn_mid = self.alloc(rows, e * 128, Format::E4)?;
                self.gemm_fp8(state, bw.w1_va, ch, 128, e, true, 0, true, None, None, None, Some(ffn_mid));
                self.gemm_fp8(ffn_mid, bw.w2_va, 128, 32, e, false, 0, false, None, None, None, Some(ffn_narrow));
                self.free(ffn_mid);
            }
            self.gemm_fp8(
                ffn_narrow,
                bw.w3_va,
                ch,
                ch,
                1,
                false,
                0,
                false,
                Some(residual),
                Some(bw.ffn_skip_scale_va),
                None,
                Some(ffn_e4),
            );
            self.free(ffn_narrow);
        } else {
            let ffn_mid = self.alloc(rows, 128, Format::E4)?;
            self.gemm_fp8(state, bw.w1_va, ch, 128, 1, false, 0, true, None, None, None, Some(ffn_mid));
            self.gemm_fp8(
                ffn_mid,
                bw.w2_va,
                128,
                ch,
                1,
                false,
                0,
                false,
                Some(residual),
                Some(bw.ffn_skip_scale_va),
                ffn_f16,
                Some(ffn_e4),
            );
            self.free(ffn_mid);
        }

        let qkv = self.alloc(rows, ch * 3, Format::F16)?;
        self.gemm_fp8(ffn_e4, bw.qkv_va, ch, ch * 3, 1, false, 0, false, None, None, Some(qkv), None);
        let attended = self.alloc(rows, ch, Format::E4)?;
        if self.precision == NrPrecision::Fast {
            self.fused_norm_window_attend(
                PsoId::FastFusedNormWinAttn,
                qkv,
                bw.attn_scale_va,
                bw.prior_va,
                attended,
                lv,
                ch,
                bw.heads,
                phase,
            );
            self.free(qkv);
        } else {
            let norm = self.alloc(rows, ch * 3, Format::E4)?;
            self.window_norm(qkv, bw.attn_scale_va, norm, bw.heads, ch);
            self.free(qkv);
            self.window_attend(norm, bw.prior_va, attended, lv, ch, bw.heads, phase);
            self.free(norm);
        }

        let attn_skip = if is_expert { ffn_e4 } else { ffn_f16.unwrap() };
        let out_e4 = if want_e4 { Some(self.alloc(rows, ch, Format::E4)?) } else { None };
        let out_f16 = if want_f16 { Some(self.alloc(rows, ch, Format::F16)?) } else { None };
        self.gemm_fp8(
            attended,
            bw.proj_va,
            ch,
            ch,
            1,
            false,
            0,
            false,
            Some(attn_skip),
            Some(bw.attn_skip_scale_va),
            out_f16,
            out_e4,
        );
        self.free(attended);
        self.free(ffn_e4);
        if let Some(f) = ffn_f16 {
            self.free(f);
        }
        Ok((out_e4, out_f16))
    }

    fn encode_split_block(
        &mut self,
        state: Act,
        sw: Split512Weights,
        lv: Level,
        phase: u32,
        want_f16: bool,
    ) -> Result<(Act, Option<Act>), String> {
        let rows = lv.rows();
        let ch = 512u32;
        let branch = self.alloc(rows, 512, Format::E4)?;
        self.gemm_fp8(state, sw.w1_va, 512, 512, 1, false, 0, false, None, None, None, Some(branch));
        let layer0 = self.alloc(rows, 512, Format::E4)?;
        if self.precision == NrPrecision::Fast {
            let p = NrFusedMlpParams {
                in_va: branch.va,
                w1_va: sw.w2_va,
                w2_va: sw.w3_va,
                out_va: layer0.va,
                rows,
                k: 64,
                hidden: 256,
                n: 64,
                input_stride: 512,
                output_stride: 512,
                batches: 8,
                ..Default::default()
            };
            let off = self.slab.push(&p);
            let (gy, gz) = split_grid(rows.div_ceil(64));
            self.emit(
                PsoId::FastFusedMlpS512,
                off,
                MTLSize { width: 8, height: gy, depth: gz },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
        } else {
            let middle = self.alloc(rows, 2048, Format::E4)?;
            self.gemm_fp8(branch, sw.w2_va, 64, 256, 8, false, 0, true, None, None, None, Some(middle));
            self.gemm_fp8(middle, sw.w3_va, 256, 64, 8, false, 0, false, None, None, None, Some(layer0));
            self.free(middle);
        }
        self.free(branch);

        let ffn_res = self.alloc(rows, 512, Format::E4)?;
        self.gemm_fp8(
            layer0,
            sw.ffn_va,
            512,
            512,
            1,
            false,
            0,
            false,
            Some(state),
            Some(sw.ffn_skip_scale_va),
            None,
            Some(ffn_res),
        );
        self.free(layer0);

        let qkv = self.alloc(rows, 1536, Format::F16)?;
        self.gemm_fp8(ffn_res, sw.qkv_va, 512, 1536, 1, false, 0, false, None, None, Some(qkv), None);
        let attended = self.alloc(rows, 512, Format::E4)?;
        if self.precision == NrPrecision::Fast {
            self.fused_norm_window_attend(
                PsoId::FastFusedNormWinAttn,
                qkv,
                sw.attn_scale_va,
                sw.prior_va,
                attended,
                lv,
                ch,
                16,
                phase,
            );
            self.free(qkv);
        } else {
            let norm = self.alloc(rows, 1536, Format::E4)?;
            self.window_norm(qkv, sw.attn_scale_va, norm, 16, ch);
            self.free(qkv);
            self.window_attend(norm, sw.prior_va, attended, lv, ch, 16, phase);
            self.free(norm);
        }

        let out_e4 = self.alloc(rows, 512, Format::E4)?;
        let out_f16 = if want_f16 { Some(self.alloc(rows, 512, Format::F16)?) } else { None };
        self.gemm_fp8(
            attended,
            sw.proj_va,
            512,
            512,
            1,
            false,
            0,
            false,
            Some(ffn_res),
            Some(sw.attn_skip_scale_va),
            out_f16,
            Some(out_e4),
        );
        self.free(attended);
        self.free(ffn_res);
        Ok((out_e4, out_f16))
    }

    fn encode_vit(&mut self, model: &Model, mut state: Act, geom: &Geometry) -> Result<Act, String> {
        let tokens = geom.vit_tokens();
        let padded = geom.padded_vit_tokens();
        let ch = 1024u32;
        let heads = 32u32;
        for (i, vw) in model.vit.iter().enumerate() {
            let block = model.topology.vit_first + i as u32;
            let expanded = self.alloc(tokens, 4096, Format::E4)?;
            self.gemm_fp8(state, vw.expand_va, 1024, 4096, 1, false, 0, true, None, None, None, Some(expanded));
            let ffn_res = self.alloc(tokens, 1024, Format::E4)?;
            self.gemm_fp8(
                expanded,
                vw.contract_va,
                4096,
                1024,
                1,
                false,
                1024,
                false,
                Some(state),
                Some(vw.ffn_skip_scale_va),
                None,
                Some(ffn_res),
            );
            self.free(expanded);
            self.free(state);

            let qkv = self.alloc(tokens, 3072, Format::F16)?;
            self.gemm_fp8(ffn_res, vw.qkv_va, 1024, 3072, 1, false, 512, false, None, None, Some(qkv), None);
            let norm = self.alloc(padded, 3072, Format::E4)?;
            let np = NrNormParams {
                qkv_va: qkv.va,
                scale_va: vw.attn_scale_va,
                out_va: norm.va,
                tokens,
                padded_tokens: padded,
                heads,
                channels: ch,
            };
            let noff = self.slab.push(&np);
            if self.precision == NrPrecision::Fast {
                let (gx, gy) = split_grid((padded * heads).div_ceil(4));
                self.emit(
                    PsoId::FastGlobNorm,
                    noff,
                    MTLSize { width: gx, height: gy, depth: 1 },
                    MTLSize { width: 128, height: 1, depth: 1 },
                );
            } else {
                let (gx, gy) = split_grid((padded * heads).div_ceil(256));
                self.emit(
                    PsoId::GlobalNorm,
                    noff,
                    MTLSize { width: gx, height: gy, depth: 1 },
                    MTLSize { width: 256, height: 1, depth: 1 },
                );
            }
            self.free(qkv);

            let attended = self.alloc(tokens, 1024, Format::E4)?;
            let gp = NrGlobAttnParams {
                qkv_va: norm.va,
                out_va: attended.va,
                tokens,
                padded_tokens: padded,
                heads,
                channels: ch,
                _pad0: 0,
                _pad1: 0,
            };
            let goff = self.slab.push(&gp);
            let (pso, q_tile) = match self.precision {
                NrPrecision::Exact => (PsoId::ExactGlobAttn, 16u32),
                NrPrecision::Fast => (PsoId::FastGlobAttn, 32u32),
                NrPrecision::Int8 | NrPrecision::MxInt8 => unreachable!("use encode_vit_quant"),
            };
            self.emit(
                pso,
                goff,
                MTLSize { width: heads as usize, height: tokens.div_ceil(q_tile) as usize, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
            self.free(norm);

            let next = self.alloc(tokens, 1024, Format::E4)?;
            self.gemm_fp8(
                attended,
                vw.proj_va,
                1024,
                1024,
                1,
                false,
                256,
                false,
                Some(ffn_res),
                Some(vw.attn_skip_scale_va),
                None,
                Some(next),
            );
            self.free(attended);
            self.free(ffn_res);
            self.capture(format!("block-{block}"), next)?;
            state = next;
        }
        Ok(state)
    }

    // ---- Quantized (INT8 / MXINT8) graph helpers (all inter-layer state is F16) ----

    fn quant_f16_i8(&mut self, input: Act, k: u32, a_batches: u32) -> Result<((usize, u64), (usize, u64)), String> {
        let alloc_rows = align_rows(input.rows) as usize;
        let q = self.alloc_raw(alloc_rows * (input.channels as usize))?;
        let s = self.alloc_raw(alloc_rows * (a_batches as usize) * 4)?;
        let p = NrQuantParams {
            in_va: input.va,
            out_va: q.1,
            scale_va: s.1,
            rows: input.rows,
            k,
            in_stride: input.channels,
            out_stride: input.channels,
            batches: a_batches,
            _pad0: 0,
        };
        let off = self.slab.push(&p);
        let total = input.rows * a_batches;
        if k <= 512 {
            let (gx, gy) = split_grid(total.div_ceil(4));
            self.emit(
                PsoId::QuantI8Sg,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
        } else {
            let (gx, gy) = split_grid(total);
            self.emit(
                PsoId::QuantI8Tg,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
        }
        Ok((q, s))
    }

    fn quant_f16_mxi8(&mut self, input: Act) -> Result<((usize, u64), (usize, u64)), String> {
        let alloc_rows = align_rows(input.rows) as usize;
        let ch = input.channels as usize;
        let q = self.alloc_raw(alloc_rows * ch)?;
        let s = self.alloc_raw(alloc_rows * (ch / 32))?;
        let p = NrQuantParams {
            in_va: input.va,
            out_va: q.1,
            scale_va: s.1,
            rows: input.rows,
            k: input.channels,
            in_stride: input.channels,
            out_stride: input.channels,
            batches: 1,
            _pad0: 0,
        };
        let off = self.slab.push(&p);
        let total_blocks = input.rows * (input.channels / 32);
        let (gx, gy) = split_grid(total_blocks.div_ceil(4));
        self.emit(
            PsoId::QuantMxI8,
            off,
            MTLSize { width: gx, height: gy, depth: 1 },
            MTLSize { width: 128, height: 1, depth: 1 },
        );
        Ok((q, s))
    }

    #[allow(clippy::too_many_arguments)]
    fn gemm_quant(
        &mut self,
        input: Act,
        fp8_weights_va: u64,
        k: u32,
        n: u32,
        batches: u32,
        broadcast: bool,
        silu: bool,
        residual: Option<Act>,
        scale_va: Option<u64>,
        out_f16: Act,
        clamp_e4: bool,
    ) -> Result<(), String> {
        let (bw_va, bs_va) = self.quant.unwrap().get(fp8_weights_va);
        let is_mx = self.precision == NrPrecision::MxInt8;
        let a_batches = if broadcast { 1 } else { batches };
        let (qa, qas) = if is_mx {
            self.quant_f16_mxi8(input)?
        } else {
            self.quant_f16_i8(input, k, a_batches)?
        };
        let mut flags = if clamp_e4 { F_QUANTIZE } else { 0u32 };
        if silu {
            flags |= F_SILU;
        }
        if broadcast {
            flags |= F_BROADCAST_INPUT;
        }
        if residual.is_some() {
            flags |= F_RESIDUAL;
            if scale_va.is_some() {
                flags |= F_SCALE_RESIDUAL;
            }
        }
        let p = NrGemmI8Params {
            a_va: qa.1,
            a_s_va: qas.1,
            b_va: bw_va,
            b_s_va: bs_va,
            out_va: out_f16.va,
            res_va: residual.map_or(0, |r| r.va),
            aux_va: scale_va.unwrap_or(0),
            rows: input.rows,
            k,
            n,
            input_stride: input.channels,
            output_stride: out_f16.channels,
            batches,
            flags,
            _pad0: 0,
        };
        let off = self.slab.push(&p);
        let (tidx, bm, bn) = select_mpp_tile(input.rows, n);
        let col_groups = n.div_ceil(bn);
        let (gy, gz) = split_grid(input.rows.div_ceil(bm));
        let pso = if is_mx { PsoId::GemmMxI8(tidx) } else { PsoId::GemmI8(tidx) };
        self.emit(
            pso,
            off,
            MTLSize { width: (batches * col_groups) as usize, height: gy, depth: gz },
            MTLSize { width: 128, height: 1, depth: 1 },
        );
        self.pool.release(qa.0);
        self.pool.release(qas.0);
        Ok(())
    }

    fn downsample_f16(&mut self, src: Act, dst: Act, in_lv: Level, out_lv: Level) {
        let p = NrOpsParams {
            in16_va: src.va,
            out16_va: dst.va,
            count: dst.rows * dst.channels,
            channels: dst.channels,
            in_w: in_lv.width,
            in_h: in_lv.height,
            out_w: out_lv.width,
            out_h: out_lv.height,
            ..Default::default()
        };
        let off = self.slab.push(&p);
        self.emit_ops_3d(PsoId::OpsDownsampleF16, off, dst.channels, out_lv.width, out_lv.height);
    }

    fn upsample_residual_f16(
        &mut self,
        proj: Act,
        skip: Act,
        scale_va: u64,
        out_f16: Act,
        low: Level,
        high: Level,
    ) {
        let p = NrOpsParams {
            in16_va: proj.va,
            skip8_va: skip.va,
            aux_a_va: scale_va,
            out16_va: out_f16.va,
            count: out_f16.rows * out_f16.channels,
            channels: out_f16.channels,
            in_w: low.width,
            in_h: low.height,
            out_w: high.width,
            out_h: high.height,
            ..Default::default()
        };
        let off = self.slab.push(&p);
        self.emit_ops_3d(PsoId::OpsUpsampleResidualF16, off, out_f16.channels, high.width, high.height);
    }

    #[allow(clippy::too_many_arguments)]
    fn post_blend_f16(
        &mut self,
        low: Act,
        adapter: Act,
        scale_a_va: u64,
        scale_b_va: u64,
        out_f16: Act,
        low_lv: Level,
        full_lv: Level,
    ) {
        let p = NrOpsParams {
            in16_va: low.va,
            skip8_va: adapter.va,
            aux_a_va: scale_a_va,
            aux_b_va: scale_b_va,
            out16_va: out_f16.va,
            count: out_f16.rows * out_f16.channels,
            channels: out_f16.channels,
            in_w: low_lv.width,
            in_h: low_lv.height,
            out_w: full_lv.width,
            out_h: full_lv.height,
            ..Default::default()
        };
        let off = self.slab.push(&p);
        self.emit_ops_3d(PsoId::OpsPostBlendF16, off, out_f16.channels, full_lv.width, full_lv.height);
    }

    fn encode_fused_block_quant(
        &mut self,
        state: Act,
        bw: FusedBlockWeights,
        lv: Level,
        phase: u32,
    ) -> Result<Act, String> {
        let rows = lv.rows();
        let ch = bw.channels;
        let is_expert = bw.expert_count > 0;
        let bank = self.quant.unwrap();
        if self.precision == NrPrecision::Int8 && !is_expert {
            let out = self.alloc(rows, ch, Format::F16)?;
            let (shift_x, shift_y) = window_phase(phase);
            let windows_x = (lv.width + shift_x).div_ceil(8);
            let windows_y = (lv.height + shift_y).div_ceil(8);
            let window_count = windows_x * windows_y;
            let (w1, w1s) = bank.get(bw.w1_va);
            let (w2, w2s) = bank.get(bw.w2_va);
            let (qkv, qkvs) = bank.get(bw.qkv_va);
            let (proj, projs) = bank.get(bw.proj_va);
            let p = NrFusedBlock32Params {
                in_va: state.va,
                skip_va: state.va,
                w1_va: w1,
                w2_va: w2,
                qkv_va: qkv,
                proj_va: proj,
                w1_s_va: w1s,
                w2_s_va: w2s,
                qkv_s_va: qkvs,
                proj_s_va: projs,
                ffn_skip_va: bw.ffn_skip_scale_va,
                attn_skip_va: bw.attn_skip_scale_va,
                attn_scale_va: bw.attn_scale_va,
                prior_va: bw.prior_va,
                out_f16_va: out.va,
                width: lv.width,
                height: lv.height,
                shift_x,
                shift_y,
                windows_x,
                window_count,
                ..Default::default()
            };
            let off = self.slab.push(&p);
            let (gx, gy) = split_grid(window_count);
            self.emit(
                PsoId::FusedBlock32I8,
                off,
                MTLSize { width: gx, height: gy, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
            return Ok(out);
        }

        let ffn = self.alloc(rows, ch, Format::F16)?;
        if is_expert {
            let e = bw.expert_count;
            let ffn_narrow = self.alloc(rows, ch, Format::F16)?;
            if self.precision == NrPrecision::Int8 {
                let (qa, qas) = self.quant_f16_i8(state, ch, 1)?;
                let (w1, w1s) = bank.get(bw.w1_va);
                let (w2, w2s) = bank.get(bw.w2_va);
                let p = NrFusedMlpParams {
                    in_va: qa.1,
                    in_s_va: qas.1,
                    w1_va: w1,
                    w2_va: w2,
                    w1_s_va: w1s,
                    w2_s_va: w2s,
                    out_va: ffn_narrow.va,
                    rows,
                    k: ch,
                    hidden: 128,
                    n: 32,
                    input_stride: ch,
                    output_stride: ch,
                    batches: e,
                    ..Default::default()
                };
                let off = self.slab.push(&p);
                let (gy, gz) = split_grid(rows.div_ceil(64));
                self.emit(
                    PsoId::FusedMlpExpertI8,
                    off,
                    MTLSize { width: e as usize, height: gy, depth: gz },
                    MTLSize { width: 128, height: 1, depth: 1 },
                );
                self.pool.release(qa.0);
                self.pool.release(qas.0);
            } else {
                let ffn_mid = self.alloc(rows, e * 128, Format::F16)?;
                self.gemm_quant(state, bw.w1_va, ch, 128, e, true, true, None, None, ffn_mid, true)?;
                self.gemm_quant(ffn_mid, bw.w2_va, 128, 32, e, false, false, None, None, ffn_narrow, true)?;
                self.free(ffn_mid);
            }
            self.gemm_quant(ffn_narrow, bw.w3_va, ch, ch, 1, false, false, Some(state), Some(bw.ffn_skip_scale_va), ffn, true)?;
            self.free(ffn_narrow);
        } else {
            let ffn_mid = self.alloc(rows, 128, Format::F16)?;
            self.gemm_quant(state, bw.w1_va, ch, 128, 1, false, true, None, None, ffn_mid, true)?;
            self.gemm_quant(ffn_mid, bw.w2_va, 128, ch, 1, false, false, Some(state), Some(bw.ffn_skip_scale_va), ffn, true)?;
            self.free(ffn_mid);
        }

        let qkv = self.alloc(rows, ch * 3, Format::F16)?;
        self.gemm_quant(ffn, bw.qkv_va, ch, ch * 3, 1, false, false, None, None, qkv, false)?;
        let attended = self.alloc(rows, ch, Format::F16)?;
        self.fused_norm_window_attend(
            PsoId::FusedNormWinAttnI8,
            qkv,
            bw.attn_scale_va,
            bw.prior_va,
            attended,
            lv,
            ch,
            bw.heads,
            phase,
        );
        self.free(qkv);
        let out = self.alloc(rows, ch, Format::F16)?;
        self.gemm_quant(attended, bw.proj_va, ch, ch, 1, false, false, Some(ffn), Some(bw.attn_skip_scale_va), out, true)?;
        self.free(attended);
        self.free(ffn);
        Ok(out)
    }

    fn encode_split_block_quant(&mut self, state: Act, sw: Split512Weights, lv: Level, phase: u32) -> Result<Act, String> {
        let rows = lv.rows();
        let branch = self.alloc(rows, 512, Format::F16)?;
        self.gemm_quant(state, sw.w1_va, 512, 512, 1, false, false, None, None, branch, true)?;
        let middle = self.alloc(rows, 2048, Format::F16)?;
        self.gemm_quant(branch, sw.w2_va, 64, 256, 8, false, true, None, None, middle, true)?;
        self.free(branch);
        let layer0 = self.alloc(rows, 512, Format::F16)?;
        self.gemm_quant(middle, sw.w3_va, 256, 64, 8, false, false, None, None, layer0, true)?;
        self.free(middle);
        let ffn = self.alloc(rows, 512, Format::F16)?;
        self.gemm_quant(layer0, sw.ffn_va, 512, 512, 1, false, false, Some(state), Some(sw.ffn_skip_scale_va), ffn, true)?;
        self.free(layer0);
        let qkv = self.alloc(rows, 1536, Format::F16)?;
        self.gemm_quant(ffn, sw.qkv_va, 512, 1536, 1, false, false, None, None, qkv, false)?;
        let attended = self.alloc(rows, 512, Format::F16)?;
        self.fused_norm_window_attend(
            PsoId::FusedNormWinAttnI8,
            qkv,
            sw.attn_scale_va,
            sw.prior_va,
            attended,
            lv,
            512,
            16,
            phase,
        );
        self.free(qkv);
        let out = self.alloc(rows, 512, Format::F16)?;
        self.gemm_quant(attended, sw.proj_va, 512, 512, 1, false, false, Some(ffn), Some(sw.attn_skip_scale_va), out, true)?;
        self.free(attended);
        self.free(ffn);
        Ok(out)
    }

    fn encode_vit_quant(&mut self, model: &Model, mut state: Act, geom: &Geometry) -> Result<Act, String> {
        let tokens = geom.vit_tokens();
        let padded = geom.padded_vit_tokens();
        for (i, vw) in model.vit.iter().enumerate() {
            let block = model.topology.vit_first + i as u32;
            let expanded = self.alloc(tokens, 4096, Format::F16)?;
            self.gemm_quant(state, vw.expand_va, 1024, 4096, 1, false, true, None, None, expanded, true)?;
            let ffn = self.alloc(tokens, 1024, Format::F16)?;
            self.gemm_quant(expanded, vw.contract_va, 4096, 1024, 1, false, false, Some(state), Some(vw.ffn_skip_scale_va), ffn, true)?;
            self.free(expanded);
            self.free(state);

            let qkv = self.alloc(tokens, 3072, Format::F16)?;
            self.gemm_quant(ffn, vw.qkv_va, 1024, 3072, 1, false, false, None, None, qkv, false)?;
            let attended = self.alloc(tokens, 1024, Format::F16)?;
            let gp = NrFusedWinAttnParams {
                qkv_va: qkv.va,
                scale_va: vw.attn_scale_va,
                out_va: attended.va,
                width: tokens,
                height: padded,
                channels: 1024,
                heads: 32,
                ..Default::default()
            };
            let goff = self.slab.push(&gp);
            self.emit(
                PsoId::FusedGlobAttnI8,
                goff,
                MTLSize { width: 32, height: tokens.div_ceil(32) as usize, depth: 1 },
                MTLSize { width: 128, height: 1, depth: 1 },
            );
            self.free(qkv);

            let next = self.alloc(tokens, 1024, Format::F16)?;
            self.gemm_quant(attended, vw.proj_va, 1024, 1024, 1, false, false, Some(ffn), Some(vw.attn_skip_scale_va), next, true)?;
            self.free(attended);
            self.free(ffn);
            self.capture(format!("block-{block}"), next)?;
            state = next;
        }
        Ok(state)
    }
}

fn record_network_quant(
    r: &mut Recorder<'_>,
    model: &Model,
    geom: &Geometry,
    features_va: u64,
    head_va: u64,
) -> Result<(), String> {
    let full_lv = Level { width: geom.full_width, height: geom.full_height };
    let full_rows = geom.full_rows();
    let tp = model.topology;
    let [d0, d1, d2, d3, d4, d5] = geom.levels;

    let in_f16 = r.alloc(full_rows, 16, Format::F16)?;
    r.f32_to_f16(features_va, in_f16);
    let proj_f16 = r.alloc(full_rows, 32, Format::F16)?;
    r.gemm_f16(in_f16, model.input_adapter_va, 16, 32, 32, proj_f16.va, 0, 0);
    r.free(in_f16);

    let ph0 = r.take_phase(FULL_LEVEL);
    let adapter = r.encode_fused_block_quant(proj_f16, model.pre_block, full_lv, ph0)?;
    r.free(proj_f16);
    r.capture("block-0".into(), adapter)?;

    let mut state = r.alloc(d0.rows(), 32, Format::F16)?;
    r.downsample_f16(adapter, state, full_lv, d0);
    r.capture("transition-0-1".into(), state)?;

    for (i, &bw) in model.enc32.iter().enumerate() {
        let block = 1 + i as u32;
        let ph = r.take_phase(0);
        let next = r.encode_fused_block_quant(state, bw, d0, ph)?;
        r.free(state);
        state = next;
        r.capture(format!("block-{block}"), state)?;
    }
    let skip32 = state;
    let down32 = r.alloc(d1.rows(), 32, Format::F16)?;
    r.downsample_f16(skip32, down32, d0, d1);
    let mut stage_in = r.alloc(d1.rows(), 64, Format::F16)?;
    r.gemm_quant(down32, model.enc32_to_64_va, 32, 64, 1, false, false, None, None, stage_in, true)?;
    r.free(down32);
    r.capture(format!("transition-{}-{}", tp.enc32_last, tp.enc32_last + 1), stage_in)?;

    let enc_pairs = [(d1, d2, 1usize), (d2, d3, 2), (d3, d4, 3)];
    let mut skips = [skip32; 3];
    for s in 0..3 {
        let (cur_lv, next_lv, lv_idx) = enc_pairs[s];
        let stw = &model.enc_stages[s];
        let ch = stw.channels;
        let mut st = stage_in;
        for (i, &bw) in stw.blocks.iter().enumerate() {
            let block = stw.first_block + i as u32;
            let ph = r.take_phase(lv_idx);
            let next = r.encode_fused_block_quant(st, bw, cur_lv, ph)?;
            r.free(st);
            st = next;
            r.capture(format!("block-{block}"), st)?;
        }
        skips[s] = st;
        let pooled = r.alloc(next_lv.rows(), ch, Format::F16)?;
        r.downsample_f16(st, pooled, cur_lv, next_lv);
        let next = r.alloc(next_lv.rows(), ch * 2, Format::F16)?;
        r.gemm_quant(pooled, stw.trans_va, ch, ch * 2, 1, false, false, None, None, next, true)?;
        r.free(pooled);
        let last_blk = tp.enc_last[s];
        r.capture(format!("transition-{last_blk}-{}", last_blk + 1), next)?;
        stage_in = next;
    }

    {
        let mut st = stage_in;
        for (i, &sw) in model.enc512.iter().enumerate() {
            let block = tp.enc512_first + i as u32;
            let ph = r.take_phase(4);
            let next = r.encode_split_block_quant(st, sw, d4, ph)?;
            r.free(st);
            st = next;
            r.capture(format!("block-{block}"), st)?;
        }
        let skip512 = st;
        let tokens = geom.vit_tokens();
        let pooled = r.alloc(tokens, 512, Format::F16)?;
        r.downsample_f16(skip512, pooled, d4, d5);
        let vit_in = r.alloc(tokens, 1024, Format::F16)?;
        r.gemm_quant(pooled, model.enc512_to_vit_va, 512, 1024, 1, false, false, None, None, vit_in, true)?;
        r.free(pooled);

        let vit_out = r.encode_vit_quant(model, vit_in, geom)?;
        let proj512 = r.alloc(tokens, 512, Format::F16)?;
        r.gemm_quant(vit_out, model.dec512_proj_va, 1024, 512, 1, false, false, None, None, proj512, false)?;
        r.free(vit_out);
        let merged = r.alloc(d4.rows(), 512, Format::F16)?;
        r.upsample_residual_f16(proj512, skip512, model.dec512_scale_va, merged, d5, d4);
        r.free(proj512);
        r.free(skip512);
        r.capture(format!("block-{}", tp.dec512_transition), merged)?;

        let mut dst = merged;
        for (i, &sw) in model.dec512.iter().enumerate() {
            let block = tp.dec512_first + i as u32;
            let ph = r.take_phase(4);
            let next = r.encode_split_block_quant(dst, sw, d4, ph)?;
            r.free(dst);
            dst = next;
            r.capture(format!("block-{block}"), dst)?;
        }
        stage_in = dst;
    }

    let dec_specs = [
        (d4, d3, 3usize, skips[2]),
        (d3, d2, 2, skips[1]),
        (d2, d1, 1, skips[0]),
        (d1, d0, 0, skip32),
    ];
    for s in 0..4 {
        let (low_lv, high_lv, lv_idx, skip) = dec_specs[s];
        let dsw = &model.dec_stages[s];
        let ch = dsw.channels;
        let proj = r.alloc(low_lv.rows(), ch, Format::F16)?;
        r.gemm_quant(stage_in, dsw.upsample_va, ch * 2, ch, 1, false, false, None, None, proj, false)?;
        r.free(stage_in);
        let mut st = r.alloc(high_lv.rows(), ch, Format::F16)?;
        r.upsample_residual_f16(proj, skip, dsw.transition_scale_va, st, low_lv, high_lv);
        r.free(proj);
        r.free(skip);
        for (i, &bw) in dsw.blocks.iter().enumerate() {
            let block = dsw.first_block + i as u32;
            let ph = r.take_phase(lv_idx);
            let next = r.encode_fused_block_quant(st, bw, high_lv, ph)?;
            r.free(st);
            st = next;
            r.capture(format!("block-{block}"), st)?;
        }
        stage_in = st;
    }

    let merged = r.alloc(full_rows, 32, Format::F16)?;
    r.post_blend_f16(
        stage_in,
        adapter,
        model.post_input_scale_va,
        model.post_adapter_scale_va,
        merged,
        d0,
        full_lv,
    );
    r.free(stage_in);
    r.free(adapter);
    let ph_post = r.take_phase(FULL_LEVEL);
    let post_out = r.encode_fused_block_quant(merged, model.post_block, full_lv, ph_post)?;
    r.free(merged);
    r.gemm_f16(post_out, model.head_va, 32, 4, 16, head_va, 0, F_OUT_F32);
    r.free(post_out);
    Ok(())
}

/// Record the full 71-block or 31-block OpenDLSS-NR network graph into a replayable
/// [`GraphPlan`]. `features_va` points to `f32 [full_rows][16]` and `head_va` points
/// to `f32 [full_rows][4]`.
pub(crate) fn record_network(
    model: &Model,
    geom: &Geometry,
    precision: NrPrecision,
    pool: &mut ActivationPool,
    features_va: u64,
    head_va: u64,
    capture_boundaries: bool,
) -> Result<GraphPlan, String> {
    let initial_in_use = pool.in_use_count();
    let quant = match precision {
        NrPrecision::Int8 => Some(model.ensure_int8()?),
        NrPrecision::MxInt8 => Some(model.ensure_mxint8()?),
        NrPrecision::Fast | NrPrecision::Exact => None,
    };
    let mut r = Recorder {
        pool,
        precision,
        quant,
        capture_boundaries,
        ops: Vec::with_capacity(600),
        slab: ParamSlab::default(),
        captures: Vec::new(),
        dispatches: 0,
        window_phases: [0; 6],
    };
    if quant.is_some() {
        record_network_quant(&mut r, model, geom, features_va, head_va)?;
        debug_assert_eq!(r.pool.in_use_count(), initial_in_use, "activation slot leak in record_network_quant");
        return Ok(GraphPlan {
            dispatches: r.dispatches,
            ops: r.ops,
            slab: r.slab,
            captures: r.captures,
        });
    }
    let full_lv = Level { width: geom.full_width, height: geom.full_height };
    let full_rows = geom.full_rows();
    let tp = model.topology;
    let [d0, d1, d2, d3, d4, d5] = geom.levels;

    // ---- Pre: f32->f16, 16->32 adapter, block 0, 2x downsample.
    let in_f16 = r.alloc(full_rows, 16, Format::F16)?;
    r.f32_to_f16(features_va, in_f16);
    let proj_f16 = r.alloc(full_rows, 32, Format::F16)?;
    let proj_e4 = r.alloc(full_rows, 32, Format::E4)?;
    r.gemm_f16(in_f16, model.input_adapter_va, 16, 32, 32, proj_f16.va, proj_e4.va, F_DUAL);
    r.free(in_f16);

    let ph0 = r.take_phase(FULL_LEVEL);
    let (adapter_opt, adapter_raw_opt) =
        r.encode_fused_block(proj_e4, model.pre_block, full_lv, ph0, Some(proj_f16), true, true)?;
    r.free(proj_e4);
    r.free(proj_f16);
    let adapter = adapter_opt.unwrap();
    let adapter_raw = adapter_raw_opt.unwrap();
    r.capture("block-0".into(), adapter)?;

    let mut state = r.alloc(d0.rows(), 32, Format::E4)?;
    r.downsample_fp8(adapter_raw, state, full_lv, d0);
    r.free(adapter_raw);
    r.capture("transition-0-1".into(), state)?;

    // ---- Encoder 32 (blocks 1..=enc32_last)
    let mut raw_trans = None;
    for (i, &bw) in model.enc32.iter().enumerate() {
        let block = 1 + i as u32;
        let last = block == tp.enc32_last;
        let ph = r.take_phase(0);
        let (next, raw) = r.encode_fused_block(state, bw, d0, ph, None, true, last)?;
        r.free(state);
        state = next.unwrap();
        r.capture(format!("block-{block}"), state)?;
        if last {
            raw_trans = raw;
        }
    }
    let skip32 = state;
    let down32 = r.alloc(d1.rows(), 32, Format::E4)?;
    r.downsample_fp8(raw_trans.unwrap(), down32, d0, d1);
    r.free(raw_trans.unwrap());
    let mut stage_in = r.alloc(d1.rows(), 64, Format::E4)?;
    r.gemm_fp8(down32, model.enc32_to_64_va, 32, 64, 1, false, 0, false, None, None, None, Some(stage_in));
    r.free(down32);
    r.capture(format!("transition-{}-{}", tp.enc32_last, tp.enc32_last + 1), stage_in)?;

    // ---- Encoder 64 / 128 / 256
    let enc_pairs = [(d1, d2, 1usize), (d2, d3, 2), (d3, d4, 3)];
    let mut skips = [skip32; 3];
    for s in 0..3 {
        let (cur_lv, next_lv, lv_idx) = enc_pairs[s];
        let stw = &model.enc_stages[s];
        let ch = stw.channels;
        let mut st = stage_in;
        let mut raw_t = None;
        for (i, &bw) in stw.blocks.iter().enumerate() {
            let block = stw.first_block + i as u32;
            let last = i + 1 == stw.blocks.len();
            let ph = r.take_phase(lv_idx);
            let (next, raw) = r.encode_fused_block(st, bw, cur_lv, ph, None, true, last)?;
            r.free(st);
            st = next.unwrap();
            r.capture(format!("block-{block}"), st)?;
            if last {
                raw_t = raw;
            }
        }
        skips[s] = st;
        let pooled = r.alloc(next_lv.rows(), ch, Format::E4)?;
        r.downsample_fp8(raw_t.unwrap(), pooled, cur_lv, next_lv);
        r.free(raw_t.unwrap());
        let next = r.alloc(next_lv.rows(), ch * 2, Format::E4)?;
        r.gemm_fp8(pooled, stw.trans_va, ch, ch * 2, 1, false, 0, false, None, None, None, Some(next));
        r.free(pooled);
        let last_blk = tp.enc_last[s];
        r.capture(format!("transition-{last_blk}-{}", last_blk + 1), next)?;
        stage_in = next;
    }

    // ---- Encoder 512 + ViT + Decoder 512
    {
        let mut st = stage_in;
        let mut raw_t = None;
        for (i, &sw) in model.enc512.iter().enumerate() {
            let block = tp.enc512_first + i as u32;
            let last = i + 1 == model.enc512.len();
            let ph = r.take_phase(4);
            let (next, raw) = r.encode_split_block(st, sw, d4, ph, last)?;
            r.free(st);
            st = next;
            r.capture(format!("block-{block}"), st)?;
            if last {
                raw_t = raw;
            }
        }
        let skip512 = st;
        let tokens = geom.vit_tokens();
        let pooled = r.alloc(tokens, 512, Format::E4)?;
        r.downsample_fp8(raw_t.unwrap(), pooled, d4, d5);
        r.free(raw_t.unwrap());
        let vit_in = r.alloc(tokens, 1024, Format::E4)?;
        r.gemm_fp8(pooled, model.enc512_to_vit_va, 512, 1024, 1, false, 0, false, None, None, None, Some(vit_in));
        r.free(pooled);

        let vit_out = r.encode_vit(model, vit_in, geom)?;

        let proj512 = r.alloc(tokens, 512, Format::F16)?;
        r.gemm_fp8(vit_out, model.dec512_proj_va, 1024, 512, 1, false, 256, false, None, None, Some(proj512), None);
        r.free(vit_out);
        let merged = r.alloc(d4.rows(), 512, Format::E4)?;
        r.upsample_residual(proj512, skip512, model.dec512_scale_va, merged, None, d5, d4);
        r.free(proj512);
        r.free(skip512);
        r.capture(format!("block-{}", tp.dec512_transition), merged)?;

        let mut dst = merged;
        for (i, &sw) in model.dec512.iter().enumerate() {
            let block = tp.dec512_first + i as u32;
            let ph = r.take_phase(4);
            let (next, _) = r.encode_split_block(dst, sw, d4, ph, false)?;
            r.free(dst);
            dst = next;
            r.capture(format!("block-{block}"), dst)?;
        }
        stage_in = dst;
    }

    // ---- Decoder 256 / 128 / 64 / 32
    let dec_specs = [
        (d4, d3, 3usize, skips[2]),
        (d3, d2, 2, skips[1]),
        (d2, d1, 1, skips[0]),
        (d1, d0, 0, skip32),
    ];
    for s in 0..4 {
        let (low_lv, high_lv, lv_idx, skip) = dec_specs[s];
        let dsw = &model.dec_stages[s];
        let ch = dsw.channels;
        let proj = r.alloc(low_lv.rows(), ch, Format::F16)?;
        r.gemm_fp8(stage_in, dsw.upsample_va, ch * 2, ch, 1, false, 0, false, None, None, Some(proj), None);
        r.free(stage_in);
        let merged = r.alloc(high_lv.rows(), ch, Format::E4)?;
        let raw_merged = if ch == 32 { Some(r.alloc(high_lv.rows(), 32, Format::F16)?) } else { None };
        r.upsample_residual(proj, skip, dsw.transition_scale_va, merged, raw_merged, low_lv, high_lv);
        r.free(proj);
        r.free(skip);

        let mut st = merged;
        let mut raw_ov = raw_merged;
        for (i, &bw) in dsw.blocks.iter().enumerate() {
            let block = dsw.first_block + i as u32;
            let ph = r.take_phase(lv_idx);
            let (next, _) = r.encode_fused_block(st, bw, high_lv, ph, raw_ov, true, false)?;
            r.free(st);
            if let Some(rm) = raw_ov.take() {
                r.free(rm);
            }
            st = next.unwrap();
            r.capture(format!("block-{block}"), st)?;
        }
        stage_in = st;
    }

    // ---- Post block + 32->4 f16->f32 head
    let raw_merged = r.alloc(full_rows, 32, Format::F16)?;
    let merged = r.alloc(full_rows, 32, Format::E4)?;
    r.post_blend(
        stage_in,
        adapter,
        model.post_input_scale_va,
        model.post_adapter_scale_va,
        raw_merged,
        merged,
        d0,
        full_lv,
    );
    r.free(stage_in);
    r.free(adapter);

    let ph_post = r.take_phase(FULL_LEVEL);
    let (_, raw_post_opt) =
        r.encode_fused_block(merged, model.post_block, full_lv, ph_post, Some(raw_merged), false, true)?;
    r.free(merged);
    r.free(raw_merged);
    let raw_post = raw_post_opt.unwrap();
    r.gemm_f16(raw_post, model.head_va, 32, 4, 16, head_va, 0, F_OUT_F32);
    r.free(raw_post);

    debug_assert_eq!(r.pool.in_use_count(), initial_in_use, "activation slot leak in record_network");

    Ok(GraphPlan {
        dispatches: r.dispatches,
        ops: r.ops,
        slab: r.slab,
        captures: r.captures,
    })
}

/// Encode a recorded [`GraphPlan`] into an already-open `MTL4ComputeCommandEncoder`
/// after uploading `plan.slab.bytes` at `slab_va`.
pub(crate) fn encode_plan(
    enc: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
    table: &MtlArgumentTable,
    ks: &Kernels,
    pool: &ActivationPool,
    plan: &GraphPlan,
    slab_va: u64,
) -> Result<(), String> {
    let mut last_pso: Option<PsoId> = None;
    for op in &plan.ops {
        match *op {
            RecordedOp::Dispatch { pso, param_off, grid, tg } => {
                unsafe { table.setAddress_atIndex(slab_va + param_off, 0) };
                enc.setArgumentTable(Some(table));
                if last_pso != Some(pso) {
                    enc.setComputePipelineState(ks.pso(pso)?);
                    last_pso = Some(pso);
                }
                enc.dispatchThreadgroups_threadsPerThreadgroup(grid, tg);
                enc.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Dispatch,
                    MTL4VisibilityOptions::Device,
                );
            }
            RecordedOp::CopyBoundary { capture_idx, src_slot, valid_bytes } => {
                enc.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Blit,
                    MTL4VisibilityOptions::Device,
                );
                let src = pool.buffer(src_slot);
                let dst = &plan.captures[capture_idx].buf.as_ref().unwrap().0;
                unsafe {
                    enc.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                        src,
                        0,
                        dst,
                        0,
                        valid_bytes,
                    );
                }
                enc.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Blit,
                    MTLStages::Dispatch,
                    MTL4VisibilityOptions::Device,
                );
            }
        }
    }
    Ok(())
}
