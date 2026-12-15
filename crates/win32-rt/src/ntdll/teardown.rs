//! Explicit teardown of managed guest threads and modules. Contracts and
//! TEB_FLS_DATA layout from Wine 12.0-rc2 dlls/ntdll/{thread,loader}.c,
//! include/winternl.h. Copyright 1996, 2003 Alexandre Julliard and the
//! Wine project authors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::{
    handles,
    kernel32::process,
    teb, thread,
    types::{HANDLE, NTSTATUS},
};
use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

static PROCESS_DETACHING: AtomicBool = AtomicBool::new(false);

pub(super) fn shutting_down() -> bool {
    PROCESS_DETACHING.load(Ordering::Acquire)
}

pub(super) fn managed_current() -> Option<Arc<thread::ThreadObj>> {
    let obj = thread::current_thread_object()?;
    let live = thread::find_by_tid(teb::thread_id())?;
    Arc::ptr_eq(&obj, &live).then_some(obj)
}

// A guest can inspect the TEB's FLS layout. Keep the actual owners apart
// from writable guest pointers. A forged slot or link must not become
// a host allocation to release or a callback to dispatch.
#[derive(Default)]
struct FlsView {
    header: Box<[usize; 10]>,
    chunks: [Option<Box<[usize]>>; 8],
}

impl FlsView {
    fn build() -> Self {
        let mut view = Self::default();
        let list = view.header.as_mut_ptr() as usize;
        view.header[0] = list;
        view.header[1] = list;
        view
    }

    fn update(&mut self, mut index: usize, value: usize) {
        for (ordinal, chunk) in self.chunks.iter_mut().enumerate() {
            let size = 0x10 << ordinal;
            if index < size {
                let slots = chunk.get_or_insert_with(|| vec![0usize; size + 1].into_boxed_slice());
                self.header[2 + ordinal] = slots.as_mut_ptr() as usize;
                slots[index + 1] = value;
                return;
            }
            index -= size;
        }
    }
}
thread_local! {
    static VIEW:RefCell<Option<FlsView>>=const{ RefCell::new(None) };
}

pub(crate) fn mirror_fls(index: usize, value: usize) {
    let current = teb::current_raw();
    if current.is_null() {
        return;
    }
    VIEW.with(|slot| {
        let mut slot = slot.borrow_mut();
        if value == 0 && slot.is_none() {
            return;
        }
        let view = slot.get_or_insert_with(FlsView::build);
        view.update(index, value);
        unsafe { teb::set_field(current, teb::off::FLS_DATA, view.header.as_mut_ptr()) }
    });
}

pub(crate) fn clear_fls_view(free: bool) {
    VIEW.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(view) = slot.as_mut() else { return };
        for chunk in view.chunks.iter_mut().flatten() {
            chunk.fill(0);
        }
        if free {
            let current = teb::current_raw();
            if !current.is_null() {
                unsafe {
                    teb::set_field(current, teb::off::FLS_DATA, 0usize);
                }
            }
            *slot = None;
        }
    });
}

pub unsafe extern "win64" fn RtlProcessFlsData(data: *mut c_void, flags: u32) {
    if data.is_null() {
        return;
    }
    let matches = VIEW.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|view| view.header.as_ptr() as usize == data as usize)
    });
    if !matches || flags & !3 != 0 {
        log::warn!("RtlProcessFlsData rejected a nonlocal FLS block or unknown flags");
        return;
    }
    if flags & 1 != 0 {
        thread::run_fls_callbacks();
    }
    if flags & 2 != 0 {
        thread::discard_current_fls();
    }
}

fn once(flag: &AtomicBool, shutdown: impl FnOnce()) {
    if !flag.swap(true, Ordering::AcqRel) {
        shutdown();
    }
}

pub unsafe extern "win64" fn LdrShutdownProcess() {
    if managed_current().is_none() {
        log::warn!("LdrShutdownProcess outside a managed guest thread");
        return;
    }
    once(&PROCESS_DETACHING, || {
        thread::run_fls_callbacks();
        if !crate::try_loader().is_some_and(|loader| loader.guest_process_detach()) {
            log::warn!("guest loader does not support explicit process detach");
        }
    });
}

pub unsafe extern "win64" fn LdrShutdownThread() {
    if shutting_down() {
        return;
    }
    let Some(obj) = managed_current() else {
        log::warn!("LdrShutdownThread outside a managed guest thread");
        return;
    };
    once(&obj.dll_detach_started, || {
        thread::run_fls_callbacks();
        if let Some(loader) = crate::try_loader() {
            loader.thread_detach(teb::current());
        }
        thread::discard_current_fls();
    });
}

