// Wine 12.0-rc2 dlls/msvcp90/{ios.c,msvcp90.h} and VC6/8/9 .spec ABI.
// Copyright 2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::ucrt::errno;

fn odd<T>(buf: &mut [u64]) -> *mut T {
    assert!(std::mem::size_of_val(buf) > std::mem::size_of::<T>());
    buf.as_mut_ptr().cast::<u8>().wrapping_add(1).cast()
}

unsafe fn load<T: Copy>(v: u32, prefix: &str, ty: &str, suffix: &str) -> T {
    let dll = format!("msvcp{v}.dll");
    let name = format!("{prefix}?$basic_filebuf@{ty}U?$char_traits@{ty}@std@@@std@@{suffix}");
    let addr = crate::lookup(&dll, &name).unwrap_or_else(|| panic!("missing {dll}!{name}"));
    assert!(!addr.is_null());
    assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*const ()>());
    std::mem::transmute_copy(&addr)
}

unsafe fn release(this: *mut Buf) {
    let vtable: *const Ptr = read_field(this, 0);
    let delete: unsafe extern "win64" fn(*mut Buf, u32) -> *mut Buf =
        std::mem::transmute(vtable.read_unaligned().0);
    assert_eq!(delete(this, 0), this);
}

#[test]
fn borrowed_standard_files_and_public_filebuf_layouts() {
    type Ctor = unsafe extern "win64" fn(*mut Buf, *mut FILE) -> *mut Buf;
    type Init = unsafe extern "win64" fn(*mut Buf, *mut FILE, i32);
    type IsOpen = unsafe extern "win64" fn(*const Buf) -> u8;
    type Close = unsafe extern "win64" fn(*mut Buf) -> *mut Buf;
    type Dtor = unsafe extern "win64" fn(*mut Buf);
    unsafe {
        let mut states = std::collections::HashSet::new();
        for v in [60, 80, 90, 100, 110, 120, 140] {
            for wide in [false, true] {
                let mut storage = [u64::MAX; 20];
                let this = odd::<Buf>(&mut storage);
                for fd in 0..3 {
                    init_standard(v, wide, fd, this.cast());
                    let fp = stdio::__acrt_iob_func(fd);
                    let offset = match v {
                        60 => 144,
                        80 | 90 | 100 => 136,
                        _ => 128,
                    };
                    assert_eq!(read_field::<_, *mut FILE>(this, offset), fp);
                    assert_eq!(read_field::<_, u8>(this, offset + 8), 0xff);
                    let locale = base::locale_ptr(v, this);
                    assert!(!locale.is_null());
                    assert_ne!(locale.add(usize::from(v == 140)).read_unaligned(), 0);
                    base::lock(v, this);
                    base::unlock(v, this);
                    release(this);
                    assert_eq!(stdio::_fileno(fp), fd as i32);
                }
            }
            if v > 90 {
                continue;
            }
            for ty in ["D", "G", "_W"] {
                if v == 60 && ty == "_W" {
                    continue;
                }
                let ctor: Ctor = load(v, "??0", ty, "QEAA@PEAU_iobuf@@@Z");
                let is_open: IsOpen = load(v, "?is_open@", ty, "QEBA_NXZ");
                let init: Init = load(v, "?_Init@", ty, "IEAAXPEAU_iobuf@@W4_Initfl@12@@Z");
                let close: Close = load(v, "?close@", ty, "QEAAPEAV12@XZ");
                let dtor: Dtor = load(v, "??1", ty, "UEAA@XZ");
                let table: *const Ptr = load(v, "??_7", ty, "6B@");
                let state: *mut i32 = load(
                    v,
                    "?_Stinit@?1??_Init@",
                    ty,
                    "IEAAXPEAU_iobuf@@W4_Initfl@23@@Z@4HA",
                );
                assert!(states.insert(state));
                let mut storage = [u64::MAX; 20];
                let this = odd::<Buf>(&mut storage);
                assert_eq!(ctor(this, null_mut()), this);
                assert_eq!(read_field::<_, *const Ptr>(this, 0), table);
                assert_eq!(is_open(this), 0);
                assert!(close(this).is_null());
                let state_offset = if v == 60 { 116 } else { 124 };
                assert_eq!(read_field::<_, i32>(this, state_offset), 0);
                let fp = stdio::tmpfile();
                assert!(!fp.is_null());
                let saved = state.read_unaligned();
                state.write_unaligned(0x2345);
                init(this, fp, 1);
                state.write_unaligned(saved);
                assert_eq!(read_field::<_, i32>(this, state_offset), 0x2345);
                assert_eq!(is_open(this), 1);
                assert_eq!(close(this), this);
                assert_eq!(is_open(this), 0);
                assert!(close(this).is_null());
                dtor(this);
                assert_eq!(read_field::<_, u8>(this, size(v)), 0xff);
            }
        }
    }
}

