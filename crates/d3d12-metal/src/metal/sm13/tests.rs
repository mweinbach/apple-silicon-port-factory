use super::*;

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn strict_modes_decline_before_metal() {
    let compile = || {
        Shader::compile(&[], ShaderStage::Vertex, true)
            .err()
            .unwrap()
    };
    assert!(dxil_metal::cache::run_cache_only(compile).contains("cache-only"));
    assert!(dxil_metal::pso_cache::run_archive_only(compile).contains("archive-only"));
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn indexed_sampler_draw_matches_cpu_with_and_without_dead_writes() {
    // Non-positional declaration order, float2 -> float4 position expansion.
    let vs = bytes(&[
        0xfffe0200, 0x0200001f, 0x80000000, 0x900f0002, 0x0200001f, 0x80000005, 0x900f0000,
        0x02000001, 0xc00f0000, 0x90e40002, 0x02000001, 0xe0030000, 0x90e40000, 0xffff,
    ]);
    // s7 is dead. s3 is sampled, swizzled and modulated by c1.
    let ps = bytes(&[
        0xffff0200, 0x0200001f, 0x80000000, 0xb0030000, 0x0200001f, 0x90000000, 0xa00f0803,
        0x0200001f, 0x90000000, 0xa00f0807, 0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40807,
        0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40803, 0x03000005, 0x800f0000, 0x80c60000,
        0xa0e40001, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ]);
    let data = [
        -1f32, 1., -0.0625, -0.0625, 3., 1., 1.9375, -0.0625, -1., -3., -0.0625, 1.9375,
    ];
    let mut g = Geometry {
        strip: false,
        vertex_count: 3,
        indices: Some(vec![0, 1, 2]),
        attributes: vec![
            Attribute {
                register: 2,
                stream: 1,
                offset: 0,
                format: 1,
            },
            Attribute {
                register: 0,
                stream: 1,
                offset: 8,
                format: 1,
            },
        ],
        streams: vec![Stream {
            slot: 1,
            stride: 16,
            bytes: data.iter().flat_map(|x| x.to_le_bytes()).collect(),
        }],
    };
    let raster = Raster {
        viewport: [2, 1, 4, 4],
        depth_range: [0., 1.],
        scissor: None,
        cull: 1,
        write_mask: 15,
        blend: None,
    };
    let texels = [
        [8u8, 32, 80, 255],
        [16, 40, 90, 255],
        [24, 48, 100, 255],
        [32, 56, 110, 255],
    ];
    let mut expected = vec![13; 8 * 6 * 4];
    for y in 0..4 {
        for x in 0..4 {
            // D3D centers are integers. With a -1/16 offset only the last
            // column/row selects the second texel. Guard pixels keep the load.
            let [b, g, r, a] = texels[usize::from(x == 3) + 2 * usize::from(y == 3)];
            let off = ((y + 1) * 8 + x + 2) * 4;
            expected[off..off + 4].copy_from_slice(&[r, g, b / 2, a]);
        }
    }
    eprintln!("SM1–3 readback on {}", gpu().unwrap().name);
    for opt in [false, true] {
        let v = Shader::compile(&vs, ShaderStage::Vertex, opt).unwrap();
        let p = Shader::compile(&ps, ShaderStage::Fragment, opt).unwrap();
        // The dead s7 fetch and final identity MOV both disappear.
        assert_eq!(p.translation.eliminated.len(), if opt { 2 } else { 0 });
        let vertex = Stage {
            shader: &v,
            constants: vec![],
            textures: vec![],
        };
        let texture = |register| Texture {
            register,
            width: 2,
            height: 2,
            format: 21,
            levels: vec![if register == 3 {
                texels.concat()
            } else {
                vec![0; 16]
            }],
            sampler: Sampler {
                address: [3, 3],
                ..Default::default()
            },
        };
        let pixel = Stage {
            shader: &p,
            constants: p
                .translation
                .bindings
                .pack_constants(&[[0.; 4], [0.5, 1., 1., 1.]], &[], &[])
                .unwrap(),
            textures: if opt {
                vec![texture(3)]
            } else {
                vec![texture(7), texture(3)]
            },
        };
        let mut actual = vec![13; expected.len()];
        let render = |geometry: &Geometry, data: &mut [u8]| {
            draw(
                &vertex,
                &pixel,
                geometry,
                &raster,
                Target {
                    width: 8,
                    height: 6,
                    format: 21,
                    pixels: data,
                },
            )
        };
        render(&g, &mut actual).unwrap();
        assert_eq!(actual, expected, "optimize={opt}");
        g.indices = Some(vec![0, 1, 3]);
        assert!(render(&g, &mut actual).unwrap_err().contains("index"));
        g.indices = Some(vec![0, 1, 2]);
        let last = g.streams[0].bytes.pop().unwrap();
        assert!(render(&g, &mut actual).unwrap_err().contains("range"));
        g.streams[0].bytes.push(last);
        assert_eq!(actual, expected);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn vertex_lod_discard_blend_and_static_branch_match_cpu() {
    // VS3 fetches mip 1 from s2 and exports it as TEXCOORD1. Position and
    // sample coordinates come from different streams and noncontiguous vN.
    let vs = bytes(&[
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f000b, 0x0200001f, 0x80000005, 0x900f000e,
        0x0200001f, 0x80000000, 0xe00f0002, 0x0200001f, 0x80010005, 0xe00f0003, 0x0200001f,
        0x90000000, 0xa00f0802, 0x02000001, 0xe00f0002, 0x90e4000b, 0x0300005f, 0x800f0000,
        0x90e4000e, 0xa0e40802, 0x02000001, 0xe00f0003, 0x80e40000, 0xffff,
    ]);
    // DEFB selects the arm that discards columns x < 3. Only the reference
    // lowering needs a constant buffer for the unreachable c9 read.
    let ps = bytes(&[
        0xffff0300, 0x0200001f, 0x80010005, 0x900f0002, 0x0200001f, 0x80000000, 0x90031000,
        0x05000051, 0xa00f0004, 0x40400000, 0, 0, 0, 0x0200002f, 0xe00f0800, 1, 0x01000028,
        0xe0e40800, 0x03000003, 0x800f0001, 0x90001000, 0xa0000004, 0x01000041, 0x800f0001,
        0x02000001, 0x800f0000, 0x90e40002, 42, 0x02000001, 0x800f0000, 0xa0e40009, 43, 0x02000001,
        0x800f0800, 0x80e40000, 0xffff,
    ]);
    let floats = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect();
    let geometry = Geometry {
        strip: false,
        vertex_count: 3,
        indices: None,
        attributes: vec![
            Attribute {
                register: 11,
                stream: 7,
                offset: 0,
                format: 1,
            },
            Attribute {
                register: 14,
                stream: 10,
                offset: 0,
                format: 3,
            },
        ],
        streams: vec![
            Stream {
                slot: 7,
                stride: 8,
                bytes: floats(&[-1., 1., 3., 1., -1., -3.]),
            },
            Stream {
                slot: 10,
                stride: 16,
                bytes: floats(&[0.5, 0.5, 0., 1.].repeat(3)),
            },
        ],
    };
    let raster = Raster {
        viewport: [0, 0, 8, 6],
        depth_range: [0., 1.],
        scissor: None,
        cull: 3,
        write_mask: 5, // red and blue
        blend: Some(Blend {
            rgb: [2, 2, 1],
            alpha: [2, 1, 1],
        }),
    };
    for opt in [false, true] {
        let v = Shader::compile(&vs, ShaderStage::Vertex, opt).unwrap();
        let p = Shader::compile(&ps, ShaderStage::Fragment, opt).unwrap();
        assert_eq!(
            p.translation.bindings.constant_bytes(),
            if opt { 0 } else { 160 }
        );
        let vertex = Stage {
            shader: &v,
            constants: vec![],
            textures: vec![Texture {
                register: 2,
                width: 2,
                height: 2,
                format: 32,
                levels: vec![[255, 0, 0, 255].repeat(4), vec![64, 128, 192, 255]],
                sampler: Sampler {
                    mip: 1,
                    ..Default::default()
                },
            }],
        };
        let pixel = Stage {
            shader: &p,
            constants: p
                .translation
                .bindings
                .pack_constants(&[[0.; 4]; 10], &[], &[])
                .unwrap(),
            textures: vec![],
        };
        let mut pixels = [4, 8, 12, 255].repeat(8 * 6);
        let render = |pixels: &mut [u8]| {
            draw(
                &vertex,
                &pixel,
                &geometry,
                &raster,
                Target {
                    width: 8,
                    height: 6,
                    format: 21,
                    pixels,
                },
            )
        };
        assert!(dxil_metal::cache::run_cache_only(|| render(&mut pixels))
            .unwrap_err()
            .contains("cache-only"));
        assert_eq!(pixels, [4, 8, 12, 255].repeat(8 * 6));
        render(&mut pixels).unwrap();
        for (i, got) in pixels.chunks_exact(4).enumerate() {
            let want = if i % 8 < 3 {
                [4, 8, 12, 255]
            } else {
                [196, 8, 76, 255]
            };
            assert_eq!(got, want, "pixel {i}, optimize={opt}");
        }
    }
}

fn triangle() -> (Geometry, Raster) {
    let geometry = Geometry {
        strip: false,
        vertex_count: 3,
        indices: None,
        attributes: vec![Attribute {
            register: 0,
            stream: 0,
            offset: 0,
            format: 1,
        }],
        streams: vec![Stream {
            slot: 0,
            stride: 8,
            bytes: [-1f32, 1., 3., 1., -1., -3.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect(),
        }],
    };
    let raster = Raster {
        viewport: [0, 0, 4, 4],
        depth_range: [0., 1.],
        scissor: None,
        cull: 1,
        write_mask: 15,
        blend: None,
    };
    (geometry, raster)
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn overlapping_triangles_observe_destination_alpha_only_on_a8() {
    let v = Shader::compile(
        &bytes(&[
            0xfffe0200, 0x0200001f, 0x80000000, 0x900f0000, 0x02000001, 0xc00f0000, 0x90e40000,
            0xffff,
        ]),
        ShaderStage::Vertex,
        true,
    )
    .unwrap();
    let p = Shader::compile(
        &bytes(&[
            0xffff0200, 0x05000051, 0xa00f0000, 0, 0, 0x3f800000, 0x3e800000, 0x02000001,
            0x800f0800, 0xa0e40000, 0xffff,
        ]),
        ShaderStage::Fragment,
        true,
    )
    .unwrap();
    let stage = |shader| Stage {
        shader,
        constants: vec![],
        textures: vec![],
    };
    let (mut geometry, mut raster) = triangle();
    geometry.indices = Some(vec![0, 1, 2, 0, 1, 2]);
    raster.blend = Some(Blend {
        rgb: [7, 1, 1],   // blue * destination alpha
        alpha: [2, 1, 1], // store source alpha
    });
    // Same stage pair and draw state. The cached PSO must account for
    // whether the first triangle can change the second one's blend factor.
    for (format, initial, expected) in [(21, 255, [64, 0, 0, 64]), (22, 0, [255, 0, 0, 255])] {
        let mut pixels = [0, 0, 0, initial].repeat(16);
        draw(
            &stage(&v),
            &stage(&p),
            &geometry,
            &raster,
            Target {
                width: 4,
                height: 4,
                format,
                pixels: &mut pixels,
            },
        )
        .unwrap();
        assert_eq!(pixels, expected.repeat(16), "D3DFORMAT {format}");
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn relative_address_local_override_and_runtime_repeat_match_cpu() {
    let vs = bytes(&[
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, // dcl_position v0
        0x0200001f, 0x80000000, 0xe00f0000, // dcl_position o0
        0x0200001f, 0x80000005, 0xe00f0001, // dcl_texcoord o1
        0x05000051, 0xa00f0006, 0x3e800000, 0x3f000000, 0x3f400000, 0x3f800000, 0x0200002e,
        0xb0020000, 0xa0000001, // mova a0.y, c1.x
        0x02000001, 0xe00f0000, 0x90e40000, 0x03000001, 0xe00f0001, 0xa0e42004,
        0xb0550000, // mov o1, c4[a0.y]
        0xffff,
    ]);
    let ps = bytes(&[
        0xffff0300, 0x0200001f, 0x80000005, 0x900f0000, 0x02000001, 0x800f0000, 0x90e40000,
        0x01000026, 0xf0e40001, // rep i1
        0x03000002, 0x800f0000, 0x80e40000, 0xa0e40000, 39, 0x02000001, 0x800f0800, 0x80e40000,
        0xffff,
    ]);
    let (geometry, raster) = triangle();
    for opt in [false, true] {
        let v = Shader::compile(&vs, ShaderStage::Vertex, opt).unwrap();
        let p = Shader::compile(&ps, ShaderStage::Fragment, opt).unwrap();
        for (offset, repeats, bgra) in [
            (-2.2, 0, [96, 64, 32, 128]),  // c2, no iterations
            (1.8, 2, [223, 159, 96, 255]), // c6 from DEF overrides uploaded data
            (-5.0, 1, [16; 4]),            // below c0
            (252.0, 3, [48; 4]),           // above c255
        ] {
            let mut c = [[1.; 4]; 256];
            c[1][0] = offset;
            c[2] = [0.125, 0.25, 0.375, 0.5];
            let vertex = Stage {
                shader: &v,
                constants: v.translation.bindings.pack_constants(&c, &[], &[]).unwrap(),
                textures: vec![],
            };
            let pixel = Stage {
                shader: &p,
                constants: p
                    .translation
                    .bindings
                    .pack_constants(&[[0.0625; 4]], &[[0; 4], [repeats, 0, 0, 0]], &[])
                    .unwrap(),
                textures: vec![],
            };
            let mut pixels = vec![0; 64];
            draw(
                &vertex,
                &pixel,
                &geometry,
                &raster,
                Target {
                    width: 4,
                    height: 4,
                    format: 21,
                    pixels: &mut pixels,
                },
            )
            .unwrap();
            assert_eq!(
                pixels,
                bgra.repeat(16),
                "optimize={opt}, offset={offset}, repeats={repeats}"
            );
        }
    }
}
