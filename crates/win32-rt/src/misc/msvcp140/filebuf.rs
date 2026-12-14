// Adapted from Wine 12.0-rc2 dlls/msvcp60/ios.c, dlls/msvcp90/{ios.c,msvcp90.h} and
// dlls/msvcp{60,80,90}/*.spec.
// Copyright 2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! basic_filebuf over the runtime's CRT FILE objects. A stream constructed
//! around an existing FILE borrows it. Only a successful open transfers
//! ownership to the destructor. close() itself always closes an open FILE.

use super::{
    codecvt, fiopen,
    legacy::exceptions::throw_bad_alloc,
    locale::{legacy::Old, Kind},
    read_field, rtti,
    streambuf::legacy as base,
    write_field, BasicStreambuf as Buf, Facet,
};
use crate::ucrt::stdio::{self, FILE};
use crate::Ptr;
use std::ffi::c_char;
use std::ptr::{null, null_mut};

mod conversion;
pub(in crate::misc) mod streams;
pub(in crate::misc) mod tables;
mod vc6;

pub(super) fn register_static_vtables() {
    tables::register();
    streams::register();
}
type Fpos = [i64; 3];

/// VC6 has a saved state, a conversion string and a second locale.
/// VC8 through VC10 insert a mutex after the streambuf vptr. VC14
/// widens the conversion state without moving the file pointer.
#[derive(Clone, Copy)]
struct Layout {
    cvt: usize,
    state: usize,
    close: usize,
    file: usize,
}

const fn layout(version: u32) -> Layout {
    match version {
        60 => Layout {
            cvt: 104,
            state: 116,
            close: 128,
            file: 144,
        },
        80 | 90 | 100 => Layout {
            cvt: 112,
            state: 124,
            close: 128,
            file: 136,
        },
        110 | 120 => Layout {
            cvt: 104,
            state: 116,
            close: 120,
            file: 128,
        },
        140 => Layout {
            cvt: 104,
            state: 116,
            close: 124,
            file: 128,
        },
        _ => panic!("unsupported filebuf version"),
    }
}

pub(in crate::misc) const fn size(version: u32) -> usize {
    layout(version).file + 8
}

const _: () = {
    assert!(size(60) == 152);
    assert!(size(80) == 144 && size(90) == 144 && size(100) == 144);
    assert!(size(110) == 136 && size(120) == 136 && size(140) == 136);
    assert!(std::mem::size_of::<Buf>() == 104);
};

const fn kind<const K: u8>() -> Kind {
    match K {
        b'D' => Kind::Char,
        b'W' => Kind::Wide,
        b'G' => Kind::Short,
        _ => panic!("unknown filebuf specialization"),
    }
}

// All addresses in these views may come from odd-aligned guest storage.
// A copied view holds no owned state and must re-read mutable guest fields
// after virtual dispatch.
#[derive(Clone, Copy)]
struct View {
    buf: *mut Buf,
    version: u32,
    kind: Kind,
}

impl View {
    fn new<const V: u32, const K: u8>(buf: *mut Buf) -> Self {
        Self {
            buf,
            version: V,
            kind: kind::<K>(),
        }
    }

    fn wide(self) -> bool {
        self.kind != Kind::Char
    }

    fn width(self) -> usize {
        if self.wide() {
            2
        } else {
            1
        }
    }

    fn offsets(self) -> Layout {
        layout(self.version)
    }

    // Only for non-virtual streambuf helpers accessing fields after the
    // vptr. The adjusted address is never passed as a complete object.
    fn cells(self) -> *mut Buf {
        self.buf
            .wrapping_byte_add(self.offsets().cvt - std::mem::size_of::<Buf>())
    }

    fn putback(self) -> *mut u8 {
        debug_assert!(self.version > 60);
        self.buf.cast::<u8>().wrapping_add(self.offsets().cvt + 8)
    }

    fn wrote_offset(self) -> usize {
        debug_assert!(self.version > 60);
        self.offsets().cvt + 8 + self.width()
    }

    fn state(self) -> *mut u8 {
        self.buf.cast::<u8>().wrapping_add(self.offsets().state)
    }

    unsafe fn get_state(self) -> i64 {
        if self.version >= 140 {
            self.state().cast::<i64>().read_unaligned()
        } else {
            self.state().cast::<u32>().read_unaligned() as i64
        }
    }