#[test]
fn binary_input_output_peek_putback_and_win64_seek_positions() {
    unsafe {
        let saved = errno::get();
        for v in [60, 80, 90, 100, 110, 120, 140] {
            for wide in [false, true] {
                let fp = stdio::tmpfile();
                assert!(!fp.is_null());
                let mut storage = [u64::MAX; 20];
                let this = odd::<Buf>(&mut storage);
                init_standard(v, wide, 1, this.cast());
                let kind = match (wide, v) {
                    (true, 60) => Kind::Short,
                    (true, _) => Kind::Wide,
                    _ => Kind::Char,
                };
                let view = View {
                    buf: this,
                    version: v,
                    kind,
                };
                view.attach(fp, false);
                let mut bytes = [u64::MAX; 2];
                let data = odd::<u8>(&mut bytes);
                let width = view.width();
                let vals = [0x41u16, if wide { 0x03a9 } else { 0xf7 }, 0x43];
                for (i, &n) in vals.iter().enumerate() {
                    if wide {
                        data.cast::<u16>().add(i).write_unaligned(n);
                    } else {
                        data.add(i).write_unaligned(n as u8);
                    }
                }
                assert_eq!(base::sputn(v, this, data, -1), 0);
                assert_eq!(base::sputn(v, this, data, 3), 3);
                assert_eq!(base::pubsync(v, this), 0);
                assert_eq!(stdio::_ftelli64(fp), (3 * width) as i64);
                let mut position = [u64::MAX; 4];
                let result = odd::<Fpos>(&mut position);
                assert_eq!(base::pubseekoff(v, this, result, 0, 0, 1), result);
                assert_eq!(result.read_unaligned(), [0, 0, 0]);
                assert_eq!(base::input(v, this, wide, false), 0x41);
                assert_eq!(base::input(v, this, wide, true), 0x41);
                assert_eq!(base::input(v, this, wide, true), vals[1] as i32);
                let mut requested = [u64::MAX; 4];
                let target = odd::<Fpos>(&mut requested);
                let state = if v >= 140 { 0x100000042i64 } else { 0x42 };
                target.write_unaligned([width as i64, 0, state]);
                assert_eq!(base::pubseekpos(v, this, result, target, 1), result);
                assert_eq!(result.read_unaligned(), [0, width as i64, state]);
                assert_eq!(base::sgetn(v, this, data, 3 * width, 3), 2);
                assert_eq!(view.load_for_test(data), vals[1]);
                assert_eq!(view.load_for_test(data.add(width)), 0x43);
                assert_eq!(base::input(v, this, wide, true), -1);
                target.write_unaligned([i64::MAX, 1, 0]);
                base::pubseekpos(v, this, result, target, 1);
                assert_eq!(result.read_unaligned(), [-1, 0, 0]);
                base::pubseekoff(v, this, result, 0, 99, 1);
                assert_eq!(result.read_unaligned(), [-1, 0, 0]);
                assert_eq!(read_field::<_, u8>(result, 24), 0xff);
                release(this);
                assert_eq!(stdio::fclose(fp), 0);
            }
        }
        errno::set(saved);
    }
}

impl View {
    unsafe fn load_for_test(self, src: *const u8) -> u16 {
        if self.wide() {
            src.cast::<u16>().read_unaligned()
        } else {
            src.read_unaligned() as u16
        }
    }
}

