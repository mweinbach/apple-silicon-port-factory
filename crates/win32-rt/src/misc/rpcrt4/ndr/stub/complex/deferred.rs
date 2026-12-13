//! Win64 pointer-bearing records and arrays with a deferred body.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_marshall.c, Copyright 2002
//! Greg Turner and 2003-2006 CodeWeavers, and tools/widl/typegen.c,
//! Copyright 2005-2006 Eric Kohl and Robert Shearman. LGPL-2.1-or-later.
//!
//! Each unique or object pointer has a four-byte inline ID. Its non-null
//! referent follows the complete fixed body, in member order. Only one
//! level of scalars, unsized conformant strings and fixed pointer-free
//! records is allowed. No guest addresses are copied into the wire record.

use super::*;

const FC_POINTER: u8 = 0x36;
const UNIQUE_COUNT: usize = 98;

mod array;

pub(in super::super) unsafe fn present(form: Form, stub: usize, format: usize) -> Result<bool> {
    match (form, read::<u8>(format, 0)?) {
        (Form::Struct, 0x1a) => Ok(read::<u16>(format, 6)? != 0),
        (Form::Array, 0x21) => array::present(stub, format),
        _ => Ok(false),
    }
}

pub(super) unsafe fn array_plan(stub: usize, format: usize) -> Result<(Plan, usize, bool)> {
    let record = array::parse(stub, format)?;
    let array = record.array.ok_or(BAD)?;
    Ok((record.plan, array.count, array.conformant))
}

#[derive(Clone)]
struct Pointer {
    offset: usize,
    id: usize,
    object: bool,
    align: usize,
    value: Field,
    text: Option<values::Layout>,
    // An outgoing record supplies a source address. An incoming record
    // can borrow the wire address, reuse storage or require allocation.
    address: usize,
    payload: Option<usize>,
}

impl Pointer {
    unsafe fn parse(stub: usize, field: &Field, description: usize) -> Result<Self> {
        let [kind, flags] = read::<[u8; 2]>(description, 0)?;
        if !matches!(kind, 0x12 | 0x13) || !matches!(flags, 0 | 8) {
            return Err(UNSUPPORTED);
        }
        let anchor = description.checked_add(2).ok_or(BAD)?;
        let format = if flags == 8 {
            anchor
        } else {
            anchor
                .checked_add_signed(read::<i16>(anchor, 0)? as isize)
                .ok_or(BAD)?
        };
        let fc = read::<u8>(format, 0)?;
        let mut text = None;
        let (align, bytes, native) = if matches!(fc, 0x22 | 0x25) {
            if !matches!(read::<u8>(format, 1)?, 0 | 0x5c) {
                return Err(UNSUPPORTED);
            }
            let layout = values::Layout::parse(stub, format, values::Kind::ConformantString)?;
            if !matches!(layout.maximum, Bound::Terminator) {
                return Err(UNSUPPORTED);
            }
            // The wire carries the capacity. At cleanup only the pointer
            // itself is needed, even if its contents are not terminated.
            let unit = layout.unit;
            text = Some(layout);
            (4, 0, unit)
        } else if matches!(fc, 0x15 | 0x1d | 0x1e) && flags == 0 {
            let (align, bytes) = values::flat_arm(stub, format)?;
            (align, bytes, bytes)
        } else {
            let (wire, native) = scalar_layout(fc)?;
            (wire, wire, native)
        };
        Ok(Self {
            offset: field.memory,
            id: field.wire,
            object: kind == 0x13,
            align,
            value: Field {
                memory: 0,
                wire: 0,
                native,
                bytes,
                fc,
            },
            text,
            address: 0,
            payload: None,
        })
    }
}

struct Record {
    plan: Plan,
    pointers: Vec<Pointer>,
    array: Option<array::Bounds>,
    cursor: usize,
    body: usize,
    end: usize,
}

