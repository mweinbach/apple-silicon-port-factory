//! The two additional original fragments require scalarBlockLayout. Keep
//! their validator status separate from the default-layout shadow pairs.

use super::*;
use crate::spirv_metal::extensions::arrays::{
    metal::{ArraySampler, Binding, Descriptor as Element},
    DescriptorArrays,
};

fn validate_scalar_only(file: &Path) {
    let out =
        Command::new(std::env::var_os("PORT_TEST_SPIRV_VAL").unwrap_or_else(|| "spirv-val".into()))
            .args(["--target-env", "vulkan1.3"])
            .arg(file)
            .output()
            .unwrap();
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && why.contains("offset 12"), "{why}");
    eprintln!(
        "expected rejection without scalar layout: {}",
        why.lines().next().unwrap()
    );
}

fn buffer(b: &Buffer) -> Element<'_> {
    Element::Buffer {
        resource: b,
        offset: 0,
        range: b.length(),
    }
}

fn pair<'a>(set: u32, binding: u32, elements: &'a [Element<'a>]) -> Binding<'a> {
    Binding {
        set,
        binding,
        layout_count: 2,
        elements,
    }
}

// Position is a nonzero sentinel. Each texcoord must come from byte offset
// 12 of a 20-byte record. Different lengths exercise per-descriptor sizes.
fn vertices(gpu: &Gpu, uv: &[[f32; 2]]) -> Buffer {
    let data: Vec<u32> = uv
        .iter()
        .flat_map(|&[u, v]| [11., 12., 13., u, v].map(f32::to_bits))
        .collect();
    gpu.buffer(&data)
}

// Activate two positive paths through all three layers. The output depends
// on both sampled red channels and (for the array variant) the weight index.
fn weights(gpu: &Gpu, delta: f32) -> Buffer {
    let mut w = [[0f32; 4]; 133];
    w[0][0] = 1.;
    w[16][1] = 1.;
    w[44][0] = 1.;
    w[48][1] = 1.;
    w[108] = [2., -1., 0.5, 0.];
    w[109] = [-1., 2., 0.5, 0.];
    w[132] = [-0.25, 0.125, -0.4 + delta, 0.];
    gpu.buffer(
        &w.as_flattened()
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>(),
    )
}

fn expected(a: f32, b: f32, delta: f32) -> [f32; 4] {
    let rgb = [
        2. * a - b - 0.25,
        -a + 2. * b + 0.125,
        0.5 * (a + b) - 0.4 + delta,
    ]
    .map(|v| {
        let s = 1.0 / (1.0 + (-v).exp());
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    });
    [rgb[0], rgb[1], rgb[2], 1.]
}

fn features(gpu: &Gpu, x: usize, y: usize, value: f32) -> Texture {
    let tex = gpu.texture(8, 4, MTLTextureUsage::ShaderRead);
    let mut pixels = [[0.0625f32, 0., 0., 1.]; 32];
    pixels[8 * y + x][0] = value;
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: 8,
            height: 4,
            depth: 1,
        },
    };
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region,
            0,
            NonNull::from(&pixels).cast(),
            8 * 16,
        );
    }
    tex
}

