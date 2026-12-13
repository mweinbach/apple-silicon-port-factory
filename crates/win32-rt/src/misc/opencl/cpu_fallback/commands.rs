//! CPU commands run in order on submitting threads. A command behind a
//! pending user event retains its dependencies and buffers until a status
//! change makes it runnable. Never invoke guest code under the state lock.
use super::super::extended::{self, Handle, Handles, Out};
use super::*;
use std::sync::Condvar;
use std::time::Instant;
mod buffers;
mod info;
pub(crate) use buffers::*;
pub(crate) use info::*;

type Job = Box<dyn FnOnce() + Send>;
static CHANGED: Condvar = Condvar::new();
const USER: u32 = 0x1204;
const SUBMITTED: i32 = 2;
const RUNNING: i32 = 1;
const QUEUED: i32 = 3;

#[derive(Clone, Copy)]
pub(super) struct Callback {
    target: usize,
    data: usize,
    trigger: i32,
}

impl Callback {
    unsafe fn event(self, id: usize, status: i32) {
        extended::callback(self.target, id, status as u32 as usize, self.data);
    }
}

pub(super) struct CpuEvent {
    ref_count: u32,
    context: usize,
    queue: usize,
    command_type: u32,
    status: i32,
    times: Option<[u64; 4]>,
    callbacks: Vec<Callback>,
}

pub(super) struct Pending {
    event: usize,
    dependencies: Vec<usize>,
    buffers: Vec<usize>,
    work: Job,
}

fn now() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

pub(super) fn release_context_ref(st: &mut CpuState, id: usize) {
    if let Some(c) = st.contexts.get_mut(&id) {
        c.ref_count -= 1;
        if c.ref_count == 0 {
            st.contexts.remove(&id);
        }
    }
}

fn release_event_ref(st: &mut CpuState, id: usize) -> i32 {
    let Some(event) = st.events.get_mut(&id) else {
        return CL_INVALID_EVENT;
    };
    event.ref_count -= 1;
    if event.ref_count == 0 {
        let event = st.events.remove(&id).unwrap();
        if event.queue == 0 {
            release_context_ref(st, event.context);
        } else if let Some(q) = st.queues.get_mut(&event.queue) {
            q.ref_count -= 1;
            if q.ref_count == 0 {
                st.queues.remove(&event.queue);
                release_context_ref(st, event.context);
            }
        }
    }
    CL_SUCCESS
}

pub(crate) fn release_event(event: Handle) -> i32 {
    release_event_ref(&mut state().lock().unwrap(), event as usize)
}

pub(crate) fn release_mem_object(mem: Handle) -> i32 {
    let id = mem as usize;
    let removed = {
        let mut st = state().lock().unwrap();
        let Some(buffer) = st.buffers.get_mut(&id) else {
            return CL_INVALID_MEM_OBJECT;
        };
        buffer.ref_count -= 1;
        if buffer.ref_count != 0 {
            return CL_SUCCESS;
        }
        st.buffers.remove(&id).unwrap()
    };
    for cb in removed.destructors.iter().rev() {
        unsafe { extended::callback(cb.target, id, cb.data, 0) };
    }
    if removed.parent != 0 {
        release_mem_object(removed.parent as Handle);
    }
    release_context_ref(&mut state().lock().unwrap(), removed.context);
    CL_SUCCESS
}

pub(crate) unsafe fn user_event(context: Handle, err: *mut i32) -> Handle {
    let mut st = state().lock().unwrap();
    let context = context as usize;
    let Some(c) = st.contexts.get_mut(&context) else {
        return extended::fail(err, CL_INVALID_CONTEXT);
    };
    c.ref_count += 1;
    let id = st.alloc_handle();
    st.events.insert(
        id,
        CpuEvent {
            ref_count: 1,
            queue: 0,
            status: SUBMITTED,
            context,
            command_type: USER,
            times: None,
            callbacks: Vec::new(),
        },
    );
    write_opt(err, CL_SUCCESS);
    id as Handle
}

