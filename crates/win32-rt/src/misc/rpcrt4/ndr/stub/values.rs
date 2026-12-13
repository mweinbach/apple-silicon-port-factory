//! Local NDR32 value marshalling and sizing. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_marshall.c, Copyright 2002 Greg Turner, 2003-2006
//! CodeWeavers. LGPL-2.1-or-later. Field layouts follow include/rpcndr.h
//! and format codes follow include/ndrtypes.h.

use super::*;

const INVALID_BOUND: i32 = 1734;
const INTERNAL_ERROR: i32 = 1766;
const MARK: usize = 32;
const MEMORY_SIZE: usize = 44;
const MAX_COUNT: usize = 104;
const OFFSET: usize = 112;
const ACTUAL_COUNT: usize = 116;

// FC_RANGE's low and high bounds are packed 32-bit fields. Both must be
// interpreted using the declared memory type, including narrowed signed types.
pub unsafe fn range(stub: usize, slot: usize, format: usize, force: bool) -> Result<*mut u8> {
    let [fc, flags] = read::<[u8; 2]>(format, 0)?;
    if fc != 0xb7 {
        return Err(INTERNAL_ERROR);
    }
    let base = flags & 15;
    let (width, native, signed) = match base {
        1 | 4 => (1, 1, false),
        2 | 3 => (1, 1, true),
        5 | 7 => (2, 2, false),
        6 => (2, 2, true),
        8 | 14 => (4, 4, true),
        9 => (4, 4, false),
        13 => (2, 4, false),
        _ => return Err(INTERNAL_ERROR),
    };
    let [low, high] = read::<[u32; 2]>(format, 2)?;
    let wire = window(stub, width, width, false)?;
    let mut bytes = [0u8; 4];
    ptr::copy_nonoverlapping(wire.aligned as *const u8, bytes.as_mut_ptr(), width);
    let cast = |n: u32| {
        let shift = (4 - native) * 8;
        if signed {
            ((n << shift) as i32 >> shift) as i64
        } else {
            ((n << shift) >> shift) as i64
        }
    };
    if !(cast(low)..=cast(high)).contains(&cast(u32::from_le_bytes(bytes))) {
        return Err(INVALID_BOUND);
    }
    access(slot, size_of::<usize>(), true)?;
    let mut dst = read::<usize>(slot, 0)?;
    if force || dst == 0 {
        dst = allocate(stub, native)? as usize;
        access(slot, size_of::<usize>(), true)?;
        access(stub, BUFFER + 8, true)?;
        if read::<usize>(stub, BUFFER)? != wire.cursor {
            return Err(BAD);
        }
    }
    access(dst, native, true)?;
    ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, native);
    set(slot, 0, dst);
    set(stub, BUFFER, wire.next);
    Ok(ptr::null_mut())
}

// These operations share a wire layout but differ in which counts are
// transmitted and when a server can borrow storage from the RPC buffer.
// FC_PSTRUCT, FC_PP, pointer elements and callback expressions need their
// own ownership/dispatch paths. Never copy their guest pointers as data.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SimpleStruct,
    ConformantStruct,
    ConformantVaryingStruct,
    FixedArray,
    ConformantArray,
    ConformantVaryingArray,
    VaryingArray,
    ConformantString,
    NonConformantString,
}

use self::Kind::*;
use super::super::LIMIT;

impl Kind {
    fn string(self) -> bool {
        matches!(self, ConformantString | NonConformantString)
    }

    fn conformant(self) -> bool {
        matches!(
            self,
            ConformantArray
                | ConformantVaryingArray
                | ConformantString
                | ConformantStruct
                | ConformantVaryingStruct
        )
    }

    fn varying(self) -> bool {
        self.string()
            || matches!(
                self,
                ConformantVaryingArray | VaryingArray | ConformantVaryingStruct
            )
    }

    fn header(self) -> usize {
        usize::from(self.conformant()) * 4 + usize::from(self.varying()) * 8
    }
}

#[derive(Clone, Copy)]
pub(super) enum Bound {
    Fixed(usize),
    Terminator,
    Correlation { ty: u8, op: u8, offset: i16 },
}

