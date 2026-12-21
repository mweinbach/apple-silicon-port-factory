//! The same queries drive cold PSO creation, cached playback and the public
//! access helpers. No Metal library or converter is needed for these tests.

use super::super::{compute::compute_threadgroup, dxil_hk::build_handle_kind_profile};
use super::*;
use crate::metal::resource::{HK_CBV_BUF, HK_RAW_BUF, HK_TEX2D_FLT, HK_TEX2D_INT};
use dxil_metal::{
    dxbc::build_container, RootSignatureDesc, ShaderProducer, ShaderReflection, ShaderStage,
    StageInfo,
};

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn psv(records: &[u32]) -> Vec<u8> {
    let mut data = words(&[24, 0, 0, 0, 0, 0, u32::MAX]);
    data.extend(words(records));
    data
}

fn legacy(version: u32, body: &[u32]) -> Vec<u8> {
    let mut tokens = vec![version, body.len() as u32 + 2];
    tokens.extend_from_slice(body);
    build_container(&[(
        if version & 0xff == 0x40 {
            *b"SHDR"
        } else {
            *b"SHEX"
        },
        &words(&tokens),
    )])
}

fn native(stage: ShaderStage) -> CompiledShader {
    CompiledShader {
        producer: ShaderProducer::NativeDxbc,
        native_bindings: Some(dxil_metal::native::NativeBindings::Dxbc(vec![])),
        metallib: vec![],
        function_name: "main".into(),
        stage,
        key: 0,
        reflection: ShaderReflection {
            stage,
            function_name: "main".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::None,
            json: String::new(),
        },
    }
}

#[test]
fn original_compute_bindings_survive_missing_or_misleading_msc_metadata() {
    #[rustfmt::skip]
    let bytes = legacy(0x50050, &[
        0x04000059, 0x00208e46, 2, 4, // b2
        0x04001858, 0x00107000, 7, 0x5555, // Texture2D t7
        0x0300009d, 0x0011e000, 3, // raw u3
        0x0400009b, 4, 2, 1, 0x0100003e,
    ]);
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(&bytes).unwrap());
    for json in ["", r#"{"ResourceUsages":0,"UsedResources":[]}"#] {
        let mut sh = native(ShaderStage::Compute);
        sh.reflection.json = json.into();
        sh.reflection.info = StageInfo::Compute {
            threadgroup_size: [4, 2, 1],
        };
        assert_eq!(compute_threadgroup(&sh, &bytes).unwrap(), [4, 2, 1]);
        sh.reflection.info = StageInfo::Compute {
            threadgroup_size: [8, 1, 1],
        };
        assert!(compute_threadgroup(&sh, &bytes)
            .unwrap_err()
            .contains("dcl_thread_group"));
        let summary = ShaderStageSummary::new(&bytes, &sh, &rs);
        assert!(!summary.msc_proven());
        assert!(summary.shader_writes_buf_uav() && summary.shader_uses_uav(&rs));
        assert!(summary.stage_may_read_cbv(&rs, true));
        assert_eq!(
            summary.stage_reads_resources(&sh, true),
            READS_BUF | READS_TEX
        );
        assert_eq!(msc_resource_usages(&sh), None);
        assert!(shader_writes_uav(&sh, &bytes, true));
        assert!(shader_uses_uav(&sh, &bytes, &rs));
        assert!(stage_may_read_cbv_buffer_with(&sh, &bytes, &rs, true));
        for access in [
            summary.for_compute(&bytes, &rs, &sh).0,
            ComputeAccess::from_dxil_and_shader_with_opts(&bytes, &rs, &sh, true, true, true),
            ComputeAccess::from_dxil(&bytes, &rs),
        ] {
            let entry = |n| ComputeBind::TableEntry {
                param: 0,
                byte_offset: n,
            };
            assert_eq!(access.read_slots, Some(vec![entry(0), entry(24)]));
            assert_eq!(access.uav_slots, Some(vec![entry(48)]));
            assert!(access.touches_textures && !access.msc_refined);
            let hk = build_handle_kind_profile(&bytes, &rs, &sh, Some(0), &access);
            assert_eq!(hk.uav_write_kinds, HK_RAW_BUF);
            assert_eq!(
                hk.read_kinds,
                HK_TEX2D_FLT | HK_TEX2D_INT | HK_CBV_BUF | HK_RAW_BUF
            );
        }
    }
}

