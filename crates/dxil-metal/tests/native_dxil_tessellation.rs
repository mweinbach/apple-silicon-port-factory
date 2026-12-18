//! Original DXIL inputs. The renderer tests exercise the same libraries
//! through a Metal 4 static link and raster readback.
use dxil_metal::{
    native_dxil::{self, tessellation as tess},
    *,
};

const VS: &[u8] = include_bytes!("../../d3d12-metal/tests/fixtures/tess_tri.vs.dxil");
const HS: &[u8] = include_bytes!("../../d3d12-metal/tests/fixtures/tess_tri.hs.dxil");
const DS: &[u8] = include_bytes!("../../d3d12-metal/tests/fixtures/tess_tri.ds.dxil");
const QUAD_HS: &[u8] = include_bytes!("../../d3d12-metal/tests/fixtures/tess_quad.hs.dxil");
const QUAD_DS: &[u8] = include_bytes!("../../d3d12-metal/tests/fixtures/tess_quad.ds.dxil");
const GS: &[u8] = include_bytes!("../../d3d12-metal/tests/fixtures/tess_swizzle.gs.dxil");
const LINE_HS: &[u8] = include_bytes!("fixtures/tessellation/line.hs.dxil");
const POINT_HS: &[u8] = include_bytes!("fixtures/tessellation/point.hs.dxil");
const LINE_DS: &[u8] = include_bytes!("fixtures/tessellation/line.ds.dxil");
const PATCH_PS: &[u8] = include_bytes!("fixtures/tessellation/line.ps.dxil");
const PATCH_GS: &[u8] = include_bytes!("fixtures/tessellation/patch.gs.dxil");
const LAYER_VS: &[u8] = include_bytes!("fixtures/tessellation/layer.vs.dxil");
const LAYER_HS: &[u8] = include_bytes!("fixtures/tessellation/layer.hs.dxil");
const LAYER_DS: &[u8] = include_bytes!("fixtures/tessellation/layer.ds.dxil");
const LAYER_PS: &[u8] = include_bytes!("fixtures/tessellation/layer.ps.dxil");
const ROUTE_DS: &[u8] = include_bytes!("fixtures/tessellation/routing.ds.dxil");
const TRANSIT_DS: &[u8] = include_bytes!("fixtures/tessellation/transit.ds.dxil");
const ROUTE_GS: &[u8] = include_bytes!("fixtures/tessellation/routing.gs.dxil");
const ROUTE_PS: &[u8] = include_bytes!("fixtures/tessellation/routing.ps.dxil");
const HEAP_VS: &[u8] = include_bytes!("fixtures/tessellation/heaps.vs.dxil");
const HEAP_GS: &[u8] = include_bytes!("fixtures/tessellation/heaps.gs.dxil");
const HEAP_HS: &[u8] = include_bytes!("fixtures/tessellation/heaps.hs.dxil");
const HEAP_DS: &[u8] = include_bytes!("fixtures/tessellation/heaps.ds.dxil");
const CMP_VS: &[u8] = include_bytes!("fixtures/tessellation/comparison.vs.dxil");
const CMP_HS: &[u8] = include_bytes!("fixtures/tessellation/comparison.hs.dxil");
const CMP_DS: &[u8] = include_bytes!("fixtures/tessellation/comparison.ds.dxil");

fn translate(bytes: &[u8]) -> Result<native_dxil::Translation, native_dxil::Error> {
    translate_with_root(bytes, VS)
}

fn translate_with_root(
    bytes: &[u8],
    root: &[u8],
) -> Result<native_dxil::Translation, native_dxil::Error> {
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(root).unwrap());
    let stage = match dxbc::Container::parse(bytes)
        .unwrap()
        .program()
        .unwrap()
        .kind
    {
        dxbc::ProgramKind::Vertex => ShaderStage::Vertex,
        dxbc::ProgramKind::Hull => ShaderStage::Hull,
        dxbc::ProgramKind::Domain => ShaderStage::Domain,
        dxbc::ProgramKind::Geometry => ShaderStage::Geometry,
        dxbc::ProgramKind::Pixel => ShaderStage::Fragment,
        _ => unreachable!(),
    };
    native_dxil::translate(
        &CompileRequest::new(bytes, Some(&root), &tess::stage_options(stage)).stage(stage),
    )
}

