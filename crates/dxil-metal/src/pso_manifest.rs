//! Portable GPU- and OS-independent Metal 4 PSO recipe manifest (`records.p2m`) codec,
//! inspector, and exporter.
//!
//! This module is intentionally pure Rust (zero Metal / `objc2-metal` dependencies) so both
//! `d3d12-metal` (runtime recording & Metal 4 prewarming) and `port-factory` (`cargo opsdb --
//! pso-prewarm`, `steam-convert`, `bundle-verify`) share one exact binary wire format and
//! blob layout without duplicating code.
//!
//! Directory layout:
//! - `records.p2m`: append-only framed records (`u32 len | payload | u64 xxh64(payload)`).
//!   A torn or corrupt tail is ignored cleanly on load.
//! - `blobs/<xx>/<hash128>.bin`: content-addressed original shader inputs and any
//!   root-signature blobs, keyed by `dxil_metal::hash::hash128`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::compiler::InputElement;
use crate::hash::{hash128, xxh64, KeyHasher};

mod opengl;
pub use opengl::{OpenGlRecipe, OpenGlStage};
pub mod ray;
pub use ray::RayStateRecipe;
pub mod sm13;
pub use sm13::Sm13Recipe;
pub mod vulkan;
pub use vulkan::{
    sealed_statistics, VulkanStatistics, VulkanBlendAttachment, VulkanRayGroup, VulkanRecipe, VulkanStageRef, VulkanVertexAttr,
    VulkanVertexBinding,
};

/// Filename of the framed append-only PSO recipe log inside a manifest directory.
pub const RECORDS_FILE: &str = "records.p2m";
pub const RECORD_VERSION: u8 = 1;
pub const KIND_COMPUTE: u8 = 1;
pub const KIND_GRAPHICS: u8 = 2;
pub const KIND_MESH: u8 = 3;
pub const KIND_GRAPHICS_ICB: u8 = 4;
pub const KIND_MESH_ICB: u8 = 5;
pub const KIND_GEOMETRY: u8 = 6;
pub const KIND_TESSELLATION: u8 = 7;
pub const KIND_RAYTRACING: u8 = 8;
pub const KIND_SM13: u8 = 9;
pub const KIND_OPENGL: u8 = 10;
pub const KIND_VULKAN: u8 = 11;

/// Portable mirror of `D3D12_RENDER_TARGET_BLEND_DESC`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PortableRtBlendDesc {
    pub blend_enable: i32,
    pub logic_op_enable: i32,
    pub src_blend: u32,
    pub dest_blend: u32,
    pub blend_op: u32,
    pub src_blend_alpha: u32,
    pub dest_blend_alpha: u32,
    pub blend_op_alpha: u32,
    pub logic_op: u32,
    pub render_target_write_mask: u8,
}

/// Portable mirror of `D3D12_BLEND_DESC`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PortableBlendDesc {
    pub alpha_to_coverage_enable: i32,
    pub independent_blend_enable: i32,
    pub render_target: [PortableRtBlendDesc; 8],
}

/// One portable, GPU- and OS-independent pipeline state recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsoRecipe {
    Sm13 {
        state: Box<Sm13Recipe>,
    },
    OpenGl {
        state: Box<OpenGlRecipe>,
    },
    Vulkan {
        state: Box<VulkanRecipe>,
    },
    Raytracing {
        state: Box<RayStateRecipe>,
    },
    Compute {
        rs_hash: u128,
        cs_hash: u128,
        pin_tg: bool,
        immut_opt: bool,
    },
    Graphics {
        rs_hash: u128,
        vs_hash: u128,
        ps_hash: Option<u128>,
        blend: PortableBlendDesc,
        sample_mask: u32,
        input_layout: Vec<InputElement>,
        strip_cut: u32,
        topology_type: u32,
        rtv_formats: Vec<u32>,
        dsv_format: u32,
        sample_count: u32,
        lazy_icb: bool,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    },
    Mesh {
        rs_hash: u128,
        as_hash: Option<u128>,
        ms_hash: u128,
        ps_hash: Option<u128>,
        blend: PortableBlendDesc,
        sample_mask: u32,
        rtv_formats: Vec<u32>,
        dsv_format: u32,
        sample_count: u32,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    },
    Geometry {
        rs_hash: u128,
        vs_hash: u128,
        gs_hash: u128,
        ps_hash: Option<u128>,
        blend: PortableBlendDesc,
        sample_mask: u32,
        input_layout: Vec<InputElement>,
        strip_cut: u32,
        topology_type: u32,
        rtv_formats: Vec<u32>,
        dsv_format: u32,
        sample_count: u32,
        immut_opt: bool,
        pso_opt_v2: bool,
    },
    Tessellation {
        rs_hash: u128,
        vs_hash: u128,
        hs_hash: u128,
        ds_hash: u128,
        gs_hash: Option<u128>,
        ps_hash: Option<u128>,
        blend: PortableBlendDesc,
        sample_mask: u32,
        input_layout: Vec<InputElement>,
        strip_cut: u32,
        topology_type: u32,
        rtv_formats: Vec<u32>,
        dsv_format: u32,
        sample_count: u32,
        immut_opt: bool,
        pso_opt_v2: bool,
    },
}

impl PsoRecipe {
    /// Key of the primary pipeline used for compiler selection and renderer
    /// attribution. Lazy indirect-command-buffer variants share its stages.
    /// Keep the original manifest entry key for capture identity and replay.
    pub fn renderer_key(&self) -> u128 {
        let primary_icb = match self {
            Self::Graphics { lazy_icb, .. } => !lazy_icb,
            Self::Mesh { .. } => false,
            _ => return hash128(&encode_recipe(self)),
        };
        let mut primary = self.clone();
        if let Self::Graphics { with_icb, .. } | Self::Mesh { with_icb, .. } = &mut primary {
            *with_icb = primary_icb;
        }
        hash128(&encode_recipe(&primary))
    }

