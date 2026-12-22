use super::{offline::*, *};
use dxil_metal::vulkan_store::digest;
use serde_json::json;
use std::fs;

pub const GRAPHS: [(&str, &str); 3] = [
    (
        "pool",
        "simple_tensor_and_data_graph/spirv/pooling.spvasm.spv",
    ),
    ("conv", "spirv/conv2d.spvasm.spv"),
    (
        "quant",
        "tensor_image_aliasing/spirv/conv2d_int8.spvasm.spv",
    ),
];

#[test]
#[ignore = "requires the external Vulkan-Samples shaders, spirv-val and Xcode Metal"]
fn build_graphs() {
    use dxil_metal::vulkan_shader::program::{self, tensor};
    fs::create_dir_all(dir()).unwrap();
    let tools = sm::MetalToolchain::discover(sm::MetalTarget::macos(26, 0)).unwrap();
    let build = |name: &str, source: Vec<u8>, entry: &str| {
        validate(name, &source);
        let words = source
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect::<Vec<_>>();
        let result = tensor::translate(&[program::Stage {
            words: &words,
            entry,
            model: None,
            specialization: &[],
        }])
        .unwrap();
        let plan = tensor::Interface::parse(&result.interface, &result.functions).unwrap();
        let sha = digest(&source);
        assert_eq!(plan.source_sha256, sha);
        fs::write(dir().join(format!("{name}.metal")), &result.msl).unwrap();
        let lib = tools.compile(&result.msl).unwrap();
        fs::write(dir().join(format!("{name}.metallib")), &lib).unwrap();
        record(
            name,
            json!({"source":sha,"library":digest(&lib),"functions":result.functions,"interface":result.interface,"toolchain":tools.identity()}),
        );
        eprintln!(
            "{name} {sha} {} offline bytes, {} kernels",
            lib.len(),
            result.functions.len()
        );
    };
    for (name, rel) in GRAPHS {
        let input = fs::read(samples().join(rel)).unwrap();
        let original = dxil_metal::vulkan_store::programs::words(&input).unwrap();
        build(name, input, "main");
        let output = dxil_metal::vulkan_shader::optimize_entry(&original, None, "main").unwrap();
        assert!(output.rewrites > 0 && output.words.len() < original.len());
        build(&format!("{name}-optimized"), bytes(&output.words), "main");
    }
    build(
        "asymmetric",
        bytes(&graph_fixtures::convolution()),
        "test_graph",
    );
    build("rounding", bytes(&graph_fixtures::rescale()), "test_graph");
    build("widen", bytes(&graph_fixtures::widening()), "test_graph");
}

use dxil_metal::vulkan_shader::program::{
    self,
    tensor::{self, Element, Execution, Input, Pipeline, Resource, Shape},
};
use metal::floats;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};

fn open(device: &ProtocolObject<dyn MTLDevice>, name: &str) -> Pipeline {
    let saved = read(name);
    let bytes = fs::read(dir().join(format!("{name}.metallib"))).unwrap();
    assert_eq!(digest(&bytes), saved["library"]);
    let functions: Vec<program::Function> =
        serde_json::from_value(saved["functions"].clone()).unwrap();
    let interface = &saved["interface"];
    assert_eq!(interface["source_sha256"], saved["source"]);
    let library = program::load_library(device, &bytes).unwrap();
    tensor::link(device, &library, &functions, interface).unwrap();
    // A real library for a different plan must fail even if both export kernels.
    let other = read(if name == "pool" { "conv" } else { "pool" });
    let wrong: Vec<program::Function> = serde_json::from_value(other["functions"].clone()).unwrap();
    assert!(tensor::link(device, &library, &wrong, &other["interface"]).is_err());
    assert!(tensor::link(device, &library, &[], interface).is_err());
    let pipeline = Pipeline::new(device, &library, &functions, interface).unwrap();
    assert!(pipeline.execute(&[]).is_err());
    eprintln!(
        "{name}: linked {} stored kernels, rejected mismatched library and absent inputs",
        functions.len()
    );
    pipeline
}

