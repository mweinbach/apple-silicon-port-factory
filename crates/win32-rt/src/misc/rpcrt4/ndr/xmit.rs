//! Local NDR32 [transmit_as] and [represent_as] conversion. Wine 12.0-rc2
//! dlls/rpcrt4/ndr_marshall.c leaves these exports unimplemented. Layouts
//! and callback signatures follow include/ndrtypes.h (Copyright 2006 Robert
//! Shearman for CodeWeavers) and include/rpcndr.h (Copyright 2000 Francois
//! Gouget), LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Conversion and ownership rules:
//! <https://learn.microsoft.com/windows/win32/rpc/transmit-as-and-represent-as-tfs>
//! <https://learn.microsoft.com/windows/win32/rpc/the-transmit-as-attribute>
//! <https://learn.microsoft.com/windows/win32/midl/represent-as>

use super::super::{guest_callback, OUT_OF_MEMORY};
use super::stub::values::{self, Kind};
use super::stub::{access, allocate, scalar_layout, set, simple, window};
use super::{ptr, read, Result, BAD, LIMIT, UNSUPPORTED};

const BUFFER: usize = 8;
const LENGTH: usize = 40;
const MEMORY_SIZE: usize = 44;
const PRESENTED: usize = 144;
const TRANSMIT: usize = 152;
const STUB_DESC: usize = 168;
const FLAGS: usize = 192;
const XMIT_TABLE: usize = 56;

// Despite its historical name, XMIT_ROUTINE_QUINTUPLE has four functions.
// Each takes a PMIDL_STUB_MESSAGE, not the user conversion function's C ABI.
#[derive(Clone, Copy)]
enum Routine {
    ToXmit,
    FromXmit,
    FreeXmit,
    FreeInst,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    Scalar(u8),
    Value(Kind),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Descriptor {
    format: usize,
    index: usize,
    presented: usize,
    align: usize,
    fixed: usize,
    target: usize,
    body: Body,
}

impl Descriptor {
    pub(super) unsafe fn parse(stub: usize, format: usize) -> Result<Self> {
        let [fc, flags] = read::<[u8; 2]>(format, 0)?;
        match fc {
            0x2d | 0x2e => {}                       // FC_TRANSMIT_AS and FC_REPRESENT_AS
            0xb2 | 0xb3 => return Err(UNSUPPORTED), // pointer variants
            _ => return Err(1766),                  // RPC_S_INTERNAL_ERROR
        }
        // The other documented high bits concern stepping over arguments
        // on the old interpreter's stack. The entry points receive addresses.
        if flags & 0x80 != 0 {
            return Err(UNSUPPORTED);
        }
        let align = usize::from(flags & 0x0f) + 1;
        let [index, presented, fixed] = read::<[u16; 3]>(format, 2)?.map(usize::from);
        if !matches!(align, 1 | 2 | 4 | 8) || presented == 0 {
            return Err(BAD);
        }
        let offset = format.checked_add(8).ok_or(BAD)?;
        let target = offset.checked_add_signed(read::<i16>(offset, 0)? as isize).ok_or(BAD)?;
        // Only layouts supported by the checked value codecs are eligible.
        // Never pass an arbitrary wire pointer to a conversion routine.
        let body = match read::<u8>(target, 0)? {
            x @ (0x01..=0x0e | 0x10 | 0xb8 | 0xb9) => Body::Scalar(x),
            0x15 => Body::Value(Kind::SimpleStruct),
            0x1d | 0x1e => Body::Value(Kind::FixedArray),
            0x17 => Body::Value(Kind::ConformantStruct),
            0x19 => Body::Value(Kind::ConformantVaryingStruct),
            0x1b => Body::Value(Kind::ConformantArray),
            0x1c => Body::Value(Kind::ConformantVaryingArray),
            0x1f | 0x20 => Body::Value(Kind::VaryingArray),
            0x22 | 0x25 => Body::Value(Kind::ConformantString),
            0x26 | 0x29 => Body::Value(Kind::NonConformantString),
            _ => return Err(UNSUPPORTED),
        };
        let layout = match body {
            Body::Scalar(x) => {
                let (width, _) = scalar_layout(x)?;
                Some((width, width))
            }
            Body::Value(Kind::SimpleStruct | Kind::FixedArray) => Some(values::flat_arm(stub, target)?),
            Body::Value(_) => None,
        };
        if let Some((alignment, bytes)) = layout {
            if align != alignment || (fixed != 0 && fixed != bytes) {
                return Err(BAD);
            }
        } else if fixed != 0 {
            return Err(UNSUPPORTED);
        }
        Ok(Self {
            format,
            index,
            presented,
            align,
            fixed,
            target,
            body,
        })
    }

