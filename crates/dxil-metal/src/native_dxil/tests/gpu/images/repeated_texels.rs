//! Verify raw channel bits from both sides of a group barrier. Change
//! both live slots between dispatches using the very same pipeline.
use super::*;
use crate::native_dxil::tests::repeated_texels::{layout, CODE};

fn color_at(slot: usize, x: usize, y: usize, mip: usize) -> [u32; 4] {
    let key = (1 + x + 16 * y + 256 * mip + 512 * slot) as f32;
    [key, -key, 2048.0 - key, key / 2048.0].map(f32::to_bits)
}

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature) {
    let images = [0, 1].map(|slot| {
        let d = MTLTextureDescriptor::new();
        d.setTextureType(MTLTextureType::Type2D);
        d.setPixelFormat(MTLPixelFormat::RGBA32Float);
        d.setUsage(MTLTextureUsage::ShaderRead);
        unsafe {
            d.setWidth(16);
            d.setHeight(16);
            d.setMipmapLevelCount(2);
        }
        let tex = g.device.newTextureWithDescriptor(&d).unwrap();
        for mip in 0..2 {
            let n = 16 >> mip;
            let data: Vec<_> = (0..n * n)
                .map(|i| color_at(slot, i % n, i / n, mip))
                .collect();
            put(&tex, 0, mip, &data);
        }
        tex
    });
    for (swap, missing) in [(0, None), (1, None), (1, Some(0)), (0, Some(1))] {
        if k.reference && missing.is_some() {
            continue;
        }
        const BYTES: usize = 32 * 6 * 16;
        let report = g.buffer(&[0xcd; BYTES + 16]);
        let mut slots = [Slot::NULL; 4];
        for i in 0..2 {
            if missing != Some(i) {
                slots[1 + i] = Slot::texture(rid(images[i ^ swap].gpuResourceID()), 0., 0);
            }
        }
        slots[3] = Slot::buffer(report.gpuAddress(), BYTES as u64);
        let heap = g.table(&slots);
        let layout = rs.layout();
        let mut root = layout.new_argument_buffer();
        root.set_descriptor_table(layout, 0, heap.gpuAddress());
        g.dispatch(
            k,
            &root.bytes,
            &[&report, &heap],
            &[&images[0], &images[1]],
            [1, 1, 1],
        );
        let actual = read(&report);
        assert_eq!(&actual[BYTES / 4..], &[0xcdcd_cdcd; 4]);
        for i in 0..32 {
            let (x, y) = (i & 3, i >> 2);
            for site in 0..6 {
                let (slot, u, v, mip) = match site {
                    2 => (0, y, x, 0),
                    3 => (0, x, y, 1),
                    4 => (1, x, y, 0),
                    _ => (0, x, y, 0),
                };
                let want = if missing == Some(slot) {
                    [0; 4]
                } else {
                    color_at(slot ^ swap, u, v, mip)
                };
                let start = (6 * i + site) * 4;
                assert_eq!(
                    &actual[start..start + 4],
                    &want,
                    "lane {i} site {site} swap {swap} missing {missing:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn reuse_checked_texels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for repeated_texels in [false, true] {
        let tr = translate_with_passes(
            &req,
            Passes {
                repeated_texels,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(
            tr.msl.matches("t.tex.read(").count(),
            6 - usize::from(repeated_texels)
        );
        check(&g, &g.native(&tr), &rs);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_checked_texels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    check(&g, &g.reference(&req), &rs);
}