impl Bound {
    pub(super) unsafe fn parse(format: usize, at: usize) -> Result<Self> {
        let [ty, op, lo, hi] = read::<[u8; 4]>(format, at)?;
        if ty == 0x40 {
            // FC_CONSTANT_CONFORMANCE, 24-bit unsigned constant
            return Ok(Self::Fixed(u32::from_le_bytes([lo, hi, op, 0]) as usize));
        }
        if !matches!(ty & 0xf0, 0x00 | 0x10 | 0x20 | 0x80)
            || !matches!(ty & 0x0f, 1..=4 | 6..=9 | 11)
            || !matches!(op, 0 | 0x54..=0x58)
        {
            return Err(UNSUPPORTED);
        }
        Ok(Self::Correlation {
            ty,
            op,
            offset: i16::from_le_bytes([lo, hi]),
        })
    }

    pub(super) unsafe fn get(self, stub: usize, memory: usize, variance: bool) -> Result<usize> {
        let (ty, op, offset) = match self {
            Self::Fixed(n) => return Ok(n),
            Self::Terminator => return Err(BAD),
            Self::Correlation { ty, op, offset } => (ty, op, offset),
        };
        let base = match ty & 0xf0 {
            0x00 => memory,
            0x10 => read::<usize>(stub, 48)?, // Memory
            0x20 | 0x80 => {
                let stack = read::<usize>(stub, 136)?; // StackTop
                if stack == 0 && ty & 0xf0 == 0x20 {
                    // Non-interpreted stubs may have precomputed the count.
                    return if variance {
                        Ok(read::<u32>(stub, ACTUAL_COUNT)? as usize)
                    } else {
                        read::<usize>(stub, MAX_COUNT)
                    };
                }
                stack
            }
            _ => return Err(UNSUPPORTED),
        };
        if base == 0 {
            return Err(BAD);
        }
        let mut source = base.checked_add_signed(offset as isize).ok_or(BAD)?;
        if op == 0x54 {
            source = read::<usize>(source, 0)?;
        }
        let n = match ty & 0x0f {
            1 | 4 => read::<u8>(source, 0)? as usize,
            2 | 3 => usize::try_from(read::<i8>(source, 0)?).map_err(|_| INVALID_BOUND)?,
            6 => usize::try_from(read::<i16>(source, 0)?).map_err(|_| INVALID_BOUND)?,
            7 => read::<u16>(source, 0)? as usize,
            8 | 9 => read::<u32>(source, 0)? as usize,
            11 => read::<u64>(source, 0)? as usize,
            _ => return Err(UNSUPPORTED),
        };
        match op {
            0 | 0x54 => Ok(n),
            0x55 => Ok(n / 2),
            0x56 => n.checked_mul(2).ok_or(INVALID_BOUND),
            0x57 => n.checked_add(1).ok_or(INVALID_BOUND),
            0x58 => n.checked_sub(1).ok_or(INVALID_BOUND),
            _ => Err(UNSUPPORTED),
        }
    }
}

// Check accessibility in page-sized pieces and stop at the first NUL,
// including when an unaligned WCHAR straddles a page boundary.
unsafe fn terminated_units(memory: usize, unit: usize, maximum: usize) -> Result<usize> {
    let mut used = 0;
    while used < maximum {
        let addr = memory.checked_add(used * unit).ok_or(BAD)?;
        let count = ((4096 - (addr & 4095)) / unit).max(1).min(maximum - used);
        access(addr, count * unit, false)?;
        for i in 0..count {
            let p = (addr + i * unit) as *const u8;
            if (unit == 1 && p.read() == 0) || (unit == 2 && p.cast::<u16>().read_unaligned() == 0)
            {
                return Ok(used + i + 1);
            }
        }
        used += count;
    }
    Err(INVALID_BOUND)
}

