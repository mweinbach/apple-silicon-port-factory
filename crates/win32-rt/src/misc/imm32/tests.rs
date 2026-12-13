// Contract cases based on Wine 12.0-rc2 dlls/imm32/tests/imm32.c.
// Copyright 2008 Michael Jung. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;
use crate::strings::{le_u32, read_wide_z};

unsafe fn context(himc: usize) -> InputContext {
    let raw = ImmLockIMC(himc);
    assert!(!raw.is_null());
    let snapshot = raw.cast::<InputContext>().read_unaligned();
    assert_eq!(ImmUnlockIMC(himc), TRUE);
    snapshot
}

unsafe fn replace_block(handle: usize, data: &[u8]) {
    let h = handle as HANDLE;
    assert_eq!(ImmReSizeIMCC(h, data.len() as u32), h);
    let storage = ImmLockIMCC(h).cast::<u8>();
    assert!(!storage.is_null());
    ptr::copy_nonoverlapping(data.as_ptr(), storage, data.len());
    assert_eq!(ImmUnlockIMCC(h), FALSE);
}

fn store(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn wide_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn imcc_movable_handle_counts_resize_discard_and_free() {
    unsafe {
        let h = ImmCreateIMCC(9);
        assert!(!h.is_null());
        assert_eq!(ImmGetIMCCSize(h), 9);
        assert_eq!(ImmGetIMCCLockCount(h), 0);
        let raw = ImmLockIMCC(h).cast::<u8>();
        assert!(!raw.is_null());
        assert_eq!(memory::GlobalHandle(raw.cast()), h);
        assert_eq!(raw.cast::<[u8; 9]>().read_unaligned(), [0; 9]);
        raw.add(1)
            .cast::<u64>()
            .write_unaligned(0xfedc_ba98_7654_3210);
        assert_eq!(memory::GlobalLock(h), raw.cast());
        assert_eq!(ImmGetIMCCLockCount(h), 2);
        assert!(ImmReSizeIMCC(h, 0).is_null());
        assert_eq!(ImmGetIMCCSize(h), 9);
        assert_eq!(ImmUnlockIMCC(h), TRUE);
        assert_eq!(memory::GlobalUnlock(h), FALSE);
        assert_eq!(crate::teb::last_error(), 0);
        assert_eq!(ImmUnlockIMCC(h), FALSE);
        assert_eq!(crate::teb::last_error(), 158); // ERROR_NOT_LOCKED

        assert_eq!(ImmReSizeIMCC(h, 17), h);
        let grown = ImmLockIMCC(h).cast::<u8>();
        assert_eq!(
            grown.add(1).cast::<u64>().read_unaligned(),
            0xfedc_ba98_7654_3210
        );
        assert_eq!(grown.add(9).cast::<u64>().read_unaligned(), 0);
        assert_eq!(ImmUnlockIMCC(h), FALSE);
        assert_eq!(ImmReSizeIMCC(h, 0), h);
        assert_eq!(ImmGetIMCCSize(h), 0);
        assert!(ImmLockIMCC(h).is_null());
        assert_eq!(crate::teb::last_error(), 157); // ERROR_DISCARDED
        assert_eq!(ImmReSizeIMCC(h, 1), h);
        for _ in 0..510 {
            assert_eq!(ImmLockIMCC(h).cast::<u8>().read(), 0);
        }
        assert_eq!(ImmGetIMCCLockCount(h), 255);
        for _ in 0..254 {
            assert_eq!(ImmUnlockIMCC(h), TRUE);
        }
        assert_eq!(ImmGetIMCCLockCount(h), 1);
        // A locked IMCC can be destroyed. A stale handle cannot be reused.
        assert!(ImmDestroyIMCC(h).is_null());
        assert!(ImmLockIMCC(h).is_null());
        assert_eq!(ImmUnlockIMCC(h), FALSE);
        assert_eq!(ImmGetIMCCLockCount(h), 0);
        assert_eq!(ImmGetIMCCSize(h), 0);
        assert_eq!(ImmDestroyIMCC(h), h);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        let discarded = ImmCreateIMCC(0);
        assert!(!discarded.is_null());
        assert!(ImmLockIMCC(discarded).is_null());
        assert!(ImmDestroyIMCC(discarded).is_null());
    }
}

#[test]
fn imc_layout_lock_saturation_direct_edits_and_owned_children() {
    unsafe {
        crate::teb::set_last_error(0xdead_beef);
        assert_eq!(ImmGetIMCLockCount(0), 0);
        assert!(ImmLockIMC(0).is_null());
        assert_eq!(ImmUnlockIMC(0), FALSE);
        assert_eq!(crate::teb::last_error(), 0xdead_beef);
        let himc = ImmCreateContext();
        let raw = ImmLockIMC(himc);
        assert!(!raw.is_null());
        let data = raw.cast::<InputContext>().read_unaligned();
        assert_eq!(data.init, 0);
        assert_eq!(data.hwnd, 0);
        assert_eq!(data.message_count, 0);
        for candidate in data.candidates {
            assert_eq!(le_u32(&candidate, 0), Some(u32::MAX));
        }
        for (offset, size) in [(288, 100), (296, 144), (304, 28), (312, 16), (328, 0)] {
            let h = raw.add(offset).cast::<HANDLE>().read_unaligned();
            assert!(!h.is_null());
            assert_eq!(ImmGetIMCCSize(h), size);
            if matches!(size, 100 | 144 | 28) {
                let bytes = ImmLockIMCC(h);
                assert_eq!(bytes.cast::<u32>().read_unaligned(), size);
                assert_eq!(ImmUnlockIMCC(h), FALSE);
            }
            assert_eq!(ImmGetIMCCLockCount(h), 0);
        }
        // Direct guest edits feed the public getters and vice versa.
        raw.add(8).cast::<BOOL>().write_unaligned(0x7000_0003);
        assert_eq!(ImmGetOpenStatus(himc), 0x7000_0003);
        assert_eq!(ImmSetConversionStatus(himc, 9, 4), TRUE);
        assert_eq!(raw.add(28).cast::<u32>().read_unaligned(), 9);
        assert_eq!(raw.add(32).cast::<u32>().read_unaligned(), 4);
        let more: Vec<_> = (0..64).map(|_| ImmCreateContext()).collect();
        for _ in 0..510 {
            assert_eq!(ImmLockIMC(himc), raw);
        }
        assert_eq!(ImmGetIMCLockCount(himc), 255);
        for _ in 0..256 {
            assert_eq!(ImmUnlockIMC(himc), TRUE);
        }
        assert_eq!(ImmGetIMCLockCount(himc), 0);
        assert_eq!(ImmLockIMC(himc), raw);
        assert_eq!(ImmDestroyContext(himc), TRUE);
        assert!(ImmLockIMC(himc).is_null());
        assert_eq!(ImmUnlockIMC(himc), FALSE);
        assert_eq!(ImmDestroyContext(himc), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        for h in [
            data.comp_str,
            data.cand_info,
            data.guideline,
            data.private,
            data.messages,
        ] {
            assert_eq!(memory::GlobalFlags(h as HANDLE), 0x8000);
        }
        for other in more {
            assert_eq!(ImmDestroyContext(other), TRUE);
        }
    }
}

#[test]
fn imc_thread_ownership_enum_snapshot_and_reentrant_destruction() {
    unsafe fn callback(
        target: u64,
        handle: u64,
        param: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if handle != param {
            return 1;
        }
        assert_eq!(target, 0x4200);
        assert_eq!(ImmGetOpenStatus(handle as usize), TRUE);
        assert_eq!(ImmDestroyContext(handle as usize), TRUE);
        0
    }
    unsafe {
        let himc = ImmCreateContext();
        assert_eq!(ImmSetOpenStatus(himc, TRUE), TRUE);
        let raw = ImmLockIMC(himc) as usize;
        assert_eq!(ImmUnlockIMC(himc), TRUE);
        std::thread::spawn(move || {
            assert_eq!(ImmGetOpenStatus(himc), TRUE);
            assert_eq!(ImmLockIMC(himc) as usize, raw);
            assert_eq!(ImmUnlockIMC(himc), TRUE);
            assert_eq!(ImmSetOpenStatus(himc, FALSE), FALSE);
            assert_eq!(ImmSetStatusWindowPos(himc, &POINT { x: 1, y: 2 }), FALSE);
            assert_eq!(ImmDestroyContext(himc), FALSE);
        })
        .join()
        .unwrap();
        let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(callback));
        assert_eq!(ImmEnumInputContext(0, 0, 0), FALSE);
        assert_eq!(ImmEnumInputContext(0, 0x4200, himc as isize), FALSE);
        assert_eq!(ImmEnumInputContext(u32::MAX, 0x4200, himc as isize), TRUE);
        assert_eq!(ImmGetOpenStatus(himc), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    }
}

#[test]
fn font_status_and_form_initialization_and_unaligned_conversion() {
    unsafe {
        let himc = ImmCreateContext();
        let mut out = [0xcc; 94];
        let dst = out.as_mut_ptr().add(1);
        assert_eq!(ImmGetCompositionFontW(himc, dst), FALSE);
        assert_eq!(ImmGetCompositionFontA(himc, dst), FALSE);
        assert_eq!(ImmGetCompositionWindow(himc, dst), FALSE);
        assert_eq!(ImmGetStatusWindowPos(himc, dst.cast()), FALSE);
        for index in 0..5 {
            assert_eq!(ImmGetCandidateWindow(himc, index, dst), FALSE);
        }
        assert_eq!(out, [0xcc; 94]);
        let pos = POINT { x: -83, y: 0x12345 };
        let mut src = [0u8; 10];
        src.as_mut_ptr().add(1).cast::<POINT>().write_unaligned(pos);
        assert_eq!(
            ImmSetStatusWindowPos(himc, src.as_ptr().add(1).cast()),
            TRUE
        );
        assert_eq!(ImmSetStatusWindowPos(himc, ptr::null()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(ImmGetStatusWindowPos(himc, dst.cast()), TRUE);
        assert_eq!(dst.cast::<POINT>().read_unaligned(), pos);
        assert_eq!((out[0], out[9]), (0xcc, 0xcc));

        let mut font = [0u8; 61];
        font[1..29].fill(0x5a);
        let text = "Text 東京";
        font[29..29 + text.len()].copy_from_slice(text.as_bytes());
        assert_eq!(ImmSetCompositionFontA(himc, font.as_ptr().add(1)), TRUE);
        assert_eq!(ImmGetCompositionFontW(himc, dst), TRUE);
        assert_eq!(&out[1..29], &font[1..29]);
        assert_eq!(read_wide_z(dst.add(28).cast(), 32), text);
        assert_eq!((out[0], out[93]), (0xcc, 0xcc));
        assert_eq!(ImmGetCompositionFontA(himc, dst), TRUE);
        assert_eq!(&out[1..61], &font[1..]);
        let mut long = [0x88; 93];
        long[29..].copy_from_slice(&wide_bytes(&"音".repeat(32)));
        assert_eq!(ImmSetCompositionFontW(himc, long.as_ptr().add(1)), TRUE);
        assert_eq!(ImmGetCompositionFontW(himc, dst), TRUE);
        assert_eq!(&out[1..93], &long[1..]);
        out.fill(0xcc);
        assert_eq!(ImmGetCompositionFontA(himc, dst), TRUE);
        assert_eq!(&out[29..59], "音".repeat(10).as_bytes());
        assert_eq!(&out[59..62], &[0, 0, 0xcc]);
        let input = context(himc);
        assert_eq!(
            input.init & (INIT_STATUSWNDPOS | INIT_LOGFONT),
            INIT_STATUSWNDPOS | INIT_LOGFONT
        );
        assert_eq!(input.status_pos, pos);
        assert_eq!(ImmDestroyContext(himc), TRUE);
    }
}

#[test]
fn composition_offsets_attributes_clauses_and_atomic_changes() {
    unsafe {
        let h = ImmCreateContext();
        let text = "A🐈東京";
        let reading = "ひ";
        assert_eq!(
            ImmSetCompositionStringA(
                h,
                SCS_SETSTR,
                text.as_ptr(),
                text.len() as u32,
                reading.as_ptr(),
                reading.len() as u32
            ),
            TRUE
        );
        let a = |index| ImmGetCompositionStringA(h, index, ptr::null_mut(), 0);
        let w = |index| ImmGetCompositionStringW(h, index, ptr::null_mut(), 0);
        assert_eq!((w(GCS_COMPSTR), a(GCS_COMPSTR)), (10, 11));
        assert_eq!((w(GCS_COMPATTR), a(GCS_COMPATTR)), (5, 11));
        assert_eq!((w(GCS_CURSORPOS), a(GCS_CURSORPOS)), (5, 11));
        assert_eq!((w(GCS_COMPREADSTR), a(GCS_COMPREADSTR)), (2, 3));
        assert_eq!(w(GCS_RESULTREADSTR), 0);
        let mut out = [0xcdu8; 20];
        let dst = out.as_mut_ptr().add(1);
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPSTR, dst, 9), 9);
        assert_eq!(&out[1..10], &wide_bytes(text)[..9]);
        assert_eq!(out[10], 0xcd);
        out.fill(0xcd);
        assert_eq!(ImmGetCompositionStringA(h, GCS_COMPSTR, dst, 4), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(&out[..3], &[0xcd, b'A', 0xcd]);
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPATTR, dst, 2), 5);
        assert_eq!(&out[1..4], &[0, 0, 0xcd]);
        assert_eq!(ImmGetCompositionStringA(h, GCS_COMPATTR, dst, 3), 3);
        assert_eq!(&out[1..5], &[0, 0, 0, 0xcd]);
        out.fill(0xcd);
        assert_eq!(ImmGetCompositionStringA(h, GCS_COMPCLAUSE, dst, 7), 4);
        assert_eq!(&out[1..6], &[0, 0, 0, 0, 0xcd]);
        assert_eq!(ImmGetCompositionStringA(h, GCS_COMPCLAUSE, dst, 8), 8);
        assert_eq!(le_u32(&out, 1), Some(0));
        assert_eq!(le_u32(&out, 5), Some(11));
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPCLAUSE, dst, 8), 8);
        assert_eq!(le_u32(&out, 5), Some(5));

        // A malformed reading array cannot partially commit the other edit.
        let target = [3u8; 11];
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_CHANGEATTR, target.as_ptr(), 11, [0u8].as_ptr(), 1),
            FALSE
        );
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPATTR, dst, 5), 5);
        assert_eq!(&out[1..6], &[0; 5]);
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_CHANGEATTR, target.as_ptr(), 11, ptr::null(), 0),
            TRUE
        );
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPATTR, dst, 5), 5);
        assert_eq!(&out[1..6], &[3; 5]);
        let invalid = [0u32, 2, 11]; // inside the four-byte UTF-8 scalar
        assert_eq!(
            ImmSetCompositionStringA(
                h,
                SCS_CHANGECLAUSE,
                invalid.as_ptr().cast(),
                12,
                ptr::null(),
                0
            ),
            FALSE
        );
        let clauses = [0u32, 5, 11];
        assert_eq!(
            ImmSetCompositionStringA(
                h,
                SCS_CHANGECLAUSE,
                clauses.as_ptr().cast(),
                12,
                ptr::null(),
                0
            ),
            TRUE
        );
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPCLAUSE, dst, 12), 12);
        assert_eq!((le_u32(&out, 5), le_u32(&out, 9)), (Some(3), Some(5)));
        assert_eq!(
            ImmSetCompositionStringW(h, 0x10000, ptr::null(), 0, ptr::null(), 0),
            FALSE
        );
        assert_eq!(ImmNotifyIME(h, NI_COMPOSITIONSTR, 0xdead, 0), FALSE);
        assert_eq!(ImmNotifyIME(h, NI_COMPOSITIONSTR, CPS_COMPLETE, 0), TRUE);
        assert_eq!(
            (w(GCS_COMPSTR), w(GCS_COMPREADSTR), w(GCS_CURSORPOS)),
            (0, 0, 0)
        );
        assert_eq!((a(GCS_RESULTSTR), a(GCS_RESULTREADSTR)), (11, 3));
        assert_eq!(ImmGetCompositionStringA(h, GCS_RESULTCLAUSE, dst, 12), 12);
        assert_eq!((le_u32(&out, 5), le_u32(&out, 9)), (Some(5), Some(11)));
        assert_eq!(ImmGetCompositionStringA(h, GCS_RESULTREADCLAUSE, dst, 8), 8);
        assert_eq!(le_u32(&out, 5), Some(3));
        let next = [0xcc, b'B', 0, 0, 0, 0xcd];
        assert_eq!(
            ImmSetCompositionStringW(h, SCS_SETSTR, next.as_ptr().add(1), 4, ptr::null(), 0),
            TRUE
        );
        assert_eq!(w(GCS_COMPSTR), 2);
        assert_eq!(ImmNotifyIME(h, NI_COMPOSITIONSTR, CPS_CANCEL, 0), TRUE);
        assert_eq!((w(GCS_COMPSTR), a(GCS_RESULTSTR)), (0, 11));
        assert_eq!(ImmDestroyContext(h), TRUE);
    }
}