const INPUT: Resource = Resource::Descriptor { set: 0, binding: 0 };
const AUTHORED: Resource = Resource::Descriptor { set: 4, binding: 6 };
use Resource::GraphConstant as Constant;

fn run(p: &Pipeline, data: &[(Resource, Element, &[u32], &[u8])]) -> Execution {
    let shapes: Vec<_> = data
        .iter()
        .map(|(_, element, dims, _)| Shape {
            element: *element,
            dimensions: dims.to_vec(),
        })
        .collect();
    let mut inputs: Vec<_> = data
        .iter()
        .zip(&shapes)
        .map(|(&(resource, _, _, bytes), shape)| Input {
            resource,
            shape,
            bytes,
        })
        .collect();
    inputs.reverse();
    p.execute(&inputs).unwrap()
}

fn output(mut execution: Execution, authored: bool, element: Element, dims: &[u32]) -> Vec<u8> {
    assert_eq!(execution.unpredictable_dispatches, Vec::<usize>::new());
    assert_eq!(execution.outputs.len(), 1);
    let out = execution.outputs.pop().unwrap();
    assert_eq!(
        (out.set, out.binding),
        if authored { (1, 3) } else { (0, 1) }
    );
    assert_eq!(out.shape.element, element);
    assert_eq!(out.shape.dimensions, dims);
    out.bytes
}

