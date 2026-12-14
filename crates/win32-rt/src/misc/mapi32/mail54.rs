//! Guest-local MAPI parameter validation (`__ValidateParameters`,
//! `__CPPValidateParameters`, `HrValidateParameters`).
//!
//! Corroborated contracts:
//! - Windows SDK `mapival.h` (`METHODS` 0..=137, `FBadUnknown`, `FBad*`,
//!   `__ValidateParameters`, `__CPPValidateParameters`, `HrValidateParameters`),
//!   `mapidefs.h`, and `mapispi.h`.
//! - Static Win64 ABI evidence from verified Windows 11 `mapi32.dll`:
//!   `__ValidateParameters` (ord 187, RVA `0xb0b0`: `(u32, LPVOID) -> HRESULT`),
//!   `__CPPValidateParameters` (ord 188, RVA `0xb170`: `(u32, LPVOID) -> HRESULT`),
//!   and Win64 8-byte argument slots (`HrValidateParametersV`/`Valist`).

use super::notifications::RECORD_SIZE;
use super::validation::{
    readable, string_bytes, tag_type, writable, FBadRestriction, FBadRglpNameID, FBadSortOrderSet,
};
use super::*;
use crate::misc::combase::interface::validate_function;
use std::mem::size_of;

const METHOD_COUNT: usize = 138;
const STATSTG_SIZE: usize = 80;
const STREAM_SEEK_END: u32 = 2;

const ARG_COUNTS: [u8; METHOD_COUNT] = [
    // 0..=13: IUnknown (0..=2), IMAPIProp (3..=13)
    2, 0, 0, 3, 1, 4, 2, 5, 3, 2, 9, 7, 5, 4,
    // 14..=36: IMAPITable
    3, 3, 1, 2, 2, 2, 2, 3, 2, 3, 3, 2, 1, 1, 2, 1, 3, 0, 6, 4, 3, 5, 4,
    // 37..=41: IMAPIContainer
    2, 2, 6, 3, 4,
    // 42..=49: IABContainer (42..=45), IDistList (46..=49)
    4, 4, 2, 4, 4, 4, 2, 4,
    // 50..=60: IMAPIFolder
    3, 6, 4, 6, 8, 5, 4, 4, 5, 2, 3,
    // 61..=73: IMsgStore
    5, 1, 6, 6, 4, 5, 2, 1, 3, 2, 2, 3, 1,
    // 74..=81: IMessage
    2, 4, 4, 4, 2, 2, 1, 1,
    // 82..=83: IABProvider
    1, 8,
    // 84..=93: IABLogon
    3, 1, 6, 6, 5, 1, 4, 7, 2, 3,
    // 94..=95: IXPProvider
    1, 6,
    // 96..=107: IXPLogon
    5, 3, 2, 1, 1, 4, 2, 1, 3, 4, 2, 4,
    // 108..=111: IMSProvider
    1, 12, 12, 6,
    // 112..=118: IMSLogon
    3, 1, 6, 6, 5, 1, 4,
    // 119..=121: IMAPIControl
    3, 2, 2,
    // 122..=125: IMAPIStatus
    2, 2, 3, 4,
    // 126..=136: IStream
    3, 3, 3, 1, 4, 1, 0, 3, 3, 2, 1,
    // 137: IMAPIAdviseSink
    2,
];

#[inline]
unsafe fn read_slot(base: usize, index: usize) -> usize {
    ((base + index * size_of::<usize>()) as *const usize).read_unaligned()
}

#[inline]
unsafe fn read_u32_at(addr: usize) -> u32 {
    (addr as *const u32).read_unaligned()
}

#[inline]
fn bad_guid(addr: usize) -> bool {
    !readable(addr, 16)
}

#[inline]
fn bad_opt_guid(addr: usize) -> bool {
    addr != 0 && !readable(addr, 16)
}

#[inline]
fn bad_guids(count: u32, addr: usize) -> bool {
    if count == 0 {
        return false;
    }
    match (count as usize).checked_mul(16) {
        Some(bytes) => !readable(addr, bytes),
        None => true,
    }
}

#[inline]
fn bad_out_ptr(addr: usize) -> bool {
    !writable(addr, size_of::<usize>())
}

#[inline]
fn bad_opt_out_ptr(addr: usize) -> bool {
    addr != 0 && !writable(addr, size_of::<usize>())
}

#[inline]
fn bad_out_u32(addr: usize) -> bool {
    !writable(addr, size_of::<ULONG>())
}

#[inline]
fn bad_opt_out_u32(addr: usize) -> bool {
    addr != 0 && !writable(addr, size_of::<ULONG>())
}

#[inline]
fn bad_in_out_u32(addr: usize) -> bool {
    !readable(addr, size_of::<ULONG>()) || !writable(addr, size_of::<ULONG>())
}

#[inline]
fn bad_opt_in_out_u32(addr: usize) -> bool {
    addr != 0 && bad_in_out_u32(addr)
}

#[inline]
fn bad_opt_out_u64(addr: usize) -> bool {
    addr != 0 && !writable(addr, size_of::<u64>())
}

#[inline]
fn bad_bytes(cb: u32, addr: usize) -> bool {
    cb != 0 && !readable(addr, cb as usize)
}

#[inline]
unsafe fn bad_req_str(addr: usize, unicode: bool) -> bool {
    addr == 0 || string_bytes(addr, unicode).is_none()
}

#[inline]
unsafe fn bad_opt_str(addr: usize, unicode: bool) -> bool {
    addr != 0 && string_bytes(addr, unicode).is_none()
}

