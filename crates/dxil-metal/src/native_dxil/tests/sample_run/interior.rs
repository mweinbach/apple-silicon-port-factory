use super::*;

const INSIDE: Passes = Passes {
    fixed_axis: true,
    rgb_words: true,
    volume_weights: true,
    volume_interior: true,
    ..Passes::NONE
};
#[test]
fn only_specialize_verified_volume_footprints() {
    assert!(!Passes::NONE.volume_interior && !Passes::NONE.volume_offsets);
    assert_eq!(
        Passes::default().volume_interior,
        cfg!(feature = "experimental-volume-interior")
    );
    assert_eq!(
        Passes::default().volume_offsets,
        cfg!(feature = "experimental-volume-offsets")
    );
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [
        Passes {
            fixed_axis: false,
            ..INSIDE
        },
        Passes {
            rgb_words: false,
            ..INSIDE
        },
        Passes {
            volume_weights: false,
            ..INSIDE
        },
        Passes {
            volume_interior: false,
            ..INSIDE
        },
    ] {
        let normal = translate_with_passes(
            &req,
            Passes {
                volume_interior: false,
                ..base
            },
        )
        .unwrap();
        let guarded = translate_with_passes(
            &req,
            Passes {
                volume_offsets: true,
                ..base
            },
        )
        .unwrap();
        assert_eq!(normal, guarded);
    }
    for sample_runs in [false, true] {
        for volume_fma in [false, true] {
            let tr = |volume_interior, volume_offsets| {
                translate_with_passes(
                    &req,
                    Passes {
                        sample_runs,
                        volume_fma,
                        volume_interior,
                        volume_offsets,
                        ..INSIDE
                    },
                )
                .unwrap()
            };
            let before = tr(false, false);
            assert!(!before.msl.contains("pf_dense_volume"));
            for offsets in [false, true] {
                let mut after = tr(true, offsets);
                let text = &after.msl;
                let guard = "if ((pf_image & 255u) == 26u) return pf_dense_volume(";
                let sites = if sample_runs { 1 } else { 4 };
                assert_eq!(text.matches(guard).count(), sites);
                assert_eq!(text.matches("return pf_packed_spatial(").count(), sites);
                assert!(text.contains("((state & 2047u) == 1u) & linear"));
                assert!(text.contains(
                    "(last < 16384u) & (fixed < (last << 8u)) & (fraction != 0u) & !isnan(uv)"
                ));
                assert!(text.contains("if ((x.f | y.f | z.f) == 0u) return t000;"));
                assert!(text.contains("return any(p < 0) ? border : tex.read(uint3(p), m);"));
                assert_eq!(
                    text.matches("tex.read(point, p, int3(").count(),
                    if offsets { 8 } else { 0 }
                );
                assert_eq!(text.matches("tex.read(uint3(p + int3(").count(), 8);
                assert_eq!(text.contains("#if __METAL_VERSION__ >= 410"), offsets);
                assert!(!text.contains("PF_VOLUME_"));
                assert_eq!(text.contains("return fma(b - a, fz, a);"), volume_fma);
                assert_eq!(
                    after
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "volume_interior")
                        .count(),
                    4
                );
                assert_eq!(
                    after
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "volume_offsets")
                        .count(),
                    if offsets { 4 } else { 0 }
                );
                after
                    .optimizations
                    .retain(|o| !matches!(o.pass, "volume_interior" | "volume_offsets"));
                after.msl = before.msl.clone();
                assert_eq!(before, after);
            }
        }
    }
    let mut ir = imported(CODE);
    ir.disable_optimizations = true;
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(INSIDE))
        .unwrap()
        .is_empty());
    assert!(!plan.volume_interior && !plan.volume_offsets);
}

#[test]
fn recheck_each_texel_offset_after_planning() {
    for planned in [false, true] {
        let mut ir = imported(CODE);
        let rs = layout();
        let zero = ir.values.len();
        ir.values.push(ir::Value {
            ty: ir::UINT,
            data: ir::Data::Zero,
        });
        let one = ir.values.len();
        ir.values.push(ir::Value {
            ty: ir::UINT,
            data: ir::Data::Bits(1),
        });
        let shift = |ir: &mut ir::Shader| {
            let mut count = 0;
            for inst in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
                if matches!(inst.op, ir::Op::Dx { opcode: 62, .. }) {
                    if count < 3 {
                        inst.args[6..9].fill(zero);
                        inst.args[6 + count] = one;
                    }
                    count += 1;
                }
            }
            assert_eq!(count, 4);
        };
        if !planned {
            shift(&mut ir);
        }
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        let opts = link_access(&mut ir, Some(&rs), &mut plan, Some(INSIDE)).unwrap();
        let hits = opts.iter().filter(|o| o.pass == "volume_interior").count();
        assert_eq!(hits, if planned { 4 } else { 1 });
        if planned {
            shift(&mut ir);
        }
        let source = emit::source(&ir, &plan, "probe").unwrap();
        assert_eq!(source.matches("return pf_dense_volume(").count(), 1);
        for offset in ["int3(1, 0, 0)", "int3(0, 1, 0)", "int3(0, 0, 1)"] {
            assert!(source.contains(&format!("extent, {offset}, 3u,")));
        }
    }
}

#[test]
fn exclude_collapsed_axes_and_clamp_boundaries() {
    // The upper limit is exclusive. Negative lower neighbors wrap to
    // large unsigned values. A zero remainder has no positive second tap.
    for side in [1, 2, 3, 7, 19, 256, 2048, 16383, 16384] {
        for q in (-128i32..=512).chain((side - 1) * 256 - 512..=side * 256 + 128) {
            let fixed = q as u32;
            let admitted = fixed < ((side as u32 - 1) << 8) && fixed & 255 != 0;
            let left = q.div_euclid(256);
            let right = left + 1;
            assert_eq!(
                admitted,
                left >= 0 && right < side && q.rem_euclid(256) != 0
            );
            if admitted {
                assert_eq!((fixed >> 8) as i32, left);
            }
        }
    }
    for state in 0..4096u32 {
        // The upper bits encode the border and must not relax addressing.
        assert_eq!(
            state & 2047 == 1,
            state & 3 == 1 && [2, 5, 8].into_iter().all(|n| (state >> n) & 7 == 0)
        );
    }
}

#[test]
#[ignore = "requires the offline Metal 4.1 toolchain"]
fn compile_volume_offsets_with_both_language_versions() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for sample_runs in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                volume_offsets: true,
                volume_fma: sample_runs,
                sample_runs,
                ..INSIDE
            },
        )
        .unwrap();
        for mut target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let old = MetalToolchain::discover(target).unwrap();
            assert!(old.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            target.min_os = (27, 0);
            target.msl = MslCompileOptions::metal41(false);
            let modern = MetalToolchain::discover(target).unwrap();
            assert!(modern.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
