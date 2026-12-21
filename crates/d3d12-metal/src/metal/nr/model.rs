//! OpenDLSS-NR model directory loader (`manifest.json` + packed E4M3 stage files).
//!
//! De-swizzles all MMA-fragment-ordered FP8/FP16 weights, attention priors, and
//! small auxiliary scale vectors **once** on the CPU into a single 256-byte-aligned
//! GPU buffer (avoiding duplicate raw + unpacked copies, per upstream PR #11).
//! CPU stage bytes are dropped before returning.
//!
//! FP8 weight matrices are stored in `[batch][N][K]` layout (`K` contiguous) with
//! `inverse_packed_input_index` pre-applied along `K`, so activations stay in
//! natural channel order for both the Metal 4.1 MPP `matmul2d` (`transpose_right = true`)
//! path and the exact F13 software reference path.
//!
//! Ported from `maanHimself/OpenDLSS-NR` (MIT License, `src/nr_model.cpp`).
//! Contains zero NVIDIA software, headers, or model weights.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use super::geometry::{
    align_up, fused_layout, post_fused_layout, pre_fused_layout, upsample_fused_layout,
    FusedLayout, Topology,
};
use super::numeric::{
    e4m3_to_f32_zero_nan, f16_to_f32, inverse_packed_input_index, packed_f16_weight_index,
    packed_prior_half_index, packed_weight_index, sha256_hex, JsonValue,
};

pub type MtlBuf = Retained<ProtocolObject<dyn MTLBuffer>>;

pub(crate) struct SendBuf(pub(crate) MtlBuf);
// SAFETY: Buffers are immutable once loaded or externally synchronized via graph mutex.
unsafe impl Send for SendBuf {}
unsafe impl Sync for SendBuf {}

pub(crate) struct DeferredBuf(pub(crate) SendBuf);
impl Drop for DeferredBuf {
    fn drop(&mut self) {
        if let Some(d) = crate::metal::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0 .0));
        }
    }
}

/// GPU virtual addresses for a dense 32-channel or expert (64/128/256-channel) block.
#[derive(Clone, Copy, Debug)]
pub struct FusedBlockWeights {
    pub channels: u32,
    pub heads: u32,
    pub expert_count: u32,
    pub w1_va: u64,
    pub w2_va: u64,
    pub w3_va: u64, // 0 for dense 32-channel blocks
    pub ffn_skip_scale_va: u64,
    pub qkv_va: u64,
    pub prior_va: u64,
    pub attn_scale_va: u64,
    pub proj_va: u64,
    pub attn_skip_scale_va: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Split512Weights {
    pub w1_va: u64,
    pub w2_va: u64,
    pub w3_va: u64,
    pub ffn_va: u64,
    pub ffn_skip_scale_va: u64,
    pub qkv_va: u64,
    pub prior_va: u64,
    pub attn_scale_va: u64,
    pub proj_va: u64,
    pub attn_skip_scale_va: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct VitWeights {
    pub expand_va: u64,
    pub contract_va: u64,
    pub ffn_skip_scale_va: u64,
    pub attn_scale_va: u64,
    pub qkv_va: u64,
    pub proj_va: u64,
    pub attn_skip_scale_va: u64,
}

#[derive(Clone, Debug)]
pub struct EncoderStageWeights {
    pub channels: u32,
    pub first_block: u32,
    pub blocks: Vec<FusedBlockWeights>,
    pub trans_va: u64, // C -> 2C
}

#[derive(Clone, Debug)]
pub struct DecoderStageWeights {
    pub channels: u32,
    pub first_block: u32,
    pub upsample_va: u64,         // 2C -> C
    pub transition_scale_va: u64, // C f16
    pub blocks: Vec<FusedBlockWeights>,
}

#[derive(Clone, Copy)]
struct Fp8Spec {
    dst_off: usize,
    total_rows: usize,
    k: usize,
}

/// Lazily constructed quantized copy of all FP8 weight matrices (either per-row
/// symmetric `int8_t` + `f32` scale, or OCP MXINT8 `int8_t` + block-32 UE8M0 scale).
pub(crate) struct QuantizedBank {
    buf: Option<SendBuf>,
    pub total_gpu_bytes: usize,
    /// Maps original FP8 weight GPUVA -> `(quantized_weights_va, scales_va)`.
    pub map: HashMap<u64, (u64, u64)>,
}

impl Drop for QuantizedBank {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take() {
            crate::metal::queue::defer_release_all(DeferredBuf(buf));
        }
    }
}

impl QuantizedBank {
    #[inline]
    pub fn get(&self, fp8_va: u64) -> (u64, u64) {
        *self.map.get(&fp8_va).expect("nr: missing quantized weight entry")
    }
}

pub(crate) fn quantize_e4m3_to_i8_per_row(src: &[u8], rows: usize, k: usize, dst_q: &mut [u8], dst_s: &mut [u8]) {
    for r in 0..rows {
        let row = &src[r * k..(r + 1) * k];
        let mut amax = 0.0f32;
        for &c in row {
            amax = amax.max(e4m3_to_f32_zero_nan(c).abs());
        }
        let (scale, inv_s) = if amax > 0.0 { (amax / 127.0, 127.0 / amax) } else { (0.0, 0.0) };
        dst_s[r * 4..(r + 1) * 4].copy_from_slice(&scale.to_le_bytes());
        let out = &mut dst_q[r * k..(r + 1) * k];
        for i in 0..k {
            let v = e4m3_to_f32_zero_nan(row[i]);
            out[i] = (v * inv_s).clamp(-127.0, 127.0).round_ties_even() as i32 as i8 as u8;
        }
    }
}

pub(crate) fn quantize_e4m3_to_mxi8_block32(src: &[u8], rows: usize, k: usize, dst_q: &mut [u8], dst_s: &mut [u8]) {
    debug_assert_eq!(k % 32, 0);
    let bpr = k / 32;
    for r in 0..rows {
        for b in 0..bpr {
            let off = r * k + b * 32;
            let mut amax = 0.0f32;
            for j in 0..32 {
                amax = amax.max(e4m3_to_f32_zero_nan(src[off + j]).abs());
            }
            let (ue, inv_s) = if amax > 0.0 && amax.is_finite() {
                let bits = amax.to_bits();
                let mut exp = ((bits >> 23) & 0xff) as i32 - 127;
                if (bits & 0x007f_ffff) > 0x007e_0000 {
                    exp += 1;
                }
                let se = (exp - 6).clamp(-126, 127);
                ((se + 127) as u8, f32::from_bits(((127 - se) as u32) << 23))
            } else {
                (0u8, 0.0f32)
            };
            dst_s[r * bpr + b] = ue;
            for j in 0..32 {
                let v = e4m3_to_f32_zero_nan(src[off + j]);
                dst_q[off + j] = (v * inv_s).clamp(-127.0, 127.0).round_ties_even() as i32 as i8 as u8;
            }
        }
    }
}

/// Complete unpacked GPU weights for one 71-block or 31-block OpenDLSS-NR model.
pub struct Model {
    pub topology: Topology,
    pub blend_scale: f32,
    pub nan_weights_replaced: usize,
    pub total_gpu_bytes: usize,
    buf: Option<SendBuf>,
    base_va: u64,
    fp8_specs: Vec<Fp8Spec>,
    int8_bank: OnceLock<Result<QuantizedBank, String>>,
    mxint8_bank: OnceLock<Result<QuantizedBank, String>>,
    pub input_adapter_va: u64, // f16 [16][32]
    pub pre_block: FusedBlockWeights,
    pub enc32: Vec<FusedBlockWeights>,
    pub enc32_to_64_va: u64, // fp8 32 -> 64
    pub enc_stages: [EncoderStageWeights; 3], // 64, 128, 256
    pub enc512: Vec<Split512Weights>,
    pub enc512_to_vit_va: u64, // fp8 512 -> 1024
    pub vit: Vec<VitWeights>,
    pub dec512_proj_va: u64,  // fp8 1024 -> 512
    pub dec512_scale_va: u64, // f16 512
    pub dec512: Vec<Split512Weights>,
    pub dec_stages: [DecoderStageWeights; 4], // 256, 128, 64, 32
    pub post_input_scale_va: u64,
    pub post_adapter_scale_va: u64,
    pub post_block: FusedBlockWeights,
    pub head_va: u64, // f16 [32][16] (first 4 cols valid)
}

impl Drop for Model {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take() {
            crate::metal::queue::defer_release_all(DeferredBuf(buf));
        }
    }
}