pub unsafe extern "win64" fn RtlExitUserProcess(status: u32) {
    if managed_current().is_none() {
        log::warn!("RtlExitUserProcess outside a managed guest thread");
        return;
    }
    crate::process::record_exit_code(status);
    LdrShutdownProcess();
    crate::process::exit_process(crate::process::exit_code().unwrap_or(status));
}

pub unsafe extern "win64" fn RtlExitUserThread(status: u32) {
    if managed_current().is_none() {
        log::warn!("RtlExitUserThread outside a managed guest thread");
        return;
    }
    if thread::all_threads().len() == 1 {
        RtlExitUserProcess(status);
    } else {
        // finish_current_thread already dispatches FLS and DLL_THREAD_DETACH.
        thread::exit_current_thread(status);
    }
}

pub unsafe extern "win64" fn NtTerminateThread(handle: HANDLE, status: NTSTATUS) -> NTSTATUS {
    let Some(worker) = crate::kernel32::threads::thread_obj(handle) else {
        return if handles::get(handle).is_some() || handle == handles::CURRENT_PROCESS {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    if worker.exit_code().is_some() {
        return STATUS_SUCCESS;
    }
    if !managed_current().is_some_and(|obj| Arc::ptr_eq(&obj, &worker)) {
        return STATUS_ACCESS_DENIED;
    }
    // Native self termination skips DLL callbacks. Never signal another
    // host thread through this entry point.
    if thread::terminate_thread(&worker, status as u32) {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_DENIED
    }
}

pub unsafe extern "win64" fn NtTerminateProcess(handle: HANDLE, status: NTSTATUS) -> NTSTATUS {
    if !handle.is_null() && !process::is_self(handle) {
        if let Some(result) = super::passive582::terminate(handle, status as u32) {
            return result;
        }
        if handles::get_as::<process::ChildProcessObj>(handle).is_some() {
            return STATUS_ACCESS_DENIED;
        }
        return if handles::get(handle).is_some() || handle == handles::CURRENT_THREAD {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    }
    if managed_current().is_none() {
        return STATUS_ACCESS_DENIED;
    }
    if handle.is_null() {
        // The null-handle phase starts teardown without terminating the
        // issuing thread. Do not claim to have stopped other workers.
        if thread::all_threads().len() != 1 {
            return super::STATUS_NOT_SUPPORTED;
        }
        crate::process::record_exit_code(status as u32);
        return STATUS_SUCCESS;
    }
    crate::process::exit_process(crate::process::exit_code().unwrap_or(status as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn guest_fls_view_is_local_and_untrusted_links_cannot_own_allocations() {
        unsafe {
            let current = teb::current();
            let index = thread::fls_alloc(None);
            assert_ne!(index, thread::FLS_OUT_OF_INDEXES);
            thread::fls_set(index, 0x1234);
            let block = teb::field::<*mut c_void>(current, teb::off::FLS_DATA);
            assert!(!block.is_null());
            RtlProcessFlsData(block.wrapping_add(1), 3);
            RtlProcessFlsData(block, 4);
            assert_eq!(thread::fls_get(index), 0x1234);
            RtlProcessFlsData(block, 1);
            assert_eq!(thread::fls_get(index), 0);
            assert_eq!(
                teb::field::<*mut c_void>(current, teb::off::FLS_DATA),
                block
            );
            thread::fls_set(index, 0x9876);
            block.cast::<usize>().write_unaligned(1);
            RtlProcessFlsData(block, 2);
            assert_eq!(thread::fls_get(index), 0);
            assert_eq!(
                teb::field::<*mut c_void>(current, teb::off::FLS_DATA),
                null_mut()
            );
            assert!(thread::fls_free(index));
        }
    }

    #[test]
    fn teardown_only_runs_once_and_cannot_exit_an_adopted_test_thread() {
        let flag = AtomicBool::new(false);
        let mut calls = 0;
        once(&flag, || {
            calls += 1;
            once(&flag, || calls += 1);
        });
        once(&flag, || calls += 1);
        assert_eq!(calls, 1);
        unsafe {
            assert_eq!(
                NtTerminateProcess(123usize as HANDLE, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtTerminateProcess(handles::CURRENT_PROCESS, 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtTerminateThread(handles::CURRENT_THREAD, 0),
                STATUS_ACCESS_DENIED
            );
        }
    }
}
