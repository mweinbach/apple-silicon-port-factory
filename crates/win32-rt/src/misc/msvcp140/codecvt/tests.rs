// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}
// and dlls/msvcp140/tests/msvcp140.c. Copyright 2010 Piotr Caban for
// CodeWeavers, 2016 Daniel Lehman. LGPL-2.1-or-later.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use super::unicode::{CONSUME_HEADER, GENERATE_HEADER};
use super::*;
use crate::ucrt::{errno, locale as crt};
use std::ptr::{self, null};

const DLLS: [&str; 2] = ["msvcp140.dll", "msvcp_win.dll"];
type Query = unsafe extern "win64" fn(*const c_void) -> i32;
type Always = unsafe extern "win64" fn(*const c_void) -> u8;
type Getcat = unsafe extern "win64" fn(*mut *const Facet, *const c_void) -> usize;
type Convert<T, U, V> = unsafe extern "win64" fn(
    *const T,
    *mut u64,
    *const U,
    *const U,
    *mut *const U,
    *mut V,
    *mut V,
    *mut *mut V,
) -> i32;
type Length = unsafe extern "win64" fn(*const c_void, *mut u64, *const u8, *const u8, usize) -> i32;

unsafe fn load<T: Copy>(dll: &str, name: &str) -> T {
    let entry = crate::lookup(dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"));
    assert!(!entry.is_null());
    assert_eq!(size_of::<T>(), size_of::<*const ()>());
    std::mem::transmute_copy(&entry)
}

fn odd<T>(buf: &mut [u64]) -> *mut T {
    assert!(std::mem::size_of_val(buf) > size_of::<T>());
    buf.as_mut_ptr().cast::<u8>().wrapping_add(1).cast()
}

#[test]
fn constructors_and_virtual_queries_use_the_registered_tables() {
    type Ctor = unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet;
    type Dtor = unsafe extern "win64" fn(*mut Facet);
    unsafe {
        for dll in DLLS {
            let always: Always = load(dll, "?always_noconv@codecvt_base@std@@QEBA_NXZ");
            let max: Query = load(dll, "?max_length@codecvt_base@std@@QEBAHXZ");
            let encoding: Query = load(dll, "?encoding@codecvt_base@std@@QEBAHXZ");
            for (kind, size, noconv, expected_max, expected_encoding) in [
                ("codecvt_base", 16, 0, 1, 1),
                ("?$codecvt@DDU_Mbstatet@@", 16, 1, 1, 1),
                ("?$codecvt@GDU_Mbstatet@@", 64, 0, 1, 1),
                ("?$codecvt@_WDU_Mbstatet@@", 64, 0, 1, 1),
                ("?$codecvt@_SDU_Mbstatet@@", 24, 0, 9, 0),
                ("?$codecvt@_UDU_Mbstatet@@", 24, 0, 9, -1),
            ] {
                let mut buf = [u64::MAX; 10];
                let object = odd::<Facet>(&mut buf);
                let ctor: Ctor = load(dll, &format!("??0{kind}@std@@QEAA@_K@Z"));
                let table = crate::lookup(dll, &format!("??_7{kind}@std@@6B@")).unwrap();
                assert_eq!(ctor(object, 13), object);
                assert_eq!(
                    ptr::addr_of!((*object).vtable)
                        .read_unaligned()
                        .cast::<()>(),
                    table
                );
                assert_eq!(
                    object.cast::<u8>().add(8).cast::<u32>().read_unaligned(),
                    13
                );
                assert_eq!(object.cast::<u8>().add(size).read(), 0xff);
                assert_eq!(always(object.cast()), noconv);
                assert_eq!(max(object.cast()), expected_max);
                assert_eq!(encoding(object.cast()), expected_encoding);
                let access = if kind == "codecvt_base" {
                    "UEAA"
                } else {
                    "MEAA"
                };
                let dtor: Dtor = load(dll, &format!("??1{kind}@std@@{access}@XZ"));
                dtor(object);
                assert_eq!(
                    ptr::addr_of!((*object).vtable).read_unaligned(),
                    super::super::FACET_VTABLE.as_ptr()
                );
            }
            assert_eq!(max(null()), 0);
            assert_eq!(encoding(null()), -1);
        }
    }
}

unsafe extern "win64" fn override_out(
    _this: *const Facet,
    state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    from_next: *mut *const u8,
    to: *mut u8,
    to_end: *mut u8,
    to_next: *mut *mut u8,
) -> i32 {
    if from == from_end || to == to_end {
        return PARTIAL;
    }
    state.write_unaligned(0xdef);
    to.write(from.read().to_ascii_uppercase());
    from_next.write_unaligned(from.add(1));
    to_next.write_unaligned(to.add(1));
    OK
}

#[test]
fn char_getcat_noconv_and_override_honor_all_eight_arguments() {
    unsafe {
        let callback = override_out as *const ();
        crate::register_native_va(callback as u64, callback as usize);
        for dll in DLLS {
            let getcat: Getcat = load(
                dll,
                "?_Getcat@?$codecvt@DDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
            );
            let plain: Convert<Facet,u8,u8> = load(dll,"?do_out@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z");
            let output: Convert<Facet, u8, u8> = load(
                dll,
                "?out@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z",
            );
            let length: Length = load(
                dll,
                "?length@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z",
            );
            let mut memory = [0u64; 8];
            let slot = odd::<*const Facet>(&mut memory[0..2]);
            let state = odd::<u64>(&mut memory[2..4]);
            let read = odd::<*const u8>(&mut memory[4..6]);
            let wrote = odd::<*mut u8>(&mut memory[6..8]);
            assert_eq!(getcat(null_mut(), null()), CTYPE);
            assert_eq!(getcat(slot, null()), CTYPE);
            let object = slot.read_unaligned().cast_mut();
            assert!(!object.is_null());
            assert_eq!(getcat(slot, null()), CTYPE);
            assert_eq!(slot.read_unaligned(), object);
            assert_eq!(
                ptr::addr_of!((*object).vtable).read_unaligned(),
                CHAR.slots.as_ptr()
            );
            let src = b"az".as_ptr();
            let mut bytes = [0xcc; 2];
            let dst = bytes.as_mut_ptr();
            assert_eq!(length(object.cast(), state, src, src.add(2), 1), 1);
            assert_eq!(length(object.cast(), state, src, src.add(2), usize::MAX), 2);
            let mut custom = CHAR.slots;
            custom[7] = Ptr(callback);
            ptr::addr_of_mut!((*object).vtable).write_unaligned(custom.as_ptr());
            assert_eq!(
                plain(object, state, src, src.add(2), read, dst, dst.add(2), wrote),
                NOCONV
            );
            assert_eq!((read.read_unaligned(), wrote.read_unaligned()), (src, dst));
            assert_eq!(bytes, [0xcc; 2]);
            assert_eq!(
                output(object, state, src, src.add(2), read, dst, dst.add(2), wrote),
                OK
            );
            assert_eq!(bytes, [b'A', 0xcc]);
            assert_eq!(state.read_unaligned(), 0xdef);
            assert_eq!(
                (read.read_unaligned(), wrote.read_unaligned()),
                (src.add(1), dst.add(1))
            );
            assert_eq!(
                output(null(), state, src, src.add(1), read, dst, dst.add(1), wrote),
                ERROR
            );
            delete_plain(object, 1);
        }
    }
}

#[test]
fn codepage_snapshot_hidden_return_and_multibyte_errors() {
    type Get = unsafe extern "win64" fn(*mut Cvtvec) -> *mut Cvtvec;
    type Member = unsafe extern "win64" fn(*const u8, *mut Cvtvec) -> *mut Cvtvec;
    type Encode = unsafe extern "win64" fn(*mut u8, u16, *mut u64, *const Cvtvec) -> i32;
    type Decode =
        unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut u64, *const Cvtvec) -> i32;
    unsafe {
        let saved_errno = errno::get();
        for dll in DLLS {
            let get: Get = load(dll, "_Getcvt");
            let member: Member = load(dll, "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ");
            let encode: Encode = load(dll, "_Wcrtomb");
            let locked: Encode = load(dll, "__Wcrtomb_lk");
            let decode: Decode = load(dll, "_Mbrtowc");
            let mut memory = [u64::MAX; 16];
            let cvt = odd::<Cvtvec>(&mut memory[0..6]);
            let other = odd::<Cvtvec>(&mut memory[6..12]);
            let state = odd::<u64>(&mut memory[12..14]);
            let wc = odd::<u16>(&mut memory[14..]);
            assert_eq!(get(cvt), cvt);
            assert_eq!(member(null(), other), other);
            assert_eq!(
                cvt.cast::<[u8; 44]>().read_unaligned(),
                other.cast::<[u8; 44]>().read_unaligned()
            );
            assert_eq!(cvt.cast::<u8>().add(44).read(), 0xff);
            let snapshot = cvt.read_unaligned();
            assert_eq!(snapshot.page, crt::mb_cp());
            assert_eq!(snapshot.mb_cur_max, crt::___mb_cur_max_func() as u32);
            assert_eq!(snapshot.is_clocale, i32::from(crt::c_locale_active()));
            assert!(get(null_mut()).is_null());

            let mut out = [0xcc; 6];
            cvt.write_unaligned(Cvtvec {
                page: 0,
                mb_cur_max: 1,
                is_clocale: 1,
                is_lead_byte: [0; 32],
            });
            assert_eq!(encode(out.as_mut_ptr(), 0xe9, state, cvt), 1);
            assert_eq!(out[..2], [0xe9, 0xcc]);
            assert_eq!(decode(wc, out.as_ptr(), 1, state, cvt), 1);
            assert_eq!(wc.read_unaligned(), 0xe9);
            assert_eq!(state.read_unaligned(), u64::MAX);
            assert_eq!(encode(out.as_mut_ptr(), 0x100, state, cvt), -1);
            assert_eq!(errno::get(), errno::EILSEQ);
            assert_eq!(out[..2], [0xe9, 0xcc]);
            assert_eq!(decode(wc, out.as_ptr(), 0, state, cvt), 0);
            assert_eq!(wc.read_unaligned(), 0xe9);

            cvt.write_unaligned(Cvtvec {
                page: 65001,
                mb_cur_max: 4,
                is_clocale: 0,
                is_lead_byte: [0; 32],
            });
            assert_eq!(locked(out.as_mut_ptr(), 0x20ac, state, cvt), 3);
            assert_eq!(&out[..3], "€".as_bytes());
            out.fill(0xcc);
            assert_eq!(encode(out.as_mut_ptr(), 0x20ac, state, cvt), 3);
            assert_eq!(&out[..3], "€".as_bytes());
            assert_eq!(decode(wc, out.as_ptr(), 2, state, cvt), -2);
            assert_eq!(decode(wc, out.as_ptr(), 3, state, cvt), 3);
            assert_eq!(wc.read_unaligned(), 0x20ac);
            assert_eq!(state.read_unaligned(), u64::MAX);
            assert_eq!(encode(out.as_mut_ptr(), 0xd800, state, cvt), -1);
            assert_eq!(decode(wc, [0xc1, 0xbf].as_ptr(), 2, state, cvt), -1);
            assert_eq!(wc.read_unaligned(), 0x20ac);
            assert_eq!(errno::get(), errno::EILSEQ);
        }
        errno::set(saved_errno);
    }
}

