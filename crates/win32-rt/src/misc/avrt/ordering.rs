//! Thread Ordering Service for client threads in this guest process.
//! The service thread, not the parent, receives the Ex task's MMCSS class.
//! https://learn.microsoft.com/windows/win32/procthread/thread-ordering-service
//! https://learn.microsoft.com/windows/win32/api/avrt/nf-avrt-avrtcreatethreadorderinggroup
//! Signatures verified against the Windows SDK and Wine 12 include/avrt.h.
use super::*;
use crate::kernel32::memory::inaccessible;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, LazyLock, Weak};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_NOT_FOUND: u32 = 1168;
const MIN_TICKS: i64 = 5_000; // 500 microseconds in 100 ns ticks
const MAX_TICKS: i64 = 0x1fff_ffff_ffff_ffff;
type Id = [u8; 16];

fn interval(ticks: i64) -> Duration {
    let ticks = ticks.clamp(MIN_TICKS, MAX_TICKS) as u64;
    Duration::new(ticks / 10_000_000, ((ticks % 10_000_000) * 100) as u32)
}
unsafe fn budget(period: Duration, timeout: *const i64) -> Result<Option<Duration>, u32> {
    // THREAD_ORDER_GROUP_INFINITE_TIMEOUT is the pointer sentinel, not
    // the LARGE_INTEGER pointed to by an ordinary argument.
    if timeout as usize == usize::MAX {
        return Ok(None);
    }
    let ticks = if timeout.is_null() {
        0
    } else {
        if !valid(timeout, false) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        timeout.read_unaligned()
    };
    let extra = if ticks == 0 {
        period.saturating_mul(5)
    } else {
        interval(ticks)
    };
    Ok(Some(period.saturating_add(extra)))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Before,
    Parent,
    After,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    New,
    Waiting,
    Running,
}
struct Member {
    owner: ThreadId,
    context: usize,
    rank: Rank,
    phase: Phase,
    completed: bool,
}
impl Member {
    fn new(rank: Rank) -> Self {
        // Share the monotonically issued namespace with other AVRT handles.
        let context = 0x4176_7274_0000usize + 4 * (NEXT_HANDLE.fetch_add(1, Ordering::Relaxed) + 1);
        Self {
            owner: thread::current().id(),
            context,
            rank,
            phase: Phase::New,
            completed: false,
        }
    }
}
struct State {
    opened: Instant,
    members: Vec<Member>,
    closed: bool,
}
struct Group {
    id: Id,
    period: Duration,
    budget: Option<Duration>,
    state: Mutex<State>,
    changed: Condvar,
}

static GROUPS: LazyLock<Mutex<HashMap<Id, Arc<Group>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn find(context: usize) -> Option<Arc<Group>> {
    let groups = GROUPS.lock().unwrap();
    groups
        .values()
        .find(|group| {
            let state = group.state.lock().unwrap();
            !state.closed && state.members.iter().any(|m| m.context == context)
        })
        .cloned()
}

impl Group {
    fn unregister(&self) {
        let mut groups = GROUPS.lock().unwrap();
        if groups
            .get(&self.id)
            .is_some_and(|entry| std::ptr::eq(Arc::as_ptr(entry), self))
        {
            groups.remove(&self.id);
        }
    }

    // A caller can wake before the service thread reacquires its mutex.
    // Charge a late return to its current turn even in that race.
    fn expired(&self, state: &mut State, context: usize, owner: ThreadId) -> bool {
        let Some(limit) = self.budget else {
            return false;
        };
        let now = Instant::now();
        if now.saturating_duration_since(state.opened) < limit {
            return false;
        }
        let Some(index) = state.members.iter().position(|m| !m.completed) else {
            return false;
        };
        let current = &state.members[index];
        if current.context != context || current.owner != owner || current.phase == Phase::Waiting {
            return false;
        }
        if current.rank == Rank::Parent {
            state.closed = true;
        } else {
            state.members.remove(index);
            state.opened = now;
        }
        self.changed.notify_all();
        true
    }

    fn serve(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.closed {
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(state.opened);
            let next = state.members.iter().position(|m| !m.completed);
            let delay = if let Some(index) = next {
                let remaining = self.budget.map(|duration| duration.saturating_sub(elapsed));
                if state.members[index].phase == Phase::Waiting {
                    // A blocked waiter cannot be charged for a previous
                    // client's overrun. It gets a fresh deadline if needed.
                    if remaining == Some(Duration::ZERO) {
                        state.opened = now;
                    }
                    state.members[index].phase = Phase::Running;
                    self.changed.notify_all();
                    continue;
                }
                if remaining == Some(Duration::ZERO) {
                    if state.members[index].rank == Rank::Parent {
                        state.closed = true;
                        break;
                    }
                    state.members.remove(index);
                    state.opened = now;
                    self.changed.notify_all();
                    continue;
                }
                remaining
            } else {
                if elapsed >= self.period {
                    // Never catch up by handing out bursts of consecutive turns.
                    state.opened = now;
                    for member in &mut state.members {
                        member.completed = false;
                    }
                    continue;
                }
                Some(self.period - elapsed)
            };
            state = match delay {
                // Darwin absolute time conversions can overflow with the
                // largest legal 100ns intervals. Recheck those in chunks.
                Some(d) => {
                    self.changed
                        .wait_timeout(state, d.min(Duration::from_secs(86400)))
                        .unwrap()
                        .0
                }
                None => self.changed.wait(state).unwrap(),
            };
        }
        self.changed.notify_all();
        drop(state);
        self.unregister();
    }

