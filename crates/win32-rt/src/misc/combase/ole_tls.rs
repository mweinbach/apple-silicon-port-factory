//! Win64 TEB view of COM's thread data. Layout from Wine 12.0-rc2
//! dlls/combase/{combase_private.h,combase.c} and include/winternl.h.
//! Copyright 2005 Juan Lang and 2005-06 Robert Shearman for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The runtime owns the COM objects. This optional guest-visible allocation
//! mirrors supported fields and never supplies references for teardown.

use super::{
    current_context_token, ole32, CALL_CANCEL_DEPTH, CALL_CONTEXT, CO_E_NOT_SUPPORTED, E_UNEXPECTED,
};
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use std::cell::Cell;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

pub(super) const RESERVED_FOR_OLE: usize = 0x1758;
pub(super) const ERROR_OFFSET: usize = offset_of!(TlsData, error_info);
const _: () = assert!(RESERVED_FOR_OLE + 8 <= crate::teb::TEB_SIZE);

#[repr(C)]
struct TlsData {
    apartment: usize,
    error_info: usize,
    sequence: u32,
    flags: u32,
    reserved0: usize,
    com_refs: u32,
    ole_refs: u32,
    causality: [u8; 16],
    pending_client: i32,
    pending_server: i32,
    reserved1: u32,
    context: usize,
    call_state: usize,
    reserved2: [u32; 46],
    cancel_object: usize,
    state: usize,
    spies: [usize; 2],
    spies_lock: u32,
    cancel_count: u32,
    implicit_mta: usize,
}

const _: () = {
    assert!(size_of::<TlsData>() == 320);
    assert!(offset_of!(TlsData, context) == 72);
    assert!(offset_of!(TlsData, spies) == 288);
    assert!(offset_of!(TlsData, cancel_count) == 308);
};

struct Owner(Cell<*mut TlsData>);

impl Owner {
    unsafe fn clear(&self) {
        let p = self.0.replace(null_mut());
        if !p.is_null() && crate::heap::size(p.cast()) == Some(size_of::<TlsData>()) {
            crate::heap::free(p.cast());
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // A late host thread destructor must not adopt a new TEB or dispatch
        // guest code. Normal guest teardown clears the slot before this.
        unsafe { self.clear() }
    }
}

thread_local! {
    static DATA: Owner = const { Owner(Cell::new(null_mut())) };
}

fn update(write: impl FnOnce(*mut TlsData)) {
    let _ = DATA.try_with(|data| unsafe {
        let p = data.0.get();
        if !p.is_null()
            && crate::heap::size(p.cast()) == Some(size_of::<TlsData>())
            && check(p.cast(), size_of::<TlsData>(), true).is_ok()
        {
            write(p);
        }
    });
}

pub(in crate::misc) fn refresh() {
    update(|p| unsafe {
        let (com, ole, model, state) = ole32::thread_snapshot();
        std::ptr::addr_of_mut!((*p).com_refs).write_unaligned(com);
        std::ptr::addr_of_mut!((*p).ole_refs).write_unaligned(ole);
        std::ptr::addr_of_mut!((*p).flags).write_unaligned(model);
        std::ptr::addr_of_mut!((*p).state).write_unaligned(state);
        std::ptr::addr_of_mut!((*p).error_info)
            .write_unaligned(super::error::current_system_object());
        std::ptr::addr_of_mut!((*p).call_state).write_unaligned(CALL_CONTEXT.get() as usize);
        std::ptr::addr_of_mut!((*p).cancel_count).write_unaligned(CALL_CANCEL_DEPTH.get());
        let token = current_context_token().unwrap_or(0);
        std::ptr::addr_of_mut!((*p).context).write_unaligned(token);
    });
}

pub(super) fn record_sequence(sequence: u32) {
    update(|p| unsafe { std::ptr::addr_of_mut!((*p).sequence).write_unaligned(sequence) });
}

pub unsafe extern "win64" fn InternalTlsAllocData(out: *mut *mut u8) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    if ole32::thread_state_closing() {
        return E_UNEXPECTED;
    }
    let teb = crate::teb::current();
    let installed = crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE);
    let own = DATA.with(|data| data.0.get());
    if !installed.is_null() && installed != own {
        log::warn!("InternalTlsAllocData refused an externally supplied ReservedForOle slot");
        return CO_E_NOT_SUPPORTED;
    }
    let block = if own.is_null() {
        let p = crate::heap::alloc(size_of::<TlsData>(), true).cast::<TlsData>();
        if p.is_null() {
            out.write_unaligned(null_mut());
            return E_OUTOFMEMORY;
        }
        let head = std::ptr::addr_of_mut!((*p).spies);
        head.write_unaligned([head as usize; 2]);
        DATA.with(|data| data.0.set(p));
        p
    } else {
        if crate::heap::size(own.cast()) != Some(size_of::<TlsData>()) {
            return E_UNEXPECTED;
        }
        own
    };
    crate::teb::set_field(teb, RESERVED_FOR_OLE, block);
    refresh();
    out.write_unaligned(block.cast());
    S_OK
}

pub unsafe extern "win64" fn CleanupTlsOleState(address: *mut u8) {
    let _ = DATA.try_with(|data| {
        let p = data.0.get();
        if p.is_null() || (!address.is_null() && address != p.cast()) {
            return;
        }
        let teb = crate::teb::current_raw();
        if !teb.is_null() && crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE) == p {
            crate::teb::set_field(teb, RESERVED_FOR_OLE, 0usize);
        }
        data.clear();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_block_has_a_circular_spy_head_and_tracks_balanced_calls() {
        std::thread::spawn(|| unsafe {
            let mut raw = [0x55u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(InternalTlsAllocData(null_mut()), E_POINTER);
            assert_eq!(InternalTlsAllocData(out), S_OK);
            assert_eq!((raw[0], raw[9]), (0x55, 0x55));
            let p = out.read_unaligned();
            let teb = crate::teb::current();
            assert_eq!(crate::teb::field::<*mut u8>(teb, RESERVED_FOR_OLE), p);
            assert_eq!(
                p.add(288).cast::<[usize; 2]>().read_unaligned(),
                [p.add(288) as usize; 2]
            );
            assert_eq!(InternalTlsAllocData(out), S_OK);
            assert_eq!(out.read_unaligned(), p);
            assert_eq!(ole32::OleInitialize(null_mut()), S_OK);
            assert_eq!(p.add(32).cast::<[u32; 2]>().read_unaligned(), [1, 1]);
            assert_eq!(p.add(20).cast::<u32>().read_unaligned(), 0x80);
            let id = super::super::CoGetCurrentProcess();
            assert_eq!(p.add(16).cast::<u32>().read_unaligned(), id);
            assert_eq!(super::super::CoEnableCallCancellation(null_mut()), S_OK);
            assert_eq!(p.add(308).cast::<u32>().read_unaligned(), 1);
            assert_eq!(super::super::CoDisableCallCancellation(null_mut()), S_OK);
            CleanupTlsOleState(p.add(1));
            assert_eq!(crate::teb::field::<*mut u8>(teb, RESERVED_FOR_OLE), p);
            ole32::OleUninitialize();
            assert_eq!(p.add(32).cast::<[u32; 2]>().read_unaligned(), [0, 0]);
            CleanupTlsOleState(p);
            assert_eq!(crate::teb::field::<usize>(teb, RESERVED_FOR_OLE), 0);
            CleanupTlsOleState(null_mut());
        })
        .join()
        .unwrap();
    }
}
