use super::*;

const BLEND: &str = "uint4 n = uint4(a * inv) * (256u - z.f) + uint4(b * inv) * z.f;";

#[test]
fn require_both_plane_passes_and_the_packed_volume_contract() {
    assert!(!Passes::NONE.projected_planes);
    assert_eq!(
        Passes::default().projected_planes,
        cfg!(feature = "experimental-projected-planes")
    );
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for flags in 0u8..32 {
        let tr = |projected_planes| {
            translate_with_passes(
                &req,
                Passes {
                    rgb_words: flags & 1 != 0,
                    volume_weights: flags & 2 != 0,
                    volume_fma: flags & 4 != 0,
                    volume_planes: flags & 8 != 0,
                    fixed_axis: flags & 16 != 0,
                    volume_interior: flags & 16 != 0,
                    projected_planes,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = tr(false);
        let mut after = tr(true);
        assert!(!before.msl.contains(BLEND));
        if flags & 15 == 15 {
            assert_eq!(after.msl.matches(BLEND).count(), 1);
            assert!(after.msl.contains("if (all(high <= min(p, 142u)))"));
            assert!(!after.msl.contains("return fma(b - a, fz, a);"));
            assert!(!after.msl.contains("PF_VOLUME_PROJECTED"));
            // Compare the complete tap acquisition, fallback and caller.
            // The only differences can be inside this early return.
            let range = |s: &str| {
                let start = s
                    .find("    // Only DXGI 26 reaches this overload.")
                    .or_else(|| s.find("    // RG11B10Float only. First establish"))
                    .unwrap();
                let end = s[start..]
                    .find("    // Split each exact XY product")
                    .unwrap();
                start..start + end
            };
            after
                .msl
                .replace_range(range(&after.msl), &before.msl[range(&before.msl)]);
            let old = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "projected_planes");
            assert_eq!(old, after.optimizations.len() + 4);
        }
        assert_eq!(after, before, "pass mask {flags}");
    }
}

#[test]
fn exclude_the_first_plane_that_can_round_down_to_the_boundary() {
    // All four taps are representable E5M6 values in units of 2^-20.
    // The second plane is black. All three fractional coordinates are 1/256.
    let first = 256u64 * 255 * 255 + 512 * 255 + 255 + 2;
    assert_eq!(first, (1 << 24) + 1);
    let plane = first as f32;
    assert_eq!(plane, (1u32 << 24) as f32);
    let scale = f32::from_bits((127 - 44) << 23);
    let exact = (first * 255) as f32 * scale;
    let too_wide = plane * 255.0 * scale;
    assert_eq!(exact.to_bits(), 0x397f0001);
    assert_eq!(too_wide.to_bits(), 0x397f0000);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 and 4.1 SDKs"]
fn compile_projected_planes_with_both_language_versions() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for interior in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                rgb_words: true,
                volume_weights: true,
                volume_fma: true,
                volume_planes: true,
                projected_planes: true,
                sample_runs: interior,
                volume_interior: interior,
                volume_offsets: interior,
                fixed_axis: interior,
                rgb_fold: interior,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert!(t.msl.contains(BLEND));
        for mut target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            for modern in [false, true] {
                if modern {
                    target.min_os = (27, 0);
                    target.msl = MslCompileOptions::metal41(false);
                }
                let tools = MetalToolchain::discover(target).unwrap();
                assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}
