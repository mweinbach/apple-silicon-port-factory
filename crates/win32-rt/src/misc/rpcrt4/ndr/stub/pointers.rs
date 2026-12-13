//! Local NDR32 top-level pointer operations. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_marshall.c, Copyright 2002 Greg Turner, 2003-2006
//! CodeWeavers. LGPL-2.1-or-later. Pointer flags are from include/ndrtypes.h.

use super::super::super::NdrOleFree;
use super::super::full_pointer;
use super::values::Kind;
use super::*;

const UNIQUE_COUNT: usize = 98;
const TABLE: usize = 176;
const MEMORY_SIZE: usize = 44;
const NULL_REF: i32 = 1780;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ref,
    Unique,
    Object,
    Full,
}

#[derive(Clone, Copy)]
enum Target {
    Scalar(u8),
    Indirect(usize),
    Range(u8),
    Aggregate(Kind),
    Complex(complex::Form),
    Union(unions::Form),
}

struct Descriptor {
    mode: Mode,
    flags: u8,
    target: Target,
    format: usize,
}

impl Descriptor {
    unsafe fn parse(pointer: usize) -> Result<Self> {
        let [fc, flags] = read::<[u8; 2]>(pointer, 0)?;
        let mode = match fc {
            0x11 => Mode::Ref,
            0x12 => Mode::Unique,
            0x13 => Mode::Object,
            0x14 => Mode::Full,
            _ => return Err(BAD),
        };
        // FC_ALLOCATE_ALL_NODES needs a separate ownership model.
        if flags & !0x1e != 0 || (flags & 0x10 != 0 && mode != Mode::Ref) {
            return Err(UNSUPPORTED);
        }
        let anchor = pointer.checked_add(2).ok_or(BAD)?;
        let format = if flags & 8 != 0 {
            anchor
        } else {
            anchor
                .checked_add_signed(read::<i16>(anchor, 0)? as isize)
                .ok_or(BAD)?
        };
        let target = match (flags & 0x10 != 0, read::<u8>(format, 0)?) {
            // The common [out] wrapper is a reference to a unique pointer.
            // Check both levels before any allocation. Requiring FC_UP
            // here prevents cyclic format strings from causing recursion.
            (true, 0x12) => {
                let inner = Self::parse(format)?;
                let Target::Scalar(fc) = inner.target else {
                    return Err(UNSUPPORTED);
                };
                let (wire, native) = scalar_layout(fc)?;
                if wire != native {
                    return Err(UNSUPPORTED);
                }
                return Ok(Self {
                    mode,
                    flags,
                    target: Target::Indirect(wire),
                    format,
                });
            }
            (true, _) => return Err(UNSUPPORTED),
            (false, fc) => fc,
        };
        let target = match target {
            fc @ (1..=14 | 16 | 0xb8 | 0xb9) => Target::Scalar(fc),
            0x15 => Target::Aggregate(Kind::SimpleStruct),
            0x17 => Target::Aggregate(Kind::ConformantStruct),
            0x19 => Target::Aggregate(Kind::ConformantVaryingStruct),
            0x1a => Target::Complex(complex::Form::Struct),
            0x1b => Target::Aggregate(Kind::ConformantArray),
            0x1c => Target::Aggregate(Kind::ConformantVaryingArray),
            0x1d | 0x1e => Target::Aggregate(Kind::FixedArray),
            0x1f | 0x20 => Target::Aggregate(Kind::VaryingArray),
            0x21 => Target::Complex(complex::Form::Array),
            0x22 | 0x25 => Target::Aggregate(Kind::ConformantString),
            0x26 | 0x29 => Target::Aggregate(Kind::NonConformantString),
            0x2a => Target::Union(unions::Form::Encapsulated),
            0x2b => Target::Union(unions::Form::NonEncapsulated),
            0xb7 => {
                let scalar = read::<u8>(format, 1)? & 15;
                if !matches!(scalar, 1..=9 | 13 | 14) {
                    return Err(1766);
                }
                Target::Range(scalar)
            }
            _ => return Err(UNSUPPORTED),
        };
        Ok(Self {
            mode,
            flags,
            target,
            format,
        })
    }

