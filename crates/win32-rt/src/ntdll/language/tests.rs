use super::*;
use crate::kernel32::{memory, string};
use crate::ntdll::{self as nt, custom_cp};
use std::ptr::{null, null_mut};

struct RestoreLocale(u32, u32, u16);
impl RestoreLocale {
    fn save() -> Self {
        Self(
            default_locale(true),
            default_locale(false),
            default_ui_language(),
        )
    }
}
impl Drop for RestoreLocale {
    fn drop(&mut self) {
        USER_LCID.store(self.0, Ordering::Release);
        SYSTEM_LCID.store(self.1, Ordering::Release);
        USER_UI.store(self.2, Ordering::Release);
    }
}

struct Mapping(*mut c_void, usize);
impl Mapping {
    unsafe fn get(kind: u32, id: u32) -> Self {
        let mut raw = [0xa5u8; 18];
        let addr = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
        let len = raw.as_mut_ptr().add(9).cast::<usize>();
        let result = NtGetNlsSectionPtr(kind, id, null_mut(), addr, len);
        assert_eq!(result, 0, "NLS section {kind} id {id}, status {result:#x}");
        assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
        let view = Self(addr.read_unaligned(), len.read_unaligned());
        assert!(!view.0.is_null() && view.1 != 0 && view.1 % 4096 == 0);
        assert!(memory::inaccessible(view.0 as usize, view.1, false).is_none());
        assert!(memory::inaccessible(view.0 as usize, 1, true).is_some());
        view
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            nt::NtUnmapViewOfSection(crate::handles::CURRENT_PROCESS, self.0);
        }
    }
}

#[test]
fn guest_default_slots_are_independent_and_restore() {
    let _restore = RestoreLocale::save();
    unsafe {
        let thread = string::GetThreadLocale();
        let mut raw = [0x5au8; 6];
        let out = raw.as_mut_ptr().add(1);
        assert_eq!(NtSetDefaultLocale(9, 0x00010407), 0);
        assert_eq!(NtSetDefaultLocale(0, 0x0411), 0);
        assert_eq!(NtSetDefaultUILanguage(0x040c), 0);
        assert_eq!(nt::NtQueryDefaultLocale(1, out.cast()), 0);
        assert_eq!(out.cast::<u32>().read_unaligned(), 0x00010407);
        assert_eq!(string::GetUserDefaultLangID(), 0x407);
        assert_eq!(nt::NtQueryDefaultLocale(0, out.cast()), 0);
        assert_eq!(out.cast::<u32>().read_unaligned(), 0x0411);
        assert_eq!(nt::NtQueryDefaultUILanguage(out.cast()), 0);
        assert_eq!(out.cast::<u16>().read_unaligned(), 0x040c);
        assert_eq!(nt::NtQueryInstallUILanguage(out.cast()), 0);
        assert_eq!(out.cast::<u16>().read_unaligned(), 0x0411);
        assert_eq!(string::GetThreadLocale(), thread);
        assert_eq!((raw[0], raw[5]), (0x5a, 0x5a));
    }
}