    /// Human-readable pipeline kind tag.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Compute { .. } => "compute",
            Self::Graphics { with_icb: true, .. } => "graphics_icb",
            Self::Graphics { with_icb: false, .. } => "graphics",
            Self::Mesh { with_icb: true, .. } => "mesh_icb",
            Self::Mesh { with_icb: false, .. } => "mesh",
            Self::Geometry { .. } => "geometry",
            Self::Tessellation { .. } => "tessellation",
            Self::Raytracing { .. } => "raytracing",
            Self::OpenGl { .. } => "opengl",
            Self::Vulkan { .. } => "vulkan",
            Self::Sm13 { .. } => "sm13",
        }
    }

    /// Global RTS0 blob hash, or zero for recipes without a global signature.
    /// Use `visit_blob_hashes` to enumerate actual dependencies, including local signatures.
    pub fn root_sig_hash(&self) -> u128 {
        match self {
            Self::Raytracing { state } => state.global_rs.unwrap_or(0),
            Self::Sm13 { .. } => 0,
            Self::OpenGl { .. } => 0,
            Self::Vulkan { .. } => 0,
            Self::Compute { rs_hash, .. }
            | Self::Graphics { rs_hash, .. }
            | Self::Mesh { rs_hash, .. }
            | Self::Geometry { rs_hash, .. }
            | Self::Tessellation { rs_hash, .. } => *rs_hash,
        }
    }

    /// Visits every content-addressed blob hash (root signature + all shader stages) referenced
    /// by this recipe.
    pub fn visit_blob_hashes(&self, mut f: impl FnMut(u128)) {
        match self {
            Self::Raytracing { state } => state.visit_blob_hashes(f),
            Self::Sm13 { state } => {
                f(state.vs.hash);
                f(state.ps.hash);
            }
            Self::OpenGl { state } => {
                for e in state.entries() {
                    f(e.dxil_hash);
                }
            }
            Self::Vulkan { state } => {
                for (_, s) in state.stage_refs() {
                    f(s.spirv_hash);
                }
            }
            Self::Compute { rs_hash, cs_hash, .. } => {
                f(*rs_hash);
                f(*cs_hash);
            }
            Self::Graphics { rs_hash, vs_hash, ps_hash, .. } => {
                f(*rs_hash);
                f(*vs_hash);
                if let Some(h) = ps_hash {
                    f(*h);
                }
            }
            Self::Mesh { rs_hash, as_hash, ms_hash, ps_hash, .. } => {
                f(*rs_hash);
                if let Some(h) = as_hash {
                    f(*h);
                }
                f(*ms_hash);
                if let Some(h) = ps_hash {
                    f(*h);
                }
            }
            Self::Geometry { rs_hash, vs_hash, gs_hash, ps_hash, .. } => {
                f(*rs_hash);
                f(*vs_hash);
                f(*gs_hash);
                if let Some(h) = ps_hash {
                    f(*h);
                }
            }
            Self::Tessellation { rs_hash, vs_hash, hs_hash, ds_hash, gs_hash, ps_hash, .. } => {
                f(*rs_hash);
                f(*vs_hash);
                f(*hs_hash);
                f(*ds_hash);
                if let Some(h) = gs_hash {
                    f(*h);
                }
                if let Some(h) = ps_hash {
                    f(*h);
                }
            }
        }
    }

    /// All content-addressed blob hashes (root signature + shader stages) referenced by this recipe.
    pub fn blob_hashes(&self) -> Vec<u128> {
        let mut out = Vec::with_capacity(6);
        self.visit_blob_hashes(|h| out.push(h));
        out
    }
}

/// One decoded record from `records.p2m` along with its deterministic portable key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsoManifestEntry {
    pub key: u128,
    pub recipe: PsoRecipe,
}

// ---------------------------------------------------------------------------
// Deterministic binary codec (exact records.p2m v1 wire format)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BinWriter {
    buf: Vec<u8>,
}

impl BinWriter {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    fn i32(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u128(&mut self, v: u128) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn opt_u128(&mut self, v: Option<u128>) -> &mut Self {
        match v {
            Some(x) => self.u8(1).u128(x),
            None => self.u8(0),
        }
    }
    fn str(&mut self, s: &str) -> &mut Self {
        self.u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
        self
    }
    fn blend(&mut self, b: &PortableBlendDesc) -> &mut Self {
        self.i32(b.alpha_to_coverage_enable)
            .i32(b.independent_blend_enable);
        for rt in &b.render_target {
            self.i32(rt.blend_enable)
                .i32(rt.logic_op_enable)
                .u32(rt.src_blend)
                .u32(rt.dest_blend)
                .u32(rt.blend_op)
                .u32(rt.src_blend_alpha)
                .u32(rt.dest_blend_alpha)
                .u32(rt.blend_op_alpha)
                .u32(rt.logic_op)
                .u8(rt.render_target_write_mask);
        }
        self
    }
    fn input_layout(&mut self, layout: &[InputElement]) -> &mut Self {
        self.u32(layout.len() as u32);
        for e in layout {
            self.str(&e.semantic_name)
                .u32(e.semantic_index)
                .u32(e.format)
                .u32(e.input_slot)
                .u32(e.aligned_byte_offset)
                .u32(e.input_slot_class)
                .u32(e.instance_data_step_rate);
        }
        self
    }
    fn u32_slice(&mut self, xs: &[u32]) -> &mut Self {
        self.u32(xs.len() as u32);
        for &x in xs {
            self.u32(x);
        }
        self
    }
}

struct BinReader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("pso manifest: overflow")?;
        let slice = self.b.get(self.pos..end).ok_or("pso manifest: truncated record")?;
        self.pos = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(format!("pso manifest: invalid bool {v}")),
        }
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u128(&mut self) -> Result<u128, String> {
        Ok(u128::from_le_bytes(self.take(16)?.try_into().unwrap()))
    }
    fn opt_u128(&mut self) -> Result<Option<u128>, String> {
        Ok(if self.bool()? { Some(self.u128()?) } else { None })
    }
    fn string(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        if len > 4096 {
            return Err("pso manifest: string too long".into());
        }
        let s = std::str::from_utf8(self.take(len)?).map_err(|_| "pso manifest: invalid utf8")?;
        Ok(s.to_string())
    }
    fn blend(&mut self) -> Result<PortableBlendDesc, String> {
        let alpha_to_coverage_enable = self.i32()?;
        let independent_blend_enable = self.i32()?;
        let mut render_target = [PortableRtBlendDesc::default(); 8];
        for rt in &mut render_target {
            rt.blend_enable = self.i32()?;
            rt.logic_op_enable = self.i32()?;
            rt.src_blend = self.u32()?;
            rt.dest_blend = self.u32()?;
            rt.blend_op = self.u32()?;
            rt.src_blend_alpha = self.u32()?;
            rt.dest_blend_alpha = self.u32()?;
            rt.blend_op_alpha = self.u32()?;
            rt.logic_op = self.u32()?;
            rt.render_target_write_mask = self.u8()?;
        }
        Ok(PortableBlendDesc {
            alpha_to_coverage_enable,
            independent_blend_enable,
            render_target,
        })
    }
    fn input_layout(&mut self) -> Result<Vec<InputElement>, String> {
        let len = self.u32()? as usize;
        if len > 256 {
            return Err("pso manifest: input layout too large".into());
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(InputElement {
                semantic_name: self.string()?,
                semantic_index: self.u32()?,
                format: self.u32()?,
                input_slot: self.u32()?,
                aligned_byte_offset: self.u32()?,
                input_slot_class: self.u32()?,
                instance_data_step_rate: self.u32()?,
            });
        }
        Ok(out)
    }
    fn u32_vec(&mut self, max_len: usize) -> Result<Vec<u32>, String> {
        let len = self.u32()? as usize;
        if len > max_len {
            return Err("pso manifest: vector too large".into());
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.u32()?);
        }
        Ok(out)
    }
}