#[test]
fn converted_peek_tracks_cp932_source_positions_across_tell_and_seek() {
    type Ctor = unsafe extern "win64" fn(*mut Buf, *mut FILE) -> *mut Buf;
    type InitCvt = unsafe extern "win64" fn(*mut Buf, *const Facet);
    unsafe {
        let saved = errno::get();
        for v in [80, 90] {
            let ctor: Ctor = load(v, "??0", "_W", "QEAA@PEAU_iobuf@@@Z");
            let initcvt: InitCvt = load(v, "?_Initcvt@", "_W", "IEAAXPEAV?$codecvt@_WDH@2@@Z");
            let mut facet_storage = [u64::MAX; 4];
            let facet = odd::<Facet>(&mut facet_storage);
            if v == 80 {
                codecvt::legacy_facets::wide_ctor_refs::<80, false>(facet, 1);
            } else {
                codecvt::legacy_facets::wide_ctor_refs::<90, false>(facet, 1);
            }
            write_field(facet, 16, (932u64 << 32) | 0x411);
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let mut storage = [u64::MAX; 20];
            let this = odd::<Buf>(&mut storage);
            assert_eq!(ctor(this, fp), this);
            initcvt(this, facet);
            for ch in [0x3042, 0x41, 0x3043] {
                assert_eq!(base::w_sputc(v, this.cast(), ch), ch);
            }
            let mut position = [u64::MAX; 4];
            let out = odd::<Fpos>(&mut position);
            let seek = |off, way| {
                assert_eq!(base::pubseekoff(v, this, out, off, way, 1), out);
                out.read_unaligned()
            };
            assert_eq!(seek(0, 0), [0, 0, 0]);
            for (ch, start, end) in [(0x3042, 0, 2), (0x41, 2, 3), (0x3043, 3, 5)] {
                for _ in 0..2 {
                    assert_eq!(base::input(v, this, true, false), ch);
                    assert_eq!(seek(0, 1), [0, start, 0]);
                }
                assert_eq!(base::input(v, this, true, true), ch);
                assert_eq!(base::putback(v, this, true, None), ch);
                assert_eq!(seek(0, 1), [0, start, 0]);
                assert_eq!(base::input(v, this, true, true), ch);
                assert_eq!(seek(0, 1), [0, end, 0]);
            }
            assert_eq!(base::input(v, this, true, true), -1);
            assert_eq!(seek(0, 0), [0, 0, 0]);
            assert_eq!(base::input(v, this, true, false), 0x3042);
            assert_eq!(seek(2, 1), [0, 2, 0]);
            assert_eq!(base::input(v, this, true, false), 0x41);
            assert_eq!(seek(i64::MAX, 1), [-1, 0, 0]);
            assert_eq!(seek(0, 1), [0, 2, 0]);
            assert_eq!(seek(1, 1), [0, 3, 0]);
            assert_eq!(base::input(v, this, true, false), 0x3043);
            assert_eq!(seek(-3, 1), [0, 0, 0]);
            assert_eq!(base::input(v, this, true, false), 0x3042);
            initcvt(this, facet);
            assert!(!io::forget_peek(this));
            assert_eq!(base::input(v, this, true, false), 0x41);
            release(this);
            assert!(!io::forget_peek(this));
            assert_eq!(stdio::fclose(fp), 0);

            // A failed position probe on a pipe must not set errno on
            // successful input. A real seek fails without losing putback.
            let mut fds = [-1; 2];
            assert_eq!(
                stdio::_pipe(fds.as_mut_ptr(), 0, stdio::O_BINARY | stdio::O_NOINHERIT),
                0
            );
            assert_eq!(stdio::_write(fds[1], b"\x82\xa0".as_ptr().cast(), 2), 2);
            assert_eq!(stdio::_close(fds[1]), 0);
            let pipe = stdio::_fdopen(fds[0], b"rb\0".as_ptr());
            assert!(!pipe.is_null());
            assert_eq!(ctor(this, pipe), this);
            initcvt(this, facet);
            errno::set(0x4242);
            assert_eq!(base::input(v, this, true, false), 0x3042);
            assert_eq!(errno::get(), 0x4242);
            assert_eq!(seek(0, 1), [-1, 0, 0]);
            assert_eq!(base::input(v, this, true, true), 0x3042);
            assert_eq!(base::input(v, this, true, true), -1);
            release(this);
            assert_eq!(stdio::fclose(pipe), 0);
            crate::misc::msvcp140::locale::legacy::facet100_dtor(facet);
        }
        errno::set(saved);
    }
}