#[test]
fn separate_definitions_and_link_abi() {
    let vs = translate(VS).unwrap();
    assert_eq!(vs.reflection.function_name, tess::VERTEX_ENTRY);
    for (bytes, domain, partition, topology, inputs, outputs, limit) in [
        (HS, 2, 1, 3, 3, 3, 64.),
        (QUAD_HS, 3, 4, 3, 4, 4, 64.),
        (LINE_HS, 1, 3, 2, 2, 3, 32.),
        (POINT_HS, 1, 3, 1, 2, 3, 32.),
    ] {
        let t = translate(bytes).unwrap();
        assert_eq!(t.reflection.function_name, tess::OBJECT_ENTRY);
        assert!(
            t.reflection.json.is_empty()
                && !t.reflection.needs_function_constants
                && t.reflection.function_constants.is_empty()
        );
        let StageInfo::Hull {
            input_control_point_count,
            output_control_point_count,
            tessellator_domain,
            tessellator_partitioning,
            tessellator_output_primitive,
            max_tessellation_factor,
            patch_constant_function,
            payload_size_per_patch,
            ..
        } = t.reflection.info
        else {
            panic!()
        };
        assert_eq!(
            (input_control_point_count, output_control_point_count),
            (inputs, outputs)
        );
        assert_eq!(
            (
                tessellator_domain,
                tessellator_partitioning,
                tessellator_output_primitive,
                max_tessellation_factor
            ),
            (domain, partition, topology, limit)
        );
        assert_ne!(patch_constant_function, t.source_entry);
        assert_eq!(payload_size_per_patch, tess::PAYLOAD_BYTES);
        assert!(t
            .access
            .iter()
            .any(|a| a.read && a.class == DescriptorRangeType::Cbv));
    }
    for (bytes, domain, n) in [(DS, 2, 3), (QUAD_DS, 3, 4), (LINE_DS, 1, 3)] {
        let t = translate(bytes).unwrap();
        assert_eq!(t.reflection.function_name, tess::DOMAIN_ENTRY);
        assert!(t.msl.contains("user(pf_color_0)"));
        assert!(t
            .msl
            .contains(tess::mesh_entry(if domain == 1 { 2 } else { 3 }).unwrap()));
        assert!(t.msl.contains(tess::mesh_entry(1).unwrap()));
        assert!(
            matches!(t.reflection.info,StageInfo::Domain {tessellator_domain,input_control_point_count,..}
             if (tessellator_domain,input_control_point_count)==(domain,n))
        );
    }
    let gs = translate(GS).unwrap();
    assert_eq!(gs.reflection.function_name, tess::GEOMETRY_ENTRY);
    assert!(gs.msl.contains(tess::GEOMETRY_ENTRY));
    assert!(translate(include_bytes!("fixtures/entry_hull_v2.hs.dxil")).is_ok());
    assert!(translate(include_bytes!("fixtures/entry_hull_passthrough.hs.dxil")).is_ok());
}

#[test]
fn optimization_and_inspection_cover_both_functions() {
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(VS).unwrap());
    let opts = tess::stage_options(ShaderStage::Hull);
    let req = CompileRequest::new(LINE_HS, Some(&root), &opts).stage(ShaderStage::Hull);
    let before = native_dxil::inspect(&req, native_dxil::Passes::NONE).unwrap();
    let after = native_dxil::inspect(&req, native_dxil::Passes::default()).unwrap();
    assert_eq!(before.input_ir, before.output_ir);
    assert_eq!(before.input_ir, after.input_ir);
    assert!(before.translation.optimizations.is_empty());
    assert_eq!(before.translation.reflection, after.translation.reflection);
    assert_eq!(after.translation, translate(LINE_HS).unwrap());
    let StageInfo::Hull {
        patch_constant_function,
        ..
    } = &after.translation.reflection.info
    else {
        panic!()
    };
    for dump in [&after.input_ir, &after.output_ir] {
        let entries: Vec<_> = dump.lines().filter(|s| s.starts_with("entry ")).collect();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].contains(&after.translation.source_entry));
        assert!(entries[1].starts_with(&format!("entry {patch_constant_function:?} ")));
    }
}

