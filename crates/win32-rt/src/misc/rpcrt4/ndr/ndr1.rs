//! Legacy DCE NDR1 scalar/array unmarshaling and MIDL string/copy helpers.
//! Signatures and RPC_MESSAGE / DataRepresentation rules follow OSF DCE 1.1
//! NDR and Windows SDK <rpcndr.h> / <rpcdcep.h> (Win64 layout: DataRepresentation
//! at +8, Buffer at +16, BufferLength at +24).

use super::super::{accessible, MAX_STRING};
use super::{read, stub, Result, BAD, LIMIT, UNSUPPORTED};
use std::ptr;

const DREP_CHAR_MASK: u32 = 0x0000_000f;
const DREP_INT_MASK: u32 = 0x0000_00f0;
const DREP_FLOAT_MASK: u32 = 0x0000_ff00;
const DREP_CHAR_ASCII: u32 = 0x0000_0000;
const DREP_INT_BIG_ENDIAN: u32 = 0x0000_0000;
const DREP_INT_LITTLE_ENDIAN: u32 = 0x0000_0010;
const DREP_FLOAT_IEEE: u32 = 0x0000_0000;

fn integer_swap(drep: u32) -> Result<bool> {
    match drep & DREP_INT_MASK {
        DREP_INT_LITTLE_ENDIAN => Ok(false),
        DREP_INT_BIG_ENDIAN => Ok(true),
        _ => Err(UNSUPPORTED),
    }
}

