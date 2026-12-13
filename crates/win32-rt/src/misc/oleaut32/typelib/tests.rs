use super::image::{ne_typelib, pe_typelib};
use super::msft::parse_msft;
use super::*;
use crate::com::com_call_slot_raw;
use crate::strings::from_wide;

const LIBID: Guid = guid("f325fa21-138a-4164-9553-64a618723911");
const INTERFACE: Guid = guid("a979a187-58f9-45fb-81f3-b726768c2c65");

#[test]
fn exports_and_fixed_ordinals() {
    for (ordinal, name, address) in [
        (160, "CreateTypeLib", CreateTypeLib as *const ()),
        (161, "LoadTypeLib", LoadTypeLib as *const ()),
        (162, "LoadRegTypeLib", LoadRegTypeLib as *const ()),
        (163, "RegisterTypeLib", RegisterTypeLib as *const ()),
        (
            164,
            "QueryPathOfRegTypeLib",
            QueryPathOfRegTypeLib as *const (),
        ),
        (165, "LHashValOfNameSys", LHashValOfNameSys as *const ()),
        (166, "LHashValOfNameSysA", LHashValOfNameSysA as *const ()),
        (180, "CreateTypeLib2", CreateTypeLib2 as *const ()),
        (183, "LoadTypeLibEx", LoadTypeLibEx as *const ()),
        (186, "UnRegisterTypeLib", UnRegisterTypeLib as *const ()),
        (
            322,
            "GetRecordInfoFromGuids",
            GetRecordInfoFromGuids as *const (),
        ),
        (
            323,
            "GetRecordInfoFromTypeInfo",
            GetRecordInfoFromTypeInfo as *const (),
        ),
        (
            442,
            "RegisterTypeLibForUser",
            RegisterTypeLibForUser as *const (),
        ),
        (
            443,
            "UnRegisterTypeLibForUser",
            UnRegisterTypeLibForUser as *const (),
        ),
    ] {
        assert_eq!(crate::lookup("oleaut32.dll", name), Some(address), "{name}");
        assert_eq!(
            crate::lookup_ordinal("oleaut32.dll", ordinal),
            Some(address),
            "{name}"
        );
    }
}

#[test]
fn automation_hash_tables_and_unaligned_wide_names() {
    unsafe {
        assert_eq!(LHashValOfNameSysA(1, 0, null()), 0);
        assert_eq!(LHashValOfNameSys(1, 0, null()), 0);
        assert_eq!(LHashValOfNameSysA(1, 0, b"\0".as_ptr()), 0x107015);
        assert_eq!(LHashValOfNameSysA(3, 0x409, b"AddRef\0".as_ptr()), 0x10b8b5);
        assert_eq!(LHashValOfNameSysA(0, 0x400, b"aDdReF\0".as_ptr()), 0x10b8b5);
        let wide = to_wide_z("GuId");
        let mut odd = [0u8; 11];
        let name = odd.as_mut_ptr().add(1);
        name.copy_from_nonoverlapping(wide.as_ptr().cast(), 10);
        assert_eq!(LHashValOfNameSys(3, 0x409, name.cast()), 0x10f57f);
        let wide = to_wide_z("café");
        assert_eq!(
            LHashValOfNameSys(1, 0x409, wide.as_ptr()),
            LHashValOfNameSysA(1, 0x409, b"caf\xc3\xa9\0".as_ptr())
        );
        // Wine hash.c vectors cover the unusual W/Y folds, 32-bit overflow
        // and both high-byte lookup ranges for every language group.
        for (lcid, win, mac) in [
            (0x0409, 0x1042e8, 0x114312),
            (0x040a, 0x20a1fe, 0x21a1fe),
            (0x040d, 0x30a158, 0x31a19e),
            (0x0411, 0x407236, 0x417236),
            (0x0412, 0x5042e8, 0x5142e8),
            (0x0804, 0x7042e8, 0x7142e8),
            (0x0408, 0x80a0ff, 0x81a13e),
            (0x040f, 0x90a158, 0x91a158),
            (0x041f, 0xa0a158, 0xa1a158),
            (0x0814, 0xb0a158, 0xb1a0ff),
            (0x7814, 0xb0a158, 0xb1a0ff), // neutral Nynorsk -> nn-NO
            (0x7c14, 0x1042e8, 0x114312), // neutral Bokmal -> nb-NO
            (0x0429, 0xd0a1fe, 0xd1a1fe),
            (0x0419, 0xe0a1fe, 0xe1a1fe),
        ] {
            let value = b"Wylie\xff\0".as_ptr();
            assert_eq!(LHashValOfNameSysA(SYS_WIN64, lcid, value), win);
            assert_eq!(LHashValOfNameSysA(SYS_MAC, lcid, value), mac);
        }
    }
}

