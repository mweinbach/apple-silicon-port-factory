//! NDR32 [byte_count] reference parameters. Wine 12.0-rc2's
//! dlls/rpcrt4/ndr_marshall.c has stubs for these entries. Format tags and
//! signatures follow include/ndrtypes.h (Copyright 2006 Robert Shearman for
//! CodeWeavers) and include/rpcndr.h (Copyright 2000 Francois Gouget),
//! LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//!
//! <https://learn.microsoft.com/windows/win32/rpc/pointers-tfs>
//! <https://learn.microsoft.com/windows/win32/rpc/correlation-descriptors-tfs>
//! <https://learn.microsoft.com/windows/win32/midl/byte-count>
//! <https://learn.microsoft.com/windows/win32/midl/compiler-errors>
//! <https://learn.microsoft.com/windows/win32/rpc/server-stub-memory-management>

use super::super::ss;
use super::stub::values::{self, Bound, Kind};
use super::stub::{access, scalar_layout, set, simple};
use super::{ptr, read, Result, BAD, UNSUPPORTED};

const LENGTH: usize = 40;
const IS_CLIENT: usize = 56;
const CORR_INCREMENT: usize = 96;
const DEALLOCATOR: usize = 128;
const STACK_TOP: usize = 136;
const NULL_REF: i32 = 1780;
const TOO_SMALL: i32 = 1782;
const INVALID_BOUND: i32 = 1734;

enum Pointee {
    Scalar(u8),
    Flat(Kind, usize),
}

pub(super) struct Descriptor {
    count: Bound,
    pointee: Pointee,
    native: usize,
}

impl Descriptor {
    pub(super) unsafe fn parse(stub: usize, format: usize) -> Result<Self> {
        let [tag, ty] = read::<[u8; 2]>(format, 0)?;
        if tag != 0x2c {
            // FC_BYTE_COUNT_POINTER
            return Err(BAD);
        }
        // The count names a single [in] integer parameter. The caller's
        // precomputed MaxCount is also supported for non-interpreted stubs.
        let count = Bound::parse(format, 2)?;
        if !matches!(
            count,
            Bound::Correlation {
                ty: 0x23 | 0x24 | 0x26..=0x29,
                op: 0,
                offset: 0..
            }
        ) {
            return Err(UNSUPPORTED);
        }
        let stride = match read::<u8>(stub, CORR_INCREMENT)? {
            0 => 4,
            // An [in] value is already available on a synchronous reply.
            // Async/split correlations need a different argument stack.
            2 if read::<u16>(format, 6)? == 1 => 6,
            _ => return Err(UNSUPPORTED),
        };
        let (pointee, native) = if ty == 0x5c {
            // FC_PAD
            // The inline pointee description follows the count. MIDL
            // forbids conformant structures/arrays and size attributes
            // here. Graphs requiring nested allocations need an arena.
            let target = format.checked_add(2 + stride).ok_or(BAD)?;
            let kind = match read::<u8>(target, 0)? {
                0x15 => Kind::SimpleStruct,
                0x1d | 0x1e => Kind::FixedArray,
                _ => return Err(UNSUPPORTED),
            };
            let (_, native) = values::flat_arm(stub, target)?;
            (Pointee::Flat(kind, target), native)
        } else {
            (Pointee::Scalar(ty), scalar_layout(ty)?.1)
        };
        Ok(Self { count, pointee, native })
    }

    unsafe fn check(&self, stub: usize, memory: usize, writing: bool) -> Result<()> {
        if memory == 0 {
            return Err(NULL_REF);
        }
        if read::<u8>(stub, CORR_INCREMENT)? != 0 && read::<usize>(stub, STACK_TOP)? == 0 {
            // A robust descriptor needs independent proof of the capacity.
            // Earlier wire operations can have overwritten MaxCount.
            return Err(BAD);
        }
        let available = self.count.get(stub, 0, false)?;
        if available > u32::MAX as usize
            || (matches!(self.count, Bound::Correlation { ty: 0x28, .. }) && available > i32::MAX as usize)
        {
            return Err(INVALID_BOUND);
        }
        // The limit applies to native storage. FC_INT3264, for example,
        // needs eight bytes in the caller's buffer and four on the wire.
        if available < self.native {
            return Err(TOO_SMALL);
        }
        access(memory, self.native, writing)
    }
}

