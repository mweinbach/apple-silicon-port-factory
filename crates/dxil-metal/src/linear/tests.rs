use super::*;
use crate::runtime::DescriptorTableEntry as Entry;
use crate::{RootSignatureDesc, StageInfo};

const DXIL: &[u8] = include_bytes!("../../tests/fixtures/linear_bindings.cs.dxil");

fn desc() -> RootSignatureDesc {
    RootSignatureDesc::from_blob(DXIL).unwrap()
}

fn slots() -> Vec<Slot> {
    // Different order from both PSV and MSC, with a gap and a non-24-aligned offset.
    [
        (Class::Uav, 2, 1, 0),
        (Class::Srv, 2, 7, 56),
        (Class::Srv, 2, 6, 32),
        (Class::Cbv, 1, 2, 80),
        (Class::Srv, 2, 3, 104),
        (Class::Cbv, 1, 3, 128),
    ]
    .into_iter()
    .map(|(class, space, register, offset)| Slot {
        register: Register {
            class,
            space,
            register,
        },
        offset,
    })
    .collect()
}

fn image(rs: &RootSignature) -> Vec<u8> {
    let l = rs.layout();
    let mut args = l.new_argument_buffer();
    args.set_constants(l, 0, 0, &[11, 22, 33]);
    args.set_root_descriptor(l, 1, 0x1100);
    args.set_root_descriptor(l, 2, 0x2020);
    args.set_descriptor_table(l, 3, 0x3000);
    args.bytes
}

struct Resources {
    output: Entry,
    remaining: u64,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            output: Entry::buffer(0x6000, 64),
            remaining: 224,
        }
    }
}

impl Bindings for Resources {
    fn table(&self, sampler: bool, base: u64, index: u32) -> Result<Entry, String> {
        assert!(!sampler);
        assert_eq!(base, 0x3000);
        Ok(match index {
            3 => Entry::buffer(0x4000, 32),
            4 => Entry::buffer(0x5000, 48),
            5 => self.output,
            _ => panic!("wrong index {index}"),
        })
    }
    fn static_sampler(&self, _: u64, _: u32) -> Result<Entry, String> {
        unreachable!()
    }
    fn buffer(&self, va: u64, _: bool) -> Option<(usize, u64)> {
        let len = match va {
            0x1100 => 256,
            0x2020 => self.remaining,
            0x4000 | 0x5000 | 0x6000 => 64,
            _ => return None,
        };
        Some((va as usize, len))
    }
    fn texture_2d(&self, _: u64, _: bool) -> Option<usize> {
        unreachable!()
    }
    fn sampler(&self, _: u64) -> bool {
        unreachable!()
    }
}

#[test]
fn native_offsets_preserve_ranges_root_extents_and_padded_constants() {
    let rs = RootSignature::new_deferred(desc());
    let plan = Layout::parse(&rs, DXIL)
        .unwrap()
        .with_offsets(&slots())
        .unwrap();
    assert_eq!((plan.image_bytes(), plan.upload_bytes()), (152, 512));
    let mut dst = [0xcd; 520];
    plan.encode_live(&image(&rs), &Resources::default(), 0x8000, &mut dst)
        .unwrap();
    for (offset, address, bytes) in [
        (0, 0x6000, 64),
        (32, 0x4000, 32),
        (56, 0x5000, 48),
        (80, 0x8100, 12),
        (104, 0x2020, 224),
        (128, 0x1100, 256),
    ] {
        assert_eq!(
            dst[offset..offset + 24],
            Entry::buffer(address, bytes).to_bytes()
        );
    }
    assert_eq!(dst[24..32], [0; 8]);
    assert_eq!(dst[152..256], [0; 104]);
    assert_eq!(dst[256..268], image(&rs)[..12]);
    assert_eq!(dst[268..512], [0; 244]);
    assert_eq!(dst[512..], [0xcd; 8]);
}

#[test]
fn volatile_is_snapshot_only_even_for_implicit_v10_and_unused_direct_heap_permission_is_ok() {
    for version in [
        RootSignatureVersion::V1_0,
        RootSignatureVersion::V1_1,
        RootSignatureVersion::V1_2,
    ] {
        let mut d = desc();
        d.version = version;
        d.flags |= flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
        if version != RootSignatureVersion::V1_0 {
            let RootParameterKind::DescriptorTable(r) = &mut d.parameters[3].kind else {
                unreachable!()
            };
            r[1].flags = flags::DESCRIPTORS_VOLATILE;
        }
        let rs = RootSignature::new_deferred(d);
        let layout = Layout::parse(&rs, DXIL).unwrap();
        assert!(layout.require_live().unwrap_err().contains("volatile"));
        let plan = layout.with_offsets(&slots()).unwrap();
        let mut dst = [0xcd; 512];
        assert!(plan
            .encode_live(&[], &Resources::default(), 0, &mut dst)
            .unwrap_err()
            .contains("volatile"));
        assert_eq!(dst, [0xcd; 512]);
        plan.encode_snapshot(&image(&rs), &Resources::default(), 0x8000, &mut dst)
            .unwrap();
    }
}

