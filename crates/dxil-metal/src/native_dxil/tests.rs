use super::*;
use crate::{
    CompileOptions, DescriptorRange, DescriptorRangeType as Class, RootDescriptor,
    RootDescriptorKind, RootParameter, RootParameterKind as Param, RootSignature,
    RootSignatureDesc, RootSignatureVersion, StaticSampler,
};

mod atomics;
mod checked_cbv;
mod cbv_spans;
mod compat;
mod threaded_joins;
mod compute_root_rows;
mod convergence;
mod fused;
mod products;
mod guarded_floors;
mod observed_halves;
mod loop_values;
mod identities;
mod ratio_residuals;
mod reciprocal;
mod octahedral;
mod repeated_diamonds;
mod corpus;
mod gather;
mod defined;
mod inactive_srv;
mod indexed_draw;
mod indexed_raw;
mod indexed_texture;
mod mip_projection;
mod precision;
mod raster_order;
mod sample_join;
mod sample_priority;
mod sample_run;
mod private_tables;
mod shared_vectors;
mod shared_zero;
mod level_calls;
mod repeated_texels;
mod static_fields;
mod static_run;
mod terminal_tiles;
mod texture_updates;
mod structured_words;
mod sampler_lod;
mod selections;
mod texture1d;
mod uav;

const SAMPLERS: &[u8] = include_bytes!("../../tests/fixtures/static_samplers.cs.dxil");

#[cfg(all(feature = "metal", target_os = "macos"))]
mod gpu;
mod storage;
mod unsigned64;
mod wave_predicates;
mod waves;

fn range(class: Class, reg: u32, count: u32, offset: u32) -> DescriptorRange {
    DescriptorRange {
        range_type: class,
        num_descriptors: count,
        base_shader_register: reg,
        register_space: 0,
        flags: 0,
        offset_in_descriptors_from_table_start: offset,
    }
}

fn sampler_root(static_order: bool) -> std::sync::Arc<RootSignature> {
    let mut params = vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ];
    let mut samplers = vec![];
    if static_order {
        for shader_register in [1, 0] {
            samplers.push(StaticSampler {
                shader_register,
                filter: 0,
                address_u: if shader_register == 0 { 2 } else { 3 },
                ..Default::default()
            });
        }
    } else {
        params.push(Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]));
    }
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: params
            .into_iter()
            .map(|kind| RootParameter {
                kind,
                visibility: 0,
            })
            .collect(),
        static_samplers: samplers,
    })
}

#[test]
fn original_dxil_implicit_entry_and_sampler_abi() {
    for statics in [false, true] {
        let rs = sampler_root(statics);
        let opts = CompileOptions::default();
        let req = CompileRequest::new(SAMPLERS, Some(&rs), &opts);
        let t = translate(&req).unwrap();
        assert_eq!(
            t,
            translate(&req.entry_point("main").stage(ShaderStage::Compute)).unwrap()
        );
        assert_eq!(
            t.reflection.info,
            StageInfo::Compute {
                threadgroup_size: [16, 1, 1]
            }
        );
        assert_eq!(t.reflection.stage, ShaderStage::Compute);
        assert!(t.reflection.json.is_empty());
        assert_eq!(t.reflection.resources.len(), 3);
        assert_eq!(t.access.len(), 4);
        assert!(t.access[0].read && t.access[1].write);
        assert_eq!(
            t.access[2].binding,
            if statics {
                Binding::StaticSampler {
                    offset: 16,
                    index: 1,
                }
            } else {
                Binding::Table {
                    offset: 16,
                    index: 0,
                }
            }
        );
        assert!(t.msl.contains(".sample(") && t.msl.contains("[[buffer(2)]]"));
    }
}

#[test]
fn only_capability_declines_can_fall_back() {
    let rs = sampler_root(false);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SAMPLERS, Some(&rs), &opts);
    assert!(!translate(&req.entry_point("absent"))
        .unwrap_err()
        .is_unsupported());
    assert!(!translate(&req.stage(ShaderStage::Vertex))
        .unwrap_err()
        .is_unsupported());
    assert!(
        !translate(&CompileRequest::new(&SAMPLERS[..80], None, &opts))
            .unwrap_err()
            .is_unsupported()
    );
    assert!(translate(&CompileRequest::new(SAMPLERS, None, &opts))
        .unwrap_err()
        .is_unsupported());
}

const CONTROL: &[u8] = include_bytes!("fixtures/control.dxil");

fn root(params: Vec<Param>) -> std::sync::Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: crate::root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        parameters: params
            .into_iter()
            .map(|kind| RootParameter {
                kind,
                visibility: 0,
            })
            .collect(),
        static_samplers: vec![],
    })
}