#[test]
fn composition_direct_imcc_edit_and_malformed_offsets() {
    unsafe {
        let h = ImmCreateContext();
        let input = context(h);
        let text = wide_bytes("猫A");
        let mut bytes = vec![0; 105];
        store(&mut bytes, 0, 105);
        store(&mut bytes, 44, 2);
        store(&mut bytes, 48, 101); // a deliberately unaligned UTF-16 payload
        store(&mut bytes, 52, 1);
        store(&mut bytes, 56, 2);
        bytes[101..].copy_from_slice(&text);
        replace_block(input.comp_str, &bytes);
        let mut out = [0x55u8; 7];
        let dst = out.as_mut_ptr().add(1);
        assert_eq!(ImmGetCompositionStringA(h, GCS_COMPSTR, dst, 4), 4);
        assert_eq!(&out[1..5], "猫A".as_bytes());
        assert_eq!(ImmGetCompositionStringA(h, GCS_CURSORPOS, dst, 4), 3);
        assert_eq!(ImmGetCompositionStringA(h, GCS_DELTASTART, dst, 4), 4);
        assert_eq!(
            ImmSetCompositionStringW(h, SCS_SETSTR, bytes.as_ptr(), u32::MAX, ptr::null(), 0),
            FALSE
        );
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_SETSTR, ptr::null(), 99, ptr::null(), 0),
            FALSE
        );
        assert_eq!(
            ImmSetCompositionStringW(h, SCS_SETSTR, bytes.as_ptr(), 3, ptr::null(), 0),
            FALSE
        );
        assert_eq!(ImmGetCompositionStringW(h, GCS_COMPSTR, dst, 4), 4);
        assert_eq!(&out[1..5], text);
        for (slot, bad) in [
            (0, 106),
            (0, 99),
            (44, u32::MAX),
            (48, u32::MAX),
            (48, 102),
            (48, 4),
        ] {
            let mut malformed = bytes.clone();
            store(&mut malformed, slot, bad);
            replace_block(input.comp_str, &malformed);
            out.fill(0x55);
            assert_eq!(
                ImmGetCompositionStringW(h, GCS_COMPSTR, dst, 4),
                IMM_ERROR_GENERAL
            );
            assert_eq!(out, [0x55; 7]);
            assert_eq!(ImmGetIMCCLockCount(input.comp_str as HANDLE), 0);
        }
        assert_eq!(ImmDestroyContext(h), TRUE);
    }
}

