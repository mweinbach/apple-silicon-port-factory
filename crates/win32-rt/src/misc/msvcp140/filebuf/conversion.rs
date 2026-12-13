// Adapted from Wine 12.0-rc2 dlls/msvcp90/{ios.c,locale.c}.
// Copyright 2010-2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::msvcp140::locale;
use codecvt::{NOCONV, OK, PARTIAL};
use std::sync::atomic::{AtomicPtr, Ordering};

// As in use_facet, prefer a facet held by the imbued locale. A fallback
// created by _Getcat has a single reference for the lifetime of that DLL.
// Do not share its vtable, code page or refcount layout across versions.
unsafe fn use_facet<const V: u32>(kind: Kind, loc: *const usize) -> *const Facet {
    static CACHE: [[AtomicPtr<Facet>; 3]; 7] =
        [const { [const { AtomicPtr::new(null_mut()) }; 3] }; 7];
    let index = locale::id_value(codecvt::facet_id::<V>(kind));
    let custom = if let Some(old) = base::old(V) {
        old.locale_getfacet(loc, index)
    } else if V < 140 {
        locale::legacy::locale_getfacet(loc, index)
    } else {
        locale::locale_getfacet(loc.cast(), index)
    };
    if !custom.is_null() {
        return custom;
    }
    let dll = match V {
        60 => 0,
        80 => 1,
        90 => 2,
        100 => 3,
        110 => 4,
        120 => 5,
        140 => 6,
        _ => unreachable!(),
    };
    let cache = &CACHE[dll][kind as usize];
    let cached = cache.load(Ordering::Acquire);
    if !cached.is_null() {
        return cached;
    }
    let mut facet = null();
    codecvt::make_facet::<V>(kind, &mut facet, loc.cast());
    if facet.is_null() {
        return null();
    }
    let candidate = facet.cast_mut();
    if V <= 100 {
        write_field(candidate, 8, 1usize);
    } else {
        write_field(candidate, 8, 1u32);
    }
    match cache.compare_exchange(null_mut(), candidate, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => candidate,
        Err(winner) => {
            if V <= 100 {
                locale::legacy::facet100_dtor(candidate);
            } else {
                codecvt::destroy(candidate);
            }
            crate::ucrt::heap::free(candidate.cast());
            winner
        }
    }
}

// Wine's input and homing-sequence buffers hold up to 128 bytes. Also
// bound sequences of partial results from a non-progressing custom facet.
const TEMP: usize = 128;

fn advanced(start: *const u8, next: *const u8, len: usize) -> Option<usize> {
    (next as usize)
        .checked_sub(start as usize)
        .filter(|&n| n <= len)
}

impl View {
    // The VC11 facet base acquired two virtual reference-count methods.
    fn slot(self, old: usize) -> usize {
        old + if self.version >= 110 { 2 } else { 0 }
    }

    pub(super) unsafe fn imbue<const V: u32>(self, loc: *const usize) -> bool {
        let facet = use_facet::<V>(self.kind, loc);
        let Some(noconv) = codecvt::invoke(facet.cast(), self.slot(1), [0; 7]) else {
            return false;
        };
        if V == 60 && !self.retain_vc6_facet(facet, noconv as u8 == 0) {
            return false;
        }
        install_facet::<V>(self.buf, facet, noconv as u8 != 0);
        true
    }