pub(in super::super) unsafe fn buffer_size(stub: usize, memory: usize, format: usize) -> Result<()> {
    let desc = Descriptor::parse(stub, format)?;
    desc.check(stub, memory, false)?;
    match desc.pointee {
        Pointee::Scalar(fc) => {
            access(stub, LENGTH + 4, true)?;
            let width = scalar_layout(fc)?.0 as u32;
            let length = read::<u32>(stub, LENGTH)?
                .checked_next_multiple_of(width)
                .and_then(|n| n.checked_add(width))
                .ok_or(BAD)?;
            set(stub, LENGTH, length);
            Ok(())
        }
        Pointee::Flat(kind, target) => values::buffer_size(kind, stub, memory, target),
    }
}

pub(in super::super) unsafe fn marshal(stub: usize, memory: usize, format: usize) -> Result<*mut u8> {
    let desc = Descriptor::parse(stub, format)?;
    desc.check(stub, memory, false)?;
    // The [in] byte count is a separate argument. A top-level reference
    // adds neither a second length nor a unique pointer ID to the reply.
    match desc.pointee {
        Pointee::Scalar(fc) => simple(stub, memory, fc, true)?,
        Pointee::Flat(kind, target) => return values::marshal(kind, stub, memory, target),
    }
    Ok(ptr::null_mut())
}

pub(in super::super) unsafe fn unmarshal(stub: usize, slot: usize, format: usize, force: bool) -> Result<*mut u8> {
    let desc = Descriptor::parse(stub, format)?;
    if force || read::<u8>(stub, IS_CLIENT)? == 0 {
        return Err(UNSUPPORTED);
    }
    let memory = read::<usize>(slot, 0)?;
    desc.check(stub, memory, true)?;
    if memory < slot.checked_add(size_of::<usize>()).ok_or(BAD)? && slot < memory.checked_add(desc.native).ok_or(BAD)? {
        return Err(BAD);
    }
    match desc.pointee {
        Pointee::Scalar(fc) => simple(stub, memory, fc, false)?,
        Pointee::Flat(kind, target) => {
            // The caller always owns and reuses the original destination.
            let mut destination = memory;
            values::unmarshal(kind, stub, ptr::from_mut(&mut destination) as usize, target, false)?;
        }
    }
    Ok(ptr::null_mut())
}

