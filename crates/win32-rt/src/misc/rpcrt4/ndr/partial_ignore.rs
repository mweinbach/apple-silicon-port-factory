//! MIDL `[partial_ignore]` NDR32 helper routines.
//! Signatures from Windows SDK <rpcndr.h> and semantics from Microsoft Learn
//! `[partial_ignore]` attribute documentation:
//! - Client transmits only a 4-byte non-null presence indicator without reading `*pMemory`.
//! - Server unmarshals the indicator into `*ppMemory` (NULL vs non-null marker).
//! - Server initialize allocates zeroed storage via `MIDL_STUB_MESSAGE::pfnAllocate`
//!   when `*ppMemory` is non-null, supporting fixed-size NDR32 descriptors.

use super::{read, stub, Result, BAD, LIMIT, UNSUPPORTED};
use std::ptr;

pub(in super::super) unsafe fn client_buffer_size(stub_msg: usize, _memory: usize) -> Result<()> {
    stub::access(stub_msg, 44, true)?;
    let next = read::<u32>(stub_msg, 40)?
        .checked_next_multiple_of(4)
        .and_then(|n| n.checked_add(4))
        .ok_or(BAD)?;
    stub::set(stub_msg, 40, next);
    Ok(())
}

pub(in super::super) unsafe fn client_marshall(stub_msg: usize, memory: usize) -> Result<()> {
    let range = stub::window(stub_msg, 4, 4, true)?;
    let indicator = u32::from(memory != 0);
    (range.aligned as *mut u32).write_unaligned(indicator);
    stub::set(stub_msg, 8, range.next);
    Ok(())
}

pub(in super::super) unsafe fn server_unmarshall(
    stub_msg: usize,
    memory_slot: usize,
) -> Result<()> {
    stub::access(memory_slot, size_of::<usize>(), true)?;
    let range = stub::window(stub_msg, 4, 4, false)?;
    let indicator = (range.aligned as *const u32).read_unaligned();
    stub::set(stub_msg, 8, range.next);
    let marker: usize = if indicator != 0 { 1 } else { 0 };
    stub::set(memory_slot, 0, marker);
    Ok(())
}

unsafe fn format_memory_size(format: usize, depth: usize) -> Result<usize> {
    if depth > 8 || format == 0 {
        return Err(BAD);
    }
    let code = read::<u8>(format, 0)?;
    match code {
        0x01..=0x10 | 0xb8 | 0xb9 => {
            if code == 0x0f {
                return Ok(size_of::<usize>());
            }
            let (_, memory) = stub::scalar_layout(code)?;
            Ok(memory)
        }
        // FC_RP / FC_UP / FC_OP / FC_FP: if simple pointer (attr & 0x08),
        // the inline type follows at +2; otherwise relative i16 offset at +2.
        0x11..=0x14 => {
            let attr = read::<u8>(format, 1)?;
            if attr & 0x08 != 0 {
                let target = read::<u8>(format, 2)?;
                let (_, memory) = stub::scalar_layout(target)?;
                Ok(memory)
            } else {
                let offset = read::<i16>(format, 2)? as isize;
                let next = format.checked_add(2).ok_or(BAD)?.wrapping_add_signed(offset);
                format_memory_size(next, depth + 1)
            }
        }
        // FC_STRUCT / FC_PSTRUCT / FC_BOGUS_STRUCT: 2-byte memory size at +2.
        0x15 | 0x16 | 0x1a => Ok(usize::from(read::<u16>(format, 2)?)),
        // FC_SMFARRAY: 2-byte total size at +2; FC_LGFARRAY: 4-byte total size at +2.
        0x1d => Ok(usize::from(read::<u16>(format, 2)?)),
        0x1e => Ok(read::<u32>(format, 2)? as usize),
        _ => Err(UNSUPPORTED),
    }
}

