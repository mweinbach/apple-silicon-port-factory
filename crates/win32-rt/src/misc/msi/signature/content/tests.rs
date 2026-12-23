// Structural fixtures deliberately have no signer. Matching content alone
// must never be treated as evidence of a certificate or trusted chain.
use super::*;
use std::io::Write;

fn der(tag: u8, bytes: &[u8]) -> Vec<u8> {
    assert!(bytes.len() < 256);
    let mut value = vec![tag];
    if bytes.len() >= 128 {
        value.push(0x81);
    }
    value.push(bytes.len() as u8);
    value.extend_from_slice(bytes);
    value
}

fn envelope(digest: &[u8], msi: bool) -> Vec<u8> {
    let attribute = if msi {
        let mut sip = der(2, &[1]);
        sip.extend(der(4, &INSTALLER));
        for _ in 0..5 {
            sip.extend(der(2, &[0]));
        }
        [der(6, SIP_INFO), der(0x30, &sip)].concat()
    } else {
        [der(6, CABINET), der(0x30, &[3, 1, 0])].concat()
    };
    let mut algorithm = der(6, &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1]);
    algorithm.extend(der(5, &[]));
    let mut hash = der(0x30, &algorithm);
    hash.extend(der(4, digest));
    let mut indirect = der(0x30, &attribute);
    indirect.extend(der(0x30, &hash));
    let mut content = der(6, INDIRECT);
    content.extend(der(0xa0, &der(0x30, &indirect)));
    let mut signed = der(2, &[1]);
    signed.extend(der(0x31, &der(0x30, &algorithm)));
    signed.extend(der(0x30, &content));
    signed.extend(der(0x31, &[]));
    let mut outer = der(6, SIGNED_DATA);
    outer.extend(der(0xa0, &der(0x30, &signed)));
    der(0x30, &outer)
}

#[test]
fn cabinet_signature_reserve_is_bounded_and_only_checked_bytes_reach_trust() {
    let mut cab = vec![0; 80];
    cab[..4].copy_from_slice(b"MSCF");
    cab[8] = 80;
    cab[16] = 68;
    cab[24] = 3;
    cab[25] = 1;
    cab[26] = 1;
    cab[30] = 4;
    cab[36] = 20;
    cab[42] = 16;
    cab[44] = 80;
    cab[60] = 76;
    // CFHEADER minus its checksum, plus reserve member one and body.
    let input = [&cab[..4], &cab[8..36], &[0, 0], &cab[60..]].concat();
    let digest = Digest::Sha256.hash(&input);
    let cms = envelope(&digest, false);
    let size = (cms.len() + 7) & !7;
    cab[48..52].copy_from_slice(&(size as u32).to_le_bytes());
    cab.extend(&cms);
    cab.resize(80 + size, 0);
    assert_eq!(cabinet(&cab), Ok(cms.as_slice()));
    for i in 0..cab.len() {
        assert!(cabinet(&cab[..i]).is_err());
    }
    cab[4] = 0xfe;
    assert_eq!(cabinet(&cab), Ok(cms.as_slice()));
    for i in [8, 16, 30, 40, 44, 48, 55, 63, 79, 81] {
        let mut edited = cab.clone();
        edited[i] = 0xff;
        assert!(cabinet(&edited).is_err(), "{i}");
    }
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let name = to_wide_z(r"Q:\signed.cab");
    let file = root.0.join("signed.cab");
    std::fs::write(&file, &cab).unwrap();
    unsafe {
        let mut cert = std::ptr::dangling_mut::<c_void>();
        assert_ne!(
            MsiGetFileSignatureInformationW(name.as_ptr(), 1, &mut cert, null_mut(), null_mut()),
            S_OK
        );
        assert!(cert.is_null());
        cab[65] ^= 0x10;
        std::fs::write(&file, &cab).unwrap();
        assert_eq!(
            MsiGetFileSignatureInformationW(name.as_ptr(), 1, &mut cert, null_mut(), null_mut()),
            BAD_DIGEST
        );
        assert!(cert.is_null());
    }
}

fn package(signature: &[u8], extended: Option<&[u8]>, body: &[u8]) -> Vec<u8> {
    let mut file = compound::create(compound::DATABASE).unwrap();
    file.create_stream("Z").unwrap().write_all(b"last").unwrap();
    file.create_storage("A").unwrap();
    file.create_stream("A/In").unwrap().write_all(body).unwrap();
    if let Some(extra) = extended {
        file.create_stream("\u{5}MsiDigitalSignatureEx")
            .unwrap()
            .write_all(extra)
            .unwrap();
    }
    file.create_stream("\u{5}DigitalSignature")
        .unwrap()
        .write_all(signature)
        .unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

#[test]
fn msi_signature_covers_nested_streams_storage_ids_and_extended_metadata() {
    let raw = [b"inner".as_slice(), &[0; 16], b"last", &compound::DATABASE].concat();
    let digest = Digest::Sha256.hash(&raw);
    let cms = envelope(&digest, true);
    assert_eq!(
        document::signature(&package(&cms, None, b"inner")),
        Ok(cms.clone())
    );
    assert_eq!(
        document::signature(&package(&cms, None, b"Inner")),
        Err(BAD_DIGEST)
    );
    assert_eq!(
        document::signature(&package(&cms, Some(&[0; 32]), b"inner")),
        Err(BAD_DIGEST)
    );
    assert_eq!(
        document::signature(&package(&cms, Some(&[0; 1]), b"inner")),
        Err(BAD_DIGEST)
    );
    assert_eq!(indirect(&cms, false).err(), Some(BAD_DIGEST));
    for i in 0..cms.len() {
        assert!(indirect(&cms[..i], true).is_err());
    }
    let mut extra = cms;
    extra.push(0);
    assert_eq!(indirect(&extra, true).err(), Some(BAD_DIGEST));
}

#[test]
fn extended_metadata_uses_directory_filetimes_and_raw_names() {
    use std::io::Cursor;
    let mut file = compound::create(compound::DATABASE).unwrap();
    file.create_stream("Body")
        .unwrap()
        .write_all(b"inner")
        .unwrap();
    file.flush().unwrap();
    let original = file.into_inner().into_inner();

    // Read the raw v3 directory record independently from the CFB Entry
    // accessor. The root entry precedes the first custom stream.
    let sector = u32::from_le_bytes(original[48..52].try_into().unwrap()) as usize;
    let directory = &original[(sector + 1) * 512..];
    let stream = &directory[128..256];
    assert_eq!(&stream[..8], b"B\0o\0d\0y\0");
    let metadata = Digest::Sha256.hash_slices(&[
        &directory[80..100],
        &stream[..8],
        &stream[120..124],
        &stream[96..116],
    ]);
    let digest = Digest::Sha256.hash_slices(&[&metadata, b"inner", &compound::DATABASE]);
    let cms = envelope(&digest, true);
    let mut file = ms_cfb::CompoundFile::open(Cursor::new(original)).unwrap();
    file.create_stream("\u{5}MsiDigitalSignatureEx")
        .unwrap()
        .write_all(&metadata)
        .unwrap();
    file.create_stream("\u{5}DigitalSignature")
        .unwrap()
        .write_all(&cms)
        .unwrap();
    file.flush().unwrap();
    let mut bytes = file.into_inner().into_inner();
    assert_eq!(document::signature(&bytes), Ok(cms));
    bytes[(sector + 1) * 512 + 128 + 96] ^= 1;
    assert_eq!(document::signature(&bytes), Err(BAD_DIGEST));
}
