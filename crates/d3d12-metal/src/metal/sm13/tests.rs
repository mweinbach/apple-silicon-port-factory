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
        assert_eq!(p.translation.eliminated.len(), usize::from(opt));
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