#[test]
fn guest_codecvt_partial_input_and_endwrite_failure() {
    unsafe extern "win64" fn input(
        _this: *const Facet,
        state: *mut u32,
        from: *const u8,
        end: *const u8,
        next: *mut *const u8,
        to: *mut u8,
        limit: *mut u8,
        wrote: *mut *mut u8,
    ) -> i32 {
        if from.wrapping_add(2) != end || to == limit {
            next.write_unaligned(from);
            wrote.write_unaligned(to);
            return codecvt::PARTIAL;
        }
        state.write_unaligned(0xfeed);
        to.write_unaligned(from.add(1).read_unaligned());
        next.write_unaligned(end);
        wrote.write_unaligned(to.add(1));
        codecvt::OK
    }
    unsafe extern "win64" fn output(
        _this: *const Facet,
        _state: *mut u32,
        from: *const u8,
        end: *const u8,
        next: *mut *const u8,
        to: *mut u8,
        _limit: *mut u8,
        wrote: *mut *mut u8,
    ) -> i32 {
        to.write_unaligned(b'#');
        to.add(1).write_unaligned(from.read_unaligned());
        next.write_unaligned(end);
        wrote.write_unaligned(to.add(2));
        codecvt::OK
    }
    unsafe extern "win64" fn shift(
        _this: *const Facet,
        _state: *mut u32,
        to: *mut u8,
        _limit: *mut u8,
        next: *mut *mut u8,
    ) -> i32 {
        to.write_unaligned(b'!');
        next.write_unaligned(to.add(1));
        codecvt::OK
    }
    unsafe extern "win64" fn stuck(
        _this: *const Facet,
        _state: *mut u32,
        to: *mut u8,
        _limit: *mut u8,
        next: *mut *mut u8,
    ) -> i32 {
        next.write_unaligned(to);
        codecvt::PARTIAL
    }
    type Ctor = unsafe extern "win64" fn(*mut Buf, *mut FILE) -> *mut Buf;
    type End = unsafe extern "win64" fn(*mut Buf) -> u8;
    type Close = unsafe extern "win64" fn(*mut Buf) -> *mut Buf;
    type InitCvt = unsafe extern "win64" fn(*mut Buf, *const Facet);
    unsafe {
        let saved = errno::get();
        for v in [80, 90] {
            let ctor: Ctor = load(v, "??0", "D", "QEAA@PEAU_iobuf@@@Z");
            let initcvt: InitCvt = load(v, "?_Initcvt@", "D", "IEAAXPEAV?$codecvt@DDH@2@@Z");
            let end: End = load(v, "?_Endwrite@", "D", "IEAA_NXZ");
            let close: Close = load(v, "?close@", "D", "QEAAPEAV12@XZ");
            let mut table = [Ptr(null()); 8];
            table[1] = Ptr(codecvt::do_false as *const ());
            table[4] = Ptr(input as *const ());
            table[5] = Ptr(output as *const ());
            table[6] = Ptr(shift as *const ());
            let mut facet_storage = [0u64; 3];
            let facet = odd::<Facet>(&mut facet_storage);
            write_field(facet, 0, table.as_ptr());
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let mut storage = [u64::MAX; 20];
            let this = odd::<Buf>(&mut storage);
            assert_eq!(ctor(this, fp), this);
            initcvt(this, facet);
            assert_eq!(base::sputc(v, this, b'x'), b'x' as i32);
            assert_eq!(end(this), 1);
            assert_eq!(end(this), 1);
            assert_eq!(stdio::fseek(fp, 0, 0), 0);
            let mut bytes = [0u8; 4];
            assert_eq!(stdio::fread(bytes.as_mut_ptr().cast(), 1, 4, fp), 3);
            assert_eq!(&bytes, b"#x!\0");
            assert_eq!(stdio::fseek(fp, 0, 0), 0);
            assert_eq!(base::input(v, this, false, false), b'x' as i32);
            let mut pos = [-1; 3];
            base::pubseekoff(v, this, &mut pos, 0, 1, 1);
            assert_eq!(pos, [0, 0, 0]);
            assert_eq!(base::input(v, this, false, true), b'x' as i32);
            base::pubseekoff(v, this, &mut pos, 0, 1, 1);
            assert_eq!(pos, [0, 2, 0xfeed]);
            assert_eq!(stdio::fseek(fp, 0, 2), 0);
            assert_eq!(base::sputc(v, this, b'y'), b'y' as i32);
            table[6] = Ptr(stuck as *const ());
            std::hint::black_box(&table);
            assert_eq!(end(this), 0);
            assert!(close(this).is_null());
            assert_eq!(base::sputc(v, this, b'z'), -1);
            assert_eq!(base::input(v, this, false, true), -1);
            release(this);
        }
        errno::set(saved);
    }
}

#[test]
fn unsigned_short_uses_its_own_vptr_and_vc6_keeps_original_bytes_for_putback() {
    unsafe fn check<const V: u32>() {
        let mut buf = [u64::MAX; 20];
        let this = odd::<Buf>(&mut buf);
        let fp = stdio::tmpfile();
        assert!(!fp.is_null());
        assert_eq!(ctor_file::<V, b'G'>(this, fp), this);
        let table: *const Ptr = read_field(this, 0);
        assert_eq!(table, tables::vtable(V, Kind::Short));
        if V != 60 {
            assert_ne!(table, tables::vtable(V, Kind::Wide));
        } else {
            assert_eq!(read_field::<_, u32>(this, 112), 0);
            assert_eq!(read_field::<_, u32>(this, 116), 0);
            assert_eq!(read_field::<_, usize>(this, 120), 0);
            assert_eq!(read_field::<_, u8>(this, 128), 0);
            assert_ne!(read_field::<_, usize>(this, 136), 0);
            let init: unsafe extern "win64" fn(*mut Buf) = load(60, "?_Initcvt@", "G", "IEAAXXZ");
            init(this);
            assert_ne!(read_field::<_, usize>(this, 120), 0);
        }
        assert_eq!(base::w_sputc(V, this.cast(), 65), 65);
        assert_eq!(base::pubsync(V, this), 0);
        assert_eq!(stdio::_ftelli64(fp), if V == 60 { 1 } else { 2 });
        assert_eq!(stdio::fseek(fp, 0, 0), 0);
        assert_eq!(base::input(V, this, true, false), 65);
        assert_eq!(base::input(V, this, true, true), 65);
        assert_eq!(base::input(V, this, true, true), -1);
        release(this);
        assert_eq!(stdio::fclose(fp), 0);
    }
    unsafe {
        check::<60>();
        check::<80>();
        check::<90>();
        check::<100>();
        check::<110>();
        check::<120>();
        check::<140>();
    }
}