fn run_pair(gpu: &Gpu, vs: &Stage, fs: &Stage, combo: bool) {
    assert!(fs.contract().ray_tracing_from_render);
    let arrays = DescriptorArrays::from_reflection(&fs.artifact).unwrap();
    let pipeline = gpu.pipeline(vs, fs, false);
    let (vt, ft) = (gpu.table(), gpu.table());
    let mut camera = identity_pair();
    camera[32..35].copy_from_slice(&[2., 1., 1.]);
    bind(&ft, fs.slot(0, 0), &gpu.buffer(&camera.map(f32::to_bits)));

    // The two adjacent pixels in one draw select DIFFERENT descriptor
    // elements. The custom indices are the reverse of the instance ordinals.
    // Only primitive 1 intersects. Its local barycentrics are (1/4, 3/8).
    let points = [
        [4., 4., 0.],
        [5., 4., 0.],
        [4., 5., 0.],
        [-0.25, -0.375, 0.],
        [0.75, -0.375, 0.],
        [-0.25, 0.625, 0.],
    ];
    let blas = gpu.triangles(&[&points], false);
    let mut left = instance(blas, 2.);
    left.transform[0][3] = -1.;
    left.custom_index = 1;
    let mut right = instance(blas, 2.);
    right.transform[0][3] = 1.;
    right.custom_index = 0;
    let hit = gpu.scene(&[left, right]);
    let miss = gpu.scene(&[Instance { mask: 0, ..left }, Instance { mask: 0, ..right }]);

    let v0 = vertices(
        gpu,
        &[[0., 0.], [0.9375, 0.875], [0.9375, 0.125], [0.3125, 0.875]],
    );
    let v1 = vertices(
        gpu,
        &[
            [0., 0.],
            [0.6875, 0.125],
            [0.0625, 0.875],
            [0., 0.],
            [0.0625, 0.125],
        ],
    );
    let i0 = gpu.buffer(&[0, 0, 0, 1, 3, 2]);
    let i1 = gpu.buffer(&[0, 0, 0, 4, 1, 2, 0, 0, 0]);
    let w0 = weights(gpu, 0.);
    let w1 = weights(gpu, 0.5);
    let vertices = [buffer(&v0), buffer(&v1)];
    let indices = [buffer(&i0), buffer(&i1)];
    let weights = [buffer(&w0), buffer(&w1)];
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setMinFilter(MTLSamplerMinMagFilter::Nearest);
    desc.setMagFilter(MTLSamplerMinMagFilter::Nearest);
    let sampler = ArraySampler::new(&gpu.device, &desc, false).unwrap();

    // After the shader's V flip these coordinates land strictly inside
    // texels (6,1) and (1,2). All other texels contain a distinct control.
    let a0 = features(gpu, 6, 1, 0.25);
    let a1 = features(gpu, 1, 2, 0.625);
    let b0 = features(gpu, 6, 1, 0.75);
    let b1 = features(gpu, 1, 2, 0.125);
    let image = |t| Element::Combined(t, &sampler);
    let mut a = [image(&a0), image(&a1)];
    let b = [image(&b0), image(&b1)];
    for swapped in [false, true] {
        if swapped {
            a.swap(0, 1);
        }
        let mut bindings = vec![
            pair(1, 0, &vertices),
            pair(2, 0, &indices),
            pair(3, 0, &a),
            pair(4, 0, &b),
        ];
        if combo {
            bindings.push(pair(0, 2, &weights));
        } else {
            bind(&ft, fs.slot(0, 2), &w0);
        }
        let snapshot = arrays.snapshot(&gpu.device, &bindings).unwrap();
        for binding in &bindings {
            for instance in [left, right] {
                snapshot
                    .check_index(binding.set, binding.binding, instance.custom_index)
                    .unwrap();
            }
            assert!(snapshot
                .check_index(binding.set, binding.binding, 2)
                .is_err());
        }
        snapshot.add_residency(&gpu.residency);
        unsafe {
            snapshot.bind(&ft);
        }
        let mut sizes = vec![0; fs.reflection["sizes_word_count"].as_u64().unwrap() as usize];
        assert!(snapshot.write_sizes(&mut []).is_err());
        snapshot.write_sizes(&mut sizes).unwrap();
        bind(
            &ft,
            fs.reflection["sizes_buffer"].as_u64().unwrap() as usize,
            &gpu.buffer(&sizes),
        );
        bind(&ft, fs.slot(0, 1), &hit);
        let [l, r] = gpu.draw_pixels(&pipeline, &vt, &ft);
        let label = format!("scalar layout combo={combo} swapped={swapped}");
        check(
            &format!("{label} left"),
            l,
            expected(
                if swapped { 0.0625 } else { 0.625 },
                0.125,
                if combo { 0.5 } else { 0. },
            ),
        );
        check(
            &format!("{label} right"),
            r,
            expected(if swapped { 0.0625 } else { 0.25 }, 0.75, 0.),
        );
        if !swapped {
            bind(&ft, fs.slot(0, 1), &miss);
            let pixels = gpu.draw_pixels(&pipeline, &vt, &ft);
            eprintln!("{label} masked scene retained {pixels:?}");
            assert_eq!(pixels, [CLEAR; 2], "discard must retain the clear");
        }
    }
}

#[test]
#[ignore = "requires tagged Vulkan-Samples shaders, spirv-val, Apple tools and a ray-tracing GPU"]
fn original_scalar_layout_pairs() {
    round_trip_with(
        &[extensions::arrays::REQUIREMENT],
        |b| {
            let root = samples().join("mobile_nerf_rayquery");
            b.spv(
                "quad",
                &root.join("quad.vert.spv"),
                false,
                ShaderOptions::default(),
            );
            for suffix in ["", "_combo"] {
                let file = root.join(format!("rayquery_morpheus{suffix}.frag.spv"));
                validate_scalar_only(&file);
                b.spv(
                    &format!("fs{suffix}"),
                    &file,
                    true,
                    ShaderOptions::default(),
                );
            }
        },
        |gpu, stages| {
            run_pair(gpu, &stages["quad"], &stages["fs"], false);
            run_pair(gpu, &stages["quad"], &stages["fs_combo"], true);
        },
    );
}
