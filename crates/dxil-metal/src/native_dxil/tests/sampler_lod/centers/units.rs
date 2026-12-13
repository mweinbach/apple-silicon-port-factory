use super::*;

mod cells;

const BASE: Passes = Passes {
    cube_centers: true,
    cube_weights: true,
    shared_cube_taps: true,
    ..RGB_WORDS
};
const SOLO: Passes = Passes {
    cube_unit_solo: true,
    ..BASE
};
const RUN: Passes = Passes {
    cube_unit_run6: true,
    ..SOLO
};

#[test]
fn only_the_complete_fixed_compute_path_can_request_unit_taps() {
    assert!(!Passes::NONE.cube_unit_solo && !Passes::NONE.cube_unit_run6);
    assert_eq!(
        Passes::default().cube_unit_solo,
        cfg!(feature = "experimental-cube-unit-solo")
    );
    assert_eq!(
        Passes::default().cube_unit_run6,
        cfg!(feature = "experimental-cube-unit-run6")
    );
    let opts = CompileOptions::default();
    for (code, rs) in [
        (CUBES, image_root(1)),
        (LAYERS, image_root(3)),
        (level_calls::CODE, level_calls::layout()),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for level_calls in [false, true] {
            for cube_row_reads in [false, true] {
                for rgb_split in [false, true] {
                    let tr = |p| {
                        translate_with_passes(
                            &req,
                            Passes {
                                level_calls,
                                cube_row_reads,
                                rgb_split,
                                ..p
                            },
                        )
                        .unwrap()
                    };
                    let ordinary = tr(BASE);
                    let local = tr(SOLO);
                    let mut owners = tr(RUN);
                    if code != CUBES {
                        // No ordinary cube, or two distinct fixed table entries.
                        // An outlined helper cannot upgrade either selection.
                        assert_eq!(ordinary, local);
                        assert_eq!(ordinary, owners);
                        assert_eq!(
                            ordinary,
                            tr(Passes {
                                cube_cell_reads: true,
                                ..RUN
                            })
                        );
                        continue;
                    }
                    assert_eq!(ordinary.access, local.access);
                    assert_eq!(ordinary.access, owners.access);
                    assert!(!ordinary.msl.contains("uint xface ="));
                    assert!(local.msl.contains("uint xface ="));
                    assert!(!local.msl.contains("simd_shuffle("));
                    assert!(!local.msl.contains("thread_index_in_simdgroup"));
                    let s = &owners.msl;
                    assert!(s.contains("meta == (26ul << 32)"));
                    assert!(s.contains("packed_rgb & use_centers & (side == 1) & (product != 0u)"));
                    assert!(s.contains("if (pf_width == 32u)"));
                    assert!(s.contains("uint live = uint(ulong(simd_active_threads_mask()))"));
                    assert!(s.contains("pairs & (pairs >> 2u) & (pairs >> 4u)"));
                    assert!(s.contains("simd_all(m == simd_broadcast_first(m))"));
                    assert!(s.contains("if ((needed & (1u << owner_face)) != 0u)"));
                    assert!(s.contains("tex.read(uint2(0u), owner_face, m)"));
                    assert!(s.contains("== 26u, pf_lane, pf_width);"));
                    assert_eq!(s.matches("simd_shuffle(").count(), 3);
                    assert_eq!(s.matches("thread_index_in_simdgroup").count(), 1);
                    assert_eq!(s.matches("threads_per_simdgroup").count(), 1);
                    for token in [
                        "is_null_texture(",
                        "pf_packed_filter(",
                        "pf_cube_project(",
                        ".gather(",
                        ".write(",
                        "threadgroup_barrier(",
                    ] {
                        assert_eq!(
                            s.matches(token).count(),
                            ordinary.msl.matches(token).count()
                        );
                    }
                    for pass in ["cube_unit_solo", "cube_unit_run6"] {
                        assert_eq!(
                            owners
                                .optimizations
                                .iter()
                                .filter(|o| o.pass == pass)
                                .count(),
                            1
                        );
                    }
                    owners
                        .optimizations
                        .retain(|o| !matches!(o.pass, "cube_unit_solo" | "cube_unit_run6"));
                    owners.msl = ordinary.msl.clone();
                    assert_eq!(ordinary, owners);
                }
            }
        }
    }
}

#[test]
fn a_missing_prerequisite_preserves_the_ordinary_program() {
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CUBES, Some(&rs), &opts);
    for p in [
        Passes {
            cube_unit_solo: false,
            ..RUN
        },
        Passes {
            rgb_words: false,
            ..RUN
        },
        Passes {
            cube_centers: false,
            ..RUN
        },
        Passes {
            cube_weights: false,
            ..RUN
        },
        Passes {
            shared_cube_taps: false,
            ..RUN
        },
    ] {
        let off = Passes {
            cube_unit_solo: false,
            cube_unit_run6: false,
            ..p
        };
        assert_eq!(
            translate_with_passes(&req, p).unwrap(),
            translate_with_passes(&req, off).unwrap()
        );
    }
}