#[test]
fn refuse_null_unknown_alias_counter_overrun_and_truncation() {
    let rs = RootSignature::new_deferred(desc());
    let plan = Layout::parse(&rs, DXIL)
        .unwrap()
        .with_offsets(&slots())
        .unwrap();
    let check = |r: &Resources| {
        plan.encode_live(&image(&rs), r, 0x8000, &mut [0; 512])
            .unwrap_err()
    };
    for (output, why) in [
        (Entry::NULL, "null"),
        (Entry::buffer(0x7000, 64), "unknown"),
        (Entry::buffer(0x4000, 64), "more than once"),
        (Entry::buffer(0x6000, 65), "out-of-bounds"),
        (
            Entry {
                gpu_va: 0x6000,
                texture_view_id: 9,
                metadata: 64,
            },
            "counter",
        ),
        (Entry::buffer(0x6000, 1 << 63), "metadata"),
    ] {
        let err = check(&Resources {
            output,
            ..Default::default()
        });
        assert!(err.contains("u1, space 2") && err.contains(why), "{err}");
    }
    assert!(check(&Resources {
        remaining: 1 << 32,
        ..Default::default()
    })
    .contains("32 bits"));
    let r = Resources::default();
    assert!(plan
        .encode_live(&image(&rs)[..31], &r, 0x8000, &mut [0; 512])
        .is_err());
    assert!(plan
        .encode_live(&image(&rs), &r, 0x8000, &mut [0; 511])
        .is_err());
    for gpu in [0, 1, u64::MAX - 255] {
        assert!(plan
            .encode_live(&image(&rs), &r, gpu, &mut [0; 512])
            .is_err());
    }
}

#[test]
fn reject_missing_ambiguous_invisible_and_invalid_append_sources() {
    let mut d = desc();
    d.parameters[1].visibility = 1;
    assert!(Layout::parse(&RootSignature::new_deferred(d), DXIL).is_err());
    let mut d = desc();
    d.parameters.push(d.parameters[0].clone());
    assert!(Layout::parse(&RootSignature::new_deferred(d), DXIL).is_err());
    let mut d = desc();
    let RootParameterKind::DescriptorTable(r) = &mut d.parameters[3].kind else {
        unreachable!()
    };
    r[0].num_descriptors = flags::UNBOUNDED;
    r[1].offset_in_descriptors_from_table_start = flags::DESCRIPTOR_RANGE_OFFSET_APPEND;
    assert!(Layout::parse(&RootSignature::new_deferred(d), DXIL).is_err());
}

#[test]
fn reject_split_arrays_unknown_promises_and_oversized_roots() {
    let invalid = |d| assert!(Layout::parse(&RootSignature::new_deferred(d), DXIL).is_err());
    let mut d = desc();
    let RootParameterKind::DescriptorTable(r) = &mut d.parameters[3].kind else {
        unreachable!()
    };
    r[0].num_descriptors = 1;
    let mut second = r[0];
    second.base_shader_register += 1;
    second.offset_in_descriptors_from_table_start += 1;
    r.insert(1, second);
    invalid(d);
    for flags in [6, 9, 0x10000, 0x80000000] {
        let mut d = desc();
        let RootParameterKind::DescriptorTable(r) = &mut d.parameters[3].kind else {
            unreachable!()
        };
        r[0].flags = flags;
        invalid(d);
    }
    let mut d = desc();
    let RootParameterKind::Descriptor(_, raw) = &mut d.parameters[1].kind else {
        unreachable!()
    };
    raw.flags = 1;
    invalid(d);
    let mut d = desc();
    let RootParameterKind::Constants {
        num_32bit_values, ..
    } = &mut d.parameters[0].kind
    else {
        unreachable!()
    };
    *num_32bit_values = 64;
    invalid(d);
}

#[test]
fn reject_incomplete_duplicate_overlapping_misaligned_and_split_destinations() {
    let rs = RootSignature::new_deferred(desc());
    let check = |s: &[Slot]| assert!(Layout::parse(&rs, DXIL).unwrap().with_offsets(s).is_err());
    check(&slots()[1..]);
    let mut s = slots();
    s[1].register = s[0].register;
    check(&s);
    for offset in [8, 57, 152, u32::MAX - 7] {
        let mut s = slots();
        s[1].offset = offset;
        check(&s);
    }
    let reflection = ShaderReflection {
        stage: ShaderStage::Compute,
        function_name: "main".into(),
        needs_function_constants: false,
        function_constants: vec![],
        info: StageInfo::Compute {
            threadgroup_size: [8, 1, 1],
        },
        json: String::new(),
        resources: vec![crate::ResourceLocation {
            resource_type: ResourceType::Srv,
            space: 2,
            slot: 6,
            top_level_offset: 0,
            size_bytes: 48,
            name: String::new(),
        }],
    };
    assert!(Layout::parse(&rs, DXIL)
        .unwrap()
        .with_reflection(&reflection)
        .unwrap_err()
        .contains("24-byte"));
}

#[test]
fn reject_direct_heaps_missing_feature_evidence_and_unsupported_psv() {
    let rs = RootSignature::new_deferred(desc());
    let c = Container::parse(DXIL).unwrap();
    let dxil = c.part(FOURCC_DXIL).unwrap();
    let psv = c.part(FOURCC_PSV0).unwrap();
    let reject = |sfi: &[u8], psv: &[u8]| {
        let b = crate::dxbc::build_container(&[
            (FOURCC_DXIL, dxil),
            (FOURCC_SFI0, sfi),
            (FOURCC_PSV0, psv),
        ]);
        assert!(Layout::parse(&rs, &b).is_err());
    };
    for bit in [25, 26] {
        reject(&(1u64 << bit).to_le_bytes(), psv);
    }
    reject(&[], psv);
    let first = 12 + u32::from_le_bytes(psv[..4].try_into().unwrap()) as usize;
    for (field, value) in [(0, 9u32), (12, u32::MAX), (12, 10000), (16, 10)] {
        let mut bad = psv.to_vec();
        bad[first + field..first + field + 4].copy_from_slice(&value.to_le_bytes());
        reject(&[0; 8], &bad);
    }
}
