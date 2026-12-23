use super::dxil_hk::psv_resource_handle_kinds;
use super::*;
use dxil_metal::root_signature::{
    flags as rs_flags, DescriptorRange, DescriptorRangeType, RootDescriptor, RootDescriptorKind,
    RootParameter, RootParameterKind, RootSignatureDesc, RootSignatureVersion,
};

/// Builds a minimal valid DXBC container with an `SFI0` feature-flags part (`flags`).
fn fake_dxbc_with_sfi0(flags: u64) -> Vec<u8> {
    // Header (32 bytes): "DXBC" (4) + digest (16) + ver (4) + total_size (4) + part_count (4)
    // Part offset table (4 bytes): [36]
    // Part 0 (16 bytes): "SFI0" (4) + size=8 (4) + flags (8)
    let total_size: u32 = 32 + 4 + 16;
    let mut b = Vec::with_capacity(total_size as usize);
    b.extend_from_slice(b"DXBC");
    b.extend_from_slice(&[0u8; 16]);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&total_size.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&36u32.to_le_bytes());
    b.extend_from_slice(b"SFI0");
    b.extend_from_slice(&8u32.to_le_bytes());
    b.extend_from_slice(&flags.to_le_bytes());
    let sum = dxil_metal::hash::dxbc_checksum(&b[20..]);
    b[4..20].copy_from_slice(&sum);
    b
}

fn northlight_like_root_sig_with(with_static_sampler: bool) -> Arc<RootSignature> {
    // Mirrors AW2's compute GRS shape (`fillLightBufferDirectLightCS` / `transformCS`):
    // param 0: table [CBV b0..b9 (0..10), SRV t0..t50 (10..61), UAV u0..unbounded (61..)]
    // param 1: 32-bit inline root constants (b10)
    // param 2: root CBV (b11)
    // param 3: unbounded SRV table space1 (t0..unbounded)
    RootSignature::new(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    DescriptorRange {
                        range_type: DescriptorRangeType::Cbv,
                        num_descriptors: 10,
                        base_shader_register: 0,
                        register_space: 0,
                        flags: 0,
                        offset_in_descriptors_from_table_start: 0,
                    },
                    DescriptorRange {
                        range_type: DescriptorRangeType::Srv,
                        num_descriptors: 51,
                        base_shader_register: 0,
                        register_space: 0,
                        flags: 0,
                        offset_in_descriptors_from_table_start: 10,
                    },
                    DescriptorRange {
                        range_type: DescriptorRangeType::Uav,
                        num_descriptors: rs_flags::UNBOUNDED,
                        base_shader_register: 0,
                        register_space: 0,
                        flags: 0,
                        offset_in_descriptors_from_table_start: 61,
                    },
                ]),
                visibility: 0,
            },
            RootParameter {
                kind: RootParameterKind::Constants {
                    shader_register: 10,
                    register_space: 0,
                    num_32bit_values: 4,
                },
                visibility: 0,
            },
            RootParameter {
                kind: RootParameterKind::Descriptor(
                    RootDescriptorKind::Cbv,
                    RootDescriptor {
                        shader_register: 11,
                        register_space: 0,
                        flags: 0,
                    },
                ),
                visibility: 0,
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                    range_type: DescriptorRangeType::Srv,
                    num_descriptors: rs_flags::UNBOUNDED,
                    base_shader_register: 0,
                    register_space: 1,
                    flags: 0,
                    offset_in_descriptors_from_table_start: 0,
                }]),
                visibility: 0,
            },
        ],
        static_samplers: if with_static_sampler {
            vec![dxil_metal::root_signature::StaticSampler::default()]
        } else {
            Vec::new()
        },
        flags: 0,
    })
    .unwrap()
}

#[test]
fn msc_compute_access_resolves_bounded_tables_and_enforces_heap_and_cbv_guards() {
    if std::env::var_os("AW2_MSC_COMPUTE_ACCESS").is_none() {
        assert!(!msc_compute_access(), "AW2_MSC_COMPUTE_ACCESS must default OFF");
    }
    let rs = northlight_like_root_sig_with(false);
    let dxil_no_heap = fake_dxbc_with_sfi0(0);

    // 1) `fillLightBufferDirectLightCS`-shaped shader: unbounded UAV/SRV tables in RS,
    //    all `"UsedResources"` entries have `tableLength: 1` (`ResourceUsages = 26`).
    let json_fill = r#"{
        "Features": 0,
        "ResourceUsages": 26,
        "UsedResources": [
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 10},
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 61},
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 62},
            {"bindingIndex": 1, "isInGRS": true, "tableLength": 1, "tableStartIndex": 4294967295},
            {"bindingIndex": 2, "isInGRS": true, "tableLength": 1, "tableStartIndex": 4294967295},
            {"bindingIndex": 3, "isInGRS": true, "tableLength": 1, "tableStartIndex": 6}
        ]
    }"#;
    let parsed = msc_used_resources(json_fill).unwrap();
    assert_eq!(parsed.len(), 6);
    let acc_fill = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs,
        json_fill,
        Some(26),
    );
    assert!(acc_fill.msc_refined);
    assert_eq!(
        acc_fill.uav_slots,
        Some(vec![
            ComputeBind::TableEntry { param: 0, byte_offset: 61 * 24 },
            ComputeBind::TableEntry { param: 0, byte_offset: 62 * 24 },
        ])
    );
    assert_eq!(
        acc_fill.read_slots,
        Some(vec![
            ComputeBind::TableEntry { param: 0, byte_offset: 10 * 24 },
            ComputeBind::RootVa { param: 2 },
            ComputeBind::TableEntry { param: 3, byte_offset: 6 * 24 },
        ])
    );
    assert_eq!(acc_fill.uav_classes, READS_TEX);
    assert_eq!(acc_fill.read_classes, READS_TEX | READS_BUF);
    assert!(!acc_fill.heap_indexed_or_unknown);

    // 2) `transformCS`-shaped shader: bounded UAV (`61`) + unbounded buffer SRV (`param 3`), `RU = 6`.
    let json_skin = r#"{
        "Features": 0,
        "ResourceUsages": 6,
        "UsedResources": [
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 13},
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 61},
            {"bindingIndex": 2, "isInGRS": true, "tableLength": 1, "tableStartIndex": 4294967295},
            {"bindingIndex": 3, "isInGRS": true, "tableLength": 4294967295, "tableStartIndex": 0}
        ]
    }"#;
    let acc_skin = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs,
        json_skin,
        Some(6),
    );
    assert!(acc_skin.msc_refined);
    assert_eq!(
        acc_skin.uav_slots,
        Some(vec![ComputeBind::TableEntry { param: 0, byte_offset: 61 * 24 }])
    );
    assert_eq!(acc_skin.read_slots, None);
    assert_eq!(
        acc_skin.bounded_read_slots,
        vec![
            ComputeBind::TableEntry { param: 0, byte_offset: 13 * 24 },
            ComputeBind::RootVa { param: 2 },
        ]
    );
    assert_eq!(acc_skin.unbounded_srv_classes, READS_BUF);
    assert!(!acc_skin.touches_textures);
    assert_eq!(acc_skin.uav_classes, READS_BUF);
    assert_eq!(acc_skin.read_classes, READS_BUF);

    // 3) SM 6.6 `RESOURCE_HEAP_INDEXING` (`1 << 25`): MUST reject Fix 1 (`uav_slots == None`
    //    when UAVs exist) while still refining `uav_classes` via Fix 2 (`RU = 16` -> `READS_TEX`).
    let dxil_heap = fake_dxbc_with_sfi0(1u64 << 25);
    let acc_heap = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_heap,
        &rs,
        json_fill,
        Some(16),
    );
    assert!(!acc_heap.msc_refined);
    assert_eq!(acc_heap.uav_slots, None);
    assert_eq!(acc_heap.read_slots, None);
    assert_eq!(acc_heap.uav_classes, READS_TEX);
    assert_eq!(acc_heap.read_classes, READS_TEX | READS_BUF);

    // 4) `isInGRS == false`: rejects Fix 1 (`read_slots == None`), while `RU = 8` (`TextureRead` only,
    //    zero UAVs) proves `uav_slots == Some(vec![])` and `uav_classes == 0`.
    let json_non_grs = r#"{
        "ResourceUsages": 8,
        "UsedResources": [
            {"bindingIndex": 0, "isInGRS": false, "tableLength": 1, "tableStartIndex": 10}
        ]
    }"#;
    let acc_non_grs = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs,
        json_non_grs,
        Some(8),
    );
    assert_eq!(acc_non_grs.read_slots, None);
    assert_eq!(acc_non_grs.uav_slots, Some(Vec::new()));
    assert_eq!(acc_non_grs.uav_classes, 0);

    // 5) CBV-only `ResourceUsages == 0` soundness: root CBV (`param 2`) keeps `READS_BUF` in
    //    `read_classes`, whereas inline 32-bit root constants (`param 1`) alone have `read_classes == 0`.
    let json_root_cbv = r#"{
        "ResourceUsages": 0,
        "UsedResources": [
            {"bindingIndex": 2, "isInGRS": true, "tableLength": 1, "tableStartIndex": 4294967295}
        ]
    }"#;
    let acc_cbv = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs,
        json_root_cbv,
        Some(0),
    );
    assert_eq!(acc_cbv.uav_classes, 0);
    assert_eq!(acc_cbv.read_classes, READS_BUF, "root CBV resource must retain READS_BUF");

    let json_inline_const = r#"{
        "ResourceUsages": 0,
        "UsedResources": [
            {"bindingIndex": 1, "isInGRS": true, "tableLength": 1, "tableStartIndex": 4294967295}
        ]
    }"#;
    let acc_const = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs,
        json_inline_const,
        Some(0),
    );
    assert_eq!(acc_const.uav_classes, 0);
    assert_eq!(acc_const.read_classes, 0);

    // 6) Static-sampler TLAB slot (`bindingIndex == parameters.len() == 4`):
    //    rejected when `static_samplers` is empty, accepted as stateless sampler table when non-empty.
    let json_static_smp = r#"{
        "ResourceUsages": 12,
        "UsedResources": [
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 61},
            {"bindingIndex": 4, "isInGRS": true, "tableLength": 1, "tableStartIndex": 0}
        ]
    }"#;
    let acc_no_smp = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs,
        json_static_smp,
        Some(12),
    );
    assert!(!acc_no_smp.msc_refined);
    assert_eq!(acc_no_smp.uav_slots, None);

    let rs_with_smp = northlight_like_root_sig_with(true);
    let acc_with_smp = ComputeAccess::refine_with_msc(
        ComputeAccess::opaque(),
        &dxil_no_heap,
        &rs_with_smp,
        json_static_smp,
        Some(12),
    );
    assert!(acc_with_smp.msc_refined);
    assert_eq!(
        acc_with_smp.uav_slots,
        Some(vec![ComputeBind::TableEntry { param: 0, byte_offset: 61 * 24 }])
    );
    assert_eq!(acc_with_smp.read_slots, Some(Vec::new()));
}

#[test]
fn g40_air_no_res_heap_and_stage_usage_refinement() {
    if std::env::var_os("AW2_MSC_STAGE_USAGE").is_none() {
        assert!(!msc_stage_usage(), "AW2_MSC_STAGE_USAGE must default OFF");
    }
    if std::env::var_os("AW2_AIR_NO_RES_HEAP").is_none() {
        assert!(!air_no_res_heap(), "AW2_AIR_NO_RES_HEAP must default OFF");
    }

    let build_mock_metallib = |magic: &[u8; 4],
                               include_rbuf: bool,
                               unused_byte: u8,
                               loc_idx: u32,
                               dup_name: bool|
     -> Vec<u8> {
        let mut m = Vec::new();
        m.extend_from_slice(magic);
        m.extend_from_slice(&[0u8; 32]);
        if include_rbuf {
            m.extend_from_slice(b"RBUF");
            m.extend_from_slice(&[0u8; 16]);
        }
        m.extend_from_slice(&[0x01, 0x02, unused_byte]);
        m.extend_from_slice(&loc_idx.to_le_bytes());
        m.extend_from_slice(&1u32.to_le_bytes());
        m.extend_from_slice(&0x1234_5678u32.to_le_bytes()); // vtable soffset_t
        m.extend_from_slice(&8u32.to_le_bytes());
        m.extend_from_slice(&4u32.to_le_bytes());
        m.extend_from_slice(&23u32.to_le_bytes());
        m.extend_from_slice(b"struct.res_desc_heap_ab\0");
        if dup_name {
            m.extend_from_slice(b"struct.res_desc_heap_ab\0");
        }
        m
    };

    assert!(metallib_res_desc_heap_unused(&build_mock_metallib(b"MTLB", true, 1, 0, false)));
    assert!(
        !metallib_res_desc_heap_unused(&build_mock_metallib(b"MTLB", true, 0, 0, false)),
        "unused==0 (active ResourceDescriptorHeap) MUST fail closed"
    );
    assert!(
        !metallib_res_desc_heap_unused(&build_mock_metallib(b"MTLB", true, 1, 2, false)),
        "unexpected location_index MUST fail closed"
    );
    assert!(
        !metallib_res_desc_heap_unused(&build_mock_metallib(b"XXXX", true, 1, 0, false)),
        "non-MTLB magic MUST fail closed"
    );
    assert!(
        !metallib_res_desc_heap_unused(&build_mock_metallib(b"MTLB", false, 1, 0, false)),
        "missing RBUF section MUST fail closed"
    );
    assert!(
        !metallib_res_desc_heap_unused(&build_mock_metallib(b"MTLB", true, 1, 0, true)),
        "duplicate res_desc_heap_ab symbol MUST fail closed"
    );
    // Multiple `RBUF` magic bytes earlier in payload: backwards scan must pick the last `RBUF`
    // and Horspool search must still locate the single `struct.res_desc_heap_ab\0` accurately.
    let mut multi_rbuf = build_mock_metallib(b"MTLB", true, 1, 0, false);
    multi_rbuf.splice(8..12, *b"RBUF");
    assert!(
        metallib_res_desc_heap_unused(&multi_rbuf),
        "earlier spurious RBUF bytes before real RBUF section must still parse cleanly"
    );
    assert!(
        !metallib_res_desc_heap_unused(b"MTLB"),
        "truncated metallib must fail closed without panicking"
    );

    // `metallib_uses_rov_uniform`: distinguishes active ROV `uniform_frag` (no `unused=1`)
    // from non-ROV fragment shaders (`unused=1` in RBUF FlatBuffer) and malformed blobs.
    let build_mock_rov = |magic: &[u8; 4], with_rbuf: bool, unused: bool, loc: u32| -> Vec<u8> {
        let mut m = Vec::new();
        m.extend_from_slice(magic);
        m.extend_from_slice(&[0u8; 24]);
        if with_rbuf {
            m.extend_from_slice(b"RBUF");
            m.extend_from_slice(&[0u8; 16]);
            if unused {
                m.extend_from_slice(&[0x01, 0x02, 0x01]);
            } else {
                m.extend_from_slice(&[0x00, 0x01, 0x02]);
            }
            m.extend_from_slice(&loc.to_le_bytes()); // location_index
            m.extend_from_slice(&1u32.to_le_bytes()); // location_count
            m.extend_from_slice(&[0u8; 20]); // struct size/align/offsets
            m.extend_from_slice(&12u32.to_le_bytes()); // strlen("uniform_frag")
            m.extend_from_slice(b"uniform_frag\0");
        }
        m
    };
    assert!(
        metallib_uses_rov_uniform(&build_mock_rov(b"MTLB", true, false, 5)),
        "active uniform_frag at buffer(5) must be detected as ROV"
    );
    assert!(
        !metallib_uses_rov_uniform(&build_mock_rov(b"MTLB", true, true, 5)),
        "unused=1 uniform_frag must not be flagged as ROV"
    );
    assert!(
        !metallib_uses_rov_uniform(&build_mock_rov(b"MTLB", true, false, 2)),
        "wrong location_index must fail closed"
    );
    assert!(
        !metallib_uses_rov_uniform(&build_mock_rov(b"XXXX", true, false, 5)),
        "non-MTLB magic must fail closed"
    );
    assert!(
        !metallib_uses_rov_uniform(&build_mock_rov(b"MTLB", false, false, 5)),
        "missing RBUF must fail closed"
    );
    assert!(!metallib_uses_rov_uniform(b"MTLB"));

    let rs = northlight_like_root_sig_with(false);
    let dxil_heap = fake_dxbc_with_sfi0(1u64 << 25);
    let json_tex_cs = r#"{
        "Features": 0,
        "ResourceUsages": 24,
        "UsedResources": [
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 10},
            {"bindingIndex": 0, "isInGRS": true, "tableLength": 1, "tableStartIndex": 61},
            {"bindingIndex": 2, "isInGRS": true, "tableLength": 1, "tableStartIndex": 4294967295}
        ]
    }"#;

    // Stage B (`enable_used_resources = false`): class masks narrow (`uav_srv_classes == READS_TEX`)
    // while `read_classes` preserves `READS_BUF` for root CBV and `uav_slots` stays `None` on SM 6.6.
    let acc_stage_b = ComputeAccess::refine_with_msc_full(
        ComputeAccess::opaque(),
        &dxil_heap,
        &rs,
        json_tex_cs,
        Some(24),
        false,
        false,
    );
    assert_eq!(acc_stage_b.uav_slots, None);
    assert_eq!(acc_stage_b.uav_classes, READS_TEX);
    assert_eq!(
        acc_stage_b.uav_srv_classes, READS_TEX,
        "uav_srv_classes must exclude CBV-only READS_BUF"
    );
    assert_eq!(
        acc_stage_b.read_classes,
        READS_TEX | READS_BUF,
        "read_classes must retain READS_BUF for CBV"
    );

    // Stage D (`enable_used_resources = true, ignore_heap_flag = true`): SM 6.6 `SFI0`
    // `RESOURCE_HEAP_INDEXING` is bypassed when AIR proves `res_desc_heap_ab` is unused!
    let acc_stage_d = ComputeAccess::refine_with_msc_full(
        ComputeAccess::opaque(),
        &dxil_heap,
        &rs,
        json_tex_cs,
        Some(24),
        true,
        true,
    );
    assert!(acc_stage_d.msc_refined);
    assert_eq!(
        acc_stage_d.uav_slots,
        Some(vec![ComputeBind::TableEntry { param: 0, byte_offset: 61 * 24 }])
    );
    assert_eq!(
        acc_stage_d.read_slots,
        Some(vec![
            ComputeBind::TableEntry { param: 0, byte_offset: 10 * 24 },
            ComputeBind::RootVa { param: 2 },
        ])
    );
    assert_eq!(acc_stage_d.uav_classes, READS_TEX);
    assert_eq!(acc_stage_d.uav_srv_classes, READS_TEX);
    assert_eq!(acc_stage_d.read_classes, READS_TEX | READS_BUF);
    assert_eq!(acc_stage_d.msc_exact_classes, READS_TEX | READS_BUF);
}