fn replace_word(bytes: &[u8], tag: [u8; 4], offset: usize, value: u32) -> Vec<u8> {
    let c = dxbc::Container::parse(bytes).unwrap();
    let part = c.part(tag).unwrap();
    let i = part.as_ptr() as usize - bytes.as_ptr() as usize + offset;
    let mut out = bytes.to_vec();
    out[i..i + 4].copy_from_slice(&value.to_le_bytes());
    out
}

#[test]
fn independent_metadata_and_visibility_are_enforced() {
    for bytes in [
        replace_word(HS, *b"PSV0", 4, 4),
        replace_word(HS, *b"PSV0", 16, 4),
        replace_word(DS, *b"PSV0", 12, 3),
        replace_word(LINE_HS, *b"PSG1", 8 + 12, 15), // density mislabeled as detail
        replace_word(DS, *b"PSG1", 8 + 20, 31),
        replace_word(DS, *b"ISG1", 8 + 16, 1),
        replace_word(LAYER_DS, *b"SFI0", 0, 0),
    ] {
        assert!(matches!(
            translate(&bytes),
            Err(native_dxil::Error::Invalid(_))
        ));
    }
    let mut root = RootSignatureDesc::from_blob(VS).unwrap();
    root.parameters[0].visibility = 3;
    let root = RootSignature::new_deferred(root);
    let opts = CompileOptions::default();
    let req = |bytes| CompileRequest::new(bytes, Some(&root), &opts);
    assert!(native_dxil::translate(&req(DS)).is_ok());
    assert!(native_dxil::translate(&req(HS)).is_err());
    let opts = CompileOptions {
        input_topology: Some(InputTopology::Patch),
        ..Default::default()
    };
    let e = native_dxil::translate(&CompileRequest::new(DS, Some(&root), &opts)).unwrap_err();
    assert!(e.is_unsupported(), "{e}");
}

#[test]
fn comparison_contract_includes_the_patch_function() {
    let link = tess::check_link(CMP_VS, CMP_HS, CMP_DS, None, None).unwrap();
    assert_eq!((link.inputs, link.outputs), (32, 32));
    translate_with_root(CMP_VS, CMP_HS).unwrap();
    let h = translate_with_root(CMP_HS, CMP_HS).unwrap();
    assert!(matches!(
        h.reflection.info,
        StageInfo::Hull {
            tessellator_partitioning: 2,
            max_object_threads_per_patch: 32,
            ..
        }
    ));
    let d = translate_with_root(CMP_DS, CMP_HS).unwrap();
    for (stage, expected) in [(h, vec![0, 1]), (d, vec![2])] {
        let mut views = vec![];
        let mut comparison_sampler = false;
        for access in stage.access.iter().filter(|a| a.read) {
            assert!(access.comparison);
            if access.class == DescriptorRangeType::Sampler {
                comparison_sampler = true;
            } else {
                assert!(access.sampled);
                views.push(access.register);
            }
        }
        views.sort_unstable();
        assert_eq!(views, expected);
        assert!(comparison_sampler);
    }
}

