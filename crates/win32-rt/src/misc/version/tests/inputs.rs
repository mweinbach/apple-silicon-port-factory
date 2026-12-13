//! Synthetic resource tables and client buffers only.
use super::*;
use crate::kernel32::memory::{
    VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
    PAGE_READWRITE,
};
use crate::strings::to_wide_z;
use crate::teb::last_error;
use std::ptr::{null, null_mut};

fn pe(plus: bool, neutral: &[u8], english: &[u8]) -> Vec<u8> {
    fn w(data: &mut [u8], at: usize, value: u16) {
        data[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn d(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut bytes = vec![0; 0xc00];
    let data = &mut bytes;
    let opt = 0x98;
    let size = if plus { 0xf0 } else { 0xe0 };
    let count = if plus { 108 } else { 92 };
    w(data, 0, 0x5a4d);
    d(data, 0x3c, 0x80);
    d(data, 0x80, 0x4550);
    w(data, 0x84, if plus { 0x8664 } else { 0x14c });
    w(data, 0x86, 2);
    w(data, 0x94, size);
    w(data, opt, if plus { 0x20b } else { 0x10b });
    d(data, opt + 56, 0x3000);
    d(data, opt + count, 16);
    d(data, opt + count + 20, 0x1000);
    d(data, opt + count + 24, 112);
    let section = opt + usize::from(size);
    for (at, rva, raw, length) in [
        (section, 0x1000, 0x200, 0x200),
        (section + 40, 0x2000, 0x400, 0x800),
    ] {
        d(data, at + 8, length);
        d(data, at + 12, rva);
        d(data, at + 16, length);
        d(data, at + 20, raw);
    }
    let root = 0x200;
    for (dir, key, child) in [(0, 16, 24), (24, 1, 48)] {
        w(data, root + dir + 14, 1);
        d(data, root + dir + 16, key);
        d(data, root + dir + 20, child | 0x8000_0000);
    }
    w(data, root + 48 + 14, 2);
    for (index, id, block) in [(0usize, 0, neutral), (1, 0x409, english)] {
        assert!(block.len() <= 0x400);
        let entry = 80 + 16 * index;
        d(data, root + 64 + index * 8, id);
        d(data, root + 68 + index * 8, entry as u32);
        d(data, root + entry, 0x2000 + (index as u32) * 0x400);
        d(data, root + entry + 4, block.len() as u32);
        let pos = 0x400 + index * 0x400;
        data[pos..pos + block.len()].copy_from_slice(block);
    }
    bytes
}

#[test]
fn version_language_selection_stays_inside_section_and_handle_bounds() {
    use std::os::fd::AsFd;
    let dir = std::env::temp_dir().join(format!("port-version-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mount = crate::path::tests::scoped_mount_for_test(r"Q:\ver-tests", &dir);
    let name = r"Q:\ver-tests\version.dat";
    let w = to_wide_z(name);
    let a = format!("{name}\0");
    let file = dir.join("version.dat");
    let raw = build_sample_vs_versioninfo();
    let fixed = query_ver_node(&raw, r"\").unwrap().0;
    let mut alt = raw.clone();
    alt[fixed + 8..fixed + 12].copy_from_slice(&0x9876_5432u32.to_le_bytes());
    let total = 2 * raw.len() + 4;
    for plus in [false, true] {
        std::fs::write(&file, pe(plus, &raw, &alt)).unwrap();
        let mut packed = [0xadu8; 6];
        let mut bytes = vec![0xcdu8; total + 2];
        unsafe {
            let handle = packed.as_mut_ptr().add(1).cast::<u32>();
            let data = bytes.as_mut_ptr().add(1);
            assert_eq!(GetFileVersionInfoSizeW(w.as_ptr(), handle), total as u32);
            assert_eq!(handle.read_unaligned(), 0);
            assert_eq!((packed[0], packed[5]), (0xad, 0xad));
            assert_eq!(
                GetFileVersionInfoSizeA(a.as_ptr(), null_mut()),
                total as u32
            );
            assert_eq!(
                GetFileVersionInfoSizeExA(2, a.as_ptr(), null_mut()),
                total as u32
            );
            assert_eq!(
                GetFileVersionInfoSizeExW(1, w.as_ptr(), null_mut()),
                total as u32
            );
            assert_eq!(load_version_blob(name).unwrap(), raw);
            assert_eq!(GetFileVersionInfoW(w.as_ptr(), 0, u32::MAX, data), TRUE);
            assert_eq!(&bytes[1..1 + raw.len()], raw);
            assert_eq!(&bytes[1 + raw.len()..5 + raw.len()], b"FE2X");
            assert_eq!(
                GetFileVersionInfoExA(2, a.as_ptr(), 0, total as u32, data),
                TRUE
            );
            assert_eq!(&bytes[1..1 + alt.len()], alt);
            assert_eq!(
                GetFileVersionInfoExW(1, w.as_ptr(), 0, total as u32, data),
                TRUE
            );
            assert_eq!(&bytes[1..1 + raw.len()], raw);
            assert_eq!((bytes[0], bytes[total + 1]), (0xcd, 0xcd));
            bytes.fill(0xcd);
            assert_eq!(GetFileVersionInfoA(a.as_ptr(), 0, 7, data), TRUE);
            assert_eq!(&bytes[1..8], &raw[..7]);
            assert!(bytes[8..].iter().all(|v| *v == 0xcd));
            let opened = std::fs::File::open(&file).unwrap();
            let name = to_wide_z("version.dat");
            let directory = to_wide_z(r"Q:\ver-tests");
            let in_use = || {
                VerFindFileW(
                    0,
                    name.as_ptr(),
                    null(),
                    directory.as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(in_use(), 0);
            let lease =
                crate::kernel32::file::reserve_file_share(opened.as_fd(), 0x8000_0000, 0).unwrap();
            assert_eq!(in_use(), VFF_FILEINUSE);
            assert_eq!(
                VerFindFileA(
                    0,
                    b"version.dat\0".as_ptr(),
                    null(),
                    b"Q:\\ver-tests\0".as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                VFF_FILEINUSE,
            );
            assert_eq!(GetFileVersionInfoSizeW(w.as_ptr(), null_mut()), 0);
            assert_eq!(last_error(), err::ERROR_SHARING_VIOLATION);
            drop(lease);
            assert_eq!(in_use(), 0);
        }
    }
    for (offset, value) in [
        (0x3c, u32::MAX),
        (0x98 + 112 + 20, 88),
        (0x200 + 20, 0x8000_0080),
        (0x200 + 80, 0x27ff),
        (0x98 + 0xf0 + 40 + 20, 0xffff_fff0),
    ] {
        let mut data = pe(true, &raw, &alt);
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        std::fs::write(&file, data).unwrap();
        assert!(load_version_blob(name).is_none());
    }
    std::fs::remove_file(file).unwrap();
    drop(mount);
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn version_paths_and_language_names_snapshot_both_outputs_on_mixed_pages() {
    unsafe {
        let page =
            VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast::<u8>();
        assert!(!page.is_null());
        std::ptr::write_bytes(page, 0xa5, 0x4000);
        let current = page.add(1).cast::<u16>();
        let cl = page.add(7).cast::<u32>();
        let dest = page.add(13).cast::<u16>();
        let dl = page.add(33).cast::<u32>();
        let language_a = page.add(41);
        let language_w = page.add(53).cast::<u16>();
        let name = page.add(73).cast::<u16>();
        let directory = to_wide_z(r"Q:\text");
        for (i, v) in directory.iter().enumerate() {
            name.add(i).write_unaligned(*v);
        }
        cl.write_unaligned(1);
        dl.write_unaligned(u32::MAX);
        let guard = page.add(4096);
        let mut old = 0;
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );
        assert_eq!(VerLanguageNameW(0x409, language_w, i32::MAX as u32), 8);
        assert_eq!(VerLanguageNameA(0x409, language_a, 8), 8);
        assert_eq!(VerLanguageNameW(0x409, guard.sub(13).cast(), 8), 0);
        assert_eq!(last_error(), err::ERROR_NOACCESS);
        assert_eq!(VerLanguageNameA(0x409, guard.sub(7), 8), 0);
        assert_eq!(last_error(), err::ERROR_NOACCESS);

        // The directory is valid. Both attempts must fail before even
        // the valid destination is written or its count is changed.
        assert_eq!(
            VerFindFileW(0, null(), null(), name, guard.sub(1).cast(), cl, dest, dl),
            VFF_BUFFTOOSMALL,
        );
        assert_eq!(last_error(), err::ERROR_NOACCESS);
        assert_eq!(
            VerFindFileA(
                0,
                null(),
                null(),
                guard.sub(1),
                null_mut(),
                null_mut(),
                dest.cast(),
                dl
            ),
            VFF_BUFFTOOSMALL,
        );
        assert_eq!(last_error(), err::ERROR_NOACCESS);
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
            TRUE
        );
        assert_eq!(dl.read_unaligned(), u32::MAX);
        assert_eq!(dest.read_unaligned(), 0xa5a5);
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );
        assert_eq!(
            VerFindFileW(0, null(), null(), name, current, cl, dest, dl),
            0
        );
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
            TRUE
        );
        assert_eq!(dl.read_unaligned(), directory.len() as u32);
        assert_eq!(cl.read_unaligned(), 1);
        assert_eq!(current.read_unaligned(), 0);
        assert_eq!(crate::strings::from_wide(dest), r"Q:\text");
        assert_eq!(crate::strings::from_wide(language_w), "English");
        assert_eq!(crate::strings::from_ansi(language_a), "English");
        for offset in [
            0, 3, 6, 11, 12, 29, 32, 37, 40, 49, 52, 69, 72, 89, 4083, 4095, 4096,
        ] {
            assert_eq!(page.add(offset).read(), 0xa5);
        }
        assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
    }
}

#[test]
fn version_queries_reject_truncated_nested_values_and_damaged_headers() {
    let block = build_sample_vs_versioninfo();
    let key: Vec<_> = "FileVersion\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let pos = block
        .windows(key.len())
        .position(|bytes| bytes == key)
        .unwrap();
    let query = to_wide_z(r"\StringFileInfo\040904b0\FileVersion");
    for (at, value) in [
        (pos - 6, 0xffffu16),
        (pos - 4, 0x7fff),
        (pos - 2, 2),
        (pos - 6, 8),
    ] {
        let mut damaged = block.clone();
        damaged[at..at + 2].copy_from_slice(&value.to_le_bytes());
        let mut len = u32::MAX;
        let sentinel = usize::MAX as *mut u8;
        let mut out = sentinel;
        unsafe {
            assert_eq!(
                VerQueryValueW(damaged.as_ptr(), query.as_ptr(), &mut out, &mut len),
                FALSE
            );
        }
        assert_eq!(last_error(), ERROR_RESOURCE_TYPE_NOT_FOUND);
        assert_eq!((out, len), (sentinel, 0));
    }
    let mut out = null_mut();
    let mut length = 0;
    unsafe {
        assert_eq!(
            VerQueryValueW(block.as_ptr(), null(), &mut out, &mut length),
            TRUE
        );
        assert_eq!(length, 52);
        assert_eq!(
            VerQueryValueW(usize::MAX as *const u8, null(), &mut out, &mut length),
            FALSE
        );
        assert_eq!(last_error(), err::ERROR_NOACCESS);
        assert_eq!(length, 0);
    }
}

#[test]
fn version_utf8_pool_and_outputs_respect_protected_guest_siblings() {
    let text = "研究 🎻\0";
    let encoded: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut nodes = Vec::new();
    push_node(
        &mut nodes,
        "Description",
        (encoded.len() / 2) as u16,
        1,
        &encoded,
        &[],
    );
    push_node(&mut nodes, "Empty", 0, 1, &[], &[]);
    let mut raw = Vec::new();
    push_node(&mut raw, "VS_VERSION_INFO", 0, 0, &[], &nodes);
    let n = raw.len();
    raw.resize(2 * n + 4, 0);
    populate_ansi_pool(&mut raw, n);
    unsafe {
        let page =
            VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast::<u8>();
        assert!(!page.is_null());
        std::ptr::write_bytes(page, 0xa5, 0x4000);
        let block = page.add(65);
        let ansi = page.add(1).cast::<*mut u8>();
        let wide = page.add(13).cast::<*mut u8>();
        let empty = page.add(25).cast::<*mut u8>();
        let na = page.add(37).cast::<u32>();
        let nw = page.add(45).cast::<u32>();
        let ne = page.add(53).cast::<u32>();
        std::ptr::copy_nonoverlapping(raw.as_ptr(), block, raw.len());
        let guard = page.add(4096);
        let mut old = 0;
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );
        assert_eq!(
            VerQueryValueA(block, b"Description\0".as_ptr(), ansi, na),
            TRUE
        );
        assert_eq!(
            VerQueryValueW(block, to_wide_z("Description").as_ptr(), wide, nw),
            TRUE
        );
        assert_eq!(
            VerQueryValueW(block, to_wide_z("Empty").as_ptr(), empty, ne),
            TRUE
        );
        assert_eq!(
            VerQueryValueA(block, b"Description\0".as_ptr(), guard.sub(4).cast(), na),
            FALSE
        );
        assert_eq!(last_error(), err::ERROR_NOACCESS);
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
            TRUE
        );
        assert_eq!(old, PAGE_NOACCESS);
        assert_eq!(na.read_unaligned() as usize, text.len());
        assert_eq!(nw.read_unaligned() as usize, encoded.len() / 2);
        assert_eq!(ne.read_unaligned(), 0);
        assert_eq!(empty.read_unaligned().cast::<u16>().read_unaligned(), 0);
        assert_eq!(
            std::slice::from_raw_parts(ansi.read_unaligned(), text.len()),
            text.as_bytes()
        );
        assert_eq!(
            std::slice::from_raw_parts(wide.read_unaligned(), encoded.len()),
            encoded
        );
        for offset in [
            0, 9, 12, 21, 24, 33, 36, 41, 44, 49, 52, 57, 64, 4092, 4095, 4096,
        ] {
            assert_eq!(page.add(offset).read(), 0xa5);
        }
        assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
    }
}
