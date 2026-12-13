//! GDI user marshaling. Adapted from Wine 12.0-rc2 dlls/combase/usrmarshal.c,
//! dlls/ole32/tests/usrmarshal.c and include/wtypes.idl.
//! Copyright 2005 Robert Shearman and 2009 Huw Davies.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! HBITMAP follows the measured Win64 layout, including a 32-bit in-process
//! handle. Wine's palette entry points are placeholders. Use the conformant
//! rpcLOGPALETTE and discriminated userHPALETTE from wtypes.idl for those.

use crate::misc::gdi32::{
    create_palette_internal, CreateBitmap, DeleteObject, GetBitmapBits, GetObjectType, GetObjectW,
    GetPaletteEntries,
};
use crate::misc::oleaut32::marshal::{
    buffer_limit, check, WireResult, BAD_STUB, INVALID_BOUND, LIMIT, OUT_OF_MEMORY,
};
use std::ptr::null_mut;

const MSHCTX_INPROC: u16 = 3;
const WDT_INPROC_CALL: u32 = 0x4874_6457;
const WDT_INPROC64_CALL: u32 = 0x5074_6457;
const WDT_REMOTE_CALL: u32 = 0x5274_6457;
const INVALID_TAG: u32 = 1733;

#[repr(C)]
#[derive(Clone, Copy)]
struct Bitmap {
    kind: i32,
    width: i32,
    height: i32,
    stride: i32,
    planes: u16,
    depth: u16,
}
const _: () = assert!(size_of::<Bitmap>() == 20);

impl Bitmap {
    fn byte_len(self) -> WireResult<usize> {
        if self.kind != 0
            || self.width <= 0
            || self.height <= 0
            || self.planes != 1
            || !matches!(self.depth, 1 | 4 | 8 | 16 | 24 | 32)
        {
            return Err(BAD_STUB);
        }
        // GetBitmapBits always packs WORD-aligned rows. A DIB section can
        // advertise the wider DWORD-aligned row width in its BITMAP header.
        let row = (self.width as usize * self.depth as usize).div_ceil(16) * 2;
        if self.stride as usize != row && self.stride as usize != row.next_multiple_of(4) {
            return Err(BAD_STUB);
        }
        row.checked_mul(self.height as usize)
            .filter(|n| *n <= LIMIT - 32)
            .ok_or(INVALID_BOUND)
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Bitmap,
    Palette,
}

#[derive(Clone, Copy)]
enum Payload {
    Handle(usize, usize),
    Pixels(Bitmap, usize),
    Colors(u32),
}

impl Payload {
    fn bytes(self) -> usize {
        match self {
            Self::Handle(bytes, _) => bytes,
            Self::Pixels(_, count) => 32 + count,
            Self::Colors(count) => 16 + count as usize * 4,
        }
    }
}

fn bounded(buffer: *const u8, len: usize, limit: usize, write: bool) -> WireResult<()> {
    if len > limit {
        return Err(INVALID_BOUND);
    }
    check(buffer, len, write)
}

impl Kind {
    unsafe fn valid(self, handle: usize) -> WireResult<()> {
        let object_type = match self {
            Self::Bitmap => 7,
            Self::Palette => 5,
        };
        if handle != 0 && GetObjectType(handle) != object_type {
            return Err(BAD_STUB);
        }
        Ok(())
    }

    unsafe fn payload(self, flags: u32, handle: usize) -> WireResult<Payload> {
        self.valid(handle)?;
        if handle > u32::MAX as usize {
            return Err(INVALID_BOUND);
        }
        if flags as u16 == MSHCTX_INPROC || handle == 0 {
            return Ok(Payload::Handle(8, handle));
        }
        match self {
            Self::Bitmap => {
                let mut bytes = [0u8; 32];
                if GetObjectW(handle, 32, bytes.as_mut_ptr()) != 32 {
                    return Err(BAD_STUB);
                }
                let header = bytes.as_ptr().cast::<Bitmap>().read_unaligned();
                let count = header.byte_len()?;
                if GetBitmapBits(handle, 0, null_mut()) != count as i32 {
                    return Err(BAD_STUB);
                }
                Ok(Payload::Pixels(header, count))
            }
            Self::Palette => {
                let count = GetPaletteEntries(handle, 0, 0, null_mut());
                if count == 0 || count > u16::MAX as u32 {
                    return Err(BAD_STUB);
                }
                Ok(Payload::Colors(count))
            }
        }
    }