fn control_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::Constants {
            shader_register: 2,
            register_space: 3,
            num_32bit_values: 3,
        },
        Param::DescriptorTable(vec![
            DescriptorRange {
                register_space: 1,
                ..range(Class::Srv, 3, 2, 2)
            },
            DescriptorRange {
                register_space: 2,
                ..range(Class::Uav, 7, 1, u32::MAX)
            },
        ]),
    ])
}

fn imported(bytes: &[u8]) -> ir::Shader {
    let c = dxbc::Container::parse(bytes).unwrap();
    let b = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(b).unwrap(), &c, c.program().unwrap()).unwrap()
}

#[test]
fn loop_phis_spaces_root_padding_and_append_offsets() {
    let rs = control_root();
    let opts = CompileOptions {
        metal_function_name: Some("rotated".into()),
        ..Default::default()
    };
    let t = translate(&CompileRequest::new(CONTROL, Some(&rs), &opts)).unwrap();
    assert_eq!(t.source_entry, "Rotate");
    assert_eq!(t.reflection.function_name, "rotated");
    assert_eq!(
        t.reflection.info,
        StageInfo::Compute {
            threadgroup_size: [4, 2, 1]
        }
    );
    assert_eq!(
        t.access[0].binding,
        Binding::Table {
            offset: 16,
            index: 3
        }
    );
    assert_eq!(
        t.access[1].binding,
        Binding::Table {
            offset: 16,
            index: 4
        }
    );
    assert_eq!(
        t.access[2].binding,
        Binding::Constants {
            offset: 0,
            words: 3
        }
    );
    assert!(t.msl.contains("while (true)") && t.msl.contains("const auto next"));
    assert!(!t.msl.contains("block_id"));
}

#[test]
fn verifier_rejects_wrong_edges_dominance_and_annotation() {
    use ir::{Data, Op};
    let rs = control_root();
    let error = |ir: &ir::Shader| match verify::check(ir, Some(&rs)) {
        Err(Error::Invalid(e)) => e,
        _ => panic!("expected invalid IR"),
    };
    let mut shader = imported(CONTROL);
    let phi = shader
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Phi(_)))
        .unwrap();
    let Op::Phi(ref mut edges) = phi.op else {
        unreachable!()
    };
    edges[0] = usize::MAX;
    assert!(error(&shader).contains("incoming edges"));
    let mut shader = imported(CONTROL);
    let op = shader.blocks[0]
        .code
        .iter_mut()
        .find(|i| matches!(i.op, Op::Binary { .. }))
        .unwrap();
    op.args[0] = op.result.unwrap();
    assert!(error(&shader).contains("does not dominate"));
    let mut shader = imported(CONTROL);
    let ann = shader
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 216, .. }))
        .unwrap();
    shader.values[ann.args[1]].data = Data::Zero;
    assert!(error(&shader).contains("annotation"));
}

#[test]
fn malformed_bitstreams_are_errors() {
    let c = dxbc::Container::parse(CONTROL).unwrap();
    let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    for n in 0..bits.len() {
        assert!(stream::module(&bits[..n]).is_err(), "prefix {n}");
    }
    let mut bad = bits.to_vec();
    bad[8..12].fill(255);
    assert!(stream::module(&bad).is_err());
}

const TERMINAL_TILE: &[u8] = include_bytes!("fixtures/terminal_tile.dxil");
const TERMINAL_STORE: &[u8] = include_bytes!("fixtures/terminal_store.dxil");
const TEXELS: &[u8] = include_bytes!("fixtures/texels.dxil");

fn texel_root() -> std::sync::Arc<RootSignature> {
    root(vec![Param::DescriptorTable(vec![
        range(Class::Srv, 0, 1, 0),
        range(Class::Uav, 0, 2, 1),
    ])])
}

