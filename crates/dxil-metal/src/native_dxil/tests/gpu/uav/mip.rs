//! The last group in each slice must observe every other group's mip writes.
//! A separate readback of the texture distinguishes missing publication from
//! a wrong reduction. All levels share storage but their views are disjoint.
use super::*;
use objc2_foundation::NSRange;

const WIDTH: usize = 64;
const ROWS: usize = 9;
const SLICES: usize = 2;

fn image(g: &Gpu) -> (Texture, [Texture; 3]) {
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::Type2DArray);
    d.setPixelFormat(MTLPixelFormat::RGBA32Float);
    d.setUsage(RW);
    d.setStorageMode(MTLStorageMode::Shared);
    // Level zero holds one 2 by 2 cell for every lane in every row.
    unsafe {
        d.setWidth(2 * WIDTH);
        d.setHeight(2 * ROWS);
        d.setArrayLength(SLICES);
        d.setMipmapLevelCount(3);
    }
    let parent = g.device.newTextureWithDescriptor(&d).unwrap();
    // Each view keeps the parent format and all slices.
    let views = std::array::from_fn(|level| unsafe {
        parent
            .newTextureViewWithPixelFormat_textureType_levels_slices(
                parent.pixelFormat(),
                parent.textureType(),
                NSRange::new(level, 1),
                NSRange::new(0, SLICES),
            )
            .unwrap()
    });
    (parent, views)
}

fn plane(slice: usize, sensitive: bool) -> (Vec<[u32; 4]>, Vec<[u32; 4]>) {
    let mut input = vec![[GUARD; 4]; 4 * WIDTH * ROWS];
    let mut expected = Vec::with_capacity(WIDTH * ROWS);
    for row in 0..ROWS {
        for lane in 0..WIDTH {
            // Integer sums here are at most 1157. Every sum and quarter is
            // exact in both precisions. Perturbing one operand tests native's
            // full-float minimum precision at each successive operation.
            let mut cell = [
                (lane + 1) as f32,
                ((slice * ROWS + row) * WIDTH) as f32,
                2.,
                3.,
            ];
            if sensitive {
                cell[lane % 4] += 1. / 512.;
            }
            let i = 4 * WIDTH * row + 2 * lane;
            for (offset, value) in [0, 2 * WIDTH, 1, 2 * WIDTH + 1].into_iter().zip(cell) {
                input[i + offset][0] = value.to_bits();
            }
            let [a, b, c, d] = cell;
            expected.push([a, a + b, a + b + c, (a + b + c + d) * 0.25].map(f32::to_bits));
        }
    }
    (input, expected)
}

fn run(reference: bool) {
    let g = Gpu::new();
    let rs = fixtures::table_root(4);
    let layout = rs.layout();
    let (parent, [src, dst, guard]) = image(&g);
    let untouched = vec![[GUARD; 4]; guard.width() * guard.height()];
    let empty = vec![[GUARD; 4]; WIDTH * ROWS];
    let cases = |sensitive| (0..SLICES).map(|z| plane(z, sensitive)).collect::<Vec<_>>();
    // Only the exactly representable inputs have a common reference result.
    // The native-only test also exercises the precision-sensitive inputs.
    let inputs = if reference {
        vec![cases(false)]
    } else {
        vec![cases(false), cases(true)]
    };
    for k in g.kernels(fixtures::coherence::MIP, &rs, reference) {
        for slices in &inputs {
            for (z, (input, _)) in slices.iter().enumerate() {
                images::put(&parent, z, 0, input);
                images::put(&parent, z, 1, &empty);
                images::put(&parent, z, 2, &untouched);
            }
            let words = 4 * SLICES * ROWS * WIDTH;
            let counters = g.buffer(&bytes(&[GUARD, 0, 0, GUARD]));
            let report = g.buffer(&bytes(&vec![GUARD; words + 2]));
            let table = g.table(&[
                Slot::texture(rid(src.gpuResourceID()), 0., 0),
                Slot::texture(rid(dst.gpuResourceID()), 0., 0),
                Slot::buffer(counters.gpuAddress() + 4, 4 * SLICES as u64),
                Slot::buffer(report.gpuAddress() + 4, 4 * words as u64),
            ]);
            let mut args = layout.new_argument_buffer();
            args.set_descriptor_table(layout, 0, table.gpuAddress());
            g.dispatch(
                &k,
                &args.bytes,
                &[&table, &counters, &report],
                &[&parent],
                [ROWS as u32, 1, SLICES as u32],
            );
            assert_eq!(read(&counters), [GUARD, ROWS as u32, ROWS as u32, GUARD]);
            let seen = read(&report);
            assert_eq!([seen[0], seen[seen.len() - 1]], [GUARD; 2]);
            for (z, (original, expected)) in slices.iter().enumerate() {
                assert_eq!(&images::get(&src, z), original);
                assert_eq!(images::get(&guard, z), untouched);
                for (pixel, actual) in images::get(&dst, z).into_iter().enumerate() {
                    let i = z * WIDTH * ROWS + pixel;
                    assert_eq!(actual, expected[pixel], "stored pixel {i}");
                    assert_eq!(
                        &seen[1 + 4 * i..5 + 4 * i],
                        &expected[pixel],
                        "published pixel {i}"
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4"]
fn disjoint_mips() {
    run(false);
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_disjoint_mips() {
    run(true);
}
