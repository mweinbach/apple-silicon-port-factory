//! In-process wait-chain snapshots. Current guest threads run directly on
//! their own host thread. There is no guest scheduler switching Windows
//! contexts between host threads, and no cross-process wait graph.
//! ABI per Wine 12.0-rc2 include/wct.h and Microsoft GetThreadWaitChain,
//! WaitChainCallback and CloseThreadWaitChainSession.

use super::{err, guest_io as io, trustee};
use crate::handles::{self, KObject};
use crate::kernel32::threadpool::valid_callback;
use crate::types::{err::*, BOOL, FALSE, HANDLE};
use std::sync::{Arc, Condvar, Mutex};

const NODE: usize = 280;
const ERROR_OBJECT_NOT_FOUND: u32 = 4312;

static COM: Mutex<(usize, usize)> = Mutex::new((0, 0));

pub unsafe extern "win64" fn RegisterWaitChainCOMCallback(call: usize, activation: usize) {
    // A later registration replaces both addresses atomically. Neither is
    // invoked unless a COM-owned blocking object is actually observed.
    if [call, activation]
        .iter()
        .all(|&p| p == 0 || valid_callback(p))
    {
        *COM.lock().unwrap() = (call, activation);
    } else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
    }
}

#[derive(Default)]
struct Pending {
    closing: bool,
    active: usize,
}

#[derive(Default)]
struct Session {
    callback: usize,
    pending: Mutex<Pending>,
    drained: Condvar,
}

impl KObject for Session {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn type_name(&self) -> &'static str {
        "WaitChain"
    }
}

pub unsafe extern "win64" fn OpenThreadWaitChainSession(flags: u32, callback: usize) -> HANDLE {
    if flags > 1 || (flags == 1 && !valid_callback(callback)) || (flags == 0 && callback != 0) {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    }
    handles::insert(Arc::new(Session {
        callback,
        ..Default::default()
    }))
}

thread_local! {
    static CALLING:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};
}

pub unsafe extern "win64" fn CloseThreadWaitChainSession(handle: HANDLE) {
    let Some(session) = handles::get_as::<Session>(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return;
    };
    let mut pending = session.pending.lock().unwrap();
    if pending.closing || !handles::close(handle) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return;
    }
    pending.closing = true;
    // A callback may release its own session. Its Arc keeps the session alive
    // until it returns. Other callbacks still have to drain.
    let inside = CALLING.get() == handle as usize;
    while pending.active > usize::from(inside) {
        pending = session.drained.wait(pending).unwrap();
    }
}

struct Flight(Arc<Session>);
impl Drop for Flight {
    fn drop(&mut self) {
        let mut pending = self.0.pending.lock().unwrap();
        pending.active -= 1;
        self.0.drained.notify_all();
    }
}

#[derive(Clone, Copy)]
struct Outputs {
    count: usize,
    nodes: usize,
    cycle: usize,
}
impl Outputs {
    fn valid(self) -> bool {
        self.count != 0
            && self.nodes != 0
            && self.cycle != 0
            && trustee::valid_outputs(&[(self.count, 4), (self.nodes, NODE), (self.cycle, 4)])
    }
    unsafe fn publish(self, snapshot: Result<[u8; NODE], u32>) -> Result<(), u32> {
        let bytes = snapshot?;
        if !self.valid() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        io::write(self.nodes as *mut u8, &bytes)?;
        (self.cycle as *mut BOOL).write_unaligned(FALSE);
        (self.count as *mut u32).write_unaligned(1);
        Ok(())
    }
}

