//! Physical checks for stage interfaces that change during Metal emission.

use super::*;

/// The first primitive is degenerate, so visible fragments must read record
/// one. Clip W varies by vertex. A conventional interpolated color provides
/// a second oracle independent of the triangle adapter.
const TRIANGLES: &str = r#"
    struct V { @builtin(position) p:vec4<f32>, @location(0) color:vec3<f32> }
    @vertex fn main(@builtin(vertex_index) index:u32)->V {
        let i=select(0u,index-3u,index>=3u);
        let w=f32(1u<<i);
        let color=vec3<f32>(vec3<bool>(i==0u,i==1u,i==2u));
        return V(vec4((2.*color.yz-1.)*w,0.,w),color);
    }
"#;

fn triangle(lanes: [u32; 3]) -> Triangle {
    let clip_w = lanes.map(|i| (1u32 << i) as f32);
    let mut attributes = std::collections::BTreeMap::new();
    attributes.insert(
        0,
        lanes.map(|i| {
            let mut rgb = [0u32; 4];
            rgb[i as usize] = 1f32.to_bits();
            rgb
        }),
    );
    Triangle {
        metal_lane: lanes,
        clip_w,
        attributes,
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_paired_barycentric_readback() {
    let gpu = Gpu::new();
    let (vl, v, _) = gpu.shader(ShaderSource::Wgsl(TRIANGLES), &selected("main"));
    let (cl,c,_)=gpu.shader(ShaderSource::Wgsl("@fragment fn main(@location(0) c:vec3<f32>) -> @location(0) vec4<f32>{return vec4(c,1.);}"),&selected("main"));
    let reference = render_rgba(&gpu, (&vl, &v), (&cl, &c), 0..6, &gpu.table(), &[], &[]);
    let tex = gpu.texture(2, MTLTextureUsage::ShaderRead);
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    let sampler = gpu.device.newSamplerStateWithDescriptor(&sd).unwrap();
    let weights = bytes(&paired_weights());
    validate_spirv(&weights);
    for (file, input) in [
        ("weights", weights),
        (
            "glsl",
            pinned_sample(
                "fragment_shader_barycentric/glsl/object.frag.spv",
                "b69f337eb93ddcbc2b1b987d0e79939f5f2eafeeee66ed40cf6d3bb18addb747",
            ),
        ),
        (
            "slang",
            pinned_sample(
                "fragment_shader_barycentric/slang/object.frag.spv",
                "f7a5695872f79f3b5dcf0d957e8c8fc8213d67b9017d9d71fd5e50fa32e7e9b6",
            ),
        ),
    ] {
        let source = ShaderSource::Spirv(&input);
        let mut denied = ShaderOptions::default();
        denied
            .capabilities
            .remove(ShaderCapabilities::SHADER_BARYCENTRICS);
        assert!(prepare(source, &denied).is_err());
        for optimize in [false, true] {
            let opts = ShaderOptions {
                optimize,
                ..Default::default()
            };
            let ir = prepare(source, &opts).unwrap();
            assert!(ir.has_extensions());
            assert_eq!(
                ir.barycentric_location(),
                Some(if file == "weights" { 0 } else { 1 })
            );
            let (fl, f, t) = gpu.shader(source, &opts);
            assert!(t.requirements().contains_key("triangle_table.v1"));
            assert!(!t.translation().msl_source.contains("vertex_value<"));
            let layout = t.triangle_table().unwrap();
            assert_eq!(
                layout.words_per_primitive,
                if file == "weights" { 6 } else { 15 }
            );
            for (mode, order, truncate) in [
                (0u32, [0, 1, 2], false),
                (0, [2, 0, 1], false),
                (1, [0, 1, 2], false),
                (1, [2, 0, 1], false),
                (0, [0, 1, 2], true),
            ] {
                let params = gpu.buffer(&[mode]);
                let mut words = layout
                    .pack(&[triangle([1, 2, 0]), triangle(order)])
                    .unwrap();
                if truncate {
                    words.truncate(layout.words_per_primitive as usize);
                }
                let mut sizes = vec![0; t.bindings().sizes_word_count as usize];
                layout.set_size(&words, &mut sizes).unwrap();
                let (data, sizes) = (gpu.buffer(&words), gpu.buffer(&sizes));
                let table = gpu.table();
                unsafe {
                    table.setAddress_atIndex(data.gpuAddress(), layout.buffer.into());
                    table.setAddress_atIndex(sizes.gpuAddress(), layout.sizes_buffer.into());
                    if let Some(push) = t.bindings().push_constants {
                        table.setAddress_atIndex(params.gpuAddress(), push.buffer.into());
                    }
                    for r in &t.bindings().resources {
                        match r.slot {
                            MetalSlot::Texture(i) => {
                                table.setTexture_atIndex(tex.gpuResourceID(), i.into())
                            }
                            MetalSlot::Sampler(i) => {
                                table.setSamplerState_atIndex(sampler.gpuResourceID(), i.into())
                            }
                            _ => panic!("unexpected barycentric resource"),
                        }
                    }
                }
                let pixels = render_rgba(
                    &gpu,
                    (&vl, &v),
                    (&fl, &f),
                    0..6,
                    &table,
                    &[&params, &data, &sizes],
                    &[&tex],
                );
                if truncate {
                    assert!(pixels.iter().all(|p| *p == [0, 0, 0, 255]));
                    continue;
                }
                let mut checked = 0;
                for (i, pixel) in pixels.iter().enumerate() {
                    let u = (i % 4) as f64 * 0.25 + 0.125;
                    let v = 1. - ((i / 4) as f64 * 0.25 + 0.125);
                    if u + v >= 1. {
                        continue;
                    }
                    let linear = [1. - u - v, u, v];
                    let weighted = [linear[0], u / 2., v / 4.];
                    let p = order.map(|n| weighted[n as usize] / weighted.iter().sum::<f64>());
                    let q = order.map(|n| linear[n as usize]);
                    let expected = if file == "weights" {
                        [p[0], p[1], q[0], q[1]].map(unorm)
                    } else if mode == 0 {
                        reference[i]
                    } else {
                        let value = |c: usize| unorm(1. - (-10. * (p[c] - q[c])).exp());
                        [value(0), value(1), value(2), 255]
                    };
                    for c in 0..4 {
                        assert!(pixel[c].abs_diff(expected[c])<=1,"{file}, mode {mode}, pixel {i}, order {order:?}: {pixel:?} vs {expected:?}");
                    }
                    checked += 1;
                }
                assert_eq!(checked, 6);
            }
        }
    }
}

fn unorm(v: f64) -> u8 {
    (255. * v.clamp(0., 1.)).round() as u8
}

fn derivative_reference(x: usize, y: usize, size: usize, linear: bool) -> [f64; 4] {
    let value = |x: usize, y: usize| {
        let coord = |p: usize| p as f64 / (size - 1) as f64 - 0.5;
        let r = coord(x).hypot(coord(y));
        let t = (r / 0.7).clamp(0., 1.);
        ((10. * r).sin() * 0.5 + 0.5) * (1. - t * t * (3. - 2. * t))
    };
    let dx = value(x | 1, y) - value(x & !1, y);
    let dy = if linear {
        value(x | 2, y) - value(x & !2, y)
    } else {
        value(x, y | 1) - value(x, y & !1)
    };
    let strength = (10. * dx.hypot(dy)).min(1.);
    [strength, strength * 0.5, value(x, y) * (1. - strength), 1.]
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_compute_derivative_readback() {
    let gpu = Gpu::new();
    for (linear, file, sha) in [
        (
            true,
            "compute_shader_derivatives/slang/derivatives_linear.comp.spv",
            "e67d1d7e187fe9bf88ca369f26bf892d43a03503cdc1a42199782ed67f4f1005",
        ),
        (
            false,
            "compute_shader_derivatives/slang/derivatives_quad.comp.spv",
            "966b746876bf928884f59861c38a6c75ff5973ba7280c82e9dd4f9f9b58464f2",
        ),
    ] {
        let input = pinned_sample(file, sha);
        let source = ShaderSource::Spirv(&input);
        let mut bad = spv::words(&input).unwrap();
        let (at, _, _) = spv::instructions(&bad)
            .find(|(_, op, w)| *op == Some(spirv::Op::ExecutionMode) && w.len() == 6)
            .unwrap();
        bad[at + 3] = 3;
        bad[at + 4] = 3;
        assert!(
            translate_test(ShaderSource::Spirv(&bytes(&bad)), &selected("main"))
                .unwrap_err()
                .to_string()
                .contains("complete quads")
        );
        let mut denied = ShaderOptions::default();
        denied.capabilities.remove(ShaderCapabilities::SUBGROUP);
        assert!(prepare(source, &denied).is_err());
        for optimize in [false, true] {
            let opts = ShaderOptions {
                optimize,
                ..Default::default()
            };
            assert!(prepare(source, &opts).unwrap().has_extensions());
            let (lib, shader, t) = gpu.shader(source, &opts);
            assert_eq!(
                t.translation()
                    .msl_source
                    .matches("metal::quad_broadcast(")
                    .count(),
                4
            );
            assert!(t.requirements().contains_key("compute_derivatives.v1"));
            assert!(t.requirements().contains_key("formatless_storage.v1"));
            assert!(shader
                .reflection
                .json
                .contains(r#""format":null,"sample_type":"Float""#));
            let r = &t.bindings().resources[0];
            assert!(r.formatless);
            for (size, format) in [
                (16, MTLPixelFormat::RGBA32Float),
                (12, MTLPixelFormat::RGBA8Unorm),
            ] {
                // Launch full groups. At 12x12 the early exits remove only
                // complete quads in both modes. No partially active quad is
                // assigned a defined derivative by the reference.
                let image = image_2d(
                    &gpu,
                    format,
                    size,
                    MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
                );
                let table = gpu.table();
                unsafe {
                    table.setTexture_atIndex(image.gpuResourceID(), r.slot.index().into());
                }
                gpu.grid(
                    (&lib, &shader.function_name),
                    &table,
                    &[],
                    (extent(2, 2), extent(8, 8)),
                    &[],
                    &[&image],
                );
                let mut different = 0;
                let mut pixels = vec![[0u32; 4]; size * size];
                let stride = if format == MTLPixelFormat::RGBA32Float {
                    16
                } else {
                    4
                };
                unsafe {
                    image.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        NonNull::new(pixels.as_mut_ptr()).unwrap().cast(),
                        size * stride,
                        square(size),
                        0,
                    );
                }
                for i in 0..size * size {
                    let oracle = |mode| derivative_reference(i % size, i / size, size, mode);
                    let expected = oracle(linear);
                    if (expected[0] - oracle(!linear)[0]).abs() > 0.05 {
                        different += 1;
                    }
                    for c in 0..4 {
                        if stride == 16 {
                            let actual = f32::from_bits(pixels[i][c]) as f64;
                            assert!(
                                (actual - expected[c]).abs() < 5e-5,
                                "{file} pixel {i} channel {c}: {actual} vs {}",
                                expected[c]
                            );
                        } else {
                            let actual = pixels[i / 4][i % 4].to_le_bytes()[c];
                            assert!(
                                actual.abs_diff(unorm(expected[c])) <= 1,
                                "{file} pixel {i} channel {c}"
                            );
                        }
                    }
                }
                assert!(different > size);
            }
        }
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn relocated_interface_readback() {
    let gpu = Gpu::new();
    let vs = bytes(&relocated_block(true));
    let fs = bytes(&relocated_block(false));
    validate_spirv(&vs);
    validate_spirv(&fs);
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, v, _) = gpu.shader(ShaderSource::Spirv(&vs), &opts);
        let f = gpu.shader(ShaderSource::Spirv(&fs), &opts);
        draw_texels(&gpu, (&lib, &v), &f, |_, _| [0, 255, 0, 255]);
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_fragment_exchange_readback() {
    let original = pinned_sample(
        "oit_linked_lists/gather.frag.spv",
        "075fde26f5d9d39a95cf18f1b9dc3cb2af15c5d611bd54a6de24f5dae021a266",
    );
    let source = ShaderSource::Spirv(&original);
    let mut words = spv::words(&original).unwrap();
    spv::exchange::lower(&mut words, &mut Vec::new()).unwrap();
    validate_spirv(&bytes(&words));
    let mut bad = spv::words(&original).unwrap();
    let (at, _, _) = spv::instructions(&bad)
        .find(|(_, op, _)| *op == Some(spirv::Op::AtomicExchange))
        .unwrap();
    bad[at + 5] = bad[at + 4];
    assert!(
        translate_test(ShaderSource::Spirv(&bytes(&bad)), &selected("main"))
            .unwrap_err()
            .to_string()
            .contains("device-scope relaxed")
    );
    let mut denied = ShaderOptions::default();
    denied
        .capabilities
        .remove(ShaderCapabilities::TEXTURE_ATOMIC);
    assert!(translate_test(source, &denied)
        .unwrap_err()
        .to_string()
        .contains("texture atomics"));

    let gpu = Gpu::new();
    let (vl, v, _) = gpu.shader(
        ShaderSource::Wgsl(
            r#"
        struct V { @builtin(position) p:vec4<f32>, @location(0) color:vec4<f32> }
        @vertex fn main(@builtin(vertex_index) i:u32) -> V {
            let xy = vec2<f32>(vec2<bool>(i%3u==1u,i%3u==2u))*4.-1.;
            return V(vec4(xy,0.5,1.),vec4(1.,0.,1.,0.));
        }
    "#,
        ),
        &selected("main"),
    );
    const LAYERS: usize = 8;
    const COUNT: usize = 16 * LAYERS;
    const GUARD: u32 = 0xdead_beef;
    const EMPTY: u32 = u32::MAX;
    for optimize in [false, true] {
        let mut opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        opts.bindings.slots.insert((0, 2), MetalSlot::Texture(4));
        assert!(prepare(source, &opts).unwrap().has_extensions());
        let (fl, f, t) = gpu.shader(source, &opts);
        assert!(t.requirements()["image_exchange.v1"].contains(r#""texture":4"#));
        assert_eq!(
            t.translation()
                .msl_source
                .matches(".atomic_exchange(")
                .count(),
            1
        );
        for capacity in [COUNT, 11] {
            let image = image_2d(
                &gpu,
                MTLPixelFormat::R32Uint,
                6,
                MTLTextureUsage::ShaderRead
                    | MTLTextureUsage::ShaderWrite
                    | MTLTextureUsage::ShaderAtomic,
            );
            let mut heads = [EMPTY; 36];
            unsafe {
                image.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    square(6),
                    0,
                    NonNull::from(&heads).cast(),
                    24,
                );
            }
            let mut constants = [0; 36];
            constants[34] = capacity as u32;
            let uniform = gpu.buffer(&constants);
            let counter = gpu.buffer(&[0, GUARD, GUARD, GUARD]);
            let nodes = gpu.buffer(&[GUARD; 4 * (COUNT + 1)]);
            let sizes = gpu.buffer(&[16 * COUNT as u32]);
            let table = gpu.table();
            let bind = |slot: u8, buf: &Buffer| unsafe {
                table.setAddress_atIndex(buf.gpuAddress(), slot.into())
            };
            bind(t.bindings().sizes_buffer.unwrap(), &sizes);
            for r in &t.bindings().resources {
                let slot = r.slot.index();
                match (r.source.space, r.source.slot) {
                    (0, 0) => bind(slot, &uniform),
                    (0, 2) => {
                        assert!(r.access.contains(ResourceAccess::ATOMIC));
                        unsafe { table.setTexture_atIndex(image.gpuResourceID(), slot.into()) }
                    }
                    (0, 3) => {
                        assert_eq!(r.runtime_array.unwrap().stride, 16);
                        bind(slot, &nodes);
                    }
                    (0, 4) => bind(slot, &counter),
                    _ => panic!("unexpected gather binding {r:?}"),
                }
            }
            render_rgba(
                &gpu,
                (&vl, &v),
                (&fl, &f),
                0..3 * LAYERS,
                &table,
                &[&uniform, &counter, &nodes, &sizes],
                &[&image],
            );
            // Completion precedes all shared reads. Node order, capacity
            // winners and the fourth padding word of each uint3 may vary.
            let data = unsafe {
                image.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(&mut heads).cast(),
                    24,
                    square(6),
                    0,
                );
                assert_eq!(
                    *counter.contents().as_ptr().cast::<[u32; 4]>(),
                    [COUNT as u32, GUARD, GUARD, GUARD]
                );
                std::slice::from_raw_parts(nodes.contents().as_ptr().cast::<u32>(), 4 * (COUNT + 1))
            };
            assert!(data[4 * capacity..].iter().all(|&v| v == GUARD));
            let mut seen = vec![false; capacity];
            for (i, mut head) in heads.into_iter().enumerate() {
                if i % 6 >= 4 || i / 6 >= 4 {
                    assert_eq!(head, EMPTY);
                    continue;
                }
                let mut length = 0;
                while head != EMPTY {
                    let n = head as usize;
                    assert!(
                        n < capacity && !seen[n],
                        "repeated or invalid link {n} at pixel {i}"
                    );
                    seen[n] = true;
                    assert_eq!(&data[n * 4 + 1..n * 4 + 3], &[0x00ff00ff, 0.5f32.to_bits()]);
                    head = data[n * 4];
                    length += 1;
                }
                assert!(length <= LAYERS);
                if capacity == COUNT {
                    assert_eq!(length, LAYERS);
                }
            }
            assert!(seen.iter().all(|&s| s), "lost a fragment link");
        }
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn signed_texture_exchange_readback() {
    validate_spirv(&bytes(&signed_exchange(true)));
    let input = bytes(&signed_exchange(false));
    validate_spirv(&input);
    let gpu = Gpu::new();
    for bounds in [
        BoundsCheckPolicy::Unchecked,
        BoundsCheckPolicy::Restrict,
        BoundsCheckPolicy::ReadZeroSkipWrite,
    ] {
        let opts = ShaderOptions {
            bounds,
            ..Default::default()
        };
        let (lib, shader, t) = gpu.shader(ShaderSource::Spirv(&input), &opts);
        let image = image_2d(
            &gpu,
            MTLPixelFormat::R32Sint,
            2,
            MTLTextureUsage::ShaderRead
                | MTLTextureUsage::ShaderWrite
                | MTLTextureUsage::ShaderAtomic,
        );
        let table = gpu.table();
        let mut data = [10i32, 20, -123, 40];
        unsafe {
            image.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                square(2),
                0,
                NonNull::from(&data).cast(),
                8,
            );
            table.setTexture_atIndex(
                image.gpuResourceID(),
                t.bindings().resources[0].slot.index().into(),
            );
        }
        gpu.kernel(
            (&lib, &shader.function_name),
            &table,
            &[],
            (1, 1),
            &[],
            &[&image],
        );
        unsafe {
            image.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::from(&mut data).cast(),
                8,
                square(2),
                0,
            );
        }
        assert_eq!(data, [10, -123, -7, 40]);
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn forced_early_tests_control_fragment_side_effects() {
    let gpu = Gpu::new();
    let (vl, v, _) = gpu.shader(
        ShaderSource::Wgsl(
            r#"
        @vertex fn main(@builtin(vertex_index) i:u32)->@builtin(position) vec4<f32>{
            return vec4(vec2<f32>(f32((i<<1u)&2u),f32(i&2u))*2.-1.,0.5,1.);
        }
    "#,
        ),
        &selected("main"),
    );
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::Depth32Float,
            4,
            4,
            false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Private);
    desc.setUsage(MTLTextureUsage::RenderTarget);
    let depth = gpu.device.newTextureWithDescriptor(&desc).unwrap();
    let ds = MTLDepthStencilDescriptor::new();
    ds.setDepthCompareFunction(MTLCompareFunction::Less);
    let state = gpu.device.newDepthStencilStateWithDescriptor(&ds).unwrap();
    for early in [false, true] {
        let input = bytes(&depth_side_effects(early));
        validate_spirv(&input);
        let (fl, f, t) = gpu.shader(ShaderSource::Spirv(&input), &selected("main"));
        let slot = t.bindings().resources[0].slot.index();
        for (clear, pass) in [(0.25, false), (0.75, true)] {
            let count = gpu.buffer(&[0, 7, 8, 9]);
            let table = gpu.table();
            unsafe {
                table.setAddress_atIndex(count.gpuAddress(), slot.into());
            }
            let pixels = render_pass(
                &gpu,
                (&vl, &v),
                (&fl, &f),
                Draw::Vertices(0..3),
                &table,
                (&[&count], &[]),
                Some((&depth, &state, clear)),
            );
            let actual = unsafe { *count.contents().as_ptr().cast::<[u32; 4]>() };
            assert_eq!(actual, [if early && !pass { 0 } else { 16 }, 7, 8, 9]);
            assert!(pixels
                .iter()
                .all(|p| p[..3] == [if pass { 255 } else { 0 }; 3]));
        }
    }
}

#[test]
#[ignore = "requires Metal 4 and Xcode Metal tools"]
fn padded_block_and_matrix_readback() {
    let gpu = Gpu::new();
    let input = bytes(&repeated_address(AddressCase::Same));
    let cleaned = optimize_spirv(&input).unwrap();
    assert!(cleaned.changed());
    for src in [&input, &cleaned.bytes] {
        check_block(&gpu, src);
    }
}

fn check_block(gpu: &Gpu, input: &[u8]) {
    const PAD: u32 = 0xfeed_beef;
    let mut uniform = [PAD; 56];
    for k in 0..2 {
        for r in 0..3 {
            for c in 0..2 {
                uniform[32 + k * 12 + c * 4 + r] =
                    (-(1000. + (100 * k + 10 * r + c) as f32)).to_bits();
                uniform[k * 12 + r * 4 + c] = ((100 * k + 10 * r + c + 1) as f32).to_bits();
            }
        }
        uniform[24 + 4 * k] = (k as f32 + 0.25).to_bits();
    }
    let u = gpu.buffer(&uniform);
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, shader, t) = gpu.shader(ShaderSource::Spirv(input), &opts);
        let plan = t.bindings();
        for (row, col, count) in [(0usize, 1usize, 3usize), (2, 0, 2)] {
            let p = gpu.buffer(&[row as u32, 0, PAD, PAD, col as u32, 0, PAD, PAD]);
            let output = gpu.buffer(&[PAD; 48]);
            let sizes = gpu.buffer(&[(128 + 16 * count) as u32]);
            let table = gpu.table();
            let bind = |slot: u8, buf: &Buffer| unsafe {
                table.setAddress_atIndex(buf.gpuAddress(), slot.into())
            };
            bind(plan.push_constants.as_ref().unwrap().buffer, &p);
            bind(plan.sizes_buffer.unwrap(), &sizes);
            for r in &plan.resources {
                let buf = match (r.source.space, r.source.slot) {
                    (1, 0) => &u,
                    (2, 0) => &output,
                    _ => panic!("unexpected block {r:?}"),
                };
                bind(r.slot.index(), buf);
            }
            gpu.kernel(
                (&lib, &shader.function_name),
                &table,
                &[],
                (1, 1),
                &[&u, &p, &output, &sizes],
                &[],
            );
            let actual = unsafe { *output.contents().as_ptr().cast::<[u32; 48]>() };
            let mut expected = [PAD; 48];
            for r in 0..3 {
                expected[28 + r] = uniform[col * 12 + r * 4 + col];
                for c in 0..2 {
                    let value = if c != col {
                        uniform[col * 12 + r * 4 + c]
                    } else if r == row {
                        88f32.to_bits()
                    } else {
                        (-4. - r as f32).to_bits()
                    };
                    expected[4 * r + c] = value;
                    expected[12 + 4 * c + r] = value;
                }
            }
            expected[20] = uniform[24];
            expected[24] = uniform[28];
            expected[31] = count as u32;
            expected[32] = uniform[32 + col * 12 + col * 4 + row];
            expected[32 + 4 * (count - 1)] = 88f32.to_bits();
            for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
                // Native float3 matrix columns may overwrite their trailing
                // lane. Check every other gap, including all scalar padding
                // and the complete guard record beyond the descriptor range.
                if !matches!(i, 15 | 19) {
                    assert_eq!(*a, e, "word {i}, row {row}, column {col}");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_row_major_grid_readback() {
    let input = pinned_sample(
        "dynamic_line_rasterization/hlsl/grid.vert.spv",
        "a86a191cf0970c65be54237aa9cad559392fd9197fc75ef5a1c3adf41b2123a3",
    );
    let mut normalized = spv::words(&input).unwrap();
    spv::layout::lower(&mut normalized).unwrap();
    validate_spirv(&bytes(&normalized));
    let gpu = Gpu::new();
    let (fl, f, _) = gpu.shader(
        ShaderSource::Wgsl(
            r#"
        @fragment fn main(@location(0) near_point:vec3<f32>,
                          @location(1) far_point:vec3<f32>,
                          @location(4) view_column:vec4<f32>,
                          @location(9) projection_column:vec4<f32>)->@location(0) vec4<f32>{
            return vec4(near_point.x,far_point.y,view_column.w,projection_column.x);
        }
    "#,
        ),
        &selected("main"),
    );
    // Row-major bytes. The original uses a vector times the inverse matrix
    // at z=0 and z=1 and exports two other matrices as separate columns.
    let mut data = [0f32; 64];
    data[3] = 0.8125;
    data[16 + 3 * 4 + 2] = 0.3125;
    data[48..].copy_from_slice(&[
        0.25, 0., 0., 0., 0., 0.25, 0., 0., 0., 0.0625, 1., 0., 0.5, 0.5, 0., 1.,
    ]);
    let buffer = gpu.buffer(&data.map(f32::to_bits));
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (vl, v, t) = gpu.shader(ShaderSource::Spirv(&input), &opts);
        let slot = t.bindings().resources[0].slot.index();
        let table = gpu.table();
        unsafe {
            table.setAddress_atIndex(buffer.gpuAddress(), slot.into());
        }
        let pixels = render_rgba(&gpu, (&vl, &v), (&fl, &f), 0..6, &table, &[&buffer], &[]);
        for (i, actual) in pixels.into_iter().enumerate() {
            let x = (i % 4) as f64 * 0.5 - 0.75;
            let y = 0.75 - (i / 4) as f64 * 0.5;
            let expected = [0.5 + 0.25 * x, 0.5625 + 0.25 * y, 0.3125, 0.8125].map(unorm);
            assert_eq!(actual, expected, "pixel {i}");
        }
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn indexed_draw_parameters_readback() {
    use spirv::{BuiltIn, Capability, Decoration, Op};
    // WGSL lacks the Vulkan draw parameters. Give two signed vertex
    // arguments their SPIR-V builtin decorations and validate the module.
    let words = wgsl_spirv(
        r#"
        struct V { @builtin(position) p:vec4<f32>, @location(0) color:vec4<f32> }
        @vertex fn main(@builtin(vertex_index) vertex:u32,
                        @builtin(instance_index) instance:u32,
                        @location(5) base_v:i32, @location(6) base_i:i32)->V {
            let i=vertex%4u;
            let xy=vec2<f32>(vec2<bool>(i==1u,i==2u))*4.-1.;
            return V(vec4(xy,0.,1.),vec4(f32(base_v+4)/8.,f32(base_i)/16.,f32(instance)/16.,1.));
        }
    "#,
    );
    let mut spv = words[..5].to_vec();
    spv.extend([
        (2 << 16) | Op::Capability as u32,
        Capability::DrawParameters as u32,
    ]);
    for (_, op, w) in spv::instructions(&words) {
        if op == Some(Op::Decorate) && w[2] == Decoration::Location as u32 && matches!(w[3], 5 | 6)
        {
            let builtin = if w[3] == 5 {
                BuiltIn::BaseVertex
            } else {
                BuiltIn::BaseInstance
            };
            spv.extend([w[0], w[1], Decoration::BuiltIn as u32, builtin as u32]);
        } else {
            spv.extend_from_slice(w);
        }
    }
    let input = bytes(&spv);
    validate_spirv(&input);
    let gpu = Gpu::new();
    let (fl,f,_)=gpu.shader(ShaderSource::Wgsl("@fragment fn main(@location(0) color:vec4<f32>)->@location(0) vec4<f32>{return color;}"),&selected("main"));
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (vl, v, _) = gpu.shader(ShaderSource::Spirv(&input), &opts);
        for (indices, base_vertex, base_instance) in [([3, 4, 5], -3, 11), ([0, 1, 2], 4, 2)] {
            let indices = gpu.buffer(&indices);
            let pixels = render_pass(
                &gpu,
                (&vl, &v),
                (&fl, &f),
                Draw::IndexedTriangle {
                    indices: &indices,
                    base_vertex,
                    base_instance,
                },
                &gpu.table(),
                (&[&indices], &[]),
                None,
            );
            let first = unorm(base_instance as f64 / 16.);
            let expected = [unorm((base_vertex + 4) as f64 / 8.), first, first, 255];
            assert_eq!(pixels, [expected; 16]);
        }
    }
}
