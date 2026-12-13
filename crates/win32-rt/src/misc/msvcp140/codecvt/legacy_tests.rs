// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,locale.c} and
// dlls/msvcp60/tests/string.c, copyright 2010 Piotr Caban for CodeWeavers.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use super::*;

#[test]
fn legacy_conversion_vectors_and_four_byte_dbcs_state() {
    type GetPair = unsafe extern "win64" fn() -> u64;
    type Member<T> = unsafe extern "win64" fn(*const u8, *mut T) -> *mut T;
    type GetVector = unsafe extern "win64" fn(*mut Cvtvec) -> *mut Cvtvec;
    type Decode =
        unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut u32, *const c_void) -> i32;
    type Encode = unsafe extern "win64" fn(*mut u8, u16, *mut u32, *const c_void) -> i32;
    unsafe {
        let saved_errno = errno::get();
        for ver in [60, 80, 90, 100, 110, 120] {
            let name = format!("msvcp{ver}.dll");
            let dll = name.as_str();
            let always: Always = load(dll, "?always_noconv@codecvt_base@std@@QEBA_NXZ");
            let decode: Decode = load(dll, "_Mbrtowc");
            let encode: Encode = load(dll, "_Wcrtomb");
            let mut table = [Ptr(do_false as *const ()); 4];
            table[if ver < 110 { 1 } else { 3 }] = Ptr(do_true as *const ());
            let mut memory = [u64::MAX; 12];
            let vptr = odd::<*const Ptr>(&mut memory[..2]);
            vptr.write_unaligned(table.as_ptr());
            assert_eq!(always(vptr.cast()), 1);

            let raw = odd::<Cvtvec>(&mut memory[2..8]);
            let state = odd::<u32>(&mut memory[8..10]);
            let wc = odd::<u16>(&mut memory[10..12]);
            let cvt = raw.cast::<c_void>();
            if ver < 110 {
                let get: GetPair = load(dll, "_Getcvt");
                let member: Member<u64> = load(dll, "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ");
                let pair = raw.cast::<u64>();
                assert_eq!(member(null(), pair), pair);
                assert_eq!(pair.read_unaligned(), get());
                assert_eq!(pair.add(1).read_unaligned(), u64::MAX);
                assert_eq!((get() >> 32) as u32, crt::mb_cp());
                raw.cast::<u64>().write_unaligned(0x0411 | (932 << 32));
            } else {
                let get: GetVector = load(dll, "_Getcvt");
                let member: Member<Cvtvec> = load(dll, "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ");
                assert_eq!(member(null(), raw), raw);
                let member_value = raw.cast::<[u8; 44]>().read_unaligned();
                assert_eq!(get(raw), raw);
                assert_eq!(member_value, raw.cast::<[u8; 44]>().read_unaligned());
                assert_eq!(raw.cast::<u8>().add(44).read(), 0xff);
                let snapshot = raw.read_unaligned();
                assert_eq!(snapshot.page, crt::mb_cp());
                assert_eq!(snapshot.is_clocale, i32::from(crt::c_locale_active()));
                assert_eq!(snapshot.mb_cur_max, crt::___mb_cur_max_func() as u32);
                for b in 0..256usize {
                    let expected = snapshot.mb_cur_max > 1 && crt::_ismbblead(b as u32) != 0;
                    assert_eq!(snapshot.is_lead_byte[b / 8] & (1 << (b % 8)) != 0, expected);
                }
                ptr::addr_of_mut!((*raw).page).write_unaligned(932);
            }
            state.write_unaligned(0);
            let src = [0x82, 0xa0, 0x81, 0x20];
            let mut bytes = [0xcc; 5];
            assert_eq!(decode(wc, src.as_ptr(), 1, state, cvt), -2);
            assert_eq!(state.read_unaligned(), 0x82);
            assert_eq!(wc.read_unaligned(), 0xffff);
            assert_eq!(decode(wc, src.as_ptr().add(1), 1, state, cvt), 2);
            assert_eq!(wc.read_unaligned(), 0x3042);
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(encode(bytes.as_mut_ptr(), 0x3042, state, cvt), 2);
            assert_eq!(bytes, [0x82, 0xa0, 0xcc, 0xcc, 0xcc]);
            if matches!(ver, 80 | 90) {
                let locked: Encode = load(dll, "__Wcrtomb_lk");
                let mut output = [0xcc; 5];
                state.write_unaligned(0x33445566);
                assert_eq!(locked(output.as_mut_ptr(), 0x3042, state, cvt), 2);
                assert_eq!(output, bytes);
                assert_eq!(state.read_unaligned(), 0x33445566);
                assert_eq!(state.add(1).read_unaligned(), u32::MAX);
                let page = raw.cast::<u32>().add(1);
                page.write_unaligned(0);
                output.fill(0xcc);
                assert_eq!(locked(output.as_mut_ptr(), 0xe9, state, cvt), 1);
                assert_eq!(output, [0xe9, 0xcc, 0xcc, 0xcc, 0xcc]);
                assert_eq!(locked(output.as_mut_ptr(), 0x3042, state, cvt), -1);
                assert_eq!(errno::get(), errno::EILSEQ);
                assert_eq!(output, [0xe9, 0xcc, 0xcc, 0xcc, 0xcc]);
                assert_eq!(state.read_unaligned(), 0x33445566);
                assert_eq!(state.add(1).read_unaligned(), u32::MAX);
                state.write_unaligned(0);
                page.write_unaligned(932);
            }
            assert_eq!(decode(wc, src.as_ptr().add(2), 1, state, cvt), -2);
            assert_eq!(decode(wc, src.as_ptr().add(3), 1, state, cvt), -1);
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(errno::get(), errno::EILSEQ);
            assert_eq!(wc.read_unaligned(), 0x3042);
            raw.cast::<u64>().write_unaligned(0);
            state.write_unaligned(0xbeef);
            assert_eq!(decode(wc, src.as_ptr(), 0, state, cvt), 0);
            assert_eq!(state.read_unaligned(), 0xbeef);
            assert_eq!(decode(wc, src.as_ptr(), 1, state, cvt), 1);
            assert_eq!(wc.read_unaligned(), 0x82);
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(encode(bytes.as_mut_ptr(), 0x100, state, cvt), -1);
            assert_eq!(errno::get(), errno::EILSEQ);
            assert_eq!(state.add(1).read_unaligned(), u32::MAX);
        }
        errno::set(saved_errno);
    }
}