#[test]
fn pixel_and_vertex_registers_resolve_only_visible_tables() {
    let ps = legacy(0x40, &[0x04001858, 0x00107000, 0, 0x5555, 0x0100003e]);
    let sh = native(ShaderStage::Fragment);
    let mut desc = RootSignatureDesc::covering_dxil(&ps).unwrap();
    desc.parameters[0].visibility = 1;
    let mut pixel = desc.parameters[0].clone();
    pixel.visibility = 5;
    desc.parameters.push(pixel.clone());
    let rs = RootSignature::new_deferred(desc.clone());
    let summary = ShaderStageSummary::new(&ps, &sh, &rs);
    assert_eq!(summary.stage_srv_uav_classes(&sh, &rs, true), READS_TEX);
    assert!(!summary.shader_writes_uav(true) && !summary.stage_may_read_cbv(&rs, true));
    let slot = |param| {
        Some(vec![ComputeBind::TableEntry {
            param,
            byte_offset: 0,
        }])
    };
    assert_eq!(
        summary.for_stage(&ps, &rs, &sh, false).0.read_slots,
        slot(1)
    );
    assert_eq!(
        ComputeAccess::for_stage_shader(&ps, &rs, &sh, false).read_slots,
        slot(1)
    );
    let vs = legacy(0x10040, &[0x04001858, 0x00107000, 0, 0x5555, 0x0100003e]);
    assert_eq!(ComputeAccess::from_dxil(&vs, &rs).read_slots, slot(0));
    desc.parameters.push(pixel);
    let ambiguous = RootSignature::new_deferred(desc);
    assert!(ComputeAccess::from_dxil(&ps, &ambiguous)
        .read_slots
        .is_none());
}

#[test]
fn native_dxil_uses_psv_even_with_empty_resource_locations() {
    let mut sh = native(ShaderStage::Fragment);
    sh.producer = ShaderProducer::NativeDxil;
    sh.native_bindings = Some(dxil_metal::native::NativeBindings::Dxil(vec![]));
    let psv = psv(&[1, 24, 3, 0, 0, 0, 2, 0]); // t0 Texture2D
    let bytes = build_container(&[(*b"PSV0", &psv)]);
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(&bytes).unwrap());
    assert_eq!(stage_reads_resources_with(&sh, &bytes, true), READS_TEX);
    assert_eq!(
        ShaderStageSummary::new(&bytes, &sh, &rs).stage_reads_resources(&sh, false),
        READS_TEX
    );
    let heap = build_container(&[
        (*b"PSV0", &psv),
        (*b"SFI0", &RESOURCE_HEAP_INDEXING.to_le_bytes()),
    ]);
    assert_eq!(stage_reads_resources(&sh, &heap), READS_BUF | READS_TEX);
    assert!(ComputeAccess::for_stage_shader(&heap, &rs, &sh, false).heap_indexed_or_unknown);
}

#[test]
fn unknown_is_opaque_but_a_complete_empty_program_is_not() {
    let sh = native(ShaderStage::Fragment);
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
    for bytes in [
        Vec::new(),
        legacy(0x50, &[0x0300009d, 0x0011e000]),
        build_container(&[]),
    ] {
        let summary = ShaderStageSummary::new(&bytes, &sh, &rs);
        assert_eq!(
            summary.stage_reads_resources(&sh, true),
            READS_BUF | READS_TEX
        );
        assert_eq!(
            stage_srv_uav_classes(&sh, &bytes, &rs, true),
            READS_BUF | READS_TEX
        );
        assert!(summary.stage_may_read_cbv(&rs, true) && summary.shader_writes_uav(true));
        let access = summary.for_stage(&bytes, &rs, &sh, false).0;
        assert!(access.read_slots.is_none() && access.uav_slots.is_none());
        assert_eq!(
            build_handle_kind_profile(&bytes, &rs, &sh, None, &access),
            HandleKindProfile::OPAQUE
        );
    }
    let bytes = legacy(0x50, &[0x0100003e]);
    let summary = ShaderStageSummary::new(&bytes, &sh, &rs);
    assert_eq!(summary.stage_reads_resources(&sh, true), 0);
    assert!(!summary.stage_may_read_cbv(&rs, true) && !summary.shader_writes_uav(true));
    let access = summary.for_stage(&bytes, &rs, &sh, false).0;
    assert_eq!(access.read_slots, Some(vec![]));
    assert_eq!(access.uav_slots, Some(vec![]));

    let mut untyped = sh;
    untyped.native_bindings = None;
    let access = ComputeAccess::for_stage_shader(&bytes, &rs, &untyped, false);
    assert!(access.read_slots.is_none() && access.uav_slots.is_none());
}

