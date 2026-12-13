//! In-place conversion of NDR32 parameters before unmarshalling.
//! Microsoft Learn's NdrConvert, Procedure Format Strings and Parameter
//! Descriptors describe the two streams. See [MS-RPCE] and [C706] ch. 14
//! for the representation label and alignment. Wine's NdrConvert bodies
//! are stubs. The aggregate descriptors follow Microsoft Learn's Arrays,
//! Structures, Strings, Pointers, Unions and Transmit_as and Represent_as
//! (Type Format Strings).
//!
//! Wine 12.0-rc2 include/rpcndr.h and rpcdcep.h, Copyright 2000 Francois
//! Gouget, include/ndrtypes.h and dlls/rpcrt4/ndr_stubless.h, Copyright
//! 2006-2007 Robert Shearman for CodeWeavers, tools/widl/typegen.c,
//! Copyright 2005-2006 Eric Kohl and Robert Shearman. Wire layouts follow
//! dlls/rpcrt4/ndr_marshall.c, Copyright 2002 Greg Turner and 2003-2006
//! CodeWeavers, and ndr_ole.c, Copyright 2001 Ove Kåven, TransGaming
//! Technologies.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::stub::values::{Bound, Counts, Kind, Layout};
use super::stub::{access, complex, scalar_layout, unions, window};
use super::{bytecount, read, xmit, Result, BAD, LIMIT, UNSUPPORTED};
use std::ptr;

// [MS-RPCE] 2.2.4.12, NDR transfer syntax version 2.0.
pub(in super::super) const NDR32: [u8; 20] =
    [4, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60, 2, 0, 0, 0];

const INVALID_BOUND: i32 = 1734;
const FC_IGNORE: u8 = 0x0f;
const FC_RP: u8 = 0x11;
const FC_UP: u8 = 0x12;
const FC_OP: u8 = 0x13;
const FC_SIMPLE_POINTER: u8 = 0x08;
const FC_POINTER_DEREF: u8 = 0x10;
const FC_RANGE: u8 = 0xb7;
const FC_IN_PARAM: u8 = 0x4d;
const FC_IN_PARAM_BASETYPE: u8 = 0x4e;
const FC_IN_PARAM_NO_FREE_INST: u8 = 0x4f;
const FC_IN_OUT_PARAM: u8 = 0x50;
const FC_OUT_PARAM: u8 = 0x51;
const FC_RETURN_PARAM: u8 = 0x52;
const FC_RETURN_PARAM_BASETYPE: u8 = 0x53;
const FC_END: u8 = 0x5b;
const FC_PAD: u8 = 0x5c;

const IS_PIPE: u16 = 0x04;
const IS_IN: u16 = 0x08;
const IS_OUT: u16 = 0x10;
const IS_RETURN: u16 = 0x20;
const IS_BASETYPE: u16 = 0x40;

// Static MIDL format strings have no length parameter. For heap-backed
// descriptors also stop at the end of the actual allocation.
pub(in super::super) struct Format {
    base: usize,
    length: usize,
}

struct Packed {
    layout: complex::Plan,
    targets: Vec<usize>,
    conformance: Option<usize>,
}

impl Format {
    pub(in super::super) unsafe fn new(base: usize) -> Result<Self> {
        access(base, 1, false)?;
        let length = crate::heap::size(base as *mut _).unwrap_or(usize::MAX);
        Ok(Self { base, length })
    }

    pub(in super::super) unsafe fn get<T: Copy>(&self, at: usize) -> Result<T> {
        if at.checked_add(size_of::<T>()).ok_or(BAD)? > self.length {
            return Err(BAD);
        }
        read(self.base, at)
    }

    unsafe fn relative(&self, at: usize) -> Result<usize> {
        at.checked_add_signed(self.get::<i16>(at)? as isize).ok_or(BAD)
    }

    unsafe fn stride(stub: usize) -> Result<usize> {
        match read::<u8>(stub, 96)? {
            n @ (0 | 2) => Ok(4 + n as usize),
            _ => Err(UNSUPPORTED),
        }
    }

    // WIDL's Win64 FC_IP descriptor is either an inline IID or a direct
    // top-level iid_is pointer slot. Only the unmarshaler needs the actual
    // IID. This pass checks the correlation shape without dereferencing it.
    pub(in super::super) unsafe fn interface_description(&self, offset: usize, stub: usize) -> Result<Option<usize>> {
        match self.get::<[u8; 2]>(offset)? {
            [0x2f, 0x5a] => {
                self.get::<[u8; 16]>(offset + 2)?;
                Ok(None)
            }
            [0x2f, FC_PAD] => {
                if self.get::<[u8; 2]>(offset + 2)? != [0x2b, 0] {
                    return Err(UNSUPPORTED);
                }
                let slot = usize::try_from(self.get::<i16>(offset + 4)?).map_err(|_| BAD)?;
                if slot % 8 != 0 {
                    return Err(BAD);
                }
                if Self::stride(stub)? == 6 && !matches!(self.get::<u16>(offset + 6)?, 4 | 5) {
                    return Err(UNSUPPORTED);
                }
                Ok(Some(slot))
            }
            [0x2f, _] => Err(UNSUPPORTED),
            _ => Err(BAD),
        }
    }

    // Layout::parse validates the member type, element size and correlation
    // expressions. First ensure its reads stay within this type table, even
    // when the conformant tail is described before the structure.
    unsafe fn check_layout(&self, stub: usize, offset: usize, depth: u8) -> Result<Kind> {
        use Kind::*;
        let kind = match self.get::<u8>(offset)? {
            0x15 => SimpleStruct,
            0x17 => ConformantStruct,
            0x19 => ConformantVaryingStruct,
            0x1b => ConformantArray,
            0x1c => ConformantVaryingArray,
            0x1d | 0x1e => FixedArray,
            0x1f | 0x20 => VaryingArray,
            0x22 | 0x25 => ConformantString,
            0x26 | 0x29 => NonConformantString,
            _ => return Err(UNSUPPORTED),
        };
        let tail = match kind {
            ConformantStruct | ConformantVaryingStruct => {
                self.get::<u8>(offset + 6)?;
                self.relative(offset + 4)?
            }
            _ => offset,
        };
        let stride = || Self::stride(stub);
        let element = match self.get::<u8>(tail)? {
            0x15 | 0x26 | 0x29 => {
                self.get::<u16>(tail + 2)?;
                None
            }
            0x22 | 0x25 => {
                if self.get::<u8>(tail + 1)? == 0x44 {
                    self.get::<u8>(tail + 1 + stride()?)?;
                }
                None
            }
            0x1b => Some(4 + stride()?),
            0x1c => Some(4 + 2 * stride()?),
            0x1d => Some(4),
            0x1e => Some(6),
            0x1f => Some(8 + stride()?),
            0x20 => Some(12 + stride()?),
            _ => return Err(UNSUPPORTED),
        };
        if let Some(at) = element {
            let at = tail + at;
            let fc = self.get::<u8>(at)?;
            let mut end = if fc == 0x4c {
                // Mirror Layout::parse_nested's depth and padding rules
                // before following an embedded element's relative offset.
                if depth >= 16 || self.get::<u8>(at + 1)? != 0 {
                    return Err(UNSUPPORTED);
                }
                let target = self.relative(at + 2)?;
                if !matches!(self.get::<u8>(target)?, 0x15 | 0x1d | 0x1e) {
                    return Err(UNSUPPORTED);
                }
                self.check_layout(stub, target, depth + 1)?;
                at + 4
            } else {
                scalar_layout(fc)?;
                at + 1
            };
            if self.get::<u8>(end)? == FC_PAD {
                end += 1;
            }
            if self.get::<u8>(end)? != FC_END {
                return Err(BAD);
            }
        }
        Ok(kind)
    }

    unsafe fn layout(&self, stub: usize, offset: usize) -> Result<(Kind, Layout)> {
        let kind = self.check_layout(stub, offset, 0)?;
        let ptr = self.base.checked_add(offset).ok_or(BAD)?;
        Ok((kind, Layout::parse(stub, ptr, kind)?))
    }

    // A procedure parameter can reference a fixed, pointer-free record
    // or array. Check offsets against the original guest type table first.
    pub(in super::super) unsafe fn flat_parameter(&self, stub: usize, at: usize) -> Result<(usize, usize)> {
        self.check_layout(stub, at, 0)?;
        super::stub::values::flat_arm(stub, self.base.checked_add(at).ok_or(BAD)?)
    }

    // A complete FC_BOGUS_STRUCT stores pointer descriptions after its
    // fixed fields. Validate the type table even for a null wire ID. Do
    // not recurse through arbitrary pointer chains or invoke callbacks.
    unsafe fn deferred_target(&self, stub: usize, at: usize) -> Result<usize> {
        let [kind, flags, _, _] = self.get::<[u8; 4]>(at)?;
        if !matches!(kind, FC_UP | FC_OP) || !matches!(flags, 0 | FC_SIMPLE_POINTER) {
            return Err(UNSUPPORTED);
        }
        let target = if flags == FC_SIMPLE_POINTER { at + 2 } else { self.relative(at + 2)? };
        match self.get::<u8>(target)? {
            0x15 | 0x1d | 0x1e if flags == 0 => { self.layout(stub, target)?; }
            0x22 | 0x25 if matches!(self.get::<u8>(target + 1)?, 0 | FC_PAD) => (),
            fc => { scalar_layout(fc)?; }
        }
        Ok(target)
    }