    unsafe fn routine(self, stub: usize, routine: Routine) -> Result<usize> {
        let desc = read::<usize>(stub, STUB_DESC)?;
        let table = read::<usize>(desc, XMIT_TABLE)?;
        let entry = read::<usize>(table, (4 * self.index + routine as usize) * size_of::<usize>())?;
        if guest_callback(entry) {
            Ok(entry)
        } else {
            Err(BAD)
        }
    }

    // Return the temporary transmitted object's native size and the cursor
    // after the wire data. Neither is the size of the presented type.
    unsafe fn extent(self, stub: usize) -> Result<(usize, usize)> {
        match self.body {
            Body::Scalar(fc) => {
                let (width, native) = scalar_layout(fc)?;
                Ok((native, window(stub, width, width, false)?.next))
            }
            Body::Value(kind) => values::wire_extent(kind, stub, self.target),
        }
    }

    unsafe fn encode(self, stub: usize, memory: usize, writing: bool) -> Result<()> {
        match (self.body, writing) {
            (Body::Scalar(fc), true) => simple(stub, memory, fc, true),
            (Body::Scalar(fc), false) => {
                let width = scalar_layout(fc)?.0 as u32;
                let next = read::<u32>(stub, LENGTH)?
                    .checked_next_multiple_of(width)
                    .and_then(|n| n.checked_add(width))
                    .ok_or(BAD)?;
                set(stub, LENGTH, next);
                Ok(())
            }
            (Body::Value(kind), true) => values::marshal(kind, stub, memory, self.target).map(|_| ()),
            (Body::Value(kind), false) => values::buffer_size(kind, stub, memory, self.target),
        }
    }

