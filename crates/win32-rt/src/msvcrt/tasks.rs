//! Structured collections and VC10 through ConcRT140 task groups.
//!
//! Scheduler, completion and beacon semantics adapted from Wine 12.0-rc2
//! dlls/msvcrt/concurrency.c, Copyright 2017 Piotr Caban. Test cases follow
//! dlls/msvcr120/tests/msvcr120.c, Copyright 2014 Yifu Wang for ESRI.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! MSVC 14.16 concrt.h (_TaskCollectionBase and _StructuredTaskCollection)
//! also permits inline construction. No registration is required before the
//! first operation. All shared guest fields are accessed under one lock,
//! with unaligned reads and writes even when MSVC uses interlocked accesses.
//! Callbacks run outside the lock. Only an integer ticket escapes to the
//! threadpool, so cancellation and helping can retire a stack chore before
//! a delayed pool callback runs.

use crate::misc::concrt140::{cancellation, schedule_chore, task_context, task_scheduler};
use crate::ucrt::cxx::{throw_concurrency_failure, ConcurrencyFailure};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

const CANCELLED_BIT: usize = 2;
const INITIAL: i32 = i32::MIN;
const COMPLETED: i32 = 1;
const CANCELED: i32 = 2;

#[repr(C)]
pub(crate) struct Collection {
    parent: usize,
    inline_flags: u32,
    token: usize,
    context: usize,
    count: i32,
    finished: i32,
    exception: usize,
    event: usize,
}

// Only the common prefix is accessed. The payload following it belongs
// to the caller and differs between versions of the C++ headers.
#[repr(C)]
pub(crate) struct Chore {
    vtable: usize,
    procedure: usize,
    owner: usize,
    wrapper: usize,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Collection>() == 56);
    assert!(offset_of!(Collection, inline_flags) == 8);
    assert!(offset_of!(Collection, token) == 16);
    assert!(offset_of!(Collection, context) == 24);
    assert!(offset_of!(Collection, count) == 32);
    assert!(offset_of!(Collection, finished) == 36);
    assert!(offset_of!(Collection, exception) == 40);
    assert!(offset_of!(Collection, event) == 48);
    assert!(offset_of!(Chore, procedure) == 8);
    assert!(offset_of!(Chore, owner) == 16);
    assert!(offset_of!(Chore, wrapper) == 24);
};

// VC11 and later task_group embed _TaskCollection (MSVC 14.16 concrt.h). Only
// the first 48 bytes are shared with _StructuredTaskCollection. In
// particular, the word at +48 is not a waiter for an unstructured group.
// The queue, tracking list, and event are private to the implementation.
// We keep these in STATE so concurrent callers need no aligned guest atomics.
#[repr(C)]
pub(crate) struct TaskCollection {
    parent: usize,
    inline_flags: u32,
    token: usize,
    context: usize,
    count: i32,
    finished: i32,
    exception: usize,
    tracker: [usize; 4],
    active: i32,
    exit: i32,
    status: i32,
    event: [usize; 9],
    original: usize,
    next: usize,
    extension: usize,
    cookies: [i32; 2],
    flags: i32,
    chaining: i32,
    queue: u32,
    position: i32,
    completion: usize,
    data: usize,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<TaskCollection>() == 232);
    assert!(offset_of!(TaskCollection, inline_flags) == offset_of!(Collection, inline_flags));
    assert!(offset_of!(TaskCollection, token) == offset_of!(Collection, token));
    assert!(offset_of!(TaskCollection, context) == offset_of!(Collection, context));
    assert!(offset_of!(TaskCollection, count) == offset_of!(Collection, count));
    assert!(offset_of!(TaskCollection, finished) == offset_of!(Collection, finished));
    assert!(offset_of!(TaskCollection, exception) == offset_of!(Collection, exception));
    assert!(offset_of!(TaskCollection, tracker) == 48);
    assert!(offset_of!(TaskCollection, event) == 96);
    assert!(offset_of!(TaskCollection, original) == 168);
    assert!(size_of::<Chore>() == 32);
};

// In x64 VC10 the token slot does not exist. The common execution state
// starts eight bytes earlier, and the embedded event ends at +0x90
// instead of +0xa8. Keep the original guest address as the chore owner.
// The unstructured constructor selects the layout for all later jobs
// and waiters. A structured VC10 object is constructed inline. Its PE
// exports read context at +16, count/finished at +24/+28, exception at
// +32 and the waiter at +40. Never write the VC11 waiter at +48.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TaskLayout {
    Vc10,
    #[default]
    WithToken,
}

#[repr(C)]
struct Progress {
    context: usize,
    count: i32,
    finished: i32,
    exception: usize,
}

impl TaskLayout {
    unsafe fn progress(self, group: *mut Collection) -> *mut Progress {
        let offset = match self {
            Self::Vc10 => 16,
            Self::WithToken => std::mem::offset_of!(Collection, context),
        };
        group.cast::<u8>().add(offset).cast()
    }
}

const _: () = {
    assert!(std::mem::size_of::<Progress>() == 24);
    assert!(std::mem::offset_of!(Progress, exception) == 16);
};

struct TaskGroup {
    layout: TaskLayout,
    // A caller entering during an earlier wait must observe its result
    // even when the next invocation has already reset the guest fields.
    result: Arc<AtomicI32>,
    scheduled: bool,
    token: usize,
    token_cancelled: bool,
    closing: bool,
    async_owner: usize,
    notifications: usize,
}

#[derive(Clone, Copy)]
enum Lifetime {
    Structured,
    Borrowed,
    Runtime(usize),
}

#[derive(Clone, Copy)]
struct Job {
    layout: TaskLayout,
    lifetime: Lifetime,
    collection: usize,
    chore: usize,
    scheduler: usize,
    started: bool,
}

struct Beacon {
    collection: usize,
    // Public inline _Is_signaled/_Raise/_Lower access this aligned LONG.
    signals: Box<AtomicI32>,
}

// An active group has one reference per queued/running job and one
// per RunAndWait. Only these live groups can inherit cancellation. The
// guest's parent field may be uninitialized before inlining.
#[derive(Default)]
struct Group {
    layout: TaskLayout,
    // Different threads may be waiting on one unstructured group from
    // different parents. All active parent edges participate in cancel.
    parents: BTreeSet<usize>,
    users: usize,
}

struct Tasks {
    sequence: usize,
    jobs: BTreeMap<usize, Job>,
    // An inline guest owner field is writable. Keep the ticket indexed by
    // the original address until completion or explicit handle release.
    by_chore: BTreeMap<usize, usize>,
    // Borrowed unstructured handles may be rescheduled only after a wait.
    // Entries retain addresses, never permission to dereference them.
    retained: BTreeMap<usize, usize>,
    unstructured: BTreeMap<usize, TaskGroup>,
    groups: BTreeMap<usize, Group>,
    beacons: BTreeMap<usize, Beacon>,
}

static STATE: Mutex<Tasks> = Mutex::new(Tasks {
    sequence: 0,
    jobs: BTreeMap::new(),
    by_chore: BTreeMap::new(),
    retained: BTreeMap::new(),
    unstructured: BTreeMap::new(),
    groups: BTreeMap::new(),
    beacons: BTreeMap::new(),
});
static CHANGED: Condvar = Condvar::new();

fn tasks() -> MutexGuard<'static, Tasks> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    // A nested RunAndWait must restore both the collection and chore of
    // the surrounding callback, including when a worker helps its caller.
    static ACTIVE: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

fn current() -> usize {
    ACTIVE.with_borrow(|stack| stack.last().map_or(0, |&(c, _)| c))
}

fn on_stack(collection: usize) -> bool {
    ACTIVE.with_borrow(|stack| stack.iter().any(|&(c, _)| c == collection))
}

struct Scope;

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|stack| {
            stack.pop();
        });
    }
}

// VC11 PPL throws the public task_canceled type. The private
// _Interruption_exception used by the CRT has a distinct RTTI name.
pub(crate) unsafe extern "win64" fn cancel_current_task() -> ! {
    throw_concurrency_failure(ConcurrencyFailure::TaskCanceled, None)
}

pub(crate) fn current_canceling() -> u8 {
    // A scheduled job retains its collection through the callback. Inline
    // work borrows the collection from its caller until _RunAndWait returns.
    unsafe { m120_stc_is_canceling(current() as *const Collection) }
}

// Callers hold STATE when inspecting or changing shared guest fields.
fn layout(state: &Tasks, collection: *const Collection) -> TaskLayout {
    state
        .unstructured
        .get(&(collection as usize))
        .map(|group| group.layout)
        .or_else(|| state.groups.get(&(collection as usize)).map(|g| g.layout))
        .unwrap_or_default()
}

unsafe fn cancelled(state: &Tasks, collection: *const Collection) -> bool {
    cancelled_at(layout(state, collection), collection)
}

unsafe fn cancelled_at(kind: TaskLayout, collection: *const Collection) -> bool {
    if collection.is_null() {
        return false;
    }
    let progress = kind.progress(collection.cast_mut());
    ptr::addr_of!((*progress).exception).read_unaligned() & CANCELLED_BIT != 0
}

pub(crate) unsafe extern "win64" fn m120_stc_ctor(
    this: *mut Collection,
    token: *mut c_void,
) -> *mut Collection {
    if !this.is_null() {
        // The lower 28 bits encode depth -1. The high nibble identifies a
        // structured group, as observed on Windows in Wine's VC120 test.
        this.cast::<u8>()
            .write_bytes(0, std::mem::size_of::<Collection>());
        ptr::addr_of_mut!((*this).inline_flags).write_unaligned(0x1fff_ffff);
        ptr::addr_of_mut!((*this).finished).write_unaligned(INITIAL);
        // MSVC pplcancellation_token.h uses 2 for explicit "none" and
        // null for the default token policy. A live token owns a
        // registration that cancels this collection. An unrecognized
        // pointer cannot be retained safely, so block admission.
        if !token.is_null() {
            ptr::addr_of_mut!((*this).context).write_unaligned(task_context());
        }
        if token.is_null() || token as usize == 2 {
            ptr::addr_of_mut!((*this).token).write_unaligned(token as usize);
        } else if let Some(tag) = cancellation::attach(this, token as usize) {
            ptr::addr_of_mut!((*this).token).write_unaligned(tag);
        } else {
            ptr::addr_of_mut!((*this).exception).write_unaligned(CANCELLED_BIT);
            log::warn!("ConcRT _StructuredTaskCollection: external cancellation token unsupported, group cancelled");
        }
    }
    this
}

pub(crate) unsafe extern "win64" fn m120_stc_is_canceling(this: *const Collection) -> u8 {
    let state = tasks();
    u8::from(cancelled(&state, this))
}

pub(crate) unsafe extern "win64" fn m120_cancel_beacon_ctor(this: *mut usize) -> *mut usize {
    if this.is_null() {
        return this;
    }
    let mut state = tasks();
    let collection = current();
    let signals = Box::new(AtomicI32::new(i32::from(cancelled(
        &state,
        collection as *const Collection,
    ))));
    this.write_unaligned(signals.as_ptr() as usize);
    state.beacons.insert(
        this as usize,
        Beacon {
            collection,
            signals,
        },
    );
    this
}

pub(crate) unsafe extern "win64" fn m120_cancel_beacon_dtor(this: *mut usize) {
    if !this.is_null() {
        let mut state = tasks();
        if state.beacons.remove(&(this as usize)).is_some() {
            this.write_unaligned(0);
        }
    }
}

pub(crate) unsafe extern "win64" fn m120_cancel_beacon_confirm(this: *mut usize) -> u8 {
    let state = tasks();
    let Some(beacon) = state.beacons.get(&(this as usize)) else {
        return 0;
    };
    if cancelled(&state, current() as *const Collection) {
        1
    } else {
        beacon.signals.fetch_sub(1, Ordering::SeqCst);
        0
    }
}

unsafe fn set_context_once(kind: TaskLayout, this: *mut Collection, context: usize) {
    let progress = kind.progress(this);
    let slot = ptr::addr_of_mut!((*progress).context);
    if slot.read_unaligned() == 0 {
        slot.write_unaligned(context);
    }
}