#[derive(Clone, Copy)]
struct Class(u32, &'static str, u8);

impl Class {
    unsafe fn resolve<T: Copy>(self, member: &str, tail: &str) -> T {
        let Self(v, ty, class) = self;
        let class = match class {
            1 => "ifstream",
            2 => "ofstream",
            _ => "fstream",
        };
        let dll = format!("msvcp{v}.dll");
        let symbol = format!("{member}?$basic_{class}@{ty}U?$char_traits@{ty}@std@@@std@@{tail}");
        let addr = crate::lookup(&dll, &symbol).unwrap_or_else(|| panic!("missing {dll}!{symbol}"));
        assert!(!addr.is_null());
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*const ()>());
        std::mem::transmute_copy(&addr)
    }

    unsafe fn buffer(self, this: *const u8) -> *mut Buf {
        let ty = self.1;
        let method: unsafe extern "win64" fn(*const u8) -> *mut Buf = self.resolve(
            "?rdbuf@",
            &format!("QEBAPEAV?$basic_filebuf@{ty}U?$char_traits@{ty}@std@@@2@XZ"),
        );
        method(this)
    }
}

#[test]
fn file_stream_ctor_tables_locale_state_and_adjusted_destructors() {
    use crate::misc::msvcp140::{ios::legacy as ios, ios_rdbuf_get, stream_ios};
    type Ctor = unsafe extern "win64" fn(*mut u8, i32) -> *mut u8;
    type IsOpen = unsafe extern "win64" fn(*const u8) -> u8;
    type Close = unsafe extern "win64" fn(*mut u8);
    type Delete = unsafe extern "win64" fn(*mut u8, u32) -> *mut u8;
    unsafe {
        for v in [60, 80, 90] {
            for ty in ["D", "G", "_W"] {
                if v == 60 && ty == "_W" {
                    continue;
                }
                for (class, offset) in [(1, 16), (2, 8), (3, 24)] {
                    let spec = Class(v, ty, class);
                    let ctor: Ctor = spec.resolve("??0", "QEAA@XZ");
                    let query: IsOpen = spec.resolve("?is_open@", "QEBA_NXZ");
                    let close: Close = spec.resolve("?close@", "QEAAXXZ");
                    let table: *const Ptr = spec.resolve("??_7", "6B@");
                    let mut storage = [u64::MAX; 35];
                    let this = odd::<u8>(&mut storage);
                    assert_eq!(ctor(this, 1), this);
                    let base = stream_ios(this);
                    assert_eq!(
                        base.cast::<u8>(),
                        this.add(offset + if v == 60 { 152 } else { 144 })
                    );
                    assert_eq!(read_field::<_, *const Ptr>(base, 0), table);
                    let buf = spec.buffer(this);
                    assert_eq!(buf.cast::<u8>(), this.add(offset));
                    assert_eq!(ios_rdbuf_get(base), buf);
                    if class == 3 {
                        assert_eq!(base, stream_ios(this.add(16)));
                        for (at, name) in [(0, "istream"), (16, "ostream")] {
                            let vb: *const i32 = spec.resolve(
                                "??_8",
                                &format!("7B?$basic_{name}@{ty}U?$char_traits@{ty}@std@@@1@@"),
                            );
                            assert_eq!(read_field::<_, *const i32>(this, at), vb);
                        }
                    } else {
                        let vb: *const i32 = spec.resolve("??_8", "7B@");
                        assert_eq!(read_field::<_, *const i32>(this, 0), vb);
                    }
                    assert_eq!(query(this), 0);
                    assert_eq!(ios::rdstate(v, base), 0);
                    close(this);
                    assert_eq!(ios::rdstate(v, base), 2);
                    let delete: Delete = std::mem::transmute(table.read_unaligned().0);
                    assert_eq!(delete(base.cast(), 0), this);
                    assert_eq!(read_field::<_, u8>(this, offset + size(v) + 96), 0xff);
                }
            }
        }
    }
}