fn fp(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

// Independent f64 reference and per-element sum of absolute terms. Check
// both a local error limit and the mean squared normalized error. This is
// a focused comparison, not the TOSA conformance suite.
fn compare(label: &str, actual: &[f32], reference: &[(f64, f64)], terms: f64) {
    assert_eq!(actual.len(), reference.len());
    let mut max = 0f64;
    let mut sum2 = 0.;
    for (&v, &(expected, magnitude)) in actual.iter().zip(reference) {
        let unit = (magnitude * 2f64.powi(-24)).max(f32::MIN_POSITIVE as f64);
        let err = (v as f64 - expected).abs() / unit;
        assert!(err <= 2. * terms, "{label}: {v} vs {expected}, error {err}");
        max = max.max(err);
        sum2 += err * err;
    }
    let mean2 = sum2 / actual.len() as f64;
    assert!(mean2 <= 1.6 * terms);
    eprintln!(
        "{label}: {} values, max normalized error {max:.5}, mean square {mean2:.5}",
        actual.len()
    );
}

fn pooling(p: &Pipeline) {
    let src: Vec<f32> = (0..300)
        .map(|i| ((i * 17) % 47 - 21) as f32 / 13.)
        .collect();
    let result = run(p, &[(INPUT, Element::F32, &[1, 10, 10, 3], &floats(&src))]);
    let mut expected = Vec::new();
    for y in 0usize..5 {
        for x in 0usize..5 {
            for c in 0..3 {
                let mut values = Vec::new();
                for iy in (2 * y).saturating_sub(1)..=2 * y + 1 {
                    for ix in (2 * x).saturating_sub(1)..=2 * x + 1 {
                        values.push(src[(iy * 10 + ix) * 3 + c] as f64);
                    }
                }
                let n = values.len() as f64;
                expected.push((
                    values.iter().sum::<f64>() / n,
                    values.iter().map(|x| x.abs()).sum::<f64>() / n,
                ));
            }
        }
    }
    compare(
        "pool",
        &fp(&output(result, false, Element::F32, &[1, 5, 5, 3])),
        &expected,
        9.,
    );
    // A finite average can have an overflowing unnormalized FP32 sum.
    let large = f32::MAX / 2.;
    let result = run(
        p,
        &[(INPUT, Element::F32, &[1, 10, 10, 3], &floats(&[large; 300]))],
    );
    compare(
        "large finite pool",
        &fp(&output(result, false, Element::F32, &[1, 5, 5, 3])),
        &[(large as f64, large as f64); 75],
        9.,
    );
}

fn convolution(p: &Pipeline) {
    let mut src: Vec<f32> = (0..1200)
        .map(|i| ((i * 29) % 67 - 31) as f32 / 23.)
        .collect();
    let mut weights: Vec<f32> = (0..81).map(|i| ((i * 13) % 29 - 11) as f32 / 31.).collect();
    let mut bias = [0.25, -0.7, 1.125];
    let execute = |src: &[f32], weights: &[f32], bias: &[f32]| {
        let result = run(
            p,
            &[
                (INPUT, Element::F32, &[1, 20, 20, 3], &floats(src)),
                (Constant(0), Element::F32, &[3, 3, 3, 3], &floats(weights)),
                (Constant(1), Element::F32, &[3], &floats(bias)),
            ],
        );
        fp(&output(result, false, Element::F32, &[1, 20, 20, 3]))
    };
    let mut previous = None;
    for _ in 0..2 {
        let actual = execute(&src, &weights, &bias);
        let mut expected = Vec::new();
        for y in 0..20i32 {
            for x in 0..20i32 {
                for (oc, &offset) in bias.iter().enumerate() {
                    let mut sum = 0.;
                    let mut magnitude = 0.;
                    for sy in (y - 1).max(0)..=(y + 1).min(19) {
                        for sx in (x - 1).max(0)..=(x + 1).min(19) {
                            for ic in 0..3 {
                                let w = ((oc * 3 + (sy - y + 1) as usize) * 3
                                    + (sx - x + 1) as usize)
                                    * 3
                                    + ic;
                                let value = src[(sy * 20 + sx) as usize * 3 + ic] as f64
                                    * weights[w] as f64;
                                sum += value;
                                magnitude += value.abs();
                            }
                        }
                    }
                    expected.push((sum + offset as f64, magnitude + f64::from(offset).abs()));
                }
            }
        }
        compare("conv", &actual, &expected, 28.);
        assert_ne!(previous.as_ref(), Some(&actual));
        previous = Some(actual);
        weights.reverse();
        bias.rotate_left(1);
    }
    src[0] = f32::NAN;
    let nan = execute(&src, &weights, &bias);
    for (i, v) in nan.iter().enumerate() {
        assert_eq!(v.is_nan(), i / 60 < 2 && (i / 3) % 20 < 2);
    }
    eprintln!(
        "conv: external weights and biases changed the result, non-padding NaN footprint matched"
    );
}

pub(super) fn filter_pattern(device: &ProtocolObject<dyn MTLDevice>, data: &[u8]) -> Vec<f32> {
    let p = open(device, "conv");
    // The upstream pattern contains exact zeros and ones. Binary fractions
    // make this separate cross-stage comparison exact even at the border.
    let mut weights = [0f32; 81];
    let bias = [0.125f32, -0.25, 0.375];
    for c in 0..3 {
        weights[c * 27 + 12 + (c + 1) % 3] = 0.5;
        weights[c * 27 + 3 + c] = -0.25;
    }
    let actual = fp(&output(
        run(
            &p,
            &[
                (INPUT, Element::F32, &[1, 20, 20, 3], data),
                (Constant(0), Element::F32, &[3, 3, 3, 3], &floats(&weights)),
                (Constant(1), Element::F32, &[3], &floats(&bias)),
            ],
        ),
        false,
        Element::F32,
        &[1, 20, 20, 3],
    ));
    let src = fp(data);
    assert_ne!(actual, src);
    for (i, &v) in actual.iter().enumerate() {
        let c = i % 3;
        let center = src[i - c + (c + 1) % 3];
        let above = if i < 60 { 0. } else { src[i - 60] };
        assert_eq!(v, 0.5 * center - 0.25 * above + bias[c]);
    }
    actual
}

fn quantized(p: &Pipeline) {
    // Both original scale32 operations have shift 2, requiring -2 <= v < 2
    // after zero point subtraction. These sparse signed taps keep every
    // convolution in [-1,1] on binary input, including at the boundaries.
    let mut src: Vec<u8> = (0..720 * 1280 * 4u32)
        .map(|i| ((i.wrapping_mul(0x9e3779b9) >> 29) & 1) as u8)
        .collect();
    let taps: [&[(i32, i32, usize, i8)]; 4] = [
        &[(-1, 1, 1, 1)],
        &[(0, 0, 3, 1), (1, 0, 0, -1)],
        &[(0, -1, 2, -1), (-1, -1, 3, 1)],
        &[(1, 1, 0, 1)],
    ];
    let mut weights = vec![0u8; 144];
    for (oc, channel) in taps.iter().enumerate() {
        for &(dy, dx, ic, k) in *channel {
            weights[((oc * 3 + (dy + 1) as usize) * 3 + (dx + 1) as usize) * 4 + ic] = k as u8;
        }
    }
    let execute = |x: &[u8], w: &[u8]| {
        run(
            p,
            &[
                (INPUT, Element::I8, &[1, 720, 1280, 4], x),
                (Constant(0), Element::I8, &[4, 3, 3, 4], w),
            ],
        )
    };
    let actual = output(
        execute(&src, &weights),
        false,
        Element::I8,
        &[1, 720, 1280, 4],
    );
    let mut nonzero = 0;
    for y in 0..720 {
        for x in 0..1280 {
            for (oc, channel) in taps.iter().enumerate() {
                let mut sum = 0i32;
                for &(dy, dx, ic, k) in *channel {
                    let (iy, ix) = (y + dy, x + dx);
                    if (0..720).contains(&iy) && (0..1280).contains(&ix) {
                        // The first exact unit rescale and signed convolution zero
                        // point cancel. The final cast is exact throughout this case.
                        sum += src[(iy * 1280 + ix) as usize * 4 + ic] as i32 * k as i32;
                    }
                }
                assert!((-2..2).contains(&sum));
                let expected = sum.max(0) as u8;
                assert_eq!(actual[(y * 1280 + x) as usize * 4 + oc], expected);
                nonzero += usize::from(expected != 0);
            }
        }
    }
    assert!(nonzero > 0 && nonzero < actual.len());
    eprintln!(
        "quant: {} defined output bytes matched ({nonzero} nonzero)",
        actual.len()
    );
    // Violate each rescale domain separately. No output equality is claimed.
    let original = src[0];
    src[0] = 2;
    assert_eq!(execute(&src, &weights).unpredictable_dispatches, [0]);
    src[0] = original;
    weights[2 * 4 + 1] = 2;
    assert_eq!(execute(&src, &weights).unpredictable_dispatches, [3]);
    eprintln!("quant: outside-domain controls flagged the first and last rescale separately");
}

fn asymmetric(p: &Pipeline) {
    let x: Vec<u8> = (0..80).map(|i| ((i * 5 % 23) - 9) as i8 as u8).collect();
    let w: Vec<u8> = (0..24).map(|i| ((i * 7 % 13) - 5) as i8 as u8).collect();
    let execute = |bias: i32| {
        run(
            p,
            &[
                (AUTHORED, Element::I8, &[2, 4, 5, 2], &x),
                (Constant(17), Element::I8, &[3, 2, 2, 2], &w),
                (Constant(6), Element::I32, &[1], &bias.to_le_bytes()),
            ],
        )
    };
    let actual = output(execute(-91), true, Element::I32, &[2, 2, 4, 3]);
    let mut expected = Vec::new();
    for n in 0..2 {
        for y in 0..2 {
            for col in 0..4 {
                for c in 0..3 {
                    let mut sum = -91i32;
                    for iy in 0..4 {
                        for ix in 0..5 {
                            let dy = iy + 1 - 2 * y;
                            let dx = ix - col;
                            if !matches!(dy, 0 | 2) || !matches!(dx, 0 | 2) {
                                continue;
                            }
                            for ic in 0..2 {
                                let a = x[(((n * 4 + iy) * 5 + ix) * 2 + ic) as usize] as i8 as i32;
                                let b = w[(((c * 2 + dy / 2) * 2 + dx / 2) * 2 + ic) as usize] as i8
                                    as i32;
                                sum += (a + 3) * (b - 2);
                            }
                        }
                    }
                    expected.extend(sum.to_le_bytes());
                }
            }
        }
    }
    assert_eq!(actual, expected);
    assert_eq!(execute(i32::MIN).unpredictable_dispatches, [0]);
    eprintln!("asymmetric: 48 i32 values matched across two batches, overflow control flagged");
}

fn rounding(p: &Pipeline) {
    // CAST keeps the low 16 bits. Signed inputs become 1, 202, -32768,
    // -2, -300 and 42. Channel scales are 1/4, 1 and 3/4. DOUBLE_ROUND
    // adds or subtracts the correction on the first channel only, before
    // the arithmetic shift. Then add 3 and clip to the signed byte range.
    let src = [65537i32, -65536 + 202, 32768, 65534, -300, 42]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect::<Vec<_>>();
    let actual = output(
        run(p, &[(AUTHORED, Element::I32, &[2, 3], &src)]),
        true,
        Element::I8,
        &[2, 3],
    );
    assert_eq!(actual, [4, 127, 128, 2, 128, 35]);
    eprintln!(
        "rounding: signed truncation, double rounding, per-channel scaling and saturation matched"
    );
}

fn widening(p: &Pipeline) {
    let bytes = (0u8..=255).collect::<Vec<_>>();
    let result = run(p, &[(AUTHORED, Element::I8, &[256], &bytes)]);
    assert!(result.unpredictable_dispatches.is_empty());
    let [scaled, wide] = &result.outputs[..] else {
        panic!("expected two graph outputs");
    };
    assert_eq!(
        (scaled.set, scaled.binding, scaled.shape.element),
        (1, 3, Element::I32)
    );
    assert_eq!(
        (wide.set, wide.binding, wide.shape.element),
        (2, 8, Element::I16)
    );
    assert_eq!(scaled.shape.dimensions, [256]);
    assert_eq!(wide.shape.dimensions, [256]);
    let signed = bytes.into_iter().map(|b| i32::from(b as i8));
    assert_eq!(
        wide.bytes,
        signed
            .clone()
            .flat_map(|v| (v as i16).to_le_bytes())
            .collect::<Vec<_>>()
    );
    let expected = signed
        .flat_map(|v| (3 * v + 2).div_euclid(4).to_le_bytes())
        .collect::<Vec<_>>();
    assert_eq!(scaled.bytes, expected);
    eprintln!(
        "widen: both indexed outputs matched for all 256 signed bytes with a 16-bit multiplier"
    );
}

#[test]
#[ignore = "run the offline graph producer first, then use a fresh cache-only Metal process"]
fn replay_graphs() {
    let device = metal::device();
    pooling(&open(&device, "pool"));
    convolution(&open(&device, "conv"));
    quantized(&open(&device, "quant"));
    pooling(&open(&device, "pool-optimized"));
    convolution(&open(&device, "conv-optimized"));
    quantized(&open(&device, "quant-optimized"));
    asymmetric(&open(&device, "asymmetric"));
    rounding(&open(&device, "rounding"));
    widening(&open(&device, "widen"));
}

/// One dispatch consumes the previous one's output, so this also needs the
/// barrier between them.
#[test]
#[ignore = "requires Xcode Metal tools and a physical Metal 4 device"]
fn authored_graph_runs_on_metal4() {
    let words = graph_fixtures::widening();
    let t = tensor::translate(&[program::Stage {
        words: &words,
        entry: "test_graph",
        model: None,
        specialization: &[],
    }])
    .unwrap();
    let tools = sm::MetalToolchain::discover(sm::MetalTarget::macos(26, 0)).unwrap();
    let device = MTLCreateSystemDefaultDevice().unwrap();
    let library = program::load_library(&device, &tools.compile(&t.msl).unwrap()).unwrap();
    widening(&Pipeline::new(&device, &library, &t.functions, &t.interface).unwrap());
}