/// Validates a COM object pointer per `mapival.h` `FBadUnknown`:
/// readable object pointer, readable 3-slot `IUnknown` vtable, and a validated
/// executable `QueryInterface` target.
unsafe fn bad_unknown(obj: usize) -> bool {
    if !readable(obj, size_of::<usize>()) {
        return true;
    }
    let vtbl = (obj as *const usize).read_unaligned();
    if !readable(vtbl, 3 * size_of::<usize>()) {
        return true;
    }
    let qi = (vtbl as *const usize).read_unaligned();
    validate_function(qi).is_err()
}

#[inline]
unsafe fn bad_opt_unknown(obj: usize) -> bool {
    obj != 0 && bad_unknown(obj)
}

unsafe fn bad_tag_array(addr: usize) -> bool {
    if !readable(addr, size_of::<ULONG>()) {
        return true;
    }
    let count = read_u32_at(addr) as usize;
    let Some(bytes) = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<ULONG>()))
    else {
        return true;
    };
    !readable(addr, bytes)
}

#[inline]
unsafe fn bad_opt_tag_array(addr: usize) -> bool {
    addr != 0 && bad_tag_array(addr)
}

unsafe fn bad_column_set(addr: usize) -> bool {
    if bad_tag_array(addr) {
        return true;
    }
    FBadColumnSet(addr as *const SPropTagArray) != 0
}

unsafe fn bad_prop_tag_ptr_ptr(addr: usize) -> bool {
    if !readable(addr, size_of::<usize>()) {
        return true;
    }
    let inner = (addr as *const usize).read_unaligned();
    bad_opt_tag_array(inner)
}

unsafe fn bad_prop_value(addr: usize) -> bool {
    let prop = (addr as *const SPropValue).read_unaligned();
    if tag_type(prop.ulPropTag).is_none() {
        return true;
    }
    let ty = prop_type(prop.ulPropTag);
    match ty {
        PT_STRING8 => string_bytes(prop.ptr0() as usize, false).is_none(),
        PT_UNICODE => string_bytes(prop.ptr0() as usize, true).is_none(),
        PT_CLSID => !readable(prop.ptr0() as usize, 16),
        PT_BINARY => {
            let bin = prop.bin();
            bad_bytes(bin.cb, bin.lpb as usize)
        }
        t if (t & MV_FLAG) != 0 => {
            let mv = prop.mv();
            if mv.cValues == 0 {
                return false;
            }
            let count = mv.cValues as usize;
            let base = mv.ptr as usize;
            let base_ty = t & !MV_FLAG & !0x2000;
            match base_ty {
                PT_I2 => count
                    .checked_mul(2)
                    .map_or(true, |b| !readable(base, b)),
                PT_LONG | PT_R4 => count
                    .checked_mul(4)
                    .map_or(true, |b| !readable(base, b)),
                PT_I8 | PT_DOUBLE | PT_CURRENCY | PT_APPTIME | PT_SYSTIME => count
                    .checked_mul(8)
                    .map_or(true, |b| !readable(base, b)),
                PT_CLSID => count
                    .checked_mul(16)
                    .map_or(true, |b| !readable(base, b)),
                PT_STRING8 | PT_UNICODE => {
                    let Some(bytes) = count.checked_mul(size_of::<usize>()) else {
                        return true;
                    };
                    if !readable(base, bytes) {
                        return true;
                    }
                    let wide = base_ty == PT_UNICODE;
                    for i in 0..count {
                        let s = read_slot(base, i);
                        if s == 0 || string_bytes(s, wide).is_none() {
                            return true;
                        }
                    }
                    false
                }
                PT_BINARY => {
                    let Some(bytes) = count.checked_mul(size_of::<SBinary>()) else {
                        return true;
                    };
                    if !readable(base, bytes) {
                        return true;
                    }
                    for i in 0..count {
                        let bin =
                            ((base + i * size_of::<SBinary>()) as *const SBinary).read_unaligned();
                        if bad_bytes(bin.cb, bin.lpb as usize) {
                            return true;
                        }
                    }
                    false
                }
                _ => true,
            }
        }
        _ => false,
    }
}

unsafe fn bad_prop_vals(count: u32, addr: usize) -> bool {
    if count == 0 {
        return false;
    }
    let Some(bytes) = (count as usize).checked_mul(size_of::<SPropValue>()) else {
        return true;
    };
    if !readable(addr, bytes) {
        return true;
    }
    for i in 0..count as usize {
        if bad_prop_value(addr + i * size_of::<SPropValue>()) {
            return true;
        }
    }
    false
}

unsafe fn bad_entry_list(addr: usize) -> bool {
    if !readable(addr, size_of::<SBinaryArray>()) {
        return true;
    }
    let list = (addr as *const SBinaryArray).read_unaligned();
    if list.cValues == 0 {
        return false;
    }
    let Some(bytes) = (list.cValues as usize).checked_mul(size_of::<SBinary>()) else {
        return true;
    };
    let base = list.lpbin as usize;
    if !readable(base, bytes) {
        return true;
    }
    for i in 0..list.cValues as usize {
        let bin = ((base + i * size_of::<SBinary>()) as *const SBinary).read_unaligned();
        if bad_bytes(bin.cb, bin.lpb as usize) {
            return true;
        }
    }
    false
}

unsafe fn bad_adr_list(addr: usize) -> bool {
    if !readable(addr, 8) {
        return true;
    }
    let rows = read_u32_at(addr) as usize;
    let Some(total) = rows
        .checked_mul(size_of::<SRow>())
        .and_then(|b| b.checked_add(8))
    else {
        return true;
    };
    if !readable(addr, total) {
        return true;
    }
    for i in 0..rows {
        let row = ((addr + 8 + i * size_of::<SRow>()) as *const SRow).read_unaligned();
        if bad_prop_vals(row.cValues, row.lpProps as usize) {
            return true;
        }
    }
    false
}