#[test]
fn file_stream_borrowed_files_and_vc6_stream_copy_do_not_transfer_ownership() {
    type Ctor = unsafe extern "win64" fn(*mut u8, i32) -> *mut u8;
    type FromFile = unsafe extern "win64" fn(*mut u8, *mut FILE, i32) -> *mut u8;
    type CopyCtor = unsafe extern "win64" fn(*mut u8, *const u8, i32) -> *mut u8;
    type Dtor = unsafe extern "win64" fn(*mut u8);
    unsafe {
        for class in [1, 2, 3] {
            for v in [60, 80, 90] {
                let spec = Class(v, "D", class);
                let fp = stdio::tmpfile();
                assert!(!fp.is_null());
                let dtor: Dtor = spec.resolve("??_D", "QEAAXXZ");
                let mut storage = [u64::MAX; 35];
                let this = odd::<u8>(&mut storage);
                if v == 60 {
                    let ctor: Ctor = spec.resolve("??0", "QEAA@XZ");
                    let copy: CopyCtor = spec.resolve("??0", "QEAA@AEBV01@@Z");
                    let mut source = [u64::MAX; 35];
                    let src = odd::<u8>(&mut source);
                    assert_eq!(ctor(src, 1), src);
                    View::new::<60, b'D'>(spec.buffer(src)).attach(fp, false);
                    assert_eq!(copy(this, src, 1), this);
                    dtor(src);
                } else {
                    let ctor: FromFile = spec.resolve("??0", "QEAA@PEAU_iobuf@@@Z");
                    assert_eq!(ctor(this, fp, 1), this);
                }
                assert_eq!(base::sputc(v, spec.buffer(this), b'k'), b'k' as i32);
                dtor(this);
                assert_eq!(stdio::fseek(fp, 0, 0), 0);
                assert_eq!(stdio::fgetc(fp), b'k' as i32);
                assert_eq!(stdio::fclose(fp), 0);
            }
        }
    }
}

#[test]
fn file_stream_named_open_write_read_share_failure_and_implicit_direction() {
    use crate::misc::msvcp140::{ios::legacy as ios, stream_ios};
    use std::ffi::CString;
    type Ctor60 = unsafe extern "win64" fn(*mut u8, *const c_char, i32, i32) -> *mut u8;
    type Ctor = unsafe extern "win64" fn(*mut u8, *const c_char, i32, i32, i32) -> *mut u8;
    type WideCtor = unsafe extern "win64" fn(*mut u8, *const u16, i32, i32, i32) -> *mut u8;
    type OpenShort = unsafe extern "win64" fn(*mut u8, *const c_char, i16);
    type OpenWide = unsafe extern "win64" fn(*mut u8, *const u16, u32);
    type Query = unsafe extern "win64" fn(*const u8) -> u8;
    type Dtor = unsafe extern "win64" fn(*mut u8);
    let saved = errno::get();
    let dir = std::env::temp_dir().join(format!(
        "rt-msvcp-filebuf-{}-{}",
        std::process::id(),
        unsafe { libc::arc4random() }
    ));
    std::fs::create_dir(&dir).unwrap();
    let mount = crate::path::tests::scoped_mount_for_test(r"Q:\MsvcpFile", &dir);
    unsafe {
        for v in [60, 80, 90] {
            let out = Class(v, "D", 2);
            let input = Class(v, "D", 1);
            let mut one = [u64::MAX; 35];
            let mut two = [u64::MAX; 35];
            let a = odd::<u8>(&mut one);
            let b = odd::<u8>(&mut two);
            let path = format!(r"Q:\MsvcpFile\{v}.dat");
            let name = CString::new(&*path).unwrap();
            let mut wide = [u64::MAX; 16];
            let units = odd::<u16>(&mut wide);
            for (i, ch) in path.encode_utf16().chain([0]).enumerate() {
                units.add(i).write_unaligned(ch);
            }
            let opened: Query = out.resolve("?is_open@", "QEBA_NXZ");
            let release_out: Dtor = out.resolve("??_D", "QEAAXXZ");
            let release_in: Dtor = input.resolve("??_D", "QEAAXXZ");
            let reader: Query = input.resolve("?is_open@", "QEBA_NXZ");
            if v == 60 {
                let make: Ctor60 = out.resolve("??0", "QEAA@PEBDH@Z");
                assert_eq!(make(a, name.as_ptr(), 0x20, 1), a);
            } else {
                let make: Ctor = out.resolve("??0", "QEAA@PEBDHH@Z");
                assert_eq!(make(a, name.as_ptr(), 0x20, 0x10, 1), a);
            }
            assert_eq!(opened(a), 1);
            assert_eq!(ios::rdstate(v, stream_ios(a)), 0);
            assert_eq!(base::sputn(v, out.buffer(a), b"ab".as_ptr(), 2), 2);
            if v > 60 {
                let denied: WideCtor = input.resolve("??0", "QEAA@PEBGHH@Z");
                assert_eq!(denied(b, units, 0x20, 0x40, 1), b);
                assert_eq!(reader(b), 0);
                assert_eq!(ios::rdstate(v, stream_ios(b)), 2);
                release_in(b);
            }

            if v == 60 {
                let again: OpenShort = out.resolve("?open@", "QEAAXPEBDF@Z");
                again(a, name.as_ptr(), 0x20);
            } else {
                let again: OpenWide = out.resolve("?open@", "QEAAXPEB_WI@Z");
                again(a, units, 0x20);
            }
            assert_eq!(opened(a), 1);
            assert_eq!(ios::rdstate(v, stream_ios(a)), 2);
            release_out(a);
            assert_eq!(std::fs::read(dir.join(format!("{v}.dat"))).unwrap(), b"ab");
            if v == 60 {
                let make: Ctor60 = input.resolve("??0", "QEAA@PEBDH@Z");
                assert_eq!(make(b, name.as_ptr(), 0x20, 1), b);
            } else {
                let make: WideCtor = input.resolve("??0", "QEAA@PEB_WHH@Z");
                assert_eq!(make(b, units, 0x20, 0x40, 1), b);
            }
            assert_eq!(reader(b), 1);
            assert_eq!(base::input(v, input.buffer(b), false, true), b'a' as i32);
            release_in(b);
        }
    }
    drop(mount);
    std::fs::remove_dir_all(dir).unwrap();
    errno::set(saved);
}