    // Pointer arrays own one deferred queue for the entire body. Expand
    // the checked descriptors in the same row order as the native plan.
    unsafe fn deferred_array(
        &self,
        stub: usize,
        offset: usize,
        position: usize,
    ) -> Result<Option<Packed>> {
        let at = offset + position;
        let mut targets = match self.get::<u8>(at)? {
            FC_UP | FC_OP => vec![self.deferred_target(stub, at)?],
            0x4c => {
                let target = self.relative(at + 2)?;
                if self.get::<u8>(target)? != 0x1a || self.get::<u16>(target + 6)? == 0 {
                    return Ok(None);
                }
                self.complex(stub, target)?.targets
            }
            _ => return Ok(None),
        };
        let stop = at + 4 + usize::from(self.get::<u8>(at + 4)? == FC_PAD);
        if self.get::<u8>(stop)? != FC_END {
            return Err(UNSUPPORTED);
        }
        let base = self.base.checked_add(offset).ok_or(BAD)?;
        let (plan, count, conformant) = complex::deferred_array_plan(stub, base)?;
        if count == 0 {
            targets.clear();
        } else {
            let row = targets.len();
            targets.try_reserve_exact((count - 1) * row).map_err(|_| super::super::OUT_OF_MEMORY)?;
            for _ in 1..count {
                targets.extend_from_within(0..row);
            }
        }
        Ok(Some(Packed { layout: plan, targets, conformance: conformant.then_some(count) }))
    }

    // A packed layout has separate memory and wire offsets. Keep the
    // relative targets of both embedded fields and deferred referents
    // in descriptor order, using the same plan as NdrComplex*Unmarshall.
    unsafe fn complex(&self, stub: usize, offset: usize) -> Result<Packed> {
        let mut pointers = None;
        let (form, mut pos) = match self.get::<u8>(offset)? {
            0x1a => {
                if self.get::<u16>(offset + 4)? != 0 {
                    return Err(UNSUPPORTED); // conformant tail
                }
                pointers = complex::Plan::pointer_table(stub, self.get(offset + 6)?)?;
                (complex::Form::Struct, 8)
            }
            0x21 => (complex::Form::Array, 4 + 2 * Self::stride(stub)?),
            _ => return Err(UNSUPPORTED),
        };
        if form == complex::Form::Array {
            if let Some(array) = self.deferred_array(stub, offset, pos)? {
                return Ok(array);
            }
        }
        let mut targets = Vec::new();
        let mut pointer_index = 0usize;
        while pos <= u16::MAX as usize {
            if pointers.is_some_and(|table| pos >= table) {
                return Err(UNSUPPORTED);
            }
            let fc = self.get::<u8>(offset + pos)?;
            pos += 1;
            match fc {
                FC_END => {
                    let ptr = self.base.checked_add(offset).ok_or(BAD)?;
                    let layout = complex::Plan::parse_body(form, stub, ptr, pointers)?;
                    if form == complex::Form::Array && layout.fields.len() != 1 {
                        return Err(UNSUPPORTED);
                    }
                    return Ok(Packed { layout, targets, conformance: None });
                }
                FC_PAD | 0x37..=0x39 | 0x3d..=0x43 => (),
                0x36 => {
                    let at = offset + pointers.ok_or(UNSUPPORTED)? + 4 * pointer_index;
                    let target = self.deferred_target(stub, at)?;
                    targets.try_reserve(1).map_err(|_| super::super::OUT_OF_MEMORY)?;
                    targets.push(target);
                    pointer_index += 1;
                }
                0x4c => {
                    let target = self.relative(offset + pos + 1)?;
                    let (kind, _) = self.layout(stub, target)?;
                    if !matches!(kind, Kind::SimpleStruct | Kind::FixedArray) {
                        return Err(UNSUPPORTED);
                    }
                    targets.try_reserve(1).map_err(|_| super::super::OUT_OF_MEMORY)?;
                    targets.push(target);
                    pos += 3;
                }
                _ => {
                    scalar_layout(fc)?;
                }
            }
        }
        Err(BAD)
    }

    // The byte-count argument is independent of its output buffer. For
    // transmit_as and represent_as the wire carries the transmitted type.
    // Use the same descriptor validation as the native codecs, without
    // calling conversion routines or validating local destination storage.
    unsafe fn wire_type(&self, stub: usize, offset: usize) -> Result<usize> {
        let ptr = self.base.checked_add(offset).ok_or(BAD)?;
        match self.get::<u8>(offset)? {
            0x2c => {
                let after = offset + 2 + Self::stride(stub)?;
                self.get::<u8>(after - 1)?;
                let target = if self.get::<u8>(offset + 1)? == FC_PAD {
                    self.check_layout(stub, after, 0)?;
                    after
                } else {
                    offset + 1
                };
                bytecount::Descriptor::parse(stub, ptr)?;
                Ok(target)
            }
            0x2d | 0x2e => {
                let target = self.relative(offset + 8)?;
                if matches!(self.get::<u8>(target)?, 0x15..=0x29) {
                    self.check_layout(stub, target, 0)?;
                }
                xmit::Descriptor::parse(stub, ptr)?;
                Ok(target)
            }
            _ => Ok(offset),
        }
    }

    unsafe fn union(&self, stub: usize, offset: usize) -> Result<unions::Union> {
        let (form, table) = match self.get::<u8>(offset)? {
            0x2a => (unions::Form::Encapsulated, offset + 2),
            0x2b => (unions::Form::NonEncapsulated, self.relative(offset + 2 + Self::stride(stub)?)?),
            _ => return Err(UNSUPPORTED),
        };
        let selector = self.get::<u16>(table + 2)?;
        if selector & 0xf000 != 0 {
            return Err(UNSUPPORTED); // legacy MIDL 1.0 arm alignment
        }
        // The arm selector ends with a default descriptor, even when
        // there is no default case. Check this before scanning the table.
        self.get::<u16>(table + 4 + 6 * selector as usize)?;
        let ptr = self.base.checked_add(offset).ok_or(BAD)?;
        let union = unions::Union::parse(form, stub, ptr)?;
        if union.table != self.base.checked_add(table).ok_or(BAD)? {
            return Err(BAD);
        }
        Ok(union)
    }
}

// Keep a single copy of each array element's field plan. Nested repeats
// are bounded by the same depth limit as the descriptor walk.
#[derive(Clone, Copy)]
enum Step {
    Swap { start: usize, end: usize, width: usize },
    Repeat { body: usize, count: usize, stride: usize },
}

// The generated stub unmarshals from the same cursor after conversion.
// Check both RPC_MESSAGE.BufferLength and any narrower explicit stub bounds.
// Only the wire values change, never the cursors, representation or padding.
struct Plan {
    cursor: usize,
    limit: usize,
    client: bool,
    swaps: Vec<Step>,
}

impl Plan {
    unsafe fn new(stub: usize, msg: usize) -> Result<Self> {
        let syntax = read::<usize>(msg, 32)?;
        if syntax != 0 && read::<[u8; 20]>(syntax, 0)? != NDR32 {
            return Err(UNSUPPORTED);
        }
        let base = read::<usize>(msg, 16)?;
        let size = read::<u32>(msg, 24)? as usize;
        if size > LIMIT || (base == 0 && size != 0) {
            return Err(BAD);
        }
        let mut limit = base.checked_add(size).ok_or(BAD)?;
        if size != 0 {
            access(base, size, false)?;
            if (base < msg.checked_add(80).ok_or(BAD)? && msg < limit)
                || (base < stub.checked_add(400).ok_or(BAD)? && stub < limit)
            {
                return Err(BAD);
            }
        }
        let cursor = if read::<u16>(stub, 192)? & (1 << 9) != 0 {
            // fBufferValid can refer to NdrGetBuffer storage or a reply
            // owned by IRpcChannelBuffer. Respect the active owner's limit.
            let bounds = window(stub, 1, 0, false)?;
            limit = limit.min(bounds.limit);
            bounds.cursor
        } else {
            let [buffer, start, end] = read::<[usize; 3]>(stub, 8)?;
            if end != 0 {
                limit = limit.min(end);
            } else if start != 0 {
                let length = read::<u32>(stub, 40)? as usize;
                if length != 0 {
                    limit = limit.min(start.checked_add(length).ok_or(BAD)?);
                }
            }
            let cursor = if buffer == 0 { base } else { buffer };
            if cursor < start {
                return Err(BAD);
            }
            cursor
        };
        if cursor < base || cursor > limit {
            return Err(BAD);
        }
        Ok(Self { cursor, limit, client: read::<u8>(stub, 56)? != 0, swaps: Vec::new() })
    }

    fn push(&mut self, step: Step) -> Result<()> {
        if self.swaps.len() >= LIMIT / size_of::<Step>() {
            return Err(super::super::OUT_OF_MEMORY);
        }
        self.swaps.try_reserve(1).map_err(|_| super::super::OUT_OF_MEMORY)?;
        self.swaps.push(step);
        Ok(())
    }

    fn run(&mut self, start: usize, width: usize, count: usize) -> Result<usize> {
        if !matches!(width, 1 | 2 | 4 | 8) {
            return Err(UNSUPPORTED);
        }
        let len = width.checked_mul(count).ok_or(BAD)?;
        let end = start.checked_add(len).ok_or(BAD)?;
        if end > self.limit {
            return Err(BAD);
        }
        // Plan::new checked the whole message for read access. Padding and
        // single-byte fields never need write access.
        if width > 1 && len != 0 {
            access(start, len, true)?;
            self.push(Step::Swap { start, end, width })?;
        }
        Ok(end)
    }

    fn scalar(&mut self, fc: u8) -> Result<()> {
        if fc == FC_IGNORE {
            return Ok(());
        }
        // FC_ENUM16 is two bytes on the wire. FC_INT3264 and FC_UINT3264
        // are four bytes even with eight-byte native arguments.
        let (width, _) = scalar_layout(fc)?;
        let at = self.cursor.checked_next_multiple_of(width).ok_or(BAD)?;
        self.cursor = self.run(at, width, 1)?;
        Ok(())
    }

    unsafe fn count(&mut self, at: usize) -> Result<usize> {
        self.run(at, 4, 1)?;
        Ok(u32::from_be(read(at, 0)?) as usize)
    }