    unsafe fn marshal(
        self,
        flags: u32,
        buffer: *mut u8,
        limit: usize,
        handle: usize,
    ) -> WireResult<usize> {
        let payload = self.payload(flags, handle)?;
        let bytes = payload.bytes();
        bounded(buffer, bytes, limit, true)?;
        match payload {
            Payload::Handle(..) => {}
            Payload::Pixels(header, len) => {
                if GetBitmapBits(handle, len as i32, buffer.add(32)) != len as i32 {
                    return Err(BAD_STUB);
                }
                buffer.add(8).cast::<u32>().write_unaligned(len as u32);
                buffer.add(12).cast::<Bitmap>().write_unaligned(header);
            }
            Payload::Colors(count) => {
                if GetPaletteEntries(handle, 0, count, buffer.add(16)) != count {
                    return Err(BAD_STUB);
                }
                buffer.add(8).cast::<u32>().write_unaligned(count);
                buffer
                    .add(12)
                    .cast::<[u16; 2]>()
                    .write_unaligned([0x300, count as u16]);
            }
        }
        let tag = if flags as u16 == MSHCTX_INPROC {
            WDT_INPROC_CALL
        } else {
            WDT_REMOTE_CALL
        };
        buffer
            .cast::<[u32; 2]>()
            .write_unaligned([tag, handle as u32]);
        Ok(bytes)
    }

    unsafe fn decode(self, flags: u32, buffer: *const u8, limit: usize) -> WireResult<Payload> {
        bounded(buffer, 8, limit, false)?;
        let [tag, id] = buffer.cast::<[u32; 2]>().read_unaligned();
        // Never accept a borrowed in-process handle in a context where
        // the cleanup routine would delete it, or vice versa.
        if flags as u16 == MSHCTX_INPROC {
            let (bytes, handle) = match tag {
                WDT_INPROC_CALL => (8, id as usize),
                WDT_INPROC64_CALL => {
                    bounded(buffer, 12, limit, false)?;
                    (12, buffer.add(4).cast::<usize>().read_unaligned())
                }
                _ => return Err(INVALID_TAG),
            };
            self.valid(handle)?;
            return Ok(Payload::Handle(bytes, handle));
        }
        if tag != WDT_REMOTE_CALL {
            return Err(INVALID_TAG);
        }
        if id == 0 {
            return Ok(Payload::Handle(8, 0));
        }
        match self {
            Self::Bitmap => {
                bounded(buffer, 32, limit, false)?;
                let len = buffer.add(8).cast::<u32>().read_unaligned() as usize;
                let header = buffer.add(12).cast::<Bitmap>().read_unaligned();
                if header.byte_len()? != len {
                    return Err(BAD_STUB);
                }
                bounded(buffer, 32 + len, limit, false)?;
                Ok(Payload::Pixels(header, len))
            }
            Self::Palette => {
                bounded(buffer, 16, limit, false)?;
                let count = buffer.add(8).cast::<u32>().read_unaligned();
                let [version, entries] = buffer.add(12).cast::<[u16; 2]>().read_unaligned();
                if version != 0x300 || entries == 0 || entries as u32 != count {
                    return Err(BAD_STUB);
                }
                let bytes = 16 + count as usize * 4;
                bounded(buffer, bytes, limit, false)?;
                Ok(Payload::Colors(count))
            }
        }
    }

    unsafe fn unmarshal(
        self,
        flags: u32,
        buffer: *const u8,
        limit: usize,
    ) -> WireResult<(usize, usize)> {
        let payload = self.decode(flags, buffer, limit)?;
        let handle = match payload {
            Payload::Handle(bytes, value) => return Ok((bytes, value)),
            Payload::Pixels(header, _) => CreateBitmap(
                header.width,
                header.height,
                1,
                header.depth as u32,
                buffer.add(32),
            ),
            // Pass the checked count, never re-read a mutable guest length.
            Payload::Colors(count) => create_palette_internal(buffer.add(12), count),
        };
        if handle == 0 {
            return Err(OUT_OF_MEMORY);
        }
        Ok((payload.bytes(), handle))
    }

    unsafe fn free(self, flags: u32, handle: usize) -> WireResult<()> {
        if flags as u16 != MSHCTX_INPROC && handle != 0 {
            self.valid(handle)?;
            if DeleteObject(handle) == 0 {
                return Err(BAD_STUB);
            }
        }
        Ok(())
    }