#[test]
fn only_the_last_store_can_drop_its_same_thread_fence() {
    let rs = texel_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TERMINAL_STORE, Some(&rs), &opts);
    let base = translate_unoptimized(&req).unwrap();
    assert_eq!(base.msl.matches(".fence()").count(), 2);
    let only = translate_with_passes(
        &req,
        Passes {
            terminal_texture_writes: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert_eq!(only.optimizations.len(), 1);
    assert_eq!(only.optimizations[0].pass, "terminal_texture_writes");
    for t in [only, translate(&req).unwrap()] {
        assert_eq!(t.access, base.access);
        assert_eq!(t.reflection, base.reflection);
        assert_eq!(t.msl.matches(".fence()").count(), 1);
        assert!(t.msl.find(".fence()").unwrap() < t.msl.rfind("t.tex.write(").unwrap());
    }
}

#[test]
fn texture_access_and_descriptor_contract() {
    use crate::runtime::DescriptorTableEntry as Slot;
    let rs = texel_root();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(TEXELS, Some(&rs), &opts)).unwrap();
    let [src, dst, echo] = t.access.as_slice() else {
        panic!("three bindings")
    };
    assert!(src.texel_load && !src.write && !src.sampled);
    assert!(dst.texel_load && dst.read && dst.write && !dst.sampled);
    assert!(echo.read && echo.write);
    assert!(t.msl.contains("access::read_write") && t.msl.contains(".fence()"));
    src.check_descriptor(&Slot::NULL).unwrap();
    src.check_descriptor(&Slot::texture(12, 0., 0)).unwrap();
    assert!(src
        .check_descriptor(&Slot::texture(12, 0.25, 0))
        .unwrap_err()
        .is_unsupported());
    assert!(src.check_descriptor(&Slot::buffer(12, 256)).is_err());
    assert!(echo.check_descriptor(&Slot::buffer(12, 1 << 63)).is_err());
    assert!(echo.check_descriptor(&Slot::buffer(13, 256)).is_err());
    let rs = sampler_root(true);
    let t = translate(&CompileRequest::new(SAMPLERS, Some(&rs), &opts)).unwrap();
    let smp = &t.access[2];
    assert!(smp.check_descriptor(&Slot::NULL).is_err());
    smp.check_descriptor(&Slot::sampler(17, -0.5)).unwrap();
    assert!(t.access[1].check_descriptor(&Slot::NULL).is_err());
}

#[test]
fn inspect_and_compare_baseline() {
    let rs = control_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CONTROL, Some(&rs), &opts);
    let base = translate_unoptimized(&req).unwrap();
    assert!(base.optimizations.is_empty());
    let report = inspect(&req, Passes::default()).unwrap();
    assert!(report.input_ir.contains("Phi(") && report.output_ir.contains("Phi("));
    let t = report.translation;
    assert_eq!(t, translate(&req).unwrap());
    assert_eq!(t.reflection, base.reflection);
    assert_eq!(t.access, base.access);
    assert!(t.optimizations.iter().any(|c| c.pass == "narrow_reads"));
    assert!(t.msl.matches("pf_load(").count() < base.msl.matches("pf_load(").count());
    let only = translate_with_passes(
        &req,
        Passes {
            narrow_reads: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert!(only.optimizations.iter().all(|c| c.pass == "narrow_reads"));
    // The structured SRV has two live words. Each inlined load must
    // replace exactly one guarded helper call with its own bounds check.
    let inlined = if Passes::default().structured_words {
        2
    } else {
        0
    };
    assert_eq!(t.msl.matches(" < (uint(size) >> 2)").count(), inlined);
    assert_eq!(
        only.msl.matches("pf_load(").count(),
        t.msl.matches("pf_load(").count() + inlined
    );
}

const LAYERS: &[u8] = include_bytes!("fixtures/layers.dxil");
const CUBES: &[u8] = include_bytes!("fixtures/cubes.dxil");

fn image_root(outputs: u32) -> std::sync::Arc<RootSignature> {
    image_root_with_samplers(outputs, 1)
}

fn image_root_with_samplers(outputs: u32, samplers: u32) -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![
            range(Class::Srv, 0, 2, 0),
            range(Class::Uav, 0, outputs, 2),
        ]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, samplers, 0)]),
    ])
}

#[test]
fn layer_axes_and_gather_channels() {
    let opts = CompileOptions::default();
    let layers = image_root(3);
    let t = translate(&CompileRequest::new(LAYERS, Some(&layers), &opts)).unwrap();
    assert_eq!(
        t.access[0].kind,
        ResourceKind::Texture2dArray { component: 9 }
    );
    assert_eq!(t.access[1].kind, ResourceKind::Texture3d { component: 9 });
    assert!(t.access[0].sampled && t.access[0].texel_load);
    assert!(t.msl.contains("component::y") && t.msl.contains("get_depth(mip)"));
    let cubes = image_root(1);
    let t = translate(&CompileRequest::new(CUBES, Some(&cubes), &opts)).unwrap();
    assert_eq!(t.access[0].kind, ResourceKind::TextureCube { component: 9 });
    assert_eq!(
        t.access[1].kind,
        ResourceKind::TextureCubeArray { component: 9 }
    );
    assert!(t.msl.contains("component::z") && t.msl.contains("component::w"));
}

