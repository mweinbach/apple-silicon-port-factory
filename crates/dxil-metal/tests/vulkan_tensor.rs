//! Offline producer and physical-device replay commands live in ARM_TENSORS.md.
#[path = "vulkan_tensor/fixtures.rs"]
mod fixtures;

use dxil_metal::spirv_metal::{
    self as sm,
    extensions::tensor::{Format, Interface, REQUIREMENT},
    MetalSlot, ShaderOptions, ShaderSource,
};
use fixtures::{bytes, change, shader};
use spirv::{ExecutionModel as Model, Op};

fn options(model: Model) -> ShaderOptions {
    let mut options = ShaderOptions {
        point_size: model == Model::Vertex,
        ..Default::default()
    };
    options.bindings.slots.insert((3, 7), MetalSlot::Buffer(6));
    options.bindings.slots.insert((2, 9), MetalSlot::Buffer(4));
    options.bindings.sizes_buffer = 11;
    options
}

fn translate(w: &[u32], model: Model) -> Result<sm::ShaderTranslation, dxil_metal::Error> {
    sm::translate(
        ShaderSource::Spirv(&bytes(w)),
        &options(model),
        sm::MetalTarget::macos(26, 0).msl,
    )
}

#[test]
fn tensor_bindings_follow_the_original_descriptor_and_reflect_the_final_slot() {
    for model in [Model::GLCompute, Model::Vertex, Model::Fragment] {
        let w = shader(model);
        let result = translate(&w, model).unwrap();
        assert_eq!(result.spirv_capabilities(), [1, 4174]);
        let json: serde_json::Value =
            serde_json::from_str(&result.translation().reflection.json).unwrap();
        let text = &result.requirements()[REQUIREMENT];
        assert_eq!(json["requirements"][REQUIREMENT], *text);
        let interface = Interface::parse(text).unwrap();
        assert_eq!(
            (interface.sizes_buffer, interface.sizes_word_count),
            (11, 2)
        );
        assert_eq!(interface.buffers.len(), 2);
        let b = interface
            .buffers
            .iter()
            .find(|b| b.variable_id == 20)
            .unwrap();
        assert_eq!(
            (b.set, b.binding, b.buffer, b.rank, b.writable),
            (3, 7, 6, 2, false)
        );
        assert!(interface
            .buffers
            .iter()
            .any(|b| b.variable_id == 21 && b.buffer == 4 && b.writable));
        assert_eq!(b.format, Format::R32Sint);
        let pack = |dim: &[u32], strides: Option<&[u64]>, n| {
            b.pack(Format::R32Sint, dim, strides, &vec![0; n])
        };
        let view = pack(&[2, 3], Some(&[20, 4]), 32).unwrap();
        assert_eq!(view[..16], bytes(&[2, 3, 5, 1]));
        assert_eq!(pack(&[2, 3], None, 24).unwrap()[..16], bytes(&[2, 3, 3, 1]));
        for bad in [
            pack(&[2], None, 24),
            pack(&[2, 0], None, 24),
            pack(&[2, 3], Some(&[8, 4]), 24),
            pack(&[2, 3], Some(&[13, 4]), 32),
            pack(&[2, 3], Some(&[24, 8]), 64),
            pack(&[2, 3], None, 20),
            pack(&[u32::MAX, 3], None, 24),
            pack(&[2, 3], Some(&[u64::MAX - 3, 4]), 32),
            b.pack(Format::R32Uint, &[2, 3], None, &[0; 24]),
        ] {
            assert!(bad.is_err());
        }
        assert!(Interface::parse(&text.replace("arm_tensor/v1", "arm_tensor/v2")).is_err());
        let mut other = options(model);
        other.bindings.slots.insert((3, 7), MetalSlot::Buffer(5));
        let other = sm::translate(
            ShaderSource::Spirv(&bytes(&w)),
            &other,
            sm::MetalTarget::macos(26, 0).msl,
        )
        .unwrap();
        assert_ne!(result.request_key(), other.request_key());
    }
}

#[test]
fn unsupported_operands_and_inconsistent_interfaces_fail_before_emission() {
    for (op, n, index, value) in [
        (Op::TensorReadARM, 0, 4, 8),      // visibility
        (Op::TensorReadARM, 0, 5, 11),     // wrong replacement type
        (Op::TensorReadARM, 0, 2, 43),     // non-readable
        (Op::TensorWriteARM, 0, 0, 42),    // non-writable
        (Op::TensorWriteARM, 0, 1, 44),    // rank mismatch
        (Op::TensorQuerySizeARM, 0, 3, 7), // axis == rank
        (Op::TypeTensorARM, 0, 2, 5),      // rank zero
        (Op::Load, 0, 2, 41),              // non-descriptor
        (Op::Decorate, 1, 1, 0),           // lost binding
    ] {
        let mut w = shader(Model::GLCompute);
        change(&mut w, op, n, index, value);
        assert!(
            translate(&w, Model::GLCompute).is_err(),
            "{op:?} {index} {value}"
        );
    }
    let mut w = shader(Model::GLCompute);
    w[3] = 0x003f_ffff;
    assert!(translate(&w, Model::GLCompute).is_err());
}

#[cfg(feature = "metal")]
#[path = "vulkan_tensor/offline.rs"]
mod offline;

#[cfg(feature = "metal")]
#[path = "vulkan_tensor/metal.rs"]
mod metal;

#[path = "vulkan_tensor/graph.rs"]
mod graph;
#[cfg(feature = "metal")]
#[path = "vulkan_tensor/graph_device.rs"]
mod graph_device;
#[path = "vulkan_tensor/graph_fixtures.rs"]
mod graph_fixtures;
