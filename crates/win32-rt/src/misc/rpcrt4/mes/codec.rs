//! NDR32 type serialization, [MS-RPCE] 2.2.6.1–3.
//! Wine 12.0-rc2 dlls/rpcrt4/ndr_es.c leaves the type entry points
//! unimplemented. The call shapes, pickling info and correlation formats
//! follow include/midles.h and tools/widl/{client,typegen}.c, Copyright
//! 2005-2006 Eric Kohl, 2005-2007 Robert Shearman / CodeWeavers,
//! LGPL-2.1-or-later. See also Microsoft Learn, Type Serialization.

use super::super::ndr::{
    convert::{convert_type, Format},
    full_pointer, usermarshal, xmit,
};
use super::*;
use stub::{
    complex, pointers, unions,
    values::{self, Kind},
};

// One common header per stream. Constructed types also carry their own
// eight-byte private header. Both fillers are ignored when decoding.
const COMMON: u64 = 0xcccc_cccc_0008_1001;
const PICKLING_VERSION: u32 = 0x3320_5054;
const CURSOR: usize = 8;
const LENGTH: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Primitive(u8),
    Pointer { full: bool, root: Option<usize> },
    Value(Kind),
    Complex(complex::Form),
    Union,
    Transmit,
    UserMarshal,
}

impl Form {
    unsafe fn parse(format: usize, robust: bool) -> MesResult<Self> {
        // Top-level array variance cannot refer to procedure stack slots.
        // The complex-array sentinel means use the inline element count.
        let fields = Format::new(format)?;
        let fixed_bound = |at| -> MesResult<bool> {
            let descriptor = fields.get::<u32>(at)?;
            Ok(descriptor == u32::MAX || descriptor as u8 == 0x40)
        };
        Ok(match fields.get::<u8>(0)? {
            fc @ 0x11..=0x14 => {
                fields.get::<[u8; 4]>(0)?;
                Self::Pointer {
                    full: fc == 0x14,
                    root: pointers::pickle_root_size(format)?,
                }
            }
            0x15 => Self::Value(Kind::SimpleStruct),
            0x17 => Self::Value(Kind::ConformantStruct),
            0x19 => Self::Value(Kind::ConformantVaryingStruct),
            // The record codec owns its deferred fields. A conformant
            // tail has no independent capacity in a direct typedef.
            0x1a if fields.get::<u16>(4)? == 0 => Self::Complex(complex::Form::Struct),
            0x1b => Self::Value(Kind::ConformantArray),
            0x1c if fixed_bound(if robust { 10 } else { 8 })? => Self::Value(Kind::ConformantVaryingArray),
            0x1d | 0x1e => Self::Value(Kind::FixedArray),
            0x1f if fixed_bound(8)? => Self::Value(Kind::VaryingArray),
            0x20 if fixed_bound(12)? => Self::Value(Kind::VaryingArray),
            0x21 if fixed_bound(4)? && fixed_bound(if robust { 10 } else { 8 })? => Self::Complex(complex::Form::Array),
            0x22 | 0x25 => Self::Value(Kind::ConformantString),
            0x26 | 0x29 => Self::Value(Kind::NonConformantString),
            0x2a => Self::Union,
            0x2d | 0x2e => Self::Transmit,
            0xb4 => Self::UserMarshal,
            _ => return Err(UNSUPPORTED),
        })
    }

    fn constructed(self) -> bool {
        !matches!(self, Self::Primitive(_))
    }
}

// Each top-level object is serialized in full. Its translation table
// must not suppress a referent in a later, independently framed object.
struct FullPointers(usize);

impl Drop for FullPointers {
    fn drop(&mut self) {
        full_pointer::destroy(self.0);
    }
}

// The temporary stub cannot retain a deferred check past this call,
// including on a malformed body or a failing conversion callback.
struct Correlation(usize);

impl Drop for Correlation {
    fn drop(&mut self) {
        // The stub points at the enclosing process() stack storage.
        unsafe {
            let _ = stub::correlation::free(self.0);
        }
    }
}

struct Object {
    form: Form,
    format: usize,
    address: usize,
}