fn check_char_rep(drep: u32) -> Result<()> {
    if drep & DREP_CHAR_MASK != DREP_CHAR_ASCII {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

fn float_swap(drep: u32) -> Result<bool> {
    if drep & DREP_FLOAT_MASK != DREP_FLOAT_IEEE {
        return Err(UNSUPPORTED);
    }
    integer_swap(drep)
}

pub(in super::super) unsafe fn copy(target: usize, source: usize, size: u32) -> Result<()> {
    let len = size as usize;
    if len == 0 {
        return Ok(());
    }
    if len > LIMIT || !accessible(source, len, false) || !accessible(target, len, true) {
        return Err(BAD);
    }
    ptr::copy(source as *const u8, target as *mut u8, len);
    Ok(())
}

pub(in super::super) unsafe fn wchar_strlen(source: usize) -> Result<usize> {
    if source == 0 {
        return Err(BAD);
    }
    for i in 0..MAX_STRING {
        let addr = source.checked_add(i * 2).ok_or(BAD)?;
        if !accessible(addr, 2, false) {
            return Err(BAD);
        }
        if (addr as *const u16).read_unaligned() == 0 {
            return Ok(i);
        }
    }
    Err(BAD)
}

pub(in super::super) unsafe fn wchar_strcpy(target: usize, source: usize) -> Result<()> {
    let units = wchar_strlen(source)?;
    let bytes = (units + 1).checked_mul(2).ok_or(BAD)?;
    if !accessible(target, bytes, true) {
        return Err(BAD);
    }
    ptr::copy(source as *const u8, target as *mut u8, bytes);
    Ok(())
}

unsafe fn read_message_cursor(msg: usize) -> Result<(u32, usize)> {
    stub::access(msg, 28, true)?;
    let drep = read::<u32>(msg, 8)?;
    let buffer = read::<usize>(msg, 16)?;
    Ok((drep, buffer))
}

unsafe fn align_and_check(
    cursor: usize,
    align: usize,
    bytes: usize,
) -> Result<(usize, usize)> {
    let aligned = cursor.checked_add(align - 1).ok_or(BAD)? & !(align - 1);
    let next = aligned.checked_add(bytes).ok_or(BAD)?;
    if bytes > 0 && !accessible(aligned, bytes, false) {
        return Err(BAD);
    }
    Ok((aligned, next))
}

pub(in super::super) unsafe fn char_from_ndr(msg: usize, target: usize) -> Result<()> {
    let (drep, cursor) = read_message_cursor(msg)?;
    check_char_rep(drep)?;
    let (aligned, next) = align_and_check(cursor, 1, 1)?;
    if !accessible(target, 1, true) {
        return Err(BAD);
    }
    let byte = (aligned as *const u8).read_unaligned();
    (target as *mut u8).write_unaligned(byte);
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn short_from_ndr_temp(
    source_slot: usize,
    target: usize,
    format: u32,
) -> Result<()> {
    if !accessible(source_slot, size_of::<usize>(), true) {
        return Err(BAD);
    }
    let swap = integer_swap(format)?;
    let cursor = (source_slot as *const usize).read_unaligned();
    let (aligned, next) = align_and_check(cursor, 2, 2)?;
    if !accessible(target, 2, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u16).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u16).write_unaligned(val);
    (source_slot as *mut usize).write_unaligned(next);
    Ok(())
}

pub(in super::super) unsafe fn short_from_ndr(msg: usize, target: usize) -> Result<()> {
    let (drep, cursor) = read_message_cursor(msg)?;
    let swap = integer_swap(drep)?;
    let (aligned, next) = align_and_check(cursor, 2, 2)?;
    if !accessible(target, 2, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u16).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u16).write_unaligned(val);
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn long_from_ndr_temp(
    source_slot: usize,
    target: usize,
    format: u32,
) -> Result<()> {
    if !accessible(source_slot, size_of::<usize>(), true) {
        return Err(BAD);
    }
    let swap = integer_swap(format)?;
    let cursor = (source_slot as *const usize).read_unaligned();
    let (aligned, next) = align_and_check(cursor, 4, 4)?;
    if !accessible(target, 4, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u32).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u32).write_unaligned(val);
    (source_slot as *mut usize).write_unaligned(next);
    Ok(())
}

pub(in super::super) unsafe fn long_from_ndr(msg: usize, target: usize) -> Result<()> {
    let (drep, cursor) = read_message_cursor(msg)?;
    let swap = integer_swap(drep)?;
    let (aligned, next) = align_and_check(cursor, 4, 4)?;
    if !accessible(target, 4, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u32).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u32).write_unaligned(val);
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn enum_from_ndr(msg: usize, target: usize) -> Result<()> {
    let (drep, cursor) = read_message_cursor(msg)?;
    let swap = integer_swap(drep)?;
    let (aligned, next) = align_and_check(cursor, 2, 2)?;
    if !accessible(target, 4, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u16).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u32).write_unaligned(u32::from(val));
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn float_from_ndr(msg: usize, target: usize) -> Result<()> {
    let (drep, cursor) = read_message_cursor(msg)?;
    let swap = float_swap(drep)?;
    let (aligned, next) = align_and_check(cursor, 4, 4)?;
    if !accessible(target, 4, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u32).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u32).write_unaligned(val);
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn double_from_ndr(msg: usize, target: usize) -> Result<()> {
    let (drep, cursor) = read_message_cursor(msg)?;
    let swap = float_swap(drep)?;
    let (aligned, next) = align_and_check(cursor, 8, 8)?;
    if !accessible(target, 8, true) {
        return Err(BAD);
    }
    let raw = (aligned as *const u64).read_unaligned();
    let val = if swap { raw.swap_bytes() } else { raw };
    (target as *mut u64).write_unaligned(val);
    stub::set(msg, 16, next);
    Ok(())
}

unsafe fn array_window(
    msg: usize,
    lower: u32,
    upper: u32,
    elem_size: usize,
    target: usize,
) -> Result<(u32, usize, usize, usize, usize)> {
    if lower > upper {
        return Err(BAD);
    }
    let (drep, cursor) = read_message_cursor(msg)?;
    let count = (upper - lower) as usize;
    let bytes = count.checked_mul(elem_size).ok_or(BAD)?;
    if bytes > LIMIT {
        return Err(BAD);
    }
    let (aligned, next) = align_and_check(cursor, elem_size, bytes)?;
    let dest_offset = (lower as usize).checked_mul(elem_size).ok_or(BAD)?;
    let dest = target.checked_add(dest_offset).ok_or(BAD)?;
    if bytes > 0 && !accessible(dest, bytes, true) {
        return Err(BAD);
    }
    Ok((drep, aligned, next, dest, count))
}

pub(in super::super) unsafe fn char_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: usize,
) -> Result<()> {
    let (drep, aligned, next, dest, count) = array_window(msg, lower, upper, 1, target)?;
    check_char_rep(drep)?;
    if count > 0 {
        ptr::copy(aligned as *const u8, dest as *mut u8, count);
    }
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn short_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: usize,
) -> Result<()> {
    let (drep, aligned, next, dest, count) = array_window(msg, lower, upper, 2, target)?;
    let swap = integer_swap(drep)?;
    for i in 0..count {
        let raw = ((aligned + i * 2) as *const u16).read_unaligned();
        ((dest + i * 2) as *mut u16).write_unaligned(if swap { raw.swap_bytes() } else { raw });
    }
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn long_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: usize,
) -> Result<()> {
    let (drep, aligned, next, dest, count) = array_window(msg, lower, upper, 4, target)?;
    let swap = integer_swap(drep)?;
    for i in 0..count {
        let raw = ((aligned + i * 4) as *const u32).read_unaligned();
        ((dest + i * 4) as *mut u32).write_unaligned(if swap { raw.swap_bytes() } else { raw });
    }
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn float_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: usize,
) -> Result<()> {
    let (drep, aligned, next, dest, count) = array_window(msg, lower, upper, 4, target)?;
    let swap = float_swap(drep)?;
    for i in 0..count {
        let raw = ((aligned + i * 4) as *const u32).read_unaligned();
        ((dest + i * 4) as *mut u32).write_unaligned(if swap { raw.swap_bytes() } else { raw });
    }
    stub::set(msg, 16, next);
    Ok(())
}

