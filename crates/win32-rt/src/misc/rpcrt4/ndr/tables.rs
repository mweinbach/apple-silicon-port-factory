//! NDR32 format-character data tables. An adaptation of Wine 12.0-rc2
//! dlls/rpcrt4/ndr_marshall.c (Copyright 2002 Greg Turner and 2003-2006
//! CodeWeavers) and ndr_misc.h (Copyright 2001 Ove Kåven for TransGaming
//! Technologies), LGPL-2.1-or-later. Export classes follow
//! MinGW-w64's lib-common/rpcrt4.def. All pointer cells hold guest PE
//! entry points populated by the loader, never raw host function pointers.

use super::stub::scalar_layout;
use std::sync::atomic::{AtomicUsize, Ordering};

const COUNT: usize = 256;
type Table = [AtomicUsize; COUNT];

pub(in super::super) static MARSHAL: Table = [const { AtomicUsize::new(0) }; COUNT];
pub(in super::super) static UNMARSHAL: Table = [const { AtomicUsize::new(0) }; COUNT];
pub(in super::super) static SIZE: Table = [const { AtomicUsize::new(0) }; COUNT];
pub(in super::super) static FREE: Table = [const { AtomicUsize::new(0) }; COUNT];

const fn widths(native: bool) -> [u8; COUNT] {
    let mut table = [0; COUNT];
    let mut i = 0;
    while i < COUNT {
        if let Ok((wire, memory)) = scalar_layout(i as u8) {
            table[i] = if native { memory } else { wire } as u8;
        }
        i += 1;
    }
    if native {
        table[0x0f] = size_of::<usize>() as u8; // FC_IGNORE
    }
    table
}

// A simple scalar has natural alignment on the wire. ENUM16 has a
// four-byte representation in memory and INT3264 widens to eight.
pub(in super::super) static ALIGNMENT: [u8; COUNT] = widths(false);
pub(in super::super) static WIRE_BYTES: [u8; COUNT] = widths(false);
pub(in super::super) static MEMORY_BYTES: [u8; COUNT] = widths(true);

fn names(code: u8) -> Option<[&'static str; 4]> {
    macro_rules! family {
        ($kind:literal) => {
            [
                concat!("Ndr", $kind, "Marshall"),
                concat!("Ndr", $kind, "Unmarshall"),
                concat!("Ndr", $kind, "BufferSize"),
                concat!("Ndr", $kind, "Free"),
            ]
        };
    }
    let mut entries = match code {
        0x01..=0x10 | 0xb8 | 0xb9 => [
            "NdrTypeMarshall",
            "NdrTypeUnmarshall",
            "NdrTypeSize",
            "NdrTypeFree",
        ],
        0x11..=0x14 => family!("Pointer"),
        0x15 | 0x16 => family!("SimpleStruct"),
        0x17 | 0x18 => family!("ConformantStruct"),
        0x19 => family!("ConformantVaryingStruct"),
        0x1a => family!("ComplexStruct"),
        0x1b => family!("ConformantArray"),
        0x1c => family!("ConformantVaryingArray"),
        0x1d | 0x1e => family!("FixedArray"),
        0x1f | 0x20 => family!("VaryingArray"),
        0x21 => family!("ComplexArray"),
        0x22 | 0x25 => family!("ConformantString"),
        0x26 | 0x29 => family!("NonConformantString"),
        0x2a => family!("EncapsulatedUnion"),
        0x2b => family!("NonEncapsulatedUnion"),
        0x2c => family!("ByteCountPointer"),
        0x2d | 0x2e => family!("XmitOrRepAs"),
        0x2f => family!("InterfacePointer"),
        0x30 => [
            "NdrTypeMarshall",
            "NdrTypeUnmarshall",
            "NdrContextHandleSize",
            "",
        ],
        0xb1 => family!("HardStruct"),
        0xb4 => family!("UserMarshal"),
        0xb7 => [
            "NdrTypeMarshall",
            "NdrRangeUnmarshall",
            "NdrTypeSize",
            "NdrTypeFree",
        ],
        _ => return None,
    };
    if matches!(code, 0x22 | 0x25 | 0x26 | 0x29 | 0x2c) {
        entries[3] = "";
    }
    Some(entries)
}

pub(in super::super) fn initialize(lookup: impl Fn(&str) -> Option<usize>) {
    for code in 0..=255u8 {
        let Some(entries) = names(code) else {
            continue;
        };
        for (table, name) in [&MARSHAL, &UNMARSHAL, &SIZE, &FREE]
            .into_iter()
            .zip(entries)
        {
            let target = if name.is_empty() {
                0
            } else {
                lookup(name).unwrap_or(0)
            };
            table[code as usize].store(target, Ordering::Release);
            // Wine masks format characters with NDR_TABLE_MASK (0x7f).
            // Also accept the full byte index for extended types.
            if code >= 0x80 {
                table[(code & 0x7f) as usize].store(target, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_targets_resolve_and_data_exports_have_exact_addresses() {
        for (name, pointer) in [
            ("pfnMarshallRoutines", MARSHAL.as_ptr().cast::<()>()),
            ("pfnUnmarshallRoutines", UNMARSHAL.as_ptr().cast()),
            ("pfnSizeRoutines", SIZE.as_ptr().cast()),
            ("pfnFreeRoutines", FREE.as_ptr().cast()),
            ("SimpleTypeBufferSize", WIRE_BYTES.as_ptr().cast()),
            ("SimpleTypeMemorySize", MEMORY_BYTES.as_ptr().cast()),
            ("SimpleTypeAlignment", ALIGNMENT.as_ptr().cast()),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(pointer));
        }
        for code in 0..=u8::MAX {
            if let Some(entries) = names(code) {
                for name in entries.into_iter().filter(|s| !s.is_empty()) {
                    assert!(
                        crate::lookup("rpcrt4.dll", name).is_some(),
                        "{code:#x} {name}"
                    );
                }
            }
        }
        assert_eq!((WIRE_BYTES[13], MEMORY_BYTES[13]), (2, 4));
        assert_eq!((WIRE_BYTES[0xb8], MEMORY_BYTES[0xb8]), (4, 8));
        assert_eq!((WIRE_BYTES[0xf], MEMORY_BYTES[0xf]), (0, 8));
        assert_eq!(ALIGNMENT[0x0b], 8);
        assert!(names(0).is_none());
        assert!(names(0xff).is_none());
    }
}
