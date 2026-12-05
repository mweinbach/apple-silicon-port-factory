use super::*;
use crate::standalone::CONDITIONAL;

#[test]
#[ignore = "requires physical Metal 4 and the Xcode Metal tools"]
fn read_standalone_color_words_and_both_conditional_paths() {
    let d = MTLCreateSystemDefaultDevice().unwrap();
    let dir = std::env::temp_dir().join(format!("standalone-colors-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let root = RootSignature::new_deferred(root_desc());
    let opts = CompileOptions::default();
    let pixel = CompileOptions {
        int_rt_mask: 2,
        ..opts.clone()
    };
    let v = CompileRequest::new(VS, Some(&root), &opts);
    let p = CompileRequest::new(CONDITIONAL, Some(&root), &pixel);
    let export = ShaderPipeline::for_native_export(&dir).unwrap();
    let vs = export.compile(&v).unwrap();
    let ps = export.compile(&p).unwrap();
    let disk = std::fs::read(export.cache().entry_path(ps.key).unwrap()).unwrap();
    let reopened = formats::decode_aw2s(&disk).unwrap();
    assert_eq!(*ps, reopened);
    assert!(matches!(
        reopened.reflection.info,
        StageInfo::StandaloneFragment { .. }
    ));
    let raw = native_dxil::translate_unoptimized(&p).unwrap();
    assert_eq!(raw.reflection, reopened.reflection);
    let tools = spirv_metal::MetalToolchain::discover(native::native_target().unwrap()).unwrap();
    let unoptimized = tools.compile(&raw.msl).unwrap();
    for (mode, bytes) in [
        ("reopened", &reopened.metallib),
        ("unoptimized", &unoptimized),
    ] {
        let pso = pipeline(
            &d,
            &dir,
            (&vs.reflection, &vs.metallib),
            (&reopened.reflection, bytes),
        );
        let [a, b, c] = render(&d, &pso, &root, false, false);
        for i in 0..N * N {
            let x = (i % N) as u32;
            let (u, v) = (x as f32 + 0.5, (i / N) as f32 + 0.5);
            let odd = x & 1 != 0;
            assert_eq!(
                a[i],
                [u, v, if odd { 5. } else { 5. + u }, 7.].map(f32::to_bits)
            );
            assert_eq!(b[i], [0x80000000, 0x7fc12345, 0x80000001 + x, 0xbf800000]);
            let conditional = if odd { [u + 13., v + 17.] } else { [0., 0.] };
            assert_eq!(
                c[i],
                [11., conditional[0], v, conditional[1]].map(f32::to_bits)
            );
        }
        eprintln!(
            "{} matched {mode} words on three {N}x{N} attachments",
            d.name()
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