#[test]
fn g42_msc_gfx_cbv_and_cs_msc_exact_classes_distinguish_inline_constants_from_buffer_cbvs() {
    use dxil_metal::root_signature::{
        flags as rs_flags, DescriptorRange, DescriptorRangeType, RootDescriptor,
        RootDescriptorKind, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
        RootSignatureVersion,
    };

    // Root signature with inline constants at b0 (param 0 -> bindingIndex 0),
    // root CBV at b1 (param 1 -> bindingIndex 1), and SRV/UAV table at param 2 (bindingIndex 2).
    let rs = RootSignature::new(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![
            RootParameter {
                kind: RootParameterKind::Constants {
                    shader_register: 0,
                    register_space: 0,
                    num_32bit_values: 4,
                },
                visibility: 0,
            },
            RootParameter {
                kind: RootParameterKind::Descriptor(
                    RootDescriptorKind::Cbv,
                    RootDescriptor {
                        shader_register: 1,
                        register_space: 0,
                        flags: 0,
                    },
                ),
                visibility: 0,
            },
            RootParameter {
                kind: RootParameterKind::DescriptorTable(vec![
                    DescriptorRange {
                        range_type: DescriptorRangeType::Srv,
                        num_descriptors: rs_flags::UNBOUNDED,
                        base_shader_register: 0,
                        register_space: 0,
                        flags: 0,
                        offset_in_descriptors_from_table_start: 0,
                    },
                    DescriptorRange {
                        range_type: DescriptorRangeType::Cbv,
                        num_descriptors: 2,
                        base_shader_register: 2,
                        register_space: 0,
                        flags: 0,
                        offset_in_descriptors_from_table_start: 16,
                    },
                ]),
                visibility: 0,
            },
        ],
        static_samplers: Vec::new(),
        flags: rs_flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
    })
    .unwrap();

    let make_mtlb = |unused: u8| -> Vec<u8> {
        let mut m = Vec::new();
        m.extend_from_slice(b"MTLB");
        m.extend_from_slice(&[0u8; 32]);
        m.extend_from_slice(b"RBUF");
        m.extend_from_slice(&[0u8; 16]);
        m.extend_from_slice(&[0x01, 0x02, unused]);
        m.extend_from_slice(&0u32.to_le_bytes());
        m.extend_from_slice(&1u32.to_le_bytes());
        m.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        m.extend_from_slice(&8u32.to_le_bytes());
        m.extend_from_slice(&4u32.to_le_bytes());
        m.extend_from_slice(&23u32.to_le_bytes());
        m.extend_from_slice(b"struct.res_desc_heap_ab\0");
        m
    };
    let mtlb_unused = make_mtlb(1);
    let mtlb_active = make_mtlb(0);

    // 1) SM 6.6 shader touching ONLY inline constants at `bindingIndex: 0` + texture SRV (`tableStartIndex: 5`):
    //    `msc_stage_may_read_cbv_from_reflection` MUST return `Some(false)` when `res_desc_heap_ab` is unused
    //    (and `None` when active!), and `msc_exact_classes` MUST be `READS_TEX`!
    let json_inline_const_tex = r#"{"ResourceUsages":8,"UsedResources":[{"bindingIndex":0,"isInGRS":true,"tableLength":1,"tableStartIndex":0},{"bindingIndex":2,"isInGRS":true,"tableLength":1,"tableStartIndex":5}]}"#;
    assert_eq!(
        super::msc_stage_may_read_cbv_from_reflection(&mtlb_unused, json_inline_const_tex, &rs),
        Some(false),
        "inline root constants + texture SRV table must not report CBV buffer read"
    );
    assert_eq!(
        super::msc_stage_may_read_cbv_from_reflection(&mtlb_active, json_inline_const_tex, &rs),
        None,
        "active ResourceDescriptorHeap must fail closed (None)"
    );
    let dxil_heap = fake_dxbc_with_sfi0(1u64 << 25);
    assert_eq!(
        ComputeAccess::exact_classes_from_metallib(
            &mtlb_unused,
            json_inline_const_tex,
            8,
            true,
            &rs
        ),
        READS_TEX,
        "unused res_desc_heap_ab + inline constants must narrow msc_exact_classes to READS_TEX"
    );
    assert_eq!(
        ComputeAccess::exact_classes_from_metallib(
            &mtlb_active,
            json_inline_const_tex,
            8,
            true,
            &rs
        ),
        READS_TEX | READS_BUF,
        "active res_desc_heap_ab must fail closed and retain READS_BUF"
    );
    let mut init_tex = ComputeAccess::opaque();
    init_tex.msc_exact_classes = ComputeAccess::exact_classes_from_metallib(
        &mtlb_unused,
        json_inline_const_tex,
        8,
        true,
        &rs,
    );
    let acc_tex_only = ComputeAccess::refine_with_msc_full(
        init_tex,
        &dxil_heap,
        &rs,
        json_inline_const_tex,
        Some(8),
        false,
        false,
    );
    // Even with `enable_used_resources = false` (zero salt!), `msc_exact_classes` stays `READS_TEX` (`!READS_BUF`).
    assert_eq!(acc_tex_only.read_classes, READS_TEX | READS_BUF);
    assert_eq!(acc_tex_only.msc_exact_classes, READS_TEX);

    // 2) Shader touching root CBV at `bindingIndex: 1` -> `Some(true)` & `msc_exact_classes` includes `READS_BUF`.
    let json_root_cbv = r#"{"ResourceUsages":0,"UsedResources":[{"bindingIndex":1,"isInGRS":true,"tableLength":1,"tableStartIndex":4294967295}]}"#;
    assert_eq!(
        super::msc_stage_may_read_cbv_from_reflection(&mtlb_unused, json_root_cbv, &rs),
        Some(true)
    );
    let mut init_cbv = ComputeAccess::opaque();
    init_cbv.msc_exact_classes =
        ComputeAccess::exact_classes_from_metallib(&mtlb_unused, json_root_cbv, 0, true, &rs);
    let acc_root_cbv = ComputeAccess::refine_with_msc_full(
        init_cbv,
        &dxil_heap,
        &rs,
        json_root_cbv,
        Some(0),
        false,
        false,
    );
    assert_eq!(acc_root_cbv.msc_exact_classes, READS_BUF);

    // 3) Shader touching CBV descriptor table entry (`bindingIndex: 2`, `tableStartIndex: 17` inside `[16, 18)`) -> `Some(true)`.
    let json_tbl_cbv = r#"{"ResourceUsages":0,"UsedResources":[{"bindingIndex":2,"isInGRS":true,"tableLength":1,"tableStartIndex":17}]}"#;
    assert_eq!(
        super::msc_stage_may_read_cbv_from_reflection(&mtlb_unused, json_tbl_cbv, &rs),
        Some(true)
    );
}

fn build_synth_dxil_with_annotate(props: &[(u32, u32)], fn_names: &[&str]) -> Vec<u8> {
    #[derive(Default)]
    struct Tw {
        out: Vec<u8>,
        bit: usize,
    }
    impl Tw {
        fn put(&mut self, v: u64, n: u32) {
            for i in 0..n {
                if self.bit.is_multiple_of(8) {
                    self.out.push(0);
                }
                if (v >> i) & 1 == 1 {
                    *self.out.last_mut().unwrap() |= 1 << (self.bit % 8);
                }
                self.bit += 1;
            }
        }
        fn vbr(&mut self, mut v: u64, n: u32) {
            let hi = 1u64 << (n - 1);
            loop {
                if v < hi {
                    self.put(v, n);
                    return;
                }
                self.put((v & (hi - 1)) | hi, n);
                v >>= n - 1;
            }
        }
        fn align(&mut self) {
            while !self.bit.is_multiple_of(32) {
                self.put(0, 1);
            }
        }
        fn enter(&mut self, w: u32, id: u64, new_w: u32) -> usize {
            self.put(1, w);
            self.vbr(id, 8);
            self.vbr(new_w as u64, 4);
            self.align();
            let at = self.out.len();
            self.put(0, 32);
            at
        }
        fn end(&mut self, w: u32, len_at: usize) {
            self.put(0, w);
            self.align();
            let words = ((self.out.len() - len_at - 4) / 4) as u32;
            self.out[len_at..len_at + 4].copy_from_slice(&words.to_le_bytes());
        }
        fn rec(&mut self, w: u32, code: u64, ops: &[u64]) {
            self.put(3, w);
            self.vbr(code, 6);
            self.vbr(ops.len() as u64, 6);
            for &o in ops {
                self.vbr(o, 6);
            }
        }
    }

    let mut w = Tw::default();
    w.out.extend_from_slice(b"BC\xC0\xDE");
    w.bit = 32;
    let m_at = w.enter(2, 8, 4);

    // TYPE_BLOCK_NEW (17):
    // tid 0: void (2)
    // tid 1: i32 (7, [32])
    // tid 2: %dx.types.Handle (20, [0, ...])
    // tid 3: %dx.types.ResourceProperties (20, [0, 1, 1])
    // tid 4: void() (21, [0, 0])
    // tid 5: Handle(i32, Handle, ResourceProperties) (21, [0, 2, 1, 2, 3])
    let t_at = w.enter(4, 17, 4);
    w.rec(4, 1, &[6]);
    w.rec(4, 2, &[]);
    w.rec(4, 7, &[32]);
    let h_nm: Vec<u64> = b"dx.types.Handle".iter().map(|&c| c as u64).collect();
    w.rec(4, 19, &h_nm);
    w.rec(4, 20, &[0, 1]);
    let rp_nm: Vec<u64> = b"dx.types.ResourceProperties".iter().map(|&c| c as u64).collect();
    w.rec(4, 19, &rp_nm);
    w.rec(4, 20, &[0, 1, 1]);
    w.rec(4, 21, &[0, 0]);
    w.rec(4, 21, &[0, 2, 1, 2, 3]);
    w.end(4, t_at);

    // vid 0: entry `main` (isproto = 0, ty = 4)
    w.rec(4, 8, &[4, 0, 0, 0]);
    // vid 1..: declared handle-returning functions (isproto = 1, ty = 5)
    for _ in fn_names {
        w.rec(4, 8, &[5, 0, 1, 0]);
    }

    // VALUE_SYMTAB_BLOCK (14)
    let v_at = w.enter(4, 14, 4);
    let mut main_ops = vec![0u64];
    main_ops.extend(b"main".iter().map(|&c| c as u64));
    w.rec(4, 1, &main_ops);
    for (i, nm) in fn_names.iter().enumerate() {
        let mut ops = vec![(i + 1) as u64];
        ops.extend(nm.bytes().map(|c| c as u64));
        w.rec(4, 1, &ops);
    }
    w.end(4, v_at);

    // FUNCTION_BLOCK (12) for `main` with function-local CONSTANTS_BLOCK (11)
    let f_at = w.enter(4, 12, 4);
    w.rec(4, 1, &[1]); // DECLAREBLOCKS
    let c_at = w.enter(4, 11, 4);
    let base_vid = 1 + fn_names.len() as u64;
    w.rec(4, 1, &[1]); // SETTYPE i32
    for &(d0, d1) in props {
        w.rec(4, 4, &[(d0 as u64) << 1]);
        w.rec(4, 4, &[(d1 as u64) << 1]);
    }
    w.rec(4, 1, &[3]); // SETTYPE %dx.types.ResourceProperties
    for (k, _) in props.iter().enumerate() {
        let v0 = base_vid + (k as u64) * 2;
        let v1 = v0 + 1;
        w.rec(4, 7, &[v0, v1]); // CST_CODE_AGGREGATE
    }
    w.end(4, c_at);
    w.rec(4, 10, &[]); // RET void
    w.end(4, f_at);

    w.end(2, m_at);

    // Wrap bitcode in a DXIL part + DXBC container
    let bc = w.out;
    let mut dxil_part = Vec::with_capacity(24 + bc.len());
    dxil_part.extend_from_slice(&0x0005_0066u32.to_le_bytes()); // version (CS 6.6)
    dxil_part.extend_from_slice(&(((24 + bc.len()) / 4) as u32).to_le_bytes());
    dxil_part.extend_from_slice(b"DXIL");
    dxil_part.extend_from_slice(&0x0000_0106u32.to_le_bytes());
    dxil_part.extend_from_slice(&16u32.to_le_bytes()); // off from +8 -> 24
    dxil_part.extend_from_slice(&(bc.len() as u32).to_le_bytes());
    dxil_part.extend_from_slice(&bc);

    let total_size = (32 + 4 + 8 + dxil_part.len()) as u32;
    let mut dxbc = Vec::with_capacity(total_size as usize);
    dxbc.extend_from_slice(b"DXBC");
    dxbc.extend_from_slice(&[0u8; 16]);
    dxbc.extend_from_slice(&1u32.to_le_bytes());
    dxbc.extend_from_slice(&total_size.to_le_bytes());
    dxbc.extend_from_slice(&1u32.to_le_bytes());
    dxbc.extend_from_slice(&36u32.to_le_bytes());
    dxbc.extend_from_slice(b"DXIL");
    dxbc.extend_from_slice(&(dxil_part.len() as u32).to_le_bytes());
    dxbc.extend_from_slice(&dxil_part);
    let sum = dxil_metal::hash::dxbc_checksum(&dxbc[20..]);
    dxbc[4..20].copy_from_slice(&sum);
    dxbc
}

