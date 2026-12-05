//! Original DXC container inputs. The matching HLSL lists reproduction commands.
use super::*;
use crate::{native::NativeBindings, root_signature::flags};
use std::sync::Arc;

mod root_words;

pub(super) const TABLES: [&[u8]; 2] = [
    include_bytes!("../fixtures/tables65.dxil"),
    include_bytes!("../fixtures/tables66.dxil"),
];
pub(super) const DIRECT: &[u8] = include_bytes!("../fixtures/direct66.dxil");
pub(super) const TICKETS: &[u8] = include_bytes!("../fixtures/tickets66.dxil");
pub(super) const DEPTH_HEAP: &[u8] = include_bytes!("../fixtures/depth_heap66.dxil");
const BOUNDS: &[u8] = include_bytes!("../fixtures/bounds66.dxil");
pub(super) const ALIAS: &[u8] = include_bytes!("../fixtures/alias66.dxil");
pub(super) const EDGE: &[u8] = include_bytes!("../fixtures/edge66.dxil");
const PIXEL: &[u8] = include_bytes!("../fixtures/direct_pixel66.dxil");

fn slots(class: Class, space: u32, reg: u32, count: u32, offset: u32) -> DescriptorRange {
    DescriptorRange {
        register_space: space,
        flags: if class == Class::Sampler { 1 } else { 3 },
        ..range(class, reg, count, offset)
    }
}

fn constants() -> Param {
    Param::Constants {
        shader_register: 0,
        register_space: 0,
        num_32bit_values: 1,
    }
}

pub(super) fn tables_root(tail: u32) -> Arc<RootSignature> {
    root(vec![
        constants(),
        Param::DescriptorTable(vec![
            slots(Class::Srv, 1, 6, 5, 2),
            slots(Class::Uav, 1, 3, 3, u32::MAX),
            slots(Class::Cbv, 4, 5, 2, u32::MAX),
            slots(Class::Srv, 2, 5, tail, 12),
        ]),
    ])
}

pub(super) fn alias_root(tail: u32) -> Arc<RootSignature> {
    root(vec![
        constants(),
        Param::DescriptorTable(vec![
            slots(Class::Srv, 2, 3, 2, 0),
            slots(Class::Uav, 0, 0, 1, 2),
            slots(Class::Uav, 2, 4, tail, 3),
        ]),
        Param::DescriptorTable(vec![slots(Class::Sampler, 3, 4, 2, 1)]),
    ])
}

pub(super) fn direct_root() -> Arc<RootSignature> {
    with_heaps(vec![])
}

pub(super) fn depth_root() -> Arc<RootSignature> {
    with_heaps(vec![Param::DescriptorTable(vec![slots(
        Class::Sampler,
        4,
        5,
        2,
        0,
    )])])
}

fn with_heaps(params: Vec<Param>) -> Arc<RootSignature> {
    let mut desc = root(params).desc().clone();
    desc.flags |= flags::SAMPLER_HEAP_DIRECTLY_INDEXED;
    RootSignature::new_deferred(desc)
}

pub(super) fn edge_root(n: u32) -> Arc<RootSignature> {
    root(vec![Param::DescriptorTable(vec![
        slots(Class::Srv, 7, u32::MAX - 1, n, 1),
        slots(Class::Uav, 0, 0, 1, 3),
    ])])
}

fn bounds_root() -> Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![
            slots(Class::Uav, 0, 0, 1, 0),
            slots(Class::Srv, 7, u32::MAX - 1, u32::MAX, 1),
        ]),
        Param::DescriptorTable(vec![slots(Class::Srv, 4, 6, u32::MAX, 0)]),
    ])
}

fn translated(bytes: &[u8], rs: &RootSignature) -> Result<Translation> {
    translate(&CompileRequest::new(
        bytes,
        Some(rs),
        &CompileOptions::default(),
    ))
}

