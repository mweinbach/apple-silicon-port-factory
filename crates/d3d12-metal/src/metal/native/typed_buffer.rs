//! Qualify the actual texture buffer copied to a pool slot. The two
//! exceptions below also require the final tracked write at submission.
use super::aliases::Mode;
use crate::metal::resource::{mtl_tex_id, unpack_swizzle, Resource, SWIZZLE_IDENTITY};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    runtime::{buffer_metadata, DescriptorTableEntry as Slot},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::{
    MTLBuffer, MTLPixelFormat, MTLTexture, MTLTextureType, MTLTextureUsage as Usage,
};

// Called after checking the original D3D extent.
// Native registration retains this immutable source and its backing
// buffer through the last submission that uses the published ID.
pub(super) fn source(
    r: &Resource,
    slot: Slot,
    dxgi: u32,
    first: u64,
    count: u32,
    writable: bool,
) -> Option<u64> {
    let (fmt, stride, usage) = match (writable, dxgi) {
        (true, 17) => (
            MTLPixelFormat::RG32Uint,
            8,
            Usage::ShaderRead | Usage::ShaderWrite,
        ),
        (false, 38) => (MTLPixelFormat::RG16Sint, 4, Usage::ShaderRead),
        _ => return None,
    };
    if slot.texture_view_id == 0 {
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
    let offset = first.checked_mul(stride)?;
    let bytes = u64::from(count) * stride;
    let b = r.buffer()?;
    if count == 0
        || slot.metadata != buffer_metadata(bytes, 0, true)
        || (!writable
            && (bytes != u64::from(slot.metadata as u32)
                || slot.gpu_va == 0
                || slot.gpu_va % 4 != 0))
        || b.gpuAddress().checked_add(offset)? != slot.gpu_va
        || offset.checked_add(bytes)? > b.length() as u64
    {
        return None;
    }
    let t = r.buffer_texture_view(fmt, offset, count.into(), writable)?;
    let id = mtl_tex_id(&t);
    (id != 0
        && t.textureType() == MTLTextureType::TypeTextureBuffer
        && t.pixelFormat() == fmt
        && t.width() == count as usize
        && t.bufferOffset() as u64 == offset
        && t.bufferBytesPerRow() as u64 == bytes
        && std::ptr::eq(&*t.buffer()?, b)
        && t.swizzle() == unpack_swizzle(SWIZZLE_IDENTITY)
        && t.usage().contains(usage))
    .then_some(id)
}

fn fixed_table(a: &ResourceAccess) -> bool {
    matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && a.read
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && !a.sampled
        && !a.comparison
}

pub(super) fn fixed(a: &ResourceAccess) -> bool {
    a.class == Class::Uav
        && matches!(a.kind, ResourceKind::TypedBuffer { component: 5 })
        && a.texel_load
        && a.write
        && fixed_table(a)
}

// Native DXIL bound_buffer reads only slot.data and uint(slot.meta).
// pf_load checks each complete word. An identity RG16Sint texel spans
// exactly one such word. The shader never reads the image ID or converts
// its channels. Indexed directories and atomic words have different rules.
pub(super) fn raw_reader(
    producer: ShaderProducer,
    stage: ShaderStage,
    a: &ResourceAccess,
    mode: Mode,
) -> bool {
    producer == ShaderProducer::NativeDxil
        && stage == ShaderStage::Vertex
        && a.class == Class::Srv
        && a.kind == ResourceKind::Raw
        && !a.write
        && !a.texel_load
        && !a.guarded_index()
        && a.indexed_draw.is_none()
        && a.inactive.is_none()
        && fixed_table(a)
        && mode == Mode::Read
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
    fn only_plain_fixed_native_vertex_reads_can_use_the_typed_source() {
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_0,
            flags: 0,
            parameters: vec![
                RootParameter {
                    visibility: 0,
                    kind: RootParameterKind::Constants {
                        shader_register: 0,
                        register_space: 0,
                        num_32bit_values: 4,
                    },
                },
                RootParameter {
                    visibility: 0,
                    kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                        range_type: Class::Srv,
                        register_space: 1,
                        base_shader_register: 3,
                        num_descriptors: 1,
                        flags: 0,
                        offset_in_descriptors_from_table_start: 0,
                    }]),
                },
            ],
            static_samplers: vec![],
        });
        let t = translate(&CompileRequest::new(
            include_bytes!("../../../tests/fixtures/raw_vertex.vs.dxil"),
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap();
        let raw = t
            .access
            .iter()
            .find(|a| a.kind == ResourceKind::Raw)
            .unwrap();
        let native = ShaderProducer::NativeDxil;
        let vs = ShaderStage::Vertex;
        assert!(raw_reader(native, vs, raw, Mode::Read));
        assert!(!raw_reader(ShaderProducer::NativeDxbc, vs, raw, Mode::Read));
        for stage in [ShaderStage::Compute, ShaderStage::Fragment] {
            assert!(!raw_reader(native, stage, raw, Mode::Read));
        }
        // Even an ordinary read can use atomic words because of a peer.
        assert!(!raw_reader(native, vs, raw, Mode::AtomicRead));
        let bad: &[fn(&mut ResourceAccess)] = &[
            |a| a.class = Class::Uav,
            |a| a.kind = ResourceKind::Structured { stride: 4 },
            |a| a.binding = Binding::Heap { index: 0 },
            |a| a.binding = Binding::Root { offset: 0 },
            |a| a.count = Some(2),
            |a| a.count = None,
            // A narrowed dynamic selection still has an SSA index.
            |a| a.index_value = Some(1),
            |a| a.nonuniform = true,
            |a| a.guarded_raw = true,
            |a| a.indexed_draw = Some(ShaderStage::Vertex),
            |a| a.read = false,
            |a| a.write = true,
            |a| a.atomic = true,
            |a| a.globally_coherent = true,
            |a| a.raster_ordered = true,
        ];
        for change in bad {
            let mut other = raw.clone();
            change(&mut other);
            assert!(!raw_reader(native, vs, &other, Mode::Read), "{other:?}");
        }
    }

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