#[test]
fn g50_dxil_annotate_handle_kinds_flt_vs_int_and_fail_closed() {
    use super::super::resource::*;

    // 1) SM 6.6 shader with Texture2D<float4> SRV (kind=2, comp=F32=9),
    //    StructuredBuffer SRV (kind=12), and RWTexture3D<float4> UAV (kind=4 | (1<<12), comp=F32=9).
    let dxil_flt = build_synth_dxil_with_annotate(
        &[(2, 9), (12, 16), (4 | (1 << 12), 9)],
        &["dx.op.createHandleFromHeap", "dx.op.annotateHandle"],
    );
    let (srv_f, uav_f) = dxil_annotate_handle_kinds(&dxil_flt);
    assert_eq!(srv_f, HK_TEX2D_FLT | HK_STRUCT_BUF);
    assert_eq!(uav_f, HK_TEX3D_FLT);
    assert_eq!(srv_f & HK_TEX2D_INT, 0, "float Texture2D must not match uint Texture2D");
    assert_eq!(srv_f & HK_RAW_BUF, 0, "StructuredBuffer must not match RawBuffer");

    // 2) SM 6.6 shader with Texture2D<uint4> SRV (kind=2, comp=U32=5) and RWByteAddressBuffer UAV (kind=11 | (1<<12)).
    let dxil_int = build_synth_dxil_with_annotate(
        &[(2, 5), (11 | (1 << 12), 0)],
        &["dx.op.createHandleFromHeap", "dx.op.annotateHandle"],
    );
    let (srv_i, uav_i) = dxil_annotate_handle_kinds(&dxil_int);
    assert_eq!(srv_i, HK_TEX2D_INT);
    assert_eq!(uav_i, HK_RAW_BUF);
    assert_eq!(srv_i & HK_TEX2D_FLT, 0, "uint Texture2D must not match float Texture2D");

    // 3) Unknown handle-producing function fails closed to (HK_ALL, HK_ALL & !HK_CBV_BUF).
    let dxil_unknown = build_synth_dxil_with_annotate(
        &[(2, 9)],
        &["dx.op.annotateHandle", "dx.op.unknownMakeHandle"],
    );
    assert_eq!(
        dxil_annotate_handle_kinds(&dxil_unknown),
        (HK_ALL, HK_ALL & !HK_CBV_BUF),
        "unknown handle-returning intrinsic must fail closed"
    );
}

#[test]
fn g51_dxil_cst_data_undef_and_cache_hit_parity() {
    use super::super::resource::*;

    let mut raw = dxil_metal::dxbc::PsvResource {
        res_type: 4,
        space: 0,
        lower_bound: 0,
        upper_bound: u32::MAX,
        kind: 0,
    };
    assert_eq!(psv_resource_handle_kinds(&[raw]), (HK_RAW_BUF | HK_ACCEL_STRUCT, 0));
    raw.kind = 16;
    assert_eq!(psv_resource_handle_kinds(&[raw]), (HK_ACCEL_STRUCT, 0));

    // 1) `createHandleFromHeap` WITHOUT `annotateHandle` MUST fail closed (`None`).
    let dxil_unannotated = build_synth_dxil_with_annotate(&[], &["dx.op.createHandleFromHeap"]);
    assert_eq!(
        dxil_annotate_handle_kinds_opt(&dxil_unannotated),
        None,
        "SM 6.6 createHandleFromHeap without annotateHandle must fail closed"
    );

    assert_eq!(
        dxil_annotate_handle_kinds_opt(&build_synth_dxil_with_annotate(
            &[],
            &["dx.op.createHandleFromHeap", "dx.op.annotateHandle"],
        )),
        None,
        "an annotateHandle declaration alone cannot prove the set of resource kinds",
    );

    // 2) `CST_CODE_DATA = 22` + `VST_CODE_FNENTRY = 3` + multiple module `CONSTANTS_BLOCK`s
    //    must parse cleanly, whereas `CST_CODE_UNDEF = 3` on `%dx.types.ResourceProperties`
    //    must fail closed (`None`).
    let build_variant = |use_undef: bool| -> Vec<u8> {
        #[derive(Default)]
        struct Tw {
            out: Vec<u8>,
            bit: usize,
        }
        impl Tw {
            fn put(&mut self, v: u64, n: u32) {
                for i in 0..n {
                    if self.bit.is_multiple_of(8) {
                        self.out.push(0);
                    }
                    if (v >> i) & 1 == 1 {
                        *self.out.last_mut().unwrap() |= 1 << (self.bit % 8);
                    }
                    self.bit += 1;
                }
            }
            fn vbr(&mut self, mut v: u64, n: u32) {
                let hi = 1u64 << (n - 1);
                loop {
                    if v < hi {
                        self.put(v, n);
                        return;
                    }
                    self.put((v & (hi - 1)) | hi, n);
                    v >>= n - 1;
                }
            }
            fn align(&mut self) {
                while !self.bit.is_multiple_of(32) {
                    self.put(0, 1);
                }
            }
            fn enter(&mut self, w: u32, id: u64, new_w: u32) -> usize {
                self.put(1, w);
                self.vbr(id, 8);
                self.vbr(new_w as u64, 4);
                self.align();
                let at = self.out.len();
                self.put(0, 32);
                at
            }
            fn end(&mut self, w: u32, len_at: usize) {
                self.put(0, w);
                self.align();
                let words = ((self.out.len() - len_at - 4) / 4) as u32;
                self.out[len_at..len_at + 4].copy_from_slice(&words.to_le_bytes());
            }
            fn rec(&mut self, w: u32, code: u64, ops: &[u64]) {
                self.put(3, w);
                self.vbr(code, 6);
                self.vbr(ops.len() as u64, 6);
                for &o in ops {
                    self.vbr(o, 6);
                }
            }
        }

        let mut w = Tw::default();
        w.out.extend_from_slice(b"BC\xC0\xDE");
        w.bit = 32;
        let m_at = w.enter(2, 8, 4);

        let t_at = w.enter(4, 17, 4);
        w.rec(4, 1, &[6]);
        w.rec(4, 2, &[]);
        w.rec(4, 7, &[32]);
        let h_nm: Vec<u64> = b"dx.types.Handle".iter().map(|&c| c as u64).collect();
        w.rec(4, 19, &h_nm);
        w.rec(4, 20, &[0, 1]);
        let rp_nm: Vec<u64> =
            b"dx.types.ResourceProperties".iter().map(|&c| c as u64).collect();
        w.rec(4, 19, &rp_nm);
        w.rec(4, 20, &[0, 1, 1]);
        w.rec(4, 21, &[0, 0]);
        w.rec(4, 21, &[0, 2, 1, 2, 3]);
        w.end(4, t_at);

        w.rec(4, 8, &[4, 0, 0, 0]); // vid 0: main
        w.rec(4, 8, &[5, 0, 1, 0]); // vid 1: createHandleFromHeap
        w.rec(4, 8, &[5, 0, 1, 0]); // vid 2: annotateHandle

        let v_at = w.enter(4, 14, 4);
        w.rec(4, 2, &[1, b'b' as u64, b'b' as u64]); // BB ID 1 is independent of value ID 1.
        for (vid, nm) in [
            (0u64, "main"),
            (1, "dx.op.createHandleFromHeap"),
            (2, "dx.op.annotateHandle"),
        ] {
            let code = if vid == 0 { 3 } else { 1 };
            let mut ops = if vid == 0 { vec![vid, 0] } else { vec![vid] };
            ops.extend(nm.bytes().map(|c| c as u64));
            w.rec(4, code, &ops);
        }
        w.end(4, v_at);

        // Two module CONSTANTS_BLOCKs: first holds i32, second holds CST_CODE_DATA=22 (or UNDEF=3).
        let mc1 = w.enter(4, 11, 4);
        w.rec(4, 1, &[1]);
        w.rec(4, 4, &[42 << 1]);
        w.end(4, mc1);

        let mc2 = w.enter(4, 11, 4);
        w.rec(4, 1, &[3]); // SETTYPE %dx.types.ResourceProperties
        if use_undef {
            w.rec(4, 3, &[]); // CST_CODE_UNDEF = 3 -> MUST fail closed
        } else {
            // CST_CODE_DATA = 22: Texture3D<float4> SRV (kind=4, comp=9)
            w.rec(4, 22, &[4, 9]);
        }
        w.end(4, mc2);

        let f_at = w.enter(4, 12, 4);
        w.rec(4, 1, &[1]);
        let fc = w.enter(4, 11, 4);
        w.rec(4, 1, &[3]);
        // Function-local CST_CODE_DATA = 22: RWStructuredBuffer UAV (kind=12 | (1<<12))
        w.rec(4, 22, &[12 | (1 << 12), 0]);
        w.end(4, fc);
        w.rec(4, 10, &[]);
        w.end(4, f_at);
        w.end(2, m_at);

        let bc = w.out;
        let mut dxil_part = Vec::with_capacity(24 + bc.len());
        dxil_part.extend_from_slice(&0x0005_0066u32.to_le_bytes());
        dxil_part.extend_from_slice(&(((24 + bc.len()) / 4) as u32).to_le_bytes());
        dxil_part.extend_from_slice(b"DXIL");
        dxil_part.extend_from_slice(&0x0000_0106u32.to_le_bytes());
        dxil_part.extend_from_slice(&16u32.to_le_bytes());
        dxil_part.extend_from_slice(&(bc.len() as u32).to_le_bytes());
        dxil_part.extend_from_slice(&bc);
        let total_size = (32 + 4 + 8 + dxil_part.len()) as u32;
        let mut dxbc = Vec::with_capacity(total_size as usize);
        dxbc.extend_from_slice(b"DXBC");
        dxbc.extend_from_slice(&[0u8; 16]);
        dxbc.extend_from_slice(&1u32.to_le_bytes());
        dxbc.extend_from_slice(&total_size.to_le_bytes());
        dxbc.extend_from_slice(&1u32.to_le_bytes());
        dxbc.extend_from_slice(&36u32.to_le_bytes());
        dxbc.extend_from_slice(b"DXIL");
        dxbc.extend_from_slice(&(dxil_part.len() as u32).to_le_bytes());
        dxbc.extend_from_slice(&dxil_part);
        let sum = dxil_metal::hash::dxbc_checksum(&dxbc[20..]);
        dxbc[4..20].copy_from_slice(&sum);
        dxbc
    };

    assert_eq!(
        dxil_annotate_handle_kinds_opt(&build_variant(false)),
        Some((HK_TEX3D_FLT, HK_STRUCT_BUF))
    );
    assert_eq!(
        dxil_annotate_handle_kinds_opt(&build_variant(true)),
        None,
        "CST_CODE_UNDEF on ResourceProperties must fail closed"
    );

    // 3) `.aw2s` cold-compile MISS vs warm-cache HIT `HandleKindProfile` parity on a real
    //    compiled shader fixture.
    if super::super::device().is_some() && dxil_metal::converter_available() {
        let raw_cs = include_bytes!("../../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
        let mut cs_dxil = raw_cs.to_vec();
        let sum = dxil_metal::hash::dxbc_checksum(&cs_dxil[20..]);
        cs_dxil[4..20].copy_from_slice(&sum);
        let cs_rs = RootSignature::new(RootSignatureDesc::covering_dxil(&cs_dxil).unwrap()).unwrap();
        let tmp_dir =
            std::env::temp_dir().join(format!("aw2_g51_hk_cache_parity_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let pipe = dxil_metal::ShaderPipeline::new(dxil_metal::CacheConfig {
            disk_dir: Some(tmp_dir.clone()),
            memory_limit_bytes: 16 * 1024 * 1024,
        })
        .unwrap();
        let sh_miss = pipe
            .compile_stage(
                dxil_metal::ShaderStage::Compute,
                &cs_dxil,
                Some(&cs_rs),
                &dxil_metal::CompileOptions::default(),
            )
            .unwrap();
        let pipe_warm = dxil_metal::ShaderPipeline::new(dxil_metal::CacheConfig {
            disk_dir: Some(tmp_dir.clone()),
            memory_limit_bytes: 16 * 1024 * 1024,
        })
        .unwrap();
        let sh_hit = pipe_warm
            .compile_stage(
                dxil_metal::ShaderStage::Compute,
                &cs_dxil,
                Some(&cs_rs),
                &dxil_metal::CompileOptions::default(),
            )
            .unwrap();
        assert_eq!(
            pipe_warm.cache().stats().disk_hits,
            1,
            "second pipeline must hit .aw2s disk cache"
        );
        let acc_miss = ComputeAccess::from_dxil_and_shader(&cs_dxil, &cs_rs, &sh_miss);
        let prof_miss = build_handle_kind_profile(
            &cs_dxil,
            &cs_rs,
            &sh_miss,
            msc_resource_usages(&sh_miss),
            &acc_miss,
        );
        let acc_hit = ComputeAccess::from_dxil_and_shader(&cs_dxil, &cs_rs, &sh_hit);
        let prof_hit = build_handle_kind_profile(
            &cs_dxil,
            &cs_rs,
            &sh_hit,
            msc_resource_usages(&sh_hit),
            &acc_hit,
        );
        assert_eq!(
            prof_miss, prof_hit,
            ".aw2s disk cache HIT and MISS must produce identical HandleKindProfile"
        );
        assert_eq!(
            prof_hit.ro_srv_kinds, HK_TEX2D_FLT,
            "static_samplers.cs.dxil Texture2D<float4> SRV must narrow ro_srv_kinds to HK_TEX2D_FLT (not HK_TEX2D_INT)"
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[test]
fn g51_real_northlight_binrfx_and_pe_dxil_handle_kinds() {
    use super::super::resource::*;
    use std::path::PathBuf;

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        std::env::var_os("AW2_GAME_DIR").map(PathBuf::from),
        Some(manifest.join("../../Alan Wake 2.app/Contents/Resources/game")),
        Some(manifest.join("../../../../Alan Wake 2.app/Contents/Resources/game")),
        Some(manifest.join("../../Alan Wake 2.app/Contents/Resources/Alan Wake 2")),
        Some(manifest.join("../../../../Alan Wake 2.app/Contents/Resources/Alan Wake 2")),
    ];
    let Some(game_dir) = candidates
        .into_iter()
        .flatten()
        .find(|p| p.join("data/shaders/build/pc_dx12").is_dir())
    else {
        assert!(
            std::env::var_os("AW2_GAME_DIR").is_none(),
            "AW2_GAME_DIR has no Northlight shader directory"
        );
        eprintln!("skipping real DXIL corpus: no local game installation");
        return;
    };

    let rfx_dir = game_dir.join("data/shaders/build/pc_dx12");
    let mut rfx_total = 0;
    let mut rfx_proven = 0;
    let mut pe_total = 0;
    let mut pe_proven = 0;
    let mut sm66_proven = 0;
    let mut skin = false;
    let mut depth = false;
    let mut framegen = false;
    for path in dxil_metal::rfx::list_rfx_bundles(&rfx_dir, None).unwrap() {
        let bundle = dxil_metal::rfx::RfxBundle::open(path).unwrap();
        for prog in bundle.programs {
            rfx_total += 1;
            let detail = dxil_handle_kinds_detail_opt(&prog.dxbc_bytes);
            rfx_proven += usize::from(detail.as_ref().is_some_and(|d| d.srv_mask != HK_ALL));
            // Expected masks from independent LLVM disassembly of the shipped shader.
            match (bundle.file_name.as_str(), prog.entry_point.as_str()) {
                ("skinning.binrfx", "transformCS") if !skin => {
                    let d = detail.unwrap();
                    assert_eq!(d.srv_mask, HK_RAW_STRUCT_BUF | HK_CBV_BUF);
                    assert_eq!(d.uav_mask, HK_RAW_BUF);
                    assert!(d.srv_ranges.contains(&DxilSrvRangeHk {
                        space: 2,
                        lower_bound: 0,
                        upper_bound: u32::MAX,
                        hk: HK_RAW_BUF,
                    }));
                    skin = true;
                }
                ("converttolineardepth.binrfx", "convert_to_linear") if !depth => {
                    let d = detail.unwrap();
                    assert_eq!(d.srv_mask, HK_TEX2D_FLT | HK_CBV_BUF);
                    assert_eq!(d.uav_mask, 0);
                    depth = true;
                }
                _ => {}
            }
        }
    }
    for path in dxil_metal::pe::list_pe_binaries(&game_dir, None).unwrap() {
        let bytes = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        for emb in dxil_metal::pe::extract_pe_shaders(name.as_ref(), &bytes) {
            if emb.is_sm4_5 {
                continue;
            }
            let c = dxil_metal::dxbc::Container::parse(&emb.dxbc_bytes).unwrap();
            if c.part(dxil_metal::dxbc::FOURCC_DXIL).is_none() {
                continue;
            }
            pe_total += 1;
            let profile = dxil_annotate_handle_kinds_opt(&emb.dxbc_bytes);
            let precise = profile.is_some_and(|(srv, _)| srv != HK_ALL);
            pe_proven += usize::from(precise);
            sm66_proven +=
                usize::from(precise && c.program().is_some_and(|p| (p.major, p.minor) >= (6, 6)));
            if name == "amd_fidelityfx_framegeneration_dx12.dll" && emb.file_offset == 0x2384af0 {
                // SM6.6 annotateHandle constants have dword1 = 265/521 (SRV F32)
                // and 261 (UAV U32). The same shader also binds a CBV and a sampler.
                assert_eq!(profile, Some((HK_TEX2D_FLT | HK_CBV_BUF, HK_TEX2D_INT)));
                framegen = true;
            }
        }
    }
    eprintln!(
        "g51 DXIL corpus: {rfx_proven}/{rfx_total} bundle programs and {pe_proven}/{pe_total} PE programs narrowed SRV masks ({sm66_proven} PE SM6.6+)"
    );
    assert!(skin && depth && framegen, "missing expected Alan Wake 2 v1.2.10 shader fixtures");
}

#[test]
fn metal41_compute_scheduling_options_build_valid_psos() {
    if crate::metal::device().is_none() {
        return;
    }
    use crate::metal::m41::{ComputeSchedulingOpts, ContentionRelief, ForwardProgressUsage};
    let src = "
#include <metal_stdlib>
using namespace metal;
kernel void m41_sched_noop(device uint* dst [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    dst[id] = id + 1u;
}
";
    let lib = crate::metal::pipeline::library_from_source_with_opts("m41_sched_test", src, false)
        .expect("compile m41_sched_test");
    let cases = [
        ComputeSchedulingOpts {
            forward_progress: Some(ForwardProgressUsage::Weak),
            contention_relief: Some(ContentionRelief::Automatic),
            optimize_for_persistent_kernel: true, // must be auto-suppressed when Weak
        },
        ComputeSchedulingOpts {
            forward_progress: Some(ForwardProgressUsage::SimdGroupParallel),
            contention_relief: Some(ContentionRelief::None),
            optimize_for_persistent_kernel: true,
        },
    ];
    for (idx, sched) in cases.iter().enumerate() {
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&function_descriptor(&lib, "m41_sched_noop")));
        apply_compute_scheduling_options(&desc, sched);
        let pso = pso_cache()
            .expect("pso_cache")
            .compute_pipeline(None, &desc)
            .unwrap_or_else(|e| panic!("scheduling case {idx} failed: {e}"));
        assert!(pso.maxTotalThreadsPerThreadgroup() >= 32);
    }
}

#[test]
fn resolve_render_targets_and_blend_sanitizes_non_blendable_and_rejects_invalid() {
    use crate::state::{blend as b, BlendDesc, RenderTargetBlendDesc};

    let mut desc = BlendDesc::default();
    desc.IndependentBlendEnable = 0;
    desc.RenderTarget[0] = RenderTargetBlendDesc {
        BlendEnable: 1,
        LogicOpEnable: 0,
        SrcBlend: b::ONE,
        DestBlend: b::INV_SRC_ALPHA,
        BlendOp: 1,
        SrcBlendAlpha: b::INV_DEST_ALPHA,
        DestBlendAlpha: b::ONE,
        BlendOpAlpha: 1,
        LogicOp: 4,
        RenderTargetWriteMask: 0xB, // R | G | A (non-trivial mask must survive)
    };

    // Mixed float + integer MRT with IndependentBlendEnable = FALSE:
    // [R32_FLOAT (41), R16G16_FLOAT (34), R32G32_UINT (17), R32G32_UINT (17), R32_UINT (42)]
    let rtvs = [41u32, 34, 17, 17, 42];
    let (resolved, mtl, count) =
        resolve_render_targets_and_blend_with(&desc, &rtvs, 1, true, |s| matches!(s, 1 | 2 | 4))
            .expect("mixed float+integer MRT with broadcast blend must succeed");
    assert_eq!(count, 5);
    assert_eq!(
        &mtl[..5],
        &[
            MTLPixelFormat::R32Float,
            MTLPixelFormat::RG16Float,
            MTLPixelFormat::RG32Uint,
            MTLPixelFormat::RG32Uint,
            MTLPixelFormat::R32Uint,
        ]
    );
    assert!(resolved.attachments[0].enabled);
    assert!(resolved.attachments[1].enabled);
    assert!(!resolved.attachments[2].enabled);
    assert!(!resolved.attachments[3].enabled);
    assert!(!resolved.attachments[4].enabled);
    // Write masks must be preserved even when blending is disabled on integer RTs.
    let expected_mask = MTLColorWriteMask::Red | MTLColorWriteMask::Green | MTLColorWriteMask::Alpha;
    for i in 0..5 {
        assert_eq!(resolved.attachments[i].write_mask, expected_mask);
    }

    // Without float32_blend (e.g. iOS Apple7-9), enabled blending on R32_FLOAT / RG32_FLOAT /
    // RGBA32_FLOAT must return an explicit error instead of silently turning into an unblended
    // overwrite, while unblended 32-bit float RTVs still succeed.
    assert!(
        resolve_render_targets_and_blend_with(&desc, &rtvs, 1, false, |s| matches!(s, 1 | 2 | 4))
            .is_err(),
        "enabled blending on R32_FLOAT without float32_blend must be rejected"
    );
    let mut unblended_f32 = BlendDesc::default();
    unblended_f32.RenderTarget[0].RenderTargetWriteMask = 0xF;
    let (f32_ok, _, _) = resolve_render_targets_and_blend_with(
        &unblended_f32,
        &[41, 16, 2],
        1,
        false,
        |s| matches!(s, 1 | 2 | 4),
    )
    .expect("unblended 32-bit float RTVs must succeed even without float32_blend");
    assert!(!f32_ok.attachments[0].enabled);

    // Pure blendable MRT must preserve the exact BlendState produced by `state::blend_state`
    // (no cache-key perturbation for already-valid pipelines).
    let float_rtvs = [28u32, 34];
    let (untouched, _, _) =
        resolve_render_targets_and_blend_with(&desc, &float_rtvs, 1, true, |s| s == 1)
            .expect("blendable MRT");
    assert_eq!(untouched, crate::state::blend_state(&desc));

    // If the only enabled attachment with SRC1_* / BLEND_FACTOR is non-blendable, stale
    // dual_source and uses_blend_constant flags must clear.
    let mut ds_const = BlendDesc::default();
    ds_const.RenderTarget[0] = RenderTargetBlendDesc {
        BlendEnable: 1,
        SrcBlend: b::BLEND_FACTOR,
        DestBlend: b::INV_SRC1_COLOR,
        BlendOp: 1,
        SrcBlendAlpha: b::ONE,
        DestBlendAlpha: b::ZERO,
        BlendOpAlpha: 1,
        RenderTargetWriteMask: 0xF,
        ..Default::default()
    };
    let (cleared, _, _) =
        resolve_render_targets_and_blend_with(&ds_const, &[42], 1, true, |s| s == 1)
            .expect("integer-only RT clears dual_source/blend_constant");
    assert!(!cleared.attachments[0].enabled);
    assert!(!cleared.dual_source);
    assert!(!cleared.uses_blend_constant);

    // Dual-source on RT0 with a trailing DXGI_FORMAT_UNKNOWN (0) slot is valid; with a second
    // active color attachment it must be rejected.
    let (ds_sparse, mtl_sparse, _) =
        resolve_render_targets_and_blend_with(&ds_const, &[28, 0], 1, true, |s| s == 1)
            .expect("dual-source on RT0 with UNKNOWN RT1 is valid");
    assert!(ds_sparse.dual_source);
    assert_eq!(mtl_sparse[1], MTLPixelFormat::Invalid);
    assert!(
        resolve_render_targets_and_blend_with(&ds_const, &[28, 28], 1, true, |s| s == 1).is_err(),
        "dual-source with 2 active RTs must be rejected"
    );

    // Invalid RTV formats, >8 RTs, and unsupported sample counts must return Err.
    for bad_fmt in [27u32, 40, 45, 71, 6, 67, 999] {
        assert!(
            resolve_render_targets_and_blend_with(&desc, &[bad_fmt], 1, true, |s| s == 1).is_err(),
            "format {bad_fmt} must be rejected as an RTV format"
        );
    }
    assert!(
        resolve_render_targets_and_blend_with(&desc, &[28; 9], 1, true, |s| s == 1).is_err(),
        ">8 render targets must be rejected"
    );
    assert!(
        resolve_render_targets_and_blend_with(&desc, &[28], 8, true, |s| matches!(s, 1 | 2 | 4))
            .is_err(),
        "unsupported sample count must be rejected"
    );
}

#[test]
fn mixed_float_and_uint_mrt_renders_blended_float_and_unblended_uint_on_gpu() {
    let Some(d) = crate::metal::device() else {
        return;
    };
    use crate::state::{blend as b, BlendDesc, RenderTargetBlendDesc};
    use std::ptr::NonNull;

    let src = "
#include <metal_stdlib>
using namespace metal;
struct MrtOut {
    float c0 [[color(0)]];
    uint c1 [[color(1)]];
};
vertex float4 mrt_vs(uint vid [[vertex_id]]) {
    float2 uv = float2((vid << 1) & 2, vid & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}
fragment MrtOut mrt_fs() {
    return { 0.5, 0x12345678u };
}
";
    let lib = crate::metal::pipeline::library_from_source_with_opts("mrt_blend_gpu_test", src, false)
        .expect("compile mrt_blend_gpu_test");

    // IndependentBlendEnable = FALSE, additive blend (1*Src + 1*Dst) broadcast across
    // [R32_FLOAT, R32_UINT]: RT0 must blend (0.25 + 0.5 = 0.75), RT1 must overwrite
    // cleanly with 0x12345678 without aborting Metal validation.
    let mut blend_desc = BlendDesc::default();
    blend_desc.IndependentBlendEnable = 0;
    blend_desc.RenderTarget[0] = RenderTargetBlendDesc {
        BlendEnable: 1,
        SrcBlend: b::ONE,
        DestBlend: b::ONE,
        BlendOp: 1,
        SrcBlendAlpha: b::ONE,
        DestBlendAlpha: b::ONE,
        BlendOpAlpha: 1,
        RenderTargetWriteMask: 0xF,
        ..Default::default()
    };
    let rtv_formats = [41u32, 42u32]; // R32_FLOAT, R32_UINT
    let (blend, mtl_rtvs, count) =
        resolve_render_targets_and_blend(&blend_desc, &rtv_formats, 1).expect("resolve MRT");
    assert!(blend.attachments[0].enabled);
    assert!(!blend.attachments[1].enabled);

    let pdesc = MTL4RenderPipelineDescriptor::new();
    pdesc.setVertexFunctionDescriptor(Some(&function_descriptor(&lib, "mrt_vs")));
    pdesc.setFragmentFunctionDescriptor(Some(&function_descriptor(&lib, "mrt_fs")));
    assert_eq!(count, rtv_formats.len());
    apply_color_attachments(
        &pdesc.colorAttachments(),
        &mtl_rtvs,
        &rtv_formats,
        &blend,
        false,
        None,
    );
    unsafe { pdesc.setRasterSampleCount(1) };
    let pso = pso_cache()
        .expect("pso_cache")
        .render_pipeline(None, &pdesc)
        .expect("compile mixed R32Float+R32Uint render pipeline");

    let mk_rt = |pf: MTLPixelFormat| {
        let td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                pf, 4, 4, false,
            )
        };
        td.setUsage(MTLTextureUsage::RenderTarget);
        td.setStorageMode(MTLStorageMode::Shared);
        d.dev.newTextureWithDescriptor(&td).expect("rt texture")
    };
    let rt0 = mk_rt(MTLPixelFormat::R32Float);
    let rt1 = mk_rt(MTLPixelFormat::R32Uint);

    let rsd = MTLResidencySetDescriptor::new();
    let res = d.dev.newResidencySetWithDescriptor_error(&rsd).expect("residency");
    res.addAllocation(ProtocolObject::from_ref(&*rt0));
    res.addAllocation(ProtocolObject::from_ref(&*rt1));
    res.commit();

    let queue = d.dev.newMTL4CommandQueue().expect("queue");
    let alloc = d.dev.newCommandAllocator().expect("alloc");
    let cb = d.dev.newCommandBuffer().expect("cb");
    cb.beginCommandBufferWithAllocator(&alloc);
    cb.useResidencySet(&res);

    let rp = MTL4RenderPassDescriptor::new();
    let c0 = unsafe { rp.colorAttachments().objectAtIndexedSubscript(0) };
    c0.setTexture(Some(&rt0));
    c0.setLoadAction(MTLLoadAction::Clear);
    c0.setStoreAction(MTLStoreAction::Store);
    c0.setClearColor(MTLClearColor { red: 0.25, green: 0.0, blue: 0.0, alpha: 1.0 });

    let c1 = unsafe { rp.colorAttachments().objectAtIndexedSubscript(1) };
    c1.setTexture(Some(&rt1));
    c1.setLoadAction(MTLLoadAction::Clear);
    c1.setStoreAction(MTLStoreAction::Store);
    c1.setClearColor(MTLClearColor { red: 99.0, green: 0.0, blue: 0.0, alpha: 0.0 });

    let enc = cb.renderCommandEncoderWithDescriptor(&rp).expect("render encoder");
    enc.setRenderPipelineState(&pso);
    enc.setViewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: 4.0,
        height: 4.0,
        znear: 0.0,
        zfar: 1.0,
    });
    unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) };
    enc.endEncoding();
    cb.endCommandBuffer();

    let ev = d.dev.newSharedEvent().expect("event");
    let mut cbs = [NonNull::from(&*cb)];
    unsafe { queue.commit_count(NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
    queue.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
    assert!(ev.waitUntilSignaledValue_timeoutMS(1, 10_000), "GPU timeout");

    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize { width: 4, height: 4, depth: 1 },
    };
    let mut out0 = [0f32; 16];
    let mut out1 = [0u32; 16];
    unsafe {
        rt0.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(out0.as_mut_ptr().cast()).unwrap(),
            16,
            region,
            0,
        );
        rt1.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(out1.as_mut_ptr().cast()).unwrap(),
            16,
            region,
            0,
        );
    }
    assert!(
        (out0[0] - 0.75).abs() < 1e-4,
        "RT0 R32Float must additive-blend 0.25 + 0.50 = 0.75, got {}",
        out0[0]
    );
    assert_eq!(out1[0], 0x1234_5678, "RT1 R32Uint must write unblended integer value");
}