const NUMERIC: &[u8] = include_bytes!("fixtures/numeric.dxil");

fn numeric_root(addresses: bool) -> std::sync::Arc<RootSignature> {
    if addresses {
        root(
            [
                RootDescriptorKind::Cbv,
                RootDescriptorKind::Srv,
                RootDescriptorKind::Uav,
            ]
            .into_iter()
            .map(|kind| {
                Param::Descriptor(
                    kind,
                    RootDescriptor {
                        shader_register: 0,
                        register_space: 0,
                        flags: 0,
                    },
                )
            })
            .collect(),
        )
    } else {
        root(vec![Param::DescriptorTable(vec![
            range(Class::Cbv, 0, 1, 0),
            range(Class::Srv, 0, 1, 1),
            range(Class::Uav, 0, 1, 2),
        ])])
    }
}

const FRACTIONS: &[u8] = include_bytes!("fixtures/fractions.dxil");

#[test]
fn predicated_scalars_guard_operands_and_leave_bindings_unchanged() {
    let opts = CompileOptions::default();
    assert!(!Passes::NONE.predicated_scalars);
    assert!(!Passes::NONE.compact_ftou);
    assert!(!Passes::NONE.bounded_fraction);
    assert_eq!(
        Passes::default().bounded_fraction,
        cfg!(feature = "experimental-bounded-fraction")
    );
    assert_eq!(
        Passes::default().compact_ftou,
        cfg!(feature = "experimental-compact-ftou")
    );
    assert_eq!(
        Passes::default().predicated_scalars,
        cfg!(feature = "experimental-predicated-scalars")
    );
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(FRACTIONS, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let build = |predicated_scalars, compact_ftou, bounded_fraction| {
                translate_with_passes(
                    &req,
                    Passes {
                        predicated_scalars,
                        compact_ftou,
                        bounded_fraction,
                        ..base
                    },
                )
                .unwrap()
            };
            let control = build(false, false, false);
            assert_eq!(control, build(false, true, false));
            assert_eq!(control, build(false, true, true));
            assert_eq!(control, build(false, false, true));
            let mut trial = build(true, false, false);
            let mut capped = build(true, true, false);
            for (compact, reference) in [(false, &trial), (true, &capped)] {
                let mut bounded = build(true, compact, true);
                let start = reference.msl.find("\ninline float pf_fract(").unwrap();
                let end = start + reference.msl[start..].find("\n}\n").unwrap() + 3;
                let mut expected = reference.msl.clone();
                expected.replace_range(start..end, include_str!("bounded_fraction.metal"));
                assert_eq!(bounded.msl, expected);
                assert_eq!(bounded.msl.matches("inline float pf_fract(").count(), 1);
                let changed = bounded
                    .optimizations
                    .iter_mut()
                    .enumerate()
                    .filter(|(_, o)| o.pass == "bounded_fraction")
                    .collect::<Vec<_>>();
                assert_eq!(changed.len(), 1);
                for (index, o) in changed {
                    let old = &reference.optimizations[index];
                    assert_eq!(old.pass, "predicated_scalars");
                    assert_eq!(
                        (o.block, o.instruction, o.value),
                        (old.block, old.instruction, old.value)
                    );
                    o.clone_from(old);
                }
                bounded.msl.clone_from(&reference.msl);
                assert_eq!(&bounded, reference);
            }
            assert!(control.msl.contains("? fract("));
            assert!(!control.msl.contains("pf_fract("));
            assert_eq!(trial.msl.matches("= pf_fract(").count(), 1);
            assert!(trial.msl.contains("fract(select(0.0f, x, finite))"));
            assert!(trial.msl.contains("select(0.0f, x, (x > 0.0f) & !high)"));
            assert!(trial.msl.contains("select(x, 0.0f, isnan(x) | high | low)"));
            assert!(!trial.msl.contains("? fract("));
            assert_eq!(
                trial
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "predicated_scalars")
                    .count(),
                3
            );
            assert!(capped.msl.contains(include_str!("compact_ftou.metal")));
            assert!(!capped.msl.contains("select(0.0f, x, (x > 0.0f) & !high)"));
            assert_eq!(capped.msl.matches("inline uint pf_ftou(").count(), 1);
            // The entire source outside the unsigned helper stays identical.
            let old = trial.msl.find("// Both operands of select").unwrap();
            let end = trial.msl.find("inline uint pf_ftoi(").unwrap();
            let mut expected = trial.msl.clone();
            expected.replace_range(old..end, include_str!("compact_ftou.metal"));
            assert_eq!(capped.msl, expected);
            assert_eq!(
                capped
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "compact_ftou")
                    .count(),
                1
            );
            assert_eq!(capped.optimizations.len(), trial.optimizations.len());
            for (a, b) in capped.optimizations.iter_mut().zip(&trial.optimizations) {
                if a.pass == "compact_ftou" {
                    assert_eq!(b.pass, "predicated_scalars");
                    assert_eq!(
                        (a.block, a.instruction, a.value),
                        (b.block, b.instruction, b.value)
                    );
                    a.clone_from(b);
                }
            }
            capped.msl.clone_from(&trial.msl);
            assert_eq!(capped, trial);
            trial
                .optimizations
                .retain(|o| o.pass != "predicated_scalars");
            trial.msl.clone_from(&control.msl);
            assert_eq!(trial, control);
        }
        let mut ir = imported(FRACTIONS);
        ir.disable_optimizations = true;
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        let mut changes = vec![];
        plan_emission(
            &mut ir,
            &mut plan,
            crate::ShaderStage::Compute,
            true,
            Passes {
                predicated_scalars: true,
                compact_ftou: true,
                bounded_fraction: true,
                ..Passes::NONE
            },
            &mut changes,
        );
        assert!(plan.predicated_scalars.is_none());
        assert!(changes.is_empty());
    }
}

