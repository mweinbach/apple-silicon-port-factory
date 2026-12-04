use super::*;
use crate::dxbc::{Container, FOURCC_SFI0};

const LEGACY_HANDLES: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/rov.ps.dxil");
const LATE: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/ordered_Late.ps.dxil");
const EARLY: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/ordered_Early.ps.dxil");
const HEAP: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/ordered_Heap.ps.dxil");
const WORDS: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/ordered_Words.ps.dxil");

fn constants() -> Param {
    Param::Constants {
        shader_register: 0,
        register_space: 0,
        num_32bit_values: 2,
    }
}

fn words_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        constants(),
        Param::DescriptorTable(vec![range(Class::Uav, 1, 2, 2), range(Class::Uav, 6, 1, 7)]),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ])
}

#[test]
fn declares_order_on_resources_in_the_fragment_argument_tree() {
    let opts = CompileOptions::default();
    let rs = root(vec![Param::DescriptorTable(vec![range(
        Class::Uav,
        0,
        1,
        2,
    )])]);
    let t = translate(&CompileRequest::new(LEGACY_HANDLES, Some(&rs), &opts)).unwrap();
    assert!(t.access[0].raster_ordered);
    assert!(t.msl.contains("pf_ordered_root->b0->d2[0u]"));
    assert!(t.msl.contains("tex [[raster_order_group(0)]]"));
    assert!(!t.msl.contains("early_fragment_tests"));

    let rs = root(vec![
        constants(),
        Param::DescriptorTable(vec![range(Class::Uav, 3, 3, 2)]),
    ]);
    for (bytes, early) in [(LATE, false), (EARLY, true)] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            assert!(t
                .access
                .iter()
                .all(|a| a.raster_ordered && a.needs_texture_read_write(&t.access)));
            assert!(t.msl.contains("PFOrderedTexture<uint> d2[2]"));
            assert!(t.msl.contains("PFOrderedTexture<float> d4[1]"));
            assert!(t.msl.contains("pf_ordered_root->b8->d2[0u + (v"));
            assert!(t.msl.contains("pf_ordered_root->b8->d2[0u]"));
            assert!(t.msl.contains("pf_ordered_root->b8->d2[1u]"));
            assert!(t.msl.contains(" - 3u)]"));
            assert_eq!(t.msl.contains("early_fragment_tests"), early);
            assert!(t.msl.contains("discard_fragment()"));
            assert!(!t.msl.contains("reinterpret_cast<constant PFTable<"));
        }
    }
}

#[test]
fn contradictory_module_flags_and_emulated_order_fail_closed() {
    use super::super::raster_order::{check_profile, SHADER_FLAG};
    let ir = imported(LATE);
    let mut c = Container::parse(LATE).unwrap();
    let p = c.program().unwrap();
    check_profile(&ir, p, &c, SHADER_FLAG).unwrap();
    assert!(matches!(
        check_profile(&ir, p, &c, 0),
        Err(Error::Invalid(_))
    ));
    c.parts
        .iter_mut()
        .find(|p| p.fourcc == FOURCC_SFI0)
        .unwrap()
        .data = &[0; 8];
    assert!(matches!(
        check_profile(&ir, p, &c, SHADER_FLAG),
        Err(Error::Invalid(_))
    ));
    c.parts.retain(|p| p.fourcc != FOURCC_SFI0);
    check_profile(&ir, p, &c, SHADER_FLAG).unwrap();

    let rs = root(vec![constants()]);
    let opts = CompileOptions {
        geometry_tessellation_emulation: true,
        ..Default::default()
    };
    let err = translate(&CompileRequest::new(HEAP, Some(&rs), &opts)).unwrap_err();
    assert!(err.is_unsupported() && err.to_string().contains("emulated pre-raster"));
}