struct Layout {
    kind: Kind,
    alignment: usize,
    // For a conformant structure the array follows a fixed-size record.
    // Its conformance precedes the record, but its variance follows it.
    fixed: usize,
    tail_alignment: usize,
    text: bool,
    unit: usize,
    maximum: Bound,
    actual: Option<Bound>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Counts {
    maximum: usize,
    offset: usize,
    actual: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Span {
    cursor: usize,
    header: usize,
    body: usize,
    variance: usize,
    data: usize,
    end: usize,
}

fn scalar_width(fc: u8) -> Result<usize> {
    match fc {
        1..=4 => Ok(1),
        5..=7 => Ok(2),
        8..=10 | 14 | 16 => Ok(4),
        11 | 12 => Ok(8),
        _ => Err(UNSUPPORTED),
    }
}

impl Layout {
    unsafe fn parse(stub: usize, format: usize, kind: Kind) -> Result<Self> {
        let [fc, flags] = read::<[u8; 2]>(format, 0)?;
        if kind.string() {
            let unit = match (kind, fc) {
                (ConformantString, 0x22) | (NonConformantString, 0x26) => 1,
                (ConformantString, 0x25) | (NonConformantString, 0x29) => 2,
                _ => return Err(BAD),
            };
            let maximum = match (kind, flags) {
                (NonConformantString, _) => Bound::Fixed(read::<u16>(format, 2)? as usize),
                (ConformantString, 0x44) => Bound::parse(format, 2)?,
                (ConformantString, 0x5c | 0) => Bound::Terminator,
                _ => return Err(UNSUPPORTED),
            };
            return Ok(Self {
                kind,
                alignment: unit,
                fixed: 0,
                tail_alignment: unit,
                text: true,
                unit,
                maximum,
                actual: None,
            });
        }
        let alignment = flags as usize + 1;
        if !matches!(alignment, 1 | 2 | 4 | 8) {
            return Err(BAD);
        }
        let word = |at| read::<u16>(format, at).map(usize::from);
        let dword = |at| read::<u32>(format, at).map(|n| n as usize);
        if matches!(kind, ConformantStruct | ConformantVaryingStruct) {
            if fc == 0x18 || (fc == 0x19 && read::<u8>(format, 6)? == 0x4b) {
                return Err(UNSUPPORTED); // FC_CPSTRUCT or an FC_PP layout
            }
            if !matches!(
                (kind, fc),
                (ConformantStruct, 0x17) | (ConformantVaryingStruct, 0x19)
            ) {
                return Err(INTERNAL_ERROR);
            }
            let fixed = word(2)?;
            if fixed == 0 {
                return Err(BAD);
            }
            let tail = format
                .checked_add(4)
                .ok_or(BAD)?
                .checked_add_signed(read::<i16>(format, 4)? as isize)
                .ok_or(BAD)?;
            let tail_kind = match (kind, read::<u8>(tail, 0)?) {
                (ConformantStruct, 0x1b) => ConformantArray,
                (ConformantVaryingStruct, 0x1c) => ConformantVaryingArray,
                (ConformantVaryingStruct, 0x22 | 0x25) => ConformantString,
                _ => return Err(UNSUPPORTED),
            };
            let array = Self::parse(stub, tail, tail_kind)?;
            return Ok(Self {
                kind,
                fixed,
                alignment,
                ..array
            });
        }
        let stride = || match read::<u8>(stub, 96)? {
            // CorrDespIncrement
            n @ (0 | 2) => Ok(n as usize + 4),
            _ => Err(UNSUPPORTED),
        };
        let mut actual = None;
        let (unit, maximum) = match (kind, fc) {
            (SimpleStruct, 0x15) => (1, Bound::Fixed(word(2)?)),
            (SimpleStruct, 0x16) => return Err(UNSUPPORTED),
            (FixedArray, 0x1d | 0x1e) => {
                let (size, at) = if fc == 0x1d {
                    (word(2)?, 4)
                } else {
                    (dword(2)?, 6)
                };
                let unit = scalar_width(read(format, at)?)?;
                if size % unit != 0 {
                    return Err(BAD);
                }
                (unit, Bound::Fixed(size / unit))
            }
            (ConformantArray, 0x1b) | (ConformantVaryingArray, 0x1c) => {
                let maximum = Bound::parse(format, 4)?;
                let stride = stride()?;
                let mut at = 4 + stride;
                if kind.varying() {
                    actual = Some(Bound::parse(format, at)?);
                    at += stride;
                }
                let unit = scalar_width(read(format, at)?)?;
                if word(2)? != unit {
                    return Err(UNSUPPORTED);
                }
                (unit, maximum)
            }
            (VaryingArray, 0x1f | 0x20) => {
                let (size, elements, at) = if fc == 0x1f {
                    (word(2)?, word(4)?, 6)
                } else {
                    (dword(2)?, dword(6)?, 10)
                };
                actual = Some(Bound::parse(format, at + 2)?);
                let unit = scalar_width(read(format, at + 2 + stride()?)?)?;
                if word(at)? != unit || elements.checked_mul(unit) != Some(size) {
                    return Err(BAD);
                }
                (unit, Bound::Fixed(elements))
            }
            (ConformantArray, _) => return Err(BAD),
            _ => return Err(INTERNAL_ERROR),
        };
        if matches!(maximum, Bound::Fixed(0)) && !kind.conformant() {
            return Err(BAD);
        }
        Ok(Self {
            kind,
            alignment,
            fixed: 0,
            tail_alignment: alignment,
            text: false,
            unit,
            maximum,
            actual,
        })
    }

    fn validate(&self, counts: Counts) -> Result<Counts> {
        let Counts {
            maximum,
            offset,
            actual,
        } = counts;
        if maximum > (LIMIT - self.fixed) / self.unit
            || offset > maximum
            || actual > maximum - offset
        {
            return Err(INVALID_BOUND);
        }
        if self.text && (offset != 0 || actual == 0) {
            return Err(INVALID_BOUND);
        }
        if matches!(self.maximum, Bound::Terminator) && actual != maximum {
            return Err(INVALID_BOUND);
        }
        if let Bound::Fixed(value) = self.maximum {
            if maximum != value {
                return Err(INVALID_BOUND);
            }
        }
        if let Some(Bound::Fixed(value)) = self.actual {
            if actual != value {
                return Err(INVALID_BOUND);
            }
        }
        Ok(counts)
    }

    unsafe fn input_counts(&self, stub: usize, memory: usize) -> Result<Counts> {
        if self.fixed != 0 && memory == 0 {
            return Err(BAD);
        }
        let memory = memory.checked_add(self.fixed).ok_or(BAD)?;
        let maximum = if matches!(self.maximum, Bound::Terminator) {
            terminated_units(memory, self.unit, LIMIT / self.unit)?
        } else {
            self.maximum.get(stub, memory, false)?
        };
        if maximum > LIMIT / self.unit {
            return Err(INVALID_BOUND);
        }
        let actual = if let Some(correlation) = self.actual {
            correlation.get(stub, memory, true)?
        } else if self.text && !matches!(self.maximum, Bound::Terminator) {
            terminated_units(memory, self.unit, maximum)?
        } else {
            maximum
        };
        self.validate(Counts {
            maximum,
            offset: 0,
            actual,
        })
    }

    fn span(&self, cursor: usize, counts: Counts) -> Result<Span> {
        let header = if self.kind.header() == 0 {
            cursor
        } else {
            cursor.checked_next_multiple_of(4).ok_or(BAD)?
        };
        let (body, variance, data) = if self.fixed == 0 {
            let data = header
                .checked_add(self.kind.header())
                .ok_or(BAD)?
                .checked_next_multiple_of(self.alignment)
                .ok_or(BAD)?;
            (
                data,
                header
                    .checked_add(usize::from(self.kind.conformant()) * 4)
                    .ok_or(BAD)?,
                data,
            )
        } else {
            let body = header
                .checked_add(4)
                .ok_or(BAD)?
                .checked_next_multiple_of(self.alignment)
                .ok_or(BAD)?;
            let end = body.checked_add(self.fixed).ok_or(BAD)?;
            if self.kind.varying() {
                let variance = end.checked_next_multiple_of(4).ok_or(BAD)?;
                let data = variance
                    .checked_add(8)
                    .ok_or(BAD)?
                    .checked_next_multiple_of(self.tail_alignment)
                    .ok_or(BAD)?;
                (body, variance, data)
            } else {
                (body, end, end)
            }
        };
        let end = data.checked_add(counts.actual * self.unit).ok_or(BAD)?;
        Ok(Span {
            cursor,
            header,
            body,
            variance,
            data,
            end,
        })
    }

    unsafe fn wire(&self, stub: usize) -> Result<(Counts, Span)> {
        let cursor = read::<usize>(stub, BUFFER)?;
        let prefix = self.span(
            cursor,
            Counts {
                maximum: 0,
                offset: 0,
                actual: 0,
            },
        )?;
        if window(stub, 1, prefix.data - cursor, false)?.cursor != cursor {
            return Err(BAD);
        }
        let maximum = if self.kind.conformant() {
            read::<u32>(prefix.header, 0)? as usize
        } else if let Bound::Fixed(n) = self.maximum {
            n
        } else {
            return Err(BAD);
        };
        let (offset, actual) = if self.kind.varying() {
            let [offset, actual] = read::<[u32; 2]>(prefix.variance, 0)?;
            (offset as usize, actual as usize)
        } else {
            (0, maximum)
        };
        let counts = self.validate(Counts {
            maximum,
            offset,
            actual,
        })?;
        let span = self.span(prefix.cursor, counts)?;
        if window(stub, 1, span.end - span.cursor, false)?.cursor != span.cursor {
            return Err(BAD);
        }
        if self.fixed != 0 {
            // Negative offsets in a flat conformant structure refer back
            // into its fixed fields. Check those scalar counts without
            // ever following a pointer supplied by wire data.
            for (bound, expected, variance) in [
                (self.maximum, maximum, false),
                (self.actual.unwrap_or(Bound::Fixed(actual)), actual, true),
            ] {
                if let Bound::Correlation { ty, op, offset } = bound {
                    if ty & 0xf0 == 0 {
                        let width = scalar_width(ty)?;
                        let distance = offset.unsigned_abs() as usize;
                        if op == 0x54 || offset >= 0 || distance > self.fixed || distance < width {
                            return Err(UNSUPPORTED);
                        }
                        if bound.get(stub, span.body + self.fixed, variance)? != expected {
                            return Err(INVALID_BOUND);
                        }
                    }
                }
            }
        }
        if self.text {
            let terminated = if self.unit == 1 {
                read::<u8>(span.end - 1, 0)? == 0
            } else {
                read::<u16>(span.end - 2, 0)? == 0
            };
            if !terminated {
                return Err(INVALID_BOUND);
            }
        }
        Ok((counts, span))
    }

    unsafe fn save_counts(&self, stub: usize, counts: Counts) {
        if self.kind.conformant() {
            set(stub, MAX_COUNT, counts.maximum);
        }
        if self.kind.varying() {
            set(stub, OFFSET, [counts.offset as u32, counts.actual as u32]);
        }
    }

    unsafe fn advance(&self, stub: usize, counts: Counts, span: Span, mark: bool) {
        self.save_counts(stub, counts);
        if mark && !self.kind.string() {
            set(stub, MARK, span.body);
        }
        set(stub, BUFFER, span.end);
    }
}

pub(super) unsafe fn flat_arm(stub: usize, format: usize) -> Result<(usize, usize)> {
    let kind = match read::<u8>(format, 0)? {
        0x15 => SimpleStruct,
        0x1d | 0x1e => FixedArray,
        _ => return Err(UNSUPPORTED),
    };
    let layout = Layout::parse(stub, format, kind)?;
    let counts = layout.input_counts(stub, 0)?;
    Ok((layout.alignment, counts.maximum * layout.unit))
}

pub unsafe fn buffer_size(kind: Kind, stub: usize, memory: usize, format: usize) -> Result<()> {
    access(stub, ACTUAL_COUNT + 4, true)?;
    let layout = Layout::parse(stub, format, kind)?;
    let counts = layout.input_counts(stub, memory)?;
    let cursor = read::<u32>(stub, LENGTH)? as usize;
    let end = u32::try_from(layout.span(cursor, counts)?.end).map_err(|_| BAD)?;
    layout.save_counts(stub, counts);
    set(stub, LENGTH, end);
    Ok(())
}

pub unsafe fn memory_size(kind: Kind, stub: usize, format: usize) -> Result<u32> {
    access(stub, ACTUAL_COUNT + 4, true)?;
    let layout = Layout::parse(stub, format, kind)?;
    let (counts, span) = layout.wire(stub)?;
    let bytes = (layout.fixed + counts.maximum * layout.unit) as u32;
    let total = read::<u32>(stub, MEMORY_SIZE)?
        .checked_add(bytes)
        .ok_or(BAD)?;
    set(stub, MEMORY_SIZE, total);
    layout.advance(
        stub,
        counts,
        span,
        !matches!(kind, SimpleStruct | VaryingArray),
    );
    // NdrFixedArrayMemorySize returns this array's size while still updating
    // the running total on the message.
    Ok(if kind == FixedArray { bytes } else { total })
}

// Stage the fixed prefix before moving the tail. Caller input and wire
// storage may overlap. Only the bounded (u16) record prefix needs a copy.
unsafe fn prefix_bytes(base: usize, length: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if length != 0 {
        access(base, length, false)?;
        bytes.try_reserve_exact(length).map_err(|_| OUT_OF_MEMORY)?;
        ptr::copy_nonoverlapping(base as *const u8, bytes.as_mut_ptr(), length);
        bytes.set_len(length);
    }
    Ok(bytes)
}

pub unsafe fn marshal(kind: Kind, stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    access(stub, ACTUAL_COUNT + 4, true)?;
    let layout = Layout::parse(stub, format, kind)?;
    let counts = layout.input_counts(stub, memory)?;
    let span = layout.span(read(stub, BUFFER)?, counts)?;
    if window(stub, 1, span.end - span.cursor, true)?.cursor != span.cursor {
        return Err(BAD);
    }
    let bytes = span.end - span.data;
    let fixed = prefix_bytes(memory, layout.fixed)?;
    if bytes != 0 {
        let source = memory.checked_add(layout.fixed).ok_or(BAD)?;
        access(source, bytes, false)?;
        // Move payload first to allow in-place marshaling across a prefix.
        ptr::copy(source as *const u8, span.data as *mut u8, bytes);
    }
    ptr::write_bytes(span.cursor as *mut u8, 0, span.data - span.cursor);
    if !fixed.is_empty() {
        ptr::copy_nonoverlapping(fixed.as_ptr(), span.body as *mut u8, fixed.len());
    }
    if kind.conformant() {
        set(span.header, 0, counts.maximum as u32);
    }
    if kind.varying() {
        set(span.variance, 0, [0u32, counts.actual as u32]);
    }
    layout.advance(stub, counts, span, true);
    Ok(ptr::null_mut())
}

pub unsafe fn unmarshal(
    kind: Kind,
    stub: usize,
    slot: usize,
    format: usize,
    force: bool,
) -> Result<*mut u8> {
    access(stub, ACTUAL_COUNT + 4, true)?;
    access(slot, size_of::<usize>(), true)?;
    let layout = Layout::parse(stub, format, kind)?;
    let (counts, span) = layout.wire(stub)?;
    let mut dst = read::<usize>(slot, 0)?;
    let borrow = !force
        && dst == 0
        && read::<u8>(stub, IS_CLIENT)? == 0
        && (!kind.varying() || (kind == ConformantString && counts.actual == counts.maximum));
    if borrow {
        dst = span.body;
    } else {
        let capacity = layout.fixed + counts.maximum * layout.unit;
        let fresh = force || dst == 0;
        if fresh {
            dst = allocate(stub, capacity)? as usize;
            // A guest allocator may have moved or released the input buffer.
            access(stub, ACTUAL_COUNT + 4, true)?;
            access(slot, size_of::<usize>(), true)?;
            if layout.wire(stub)? != (counts, span) {
                return Err(BAD);
            }
        }
        let offset = layout.fixed + counts.offset * layout.unit;
        let bytes = span.end - span.data;
        access(dst, capacity, true)?;
        let fixed = prefix_bytes(span.body, layout.fixed)?;
        if bytes != 0 {
            ptr::copy(span.data as *const u8, (dst + offset) as *mut u8, bytes);
        }
        if !fixed.is_empty() {
            ptr::copy_nonoverlapping(fixed.as_ptr(), dst as *mut u8, fixed.len());
        }
        if fresh && !kind.string() {
            // NdrAllocateZero for untransmitted array elements. A supplied
            // destination keeps its original elements outside this slice.
            ptr::write_bytes((dst + layout.fixed) as *mut u8, 0, offset - layout.fixed);
            ptr::write_bytes(
                (dst + offset + bytes) as *mut u8,
                0,
                capacity - offset - bytes,
            );
        }
    }
    set(slot, 0, dst);
    layout.advance(stub, counts, span, true);
    Ok(ptr::null_mut())
}

pub unsafe fn free(kind: Kind, stub: usize, memory: usize, format: usize) -> Result<()> {
    // The caller owns the top-level object. These entry points traverse
    // embedded pointers only. The validated, flat formats below have none.
    // Reject FC_PP and complex elements before altering correlation state.
    let layout = Layout::parse(stub, format, kind)?;
    if kind.conformant() || kind.varying() {
        access(stub, ACTUAL_COUNT + 4, true)?;
        layout.save_counts(stub, layout.input_counts(stub, memory)?);
        if kind == ConformantStruct {
            set(stub, MARK, read::<usize>(stub, BUFFER)?);
        }
    }
    Ok(())
}
