//! The library, descriptor layout and shader keys determine which archive
//! entries must be available. Depth and raster state are dynamic in Metal.
//! A portable recipe does not carry those states, so it must prewarm the
//! companion even when replaying the recipe with default depth state.
use super::{MeshDesc, MtlComputePso, MtlLibrary};
use crate::state::{BlendState, DepthStencilState, RasterState};
use dxil_metal::{
    hash::KeyHasher, native::NativeBindings, native_dxil::indexed::draw::visibility,
    native_dxil::ResourceKind, pso_cache::PipelineCache, CompiledShader, DescriptorRangeType,
    ShaderProducer, StageInfo,
};
use objc2::rc::Retained;
use objc2_metal::{MTLCompareFunction, MTLDepthClipMode, MTLTriangleFillMode};

pub(super) struct Companion {
    pub key: u128,
    entry: String,
}

impl Companion {
    pub fn plan(
        d: &MeshDesc,
        mesh: &CompiledShader,
        pixel: Option<&CompiledShader>,
    ) -> Result<Option<Self>, String> {
        let Some(ps) = pixel else { return Ok(None) };
        if d.amplification.is_some()
            || d.sample_count != 1
            || d.dsv_format != 40 // DXGI_FORMAT_D32_FLOAT
            || d.sample_mask & 1 == 0
            || mesh.producer != ShaderProducer::NativeDxil
            || !matches!(&mesh.reflection.info, StageInfo::Mesh { primitive_topology: 2, .. })
        {
            return Ok(None);
        }
        let Some(entry) = visibility::companion(ps).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        if !read_only(mesh) {
            return Ok(None);
        }
        let mut key = KeyHasher::new("d3d12-metal fragment visibility compute v1");
        key.u128(ps.key);
        key.bytes(entry.as_bytes());
        Ok(Some(Self {
            key: key.finish(),
            entry,
        }))
    }

    pub fn build(
        self,
        cache: &PipelineCache,
        library: &MtlLibrary,
    ) -> Result<Retained<MtlComputePso>, String> {
        cache
            .compute_pipeline_from_function(Some(self.key), library, &self.entry)
            .map_err(|e| format!("fragment visibility kernel {:032x}: {e}", self.key))
    }
}

pub(super) fn read_only(mesh: &CompiledShader) -> bool {
    // The preflight runs before the original mesh work. Exclude every
    // possible writer. Keep the runtime's conservative UAV hazard masks
    // intact even if native reflection proves the shader only reads.
    let Some(NativeBindings::Dxil(rows)) = mesh.native_bindings.as_ref() else {
        return false;
    };
    if rows.iter().any(|r| {
        r.write
            || r.atomic
            || r.globally_coherent
            || r.raster_ordered
            || r.counter
            || r.inactive.is_some()
            || (r.class == DescriptorRangeType::Uav
                && (!r.read
                    || r.kind != ResourceKind::Raw
                    || r.count != Some(1)
                    || r.index_value.is_some()))
    }) {
        return false;
    }
    true
}

pub(super) fn eligible(ds: &DepthStencilState, rs: &RasterState, blend: &BlendState) -> bool {
    ds.depth_compare == MTLCompareFunction::Equal
        && !ds.depth_write
        && !ds.depth_bounds
        && ds.front.is_none()
        && ds.back.is_none()
        && rs.fill == MTLTriangleFillMode::Fill
        && rs.depth_clip == MTLDepthClipMode::Clip
        && rs.depth_bias == 0.0
        && rs.slope_scale == 0.0
        && rs.bias_clamp == 0.0
        && rs.forced_sample_count == 0
        && !rs.unsupported_conservative
        && !rs.non_aliased_lines
        && !blend.alpha_to_coverage
        && blend.unsupported_logic_ops.is_empty()
        && blend.invalid.is_empty()
        && !blend.dual_source
        && !blend.attachments.iter().any(|a| a.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_equality_must_be_unbiased_and_read_only() {
        let ds = DepthStencilState {
            depth_compare: MTLCompareFunction::Equal,
            depth_write: false,
            ..DepthStencilState::default()
        };
        let r = RasterState::default();
        let b = crate::state::blend_state(&crate::state::BlendDesc::default());
        assert!(eligible(&ds, &r, &b));
        for depth in [
            DepthStencilState {
                depth_write: true,
                ..ds
            },
            DepthStencilState {
                depth_compare: MTLCompareFunction::LessEqual,
                ..ds
            },
            DepthStencilState {
                depth_bounds: true,
                ..ds
            },
        ] {
            assert!(!eligible(&depth, &r, &b));
        }
        for raster in [
            RasterState {
                depth_clip: MTLDepthClipMode::Clamp,
                ..r
            },
            RasterState {
                depth_bias: 1.0,
                ..r
            },
            RasterState {
                bias_clamp: f32::NAN,
                ..r
            },
            RasterState {
                slope_scale: 0.001,
                ..r
            },
            RasterState {
                forced_sample_count: 1,
                ..r
            },
            RasterState {
                unsupported_conservative: true,
                ..r
            },
        ] {
            assert!(!eligible(&ds, &raster, &b));
        }
        assert!(!eligible(
            &ds,
            &r,
            &BlendState {
                alpha_to_coverage: true,
                ..b
            }
        ));
    }
}
