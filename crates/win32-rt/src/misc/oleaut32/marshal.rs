//! NDR32 Automation user marshal callbacks, including the Win64 memory layout.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/usrmarshal.c (Copyright 2002
//! Ove Kaaven, 2003 Mike Hearn), tests/usrmarshal.c (Copyright 2004 Robert
//! Shearman), safearray.c (Copyright 1999 Sylvain St-Germain, 2002-2003
//! Marcus Meissner, 2003 Jon Griffiths), oleaut32.spec and include/oaidl.idl.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Interface payloads require checked process-local COM records. Record
//! types and custom dispatch interfaces are unsupported. No wire referent ID
//! is dereferenced as a local address.

use super::*;
use crate::com::{com_call_release, Guid, IID_IDispatch, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::{validate_release, Incoming, Outgoing, WDTP_BYTES};
use crate::misc::combase::malloc;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use std::collections::HashMap;
use std::ptr::{self, null_mut};

pub(in crate::misc) const BAD_STUB: u32 = 1783;
pub(in crate::misc) const INVALID_BOUND: u32 = 1734;
pub(in crate::misc) const CANNOT_SUPPORT: u32 = 1764;
pub(in crate::misc) const OUT_OF_MEMORY: u32 = 14;
const BAD_CALLEE: u32 = 0x8002_0010;

// Keep wire and scratch allocations within the local NDR32 implementation's
// 16 MiB limit. A variant can recursively contain other variants or arrays.
pub(in crate::misc) const LIMIT: usize = 16 << 20;
const MAX_DEPTH: usize = 32;
const USER_TAG: u32 = u32::from_le_bytes(*b"User");
const STORAGE_FLAGS: u16 = FADF_STATIC | FADF_EMBEDDED | FADF_AUTO;
pub(in crate::misc) type WireResult<T> = Result<T, u32>;

pub(in crate::misc) fn check(p: *const u8, len: usize, write: bool) -> WireResult<()> {
    if len > LIMIT {
        return Err(INVALID_BOUND);
    }
    if p.is_null() || inaccessible(p as usize, len, write).is_some() {
        return Err(BAD_STUB);
    }
    // VM access alone includes allocator slack. Honor the exact requested
    // extent whenever this is the start of a runtime heap allocation.
    if unsafe { malloc::extent(p.cast_mut().cast()) }.is_some_and(|size| size < len) {
        return Err(INVALID_BOUND);
    }
    Ok(())
}

unsafe fn slot_value(slot: *const *mut u8) -> WireResult<*mut u8> {
    check(slot.cast(), 8, false)?;
    Ok(slot.read_unaligned())
}

fn depth_ok(depth: usize) -> WireResult<()> {
    if depth > MAX_DEPTH {
        return Err(INVALID_BOUND);
    }
    Ok(())
}

// Generated stubs pass USER_MARSHAL_CB.Flags. Direct callers may supply
// just an ULONG. NdrGetUserMarshalInfo validates the callback signature and
// returns the remaining RPC_MESSAGE window for marshal/unmarshal callbacks.
pub(in crate::misc) unsafe fn buffer_limit(
    flags: *const u32,
    buffer: *mut u8,
    write: bool,
) -> WireResult<usize> {
    check(buffer, 1, write)?;
    let mut limit = malloc::extent(buffer.cast()).unwrap_or(LIMIT).min(LIMIT);
    if !flags.is_null() {
        check(flags.cast(), 4, false)?;
        if check(flags.cast(), 32, false).is_ok() {
            let mut info = [0u64; 11];
            match crate::misc::rpcrt4::NdrGetUserMarshalInfo(flags, 1, info.as_mut_ptr().cast()) {
                0 if info[1] != 0 => {
                    let offset = (buffer as usize)
                        .checked_sub(info[1] as usize)
                        .ok_or(BAD_STUB)?;
                    limit = limit.min((info[2] as usize).checked_sub(offset).ok_or(BAD_STUB)?);
                }
                0 | 87 => {} // No active message or a standalone flags word.
                status => return Err(status as u32),
            }
        }
    }
    Ok(limit)
}

struct Cursor {
    origin: usize,
    pos: usize,
    limit: usize,
}

impl Cursor {
    fn new(start: usize, limit: usize) -> Self {
        Self {
            origin: start & 7,
            pos: 0,
            limit,
        }
    }

    fn take(&mut self, align: usize, len: usize) -> WireResult<usize> {
        let at = (self.origin + self.pos).next_multiple_of(align) - self.origin;
        self.pos = at
            .checked_add(len)
            .filter(|&end| end <= self.limit)
            .ok_or(INVALID_BOUND)?;
        Ok(at)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Value {
    Scalar(usize),
    Bstr,
    Array,
    Nested,
    Interface(Guid),
}

impl Value {
    fn for_vt(vt: u16, in_array: bool) -> WireResult<Self> {
        if variant_validate_type(vt) != 0 {
            return Err(BAD_STUB);
        }
        // SafeArrayDestroy uses VariantClear on its cells, which cannot own
        // or reclaim separately allocated VT_BYREF referents.
        if in_array && vt & VT_BYREF != 0 {
            log::warn!("LPSAFEARRAY_User* cannot own a VT_BYREF variant cell, vt={vt:#x}");
            return Err(CANNOT_SUPPORT);
        }
        if matches!(vt & VT_TYPEMASK, VT_RECORD | VT_CLSID) {
            log::warn!("VARIANT_User* cannot serialize object metadata for vt={vt:#x}");
            return Err(CANNOT_SUPPORT);
        }
        if vt & VT_ARRAY != 0 {
            return Ok(Self::Array);
        }
        match vt & !VT_BYREF {
            VT_EMPTY | VT_NULL => Ok(Self::Scalar(0)),
            VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_INT | VT_UINT
            | VT_ERROR | VT_R4 | VT_I8 | VT_UI8 | VT_CY | VT_DATE | VT_R8 | VT_DECIMAL => Ok(
                Self::Scalar(vt_elem_size(vt & !VT_BYREF).ok_or(BAD_STUB)? as usize),
            ),
            VT_BSTR => Ok(Self::Bstr),
            VT_UNKNOWN => Ok(Self::Interface(IID_IUnknown)),
            VT_DISPATCH => Ok(Self::Interface(IID_IDispatch)),
            VT_VARIANT if vt & VT_BYREF != 0 => Ok(Self::Nested),
            _ => {
                log::warn!("VARIANT_User* unsupported variant type vt={vt:#x}");
                Err(CANNOT_SUPPORT)
            }
        }
    }

    fn memory(self) -> usize {
        match self {
            Self::Scalar(bytes) => bytes,
            Self::Nested => 24,
            Self::Bstr | Self::Array | Self::Interface(_) => 8,
        }
    }

    fn wire(self) -> usize {
        match self {
            Self::Scalar(bytes) => bytes,
            _ => 4,
        }
    }

    fn referent_size(self) -> u32 {
        if self == Self::Nested {
            24
        } else {
            self.wire().max(4) as u32
        }
    }
}

fn variant_switch(vt: u16) -> u32 {
    if vt & VT_ARRAY != 0 {
        (vt & !VT_TYPEMASK) as u32
    } else {
        vt as u32
    }
}

// SF_TYPE is a wire union discriminant, independent of the VARTYPE stored
// in the upper half of the locks field. A VARTYPE-less array is also legal.
#[derive(Clone, Copy, PartialEq)]
enum Cell {
    Scalar(usize),
    Bstr,
    Variant,
    Interface(Guid),
}

impl Cell {
    fn classify(vt: u16, features: u16, width: usize, iid: Option<Guid>) -> WireResult<Self> {
        let allowed = STORAGE_FLAGS
            | FADF_FIXEDSIZE
            | FADF_CREATEVECTOR
            | FADF_HAVEVARTYPE
            | FADF_HAVEIID
            | FADF_UNKNOWN
            | FADF_DISPATCH
            | FADF_BSTR
            | FADF_VARIANT;
        if features & !allowed != 0 {
            log::warn!("LPSAFEARRAY_User* unsupported descriptor features={features:#x}");
            return Err(CANNOT_SUPPORT);
        }
        if (vt != 0) != (features & FADF_HAVEVARTYPE != 0) {
            return Err(BAD_STUB);
        }
        let interface = features & (FADF_HAVEIID | FADF_UNKNOWN | FADF_DISPATCH);
        if interface != 0 {
            if features & (FADF_BSTR | FADF_VARIANT) != 0 {
                return Err(BAD_STUB);
            }
            // SF_HAVEIID carries its IID separately, even when all cells
            // are null. Every non-null local packet must name that exact
            // interface and pass QueryInterface before it can be consumed.
            // SF_UNKNOWN and SF_DISPATCH use the VARTYPE instead.
            return match (interface, vt, iid) {
                (FADF_UNKNOWN, VT_UNKNOWN, None) => Ok(Self::Interface(IID_IUnknown)),
                (FADF_DISPATCH, VT_DISPATCH, None) => Ok(Self::Interface(IID_IDispatch)),
                (_, _, Some(Guid::ZERO)) => Err(BAD_STUB),
                (n, 0, Some(iid)) if n == FADF_HAVEIID | FADF_UNKNOWN => Ok(Self::Interface(iid)),
                (n, 0, Some(iid)) if n == FADF_HAVEIID | FADF_DISPATCH => {
                    if iid == IID_IDispatch {
                        Ok(Self::Interface(iid))
                    } else {
                        log::warn!(
                            "LPSAFEARRAY_User* cannot verify custom IDispatch layout for {iid:?}"
                        );
                        Err(CANNOT_SUPPORT)
                    }
                }
                _ => Err(BAD_STUB),
            };
        }
        let cell = match vt {
            VT_BSTR => Self::Bstr,
            VT_VARIANT => Self::Variant,
            0 if features & FADF_VARIANT != 0 => Self::Variant,
            0 if matches!(width, 1 | 2 | 4 | 8) => Self::Scalar(width),
            VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_INT | VT_UINT
            | VT_R4 | VT_I8 | VT_UI8 | VT_CY | VT_DATE | VT_R8 | VT_INT_PTR | VT_UINT_PTR => {
                Self::Scalar(vt_elem_size(vt).ok_or(BAD_STUB)? as usize)
            }
            _ => {
                log::warn!("LPSAFEARRAY_User* unsupported element type vt={vt:#x} width={width}");
                return Err(CANNOT_SUPPORT);
            }
        };
        if (features & FADF_BSTR != 0) != (cell == Self::Bstr)
            || (features & FADF_VARIANT != 0) != (cell == Self::Variant)
        {
            return Err(BAD_STUB);
        }
        Ok(cell)
    }

    unsafe fn explicit_iid(
        self,
        features: u16,
        hint: *const Guid,
        reading: bool,
    ) -> WireResult<Self> {
        let Self::Interface(declared) = self else {
            return Ok(self);
        };
        if hint.is_null() {
            return Ok(self);
        }
        check(hint.cast(), 16, false).map_err(|_| INVALID_ARRAY)?;
        let requested = hint.read_unaligned();
        if requested == Guid::ZERO {
            return Err(INVALID_ARRAY);
        }
        // An IUnknown array can request a more specific interface. A
        // specific descriptor and an incoming SF_HAVEIID must agree with
        // the caller. Never reinterpret a foreign vtable as IDispatch.
        if (features & FADF_DISPATCH != 0 && requested != IID_IDispatch)
            || (features & FADF_HAVEIID != 0
                && requested != declared
                && (reading || declared != IID_IUnknown))
        {
            return Err(if reading { BAD_STUB } else { INVALID_ARRAY });
        }
        Ok(Self::Interface(requested))
    }

    fn tag(self, features: u16) -> u32 {
        (match self {
            Self::Scalar(1) => VT_I1,
            Self::Scalar(2) => VT_I2,
            Self::Scalar(4) => VT_I4,
            Self::Scalar(_) => VT_I8,
            Self::Bstr => VT_BSTR,
            Self::Variant => VT_VARIANT,
            Self::Interface(_) if features & FADF_HAVEIID != 0 => VT_UNKNOWN | VT_RESERVED,
            Self::Interface(_) if features & FADF_DISPATCH != 0 => VT_DISPATCH,
            Self::Interface(_) => VT_UNKNOWN,
        }) as u32
    }

    fn memory(self) -> usize {
        match self {
            Self::Scalar(width) => width,
            Self::Bstr | Self::Interface(_) => 8,
            Self::Variant => 24,
        }
    }

    fn wire(self) -> usize {
        match self {
            Self::Scalar(width) => width,
            Self::Bstr | Self::Interface(_) => 4,
            Self::Variant => 16,
        }
    }
}

unsafe fn cells(bounds: *const u8, dims: usize) -> WireResult<usize> {
    if dims == 0 || dims > u16::MAX as usize {
        return Err(INVALID_BOUND);
    }
    let mut count = 1usize;
    for i in 0..dims {
        let n = bounds.add(8 * i).cast::<u32>().read_unaligned();
        count = count.checked_mul(n as usize).ok_or(INVALID_BOUND)?;
    }
    Ok(count)
}

fn data_size(cell: Cell, count: usize) -> WireResult<usize> {
    count
        .checked_mul(cell.memory())
        .filter(|&n| n <= LIMIT)
        .ok_or(INVALID_BOUND)
}

struct ArrayView {
    dims: usize,
    features: u16,
    vt: u16,
    cell: Cell,
    count: usize,
    bytes: usize,
    data: *mut u8,
}

impl ArrayView {
    unsafe fn read(array: *mut u8, write: bool) -> WireResult<Self> {
        check(array, 24, write)?;
        let prefix = array.wrapping_sub(SAFEARRAY_HIDDEN_SIZE);
        let extent = malloc::extent(prefix.cast());
        if extent.is_some_and(|n| n < SAFEARRAY_HIDDEN_SIZE + 24) {
            return Err(INVALID_BOUND);
        }
        let dims = array.cast::<u16>().read_unaligned() as usize;
        let features = array.add(2).cast::<u16>().read_unaligned();
        let width = array.add(4).cast::<u32>().read_unaligned() as usize;
        let data = array.add(16).cast::<*mut u8>().read_unaligned();
        check(array, 24 + 8 * dims, write)?;
        if extent.is_some_and(|n| n < SAFEARRAY_HIDDEN_SIZE + 24 + 8 * dims) {
            return Err(INVALID_BOUND);
        }
        let vt = if features & FADF_HAVEVARTYPE != 0 {
            check(array.wrapping_sub(4), 4, write)?;
            safearray_get_hidden_u32(array) as u16
        } else {
            0
        };
        let iid = if features & FADF_HAVEIID != 0 {
            check(prefix, SAFEARRAY_HIDDEN_SIZE, false)?;
            Some(Guid::from_bytes(safearray_get_hidden_guid(array)))
        } else {
            None
        };
        let cell = Cell::classify(vt, features, width, iid)?;
        if cell.memory() != width {
            return Err(BAD_STUB);
        }
        let count = cells(array.add(24), dims)?;
        let bytes = data_size(cell, count)?;
        if bytes != 0 {
            check(data, bytes, write)?;
        }
        Ok(Self {
            dims,
            features,
            vt,
            cell,
            count,
            bytes,
            data,
        })
    }
}

// Size and marshal share one traversal. The first pass validates all source
// ranges. Stage the output until it is complete so failed writes cannot
// leave partial headers or overwrite a later, aliased source cell.
struct Writer {
    cursor: Cursor,
    output: *mut u8,
    releasing: bool,
    outgoing: Outgoing,
    pins: HashMap<usize, SourceLock>,
}

impl Writer {
    fn measure(start: usize, limit: usize) -> Self {
        Self {
            cursor: Cursor::new(start, limit),
            output: null_mut(),
            releasing: false,
            outgoing: Outgoing::default(),
            pins: HashMap::new(),
        }
    }

    fn validate_release() -> Self {
        Self {
            releasing: true,
            ..Self::measure(0, LIMIT)
        }
    }

    unsafe fn take(&mut self, align: usize, len: usize) -> WireResult<*mut u8> {
        let offset = self.cursor.take(align, len)?;
        Ok(if self.output.is_null() {
            null_mut()
        } else {
            self.output.add(offset)
        })
    }

    unsafe fn prepare(&mut self, flags: *const u32) -> WireResult<()> {
        self.outgoing.prepare(flags)?;
        for pin in self.pins.values_mut() {
            pin.release()?;
        }
        Ok(())
    }

    unsafe fn interface(
        &mut self,
        field: *mut u8,
        source: *const u8,
        iid: Guid,
        in_array: bool,
    ) -> WireResult<()> {
        let object = source.cast::<*mut c_void>().read_unaligned();
        if self.releasing {
            return validate_release(object);
        }
        // The DWORD indicates presence. Never send part of an address.
        if !field.is_null() {
            field
                .cast::<u32>()
                .write_unaligned(u32::from(!object.is_null()));
        }
        if !object.is_null() {
            let dst = self.take(4, WDTP_BYTES)?;
            if in_array {
                self.outgoing.queue_source(object, iid, dst, source)?;
            } else {
                self.outgoing.queue(object, iid, dst)?;
            }
        }
        Ok(())
    }

    unsafe fn bstr(&mut self, string: *mut u16) -> WireResult<()> {
        let byte_len = if string.is_null() {
            0
        } else {
            check(string.cast::<u8>().wrapping_sub(4), 4, false)?;
            SysStringByteLen(string)
        };
        let units = byte_len.div_ceil(2);
        let bytes = 2 * units as usize;
        if bytes != 0 {
            check(string.cast(), bytes, false)?;
            if crate::heap::size(string.cast::<u8>().sub(4).cast()).is_some_and(|n| n < 4 + bytes) {
                return Err(INVALID_BOUND);
            }
        }
        if self.releasing
            && !string.is_null()
            && !crate::heap::is_ours(string.cast::<u8>().sub(4).cast())
        {
            return Err(BAD_STUB);
        }
        let header = self.take(4, 12 + bytes)?;
        if !header.is_null() {
            header.cast::<u32>().write_unaligned(units);
            header
                .add(4)
                .cast::<u32>()
                .write_unaligned(if string.is_null() { u32::MAX } else { byte_len });
            header.add(8).cast::<u32>().write_unaligned(units);
            if bytes != 0 {
                ptr::copy_nonoverlapping(string.cast(), header.add(12), bytes);
            }
        }
        Ok(())
    }

    unsafe fn variant(
        &mut self,
        variant: *const u8,
        depth: usize,
        in_array: bool,
    ) -> WireResult<()> {
        depth_ok(depth)?;
        check(variant, 24, self.releasing)?;
        let vt = variant.cast::<u16>().read_unaligned();
        let value = Value::for_vt(vt, in_array)?;
        let byref = vt & VT_BYREF != 0;
        let payload = if byref {
            let p = variant.add(8).cast::<*const u8>().read_unaligned();
            if self.releasing && p.is_null() {
                return Ok(());
            }
            check(p, value.memory(), self.releasing)?;
            p
        } else if vt == VT_DECIMAL {
            variant
        } else {
            variant.add(8)
        };

        let header = self.take(8, 20)?;
        let start = self.cursor.pos - 20;
        if !header.is_null() {
            header.add(4).cast::<u32>().write_unaligned(0);
            ptr::copy_nonoverlapping(variant, header.add(8), 8);
            header
                .add(16)
                .cast::<u32>()
                .write_unaligned(variant_switch(vt));
        }
        if byref {
            let size = self.take(4, 4)?;
            if !size.is_null() {
                size.cast::<u32>().write_unaligned(value.referent_size());
            }
        }
        let field = self.take(if value.wire() > 4 { 8 } else { 1 }, value.wire())?;
        if !field.is_null() {
            if byref && vt & VT_TYPEMASK == VT_VARIANT {
                field.cast::<u32>().write_unaligned(USER_TAG);
            } else if matches!(value, Value::Bstr | Value::Array) {
                // Windows uses a nonzero NDR referent for a present BSTR
                // or array. No part of the guest address is needed.
                let p = payload.cast::<*const u8>().read_unaligned();
                field.cast::<u32>().write_unaligned(u32::from(!p.is_null()));
            } else if let Value::Scalar(bytes) = value {
                ptr::copy_nonoverlapping(payload, field, bytes);
            }
        }
        match value {
            Value::Bstr => self.bstr(payload.cast::<*mut u16>().read_unaligned())?,
            Value::Array => self.array(payload.cast::<*mut u8>().read_unaligned(), depth + 1)?,
            Value::Nested => self.variant(payload, depth + 1, false)?,
            Value::Interface(iid) => self.interface(field, payload, iid, in_array)?,
            _ => {}
        }
        if !header.is_null() {
            header
                .cast::<u32>()
                .write_unaligned((self.cursor.pos - start).div_ceil(8) as u32);
        }
        Ok(())
    }

    unsafe fn array(&mut self, array: *mut u8, depth: usize) -> WireResult<()> {
        self.array_with_iid(array, depth, ptr::null(), None)
    }

    unsafe fn array_with_iid(
        &mut self,
        array: *mut u8,
        depth: usize,
        iid: *const Guid,
        prior: Option<u16>,
    ) -> WireResult<()> {
        depth_ok(depth)?;
        let marker = self.take(4, 4)?;
        if !marker.is_null() {
            marker
                .cast::<u32>()
                .write_unaligned(u32::from(!array.is_null()));
        }
        if array.is_null() {
            return Ok(());
        }
        let mut view = ArrayView::read(array, self.releasing)?;
        let queued = self.outgoing.request_count();
        let prior = prior.or_else(|| self.pins.get(&(array as usize)).map(|guard| guard.prior));
        view.cell = view.cell.explicit_iid(view.features, iid, false)?;
        if self.releasing && array.add(8).cast::<u32>().read_unaligned() != 0 {
            return Err(DISP_E_ARRAYISLOCKED as u32);
        }
        let iid_size = if view.features & FADF_HAVEIID != 0 {
            16
        } else {
            0
        };
        let header = self.take(4, 32 + iid_size + 8 * view.dims)?;
        if !header.is_null() {
            header.cast::<u32>().write_unaligned(view.dims as u32);
            ptr::copy_nonoverlapping(array, header.add(4), 4);
            header
                .add(8)
                .cast::<u32>()
                .write_unaligned(view.cell.wire() as u32);
            header.add(12).cast::<u16>().write_unaligned(
                prior.unwrap_or_else(|| array.add(8).cast::<u16>().read_unaligned()),
            );
            header.add(14).cast::<u16>().write_unaligned(view.vt);
            header
                .add(16)
                .cast::<u32>()
                .write_unaligned(view.cell.tag(view.features));
            header
                .add(20)
                .cast::<u32>()
                .write_unaligned(view.count as u32);
            header
                .add(24)
                .cast::<u32>()
                .write_unaligned(if view.data.is_null() { 0 } else { 2 });
            if let Cell::Interface(iid) = view.cell {
                if iid_size != 0 {
                    header.add(28).cast::<Guid>().write_unaligned(iid);
                }
            }
            let bounds = header.add(28 + iid_size);
            for i in 0..view.dims {
                ptr::copy_nonoverlapping(
                    array.add(24 + 8 * (view.dims - 1 - i)),
                    bounds.add(8 * i),
                    8,
                );
            }
            bounds
                .add(8 * view.dims)
                .cast::<u32>()
                .write_unaligned(view.count as u32);
        }
        if !view.data.is_null() {
            match view.cell {
                Cell::Scalar(n) => {
                    let dst = self.take(n, view.bytes)?;
                    if !dst.is_null() {
                        ptr::copy_nonoverlapping(view.data, dst, view.bytes);
                    }
                }
                Cell::Interface(iid) => {
                    for i in 0..view.count {
                        let field = self.take(4, 4)?;
                        self.interface(field, view.data.add(i * 8), iid, true)?;
                    }
                }
                Cell::Bstr => {
                    for i in 0..view.count {
                        self.bstr(view.data.add(i * 8).cast::<*mut u16>().read_unaligned())?;
                    }
                }
                Cell::Variant => {
                    for i in 0..view.count {
                        self.variant(view.data.add(i * 24), depth + 1, true)?;
                    }
                }
            }
        }
        // Nested arrays, including those in VARIANT cells, have to remain
        // live until the last queued interface has been queried. Array-only
        // scalar and BSTR transfers require no callbacks or temporary locks.
        if prior.is_none() && self.outgoing.request_count() != queued {
            self.pins.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            self.pins
                .insert(array as usize, SourceLock::acquire(array)?);
        }
        Ok(())
    }
}

unsafe fn marshal(
    flags: *const u32,
    buffer: *mut u8,
    limit: usize,
    encode: impl Fn(&mut Writer) -> WireResult<()>,
    before_publish: impl FnOnce() -> WireResult<()>,
) -> WireResult<*mut u8> {
    let mut writer = Writer::measure(buffer as usize, limit);
    encode(&mut writer)?;
    let bytes = writer.cursor.pos;
    check(buffer, bytes, true)?;
    check(buffer, bytes, false)?;
    // Preserve untouched NDR alignment bytes, even when the caller left
    // padding uninitialized. The scratch capacity is only used via raw copies.
    let mut scratch = Vec::<u8>::new();
    scratch
        .try_reserve_exact(bytes)
        .map_err(|_| OUT_OF_MEMORY)?;
    ptr::copy_nonoverlapping(buffer, scratch.as_mut_ptr(), bytes);
    writer.cursor = Cursor::new(buffer as usize, bytes);
    writer.output = scratch.as_mut_ptr();
    writer.outgoing = Outgoing::default();
    encode(&mut writer)?;
    if bytes != writer.cursor.pos {
        return Err(INVALID_BOUND);
    }
    writer.prepare(flags)?;
    before_publish()?;
    // A guest QueryInterface can reenter the stub and shrink its message.
    if bytes > buffer_limit(flags, buffer, true)? {
        return Err(INVALID_BOUND);
    }
    check(buffer, bytes, true)?;
    writer.outgoing.publish()?;
    ptr::copy_nonoverlapping(scratch.as_ptr(), buffer, bytes);
    Ok(buffer.add(bytes))
}

// Decode into owned, zero-initialized values. Error paths can release a
// partially populated array or a complete byref chain without touching the
// caller. Storage flags describe caller-owned storage and are never applied
// to an allocation owned by the runtime.
struct PendingArray {
    raw: *mut u8,
    storage: u16,
}

impl Drop for PendingArray {
    fn drop(&mut self) {
        unsafe {
            SafeArrayDestroy(self.raw);
        }
    }
}

#[derive(Default)]
struct PendingVariant {
    bytes: [u8; 24],
    storage: u16,
}

impl Drop for PendingVariant {
    fn drop(&mut self) {
        if self.bytes[..2] != [0; 2] {
            unsafe {
                let _ = free_variant(self.bytes.as_mut_ptr(), 0);
            }
        }
    }
}

struct Reader {
    cursor: Cursor,
    input: *mut u8,
    message_limit: usize,
    budget: usize,
    flags: *const u32,
    incoming: Incoming,
}

impl Reader {
    fn new(flags: *const u32, buffer: *mut u8, limit: usize) -> Self {
        Self {
            cursor: Cursor::new(buffer as usize, limit),
            input: buffer,
            message_limit: limit,
            budget: LIMIT,
            flags,
            incoming: Incoming::default(),
        }
    }

    // A task allocation can invoke IMallocSpy, just as receiving an
    // interface can invoke QueryInterface. Recheck the active RPC window
    // before reading further fields or accepting the completed value.
    unsafe fn after_callback(&mut self) -> WireResult<()> {
        self.message_limit = self
            .message_limit
            .min(buffer_limit(self.flags, self.input, false)?);
        self.cursor.limit = self.cursor.limit.min(self.message_limit);
        if self.cursor.pos > self.cursor.limit {
            return Err(INVALID_BOUND);
        }
        Ok(())
    }

    fn charge(&mut self, bytes: usize) -> WireResult<()> {
        self.budget = self.budget.checked_sub(bytes).ok_or(INVALID_BOUND)?;
        Ok(())
    }

    fn take(&mut self, align: usize, bytes: usize) -> WireResult<*const u8> {
        let offset = self.cursor.take(align, bytes)?;
        let field = self.input.wrapping_add(offset);
        check(field, bytes, false)?;
        Ok(field)
    }

    unsafe fn interface(&mut self, field: *const u8, iid: Guid) -> WireResult<*mut c_void> {
        if field.cast::<u32>().read_unaligned() == 0 {
            return Ok(null_mut());
        }
        let payload = self.take(4, WDTP_BYTES)?;
        let object = self.incoming.receive(self.flags, payload, iid)?;
        self.after_callback()?;
        Ok(object.into_raw())
    }

    unsafe fn bstr(&mut self) -> WireResult<*mut u16> {
        let header = self.take(4, 12)?;
        let [units, bytes, copy] = header.cast::<[u32; 3]>().read_unaligned();
        if copy != units || (bytes != u32::MAX && units != bytes.div_ceil(2)) {
            return Err(BAD_STUB);
        }
        if bytes == u32::MAX {
            return if units == 0 {
                Ok(null_mut())
            } else {
                Err(BAD_STUB)
            };
        }
        let len = 2 * units as usize;
        self.charge(6 + len)?;
        let data = self.take(1, len)?;
        // Like BSTR_UserUnmarshal, retain the last WCHAR of odd-byte strings.
        let string = SysAllocStringLen(data.cast(), units);
        if string.is_null() {
            Err(OUT_OF_MEMORY)
        } else {
            Ok(string)
        }
    }

    unsafe fn variant(&mut self, depth: usize, in_array: bool) -> WireResult<PendingVariant> {
        depth_ok(depth)?;
        let header = self.take(8, 20)?;
        let start = self.cursor.pos - 20;
        let chunks = header.cast::<u32>().read_unaligned() as usize;
        let vt = header.add(8).cast::<u16>().read_unaligned();
        if header.add(4).cast::<u32>().read_unaligned() != 0
            || header.add(16).cast::<u32>().read_unaligned() != variant_switch(vt)
        {
            return Err(BAD_STUB);
        }
        // clSize counts rounded-up eight-byte chunks. The final padding
        // bytes need not exist in the buffer. Nested fields cannot consume
        // a following value even when its bytes are otherwise accessible.
        let limit = self.cursor.limit;
        if chunks < 3 || chunks > LIMIT / 8 {
            return Err(INVALID_BOUND);
        }
        self.cursor.limit = limit.min(start + chunks * 8);
        let value = Value::for_vt(vt, in_array)?;
        let mut result = PendingVariant::default();
        let variant = result.bytes.as_mut_ptr();
        ptr::copy_nonoverlapping(header.add(8), variant, 8);
        let payload = if vt & VT_BYREF != 0 {
            if self.take(4, 4)?.cast::<u32>().read_unaligned() != value.referent_size() {
                return Err(BAD_STUB);
            }
            self.charge(value.memory())?;
            let p = CoTaskMemAlloc(value.memory()).cast::<u8>();
            if p.is_null() {
                return Err(OUT_OF_MEMORY);
            }
            if let Err(code) = check(p, value.memory(), true) {
                CoTaskMemFree(p.cast());
                return Err(code);
            }
            ptr::write_bytes(p, 0, value.memory());
            variant.add(8).cast::<*mut u8>().write_unaligned(p);
            self.after_callback()?;
            p
        } else if vt == VT_DECIMAL {
            variant
        } else {
            variant.add(8)
        };
        let field = self.take(if value.wire() > 4 { 8 } else { 1 }, value.wire())?;
        match value {
            Value::Scalar(bytes) => {
                ptr::copy_nonoverlapping(field, payload, bytes);
                if vt == VT_DECIMAL {
                    // DECIMAL overlays vt and all three reserved words.
                    ptr::copy_nonoverlapping(header.add(8), variant, 8);
                }
            }
            Value::Bstr => payload.cast::<*mut u16>().write_unaligned(self.bstr()?),
            Value::Array => {
                let mut array = self.array(depth + 1)?;
                result.storage = array.storage;
                payload.cast::<*mut u8>().write_unaligned(array.raw);
                array.raw = null_mut();
            }
            Value::Nested => {
                if field.cast::<u32>().read_unaligned() != USER_TAG {
                    return Err(BAD_STUB);
                }
                let mut nested = self.variant(depth + 1, false)?;
                result.storage = nested.storage;
                ptr::copy_nonoverlapping(nested.bytes.as_ptr(), payload, 24);
                nested.bytes = [0; 24];
            }
            Value::Interface(iid) => payload
                .cast::<*mut c_void>()
                .write_unaligned(self.interface(field, iid)?),
        }
        if (self.cursor.pos - start).div_ceil(8) != chunks {
            return Err(INVALID_BOUND);
        }
        self.cursor.limit = limit.min(self.message_limit);
        Ok(result)
    }

    unsafe fn array(&mut self, depth: usize) -> WireResult<PendingArray> {
        self.array_with_iid(depth, ptr::null())
    }

    unsafe fn array_with_iid(
        &mut self,
        depth: usize,
        hint: *const Guid,
    ) -> WireResult<PendingArray> {
        depth_ok(depth)?;
        if self.take(4, 4)?.cast::<u32>().read_unaligned() == 0 {
            return Ok(PendingArray {
                raw: null_mut(),
                storage: 0,
            });
        }
        let header = self.take(4, 28)?;
        let dims = header.cast::<u32>().read_unaligned() as usize;
        if dims == 0 || dims != header.add(4).cast::<u16>().read_unaligned() as usize {
            return Err(INVALID_BOUND);
        }
        let flags = header.add(6).cast::<u16>().read_unaligned();
        let width = header.add(8).cast::<u32>().read_unaligned() as usize;
        let vt = header.add(14).cast::<u16>().read_unaligned();
        let tag = header.add(16).cast::<u32>().read_unaligned();
        let count = header.add(20).cast::<u32>().read_unaligned() as usize;
        let present = header.add(24).cast::<u32>().read_unaligned() != 0;
        let iid = if flags & FADF_HAVEIID != 0 {
            Some(self.take(4, 16)?.cast::<Guid>().read_unaligned())
        } else {
            None
        };
        let cell = Cell::classify(vt, flags, width, iid)?.explicit_iid(flags, hint, true)?;
        if cell.wire() != width || cell.tag(flags) != tag || (!present && count != 0) {
            return Err(BAD_STUB);
        }
        let bounds = self.take(4, 8 * dims + 4)?;
        if cells(bounds, dims)? != count
            || bounds.add(8 * dims).cast::<u32>().read_unaligned() as usize != count
        {
            return Err(INVALID_BOUND);
        }

        let bytes = data_size(cell, count)?;
        self.charge(SAFEARRAY_HIDDEN_SIZE + 24 + 8 * dims + bytes)?;
        // Before allocation, reject truncated fixed payloads and impose a
        // lower bound on the wire space for each variable-size element.
        let scalar = match cell {
            Cell::Scalar(n) if present => Some(self.take(n, bytes)?),
            _ => {
                let minimum = match cell {
                    Cell::Bstr => 12,
                    Cell::Variant => 20,
                    Cell::Interface(_) => 4,
                    _ => 0,
                };
                if minimum * count > self.cursor.limit - self.cursor.pos {
                    return Err(INVALID_BOUND);
                }
                None
            }
        };

        let mut result = PendingArray {
            raw: null_mut(),
            storage: flags & STORAGE_FLAGS,
        };
        hr(SafeArrayAllocDescriptor(dims as u32, &mut result.raw))?;
        let array = result.raw;
        if let Cell::Interface(iid) = cell {
            if flags & FADF_HAVEIID != 0 {
                let element_vt = if flags & FADF_DISPATCH != 0 {
                    VT_DISPATCH
                } else {
                    VT_UNKNOWN
                };
                safearray_set_features_for_vt(element_vt, array);
                safearray_set_hidden_guid(array, &iid.to_bytes());
            } else {
                // These are the only combinations allowed by classify().
                let kind = if vt == VT_DISPATCH {
                    FADF_DISPATCH
                } else {
                    FADF_UNKNOWN
                };
                array
                    .add(2)
                    .cast::<u16>()
                    .write_unaligned(FADF_HAVEVARTYPE | kind);
                safearray_set_hidden_u32(array, vt as u32);
            }
        } else if vt != 0 {
            safearray_set_features_for_vt(vt, array);
        }
        let generated = array.add(2).cast::<u16>().read_unaligned();
        array
            .add(2)
            .cast::<u16>()
            .write_unaligned(generated | (flags & (FADF_FIXEDSIZE | FADF_VARIANT)));
        array
            .add(4)
            .cast::<u32>()
            .write_unaligned(cell.memory() as u32);
        for i in 0..dims {
            ptr::copy_nonoverlapping(bounds.add(i * 8), array.add(24 + 8 * (dims - i - 1)), 8);
        }
        // cLocks is local, so even a locked sender yields an unlocked array.
        hr(SafeArrayAllocData(array))?;
        let data = array.add(16).cast::<*mut u8>().read_unaligned();
        match cell {
            Cell::Scalar(_) => {
                if let Some(source) = scalar {
                    if bytes != 0 {
                        ptr::copy_nonoverlapping(source, data, bytes);
                    }
                }
            }
            Cell::Interface(iid) => {
                for i in 0..count {
                    let field = self.take(4, 4)?;
                    data.add(i * 8)
                        .cast::<*mut c_void>()
                        .write_unaligned(self.interface(field, iid)?);
                }
            }
            Cell::Bstr => {
                for i in 0..count {
                    data.add(i * 8)
                        .cast::<*mut u16>()
                        .write_unaligned(self.bstr()?);
                }
            }
            Cell::Variant => {
                for i in 0..count {
                    let mut element = self.variant(depth + 1, true)?;
                    if element.storage != 0 {
                        return Err(BAD_CALLEE);
                    }
                    ptr::copy_nonoverlapping(element.bytes.as_ptr(), data.add(i * 24), 24);
                    element.bytes = [0; 24];
                }
            }
        }
        Ok(result)
    }
}

fn hr(status: i32) -> WireResult<()> {
    if status < 0 {
        Err(status as u32)
    } else {
        Ok(())
    }
}

// Retain existing storage for matching in/out arrays, including static
// arrays whose numeric VARTYPE changes without changing the byte count.
// Swapping transfers the displaced cells to the temporary's destructor.
unsafe fn assign_array(slot: *mut *mut u8, incoming: *mut *mut u8, storage: u16) -> WireResult<()> {
    check(slot.cast(), 8, true)?;
    let old = slot.read_unaligned();
    let new = incoming.read_unaligned();
    if !old.is_null() {
        Writer::validate_release().array(old, 0)?;
        let a = ArrayView::read(old, true)?;
        if !new.is_null() {
            let b = ArrayView::read(new, true)?;
            if a.dims == b.dims {
                if a.features & STORAGE_FLAGS != storage
                    || (a.features ^ b.features) & FADF_FIXEDSIZE != 0
                {
                    return Err(BAD_CALLEE);
                }
                let compatible = (a.cell == b.cell
                    && a.cell.tag(a.features) == b.cell.tag(b.features)
                    && (a.features ^ b.features) & (FADF_UNKNOWN | FADF_DISPATCH) == 0)
                    || matches!((a.cell, b.cell), (Cell::Scalar(_), Cell::Scalar(_)));
                if compatible && (a.vt == 0) == (b.vt == 0) {
                    if a.bytes == b.bytes {
                        if a.bytes != 0 {
                            ptr::swap_nonoverlapping(a.data, b.data, a.bytes);
                        }
                    } else {
                        if a.features & (STORAGE_FLAGS | FADF_FIXEDSIZE) != 0 {
                            return Err(BAD_CALLEE);
                        }
                        ptr::swap_nonoverlapping(old.add(16), new.add(16), 8);
                    }
                    ptr::swap_nonoverlapping(old.add(24), new.add(24), 8 * a.dims);
                    ptr::swap_nonoverlapping(old.add(4), new.add(4), 4);
                    if a.vt != 0 {
                        safearray_set_hidden_u32(old, b.vt as u32);
                        safearray_set_hidden_u32(new, a.vt as u32);
                    }
                    return Ok(());
                }
            }
        }
        if storage != 0
            || a.features & STORAGE_FLAGS != 0
            || (!new.is_null() && a.features & FADF_FIXEDSIZE != 0)
        {
            return Err(BAD_CALLEE);
        }
    } else if storage != 0 {
        return Err(BAD_CALLEE);
    }
    // Publish before releasing the old array through the temporary's
    // destructor. An interface element can reenter its caller on Release.
    slot.write_unaligned(new);
    incoming.write_unaligned(old);
    Ok(())
}

// VariantClear drops only the variant's own resources. In the user-free
// callback a byref referent was also supplied by the task allocator.
unsafe fn free_variant(variant: *mut u8, depth: usize) -> WireResult<()> {
    depth_ok(depth)?;
    check(variant, 24, true)?;
    let vt = variant.cast::<u16>().read_unaligned();
    let byref = vt & VT_BYREF != 0;
    if !byref && vt & VT_ARRAY == 0 && !matches!(vt, VT_UNKNOWN | VT_DISPATCH) {
        return hr(VariantClear(variant));
    }
    let value = Value::for_vt(vt, false)?;
    let payload = if byref {
        variant.add(8).cast::<*mut u8>().read_unaligned()
    } else {
        variant.add(8)
    };
    if payload.is_null() {
        VariantInit(variant);
        return Ok(());
    }
    check(payload, value.memory(), true)?;
    let owned = byref && payload != variant && malloc::owns(payload.cast());
    let mut target = null_mut();
    if matches!(value, Value::Array | Value::Interface(_)) {
        let slot = payload.cast::<*mut u8>();
        target = slot.read_unaligned();
        if matches!(value, Value::Interface(_)) {
            validate_release(target.cast())?;
        }
        slot.write_unaligned(null_mut());
    }
    // The public free path preflights the entire value, including array
    // locks. Detach all enclosing variants before the first guest Release,
    // which can synchronously overwrite or free the original destination.
    VariantInit(variant);
    match value {
        Value::Bstr => BSTR_UserFree(ptr::null(), payload.cast()),
        Value::Nested => free_variant(payload, depth + 1)?,
        _ => {}
    }
    if owned {
        CoTaskMemFree(payload.cast());
    }
    if !target.is_null() {
        match value {
            Value::Array => hr(SafeArrayDestroy(target))?,
            Value::Interface(_) => {
                com_call_release(target.cast());
            }
            _ => {}
        }
    }
    Ok(())
}

// Capture only initialized fields. VariantInit callers may leave all
// storage except vt untouched. Preserve an in/out value replaced by a
// reentrant allocator or interface callback.
unsafe fn destination(value: *mut u8) -> WireResult<(u16, [u8; 16])> {
    check(value, 24, true)?;
    let vt = value.cast::<u16>().read_unaligned();
    let mut data = [0; 16];
    if vt == VT_DECIMAL {
        ptr::copy_nonoverlapping(value, data.as_mut_ptr(), 16);
    } else {
        let bytes = if vt & VT_BYREF != 0 {
            8
        } else {
            Value::for_vt(vt, false)?.memory()
        };
        ptr::copy_nonoverlapping(value.add(8), data.as_mut_ptr(), bytes);
    }
    Ok((vt, data))
}

unsafe fn assign_variant(dst: *mut u8, src: *mut u8, storage: u16, depth: usize) -> WireResult<()> {
    depth_ok(depth)?;
    check(dst, 24, true)?;
    let vt = src.cast::<u16>().read_unaligned();
    if vt & VT_BYREF != 0 && vt == dst.cast::<u16>().read_unaligned() {
        let old = dst.add(8).cast::<*mut u8>().read_unaligned();
        if !old.is_null() {
            let new = src.add(8).cast::<*mut u8>().read_unaligned();
            let value = Value::for_vt(vt, false)?;
            check(old, value.memory(), true)?;
            match value {
                Value::Array => assign_array(old.cast(), new.cast(), storage)?,
                Value::Nested => assign_variant(old, new, storage, depth + 1)?,
                Value::Bstr => {
                    Writer::validate_release().bstr(old.cast::<*mut u16>().read_unaligned())?;
                    ptr::swap_nonoverlapping(old, new, 8);
                }
                Value::Interface(_) => {
                    validate_release(old.cast::<*mut c_void>().read_unaligned())?;
                    ptr::swap_nonoverlapping(old, new, 8);
                }
                _ => ptr::copy_nonoverlapping(new, old, value.memory()),
            }
            ptr::copy_nonoverlapping(src, dst, 8);
            return Ok(());
        }
    }
    if storage != 0 {
        return Err(BAD_CALLEE);
    }
    let old_vt = dst.cast::<u16>().read_unaligned();
    if old_vt != VT_EMPTY && old_vt & VT_BYREF == 0 {
        Writer::validate_release().variant(dst, 0, false)?;
        ptr::swap_nonoverlapping(src, dst, 24);
        return Ok(());
    }
    hr(VariantClear(dst))?;
    ptr::copy_nonoverlapping(src, dst, 24);
    ptr::write_bytes(src, 0, 24);
    Ok(())
}

unsafe fn free_array(slot: *mut *mut u8) -> WireResult<()> {
    check(slot.cast(), 8, true)?;
    let array = slot.read_unaligned();
    if !array.is_null() {
        Writer::validate_release().array(array, 0)?;
        slot.write_unaligned(null_mut());
        if let Err(code) = hr(SafeArrayDestroy(array)) {
            if slot.read_unaligned().is_null() {
                slot.write_unaligned(array);
            }
            return Err(code);
        }
    }
    Ok(())
}

// Microsoft Learn, Automation RPC data marshaling functions, documents
// these four-argument entry points at ordinals 295 to 297. The extra IID
// applies to interface cells of this array only, not to nested VARIANTs.
const INVALID_ARRAY: u32 = crate::types::E_INVALIDARG as u32;
const ARRAY_UNAVAILABLE: u32 = E_UNEXPECTED as u32;

// Keep the caller's SAFEARRAY locked through all guest QueryInterface
// callbacks, including the sizing pass. Send the caller's original lock
// count, and unlock before publishing staged bytes or raising an exception.
struct SourceLock {
    array: *mut u8,
    prior: u16,
}

impl SourceLock {
    unsafe fn acquire(array: *mut u8) -> WireResult<Self> {
        if array.is_null() {
            return Ok(Self { array, prior: 0 });
        }
        ArrayView::read(array, false).map_err(|code| match code {
            BAD_STUB | INVALID_BOUND => INVALID_ARRAY,
            other => other,
        })?;
        check(array.add(8), 4, true).map_err(|_| ARRAY_UNAVAILABLE)?;
        let prior = array.add(8).cast::<u32>().read_unaligned();
        // Wine 12.0-rc2 dlls/oleaut32/safearray.c, SafeArrayLock.
        if prior >= u16::MAX as u32 || SafeArrayLock(array) < 0 {
            return Err(ARRAY_UNAVAILABLE);
        }
        Ok(Self {
            array,
            prior: prior as u16,
        })
    }

    unsafe fn release(&mut self) -> WireResult<()> {
        let array = std::mem::replace(&mut self.array, null_mut());
        if !array.is_null() {
            check(array, 12, true).map_err(|_| ARRAY_UNAVAILABLE)?;
            if array.add(8).cast::<u32>().read_unaligned() <= self.prior as u32
                || SafeArrayUnlock(array) < 0
            {
                return Err(ARRAY_UNAVAILABLE);
            }
        }
        Ok(())
    }
}

impl Drop for SourceLock {
    fn drop(&mut self) {
        unsafe {
            let _ = self.release();
        }
    }
}

unsafe fn measure(
    flags: *const u32,
    start: usize,
    limit: usize,
    encode: impl FnOnce(&mut Writer) -> WireResult<()>,
) -> WireResult<usize> {
    let available = limit
        .min(u32::MAX as usize)
        .checked_sub(start)
        .ok_or(INVALID_BOUND)?;
    let mut writer = Writer::measure(start, LIMIT.min(available));
    encode(&mut writer)?;
    writer.prepare(flags)?;
    Ok(start + writer.cursor.pos)
}

unsafe fn receive_array(
    reader: &mut Reader,
    slot: *mut *mut u8,
    legacy_iid: Option<*const Guid>,
) -> WireResult<()> {
    check(slot.cast(), 8, true)?;
    let previous = slot_value(slot)?;
    let mut temp = reader.array_with_iid(0, legacy_iid.unwrap_or(ptr::null()))?;
    reader.incoming.validate()?;
    if slot_value(slot)? != previous {
        return Err(BAD_STUB);
    }
    if legacy_iid.is_some() && !previous.is_null() {
        let a = ArrayView::read(previous, true).map_err(|_| ARRAY_UNAVAILABLE)?;
        if previous.add(8).cast::<u32>().read_unaligned() != 0 {
            return Err(BAD_CALLEE);
        }
        if !temp.raw.is_null() {
            let b = ArrayView::read(temp.raw, true)?;
            // The legacy contract reports incompatible caller-owned array
            // dimensions or features instead of replacing the descriptor.
            let differing = a.features ^ (b.features | temp.storage);
            if a.dims != b.dims
                || differing & !FADF_CREATEVECTOR != 0
                || matches!((a.cell, b.cell), (Cell::Interface(left), Cell::Interface(right)) if left != right)
            {
                return Err(BAD_CALLEE);
            }
        }
    }
    assign_array(slot, &mut temp.raw, temp.storage)?;
    std::mem::take(&mut reader.incoming).commit();
    Ok(())
}

unsafe fn legacy_array(
    op: u32,
    flags: *const u32,
    start: usize,
    slot: *mut *mut u8,
    iid: *const Guid,
) -> WireResult<usize> {
    let buffer = start as *mut u8;
    if op == 2 {
        check(slot.cast(), 8, true).map_err(|_| ARRAY_UNAVAILABLE)?;
        let bytes = buffer_limit(flags, buffer, false)?;
        let mut reader = Reader::new(flags, buffer, bytes);
        receive_array(&mut reader, slot, Some(iid)).map_err(|code| match code {
            INVALID_BOUND => BAD_STUB,
            OUT_OF_MEMORY => crate::types::E_OUTOFMEMORY as u32,
            other => other,
        })?;
        return Ok(start + reader.cursor.pos);
    }
    let array = slot_value(slot).map_err(|_| INVALID_ARRAY)?;
    let mut lock = SourceLock::acquire(array)?;
    let prior = lock.prior;
    let encode = |writer: &mut Writer| writer.array_with_iid(array, 0, iid, Some(prior));
    let mut finish = || {
        lock.release()?;
        if slot_value(slot)? != array {
            return Err(INVALID_ARRAY);
        }
        Ok(())
    };
    match op {
        0 => {
            let size = measure(flags, start, usize::MAX, encode)?;
            finish()?;
            Ok(size)
        }
        1 => {
            let bytes = buffer_limit(flags, buffer, true)?;
            Ok(marshal(flags, buffer, bytes, encode, finish)? as usize)
        }
        _ => Err(BAD_STUB),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum NdrAutomationType {
    Variant,
    SafeArray,
}

// The active RPC entry owns exception dispatch. Return an error to it
// instead of raising at a nested OLE export with no guest callout frame.
// USER_MARSHAL_CB_TYPE uses sizes for op 0 and addresses for ops 1 and 2.
// The caller's exclusive limit always constrains access to the wire.
pub(crate) unsafe fn ndr_user_marshal(
    kind: NdrAutomationType,
    op: u32,
    flags: *const u32,
    start: usize,
    limit: usize,
    memory: usize,
) -> Result<usize, u32> {
    use NdrAutomationType::{SafeArray, Variant};
    let value = memory as *mut u8;
    let source = if matches!(kind, SafeArray) && matches!(op, 0 | 1) {
        Some(slot_value(value.cast())?)
    } else {
        None
    };
    let encode = |out: &mut Writer| match source {
        None => out.variant(value, 0, false),
        Some(array) => out.array(array, 0),
    };
    let verify_source = || {
        if let Some(array) = source {
            if slot_value(value.cast())? != array {
                return Err(BAD_STUB);
            }
        }
        Ok(())
    };
    match op {
        0 => {
            let size = measure(flags, start, limit, encode)?;
            verify_source()?;
            Ok(size)
        }
        1 | 2 => {
            let buffer = start as *mut u8;
            let available = limit.checked_sub(start).ok_or(INVALID_BOUND)?;
            let bytes = available.min(buffer_limit(flags, buffer, op == 1)?);
            if op == 1 {
                return Ok(marshal(flags, buffer, bytes, encode, verify_source)? as usize);
            }
            let mut reader = Reader::new(flags, buffer, bytes);
            match kind {
                Variant => {
                    let previous = destination(value)?;
                    let mut temp = reader.variant(0, false)?;
                    reader.incoming.validate()?;
                    if destination(value)? != previous {
                        return Err(BAD_STUB);
                    }
                    assign_variant(value, temp.bytes.as_mut_ptr(), temp.storage, 0)?;
                    reader.incoming.commit();
                }
                SafeArray => receive_array(&mut reader, value.cast(), None)?,
            }
            Ok(start + reader.cursor.pos)
        }
        3 => {
            if !value.is_null() {
                match kind {
                    Variant => {
                        Writer::validate_release().variant(value, 0, false)?;
                        free_variant(value, 0)?;
                    }
                    SafeArray => free_array(value.cast())?,
                }
            }
            Ok(0)
        }
        _ => Err(BAD_STUB),
    }
}

// Raise at the actual exported entry, after all temporary owners have
// dropped. Native tests without a guest callout retain their start value.
macro_rules! checked {
    ($entry:ident, $kind:ident, $op:literal, $flags:expr, $start:expr, $value:expr) => {{
        let start = $start as usize;
        match ndr_user_marshal(
            NdrAutomationType::$kind,
            $op,
            $flags,
            start,
            usize::MAX,
            $value as usize,
        ) {
            Ok(result) => result,
            Err(code) => {
                crate::unwind::raise_export_exception(
                    $entry as *const () as usize,
                    "oleaut32.dll",
                    stringify!($entry),
                    code,
                    &[],
                );
                start
            }
        }
    }};
}

pub unsafe extern "win64" fn VARIANT_UserSize(
    flags: *const u32,
    start: u32,
    value: *const u8,
) -> u32 {
    checked!(VARIANT_UserSize, Variant, 0, flags, start, value) as u32
}

pub unsafe extern "win64" fn VARIANT_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const u8,
) -> *mut u8 {
    checked!(VARIANT_UserMarshal, Variant, 1, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn VARIANT_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut u8,
) -> *mut u8 {
    checked!(VARIANT_UserUnmarshal, Variant, 2, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn VARIANT_UserFree(flags: *const u32, value: *mut u8) {
    checked!(VARIANT_UserFree, Variant, 3, flags, 0, value);
}

pub unsafe extern "win64" fn LPSAFEARRAY_UserSize(
    flags: *const u32,
    start: u32,
    value: *const *mut u8,
) -> u32 {
    checked!(LPSAFEARRAY_UserSize, SafeArray, 0, flags, start, value) as u32
}

pub unsafe extern "win64" fn LPSAFEARRAY_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const *mut u8,
) -> *mut u8 {
    checked!(LPSAFEARRAY_UserMarshal, SafeArray, 1, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn LPSAFEARRAY_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut *mut u8,
) -> *mut u8 {
    checked!(
        LPSAFEARRAY_UserUnmarshal,
        SafeArray,
        2,
        flags,
        buffer,
        value
    ) as *mut u8
}

pub unsafe extern "win64" fn LPSAFEARRAY_UserFree(flags: *const u32, value: *mut *mut u8) {
    checked!(LPSAFEARRAY_UserFree, SafeArray, 3, flags, 0, value);
}

macro_rules! legacy_checked {
    ($entry:ident, $op:literal, $flags:expr, $start:expr, $slot:expr, $iid:expr) => {{
        let start = $start as usize;
        match legacy_array($op, $flags, start, $slot, $iid) {
            Ok(end) => end,
            Err(code) => {
                crate::unwind::raise_export_exception(
                    $entry as *const () as usize,
                    "oleaut32.dll",
                    stringify!($entry),
                    code,
                    &[],
                );
                start
            }
        }
    }};
}

pub unsafe extern "win64" fn LPSAFEARRAY_Size(
    flags: *const u32,
    offset: u32,
    slot: *const *mut u8,
    iid: *const Guid,
) -> u32 {
    legacy_checked!(LPSAFEARRAY_Size, 0, flags, offset, slot.cast_mut(), iid) as u32
}

pub unsafe extern "win64" fn LPSAFEARRAY_Marshal(
    flags: *const u32,
    buffer: *mut u8,
    slot: *const *mut u8,
    iid: *const Guid,
) -> *mut u8 {
    legacy_checked!(LPSAFEARRAY_Marshal, 1, flags, buffer, slot.cast_mut(), iid) as *mut u8
}

pub unsafe extern "win64" fn LPSAFEARRAY_Unmarshal(
    flags: *const u32,
    buffer: *mut u8,
    slot: *mut *mut u8,
    iid: *const Guid,
) -> *mut u8 {
    legacy_checked!(LPSAFEARRAY_Unmarshal, 2, flags, buffer, slot, iid) as *mut u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAGS: u32 = 2;

    unsafe fn variant(storage: &mut [u8; 26], vt: u16, bits: usize) -> *mut u8 {
        let v = storage.as_mut_ptr().add(1);
        VariantInit(v);
        v.cast::<[u16; 4]>()
            .write_unaligned([vt, 0x1234, 0xabcd, 0xfedc]);
        v.add(8).cast::<usize>().write_unaligned(bits);
        v
    }

    unsafe fn pointer(variant: *const u8) -> *mut u8 {
        variant.add(8).cast::<*mut u8>().read_unaligned()
    }

    unsafe fn array_data(array: *const u8) -> *mut u8 {
        array.add(16).cast::<*mut u8>().read_unaligned()
    }

    #[test]
    fn automation_marshal_exports_are_callable_by_ordinal_with_unaligned_arguments() {
        macro_rules! bind {
            ($name:ident, $ordinal:literal, $ty:ty) => {{
                let typed: $ty = $name;
                let entry = crate::lookup_ordinal("oleaut32.dll", $ordinal).unwrap();
                assert_eq!(entry, typed as *const ());
                assert_eq!(
                    crate::lookup("oleaut32.dll", stringify!($name)),
                    Some(entry)
                );
                std::mem::transmute::<*const (), $ty>(entry)
            }};
        }
        unsafe {
            let size = bind!(
                VARIANT_UserSize,
                287,
                unsafe extern "win64" fn(*const u32, u32, *const u8) -> u32
            );
            let marshal = bind!(
                VARIANT_UserMarshal,
                288,
                unsafe extern "win64" fn(*const u32, *mut u8, *const u8) -> *mut u8
            );
            let unmarshal = bind!(
                VARIANT_UserUnmarshal,
                289,
                unsafe extern "win64" fn(*const u32, *mut u8, *mut u8) -> *mut u8
            );
            let free = bind!(
                VARIANT_UserFree,
                290,
                unsafe extern "win64" fn(*const u32, *mut u8)
            );
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 6];
            let base = wire.as_mut_ptr().cast::<u8>();
            let p = base.add(1);
            let mut src = [0x55; 26];
            let mut dst = [0x55; 26];
            let v = variant(&mut src, VT_I1, 0xfa);
            let out = variant(&mut dst, VT_EMPTY, 0);
            assert_eq!(size(&FLAGS, 1, v), 29);
            assert_eq!(marshal(&FLAGS, p, v), base.add(29));
            assert_eq!(wire[0], 0xcccc_cccc_cccc_cccc);
            assert_eq!(wire[1], 3); // Three eight-byte chunks, rpcReserved = 0.
            assert_eq!(wire[2], 0xfedc_abcd_1234_0010);
            assert_eq!(wire[3], 0xcccc_ccfa_0000_0010);
            assert_eq!(unmarshal(&FLAGS, p, out), base.add(29));
            assert_eq!(dst[1..10], src[1..10]);
            free(&FLAGS, out);
            assert_eq!(out.cast::<u16>().read_unaligned(), VT_EMPTY);
            assert_eq!((dst[0], dst[25]), (0x55, 0x55));

            let size = bind!(
                LPSAFEARRAY_UserSize,
                291,
                unsafe extern "win64" fn(*const u32, u32, *const *mut u8) -> u32
            );
            let marshal = bind!(
                LPSAFEARRAY_UserMarshal,
                292,
                unsafe extern "win64" fn(*const u32, *mut u8, *const *mut u8) -> *mut u8
            );
            let unmarshal = bind!(
                LPSAFEARRAY_UserUnmarshal,
                293,
                unsafe extern "win64" fn(*const u32, *mut u8, *mut *mut u8) -> *mut u8
            );
            let free = bind!(
                LPSAFEARRAY_UserFree,
                294,
                unsafe extern "win64" fn(*const u32, *mut *mut u8)
            );
            let mut storage = [0x56u8; 10];
            let slot = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            slot.write_unaligned(SafeArrayCreateVector(VT_UI1, 7, 1));
            assert!(!slot.read_unaligned().is_null());
            assert_eq!(size(&FLAGS, 1, &null_mut()), 8);
            assert_eq!(marshal(&FLAGS, p, &null_mut()), base.add(8));
            assert_eq!(wire[0], 0x0000_0000_cccc_cccc);
            assert_eq!(unmarshal(&FLAGS, p, slot), base.add(8));
            assert!(slot.read_unaligned().is_null());
            free(&FLAGS, slot);
            assert_eq!((storage[0], storage[9]), (0x56, 0x56));
        }
    }

    #[test]
    fn legacy_safearray_ordinals_align_the_cursor_and_restore_locks() {
        unsafe {
            type Size =
                unsafe extern "win64" fn(*const u32, u32, *const *mut u8, *const Guid) -> u32;
            type Send = unsafe extern "win64" fn(
                *const u32,
                *mut u8,
                *const *mut u8,
                *const Guid,
            ) -> *mut u8;
            type Receive =
                unsafe extern "win64" fn(*const u32, *mut u8, *mut *mut u8, *const Guid) -> *mut u8;
            macro_rules! legacy {
                ($name:ident,$ordinal:literal,$signature:ty) => {{
                    let entry = crate::lookup_ordinal("oleaut32.dll", $ordinal).unwrap();
                    let implementation: $signature = $name;
                    assert_eq!(entry, implementation as *const ());
                    assert_eq!(
                        crate::lookup("oleaut32.dll", stringify!($name)),
                        Some(entry)
                    );
                    std::mem::transmute::<*const (), $signature>(entry)
                }};
            }
            let size = legacy!(LPSAFEARRAY_Size, 295, Size);
            let send = legacy!(LPSAFEARRAY_Marshal, 296, Send);
            let receive = legacy!(LPSAFEARRAY_Unmarshal, 297, Receive);
            let mut bytes = [0xcccc_ccccu32; 16];
            let base = bytes.as_mut_ptr().cast::<u8>();
            let mut slots = [0xaau8; 19];
            let source = slots.as_mut_ptr().add(1).cast::<*mut u8>();
            let dest = slots.as_mut_ptr().add(10).cast::<*mut u8>();
            dest.write_unaligned(null_mut());
            source.write_unaligned(null_mut());
            assert_eq!(size(&FLAGS, 1, source, ptr::null()), 8);
            assert_eq!(send(&FLAGS, base.add(1), source, ptr::null()), base.add(8));
            assert_eq!(receive(&FLAGS, base.add(1), dest, ptr::null()), base.add(8));
            assert!(dest.read_unaligned().is_null());

            let array = SafeArrayCreateVector(VT_UI2, -9, 3);
            source.write_unaligned(array);
            let values = [17u16, 257, 0xffaa];
            array_data(array).cast::<[u16; 3]>().write_unaligned(values);
            assert_eq!(SafeArrayLock(array), 0);
            let locks = array.add(8).cast::<u32>();
            // An unrelated IID has no effect on a numeric SAFEARRAY.
            assert_eq!(size(&FLAGS, 1, source, &Guid::ZERO), 54);
            assert_eq!(send(&FLAGS, base.add(1), source, &Guid::ZERO), base.add(54));
            assert_eq!(locks.read_unaligned(), 1);
            assert_eq!(bytes[5], (VT_UI2 as u32) << 16 | 1);
            assert_eq!(bytes[0], 0xcccc_cccc);
            assert_eq!(base.add(54).read(), 0xcc);
            assert_eq!(
                receive(&FLAGS, base.add(1), dest, &Guid::ZERO),
                base.add(54)
            );
            let output = dest.read_unaligned();
            assert_ne!(output, array);
            assert_eq!(
                array_data(output).cast::<[u16; 3]>().read_unaligned(),
                values
            );
            assert_eq!(output.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!((slots[0], slots[9], slots[18]), (0xaa, 0xaa, 0xaa));
            assert_eq!(SafeArrayUnlock(array), 0);
            LPSAFEARRAY_UserFree(&FLAGS, source);
            LPSAFEARRAY_UserFree(&FLAGS, dest);
        }
    }

    #[test]
    fn legacy_iid_selects_the_actual_interface_and_rejects_conflicts_without_consumption() {
        use crate::com::{com_call_add_ref, IID_IStream};
        use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            let mut hint = [0xabu8; 18];
            let iid = hint.as_mut_ptr().add(1).cast::<Guid>();
            iid.write_unaligned(IID_IStream);
            for explicit in [true, false] {
                let mut source = SafeArrayCreateVector(VT_UNKNOWN, -7, 1);
                if !explicit {
                    source
                        .add(2)
                        .cast::<u16>()
                        .write_unaligned(FADF_HAVEVARTYPE | FADF_UNKNOWN);
                    safearray_set_hidden_u32(source, VT_UNKNOWN as u32);
                }
                let stream = memory_stream(&[3, 5, 7, 11]);
                array_data(source)
                    .cast::<*mut c_void>()
                    .write_unaligned(stream);
                let mut wire = [0xcccc_ccccu32; 36];
                let p = wire.as_mut_ptr().cast::<u8>();
                let bytes = if explicit { 140usize } else { 124 };
                assert_eq!(
                    legacy_array(1, flags, p as usize, &mut source, &Guid::ZERO),
                    Err(INVALID_ARRAY)
                );
                assert_eq!(LPSAFEARRAY_Marshal(flags, p, &source, &IID_IDispatch), p);
                assert_eq!(wire, [0xcccc_cccc; 36]);
                assert_eq!(source.add(8).cast::<u32>().read_unaligned(), 0);
                assert_eq!(LPSAFEARRAY_Size(flags, 0, &source, iid), bytes as u32);
                assert_eq!(LPSAFEARRAY_Marshal(flags, p, &source, iid), p.add(bytes));
                assert_eq!(
                    p.add(bytes - 60).cast::<Guid>().read_unaligned(),
                    IID_IStream
                );
                if explicit {
                    assert_eq!(p.add(32).cast::<Guid>().read_unaligned(), IID_IStream);
                    assert_eq!(safearray_get_hidden_guid(source), IID_IUnknown.to_bytes());
                    assert_eq!(SafeArraySetIID(source, IID_IStream.to_bytes().as_ptr()), 0);
                    assert_eq!(
                        legacy_array(0, flags, 0, &mut source, &IID_IUnknown),
                        Err(INVALID_ARRAY)
                    );
                }
                LPSAFEARRAY_UserFree(flags, &mut source);
                let mut out = null_mut();
                assert_eq!(
                    legacy_array(2, flags, p as usize, &mut out, &IID_IUnknown),
                    Err(BAD_STUB)
                );
                assert!(out.is_null());
                assert_eq!(LPSAFEARRAY_Unmarshal(flags, p, &mut out, iid), p.add(bytes));
                assert_eq!(
                    array_data(out).cast::<*mut c_void>().read_unaligned(),
                    stream
                );
                if explicit {
                    assert_eq!(safearray_get_hidden_guid(out), IID_IStream.to_bytes());
                }
                assert_eq!(com_call_add_ref(stream), 2);
                LPSAFEARRAY_UserFree(flags, &mut out);
                assert_eq!(com_call_release(stream), 0);
            }
            assert_eq!((hint[0], hint[17]), (0xab, 0xab));
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reentrant_array_source_replacement_unlocks_without_publishing() {
        use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
        use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
        use std::sync::{
            atomic::{AtomicI32, Ordering},
            OnceLock,
        };
        struct State {
            slot: usize,
            status: AtomicI32,
        }
        type Object = ComObj<State>;
        unsafe extern "win64" fn qi(
            this: *mut Object,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32 {
            if iid.read_unaligned() == IID_IUnknown {
                let state = Object::inner(this);
                let slot = state.slot as *mut *mut u8;
                let array = slot.read_unaligned();
                if !array.is_null() {
                    slot.write_unaligned(null_mut());
                    let status = if array.add(8).cast::<u32>().read_unaligned() == 1 {
                        SafeArrayDestroy(array)
                    } else {
                        E_UNEXPECTED
                    };
                    state.status.store(status, Ordering::Relaxed);
                }
            }
            qi_helper(this, iid, out, &[])
        }
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let array = SafeArrayCreateVector(VT_UNKNOWN, 0, 1);
            let mut slot = array;
            static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || {
                [
                    qi as *const () as usize,
                    com_add_ref::<State> as *const () as usize,
                    com_release::<State> as *const () as usize,
                ]
            });
            let object = ComObj::new(
                vt,
                State {
                    slot: ptr::addr_of_mut!(slot) as usize,
                    status: AtomicI32::new(0),
                },
            );
            array_data(array)
                .cast::<*mut Object>()
                .write_unaligned(object);
            let cb = [3u32; 8];
            let mut data = [0xcccc_ccccu32; 35];
            for legacy in [true, false] {
                for op in [0, 1] {
                    slot = array;
                    let start = if op == 0 {
                        0
                    } else {
                        data.as_mut_ptr() as usize
                    };
                    let result = if legacy {
                        legacy_array(
                            op,
                            cb.as_ptr(),
                            start,
                            ptr::addr_of_mut!(slot),
                            &IID_IUnknown,
                        )
                    } else {
                        ndr_user_marshal(
                            NdrAutomationType::SafeArray,
                            op,
                            cb.as_ptr(),
                            start,
                            usize::MAX,
                            ptr::addr_of_mut!(slot) as usize,
                        )
                    };
                    assert_eq!(result, Err(if legacy { INVALID_ARRAY } else { BAD_STUB }));
                    assert!(slot.is_null());
                    assert_eq!(
                        Object::inner(object).status.swap(0, Ordering::Relaxed),
                        DISP_E_ARRAYISLOCKED
                    );
                    assert_eq!(Object::ref_count(object), 1);
                    assert_eq!(array.add(8).cast::<u32>().read_unaligned(), 0);
                    assert_eq!(data, [0xcccc_cccc; 35]);
                }
            }
            assert_eq!(SafeArrayDestroy(array), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn replacing_a_queued_interface_never_queries_a_discarded_cell() {
        use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
        use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
        use std::sync::{
            atomic::{AtomicI32, Ordering::Relaxed},
            OnceLock,
        };

        struct State {
            array: usize,
            replace: AtomicI32,
            calls: AtomicI32,
            held: AtomicI32,
        }
        type Object = ComObj<State>;
        unsafe extern "win64" fn qi(
            this: *mut Object,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32 {
            let state = Object::inner(this);
            state.calls.fetch_add(1, Relaxed);
            let index = state.replace.swap(-1, Relaxed);
            if index >= 0 {
                let array = state.array as *mut u8;
                // A caller using SafeArrayAccessData may replace a slot and
                // release the old cell while this array is still locked.
                let cell = array_data(array).cast::<*mut Object>().add(index as usize);
                let old = cell.read_unaligned();
                cell.write_unaligned(null_mut());
                Object::release(old);
                let locked = array.add(8).cast::<u32>().read_unaligned() == 1;
                state
                    .held
                    .store(i32::from(locked && Object::ref_count(this) >= 2), Relaxed);
            }
            qi_helper(this, iid, out, &[])
        }
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let mut array = SafeArrayCreateVector(VT_UNKNOWN, 0, 2);
            assert!(!array.is_null());
            static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || {
                [
                    qi as *const () as usize,
                    com_add_ref::<State> as *const () as usize,
                    com_release::<State> as *const () as usize,
                ]
            });
            let make = || {
                ComObj::new(
                    vt,
                    State {
                        array: array as usize,
                        replace: AtomicI32::new(-1),
                        calls: AtomicI32::new(0),
                        held: AtomicI32::new(0),
                    },
                )
            };
            // Keep one extra reference so a regression gives a deterministic
            // call-count failure instead of invoking a destroyed object.
            let objects = [make(), make()];
            let cells = array_data(array).cast::<*mut Object>();
            let mut bytes = [0; 26];
            let variant = variant(&mut bytes, VT_ARRAY | VT_UNKNOWN, array as usize);
            let mut data = [0xcccc_ccccu64; 40];
            let cb = [3u32; 8];
            for kind in [NdrAutomationType::SafeArray, NdrAutomationType::Variant] {
                let memory = match kind {
                    NdrAutomationType::SafeArray => ptr::addr_of_mut!(array) as usize,
                    NdrAutomationType::Variant => variant as usize,
                };
                for op in [0, 1] {
                    for index in [0, 1] {
                        for (i, &object) in objects.iter().enumerate() {
                            Object::add_ref(object);
                            cells.add(i).write_unaligned(object);
                        }
                        Object::inner(objects[0]).replace.store(index, Relaxed);
                        let start = if op == 0 {
                            0
                        } else {
                            data.as_mut_ptr() as usize
                        };
                        assert_eq!(
                            ndr_user_marshal(kind, op, cb.as_ptr(), start, start + 320, memory),
                            Err(BAD_STUB)
                        );
                        assert_eq!(Object::inner(objects[0]).held.swap(0, Relaxed), 1);
                        assert_eq!(Object::inner(objects[1]).calls.load(Relaxed), 0);
                        assert_eq!(array.add(8).cast::<u32>().read_unaligned(), 0);
                        assert_eq!(data, [0xcccc_cccc; 40]);
                        for (i, &object) in objects.iter().enumerate() {
                            let old = cells.add(i).read_unaligned();
                            if !old.is_null() {
                                cells.add(i).write_unaligned(null_mut());
                                Object::release(old);
                            }
                            assert_eq!(Object::ref_count(object), 1);
                        }
                    }
                }
            }
            for object in objects {
                assert_eq!(Object::release(object), 0);
            }
            assert_eq!(SafeArrayDestroy(array), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn legacy_array_errors_preserve_the_wire_locks_and_inout_descriptor() {
        unsafe {
            let mut wire = [0xcccc_ccccu32; 20];
            let p = wire.as_mut_ptr() as usize;
            let mut source = SafeArrayCreateVector(VT_I4, 0, 2);
            let mut out = SafeArrayCreateVector(VT_I4, 0, 3);
            let locks = source.add(8).cast::<u32>();
            locks.write_unaligned(u16::MAX as u32);
            assert_eq!(
                legacy_array(1, &FLAGS, p, &mut source, ptr::null()),
                Err(ARRAY_UNAVAILABLE)
            );
            assert_eq!(locks.read_unaligned(), u16::MAX as u32);
            assert_eq!(wire, [0xcccc_cccc; 20]);
            locks.write_unaligned(0);
            assert_eq!(
                legacy_array(1, &FLAGS, p, null_mut(), ptr::null()),
                Err(INVALID_ARRAY)
            );
            assert_eq!(
                legacy_array(1, &FLAGS, p, &mut source, ptr::null()),
                Ok(p + 52)
            );
            let old = out;
            assert_eq!(SafeArrayLock(out), 0);
            assert_eq!(
                legacy_array(2, &FLAGS, p, &mut out, ptr::null()),
                Err(BAD_CALLEE)
            );
            assert_eq!(SafeArrayUnlock(out), 0);
            (p as *mut u32).add(10).write_unaligned(99);
            assert_eq!(
                legacy_array(2, &FLAGS, p, &mut out, ptr::null()),
                Err(BAD_STUB)
            );
            (p as *mut u32).add(10).write_unaligned(2);
            assert_eq!(out, old);
            assert_eq!(
                legacy_array(2, &FLAGS, p, &mut out, ptr::null()),
                Ok(p + 52)
            );
            assert_eq!(out, old);
            assert_eq!(out.add(24).cast::<u32>().read_unaligned(), 2);
            LPSAFEARRAY_UserFree(&FLAGS, &mut out);
            let bounds = [(1u32, 0i32), (2u32, 0i32)];
            out = SafeArrayCreate(VT_I4, 2, bounds.as_ptr().cast());
            let old = out;
            assert_eq!(
                legacy_array(2, &FLAGS, p, &mut out, ptr::null()),
                Err(BAD_CALLEE)
            );
            assert_eq!(old, out);
            LPSAFEARRAY_UserFree(&FLAGS, &mut out);
            LPSAFEARRAY_UserFree(&FLAGS, &mut source);
        }
    }

    #[test]
    fn scalar_variant_wire_widths_and_byref_storage() {
        unsafe {
            for (vt, width) in [
                (VT_EMPTY, 0),
                (VT_NULL, 0),
                (VT_I1, 1),
                (VT_UI1, 1),
                (VT_I2, 2),
                (VT_UI2, 2),
                (VT_BOOL, 2),
                (VT_INT, 4),
                (VT_UINT, 4),
                (VT_I4, 4),
                (VT_UI4, 4),
                (VT_R4, 4),
                (VT_ERROR, 4),
                (VT_I8, 8),
                (VT_UI8, 8),
                (VT_R8, 8),
                (VT_DATE, 8),
                (VT_CY, 8),
                (VT_DECIMAL, 16),
            ] {
                for byref in [false, true] {
                    if byref && width == 0 {
                        continue;
                    }
                    let mut src = [0x7a; 26];
                    let mut dst = [0x7b; 26];
                    let mut referent = [0xabu8; 18];
                    let input = referent.as_mut_ptr().add(1);
                    let tag = if byref { vt | VT_BYREF } else { vt };
                    let bits = if byref {
                        input as usize
                    } else {
                        0x0123_4567_89ab_cdef
                    };
                    let v = variant(&mut src, tag, bits);
                    let out = variant(&mut dst, VT_EMPTY, 0);
                    let mut wire = [0xcccc_cccc_cccc_ccccu64; 6];
                    let p = wire.as_mut_ptr().cast::<u8>();
                    let offset = if byref || width > 4 { 24 } else { 20 };
                    let len = offset + width;
                    assert_eq!(VARIANT_UserSize(&FLAGS, 0, v), len as u32, "{tag:#x}");
                    assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p.add(len));
                    assert_eq!(wire[0], len.div_ceil(8) as u64);
                    if byref || width > 4 {
                        let expected = if byref {
                            width.max(4) as u32
                        } else {
                            0xcccc_cccc
                        };
                        assert_eq!(p.add(20).cast::<u32>().read_unaligned(), expected);
                    }
                    let original = if byref {
                        input
                    } else if vt == VT_DECIMAL {
                        v
                    } else {
                        v.add(8)
                    };
                    let expected = std::slice::from_raw_parts(original, width);
                    assert_eq!(std::slice::from_raw_parts(p.add(offset), width), expected);
                    assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p.add(len));
                    assert_eq!(
                        out.cast::<u64>().read_unaligned(),
                        v.cast::<u64>().read_unaligned()
                    );
                    let result = if byref {
                        pointer(out)
                    } else if vt == VT_DECIMAL {
                        out
                    } else {
                        out.add(8)
                    };
                    assert_eq!(std::slice::from_raw_parts(result, width), expected);
                    if byref {
                        assert_ne!(result, input);
                        assert_eq!(crate::heap::size(result.cast()), Some(width));
                        ptr::write_bytes(result, 0, width);
                        assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p.add(len));
                        assert_eq!(pointer(out), result);
                        assert_eq!(std::slice::from_raw_parts(result, width), expected);
                    }
                    VARIANT_UserFree(&FLAGS, out);
                    assert_eq!(out.cast::<u16>().read_unaligned(), VT_EMPTY);
                    assert_eq!((dst[0], dst[25]), (0x7b, 0x7b));
                }
            }
        }
    }

    #[test]
    fn nested_variant_and_byref_bstr_preserve_wire_tags_and_ownership() {
        unsafe {
            let mut src = [0; 26];
            let mut nested = [0; 26];
            let mut dst = [0; 26];
            let inner = variant(&mut nested, VT_R8, (-12.5f64).to_bits() as usize);
            let v = variant(&mut src, VT_VARIANT | VT_BYREF, inner as usize);
            let out = variant(&mut dst, VT_EMPTY, 0);
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 12];
            let p = wire.as_mut_ptr().cast::<u8>();
            assert_eq!(VARIANT_UserSize(&FLAGS, 0, v), 64);
            assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p.add(64));
            assert_eq!(wire[2] >> 32, 24);
            assert_eq!(wire[3], 0xcccc_cccc_7265_7355);
            assert_eq!(wire[4], 4);
            assert_eq!(wire[7], (-12.5f64).to_bits());
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p.add(64));
            let owned = pointer(out);
            assert_ne!(owned, inner);
            assert_eq!(crate::heap::size(owned.cast()), Some(24));
            assert_eq!(owned.add(8).cast::<f64>().read_unaligned(), -12.5);
            p.add(24).write(0);
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p);
            assert_eq!(pointer(out), owned);
            VARIANT_UserFree(&FLAGS, out);

            let mut string = SysAllocStringByteLen(b"a\0\0\0b\0".as_ptr(), 6);
            let v = variant(
                &mut src,
                VT_BSTR | VT_BYREF,
                ptr::addr_of_mut!(string) as usize,
            );
            assert_eq!(VARIANT_UserSize(&FLAGS, 0, v), 46);
            assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p.add(46));
            assert_eq!(p.add(24).cast::<u32>().read_unaligned(), 1);
            assert_eq!(p.add(28).cast::<[u32; 3]>().read_unaligned(), [3, 6, 3]);
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p.add(46));
            let slot = pointer(out).cast::<*mut u16>();
            assert_eq!(crate::heap::size(slot.cast()), Some(8));
            let copy = slot.read_unaligned();
            assert_ne!(copy, string);
            SysFreeString(string);
            assert_eq!(copy.cast::<[u16; 3]>().read_unaligned(), [97, 0, 98]);
            p.add(36).cast::<u32>().write_unaligned(4);
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p);
            assert_eq!(slot.read_unaligned(), copy);
            VARIANT_UserFree(&FLAGS, out);
        }
    }

    #[test]
    fn safearray_bounds_tags_locks_and_unaligned_slot() {
        unsafe {
            let bounds = [3i32, -2, 2, 7];
            let src = SafeArrayCreate(VT_R8, 2, bounds.as_ptr().cast());
            assert!(!src.is_null());
            let values = [-1.25f64, 0., 2.5, 3., 4., 5.];
            array_data(src).cast::<[f64; 6]>().write_unaligned(values);
            assert_eq!(SafeArrayLock(src), 0);
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 16];
            let base = wire.as_mut_ptr().cast::<u8>();
            let mut storage = [0x56u8; 10];
            let slot = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            slot.write_unaligned(null_mut());
            assert_eq!(LPSAFEARRAY_UserSize(&FLAGS, 1, &src), 104);
            assert_eq!(
                LPSAFEARRAY_UserMarshal(&FLAGS, base.add(1), &src),
                base.add(104)
            );
            let p = base.add(4);
            assert_eq!(
                p.cast::<[u32; 8]>().read_unaligned(),
                [1, 2, 0x0080_0002, 8, 0x0005_0001, 20, 6, 2]
            );
            assert_eq!(p.add(32).cast::<[i32; 4]>().read_unaligned(), bounds);
            assert_eq!(p.add(48).cast::<u32>().read_unaligned(), 6);
            assert_eq!(
                LPSAFEARRAY_UserUnmarshal(&FLAGS, base.add(1), slot),
                base.add(104)
            );
            let dst = slot.read_unaligned();
            assert_ne!(dst, src);
            assert_eq!(dst.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!(array_data(dst).cast::<[f64; 6]>().read_unaligned(), values);
            for (dim, expected) in [(1, -2), (2, 7)] {
                let mut lower = 0;
                assert_eq!(SafeArrayGetLBound(dst, dim, &mut lower), 0);
                assert_eq!(lower, expected);
            }
            let mut vt = 0;
            assert_eq!(SafeArrayGetVartype(dst, &mut vt), 0);
            assert_eq!(vt, VT_R8);
            assert_eq!(SafeArrayLock(dst), 0);
            LPSAFEARRAY_UserFree(&FLAGS, slot);
            assert_eq!(slot.read_unaligned(), dst);
            assert_eq!(SafeArrayUnlock(dst), 0);
            LPSAFEARRAY_UserFree(&FLAGS, slot);
            assert!(slot.read_unaligned().is_null());
            assert_eq!((storage[0], storage[9]), (0x56, 0x56));
            assert_eq!(SafeArrayUnlock(src), 0);
            assert_eq!(SafeArrayDestroy(src), 0);
        }
    }

    #[test]
    fn variant_array_byref_reuses_compatible_static_storage() {
        unsafe {
            let mut source = SafeArrayCreateVector(VT_R8, -3, 10);
            let mut target = SafeArrayCreateVector(VT_I8, 41, 10);
            for array in [source, target] {
                assert!(!array.is_null());
                let flags = array.add(2).cast::<u16>();
                flags.write_unaligned(flags.read_unaligned() | FADF_STATIC);
            }
            let mut src = [0; 26];
            let mut dst = [0; 26];
            let tag = VT_UI4 | VT_ARRAY | VT_BYREF;
            let v = variant(&mut src, tag, ptr::addr_of_mut!(source) as usize);
            let out = variant(&mut dst, tag, ptr::addr_of_mut!(target) as usize);
            array_data(source).cast::<f64>().write_unaligned(17.25);
            let existing = target;
            let data = array_data(existing);
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 20];
            let p = wire.as_mut_ptr().cast::<u8>();
            assert_eq!(VARIANT_UserSize(&FLAGS, 0, v), 152);
            assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p.add(152));
            assert_eq!(p.add(16).cast::<[u32; 2]>().read_unaligned(), [0x6000, 4]);
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p.add(152));
            assert_eq!(pointer(out), ptr::addr_of_mut!(target).cast::<u8>());
            assert_eq!((target, array_data(target)), (existing, data));
            assert_eq!(data.cast::<f64>().read_unaligned(), 17.25);
            let mut vt = 0;
            assert_eq!(SafeArrayGetVartype(target, &mut vt), 0);
            assert_eq!(vt, VT_R8);
            // A size change cannot replace storage supplied by the caller.
            for offset in [24, 32, 40] {
                p.add(28 + offset).cast::<u32>().write_unaligned(9);
            }
            p.cast::<u32>().write_unaligned(18);
            assert_eq!(
                ndr_user_marshal(
                    NdrAutomationType::Variant,
                    2,
                    &FLAGS,
                    p as usize,
                    p as usize + std::mem::size_of_val(&wire),
                    out as usize
                ),
                Err(BAD_CALLEE)
            );
            assert_eq!((target, array_data(target)), (existing, data));
            assert_eq!(data.cast::<f64>().read_unaligned(), 17.25);
            for array in [source, target] {
                let flags = array.add(2).cast::<u16>();
                flags.write_unaligned(flags.read_unaligned() & !FADF_STATIC);
                assert_eq!(SafeArrayDestroy(array), 0);
            }
        }
    }

    #[test]
    fn array_bstr_and_variant_cells_deep_copy_and_roll_back() {
        unsafe {
            for vt in [VT_BSTR, VT_VARIANT] {
                let mut src = SafeArrayCreateVector(vt, -1, 3);
                assert!(!src.is_null());
                let data = array_data(src);
                let text = SysAllocStringByteLen(b"a\0\0\0b\0".as_ptr(), 6);
                let (expected, bad_offset, width) = if vt == VT_BSTR {
                    data.add(8)
                        .cast::<*mut u16>()
                        .write_unaligned(SysAllocStringLen(ptr::null(), 0));
                    data.add(16).cast::<*mut u16>().write_unaligned(text);
                    (86, 76, 4)
                } else {
                    data.cast::<u16>().write_unaligned(VT_R8);
                    data.add(8).cast::<f64>().write_unaligned(1.25);
                    data.add(24).cast::<u16>().write_unaligned(VT_BSTR);
                    data.add(32).cast::<*mut u16>().write_unaligned(text);
                    data.add(48).cast::<u16>().write_unaligned(VT_I2);
                    data.add(56).cast::<i16>().write_unaligned(-99);
                    (150, 144, 16)
                };
                let mut wire = [0xcccc_cccc_cccc_ccccu64; 22];
                let p = wire.as_mut_ptr().cast::<u8>();
                assert_eq!(LPSAFEARRAY_UserSize(&FLAGS, 0, &src), expected as u32);
                assert_eq!(LPSAFEARRAY_UserMarshal(&FLAGS, p, &src), p.add(expected));
                assert_eq!(p.add(12).cast::<u32>().read_unaligned(), width);
                let mut result = null_mut();
                assert_eq!(
                    LPSAFEARRAY_UserUnmarshal(&FLAGS, p, &mut result),
                    p.add(expected)
                );
                let copied = array_data(result);
                let s = if vt == VT_BSTR {
                    assert!(copied.cast::<*mut u16>().read_unaligned().is_null());
                    let empty = copied.add(8).cast::<*mut u16>().read_unaligned();
                    assert!(!empty.is_null());
                    assert_eq!(SysStringLen(empty), 0);
                    copied.add(16).cast::<*mut u16>().read_unaligned()
                } else {
                    assert_eq!(copied.add(8).cast::<f64>().read_unaligned(), 1.25);
                    assert_eq!(copied.add(56).cast::<i16>().read_unaligned(), -99);
                    copied.add(32).cast::<*mut u16>().read_unaligned()
                };
                assert_ne!(s, text);
                LPSAFEARRAY_UserFree(&FLAGS, &mut src);
                assert!(src.is_null());
                // Corrupt only the last cell, after prior cells allocated.
                p.add(bad_offset).cast::<u32>().write_unaligned(0xffff_ffff);
                assert_eq!(LPSAFEARRAY_UserUnmarshal(&FLAGS, p, &mut result), p);
                assert_eq!(array_data(result), copied);
                assert_eq!(s.cast::<[u16; 3]>().read_unaligned(), [97, 0, 98]);
                LPSAFEARRAY_UserFree(&FLAGS, &mut result);
                assert!(result.is_null());
            }
        }
    }

    #[test]
    fn array_without_vartype_and_corrupt_size_fields() {
        unsafe {
            let mut source: *mut u8 = null_mut();
            assert_eq!(SafeArrayAllocDescriptor(1, &mut source), 0);
            source.add(4).cast::<u32>().write_unaligned(8);
            source.add(24).cast::<[i32; 2]>().write_unaligned([1, -3]);
            assert_eq!(SafeArrayAllocData(source), 0);
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 10];
            let p = wire.as_mut_ptr().cast::<u8>();
            array_data(source)
                .cast::<u64>()
                .write_unaligned(0x1234_5678_ffff_eeee);
            assert_eq!(LPSAFEARRAY_UserSize(&FLAGS, 0, &source), 56);
            assert_eq!(LPSAFEARRAY_UserMarshal(&FLAGS, p, &source), p.add(56));
            assert_eq!(p.add(16).cast::<[u32; 2]>().read_unaligned(), [0, 20]);
            assert_eq!(p.add(44).cast::<u32>().read_unaligned(), 0xcccc_cccc);
            let mut target = null_mut();
            assert_eq!(LPSAFEARRAY_UserUnmarshal(&FLAGS, p, &mut target), p.add(56));
            let mut vt = 0xffff;
            assert_eq!(
                SafeArrayGetVartype(target, &mut vt),
                crate::types::E_INVALIDARG
            );
            assert_eq!(
                array_data(target).cast::<u64>().read_unaligned(),
                0x1234_5678_ffff_eeee
            );
            let original = target;
            for (offset, corrupt) in [
                (4, 2),
                (12, 9),
                (20, VT_BSTR as u32),
                (24, 2),
                (28, 0),
                (32, u32::MAX),
                (40, 2),
            ] {
                let field = p.add(offset).cast::<u32>();
                let before = field.read_unaligned();
                field.write_unaligned(corrupt);
                assert_eq!(LPSAFEARRAY_UserUnmarshal(&FLAGS, p, &mut target), p);
                assert_eq!(target, original);
                field.write_unaligned(before);
            }
            LPSAFEARRAY_UserFree(&FLAGS, &mut source);
            LPSAFEARRAY_UserFree(&FLAGS, &mut target);
        }
    }

    #[test]
    fn owned_array_variant_and_null_interface_referents() {
        unsafe {
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 16];
            let p = wire.as_mut_ptr().cast::<u8>();
            for vt in [VT_ARRAY | VT_UI1, VT_DISPATCH, VT_UNKNOWN] {
                for byref in [false, true] {
                    let mut src = [0; 26];
                    let mut dst = [0; 26];
                    let mut payload = if vt & VT_ARRAY != 0 {
                        SafeArrayCreateVector(VT_UI1, -8, 3)
                    } else {
                        null_mut()
                    };
                    if !payload.is_null() {
                        array_data(payload)
                            .cast::<[u8; 3]>()
                            .write_unaligned([1, 4, 9]);
                    }
                    let expected = 24 + 4 * byref as usize + if payload.is_null() { 0 } else { 47 };
                    let bits = if byref {
                        ptr::addr_of_mut!(payload) as usize
                    } else {
                        payload as usize
                    };
                    let tag = if byref { vt | VT_BYREF } else { vt };
                    let v = variant(&mut src, tag, bits);
                    let out = variant(&mut dst, VT_EMPTY, 0);
                    assert_eq!(VARIANT_UserSize(&FLAGS, 0, v), expected as u32);
                    assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p.add(expected));
                    assert_eq!(
                        p.add(if byref { 24 } else { 20 })
                            .cast::<u32>()
                            .read_unaligned(),
                        u32::from(!payload.is_null())
                    );
                    assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p.add(expected));
                    assert_eq!(out.cast::<u16>().read_unaligned(), tag);
                    let received = if byref {
                        let slot = pointer(out);
                        assert_eq!(crate::heap::size(slot.cast()), Some(8));
                        slot.cast::<*mut u8>().read_unaligned()
                    } else {
                        pointer(out)
                    };
                    if vt & VT_ARRAY != 0 {
                        assert_ne!(received, payload);
                        assert_eq!(SafeArrayDestroy(payload), 0);
                        assert_eq!(
                            array_data(received).cast::<[u8; 3]>().read_unaligned(),
                            [1, 4, 9]
                        );
                    } else {
                        assert!(received.is_null());
                        p.add(expected - 4).cast::<u32>().write_unaligned(1);
                        assert_eq!(
                            ndr_user_marshal(
                                NdrAutomationType::Variant,
                                2,
                                &FLAGS,
                                p as usize,
                                p as usize + std::mem::size_of_val(&wire),
                                out as usize
                            ),
                            Err(INVALID_BOUND)
                        );
                    }
                    VARIANT_UserFree(&FLAGS, out);
                    assert_eq!(out.cast::<u16>().read_unaligned(), VT_EMPTY);
                }
            }
        }
    }

    #[test]
    fn unsupported_variant_cell_ownership_and_records_are_explicit() {
        assert_eq!(Value::for_vt(VT_VARIANT, false).err(), Some(CANNOT_SUPPORT));
        assert_eq!(Value::for_vt(VT_CLSID, false).err(), Some(CANNOT_SUPPORT));
        assert_eq!(
            Value::for_vt(VT_I4 | VT_BYREF, true).err(),
            Some(CANNOT_SUPPORT)
        );
        assert_eq!(
            Cell::classify(0, FADF_RECORD, 32, None).err(),
            Some(CANNOT_SUPPORT)
        );
        assert_eq!(
            Cell::classify(VT_DECIMAL, FADF_HAVEVARTYPE, 16, None).err(),
            Some(CANNOT_SUPPORT)
        );
        assert_eq!(
            Cell::classify(VT_UNKNOWN, FADF_HAVEVARTYPE | FADF_DISPATCH, 8, None).err(),
            Some(BAD_STUB)
        );
    }

    #[test]
    fn malformed_variants_do_not_modify_wire_or_destination() {
        unsafe {
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 12];
            let p = wire.as_mut_ptr().cast::<u8>();
            let mut src = [0; 26];
            let mut dst = [0; 26];
            let out = variant(&mut dst, VT_I4, 17);
            for (tag, bits) in [
                (VT_RECORD, 0),
                (VT_UNKNOWN, 1),
                (VT_I4 | VT_BYREF, 0),
                (VT_VECTOR | VT_I4, 0),
                (VT_I8 | VT_BYREF, usize::MAX),
            ] {
                let v = variant(&mut src, tag, bits);
                assert_eq!(VARIANT_UserSize(&FLAGS, 17, v), 17);
                assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p);
                assert_eq!(wire, [0xcccc_cccc_cccc_cccc; 12]);
            }
            let cycle = variant(&mut src, VT_VARIANT | VT_BYREF, 0);
            cycle.add(8).cast::<*mut u8>().write_unaligned(cycle);
            assert_eq!(VARIANT_UserMarshal(&FLAGS, p, cycle), p);
            assert_eq!(wire, [0xcccc_cccc_cccc_cccc; 12]);
            let v = variant(&mut src, VT_I8, 123);
            assert_eq!(VARIANT_UserSize(&FLAGS, u32::MAX - 5, v), u32::MAX - 5);
            assert_eq!(
                LPSAFEARRAY_UserSize(&FLAGS, u32::MAX - 1, &null_mut()),
                u32::MAX - 1
            );
            assert_eq!(VARIANT_UserMarshal(&FLAGS, p, v), p.add(32));
            for (offset, invalid) in [(0, 3), (0, 5), (0, u32::MAX), (4, 1), (16, 0)] {
                let field = p.add(offset).cast::<u32>();
                let original = field.read_unaligned();
                field.write_unaligned(invalid);
                assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, out), p);
                assert_eq!(out.cast::<u16>().read_unaligned(), VT_I4);
                assert_eq!(out.add(8).cast::<i32>().read_unaligned(), 17);
                field.write_unaligned(original);
            }
            assert_eq!(VARIANT_UserMarshal(&FLAGS, null_mut(), v), null_mut());
            assert_eq!(LPSAFEARRAY_UserMarshal(&FLAGS, p, ptr::null()), p);
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, p, null_mut()), p);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(&FLAGS, p, null_mut()), p);
        }
    }

    #[test]
    fn marshalers_respect_rpc_message_and_page_boundaries() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        unsafe {
            let mut src = [0; 26];
            let mut dst = [0; 26];
            let v = variant(&mut src, VT_UI4, 0x1234_5678);
            let out = variant(&mut dst, VT_EMPTY, 0);
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 5];
            let p = wire.as_mut_ptr().cast::<u8>();
            // Win64 USER_MARSHAL_CB, MIDL_STUB_MESSAGE and RPC_MESSAGE.
            let mut callback = [0u64; 6];
            let mut stub = [0u64; 40];
            let mut message = [0u64; 10];
            message[2] = p as u64;
            message[3] = 23;
            stub[0] = message.as_mut_ptr() as u64;
            stub[1] = p as u64;
            callback[0] = 0x0010_0002;
            callback[1] = stub.as_mut_ptr() as u64;
            callback[3] = 0x0000_0001_5553_5243;
            let flags = callback.as_ptr().cast::<u32>();
            assert_eq!(VARIANT_UserMarshal(flags, p, v), p);
            assert_eq!(wire, [0xcccc_cccc_cccc_cccc; 5]);
            message[3] = 24;
            assert_eq!(VARIANT_UserMarshal(flags, p, v), p.add(24));
            callback[3] = 0x0000_0002_5553_5243;
            message[3] = 23;
            assert_eq!(VARIANT_UserUnmarshal(flags, p, out), p);
            assert_eq!(out.cast::<u16>().read_unaligned(), VT_EMPTY);
            message[3] = 24;
            assert_eq!(VARIANT_UserUnmarshal(flags, p, out), p.add(24));
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 0x1234_5678);
            assert_eq!((callback[3], message[3]), (0x0000_0002_5553_5243, 24));

            let pages = VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let end = pages.cast::<u8>().add(0x4000);
            let mut old = 0;
            assert_ne!(
                VirtualProtect(end.cast(), 0x4000, PAGE_NOACCESS, &mut old),
                0
            );
            let short = end.sub(8);
            short.cast::<u64>().write_unaligned(1);
            let mut array = SafeArrayCreateVector(VT_I4, 1, 1);
            let original = array;
            assert_eq!(VARIANT_UserMarshal(&FLAGS, short, v), short);
            assert_eq!(VARIANT_UserUnmarshal(&FLAGS, short, out), short);
            assert_eq!(LPSAFEARRAY_UserMarshal(&FLAGS, short, &array), short);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(&FLAGS, short, &mut array), short);
            assert_eq!(short.cast::<u64>().read_unaligned(), 1);
            assert_eq!(array, original);
            assert_eq!(SafeArrayDestroy(array), 0);
            assert_ne!(VirtualFree(pages, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn ndr_automation_enforces_logical_and_heap_bounds_before_access() {
        unsafe {
            let mut wire = [0xcccc_cccc_cccc_ccccu64; 5];
            let p = wire.as_mut_ptr().cast::<u8>();
            let mut src = [0; 26];
            let mut dst = [0; 26];
            let v = variant(&mut src, VT_UI4, 123);
            let out = variant(&mut dst, VT_UI4, 9);
            let variant_cb = |op, start, limit, memory| {
                ndr_user_marshal(NdrAutomationType::Variant, op, &FLAGS, start, limit, memory)
            };
            assert_eq!(variant_cb(0, 1, 31, v as usize), Err(INVALID_BOUND));
            assert_eq!(variant_cb(0, 1, 32, v as usize), Ok(32));
            let start = p.add(1) as usize;
            let end = p.add(32) as usize;
            assert_eq!(
                variant_cb(1, start, end - 1, v as usize),
                Err(INVALID_BOUND)
            );
            assert_eq!(wire, [0xcccc_cccc_cccc_cccc; 5]);
            assert_eq!(variant_cb(1, start, end, v as usize), Ok(end));
            assert_eq!(
                variant_cb(2, start, end - 1, out as usize),
                Err(INVALID_BOUND)
            );
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 9);
            assert_eq!(variant_cb(2, start, end, out as usize), Ok(end));
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 123);
            let short = CoTaskMemAlloc(23).cast::<u8>();
            assert!(!short.is_null());
            ptr::write_bytes(short, 0, 23);
            assert_eq!(variant_cb(0, 0, 32, short as usize), Err(INVALID_BOUND));
            assert_eq!(
                variant_cb(2, start, end, short as usize),
                Err(INVALID_BOUND)
            );
            assert_eq!(short.cast::<[u8; 23]>().read_unaligned(), [0; 23]);
            CoTaskMemFree(short.cast());
            let slot = CoTaskMemAlloc(7).cast::<*mut u8>();
            assert!(!slot.is_null());
            assert_eq!(
                ndr_user_marshal(
                    NdrAutomationType::SafeArray,
                    2,
                    &FLAGS,
                    start,
                    end,
                    slot as usize
                ),
                Err(INVALID_BOUND)
            );
            CoTaskMemFree(slot.cast());
        }
    }

    #[test]
    fn release_can_reenter_the_callers_variant() {
        use crate::com::register_vtable_once;
        use std::sync::OnceLock;
        unsafe extern "win64" fn release(object: *mut usize) -> u32 {
            let destination = object.add(1).read_unaligned() as *mut u8;
            let seen = destination.cast::<u16>().read_unaligned();
            object.add(2).write_unaligned(seen as usize);
            destination.cast::<u16>().write_unaligned(VT_UI4);
            destination.add(8).cast::<u32>().write_unaligned(73);
            0
        }
        unsafe {
            static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let table = register_vtable_once(&VTABLE, || [0, 0, release as *const () as usize]);
            for vt in [
                VT_UNKNOWN,
                VT_UNKNOWN | VT_BYREF,
                VT_VARIANT | VT_BYREF,
                VT_ARRAY | VT_UNKNOWN,
            ] {
                let mut dst = [0; 26];
                let v = variant(&mut dst, vt, 0);
                let mut object = [table as usize, v as usize, usize::MAX];
                let ptr = object.as_mut_ptr().cast::<u8>();
                let payload = match vt {
                    VT_UNKNOWN => ptr,
                    t if t & VT_ARRAY != 0 => {
                        let array = SafeArrayCreateVector(VT_UNKNOWN, 0, 1);
                        array_data(array).cast::<*mut u8>().write_unaligned(ptr);
                        array
                    }
                    t if t & VT_TYPEMASK == VT_VARIANT => {
                        let nested = CoTaskMemAlloc(24).cast::<u8>();
                        VariantInit(nested);
                        nested.cast::<u16>().write_unaligned(VT_UNKNOWN);
                        nested.add(8).cast::<*mut u8>().write_unaligned(ptr);
                        nested
                    }
                    _ => {
                        let slot = CoTaskMemAlloc(8).cast::<*mut u8>();
                        slot.write_unaligned(ptr);
                        slot.cast()
                    }
                };
                v.add(8).cast::<*mut u8>().write_unaligned(payload);
                VARIANT_UserFree(&FLAGS, v);
                assert_eq!(object[2], VT_EMPTY as usize);
                assert_eq!(v.cast::<u16>().read_unaligned(), VT_UI4);
                assert_eq!(v.add(8).cast::<u32>().read_unaligned(), 73);
                assert_eq!(VariantClear(v), 0);
            }
        }
    }

    #[test]
    fn spy_prefixed_task_allocations_and_reentrant_output_changes_are_respected() {
        use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj};
        use crate::misc::ole32::marshal::{SNB_UserFree, SNB_UserUnmarshal};
        use crate::misc::rpcrt4::{NdrOleAllocate, NdrOleFree};
        use std::sync::{
            atomic::{AtomicUsize, Ordering::Relaxed},
            OnceLock,
        };

        #[derive(Default)]
        struct Spy {
            change: AtomicUsize,
            allocated: AtomicUsize,
            freed: AtomicUsize,
            unexpected: AtomicUsize,
        }
        type Object = ComObj<Spy>;
        unsafe extern "win64" fn query(
            this: *mut Object,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32 {
            qi_helper(
                this,
                iid,
                out,
                &[guid("0000001d-0000-0000-c000-000000000046")],
            )
        }
        unsafe extern "win64" fn pre_alloc(_: *mut Object, bytes: usize) -> usize {
            bytes.saturating_add(16)
        }
        unsafe extern "win64" fn post_alloc(this: *mut Object, block: *mut u8) -> *mut u8 {
            let spy = Object::inner(this);
            let change = spy.change.swap(0, Relaxed) as *mut u32;
            if !change.is_null() {
                change.write_unaligned(23);
            }
            if block.is_null() {
                return block;
            }
            spy.allocated.fetch_add(1, Relaxed);
            block.add(16)
        }
        unsafe extern "win64" fn pre_free(_: *mut Object, block: *mut u8, tracked: i32) -> *mut u8 {
            if tracked != 0 {
                block.sub(16)
            } else {
                block
            }
        }
        unsafe extern "win64" fn post_free(this: *mut Object, tracked: i32) {
            if tracked != 0 {
                Object::inner(this).freed.fetch_add(1, Relaxed);
            }
        }
        unsafe extern "win64" fn unexpected(this: *mut Object) -> usize {
            Object::inner(this).unexpected.fetch_add(1, Relaxed);
            0
        }
        static TABLE: OnceLock<[usize; 15]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut v = [unexpected as *const () as usize; 15];
            v[..7].copy_from_slice(&[
                query as *const () as usize,
                com_add_ref::<Spy> as *const () as usize,
                com_release::<Spy> as *const () as usize,
                pre_alloc as *const () as usize,
                post_alloc as *const () as usize,
                pre_free as *const () as usize,
                post_free as *const () as usize,
            ]);
            v
        });
        unsafe {
            let object = Object::new(table, Spy::default());
            let spy = Object::inner(object);
            let mut scalar = 42u32;
            let mut source = [0; 26];
            let mut target = [0; 26];
            let src = variant(
                &mut source,
                VT_UI4 | VT_BYREF,
                ptr::addr_of_mut!(scalar) as usize,
            );
            let dst = variant(&mut target, VT_UI4, 9);
            let mut wire = [0u64; 4];
            let p = wire.as_mut_ptr().cast::<u8>();
            assert_eq!(VARIANT_UserMarshal(&FLAGS, p, src), p.add(28));
            let mut cb = [0u64; 6];
            let mut stub = [0u64; 40];
            let mut message = [0u64; 10];
            message[2] = p as u64;
            message[3] = 28;
            stub[0] = message.as_mut_ptr() as u64;
            stub[1] = p as u64;
            stub[15] = NdrOleAllocate as *const () as u64;
            stub[16] = NdrOleFree as *const () as u64;
            cb[0] = 0x0010_0002;
            cb[1] = stub.as_mut_ptr() as u64;
            cb[3] = 0x0000_0002_5553_5243;
            let flags = cb.as_ptr().cast::<u32>();
            assert_eq!(malloc::CoRegisterMallocSpy(object.cast()), 0);
            let receive = || {
                ndr_user_marshal(
                    NdrAutomationType::Variant,
                    2,
                    flags,
                    p as usize,
                    p as usize + 28,
                    dst as usize,
                )
            };
            // During PostAlloc, reduce the active RPC window. Then change
            // the destination. Both attempts must release the temporary.
            spy.change
                .store(message.as_mut_ptr().add(3) as usize, Relaxed);
            assert_eq!(receive(), Err(INVALID_BOUND));
            assert_eq!(message[3], 23);
            assert_eq!(dst.add(8).cast::<u32>().read_unaligned(), 9);
            message[3] = 28;
            spy.change.store(dst.add(8) as usize, Relaxed);
            assert_eq!(receive(), Err(BAD_STUB));
            assert_eq!(dst.add(8).cast::<u32>().read_unaligned(), 23);
            assert_eq!(VARIANT_UserUnmarshal(flags, p, dst), p.add(28));
            assert_eq!(malloc::extent(pointer(dst).cast()), Some(4));
            assert_eq!(check(pointer(dst), 5, false), Err(INVALID_BOUND));
            assert_eq!(pointer(dst).cast::<u32>().read_unaligned(), 42);
            VARIANT_UserFree(flags, dst);
            let mut list = null_mut();
            p.cast::<[u32; 7]>().write_unaligned([
                8,
                1,
                8,
                0x0042_0041,
                0x0044_0043,
                0x0046_0045,
                71,
            ]);
            spy.change
                .store(message.as_mut_ptr().add(3) as usize, Relaxed);
            assert_eq!(SNB_UserUnmarshal(flags, p, &mut list), p);
            assert_eq!(message[3], 23);
            assert!(list.is_null());
            p.cast::<[u32; 4]>().write_unaligned([2, 1, 2, 65]);
            message[3] = 16;
            spy.change
                .store(stub.as_mut_ptr().add(16) as usize, Relaxed);
            assert_eq!(SNB_UserUnmarshal(flags, p, &mut list), p);
            assert!(list.is_null());
            assert_eq!(stub[16] as u32, 23);
            stub.as_mut_ptr()
                .add(16)
                .write_unaligned(NdrOleFree as *const () as u64);
            assert_eq!(SNB_UserUnmarshal(flags, p, &mut list), p.add(16));
            assert_eq!(malloc::extent(list.cast()), Some(20));
            assert_eq!(list.read_unaligned().read_unaligned(), 65);
            SNB_UserFree(flags, &mut list);
            assert!(list.is_null());
            assert_eq!(message[3], 16);
            assert_eq!(malloc::CoRevokeMallocSpy(), 0);
            assert_eq!(spy.allocated.load(Relaxed), 6);
            assert_eq!(spy.freed.load(Relaxed), 6);
            assert_eq!(spy.unexpected.load(Relaxed), 0);
            assert_eq!(com_call_release(object.cast()), 0);
        }
    }

    #[test]
    fn interface_variant_rolls_back_a_claim_after_bad_clsize() {
        use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let mut object = memory_stream(&[4, 5, 6]);
            assert!(!object.is_null());
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            for byref in [false, true] {
                let ty = VT_UNKNOWN | if byref { VT_BYREF } else { 0 };
                let bits = if byref {
                    ptr::addr_of_mut!(object) as usize
                } else {
                    object as usize
                };
                let mut input = [0; 26];
                let mut output = [0; 26];
                let src = variant(&mut input, ty, bits);
                let dst = variant(&mut output, VT_I4, 91);
                let mut wire = [0xcccc_cccc_cccc_ccccu64; 14];
                let p = wire.as_mut_ptr().cast::<u8>();
                let bytes = if byref { 104 } else { 100 };
                assert_eq!(VARIANT_UserSize(flags, 0, src), bytes as u32);
                assert_eq!(VARIANT_UserMarshal(flags, p, src), p.add(bytes));
                let id = p.add(bytes - 80).cast::<u32>();
                assert_eq!(id.read_unaligned(), 1);
                assert_eq!(id.add(1).read_unaligned(), 68);
                assert_eq!(id.add(2).read_unaligned(), 68);
                assert_eq!(id.add(3).read_unaligned(), 0x574f_454d);
                p.cast::<u32>().write_unaligned(14);
                assert_eq!(VARIANT_UserUnmarshal(flags, p, dst), p);
                assert_eq!(dst.cast::<u16>().read_unaligned(), VT_I4);
                assert_eq!(dst.add(8).cast::<u32>().read_unaligned(), 91);
                p.cast::<u32>().write_unaligned(13);
                assert_eq!(VARIANT_UserUnmarshal(flags, p, dst), p.add(bytes));
                let cell = if byref { pointer(dst) } else { dst.add(8) };
                assert_eq!(cell.cast::<*mut c_void>().read_unaligned(), object);
                assert_eq!(VARIANT_UserUnmarshal(flags, p, dst), p);
                VARIANT_UserFree(flags, dst);
                assert_eq!(dst.cast::<u16>().read_unaligned(), VT_EMPTY);
            }
            assert_eq!(com_call_release(object), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn safearray_interface_iid_and_atomic_multi_packet_rollback() {
        use crate::com::com_call_add_ref;
        use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let object = memory_stream(&[1, 2, 3]);
            let mut source = SafeArrayCreateVector(VT_UNKNOWN, -2, 3);
            let data = array_data(source).cast::<*mut c_void>();
            assert_eq!(com_call_add_ref(object), 2);
            data.write_unaligned(object);
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            let mut wire = [0xcccc_ccccu32; 57];
            let p = wire.as_mut_ptr().cast::<u8>();
            // A failed later cell must release the first reservation.
            data.add(2).write_unaligned(1usize as *mut c_void);
            assert_eq!(LPSAFEARRAY_UserMarshal(flags, p, &source), p);
            assert_eq!(wire, [0xcccc_cccc; 57]);
            assert_eq!(com_call_add_ref(object), 3);
            data.add(2).write_unaligned(object);
            assert_eq!(LPSAFEARRAY_UserSize(flags, 0, &source), 224);
            assert_eq!(LPSAFEARRAY_UserMarshal(flags, p, &source), p.add(224));
            assert_eq!(wire[5], (VT_UNKNOWN | VT_RESERVED) as u32);
            assert_eq!(p.add(32).cast::<Guid>().read_unaligned(), IID_IUnknown);
            assert_eq!(
                (wire[15], wire[35], wire[36], wire[56]),
                (1, 0, 1, 0xcccc_cccc)
            );
            let mut target = null_mut();
            p.add(152).cast::<u32>().write_unaligned(67);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(flags, p, &mut target), p);
            assert!(target.is_null());
            assert_eq!(com_call_add_ref(object), 6);
            assert_eq!(com_call_release(object), 5);
            p.add(152).cast::<u32>().write_unaligned(68);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(flags, p, &mut target), p.add(224));
            assert_eq!(safearray_get_hidden_guid(target), IID_IUnknown.to_bytes());
            assert_eq!(
                array_data(target)
                    .cast::<[*mut c_void; 3]>()
                    .read_unaligned(),
                [object, null_mut(), object]
            );
            LPSAFEARRAY_UserFree(flags, &mut source);
            LPSAFEARRAY_UserFree(flags, &mut target);
            assert_eq!(com_call_release(object), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn safearray_custom_iid_must_match_each_checked_local_interface() {
        use crate::com::{com_call_add_ref, com_call_slot, IID_IStream};
        use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let stream = memory_stream(&[2, 3, 5, 7]);
            let mut source = SafeArrayCreateVector(VT_UNKNOWN, -8, 1);
            assert!(!source.is_null() && !stream.is_null());
            let flags = [3u32; 8];
            let flags = flags.as_ptr();
            let mut wire = [0xcccc_ccccu32; 36];
            let p = wire.as_mut_ptr().cast::<u8>();
            let mut target = null_mut();
            assert_eq!(SafeArraySetIID(source, Guid::ZERO.to_bytes().as_ptr()), 0);
            assert_eq!(LPSAFEARRAY_UserSize(flags, 0, &source), 0);
            assert_eq!(SafeArraySetIID(source, IID_IStream.to_bytes().as_ptr()), 0);
            assert_eq!(com_call_add_ref(stream), 2);
            array_data(source)
                .cast::<*mut c_void>()
                .write_unaligned(stream);
            assert_eq!(LPSAFEARRAY_UserSize(flags, 0, &source), 140);
            assert_eq!(LPSAFEARRAY_UserMarshal(flags, p, &source), p.add(140));
            assert_eq!(wire[35], 0xcccc_cccc);
            let header_iid = p.add(32).cast::<Guid>();
            let packet_iid = p.add(80).cast::<Guid>();
            assert_eq!(header_iid.read_unaligned(), IID_IStream);
            assert_eq!(packet_iid.read_unaligned(), IID_IStream);
            LPSAFEARRAY_UserFree(flags, &mut source);
            assert!(source.is_null());
            // Altering the array IID alone or altering it together with
            // the nested OBJREF must not consume the outstanding packet.
            header_iid.write_unaligned(IID_IUnknown);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(flags, p, &mut target), p);
            assert!(target.is_null());
            packet_iid.write_unaligned(IID_IUnknown);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(flags, p, &mut target), p);
            assert!(target.is_null());
            header_iid.write_unaligned(IID_IStream);
            packet_iid.write_unaligned(IID_IStream);
            assert_eq!(com_call_release(stream), 1);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(flags, p, &mut target), p.add(140));
            let mut result_iid = [0u8; 16];
            assert_eq!(SafeArrayGetIID(target, result_iid.as_mut_ptr()), 0);
            assert_eq!(result_iid, IID_IStream.to_bytes());
            let mut vt = 0;
            assert_eq!(SafeArrayGetVartype(target, &mut vt), 0);
            assert_eq!(vt, VT_UNKNOWN);
            let received = array_data(target).cast::<*mut c_void>().read_unaligned();
            assert_eq!(received, stream);
            let mut bytes = [0u8; 4];
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    received,
                    3,
                    bytes.as_mut_ptr() as u64,
                    4,
                    ptr::addr_of_mut!(got) as u64
                ),
                0
            );
            assert_eq!((bytes, got), ([2, 3, 5, 7], 4));
            assert_eq!(com_call_add_ref(received), 2);
            LPSAFEARRAY_UserFree(flags, &mut target);
            assert!(target.is_null());
            assert_eq!(com_call_release(received), 0);
            let dispatch = SafeArrayCreateVector(VT_DISPATCH, 0, 1);
            assert_eq!(
                SafeArraySetIID(dispatch, IID_IStream.to_bytes().as_ptr()),
                0
            );
            assert_eq!(LPSAFEARRAY_UserSize(flags, 0, &dispatch), 0);
            assert_eq!(SafeArrayDestroy(dispatch), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn safearray_explicit_interface_vartype_has_no_embedded_guid() {
        use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            for (vt, feature) in [(VT_UNKNOWN, FADF_UNKNOWN), (VT_DISPATCH, FADF_DISPATCH)] {
                let mut source = SafeArrayCreateVector(vt, 0, 1);
                assert!(!source.is_null());
                let features = FADF_HAVEVARTYPE | feature;
                source.add(2).cast::<u16>().write_unaligned(features);
                safearray_set_hidden_u32(source, vt as u32);
                let stream = if vt == VT_UNKNOWN {
                    memory_stream(&[9])
                } else {
                    null_mut()
                };
                array_data(source)
                    .cast::<*mut c_void>()
                    .write_unaligned(stream);
                let mut target = null_mut();
                let mut wire = [0xcccc_ccccu32; 32];
                let p = wire.as_mut_ptr().cast::<u8>();
                let flags = [3u32; 8];
                let flags = flags.as_ptr();
                let bytes = if stream.is_null() { 48 } else { 124 };
                assert_eq!(LPSAFEARRAY_UserSize(flags, 0, &source), bytes as u32);
                assert_eq!(LPSAFEARRAY_UserMarshal(flags, p, &source), p.add(bytes));
                assert_eq!(wire[5], vt as u32);
                assert_eq!(wire[4], (vt as u32) << 16);
                assert_eq!(wire[8], 1);
                assert_eq!(wire[bytes / 4], 0xcccc_cccc);
                LPSAFEARRAY_UserFree(flags, &mut source);
                assert_eq!(
                    LPSAFEARRAY_UserUnmarshal(flags, p, &mut target),
                    p.add(bytes)
                );
                assert_eq!(target.add(2).cast::<u16>().read_unaligned(), features);
                let mut received_vt = 0;
                assert_eq!(SafeArrayGetVartype(target, &mut received_vt), 0);
                assert_eq!(received_vt, vt);
                assert_eq!(
                    array_data(target).cast::<*mut c_void>().read_unaligned(),
                    stream
                );
                LPSAFEARRAY_UserFree(flags, &mut target);
                assert!(target.is_null());
            }
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn local_dispatch_uses_requested_interface_not_controlling_unknown() {
        use crate::com::{com_call_qi, com_call_slot};
        use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let metadata = [0usize; 2];
            let mut info = null_mut();
            assert_eq!(
                CreateDispTypeInfo(metadata.as_ptr().cast(), 0x409, &mut info),
                0
            );
            let mut instance = [0usize; 1];
            let mut inner = null_mut();
            assert_eq!(
                CreateStdDispatch(null_mut(), instance.as_mut_ptr().cast(), info, &mut inner),
                0
            );
            com_call_release(info);
            let mut dispatch = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IDispatch, &mut dispatch), 0);
            assert_ne!(inner, dispatch);
            com_call_release(inner);

            let mut source = SafeArrayCreateVector(VT_DISPATCH, 1, 1);
            let mut target = null_mut();
            array_data(source)
                .cast::<*mut c_void>()
                .write_unaligned(dispatch);
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            let mut wire = [0u32; 35];
            let p = wire.as_mut_ptr().cast::<u8>();
            assert_eq!(LPSAFEARRAY_UserSize(flags, 0, &source), 140);
            assert_eq!(LPSAFEARRAY_UserMarshal(flags, p, &source), p.add(140));
            assert_eq!(p.add(32).cast::<Guid>().read_unaligned(), IID_IDispatch);
            LPSAFEARRAY_UserFree(flags, &mut source);
            assert_eq!(LPSAFEARRAY_UserUnmarshal(flags, p, &mut target), p.add(140));
            let actual = array_data(target).cast::<*mut c_void>().read_unaligned();
            assert_eq!(actual, dispatch);
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(actual, 3, ptr::addr_of_mut!(count) as u64, 0, 0),
                0
            );
            assert_eq!(count, 1);
            assert_eq!(LPSAFEARRAY_Size(flags, 0, &target, &IID_IDispatch), 140);
            assert_eq!(
                LPSAFEARRAY_Marshal(flags, p, &target, &IID_IDispatch),
                p.add(140)
            );
            LPSAFEARRAY_UserFree(flags, &mut target);
            assert_eq!(
                LPSAFEARRAY_Unmarshal(flags, p, &mut target, &IID_IDispatch),
                p.add(140)
            );
            assert_eq!(
                array_data(target).cast::<*mut c_void>().read_unaligned(),
                dispatch
            );
            LPSAFEARRAY_UserFree(flags, &mut target);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
