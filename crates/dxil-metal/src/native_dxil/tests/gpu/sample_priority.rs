//! Cover all sixteen match masks in successive loop visits. Half the score
//! vectors exercise ties on signed zero. A miss must reset the pending flag.
use super::super::sample_priority::{layout, CODE};
use super::*;

fn scores(row: usize) -> [f32; 4] {
    std::array::from_fn(|i| {
        if row & (1 << i) == 0 {
            -1.0 - i as f32
        } else if row < 16 {
            4.0
        } else if i % 2 == 0 {
            0.0
        } else {
            -0.0
        }
    })
}

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature) {
    const BASE: [usize; 4] = [64, 512, 1024, 2048];
    let views = BASE.map(|base| {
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
    });
    let input = (0..32)
        .flat_map(scores)
        .map(f32::to_bits)
        .collect::<Vec<_>>();
    let src = g.buffer(&bytes(&input));
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
    let samplers = g.table(&[Slot::sampler(rid(sampler.gpuResourceID()), 0.)]);
    for indices in [
        [0, 1, 2, 3],
        [3, 1, 0, 2],
        [2, 2, 2, 2],
        [4, 1, 3, 0],
        [3, 4, 4, 1],
        [4, 4, 4, 4],
    ] {
        if k.reference && indices.contains(&4) {
            // Native has an explicit null path. The instrumented reference
            // sampler requires live descriptors.
            continue;
        }
        let report = g.buffer(&[0xcd; 32 * 4 * 16 + 16]);
        let empty = Slot::texture(0, 0., 0);
        let [a, b, c, d] = indices
            .map(|i| Slot::texture(views.get(i).map_or(0, |t| rid(t.gpuResourceID())), 0., 0));
        let slots = g.table(&[
            empty,
            empty,
            a,
            b,
            c,
            d,
            Slot::buffer(src.gpuAddress(), 32 * 16),
            Slot::buffer(report.gpuAddress(), 32 * 4 * 16),
        ]);
        let l = rs.layout();
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, slots.gpuAddress());
        root.set_descriptor_table(l, 1, samplers.gpuAddress());
        let textures = views.iter().collect::<Vec<_>>();
        g.dispatch(
            k,
            &root.bytes,
            &[&src, &report, &slots, &samplers],
            &textures,
            [1, 1, 1],
        );
        assert_eq!(read(&src), input);
        let actual = read(&report);
        assert_eq!(&actual[32 * 4 * 4..], &[0xcdcd_cdcd; 4]);
        for id in 0..32 {
            for j in 0..4 {
                let values = scores((id + j) & 31);
                let highest = values.into_iter().fold(0.0, f32::max);
                let expected = match values.iter().position(|&v| v == highest) {
                    None => [-1., -2., -3., -4.].map(f32::to_bits),
                    Some(i) if indices[i] == 4 => [0; 4],
                    Some(i) => [0, 1, 2, 3]
                        .map(|c| ((BASE[indices[i]] + 16 * j + 4 * (id & 3) + c) as f32).to_bits()),
                };
                let start = 4 * (4 * id + j);
                assert_eq!(
                    &actual[start..start + 4],
                    &expected,
                    "lane {id} visit {j} slots {indices:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_priority_levels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for sample_priority in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    sample_priority,
                    branch_regions: true,
                    sample_join: true,
                    ..base
                },
            )
            .unwrap();
            assert_eq!(t.msl.contains("pf_match"), sample_priority);
            check(&g, &g.native(&t), &rs);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_priority_levels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    check(&g, &g.reference(&req), &rs);
}