#[test]
fn c99_implicit_dbcs_states_are_separate_per_function_and_dll() {
    type Len = unsafe extern "win64" fn(*const u8, usize, *mut u32) -> usize;
    type Decode = unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut u32) -> usize;
    unsafe {
        let saved = errno::get();
        let prior = crt::mb_cp();
        let functions = ["msvcp60.dll", "msvcp70.dll", "msvcp71.dll"]
            .map(|dll| (load::<Len>(dll, "mbrlen"), load::<Decode>(dll, "mbrtowc")));
        let result = locale::with_locinfo(c"Japanese_Japan.932".as_ptr(), |_| {
            let input = [0x82, 0xa0];
            let mut storage = [u64::MAX; 1];
            let wide = odd::<u16>(&mut storage);
            let leading = functions.map(|(len, decode)| {
                len(null(), 0, null_mut());
                decode(null_mut(), null(), 0, null_mut());
                (
                    len(input.as_ptr(), 1, null_mut()),
                    decode(wide, input.as_ptr(), 1, null_mut()),
                )
            });
            let trailing = functions.map(|(len, decode)| {
                let trail = input.as_ptr().add(1);
                let bytes = len(trail, 1, null_mut());
                let units = decode(wide, trail, 1, null_mut());
                (bytes, units, wide.read_unaligned())
            });
            (leading, trailing)
        });
        errno::set(saved);
        assert_eq!(crt::mb_cp(), prior);
        let partial = usize::MAX - 1;
        assert_eq!(result, Some(([(partial, partial); 3], [(2, 2, 0x3042); 3])));
    }
}