#[derive(Clone, Copy)]
struct TensorSlice<'a> {
    bytes: &'a [u8],
}

enum UploadJob<'a> {
    Fp8 {
        dst_off: usize,
        src: &'a [u8],
        src_off: usize,
        k_total: u32,
        n_matrix: u32,
        batch_k: u32,
    },
    F16 {
        dst_off: usize,
        src: &'a [u8],
        src_off: usize,
        k: u32,
        n: u32,
    },
    Prior {
        dst_off: usize,
        src: &'a [u8],
        src_off: usize,
        heads: u32,
    },
    Raw {
        dst_off: usize,
        src: &'a [u8],
        src_off: usize,
        len: usize,
    },
}

struct Planner<'a> {
    cursor: usize,
    jobs: Vec<UploadJob<'a>>,
}

impl<'a> Planner<'a> {
    fn new() -> Self {
        Self { cursor: 0, jobs: Vec::new() }
    }

    fn reserve(&mut self, len: usize) -> usize {
        let off = (self.cursor + 255) & !255;
        self.cursor = off + len.max(16);
        off
    }

    fn fp8(
        &mut self,
        t: TensorSlice<'a>,
        src_off: u32,
        k_total: u32,
        n_matrix: u32,
        batch_k: u32,
        label: &str,
    ) -> Result<usize, String> {
        let bk = if batch_k == 0 { k_total } else { batch_k };
        if k_total % 32 != 0 || n_matrix % 16 != 0 || bk % 32 != 0 || k_total % bk != 0 {
            return Err(format!("invalid FP8 shape {k_total}x{n_matrix} (batchK={bk}) for {label}"));
        }
        let len = (k_total as usize) * (n_matrix as usize);
        let so = src_off as usize;
        if so.saturating_add(len) > t.bytes.len() {
            return Err(format!(
                "FP8 matrix {label} ({so}+{len}) exceeds tensor length {}",
                t.bytes.len()
            ));
        }
        let dst_off = self.reserve(len);
        self.jobs.push(UploadJob::Fp8 { dst_off, src: t.bytes, src_off: so, k_total, n_matrix, batch_k: bk });
        Ok(dst_off)
    }

    fn f16(
        &mut self,
        t: TensorSlice<'a>,
        src_off: u32,
        k: u32,
        n: u32,
        label: &str,
    ) -> Result<usize, String> {
        if k % 16 != 0 {
            return Err(format!("invalid F16 matrix K={k} for {label}"));
        }
        let padded_n = align_up(n, 16);
        let need = (k as usize) * (padded_n as usize) * 2;
        let so = src_off as usize;
        if so.saturating_add(need) > t.bytes.len() {
            return Err(format!(
                "F16 matrix {label} ({so}+{need}) exceeds tensor length {}",
                t.bytes.len()
            ));
        }
        let dst_off = self.reserve(need);
        self.jobs.push(UploadJob::F16 { dst_off, src: t.bytes, src_off: so, k, n });
        Ok(dst_off)
    }

    fn prior(
        &mut self,
        t: TensorSlice<'a>,
        src_off: u32,
        heads: u32,
        label: &str,
    ) -> Result<usize, String> {
        let len = (heads as usize) * 64 * 64 * 2;
        let so = src_off as usize;
        if so.saturating_add(len) > t.bytes.len() {
            return Err(format!(
                "prior {label} ({so}+{len}) exceeds tensor length {}",
                t.bytes.len()
            ));
        }
        let dst_off = self.reserve(len);
        self.jobs.push(UploadJob::Prior { dst_off, src: t.bytes, src_off: so, heads });
        Ok(dst_off)
    }