#[test]
fn native_dxil_requires_the_entire_array_and_matching_texture_kind() {
    use dxil_metal::{
        native::NativeBindings,
        native_dxil::{Binding, ResourceAccess, ResourceKind},
    };
    // A dynamic selection starts at t4. PSV covers t3..t5 in space 2.
    let bytes = build_container(&[(*b"PSV0", &psv(&[1, 24, 3, 2, 3, 5, 7, 0]))]);
    let resources = Container::parse(&bytes)
        .unwrap()
        .declared_resources()
        .unwrap();
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(&bytes).unwrap());
    let array = ResourceKind::Texture2dArray { component: 9 };
    let table = Binding::Table {
        offset: 0,
        index: 1,
    };
    let access = |count, kind, binding| {
        let mut sh = native(ShaderStage::Compute);
        sh.producer = ShaderProducer::NativeDxil;
        sh.native_bindings = Some(NativeBindings::Dxil(vec![ResourceAccess {
            class: DescriptorRangeType::Srv,
            space: 2,
            register: 4,
            kind,
            binding,
            count,
            index_value: Some(0),
            root_index: None,
            mip_guard: None,
            inactive: None,
            guarded_raw: false,
            guarded_texture: false,
            indexed_draw: None,
            nonuniform: true,
            flags: 0,
            read: true,
            write: false,
            atomic: false,
            comparison: false,
            zero_bias: false,
            sampler_lod: Default::default(),
            instruction_clamp: None,
            heap_lod_samplers: Box::default(),
            fractional_lod: false,
            cube_samplers: None,
            packed_samplers: None,
            float16_filter: false,
            counter: false,
            globally_coherent: false,
            raster_ordered: false,
            sampled: true,
            texel_load: false,
        }]));
        let plan = ComputeAccess::from_dxil_and_shader(&bytes, &rs, &sh);
        assert_eq!(
            declarations_cover_native_bindings(&resources, &sh),
            plan.read_slots.is_some()
        );
        plan.read_slots
    };
    assert_eq!(access(Some(2), array, table).unwrap().len(), 3);
    for count in [None, Some(0), Some(3), Some(u32::MAX)] {
        assert!(access(count, array, table).is_none());
    }
    assert!(access(Some(1), array, Binding::Heap { index: 0 }).is_none());
    assert!(access(Some(1), ResourceKind::TextureCube { component: 9 }, table).is_none());
}

#[test]
fn only_visible_root_constants_can_eliminate_cbv_reads() {
    let ps = legacy(0x40, &[0x04000059, 0x00208e46, 0, 1, 0x0100003e]);
    let sh = native(ShaderStage::Fragment);
    let mut desc = RootSignatureDesc::covering_dxil(&ps).unwrap();
    desc.parameters[0].visibility = 1;
    desc.parameters.push(dxil_metal::RootParameter {
        visibility: 5,
        kind: dxil_metal::RootParameterKind::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
    });
    let rs = RootSignature::new_deferred(desc.clone());
    assert!(!stage_may_read_cbv_buffer_with(&sh, &ps, &rs, true));
    assert_eq!(ComputeAccess::from_dxil(&ps, &rs).read_slots, Some(vec![]));
    desc.parameters.remove(0);
    desc.parameters[0].visibility = 1;
    let invisible = RootSignature::new_deferred(desc);
    assert!(stage_may_read_cbv_buffer_with(&sh, &ps, &invisible, true));
    assert!(ComputeAccess::from_dxil(&ps, &invisible)
        .read_slots
        .is_none());
}

#[test]
fn malformed_native_psv_cannot_erase_accesses() {
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
    let mut sh = native(ShaderStage::Fragment);
    sh.producer = ShaderProducer::NativeDxil;
    sh.native_bindings = Some(dxil_metal::native::NativeBindings::Dxil(vec![]));
    for psv in [
        words(&[0, 0]),                   // missing runtime info
        psv(&[1, 24, 3, 0, 0, 0, 14, 0]), // SRV with sampler kind
        psv(&[1, 24, 3, 0, 0, 0, 2]),     // truncated last record
        psv(&[1, 16, 2, 0, 1, 0]),        // inverted range
    ] {
        let bytes = build_container(&[(*b"PSV0", &psv)]);
        assert!(RootSignatureDesc::covering_dxil(&bytes).is_none());
        let summary = ShaderStageSummary::new(&bytes, &sh, &rs);
        assert!(summary.stage_may_read_cbv(&rs, true) && summary.shader_writes_uav(true));
        assert_eq!(
            summary.stage_reads_resources(&sh, true),
            READS_BUF | READS_TEX
        );
        assert!(summary
            .for_stage(&bytes, &rs, &sh, false)
            .0
            .read_slots
            .is_none());
    }
}