#[test]
fn compute_pso_lazy_respecializes_on_late_sw_typed_view_on_gpu() {
    use dxil_metal::runtime::{
        buffer_metadata_sw, BufferView, DescriptorTableEntry, SwTypedFormat, DEFAULT_SWIZZLE,
    };
    use dxil_metal::{CompiledShader, ShaderReflection, ShaderStage, StageInfo};
    use std::process::Command;
    use std::ptr::NonNull;

    let Some(d) = crate::metal::device() else {
        return;
    };

    const MSL_SRC: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct DescS {
    device uchar* va;
    texture_buffer<int, access::read> tbuf;
    uint64_t meta;
};
struct Args {
    constant DescS* s;
    device int4* outS;
};
kernel void test_lazy_respec(constant Args& a [[buffer(0)]], uint gid [[thread_position_in_grid]]) {
    a.outS[gid] = a.s[0].tbuf.read(gid);
}
"#;
    let tmp_dir = std::env::temp_dir().join(format!("d3d12-tbuf-respec-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let mf = tmp_dir.join("t.metal");
    let air = tmp_dir.join("t.air");
    let ml = tmp_dir.join("t.metallib");
    std::fs::write(&mf, MSL_SRC).expect("write metal");
    let ok1 = Command::new("xcrun")
        .args(["metal", "-std=metal4.0", "-O2", "-c"])
        .arg(&mf)
        .arg("-o")
        .arg(&air)
        .output()
        .ok()
        .is_some_and(|o| o.status.success());
    let ok2 = ok1
        && Command::new("xcrun")
            .args(["metallib"])
            .arg(&air)
            .arg("-o")
            .arg(&ml)
            .output()
            .ok()
            .is_some_and(|o| o.status.success());
    let orig = if ok2 { std::fs::read(&ml).ok() } else { None };
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let Some(orig_metallib) = orig else {
        return;
    };

    let rw = dxil_metal::air_tbuf::rewrite_metallib_typed_buffers_info(&orig_metallib)
        .expect("air_tbuf must rewrite typed-buffer metallib");
    assert!(rw.has_read_mask_fc);
    assert!(!rw.has_write_mask_fc);

    let mut refl = ShaderReflection {
        stage: ShaderStage::Compute,
        function_name: "test_lazy_respec".to_string(),
        resources: Vec::new(),
        needs_function_constants: false,
        function_constants: Vec::new(),
        info: StageInfo::Compute { threadgroup_size: [1, 1, 1] },
        json: String::new(),
    };
    rw.apply_reflection(&mut refl);
    let shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: rw.metallib,
        function_name: "test_lazy_respec".to_string(),
        stage: ShaderStage::Compute,
        reflection: refl,
        key: dxil_metal::hash::hash128(
            b"compute_pso_lazy_respecializes_on_late_sw_typed_view_on_gpu",
        ),
    });

    // 1) Start with ZERO active software typed-buffer views.
    crate::metal::views::reset_sw_typed_masks_for_test();
    let pso = ComputePipeline::new_test_from_shader(shader, [1, 1, 1], "tbuf_lazy_respec")
        .expect("compile initial mask=0 PSO");
    assert!(!pso.needs_tbuf_respec());
    assert!(matches!(pso.active_pso().unwrap(), PsoRef::Borrowed(_)));

    let run_once = |mtl_pso: &MtlComputePipeline,
                    desc_entry: DescriptorTableEntry,
                    extra: &[&ProtocolObject<dyn MTLResource>]|
     -> [i32; 4] {
        let desc_buf = d
            .dev
            .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let out_buf = d
            .dev
            .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
            .unwrap();
        #[repr(C)]
        struct Args {
            s: u64,
            out_s: u64,
        }
        let args_buf = d
            .dev
            .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                desc_entry.to_bytes().as_ptr(),
                desc_buf.contents().as_ptr() as *mut u8,
                24,
            );
            std::ptr::write_unaligned(
                args_buf.contents().as_ptr() as *mut Args,
                Args { s: desc_buf.gpuAddress(), out_s: out_buf.gpuAddress() },
            );
        }
        let rsd = MTLResidencySetDescriptor::new();
        let res = d.dev.newResidencySetWithDescriptor_error(&rsd).unwrap();
        res.addAllocation(ProtocolObject::from_ref(&*desc_buf));
        res.addAllocation(ProtocolObject::from_ref(&*out_buf));
        res.addAllocation(ProtocolObject::from_ref(&*args_buf));
        for &r in extra {
            res.addAllocation(ProtocolObject::from_ref(r));
        }
        res.commit();

        let at_desc = MTL4ArgumentTableDescriptor::new();
        at_desc.setMaxBufferBindCount(4);
        let at = d.dev.newArgumentTableWithDescriptor_error(&at_desc).unwrap();
        unsafe { at.setAddress_atIndex(args_buf.gpuAddress(), 0) };

        let queue = d.dev.newMTL4CommandQueue().unwrap();
        let alloc = d.dev.newCommandAllocator().unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc);
        cb.useResidencySet(&res);
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(mtl_pso);
        enc.setArgumentTable(Some(&at));
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 1, height: 1, depth: 1 },
            MTLSize { width: 1, height: 1, depth: 1 },
        );
        enc.endEncoding();
        cb.endCommandBuffer();

        let ev = d.dev.newSharedEvent().unwrap();
        let mut cbs = [NonNull::from(&*cb)];
        unsafe { queue.commit_count(NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
        queue.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
        assert!(ev.waitUntilSignaledValue_timeoutMS(1, 10_000), "GPU timeout");
        unsafe { *(out_buf.contents().as_ptr() as *const [i32; 4]) }
    };

    // 2) Dispatch initial mask=0 PSO with native hardware R32_SINT texture buffer.
    let nat_buf = d
        .dev
        .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
        .unwrap();
    unsafe { std::ptr::write_unaligned(nat_buf.contents().as_ptr() as *mut i32, -4321) };
    let td = MTLTextureDescriptor::new();
    td.setTextureType(MTLTextureType::TypeTextureBuffer);
    td.setPixelFormat(MTLPixelFormat::R32Sint);
    unsafe { td.setWidth(16) };
    td.setUsage(MTLTextureUsage::ShaderRead);
    td.setStorageMode(MTLStorageMode::Shared);
    let nat_tex = nat_buf.newTextureWithDescriptor_offset_bytesPerRow(&td, 0, 64).unwrap();
    let nat_desc = DescriptorTableEntry::buffer_view(&BufferView {
        gpu_va: nat_buf.gpuAddress(),
        size: 64,
        texture_buffer_view_id: unsafe {
            std::mem::transmute::<MTLResourceID, u64>(nat_tex.gpuResourceID())
        },
        texture_view_offset_in_elements: 0,
        typed_buffer: true,
    });
    let r_nat = run_once(
        &pso.active_pso().unwrap(),
        nat_desc,
        &[ProtocolObject::from_ref(&*nat_buf), ProtocolObject::from_ref(&*nat_tex)],
    );
    assert_eq!(r_nat[0], -4321, "initial mask=0 native texture buffer read mismatch");

    // 3) Simulate late creation of a software R32G32B32_SINT view AFTER PSO compilation.
    crate::metal::views::note_sw_typed_view(SwTypedFormat::R32G32B32Sint, false, false);
    assert!(pso.needs_tbuf_respec(), "PSO must detect new active software typed-buffer format");
    let respec_pso = pso.active_pso().expect("lazy re-specialization must succeed");
    assert!(
        matches!(respec_pso, PsoRef::Owned(_)),
        "re-specialized PSO must return owned override"
    );
    assert!(!pso.needs_tbuf_respec(), "PSO must be up-to-date after re-specialization");

    let sw_buf = d
        .dev
        .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
        .unwrap();
    unsafe {
        std::ptr::write_unaligned(sw_buf.contents().as_ptr() as *mut [i32; 3], [-11, 22, -33]);
    }
    let sw_desc = DescriptorTableEntry {
        gpu_va: sw_buf.gpuAddress(),
        texture_view_id: 0,
        metadata: buffer_metadata_sw(24, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
    };
    let r_sw = run_once(&respec_pso, sw_desc, &[ProtocolObject::from_ref(&*sw_buf)]);
    assert_eq!(
        r_sw,
        [-11, 22, -33, 1],
        "lazily re-specialized PSO must decode late R32G32B32_SINT software view accurately"
    );
    crate::metal::views::reset_sw_typed_masks_for_test();
}

#[test]
fn shared_compute_pso_rebinds_in_second_cmdlist_after_first_respecializes_on_gpu() {
    use crate::metal::cmdlist::{CommandAllocator, CommandList};
    use crate::metal::queue::{ListType, Queue};
    use crate::metal::resource::Resource;
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
    use dxil_metal::root_signature::{
        RootDescriptor, RootDescriptorKind, RootParameter, RootParameterKind, RootSignature,
        RootSignatureDesc, RootSignatureVersion,
    };
    use dxil_metal::runtime::{
        buffer_metadata_sw, BufferView, DescriptorTableEntry, SwTypedFormat, DEFAULT_SWIZZLE,
    };
    use dxil_metal::{CompiledShader, ShaderReflection, ShaderStage, StageInfo};
    use std::process::Command;

    let Some(d) = crate::metal::device() else {
        return;
    };

    // Metal 4 argument table binds root-signature parameters at `buffer(2)`
    // (`ARGUMENT_BUFFER_BIND_POINT`). Two root descriptors = two `u64` GPU VAs.
    const MSL_SRC: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct DescS {
    device uchar* va;
    texture_buffer<int, access::read> tbuf;
    uint64_t meta;
};
struct RootArgs {
    constant DescS* s;
    device int4* outS;
};
kernel void test_shared_respec(constant RootArgs& a [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
    a.outS[gid] = a.s[0].tbuf.read(gid);
}
"#;
    let tmp_dir =
        std::env::temp_dir().join(format!("d3d12-tbuf-shared-respec-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let mf = tmp_dir.join("t.metal");
    let air = tmp_dir.join("t.air");
    let ml = tmp_dir.join("t.metallib");
    std::fs::write(&mf, MSL_SRC).expect("write metal");
    let ok1 = Command::new("xcrun")
        .args(["metal", "-std=metal4.0", "-O2", "-c"])
        .arg(&mf)
        .arg("-o")
        .arg(&air)
        .output()
        .ok()
        .is_some_and(|o| o.status.success());
    let ok2 = ok1
        && Command::new("xcrun")
            .args(["metallib"])
            .arg(&air)
            .arg("-o")
            .arg(&ml)
            .output()
            .ok()
            .is_some_and(|o| o.status.success());
    let orig = if ok2 { std::fs::read(&ml).ok() } else { None };
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let Some(orig_metallib) = orig else {
        return;
    };

    let rw = dxil_metal::air_tbuf::rewrite_metallib_typed_buffers_info(&orig_metallib)
        .expect("air_tbuf must rewrite typed-buffer metallib");
    let mut refl = ShaderReflection {
        stage: ShaderStage::Compute,
        function_name: "test_shared_respec".to_string(),
        resources: Vec::new(),
        needs_function_constants: false,
        function_constants: Vec::new(),
        info: StageInfo::Compute { threadgroup_size: [1, 1, 1] },
        json: String::new(),
    };
    rw.apply_reflection(&mut refl);
    let shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: rw.metallib,
        function_name: "test_shared_respec".to_string(),
        stage: ShaderStage::Compute,
        reflection: refl,
        key: dxil_metal::hash::hash128(
            b"shared_compute_pso_rebinds_in_second_cmdlist_after_first_respecializes_on_gpu",
        ),
    });

    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![
            RootParameter {
                kind: RootParameterKind::Descriptor(
                    RootDescriptorKind::Srv,
                    RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                ),
                visibility: 0,
            },
            RootParameter {
                kind: RootParameterKind::Descriptor(
                    RootDescriptorKind::Uav,
                    RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                ),
                visibility: 0,
            },
        ],
        static_samplers: Vec::new(),
        flags: 0,
    });

    crate::metal::views::reset_sw_typed_masks_for_test();
    let shared_pso = Arc::new(
        ComputePipeline::new_test_from_shader_with_rs(
            rs.clone(),
            shader,
            [1, 1, 1],
            "tbuf_shared_respec",
        )
        .expect("compile initial mask=0 shared compute PSO"),
    );
    assert_eq!(shared_pso.tbuf_spec_gen(), 0);

    let mk_buf = |size: u64, label: &str| {
        Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
            label,
        )
        .unwrap()
    };

    // Native hardware R32_SINT descriptor for initial dispatches on BOTH command lists.
    let nat_buf = mk_buf(64, "shared_nat_data");
    unsafe {
        std::ptr::write_unaligned(nat_buf.buffer().unwrap().contents().as_ptr() as *mut i32, 777);
    }
    let td = MTLTextureDescriptor::new();
    td.setTextureType(MTLTextureType::TypeTextureBuffer);
    td.setPixelFormat(MTLPixelFormat::R32Sint);
    unsafe { td.setWidth(16) };
    td.setUsage(MTLTextureUsage::ShaderRead);
    td.setStorageMode(MTLStorageMode::Shared);
    let nat_tex =
        nat_buf.buffer().unwrap().newTextureWithDescriptor_offset_bytesPerRow(&td, 0, 64).unwrap();
    d.add_resident(ProtocolObject::from_ref(&*nat_tex));
    d.commit_residency();
    let nat_desc_buf = mk_buf(64, "shared_nat_desc");
    let nat_entry = DescriptorTableEntry::buffer_view(&BufferView {
        gpu_va: nat_buf.gpu_va,
        size: 64,
        texture_buffer_view_id: unsafe {
            std::mem::transmute::<MTLResourceID, u64>(nat_tex.gpuResourceID())
        },
        texture_view_offset_in_elements: 0,
        typed_buffer: true,
    });
    unsafe {
        std::ptr::copy_nonoverlapping(
            nat_entry.to_bytes().as_ptr(),
            nat_desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
            24,
        );
    }

    // Software R32G32B32_SINT descriptor used AFTER late format activation.
    let sw_buf = mk_buf(64, "shared_sw_data");
    unsafe {
        std::ptr::write_unaligned(
            sw_buf.buffer().unwrap().contents().as_ptr() as *mut [i32; 3],
            [-11, 22, -33],
        );
    }
    let sw_desc_buf = mk_buf(64, "shared_sw_desc");
    let sw_entry = DescriptorTableEntry {
        gpu_va: sw_buf.gpu_va,
        texture_view_id: 0,
        metadata: buffer_metadata_sw(24, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            sw_entry.to_bytes().as_ptr(),
            sw_desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
            24,
        );
    }

    let out_a = mk_buf(64, "shared_out_a");
    let out_b = mk_buf(64, "shared_out_b");
    let out_a2 = mk_buf(64, "shared_out_a2");
    let out_b2 = mk_buf(64, "shared_out_b2");

    let q = Queue::new(ListType::Direct, "shared_respec_q").unwrap();
    let alloc_a = CommandAllocator::new(ListType::Direct).unwrap();
    let alloc_b = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list_a = CommandList::new(ListType::Direct).unwrap();
    let mut list_b = CommandList::new(ListType::Direct).unwrap();
    list_a.begin(&alloc_a).unwrap();
    list_b.begin(&alloc_b).unwrap();

    // Both command lists bind the shared PSO and execute an initial dispatch so both open
    // encoders have the initial mask=0 Metal PSO bound (`compute_pso_bound == true`).
    for (list, out) in [(&mut list_a, &out_a), (&mut list_b, &out_b)] {
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_descriptor(0, nat_desc_buf.gpu_va).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        list.set_compute_pipeline(shared_pso.clone());
        list.dispatch(1, 1, 1).unwrap();
    }

    // Late software typed-buffer format arrives while BOTH encoders stay open.
    crate::metal::views::note_sw_typed_view(SwTypedFormat::R32G32B32Sint, false, false);
    assert!(shared_pso.needs_tbuf_respec());

    // List A dispatches first: re-specializes `shared_pso`, bumping `tbuf_spec_gen` 0 -> 1
    // and clearing `shared_pso.needs_tbuf_respec()`. Write to distinct `out_a2`/`out_b2`
    // buffers so the second dispatch cannot race WAW against the first on the open encoder.
    list_a.compute_root.set_descriptor(0, sw_desc_buf.gpu_va).unwrap();
    list_a.compute_root.set_descriptor(1, out_a2.gpu_va).unwrap();
    list_a.dispatch(1, 1, 1).unwrap();
    assert!(!shared_pso.needs_tbuf_respec());
    assert_eq!(shared_pso.tbuf_spec_gen(), 1);

    // List B now dispatches WITHOUT re-calling `set_compute_pipeline`: its open encoder still
    // had gen=0 bound, so it MUST detect the generation bump and rebind the specialized PSO.
    list_b.compute_root.set_descriptor(0, sw_desc_buf.gpu_va).unwrap();
    list_b.compute_root.set_descriptor(1, out_b2.gpu_va).unwrap();
    list_b.dispatch(1, 1, 1).unwrap();

    list_a.close().unwrap();
    list_b.close().unwrap();
    q.submit(&[&list_a.cb, &list_b.cb]);
    q.wait_idle();

    let got_a = unsafe { *(out_a2.buffer().unwrap().contents().as_ptr() as *const [i32; 4]) };
    let got_b = unsafe { *(out_b2.buffer().unwrap().contents().as_ptr() as *const [i32; 4]) };
    assert_eq!(got_a, [-11, 22, -33, 1], "list_a must execute re-specialized PSO");
    assert_eq!(
        got_b,
        [-11, 22, -33, 1],
        "list_b must rebind re-specialized PSO on its open encoder even after list_a cleared needs_tbuf_respec()"
    );
    crate::metal::views::reset_sw_typed_masks_for_test();
}