    fn raw(
        &mut self,
        t: TensorSlice<'a>,
        src_off: u32,
        len: u32,
        label: &str,
    ) -> Result<usize, String> {
        let so = src_off as usize;
        let l = len as usize;
        if so.saturating_add(l) > t.bytes.len() {
            return Err(format!(
                "aux vector {label} ({so}+{l}) exceeds tensor length {}",
                t.bytes.len()
            ));
        }
        let dst_off = self.reserve(l);
        self.jobs.push(UploadJob::Raw { dst_off, src: t.bytes, src_off: so, len: l });
        Ok(dst_off)
    }

    fn plan_fused_block(
        &mut self,
        t: TensorSlice<'a>,
        layout: FusedLayout,
        channels: u32,
        block: u32,
    ) -> Result<FusedBlockOffs, String> {
        let tag = format!("block{block}");
        let (w1, w2, w3) = if layout.expert_ffn {
            let e = layout.expert_count;
            let w2_base = layout.expand + e * channels * 128;
            let w3_base = w2_base + e * 128 * 32;
            (
                self.fp8(t, layout.expand, e * channels, 128, channels, &format!("{tag}.w1"))?,
                self.fp8(t, w2_base, e * 128, 32, 128, &format!("{tag}.w2"))?,
                Some(self.fp8(t, w3_base, channels, channels, 0, &format!("{tag}.w3"))?),
            )
        } else {
            (
                self.fp8(t, layout.expand, channels, layout.hidden, 0, &format!("{tag}.w1"))?,
                self.fp8(t, layout.contract_weights, layout.hidden, channels, 0, &format!("{tag}.w2"))?,
                None,
            )
        };
        Ok(FusedBlockOffs {
            channels,
            heads: layout.heads,
            expert_count: layout.expert_count,
            w1,
            w2,
            w3,
            ffn_skip: self.raw(t, layout.ffn_cos_skip, channels * 2, &format!("{tag}.ffn_skip"))?,
            qkv: self.fp8(t, layout.qkv, channels, channels * 3, 0, &format!("{tag}.qkv"))?,
            prior: self.prior(t, layout.relative, layout.heads, &format!("{tag}.prior"))?,
            attn_scale: self.raw(t, layout.scale, layout.heads * 4, &format!("{tag}.scale"))?,
            proj: self.fp8(t, layout.projection, channels, channels, 0, &format!("{tag}.proj"))?,
            attn_skip: self.raw(t, layout.attn_cos_skip, channels * 2, &format!("{tag}.attn_skip"))?,
        })
    }

    fn execute(self, dst: &mut [u8]) -> usize {
        let mut nan_replaced = 0usize;
        for job in self.jobs {
            match job {
                UploadJob::Fp8 { dst_off, src, src_off, k_total, n_matrix, batch_k } => {
                    let batches = (k_total / batch_k) as usize;
                    let nm = n_matrix as usize;
                    let bk = batch_k as usize;
                    let out = &mut dst[dst_off..dst_off + batches * nm * bk];
                    for batch in 0..batches {
                        for n in 0..nm {
                            let row_base = (batch * nm + n) * bk;
                            for kk in 0..bk {
                                let j = (batch * bk + kk) as u32;
                                let k_src = inverse_packed_input_index(j);
                                let mut code = src
                                    [src_off + packed_weight_index(k_src, n as u32, n_matrix) as usize];
                                if (code & 0x7f) == 0x7f {
                                    code = 0;
                                    nan_replaced += 1;
                                }
                                out[row_base + kk] = code;
                            }
                        }
                    }
                }
                UploadJob::F16 { dst_off, src, src_off, k, n } => {
                    let padded_n = align_up(n, 16) as usize;
                    let out = &mut dst[dst_off..dst_off + (k as usize) * padded_n * 2];
                    out.fill(0);
                    for ki in 0..k {
                        for ni in 0..n {
                            let hi = packed_f16_weight_index(ki, ni, n) as usize;
                            let s = src_off + hi * 2;
                            let d = ((ki as usize) * padded_n + (ni as usize)) * 2;
                            out[d] = src[s];
                            out[d + 1] = src[s + 1];
                        }
                    }
                }
                UploadJob::Prior { dst_off, src, src_off, heads } => {
                    let out = &mut dst[dst_off..dst_off + (heads as usize) * 64 * 64 * 2];
                    for h in 0..heads as usize {
                        for q in 0..64u32 {
                            for pk in 0..64u32 {
                                let hi = packed_prior_half_index(q, pk) as usize;
                                let s = src_off + h * 8192 + hi * 2;
                                let d = ((h * 64 + q as usize) * 64 + pk as usize) * 2;
                                out[d] = src[s];
                                out[d + 1] = src[s + 1];
                            }
                        }
                    }
                }
                UploadJob::Raw { dst_off, src, src_off, len } => {
                    dst[dst_off..dst_off + len].copy_from_slice(&src[src_off..src_off + len]);
                }
            }
        }
        nan_replaced
    }
}

struct FusedBlockOffs {
    channels: u32,
    heads: u32,
    expert_count: u32,
    w1: usize,
    w2: usize,
    w3: Option<usize>,
    ffn_skip: usize,
    qkv: usize,
    prior: usize,
    attn_scale: usize,
    proj: usize,
    attn_skip: usize,
}

impl FusedBlockOffs {
    fn resolve(self, base: u64) -> FusedBlockWeights {
        FusedBlockWeights {
            channels: self.channels,
            heads: self.heads,
            expert_count: self.expert_count,
            w1_va: base + self.w1 as u64,
            w2_va: base + self.w2 as u64,
            w3_va: self.w3.map_or(0, |o| base + o as u64),
            ffn_skip_scale_va: base + self.ffn_skip as u64,
            qkv_va: base + self.qkv as u64,
            prior_va: base + self.prior as u64,
            attn_scale_va: base + self.attn_scale as u64,
            proj_va: base + self.proj as u64,
            attn_skip_scale_va: base + self.attn_skip as u64,
        }
    }
}