    pub(super) unsafe fn read_converted(self, fp: *mut FILE) -> Option<i32> {
        let mut bytes = [0u8; TEMP];
        let mut unit = 0u16;
        let dest = (&raw mut unit).cast::<u8>();
        let saved = self.get_state();
        let mut used = 0;
        for len in 1..=bytes.len() {
            let byte = stdio::fgetc(fp);
            if byte < 0 {
                return None;
            }
            bytes[len - 1] = byte as u8;
            if self.version == 60 {
                self.set_state(saved);
                used = 0;
            }
            let first = bytes.as_ptr().add(used);
            let mut next = first;
            let mut produced = dest;
            let result = codecvt::invoke(
                self.cvt().cast(),
                self.slot(4),
                [
                    self.state() as usize,
                    first as usize,
                    bytes.as_ptr().add(len) as usize,
                    &raw mut next as usize,
                    dest as usize,
                    dest.add(self.width()) as usize,
                    &raw mut produced as usize,
                ],
            )?;
            match result {
                OK | PARTIAL => {
                    used += advanced(first, next, len - used)?;
                    if produced == dest {
                        continue;
                    }
                    if produced != dest.add(self.width()) {
                        return None;
                    }
                }
                NOCONV => {
                    if len < self.width() {
                        continue;
                    }
                    used = self.width();
                    unit = if self.wide() {
                        u16::from_le_bytes([bytes[0], bytes[1]])
                    } else {
                        bytes[0] as u16
                    };
                }
                _ => return None,
            }
            // Return excess bytes in reverse order so that the first
            // unconsumed byte will be read first on the next call.
            for &extra in bytes[used..len].iter().rev() {
                if stdio::ungetc(extra as i32, fp) < 0 {
                    return None;
                }
            }
            if self.version == 60 && !self.save_vc6_input(saved, &bytes[..used]) {
                return None;
            }
            return Some(unit as i32);
        }
        None
    }

    pub(super) unsafe fn write_converted(self, fp: *mut FILE, ch: i32) -> bool {
        let unit = ch as u16;
        let first = (&raw const unit).cast::<u8>();
        let end = first.add(self.width());
        let mut bytes = [0u8; TEMP];
        for _ in 0..TEMP {
            let mut next = first;
            let dest = bytes.as_mut_ptr();
            let mut produced = dest;
            let result = codecvt::invoke(
                self.cvt().cast(),
                self.slot(5),
                [
                    self.state() as usize,
                    first as usize,
                    end as usize,
                    &raw mut next as usize,
                    dest as usize,
                    dest.add(bytes.len()) as usize,
                    &raw mut produced as usize,
                ],
            );
            match result {
                Some(OK | PARTIAL) => {
                    let Some(n) = advanced(dest, produced, bytes.len()) else {
                        return false;
                    };
                    if (next != first && next != end) || (next == first && n == 0) {
                        return false;
                    }
                    if n > 0 && stdio::fwrite(dest.cast(), 1, n, fp) != n {
                        return false;
                    }
                    if self.version > 60 {
                        write_field(self.buf, self.wrote_offset(), 1u8);
                    }
                    if next == end {
                        return true;
                    }
                    if result == Some(OK) {
                        return false;
                    }
                }
                Some(NOCONV) => return stdio::fwrite(first.cast(), self.width(), 1, fp) == 1,
                _ => return false,
            }
        }
        false
    }

    pub(super) unsafe fn end_write(self) -> bool {
        if self.version == 60
            || read_field::<_, u8>(self.buf, self.wrote_offset()) == 0
            || self.cvt().is_null()
        {
            return true;
        }
        if self.file().is_null() || !self.flush_pending() {
            return false;
        }
        let mut bytes = [0u8; TEMP];
        for _ in 0..TEMP {
            let dest = bytes.as_mut_ptr();
            let mut next = dest;
            let result = codecvt::invoke(
                self.cvt().cast(),
                self.slot(6),
                [
                    self.state() as usize,
                    dest as usize,
                    dest.add(bytes.len()) as usize,
                    &raw mut next as usize,
                    0,
                    0,
                    0,
                ],
            );
            match result {
                Some(OK | PARTIAL) => {
                    let Some(n) = advanced(dest, next, bytes.len()) else {
                        return false;
                    };
                    if n > 0 && stdio::fwrite(dest.cast(), 1, n, self.file()) != n {
                        return false;
                    }
                    if result == Some(PARTIAL) {
                        if n == 0 {
                            return false;
                        }
                        continue;
                    }
                }
                Some(NOCONV) => {}
                _ => return false,
            }
            write_field(self.buf, self.wrote_offset(), 0u8);
            return self.flush_pending();
        }
        false
    }
}