#[test]
fn graphics_icb_pso_refreshes_tbuf_function_constants_before_caching_on_gpu() {
    use crate::metal::cmdlist::{CommandAllocator, CommandList, TargetView};
    use crate::metal::queue::{ListType, Queue};
    use crate::metal::resource::Resource;
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
    use dxil_metal::root_signature::{
        RootDescriptor, RootDescriptorKind, RootParameter, RootParameterKind, RootSignature,
        RootSignatureDesc, RootSignatureVersion,
    };
    use dxil_metal::runtime::{
        buffer_metadata_sw, DescriptorTableEntry, SwTypedFormat, DEFAULT_SWIZZLE,
    };
    use dxil_metal::{CompiledShader, ShaderReflection, ShaderStage, StageInfo};
    use std::process::Command;
    use std::ptr::NonNull;

    let Some(d) = crate::metal::device() else {
        return;
    };

    const VS_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
vertex float4 tbuf_vs(uint vid [[vertex_id]]) {
    const float2 pos[3] = { float2(-1.0, -1.0), float2(3.0, -1.0), float2(-1.0, 3.0) };
    return float4(pos[vid], 0.0, 1.0);
}
"#;
    const PS_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct DescS {
    device uchar* va;
    texture_buffer<int, access::read> tbuf;
    uint64_t meta;
};
struct RootArgs {
    constant DescS* s;
};
fragment int4 tbuf_ps(constant RootArgs& a [[buffer(2)]]) {
    return a.s[0].tbuf.read(0u);
}
"#;
    let compile_mlib = |tag: &str, src: &str| -> Option<Vec<u8>> {
        let tmp_dir =
            std::env::temp_dir().join(format!("d3d12-tbuf-gfx-icb-{tag}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let mf = tmp_dir.join("s.metal");
        let air = tmp_dir.join("s.air");
        let ml = tmp_dir.join("s.metallib");
        std::fs::write(&mf, src).ok()?;
        let ok1 = Command::new("xcrun")
            .args(["metal", "-std=metal4.0", "-O2", "-c"])
            .arg(&mf)
            .arg("-o")
            .arg(&air)
            .output()
            .ok()
            .is_some_and(|o| o.status.success());
        let ok2 = ok1
            && Command::new("xcrun")
                .args(["metallib"])
                .arg(&air)
                .arg("-o")
                .arg(&ml)
                .output()
                .ok()
                .is_some_and(|o| o.status.success());
        let out = if ok2 { std::fs::read(&ml).ok() } else { None };
        let _ = std::fs::remove_dir_all(&tmp_dir);
        out
    };
    let (Some(vs_mlib), Some(ps_orig_mlib)) =
        (compile_mlib("vs", VS_MSL), compile_mlib("ps", PS_MSL))
    else {
        return;
    };
    let ps_rw = dxil_metal::air_tbuf::rewrite_metallib_typed_buffers_info(&ps_orig_mlib)
        .expect("air_tbuf must rewrite fragment typed-buffer metallib");
    assert!(ps_rw.has_read_mask_fc);

    let vs_shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: vs_mlib,
        function_name: "tbuf_vs".to_string(),
        stage: ShaderStage::Vertex,
        reflection: ShaderReflection {
            stage: ShaderStage::Vertex,
            function_name: "tbuf_vs".to_string(),
            resources: Vec::new(),
            needs_function_constants: false,
            function_constants: Vec::new(),
            info: StageInfo::Vertex {
                instance_id_index: -1,
                vertex_id_index: -1,
                vertex_output_size_in_bytes: 16,
                needs_draw_params: false,
                inputs: Vec::new(),
            },
            json: String::new(),
        },
        key: dxil_metal::hash::hash128(b"graphics_icb_pso_tbuf_fc_vs"),
    });
    let mut ps_refl = ShaderReflection {
        stage: ShaderStage::Fragment,
        function_name: "tbuf_ps".to_string(),
        resources: Vec::new(),
        needs_function_constants: false,
        function_constants: Vec::new(),
        info: StageInfo::Fragment { num_render_targets: 1, rt_index_int: 0, discards: false },
        json: String::new(),
    };
    ps_rw.apply_reflection(&mut ps_refl);
    let ps_shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: ps_rw.metallib,
        function_name: "tbuf_ps".to_string(),
        stage: ShaderStage::Fragment,
        reflection: ps_refl,
        key: dxil_metal::hash::hash128(b"graphics_icb_pso_tbuf_fc_ps"),
    });

    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            kind: RootParameterKind::Descriptor(
                RootDescriptorKind::Srv,
                RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
            ),
            visibility: 0,
        }],
        static_samplers: Vec::new(),
        flags: 0,
    });

    // DXGI_FORMAT_R32G32B32A32_SINT = 4.
    const RGBA32_SINT: u32 = 4;
    crate::metal::views::reset_sw_typed_masks_for_test();
    let gfx = Arc::new(
        GraphicsPipeline::new_test_from_shaders(
            rs.clone(),
            vs_shader,
            ps_shader,
            RGBA32_SINT,
            true,
            "tbuf_gfx_icb_respec",
        )
        .expect("compile initial mask=0 lazy-ICB graphics PSO"),
    );

    // Prepare software R32G32B32_SINT view AFTER PSO creation and BEFORE first `icb_pso()` call.
    let sw_buf = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: 0,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "gfx_icb_sw_data",
    )
    .unwrap();
    unsafe {
        std::ptr::write_unaligned(
            sw_buf.buffer().unwrap().contents().as_ptr() as *mut [i32; 3],
            [-11, 22, -33],
        );
    }
    let sw_desc_buf = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: 0,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "gfx_icb_sw_desc",
    )
    .unwrap();
    let sw_entry = DescriptorTableEntry {
        gpu_va: sw_buf.gpu_va,
        texture_view_id: 0,
        metadata: buffer_metadata_sw(24, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            sw_entry.to_bytes().as_ptr(),
            sw_desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
            24,
        );
    }
    crate::metal::views::note_sw_typed_view(SwTypedFormat::R32G32B32Sint, false, false);

    // 1) Calling `icb_pso()` FIRST must refresh function descriptors before caching under the
    //    new specialization key, and `active_icb_pso()` must return that same specialized PSO.
    let legacy_icb = gfx.icb_pso().expect("lazy icb_pso must compile with updated FCs");
    let active_icb = gfx.active_icb_pso().expect("active_icb_pso must succeed");
    assert_eq!(
        legacy_icb as *const MtlRenderPipeline as usize,
        (&*active_icb) as *const MtlRenderPipeline as usize,
        "active_icb_pso must reuse the freshly-specialized ICB PSO seeded by icb_pso()"
    );

    // Execute the ICB PSO on GPU to verify it actually includes the R32G32B32_SINT fallback.
    let rt_desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA32Sint,
            2,
            2,
            false,
        )
    };
    rt_desc.setUsage(MTLTextureUsage::RenderTarget);
    rt_desc.setStorageMode(MTLStorageMode::Shared);
    let rt = d.dev.newTextureWithDescriptor(&rt_desc).unwrap();
    let root_buf = d
        .dev
        .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
        .unwrap();
    unsafe {
        std::ptr::write_unaligned(root_buf.contents().as_ptr() as *mut u64, sw_desc_buf.gpu_va);
    }
    let rsd = MTLResidencySetDescriptor::new();
    let res = d.dev.newResidencySetWithDescriptor_error(&rsd).unwrap();
    res.addAllocation(ProtocolObject::from_ref(&*rt));
    res.addAllocation(ProtocolObject::from_ref(&*root_buf));
    res.addAllocation(ProtocolObject::from_ref(&*sw_buf.buffer().unwrap()));
    res.addAllocation(ProtocolObject::from_ref(&*sw_desc_buf.buffer().unwrap()));
    res.commit();

    let at_desc = MTL4ArgumentTableDescriptor::new();
    at_desc.setMaxBufferBindCount(4);
    let at = d.dev.newArgumentTableWithDescriptor_error(&at_desc).unwrap();
    unsafe { at.setAddress_atIndex(root_buf.gpuAddress(), 2) };

    let rp = MTL4RenderPassDescriptor::new();
    let ca = unsafe { rp.colorAttachments().objectAtIndexedSubscript(0) };
    ca.setTexture(Some(&rt));
    ca.setLoadAction(MTLLoadAction::Clear);
    ca.setStoreAction(MTLStoreAction::Store);
    let queue = d.dev.newMTL4CommandQueue().unwrap();
    let alloc = d.dev.newCommandAllocator().unwrap();
    let cb = d.dev.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&alloc);
    cb.useResidencySet(&res);
    let enc = cb.renderCommandEncoderWithDescriptor(&rp).unwrap();
    enc.setRenderPipelineState(&active_icb);
    enc.setArgumentTable_atStages(&at, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
    unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) };
    enc.endEncoding();
    cb.endCommandBuffer();
    let ev = d.dev.newSharedEvent().unwrap();
    let mut cbs = [NonNull::from(&*cb)];
    unsafe { queue.commit_count(NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
    queue.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
    assert!(ev.waitUntilSignaledValue_timeoutMS(1, 10_000), "GPU timeout");
    let mut px = [0i32; 4];
    unsafe {
        rt.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(px.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
            16,
            MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize { width: 1, height: 1, depth: 1 },
            },
            0,
        );
    }
    assert_eq!(
        px,
        [-11, 22, -33, 1],
        "lazy icb_pso() must compile with refreshed air_tbuf function constants before caching"
    );

    // 2) Also verify two CommandLists sharing the primary GraphicsPipeline both rebind after
    //    one list re-specializes it on a newly-added format (R32G32B32Uint).
    let rt_a = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 2,
            Height: 2,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: RGBA32_SINT,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "gfx_shared_rt_a",
    )
    .unwrap();
    let rt_b = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 2,
            Height: 2,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: RGBA32_SINT,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "gfx_shared_rt_b",
    )
    .unwrap();
    let sw_u32_desc_buf = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: 0,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "gfx_shared_sw_u32_desc",
    )
    .unwrap();
    let sw_u32_entry = DescriptorTableEntry {
        gpu_va: sw_buf.gpu_va,
        texture_view_id: 0,
        metadata: buffer_metadata_sw(24, SwTypedFormat::R32G32B32Uint, DEFAULT_SWIZZLE),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            sw_u32_entry.to_bytes().as_ptr(),
            sw_u32_desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
            24,
        );
    }

    let q2 = Queue::new(ListType::Direct, "gfx_shared_q").unwrap();
    let alloc_a = CommandAllocator::new(ListType::Direct).unwrap();
    let alloc_b = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list_a = CommandList::new(ListType::Direct).unwrap();
    let mut list_b = CommandList::new(ListType::Direct).unwrap();
    list_a.begin(&alloc_a).unwrap();
    list_b.begin(&alloc_b).unwrap();
    for (list, rtv_res) in [(&mut list_a, &rt_a), (&mut list_b, &rt_b)] {
        list.gfx_root.set_root_signature(rs.clone()).unwrap();
        list.gfx_root.set_descriptor(0, sw_desc_buf.gpu_va).unwrap();
        list.set_render_targets(vec![TargetView::rtv(rtv_res, None).unwrap()], None);
        list.gfx.topology = 4;
        list.set_graphics_pipeline(gfx.clone());
        list.set_viewports(vec![MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: 2.0,
            height: 2.0,
            znear: 0.0,
            zfar: 1.0,
        }]);
        list.draw(3, 1, 0, 0).unwrap();
    }
    let gen_before = gfx.tbuf_spec_gen();

    // Activate a brand-new format while BOTH render encoders remain open with the same PSO.
    crate::metal::views::note_sw_typed_view(SwTypedFormat::R32G32B32Uint, false, false);
    assert!(gfx.needs_tbuf_respec());

    list_a.gfx_root.set_descriptor(0, sw_u32_desc_buf.gpu_va).unwrap();
    list_a.draw(3, 1, 0, 0).unwrap();
    assert!(!gfx.needs_tbuf_respec());
    assert_eq!(gfx.tbuf_spec_gen(), gen_before + 1);

    let readback_a = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 512,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
        "gfx_shared_rb_a",
    )
    .unwrap();
    let readback_b = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 512,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
        "gfx_shared_rb_b",
    )
    .unwrap();
    let rb_fp = crate::layout::PlacedFootprint {
        offset: 0,
        format: RGBA32_SINT,
        width: 2,
        height: 2,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    };

    // List B draws WITHOUT re-calling `set_graphics_pipeline`: must detect the gen bump and rebind!
    list_b.gfx_root.set_descriptor(0, sw_u32_desc_buf.gpu_va).unwrap();
    list_b.draw(3, 1, 0, 0).unwrap();

    list_a.barrier_list(&[crate::metal::cmdlist::Barrier::Transition(
        &rt_a as *const Resource as usize,
        0x4,   // D3D12_RESOURCE_STATE_RENDER_TARGET
        0x800, // D3D12_RESOURCE_STATE_COPY_SOURCE
    )]);
    list_a
        .copy_texture_region(
            crate::metal::cmdlist::CopyLoc::Footprint(&readback_a, rb_fp),
            [0, 0, 0],
            crate::metal::cmdlist::CopyLoc::Subresource(&rt_a, 0),
            None,
        )
        .unwrap();
    list_b.barrier_list(&[crate::metal::cmdlist::Barrier::Transition(
        &rt_b as *const Resource as usize,
        0x4,   // D3D12_RESOURCE_STATE_RENDER_TARGET
        0x800, // D3D12_RESOURCE_STATE_COPY_SOURCE
    )]);
    list_b
        .copy_texture_region(
            crate::metal::cmdlist::CopyLoc::Footprint(&readback_b, rb_fp),
            [0, 0, 0],
            crate::metal::cmdlist::CopyLoc::Subresource(&rt_b, 0),
            None,
        )
        .unwrap();

    list_a.close().unwrap();
    list_b.close().unwrap();
    q2.submit(&[&list_a.cb, &list_b.cb]);
    q2.wait_idle();

    for (name, rb) in [("list_a", &readback_a), ("list_b", &readback_b)] {
        let got = unsafe {
            std::ptr::read_unaligned(rb.buffer().unwrap().contents().as_ptr() as *const [i32; 4])
        };
        assert_eq!(
            got,
            [-11, 22, -33, 1],
            "{name} must bind re-specialized primary GraphicsPipeline for late R32G32B32_UINT view"
        );
    }
    crate::metal::views::reset_sw_typed_masks_for_test();
}

