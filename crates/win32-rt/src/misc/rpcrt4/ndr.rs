//! Checked NDR32 stub memory and backing storage. The MIDL_STUB_MESSAGE
//! and RPC_MESSAGE layouts follow Wine 12.0-rc2 include/rpcndr.h and
//! include/rpcdcep.h. No RPC interpreter or channel is required to marshal
//! to a local buffer.

pub(super) mod bytecount;
pub(super) mod convert;
pub(super) mod full_pointer;
pub(super) mod stub;
pub(super) mod usermarshal;
pub(super) mod xmit;

use super::{BAD_STUB_DATA as BAD, CANNOT_SUPPORT as UNSUPPORTED};
use std::ptr;

type Result<T> = std::result::Result<T, i32>;

// Cap guest-controlled scratch for arrays, pointer tables and wire buffers.
pub(super) const LIMIT: usize = 16 << 20;

pub(super) unsafe fn read<T: Copy>(base: usize, offset: usize) -> Result<T> {
    if base == 0 {
        return Err(BAD);
    }
    let field = base.checked_add(offset).ok_or(BAD)? as *const T;
    // Preserve the original allocation limit across a member offset.
    // Probing only the final field would miss short heap descriptors.
    if super::readable_slot(field)
        && (offset == 0
            || crate::heap::size(base as _).is_none_or(|n| n.saturating_sub(offset) >= size_of::<T>()))
    {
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
        owner: usize,
        data: Vec<u64>, // Eight-byte aligned, including for zero-length buffers
        length: u32,
    }

    type Bounds = (usize, usize);

    impl Storage {
        fn extent(&self) -> Bounds {
            let start = self.data.as_ptr() as usize;
            (start, start + std::mem::size_of_val(self.data.as_slice()))
        }
    }

    static OWNED: LazyLock<Mutex<HashMap<usize, Storage>>> = LazyLock::new(Default::default);

    pub(super) unsafe fn get_for_stub(
        owner: usize,
        msg: usize,
        handle: usize,
        size: u32,
    ) -> Result<(usize, Option<Bounds>)> {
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
            if existing.owner != owner || read::<usize>(msg, 16)? != existing.data.as_ptr() as usize {
                return Err(INVALID_ARG);
            }
        }
        registry.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        let old = registry.insert(msg, Storage { owner, data, length: size });
        (msg as *mut usize).write_unaligned(handle);
        ((msg + 16) as *mut usize).write_unaligned(address);
        ((msg + 24) as *mut u32).write_unaligned(size);
        Ok((address, old.map(|storage| storage.extent())))
    }

    pub(super) unsafe fn owned_bounds(owner: usize, msg: usize) -> Result<Bounds> {
        let start = read::<usize>(msg, 16)?;
        let length = read::<u32>(msg, 24)?;
        let registry = crate::thread::defer_lock(&OWNED);
        let storage = registry.get(&msg).ok_or(BAD)?;
        if storage.owner != owner || length > storage.length || start != storage.data.as_ptr() as usize {
            return Err(BAD);
        }
        Ok((start, start.checked_add(length as usize).ok_or(BAD)?))
    }

    pub(in super::super) unsafe fn release(owner: usize, msg: usize) -> Result<Bounds> {
        let address = read::<usize>(msg, 16)?;
        let mut registry = crate::thread::defer_lock(&OWNED);
        let storage = registry.get(&msg).ok_or(INVALID_ARG)?;
        if storage.owner != owner || address != storage.data.as_ptr() as usize {
            return Err(INVALID_ARG);
        }
        let retired = storage.extent();
        registry.remove(&msg);
        Ok(retired)
    }
}
