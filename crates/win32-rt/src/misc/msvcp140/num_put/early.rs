// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6, VC8, VC9 and VC10 num_put, including VC8's iterator prefix.

use super::*;

const fn table<const V: u32, const K: u8>(addr: *const Table<9, 2>) -> Table<9, 2> {
    let desc: &[u8] = match K {
        b'D' => b".?AV?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@",
        b'G' => b".?AV?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@",
        _ => b".?AV?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@",
    };
    Table::new(
        addr,
        [desc, b".?AVfacet@locale@std@@"],
        [
            Ptr(numeric::delete_early as *const ()),
            Ptr(do_put::<V, K, PTR> as *const ()),
            Ptr(do_put::<V, K, LONG_DOUBLE> as *const ()),
            Ptr(do_put::<V, K, DOUBLE> as *const ()),
            Ptr(do_put::<V, K, UNSIGNED_64> as *const ()),
            Ptr(do_put::<V, K, SIGNED_64> as *const ()),
            Ptr(do_put::<V, K, ULONG> as *const ()),
            Ptr(do_put::<V, K, LONG> as *const ()),
            Ptr(do_put::<V, K, BOOL> as *const ()),
        ],
    )
}

numeric::early_constructors!(9);

pub(in crate::misc) unsafe extern "win64" fn put<const V: u32, const SLOT: usize>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    word: u64,
) -> *mut OutputIterator {
    dispatch_early(V, SLOT, this, result, first, ios, fill, word)
}

pub(in crate::misc) unsafe extern "win64" fn do_put<
    const V: u32,
    const K: u8,
    const SLOT: usize,
>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    word: u64,
) -> *mut OutputIterator {
    if ios.is_null() || first.is_null() || result.is_null() {
        return ptr::null_mut();
    }
    if SLOT == BOOL && super::super::ios::legacy::flags(V, ios) & BOOLALPHA == 0 {
        return dispatch_early(
            V,
            LONG,
            this,
            result,
            first,
            ios,
            fill,
            u64::from(word as u8 != 0),
        );
    }
    let kind = numeric::early_kind(K);
    let field = format_early(V, ios, kind, Number::from_bits(SLOT, word));
    publish_early(V, result, first, kind, ios, fill, field)
}

pub(in crate::misc) unsafe extern "win64" fn iput<const V: u32, const K: u8>(
    _this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    input: *const u8,
    count: usize,
) -> *mut OutputIterator {
    if ios.is_null() || first.is_null() || result.is_null() {
        return ptr::null_mut();
    }
    let kind = numeric::early_kind(K);
    let mut bytes = Vec::new();
    if (input.is_null() && count != 0)
        || count > isize::MAX as usize / 2
        || bytes.try_reserve_exact(count).is_err()
    {
        return publish_early(V, result, first, kind, ios, fill, None);
    }
    if count != 0 {
        ptr::copy_nonoverlapping(input, bytes.as_mut_ptr(), count);
        bytes.set_len(count);
    }
    let spelling = Spelling {
        bytes,
        float: false,
        finite: true,
        extra_zeroes: 0,
    };
    let held = numeric::HeldEarlyLocale::from_ios(V, ios);
    let field = localize_early(held.view(), kind, &spelling);
    publish_early(V, result, first, kind, ios, fill, field)
}

unsafe fn emit<const V: u32, const K: u8>(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    units: impl Iterator<Item = u16>,
) -> *mut OutputIterator {
    if result.is_null() || first.is_null() {
        return ptr::null_mut();
    }
    let mut out = EarlyIterator::load(first, V);
    out.emit(V, numeric::early_kind(K), units);
    out.store(result, V);
    result
}

pub(in crate::misc) unsafe extern "win64" fn put_text<const V: u32, const K: u8>(
    _this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    input: *const u8,
    count: usize,
) -> *mut OutputIterator {
    if (input.is_null() && count != 0) || count > isize::MAX as usize >> usize::from(K != b'D') {
        return ptr::null_mut();
    }
    let units = (0..count).map(|i| {
        if K == b'D' {
            u16::from(input.add(i).read())
        } else {
            input.cast::<u16>().add(i).read_unaligned()
        }
    });
    emit::<V, K>(result, first, units)
}

pub(in crate::misc) unsafe extern "win64" fn putc<const V: u32, const K: u8>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    input: *const u8,
    count: usize,
) -> *mut OutputIterator {
    if K == b'D' {
        return put_text::<V, K>(this, result, first, input, count);
    }
    if this.is_null() || (input.is_null() && count != 0) || count > isize::MAX as usize {
        return ptr::null_mut();
    }
    let cvt = this.cast::<u8>().add(16).cast::<u64>();
    let mut state = 0u32;
    let units = (0..count).filter_map(|i| {
        let mut wc = 0;
        let n =
            super::super::codecvt::legacy::mbrtowc_100(&mut wc, input.add(i), 1, &mut state, cvt);
        (n == 1).then_some(wc)
    });
    emit::<V, K>(result, first, units)
}

pub(in crate::misc) unsafe extern "win64" fn rep<const V: u32, const K: u8>(
    _this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    unit: u16,
    count: usize,
) -> *mut OutputIterator {
    emit::<V, K>(result, first, std::iter::repeat_n(unit, count))
}

