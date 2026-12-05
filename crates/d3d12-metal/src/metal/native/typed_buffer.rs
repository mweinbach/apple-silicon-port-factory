//! Additional read_write texture buffers. Apple's texture-buffer format
//! table lists separate reads and writes for RG32Uint. Qualify the actual
//! source of the pool copy, then check the execution device at submission.
use crate::metal::resource::{mtl_tex_id, unpack_swizzle, Resource, SWIZZLE_IDENTITY};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    runtime::{buffer_metadata, DescriptorTableEntry as Slot},
    DescriptorRangeType as Class,
};
use objc2_metal::{
    MTLBuffer, MTLPixelFormat, MTLTexture, MTLTextureType, MTLTextureUsage as Usage,
};

// Called for a writable view after checking the original D3D extent.
// Native registration retains this immutable source and its backing
// buffer through the last submission that uses the published ID.
pub(super) fn source(r: &Resource, slot: Slot, dxgi: u32, first: u64, count: u32) -> Option<u64> {
    if dxgi != 17 || slot.texture_view_id == 0 {
        return None;
    }
    let d = &r.desc;
    const ROW_MAJOR: u32 = 1; // D3D12_TEXTURE_LAYOUT_ROW_MAJOR
    if !d.is_buffer()
        || d.Format != 0
        || d.Height != 1
        || d.DepthOrArraySize != 1
        || d.MipLevels != 1
        || d.SampleCount != 1
        || d.SampleQuality != 0
        || d.Layout != ROW_MAJOR
    {
        return None;
    }
    let offset = first.checked_mul(8)?;
    let bytes = u64::from(count) * 8;
    let b = r.buffer()?;
    let fmt = MTLPixelFormat::RG32Uint;
    if count == 0
        || slot.metadata != buffer_metadata(bytes, 0, true)
        || b.gpuAddress().checked_add(offset)? != slot.gpu_va
        || offset.checked_add(bytes)? > b.length() as u64
    {
        return None;
    }
    let t = r.buffer_texture_view(fmt, offset, count.into(), true)?;
    let id = mtl_tex_id(&t);
    (id != 0
        && t.textureType() == MTLTextureType::TypeTextureBuffer
        && t.pixelFormat() == fmt
        && t.width() == count as usize
        && t.bufferOffset() as u64 == offset
        && t.bufferBytesPerRow() as u64 == bytes
        && std::ptr::eq(&*t.buffer()?, b)
        && t.swizzle() == unpack_swizzle(SWIZZLE_IDENTITY)
        && t.usage().contains(Usage::ShaderRead | Usage::ShaderWrite))
    .then_some(id)
}

pub(super) fn fixed(a: &ResourceAccess) -> bool {
    a.class == Class::Uav
        && matches!(a.kind, ResourceKind::TypedBuffer { component: 5 })
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && a.read
        && a.texel_load
        && a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && !a.sampled
        && !a.comparison
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::{
        native_dxil::{translate, RootIndex},
        CompileOptions, CompileRequest, DescriptorRange, RootParameter, RootParameterKind,
        RootSignature, RootSignatureDesc, RootSignatureVersion,
    };

    #[test]
    fn only_fixed_unsigned_load_and_store_arguments_qualify() {
        let range = |space, first, count| DescriptorRange {
            range_type: Class::Uav,
            register_space: space,
            base_shader_register: first,
            num_descriptors: count,
            flags: 0,
            offset_in_descriptors_from_table_start: first,
        };
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            flags: 0,
            parameters: vec![RootParameter {
                visibility: 0,
                kind: RootParameterKind::DescriptorTable(vec![range(0, 1, 1), range(1, 2, 2)]),
            }],
            static_samplers: vec![],
        });
        let shader = include_bytes!("../../../tests/fixtures/typed_rg_rw.cs.dxil");
        let t = translate(&CompileRequest::new(
            shader,
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap();
        assert_eq!(t.access.iter().filter(|a| fixed(a)).count(), 2);
        let a = t.access.iter().find(|a| a.register == 2).unwrap();
        assert!(a.needs_texture_read_write(&t.access));
        let bad: &[fn(&mut ResourceAccess)] = &[
            |a| a.class = Class::Srv,
            |a| a.kind = ResourceKind::TypedBuffer { component: 4 },
            |a| a.binding = Binding::Heap { index: 2 },
            |a| a.count = None,
            |a| a.count = Some(2),
            |a| a.index_value = Some(7),
            |a| {
                a.root_index = Some(RootIndex {
                    offset: 0,
                    shift: 0,
                    mask: 1,
                    add: 1,
                })
            },
            |a| a.nonuniform = true,
            |a| a.read = false,
            |a| a.texel_load = false,
            |a| a.write = false,
            |a| a.atomic = true,
            |a| a.counter = true,
            |a| a.globally_coherent = true,
            |a| a.raster_ordered = true,
            |a| a.sampled = true,
            |a| a.comparison = true,
        ];
        for change in bad {
            let mut other = a.clone();
            change(&mut other);
            assert!(!fixed(&other), "{other:?}");
        }
    }
}
