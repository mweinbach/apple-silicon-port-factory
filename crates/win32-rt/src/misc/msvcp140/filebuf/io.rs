// Adapted from Wine 12.0-rc2 dlls/msvcp90/ios.c.
// Copyright 2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::msvcp140 as mp;
use crate::ucrt::errno;
use std::collections::BTreeMap;
use std::sync::Mutex;

// VC8 and later store one converted putback character in basic_filebuf
// itself, but have no field for its original position and mbstate. The
// number of source bytes cannot be inferred from sizeof(char_type), e.g.
// CP932 mixes one- and two-byte input. Keep a position only while this
// cell can be read or put back. No lock crosses a CRT or guest call.
#[derive(Clone, Copy)]
struct Peek {
    file: usize,
    facet: usize,
    position: i64,
    state: i64,
}

static PEEKS: Mutex<BTreeMap<usize, Peek>> = Mutex::new(BTreeMap::new());

pub(super) fn forget_peek(buf: *mut Buf) -> bool {
    PEEKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(buf as usize))
        .is_some()
}

impl Peek {
    unsafe fn before(view: View, fp: *mut FILE) -> Option<Self> {
        if view.version == 60 || view.cvt().is_null() {
            return None;
        }
        // Reading from a pipe is valid even when it cannot be positioned.
        let saved = errno::get();
        let position = stdio::_ftelli64(fp);
        errno::set(saved);
        Some(Self {
            file: fp as usize,
            facet: view.cvt() as usize,
            position,
            state: view.get_state(),
        })
    }

    unsafe fn matches(self, view: View) -> bool {
        self.file == view.file() as usize && self.facet == view.cvt() as usize
    }

    unsafe fn remember(self, view: View) {
        if self.matches(view) && view.gptr() == view.putback() {
            PEEKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(view.buf as usize, self);
        }
    }

    unsafe fn for_view(view: View) -> Option<Self> {
        let peek = PEEKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(view.buf as usize))
            .copied()?;
        (peek.position >= 0 && peek.matches(view)).then_some(peek)
    }
}

impl View {
    fn eof(self) -> i32 {
        if self.wide() {
            0xffff
        } else {
            -1
        }
    }

