//! Writable `std::locale::id` objects for the four UTF conversion facets.
//! `msvcp140` assigns each size_t a number on first use.

// Adapted from Wine 12.0-rc2, dlls/msvcp140_codecvt_ids/{main.c,msvcp140_codecvt_ids.spec}.
// Copyright (C) 2023 Mohamad Al-Jaf. LGPL-2.1-or-later.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use crate::{Export, Ptr};
use std::cell::UnsafeCell;

pub static ORDINALS: &[(u16, &str)] = &[];

#[repr(transparent)]
pub struct LocaleId(UnsafeCell<usize>);
// Mutation is performed by the CRT locale machinery through the exported address.
unsafe impl Sync for LocaleId {}

pub static CODECVT_U16_CHAR_ID: LocaleId = LocaleId(UnsafeCell::new(0));
pub static CODECVT_U16_U8_ID: LocaleId = LocaleId(UnsafeCell::new(0));
pub static CODECVT_U32_CHAR_ID: LocaleId = LocaleId(UnsafeCell::new(0));
pub static CODECVT_U32_U8_ID: LocaleId = LocaleId(UnsafeCell::new(0));

pub static EXTRA_EXPORTS: &[Export] = &[
    Export {
        name: "?id@?$codecvt@_SDU_Mbstatet@@@std@@2V0locale@2@A",
        ptr: Ptr(CODECVT_U16_CHAR_ID.0.get().cast()),
    },
    Export {
        name: "?id@?$codecvt@_S_QU_Mbstatet@@@std@@2V0locale@2@A",
        ptr: Ptr(CODECVT_U16_U8_ID.0.get().cast()),
    },
    Export {
        name: "?id@?$codecvt@_UDU_Mbstatet@@@std@@2V0locale@2@A",
        ptr: Ptr(CODECVT_U32_CHAR_ID.0.get().cast()),
    },
    Export {
        name: "?id@?$codecvt@_U_QU_Mbstatet@@@std@@2V0locale@2@A",
        ptr: Ptr(CODECVT_U32_U8_ID.0.get().cast()),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_independent_codecvt_locale_ids() {
        let entries = [
            ("_SD", &CODECVT_U16_CHAR_ID),
            ("_S_Q", &CODECVT_U16_U8_ID),
            ("_UD", &CODECVT_U32_CHAR_ID),
            ("_U_Q", &CODECVT_U32_U8_ID),
        ];
        assert_eq!(size_of::<LocaleId>(), 8);
        assert_eq!(EXTRA_EXPORTS.len(), entries.len());
        for (index, (types, id)) in entries.iter().enumerate() {
            let name = format!("?id@?$codecvt@{types}U_Mbstatet@@@std@@2V0locale@2@A");
            let slot = crate::lookup("msvcp140_codecvt_ids.dll", &name).unwrap();
            assert_eq!(slot, id.0.get().cast_const().cast());
            assert!(entries[..index]
                .iter()
                .all(|(_, prev)| prev.0.get() != id.0.get()));
        }
        assert!(crate::lookup(
            "msvcp140_codecvt_ids.dll",
            "?id@?$codecvt@DDU_Mbstatet@@@std@@2V0locale@2@A"
        )
        .is_none());
    }
}