#[test]
fn early_c99_restartable_string_conversions_preserve_cursors_and_terminators() {
    type BToW = unsafe extern "win64" fn(i32) -> u16;
    type WToB = unsafe extern "win64" fn(u16) -> i32;
    type Len = unsafe extern "win64" fn(*const u8, usize, *mut u32) -> usize;
    type Decode = unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut u32) -> usize;
    type Encode = unsafe extern "win64" fn(*mut u8, u16, *mut u32) -> usize;
    type Read<T, U> = unsafe extern "win64" fn(*mut T, *mut *const U, usize, *mut u32) -> usize;
    unsafe {
        for dll in ["msvcp60.dll", "msvcp70.dll", "msvcp71.dll"] {
            let btowc: BToW = load(dll, "btowc");
            let wctob: WToB = load(dll, "wctob");
            let mbrlen: Len = load(dll, "mbrlen");
            let mbrtowc: Decode = load(dll, "mbrtowc");
            let wcrtomb: Encode = load(dll, "wcrtomb");
            let mbsrtowcs: Read<u16, u8> = load(dll, "mbsrtowcs");
            let wcsrtombs: Read<u8, u16> = load(dll, "wcsrtombs");
            let mut storage = [u64::MAX; 10];
            let state = odd::<u32>(&mut storage[..2]);
            let wide = odd::<u16>(&mut storage[2..4]);
            let from = odd::<*const u8>(&mut storage[4..6]);
            let units = odd::<*const u16>(&mut storage[6..8]);
            let src = b"test\0".as_ptr();
            let mut bytes = [0xcc; 6];
            let dst = bytes.as_mut_ptr();
            assert_eq!(btowc(-1), 0xffff);
            assert_eq!(wctob(0xffff), -1);
            assert_eq!(btowc(65), 65);
            assert_eq!(wctob(65), 65);
            assert_eq!(mbrlen(src, 4, null_mut()), 1);
            assert_eq!(mbrtowc(wide, src, 4, null_mut()), 1);
            assert_eq!(wide.read_unaligned(), 116);
            assert_eq!(wcrtomb(dst, wide.read_unaligned(), null_mut()), 1);
            assert_eq!(bytes[0], b't');
            from.write_unaligned(src);
            state.write_unaligned(0);
            assert_eq!(mbsrtowcs(null_mut(), from, 0, state), 4);
            assert_eq!(from.read_unaligned(), src);
            assert_eq!(mbsrtowcs(wide, from, 1, state), 1);
            assert_eq!(from.read_unaligned(), src.add(1));
            assert_eq!(wide.add(1).read_unaligned(), 0xffff);
            assert_eq!(mbsrtowcs(wide.add(1), from, 4, state), 3);
            assert!(from.read_unaligned().is_null());
            assert_eq!(wide.add(4).read_unaligned(), 0);
            assert_eq!(wide.add(5).read_unaligned(), 0xffff);
            units.write_unaligned(wide);
            state.write_unaligned(0xdeadbeef);
            assert_eq!(wcsrtombs(null_mut(), units, 0, state), 4);
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(units.read_unaligned(), wide);
            assert_eq!(wcsrtombs(dst, units, 2, state), 2);
            assert_eq!(units.read_unaligned(), wide.add(2));
            assert_eq!(bytes[2], 0xcc);
            assert_eq!(wcsrtombs(dst.add(2), units, 3, state), 2);
            assert!(units.read_unaligned().is_null());
            assert_eq!(&bytes[..5], b"test\0");
            assert_eq!(bytes[5], 0xcc);
            assert_eq!(state.add(1).read_unaligned(), u32::MAX);
        }
    }
}

const VERSIONS: [u32; 6] = [60, 80, 90, 100, 110, 120];
type CtorRefs = unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet;
type LegacyConvert<S, D> = unsafe extern "win64" fn(
    *const Facet,
    *mut u32,
    *const S,
    *const S,
    *mut *const S,
    *mut D,
    *mut D,
    *mut *mut D,
) -> i32;