    // The streambuf public operations and filebuf's own underflow, sync
    // and _Endwrite all respect guest overrides. The first three methods
    // below are indexed relative to overflow, after any _Lock pair.
    unsafe fn meta(self, relative: usize, arg: i32) -> i32 {
        let vtable: *const Ptr = read_field(self.buf, 0);
        if vtable.is_null() {
            return self.eof();
        }
        let index = relative + if self.version >= 100 { 3 } else { 1 };
        let target = vtable.add(index).read_unaligned().0;
        if target.is_null() {
            return self.eof();
        }
        let ret = crate::call_guest8(
            target as usize,
            self.buf as u64,
            arg as u32 as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        if self.wide() {
            ret as u16 as i32
        } else {
            ret as i32
        }
    }

    pub(super) unsafe fn flush_pending(self) -> bool {
        self.meta(0, self.eof()) != self.eof()
    }

    unsafe fn load(self, address: *const u8) -> i32 {
        if self.wide() {
            address.cast::<u16>().read_unaligned() as i32
        } else {
            address.read_unaligned() as i32
        }
    }

    unsafe fn gptr(self) -> *mut u8 {
        mp::streambuf_gptr(self.cells())
    }

    unsafe fn bump(self, count: i32) {
        if self.wide() {
            mp::streambuf_w_gbump(self.cells().cast(), count);
        } else {
            mp::streambuf_gbump(self.cells(), count);
        }
    }

    unsafe fn put_back(self, ch: i32) -> i32 {
        let fp = self.file();
        if fp.is_null() {
            return self.eof();
        }
        let next = self.gptr();
        let first = mp::streambuf_eback(self.cells());
        if !first.is_null()
            && (next as usize).saturating_sub(first as usize) >= self.width()
            && (ch == self.eof() || self.load(next.sub(self.width())) == ch)
        {
            self.bump(-1);
            return if ch == self.eof() { 0 } else { ch };
        }
        if ch == self.eof() {
            return self.eof();
        }
        if self.cvt().is_null() {
            return if self.wide() {
                stdio::ungetwc(ch as u32, fp) as u16 as i32
            } else {
                stdio::ungetc(ch, fp)
            };
        }
        if self.version == 60 {
            return if self.restore_vc6_input(fp) {
                ch
            } else {
                self.eof()
            };
        }
        // A converted code unit need not map to one file byte. Preserve
        // the decoded character in the object instead of calling ungetc.
        let dest = self.putback();
        if next == dest {
            return self.eof();
        }
        if first == dest {
            forget_peek(self.buf);
        }
        if self.wide() {
            let dest = dest.cast::<u16>();
            dest.write_unaligned(ch as u16);
            mp::streambuf_w_setg(self.cells().cast(), dest, dest, dest.add(1));
        } else {
            dest.write_unaligned(ch as u8);
            mp::streambuf_setg(self.cells(), dest, dest, dest.add(1));
        }
        ch
    }

    unsafe fn reset_putback(self) {
        if self.version > 60 && mp::streambuf_eback(self.cells()) == self.putback() {
            forget_peek(self.buf);
            mp::streambuf_setg(self.cells(), null_mut(), null_mut(), null_mut());
        }
    }

    unsafe fn input(self, consume: bool) -> i32 {
        let fp = self.file();
        if fp.is_null() {
            return self.eof();
        }
        if mp::streambuf_gnavail(self.cells()) > 0 {
            let ch = self.load(self.gptr());
            if consume {
                self.bump(1);
            }
            return ch;
        }
        if !consume {
            let peek = Peek::before(self, fp);
            let ch = self.meta(4, 0); // uflow
            if ch == self.eof() {
                return ch;
            }
            let result = self.meta(1, ch); // pbackfail
            if result != self.eof() {
                if let Some(peek) = peek {
                    peek.remember(self);
                }
            }
            return result;
        }
        self.reset_putback();
        if !self.cvt().is_null() {
            self.read_converted(fp).unwrap_or(self.eof())
        } else if self.wide() {
            stdio::fgetwc(fp) as u16 as i32
        } else {
            stdio::fgetc(fp)
        }
    }

    unsafe fn output(self, ch: i32) -> i32 {
        let fp = self.file();
        if fp.is_null() {
            return self.eof();
        }
        if ch == self.eof() {
            return 0;
        }
        self.reset_putback();
        if !self.cvt().is_null() {
            if self.write_converted(fp, ch) {
                ch
            } else {
                self.eof()
            }
        } else if self.wide() {
            stdio::fputwc(ch as u16, fp) as u16 as i32
        } else {
            stdio::fputc(ch, fp)
        }
    }

    unsafe fn seek(self, mut off: i64, mut origin: i32, mut state: Option<i64>) -> Option<Fpos> {
        let fp = self.file();
        if fp.is_null() || !(0..=2).contains(&origin) || !self.end_write() {
            return None;
        }
        if self.version > 60 && origin == 1 && self.gptr() == self.putback() {
            if let Some(peek) = Peek::for_view(self) {
                if off == 0 {
                    // tellg must not consume the decoded character.
                    return Some([0, peek.position, peek.state]);
                }
                off = peek.position.checked_add(off)?;
                origin = 0;
                state = Some(peek.state);
            } else {
                // Fall back to Wine's width adjustment for a synthetic
                // pbackfail or a stream without a seekable position.
                off = off.checked_sub(self.width() as i64)?;
            }
        }
        if (origin != 1 || off != 0) && stdio::_fseeki64(fp, off, origin) != 0 {
            return None;
        }
        let mut pos = 0i64;
        if stdio::fgetpos(fp, &mut pos) != 0 {
            return None;
        }
        if let Some(new_state) = state {
            self.set_state(new_state);
        }
        self.reset_putback();
        Some([0, pos, self.get_state()])
    }
}

pub(in crate::misc) unsafe extern "win64" fn overflow<const V: u32>(
    this: *mut Buf,
    ch: i32,
) -> i32 {
    View::new::<V, b'D'>(this).output(ch)
}
pub(in crate::misc) unsafe extern "win64" fn pbackfail<const V: u32>(
    this: *mut Buf,
    ch: i32,
) -> i32 {
    View::new::<V, b'D'>(this).put_back(ch)
}
pub(in crate::misc) unsafe extern "win64" fn underflow<const V: u32>(this: *mut Buf) -> i32 {
    View::new::<V, b'D'>(this).input(false)
}
pub(in crate::misc) unsafe extern "win64" fn uflow<const V: u32>(this: *mut Buf) -> i32 {
    View::new::<V, b'D'>(this).input(true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_overflow<const V: u32, const K: u8>(
    this: *mut Buf,
    ch: u16,
) -> u16 {
    View::new::<V, K>(this).output(ch as i32) as u16
}
pub(in crate::misc) unsafe extern "win64" fn wide_pbackfail<const V: u32, const K: u8>(
    this: *mut Buf,
    ch: u16,
) -> u16 {
    View::new::<V, K>(this).put_back(ch as i32) as u16
}
pub(in crate::misc) unsafe extern "win64" fn wide_underflow<const V: u32, const K: u8>(
    this: *mut Buf,
) -> u16 {
    View::new::<V, K>(this).input(false) as u16
}
pub(in crate::misc) unsafe extern "win64" fn wide_uflow<const V: u32, const K: u8>(
    this: *mut Buf,
) -> u16 {
    View::new::<V, K>(this).input(true) as u16
}

// VC14 bypasses per-character dispatch for unconverted char blocks. Keep
// the inherited loops when the get/put areas or a facet need attention.
pub(super) unsafe extern "win64" fn xsgetn(this: *mut Buf, dst: *mut u8, n: i64) -> i64 {
    let view = View::new::<140, b'D'>(this);
    let fp = view.file();
    if fp.is_null() || dst.is_null() || n <= 0 {
        return 0;
    }
    if !view.cvt().is_null() || mp::streambuf_gnavail(this) > 0 {
        return base::char_xsgetn::<140>(this, dst, n);
    }
    stdio::fread(dst.cast(), 1, n as usize, fp) as i64
}

pub(super) unsafe extern "win64" fn xsputn(this: *mut Buf, src: *const u8, n: i64) -> i64 {
    let view = View::new::<140, b'D'>(this);
    let fp = view.file();
    if fp.is_null() || src.is_null() || n <= 0 {
        return 0;
    }
    if !view.cvt().is_null() || mp::streambuf_pnavail(this) > 0 {
        return base::char_xsputn::<140>(this, src, n);
    }
    stdio::fwrite(src.cast(), 1, n as usize, fp) as i64
}

pub(in crate::misc) unsafe extern "win64" fn sync<const V: u32, const K: u8>(
    this: *mut Buf,
) -> i32 {
    let view = View::new::<V, K>(this);
    let fp = view.file();
    if fp.is_null() {
        0
    } else if !view.flush_pending() {
        -1
    } else {
        stdio::fflush(fp)
    }
}

pub(in crate::misc) unsafe extern "win64" fn setbuf<const V: u32, const K: u8>(
    this: *mut Buf,
    data: *mut u8,
    count: i64,
) -> *mut Buf {
    let view = View::new::<V, K>(this);
    let fp = view.file();
    let Some(bytes) = usize::try_from(count)
        .ok()
        .and_then(|n| n.checked_mul(view.width()))
    else {
        return null_mut();
    };
    let mode = if data.is_null() && count == 0 { 4 } else { 0 };
    if fp.is_null() || stdio::setvbuf(fp, data, mode, bytes) != 0 {
        return null_mut();
    }
    let owned = read_field::<_, u8>(this, view.offsets().close) != 0;
    view.attach(fp, owned);
    this
}

pub(in crate::misc) unsafe extern "win64" fn seekoff<const V: u32, const K: u8>(
    this: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: i32,
    _mode: i32,
) -> *mut Fpos {
    if !out.is_null() {
        let value = View::new::<V, K>(this).seek(off, way, None);
        out.write_unaligned(value.unwrap_or([-1, 0, 0]));
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn seekpos<const V: u32, const K: u8>(
    this: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    _mode: i32,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    // fpos is a 24-byte by-value argument, passed indirectly on Win64.
    // Pre-VC14 only four bytes at +16 are initialized. Ignore tail padding.
    let value = if pos.is_null() {
        None
    } else {
        let off: i64 = read_field(pos, 0);
        let base: i64 = read_field(pos, 8);
        let state = if V >= 140 {
            read_field(pos, 16)
        } else {
            read_field::<_, u32>(pos, 16) as i64
        };
        base.checked_add(off)
            .and_then(|offset| View::new::<V, K>(this).seek(offset, 0, Some(state)))
    };
    out.write_unaligned(value.unwrap_or([-1, 0, 0]));
    out
}