    // A flat structure's count fields are already on the wire. Check
    // negative offsets against this fixed prefix, without dereferencing a
    // guest-supplied pointer or treating unconverted bytes as native values.
    unsafe fn fixed_count(bound: Bound, expected: usize, body: usize, fixed: usize) -> Result<()> {
        let Bound::Correlation { ty, op, offset } = bound else { return Ok(()) };
        if ty & 0xf0 != 0 {
            // Stack correlations are checked by the unmarshalling pass.
            return Ok(());
        }
        let (width, _) = scalar_layout(ty)?;
        let distance = offset.unsigned_abs() as usize;
        if op == 0x54 || offset >= 0 || distance > fixed || distance < width {
            return Err(UNSUPPORTED);
        }
        let mut native = [0u8; 8];
        ptr::copy_nonoverlapping((body + fixed - distance) as *const u8, native.as_mut_ptr(), width);
        native[..width].reverse();
        let local = Bound::Correlation { ty, op, offset: 0 };
        if local.get(0, native.as_ptr() as usize, false)? != expected {
            return Err(INVALID_BOUND);
        }
        Ok(())
    }

    unsafe fn aggregate(
        &mut self,
        stub: usize,
        types: &Format,
        offset: usize,
        cursor: usize,
        limit: usize,
        depth: usize,
    ) -> Result<usize> {
        // Embedded flat structures cannot be recursive. Bound the walk on
        // corrupt cycles, including references with a negative type offset.
        if depth >= 32 {
            return Err(UNSUPPORTED);
        }
        let (kind, layout) = types.layout(stub, offset)?;
        if depth != 0 && !matches!(kind, Kind::SimpleStruct | Kind::FixedArray) {
            return Err(UNSUPPORTED);
        }
        let prefix = layout.span(cursor, Counts { maximum: 0, offset: 0, actual: 0 })?;
        if prefix.data > limit {
            return Err(BAD);
        }
        let maximum = if kind.conformant() {
            self.count(prefix.header)?
        } else if let Bound::Fixed(n) = layout.maximum {
            n
        } else {
            return Err(BAD);
        };
        let (start, actual) = if kind.varying() {
            (self.count(prefix.variance)?, self.count(prefix.variance + 4)?)
        } else {
            (0, maximum)
        };
        let counts = layout.validate(Counts { maximum, offset: start, actual })?;
        let span = layout.span(cursor, counts)?;
        if span.end > limit {
            return Err(BAD);
        }
        if kind == Kind::SimpleStruct || layout.fixed != 0 {
            let fixed = if kind == Kind::SimpleStruct { maximum } else { layout.fixed };
            let end = span.body.checked_add(fixed).ok_or(BAD)?;
            self.members(stub, types, offset, span.body, end, depth)?;
            if layout.fixed != 0 {
                Self::fixed_count(layout.maximum, maximum, span.body, fixed)?;
                if let Some(bound) = layout.actual {
                    Self::fixed_count(bound, actual, span.body, fixed)?;
                }
            }
        }
        if let Some(target) = layout.embedded {
            let child = target.checked_sub(types.base).ok_or(BAD)?;
            self.repeated(stub, types, child, span.data, layout.unit, actual, depth + 1)?;
        } else if kind != Kind::SimpleStruct {
            if layout.text {
                // validate() guarantees a nonempty transmitted string.
                let last = span.end - layout.unit;
                let nul = if layout.unit == 1 { read::<u8>(last, 0)? == 0 } else { read::<u16>(last, 0)? == 0 };
                if !nul {
                    return Err(INVALID_BOUND);
                }
            }
            self.run(span.data, layout.unit, actual)?;
        }
        Ok(span.end)
    }