#[test]
fn recheck_selectors_links_and_control_before_emission() {
    let rs = image_root(1);
    let mut ir = imported(CUBES);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(RUN)).unwrap();
    compute_guards(&ir, &mut plan);
    let (block, sample) = ir
        .blocks
        .iter()
        .enumerate()
        .find_map(|(b, block)| {
            block
                .code
                .iter()
                .find(|i| {
                    matches!(i.op, ir::Op::Dx { opcode: 62, .. })
                        && matches!(
                            plan.access[plan.handles[&i.args[0]]].kind,
                            ResourceKind::TextureCube { component: 9 }
                        )
                })
                .map(|i| (b, i))
        })
        .unwrap();
    let image = plan.handles[&sample.args[0]];
    let sampler = plan.handles[&sample.args[1]];
    let mut log = vec![];
    plan.unit_cube = emit::UnitCube::derive(&ir, &plan, true, &mut log);
    assert_eq!(log.len(), 2);
    assert!(plan.unit_cube.run6());
    plan.unit_cube.verify(&ir, &plan).unwrap();
    let reject = |ir: &ir::Shader, plan: &bindings::Plan| {
        assert!(plan.unit_cube.verify(ir, plan).is_err());
        let mut changes = vec![];
        assert!(!emit::UnitCube::derive(ir, plan, true, &mut changes).run6());
        assert!(changes.is_empty());
    };
    for row in [image, sampler] {
        let original = plan.access[row].clone();
        for test in 0..12 {
            let r = &mut plan.access[row];
            match test {
                0 => r.count = None,
                1 => r.count = Some(2),
                2 => r.index_value = Some(0),
                3 => r.nonuniform = true,
                4 => r.binding = Binding::Heap { index: 0 },
                5 => r.write = true,
                6 => r.atomic = true,
                7 => r.read = false,
                8 => r.comparison = true,
                9 => r.globally_coherent = true,
                10 => r.raster_ordered = true,
                _ => r.guarded_texture = true,
            }
            reject(&ir, &plan);
            plan.access[row] = original.clone();
        }
    }
    let saved = plan.access[image].clone();
    plan.access[image].packed_samplers = Some(Box::new([]));
    reject(&ir, &plan);
    plan.access[image] = saved.clone();
    plan.access[image].float16_filter = false;
    reject(&ir, &plan);
    plan.access[image] = saved.clone();
    let Binding::Table { offset, index } = saved.binding else {
        panic!("table required")
    };
    plan.access[image].binding = Binding::Table {
        offset,
        index: index + 1,
    };
    assert!(plan.unit_cube.verify(&ir, &plan).is_err());
    plan.access[image] = saved;
    plan.memory.masked_sync = Some((block, 0));
    reject(&ir, &plan);
    plan.memory.masked_sync = None;
    ir.disable_optimizations = true;
    reject(&ir, &plan);
    ir.disable_optimizations = false;
    ir.blocks[block].exit = ir::Exit::Jump(block);
    reject(&ir, &plan);
}

#[test]
fn six_active_lanes_are_separate_from_the_physical_width() {
    for shift in 0..=23 {
        for pattern in 0u32..512 {
            let live = pattern << shift;
            let pairs = live & (live >> 1);
            let runs = pairs & (pairs >> 2) & (pairs >> 4);
            let expected = (0..=26).find(|&b| (live >> b) & 63 == 63);
            assert_eq!((runs != 0).then(|| runs.trailing_zeros()), expected);
            if let Some(first) = expected {
                for request in [0b010101, 0b101010, 0b110111, 0b111111] {
                    let mut seen = 0;
                    for lane in 0..32u32 {
                        let face = lane.wrapping_sub(first) & 31;
                        if live & (1 << lane) != 0 && request & (1u32 << face) != 0 {
                            assert!(face < 6);
                            assert_eq!(seen & (1 << face), 0);
                            assert_eq!(first + face, lane);
                            seen |= 1 << face;
                        }
                    }
                    assert_eq!(seen, request);
                }
            }
        }
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_unit_cube_controls_for_each_supported_target() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CUBES, Some(&rs), &opts);
    for passes in [
        SOLO,
        RUN,
        Passes {
            cube_cell_reads: true,
            ..SOLO
        },
        Passes {
            cube_cell_reads: true,
            cube_row_reads: true,
            ..SOLO
        },
        Passes {
            cube_cell_reads: true,
            ..RUN
        },
        Passes {
            cube_cell_reads: true,
            cube_row_reads: true,
            ..RUN
        },
        Passes {
            cube_row_reads: true,
            ..RUN
        },
    ] {
        let msl = translate_with_passes(&req, passes).unwrap().msl;
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let old = MetalToolchain::discover(target).unwrap();
            assert!(old.compile(&msl).unwrap().starts_with(b"MTLB"));
            let mut target = target;
            target.min_os = (27, 0);
            target.msl = MslCompileOptions::metal41(false);
            let modern = MetalToolchain::discover(target).unwrap();
            assert!(modern.compile(&msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
