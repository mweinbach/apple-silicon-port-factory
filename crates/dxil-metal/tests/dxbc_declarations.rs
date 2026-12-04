//! Project-authored declaration streams. No shader compiler is needed for the
//! ordinary tests. The optional reference comparison reads a local capture.

use dxil_metal::dxbc::{build_container, Container, PsvResource};
use dxil_metal::{DescriptorRangeType as Ty, RootParameterLayoutKind, RootSignatureDesc};

fn program(tag: [u8; 4], version: u32, body: &[u32]) -> Vec<u8> {
    let bytes: Vec<_> = [version, body.len() as u32 + 2]
        .iter()
        .chain(body)
        .flat_map(|w| w.to_le_bytes())
        .collect();
    build_container(&[(tag, &bytes)])
}

fn binding(res_type: u32, kind: u32, space: u32, lo: u32, hi: u32) -> PsvResource {
    PsvResource {
        res_type,
        kind,
        space,
        lower_bound: lo,
        upper_bound: hi,
    }
}

#[test]
fn stripped_shdr_distinguishes_no_resources_from_missing_metadata() {
    let bytes = program(*b"SHDR", 0x10040, &[0x0100003e]);
    let c = Container::parse(&bytes).unwrap();
    assert_eq!(c.psv_resources(), None);
    assert_eq!(c.declared_resources(), Some(vec![]));
    assert_eq!(c.legacy_declarations().unwrap().threadgroup_size, None);
    assert!(RootSignatureDesc::covering_dxil(&bytes)
        .unwrap()
        .parameters
        .is_empty());
    let missing = build_container(&[(*b"ISGN", &[0; 8])]);
    assert_eq!(
        Container::parse(&missing).unwrap().declared_resources(),
        None
    );
    assert!(RootSignatureDesc::covering_dxil(&missing).is_none());
}

#[test]
fn original_shex_covers_sparse_bindings_kinds_and_numthreads_without_rdef() {
    #[rustfmt::skip]
    let bytes = program(*b"SHEX", 0x50050, &[
        0x04000859, 0x00208e46, 9, 128, // b9, 128 vectors (one slot)
        0x0300005a, 0x00106000, 4,     // s4
        0x04001858, 0x00107000, 2, 0x5555, // Texture2D t2
        0x030000a1, 0x00107000, 17, // raw t17
        0x040000a2, 0x00107000, 23, 16, // structured t23
        0x0400089c, 0x0011e000, 3, 0x4444, // typed buffer u3
        0x0300009d, 0x0011e000, 4, // raw u4
        0x0480009e, 0x0011e000, 6, 16, // structured u6 with counter
        0x0400009b, 8, 4, 2,
        0x00001835, 6, 0x0300009d, 0x0011e000, 7, 0, // immediate data, not u7
        0x0100003e,
    ]);
    let c = Container::parse(&bytes).unwrap();
    let d = c.legacy_declarations().unwrap();
    assert_eq!(d.threadgroup_size, Some([8, 4, 2]));
    assert_eq!(
        d.resources,
        [
            binding(2, 13, 0, 9, 9),
            binding(1, 14, 0, 4, 4),
            binding(3, 2, 0, 2, 2),
            binding(4, 11, 0, 17, 17),
            binding(5, 12, 0, 23, 23),
            binding(6, 10, 0, 3, 3),
            binding(7, 11, 0, 4, 4),
            binding(9, 12, 0, 6, 6),
        ]
    );
    let layout = RootSignatureDesc::covering_dxil(&bytes).unwrap().layout();
    assert_eq!(layout.parameters.len(), 2);
    let RootParameterLayoutKind::DescriptorTable { ranges, .. } = &layout.parameters[0].kind else {
        panic!()
    };
    assert_eq!(
        (ranges[0].range_type, ranges[0].num_descriptors),
        (Ty::Cbv, Some(1))
    );
    assert_eq!(
        (ranges[4].range_type, ranges[4].byte_offset),
        (Ty::Uav, 4 * 24)
    );
    assert!(matches!(
        layout.parameters[1].kind,
        RootParameterLayoutKind::DescriptorTable { sampler: true, .. }
    ));
}

