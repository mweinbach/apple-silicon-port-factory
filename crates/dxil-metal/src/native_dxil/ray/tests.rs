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