#[test]
fn versioned_facet_storage_ids_and_virtual_queries() {
    type Dtor = unsafe extern "win64" fn(*mut Facet);
    type IdGetter = unsafe extern "win64" fn() -> *mut usize;
    unsafe {
        let mut ids = Vec::new();
        for v in VERSIONS {
            let dll = format!("msvcp{v}.dll");
            let always: Always = load(&dll, "?always_noconv@codecvt_base@std@@QEBA_NXZ");
            let max: Query = load(&dll, "?max_length@codecvt_base@std@@QEBAHXZ");
            let encoding: Query = load(&dll, "?encoding@codecvt_base@std@@QEBAHXZ");
            for class in [
                "codecvt_base",
                "?$codecvt@DDH",
                "?$codecvt@GDH",
                "?$codecvt@_WDH",
            ] {
                let base = class == "codecvt_base";
                let wide = !base && class != "?$codecvt@DDH";
                if v == 60 && class == "?$codecvt@_WDH" {
                    continue;
                }
                let table = crate::lookup(&dll, &format!("??_7{class}@std@@6B@")).unwrap();
                let ctor: CtorRefs = load(&dll, &format!("??0{class}@std@@QEAA@_K@Z"));
                let access = if base || v == 60 { "UEAA" } else { "MEAA" };
                let dtor: Dtor = load(&dll, &format!("??1{class}@std@@{access}@XZ"));
                let mut memory = [u64::MAX; 10];
                let obj = odd::<Facet>(&mut memory);
                let raw = obj.cast::<u8>();
                let refs = 0x1_0000_0042;
                assert_eq!(ctor(obj, refs), obj);
                assert_eq!(raw.cast::<*const ()>().read_unaligned(), table);
                assert_eq!(
                    raw.add(8).cast::<usize>().read_unaligned(),
                    if v <= 100 { refs } else { 0x42 }
                );
                let size = if !wide {
                    16
                } else if v <= 100 {
                    24
                } else {
                    64
                };
                assert_eq!(raw.add(size).read(), 0xff);
                assert_eq!(always(obj.cast()), u8::from(!wide && (!base || v <= 100)));
                assert_eq!(max(obj.cast()), if wide { 5 } else { 1 });
                assert_eq!(
                    encoding(obj.cast()),
                    i32::from(!wide || matches!(v, 90 | 100))
                );
                if !base {
                    let id =
                        crate::lookup(&dll, &format!("?id@{class}@std@@2V0locale@2@A")).unwrap();
                    assert!(!id.is_null() && !ids.contains(&id));
                    ids.push(id);
                    if wide && matches!(v, 80 | 90) {
                        let get: IdGetter = load(
                            &dll,
                            &format!("?_Id_func@{class}@std@@SAAEAVid@locale@2@XZ"),
                        );
                        assert_eq!(get().cast_const().cast(), id);
                    }
                }
                dtor(obj);
                let base_table = if v <= 100 {
                    locale::legacy::FACET100.slots.as_ptr()
                } else {
                    locale::FACET_TABLE.slots.as_ptr()
                };
                assert_eq!(raw.cast::<*const Ptr>().read_unaligned(), base_table);
            }
        }
        assert_eq!(ids.len(), 17);
    }
}

