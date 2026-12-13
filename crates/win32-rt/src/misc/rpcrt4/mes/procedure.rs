//! Procedure serialization using the original MIDL parameter descriptors.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_es.c (Copyright 2007 Robert
//! Shearman for CodeWeavers), ndr_stubless.c and ndr_stubless.h (Copyright
//! 2001 Ove Kåven, TransGaming Technologies, and 2003-2007 Robert Shearman
//! for CodeWeavers), LGPL-2.1-or-later. See Microsoft Learn, Procedure
//! Format Strings, Procedure Serialization and MesInqProcEncodingId.
//!
//! NdrMesProcEncodeDecode takes a pointer to the packed parameter stack as
//! its first variadic argument. This is distinct from newer interpreter
//! entry points. Only fixed, pointer-free values and simple references are
//! supported. The operation is entirely local to a serialization handle.

use super::super::ndr::{
    convert::{Format, NDR32},
    stub::complex::Field,
};
use super::*;

const HEADER: usize = 56;
const NULL_REF: i32 = 1780;
const UNSUPPORTED_SYNTAX: i32 = 1730;

#[derive(PartialEq, Eq)]
struct Argument {
    address: usize,
    field: Field,
}

#[derive(PartialEq, Eq)]
struct Procedure {
    interface: [u8; 20],
    number: u32,
    callbacks: [usize; 2],
    fields: Vec<Argument>,
    bytes: usize,
}

struct Oi2Frame {
    bound: Option<usize>,
    result: usize,
}

struct Call {
    oi2: Option<Oi2Frame>,
    handle: usize,
    desc: usize,
    format: usize,
    stack: usize,
}

// WIDL emits a reference descriptor for a record, but a top-level fixed
// array already represents the address of its first element on the stack.
unsafe fn parameter(
    types: usize,
    index: usize,
    stub: usize,
) -> MesResult<(u8, usize, usize, usize)> {
    let types = Format::new(types)?;
    let [kind, flags, a, b] = types.get::<[u8; 4]>(index)?;
    let at = match (kind, flags) {
        (0x11, 8 | 12) if b == 0x5c => {
            let (bytes, native) = stub::scalar_layout(a)?;
            return Ok((a, bytes, bytes, native));
        }
        (0x11, 0 | 4) => (index + 2)
            .checked_add_signed(i16::from_le_bytes([a, b]) as isize)
            .ok_or(BAD)?,
        (0x1d | 0x1e, _) => index,
        _ => return Err(UNSUPPORTED),
    };
    let fc = types.get::<u8>(at)?;
    if !matches!(fc, 0x15 | 0x1d | 0x1e) {
        return Err(UNSUPPORTED);
    }
    let (alignment, bytes) = types.flat_parameter(stub, at)?;
    Ok((fc, alignment, bytes, bytes))
}

unsafe fn plan_oi2(
    call: &Call,
    frame: &Oi2Frame,
    client: &Format,
    desc: &Format,
    encode: bool,
) -> MesResult<Procedure> {
    let (number, values) = super::super::local::serialized_fields(
        call.desc,
        call.format,
        call.stack,
        frame.bound,
        call.handle,
        encode,
        frame.result,
    )?;
    let mut fields = Vec::new();
    fields
        .try_reserve_exact(values.len())
        .map_err(|_| OUT_OF_MEMORY)?;
    let mut bytes = 0usize;
    for (address, fc) in values {
        let (width, native) = stub::scalar_layout(fc)?;
        check_capacity(address, native)?;
        access(address, native, !encode)?;
        let overlaps = |base: usize, size: usize| {
            address < base.saturating_add(size) && base < address.saturating_add(native)
        };
        if !encode
            && (overlaps(call.handle, size_of::<Message>())
                || fields
                    .iter()
                    .any(|arg: &Argument| overlaps(arg.address, arg.field.native)))
        {
            return Err(INVALID_BUFFER);
        }
        let wire = bytes.checked_next_multiple_of(width).ok_or(INVALID_BOUND)?;
        bytes = wire.checked_add(width).ok_or(INVALID_BOUND)?;
        fields.push(Argument {
            address,
            field: Field {
                memory: 0,
                wire,
                native,
                bytes: width,
                fc,
            },
        });
    }
    if bytes == 0 {
        return Err(UNSUPPORTED);
    }
    // MES procedure bodies are rounded to the next 8-byte boundary.
    let bytes = bytes.checked_next_multiple_of(8).ok_or(INVALID_BOUND)?;
    Ok(Procedure {
        interface: client.get(4)?,
        number,
        callbacks: desc.get(8)?,
        fields,
        bytes,
    })
}