pub(in super::super) unsafe fn server_initialize(
    stub_msg: usize,
    memory_slot: usize,
    format: usize,
) -> Result<()> {
    stub::access(memory_slot, size_of::<usize>(), true)?;
    if read::<usize>(memory_slot, 0)? == 0 {
        return Ok(());
    }
    let bytes = format_memory_size(format, 0)?;
    if bytes > LIMIT {
        return Err(BAD);
    }
    let alloc_len = bytes.max(1);
    let block = stub::allocate(stub_msg, alloc_len)?;
    ptr::write_bytes(block, 0, alloc_len);
    stub::set(memory_slot, 0, block as usize);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super as rpc;
    use super::*;

    #[test]
    fn partial_ignore_roundtrips_null_and_non_null_out_pointers() {
        unsafe {
            let mut msg = [0u8; 80];
            let mut stub_buf = [0u8; 400];
            let mut wire = [0xaau8; 32];
            let mut desc = [
                0usize,
                rpc::NdrRpcSsDefaultAllocate as *const () as usize,
                rpc::NdrRpcSsDefaultFree as *const () as usize,
            ];
            let msg_ptr = msg.as_mut_ptr() as usize;
            let stub_ptr = stub_buf.as_mut_ptr() as usize;
            let desc_ptr = desc.as_mut_ptr() as usize;
            let wire_ptr = wire.as_mut_ptr() as usize;
            stub::set(msg_ptr, 16, wire_ptr);
            stub::set(msg_ptr, 24, 32u32);
            stub::initialize(msg_ptr, stub_ptr, desc_ptr, None).unwrap();

            // Client buffer size aligns to 4 and adds 4 bytes per indicator.
            stub::set(stub_ptr, 40, 1u32);
            assert_eq!(client_buffer_size(stub_ptr, 0), Ok(()));
            assert_eq!(read::<u32>(stub_ptr, 40), Ok(8));
            assert_eq!(client_buffer_size(stub_ptr, 0x1234), Ok(()));
            assert_eq!(read::<u32>(stub_ptr, 40), Ok(12));

            // Client marshal writes 0 for NULL and 1 for non-null (even invalid target addr).
            assert_eq!(client_marshall(stub_ptr, 0), Ok(()));
            assert_eq!(client_marshall(stub_ptr, 0xdead_beef), Ok(()));
            let base = (wire_ptr + 3) & !3;
            assert_eq!((base as *const u32).read_unaligned(), 0);
            assert_eq!(((base + 4) as *const u32).read_unaligned(), 1);

            // Reset cursor to unmarshal both slots on server side.
            stub::set(stub_ptr, 8, wire_ptr);
            let mut slot_raw = [0x55u8; 18];
            let slot_null = slot_raw.as_mut_ptr().add(1) as usize;
            let slot_some = slot_raw.as_mut_ptr().add(9) as usize;
            assert_eq!(server_unmarshall(stub_ptr, slot_null), Ok(()));
            assert_eq!(server_unmarshall(stub_ptr, slot_some), Ok(()));
            assert_eq!(read::<usize>(slot_null, 0), Ok(0));
            assert_eq!(read::<usize>(slot_some, 0), Ok(1));

            // Format: FC_UP (0x12), FC_SIMPLE_POINTER (0x08), FC_LONG (0x08)
            let fmt_up_long = [0x12u8, 0x08, 0x08, 0x5c];
            assert_eq!(
                server_initialize(stub_ptr, slot_null, fmt_up_long.as_ptr() as usize),
                Ok(())
            );
            assert_eq!(read::<usize>(slot_null, 0), Ok(0));
            assert_eq!(
                server_initialize(stub_ptr, slot_some, fmt_up_long.as_ptr() as usize),
                Ok(())
            );
            let allocated = read::<usize>(slot_some, 0).unwrap();
            assert_ne!(allocated, 0);
            assert_ne!(allocated, 1);
            assert_eq!((allocated as *const u32).read_unaligned(), 0);
            assert_eq!((slot_raw[0], slot_raw[17]), (0x55, 0x55));

            // Unsupported dynamic conformant array format fails honestly.
            let mut dyn_slot = 1usize;
            let fmt_carray = [0x1bu8, 0x03, 0x04, 0x00];
            assert_eq!(
                server_initialize(
                    stub_ptr,
                    &mut dyn_slot as *mut usize as usize,
                    fmt_carray.as_ptr() as usize,
                ),
                Err(UNSUPPORTED)
            );
            assert_eq!(dyn_slot, 1);
            rpc::NdrRpcSsDefaultFree(allocated as _);
        }
    }
}