fn candidate_fixture() -> Vec<u8> {
    let mut list = vec![0u8; 60];
    store(&mut list, 0, 60);
    store(&mut list, 4, 2);
    store(&mut list, 8, 2);
    store(&mut list, 12, 1);
    store(&mut list, 20, 2);
    store(&mut list, 24, 33);
    store(&mut list, 28, 45);
    list[33..39].copy_from_slice(&wide_bytes("東京\0"));
    list[45..49].copy_from_slice(&wide_bytes("β\0"));
    list
}

fn as_candidate_info(list: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; 145];
    // Only the producer's CANDIDATEINFO header is counted in its dwSize.
    store(&mut data, 0, 144);
    store(&mut data, 4, 1);
    store(&mut data, 8, 145);
    data.extend_from_slice(list);
    data
}

#[test]
fn candidates_count_size_offsets_conversion_and_no_partial_write() {
    unsafe {
        let himc = ImmCreateContext();
        let data = context(himc);
        let mut raw = [0xabu8; 6];
        let count = raw.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(ImmGetCandidateListCountW(himc, count), 144);
        assert_eq!(count.read_unaligned(), 0);
        assert_eq!(ImmGetCandidateListCountA(himc, count), 144);
        assert_eq!(ImmGetCandidateListW(himc, 0, ptr::null_mut(), 0), 0);
        let list = candidate_fixture();
        let info = as_candidate_info(&list);
        replace_block(data.cand_info, &info);
        assert_eq!(ImmGetCandidateListCountW(himc, count), 144);
        assert_eq!(ImmGetCandidateListCountA(himc, count), 186);
        assert_eq!(raw, [0xab, 1, 0, 0, 0, 0xab]);
        assert_eq!(ImmGetCandidateListW(himc, 0, ptr::null_mut(), 0), 60);
        assert_eq!(ImmGetCandidateListA(himc, 0, ptr::null_mut(), 0), 42);
        assert_eq!(ImmGetCandidateListA(himc, 1, ptr::null_mut(), 0), 0);
        let mut out = [0xcdu8; 62];
        let dst = out.as_mut_ptr().add(1);
        assert_eq!(ImmGetCandidateListW(himc, 0, dst, 59), 0);
        assert_eq!(ImmGetCandidateListA(himc, 0, dst, 41), 0);
        assert_eq!(out, [0xcd; 62]);
        assert_eq!(ImmGetCandidateListA(himc, 0, dst, 42), 42);
        assert_eq!(le_u32(&out, 1), Some(42));
        assert_eq!(le_u32(&out, 25), Some(32));
        assert_eq!(le_u32(&out, 29), Some(39));
        assert_eq!(&out[33..43], "東京\0β\0".as_bytes());
        assert_eq!((out[0], out[43]), (0xcd, 0xcd));
        assert_eq!(ImmGetCandidateListW(himc, 0, dst, 60), 60);
        assert_eq!(&out[1..61], list);
        assert_eq!((out[0], out[61]), (0xcd, 0xcd));

        for (slot, bad) in [
            (4, 33),
            (8, 0),
            (8, u32::MAX),
            (145, 61),
            (153, u32::MAX),
            (169, 59),
        ] {
            let mut malformed = info.clone();
            store(&mut malformed, slot, bad);
            replace_block(data.cand_info, &malformed);
            out.fill(0xcd);
            assert_eq!(ImmGetCandidateListA(himc, 0, dst, 60), 0);
            assert_eq!(out, [0xcd; 62]);
            assert_eq!(ImmGetIMCCLockCount(data.cand_info as HANDLE), 0);
        }
        assert_eq!(ImmDestroyContext(himc), TRUE);
    }
}

