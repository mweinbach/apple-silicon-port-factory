use super::*;

// An independent, single-record fixture with the packed offsets emitted by
// Wine 12.0-rc2 tools/widl/write_sltg.c. No builder or serializer is involved.
fn sample() -> Vec<u8> {
    fn w(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn d(bytes: &mut [u8], at: usize, value: usize) {
        bytes[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }
    let mut file = vec![0; 85 + 117];
    file[..4].copy_from_slice(b"SLTG");
    w(&mut file, 4, 3);
    w(&mut file, 6, 9);
    w(&mut file, 8, 24);
    w(&mut file, 10, 1);
    file[12..28].copy_from_slice(&guid("000204ff-0000-0000-c000-000000000046").to_bytes());
    d(&mut file, 28, 0x44);
    d(&mut file, 32, 0xffff0000);
    d(&mut file, 36, 117);
    w(&mut file, 40, 13);
    w(&mut file, 42, 2);
    w(&mut file, 48, 9);
    file[52..76].copy_from_slice(b"\x01CompObj\0dir\0BAAAAAAAAA\0");
    let ty = &mut file[85..];
    w(ty, 0, 0x0501);
    ty[2..10].fill(0xff);
    d(ty, 10, 34);
    ty[14..18].fill(0xff);
    d(ty, 22, 0xfffe0000);
    d(ty, 26, 0x01020002);
    ty[34..39].copy_from_slice(&[1, 0, 0xff, 0xff, 1]);
    d(ty, 39, 20);
    let var = &mut ty[43..63];
    w(var, 0, 0x022a); // explicit variable flags, inline VARTYPE
    w(var, 2, 0xffff);
    w(var, 4, 34);
    w(var, 8, 3); // VT_I4
    d(var, 10, 0x40000000);
    w(var, 14, 0xfffe);
    w(var, 16, 0xffff);
    let tail = &mut ty[63..];
    w(tail, 2, 1);
    tail[8..10].fill(0xff);
    tail[12..16].fill(0xff);
    tail[18..24].fill(0xff);
    w(tail, 0x20, 4);
    w(tail, 0x22, 4);
    w(tail, 0x34, 20);

    let mut dir = vec![0; 46 + 64 + 2 + 56 + 10 + 0x210 + 48];
    w(&mut dir, 0, 0x51cc);
    w(&mut dir, 2, 3);
    dir[6..12].fill(0xff);
    w(&mut dir, 16, 1);
    w(&mut dir, 18, 0x409);
    w(&mut dir, 26, 3);
    w(&mut dir, 28, 7);
    dir[46..110].fill(0xff);
    w(&mut dir, 110, 1);
    let entry = &mut dir[112..168];
    w(entry, 0, 10);
    entry[2..12].copy_from_slice(b"BAAAAAAAAA");
    w(entry, 12, 10);
    entry[14..24].copy_from_slice(b"CAAAAAAAAA");
    w(entry, 24, 0xffff);
    w(entry, 26, 16);
    w(entry, 30, 0xffff);
    w(entry, 36, 0xffff);
    w(entry, 54, 1);
    d(&mut dir, 168, 178);
    dir[178..178 + 0x20c].fill(0xff);
    d(&mut dir, 178 + 0x20c, 48);
    let names = &mut dir[178 + 0x210..];
    names[8..15].copy_from_slice(b"Example");
    names[24..32].copy_from_slice(b"Settings");
    names[42..47].copy_from_slice(b"Count");
    d(&mut file, 44, dir.len());
    file.extend(dir);
    file
}

#[test]
fn sltg_fixed_record_and_invalid_links() {
    let bytes = sample();
    let lib = parse(&bytes).unwrap();
    assert_eq!(lib.doc.name.as_deref(), Some("Example"));
    assert_eq!((lib.attr.major, lib.attr.minor), (3, 7));
    assert_eq!(lib.types.len(), 1);
    let ty = &lib.types[0];
    assert_eq!(ty.doc.name.as_deref(), Some("Settings"));
    assert_eq!(
        (ty.attr.kind, ty.attr.instance_size, ty.attr.alignment),
        (1, 4, 4)
    );
    assert_eq!(ty.members[0].doc.name.as_deref(), Some("Count"));
    assert_eq!(ty.members[0].id, 0x4000_0000);
    assert_eq!(ty.members[0].ty as u16, 3);
    for n in 0..bytes.len() {
        assert!(parse(&bytes[..n]).is_none(), "truncated at {n}");
    }
    for (at, value) in [
        (4, 0xffff),
        (8, 0),
        (10, 3),
        (40, 0),
        (42, 1),
        (50, 2),
        (85 + 10, 0xffff),
        (85 + 39, 0xffff),
        (85 + 43 + 2, 0),
        (85 + 43 + 4, 400),
        (85 + 63 + 2, 0xffff),
        (202 + 110, 2),
        (202 + 168, 0xffff),
        (202 + 178 + 0x20c, 0),
    ] {
        let mut corrupt = bytes.clone();
        corrupt[at..at + 2].copy_from_slice(&(value as u16).to_le_bytes());
        assert!(parse(&corrupt).is_none(), "invalid field at {at}");
    }
}