// VC9 xlocnum, num_put::_Putgrouped. Each NUL in the counted byte
// sequence is a grouping marker. A zero separator suppresses markers
// but leaves both neighboring fields intact. Each group begins a new
// _Putc conversion sequence. This also works with embedded empty groups.
unsafe fn grouped<const V: u32, const K: u8>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    input: *const u8,
    count: usize,
    separator: u16,
) -> *mut OutputIterator {
    if (K != b'D' && this.is_null())
        || (input.is_null() && count != 0)
        || count > isize::MAX as usize
    {
        return ptr::null_mut();
    }
    let mut state = 0u32;
    let units = (0..count).filter_map(|i| {
        let source = input.add(i);
        let byte = source.read();
        if byte == 0 {
            state = 0;
            return (separator != 0).then_some(separator);
        }
        if K == b'D' {
            return Some(u16::from(byte));
        }
        let cvt = this.cast::<u8>().add(16).cast::<u64>();
        let mut wc = 0;
        let n = super::super::codecvt::legacy::mbrtowc_100(&mut wc, source, 1, &mut state, cvt);
        (n == 1).then_some(wc)
    });
    emit::<V, K>(result, first, units)
}

pub(in crate::misc) unsafe extern "win64" fn char_grouped<const V: u32>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    input: *const u8,
    count: usize,
    separator: u8,
) -> *mut OutputIterator {
    grouped::<V, b'D'>(this, result, first, input, count, separator.into())
}

pub(in crate::misc) unsafe extern "win64" fn wide_grouped<const V: u32, const K: u8>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    input: *const u8,
    count: usize,
    separator: u16,
) -> *mut OutputIterator {
    grouped::<V, K>(this, result, first, input, count, separator)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140::streambuf::legacy as sb;
    use std::mem::transmute;

    unsafe fn verify<const V: u32>(tag: &str, separator: u16, capacity: usize) {
        let wide = tag != "D";
        let suffix =
            format!("{tag}V?$ostreambuf_iterator@{tag}U?$char_traits@{tag}@std@@@std@@@std@@");
        let name = format!("?_Putgrouped@?$num_put@{suffix}AEBA?AV?$ostreambuf_iterator@{tag}U?$char_traits@{tag}@std@@@2@V32@PEBD_K{tag}@Z");
        let address =
            crate::lookup(&format!("msvcp{V}.dll"), &name).unwrap_or_else(|| panic!("{name}"));

        let mut buf_bytes = [0u8; 114];
        let buf = buf_bytes.as_mut_ptr().add(1).cast();
        sb::init_empty::<V>(buf);
        let mut output_bytes = [0xabu8; 26];
        let output = output_bytes.as_mut_ptr().add(1);
        if wide {
            sb::wide_setp::<V>(buf.cast(), output.cast(), output.add(2 * capacity).cast());
        } else {
            sb::char_setp::<V>(buf, output, output.add(capacity));
        }

        let mut facet_bytes = [0u8; 25];
        let facet = facet_bytes.as_mut_ptr().add(1).cast();
        let mut source = EarlyIterator::new(buf.cast());
        source.container = std::mem::MaybeUninit::new(0x9abc);
        let mut returned = [0xcdu8; 26];
        let dst = returned.as_mut_ptr().add(1).cast::<OutputIterator>();
        let input = b"\0a\0\0bc\0d\0";
        let ptr = if wide {
            let put: unsafe extern "win64" fn(
                *const Facet,
                *mut OutputIterator,
                *const OutputIterator,
                *const u8,
                usize,
                u16,
            ) -> *mut OutputIterator = transmute(address);
            put(
                facet,
                dst,
                source.address(V),
                input.as_ptr(),
                input.len(),
                separator,
            )
        } else {
            let put: unsafe extern "win64" fn(
                *const Facet,
                *mut OutputIterator,
                *const OutputIterator,
                *const u8,
                usize,
                u8,
            ) -> *mut OutputIterator = transmute(address);
            put(
                facet,
                dst,
                source.address(V),
                input.as_ptr(),
                input.len(),
                separator as u8,
            )
        };
        assert_eq!(ptr, dst);
        let result = EarlyIterator::load(dst, V);
        if V == 80 {
            assert_eq!(result.container.assume_init(), 0x9abc);
        }
        assert_eq!(result.body.buffer, buf.cast());
        assert_eq!(source.body.failed, 0);
        assert_eq!(
            [returned[0], returned[if V == 80 { 25 } else { 17 }]],
            [0xcd; 2]
        );
        let expected = if separator == 0 {
            vec![97, 98, 99, 100]
        } else {
            vec![
                separator, 97, separator, separator, 98, 99, separator, 100, separator,
            ]
        };
        let written = expected.len().min(capacity);
        assert_eq!(result.body.failed, u8::from(written != expected.len()));
        assert_eq!(sb::pnavail::<V>(buf), (capacity - written) as i64);
        for (idx, unit) in expected.iter().copied().take(written).enumerate() {
            let actual = if wide {
                output.cast::<u16>().add(idx).read_unaligned()
            } else {
                u16::from(output.add(idx).read())
            };
            assert_eq!(actual, unit);
        }
        assert_eq!(output_bytes[0], 0xab);
        assert_eq!(output.add(written << usize::from(wide)).read(), 0xab);
    }

    #[test]
    fn grouped_output_handles_empty_groups_suppressed_delimiters_and_overflow() {
        unsafe {
            for tag in ["D", "G", "_W"] {
                for (sep, capacity) in [
                    (0, 10),
                    (if tag == "D" { 0xe9 } else { 0x202f }, 10),
                    (b',' as u16, 5),
                ] {
                    verify::<80>(tag, sep, capacity);
                    verify::<90>(tag, sep, capacity);
                    verify::<100>(tag, sep, capacity);
                }
            }
        }
    }
}