    unsafe fn user_size(
        self,
        flags: *const u32,
        start: u32,
        slot: *const usize,
    ) -> WireResult<u32> {
        check(flags.cast(), 4, false)?;
        check(slot.cast(), 8, false)?;
        let len = self
            .payload(flags.read_unaligned(), slot.read_unaligned())?
            .bytes();
        start
            .checked_next_multiple_of(4)
            .and_then(|n| n.checked_add(len as u32))
            .ok_or(INVALID_BOUND)
    }

    unsafe fn user_marshal(
        self,
        flags: *const u32,
        buffer: *mut u8,
        slot: *const usize,
    ) -> WireResult<*mut u8> {
        check(flags.cast(), 4, false)?;
        check(slot.cast(), 8, false)?;
        let (p, limit) = window(flags, buffer, true)?;
        let bytes = self.marshal(flags.read_unaligned(), p, limit, slot.read_unaligned())?;
        Ok(p.add(bytes))
    }

    unsafe fn user_unmarshal(
        self,
        flags: *const u32,
        buffer: *mut u8,
        slot: *mut usize,
    ) -> WireResult<*mut u8> {
        check(flags.cast(), 4, false)?;
        check(slot.cast(), 8, true)?;
        let (p, limit) = window(flags, buffer, false)?;
        let (bytes, handle) = self.unmarshal(flags.read_unaligned(), p, limit)?;
        slot.write_unaligned(handle);
        Ok(p.add(bytes))
    }

