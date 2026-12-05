mod regions;

use objc2_metal::MTLTexture;
use serde_json::Value;

use super::metal::{Gpu, Inputs, Sparse, COARSE, FINE};
use crate::{
    spirv_metal::extensions::image::{sparse_images, SPARSE_TEXTURE},
    CompiledShader,
};

fn close(actual: [f32; 4], expected: [f32; 4], context: impl std::fmt::Debug) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| (a - e).abs() < 0.0005),
        "{context:?}: {actual:?}, expected {expected:?}"
    );
}

fn vertices(u: impl Fn(f32) -> f32) -> Vec<u32> {
    [[-1., -1.], [3., -1.], [-1., 3.]]
        .into_iter()
        .flat_map(|[x, y]| [x, y, 0., 0., 0., 1., u((x + 1.) * 0.5), 0.25].map(f32::to_bits))
        .collect()
}

fn matrices(mode: u32) -> Vec<u32> {
    let mut data = vec![0; 52];
    for i in 0..3 {
        for j in 0..4 {
            data[16 * i + 5 * j] = 1f32.to_bits();
        }
    }
    data[48] = mode;
    data
}

fn buffers(info: &Value, sphere: bool, values: impl Fn(u64) -> Vec<u32>) -> Vec<(usize, Vec<u32>)> {
    let mut data = Vec::new();
    for b in info["bindings"].as_array().unwrap() {
        if b["metal"] == "buffer" {
            assert_eq!(b["set"], 0);
            let words = values(b["binding"].as_u64().unwrap());
            assert!(4 * words.len() >= b["min_bytes"].as_u64().unwrap() as usize);
            data.push((b["index"].as_u64().unwrap() as usize, words));
        }
    }
    if info["has_push_constants"] == true {
        assert_eq!(info["push_constant_size"], 32);
        let mut push = vec![0; 8];
        if sphere {
            push[2] = (-4f32).to_bits();
            push[4] = 1;
        }
        data.push((
            info["push_constant_buffer"].as_u64().unwrap() as usize,
            push,
        ));
    }
    data
}

pub(super) fn check(
    gpu: &Gpu,
    name: &str,
    v: &CompiledShader,
    f: &CompiledShader,
    reference: Option<&CompiledShader>,
) {
    let vs: Value = serde_json::from_str(&v.reflection.json).unwrap();
    let fs: Value = serde_json::from_str(&f.reflection.json).unwrap();
    if let Some(r) = reference {
        let info: Value = serde_json::from_str(&r.reflection.json).unwrap();
        assert!(info["requirements"].is_null());
    }
    if vs["requirements"][SPARSE_TEXTURE].is_string() {
        assert!(fs["requirements"].is_null());
        let p = gpu.pipeline(v, f, &[(0, 2)], false);
        let (tex, mut input) = sparse_inputs(gpu, &vs);
        input.sample_in_vertex = true;
        input.vertex.push((12, vertices(|x| x)));
        check_stage(gpu, &tex, || {
            gpu.draw(&p, &input, [4, 4], [0., 0., 4., 4.])
                .into_iter()
                .map(|p| p.0)
                .collect()
        });
        return;
    }
    assert!(vs["requirements"].is_null());
    assert_eq!(fs["requirements"].as_object().unwrap().len(), 1);
    if fs["requirements"][SPARSE_TEXTURE].is_string() {
        check_sparse(gpu, name, v, f, &vs, &fs);
    } else {
        regions::check(gpu, name, v, f, reference, &vs, &fs);
    }
}

fn sparse_inputs(gpu: &Gpu, info: &Value) -> (Sparse, Inputs) {
    assert_eq!(info["requirements"].as_object().unwrap().len(), 1);
    let contract = info["requirements"][SPARSE_TEXTURE].as_str().unwrap();
    let images = sparse_images(contract, false).unwrap();
    let [image] = images.as_slice() else {
        panic!("expected a single sampled pair")
    };
    for (kind, set, binding, slot) in [
        ("texture", image.set, image.binding, image.texture),
        (
            "sampler",
            image.sampler_set,
            image.sampler_binding,
            image.sampler,
        ),
    ] {
        assert!(info["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["metal"] == kind
                && b["index"] == slot
                && b["set"] == set
                && b["binding"] == binding));
    }
    let tex = gpu.sparse();
    let input = Inputs {
        textures: vec![(image.texture as usize, tex.texture.clone())],
        heap: Some(tex.heap.clone()),
        samplers: vec![image.sampler as usize],
        ..Default::default()
    };
    (tex, input)
}

