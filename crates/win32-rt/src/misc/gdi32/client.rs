//! Client-owned GDI handle slots used by classic metafile clients.
//! Adapted from Wine 12.0-rc2 include/ntgdi.h, dlls/win32u/gdiobj.c
//! and dlls/gdi32/{metadc,metafile,objects}.c, Copyright 1993 Alexandre
//! Julliard, 1994 David W. Metcalfe and 1996 Niels de Carpentier.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! NtGdiCreateClientObj allocates the typed handle. The caller retains the
//! recording state or metafile bytes. Only a validated Obj::MetaFile can
//! supply a record stream for native playback, and only Obj::Dc can draw.

use super::{objs, Obj, OBJ_METAFILE};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::sync::Mutex;

const NTGDI_OBJ_METAFILE: u32 = 0x260000;
const NTGDI_OBJ_ENHMETAFILE: u32 = 0x460000;
const NTGDI_OBJ_METADC: u32 = 0x660000;
const OBJ_METADC: u32 = 4;

// Reserve generations 1 and 2 for client handles. The normal stock objects,
// window DCs and monotonic GDI allocator occupy different handle ranges.
// Keep the type in bits 16..22 and the slot in bits 0..15. The object table
// serializes allocation and deletion, including the scan on slot wrap.
const SLOTS: usize = u16::MAX as usize;
struct ClientSlots {
    cursor: usize,
    // Only successful allocations advance a slot's generation. A failed
    // search through a full table must not reactivate a stale handle.
    generations: [u64; (SLOTS + 1) / 64],
}

impl ClientSlots {
    const fn new() -> Self {
        Self {
            cursor: 0,
            generations: [0; (SLOTS + 1) / 64],
        }
    }

    fn allocate(&mut self, kind: u32, occupied: impl Fn(usize) -> bool) -> Option<usize> {
        for _ in 0..SLOTS {
            self.cursor = self.cursor % SLOTS + 1;
            let slot = self.cursor;
            if occupied(slot) {
                continue;
            }
            let word = &mut self.generations[slot / 64];
            let bit = 1u64 << (slot % 64);
            let generation = if *word & bit == 0 { 1 } else { 2 };
            *word ^= bit;
            return Some((generation << 24) | kind as usize | slot);
        }
        None
    }
}

// Always acquired after the GDI table lock and released before its mutation.
static CLIENT_SLOTS: Mutex<ClientSlots> = Mutex::new(ClientSlots::new());

pub(crate) fn create_client_object(kind: u32) -> usize {
    let object_type = match kind {
        NTGDI_OBJ_METAFILE => OBJ_METAFILE,
        NTGDI_OBJ_METADC => OBJ_METADC,
        NTGDI_OBJ_ENHMETAFILE => {
            log::warn!("NtGdiCreateClientObj: enhanced metafile client handles are unavailable");
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
    };
    let mut table = objs().lock().unwrap();
    if table.try_reserve(1).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    let handle = CLIENT_SLOTS.lock().unwrap().allocate(kind, |slot| {
        [NTGDI_OBJ_METAFILE, NTGDI_OBJ_METADC].iter().any(|&ty| {
            let index = ty as usize | slot;
            table.contains_key(&(0x0100_0000 | index)) || table.contains_key(&(0x0200_0000 | index))
        })
    });
    let Some(handle) = handle else {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    table.insert(handle, Obj::Client(object_type));
    handle
}

pub(crate) fn delete_client_object(handle: usize) -> BOOL {
    let mut table = objs().lock().unwrap();
    if !matches!(table.get(&handle), Some(Obj::Client(_) | Obj::MetaFile(_))) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let obj = table.remove(&handle);
    drop(table);
    drop(obj);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_slot_generation_only_advances_on_successful_reuse() {
        let mut slots = ClientSlots::new();
        let first = slots.allocate(NTGDI_OBJ_METADC, |_| false).unwrap();
        assert_eq!(slots.allocate(NTGDI_OBJ_METADC, |_| true), None);
        let next = slots
            .allocate(NTGDI_OBJ_METADC, |slot| slot != (first & SLOTS))
            .unwrap();
        assert_ne!(next, first);
        assert_eq!(next & 0x00ff_ffff, first & 0x00ff_ffff);
    }
}