impl Object {
    // A caller-supplied object has no separate capacity argument. Require
    // a declared bound for a direct string or conformant record. Pointer
    // referents can instead use the NDR allocator to obtain variable storage.
    unsafe fn check_storage(&self, stub: usize, write: bool) -> MesResult<()> {
        let bytes = match self.form {
            Form::Primitive(fc) => stub::scalar_layout(fc)?.1,
            Form::Pointer { .. } => size_of::<usize>(),
            Form::Value(kind) => values::output_size(stub, self.format, kind)?,
            Form::UserMarshal | Form::Transmit => read::<u16>(self.format, 4)? as usize,
            Form::Complex(complex::Form::Struct) => read::<u16>(self.format, 2)? as usize,
            // Arm and element sizes are checked by the corresponding codecs.
            Form::Complex(complex::Form::Array) | Form::Union => 1,
        };
        check_capacity(self.address, bytes.max(1))?;
        access(self.address, bytes.max(1), write)
    }

    // WIDL takes a pointer to the typedef in every generated *_Encode
    // routine. For a pointer typedef this adds one indirection relative
    // to NdrPointerMarshall, which takes the referent address itself.
    unsafe fn memory(&self) -> MesResult<usize> {
        match self.form {
            Form::Pointer { .. } => read(self.address, 0),
            _ => Ok(self.address),
        }
    }

    unsafe fn wire_size(&self, stub: usize) -> MesResult<usize> {
        let memory = self.memory()?;
        match self.form {
            Form::Primitive(fc) => return Ok(stub::scalar_layout(fc)?.0),
            Form::Pointer { .. } => pointers::buffer_size(stub, memory, self.format)?,
            Form::Value(kind) => values::buffer_size(kind, stub, memory, self.format)?,
            Form::Complex(form) => complex::buffer_size(form, stub, memory, self.format)?,
            Form::Union => unions::buffer_size(unions::Form::Encapsulated, stub, memory, self.format)?,
            Form::Transmit => xmit::buffer_size(stub, memory, self.format)?,
            Form::UserMarshal => usermarshal::buffer_size(stub, memory, self.format)?,
        }
        Ok(read::<u32>(stub, LENGTH)? as usize)
    }

    unsafe fn marshal(&self, stub: usize) -> MesResult<()> {
        let memory = self.memory()?;
        match self.form {
            Form::Primitive(fc) => return stub::simple(stub, memory, fc, true),
            Form::Pointer { .. } => pointers::marshal(stub, memory, self.format)?,
            Form::Value(kind) => values::marshal(kind, stub, memory, self.format)?,
            Form::Complex(form) => complex::marshal(form, stub, memory, self.format)?,
            Form::Union => unions::marshal(unions::Form::Encapsulated, stub, memory, self.format)?,
            Form::Transmit => xmit::marshal(stub, memory, self.format)?,
            Form::UserMarshal => usermarshal::marshal(stub, memory, self.format)?,
        };
        Ok(())
    }

    // This fresh stub's MemorySize starts at zero. For a client decoding
    // into a previously supplied referent, the page can extend beyond its
    // allocation. FC_POINTER_DEREF counts a separate slot before the data.
    unsafe fn check_destination(&self, mut native: usize) -> MesResult<()> {
        let mut target = self.memory()?;
        if matches!(self.form, Form::Pointer { .. }) && target != 0 && read::<u8>(self.format, 1)? & 0x10 != 0 {
            check_capacity(target, size_of::<usize>())?;
            native = native.checked_sub(size_of::<usize>()).ok_or(BAD)?;
            target = read(target, 0)?;
        }
        if target != 0 && native != 0 {
            check_capacity(target, native)?;
        }
        Ok(())
    }

    // Check the inner NDR length against the private header before
    // allocating a referent or writing any part of the caller's object.
    unsafe fn validate_body(&self, stub: usize, start: usize, size: usize) -> MesResult<usize> {
        let native = match self.form {
            Form::Primitive(fc) => return Ok(start + stub::scalar_layout(fc)?.0),
            Form::Pointer { root, .. } => {
                let total = pointers::memory_size(stub, self.format)?;
                if total == 0 {
                    0
                } else {
                    root.map_or(total, |n| n as u32)
                }
            }
            Form::Value(kind) => values::memory_size(kind, stub, self.format)?,
            Form::Complex(form) => complex::memory_size(form, stub, self.format)?,
            Form::Union => unions::memory_size(unions::Form::Encapsulated, stub, self.format)?,
            Form::Transmit => xmit::memory_size(stub, self.format)?,
            Form::UserMarshal => usermarshal::memory_size(stub, self.format)?,
        };
        let end = read::<usize>(stub, CURSOR)?;
        let used = end.checked_sub(start).ok_or(BAD)?;
        if used.checked_next_multiple_of(8) != Some(size) {
            return Err(BAD);
        }
        if matches!(self.form, Form::Complex(_) | Form::Union | Form::Pointer { .. }) {
            self.check_destination(native as usize)?;
        }
        Ok(end)
    }