    fn join(&self, before: bool) -> Result<usize, u32> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(ERROR_NOT_FOUND);
        }
        let mut member = Member::new(if before { Rank::Before } else { Rank::After });
        if state.members.iter().any(|m| m.owner == member.owner) {
            return Err(ERROR_ALREADY_EXISTS);
        }
        let context = member.context;
        // Never insert in front of a turn already granted this round.
        member.completed = state.members.iter().all(|m| m.completed)
            || state
                .members
                .iter()
                .any(|m| m.rank > member.rank && (m.completed || m.phase == Phase::Running));
        let index = state.members.partition_point(|m| m.rank <= member.rank);
        state
            .members
            .try_reserve(1)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        state.members.insert(index, member);
        self.changed.notify_all();
        Ok(context)
    }

    fn wait(&self, context: usize) -> Result<(), u32> {
        let owner = thread::current().id();
        let mut state = self.state.lock().unwrap();
        if state.closed || self.expired(&mut state, context, owner) {
            return Err(ERROR_ACCESS_DENIED);
        }
        let Some(member) = state
            .members
            .iter_mut()
            .find(|m| m.context == context && m.owner == owner)
        else {
            return Err(ERROR_ACCESS_DENIED);
        };
        if member.phase == Phase::Running {
            member.completed = true;
        }
        member.phase = Phase::Waiting;
        self.changed.notify_all();
        loop {
            if state.closed {
                return Err(ERROR_ACCESS_DENIED);
            }
            let Some(member) = state.members.iter().find(|m| m.context == context) else {
                return Err(ERROR_ACCESS_DENIED);
            };
            if member.phase == Phase::Running {
                return Ok(());
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    fn remove(&self, context: usize, owner: ThreadId, delete: Option<bool>) -> Result<(), u32> {
        let mut state = self.state.lock().unwrap();
        if state.closed || self.expired(&mut state, context, owner) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let Some(index) = state.members.iter().position(|m| m.context == context) else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let parent = state.members[index].rank == Rank::Parent;
        if delete == Some(true) && (!parent || state.members[index].owner != owner) {
            return Err(ERROR_INVALID_FUNCTION);
        }
        if state.members[index].owner != owner || delete == Some(false) && parent {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if parent {
            state.closed = true;
        } else {
            state.members.remove(index);
        }
        self.changed.notify_all();
        drop(state);
        if parent {
            self.unregister();
        }
        Ok(())
    }
}

// Thread exit releases all outstanding memberships, including infinite
// timeout groups. Weak pointers cannot keep a deleted group alive.
struct Owned {
    owner: ThreadId,
    contexts: Vec<(usize, Weak<Group>)>,
}
impl Drop for Owned {
    fn drop(&mut self) {
        for (context, group) in self.contexts.drain(..) {
            if let Some(group) = group.upgrade() {
                let _ = group.remove(context, self.owner, None);
            }
        }
    }
}
thread_local! {
    static OWNED:RefCell<Owned>=RefCell::new(Owned{owner:thread::current().id(),contexts:Vec::new()});
}
fn remember(context: usize, group: &Arc<Group>) {
    OWNED.with(|cell| {
        let mut owned = cell.borrow_mut();
        owned.contexts.retain(|(_, weak)| weak.strong_count() != 0);
        owned.contexts.push((context, Arc::downgrade(group)));
    });
}
fn forget(context: usize) {
    OWNED.with(|owned| {
        owned
            .borrow_mut()
            .contexts
            .retain(|(handle, _)| *handle != context)
    });
}

fn valid<T>(p: *const T, writable: bool) -> bool {
    !p.is_null() && inaccessible(p as usize, std::mem::size_of::<T>(), writable).is_none()
}
fn result(status: Result<(), u32>) -> BOOL {
    match status {
        Ok(()) => TRUE,
        Err(err) => {
            crate::teb::set_last_error(err);
            FALSE
        }
    }
}

unsafe fn create(
    out: *mut HANDLE,
    period: *const i64,
    id: *mut GUID,
    timeout: *const i64,
    task: Option<String>,
) -> Result<(), u32> {
    if !valid(out, true) || !valid(period, false) || !valid(id, true) || !valid(id, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let class = task
        .as_deref()
        .map(|name| task_class(name).ok_or(ERROR_INVALID_TASK_NAME))
        .transpose()?;
    let period = interval(period.read_unaligned());
    let budget = budget(period, timeout)?;
    let mut key = id.cast::<Id>().read_unaligned();
    let mut groups = GROUPS.lock().unwrap();
    if key == [0; 16] {
        loop {
            key = crate::misc::new_guid();
            if !groups.contains_key(&key) {
                break;
            }
        }
    } else if let Some(previous) = groups.get(&key) {
        if !previous.state.lock().unwrap().closed {
            return Err(ERROR_ALREADY_EXISTS);
        }
    }
    groups.try_reserve(1).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    let parent = Member::new(Rank::Parent);
    let context = parent.context;
    let group = Arc::new(Group {
        id: key,
        period,
        budget,
        state: Mutex::new(State {
            opened: Instant::now(),
            members: vec![parent],
            closed: false,
        }),
        changed: Condvar::new(),
    });
    let service = group.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    // Keep the registry locked until startup succeeds. No thread can join a
    // half-built group. The service needs only its own lock after startup.
    let mut state = group.state.lock().unwrap();
    thread::Builder::new()
        .name("avrt-ordering".into())
        .spawn(move || {
            let status = if let Some(class) = class {
                let class = if class == Class::Realtime && rt_disabled() {
                    Class::Boost(2)
                } else {
                    class
                };
                apply(sched::current_port(), class, 0).map_err(|_| ERROR_PRIVILEGE_NOT_HELD)
            } else {
                Ok(())
            };
            if tx.send(status).is_ok() && status.is_ok() {
                service.serve();
            }
        })
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    rx.recv().map_err(|_| ERROR_NOT_ENOUGH_MEMORY)??;
    groups.insert(key, group.clone());
    remember(context, &group);
    id.cast::<Id>().write_unaligned(key);
    out.write_unaligned(context as HANDLE);
    state.opened = Instant::now();
    Ok(())
}

pub unsafe extern "win64" fn AvRtCreateThreadOrderingGroup(
    out: *mut HANDLE,
    period: *const i64,
    id: *mut GUID,
    timeout: *const i64,
) -> BOOL {
    result(create(out, period, id, timeout, None))
}

pub unsafe extern "win64" fn AvRtCreateThreadOrderingGroupExA(
    out: *mut HANDLE,
    period: *const i64,
    id: *mut GUID,
    timeout: *const i64,
    task: LPCSTR,
) -> BOOL {
    if !valid(task, false) {
        return result(Err(ERROR_INVALID_TASK_NAME));
    }
    result(create(out, period, id, timeout, Some(from_ansi(task))))
}

pub unsafe extern "win64" fn AvRtCreateThreadOrderingGroupExW(
    out: *mut HANDLE,
    period: *const i64,
    id: *mut GUID,
    timeout: *const i64,
    task: LPCWSTR,
) -> BOOL {
    if !valid(task, false) {
        return result(Err(ERROR_INVALID_TASK_NAME));
    }
    result(create(out, period, id, timeout, Some(from_wide(task))))
}

pub unsafe extern "win64" fn AvRtJoinThreadOrderingGroup(
    out: *mut HANDLE,
    id: *const GUID,
    before: BOOL,
) -> BOOL {
    if !valid(out, true) || !valid(id, false) {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    let key = id.cast::<Id>().read_unaligned();
    let group = GROUPS.lock().unwrap().get(&key).cloned();
    let Some(group) = group else {
        return result(Err(ERROR_NOT_FOUND));
    };
    match group.join(before != FALSE) {
        Ok(context) => {
            remember(context, &group);
            out.write_unaligned(context as HANDLE);
            TRUE
        }
        Err(err) => result(Err(err)),
    }
}

pub unsafe extern "win64" fn AvRtWaitOnThreadOrderingGroup(context: HANDLE) -> BOOL {
    let context = context as usize;
    let status = find(context)
        .ok_or(ERROR_ACCESS_DENIED)
        .and_then(|group| group.wait(context));
    if status.is_err() {
        forget(context);
    }
    result(status)
}
fn remove(handle: HANDLE, delete: bool) -> BOOL {
    let context = handle as usize;
    let status = find(context)
        .ok_or(ERROR_INVALID_PARAMETER)
        .and_then(|group| group.remove(context, thread::current().id(), Some(delete)));
    if status.is_ok() {
        forget(context);
    }
    result(status)
}
pub unsafe extern "win64" fn AvRtLeaveThreadOrderingGroup(context: HANDLE) -> BOOL {
    remove(context, false)
}
pub unsafe extern "win64" fn AvRtDeleteThreadOrderingGroup(context: HANDLE) -> BOOL {
    remove(context, true)
}

#[cfg(test)]
mod tests;
