//! Serialized NetIO change notifications driven by local NSI snapshots.
//! ABI and initial notification contract from Wine 12.0-rc2 include/netioapi.h,
//! dlls/iphlpapi/iphlpapi_main.c and dlls/iphlpapi/tests/iphlpapi.c.
//! Copyright (C) 2003, 2006 Juan Lang, 2015 Hans Leidekker for CodeWeavers
//! and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::handles::{self, KObject};
use crate::kernel32::memory::inaccessible;
use crate::misc::nsi::{
    change_snapshot, watch_changes, ChangeKey, ChangeSnapshot, ChangeTable, ChangeWatch,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const MIB_PARAMETER_NOTIFICATION: u32 = 0;
const MIB_ADD_INSTANCE: u32 = 1;
const MIB_DELETE_INSTANCE: u32 = 2;
const MIB_INITIAL_NOTIFICATION: u32 = 3;

struct State {
    subscription: Option<ChangeWatch>,
    rows: ChangeSnapshot,
    stopped: bool,
    busy: bool,
    invoking: Option<std::thread::ThreadId>,
}

struct Registration {
    callback: usize,
    context: usize,
    state: Mutex<State>,
    done: Condvar,
    handles: AtomicUsize,
}

impl KObject for Registration {
    fn type_name(&self) -> &'static str {
        "MibChange"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn on_handle_open(&self) {
        self.handles.fetch_add(1, Ordering::AcqRel);
    }

    fn on_handle_close(&self) {
        if self.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.stop();
        }
    }

    fn has_open_handles(&self) -> bool {
        self.handles.load(Ordering::Acquire) != 0
    }
}

fn changes(previous: &ChangeSnapshot, next: &ChangeSnapshot) -> Vec<(ChangeKey, u32)> {
    let mut result = Vec::new();
    for key in previous.keys() {
        if !next.contains_key(key) {
            result.push((*key, MIB_DELETE_INSTANCE));
        }
    }
    for (key, value) in next {
        match previous.get(key) {
            None => result.push((*key, MIB_ADD_INSTANCE)),
            Some(old) if old != value => result.push((*key, MIB_PARAMETER_NOTIFICATION)),
            _ => {}
        }
    }
    result
}

