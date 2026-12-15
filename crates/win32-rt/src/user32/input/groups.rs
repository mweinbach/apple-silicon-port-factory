//! Per-input-group keyboard, activation and focus state. The foreground
//! window and asynchronous key latches stay desktop-wide. Observations
//! follow Wine 12 server/queue.c and dlls/user32/tests/input.c. Duplicate
//! AttachThreadInput pairs count independently, in either direction.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicU32;
use std::sync::MutexGuard;

#[derive(Clone, Copy, Default)]
struct Selected {
    hwnd: usize,
    owner: u32,
}

struct State {
    keys: [u8; 256],
    active: Selected,
    focus: Selected,
}

impl Default for State {
    fn default() -> Self {
        Self {
            keys: [0; 256],
            active: Selected::default(),
            focus: Selected::default(),
        }
    }
}

#[derive(Default)]
struct Groups {
    // A queue without attachments is the sole member of its own group.
    owner: BTreeMap<u32, u32>,
    state: BTreeMap<u32, State>,
    links: BTreeMap<(u32, u32), u32>,
    // Threads marked TIF_DONTATTACHQUEUE via NtUserRegisterSystemThread or
    // NtUserSetThreadQueueMergeSetting cannot attach input queues.
    no_merge: BTreeSet<u32>,
}

impl Groups {
    fn root(&self, tid: u32) -> u32 {
        self.owner.get(&tid).copied().unwrap_or(tid)
    }

    fn entry(&mut self, tid: u32) -> &mut State {
        let root = *self.owner.entry(tid).or_insert(tid);
        self.state.entry(root).or_default()
    }

