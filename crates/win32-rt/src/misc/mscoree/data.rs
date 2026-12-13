//! CLR native-data accessors. Adapted from Wine 12.0-rc2,
//! dlls/mscoree/mscoree_main.c, Copyright 2006 Paul Chitescu.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::kernel32::memory::inaccessible;
use crate::unwind::{raise_export_exception, STATUS_ACCESS_VIOLATION};

// All offsets are signed byte counts, including for 16-, 32- and 64-bit
// values. Marshal invalid guest accesses through SEH instead of faulting the
// native runtime. A direct native caller has no guest exception context.
macro_rules! address {
    ($entry:ident, $base:expr, $offset:expr, $width:expr, $write:expr, $fallback:expr) => {{
        let base = $base as usize;
        let offset = $offset as isize;
        let addr = base.wrapping_add_signed(offset);
        let fault = if base.checked_add_signed(offset).is_none() {
            Some(addr)
        } else {
            inaccessible(addr, $width, $write)
        };
        if let Some(bad) = fault {
            raise_export_exception(
                $entry as *const () as usize,
                "mscoree.dll",
                stringify!($entry),
                STATUS_ACCESS_VIOLATION,
                &[u64::from($write), bad as u64],
            );
            return $fallback;
        }
        addr
    }};
}

pub unsafe extern "win64" fn ND_RU1(base: *const u8, offset: i32) -> i32 {
    let addr = address!(ND_RU1, base, offset, 1, false, 0);
    i32::from((addr as *const u8).read())
}

pub unsafe extern "win64" fn ND_RI2(base: *const u8, offset: i32) -> i32 {
    let addr = address!(ND_RI2, base, offset, 2, false, 0);
    i32::from((addr as *const i16).read_unaligned())
}

pub unsafe extern "win64" fn ND_RI4(base: *const u8, offset: i32) -> i32 {
    let addr = address!(ND_RI4, base, offset, 4, false, 0);
    (addr as *const i32).read_unaligned()
}

pub unsafe extern "win64" fn ND_RI8(base: *const u8, offset: i32) -> i64 {
    let addr = address!(ND_RI8, base, offset, 8, false, 0);
    (addr as *const i64).read_unaligned()
}

pub unsafe extern "win64" fn ND_WU1(base: *mut u8, offset: i32, value: u8) {
    let addr = address!(ND_WU1, base, offset, 1, true, ());
    (addr as *mut u8).write(value);
}

pub unsafe extern "win64" fn ND_WI2(base: *mut u8, offset: i32, value: i16) {
    let addr = address!(ND_WI2, base, offset, 2, true, ());
    (addr as *mut i16).write_unaligned(value);
}

pub unsafe extern "win64" fn ND_WI4(base: *mut u8, offset: i32, value: i32) {
    let addr = address!(ND_WI4, base, offset, 4, true, ());
    (addr as *mut i32).write_unaligned(value);
}

pub unsafe extern "win64" fn ND_WI8(base: *mut u8, offset: i32, value: i64) {
    let addr = address!(ND_WI8, base, offset, 8, true, ());
    (addr as *mut i64).write_unaligned(value);
}

pub unsafe extern "win64" fn ND_CopyObjDst(src: *const u8, dst: *mut u8, offset: i32, size: i32) {
    if size == 0 {
        return;
    }
    // A negative INT becomes a huge size_t under C conversion. Check the
    // full extent first, so a wrapped address never reaches ptr::copy.
    let len = size as usize;
    let from = address!(ND_CopyObjDst, src, 0, len, false, ());
    let to = address!(ND_CopyObjDst, dst, offset, len, true, ());
    std::ptr::copy(from as *const u8, to as *mut u8, len);
}

pub unsafe extern "win64" fn ND_CopyObjSrc(src: *const u8, offset: i32, dst: *mut u8, size: i32) {
    if size == 0 {
        return;
    }
    let len = size as usize;
    let from = address!(ND_CopyObjSrc, src, offset, len, false, ());
    let to = address!(ND_CopyObjSrc, dst, 0, len, true, ());
    std::ptr::copy(from as *const u8, to as *mut u8, len);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_data_typed_exports_signed_offsets_and_unaligned_words() {
        unsafe {
            macro_rules! bind {
                ($name:ident, $ty:ty) => {{
                    let ptr = crate::lookup("mscoree.dll", stringify!($name)).unwrap();
                    let direct: $ty = $name;
                    assert_eq!(ptr, direct as *const ());
                    std::mem::transmute::<*const (), $ty>(ptr)
                }};
            }
            let read_u1 = bind!(ND_RU1, unsafe extern "win64" fn(*const u8, i32) -> i32);
            let read_i2 = bind!(ND_RI2, unsafe extern "win64" fn(*const u8, i32) -> i32);
            let read_i4 = bind!(ND_RI4, unsafe extern "win64" fn(*const u8, i32) -> i32);
            let read_i8 = bind!(ND_RI8, unsafe extern "win64" fn(*const u8, i32) -> i64);
            let write_u1 = bind!(ND_WU1, unsafe extern "win64" fn(*mut u8, i32, u8));
            let write_i2 = bind!(ND_WI2, unsafe extern "win64" fn(*mut u8, i32, i16));
            let write_i4 = bind!(ND_WI4, unsafe extern "win64" fn(*mut u8, i32, i32));
            let write_i8 = bind!(ND_WI8, unsafe extern "win64" fn(*mut u8, i32, i64));
            let mut data = [0xa5; 18];
            let base = data.as_mut_ptr().add(8);
            write_u1(base, -7, 0xfe);
            write_i2(base, -5, -321);
            write_i4(base, -3, -123456789);
            write_i8(base, 1, i64::MIN + 3);
            assert_eq!(read_u1(base, -7), 254);
            assert_eq!(read_i2(base, -5), -321);
            assert_eq!(read_i4(base, -3), -123456789);
            assert_eq!(read_i8(base, 1), i64::MIN + 3);
            assert_eq!((data[0], data[2], data[17]), (0xa5, 0xa5, 0xa5));
        }
    }

    #[test]
    fn native_data_copies_only_the_selected_bytes() {
        let to: unsafe extern "win64" fn(*const u8, *mut u8, i32, i32) = ND_CopyObjDst;
        let from: unsafe extern "win64" fn(*const u8, i32, *mut u8, i32) = ND_CopyObjSrc;
        assert_eq!(
            crate::lookup("mscoree.dll", "ND_CopyObjDst"),
            Some(to as *const ())
        );
        assert_eq!(
            crate::lookup("mscoree.dll", "ND_CopyObjSrc"),
            Some(from as *const ())
        );
        let mut data = [0xa5; 8];
        let src = [9, 8, 7, 6];
        unsafe {
            to(src.as_ptr(), data.as_mut_ptr().add(3), -2, 4);
            assert_eq!(data, [0xa5, 9, 8, 7, 6, 0xa5, 0xa5, 0xa5]);
            from(src.as_ptr(), 1, data.as_mut_ptr().add(5), 2);
            let expected = [0xa5, 9, 8, 7, 6, 8, 7, 0xa5];
            assert_eq!(data, expected);
            to(std::ptr::null(), data.as_mut_ptr(), 3, 0);
            from(src.as_ptr(), 0, data.as_mut_ptr(), -1);
            assert_eq!(data, expected);
        }
    }
}