    unsafe fn header(&self, stub: usize, writing: bool) -> Result<Option<Window>> {
        if self.mode == Mode::Ref {
            Ok(None)
        } else {
            Ok(Some(window(stub, 4, 4, writing)?))
        }
    }

    unsafe fn read_id(&self, stub: usize) -> Result<(usize, usize, u32)> {
        if let Some(h) = self.header(stub, false)? {
            Ok((h.cursor, h.next, read(h.aligned, 0)?))
        } else {
            let cursor = read(stub, BUFFER)?;
            Ok((cursor, cursor, 1))
        }
    }

    unsafe fn size_data(&self, stub: usize, pointer: usize) -> Result<()> {
        match self.target {
            Target::Scalar(fc) | Target::Range(fc) => {
                let wire = scalar_layout(fc)?.0 as u32;
                let len = read::<u32>(stub, LENGTH)?
                    .checked_next_multiple_of(wire)
                    .and_then(|n| n.checked_add(wire))
                    .ok_or(BAD)?;
                set(stub, LENGTH, len);
                Ok(())
            }
            Target::Aggregate(kind) => values::buffer_size(kind, stub, pointer, self.format),
            Target::Indirect(_) => buffer_size(stub, read(pointer, 0)?, self.format),
            Target::Complex(form) => complex::buffer_size(form, stub, pointer, self.format),
            Target::Union(form) => unions::buffer_size(form, stub, pointer, self.format),
        }
    }

    unsafe fn size_memory(&self, stub: usize) -> Result<()> {
        match self.target {
            Target::Scalar(fc) | Target::Range(fc) => {
                let (wire, native) = scalar_layout(fc)?;
                let span = window(stub, wire, wire, false)?;
                let size = read::<u32>(stub, MEMORY_SIZE)?
                    .checked_add(native as u32)
                    .ok_or(BAD)?;
                set(stub, MEMORY_SIZE, size);
                set(stub, BUFFER, span.next);
            }
            Target::Aggregate(kind) => {
                values::memory_size(kind, stub, self.format)?;
            }
            Target::Indirect(_) => {
                let size = read::<u32>(stub, MEMORY_SIZE)?.checked_add(8).ok_or(BAD)?;
                set(stub, MEMORY_SIZE, size);
                memory_size(stub, self.format)?;
            }
            Target::Complex(form) => {
                complex::memory_size(form, stub, self.format)?;
            }
            Target::Union(form) => {
                unions::memory_size(form, stub, self.format)?;
            }
        }
        Ok(())
    }

    unsafe fn write_data(&self, stub: usize, memory: usize) -> Result<()> {
        match self.target {
            Target::Scalar(fc) | Target::Range(fc) => simple(stub, memory, fc, true),
            Target::Aggregate(kind) => values::marshal(kind, stub, memory, self.format).map(|_| ()),
            Target::Indirect(_) => marshal(stub, read(memory, 0)?, self.format).map(|_| ()),
            Target::Complex(form) => complex::marshal(form, stub, memory, self.format).map(|_| ()),
            Target::Union(form) => unions::marshal(form, stub, memory, self.format).map(|_| ()),
        }
    }

