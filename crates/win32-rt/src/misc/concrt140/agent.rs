//! Concurrency::agent lifecycle and terminal waits. The public declarations
//! and transitions follow MSVC 14.16 include/agents.h (agent_status, agent).
//! The MSVC x64 primary vftable contains the deleting destructor and run.
//!
//! The guest owns the complete derived object. A record holds the live
//! status and optional message source independently of version-dependent
//! private fields. Accessing status_port materializes the ISource at +8.

mod port;

use super::{enqueue_task, get_current_scheduler, COOPERATIVE_TIMEOUT_INFINITE};
use crate::misc::msvcp140::rtti::Table;
use crate::misc::vcruntime140::_purecall;
use crate::ucrt::cxx::{
    throw_concurrency_failure, throw_std_failure, ConcurrencyFailure, StdFailure,
};
use crate::Ptr;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

static VTABLE: Table<2, 1> = Table::new(
    &raw const VTABLE,
    [b".?AVagent@Concurrency@@"],
    [Ptr(deleting_dtor as *const ()), Ptr(_purecall as *const ())],
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
enum Phase {
    Created = 0,
    Runnable = 1,
    Started = 2,
    Done = 3,
    Canceled = 4,
}

impl Phase {
    fn terminal(self) -> bool {
        matches!(self, Self::Done | Self::Canceled)
    }
}

#[derive(Clone, Copy)]
enum Target {
    Default,
    Scheduler(usize, usize),
    Group(usize),
}

// The queued callback retains its own identity, not the guest object. A
// canceled agent may already be gone or its storage reused before dispatch.
struct Identity {
    address: usize,
    target: Target,
}

struct Record {
    id: Arc<Identity>,
    phase: Phase,
    revision: u64,
    port: Option<Arc<port::Port>>,
}

impl Record {
    fn transition(&mut self, phase: Phase) -> Option<port::Update> {
        self.phase = phase;
        self.revision += 1;
        self.port.as_ref().map(|port| port::Update {
            port: port.clone(),
            revision: self.revision,
            phase,
        })
    }
}

type Registry = HashMap<usize, Record>;
static CHANGED: Condvar = Condvar::new();

fn records() -> MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe fn virtual_method(object: usize, slot: usize) -> usize {
    if object == 0 {
        return 0;
    }
    let table = (object as *const *const usize).read_unaligned();
    if table.is_null() {
        return 0;
    }
    table.add(slot).read_unaligned()
}

unsafe fn create(this: *mut c_void, target: Target) -> *mut c_void {
    if this.is_null() {
        return this;
    }
    crate::com::register_static_ptr_slice(&VTABLE.slots);
    this.cast::<*const Ptr>()
        .write_unaligned(VTABLE.slots.as_ptr());
    let address = this as usize;
    records().insert(
        address,
        Record {
            id: Arc::new(Identity { address, target }),
            phase: Phase::Created,
            revision: 0,
            port: None,
        },
    );
    this
}

pub(super) unsafe extern "win64" fn ctor(this: *mut c_void) -> *mut c_void {
    create(this, Target::Default)
}

pub(super) unsafe extern "win64" fn ctor_scheduler(
    this: *mut c_void,
    scheduler: *mut c_void,
) -> *mut c_void {
    create(this, Target::Scheduler(scheduler as usize, 11))
}

pub(in crate::misc) unsafe extern "win64" fn vc10_agent_ctor_scheduler(
    this: *mut c_void,
    scheduler: *mut c_void,
) -> *mut c_void {
    create(this, Target::Scheduler(scheduler as usize, 9))
}

pub(super) unsafe extern "win64" fn ctor_group(
    this: *mut c_void,
    group: *mut c_void,
) -> *mut c_void {
    create(this, Target::Group(group as usize))
}

pub(super) unsafe extern "win64" fn dtor(this: *mut c_void) {
    if this.is_null() {
        return;
    }
    // Keep the source discoverable while targets run unlink_source and
    // release_ref. A reentrant destructor must never retire a newer agent.
    let key = this as usize;
    let mut registry = records();
    if let Some(port) = registry.get(&key).and_then(|record| record.port.clone()) {
        drop(registry);
        port.shutdown();
        registry = records();
        if !registry
            .get(&key)
            .and_then(|record| record.port.as_ref())
            .is_some_and(|current| Arc::ptr_eq(&port, current))
        {
            return;
        }
    }
    let prior = registry.remove(&key);
    drop(registry);
    if prior.is_some_and(|record| !record.phase.terminal()) {
        log::warn!("concrt140: destroying a nonterminal agent");
    }
    this.cast::<*const Ptr>()
        .write_unaligned(VTABLE.slots.as_ptr());
    CHANGED.notify_all();
}

unsafe extern "win64" fn deleting_dtor(this: *mut c_void, flags: u32) -> *mut c_void {
    dtor(this);
    if flags & 1 != 0 {
        crate::ucrt::heap::free(this);
    }
    this
}

pub(super) unsafe extern "win64" fn status(this: *mut c_void) -> i32 {
    records()
        .get(&(this as usize))
        .map_or(-1, |record| record.phase as i32)
}

pub(super) unsafe extern "win64" fn status_port(this: *mut c_void) -> *mut c_void {
    port::get(this, false)
}

pub(in crate::misc) unsafe extern "win64" fn vc10_status_port(this: *mut c_void) -> *mut c_void {
    port::get(this, true)
}

unsafe extern "win64" fn dispatch(data: *mut c_void) {
    let id = Arc::from_raw(data.cast::<Identity>());
    let address = id.address;
    let update = {
        let mut registry = records();
        let Some(record) = registry.get_mut(&address) else {
            return;
        };
        if !Arc::ptr_eq(&record.id, &id) || record.phase != Phase::Runnable {
            return;
        }
        record.transition(Phase::Started)
    };
    port::publish(update);
    let method = {
        let registry = records();
        if !registry
            .get(&address)
            .is_some_and(|record| Arc::ptr_eq(&record.id, &id) && record.phase == Phase::Started)
        {
            return;
        }
        virtual_method(address, 1)
    };
    drop(id);
    if method == 0 {
        _purecall();
    }
    // The derived run() must call done() itself. Once it does, another
    // thread may destroy the agent. Do not access any guest object on return.
    crate::call_guest8(method, address as u64, 0, 0, 0, 0, 0, 0, 0);
}

unsafe fn submit(target: Target, data: *mut c_void) -> bool {
    let proc = dispatch as *const () as usize;
    crate::register_native_va(proc as u64, proc);
    // Explicit targets are borrowed C++ references. Use the virtual ABI so
    // guest-defined schedulers and groups receive the same task as ours.
    let (object, slot) = match target {
        Target::Default => return enqueue_task(get_current_scheduler(), proc, data, null_mut()),
        Target::Scheduler(s, slot) => (s, slot),
        Target::Group(g) => (g, 0),
    };
    let schedule = virtual_method(object, slot);
    if schedule == 0 {
        return false;
    }
    crate::call_guest8(
        schedule,
        object as u64,
        proc as u64,
        data as u64,
        0,
        0,
        0,
        0,
        0,
    );
    true
}

pub(super) unsafe extern "win64" fn start(this: *mut c_void) -> u8 {
    let (id, update) = {
        let mut registry = records();
        let Some(record) = registry.get_mut(&(this as usize)) else {
            return 0;
        };
        if record.phase != Phase::Created {
            return 0;
        }
        (record.id.clone(), record.transition(Phase::Runnable))
    };
    port::publish(update);
    let target = id.target;
    let raw = Arc::into_raw(id);
    if submit(target, raw.cast_mut().cast()) {
        return 1;
    }
    // Submission failed before ownership transfer. Allow a retry unless
    // cancel() or done() won the transition in the meantime.
    let id = Arc::from_raw(raw);
    let update = records()
        .get_mut(&id.address)
        .filter(|record| Arc::ptr_eq(&record.id, &id) && record.phase == Phase::Runnable)
        .and_then(|record| record.transition(Phase::Created));
    port::publish(update);
    0
}

unsafe fn finish(this: *mut c_void, destination: Phase) -> u8 {
    let mut registry = records();
    let Some(record) = registry.get_mut(&(this as usize)) else {
        return 0;
    };
    if record.phase.terminal() || (destination == Phase::Canceled && record.phase == Phase::Started)
    {
        return 0;
    }
    let update = record.transition(destination);
    drop(registry);
    port::publish(update);
    CHANGED.notify_all();
    1
}

pub(super) unsafe extern "win64" fn cancel(this: *mut c_void) -> u8 {
    finish(this, Phase::Canceled)
}

pub(super) unsafe extern "win64" fn done(this: *mut c_void) -> u8 {
    finish(this, Phase::Done)
}

#[derive(Debug, PartialEq, Eq)]
enum WaitError {
    Timeout,
    Invalid,
}

impl WaitError {
    // Called only after the registry guard and any stack-owned state are gone.
    unsafe fn raise(self, single: bool) -> ! {
        match self {
            Self::Timeout => throw_concurrency_failure(ConcurrencyFailure::OperationTimedOut, None),
            Self::Invalid => throw_std_failure(
                StdFailure::InvalidArgument,
                if single { c"pAgent" } else { c"pAgents" }.as_ptr(),
            ),
        }
    }
}

enum Outputs {
    All(*mut i32),
    One(*mut i32, *mut usize),
}

// Use one lock for every terminal transition and the complete wait predicate.
// This avoids a missed wake between checking the last agent and parking, and
// keeps output arrays untouched until the entire wait succeeds.
unsafe fn wait_many(
    count: usize,
    agents: *const *mut c_void,
    output: Outputs,
    timeout: u32,
) -> Result<(), WaitError> {
    use crate::kernel32::memory::inaccessible;
    if agents.is_null()
        || count > isize::MAX as usize / size_of::<*mut c_void>()
        || inaccessible(agents as usize, count * size_of::<*mut c_void>(), false).is_some()
    {
        return Err(WaitError::Invalid);
    }
    let invalid_outputs = match output {
        Outputs::All(statuses) => {
            !statuses.is_null()
                && inaccessible(statuses as usize, count * size_of::<i32>(), true).is_some()
        }
        Outputs::One(status, index) => {
            count == 0
                || status.is_null()
                || index.is_null()
                || inaccessible(status as usize, size_of::<i32>(), true).is_some()
                || inaccessible(index as usize, size_of::<usize>(), true).is_some()
        }
    };
    if invalid_outputs {
        return Err(WaitError::Invalid);
    }
    let start = Instant::now();
    let key = |i| agents.add(i).read_unaligned() as usize;
    let mut registry = records();
    loop {
        let mut ready = 0;
        let mut first = None;
        for i in 0..count {
            let record = registry.get(&key(i)).ok_or(WaitError::Invalid)?;
            if record.phase.terminal() {
                ready += 1;
                first.get_or_insert((i, record.phase));
            }
        }
        match output {
            Outputs::All(statuses) if ready == count => {
                if !statuses.is_null() {
                    for i in 0..count {
                        let record = registry.get(&key(i)).ok_or(WaitError::Invalid)?;
                        statuses.add(i).write_unaligned(record.phase as i32);
                    }
                }
                return Ok(());
            }
            Outputs::One(status, index) => {
                if let Some((i, phase)) = first {
                    status.write_unaligned(phase as i32);
                    index.write_unaligned(i);
                    return Ok(());
                }
            }
            _ => (),
        }
        registry = if timeout == COOPERATIVE_TIMEOUT_INFINITE {
            CHANGED.wait(registry).unwrap_or_else(|e| e.into_inner())
        } else {
            let limit = Duration::from_millis(timeout.into());
            let remaining = limit
                .checked_sub(start.elapsed())
                .ok_or(WaitError::Timeout)?;
            CHANGED
                .wait_timeout(registry, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0
        };
    }
}

pub(super) unsafe extern "win64" fn wait(agent: *mut c_void, timeout: u32) -> i32 {
    let mut result = 0;
    if let Err(error) = wait_many(1, &agent, Outputs::All(&mut result), timeout) {
        error.raise(true);
    }
    result
}

pub(super) unsafe extern "win64" fn wait_for_all(
    count: usize,
    agents: *const *mut c_void,
    statuses: *mut i32,
    timeout: u32,
) {
    if let Err(error) = wait_many(count, agents, Outputs::All(statuses), timeout) {
        error.raise(false);
    }
}

pub(super) unsafe extern "win64" fn wait_for_one(
    count: usize,
    agents: *const *mut c_void,
    status: *mut i32,
    index: *mut usize,
    timeout: u32,
) {
    if let Err(error) = wait_many(count, agents, Outputs::One(status, index), timeout) {
        error.raise(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Agent = *mut c_void;

    unsafe fn resolve<T: Copy>(name: &str) -> T {
        let ptr = crate::lookup("concrt140.dll", name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(size_of::<T>(), size_of::<*const ()>());
        std::mem::transmute_copy(&ptr)
    }

    #[test]
    fn lifecycle_exports_and_terminal_waits_keep_unaligned_outputs_intact() {
        unsafe {
            let ctor: unsafe extern "win64" fn(Agent) -> Agent =
                resolve("??0agent@Concurrency@@QEAA@XZ");
            let dtor: unsafe extern "win64" fn(Agent) = resolve("??1agent@Concurrency@@UEAA@XZ");
            let status: unsafe extern "win64" fn(Agent) -> i32 =
                resolve("?status@agent@Concurrency@@QEAA?AW4agent_status@2@XZ");
            let start: unsafe extern "win64" fn(Agent) -> u8 =
                resolve("?start@agent@Concurrency@@QEAA_NXZ");
            let cancel: unsafe extern "win64" fn(Agent) -> u8 =
                resolve("?cancel@agent@Concurrency@@QEAA_NXZ");
            let done: unsafe extern "win64" fn(Agent) -> u8 =
                resolve("?done@agent@Concurrency@@IEAA_NXZ");
            let wait: unsafe extern "win64" fn(Agent, u32) -> i32 =
                resolve("?wait@agent@Concurrency@@SA?AW4agent_status@2@PEAV12@I@Z");
            let all: unsafe extern "win64" fn(usize, *const Agent, *mut i32, u32) =
                resolve("?wait_for_all@agent@Concurrency@@SAX_KPEAPEAV12@PEAW4agent_status@2@I@Z");
            let one: unsafe extern "win64" fn(usize, *const Agent, *mut i32, *mut usize, u32) =
                resolve(
                    "?wait_for_one@agent@Concurrency@@SAX_KPEAPEAV12@AEAW4agent_status@2@AEA_KI@Z",
                );
            let mut objects = [0x5au8; 34];
            let a = objects.as_mut_ptr().add(1).cast();
            let b = objects.as_mut_ptr().add(17).cast();
            assert_eq!(ctor(a), a);
            assert_eq!(ctor(b), b);
            assert_eq!(status(a), 0);
            assert_eq!(status(b), 0);
            let mut pointers = [0u8; 18];
            let agents = pointers.as_mut_ptr().add(1).cast::<Agent>();
            agents.write_unaligned(a);
            agents.add(1).write_unaligned(b);
            let mut values = [0x6au8; 10];
            let outputs = values.as_mut_ptr().add(1).cast::<i32>();
            let mut indices = [0x7au8; 10];
            let index = indices.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                wait_many(2, agents, Outputs::One(outputs, index), 0),
                Err(WaitError::Timeout)
            );
            assert_eq!(cancel(b), 1);
            assert_eq!(cancel(b), 0);
            assert_eq!(start(b), 0);
            assert_eq!(done(b), 0);
            assert_eq!(wait(b, 0), 4);
            assert_eq!(
                wait_many(2, agents, Outputs::All(outputs), 1),
                Err(WaitError::Timeout)
            );
            agents.write_unaligned(null_mut());
            assert_eq!(
                wait_many(2, agents, Outputs::All(outputs), 0),
                Err(WaitError::Invalid)
            );
            agents.write_unaligned(a);
            assert_eq!(values, [0x6a; 10]);
            assert_eq!(indices, [0x7a; 10]);
            one(2, agents, outputs, index, 0);
            assert_eq!((outputs.read_unaligned(), index.read_unaligned()), (4, 1));
            assert_eq!(done(a), 1);
            assert_eq!(done(a), 0);
            assert_eq!(start(a), 0);
            all(2, agents, outputs, 0);
            all(2, agents, null_mut(), 0);
            assert_eq!(
                (outputs.read_unaligned(), outputs.add(1).read_unaligned()),
                (3, 4)
            );
            assert_eq!(
                (values[0], values[9], indices[0], indices[9]),
                (0x6a, 0x6a, 0x7a, 0x7a)
            );
            dtor(a);
            dtor(b);
            assert_eq!(status(a), -1);
            assert_eq!((objects[0], objects[16], objects[33]), (0x5a, 0x5a, 0x5a));
        }
    }

    #[repr(C)]
    struct Deferred {
        table: *const usize,
        proc: usize,
        data: usize,
    }

    unsafe extern "win64" fn save(target: *mut Deferred, proc: usize, data: usize) {
        (*target).proc = proc;
        (*target).data = data;
    }

    unsafe fn deliver(pending: &mut Deferred) {
        let proc = std::mem::take(&mut pending.proc);
        let data = std::mem::take(&mut pending.data);
        assert_ne!(proc, 0);
        crate::call_guest8(proc, data as u64, 0, 0, 0, 0, 0, 0, 0);
    }

    unsafe extern "win64" fn run(this: Agent) {
        let observed = status(this);
        let canceled = cancel(this);
        this.cast::<u8>()
            .add(8)
            .cast::<i32>()
            .write_unaligned(observed);
        this.cast::<u8>().add(12).write(canceled);
        done(this);
    }

    #[test]
    fn both_virtual_scheduling_overloads_preserve_cancellation_and_storage_reuse() {
        unsafe {
            let schedule = save as *const () as usize;
            let method = run as *const () as usize;
            crate::register_native_va(schedule as u64, schedule);
            crate::register_native_va(method as u64, method);
            let vtable = [0usize, method];
            for (name, slot) in [
                ("??0agent@Concurrency@@QEAA@AEAVScheduler@1@@Z", 11),
                ("??0agent@Concurrency@@QEAA@AEAVScheduleGroup@1@@Z", 0),
            ] {
                let construct: unsafe extern "win64" fn(Agent, Agent) -> Agent = resolve(name);
                let mut table = [0usize; 12];
                table[slot] = schedule;
                let mut target = Deferred {
                    table: table.as_ptr(),
                    proc: 0,
                    data: 0,
                };
                let mut bytes = [0x55u8; 15];
                let this = bytes.as_mut_ptr().add(1).cast::<c_void>();
                let place = std::ptr::addr_of_mut!(target).cast();
                assert_eq!(construct(this, place), this);
                this.cast::<*const usize>().write_unaligned(vtable.as_ptr());
                assert_eq!(start(this), 1);
                assert_eq!(start(this), 0);
                assert_eq!(status(this), 1);
                assert_eq!(cancel(this), 1);
                dtor(this);
                assert_eq!(construct(this, place), this);
                this.cast::<*const usize>().write_unaligned(vtable.as_ptr());
                deliver(&mut target);
                assert_eq!(status(this), 0);
                assert_eq!(bytes[9], 0x55);
                assert_eq!(start(this), 1);
                deliver(&mut target);
                assert_eq!(status(this), 3);
                assert_eq!(wait(this, 0), 3);
                assert_eq!(bytes[9], 2);
                assert_eq!(bytes[13], 0);
                assert_eq!(cancel(this), 0);
                dtor(this);
                assert_eq!((bytes[0], bytes[14]), (0x55, 0x55));
            }
        }
    }

    #[test]
    fn default_target_executes_derived_run_and_wakes_waiter() {
        unsafe {
            let method = run as *const () as usize;
            crate::register_native_va(method as u64, method);
            let vtable = [0usize, method];
            let mut bytes = [0x34u8; 15];
            let this = bytes.as_mut_ptr().add(1).cast::<c_void>();
            ctor(this);
            this.cast::<*const usize>().write_unaligned(vtable.as_ptr());
            assert_eq!(start(this), 1);
            let mut value = -1;
            assert_eq!(wait_many(1, &this, Outputs::All(&mut value), 5000), Ok(()));
            assert_eq!(value, 3);
            assert_eq!((bytes[9], bytes[13]), (2, 0));
            dtor(this);
        }
    }
}