    unsafe fn repeated(
        &mut self,
        stub: usize,
        types: &Format,
        target: usize,
        start: usize,
        stride: usize,
        count: usize,
        depth: usize,
    ) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let len = stride.checked_mul(count).ok_or(BAD)?;
        if start.checked_add(len).ok_or(BAD)? > self.limit {
            return Err(BAD);
        }
        let first = self.swaps.len();
        if count > 1 {
            self.push(Step::Repeat { body: 0, count, stride })?;
        }
        let end = start + stride;
        if self.aggregate(stub, types, target, start, end, depth)? != end {
            return Err(BAD);
        }
        if count > 1 {
            let body = self.swaps.len() - first - 1;
            if body == 0 {
                self.swaps.pop(); // only single-byte fields
            } else {
                // The checked span bounds the final repetition, including
                // any repeated fields inside its nested records.
                access(start, len, true)?;
                self.swaps[first] = Step::Repeat { body, count, stride };
            }
        }
        Ok(())
    }

    // FC_STRUCT, FC_CSTRUCT and FC_CVSTRUCT describe block-copyable
    // records. The member layout distinguishes fields from padding, which
    // must not be byte-swapped. Pointer layouts and native/wire size
    // mismatches require a separate interpreter.
    unsafe fn members(
        &mut self,
        stub: usize,
        types: &Format,
        offset: usize,
        mut cursor: usize,
        end: usize,
        depth: usize,
    ) -> Result<()> {
        let [fc, align] = types.get::<[u8; 2]>(offset)?;
        let align = align as usize + 1;
        let mut at = offset + if fc == 0x15 { 4 } else { 6 };
        let mut field = false;
        for _ in 0..=u16::MAX {
            let member = types.get::<u8>(at)?;
            at += 1;
            match member {
                FC_END => {
                    if !field || (cursor != end && cursor.checked_next_multiple_of(align) != Some(end)) {
                        return Err(BAD);
                    }
                    return Ok(());
                }
                FC_PAD => {
                    if types.get::<u8>(at)? != FC_END {
                        return Err(BAD);
                    }
                }
                0x37..=0x39 => {
                    // FC_ALIGNM2, FC_ALIGNM4, FC_ALIGNM8
                    cursor = cursor.checked_next_multiple_of(2usize << (member - 0x37)).ok_or(BAD)?;
                }
                0x3d..=0x43 => {
                    // FC_STRUCTPAD1 .. FC_STRUCTPAD7
                    cursor = cursor.checked_add((member - 0x3c) as usize).ok_or(BAD)?;
                }
                0x4c => {
                    // FC_EMBEDDED_COMPLEX, memory padding, relative type offset
                    cursor = cursor.checked_add(types.get::<u8>(at)? as usize).ok_or(BAD)?;
                    let target = types.relative(at + 1)?;
                    cursor = self.aggregate(stub, types, target, cursor, end, depth + 1)?;
                    field = true;
                    at += 3;
                }
                _ => {
                    let (width, native) = scalar_layout(member)?;
                    if width != native || width > align {
                        return Err(UNSUPPORTED);
                    }
                    cursor = cursor.checked_next_multiple_of(width).ok_or(BAD)?;
                    cursor = self.run(cursor, width, 1)?;
                    field = true;
                }
            }
            if cursor > end {
                return Err(BAD);
            }
        }
        Err(BAD)
    }

    unsafe fn packed(&mut self, stub: usize, types: &Format, offset: usize) -> Result<()> {
        let Packed { layout, targets, conformance } = types.complex(stub, offset)?;
        if let Some(count) = conformance {
            let at = self.cursor.checked_next_multiple_of(4).ok_or(BAD)?;
            if self.count(at)? != count {
                return Err(INVALID_BOUND);
            }
            self.cursor = at + 4;
            if count == 0 {
                self.cursor = layout.head(self.cursor)?.1;
                return if self.cursor <= self.limit { Ok(()) } else { Err(BAD) };
            }
        }
        let (header, data) = layout.head(self.cursor)?;
        if data > self.limit {
            return Err(BAD);
        }
        let maximum = if layout.maximum.is_some() { self.count(header)? } else { layout.default };
        let (start, actual) = if layout.actual.is_some() {
            let variance = header + 4 * usize::from(layout.maximum.is_some());
            (self.count(variance)?, self.count(variance + 4)?)
        } else {
            (0, maximum)
        };
        let span = layout.span(self.cursor, maximum, start, actual)?;
        if span.end > self.limit {
            return Err(BAD);
        }
        // Inline fields have known offsets. Deferred data starts after
        // the entire body, in field order, regardless of intervening scalars.
        self.cursor = span.end;
        if actual != 0 {
            let mut nested = targets.into_iter();
            for field in &layout.fields {
                let at = span.data + field.wire;
                if field.fc == 0x36 {
                    let target = nested.next().ok_or(BAD)?;
                    if self.count(at)? != 0 {
                        match types.get::<u8>(target)? {
                            0x15 | 0x1d | 0x1e | 0x22 | 0x25 => {
                                self.cursor = self.aggregate(stub, types, target, self.cursor, self.limit, 0)?;
                            }
                            fc => self.scalar(fc)?,
                        }
                    }
                    continue;
                }
                if field.fc != 0x4c {
                    // One element descriptor for an array. Packed records
                    // have actual == 1 and may contain many scalar fields.
                    self.run(at, field.bytes, actual)?;
                    continue;
                }
                let target = nested.next().ok_or(BAD)?;
                if actual > 1 && (field.wire != 0 || field.bytes != layout.bytes) {
                    return Err(UNSUPPORTED);
                }
                self.repeated(stub, types, target, at, field.bytes, actual, 1)?;
            }
        }
        Ok(())
    }

    // The switch is present on the wire for both union forms. Select the
    // arm using the big-endian wire value, before modifying any bytes.
    unsafe fn union(&mut self, stub: usize, types: &Format, offset: usize) -> Result<()> {
        let layout = types.union(stub, offset)?;
        let at = self.cursor.checked_next_multiple_of(layout.increment.max(layout.wire_width)).ok_or(BAD)?;
        self.cursor = self.run(at, layout.wire_width, 1)?;
        let tag = match layout.wire_width {
            1 => u32::from(read::<u8>(at, 0)?),
            2 => u32::from(u16::from_be(read(at, 0)?)),
            4 => u32::from_be(read(at, 0)?),
            _ => return Err(BAD),
        };
        let (field, ty) = layout.select(tag)?;
        match ty {
            0 => Ok(()),
            0x8000..=0x80ff => {
                if scalar_layout(ty as u8)?.1 > layout.storage {
                    return Err(BAD);
                }
                self.scalar(ty as u8)
            }
            _ => {
                let target = types.relative(field.checked_sub(types.base).ok_or(BAD)?)?;
                let size = match types.get::<u8>(target)? {
                    0x15 | 0x1d => types.get::<u16>(target + 2)? as usize,
                    0x1e => types.get::<u32>(target + 2)? as usize,
                    _ => return Err(UNSUPPORTED),
                };
                if size > layout.storage {
                    return Err(BAD);
                }
                self.cursor = self.aggregate(stub, types, target, self.cursor, self.limit, 1)?;
                Ok(())
            }
        }
    }

    // A top-level reference carries only its referent. Unique and object
    // pointers carry an aligned 32-bit identifier, and zero omits the body.
    // Never use the wire identifier as a memory address.
    unsafe fn pointee(&mut self, types: &Format, offset: usize) -> Result<Option<usize>> {
        let [kind, flags, lo, hi] = types.get::<[u8; 4]>(offset)?;
        if flags & !0x1e != 0 {
            return Err(UNSUPPORTED);
        }
        let target = if flags & FC_SIMPLE_POINTER != 0 {
            if matches!(lo, 0x22 | 0x25) {
                if !matches!(hi, 0 | FC_PAD) {
                    return Err(UNSUPPORTED); // sized strings require a type offset
                }
            } else if lo != FC_IGNORE {
                scalar_layout(lo)?;
            }
            offset + 2
        } else {
            types.relative(offset + 2)?
        };
        let fc = types.get::<u8>(target)?;
        if flags & FC_POINTER_DEREF != 0 {
            // The only nested pointer supported is [ref] to [unique].
            // The second descriptor cannot recurse back to a reference.
            if kind != FC_RP || fc != FC_UP {
                return Err(UNSUPPORTED);
            }
            return self.pointee(types, target);
        }
        if kind != FC_RP {
            let at = self.cursor.checked_next_multiple_of(4).ok_or(BAD)?;
            let id = self.count(at)?;
            self.cursor = at + 4;
            if id == 0 {
                return Ok(None);
            }
        }
        Ok(Some(target))
    }

    unsafe fn indirect(&mut self, stub: usize, offset: usize) -> Result<()> {
        let desc = read::<usize>(stub, 168)?;
        let types = Format::new(read::<usize>(desc, 64)?)?;
        self.value(stub, &types, offset)
    }

    unsafe fn value(&mut self, stub: usize, types: &Format, offset: usize) -> Result<()> {
        let offset = if matches!(types.get::<u8>(offset)?, FC_RP | FC_UP | FC_OP) {
            let Some(target) = self.pointee(types, offset)? else { return Ok(()) };
            target
        } else {
            offset
        };
        if !self.client && types.get::<u8>(offset)? == 0x2c {
            return Err(UNSUPPORTED); // [byte_count] is an output-only parameter
        }
        let offset = types.wire_type(stub, offset)?;
        let fc = match types.get::<u8>(offset)? {
            FC_RANGE => {
                // Only the value travels. Range validation belongs to
                // NdrRangeUnmarshall and uses the local descriptor bounds.
                let range = types.get::<[u8; 10]>(offset)?;
                match range[1] & 0xf {
                    ty @ (1..=9 | 13 | 14) => ty,
                    _ => return Err(UNSUPPORTED),
                }
            }
            0x1a | 0x21 => return self.packed(stub, types, offset),
            0x2a | 0x2b => return self.union(stub, types, offset),
            0x2f => {
                // FC_IP has a DWORD length at the current cursor. The
                // following OBJREF is an opaque stream handled by COM.
                types.interface_description(offset, stub)?;
                let bytes = self.count(self.cursor)?;
                self.cursor = self.run(self.cursor + 4, 1, bytes)?;
                return Ok(());
            }
            0x30 => {
                // [MS-RPCE] 2.2.1.1.4 and NDRCContextUnmarshall preserve
                // the entire cbNDRContext token, including its UUID.
                types.get::<[u8; 4]>(offset)?;
                let at = self.cursor.checked_next_multiple_of(4).ok_or(BAD)?;
                self.cursor = self.run(at, 1, 20)?;
                return Ok(());
            }
            0x15..=0x29 => {
                self.cursor = self.aggregate(stub, types, offset, self.cursor, self.limit, 0)?;
                return Ok(());
            }
            ty => ty,
        };
        self.scalar(fc)
    }

    unsafe fn legacy(&mut self, stub: usize, format: &Format) -> Result<()> {
        // /Os generates -Oi style parameter records without a procedure
        // header. A return descriptor terminates the list, or FC_END for
        // void. A 16-bit stack size allows at most this many 4-byte slots.
        let mut offset = 0;
        for _ in 0..=u16::MAX as usize / 4 {
            let direction = format.get::<u8>(offset)?;
            match direction {
                FC_END => return Ok(()),
                FC_IN_PARAM_BASETYPE | FC_RETURN_PARAM_BASETYPE => {
                    let fc = format.get::<u8>(offset + 1)?;
                    if self.client == (direction == FC_RETURN_PARAM_BASETYPE) {
                        self.scalar(fc)?;
                    }
                    if direction == FC_RETURN_PARAM_BASETYPE {
                        return Ok(());
                    }
                    offset += 2;
                }
                FC_IN_PARAM | FC_IN_PARAM_NO_FREE_INST | FC_IN_OUT_PARAM | FC_OUT_PARAM | FC_RETURN_PARAM => {
                    let type_offset = format.get::<u16>(offset + 2)?;
                    let output = matches!(direction, FC_OUT_PARAM | FC_RETURN_PARAM);
                    if direction == FC_IN_OUT_PARAM || self.client == output {
                        self.indirect(stub, type_offset as usize)?;
                    }
                    if direction == FC_RETURN_PARAM {
                        return Ok(());
                    }
                    offset += 4;
                }
                _ => return Err(BAD),
            }
        }
        Err(BAD)
    }

    unsafe fn counted(&mut self, stub: usize, format: &Format, count: u8) -> Result<()> {
        for n in 0..count as usize {
            let [lo, hi, _, _, ty, extra] = format.get::<[u8; 6]>(6 * n)?;
            let attrs = u16::from_le_bytes([lo, hi]);
            if attrs & (IS_IN | IS_OUT | IS_RETURN) == 0 {
                return Err(BAD);
            }
            let receiving = if self.client { IS_OUT | IS_RETURN } else { IS_IN };
            if attrs & receiving == 0 {
                continue;
            }
            if attrs & IS_PIPE != 0 {
                return Err(UNSUPPORTED);
            }
            if attrs & IS_BASETYPE != 0 {
                self.scalar(ty)?;
            } else {
                self.indirect(stub, u16::from_le_bytes([ty, extra]) as usize)?;
            }
        }
        Ok(())
    }

    // All descriptors and writes have been checked. There is no fallible
    // operation or callback here that could expose a partially swapped message.
    unsafe fn apply(mut steps: &[Step], delta: usize) {
        while let Some((&step, next)) = steps.split_first() {
            match step {
                Step::Swap { start, end, width } => {
                    for at in (start + delta..end + delta).step_by(width) {
                        let mut bytes = [0u8; 8];
                        ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), width);
                        bytes[..width].reverse();
                        ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, width);
                    }
                    steps = next;
                }
                Step::Repeat { body, count, stride } => {
                    let (element, rest) = next.split_at(body);
                    for i in 0..count {
                        Self::apply(element, delta + i * stride);
                    }
                    steps = rest;
                }
            }
        }
    }
}

// MES passes an individual type, not a procedure stream, and stages the
// body independently of RPC_MESSAGE.Buffer. The private-header padding is
// outside the converted value. Return its exact end for the decoder.
pub(in super::super) unsafe fn convert_type(stub: usize, format: usize, start: usize, end: usize) -> Result<usize> {
    let len = end.checked_sub(start).ok_or(BAD)?;
    if len > LIMIT || (start < stub.checked_add(400).ok_or(BAD)? && stub < end) {
        return Err(BAD);
    }
    access(start, len, false)?;
    let desc = read::<usize>(stub, 168)?;
    let table = if desc == 0 { 0 } else { read::<usize>(desc, 64)? };
    // A WIDL descriptor can point backwards to a nested type. Retain the
    // start of pFormatTypes when format refers into that table, and honor
    // the exact allocation size for separately allocated descriptors.
    let direct = Format::new(format)?;
    let (types, offset) = match format.checked_sub(table) {
        Some(at) if table != 0 && at <= u16::MAX as usize && direct.length == usize::MAX => (Format::new(table)?, at),
        _ => (direct, 0),
    };
    let mut plan = Plan { cursor: start, limit: end, client: read::<u8>(stub, 56)? != 0, swaps: Vec::new() };
    plan.value(stub, &types, offset)?;
    Plan::apply(&plan.swaps, 0);
    Ok(plan.cursor)
}

