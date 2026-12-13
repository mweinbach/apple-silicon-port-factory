// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! MSVC x64 istreambuf_iterator. The 16-byte value is passed indirectly
//! on Win64. Facets operate on a local copy and return it through sret.

use super::{
    locale::{legacy::Old, Kind},
    streambuf, streambuf_sbumpc, streambuf_sgetc, WEOF_U16,
};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(in crate::misc) struct InputIterator {
    pub buffer: *mut c_void,
    pub got: u8,
    // The byte at offset 9 is padding in the two wide specializations.
    pub val: u8,
    pub wide_val: u16,
    pub pad: [u8; 4],
}

const _: () = {
    assert!(size_of::<InputIterator>() == 16);
    assert!(offset_of!(InputIterator, got) == 8);
    assert!(offset_of!(InputIterator, val) == 9);
    assert!(offset_of!(InputIterator, wide_val) == 10);
};

impl InputIterator {
    // The unused value and the padding bytes in an iterator argument may
    // be indeterminate. Only fetch a cached code unit of the actual width.
    pub(super) unsafe fn load(src: *const Self, kind: Kind) -> Self {
        let mut it = Self::default();
        if !src.is_null() {
            it.buffer = ptr::addr_of!((*src).buffer).read_unaligned();
            it.got = ptr::addr_of!((*src).got).read_unaligned();
            if it.got != 0 && !it.buffer.is_null() {
                match kind {
                    Kind::Char => it.val = ptr::addr_of!((*src).val).read_unaligned(),
                    Kind::Wide | Kind::Short => {
                        it.wide_val = ptr::addr_of!((*src).wide_val).read_unaligned()
                    }
                }
            }
        }
        it
    }

    pub(super) unsafe fn peek(&mut self, kind: Kind) -> Option<u16> {
        self.peek_version(None, kind)
    }

    pub(super) unsafe fn advance(&mut self, kind: Kind) {
        self.advance_version(None, kind);
    }

    pub(super) unsafe fn peek_old(&mut self, old: Old, kind: Kind) -> Option<u16> {
        self.peek_version(Some(old), kind)
    }

    pub(super) unsafe fn advance_old(&mut self, old: Old, kind: Kind) {
        self.advance_version(Some(old), kind);
    }

    unsafe fn read(&self, old: Option<Old>, kind: Kind, consume: bool) -> Option<u16> {
        if self.buffer.is_null() {
            return None;
        }
        if let Some(version) = old {
            // VS2005 through VS2010 place a mutex before the get area.
            // VS6 and VS2005/8 also have different underflow/uflow slots.
            let ch = streambuf::legacy::input(
                version as u32,
                self.buffer.cast(),
                kind != Kind::Char,
                consume,
            );
            return (ch != -1).then_some(ch as u16);
        }
        if kind == Kind::Char {
            let ch = if consume {
                streambuf_sbumpc(self.buffer.cast())
            } else {
                streambuf_sgetc(self.buffer.cast())
            };
            (ch != -1).then_some(ch as u16)
        } else {
            let ch = if consume {
                streambuf::w_sbumpc(self.buffer.cast())
            } else {
                streambuf::w_sgetc(self.buffer.cast())
            };
            (ch != WEOF_U16).then_some(ch)
        }
    }

    unsafe fn peek_version(&mut self, old: Option<Old>, kind: Kind) -> Option<u16> {
        if self.buffer.is_null() {
            self.got = 1;
            return None;
        }
        if self.got == 0 {
            self.got = 1;
            let Some(ch) = self.read(old, kind, false) else {
                self.buffer = ptr::null_mut();
                return None;
            };
            match kind {
                Kind::Char => self.val = ch as u8,
                Kind::Wide | Kind::Short => self.wide_val = ch,
            }
        }
        Some(match kind {
            Kind::Char => self.val as u16,
            Kind::Wide | Kind::Short => self.wide_val,
        })
    }

    unsafe fn advance_version(&mut self, old: Option<Old>, kind: Kind) {
        if self.read(old, kind, true).is_none() {
            self.buffer = ptr::null_mut();
            self.got = 1;
        } else {
            self.got = 0;
            // Cache the next character now so the returned iterator also
            // compares equal to the end iterator after the last character.
            self.peek_version(old, kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{write_field, BasicStreambuf};
    use super::*;

    #[test]
    fn cached_peek_does_not_consume_and_advance_detects_eof() {
        unsafe {
            for kind in [Kind::Char, Kind::Wide, Kind::Short] {
                let mut buf = [0u64; 14];
                let stream = buf
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(1)
                    .cast::<BasicStreambuf>();
                let mut data = [0u8, 0xff, b'Z', b'!', 0];
                let mut cursor = data.as_mut_ptr().add(1);
                let mut count = 2i32;
                write_field(stream, offset_of!(BasicStreambuf, ignext), &raw mut cursor);
                write_field(stream, offset_of!(BasicStreambuf, igcount), &raw mut count);
                let mut it = InputIterator {
                    buffer: stream.cast(),
                    ..Default::default()
                };
                let first = if kind == Kind::Char { 0xff } else { 0x5aff };
                assert_eq!(it.peek(kind), Some(first));
                assert_eq!(it.peek(kind), Some(first));
                assert_eq!(count, 2);
                it.advance(kind);
                assert_eq!(
                    it.peek(kind),
                    Some(if kind == Kind::Char { b'Z' } else { b'!' } as u16)
                );
                assert_eq!(count, 1);
                it.advance(kind);
                assert!(it.buffer.is_null());
                assert_eq!(it.got, 1);
                it.advance(kind);
                assert_eq!(it.peek(kind), None);
                assert_eq!(count, 0);
            }
        }
    }

    #[test]
    fn older_streambuf_versions_select_the_correct_get_area() {
        unsafe {
            for old in [Old::V60, Old::V80, Old::V90, Old::V100] {
                let mut buf = [0u64; 15];
                let stream = buf
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(1)
                    .cast::<BasicStreambuf>();
                let shift = if old == Old::V60 { 0 } else { 8 };
                let mut data = [0u8, 0xa9, 0x03, 0x4a, 0x00];
                let mut cursor = data.as_mut_ptr().add(1);
                let mut count = 2i32;
                write_field(
                    stream,
                    shift + offset_of!(BasicStreambuf, ignext),
                    &raw mut cursor,
                );
                write_field(
                    stream,
                    shift + offset_of!(BasicStreambuf, igcount),
                    &raw mut count,
                );
                let mut it = InputIterator {
                    buffer: stream.cast(),
                    ..Default::default()
                };
                assert_eq!(it.peek_old(old, Kind::Short), Some(0x03a9));
                assert_eq!(count, 2);
                it.advance_old(old, Kind::Short);
                assert_eq!(it.peek_old(old, Kind::Short), Some(0x4a));
                it.advance_old(old, Kind::Short);
                assert_eq!(it.peek_old(old, Kind::Short), None);
                assert_eq!(count, 0);
            }
        }
    }
}
