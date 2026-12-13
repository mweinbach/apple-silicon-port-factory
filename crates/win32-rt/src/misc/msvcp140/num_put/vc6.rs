// VC6's num_put helpers are static members. In particular an iterator
// result lives in RCX and the by-value iterator is indirect in RDX. The
// two _Ifmt overloads predate the I64 / ll qualifier conversion.

use super::*;

pub(in crate::misc) unsafe extern "win64" fn ffmt(dest: *mut u8, spec: u32, flags: i32) -> *mut u8 {
    if !dest.is_null() {
        let mut bytes = format_start(flags, SHOW_POINT);
        bytes.extend_from_slice(b".*");
        if spec as u8 != 0 {
            bytes.push(spec as u8);
        }
        // The old formatter uses lowercase conversions even for uppercase
        // streams. A combined fixed and scientific field selects general.
        bytes.push(match flags & FLOAT_FIELD {
            SCIENTIFIC => b'e',
            FIXED => b'f',
            _ => b'g',
        });
        bytes.push(0);
        ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
    }
    dest
}

unsafe fn integer_format(dest: *mut u8, prefix: u8, spec: u8, flags: i32) -> *mut u8 {
    if !dest.is_null() {
        let mut bytes = format_start(flags, SHOW_BASE);
        bytes.push(prefix);
        bytes.push(match flags & BASE {
            OCT => b'o',
            HEX if flags & UPPER != 0 => b'X',
            HEX => b'x',
            _ => spec,
        });
        bytes.push(0);
        ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
    }
    dest
}

pub(in crate::misc) unsafe extern "win64" fn ifmt(dest: *mut u8, spec: u32, flags: i32) -> *mut u8 {
    integer_format(dest, b'l', spec as u8, flags)
}

pub(in crate::misc) unsafe extern "win64" fn ifmt_text(
    dest: *mut u8,
    spec: *const u8,
    flags: i32,
) -> *mut u8 {
    if spec.is_null() || dest.is_null() {
        return ptr::null_mut();
    }
    let prefix = spec.read();
    let conversion = if !matches!(flags & BASE, OCT | HEX) {
        spec.add(1).read()
    } else {
        0
    };
    integer_format(dest, prefix, conversion, flags)
}

pub(in crate::misc) unsafe extern "win64" fn iput<const K: u8>(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u32,
    src: *const u8,
    count: usize,
) -> *mut OutputIterator {
    early::iput::<60, K>(
        ptr::null(),
        result,
        first,
        ios,
        if K == b'D' {
            u16::from(fill as u8)
        } else {
            fill as u16
        },
        src,
        count,
    )
}

// VC6 tries each character even when a previous output failed. Retain
// that sticky failure bit in the indirect result, including if an
// overflow override subsequently recovers.
unsafe fn emit<const WIDE: bool>(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    count: usize,
    unit: impl Fn(usize) -> u16,
) -> *mut OutputIterator {
    if result.is_null() || first.is_null() {
        return ptr::null_mut();
    }
    let mut out = first.read_unaligned();
    if out.buffer.is_null() {
        if count != 0 {
            out.failed = 1;
        }
    } else {
        for i in 0..count {
            if !super::super::streambuf::legacy::write_unit(60, out.buffer, WIDE, unit(i)) {
                out.failed = 1;
            }
        }
    }
    result.write_unaligned(out);
    result
}

pub(in crate::misc) unsafe extern "win64" fn put<const WIDE: bool, const NARROW_INPUT: bool>(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    src: *const u8,
    count: usize,
) -> *mut OutputIterator {
    if (src.is_null() && count != 0) || count > isize::MAX as usize >> usize::from(!NARROW_INPUT) {
        return ptr::null_mut();
    }
    emit::<WIDE>(result, first, count, |i| {
        if !NARROW_INPUT {
            src.cast::<u16>().add(i).read_unaligned()
        } else if WIDE {
            crate::ucrt::convert::btowc(i32::from(src.add(i).read() as i8))
        } else {
            u16::from(src.add(i).read())
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn rep<const WIDE: bool>(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    unit: u32,
    count: usize,
) -> *mut OutputIterator {
    let value = if WIDE {
        unit as u16
    } else {
        u16::from(unit as u8)
    };
    emit::<WIDE>(result, first, count, |_| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vc6_formatters_use_lowercase_float_and_short_qualifiers() {
        unsafe {
            let mut storage = [0x69u8; 10];
            let dst = storage.as_mut_ptr().add(1);
            assert_eq!(ffmt(dst, 0x12ab_004c, 0x1034), dst);
            assert_eq!(&storage[1..9], b"%+#.*Le\0");
            assert_eq!(ffmt(dst, 0, 0x3004), dst);
            assert_eq!(&storage[1..6], b"%.*g\0");
            assert_eq!(ifmt(dst, b'u' as u32, 0x082c), dst);
            assert_eq!(&storage[1..7], b"%+#lX\0");
            assert_eq!(ifmt_text(dst, b"Lu".as_ptr(), 0x0400), dst);
            assert_eq!(&storage[1..5], b"%Lo\0");
            assert_eq!(ifmt_text(dst, b"lu".as_ptr(), 0), dst);
            assert_eq!(&storage[1..5], b"%lu\0");
            assert!(ifmt_text(dst, ptr::null(), 0).is_null());
            assert_eq!([storage[0], storage[9]], [0x69; 2]);
        }
    }
}
