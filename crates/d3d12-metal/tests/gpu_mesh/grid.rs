use super::*;

// These independent CPU oracles exercise inputs that crash the reference
// converter's linker on the test machine. Keep the original four-quad tests
// above available on both compilers.
fn native_ready() -> bool {
    if CompilerPolicy::from_env().unwrap() == CompilerPolicy::Msc {
        eprintln!("skipping native-only mesh test on MSC");
        return false;
    }
    ready()
}

const SCATTER: &[u8] = include_bytes!("../fixtures/mesh_scatter.as.dxil");
const GATHER: &[u8] = include_bytes!("../fixtures/mesh_gather.ms.dxil");
const SHADE: &[u8] = include_bytes!("../fixtures/mesh_shade.ps.dxil");

#[test]
pub(super) fn child_grid_and_primitive_interpolation() {
    if !native_ready() {
        return;
    }
    check_tiles(SCATTER, [1, 1, 2]);
    check_tiles(include_bytes!("../fixtures/mesh_private.as.dxil"), [8, 4, 1]);
}

fn check_tiles(amplification: &[u8], threads: [u32; 3]) {
    let (a, m, p) = (signed(amplification), signed(GATHER), signed(SHADE));
    let pso = MeshPipeline::new(root_signature(), &desc(Some(&a), &m, &p), "mesh grid")
        .expect("mesh grid pipeline");
    check_producers(&pso);
    assert_eq!(pso.object_threads, Some(threads));
    assert_eq!(pso.mesh_threads, [2, 1, 2]);
    // The source payload is two {uint, float} records and a mask. Only
    // the descriptor allocation is rounded to Metal's alignment.
    if pso.mesh.producer.is_native() {
        assert_eq!(pso.payload_bytes, 20);
    }
    let side = SIZE / 2;
    for (hide, base, indirect) in [(0, 1, false), (9, 79, true), (6, 33, false), (15, 3, true)] {
        let pixels = render_with(&pso, 2, indirect, hide, base);
        for (i, &pixel) in pixels.iter().enumerate() {
            let (x, y) = (i % SIZE, i / SIZE);
            let q = x / side + 2 * (y / side);
            if hide & (1 << q) != 0 {
                assert_eq!(pixel, CLEAR, "culled pixel ({x},{y})");
                continue;
            }
            let (col, row) = (x % side, y % side);
            let u = (col as f32 + 0.5) / side as f32;
            let v = (row as f32 + 0.5) / side as f32;
            // The right edge has clip w = 2. Only blue is perspective
            // corrected. The upper triangle owns the shared diagonal.
            let unorm = |x: f32| (x * 255.0).round() as u8;
            let tag = 32 * q + 16 * (q / 2) + base as usize + 11 * usize::from(col >= row);
            let want = [unorm(u), unorm(v), unorm(u / (2.0 - u)), tag as u8];
            assert!(
                pixel[..3]
                    .iter()
                    .zip(want)
                    .all(|(&a, b)| a.abs_diff(b) <= 1)
                    && pixel[3] == want[3],
                "pixel ({x},{y}), got {pixel:?}, expected {want:?}"
            );
        }
    }
}

#[test]
pub(super) fn dynamic_signature_rows_on_lines_and_uniform_early_exit() {
    if !native_ready() {
        return;
    }
    let m = signed(include_bytes!("../fixtures/mesh_lines.ms.dxil"));
    let p = signed(include_bytes!("../fixtures/mesh_linecolor.ps.dxil"));
    let pso = MeshPipeline::new(root_signature(), &desc(None, &m, &p), "mesh lines")
        .expect("mesh line pipeline");
    check_producers(&pso);
    assert!(matches!(
        pso.mesh.reflection.info,
        StageInfo::Mesh {
            primitive_topology: 1,
            ..
        }
    ));
    for (limit, indirect) in [(0, false), (7, true), (64, false)] {
        let pixels = render_with(&pso, 64, indirect, 183, limit);
        for (i, &pixel) in pixels.iter().enumerate() {
            let want = if i / SIZE < limit as usize {
                [255, 0, 183, 255]
            } else {
                CLEAR
            };
            assert_eq!(pixel, want, "line pixel {i}, limit {limit}");
        }
    }
}

#[test]
pub(super) fn waves_in_both_group_stages() {
    if !native_ready() {
        return;
    }
    let a = signed(include_bytes!("../fixtures/mesh_wave.as.dxil"));
    let m = signed(include_bytes!("../fixtures/mesh_wave.ms.dxil"));
    let p = signed(PS);
    let pso = MeshPipeline::new(root_signature(), &desc(Some(&a), &m, &p), "mesh waves").unwrap();
    check_producers(&pso);
    assert_eq!(pso.object_threads, Some([32, 1, 1]));
    assert_eq!(pso.mesh_threads, [8, 4, 1]);
    for pipeline in [&*pso.pso, pso.icb_pso().unwrap()] {
        assert_eq!(pipeline.objectThreadExecutionWidth(), 32);
        assert_eq!(pipeline.meshThreadExecutionWidth(), 32);
    }
    // Object sum(0..32) + width - 500. Mesh quad neighbors toggle
    // bit zero in x and y. Eight lanes occupy dispatch row one.
    for indirect in [false, true] {
        let pixels = render_with(&pso, 1, indirect, 0, 0);
        assert_eq!(pixels.len(), SIZE * SIZE);
        for pixel in pixels {
            assert_eq!(pixel, [28, 96, 40, 255]);
        }
    }
}

#[test]
pub(super) fn conditionally_defined_outputs() {
    if !native_ready() {
        return;
    }
    let m = signed(include_bytes!("../fixtures/mesh_guard.ms.dxil"));
    let p = signed(PS);
    let pipeline =
        MeshPipeline::new(root_signature(), &desc(None, &m, &p), "guarded mesh").unwrap();
    check_producers(&pipeline);
    // Exercise both incoming edges at each flag join. Exactly one group
    // can emit geometry, including the high bit of a 32-bit group mask.
    for (constants, expected) in [
        ([0, 1, 17, 0], CLEAR),
        ([1, 2, 17, 0], CLEAR),
        ([1, 1, 17, 56], CLEAR),
        ([1, 1, 17, 0], [17, 56, 17 ^ 56, 255]),
        ([32, 1 << 31, 254, 0], [29, 92, 29 ^ 92, 255]),
    ] {
        let pixels = render_constants(&pipeline, 32, true, constants);
        for (i, pixel) in pixels.iter().enumerate() {
            assert_eq!(*pixel, expected, "constants {constants:?}, pixel {i}");
        }
    }
}

#[test]
pub(super) fn authored_primitive_ids_reach_the_pixel_stage() {
    if !native_ready() {
        return;
    }
    let m = signed(include_bytes!("../fixtures/mesh_id.ms.dxil"));
    let p = signed(include_bytes!("../fixtures/mesh_id.ps.dxil"));
    let pipeline = MeshPipeline::new(root_signature(), &desc(None, &m, &p), "primitive IDs").unwrap();
    check_producers(&pipeline);
    // The shared diagonal is the upper triangle's left edge. Each output
    // byte comes from the original 32-bit ID written by that primitive.
    for (i, pixel) in render(&pipeline, 1, 0, 0).iter().enumerate() {
        let id: u32 = if i % SIZE < i / SIZE {
            0x7856_3412
        } else {
            0xf1a5_bc8d
        };
        assert_eq!(*pixel, id.to_le_bytes(), "primitive ID at pixel {i}");
    }
}
