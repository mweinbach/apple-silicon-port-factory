//! Win11 26100.712 sspicli.dll: 12ff0, 12d40 -> 14230, 131b4, 10290.
//! Callers use the allocation flag to balance nested uses of the same TLS
//! record. Only the address bytes and flags are supported, not logon or RPC.

use crate::heap::ProcessView;
use crate::kernel32::guest::{RecordInput, WatchedDword};
use crate::kernel32::threads::{TlsGetValue, TlsSetValue};
use crate::{teb, thread};
use std::ptr::null_mut;

const INVALID: i32 = 0x8009_035du32 as i32;
const NO_MEMORY: i32 = 0x8009_0300u32 as i32;
const ADDRESS_SIZE: usize = 0x20;
const RECORD_SIZE: usize = 0x30;
static SLOT: thread::RuntimeTls = thread::RuntimeTls::new();

enum Update {
    Flags(u32),
    Address(*const u8, usize),
}

unsafe fn set(update: Update, allocated: *mut u32) -> i32 {
    let _defer = thread::TerminateDeferGuard::enter();
    let Some(out) = WatchedDword::capture(allocated) else { return INVALID };
    if !out.write(0) {
        return INVALID;
    }
    let mut bytes = [0u8; ADDRESS_SIZE];
    let (offset, len) = match update {
        Update::Flags(flags) => {
            bytes[..4].copy_from_slice(&flags.to_le_bytes());
            (ADDRESS_SIZE, 4)
        }
        Update::Address(ptr, len) => {
            if len > ADDRESS_SIZE {
                return NO_MEMORY;
            }
            if len != 0 && !RecordInput::new(ptr as usize, len)
                .is_some_and(|input| input.copy(ptr, &mut bytes[..len]))
            {
                return INVALID;
            }
            (0, len)
        }
    };
    let Some(slot) = SLOT.index() else {
        teb::set_last_error(crate::types::err::ERROR_NOT_ENOUGH_MEMORY);
        return NO_MEMORY;
    };
    // Neither the guest-editable TLS slot nor the embedded target pointer
    // at +0x28 establishes ownership.
    let thread = thread::ensure_current_thread_object();
    let mut owner = thread::defer_lock(&thread.sspi_call);
    if TlsGetValue(slot) != owner.as_ref().map_or(null_mut(), ProcessView::as_ptr) {
        return INVALID;
    }
    if owner.is_none() {
        let Some(view) = ProcessView::new(RECORD_SIZE) else {
            teb::set_last_error(crate::types::err::ERROR_NOT_ENOUGH_MEMORY);
            return NO_MEMORY;
        };
        if TlsSetValue(slot, view.as_ptr()) == 0 {
            return NO_MEMORY;
        }
        if !out.write(1) {
            TlsSetValue(slot, null_mut());
            return INVALID;
        }
        *owner = Some(view);
    }
    let dst = owner.as_ref().unwrap().as_ptr().cast::<u8>().add(offset);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len);
    0
}

pub unsafe extern "win64" fn SeciAllocateAndSetCallFlags(flags: u32, allocated: *mut u32) -> i32 {
    set(Update::Flags(flags), allocated)
}

pub unsafe extern "win64" fn SeciAllocateAndSetIPAddress(
    address: *const u8,
    len: u32,
    allocated: *mut u32,
) -> i32 {
    if address.is_null() {
        return INVALID;
    }
    set(Update::Address(address, len as usize), allocated)
}

pub unsafe extern "win64" fn SeciFreeCallContext() {
    let _defer = thread::TerminateDeferGuard::enter();
    if let Some(slot) = SLOT.index() {
        // TlsGetValue clears LastError even for an empty slot.
        if !TlsGetValue(slot).is_null() {
            TlsSetValue(slot, null_mut());
        }
        if let Some(thread) = thread::current_thread_object() {
            thread::defer_lock(&thread.sspi_call).take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{LocalAlloc, LocalFree, LocalSize};

    #[test]
    fn nested_calls_keep_the_record_and_short_updates_keep_the_tail() {
        unsafe {
            let mut allocated = 9;
            teb::set_last_error(41);
            assert_eq!(SeciAllocateAndSetIPAddress(std::ptr::null(), 0, &mut allocated), INVALID);
            assert_eq!((allocated, teb::last_error()), (9, 41));
            let ip = [0xabu8; ADDRESS_SIZE];
            assert_eq!(SeciAllocateAndSetIPAddress(ip.as_ptr(), 33, &mut allocated), NO_MEMORY);
            assert_eq!((allocated, teb::last_error()), (0, 41));
            assert_eq!(SeciAllocateAndSetIPAddress(ip.as_ptr(), 32, &mut allocated), 0);
            assert_eq!((allocated, teb::last_error()), (1, 0));
            let slot = SLOT.index().unwrap();
            let rec = TlsGetValue(slot).cast::<u8>();
            assert_eq!(LocalSize(rec.cast()), RECORD_SIZE);
            assert_eq!(SeciAllocateAndSetCallFlags(0x78563412, &mut allocated), 0);
            assert_eq!(allocated, 0);
            assert_eq!(SeciAllocateAndSetIPAddress([2].as_ptr(), 1, &mut allocated), 0);
            assert_eq!(rec.read(), 2);
            assert_eq!(rec.add(31).read(), 0xab);
            assert_eq!(rec.add(32).cast::<u32>().read_unaligned(), 0x78563412);
            SeciFreeCallContext();
            teb::set_last_error(42);
            SeciFreeCallContext();
            assert_eq!(teb::last_error(), 0);
            assert!(TlsGetValue(slot).is_null());
        }
    }

    #[test]
    fn tampered_tls_and_target_never_transfer_ownership() {
        unsafe {
            let mut allocated = 0;
            assert_eq!(SeciAllocateAndSetCallFlags(7, &mut allocated), 0);
            let slot = SLOT.index().unwrap();
            let rec = TlsGetValue(slot);
            let other = LocalAlloc(0x40, RECORD_SIZE);
            assert!(!other.is_null());
            assert!(!thread::tls_free(slot));
            assert_eq!(LocalFree(rec), rec);
            rec.cast::<u8>().add(0x28).cast::<usize>().write_unaligned(other as usize);
            TlsSetValue(slot, other);
            assert_eq!(SeciAllocateAndSetCallFlags(8, &mut allocated), INVALID);
            assert_eq!(other.cast::<u8>().add(0x20).read(), 0);
            SeciFreeCallContext();
            assert!(!crate::heap::borrowed(rec));
            assert_eq!(LocalSize(other), RECORD_SIZE);
            assert!(LocalFree(other).is_null());
        }
    }

    #[test]
    fn thread_exit_reclaims_an_abandoned_record_even_if_tls_was_cleared() {
        let address = std::thread::spawn(|| unsafe {
            let mut allocated = 0;
            assert_eq!(SeciAllocateAndSetCallFlags(7, &mut allocated), 0);
            let slot = SLOT.index().unwrap();
            let rec = TlsGetValue(slot);
            assert!(crate::heap::borrowed(rec));
            assert_ne!(TlsSetValue(slot, null_mut()), 0);
            assert_eq!(SeciAllocateAndSetCallFlags(8, &mut allocated), INVALID);
            rec as usize
        }).join().unwrap();
        assert!(!crate::heap::borrowed(address as _));
    }
}