#[test]
fn short_facet_leaves_incomplete_dbcs_prefix_for_retry() {
    unsafe {
        let saved_errno = errno::get();
        for dll in DLLS {
            let getcat: Getcat = load(
                dll,
                "?_Getcat@?$codecvt@GDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
            );
            let input: Convert<CodecvtW, u8, u16> = load(
                dll,
                "?in@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAG3AEAPEAG@Z",
            );
            let output: Convert<CodecvtW, u16, u8> = load(
                dll,
                "?out@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBG1AEAPEBGPEAD3AEAPEAD@Z",
            );
            let mut slot = null();
            assert_eq!(getcat(&mut slot, null()), CTYPE);
            assert!(!slot.is_null());
            let object = slot.cast::<CodecvtW>().cast_mut();
            assert_eq!(
                ptr::addr_of!((*object).vtable).read_unaligned(),
                SHORT.slots.as_ptr()
            );
            let mut lead = [0; 32];
            lead[0x81 / 8] = 6;
            ptr::addr_of_mut!((*object).cvt).write_unaligned(Cvtvec {
                page: 932,
                mb_cur_max: 2,
                is_clocale: 0,
                is_lead_byte: lead,
            });
            let src = [0x82u8, 0xa0, 0x81, 0x20];
            let from = src.as_ptr();
            let mut scratch = [0u64; 6];
            let state = odd::<u64>(&mut scratch[..2]);
            let wide = odd::<u16>(&mut scratch[2..]);
            let mut from_next = null();
            let mut wide_next = null_mut();
            assert_eq!(
                input(
                    object,
                    state,
                    from,
                    from.add(1),
                    &mut from_next,
                    wide,
                    wide.add(1),
                    &mut wide_next
                ),
                PARTIAL
            );
            assert_eq!((from_next, wide_next), (from, wide));
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(wide_length(object, state, from, from.add(4), 1), 2);
            assert_eq!(max_length(object.cast()), 2);
            assert_eq!(encoding(object.cast()), 0);
            assert_eq!(
                input(
                    object,
                    state,
                    from_next,
                    from.add(2),
                    &mut from_next,
                    wide,
                    wide.add(1),
                    &mut wide_next
                ),
                OK
            );
            assert_eq!((from_next, wide_next), (from.add(2), wide.add(1)));
            assert_eq!(state.read_unaligned(), 0);
            assert_eq!(wide.read_unaligned(), 0x3042);

            let mut dest = [0xcc; 3];
            let to = dest.as_mut_ptr();
            let mut read = null();
            let mut wrote = null_mut();
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(1),
                    &mut read,
                    to,
                    to.add(1),
                    &mut wrote
                ),
                PARTIAL
            );
            assert_eq!((read, wrote), (wide.cast_const(), to));
            assert_eq!(dest, [0xcc; 3]);
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(1),
                    &mut read,
                    to,
                    to.add(2),
                    &mut wrote
                ),
                OK
            );
            assert_eq!(dest, [0x82, 0xa0, 0xcc]);
            assert_eq!(
                input(
                    object,
                    state,
                    from.add(2),
                    from.add(4),
                    &mut from_next,
                    wide,
                    wide.add(1),
                    &mut wide_next
                ),
                ERROR
            );
            assert_eq!((from_next, wide_next), (from.add(2), wide));
            assert_eq!(errno::get(), errno::EILSEQ);
            codecvt_deleting_dtor(slot.cast_mut(), 1);
        }
        errno::set(saved_errno);
    }
}