/// Encodes one [`PsoRecipe`] into its deterministic payload bytes (hashed with `hash128` to form
/// [`PsoManifestEntry::key`]).
pub fn encode_recipe(recipe: &PsoRecipe) -> Vec<u8> {
    let mut w = BinWriter::default();
    w.u8(RECORD_VERSION);
    match recipe {
        PsoRecipe::Sm13 { state } => return state.payload(),
        PsoRecipe::OpenGl { state } => {
            w.u8(KIND_OPENGL);
            state.encode(&mut w);
        }
        PsoRecipe::Vulkan { state } => {
            w.u8(KIND_VULKAN);
            state.encode(&mut w);
        }
        PsoRecipe::Raytracing { state } => {
            w.u8(KIND_RAYTRACING);
            state.encode(&mut w);
        }
        PsoRecipe::Compute { rs_hash, cs_hash, pin_tg, immut_opt } => {
            w.u8(KIND_COMPUTE)
                .u128(*rs_hash)
                .u128(*cs_hash)
                .bool(*pin_tg)
                .bool(*immut_opt);
        }
        PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            lazy_icb,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } => {
            w.u8(if *with_icb { KIND_GRAPHICS_ICB } else { KIND_GRAPHICS })
                .u128(*rs_hash)
                .u128(*vs_hash)
                .opt_u128(*ps_hash)
                .blend(blend)
                .u32(*sample_mask)
                .input_layout(input_layout)
                .u32(*strip_cut)
                .u32(*topology_type)
                .u32_slice(rtv_formats)
                .u32(*dsv_format)
                .u32(*sample_count)
                .bool(*lazy_icb)
                .bool(*immut_opt)
                .bool(*pso_opt_v2);
        }
        PsoRecipe::Mesh {
            rs_hash,
            as_hash,
            ms_hash,
            ps_hash,
            blend,
            sample_mask,
            rtv_formats,
            dsv_format,
            sample_count,
            with_icb,
            immut_opt,
            pso_opt_v2,
        } => {
            w.u8(if *with_icb { KIND_MESH_ICB } else { KIND_MESH })
                .u128(*rs_hash)
                .opt_u128(*as_hash)
                .u128(*ms_hash)
                .opt_u128(*ps_hash)
                .blend(blend)
                .u32(*sample_mask)
                .u32_slice(rtv_formats)
                .u32(*dsv_format)
                .u32(*sample_count)
                .bool(*immut_opt)
                .bool(*pso_opt_v2);
        }
        PsoRecipe::Geometry {
            rs_hash,
            vs_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
        } => {
            w.u8(KIND_GEOMETRY)
                .u128(*rs_hash)
                .u128(*vs_hash)
                .u128(*gs_hash)
                .opt_u128(*ps_hash)
                .blend(blend)
                .u32(*sample_mask)
                .input_layout(input_layout)
                .u32(*strip_cut)
                .u32(*topology_type)
                .u32_slice(rtv_formats)
                .u32(*dsv_format)
                .u32(*sample_count)
                .bool(*immut_opt)
                .bool(*pso_opt_v2);
        }
        PsoRecipe::Tessellation {
            rs_hash,
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
        } => {
            w.u8(KIND_TESSELLATION)
                .u128(*rs_hash)
                .u128(*vs_hash)
                .u128(*hs_hash)
                .u128(*ds_hash)
                .opt_u128(*gs_hash)
                .opt_u128(*ps_hash)
                .blend(blend)
                .u32(*sample_mask)
                .input_layout(input_layout)
                .u32(*strip_cut)
                .u32(*topology_type)
                .u32_slice(rtv_formats)
                .u32(*dsv_format)
                .u32(*sample_count)
                .bool(*immut_opt)
                .bool(*pso_opt_v2);
        }
    }
    w.buf
}

/// Frames an encoded recipe payload as `u32 len | payload | u64 xxh64(payload)`.
pub fn encode_framed_payload(payload: &[u8]) -> Vec<u8> {
    let mut rec = Vec::with_capacity(payload.len() + 12);
    rec.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    rec.extend_from_slice(payload);
    rec.extend_from_slice(&xxh64(payload, 0).to_le_bytes());
    rec
}

