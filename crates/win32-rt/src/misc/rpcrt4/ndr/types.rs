//! Generic MIDL type dispatch with Win64 pointer-width slots. Based on
//! Wine 12.0-rc2 dlls/rpcrt4/ndr_misc.h (Copyright 2001 Ove Kåven for
//! TransGaming Technologies) and ndr_marshall.c (Copyright
//! 2002 Greg Turner and 2003-2006 CodeWeavers), LGPL-2.1-or-later. The
//! public NdrType* entries match the NDR routine families and MinGW-w64
//! lib32/rpcrt4.def argument widths.

use super::{
    super::{com, context},
    bytecount, read,
    stub::{
        self, complex, hard, pointers, unions,
        values::{self, Kind},
    },
    usermarshal, xmit, Result, BAD, UNSUPPORTED,
};
use std::ptr;

#[derive(Clone, Copy)]
pub(in super::super) enum Action {
    Size,
    Marshal,
    Unmarshal(bool),
    Free,
}

unsafe fn base_type(action: Action, stub: usize, memory: usize, code: u8) -> Result<()> {
    if code == 0x0f {
        return Ok(());
    } // FC_IGNORE consumes no wire bytes
    let (wire, native) = stub::scalar_layout(code)?;
    match action {
        Action::Size => {
            stub::access(stub, 44, true)?;
            let next = read::<u32>(stub, 40)?
                .checked_next_multiple_of(wire as u32)
                .and_then(|n| n.checked_add(wire as u32))
                .ok_or(BAD)?;
            stub::set(stub, 40, next);
        }
        Action::Marshal => stub::simple(stub, memory, code, true)?,
        Action::Unmarshal(force) => {
            stub::access(memory, 8, true)?;
            let range = stub::window(stub, wire, wire, false)?;
            let mut destination = if force { 0 } else { read::<usize>(memory, 0)? };
            if !force && destination == 0 && read::<u8>(stub, 56)? == 0 && wire == native {
                // A server can borrow a same-width scalar from the input.
                stub::set(memory, 0, range.aligned);
                stub::set(stub, 8, range.next);
                return Ok(());
            }
            if destination == 0 {
                destination = stub::allocate(stub, native)? as usize;
                stub::access(memory, 8, true)?;
                if read::<usize>(stub, 8)? != range.cursor {
                    return Err(BAD);
                }
            }
            stub::simple(stub, destination, code, false)?;
            stub::set(memory, 0, destination);
        }
        Action::Free => {} // no referents
    }
    Ok(())
}

unsafe fn context_handle(action: Action, stub: usize, memory: usize, format: usize) -> Result<()> {
    let attr = read::<u8>(format, 1)?;
    let indirect = attr & 0x80 != 0;
    match action {
        Action::Size => context::size(stub as _, memory as _, format as _)?,
        Action::Marshal if read::<u8>(stub, 56)? != 0 => {
            let value = if indirect { read(memory, 0)? } else { memory };
            context::client_marshal(stub as _, value, 0)?;
        }
        Action::Marshal => {
            let handle = memory.checked_sub(16).ok_or(BAD)?;
            let desc = read::<usize>(stub, 168)?;
            let table = read::<usize>(desc, 32)?;
            let index = read::<u8>(format, 2)? as usize;
            let rundown = if table == 0 {
                0
            } else {
                read(table, index * 8)?
            };
            context::server::write_stub(stub, handle, rundown, Some(format))?;
        }
        Action::Unmarshal(_) if read::<u8>(stub, 56)? != 0 => {
            let slot = if indirect { read(memory, 0)? } else { memory };
            stub::access(slot, 8, true)?;
            let msg = read::<usize>(stub, 0)?;
            let binding = read::<usize>(msg, 0)?;
            let mut value = if attr & 0x60 == 0x20 {
                0
            } else {
                read(slot, 0)?
            };
            context::client_unmarshal(stub as _, &mut value, binding)?;
            stub::set(slot, 0, value);
        }
        Action::Unmarshal(_) => {
            stub::access(memory, 8, true)?;
            let descriptor = context::server::read_stub(stub, Some(format), false)?;
            let value = if indirect {
                descriptor + 16
            } else {
                read::<usize>(descriptor, 16)?
            };
            stub::set(memory, 0, value);
        }
        Action::Free => {} // context lifetime belongs to its binding
    }
    Ok(())
}