#[test]
fn utf16_mode_split_surrogates_and_bom_preserve_unrelated_state() {
    type Mode = unsafe extern "win64" fn(
        *mut CodecvtU32,
        *const Locinfo,
        u32,
        u32,
        usize,
    ) -> *mut CodecvtU32;
    type Shift =
        unsafe extern "win64" fn(*const c_void, *mut u64, *mut u8, *mut u8, *mut *mut u8) -> i32;
    unsafe {
        for dll in DLLS {
            let mode: Mode = load(
                dll,
                "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z",
            );
            let input: Convert<CodecvtU32,u8,u16> = load(dll,"?in@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_S3AEAPEA_S@Z");
            let output: Convert<CodecvtU32,u16,u8> = load(dll,"?out@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_S1AEAPEB_SPEAD3AEAPEAD@Z");
            let length: Length = load(
                dll,
                "?length@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z",
            );
            let unshift: Shift = load(
                dll,
                "?unshift@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z",
            );
            let mut mem = [0u64; 12];
            let object = odd::<CodecvtU32>(&mut mem[..4]);
            let state = odd::<u64>(&mut mem[4..6]);
            let wide = odd::<u16>(&mut mem[6..8]);
            let read = odd::<*const u8>(&mut mem[8..10]);
            let wrote = odd::<*mut u16>(&mut mem[10..12]);
            assert_eq!(
                mode(
                    object,
                    null(),
                    0x10ffff,
                    GENERATE_HEADER | CONSUME_HEADER,
                    12
                ),
                object
            );
            assert_eq!(
                object.cast::<u8>().add(8).cast::<u32>().read_unaligned(),
                12
            );
            assert_eq!(ptr::addr_of!((*object).mode).read_unaligned(), 6);
            const OTHER: u64 = 0xaabb_ccdd_eeff_0000;
            state.write_unaligned(OTHER);
            let text = "\u{feff}📘";
            let src = text.as_ptr();
            let end = src.add(text.len());
            assert_eq!(
                input(
                    object,
                    state,
                    src,
                    src.add(3),
                    read,
                    wide,
                    wide.add(1),
                    wrote
                ),
                PARTIAL
            );
            assert_eq!((read.read_unaligned(), wrote.read_unaligned()), (src, wide));
            state.write_unaligned(OTHER);
            assert_eq!(
                input(object, state, src, end, read, wide, wide.add(1), wrote),
                OK
            );
            assert_eq!(
                (read.read_unaligned(), wrote.read_unaligned()),
                (src.add(6), wide.add(1))
            );
            assert_eq!(wide.read_unaligned(), 0xd83d);
            assert_eq!(state.read_unaligned(), OTHER | 0xdcc0);
            assert_eq!(
                input(
                    object,
                    state,
                    src.add(6),
                    end,
                    read,
                    wide.add(1),
                    wide.add(2),
                    wrote
                ),
                OK
            );
            assert_eq!(
                (read.read_unaligned(), wrote.read_unaligned()),
                (end, wide.add(2))
            );
            assert_eq!(wide.add(1).read_unaligned(), 0xdcd8);
            assert_eq!(state.read_unaligned(), OTHER | 1);
            state.write_unaligned(0);
            assert_eq!(length(object.cast(), state, src, end, 1), 6);
            assert_eq!(state.read_unaligned(), 0xdcc0);
            assert_eq!(length(object.cast(), state, src.add(6), end, 1), 1);
            assert_eq!(state.read_unaligned(), 1);

            state.write_unaligned(OTHER);
            let mut out = [0xcc; 8];
            let dst = out.as_mut_ptr();
            let mut consumed = null();
            let mut emitted = null_mut();
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(2),
                    &mut consumed,
                    dst,
                    dst.add(3),
                    &mut emitted
                ),
                PARTIAL
            );
            assert_eq!((consumed, emitted), (wide.cast_const(), dst));
            assert_eq!(out, [0xcc; 8]);
            assert_eq!(state.read_unaligned(), OTHER);
            assert_eq!(
                output(
                    object,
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
            assert_eq!((consumed, emitted), (wide.add(1).cast_const(), dst.add(4)));
            assert_eq!(&out[..4], &text.as_bytes()[..4]);
            assert_eq!(state.read_unaligned(), OTHER | 0x7d);
            assert_eq!(
                unshift(object.cast(), state, emitted, dst.add(7), &mut emitted),
                ERROR
            );
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(1),
                    &mut consumed,
                    emitted,
                    dst.add(7),
                    &mut emitted
                ),
                ERROR
            );
            assert_eq!(state.read_unaligned(), OTHER | 0x7d);
            assert_eq!(
                output(
                    object,
                    state,
                    wide.add(1),
                    wide.add(2),
                    &mut consumed,
                    emitted,
                    dst.add(7),
                    &mut emitted
                ),
                OK
            );
            assert_eq!(&out[..7], text.as_bytes());
            assert_eq!(out[7], 0xcc);
            assert_eq!(state.read_unaligned(), OTHER | 1);
            assert_eq!(
                unshift(object.cast(), state, emitted, dst.add(7), &mut emitted),
                OK
            );
            assert_eq!(emitted, dst.add(7));
        }
    }
}