    unsafe fn set_state(self, value: i64) {
        if self.version >= 140 {
            self.state().cast::<i64>().write_unaligned(value);
        } else {
            self.state().cast::<u32>().write_unaligned(value as u32);
        }
    }

    unsafe fn file(self) -> *mut FILE {
        if self.buf.is_null() {
            null_mut()
        } else {
            read_field(self.buf, self.offsets().file)
        }
    }

    unsafe fn cvt(self) -> *const Facet {
        read_field(self.buf, self.offsets().cvt)
    }

    unsafe fn attach(self, fp: *mut FILE, owned: bool) {
        if self.buf.is_null() {
            return;
        }
        io::forget_peek(self.buf);
        let layout = self.offsets();
        write_field(self.buf, layout.cvt, null::<Facet>());
        let state = tables::initial_state(self.version, self.kind);
        if self.version == 60 {
            write_field(self.buf, vc6::SAVED, state as u32);
        } else {
            write_field(self.buf, self.wrote_offset(), 0u8);
        }
        self.set_state(state);
        write_field(self.buf, layout.close, owned as u8);
        write_field(self.buf, layout.file, fp);
        super::streambuf_init_empty(self.cells());
        if !self.wide() && !fp.is_null() {
            let (mut first, mut next, mut count) = (null_mut(), null_mut(), null_mut());
            if stdio::_get_stream_buffer_pointers(fp, &mut first, &mut next, &mut count) == 0 {
                super::streambuf_init_ptrs(self.cells(), first, next, count, first, next, count);
            }
        }
    }

    unsafe fn close(self) -> *mut Buf {
        let fp = self.file();
        if fp.is_null() {
            return null_mut();
        }
        let ended = self.end_write();
        let closed = stdio::fclose(fp) == 0;
        self.attach(null_mut(), false);
        if ended && closed {
            self.buf
        } else {
            null_mut()
        }
    }

    unsafe fn current_locale(self) -> *const usize {
        base::locale_ptr(self.version, self.buf)
    }
}

unsafe fn construct<const V: u32, const K: u8>(this: *mut Buf, uninitialized: bool) -> *mut Buf {
    if this.is_null() {
        return null_mut();
    }
    let buf = match (V, kind::<K>()) {
        (60, Kind::Char) if uninitialized => base::char_uninitialized::<60>(this, 0),
        (60, Kind::Short) if uninitialized => {
            base::short_uninitialized::<60>(this.cast(), 0).cast()
        }
        (140, Kind::Char) => super::streambuf_ctor(this),
        (140, Kind::Wide) => super::streambuf_w_ctor(this.cast()).cast(),
        (140, Kind::Short) => super::streambuf::short_ctor(this.cast()).cast(),
        (_, Kind::Char) => base::char_ctor::<V>(this),
        (_, Kind::Wide) => base::wide_ctor::<V>(this.cast()).cast(),
        (_, Kind::Short) => base::short_ctor::<V>(this.cast()).cast(),
    };
    if !buf.is_null() {
        write_field(buf, 0, tables::vtable(V, kind::<K>()));
        if V == 60 {
            vc6::construct(buf, uninitialized);
        }
    }
    buf
}