pub(in super::super) unsafe fn convert(stub: usize, format: usize, count: Option<i32>) -> Result<()> {
    // NdrConvert2 takes a LONG, but number_of_params in the Oif header
    // is one byte. Reject negative and unrepresentable counts.
    let count = count.map(u8::try_from).transpose().map_err(|_| BAD)?;
    let msg = read::<usize>(stub, 0)?;
    match read::<u32>(msg, 8)? & 0xffff {
        0x10 => return Ok(()), // local little-endian, ASCII, IEEE
        0x00 => (),            // big-endian, ASCII, IEEE
        _ => return Err(UNSUPPORTED),
    }
    if count == Some(0) {
        return Ok(());
    }
    let format = Format::new(format)?;
    let mut plan = Plan::new(stub, msg)?;
    match count {
        Some(n) => plan.counted(stub, &format, n)?,
        None => plan.legacy(stub, &format)?,
    }
    Plan::apply(&plan.swaps, 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::{I_RpcAllocate, I_RpcFree, NdrConvert, NdrConvert2};
    use super::super::stub::set;
    use super::*;

    #[repr(C, align(8))]
    struct Input {
        wire: [u8; 48],
        stub: [u8; 401],
        message: [u8; 81],
    }

    impl Input {
        fn new() -> Self {
            Self { wire: std::array::from_fn(|i| i as u8), stub: [0; 401], message: [0; 81] }
        }

        unsafe fn bind(&mut self, client: bool, length: u32) -> (usize, usize, usize) {
            let stub = self.stub.as_mut_ptr().add(1) as usize;
            let msg = self.message.as_mut_ptr().add(1) as usize;
            let wire = self.wire.as_mut_ptr() as usize;
            set(msg, 8, 0xabcd_0000u32);
            set(msg, 16, wire);
            set(msg, 24, length);
            set(stub, 0, msg);
            set(stub, 8, [wire, wire, wire + length as usize]);
            set(stub, 56, u8::from(client));
            (stub, msg, wire)
        }
    }

    #[test]
    fn registration_preserves_format_pointer_and_signed_count() {
        let legacy: unsafe extern "win64" fn(*mut u8, *const u8) = NdrConvert;
        let counted: unsafe extern "win64" fn(*mut u8, *const u8, i32) = NdrConvert2;
        assert_eq!(crate::lookup("rpcrt4.dll", "NdrConvert"), Some(legacy as *const ()));
        assert_eq!(crate::lookup("rpcrt4.dll", "NdrConvert2"), Some(counted as *const ()));
    }

    #[test]
    fn legacy_server_preserves_padding_cursors_and_ieee_payload() {
        unsafe {
            let mut input = Input::new();
            let (stub, msg, wire) = input.bind(false, 24);
            set(stub, 8, wire + 1);
            set(msg, 32, NDR32.as_ptr() as usize);
            input.wire[16..24].copy_from_slice(&[0x7f, 0xf8, 0, 0, 0, 0, 0x12, 0x34]);
            let before = (input.stub, input.message);
            let format = [
                0x4e, 0x0f, // ignored primitive handle
                0x4e, 1, 0x4e, 7, 0x4e, 13, 0x4e, 8, 0x4e, 12, 0x53, 8, // return value is absent from a request
            ];
            NdrConvert(stub as *mut u8, format.as_ptr());
            assert_eq!(&input.wire[..16], &[0, 1, 3, 2, 5, 4, 6, 7, 11, 10, 9, 8, 12, 13, 14, 15]);
            assert_eq!(&input.wire[16..24], &[0x34, 0x12, 0, 0, 0, 0, 0xf8, 0x7f]);
            assert_eq!(input.wire[24], 24);
            assert_eq!((input.stub, input.message), before);
        }
    }

    #[test]
    fn legacy_reply_uses_type_offsets_for_ref_and_ranged_scalars() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(true, 12);
            let types = [
                0x11u8, 0x0c, 0x06, 0x5c, // FC_RP simple short
                0x11, 0x00, 2, 0, // FC_RP referring to the following range
                0xb7, 8, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f,
            ];
            let mut desc = [0u8; 73];
            let at = desc.as_mut_ptr().add(1) as usize;
            set(at, 64, types.as_ptr() as usize);
            set(stub, 168, at);
            let format = [
                0x4d, 1, 0xff, 0xff, // absent input, no type lookup
                0x51, 1, 0, 0, 0x50, 1, 4, 0, 0x53, 0x10,
            ];
            NdrConvert(stub as *mut u8, format.as_ptr());
            assert_eq!(&input.wire[..12], &[1, 0, 2, 3, 7, 6, 5, 4, 11, 10, 9, 8]);
            assert_eq!(input.wire[12], 12);
        }
    }

    #[test]
    fn oif_selects_input_output_and_return_without_using_native_stack_offsets() {
        unsafe {
            let format = [
                0xffu8, // start on an odd address
                0x48, 0, 0, 0, 0x0b, 0, // in hyper
                0x58, 1, 8, 0, 0x0d, 0, // in/out ref enum16
                0x50, 0x21, 16, 0, 0xb9, 0, // out ref uint3264
                0x70, 0, 24, 0, 0x0a, 0, // return float
            ];
            for (client, expected) in
                [(false, [7, 6, 5, 4, 3, 2, 1, 0, 9, 8, 10, 11]), (true, [1, 0, 2, 3, 7, 6, 5, 4, 11, 10, 9, 8])]
            {
                let mut input = Input::new();
                let (stub, _, _) = input.bind(client, 12);
                NdrConvert2(stub as *mut u8, format.as_ptr().add(1), 4);
                assert_eq!(&input.wire[..12], &expected);
            }
        }
    }

    #[test]
    fn local_representation_and_empty_descriptors_do_not_write() {
        unsafe {
            let mut input = Input::new();
            let (stub, msg, _) = input.bind(false, 4);
            let format = [0x4eu8, 8, 0x5b, 0x5c];
            let at = format.as_ptr() as usize;
            let before = input.wire;
            set(msg, 8, 0x1234_0010u32);
            assert_eq!(convert(stub, at, None), Ok(()));
            set(msg, 8, 0u32);
            assert_eq!(convert(stub, at + 2, None), Ok(()));
            assert_eq!(convert(stub, 0, Some(0)), Ok(()));
            assert_eq!(input.wire, before);
            assert_eq!(convert(stub, at, None), Ok(()));
            assert_eq!(&input.wire[..4], &[3, 2, 1, 0]);
        }
    }

    #[test]
    fn read_only_final_scalar_leaves_writable_prefix_intact() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY,
            PAGE_READWRITE,
        };
        unsafe {
            let mut input = Input::new();
            let (stub, msg, _) = input.bind(false, 8);
            let pages = VirtualAlloc(ptr::null_mut(), 0x8000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!pages.is_null());
            // A 16 KiB boundary is also page-aligned on x86_64.
            let boundary = pages.cast::<u8>().add(0x4000);
            let wire = boundary.sub(4);
            let bytes = [1u8, 2, 3, 4, 5, 6, 7, 8];
            wire.cast::<[u8; 8]>().write_unaligned(bytes);
            set(msg, 16, wire as usize);
            set(stub, 8, [wire as usize, wire as usize, wire as usize + 8]);
            let mut old = 0;
            let protected = VirtualProtect(boundary.cast(), 0x4000, PAGE_READONLY, &mut old);
            let format = [0x4eu8, 8, 0x4e, 8, 0x5b];
            let status = convert(stub, format.as_ptr() as usize, None);
            let after = wire.cast::<[u8; 8]>().read_unaligned();
            assert_ne!(VirtualFree(pages, 0, MEM_RELEASE), 0);
            assert_ne!(protected, 0);
            assert_eq!(status, Err(BAD));
            assert_eq!(after, bytes);
        }
    }

    #[test]
    fn preflight_rejects_bad_or_unsupported_inputs_before_first_swap() {
        unsafe {
            let mut input = Input::new();
            let (stub, msg, wire) = input.bind(false, 8);
            let before = input.wire;
            let format = [0x4eu8, 8, 0x4e, 8, 0x5b];
            let at = format.as_ptr() as usize;
            assert_eq!(convert(0, at, None), Err(BAD));
            assert_eq!(convert(stub, 0, None), Err(BAD));
            assert_eq!(convert(stub, usize::MAX, None), Err(BAD));
            for n in [-1, 256, i32::MAX] {
                assert_eq!(convert(stub, at, Some(n)), Err(BAD));
            }
            for label in [0x01u32, 0x20, 0x100, 0x300] {
                set(msg, 8, label);
                assert_eq!(convert(stub, at, None), Err(UNSUPPORTED));
            }
            set(msg, 8, 0u32);
            let wrong_syntax = [0xffu8; 20];
            set(msg, 32, wrong_syntax.as_ptr() as usize);
            assert_eq!(convert(stub, at, None), Err(UNSUPPORTED));
            set(msg, 32, 0usize);
            set(stub, 24, wire + 7);
            assert_eq!(convert(stub, at, None), Err(BAD));
            set(stub, 24, wire + 8);
            set(msg, 24, 7u32);
            assert_eq!(convert(stub, at, None), Err(BAD));
            set(msg, 24, 8u32);
            let bad = [0x4eu8, 8, 0xff];
            assert_eq!(convert(stub, bad.as_ptr() as usize, None), Err(BAD));
            let aggregate = [0x4eu8, 8, 0x4e, 0x15, 0x5b];
            assert_eq!(convert(stub, aggregate.as_ptr() as usize, None), Err(UNSUPPORTED));
            let pipe = [0x48u8, 0, 0, 0, 8, 0, 0x0c, 0, 8, 0, 0, 0];
            assert_eq!(convert(stub, pipe.as_ptr() as usize, Some(2)), Err(UNSUPPORTED));
            let short = I_RpcAllocate(6).cast::<u8>();
            assert!(!short.is_null());
            ptr::copy_nonoverlapping(pipe.as_ptr(), short, 6);
            assert_eq!(convert(stub, short as usize, Some(2)), Err(BAD));
            I_RpcFree(short.cast());
            set(msg, 16, usize::MAX - 3);
            assert_eq!(convert(stub, at, None), Err(BAD));
            assert_eq!(input.wire, before);
        }
    }

    unsafe fn bind_types(stub: usize, desc: &mut [u8; 73], types: &[u8]) {
        let address = desc.as_mut_ptr().add(1) as usize;
        set(address, 64, types.as_ptr() as usize);
        set(stub, 168, address);
    }

    #[test]
    fn overclaimed_heap_buffer_rejects_even_an_in_bounds_first_parameter() {
        unsafe {
            let mut input = Input::new();
            let (stub, msg, _) = input.bind(false, 8);
            let short = I_RpcAllocate(7).cast::<[u8; 7]>();
            assert!(!short.is_null());
            let bytes = [1, 2, 3, 4, 5, 6, 7];
            short.write_unaligned(bytes);
            let wire = short as usize;
            set(msg, 16, wire);
            set(stub, 8, [wire, wire, wire + 8]);
            let format = [0x4eu8, 8, FC_END];
            let at = format.as_ptr() as usize;
            assert_eq!(convert(stub, at, None), Err(BAD));
            assert_eq!(convert_type(stub, at + 1, wire, wire + 8), Err(BAD));
            assert_eq!(short.read_unaligned(), bytes);
            set(msg, 24, 7u32);
            assert_eq!(convert(stub, at, None), Ok(()));
            assert_eq!(short.read_unaligned(), [4, 3, 2, 1, 5, 6, 7]);
            I_RpcFree(short.cast());
        }
    }

    #[test]
    fn truncated_heap_metadata_fails_before_the_first_swap() {
        unsafe {
            let mut input = Input::new();
            let (stub, msg, _) = input.bind(false, 8);
            let before = input.wire;
            let types = [8u8];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            set(msg, 32, NDR32.as_ptr() as usize);
            let format = [0x4eu8, 8, 0x4d, 1, 0, 0, 0x5b];
            let at = format.as_ptr() as usize;
            // Each prefix ends one byte before a field that conversion needs.
            for (base, slot, bytes) in [
                (stub, 0, 11),   // RPC_MESSAGE.DataRepresentation
                (stub, 0, 39),   // RPC_MESSAGE.TransferSyntax
                (msg, 32, 19),   // RPC_SYNTAX_IDENTIFIER
                (stub, 168, 71), // MIDL_STUB_DESC.pFormatTypes after the first scalar
            ] {
                let source = read::<usize>(base, slot).unwrap();
                let short = I_RpcAllocate(bytes).cast::<u8>();
                assert!(!short.is_null());
                ptr::copy_nonoverlapping(source as *const u8, short, bytes as usize);
                set(base, slot, short as usize);
                let status = convert(stub, at, None);
                set(base, slot, source);
                I_RpcFree(short.cast());
                assert_eq!(status, Err(BAD), "prefix length {bytes}");
                assert_eq!(input.wire, before);
            }
            assert_eq!(convert(stub, at, None), Ok(()));
            assert_eq!(&input.wire[..8], &[3, 2, 1, 0, 7, 6, 5, 4]);
        }
    }

    #[test]
    fn nested_record_preserves_explicit_padding_and_follows_relative_type_offsets() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(true, 44);
            set(stub, 8, wire + 1);
            let types = [
                0x1d, 1, 6, 0, 6, 0x5b, // short[3]
                0x15, 3, 8, 0, 8, 6, 0x3e, 0x5b, // long, short, two padding bytes
                0x15, 7, 32, 0, 1, 0x3f, // byte, three padding bytes
                0x4c, 0, 0xf0, 0xff, // nested record at offset 6
                0x4c, 0, 0xe6, 0xff, // array at offset 0
                0x39, 12, 0x5c, 0x5b, // align to 8, double
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x51, 1, 14, 0, 0x53, 8];
            let mut expected = input.wire;
            for range in [12..16, 16..18, 20..22, 22..24, 24..26, 32..40, 40..44] {
                expected[range].reverse();
            }
            let original = (input.stub, input.message, desc);
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
            assert_eq!((input.stub, input.message, desc), original);
        }
    }

    #[test]
    fn oif_simple_reference_guid_and_rect_follow_their_parameter_directions() {
        unsafe {
            let types = [
                0x1d, 0, 8, 0, 1, 0x5b, // byte[8]
                0x15, 3, 16, 0, 8, 6, 6, 0x4c, 0, 0xf1, 0xff, 0x5b, // GUID
                0x15, 3, 16, 0, 8, 8, 8, 8, 0x5c, 0x5b, // RECT
            ];
            let format = [
                0x0a, 1, 0, 0, 6, 0, // [in] GUID *
                0x1a, 1, 8, 0, 18, 0, // [in,out] RECT *
                0x12, 0x41, 16, 0, 6, 0, // [out] GUID *, server allocation
                0x70, 0, 24, 0, 8, 0, // HRESULT
            ];
            for client in [false, true] {
                let mut input = Input::new();
                let (stub, _, _) = input.bind(client, if client { 36 } else { 32 });
                let mut desc = [0u8; 73];
                bind_types(stub, &mut desc, &types);
                let mut expected = input.wire;
                let (guid, rect) = if client { (16, 0) } else { (0, 16) };
                expected[guid..guid + 4].reverse();
                expected[guid + 4..guid + 6].reverse();
                expected[guid + 6..guid + 8].reverse();
                for field in expected[rect..rect + 16].chunks_exact_mut(4) {
                    field.reverse();
                }
                if client {
                    expected[32..36].reverse();
                }
                NdrConvert2(stub as _, format.as_ptr(), 4);
                assert_eq!(input.wire, expected);
            }
        }
    }

    #[test]
    fn robust_conformant_varying_array_uses_transmitted_count_and_keeps_stub_state() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(false, 44);
            set(stub, 8, wire + 1);
            set(stub, 96, 2u8);
            set(stub, 192, 1u16 << 5);
            let types = [
                0x1c, 7, 8, 0, // hyper array
                0x29, 0, 0, 0, 1, 0, // size_is, Early
                0x29, 0, 8, 0, 0, 0, // length_is
                11, 0x5b,
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x0b, 1, 0, 0, 0, 0, 0x48, 0, 8, 0, 8, 0];
            let at = format.as_ptr() as usize;
            input.wire[4..16].copy_from_slice(&[0, 0, 0, 5, 0, 0, 0, 1, 0, 0, 0, 3]);
            let original = (input.stub, input.message, input.wire);
            for actual in [5u32, u32::MAX] {
                input.wire[12..16].copy_from_slice(&actual.to_be_bytes());
                let before = input.wire;
                assert_eq!(convert(stub, at, Some(2)), Err(INVALID_BOUND));
                assert_eq!(input.wire, before);
            }
            input.wire = original.2;
            set(stub, 24, wire + 39);
            assert_eq!(convert(stub, at, Some(2)), Err(BAD));
            assert_eq!(input.wire, original.2);
            set(stub, 24, wire + 44);
            let mut expected = input.wire;
            for range in [4..8, 8..12, 12..16, 16..24, 24..32, 32..40, 40..44] {
                expected[range].reverse();
            }
            NdrConvert2(stub as _, format.as_ptr(), 2);
            assert_eq!(input.wire, expected);
            assert_eq!((input.stub, input.message), (original.0, original.1));
        }
    }

    #[test]
    fn strings_swap_headers_and_wide_units_and_require_terminators() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 47);
            let types = [
                0x11, 8, 0x25, 0x5c, // [ref] wide string
                0x26, 0x5c, 6, 0, // fixed-capacity narrow string
                0x22, 0x44, 0x40, 0, 5, 0, // [size_is(5)] narrow string
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x4d, 1, 0, 0, 0x4d, 1, 4, 0, 0x4d, 1, 8, 0, 0x5b];
            input.wire[..18].copy_from_slice(&[0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 3, 0x03, 0xa9, 0x67, 0x71, 0, 0]);
            input.wire[20..31].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 3, b'a', b'b', 0]);
            input.wire[32..47].copy_from_slice(&[0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 3, b'c', b'd', 0]);
            let mut expected = input.wire;
            for n in [16, 17, 30, 46] {
                input.wire[n] = 1;
                let before = input.wire;
                assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(INVALID_BOUND));
                assert_eq!(input.wire, before);
                input.wire[n] = 0;
            }
            for range in [0..4, 8..12, 12..14, 14..16, 24..28, 32..36, 40..44] {
                expected[range].reverse();
            }
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn conformant_records_check_local_correlations_before_swapping_any_fields() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(true, 40);
            let types = [
                0x17, 3, 4, 0, 4, 0, 9, 0x5b, // conformant record
                0x1b, 1, 2, 0, 9, 0, 0xfc, 0xff, 7, 0x5b, 0x19, 3, 8, 0, 6, 0, 9, 9, 0x5c,
                0x5b, // conformant varying record
                0x1c, 1, 2, 0, 9, 0, 0xf8, 0xff, 9, 0, 0xfc, 0xff, 7, 0x5b,
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x13, 1, 0, 0, 0, 0, 0x13, 1, 8, 0, 18, 0];
            for (offset, value) in [(0, 3u32), (4, 3), (16, 5), (20, 5), (24, 2), (28, 0), (32, 2)] {
                input.wire[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
            }
            let mut expected = input.wire;
            for n in [7, 23, 27] {
                input.wire[n] += 1;
                let before = input.wire;
                assert_eq!(convert(stub, format.as_ptr() as usize, Some(2)), Err(INVALID_BOUND));
                assert_eq!(input.wire, before);
                input.wire[n] -= 1;
            }
            for range in [0..4, 4..8, 8..10, 10..12, 12..14, 16..20, 20..24, 24..28, 32..36, 36..38, 38..40] {
                expected[range].reverse();
            }
            NdrConvert2(stub as _, format.as_ptr(), 2);
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn invalid_record_layouts_and_short_type_tables_do_not_modify_scalar_prefix() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 48);
            let format = [0x4eu8, 8, 0x4d, 1, 0, 0, 0x5b];
            let before = input.wire;
            for (types, error) in [
                (&[0x15u8, 3, 4, 0, 8][..], BAD),                           // no FC_END
                (&[0x15, 3, 4, 0, 8, 8, 0x5b], BAD),                        // exceeds record
                (&[0x15, 3, 4, 0, 0x4c, 0, 0xfa, 0xff, 0x5b], UNSUPPORTED), // recursion
                (&[0x19, 3, 4, 0, 0xf0, 0xff, 8, 0x5b], BAD),               // before table
                (&[0x1d, 3, 8, 0, 0x4b, 0x5c], UNSUPPORTED),                // pointer layout
                (&[0x1c, 3, 4, 0, 0x40, 0, 1, 0, 0x40, 0, 1, 0, 8], BAD),
                (&[0x11, 8, 0x25, 0x44], UNSUPPORTED),    // sized inline string
                (&[0x11, 0x14, 0xfe, 0xff], UNSUPPORTED), // cyclic pointer
                (&[0x2f, 0x5a, 1, 2, 3], BAD),            // truncated constant IID
                (&[0x30, 0x40], BAD),                     // short context handle descriptor
                (&[0x2d, 3, 0, 0, 4, 0, 4, 0, 2], BAD),   // missing relative offset
                (&[0x2c, 8, 0x29, 0, 0, 0], UNSUPPORTED), // [byte_count] on a request
                (&[0x1d, 3, 8, 0, 0x4c, 0, 0xfa, 0xff, 0x5c, 0x5b], UNSUPPORTED), // array cycle
                (&[0x1d, 3, 8, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b], BAD), // missing element
                (&[0x2a, 0x88, 8, 0, 1, 0, 1, 0, 0, 0, 8, 0x80], BAD), // missing default slot
                (&[0x2b, 9, 0x29, 0, 0, 0, 0xf0, 0xff], BAD), // table before type buffer
                (&[0x2a, 0x88, 2, 0, 0, 0, 11, 0x80], BAD), // arm exceeds storage
                (&[0x12, 0, 0xff, 0x7f], BAD),            // missing referent type
                (&[0x1a, 3, 4, 0, 0, 0, 0, 0, 8], BAD),   // no packed FC_END
                (&[0x1a, 3, 4, 0, 0, 0, 1, 0, 8, 0x5b], UNSUPPORTED), // table overlaps header
                (&[0x1a, 3, 8, 0, 0, 0, 4, 0, 0x36, 0x5b, 0x12, 8, 1], BAD), // short pointer
                (&[0x1a, 3, 8, 0, 0, 0, 4, 0, 0x36, 0x5b, 0x12, 0, 2, 0], BAD), // missing body
                (&[0x21, 3, 2, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x4c, 0, 0xff, 0x7f, 0x5b], BAD),
            ] {
                let short = I_RpcAllocate(types.len() as u32).cast::<u8>();
                assert!(!short.is_null());
                ptr::copy_nonoverlapping(types.as_ptr(), short, types.len());
                let mut desc = [0u8; 73];
                bind_types(stub, &mut desc, std::slice::from_raw_parts(short, types.len()));
                let actual = convert(stub, format.as_ptr() as usize, None);
                I_RpcFree(short.cast());
                assert_eq!(actual, Err(error), "types = {types:?}");
                assert_eq!(input.wire, before);
            }
        }
    }

    #[test]
    fn nullable_pointer_ids_control_presence_and_never_become_addresses() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(true, 40);
            set(stub, 8, wire + 1);
            let types = [
                0x12, 8, 11, 0x5c, // unique hyper
                0x13, 8, 8, 0x5c, // object long
                0x12, 0, 2, 0, // unique pointer to a simple record
                0x15, 3, 8, 0, 8, 6, 0x3e, 0x5b, 0x11, 0x14, 2, 0, // [out] reference to a unique short
                0x12, 8, 6, 0x5c,
            ];
            let format = [0x51, 1, 0, 0, 0x51, 1, 4, 0, 0x51, 1, 8, 0, 0x51, 1, 20, 0, 0x5b];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            // A null object pointer contributes an identifier and no payload.
            input.wire[16..20].fill(0);
            let mut expected = input.wire;
            for range in [4..8, 8..16, 20..24, 24..28, 28..30, 32..36, 36..38] {
                expected[range].reverse();
            }
            let before = input.wire;
            set(stub, 24, wire + 37);
            assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(BAD));
            assert_eq!(input.wire, before);
            set(stub, 24, wire + 40);
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn packed_record_and_enum_array_use_wire_widths_and_skip_memory_padding() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 44);
            let types = [
                0x1a, 7, 40, 0, 0, 0, 0, 0, // FC_BOGUS_STRUCT, no tail/pointers
                8, 0x39, 11, 13, 0x40, 0xb8, 0xb9, 0x5b, // 22 wire bytes
                0x21, 1, 0, 0, 0x40, 0, 3, 0, 0x40, 0, 2, 0, 13, 0x5b, // enum16[3]
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x8b, 0, 0, 0, 0, 0, 0x0b, 0, 8, 0, 16, 0, 0x48, 0, 16, 0, 8, 0];
            input.wire[24..36].copy_from_slice(&[0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 2]);
            let mut expected = input.wire;
            for range in [0..4, 4..12, 12..14, 14..18, 18..22, 24..28, 28..32, 32..36, 36..38, 38..40, 40..44] {
                expected[range].reverse();
            }
            NdrConvert2(stub as _, format.as_ptr(), 3);
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn deferred_records_swap_inline_ids_then_only_the_referents_present() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 40);
            let types = [
                0x1a, 3, 24, 0, 0, 0, 8, 0, 8, 0x39, 0x36, 0x36, 0x5c, 0x5b,
                0x12, 0, 6, 0, 0x13, 8, 0x25, 0x5c, // fixed record, then wide string
                0x15, 3, 8, 0, 8, 6, 6, 0x5b,
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x4du8, 1, 0, 0, 0x4e, 6, 0x5b];
            input.wire[4..12].copy_from_slice(&[0, 2, 0, 0, 0, 2, 0, 4]);
            input.wire[20..32].copy_from_slice(&[0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 3]);
            input.wire[32..38].copy_from_slice(&[0x12, 0x34, 0xde, 0xad, 0, 0]);
            let before = (input.stub, input.message);
            let wire = input.wire;
            let mut expected = wire;
            for range in [0..4, 4..8, 8..12, 12..16, 16..18, 18..20, 20..24, 24..28, 28..32, 32..34, 34..36, 38..40] {
                expected[range].reverse();
            }
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
            assert_eq!((input.stub, input.message), before);

            // Removing the first ID also removes its entire payload. The
            // following parameter now starts at byte 30 instead of 38.
            input.wire = wire;
            input.wire[4..8].fill(0);
            input.wire.copy_within(20..40, 12);
            expected[4..8].fill(0);
            expected.copy_within(20..40, 12);
            expected[32..40].copy_from_slice(&wire[32..40]);
            let counted = [0x0bu8, 0, 0, 0, 0, 0, 0x48, 0, 8, 0, 6, 0];
            NdrConvert2(stub as _, counted.as_ptr(), 2);
            assert_eq!(input.wire, expected);
            assert_eq!((input.stub, input.message), before);
        }
    }

    #[test]
    fn bad_deferred_metadata_length_or_terminator_preserves_the_complete_record() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(false, 32);
            let types = [
                0x1a, 3, 24, 0, 0, 0, 8, 0, 8, 0x39, 0x36, 0x36, 0x5c, 0x5b,
                0x12, 8, 8, 0x5c, 0x12, 8, 0x25, 0x5c,
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x4du8, 1, 0, 0, 0x5b];
            input.wire[16..28].copy_from_slice(&[0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 2]);
            input.wire[28..32].copy_from_slice(&[0x12, 0x34, 0, 0]);
            let valid = input.wire;
            for (index, invalid) in [(19, 3), (23, 1), (27, 0), (31, 1)] {
                input.wire = valid;
                input.wire[index] = invalid;
                let before = input.wire;
                assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(INVALID_BOUND));
                assert_eq!(input.wire, before);
            }
            input.wire = valid;
            for len in 1..32 {
                set(stub, 24, wire + len);
                assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(BAD));
                assert_eq!(input.wire, valid);
            }
            set(stub, 24, wire + 32);
            let mut malformed = types;
            malformed[18] = 0x14; // no full-pointer table in a conversion pass
            bind_types(stub, &mut desc, &malformed);
            assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(UNSUPPORTED));
            assert_eq!(input.wire, valid);
            bind_types(stub, &mut desc, &types);
            set(stub, 88, wire + 12);
            assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(UNSUPPORTED));
            assert_eq!(input.wire, valid);
        }
    }

    #[test]
    fn repeated_flat_records_swap_fields_and_leave_each_tail_pad_intact() {
        unsafe {
            let mut input = Input::new();
            let (stub, msg, _) = input.bind(false, 48);
            let types = [
                0x21, 3, 6, 0, // six records, neither conformant nor varying
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x4c, 0, 4, 0, 0x5b, 0x5c, 0x15, 3, 8, 0, 8, 6, 0x3e,
                0x5b,
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x4du8, 1, 0, 0, 0x5b];
            let mut expected = input.wire;
            for record in expected.chunks_exact_mut(8) {
                record[..4].reverse();
                record[4..6].reverse();
            }
            let mut plan = Plan::new(stub, msg).unwrap();
            plan.legacy(stub, &Format::new(format.as_ptr() as usize).unwrap()).unwrap();
            assert_eq!(plan.swaps.len(), 3); // one repeat, two fields
            Plan::apply(&plan.swaps, 0);
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn both_union_forms_use_the_wire_discriminator_and_only_touch_the_selected_arm() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(true, 44);
            set(stub, 8, wire + 1);
            let types = [
                0x2a, 0x88, 8, 0, 2, 0, // encapsulated long, increment 8
                7, 0, 0, 0, 6, 0x80, 9, 0, 0, 0, 11, 0x80, 0xff, 0xff, 0x2b, 7, 0x27, 0, 0, 0, 2,
                0, // external ushort
                8, 0, 2, 0, 3, 0, 0, 0, 10, 0, // case 3, flat structure
                5, 0, 0, 0, 0xb8, 0x80, 0, 0, // case 5, int3264, default empty
                0x15, 1, 4, 0, 6, 6, 0x5b,
            ];
            let format = [0x51, 1, 0, 0, 0x51, 1, 20, 0, 0x51, 1, 20, 0, 0x51, 1, 20, 0, 0x53, 8];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            input.wire[8..12].copy_from_slice(&9u32.to_be_bytes());
            for (at, tag) in [(24, 3u16), (30, 5), (36, 8)] {
                input.wire[at..at + 2].copy_from_slice(&tag.to_be_bytes());
            }
            let mut expected = input.wire;
            for range in [8..12, 16..24, 24..26, 26..28, 28..30, 30..32, 32..36, 36..38, 40..44] {
                expected[range].reverse();
            }
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn robust_union_with_backward_table_offset_preserves_input_on_missing_default() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 18);
            set(stub, 96, 2u8);
            let mut types = [
                0x1d, 3, 8, 0, 8, 0x5b, // long[2]
                8, 0, 1, 0, 1, 0, 0, 0, 0xf2, 0xff, 0xff, 0xff, // table, no default
                0x2b, 9, 0x29, 0, 0, 0, 1, 0, 0xec, 0xff, // /robust switch_is
            ];
            let mut desc = [0u8; 73];
            let format = [0x8b, 0, 0, 0, 18, 0, 0x8b, 0, 8, 0, 18, 0];
            input.wire[..4].copy_from_slice(&1u32.to_be_bytes());
            input.wire[12..16].copy_from_slice(&2u32.to_be_bytes());
            let before = input.wire;
            bind_types(stub, &mut desc, &types);
            assert_eq!(convert(stub, format.as_ptr() as usize, Some(2)), Err(1733));
            assert_eq!(input.wire, before);
            types[16..18].copy_from_slice(&[6, 0x80]); // short default arm
            bind_types(stub, &mut desc, &types);
            NdrConvert2(stub as _, format.as_ptr(), 2);
            let mut expected = before;
            for range in [0..4, 4..8, 8..12, 12..16, 16..18] {
                expected[range].reverse();
            }
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn conformant_varying_rows_repeat_nested_arrays_without_converting_record_padding() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 44);
            let types = [
                0x15, 3, 8, 0, 8, 6, 0x3e, 0x5b, // record { long, short, pad[2] }
                0x1e, 3, 16, 0, 0, 0, 0x4c, 0, 0xf0, 0xff, 0x5c, 0x5b, // two records per row
                0x1c, 3, 16, 0, 0x40, 0, 4, 0, 0x40, 0, 2, 0, // two rows out of four
                0x4c, 0, 0xe6, 0xff, 0x5b,
            ];
            let format = [0x0b, 0, 0, 0, 20, 0];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            input.wire[..12].copy_from_slice(&[0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2]);
            let mut expected = input.wire;
            expected[..12].copy_from_slice(&[4, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
            for row in expected[12..44].chunks_exact_mut(16) {
                for record in row.chunks_exact_mut(8) {
                    record[..4].reverse();
                    record[4..6].reverse();
                }
            }
            NdrConvert2(stub as _, format.as_ptr(), 1);
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn nesting_limits_match_the_flat_array_reader() {
        unsafe {
            for levels in [16, 17] {
                let mut input = Input::new();
                let (stub, _, _) = input.bind(false, 2);
                let mut types = [0x1d, 1, 2, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b].repeat(levels);
                types.extend([0x1d, 1, 2, 0, 6, 0x5b]);
                let mut desc = [0u8; 73];
                bind_types(stub, &mut desc, &types);
                let format = [0x4du8, 1, 0, 0, 0x5b];
                let before = input.wire;
                let converted = convert(stub, format.as_ptr() as usize, None);
                if levels == 16 {
                    assert_eq!(converted, Ok(()));
                    assert_eq!(&input.wire[..2], &[1, 0]);
                } else {
                    assert_eq!(converted, Err(UNSUPPORTED));
                    assert_eq!(input.wire, before);
                }
            }
        }
    }

    #[test]
    fn single_type_uses_private_bounds_backward_refs_and_unpadded_end() {
        unsafe {
            let mut input = Input::new();
            // The temporary body is independent of the message's cursor.
            let (stub, _, wire) = input.bind(false, 0);
            let types = [0x15, 1, 6, 0, 6, 6, 6, 0x5b, 0x12, 0, 0xf6, 0xff];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = types.as_ptr().add(8) as usize;
            let metadata = (input.stub, input.message, desc);
            let before = input.wire;
            for end in [wire - 1, wire + 3, wire + 9, wire + LIMIT + 1] {
                assert_eq!(convert_type(stub, format, wire, end), Err(BAD));
                assert_eq!(input.wire, before);
            }
            assert_eq!(convert_type(stub, format, wire, wire + 16), Ok(wire + 10));
            assert_eq!(&input.wire[..10], &[3, 2, 1, 0, 5, 4, 7, 6, 9, 8]);
            assert_eq!(&input.wire[10..], &before[10..]);
            assert_eq!((input.stub, input.message, desc), metadata);
        }
    }

    #[test]
    fn single_type_accepts_standalone_formats_and_rejects_short_table_referents() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(false, 0);
            let wide = [0x25u8, 0x5c];
            input.wire[..16].copy_from_slice(&[0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0x03, 0xa9, 0, 0]);
            assert_eq!(convert_type(stub, wide.as_ptr() as usize, wire, wire + 16), Ok(wire + 16));
            assert_eq!(&input.wire[..16], &[2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0xa9, 0x03, 0, 0]);
            let before = input.wire;
            let mut desc = [0u8; 73];
            let short = I_RpcAllocate(6).cast::<u8>();
            assert!(!short.is_null());
            short.cast::<[u8; 6]>().write_unaligned([0, 0, 0x11, 0, 2, 0]);
            bind_types(stub, &mut desc, std::slice::from_raw_parts(short, 6));
            let status = convert_type(stub, short.add(2) as usize, wire, wire + 16);
            I_RpcFree(short.cast());
            assert_eq!(status, Err(BAD));
            assert_eq!(input.wire, before);
        }
    }

    #[test]
    fn byte_count_and_transmit_as_use_wire_types_without_invoking_guest_callbacks() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(true, 24);
            let mut types = [
                0x2c, 0xb8, 0x29, 0, 0, 0, // output int3264, no inline byte count
                0x2c, 0x5c, 0x29, 0, 8, 0, 0x15, 1, 4, 0, 6, 6, 0x5b, // two shorts
                9,    // transmitted ULONG
                0x2d, 3, 5, 0, 8, 0, 4, 0, 0xf7, 0xff, // transmit_as ULONG
                0x2e, 1, 6, 0, 20, 0, 4, 0, 0xe6, 0xff, // represent_as two shorts
            ];
            let mut desc = [0u8; 73];
            desc[57..65].copy_from_slice(&usize::MAX.to_le_bytes()); // unusable aXmitQuintuple
            let format = [0x51, 1, 0, 0, 0x51, 1, 6, 0, 0x51, 1, 20, 0, 0x51, 1, 30, 0, 0x53, 12];
            let mut expected = input.wire;
            for range in [0..4, 4..6, 6..8, 8..12, 12..14, 14..16, 16..24] {
                expected[range].reverse();
            }
            types[36] = 3; // wrong transmitted size
            bind_types(stub, &mut desc, &types);
            let before = input.wire;
            assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(BAD));
            assert_eq!(input.wire, before);
            types[36] = 4;
            bind_types(stub, &mut desc, &types);
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn interface_streams_and_context_tokens_keep_opaque_bytes() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, wire) = input.bind(true, 44);
            set(stub, 8, wire + 1);
            set(stub, 96, 2u8);
            let types = [
                0x2f, 0x5a, 0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46, // IUnknown
                0x2f, 0x5c, 0x2b, 0, 8, 0, 5, 0, // iid_is, early
                0x30, 0x40, 0, 0, // context handle
            ];
            let mut desc = [0u8; 73];
            bind_types(stub, &mut desc, &types);
            let format = [0x51, 1, 0, 0, 0x51, 1, 18, 0, 0x51, 1, 26, 0, 0x53, 8];
            input.wire[1..5].copy_from_slice(&7u32.to_be_bytes());
            input.wire[12..16].copy_from_slice(&3u32.to_be_bytes());
            let before = input.wire;
            for limit in [18, 39, 43] {
                set(stub, 24, wire + limit);
                assert_eq!(convert(stub, format.as_ptr() as usize, None), Err(BAD));
                assert_eq!(input.wire, before);
            }
            set(stub, 24, wire + 44);
            let mut expected = input.wire;
            for range in [1..5, 12..16, 40..44] {
                expected[range].reverse();
            }
            NdrConvert(stub as _, format.as_ptr());
            assert_eq!(input.wire, expected);
        }
    }

    #[test]
    fn interface_description_accepts_only_direct_win64_iid_slots() {
        unsafe {
            let mut input = Input::new();
            let (stub, _, _) = input.bind(false, 0);
            let mut bytes = [0x2fu8, 0x5c, 0x2b, 0, 16, 0, 4, 0];
            for (index, value, increment, expected) in [
                (4, 16, 0, Ok(Some(16))),
                (6, 4, 2, Ok(Some(16))),
                (6, 5, 2, Ok(Some(16))),
                (6, 1, 2, Err(UNSUPPORTED)),
                (4, 1, 0, Err(BAD)),
                (5, 0xff, 0, Err(BAD)),
                (2, 0x29, 0, Err(UNSUPPORTED)),
                (3, 0x54, 0, Err(UNSUPPORTED)),
                (0, 0x2f, 1, Err(UNSUPPORTED)),
            ] {
                set(stub, 96, increment as u8);
                let original = bytes[index];
                bytes[index] = value;
                let types = Format::new(bytes.as_ptr() as usize).unwrap();
                assert_eq!(types.interface_description(0, stub), expected);
                bytes[index] = original;
            }
        }
    }
}