#[test]
fn integer_state_facets_resume_dbcs_without_skipping_the_next_byte() {
    type Len =
        unsafe extern "win64" fn(*const Facet, *const u32, *const u8, *const u8, usize) -> i32;
    type Unshift =
        unsafe extern "win64" fn(*const Facet, *mut u32, *mut u8, *mut u8, *mut *mut u8) -> i32;
    unsafe {
        let saved_errno = errno::get();
        for v in VERSIONS {
            let dll = format!("msvcp{v}.dll");
            let ctor: CtorRefs = load(&dll, "??0?$codecvt@GDH@std@@QEAA@_K@Z");
            let input: LegacyConvert<u8, u16> = load(
                &dll,
                "?in@?$codecvt@GDH@std@@QEBAHAEAHPEBD1AEAPEBDPEAG3AEAPEAG@Z",
            );
            let output: LegacyConvert<u16, u8> = load(
                &dll,
                "?out@?$codecvt@GDH@std@@QEBAHAEAHPEBG1AEAPEBGPEAD3AEAPEAD@Z",
            );
            let mut memory = [u64::MAX; 15];
            let obj = odd::<Facet>(&mut memory[..10]);
            let state = odd::<u32>(&mut memory[10..12]);
            let wide = odd::<u16>(&mut memory[12..]);
            ctor(obj, 0);
            let cp_offset = if v <= 100 { 20 } else { 16 };
            obj.cast::<u8>()
                .add(cp_offset)
                .cast::<u32>()
                .write_unaligned(932);
            state.write_unaligned(0);
            let bytes = [0x82, 0xa0, b'A', 0x81, 0x20];
            let src = bytes.as_ptr();
            let mut rd = null();
            let mut wr = null_mut();
            assert_eq!(
                input(
                    obj,
                    state,
                    src,
                    src.add(1),
                    &mut rd,
                    wide,
                    wide.add(1),
                    &mut wr
                ),
                PARTIAL
            );
            assert_eq!((rd, wr), (src.add(1), wide));
            assert_eq!(state.read_unaligned(), 0x82);
            if v > 60 {
                let qual = if v <= 100 { 'B' } else { 'A' };
                let length: Len = load(
                    &dll,
                    &format!("?length@?$codecvt@GDH@std@@QEBAHAE{qual}HPEBD1_K@Z"),
                );
                assert_eq!(length(obj, state, src.add(1), src.add(3), 2), 2);
                assert_eq!(state.read_unaligned(), 0x82);
            }
            assert_eq!(
                input(
                    obj,
                    state,
                    rd,
                    src.add(3),
                    &mut rd,
                    wide,
                    wide.add(2),
                    &mut wr
                ),
                OK
            );
            assert_eq!((rd, wr), (src.add(3), wide.add(2)));
            assert_eq!(wide.read_unaligned(), 0x3042);
            assert_eq!(wide.add(1).read_unaligned(), 65);
            assert_eq!(wide.add(2).read_unaligned(), 0xffff);
            assert_eq!(state.read_unaligned(), 0);
            if v == 60 {
                type Count = unsafe extern "win64" fn(
                    *const c_void,
                    *mut u32,
                    *const u16,
                    *const u16,
                    usize,
                ) -> i32;
                for symbol in [
                    "?length@?$codecvt@GDH@std@@QEBAHAEAHPEBG1_K@Z",
                    "?do_length@?$codecvt@GDH@std@@MEBAHAEAHPEBG1_K@Z",
                ] {
                    let length: Count = load(&dll, symbol);
                    // A Shift-JIS double byte followed by ASCII.
                    for (limit, chars) in [(0, 0), (1, 0), (2, 1), (3, 2), (100, 2)] {
                        assert_eq!(length(obj.cast(), state, wide, wide.add(2), limit), chars);
                    }
                    assert_eq!(length(obj.cast(), state, wide.add(1), wide, 3), 0);
                    assert_eq!(state.read_unaligned(), 0);
                }
            }
            assert_eq!(
                input(
                    obj,
                    state,
                    rd,
                    src.add(5),
                    &mut rd,
                    wr,
                    wide.add(3),
                    &mut wr
                ),
                ERROR
            );
            assert_eq!((rd, wr), (src.add(3), wide.add(2)));
            assert_eq!(errno::get(), errno::EILSEQ);
            let mut out = [0xcc; 5];
            let dst = out.as_mut_ptr();
            let mut consumed = null();
            let mut emitted = null_mut();
            assert_eq!(
                output(
                    obj,
                    state,
                    wide,
                    wide.add(2),
                    &mut consumed,
                    dst,
                    dst.add(1),
                    &mut emitted
                ),
                PARTIAL
            );
            assert_eq!((consumed, emitted), (wide.cast_const(), dst));
            assert_eq!(out, [0xcc; 5]);
            assert_eq!(
                output(
                    obj,
                    state,
                    wide,
                    wide.add(2),
                    &mut consumed,
                    dst,
                    dst.add(4),
                    &mut emitted
                ),
                OK
            );
            assert_eq!((consumed, emitted), (wide.add(2).cast_const(), dst.add(3)));
            assert_eq!(out, [0x82, 0xa0, 65, 0xcc, 0xcc]);
            if v > 60 {
                let unshift: Unshift =
                    load(&dll, "?unshift@?$codecvt@GDH@std@@QEBAHAEAHPEAD1AEAPEAD@Z");
                assert_eq!(
                    unshift(obj, state, dst.add(3), dst.add(5), &mut emitted),
                    OK
                );
                assert_eq!(emitted, dst.add(3));
            }
            assert_eq!(state.add(1).read_unaligned(), u32::MAX);
        }
        errno::set(saved_errno);
    }
}

unsafe fn delete_via_vptr(obj: *const Facet) {
    let ptr = obj.cast::<*const Ptr>().read_unaligned();
    let destroy = ptr.read_unaligned().0 as usize;
    crate::call_guest8(destroy, obj as u64, 1, 0, 0, 0, 0, 0, 0);
}

#[test]
fn category_signatures_follow_the_version_and_do_not_replace_an_existing_slot() {
    type NoArgs = unsafe extern "win64" fn() -> usize;
    type OneArg = unsafe extern "win64" fn(*mut *const Facet) -> usize;
    unsafe {
        for v in VERSIONS {
            let dll = format!("msvcp{v}.dll");
            for kind in ["D", "G", "_W"] {
                let name = format!("?_Getcat@?$codecvt@{kind}DH@std@@SA_K");
                if v == 60 {
                    if kind != "_W" {
                        let cat: NoArgs = load(&dll, &format!("{name}XZ"));
                        assert_eq!(cat(), CTYPE);
                    }
                    continue;
                }
                let mut storage = [0u64; 2];
                let slot = odd::<*const Facet>(&mut storage);
                let get = || {
                    if v == 80 {
                        let cat: OneArg = load(&dll, &format!("{name}PEAPEBVfacet@locale@2@@Z"));
                        cat(slot)
                    } else {
                        let cat: Getcat =
                            load(&dll, &format!("{name}PEAPEBVfacet@locale@2@PEBV42@@Z"));
                        cat(slot, null())
                    }
                };
                assert_eq!(get(), CTYPE);
                let obj = slot.read_unaligned();
                assert!(!obj.is_null());
                assert_eq!(get(), CTYPE);
                assert_eq!(slot.read_unaligned(), obj);
                assert_eq!(
                    obj.cast::<*const ()>().read_unaligned(),
                    crate::lookup(&dll, &format!("??_7?$codecvt@{kind}DH@std@@6B@")).unwrap()
                );
                delete_via_vptr(obj);
            }
        }
    }
}