#[test]
fn bad_nls_arguments_do_not_publish_a_view() {
    let _error = PreserveLastError(crate::teb::last_error());
    unsafe {
        let sentinel = 0x123usize as *mut c_void;
        let mut out = sentinel;
        let mut size = 456usize;
        crate::teb::set_last_error(0xabcdef);
        for (kind, id, status) in [
            (0, 0, 0xc00000efu32 as i32),
            (9, 2, 0xc00000efu32 as i32),
            (10, 1, nt::STATUS_UNSUCCESSFUL),
            (11, 0xffff_ffff, nt::STATUS_OBJECT_NAME_NOT_FOUND),
            (12, 3, nt::STATUS_OBJECT_NAME_NOT_FOUND),
        ] {
            assert_eq!(
                NtGetNlsSectionPtr(kind, id, null_mut(), &mut out, &mut size),
                status
            );
            assert_eq!((out, size), (sentinel, 456));
            assert_eq!(crate::teb::last_error(), 0xabcdef);
        }
        assert_eq!(
            NtGetNlsSectionPtr(11, 1252, null_mut(), &mut out, null_mut()),
            nt::STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            NtInitializeNlsFiles(&mut out, null_mut(), null_mut()),
            nt::STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            RtlGetLocaleFileMappingAddress(&mut out, 1usize as *mut u32, null_mut()),
            nt::STATUS_ACCESS_VIOLATION
        );
        assert_eq!(out, sentinel);
        RtlResetRtlTranslations(null());
        assert_eq!(crate::teb::last_error(), 0xabcdef);
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn u32_at(bytes: &[u8], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

#[test]
fn locale_projection_has_sorted_indices_strings_and_maps() {
    unsafe {
        let data = locale::data().expect("build guest locale file");
        let ctypes = &data[u32_at(data, 0)..u32_at(data, 16)];
        let trie = &ctypes[2 + u16_at(ctypes, 2) as usize..];
        let page = u16_at(trie, 0) as usize;
        let row = u16_at(trie, page + 8) as usize;
        assert_eq!(
            u16_at(ctypes, 4 + trie[row + 1] as usize * 6),
            string::ctype1(0x41)
        );
        let header = &data[u32_at(data, 16)..u32_at(data, 20)];
        assert_eq!(&header[12..16], b"NSDS");
        let count = u16_at(header, 0x1e) as usize;
        assert!(count > 1);
        let size = u16_at(header, 0x22) as usize;
        assert_eq!(size, 0x148);
        let first = u32_at(header, 0x2c);
        let keys: Vec<_> = (0..count).map(|i| u32_at(header, first + 8 * i)).collect();
        assert!(keys.windows(2).all(|ids| ids[0] < ids[1]));
        let us = first + 8 * keys.binary_search(&0x0409).unwrap();
        let row = u32_at(header, 0x24) + size * u16_at(header, us + 4) as usize;
        let pool = &header[u32_at(header, 0x40)..];
        let text = |index: usize| {
            let n = u16_at(pool, index * 2) as usize;
            let units: Vec<_> = (1..=n).map(|i| u16_at(pool, (index + i) * 2)).collect();
            String::from_utf16_lossy(&units)
        };
        assert_eq!(text(u16_at(header, us + 6).into()), "en-US");
        assert_eq!(text(u32_at(header, row)), "en-US");
        assert_eq!(u16_at(header, row + 0x6e), 1252);
        assert_eq!(text(u32_at(header, row + 0x30)), ".");
        assert_eq!(u32_at(header, row + 0x134), 244);
        let months = u32_at(header, row + 0xc4) * 2;
        assert_eq!(u16_at(pool, months), 13);
        assert_eq!(text(u32_at(pool, months + 2)), "January");
        // Wine's find_lcname_entry binary-searches lcnames_index using
        // compare_locale_names (ASCII case-folded with '_' normalized to '-').
        let lcnames_off = u32_at(header, 0x30);
        let lcnames_count = u16_at(header, 0x28) as usize;
        assert_eq!(lcnames_count, count);
        let fold_name = |s: &str| s.to_ascii_uppercase().replace('_', "-");
        let sorted_names: Vec<_> = (0..lcnames_count)
            .map(|i| {
                let entry = lcnames_off + 8 * i;
                (
                    fold_name(&text(u16_at(header, entry).into())),
                    u16_at(header, entry + 2),
                    u32_at(header, entry + 4),
                )
            })
            .collect();
        assert!(sorted_names.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let us_by_name = sorted_names
            .binary_search_by(|(name, _, _)| name.as_str().cmp("EN-US"))
            .unwrap();
        assert_eq!(sorted_names[us_by_name].1, u16_at(header, us + 4));
        assert_eq!(sorted_names[us_by_name].2, 0x0409);
        let cal_off = u32_at(header, 0x3c);
        assert_eq!(u16_at(header, cal_off), 1);
        assert_eq!(text(u32_at(header, cal_off + 0x28)), "Gregorian Calendar");
        let mut maps = &data[u32_at(data, 20)..u32_at(data, 24)];
        let map_checks: [&[(usize, u16)]; 8] = [
            &[(0x0665, 0x35)],
            &[(0x61, 0x61), (0xf900, 0x8c48), (0xfa0e, 0xfa0e)],
            &[(0x30a2, 0x3042)],
            &[(0x3042, 0x30a2)],
            &[(0xff21, 0x41)],
            &[(0x41, 0xff21)],
            &[(0x61, 0x61), (0x56fd, 0x570b)],
            &[(0x61, 0x61), (0x570b, 0x56fd)],
        ];
        for checks in map_checks {
            let length = u16_at(maps, 0) as usize;
            let value = |pos: usize| u16_at(maps, 2 + pos * 2) as usize;
            for &(ch, expected) in checks {
                let middle = value(ch >> 8);
                let leaf = value(middle + ((ch >> 4) & 15));
                assert_eq!(
                    (ch as u16).wrapping_add(value(leaf + (ch & 15)) as u16),
                    expected,
                    "charmap entry for U+{ch:04X}"
                );
            }
            maps = &maps[length * 2..];
        }
        assert!(maps.is_empty());
        let geo = &data[u32_at(data, 24)..u32_at(data, 28)];
        assert_eq!(&geo[..8], b"g\0e\0o\0\0\0");
        assert_eq!(u32_at(geo, 8), geo.len());
        let found = (0..u32_at(geo, 16))
            .map(|i| 28 + 104 * i)
            .find(|&at| u32_at(geo, at) == 244)
            .unwrap();
        assert_eq!(&geo[found + 60..found + 64], b"U\0S\0");
    }
}

#[test]
fn rtl_caches_locale_view_and_initial_lcid_while_nt_maps_afresh() {
    let _restore = RestoreLocale::save();
    unsafe {
        let mut id = 0;
        let mut stamp = 0x1122334455667788;
        let mut cached = null_mut();
        let mut second = null_mut();
        let mut fresh = null_mut();
        assert_eq!(
            RtlGetLocaleFileMappingAddress(&mut cached, &mut id, &mut stamp),
            0
        );
        assert_eq!(stamp, 0x1122334455667788);
        let original = id;
        let changed = if original == 0x0407 { 0x0409 } else { 0x0407 };
        assert_eq!(NtSetDefaultLocale(0, changed), 0);
        assert_eq!(
            RtlGetLocaleFileMappingAddress(&mut second, &mut id, null_mut()),
            0
        );
        assert_eq!((second, id), (cached, original));
        assert_eq!(NtInitializeNlsFiles(&mut fresh, &mut id, &mut stamp), 0);
        let _view = Mapping(fresh, 0);
        assert_ne!(fresh, cached);
        assert_eq!((id, stamp), (changed, 0x1122334455667788));
        let fresh_header = fresh.cast::<[u8; 32]>().read_unaligned();
        assert_eq!(fresh_header, cached.cast::<[u8; 32]>().read_unaligned());
        assert!(u32_at(&fresh_header, 16) > 32);
    }
}

#[test]
fn reset_snapshots_code_pages_preserves_explicit_utf8_and_rejects_bad_tables() {
    let _saved = translations::saved_tables();
    let _error = PreserveLastError(crate::teb::last_error());
    unsafe {
        crate::teb::set_last_error(4242);
        let ansi = Mapping::get(11, 1252);
        let oem = Mapping::get(11, 932);
        let case = Mapping::get(10, 0);
        let mut raw = [0xccu8; 146];
        let table = raw.as_mut_ptr().add(1).cast::<NlsTableInfo>();
        nt::RtlInitNlsTables(ansi.0.cast(), oem.0.cast(), case.0.cast(), table);
        assert_eq!((raw[0], raw[145]), (0xcc, 0xcc));
        RtlResetRtlTranslations(table);
        assert_eq!(crate::teb::last_error(), 4242);
        assert_eq!(custom_cp::NLS_ANSI.load(Ordering::Acquire), 1252);
        assert_eq!(custom_cp::NLS_ANSI_DBCS.load(Ordering::Acquire), 0);
        assert_eq!(custom_cp::NLS_OEM_DBCS.load(Ordering::Acquire), 1);
        let mut bad = table.read_unaligned();
        bad.ansi = bad.oem;
        bad.upper = 1usize as *const u16;
        RtlResetRtlTranslations(&bad);
        assert_eq!(custom_cp::NLS_ANSI.load(Ordering::Acquire), 1252);
        drop((ansi, oem, case));
        let mut chars = [0xccu8; 8];
        let out = chars.as_mut_ptr().add(1).cast::<u16>();
        let mut written = 0;
        let bytes = [0x80u8, 0xe9];
        assert_eq!(
            nt::RtlMultiByteToUnicodeN(out, 5, &mut written, bytes.as_ptr(), 2),
            0
        );
        assert_eq!(written, 4);
        assert_eq!(chars, [0xcc, 0xac, 0x20, 0xe9, 0x00, 0xcc, 0xcc, 0xcc]);
        let mut cursor = bytes.as_ptr();
        assert_eq!(nt::RtlAnsiCharToUnicodeChar(&mut cursor), 0x20ac);
        assert_eq!(cursor, bytes.as_ptr().add(1));
        let utf8 = "€".as_bytes();
        assert_eq!(
            nt::RtlUTF8ToUnicodeN(out, 2, &mut written, utf8.as_ptr(), 3),
            0
        );
        assert_eq!(out.read_unaligned(), 0x20ac);
        let hiragana = [0x82u8, 0xa0];
        assert_eq!(
            nt::RtlOemToUnicodeN(out, 2, &mut written, hiragana.as_ptr(), 2),
            0
        );
        assert_eq!((out.read_unaligned(), written), (0x3042, 2));
        let mut encoded = [0xcdu8; 3];
        assert_eq!(
            nt::RtlUnicodeToOemN(encoded.as_mut_ptr(), 1, &mut written, out, 2),
            0
        );
        assert_eq!((written, encoded), (0, [0xcd; 3]));
        assert_eq!(
            nt::RtlUnicodeToOemN(encoded.as_mut_ptr(), 2, &mut written, out, 2),
            0
        );
        assert_eq!((written, encoded), (2, [0x82, 0xa0, 0xcd]));
        let mut source = nt::UNICODE_STRING {
            len: 2,
            max: 2,
            buf: out,
        };
        let mut target = nt::ANSI_STRING {
            len: 0,
            max: 3,
            buf: encoded.as_mut_ptr(),
        };
        assert_eq!(nt::RtlUnicodeStringToOemSize(&source), 3);
        assert_eq!(
            nt::RtlUnicodeStringToCountedOemString(&mut target, &source, 0),
            0
        );
        assert_eq!((target.len, encoded), (2, [0x82, 0xa0, 0xcd]));
        let mut unmapped = 0xd800;
        source.buf = &mut unmapped;
        assert_eq!(
            nt::RtlUnicodeStringToCountedOemString(&mut target, &source, 0),
            0xc000_0162u32 as i32
        );
        assert_eq!((target.len, encoded), (2, [0x82, 0xa0, 0xcd]));
        assert_eq!(nt::RtlUpcaseUnicodeChar(0x00e9), 0x00c9);
        assert_eq!(nt::RtlDowncaseUnicodeChar(0x00c9), 0x00e9);
    }
}

#[test]
fn language_exports_have_the_expected_win64_types() {
    macro_rules! check {
        ($name:ident, ($($param:ty),*) -> $ret:ty) => {{
            let _:unsafe extern "win64" fn($($param),*) -> $ret=$name;
            let name=stringify!($name);
            let entry=nt::EXPORTS.iter().find(|e|e.name==name).unwrap();
            assert!(!entry.ptr.0.is_null());
            assert_eq!(crate::lookup("ntdll.dll",name),Some(entry.ptr.0));
        }}
    }
    check!(NtGetNlsSectionPtr,(u32,u32,*mut c_void,*mut *mut c_void,*mut usize) -> NTSTATUS);
    check!(NtInitializeNlsFiles,(*mut *mut c_void,*mut u32,*mut i64) -> NTSTATUS);
    check!(NtSetDefaultLocale,(u8,u32) -> NTSTATUS);
    check!(NtSetDefaultUILanguage,(u16) -> NTSTATUS);
    check!(RtlGetLocaleFileMappingAddress,(*mut *mut c_void,*mut u32,*mut i64) -> NTSTATUS);
    check!(RtlResetRtlTranslations,(*const NlsTableInfo) -> ());
}
