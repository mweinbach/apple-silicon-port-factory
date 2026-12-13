//! Checked NDR32 stub memory and backing storage. The MIDL_STUB_MESSAGE
//! and RPC_MESSAGE layouts follow Wine 12.0-rc2 include/rpcndr.h and
//! include/rpcdcep.h. No RPC interpreter or channel is required to marshal
//! to a local buffer.

pub(super) mod full_pointer;
pub(super) mod stub;

use super::{BAD_STUB_DATA as BAD, CANNOT_SUPPORT as UNSUPPORTED};
use crate::kernel32::memory::inaccessible;
use std::ptr;

type Result<T> = std::result::Result<T, i32>;

// Cap guest-controlled scratch for arrays, pointer tables and wire buffers.
const LIMIT: usize = 16 << 20;

unsafe fn read<T: Copy>(base: usize, offset: usize) -> Result<T> {
    if base == 0 {
        return Err(BAD);
    }
    let field = base.checked_add(offset).ok_or(BAD)? as *const T;
    if super::readable_slot(field) {
        Ok(field.read_unaligned())
    } else {
        Err(BAD)
    }
}

// The public descriptor can be copied, shortened or overwritten by the
// caller. Keep ownership and the requested size out of the guest fields.
pub(super) mod message {
    use super::{read, Result, BAD, LIMIT};
    use super::super::{binding, writable_slot, INVALID_ARG, OUT_OF_MEMORY};
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    struct Storage {
        data: Vec<u64>, // Eight-byte aligned, including for zero-length buffers
        length: u32,
    }

    static OWNED: LazyLock<Mutex<HashMap<usize, Storage>>> = LazyLock::new(Default::default);

    pub(super) unsafe fn get_for_stub(msg: usize, handle: usize, size: u32) -> Result<usize> {
        binding::validate(handle)?;
        if size as usize > LIMIT || !writable_slot(msg as *mut [u8; 80]) {
            return Err(BAD);
        }
        let mut data = Vec::new();
        let words = (size as usize).max(1).div_ceil(8);
        data.try_reserve_exact(words).map_err(|_| OUT_OF_MEMORY)?;
        data.resize(words, 0u64);
        let address = data.as_mut_ptr() as usize;
        let mut registry = crate::thread::defer_lock(&OWNED);
        if let Some(existing) = registry.get(&msg) {
            if read::<usize>(msg, 16)? != existing.data.as_ptr() as usize {
                return Err(INVALID_ARG);
            }
        }
        registry.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        registry.insert(msg, Storage { data, length: size });
        (msg as *mut usize).write_unaligned(handle);
        ((msg + 16) as *mut usize).write_unaligned(address);
        ((msg + 24) as *mut u32).write_unaligned(size);
        Ok(address)
    }

    pub(super) unsafe fn owned_bounds(msg: usize) -> Result<(usize, usize)> {
        let start = read::<usize>(msg, 16)?;
        let length = read::<u32>(msg, 24)?;
        let registry = crate::thread::defer_lock(&OWNED);
        let storage = registry.get(&msg).ok_or(BAD)?;
        if length > storage.length || start != storage.data.as_ptr() as usize {
            return Err(BAD);
        }
        Ok((start, start.checked_add(length as usize).ok_or(BAD)?))
    }

    pub(in super::super) unsafe fn release(msg: usize) -> Result<()> {
        let address = read::<usize>(msg, 16)?;
        let mut registry = crate::thread::defer_lock(&OWNED);
        let storage = registry.get(&msg).ok_or(INVALID_ARG)?;
        if address != storage.data.as_ptr() as usize {
            return Err(INVALID_ARG);
        }
        registry.remove(&msg);
        Ok(())
    }
}