/// Decodes one recipe payload into a [`PsoManifestEntry`].
pub fn decode_recipe(payload: &[u8]) -> Result<PsoManifestEntry, String> {
    let key = hash128(payload);
    let mut r = BinReader::new(payload);
    if r.u8()? != RECORD_VERSION {
        return Err("pso manifest: unsupported version".into());
    }
    let kind = r.u8()?;
    let recipe = match kind {
        KIND_OPENGL => PsoRecipe::OpenGl { state: Box::new(OpenGlRecipe::decode(&mut r)?) },
        KIND_VULKAN => PsoRecipe::Vulkan { state: Box::new(VulkanRecipe::decode(&mut r)?) },
        KIND_RAYTRACING => PsoRecipe::Raytracing { state: Box::new(RayStateRecipe::decode(&mut r)?) },
        KIND_SM13 => PsoRecipe::Sm13 { state: Box::new(Sm13Recipe::decode(&mut r)?) },
        KIND_COMPUTE => PsoRecipe::Compute {
            rs_hash: r.u128()?,
            cs_hash: r.u128()?,
            pin_tg: r.bool()?,
            immut_opt: r.bool()?,
        },
        KIND_GRAPHICS | KIND_GRAPHICS_ICB => {
            let rs_hash = r.u128()?;
            let vs_hash = r.u128()?;
            let ps_hash = r.opt_u128()?;
            let blend = r.blend()?;
            let sample_mask = r.u32()?;
            let input_layout = r.input_layout()?;
            let strip_cut = r.u32()?;
            let topology_type = r.u32()?;
            let rtv_formats = r.u32_vec(16)?;
            let dsv_format = r.u32()?;
            let sample_count = r.u32()?;
            let lazy_icb = r.bool()?;
            let immut_opt = r.bool()?;
            let pso_opt_v2 = r.bool()?;
            PsoRecipe::Graphics {
                rs_hash,
                vs_hash,
                ps_hash,
                blend,
                sample_mask,
                input_layout,
                strip_cut,
                topology_type,
                rtv_formats,
                dsv_format,
                sample_count,
                lazy_icb,
                with_icb: kind == KIND_GRAPHICS_ICB || !lazy_icb,
                immut_opt,
                pso_opt_v2,
            }
        }
        KIND_MESH | KIND_MESH_ICB => PsoRecipe::Mesh {
            rs_hash: r.u128()?,
            as_hash: r.opt_u128()?,
            ms_hash: r.u128()?,
            ps_hash: r.opt_u128()?,
            blend: r.blend()?,
            sample_mask: r.u32()?,
            rtv_formats: r.u32_vec(16)?,
            dsv_format: r.u32()?,
            sample_count: r.u32()?,
            with_icb: kind == KIND_MESH_ICB,
            immut_opt: r.bool()?,
            pso_opt_v2: r.bool()?,
        },
        KIND_GEOMETRY => PsoRecipe::Geometry {
            rs_hash: r.u128()?,
            vs_hash: r.u128()?,
            gs_hash: r.u128()?,
            ps_hash: r.opt_u128()?,
            blend: r.blend()?,
            sample_mask: r.u32()?,
            input_layout: r.input_layout()?,
            strip_cut: r.u32()?,
            topology_type: r.u32()?,
            rtv_formats: r.u32_vec(16)?,
            dsv_format: r.u32()?,
            sample_count: r.u32()?,
            immut_opt: r.bool()?,
            pso_opt_v2: r.bool()?,
        },
        KIND_TESSELLATION => PsoRecipe::Tessellation {
            rs_hash: r.u128()?,
            vs_hash: r.u128()?,
            hs_hash: r.u128()?,
            ds_hash: r.u128()?,
            gs_hash: r.opt_u128()?,
            ps_hash: r.opt_u128()?,
            blend: r.blend()?,
            sample_mask: r.u32()?,
            input_layout: r.input_layout()?,
            strip_cut: r.u32()?,
            topology_type: r.u32()?,
            rtv_formats: r.u32_vec(16)?,
            dsv_format: r.u32()?,
            sample_count: r.u32()?,
            immut_opt: r.bool()?,
            pso_opt_v2: r.bool()?,
        },
        other => return Err(format!("pso manifest: unknown kind {other}")),
    };
    if r.pos != payload.len() {
        return Err("pso manifest: trailing bytes".into());
    }
    Ok(PsoManifestEntry { key, recipe })
}

/// Parses framed `records.p2m` bytes; stops cleanly at the first torn or corrupt tail record.
/// Returns `(entries, is_clean_tail)`.
pub fn parse_records(b: &[u8]) -> (Vec<PsoManifestEntry>, bool) {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < b.len() {
        let Some(len) = b.get(pos..pos + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize) else {
            return (out, false);
        };
        let Some(payload) = b.get(pos + 4..pos + 4 + len) else {
            return (out, false);
        };
        let Some(sum) = b.get(pos + 4 + len..pos + 12 + len) else {
            return (out, false);
        };
        if xxh64(payload, 0).to_le_bytes() != sum {
            return (out, false);
        }
        match decode_recipe(payload) {
            Ok(e) => out.push(e),
            Err(_) => return (out, false),
        }
        pos += 12 + len;
    }
    (out, true)
}

/// Content-addressed blob path inside a manifest directory.
pub fn blob_path(dir: &Path, hash: u128) -> PathBuf {
    let hex = format!("{hash:032x}");
    dir.join("blobs").join(&hex[..2]).join(format!("{hex}.bin"))
}

/// Reads a regular file located at `base_dir.join(rel)` without following symlinks in either
/// intermediate relative subdirectories under `base_dir` or the leaf file itself.
pub(crate) fn read_regular_file_nofollow(base_dir: &Path, rel: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = open_regular_file_nofollow(base_dir, rel)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

/// Open the checked file so importers can bound reads and hash the same
/// bytes they parse. The caller supplies a trusted base directory.
pub(crate) fn open_regular_file_nofollow(
    base_dir: &Path,
    rel: &Path,
) -> std::io::Result<std::fs::File> {
    use std::io::{Error, ErrorKind};
    use std::path::Component;

    let mut cur = base_dir.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    if comps
        .iter()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "path leaves the manifest root",
        ));
    }
    if comps.is_empty() {
        return Err(Error::new(ErrorKind::InvalidInput, "empty relative path"));
    }
    for comp in &comps[..comps.len() - 1] {
        cur.push(comp);
        let meta = std::fs::symlink_metadata(&cur)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                format!("refusing to follow symlink or non-directory at {}", cur.display()),
            ));
        }
    }
    cur.push(comps[comps.len() - 1]);
    let leaf_meta = std::fs::symlink_metadata(&cur)?;
    if leaf_meta.file_type().is_symlink() || !leaf_meta.file_type().is_file() {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("refusing to read symlink or non-regular file {}", cur.display()),
        ));
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(target_vendor = "apple")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Darwin <sys/fcntl.h>. Reject leaf symlinks in open itself.
        // If a FIFO replaces the file between stat and open, do not
        // block waiting for a writer before the type check below.
        const DARWIN_O_NOFOLLOW: i32 = 0x0100;
        const DARWIN_O_NONBLOCK: i32 = 0x0004;
        opts.custom_flags(DARWIN_O_NOFOLLOW | DARWIN_O_NONBLOCK);
    }
    let file = opts.open(&cur)?;
    if !file.metadata()?.is_file() {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("refusing to read non-regular file {}", cur.display()),
        ));
    }
    Ok(file)
}