    unsafe fn unmarshal(&self, stub: usize) -> MesResult<()> {
        let mut destination = self.address;
        let slot = (&mut destination as *mut usize) as usize;
        match self.form {
            Form::Primitive(fc) => return stub::simple(stub, self.address, fc, false),
            Form::Pointer { .. } => pointers::unmarshal(stub, self.address, self.format)?,
            Form::Value(kind) => values::unmarshal(kind, stub, slot, self.format, false)?,
            Form::Complex(form) => complex::unmarshal(form, stub, slot, self.format, false)?,
            Form::Union => unions::unmarshal(unions::Form::Encapsulated, stub, slot, self.format, false)?,
            Form::Transmit => xmit::unmarshal(stub, slot, self.format, false)?,
            Form::UserMarshal => usermarshal::unmarshal(stub, slot, self.format, false)?,
        };
        Ok(())
    }

    unsafe fn free(&self, stub: usize) -> MesResult<()> {
        let memory = self.memory()?;
        match self.form {
            Form::Primitive(_) => Err(UNSUPPORTED),
            Form::Pointer { .. } => {
                if memory != 0 {
                    access(memory, 1, false)?;
                }
                pointers::free(stub, memory, self.format)
            }
            Form::Value(kind) => values::free(kind, stub, memory, self.format),
            Form::Complex(form) => complex::free(form, stub, memory, self.format),
            Form::Union => unions::free(unions::Form::Encapsulated, stub, memory, self.format),
            Form::Transmit => xmit::free(stub, memory, self.format),
            Form::UserMarshal => usermarshal::free(stub, memory, self.format),
        }
    }
}

pub(super) fn scratch(bytes: usize) -> MesResult<Vec<u64>> {
    if bytes == 0 || bytes & 7 != 0 || bytes > LIMIT {
        return Err(INVALID_BOUND);
    }
    let mut words = Vec::new();
    words.try_reserve_exact(bytes / 8).map_err(|_| OUT_OF_MEMORY)?;
    words.resize(bytes / 8, 0);
    Ok(words)
}

unsafe fn point_at(stub: usize, rpc: usize, data: &mut [u64]) -> usize {
    let start = data.as_mut_ptr() as usize;
    let bytes = std::mem::size_of_val(data);
    // User routines can call NdrGetUserMarshalInfo. Expose the same
    // bounded body via RPC_MESSAGE as via MIDL_STUB_MESSAGE.
    set(rpc, 16, start);
    set(rpc, 24, bytes as u32);
    set(stub, CURSOR, [start, start, start + bytes]); // Buffer, BufferStart, BufferEnd
    set(stub, LENGTH, bytes as u32);
    start
}

unsafe fn next_body(stream: &mut Stream, form: Form) -> MesResult<Vec<u64>> {
    let mut header = [0u64; 1];
    if stream.message.byte_count == 0 {
        stream.take(&mut header)?;
        let bytes = header[0].to_le_bytes();
        if bytes[0] != 1 {
            return Err(WRONG_ES_VERSION);
        }
        // The common header itself is always little-endian. Per
        // [MS-RPCE] Appendix B note 57, Windows interprets every other
        // byte-order marker as big-endian for the following objects.
        if bytes[2..4] != [8, 0] {
            return Err(BAD);
        }
        stream.message.alien_data_rep = if bytes[1] == 0x10 { 0x10 } else { 0 };
    }
    let swap = stream.message.alien_data_rep == 0;
    let size = if form.constructed() {
        stream.take(&mut header)?;
        // Only the common header has fixed byte order. ObjectBufferLength
        // is a stream-order u32, including the trailing alignment padding.
        let length = header[0] as u32;
        (if swap { length.swap_bytes() } else { length }) as usize
    } else {
        8
    };
    if stream.message.style != INCREMENTAL && size > stream.message.size as usize {
        return Err(BAD);
    }
    let mut body = scratch(size)?;
    stream.take(&mut body)?;
    if let Form::Primitive(fc) = form {
        if swap {
            let mut bytes = body[0].to_le_bytes();
            bytes[..stub::scalar_layout(fc)?.0].reverse();
            body[0] = u64::from_le_bytes(bytes);
        }
    }
    Ok(body)
}