fn bad_notifications(count: u32, addr: usize) -> bool {
    if count == 0 {
        return false;
    }
    match (count as usize).checked_mul(RECORD_SIZE) {
        Some(bytes) => !readable(addr, bytes),
        None => true,
    }
}

unsafe fn validate_args(e_method: ULONG, args: usize) -> HRESULT {
    let idx = e_method as usize;
    if idx >= METHOD_COUNT {
        return MAPI_E_INVALID_PARAMETER;
    }
    let argc = ARG_COUNTS[idx] as usize;
    if argc == 0 {
        return S_OK;
    }
    if !readable(args, argc * size_of::<usize>()) {
        return MAPI_E_INVALID_PARAMETER;
    }

    let a = |i: usize| read_slot(args, i);
    let invalid = match idx {
        // IUnknown
        0 => bad_guid(a(0)) || bad_out_ptr(a(1)),
        1 | 2 => false,

        // IMAPIProp
        3 => bad_out_ptr(a(2)),
        4 => false,
        5 => bad_opt_tag_array(a(0)) || bad_out_u32(a(2)) || bad_out_ptr(a(3)),
        6 => bad_out_ptr(a(1)),
        7 => FBadPropTag(a(0) as u32) != 0 || bad_guid(a(1)) || bad_out_ptr(a(4)),
        8 => bad_prop_vals(a(0) as u32, a(1)) || bad_opt_out_ptr(a(2)),
        9 => bad_tag_array(a(0)) || bad_opt_out_ptr(a(1)),
        10 => {
            bad_guids(a(0) as u32, a(1))
                || bad_opt_tag_array(a(2))
                || bad_opt_unknown(a(4))
                || bad_opt_guid(a(5))
                || !readable(a(6), size_of::<usize>())
                || bad_opt_out_ptr(a(8))
        }
        11 => {
            bad_opt_tag_array(a(0))
                || bad_opt_unknown(a(2))
                || bad_opt_guid(a(3))
                || !readable(a(4), size_of::<usize>())
                || bad_opt_out_ptr(a(6))
        }
        12 => {
            bad_prop_tag_ptr_ptr(a(0))
                || bad_opt_guid(a(1))
                || bad_out_u32(a(3))
                || bad_out_ptr(a(4))
        }
        13 => {
            let count = a(0) as u32;
            (count != 0 && FBadRglpNameID(a(1) as *const *const MAPINAMEID, count) != 0)
                || bad_out_ptr(a(3))
        }

        // IMAPITable
        14 => bad_out_ptr(a(2)),
        15 => bad_unknown(a(1)) || bad_out_u32(a(2)),
        16 => false,
        17 => bad_out_u32(a(0)) || bad_out_u32(a(1)),
        18 => bad_column_set(a(0)),
        19 => bad_out_ptr(a(1)),
        20 => bad_out_u32(a(1)),
        21 => bad_opt_out_u32(a(2)),
        22 => (a(1) as u32) == 0,
        23 => bad_out_u32(a(0)) || bad_out_u32(a(1)) || bad_out_u32(a(2)),
        24 => FBadRestriction(a(0) as *const u8) != 0,
        25 => a(0) != 0 && FBadRestriction(a(0) as *const u8) != 0,
        26 => bad_out_u32(a(0)),
        27 => false,
        28 => FBadSortOrderSet(a(0) as *const u8) != 0,
        29 => bad_out_ptr(a(0)),
        30 => bad_out_ptr(a(2)),
        31 => false,
        32 => {
            let cb = a(0) as u32;
            cb == 0 || !readable(a(1), cb as usize) || bad_out_ptr(a(4)) || bad_opt_out_u32(a(5))
        }
        33 => {
            let cb = a(0) as u32;
            cb == 0 || !readable(a(1), cb as usize) || bad_opt_out_u32(a(3))
        }
        34 => bad_opt_out_u32(a(2)),
        35 => bad_bytes(a(1) as u32, a(2)) || bad_out_u32(a(3)) || bad_out_ptr(a(4)),
        36 => {
            let cb = a(1) as u32;
            cb == 0 || !readable(a(2), cb as usize) || bad_out_u32(a(3))
        }

        // IMAPIContainer
        37 | 38 => bad_out_ptr(a(1)),
        39 | 64 | 86 | 114 => {
            bad_bytes(a(0) as u32, a(1))
                || bad_opt_guid(a(2))
                || bad_out_u32(a(4))
                || bad_out_ptr(a(5))
        }
        40 => {
            (a(0) != 0 && FBadRestriction(a(0) as *const u8) != 0)
                || (a(1) != 0 && bad_entry_list(a(1)))
        }
        41 => bad_opt_out_ptr(a(1)) || bad_opt_out_ptr(a(2)) || bad_opt_out_u32(a(3)),

        // IABContainer & IDistList
        42 | 46 => bad_bytes(a(0) as u32, a(1)) || bad_out_ptr(a(3)),
        43 | 47 => bad_entry_list(a(0)) || bad_opt_unknown(a(2)),
        44 | 48 => bad_entry_list(a(0)),
        45 | 49 => bad_opt_tag_array(a(0)) || bad_adr_list(a(2)) || bad_tag_array(a(3)),

        // IMAPIFolder
        50 => bad_opt_guid(a(0)) || bad_out_ptr(a(2)),
        51 => {
            bad_entry_list(a(0))
                || bad_opt_guid(a(1))
                || !readable(a(2), size_of::<usize>())
                || bad_opt_unknown(a(4))
        }
        52 => bad_entry_list(a(0)) || bad_opt_unknown(a(2)),
        53 => {
            let wide = (a(4) as u32 & MAPI_UNICODE) != 0;
            bad_req_str(a(1), wide)
                || bad_opt_str(a(2), wide)
                || bad_opt_guid(a(3))
                || bad_out_ptr(a(5))
        }
        54 => {
            let wide = (a(7) as u32 & MAPI_UNICODE) != 0;
            bad_bytes(a(0) as u32, a(1))
                || bad_opt_guid(a(2))
                || !readable(a(3), size_of::<usize>())
                || bad_opt_str(a(4), wide)
                || bad_opt_unknown(a(6))
        }
        55 => bad_bytes(a(0) as u32, a(1)) || bad_opt_unknown(a(3)),
        56 => (a(0) != 0 && bad_entry_list(a(0))) || bad_opt_unknown(a(2)),
        57 => bad_bytes(a(0) as u32, a(1)) || bad_out_u32(a(3)),
        58 => bad_bytes(a(0) as u32, a(1)) || bad_opt_out_u32(a(4)),
        59 => FBadSortOrderSet(a(0) as *const u8) != 0,
        60 => bad_opt_unknown(a(1)),

        // IMsgStore / IABLogon / IMSLogon / IMSProvider shared shapes
        61 | 88 | 116 => bad_bytes(a(0) as u32, a(1)) || bad_unknown(a(3)) || bad_out_u32(a(4)),
        62 | 89 | 117 => false,
        63 | 87 | 111 | 115 => {
            bad_bytes(a(0) as u32, a(1)) || bad_bytes(a(2) as u32, a(3)) || bad_out_u32(a(5))
        }
        65 => {
            let wide = (a(1) as u32 & MAPI_UNICODE) != 0;
            bad_opt_str(a(0), wide) || bad_bytes(a(2) as u32, a(3))
        }
        66 => {
            let wide = (a(1) as u32 & MAPI_UNICODE) != 0;
            bad_opt_str(a(0), wide)
                || bad_out_u32(a(2))
                || bad_out_ptr(a(3))
                || bad_opt_out_ptr(a(4))
        }
        67 | 70 | 74 | 78 | 92 => bad_out_ptr(a(1)),
        68 => bad_opt_in_out_u32(a(0)),
        69 => {
            let cb = a(0) as u32;
            cb == 0 || !readable(a(1), cb as usize)
        }
        71 => bad_unknown(a(0)),
        72 => {
            let cb = a(1) as u32;
            cb == 0 || !readable(a(2), cb as usize)
        }
        73 => !readable(a(0), RECORD_SIZE),

        // IMessage
        75 => bad_opt_guid(a(1)) || bad_out_ptr(a(3)),
        76 => bad_opt_guid(a(0)) || bad_out_u32(a(2)) || bad_out_ptr(a(3)),
        77 => bad_opt_unknown(a(2)),
        79 => bad_adr_list(a(1)),
        80 | 81 => false,

        // IABProvider / IXPProvider / IMSProvider Shutdown & IMSLogon::Logoff
        82 | 94 | 108 | 113 => bad_in_out_u32(a(0)),
        83 => {
            let wide = (a(3) as u32 & MAPI_UNICODE) != 0;
            bad_unknown(a(0))
                || bad_opt_str(a(2), wide)
                || bad_opt_out_u32(a(4))
                || bad_opt_out_ptr(a(5))
                || bad_opt_out_ptr(a(6))
                || bad_out_ptr(a(7))
        }

        // IABLogon / IMSLogon / IMAPIControl GetLastError
        84 | 112 | 119 => bad_out_ptr(a(2)),
        85 => false,
        90 | 105 | 118 => bad_opt_guid(a(0)) || bad_out_u32(a(2)) || bad_out_ptr(a(3)),
        91 => {
            bad_bytes(a(0) as u32, a(1))
                || bad_unknown(a(3))
                || bad_opt_guid(a(4))
                || bad_out_ptr(a(5))
                || bad_opt_unknown(a(6))
        }
        93 => bad_opt_tag_array(a(1)) || bad_adr_list(a(2)),

        // IXPProvider / IXPLogon
        95 => {
            if bad_unknown(a(0)) || bad_in_out_u32(a(3)) {
                true
            } else {
                let wide = (read_u32_at(a(3)) & MAPI_UNICODE) != 0;
                bad_opt_str(a(2), wide) || bad_opt_out_ptr(a(4)) || bad_out_ptr(a(5))
            }
        }
        96 => {
            bad_out_u32(a(0))
                || bad_out_u32(a(1))
                || bad_out_ptr(a(2))
                || bad_out_u32(a(3))
                || bad_out_ptr(a(4))
        }
        97 => bad_out_u32(a(0)) || bad_out_u32(a(1)) || bad_out_ptr(a(2)),
        98 => bad_in_out_u32(a(0)) || bad_opt_out_ptr(a(1)),
        99 | 100 | 106 => false,
        101 => bad_unknown(a(1)) || bad_out_u32(a(2)) || bad_out_u32(a(3)),
        102 => bad_out_u32(a(1)),
        103 => bad_out_u32(a(0)),
        104 => bad_unknown(a(1)) || bad_out_u32(a(2)),
        107 | 125 => bad_bytes(a(1) as u32, a(2)),

        // IMSProvider Logon / SpoolerLogon
        109 => {
            let wide = (a(5) as u32 & MAPI_UNICODE) != 0;
            bad_unknown(a(0))
                || bad_opt_str(a(2), wide)
                || bad_bytes(a(3) as u32, a(4))
                || bad_opt_guid(a(6))
                || bad_opt_out_u32(a(7))
                || bad_opt_out_ptr(a(8))
                || bad_opt_out_ptr(a(9))
                || bad_out_ptr(a(10))
                || bad_out_ptr(a(11))
        }
        110 => {
            let wide = (a(5) as u32 & MAPI_UNICODE) != 0;
            bad_unknown(a(0))
                || bad_opt_str(a(2), wide)
                || bad_bytes(a(3) as u32, a(4))
                || bad_opt_guid(a(6))
                || bad_bytes(a(7) as u32, a(8))
                || bad_opt_out_ptr(a(9))
                || bad_out_ptr(a(10))
                || bad_out_ptr(a(11))
        }

        // IMAPIControl / IMAPIStatus
        120 | 122 | 123 => false,
        121 => bad_out_u32(a(1)),
        124 => {
            let wide = (a(2) as u32 & MAPI_UNICODE) != 0;
            bad_opt_str(a(0), wide) || bad_opt_str(a(1), wide)
        }

        // IStream
        126 => {
            let cb = a(1) as u32;
            (cb != 0 && !writable(a(0), cb as usize)) || bad_opt_out_u32(a(2))
        }
        127 => {
            let cb = a(1) as u32;
            (cb != 0 && !readable(a(0), cb as usize)) || bad_opt_out_u32(a(2))
        }
        128 => (a(1) as u32) > STREAM_SEEK_END || bad_opt_out_u64(a(2)),
        129 | 131 | 132 | 133 | 134 => false,
        130 => bad_unknown(a(0)) || bad_opt_out_u64(a(2)) || bad_opt_out_u64(a(3)),
        135 => !writable(a(0), STATSTG_SIZE),
        136 => bad_out_ptr(a(0)),

        // IMAPIAdviseSink
        137 => bad_notifications(a(0) as u32, a(1)),

        _ => true,
    };

    if invalid {
        MAPI_E_INVALID_PARAMETER
    } else {
        S_OK
    }
}