/// Regression test for volatile descriptors updated after command-list recording and before
/// `ExecuteCommandLists`: when a root signature allows volatile typed-buffer descriptors
/// (RS V1.0 tables, RS V1.1 `DESCRIPTORS_VOLATILE` ranges, or SM 6.6
/// `CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED`), compute and graphics pipelines must preserve full
/// software fallback support even when created and recorded while `active_sw_typed_masks()` is
/// `(0, 0)` and the first `R32G32B32_SINT` software view is written into the shared descriptor
/// buffer only after `CommandList::close()`.
#[test]
fn volatile_descriptor_updated_after_close_preserves_tbuf_fallback_on_gpu() {
    use crate::metal::cmdlist::{CommandAllocator, CommandList, TargetView};
    use crate::metal::queue::{ListType, Queue};
    use crate::metal::resource::Resource;
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
    use dxil_metal::root_signature::{
        flags as rs_flags, DescriptorRange, DescriptorRangeType, RootDescriptor,
        RootDescriptorKind, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
        RootSignatureVersion,
    };
    use dxil_metal::runtime::{
        buffer_metadata_sw, DescriptorTableEntry, SwTypedFormat, DEFAULT_SWIZZLE,
    };
    use dxil_metal::{CompiledShader, ShaderReflection, ShaderStage, StageInfo};

    let Some(dev) = crate::metal::device() else {
        return;
    };
    let Some(metal_bin) = std::process::Command::new("xcrun")
        .args(["-sdk", "macosx", "--find", "metal"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    else {
        return;
    };

    let cs_msl = r#"
#include <metal_stdlib>
using namespace metal;
struct DescEntry {
    ulong va;
    texture_buffer<int, access::read> tbuf;
    ulong meta;
};
struct TopAB {
    constant DescEntry* srv_table;
    device int4* out_buf;
};
kernel void tbuf_volatile_cs(
    constant TopAB& ab [[buffer(2)]]
) {
    ab.out_buf[0] = ab.srv_table[0].tbuf.read(0u);
}
"#;
    let gfx_msl = r#"
#include <metal_stdlib>
using namespace metal;
struct DescEntry {
    ulong va;
    texture_buffer<int, access::read> tbuf;
    ulong meta;
};
struct TopAB {
    constant DescEntry* srv_table;
};
vertex float4 tbuf_vol_vs(uint vid [[vertex_id]]) {
    float2 pos[3] = { float2(-1.0, -1.0), float2(3.0, -1.0), float2(-1.0, 3.0) };
    return float4(pos[vid], 0.0, 1.0);
}
fragment int4 tbuf_vol_ps(constant TopAB& ab [[buffer(2)]]) {
    return ab.srv_table[0].tbuf.read(0u);
}
"#;

    let compile_msl = |name: &str, src: &str| -> Vec<u8> {
        let dir = std::env::temp_dir().join(format!(
            "port_tbuf_vol_test_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let src_p = dir.join(format!("{name}.metal"));
        let air_p = dir.join(format!("{name}.air"));
        let lib_p = dir.join(format!("{name}.metallib"));
        std::fs::write(&src_p, src).unwrap();
        let st1 = std::process::Command::new(&metal_bin)
            .args(["-std=metal4.0", "-O2", "-c"])
            .arg(&src_p)
            .arg("-o")
            .arg(&air_p)
            .status()
            .unwrap();
        assert!(st1.success(), "metal -c {name} failed");
        let st2 = std::process::Command::new("xcrun")
            .args(["-sdk", "macosx", "metallib"])
            .arg(&air_p)
            .arg("-o")
            .arg(&lib_p)
            .status()
            .unwrap();
        assert!(st2.success(), "metallib {name} failed");
        let bytes = std::fs::read(&lib_p).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        bytes
    };

    let cs_rw = dxil_metal::air_tbuf::rewrite_metallib_typed_buffers_info(&compile_msl("cs", cs_msl))
        .expect("rewrite cs metallib");
    assert!(cs_rw.has_read_mask_fc);
    let mut cs_refl = ShaderReflection {
        stage: ShaderStage::Compute,
        function_name: "tbuf_volatile_cs".to_string(),
        resources: Vec::new(),
        needs_function_constants: false,
        function_constants: Vec::new(),
        info: StageInfo::Compute { threadgroup_size: [1, 1, 1] },
        json: String::new(),
    };
    cs_rw.apply_reflection(&mut cs_refl);
    let cs_shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: cs_rw.metallib,
        function_name: "tbuf_volatile_cs".to_string(),
        stage: ShaderStage::Compute,
        reflection: cs_refl,
        key: dxil_metal::hash::hash128(b"tbuf_vol_after_close_cs"),
    });

    let gfx_mlib = compile_msl("gfx", gfx_msl);
    let vs_shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: gfx_mlib.clone(),
        function_name: "tbuf_vol_vs".to_string(),
        stage: ShaderStage::Vertex,
        reflection: ShaderReflection {
            stage: ShaderStage::Vertex,
            function_name: "tbuf_vol_vs".to_string(),
            resources: Vec::new(),
            needs_function_constants: false,
            function_constants: Vec::new(),
            info: StageInfo::Vertex {
                instance_id_index: -1,
                vertex_id_index: -1,
                vertex_output_size_in_bytes: 16,
                needs_draw_params: false,
                inputs: Vec::new(),
            },
            json: String::new(),
        },
        key: dxil_metal::hash::hash128(b"tbuf_vol_after_close_vs"),
    });
    let ps_rw = dxil_metal::air_tbuf::rewrite_metallib_typed_buffers_info(&gfx_mlib)
        .expect("rewrite gfx ps metallib");
    assert!(ps_rw.has_read_mask_fc);
    let mut ps_refl = ShaderReflection {
        stage: ShaderStage::Fragment,
        function_name: "tbuf_vol_ps".to_string(),
        resources: Vec::new(),
        needs_function_constants: false,
        function_constants: Vec::new(),
        info: StageInfo::Fragment { num_render_targets: 1, rt_index_int: 0, discards: false },
        json: String::new(),
    };
    ps_rw.apply_reflection(&mut ps_refl);
    let ps_shader = Arc::new(CompiledShader {
        producer: dxil_metal::ShaderProducer::Msl,
        native_bindings: None,
        metallib: ps_rw.metallib,
        function_name: "tbuf_vol_ps".to_string(),
        stage: ShaderStage::Fragment,
        reflection: ps_refl,
        key: dxil_metal::hash::hash128(b"tbuf_vol_after_close_ps"),
    });

    let mk_buf = |size: u64, label: &str| {
        Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
            label,
        )
        .unwrap()
    };

    let nat_buf = mk_buf(64, "vol_nat_data");
    unsafe {
        std::ptr::write_unaligned(nat_buf.buffer().unwrap().contents().as_ptr() as *mut i32, 777);
    }
    let td = MTLTextureDescriptor::new();
    td.setTextureType(MTLTextureType::TypeTextureBuffer);
    td.setPixelFormat(MTLPixelFormat::R32Sint);
    unsafe { td.setWidth(16) };
    td.setUsage(MTLTextureUsage::ShaderRead);
    td.setStorageMode(MTLStorageMode::Shared);
    let nat_tex = nat_buf
        .buffer()
        .unwrap()
        .newTextureWithDescriptor_offset_bytesPerRow(&td, 0, 64)
        .expect("native texture buffer");
    let nat_entry = DescriptorTableEntry {
        gpu_va: nat_buf.gpu_va,
        texture_view_id: unsafe {
            std::mem::transmute::<MTLResourceID, u64>(nat_tex.gpuResourceID())
        },
        metadata: 64,
    };

    let sw_buf = mk_buf(64, "vol_sw_data");
    unsafe {
        std::ptr::write_unaligned(
            sw_buf.buffer().unwrap().contents().as_ptr() as *mut [i32; 3],
            [-41, 52, -63],
        );
    }
    let sw_entry = DescriptorTableEntry {
        gpu_va: sw_buf.gpu_va,
        texture_view_id: 0,
        metadata: buffer_metadata_sw(24, SwTypedFormat::R32G32B32Sint, DEFAULT_SWIZZLE),
    };

    let volatile_rs_cases = [
        (
            "v10_table",
            RootSignature::new_deferred(RootSignatureDesc {
                version: RootSignatureVersion::V1_0,
                parameters: vec![
                    RootParameter {
                        kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                            range_type: DescriptorRangeType::Srv,
                            num_descriptors: 1,
                            base_shader_register: 0,
                            register_space: 0,
                            flags: 0,
                            offset_in_descriptors_from_table_start:
                                rs_flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
                        }]),
                        visibility: 0,
                    },
                    RootParameter {
                        kind: RootParameterKind::Descriptor(
                            RootDescriptorKind::Uav,
                            RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                        ),
                        visibility: 0,
                    },
                ],
                static_samplers: Vec::new(),
                flags: 0,
            }),
        ),
        (
            "v11_volatile",
            RootSignature::new_deferred(RootSignatureDesc {
                version: RootSignatureVersion::V1_1,
                parameters: vec![
                    RootParameter {
                        kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                            range_type: DescriptorRangeType::Srv,
                            num_descriptors: 1,
                            base_shader_register: 0,
                            register_space: 0,
                            flags: rs_flags::DESCRIPTORS_VOLATILE,
                            offset_in_descriptors_from_table_start:
                                rs_flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
                        }]),
                        visibility: 0,
                    },
                    RootParameter {
                        kind: RootParameterKind::Descriptor(
                            RootDescriptorKind::Uav,
                            RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                        ),
                        visibility: 0,
                    },
                ],
                static_samplers: Vec::new(),
                flags: 0,
            }),
        ),
        (
            "sm66_heap_di",
            RootSignature::new_deferred(RootSignatureDesc {
                version: RootSignatureVersion::V1_1,
                parameters: vec![
                    RootParameter {
                        kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                            range_type: DescriptorRangeType::Srv,
                            num_descriptors: 1,
                            base_shader_register: 0,
                            register_space: 0,
                            flags: 0,
                            offset_in_descriptors_from_table_start:
                                rs_flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
                        }]),
                        visibility: 0,
                    },
                    RootParameter {
                        kind: RootParameterKind::Descriptor(
                            RootDescriptorKind::Uav,
                            RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                        ),
                        visibility: 0,
                    },
                ],
                static_samplers: Vec::new(),
                flags: rs_flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
            }),
        ),
    ];

    let q = Queue::new(ListType::Direct, "vol_tbuf_q").unwrap();
    for (case_name, rs) in volatile_rs_cases {
        crate::metal::views::reset_sw_typed_masks_for_test();
        let pso = Arc::new(
            ComputePipeline::new_test_from_shader_with_rs(
                rs.clone(),
                cs_shader.clone(),
                [1, 1, 1],
                case_name,
            )
            .expect("compile volatile compute PSO"),
        );
        assert!(
            pso.tbuf_spec.is_none(),
            "{case_name}: volatile read root signature must pin read mask to conservative u64::MAX"
        );

        let desc_buf = mk_buf(64, "vol_desc_slot");
        let out_buf = mk_buf(64, "vol_out");
        unsafe {
            std::ptr::copy_nonoverlapping(
                nat_entry.to_bytes().as_ptr(),
                desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
                24,
            );
            std::ptr::write_bytes(out_buf.buffer().unwrap().contents().as_ptr() as *mut u8, 0, 16);
        }

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, desc_buf.gpu_va).unwrap();
        list.compute_root.set_descriptor(1, out_buf.gpu_va).unwrap();
        list.set_compute_pipeline(pso);
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();

        // Update the volatile descriptor slot AFTER Close() and BEFORE ExecuteCommandLists().
        crate::metal::views::note_sw_typed_view(SwTypedFormat::R32G32B32Sint, false, false);
        unsafe {
            std::ptr::copy_nonoverlapping(
                sw_entry.to_bytes().as_ptr(),
                desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
                24,
            );
        }

        q.submit(&[&list.cb]);
        q.wait_idle();
        let got = unsafe {
            std::ptr::read_unaligned(out_buf.buffer().unwrap().contents().as_ptr() as *const [i32; 4])
        };
        assert_eq!(
            got,
            [-41, 52, -63, 1],
            "{case_name}: closed command list must decode volatile RGB32 software SRV written after Close()"
        );
    }

    crate::metal::views::reset_sw_typed_masks_for_test();
    let gfx_vol_rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                range_type: DescriptorRangeType::Srv,
                num_descriptors: 1,
                base_shader_register: 0,
                register_space: 0,
                flags: rs_flags::DESCRIPTORS_VOLATILE,
                offset_in_descriptors_from_table_start: rs_flags::DESCRIPTOR_RANGE_OFFSET_APPEND,
            }]),
            visibility: 0,
        }],
        static_samplers: Vec::new(),
        flags: 0,
    });
    const RGBA32_SINT: u32 = 4;
    let gfx = Arc::new(
        GraphicsPipeline::new_test_from_shaders(
            gfx_vol_rs.clone(),
            vs_shader,
            ps_shader,
            RGBA32_SINT,
            true,
            "tbuf_gfx_vol_after_close",
        )
        .expect("compile volatile graphics PSO"),
    );
    assert!(gfx.tbuf_spec.is_none());
    let _icb_pso = gfx.active_icb_pso().expect("volatile lazy ICB PSO");

    let desc_buf = mk_buf(64, "vol_gfx_desc_slot");
    unsafe {
        std::ptr::copy_nonoverlapping(
            nat_entry.to_bytes().as_ptr(),
            desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
            24,
        );
    }
    let rt = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 2,
            Height: 2,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: RGBA32_SINT,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "vol_gfx_rt",
    )
    .unwrap();

    let rb_buf = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 512,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
        "vol_gfx_rb",
    )
    .unwrap();
    let rb_fp = crate::layout::PlacedFootprint {
        offset: 0,
        format: RGBA32_SINT,
        width: 2,
        height: 2,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    };

    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.gfx_root.set_root_signature(gfx_vol_rs).unwrap();
    list.gfx_root.set_table(0, desc_buf.gpu_va).unwrap();
    list.set_render_targets(vec![TargetView::rtv(&rt, None).unwrap()], None);
    list.gfx.topology = 4;
    list.set_graphics_pipeline(gfx);
    list.set_viewports(vec![MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: 2.0,
        height: 2.0,
        znear: 0.0,
        zfar: 1.0,
    }]);
    list.draw(3, 1, 0, 0).unwrap();
    list.barrier_list(&[crate::metal::cmdlist::Barrier::Transition(
        &rt as *const Resource as usize,
        0x4,   // D3D12_RESOURCE_STATE_RENDER_TARGET
        0x800, // D3D12_RESOURCE_STATE_COPY_SOURCE
    )]);
    list.copy_texture_region(
        crate::metal::cmdlist::CopyLoc::Footprint(&rb_buf, rb_fp),
        [0, 0, 0],
        crate::metal::cmdlist::CopyLoc::Subresource(&rt, 0),
        None,
    )
    .unwrap();
    list.close().unwrap();

    crate::metal::views::note_sw_typed_view(SwTypedFormat::R32G32B32Sint, false, false);
    unsafe {
        std::ptr::copy_nonoverlapping(
            sw_entry.to_bytes().as_ptr(),
            desc_buf.buffer().unwrap().contents().as_ptr() as *mut u8,
            24,
        );
    }
    q.submit(&[&list.cb]);
    q.wait_idle();

    let got = unsafe {
        std::ptr::read_unaligned(rb_buf.buffer().unwrap().contents().as_ptr() as *const [i32; 4])
    };
    assert_eq!(
        got,
        [-41, 52, -63, 1],
        "closed graphics command list must decode volatile RGB32 software SRV written after Close()"
    );
    let _ = dev;
    crate::metal::views::reset_sw_typed_masks_for_test();
}

