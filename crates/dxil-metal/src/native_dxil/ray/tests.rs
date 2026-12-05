use super::super::Error;
use super::*;

// Original project-authored lib_6_3 also drives the renderer's reference control.
const LIB: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/dispatch_rays.lib.dxil");

#[test]
fn checked_export_index_and_embedded_global_root() {
    let info = LibraryInfo::read(LIB).unwrap();
    assert_eq!(info.functions.len(), 6);
    let ch = info.resolve("ClosestHitLocal").unwrap();
    assert_eq!(info.resolve(&ch.name).unwrap(), ch);
    assert_eq!(
        (ch.kind, ch.payload_size, ch.attribute_size),
        (ProgramKind::ClosestHit, 32, 8)
    );
    assert_eq!(info.global_root.as_ref().unwrap().parameters.len(), 4);
    assert!(matches!(info.resolve("Absent"), Err(Error::Invalid(_))));
}

fn change_rdat(edit: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let c = Container::parse(LIB).unwrap();
    let mut d = c.part(dxbc::FOURCC_RDAT).unwrap().to_vec();
    edit(&mut d);
    let parts: Vec<_> = c
        .parts
        .iter()
        .map(|p| {
            (
                p.fourcc,
                if p.fourcc == dxbc::FOURCC_RDAT {
                    d.as_slice()
                } else {
                    p.data
                },
            )
        })
        .collect();
    dxbc::build_container(&parts)
}

#[test]
fn malformed_directories_names_extents_and_subobjects_fail_closed() {
    for i in [4usize, 8] {
        let b = change_rdat(|d| d[i..i + 4].fill(255));
        assert!(matches!(LibraryInfo::read(&b), Err(Error::Invalid(_))));
    }
    for (kind, field) in [(4, 0), (4, 4), (6, 12)] {
        let b = change_rdat(|d| {
            let base = rdat::word(d, 8 + if kind == 4 { 2 } else { 5 } * 4).unwrap() as usize;
            assert_eq!(rdat::word(d, base).unwrap(), kind);
            d[base + 16 + field..base + 20 + field].fill(255);
        });
        assert!(matches!(LibraryInfo::read(&b), Err(Error::Invalid(_))));
    }
    let b = change_rdat(|d| {
        let base = rdat::word(d, 28).unwrap() as usize;
        d[base + 16] = 2;
    });
    assert!(
        matches!(LibraryInfo::read(&b),Err(Error::Unsupported(e)) if e.contains("embedded state subobject"))
    );
}

