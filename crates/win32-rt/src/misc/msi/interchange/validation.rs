// SPDX-License-Identifier: LGPL-2.1-or-later
// Transform validation bits from Wine 12.0-rc2 include/msiquery.h and
// dlls/msi/patch.c. Copyright 2004-2005 Aric Stewart and 2011 Hans
// Leidekker for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Shared transform and patch metadata validation.

pub(super) const LANGUAGE: i32 = 1;
pub(super) const PRODUCT: i32 = 2;
pub(super) const PLATFORM: i32 = 4;
pub(super) const MAJOR: i32 = 8;
pub(super) const MINOR: i32 = 16;
pub(super) const UPDATE: i32 = 32;
pub(super) const LESS: i32 = 0x40;
pub(super) const LESS_EQUAL: i32 = 0x80;
pub(super) const EQUAL: i32 = 0x100;
pub(super) const GREATER_EQUAL: i32 = 0x200;
pub(super) const GREATER: i32 = 0x400;
pub(super) const UPGRADE: i32 = 0x800;
pub(super) const RELATIONS: i32 = LESS | LESS_EQUAL | EQUAL | GREATER_EQUAL | GREATER;
pub(super) const VERSION: i32 = MAJOR | MINOR | UPDATE;
pub(super) const VALIDATION: i32 = LANGUAGE | PRODUCT | PLATFORM | VERSION | RELATIONS | UPGRADE;

pub(in crate::misc::msi) fn version(value: &str) -> Option<[u16; 3]> {
    let mut parts = [0; 3];
    for (i, s) in value.split('.').enumerate() {
        if i > 3 || s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // The fourth component, if present, is ignored by Windows Installer.
        if i < 3 {
            parts[i] = s.parse().ok()?;
            if i < 2 && parts[i] > 255 {
                return None;
            }
        }
    }
    Some(parts)
}

pub(super) fn check_version(installed: &[u16; 3], base: &[u16; 3], flags: i32) -> Option<i32> {
    let n = if flags & UPDATE != 0 {
        3
    } else if flags & MINOR != 0 {
        2
    } else if flags & MAJOR != 0 {
        1
    } else {
        3
    };
    let mut selected = flags & RELATIONS;
    if selected == 0 {
        selected = EQUAL;
    }
    let installed = &installed[..n];
    let base = &base[..n];
    let mut mismatch = None;
    for (bit, valid, message) in [
        (LESS, installed < base, 2747),
        (LESS_EQUAL, installed <= base, 2748),
        (EQUAL, installed == base, 2749),
        (GREATER_EQUAL, installed >= base, 2750),
        (GREATER, installed > base, 2751),
    ] {
        if selected & bit != 0 {
            if valid {
                return None;
            }
            mismatch.get_or_insert(message);
        }
    }
    mismatch
}