// MSVC structured_task_group::cancel applies transitively to the
// active subtree. An explicitly supplied cancellation token isolates its
// group. This also applies to the explicit "none" sentinel.
unsafe fn enter_group(
    state: &mut Tasks,
    this: *mut Collection,
    context: usize,
    kind: TaskLayout,
) -> bool {
    if cancelled_at(kind, this) {
        return false;
    }
    let key = this as usize;
    let outer = current();
    let inherit = outer != key
        && state.groups.contains_key(&outer)
        && (kind == TaskLayout::Vc10 || ptr::addr_of!((*this).token).read_unaligned() == 0);
    if inherit && cancelled(state, outer as *const Collection) {
        cancel_at(state, this, context, kind);
        return false;
    }
    let group = state.groups.entry(key).or_default();
    group.layout = kind;
    if inherit {
        group.parents.insert(outer);
    }
    group.users += 1;
    true
}

fn retire_group(groups: &mut BTreeMap<usize, Group>, key: usize) {
    if groups.remove(&key).is_some() {
        // A later stack object can reuse the same address. Never carry
        // cancellation across that lifetime boundary.
        for child in groups.values_mut() {
            child.parents.remove(&key);
        }
    }
}

fn leave_group(groups: &mut BTreeMap<usize, Group>, key: usize) {
    let Some(group) = groups.get_mut(&key) else {
        return;
    };
    group.users -= 1;
    if group.users == 0 {
        retire_group(groups, key);
    }
}

unsafe fn owned(state: &Tasks, chore: *const Chore) -> bool {
    state.by_chore.contains_key(&(chore as usize))
        || state.retained.contains_key(&(chore as usize))
        || ptr::addr_of!((*chore).owner).read_unaligned() != 0
}

unsafe fn finish(
    job: Job,
    by_chore: &mut BTreeMap<usize, usize>,
    retained: &mut BTreeMap<usize, usize>,
) {
    let chore = job.chore as *mut Chore;
    let collection = job.collection as *mut Collection;
    if !chore.is_null() {
        by_chore.remove(&job.chore);
        ptr::addr_of_mut!((*chore).owner).write_unaligned(0);
    }
    if !matches!(job.lifetime, Lifetime::Structured) {
        if job.chore != 0 && matches!(job.lifetime, Lifetime::Borrowed) {
            retained.insert(job.chore, job.collection);
        }
        let progress = job.layout.progress(collection);
        let count = ptr::addr_of_mut!((*progress).count);
        count.write_unaligned(count.read_unaligned().saturating_sub(1));
        return;
    }
    let progress = job.layout.progress(collection);
    let finished = ptr::addr_of_mut!((*progress).finished);
    // Before the wait, this counts completed chores. During a wait it is
    // negative until all previously scheduled chores have completed.
    let done = finished.read_unaligned();
    finished.write_unaligned(if done == INITIAL {
        1
    } else {
        done.saturating_add(1)
    });
}

unsafe fn cancel_locked(state: &mut Tasks, this: *mut Collection, context: usize) {
    let kind = layout(state, this);
    cancel_at(state, this, context, kind);
}