    unsafe fn user_free(self, flags: *const u32, slot: *mut usize) -> WireResult<()> {
        if slot.is_null() {
            return Ok(());
        }
        check(flags.cast(), 4, false)?;
        check(slot.cast(), 8, false)?;
        self.free(flags.read_unaligned(), slot.read_unaligned())
    }
}

unsafe fn window(flags: *const u32, buffer: *mut u8, write: bool) -> WireResult<(*mut u8, usize)> {
    let limit = buffer_limit(flags, buffer, write)?;
    let pad = buffer.align_offset(4);
    Ok((
        buffer.wrapping_add(pad),
        limit.checked_sub(pad).ok_or(INVALID_BOUND)?,
    ))
}

// The STGMEDIUM codec has already aligned its cursor and owns the exception
// boundary. Report failures to it without raising through Rust allocations.
pub(crate) unsafe fn bitmap_size(flags: u32, value: usize) -> WireResult<usize> {
    Ok(Kind::Bitmap.payload(flags, value)?.bytes())
}
pub(crate) unsafe fn bitmap_marshal(
    flags: u32,
    buffer: *mut u8,
    limit: usize,
    value: usize,
) -> WireResult<usize> {
    Kind::Bitmap.marshal(flags, buffer, limit, value)
}
pub(crate) unsafe fn bitmap_unmarshal(
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<(usize, usize)> {
    Kind::Bitmap.unmarshal(flags, buffer, limit)
}
pub(crate) unsafe fn bitmap_free(flags: u32, value: usize) -> WireResult<()> {
    Kind::Bitmap.free(flags, value)
}

pub(crate) unsafe fn palette_size(flags: u32, value: usize) -> WireResult<usize> {
    Ok(Kind::Palette.payload(flags, value)?.bytes())
}
pub(crate) unsafe fn palette_marshal(
    flags: u32,
    buffer: *mut u8,
    limit: usize,
    value: usize,
) -> WireResult<usize> {
    Kind::Palette.marshal(flags, buffer, limit, value)
}
pub(crate) unsafe fn palette_unmarshal(
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<(usize, usize)> {
    Kind::Palette.unmarshal(flags, buffer, limit)
}
pub(crate) unsafe fn palette_free(flags: u32, value: usize) -> WireResult<()> {
    Kind::Palette.free(flags, value)
}

pub(crate) unsafe fn bitmap_wire_size(
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<usize> {
    Ok(Kind::Bitmap.decode(flags, buffer, limit)?.bytes())
}

pub(crate) unsafe fn palette_wire_size(
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<usize> {
    Ok(Kind::Palette.decode(flags, buffer, limit)?.bytes())
}

macro_rules! checked {
    ($entry:ident, $fallback:expr, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(code) => {
                crate::unwind::raise_export_exception(
                    $entry as *const () as usize,
                    "combase.dll",
                    stringify!($entry),
                    code,
                    &[],
                );
                $fallback
            }
        }
    };
}

pub unsafe extern "win64" fn HBITMAP_UserSize(
    flags: *const u32,
    start: u32,
    slot: *const usize,
) -> u32 {
    checked!(
        HBITMAP_UserSize,
        start,
        Kind::Bitmap.user_size(flags, start, slot)
    )
}
pub unsafe extern "win64" fn HBITMAP_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    slot: *const usize,
) -> *mut u8 {
    checked!(
        HBITMAP_UserMarshal,
        buffer,
        Kind::Bitmap.user_marshal(flags, buffer, slot)
    )
}
pub unsafe extern "win64" fn HBITMAP_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    slot: *mut usize,
) -> *mut u8 {
    checked!(
        HBITMAP_UserUnmarshal,
        buffer,
        Kind::Bitmap.user_unmarshal(flags, buffer, slot)
    )
}
pub unsafe extern "win64" fn HBITMAP_UserFree(flags: *const u32, slot: *mut usize) {
    checked!(HBITMAP_UserFree, (), Kind::Bitmap.user_free(flags, slot))
}
pub unsafe extern "win64" fn HPALETTE_UserSize(
    flags: *const u32,
    start: u32,
    slot: *const usize,
) -> u32 {
    checked!(
        HPALETTE_UserSize,
        start,
        Kind::Palette.user_size(flags, start, slot)
    )
}
pub unsafe extern "win64" fn HPALETTE_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    slot: *const usize,
) -> *mut u8 {
    checked!(
        HPALETTE_UserMarshal,
        buffer,
        Kind::Palette.user_marshal(flags, buffer, slot)
    )
}
pub unsafe extern "win64" fn HPALETTE_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    slot: *mut usize,
) -> *mut u8 {
    checked!(
        HPALETTE_UserUnmarshal,
        buffer,
        Kind::Palette.user_unmarshal(flags, buffer, slot)
    )
}
pub unsafe extern "win64" fn HPALETTE_UserFree(flags: *const u32, slot: *mut usize) {
    checked!(HPALETTE_UserFree, (), Kind::Palette.user_free(flags, slot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::CreatePalette;

    #[test]
    fn bitmap_user_marshal_matches_win64_offsets_and_ownership() {
        unsafe {
            let mut words = [0xa5a5a5a5u32; 24];
            let base = words.as_mut_ptr().cast::<u8>();
            let source = std::array::from_fn::<_, 32, _>(|i| i as u8 ^ 0x65);
            let handle = CreateBitmap(16, 16, 1, 1, source.as_ptr());
            assert_ne!(handle, 0);
            let mut slots = [0u8; 18];
            let input = slots.as_mut_ptr().add(1).cast::<usize>();
            let output = slots.as_mut_ptr().add(9).cast::<usize>();
            input.write_unaligned(handle);
            let mut context = [0u32; 8];
            let flags = context.as_mut_ptr();
            flags.write(3 | 0x100000);
            assert_eq!(HBITMAP_UserSize(flags, 1, input), 12);
            assert_eq!(HBITMAP_UserMarshal(flags, base.add(1), input), base.add(12));
            assert_eq!(
                words[..4],
                [0xa5a5a5a5, WDT_INPROC_CALL, handle as u32, 0xa5a5a5a5]
            );
            assert_eq!(
                HBITMAP_UserUnmarshal(flags, base.add(1), output),
                base.add(12)
            );
            assert_eq!(output.read_unaligned(), handle);
            HBITMAP_UserFree(flags, output);
            assert_eq!(GetObjectType(handle), 7);
            flags.write(0);
            assert_eq!(HBITMAP_UserSize(flags, 1, input), 68);
            assert_eq!(HBITMAP_UserMarshal(flags, base.add(1), input), base.add(68));
            assert_eq!(words[..4], [0xa5a5a5a5, WDT_REMOTE_CALL, handle as u32, 32]);
            assert_eq!(words[4..9], [0, 16, 16, 2, 0x0001_0001]);
            assert_eq!(base.add(36).cast::<[u8; 32]>().read_unaligned(), source);
            assert_eq!(words[17], 0xa5a5a5a5);
            assert_eq!(
                HBITMAP_UserUnmarshal(flags, base.add(1), output),
                base.add(68)
            );
            let copy = output.read_unaligned();
            assert_ne!(copy, handle);
            let mut pixels = [0u8; 32];
            assert_eq!(GetBitmapBits(copy, 32, pixels.as_mut_ptr()), 32);
            assert_eq!(pixels, source);
            HBITMAP_UserFree(flags, output);
            assert_eq!(GetObjectType(copy), 0);
            assert_eq!(DeleteObject(handle), 1);
        }
    }

    #[test]
    fn bitmap_rejects_invalid_stride_counts_context_and_truncation() {
        unsafe {
            let mut wire = [WDT_REMOTE_CALL, 1, 4, 0, 8, 2, 2, 0x0001_0001, 0xffff];
            let p = wire.as_mut_ptr().cast::<u8>();
            assert_eq!(bitmap_wire_size(0, p, 36), Ok(36));
            assert_eq!(bitmap_unmarshal(0, p, 35), Err(INVALID_BOUND));
            assert_eq!(bitmap_unmarshal(3, p, 36), Err(INVALID_TAG));
            p.cast::<u32>().add(6).write(3);
            assert_eq!(bitmap_unmarshal(0, p, 36), Err(BAD_STUB));
            p.cast::<u32>().add(6).write(2);
            p.cast::<u32>().add(2).write(2);
            assert_eq!(bitmap_unmarshal(0, p, 36), Err(BAD_STUB));
            p.cast::<u32>().add(1).write(0);
            assert_eq!(bitmap_unmarshal(0, p, 8), Ok((8, 0)));
            assert_eq!(bitmap_marshal(3, p, 7, 0), Err(INVALID_BOUND));
            assert_eq!(wire[0], WDT_REMOTE_CALL);
            assert_eq!(Kind::Bitmap.user_size(&3, u32::MAX, &0), Err(INVALID_BOUND));
        }
    }

    #[test]
    fn palette_round_trip_checks_conformant_count_and_forward_addresses() {
        unsafe {
            let data = [0x0002_0300u32, 0x003a_4834, 0x0156_7890];
            let handle = CreatePalette(data.as_ptr().cast());
            assert_ne!(handle, 0);
            assert_eq!(bitmap_size(0, handle), Err(BAD_STUB));
            let context = [0u32; 8];
            let flags = context.as_ptr();
            let mut words = [0u32; 6];
            let p = words.as_mut_ptr().cast();
            assert_eq!(HPALETTE_UserSize(flags, 0, &handle), 24);
            assert_eq!(HPALETTE_UserMarshal(flags, p, &handle), p.add(24));
            assert_eq!(words[..3], [WDT_REMOTE_CALL, handle as u32, 2]);
            assert_eq!(words[3..], data);
            assert_eq!(palette_wire_size(0, p, 24), Ok(24));
            let mut copy = 0;
            assert_eq!(HPALETTE_UserUnmarshal(flags, p, &mut copy), p.add(24));
            assert_ne!(copy, handle);
            let mut colors = [0u32; 2];
            assert_eq!(GetPaletteEntries(copy, 0, 2, colors.as_mut_ptr().cast()), 2);
            assert_eq!(colors, data[1..]);
            HPALETTE_UserFree(flags, &mut copy);
            assert_eq!(GetObjectType(copy), 0);
            assert_eq!(DeleteObject(handle), 1);
            p.cast::<u32>().add(2).write(1);
            assert_eq!(Kind::Palette.unmarshal(0, p, 24), Err(BAD_STUB));
            for (name, addr) in [
                ("HBITMAP_UserSize", HBITMAP_UserSize as *const ()),
                ("HBITMAP_UserMarshal", HBITMAP_UserMarshal as *const ()),
                ("HBITMAP_UserUnmarshal", HBITMAP_UserUnmarshal as *const ()),
                ("HBITMAP_UserFree", HBITMAP_UserFree as *const ()),
                ("HPALETTE_UserSize", HPALETTE_UserSize as *const ()),
                ("HPALETTE_UserMarshal", HPALETTE_UserMarshal as *const ()),
                (
                    "HPALETTE_UserUnmarshal",
                    HPALETTE_UserUnmarshal as *const (),
                ),
                ("HPALETTE_UserFree", HPALETTE_UserFree as *const ()),
            ] {
                for dll in ["ole32.dll", "combase.dll"] {
                    assert_eq!(crate::lookup(dll, name), Some(addr), "{dll}!{name}");
                }
            }
        }
    }
}