#[derive(Clone, Copy)]
enum Action {
    Size,
    Encode,
    Decode,
    Free,
}

enum Description {
    Simple(i16),
    Legacy(usize),
    Interpreted(usize, usize),
}

unsafe fn process(
    handle: usize,
    action: Action,
    description: Description,
    desc: usize,
    address: usize,
) -> MesResult<usize> {
    let operation = match action {
        Action::Size | Action::Encode => ENCODE,
        Action::Decode | Action::Free => DECODE,
    };
    with_handle(handle, operation, |stream| {
        if stream.procedure != ProcedureState::None {
            return Err(INVALID_ACTION);
        }
        let (form, format, robust) = match description {
            Description::Simple(size) => {
                // The final SHORT is a byte count, not an FC. Use unsigned
                // scalar operations to preserve all bits, including NaNs.
                let fc = match size {
                    1 => 1,
                    2 => 7,
                    4 => 9,
                    8 => 11,
                    _ => return Err(INVALID_ARG),
                };
                (Form::Primitive(fc), 0, false)
            }
            Description::Legacy(format) => (Form::parse(format, false)?, format, false),
            Description::Interpreted(info, format) => {
                let info = Format::new(info)?;
                let [version, flags] = info.get::<[u32; 2]>(0)?;
                if version != PICKLING_VERSION {
                    return Err(WRONG_STUB_VERSION);
                }
                // The interpreted WIDL profile has a two-byte /robust
                // extension on each correlation descriptor.
                if flags != 3 || info.get::<[usize; 3]>(8)? != [0; 3] {
                    return Err(UNSUPPORTED);
                }
                (Form::parse(format, true)?, format, true)
            }
        };
        let object = Object { form, format, address };
        // Work on a local stub, never publishing a stack RPC_MESSAGE
        // address or the address of a temporary NDR buffer to the handle.
        let mut rpc = [0u8; 80];
        let mut storage = [0u8; 400];
        let stub = storage.as_mut_ptr() as usize;
        let callbacks = if !form.constructed() && matches!(action, Action::Decode) {
            [0; 2] // NdrMesSimpleTypeDecode has no stub descriptor
        } else {
            let descriptor = Format::new(desc)?;
            if descriptor.get::<u32>(76)? > 0x50002 {
                return Err(WRONG_STUB_VERSION);
            }
            if form == Form::UserMarshal {
                descriptor.get::<usize>(104)?; // aUserMarshalQuadruple
            }
            stub::initialize(rpc.as_mut_ptr() as usize, stub, desc, Some(0))?;
            read::<[usize; 2]>(stub, 120)?
        };
        let _correlation = if robust {
            stub::correlation::initialize(stub, 0, 0, 0)?;
            Some(Correlation(stub))
        } else {
            None
        };
        object.check_storage(stub, matches!(action, Action::Decode))?;
        let _table = if matches!(form, Form::Pointer { full: true, .. }) {
            let table = FullPointers(full_pointer::init(2, 2)?); // XLAT_CLIENT
            set(stub, 176, table.0);
            if matches!(action, Action::Free) {
                // Free2 is a separate pass. Register the caller's root
                // with no phase bits set before NdrPointerFree visits it.
                let mut id = 0;
                full_pointer::query_pointer(table.0, object.memory()?, 0, &mut id)?;
            }
            Some(table)
        } else {
            None
        };
        match action {
            Action::Size | Action::Encode => {
                let first = stream.message.byte_count == 0;
                let header = usize::from(first) + usize::from(form.constructed());
                // Size routines may invoke guest conversion functions.
                // Keep their mutable stub and RPC fields out of the write pass.
                let mut sizing = storage;
                let mut sizing_rpc = rpc;
                let sizing_stub = sizing.as_mut_ptr() as usize;
                set(sizing_stub, 0, sizing_rpc.as_mut_ptr() as usize);
                let size = object.wire_size(sizing_stub)?;
                let padded = size.checked_next_multiple_of(8).ok_or(INVALID_BOUND)?;
                let total = padded.checked_add(8 * header).ok_or(INVALID_BOUND)?;
                if size == 0 || total > LIMIT {
                    return Err(INVALID_BOUND);
                }
                if matches!(action, Action::Size) {
                    return Ok(total);
                }
                // Stage even fixed-buffer writes. Failed validation must
                // not leave a new header or a partial body in guest memory.
                let mut words = scratch(total)?;
                if first {
                    words[0] = COMMON;
                }
                if form.constructed() {
                    words[header - 1] = padded as u64;
                }
                if form.constructed() && Form::parse(format, robust)? != form {
                    return Err(BAD);
                }
                let start = point_at(stub, rpc.as_mut_ptr() as usize, &mut words[header..]);
                object.marshal(stub)?;
                if read::<usize>(stub, CURSOR)? != start + size {
                    return Err(BAD);
                }
                stream.put(callbacks, &words)?;
            }
            Action::Decode => {
                let mut body = next_body(stream, form)?;
                // An incremental read can have reentered guest code.
                if form.constructed() && Form::parse(format, robust)? != form {
                    return Err(BAD);
                }
                if stream.input == IncrementalInput::Requested {
                    object.check_storage(stub, true)?;
                }
                let start = point_at(stub, rpc.as_mut_ptr() as usize, &mut body);
                // Conversion operates only on the aligned private copy,
                // even when the caller supplied an entire record at once.
                // Require both walks to agree on the unpadded wire extent
                // before the unmarshaller allocates or publishes a result.
                let size = std::mem::size_of_val(body.as_slice());
                let converted = if form.constructed() && stream.message.alien_data_rep == 0 {
                    Some(convert_type(stub, format, start, start + size)?)
                } else {
                    None
                };
                let mut check = storage;
                let end = object.validate_body(check.as_mut_ptr() as usize, start, size)?;
                if converted.is_some_and(|cursor| cursor != end) {
                    return Err(BAD);
                }
                object.unmarshal(stub)?;
                if robust {
                    stub::correlation::pass(stub)?;
                }
                if read::<usize>(stub, CURSOR)? != end {
                    return Err(BAD);
                }
            }
            Action::Free => object.free(stub)?,
        }
        Ok(0)
    })
}

