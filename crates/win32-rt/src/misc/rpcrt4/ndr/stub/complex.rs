//! Pointer-free complex NDR32 structures and arrays. Adapted from
//! Wine 12.0-rc2 dlls/rpcrt4/ndr_marshall.c, Copyright 2002 Greg Turner,
//! 2003-2006 CodeWeavers. LGPL-2.1-or-later.
//!
//! FC_ALIGNM and FC_STRUCTPAD advance the memory layout only. A raw block
//! copy would leak padding and give incorrect results for FC_ENUM16 and
//! the 32-bit wire representations of pointer-sized integers.

use super::super::LIMIT;
use super::values::Bound;
use super::*;

const INVALID_BOUND: i32 = 1734;
const MEMORY_SIZE: usize = 44;
const MAX_COUNT: usize = 104;
const OFFSET: usize = 112;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Struct,
    Array,
}

struct Field {
    memory: usize,
    wire: usize,
    native: usize,
    bytes: usize,
    fc: u8,
}

struct Plan {
    form: Form,
    align: usize,
    native: usize,
    bytes: usize,
    fields: Vec<Field>,
    default: usize,
    maximum: Option<Bound>,
    actual: Option<Bound>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Span {
    cursor: usize,
    header: usize,
    data: usize,
    end: usize,
    maximum: usize,
    offset: usize,
    actual: usize,
}

unsafe fn bound(format: usize, at: usize) -> Result<Option<Bound>> {
    if read::<u32>(format, at)? == u32::MAX {
        Ok(None)
    } else {
        Bound::parse(format, at).map(Some)
    }
}

fn scratch(length: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(|_| OUT_OF_MEMORY)?;
    bytes.resize(length, 0);
    Ok(bytes)
}

impl Plan {
    unsafe fn parse(form: Form, stub: usize, format: usize) -> Result<Self> {
        let [fc, flags] = read::<[u8; 2]>(format, 0)?;
        let align = flags as usize + 1;
        if !matches!(align, 1 | 2 | 4 | 8) {
            return Err(BAD);
        }
        let size = read::<u16>(format, 2)? as usize;
        let (mut pos, maximum, actual) = match (form, fc) {
            (Form::Struct, 0x1a) => {
                // These two offsets are the conformant tail and deferred
                // pointer descriptors. Neither can be treated as flat.
                if read::<u32>(format, 4)? != 0 {
                    return Err(UNSUPPORTED);
                }
                (8usize, None, None)
            }
            (Form::Array, 0x21) => {
                let stride = match read::<u8>(stub, 96)? {
                    n @ (0 | 2) => n as usize + 4,
                    _ => return Err(UNSUPPORTED),
                };
                (
                    4 + 2 * stride,
                    bound(format, 4)?,
                    bound(format, 4 + stride)?,
                )
            }
            _ => return Err(1766),
        };
        let mut memory = 0usize;
        let mut wire = 0usize;
        let mut fields = Vec::new();
        let mut member_align = 1usize;
        loop {
            // The descriptor offsets and fixed structure size are 16-bit.
            if pos > u16::MAX as usize || memory > LIMIT || wire > LIMIT {
                return Err(BAD);
            }
            let fc = read::<u8>(format, pos)?;
            pos += 1;
            let (bytes, native) = match fc {
                0x5b => break,    // FC_END
                0x5c => continue, // FC_PAD
                0x37..=0x39 => {
                    memory = memory.next_multiple_of(2usize << (fc - 0x37));
                    continue;
                }
                0x3d..=0x43 => {
                    memory += (fc - 0x3c) as usize;
                    continue;
                }
                0x4c => {
                    memory += read::<u8>(format, pos)? as usize;
                    let relative = format.checked_add(pos + 1).ok_or(BAD)?;
                    let target = relative
                        .checked_add_signed(read::<i16>(relative, 0)? as isize)
                        .ok_or(BAD)?;
                    pos += 3;
                    let (alignment, size) = values::flat_arm(stub, target)?;
                    if alignment > align {
                        return Err(UNSUPPORTED);
                    }
                    member_align = member_align.max(alignment);
                    wire = wire.next_multiple_of(alignment);
                    (size, size)
                }
                _ => scalar_layout(fc)?,
            };
            fields.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            fields.push(Field {
                memory,
                wire,
                native,
                bytes,
                fc,
            });
            memory += native;
            wire += bytes;
        }
        if fields.is_empty() || (form == Form::Struct && memory > size) {
            return Err(BAD);
        }
        // Embedded flat records must start at the same relative alignment
        // on every repeated element, or the array needs a variable stride.
        if form == Form::Array && wire % member_align != 0 {
            return Err(UNSUPPORTED);
        }
        Ok(Self {
            form,
            align,
            native: if form == Form::Struct { size } else { memory },
            bytes: wire,
            fields,
            default: if form == Form::Struct { 1 } else { size },
            maximum,
            actual,
        })
    }

