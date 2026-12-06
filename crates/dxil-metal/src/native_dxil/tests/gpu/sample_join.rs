//! An unmodified authored DXIL loop chooses a texture or a constant on
//! each visit. No lane samples the same descriptor on consecutive visits.
use super::super::sample_join::CODE;
use super::*;

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature) {
    let make = |base| {
        let t = g.texture(
            MTLPixelFormat::RGBA32Float,
            4,
            4,
            MTLTextureUsage::ShaderRead,
        );
        let data = (base..base + 64)
            .map(|v| (v as f32).to_bits())
            .collect::<Vec<_>>();
        upload(&t, &data);
        t
    };
    let a = make(64);
    let b = make(512);
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
    let samplers = g.table(&[Slot::sampler(rid(sampler.gpuResourceID()), 0.)]);
    for (sources, bases) in [
        ([Some(&a), Some(&b)], [64, 512]),
        ([Some(&b), Some(&a)], [512, 64]),
        ([None, Some(&a)], [0, 64]),
        ([Some(&b), None], [512, 0]),
        ([None, None], [0, 0]),
    ] {
        // Null handling is explicit in native MSL. Do not ask an
        // instrumented hardware sampler to dereference an absent view.
        if k.reference && bases.contains(&0) {
            continue;
        }
        let [x, y] = sources.map(|t| Slot::texture(t.map_or(0, |t| rid(t.gpuResourceID())), 0., 0));
        let report = g.buffer(&[0xcd; 32 * 4 * 16 + 16]);
        let slots = g.table(&[x, y, Slot::buffer(report.gpuAddress(), 32 * 4 * 16)]);
        let l = rs.layout();
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, slots.gpuAddress());
        root.set_descriptor_table(l, 1, samplers.gpuAddress());
        let textures = sources.into_iter().flatten().collect::<Vec<_>>();
        g.dispatch(
            k,
            &root.bytes,
            &[&report, &slots, &samplers],
            &textures,
            [1, 1, 1],
        );
        let actual = read(&report);
        assert_eq!(&actual[32 * 4 * 4..], &[0xcdcd_cdcd; 4]);
        for id in 0..32 {
            for j in 0..4 {
                let k = (id + j) & 3;
                let expected = match k {
                    1 | 2 if bases[k - 1] == 0 => [0; 4],
                    1 | 2 => [0, 1, 2, 3]
                        .map(|c| ((bases[k - 1] + 16 * j + 4 * (id & 3) + c) as f32).to_bits()),
                    _ => [-1., -2., -3., -4.].map(f32::to_bits),
                };
                let i = 4 * (4 * id + j);
                assert_eq!(
                    &actual[i..i + 4],
                    &expected,
                    "lane {id} visit {j} views {bases:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_joined_levels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let root = image_root(1);
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for (sample_join, base) in [
        (false, Passes::NONE),
        (false, Passes::default()),
        (true, Passes::NONE),
        (
            true,
            Passes {
                branch_regions: true,
                rgb_words: true,
                ..Default::default()
            },
        ),
    ] {
        let t = translate_with_passes(
            &req,
            Passes {
                sample_join,
                ..base
            },
        )
        .unwrap();
        assert_eq!(
            t.msl.matches(" dx.op 62").count(),
            if sample_join { 1 } else { 2 }
        );
        check(&g, &g.native(&t), &root);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_joined_levels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let root = image_root(1);
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    check(&g, &g.reference(&req), &root);
}