#[test]
fn half_widen_changes_only_the_selected_compute_helper() {
    let opts = CompileOptions::default();
    assert!(!Passes::NONE.half_widen && !Passes::NONE.half_carry);
    assert_eq!(
        Passes::default().half_carry,
        cfg!(feature = "experimental-half-carry")
    );
    assert_eq!(
        Passes::default().half_widen,
        cfg!(feature = "experimental-half-widen")
    );
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(NUMERIC, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let convert = |half_widen, half_carry| {
                translate_with_passes(
                    &req,
                    Passes {
                        half_widen,
                        half_carry,
                        ..base
                    },
                )
                .unwrap()
            };
            let control = convert(false, false);
            assert_eq!(control, convert(false, true));
            let mut trial = convert(true, false);
            let mut carry = convert(true, true);
            let uses = trial
                .optimizations
                .iter()
                .filter(|o| o.pass == "half_widen");
            let sites = uses.map(|o| o.value.unwrap()).collect::<Vec<_>>();
            assert_eq!(sites.len(), 2);
            assert_ne!(sites[0], sites[1]);
            let split = |text: &str| {
                let start = text.find("inline float pf_unpack_half(").unwrap();
                let end = text.find("inline uint pf_first_hi(").unwrap();
                assert_eq!(text.matches("inline float pf_unpack_half(").count(), 1);
                (start, end)
            };
            let (a, b) = split(&control.msl);
            let (c, d) = split(&trial.msl);
            assert_eq!(&control.msl[..a], &trial.msl[..c]);
            assert_eq!(&control.msl[b..], &trial.msl[d..]);
            assert!(control.msl[a..b].contains("clz(m)"));
            assert!(!trial.msl[c..d].contains("clz(m)"));
            assert!(trial.msl[c..d].contains("float(as_type<half>(ushort(h)))"));
            let (e, f) = split(&carry.msl);
            assert_eq!(&control.msl[..a], &carry.msl[..e]);
            assert_eq!(&control.msl[b..], &carry.msl[f..]);
            assert!(carry.msl[e..f].contains("ushort(h ^ (carry >> 1))"));
            assert!(carry.msl[e..f].contains("as_type<uint>(finite_value) | (carry << 15)"));
            assert!(!carry.msl[e..f].contains('?'));
            let selected = carry
                .optimizations
                .iter()
                .filter(|o| o.pass == "half_carry")
                .map(|o| o.value.unwrap())
                .collect::<Vec<_>>();
            assert_eq!(selected, sites);
            carry.optimizations.retain(|o| o.pass != "half_carry");
            carry.msl.clone_from(&control.msl);
            assert_eq!(carry, control);
            trial.optimizations.retain(|o| o.pass != "half_widen");
            trial.msl = control.msl.clone();
            assert_eq!(trial, control);
        }
        let mut ir = imported(NUMERIC);
        ir.disable_optimizations = true;
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        let passes = Passes {
            half_widen: true,
            half_carry: true,
            ..Passes::NONE
        };
        assert!(optimize::run(&mut ir, Some(&rs), &mut plan, passes)
            .unwrap()
            .is_empty());
        assert_eq!(plan.half_widen, math::HalfWiden::Integer);
    }
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let req = CompileRequest::new(fused::FAST, Some(&rs), &opts);
    let passes = Passes {
        half_widen: true,
        half_carry: true,
        ..Passes::NONE
    };
    assert_eq!(
        translate_with_passes(&req, passes).unwrap(),
        translate_unoptimized(&req).unwrap()
    );
}