    fn head(&self, cursor: usize) -> Result<(usize, usize)> {
        let n = usize::from(self.maximum.is_some()) * 4 + usize::from(self.actual.is_some()) * 8;
        let header = if n == 0 {
            cursor
        } else {
            cursor.checked_next_multiple_of(4).ok_or(BAD)?
        };
        let data = header
            .checked_add(n)
            .ok_or(BAD)?
            .checked_next_multiple_of(self.align)
            .ok_or(BAD)?;
        Ok((header, data))
    }

    fn span(&self, cursor: usize, maximum: usize, offset: usize, actual: usize) -> Result<Span> {
        if maximum > LIMIT / self.native
            || actual > LIMIT / self.bytes
            || offset > maximum
            || actual > maximum - offset
        {
            return Err(INVALID_BOUND);
        }
        if matches!(self.maximum, Some(Bound::Fixed(n)) if n != maximum)
            || matches!(self.actual, Some(Bound::Fixed(n)) if n != actual)
        {
            return Err(INVALID_BOUND);
        }
        let (header, data) = self.head(cursor)?;
        let end = data.checked_add(actual * self.bytes).ok_or(BAD)?;
        Ok(Span {
            cursor,
            header,
            data,
            end,
            maximum,
            offset,
            actual,
        })
    }

    unsafe fn outgoing(&self, stub: usize, memory: usize, cursor: usize) -> Result<Span> {
        let maximum = match self.maximum {
            Some(c) => c.get(stub, memory, false)?,
            None => self.default,
        };
        let actual = match self.actual {
            Some(c) => c.get(stub, memory, true)?,
            None => maximum,
        };
        self.span(cursor, maximum, 0, actual)
    }

    unsafe fn incoming(&self, stub: usize) -> Result<Span> {
        let cursor = read::<usize>(stub, BUFFER)?;
        let (header, data) = self.head(cursor)?;
        if window(stub, 1, data - cursor, false)?.cursor != cursor {
            return Err(BAD);
        }
        let maximum = if self.maximum.is_some() {
            read::<u32>(header, 0)? as usize
        } else {
            self.default
        };
        let (offset, actual) = if self.actual.is_some() {
            let [off, n] = read::<[u32; 2]>(header, usize::from(self.maximum.is_some()) * 4)?;
            (off as usize, n as usize)
        } else {
            (0, maximum)
        };
        let span = self.span(cursor, maximum, offset, actual)?;
        if window(stub, 1, span.end - cursor, false)?.cursor != cursor {
            return Err(BAD);
        }
        Ok(span)
    }

    unsafe fn counts(&self, stub: usize, span: Span) {
        if self.form == Form::Array {
            set(stub, MAX_COUNT, span.maximum);
            set(stub, OFFSET, [span.offset as u32, span.actual as u32]);
        }
    }
}

pub unsafe fn buffer_size(form: Form, stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, OFFSET + 8, true)?;
    let plan = Plan::parse(form, stub, format)?;
    let span = plan.outgoing(stub, memory, read::<u32>(stub, LENGTH)? as usize)?;
    let end = u32::try_from(span.end).map_err(|_| BAD)?;
    plan.counts(stub, span);
    set(stub, LENGTH, end);
    Ok(())
}

pub unsafe fn memory_size(form: Form, stub: usize, format: usize) -> Result<u32> {
    access(stub, OFFSET + 8, true)?;
    let plan = Plan::parse(form, stub, format)?;
    let span = plan.incoming(stub)?;
    let size = (plan.native * span.maximum) as u32;
    let total = read::<u32>(stub, MEMORY_SIZE)?
        .checked_add(size)
        .ok_or(BAD)?;
    plan.counts(stub, span);
    set(stub, MEMORY_SIZE, total);
    set(stub, BUFFER, span.end);
    Ok(if form == Form::Struct { size } else { total })
}