#[test]
fn repeated_candidate_offsets_share_storage_and_sizing_work() {
    unsafe {
        const COUNT: usize = 4096;
        const UNITS: usize = 32768;
        const PREFIX: usize = 24 + COUNT * 4;
        let himc = ImmCreateContext();
        let input = context(himc);
        let mut list = vec![0u8; PREFIX];
        store(&mut list, 8, COUNT as u32);
        for slot in 0..COUNT {
            store(&mut list, 24 + slot * 4, PREFIX as u32);
        }
        list.extend_from_slice(&wide_bytes(&"X".repeat(UNITS)));
        list.extend_from_slice(&[0, 0]);
        let size = list.len() as u32;
        store(&mut list, 0, size);
        replace_block(input.cand_info, &as_candidate_info(&list));
        let expected = (PREFIX + UNITS + 1) as u32;
        assert_eq!(ImmGetCandidateListW(himc, 0, ptr::null_mut(), 0), size);
        assert_eq!(ImmGetCandidateListA(himc, 0, ptr::null_mut(), 0), expected);
        let mut count = 0;
        assert_eq!(ImmGetCandidateListCountA(himc, &mut count), 144 + expected);
        assert_eq!(count, 1);
        let mut out = vec![0xceu8; expected as usize + 1];
        assert_eq!(
            ImmGetCandidateListA(himc, 0, out.as_mut_ptr(), expected),
            expected
        );
        assert_eq!(le_u32(&out, 0), Some(expected));
        assert_eq!(le_u32(&out, 24), Some(PREFIX as u32));
        assert_eq!(le_u32(&out, PREFIX - 4), Some(PREFIX as u32));
        assert_eq!(&out[out.len() - 3..], &[b'X', 0, 0xce]);
        // Distinct overlapping suffixes cannot trigger unbounded rescanning.
        store(&mut list, 28, (PREFIX + 2) as u32);
        replace_block(input.cand_info, &as_candidate_info(&list));
        assert_eq!(ImmGetCandidateListA(himc, 0, ptr::null_mut(), 0), 0);
        assert_eq!(ImmDestroyContext(himc), TRUE);
    }
}

#[test]
fn guideline_character_and_reverse_conversion_byte_lengths() {
    unsafe {
        let h = ImmCreateContext();
        let input = context(h);
        let mut data = vec![0u8; 33];
        store(&mut data, 4, 3); // GL_LEVEL_WARNING
        store(&mut data, 8, 0x29); // GL_ID_REVERSECONVERSION
        store(&mut data, 12, 2);
        store(&mut data, 16, 29);
        store(&mut data, 20, 60);
        store(&mut data, 24, 33);
        data[29..].copy_from_slice(&wide_bytes("猫A"));
        data.extend_from_slice(&candidate_fixture());
        store(&mut data, 0, 93);
        replace_block(input.guideline, &data);
        assert_eq!(ImmGetGuideLineW(h, 1, ptr::null_mut(), 0), 3);
        assert_eq!(ImmGetGuideLineA(h, 2, ptr::null_mut(), 0), 0x29);
        let mut out = [0x77u8; 62];
        let dst = out.as_mut_ptr().add(1);
        assert_eq!(ImmGetGuideLineW(h, 3, ptr::null_mut(), 0), 4);
        assert_eq!(ImmGetGuideLineW(h, 3, dst.cast(), 3), 0);
        assert_eq!(out, [0x77; 62]);
        assert_eq!(ImmGetGuideLineW(h, 3, dst.cast(), 4), 4);
        assert_eq!(&out[1..5], wide_bytes("猫A"));
        assert_eq!(ImmGetGuideLineA(h, 3, dst, 0), 4);
        assert_eq!(ImmGetGuideLineA(h, 3, dst, 3), 0);
        assert_eq!(&out[1..5], wide_bytes("猫A"));
        assert_eq!(ImmGetGuideLineA(h, 3, dst, 4), 4);
        assert_eq!(&out[1..5], "猫A".as_bytes());
        assert_eq!(out[5], 0x77);
        assert_eq!(ImmGetGuideLineA(h, 4, ptr::null_mut(), 0), 42);
        assert_eq!(ImmGetGuideLineA(h, 4, dst, 42), 42);
        assert_eq!(&out[33..43], "東京\0β\0".as_bytes());
        assert_eq!(ImmGetGuideLineW(h, 4, dst.cast(), 60), 60);
        assert_eq!(&out[1..61], candidate_fixture());
        assert_eq!(out[61], 0x77);
        store(&mut data, 16, u32::MAX);
        replace_block(input.guideline, &data);
        assert_eq!(ImmGetGuideLineW(h, 3, ptr::null_mut(), 0), 0);
        assert_eq!(ImmGetIMCCLockCount(input.guideline as HANDLE), 0);
        assert_eq!(ImmDestroyContext(h), TRUE);
    }
}