#[test]
fn separate_heap_selections_and_profile_checks() {
    use native_dxil::Binding;
    let h = translate_with_root(HEAP_HS, HEAP_HS).unwrap();
    let d = translate_with_root(HEAP_DS, HEAP_HS).unwrap();
    let ranges = |t: &native_dxil::Translation| {
        t.access
            .iter()
            .filter_map(|a| match a.binding {
                Binding::Heap { index } if a.read => {
                    Some((index, a.count, a.index_value.is_some()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ranges(&h), [(0, Some(1), false), (1, Some(2), true)]);
    assert_eq!(ranges(&d), [(3, Some(1), false)]);
    let pc = h.access.iter().find(|a| a.index_value.is_some()).unwrap();
    assert!(pc.root_index.unwrap().has_source(&h.access));
    assert_eq!(
        pc.select_root_word(0, 5).unwrap().binding,
        Binding::Heap { index: 2 }
    );
    let vs = translate_with_root(HEAP_VS, HEAP_HS).unwrap();
    let gs = translate_with_root(HEAP_GS, HEAP_HS).unwrap();
    assert!(vs
        .msl
        .contains("pf_run_vertex(root, pf_resources, pf_samplers, ia,"));
    assert!(gs
        .msl
        .contains("pf_run_geometry(root, pf_resources, &input"));
    tess::check_link(HEAP_VS, HEAP_HS, HEAP_DS, Some(HEAP_GS), None).unwrap();
    // The public standalone helpers retain their fixed argument lists.
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(HEAP_HS).unwrap());
    let opts = tess::stage_options(ShaderStage::Vertex);
    let req = CompileRequest::new(HEAP_VS, Some(&root), &opts).stage(ShaderStage::Vertex);
    assert!(native_dxil::geometry::vertex_helper(&req)
        .unwrap_err()
        .is_unsupported());
    for bytes in [HEAP_VS, HEAP_HS, HEAP_DS, HEAP_GS] {
        assert!(
            matches!(translate(bytes), Err(native_dxil::Error::Invalid(e)) if e.contains("root flag"))
        );
        let missing = replace_word(bytes, *b"SFI0", 0, 0);
        assert!(matches!(
            translate_with_root(&missing, HEAP_HS),
            Err(native_dxil::Error::Invalid(_))
        ));
    }
}

#[test]
fn original_patch_or_explicit_geometry_primitive_id() {
    assert!(translate(PATCH_PS)
        .unwrap()
        .msl
        .contains("[[primitive_id]]"));
    assert!(translate(LINE_DS)
        .unwrap()
        .msl
        .contains("patchID [[primitive_id]]"));
    assert!(translate(PATCH_GS)
        .unwrap()
        .msl
        .contains("[[primitive_id]]"));
    tess::check_link(VS, LINE_HS, LINE_DS, None, Some(PATCH_PS)).unwrap();
    tess::check_link(VS, HS, DS, Some(PATCH_GS), Some(PATCH_PS)).unwrap();
    let e = tess::check_link(VS, HS, DS, Some(GS), Some(PATCH_PS)).unwrap_err();
    assert!(e.to_string().contains("explicit GS output"), "{e}");
    let wrong = replace_word(PATCH_PS, *b"ISG1", 8 + 2 * 32 + 16, 3);
    assert!(matches!(
        tess::check_link(VS, HS, DS, None, Some(&wrong)),
        Err(native_dxil::Error::Invalid(_))
    ));
    let wrong = replace_word(PATCH_GS, *b"OSG1", 8 + 2 * 32 + 20, 3);
    assert!(tess::check_link(VS, HS, DS, Some(&wrong), Some(PATCH_PS)).is_err());
}

fn routed_pixel() -> native_dxil::Translation {
    let opts = CompileOptions {
        geometry_tessellation_emulation: true,
        metal_function_name: Some(native_dxil::geometry::ROUTED_FRAGMENT_ENTRY.into()),
        ..Default::default()
    };
    native_dxil::translate(&CompileRequest::new(ROUTE_PS, None, &opts).stage(ShaderStage::Fragment))
        .unwrap()
}

#[test]
fn routing_preserves_raw_pixel_indices_through_both_links() {
    tess::check_link(LAYER_VS, LAYER_HS, ROUTE_DS, None, Some(ROUTE_PS)).unwrap();
    tess::check_link(
        LAYER_VS,
        LAYER_HS,
        TRANSIT_DS,
        Some(ROUTE_GS),
        Some(ROUTE_PS),
    )
    .unwrap();
    assert!(tess::check_link(LAYER_VS, LAYER_HS, TRANSIT_DS, None, Some(ROUTE_PS)).is_err());
    let ds = translate(ROUTE_DS).unwrap();
    let gs = translate(ROUTE_GS).unwrap();
    let ps = routed_pixel();
    for semantic in ["sv_rendertargetarrayindex", "sv_viewportarrayindex"] {
        let user = format!("[[user(pf_{semantic}_0)");
        for code in [&ds.msl, &gs.msl, &ps.msl] {
            assert!(code.contains(&user), "{user}");
        }
    }
    let opts = CompileOptions::default();
    let request = CompileRequest::new(ROUTE_GS, None, &opts).stage(ShaderStage::Geometry);
    assert!(native_dxil::geometry::geometry_helper(&request)
        .unwrap_err()
        .is_unsupported());
}

#[test]
#[ignore = "requires the Apple Metal compiler"]
fn original_stage_libraries() {
    use spirv_metal::{MetalTarget, MetalToolchain};
    let target = if std::env::var_os("PORT_TEST_TESS_IOS").is_some() {
        MetalTarget::ios(26, 0)
    } else {
        MetalTarget::macos(26, 0)
    };
    let tools = MetalToolchain::discover(target).unwrap();
    for bytes in [
        VS, HS, DS, QUAD_HS, QUAD_DS, LINE_HS, POINT_HS, LINE_DS, GS, LAYER_VS, LAYER_HS, LAYER_DS,
        LAYER_PS, PATCH_PS, PATCH_GS, ROUTE_DS, TRANSIT_DS, ROUTE_GS,
    ] {
        let t = translate(bytes).unwrap();
        eprintln!("building {}", t.source_entry);
        tools.compile(&t.msl).unwrap();
    }
    tools.compile(&routed_pixel().msl).unwrap();
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(VS).unwrap());
    for (h, d) in [(QUAD_HS, QUAD_DS), (HS, DS)] {
        let link = tess::check_link(VS, h, d, None, None).unwrap();
        for (hs, ds) in [link.native_pair_options(), link.native_compat_pair_options()] {
            for (bytes, options) in [(h, hs), (d, ds)] {
                let t =
                    native_dxil::translate(&CompileRequest::new(bytes, Some(&root), &options))
                        .unwrap();
                tools.compile(&t.msl).unwrap();
            }
        }
    }
    for bytes in [HEAP_VS, HEAP_HS, HEAP_DS, HEAP_GS] {
        tools
            .compile(&translate_with_root(bytes, HEAP_HS).unwrap().msl)
            .unwrap();
    }
    for bytes in [CMP_VS, CMP_HS, CMP_DS] {
        tools
            .compile(&translate_with_root(bytes, CMP_HS).unwrap().msl)
            .unwrap();
    }
}

#[test]
fn original_link_contract() {
    let ps = include_bytes!("../../d3d12-metal/tests/fixtures/tess_color.ps.dxil");
    let link = tess::check_link(VS, HS, DS, Some(GS), Some(ps)).unwrap();
    assert_eq!(
        (link.inputs, link.outputs, link.domain, link.topology),
        (3, 3, 2, 3)
    );
    tess::check_link(VS, QUAD_HS, QUAD_DS, None, None).unwrap();
    tess::check_link(VS, LINE_HS, LINE_DS, None, Some(ps)).unwrap();
    let layer = tess::check_link(LAYER_VS, LAYER_HS, LAYER_DS, None, Some(LAYER_PS)).unwrap();
    assert_eq!(layer.topology, 4);
    assert!(tess::check_link(VS, QUAD_HS, DS, None, None).is_err());
    assert!(tess::check_link(VS, LINE_HS, LINE_DS, Some(GS), None).is_err());
    let wrong = replace_word(VS, *b"OSG1", 8 + 20, 3);
    assert!(tess::check_link(&wrong, HS, DS, None, None).is_err());
    let wrong = replace_word(LINE_DS, *b"PSG1", 8 + 20, 3);
    assert!(tess::check_link(VS, LINE_HS, &wrong, None, None).is_err());
}

#[test]
#[ignore = "set PORT_TEST_TESS_MANIFEST to a local portable PSO manifest directory"]
fn captured_tessellation() {
    use dxil_metal::pso_manifest::{PortablePsoManifest, PsoRecipe};
    use std::collections::BTreeMap;
    let m = PortablePsoManifest::load(
        std::env::var_os("PORT_TEST_TESS_MANIFEST").expect("manifest directory"),
    )
    .unwrap();
    let inventory = m.inspect(true);
    assert!(inventory.clean_tail && inventory.missing_blobs + inventory.corrupt_blobs == 0);
    let tools = std::env::var_os("PORT_TEST_TESS_LIBRARIES").map(|_| {
        spirv_metal::MetalToolchain::discover(spirv_metal::MetalTarget::macos(26, 0)).unwrap()
    });
    let mut stages = BTreeMap::new();
    let mut reasons = BTreeMap::new();
    let mut linked = 0;
    let mut complete = 0;
    let mut invalid = 0;
    for entry in &m.entries {
        let PsoRecipe::Tessellation {
            rs_hash,
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            ..
        } = entry.recipe
        else {
            continue;
        };
        let root = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap(),
        );
        let mut ok = true;
        for (stage, hash) in [
            (ShaderStage::Vertex, Some(vs_hash)),
            (ShaderStage::Hull, Some(hs_hash)),
            (ShaderStage::Domain, Some(ds_hash)),
            (ShaderStage::Geometry, gs_hash),
            (ShaderStage::Fragment, ps_hash),
        ] {
            let Some(hash) = hash else { continue };
            ok &= *stages.entry((stage, rs_hash, hash)).or_insert_with(|| {
                let bytes = m.read_blob(hash).unwrap();
                let opts = tess::stage_options(stage);
                let req = CompileRequest::new(&bytes, Some(&root), &opts).stage(stage);
                match native_dxil::translate(&req) {
                    Ok(t) => {
                        if let Some(tools) = &tools {
                            tools
                                .compile(&t.msl)
                                .unwrap_or_else(|e| panic!("{stage:?} {hash:032x}: {e}"));
                        }
                        true
                    }
                    Err(e) => {
                        invalid += usize::from(!e.is_unsupported());
                        *reasons.entry(format!("{stage:?} {e}")).or_insert(0usize) += 1;
                        false
                    }
                }
            });
        }
        let read = |h| m.read_blob(h).unwrap();
        match tess::check_link(
            &read(vs_hash),
            &read(hs_hash),
            &read(ds_hash),
            gs_hash.map(read).as_deref(),
            ps_hash.map(read).as_deref(),
        ) {
            Ok(_) => {
                linked += 1;
                complete += usize::from(ok);
            }
            Err(e) => {
                invalid += usize::from(!e.is_unsupported());
                *reasons.entry(format!("link {e}")).or_insert(0usize) += 1;
            }
        }
    }
    eprintln!(
        "{} tessellation recipes, {linked} matching signatures, {complete} with all standalone stages translated. Offline libraries = {}. No render-state specialization, PSO or draw in this test.",
        inventory.tessellation,
        tools.is_some()
    );
    for stage in [
        ShaderStage::Vertex,
        ShaderStage::Hull,
        ShaderStage::Domain,
        ShaderStage::Geometry,
        ShaderStage::Fragment,
    ] {
        let all = stages.iter().filter(|((s, _, _), _)| *s == stage);
        eprintln!(
            "{stage:?} {}/{} distinct shader/root pairs",
            all.clone().filter(|(_, ok)| **ok).count(),
            all.count()
        );
    }
    for (reason, n) in reasons {
        eprintln!("{n} {reason}");
    }
    assert_eq!(invalid, 0, "investigate rejected original inputs");
}

#[test]
fn compact_link_keys_both_stages_and_checks_the_producer_stride() {
    let full = |stage| tess::stage_options(stage).metal_function_name;
    let link = tess::check_link(VS, QUAD_HS, QUAD_DS, None, None).unwrap();
    let (hs, ds) = link.native_pair_options();
    assert_ne!(hs.metal_function_name, full(ShaderStage::Hull));
    assert_ne!(ds.metal_function_name, full(ShaderStage::Domain));
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(VS).unwrap());
    let emit = |bytes, opts| native_dxil::translate(&CompileRequest::new(bytes, Some(&root), opts));
    let a = emit(QUAD_HS, &hs).unwrap();
    let b = emit(QUAD_DS, &ds).unwrap();
    assert!(matches!(
        a.reflection.info,
        StageInfo::Hull {
            payload_size_per_patch: 816,
            ..
        }
    ));
    assert!(matches!(
        b.reflection.info,
        StageInfo::Domain {
            max_input_prims_per_mesh_threadgroup: 32,
            ..
        }
    ));
    assert!(emit(QUAD_HS, &ds).is_err() && emit(QUAD_DS, &hs).is_err());
    assert!(emit(LINE_HS, &hs).is_err() && emit(LINE_DS, &ds).is_err());
    let wide = RootSignature::new_deferred(RootSignatureDesc::from_blob(CMP_HS).unwrap());
    assert!(native_dxil::translate(&CompileRequest::new(CMP_HS, Some(&wide), &hs)).is_err());
    for group in [
        tess::check_link(VS, HS, DS, Some(GS), None).unwrap(),
        tess::check_link(CMP_VS, CMP_HS, CMP_DS, None, None).unwrap(),
        tess::check_link(VS, LINE_HS, LINE_DS, None, None).unwrap(),
    ] {
        let (h, d) = group.native_pair_options();
        assert_eq!(h.metal_function_name, full(ShaderStage::Hull));
        assert_eq!(d.metal_function_name, full(ShaderStage::Domain));
    }
    let (chs, cds) = link.native_compat_pair_options();
    assert_eq!(chs.metal_function_name.as_deref(), Some("pf_tess_object_c8x64p8_v1"));
    assert_eq!(cds.metal_function_name.as_deref(), Some("pf_tess_domain_c8x64p8_v1"));
    let ca = emit(QUAD_HS, &chs).unwrap();
    let cb = emit(QUAD_DS, &cds).unwrap();
    assert!(matches!(
        ca.reflection.info,
        StageInfo::Hull {
            max_patches_per_object_threadgroup: 8,
            static_payload_size: 48,
            payload_size_per_patch: 432,
            ..
        }
    ));
    assert!(matches!(
        cb.reflection.info,
        StageInfo::Domain {
            max_input_prims_per_mesh_threadgroup: 64,
            ..
        }
    ));
    assert!(cb.msl.contains("pf_tess_triangles") && !cb.msl.contains("pf_tess_points"));
    assert!(cb.msl.contains("pf_ht[256u]") && cb.msl.contains("threadgroup PFPattern pf_pat;"));
    // Single-patch compact compat layout remains directly requestable as a fallback.
    let (mut shs, mut sds) = (chs.clone(), cds.clone());
    shs.metal_function_name = Some("pf_tess_object_c8x64_v1".into());
    sds.metal_function_name = Some("pf_tess_domain_c8x64_v1".into());
    assert!(matches!(
        emit(QUAD_HS, &shs).unwrap().reflection.info,
        StageInfo::Hull {
            max_patches_per_object_threadgroup: 1,
            static_payload_size: 0,
            payload_size_per_patch: 816,
            ..
        }
    ));
    let _ = emit(QUAD_DS, &sds).unwrap();
    // Routed raster, GS, and isolines stay on the full ABI in compat mode.
    for group in [
        tess::check_link(LAYER_VS, LAYER_HS, LAYER_DS, None, Some(LAYER_PS)).unwrap(),
        tess::check_link(VS, HS, DS, Some(GS), None).unwrap(),
        tess::check_link(VS, LINE_HS, LINE_DS, None, None).unwrap(),
    ] {
        let (h, d) = group.native_compat_pair_options();
        assert_eq!(h.metal_function_name, full(ShaderStage::Hull));
        assert_eq!(d.metal_function_name, full(ShaderStage::Domain));
    }
    // Larger comparison patch still fits a 64x32 compact compat layout (or full if >64 rows).
    let cmp = tess::check_link(CMP_VS, CMP_HS, CMP_DS, None, None).unwrap();
    let (mh, md) = cmp.native_compat_pair_options();
    assert!(matches!(
        (mh.metal_function_name.as_deref(), md.metal_function_name.as_deref()),
        (Some("pf_tess_object_c64x32p4_v1"), Some("pf_tess_domain_c64x32p4_v1"))
            | (Some("pf_tess_object_c64x32_v1"), Some("pf_tess_domain_c64x32_v1"))
            | (Some(tess::OBJECT_ENTRY), Some(tess::DOMAIN_ENTRY))
    ));
}