struct Split512Offs {
    w1: usize,
    w2: usize,
    w3: usize,
    ffn: usize,
    ffn_skip: usize,
    qkv: usize,
    prior: usize,
    attn_scale: usize,
    proj: usize,
    attn_skip: usize,
}

impl Split512Offs {
    fn resolve(self, base: u64) -> Split512Weights {
        Split512Weights {
            w1_va: base + self.w1 as u64,
            w2_va: base + self.w2 as u64,
            w3_va: base + self.w3 as u64,
            ffn_va: base + self.ffn as u64,
            ffn_skip_scale_va: base + self.ffn_skip as u64,
            qkv_va: base + self.qkv as u64,
            prior_va: base + self.prior as u64,
            attn_scale_va: base + self.attn_scale as u64,
            proj_va: base + self.proj as u64,
            attn_skip_scale_va: base + self.attn_skip as u64,
        }
    }
}

struct VitOffs {
    expand: usize,
    contract: usize,
    ffn_skip: usize,
    attn_scale: usize,
    qkv: usize,
    proj: usize,
    attn_skip: usize,
}

impl VitOffs {
    fn resolve(self, base: u64) -> VitWeights {
        VitWeights {
            expand_va: base + self.expand as u64,
            contract_va: base + self.contract as u64,
            ffn_skip_scale_va: base + self.ffn_skip as u64,
            attn_scale_va: base + self.attn_scale as u64,
            qkv_va: base + self.qkv as u64,
            proj_va: base + self.proj as u64,
            attn_skip_scale_va: base + self.attn_skip as u64,
        }
    }
}

/// Read `totals.blockCount` from `<dir>/manifest.json` without loading stages.
pub fn read_block_count(dir: &Path) -> Result<u32, String> {
    let manifest_path = dir.join("manifest.json");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
    let json = JsonValue::parse(&text)
        .map_err(|e| format!("invalid {}: {e}", manifest_path.display()))?;
    let blocks = json
        .get("totals")
        .and_then(|t| t.get("blockCount"))
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| format!("missing totals.blockCount in {}", manifest_path.display()))?;
    Ok(blocks as u32)
}