#[test]
fn can_elide_null_fragment_guardrails_fail_closed_on_depth_discard_uav_and_masks() {
    use dxil_metal::dxbc::{build_container, FOURCC_DXIL, FOURCC_PSV0};
    use dxil_metal::root_signature::{RootSignature, RootSignatureDesc, RootSignatureVersion};
    use dxil_metal::{CompiledShader, ShaderReflection, ShaderStage, StageInfo};

    let rs = RootSignature::new(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![],
        static_samplers: vec![],
        flags: 0,
    })
    .unwrap();

    let make_dxil = |osg_entries: &[(&str, u32, u32)], depth_out: u8| -> Vec<u8> {
        let mut dxil = vec![0u8; 24];
        dxil[0..4].copy_from_slice(&((6u32 << 4) | 5).to_le_bytes()); // Pixel SM 6.5
        dxil[8..12].copy_from_slice(b"DXIL");
        dxil[12..16].copy_from_slice(&0x105u32.to_le_bytes());
        let mut psv = vec![0u8; 52];
        psv[0..4].copy_from_slice(&48u32.to_le_bytes());
        psv[4] = depth_out;
        let header_end = 8 + osg_entries.len() * 32;
        let mut osg = vec![0u8; header_end];
        osg[0..4].copy_from_slice(&(osg_entries.len() as u32).to_le_bytes());
        osg[4..8].copy_from_slice(&8u32.to_le_bytes());
        for (i, &(name, idx, sv)) in osg_entries.iter().enumerate() {
            let noff = osg.len() as u32;
            osg.extend_from_slice(name.as_bytes());
            osg.push(0);
            let base = 8 + i * 32;
            osg[base + 4..base + 8].copy_from_slice(&noff.to_le_bytes());
            osg[base + 8..base + 12].copy_from_slice(&idx.to_le_bytes());
            osg[base + 12..base + 16].copy_from_slice(&sv.to_le_bytes());
        }
        build_container(&[(FOURCC_DXIL, &dxil), (FOURCC_PSV0, &psv), (*b"OSG1", &osg)])
    };

    let make_sh = |discards: bool, json: &str| CompiledShader {
        producer: dxil_metal::ShaderProducer::Msc,
        native_bindings: None,
        metallib: Vec::new(),
        function_name: "ps_main".into(),
        stage: ShaderStage::Fragment,
        reflection: ShaderReflection {
            stage: ShaderStage::Fragment,
            function_name: "ps_main".into(),
            resources: Vec::new(),
            needs_function_constants: false,
            function_constants: Vec::new(),
            info: StageInfo::Fragment { num_render_targets: 1, rt_index_int: 0, discards },
            json: json.into(),
        },
        key: 0,
    };

    let clean_dxil = make_dxil(&[("SV_Target", 0, 64)], 0);
    let depth_dxil = make_dxil(&[("SV_Depth", 0, 65)], 1);
    let stencil_dxil = make_dxil(&[("SV_StencilRef", 0, 69)], 0);
    let cov_dxil = make_dxil(&[("SV_Coverage", 0, 66)], 0);

    let clean_sh = make_sh(false, r#"{"ResourceUsages": 0, "UsedResources": []}"#);
    let discard_sh = make_sh(true, r#"{"ResourceUsages": 0, "UsedResources": []}"#);
    let buf_uav_sh = make_sh(false, r#"{"ResourceUsages": 4, "UsedResources": []}"#);
    let tex_uav_sh = make_sh(false, r#"{"ResourceUsages": 16, "UsedResources": []}"#);
    let no_json_sh = make_sh(false, "");

    let mut blend_none = crate::state::BlendState {
        alpha_to_coverage: false,
        attachments: [crate::state::ColorBlend {
            write_mask: MTLColorWriteMask::None,
            ..Default::default()
        }; 8],
        dual_source: false,
        uses_blend_constant: false,
        unsupported_logic_ops: Default::default(),
        invalid: Default::default(),
    };
    let mut rtvs = [MTLPixelFormat::Invalid; 8];
    for r in &mut rtvs[..5] {
        *r = MTLPixelFormat::RGBA8Unorm;
    }

    // Pure-color PS with 5 masked-out RTVs or 0 RTVs is elidable.
    assert!(super::can_elide_null_fragment(&clean_dxil, &clean_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(super::can_elide_null_fragment(&clean_dxil, &clean_sh, &rs, &blend_none, &rtvs, 0, false));

    // SV_Depth, SV_StencilRef, SV_Coverage, discard, UAV writes, missing JSON, non-DXBC fail closed.
    assert!(!super::can_elide_null_fragment(&depth_dxil, &clean_sh, &rs, &blend_none, &rtvs, 0, false));
    assert!(!super::can_elide_null_fragment(&stencil_dxil, &clean_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(!super::can_elide_null_fragment(&cov_dxil, &clean_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(!super::can_elide_null_fragment(&clean_dxil, &discard_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(!super::can_elide_null_fragment(&clean_dxil, &buf_uav_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(!super::can_elide_null_fragment(&clean_dxil, &tex_uav_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(!super::can_elide_null_fragment(&clean_dxil, &no_json_sh, &rs, &blend_none, &rtvs, 5, false));
    assert!(!super::can_elide_null_fragment(b"not-dxbc", &clean_sh, &rs, &blend_none, &rtvs, 5, false));

    // Sample mask, alpha-to-coverage, and any non-None write mask prevent elision.
    assert!(!super::can_elide_null_fragment(&clean_dxil, &clean_sh, &rs, &blend_none, &rtvs, 5, true));
    blend_none.alpha_to_coverage = true;
    assert!(!super::can_elide_null_fragment(&clean_dxil, &clean_sh, &rs, &blend_none, &rtvs, 5, false));
    blend_none.alpha_to_coverage = false;
    blend_none.attachments[3].write_mask = MTLColorWriteMask::Red;
    assert!(!super::can_elide_null_fragment(&clean_dxil, &clean_sh, &rs, &blend_none, &rtvs, 5, false));
}

#[test]
fn null_fragment_elision_preserves_5mrt_depth_stencil_and_occlusion_on_gpu() {
    if !crate::metal::run_compat_test() { return; }
    use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
    use crate::metal::descriptor::{heap_kind, DescriptorHeap};
    use crate::metal::query::{heap_type as qh_type, QueryHeap};
    use crate::metal::queue::{ListType, Queue};
    use crate::metal::resource::Resource;
    use crate::state::{BlendDesc, DepthStencilState, RasterState, RenderTargetBlendDesc, StencilFace};
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
    use dxil_metal::root_signature::{
        DescriptorRange, DescriptorRangeType, RootParameter, RootParameterKind, RootSignature,
        RootSignatureDesc, RootSignatureVersion,
    };

    if crate::metal::device().is_none() || dxil_metal::ShaderPipeline::global().is_err() {
        return;
    }

    const RGBA8_UNORM: u32 = 28;
    const D32_S8: u32 = 20;
    const R32_FLOAT: u32 = 41;
    // The vertex fixture exports position only. Use a pure color shader
    // without a COLOR0 input so the native stage interface is valid.
    const PS_DXIL: &[u8] = include_bytes!("../../../tests/fixtures/placed_stencil.ps.dxil");
    const VS_DXIL: &[u8] = include_bytes!("../../../tests/fixtures/read_texture.vs.dxil");

    let mut blend_masked = BlendDesc::default();
    blend_masked.IndependentBlendEnable = 1;
    for rt in &mut blend_masked.RenderTarget[..5] {
        *rt = RenderTargetBlendDesc { RenderTargetWriteMask: 0, ..Default::default() };
    }
    let mut blend_masked_with_enable = blend_masked;
    blend_masked_with_enable.RenderTarget[0].BlendEnable = 1;
    blend_masked_with_enable.RenderTarget[0].SrcBlend = 5; // SRC_ALPHA
    blend_masked_with_enable.RenderTarget[0].DestBlend = 6; // INV_SRC_ALPHA
    blend_masked_with_enable.RenderTarget[0].BlendOp = 1;
    blend_masked_with_enable.RenderTarget[0].SrcBlendAlpha = 2; // ONE
    blend_masked_with_enable.RenderTarget[0].DestBlendAlpha = 1; // ZERO
    blend_masked_with_enable.RenderTarget[0].BlendOpAlpha = 1;

    let ds_write = DepthStencilState {
        depth_compare: MTLCompareFunction::Always,
        depth_write: true,
        front: Some(StencilFace {
            fail: MTLStencilOperation::Replace,
            depth_fail: MTLStencilOperation::Replace,
            pass: MTLStencilOperation::Replace,
            compare: MTLCompareFunction::Always,
            read_mask: 0xff,
            write_mask: 0xff,
        }),
        back: Some(StencilFace {
            fail: MTLStencilOperation::Replace,
            depth_fail: MTLStencilOperation::Replace,
            pass: MTLStencilOperation::Replace,
            compare: MTLCompareFunction::Always,
            read_mask: 0xff,
            write_mask: 0xff,
        }),
        depth_bounds: false,
    };

    // 1) Graphics PSO with 5 masked-out RTVs + pure-color PS -> elided (`pso.ps.is_none()`),
    //    even when `BlendEnable = 1` on a masked-out slot; non-zero write_mask or
    //    partial sample_mask keeps `pso.ps.is_some()`.
    let rs_gfx = RootSignature::new(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                range_type: DescriptorRangeType::Srv,
                num_descriptors: 1,
                base_shader_register: 0,
                register_space: 0,
                offset_in_descriptors_from_table_start: 0,
                flags: 0,
            }]),
            visibility: 0,
        }],
        static_samplers: vec![],
        flags: 0,
    })
    .unwrap();
    let gfx_elided = Arc::new(
        GraphicsPipeline::new(
            rs_gfx.clone(),
            &GraphicsDesc {
                vs: VS_DXIL,
                ps: Some(PS_DXIL),
                blend: blend_masked_with_enable,
                sample_mask: u32::MAX,
                raster: RasterState::default(),
                depth_stencil: ds_write,
                input_layout: vec![],
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![RGBA8_UNORM; 5],
                dsv_format: D32_S8,
                sample_count: 1,
            },
            "null_ps_gfx_elided",
        )
        .unwrap(),
    );
    assert!(gfx_elided.ps.is_none(), "masked-out pure-color PS must be elided on GraphicsPipeline");

    let ds_stencil_eq = DepthStencilState {
        depth_compare: MTLCompareFunction::Always,
        depth_write: false,
        front: Some(StencilFace {
            fail: MTLStencilOperation::Keep,
            depth_fail: MTLStencilOperation::Keep,
            pass: MTLStencilOperation::Keep,
            compare: MTLCompareFunction::Equal,
            read_mask: 0xff,
            write_mask: 0,
        }),
        back: Some(StencilFace {
            fail: MTLStencilOperation::Keep,
            depth_fail: MTLStencilOperation::Keep,
            pass: MTLStencilOperation::Keep,
            compare: MTLCompareFunction::Equal,
            read_mask: 0xff,
            write_mask: 0,
        }),
        depth_bounds: false,
    };
    let gfx_stencil_eq = Arc::new(
        GraphicsPipeline::new(
            rs_gfx.clone(),
            &GraphicsDesc {
                vs: VS_DXIL,
                ps: Some(PS_DXIL),
                blend: blend_masked,
                sample_mask: u32::MAX,
                raster: RasterState::default(),
                depth_stencil: ds_stencil_eq,
                input_layout: vec![],
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![RGBA8_UNORM; 5],
                dsv_format: D32_S8,
                sample_count: 1,
            },
            "null_ps_gfx_stencil_eq",
        )
        .unwrap(),
    );
    assert!(gfx_stencil_eq.ps.is_none());

    let mut blend_partial = blend_masked;
    blend_partial.RenderTarget[4].RenderTargetWriteMask = 0x1;
    let gfx_kept_mask = GraphicsPipeline::new(
        rs_gfx.clone(),
        &GraphicsDesc {
            vs: VS_DXIL,
            ps: Some(PS_DXIL),
            blend: blend_partial,
            sample_mask: u32::MAX,
            raster: RasterState::default(),
            depth_stencil: ds_write,
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![RGBA8_UNORM; 5],
            dsv_format: D32_S8,
            sample_count: 1,
        },
        "null_ps_gfx_kept_mask",
    )
    .unwrap();
    assert!(gfx_kept_mask.ps.is_some(), "non-zero write mask on RT4 must keep PS");

    let gfx_kept_smask = GraphicsPipeline::new(
        rs_gfx.clone(),
        &GraphicsDesc {
            vs: VS_DXIL,
            ps: Some(PS_DXIL),
            blend: blend_masked,
            sample_mask: 0,
            raster: RasterState::default(),
            depth_stencil: ds_write,
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![RGBA8_UNORM; 5],
            dsv_format: D32_S8,
            sample_count: 1,
        },
        "null_ps_gfx_kept_smask",
    )
    .unwrap();
    assert!(gfx_kept_smask.ps.is_some(), "non-full sample_mask must keep PS");

    // 2) Real-GPU execution of the elided 5-MRT GraphicsPipeline under Metal validation:
    //    verifies zero API validation errors, depth updated to VS z=0.0, stencil written,
    //    occlusion query counts all 16 covered pixels, and all 5 color RTVs remain untouched.
    let mk_tex = |fmt: u32, flags: u32, name: &str| {
        Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 4,
                Height: 4,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: fmt,
                SampleCount: 1,
                Flags: flags,
                ..Default::default()
            },
            &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
            name,
        )
        .unwrap()
    };
    let rts: Vec<Resource> = (0..5)
        .map(|i| mk_tex(RGBA8_UNORM, resource_flags::ALLOW_RENDER_TARGET, &format!("null_ps_rt{i}")))
        .collect();
    let dsv_tex = mk_tex(D32_S8, resource_flags::ALLOW_DEPTH_STENCIL, "null_ps_dsv");
    let srv_tex = mk_tex(RGBA8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "null_ps_srv_green");
    let srv_rtv = TargetView::rtv(&srv_tex, None).unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "null_ps_heap").unwrap();
    unsafe {
        let e0 = crate::metal::views::srv_entry(Some(&srv_tex), None).unwrap();
        std::ptr::copy_nonoverlapping(e0.as_ptr(), heap.cpu_base as *mut u8, 24);
    }

    let mk_rb = |size: u64, name: &str| {
        Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            },
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            name,
        )
        .unwrap()
    };
    let rb_rt0 = mk_rb(4 * 256, "null_ps_rb_rt0");
    let rb_depth = mk_rb(4 * 256, "null_ps_rb_depth");
    let rb_occ = mk_rb(64, "null_ps_rb_occ");

    let rtvs: Vec<TargetView> = rts.iter().map(|r| TargetView::rtv(r, None).unwrap()).collect();
    let dsv = TargetView::dsv(&dsv_tex, None).unwrap();
    let qh = QueryHeap::new(qh_type::OCCLUSION, 4).unwrap();
    let q = Queue::new(ListType::Direct, "null_ps queue").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    unsafe {
        list.clear_rtv(&srv_rtv, [0.0, 1.0, 0.0, 1.0], &[]).unwrap();
        for rtv in &rtvs {
            list.clear_rtv(rtv, [0.0, 1.0, 0.0, 1.0], &[]).unwrap();
        }
        list.clear_dsv(&dsv, true, 1.0, true, 0, &[]).unwrap();
    }
    list.barrier_list(&[crate::metal::cmdlist::Barrier::Transition(
        &srv_tex as *const Resource as usize,
        0x4,  // RENDER_TARGET
        0x40, // NON_PIXEL_SHADER_RESOURCE
    )]);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.set_render_targets(rtvs, Some(dsv));
    list.set_viewports(vec![MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: 4.0,
        height: 4.0,
        znear: 0.0,
        zfar: 1.0,
    }]);
    list.set_stencil_ref(0x5A);
    list.gfx.topology = 4;
    list.gfx_root.set_root_signature(rs_gfx).unwrap();
    list.gfx_root.set_table(0, heap.gpu_base).unwrap();
    list.set_graphics_pipeline(gfx_elided);
    list.begin_occlusion(&qh, 0, false).unwrap();
    list.draw(3, 1, 0, 0).unwrap();
    list.end_occlusion(&qh, 0).unwrap();
    // Verify stencil was written to 0x5A: Equal(0x5A) passes all 16 pixels, Equal(0x5B) passes 0.
    list.set_graphics_pipeline(gfx_stencil_eq);
    list.set_stencil_ref(0x5A);
    list.begin_occlusion(&qh, 1, false).unwrap();
    list.draw(3, 1, 0, 0).unwrap();
    list.end_occlusion(&qh, 1).unwrap();
    list.set_stencil_ref(0x5B);
    list.begin_occlusion(&qh, 2, false).unwrap();
    list.draw(3, 1, 0, 0).unwrap();
    list.end_occlusion(&qh, 2).unwrap();
    list.resolve_occlusion(&qh, 0, 3, &rb_occ, 0).unwrap();
    list.barrier_list(&[
        crate::metal::cmdlist::Barrier::Transition(&rts[0] as *const Resource as usize, 0x4, 0x800),
        crate::metal::cmdlist::Barrier::Transition(&dsv_tex as *const Resource as usize, 0x10, 0x800),
    ]);
    let fp_rt = crate::layout::PlacedFootprint {
        offset: 0,
        format: RGBA8_UNORM,
        width: 4,
        height: 4,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    };
    let fp_depth = crate::layout::PlacedFootprint {
        offset: 0,
        format: R32_FLOAT,
        width: 4,
        height: 4,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    };
    list.copy_texture_region(
        CopyLoc::Footprint(&rb_rt0, fp_rt),
        [0, 0, 0],
        CopyLoc::Subresource(&rts[0], 0),
        None,
    )
    .unwrap();
    list.copy_texture_region(
        CopyLoc::Footprint(&rb_depth, fp_depth),
        [0, 0, 0],
        CopyLoc::Subresource(&dsv_tex, 0),
        None,
    )
    .unwrap();
    list.close().unwrap();
    q.submit(&[&list.cb]);
    q.wait_idle();

    let rt0_px = unsafe { std::ptr::read_unaligned(rb_rt0.buffer().unwrap().contents().as_ptr() as *const u32) };
    let depth_f = unsafe { std::ptr::read_unaligned(rb_depth.buffer().unwrap().contents().as_ptr() as *const f32) };
    let occ_cnts = unsafe { std::ptr::read_unaligned(rb_occ.buffer().unwrap().contents().as_ptr() as *const [u64; 3]) };
    assert_eq!(rt0_px, 0xff00_ff00, "masked-out RT0 must remain untouched green");
    assert!(depth_f.abs() < 1e-4, "depth buffer must be updated to VS triangle z=0.0, got {depth_f}");
    assert_eq!(occ_cnts[0], 16, "occlusion query must count all 16 covered pixels even with elided null PS");
    assert_eq!(occ_cnts[1], 16, "stencil Equal(0x5A) must pass all 16 pixels written by elided null PS");
    assert_eq!(occ_cnts[2], 0, "stencil Equal(0x5B) must reject all pixels written as 0x5A");
}

#[test]
fn linked_emulated_stage_requests_agree_on_compatibility_flags() {
    use dxil_metal::compat::VERTEX_POSITION_INF_TO_NAN;
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: Vec::new(),
        static_samplers: Vec::new(),
        flags: 0,
    });
    let blend = crate::state::blend_state(&crate::state::BlendDesc::default());
    let make_desc = |topology_type: u32| GraphicsDesc {
        vs: &[],
        ps: Some(&[]),
        blend: crate::state::BlendDesc::default(),
        sample_mask: u32::MAX,
        raster: crate::state::RasterState::default(),
        depth_stencil: crate::state::DepthStencilState::default(),
        input_layout: Vec::new(),
        strip_cut: 0,
        topology_type,
        rtv_formats: vec![28],
        dsv_format: 40,
        sample_count: 1,
    };
    let desc = make_desc(4);

    // Tessellation stages are statically linked (VS+stage_in+HS, GS/DS+HS+DS),
    // so every non-pixel stage must carry identical compatibility flags including
    // VERTEX_POSITION_INF_TO_NAN to avoid MSC module-flag link conflicts.
    for native in [false, true] {
        for gs in [None, Some(&[][..])] {
            let reqs = TessellationRequests::new(&desc, &[], &[], gs, &rs, &blend, native);
            let vs_f = reqs.vertex().options.compatibility_flags;
            let hs_f = reqs.hull().options.compatibility_flags;
            let ds_f = reqs.domain().options.compatibility_flags;
            assert_ne!(vs_f & VERTEX_POSITION_INF_TO_NAN, 0, "native={native} VS missing INF_TO_NAN");
            assert_eq!(vs_f, hs_f, "native={native} VS/HS compat flag mismatch");
            assert_eq!(vs_f, ds_f, "native={native} VS/DS compat flag mismatch");
            if let Some(g) = reqs.geometry() {
                assert_eq!(vs_f, g.options.compatibility_flags, "native={native} VS/GS compat flag mismatch");
            }
        }
    }

    // Geometry emulation links VS+stage_in separately from GS, and GS emits final clip positions.
    let tri_desc = make_desc(3);
    for native in [false, true] {
        let reqs = GeometryRequests::new(&tri_desc, &[], &rs, &blend, native);
        assert_ne!(
            reqs.geometry().options.compatibility_flags & VERTEX_POSITION_INF_TO_NAN,
            0,
            "native={native} GS missing INF_TO_NAN"
        );
        assert_eq!(
            reqs.vertex().options.stage_in_mode,
            dxil_metal::StageInMode::SeparateFunction
        );
    }

    // Ordinary graphics VS and portable mesh MS sanitize Inf positions; VS/PS agree on ordered routing.
    let (g_vs, g_ps) = graphics::graphics_options(&tri_desc, &blend);
    assert_ne!(g_vs.compatibility_flags & VERTEX_POSITION_INF_TO_NAN, 0);
    assert_eq!(g_vs.native_ordered_routing, g_ps.native_ordered_routing);
    assert_ne!(portable_mesh_options().compatibility_flags & VERTEX_POSITION_INF_TO_NAN, 0);
}