#[test]
fn layout_metadata_registry_and_aliases() {
    unsafe {
        let layout = crate::user32::input::GetKeyboardLayout(0);
        assert_eq!(ImmGetProperty(layout, 4), 0x90000);
        assert_eq!(ImmGetProperty(layout, 0xffff_fffc), 0x40000);
        assert_eq!(ImmGetProperty(layout, 0xabcdef), 0);
        assert_eq!(ImmGetProperty(0, 4), 0);
        assert_eq!(ImmGetDescriptionW(layout, ptr::null_mut(), 0), 2);
        assert_eq!(ImmGetDescriptionA(layout, ptr::null_mut(), 0), 2);
        let mut out = [0xccu8; 8];
        let dst = out.as_mut_ptr().add(1);
        assert_eq!(ImmGetDescriptionW(layout, dst.cast(), 0), 2);
        assert_eq!(out, [0xcc; 8]);
        assert_eq!(ImmGetDescriptionW(layout, dst.cast(), 3), 2);
        assert_eq!(&out[1..7], wide_bytes("US\0"));
        assert_eq!(out[7], 0xcc);
        out.fill(0xcc);
        assert_eq!(ImmGetDescriptionA(layout, dst, 2), 1);
        assert_eq!(out, [0xcc, b'U', 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
        assert_eq!(ImmGetDescriptionW(0, dst.cast(), 3), 0);
        // The US keyboard layout has Layout File, but no Ime File value.
        assert_eq!(ImmGetIMEFileNameW(layout, ptr::null_mut(), 0), 0);
        assert_eq!(ImmGetIMEFileNameA(layout, ptr::null_mut(), 0), 0);
        assert_eq!(ImmIsIME(layout), FALSE);
        assert_eq!(ImmIsIME(0), FALSE);
        for (alias, target) in [
            ("ImmDisableIme", ImmDisableIME as *const ()),
            (
                "ImmGetCompositionString",
                ImmGetCompositionStringA as *const (),
            ),
        ] {
            assert_eq!(
                EXTRA_EXPORTS
                    .iter()
                    .find(|e| e.name == alias)
                    .map(|e| e.ptr.0),
                Some(target)
            );
        }
    }
}

#[test]
fn ui_message_classification_and_invalid_queue_preservation() {
    unsafe {
        let null = ptr::null_mut();
        for msg in [0x10d, 0x10e, 0x10f, 0x281, 0x282, 0x284, 0x285, 0x287] {
            assert_eq!(ImmIsUIMessageA(null, msg, 7, 3), TRUE);
            assert_eq!(ImmIsUIMessageW(null, msg, 7, 3), TRUE);
        }
        for msg in [
            0x100, 0x10c, 0x110, 0x200, 0x283, 0x286, 0x288, 0x290, 0x291,
        ] {
            assert_eq!(ImmIsUIMessageA(null, msg, 7, 3), FALSE);
            assert_eq!(ImmIsUIMessageW(null, msg, 7, 3), FALSE);
        }
        assert_eq!(ImmGetVirtualKey(null), 0xe5);
        let h = ImmCreateContext();
        assert_eq!(ImmGenerateMessage(h), TRUE);
        assert_eq!(ImmRequestMessageW(h, 1, 123), 0);
        assert_eq!(ImmRequestMessageA(h, 8, 123), 0);
        let raw = ImmLockIMC(h);
        let msgbuf = raw.add(328).cast::<usize>().read_unaligned();
        replace_block(msgbuf, &[0; 24]);
        raw.cast::<usize>().write_unaligned(0x1fff0001);
        raw.add(320).cast::<u32>().write_unaligned(2);
        assert_eq!(ImmGenerateMessage(h), FALSE);
        assert_eq!(raw.add(320).cast::<u32>().read_unaligned(), 2);
        assert_eq!(ImmGetIMCCLockCount(msgbuf as HANDLE), 0);
        assert_eq!(ImmUnlockIMC(h), TRUE);
        assert_eq!(ImmDestroyContext(h), TRUE);
    }
}

unsafe fn message_window() -> HWND {
    let class = crate::strings::to_wide_z("Static");
    let hwnd = window::CreateWindowExW(
        0,
        class.as_ptr(),
        ptr::null(),
        0,
        0,
        0,
        1,
        1,
        window::HWND_MESSAGE as HWND,
        0,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    assert!(!hwnd.is_null());
    hwnd
}

// Exercise the real USER32 dispatch path with a message-only window. The
// callback reads the context while the caller is still inside IMM32.
#[test]
fn active_window_notifies_requests_and_drains_messages_reentrantly() {
    use crate::user32::{register_typed_host_wndproc, window};
    static CONTEXT: AtomicUsize = AtomicUsize::new(0);
    static SEEN: Mutex<Vec<(u32, usize, isize, u32)>> = Mutex::new(Vec::new());
    unsafe extern "win64" fn wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        if matches!(msg, 0x10d..=0x10f | 0x281..=0x288 | 0x8101 | 0x8102) {
            let h = CONTEXT.load(Ordering::Acquire);
            let input = ImmLockIMC(h);
            let count = if input.is_null() {
                u32::MAX
            } else {
                let count = input.add(320).cast::<u32>().read_unaligned();
                ImmUnlockIMC(h);
                count
            };
            SEEN.lock().unwrap().push((msg, wp, lp, count));
            return if msg == WM_IME_REQUEST {
                0x1_2345_6789
            } else {
                0
            };
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let h = ImmCreateContext();
        CONTEXT.store(h, Ordering::Release);
        SEEN.lock().unwrap().clear();
        let proc = register_typed_host_wndproc(wndproc);
        let old = window::SetWindowLongPtrW(hwnd, -4, proc as isize);
        assert_ne!(old, 0);
        assert_eq!(ImmSetActiveContext(hwnd, h, TRUE), TRUE);
        assert_eq!(context(h).hwnd, hwnd as usize);
        assert_eq!(ImmIsUIMessageA(hwnd, 0x285, 99, -11), TRUE);
        assert_eq!(ImmIsUIMessageW(hwnd, 0x286, 99, -11), FALSE);
        assert_eq!(ImmRequestMessageA(h, 7, -7), 0x1_2345_6789);
        assert_eq!(ImmRequestMessageW(h, 1, -1), 0x1_2345_6789);
        assert_eq!(ImmRequestMessageW(h, 9, -9), 0);
        assert_eq!(ImmSetStatusWindowPos(h, &POINT { x: 1, y: 2 }), TRUE);
        assert_eq!(ImmSetOpenStatus(h, TRUE), TRUE);
        assert_eq!(ImmSetOpenStatus(h, TRUE), TRUE);
        assert_eq!(
            &*SEEN.lock().unwrap(),
            &[
                (WM_IME_SETCONTEXT, 1, 0xc000_000f, 0),
                (0x285, 99, -11, 0),
                (WM_IME_REQUEST, 7, -7, 0),
                (WM_IME_REQUEST, 1, -1, 0),
                (WM_IME_NOTIFY, 0x0c, 0, 0),
                (WM_IME_NOTIFY, 8, 0, 0),
            ]
        );
        SEEN.lock().unwrap().clear();
        let text = "東";
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_SETSTR, text.as_ptr(), 3, ptr::null(), 0),
            TRUE
        );
        assert_eq!(ImmNotifyIME(h, NI_COMPOSITIONSTR, CPS_COMPLETE, 0), TRUE);
        let log = std::mem::take(&mut *SEEN.lock().unwrap());
        assert_eq!(
            log.iter().map(|e| e.0).collect::<Vec<_>>(),
            [0x10d, 0x10f, 0x10f, 0x10e]
        );
        assert_eq!(log[1].1, '東' as usize);
        assert_ne!(log[2].2 & GCS_RESULTSTR as isize, 0);

        let mut queued = [0u8; 48];
        for (index, id, wp, lp) in [(0, 0x8101, 0x1_0000_0001u64, -10i64), (24, 0x8102, 42, -22)] {
            store(&mut queued, index, id);
            queued[index + 8..index + 16].copy_from_slice(&wp.to_le_bytes());
            queued[index + 16..index + 24].copy_from_slice(&lp.to_le_bytes());
        }
        replace_block(context(h).messages, &queued);
        let raw = ImmLockIMC(h);
        raw.add(320).cast::<u32>().write_unaligned(2);
        assert_eq!(ImmUnlockIMC(h), TRUE);
        assert_eq!(ImmGenerateMessage(h), TRUE);
        assert_eq!(context(h).message_count, 0);
        assert_eq!(
            &*SEEN.lock().unwrap(),
            &[(0x8101, 0x1_0000_0001, -10, 1), (0x8102, 42, -22, 0)]
        );
        assert_eq!(ImmGetIMCLockCount(h), 0);
        assert_eq!(ImmGetIMCCLockCount(context(h).messages as HANDLE), 0);
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_SETSTR, b"x".as_ptr(), 1, ptr::null(), 0),
            TRUE
        );
        SEEN.lock().unwrap().clear();
        assert_eq!(ImmSetActiveContext(hwnd, h, FALSE), TRUE);
        assert_eq!(
            &*SEEN.lock().unwrap(),
            &[(0x10e, 0, 0, 0), (WM_IME_SETCONTEXT, 0, 0xc000_000f, 0)]
        );
        assert_eq!(
            ImmGetCompositionStringW(h, GCS_COMPSTR, ptr::null_mut(), 0),
            0
        );
        assert_eq!(
            ImmGetCompositionStringW(h, GCS_RESULTSTR, ptr::null_mut(), 0),
            2
        );
        window::SetWindowLongPtrW(hwnd, -4, old);
        assert_eq!(ImmDestroyContext(h), TRUE);
        CONTEXT.store(0, Ordering::Release);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn associations_respect_children_ignore_disabled_and_window_lifetime() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let class = crate::strings::to_wide_z("Static");
        let create = |parent, style| {
            let hwnd = window::CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                style,
                0,
                0,
                2,
                2,
                parent,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            hwnd
        };
        let current = |hwnd| {
            let h = ImmGetContext(hwnd);
            if h != 0 {
                assert_eq!(ImmReleaseContext(hwnd, h), TRUE);
            }
            h
        };
        let parent = create(window::HWND_MESSAGE as HWND, 0);
        let child = create(parent, 0x4000_0000); // WS_CHILD
        let grandchild = create(child, 0x4000_0000);
        let previously = current(parent);
        let default_child = current(child);
        let default_grandchild = current(grandchild);
        assert_ne!(previously, 0);
        assert_eq!(default_child, previously);
        assert_eq!(default_grandchild, previously);
        let selected = ImmCreateContext();
        assert_eq!(ImmAssociateContextEx(parent, selected, IACE_CHILDREN), TRUE);
        assert_eq!(current(parent), previously);
        assert_eq!(current(child), selected);
        assert_eq!(current(grandchild), selected);
        let late_child = create(parent, 0x4000_0000);
        assert_ne!(current(late_child), selected);
        assert_eq!(ImmAssociateContext(child, 0), selected);
        assert_eq!(
            ImmAssociateContextEx(child, selected, IACE_IGNORENOCONTEXT),
            TRUE
        );
        assert_eq!(current(child), 0);
        assert_eq!(ImmAssociateContextEx(child, usize::MAX, IACE_DEFAULT), TRUE);
        assert_eq!(current(child), default_child);
        assert_eq!(
            ImmAssociateContextEx(child, selected, IACE_CHILDREN | IACE_DEFAULT),
            FALSE
        );
        assert_eq!(current(child), default_child);
        assert_eq!(ImmDestroyContext(default_child), FALSE);
        assert_eq!(window::DestroyWindow(parent), TRUE);
        for hwnd in [
            parent,
            child,
            grandchild,
            late_child,
            0xffff_ffffusize as HWND,
        ] {
            assert_eq!(ImmGetContext(hwnd), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(ImmAssociateContextEx(hwnd, selected, 0), FALSE);
        }
        // Window destruction removes associations, not thread-owned contexts.
        let extra = message_window();
        assert_eq!(current(extra), previously);
        assert_eq!(window::DestroyWindow(extra), TRUE);
        assert_ne!(context(selected).comp_str, 0);
        assert_eq!(ImmDestroyContext(selected), TRUE);
    }
}