#[test]
fn file_stream_inherited_constructor_preserves_virtual_ios_and_duplex_rtti() {
    use crate::misc::msvcp140::{ios::legacy as ios, stream_ios, BasicIos};
    use crate::misc::vcruntime140::{__RTDynamicCast, __RTtypeid};
    type Ctor = unsafe extern "win64" fn(*mut u8, i32) -> *mut u8;
    type Dtor = unsafe extern "win64" fn(*mut u8);
    unsafe {
        let spec = Class(90, "_W", 3);
        let ctor: Ctor = spec.resolve("??0", "QEAA@XZ");
        let dtor: Dtor = spec.resolve("??_D", "QEAAXXZ");
        let mut storage = [u64::MAX; 38];
        let this = odd::<u8>(&mut storage);
        assert_eq!(ctor(this, 1), this);
        let ios = stream_ios(this).cast::<u8>();
        let table = &streams::W90.duplex;
        let td = __RTtypeid(ios);
        assert_eq!(td, table.descriptor(0));
        for (index, address) in [(0, this), (1, this), (2, this), (3, this.add(16)), (4, ios)] {
            assert_eq!(
                __RTDynamicCast(ios, 0, table.descriptor(4), table.descriptor(index), 0),
                address
            );
        }
        assert!(__RTDynamicCast(
            ios,
            0,
            table.descriptor(4),
            streams::W90.input.descriptor(0),
            0
        )
        .is_null());
        dtor(this);

        let spec = Class(60, "D", 2);
        let ctor: Ctor = spec.resolve("??0", "QEAA@XZ");
        let dtor: Dtor = spec.resolve("??1", "UEAA@XZ");
        storage.fill(u64::MAX);
        let this = odd::<u8>(&mut storage);
        let vb = [0i32, 192];
        write_field(this, 0, vb.as_ptr());
        let base = this.add(192).cast::<BasicIos>();
        ios::basic_ctor(60, base, Kind::Char);
        assert_eq!(ctor(this, 0), this);
        assert_eq!(stream_ios(this), base);
        let loc = ios::raw_locale(60, base);
        let imp = loc.read_unaligned();
        assert_ne!(imp, 0);
        // Ordinary VC6 ofstream destruction uses its declared +160
        // adjustment, even when an enclosing class owns the virtual base.
        dtor(this.add(160));
        assert_eq!(loc.read_unaligned(), imp);
        ios::base_dtor(60, base);
        assert_eq!(read_field::<_, [u8; 32]>(this, 160), [0xff; 32]);
    }
}