pub(in super::super) unsafe fn free(stub: usize, memory: usize, format: usize) -> Result<()> {
    let desc = Descriptor::parse(stub, format)?;
    if memory == 0 || read::<u8>(stub, IS_CLIENT)? != 0 {
        // A client can reuse its contiguous buffer across repeated calls.
        return Ok(());
    }
    let [start, end] = read::<[usize; 2]>(stub, 16)?;
    if (start..=end).contains(&memory) {
        return Ok(()); // Borrowed RPC input.
    }
    // Server [out] allocations use the stub's free function. Refuse to
    // release a stack object or an untracked private allocation. Cleanup
    // must also work after a reply failed its byte-count check.
    let deallocator = read::<usize>(stub, DEALLOCATOR)?;
    access(memory, desc.native, true)?;
    if !crate::heap::size(memory as *mut _).is_some_and(|size| size >= desc.native) {
        return Err(BAD);
    }
    ss::check_block(deallocator, memory, desc.native)?;
    ss::free_callback(deallocator, memory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::rpcrt4 as rpc;

    const BUFFER: usize = 8;
    const END: usize = 24;
    const MAX_COUNT: usize = 104;

    struct Fixture {
        _arena: Box<[u64; 80]>,
        stub: usize,
        stack: usize,
        slot: usize,
        memory: usize,
        format: usize,
        wire: usize,
    }

    impl Fixture {
        unsafe fn new(bytes: &[u8], capacity: u32) -> Self {
            let mut arena = Box::new([0u64; 80]);
            let wire = arena.as_mut_ptr() as usize;
            let stub = wire + 65;
            let stack = stub + 400;
            let slot = stack + 24;
            let memory = slot + 8;
            let format = memory + 48;
            assert!(bytes.len() <= 64);
            ptr::copy_nonoverlapping(bytes.as_ptr(), format as *mut u8, bytes.len());
            set(wire, 0, [0xa5u8; 64]);
            set(stub, BUFFER, [wire + 1, wire, wire + 64]);
            set(stub, LENGTH, 1u32);
            set(stub, STACK_TOP, stack);
            set(stack, 8, capacity);
            set(slot, 0, memory);
            set(memory, 0, [0xccu8; 48]);
            Self {
                _arena: arena,
                stub,
                stack,
                slot,
                memory,
                format,
                wire,
            }
        }
    }

    #[test]
    fn win64_entries_and_reference_round_trip() {
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) = rpc::NdrByteCountPointerBufferSize;
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> *mut u8 = rpc::NdrByteCountPointerMarshall;
        let _: unsafe extern "win64" fn(*mut u8, *mut *mut u8, *const u8, u8) -> *mut u8 =
            rpc::NdrByteCountPointerUnmarshall;
        let _: unsafe extern "win64" fn(*mut u8, *mut u8, *const u8) = rpc::NdrByteCountPointerFree;
        for (name, entry) in [
            (
                "NdrByteCountPointerBufferSize",
                rpc::NdrByteCountPointerBufferSize as *const (),
            ),
            (
                "NdrByteCountPointerMarshall",
                rpc::NdrByteCountPointerMarshall as *const (),
            ),
            (
                "NdrByteCountPointerUnmarshall",
                rpc::NdrByteCountPointerUnmarshall as *const (),
            ),
            ("NdrByteCountPointerFree", rpc::NdrByteCountPointerFree as *const ()),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(entry), "{name}");
        }
        unsafe {
            let f = Fixture::new(&[0x2c, 0xb8, 0x29, 0, 8, 0], 8);
            set(f.memory, 0, 0x1234_5678_8000_0011u64);
            let stub = f.stub as *mut u8;
            let format = f.format as *const u8;
            rpc::NdrByteCountPointerBufferSize(stub, f.memory as *const _, format);
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(8));
            assert_eq!(
                rpc::NdrByteCountPointerMarshall(stub, f.memory as *const _, format),
                ptr::null_mut()
            );
            assert_eq!(read::<[u32; 3]>(f.wire, 0), Ok([0xa5, 0x8000_0011, 0xa5a5_a5a5]));
            set(f.stub, IS_CLIENT, 1u8);
            set(f.stub, BUFFER, f.wire + 1);
            set(f.memory, 0, 0u64);
            assert_eq!(
                rpc::NdrByteCountPointerUnmarshall(stub, f.slot as *mut _, format, 0),
                ptr::null_mut()
            );
            assert_eq!(read::<usize>(f.slot, 0), Ok(f.memory));
            assert_eq!(read::<u64>(f.memory, 0), Ok(0xffff_ffff_8000_0011));
            assert_eq!(read::<u8>(f.memory, 8), Ok(0xcc));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 8));
            assert_eq!(read::<usize>(f.stub, 312), Ok(0)); // no NdrAllocate
        }
    }

    #[test]
    fn capacity_and_wire_bounds_fail_before_commit() {
        unsafe {
            let f = Fixture::new(&[0x2c, 0x0d, 0x28, 0, 8, 0], 2); // ENUM16 uses 4 native bytes
            assert_eq!(buffer_size(f.stub, f.memory, f.format), Err(TOO_SMALL));
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(1));
            assert_eq!(marshal(f.stub, f.memory, f.format), Err(TOO_SMALL));
            assert_eq!(read::<[u8; 8]>(f.wire, 0), Ok([0xa5; 8]));
            set(f.stub, IS_CLIENT, 1u8);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(TOO_SMALL));
            set(f.stack, 8, u32::MAX);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(INVALID_BOUND));
            set(f.stack, 8, 4u32);
            set(f.stub, END, f.wire + 3);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(BAD));
            assert_eq!(read::<u32>(f.memory, 0), Ok(0xcccc_cccc));
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
            set(f.stub, STACK_TOP, 0usize);
            set(f.stub, MAX_COUNT, 4usize); // legacy stub supplied its count directly
            buffer_size(f.stub, f.memory, f.format).unwrap();
            assert_eq!(read::<u32>(f.stub, LENGTH), Ok(4));
            set(f.stub, LENGTH, u32::MAX);
            assert_eq!(buffer_size(f.stub, f.memory, f.format), Err(BAD));
            set(f.slot, 0, 0usize);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(NULL_REF));
            assert_eq!(read::<usize>(f.stub, 312), Ok(0));
        }
    }

    #[test]
    fn robust_fixed_pointees_require_an_independent_stack_capacity() {
        unsafe {
            for body in [
                [0x15u8, 3, 8, 0, 8, 8, 0x5b, 0x5c],  // two LONGs
                [0x1d, 3, 8, 0, 8, 0x5b, 0x5c, 0x5c], // LONG[2]
                [0x1e, 3, 8, 0, 0, 0, 8, 0x5b],
            ] {
                let f = Fixture::new(&[0x2c, 0x5c, 0x27, 0, 8, 0, 1, 0], 8);
                set(f.format, 8, body);
                set(f.stub, CORR_INCREMENT, 2u8);
                set(f.memory, 0, *b"abcdEFGH");
                buffer_size(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<u32>(f.stub, LENGTH), Ok(12));
                marshal(f.stub, f.memory, f.format).unwrap();
                assert_eq!(read::<[u8; 8]>(f.wire, 4), Ok(*b"abcdEFGH"));
                set(f.stub, IS_CLIENT, 1u8);
                set(f.stub, STACK_TOP, 0usize);
                set(f.stub, MAX_COUNT, 8usize);
                set(f.stub, BUFFER, f.wire + 1);
                set(f.memory, 0, [0u8; 8]);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(BAD));
                set(f.stub, STACK_TOP, f.stack);
                set(f.stack, 8, 7u16);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(TOO_SMALL));
                set(f.stack, 8, 8u16);
                unmarshal(f.stub, f.slot, f.format, false).unwrap();
                assert_eq!(read::<[u8; 8]>(f.memory, 0), Ok(*b"abcdEFGH"));
                assert_eq!(read::<u8>(f.memory, 8), Ok(0xcc));
                assert_eq!(read::<usize>(f.slot, 0), Ok(f.memory));
            }
        }
    }

    #[test]
    fn free_preserves_client_and_borrowed_buffers_and_releases_owned_server_output() {
        unsafe {
            let f = Fixture::new(&[0x2c, 8, 0x29, 0, 8, 0], 1);
            let allocation = rpc::NdrOleAllocate(4);
            assert!(!allocation.is_null());
            let memory = allocation as usize;
            set(memory, 0, 0x1122_3344u32);
            set(f.stub, DEALLOCATOR, rpc::NdrOleFree as *const () as usize);
            set(f.stub, IS_CLIENT, 1u8);
            rpc::NdrByteCountPointerFree(f.stub as *mut _, memory as *mut _, f.format as *const _);
            assert!(crate::heap::size(allocation).is_some());
            set(f.stub, IS_CLIENT, 0u8);
            set(f.stub, 16, [memory, memory + 4]);
            free(f.stub, memory, f.format).unwrap();
            assert!(crate::heap::size(allocation).is_some());
            assert_eq!(read::<u32>(memory, 0), Ok(0x1122_3344));
            set(f.stub, 16, [f.wire, f.wire + 64]);
            assert_eq!(free(f.stub, f.memory, f.format), Err(BAD));
            assert_eq!(marshal(f.stub, memory, f.format), Err(TOO_SMALL));
            free(f.stub, memory, f.format).unwrap();
            assert!(crate::heap::size(allocation).is_none());
        }
    }

    #[test]
    fn unsupported_correlations_and_pointer_graphs_do_not_modify_output() {
        unsafe {
            let f = Fixture::new(&[0x2c, 8, 0x29, 0, 8, 0], 16);
            set(f.stub, IS_CLIENT, 1u8);
            assert_eq!(unmarshal(f.stub, f.slot, f.format, true), Err(UNSUPPORTED));
            set(f.stub, CORR_INCREMENT, 2u8);
            for flags in [0u16, 2, 3, 5, 9, 0x101] {
                set(f.format, 6, flags);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(UNSUPPORTED));
            }
            set(f.stub, CORR_INCREMENT, 0u8);
            set(f.format, 1, 0x5cu8);
            for unsupported in [0x16u8, 0x17, 0x1b, 0x1c, 0x21, 0x2c] {
                set(f.format, 6, unsupported);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(UNSUPPORTED));
            }
            set(f.format, 1, 8u8);
            for ty in [0x08u8, 0x18, 0x2b, 0x40] {
                set(f.format, 2, ty);
                assert_eq!(unmarshal(f.stub, f.slot, f.format, false), Err(UNSUPPORTED));
            }
            assert_eq!(read::<usize>(f.stub, BUFFER), Ok(f.wire + 1));
            assert_eq!(read::<u64>(f.memory, 0), Ok(0xcccc_cccc_cccc_cccc));
            assert_eq!(read::<usize>(f.stub, 312), Ok(0));
        }
    }
}