fn compile_scalar_for_apple_targets(msl: &str) {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        assert!(tools.compile(msl).unwrap().starts_with(b"MTLB"));
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_bounded_fraction_for_apple_targets() {
    let opts = CompileOptions::default();
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(FRACTIONS, Some(&rs), &opts);
        let t = translate_with_passes(
            &req,
            Passes {
                predicated_scalars: true,
                bounded_fraction: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert!(t.msl.contains(include_str!("bounded_fraction.metal")));
        compile_scalar_for_apple_targets(&t.msl);
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_half_carry_for_apple_targets() {
    let opts = CompileOptions::default();
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(NUMERIC, Some(&rs), &opts);
        let t = translate_with_passes(
            &req,
            Passes {
                half_widen: true,
                half_carry: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert!(t.msl.contains("float(as_type<half>(safe_bits))"));
        compile_scalar_for_apple_targets(&t.msl);
    }
}

#[test]
fn half_carry_preserves_every_low_word_and_ignores_the_high_word() {
    // Model finite conversion with exact powers of two. Construct
    // exponent-31 bits directly so no floating operation can quiet them.
    let finite = |h: u32| {
        let e = (h >> 10) & 31;
        let m = (h & 1023) as f32;
        assert!(e < 31);
        let x = if e == 0 {
            m * 2f32.powi(-24)
        } else {
            (1024.0 + m) * 2f32.powi(e as i32 - 25)
        };
        x.to_bits() | ((h & 0x8000) << 16)
    };
    for h in 0..=65535u32 {
        let expected = if h & 0x7c00 == 0x7c00 {
            ((h & 0x8000) << 16) | 0x7f80_0000 | ((h & 1023) << 13)
        } else {
            finite(h)
        };
        for upper in [0u32, 0xa5a5, 0x7fff, 0xffff] {
            let input = h | (upper << 16);
            let carry = ((input & 0x7c00) + 0x0400) & 0x8000;
            let safe = (input ^ (carry >> 1)) & 0xffff;
            assert_eq!(finite(safe) | (carry << 15), expected, "{input:#010x}");
        }
    }
}

#[test]
fn numeric_control_and_address_only_load_width() {
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let opts = CompileOptions::default();
        let req = CompileRequest::new(NUMERIC, Some(&rs), &opts);
        let t = translate(&req).unwrap();
        assert!(t.msl.contains("switch (") && t.msl.contains("pf_unpack_half(v"));
        if addresses {
            let base = translate_unoptimized(&req).unwrap();
            // The CBV and raw SRV each read words 0 and 1. A shared
            // constant base may replace only the two scalar CBV reads.
            for (src, direct) in [
                (&base.msl, false),
                (&t.msl, Passes::default().compute_root_rows),
            ] {
                let rows = usize::from(direct);
                assert_eq!(src.matches("pf_load(").count(), 5 - 2 * rows);
                assert_eq!(src.matches(">(words[").count(), 2 * rows);
                for lane in 0..4 {
                    let checked = format!("pf_load(p, size, base + {}ul)", 4 * lane);
                    let word = format!("as_type<uint>(words[{lane}])");
                    let live = usize::from(lane < 2);
                    assert_eq!(src.matches(&checked).count(), live * (2 - rows));
                    assert_eq!(src.matches(&word).count(), live * rows);
                }
            }
        }
    }
}

const GUARD: &[u8] = include_bytes!("fixtures/guard.dxil");
fn guard_root() -> std::sync::Arc<RootSignature> {
    root(vec![Param::DescriptorTable(vec![
        range(Class::Srv, 0, 1, 0),
        range(Class::Uav, 0, 1, 1),
    ])])
}

const SELF_COMPARE: &[u8] = include_bytes!("fixtures/self_compare.dxil");

#[test]
fn standalone_integer_self_comparisons_follow_operand_identity() {
    assert!(crate::dxbc::verify_checksum(SELF_COMPARE));
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SELF_COMPARE, Some(&rs), &opts);
    let baseline = translate_unoptimized(&req).unwrap();
    let optimized = translate(&req).unwrap();
    // The two XORs have distinct IDs until the optimizer merges them.
    let folded = |msl: &str| {
        msl.lines()
            .filter_map(|line| match line.trim().split_once(" = ")? {
                (v, "true;") if v.starts_with('v') => Some(true),
                (v, "false;") if v.starts_with('v') => Some(false),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(folded(&baseline.msl).is_empty());
    // eq ne ugt uge ult ule sgt sge slt sle, followed by a distinct integer
    // comparison and two floating comparisons which must all remain dynamic.
    assert_eq!(
        folded(&optimized.msl),
        [true, false, false, true, false, true, false, true, false, true]
    );
}

#[test]
fn only_omit_a_proven_unobserved_phi_input() {
    use ir::{Exit, Op};
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(GUARD, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert!(t.msl.contains("unobserved on this edge"));
    }
    let mut ir = imported(GUARD);
    // Flipping the later test makes the incoming undef observable.
    let b = ir
        .blocks
        .iter_mut()
        .find(|b| b.code.iter().any(|i| matches!(i.op, Op::Phi(_))))
        .unwrap();
    let Exit::Branch { yes, no, .. } = &mut b.exit else {
        panic!("guard branch")
    };
    std::mem::swap(yes, no);
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Unsupported(e)) if e.contains("possibly live undef"))
    );
    let mut ir = imported(GUARD);
    // A comparison against a different SSA operand cannot discharge a guard.
    let lane = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 93, .. }))
        .unwrap()
        .result
        .unwrap();
    let cmp = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Compare { predicate: 33, .. }))
        .unwrap();
    cmp.args[0] = lane;
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Unsupported(e)) if e.contains("possibly live undef"))
    );
}

