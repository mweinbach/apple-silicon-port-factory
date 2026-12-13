use super::*;

fn parse_file(bytes: &[u8]) -> Parsed<Definition> {
    parse::definition(bytes, r"C:\work")
}

#[test]
fn definition_tracks_unicode_offsets_duplicate_keys_and_member_attributes() {
    let input = "[CatalogHeader]\r\nName=output.cat\r\nResultDir=.\\\r\nPublicVersion=0x1\r\n\
        EncodingType=\r\nCatalogVersion=2\r\nCATATTR1=0x10010001:caption:日本:語\r\n\
        catattr1=0x10010001:ignored:duplicate\r\n[CatalogFiles]\r\n\
        <HASH>sampleATTR1=0x10020001:raw:AAEC\r\n<HASH>sample=.\\input.dat\r\n\
        <HASH>SAMPLE=ignored\r";
    for utf16 in [false, true] {
        let bytes = if utf16 {
            std::iter::once(0xfeffu16)
                .chain(input.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        } else {
            input.as_bytes().to_vec()
        };
        let def = parse_file(&bytes).unwrap();
        assert_eq!(def.destination, r"C:\work\output.cat");
        assert_eq!(def.version, 0x200);
        assert_eq!(def.algorithm, Digest::Sha256);
        assert_eq!(def.members.len(), 1);
        assert_eq!(def.attributes.len(), 1);
        let (flags, key, raw) = parse::attribute(&def.attributes[0]).unwrap();
        assert_eq!((flags, key), (0x1001_0001, "caption"));
        assert_eq!(
            raw,
            to_wide_z("日本:語")
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
        let item = &def.members[0];
        let (flags, key, raw) = parse::attribute(&item.attributes[0]).unwrap();
        assert_eq!((flags, key), (0x1002_0001, "raw"));
        assert_eq!(raw, vec![0, 1, 2]);
        let begin = item.entry.begin as usize;
        let end = item.entry.end as usize;
        assert_eq!(bytes[begin], b'<');
        assert_eq!(bytes[end], b'<');
        assert_eq!(item.entry.value, r".\input.dat");
        assert_eq!(item.entry.result, 0);
    }
}

#[test]
fn cdf_defers_attribute_errors_and_rejects_unsupported_output_options() {
    let fault = parse_file(b"").err().unwrap();
    assert_eq!((fault.area, fault.local, fault.status), (0, 4, 0));
    assert_eq!(
        parse_file(b"[CatalogHeader]\r\nName=")
            .err()
            .unwrap()
            .status,
        err::ERROR_SHARING_VIOLATION
    );
    for bad in [
        "Name=..\\out.cat",
        "Name=aux.cat",
        "Name=out.cat\nPageHashes=true",
        "Name=out.cat\nResultDir=\\\\machine\\share",
        "Name=out.cat\nHashAlgorithms=MD5",
        "Name=out.cat\nEncodingType=8",
        "Name=out.cat\nCatalogVersion=3",
        "Name=out.txt",
    ] {
        assert!(
            parse_file(format!("[CatalogHeader]\n{bad}\n").as_bytes()).is_err(),
            "{bad}"
        );
    }
    let def = parse_file(b"[CatalogHeader]\nName=t.cat\nCATATTR1=0x10010001:name\nCATATTR2=0x20010001:unsigned:data\n").unwrap();
    for (attr, expected) in def.attributes.iter().zip([0x20002, 0x20004]) {
        let fault = parse::attribute(attr).err().unwrap();
        assert_eq!((fault.area, fault.local), (ATTRIBUTE, expected));
        assert_eq!(fault.line, attr.line);
    }
    assert!(parse_file(&[0xff, 0xfe, 0x11]).is_err());
    assert!(parse_file(b"[CatalogHeader]\nName=valid.cat\0hidden").is_err());
}

#[test]
fn rejected_cdf_arguments_preserve_member_output_and_require_owned_handles() {
    unsafe {
        let bad = std::ptr::dangling_mut::<c_void>();
        let mut output = bad;
        assert!(CryptCATCDFOpen(std::ptr::null(), null_mut()).is_null());
        assert_eq!(last_error(), INVALID);
        assert!(CryptCATCDFEnumMembersByCDFTagEx(
            null_mut(),
            null_mut(),
            null_mut(),
            &mut output,
            1,
            bad
        )
        .is_null());
        assert_eq!(output, bad);
        assert_eq!(last_error(), INVALID);
        assert!(
            CryptCATCDFEnumMembersByCDFTag(bad, null_mut(), null_mut(), &mut output, 0).is_null()
        );
        assert_eq!(output, bad);
        assert!(CryptCATCDFEnumAttributes(bad, bad, null_mut(), null_mut()).is_null());
        assert!(
            CryptCATCDFEnumAttributesWithCDFTag(bad, null_mut(), bad, null_mut(), null_mut())
                .is_null()
        );
        assert_eq!(CryptCATCDFClose(bad), 0);
        assert_eq!(last_error(), INVALID);
    }
}