#[test]
fn capture_extents_use_the_full_root_range_or_the_original_selector() {
    for bytes in TABLES {
        // Space 2 starts at t7. Both handle encodings select t7 through
        // t13, irrespective of how many additional slots the root offers.
        for tail in [9, u32::MAX] {
            let limits = compute_descriptor_limits(bytes, &tables_root(tail)).unwrap();
            assert_eq!(limits.len(), 1);
            assert_eq!(limits[&(Class::Srv, 2, 7)], 13);
        }
        // A finite root starts at t5. Preserve its complete declared
        // suffix, including extra slots. It still constrains legal inputs.
        for tail in [6, 17] {
            let limits = compute_descriptor_limits(bytes, &tables_root(tail)).unwrap();
            assert_eq!(limits[&(Class::Srv, 2, 7)], 5 + tail - 1);
        }
    }
    assert!(compute_descriptor_limits(BOUNDS, &bounds_root()).is_err());
}

#[test]
fn both_handle_encodings_rebase_registers_and_keep_effects_separate() {
    for bytes in TABLES {
        for tail in [9, u32::MAX] {
            let rs = tables_root(tail);
            let opts = CompileOptions::default();
            let req = CompileRequest::new(bytes, Some(&rs), &opts);
            let production = crate::translate_native(&req).unwrap();
            let NativeBindings::Dxil(access) = production.bindings else {
                panic!()
            };
            assert_eq!(production.reflection.resources.len(), 1);
            assert!(!production.msl.contains("pf_resources"));
            for t in [
                translate_unoptimized(&req).unwrap(),
                translate(&req).unwrap(),
            ] {
                assert_eq!(t.access.len(), 5);
                for (class, space, reg, first, n, varying, dynamic) in [
                    (Class::Srv, 1, 7, 3, 4, true, true),
                    (Class::Srv, 2, 7, 14, 7, true, true),
                    (Class::Uav, 1, 3, 7, 3, true, true),
                    (Class::Cbv, 4, 5, 10, 2, false, true),
                    (Class::Srv, 1, 9, 5, 1, false, false),
                ] {
                    let r = t
                        .access
                        .iter()
                        .find(|r| r.class == class && r.space == space && r.register == reg)
                        .unwrap_or_else(|| {
                            panic!("missing {class:?}{reg} space {space}: {:?}", t.access)
                        });
                    assert_eq!(
                        r.binding,
                        Binding::Table {
                            offset: 8,
                            index: first
                        }
                    );
                    assert_eq!(r.flags, 3);
                    assert_eq!((r.nonuniform, r.index_value.is_some()), (varying, dynamic));
                    assert_eq!(r.count, Some(n));
                    assert_eq!(r.descriptor_range(21).unwrap(), first..first + n);
                    assert!(r.descriptor_range(first + n - 1).is_err());
                    assert_eq!(
                        (r.read, r.write),
                        (class != Class::Uav, class == Class::Uav)
                    );
                }
            }
            assert_eq!(access, translate(&req).unwrap().access);
        }
    }
}