pub(in super::super) unsafe fn dispatch(
    action: Action,
    stub: usize,
    memory: usize,
    format: usize,
) -> Result<*mut u8> {
    macro_rules! apply {
        ($module:ident $(,$kind:expr)?) => {
            match action {
                Action::Size => $module::buffer_size($($kind,)? stub,memory,format)?,
                Action::Marshal => return $module::marshal($($kind,)? stub,memory,format),
                Action::Unmarshal(force) => return $module::unmarshal($($kind,)? stub,memory,format,force),
                Action::Free => $module::free($($kind,)? stub,memory,format)?,
            }
        };
    }
    let code = read::<u8>(format, 0)?;
    match code {
        1..=0x10 | 0xb8 | 0xb9 => base_type(action, stub, memory, code)?,
        0x11..=0x14 => match action {
            Action::Size => pointers::buffer_size(stub, memory, format)?,
            Action::Marshal => return pointers::marshal(stub, memory, format),
            Action::Unmarshal(_) => return pointers::unmarshal(stub, memory, format),
            Action::Free => pointers::free(stub, memory, format)?,
        },
        0x15 | 0x16 => apply!(values, Kind::SimpleStruct),
        0x17 | 0x18 => apply!(values, Kind::ConformantStruct),
        0x19 => apply!(values, Kind::ConformantVaryingStruct),
        0x1a => apply!(complex, complex::Form::Struct),
        0x1b => apply!(values, Kind::ConformantArray),
        0x1c => apply!(values, Kind::ConformantVaryingArray),
        0x1d | 0x1e => apply!(values, Kind::FixedArray),
        0x1f | 0x20 => apply!(values, Kind::VaryingArray),
        0x21 => apply!(complex, complex::Form::Array),
        0x22 | 0x25 => apply!(values, Kind::ConformantString),
        0x26 | 0x29 => apply!(values, Kind::NonConformantString),
        0x2a => apply!(unions, unions::Form::Encapsulated),
        0x2b => apply!(unions, unions::Form::NonEncapsulated),
        0x2c => apply!(bytecount),
        0x2d | 0x2e => apply!(xmit),
        0x2f => match action {
            Action::Size => com::interface::buffer_size(stub as _, memory as _, format as _)?,
            Action::Marshal => return com::interface::marshal(stub as _, memory as _, format as _),
            Action::Unmarshal(force) => {
                return com::interface::unmarshal(stub as _, memory as _, format as _, force as u8)
            }
            Action::Free => com::interface_free(memory as _)?,
        },
        0x30 => context_handle(action, stub, memory, format)?,
        0xb1 => apply!(hard),
        0xb4 => apply!(usermarshal),
        0xb7 => match action {
            Action::Unmarshal(force) => return values::range(stub, memory, format, force),
            _ => base_type(action, stub, memory, read::<u8>(format, 1)? & 0x0f)?,
        },
        _ => return Err(UNSUPPORTED),
    }
    Ok(ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_dispatch_checks_extent_before_lending_or_expanding_scalars() {
        unsafe {
            let mut frame = [0usize; 50];
            let stub = frame.as_mut_ptr() as usize;
            let mut bytes = [0u64; 2];
            let start = bytes.as_mut_ptr() as usize;
            let format = [0xb8u8, 8, 0xfe];
            let code = format.as_ptr() as usize;
            stub::set(stub, 8, [start + 1, start, start + 8]);
            stub::set(stub, 40, 1u32);
            dispatch(Action::Size, stub, 0, code).unwrap();
            assert_eq!(read::<u32>(stub, 40), Ok(8));
            let input = 0xffff_ffff_8123_4567u64;
            dispatch(Action::Marshal, stub, ptr::addr_of!(input) as usize, code).unwrap();
            assert_eq!(bytes, [0x8123_4567_0000_0000, 0]);
            let mut output = [0xccu8; 10];
            let mut address = output.as_mut_ptr().add(1) as usize;
            let slot = ptr::addr_of_mut!(address) as usize;
            stub::set(stub, 8, start + 1);
            stub::set(stub, 24, start + 7);
            assert_eq!(
                dispatch(Action::Unmarshal(false), stub, slot, code),
                Err(BAD)
            );
            assert_eq!(output, [0xcc; 10]);
            stub::set(stub, 24, start + 8);
            dispatch(Action::Unmarshal(false), stub, slot, code).unwrap();
            assert_eq!(read::<u64>(address, 0), Ok(input));
            assert_eq!((output[0], output[9]), (0xcc, 0xcc));
            address = 0;
            stub::set(stub, 8, start + 1);
            dispatch(Action::Unmarshal(false), stub, slot, code + 1).unwrap();
            assert_eq!(address, start + 4);
            assert_eq!(dispatch(Action::Size, stub, 0, code + 2), Err(UNSUPPORTED));
            stub::set(stub, 40, u32::MAX);
            assert_eq!(dispatch(Action::Size, stub, 0, code), Err(BAD));
            assert_eq!(read::<u32>(stub, 40), Ok(u32::MAX));
        }
    }
}
