use super::{change, graph_fixtures as fixture, Op};
use dxil_metal::vulkan_shader::{
    program::{self, tensor::*},
    Failure,
};
use serde_json::json;

fn stage(words: &[u32]) -> program::Stage<'_> {
    program::Stage {
        words,
        model: None,
        entry: "test_graph",
        specialization: &[],
    }
}

#[test]
fn graph_optimization_preserves_external_ids_and_kernel_contracts() {
    use dxil_metal::vulkan_shader::{optimize_entry, optimize_module};
    let mut removed = 0;
    for original in [
        fixture::convolution(),
        fixture::rescale(),
        fixture::widening(),
    ] {
        let optimized = optimize_entry(&original, None, "test_graph").unwrap();
        assert!(optimize_entry(&original, None, "missing").is_err());
        assert!(optimize_entry(
            &original,
            Some(program::ExecutionModel::GLCompute),
            "test_graph"
        )
        .is_err());
        assert_eq!(optimized.words[..5], original[..5]);
        assert_eq!(
            program::entries(&optimized.words),
            program::entries(&original)
        );
        assert_eq!(
            optimized.rewrites > 0,
            optimized.words.len() < original.len()
        );
        removed += optimized.rewrites;
        let again = optimize_module(&optimized.words).unwrap();
        assert_eq!(again.rewrites, 0);
        assert_eq!(again.words, optimized.words);
        let before = translate(&[stage(&original)]).unwrap();
        let after = translate(&[stage(&optimized.words)]).unwrap();
        let mut old = Interface::parse(&before.interface, &before.functions).unwrap();
        let new = Interface::parse(&after.interface, &after.functions).unwrap();
        assert_eq!(
            old.source_sha256 != new.source_sha256,
            optimized.rewrites > 0
        );
        // The sealed function names authenticate the entire plan, including
        // source identity. Both were checked by Interface::parse above.
        if optimized.rewrites > 0 {
            assert!(Interface::parse(&after.interface, &before.functions).is_err());
        }
        let mut renamed = before.msl;
        for (a, b) in old.dispatches.iter_mut().zip(&new.dispatches) {
            renamed = renamed.replace(&a.function, &b.function);
            a.function.clone_from(&b.function);
        }
        assert_eq!(renamed, after.msl);
        old.source_sha256.clone_from(&new.source_sha256);
        assert_eq!(old, new);
    }
    assert!(removed > 0);
}

#[test]
fn graph_links_by_descriptor_and_constant_identity() {
    let words = fixture::convolution();
    let tr = translate(&[stage(&words)]).unwrap();
    assert_eq!(tr.functions.len(), 1);
    let plan = Interface::parse(&tr.interface, &tr.functions).unwrap();
    assert_eq!(plan.dispatches[0].threads_x, 48);
    assert_eq!(plan.dispatches[0].unpredictable_flag_buffer, Some(4));
    let data = vec![1u8; 80];
    let weights = vec![2u8; 24];
    let bias = 3i32.to_le_bytes();
    let x = Shape::from_vulkan("VK_FORMAT_R8_UINT", &[2, 4, 5, 2]).unwrap();
    let w = Shape::from_vulkan("VK_FORMAT_R8_SINT", &[3, 2, 2, 2]).unwrap();
    assert!(Shape::from_vulkan("VK_FORMAT_R8_UNORM", &[2, 4, 5, 2]).is_err());
    assert!(Shape::from_vulkan("VK_FORMAT_R32_SFLOAT", &[32768, 32768]).is_err());
    let b = Shape {
        element: Element::I32,
        dimensions: vec![1],
    };
    let mut inputs = [
        Input {
            resource: Resource::GraphConstant(6),
            shape: &b,
            bytes: &bias,
        },
        Input {
            resource: Resource::Descriptor { set: 4, binding: 6 },
            shape: &x,
            bytes: &data,
        },
        Input {
            resource: Resource::GraphConstant(17),
            shape: &w,
            bytes: &weights,
        },
    ];
    assert_eq!(plan.bind(&inputs).unwrap().len(), 3);
    assert!(plan.bind(&inputs[..2]).is_err());
    inputs[1].resource = Resource::Descriptor { set: 1, binding: 3 };
    assert!(plan.bind(&inputs).is_err());
    inputs[1].resource = Resource::Descriptor { set: 4, binding: 6 };
    inputs[2].resource = Resource::GraphConstant(6);
    assert!(plan.bind(&inputs).is_err());
    inputs[2].resource = Resource::GraphConstant(17);
    inputs[2].bytes = &weights[..23];
    assert!(plan.bind(&inputs).is_err());
    inputs[2].bytes = &weights;
    let wrong = Shape {
        element: Element::I8,
        dimensions: vec![2, 3, 2, 2],
    };
    inputs[2].shape = &wrong;
    assert!(plan.bind(&inputs).is_err());
    let wrong_type = Shape {
        element: Element::F32,
        dimensions: vec![1],
    };
    inputs[2].shape = &w;
    inputs[0].shape = &wrong_type;
    assert!(plan.bind(&inputs).is_err());
}