#[test]
fn utf16_invalid_incomplete_and_noncanonical_sequences_follow_msvc_progress() {
    unsafe {
        let mut storage = [0u64; 4];
        let object = utf16_default(odd::<CodecvtU32>(&mut storage));
        let mut wide = [0u16; 2];
        let dst = wide.as_mut_ptr();
        let mut read = null();
        let mut wrote = null_mut();
        for (source, result, bytes, units, first) in [
            (&[0xf0, 0xff][..], PARTIAL, 0, 0, 0),
            (&[0xf0, 0xff, 0xff], ERROR, 1, 0, 0),
            (&[0x80], ERROR, 1, 0, 0),
            (&[0xe0, 0xa1], PARTIAL, 0, 0, 0),
            (&[0xe0, 0xa1, 0x93], OK, 3, 1, 0x853),
            (&[0xf0, 0x82, 0x80, 0x92], OK, 4, 1, 0x2012),
            (&[0xed, 0xa0, 0x80], OK, 3, 1, 0xd800),
            (&[0xf0, 0x90, 0x80, 0x80], OK, 4, 2, 0xd800),
        ] {
            wide.fill(0);
            let src = source.as_ptr();
            let mut state = 0;
            assert_eq!(
                utf16_in(
                    object,
                    &mut state,
                    src,
                    src.add(source.len()),
                    &mut read,
                    dst,
                    dst.add(2),
                    &mut wrote
                ),
                result
            );
            assert_eq!(read, src.add(bytes));
            assert_eq!(wrote, dst.add(units));
            assert_eq!(wide[0], first);
        }
        let src = b"xy".as_ptr();
        let mut state = 0;
        assert_eq!(
            utf16_in(
                object,
                &mut state,
                src.add(2),
                src,
                &mut read,
                dst,
                dst.add(2),
                &mut wrote
            ),
            ERROR
        );
        assert_eq!(
            utf16_in(
                object,
                &mut state,
                src,
                src.add(1),
                &mut read,
                dst,
                dst.byte_add(1),
                &mut wrote
            ),
            ERROR
        );
        assert_eq!(
            utf16_in(
                object,
                null_mut(),
                src,
                src.add(1),
                &mut read,
                dst,
                dst.add(1),
                &mut wrote
            ),
            ERROR
        );
        utf16_mode(object, null(), 0x7f, 0, 0);
        let src = "é".as_ptr();
        assert_eq!(
            utf16_in(
                object,
                &mut state,
                src,
                src.add(2),
                &mut read,
                dst,
                dst.add(1),
                &mut wrote
            ),
            ERROR
        );
        assert_eq!(wrote, dst);
    }
}

