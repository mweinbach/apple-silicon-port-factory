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
use crate::heap::ProcessView;
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use std::cell::RefCell;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

pub(super) const RESERVED_FOR_OLE: usize = 0x1758;
pub(super) const ERROR_OFFSET: usize = offset_of!(TlsData, error_info);
pub(super) const CALL_CTRL_OFFSET: usize = offset_of!(TlsData, call_ctrl);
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
    reserved2a: [u32; 22],
    // Win11 22621 CAptCallCtrl* (TEB->ReservedForOle + 0xb0).
    call_ctrl: usize,
    reserved2b: [u32; 22],
    cancel_object: usize,
    state: usize,
    spies: [usize; 2],
    spies_lock: u32,
    cancel_count: u32,
    implicit_mta: usize,
    reserved3: usize,
    // Win11 22621 InternalCoRegisterSurrogatedObject (1b1e22).
    surrogates: usize,
}

const _: () = {
    assert!(offset_of!(TlsData, surrogates) == 0x148);
    assert!(offset_of!(TlsData, context) == 72);
    assert!(CALL_CTRL_OFFSET == 0xb0);
    assert!(offset_of!(TlsData, spies) == 288);
    assert!(offset_of!(TlsData, cancel_count) == 308);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CallCtrlSlot {
    Uninstalled,
    Inaccessible,
    Value(usize),
}

thread_local! {
    // Guest code may inspect the mirror but cannot retire and recycle it.
    static DATA: RefCell<Option<ProcessView>> = const { RefCell::new(None) };
}

fn address(data: &RefCell<Option<ProcessView>>) -> *mut TlsData {
    data.borrow()
        .as_ref()
        .map_or(null_mut(), |view| view.as_ptr().cast())
}

pub(super) fn set_surrogates(head: usize) -> bool {
    let mut written = false;
    update(|p| unsafe {
        let teb = crate::teb::current_raw();
        if !teb.is_null() && crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE) == p {
            std::ptr::addr_of_mut!((*p).surrogates).write_unaligned(head);
            written = true;
        }
    });
    written
}

pub(super) fn read_call_ctrl() -> CallCtrlSlot {
    DATA.try_with(|data| unsafe {
        let p = address(data);
        if p.is_null() {
            return CallCtrlSlot::Uninstalled;
        }
        let teb = crate::teb::current_raw();
        if teb.is_null() || crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE) != p {
            return CallCtrlSlot::Uninstalled;
        }
        if crate::heap::size(p.cast()) != Some(size_of::<TlsData>())
            || check(p.cast(), size_of::<TlsData>(), false).is_err()
        {
            return CallCtrlSlot::Inaccessible;
        }
        CallCtrlSlot::Value(std::ptr::addr_of!((*p).call_ctrl).read_unaligned())
    })
    .unwrap_or(CallCtrlSlot::Uninstalled)
}

pub(super) fn set_call_ctrl(ctrl: usize) -> bool {
    let mut written = false;
    update(|p| unsafe {
        let teb = crate::teb::current_raw();
        if !teb.is_null() && crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE) == p {
            std::ptr::addr_of_mut!((*p).call_ctrl).write_unaligned(ctrl);
            written = true;
        }
    });
    written
}

pub(super) fn clear_call_ctrl(expected: usize) {
    update(|p| unsafe {
        let teb = crate::teb::current_raw();
        if !teb.is_null() && crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE) == p {
            let slot = std::ptr::addr_of_mut!((*p).call_ctrl);
            if expected == 0 || slot.read_unaligned() == expected {
                slot.write_unaligned(0);
            }
        }
    });
}

fn update(write: impl FnOnce(*mut TlsData)) {
    let _ = DATA.try_with(|data| unsafe {
        let p = address(data);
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
        if let Some(ctrl) = super::wait::current_call_ctrl_mirror() {
            let slot = std::ptr::addr_of_mut!((*p).call_ctrl);
            if slot.read_unaligned() == 0 {
                slot.write_unaligned(ctrl);
            }
        }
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
    let own = DATA.with(address);
    if !installed.is_null() && installed != own {
        log::warn!("InternalTlsAllocData refused an externally supplied ReservedForOle slot");
        return CO_E_NOT_SUPPORTED;
    }
    let block = if own.is_null() {
        let Some(view) = ProcessView::new(size_of::<TlsData>()) else {
            out.write_unaligned(null_mut());
            return E_OUTOFMEMORY;
        };
        let p = view.as_ptr().cast::<TlsData>();
        let head = std::ptr::addr_of_mut!((*p).spies);
        head.write_unaligned([head as usize; 2]);
        DATA.with(|data| data.replace(Some(view)));
        p
    } else {
        if crate::heap::size(own.cast()) != Some(size_of::<TlsData>())
            || check(own.cast(), size_of::<TlsData>(), true).is_err()
        {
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
        let p = self::address(data);
        if !address.is_null() && (p.is_null() || address != p.cast()) {
            return;
        }
        if !p.is_null() {
            let teb = crate::teb::current_raw();
            if !teb.is_null() && crate::teb::field::<*mut TlsData>(teb, RESERVED_FOR_OLE) == p {
                crate::teb::set_field(teb, RESERVED_FOR_OLE, 0usize);
            }
            data.take();
            super::surrogate500::clear();
        }
        super::wait::cleanup_tls();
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

    #[test]
    fn call_ctrl_slot_mirrors_at_b0_and_clears_on_cleanup() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CALL_CTRL_OFFSET, 0xb0);
            assert_eq!(read_call_ctrl(), CallCtrlSlot::Uninstalled);
            assert!(!set_call_ctrl(0x1234));

            let mut tls = null_mut();
            assert_eq!(InternalTlsAllocData(&mut tls), S_OK);
            assert!(!tls.is_null());
            assert_eq!(tls.add(0xb0).cast::<usize>().read_unaligned(), 0);
            assert_eq!(read_call_ctrl(), CallCtrlSlot::Value(0));

            assert!(set_call_ctrl(0x55aa));
            assert_eq!(tls.add(0xb0).cast::<usize>().read_unaligned(), 0x55aa);
            assert_eq!(read_call_ctrl(), CallCtrlSlot::Value(0x55aa));

            // clear_call_ctrl with non-matching expected leaves the slot untouched.
            clear_call_ctrl(0x9999);
            assert_eq!(read_call_ctrl(), CallCtrlSlot::Value(0x55aa));
            clear_call_ctrl(0x55aa);
            assert_eq!(read_call_ctrl(), CallCtrlSlot::Value(0));

            CleanupTlsOleState(tls);
            assert_eq!(read_call_ctrl(), CallCtrlSlot::Uninstalled);
        })
        .join()
        .unwrap();
    }
}