pub(super) fn compute(gpu: &Gpu, c: &CompiledShader) {
    let info: Value = serde_json::from_str(&c.reflection.json).unwrap();
    let (tex, input) = sparse_inputs(gpu, &info);
    let output = info["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["set"] == 0 && b["binding"] == 6 && b["metal"] == "buffer")
        .unwrap();
    let slot = output["index"].as_u64().unwrap() as usize;
    check_stage(gpu, &tex, || vec![gpu.dispatch(c, &input, slot)]);
}

// The vertex and compute controls both sample the upper-left tile.
// Observe a hit, an actual hole, then a hit at the same coordinate.
fn check_stage(gpu: &Gpu, tex: &Sparse, mut run: impl FnMut() -> Vec<[f32; 4]>) {
    for i in 0..3 {
        if i != 0 {
            gpu.map(tex, 0, 0, i == 2);
        }
        let mut expected = rgba(if i == 1 { COARSE } else { FINE });
        if i == 1 {
            expected[3] = -1.;
        }
        let values = run();
        assert!(!values.is_empty());
        for actual in values {
            close(actual, expected, i);
        }
    }
    eprintln!("checked sparse hit, hole and restored hit");
}

fn check_sparse(
    gpu: &Gpu,
    name: &str,
    v: &CompiledShader,
    f: &CompiledShader,
    vs: &Value,
    fs: &Value,
) {
    let original = name.starts_with("sparse_image/");
    let position = if name.contains("/hlsl/") { 3 } else { 2 };
    let p = gpu.pipeline(v, f, &[(0, position), (6, 2)], false);
    let (tex, mut input) = sparse_inputs(gpu, fs);
    input.vertex = buffers(vs, false, |_| matrices(0));
    let width = tex.texture.width() as f32;
    let mut n = 0;
    for flipped in [false, true] {
        if flipped {
            gpu.map(&tex, 0, 0, false);
            gpu.map(&tex, 0, 1, true);
        }
        if original {
            input.vertex.push((12, vertices(|u| u)));
            for (first, highlight) in [(0, false), (0, true), (1, false)] {
                input.fragment = buffers(fs, false, |binding| {
                    assert_eq!(binding, 2);
                    vec![u32::from(highlight), first, 1, 0]
                });
                let pixels = gpu.draw(&p, &input, [8, 4], [0., 0., 8., 4.]);
                for (i, (actual, _)) in pixels.into_iter().enumerate() {
                    let fine = first == 0 && ((i % 8 < 4) != flipped);
                    let mut expected = rgba(if fine { FINE } else { COARSE });
                    if !fine && highlight {
                        for (v, k) in expected.iter_mut().zip([0.8, 0.6, 0.4]) {
                            *v *= k;
                        }
                    }
                    close(actual, expected, (name, flipped, first, highlight, i));
                    n += 1;
                }
            }
            input.vertex.pop();
        } else {
            let bias = name == "control/Bias";
            let coarse = bias || name == "control/Coarse" || name == "control/Gradient";
            let offset = name == "control/Offset";
            // Constant coordinates choose the base level. For Bias,
            // advance by exactly one texel per pixel before the +1 bias.
            // A bilinear footprint astride a hole must fail residency.
            for (u, linear) in [
                (0.25, false),
                (0.75, false),
                (0.5 - 0.5 / width, false),
                (0.5, true),
            ] {
                if (bias || offset) && linear {
                    continue;
                }
                input.linear = linear;
                input
                    .vertex
                    .push((12, vertices(|x| if bias { u + x * 4. / width } else { u })));
                let pixels = gpu.draw(&p, &input, [4, 4], [0., 0., 4., 4.]);
                input.vertex.pop();
                let coord = if offset { u + 1. / width } else { u };
                let hit = coarse || (!linear && ((coord < 0.5) != flipped));
                let mut expected = rgba(if hit && !coarse { FINE } else { COARSE });
                if !hit {
                    expected[3] = -1.;
                }
                for (actual, _) in pixels {
                    close(actual, expected, (name, flipped, u, linear));
                    n += 1;
                }
            }
        }
    }
    eprintln!("checked {n} sparse pixels across map, unmap and remap");
}

fn rgba(c: [u8; 4]) -> [f32; 4] {
    c.map(|v| f32::from(v) / 255.)
}
