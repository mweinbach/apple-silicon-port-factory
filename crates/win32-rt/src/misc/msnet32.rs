// Ported from Wine 11.23 dlls/msnet32/ (LGPL-2.1-or-later)
//! `msnet32.dll`: Legacy Win9x 32-bit Microsoft Network Provider ordinal library.
//!
//! Exports ordinal 57 (`MSNET32_57`) and ordinal entries `1..=96` from Wine's
//! `msnet32.spec`, returning `-1` (failure) with `ERROR_NOT_SUPPORTED` since the
//! Win9x MSNET32 provider is not present on modern platforms.

#![allow(non_snake_case)]

use crate::teb::set_last_error;
use crate::types::err::ERROR_NOT_SUPPORTED;
use crate::types::{LONG, LPVOID};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "MSNET32_Unsupported"),
    (2, "MSNET32_Unsupported"),
    (3, "MSNET32_Unsupported"),
    (4, "MSNET32_Unsupported"),
    (5, "MSNET32_Unsupported"),
    (6, "MSNET32_Unsupported"),
    (7, "MSNET32_Unsupported"),
    (8, "MSNET32_Unsupported"),
    (9, "MSNET32_Unsupported"),
    (10, "MSNET32_Unsupported"),
    (11, "MSNET32_Unsupported"),
    (12, "MSNET32_Unsupported"),
    (13, "MSNET32_Unsupported"),
    (14, "MSNET32_Unsupported"),
    (15, "MSNET32_Unsupported"),
    (16, "MSNET32_Unsupported"),
    (17, "MSNET32_Unsupported"),
    (18, "MSNET32_Unsupported"),
    (19, "MSNET32_Unsupported"),
    (20, "MSNET32_Unsupported"),
    (21, "MSNET32_Unsupported"),
    (22, "MSNET32_Unsupported"),
    (23, "MSNET32_Unsupported"),
    (24, "MSNET32_Unsupported"),
    (25, "MSNET32_Unsupported"),
    (26, "MSNET32_Unsupported"),
    (27, "MSNET32_Unsupported"),
    (28, "MSNET32_Unsupported"),
    (29, "MSNET32_Unsupported"),
    (30, "MSNET32_Unsupported"),
    (31, "MSNET32_Unsupported"),
    (32, "MSNET32_Unsupported"),
    (33, "MSNET32_Unsupported"),
    (34, "MSNET32_Unsupported"),
    (35, "MSNET32_Unsupported"),
    (36, "MSNET32_Unsupported"),
    (37, "MSNET32_Unsupported"),
    (38, "MSNET32_Unsupported"),
    (39, "MSNET32_Unsupported"),
    (40, "MSNET32_Unsupported"),
    (41, "MSNET32_Unsupported"),
    (42, "MSNET32_Unsupported"),
    (43, "MSNET32_Unsupported"),
    (44, "MSNET32_Unsupported"),
    (45, "MSNET32_Unsupported"),
    (46, "MSNET32_Unsupported"),
    (47, "MSNET32_Unsupported"),
    (48, "MSNET32_Unsupported"),
    (49, "MSNET32_Unsupported"),
    (50, "MSNET32_Unsupported"),
    (51, "MSNET32_Unsupported"),
    (52, "MSNET32_Unsupported"),
    (53, "MSNET32_Unsupported"),
    (54, "MSNET32_Unsupported"),
    (55, "MSNET32_Unsupported"),
    (56, "MSNET32_Unsupported"),
    (57, "MSNET32_57"),
    (58, "MSNET32_Unsupported"),
    (59, "MSNET32_Unsupported"),
    (60, "MSNET32_Unsupported"),
    (61, "MSNET32_Unsupported"),
    (62, "MSNET32_Unsupported"),
    (63, "MSNET32_Unsupported"),
    (64, "MSNET32_Unsupported"),
    (65, "MSNET32_Unsupported"),
    (66, "MSNET32_Unsupported"),
    (67, "MSNET32_Unsupported"),
    (68, "MSNET32_Unsupported"),
    (69, "MSNET32_Unsupported"),
    (70, "MSNET32_Unsupported"),
    (71, "MSNET32_Unsupported"),
    (72, "MSNET32_Unsupported"),
    (73, "MSNET32_Unsupported"),
    (74, "MSNET32_Unsupported"),
    (75, "MSNET32_Unsupported"),
    (76, "MSNET32_Unsupported"),
    (77, "MSNET32_Unsupported"),
    (78, "MSNET32_Unsupported"),
    (79, "MSNET32_Unsupported"),
    (80, "MSNET32_Unsupported"),
    (81, "MSNET32_Unsupported"),
    (82, "MSNET32_Unsupported"),
    (83, "MSNET32_Unsupported"),
    (84, "MSNET32_Unsupported"),
    (85, "MSNET32_Unsupported"),
    (86, "MSNET32_Unsupported"),
    (87, "MSNET32_Unsupported"),
    (88, "MSNET32_Unsupported"),
    (89, "MSNET32_Unsupported"),
    (90, "MSNET32_Unsupported"),
    (91, "MSNET32_Unsupported"),
    (92, "MSNET32_Unsupported"),
    (93, "MSNET32_Unsupported"),
    (94, "MSNET32_Unsupported"),
    (95, "MSNET32_Unsupported"),
    (96, "MSNET32_Unsupported"),
];

/// Ordinal 57 entry point (ported from Wine `MSNET32_57`).
pub unsafe extern "win64" fn MSNET32_57(
    _a1: LONG,
    _a2: LONG,
    _a3: LPVOID,
    _a4: LONG,
    _a5: LPVOID,
) -> LONG {
    set_last_error(ERROR_NOT_SUPPORTED);
    -1
}

/// Shared honest failure target for legacy Win9x MSNET32 ordinals `1..=96` (other than 57).
pub unsafe extern "win64" fn MSNET32_Unsupported() -> LONG {
    set_last_error(ERROR_NOT_SUPPORTED);
    -1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    #[test]
    fn ordinals_1_through_96_present_in_msnet32_table() {
        assert_eq!(ORDINALS.len(), 96);
        for ord in 1u16..=96 {
            assert!(
                crate::lookup_ordinal("msnet32.dll", ord).is_some(),
                "missing msnet32.dll ordinal #{ord}"
            );
        }
        assert_eq!(
            crate::lookup_ordinal("msnet32.dll", 57),
            crate::lookup("msnet32.dll", "MSNET32_57")
        );
        assert!(crate::lookup_ordinal("msnet32.dll", 97).is_none());
    }

    #[test]
    fn msnet32_57_and_unsupported_return_failure() {
        unsafe {
            assert_eq!(
                MSNET32_57(1, 2, std::ptr::null_mut(), 4, std::ptr::null_mut()),
                -1
            );
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(MSNET32_Unsupported(), -1);
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
        }
    }
}
