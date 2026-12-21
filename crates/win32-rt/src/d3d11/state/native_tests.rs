//! Exercise the actual D3D11 roots and the slot calculation used at PSO creation.
//! These tests inspect declarations only. The Windows guest covers GPU execution.

use super::*;
use d3d12_metal::metal::pipeline::{ComputeAccess, ComputeBind};
use dxil_metal::{dxbc::build_container, ShaderProducer, ShaderReflection, ShaderStage, StageInfo};

fn tokens(version: u32, body: &[u32]) -> Vec<u8> {
    let bytes: Vec<_> = [version, body.len() as u32 + 2]
        .iter()
        .chain(body)
        .flat_map(|w| w.to_le_bytes())
        .collect();
    build_container(&[(*b"SHEX", &bytes)])
}

fn native() -> CompiledShader {
    let stage = ShaderStage::Fragment;
    CompiledShader {
        producer: ShaderProducer::NativeDxbc,
        native_bindings: Some(dxil_metal::native::NativeBindings::Dxbc(vec![])),
        stage,
        key: 0,
        metallib: vec![],
        function_name: "main".into(),
        reflection: ShaderReflection {
            stage,
            function_name: "main".into(),
            info: StageInfo::None,
            resources: vec![],
            function_constants: vec![],
            needs_function_constants: false,
            json: String::new(),
        },
    }
}

#[test]
fn original_pixel_ranges_match_canonical_root_and_ignore_msc_locations() {
    #[rustfmt::skip]
    let bytes = tokens(0x50, &[
        0x04000059, 0x00208e46, 13, 4,  // b13
        0x0300005a, 0x00106000, 15,     // s15
        0x030000a1, 0x00107000, 0,      // t0
        0x030000a1, 0x00107000, 127,    // t127
        0x0300009d, 0x0011e000, 7,      // u7
        0x0100003e,
    ]);
    let mut sh = native();
    for json in ["", r#"{"UsedResources":[],"ResourceUsages":0}"#] {
        sh.reflection.json = json.into();
        assert_eq!(
            StageUsage::from_compiled_shader(&sh, 2, 3, PS_RES_TABLE_LEN, true),
            StageUsage::full(PS_RES_TABLE_LEN, true)
        );
        let usage = StageUsage::for_stage(&sh, &bytes, "ps", 2, true).unwrap();
        assert_eq!(
            usage,
            StageUsage {
                cbv_mask: 1 << 13,
                srv_mask: (1 << 127) | 1,
                uav_mask: 1 << 7,
                samp_mask: 1 << 15,
                res_table_len: 150,
                samp_table_len: 16,
            }
        );
    }
    let root = build_graphics_root_signature();
    let access = ComputeAccess::for_stage_shader(&bytes, &root, &sh, false);
    let ps = |slot: u64| ComputeBind::TableEntry {
        param: 2,
        byte_offset: 24 * slot,
    };
    assert_eq!(access.read_slots, Some(vec![ps(13), ps(14), ps(141)]));
    assert_eq!(access.uav_slots, Some(vec![ps(149)]));
}

#[test]
fn unknown_fills_tables_but_a_readable_empty_shader_uses_none() {
    let usage = |bytes: &[u8]| StageUsage::for_stage(&native(), bytes, "vs", 0, false).unwrap();
    let empty = tokens(0x10050, &[0x0100003e]);
    assert_eq!(usage(&empty), StageUsage::EMPTY);
    let mut untyped = native();
    untyped.native_bindings = None;
    assert_eq!(
        StageUsage::for_stage(&untyped, &empty, "vs", 0, false).unwrap(),
        StageUsage::full(VS_RES_TABLE_LEN, false)
    );
    let truncated = tokens(0x10050, &[0x030000a1, 0x00107000]);
    assert_eq!(usage(&truncated), StageUsage::full(VS_RES_TABLE_LEN, false));
    let signature_only = build_container(&[(*b"ISGN", &[0, 0, 0, 0, 8, 0, 0, 0])]);
    assert_eq!(
        usage(&signature_only),
        StageUsage::full(VS_RES_TABLE_LEN, false)
    );
}

#[test]
fn ranges_are_inclusive_and_unrepresentable_registers_fail() {
    let array = |lo, hi, space| {
        tokens(
            0x51,
            &[0x060000a1, 0x00307000, 0, lo, hi, space, 0x0100003e],
        )
    };
    let usage = |bytes: &[u8]| StageUsage::for_stage(&native(), bytes, "ps", 2, true);
    let small = usage(&array(3, 5, 0)).unwrap();
    assert_eq!(small.srv_mask, 0b111000);
    assert_eq!(small.res_table_len, RS_CBV_COUNT + 6);
    assert!(usage(&array(3, 5, 1)).unwrap_err().contains("space 1"));
    assert!(usage(&array(127, 128, 0))
        .unwrap_err()
        .contains("128 t slots"));
    assert!(usage(&array(0, u32::MAX, 0)).is_err());
    let vs_uav = tokens(0x10050, &[0x0300009d, 0x0011e000, 0, 0x0100003e]);
    assert!(StageUsage::for_stage(&native(), &vs_uav, "vs", 0, false)
        .unwrap_err()
        .contains("0 u slots"));
}

#[test]
fn sparse_compute_slots_cover_only_the_declared_registers() {
    #[rustfmt::skip]
    let bytes = tokens(0x50050, &[
        0x04000059, 0x00208e46, 2, 1, 0x030000a1, 0x00107000, 3,
        0x0300009d, 0x0011e000, 1, 0x0400009b, 4, 1, 1, 0x0100003e,
    ]);
    assert_eq!(
        StageUsage::from_declarations(&native(), &bytes, CS_RES_TABLE_LEN, true).unwrap(),
        StageUsage {
            cbv_mask: 4,
            srv_mask: 8,
            uav_mask: 2,
            res_table_len: 144,
            ..StageUsage::EMPTY
        }
    );
    let root = build_compute_root_signature();
    let access = ComputeAccess::from_dxil(&bytes, &root);
    let cs = |slot: u64| ComputeBind::TableEntry {
        param: 0,
        byte_offset: 24 * slot,
    };
    assert_eq!(access.read_slots, Some(vec![cs(2), cs(17)]));
    assert_eq!(access.uav_slots, Some(vec![cs(143)]));
}

#[test]
fn a_persisted_native_read_forbids_an_empty_descriptor_table() {
    use dxil_metal::{
        native::NativeBindings,
        native_dxbc::{Binding, Location, Resource},
    };
    let mut sh = native();
    sh.native_bindings = Some(NativeBindings::Dxbc(vec![Binding {
        counter: false,
        comparison: false,
        atomic: false,
        filter_samplers: None,
        class: DescriptorRangeType::Cbv,
        register: 0,
        resource: Resource::ConstantBuffer { vectors: 1 },
        location: Location::Table {
            offset: 16,
            index: 0,
        },
        read: true,
        write: false,
    }]));
    let empty = tokens(0x50, &[0x0100003e]);
    assert_eq!(
        StageUsage::for_stage(&sh, &empty, "ps", 2, true).unwrap(),
        StageUsage::full(PS_RES_TABLE_LEN, true)
    );
    let declared = tokens(0x50, &[0x04000059, 0x00208e46, 0, 1, 0x0100003e]);
    assert_eq!(
        StageUsage::for_stage(&sh, &declared, "ps", 2, true).unwrap(),
        StageUsage {
            cbv_mask: 1,
            res_table_len: 1,
            ..StageUsage::EMPTY
        }
    );
}