impl Record {
    unsafe fn parse(stub: usize, format: usize) -> Result<Self> {
        if read::<u8>(format, 0)? == 0x21 {
            return array::parse(stub, format);
        }
        Self::parse_struct(stub, format)
    }

    unsafe fn parse_struct(stub: usize, format: usize) -> Result<Self> {
        let offset = Plan::pointer_table(stub, read(format, 6)?)?.ok_or(UNSUPPORTED)?;
        access(format, offset, false)?;
        let plan = Plan::parse_body(Form::Struct, stub, format, Some(offset))?;
        let count = plan.fields.iter().filter(|f| f.fc == FC_POINTER).count();
        access(format, offset + count * 4, false)?;
        let mut pointers = Vec::new();
        pointers
            .try_reserve_exact(count)
            .map_err(|_| OUT_OF_MEMORY)?;
        for field in plan.fields.iter().filter(|field| field.fc == FC_POINTER) {
            pointers.push(Pointer::parse(
                stub,
                field,
                format + offset + pointers.len() * 4,
            )?);
        }
        Ok(Self {
            plan,
            pointers,
            array: None,
            cursor: 0,
            body: 0,
            end: 0,
        })
    }

    unsafe fn locate(&mut self, stub: usize, cursor: usize, source: Option<usize>) -> Result<()> {
        if self.array.is_some() {
            access(stub, OFFSET + 8, true)?;
        }
        self.cursor = cursor;
        let mut values = cursor;
        if let Some(array) = self.array.filter(|bounds| bounds.conformant) {
            let count = cursor.checked_next_multiple_of(4).ok_or(BAD)?;
            values = count.checked_add(4).ok_or(BAD)?;
            if source.is_none() {
                window(stub, 1, values - cursor, false)?;
                if read::<u32>(count, 0)? as usize != array.count {
                    return Err(INVALID_BOUND);
                }
            }
        }
        self.body = self.plan.head(values)?.1;
        self.end = self.body.checked_add(self.plan.bytes).ok_or(BAD)?;
        let limit = if let Some(memory) = source {
            if self.plan.native != 0 {
                access(memory, self.plan.native, false)?;
            }
            usize::MAX
        } else {
            window(stub, 1, self.end - cursor, false)?.limit
        };
        let mut native = self.plan.native;
        for pointer in &mut self.pointers {
            let present = match source {
                Some(memory) => {
                    pointer.address = read(memory, pointer.offset)?;
                    pointer.address != 0
                }
                None => read::<u32>(self.body, pointer.id)? != 0,
            };
            if present {
                if let Some(text) = &pointer.text {
                    access(stub, OFFSET + 8, true)?;
                    let span = if source.is_some() {
                        text.span(self.end, text.input_counts(stub, pointer.address)?)?
                    } else {
                        text.wire_at(stub, self.end, limit)?.1
                    };
                    self.end = span.end;
                    pointer.payload = Some(span.data);
                    pointer.value.bytes = span.end - span.data;
                    pointer.value.native = pointer.value.bytes;
                } else {
                    let payload = self
                        .end
                        .checked_next_multiple_of(pointer.align)
                        .ok_or(BAD)?;
                    self.end = payload.checked_add(pointer.value.bytes).ok_or(BAD)?;
                    pointer.payload = Some(payload);
                }
                native = native.checked_add(pointer.value.native).ok_or(BAD)?;
                if native > LIMIT || self.end - cursor > LIMIT {
                    return Err(INVALID_BOUND);
                }
            }
        }
        if source.is_none() {
            window(stub, 1, self.end - cursor, false)?;
            for field in &self.plan.fields {
                if field.fc == 13 && read::<u16>(self.body, field.wire)? > i16::MAX as u16 {
                    return Err(1781);
                }
            }
        }
        Ok(())
    }

    unsafe fn incoming(stub: usize, format: usize) -> Result<Self> {
        let mut record = Self::parse(stub, format)?;
        record.locate(stub, read(stub, BUFFER)?, None)?;
        Ok(record)
    }

