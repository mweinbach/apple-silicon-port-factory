// Adapted from Wine 12.0-rc2 dlls/msvcp60/{ios.c,msvcp.h}.
// Copyright 2010-2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6 saves both an initial state and the original encoded bytes so a
//! decoded character can be put back on the FILE without re-encoding it.
//! Its extra locale keeps the chosen facet alive across pubimbue calls.

use super::*;
use crate::misc::msvcp140::locale::{
    self,
    legacy::{old, Old::V60},
};
use crate::ucrt::heap;

pub(super) const SAVED: usize = 112;
pub(super) const STRING: usize = 120;
const LOCALE: usize = 136;

fn retained(buf: *mut Buf) -> *mut usize {
    buf.wrapping_byte_add(LOCALE).cast()
}

pub(super) unsafe fn construct(buf: *mut Buf, uninitialized: bool) {
    V60.locale_ctor(retained(buf));
    if !uninitialized {
        write_field(buf, STRING, null_mut::<u8>());
    }
}

pub(super) unsafe fn destroy(buf: *mut Buf) {
    let str: *mut u8 = read_field(buf, STRING);
    if !str.is_null() {
        write_field(buf, STRING, null_mut::<u8>());
        V60.string_dtor(str);
        heap::free(str.cast());
    }
    V60.locale_dtor(retained(buf));
}

pub(super) unsafe fn clone_string(src: *mut u8) -> Result<*mut u8, ()> {
    if src.is_null() {
        return Ok(null_mut());
    }
    let dst = heap::calloc(1, V60.string_size()).cast::<u8>();
    if dst.is_null() {
        return Err(());
    }
    let len = V60.string_len(src);
    if len > 0 {
        let data = V60.string_cstr(src);
        if data.is_null() || V60.string_write(dst, data, len).is_null() {
            V60.string_dtor(dst);
            heap::free(dst.cast());
            return Err(());
        }
    }
    Ok(dst)
}

pub(super) unsafe fn replace_string(buf: *mut Buf, next: *mut u8) {
    let old_str: *mut u8 = read_field(buf, STRING);
    write_field(buf, STRING, next);
    if !old_str.is_null() {
        V60.string_dtor(old_str);
        heap::free(old_str.cast());
    }
}

pub(super) unsafe fn assign_retained_locale(dst: *mut Buf, src: *const Buf) {
    V60.locale_assign(retained(dst), retained(src.cast_mut()));
}

impl View {
    pub(super) unsafe fn retain_vc6_facet(self, facet: *const Facet, converts: bool) -> bool {
        let index = locale::id_value(codecvt::facet_id::<60>(self.kind));
        if old::add_facet::<60>(retained(self.buf), facet.cast_mut(), index, 2).is_null() {
            return false;
        }
        if converts && read_field::<_, *mut u8>(self.buf, STRING).is_null() {
            let str = heap::calloc(1, V60.string_size()).cast::<u8>();
            if str.is_null() {
                return false;
            }
            write_field(self.buf, STRING, str);
        }
        true
    }

    pub(super) unsafe fn save_vc6_input(self, saved: i64, bytes: &[u8]) -> bool {
        let str: *mut u8 = read_field(self.buf, STRING);
        if str.is_null() {
            return false;
        }
        write_field(self.buf, SAVED, saved as u32);
        V60.string_dtor(str);
        !V60.string_write(str, bytes.as_ptr(), bytes.len()).is_null()
    }

    pub(super) unsafe fn restore_vc6_input(self, fp: *mut FILE) -> bool {
        let str: *mut u8 = read_field(self.buf, STRING);
        let len = V60.string_len(str);
        if len == 0 || len > isize::MAX as usize {
            return false;
        }
        let data = V60.string_cstr(str);
        if data.is_null() {
            return false;
        }
        for i in (0..len).rev() {
            if stdio::ungetc(data.add(i).read() as i32, fp) < 0 {
                // Undo any bytes that were successfully pushed.
                for _ in (i + 1)..len {
                    stdio::fgetc(fp);
                }
                return false;
            }
        }
        V60.string_dtor(str);
        self.set_state(read_field::<_, u32>(self.buf, SAVED) as i64);
        true
    }
}