#[test]
fn table_and_direct_samplers_keep_distinct_requirements() {
    use crate::runtime::DescriptorTableEntry as Slot;
    use ir::Op;

    let rs = depth_root();
    let t = translated(DEPTH_HEAP, &rs).unwrap();
    assert_eq!(t.access.len(), 5);
    for r in &t.access {
        let (start, comparison, gradient) = match (r.class, r.binding) {
            (Class::Uav, Binding::Heap { index: 0 }) => continue,
            (Class::Srv, Binding::Heap { index: 2 }) => (2, true, false),
            (Class::Sampler, Binding::Heap { index: 4 }) => (4, true, false),
            (Class::Sampler, Binding::Heap { index: 6 }) => (6, false, true),
            (Class::Sampler, Binding::Table { index: 0, .. }) => {
                assert_eq!((r.space, r.register), (4, 5));
                (0, true, false)
            }
            _ => panic!("unexpected selection {r:?}"),
        };
        assert!(r.nonuniform && r.read && !r.write);
        assert_eq!(r.descriptor_range(8).unwrap(), start..start + 2);
        assert!(!r.zero_bias);
        assert_eq!(
            (r.comparison, r.sampler_lod == SamplerLod::Gradient),
            (comparison, gradient)
        );
        if r.class == Class::Sampler {
            assert!(r.check_descriptor(&Slot::NULL).is_err());
            r.check_descriptor(&Slot::sampler(7, -0.)).unwrap();
            assert_eq!(r.check_descriptor(&Slot::sampler(7, 1.)).is_err(), gradient);
        }
    }

    // A declared comparison annotation must agree with metadata.
    let mut shader = imported(DEPTH_HEAP);
    shader
        .resources
        .iter_mut()
        .find(|r| r.class == Class::Sampler)
        .unwrap()
        .comparison_sampler = false;
    let e = verify::check(&shader, Some(&rs)).err().unwrap();
    assert!(e.to_string().contains("annotation"), "{e}");

    // The direct heap has no declaration. The ordinary gradient sampler
    // cannot stand in for the comparison handle.
    let mut shader = imported(DEPTH_HEAP);
    let ordinary = shader
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 63, .. }))
        .unwrap()
        .args[1];
    shader
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 65, .. }))
        .unwrap()
        .args[1] = ordinary;
    let e = verify::check(&shader, Some(&rs)).err().unwrap();
    assert!(e.to_string().contains("matching sampler type"), "{e}");
}

#[test]
fn interlocked_heap_slots_require_read_write_without_a_separate_load() {
    let t = translated(TICKETS, &direct_root()).unwrap();
    let r = t.access.iter().find(|r| r.atomic).unwrap();
    assert!(r.read && r.write && !r.texel_load && r.nonuniform);
    assert_eq!(r.descriptor_range(6).unwrap(), 2..6);
    assert!(r.descriptor_range(5).is_err());
    assert!(r.needs_texture_read_write(&t.access));
    assert!(t.msl.contains("texture2d<uint, access::read_write>"));
    assert!(t.msl.contains("atomic_fetch_add"));

    // An ordinary writer in the same stage cannot assume disjoint slots.
    let mut writer = r.clone();
    writer.read = false;
    writer.atomic = false;
    assert!(!writer.needs_texture_read_write(std::slice::from_ref(&writer)));
    assert!(writer.needs_texture_read_write(&[writer.clone(), r.clone()]));
}

#[test]
fn direct_heap_types_offsets_and_stage_arguments() {
    let rs = direct_root();
    let t = translated(DIRECT, &rs).unwrap();
    assert!(t.reflection.resources.is_empty());
    assert!(t.msl.contains("pf_resources [[buffer(0)]]"));
    assert!(t.msl.contains("pf_samplers [[buffer(1)]]"));
    assert_eq!(t.access.len(), 4);
    for (class, kind, first, count) in [
        (Class::Cbv, ResourceKind::ConstantBuffer { bytes: 4 }, 1, 1),
        (Class::Srv, ResourceKind::Texture2d { component: 9 }, 3, 3),
        (Class::Sampler, ResourceKind::Sampler, 2, 2),
        (Class::Uav, ResourceKind::Raw, 7, 2),
    ] {
        let r = t.access.iter().find(|r| r.class == class).unwrap();
        assert_eq!(r.kind, kind);
        assert_eq!(r.binding, Binding::Heap { index: first });
        assert_eq!((r.space, r.register), (u32::MAX, u32::MAX));
        assert_eq!(r.flags, 3);
        assert_eq!(r.descriptor_range(9).unwrap(), first..first + count);
        assert_eq!(r.nonuniform, class != Class::Cbv);
        assert_eq!(r.index_value.is_some(), r.nonuniform);
        assert_eq!(
            (r.read, r.write, r.sampled),
            (
                class != Class::Uav,
                class == Class::Uav,
                class == Class::Srv
            )
        );
        assert_eq!(
            r.check_descriptor(&crate::runtime::DescriptorTableEntry::NULL)
                .is_ok(),
            class != Class::Sampler
        );
    }
    let t = translated(PIXEL, &root(vec![])).unwrap();
    assert!(t.msl.contains("pf_resources [[buffer(0)]]"));
    assert!(!t.msl.contains("pf_samplers"));
    assert_eq!(t.access.len(), 1);
    assert!(t.access[0].nonuniform && t.access[0].texel_load);
    assert_eq!(t.access[0].descriptor_range(4).unwrap(), 0..4);
}

