// Adapted from Wine 12.0-rc2 dlls/msvcp90/ios.c.
// Copyright 2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::sync::atomic::{AtomicI32, Ordering};

// Each _Init specialization has its own exported, writable function-local
// _Stinit object. VC6 has unsigned short, but no built-in wchar_t class.
pub(in crate::misc) static STATES: [[AtomicI32; 3]; 3] =
    [const { [const { AtomicI32::new(0) }; 3] }; 3];

pub(super) fn initial_state(version: u32, kind: Kind) -> i64 {
    let dll = match version {
        60 => 0,
        80 => 1,
        90 => 2,
        _ => return 0,
    };
    let ty = match kind {
        Kind::Char => 0,
        Kind::Short => 1,
        Kind::Wide => 2,
    };
    STATES[dll][ty].load(Ordering::Relaxed) as u32 as i64
}

const fn slots<const V: u32, const K: u8, const N: usize>() -> [Ptr; N] {
    // Preserve showmanyc, xsgetn and xsputn from basic_streambuf. VC8/9
    // also have a distinct _Xsgetn_s between the two block operations.
    let mut table = base::slots::<V, N>(K != b'D');
    table[0] = Ptr(delete::<V, K> as *const ());
    let first = if V >= 100 {
        table[1] = Ptr(lock::<V> as *const ());
        table[2] = Ptr(unlock::<V> as *const ());
        3
    } else {
        1
    };
    if K == b'D' {
        table[first] = Ptr(io::overflow::<V> as *const ());
        table[first + 1] = Ptr(io::pbackfail::<V> as *const ());
        table[first + 3] = Ptr(io::underflow::<V> as *const ());
        table[first + 4] = Ptr(io::uflow::<V> as *const ());
        if V == 140 {
            table[N - 7] = Ptr(io::xsgetn as *const ());
            table[N - 6] = Ptr(io::xsputn as *const ());
        }
    } else {
        table[first] = Ptr(io::wide_overflow::<V, K> as *const ());
        table[first + 1] = Ptr(io::wide_pbackfail::<V, K> as *const ());
        table[first + 3] = Ptr(io::wide_underflow::<V, K> as *const ());
        table[first + 4] = Ptr(io::wide_uflow::<V, K> as *const ());
    }
    table[N - 5] = Ptr(io::seekoff::<V, K> as *const ());
    table[N - 4] = Ptr(io::seekpos::<V, K> as *const ());
    table[N - 3] = Ptr(io::setbuf::<V, K> as *const ());
    table[N - 2] = Ptr(io::sync::<V, K> as *const ());
    if V > 60 {
        table[N - 1] = Ptr(imbue::<V, K> as *const ());
    }
    table
}

const CHAR: [&[u8]; 2] = [
    b".?AV?$basic_filebuf@DU?$char_traits@D@std@@@std@@",
    b".?AV?$basic_streambuf@DU?$char_traits@D@std@@@std@@",
];
const SHORT: [&[u8]; 2] = [
    b".?AV?$basic_filebuf@GU?$char_traits@G@std@@@std@@",
    b".?AV?$basic_streambuf@GU?$char_traits@G@std@@@std@@",
];
const WIDE: [&[u8]; 2] = [
    b".?AV?$basic_filebuf@_WU?$char_traits@_W@std@@@std@@",
    b".?AV?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@",
];

macro_rules! tables {
    ($(($id:ident, $v:literal, $n:literal, $k:literal, $kind:ident, $names:ident)),+ $(,)?) => {
        $(
            pub(in crate::misc) static $id: rtti::Table<$n, 2> =
                rtti::Table::new(&raw const $id, $names, slots::<$v, $k, $n>());
        )+

        pub(super) fn register() {
            $(rtti::register_slots(&$id.slots);)+
        }

        pub(super) fn vtable(version: u32, kind: Kind) -> *const Ptr {
            match (version, kind) {
                $(($v, Kind::$kind) => $id.slots.as_ptr(),)+
                _ => panic!("unsupported filebuf specialization"),
            }
        }
    }
}

tables!(
    (CHAR60, 60, 13, b'D', Char, CHAR),
    (SHORT60, 60, 13, b'G', Short, SHORT),
    (CHAR80, 80, 14, b'D', Char, CHAR),
    (SHORT80, 80, 14, b'G', Short, SHORT),
    (WIDE80, 80, 14, b'W', Wide, WIDE),
    (CHAR90, 90, 14, b'D', Char, CHAR),
    (SHORT90, 90, 14, b'G', Short, SHORT),
    (WIDE90, 90, 14, b'W', Wide, WIDE),
    (CHAR100, 100, 15, b'D', Char, CHAR),
    (SHORT100, 100, 15, b'G', Short, SHORT),
    (WIDE100, 100, 15, b'W', Wide, WIDE),
    (CHAR110, 110, 15, b'D', Char, CHAR),
    (SHORT110, 110, 15, b'G', Short, SHORT),
    (WIDE110, 110, 15, b'W', Wide, WIDE),
    (CHAR120, 120, 15, b'D', Char, CHAR),
    (SHORT120, 120, 15, b'G', Short, SHORT),
    (WIDE120, 120, 15, b'W', Wide, WIDE),
    (CHAR140, 140, 15, b'D', Char, CHAR),
    (SHORT140, 140, 15, b'G', Short, SHORT),
    (WIDE140, 140, 15, b'W', Wide, WIDE),
);