#[test]
fn vc6_filebuf_and_fstream_copies_borrow_file_without_double_close() {
    use crate::misc::msvcp140::{ios::legacy as ios, ios_rdbuf_get, stream_ios};
    type BufCtor = unsafe extern "win64" fn(*mut Buf, *mut FILE) -> *mut Buf;
    type BufCopy = unsafe extern "win64" fn(*mut Buf, *const Buf) -> *mut Buf;
    type BufInit = unsafe extern "win64" fn(*mut Buf, *mut FILE, i32);
    type BufIsOpen = unsafe extern "win64" fn(*const Buf) -> u8;
    type BufDtor = unsafe extern "win64" fn(*mut Buf);
    type StreamCtor = unsafe extern "win64" fn(*mut u8, i32) -> *mut u8;
    type StreamAssign = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
    type StreamDtor = unsafe extern "win64" fn(*mut u8);
    unsafe {
        for ty in ["D", "G"] {
            let ctor: BufCtor = load(60, "??0", ty, "QEAA@PEAU_iobuf@@@Z");
            let init: BufInit = load(60, "?_Init@", ty, "IEAAXPEAU_iobuf@@W4_Initfl@12@@Z");
            let copy_ctor: BufCopy = load(60, "??0", ty, "QEAA@AEBV01@@Z");
            let copy_assign: BufCopy = load(60, "??4", ty, "QEAAAEAV01@AEBV01@@Z");
            let is_open: BufIsOpen = load(60, "?is_open@", ty, "QEBA_NXZ");
            let dtor: BufDtor = load(60, "??1", ty, "UEAA@XZ");
            assert!(copy_ctor(null_mut(), null()).is_null());
            assert!(copy_assign(null_mut(), null()).is_null());

            let fp_a = stdio::tmpfile();
            let fp_c = stdio::tmpfile();
            assert!(!fp_a.is_null() && !fp_c.is_null());
            assert_eq!(stdio::fwrite(b"XY".as_ptr().cast(), 1, 2, fp_a), 2);
            assert_eq!(stdio::fflush(fp_a), 0);
            assert_eq!(stdio::fseek(fp_a, 0, 0), 0);

            let mut mem_a = [u64::MAX; 20];
            let mut mem_b = [u64::MAX; 20];
            let mut mem_c = [u64::MAX; 20];
            let a = odd::<Buf>(&mut mem_a);
            let b = odd::<Buf>(&mut mem_b);
            let c = odd::<Buf>(&mut mem_c);
            assert_eq!(ctor(a, null_mut()), a);
            init(a, fp_a, 1);
            assert_eq!(is_open(a), 1);
            assert_eq!(read_field::<_, u8>(a, layout(60).close), 1);

            assert_eq!(copy_ctor(b, a), b);
            assert_eq!(is_open(b), 1);
            assert_eq!(read_field::<_, *mut FILE>(b, layout(60).file), fp_a);
            assert_eq!(read_field::<_, u8>(b, layout(60).close), 0);

            assert_eq!(ctor(c, null_mut()), c);
            init(c, fp_c, 1);
            assert_eq!(copy_assign(c, null()), c);
            assert_eq!(copy_assign(c, c), c);
            // Assigning a into c closes fp_c (owned) and borrows fp_a (non-owning).
            assert_eq!(copy_assign(c, a), c);
            assert_eq!(read_field::<_, *mut FILE>(c, layout(60).file), fp_a);
            assert_eq!(read_field::<_, u8>(c, layout(60).close), 0);
            // Assigning b back into a preserves a's ownership of fp_a.
            assert_eq!(copy_assign(a, b), a);
            assert_eq!(read_field::<_, u8>(a, layout(60).close), 1);

            // Destroy borrows first, then owner closes fp_a exactly once.
            dtor(b);
            dtor(c);
            assert_eq!(stdio::fgetc(fp_a), b'X' as i32);
            dtor(a);

            // basic_{i,o,}fstream copy assignment preserves state and own embedded filebuf.
            for mode in [1u8, 2, 3] {
                let spec = Class(60, ty, mode);
                let sctor: StreamCtor = spec.resolve("??0", "QEAA@XZ");
                let sassign: StreamAssign = spec.resolve("??4", "QEAAAEAV01@AEBV01@@Z");
                let sdtor: StreamDtor = spec.resolve("??_D", "QEAAXXZ");
                assert!(sassign(null_mut(), null()).is_null());

                let mut sa_mem = [u64::MAX; 38];
                let mut sb_mem = [u64::MAX; 38];
                let sa = odd::<u8>(&mut sa_mem);
                let sb = odd::<u8>(&mut sb_mem);
                assert_eq!(sctor(sa, 1), sa);
                assert_eq!(sctor(sb, 1), sb);
                let fp = stdio::tmpfile();
                assert!(!fp.is_null());
                init(spec.buffer(sa), fp, 1);
                ios::set_width(60, stream_ios(sa), 29);
                ios::basic_setstate_reraise(60, stream_ios(sa), 1, 0);

                assert_eq!(sassign(sb, null()), sb);
                assert_eq!(sassign(sb, sb), sb);
                assert_eq!(sassign(sb, sa), sb);
                assert_eq!(ios_rdbuf_get(stream_ios(sb)), spec.buffer(sb));
                assert_eq!(ios::width(60, stream_ios(sb)), 29);
                assert_eq!(ios::rdstate(60, stream_ios(sb)), 1);
                assert_eq!(read_field::<_, *mut FILE>(spec.buffer(sb), layout(60).file), fp);
                assert_eq!(read_field::<_, u8>(spec.buffer(sb), layout(60).close), 0);

                sdtor(sb);
                assert_eq!(read_field::<_, u8>(spec.buffer(sa), layout(60).close), 1);
                sdtor(sa);
            }
        }
    }
}