#[test]
fn overlapping_unknown_ranges_preserve_per_selection_effects_and_fence() {
    for tail in [3, u32::MAX] {
        let t = translated(ALIAS, &alias_root(tail)).unwrap();
        let views: Vec<_> = t
            .access
            .iter()
            .filter(|r| r.class == Class::Uav && r.space == 2)
            .collect();
        assert_eq!(views.len(), 2);
        assert_ne!(views[0].index_value, views[1].index_value);
        assert!(views.iter().any(|r| r.texel_load && r.read && !r.write));
        assert!(views.iter().any(|r| r.write && !r.read && !r.texel_load));
        for r in views {
            assert!(r.nonuniform && r.needs_texture_read_write(&t.access));
            assert_eq!(r.count, (tail != u32::MAX).then_some(tail));
            if tail == 3 {
                assert_eq!(r.descriptor_range(11).unwrap(), 3..6);
            } else {
                assert!(r.descriptor_range(11).unwrap_err().is_unsupported());
            }
        }
        assert!(t.msl.contains(".fence()"));
    }
}

#[test]
fn live_heap_size_is_not_an_index_bound() {
    let rs = bounds_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(BOUNDS, Some(&rs), &opts);
    for t in [
        translate_unoptimized(&req).unwrap(),
        translate(&req).unwrap(),
    ] {
        let high = t.access.iter().find(|r| r.space == 7).unwrap();
        assert_eq!((high.register, high.count), (u32::MAX - 1, Some(2)));
        assert_eq!(high.descriptor_range(3).unwrap(), 1..3);
        let data = |reg| {
            t.access
                .iter()
                .find(|r| r.space == 4 && r.register == reg)
                .unwrap()
        };
        let raw = data(6);
        let masked = data(6 + 0x35);
        assert!(raw.nonuniform && masked.nonuniform);
        assert_eq!(raw.count, None);
        assert!(raw.descriptor_range(u32::MAX).unwrap_err().is_unsupported());
        assert_eq!(masked.count, Some(0x01ff_ff81));
        assert!(masked
            .descriptor_range(1_000_000)
            .unwrap_err()
            .is_unsupported());
        let end = 0x35 + 0x01ff_ff81;
        assert_eq!(masked.descriptor_range(end).unwrap(), 0x35..end);
    }
}

#[test]
fn finite_range_can_end_at_the_unbounded_sentinel() {
    for n in [2, u32::MAX] {
        let t = translated(EDGE, &edge_root(n)).unwrap();
        let range = t
            .access
            .iter()
            .find(|r| r.space == 7 && r.nonuniform)
            .unwrap();
        assert_eq!((range.register, range.count), (u32::MAX - 1, Some(2)));
        assert_eq!(range.descriptor_range(9).unwrap(), 1..3);
        let last = t
            .access
            .iter()
            .find(|r| r.space == 7 && !r.nonuniform)
            .unwrap();
        assert_eq!((last.register, last.count), (u32::MAX, Some(1)));
        assert_eq!(last.descriptor_range(9).unwrap(), 2..3);
        let views = t
            .access
            .iter()
            .filter(|r| matches!(r.binding, Binding::Heap { .. }))
            .collect::<Vec<_>>();
        assert_eq!(views.len(), 2);
        for r in views {
            assert_eq!(r.descriptor_range(7).unwrap(), 5..7);
            assert!(r.needs_texture_read_write(&t.access));
        }
    }
    let e = translated(EDGE, &edge_root(1)).unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("covering table"),
        "{e}"
    );
    assert!(translated(EDGE, &edge_root(3))
        .unwrap_err()
        .to_string()
        .contains("overflow"));
}