#[test]
fn ia_matches_the_complete_semantic_and_original_signature_offset() {
    assert!(semantic_matches("texCoord3", "TEXCOORD", 3));
    assert!(semantic_matches("POSITION", "position", 0));
    assert!(!semantic_matches("TEXCOORD0", "TEX", 0));
    assert!(!semantic_matches("TEXCOORD+3", "TEXCOORD", 3));
    assert!(!semantic_matches("é0", "x", 0));
    // A shorter, differently typed prefix appears first. Both are real inputs.
    let mut isgn = words(&[2, 12, 0, 60, 0, 0, 1, 0, 0x101, 64, 0, 0, 2, 1, 0xf0f]);
    isgn.extend_from_slice(b"TEX\0TEXCOORD\0");
    let bytes = build_container(&[(*b"ISGN", &isgn)]);
    assert_eq!(infer_vertex_input_format(&bytes, "TEX0"), 3);
    assert_eq!(infer_vertex_input_format(&bytes, "texcoord0"), 4);
    assert_eq!(infer_vertex_input_format(&bytes, "texcoord2"), 2);
}

#[test]
fn cube_access_requires_the_original_cube_declaration() {
    use dxil_metal::{
        native::NativeBindings,
        native_dxbc::{Binding, Location, Resource, Scalar},
    };
    let mut sh = native(ShaderStage::Fragment);
    sh.native_bindings = Some(NativeBindings::Dxbc(vec![Binding {
        counter: false,
        comparison: false,
        atomic: false,
        filter_samplers: None,
        class: DescriptorRangeType::Srv,
        register: 7,
        resource: Resource::TextureCube(Scalar::Float),
        location: Location::Table {
            offset: 0,
            index: 0,
        },
        read: true,
        write: false,
    }]));
    // Same t7, different view dimensions. Only the matching declaration
    // supplies enough evidence for a precise slot plan.
    for (decl, precise) in [(0x04003058, true), (0x04001858, false), (0x04004058, false)] {
        let bytes = legacy(0x50, &[decl, 0x00107000, 7, 0x5555, 0x0100003e]);
        let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(&bytes).unwrap());
        let summary = ShaderStageSummary::new(&bytes, &sh, &rs);
        assert_eq!(summary.tracked_native_dxbc(&sh), precise);
        assert_ne!(stage_reads_resources_with(&sh, &bytes, true) & READS_TEX, 0);
    }
}

#[test]
fn persisted_access_cannot_be_hidden_by_empty_or_disagreeing_declarations() {
    use dxil_metal::{
        native::NativeBindings,
        native_dxbc::{Binding, Location, Resource},
    };
    let mut sh = native(ShaderStage::Fragment);
    sh.native_bindings = Some(NativeBindings::Dxbc(vec![Binding {
        counter: false,
        comparison: false,
        atomic: false,
        filter_samplers: None,
        class: DescriptorRangeType::Uav,
        register: 2,
        resource: Resource::RawBuffer,
        location: Location::Table {
            offset: 0,
            index: 0,
        },
        read: false,
        write: true,
    }]));
    let valid = legacy(0x50, &[0x0300009d, 0x0011e000, 2, 0x0100003e]);
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(&valid).unwrap());
    let summary = ShaderStageSummary::new(&valid, &sh, &rs);
    assert!(summary.tracked_native_dxbc(&sh));
    assert_eq!(
        summary.for_stage(&valid, &rs, &sh, false).0.uav_slots,
        Some(vec![ComputeBind::TableEntry {
            param: 0,
            byte_offset: 0
        }])
    );
    for bytes in [
        legacy(0x50, &[0x0100003e]),
        legacy(0x50, &[0x0300009d, 0x0011e000, 1, 0x0100003e]), // wrong register
        legacy(0x50, &[0x030000a1, 0x00107000, 2, 0x0100003e]), // SRV
        legacy(0x50, &[0x0400189c, 0x0011e000, 2, 0x5555, 0x0100003e]), // texture
    ] {
        assert!(Container::parse(&bytes)
            .unwrap()
            .declared_resources()
            .is_some());
        let summary = ShaderStageSummary::new(&bytes, &sh, &rs);
        assert!(!summary.tracked_native_dxbc(&sh));
        assert!(summary.shader_writes_uav(true));
        assert!(shader_uses_uav(&sh, &bytes, &rs));
        assert!(shader_writes_uav(&sh, &bytes, true));
        assert!(shader_writes_buf_uav(&sh, &bytes));
        assert_eq!(stage_reads_resources(&sh, &bytes), READS_BUF | READS_TEX);
        assert!(stage_may_read_cbv_buffer_with(&sh, &bytes, &rs, true));
        let access = ComputeAccess::from_dxil_and_shader(&bytes, &rs, &sh);
        assert!(access.uav_slots.is_none() && access.read_slots.is_none());
    }
}