pub(crate) unsafe fn register(
    event: bool,
    obj: Handle,
    trigger: i32,
    target: usize,
    data: Handle,
) -> i32 {
    let id = obj as usize;
    let mut st = state().lock().unwrap();
    let cb = Callback {
        target,
        data: data as usize,
        trigger,
    };
    if event {
        let Some(e) = st.events.get_mut(&id) else {
            return CL_INVALID_EVENT;
        };
        if e.status <= trigger {
            let status = e.status;
            drop(st);
            cb.event(id, status);
        } else {
            e.callbacks.push(cb);
        }
    } else {
        let Some(b) = st.buffers.get_mut(&id) else {
            return CL_INVALID_MEM_OBJECT;
        };
        b.destructors.push(cb);
    }
    CL_SUCCESS
}

fn transition(event: &mut CpuEvent, status: i32) -> Vec<Callback> {
    event.status = status;
    if let Some(times) = &mut event.times {
        times[(QUEUED - status.max(CL_COMPLETE)) as usize] = now();
    }
    let mut ready = Vec::new();
    event.callbacks.retain(|&cb| {
        if status <= cb.trigger {
            ready.push(cb);
            false
        } else {
            true
        }
    });
    CHANGED.notify_all();
    ready
}

pub(crate) unsafe fn set_user_status(event: Handle, status: i32) -> i32 {
    let id = event as usize;
    let mut st = state().lock().unwrap();
    let Some(e) = st.events.get_mut(&id) else {
        return CL_INVALID_EVENT;
    };
    if e.command_type != USER {
        return CL_INVALID_EVENT;
    }
    if status > CL_COMPLETE {
        return CL_INVALID_VALUE;
    }
    if e.status != SUBMITTED {
        return CL_INVALID_OPERATION;
    }
    e.ref_count += 1;
    let callbacks = transition(e, status);
    drop(st);
    for cb in callbacks {
        cb.event(id, status);
    }
    release_event(event);
    drain();
    CL_SUCCESS
}

unsafe fn drain() {
    loop {
        let mut st = state().lock().unwrap();
        let Some((queue, failed)) = st.queues.iter().find_map(|(&id, q)| {
            if q.running {
                return None;
            }
            let deps = &q.pending.front()?.dependencies;
            if deps.iter().any(|ev| st.events[ev].status < 0) {
                Some((id, true))
            } else if deps.iter().all(|ev| st.events[ev].status == CL_COMPLETE) {
                Some((id, false))
            } else {
                None
            }
        }) else {
            return;
        };
        let q = st.queues.get_mut(&queue).unwrap();
        q.running = true;
        let Pending {
            event,
            dependencies,
            buffers,
            work,
        } = q.pending.pop_front().unwrap();
        for dep in dependencies {
            release_event_ref(&mut st, dep);
        }
        drop(st);
        let status = if failed {
            CL_EXEC_STATUS_ERROR_FOR_EVENTS_IN_WAIT_LIST
        } else {
            for status in [SUBMITTED, RUNNING] {
                let callbacks = {
                    let mut st = state().lock().unwrap();
                    transition(st.events.get_mut(&event).unwrap(), status)
                };
                for cb in callbacks {
                    cb.event(event, status);
                }
            }
            work();
            CL_COMPLETE
        };
        let callbacks = {
            let mut st = state().lock().unwrap();
            st.queues.get_mut(&queue).unwrap().running = false;
            transition(st.events.get_mut(&event).unwrap(), status)
        };
        for cb in callbacks {
            cb.event(event, status);
        }
        for mem in buffers {
            release_mem_object(mem as Handle);
        }
        release_event(event as Handle);
    }
}