#[test]
fn utf32_length_counts_complete_scalars_and_conversion_rejects_invalid_input() {
    unsafe {
        for dll in DLLS {
            let input: Convert<CodecvtU32,u8,u32> = load(dll,"?do_in@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z");
            let output: Convert<CodecvtU32,u32,u8> = load(dll,"?do_out@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z");
            let length: Length = load(
                dll,
                "?length@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z",
            );
            let mut mem = [0u64; 8];
            let object = utf32_mode(odd::<CodecvtU32>(&mut mem[..4]), null(), 0x10ffff, 0, 0);
            let state = odd::<u64>(&mut mem[4..6]);
            let wide = odd::<u32>(&mut mem[6..]);
            let src = "📘z".as_ptr();
            assert_eq!(length(object.cast(), state, src, src.add(5), 1), 4);
            assert_eq!(length(object.cast(), state, src, src.add(3), 1), 0);
            let mut read = null();
            let mut wrote = null_mut();
            assert_eq!(
                input(
                    object,
                    state,
                    src,
                    src.add(3),
                    &mut read,
                    wide,
                    wide.add(1),
                    &mut wrote
                ),
                PARTIAL
            );
            assert_eq!((read, wrote), (src, wide));
            assert_eq!(
                input(
                    object,
                    state,
                    src,
                    src.add(4),
                    &mut read,
                    wide,
                    wide.add(1),
                    &mut wrote
                ),
                OK
            );
            assert_eq!(wide.read_unaligned(), 0x1f4d8);
            let mut out = [0xcc; 5];
            let dst = out.as_mut_ptr();
            let mut consumed = null();
            let mut emitted = null_mut();
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(1),
                    &mut consumed,
                    dst,
                    dst.add(3),
                    &mut emitted
                ),
                PARTIAL
            );
            assert_eq!(out, [0xcc; 5]);
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(1),
                    &mut consumed,
                    dst,
                    dst.add(4),
                    &mut emitted
                ),
                OK
            );
            assert_eq!(&out[..4], "📘".as_bytes());
            wide.write_unaligned(0x110000);
            assert_eq!(
                output(
                    object,
                    state,
                    wide,
                    wide.add(1),
                    &mut consumed,
                    dst,
                    dst.add(4),
                    &mut emitted
                ),
                ERROR
            );
            assert_eq!((consumed, emitted), (wide.cast_const(), dst));
        }
    }
}