/// Optional integration check with original compute programs and their captured
/// roots. This creates real PSOs but has no captured buffer contents to dispatch.
#[test]
#[ignore = "requires PORT_TEST_DXBC_MANIFEST, strict native policy and a Metal 4 device"]
fn captured_native_compute_bindings_reach_the_installed_slot_plan() {
    use crate::metal::pipeline::ComputePipeline;
    use dxil_metal::{
        native::NativeBindings,
        native_dxbc::{self, Location},
        pso_manifest::{PortablePsoManifest, PsoRecipe},
        CompileOptions, CompileRequest, CompilerPolicy, ShaderPipeline,
    };
    let pipeline = ShaderPipeline::global().unwrap();
    assert_eq!(pipeline.policy(), CompilerPolicy::Native);
    let manifest =
        PortablePsoManifest::load(std::env::var_os("PORT_TEST_DXBC_MANIFEST").unwrap()).unwrap();
    assert!(manifest.clean_tail);
    let mut seen = std::collections::HashSet::new();
    let (mut installed, mut declined, mut checked) = (0, 0, 0);
    for entry in &manifest.entries {
        let PsoRecipe::Compute {
            rs_hash,
            cs_hash,
            pin_tg,
            immut_opt,
        } = entry.recipe
        else {
            continue;
        };
        if !seen.insert((rs_hash, cs_hash, pin_tg, immut_opt)) {
            continue;
        }
        let bytes = manifest.read_blob(cs_hash).unwrap();
        let c = Container::parse(&bytes).unwrap();
        if !c.is_sm4_bytecode() {
            continue;
        }
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&manifest.read_blob(rs_hash).unwrap()).unwrap(),
        );
        // Classify only explicit frontend declines. A missing cache entry,
        // broken pipeline, malformed input or differing report is a failure.
        let opts = CompileOptions::default();
        let req = CompileRequest::new(&bytes, Some(&rs), &opts).stage(ShaderStage::Compute);
        let expected = match native_dxbc::translate(&req) {
            Ok(t) => t.bindings,
            Err(e) if e.is_unsupported() => {
                eprintln!("unsupported {cs_hash:032x}: {e}");
                declined += 1;
                continue;
            }
            Err(e) => panic!("{cs_hash:032x}: {e}"),
        };
        let p = ComputePipeline::new_with_all_opts(
            rs.clone(),
            &bytes,
            "original DXBC",
            pin_tg,
            immut_opt,
        )
        .unwrap();
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxbc);
        let Some(NativeBindings::Dxbc(bindings)) = &p.shader.native_bindings else {
            panic!("missing binding report")
        };
        assert_eq!(*bindings, expected);
        let d = c.legacy_declarations().unwrap();
        assert_eq!(d.threadgroup_size, Some(p.threadgroup));
        assert!(declarations_cover_native_bindings(&d.resources, &p.shader));
        let param = |offset| {
            rs.layout()
                .parameters
                .iter()
                .position(|p| p.offset == offset)
                .unwrap() as u16
        };
        for b in bindings {
            if b.class == DescriptorRangeType::Sampler {
                continue;
            }
            let slot = match b.location {
                Location::Constants { .. } => continue,
                Location::RootDescriptor { offset } => ComputeBind::RootVa {
                    param: param(offset),
                },
                Location::Table { offset, index } => ComputeBind::TableEntry {
                    param: param(offset),
                    byte_offset: u64::from(index) * 24,
                },
                _ => panic!("unexpected captured binding {b:?}"),
            };
            let slots = if b.class == DescriptorRangeType::Uav {
                &p.access.uav_slots
            } else {
                &p.access.read_slots
            };
            assert!(
                slots.as_ref().is_some_and(|s| s.contains(&slot)),
                "{cs_hash:032x} {b:?}"
            );
            checked += 1;
        }
        installed += 1;
    }
    assert!(
        installed > 0 && checked > 0,
        "capture needs supported, bounded legacy compute"
    );
    eprintln!("{:?} {} installed {installed} legacy compute PSOs, checked {checked} bindings, declined {declined}",
        pipeline.backend(), pipeline.cache().namespace());
}