use crate::root_signature::{flags, RootParameter, RootParameterKind, RootSignature};
use std::sync::Arc;
const ADV: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/native_ray.dxil");
fn local(reg: u32, space: u32, words: u32) -> Arc<RootSignature> {
    let mut d = RootSignatureDesc::covering(&[]);
    d.flags = flags::LOCAL_ROOT_SIGNATURE;
    d.parameters.push(RootParameter {
        visibility: 0,
        kind: RootParameterKind::Constants {
            shader_register: reg,
            register_space: space,
            num_32bit_values: words,
        },
    });
    RootSignature::new_deferred(d)
}
fn base(rs: &RootSignature) -> Pipeline<'_> {
    let e = |entry| Export { dxil: LIB, entry };
    Pipeline {
        global_root: None,
        max_payload_bytes: 32,
        max_attribute_bytes: 8,
        max_trace_depth: 1,
        flags: 0,
        records: vec![
            Record {
                name: "R",
                program: Program::RayGeneration(e("RayGenMain")),
                local_root: None,
            },
            Record {
                name: "M",
                program: Program::Miss(e("MissMain")),
                local_root: None,
            },
            Record {
                name: "M2",
                program: Program::Miss(e("MissAlt")),
                local_root: None,
            },
            Record {
                name: "H",
                program: Program::HitGroup {
                    closest: Some(e("ClosestHitMain")),
                    any: None,
                    intersection: None,
                },
                local_root: None,
            },
            Record {
                name: "H2",
                program: Program::HitGroup {
                    closest: Some(e("ClosestHitLocal")),
                    any: Some(e("AnyHitRejectPrim1")),
                    intersection: None,
                },
                local_root: Some(rs),
            },
        ],
    }
}
fn global() -> Arc<RootSignature> {
    use crate::DescriptorRangeType::*;
    RootSignature::new_deferred(RootSignatureDesc::covering_bindings([
        (Srv, 1, 2, 1),
        (Uav, 0, 3, 1),
        (Cbv, 0, 0, 1),
        (Cbv, 2, 3, 1),
        (Srv, 2, 4, 1),
    ]))
}
fn advanced<'a>(global: &'a RootSignature, local: &'a RootSignature) -> Pipeline<'a> {
    let e = |entry| Export { dxil: ADV, entry };
    let records = [
        ("R", Program::RayGeneration(e("Launch"))),
        ("A", Program::Callable(e("Add"))),
        ("B", Program::Callable(e("Mix"))),
        ("M", Program::Miss(e("Sky"))),
        (
            "T",
            Program::HitGroup {
                closest: Some(e("Triangle")),
                any: None,
                intersection: None,
            },
        ),
        (
            "P",
            Program::HitGroup {
                closest: Some(e("Procedural")),
                any: Some(e("Filter")),
                intersection: Some(e("Bounds")),
            },
        ),
    ]
    .into_iter()
    .map(|(name, program)| Record {
        name,
        program,
        local_root: Some(local),
    })
    .collect();
    Pipeline {
        global_root: Some(global),
        max_payload_bytes: 16,
        max_attribute_bytes: 8,
        max_trace_depth: 2,
        flags: 0,
        records,
    }
}
#[test]
fn linked_triangle_library_uses_embedded_global_and_one_local_root() {
    let rs = local(0, 1, 2);
    let p = base(&rs);
    let t = translate(&p).unwrap();
    assert_eq!(t.stages.len(), 6);
    assert_eq!(t.layout, p.layout().unwrap());
    assert_eq!(t.stages.iter().filter(|s| !s.local.is_empty()).count(), 1);
    assert!(t.msl.contains("get_committed_triangle_barycentric_coord"));
}
#[test]
fn rejects_opt_in_qualifiers_and_conflicting_root_flags() {
    let dxil = include_bytes!("../../../tests/fixtures/ray_paq.dxil");
    let p = Pipeline {
        global_root: None,
        max_payload_bytes: 4,
        max_attribute_bytes: 8,
        max_trace_depth: 1,
        flags: 0,
        records: vec![
            Record {
                name: "launch",
                program: Program::RayGeneration(Export {
                    dxil,
                    entry: "Launch",
                }),
                local_root: None,
            },
            Record {
                name: "miss",
                program: Program::Miss(Export {
                    dxil,
                    entry: "Copy",
                }),
                local_root: None,
            },
        ],
    };
    let err = translate(&p).unwrap_err();
    assert!(
        matches!(&err, Error::Unsupported(e) if e.contains("payload access qualifiers")),
        "{err}"
    );
    let rs = local(0, 1, 2);
    let mut p = base(&rs);
    let mut desc = LibraryInfo::read(LIB).unwrap().global_root.unwrap();
    desc.flags ^= 1;
    let other = RootSignature::new_deferred(desc);
    p.global_root = Some(&other);
    assert!(translate(&p)
        .unwrap_err()
        .to_string()
        .contains("embedded global root"));
}

#[test]
fn linked_all_ray_stages_and_identifiers() {
    let (g, l) = (global(), local(1, 2, 1));
    let mut p = advanced(&g, &l);
    let t = translate(&p).unwrap();
    assert_eq!(t.stages.len(), 8);
    assert_eq!(t.layout, p.layout().unwrap());
    assert_eq!(t.layout.identifiers["P"][0], 6);
    assert_eq!(t.stages[0].local.len(), 1);
    assert_eq!(t.stages[0].global.len(), 3);
    p.max_trace_depth = 1;
    assert_ne!(
        t.layout.identifiers["R"],
        p.layout().unwrap().identifiers["R"]
    );
}
#[test]
fn rejects_wrong_roles_roots_and_limits() {
    let (g, l) = (global(), local(1, 2, 1));
    let mut p = advanced(&g, &l);
    p.max_payload_bytes = 12;
    assert!(translate(&p).unwrap_err().to_string().contains("payload"));
    p.max_payload_bytes = 16;
    p.max_attribute_bytes = 4;
    assert!(translate(&p).unwrap_err().to_string().contains("attribute"));
    p.max_attribute_bytes = 8;
    p.max_trace_depth = 32;
    assert!(p.layout().is_err());
    p.max_trace_depth = 2;
    p.records[0].local_root = None;
    assert!(translate(&p)
        .unwrap_err()
        .to_string()
        .contains("global/local"));
    p.records[0].local_root = Some(&g);
    assert!(p.layout().is_err());
    p.records[0].local_root = Some(&l);
    p.records[1].program = Program::Miss(Export {
        dxil: ADV,
        entry: "Add",
    });
    assert!(translate(&p)
        .unwrap_err()
        .to_string()
        .contains("actual Callable"));
    p.records[1].name = "R";
    assert!(p.layout().is_err());
}