fn snapshot(id: u32) -> Result<[u8; NODE], u32> {
    let current = crate::teb::thread_id();
    let status = if id == current {
        2u32 // WctStatusRunning
    } else if let Some(thread) = crate::thread::find_by_tid(id) {
        // A local thread waiting on an untracked synchronization object
        // yields only the thread node. Do not infer a lock or its owner.
        if thread.is_kernel_suspended() {
            3
        } else {
            9
        }
    } else {
        return Err(ERROR_OBJECT_NOT_FOUND);
    };
    let mut node = [0u8; NODE];
    node[..4].copy_from_slice(&8u32.to_le_bytes()); // WctThreadType
    node[4..8].copy_from_slice(&status.to_le_bytes());
    node[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    node[12..16].copy_from_slice(&id.to_le_bytes());
    // No tracked object wait or guest scheduler context switches.
    Ok(node)
}

pub unsafe extern "win64" fn GetThreadWaitChain(
    handle: HANDLE,
    context: usize,
    flags: u32,
    id: u32,
    count: *mut u32,
    nodes: *mut u8,
    cycle: *mut BOOL,
) -> BOOL {
    let Some(session) = handles::get_as::<Session>(handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let outputs = Outputs {
        count: count as usize,
        nodes: nodes as usize,
        cycle: cycle as usize,
    };
    if flags & !15 != 0
        || id == 0
        || !outputs.valid()
        || !(1..=16).contains(&count.read_unaligned())
    {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    // Take the snapshot on the submitting thread. The async callback has
    // its own TEB, so a later lookup would report the wrong running thread.
    let result = snapshot(id);
    let mut pending = session.pending.lock().unwrap();
    if pending.closing {
        return err(ERROR_INVALID_HANDLE, FALSE);
    }
    if session.callback == 0 {
        return io::boolean(outputs.publish(result));
    }
    pending.active += 1;
    drop(pending);
    let flight = Flight(session);
    let id = handle as usize;
    let task = move || {
        let callback = flight.0.callback;
        if valid_callback(callback) {
            let code = io::status(outputs.publish(result));
            let old = CALLING.replace(id);
            crate::call_guest8(
                callback,
                id as u64,
                context as u64,
                code as u64,
                outputs.count as u64,
                outputs.nodes as u64,
                outputs.cycle as u64,
                0,
                0,
            );
            CALLING.set(old);
        }
        drop(flight);
        0
    };
    match crate::thread::spawn(Box::new(task), 0, false, false) {
        Ok(_) => err(ERROR_IO_PENDING, FALSE),
        Err(e) => err(io::io_error(e), FALSE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{teb, types::TRUE};

    #[test]
    fn sync_node_has_win64_layout_and_missing_threads_leave_outputs_intact() {
        unsafe {
            let mut raw = [0xa5u8; NODE + 2];
            let node = raw.as_mut_ptr().add(1);
            let mut count = 1;
            let mut cycle = TRUE;
            let tid = teb::thread_id();
            let session = OpenThreadWaitChainSession(0, 0);
            assert!(!session.is_null());
            assert_eq!(
                GetThreadWaitChain(session, 0, 0, u32::MAX, &mut count, node, &mut cycle),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);
            assert_eq!(cycle, TRUE);
            assert_eq!(raw, [0xa5; NODE + 2]);
            assert_eq!(
                GetThreadWaitChain(session, 0, 7, tid, &mut count, node, &mut cycle),
                TRUE
            );
            assert_eq!((count, cycle), (1, FALSE));
            assert_eq!(node.cast::<u32>().read_unaligned(), 8);
            assert_eq!(node.add(4).cast::<u32>().read_unaligned(), 2);
            assert_eq!(node.add(12).cast::<u32>().read_unaligned(), tid);
            assert_eq!(raw[0], 0xa5);
            assert_eq!(raw[NODE + 1], 0xa5);
            CloseThreadWaitChainSession(session);
            assert_eq!(
                GetThreadWaitChain(session, 0, 0, tid, &mut count, node, &mut cycle),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }
    #[test]
    fn close_drains_async_callbacks() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn completed(
            _session: HANDLE,
            expected: usize,
            status: u32,
            count: *mut u32,
            info: *mut u8,
            cycle: *mut BOOL,
        ) {
            if status == 0
                && count.read_unaligned() == 1
                && cycle.read_unaligned() == FALSE
                && info.add(12).cast::<u32>().read_unaligned() == expected as u32
            {
                CALLED.store(true, Ordering::Release);
            }
        }
        unsafe {
            let callback = completed as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let session = OpenThreadWaitChainSession(1, callback);
            assert!(!session.is_null());
            let mut raw = [0u8; NODE];
            let mut count = 1;
            let mut cycle = TRUE;
            let tid = teb::thread_id();
            assert_eq!(
                GetThreadWaitChain(
                    session,
                    tid as usize,
                    0,
                    tid,
                    &mut count,
                    raw.as_mut_ptr(),
                    &mut cycle
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_IO_PENDING);
            CloseThreadWaitChainSession(session);
            assert!(CALLED.load(Ordering::Acquire));
        }
    }
}