pub(in super::super) unsafe fn align_size2(
    handle: usize,
    info: usize,
    desc: usize,
    format: usize,
    object: usize,
) -> MesResult<usize> {
    process(
        handle,
        Action::Size,
        Description::Interpreted(info, format),
        desc,
        object,
    )
}

pub(in super::super) unsafe fn encode2(
    handle: usize,
    info: usize,
    desc: usize,
    format: usize,
    object: usize,
) -> MesResult<()> {
    process(
        handle,
        Action::Encode,
        Description::Interpreted(info, format),
        desc,
        object,
    )
    .map(drop)
}

pub(in super::super) unsafe fn decode2(
    handle: usize,
    info: usize,
    desc: usize,
    format: usize,
    object: usize,
) -> MesResult<()> {
    process(
        handle,
        Action::Decode,
        Description::Interpreted(info, format),
        desc,
        object,
    )
    .map(drop)
}

pub(in super::super) unsafe fn free2(
    handle: usize,
    info: usize,
    desc: usize,
    format: usize,
    object: usize,
) -> MesResult<()> {
    process(
        handle,
        Action::Free,
        Description::Interpreted(info, format),
        desc,
        object,
    )
    .map(drop)
}

pub(in super::super) unsafe fn align_size(
    handle: usize,
    desc: usize,
    format: usize,
    object: usize,
) -> MesResult<usize> {
    process(handle, Action::Size, Description::Legacy(format), desc, object)
}

pub(in super::super) unsafe fn encode(handle: usize, desc: usize, format: usize, object: usize) -> MesResult<()> {
    process(handle, Action::Encode, Description::Legacy(format), desc, object).map(drop)
}

pub(in super::super) unsafe fn decode(handle: usize, desc: usize, format: usize, object: usize) -> MesResult<()> {
    process(handle, Action::Decode, Description::Legacy(format), desc, object).map(drop)
}

pub(in super::super) unsafe fn simple_align_size(handle: usize) -> MesResult<usize> {
    with_handle(handle, ENCODE, |stream| {
        if stream.procedure != ProcedureState::None {
            return Err(INVALID_ACTION);
        }
        Ok(if stream.message.byte_count == 0 { 16 } else { 8 })
    })
}

pub(in super::super) unsafe fn simple_encode(handle: usize, desc: usize, object: usize, size: i16) -> MesResult<()> {
    process(handle, Action::Encode, Description::Simple(size), desc, object).map(drop)
}

pub(in super::super) unsafe fn simple_decode(handle: usize, object: usize, size: i16) -> MesResult<()> {
    process(handle, Action::Decode, Description::Simple(size), 0, object).map(drop)
}