#[test]
fn utf_cat_and_locale_independent_init_preserve_the_object() {
    type Init = unsafe extern "win64" fn(*mut Facet, *const Locinfo);
    unsafe {
        for dll in DLLS {
            for (kind, table, maxcode) in [
                ("D", CHAR.slots.as_ptr(), None),
                ("_S", UTF16.slots.as_ptr(), Some(0x10ffff)),
                ("_U", UTF32.slots.as_ptr(), Some(u32::MAX)),
            ] {
                let cat: Getcat = load(dll, &format!("?_Getcat@?$codecvt@{kind}DU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z"));
                let init: Init = load(
                    dll,
                    &format!("?_Init@?$codecvt@{kind}DU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z"),
                );
                let mut storage = [0u64; 2];
                let slot = odd::<*const Facet>(&mut storage);
                assert_eq!(cat(slot, null()), CTYPE);
                let object = slot.read_unaligned().cast_mut();
                assert!(!object.is_null());
                assert_eq!(cat(slot, null()), CTYPE);
                assert_eq!(slot.read_unaligned(), object);
                let utf = object.cast::<CodecvtU32>();
                if let Some(max) = maxcode {
                    assert_eq!(ptr::addr_of!((*utf).maxcode).read_unaligned(), max);
                    assert_eq!(ptr::addr_of!((*utf).mode).read_unaligned(), CONSUME_HEADER);
                    ptr::addr_of_mut!((*utf).maxcode).write_unaligned(0xff);
                    ptr::addr_of_mut!((*utf).mode).write_unaligned(GENERATE_HEADER);
                }
                init(object, null());
                assert_eq!(ptr::addr_of!((*object).vtable).read_unaligned(), table);
                if maxcode.is_some() {
                    assert_eq!(ptr::addr_of!((*utf).maxcode).read_unaligned(), 0xff);
                    assert_eq!(ptr::addr_of!((*utf).mode).read_unaligned(), GENERATE_HEADER);
                    delete_utf(object, 1);
                } else {
                    delete_plain(object, 1);
                }
            }
        }
    }
}