    unsafe fn outgoing(stub: usize, memory: usize, format: usize, cursor: usize) -> Result<Self> {
        let mut record = Self::parse(stub, format)?;
        record.locate(stub, cursor, Some(memory))?;
        Ok(record)
    }

    fn native_size(&self, old: u32) -> Result<u32> {
        let mut total = old.checked_add(self.plan.native as u32).ok_or(BAD)?;
        // Wine array_memory_size restores the saved MemorySize plus
        // element storage after inspecting all deferred bodies.
        if self.array.is_some() {
            return Ok(total);
        }
        for pointer in &self.pointers {
            if pointer.payload.is_some() {
                let native = pointer.value.native as u32;
                let alignment = if pointer.text.is_some() {
                    1 // array_memory_size adds the exact maximum string byte count
                } else if matches!(pointer.value.fc, 0x15 | 0x1d | 0x1e) {
                    pointer.align as u32
                } else {
                    native
                };
                total = total
                    .checked_next_multiple_of(alignment)
                    .and_then(|n| n.checked_add(native))
                    .ok_or(BAD)?;
            }
        }
        Ok(total)
    }

    unsafe fn save_counts(&self, stub: usize) {
        if let Some(array) = self.array {
            let count = array.count;
            set(stub, MAX_COUNT, count);
            set(stub, OFFSET, [0u32, count as u32]);
            return;
        }
        for pointer in self.pointers.iter().rev() {
            if let (Some(text), Some(_)) = (&pointer.text, pointer.payload) {
                let units = pointer.value.bytes / text.unit;
                set(stub, MAX_COUNT, units);
                set(stub, OFFSET, [0u32, units as u32]);
                break;
            }
        }
    }

    unsafe fn release(mut self, stub: usize, memory: usize, clear: bool) -> Result<()> {
        if self.plan.native == 0 {
            return Ok(());
        }
        access(memory, self.plan.native, false)?;
        for pointer in &mut self.pointers {
            pointer.address = read(memory, pointer.offset)?;
        }
        let bounds = borrowed_bounds(stub)?;
        if clear {
            access(memory, self.plan.native, true)?;
        }
        let mut ranges = Ranges::new(self.pointers.len() + 3)?;
        if let Some(slot) = self.array.and_then(|bounds| bounds.slot) {
            ranges.add(slot, 4)?;
        }
        ranges.add(memory, self.plan.native)?;
        ranges.add(stub, MEMORY_LIST + 8)?;
        let mut free = None;
        let borrowed = |address| bounds.contains(&address);
        for p in &self.pointers {
            if p.address == 0 {
                continue;
            }
            if borrowed(p.address) {
                if bounds.end - p.address < p.value.native {
                    return Err(BAD);
                }
                continue;
            }
            let deallocator = match free {
                None => ss::local_deallocator(read(stub, ALLOC + 8)?)?,
                Some(f) => f,
            };
            ss::check_block(deallocator, p.address, p.value.native)?;
            let bytes = crate::heap::size(p.address as _).unwrap_or(p.value.native);
            access(p.address, bytes, true)?;
            ranges.add(p.address, bytes)?;
            free = Some(deallocator);
        }
        ranges.validate()?;
        if let Some(deallocator) = free {
            for p in &self.pointers {
                if p.address != 0 && !borrowed(p.address) {
                    ss::free_callback(deallocator, p.address)?;
                }
            }
        }
        if clear {
            ptr::write_bytes(memory as *mut u8, 0, self.plan.native);
        }
        Ok(())
    }
}

// Preflight all writes and owned releases before the first mutation.
// Adjacent fields are allowed. A duplicate [unique] referent is not.
struct Ranges(Vec<(usize, usize)>);

impl Ranges {
    fn new(count: usize) -> Result<Self> {
        let mut ranges = Vec::new();
        ranges.try_reserve_exact(count).map_err(|_| OUT_OF_MEMORY)?;
        Ok(Self(ranges))
    }

    fn add(&mut self, address: usize, size: usize) -> Result<()> {
        self.0
            .push((address, address.checked_add(size).ok_or(BAD)?));
        Ok(())
    }