pub unsafe fn marshal(form: Form, stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    access(stub, OFFSET + 8, true)?;
    let plan = Plan::parse(form, stub, format)?;
    let span = plan.outgoing(stub, memory, read(stub, BUFFER)?)?;
    if window(stub, 1, span.end - span.cursor, true)?.cursor != span.cursor {
        return Err(BAD);
    }
    if span.actual != 0 {
        access(memory, span.actual * plan.native, false)?;
    }
    // Stage the entire wire value to support overlap and make a late
    // out-of-range enumeration fail without exposing a partial message.
    let mut packed = scratch(span.end - span.cursor)?;
    let out = packed.as_mut_ptr() as usize;
    let header = out + (span.header - span.cursor);
    if plan.maximum.is_some() {
        set(header, 0, span.maximum as u32);
    }
    if plan.actual.is_some() {
        set(
            header,
            usize::from(plan.maximum.is_some()) * 4,
            [0u32, span.actual as u32],
        );
    }
    for i in 0..span.actual {
        let src = memory + i * plan.native;
        let dst = out + (span.data - span.cursor) + i * plan.bytes;
        for field in &plan.fields {
            let value = (src + field.memory) as *const u8;
            if field.fc == 13 && value.cast::<u32>().read_unaligned() > i16::MAX as u32 {
                return Err(1781);
            }
            ptr::copy_nonoverlapping(value, (dst + field.wire) as *mut u8, field.bytes);
        }
    }
    ptr::copy_nonoverlapping(packed.as_ptr(), span.cursor as *mut u8, packed.len());
    plan.counts(stub, span);
    set(stub, BUFFER, span.end);
    Ok(ptr::null_mut())
}

pub unsafe fn unmarshal(
    form: Form,
    stub: usize,
    slot: usize,
    format: usize,
    force: bool,
) -> Result<*mut u8> {
    access(stub, OFFSET + 8, true)?;
    access(slot, size_of::<usize>(), true)?;
    let plan = Plan::parse(form, stub, format)?;
    let span = plan.incoming(stub)?;
    let mut dst = read::<usize>(slot, 0)?;
    let fresh = force || dst == 0;
    let capacity = plan.native * span.maximum;
    let mut packed = scratch(span.actual * plan.bytes)?;
    ptr::copy_nonoverlapping(span.data as *const u8, packed.as_mut_ptr(), packed.len());
    // Wine's ComplexUnmarshall rejects out-of-range FC_ENUM16, unlike
    // NdrBaseTypeUnmarshall. Check every element before calling the guest
    // allocator or changing a supplied destination, including early fields.
    for field in plan.fields.iter().filter(|field| field.fc == 13) {
        if packed
            .chunks_exact(plan.bytes)
            .any(|record| record[field.wire + 1] & 0x80 != 0)
        {
            return Err(1781); // RPC_X_ENUM_VALUE_OUT_OF_RANGE
        }
    }
    if fresh {
        dst = allocate(stub, capacity)? as usize;
        access(stub, OFFSET + 8, true)?;
        access(slot, size_of::<usize>(), true)?;
        if plan.incoming(stub)? != span {
            return Err(BAD);
        }
    }
    access(dst, capacity, true)?;
    if fresh {
        ptr::write_bytes(dst as *mut u8, 0, capacity);
    }
    for i in 0..span.actual {
        let src = packed.as_ptr() as usize + i * plan.bytes;
        let base = dst + (i + span.offset) * plan.native;
        for field in &plan.fields {
            let value = (src + field.wire) as *const u8;
            let target = (base + field.memory) as *mut u8;
            ptr::copy_nonoverlapping(value, target, field.bytes);
            if field.native > field.bytes {
                let extend = if field.fc == 0xb8 && value.add(3).read() & 0x80 != 0 {
                    0xff
                } else {
                    0
                };
                ptr::write_bytes(target.add(field.bytes), extend, field.native - field.bytes);
            }
        }
    }
    set(slot, 0, dst);
    plan.counts(stub, span);
    set(stub, BUFFER, span.end);
    Ok(ptr::null_mut())
}

pub unsafe fn free(form: Form, stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, OFFSET + 8, true)?;
    // The validated field plan rejects deferred pointers. The enclosing
    // allocation remains the caller's, including alignment-only padding.
    let plan = Plan::parse(form, stub, format)?;
    plan.counts(stub, plan.outgoing(stub, memory, 0)?);
    Ok(())
}