pub(in super::super) unsafe fn double_array_from_ndr(
    msg: usize,
    lower: u32,
    upper: u32,
    target: usize,
) -> Result<()> {
    let (drep, aligned, next, dest, count) = array_window(msg, lower, upper, 8, target)?;
    let swap = float_swap(drep)?;
    for i in 0..count {
        let raw = ((aligned + i * 8) as *const u64).read_unaligned();
        ((dest + i * 8) as *mut u64).write_unaligned(if swap { raw.swap_bytes() } else { raw });
    }
    stub::set(msg, 16, next);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_and_midl_wchar_helpers_handle_unaligned_and_invalid_pointers() {
        unsafe {
            let mut src = [0u8; 16];
            let mut dst = [0x55u8; 16];
            for (i, b) in src.iter_mut().enumerate() {
                *b = (i as u8).wrapping_add(1);
            }
            assert_eq!(copy(dst.as_mut_ptr().add(1) as usize, src.as_ptr().add(3) as usize, 7), Ok(()));
            assert_eq!(&dst[1..8], &src[3..10]);
            assert_eq!((dst[0], dst[8]), (0x55, 0x55));
            assert_eq!(copy(0, 0, 0), Ok(()));
            assert_eq!(copy(0, src.as_ptr() as usize, 1), Err(BAD));

            let mut wide_src = [0u8; 16];
            let p_src = wide_src.as_mut_ptr().add(1).cast::<u16>();
            for (i, ch) in [b'R' as u16, b'P' as u16, b'C' as u16, 0u16].into_iter().enumerate() {
                p_src.add(i).write_unaligned(ch);
            }
            assert_eq!(wchar_strlen(p_src as usize), Ok(3));
            assert_eq!(wchar_strlen(0), Err(BAD));

            let mut wide_dst = [0xa5u8; 14];
            let p_dst = wide_dst.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(wchar_strcpy(p_dst as usize, p_src as usize), Ok(()));
            for (i, expected) in [b'R' as u16, b'P' as u16, b'C' as u16, 0u16].into_iter().enumerate() {
                assert_eq!(p_dst.add(i).read_unaligned(), expected);
            }
            assert_eq!((wide_dst[0], wide_dst[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn ndr1_scalars_and_arrays_honor_alignment_endianness_and_bounds() {
        unsafe {
            // Wire buffer (8-byte aligned base):
            //  +0: char 0x41
            //  +2: big-endian short 0x1234 (bytes 0x12, 0x34)
            //  +4: big-endian long 0x01020304
            //  +8: big-endian double 0x3ff8000000000000 (1.5)
            // +16: big-endian enum16 0x002a
            // +20: big-endian float 0x40200000 (2.5)
            let mut wire = [0u64; 8];
            let base = wire.as_mut_ptr().cast::<u8>();
            base.add(0).write(0x41);
            base.add(2).copy_from_nonoverlapping([0x12, 0x34].as_ptr(), 2);
            base.add(4).copy_from_nonoverlapping([0x01, 0x02, 0x03, 0x04].as_ptr(), 4);
            base.add(8)
                .copy_from_nonoverlapping(1.5f64.to_be_bytes().as_ptr(), 8);
            base.add(16).copy_from_nonoverlapping([0x00, 0x2a].as_ptr(), 2);
            base.add(20)
                .copy_from_nonoverlapping(2.5f32.to_be_bytes().as_ptr(), 4);

            let mut msg = [0u8; 81];
            let msg_ptr = msg.as_mut_ptr().add(1) as usize;
            stub::set(msg_ptr, 8, 0x0000_0000u32); // ASCII, big-endian, IEEE
            stub::set(msg_ptr, 16, base as usize);
            stub::set(msg_ptr, 24, 64u32);

            let mut ch = 0u8;
            assert_eq!(char_from_ndr(msg_ptr, &mut ch as *mut u8 as usize), Ok(()));
            assert_eq!(ch, 0x41);
            assert_eq!(read::<usize>(msg_ptr, 16), Ok(base as usize + 1));

            let mut sh_raw = [0u8; 4];
            let sh = sh_raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(short_from_ndr(msg_ptr, sh as usize), Ok(()));
            assert_eq!(sh.read_unaligned(), 0x1234);
            assert_eq!(read::<usize>(msg_ptr, 16), Ok(base as usize + 4));

            let mut lg = 0u32;
            assert_eq!(long_from_ndr(msg_ptr, &mut lg as *mut u32 as usize), Ok(()));
            assert_eq!(lg, 0x0102_0304);

            let mut db = 0u64;
            assert_eq!(double_from_ndr(msg_ptr, &mut db as *mut u64 as usize), Ok(()));
            assert_eq!(f64::from_bits(db), 1.5);

            let mut en = 0xffff_ffffu32;
            assert_eq!(enum_from_ndr(msg_ptr, &mut en as *mut u32 as usize), Ok(()));
            assert_eq!(en, 0x002a);

            let mut fl = 0u32;
            assert_eq!(float_from_ndr(msg_ptr, &mut fl as *mut u32 as usize), Ok(()));
            assert_eq!(f32::from_bits(fl), 2.5);

            // *_from_ndr_temp with little-endian format
            let mut cursor = base.add(1) as usize;
            let mut sh2 = 0u16;
            assert_eq!(
                short_from_ndr_temp(&mut cursor as *mut usize as usize, &mut sh2 as *mut u16 as usize, 0x10),
                Ok(())
            );
            assert_eq!(sh2, 0x3412);
            assert_eq!(cursor, base as usize + 4);
            let mut lg2 = 0u32;
            assert_eq!(
                long_from_ndr_temp(&mut cursor as *mut usize as usize, &mut lg2 as *mut u32 as usize, 0x10),
                Ok(())
            );
            assert_eq!(lg2, 0x0403_0201);

            // Array unmarshaling with lower/upper slice
            stub::set(msg_ptr, 8, 0x0000_0000u32);
            stub::set(msg_ptr, 16, base.add(4) as usize);
            let mut longs = [0x9999_9999u32; 4];
            assert_eq!(
                long_array_from_ndr(msg_ptr, 1, 2, longs.as_mut_ptr() as usize),
                Ok(())
            );
            assert_eq!(longs, [0x9999_9999, 0x0102_0304, 0x9999_9999, 0x9999_9999]);
            assert_eq!(
                long_array_from_ndr(msg_ptr, 3, 2, longs.as_mut_ptr() as usize),
                Err(BAD)
            );
            // Unsupported EBCDIC / non-IEEE float encodings fail cleanly.
            stub::set(msg_ptr, 8, 0x0000_0001u32);
            assert_eq!(char_from_ndr(msg_ptr, &mut ch as *mut u8 as usize), Err(UNSUPPORTED));
            stub::set(msg_ptr, 8, 0x0000_0110u32);
            assert_eq!(float_from_ndr(msg_ptr, &mut fl as *mut u32 as usize), Err(UNSUPPORTED));
        }
    }
}