pub(in crate::misc) unsafe extern "win64" fn ctor_file<const V: u32, const K: u8>(
    this: *mut Buf,
    fp: *mut FILE,
) -> *mut Buf {
    let buf = construct::<V, K>(this, false);
    View::new::<V, K>(buf).attach(fp, false);
    buf
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8>(
    this: *mut Buf,
) -> *mut Buf {
    ctor_file::<V, K>(this, null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn uninitialized<const V: u32, const K: u8>(
    this: *mut Buf,
    _tag: i32,
) -> *mut Buf {
    construct::<V, K>(this, true)
}

// VC6 basic_filebuf<D/G> implicitly exports copy construction and copy
// assignment. Copying borrows the underlying FILE* (close = 0, matching
// Wine's VC6 basic_{i,o,}fstream copy constructors) so destroying both
// buffers never double-closes the FILE*, while deep-copying VC6's saved
// multibyte putback string and retaining both VC6 locales.
unsafe fn copy_from60<const K: u8>(dst: *mut Buf, src: *const Buf, replace: bool) -> bool {
    let dst_view = View::new::<60, K>(dst);
    let src_view = View::new::<60, K>(src.cast_mut());
    let src_fp = src_view.file();
    let src_cvt = src_view.cvt();
    let src_saved: u32 = read_field(src, vc6::SAVED);
    let src_state = src_view.get_state();
    let src_str: *mut u8 = read_field(src, vc6::STRING);
    let Ok(new_str) = vc6::clone_string(src_str) else {
        return false;
    };
    let owned = if replace {
        let dst_fp = dst_view.file();
        let dst_owned = read_field::<_, u8>(dst, layout(60).close) != 0;
        if !dst_fp.is_null() && dst_owned && dst_fp != src_fp {
            dst_view.close();
            false
        } else if !dst_fp.is_null() && dst_fp == src_fp {
            dst_owned
        } else {
            false
        }
    } else {
        false
    };
    dst_view.attach(src_fp, owned);
    if !src_cvt.is_null() {
        super::streambuf_init_empty(dst_view.cells());
        write_field(dst, layout(60).cvt, src_cvt);
    }
    write_field(dst, vc6::SAVED, src_saved);
    dst_view.set_state(src_state);
    vc6::replace_string(dst, new_str);
    vc6::assign_retained_locale(dst, src);
    let dst_loc = base::locale_ptr(60, dst);
    let src_loc = base::locale_ptr(60, src.cast_mut());
    if !dst_loc.is_null() && !src_loc.is_null() {
        Old::V60.locale_assign(dst_loc, src_loc);
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn copy60<const K: u8>(
    this: *mut Buf,
    src: *const Buf,
) -> *mut Buf {
    if this.is_null() || src.is_null() {
        return null_mut();
    }
    if std::ptr::eq(this, src) {
        return this;
    }
    let buf = construct::<60, K>(this, false);
    if buf.is_null() {
        return null_mut();
    }
    View::new::<60, K>(buf).attach(null_mut(), false);
    if !copy_from60::<K>(buf, src, false) {
        dtor::<60, K>(buf);
        throw_bad_alloc(60);
    }
    buf
}

pub(in crate::misc) unsafe extern "win64" fn assign60<const K: u8>(
    this: *mut Buf,
    src: *const Buf,
) -> *mut Buf {
    if this.is_null() {
        return null_mut();
    }
    if src.is_null() || std::ptr::eq(this, src) {
        return this;
    }
    if !copy_from60::<K>(this, src, true) {
        throw_bad_alloc(60);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32, const K: u8>(
    this: *mut Buf,
    fp: *mut FILE,
    which: i32,
) {
    if V == 60 && which == 0 && !this.is_null() {
        write_field(this, vc6::STRING, null_mut::<u8>());
    }
    View::new::<V, K>(this).attach(fp, which == 1);
}

pub(in crate::misc) unsafe fn init_standard(
    version: u32,
    wide: bool,
    descriptor: u32,
    this: *mut u8,
) {
    let fp = if descriptor <= 2 {
        stdio::__acrt_iob_func(descriptor)
    } else {
        null_mut()
    };
    let buf = this.cast();
    macro_rules! standard {
        ($v:literal) => {
            if wide {
                ctor_file::<$v, b'W'>(buf, fp)
            } else {
                ctor_file::<$v, b'D'>(buf, fp)
            }
        };
    }
    match version {
        60 if wide => ctor_file::<60, b'G'>(buf, fp),
        60 => ctor_file::<60, b'D'>(buf, fp),
        80 => standard!(80),
        90 => standard!(90),
        100 => standard!(100),
        110 => standard!(110),
        120 => standard!(120),
        140 => standard!(140),
        _ => panic!("unsupported filebuf version"),
    };
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32, const K: u8>(this: *mut Buf) {
    if this.is_null() {
        return;
    }
    let view = View::new::<V, K>(this);
    if !view.file().is_null() && read_field::<_, u8>(this, view.offsets().close) != 0 {
        view.close();
    }
    io::forget_peek(this);
    if V == 60 {
        vc6::destroy(this);
    }
    if V < 140 {
        base::dtor::<V>(this);
    } else if view.wide() {
        super::streambuf_w_dtor(this.cast());
    } else {
        super::streambuf_dtor(this);
    }
}

unsafe extern "win64" fn delete<const V: u32, const K: u8>(this: *mut Buf, flags: u32) -> *mut Buf {
    macro_rules! destroy {
        ($size:literal) => {
            rtti::deleting_dtor(this.cast::<[u8; $size]>(), flags, |p| {
                dtor::<V, K>(p.cast())
            })
            .cast()
        };
    }
    match size(V) {
        152 => destroy!(152),
        144 => destroy!(144),
        136 => destroy!(136),
        _ => unreachable!(),
    }
}

unsafe extern "win64" fn lock<const V: u32>(this: *mut Buf) {
    let fp = View::new::<V, b'D'>(this).file();
    if !fp.is_null() {
        stdio::_lock_file(fp);
    }
}

unsafe extern "win64" fn unlock<const V: u32>(this: *mut Buf) {
    let fp = View::new::<V, b'D'>(this).file();
    if !fp.is_null() {
        stdio::_unlock_file(fp);
    }
}

pub(in crate::misc) unsafe extern "win64" fn is_open<const V: u32>(this: *const Buf) -> u8 {
    (!View::new::<V, b'D'>(this.cast_mut()).file().is_null()) as u8
}

pub(in crate::misc) unsafe extern "win64" fn close<const V: u32, const K: u8>(
    this: *mut Buf,
) -> *mut Buf {
    View::new::<V, K>(this).close()
}

unsafe fn opened<const V: u32, const K: u8>(
    this: *mut Buf,
    open: impl FnOnce() -> *mut FILE,
) -> *mut Buf {
    if this.is_null() || is_open::<V>(this) != 0 {
        return null_mut();
    }
    let fp = open();
    if fp.is_null() {
        return null_mut();
    }
    let view = View::new::<V, K>(this);
    view.attach(fp, true);
    if !view.imbue::<V>(view.current_locale()) {
        view.close();
        return null_mut();
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn open<const V: u32, const K: u8>(
    this: *mut Buf,
    name: *const c_char,
    mode: i32,
    share: i32,
) -> *mut Buf {
    opened::<V, K>(this, || fiopen::narrow(name, mode, share))
}

pub(in crate::misc) unsafe extern "win64" fn open_wide<const V: u32, const K: u8>(
    this: *mut Buf,
    name: *const u16,
    mode: i32,
    share: i32,
) -> *mut Buf {
    opened::<V, K>(this, || fiopen::wide(name, mode, share))
}

pub(in crate::misc) unsafe extern "win64" fn open_mode<const V: u32, const K: u8>(
    this: *mut Buf,
    name: *const c_char,
    mode: i32,
) -> *mut Buf {
    open::<V, K>(this, name, mode, 0x40)
}

pub(in crate::misc) unsafe extern "win64" fn open_wide_mode<const V: u32, const K: u8>(
    this: *mut Buf,
    name: *const u16,
    mode: u32,
) -> *mut Buf {
    open_wide::<V, K>(this, name, mode as i32, 0x40)
}

pub(in crate::misc) unsafe extern "win64" fn open_mode_old<const K: u8>(
    this: *mut Buf,
    name: *const c_char,
    mode: i16,
) -> *mut Buf {
    open_mode::<60, K>(this, name, mode as i32)
}

// Both the VC8/9 _Initcvt entry points and the virtual imbue member
// install the facet after querying always_noconv. A nonconverting facet
// preserves the existing FILE-backed areas unless a converted character
// from the previous facet still owns the get area.
pub(super) unsafe fn install_facet<const V: u32>(
    this: *mut Buf,
    facet: *const Facet,
    noconv: bool,
) {
    let clear_putback = io::forget_peek(this);
    if !noconv || clear_putback {
        base::init_empty::<V>(this);
    }
    let cvt = if noconv { null() } else { facet };
    write_field(this, layout(V).cvt, cvt);
}

pub(in crate::misc) unsafe extern "win64" fn initcvt<const K: u8>(this: *mut Buf) {
    let view = View::new::<60, K>(this);
    if !this.is_null() {
        view.imbue::<60>(view.current_locale());
    }
}

pub(in crate::misc) unsafe extern "win64" fn imbue<const V: u32, const K: u8>(
    this: *mut Buf,
    loc: *const usize,
) {
    if !this.is_null() && !loc.is_null() {
        View::new::<V, K>(this).imbue::<V>(loc);
    }
}

pub(in crate::misc) unsafe extern "win64" fn endwrite<const V: u32, const K: u8>(
    this: *mut Buf,
) -> u8 {
    (!this.is_null() && View::new::<V, K>(this).end_write()) as u8
}

pub(in crate::misc) mod io;

#[cfg(test)]
mod tests;