#[test]
fn descriptor_promises_are_checked_without_strengthening_defaults() {
    for bits in [0, 1, 2, 3, 4, 5, 8, 0x10000, 0x10008, 6, 9, 0x10001, 0x20] {
        let mut desc = tables_root(9).desc().clone();
        let Param::DescriptorTable(ranges) = &mut desc.parameters[1].kind else {
            unreachable!()
        };
        ranges[0].flags = bits;
        let t = translated(TABLES[1], &RootSignature::new_deferred(desc));
        if matches!(bits, 6 | 9 | 0x10001 | 0x20) {
            assert!(matches!(t, Err(Error::Invalid(e)) if e.contains("descriptor flags")));
        } else {
            let t = t.unwrap();
            let r = t
                .access
                .iter()
                .find(|r| r.class == Class::Srv && r.space == 1)
                .unwrap();
            assert_eq!(r.flags, bits);
        }
    }
    assert!(arrays::descriptor_flags(2, Some(Class::Sampler)).is_err());
    assert!(arrays::descriptor_flags(1, None).is_err());
}

#[test]
fn root_requirements_volatility_and_diagnostics() {
    let t = translated(
        include_bytes!("../fixtures/implicit66.dxil"),
        &direct_root(),
    )
    .unwrap();
    assert!(t
        .msl
        .contains("PF_QUAD_GRADIENT masked=0 temporary=0 indexed=1"));
    assert!(t.msl.contains("quad_broadcast(key"));
    assert!(t.msl.contains("pf_resources") && t.msl.contains("pf_samplers"));
    assert!(t.access.iter().any(|a| a.nonuniform && a.sampled));
    for missing in [
        flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        flags::SAMPLER_HEAP_DIRECTLY_INDEXED,
    ] {
        let mut desc = direct_root().desc().clone();
        desc.flags &= !missing;
        let e = translated(DIRECT, &RootSignature::new_deferred(desc)).unwrap_err();
        assert!(
            !e.is_unsupported() && e.to_string().contains("global root flag"),
            "{e}"
        );
    }
    let coherent = translated(
        include_bytes!("../fixtures/coherent66.dxil"),
        &direct_root(),
    )
    .unwrap();
    assert!(coherent.access[0].globally_coherent);
    assert!(coherent.msl.contains("pf_coherent_store(p"));
    assert!(!coherent.msl.contains("threadgroup_barrier("));
    for mode in 0..4 {
        let mut desc = tables_root(9).desc().clone();
        let Param::DescriptorTable(r) = &mut desc.parameters[1].kind else {
            panic!()
        };
        match mode {
            0 => r[0].num_descriptors = 4,
            1 => r[0].num_descriptors = u32::MAX,
            2 => r[0].offset_in_descriptors_from_table_start = u32::MAX - 1,
            _ => {
                desc.version = RootSignatureVersion::V1_0;
                for d in r {
                    d.flags = 0;
                }
            }
        }
        let t = translated(TABLES[0], &RootSignature::new_deferred(desc));
        if mode == 3 {
            assert!(t.unwrap().access.iter().all(|r| r.flags == 3));
        } else {
            let e = t.unwrap_err();
            assert_eq!(e.is_unsupported(), mode == 0, "{e}");
            assert!(
                e.to_string()
                    .contains(["covering table", "APPEND", "overflow"][mode]),
                "{e}"
            );
        }
    }
}

