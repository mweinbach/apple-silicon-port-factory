//! A linked fragment can already export a float register's bits to R32_UINT.
//! For a matching pair of reads on one such image, leave the integer load
//! alone and sample a float view of the same words. This is a compatibility
//! choice for a mismatched SRV. The export alone says nothing about the
//! contents of any input. Submission must prove the shared publication.
use crate::types::{dim, resource_flags, ResourceDesc};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    CompiledShader, DescriptorRangeType as Class, ShaderProducer, ShaderStage, StageInfo,
};

pub(in crate::metal) fn render_image(d: &ResourceDesc) -> bool {
    d.Format == 42
        && d.Dimension == dim::TEXTURE2D
        && d.DepthOrArraySize == 1
        && d.SampleCount == 1
        && d.SampleQuality == 0
        && d.mip_levels() == 1
        && d.Flags & resource_flags::ALLOW_RENDER_TARGET != 0
        && d.Flags & (resource_flags::DENY_SHADER_RESOURCE | resource_flags::ALLOW_DEPTH_STENCIL)
            == 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Sample,
    Load,
}

// Use the original requirement, before any narrowing by a root constant.
pub(super) fn access(shader: &CompiledShader, a: &ResourceAccess) -> Option<Access> {
    if shader.stage != ShaderStage::Fragment
        || shader.producer != ShaderProducer::NativeDxil
        || !matches!(&shader.reflection.info, StageInfo::LinkedFragment { outputs, .. }
            if outputs.float_bits_to_uint != 0)
        || a.class != Class::Srv
        || !matches!(a.binding, Binding::Table { .. })
        || a.count != Some(1)
        || a.index_value.is_some()
        || a.root_index.is_some()
        || a.guarded_index()
        || a.indexed_draw.is_some()
        || a.nonuniform
        || !a.read
        || a.write
        || a.atomic
        || a.counter
        || a.globally_coherent
        || a.raster_ordered
        || a.comparison
    {
        return None;
    }
    match (a.kind, a.sampled, a.texel_load) {
        (ResourceKind::Texture2d { component: 9 }, true, false) => Some(Access::Sample),
        (ResourceKind::Texture2d { component: 5 }, false, true) => Some(Access::Load),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_readable_single_image_uint_targets_need_a_float_view() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 7,
            Height: 5,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 42,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        assert!(render_image(&d));
        assert!(render_image(&ResourceDesc {
            Flags: d.Flags | resource_flags::ALLOW_UNORDERED_ACCESS,
            ..d
        }));
        for other in [
            ResourceDesc { Format: 39, ..d },
            ResourceDesc { Format: 41, ..d },
            ResourceDesc { Format: 43, ..d },
            ResourceDesc { Flags: 0, ..d },
            ResourceDesc {
                Flags: d.Flags | resource_flags::DENY_SHADER_RESOURCE,
                ..d
            },
            ResourceDesc {
                Dimension: dim::TEXTURE1D,
                Height: 1,
                ..d
            },
            ResourceDesc {
                DepthOrArraySize: 2,
                ..d
            },
            ResourceDesc { MipLevels: 0, ..d },
            ResourceDesc { MipLevels: 2, ..d },
            ResourceDesc {
                SampleCount: 4,
                ..d
            },
            ResourceDesc {
                SampleQuality: 1,
                ..d
            },
        ] {
            assert!(!render_image(&other), "{other:?}");
        }
    }
}
