//! Non-UMS execution contexts for user-provided schedulers.
//!
//! Each executing IThreadProxy has a Windows thread with its own TEB, guest
//! stack and static TLS. A cooperative switch parks that thread and moves
//! the root to another context. This preserves the suspended stack without
//! attempting to unwind a guest callback through Rust.

use super::{
    checked, method, next_id, state, Error, Interface, Kind, Ptr, Result, State, Table, CHANGED,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::ThreadId;

static NEXT: AtomicU32 = AtomicU32::new(1);
static THREAD: Table<4, 3> = Table::new(
    &raw const THREAD,
    [
        b".?AVFreeThreadProxy@details@Concurrency@@",
        b".?AVThreadProxy@details@Concurrency@@",
        b".?AUIThreadProxy@Concurrency@@",
    ],
    [
        Ptr(thread_id as *const ()),
        Ptr(switch_to as *const ()),
        Ptr(switch_out as *const ()),
        Ptr(yield_to_system as *const ()),
    ],
);

const IDLE: u32 = 0;
const BLOCKING: u32 = 1;
const NESTING: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Bound,
    Starting,
    Running,
    Paused,
    Blocked,
    Nested,
    Returning,
}

pub(super) struct Worker {
    _interface: Box<Interface>,
    pub(super) proxy: usize,
    id: u32,
    context: Context,
    thread: Option<ThreadId>,
    root: Option<usize>,
    mode: Mode,
}

#[derive(Clone, Copy)]
struct Context {
    object: usize,
    current: usize,
    set: usize,
    dispatch: usize,
    scheduler: usize,
}

impl Context {
    unsafe fn inspect(object: usize) -> Result<Self> {
        let slot = |index| method(object, index, c"pContext");
        let get_scheduler = slot(1)?;
        let get = slot(2)?;
        let set = slot(3)?;
        let dispatch = slot(4)?;
        let scheduler =
            crate::call_guest8(get_scheduler, object as u64, 0, 0, 0, 0, 0, 0, 0) as usize;
        let current = crate::call_guest8(get, object as u64, 0, 0, 0, 0, 0, 0, 0) as usize;
        Ok(Self {
            object,
            current,
            set,
            dispatch,
            scheduler,
        })
    }