#[test]
fn independent_container_metadata_must_agree() {
    for (input, tag, why) in [
        (DIRECT, dxbc::FOURCC_SFI0, "SFI0"),
        (TABLES[1], dxbc::FOURCC_PSV0, "PSV0 disagrees"),
    ] {
        let mut bytes = input.to_vec();
        let part = dxbc::Container::parse(&bytes).unwrap().part(tag).unwrap();
        let mut at = part.as_ptr() as usize - bytes.as_ptr() as usize;
        if tag == dxbc::FOURCC_PSV0 {
            at += u32::from_le_bytes(part[..4].try_into().unwrap()) as usize + 12 + 12;
            // first upper bound
        }
        bytes[at..at + 4].fill(0);
        let e = translated(&bytes, &direct_root()).unwrap_err();
        assert!(!e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[test]
fn verifier_checks_index_flags_origin_and_heap_class() {
    use ir::{Data, Op, Value, BOOL, UINT};
    for mode in 0..4 {
        let (input, rs, opcode) = if mode == 0 {
            (TABLES[0], tables_root(9), 57)
        } else {
            (DIRECT, direct_root(), 218)
        };
        let mut ir = imported(input);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: op,.. } if op == opcode))
            .unwrap();
        let extra = ir.values.len();
        let (slot, ty, data, why) = match mode {
            0 => (2, UINT, Data::Bits(1), "outside"),
            1 => (2, BOOL, Data::Undef, "constant i1"),
            2 => (1, BOOL, Data::Bits(1), "selected heap"),
            _ => (0, UINT, Data::Undef, "live undef"),
        };
        ir.values.push(Value { ty, data });
        i.args[slot] = extra;
        let Err(e) = verify::check(&ir, Some(&rs)) else {
            panic!("accepted {why}")
        };
        assert!(
            e.to_string().contains(why) && e.to_string().contains("block "),
            "{e}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode Metal tools and both SDKs"]
fn compile_descriptor_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    for target in [MetalTarget::macos(27, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (bytes, rs) in [
            (TABLES[0], tables_root(9)),
            (TABLES[1], tables_root(u32::MAX)),
            (DIRECT, direct_root()),
            (TICKETS, direct_root()),
            (DEPTH_HEAP, depth_root()),
            (BOUNDS, bounds_root()),
            (root_words::DXIL, root_words::signature(u32::MAX)),
            (PIXEL, direct_root()),
            (ALIAS, alias_root(u32::MAX)),
            (EDGE, edge_root(2)),
        ] {
            tools.compile(&translated(bytes, &rs).unwrap().msl).unwrap();
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode Metal tools and an isolated cache namespace"]
fn descriptor_requirements_survive_cache_only() {
    replay_cache(
        &[
            (TABLES[0], tables_root(9)),
            (ALIAS, alias_root(u32::MAX)),
            (DIRECT, direct_root()),
            (DEPTH_HEAP, depth_root()),
            (EDGE, edge_root(2)),
            (BOUNDS, bounds_root()),
            (root_words::DXIL, root_words::signature(u32::MAX)),
        ],
        |_| {},
    );
}

#[cfg(target_os = "macos")]
pub(super) fn replay_cache(
    cases: &[(&[u8], Arc<RootSignature>)],
    mut check: impl FnMut(&crate::CompiledShader),
) {
    use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline};
    let dir = std::env::temp_dir().join(format!(
        "native-indexed-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let cfg = CacheConfig {
        disk_dir: Some(dir.clone()),
        memory_limit_bytes: 1 << 20,
    };
    let opts = CompileOptions::default();
    let host =
        ShaderPipeline::with_policy(cfg.clone(), BackendKind::InProcess, CompilerPolicy::Native)
            .unwrap();
    let mut built = vec![];
    for (dxil, rs) in cases {
        let req = CompileRequest::new(dxil, Some(rs), &opts);
        let shader = host.compile(&req).unwrap();
        assert_eq!(
            shader.native_bindings,
            Some(crate::translate_native(&req).unwrap().bindings)
        );
        assert!(shader.metallib.starts_with(b"MTLB"));
        built.push(shader);
    }
    drop(host);
    let player =
        ShaderPipeline::with_policy(cfg, BackendKind::CacheOnly, CompilerPolicy::Native).unwrap();
    for ((dxil, rs), expected) in cases.iter().zip(built) {
        let loaded = player
            .compile(&CompileRequest::new(dxil, Some(rs), &opts))
            .unwrap();
        assert_eq!(loaded, expected);
        check(&loaded);
    }
    assert_eq!(player.stats().disk_hits, cases.len() as u64);
    assert_eq!(player.stats().compiles, 0);
    drop(player);
    std::fs::remove_dir_all(dir).unwrap();
}