#[test]
fn filebuf_initcvt_installs_only_converting_facets_and_resets_areas() {
    type Init = unsafe extern "win64" fn(*mut u8, *const Facet);
    unsafe {
        for v in [80, 90] {
            let dll = format!("msvcp{v}.dll");
            let mut chars = [0u64; 3];
            let mut shorts = [0u64; 4];
            let ctor: CtorRefs = load(&dll, "??0?$codecvt@DDH@std@@QEAA@_K@Z");
            let plain = ctor(odd::<Facet>(&mut chars), 0);
            let ctor: CtorRefs = load(&dll, "??0?$codecvt@GDH@std@@QEAA@_K@Z");
            let converting = ctor(odd::<Facet>(&mut shorts), 0);
            for kind in ["D", "G", "_W"] {
                let method:Init=load(&dll,&format!("?_Initcvt@?$basic_filebuf@{kind}U?$char_traits@{kind}@std@@@std@@IEAAXPEAV?$codecvt@{kind}DH@2@@Z"));
                let mut buf = [u64::MAX; 18];
                let dst = odd::<u8>(&mut buf);
                let word = |offset| dst.add(offset).cast::<usize>().read_unaligned();
                method(dst, plain);
                assert_eq!(word(112), 0);
                assert_eq!(word(16), usize::MAX);
                method(dst, converting);
                assert_eq!(word(112), converting as usize);
                assert_eq!(word(16), 0);
                assert_eq!(word(32), dst.add(16) as usize);
                assert_eq!(word(64), dst.add(48) as usize);
                assert_eq!(word(80), 0);
                assert_eq!(word(88), dst.add(80) as usize);
                assert_eq!(word(8), usize::MAX);
                assert_eq!(word(104), usize::MAX);
                assert_eq!(word(120), usize::MAX);
            }
        }
    }
}

#[test]
fn makeloc_captures_the_ambient_code_page_without_retaining_locinfo() {
    unsafe fn check<const V: u32>() {
        let mut slot = null();
        let prior = crt::mb_cp();
        let captured = locale::with_locinfo(c"Japanese_Japan.932".as_ptr(), |_| {
            make_facet::<V>(locale::Kind::Short, &mut slot, null())
        });
        assert_eq!(crt::mb_cp(), prior);
        assert_eq!(captured, Some(CTYPE));
        assert!(!slot.is_null());
        let offset = if V <= 100 { 20 } else { 16 };
        assert_eq!(
            slot.cast::<u8>().add(offset).cast::<u32>().read_unaligned(),
            932
        );
        let mut out = [0u8; 5];
        let mut next = null();
        let mut wrote = null_mut();
        let source = [0x3042u16];
        let from = source.as_ptr();
        let to = out.as_mut_ptr();
        let result = if V == 140 {
            let mut state = 0u64;
            codecvt_w_out(
                slot.cast(),
                &mut state,
                from,
                from.add(1),
                &mut next,
                to,
                to.add(5),
                &mut wrote,
            )
        } else {
            let dll = format!("msvcp{V}.dll");
            let output: LegacyConvert<u16, u8> = load(
                &dll,
                "?out@?$codecvt@GDH@std@@QEBAHAEAHPEBG1AEAPEBGPEAD3AEAPEAD@Z",
            );
            let mut state = 0u32;
            output(
                slot,
                &mut state,
                from,
                from.add(1),
                &mut next,
                to,
                to.add(5),
                &mut wrote,
            )
        };
        assert_eq!(result, OK);
        assert_eq!((next, wrote), (from.add(1), to.add(2)));
        assert_eq!(out, [0x82, 0xa0, 0, 0, 0]);
        delete_via_vptr(slot);
    }
    unsafe {
        check::<60>();
        check::<90>();
        check::<100>();
        check::<120>();
        check::<140>();
    }
}