    unsafe fn decode(self, stub: usize, memory: usize) -> Result<()> {
        match self.body {
            Body::Scalar(fc) => simple(stub, memory, fc, false),
            Body::Value(kind) => {
                let mut dst = memory;
                values::unmarshal(kind, stub, ptr::from_mut(&mut dst) as usize, self.target, false)?;
                if dst != memory {
                    return Err(BAD);
                }
                Ok(())
            }
        }
    }
}

// A helper can itself use NDR. Stack the two conversion fields so each
// invocation observes its own arguments, and recheck storage after reentry.
unsafe fn invoke(stub: usize, entry: usize, presented: usize, transmitted: usize) -> Result<usize> {
    access(stub, TRANSMIT + 8, true)?;
    let previous = read::<[usize; 2]>(stub, PRESENTED)?;
    if !guest_callback(entry) {
        return Err(BAD);
    }
    set(stub, PRESENTED, [presented, transmitted]);
    crate::call_guest8(entry, stub as u64, 0, 0, 0, 0, 0, 0, 0);
    access(stub, TRANSMIT + 8, true)?;
    let result = read::<usize>(stub, TRANSMIT);
    set(stub, PRESENTED, previous);
    result
}

unsafe fn send(stub: usize, memory: usize, desc: Descriptor, writing: bool) -> Result<()> {
    access(memory, desc.presented, false)?;
    let convert = desc.routine(stub, Routine::ToXmit)?;
    let release = desc.routine(stub, Routine::FreeXmit)?;
    let position = || -> Result<(usize, usize)> {
        if writing {
            // A variable-sized body may start with its own count header.
            // Its codec checks alignment and extent after conversion.
            let align = if desc.fixed == 0 { 1 } else { desc.align };
            let range = window(stub, align, desc.fixed, true)?;
            Ok((range.cursor, range.limit))
        } else {
            Ok((read::<u32>(stub, LENGTH)? as usize, 0))
        }
    };
    let original = position()?;
    let transmitted = invoke(stub, convert, memory, 0)?;
    access(transmitted, 1, false)?;
    // Once to_xmit has returned storage, free_xmit owns its cleanup even if
    // the data or reentrant changes make the subsequent encoding fail.
    let result = (|| {
        if position()? != original || Descriptor::parse(stub, desc.format)? != desc {
            return Err(BAD);
        }
        desc.encode(stub, transmitted, writing)
    })();
    let released = invoke(stub, release, memory, transmitted);
    result.and(released.map(|_| ()))
}

pub(in super::super) unsafe fn buffer_size(stub: usize, memory: usize, format: usize) -> Result<()> {
    let desc = Descriptor::parse(stub, format)?;
    access(stub, LENGTH + 4, true)?;
    if desc.fixed == 0 {
        return send(stub, memory, desc, false);
    }
    // A fixed transmitted size avoids conversion for the sizing pass.
    let next = read::<u32>(stub, LENGTH)?
        .checked_next_multiple_of(desc.align as u32)
        .and_then(|n| n.checked_add(desc.fixed as u32))
        .ok_or(BAD)?;
    set(stub, LENGTH, next);
    Ok(())
}

pub(in super::super) unsafe fn memory_size(stub: usize, format: usize) -> Result<u32> {
    let desc = Descriptor::parse(stub, format)?;
    access(stub, MEMORY_SIZE + 4, true)?;
    let (_, end) = desc.extent(stub)?;
    let total = read::<u32>(stub, MEMORY_SIZE)?
        .checked_add(desc.presented as u32)
        .ok_or(BAD)?;
    set(stub, BUFFER, end);
    set(stub, MEMORY_SIZE, total);
    Ok(total)
}

pub(in super::super) unsafe fn marshal(stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    send(stub, memory, Descriptor::parse(stub, format)?, true)?;
    Ok(ptr::null_mut())
}

pub(in super::super) unsafe fn unmarshal(stub: usize, slot: usize, format: usize, force: bool) -> Result<*mut u8> {
    let desc = Descriptor::parse(stub, format)?;
    let convert = desc.routine(stub, Routine::FromXmit)?;
    access(slot, size_of::<usize>(), true)?;
    let cursor = read::<usize>(stub, BUFFER)?;
    let (temporary, end) = desc.extent(stub)?;
    if temporary > LIMIT {
        return Err(BAD);
    }
    let mut memory = if force { 0 } else { read::<usize>(slot, 0)? };
    let fresh = memory == 0;
    if fresh {
        memory = allocate(stub, desc.presented)? as usize;
        access(slot, size_of::<usize>(), true)?;
        if read::<usize>(stub, BUFFER)? != cursor
            || Descriptor::parse(stub, format)? != desc
            || desc.routine(stub, Routine::FromXmit)? != convert
            || desc.extent(stub)? != (temporary, end)
        {
            return Err(BAD);
        }
    }
    access(memory, desc.presented, true)?;
    // The receiver's temporary has no embedded pointers. It remains valid
    // through from_xmit and is released by the runtime. Only objects produced
    // by the sending to_xmit routine belong to free_xmit.
    let words = temporary.max(1).div_ceil(8);
    let mut storage = Vec::new();
    storage.try_reserve_exact(words).map_err(|_| OUT_OF_MEMORY)?;
    storage.resize(words, 0u64);
    let transmitted = storage.as_mut_ptr() as usize;
    desc.decode(stub, transmitted)?;
    if fresh {
        ptr::write_bytes(memory as *mut u8, 0, desc.presented);
    }
    set(slot, 0, memory);
    invoke(stub, convert, memory, transmitted)?;
    Ok(ptr::null_mut())
}

pub(in super::super) unsafe fn free(stub: usize, memory: usize, format: usize) -> Result<()> {
    let desc = Descriptor::parse(stub, format)?;
    // Special interpreter ownership flags cannot authorize a normal release.
    if read::<u16>(stub, FLAGS)? & 3 != 0 {
        return Err(UNSUPPORTED);
    }
    access(memory, desc.presented, true)?;
    let entry = desc.routine(stub, Routine::FreeInst)?;
    invoke(stub, entry, memory, 0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::rpcrt4 as rpc;

    #[test]
    fn win64_entries_and_callback_table_offsets() {
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) = rpc::NdrXmitOrRepAsBufferSize;
        let _: unsafe extern "win64" fn(*mut u8, *const u8) -> u32 = rpc::NdrXmitOrRepAsMemorySize;
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> *mut u8 = rpc::NdrXmitOrRepAsMarshall;
        let _: unsafe extern "win64" fn(*mut u8, *mut *mut u8, *const u8, u8) -> *mut u8 =
            rpc::NdrXmitOrRepAsUnmarshall;
        let _: unsafe extern "win64" fn(*mut u8, *mut u8, *const u8) = rpc::NdrXmitOrRepAsFree;
        for (name, entry) in [
            ("NdrXmitOrRepAsBufferSize", rpc::NdrXmitOrRepAsBufferSize as *const ()),
            ("NdrXmitOrRepAsMemorySize", rpc::NdrXmitOrRepAsMemorySize as *const ()),
            ("NdrXmitOrRepAsMarshall", rpc::NdrXmitOrRepAsMarshall as *const ()),
            ("NdrXmitOrRepAsUnmarshall", rpc::NdrXmitOrRepAsUnmarshall as *const ()),
            ("NdrXmitOrRepAsFree", rpc::NdrXmitOrRepAsFree as *const ()),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(entry), "{name}");
        }
    }