impl Call {
    unsafe fn plan(&self, encode: bool) -> MesResult<Procedure> {
        let desc = Format::new(self.desc)?;
        if desc.get::<u32>(76)? > 0x50002 {
            return Err(WRONG_STUB_VERSION);
        }
        let client = Format::new(desc.get(0)?)?;
        if client.get::<u32>(0)? != 96 {
            return Err(BAD);
        }
        client.get::<[u8; 96]>(0)?;
        if client.get::<[u8; 20]>(24)? != NDR32 {
            return Err(UNSUPPORTED_SYNTAX);
        }
        if let Some(frame) = &self.oi2 {
            return plan_oi2(self, frame, &client, &desc, encode);
        }
        let format = Format::new(self.format)?;
        let [handle_type, flags] = format.get::<[u8; 2]>(0)?;
        if !matches!(handle_type, 0 | 0x32 | 0x33) || flags & !0x48 != 0 {
            return Err(UNSUPPORTED);
        }
        let mut pos = 2;
        if flags & 8 != 0 {
            if format.get::<u32>(pos)? != 0 {
                return Err(UNSUPPORTED);
            }
            pos += 4;
        }
        let [number, stack] = format.get::<[u16; 2]>(pos)?;
        pos += 4;
        let stack = stack as usize;
        if stack == 0 || stack & 7 != 0 || stack > 256 * 8 {
            return Err(INVALID_BOUND);
        }
        access(self.stack, stack, false)?;
        let explicit = if handle_type == 0 {
            let [kind, flags, lo, hi] = format.get::<[u8; 4]>(pos)?;
            pos += 4;
            let offset = u16::from_le_bytes([lo, hi]) as usize;
            if kind != 0x32 || flags != 0 || offset & 7 != 0 || offset >= stack {
                return Err(UNSUPPORTED);
            }
            Some(offset)
        } else {
            None
        };

        let mut fields = Vec::new();
        fields
            .try_reserve_exact(stack / 8)
            .map_err(|_| OUT_OF_MEMORY)?;
        let types = desc.get::<usize>(64)?;
        let stub = [0u8; 400];
        let mut bytes = 0usize;
        for offset in (0..stack).step_by(8) {
            let [direction, value] = format.get::<[u8; 2]>(pos)?;
            pos += 2;
            if explicit == Some(offset) {
                if [direction, value] != [0x4e, 0x0f]
                    || read::<usize>(self.stack, offset)? != self.handle
                {
                    return Err(BAD);
                }
                continue; // FC_IGNORE describes the explicit handle slot.
            }
            let (fc, alignment, wire, native) = match direction {
                0x4e if value != 0x0a => {
                    let (wire, native) = stub::scalar_layout(value)?;
                    (value, wire, wire, native)
                }
                0x4d | 0x4f | 0x50 | 0x51 if value == 1 => {
                    let at = format.get::<u16>(pos)? as usize;
                    pos += 2;
                    parameter(types, at, stub.as_ptr() as usize)?
                }
                _ => return Err(UNSUPPORTED),
            };
            // Input slots are serialized. Only output slots are restored.
            if (encode && direction == 0x51) || (!encode && direction < 0x50) {
                continue;
            }
            let address = if direction == 0x4e {
                self.stack + offset
            } else {
                read::<usize>(self.stack, offset)?
            };
            if address == 0 {
                return Err(NULL_REF);
            }
            check_capacity(address, native)?;
            access(address, native, !encode)?;
            if !encode {
                let overlaps = |other: usize, size: usize| {
                    address < other.saturating_add(size) && other < address + native
                };
                if overlaps(self.handle, size_of::<Message>())
                    || overlaps(self.stack, stack)
                    || fields
                        .iter()
                        .any(|arg: &Argument| overlaps(arg.address, arg.field.native))
                {
                    return Err(INVALID_BUFFER);
                }
            }
            let start = bytes
                .checked_next_multiple_of(alignment)
                .ok_or(INVALID_BOUND)?;
            bytes = start.checked_add(wire).ok_or(INVALID_BOUND)?;
            if bytes > LIMIT - HEADER {
                return Err(INVALID_BOUND);
            }
            fields.push(Argument {
                address,
                field: Field {
                    memory: 0,
                    wire: start,
                    native,
                    bytes: wire,
                    fc,
                },
            });
        }
        // The original procedure header counts body bytes. Restrict
        // this profile to bodies ending on the stream's 8-byte boundary
        // so the count and the serialized payload have identical extents.
        if bytes == 0 || bytes & 7 != 0 {
            return Err(UNSUPPORTED);
        }
        Ok(Procedure {
            interface: client.get(4)?,
            number: number as u32,
            callbacks: desc.get(8)?,
            fields,
            bytes,
        })
    }