    unsafe fn read_data(&self, stub: usize, source: usize, client: bool) -> Result<usize> {
        // NdrPointerUnmarshall honors a client's existing referent even
        // when fMustAlloc is set. A server starts with a fresh destination.
        let mut dst = if client { source } else { 0 };
        let force = self.mode == Mode::Object || (client && dst == 0);
        let slot = &mut dst as *mut usize as usize;
        match self.target {
            Target::Scalar(fc) => {
                let (wire, native) = scalar_layout(fc)?;
                let span = window(stub, wire, wire, false)?;
                if !force && dst == 0 && wire == native {
                    set(stub, BUFFER, span.next);
                    return Ok(span.aligned);
                }
                if force || dst == 0 {
                    dst = allocate(stub, native)? as usize;
                    if read::<usize>(stub, BUFFER)? != span.cursor {
                        return Err(BAD);
                    }
                }
                simple(stub, dst, fc, false)?;
            }
            Target::Range(_) => {
                values::range(stub, slot, self.format, force)?;
            }
            Target::Aggregate(kind) => {
                values::unmarshal(kind, stub, slot, self.format, force)?;
            }
            Target::Indirect(width) => {
                if !client && self.flags & 4 != 0 {
                    dst = source; // retain a supplied FC_ALLOCED_ON_STACK slot
                }
                if dst == 0 {
                    let inner = Self::parse(self.format)?;
                    let (cursor, data, id) = inner.read_id(stub)?;
                    if id != 0 {
                        let end = data
                            .checked_next_multiple_of(width)
                            .and_then(|n| n.checked_add(width))
                            .ok_or(BAD)?;
                        window(stub, 1, end - cursor, false)?;
                    }
                    dst = allocate(stub, size_of::<usize>())? as usize;
                    if inner.read_id(stub)? != (cursor, data, id) {
                        return Err(BAD);
                    }
                    set(dst, 0, 0usize);
                }
                unmarshal(stub, dst, self.format)?;
            }
            Target::Complex(form) => {
                complex::unmarshal(form, stub, slot, self.format, force)?;
            }
            Target::Union(form) => {
                unions::unmarshal(form, stub, slot, self.format, force)?;
            }
        }
        Ok(dst)
    }
}

pub unsafe fn buffer_size(stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, TABLE + 8, true)?;
    let desc = Descriptor::parse(format)?;
    if desc.mode == Mode::Ref && memory == 0 {
        return Err(NULL_REF);
    }
    let old = read::<u32>(stub, LENGTH)?;
    if desc.mode != Mode::Ref {
        let next = old
            .checked_next_multiple_of(4)
            .and_then(|n| n.checked_add(4))
            .ok_or(BAD)?;
        if desc.mode == Mode::Full && memory != 0 {
            let mut id = 0;
            full_pointer::query_pointer(read(stub, TABLE)?, memory, 0, &mut id)?;
        }
        set(stub, LENGTH, next);
    }
    if memory != 0 {
        if let Err(e) = desc.size_data(stub, memory) {
            set(stub, LENGTH, old);
            return Err(e);
        }
    }
    Ok(())
}

pub unsafe fn memory_size(stub: usize, format: usize) -> Result<u32> {
    access(stub, TABLE + 8, true)?;
    let desc = Descriptor::parse(format)?;
    let (cursor, data, id) = desc.read_id(stub)?;
    let old = read::<u32>(stub, MEMORY_SIZE)?;
    let total = old.checked_next_multiple_of(8).ok_or(BAD)?;
    let table = read::<usize>(stub, TABLE)?;
    let seen = desc.mode == Mode::Full && id != 0 && full_pointer::seen_id(table, id, 1)?.is_some();
    set(stub, MEMORY_SIZE, total);
    set(stub, BUFFER, data);
    if id != 0 && !seen {
        if let Err(e) = desc.size_memory(stub) {
            set(stub, BUFFER, cursor);
            set(stub, MEMORY_SIZE, old);
            return Err(e);
        }
        if desc.mode == Mode::Full {
            let mut value = 0;
            full_pointer::query_id(table, id, 1, &mut value)?;
        }
    }
    read(stub, MEMORY_SIZE)
}

pub unsafe fn marshal(stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    access(stub, TABLE + 8, true)?;
    let desc = Descriptor::parse(format)?;
    if desc.mode == Mode::Ref {
        if memory == 0 {
            return Err(NULL_REF);
        }
        desc.write_data(stub, memory)?;
        return Ok(ptr::null_mut());
    }
    let header = desc.header(stub, true)?.ok_or(BAD)?;
    let mut id = 0;
    if memory != 0 {
        let table = read::<usize>(stub, TABLE)?;
        let mut count = 0;
        let seen = if desc.mode == Mode::Full {
            // Reserve the identity but only commit the sent phase after
            // successful payload validation. A malformed body is retryable.
            full_pointer::query_pointer(table, memory, 0, &mut id)?;
            full_pointer::seen_pointer(table, memory, 1)?
        } else {
            count = read::<u16>(stub, UNIQUE_COUNT)?;
            id = 0x20000 + u32::from(count) * 4;
            false
        };
        set(stub, BUFFER, header.next);
        if !seen {
            if let Err(e) = desc.write_data(stub, memory) {
                set(stub, BUFFER, header.cursor);
                return Err(e);
            }
            if desc.mode == Mode::Full {
                full_pointer::query_pointer(table, memory, 1, &mut id)?;
            } else {
                set(stub, UNIQUE_COUNT, count.wrapping_add(1));
            }
        }
    } else {
        set(stub, BUFFER, header.next);
    }
    ptr::write_bytes(header.cursor as *mut u8, 0, header.aligned - header.cursor);
    set(header.aligned, 0, id);
    Ok(ptr::null_mut())
}