unsafe fn cancel_at(state: &mut Tasks, this: *mut Collection, context: usize, kind: TaskLayout) {
    set_context_once(kind, this, context);
    // Snapshot descendants while their jobs and waiters retain the guest
    // objects. Completion cannot retire an object until STATE is released.
    let mut affected = BTreeSet::from([this as usize]);
    loop {
        let before = affected.len();
        for (&key, group) in &state.groups {
            if !group.parents.is_disjoint(&affected) {
                affected.insert(key);
            }
        }
        if affected.len() == before {
            break;
        }
    }
    for &key in &affected {
        let collection = key as *mut Collection;
        let member = if collection == this {
            kind
        } else {
            layout(state, collection)
        };
        let progress = member.progress(collection);
        let slot = ptr::addr_of_mut!((*progress).exception);
        let bits = slot.read_unaligned();
        if bits & CANCELLED_BIT == 0 {
            slot.write_unaligned(bits | CANCELLED_BIT);
            for beacon in state.beacons.values() {
                if beacon.collection == key {
                    beacon.signals.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
    }
    let groups = &mut state.groups;
    let by_chore = &mut state.by_chore;
    let retained = &mut state.retained;
    let unstructured = &state.unstructured;
    state.jobs.retain(|_, job| {
        // Runtime-owned jobs still need deletion, and async groups
        // require exactly one completion notification per submission.
        if affected.contains(&job.collection)
            && !job.started
            && !matches!(job.lifetime, Lifetime::Runtime(_))
            && !unstructured
                .get(&job.collection)
                .is_some_and(|g| g.async_owner != 0)
        {
            finish(*job, by_chore, retained);
            leave_group(groups, job.collection);
            false
        } else {
            true
        }
    });
    CHANGED.notify_all();
}

pub(crate) unsafe extern "win64" fn m120_stc_cancel(this: *mut Collection) {
    if !this.is_null() {
        let context = task_context();
        cancel_locked(&mut tasks(), this, context);
    }
}

unsafe fn execute(this: *mut Collection, chore: *mut Chore) {
    let proc_va = ptr::addr_of!((*chore).procedure).read_unaligned();
    if proc_va == 0 {
        // A chore object without a procedure has no user work (Wine
        // execute_chore). Completion accounting still applies.
        return;
    }
    if let Err(error) = crate::audit_guest_callable(proc_va, "ConcRT chore") {
        log::error!("{error}");
        m120_stc_cancel(this);
        return;
    }
    ACTIVE.with_borrow_mut(|stack| stack.push((this as usize, chore as usize)));
    let _scope = Scope;
    if crate::has_guest_dispatcher() {
        // Preserve the runtime's EH barrier. An exception escaping this
        // guest procedure cannot be marshalled across native worker frames.
        crate::call_guest8(proc_va, chore as u64, 0, 0, 0, 0, 0, 0, 0);
    } else {
        let proc: unsafe extern "win64" fn(*mut Chore) = std::mem::transmute(proc_va);
        proc(chore);
    }
}

unsafe fn dispatch(ticket: usize) {
    let (job, run) = {
        let mut state = tasks();
        let Some(job) = state.jobs.get_mut(&ticket) else {
            return;
        };
        if job.started {
            return;
        }
        job.started = true;
        let job = *job;
        (job, !cancelled(&state, job.collection as *const Collection))
    };
    process(ticket, job, run);
}

unsafe fn process(ticket: usize, job: Job, run: bool) {
    if run {
        execute(job.collection as *mut Collection, job.chore as *mut Chore);
    }
    let mut state = tasks();
    if let Lifetime::Runtime(dtor) = job.lifetime {
        // A runtime-owned task_handle must also be deleted on cancellation.
        // Detach it before its virtual destructor (which may reenter us).
        // Keep the ticket live until deletion has completely returned.
        if let Some(chore) = state
            .jobs
            .get_mut(&ticket)
            .map(|j| std::mem::take(&mut j.chore))
        {
            if chore != 0 {
                state.by_chore.remove(&chore);
                ptr::addr_of_mut!((*(chore as *mut Chore)).owner).write_unaligned(0);
                drop(state);
                delete_chore(job.collection, chore, dtor);
                state = tasks();
            }
        }
    }
    if let Some(job) = state.jobs.remove(&ticket) {
        let Tasks {
            by_chore,
            retained,
            groups,
            ..
        } = &mut *state;
        finish(job, by_chore, retained);
        leave_group(groups, job.collection);
        CHANGED.notify_all();
        complete_async(state, job.collection);
    }
}

unsafe fn delete_chore(collection: usize, chore: usize, dtor: usize) {
    ACTIVE.with_borrow_mut(|stack| stack.push((collection, chore)));
    let _scope = Scope;
    // The Win64 scalar deleting destructor's second argument requests
    // deallocation in the same CRT that constructed the task_handle.
    if crate::has_guest_dispatcher() {
        crate::call_guest8(dtor, chore as u64, 1, 0, 0, 0, 0, 0, 0);
    } else {
        let destroy: unsafe extern "win64" fn(*mut Chore, u32) -> *mut Chore =
            std::mem::transmute(dtor);
        destroy(chore as *mut Chore, 1);
    }
}

// The native thunk is invoked through call_guest8 by the ConcRT scheduler.
unsafe extern "win64" fn worker(
    ticket: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    dispatch(ticket as usize);
    0
}

// A wrapper published in the chore may also be invoked by guest code. Claim
// the same ticket as the threadpool so a race cannot invoke a chore twice.
unsafe extern "win64" fn chore_wrapper(chore: *mut Chore) {
    let ticket = tasks().by_chore.get(&(chore as usize)).copied();
    if let Some(ticket) = ticket {
        dispatch(ticket);
    }
}

unsafe fn queue(
    kind: TaskLayout,
    this: *mut Collection,
    chore: *mut Chore,
    wrapper: usize,
    scheduler: usize,
    context: usize,
) -> Option<usize> {
    let mut state = tasks();
    let owner = ptr::addr_of_mut!((*chore).owner);
    if owned(&state, chore) {
        drop(state);
        throw_concurrency_failure(
            ConcurrencyFailure::InvalidMultipleScheduling,
            Some(c"Chore scheduled multiple times"),
        );
    }
    let progress = kind.progress(this);
    let count = ptr::addr_of_mut!((*progress).count);
    let (Some(total), Some(ticket)) = (
        count.read_unaligned().checked_add(1),
        state.sequence.checked_add(1),
    ) else {
        cancel_at(&mut state, this, context, kind);
        drop(state);
        log::error!("ConcRT task queue counter exhausted");
        return None;
    };
    if !enter_group(&mut state, this, context, kind) {
        return None;
    }
    state.sequence = ticket;
    set_context_once(kind, this, context);
    owner.write_unaligned(this as usize);
    ptr::addr_of_mut!((*chore).wrapper).write_unaligned(wrapper);
    count.write_unaligned(total);
    state.by_chore.insert(chore as usize, ticket);
    state.jobs.insert(
        ticket,
        Job {
            layout: kind,
            collection: this as usize,
            chore: chore as usize,
            scheduler,
            started: false,
            lifetime: Lifetime::Structured,
        },
    );
    CHANGED.notify_all();
    Some(ticket)
}

unsafe fn schedule_structured(
    kind: TaskLayout,
    this: *mut Collection,
    chore: *mut Chore,
    placement: *mut c_void,
) {
    if this.is_null() || chore.is_null() {
        log::warn!("ConcRT _Schedule called with a null collection or chore");
        return;
    }
    let context = task_context();
    let scheduler = task_scheduler();
    let proc_va = worker as *const () as usize;
    let wrapper = chore_wrapper as *const () as usize;
    crate::register_native_va(proc_va as u64, proc_va);
    crate::register_native_va(wrapper as u64, wrapper);

    let Some(ticket) = queue(kind, this, chore, wrapper, scheduler, context) else {
        return;
    };

    if !schedule_chore(proc_va, ticket, placement) {
        log::warn!("ConcRT threadpool submission failed, running chore on the caller");
        dispatch(ticket);
    }
}

pub(crate) unsafe extern "win64" fn m120_stc_schedule_loc(
    this: *mut Collection,
    chore: *mut Chore,
    placement: *mut c_void,
) {
    schedule_structured(TaskLayout::WithToken, this, chore, placement)
}

pub(crate) unsafe extern "win64" fn m100_stc_schedule(this: *mut Collection, chore: *mut Chore) {
    schedule_structured(TaskLayout::Vc10, this, chore, ptr::null_mut())
}

pub(crate) unsafe extern "win64" fn m120_stc_schedule(this: *mut Collection, chore: *mut Chore) {
    m120_stc_schedule_loc(this, chore, ptr::null_mut())
}

// Help by running queued chores from this collection, newest first. Waits
// use a sidecar condition variable so no unaligned atomic wait is necessary.
unsafe fn wait(this: *mut Collection, joined: bool, kind: TaskLayout) -> i32 {
    let scheduler = task_scheduler();
    let context = task_context();
    let mut state = tasks();
    loop {
        let next = state.jobs.iter().rev().find_map(|(&ticket, job)| {
            (job.collection == this as usize && job.scheduler == scheduler && !job.started)
                .then_some(ticket)
        });
        if let Some(ticket) = next {
            drop(state);
            dispatch(ticket);
            state = tasks();
            continue;
        }

        let progress = kind.progress(this);
        // Both structured layouts place the waiter immediately after
        // the common progress fields. VC10 ends after this pointer.
        progress.add(1).cast::<usize>().write_unaligned(context);
        let count = ptr::addr_of_mut!((*progress).count);
        let finished = ptr::addr_of_mut!((*progress).finished);
        let total = count.read_unaligned();
        let done = finished.read_unaligned();
        count.write_unaligned(0);
        let delta = if done == INITIAL { 0 } else { done };
        // A stale or damaged guest counter must neither release storage
        // while a worker is active nor wait forever for a nonexistent job.
        let outstanding = state
            .jobs
            .values()
            .filter(|j| j.collection == this as usize)
            .count();
        let balance = -i32::try_from(outstanding).unwrap_or(i32::MAX);
        finished.write_unaligned(balance);
        if delta.checked_sub(total) != Some(balance) {
            cancel_at(&mut state, this, context, kind);
            drop(state);
            log::warn!("ConcRT completion counters do not match live chores");
            state = tasks();
            continue;
        }
        if balance == 0 {
            if joined {
                leave_group(&mut state.groups, this as usize);
            }
            return if cancelled_at(kind, this) {
                CANCELED
            } else {
                COMPLETED
            };
        }
        state = CHANGED.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

unsafe fn run_structured(kind: TaskLayout, this: *mut Collection, chore: *mut Chore) -> i32 {
    if this.is_null() || on_stack(this as usize) {
        log::warn!("ConcRT cannot wait on a null or currently executing collection");
        return 0;
    }
    let context = task_context();
    let mut state = tasks();
    if !chore.is_null() && owned(&state, chore) {
        drop(state);
        throw_concurrency_failure(
            ConcurrencyFailure::InvalidMultipleScheduling,
            Some(c"Chore scheduled multiple times"),
        );
    }
    let joined = enter_group(&mut state, this, context, kind);
    drop(state);
    if joined && !chore.is_null() {
        execute(this, chore);
    }
    wait(this, joined, kind)
}

pub(crate) unsafe extern "win64" fn m120_stc_run_and_wait(
    this: *mut Collection,
    chore: *mut Chore,
) -> i32 {
    run_structured(TaskLayout::WithToken, this, chore)
}

pub(crate) unsafe extern "win64" fn m100_stc_run_and_wait(
    this: *mut Collection,
    chore: *mut Chore,
) -> i32 {
    run_structured(TaskLayout::Vc10, this, chore)
}

pub(crate) unsafe extern "win64" fn m100_stc_cancel(this: *mut Collection) {
    if !this.is_null() {
        let context = task_context();
        cancel_at(&mut tasks(), this, context, TaskLayout::Vc10);
    }
}

pub(crate) unsafe extern "win64" fn m100_stc_is_canceling(this: *const Collection) -> u8 {
    if this.is_null() {
        return 0;
    }
    let context = task_context();
    let _guard = tasks();
    set_context_once(TaskLayout::Vc10, this.cast_mut(), context);
    u8::from(cancelled_at(TaskLayout::Vc10, this))
}

pub(crate) unsafe extern "win64" fn m100_stc_abort(this: *mut Collection) {
    if !this.is_null() {
        m100_stc_cancel(this);
        if !on_stack(this as usize) {
            wait(this, false, TaskLayout::Vc10);
        }
    }
}

pub(crate) unsafe extern "win64" fn m120_stc_abort(this: *mut Collection) {
    if !this.is_null() {
        m120_stc_cancel(this);
        if !on_stack(this as usize) {
            wait(this, false, TaskLayout::WithToken);
        }
    }
}

pub(crate) unsafe extern "win64" fn m120_stc_dtor(this: *mut Collection) {
    if this.is_null() {
        return;
    }
    let missing_wait = {
        let _guard = tasks();
        ptr::addr_of!((*this).count).read_unaligned() != 0
    };
    if missing_wait {
        // MSVC _TaskCleanup joins first: queued tasks can own references
        // into a caller's stack. No lock or Rust-owned data crosses a throw.
        m120_stc_abort(this);
    }
    cancellation::cleanup(this);
    if missing_wait && crate::misc::vcruntime140::__uncaught_exception() == 0 {
        throw_concurrency_failure(
            ConcurrencyFailure::MissingWait,
            Some(c"Missing call to _RunAndWait"),
        );
    }
}

pub(crate) unsafe extern "win64" fn m120_chore_check(chore: *mut Chore) {
    // ppl.h task_handle checks liveness before releasing user-owned storage.
    // Both task collection kinds register their live jobs in STATE.
    if chore.is_null() {
        return;
    }
    let context = task_context();
    let mut state = tasks();
    if state.retained.remove(&(chore as usize)).is_some() {
        return;
    }
    let Some(&ticket) = state.by_chore.get(&(chore as usize)) else {
        // A guest owner field is not evidence that the group is one of
        // ours. In particular, never cancel a group using a copied handle.
        let detached = ptr::addr_of!((*chore).owner).read_unaligned() == 0;
        drop(state);
        if !detached {
            log::warn!("ConcRT _CheckTaskCollection: rejecting an unregistered chore owner");
        }
        return;
    };
    let owner = state.jobs[&ticket].collection;
    cancel_locked(&mut state, owner as *mut Collection, context);
    if ACTIVE.with_borrow(|s| s.iter().any(|&(_, ch)| ch == chore as usize)) {
        // A callback releasing its own handle must not deadlock on
        // itself or publish metadata through the released handle.
        state.by_chore.remove(&(chore as usize));
        if let Some(job) = state.jobs.get_mut(&ticket) {
            job.chore = 0;
            ptr::addr_of_mut!((*chore).owner).write_unaligned(0);
        }
        return;
    }
    while state.jobs.contains_key(&ticket) {
        state = CHANGED.wait(state).unwrap_or_else(|e| e.into_inner());
    }
    state.retained.remove(&(chore as usize));
}

// Concurrency::task_group (MSVC 14.16 concrt.h and ppl.h). A task group
// supports multiple waiting contexts and non-LIFO scheduling. It owns
// lambda-backed task handles, whereas a passed-in task_handle is borrowed.
// Wait resets even a cancelled group for reuse, unlike a structured wait.
// All contexts share one job index instead of creating scheduler aliases.
unsafe fn tc_create(
    this: *mut TaskCollection,
    token: *mut c_void,
    layout: TaskLayout,
) -> *mut TaskCollection {
    if this.is_null() {
        return this;
    }
    let key = this as usize;
    let context = task_context();
    let mut state = tasks();
    if state.unstructured.contains_key(&key) || state.groups.contains_key(&key) {
        drop(state);
        log::warn!("ConcRT _TaskCollection: rejecting construction over a live group");
        return ptr::null_mut();
    }
    // Pair registration and phase sampling with insertion under STATE.
    // _Cancel drops its own registry lock before taking this one.
    let phase = if token.is_null() || token as usize == 2 {
        Some(false)
    } else {
        cancellation::retain(token as usize)
    };
    let token_cancelled = phase.unwrap_or(true);
    let token = if phase.is_some() { token as usize } else { 0 };
    this.cast::<u8>().write_bytes(
        0,
        match layout {
            TaskLayout::Vc10 => 192,
            TaskLayout::WithToken => std::mem::size_of::<TaskCollection>(),
        },
    );
    let raw = this.cast::<u8>();
    raw.cast::<usize>().write_unaligned(current());
    raw.add(8).cast::<u32>().write_unaligned(0x0fff_ffff);
    let progress = layout.progress(this.cast());
    ptr::addr_of_mut!((*progress).context).write_unaligned(context);
    ptr::addr_of_mut!((*progress).finished).write_unaligned(INITIAL);
    match layout {
        TaskLayout::Vc10 => {
            raw.add(0x78).cast::<u32>().write_unaligned(2);
            raw.add(0x90).cast::<usize>().write_unaligned(key);
        }
        TaskLayout::WithToken => ptr::addr_of_mut!((*this).original).write_unaligned(key),
    }
    if token_cancelled {
        ptr::addr_of_mut!((*progress).exception).write_unaligned(CANCELLED_BIT);
    }
    if layout == TaskLayout::WithToken {
        ptr::addr_of_mut!((*this).token).write_unaligned(token);
    }
    state.unstructured.insert(
        key,
        TaskGroup {
            layout,
            result: Arc::new(AtomicI32::new(0)),
            scheduled: false,
            token,
            token_cancelled,
            closing: false,
            async_owner: 0,
            notifications: 0,
        },
    );
    drop(state);
    if phase.is_none() {
        log::warn!(
            "ConcRT _TaskCollection: external cancellation token unsupported, group cancelled"
        );
    }
    this
}

// Only groups retaining this specific token observe its cancellation.
// Reusable groups keep the cancellation across waits for the token's life.
pub(crate) unsafe fn cancel_from_token(token: usize) {
    let mut state = tasks();
    let groups: Vec<usize> = state
        .unstructured
        .iter_mut()
        .filter_map(|(&key, group)| {
            if group.token != token {
                return None;
            }
            group.token_cancelled = true;
            Some(key)
        })
        .collect();
    for key in groups {
        // Unstructured groups already have a context from construction.
        cancel_locked(&mut state, key as *mut Collection, 0);
    }
}

pub(crate) unsafe extern "win64" fn tc_ctor_vc10(this: *mut TaskCollection) -> *mut TaskCollection {
    tc_create(this, ptr::null_mut(), TaskLayout::Vc10)
}

pub(crate) unsafe extern "win64" fn tc_ctor_token(
    this: *mut TaskCollection,
    token: *mut c_void,
) -> *mut TaskCollection {
    tc_create(this, token, TaskLayout::WithToken)
}

pub(crate) unsafe extern "win64" fn tc_ctor(this: *mut TaskCollection) -> *mut TaskCollection {
    tc_ctor_token(this, ptr::null_mut())
}

pub(crate) unsafe extern "win64" fn tc_is_canceling(this: *const TaskCollection) -> u8 {
    let state = tasks();
    u8::from(state.unstructured.contains_key(&(this as usize)) && cancelled(&state, this.cast()))
}

pub(crate) unsafe extern "win64" fn tc_cancel(this: *mut TaskCollection) {
    let context = task_context();
    let mut state = tasks();
    if state.unstructured.contains_key(&(this as usize)) {
        cancel_locked(&mut state, this.cast(), context);
    }
}

// _UnrealizedChore's runtime-ownership byte immediately follows the common
// Win64 chore prefix. Only the unstructured APIs may inspect that field.
unsafe fn tc_lifetime(chore: *mut Chore) -> Option<Lifetime> {
    match chore.cast::<u8>().add(std::mem::size_of::<Chore>()).read() {
        0 => Some(Lifetime::Borrowed),
        1 => {
            let vtable = ptr::addr_of!((*chore).vtable).read_unaligned();
            let dtor = crate::crash::read_u64(vtable as u64)? as usize;
            if !crate::crash::safe_read(dtor as u64, &mut [0])
                || crate::audit_guest_callable(dtor, "ConcRT deleting destructor").is_err()
            {
                return None;
            }
            Some(Lifetime::Runtime(dtor))
        }
        _ => None,
    }
}

type SubmitChore = unsafe fn(usize, usize, *mut c_void) -> bool;

// Atomically reserve inline work along with the wait result. In particular
// another waiting context cannot complete the group between registration
// of an inline callback and the call to its user procedure.
unsafe fn tc_submit(
    this: *mut TaskCollection,
    chore: *mut Chore,
    placement: *mut c_void,
    submit: Option<SubmitChore>,
) -> Option<Arc<AtomicI32>> {
    let inline = submit.is_none();
    let key = this as usize;
    let context = task_context();
    let scheduler = task_scheduler();
    let proc_va = worker as *const () as usize;
    let wrapper = chore_wrapper as *const () as usize;
    if !chore.is_null() {
        crate::register_native_va(proc_va as u64, proc_va);
        crate::register_native_va(wrapper as u64, wrapper);
    }
    let mut state = tasks();
    let group = state.unstructured.get(&key)?;
    let layout = group.layout;
    if group.closing && !on_stack(key) {
        drop(state);
        log::warn!("ConcRT _TaskCollection: rejecting work on a closing group");
        return None;
    }
    if chore.is_null() {
        let cycle = Arc::clone(&group.result);
        // A plain wait also participates in the calling context's
        // cancellation subtree. All wait holds retire when this cycle
        // publishes its result, even if a later cycle reuses the object.
        enter_group(&mut state, this.cast(), context, layout);
        return Some(cycle);
    }
    if owned(&state, chore) {
        drop(state);
        throw_concurrency_failure(
            ConcurrencyFailure::InvalidMultipleScheduling,
            Some(c"Chore scheduled multiple times"),
        );
    }
    let cycle = Arc::clone(&group.result);
    if group.async_owner != 0 && !async_has_reference(&state, key, group) {
        cancel_locked(&mut state, this.cast(), context);
        drop(state);
        log::warn!("ConcRT _AsyncTaskCollection: missing task reference, group cancelled");
        return Some(cycle);
    }
    if inline {
        enter_group(&mut state, this.cast(), context, layout);
    }
    let Some(lifetime) = tc_lifetime(chore) else {
        cancel_locked(&mut state, this.cast(), context);
        complete_async(state, key);
        log::warn!("ConcRT _TaskCollection: invalid task_handle ownership or deleting destructor, group cancelled");
        return Some(cycle);
    };
    if ptr::addr_of!((*chore).procedure).read_unaligned() == 0 {
        cancel_locked(&mut state, this.cast(), context);
        log::warn!("ConcRT _TaskCollection: null procedure, group cancelled");
    }
    let progress = layout.progress(this.cast());
    let count = ptr::addr_of_mut!((*progress).count);
    let (Some(total), Some(ticket)) = (
        count.read_unaligned().checked_add(1),
        state.sequence.checked_add(1),
    ) else {
        cancel_locked(&mut state, this.cast(), context);
        drop(state);
        log::error!("ConcRT _TaskCollection queue counter exhausted");
        if let Lifetime::Runtime(dtor) = lifetime {
            delete_chore(key, chore as usize, dtor);
        }
        complete_async(tasks(), key);
        return Some(cycle);
    };
    // Inherited cancellation during admission may remove older queued
    // siblings. Reserve this count first so those decrements survive.
    count.write_unaligned(total);
    let run = enter_group(&mut state, this.cast(), context, layout);
    if !run {
        // Retain a cancelled task until cleanup too. Its user function
        // must not run but it may own a guest deleting destructor.
        state.groups.entry(key).or_default().users += 1;
    }
    state.sequence = ticket;
    if !inline {
        state.unstructured.get_mut(&key)?.scheduled = true;
    }
    let job = Job {
        layout,
        collection: key,
        chore: chore as usize,
        scheduler,
        started: inline,
        lifetime,
    };
    ptr::addr_of_mut!((*chore).owner).write_unaligned(key);
    ptr::addr_of_mut!((*chore).wrapper).write_unaligned(wrapper);
    state.by_chore.insert(chore as usize, ticket);
    state.jobs.insert(ticket, job);
    CHANGED.notify_all();
    drop(state);
    if let Some(submit) = submit {
        if !run || !submit(proc_va, ticket, placement) {
            // A cancelled task only has lifetime cleanup. On a failed pool
            // submission we execute locally so the caller never loses work.
            if run {
                log::warn!("ConcRT _TaskCollection submission failed, running chore on the caller");
            }
            dispatch(ticket);
        }
    } else {
        process(ticket, job, run);
    }
    Some(cycle)
}

pub(crate) unsafe extern "win64" fn tc_schedule_loc(
    this: *mut TaskCollection,
    chore: *mut Chore,
    placement: *mut c_void,
) {
    if chore.is_null() || tc_submit(this, chore, placement, Some(schedule_chore)).is_none() {
        log::warn!("ConcRT _TaskCollection::_Schedule: invalid group or chore");
    }
}

pub(crate) unsafe extern "win64" fn tc_schedule(this: *mut TaskCollection, chore: *mut Chore) {
    tc_schedule_loc(this, chore, ptr::null_mut())
}

unsafe fn tc_wait(this: *mut TaskCollection, cycle: Arc<AtomicI32>) -> i32 {
    let scheduler = task_scheduler();
    let key = this as usize;
    let mut state = tasks();
    loop {
        let result = cycle.load(Ordering::Relaxed);
        if result != 0 {
            return result;
        }
        let mut pending = false;
        let next = state.jobs.iter().rev().find_map(|(&ticket, job)| {
            if job.collection != key {
                return None;
            }
            pending = true;
            (!job.started && job.scheduler == scheduler).then_some(ticket)
        });
        if let Some(ticket) = next {
            drop(state);
            dispatch(ticket);
            state = tasks();
            continue;
        }
        if pending
            || state
                .unstructured
                .get(&key)
                .is_some_and(|g| g.notifications != 0)
        {
            state = CHANGED.wait(state).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        // Only the first waiter to observe quiescence resets the group.
        // Publish its result to all waiters before allowing new work.
        let status = if cancelled(&state, this.cast()) {
            CANCELED
        } else {
            COMPLETED
        };
        retire_group(&mut state.groups, key);
        state.retained.retain(|_, owner| *owner != key);
        let Some(group) = state.unstructured.get_mut(&key) else {
            return 0;
        };
        if group.closing {
            state.unstructured.remove(&key);
        } else {
            group.scheduled = false;
            group.result = Arc::new(AtomicI32::new(0));
            if !group.token_cancelled {
                let progress = group.layout.progress(this.cast());
                ptr::addr_of_mut!((*progress).exception).write_unaligned(0);
            }
        }
        cycle.store(status, Ordering::Relaxed);
        CHANGED.notify_all();
        return status;
    }
}

pub(crate) unsafe extern "win64" fn tc_run_and_wait(
    this: *mut TaskCollection,
    chore: *mut Chore,
) -> i32 {
    if on_stack(this as usize) {
        log::warn!("ConcRT _TaskCollection cannot wait for its own executing callback");
        return 0;
    }
    match tc_submit(this, chore, ptr::null_mut(), None) {
        Some(cycle) => tc_wait(this, cycle),
        None => 0,
    }
}

pub(crate) unsafe extern "win64" fn tc_dtor(this: *mut TaskCollection) {
    let key = this as usize;
    if on_stack(key) {
        log::warn!("ConcRT _TaskCollection cannot destroy its own executing group");
        return;
    }
    let context = task_context();
    let mut state = tasks();
    let Some(group) = state.unstructured.get_mut(&key) else {
        return;
    };
    if group.async_owner != 0 {
        drop(state);
        log::warn!("ConcRT _TaskCollection: embedded async group requires owner release");
        return;
    }
    if group.closing {
        return;
    }
    group.closing = true;
    let token = group.token;
    let missing = group.scheduled;
    let cycle = Arc::clone(&group.result);
    if missing || state.jobs.values().any(|job| job.collection == key) {
        cancel_locked(&mut state, this.cast(), context);
    }
    drop(state);
    tc_wait(this, cycle);
    cancellation::release(token);
    if missing && crate::misc::vcruntime140::__uncaught_exception() == 0 {
        throw_concurrency_failure(
            ConcurrencyFailure::MissingWait,
            Some(c"Missing call to _RunAndWait"),
        );
    }
}

// _AsyncTaskCollection embeds its group after _RefCounterBase. The guest
// inlines _Reference before every schedule and _Release for user references
// (MSVC 14.16 concrt.h). Each accepted task owns exactly one such reference.
// The last release invokes virtual slot 1. Slot 0 is the deleting destructor.
#[repr(C)]
pub(crate) struct AsyncTaskCollection {
    vtable: *const AsyncVtable,
    refs: AtomicI32,
    group: TaskCollection,
}

#[repr(C)]
struct AsyncVtable {
    dtor: unsafe extern "win64" fn(*mut AsyncTaskCollection, u32) -> *mut AsyncTaskCollection,
    destroy: unsafe extern "win64" fn(*mut AsyncTaskCollection),
}

static ASYNC_VTABLE: AsyncVtable = AsyncVtable {
    dtor: async_dtor,
    destroy: async_destroy,
};

const ASYNC_GROUP: usize = std::mem::offset_of!(AsyncTaskCollection, group);
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(offset_of!(AsyncTaskCollection, refs) == 8);
    assert!(ASYNC_GROUP == 16);
    assert!(size_of::<AsyncTaskCollection>() == 248);
    assert!(offset_of!(TaskCollection, completion) == 216);
    assert!(offset_of!(TaskCollection, data) == 224);
};

pub(crate) unsafe extern "win64" fn async_new(token: *mut c_void) -> *mut AsyncTaskCollection {
    // VC new can call the guest's allocation handler or raise bad_alloc.
    // Do not acquire STATE or any lifetime resources before it succeeds.
    let object = crate::msvcrt::alloc::vc_operator_new(std::mem::size_of::<AsyncTaskCollection>())
        .cast::<AsyncTaskCollection>();
    if object.is_null() || !object.is_aligned() {
        crate::ucrt::heap::free(object.cast());
        log::error!("ConcRT _AsyncTaskCollection::_NewCollection: invalid heap alignment");
        return ptr::null_mut();
    }
    crate::com::register_vtbl_struct(&ASYNC_VTABLE);
    let completion = async_notify as *const () as usize;
    crate::register_native_va(completion as u64, completion);
    ptr::addr_of_mut!((*object).vtable).write_unaligned(&ASYNC_VTABLE);
    ptr::addr_of_mut!((*object).refs).write_unaligned(AtomicI32::new(1));
    let member = ptr::addr_of_mut!((*object).group);
    if tc_ctor_token(member, token).is_null() {
        crate::ucrt::heap::free(object.cast());
        return ptr::null_mut();
    }
    ptr::addr_of_mut!((*member).completion).write_unaligned(completion);
    ptr::addr_of_mut!((*member).data).write_unaligned(object as usize);
    let mut state = tasks();
    if let Some(group) = state.unstructured.get_mut(&(member as usize)) {
        group.async_owner = object as usize;
        object
    } else {
        drop(state);
        crate::ucrt::heap::free(object.cast());
        ptr::null_mut()
    }
}

// Only pointers registered by async_new may reach the atomic accesses.
// This is our own aligned process-heap allocation, retained under STATE.
// Untrusted guest pointers, including interior addresses, are never probed.
fn async_key(state: &Tasks, owner: usize) -> Option<usize> {
    let key = owner.checked_add(ASYNC_GROUP)?;
    let group = state.unstructured.get(&key)?;
    (owner != 0 && group.async_owner == owner).then_some(key)
}

unsafe fn async_has_reference(state: &Tasks, key: usize, group: &TaskGroup) -> bool {
    let owner = group.async_owner as *mut AsyncTaskCollection;
    let refs = (*owner).refs.load(Ordering::SeqCst);
    let jobs = state.jobs.values().filter(|j| j.collection == key).count();
    // Every job needs a new reservation. An executing task can schedule
    // another chore after the outside owner has released the collection.
    // Its own registered job already holds the caller's reference.
    let needed = if jobs != 0 && on_stack(key) { 1 } else { 2 };
    refs >= needed && (refs - needed) as usize >= jobs + group.notifications
}

unsafe fn retire_async(state: &mut Tasks, owner: usize) -> Option<usize> {
    let key = async_key(state, owner)?;
    let group = &state.unstructured[&key];
    if group.notifications != 0
        || state.jobs.values().any(|job| job.collection == key)
        || (*(owner as *mut AsyncTaskCollection))
            .refs
            .load(Ordering::SeqCst)
            != 0
    {
        return None;
    }
    let status = if cancelled(state, key as *const Collection) {
        CANCELED
    } else {
        COMPLETED
    };
    let token = group.token;
    group.result.store(status, Ordering::Relaxed);
    retire_group(&mut state.groups, key);
    state.retained.retain(|_, group| *group != key);
    state.unstructured.remove(&key);
    CHANGED.notify_all();
    Some(token)
}

unsafe extern "win64" fn async_dtor(
    object: *mut AsyncTaskCollection,
    flags: u32,
) -> *mut AsyncTaskCollection {
    let disposed = retire_async(&mut tasks(), object as usize);
    if let Some(token) = disposed {
        cancellation::release(token);
        if flags & 1 != 0 {
            crate::ucrt::heap::free(object.cast());
        }
    } else {
        log::warn!("ConcRT _AsyncTaskCollection::_Destroy: foreign or still-referenced object");
    }
    object
}

pub(crate) unsafe extern "win64" fn async_destroy(object: *mut AsyncTaskCollection) {
    async_dtor(object, 1);
}

// A guest can see the completion pointer. Only consume a reference after
// the associated callback and the task_handle destructor have both returned.
unsafe extern "win64" fn async_notify(object: *mut AsyncTaskCollection) {
    let mut state = tasks();
    let Some(key) = async_key(&state, object as usize) else {
        return;
    };
    let Some(group) = state.unstructured.get_mut(&key) else {
        return;
    };
    if group.notifications == 0 {
        drop(state);
        log::warn!("ConcRT _AsyncTaskCollection: completion without a finished chore");
        return;
    }
    group.notifications -= 1;
    let old = (*object)
        .refs
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            if n > 0 {
                Some(n - 1)
            } else {
                None
            }
        });
    let dispose = if old == Ok(1) {
        retire_async(&mut state, object as usize)
    } else {
        None
    };
    CHANGED.notify_all();
    drop(state);
    if let Some(token) = dispose {
        cancellation::release(token);
        crate::ucrt::heap::free(object.cast());
    } else if old.is_err() {
        log::warn!("ConcRT _AsyncTaskCollection: unbalanced completion reference");
    }
}

unsafe fn complete_async(mut state: MutexGuard<'static, Tasks>, key: usize) {
    if let Some(group) = state.unstructured.get_mut(&key) {
        if group.async_owner != 0 {
            let owner = group.async_owner;
            group.notifications += 1;
            drop(state);
            async_notify(owner as *mut AsyncTaskCollection);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc;
    use std::time::Duration;

    const GUARD: u64 = 0xcccc_cccc_cccc_cccc;
    const TIMEOUT: Duration = Duration::from_secs(5);
    type Callback = unsafe extern "win64" fn(*mut Chore);

    unsafe fn collection(buf: &mut [u64; 8]) -> *mut Collection {
        let p = buf.as_mut_ptr().cast::<u8>().add(1).cast();
        m120_stc_ctor(p, ptr::null_mut())
    }

    unsafe fn chore(buf: &mut [u64; 11], callback: Callback, payload: usize) -> *mut Chore {
        let address = callback as usize;
        crate::register_native_va(address as u64, address);
        let p = buf.as_mut_ptr().cast::<u8>().add(1);
        p.write_bytes(0, 80);
        p.add(8).cast::<usize>().write_unaligned(address);
        p.add(32).cast::<usize>().write_unaligned(payload);
        p.cast()
    }

    unsafe fn payload(chore: *mut Chore) -> usize {
        chore.cast::<u8>().add(32).cast::<usize>().read_unaligned()
    }

    unsafe extern "win64" fn increment(chore: *mut Chore) {
        let value = &*(payload(chore) as *const AtomicUsize);
        value.fetch_add(1, SeqCst);
    }

    unsafe extern "win64" fn nested(chore: *mut Chore) {
        let parent = current();
        let record = &*(payload(chore) as *const AtomicUsize);
        let mut storage = [GUARD; 8];
        let child = collection(&mut storage);
        let mut child_storage = [GUARD; 11];
        let inner = self::chore(&mut child_storage, cancel_current, payload(chore));
        let child_result = m120_stc_run_and_wait(child, inner);
        m120_stc_dtor(child);
        if child_result == CANCELED
            && parent != 0
            && current() == parent
            && current_canceling() == 0
        {
            record.store(task_context(), SeqCst);
        }
    }

    unsafe extern "win64" fn cancel_current(_chore: *mut Chore) {
        m120_stc_cancel(current() as *mut Collection);
    }

    #[test]
    fn win64_layout_inline_wait_and_nested_context() {
        unsafe {
            let mut storage = [GUARD; 8];
            let s = collection(&mut storage);
            let bytes = s.cast::<u8>();
            assert_eq!(bytes.sub(1).read(), 0xcc);
            assert_eq!(bytes.add(56).read(), 0xcc);
            assert_eq!(bytes.add(8).cast::<u32>().read_unaligned(), 0x1fff_ffff);
            assert_eq!(bytes.add(16).cast::<usize>().read_unaligned(), 0);
            assert_eq!(bytes.add(24).cast::<usize>().read_unaligned(), 0);
            assert_eq!(bytes.add(32).cast::<i32>().read_unaligned(), 0);
            assert_eq!(bytes.add(36).cast::<i32>().read_unaligned(), INITIAL);
            assert_eq!(bytes.add(40).cast::<usize>().read_unaligned(), 0);
            let called = AtomicUsize::new(0);
            let mut buffer = [GUARD; 11];
            let main = chore(&mut buffer, nested, &called as *const _ as usize);
            let owner = task_context();
            assert_eq!(m120_stc_run_and_wait(s, main), COMPLETED);
            assert_eq!(current(), 0);
            assert_eq!(called.load(SeqCst), owner);
            assert_eq!(bytes.add(48).cast::<usize>().read_unaligned(), owner);
            assert_eq!(ptr::addr_of!((*main).owner).read_unaligned(), 0);
            assert_eq!(main.cast::<u8>().sub(1).read(), 0xcc);
            assert_eq!(main.cast::<u8>().add(80).read(), 0xcc);
            m120_stc_dtor(s);
        }
    }

    #[test]
    fn queued_chore_has_one_claim_and_no_stale_worker_on_reuse() {
        unsafe {
            let mut storage = [GUARD; 8];
            let mut buffer = [GUARD; 11];
            let called = AtomicUsize::new(0);
            let c = chore(&mut buffer, increment, &called as *const _ as usize);
            let wrapper = chore_wrapper as *const () as usize;
            crate::register_native_va(wrapper as u64, wrapper);
            let s = collection(&mut storage);
            let stale = queue(
                TaskLayout::WithToken,
                s,
                c,
                wrapper,
                task_scheduler(),
                task_context(),
            )
            .unwrap();
            assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), s as usize);
            m120_chore_check(c);
            assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), 0);
            assert_eq!(m120_stc_run_and_wait(s, ptr::null_mut()), CANCELED);
            m120_stc_dtor(s);

            let s = collection(&mut storage);
            let ticket = queue(
                TaskLayout::WithToken,
                s,
                c,
                wrapper,
                task_scheduler(),
                task_context(),
            )
            .unwrap();
            dispatch(stale);
            assert_eq!(called.load(SeqCst), 0);
            chore_wrapper(c);
            dispatch(ticket);
            assert_eq!(m120_stc_run_and_wait(s, ptr::null_mut()), COMPLETED);
            assert_eq!(called.load(SeqCst), 1);
            assert_eq!(ptr::addr_of!((*s).finished).read_unaligned(), 0);
            m120_stc_dtor(s);

            let s = collection(&mut storage);
            let later = queue(
                TaskLayout::WithToken,
                s,
                c,
                wrapper,
                task_scheduler(),
                task_context(),
            )
            .unwrap();
            m120_stc_abort(s);
            dispatch(later);
            assert_eq!(m120_stc_is_canceling(s), 1);
            assert_eq!(ptr::addr_of!((*s).count).read_unaligned(), 0);
            assert_eq!(called.load(SeqCst), 1);
            m120_stc_dtor(s);
        }
    }

    struct Gate {
        ready: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<()>>,
        observations: AtomicUsize,
    }

    unsafe extern "win64" fn running(c: *mut Chore) {
        let gate = &*(payload(c) as *const Gate);
        let mut a = 0usize;
        let mut b = 0usize;
        m120_cancel_beacon_ctor(&mut a);
        m120_cancel_beacon_ctor(&mut b);
        if a == 0 || b == 0 {
            m120_cancel_beacon_dtor(&mut a);
            m120_cancel_beacon_dtor(&mut b);
            return;
        }
        let before = a != b
            && (a as *const i32).read_unaligned() == 0
            && current_canceling() == 0
            && m120_cancel_beacon_confirm(&mut a) == 0
            && (a as *const i32).read_unaligned() == -1;
        (a as *mut i32).write_unaligned(0);
        if gate.ready.send(()).is_ok()
            && gate.resume.lock().unwrap().recv_timeout(TIMEOUT).is_ok()
            && before
            && current_canceling() == 1
            && m120_cancel_beacon_confirm(&mut a) == 1
            && (a as *const i32).read_unaligned() == 1
            && (b as *const i32).read_unaligned() == 1
        {
            m120_cancel_beacon_dtor(&mut a);
            m120_cancel_beacon_ctor(&mut a);
            if (a as *const i32).read_unaligned() == 1 {
                gate.observations.store(1, SeqCst);
            }
        }
        m120_cancel_beacon_dtor(&mut a);
        m120_cancel_beacon_dtor(&mut b);
    }

    #[test]
    fn worker_sees_cancellation_and_signals_only_its_beacons() {
        unsafe {
            let mut storage = [GUARD; 8];
            let mut buffer = [GUARD; 11];
            let s = collection(&mut storage);
            let (ready, started) = mpsc::channel();
            let (resume, release) = mpsc::channel();
            let gate = Gate {
                ready,
                resume: Mutex::new(release),
                observations: AtomicUsize::new(0),
            };
            let c = chore(&mut buffer, running, &gate as *const _ as usize);
            let mut odd = [GUARD; 2];
            let outer = odd.as_mut_ptr().cast::<u8>().add(1).cast::<usize>();
            m120_cancel_beacon_ctor(outer);
            let owner_context = task_context();
            m120_stc_schedule(s, c);
            // Wait for a real asynchronous callback before asking the
            // caller to help. Always release and join before assertions.
            let worker_started = started.recv_timeout(TIMEOUT).is_ok();
            let fields = {
                let _guard = tasks();
                (
                    ptr::addr_of!((*s).context).read_unaligned(),
                    ptr::addr_of!((*s).count).read_unaligned(),
                    ptr::addr_of!((*c).owner).read_unaligned(),
                    ptr::addr_of!((*c).wrapper).read_unaligned(),
                )
            };
            m120_stc_cancel(s);
            m120_stc_cancel(s);
            let _ = resume.send(());
            let result = m120_stc_run_and_wait(s, ptr::null_mut());
            let outside = (outer.read_unaligned() as *const i32).read_unaligned();
            m120_cancel_beacon_dtor(outer);
            m120_stc_dtor(s);

            assert!(worker_started);
            assert_eq!(
                fields,
                (
                    owner_context,
                    1,
                    s as usize,
                    chore_wrapper as *const () as usize
                )
            );
            assert_eq!(result, CANCELED);
            assert_eq!(outside, 0);
            assert_eq!(current_canceling(), 0);
            assert_eq!(gate.observations.load(SeqCst), 1);
            assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), 0);
        }
    }

    #[test]
    fn run_and_wait_joins_every_callback_and_allows_chore_reuse() {
        unsafe {
            let mut storage = [GUARD; 8];
            let mut buffers = [[GUARD; 11]; 12];
            let visits: [AtomicUsize; 12] = std::array::from_fn(|_| AtomicUsize::new(0));
            for round in 1..=3 {
                let s = collection(&mut storage);
                for (buf, seen) in buffers.iter_mut().zip(&visits) {
                    let c = chore(buf, increment, seen as *const _ as usize);
                    m120_stc_schedule_loc(s, c, ptr::null_mut());
                }
                assert_eq!(m120_stc_run_and_wait(s, ptr::null_mut()), COMPLETED);
                assert!(visits.iter().all(|v| v.load(SeqCst) == round));
                assert_eq!(ptr::addr_of!((*s).count).read_unaligned(), 0);
                assert_eq!(ptr::addr_of!((*s).finished).read_unaligned(), 0);
                m120_stc_dtor(s);
            }
        }
    }

    #[test]
    fn explicit_none_allows_work_but_external_tokens_do_not_escape_or_run() {
        unsafe {
            let mut storage = [GUARD; 8];
            let mut buffer = [GUARD; 11];
            let mut guest_token = [GUARD; 8];
            let live = guest_token
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<c_void>();
            let s = storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<Collection>();
            let calls = AtomicUsize::new(0);
            let c = chore(&mut buffer, increment, &calls as *const _ as usize);
            assert_eq!(m120_stc_ctor(s, live), s);
            assert_eq!(ptr::addr_of!((*s).token).read_unaligned(), 0);
            assert_eq!(m120_stc_is_canceling(s), 1);
            m120_stc_schedule(s, c);
            assert_eq!(m120_stc_run_and_wait(s, c), CANCELED);
            assert_eq!(calls.load(SeqCst), 0);
            assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), 0);
            assert_eq!(guest_token, [GUARD; 8]);
            m120_stc_dtor(s);

            assert_eq!(m120_stc_ctor(s, 2usize as *mut c_void), s);
            assert_eq!(ptr::addr_of!((*s).token).read_unaligned(), 2);
            assert_eq!(m120_stc_run_and_wait(s, c), COMPLETED);
            assert_eq!(calls.load(SeqCst), 1);
            m120_stc_dtor(s);
        }
    }

    #[test]
    fn foreign_chore_owner_cannot_cancel_a_registered_group() {
        unsafe {
            let mut storage = [GUARD; 8];
            let mut original = [GUARD; 11];
            let mut foreign = [GUARD; 11];
            let calls = AtomicUsize::new(0);
            let c = chore(&mut original, increment, &calls as *const _ as usize);
            let s = collection(&mut storage);
            let wrapper = chore_wrapper as *const () as usize;
            crate::register_native_va(wrapper as u64, wrapper);
            queue(
                TaskLayout::WithToken,
                s,
                c,
                wrapper,
                task_scheduler(),
                task_context(),
            )
            .unwrap();
            let other = chore(&mut foreign, increment, &calls as *const _ as usize);
            for owner in [usize::MAX, s as usize, 0] {
                ptr::addr_of_mut!((*other).owner).write_unaligned(owner);
                let snapshot = foreign;
                m120_chore_check(other);
                assert_eq!(foreign, snapshot);
                assert_eq!(m120_stc_is_canceling(s), 0);
                assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), s as usize);
            }
            assert_eq!(m120_stc_run_and_wait(s, ptr::null_mut()), COMPLETED);
            assert_eq!(calls.load(SeqCst), 1);
            m120_stc_dtor(s);
        }
    }

    struct Closing {
        started: mpsc::Sender<()>,
        cancelled: AtomicUsize,
    }

    unsafe extern "win64" fn release_when_cancelled(chore: *mut Chore) {
        let probe = &*(payload(chore) as *const Closing);
        let owner = current() as *const Collection;
        let _ = probe.started.send(());
        let (state, _) = CHANGED
            .wait_timeout_while(tasks(), TIMEOUT, |state| !cancelled(state, owner))
            .unwrap();
        if cancelled(&state, owner) {
            probe.cancelled.store(1, SeqCst);
        }
    }

    #[test]
    fn live_handle_check_retains_ownership_until_the_worker_finishes() {
        unsafe {
            let mut storage = [GUARD; 8];
            let mut buffer = [GUARD; 11];
            let s = collection(&mut storage);
            let (started, ready) = mpsc::channel();
            let probe = Closing {
                started,
                cancelled: AtomicUsize::new(0),
            };
            let c = chore(
                &mut buffer,
                release_when_cancelled,
                &probe as *const _ as usize,
            );
            m120_stc_schedule(s, c);
            let running = ready.recv_timeout(TIMEOUT).is_ok();
            let retained = {
                let state = tasks();
                // The guest cannot dissociate live work by editing one
                // field or bypass the duplicate scheduling check this way.
                ptr::addr_of_mut!((*c).owner).write_unaligned(0);
                owned(&state, c)
            };
            m120_chore_check(c);
            let before_wait = probe.cancelled.load(SeqCst);
            let remaining = tasks().by_chore.contains_key(&(c as usize));
            if !remaining {
                buffer.fill(GUARD);
            }
            let result = m120_stc_run_and_wait(s, ptr::null_mut());
            m120_stc_dtor(s);
            assert!(running && retained);
            assert_eq!(before_wait, 1);
            assert!(!remaining);
            assert_eq!(result, CANCELED);
            assert_eq!(buffer, [GUARD; 11]);
        }
    }

    struct Descendants {
        gate: Gate,
        inline: bool,
    }

    unsafe extern "win64" fn join_descendant(parent: *mut Chore) {
        let test = &*(payload(parent) as *const Descendants);
        let mut storage = [GUARD; 8];
        let mut child_job = [GUARD; 11];
        let mut pending_job = [GUARD; 11];
        let child = collection(&mut storage);
        let inner = chore(&mut child_job, running, &test.gate as *const _ as usize);
        let calls = AtomicUsize::new(0);
        let pending = chore(&mut pending_job, increment, &calls as *const _ as usize);
        let result = if test.inline {
            // Keep one sibling queued while the inline child blocks.
            let wrapper = chore_wrapper as *const () as usize;
            crate::register_native_va(wrapper as u64, wrapper);
            let ticket = queue(
                TaskLayout::WithToken,
                child,
                pending,
                wrapper,
                task_scheduler(),
                task_context(),
            );
            let result = m120_stc_run_and_wait(child, inner);
            if let Some(id) = ticket {
                dispatch(id);
            }
            result
        } else {
            // A worker may claim the ticket just before the caller starts
            // helping. Either path retains the child until its last use.
            m120_stc_schedule(child, inner);
            m120_stc_run_and_wait(child, ptr::null_mut())
        };
        if result == CANCELED
            && calls.load(SeqCst) == 0
            && ptr::addr_of!((*pending).owner).read_unaligned() == 0
            && !tasks().groups.contains_key(&(child as usize))
        {
            test.gate.observations.fetch_or(2, SeqCst);
        }
        m120_stc_dtor(child);

        // A fresh default-token group under the already cancelled parent
        // must not start work. Explicit "none" severs that inheritance.
        let fresh = collection(&mut storage);
        if m120_stc_run_and_wait(fresh, pending) == CANCELED && calls.load(SeqCst) == 0 {
            test.gate.observations.fetch_or(4, SeqCst);
        }
        m120_stc_dtor(fresh);
        m120_stc_ctor(fresh, 2usize as *mut c_void);
        if m120_stc_run_and_wait(fresh, pending) == COMPLETED && calls.load(SeqCst) == 1 {
            test.gate.observations.fetch_or(8, SeqCst);
        }
        m120_stc_dtor(fresh);
    }

    #[test]
    fn cancellation_crosses_active_default_groups_and_stops_at_none() {
        unsafe {
            for inline in [false, true] {
                let mut storage = [GUARD; 8];
                let mut buffer = [GUARD; 11];
                let s = collection(&mut storage);
                let key = s as usize;
                let (ready, started) = mpsc::channel();
                let (resume, release) = mpsc::channel();
                let test = Descendants {
                    gate: Gate {
                        ready,
                        resume: Mutex::new(release),
                        observations: AtomicUsize::new(0),
                    },
                    inline,
                };
                let c = chore(&mut buffer, join_descendant, &test as *const _ as usize);
                let (result, ready) = std::thread::scope(|scope| {
                    let canceller = scope.spawn(move || {
                        let began = started.recv_timeout(TIMEOUT).is_ok();
                        if began {
                            m120_stc_cancel(key as *mut Collection);
                        }
                        let _ = resume.send(());
                        began
                    });
                    (m120_stc_run_and_wait(s, c), canceller.join().unwrap())
                });
                m120_stc_dtor(s);
                assert!(ready);
                assert_eq!(result, CANCELED);
                assert_eq!(test.gate.observations.load(SeqCst), 15);
                let state = tasks();
                assert!(!state.groups.contains_key(&key));
                assert!(state
                    .groups
                    .values()
                    .all(|group| !group.parents.contains(&key)));
            }
        }
    }

    #[test]
    fn vc10_structured_jobs_retain_their_48_byte_layout_until_last_completion() {
        unsafe {
            // VC10 _StructuredTaskCollection has no exported constructor
            // or destructor. Exercise the exact x64 inline layout.
            let mut bytes = [0x62u8; 50];
            let raw = bytes.as_mut_ptr().add(1);
            let s = raw.cast::<Collection>();
            let mut storage = [GUARD; 11];
            let observations = AtomicUsize::new(0);
            let c = chore(&mut storage, increment, &observations as *const _ as usize);
            let initialize = || {
                raw.write_bytes(0, 48);
                raw.add(8).cast::<u32>().write_unaligned(0x1fff_ffff);
                raw.add(28).cast::<i32>().write_unaligned(INITIAL);
            };
            initialize();
            assert_eq!(m100_stc_is_canceling(s), 0);
            assert_ne!(raw.add(16).cast::<usize>().read_unaligned(), 0);
            let ticket = queue(
                TaskLayout::Vc10,
                s,
                c,
                chore_wrapper as *const () as usize,
                task_scheduler(),
                task_context(),
            )
            .unwrap();
            assert_eq!(raw.add(24).cast::<i32>().read_unaligned(), 1);
            assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), s as usize);
            dispatch(ticket);
            assert_eq!(raw.add(28).cast::<i32>().read_unaligned(), 1);
            assert_eq!(observations.load(SeqCst), 1);
            assert_eq!(m100_stc_run_and_wait(s, ptr::null_mut()), COMPLETED);
            assert_eq!(raw.add(24).cast::<u64>().read_unaligned(), 0);
            assert_eq!(raw.add(32).cast::<usize>().read_unaligned(), 0);
            assert_ne!(raw.add(40).cast::<usize>().read_unaligned(), 0);
            assert_eq!((bytes[0], bytes[49]), (0x62, 0x62));
            initialize();
            let cancel = chore(&mut storage, cancel_current, 0);
            assert_eq!(m100_stc_run_and_wait(s, cancel), CANCELED);
            assert_eq!(raw.add(32).cast::<usize>().read_unaligned(), CANCELLED_BIT);
            assert_eq!(m100_stc_is_canceling(s), 1);
            assert!(!tasks().groups.contains_key(&(s as usize)));
            initialize();
            m100_stc_abort(s);
            assert_eq!(m100_stc_is_canceling(s), 1);
            assert_eq!(raw.add(24).cast::<u64>().read_unaligned(), 0);
            assert_eq!((bytes[0], bytes[49]), (0x62, 0x62));
        }
    }

    #[test]
    fn structured_task_registrations_match_each_win64_layout() {
        // VC100 constructs its collection inline and has no placement
        // overload or beacons. VC110 still destroys the collection inline.
        for (version, dll) in [
            (100, "msvcr100.dll"),
            (110, "msvcr110.dll"),
            (120, "msvcr120.dll"),
            (140, "concrt140.dll"),
        ] {
            for (since, symbol, expected) in [
                (110, "??0_Cancellation_beacon@details@Concurrency@@QEAA@XZ", m120_cancel_beacon_ctor as *const ()),
                (110, "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", m120_stc_ctor as *const ()),
                (110, "??1_Cancellation_beacon@details@Concurrency@@QEAA@XZ", m120_cancel_beacon_dtor as *const ()),
                (120, "??1_StructuredTaskCollection@details@Concurrency@@QEAA@XZ", m120_stc_dtor as *const ()),
                (100, "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ", if version == 100 { m100_stc_abort as *const () } else { m120_stc_abort as *const () }),
                (100, "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ", if version == 100 { m100_stc_cancel as *const () } else { m120_stc_cancel as *const () }),
                (100, "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ", m120_chore_check as *const ()),
                (110, "?_Confirm_cancel@_Cancellation_beacon@details@Concurrency@@QEAA_NXZ", m120_cancel_beacon_confirm as *const ()),
                (100, "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ", if version == 100 { m100_stc_is_canceling as *const () } else { m120_stc_is_canceling as *const () }),
                (100, "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", if version == 100 { m100_stc_run_and_wait as *const () } else { m120_stc_run_and_wait as *const () }),
                (100, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", if version == 100 { m100_stc_schedule as *const () } else { m120_stc_schedule as *const () }),
                (110, "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", m120_stc_schedule_loc as *const ()),
            ] {
                assert_eq!(crate::lookup(dll, symbol), (version >= since).then_some(expected), "{dll}!{symbol}");
            }
            if version == 100 {
                continue;
            }
            unsafe {
                let ctor: unsafe extern "win64" fn(*mut Collection, *mut c_void) -> *mut Collection =
                    std::mem::transmute(crate::lookup(dll, "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z").unwrap());
                let abort: unsafe extern "win64" fn(*mut Collection) = std::mem::transmute(
                    crate::lookup(
                        dll,
                        "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ",
                    )
                    .unwrap(),
                );
                let mut data = [GUARD; 8];
                let p = data.as_mut_ptr().cast::<u8>().add(1).cast::<Collection>();
                assert_eq!(ctor(p, ptr::null_mut()), p);
                abort(p);
                assert_eq!(m120_stc_is_canceling(p), 1);
                m120_stc_dtor(p);
            }
        }
    }

    unsafe fn task_handle(buf: &mut [u64; 11], proc: Callback, data: usize) -> *mut Chore {
        let c = chore(buf, proc, 0);
        c.cast::<u8>().add(40).cast::<usize>().write_unaligned(data);
        c
    }

    unsafe fn task_data(c: *mut Chore) -> usize {
        c.cast::<u8>().add(40).cast::<usize>().read_unaligned()
    }

    unsafe extern "win64" fn task_add(c: *mut Chore) {
        let calls = &*(task_data(c) as *const AtomicUsize);
        calls.fetch_add(1, SeqCst);
    }

    #[test]
    fn unstructured_task_group_has_distinct_abi_and_reuses_cancelled_cycles() {
        unsafe {
            let mut storage = [GUARD; 30];
            let raw = storage.as_mut_ptr().cast::<u8>().add(1);
            let s = raw.cast::<TaskCollection>();
            let calls = AtomicUsize::new(0);
            let mut buffer = [GUARD; 11];
            let c = task_handle(&mut buffer, task_add, &calls as *const _ as usize);
            for token in [0usize, 2, usize::MAX] {
                let ctor = if token == 0 {
                    tc_ctor(s)
                } else {
                    tc_ctor_token(s, token as *mut c_void)
                };
                assert_eq!(ctor, s);
                assert_eq!(tc_ctor(s), ptr::null_mut());
                assert_eq!(raw.sub(1).read(), 0xcc);
                assert_eq!(raw.add(232).read(), 0xcc);
                assert_eq!(raw.add(8).cast::<u32>().read_unaligned(), 0x0fff_ffff);
                assert_eq!(
                    raw.add(16).cast::<usize>().read_unaligned(),
                    if token == 2 { 2 } else { 0 }
                );
                assert_eq!(raw.add(24).cast::<usize>().read_unaligned(), task_context());
                assert_eq!(raw.add(36).cast::<i32>().read_unaligned(), INITIAL);
                assert_eq!(raw.add(168).cast::<usize>().read_unaligned(), s as usize);
                tc_cancel(s);
                assert_eq!(tc_is_canceling(s), 1);
                let before = calls.load(SeqCst);
                assert_eq!(tc_run_and_wait(s, c), CANCELED);
                assert_eq!(calls.load(SeqCst), before);
                let poisoned = token == usize::MAX;
                assert_eq!(tc_is_canceling(s), u8::from(poisoned));
                tc_schedule_loc(s, c, ptr::null_mut());
                assert_eq!(
                    tc_run_and_wait(s, ptr::null_mut()),
                    if poisoned { CANCELED } else { COMPLETED }
                );
                assert_eq!(
                    tc_run_and_wait(s, c),
                    if poisoned { CANCELED } else { COMPLETED }
                );
                assert_eq!(calls.load(SeqCst), before + if poisoned { 0 } else { 2 });
                assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), 0);
                assert_ne!(ptr::addr_of!((*c).wrapper).read_unaligned(), 0);
                assert_eq!(raw.add(32).cast::<i32>().read_unaligned(), 0);
                assert_eq!(raw.add(48).cast::<usize>().read_unaligned(), 0);
                tc_dtor(s);
                assert_eq!(tc_run_and_wait(s, c), 0);
                assert!(!tasks().unstructured.contains_key(&(s as usize)));
                assert_eq!(raw.add(232).read(), 0xcc);
            }
        }
    }

    unsafe extern "win64" fn task_delete(c: *mut Chore, flags: u32) -> *mut Chore {
        let calls = &*(task_data(c) as *const AtomicUsize);
        if flags == 1 && ptr::addr_of!((*c).owner).read_unaligned() == 0 && current() != 0 {
            m120_chore_check(c);
            calls.fetch_add(10, SeqCst);
        }
        // No completion path may write through task storage after this.
        c.cast::<u8>().write_bytes(0xdd, 80);
        c
    }

    #[test]
    fn unstructured_owned_task_handles_release_once_after_execution_or_cancellation() {
        unsafe {
            let mut storage = [GUARD; 30];
            let s = tc_ctor(storage.as_mut_ptr().cast::<u8>().add(1).cast());
            let ptr = task_delete as *const () as usize;
            crate::register_native_va(ptr as u64, ptr);
            let mut vtable = [0u8; 9];
            let vt = vtable.as_mut_ptr().add(1).cast::<usize>();
            vt.write_unaligned(ptr);
            for (inline, cancel) in [(false, false), (false, true), (true, true), (true, false)] {
                let mut buffer = [GUARD; 11];
                let calls = AtomicUsize::new(0);
                let c = task_handle(&mut buffer, task_add, &calls as *const _ as usize);
                ptr::addr_of_mut!((*c).vtable).write_unaligned(vt as usize);
                c.cast::<u8>().add(32).write(1);
                if cancel {
                    tc_cancel(s);
                }
                let result = if inline {
                    tc_run_and_wait(s, c)
                } else {
                    tc_schedule(s, c);
                    tc_run_and_wait(s, ptr::null_mut())
                };
                assert_eq!(result, if cancel { CANCELED } else { COMPLETED });
                assert_eq!(calls.load(SeqCst), if cancel { 10 } else { 11 });
                assert_eq!(c.cast::<u8>().sub(1).read(), 0xcc);
                assert_eq!(c.cast::<u8>().add(80).read(), 0xcc);
                assert!((0..80).all(|i| c.cast::<u8>().add(i).read() == 0xdd));
                assert!(!tasks().retained.contains_key(&(c as usize)));
            }
            for invalid in [1u8, 2] {
                let mut buffer = [GUARD; 11];
                let calls = AtomicUsize::new(0);
                let c = task_handle(&mut buffer, task_add, &calls as *const _ as usize);
                c.cast::<u8>().add(32).write(invalid);
                assert_eq!(tc_run_and_wait(s, c), CANCELED);
                assert_eq!(calls.load(SeqCst), 0);
                assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), 0);
            }
            tc_dtor(s);
        }
    }

    unsafe extern "win64" fn task_gate(c: *mut Chore) {
        let gate = &*(task_data(c) as *const Gate);
        let _ = gate.ready.send(());
        if gate.resume.lock().unwrap().recv_timeout(TIMEOUT).is_ok() && current_canceling() != 0 {
            gate.observations.store(1, SeqCst);
        }
    }

    #[test]
    fn unstructured_concurrent_waiters_share_one_cancelled_result_before_reuse() {
        unsafe {
            let mut storage = [GUARD; 30];
            let s = tc_ctor(storage.as_mut_ptr().cast::<u8>().add(1).cast());
            let key = s as usize;
            let mut buffer = [GUARD; 11];
            let (ready, started) = mpsc::channel();
            let (resume, release) = mpsc::channel();
            let gate = Gate {
                ready,
                resume: Mutex::new(release),
                observations: AtomicUsize::new(0),
            };
            let c = task_handle(&mut buffer, task_gate, &gate as *const _ as usize);
            let addr = c as usize;
            let result = std::thread::scope(|scope| {
                let first = scope
                    .spawn(move || tc_run_and_wait(key as *mut TaskCollection, addr as *mut Chore));
                let started = started.recv_timeout(TIMEOUT).is_ok();
                let other = tc_submit(s, ptr::null_mut(), ptr::null_mut(), None).unwrap();
                let later = Arc::clone(&other);
                let second = scope.spawn(move || tc_wait(key as *mut TaskCollection, other));
                tc_cancel(s);
                let _ = resume.send(());
                let joined = (first.join().unwrap(), second.join().unwrap());
                // A late joiner belongs to the same cancelled cycle even
                // after another wait succeeds or the group is destroyed.
                let reused = tc_run_and_wait(s, ptr::null_mut());
                tc_dtor(s);
                (started, joined, reused, tc_wait(s, later))
            });
            assert_eq!(result, (true, (CANCELED, CANCELED), COMPLETED, CANCELED));
            assert_eq!(gate.observations.load(SeqCst), 1);
            assert_eq!(ptr::addr_of!((*c).owner).read_unaligned(), 0);
            assert!(!tasks().retained.contains_key(&addr));
            assert!(!tasks().groups.contains_key(&key));
        }
    }

    #[test]
    fn unstructured_task_registrations_match_each_win64_layout() {
        for (symbol, expected) in [
            ("??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", tc_ctor_token as *const ()),
            ("??0_TaskCollection@details@Concurrency@@QEAA@XZ", tc_ctor as *const ()),
            ("??1_TaskCollection@details@Concurrency@@QEAA@XZ", tc_dtor as *const ()),
            ("?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ", tc_cancel as *const ()),
            ("?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ", tc_is_canceling as *const ()),
            ("?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", tc_run_and_wait as *const ()),
            ("?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", tc_schedule as *const ()),
            ("?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", tc_schedule_loc as *const ()),
        ] {
            for dll in ["msvcr110.dll", "msvcr120.dll", "concrt140.dll"] {
                assert_eq!(crate::lookup(dll, symbol), Some(expected), "{dll}!{symbol}");
            }
            let older = if symbol.contains("_CancellationTokenState") || symbol.contains("PEAVlocation") {
                None
            } else if symbol.starts_with("??0") {
                Some(tc_ctor_vc10 as *const ())
            } else {
                Some(expected)
            };
            assert_eq!(crate::lookup("msvcr100.dll", symbol), older, "{symbol}");
            assert_eq!(crate::lookup("msvcr90.dll", symbol), None, "{symbol}");
        }
    }

    #[test]
    fn vc10_task_group_uses_short_layout_for_wait_and_cancellation() {
        unsafe {
            let mut storage = [0xccu8; 194];
            let raw = storage.as_mut_ptr().add(1);
            let group = tc_ctor_vc10(raw.cast());
            assert_eq!(group.cast::<u8>(), raw);
            assert_ne!(raw.add(16).cast::<usize>().read_unaligned(), 0);
            assert_eq!(raw.add(28).cast::<i32>().read_unaligned(), INITIAL);
            assert_eq!(
                raw.add(0x90).cast::<usize>().read_unaligned(),
                group as usize
            );
            assert!(tc_ctor(group).is_null());
            let mut buffer = [GUARD; 11];
            let calls = AtomicUsize::new(0);
            let c = task_handle(&mut buffer, task_add, &calls as *const _ as usize);
            tc_cancel(group);
            assert_eq!(tc_is_canceling(group), 1);
            assert_ne!(
                raw.add(32).cast::<usize>().read_unaligned() & CANCELLED_BIT,
                0
            );
            assert_eq!(tc_run_and_wait(group, c), CANCELED);
            assert_eq!(calls.load(SeqCst), 0);
            assert_eq!(tc_is_canceling(group), 0);
            tc_schedule(group, c);
            assert_eq!(tc_run_and_wait(group, ptr::null_mut()), COMPLETED);
            assert_eq!(calls.load(SeqCst), 1);
            assert_eq!(raw.add(24).cast::<i32>().read_unaligned(), 0);
            assert_eq!(raw.add(28).cast::<i32>().read_unaligned(), INITIAL);
            tc_dtor(group);
            assert_eq!((storage[0], storage[193]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn async_task_group_owns_refcounted_storage_and_rejects_foreign_release() {
        unsafe {
            for (symbol,handler) in [
                ("?_NewCollection@_AsyncTaskCollection@details@Concurrency@@SAPEAV123@PEAV_CancellationTokenState@23@@Z",async_new as *const ()),
                ("?_Destroy@_AsyncTaskCollection@details@Concurrency@@EEAAXXZ",async_destroy as *const ()),
            ] {
                for dll in ["msvcr110.dll", "msvcr120.dll", "concrt140.dll"] {
                    assert_eq!(crate::lookup(dll, symbol), Some(handler), "{dll}!{symbol}");
                }
                assert_eq!(crate::lookup("msvcr100.dll", symbol), None);
            }
            let object = async_new(ptr::null_mut());
            assert!(!object.is_null() && object.is_aligned());
            assert_eq!(crate::heap::size(object.cast()), Some(248));
            let raw = object.cast::<u8>();
            let member = raw.add(16).cast::<TaskCollection>();
            let vtable = raw.cast::<*const AsyncVtable>().read_unaligned();
            assert!(ptr::eq(vtable, &ASYNC_VTABLE));
            assert_eq!(raw.add(8).cast::<i32>().read_unaligned(), 1);
            assert_eq!(
                ptr::addr_of!((*member).data).read_unaligned(),
                object as usize
            );
            assert_eq!(
                ptr::addr_of!((*member).completion).read_unaligned(),
                async_notify as *const () as usize
            );
            assert_eq!(
                ptr::addr_of!((*member).original).read_unaligned(),
                member as usize
            );

            async_destroy(raw.add(1).cast());
            async_destroy(usize::MAX as *mut AsyncTaskCollection);
            async_destroy(object);
            async_notify(object);
            tc_dtor(member);
            assert_eq!((*object).refs.load(SeqCst), 1);
            let calls = AtomicUsize::new(0);
            let mut storage = [GUARD; 11];
            let c = task_handle(&mut storage, task_add, &calls as *const _ as usize);
            // A direct call on the embedded task group without the
            // _ScheduleWithAutoInline reference must not take ours.
            assert_eq!(tc_run_and_wait(member, c), CANCELED);
            assert_eq!(calls.load(SeqCst), 0);
            assert_eq!((*object).refs.fetch_sub(1, SeqCst), 1);
            ((*vtable).destroy)(object);
            assert!(!tasks().unstructured.contains_key(&(member as usize)));
        }
    }

    #[test]
    fn async_tasks_release_one_reference_after_each_deleting_destructor() {
        unsafe {
            let object = async_new(ptr::null_mut());
            let member = ptr::addr_of_mut!((*object).group);
            let dtor = task_delete as *const () as usize;
            crate::register_native_va(dtor as u64, dtor);
            let vtable = [dtor];
            for (inline, cancel) in [(true, false), (true, true), (false, false), (false, true)] {
                let calls = AtomicUsize::new(0);
                let mut buf = [GUARD; 11];
                let c = task_handle(&mut buf, task_add, &calls as *const _ as usize);
                ptr::addr_of_mut!((*c).vtable).write_unaligned(vtable.as_ptr() as usize);
                c.cast::<u8>().add(32).write(1);
                if cancel {
                    tc_cancel(member);
                }
                assert_eq!((*object).refs.fetch_add(1, SeqCst), 1);
                let output = if inline {
                    tc_run_and_wait(member, c)
                } else {
                    tc_schedule(member, c);
                    tc_run_and_wait(member, ptr::null_mut())
                };
                assert_eq!(output, if cancel { CANCELED } else { COMPLETED });
                assert_eq!(calls.load(SeqCst), if cancel { 10 } else { 11 });
                assert_eq!((*object).refs.load(SeqCst), 1);
            }
            assert_eq!((*object).refs.fetch_sub(1, SeqCst), 1);
            async_destroy(object);
            assert!(!tasks().unstructured.contains_key(&(member as usize)));
        }
    }

    #[test]
    fn async_worker_can_release_the_last_live_reference_after_cancellation() {
        unsafe {
            let object = async_new(2usize as *mut c_void);
            let member = ptr::addr_of_mut!((*object).group);
            let mut buffer = [GUARD; 11];
            let (ready, started) = mpsc::channel();
            let (resume, release) = mpsc::channel();
            let gate = Gate {
                ready,
                resume: Mutex::new(release),
                observations: AtomicUsize::new(0),
            };
            let c = task_handle(&mut buffer, task_gate, &gate as *const _ as usize);
            (*object).refs.fetch_add(1, SeqCst);
            tc_schedule(member, c);
            let began = started.recv_timeout(TIMEOUT).is_ok();
            tc_cancel(member);
            // Drop the caller's reference before allowing this worker to
            // finish. Do not dereference the allocation after this point.
            let before = (*object).refs.fetch_sub(1, SeqCst);
            if before == 1 {
                async_destroy(object);
            }
            let _ = resume.send(());
            let (state, timeout) = CHANGED
                .wait_timeout_while(tasks(), TIMEOUT, |state| {
                    state.unstructured.contains_key(&(member as usize))
                })
                .unwrap();
            let retained = state.by_chore.contains_key(&(c as usize))
                || state.retained.contains_key(&(c as usize));
            drop(state);
            assert!(began && !timeout.timed_out() && !retained);
            assert_eq!(before, 2);
            assert_eq!(gate.observations.load(SeqCst), 1);
        }
    }

    struct AsyncChild {
        owner: *mut AsyncTaskCollection,
        chore: *mut Chore,
        ticket: *mut usize,
        reserve: bool,
    }

    unsafe extern "win64" fn async_schedule_child(c: *mut Chore) {
        let child = &*(task_data(c) as *const AsyncChild);
        if child.reserve {
            (*child.owner).refs.fetch_add(1, SeqCst);
        }
        let group = ptr::addr_of_mut!((*child.owner).group);
        tc_submit(group, child.chore, child.ticket.cast(), Some(hold_task));
    }

    #[test]
    fn async_worker_with_last_reference_can_schedule_a_child_with_one_new_reference() {
        unsafe {
            for reserve in [true, false] {
                let owner = async_new(ptr::null_mut());
                let group = ptr::addr_of_mut!((*owner).group);
                let key = group as usize;
                let calls = AtomicUsize::new(0);
                let mut child_storage = [GUARD; 11];
                let mut parent_storage = [GUARD; 11];
                let mut ticket = 0usize;
                let child = AsyncChild {
                    owner,
                    chore: task_handle(&mut child_storage, task_add, &calls as *const _ as usize),
                    ticket: &mut ticket,
                    reserve,
                };
                let parent = task_handle(
                    &mut parent_storage,
                    async_schedule_child,
                    &child as *const _ as usize,
                );
                let mut first = 0usize;
                assert_eq!((*owner).refs.fetch_add(1, SeqCst), 1);
                tc_submit(
                    group,
                    parent,
                    ptr::addr_of_mut!(first).cast(),
                    Some(hold_task),
                );
                // The outstanding task is the only owner when its callback runs.
                assert_eq!((*owner).refs.fetch_sub(1, SeqCst), 2);
                dispatch(first);
                assert_eq!(ticket != 0, reserve);
                if reserve {
                    assert!(tasks().unstructured.contains_key(&key));
                    assert_eq!((*owner).refs.load(SeqCst), 1);
                    dispatch(ticket);
                }
                assert_eq!(calls.load(SeqCst), usize::from(reserve));
                assert!(!tasks().unstructured.contains_key(&key));
            }
        }
    }

    #[test]
    fn async_invalid_deleting_destructor_cancels_without_stealing_the_caller_reference() {
        unsafe {
            let object = async_new(ptr::null_mut());
            let member = ptr::addr_of_mut!((*object).group);
            let calls = AtomicUsize::new(0);
            let mut storage = [GUARD; 11];
            let c = task_handle(&mut storage, task_add, &calls as *const _ as usize);
            c.cast::<u8>().add(32).write(1);
            let vtable = [usize::MAX];
            ptr::addr_of_mut!((*c).vtable).write_unaligned(vtable.as_ptr() as usize);
            (*object).refs.fetch_add(1, SeqCst);
            assert_eq!(tc_run_and_wait(member, c), CANCELED);
            assert_eq!(calls.load(SeqCst), 0);
            assert_eq!((*object).refs.fetch_sub(1, SeqCst), 1);
            let vtable = ptr::addr_of!((*object).vtable).read_unaligned();
            assert_eq!(((*vtable).dtor)(object, 1), object);
            assert!(!tasks().unstructured.contains_key(&(member as usize)));
        }
    }

    unsafe extern "win64" fn cancel_then_wait(c: *mut Chore) {
        let flags = &*(payload(c) as *const AtomicUsize);
        m120_stc_cancel(current() as *mut Collection);
        let mut raw = [GUARD; 30];
        let child = tc_ctor(raw.as_mut_ptr().cast::<u8>().add(1).cast());
        if tc_run_and_wait(child, ptr::null_mut()) == CANCELED && tc_is_canceling(child) == 0 {
            flags.fetch_or(1, SeqCst);
        }
        tc_dtor(child);
        tc_ctor_token(child, 2usize as *mut c_void);
        if tc_run_and_wait(child, ptr::null_mut()) == COMPLETED {
            flags.fetch_or(2, SeqCst);
        }
        tc_dtor(child);
    }

    #[test]
    fn unstructured_wait_without_inline_work_observes_an_already_cancelled_parent() {
        unsafe {
            let mut raw = [GUARD; 8];
            let group = collection(&mut raw);
            let flags = AtomicUsize::new(0);
            let mut storage = [GUARD; 11];
            let c = chore(&mut storage, cancel_then_wait, &flags as *const _ as usize);
            let status = m120_stc_run_and_wait(group, c);
            m120_stc_dtor(group);
            assert_eq!(status, CANCELED);
            assert_eq!(flags.load(SeqCst), 3);
        }
    }

    struct JoiningParent {
        key: usize,
        ready: mpsc::Sender<usize>,
        status: AtomicI32,
    }

    unsafe extern "win64" fn wait_for_shared_child(c: *mut Chore) {
        let parent = &*(payload(c) as *const JoiningParent);
        let group = parent.key as *mut TaskCollection;
        if let Some(cycle) = tc_submit(group, ptr::null_mut(), ptr::null_mut(), None) {
            let _ = parent.ready.send(current());
            parent.status.store(tc_wait(group, cycle), SeqCst);
        }
    }

    #[test]
    fn unstructured_wait_tracks_each_live_parent_and_does_not_cancel_siblings() {
        unsafe {
            let mut raw = [GUARD; 30];
            let s = tc_ctor(raw.as_mut_ptr().cast::<u8>().add(1).cast());
            let key = s as usize;
            let mut storage = [GUARD; 11];
            let (ready, started) = mpsc::channel();
            let (resume, release) = mpsc::channel();
            let gate = Gate {
                ready,
                resume: Mutex::new(release),
                observations: AtomicUsize::new(0),
            };
            let c = task_handle(&mut storage, task_gate, &gate as *const _ as usize);
            tc_schedule(s, c);
            let began = started.recv_timeout(TIMEOUT).is_ok();
            let (entered, parents) = mpsc::channel();
            let (first, second, results) = std::thread::scope(|scope| {
                let spawn = || {
                    let ready = entered.clone();
                    scope.spawn(move || {
                        let test = JoiningParent {
                            key,
                            ready,
                            status: AtomicI32::new(0),
                        };
                        let mut holder = [GUARD; 8];
                        let group = collection(&mut holder);
                        let mut buffer = [GUARD; 11];
                        let callback = chore(
                            &mut buffer,
                            wait_for_shared_child,
                            &test as *const _ as usize,
                        );
                        let status = m120_stc_run_and_wait(group, callback);
                        m120_stc_dtor(group);
                        (status, test.status.load(SeqCst))
                    })
                };
                let a = spawn();
                let first = parents.recv_timeout(TIMEOUT).ok();
                let b = spawn();
                let second = parents.recv_timeout(TIMEOUT).ok();
                if let Some(parent) = second {
                    let context = task_context();
                    let mut state = tasks();
                    if state.groups.contains_key(&parent) {
                        cancel_locked(&mut state, parent as *mut Collection, context);
                    }
                }
                let _ = resume.send(());
                (first, second, (a.join().unwrap(), b.join().unwrap()))
            });
            let clean = !tasks().groups.contains_key(&key);
            tc_dtor(s);
            assert!(began && first.is_some() && second.is_some() && clean);
            assert_eq!(results, ((COMPLETED, CANCELED), (CANCELED, CANCELED)));
            assert_eq!(gate.observations.load(SeqCst), 1);
            assert!(!tasks().groups.contains_key(&key));
        }
    }

    unsafe fn hold_task(_worker: usize, ticket: usize, destination: *mut c_void) -> bool {
        destination.cast::<usize>().write_unaligned(ticket);
        true
    }

    unsafe extern "win64" fn cancel_then_schedule(c: *mut Chore) {
        let args = payload(c) as *const usize;
        m120_stc_cancel(current() as *mut Collection);
        tc_schedule(
            args.read_unaligned() as *mut TaskCollection,
            args.add(1).read_unaligned() as *mut Chore,
        );
    }

    #[test]
    fn unstructured_admission_can_cancel_pending_siblings_without_restoring_their_count() {
        unsafe {
            let mut raw = [GUARD; 30];
            let mut first = [GUARD; 11];
            let mut second = [GUARD; 11];
            let mut outer_storage = [GUARD; 8];
            let mut trigger = [GUARD; 11];
            let calls = AtomicUsize::new(0);
            let group = tc_ctor(raw.as_mut_ptr().cast::<u8>().add(1).cast());
            let a = task_handle(&mut first, task_add, &calls as *const _ as usize);
            let b = task_handle(&mut second, task_add, &calls as *const _ as usize);
            let mut ticket = 0usize;
            tc_submit(group, a, ptr::addr_of_mut!(ticket).cast(), Some(hold_task)).unwrap();
            assert_ne!(ticket, 0);
            let outer = collection(&mut outer_storage);
            let args = [group as usize, b as usize];
            let main = chore(&mut trigger, cancel_then_schedule, args.as_ptr() as usize);
            let parent_status = m120_stc_run_and_wait(outer, main);
            m120_stc_dtor(outer);
            let status = tc_run_and_wait(group, ptr::null_mut());
            let active = ptr::addr_of!((*group).count).read_unaligned();
            tc_dtor(group);
            dispatch(ticket);
            assert_eq!((parent_status, status), (CANCELED, CANCELED));
            assert_eq!(calls.load(SeqCst), 0);
            assert_eq!(active, 0);
            assert_eq!(ptr::addr_of!((*a).owner).read_unaligned(), 0);
            assert_eq!(ptr::addr_of!((*b).owner).read_unaligned(), 0);
        }
    }
}