    unsafe fn run(&self, stream: &mut Stream) -> MesResult<()> {
        if stream.procedure == ProcedureState::None && stream.message.byte_count != 0 {
            return Err(INVALID_ACTION);
        }
        let encode = stream.message.operation == ENCODE;
        let plan = self.plan(encode)?;
        if encode {
            let mut words = codec::scratch(HEADER + plan.bytes)?;
            let out = words.as_mut_ptr() as usize;
            set(out, 0, 0xcccc_0101u32);
            set(out, 4, NDR32);
            set(out, 24, plan.interface);
            set(out, 44, [plan.number, 1, plan.bytes as u32]);
            for arg in &plan.fields {
                arg.field.encode(arg.address, out + HEADER)?;
            }
            // put counts the complete header as well as the body for
            // cumulative fixed and dynamic encoded-size outputs.
            stream.put(plan.callbacks, &words)?;
            stream.message.interface = plan.interface;
            stream.message.proc_number = plan.number;
        } else {
            let code = stream.peek_procedure()?;
            if code != OK {
                return Err(code);
            }
            if stream.message.interface != plan.interface
                || stream.message.proc_number != plan.number
            {
                return Err(BAD);
            }
            if stream.message.alien_data_rep != 1 {
                return Err(UNSUPPORTED);
            }
            if stream.message.byte_count as usize != plan.bytes {
                return Err(INVALID_BOUND);
            }
            let mut words = codec::scratch(plan.bytes)?;
            stream.take(&mut words)?;
            stream.message.byte_count = plan.bytes as u32;
            if stream.input == IncrementalInput::Requested && self.plan(false)? != plan {
                return Err(BAD);
            }
            let data = words.as_ptr() as usize;
            // Preserve unread input for later procedures. Validate every
            // narrowed enum before committing any output.
            let cursor = stream.message.buffer;
            let end = cursor
                .checked_add(stream.message.size as usize)
                .ok_or(BAD)?;
            for arg in &plan.fields {
                if end > cursor && arg.address < end && cursor < arg.address + arg.field.native {
                    return Err(INVALID_BUFFER);
                }
                if arg.field.fc == 13 && read::<u16>(data, arg.field.wire)? > i16::MAX as u16 {
                    return Err(1781);
                }
            }
            for arg in &plan.fields {
                arg.field.decode(data, arg.address);
            }
        }
        stream.procedure = ProcedureState::Complete;
        Ok(())
    }
}

pub(in super::super) unsafe fn invoke(slots: usize) -> MesResult<()> {
    let [handle, desc, format, stack] = read::<[usize; 4]>(slots, 0)?;
    let call = Call {
        oi2: None,
        handle,
        desc,
        format,
        stack,
    };
    with_operation(handle, None, |stream| call.run(stream))
}

pub(in super::super) unsafe fn invoke2(slots: usize) -> MesResult<isize> {
    let [handle, desc, format] = read::<[usize; 3]>(slots, 0)?;
    let bound = super::super::com::interpreter::local::variadic_limit(slots)?;
    let mut result = 0u64;
    let call = Call {
        handle,
        desc,
        format,
        stack: slots.checked_add(24).ok_or(BAD)?,
        oi2: Some(Oi2Frame {
            bound,
            result: std::ptr::addr_of_mut!(result) as usize,
        }),
    };
    with_operation(handle, None, |stream| call.run(stream))?;
    Ok(result as isize)
}
