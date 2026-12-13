//! NDR32 discriminated unions, adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_marshall.c (Copyright 2002 Greg Turner, 2003-2006
//! CodeWeavers, LGPL-2.1-or-later) and include/ndrtypes.h.
//!
//! An encapsulated union has a discriminator in the caller's record.
//! A non-encapsulated union uses a correlation expression instead. Both
//! carry the discriminator on the wire. Only scalar and flat arms can be
//! handled without deferred pointer traversal.

use super::values::Bound;
use super::*;

const INVALID_TAG: i32 = 1733;
const MAX_COUNT: usize = 104;
const MEMORY_SIZE: usize = 44;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Encapsulated,
    NonEncapsulated,
}

pub(in super::super) struct Union {
    switch: u8,
    pub(in super::super) wire_width: usize,
    native_width: usize,
    pub(in super::super) increment: usize,
    correlation: Option<Bound>,
    pub(in super::super) table: usize,
    pub(in super::super) storage: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Arm {
    align: usize,
    bytes: usize,
    native: usize,
    fc: Option<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Wire {
    tag: u32,
    arm: Arm,
    cursor: usize,
    switch: usize,
    data: usize,
    end: usize,
}

unsafe fn relative(field: usize) -> Result<usize> {
    field
        .checked_add_signed(read::<i16>(field, 0)? as isize)
        .ok_or(BAD)
}

unsafe fn tag_value(base: usize, width: usize) -> Result<u32> {
    match width {
        1 => Ok(read::<u8>(base, 0)? as u32),
        2 => Ok(read::<u16>(base, 0)? as u32),
        4 => read(base, 0),
        _ => Err(BAD),
    }
}

impl Union {
    pub(in super::super) unsafe fn parse(form: Form, stub: usize, format: usize) -> Result<Self> {
        let [fc, flags] = read::<[u8; 2]>(format, 0)?;
        let (switch, increment, correlation, table) = match (form, fc) {
            (Form::Encapsulated, 0x2a) => {
                let increment = (flags >> 4) as usize;
                if !matches!(increment, 1 | 2 | 4 | 8) {
                    return Err(BAD);
                }
                (
                    flags & 15,
                    increment,
                    None,
                    format.checked_add(2).ok_or(BAD)?,
                )
            }
            (Form::NonEncapsulated, 0x2b) => {
                let extra = read::<u8>(stub, 96)?;
                if !matches!(extra, 0 | 2) {
                    return Err(UNSUPPORTED);
                }
                let field = format.checked_add(6 + extra as usize).ok_or(BAD)?;
                (flags, 0, Some(Bound::parse(format, 2)?), relative(field)?)
            }
            _ => return Err(BAD),
        };
        if !matches!(switch, 1..=9 | 13 | 14) {
            return Err(UNSUPPORTED);
        }
        let (wire_width, native_width) = scalar_layout(switch)?;
        if increment != 0 && increment < native_width {
            return Err(BAD);
        }
        let storage = read::<u16>(table, 0)? as usize;
        Ok(Self {
            switch,
            wire_width,
            native_width,
            increment,
            correlation,
            table,
            storage,
        })
    }

    unsafe fn tag(&self, stub: usize, memory: usize) -> Result<u32> {
        let tag = match self.correlation {
            None => tag_value(memory, self.native_width)?,
            Some(bound) => {
                u32::try_from(bound.get(stub, memory, false)?).map_err(|_| INVALID_TAG)?
            }
        };
        if self.switch == 13 && tag > i16::MAX as u32 {
            return Err(1781);
        }
        if (self.wire_width == 1 && tag > 255) || (self.wire_width == 2 && tag > 65535) {
            return Err(INVALID_TAG);
        }
        Ok(tag)
    }

    unsafe fn save_tag(&self, stub: usize, tag: u32) {
        if self.correlation.is_some() {
            set(stub, MAX_COUNT, tag as usize);
        }
    }

    pub(in super::super) unsafe fn select(&self, tag: u32) -> Result<(usize, u16)> {
        // A packed selector consists of a 4-byte tag and a 2-byte arm
        // descriptor. The trailing default has no tag field.
        let count = (read::<u16>(self.table, 2)? & 0x0fff) as usize;
        let entries = self.table.checked_add(4).ok_or(BAD)?;
        access(entries, count * 6 + 2, false)?;
        let mut field = entries + count * 6;
        let mut matched = false;
        for i in 0..count {
            let entry = entries + i * 6;
            if (entry as *const u32).read_unaligned() == tag {
                field = entry + 4;
                matched = true;
                break;
            }
        }
        let ty = (field as *const u16).read_unaligned();
        if ty == 0xffff && !matched {
            return Err(INVALID_TAG);
        }
        Ok((field, ty))
    }

    unsafe fn arm(&self, stub: usize, tag: u32) -> Result<Arm> {
        let (field, ty) = self.select(tag)?;
        self.describe(stub, field, ty)
    }

    unsafe fn describe(&self, stub: usize, field: usize, ty: u16) -> Result<Arm> {
        let arm = match ty {
            0 => Arm {
                align: 1,
                bytes: 0,
                native: 0,
                fc: None,
            },
            0x8000..=0x80ff => {
                let fc = ty as u8;
                let (bytes, native) = scalar_layout(fc)?;
                Arm {
                    align: bytes,
                    bytes,
                    native,
                    fc: Some(fc),
                }
            }
            _ => {
                let (align, bytes) = values::flat_arm(stub, relative(field)?)?;
                Arm {
                    align,
                    bytes,
                    native: bytes,
                    fc: None,
                }
            }
        };
        if arm.native > self.storage {
            return Err(BAD);
        }
        Ok(arm)
    }

    unsafe fn layout(&self, stub: usize, cursor: usize, tag: u32) -> Result<Wire> {
        let arm = self.arm(stub, tag)?;
        let switch = cursor
            .checked_next_multiple_of(self.increment.max(self.wire_width))
            .ok_or(BAD)?;
        let data = switch
            .checked_add(self.wire_width)
            .ok_or(BAD)?
            .checked_next_multiple_of(arm.align)
            .ok_or(BAD)?;
        let end = data.checked_add(arm.bytes).ok_or(BAD)?;
        Ok(Wire {
            tag,
            arm,
            cursor,
            switch,
            data,
            end,
        })
    }

    unsafe fn incoming(&self, stub: usize) -> Result<Wire> {
        let head = window(
            stub,
            self.increment.max(self.wire_width),
            self.wire_width,
            false,
        )?;
        let tag = tag_value(head.aligned, self.wire_width)?;
        let wire = self.layout(stub, head.cursor, tag)?;
        if window(stub, 1, wire.end - wire.cursor, false)?.cursor != wire.cursor {
            return Err(BAD);
        }
        Ok(wire)
    }

    fn size(&self) -> usize {
        self.increment + self.storage
    }
}

pub(super) unsafe fn wire_end(form: Form, stub: usize, format: usize) -> Result<usize> {
    Ok(Union::parse(form, stub, format)?.incoming(stub)?.end)
}

pub(super) unsafe fn output_size(form: Form, stub: usize, format: usize) -> Result<usize> {
    // An incomplete [out] argument need not contain a valid switch.
    // Clear it only if every arm is known to contain no owned resources.
    let desc = Union::parse(form, stub, format)?;
    let count = (read::<u16>(desc.table, 2)? & 0x0fff) as usize;
    let entries = desc.table.checked_add(4).ok_or(BAD)?;
    access(entries, count * 6 + 2, false)?;
    for i in 0..=count {
        let field = entries + i * 6 + if i == count { 0 } else { 4 };
        let ty = read::<u16>(field, 0)?;
        if i != count || ty != 0xffff {
            desc.describe(stub, field, ty)?;
        }
    }
    Ok(desc.size())
}

pub unsafe fn buffer_size(form: Form, stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, MAX_COUNT + 8, true)?;
    let desc = Union::parse(form, stub, format)?;
    let tag = desc.tag(stub, memory)?;
    let wire = desc.layout(stub, read::<u32>(stub, LENGTH)? as usize, tag)?;
    let end = u32::try_from(wire.end).map_err(|_| BAD)?;
    desc.save_tag(stub, tag);
    set(stub, LENGTH, end);
    Ok(())
}

pub unsafe fn memory_size(form: Form, stub: usize, format: usize) -> Result<u32> {
    access(stub, MEMORY_SIZE + 4, true)?;
    let desc = Union::parse(form, stub, format)?;
    let wire = desc.incoming(stub)?;
    // The wire includes only the selected arm. Allocation must accommodate
    // every legal arm and, when present, the in-memory switch and padding.
    let size = desc.size() as u32;
    let total = read::<u32>(stub, MEMORY_SIZE)?
        .checked_add(size)
        .ok_or(BAD)?;
    set(stub, MEMORY_SIZE, total);
    set(stub, BUFFER, wire.end);
    Ok(size)
}

pub unsafe fn marshal(form: Form, stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    access(stub, MAX_COUNT + 8, true)?;
    let desc = Union::parse(form, stub, format)?;
    let tag = desc.tag(stub, memory)?;
    let wire = desc.layout(stub, read(stub, BUFFER)?, tag)?;
    if window(stub, 1, wire.end - wire.cursor, true)?.cursor != wire.cursor {
        return Err(BAD);
    }
    if wire.arm.bytes != 0 {
        let src = memory.checked_add(desc.increment).ok_or(BAD)?;
        access(src, wire.arm.native, false)?;
        if wire.arm.fc == Some(13) && read::<u32>(src, 0)? > i16::MAX as u32 {
            return Err(1781);
        }
        ptr::copy(src as *const u8, wire.data as *mut u8, wire.arm.bytes);
    }
    ptr::write_bytes(wire.cursor as *mut u8, 0, wire.data - wire.cursor);
    ptr::copy_nonoverlapping(
        tag.to_le_bytes().as_ptr(),
        wire.switch as *mut u8,
        desc.wire_width,
    );
    desc.save_tag(stub, tag);
    set(stub, BUFFER, wire.end);
    Ok(ptr::null_mut())
}

pub unsafe fn unmarshal(
    form: Form,
    stub: usize,
    slot: usize,
    format: usize,
    force: bool,
) -> Result<*mut u8> {
    access(stub, BUFFER + 8, true)?;
    access(slot, size_of::<usize>(), true)?;
    let desc = Union::parse(form, stub, format)?;
    let wire = desc.incoming(stub)?;
    let mut dst = read::<usize>(slot, 0)?;
    let fresh = force || dst == 0;
    if fresh {
        dst = allocate(stub, desc.size())? as usize;
        access(stub, BUFFER + 8, true)?;
        access(slot, size_of::<usize>(), true)?;
        if desc.incoming(stub)? != wire {
            return Err(BAD);
        }
    }
    access(dst, desc.size(), true)?;
    let arm_dst = dst + desc.increment;
    if wire.arm.bytes != 0 {
        ptr::copy(wire.data as *const u8, arm_dst as *mut u8, wire.arm.bytes);
        if wire.arm.native != wire.arm.bytes {
            let extend =
                if wire.arm.fc == Some(0xb8) && ((arm_dst + 3) as *const u8).read() & 0x80 != 0 {
                    0xff
                } else {
                    0
                };
            ptr::write_bytes(
                (arm_dst + wire.arm.bytes) as *mut u8,
                extend,
                wire.arm.native - wire.arm.bytes,
            );
        }
    }
    if desc.increment != 0 {
        ptr::copy_nonoverlapping(
            wire.tag.to_le_bytes().as_ptr(),
            dst as *mut u8,
            desc.native_width,
        );
    }
    if fresh {
        if desc.increment != 0 {
            ptr::write_bytes(
                (dst + desc.native_width) as *mut u8,
                0,
                desc.increment - desc.native_width,
            );
        }
        ptr::write_bytes(
            (arm_dst + wire.arm.native) as *mut u8,
            0,
            desc.storage - wire.arm.native,
        );
    }
    set(slot, 0, dst);
    set(stub, BUFFER, wire.end);
    Ok(ptr::null_mut())
}

pub unsafe fn free(form: Form, stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, MAX_COUNT + 8, true)?;
    let desc = Union::parse(form, stub, format)?;
    let tag = desc.tag(stub, memory)?;
    // Only embedded pointers are released. Reject an unsupported active
    // arm without following a guest address or freeing the outer union.
    desc.arm(stub, tag)?;
    desc.save_tag(stub, tag);
    Ok(())
}