#[test]
fn graph_replay_rechecks_layout_arithmetic_and_exports() {
    let words = fixture::rescale();
    let tr = translate(&[stage(&words)]).unwrap();
    let plan = Interface::parse(&tr.interface, &tr.functions).unwrap();
    assert_eq!(plan.dispatches.len(), 2);
    assert_ne!(tr.functions[0], tr.functions[1]);
    assert!(Interface::parse(&tr.interface, &tr.functions[..1]).is_err());
    let mut swapped = tr.functions.clone();
    swapped.reverse();
    assert!(Interface::parse(&tr.interface, &swapped).is_err());
    for (pointer, value) in [
        ("/schema", json!("arm_graph/v2")),
        ("/execution/descriptor_array_element", json!(1)),
        ("/execution/vulkan_formats/VK_FORMAT_R8_SINT", json!("i16")),
        ("/dispatches/0/threads_x", json!(0)),
        ("/dispatches/1/unpredictable_flag_buffer", json!(null)),
        ("/dispatches/1/operation/shift/1", json!(1)),
        ("/dispatches/1/operation/multiplier/0", json!(-1)),
        ("/dispatches/1/operation/per_channel", json!(false)),
        ("/dispatches/1/operation/input_zp", json!(2)),
        ("/dispatches/1/operation/output_zp", json!(4)), // valid, but a different program
        ("/dispatches/1/buffers/0", json!(0)),
        ("/tensors/12/bytes", json!(8)),
        ("/tensors/12/shape/dimensions/0", json!(0)),
        ("/tensors/12/storage/binding", json!(0)),
    ] {
        let mut bad = tr.interface.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(Interface::parse(&bad, &tr.functions).is_err(), "{pointer}");
    }
}

#[test]
fn reject_invalid_operator_parameters_before_naming_kernels() {
    let geometry = fixture::convolution_geometry;
    let rescale = fixture::rescale_parameters;
    for words in [
        // Extra bottom row gives the same floored output height, but TOSA
        // requires an exact division by the stride.
        geometry([1, 1, 0, 1], [2, 1], [2, 2]),
        geometry([1, 0, 0, 1], [0, 1], [2, 2]),
        geometry([1, 0, 0, 1], [2, 1], [0, 2]),
        geometry([u32::MAX, 0, 0, 1], [2, 1], [2, 2]),
        rescale(&[1, 2, 3], &[1, 30, 31], 3),
        rescale(&[1, 2, 3], &[32, 63, 31], 3),
        rescale(&[1, u32::MAX, 3], &[32, 30, 31], 3),
        rescale(&[1, 2], &[32, 30], 3),
        rescale(&[1, 2, 3], &[32, 30, 31], 2),
    ] {
        assert!(translate(&[stage(&words)]).is_err());
    }
}

#[test]
fn graph_output_indices_survive_reordered_assignments() {
    let words = fixture::widening();
    let tr = translate(&[stage(&words)]).unwrap();
    let plan = Interface::parse(&tr.interface, &tr.functions).unwrap();
    let [first, second] = &plan.dispatches[..] else {
        panic!("two nodes")
    };
    let mid = first.buffers[1];
    assert_eq!(second.buffers[0], mid);
    assert!(matches!(
        plan.tensors[&mid].storage,
        Storage::Output {
            index: 1,
            set: 2,
            binding: 8,
            ..
        }
    ));
    assert!(matches!(
        plan.tensors[&second.buffers[1]].storage,
        Storage::Output {
            index: 0,
            set: 1,
            binding: 3,
            ..
        }
    ));
    let mut bad = words;
    change(&mut bad, Op::GraphSetOutputARM, 0, 1, 11);
    assert!(translate(&[stage(&bad)]).is_err());
}

#[test]
fn graph_rejects_unimplemented_or_inconsistent_source() {
    let words = fixture::convolution();
    let s = stage(&words);
    assert!(translate(&[]).is_err());
    assert!(translate(&[s, s]).is_err());
    assert!(translate(&[program::Stage {
        entry: "other",
        ..s
    }])
    .is_err());
    assert!(translate(&[program::Stage {
        model: Some(spirv::ExecutionModel::GLCompute),
        ..s
    }])
    .is_err());
    assert!(translate(&[program::Stage {
        specialization: &[(1, 0)],
        ..s
    }])
    .is_err());
    for end in 0..words.len() {
        assert!(translate(&[stage(&words[..end])]).is_err());
    }
    for (op, n, index, value) in [
        (Op::ExtInstImport, 0, 1, 0),       // unknown instruction set
        (Op::ExtInst, 0, 3, 500),           // unknown operator
        (Op::ExtInst, 0, 2, 1),             // wrong imported set
        (Op::ExtInst, 0, 7, 11),            // wrong accumulator enum
        (Op::ExtInst, 0, 10, 12),           // NHWC input as OHWI weights
        (Op::ExtInst, 0, 11, 12),           // incompatible bias
        (Op::ExtInst, 0, 4, 12),            // runtime input used as a required constant
        (Op::GraphConstantARM, 1, 2, 17),   // duplicate model constant ID
        (Op::GraphInputARM, 0, 2, 6),       // Boolean index
        (Op::GraphSetOutputARM, 0, 0, 12),  // wrong result type
        (Op::GraphEntryPointARM, 0, 0, 12), // wrong graph
        (Op::TypeGraphARM, 0, 1, 2),        // no outputs
        (Op::TypeTensorARM, 0, 2, 11),      // rank and array length disagree
        (Op::Constant, 1, 2, u32::MAX),     // unrepresentable shape
        (Op::Constant, 1, 2, 3),            // inconsistent batch
        (Op::Decorate, 0, 1, 0),            // unsupported decoration
        (Op::TypeInt, 1, 2, 1),             // signed SPIR-V declaration for TOSA bytes
    ] {
        let mut bad = words.clone();
        change(&mut bad, op, n, index, value);
        assert!(translate(&[stage(&bad)]).is_err(), "{op:?} {n} {index}");
    }
    let mut bad = fixture::rescale();
    change(&mut bad, Op::ExtInst, 1, 3, 500);
    assert!(matches!(
        translate(&[stage(&bad)]),
        Err(Failure::Unsupported(_))
    ));
}