#[test]
fn default_context_lives_until_its_owner_exits() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let own = ImmGetContext(hwnd);
        assert_ne!(own, 0);
        let owner_tid = crate::teb::thread_id();
        let (other, child, abandoned) = std::thread::spawn(move || {
            let h = message_window();
            let other = ImmGetContext(h);
            assert_ne!(other, 0);
            assert_ne!(other, own);
            assert_eq!(ImmDisableIME(owner_tid), FALSE);
            assert_eq!(ImmReleaseContext(h, other), TRUE);
            assert_eq!(window::DestroyWindow(h), TRUE);
            let child = context(other).comp_str;
            assert_eq!(ImmDestroyContext(other), FALSE);
            (other, child, ImmCreateContext())
        })
        .join()
        .unwrap();
        assert_ne!(abandoned, 0);
        assert!(ImmLockIMC(other).is_null());
        assert!(ImmLockIMC(abandoned).is_null());
        assert_eq!(memory::GlobalFlags(child as HANDLE), 0x8000);
        assert_eq!(ImmGetContext(hwnd), own);
        assert_eq!(ImmReleaseContext(hwnd, own), TRUE);
        assert_eq!(ImmReleaseContext(hwnd, own), TRUE);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn guest_spans_validate_actual_reads_and_writes_before_mutation() {
    unsafe {
        let h = ImmCreateContext();
        let tiny = crate::heap::alloc(3, false).cast::<u8>();
        assert!(!tiny.is_null());
        ptr::copy_nonoverlapping(b"xyz".as_ptr(), tiny, 3);
        assert_eq!(ImmSetCompositionFontA(h, tiny), FALSE);
        assert_eq!(ImmSetCompositionWindow(h, tiny), FALSE);
        assert_eq!(ImmSetCandidateWindow(h, tiny), FALSE);
        assert_eq!(ImmSetStatusWindowPos(h, tiny.cast()), FALSE);
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_SETSTR, tiny, 4, ptr::null(), 0),
            FALSE
        );
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_SETSTR, tiny, 3, ptr::null(), 0),
            TRUE
        );
        assert_eq!(
            ImmGetCompositionStringW(h, GCS_COMPSTR, tiny, 6),
            IMM_ERROR_GENERAL
        );
        assert_eq!(ImmGetCandidateListCountW(h, tiny.cast()), 0);
        assert_eq!(
            ImmGetDescriptionW(crate::user32::input::GetKeyboardLayout(0), tiny.cast(), 3),
            0
        );
        assert_eq!(ImmSetConversionStatus(h, 1, 2), TRUE);
        let mut mode = 0xfeedface;
        assert_eq!(ImmGetConversionStatus(h, &mut mode, tiny.cast()), FALSE);
        assert_eq!(mode, 0xfeedface);
        assert_eq!(tiny.cast::<[u8; 3]>().read_unaligned(), *b"xyz");
        let wrapped = (usize::MAX - 1) as *mut u8;
        assert_eq!(
            ImmSetCompositionStringW(h, SCS_SETSTR, wrapped, 4, ptr::null(), 0),
            FALSE
        );
        assert_eq!(
            ImmGetCompositionStringA(h, GCS_COMPSTR, wrapped, 3),
            IMM_ERROR_GENERAL
        );
        assert_eq!(ImmGetCompositionStringA(h, GCS_COMPSTR, tiny, u32::MAX), 3);
        assert_eq!(tiny.cast::<[u8; 3]>().read_unaligned(), *b"xyz");
        assert!(crate::heap::free(tiny.cast()));
        assert_eq!(ImmDestroyContext(h), TRUE);
    }
}