pub(crate) unsafe fn wait_for_events(n: u32, list: Handles) -> i32 {
    if n == 0 || list.is_null() {
        return CL_INVALID_VALUE;
    }
    let events = match extended::handles(n, list, CL_INVALID_EVENT) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut st = state().lock().unwrap();
    loop {
        let mut context = None;
        let mut pending = false;
        let mut failed = false;
        for &id in &events {
            let Some(e) = st.events.get(&(id as usize)) else {
                return CL_INVALID_EVENT;
            };
            if context
                .replace(e.context)
                .is_some_and(|prev| prev != e.context)
            {
                return CL_INVALID_CONTEXT;
            }
            pending |= e.status > CL_COMPLETE;
            failed |= e.status < CL_COMPLETE;
        }
        if !pending {
            return if failed {
                CL_EXEC_STATUS_ERROR_FOR_EVENTS_IN_WAIT_LIST
            } else {
                CL_SUCCESS
            };
        }
        st = CHANGED.wait(st).unwrap();
    }
}

pub(crate) unsafe fn finish(queue: Handle) -> i32 {
    drain();
    let mut st = state().lock().unwrap();
    loop {
        let Some(q) = st.queues.get(&(queue as usize)) else {
            return CL_INVALID_COMMAND_QUEUE;
        };
        if !q.running && q.pending.is_empty() {
            return CL_SUCCESS;
        }
        st = CHANGED.wait(st).unwrap();
    }
}

// Validation and memory pinning are one operation. Work closures capture only
// byte addresses into retained allocations or caller-owned asynchronous I/O.
unsafe fn submit(
    queue: Handle,
    command: u32,
    n: u32,
    list: Handles,
    out: Out,
    blocking: bool,
    buffers: Vec<usize>,
    prepare: impl FnOnce(&mut CpuState) -> Result<Job, i32>,
) -> i32 {
    let queue = queue as usize;
    let mut st = state().lock().unwrap();
    let Some(q) = st.queues.get(&queue) else {
        return CL_INVALID_COMMAND_QUEUE;
    };
    let context = q.context;
    let profile = q.properties & CL_QUEUE_PROFILING_ENABLE != 0;
    let waits = match extended::handles(n, list, CL_INVALID_EVENT_WAIT_LIST) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut dependencies = Vec::with_capacity(waits.len());
    for ev in waits {
        let id = ev as usize;
        let Some(e) = st.events.get(&id) else {
            return CL_INVALID_EVENT_WAIT_LIST;
        };
        if e.context != context {
            return CL_INVALID_CONTEXT;
        }
        if blocking && e.status < CL_COMPLETE {
            return CL_EXEC_STATUS_ERROR_FOR_EVENTS_IN_WAIT_LIST;
        }
        dependencies.push(id);
    }
    for id in &buffers {
        let Some(mem) = st.buffers.get(id) else {
            return CL_INVALID_MEM_OBJECT;
        };
        if mem.context != context {
            return CL_INVALID_CONTEXT;
        }
    }
    let work = match prepare(&mut st) {
        Ok(w) => w,
        Err(e) => return e,
    };
    let event = st.alloc_handle();
    for id in &dependencies {
        st.events.get_mut(id).unwrap().ref_count += 1;
    }
    for id in &buffers {
        st.buffers.get_mut(id).unwrap().ref_count += 1;
    }
    st.events.insert(
        event,
        CpuEvent {
            ref_count: 1 + u32::from(!out.is_null()) + u32::from(blocking),
            context,
            queue,
            command_type: command,
            status: QUEUED,
            times: profile.then(|| [now(), 0, 0, 0]),
            callbacks: Vec::new(),
        },
    );
    let q = st.queues.get_mut(&queue).unwrap();
    q.ref_count += 1;
    q.pending.push_back(Pending {
        event,
        dependencies,
        buffers,
        work,
    });
    drop(st);
    let id = event as Handle;
    if !blocking {
        write_opt(out, id);
    }
    drain();
    if blocking {
        let rc = wait_for_events(1, &id);
        release_event(id);
        if rc == CL_SUCCESS {
            write_opt(out, id);
        } else if !out.is_null() {
            release_event(id);
        }
        rc
    } else {
        CL_SUCCESS
    }
}

pub(crate) unsafe fn marker(q: Handle, barrier: bool, n: u32, list: Handles, out: Out) -> i32 {
    submit(
        q,
        if barrier { 0x1205 } else { 0x11fe },
        n,
        list,
        out,
        false,
        vec![],
        |_| Ok(Box::new(|| {})),
    )
}