/// C-style MAPI parameter validator (`mapival.h` `ValidateParameters`, ord 187).
/// `pp_this` points to the `this` slot followed by the method's remaining
/// Win64 pointer-sized argument slots.
pub(crate) unsafe extern "win64" fn __ValidateParameters(
    e_method: ULONG,
    pp_this: LPVOID,
) -> HRESULT {
    if (e_method as usize) >= METHOD_COUNT {
        return MAPI_E_INVALID_PARAMETER;
    }
    let base = pp_this as usize;
    if !readable(base, size_of::<usize>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let this_obj = (base as *const usize).read_unaligned();
    if bad_unknown(this_obj) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let Some(first_arg) = base.checked_add(size_of::<usize>()) else {
        return MAPI_E_INVALID_PARAMETER;
    };
    validate_args(e_method, first_arg)
}

/// C++-style MAPI parameter validator (`mapival.h` `__CPPValidateParameters`, ord 188).
/// `pp_first` points to the first non-`this` argument slot.
pub(crate) unsafe extern "win64" fn __CPPValidateParameters(
    e_method: ULONG,
    pp_first: LPVOID,
) -> HRESULT {
    validate_args(e_method, pp_first as usize)
}

/// Packed-array MAPI parameter validator (`mapival.h` `HrValidateParameters`, ord 241).
/// `pp_first_arg` points to the array of Win64 pointer-sized non-`this` arguments.
pub(crate) unsafe extern "win64" fn HrValidateParameters(
    e_method: ULONG,
    pp_first_arg: *const LPVOID,
) -> HRESULT {
    validate_args(e_method, pp_first_arg as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M_IUNKNOWN_QI: ULONG = 0;
    const M_IUNKNOWN_ADDREF: ULONG = 1;
    const M_IMAPIPROP_GETPROPS: ULONG = 5;
    const M_IMAPIPROP_SETPROPS: ULONG = 8;
    const M_IMAPIPROP_COPYTO: ULONG = 10;
    const M_IMAPIPROP_GETNAMESFROMIDS: ULONG = 12;
    const M_IMAPIPROP_GETIDSFROMNAMES: ULONG = 13;
    const M_IMAPITABLE_ADVISE: ULONG = 15;
    const M_IMAPITABLE_SETCOLUMNS: ULONG = 18;
    const M_IMAPITABLE_SEEKROWAPPROX: ULONG = 22;
    const M_IMAPITABLE_FINDROW: ULONG = 24;
    const M_IMAPITABLE_RESTRICT: ULONG = 25;
    const M_IMAPITABLE_SORTTABLE: ULONG = 28;
    const M_IMAPICONTAINER_OPENENTRY: ULONG = 39;
    const M_IABCONTAINER_DELETEENTRIES: ULONG = 44;
    const M_IMAPIFOLDER_CREATEFOLDER: ULONG = 53;
    const M_IMESSAGE_MODIFYRECIPIENTS: ULONG = 79;
    const M_ISTREAM_READ: ULONG = 126;
    const M_ISTREAM_SEEK: ULONG = 128;
    const M_ISTREAM_COPYTO: ULONG = 130;
    const M_ISTREAM_REVERT: ULONG = 132;
    const M_ISTREAM_STAT: ULONG = 135;
    const M_IMAPIADVISESINK_ONNOTIFY: ULONG = 137;

    #[test]
    fn validate_parameters_rejects_bad_method_and_bad_this() {
        unsafe {
            assert_eq!(
                HrValidateParameters(METHOD_COUNT as ULONG, ptr::null()),
                MAPI_E_INVALID_PARAMETER
            );
            assert_eq!(
                __CPPValidateParameters(999, ptr::null_mut()),
                MAPI_E_INVALID_PARAMETER
            );
            assert_eq!(
                __ValidateParameters(M_IUNKNOWN_ADDREF, ptr::null_mut()),
                MAPI_E_INVALID_PARAMETER
            );

            // 0-arg methods accept NULL for HrValidateParameters / __CPPValidateParameters.
            assert_eq!(HrValidateParameters(M_IUNKNOWN_ADDREF, ptr::null()), S_OK);
            assert_eq!(
                __CPPValidateParameters(M_ISTREAM_REVERT, ptr::null_mut()),
                S_OK
            );

            // Fake COM object with non-executable stack data as QueryInterface must be rejected.
            let fake_code = [0x90u8; 8];
            let fake_vtbl: [usize; 3] = [fake_code.as_ptr() as usize, 0, 0];
            let fake_obj: usize = fake_vtbl.as_ptr() as usize;
            let frame_bad = [(&fake_obj as *const usize) as LPVOID];
            assert_eq!(
                __ValidateParameters(M_IUNKNOWN_ADDREF, frame_bad.as_ptr() as LPVOID),
                MAPI_E_INVALID_PARAMETER
            );

            // Real registered COM object (MAPIGetDefaultMalloc) passes __ValidateParameters.
            let malloc_obj = MAPIGetDefaultMalloc();
            assert!(!malloc_obj.is_null());
            let mut unaligned = [0xAAu8; 1 + size_of::<usize>()];
            ptr::write_unaligned(unaligned.as_mut_ptr().add(1).cast::<LPVOID>(), malloc_obj);
            assert_eq!(
                __ValidateParameters(M_IUNKNOWN_ADDREF, unaligned.as_mut_ptr().add(1).cast()),
                S_OK
            );
            assert_eq!(
                __ValidateParameters(M_ISTREAM_REVERT, unaligned.as_mut_ptr().add(1).cast()),
                S_OK
            );
        }
    }

    #[test]
    fn validate_parameters_checks_iunknown_and_imapiprop_contracts() {
        unsafe {
            let malloc_obj = MAPIGetDefaultMalloc();
            let iid = IID_IUnknown;
            let mut out_iface: LPVOID = ptr::null_mut();

            // IUnknown::QueryInterface via __ValidateParameters with unaligned frame.
            let mut qi_buf = [0u8; 3 * size_of::<usize>() + 3];
            let base = qi_buf.as_mut_ptr().add(1).cast::<usize>();
            base.write_unaligned(malloc_obj as usize);
            base.add(1).write_unaligned(&iid as *const Guid as usize);
            base.add(2)
                .write_unaligned(&mut out_iface as *mut LPVOID as usize);
            assert_eq!(__ValidateParameters(M_IUNKNOWN_QI, base.cast()), S_OK);

            // Null ppvObj rejected.
            base.add(2).write_unaligned(0);
            assert_eq!(
                __ValidateParameters(M_IUNKNOWN_QI, base.cast()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPIProp::GetProps (optional tag array, valid tag array, bad out count).
            let mut tags = [1u32, (0x0037 << 16) | PT_STRING8];
            let mut count_out: ULONG = 0;
            let mut props_out: LPVOID = ptr::null_mut();
            let gp_args: [LPVOID; 4] = [
                tags.as_mut_ptr().cast(),
                ptr::null_mut(),
                (&mut count_out as *mut ULONG).cast(),
                (&mut props_out as *mut LPVOID).cast(),
            ];
            assert_eq!(HrValidateParameters(M_IMAPIPROP_GETPROPS, gp_args.as_ptr()), S_OK);

            let gp_null_tags: [LPVOID; 4] = [
                ptr::null_mut(),
                ptr::null_mut(),
                (&mut count_out as *mut ULONG).cast(),
                (&mut props_out as *mut LPVOID).cast(),
            ];
            assert_eq!(
                __CPPValidateParameters(M_IMAPIPROP_GETPROPS, gp_null_tags.as_ptr() as LPVOID),
                S_OK
            );

            let gp_bad_out: [LPVOID; 4] = [
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                (&mut props_out as *mut LPVOID).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPIPROP_GETPROPS, gp_bad_out.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPIProp::SetProps (valid string/binary/mv-long vs bad tag vs null string ptr).
            let text = b"subject\0";
            let mut p_str = SPropValue {
                ulPropTag: (0x0037 << 16) | PT_STRING8,
                dwAlignPad: 0,
                value: [0u8; 16],
            };
            p_str.set_ptr0(text.as_ptr() as LPVOID);

            let mut mv_nums = [10u32, 20u32];
            let mut p_mv = SPropValue {
                ulPropTag: (0x3001 << 16) | PT_MV_LONG,
                dwAlignPad: 0,
                value: [0u8; 16],
            };
            p_mv.set_mv(2, mv_nums.as_mut_ptr().cast());

            let props = [p_str, p_mv];
            let sp_ok: [LPVOID; 3] = [
                2usize as LPVOID,
                props.as_ptr() as LPVOID,
                ptr::null_mut(),
            ];
            assert_eq!(HrValidateParameters(M_IMAPIPROP_SETPROPS, sp_ok.as_ptr()), S_OK);

            let bad_prop = SPropValue {
                ulPropTag: (0x0037 << 16) | PT_STRING8,
                dwAlignPad: 0,
                value: [0u8; 16], // null string pointer
            };
            let sp_bad: [LPVOID; 3] = [
                1usize as LPVOID,
                (&bad_prop as *const SPropValue) as LPVOID,
                ptr::null_mut(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPIPROP_SETPROPS, sp_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPIProp::GetNamesFromIDs & GetIDsFromNames.
            let mut tags_ptr: LPVOID = tags.as_mut_ptr().cast();
            let mut out_names: LPVOID = ptr::null_mut();
            let gn_args: [LPVOID; 5] = [
                (&mut tags_ptr as *mut LPVOID).cast(),
                (&iid as *const Guid) as LPVOID,
                ptr::null_mut(),
                (&mut count_out as *mut ULONG).cast(),
                (&mut out_names as *mut LPVOID).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPIPROP_GETNAMESFROMIDS, gn_args.as_ptr()),
                S_OK
            );

            let mut guid_val = GUID {
                data1: 1,
                data2: 2,
                data3: 3,
                data4: [4; 8],
            };
            let name_id = MAPINAMEID {
                lpguid: &mut guid_val,
                ulKind: MNID_ID,
                _pad: 0,
                kind_raw: 0x8001,
            };
            let name_ptrs = [&name_id as *const MAPINAMEID];
            let mut out_tags: LPVOID = ptr::null_mut();
            let gi_args: [LPVOID; 4] = [
                1usize as LPVOID,
                name_ptrs.as_ptr() as LPVOID,
                ptr::null_mut(),
                (&mut out_tags as *mut LPVOID).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPIPROP_GETIDSFROMNAMES, gi_args.as_ptr()),
                S_OK
            );

            // IMAPIProp::CopyTo with valid vs bad lpProgress COM object.
            let ct_ok: [LPVOID; 9] = [
                0 as LPVOID,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                malloc_obj,
                ptr::null_mut(),
                malloc_obj,
                ptr::null_mut(),
                ptr::null_mut(),
            ];
            assert_eq!(HrValidateParameters(M_IMAPIPROP_COPYTO, ct_ok.as_ptr()), S_OK);
            let mut ct_bad = ct_ok;
            ct_bad[4] = tags.as_mut_ptr().cast(); // not a COM object
            assert_eq!(
                HrValidateParameters(M_IMAPIPROP_COPYTO, ct_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn validate_parameters_checks_table_folder_message_stream_and_notify() {
        unsafe {
            let malloc_obj = MAPIGetDefaultMalloc();

            // IMAPITable::Advise requires a valid COM object + out connection.
            let mut conn: ULONG = 0;
            let adv_ok: [LPVOID; 3] = [
                1usize as LPVOID,
                malloc_obj,
                (&mut conn as *mut ULONG).cast(),
            ];
            assert_eq!(HrValidateParameters(M_IMAPITABLE_ADVISE, adv_ok.as_ptr()), S_OK);
            let adv_bad: [LPVOID; 3] = [
                1usize as LPVOID,
                (&mut conn as *mut ULONG).cast(),
                (&mut conn as *mut ULONG).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_ADVISE, adv_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPITable::SetColumns rejects PT_ERROR.
            let good_cols = [1u32, (0x0037 << 16) | PT_LONG];
            let bad_cols = [1u32, (0x0037 << 16) | PT_ERROR];
            let sc_ok: [LPVOID; 2] = [good_cols.as_ptr() as LPVOID, ptr::null_mut()];
            let sc_bad: [LPVOID; 2] = [bad_cols.as_ptr() as LPVOID, ptr::null_mut()];
            assert_eq!(HrValidateParameters(M_IMAPITABLE_SETCOLUMNS, sc_ok.as_ptr()), S_OK);
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_SETCOLUMNS, sc_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPITable::SeekRowApprox rejects denominator 0.
            let sra_ok: [LPVOID; 2] = [1usize as LPVOID, 4usize as LPVOID];
            let sra_bad: [LPVOID; 2] = [1usize as LPVOID, 0usize as LPVOID];
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_SEEKROWAPPROX, sra_ok.as_ptr()),
                S_OK
            );
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_SEEKROWAPPROX, sra_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPITable::Restrict allows NULL; FindRow rejects NULL.
            let res_null: [LPVOID; 3] = [ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_RESTRICT, res_null.as_ptr()),
                S_OK
            );
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_FINDROW, res_null.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPITable::SortTable validates SSortOrderSet.
            let sort_ok = [1u32, 0u32, 0u32, (0x0037 << 16) | PT_LONG, 0u32];
            let sort_bad = [1u32, 2u32, 0u32, (0x0037 << 16) | PT_LONG, 0u32];
            let st_ok: [LPVOID; 2] = [sort_ok.as_ptr() as LPVOID, ptr::null_mut()];
            let st_bad: [LPVOID; 2] = [sort_bad.as_ptr() as LPVOID, ptr::null_mut()];
            assert_eq!(HrValidateParameters(M_IMAPITABLE_SORTTABLE, st_ok.as_ptr()), S_OK);
            assert_eq!(
                HrValidateParameters(M_IMAPITABLE_SORTTABLE, st_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPIContainer::OpenEntry.
            let eid = [1u8, 2, 3, 4];
            let mut obj_type: ULONG = 0;
            let mut obj_out: LPVOID = ptr::null_mut();
            let oe_ok: [LPVOID; 6] = [
                4usize as LPVOID,
                eid.as_ptr() as LPVOID,
                ptr::null_mut(),
                ptr::null_mut(),
                (&mut obj_type as *mut ULONG).cast(),
                (&mut obj_out as *mut LPVOID).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPICONTAINER_OPENENTRY, oe_ok.as_ptr()),
                S_OK
            );
            let mut oe_bad = oe_ok;
            oe_bad[1] = ptr::null_mut(); // cb=4 with null lpEntryID
            assert_eq!(
                HrValidateParameters(M_IMAPICONTAINER_OPENENTRY, oe_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IABContainer::DeleteEntries (EntryList).
            let mut bin_item = SBinary {
                cb: 4,
                _pad: 0,
                lpb: eid.as_ptr() as *mut BYTE,
            };
            let el_ok = SBinaryArray {
                cValues: 1,
                _pad: 0,
                lpbin: &mut bin_item,
            };
            let de_ok: [LPVOID; 2] = [(&el_ok as *const SBinaryArray) as LPVOID, ptr::null_mut()];
            assert_eq!(
                HrValidateParameters(M_IABCONTAINER_DELETEENTRIES, de_ok.as_ptr()),
                S_OK
            );
            (*el_ok.lpbin).lpb = ptr::null_mut();
            assert_eq!(
                HrValidateParameters(M_IABCONTAINER_DELETEENTRIES, de_ok.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );

            // IMAPIFolder::CreateFolder (ANSI vs MAPI_UNICODE).
            let ansi_name = b"Inbox\0";
            let wide_name: [u16; 6] = [b'I' as u16, b'n' as u16, b'b' as u16, b'o' as u16, b'x' as u16, 0];
            let mut folder_out: LPVOID = ptr::null_mut();
            let cf_ansi: [LPVOID; 6] = [
                1usize as LPVOID,
                ansi_name.as_ptr() as LPVOID,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                (&mut folder_out as *mut LPVOID).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPIFOLDER_CREATEFOLDER, cf_ansi.as_ptr()),
                S_OK
            );
            let cf_wide: [LPVOID; 6] = [
                1usize as LPVOID,
                wide_name.as_ptr() as LPVOID,
                ptr::null_mut(),
                ptr::null_mut(),
                (MAPI_UNICODE as usize) as LPVOID,
                (&mut folder_out as *mut LPVOID).cast(),
            ];
            assert_eq!(
                HrValidateParameters(M_IMAPIFOLDER_CREATEFOLDER, cf_wide.as_ptr()),
                S_OK
            );

            // IMessage::ModifyRecipients (ADRLIST layout).
            let mut prop_long = SPropValue {
                ulPropTag: (0x0C15 << 16) | PT_LONG,
                dwAlignPad: 0,
                value: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            };
            #[repr(C)]
            struct OneRowAdrList {
                c_entries: ULONG,
                _pad: ULONG,
                row: SRow,
            }
            let adr = OneRowAdrList {
                c_entries: 1,
                _pad: 0,
                row: SRow {
                    ulAdrEntryPad: 0,
                    cValues: 1,
                    lpProps: &mut prop_long,
                },
            };
            let mr_ok: [LPVOID; 2] = [ptr::null_mut(), (&adr as *const OneRowAdrList) as LPVOID];
            assert_eq!(
                HrValidateParameters(M_IMESSAGE_MODIFYRECIPIENTS, mr_ok.as_ptr()),
                S_OK
            );

            // IStream::Read / Seek / CopyTo / Stat.
            let mut io_buf = [0u8; 16];
            let mut cb_read: ULONG = 0;
            let sr_ok: [LPVOID; 3] = [
                io_buf.as_mut_ptr().cast(),
                16usize as LPVOID,
                (&mut cb_read as *mut ULONG).cast(),
            ];
            assert_eq!(HrValidateParameters(M_ISTREAM_READ, sr_ok.as_ptr()), S_OK);
            let mut pos: u64 = 0;
            let seek_ok: [LPVOID; 3] = [
                ptr::null_mut(),
                2usize as LPVOID,
                (&mut pos as *mut u64).cast(),
            ];
            let seek_bad: [LPVOID; 3] = [
                ptr::null_mut(),
                3usize as LPVOID,
                (&mut pos as *mut u64).cast(),
            ];
            assert_eq!(HrValidateParameters(M_ISTREAM_SEEK, seek_ok.as_ptr()), S_OK);
            assert_eq!(
                HrValidateParameters(M_ISTREAM_SEEK, seek_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );
            let copy_ok: [LPVOID; 4] = [
                malloc_obj,
                16usize as LPVOID,
                (&mut pos as *mut u64).cast(),
                ptr::null_mut(),
            ];
            assert_eq!(HrValidateParameters(M_ISTREAM_COPYTO, copy_ok.as_ptr()), S_OK);
            let mut stat = [0u8; STATSTG_SIZE];
            let stat_ok: [LPVOID; 2] = [stat.as_mut_ptr().cast(), ptr::null_mut()];
            assert_eq!(HrValidateParameters(M_ISTREAM_STAT, stat_ok.as_ptr()), S_OK);

            // IMAPIAdviseSink::OnNotify.
            let notif = [0u8; RECORD_SIZE];
            let on_ok: [LPVOID; 2] = [1usize as LPVOID, notif.as_ptr() as LPVOID];
            let on_bad: [LPVOID; 2] = [1usize as LPVOID, ptr::null_mut()];
            assert_eq!(
                HrValidateParameters(M_IMAPIADVISESINK_ONNOTIFY, on_ok.as_ptr()),
                S_OK
            );
            assert_eq!(
                HrValidateParameters(M_IMAPIADVISESINK_ONNOTIFY, on_bad.as_ptr()),
                MAPI_E_INVALID_PARAMETER
            );
        }
    }
}