fn put(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn words(data: &[u32]) -> Vec<u8> {
    data.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn name(table: &mut Vec<u8>, text: &str, href: u32) -> u32 {
    let offset = table.len() as u32;
    table.extend(words(&[href, u32::MAX, text.len() as u32]));
    table.extend(text.as_bytes());
    table.resize(table.len().next_multiple_of(4), 0x57);
    offset
}

// Two concrete MSFT type records, one virtual function with a typed
// [out,retval] pointer, and one enum constant. No native COM dependency.
fn fixture() -> Vec<u8> {
    const NIL: u32 = u32::MAX;
    const DIR: usize = 0x54 + 8;
    const INFO: usize = DIR + 15 * 16;
    let mut data = vec![0u8; INFO];
    put(&mut data, 0, 0x5446534d);
    put(&mut data, 4, 0x00010002);
    put(&mut data, 0xc, 0x409);
    put(&mut data, 0x14, 0x43);
    put(&mut data, 0x18, 0x00250003);
    put(&mut data, 0x20, 2);
    put(&mut data, 0x28, 91);
    for field in [0x3c, 0x40, 0x4c] {
        put(&mut data, field, NIL);
    }
    put(&mut data, 0x58, 100);
    for i in 0..15 {
        put(&mut data, DIR + i * 16, NIL);
        put(&mut data, DIR + i * 16 + 8, NIL);
        put(&mut data, DIR + i * 16 + 12, 0xf);
    }
    let mut names = Vec::new();
    name(&mut names, "Demo", NIL);
    let interface = name(&mut names, "ISample", 0);
    let method = name(&mut names, "Double", 0);
    let input = name(&mut names, "x", NIL);
    let output = name(&mut names, "answer", NIL);
    let enumeration = name(&mut names, "Constants", 100);
    let variable = name(&mut names, "FortyTwo", 100);
    let mut info = vec![0u8; 200];
    put(&mut info, 0, 3 | 8 << 11);
    put(&mut info, 0x18, 1);
    put(&mut info, 0x2c, 24);
    put(&mut info, 0x30, 0x100);
    put(&mut info, 0x34, interface);
    put(&mut info, 0x3c, NIL);
    put(&mut info, 0x48, NIL);
    put(&mut info, 0x4c, 32 << 16);
    put(&mut info, 0x50, 8);
    put(&mut info, 100, 4 << 11);
    put(&mut info, 100 + 0x18, 1 << 16);
    put(&mut info, 100 + 0x2c, NIL);
    put(&mut info, 100 + 0x34, enumeration);
    put(&mut info, 100 + 0x3c, NIL);
    put(&mut info, 100 + 0x48, NIL);
    put(&mut info, 100 + 0x50, 4);
    let mut guids = LIBID.to_bytes().to_vec();
    guids.extend(words(&[NIL - 1, NIL]));
    guids.extend(INTERFACE.to_bytes());
    guids.extend(words(&[0, NIL]));
    for (idx, segment) in [
        (0, info),
        (5, guids),
        (7, names),
        (8, b"\x06\x00Sample".to_vec()),
        (9, words(&[26, 0x80030003])),
    ] {
        let offset = data.len() as u32;
        put(&mut data, DIR + idx * 16, offset);
        put(&mut data, DIR + idx * 16 + 4, segment.len() as u32);
        data.extend(segment);
    }
    let offset = data.len() as u32;
    put(&mut data, INFO + 4, offset);
    data.extend(words(&[
        48, 48, 0x80190019, 0, 24, 0x408, 2, 0x80030003, input, 1, 0, output, 10, 7, method, 0,
    ]));
    let offset = data.len() as u32;
    put(&mut data, INFO + 104, offset);
    data.extend(words(&[
        20, 20, 0x80030003, 0, 2, 0x8c00002a, 17, variable, 0,
    ]));
    data
}

#[test]
fn msft_win32_alias_projected_layout_and_cycle_checks() {
    unsafe fn project(
        base: u32,
        alias: u32,
        extent: u32,
        method_pointer_size: u16,
    ) -> Result<(u32, u16), HRESULT> {
        let mut image = parse_msft(&fixture()).unwrap();
        image.attr.syskind = SYS_WIN32;
        image.method_pointer_size = method_pointer_size;
        for (ty, data) in image.types.iter_mut().zip([base, alias]) {
            ty.attr.kind = TKIND_ALIAS;
            ty.attr.instance_size = 4;
            ty.attr.alignment = 4;
            ty.attr.funcs = 0;
            ty.attr.vars = 0;
            ty.attr.impl_types = 0;
            ty.data = data;
            ty.members.clear();
            ty.implemented.clear();
        }
        image.descriptors = words(&[29, 0, 28, 0]);
        image.arrays = words(&[0x8008_0008, 0x0008_0001, extent, 0]);
        let lib = ComObj::new(library_vtable(), image);
        let info = info_at(lib, 1, false);
        let mut attr = null_mut();
        let hr = info_attr(info, &mut attr);
        let result = if hr == S_OK {
            let layout = ((*attr).instance_size, (*attr).alignment);
            info_release_attr(info, attr);
            Ok(layout)
        } else {
            assert!(attr.is_null());
            Err(hr)
        };
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
        result
    }
    unsafe {
        assert_eq!(project(0x8008_0008, 0, 3, 8), Ok((8, 8))); // alias of BSTR
        assert_eq!(project(0x8008_0008, 0, 3, 4), Ok((4, 4))); // live Win32 authoring
        assert_eq!(project(0, 0x800c_000c, 3, 8), Ok((24, 8))); // VARIANT
        assert_eq!(project(0, 8, 3, 8), Ok((24, 4))); // BSTR[3]
        assert_eq!(project(0, 8, u32::MAX, 8), Err(TYPE_E_SIZETOOBIG));
        assert_eq!(project(0, 0, 3, 8), Err(TYPE_E_CIRCULARTYPE));
    }
}

#[test]
fn msft_rejects_truncation_and_invalid_offsets() {
    let bytes = fixture();
    assert!(parse_msft(&bytes).is_some());
    for n in 0..bytes.len() {
        assert!(parse_msft(&bytes[..n]).is_none(), "truncated size {n}");
    }
    for offset in [0, 4, 8, 0x20, 0x38, 0x5c, 0x60, 0x14c + 4] {
        let mut corrupt = bytes.clone();
        put(&mut corrupt, offset, u32::MAX - 5);
        assert!(parse_msft(&corrupt).is_none(), "offset {offset:#x}");
    }
    unsafe {
        let mut out = 1usize as *mut c_void;
        assert_eq!(LoadTypeLibEx(null(), 2, &mut out), E_INVALIDARG);
        assert_eq!(out as usize, 1);
        assert_eq!(
            LoadTypeLib(to_wide_z("").as_ptr(), &mut out),
            TYPE_E_CANTLOADLIBRARY
        );
        assert!(out.is_null());
        assert_eq!(RegisterTypeLib(null_mut(), null(), null()), E_INVALIDARG);
        assert_eq!(UnRegisterTypeLib(&LIBID, 3, 37, 0, SYS_MAC), E_INVALIDARG);
    }
}

#[test]
fn msft_com_attributes_bindings_and_reference_lifetimes() {
    let library = parse_msft(&fixture()).unwrap();
    unsafe {
        let lib = ComObj::new(library_vtable(), library);
        let registration = Registration::read(lib.cast()).unwrap();
        assert_eq!(registration.attr.guid, LIBID);
        assert_eq!(registration.title.as_deref(), Some("Sample"));
        assert_eq!(registration.interfaces.len(), 1);
        assert_eq!(registration.interfaces[0].id, INTERFACE);
        assert_eq!(registration.interfaces[0].name.as_deref(), Some("ISample"));
        assert_eq!(ComObj::ref_count(lib), 1);
        assert_eq!(lib_count(lib), 2);
        let mut storage = [0u8; 9];
        let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(lib_info(lib, 2, out), TYPE_E_ELEMENTNOTFOUND);
        assert_eq!(lib_info(lib, 0, out), S_OK);
        let info = out.read_unaligned().cast::<Info>();
        assert_eq!(lib_guid(lib, &INTERFACE, out), S_OK);
        assert_eq!(out.read_unaligned(), info.cast());
        assert_eq!(info_release(info), 1);
        let mut attr = null_mut();
        assert_eq!(info_attr(info, &mut attr), S_OK);
        assert_eq!((*attr).flags, TYPEFLAG_FOLEAUTOMATION);
        assert_eq!((*attr).vtable_size, 32);
        info_release_attr(info, attr);
        let mut desc = null_mut();
        assert_eq!(info_func(info, 1, &mut desc), TYPE_E_ELEMENTNOTFOUND);
        assert_eq!(info_func(info, 0, &mut desc), S_OK);
        assert_eq!(((*desc).id, (*desc).count, (*desc).offset), (7, 2, 24));
        assert_eq!((*desc).result.ty.vt, 25);
        let params = (*desc).params as *const Element;
        assert_eq!((*params).ty.vt, 3);
        assert_eq!((*params.add(1)).ty.vt, 26);
        assert_eq!((*((*params.add(1)).ty.value as *const TypeDesc)).vt, 3);
        info_release_func(info, desc);
        let mut names = [null_mut(); 3];
        let mut count = 0;
        assert_eq!(info_names(info, 7, names.as_mut_ptr(), 3, &mut count), S_OK);
        assert_eq!(count, 3);
        for (slot, expected) in names.into_iter().zip(["Double", "x", "answer"]) {
            assert_eq!(from_wide(slot), expected);
            SysFreeString(slot);
        }
        let names = ["double", "X", "unknown"].map(to_wide_z);
        let input = names.each_ref().map(|s| s.as_ptr());
        let mut ids = [0; 3];
        assert_eq!(
            info_ids(info, input.as_ptr(), 3, ids.as_mut_ptr()),
            DISP_E_UNKNOWNNAME
        );
        assert_eq!(ids, [7, 0, -1]);
        let mut compiler = null_mut();
        assert_eq!(lib_comp(lib, &mut compiler), S_OK);
        let mut kind = 0;
        let mut var = null_mut();
        assert_eq!(
            compiler_bind(
                compiler.cast(),
                to_wide_z("FortyTwo").as_ptr(),
                0,
                0,
                out,
                &mut kind,
                &mut var
            ),
            S_OK
        );
        assert_eq!(kind, 2);
        let enumerator = out.read_unaligned().cast::<Info>();
        let var = var.cast::<VarDesc>();
        assert_eq!((*var).id, 17);
        assert_eq!(*((*var).value as *const [u64; 3]), [3, 42, 0]);
        info_release_var(enumerator, var);
        info_release(enumerator);
        crate::com::com_call_release(compiler);
        assert_eq!(ComObj::release(lib), 1);
        assert_eq!(info_parent(info, out, null_mut()), S_OK);
        assert_eq!(out.read_unaligned(), lib.cast());
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

fn embedded(image: &[u8], pe32: bool) -> Vec<u8> {
    let mut bytes = vec![0u8; 0x280 + image.len()];
    bytes[..2].copy_from_slice(b"MZ");
    put(&mut bytes, 0x3c, 0x80);
    put(&mut bytes, 0x80, 0x4550);
    put(
        &mut bytes,
        0x84,
        1 << 16 | if pe32 { 0x14c } else { 0x8664 },
    );
    let header_size = if pe32 { 224 } else { 240 };
    put(&mut bytes, 0x94, header_size as u32);
    put(&mut bytes, 0x98, if pe32 { 0x10b } else { 0x20b });
    let dirs = 0x98 + if pe32 { 96 } else { 112 };
    put(&mut bytes, dirs - 4, 16);
    put(&mut bytes, dirs + 16, 0x1000);
    let size = 0x80 + image.len() as u32;
    put(&mut bytes, dirs + 20, size);
    let section = 0x98 + header_size;
    put(&mut bytes, section + 8, size);
    put(&mut bytes, section + 12, 0x1000);
    put(&mut bytes, section + 16, size);
    put(&mut bytes, section + 20, 0x200);
    let dir = &mut bytes[0x200..];
    for (offset, count, id, target) in [
        (0, 1, 0x8000_0060, 0x8000_0018),
        (24, 1 << 16, 42, 0x8000_0030),
        (48, 1 << 16, 0x409, 0x48),
    ] {
        put(dir, offset + 12, count);
        put(dir, offset + 16, id);
        put(dir, offset + 20, target);
    }
    put(dir, 0x48, 0x1080);
    put(dir, 0x4c, image.len() as u32);
    put(dir, 0x60, 7);
    for (i, unit) in "TYPELIB".encode_utf16().enumerate() {
        dir[0x62 + 2 * i..0x64 + 2 * i].copy_from_slice(&unit.to_le_bytes());
    }
    dir[0x80..].copy_from_slice(image);
    bytes
}

#[test]
fn resource_selector_and_finite_pe_directory_walk() {
    let image = fixture();
    for pe32 in [true, false] {
        let mut pe = embedded(&image, pe32);
        assert_eq!(pe_typelib(&pe, 42), Some(image.as_slice()));
        assert!(pe_typelib(&pe, 1).is_none());
        assert!(pe_typelib(&pe[..pe.len() - 1], 42).is_none());
        put(&mut pe, 0x248, u32::MAX - 1);
        assert!(pe_typelib(&pe, 42).is_none());
    }
    assert_eq!(
        split_resource(r"C:\Sample\Thing.dll\42"),
        (r"C:\Sample\Thing.dll", Some(42))
    );
    assert_eq!(split_resource(r"C:\Sample\42x"), (r"C:\Sample\42x", None));
    assert!(default_registration("Thing.tlb"));
    assert!(!default_registration(r"C:\Sample\Thing.dll\42"));
}

#[test]
fn resource_selector_pe_respects_preferred_language_and_neutral_fallback() {
    use super::image::pe_typelib_by_language;
    for pe32 in [true, false] {
        let mut pe = embedded(b"ENFR", pe32);
        let dir = &mut pe[0x200..];
        put(dir, 0x3c, 2 << 16);
        put(dir, 0x40, 0x409);
        put(dir, 0x44, 0x50);
        put(dir, 0x48, 0x0c0c);
        put(dir, 0x4c, 0x70);
        put(dir, 0x50, 0x1080);
        put(dir, 0x54, 2);
        put(dir, 0x70, 0x1082);
        put(dir, 0x74, 2);
        let preferred = [0, 0x0c0c, 0x000c, 0x0409];
        assert_eq!(
            pe_typelib_by_language(&pe, 42, &preferred),
            Some(&b"FR"[..])
        );
        assert_eq!(
            pe_typelib_by_language(&pe, 42, &[0, 0x407]),
            Some(&b"EN"[..])
        );
        put(&mut pe, 0x240, 0);
        assert_eq!(
            pe_typelib_by_language(&pe, 42, &preferred),
            Some(&b"EN"[..])
        );
        assert_eq!(pe_typelib(&pe, 42), Some(&b"EN"[..]));
    }
}

fn ne_resource(image: &[u8]) -> Vec<u8> {
    // Two NE_TYPEINFO records. The first is numeric and unrelated. The
    // second names TYPELIB using the resource table's Pascal string pool.
    let length = image.len().div_ceil(8);
    let mut bytes = vec![0u8; 0x100 + length * 8];
    bytes[..2].copy_from_slice(b"MZ");
    put(&mut bytes, 0x3c, 0x40);
    bytes[0x40..0x42].copy_from_slice(b"NE");
    put(&mut bytes, 0x64, 0x40 | (0x74 << 16));
    let table = &mut bytes[0x80..0xb4];
    table[..2].copy_from_slice(&3u16.to_le_bytes());
    put(table, 2, 0x8003 | (1 << 16));
    put(table, 22, 44 | (1 << 16));
    put(table, 30, 0x20 | ((length as u32) << 16));
    put(table, 34, 0x8042 << 16);
    table[44..].copy_from_slice(b"\x07TypeLib");
    bytes[0x100..][..image.len()].copy_from_slice(image);
    bytes
}

#[test]
fn resource_selector_ne_table_boundaries_and_ids() {
    let image = fixture();
    let ne = ne_resource(&image);
    let bytes = ne_typelib(&ne, 0x42).unwrap();
    assert_eq!(&bytes[..image.len()], image);
    assert_eq!(parse_msft(bytes).unwrap().types.len(), 2);
    assert!(ne_typelib(&ne, 1).is_none());
    assert!(ne_typelib(&ne, 0x8042).is_none());
    for len in 0..ne.len() {
        assert!(ne_typelib(&ne[..len], 0x42).is_none());
    }
    for (offset, value) in [
        (0x64, 0x76u16),
        (0x66, 0x70),
        (0x80, 32),
        (0x96, 0x7fff),
        (0x98, 0xffff),
        (0x9e, 0x10),
        (0xa0, 0),
        (0xa4, 0x42),
        (0xaa, 1),
    ] {
        let mut broken = ne.clone();
        broken[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        assert!(ne_typelib(&broken, 0x42).is_none(), "offset {offset:#x}");
    }
}

fn compressed_ne(bytes: &[u8]) -> Vec<u8> {
    let mut result = b"SZDD\x88\xf0\x27\x33Al".to_vec();
    result.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    // Literal-only SZDD groups use one flags byte for every eight bytes.
    for block in bytes.chunks(8) {
        result.push(0xff);
        result.extend_from_slice(block);
    }
    result
}

#[test]
fn file_loading_legacy_ne_and_compressed_ne() {
    let temp = std::env::temp_dir().join(format!(
        "automation-ne-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&temp).unwrap();
    let dir = r"T:\OleAutomationNE";
    crate::path::add_mount(dir, &temp);
    let ne = ne_resource(&fixture());
    let compressed = compressed_ne(&ne);
    let mut too_big = compressed.clone();
    put(&mut too_big, 10, u32::MAX);
    for (name, contents, expected) in [
        ("Plain.dll", ne.as_slice(), S_OK),
        ("Packed.dl_", compressed.as_slice(), S_OK),
        (
            "Cut.dl_",
            &compressed[..compressed.len() - 1],
            TYPE_E_CANTLOADLIBRARY,
        ),
        ("Large.dl_", too_big.as_slice(), TYPE_E_CANTLOADLIBRARY),
    ] {
        std::fs::write(temp.join(name), contents).unwrap();
        let file = to_wide_z(&format!(r"{dir}\{name}\66"));
        unsafe {
            let mut lib = 1usize as *mut c_void;
            assert_eq!(
                LoadTypeLibEx(file.as_ptr(), 2, &mut lib),
                expected,
                "{name}"
            );
            if expected == S_OK {
                assert_eq!(lib_count(lib.cast()), 2);
                crate::com::com_call_release(lib);
            } else {
                assert!(lib.is_null());
            }
        }
    }
    std::fs::remove_dir_all(&temp).unwrap();
}

#[test]
fn registered_path_exact_compatible_wildcard_and_lcid_fallback() {
    let id = guid("9b88dd72-f2c6-40ad-b759-a15c609e3f2b");
    let root = Classes::Default;
    for (major, minor, locale, arch, target) in [
        (3, 0, 0, "win32", "first"),
        (3, 1, 0, "win64", "exact"),
        (3, 37, 0, "win64", "compatible"),
        (3, 37, 1, "win64", "sublang"),
        (3, 37, 0x409, "win64", "English"),
        (5, 4, 0, "win64", "latest"),
    ] {
        let key = version_key(id, major, minor);
        root.set(&format!(r"{key}\{locale:x}\{arch}"), target)
            .unwrap();
    }
    unsafe {
        let mut odd_id = [0u8; 17];
        let id_ptr = odd_id.as_mut_ptr().add(1).cast::<Guid>();
        id_ptr.write_unaligned(id);
        let mut odd_out = [0u8; 9];
        let out = odd_out.as_mut_ptr().add(1).cast::<*mut u16>();
        for (major, minor, lcid, expected) in [
            (3, 0, 0, "first"),
            (3, 1, 0, "exact"),
            (3, 22, 0, "compatible"),
            (3, 22, 0x409, "English"),
            (3, 37, 0x40a, "sublang"),
            (3, 37, 0x809, "compatible"),
            (0xffff, 0xffff, 0, "latest"),
        ] {
            assert_eq!(QueryPathOfRegTypeLib(id_ptr, major, minor, lcid, out), S_OK);
            let bstr = out.read_unaligned();
            assert_eq!(from_wide(bstr), expected);
            SysFreeString(bstr);
        }
        let extended = format!(r"C:\{}automation.tlb", r"folder\".repeat(48));
        let key = version_key(id, 3, 1);
        root.set(&format!(r"{key}\807\win64"), &extended).unwrap();
        assert_eq!(QueryPathOfRegTypeLib(id_ptr, 3, 1, 0x807, out), S_OK);
        let bstr = out.read_unaligned();
        assert_eq!(from_wide(bstr), extended);
        SysFreeString(bstr);
        for (major, minor) in [(3, 40), (3, 0xffff), (0xffff, 0), (4, 0)] {
            assert_eq!(
                QueryPathOfRegTypeLib(id_ptr, major, minor, 0, out),
                TYPE_E_LIBNOTREGISTERED
            );
        }
        assert_eq!(
            QueryPathOfRegTypeLib(id_ptr, 3, 1, 0, null_mut()),
            E_INVALIDARG
        );
        let (hive, sub) = root.path(&format!(r"TypeLib\{:?}", id.to_win_guid()));
        assert_eq!(reg::RegDeleteTreeW(hive, sub.as_ptr()), 0);
    }
}

#[test]
fn file_loading_and_scoped_registration_roundtrip() {
    let temp = std::env::temp_dir().join(format!(
        "automation-tlb-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&temp).unwrap();
    let dir = r"T:\OleAutomationTypeLib";
    crate::path::add_mount(dir, &temp);
    let image = fixture();
    std::fs::write(temp.join("Sample.tlb"), &image).unwrap();
    std::fs::write(temp.join("Records.tlb"), record_fixture()).unwrap();
    let records = to_wide_z(&format!(r"{dir}\Records.tlb"));
    std::fs::write(temp.join("WithResource.dll"), embedded(&image, false)).unwrap();
    let filename = to_wide_z(&format!(r"{dir}\Sample.tlb"));
    let embedded = to_wide_z(&format!(r"{dir}\WithResource.dll\42"));
    let key = version_key(LIBID, 3, 37);
    let interface = format!(r"Interface\{:?}\TypeLib", INTERFACE.to_win_guid());
    unsafe {
        let mut lib = null_mut();
        assert_eq!(LoadTypeLibEx(filename.as_ptr(), 2, &mut lib), S_OK);
        assert_eq!(find_path(LIBID, 3, 37, 0), Err(TYPE_E_LIBNOTREGISTERED));
        assert_eq!(RegisterTypeLibForUser(lib, embedded.as_ptr(), null()), S_OK);
        assert_eq!(Classes::Default.get(&key, ""), None);
        assert_eq!(Classes::User.get(&key, "").as_deref(), Some("Sample"));
        assert_eq!(
            Classes::User.get(&format!(r"{key}\HELPDIR"), "").as_deref(),
            Some(dir)
        );
        assert_eq!(
            Classes::User.get(&format!(r"{key}\FLAGS"), "").as_deref(),
            Some("8")
        );
        assert_eq!(
            Classes::User.get(&interface, "Version").as_deref(),
            Some("3.25")
        );
        let mut second = null_mut();
        assert_eq!(LoadRegTypeLib(&LIBID, 3, 22, 0x409, &mut second), S_OK);
        assert_eq!(lib_count(second.cast()), 2);
        crate::com::com_call_release(second);
        let importer = ComObj::new(library_vtable(), parse_msft(&import_fixture()).unwrap());
        let derived = info_at(importer, 0, false);
        let mut href = 0;
        assert_eq!(info_ref(derived, 0, &mut href), S_OK);
        assert_eq!(href, 3);
        let mut base = null_mut();
        assert_eq!(info_ref_info(derived, href, &mut base), S_OK);
        assert_eq!((*base.cast::<Info>()).library().attr.guid, LIBID);
        let method = to_wide_z("Double");
        let mut id = -1;
        assert_eq!(info_ids(derived, &method.as_ptr(), 1, &mut id), S_OK);
        assert_eq!(id, 7);
        assert_eq!(UnRegisterTypeLib(&LIBID, 3, 37, 0, SYS_WIN64), E_INVALIDARG);
        assert_eq!(UnRegisterTypeLibForUser(&LIBID, 3, 37, 0, SYS_WIN64), S_OK);
        assert_eq!(Classes::User.get(&interface, "Version"), None);
        // Both GUID and index references share a lazy import. It stays
        // available after the registration is removed.
        let mut by_index = null_mut();
        assert_eq!(info_ref_info(derived, 13, &mut by_index), S_OK);
        assert_eq!(
            (*by_index.cast::<Info>()).ty().doc.name.as_deref(),
            Some("Constants")
        );
        assert_eq!(
            (*by_index.cast::<Info>()).parent,
            (*base.cast::<Info>()).parent
        );
        assert_eq!(info_release(derived), 0);
        assert_eq!(ComObj::release(importer), 0);
        assert_eq!(info_release(by_index.cast()), 0);
        assert_eq!(info_release(base.cast()), 0);
        assert_eq!(
            LoadRegTypeLib(&LIBID, 3, 37, 0, &mut second),
            TYPE_E_LIBNOTREGISTERED
        );
        assert!(second.is_null());
        assert_eq!(RegisterTypeLib(lib, filename.as_ptr(), null()), S_OK);
        assert_eq!(Classes::Default.get(&key, "").as_deref(), Some("Sample"));
        assert_eq!(UnRegisterTypeLib(&LIBID, 3, 37, 0, SYS_WIN64), S_OK);
        assert_eq!(find_path(LIBID, 3, 37, 0), Err(TYPE_E_LIBNOTREGISTERED));
        assert_eq!(crate::com::com_call_release(lib), 0);
        assert_eq!(LoadTypeLibEx(records.as_ptr(), 1, &mut lib), S_OK);
        let mut record = null_mut();
        assert_eq!(
            GetRecordInfoFromGuids(&LIBID, 3, 37, 0, &IID_TYPE_LIB, &mut record),
            TYPE_E_ELEMENTNOTFOUND
        );
        assert!(record.is_null());
        assert_eq!(
            GetRecordInfoFromGuids(&LIBID, 3, 37, 0, &INTERFACE, &mut record),
            S_OK
        );
        assert_eq!(UnRegisterTypeLib(&LIBID, 3, 37, 0, SYS_WIN64), S_OK);
        // Loading the registered path reuses this live library. The
        // IRecordInfo's retained ITypeInfo now holds its final reference.
        assert_eq!(crate::com::com_call_release(lib), 1);
        let mut size = 0u32;
        call_hr(record, 8, &[&raw mut size as u64]).unwrap();
        assert_eq!(size, 48);
        let mut retained = null_mut();
        call_hr(record, 9, &[&raw mut retained as u64]).unwrap();
        let mut parent = null_mut();
        let mut index = u32::MAX;
        call_hr(
            retained,
            18,
            &[&raw mut parent as u64, &raw mut index as u64],
        )
        .unwrap();
        assert_eq!((parent, index), (lib, 0));
        assert_eq!(crate::com::com_call_release(retained), 1);
        assert_eq!(crate::com::com_call_release(record), 0);
        assert_eq!(crate::com::com_call_release(parent), 0);
        assert_eq!(
            GetRecordInfoFromGuids(&LIBID, 3, 37, 0, &INTERFACE, &mut record),
            TYPE_E_LIBNOTREGISTERED
        );
        assert!(record.is_null());
    }
    std::fs::remove_file(temp.join("Records.tlb")).unwrap();
    std::fs::remove_file(temp.join("Sample.tlb")).unwrap();
    std::fs::remove_file(temp.join("WithResource.dll")).unwrap();
    std::fs::remove_dir(temp).unwrap();
}

fn metadata_fixture() -> Vec<u8> {
    const DIR: usize = 0x5c;
    const INFO: usize = DIR + 15 * 16;
    const NIL: u32 = u32::MAX;
    let mut data = fixture();
    let func = dword(&data, INFO + 4).unwrap() as usize;
    let var = dword(&data, INFO + 104).unwrap() as usize;
    let mut function = data[func..var].to_vec();
    let mut variable = data[var..].to_vec();
    data.truncate(func);
    put(&mut data, 0x40, 0);
    put(&mut data, INFO + 0x40, 35);
    put(&mut data, INFO + 0x48, 12);
    let value = b"\x08\x00\x03\x00\x00\x00Msg\x57\x57\x57".to_vec();
    let entries = words(&[0, 0x8c00002a, 12, 24, 0, NIL]);
    for (index, segment) in [(11, value), (12, entries)] {
        let offset = data.len() as u32;
        put(&mut data, DIR + index * 16, offset);
        put(&mut data, DIR + index * 16 + 4, segment.len() as u32);
        data.extend(segment);
    }
    let offset = data.len() as u32;
    put(&mut data, INFO + 4, offset);
    // Function help contexts, description, function and argument custom data.
    function.splice(28..28, words(&[123, 0, NIL, NIL, NIL, 456, 12, 0, NIL]));
    put(&mut function, 0, 84);
    put(&mut function, 4, 84);
    put(&mut function, 20, 0x488);
    data.extend(function);
    let offset = data.len() as u32;
    put(&mut data, INFO + 104, offset);
    variable.splice(24..24, words(&[321, 0, NIL, 0, 654]));
    put(&mut variable, 0, 40);
    put(&mut variable, 4, 40);
    data.extend(variable);
    data
}

#[test]
fn msft_v2_custom_data_and_documentation() {
    let mut bytes = metadata_fixture();
    let library = parse_msft(&bytes).unwrap();
    let custom = dword(&bytes, 0x5c + 12 * 16).unwrap() as usize;
    put(&mut bytes, custom + 20, 0);
    assert!(parse_msft(&bytes).is_none(), "cyclic custom data");
    unsafe {
        let lib = ComObj::new(library_vtable(), library);
        let mut object = null_mut();
        assert_eq!(lib_query(lib, &IID_TYPE_LIB2, &mut object), S_OK);
        assert_eq!(object, lib.cast());
        let mut count = 0u32;
        let mut characters = 0u32;
        call_hr(
            object,
            14,
            &[
                &mut count as *mut _ as u64,
                &mut characters as *mut _ as u64,
            ],
        )
        .unwrap();
        assert_eq!((count, characters), (7, 41));
        let mut context = 0u32;
        let mut description = null_mut();
        assert_eq!(
            metadata::lib_help(lib, -1, 0x409, &mut description, &mut context, null_mut()),
            S_OK
        );
        assert_eq!(from_wide(description), "Sample");
        assert_eq!(context, 91);
        SysFreeString(description);
        let mut value = [0u8; 25];
        let out = value.as_mut_ptr().add(1);
        assert_eq!(metadata::lib_custom(lib, &LIBID, out), S_OK);
        assert_eq!(out.cast::<[u64; 3]>().read_unaligned(), [3, 42, 0]);
        assert_eq!(
            metadata::lib_custom(lib, &IID_TYPE_LIB, out),
            TYPE_E_ELEMENTNOTFOUND
        );
        let mut custdata = [0u8; 17];
        let data = custdata.as_mut_ptr().add(1);
        assert_eq!(metadata::lib_all(lib, data), S_OK);
        assert_eq!(data.cast::<u32>().read_unaligned(), 2);
        let items = data.add(8).cast::<*mut u8>().read_unaligned();
        assert_eq!(items.cast::<Guid>().read_unaligned(), INTERFACE);
        let string = items.add(24).cast::<*mut u16>().read_unaligned();
        assert_eq!(from_wide(string), "Msg");
        assert_eq!(items.add(40).cast::<Guid>().read_unaligned(), LIBID);
        assert_eq!(
            items.add(56).cast::<[u64; 3]>().read_unaligned(),
            [3, 42, 0]
        );
        let info = info_at(lib, 0, false);
        assert_eq!(info_query(info, &IID_TYPE_INFO2, &mut object), S_OK);
        assert_eq!(object, info.cast());
        call_hr(object, 22, &[&mut count as *mut _ as u64]).unwrap();
        assert_eq!(count, TKIND_INTERFACE);
        call_hr(object, 24, &[7, 1, &mut count as *mut _ as u64]).unwrap();
        assert_eq!(count, 0);
        assert_eq!(
            metadata::info_func_index(info, 7, 2, &mut count),
            TYPE_E_ELEMENTNOTFOUND
        );
        assert_eq!(metadata::info_custom(info, &LIBID, out), S_OK);
        assert_eq!(out.cast::<[u64; 3]>().read_unaligned(), [0; 3]);
        assert_eq!(metadata::info_func_custom(info, 0, &INTERFACE, out), S_OK);
        let string2 = out.add(8).cast::<*mut u16>().read_unaligned();
        assert_ne!(string, string2);
        super::super::ClearCustData(data);
        assert_eq!(from_wide(string2), "Msg");
        SysFreeString(string2);
        assert_eq!(metadata::info_param_custom(info, 0, 0, &LIBID, out), S_OK);
        assert_eq!(out.cast::<[u64; 3]>().read_unaligned(), [3, 42, 0]);
        assert_eq!(
            metadata::info_param_custom(info, 0, 1, &LIBID, out),
            TYPE_E_ELEMENTNOTFOUND
        );
        assert_eq!(
            metadata::info_param_custom(info, 0, 2, &LIBID, out),
            TYPE_E_ELEMENTNOTFOUND
        );
        assert_eq!(
            metadata::info_help(info, 7, 0, null_mut(), &mut context, null_mut()),
            S_OK
        );
        assert_eq!(context, 456);
        assert_eq!(
            info_doc(info, 7, null_mut(), null_mut(), &mut context, null_mut()),
            S_OK
        );
        assert_eq!(context, 123);
        assert_eq!(info_release(info), 1);
        assert_eq!(info_release(info), 0);
        let info = info_at(lib, 1, false);
        assert_eq!(metadata::info_var_index(info, 17, &mut count), S_OK);
        assert_eq!(count, 0);
        assert_eq!(metadata::info_var_custom(info, count, &LIBID, out), S_OK);
        assert_eq!(out.cast::<[u64; 3]>().read_unaligned(), [3, 42, 0]);
        assert_eq!(
            metadata::info_help(info, 17, 0, null_mut(), &mut context, null_mut()),
            S_OK
        );
        assert_eq!(context, 654);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 1);
        assert_eq!(ComObj::release(lib), 0);
    }
}

fn record_fixture() -> Vec<u8> {
    const DIR: usize = 0x5c;
    const INFO: usize = DIR + 15 * 16;
    let mut data = fixture();
    let names = DIR + 7 * 16;
    let start = dword(&data, names).unwrap() as usize;
    let size = dword(&data, names + 4).unwrap() as usize;
    let mut table = data[start..start + size].to_vec();
    let record = name(&mut table, "Settings", 0);
    let mut fields = Vec::new();
    let mut offsets = Vec::new();
    for (field, vt, offset) in [
        ("Count", 3, 0),
        ("Active", 11, 4),
        ("Object", 13, 8),
        ("Label", 8, 16),
        ("Value", 12, 24),
    ] {
        offsets.push(name(&mut table, field, 0));
        fields.extend(words(&[20, 0x8000_0000 | vt << 16 | vt, 0, 0, offset]));
    }
    let start = data.len() as u32;
    put(&mut data, names, start);
    put(&mut data, names + 4, table.len() as u32);
    data.extend(table);
    let start = data.len() as u32;
    put(&mut data, INFO, 1 | 8 << 11);
    put(&mut data, INFO + 4, start);
    put(&mut data, INFO + 0x18, 5 << 16);
    put(&mut data, INFO + 0x30, 0);
    put(&mut data, INFO + 0x34, record);
    put(&mut data, INFO + 0x4c, 0);
    put(&mut data, INFO + 0x50, 48);
    data.extend(words(&[100]));
    data.extend(fields);
    data.extend(words(&[10, 20, 30, 40, 50]));
    data.extend(words(&offsets));
    data.extend(words(&[0, 20, 40, 60, 80]));
    data
}

#[test]
fn msft_record_info_metadata_field_ownership_and_copy() {
    let library = parse_msft(&record_fixture()).unwrap();
    unsafe {
        let lib = ComObj::new(library_vtable(), library);
        let info = info_at(lib, 0, false);
        let mut storage = [0u8; 9];
        let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        let other = info_at(lib, 1, false);
        assert_eq!(GetRecordInfoFromTypeInfo(other.cast(), out), E_INVALIDARG);
        assert!(out.read_unaligned().is_null());
        assert_eq!(info_release(other), 0);
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), out), S_OK);
        let record = out.read_unaligned();
        assert_eq!(info_release(info), 1);
        assert_eq!(ComObj::ref_count(lib), 2);
        let mut id = Guid::ZERO;
        call_hr(record, 6, &[&raw mut id as u64]).unwrap();
        assert_eq!(id, INTERFACE);
        let mut s = null_mut();
        call_hr(record, 7, &[&raw mut s as u64]).unwrap();
        assert_eq!(from_wide(s), "Settings");
        SysFreeString(s);
        let mut size = 0u32;
        call_hr(record, 8, &[&raw mut size as u64]).unwrap();
        assert_eq!(size, 48);
        call_hr(record, 9, &[out as u64]).unwrap();
        assert_eq!(out.read_unaligned(), info.cast());
        info_release(info);
        let mut count = 7u32;
        let mut names = [null_mut(); 5];
        call_hr(
            record,
            14,
            &[&raw mut count as u64, names.as_mut_ptr() as u64],
        )
        .unwrap();
        assert_eq!(count, 5);
        assert_eq!(
            names.map(|name| from_wide(name)),
            ["Count", "Active", "Object", "Label", "Value"]
        );
        let mut data = [0x7eu8; 50];
        let src = data.as_mut_ptr().add(1);
        call_hr(record, 3, &[src as u64]).unwrap();
        assert_eq!(&data[1..49], &[0; 48]);
        assert_eq!([data[0], data[49]], [0x7e; 2]);
        let mut value = [3u64, 123, 0];
        let put = |flags, name, slot| {
            call_hr(
                record,
                slot,
                &[flags, src as u64, name, value.as_ptr() as u64],
            )
        };
        assert_eq!(put(0, names[0] as u64, 12), Err(E_INVALIDARG));
        assert_eq!(
            put(4, to_wide_z("count").as_ptr() as u64, 12),
            Err(0x8002_8017u32 as i32)
        );
        put(4, names[0] as u64, 13).unwrap();
        assert_eq!(src.cast::<u32>().read_unaligned(), 123);
        value = [0; 3];
        let mut array = 1usize;
        call_hr(
            record,
            11,
            &[
                src as u64,
                names[0] as u64,
                value.as_mut_ptr() as u64,
                &raw mut array as u64,
            ],
        )
        .unwrap();
        assert_eq!(array, 0);
        assert_eq!(value, [0x4003, src as u64, 0]);
        (value[1] as *mut u32).write_unaligned(987);
        assert_eq!(
            com_call_slot_raw(record, 15, &[record as u64]).unwrap() as i32,
            1
        );
        // A real COM reference and a length-prefixed BSTR with an embedded NUL.
        ComObj::add_ref(lib);
        src.add(8).cast::<*mut Lib>().write_unaligned(lib);
        let bstr = SysAllocStringLen([65u16, 0, 66].as_ptr(), 3);
        value = [8, bstr as u64, 0];
        for name in [names[3], names[4]] {
            call_hr(
                record,
                12,
                &[4, src as u64, name as u64, value.as_ptr() as u64],
            )
            .unwrap();
        }
        SysFreeString(bstr);
        let label = src.add(16).cast::<*mut u16>().read_unaligned();
        let nested = src.add(32).cast::<*mut u16>().read_unaligned();
        assert_ne!(label, nested);
        assert_eq!(nested.add(2).read_unaligned(), 66);
        value = [0; 3];
        call_hr(
            record,
            10,
            &[src as u64, names[3] as u64, value.as_mut_ptr() as u64],
        )
        .unwrap();
        assert_eq!(value[0], 8);
        assert_ne!(value[1], label as u64);
        assert_eq!((value[1] as *const u16).add(2).read_unaligned(), 66);
        assert_eq!(super::super::VariantClear(value.as_mut_ptr().cast()), S_OK);
        call_hr(record, 17, &[src as u64, out as u64]).unwrap();
        let copy = out.read_unaligned().cast::<u8>();
        assert_eq!(ComObj::ref_count(lib), 4);
        assert_eq!(copy.cast::<u32>().read_unaligned(), 987);
        let new_label = copy.add(16).cast::<*mut u16>().read_unaligned();
        assert_ne!(new_label, label);
        assert_eq!(new_label.add(2).read_unaligned(), 66);
        call_hr(record, 5, &[src as u64, copy as u64]).unwrap();
        call_hr(record, 5, &[copy as u64, copy as u64]).unwrap();
        assert_eq!(ComObj::ref_count(lib), 4);
        call_hr(record, 4, &[src as u64]).unwrap();
        assert_eq!(ComObj::ref_count(lib), 3);
        assert_eq!(src.cast::<u32>().read_unaligned(), 987);
        assert_eq!(&data[9..49], &[0; 40]);
        call_hr(record, 18, &[copy as u64]).unwrap();
        assert_eq!(ComObj::ref_count(lib), 2);
        names.into_iter().for_each(|name| SysFreeString(name));
        assert_eq!(crate::com::com_call_release(record), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_record_rejects_overlapping_and_recursive_fields() {
    let image = record_fixture();
    for recursive in [false, true] {
        let mut library = parse_msft(&image).unwrap();
        let field = &mut library.types[0].members[3];
        if recursive {
            field.ty = 0;
            library.descriptors = words(&[29, 0]);
        } else {
            field.detail = Detail::Variable { kind: 0, value: 8 };
        }
        unsafe {
            let lib = ComObj::new(library_vtable(), library);
            let info = info_at(lib, 0, false);
            let mut record = null_mut();
            assert_eq!(
                GetRecordInfoFromTypeInfo(info.cast(), &mut record),
                TYPE_E_INVDATAREAD
            );
            assert!(record.is_null());
            assert_eq!(info_release(info), 0);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}

#[test]
fn msft_record_alias_and_nested_variant() {
    let mut library = parse_msft(&record_fixture()).unwrap();
    let alias = &mut library.types[1];
    alias.attr.kind = TKIND_ALIAS;
    alias.attr.guid = LIBID;
    alias.attr.vars = 0;
    alias.data = 0;
    alias.members.clear();
    library.descriptors = words(&[29, 0]);
    library.types.push(TypeInfo {
        attr: TypeAttr {
            guid: Guid::ZERO,
            instance_size: 48,
            kind: 1,
            vars: 1,
            ..TypeAttr::default()
        },
        doc: Documentation {
            name: Some("Outer".into()),
            description: None,
            context: 0,
        },
        href: 200,
        data: 0,
        dll: None,
        implemented: Vec::new(),
        members: vec![Member {
            id: 77,
            ty: 0,
            doc: Documentation {
                name: Some("Inner".into()),
                description: None,
                context: 0,
            },
            flags: 0,
            detail: Detail::Variable { kind: 0, value: 0 },
        }],
    });
    unsafe {
        let lib = ComObj::new(library_vtable(), library);
        let mut record = null_mut();
        let info = info_at(lib, 1, false);
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut record), S_OK);
        assert_eq!(info_release(info), 0);
        let mut id = Guid::ZERO;
        call_hr(record, 6, &[&raw mut id as u64]).unwrap();
        assert_eq!(id, LIBID);
        assert_eq!(crate::com::com_call_release(record), 0);
        let info = info_at(lib, 2, false);
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut record), S_OK);
        assert_eq!(info_release(info), 1);
        let data = com_call_slot_raw(record, 16, &[]).unwrap() as *mut u8;
        let val = alloc_text("original").unwrap();
        data.add(16).cast::<*mut u16>().write_unaligned(val);
        let mut value = [0u64; 3];
        let inner = to_wide_z("Inner");
        call_hr(
            record,
            10,
            &[
                data as u64,
                inner.as_ptr() as u64,
                value.as_mut_ptr() as u64,
            ],
        )
        .unwrap();
        assert_eq!(value[0], 36);
        assert_ne!(value[1], data as u64);
        let nested = (value[1] as *mut u8)
            .add(16)
            .cast::<*mut u16>()
            .read_unaligned();
        assert_ne!(val, nested);
        assert_eq!(from_wide(nested), "original");
        nested.write_unaligned(65);
        call_hr(
            record,
            12,
            &[4, data as u64, inner.as_ptr() as u64, value.as_ptr() as u64],
        )
        .unwrap();
        assert_eq!(super::super::VariantClear(value.as_mut_ptr().cast()), S_OK);
        let replacement = data.add(16).cast::<*mut u16>().read_unaligned();
        assert_eq!(from_wide(replacement), "Ariginal");
        call_hr(record, 18, &[data as u64]).unwrap();
        assert_eq!(crate::com::com_call_release(record), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

fn import_fixture() -> Vec<u8> {
    const DIR: usize = 0x5c;
    const INFO: usize = DIR + 15 * 16;
    let mut bytes = fixture();
    put(&mut bytes, 8, 24);
    put(&mut bytes, INFO + 0x18, 0);
    put(&mut bytes, INFO + 0x2c, u32::MAX);
    put(&mut bytes, INFO + 0x4c, 1 | (32 << 16));
    put(&mut bytes, INFO + 0x54, 1);
    let filename = b"Unknown.tlb";
    let mut file = words(&[0, 0, 0x0025_0003]);
    file.extend(((filename.len() as u16) << 2 | 1).to_le_bytes());
    file.extend(filename);
    file.resize(file.len().next_multiple_of(4), 0x57);
    let refs = words(&[0x0301_0000, 0, 24, 1, 0, 1]);
    for (index, data) in [(1, refs), (2, file)] {
        let start = bytes.len() as u32;
        put(&mut bytes, DIR + index * 16, start);
        put(&mut bytes, DIR + index * 16 + 4, data.len() as u32);
        bytes.extend(data);
    }
    bytes
}

#[test]
fn msft_import_directory_and_dispatch_hrefs() {
    let mut bytes = import_fixture();
    assert_eq!(parse_msft(&bytes).unwrap().imports.len(), 2);
    let pos = dword(&bytes, 0x5c + 16).unwrap() as usize;
    put(&mut bytes, pos + 4, 1);
    assert!(parse_msft(&bytes).is_none());
    let mut library = parse_msft(&fixture()).unwrap();
    // The derived dispatch view must expose the inherited method and
    // resolve its parameter's reference in the base interface.
    library.types[0].attr.flags |= TYPEFLAG_FDUAL;
    library.descriptors.extend(words(&[29, 100]));
    if let Detail::Function { params, .. } = &mut library.types[0].members[0].detail {
        params[0].ty = 8;
    }
    library.types.push(TypeInfo {
        attr: TypeAttr {
            kind: TKIND_DISPATCH,
            impl_types: 1,
            vtable_size: 8,
            flags: TYPEFLAG_FDUAL,
            ..TypeAttr::default()
        },
        href: 200,
        implemented: vec![(0, 0)],
        members: Vec::new(),
        doc: Documentation {
            name: Some("Derived".into()),
            description: None,
            context: 0,
        },
        data: 0,
        dll: None,
    });
    unsafe {
        let lib = ComObj::new(library_vtable(), library);
        let derived = info_at(lib, 2, false);
        let mut desc = null_mut();
        assert_eq!(info_func(derived, 0, &mut desc), S_OK);
        assert_eq!((*desc).id, 7);
        assert_eq!((*desc).kind, 4);
        let param = &*((*desc).params as *const Element);
        assert_eq!(param.ty.vt, 29);
        assert_eq!(param.ty.value, 0x0100_0064);
        let mut target = null_mut();
        assert_eq!(
            info_ref_info(derived, param.ty.value as u32, &mut target),
            S_OK
        );
        assert_eq!((*target.cast::<Info>()).index, 1);
        info_release(target.cast());
        info_release_func(derived, desc);
        assert_eq!(info_ref_info(derived, 2, &mut target), S_OK);
        assert_eq!((*target.cast::<Info>()).kind(), TKIND_DISPATCH);
        info_release(target.cast());
        assert_eq!(info_release(derived), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_record_and_constant_property_invocation() {
    unsafe {
        let lib = ComObj::new(library_vtable(), parse_msft(&record_fixture()).unwrap());
        let enum_info = info_at(lib, 1, false);
        let mut args = [0u64; 3];
        let mut result = [0u64; 3];
        let invoke = |info, ptr, id, flags, args: &mut [u64; 3], out: &mut [u64; 3]| {
            info_invoke(
                info,
                ptr,
                id,
                flags,
                args.as_mut_ptr().cast(),
                out.as_mut_ptr().cast(),
                null_mut(),
                null_mut(),
            )
        };
        assert_eq!(
            invoke(enum_info, null_mut(), 17, 2, &mut args, &mut result),
            S_OK
        );
        assert_eq!(result, [3, 42, 0]);
        assert_eq!(
            invoke(enum_info, null_mut(), 17, 4, &mut args, &mut result),
            0x8002_0003u32 as i32
        );
        assert_eq!(info_release(enum_info), 0);
        let info = info_at(lib, 0, false);
        let mut data = [0u8; 49];
        let instance = data.as_mut_ptr().add(1);
        let label = SysAllocStringLen([65u16, 0, 66].as_ptr(), 3);
        let value = [8u64, label as u64, 0];
        let mut named = -1i32;
        args = [value.as_ptr() as u64, &raw mut named as u64, 1 | (1 << 32)];
        assert_eq!(
            invoke(info, instance.cast(), 40, 4, &mut args, &mut result),
            0x8002_0004u32 as i32
        );
        assert_eq!(instance.add(16).cast::<usize>().read_unaligned(), 0);
        named = -3;
        assert_eq!(named, -3);
        assert_eq!(
            invoke(info, instance.cast(), 40, 4, &mut args, &mut result),
            S_OK
        );
        let stored = instance.add(16).cast::<*mut u16>().read_unaligned();
        assert_ne!(stored, label);
        assert_eq!(stored.add(2).read_unaligned(), 66);
        SysFreeString(label);
        assert_eq!(
            invoke(info, instance.cast(), 40, 2, &mut args, &mut result),
            0x8002_000eu32 as i32
        );
        args = [0; 3];
        assert_eq!(
            invoke(info, instance.cast(), 40, 2, &mut args, &mut result),
            S_OK
        );
        assert_eq!(result[0], 8);
        assert_ne!(result[1], stored as u64);
        SysFreeString(stored);
        assert_eq!((result[1] as *const u16).add(2).read_unaligned(), 66);
        assert_eq!(super::super::VariantClear(result.as_mut_ptr().cast()), S_OK);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_invalid_record_storage_and_constant_tags() {
    for (vt, descs, kind, expected) in [
        (0x8000_0003, vec![], 3, TYPE_E_INVDATAREAD),
        (0, words(&[26, 0x8000_0003]), 0, TYPE_E_UNSUPFORMAT),
        (0, words(&[26, 8, 29, 100]), 0, TYPE_E_UNSUPFORMAT),
        (0x8000_001e, vec![], 0, TYPE_E_UNSUPFORMAT),
        (0, words(&[29, 100]), 0, TYPE_E_UNSUPFORMAT),
    ] {
        let mut lib = parse_msft(&record_fixture()).unwrap();
        lib.types[0].members[2].ty = vt;
        lib.types[0].members[2].detail = Detail::Variable { kind, value: 8 };
        lib.types[1].attr.kind = 7; // union
        lib.descriptors = descs;
        unsafe {
            let object = ComObj::new(library_vtable(), lib);
            let info = info_at(object, 0, false);
            let mut out = 1usize as *mut c_void;
            assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut out), expected);
            assert!(out.is_null());
            if kind == 3 {
                let mut args = [0u8; 24];
                assert_eq!(
                    info_invoke(
                        info,
                        null_mut(),
                        30,
                        2,
                        args.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                        null_mut()
                    ),
                    E_NOTIMPL
                );
            }
            info_release(info);
            assert_eq!(ComObj::release(object), 0);
        }
    }
    let mut lib = parse_msft(&fixture()).unwrap();
    for vt in [9u16, 13] {
        let mut storage = DescriptorStorage::default();
        let code = 0x8000_0000 | ((vt as u32) << 26);
        assert_eq!(storage.constant(&lib, code).unwrap(), [vt as u64, 0, 0]);
        assert_eq!(storage.constant(&lib, code | 1), Err(TYPE_E_INVDATAREAD));
        lib.values = [vt.to_le_bytes().as_slice(), 1u32.to_le_bytes().as_slice()].concat();
        assert_eq!(storage.constant(&lib, 0), Err(TYPE_E_UNSUPFORMAT));
    }
}

#[test]
fn msft_record_no_copy_scalar_and_ownership_controls() {
    unsafe {
        let lib = ComObj::new(library_vtable(), parse_msft(&record_fixture()).unwrap());
        let info = info_at(lib, 0, false);
        let mut out = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut out), S_OK);
        let mut data = [0u8; 48];
        let mut value = [3u64, 847, 0];
        let ptr = data.as_mut_ptr();
        let put = |name: &str, value: &[u64; 3]| {
            call_hr(
                out,
                13,
                &[
                    4,
                    ptr as u64,
                    to_wide_z(name).as_ptr() as u64,
                    value.as_ptr() as u64,
                ],
            )
        };
        assert_eq!(put("Active", &value), Err(0x8002_0005u32 as i32));
        assert_eq!(put("Value", &value), Ok(()));
        assert_eq!(put("Count", &value), Ok(()));
        assert_eq!(
            data.as_ptr().add(24).cast::<[u64; 3]>().read_unaligned(),
            value
        );
        assert_eq!(data.as_ptr().cast::<u32>().read_unaligned(), 847);
        let label = alloc_text("still owned").unwrap();
        value = [8, label as u64, 0];
        assert_eq!(put("Label", &value), Err(E_NOTIMPL));
        assert_eq!(data.as_ptr().add(16).cast::<usize>().read_unaligned(), 0);
        assert_eq!(from_wide(label), "still owned");
        SysFreeString(label);
        call_hr(out, 4, &[data.as_mut_ptr() as u64]).unwrap();
        crate::com::com_call_release(out);
        info_release(info);
        assert_eq!(ComObj::release(lib), 0);
    }
}

fn array_record(vt: u16, bounds: &[(u32, i32)], size: u32) -> Library {
    let mut model = parse_msft(&record_fixture()).unwrap();
    let ty = &mut model.types[0];
    ty.attr.vars = 1;
    ty.attr.instance_size = size;
    ty.members.truncate(1);
    ty.members[0].doc.name = Some(Arc::from("Entries"));
    ty.members[0].ty = 0;
    model.descriptors = words(&[28, 0]);
    model.arrays = words(&[
        0x8000_0000 | vt as u32,
        bounds.len() as u32 | (bounds.len() as u32 * 8) << 16,
    ]);
    for &(length, lower) in bounds {
        model.arrays.extend(words(&[length, lower as u32]));
    }
    model
}

#[test]
fn msft_record_fixed_array_shape_copy_and_bounds() {
    unsafe {
        let lib = ComObj::new(library_vtable(), array_record(3, &[(2, -1), (3, 4)], 24));
        let info = info_at(lib, 0, false);
        let mut rec = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut rec), S_OK);
        info_release(info);
        let name = to_wide_z("Entries");
        let mut input = [0xaau8; 26];
        let src = input.as_mut_ptr().add(1);
        src.cast::<[u32; 6]>().write_unaligned([1, 2, 3, 4, 5, 6]);
        let mut result = [0u64; 3];
        call_hr(
            rec,
            10,
            &[src as u64, name.as_ptr() as u64, result.as_mut_ptr() as u64],
        )
        .unwrap();
        assert_eq!(result[0], 0x2003);
        let sa = result[1] as *mut u8;
        assert_eq!(super::super::SafeArrayGetDim(sa.cast()), 2);
        let mut lower = 0;
        assert_eq!(super::super::SafeArrayGetLBound(sa, 1, &mut lower), S_OK);
        assert_eq!(lower, -1);
        let mut upper = 0;
        assert_eq!(super::super::SafeArrayGetUBound(sa, 2, &mut upper), S_OK);
        assert_eq!(upper, 6);
        let mut data = null_mut();
        assert_eq!(super::super::SafeArrayAccessData(sa, &mut data), S_OK);
        assert_eq!(data.cast::<[u32; 6]>().read_unaligned(), [1, 2, 3, 4, 5, 6]);
        data.cast::<u32>().write_unaligned(103);
        assert_eq!(super::super::SafeArrayUnaccessData(sa), S_OK);
        assert_eq!(src.cast::<u32>().read_unaligned(), 1);
        let args = [4, src as u64, name.as_ptr() as u64, result.as_ptr() as u64];
        assert_eq!(call_hr(rec, 13, &args), Err(E_NOTIMPL));
        let mut borrowed = 1usize;
        let mut reference = [0u64; 3];
        assert_eq!(
            call_hr(
                rec,
                11,
                &[
                    src as u64,
                    name.as_ptr() as u64,
                    reference.as_mut_ptr() as u64,
                    &raw mut borrowed as u64
                ]
            ),
            Err(E_NOTIMPL)
        );
        assert_eq!(borrowed, 0);
        call_hr(rec, 12, &args).unwrap();
        assert_eq!(src.cast::<u32>().read_unaligned(), 103);
        // A vector with the same total size is not a compatible matrix.
        let bounds = [6u32, 0];
        let wrong = super::super::SafeArrayCreate(3, 1, bounds.as_ptr().cast());
        assert!(!wrong.is_null());
        let mut replacement = [0x2003u64, wrong as u64, 0];
        assert_eq!(
            call_hr(
                rec,
                12,
                &[
                    4,
                    src as u64,
                    name.as_ptr() as u64,
                    replacement.as_ptr() as u64
                ]
            ),
            Err(0x8002_0005u32 as i32)
        );
        assert_eq!(src.cast::<u32>().read_unaligned(), 103);
        assert_eq!(
            super::super::VariantClear(replacement.as_mut_ptr().cast()),
            S_OK
        );
        assert_eq!(super::super::VariantClear(result.as_mut_ptr().cast()), S_OK);
        assert_eq!([input[0], input[25]], [0xaa; 2]);
        crate::com::com_call_release(rec);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_record_inline_string_array_owns_each_element() {
    unsafe {
        let lib = ComObj::new(library_vtable(), array_record(8, &[(2, 0)], 16));
        let info = info_at(lib, 0, false);
        let mut rec = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut rec), S_OK);
        info_release(info);
        let name = to_wide_z("Entries");
        let mut src = [alloc_text("first").unwrap(), alloc_text("second").unwrap()];
        let mut dst = [null_mut::<u16>(); 2];
        call_hr(rec, 5, &[src.as_ptr() as u64, dst.as_mut_ptr() as u64]).unwrap();
        assert_ne!(src[1], dst[1]);
        assert_eq!(from_wide(dst[1]), "second");
        let mut value = [0u64; 3];
        call_hr(
            rec,
            10,
            &[
                src.as_ptr() as u64,
                name.as_ptr() as u64,
                value.as_mut_ptr() as u64,
            ],
        )
        .unwrap();
        assert_eq!(value[0], 0x2008);
        call_hr(rec, 4, &[src.as_mut_ptr() as u64]).unwrap();
        assert_eq!(src, [null_mut(); 2]);
        call_hr(
            rec,
            12,
            &[
                4,
                src.as_mut_ptr() as u64,
                name.as_ptr() as u64,
                value.as_ptr() as u64,
            ],
        )
        .unwrap();
        assert_eq!(super::super::VariantClear(value.as_mut_ptr().cast()), S_OK);
        assert_eq!(from_wide(src[0]), "first");
        assert_ne!(src[0], dst[0]);
        call_hr(rec, 4, &[src.as_mut_ptr() as u64]).unwrap();
        call_hr(rec, 4, &[dst.as_mut_ptr() as u64]).unwrap();
        crate::com::com_call_release(rec);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_record_rejects_invalid_array_layouts() {
    let mut nested = array_record(3, &[(2, 0)], 16);
    put(&mut nested.arrays, 0, 8);
    nested.arrays.extend(words(&[0x8000_0003, 0x80001, 2, 0]));
    nested.descriptors.extend(words(&[28, 16]));
    for (model, expected) in [
        (array_record(3, &[(0, 0)], 4), TYPE_E_INVDATAREAD),
        (array_record(3, &[(16, 0)], 4), TYPE_E_INVDATAREAD),
        (array_record(3, &[(2, i32::MAX)], 8), TYPE_E_INVDATAREAD),
        (array_record(3, &[(1, 0); 65], 4), TYPE_E_UNSUPFORMAT),
        (nested, TYPE_E_UNSUPFORMAT),
    ] {
        unsafe {
            let lib = ComObj::new(library_vtable(), model);
            let info = info_at(lib, 0, false);
            let mut rec = null_mut();
            assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut rec), expected);
            assert!(rec.is_null());
            info_release(info);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}

fn rpc_fixture() -> Library {
    let mut lib = parse_msft(&fixture()).unwrap();
    let mut parent = lib.types[0].clone();
    parent.href = INFO_SIZE as u32;
    parent.attr.guid = crate::com::IID_IUnknown;
    parent.attr.vtable_size = 24;
    parent.attr.funcs = 3;
    parent.members = (0..3)
        .map(|index| {
            let mut method = lib.types[0].members[0].clone();
            if let Detail::Function { vtable_offset, .. } = &mut method.detail {
                *vtable_offset = index * 8;
            }
            method
        })
        .collect();
    lib.types[0].attr.impl_types = 1;
    lib.types[0].implemented.push((parent.href, 0));
    lib.types[1] = parent;
    lib
}

#[test]
fn msft_rpc_live_identity_pin_and_descriptor_ownership() {
    unsafe {
        let mut fixture = rpc_fixture();
        let file = r"C:\Library.tlb";
        fixture.origin = Some(Arc::from(file));
        let lib = ComObj::new(library_vtable(), fixture);
        let info = info_at(lib, 0, false);
        // Neither a forged vtable nor an unpublished slot in the correct
        // native array may be trusted by rpcrt4.
        let fake = [info_vtable() as usize, 1, lib as usize, 0, 0];
        let unpublished = &ComObj::inner(lib).views.get().unwrap()[1][0];
        for address in [
            0,
            usize::MAX,
            fake.as_ptr() as usize,
            std::ptr::from_ref(unpublished) as usize,
        ] {
            assert!(with_rpc_type_info(address, |_, _, _, _| Ok(())).is_none());
            assert!(rpc::published_origin(address, lib as usize, 0).is_none());
        }
        let address = info as usize;
        let fake_library = [library_vtable() as usize];
        assert!(rpc::published_origin(address, fake_library.as_ptr() as usize, 0).is_none());
        assert!(rpc::published_origin(address, lib as usize, 1).is_none());
        assert_eq!(
            rpc::published_origin(address, lib as usize, 0).as_deref(),
            Some(file)
        );
        assert_eq!(info_release(info), 0);
        assert!(rpc::published_origin(address, lib as usize, 0).is_none());
        assert!(with_rpc_type_info(address, |_, _, _, _| Ok(())).is_none());
        let info = info_at(lib, 0, false);
        assert_eq!(info as usize, address);
        assert_eq!(ComObj::release(lib), 1);
        let result = with_rpc_type_info(address, |attr, parent, library, methods| {
            assert_eq!((attr as *const TypeAttr).read_unaligned().guid, INTERFACE);
            assert_eq!(
                (parent as *const TypeAttr).read_unaligned().guid,
                crate::com::IID_IUnknown
            );
            assert_eq!((library as *const LibAttr).read_unaligned().guid, LIBID);
            assert_eq!(methods.len(), 1);
            // A re-entrant release on another thread leaves the pin owning
            // the final reference. Re-entry must not contend with the lock.
            assert_eq!(
                std::thread::spawn(move || info_release(address as *mut Info))
                    .join()
                    .unwrap(),
                1
            );
            assert_eq!(
                with_rpc_type_info(address, |_, _, _, _| Err::<(), _>(E_FAIL)),
                Some(Err(E_FAIL))
            );
            let method = &*(methods[0] as *const FuncDesc);
            assert_eq!(
                (method.id, method.result.ty.vt, method.offset, method.count),
                (7, 25, 24, 2)
            );
            let arg = &*(method.params as *const Element).add(1);
            assert_eq!((arg.flags, arg.ty.vt), (10, 26));
            assert_eq!((arg.ty.value as *const TypeDesc).read_unaligned().vt, 3);
            Ok(7)
        });
        assert_eq!(result, Some(Ok(7)));
        assert!(with_rpc_type_info(address, |_, _, _, _| Ok(())).is_none());
    }
}

#[test]
fn msft_rpc_rejects_imports_dual_and_invalid_method_layouts() {
    for mode in 0..6 {
        let mut data = rpc_fixture();
        let expected = match mode {
            0 => {
                data.attr.syskind = SYS_WIN32;
                E_NOTIMPL
            }
            1 => {
                data.types[0].implemented[0].0 = 1;
                E_NOTIMPL
            }
            2 => {
                data.types[1].attr.guid = LIBID;
                E_NOTIMPL
            }
            3 => {
                data.types[0].attr.flags |= TYPEFLAG_FDUAL;
                E_NOTIMPL
            }
            4 => E_NOTIMPL,
            _ => {
                if let Detail::Function { vtable_offset, .. } = &mut data.types[0].members[0].detail
                {
                    *vtable_offset = 32;
                }
                TYPE_E_INVDATAREAD
            }
        };
        unsafe {
            let lib = ComObj::new(library_vtable(), data);
            let info = info_at(lib, 0, mode == 4);
            assert_eq!(
                with_rpc_type_info(info as usize, |_, _, _, _| Ok(())),
                Some(Err(expected))
            );
            assert_eq!(info_release(info), 0);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}

#[test]
fn msft_foreign_metadata_checks_slots_before_callbacks() {
    static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
    unsafe {
        // A transfer without AddRef must consume the owned reference. A
        // borrowed input never changes the reference count on this error.
        let table = register_vtable_once(&TABLE, || {
            [0, 0, crate::com::com_release::<u32> as *const () as usize]
        });
        let object = ComObj::new(table, 0u32);
        ComObj::add_ref(object);
        assert!(metadata_ptr(object.cast(), false).is_err());
        assert_eq!(ComObj::ref_count(object), 1);
        assert!(metadata_ptr(object.cast(), true).is_err());
        assert_eq!(ComObj::ref_count(object), 1);
        assert_eq!(ComObj::release(object), 0);

        let lib = ComObj::new(library_vtable(), parse_msft(&record_fixture()).unwrap());
        let info = info_at(lib, 0, false);
        let mut record = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut record), S_OK);
        let invalid_slots = [usize::MAX; 8];
        for table in [usize::MAX, invalid_slots.as_ptr() as usize] {
            let mut unaligned = [0u8; 9];
            let obj = unaligned.as_mut_ptr().add(1).cast::<c_void>();
            obj.cast::<usize>().write_unaligned(table);
            let mut out = 1usize as *mut c_void;
            assert_eq!(GetRecordInfoFromTypeInfo(obj, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert!(Registration::read(obj).is_err());
            assert_eq!(call_metadata(record, 15, &[obj as u64]).unwrap() as i32, 0);
        }
        crate::com::com_call_release(record);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_checked_name_snapshots_and_inaccessible_record_arguments() {
    unsafe {
        let mut raw = vec![0u8; 8192];
        let split = 4095 - (raw.as_ptr() as usize & 4095);
        raw[split..split + 4].copy_from_slice(&[b'X', 0, 0, 0]);
        let name = raw.as_ptr().add(split).cast::<u16>();
        assert_eq!(guest_text(name).as_deref(), Ok("X"));
        assert_eq!(
            LHashValOfNameSys(SYS_WIN64, 0x409, name),
            LHashValOfNameSysA(SYS_WIN64, 0x409, b"X\0".as_ptr())
        );
        let unterminated = vec![b'x' as u16; 65536];
        assert_eq!(guest_text(unterminated.as_ptr()), Err(TYPE_E_SIZETOOBIG));
        let invalid = usize::MAX as *mut u8;
        assert_eq!(guest_text(invalid.cast()), Err(E_INVALIDARG));
        assert_eq!(LHashValOfNameSysA(SYS_WIN64, 0x409, invalid), 0);
        assert_eq!(LHashValOfNameSys(SYS_WIN64, 0x409, invalid.cast()), 0);
        let mut out = 1usize as *mut c_void;
        assert_eq!(LoadTypeLibEx(invalid.cast(), 2, &mut out), E_INVALIDARG);
        assert!(out.is_null());
        assert_eq!(LoadTypeLibEx(name, 2, invalid.cast()), E_INVALIDARG);
        assert_eq!(
            GetRecordInfoFromTypeInfo(invalid.cast(), &mut out),
            E_INVALIDARG
        );
        let lib = ComObj::new(library_vtable(), parse_msft(&record_fixture()).unwrap());
        let info = info_at(lib, 0, false);
        let mut record = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(info.cast(), &mut record), S_OK);
        let mut data = [0u64; 4];
        let mut variant = [0u64; 3];
        let start = data.as_mut_ptr() as u64;
        let value = variant.as_mut_ptr() as u64;
        for (slot, args) in [
            (10, vec![start, invalid as u64, value]),
            (10, vec![start, name as u64, invalid as u64]),
            (11, vec![start, name as u64, value, invalid as u64]),
            (12, vec![4, start, name as u64, invalid as u64]),
            (14, vec![invalid as u64, 0]),
        ] {
            assert_eq!(call_hr(record, slot, &args), Err(E_INVALIDARG));
        }
        assert_eq!(data, [0; 4]);
        assert_eq!(variant, [0; 3]);
        crate::com::com_call_release(record);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_inaccessible_metadata_outputs_do_not_publish_or_allocate() {
    unsafe {
        let invalid = usize::MAX as *mut u8;
        let lib = ComObj::new(library_vtable(), parse_msft(&metadata_fixture()).unwrap());
        let info = info_at(lib, 0, false);
        let mut out = 1usize as *mut c_void;
        let mut index = 0xa5a5_a5a5;
        assert_eq!(lib_query(lib, invalid.cast(), &mut out), E_POINTER);
        assert!(out.is_null());
        assert_eq!(info_query(info, &IID_TYPE_INFO2, invalid.cast()), E_POINTER);
        assert_eq!(lib_info(lib, 0, invalid.cast()), E_INVALIDARG);
        assert_eq!(lib_guid(lib, invalid.cast(), &mut out), E_INVALIDARG);
        assert_eq!(info_attr(info, invalid.cast()), E_INVALIDARG);
        assert_eq!(info_func(info, 0, invalid.cast()), E_INVALIDARG);
        assert_eq!(
            info_names(info, 0, invalid.cast(), 1, &mut index),
            E_INVALIDARG
        );
        assert_eq!(info_parent(info, invalid.cast(), &mut index), E_INVALIDARG);
        assert_eq!(info_parent(info, &mut out, invalid.cast()), E_INVALIDARG);
        assert_eq!(
            metadata::lib_statistics(lib, &mut index, invalid.cast()),
            E_INVALIDARG
        );
        assert_eq!(metadata::lib_custom(lib, &LIBID, invalid), E_INVALIDARG);
        assert_eq!(metadata::info_all(info, invalid), E_INVALIDARG);
        assert_eq!(index, 0xa5a5_a5a5);
        assert!(out.is_null());
        let mut name = 1usize as *mut u16;
        assert_eq!(
            lib_doc(lib, -1, &mut name, null_mut(), invalid.cast(), null_mut()),
            E_INVALIDARG
        );
        assert_eq!(
            metadata::lib_help(lib, -1, 0, &mut name, invalid.cast(), null_mut()),
            E_INVALIDARG
        );
        assert_eq!(
            info_entry(info, 0, 1, &mut name, null_mut(), invalid.cast()),
            E_INVALIDARG
        );
        assert_eq!(name as usize, 1);
        assert_eq!(
            CreateTypeLib2(SYS_WIN64, to_wide_z("test.tlb").as_ptr(), invalid.cast()),
            E_INVALIDARG
        );
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_compiler_binds_application_object_and_declaring_interface() {
    let mut image = parse_msft(&fixture()).unwrap();
    let app = &mut image.types[1];
    app.attr.kind = TKIND_COCLASS;
    app.attr.vars = 0;
    app.attr.flags = 1; // TYPEFLAG_FAPPOBJECT
    app.attr.impl_types = 1;
    app.implemented.push((0, 1));
    app.members.clear();
    app.doc.name = Some(Arc::from("Application"));
    let href = app.href;
    unsafe {
        let lib = ComObj::new(library_vtable(), image);
        let mut global = null_mut();
        assert_eq!(lib_comp(lib, &mut global), S_OK);
        let mut owner = null_mut();
        let mut kind = 0;
        let mut binding = null_mut();
        let name = to_wide_z("double");
        assert_eq!(
            compiler_bind(
                global.cast(),
                name.as_ptr(),
                0,
                2,
                &mut owner,
                &mut kind,
                &mut binding
            ),
            TYPE_E_TYPEMISMATCH
        );
        assert!(owner.is_null() && kind == 0 && binding.is_null());
        assert_eq!(
            compiler_bind(
                global.cast(),
                name.as_ptr(),
                0,
                1,
                &mut owner,
                &mut kind,
                &mut binding
            ),
            S_OK
        );
        let app = owner.cast::<Info>();
        assert_eq!((kind, (*app).index), (4, 1)); // DESCKIND_IMPLICITAPPOBJ
        let desc = binding.cast::<VarDesc>();
        assert_eq!(
            ((*desc).id, (*desc).kind, (*desc).element.ty.vt),
            (-2, 1, 26)
        );
        let inner = ((*desc).element.ty.value as *const TypeDesc).read_unaligned();
        assert_eq!((inner.vt, inner.value), (29, href as usize));
        let mut same = null_mut();
        assert_eq!(info_ref_info(app, inner.value as u32, &mut same), S_OK);
        assert_eq!(same, owner);
        assert_eq!(info_release(same.cast()), 1);
        info_release_var(app, desc);
        let mut local = null_mut();
        assert_eq!(info_comp(app, &mut local), S_OK);
        assert_eq!(info_release(app), 1);
        assert_eq!(
            compiler_bind_type(local.cast(), null(), 0, null_mut(), &mut binding),
            E_POINTER
        );
        assert_eq!(
            compiler_bind_type(local.cast(), null(), 0, &mut owner, &mut binding),
            S_OK
        );
        assert!(owner.is_null() && binding.is_null());
        assert_eq!(
            compiler_bind(
                local.cast(),
                name.as_ptr(),
                0,
                1,
                &mut owner,
                &mut kind,
                &mut binding
            ),
            S_OK
        );
        let interface = owner.cast::<Info>();
        assert_eq!((kind, (*interface).index), (1, 0));
        let function = binding.cast::<FuncDesc>();
        assert_eq!((*function).id, 7);
        info_release_func(interface, function);
        assert_eq!(info_release(interface), 0);
        assert_eq!(crate::com::com_call_release(local), 0);
        assert_eq!(crate::com::com_call_release(global), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

fn optional_enum_library() -> Library {
    let mut image = parse_msft(&fixture()).unwrap();
    let mut alias = image.types[1].clone();
    alias.href = 200;
    alias.attr.kind = TKIND_ALIAS;
    alias.attr.vars = 0;
    alias.data = 0; // alias -> enum
    alias.members.clear();
    image.types.push(alias);
    image.descriptors = words(&[
        29,
        100, // VT_USERDEFINED enum
        29,
        200, // VT_USERDEFINED alias
        26,
        8, // VT_PTR -> alias
        26,
        0x800c_000c, // VT_PTR -> VT_VARIANT
    ]);
    let method = &mut image.types[0].members[0];
    method.ty = 0x8019_0019;
    method.detail = Detail::Function {
        kind: 1,
        invoke: 1,
        convention: 4,
        vtable_offset: 0,
        optional: 1,
        params: vec![
            Parameter {
                name: Some(Arc::from("mode")),
                ty: 0,
                flags: 1,
                default: None,
            },
            Parameter {
                name: Some(Arc::from("option")),
                ty: 24,
                flags: 0x31,
                default: Some(0xb000_0000),
            },
            Parameter {
                name: Some(Arc::from("answer")),
                ty: 16,
                flags: 10,
                default: None,
            },
        ],
        entry: None,
        ordinal: u16::MAX,
    };
    image
}

#[test]
fn msft_invoke_enum_alias_and_optional_variant_pointer() {
    unsafe extern "win64" fn execute(
        this: *mut ComObj<AtomicU32>,
        mode: i32,
        option: *const [u64; 3],
        answer: *mut i32,
    ) -> HRESULT {
        if mode != 5 || answer.is_null() {
            return E_INVALIDARG;
        }
        let extra = if option.is_null() {
            37
        } else {
            let value = option.read_unaligned();
            if value[0] != 3 {
                return E_INVALIDARG;
            }
            value[1] as i32
        };
        ComObj::inner(this).fetch_add(1, Ordering::AcqRel);
        answer.write_unaligned(mode + extra);
        S_OK
    }

    unsafe {
        static TABLE: OnceLock<[usize; 1]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || [execute as *const () as usize]);
        let object = ComObj::new(table, AtomicU32::new(0));
        let lib = ComObj::new(library_vtable(), optional_enum_library());
        let info = info_at(lib, 0, false);
        let invoke = |values: &[[u64; 3]]| {
            let mut params = [values.as_ptr() as u64, 0, values.len() as u64];
            let mut answer = [0u64; 3];
            let hr = info_invoke(
                info,
                object.cast(),
                7,
                1,
                params.as_mut_ptr().cast(),
                answer.as_mut_ptr().cast(),
                null_mut(),
                null_mut(),
            );
            (hr, answer)
        };
        let mode = [3, 5, 0];
        let omitted = [10, 0x8002_0004, 0];
        assert_eq!(invoke(&[mode]), (S_OK, [3, 42, 0]));
        assert_eq!(invoke(&[omitted, mode]), (S_OK, [3, 42, 0]));
        assert_eq!(invoke(&[[3, 18, 0], mode]), (S_OK, [3, 23, 0]));
        assert_eq!(invoke(&[]).0, 0x8002_000eu32 as i32);
        assert_eq!(ComObj::inner(object).load(Ordering::Acquire), 3);
        let mut func = null_mut();
        assert_eq!(info_func(info, 0, &mut func), S_OK);
        let first = (*func).params as *const Element;
        assert_eq!(((*first).ty.vt, (*first).ty.value), (29, 100));
        let nested = (*first.add(2)).ty.value as *const TypeDesc;
        assert_eq!(((*nested).vt, (*nested).value), (29, 200));
        info_release_func(info, func);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
        assert_eq!(ComObj::release(object), 0);
    }
}

#[test]
fn msft_invoke_rejects_cyclic_unknown_and_record_aliases() {
    for (alias, kind, error) in [
        (8, 0, TYPE_E_CIRCULARTYPE),
        (0x8009_0009, 0, E_NOTIMPL),
        (0x800d_000d, 0, E_NOTIMPL),
        (0, 1, E_NOTIMPL),
        (0, TKIND_INTERFACE, E_NOTIMPL),
        (0, TKIND_COCLASS, E_NOTIMPL),
    ] {
        let mut image = optional_enum_library();
        image.types[2].data = alias;
        image.types[1].attr.kind = kind;
        let mut desc = image.types[0].members[0].function(&image, false).unwrap();
        unsafe {
            let lib = ComObj::new(library_vtable(), image);
            let info = info_at(lib, 0, false);
            let entry = (*info).entry_for_type();
            assert_eq!(invoke::resolve_signature(entry, &mut desc), Err(error));
            assert_eq!(info_release(info), 0);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}

fn typed_interface_library() -> Library {
    let mut image = parse_msft(&fixture()).unwrap();
    let target = &mut image.types[1];
    target.attr.kind = TKIND_INTERFACE;
    target.attr.guid = LIBID;
    target.attr.vars = 0;
    target.attr.instance_size = 8;
    target.attr.alignment = 8;
    target.members.clear();
    image.descriptors = words(&[
        29, 100, // VT_USERDEFINED IFoo
        26, 0, // IFoo*
        26, 8, // IFoo**
    ]);
    let method = &mut image.types[0].members[0];
    if let Detail::Function { params, .. } = &mut method.detail {
        params[0].ty = 8;
        params[1].ty = 16;
    }
    image
}

#[test]
fn msft_invoke_narrows_interface_parameters_and_owns_the_retval() {
    struct Receiver {
        target: *mut ComObj<u32>,
        queries: AtomicU32,
        calls: AtomicU32,
        mode: AtomicU32,
    }
    unsafe extern "win64" fn query(
        this: *mut ComObj<Receiver>,
        iid: *const Guid,
        output: *mut *mut c_void,
    ) -> HRESULT {
        let object = ComObj::inner(this);
        object.queries.fetch_add(1, Ordering::AcqRel);
        output.write_unaligned(null_mut());
        if iid.read_unaligned() != LIBID || object.mode.load(Ordering::Acquire) == 1 {
            return crate::types::E_NOINTERFACE;
        }
        ComObj::add_ref(object.target);
        output.write_unaligned(object.target.cast());
        S_OK
    }
    unsafe extern "win64" fn echo(
        this: *mut ComObj<Receiver>,
        argument: *mut ComObj<u32>,
        result: *mut *mut ComObj<u32>,
    ) -> HRESULT {
        let object = ComObj::inner(this);
        if result.is_null() || (!argument.is_null() && argument != object.target) {
            return E_INVALIDARG;
        }
        object.calls.fetch_add(1, Ordering::AcqRel);
        if !argument.is_null() {
            ComObj::add_ref(argument);
        }
        result.write_unaligned(argument);
        if object.mode.load(Ordering::Acquire) == 2 {
            return E_FAIL;
        }
        S_OK
    }
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    static TARGET: OnceLock<[usize; 3]> = OnceLock::new();
    unsafe {
        let target = ComObj::new(
            register_vtable_once(&TARGET, || {
                [
                    0,
                    crate::com::com_add_ref::<u32> as *const () as usize,
                    crate::com::com_release::<u32> as *const () as usize,
                ]
            }),
            0,
        );
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                crate::com::com_add_ref::<Receiver> as *const () as usize,
                crate::com::com_release::<Receiver> as *const () as usize,
                echo as *const () as usize,
            ]
        });
        let object = ComObj::new(
            table,
            Receiver {
                target,
                queries: AtomicU32::new(0),
                calls: AtomicU32::new(0),
                mode: AtomicU32::new(0),
            },
        );
        let probe = ComObj::inner(object);
        let lib = ComObj::new(library_vtable(), typed_interface_library());
        let info = info_at(lib, 0, false);
        let invoke = |mut value: [u64; 3]| {
            let before = value;
            let mut params = [value.as_mut_ptr() as u64, 0, 1];
            let mut answer = [0u64; 3];
            let mut error = u32::MAX;
            let hr = info_invoke(
                info,
                object.cast(),
                7,
                1,
                params.as_mut_ptr().cast(),
                answer.as_mut_ptr().cast(),
                null_mut(),
                &mut error,
            );
            assert_eq!(value, before);
            (hr, answer, error)
        };
        let value = [13, object as u64, 0];
        for input in [
            value,
            [0x400d, &raw const object as u64, 0],
            [0x400c, value.as_ptr() as u64, 0],
        ] {
            let (hr, mut answer, _) = invoke(input);
            assert_eq!((hr, answer), (S_OK, [13, target as u64, 0]));
            assert_eq!(ComObj::ref_count(target), 2);
            assert_eq!(super::super::VariantClear(answer.as_mut_ptr().cast()), S_OK);
            assert_eq!(ComObj::ref_count(target), 1);
        }
        assert_eq!(invoke([13, 0, 0]), (S_OK, [13, 0, 0], u32::MAX));
        probe.mode.store(1, Ordering::Release);
        assert_eq!(invoke(value), (crate::types::E_NOINTERFACE, [0; 3], 0));
        assert_eq!(probe.queries.load(Ordering::Acquire), 4);
        assert_eq!(probe.calls.load(Ordering::Acquire), 4);
        probe.mode.store(2, Ordering::Release);
        assert_eq!(invoke(value).0, 0x8002_0009u32 as i32); // DISP_E_EXCEPTION
        assert_eq!(probe.calls.load(Ordering::Acquire), 5);
        assert_eq!(ComObj::ref_count(target), 1);
        let mut func = null_mut();
        assert_eq!(info_func(info, 0, &mut func), S_OK);
        let first = (*func).params as *const Element;
        assert_eq!((*first).ty.vt, 26);
        let user = (*first).ty.value as *const TypeDesc;
        assert_eq!(((*user).vt, (*user).value), (29, 100));
        info_release_func(info, func);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
        // The same ABI can expose the last argument as an ordinary [out]
        // slot. It then participates in the reversed DISPPARAMS array.
        let mut image = typed_interface_library();
        if let Detail::Function { params, .. } = &mut image.types[0].members[0].detail {
            params[1].flags = 2;
        }
        let lib = ComObj::new(library_vtable(), image);
        let info = info_at(lib, 0, false);
        probe.mode.store(0, Ordering::Release);
        let invoke_out = |slot: u64| {
            let mut args = [[0x400d, slot, 0], value];
            let mut params = [args.as_mut_ptr() as u64, 0, 2];
            let mut error = u32::MAX;
            let hr = info_invoke(
                info,
                object.cast(),
                7,
                1,
                params.as_mut_ptr().cast(),
                null_mut(),
                null_mut(),
                &mut error,
            );
            assert_eq!(args, [[0x400d, slot, 0], value]);
            (hr, error)
        };
        let mut slot = [0xa5u8; 10];
        let output = slot.as_mut_ptr().add(1).cast::<*mut ComObj<u32>>();
        output.write_unaligned(null_mut());
        assert_eq!(invoke_out(output as u64), (S_OK, u32::MAX));
        assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
        assert_eq!(output.read_unaligned(), target);
        assert_eq!(ComObj::release(output.read_unaligned()), 1);
        assert_eq!(invoke_out(0), (E_INVALIDARG, 0));
        assert_eq!(invoke_out(u64::MAX), (E_INVALIDARG, 0));
        assert_eq!(ComObj::ref_count(target), 1);
        assert_eq!(probe.calls.load(Ordering::Acquire), 6);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
        assert_eq!(ComObj::release(object), 0);
        assert_eq!(ComObj::release(target), 0);
    }
}

#[test]
fn msft_invoke_rejects_ambiguous_interface_storage() {
    unsafe {
        for (vt, code) in [(26, 16), (27, 8)] {
            let mut image = typed_interface_library();
            image.descriptors[8] = vt;
            if let Detail::Function { params, .. } = &mut image.types[0].members[0].detail {
                params[0].ty = code;
            }
            let mut desc = image.types[0].members[0].function(&image, false).unwrap();
            let lib = ComObj::new(library_vtable(), image);
            let info = info_at(lib, 0, false);
            assert_eq!(
                invoke::resolve_signature((*info).entry_for_type(), &mut desc),
                Err(E_NOTIMPL)
            );
            assert_eq!(info_release(info), 0);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}

#[test]
fn msft_invoke_projects_dispatch_aliases_and_coclass_default_iid() {
    for kind in [TKIND_DISPATCH, TKIND_INTERFACE, TKIND_COCLASS, TKIND_ALIAS] {
        let mut image = typed_interface_library();
        let mut target = image.types[1].clone();
        target.href = 200;
        target.attr.kind = TKIND_DISPATCH;
        image.types.push(target);
        let ty = &mut image.types[1];
        ty.attr.kind = kind;
        if kind == TKIND_COCLASS {
            ty.attr.guid = INTERFACE;
            ty.implemented = vec![(0, 3), (0, 0), (200, 1)]; // event source, fallback, default
            ty.attr.impl_types = 3;
        } else if kind == TKIND_ALIAS {
            ty.attr.guid = INTERFACE;
            ty.data = 24;
            image.descriptors.extend(words(&[29, 200]));
        } else if kind == TKIND_INTERFACE {
            ty.attr.flags |= 0x1000; // TYPEFLAG_FDISPATCHABLE
        }
        let mut desc = image.types[0].members[0].function(&image, false).unwrap();
        unsafe {
            let lib = ComObj::new(library_vtable(), image);
            let info = info_at(lib, 0, false);
            let iids = invoke::resolve_signature((*info).entry_for_type(), &mut desc).unwrap();
            assert_eq!(iids, [Some(LIBID), None]);
            assert_eq!(desc.storage.parameters[0].ty.vt, 9);
            let output = desc.storage.parameters[1].ty;
            assert_eq!(output.vt, 26);
            assert_eq!((output.value as *const TypeDesc).read_unaligned().vt, 9);
            assert_eq!(info_release(info), 0);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}

#[test]
fn application_object_uses_the_rot_then_normal_activation() {
    use super::super::{RegisterActiveObject, RevokeActiveObject};
    use crate::com::{com_call_release, IID_IMarshal, IID_IStream};
    use crate::misc::ole32::{CoInitialize, CoUninitialize, CreateStreamOnHGlobal};

    // An active stream has IStream but no IMarshal. The free-threaded
    // marshaler supplies a real factory fallback for the second request.
    const CLASS: Guid = guid("0000033a-0000-0000-c000-000000000046");
    unsafe {
        assert!(CoInitialize(null_mut()) >= 0);
        let mut stream = null_mut();
        assert_eq!(CreateStreamOnHGlobal(null_mut(), 1, &mut stream), S_OK);
        let mut cookie = 0;
        assert_eq!(RegisterActiveObject(stream, &CLASS, 0, &mut cookie), S_OK);
        let mut image = parse_msft(&fixture()).unwrap();
        let class = &mut image.types[1];
        class.attr.kind = TKIND_COCLASS;
        class.attr.guid = CLASS;
        class.attr.flags = TYPEFLAG_FAPPOBJECT;
        class.attr.vars = 0;
        class.members.clear();
        let lib = ComObj::new(library_vtable(), image);
        let info = info_at(lib, 1, false);
        let mut out = 1usize as *mut c_void;
        assert_eq!(
            info_create(info, stream, &IID_IStream, &mut out),
            0x8004_0110u32 as i32
        );
        assert!(out.is_null());
        assert_eq!(info_create(info, null_mut(), &IID_IStream, &mut out), S_OK);
        assert_eq!(out, stream);
        com_call_release(out);
        assert_eq!(info_create(info, null_mut(), &IID_IMarshal, &mut out), S_OK);
        assert!(!out.is_null());
        assert_ne!(out, stream);
        com_call_release(out);
        assert_eq!(RevokeActiveObject(cookie, null_mut()), S_OK);
        assert_eq!(com_call_release(stream), 0);
        assert_eq!(info_create(info, null_mut(), &IID_IMarshal, &mut out), S_OK);
        com_call_release(out);
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
        CoUninitialize();
    }
}