/// Atomically writes `bytes` to `path` if it does not already exist.
pub fn write_atomic_once(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or("pso manifest: missing parent dir")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let tmp = parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        if !path.exists() {
            return Err(format!("{}: {e}", path.display()));
        }
    }
    Ok(())
}

/// Deterministic content digest over a set of unique recipe keys.
/// Invariant to record order, duplicates, and torn tails; returns `0` for an empty set.
pub fn compute_keys_digest(keys: impl IntoIterator<Item = u128>) -> u128 {
    let unique: BTreeSet<u128> = keys.into_iter().collect();
    if unique.is_empty() {
        return 0;
    }
    let mut k = KeyHasher::new("dxil-metal/pso-manifest-digest/v1");
    k.u64(unique.len() as u64);
    for key in unique {
        k.u128(key);
    }
    k.finish()
}

/// Deterministic content digest over the sorted set of unique recipe keys.
/// Invariant to record order, duplicates, and torn tails; returns `0` for an empty set.
pub fn compute_entries_digest(entries: &[PsoManifestEntry]) -> u128 {
    compute_keys_digest(entries.iter().map(|e| e.key))
}

/// Computes the deterministic content digest of `dir/records.p2m`.
pub fn manifest_dir_digest(dir: &Path) -> Result<u128, String> {
    let m = PortablePsoManifest::load(dir)?;
    Ok(m.content_digest())
}

/// Sanitizes an application / `game.toml` `[app] id` for use as a per-game manifest subdirectory.
pub fn sanitize_app_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for c in id.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Canonical per-game PSO manifest directory under a Tier-2 PSO cache root:
/// `<pso_cache_root>/pso_manifests/<sanitized_app_id>`.
pub fn per_game_manifest_dir(pso_cache_root: &Path, app_id: &str) -> PathBuf {
    pso_cache_root.join("pso_manifests").join(sanitize_app_id(app_id))
}

/// Canonical per-game Tier-1 shader manifest directory under a Tier-1 shader cache root:
/// `<shader_cache_root>/manifests/<sanitized_app_id>`.
pub fn per_game_shader_manifest_dir(shader_cache_root: &Path, app_id: &str) -> PathBuf {
    shader_cache_root.join("manifests").join(sanitize_app_id(app_id))
}

/// Integrity and composition report for a portable PSO manifest directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PsoManifestSummary {
    pub dir: PathBuf,
    pub total_records: usize,
    pub unique_recipes: usize,
    pub compute: usize,
    pub graphics: usize,
    pub graphics_icb: usize,
    pub mesh: usize,
    pub mesh_icb: usize,
    pub geometry: usize,
    pub tessellation: usize,
    pub raytracing: usize,
    pub sm13: usize,
    pub opengl: usize,
    pub vulkan: usize,
    pub unique_blobs: usize,
    pub present_blobs: usize,
    pub missing_blobs: usize,
    pub corrupt_blobs: usize,
    pub total_blob_bytes: u64,
    pub records_file_bytes: u64,
    pub clean_tail: bool,
    pub content_digest: u128,
}

/// Result of exporting/deduplicating one or more portable PSO manifests into a destination directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportPsoManifestReport {
    pub recipes_written: usize,
    pub recipes_skipped_missing_blobs: usize,
    pub blobs_copied: usize,
    pub bytes_copied: u64,
    pub content_digest: u128,
}

/// Pure-Rust read-only loader for a portable PSO manifest directory (`records.p2m` + `blobs/`).
#[derive(Debug, Clone)]
pub struct PortablePsoManifest {
    dir: PathBuf,
    pub entries: Vec<PsoManifestEntry>,
    pub clean_tail: bool,
    pub records_file_bytes: u64,
}