    unsafe fn set_proxy(self, thread: usize) {
        crate::call_guest8(
            self.set,
            self.object as u64,
            thread as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

struct Start {
    worker: usize,
    root: usize,
    stack: usize,
    start_address: usize,
    previous: Option<usize>,
}

impl State {
    fn existing(&self, proxy: usize, context: Context) -> Result<Option<usize>> {
        let scheduler = self.proxies.get(&proxy).ok_or(Error::Operation)?.scheduler;
        if context.scheduler != scheduler {
            return Err(Error::Operation);
        }
        if context.current != 0 {
            if self.workers.get(&context.current).is_some_and(|w| {
                w.proxy == proxy && w.context.object == context.object && w.mode != Mode::Returning
            }) {
                return Ok(Some(context.current));
            }
            return Err(Error::Operation);
        }
        // An Activate can beat the dispatch thread into SetProxy.
        Ok(self.workers.iter().find_map(|(&address, w)| {
            (w.proxy == proxy && w.context.object == context.object && w.mode != Mode::Returning)
                .then_some(address)
        }))
    }

    fn new_worker(&mut self, proxy: usize, context: Context) -> usize {
        let id = next_id(&NEXT);
        let interface = Interface::new(&THREAD.slots, id);
        let address = interface.addr();
        self.workers.insert(
            address,
            Worker {
                _interface: interface,
                proxy,
                id,
                context,
                thread: None,
                root: None,
                mode: Mode::Bound,
            },
        );
        address
    }

    fn active(&self, thread: usize) -> Result<usize> {
        let worker = self.workers.get(&thread).ok_or(Error::Operation)?;
        if worker.thread != Some(std::thread::current().id()) || worker.mode != Mode::Running {
            return Err(Error::Operation);
        }
        worker.root.ok_or(Error::Operation)
    }

    fn executing(&self, root: usize, context: usize) -> Result<usize> {
        if context == 0 {
            return Err(Error::Argument(c"pContext"));
        }
        let resource = self.resources.get(&root).ok_or(Error::Operation)?;
        let thread = resource.worker.ok_or(Error::Operation)?;
        if resource.retiring
            || self.active(thread)? != root
            || self.workers[&thread].context.object != context
        {
            return Err(Error::Operation);
        }
        Ok(thread)
    }

    fn detach_root(&mut self, root: usize) {
        if let Some(resource) = self.resources.get_mut(&root) {
            resource.worker = None;
            resource.subscribed = false;
            resource.wake_pending = false;
            if resource.retiring {
                self.resources.remove(&root);
            }
        }
    }

    fn transfer(
        &mut self,
        root: usize,
        context: Context,
        switch: Option<(usize, u32)>,
    ) -> Result<Option<Start>> {
        let resource = self.resources.get(&root).ok_or(Error::Operation)?;
        if !matches!(resource.kind, Kind::Root(_)) || resource.retiring {
            return Err(Error::Operation);
        }
        let proxy = resource.proxy;
        let existing = self.existing(proxy, context)?;
        if let Some((previous, mode)) = switch {
            if self.active(previous)? != root
                || resource.worker != Some(previous)
                || resource.wake_pending
                || existing == Some(previous)
                || mode > NESTING
            {
                return Err(Error::Operation);
            }
        } else if let Some(worker) = resource.worker {
            if existing != Some(worker) {
                return Err(Error::Operation);
            }
            let root = self.resources.get_mut(&root).unwrap();
            let worker = self.workers.get_mut(&worker).unwrap();
            match worker.mode {
                Mode::Paused => {
                    worker.mode = Mode::Running;
                    root.subscribed = true;
                    CHANGED.notify_all();
                }
                // Activate and Deactivate may arrive in either order. One
                // pair consumes one pending activation, never two.
                Mode::Running | Mode::Starting if !root.wake_pending => {
                    root.wake_pending = true;
                }
                _ => return Err(Error::Operation),
            }
            return Ok(None);
        }
        let target = existing.unwrap_or_else(|| self.new_worker(proxy, context));
        let worker = self.workers.get_mut(&target).unwrap();
        if worker.root.is_some() {
            return Err(Error::Operation);
        }
        let launch = match worker.mode {
            Mode::Bound => {
                worker.mode = Mode::Starting;
                Some(Start {
                    worker: target,
                    root,
                    stack: self.proxies[&proxy].limits.stack,
                    start_address: worker.context.dispatch,
                    previous: switch.map(|(previous, _)| previous),
                })
            }
            Mode::Blocked => {
                worker.mode = Mode::Running;
                None
            }
            // A nested proxy re-enters the scheduler at SwitchOut.
            Mode::Nested => None,
            _ => return Err(Error::Operation),
        };
        worker.root = Some(root);
        let resource = self.resources.get_mut(&root).unwrap();
        resource.worker = Some(target);
        resource.subscribed = true;
        if let Some((previous, mode)) = switch {
            let caller = self.workers.get_mut(&previous).unwrap();
            caller.root = None;
            caller.mode = match mode {
                IDLE => Mode::Returning,
                BLOCKING => Mode::Blocked,
                _ => Mode::Nested,
            };
        }
        CHANGED.notify_all();
        Ok(launch)
    }

    fn switch_out(&mut self, thread: usize, mode: u32) -> Result<bool> {
        if !matches!(mode, BLOCKING | NESTING) {
            return Err(Error::Argument(c"switchState"));
        }
        let worker = self.workers.get_mut(&thread).ok_or(Error::Operation)?;
        if worker.thread != Some(std::thread::current().id()) {
            return Err(Error::Operation);
        }
        match worker.mode {
            Mode::Nested if mode == BLOCKING => {
                worker.mode = if worker.root.is_some() {
                    Mode::Running
                } else {
                    Mode::Blocked
                };
            }
            Mode::Running => {
                let root = worker.root.take().ok_or(Error::Operation)?;
                worker.mode = if mode == BLOCKING {
                    Mode::Blocked
                } else {
                    Mode::Nested
                };
                self.detach_root(root);
            }
            _ => return Err(Error::Operation),
        }
        CHANGED.notify_all();
        Ok(mode == BLOCKING)
    }
}

pub(super) fn shutdown(proxy: usize) -> Result<()> {
    let mut state = state();
    loop {
        let owner = state.proxies.get(&proxy).ok_or(Error::Operation)?;
        if owner.delivering == Some(std::thread::current().id()) {
            return Err(Error::Operation);
        }
        let mut waiting = owner.delivering.is_some();
        for w in state.workers.values().filter(|w| w.proxy == proxy) {
            if w.thread == Some(std::thread::current().id())
                || !matches!(w.mode, Mode::Starting | Mode::Running | Mode::Returning)
            {
                return Err(Error::Operation);
            }
            waiting = true;
        }
        if !waiting {
            return state.shutdown(proxy);
        }
        // A Dispatch callback can notify completion just before it
        // returns. Keep its pointer and associated root alive until then.
        state = CHANGED.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

pub(super) unsafe extern "win64" fn bind_context(proxy: usize, object: usize) {
    let context = checked(Context::inspect(object));
    let result = {
        let mut state = state();
        state.existing(proxy, context).map(|existing| {
            if existing.is_none() {
                Some(state.new_worker(proxy, context))
            } else {
                None
            }
        })
    };
    if let Some(address) = checked(result) {
        context.set_proxy(address);
    }
}

pub(super) unsafe extern "win64" fn unbind_context(proxy: usize, object: usize) {
    let context = checked(Context::inspect(object));
    let result = {
        let mut state = state();
        state.existing(proxy, context).and_then(|address| {
            let address = address.ok_or(Error::Operation)?;
            if state.workers[&address].mode != Mode::Bound {
                return Err(Error::Operation);
            }
            state.workers.remove(&address);
            Ok(())
        })
    };
    // VC11 returns the idle proxy to its pool without calling SetProxy a
    // second time. The context owner is responsible for its storage.
    checked(result)
}

fn inherit_processor(address: usize) {
    let processor = {
        let state = state();
        state
            .workers
            .get(&address)
            .and_then(|w| w.root)
            .and_then(|r| state.resources.get(&r))
            .map(|r| r.processor)
    };
    if let Some(cpu) = processor {
        // This is a newly-created guest thread. Limit guest affinity to
        // its resource without pinning a Darwin thread to a hardware CPU.
        let thread = crate::thread::ensure_current_thread_object();
        crate::kernel32::process::with_affinity_lock(|| {
            let allowed = crate::kernel32::process::current_process_affinity_mask();
            thread
                .affinity_mask
                .store((1usize << cpu) & allowed, Ordering::Release);
        });
    }
}

unsafe fn run(address: usize) -> u32 {
    let context = {
        let mut state = state();
        let Some(worker) = state.workers.get_mut(&address) else {
            return 1;
        };
        worker.thread = Some(std::thread::current().id());
        worker.mode = Mode::Running;
        worker.context
    };
    inherit_processor(address);
    context.set_proxy(address);
    super::notifications::publish();
    // DispatchState has two 32-bit words on Win64. There is no previous
    // asynchronously blocked UMS context on a regular Windows thread.
    let mut dispatch = [8u32, 0];
    crate::call_guest8(
        context.dispatch,
        context.object as u64,
        dispatch.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let mut state = state();
    if let Some(worker) = state.workers.remove(&address) {
        if let Some(root) = worker.root {
            state.detach_root(root);
        }
    }
    CHANGED.notify_all();
    drop(state);
    super::notifications::publish();
    0
}

unsafe fn start(work: Option<Start>) -> Result<()> {
    let Some(work) = work else { return Ok(()) };
    let address = work.worker;
    let body = Box::new(move || run(address));
    if crate::thread::spawn_with_start_address(body, work.stack, false, false, work.start_address)
        .is_ok()
    {
        return Ok(());
    }
    let mut state = state();
    let root = state.resources.get_mut(&work.root).unwrap();
    root.worker = work.previous;
    root.subscribed = work.previous.is_some();
    root.wake_pending = false;
    if let Some(previous) = work.previous {
        let caller = state.workers.get_mut(&previous).unwrap();
        caller.root = Some(work.root);
        caller.mode = Mode::Running;
    }
    let worker = state.workers.get_mut(&work.worker).unwrap();
    worker.root = None;
    worker.mode = Mode::Bound;
    CHANGED.notify_all();
    Err(Error::Allocation)
}

pub(super) unsafe extern "win64" fn activate(root: usize, object: usize) {
    let context = checked(Context::inspect(object));
    let transfer = state().transfer(root, context, None);
    checked(start(checked(transfer)));
    super::notifications::publish();
}

fn park(address: usize) -> Result<()> {
    let mut state = state();
    loop {
        let worker = state.workers.get(&address).ok_or(Error::Operation)?;
        if worker.mode == Mode::Running {
            drop(state);
            inherit_processor(address);
            return Ok(());
        }
        if worker.mode != Mode::Blocked {
            return Err(Error::Operation);
        }
        state = CHANGED.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

fn sleep_root(root: usize, context: usize) -> Result<u8> {
    let mut state = state();
    let address = state.executing(root, context)?;
    let resource = state.resources.get_mut(&root).unwrap();
    if std::mem::take(&mut resource.wake_pending) {
        return Ok(1);
    }
    resource.subscribed = false;
    state.workers.get_mut(&address).unwrap().mode = Mode::Paused;
    CHANGED.notify_all();
    drop(state);
    super::notifications::publish();
    let mut state = super::state();
    while state.workers[&address].mode == Mode::Paused {
        if state.resources[&root].retiring {
            state.workers.get_mut(&address).unwrap().mode = Mode::Running;
            return Ok(0);
        }
        state = CHANGED.wait(state).unwrap_or_else(|e| e.into_inner());
    }
    Ok(1)
}

pub(super) unsafe extern "win64" fn deactivate(root: usize, object: usize) -> u8 {
    checked(sleep_root(root, object))
}

pub(super) unsafe extern "win64" fn ensure_visible(root: usize, object: usize) {
    let result = state().executing(root, object);
    checked(result);
    crate::kernel32::memory::FlushProcessWriteBuffers();
}

unsafe extern "win64" fn thread_id(address: usize) -> u32 {
    state().workers.get(&address).map_or(u32::MAX, |w| w.id)
}

unsafe extern "win64" fn switch_to(address: usize, object: usize, mode: u32) {
    let context = checked(Context::inspect(object));
    let result = {
        let mut state = state();
        state
            .active(address)
            .and_then(|root| state.transfer(root, context, Some((address, mode))))
    };
    checked(start(checked(result)));
    if mode == BLOCKING {
        checked(park(address));
    }
}

unsafe extern "win64" fn switch_out(address: usize, mode: u32) {
    let result = state().switch_out(address, mode);
    let blocking = checked(result);
    super::notifications::publish();
    if blocking {
        checked(park(address));
    }
}

unsafe extern "win64" fn yield_to_system(_address: usize) {
    crate::kernel32::time::SwitchToThread();
}