    fn change(&mut self, from: u32, to: u32, attach: bool) -> Result<bool, u32> {
        let pair = (from.min(to), from.max(to));
        let changed;
        if attach {
            if self.no_merge.contains(&from) || self.no_merge.contains(&to) {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            let references = self.links.entry(pair).or_default();
            *references = references
                .checked_add(1)
                .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
            changed = *references == 1;
            let source = *self.owner.entry(from).or_insert(from);
            let target = *self.owner.entry(to).or_insert(to);
            if source != target {
                for group in self.owner.values_mut() {
                    if *group == source {
                        *group = target;
                    }
                }
                let previous = self.state.remove(&source).unwrap_or_default();
                let state = self.entry(to);
                if state.active.hwnd == 0 {
                    state.active = previous.active;
                    state.focus = previous.focus;
                }
            }
            self.entry(to).keys = [0; 256];
        } else {
            let count = self.links.get_mut(&pair).ok_or(e::INVALID_PARAMETER)?;
            *count -= 1;
            changed = *count == 0;
            if changed {
                self.links.remove(&pair);
                self.split(self.root(from));
            } else {
                self.entry(to).keys = [0; 256];
            }
        }
        Ok(changed)
    }

    // Recompute just the affected connected component. Removing a bridge
    // can split a chain, but removing a redundant link must not split it.
    fn split(&mut self, old: u32) {
        let mut pending: BTreeSet<u32> = self
            .owner
            .iter()
            .filter_map(|(&id, &root)| (root == old).then_some(id))
            .collect();
        let previous = self.state.remove(&old).unwrap_or_default();
        let mut neighbors = BTreeMap::<u32, Vec<u32>>::new();
        for &(a, b) in self.links.keys() {
            if pending.contains(&a) {
                neighbors.entry(a).or_default().push(b);
                neighbors.entry(b).or_default().push(a);
            }
        }
        while let Some(root) = pending.pop_first() {
            let mut stack = vec![root];
            let mut state = State::default();
            while let Some(id) = stack.pop() {
                self.owner.insert(id, root);
                if previous.active.owner == id {
                    state.active = previous.active;
                }
                if previous.focus.owner == id {
                    state.focus = previous.focus;
                }
                if let Some(adjacent) = neighbors.remove(&id) {
                    stack.extend(adjacent.into_iter().filter(|other| pending.remove(other)));
                }
            }
            self.state.insert(root, state);
        }
    }

    fn retire(&mut self, tid: u32) {
        self.no_merge.remove(&tid);
        if let Some(root) = self.owner.remove(&tid) {
            let before = self.links.len();
            self.links.retain(|&(a, b), _| a != tid && b != tid);
            if self.links.len() == before {
                self.state.remove(&root);
            } else {
                self.split(root);
            }
        }
    }
}

static GROUPS: OnceLock<Mutex<Groups>> = OnceLock::new();
static BLOCK_OWNER: AtomicU32 = AtomicU32::new(0);

fn groups() -> MutexGuard<'static, Groups> {
    GROUPS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

pub(in crate::user32) fn retire(tid: u32) {
    let _ = BLOCK_OWNER.compare_exchange(tid, 0, Ordering::AcqRel, Ordering::Acquire);
    if let Some(groups) = GROUPS.get() {
        groups.lock().unwrap_or_else(|p| p.into_inner()).retire(tid);
    }
}

pub(in crate::user32) fn same(a: u32, b: u32) -> bool {
    if a == b {
        return true;
    }
    let g = groups();
    g.root(a) == g.root(b)
}

pub(super) fn selection(tid: u32, focus: bool) -> usize {
    let g = groups();
    g.state
        .get(&g.root(tid))
        .map_or(0, |s| if focus { s.focus.hwnd } else { s.active.hwnd })
}

pub(super) fn select(hwnd: usize, old: usize, focus: bool) {
    let Some(w) = window::get(if hwnd == 0 { old } else { hwnd }) else {
        return;
    };
    let mut groups = groups();
    let state = groups.entry(w.tid);
    let slot = if focus {
        &mut state.focus
    } else {
        &mut state.active
    };
    if hwnd != 0 || slot.hwnd == old {
        *slot = Selected { hwnd, owner: w.tid };
    }
}

pub(super) fn forget(hwnd: usize) {
    for state in groups().state.values_mut() {
        if state.focus.hwnd == hwnd {
            state.focus = Selected::default();
        }
        if state.active.hwnd == hwnd {
            state.active = Selected::default();
        }
    }
}

pub(super) fn keys<R>(tid: u32, f: impl FnOnce(&mut [u8; 256]) -> R) -> R {
    f(&mut groups().entry(tid).keys)
}

pub(super) fn release_keys() {
    for state in groups().state.values_mut() {
        for (i, v) in state.keys.iter_mut().enumerate() {
            if i != VK_CAPITAL as usize && i != VK_NUMLOCK as usize {
                *v &= !0x80;
            }
        }
    }
}

pub unsafe extern "win64" fn AttachThreadInput(from: u32, to: u32, attach: BOOL) -> BOOL {
    if from == 0 || to == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if from == to || misc::has_hooks(0 /* WH_JOURNALRECORD */) {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let caller = crate::teb::thread_id();
    if caller == from || caller == to {
        message::current_queue();
    }
    if !misc::same_desktop(from, to) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    // Serialize the liveness check and insertion against queue retirement.
    let result =
        message::with_input_queues(from, to, || groups().change(from, to, attach != FALSE));
    match result {
        Ok(()) => TRUE,
        Err(code) => {
            set_error(code);
            FALSE
        }
    }
}

/// Only the guest's virtual keyboard and mouse event streams are affected.
/// Native UI and host input devices remain under the platform's control.
pub unsafe extern "win64" fn BlockInput(block: BOOL) -> BOOL {
    let tid = message::current_queue().tid;
    let (from, to) = if block != FALSE { (0, tid) } else { (tid, 0) };
    if BLOCK_OWNER
        .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        TRUE
    } else {
        set_error(err::ERROR_ACCESS_DENIED);
        FALSE
    }
}

pub(super) fn blocked() -> bool {
    BLOCK_OWNER.load(Ordering::Acquire) != 0
}

pub(super) fn injection_blocked() -> bool {
    let owner = BLOCK_OWNER.load(Ordering::Acquire);
    owner != 0 && owner != crate::teb::current_tid()
}

pub(crate) fn set_thread_queue_merge(tid: u32, disable: bool) {
    let mut g = groups();
    if disable {
        g.no_merge.insert(tid);
    } else {
        g.no_merge.remove(&tid);
    }
}

pub(crate) fn register_system_thread_no_merge(tid: u32) {
    groups().no_merge.insert(tid);
}

// Internal eligibility checks must not consume the caller's attach wakeup.
pub(crate) fn queue_attached(tid: u32) -> bool {
    groups().links.keys().any(|&(a, b)| a == tid || b == tid)
}

// user32.spec #2528, NtUserThreadMessageQueueAttached.
// Reports whether `tid` (or the calling thread when 0) currently shares
// input state with another thread via AttachThreadInput.
pub unsafe extern "win64" fn IsThreadMessageQueueAttached(tid: u32) -> BOOL {
    let caller = message::queue_of(crate::teb::thread_id());
    let target = if tid == 0 {
        crate::teb::thread_id()
    } else {
        tid
    };
    let g = groups();
    if let Some(q) = caller {
        q.acknowledge_attach();
    }
    g.links.keys().any(|&(a, b)| a == target || b == target) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn duplicate_links_chains_and_queue_exit() {
        let mut g = Groups::default();
        g.entry(1).keys[42] = 1;
        g.entry(1).active = Selected {
            hwnd: 123,
            owner: 1,
        };
        g.entry(2).active = Selected {
            hwnd: 456,
            owner: 2,
        };
        g.change(1, 2, true).unwrap();
        assert_eq!(g.entry(1).active.hwnd, 456);
        assert_eq!(g.entry(1).keys[42], 0);
        g.change(2, 1, true).unwrap();
        g.change(2, 3, true).unwrap();
        g.change(3, 4, true).unwrap();
        g.change(1, 4, true).unwrap();
        g.change(1, 2, false).unwrap();
        g.change(2, 1, false).unwrap();
        assert_eq!(g.root(1), g.root(2));
        assert_eq!(g.change(2, 1, false), Err(e::INVALID_PARAMETER));
        g.retire(3);
        assert_ne!(g.root(1), g.root(2));
        assert_eq!(g.root(1), g.root(4));
        assert_eq!(g.entry(2).active.hwnd, 456);
        assert_eq!(g.entry(1).active.hwnd, 0);
        g.retire(4);
        g.retire(2);
        g.retire(1);
        assert!(g.owner.is_empty() && g.state.is_empty() && g.links.is_empty());
    }

    #[test]
    fn registered_queues_share_key_state_only_while_attached() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let caller = message::current_queue().tid;
            let (tx, rx) = mpsc::channel();
            let (go, wait) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                tx.send(message::current_queue().tid).unwrap();
                for _ in 0..2 {
                    wait.recv().unwrap();
                    tx.send(GetKeyState(0xa2) as u16 as u32).unwrap();
                }
            });
            let other = rx.recv().unwrap();
            assert_eq!(AttachThreadInput(caller, caller, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(AttachThreadInput(caller, u32::MAX, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(AttachThreadInput(caller, other, TRUE), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(0), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(caller), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(other), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(u32::MAX), FALSE);
            let mut state = [0u8; 256];
            state[0xa2] = 0x81;
            assert_eq!(SetKeyboardState(state.as_ptr()), TRUE);
            go.send(()).unwrap();
            assert_eq!(rx.recv().unwrap(), 0x8001);
            assert_eq!(AttachThreadInput(other, caller, FALSE), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(0), FALSE);
            assert_eq!(IsThreadMessageQueueAttached(other), FALSE);
            assert_eq!(GetKeyState(0xa2), 0);
            assert_eq!(SetKeyboardState(state.as_ptr()), TRUE);
            go.send(()).unwrap();
            assert_eq!(rx.recv().unwrap(), 0);
            worker.join().unwrap();
            assert_eq!(AttachThreadInput(caller, other, FALSE), FALSE);
            state[0xa2] = 0;
            assert_eq!(SetKeyboardState(state.as_ptr()), TRUE);
        }
    }

    #[test]
    fn queue_merge_prohibition_blocks_attach_until_reenabled() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let caller = message::current_queue().tid;
            let (tx, rx) = mpsc::channel();
            let (stop, stopped) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                tx.send(message::current_queue().tid).unwrap();
                stopped.recv().unwrap();
            });
            let other = rx.recv().unwrap();

            register_system_thread_no_merge(caller);
            assert_eq!(AttachThreadInput(caller, other, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(AttachThreadInput(other, caller, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_thread_queue_merge(caller, false);
            assert_eq!(AttachThreadInput(caller, other, TRUE), TRUE);
            assert_eq!(AttachThreadInput(caller, other, FALSE), TRUE);

            set_thread_queue_merge(other, true);
            assert_eq!(AttachThreadInput(caller, other, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            set_thread_queue_merge(other, false);

            stop.send(()).unwrap();
            worker.join().unwrap();
        }
    }

    #[test]
    fn only_blocking_queue_can_inject_or_release_and_exit_unblocks() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (start, started) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        unsafe {
            let worker = std::thread::spawn(move || {
                assert_eq!(BlockInput(TRUE), TRUE);
                assert!(!injection_blocked());
                start.send(()).unwrap();
                stopped.recv().unwrap();
            });
            started.recv().unwrap();
            assert!(blocked());
            assert_eq!(BlockInput(TRUE), FALSE);
            assert_eq!(BlockInput(FALSE), FALSE);
            assert!(!inject::keyboard(0x41, 0, 0, 0, 0));
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            stop.send(()).unwrap();
            worker.join().unwrap();
            assert!(!blocked());
            assert_eq!(BlockInput(TRUE), TRUE);
            assert_eq!(BlockInput(FALSE), TRUE);
        }
    }
}
