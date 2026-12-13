use super::*;

const OFFSETS: &[u8] = include_bytes!("../../fixtures/indexed_draw.offsets.dxil");

fn flags(base: Passes) -> Passes {
    Passes {
        reuse_texture_slots: true,
        mip_extents: true,
        capped_mips: true,
        group_texture_loads: true,
        coordinate_casts: true,
        coordinate_clamps: true,
        offset_loads: true,
        native_saturate: false,
        ..base
    }
}

#[test]
fn use_offsets_only_for_the_same_view_mip_and_axis() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(OFFSETS, Some(&rs), &opts);
    assert!(!Passes::NONE.offset_loads);
    assert_eq!(
        Passes::default().offset_loads,
        cfg!(feature = "experimental-offset-loads")
    );
    for p in [flags(Passes::NONE), flags(Passes::default())] {
        let reference = translate_with_passes(
            &req,
            Passes {
                offset_loads: false,
                ..p
            },
        )
        .unwrap();
        let mut offsets = translate_with_passes(&req, p).unwrap();
        let mut total = 0;
        offsets.optimizations.retain(|o| {
            if o.pass == "offset_loads" {
                total += 1;
                return false;
            }
            true
        });
        // One unshifted corner and four independent counterexamples
        // (axes, mip, immediate offset and texture) stay unchanged.
        assert_eq!(total, 7, "{}", offsets.msl);
        assert_eq!(reference.msl.matches("t.tex.read(").count(), 12);
        assert_eq!(offsets.msl.matches("t.tex.read(tap,").count(), total);
        for (s, t, expected) in [
            ("edge", "edge", 4),
            ("edge", "border", 1),
            ("border", "edge", 1),
            ("border", "border", 1),
        ] {
            let mode =
                format!("constexpr sampler tap(s_address::clamp_to_{s}, t_address::clamp_to_{t},");
            assert_eq!(offsets.msl.matches(&mode).count(), expected);
        }
        // Remove just the new 4.1 arms and recover the complete
        // pre-existing shader, including its fault and null checks.
        let mut old = offsets.msl.as_str();
        let mut kept = String::new();
        for _ in 0..total {
            let (before, after) = old.split_once("#if __METAL_VERSION__ >= 410\n").unwrap();
            let (alt, fallback) = after.split_once("#else\n").unwrap();
            assert_eq!(alt.matches("t.tex.read(").count(), 1);
            let (original, rest) = fallback.split_once("#endif\n").unwrap();
            assert_eq!(original.matches("t.tex.read(").count(), 1);
            kept.push_str(before.trim_end_matches([' ', '\t']));
            kept.push_str(original.trim_end_matches([' ', '\t']));
            old = rest;
        }
        kept.push_str(old);
        offsets.msl = kept;
        assert_eq!(reference, offsets);
    }
}

#[test]
fn require_load_group_level_and_coordinate_proofs() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(OFFSETS, Some(&rs), &opts);
    let valid = flags(Passes::NONE);
    for p in [
        Passes {
            coordinate_clamps: false,
            ..valid
        },
        Passes {
            coordinate_casts: false,
            ..valid
        },
        Passes {
            reuse_texture_slots: false,
            ..valid
        },
        Passes {
            group_texture_loads: false,
            ..valid
        },
        Passes {
            mip_extents: false,
            ..valid
        },
        Passes {
            capped_mips: false,
            ..valid
        },
    ] {
        let control = translate_with_passes(
            &req,
            Passes {
                offset_loads: false,
                ..p
            },
        )
        .unwrap();
        assert_eq!(control, translate_with_passes(&req, p).unwrap());
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_grouped_offsets_for_both_languages() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(OFFSETS, Some(&rs), &opts);
    let enabled = flags(Passes::NONE);
    let msl = translate_with_passes(&req, enabled).unwrap().msl;
    assert_eq!(msl.matches("t.tex.read(tap,").count(), 7);
    for version in [26, 27] {
        for mut target in [
            MetalTarget::macos(version, 0),
            MetalTarget::ios(version, 0),
            MetalTarget::ios_simulator(version, 0),
        ] {
            if version == 27 {
                target.msl = MslCompileOptions::metal41(false);
            }
            let tools = MetalToolchain::discover(target).unwrap();
            assert!(tools.compile(&msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