    fn validate(mut self) -> Result<()> {
        self.0.sort_unstable();
        if self.0.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(BAD);
        }
        Ok(())
    }
}

// Reserve all native blocks before publishing a record or a memory-list
// node. Only resolved local allocator pairs can participate. A failed
// reservation releases every prior block without exposing a half-record.
struct Allocations {
    callbacks: [usize; 2],
    blocks: Vec<(usize, u32)>,
}

impl Allocations {
    unsafe fn new(stub: usize, count: usize) -> Result<Self> {
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(count).map_err(|_| OUT_OF_MEMORY)?;
        let callbacks = if count == 0 {
            [0, 0]
        } else {
            access(stub, MEMORY_LIST + 8, true)?;
            ss::local_storage_callbacks(read(stub, ALLOC)?)?
        };
        Ok(Self { callbacks, blocks })
    }

    unsafe fn reserve(&mut self, bytes: usize) -> Result<usize> {
        let (size, total) = allocation_layout(bytes)?;
        let address = ss::alloc_callback(self.callbacks[0], total)?;
        if address == 0 {
            return Err(OUT_OF_MEMORY);
        }
        self.blocks.push((address, size));
        access(address, total, true)?;
        Ok(address)
    }

    unsafe fn publish(mut self, stub: usize) -> Result<()> {
        if !self.blocks.is_empty() {
            let mut head = read::<usize>(stub, MEMORY_LIST)?;
            for (address, size) in self.blocks.drain(..) {
                head = allocation_node(address, size, head);
            }
            set(stub, MEMORY_LIST, head);
        }
        Ok(())
    }
}

impl Drop for Allocations {
    fn drop(&mut self) {
        for (address, _) in self.blocks.drain(..).rev() {
            unsafe {
                let _ = ss::free_callback(self.callbacks[1], address);
            }
        }
    }
}

pub(super) unsafe fn wire_end(stub: usize, format: usize) -> Result<usize> {
    Ok(Record::incoming(stub, format)?.end)
}

pub(super) unsafe fn buffer_size(stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, LENGTH + 4, true)?;
    let record = Record::outgoing(stub, memory, format, read::<u32>(stub, LENGTH)? as usize)?;
    set(stub, LENGTH, u32::try_from(record.end).map_err(|_| BAD)?);
    record.save_counts(stub);
    Ok(())
}

pub(super) unsafe fn memory_size(stub: usize, format: usize) -> Result<u32> {
    access(stub, MEMORY_SIZE + 4, true)?;
    let record = Record::incoming(stub, format)?;
    let total = record.native_size(read(stub, MEMORY_SIZE)?)?;
    set(stub, MEMORY_SIZE, total);
    record.save_counts(stub);
    set(stub, BUFFER, record.end);
    Ok(if record.array.is_some() {
        total
    } else {
        record.plan.native as u32
    })
}

pub(super) unsafe fn marshal(stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    access(stub, UNIQUE_COUNT + 2, true)?;
    let record = Record::outgoing(stub, memory, format, read(stub, BUFFER)?)?;
    let length = record.end - record.cursor;
    window(stub, 1, length, true)?;
    if record.cursor < stub.checked_add(MEMORY_LIST + 8).ok_or(BAD)? && stub < record.end {
        return Err(BAD);
    }
    let mut packed = scratch(length)?;
    let out = packed.as_mut_ptr() as usize;
    if let Some(array) = record.array.filter(|bounds| bounds.conformant) {
        if array
            .slot
            .is_some_and(|p| p < record.end && record.cursor < p.saturating_add(4))
        {
            return Err(BAD);
        }
        set(
            out,
            record.cursor.next_multiple_of(4) - record.cursor,
            array.count as u32,
        );
    }
    let body = out + (record.body - record.cursor);
    for field in &record.plan.fields {
        if field.fc != FC_POINTER {
            field.encode(memory, body)?;
        }
    }
    let mut count = read::<u16>(stub, UNIQUE_COUNT)?;
    for p in &record.pointers {
        if let Some(payload) = p.payload {
            access(p.address, p.value.native, false)?;
            let data = out + (payload - record.cursor);
            if let Some(text) = &p.text {
                let units = (p.value.bytes / text.unit) as u32;
                // Unsized conformant strings have [maximum, offset, actual]
                // immediately preceding their terminated payload.
                set(data - 12, 0, [units, 0, units]);
            }
            p.value.encode(p.address, data)?;
            set(body, p.id, 0x20000u32 + u32::from(count) * 4);
            count = count.wrapping_add(1);
        }
    }
    ptr::copy_nonoverlapping(packed.as_ptr(), record.cursor as *mut u8, length);
    record.save_counts(stub);
    set(stub, UNIQUE_COUNT, count);
    set(stub, BUFFER, record.end);
    Ok(ptr::null_mut())
}