impl Model {
    /// Load and validate an OpenDLSS-NR model directory onto the active Metal device.
    pub fn load(dir: &Path, verify_hashes: bool) -> Result<Self, String> {
        let dev = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("nr: cannot read {}: {e}", manifest_path.display()))?;
        let manifest = JsonValue::parse(&text)
            .map_err(|e| format!("nr: invalid {}: {e}", manifest_path.display()))?;
        let block_count = manifest
            .get("totals")
            .and_then(|t| t.get("blockCount"))
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| "nr: manifest missing totals.blockCount".to_string())?
            as u32;
        let tp = Topology::for_block_count(block_count)?;

        let stages_arr = manifest
            .get("stages")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "nr: manifest missing stages array".to_string())?;
        let mut stages: HashMap<String, Vec<u8>> = HashMap::with_capacity(stages_arr.len());
        for entry in stages_arr {
            let id = entry
                .get("id")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "nr: stage entry missing id".to_string())?;
            let file = entry
                .get("file")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("nr: stage {id} missing file"))?;
            let expected_len = entry
                .get("packedByteLength")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("nr: stage {id} missing packedByteLength"))?
                as usize;
            let expected_sha = entry.get("sha256").and_then(JsonValue::as_str);
            let path = dir.join("model").join(file);
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("nr: cannot read stage {}: {e}", path.display()))?;
            if bytes.len() != expected_len {
                return Err(format!(
                    "nr: stage {id} size mismatch: got {}, expected {expected_len}",
                    bytes.len()
                ));
            }
            if verify_hashes {
                let want = expected_sha
                    .ok_or_else(|| format!("nr: stage {id} missing sha256 for verification"))?;
                let got = sha256_hex(&bytes);
                if !got.eq_ignore_ascii_case(want) {
                    return Err(format!("nr: stage {id} SHA-256 mismatch (got {got}, want {want})"));
                }
            }
            stages.insert(id.to_string(), bytes);
        }

        let tensors_arr = manifest
            .get("tensors")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "nr: manifest missing tensors array".to_string())?;
        let mut tensors: HashMap<String, (&str, usize, usize)> =
            HashMap::with_capacity(tensors_arr.len());
        for entry in tensors_arr {
            let name = entry
                .get("name")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "nr: tensor entry missing name".to_string())?;
            let stage_id = entry
                .get("stage")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("nr: tensor {name} missing stage"))?;
            let stage_off = entry
                .get("stageOffset")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("nr: tensor {name} missing stageOffset"))?
                as usize;
            let byte_len = entry
                .get("byteLength")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("nr: tensor {name} missing byteLength"))?
                as usize;
            let (stored_id, stage_bytes) = stages
                .get_key_value(stage_id)
                .ok_or_else(|| format!("nr: tensor {name} references unknown stage {stage_id}"))?;
            if stage_off.saturating_add(byte_len) > stage_bytes.len() {
                return Err(format!(
                    "nr: tensor {name} ({stage_off}+{byte_len}) exceeds stage {stage_id} ({})",
                    stage_bytes.len()
                ));
            }
            tensors.insert(name.to_string(), (stored_id.as_str(), stage_off, byte_len));
        }

        let get_tensor = |block: u32, layer: u32, param: &str| {
            let name = format!("block{block}.layer{layer}.{param}");
            let &(sid, off, len) = tensors
                .get(&name)
                .ok_or_else(|| format!("nr: missing tensor {name}"))?;
            Ok::<_, String>(TensorSlice { bytes: stages[sid][off..off + len].as_ref() })
        };

        let blend_scale = match get_tensor(tp.post, 0, "blend_scale") {
            Ok(t) if t.bytes.len() >= 2 => {
                f16_to_f32(u16::from_le_bytes([t.bytes[0], t.bytes[1]]))
            }
            Ok(_) => {
                log::warn!(target: "d3d", "nr: block{}.layer0.blend_scale is shorter than 2 bytes; defaulting to 1.0", tp.post);
                1.0
            }
            Err(_) => {
                log::warn!(target: "d3d", "nr: missing block{}.layer0.blend_scale; defaulting to 1.0", tp.post);
                1.0
            }
        };

        let mut planner = Planner::new();

        // Block 0 (pre)
        let pre_layout = pre_fused_layout();
        let pre_t = get_tensor(0, 0, "layer")?;
        if pre_t.bytes.len() != (pre_layout.end_without_padding + 16) as usize {
            return Err(format!(
                "nr: unexpected block0 layout size {} (expected {})",
                pre_t.bytes.len(),
                pre_layout.end_without_padding + 16
            ));
        }
        let input_adapter = planner.f16(pre_t, pre_layout.input_adapter, 16, 32, "block0.adapter")?;
        let pre_block = planner.plan_fused_block(pre_t, pre_layout, 32, 0)?;

        // Encoder 32 (blocks 1..=enc32_last)
        let l32 = fused_layout(32)?;
        let mut enc32 = Vec::new();
        for b in 1..=tp.enc32_last {
            enc32.push(planner.plan_fused_block(get_tensor(b, 0, "layer")?, l32, 32, b)?);
        }
        let enc32_to_64 = planner.fp8(
            get_tensor(tp.enc32_last, 0, "layer")?,
            l32.end_without_padding,
            32,
            64,
            0,
            "trans32_64",
        )?;

        // Encoder 64 / 128 / 256
        let enc_chs = [64u32, 128, 256];
        let mut enc_stages_offs = Vec::with_capacity(3);
        for s in 0..3 {
            let ch = enc_chs[s];
            let l = fused_layout(ch)?;
            let mut blocks = Vec::new();
            for b in tp.enc_first[s]..=tp.enc_last[s] {
                blocks.push(planner.plan_fused_block(get_tensor(b, 0, "layer")?, l, ch, b)?);
            }
            let trans = planner.fp8(
                get_tensor(tp.enc_last[s], 0, "layer")?,
                l.end_without_padding,
                ch,
                ch * 2,
                0,
                &format!("trans_{ch}_{}", ch * 2),
            )?;
            enc_stages_offs.push((ch, tp.enc_first[s], blocks, trans));
        }

        fn plan_split512<'a>(
            planner: &mut Planner<'a>,
            get: &impl Fn(u32, u32, &str) -> Result<TensorSlice<'a>, String>,
            b: u32,
        ) -> Result<Split512Offs, String> {
            let t0 = get(b, 0, "layer")?;
            let t1 = get(b, 1, "layer")?;
            let t2 = get(b, 2, "layer")?;
            let t3 = get(b, 3, "layer")?;
            let ch = 512u32;
            let branches = 8u32;
            let bc = 64u32;
            let mid = 256u32;
            let w2_base = branches * ch * bc;
            let w3_base = w2_base + branches * bc * mid;
            let heads = 16u32;
            let qkv_rel = ch * ch * 3;
            let qkv_scale = qkv_rel + heads * 8192;
            Ok(Split512Offs {
                w1: planner.fp8(t0, 0, ch, ch, 0, &format!("b{b}.w1"))?,
                w2: planner.fp8(t0, w2_base, branches * bc, mid, bc, &format!("b{b}.w2"))?,
                w3: planner.fp8(t0, w3_base, branches * mid, bc, mid, &format!("b{b}.w3"))?,
                ffn: planner.fp8(t1, 0, ch, ch, 0, &format!("b{b}.ffn"))?,
                ffn_skip: planner.raw(t1, ch * ch, ch * 2, &format!("b{b}.ffn_skip"))?,
                qkv: planner.fp8(t2, 0, ch, ch * 3, 0, &format!("b{b}.qkv"))?,
                prior: planner.prior(t2, qkv_rel, heads, &format!("b{b}.prior"))?,
                attn_scale: planner.raw(t2, qkv_scale, heads * 4, &format!("b{b}.scale"))?,
                proj: planner.fp8(t3, 0, ch, ch, 0, &format!("b{b}.proj"))?,
                attn_skip: planner.raw(t3, ch * ch, ch * 2, &format!("b{b}.attn_skip"))?,
            })
        }

        // Encoder 512 + ViT transition
        let mut enc512 = Vec::new();
        for b in tp.enc512_first..=tp.enc512_last {
            enc512.push(plan_split512(&mut planner, &get_tensor, b)?);
        }
        let enc512_to_vit = planner.fp8(
            get_tensor(tp.enc512_last, 4, "layer")?,
            0,
            512,
            1024,
            0,
            "trans_512_1024",
        )?;

        // ViT 1024 (layer3 is 2 unread bytes and intentionally ignored)
        let mut vit = Vec::new();
        for b in tp.vit_first..=tp.vit_last {
            let t0 = get_tensor(b, 0, "layer")?;
            let t1 = get_tensor(b, 1, "layer")?;
            let t2 = get_tensor(b, 2, "layer")?;
            let t4 = get_tensor(b, 4, "layer")?;
            let ch = 1024u32;
            let ffn = 4096u32;
            let heads = 32u32;
            vit.push(VitOffs {
                expand: planner.fp8(t0, 0, ch, ffn, 0, &format!("vit{b}.exp"))?,
                contract: planner.fp8(t1, 0, ffn, ch, 0, &format!("vit{b}.con"))?,
                ffn_skip: planner.raw(t1, ffn * ch, ch * 2, &format!("vit{b}.ffn_skip"))?,
                attn_scale: planner.raw(t2, 0, heads * 4, &format!("vit{b}.scale"))?,
                qkv: planner.fp8(t2, heads * 4, ch, ch * 3, 0, &format!("vit{b}.qkv"))?,
                proj: planner.fp8(t4, 0, ch, ch, 0, &format!("vit{b}.proj"))?,
                attn_skip: planner.raw(t4, ch * ch, ch * 2, &format!("vit{b}.attn_skip"))?,
            });
        }

        // Decoder 512 transition + blocks
        let dec512_t = get_tensor(tp.dec512_transition, 0, "layer")?;
        let dec512_proj = planner.fp8(dec512_t, 0, 1024, 512, 0, "dec512.proj")?;
        let dec512_scale = planner.raw(dec512_t, 1024 * 512, 512 * 2, "dec512.scale")?;
        let mut dec512 = Vec::new();
        for b in tp.dec512_first..=tp.dec512_last {
            dec512.push(plan_split512(&mut planner, &get_tensor, b)?);
        }

        // Decoder 256 / 128 / 64 / 32
        let dec_chs = [256u32, 128, 64, 32];
        let mut dec_stages_offs = Vec::with_capacity(4);
        for s in 0..4 {
            let ch = dec_chs[s];
            let first = tp.dec_first[s];
            let ul = upsample_fused_layout(ch * 2, ch)?;
            let fl = fused_layout(ch)?;
            let ft = get_tensor(first, 0, "layer")?;
            if ft.bytes.len() != (ul.end_without_padding + 16) as usize {
                return Err(format!(
                    "nr: unexpected upsample block{first} size {} (expected {})",
                    ft.bytes.len(),
                    ul.end_without_padding + 16
                ));
            }
            let up = planner.fp8(ft, ul.upsample_weight, ch * 2, ch, 0, &format!("dec{ch}.up"))?;
            let ts = planner.raw(ft, ul.transition_scale, ch * 2, &format!("dec{ch}.ts"))?;
            let mut blocks = Vec::new();
            for b in first..=tp.dec_last[s] {
                let t = get_tensor(b, 0, "layer")?;
                let l = if b == first { ul } else { fl };
                blocks.push(planner.plan_fused_block(t, l, ch, b)?);
            }
            dec_stages_offs.push((ch, first, up, ts, blocks));
        }

        // Post block
        let post_layout = post_fused_layout();
        let post_t = get_tensor(tp.post, 0, "layer")?;
        if post_t.bytes.len() != post_layout.end_without_padding as usize {
            return Err(format!(
                "nr: unexpected post block{} size {} (expected {})",
                tp.post,
                post_t.bytes.len(),
                post_layout.end_without_padding
            ));
        }
        let post_input_scale =
            planner.raw(post_t, post_layout.input_scale, 32 * 2, "post.in_scale")?;
        let post_adapter_scale =
            planner.raw(post_t, post_layout.adapter_scale, 32 * 2, "post.ad_scale")?;
        let post_block = planner.plan_fused_block(post_t, post_layout, 32, tp.post)?;
        let head = planner.f16(post_t, post_layout.post_weights, 32, 4, "post.head")?;

        let total_gpu_bytes = (planner.cursor + 255) & !255;
        let mtl_buf = dev
            .dev
            .newBufferWithLength_options(total_gpu_bytes, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| format!("nr: failed to allocate {total_gpu_bytes} B weight buffer"))?;
        mtl_buf.setLabel(Some(&NSString::from_str("port_nr_weights")));
        let ptr = mtl_buf.contents().as_ptr() as *mut u8;
        // SAFETY: `mtl_buf` is newly allocated with `total_gpu_bytes` in StorageModeShared
        // and no GPU work has referenced it yet.
        let dst = unsafe { std::slice::from_raw_parts_mut(ptr, total_gpu_bytes) };
        let fp8_specs: Vec<Fp8Spec> = planner
            .jobs
            .iter()
            .filter_map(|j| match *j {
                UploadJob::Fp8 { dst_off, k_total, n_matrix, batch_k, .. } => Some(Fp8Spec {
                    dst_off,
                    total_rows: ((k_total / batch_k) as usize) * (n_matrix as usize),
                    k: batch_k as usize,
                }),
                _ => None,
            })
            .collect();
        let nan_weights_replaced = planner.execute(dst);
        dev.add_resident(ProtocolObject::from_ref(&*mtl_buf));
        let base = mtl_buf.gpuAddress();

        let enc_stages: [EncoderStageWeights; 3] = enc_stages_offs
            .into_iter()
            .map(|(channels, first_block, blocks, trans)| EncoderStageWeights {
                channels,
                first_block,
                blocks: blocks.into_iter().map(|b| b.resolve(base)).collect(),
                trans_va: base + trans as u64,
            })
            .collect::<Vec<_>>()
            .try_into()
            .ok()
            .unwrap();
        let dec_stages: [DecoderStageWeights; 4] = dec_stages_offs
            .into_iter()
            .map(|(channels, first_block, up, ts, blocks)| DecoderStageWeights {
                channels,
                first_block,
                upsample_va: base + up as u64,
                transition_scale_va: base + ts as u64,
                blocks: blocks.into_iter().map(|b| b.resolve(base)).collect(),
            })
            .collect::<Vec<_>>()
            .try_into()
            .ok()
            .unwrap();

        log::info!(
            target: "d3d",
            "nr: loaded {block_count}-block model from {} ({:.1} MiB GPU, blend_scale={blend_scale:.4}, nan_replaced={nan_weights_replaced})",
            dir.display(),
            total_gpu_bytes as f64 / (1024.0 * 1024.0)
        );

        Ok(Self {
            topology: tp,
            blend_scale,
            nan_weights_replaced,
            total_gpu_bytes,
            buf: Some(SendBuf(mtl_buf)),
            base_va: base,
            fp8_specs,
            int8_bank: OnceLock::new(),
            mxint8_bank: OnceLock::new(),
            input_adapter_va: base + input_adapter as u64,
            pre_block: pre_block.resolve(base),
            enc32: enc32.into_iter().map(|b| b.resolve(base)).collect(),
            enc32_to_64_va: base + enc32_to_64 as u64,
            enc_stages,
            enc512: enc512.into_iter().map(|b| b.resolve(base)).collect(),
            enc512_to_vit_va: base + enc512_to_vit as u64,
            vit: vit.into_iter().map(|b| b.resolve(base)).collect(),
            dec512_proj_va: base + dec512_proj as u64,
            dec512_scale_va: base + dec512_scale as u64,
            dec512: dec512.into_iter().map(|b| b.resolve(base)).collect(),
            dec_stages,
            post_input_scale_va: base + post_input_scale as u64,
            post_adapter_scale_va: base + post_adapter_scale as u64,
            post_block: post_block.resolve(base),
            head_va: base + head as u64,
        })
    }

    pub(crate) fn ensure_int8(&self) -> Result<&QuantizedBank, String> {
        self.int8_bank.get_or_init(|| self.build_quant_bank(false)).as_ref().map_err(Clone::clone)
    }

    pub(crate) fn ensure_mxint8(&self) -> Result<&QuantizedBank, String> {
        self.mxint8_bank.get_or_init(|| self.build_quant_bank(true)).as_ref().map_err(Clone::clone)
    }

    fn build_quant_bank(&self, mx: bool) -> Result<QuantizedBank, String> {
        let dev = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
        let src_buf = self.buf.as_ref().ok_or_else(|| "nr: model buffer released".to_string())?;
        let mut cursor = 0usize;
        let mut layout = Vec::with_capacity(self.fp8_specs.len());
        let mut reserve = |len: usize| {
            let off = (cursor + 255) & !255;
            cursor = off + len.max(16);
            off
        };
        for &sp in &self.fp8_specs {
            let q_len = sp.total_rows * sp.k;
            let s_len = if mx { sp.total_rows * (sp.k / 32) } else { sp.total_rows * 4 };
            let q_off = reserve(q_len);
            let s_off = reserve(s_len);
            layout.push((sp, q_off, s_off, q_len, s_len));
        }
        let total = cursor.max(256);
        let mtl_buf = dev
            .dev
            .newBufferWithLength_options(total, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| format!("nr: failed to allocate {total} B quantized weight buffer"))?;
        mtl_buf.setLabel(Some(&NSString::from_str(if mx { "port_nr_weights_mxi8" } else { "port_nr_weights_i8" })));
        let src_all = unsafe {
            std::slice::from_raw_parts(src_buf.0.contents().as_ptr() as *const u8, self.total_gpu_bytes)
        };
        let dst_all = unsafe {
            std::slice::from_raw_parts_mut(mtl_buf.contents().as_ptr() as *mut u8, total)
        };
        dst_all.fill(0);
        let q_base = mtl_buf.gpuAddress();
        let mut map = HashMap::with_capacity(self.fp8_specs.len());
        for (sp, q_off, s_off, q_len, s_len) in layout {
            let src = &src_all[sp.dst_off..sp.dst_off + q_len];
            let (head, tail) = dst_all.split_at_mut(s_off);
            let dst_q = &mut head[q_off..q_off + q_len];
            let dst_s = &mut tail[..s_len];
            if mx {
                quantize_e4m3_to_mxi8_block32(src, sp.total_rows, sp.k, dst_q, dst_s);
            } else {
                quantize_e4m3_to_i8_per_row(src, sp.total_rows, sp.k, dst_q, dst_s);
            }
            map.insert(self.base_va + sp.dst_off as u64, (q_base + q_off as u64, q_base + s_off as u64));
        }
        dev.add_resident(ProtocolObject::from_ref(&*mtl_buf));
        log::info!(
            target: "d3d",
            "nr: quantized {} FP8 matrices to {} ({:.1} MiB GPU)",
            self.fp8_specs.len(),
            if mx { "mxint8" } else { "int8" },
            total as f64 / (1024.0 * 1024.0),
        );
        Ok(QuantizedBank { buf: Some(SendBuf(mtl_buf)), total_gpu_bytes: total, map })
    }
}