pub unsafe fn unmarshal(stub: usize, slot: usize, format: usize) -> Result<*mut u8> {
    access(stub, TABLE + 8, true)?;
    access(slot, size_of::<usize>(), true)?;
    let desc = Descriptor::parse(format)?;
    let previous = read::<usize>(slot, 0)?;
    let client = read::<u8>(stub, IS_CLIENT)? != 0;
    if desc.mode == Mode::Ref && client && previous == 0 {
        return Err(NULL_REF);
    }
    if desc.mode == Mode::Object && previous != 0 {
        // Replacing an existing [object] pointer requires a release policy.
        return Err(UNSUPPORTED);
    }
    let (cursor, data, id) = desc.read_id(stub)?;
    if id == 0 {
        set(slot, 0, 0usize);
        set(stub, BUFFER, data);
        return Ok(ptr::null_mut());
    }
    let table = read::<usize>(stub, TABLE)?;
    if desc.mode == Mode::Full {
        // MemorySize may already have marked the ID without a referent.
        if let Some(pointer) = full_pointer::seen_id(table, id, 1)?.filter(|p| *p != 0) {
            set(slot, 0, pointer);
            set(stub, BUFFER, data);
            return Ok(ptr::null_mut());
        }
    }
    set(stub, BUFFER, data);
    let dst = match desc.read_data(stub, previous, client) {
        Ok(dst) => dst,
        Err(e) => {
            access(stub, BUFFER + 8, true)?;
            set(stub, BUFFER, cursor);
            return Err(e);
        }
    };
    access(slot, size_of::<usize>(), true)?;
    if desc.mode == Mode::Full {
        full_pointer::insert(table, id, dst)?;
        let mut value = 0;
        full_pointer::query_id(table, id, 1, &mut value)?;
    }
    set(slot, 0, dst);
    Ok(ptr::null_mut())
}

pub unsafe fn free(stub: usize, memory: usize, format: usize) -> Result<()> {
    let desc = Descriptor::parse(format)?;
    if memory == 0 || desc.flags & 0x02 != 0 {
        // FC_DONT_FREE
        return Ok(());
    }
    let start = read::<usize>(stub, START)?;
    let end = read::<usize>(stub, END)?;
    let borrowed = (start..=end).contains(&memory) || desc.flags & 4 != 0; // FC_ALLOCED_ON_STACK
    let deallocate = read::<usize>(stub, ALLOC + 8)?;
    let ole = deallocate == NdrOleFree as *const () as usize;
    if !borrowed && !ole && !crate::unwind::is_validated_guest_callback_target(deallocate) {
        return Err(BAD);
    }
    if desc.mode == Mode::Full && full_pointer::free(read(stub, TABLE)?, memory)? == 0 {
        return Ok(());
    }
    match desc.target {
        Target::Aggregate(kind)
            if !matches!(kind, Kind::ConformantString | Kind::NonConformantString) =>
        {
            values::free(kind, stub, memory, desc.format)?;
        }
        Target::Complex(form) => complex::free(form, stub, memory, desc.format)?,
        Target::Indirect(_) => {
            let inner = read::<usize>(memory, 0)?;
            if inner == memory {
                return Err(BAD);
            }
            free(stub, inner, desc.format)?;
        }
        Target::Union(form) => unions::free(form, stub, memory, desc.format)?,
        _ => (),
    }
    if !borrowed {
        if ole {
            if crate::heap::size(memory as *mut std::ffi::c_void).is_none() {
                return Err(BAD);
            }
            NdrOleFree(memory as *mut std::ffi::c_void);
        } else {
            crate::call_guest8(deallocate, memory as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
    Ok(())
}