#[test]
fn sm51_uses_bounds_and_space_instead_of_range_id() {
    #[rustfmt::skip]
    let bytes = program(*b"SHEX", 0x51, &[
        0x07000059, 0x00308e46, 0, 2, 5, 4, 7,
        0x0600005a, 0x00306000, 1, 8, 9, 11,
        0x07005058, 0x00307000, 2, 10, u32::MAX, 0x5555, 4,
        0x0700009e, 0x0031e000, 3, 0, 2, 16, 12,
        0x0100003e,
    ]);
    assert_eq!(
        Container::parse(&bytes)
            .unwrap()
            .declared_resources()
            .unwrap(),
        [
            binding(2, 13, 7, 2, 5),
            binding(1, 14, 11, 8, 9),
            binding(3, 9, 4, 10, u32::MAX),
            binding(8, 12, 12, 0, 2),
        ]
    );
}

#[test]
fn unknown_or_partial_programs_never_produce_a_partial_root() {
    for (version, tail) in [
        (0x50, vec![0x04001858, 0x00107000, 3]), // truncated
        (0x50, vec![0x0300009d, 0x0091e000, 0]), // relative index
        (0x50, vec![0x0300009d, 0x00107000, 0]), // wrong operand file
        (0x50, vec![0x01000078]),                // interface dispatch
        (0x50, vec![0x010007ff]),                // unknown opcode
        (0x50, vec![0x35, u32::MAX]),            // bad custom data
        (0x50, vec![0]),                         // zero length
        (0x50050, vec![0x0100003e]),             // missing numthreads
        (0x50050, vec![0x0400009b, 0, 1, 1]),
        (0x50050, vec![0x0400009b, 8, 8, 1, 0x0400009b, 1, 1, 1]),
    ] {
        let bytes = program(
            *b"SHEX",
            version,
            &[&[0x0300005a, 0x00106000, 4][..], &tail].concat(),
        );
        let c = Container::parse(&bytes).unwrap();
        assert!(c.legacy_declarations().is_err(), "{tail:x?}");
        assert_eq!(c.declared_resources(), None);
        assert!(RootSignatureDesc::covering_dxil(&bytes).is_none());
    }
}

#[test]
#[ignore = "reference comparison requires PORT_TEST_DXBC_MANIFEST and DXILConv"]
fn compare_original_declarations_to_dxilconv() {
    use dxil_metal::{pso_manifest::PortablePsoManifest, CompilerPolicy};
    use std::collections::BTreeSet;
    assert_eq!(CompilerPolicy::from_env().unwrap(), CompilerPolicy::Msc);
    let m =
        PortablePsoManifest::load(std::env::var_os("PORT_TEST_DXBC_MANIFEST").unwrap()).unwrap();
    assert!(m.clean_tail);
    let hashes: BTreeSet<_> = m
        .entries
        .iter()
        .flat_map(|e| e.recipe.blob_hashes())
        .collect();
    let mut count = 0;
    let mut psv_count = 0;
    for hash in hashes {
        let b = m.read_blob(hash).unwrap();
        let Ok(c) = Container::parse(&b) else {
            continue;
        };
        if !c.is_sm4_bytecode() {
            if let Some(psv) = c.psv_resources() {
                assert_eq!(c.declared_resources(), Some(psv), "{hash:032x}");
                psv_count += 1;
            }
            continue;
        }
        let d = c.legacy_declarations().unwrap();
        let cv = dxil_metal::dxilconv::convert_signed(&b).unwrap();
        let reference = Container::parse(&cv).unwrap();
        // DXILConv emits the old PSV stride without kinds. Compare all ranges,
        // classes and root layout. Declaration kinds are tested separately.
        let mut ranges = d.resources;
        for r in &mut ranges {
            r.kind = 0;
        }
        assert_eq!(ranges, reference.psv_resources().unwrap(), "{hash:032x}");
        assert_eq!(
            RootSignatureDesc::covering_dxil(&b).unwrap(),
            RootSignatureDesc::covering_dxil(&cv).unwrap(),
            "{hash:032x}"
        );
        count += 1;
    }
    assert_ne!(count, 0, "capture contains no legacy programs");
    eprintln!("{count} original DXBC declaration sets and covering roots matched the reference");
    eprintln!("{psv_count} original PSV lists were preserved");
}