#[test]
fn optimized_dispatch_preserves_record_abi() {
    let (g, l) = (global(), local(1, 2, 1));
    let p = advanced(&g, &l);
    let baseline = translate_with_passes(&p, crate::native_dxil::Passes::NONE).unwrap();
    let optimized = translate(&p).unwrap();
    assert_eq!(baseline.layout, optimized.layout);
    assert!(baseline.stages.iter().all(|s| s.optimizations.is_empty()));
    assert!(optimized.stages.iter().any(|s| !s.optimizations.is_empty()));
    assert!(baseline.msl != optimized.msl);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Xcode Metal tools for macOS and iOS"]
fn compile_linked_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let (g, l, l2) = (global(), local(1, 2, 1), local(0, 1, 2));
    for p in [base(&l2), advanced(&g, &l)] {
        for passes in [
            crate::native_dxil::Passes::NONE,
            crate::native_dxil::Passes::default(),
        ] {
            let t = translate_with_passes(&p, passes).unwrap();
            for target in [MetalTarget::macos(27, 0), MetalTarget::ios(27, 0)] {
                let data = MetalToolchain::discover(target)
                    .unwrap()
                    .compile(&t.msl)
                    .unwrap();
                assert!(data.starts_with(b"MTLB"));
            }
        }
    }
}

/// Optional inventory of original, owner-supplied DXBC libraries. A covering
/// root and independent hit groups make this a frontend/Metal compiler check.
/// It does not reconstruct the application's state objects or execute them.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "set PORT_NATIVE_RAY_LIBRARIES to a directory of original .dxil libraries"]
fn original_library_inventory() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let dir = std::env::var_os("PORT_NATIVE_RAY_LIBRARIES").expect("PORT_NATIVE_RAY_LIBRARIES");
    let tools = MetalToolchain::discover(MetalTarget::macos(27, 0)).unwrap();
    let (mut total, mut indexed, mut linked, mut compiled) = (0, 0, 0, 0);
    for path in std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|s| s == "dxil"))
    {
        total += 1;
        let data = std::fs::read(&path).unwrap();
        let result = (|| -> Result<()> {
            let info = LibraryInfo::read(&data)?;
            indexed += 1;
            let root = if info.global_root.is_none() {
                RootSignatureDesc::covering_dxil(&data).map(RootSignature::new_deferred)
            } else {
                None
            };
            let mut records = vec![];
            for f in &info.functions {
                let e = Export {
                    dxil: &data,
                    entry: &f.name,
                };
                let program = match f.kind {
                    ProgramKind::RayGeneration => Program::RayGeneration(e),
                    ProgramKind::Miss => Program::Miss(e),
                    ProgramKind::Callable => Program::Callable(e),
                    kind => Program::HitGroup {
                        closest: (kind == ProgramKind::ClosestHit).then_some(e),
                        any: (kind == ProgramKind::AnyHit).then_some(e),
                        intersection: (kind == ProgramKind::Intersection).then_some(e),
                    },
                };
                records.push(Record {
                    name: &f.name,
                    program,
                    local_root: None,
                });
            }
            let t = translate(&Pipeline {
                global_root: root.as_deref(),
                max_payload_bytes: 4096,
                max_attribute_bytes: 32,
                max_trace_depth: 1,
                flags: 0,
                records,
            })?;
            linked += 1;
            tools
                .compile(&t.msl)
                .map_err(|e| invalid(format!("Metal compile failed {e}")))?;
            compiled += 1;
            Ok(())
        })();
        eprintln!("{} {result:?}", path.display());
    }
    eprintln!(
        "original libraries {total}, indexed {indexed}, linked {linked}, Metal compiled {compiled}"
    );
    assert!(total > 0);
}

const DISTANCE: &[u8] =
    include_bytes!("../../../../d3d12-metal/tests/fixtures/native_distance.dxil");

#[test]
fn annotated_library_handles_and_unselected_callable() {
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(DISTANCE).unwrap());
    let e = |entry| Export {
        dxil: DISTANCE,
        entry,
    };
    let mut p = Pipeline {
        global_root: Some(&rs),
        max_payload_bytes: 4,
        max_attribute_bytes: 8,
        max_trace_depth: 1,
        flags: 0,
        records: vec![
            Record {
                name: "launch alias",
                program: Program::RayGeneration(e("Distance")),
                local_root: None,
            },
            Record {
                name: "hit",
                program: Program::HitGroup {
                    closest: Some(e("DistanceHit")),
                    any: None,
                    intersection: None,
                },
                local_root: None,
            },
            Record {
                name: "miss",
                program: Program::Miss(e("DistanceMiss")),
                local_root: None,
            },
        ],
    };
    let t = translate(&p).unwrap();
    assert_eq!(t.stages[0].global.len(), 3);
    assert_eq!(t.stages[0].global.iter().filter(|a| a.write).count(), 1);
    p.records.push(Record {
        name: "nested",
        program: Program::Callable(e("Nested")),
        local_root: None,
    });
    assert!(matches!(translate(&p),Err(Error::Unsupported(e)) if e.contains("nested CallShader")));
}