#[test]
fn clauses_move_only_one_target_boundary_and_preserve_other_attributes() {
    unsafe {
        let h = ImmCreateContext();
        assert_eq!(
            ImmSetCompositionStringA(h, SCS_SETSTR, b"abcdef".as_ptr(), 6, ptr::null(), 0),
            TRUE
        );
        let change = |offsets: &[u32]| {
            ImmSetCompositionStringW(
                h,
                SCS_CHANGECLAUSE,
                offsets.as_ptr().cast(),
                std::mem::size_of_val(offsets) as u32,
                ptr::null(),
                0,
            )
        };
        let attrs = |bytes: &[u8]| {
            ImmSetCompositionStringW(
                h,
                SCS_CHANGEATTR,
                bytes.as_ptr(),
                bytes.len() as u32,
                ptr::null(),
                0,
            )
        };
        assert_eq!(change(&[0, 2, 6]), FALSE); // no target
        assert_eq!(attrs(&[3; 6]), TRUE);
        assert_eq!(change(&[0, 2, 6]), TRUE);
        assert_eq!(change(&[0, 2, 4, 6]), TRUE);
        assert_eq!(attrs(&[3, 3, 0, 0, 2, 2]), TRUE);
        assert_eq!(change(&[0, 2, 5, 6]), FALSE); // two non-target clauses
        assert_eq!(change(&[0, 3, 5, 6]), FALSE); // two changed boundaries
        assert_eq!(change(&[0, 2, 2, 6]), FALSE);
        assert_eq!(change(&[0, 3, 4, 6]), TRUE);
        let mut out = [0xffu8; 6];
        assert_eq!(
            ImmGetCompositionStringW(h, GCS_COMPATTR, out.as_mut_ptr(), 6),
            6
        );
        assert_eq!(out, [3, 3, 3, 0, 2, 2]);
        assert_eq!(change(&[0, 4, 6]), TRUE);
        assert_eq!(
            ImmGetCompositionStringW(h, GCS_COMPATTR, out.as_mut_ptr(), 6),
            6
        );
        assert_eq!(out, [3, 3, 3, 3, 2, 2]);
        assert_eq!(ImmDestroyContext(h), TRUE);
    }
}