impl PortablePsoManifest {
    pub fn load(dir: impl Into<PathBuf>) -> Result<Self, String> {
        let dir = dir.into();
        let path = dir.join(RECORDS_FILE);
        let b = read_regular_file_nofollow(&dir, Path::new(RECORDS_FILE))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let records_file_bytes = b.len() as u64;
        let (entries, clean_tail) = parse_records(&b);
        Ok(Self { dir, entries, clean_tail, records_file_bytes })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Reads and hash-verifies one content-addressed blob referenced by a recipe, refusing
    /// symlinked directories or non-regular files.
    pub fn read_blob(&self, hash: u128) -> Result<Vec<u8>, String> {
        Self::read_blob_in(&self.dir, hash)
    }

    /// Same checked read for replayers that already hold the decoded records.
    pub fn read_blob_in(dir: &Path, hash: u128) -> Result<Vec<u8>, String> {
        let hex = format!("{hash:032x}");
        let rel = PathBuf::from("blobs").join(&hex[..2]).join(format!("{hex}.bin"));
        let p = dir.join(&rel);
        let b = read_regular_file_nofollow(dir, &rel)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        if hash128(&b) != hash {
            return Err(format!("{}: blob hash mismatch", p.display()));
        }
        Ok(b)
    }

    /// Order- and duplicate-invariant digest of the unique recipes in this manifest.
    pub fn content_digest(&self) -> u128 {
        compute_entries_digest(&self.entries)
    }

    /// Inspects recipe breakdown and blob integrity. When `verify_blob_hashes` is true, every
    /// referenced blob file is read and verified against its `u128` XXH128 key.
    pub fn inspect(&self, verify_blob_hashes: bool) -> PsoManifestSummary {
        let mut s = PsoManifestSummary {
            dir: self.dir.clone(),
            total_records: self.entries.len(),
            records_file_bytes: self.records_file_bytes,
            clean_tail: self.clean_tail,
            ..Default::default()
        };
        let mut seen_keys = HashSet::with_capacity(self.entries.len());
        let mut unique_blobs = HashSet::new();
        for e in &self.entries {
            if !seen_keys.insert(e.key) {
                continue;
            }
            s.unique_recipes += 1;
            match &e.recipe {
                PsoRecipe::Compute { .. } => s.compute += 1,
                PsoRecipe::Graphics { with_icb: true, .. } => s.graphics_icb += 1,
                PsoRecipe::Graphics { with_icb: false, .. } => s.graphics += 1,
                PsoRecipe::Mesh { with_icb: true, .. } => s.mesh_icb += 1,
                PsoRecipe::Mesh { with_icb: false, .. } => s.mesh += 1,
                PsoRecipe::Geometry { .. } => s.geometry += 1,
                PsoRecipe::Tessellation { .. } => s.tessellation += 1,
                PsoRecipe::Raytracing { .. } => s.raytracing += 1,
                PsoRecipe::Sm13 { .. } => s.sm13 += 1,
                PsoRecipe::OpenGl { .. } => s.opengl += 1,
                PsoRecipe::Vulkan { .. } => s.vulkan += 1,
            }
            e.recipe.visit_blob_hashes(|h| {
                unique_blobs.insert(h);
            });
        }
        s.unique_blobs = unique_blobs.len();
        for h in unique_blobs {
            let hex = format!("{h:032x}");
            let rel = PathBuf::from("blobs").join(&hex[..2]).join(format!("{hex}.bin"));
            let p = self.dir.join(&rel);
            if verify_blob_hashes {
                match read_regular_file_nofollow(&self.dir, &rel) {
                    Ok(bytes) => {
                        if hash128(&bytes) == h {
                            s.present_blobs += 1;
                            s.total_blob_bytes += bytes.len() as u64;
                        } else {
                            s.corrupt_blobs += 1;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => s.missing_blobs += 1,
                    Err(_) => s.corrupt_blobs += 1,
                }
            } else {
                match std::fs::symlink_metadata(&p) {
                    Ok(m) if m.file_type().is_file() => {
                        s.present_blobs += 1;
                        s.total_blob_bytes += m.len();
                    }
                    Ok(_) => s.corrupt_blobs += 1,
                    Err(_) => s.missing_blobs += 1,
                }
            }
        }
        s.content_digest = self.content_digest();
        s
    }
}

/// Ensures `path` contains content matching `expected_hash`, skipping the write if an existing
/// file already hash-verifies and atomically replacing missing or corrupt files otherwise.
fn write_verified_blob(path: &Path, expected_hash: u128, bytes: &[u8]) -> Result<(), String> {
    if let Ok(existing) = std::fs::read(path) {
        if hash128(&existing) == expected_hash {
            return Ok(());
        }
    }
    crate::cache::write_atomic(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Merges and deduplicates one or more portable PSO manifest directories into `dst_dir`, copying
/// only the valid blobs referenced by complete recipes and writing a clean `records.p2m`
/// atomically. Safe to call when `dst_dir` already exists (overwrites `records.p2m` cleanly and
/// atomically replaces any corrupt destination blobs).
pub fn export_portable_manifests(
    src_dirs: &[PathBuf],
    dst_dir: &Path,
) -> Result<ExportPsoManifestReport, String> {
    let mut manifests = Vec::new();
    for dir in src_dirs {
        manifests.push(PortablePsoManifest::load(dir)?);
    }
    std::fs::create_dir_all(dst_dir).map_err(|e| format!("{}: {e}", dst_dir.display()))?;

    let mut exported_recipes = HashSet::new();
    let mut skipped_recipes = HashSet::new();
    let mut copied_blobs: HashMap<u128, u64> = HashMap::new();
    let mut written_entries: Vec<PsoManifestEntry> = Vec::new();
    let mut records_buf = Vec::new();
    let mut report = ExportPsoManifestReport::default();

    for m in &manifests {
        for entry in &m.entries {
            if exported_recipes.contains(&entry.key) || skipped_recipes.contains(&entry.key) {
                continue;
            }
            let hashes = entry.recipe.blob_hashes();
            let mut blobs_to_copy: Vec<(u128, Vec<u8>)> = Vec::new();
            let mut all_ok = true;
            for h in hashes {
                if copied_blobs.contains_key(&h)
                    || blobs_to_copy.iter().any(|(existing, _)| *existing == h)
                {
                    continue;
                }
                let resolved = m.read_blob(h).ok().or_else(|| {
                    manifests.iter().find_map(|other| {
                        (!std::ptr::eq(other, m))
                            .then(|| other.read_blob(h).ok())
                            .flatten()
                    })
                });
                match resolved {
                    Some(bytes) => blobs_to_copy.push((h, bytes)),
                    None => {
                        all_ok = false;
                        break;
                    }
                }
            }
            if !all_ok {
                skipped_recipes.insert(entry.key);
                continue;
            }
            for (h, bytes) in blobs_to_copy {
                let dst_blob = blob_path(dst_dir, h);
                write_verified_blob(&dst_blob, h, &bytes)?;
                let len = bytes.len() as u64;
                copied_blobs.insert(h, len);
                report.blobs_copied += 1;
                report.bytes_copied += len;
            }
            let payload = encode_recipe(&entry.recipe);
            records_buf.extend_from_slice(&encode_framed_payload(&payload));
            written_entries.push(entry.clone());
            exported_recipes.insert(entry.key);
            report.recipes_written += 1;
        }
    }
    report.recipes_skipped_missing_blobs = skipped_recipes.len();

    let records_dst = dst_dir.join(RECORDS_FILE);
    crate::cache::write_atomic(&records_dst, &records_buf)
        .map_err(|e| format!("{}: {e}", records_dst.display()))?;
    report.content_digest = compute_entries_digest(&written_entries);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_open_keeps_manifest_reads_relative() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = Path::new("Cargo.toml");
        let good = open_regular_file_nofollow(root, manifest).unwrap();
        assert!(good.metadata().unwrap().len() > 0);
        let absolute = root.join(manifest);
        for path in [
            absolute.as_path(),
            Path::new("src/../Cargo.toml"),
            Path::new(""),
            Path::new("src"),
        ] {
            assert!(open_regular_file_nofollow(root, path).is_err(), "{path:?}");
        }
    }

    fn sample_recipes() -> Vec<PsoRecipe> {
        let layout = vec![InputElement {
            semantic_name: "POSITION".into(),
            semantic_index: 0,
            format: 6,
            input_slot: 0,
            aligned_byte_offset: 0,
            input_slot_class: 0,
            instance_data_step_rate: 0,
        }];
        vec![
            PsoRecipe::Compute {
                rs_hash: 1,
                cs_hash: 2,
                pin_tg: true,
                immut_opt: false,
            },
            PsoRecipe::Graphics {
                rs_hash: 1,
                vs_hash: 3,
                ps_hash: Some(4),
                blend: PortableBlendDesc::default(),
                sample_mask: u32::MAX,
                input_layout: layout.clone(),
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![28, 10],
                dsv_format: 40,
                sample_count: 1,
                lazy_icb: true,
                with_icb: false,
                immut_opt: true,
                pso_opt_v2: false,
            },
            PsoRecipe::Graphics {
                rs_hash: 1,
                vs_hash: 3,
                ps_hash: Some(4),
                blend: PortableBlendDesc::default(),
                sample_mask: u32::MAX,
                input_layout: layout.clone(),
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![28, 10],
                dsv_format: 40,
                sample_count: 1,
                lazy_icb: true,
                with_icb: true,
                immut_opt: true,
                pso_opt_v2: false,
            },
            PsoRecipe::Mesh {
                rs_hash: 1,
                as_hash: Some(5),
                ms_hash: 6,
                ps_hash: Some(4),
                blend: PortableBlendDesc::default(),
                sample_mask: u32::MAX,
                rtv_formats: vec![28],
                dsv_format: 40,
                sample_count: 1,
                with_icb: true,
                immut_opt: true,
                pso_opt_v2: true,
            },
            PsoRecipe::Geometry {
                rs_hash: 1,
                vs_hash: 3,
                gs_hash: 7,
                ps_hash: None,
                blend: PortableBlendDesc::default(),
                sample_mask: u32::MAX,
                input_layout: layout.clone(),
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![28],
                dsv_format: 40,
                sample_count: 1,
                immut_opt: true,
                pso_opt_v2: false,
            },
            PsoRecipe::Tessellation {
                rs_hash: 1,
                vs_hash: 3,
                hs_hash: 8,
                ds_hash: 9,
                gs_hash: Some(7),
                ps_hash: Some(4),
                blend: PortableBlendDesc::default(),
                sample_mask: u32::MAX,
                input_layout: layout,
                strip_cut: 0,
                topology_type: 4,
                rtv_formats: vec![28],
                dsv_format: 40,
                sample_count: 1,
                immut_opt: false,
                pso_opt_v2: true,
            },
        ]
    }

    #[test]
    fn renderer_key_groups_icb_variants_but_preserves_capture_keys() {
        let exact = |recipe: &PsoRecipe| hash128(&encode_recipe(recipe));
        let check = |mut primary: PsoRecipe, lazy: bool| {
            match &mut primary {
                PsoRecipe::Graphics {
                    lazy_icb, with_icb, ..
                } => {
                    *lazy_icb = lazy;
                    *with_icb = !lazy;
                }
                PsoRecipe::Mesh { with_icb, .. } => *with_icb = false,
                _ => unreachable!(),
            }
            let mut alternate = primary.clone();
            match &mut alternate {
                PsoRecipe::Graphics { with_icb, .. } | PsoRecipe::Mesh { with_icb, .. } => {
                    *with_icb = !*with_icb;
                }
                _ => unreachable!(),
            }
            let key = exact(&primary);
            assert_eq!(primary.renderer_key(), key);
            assert_eq!(alternate.renderer_key(), key);
            assert_ne!(exact(&alternate), key);
            key
        };
        for recipe in sample_recipes() {
            match recipe {
                PsoRecipe::Graphics { .. } => {
                    assert_ne!(check(recipe.clone(), true), check(recipe, false));
                }
                PsoRecipe::Mesh { .. } => {
                    check(recipe, false);
                }
                _ => assert_eq!(recipe.renderer_key(), exact(&recipe)),
            }
        }
    }

    #[test]
    fn codec_roundtrip_all_variants_and_torn_tail() {
        let recipes = sample_recipes();
        let mut stream = Vec::new();
        for r in &recipes {
            let payload = encode_recipe(r);
            stream.extend_from_slice(&encode_framed_payload(&payload));
        }
        let (decoded, clean) = parse_records(&stream);
        assert!(clean);
        assert_eq!(decoded.len(), recipes.len());
        for (entry, orig) in decoded.iter().zip(recipes.iter()) {
            assert_eq!(&entry.recipe, orig);
        }

        // Append torn tail and verify clean recovery of all valid records.
        let mut torn = stream.clone();
        torn.extend_from_slice(&[0x20, 0x00, 0x00, 0x00, 0xaa, 0xbb]);
        let (decoded_torn, clean_torn) = parse_records(&torn);
        assert!(!clean_torn);
        assert_eq!(decoded_torn, decoded);

        // Digest is invariant to duplicate records and ordering.
        let mut dup_reversed = decoded.clone();
        dup_reversed.reverse();
        dup_reversed.push(decoded[0].clone());
        assert_eq!(
            compute_entries_digest(&decoded),
            compute_entries_digest(&dup_reversed)
        );
    }

    #[test]
    fn inspect_and_export_portable_dedup_and_skip_missing() {
        let root = std::env::temp_dir().join(format!("dxil_pso_manifest_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(&src).unwrap();

        let b_rs = b"RTS0_FAKE_RS";
        let b_cs = b"DXBC_FAKE_CS";
        let h_rs = hash128(b_rs);
        let h_cs = hash128(b_cs);
        write_atomic_once(&blob_path(&src, h_rs), b_rs).unwrap();
        write_atomic_once(&blob_path(&src, h_cs), b_cs).unwrap();
        // Unreferenced junk blob in src must NOT be copied to dst.
        let junk_h = hash128(b"UNUSED_BLOB");
        write_atomic_once(&blob_path(&src, junk_h), b"UNUSED_BLOB").unwrap();

        let good = PsoRecipe::Compute {
            rs_hash: h_rs,
            cs_hash: h_cs,
            pin_tg: true,
            immut_opt: true,
        };
        let missing = PsoRecipe::Compute {
            rs_hash: h_rs,
            cs_hash: hash128(b"MISSING_SHADER"),
            pin_tg: false,
            immut_opt: true,
        };
        let mut records = Vec::new();
        // Write duplicate good + missing.
        for r in [&good, &good, &missing] {
            records.extend_from_slice(&encode_framed_payload(&encode_recipe(r)));
        }
        std::fs::write(src.join(RECORDS_FILE), &records).unwrap();

        let loaded = PortablePsoManifest::load(&src).unwrap();
        let summary = loaded.inspect(true);
        assert_eq!(summary.total_records, 3);
        assert_eq!(summary.unique_recipes, 2);
        assert_eq!(summary.compute, 2);
        assert_eq!(summary.present_blobs, 2);
        assert_eq!(summary.missing_blobs, 1);
        assert_eq!(summary.corrupt_blobs, 0);

        let exp = export_portable_manifests(std::slice::from_ref(&src), &dst).unwrap();
        assert_eq!(exp.recipes_written, 1);
        assert_eq!(exp.recipes_skipped_missing_blobs, 1);
        assert_eq!(exp.blobs_copied, 2);
        assert!(!blob_path(&dst, junk_h).exists(), "unreferenced blob must not be exported");

        let exported = PortablePsoManifest::load(&dst).unwrap();
        let exp_sum = exported.inspect(true);
        assert_eq!(exp_sum.unique_recipes, 1);
        assert_eq!(exp_sum.missing_blobs, 0);
        assert_eq!(exp_sum.corrupt_blobs, 0);
        assert_eq!(exp_sum.content_digest, exp.content_digest);
        assert_ne!(exp.content_digest, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn export_portable_manifests_recovers_recipe_from_later_complete_manifest() {
        let root = std::env::temp_dir().join(format!(
            "dxil_pso_manifest_merge_recover_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let src1 = root.join("src1");
        let src2 = root.join("src2");
        let dst = root.join("dst");
        std::fs::create_dir_all(&src1).unwrap();
        std::fs::create_dir_all(&src2).unwrap();

        let b_rs = b"RTS0_MERGE_RS";
        let b_cs1 = b"DXBC_MERGE_CS1";
        let b_cs2 = b"DXBC_MERGE_CS2";
        let h_rs = hash128(b_rs);
        let h_cs1 = hash128(b_cs1);
        let h_cs2 = hash128(b_cs2);
        let h_missing = hash128(b"NEVER_PRESENT");

        // src1 has corrupt cs1, missing cs2, and a truly missing recipe (duplicated twice).
        write_atomic_once(&blob_path(&src1, h_rs), b_rs).unwrap();
        write_atomic_once(&blob_path(&src1, h_cs1), b"CORRUPT_BYTES").unwrap();

        // src2 has valid cs1 (with duplicate recipe1) and valid cs2 (even without repeating recipe2).
        write_atomic_once(&blob_path(&src2, h_rs), b_rs).unwrap();
        write_atomic_once(&blob_path(&src2, h_cs1), b_cs1).unwrap();
        write_atomic_once(&blob_path(&src2, h_cs2), b_cs2).unwrap();

        let recipe1 = PsoRecipe::Compute {
            rs_hash: h_rs,
            cs_hash: h_cs1,
            pin_tg: true,
            immut_opt: true,
        };
        let recipe2 = PsoRecipe::Compute {
            rs_hash: h_rs,
            cs_hash: h_cs2,
            pin_tg: false,
            immut_opt: true,
        };
        let recipe_missing = PsoRecipe::Compute {
            rs_hash: h_rs,
            cs_hash: h_missing,
            pin_tg: false,
            immut_opt: false,
        };

        let mut rec1 = Vec::new();
        for r in [&recipe1, &recipe2, &recipe_missing, &recipe_missing] {
            rec1.extend_from_slice(&encode_framed_payload(&encode_recipe(r)));
        }
        std::fs::write(src1.join(RECORDS_FILE), &rec1).unwrap();

        let rec2 = encode_framed_payload(&encode_recipe(&recipe1));
        std::fs::write(src2.join(RECORDS_FILE), &rec2).unwrap();

        let exp = export_portable_manifests(&[src1, src2], &dst).unwrap();
        assert_eq!(exp.recipes_written, 2, "both recipe1 and recipe2 must be recovered");
        assert_eq!(exp.recipes_skipped_missing_blobs, 1, "unique missing recipe counted once");
        assert_eq!(exp.blobs_copied, 3);

        let exported = PortablePsoManifest::load(&dst).unwrap();
        let sum = exported.inspect(true);
        assert_eq!(sum.unique_recipes, 2);
        assert_eq!(sum.present_blobs, 3);
        assert_eq!(sum.missing_blobs, 0);
        assert_eq!(sum.corrupt_blobs, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn export_portable_manifests_replaces_corrupt_destination_blob() {
        let root = std::env::temp_dir().join(format!(
            "dxil_pso_manifest_replace_corrupt_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(&src).unwrap();

        let b_rs = b"RTS0_VALID_RS";
        let b_cs = b"DXBC_VALID_CS";
        let h_rs = hash128(b_rs);
        let h_cs = hash128(b_cs);
        write_atomic_once(&blob_path(&src, h_rs), b_rs).unwrap();
        write_atomic_once(&blob_path(&src, h_cs), b_cs).unwrap();

        let recipe = PsoRecipe::Compute {
            rs_hash: h_rs,
            cs_hash: h_cs,
            pin_tg: true,
            immut_opt: true,
        };
        std::fs::write(
            src.join(RECORDS_FILE),
            encode_framed_payload(&encode_recipe(&recipe)),
        )
        .unwrap();

        // Pre-populate destination with corrupt bytes at the target blob path.
        let dst_cs_path = blob_path(&dst, h_cs);
        std::fs::create_dir_all(dst_cs_path.parent().unwrap()).unwrap();
        std::fs::write(&dst_cs_path, b"CORRUPT_DEST_BLOB").unwrap();

        let exp = export_portable_manifests(std::slice::from_ref(&src), &dst).unwrap();
        assert_eq!(exp.recipes_written, 1);
        assert_eq!(exp.recipes_skipped_missing_blobs, 0);
        assert_eq!(exp.blobs_copied, 2);

        let exported = PortablePsoManifest::load(&dst).unwrap();
        let sum = exported.inspect(true);
        assert_eq!(sum.unique_recipes, 1);
        assert_eq!(sum.present_blobs, 2);
        assert_eq!(sum.missing_blobs, 0);
        assert_eq!(sum.corrupt_blobs, 0);
        assert_eq!(exported.read_blob(h_cs).unwrap(), b_cs);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitize_app_id_normalizes_paths() {
        assert_eq!(sanitize_app_id("spider-man-2"), "spider-man-2");
        assert_eq!(sanitize_app_id("Marvel's Spider-Man 2"), "marvel-s-spider-man-2");
        assert_eq!(sanitize_app_id("../escape/me"), "escape-me");
        assert_eq!(sanitize_app_id("   "), "default");
    }
}