    #[test]
    fn fixed_value_uses_wire_width_and_counts_presented_memory() {
        unsafe {
            // Negative relative offset to FC_INT3264. The presented object,
            // transmitted scalar, and serialized data are 12, 8 and 4 bytes.
            let mut layout = [0u8, 0xb8, 0x5c, 0x2d, 0x23, 1, 0, 12, 0, 4, 0, 0xf6, 0xff];
            let format = layout.as_mut_ptr().add(3) as usize;
            let mut stub_data = [0u8; 401];
            let stub = stub_data.as_mut_ptr().add(1) as usize;
            let mut bytes = [0xa5a5_a5a5_a5a5_a5a5u64; 4];
            let wire = bytes.as_mut_ptr() as usize;
            set(stub, BUFFER, [wire + 1, wire, wire + 32]);
            set(stub, LENGTH, 1u32);
            set(stub, MEMORY_SIZE, 5u32);
            // No translation callback is needed for fixed buffer sizing.
            rpc::NdrXmitOrRepAsBufferSize(stub as *mut _, ptr::null(), format as *const _);
            assert_eq!(read::<u32>(stub, LENGTH), Ok(8));
            assert_eq!(rpc::NdrXmitOrRepAsMemorySize(stub as *mut _, format as *const _), 17);
            assert_eq!(read::<usize>(stub, BUFFER), Ok(wire + 8));
            let desc = Descriptor::parse(stub, format).unwrap();
            let mut unaligned = [0u8; 10];
            let scalar = unaligned.as_mut_ptr().add(1) as usize;
            set(stub, BUFFER, wire + 1);
            set(scalar, 0, 0x1234_5678_8000_0001u64);
            desc.encode(stub, scalar, true).unwrap();
            assert_eq!(read::<[u32; 2]>(wire, 0), Ok([0xa5, 0x8000_0001]));
            set(stub, BUFFER, wire + 1);
            assert_eq!(desc.extent(stub), Ok((8, wire + 8)));
            desc.decode(stub, scalar).unwrap();
            assert_eq!(read::<u64>(scalar, 0), Ok(0xffff_ffff_8000_0001));
            set(stub, LENGTH, u32::MAX);
            assert_eq!(buffer_size(stub, 0, format), Err(BAD));
            assert_eq!(read::<u32>(stub, LENGTH), Ok(u32::MAX));
            set(stub, BUFFER, wire + 29);
            assert_eq!(memory_size(stub, format), Err(BAD));
            assert_eq!(read::<u32>(stub, MEMORY_SIZE), Ok(17));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(wire + 29));
        }
    }

    #[test]
    fn represent_as_conformant_structure_rejects_mismatched_counts() {
        unsafe {
            let format = [
                0x2eu8, 3, 0, 0, 8, 0, 0, 0, 2, 0, // FC_REPRESENT_AS, variable wire size
                0x17, 3, 4, 0, 4, 0, 9, 0x5b, // FC_CSTRUCT, 4-byte count
                0x1b, 0, 1, 0, 9, 0, 0xfc, 0xff, 1, 0x5b, // FC_CARRAY, BYTE[count]
            ];
            let mut stub_data = [0u8; 401];
            let stub = stub_data.as_mut_ptr().add(1) as usize;
            let mut bytes = [0xa5a5_a5a5_a5a5_a5a5u64; 4];
            let wire = bytes.as_mut_ptr() as usize;
            let mut input = [0u8, 3, 0, 0, 0, 0xa1, 0xb2, 0xc3];
            let memory = input.as_mut_ptr().add(1) as usize;
            let format = format.as_ptr() as usize;
            let desc = Descriptor::parse(stub, format).unwrap();
            set(stub, LENGTH, 1u32);
            set(stub, BUFFER, [wire + 1, wire, wire + 32]);
            desc.encode(stub, memory, false).unwrap();
            assert_eq!(read::<u32>(stub, LENGTH), Ok(15));
            desc.encode(stub, memory, true).unwrap();
            assert_eq!(read::<[u32; 2]>(wire, 4), Ok([3, 3]));
            assert_eq!(read::<[u8; 4]>(wire, 12), Ok([0xa1, 0xb2, 0xc3, 0xa5]));
            set(stub, BUFFER, wire + 1);
            assert_eq!(desc.extent(stub), Ok((7, wire + 15)));
            set(wire, 8, 2u32);
            assert_eq!(memory_size(stub, format), Err(1734));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(wire + 1));
            assert_eq!(read::<u32>(stub, MEMORY_SIZE), Ok(0));
            set(wire, 8, 3u32);
            assert_eq!(memory_size(stub, format), Ok(8));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(wire + 15));
            set(stub, BUFFER, wire + 1);
            set(memory, 0, [0u8; 7]);
            desc.decode(stub, memory).unwrap();
            assert_eq!(read::<[u8; 7]>(memory, 0), Ok([3, 0, 0, 0, 0xa1, 0xb2, 0xc3]));
        }
    }

    #[test]
    fn invalid_metadata_and_non_guest_entries_cannot_invoke_or_allocate() {
        unsafe {
            let mut data = [0u64; 128];
            let stub = data.as_mut_ptr() as usize + 1;
            let desc = stub + 400;
            let table = desc + 152;
            let format = table + 64;
            let memory = format + 32;
            let slot = memory + 8;
            set(stub, STUB_DESC, desc);
            set(stub, PRESENTED, [11usize, 22]);
            set(desc, XMIT_TABLE, table);
            set(format, 0, [0x2du8, 3, 1, 0, 8, 0, 4, 0, 2, 0, 8, 0x5c]);
            set(slot, 0, memory);
            for bad in [0, usize::MAX, memory, rpc::NdrOleAllocate as *const () as usize] {
                set(table, 32, [bad; 4]);
                assert_eq!(marshal(stub, memory, format), Err(BAD));
                assert_eq!(unmarshal(stub, slot, format, true), Err(BAD));
                assert_eq!(free(stub, memory, format), Err(BAD));
            }
            assert_eq!(read::<[usize; 2]>(stub, PRESENTED), Ok([11, 22]));
            assert_eq!(read::<usize>(slot, 0), Ok(memory));
            assert_eq!(read::<usize>(stub, 312), Ok(0));
            assert_eq!(memory_size(stub, 0), Err(BAD));
            set(format, 6, 8u16);
            assert_eq!(buffer_size(stub, memory, format), Err(BAD)); // FC_LONG is four bytes
            set(format, 10, 0x12u8);
            assert_eq!(marshal(stub, memory, format), Err(UNSUPPORTED)); // FC_UP
            set(format, 0, 0xb2u8);
            assert_eq!(memory_size(stub, format), Err(UNSUPPORTED));
            set(format, 0, 0x2du8);
            set(format, 10, [0x15u8, 3, 8, 0, 9, 9, 0x5b]); // pointer-free struct
            buffer_size(stub, 0, format).unwrap();
            assert_eq!(read::<u32>(stub, LENGTH), Ok(8));
        }
    }
}
