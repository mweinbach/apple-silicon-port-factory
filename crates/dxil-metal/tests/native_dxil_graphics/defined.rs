//! Exercise all low-bit combinations on real fragment invocations.
use super::*;

#[test]
#[ignore = "requires physical Metal 4 and the Xcode Metal tools"]
fn draw_guarded_pixel() {
    let d = MTLCreateSystemDefaultDevice().unwrap();
    let tools =
        spirv_metal::MetalToolchain::discover(spirv_metal::MetalTarget::macos(26, 0)).unwrap();
    let dir = std::env::temp_dir().join(format!("native-guarded-pixel-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let root = RootSignature::new_deferred(root_desc());
    let opts = CompileOptions::default();
    let ps_opts = CompileOptions {
        int_rt_mask: 2,
        ..Default::default()
    };
    let v = CompileRequest::new(VS, Some(&root), &opts);
    for (open, bytes) in [
        (
            false,
            &include_bytes!("../fixtures/guard_masked.ps.dxil")[..],
        ),
        (true, &include_bytes!("../fixtures/guard_open.ps.dxil")[..]),
    ] {
        let p = CompileRequest::new(bytes, Some(&root), &ps_opts);
        for translate in [native_dxil::translate_unoptimized, native_dxil::translate] {
            let (vs, ps) = (translate(&v).unwrap(), translate(&p).unwrap());
            assert_eq!(ps.phi_refinements.len(), usize::from(open));
            let pso = pipeline(
                &d,
                &dir,
                (&vs.reflection, &tools.compile(&vs.msl).unwrap()),
                (&ps.reflection, &tools.compile(&ps.msl).unwrap()),
            );
            let [colors, ids, positions] = render(&d, &pso, &root, false, false);
            for i in 0..N * N {
                let (x, y) = (i % N, i / N);
                let take = if open { x & 4 != 0 } else { x & 1 == 0 };
                let expected = if !take {
                    19.0
                } else if x & 3 == 3 {
                    // Only the input to the multiply is unspecified. The
                    // following addition and both other attachments still run.
                    1.0
                } else {
                    0.5 * red(0, x, y) + 1.0
                };
                let (u, v) = (x as f32 + 0.5, y as f32 + 0.5);
                assert_eq!(colors[i], [expected, 0., 0., 1.].map(f32::to_bits));
                assert_eq!(ids[i], [x, y, x & 1, x & 2].map(|n| n as u32));
                assert_eq!(positions[i], [u, v, u, v].map(f32::to_bits));
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