#[test]
fn imm_distinct_contexts_window_association_and_state() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd1 = message_window();
        let hwnd2 = message_window();

        let c1 = ImmCreateContext();
        let c2 = ImmCreateContext();
        assert_ne!(c1, 0);
        assert_ne!(c2, 0);
        assert_ne!(c1, c2);

        // Windows on one thread share the default and can be individually reassociated.
        let d1 = ImmGetContext(hwnd1);
        let d2 = ImmGetContext(hwnd2);
        assert_ne!(d1, 0);
        assert_ne!(d2, 0);
        assert_eq!(d1, d2);
        assert_eq!(ImmReleaseContext(hwnd1, d1), TRUE);
        assert_eq!(ImmReleaseContext(hwnd2, d2), TRUE);

        // Associate c1 with hwnd1, then disable with 0, then restore default.
        let prev = ImmAssociateContext(hwnd1, c1);
        assert_eq!(prev, d1);
        assert_eq!(ImmGetContext(hwnd1), c1);
        assert_eq!(ImmReleaseContext(hwnd1, c1), TRUE);
        assert_eq!(ImmAssociateContext(hwnd2, c2), d2);
        assert_eq!(ImmGetContext(hwnd2), c2);
        assert_eq!(ImmReleaseContext(hwnd2, c2), TRUE);
        assert_eq!(ImmAssociateContextEx(hwnd2, 0, IACE_DEFAULT), TRUE);

        assert_eq!(ImmAssociateContext(hwnd1, 0), c1);
        assert_eq!(ImmGetContext(hwnd1), 0);
        assert_eq!(ImmAssociateContextEx(hwnd1, 0, IACE_DEFAULT), TRUE);
        assert_eq!(ImmGetContext(hwnd1), d1);
        assert_eq!(ImmReleaseContext(hwnd1, d1), TRUE);

        // Open & conversion/sentence status are isolated per context.
        assert_eq!(ImmGetOpenStatus(c1), FALSE);
        assert_eq!(ImmSetOpenStatus(c1, TRUE), TRUE);
        assert_eq!(ImmGetOpenStatus(c1), TRUE);
        assert_eq!(ImmGetOpenStatus(c2), FALSE);

        assert_eq!(ImmSetConversionStatus(c1, 0x0001, 0x0008), TRUE);
        let (mut conv, mut sent) = (0u32, 0u32);
        assert_eq!(ImmGetConversionStatus(c1, &mut conv, &mut sent), TRUE);
        assert_eq!((conv, sent), (0x0001, 0x0008));

        // Composition and candidate window structs roundtrip.
        let mut comp_in = [0u8; 28];
        comp_in[0..4].copy_from_slice(&0x0002u32.to_le_bytes()); // CFS_POINT
        comp_in[4..8].copy_from_slice(&120i32.to_le_bytes());
        comp_in[8..12].copy_from_slice(&240i32.to_le_bytes());
        assert_eq!(ImmSetCompositionWindow(c1, comp_in.as_ptr()), TRUE);
        let mut comp_out = [0u8; 28];
        assert_eq!(ImmGetCompositionWindow(c1, comp_out.as_mut_ptr()), TRUE);
        assert_eq!(comp_out, comp_in);

        let mut cand_in = [0u8; 32];
        cand_in[0..4].copy_from_slice(&2u32.to_le_bytes()); // dwIndex = 2
        cand_in[4..8].copy_from_slice(&0x0040u32.to_le_bytes()); // CFS_CANDIDATEPOS
        cand_in[8..12].copy_from_slice(&300i32.to_le_bytes());
        assert_eq!(ImmSetCandidateWindow(c1, cand_in.as_ptr()), TRUE);
        let mut cand_out = [0u8; 32];
        assert_eq!(ImmGetCandidateWindow(c1, 2, cand_out.as_mut_ptr()), TRUE);
        assert_eq!(cand_out, cand_in);

        assert_eq!(ImmDestroyContext(c1), TRUE);
        assert_eq!(ImmDestroyContext(c1), FALSE);
        assert_eq!(ImmDestroyContext(c2), TRUE);
        assert_eq!(window::DestroyWindow(hwnd1), TRUE);
        assert_eq!(window::DestroyWindow(hwnd2), TRUE);
    }
}

#[test]
fn imm_composition_string_w_and_a_and_complete() {
    unsafe {
        let ctx = ImmCreateContext();
        let text_w: Vec<u16> = "東京".encode_utf16().collect();
        let text_bytes: Vec<u8> = text_w.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(
            ImmSetCompositionStringW(
                ctx,
                0x0009,
                text_bytes.as_ptr(),
                text_bytes.len() as u32,
                std::ptr::null(),
                0,
            ),
            TRUE
        );

        // Query byte length in W and A.
        assert_eq!(
            ImmGetCompositionStringW(ctx, GCS_COMPSTR, std::ptr::null_mut(), 0),
            4
        );
        assert_eq!(
            ImmGetCompositionStringW(ctx, GCS_CURSORPOS, std::ptr::null_mut(), 0),
            2
        );
        let mut out_w = [0u8; 4];
        assert_eq!(
            ImmGetCompositionStringW(ctx, GCS_COMPSTR, out_w.as_mut_ptr(), 4),
            4
        );
        assert_eq!(out_w, text_bytes.as_slice());

        let utf8_len = "東京".len() as i32;
        assert_eq!(
            ImmGetCompositionStringA(ctx, GCS_COMPSTR, std::ptr::null_mut(), 0),
            utf8_len
        );
        let mut out_a = vec![0u8; utf8_len as usize];
        assert_eq!(
            ImmGetCompositionStringA(ctx, GCS_COMPSTR, out_a.as_mut_ptr(), utf8_len as u32),
            utf8_len
        );
        assert_eq!(out_a, "東京".as_bytes());

        // CPS_COMPLETE commits composition string into GCS_RESULTSTR and clears GCS_COMPSTR.
        assert_eq!(ImmNotifyIME(ctx, NI_COMPOSITIONSTR, CPS_COMPLETE, 0), TRUE);
        assert_eq!(
            ImmGetCompositionStringW(ctx, GCS_COMPSTR, std::ptr::null_mut(), 0),
            0
        );
        assert_eq!(
            ImmGetCompositionStringW(ctx, GCS_RESULTSTR, std::ptr::null_mut(), 0),
            4
        );

        assert_eq!(ImmDestroyContext(ctx), TRUE);
        assert_eq!(
            ImmGetCompositionStringW(ctx, GCS_RESULTSTR, std::ptr::null_mut(), 0),
            IMM_ERROR_GENERAL
        );
    }
}

#[test]
fn legacy_keyboard_gate_preserves_the_window_context_and_open_status() {
    use crate::user32::misc::{WINNLSEnableIME as toggle, WINNLSGetEnableStatus as status};
    let set: unsafe extern "win64" fn(HWND, BOOL) -> BOOL = toggle;
    let get: unsafe extern "win64" fn(HWND) -> BOOL = status;
    assert_eq!(crate::lookup("user32.dll", "WINNLSEnableIME"), Some(set as *const ()));
    assert_eq!(crate::lookup("user32.dll", "WINNLSGetEnableStatus"), Some(get as *const ()));
    unsafe {
        let a = message_window();
        let b = message_window();
        let h = ImmGetContext(a);
        assert_ne!(h, 0);
        assert_eq!(get(a), TRUE);
        assert_eq!(set(a, FALSE), TRUE);
        assert_eq!(set(a, FALSE), FALSE);
        assert_eq!(get(a), FALSE);
        assert_eq!(get(b), TRUE);
        assert_eq!(ImmGetContext(a), h);
        assert_eq!(ImmSetOpenStatus(h, TRUE), TRUE);
        assert_eq!(set(a, TRUE), FALSE);
        assert_eq!(get(a), TRUE);
        assert_eq!(ImmGetOpenStatus(h), TRUE);
        assert_eq!(ImmReleaseContext(a, h), TRUE);
        assert_eq!(ImmReleaseContext(a, h), TRUE);
        let saved = ImmAssociateContext(a, 0);
        assert_eq!(saved, h);
        assert_eq!(get(a), FALSE);
        assert_eq!(ImmAssociateContext(a, h), 0);
        assert_eq!(get(a), TRUE);
        assert_eq!(set(a, FALSE), TRUE);
        assert_eq!(window::DestroyWindow(a), TRUE);
        assert_eq!(get(a), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        assert_eq!(window::DestroyWindow(b), TRUE);
    }
}