impl Registration {
    fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.stopped = true;
        state.subscription = None;
        state.rows.clear();
        self.done.notify_all();
        // A queued job observes stopped before dereferencing the guest
        // context. A callback already executing on another thread must finish
        // before cancellation returns. Never deadlock on self-cancellation.
        let me = std::thread::current().id();
        while state.invoking.is_some_and(|who| who != me) {
            state = self.done.wait(state).unwrap();
        }
    }

    fn observe(self: &Arc<Self>, table: ChangeTable, family: u16) {
        {
            let state = self.state.lock().unwrap();
            if state.stopped || state.busy {
                return;
            }
        }
        // A failed observation is not a deletion. Retry on the next poll.
        if let Ok(next) = change_snapshot(table, family) {
            self.queue(next);
        }
    }

    fn queue(self: &Arc<Self>, next: ChangeSnapshot) {
        {
            let mut state = self.state.lock().unwrap();
            if state.stopped || state.busy || state.rows == next {
                return;
            }
            state.busy = true;
        }
        // The polling thread cannot execute guest code. The Windows pool
        // sets up the TEB, static TLS and the guest thread environment.
        let dispatch = Dispatch(self.clone());
        crate::kernel32::threadpool::submit(Box::new(move || dispatch.run(next)));
    }

    unsafe fn invoke(&self, row: *mut u8, notification: u32) {
        crate::call_guest8(
            self.callback,
            self.context as u64,
            row as u64,
            notification as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

// Queueing sets busy before submission. Release it even if a thread-pool
// allocation fails and drops the job without invoking the callback.
struct Dispatch(Arc<Registration>);

impl Drop for Dispatch {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        state.invoking = None;
        state.busy = false;
        self.0.done.notify_all();
    }
}

impl Dispatch {
    fn run(self, next: ChangeSnapshot) {
        let batch = {
            let mut state = self.0.state.lock().unwrap();
            if state.stopped {
                return;
            }
            state.invoking = Some(std::thread::current().id());
            let delta = changes(&state.rows, &next);
            state.rows = next;
            delta
        };
        for (key, kind) in batch {
            if self.0.state.lock().unwrap().stopped {
                break;
            }
            netio::with_change_row(key, |row| unsafe { self.0.invoke(row, kind) });
        }
    }
}

pub(super) unsafe fn register(
    table: ChangeTable,
    family: u16,
    callback: usize,
    context: LPVOID,
    initial: BOOLEAN,
    out: *mut HANDLE,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(out as usize, std::mem::size_of::<HANDLE>(), true).is_some() {
        return err::ERROR_NOACCESS;
    }
    out.write_unaligned(std::ptr::null_mut());
    if callback == 0 {
        return ERROR_INVALID_PARAMETER;
    }

    let rows = match change_snapshot(table, family) {
        Ok(rows) => rows,
        Err(error) => return error,
    };
    let owner = Arc::new(Registration {
        callback,
        context: context as usize,
        state: Mutex::new(State {
            subscription: None,
            rows,
            stopped: false,
            busy: true,
            invoking: None,
        }),
        done: Condvar::new(),
        handles: AtomicUsize::new(0),
    });
    let weak = Arc::downgrade(&owner);
    let subscription = match watch_changes(move || {
        if let Some(owner) = weak.upgrade() {
            owner.observe(table, family);
        }
    }) {
        Ok(subscription) => subscription,
        Err(error) => return error,
    };
    let handle = handles::insert(owner.clone());
    {
        let mut state = owner.state.lock().unwrap();
        if state.stopped || !owner.has_open_handles() {
            return err::ERROR_INVALID_HANDLE;
        }
        state.subscription = Some(subscription);
        out.write_unaligned(handle);
        if initial == 0 {
            state.busy = false;
            return ERROR_SUCCESS;
        }
        state.invoking = Some(std::thread::current().id());
    }
    let _dispatch = Dispatch(owner.clone());
    owner.invoke(std::ptr::null_mut(), MIB_INITIAL_NOTIFICATION);
    ERROR_SUCCESS
}

pub(super) fn cancel(handle: HANDLE) -> u32 {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(watch) = handles::get_as::<Registration>(handle) else {
        return err::ERROR_INVALID_HANDLE;
    };
    if handles::is_protected_from_close(handle) {
        return err::ERROR_ACCESS_DENIED;
    }
    watch.stop();
    if handles::close(handle) {
        ERROR_SUCCESS
    } else {
        err::ERROR_INVALID_HANDLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::nsi::{make_luid, ChangeTarget};
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use std::time::Duration;

    fn key(index: u32, target: ChangeTarget) -> ChangeKey {
        ChangeKey {
            luid: make_luid(6, index),
            index,
            target,
        }
    }

    #[test]
    fn change_rows_identify_interface_address_and_route_without_borrowing_snapshots() {
        let interface = key(5, ChangeTarget::Interface(WIN_AF_INET));
        let ip = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let unicast = key(6, ChangeTarget::Address(ip.into(), 6));
        let route = key(
            7,
            ChangeTarget::Route([192, 0, 2, 0].into(), 24, [192, 0, 2, 1].into()),
        );
        let previous = ChangeSnapshot::from([(interface, 1), (unicast, 2)]);
        let next = ChangeSnapshot::from([(unicast, 3), (route, 4)]);
        assert!(changes(&next, &next).is_empty());
        assert_eq!(
            changes(&previous, &next),
            [
                (interface, MIB_DELETE_INSTANCE),
                (unicast, MIB_PARAMETER_NOTIFICATION),
                (route, MIB_ADD_INSTANCE),
            ]
        );
        netio::with_change_row(interface, |row| unsafe {
            assert_eq!(row.cast::<u16>().read_unaligned(), WIN_AF_INET);
            assert_eq!(row.add(8).cast::<u64>().read_unaligned(), interface.luid);
            assert_eq!(row.add(16).cast::<u32>().read_unaligned(), 5);
        });
        netio::with_change_row(unicast, |row| unsafe {
            assert_eq!(row.cast::<u16>().read_unaligned(), WIN_AF_INET6);
            assert_eq!(row.add(8).cast::<[u8; 16]>().read_unaligned(), ip);
            assert_eq!(row.add(24).cast::<u32>().read_unaligned(), 6);
            assert_eq!(row.add(32).cast::<u64>().read_unaligned(), unicast.luid);
            assert_eq!(row.add(40).cast::<u32>().read_unaligned(), 6);
        });
        netio::with_change_row(route, |row| unsafe {
            assert_eq!(row.cast::<u64>().read_unaligned(), route.luid);
            assert_eq!(row.add(8).cast::<u32>().read_unaligned(), 7);
            assert_eq!(row.add(12).cast::<u16>().read_unaligned(), WIN_AF_INET);
            assert_eq!(
                row.add(16).cast::<[u8; 4]>().read_unaligned(),
                [192, 0, 2, 0]
            );
            assert_eq!(row.add(40).read_unaligned(), 24);
            assert_eq!(
                row.add(48).cast::<[u8; 4]>().read_unaligned(),
                [192, 0, 2, 1]
            );
        });
    }

    #[test]
    fn initial_callback_is_synchronous_and_cancellation_rejects_old_handles() {
        unsafe extern "win64" fn initial(
            ctx: u64,
            row: u64,
            kind: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            if row == 0 && kind == MIB_INITIAL_NOTIFICATION as u64 {
                (*(ctx as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
            }
            0
        }
        type Notify = unsafe extern "win64" fn(u16, usize, LPVOID, BOOLEAN, *mut HANDLE) -> u32;
        let callback = initial as *const () as usize;
        let received = AtomicUsize::new(0);
        let context = std::ptr::addr_of!(received).cast_mut().cast();
        unsafe {
            for notify in [
                NotifyIpInterfaceChange as Notify,
                NotifyUnicastIpAddressChange as Notify,
            ] {
                let mut slot = [0xa5u8; 10];
                let out = slot.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(
                    notify(WIN_AF_INET, 0, context, 1, out),
                    ERROR_INVALID_PARAMETER
                );
                assert!(out.read_unaligned().is_null());
                assert_eq!(
                    notify(9, callback, context, 1, out),
                    ERROR_INVALID_PARAMETER
                );
                assert!(out.read_unaligned().is_null());
                assert_eq!(
                    notify(WIN_AF_INET, callback, context, 1, out),
                    ERROR_SUCCESS
                );
                assert_eq!(received.swap(0, Ordering::SeqCst), 1);
                let handle = out.read_unaligned();
                assert!(!handle.is_null());
                assert_eq!(CancelMibChangeNotify2(handle), ERROR_SUCCESS);
                assert_eq!(CancelMibChangeNotify2(handle), err::ERROR_INVALID_HANDLE);
                assert!(!handles::close(handle));
                assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
                assert_eq!(
                    notify(WIN_AF_UNSPEC, callback, context, 0, out),
                    ERROR_SUCCESS
                );
                assert_eq!(received.load(Ordering::SeqCst), 0);
                assert_eq!(CancelMibChangeNotify2(out.read_unaligned()), ERROR_SUCCESS);
            }
            assert_eq!(CancelMibChangeNotify2(null_mut()), ERROR_INVALID_PARAMETER);
            let mut handle = crate::types::INVALID_HANDLE_VALUE;
            assert_eq!(
                NotifyRouteChange2(9, callback, context, 1, &mut handle),
                ERROR_INVALID_PARAMETER
            );
            assert!(handle.is_null());
        }
    }

    #[test]
    fn stop_waits_for_active_guest_dispatch_and_suppresses_the_rest_of_the_batch() {
        struct Record {
            entered: mpsc::Sender<(u32, u32)>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        unsafe extern "win64" fn block(
            ctx: u64,
            row: u64,
            kind: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let record = &*(ctx as *const Record);
            let index = (row as *const u8).add(16).cast::<u32>().read_unaligned();
            let _ = record.entered.send((index, kind as u32));
            let _ = record
                .release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
            0
        }
        let (tx, entered) = mpsc::channel();
        let (release, rx) = mpsc::channel();
        let record = Record {
            entered: tx,
            release: Mutex::new(rx),
        };
        let owner = Arc::new(Registration {
            callback: block as *const () as usize,
            context: std::ptr::addr_of!(record) as usize,
            state: Mutex::new(State {
                subscription: None,
                rows: ChangeSnapshot::new(),
                stopped: false,
                busy: false,
                invoking: None,
            }),
            handles: AtomicUsize::new(0),
            done: Condvar::new(),
        });
        owner.queue(ChangeSnapshot::from([
            (key(13, ChangeTarget::Interface(WIN_AF_INET6)), 1),
            (key(14, ChangeTarget::Interface(WIN_AF_INET6)), 2),
        ]));
        assert_eq!(
            entered.recv_timeout(Duration::from_secs(10)).unwrap(),
            (13, MIB_ADD_INSTANCE)
        );
        let guard = Arc::clone(&owner);
        let cancel = std::thread::spawn(move || guard.stop());
        let (state, _) = owner
            .done
            .wait_timeout_while(owner.state.lock().unwrap(), Duration::from_secs(5), |s| {
                !s.stopped
            })
            .unwrap();
        assert!(state.stopped);
        assert!(state.invoking.is_some());
        assert!(!cancel.is_finished());
        drop(state);
        release.send(()).unwrap();
        cancel.join().unwrap();
        assert!(entered.try_recv().is_err());
        assert!(owner.state.lock().unwrap().invoking.is_none());
    }
}