#[test]
fn vector_calls_preserve_masks_and_decline_status_and_unproved_offsets() {
    let dxil = include_bytes!("../../../../d3d12-metal/tests/fixtures/native_vector.dxil");
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(dxil).unwrap());
    let library = |entry| Export { dxil, entry };
    let mut p = Pipeline {
        global_root: Some(&rs),
        max_payload_bytes: 4,
        max_attribute_bytes: 8,
        max_trace_depth: 1,
        flags: 0,
        records: vec![
            Record {
                name: "launch",
                program: Program::RayGeneration(library("Distance")),
                local_root: None,
            },
            Record {
                name: "hit",
                program: Program::HitGroup {
                    closest: Some(Export {
                        dxil: DISTANCE,
                        entry: "DistanceHit",
                    }),
                    any: None,
                    intersection: None,
                },
                local_root: None,
            },
            Record {
                name: "miss",
                program: Program::Miss(Export {
                    dxil: DISTANCE,
                    entry: "DistanceMiss",
                }),
                local_root: None,
            },
        ],
    };
    for passes in [
        crate::native_dxil::Passes::NONE,
        crate::native_dxil::Passes::default(),
    ] {
        let t = translate_with_passes(&p, passes).unwrap();
        assert_eq!(t.stages[0].global.len(), 3);
        assert_eq!(t.stages[0].global.iter().filter(|a| a.write).count(), 1);
    }
    for (entry, why) in [("Residency", "residency"), ("Wide", "constant byte offset")] {
        p.records[0].program = Program::RayGeneration(library(entry));
        let e = translate(&p).err().unwrap();
        assert!(matches!(&e,Error::Unsupported(s) if s.contains(why)), "{e}");
    }
}

const TEXTURES: [&[u8]; 4] = [
    include_bytes!("../../../../d3d12-metal/tests/fixtures/native_texture_65.dxil"),
    include_bytes!("../../../../d3d12-metal/tests/fixtures/native_texture.dxil"),
    include_bytes!("../../../../d3d12-metal/tests/fixtures/native_texture_67.dxil"),
    include_bytes!("../../../../d3d12-metal/tests/fixtures/native_texture_69.dxil"),
];

fn textures<'a>(dxil: &'a [u8], root: &'a RootSignature) -> Pipeline<'a> {
    let e = |entry| Export { dxil, entry };
    Pipeline {
        global_root: Some(root),
        max_payload_bytes: 4,
        max_attribute_bytes: 8,
        max_trace_depth: 1,
        flags: 0,
        records: vec![
            Record {
                name: "launch",
                program: Program::RayGeneration(e("Launch")),
                local_root: None,
            },
            Record {
                name: "miss",
                program: Program::Miss(e("Miss")),
                local_root: None,
            },
            Record {
                name: "group",
                program: Program::HitGroup {
                    closest: Some(e("Hit")),
                    any: None,
                    intersection: None,
                },
                local_root: None,
            },
        ],
    }
}

#[test]
fn relative_library_indices_and_linked_texture_effects() {
    for dxil in TEXTURES {
        let desc = RootSignatureDesc::covering_dxil(dxil).unwrap();
        let root = RootSignature::new_deferred(desc);
        for passes in [
            crate::native_dxil::Passes::NONE,
            crate::native_dxil::Passes::default(),
        ] {
            let t = translate_with_passes(&textures(dxil, &root), passes).unwrap();
            let launch = &t.stages[0].global;
            let indexed = launch.iter().find(|a| a.index_value.is_some()).unwrap();
            assert_eq!(
                (indexed.register, indexed.count, indexed.nonuniform),
                (1, Some(3), true)
            );
            for (stage, reg) in t.stages[1..].iter().zip([3, 2]) {
                let layer = stage
                    .global
                    .iter()
                    .find(|a| a.class == crate::DescriptorRangeType::Srv)
                    .unwrap();
                assert_eq!(
                    (layer.register, layer.count, layer.index_value),
                    (reg, Some(1), None)
                );
                assert_eq!(stage.global.len(), if reg == 2 { 3 } else { 2 });
            }
            let sampler = t.stages[2]
                .global
                .iter()
                .find(|a| a.class == crate::DescriptorRangeType::Sampler)
                .unwrap();
            assert!(!sampler.zero_bias && sampler.sampler_lod.has_footprint());
            assert!(t.msl.contains("gradient2d("));
            assert!(t.msl.contains("access::read_write"));
            assert!(t.msl.contains(".fence()"));
        }
    }
}