pub(super) unsafe fn unmarshal(
    stub: usize,
    slot: usize,
    format: usize,
    force: bool,
) -> Result<*mut u8> {
    access(slot, size_of::<usize>(), true)?;
    let mut record = Record::incoming(stub, format)?;
    let client = read::<u8>(stub, IS_CLIENT)? != 0;
    let mut dst = read::<usize>(slot, 0)?;
    let fresh = force || dst == 0;
    let mut needed = usize::from(fresh);
    let mut ranges = Ranges::new(record.pointers.len() + 5)?;
    if let Some(count) = record.array.and_then(|array| array.slot) {
        ranges.add(count, 4)?;
    }
    ranges.add(stub, MEMORY_LIST + 8)?;
    ranges.add(slot, size_of::<usize>())?;
    ranges.add(record.cursor, record.end - record.cursor)?;
    if !fresh {
        access(dst, record.plan.native, true)?;
        ranges.add(dst, record.plan.native)?;
    }
    for p in &mut record.pointers {
        if client && !fresh {
            p.address = read(dst, p.offset)?;
            if p.address != 0 {
                if p.object || p.payload.is_none() || p.text.is_some() {
                    // An existing unsized string has no declared writable
                    // capacity. Reuse only fixed [unique] storage.
                    return Err(UNSUPPORTED);
                }
                access(p.address, p.value.native, true)?;
                ranges.add(p.address, p.value.native)?;
                continue;
            }
        }
        if let Some(payload) = p.payload {
            if !client && !p.object && p.value.bytes == p.value.native {
                p.address = payload;
            } else {
                needed += 1;
            }
        }
    }
    ranges.validate()?;
    let mut allocations = Allocations::new(stub, needed)?;
    if fresh {
        dst = allocations.reserve(record.plan.native)?;
    }
    for p in &mut record.pointers {
        if p.payload.is_some() && p.address == 0 {
            p.address = allocations.reserve(p.value.native)?;
        }
    }
    allocations.publish(stub)?;
    // Publication cannot invoke a guest callback. All writes were checked
    // above, and every destination is disjoint from the borrowed input.
    ptr::write_bytes(dst as *mut u8, 0, record.plan.native);
    for field in &record.plan.fields {
        if field.fc != FC_POINTER {
            field.decode(record.body, dst);
        }
    }
    for p in &record.pointers {
        if let Some(payload) = p.payload {
            if payload != p.address {
                p.value.decode(payload, p.address);
            }
        }
        set(dst, p.offset, p.address);
    }
    set(slot, 0, dst);
    record.save_counts(stub);
    set(stub, BUFFER, record.end);
    Ok(ptr::null_mut())
}

pub(super) unsafe fn free(stub: usize, memory: usize, format: usize) -> Result<()> {
    Record::parse(stub, format)?.release(stub, memory, false)
}

pub(in super::super) unsafe fn clear(stub: usize, memory: usize, format: usize) -> Result<()> {
    Record::parse(stub, format)?.release(stub, memory, true)
}

#[cfg(test)]
mod tests;
