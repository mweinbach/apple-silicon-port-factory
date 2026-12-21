//! Portable PSO recipe for native `vulkan-metal` pipelines (`KIND_VULKAN`).
//!
//! Stored in the unified `pso/pso_manifest/records.p2m` alongside Direct3D,
//! SM 1–3, and OpenGL recipes so `ios-bundle` and `steam-convert` cross-compile
//! Vulkan shaders into `ShaderCache/` and prewarm them into local `MTL4Archive`s
//! with zero MoltenVK dependency.

use super::{BinReader, BinWriter};
use crate::{
    manifest::{ManifestEntry, ManifestKind},
    spirv_metal::vulkan as vk,
    CompiledShader, ShaderPipeline, ShaderStage,
};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VulkanStageRef {
    pub spirv_hash: u128,
    pub entry: String,
    pub specialization: Vec<(u32, u32)>,
    pub optimize: bool,
    pub flip_y: bool,
    pub point_size: bool,
}

impl VulkanStageRef {
    pub fn options(&self) -> Result<vk::StageOptions, String> {
        vk::StageOptions::from_parts(
            self.entry.clone(),
            self.specialization.clone(),
            self.optimize,
            self.flip_y,
            self.point_size,
        )
        .map_err(|e| e.to_string())
    }

    pub fn entry(&self, stage: ShaderStage) -> Result<ManifestEntry, String> {
        ManifestEntry::portable(
            ManifestKind::Vulkan {
                entry: self.entry.clone(),
                specialization: self.specialization.clone(),
                optimize: self.optimize,
                flip_y: self.flip_y,
                point_size: self.point_size,
            },
            self.spirv_hash,
            stage,
        )
        .map_err(|e| e.to_string())
    }

    fn encode(&self, w: &mut BinWriter) {
        w.u128(self.spirv_hash)
            .str(&self.entry)
            .bool(self.optimize)
            .bool(self.flip_y)
            .bool(self.point_size)
            .u32(self.specialization.len() as u32);
        for &(id, bits) in &self.specialization {
            w.u32(id).u32(bits);
        }
    }

    fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        let spirv_hash = r.u128()?;
        let entry = r.string()?;
        let optimize = r.bool()?;
        let flip_y = r.bool()?;
        let point_size = r.bool()?;
        let count = r.u32()? as usize;
        if count > vk::MAX_SPEC_CONSTANTS {
            return Err("pso manifest: too many Vulkan specialization constants".into());
        }
        let mut specialization = Vec::with_capacity(count);
        for _ in 0..count {
            specialization.push((r.u32()?, r.u32()?));
        }
        let s = Self {
            spirv_hash,
            entry,
            specialization,
            optimize,
            flip_y,
            point_size,
        };
        s.options()?;
        Ok(s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanVertexBinding {
    pub binding: u32,
    pub stride: u32,
    pub per_instance: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanVertexAttr {
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanBlendAttachment {
    pub enable: bool,
    pub src_color: u32,
    pub dst_color: u32,
    pub color_op: u32,
    pub src_alpha: u32,
    pub dst_alpha: u32,
    pub alpha_op: u32,
    pub write_mask: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VulkanRecipe {
    Compute {
        compute: VulkanStageRef,
    },
    Graphics {
        vertex: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        /// `1` = Point, `2` = Line, `3` = Triangle (`MTLPrimitiveTopologyClass`).
        topology_class: u8,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        vertex_bindings: Vec<VulkanVertexBinding>,
        vertex_attrs: Vec<VulkanVertexAttr>,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
    Mesh {
        task: Option<VulkanStageRef>,
        mesh: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
}

impl VulkanRecipe {
    pub fn is_compute(&self) -> bool {
        matches!(self, Self::Compute { .. })
    }

    pub fn stage_refs(&self) -> Vec<(ShaderStage, &VulkanStageRef)> {
        match self {
            Self::Compute { compute } => vec![(ShaderStage::Compute, compute)],
            Self::Graphics {
                vertex, fragment, ..
            } => {
                let mut v = vec![(ShaderStage::Vertex, vertex)];
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
            Self::Mesh {
                task,
                mesh,
                fragment,
                ..
            } => {
                let mut v = Vec::new();
                if let Some(t) = task {
                    v.push((ShaderStage::Amplification, t));
                }
                v.push((ShaderStage::Mesh, mesh));
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
        }
    }

    pub fn entries(&self) -> Vec<ManifestEntry> {
        self.stage_refs()
            .into_iter()
            .filter_map(|(st, r)| r.entry(st).ok())
            .collect()
    }

    pub fn validate_prepared(&self, stages: &[&CompiledShader]) -> Result<(), String> {
        let refs = self.stage_refs();
        if refs.len() != stages.len() {
            return Err("Vulkan recipe stage count mismatch".into());
        }
        for ((expected_stage, sref), shader) in refs.into_iter().zip(stages) {
            let meta = vk::validate_artifact(shader).map_err(|e| e.to_string())?;
            let opts = sref.options()?;
            if shader.stage != expected_stage
                || meta.original_hash != sref.spirv_hash
                || meta.entry != opts.entry
                || meta.flags != opts.flags()
                || meta.specialization != opts.specialization
            {
                return Err(format!(
                    "Vulkan recipe {:?} stage disagrees with compiled artifact",
                    expected_stage
                ));
            }
        }
        Ok(())
    }

    pub fn compile(
        &self,
        pipe: &ShaderPipeline,
        mut read: impl FnMut(u128) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<Arc<CompiledShader>>, String> {
        let mut out = Vec::new();
        for (stage, sref) in self.stage_refs() {
            let bytes = read(sref.spirv_hash)?;
            let opts = sref.options()?;
            out.push(
                pipe.compile_vulkan(&bytes, stage, &opts)
                    .map_err(|e| e.to_string())?,
            );
        }
        self.validate_prepared(&out.iter().map(AsRef::as_ref).collect::<Vec<_>>())?;
        Ok(out)
    }

    pub(super) fn encode(&self, w: &mut BinWriter) {
        w.u8(1); // recipe ABI version
        match self {
            Self::Compute { compute } => {
                w.u8(1);
                compute.encode(w);
            }
            Self::Graphics {
                vertex,
                fragment,
                topology_class,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                vertex_bindings,
                vertex_attrs,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(2);
                vertex.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u8(*topology_class)
                    .u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .u32(vertex_bindings.len() as u32);
                for vb in vertex_bindings {
                    w.u32(vb.binding).u32(vb.stride).bool(vb.per_instance);
                }
                w.u32(vertex_attrs.len() as u32);
                for va in vertex_attrs {
                    w.u32(va.location)
                        .u32(va.binding)
                        .u32(va.format)
                        .u32(va.offset);
                }
                w.bool(*alpha_to_coverage).bool(*rasterizer_discard);
            }
            Self::Mesh {
                task,
                mesh,
                fragment,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(3);
                w.bool(task.is_some());
                if let Some(t) = task {
                    t.encode(w);
                }
                mesh.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .bool(*alpha_to_coverage)
                    .bool(*rasterizer_discard);
            }
        }
    }

    pub(super) fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        let ver = r.u8()?;
        if ver != 1 {
            return Err(format!("pso manifest: unsupported Vulkan recipe version {ver}"));
        }
        match r.u8()? {
            1 => Ok(Self::Compute {
                compute: VulkanStageRef::decode(r)?,
            }),
            2 => {
                let vertex = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let topology_class = r.u8()?;
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let vb_len = r.u32()? as usize;
                if vb_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex bindings".into());
                }
                let mut vertex_bindings = Vec::with_capacity(vb_len);
                for _ in 0..vb_len {
                    vertex_bindings.push(VulkanVertexBinding {
                        binding: r.u32()?,
                        stride: r.u32()?,
                        per_instance: r.bool()?,
                    });
                }
                let va_len = r.u32()? as usize;
                if va_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex attributes".into());
                }
                let mut vertex_attrs = Vec::with_capacity(va_len);
                for _ in 0..va_len {
                    vertex_attrs.push(VulkanVertexAttr {
                        location: r.u32()?,
                        binding: r.u32()?,
                        format: r.u32()?,
                        offset: r.u32()?,
                    });
                }
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::Graphics {
                    vertex,
                    fragment,
                    topology_class,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    vertex_bindings,
                    vertex_attrs,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            3 => {
                let task = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let mesh = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::Mesh {
                    task,
                    mesh,
                    fragment,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            tag => Err(format!("pso manifest: unknown Vulkan recipe kind {tag}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pso_manifest::{decode_recipe, encode_recipe, PsoRecipe, KIND_VULKAN};

    #[test]
    fn vulkan_recipes_roundtrip_and_reject_truncation() {
        let cs = VulkanStageRef {
            spirv_hash: 0x11,
            entry: "main_cs".into(),
            specialization: vec![(0, 7), (3, 0x3f80_0000)],
            optimize: true,
            flip_y: false,
            point_size: false,
        };
        let vs = VulkanStageRef {
            spirv_hash: 0x22,
            entry: "vs".into(),
            specialization: vec![],
            optimize: true,
            flip_y: true,
            point_size: false,
        };
        let fs = VulkanStageRef {
            spirv_hash: 0x33,
            entry: "fs".into(),
            specialization: vec![],
            optimize: false,
            flip_y: false,
            point_size: false,
        };
        for (state, expected_hashes) in [
            (VulkanRecipe::Compute { compute: cs }, vec![0x11]),
            (
                VulkanRecipe::Graphics {
                    vertex: vs,
                    fragment: Some(fs),
                    topology_class: 3,
                    sample_count: 1,
                    color_formats: vec![44],
                    blend: vec![VulkanBlendAttachment {
                        enable: true,
                        src_color: 6,
                        dst_color: 7,
                        color_op: 0,
                        src_alpha: 1,
                        dst_alpha: 0,
                        alpha_op: 0,
                        write_mask: 0xF,
                    }],
                    depth_format: 126,
                    stencil_format: 0,
                    vertex_bindings: vec![VulkanVertexBinding {
                        binding: 0,
                        stride: 16,
                        per_instance: false,
                    }],
                    vertex_attrs: vec![VulkanVertexAttr {
                        location: 0,
                        binding: 0,
                        format: 109,
                        offset: 0,
                    }],
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0x22, 0x33],
            ),
            (
                VulkanRecipe::Mesh {
                    task: Some(VulkanStageRef {
                        spirv_hash: 0x44,
                        entry: "ts".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    mesh: VulkanStageRef {
                        spirv_hash: 0x55,
                        entry: "ms".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    fragment: Some(VulkanStageRef {
                        spirv_hash: 0x66,
                        entry: "fs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    sample_count: 1,
                    color_formats: vec![37],
                    blend: vec![],
                    depth_format: 0,
                    stencil_format: 0,
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0x44, 0x55, 0x66],
            ),
        ] {
            let recipe = PsoRecipe::Vulkan {
                state: Box::new(state),
            };
            let mut hashes = vec![];
            recipe.visit_blob_hashes(|h| hashes.push(h));
            assert_eq!(hashes, expected_hashes);
            let bytes = encode_recipe(&recipe);
            assert_eq!(bytes[1], KIND_VULKAN);
            assert_eq!(decode_recipe(&bytes).unwrap().recipe, recipe);
            for i in 0..bytes.len() {
                assert!(decode_recipe(&bytes[..i]).is_err());
            }
        }
    }
}
