use super::super::private_tables::{layout, CODE};
use super::*;

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature) {
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
    let samplers = g.table(&[Slot::sampler(rid(sampler.gpuResourceID()), 0.)]);
    // The fixture uses a fast comparison. Check the native NaN result
    // separately without requiring a particular fast-math reference.
    for inverted in [false, true] {
        let tex = g.texture(
            MTLPixelFormat::RGBA32Float,
            4,
            4,
            MTLTextureUsage::ShaderRead,
        );
        let red = |i: usize| (if inverted { 15 - i } else { i }) as f32 / 16.0;
        let pixels = (0..16)
            .flat_map(|i| [red(i).to_bits(), 0, 0, 1f32.to_bits()])
            .collect::<Vec<_>>();
        upload(&tex, &pixels);
        for null in [false, true] {
            if null && k.reference {
                continue;
            }
            let refs = [
                -1.0f32,
                -0.0,
                0.0,
                0.25,
                0.5,
                1.0,
                if k.reference { 0.8125 } else { f32::NAN },
                -1.0,
            ];
            let input = g.buffer(&bytes(&refs.map(f32::to_bits)));
            let out = g.buffer(&[0xcc; 40]);
            let empty = Slot::texture(0, 0., 0);
            let image = if null {
                empty
            } else {
                Slot::texture(rid(tex.gpuResourceID()), 0., 0)
            };
            let table = g.table(&[
                empty,
                image,
                Slot::buffer(input.gpuAddress(), 32),
                Slot::buffer(out.gpuAddress(), 32),
            ]);
            let l = rs.layout();
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            root.set_descriptor_table(l, 1, samplers.gpuAddress());
            g.dispatch(
                k,
                &root.bytes,
                &[&table, &samplers, &input, &out],
                &[&tex],
                [1, 1, 1],
            );
            let mut expected = [0xcccccccc; 10];
            for (dst, x) in expected[..7].iter_mut().zip(refs) {
                let passed = [8, 3, 13, 6]
                    .into_iter()
                    .filter(|&i| x <= if null { 0.0 } else { red(i) })
                    .count();
                *dst = (passed as f32).to_bits();
            }
            assert_eq!(read(&out), expected, "null={null} inverted={inverted}");
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_private_tables() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for private_loop_bounds in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    private_loop_bounds,
                    ..base
                },
            )
            .unwrap();
            assert_eq!(
                t.msl.matches("as_type<float>(pf_mem").count(),
                if private_loop_bounds { 2 } else { 0 }
            );
            check(&g, &g.native(&t), &rs);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_private_tables() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    check(&g, &g.reference(&req), &rs);
}