const PATHS: &[u8] = include_bytes!("fixtures/paths.dxil");

#[test]
fn nested_transfers_keep_the_convergence_gate() {
    let rs = guard_root();
    let ir = imported(PATHS);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let mut text = String::new();
    assert_eq!(
        emit::body(&mut text, &ir, &plan, "return output;").unwrap(),
        emit::ControlFlow::BlockSelector
    );
    assert!(text.matches("while (block_id ==").count() >= 2);
    assert!(text.contains("return output;"));
    let rs = numeric_root(false);
    let ir = imported(NUMERIC);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let mut text = String::new();
    assert_eq!(
        emit::body(&mut text, &ir, &plan, "return;").unwrap(),
        emit::ControlFlow::Structured
    );
    assert!(text.contains("switch (") && !text.contains("block_id"));
}

#[test]
fn malformed_requests_cannot_be_hidden_by_stage_or_option_declines() {
    let opts = CompileOptions::default();
    let rs = control_root();
    let err = |bytes: &[u8]| {
        translate(&CompileRequest::new(bytes, Some(&rs), &opts).stage(ShaderStage::Compute))
            .unwrap_err()
    };
    let mut bad = CONTROL.to_vec();
    let part = *dxbc::Container::parse(CONTROL)
        .unwrap()
        .parts
        .iter()
        .find(|p| p.fourcc == dxbc::FOURCC_DXIL)
        .unwrap();
    let off = part.data.as_ptr() as usize - CONTROL.as_ptr() as usize;
    bad[off + 2..off + 4].copy_from_slice(&1u16.to_le_bytes());
    assert!(matches!(err(&bad),Error::Invalid(s) if s.contains("expected Compute")));
    let mut bad = CONTROL.to_vec();
    bad.copy_within(32..36, 36);
    assert!(matches!(err(&bad),Error::Invalid(s) if s.contains("overlapping")));
    let mut desc = rs.desc().clone();
    let Param::Constants {
        num_32bit_values, ..
    } = &mut desc.parameters[0].kind
    else {
        unreachable!()
    };
    *num_32bit_values = 2;
    let short = RootSignature::new_deferred(desc);
    assert!(
        matches!(translate(&CompileRequest::new(CONTROL,Some(&short),&opts)),
        Err(Error::Invalid(s)) if s.contains("inline CBV needs 3 words"))
    );
    let opts = CompileOptions {
        metal_function_name: Some("bad\") {".into()),
        ..Default::default()
    };
    assert!(translate(&CompileRequest::new(CONTROL, Some(&rs), &opts))
        .unwrap_err()
        .is_unsupported());
}

#[test]
fn invalid_arity_and_result_type_are_diagnostics() {
    let rs = control_root();
    let mut ir = imported(CONTROL);
    let i = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, ir::Op::Extract(_)))
        .unwrap();
    i.args.clear();
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Invalid(s)) if s.contains("operand count"))
    );
    let mut ir = imported(CONTROL);
    let i = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, ir::Op::Extract(_)))
        .unwrap();
    ir.values[i.result.unwrap()].ty = ir::FLOAT;
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Invalid(s)) if s.contains("extraction result type"))
    );
}