#[test]
fn direct_annotations_survive_absent_feature_flags_and_root_specialization() {
    for (bytes, expected) in [(LATE, true), (HEAP, true), (SAMPLERS, false)] {
        let mut c = Container::parse(bytes).unwrap();
        if bytes == HEAP {
            // DXC omits the broad ROV flags when only direct handles need order.
            assert_eq!(c.feature_flags() & (1 << 12), 0);
        }
        assert_eq!(requires_raster_order(&c).unwrap(), expected);
        c.parts.retain(|p| p.fourcc != FOURCC_SFI0);
        assert_eq!(requires_raster_order(&c).unwrap(), expected);
    }
    let rs = root(vec![constants()]);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(HEAP, Some(&rs), &opts)).unwrap();
    assert!(t
        .msl
        .contains("constant PFOrderedHeap* pf_ordered_heap [[buffer(0)]]"));
    assert!(t.msl.contains("PFOrderedTexture<int> d5[2]"));
    assert!(t.msl.contains("PFOrderedBuffer d9[2]"));
    assert!(t.access.iter().any(|a| a.raster_ordered && a.nonuniform));
    assert!(t
        .access
        .iter()
        .any(|a| a.raster_ordered && a.root_index.is_some()));
    assert!(t
        .access
        .iter()
        .any(|a| !a.raster_ordered && a.class == Class::Cbv));
}

#[test]
fn typed_root_preserves_ordinary_siblings_and_never_invents_order() {
    let rs = words_root();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(WORDS, Some(&rs), &opts)).unwrap();
    assert!(t.msl.contains("device uint* b16 [[raster_order_group(0)]]"));
    assert!(t.msl.contains("PFOrderedBuffer d2[2]"));
    assert!(t.msl.contains("PFBuffer d7[1]"));
    assert!(t.msl.contains("pf_ordered_root->b0;"));
    assert!(t
        .access
        .iter()
        .any(|a| a.register == 6 && a.write && !a.raster_ordered));

    let mut ir = imported(WORDS);
    ir.resources
        .iter_mut()
        .find(|r| r.raster_ordered)
        .unwrap()
        .raster_ordered = false;
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(matches!(err, Error::Invalid(s) if s.contains("annotation")));
}

#[test]
fn decline_unproved_extent_shapes_and_order_domains() {
    let rs = root(vec![constants()]);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(HEAP, Some(&rs), &opts)).unwrap();
    let tex = t
        .access
        .iter()
        .find(|a| a.raster_ordered && a.nonuniform)
        .unwrap();
    for change in 0..8 {
        let mut bad = tex.clone();
        match change {
            0 => bad.count = None,
            1 => bad.count = Some(1_000_001),
            2 => bad.kind = ResourceKind::Texture2dArray { component: 5 },
            3 => bad.kind = ResourceKind::TypedBuffer { component: 5 },
            4 => bad.atomic = true,
            5 => bad.globally_coherent = true,
            6 => bad.counter = true,
            _ => {
                bad.kind = ResourceKind::Structured { stride: 0 };
                bad.texel_load = false;
            }
        }
        assert!(validate_ordered_bindings(&[bad])
            .unwrap_err()
            .is_unsupported());
    }
    let mut other = tex.clone();
    other.raster_ordered = false;
    assert!(validate_ordered_bindings(&[tex.clone(), other])
        .unwrap_err()
        .is_unsupported());
    // Each field fits individually. Nested arguments share one stage limit.
    let mut heap = tex.clone();
    heap.count = Some(600_000);
    let mut table = heap.clone();
    table.binding = Binding::Table {
        offset: 0,
        index: 0,
    };
    assert!(validate_ordered_bindings(&[heap, table])
        .unwrap_err()
        .to_string()
        .contains("stage limits"));
    let mut ir = imported(HEAP);
    ir.graphics.as_mut().unwrap().inputs[0].interpolation = "sample_perspective";
    let e = super::super::raster_order::Layout::check(&ir, &t.access)
        .err()
        .unwrap();
    assert!(e.is_unsupported() && e.to_string().contains("sample frequency"));
    ir.graphics = None;
    assert!(matches!(
        super::super::raster_order::Layout::check(&ir, &t.access),
        Err(Error::Invalid(_))
    ));
}

#[cfg(all(feature = "metal", target_os = "macos"))]
#[test]
#[ignore = "requires the macOS, iOS and iOS Simulator Metal 4 toolchains"]
fn offline_ordered_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let table = root(vec![
        constants(),
        Param::DescriptorTable(vec![range(Class::Uav, 3, 3, 2)]),
    ]);
    let cases = [
        (EARLY, table),
        (HEAP, root(vec![constants()])),
        (WORDS, words_root()),
    ];
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (bytes, rs) in &cases {
            let t = translate(&CompileRequest::new(bytes, Some(rs), &opts)).unwrap();
            let lib = tools
                .compile(&t.msl)
                .unwrap_or_else(|e| panic!("{target:?} {} {e}", t.source_entry));
            assert!(lib.starts_with(b"MTLB"));
        }
    }
}
