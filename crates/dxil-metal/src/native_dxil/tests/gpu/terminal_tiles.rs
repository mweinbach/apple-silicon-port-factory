use super::*;

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_terminal_tiles() {
    let g = Gpu::new();
    let rs = texel_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TERMINAL_TILE, Some(&rs), &opts);
    for terminal_tiles in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                terminal_tiles,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(
            t.msl.matches(".fence()").count(),
            if terminal_tiles { 1 } else { 4 }
        );
        check(&g, &rs, &g.native(&t), true);
    }
}

#[test]
#[ignore = "requires Metal Shader Converter and a physical Metal 4 device"]
fn reference_terminal_tiles() {
    let g = Gpu::new();
    let rs = texel_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TERMINAL_TILE, Some(&rs), &opts);
    check(&g, &rs, &g.reference(&req), false);
}

fn check(g: &Gpu, rs: &RootSignature, k: &Kernel, check_null: bool) {
    // Six groups of 4x4 lanes cover a 24x16 output plus a guard row and column.
    let dst = g.texture(
        MTLPixelFormat::RGBA32Sint,
        25,
        17,
        MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
    );
    let l = rs.layout();
    let mut root = l.new_argument_buffer();
    let input: Vec<u32> = (0..25 * 17 * 4).map(|n| n * 37 + 101).collect();
    let mut expected = input.clone();
    for y in 0..16 {
        for x in 0..24 {
            let src = 4 * (25 * (y - y % 2) + x - x % 2);
            for (c, mask) in [17, 33, 65, 129].into_iter().enumerate() {
                let updated = input[src + c] + c as u32 + 1;
                expected[4 * (25 * y + x) + c] = (updated ^ mask) + (x % 2 + 2 * (y % 2)) as u32;
            }
        }
    }
    for &null in if check_null {
        &[false, true, false][..]
    } else {
        &[false][..]
    } {
        let slot = if null {
            Slot::NULL
        } else {
            Slot::texture(rid(dst.gpuResourceID()), 0., 0)
        };
        let table = g.table(&[Slot::NULL, slot, Slot::NULL]);
        root.set_descriptor_table(l, 0, table.gpuAddress());
        upload(&dst, &input);
        g.dispatch(k, &root.bytes, &[&table], &[&dst], [3, 2, 1]);
        assert_eq!(&read_texture(&dst), if null { &input } else { &expected });
    }
}