const COMPARE: &[u8] = include_bytes!("fixtures/compare.dxil");
const GRADIENTS: &[u8] = include_bytes!("fixtures/gradients.dxil");

#[test]
fn explicit_sampling_contracts() {
    use crate::runtime::DescriptorTableEntry as Slot;
    let opts = CompileOptions::default();
    let rs = image_root_with_samplers(1, 2);
    let t = translate(&CompileRequest::new(COMPARE, Some(&rs), &opts)).unwrap();
    for r in &t.access {
        assert_eq!(
            r.comparison,
            r.class == Class::Srv || (r.class == Class::Sampler && r.register == 0)
        );
        assert!(!r.zero_bias);
        if r.class == Class::Sampler && r.register == 1 {
            assert_eq!(r.sampler_lod, SamplerLod::Gradient);
        }
    }
    assert!(t.msl.contains("depth2d_array<float") && t.msl.contains(".sample_compare("));
    let t = translate(&CompileRequest::new(GRADIENTS, Some(&rs), &opts)).unwrap();
    assert!(t.msl.contains("gradient2d("));
    for r in &t.access {
        assert!(!r.comparison);
        assert!(!r.zero_bias);
        if r.class == Class::Sampler {
            assert_eq!(r.sampler_lod, SamplerLod::Gradient);
            r.check_descriptor(&Slot::sampler(1, -0.0)).unwrap();
            assert!(r
                .check_descriptor(&Slot::sampler(1, -0.25))
                .unwrap_err()
                .is_unsupported());
        }
    }
    let mut desc = rs.desc().clone();
    desc.parameters.pop();
    desc.static_samplers.push(StaticSampler {
        filter: 0,
        mip_lod_bias: 1.,
        ..Default::default()
    });
    desc.static_samplers.push(StaticSampler {
        shader_register: 1,
        filter: 0,
        mip_lod_bias: 0.,
        ..Default::default()
    });
    let static_rs = RootSignature::new_deferred(desc.clone());
    translate(&CompileRequest::new(GRADIENTS, Some(&static_rs), &opts)).unwrap();
    assert!(
        matches!(translate(&CompileRequest::new(COMPARE, Some(&static_rs), &opts)), Err(Error::Invalid(s)) if s.contains("comparison filter"))
    );
    desc.static_samplers[0].filter = 0x94;
    desc.static_samplers[0].comparison_func = 4;
    let static_rs = RootSignature::new_deferred(desc);
    translate(&CompileRequest::new(COMPARE, Some(&static_rs), &opts)).unwrap();

    let mut ir = imported(GRADIENTS);
    let grad = ir.blocks[0]
        .code
        .iter_mut()
        .find(|i| matches!(i.op, ir::Op::Dx { opcode: 63, .. }))
        .unwrap();
    grad.args[15] = grad.args[9];
    let clamped = verify::check(&ir, Some(&rs)).unwrap();
    let sampler = clamped
        .access
        .iter()
        .find(|r| r.instruction_clamp == Some(true))
        .unwrap();
    assert!(!sampler.zero_bias && sampler.sampler_lod == SamplerLod::Gradient);
    assert!(sampler.check_descriptor(&Slot::sampler(7, 0.)).is_err());
    let slot = Slot::sampler(7, 0.);
    assert!(sampler.check_shared_sampler(&slot, None).is_err());
    assert!(sampler
        .check_shared_sampler(&slot, sampler::limits(0x15, 1, 0., 3.))
        .is_err());
    sampler
        .check_shared_sampler(&slot, sampler::limits(0x15, 1, 0., f32::MAX))
        .unwrap();
    assert!(emit::source(&ir, &clamped, "clamped")
        .unwrap()
        .contains("pf_empty"));
    let mut ir = imported(COMPARE);
    ir.resources
        .iter_mut()
        .find(|r| r.comparison_sampler)
        .unwrap()
        .comparison_sampler = false;
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Invalid(s)) if s.contains("annotation"))
    );
    let mut ir = imported(COMPARE);
    let code = &mut ir.blocks[0].code;
    let sample = code
        .iter()
        .find(|i| matches!(i.op, ir::Op::Dx { opcode: 62, .. }))
        .unwrap()
        .result
        .unwrap();
    let extract = code
        .iter_mut()
        .find(|i| matches!(i.op, ir::Op::Extract(0)) && i.args == [sample])
        .unwrap();
    extract.op = ir::Op::Extract(1);
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Unsupported(s)) if s.contains("red component"))
    );
}