#[test]
fn utf32_mode_preserves_high_state_bytes_and_supports_extended_forms() {
    type Mode = unsafe extern "win64" fn(
        *mut CodecvtU32,
        *const Locinfo,
        u32,
        u32,
        usize,
    ) -> *mut CodecvtU32;
    const OTHER: u64 = 0xfedc_ba98_7654_3200;
    unsafe {
        for dll in DLLS {
            let mode: Mode = load(
                dll,
                "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z",
            );
            let input: Convert<CodecvtU32,u8,u32> = load(dll,"?in@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z");
            let output: Convert<CodecvtU32,u32,u8> = load(dll,"?out@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z");
            let mut memory = [0u64; 8];
            let obj = odd::<CodecvtU32>(&mut memory[..4]);
            let state = odd::<u64>(&mut memory[4..6]);
            let words = odd::<u32>(&mut memory[6..]);
            assert_eq!(
                mode(obj, null(), u32::MAX, CONSUME_HEADER | GENERATE_HEADER, 91),
                obj
            );
            assert_eq!(obj.cast::<u8>().add(8).cast::<u32>().read_unaligned(), 91);
            assert_eq!(max_length(obj.cast()), 9);
            assert_eq!(encoding(obj.cast()), -1);
            words.write_unaligned(0x200000);
            words.add(1).write_unaligned(u32::MAX);
            let mut buffer = [0xcc; 15];
            let bytes = buffer.as_mut_ptr();
            let mut read = null();
            let mut wrote = null_mut();
            state.write_unaligned(OTHER);
            assert_eq!(
                output(
                    obj,
                    state,
                    words,
                    words.add(2),
                    &mut read,
                    bytes,
                    bytes.add(7),
                    &mut wrote
                ),
                PARTIAL
            );
            assert_eq!((read, wrote), (words.cast_const(), bytes));
            assert_eq!(buffer, [0xcc; 15]);
            assert_eq!(state.read_unaligned(), OTHER | 1);
            state.write_unaligned(OTHER);
            assert_eq!(
                output(
                    obj,
                    state,
                    words,
                    words.add(2),
                    &mut read,
                    bytes,
                    bytes.add(14),
                    &mut wrote
                ),
                OK
            );
            assert_eq!((read, wrote), (words.add(2).cast_const(), bytes.add(14)));
            assert_eq!(
                buffer,
                [
                    0xef, 0xbb, 0xbf, 0xf8, 0x88, 0x80, 0x80, 0x80, 0xff, 0xbf, 0xbf, 0xbf, 0xbf,
                    0xbf, 0xcc
                ]
            );
            assert_eq!(state.read_unaligned(), OTHER | 1);
            let mut consumed = null();
            let mut emitted = null_mut();
            state.write_unaligned(OTHER);
            words.write_unaligned(0);
            words.add(1).write_unaligned(0);
            assert_eq!(
                input(
                    obj,
                    state,
                    bytes,
                    bytes.add(6),
                    &mut consumed,
                    words,
                    words.add(2),
                    &mut emitted
                ),
                PARTIAL
            );
            assert_eq!((consumed, emitted), (bytes.cast_const(), words));
            assert_eq!(state.read_unaligned(), OTHER);
            assert_eq!(
                input(
                    obj,
                    state,
                    bytes,
                    bytes.add(14),
                    &mut consumed,
                    words,
                    words.add(2),
                    &mut emitted
                ),
                OK
            );
            assert_eq!(
                (consumed, emitted),
                (bytes.add(14).cast_const(), words.add(2))
            );
            assert_eq!(state.read_unaligned(), OTHER | 1);
            assert_eq!(words.read_unaligned(), 0x200000);
            assert_eq!(words.add(1).read_unaligned(), u32::MAX);
            mode(obj, null(), 0x7f, 0, 0);
            assert_eq!(max_length(obj.cast()), 6);
            assert_eq!(encoding(obj.cast()), 0);
            assert_eq!(
                input(
                    obj,
                    state,
                    bytes,
                    bytes.add(14),
                    &mut consumed,
                    words,
                    words.add(2),
                    &mut emitted
                ),
                ERROR
            );
            assert_eq!((consumed, emitted), (bytes.add(3).cast_const(), words));
        }
    }
}

#[path = "legacy_tests.rs"]
mod legacy_tests;