#[cfg(test)]
pub(crate) fn write_synthetic_model(dir: &Path, block_count: u32, seed: u32) -> Result<(), String> {
    use std::fmt::Write as _;
    let tp = Topology::for_block_count(block_count)?;
    std::fs::create_dir_all(dir.join("model")).map_err(|e| e.to_string())?;

    struct SynBuilder {
        stage: Vec<u8>,
        records: Vec<(String, u32, u32, String, usize, usize)>,
        rng: u32,
    }
    impl SynBuilder {
        fn next_u32(&mut self) -> u32 {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            self.rng
        }
        // Small finite E4M3 codes (exp 2..5 -> ~0.03..0.47) so synthetic activations stay well-behaved.
        fn push(&mut self, block: u32, layer: u32, param: &str, len: usize, fill_zero: bool) -> usize {
            let off = self.stage.len();
            self.stage.resize(off + len, 0);
            if !fill_zero {
                for i in 0..len {
                    let r = self.next_u32();
                    let sign = ((r >> 7) & 1) as u8;
                    let exp = 2 + (r & 3) as u8;
                    let man = ((r >> 2) & 7) as u8;
                    self.stage[off + i] = (sign << 7) | (exp << 3) | man;
                }
            }
            self.records.push((format!("block{block}.layer{layer}.{param}"), block, layer, param.into(), off, len));
            off
        }
    }
    let mut bld = SynBuilder { stage: Vec::new(), records: Vec::new(), rng: seed.max(1) };
    let set_f16 = |buf: &mut [u8], off: usize, count: usize, bits: u16| {
        for i in 0..count {
            buf[off + i * 2..off + i * 2 + 2].copy_from_slice(&bits.to_le_bytes());
        }
    };
    let set_f32 = |buf: &mut [u8], off: usize, count: usize, val: f32| {
        for i in 0..count {
            buf[off + i * 4..off + i * 4 + 4].copy_from_slice(&val.to_le_bytes());
        }
    };
    let init_fused_aux = |buf: &mut [u8], base: usize, l: FusedLayout, ch: usize| {
        set_f16(buf, base + l.ffn_cos_skip as usize, ch, 0x3800); // 0.5
        set_f16(buf, base + l.attn_cos_skip as usize, ch, 0x3800);
        set_f16(buf, base + l.relative as usize, (l.heads as usize) * 4096, 0x2c00); // 0.0625
        set_f32(buf, base + l.scale as usize, l.heads as usize, 1.0);
    };

    let pre_l = pre_fused_layout();
    let o0 = bld.push(0, 0, "layer", (pre_l.end_without_padding + 16) as usize, false);
    set_f16(&mut bld.stage, o0 + pre_l.input_adapter as usize, 16 * 32, 0x3000); // 0.125
    init_fused_aux(&mut bld.stage, o0, pre_l, 32);

    let l32 = fused_layout(32)?;
    for b in 1..=tp.enc32_last {
        let extra = if b == tp.enc32_last { 32 * 64 } else { 16 };
        let o = bld.push(b, 0, "layer", (l32.end_without_padding + extra) as usize, false);
        init_fused_aux(&mut bld.stage, o, l32, 32);
    }
    for (s, ch) in [64u32, 128, 256].into_iter().enumerate() {
        let l = fused_layout(ch)?;
        for b in tp.enc_first[s]..=tp.enc_last[s] {
            let extra = if b == tp.enc_last[s] { ch * ch * 2 } else { 16 };
            let o = bld.push(b, 0, "layer", (l.end_without_padding + extra) as usize, false);
            init_fused_aux(&mut bld.stage, o, l, ch as usize);
        }
    }
    let add_split512 = |bld: &mut SynBuilder, b: u32| {
        bld.push(b, 0, "layer", 8 * 512 * 64 + 8 * 64 * 256 + 8 * 256 * 64, false);
        bld.push(b, 1, "layer", 512 * 512 + 512 * 2, true);
        bld.push(b, 2, "layer", 512 * 1536 + 16 * 8192 + 16 * 4, true);
        bld.push(b, 3, "layer", 512 * 512 + 512 * 2, true);
    };
    for b in tp.enc512_first..=tp.enc512_last {
        add_split512(&mut bld, b);
    }
    bld.push(tp.enc512_last, 4, "layer", 512 * 1024, true);
    for b in tp.vit_first..=tp.vit_last {
        bld.push(b, 0, "layer", 1024 * 4096, true);
        bld.push(b, 1, "layer", 4096 * 1024 + 1024 * 2, true);
        let o2 = bld.push(b, 2, "layer", 32 * 4 + 1024 * 3072, true);
        set_f32(&mut bld.stage, o2, 32, 1.0);
        bld.push(b, 3, "layer", 2, true);
        bld.push(b, 4, "layer", 1024 * 1024 + 1024 * 2, true);
    }
    let od = bld.push(tp.dec512_transition, 0, "layer", 1024 * 512 + 512 * 2, true);
    set_f16(&mut bld.stage, od + 1024 * 512, 512, 0x3800);
    for b in tp.dec512_first..=tp.dec512_last {
        add_split512(&mut bld, b);
    }
    for (s, ch) in [256u32, 128, 64, 32].into_iter().enumerate() {
        let first = tp.dec_first[s];
        let ul = upsample_fused_layout(ch * 2, ch)?;
        let fl = fused_layout(ch)?;
        for b in first..=tp.dec_last[s] {
            let l = if b == first { ul } else { fl };
            let o = bld.push(b, 0, "layer", (l.end_without_padding + 16) as usize, false);
            init_fused_aux(&mut bld.stage, o, l, ch as usize);
            if b == first {
                set_f16(&mut bld.stage, o + ul.transition_scale as usize, ch as usize, 0x3800);
            }
        }
    }
    let post_l = post_fused_layout();
    let op = bld.push(tp.post, 0, "layer", post_l.end_without_padding as usize, false);
    set_f16(&mut bld.stage, op + post_l.input_scale as usize, 32, 0x3800);
    set_f16(&mut bld.stage, op + post_l.adapter_scale as usize, 32, 0x3800);
    set_f16(&mut bld.stage, op + post_l.post_weights as usize, 32 * 16, 0x3000);
    init_fused_aux(&mut bld.stage, op, post_l, 32);
    let ob = bld.push(tp.post, 0, "blend_scale", 2, true);
    set_f16(&mut bld.stage, ob, 1, 0x39ea); // ~0.7393
    let (stage, records) = (bld.stage, bld.records);

    let digest = sha256_hex(&stage);
    std::fs::write(dir.join("model/stage0.bin"), &stage).map_err(|e| e.to_string())?;
    let mut json = String::new();
    let _ = writeln!(json, "{{");
    let _ = writeln!(json, "  \"totals\": {{\"blockCount\": {block_count}}},");
    let _ = writeln!(
        json,
        "  \"stages\": [{{\"id\": \"s0\", \"file\": \"stage0.bin\", \"packedByteLength\": {}, \"sha256\": \"{digest}\"}}],",
        stage.len()
    );
    let _ = writeln!(json, "  \"tensors\": [");
    for (i, (name, b, l, param, off, len)) in records.iter().enumerate() {
        let comma = if i + 1 == records.len() { "" } else { "," };
        let _ = writeln!(
            json,
            "    {{\"name\": \"{name}\", \"block\": {b}, \"layer\": {l}, \"parameter\": \"{param}\", \"stage\": \"s0\", \"stageOffset\": {off}, \"byteLength\": {len}}}{comma}"
        );
    }
    let _ = writeln!(json, "  ]");
    let _ = writeln!(json, "}}");
    std::fs::write(dir.join("manifest.json"), json).map_err(|e| e.to_string())
}
