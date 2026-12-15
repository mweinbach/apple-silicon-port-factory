//! Verified guest-local Win64 `win32u.dll` input delegation syscalls
//! (`win32u::delegate316`) for live guest-injected touch/pen `WM_POINTER*`
//! messages.
//!
//! # Implemented exports (7 verified `win32u.dll` syscalls)
//! - `win32u!NtUserDelegateInput(target_tid: u32, callback: usize, context: usize, hwnd: HWND, flags: u32) -> BOOL`
//! - `win32u!NtUserHandleDelegatedInput(msg: *const MSG, action: u32) -> BOOL`
//! - `win32u!NtUserUndelegateInput(hwnd: HWND, action: u32) -> BOOL`
//! - `win32u!NtUserDelegateCapturePointers(count: u32, pointer_ids: *const u32, down_frame_ids: *const u32) -> BOOL`
//!   (also `user32.dll` unnamed ordinal `#2516`)
//! - `win32u!NtUserShellHandwritingDelegateInput(target_tid: u32, callback: usize, context: usize) -> BOOL`
//! - `win32u!NtUserShellHandwritingHandleDelegatedInput(msg: *const MSG, action: u32) -> BOOL`
//! - `win32u!NtUserShellHandwritingUndelegateInput(receiver_tid: u32, action: u32) -> BOOL`
//!
//! # Retail x64 binary evidence (static disassembly)
//! Verified against retail Windows 11 x64 `win32kfull.sys` (`ImageBase=0x1c0000000`),
//! `win32kbase.sys` (`ImageBase=0x1c0000000`), and `user32.dll` (`ImageBase=0x180000000`):
//! - `win32kfull.sys`:
//!   - `NtUserDelegateInput` (`0x212770..0x212944`):
//!     5 args `(DWORD dwTargetTid, ULONG_PTR pfnCallback, ULONG_PTR ctx, HWND hwnd, DWORD dwFlags)`.
//!     - `ValidateHwnd(hwnd)` -> `ERROR_INVALID_WINDOW_HANDLE (1400)`.
//!     - `dwFlags == 0 || (dwFlags & !0x1006) != 0` -> `ERROR_INVALID_PARAMETER (87)`.
//!       Retail flag mask is `0x1006` (`QS_MOUSEMOVE = 0x2`, `QS_MOUSEBUTTON = 0x4`,
//!       `QS_POINTER = 0x1000`). Only `QS_POINTER` (`0x1000`) is supported here;
//!       mouse-delegation bits (`0x0002 | 0x0004`) fail honestly with
//!       `ERROR_NOT_SUPPORTED (50)`.
//!     - `dwTargetTid == 0` selects `gptiCurrent()`; non-zero uses `PtiFromThreadId`
//!       (`ERROR_INVALID_PARAMETER (87)` if absent/dead).
//!     - Rejects destroying windows (`pWnd+0x13 < 0 || pWnd+0x14 < 0`, `87`),
//!       cross-process windows (`5`), already-delegated windows (`1242`
//!       `ERROR_ALREADY_REGISTERED` iff `ctx == 0` and receiver/callback/ctx/flags
//!       all match with existing `ctx == 0`, else `5`), same thread (`5`),
//!       attached receiver queue (`PackAffectedThreadsFromThreadCleanup+0xcc`
//!       `0x793dc`, `5`), different desktop (`5`), and delegation chains
//!       (`pwnd->pti->pfnCallback != 0`, `5`).
//!     - Stores `pwnd+0x108 = target_pti`, `pwnd+0x104 = dwFlags`, sets
//!       `TIF2_INPUTDELEGATIONRECEIVER` (`target_pti+0x550` bit `13`),
//!       `target_pti+0x570 = callback`, `target_pti+0x578 = ctx`, and increments
//!       delegation reference counts (`+0x598`) on both threads.
//!   - `NtUserUndelegateInput` (`0x1e7a10..0x1e7ae2`):
//!     2 args `(HWND hwnd, UINT action)`. Validates `hwnd` (`1400`), requires
//!     active delegation (`87`), `action in {1, 2}` (`87`), same process (`5`),
//!     drains pending delegated events via `0x1e7bc0(receiver_pti, action, NULL)`,
//!     and calls `win32kbase!CleanupInputDelegation` (`0x17c510` -> `0x1ce12c` /
//!     `0x18eb54`).
//!   - `NtUserHandleDelegatedInput` (`0x1e7af0..0x1e7bb7`):
//!     2 args `(const MSG *pMsg, UINT action)`. Validates `action in {1, 2, 3}`
//!     (`87`), requires `TIF2_INPUTDELEGATIONRECEIVER` (`5`). `action == 3`
//!     returns `TRUE` immediately without dereferencing `pMsg`. For `action in {1, 2}`,
//!     probes/copies 48-byte `MSG` (`87` on null/fault), finds matching pending
//!     delegated message via `0x1e7cac` (comparing `hwnd`, `message`, `wparam`,
//!     `lparam`, `time`, `pt.x`, `pt.y`; stopping at `InCallback` bit 8), and
//!     handles the FIFO prefix through the match (`0x1e7bc0` -> `0x60a18`).
//!   - `NtUserShellHandwritingDelegateInput` (`0x2a7860..0x2a79ab`):
//!     3 args `(DWORD dwTargetTid, ULONG_PTR pfnCallback, ULONG_PTR ctx)`.
//!     Rejects `dwTargetTid == 0` (`87`), dead/non-GUI target (`87`),
//!     `caller == target` (`87`), duplicate `(target, cb, ctx)` (`1242`),
//!     cross-process / attached receiver / different desktop (`87`), and chains
//!     or regular-receiver conflict (`5`). Sets `caller+0x590 = target`,
//!     `caller+0x588 = 0x1000`, `target+0x550 |= 1 << 37`, `target+0x580 = cb`,
//!     `target+0x578 = ctx`.
//!   - `NtUserShellHandwritingUndelegateInput` (`0x235860..0x23592c`):
//!     2 args `(DWORD receiver_tid, UINT action)`. Rejects `0` / unknown /
//!     non-SH-receiver / `action not in {1, 2}` / cross-process with `87`, drains
//!     pending SH events via `0x235a1c(receiver, action, NULL)`, and clears
//!     sources via `win32kbase!CleanupShellHandwritingInputDelegation` (`0x184450`)
//!     plus receiver SH state so repeated undelegate fails cleanly.
//!   - `NtUserShellHandwritingHandleDelegatedInput` (`0x235940..0x235a15`):
//!     2 args `(const MSG *pMsg, UINT action)`. Mirrors `NtUserHandleDelegatedInput`
//!     against `target+0x550` bit `37`, `0x235a1c`, `0x235b10`, and `0x5dfa0`.
//!     On `action == 1` (`Reassign`), `0x5e01d` forwards to `pwnd+0x108` (regular
//!     delegate) if active, else to `pwnd+0x10` (owner thread).
//!   - `EditionGetInputDelegate` (`0x1f5400`) & `NtUserPeekMessage` (`0x75bd0..0x75e05`):
//!     ShellHandwriting takes precedence over regular per-window delegation for
//!     `QS_POINTER`. `PM_NOREMOVE` does not invoke the callback; `PM_REMOVE`
//!     invokes `UINT cb(const MSG *, ULONG_PTR ctx)` via `0x1e9154` ->
//!     `user32.dll` `0x527e0` (`1` = `Reassign`, `2` = `Release`, `3` = `Retain`).
//!     With a NULL callback (`0`), the message is returned from `PeekMessage`/
//!     `GetMessage` while remaining pending for `NtUserHandleDelegatedInput`.
//!
//! # Scope & safety invariants
//! - Strictly restricted to live guest-injected touch (`IMDT_TOUCH`) and pen
//!   (`IMDT_PEN`) `WM_POINTER*` (`0x0245..=0x0247`, `0x0249`, `0x024a`) with
//!   `IMO_INJECTED`. Never intercepts host/AppKit input, mouse/keyboard input,
//!   `WM_TOUCH`, `WM_GESTURE`, posted/sent messages, or unrelated queues.
//! - `DELEGATION` mutex is a strict leaf lock: never held while querying
//!   `window`, `message`, `handles::wait_lock`, `misc::same_desktop`,
//!   `IsThreadMessageQueueAttached`, `thread::find_by_tid`, or invoking any
//!   callback.

use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::input::PointerFrame;
use crate::user32::{
    e, input, is_validated_guest_wndproc_target, message, misc, set_error, window, MSG,
};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const QS_MOUSEMOVE: u32 = 0x0002;
const QS_MOUSEBUTTON: u32 = 0x0004;
const QS_POINTER: u32 = 0x1000;
const DELEGATE_VALID_FLAGS: u32 = QS_MOUSEMOVE | QS_MOUSEBUTTON | QS_POINTER;
const DELEGATE_SUPPORTED_FLAGS: u32 = QS_POINTER;

const ACTION_REASSIGN: u32 = 1;
const ACTION_RELEASE: u32 = 2;
const ACTION_RETAIN: u32 = 3;
const WM_POINTERUP: u32 = 0x0247;
const DELEGATE_CAPTURE_MAX_ALLOC_BYTES: u64 = 0x271_0000;

const IMDT_TOUCH: u32 = 4;
const IMDT_PEN: u32 = 8;
const IMO_INJECTED: u32 = 2;

const ERROR_ALREADY_REGISTERED: u32 = 1242;

const MAX_DELEGATED_WINDOWS: usize = 4096;
const MAX_SH_SOURCES: usize = 4096;
const MAX_PENDING_PER_RECEIVER: usize = 512;
const MAX_PENDING_TOTAL: usize = 4096;
const MAX_CALLBACK_DEPTH: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DelegateKind {
    Regular,
    ShellHandwriting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingState {
    /// Freshly queued; eligible for receiver `PeekMessage`/`GetMessage` callback or retrieval.
    Queued,
    /// Currently executing inside receiver's callback (`QMSG` bit 8 / `0x100`).
    InCallback,
    /// Retained/deferred (`QMSG` bit 4 / `0x10`); awaits `NtUserHandleDelegatedInput`,
    /// `NtUserUndelegateInput`, or window/thread teardown.
    Deferred,
}

#[derive(Clone)]
struct WindowDelegation {
    weak: Weak<window::Window>,
    owner_tid: u32,
    receiver_tid: u32,
    flags: u32,
}

#[derive(Clone, Copy)]
struct RegularReceiver {
    callback: usize,
    context: usize,
    count: usize,
}

#[derive(Clone, Copy)]
struct ShellHandwritingReceiver {
    callback: usize,
    context: usize,
}

struct PendingEvent {
    id: u64,
    kind: DelegateKind,
    hwnd: usize,
    weak: Weak<window::Window>,
    owner_tid: u32,
    msg: MSG,
    frame: Arc<PointerFrame>,
    source: [u32; 2],
    state: PendingState,
    cancelled_discard: bool,
    undelegate_override: Option<u32>,
}

#[derive(Default)]
struct DelegationState {
    reg_windows: HashMap<usize, WindowDelegation>,
    reg_receivers: HashMap<u32, RegularReceiver>,
    sh_sources: HashMap<u32, u32>,
    sh_receivers: HashMap<u32, ShellHandwritingReceiver>,
    pending: HashMap<u32, VecDeque<PendingEvent>>,
    pending_total: usize,
}

impl DelegationState {
    fn is_any_receiver(&self, tid: u32) -> bool {
        self.reg_receivers.contains_key(&tid) || self.sh_receivers.contains_key(&tid)
    }

    fn is_any_source(&self, tid: u32) -> bool {
        self.sh_sources.contains_key(&tid)
            || self
                .reg_windows
                .values()
                .any(|entry| entry.owner_tid == tid)
    }

    fn dec_reg_receiver(&mut self, receiver_tid: u32) -> bool {
        if let Some(rec) = self.reg_receivers.get_mut(&receiver_tid) {
            rec.count = rec.count.saturating_sub(1);
            if rec.count == 0 {
                self.reg_receivers.remove(&receiver_tid);
                return true;
            }
        }
        false
    }

    fn queued_count(&self) -> usize {
        self.pending
            .values()
            .flat_map(|q| q.iter())
            .filter(|ev| ev.state == PendingState::Queued && !ev.cancelled_discard)
            .count()
    }

    fn sync_queued_atomic(&mut self) {
        self.pending_total = self.pending.values().map(VecDeque::len).sum();
        QUEUED_DELEGATED_TOTAL.store(self.queued_count(), Ordering::Release);
    }

    fn prune_empty_queue(&mut self, receiver_tid: u32) {
        if self
            .pending
            .get(&receiver_tid)
            .is_some_and(VecDeque::is_empty)
        {
            self.pending.remove(&receiver_tid);
        }
    }
}

static DELEGATION: LazyLock<Mutex<DelegationState>> =
    LazyLock::new(|| Mutex::new(DelegationState::default()));
static NEXT_EVENT_ID: AtomicU64 = AtomicU64::new(1);
static QUEUED_DELEGATED_TOTAL: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Outcome returned by [`pump_delegated_input`] to `user32::message::retrieve`.
pub(crate) enum PumpAction {
    /// No eligible `Queued` delegated pointer message matched the filter.
    None,
    /// A callback ran and handled/deferred one delegated pointer message;
    /// `retrieve` should loop to scan again (matching retail `NtUserPeekMessage`).
    Handled,
    /// A delegated pointer message should be returned directly to `PeekMessage`/
    /// `GetMessage` (either `PM_NOREMOVE` peek or a NULL-callback receiver).
    Deliver {
        msg: MSG,
        frame: Arc<PointerFrame>,
        source: [u32; 2],
    },
}

struct DepthGuard(u32);

impl Drop for DepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|d| d.set(self.0));
    }
}

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

#[inline]
fn is_pointer_msg(message_id: u32) -> bool {
    matches!(message_id, 0x0245..=0x0247 | 0x0249 | 0x024a)
}

#[inline]
fn is_guest_touch_or_pen_source(source: [u32; 2]) -> bool {
    source[1] == IMO_INJECTED && matches!(source[0], IMDT_TOUCH | IMDT_PEN)
}

#[inline]
fn msg_matches(a: &MSG, b: &MSG) -> bool {
    a.hwnd == b.hwnd
        && a.message == b.message
        && a.wparam == b.wparam
        && a.lparam == b.lparam
        && a.time == b.time
        && a.pt.x == b.pt.x
        && a.pt.y == b.pt.y
}

#[inline]
fn filter_msg_ok(msg: u32, min: u32, max: u32) -> bool {
    (min == 0 && max == 0) || (msg >= min && msg <= max)
}

fn filter_hwnd_ok(msg_hwnd: usize, filter_hwnd: usize) -> bool {
    match filter_hwnd {
        0 => true,
        usize::MAX => msg_hwnd == 0,
        f => msg_hwnd == f || window::is_child_of(msg_hwnd, f),
    }
}

fn is_live_gui_thread(tid: u32) -> bool {
    if tid == 0 {
        return false;
    }
    if !message::queue_of(tid).is_some_and(|q| q.has_owner()) {
        return false;
    }
    crate::thread::find_by_tid(tid).map_or(true, |t| t.exit_code().is_none())
}

fn resolve_live_window(
    hwnd: usize,
    weak: &Weak<window::Window>,
    expected_tid: u32,
) -> Option<Arc<window::Window>> {
    let expected = weak.upgrade()?;
    let live = window::get(hwnd)?;
    if !Arc::ptr_eq(&live, &expected) || live.tid != expected_tid || live.data().destroying {
        return None;
    }
    Some(live)
}

/// Validates receiver-thread invariants outside `DELEGATION` lock:
/// interactive window station, distinct live GUI thread, unattached input queue,
/// and same desktop as `owner_tid`.
unsafe fn receiver_valid_live(owner_tid: u32, receiver_tid: u32) -> Option<Arc<message::Queue>> {
    if receiver_tid == 0 || receiver_tid == owner_tid {
        return None;
    }
    if !misc::station::on_interactive_station() {
        return None;
    }
    let queue = message::queue_of(receiver_tid).filter(|q| q.has_owner())?;
    if !crate::thread::find_by_tid(receiver_tid).map_or(true, |t| t.exit_code().is_none()) {
        return None;
    }
    if input::queue_attached(receiver_tid) {
        return None;
    }
    if !misc::same_desktop(owner_tid, receiver_tid) {
        return None;
    }
    Some(queue)
}

fn prune_stale_window_entry(
    hwnd: usize,
    stale_weak: &Weak<window::Window>,
    expected_receiver: u32,
) {
    let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
    let matches = st
        .reg_windows
        .get(&hwnd)
        .is_some_and(|cur| cur.weak.ptr_eq(stale_weak) && cur.receiver_tid == expected_receiver);
    if matches {
        st.reg_windows.remove(&hwnd);
        let removed_recv = st.dec_reg_receiver(expected_receiver);
        if let Some(q) = st.pending.get_mut(&expected_receiver) {
            for ev in q.iter_mut() {
                if ev.kind == DelegateKind::Regular && (ev.hwnd == hwnd || removed_recv) {
                    ev.cancelled_discard = true;
                }
            }
            q.retain(|ev| !(ev.cancelled_discard && ev.state != PendingState::InCallback));
        }
        st.prune_empty_queue(expected_receiver);
        st.sync_queued_atomic();
    }
}

/// Fast-path check safe to call under `handles::wait_lock()` in
/// `user32::message::QueueWaiter::is_signaled` / `GetQueueStatus` because
/// `DELEGATION` is a strict leaf lock never held while acquiring `wait_lock()`.
pub(crate) fn has_queued_for_thread(tid: u32) -> bool {
    if tid == 0 || QUEUED_DELEGATED_TOTAL.load(Ordering::Acquire) == 0 {
        return false;
    }
    let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
    st.pending.get(&tid).is_some_and(|q| {
        q.iter()
            .any(|ev| ev.state == PendingState::Queued && !ev.cancelled_discard)
    })
}

/// A receiving thread can inspect only the exact frame still held for it.
/// Reassignment, release and teardown revoke this permission.
pub(crate) fn holds_frame(tid: u32, w: &Arc<window::Window>, frame: &Arc<PointerFrame>) -> bool {
    if input::queue_attached(tid) {
        return false;
    }
    let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
    st.pending.get(&tid).is_some_and(|q| {
        q.iter().any(|ev| {
            !ev.cancelled_discard
                && ev.undelegate_override.is_none()
                && Arc::ptr_eq(&ev.frame, frame)
                && ev.weak.as_ptr() == Arc::as_ptr(w)
        })
    })
}

/// Clears any per-window regular delegation and discards pending delegated
/// events for `hwnd` on window teardown (`user32::window::free_window`).
pub(crate) fn on_window_destroyed(hwnd: usize) {
    let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = st.reg_windows.remove(&hwnd) {
        let _ = st.dec_reg_receiver(entry.receiver_tid);
    }
    let mut empty_tids = Vec::new();
    for (&recv_tid, q) in st.pending.iter_mut() {
        q.retain_mut(|ev| {
            if ev.hwnd != hwnd {
                return true;
            }
            if ev.state == PendingState::InCallback {
                ev.cancelled_discard = true;
                true
            } else {
                false
            }
        });
        if q.is_empty() {
            empty_tids.push(recv_tid);
        }
    }
    for recv_tid in empty_tids {
        st.pending.remove(&recv_tid);
    }
    st.sync_queued_atomic();
}

/// Retires all delegation registrations and pending events associated with
/// `tid` on queue teardown (`user32::message::detach_queue`).
pub(crate) fn on_thread_exit(tid: u32) {
    if tid == 0 {
        return;
    }
    let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());

    // 1. Remove any regular window delegations where `tid` is owner or receiver.
    let doomed_windows: Vec<(usize, u32)> = st
        .reg_windows
        .iter()
        .filter_map(|(&hwnd, entry)| {
            (entry.owner_tid == tid || entry.receiver_tid == tid)
                .then_some((hwnd, entry.receiver_tid))
        })
        .collect();
    for (hwnd, recv_tid) in doomed_windows {
        st.reg_windows.remove(&hwnd);
        if recv_tid != tid {
            let _ = st.dec_reg_receiver(recv_tid);
        }
    }
    st.reg_receivers.remove(&tid);

    // 2. Remove any ShellHandwriting delegations where `tid` is source or receiver.
    if let Some(receiver) = st.sh_sources.remove(&tid) {
        if !st.sh_sources.values().any(|&id| id == receiver) {
            st.sh_receivers.remove(&receiver);
        }
    }
    st.sh_sources.retain(|_, &mut recv| recv != tid);
    st.sh_receivers.remove(&tid);

    // 3. Drop pending events queued on `tid` (as receiver).
    st.pending.remove(&tid);

    // 4. Drop or mark-discard pending events owned by `tid` on other receivers.
    let mut empty_tids = Vec::new();
    for (&recv_tid, q) in st.pending.iter_mut() {
        q.retain_mut(|ev| {
            if ev.owner_tid != tid {
                return true;
            }
            if ev.state == PendingState::InCallback {
                ev.cancelled_discard = true;
                true
            } else {
                false
            }
        });
        if q.is_empty() {
            empty_tids.push(recv_tid);
        }
    }
    for recv_tid in empty_tids {
        st.pending.remove(&recv_tid);
    }
    st.sync_queued_atomic();
}

/// Attempts to intercept a live guest-injected touch/pen `WM_POINTER*` frame
/// from `user32::message::Queue::post_pointer_frame`.
///
/// Only intercept a frame when the receiver can accept the entire batch.
pub(crate) fn intercept_pointer_frame(
    owner_tid: u32,
    events: &[MSG],
    frame: &Arc<PointerFrame>,
    source: [u32; 2],
) -> bool {
    if events.is_empty()
        || !is_guest_touch_or_pen_source(source)
        || !events.iter().all(|m| is_pointer_msg(m.message))
    {
        return false;
    }
    let hwnd = events[0].hwnd;
    if hwnd == 0 || !events.iter().all(|m| m.hwnd == hwnd) {
        return false;
    }

    // Snapshot candidate route under leaf lock (ShellHandwriting has priority
    // over regular per-window delegation, matching `EditionGetInputDelegate` 0x1f5400).
    let route = {
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(&sh_recv) = st.sh_sources.get(&owner_tid) {
            st.sh_receivers.contains_key(&sh_recv).then_some((
                DelegateKind::ShellHandwriting,
                sh_recv,
                None,
            ))
        } else if let Some(entry) = st.reg_windows.get(&hwnd) {
            (entry.owner_tid == owner_tid
                && (entry.flags & DELEGATE_SUPPORTED_FLAGS) != 0
                && st.reg_receivers.contains_key(&entry.receiver_tid))
            .then_some((
                DelegateKind::Regular,
                entry.receiver_tid,
                Some(entry.weak.clone()),
            ))
        } else {
            None
        }
    };

    let Some((kind, receiver_tid, reg_weak)) = route else {
        return false;
    };

    // Revalidate window, owner, and receiver invariants outside DELEGATION lock.
    let Some(live_win) = window::get(hwnd) else {
        on_window_destroyed(hwnd);
        return false;
    };
    if live_win.tid != owner_tid || live_win.data().destroying {
        if let Some(ref weak) = reg_weak {
            prune_stale_window_entry(hwnd, weak, receiver_tid);
        }
        return false;
    }
    if let Some(ref weak) = reg_weak {
        if weak
            .upgrade()
            .map_or(true, |expected| !Arc::ptr_eq(&expected, &live_win))
        {
            prune_stale_window_entry(hwnd, weak, receiver_tid);
            return false;
        }
    }

    let Some(receiver_queue) = (unsafe { receiver_valid_live(owner_tid, receiver_tid) }) else {
        return false;
    };

    let win_weak = Arc::downgrade(&live_win);
    {
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        // Re-verify active route & no-chain invariant under lock before enqueuing.
        let still_active = match kind {
            DelegateKind::ShellHandwriting => {
                st.sh_sources.get(&owner_tid) == Some(&receiver_tid)
                    && st.sh_receivers.contains_key(&receiver_tid)
                    && !st.is_any_receiver(owner_tid)
                    && !st.sh_sources.contains_key(&receiver_tid)
            }
            DelegateKind::Regular => {
                st.reg_windows.get(&hwnd).is_some_and(|e| {
                    e.owner_tid == owner_tid
                        && e.receiver_tid == receiver_tid
                        && (e.flags & DELEGATE_SUPPORTED_FLAGS) != 0
                        && e.weak.ptr_eq(&win_weak)
                }) && st.reg_receivers.contains_key(&receiver_tid)
                    && !st.is_any_receiver(owner_tid)
                    && !st.is_any_source(receiver_tid)
            }
        };
        if !still_active || !receiver_queue.has_owner() {
            return false;
        }

        // Never split a frame at the queue limit. The original owner can
        // still process it when delegation cannot reserve the entire batch.
        let cur_len = st.pending.get(&receiver_tid).map_or(0, VecDeque::len);
        if events.len() > MAX_PENDING_PER_RECEIVER.saturating_sub(cur_len)
            || events.len() > MAX_PENDING_TOTAL.saturating_sub(st.pending_total)
        {
            return false;
        }
        let q = st.pending.entry(receiver_tid).or_default();
        if q.try_reserve(events.len()).is_err() {
            return false;
        }
        for &msg in events {
            q.push_back(PendingEvent {
                id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                kind,
                hwnd,
                weak: win_weak.clone(),
                owner_tid,
                msg,
                frame: Arc::clone(frame),
                source,
                state: PendingState::Queued,
                cancelled_discard: false,
                undelegate_override: None,
            });
        }
        st.sync_queued_atomic();
    }

    receiver_queue.wake_delegated_input();
    true
}

/// Redispatches a single `PendingEvent` after `ACTION_REASSIGN (1)` outside
/// `DELEGATION` lock:
/// - `ShellHandwriting` checks if `hwnd` also has an active regular delegate
///   (`win32kfull.sys` `0x5e01d`), forwarding there if valid, else directly to
///   the live owner window's queue.
/// - `Regular` posts directly to the live owner window's queue without
///   re-entering delegation.
unsafe fn redispatch_event(ev: PendingEvent) {
    if ev.cancelled_discard {
        return;
    }
    let Some(live_win) = resolve_live_window(ev.hwnd, &ev.weak, ev.owner_tid) else {
        return;
    };

    if ev.kind == DelegateKind::ShellHandwriting {
        // Retail `0x5e01d`: if the window ALSO has an active regular delegate,
        // ShellHandwriting Reassign forwards to the regular delegate receiver.
        let reg_route = {
            let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
            st.reg_windows.get(&ev.hwnd).and_then(|e| {
                (e.owner_tid == ev.owner_tid
                    && (e.flags & DELEGATE_SUPPORTED_FLAGS) != 0
                    && st.reg_receivers.contains_key(&e.receiver_tid))
                .then_some((e.receiver_tid, e.weak.clone()))
            })
        };
        if let Some((reg_recv, reg_weak)) = reg_route {
            if reg_weak.ptr_eq(&ev.weak) {
                if let Some(recv_queue) = receiver_valid_live(ev.owner_tid, reg_recv) {
                    {
                        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
                        let still_ok = st.reg_windows.get(&ev.hwnd).is_some_and(|e| {
                            e.receiver_tid == reg_recv
                                && e.owner_tid == ev.owner_tid
                                && (e.flags & DELEGATE_SUPPORTED_FLAGS) != 0
                                && e.weak.ptr_eq(&ev.weak)
                        }) && st.reg_receivers.contains_key(&reg_recv);
                        if still_ok && recv_queue.has_owner() {
                            let cur_len = st.pending.get(&reg_recv).map_or(0, VecDeque::len);
                            if cur_len < MAX_PENDING_PER_RECEIVER
                                && st.pending_total < MAX_PENDING_TOTAL
                            {
                                let q = st.pending.entry(reg_recv).or_default();
                                if q.try_reserve(1).is_ok() {
                                    q.push_back(PendingEvent {
                                        id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                                        kind: DelegateKind::Regular,
                                        hwnd: ev.hwnd,
                                        weak: ev.weak,
                                        owner_tid: ev.owner_tid,
                                        msg: ev.msg,
                                        frame: ev.frame,
                                        source: ev.source,
                                        state: PendingState::Queued,
                                        cancelled_discard: false,
                                        undelegate_override: None,
                                    });
                                    st.sync_queued_atomic();
                                    drop(st);
                                    recv_queue.wake_delegated_input();
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(owner_queue) = message::queue_of(live_win.tid) {
        owner_queue.post_delegated_pointer(ev.msg, ev.frame);
    }
}

/// Executes retail `PointerDelegateGetClient` + `_DelegateCapturePointers`
/// (`win32kfull.sys` `0x13b610` / `0x13aa38`) for one `(pointer_id, down_frame_id)`
/// pair. The queue lock serializes removal and discard. Its two leaf
/// locks, DELEGATION and CAPTURE, are never held together.
fn delegate_capture_one(
    caller_tid: Option<u32>,
    pointer_id: u16,
    down_frame_id: u32,
) {
    let Some(cand) =
        message::peek_delegate_capture_candidate(pointer_id, down_frame_id, caller_tid)
    else {
        return;
    };
    if resolve_live_window(cand.hwnd, &cand.weak, cand.owner_tid).is_none() {
        return;
    }
    let Some(queue) = message::queue_of(cand.owner_tid).filter(|q| q.has_owner()) else {
        return;
    };
    if caller_tid.is_some_and(|tid| input::queue_attached(tid) || !misc::same_desktop(cand.owner_tid, tid)) {
        return;
    }
    queue.capture_delegated_pointer(pointer_id, down_frame_id, &cand, || {
        // An implicit release belongs to a previously admitted event,
        // including events drained by UndelegateInput after revocation.
        let Some(tid) = caller_tid else { return true };
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        st.reg_windows.get(&cand.hwnd).is_some_and(|reg| {
            reg.receiver_tid == tid && reg.owner_tid == cand.owner_tid
                && reg.weak.ptr_eq(&cand.weak) && reg.flags & QS_POINTER != 0
        })
    });
}

/// Retail `DelegateReleasePointerMessage` (`win32kfull.sys` `0x1f294c`) ->
/// `CTouchProcessor::DelegateImplictCaptureAndReleaseIfNeeded` (`win32kbase.sys` `0x16de30`):
/// releasing `WM_POINTERUP` under regular delegation implicitly captures the
/// contact unless explicit capture already claimed it.
fn release_delegated_event(ev: PendingEvent) {
    if ev.kind != DelegateKind::Regular
        || ev.cancelled_discard
        || ev.msg.message != WM_POINTERUP
    {
        return;
    }
    let pid = (ev.msg.wparam & 0xffff) as u16;
    if pid == 0 {
        return;
    }
    let down_frame_id = ev.frame.down_frame_id(u32::from(pid));
    if down_frame_id == 0 {
        return;
    }
    delegate_capture_one(None, pid, down_frame_id);
}

/// Drains and handles the FIFO prefix of pending delegated events on
/// `receiver_tid` matching `needle` (stopping before any `InCallback` boundary),
/// mirroring retail `0x1e7cac`/`0x1e7bc0` and `0x235b10`/`0x235a1c`.
unsafe fn handle_pending_prefix(
    receiver_tid: u32,
    kind: DelegateKind,
    action: u32,
    needle: &MSG,
) -> bool {
    let drained: Vec<PendingEvent> = {
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        let Some(q) = st.pending.get_mut(&receiver_tid) else {
            return false;
        };

        let mut found_stop: Option<usize> = None;
        for (idx, ev) in q.iter().enumerate() {
            if ev.kind != kind || ev.cancelled_discard {
                continue;
            }
            if msg_matches(&ev.msg, needle) {
                found_stop = Some(if ev.state == PendingState::InCallback {
                    idx
                } else {
                    idx + 1
                });
                break;
            }
            if ev.state == PendingState::InCallback {
                break;
            }
        }
        let Some(stop_idx) = found_stop else {
            return false;
        };

        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut new_q = VecDeque::with_capacity(q.len());
        while let Some(ev) = q.pop_front() {
            if idx < stop_idx
                && ev.kind == kind
                && !ev.cancelled_discard
                && ev.state != PendingState::InCallback
            {
                out.push(ev);
            } else {
                new_q.push_back(ev);
            }
            idx += 1;
        }
        *q = new_q;
        st.prune_empty_queue(receiver_tid);
        st.sync_queued_atomic();
        out
    };

    if action == ACTION_REASSIGN {
        for ev in drained {
            redispatch_event(ev);
        }
    } else if action == ACTION_RELEASE {
        for ev in drained {
            release_delegated_event(ev);
        }
    }
    true
}

/// Pumps at most one `Queued` delegated `WM_POINTER*` message on the calling
/// receiver thread (`tid`), called by `user32::message::retrieve` only when
/// `f.kinds & QS_POINTER != 0`.
pub(crate) unsafe fn pump_delegated_input(
    tid: u32,
    filter_hwnd: usize,
    min: u32,
    max: u32,
    remove: bool,
) -> PumpAction {
    if tid == 0 || QUEUED_DELEGATED_TOTAL.load(Ordering::Acquire) == 0 {
        return PumpAction::None;
    }

    // 1. Snapshot `Queued` candidate metadata under leaf lock so `filter_hwnd_ok`
    //    (which may call `window::is_child_of`) runs completely lock-free.
    let candidates: Vec<(u64, usize, u32)> = {
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        let Some(q) = st.pending.get(&tid) else {
            return PumpAction::None;
        };
        q.iter()
            .filter(|ev| ev.state == PendingState::Queued && !ev.cancelled_discard)
            .map(|ev| (ev.id, ev.hwnd, ev.msg.message))
            .collect()
    };

    let matched_id = candidates
        .into_iter()
        .find(|&(_, hwnd, msg_id)| {
            filter_msg_ok(msg_id, min, max) && filter_hwnd_ok(hwnd, filter_hwnd)
        })
        .map(|(id, _, _)| id);

    let Some(target_id) = matched_id else {
        return PumpAction::None;
    };

    // The receiver can join an input group after admission. Return queued
    // input to its original route rather than exposing it to the joined queue.
    if input::queue_attached(tid) {
        let event = {
            let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
            let event = st.pending.get_mut(&tid).and_then(|q| {
                let pos = q
                    .iter()
                    .position(|ev| ev.id == target_id && ev.state == PendingState::Queued)?;
                q.remove(pos)
            });
            st.prune_empty_queue(tid);
            st.sync_queued_atomic();
            event
        };
        if let Some(event) = event {
            redispatch_event(event);
        }
        return PumpAction::Handled;
    }

    // 2. Claim or peek the matched entry under leaf lock.
    enum Claim {
        Deliver {
            msg: MSG,
            frame: Arc<PointerFrame>,
            source: [u32; 2],
        },
        Invoke {
            id: u64,
            callback: usize,
            context: usize,
            msg: MSG,
            frame: Arc<PointerFrame>,
        },
    }

    let claim = {
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        let mut reg_cb = st.reg_receivers.get(&tid).copied();
        let sh_cb = st.sh_receivers.get(&tid).copied();
        let Some(q) = st.pending.get_mut(&tid) else {
            return PumpAction::None;
        };
        let Some(ev) = q.iter_mut().find(|ev| {
            ev.id == target_id && ev.state == PendingState::Queued && !ev.cancelled_discard
        }) else {
            return PumpAction::None;
        };

        let claim = if !remove {
            // Retail `0x75beb`: `PM_NOREMOVE` returns the peeked delegated MSG
            // without invoking the callback and leaves it `Queued`.
            Claim::Deliver {
                msg: ev.msg,
                frame: ev.frame.clone(),
                source: ev.source,
            }
        } else {
            let (cb, ctx) = match ev.kind {
                DelegateKind::ShellHandwriting => sh_cb.map_or((0, 0), |r| (r.callback, r.context)),
                DelegateKind::Regular => reg_cb.take().map_or((0, 0), |r| (r.callback, r.context)),
            };
            if cb == 0 {
                // Retail `0x75cff`: NULL callback delivers the message directly
                // from `PeekMessage`/`GetMessage` and retains it as `Deferred`
                // so the receiver can call `NtUserHandleDelegatedInput`.
                ev.state = PendingState::Deferred;
                Claim::Deliver {
                    msg: ev.msg,
                    frame: ev.frame.clone(),
                    source: ev.source,
                }
            } else {
                let depth = CALLBACK_DEPTH.with(Cell::get);
                if depth >= MAX_CALLBACK_DEPTH {
                    log::warn!(
                        "win32u::delegate316: callback reentrancy depth limit ({MAX_CALLBACK_DEPTH}) reached on tid={tid}"
                    );
                    return PumpAction::None;
                }
                ev.state = PendingState::InCallback;
                Claim::Invoke {
                    id: ev.id,
                    callback: cb,
                    context: ctx,
                    msg: ev.msg,
                    frame: ev.frame.clone(),
                }
            }
        };
        if remove {
            st.sync_queued_atomic();
        }
        claim
    };

    match claim {
        Claim::Deliver { msg, frame, source } => PumpAction::Deliver { msg, frame, source },
        Claim::Invoke {
            id,
            callback,
            context,
            msg,
            frame,
        } => {
            let prev_depth = CALLBACK_DEPTH.with(|d| {
                let cur = d.get();
                d.set(cur + 1);
                cur
            });
            let _depth_guard = DepthGuard(prev_depth);

            let action = message::with_delegate_frame(frame, || {
                dispatch_delegate_callback(callback, &msg, context)
            });

            // Finalize the `InCallback` entry cleanly, respecting any reentrant
            // undelegate or window/thread destruction that occurred mid-callback.
            enum FinalizeAction {
                None,
                Redispatch(PendingEvent),
                Release(PendingEvent),
            }
            let finalize = {
                let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
                let mut out = FinalizeAction::None;
                if let Some(q) = st.pending.get_mut(&tid) {
                    if let Some(pos) = q.iter().position(|ev| ev.id == id) {
                        let cancelled = q[pos].cancelled_discard;
                        let override_act = q[pos].undelegate_override;
                        let effective = if cancelled {
                            ACTION_RELEASE
                        } else if let Some(ov) = override_act {
                            ov
                        } else {
                            action
                        };
                        match effective {
                            ACTION_REASSIGN => {
                                if let Some(ev) = q.remove(pos) {
                                    out = FinalizeAction::Redispatch(ev);
                                }
                            }
                            ACTION_RELEASE => {
                                if let Some(ev) = q.remove(pos) {
                                    if !cancelled {
                                        out = FinalizeAction::Release(ev);
                                    }
                                }
                            }
                            _ => {
                                // Retail `0x60bcb`: `ACTION_RETAIN (3)` (or any
                                // unrecognized action) leaves the event `Deferred`.
                                q[pos].state = PendingState::Deferred;
                            }
                        }
                    }
                }
                st.prune_empty_queue(tid);
                st.sync_queued_atomic();
                out
            };

            match finalize {
                FinalizeAction::None => {}
                FinalizeAction::Redispatch(ev) => redispatch_event(ev),
                FinalizeAction::Release(ev) => release_delegated_event(ev),
            }
            PumpAction::Handled
        }
    }
}

/// Registers per-window pointer input delegation from `hwnd`'s owning thread to
/// `target_tid` (or calling thread when `0`), invoking `callback(&msg, context)`
/// on the receiver thread during `PeekMessage`/`GetMessage`
/// (`win32kfull.sys` `0x212770`).
pub unsafe extern "win64" fn NtUserDelegateInput(
    target_tid: u32,
    callback: usize,
    context: usize,
    hwnd: HWND,
    flags: u32,
) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    if flags == 0 || (flags & !DELEGATE_VALID_FLAGS) != 0 {
        return fail(e::INVALID_PARAMETER);
    }

    let receiver_tid = if target_tid == 0 {
        message::current_queue().tid
    } else {
        if !is_live_gui_thread(target_tid) {
            return fail(e::INVALID_PARAMETER);
        }
        target_tid
    };

    if w.data().destroying {
        return fail(e::INVALID_PARAMETER);
    }
    if !misc::station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    let self_weak = Arc::downgrade(&w);
    let owner_tid = w.tid;

    // Re-check any existing registration on `hwnd` (pruning stale handles/dead
    // receivers outside lock) so duplicate error precedence matches retail `0x212841`.
    loop {
        let existing = {
            let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
            st.reg_windows.get(&w.hwnd).cloned()
        };
        if let Some(ref cur) = existing {
            let stale_win = !cur.weak.ptr_eq(&self_weak);
            let stale_recv = !is_live_gui_thread(cur.receiver_tid);
            if stale_win || stale_recv {
                prune_stale_window_entry(w.hwnd, &cur.weak, cur.receiver_tid);
                continue;
            }
        }
        break;
    }

    let receiver_attached = input::queue_attached(receiver_tid);
    let desktops_match = misc::same_desktop(owner_tid, receiver_tid);
    let cb_ok = callback == 0 || is_valid_delegate_callback(callback);

    let Some(receiver) = message::queue_of(receiver_tid) else {
        return fail(e::INVALID_PARAMETER);
    };
    window::with_live_window(w.hwnd, |live| {
        if !std::ptr::eq(live, Arc::as_ptr(&w)) || live.data().destroying {
            return fail(e::INVALID_WINDOW_HANDLE);
        }
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        if !receiver.has_owner() {
            return fail(e::INVALID_PARAMETER);
        }
        if let Some(cur) = st.reg_windows.get(&w.hwnd) {
            let same_dup = context == 0
                && cur.receiver_tid == receiver_tid
                && cur.flags == flags
                && st
                    .reg_receivers
                    .get(&receiver_tid)
                    .is_some_and(|r| r.callback == callback && r.context == 0);
            drop(st);
            return fail(if same_dup {
                ERROR_ALREADY_REGISTERED
            } else {
                err::ERROR_ACCESS_DENIED
            });
        }

        if owner_tid == receiver_tid || receiver_attached || !desktops_match {
            drop(st);
            return fail(err::ERROR_ACCESS_DENIED);
        }

        // No delegation chains (owner cannot be a receiver; receiver cannot be a
        // source or a ShellHandwriting receiver).
        if st.is_any_receiver(owner_tid)
            || st.is_any_source(receiver_tid)
            || st.sh_receivers.contains_key(&receiver_tid)
        {
            drop(st);
            return fail(err::ERROR_ACCESS_DENIED);
        }

        // Mouse-delegation bits (`QS_MOUSEMOVE` / `QS_MOUSEBUTTON`) are explicitly
        // unsupported: delegation is restricted to live guest-injected touch/pen
        // `WM_POINTER*` messages (`QS_POINTER`).
        if (flags & !DELEGATE_SUPPORTED_FLAGS) != 0 {
            drop(st);
            return fail(err::ERROR_NOT_SUPPORTED);
        }

        if !cb_ok {
            drop(st);
            return fail(e::INVALID_PARAMETER);
        }

        if st.reg_windows.len() >= MAX_DELEGATED_WINDOWS
            || st.reg_windows.try_reserve(1).is_err()
            || st.reg_receivers.try_reserve(1).is_err()
        {
            drop(st);
            return fail(err::ERROR_OUTOFMEMORY);
        }

        st.reg_windows.insert(
            w.hwnd,
            WindowDelegation {
                weak: self_weak,
                owner_tid,
                receiver_tid,
                flags,
            },
        );
        let rec = st
            .reg_receivers
            .entry(receiver_tid)
            .or_insert(RegularReceiver {
                callback,
                context,
                count: 0,
            });
        rec.callback = callback;
        rec.context = context;
        rec.count += 1;
        TRUE
    })
    .unwrap_or_else(|| fail(e::INVALID_WINDOW_HANDLE))
}

/// Handles deferred delegated `WM_POINTER*` input on the calling regular
/// delegation receiver thread (`win32kfull.sys` `0x1e7af0`).
pub unsafe extern "win64" fn NtUserHandleDelegatedInput(msg: *const MSG, action: u32) -> BOOL {
    handle_delegated_input(DelegateKind::Regular, msg, action)
}

unsafe fn handle_delegated_input(kind: DelegateKind, msg: *const MSG, action: u32) -> BOOL {
    use crate::kernel32::memory;
    if !matches!(action, ACTION_REASSIGN | ACTION_RELEASE | ACTION_RETAIN) {
        return fail(e::INVALID_PARAMETER);
    }
    let tid = teb::thread_id();
    let is_receiver = {
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        match kind {
            DelegateKind::Regular => st.reg_receivers.contains_key(&tid),
            DelegateKind::ShellHandwriting => st.sh_receivers.contains_key(&tid),
        }
    };
    if !is_receiver {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    // Retail `0x1e7b2c`: `action == 3` (`Retain`) succeeds immediately without
    // probing `msg`.
    if action == ACTION_RETAIN {
        return TRUE;
    }
    let mut raw = [0; size_of::<MSG>()];
    if !memory::guest_io_accessible(msg as usize, raw.len(), false)
        || memory::read_guest_io_bytes(msg.cast(), &mut raw).is_err()
    {
        return fail(e::INVALID_PARAMETER);
    }
    let copied = raw.as_ptr().cast::<MSG>().read_unaligned();
    if handle_pending_prefix(tid, kind, action, &copied) {
        TRUE
    } else {
        fail(e::INVALID_PARAMETER)
    }
}

/// Removes per-window input delegation on `hwnd` and redispatches (`1`) or
/// discards (`2`) pending delegated events (`win32kfull.sys` `0x1e7a10`).
pub unsafe extern "win64" fn NtUserUndelegateInput(hwnd: HWND, action: u32) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    let drained: Vec<PendingEvent> = {
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        let valid_receiver = st
            .reg_windows
            .get(&w.hwnd)
            .filter(|e| e.weak.upgrade().is_some_and(|live| Arc::ptr_eq(&live, &w)))
            .map(|e| e.receiver_tid);
        let Some(receiver_tid) = valid_receiver else {
            drop(st);
            return fail(e::INVALID_PARAMETER);
        };
        if !matches!(action, ACTION_REASSIGN | ACTION_RELEASE) {
            drop(st);
            return fail(e::INVALID_PARAMETER);
        }
        st.reg_windows.remove(&w.hwnd);
        let receiver_cleared = st.dec_reg_receiver(receiver_tid);
        let mut out = Vec::new();
        if let Some(q) = st.pending.get_mut(&receiver_tid) {
            let mut new_q = VecDeque::with_capacity(q.len());
            while let Some(mut ev) = q.pop_front() {
                let matches_scope =
                    ev.kind == DelegateKind::Regular && (ev.hwnd == w.hwnd || receiver_cleared);
                if matches_scope {
                    if ev.state == PendingState::InCallback {
                        ev.undelegate_override = Some(action);
                        new_q.push_back(ev);
                    } else {
                        if !ev.cancelled_discard {
                            out.push(ev);
                        }
                    }
                } else {
                    new_q.push_back(ev);
                }
            }
            *q = new_q;
        }
        st.prune_empty_queue(receiver_tid);
        st.sync_queued_atomic();
        out
    };

    if action == ACTION_REASSIGN {
        for ev in drained {
            redispatch_event(ev);
        }
    } else if action == ACTION_RELEASE {
        for ev in drained {
            release_delegated_event(ev);
        }
    }
    TRUE
}

/// Captures active delegated pointer contacts on behalf of the calling regular
/// input delegation receiver thread (`win32kfull.sys` `0x13a4a0` ->
/// `DelegateCapturePointersMitOn` `0x13a7a4`, also `user32.dll` ordinal `#2516`).
pub unsafe extern "win64" fn NtUserDelegateCapturePointers(
    count: u32,
    pointer_ids: *const u32,
    down_frame_ids: *const u32,
) -> BOOL {
    use crate::kernel32::memory;

    // 1. Caller gate (`0x13a80b`): regular per-window delegation receiver ONLY
    //    (`TIF2_INPUTDELEGATIONRECEIVER` bit 13; NOT ShellHandwriting bit 37).
    let caller_tid = teb::thread_id();
    let is_reg_receiver = {
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        st.reg_receivers.contains_key(&caller_tid)
    };
    if !is_reg_receiver {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    // 2. Parameter & aliasing checks (`0x13a81e..0x13a835`).
    if count == 0
        || pointer_ids.is_null()
        || down_frame_ids.is_null()
        || pointer_ids == down_frame_ids
    {
        return fail(e::INVALID_PARAMETER);
    }

    // 3. Retail ProbeForRead alignment & user-address-range check (`0x13a858..0x13a8b8`,
    //    4-byte alignment on native Win64). Faults abort and return FALSE.
    let Some(byte_len) = (count as usize).checked_mul(size_of::<u32>()) else {
        return FALSE;
    };
    let pid_addr = pointer_ids as usize;
    let frame_addr = down_frame_ids as usize;
    if (pid_addr & 3) != 0
        || (frame_addr & 3) != 0
        || pid_addr
            .checked_add(byte_len)
            .map_or(true, |end| end > isize::MAX as usize)
        || frame_addr
            .checked_add(byte_len)
            .map_or(true, |end| end > isize::MAX as usize)
    {
        return FALSE;
    }

    // 4. Retail `sizeof(tagDELEGATEPOINTERMAP) == 0x80` allocation bounds (`0x13a8ba..0x13a8df`).
    let alloc_bytes = (count as u64) << 7;
    if alloc_bytes > u32::MAX as u64 {
        return fail(e::INVALID_PARAMETER);
    }
    if alloc_bytes >= DELEGATE_CAPTURE_MAX_ALLOC_BYTES {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }

    // 5. Fallible copy & readability probe (`ValidateDelegatePointerList` SEH reads).
    let mut raw_pids: Vec<u8> = Vec::new();
    let mut raw_frames: Vec<u8> = Vec::new();
    if raw_pids.try_reserve_exact(byte_len).is_err()
        || raw_frames.try_reserve_exact(byte_len).is_err()
    {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    raw_pids.resize(byte_len, 0);
    raw_frames.resize(byte_len, 0);

    if !memory::guest_io_accessible(pid_addr, byte_len, false)
        || !memory::guest_io_accessible(frame_addr, byte_len, false)
        || memory::read_guest_io_bytes(pointer_ids.cast(), &mut raw_pids).is_err()
        || memory::read_guest_io_bytes(down_frame_ids.cast(), &mut raw_frames).is_err()
    {
        return fail(e::INVALID_PARAMETER);
    }

    // 6. Pre-validate all elements before committing so a later invalid element
    //    never leaves partial capture side effects.
    let n = count as usize;
    let mut pairs: Vec<(u16, u32)> = Vec::new();
    if pairs.try_reserve_exact(n).is_err() {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    for i in 0..n {
        let off = i * 4;
        let pid = u32::from_le_bytes(raw_pids[off..off + 4].try_into().unwrap());
        let down_frame_id = u32::from_le_bytes(raw_frames[off..off + 4].try_into().unwrap());
        if pid == 0 || (pid >> 16) != 0 || down_frame_id == 0 {
            return fail(e::INVALID_PARAMETER);
        }
        pairs.push((pid as u16, down_frame_id));
    }

    // 7. Resolve and capture each live non-self contact; non-matching or already-
    //    captured entries are skipped without failing the call.
    for (pid, down_frame_id) in pairs {
        delegate_capture_one(Some(caller_tid), pid, down_frame_id);
    }
    TRUE
}

/// Registers ShellHandwriting thread-level pointer delegation from the calling
/// thread to `target_tid` (`win32kfull.sys` `0x2a7860`).
pub unsafe extern "win64" fn NtUserShellHandwritingDelegateInput(
    target_tid: u32,
    callback: usize,
    context: usize,
) -> BOOL {
    if target_tid == 0 || !is_live_gui_thread(target_tid) {
        return fail(e::INVALID_PARAMETER);
    }
    let caller_tid = message::current_queue().tid;
    if caller_tid == 0 || caller_tid == target_tid {
        return fail(e::INVALID_PARAMETER);
    }

    {
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        if st.sh_sources.get(&caller_tid) == Some(&target_tid)
            && st
                .sh_receivers
                .get(&target_tid)
                .is_some_and(|r| r.callback == callback && r.context == context)
        {
            drop(st);
            return fail(ERROR_ALREADY_REGISTERED);
        }
    }

    if !misc::station::on_interactive_station()
        || input::queue_attached(target_tid)
        || !misc::same_desktop(caller_tid, target_tid)
    {
        return fail(e::INVALID_PARAMETER);
    }

    let cb_ok = callback == 0 || is_valid_delegate_callback(callback);

    let Some(receiver) = message::queue_of(target_tid) else {
        return fail(e::INVALID_PARAMETER);
    };
    let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
    if !receiver.has_owner() {
        return fail(e::INVALID_PARAMETER);
    }
    if st.sh_sources.get(&caller_tid) == Some(&target_tid)
        && st
            .sh_receivers
            .get(&target_tid)
            .is_some_and(|r| r.callback == callback && r.context == context)
    {
        drop(st);
        return fail(ERROR_ALREADY_REGISTERED);
    }

    // Retail `0x2a791f..0x2a793a`: no chains and no conflict with regular receiver.
    if st.is_any_receiver(caller_tid)
        || st.reg_receivers.contains_key(&target_tid)
        || st.is_any_source(target_tid)
        || st.sh_sources.contains_key(&caller_tid)
    {
        drop(st);
        return fail(err::ERROR_ACCESS_DENIED);
    }

    if !cb_ok {
        drop(st);
        return fail(e::INVALID_PARAMETER);
    }

    if st.sh_sources.len() >= MAX_SH_SOURCES
        || st.sh_sources.try_reserve(1).is_err()
        || st.sh_receivers.try_reserve(1).is_err()
    {
        drop(st);
        return fail(err::ERROR_OUTOFMEMORY);
    }

    st.sh_sources.insert(caller_tid, target_tid);
    st.sh_receivers
        .insert(target_tid, ShellHandwritingReceiver { callback, context });
    TRUE
}

/// Handles deferred ShellHandwriting delegated `WM_POINTER*` input on the
/// calling ShellHandwriting receiver thread (`win32kfull.sys` `0x235940`).
pub unsafe extern "win64" fn NtUserShellHandwritingHandleDelegatedInput(
    msg: *const MSG,
    action: u32,
) -> BOOL {
    handle_delegated_input(DelegateKind::ShellHandwriting, msg, action)
}

/// Removes ShellHandwriting input delegation targeting `receiver_tid` and
/// redispatches (`1`) or discards (`2`) pending events (`win32kfull.sys` `0x235860`).
pub unsafe extern "win64" fn NtUserShellHandwritingUndelegateInput(
    receiver_tid: u32,
    action: u32,
) -> BOOL {
    if receiver_tid == 0 || !is_live_gui_thread(receiver_tid) {
        return fail(e::INVALID_PARAMETER);
    }
    let drained: Vec<PendingEvent> = {
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        if !st.sh_receivers.contains_key(&receiver_tid)
            || !matches!(action, ACTION_REASSIGN | ACTION_RELEASE)
        {
            drop(st);
            return fail(e::INVALID_PARAMETER);
        }
        st.sh_sources.retain(|_, &mut recv| recv != receiver_tid);
        st.sh_receivers.remove(&receiver_tid);
        let mut out = Vec::new();
        if let Some(q) = st.pending.get_mut(&receiver_tid) {
            let mut new_q = VecDeque::with_capacity(q.len());
            while let Some(mut ev) = q.pop_front() {
                if ev.kind == DelegateKind::ShellHandwriting {
                    if ev.state == PendingState::InCallback {
                        ev.undelegate_override = Some(action);
                        new_q.push_back(ev);
                    } else {
                        if !ev.cancelled_discard {
                            out.push(ev);
                        }
                    }
                } else {
                    new_q.push_back(ev);
                }
            }
            *q = new_q;
        }
        st.prune_empty_queue(receiver_tid);
        st.sync_queued_atomic();
        out
    };

    if action == ACTION_REASSIGN {
        for ev in drained {
            redispatch_event(ev);
        }
    }
    TRUE
}

// Helpers below all `pub unsafe extern "win64" fn` exports because
// `win32-rt/build.rs` stops scanning at the first `#[cfg(test)]` token.

/// Returns `true` when `w` currently has an active regular per-window input
/// delegation (`pwnd+0x104 != 0`, checked by retail
/// `win32kfull!NtUserRegisterEdgy` `0x15e440`). Prunes stale entries whose
/// window or receiver thread has exited. Never call while holding `DELEGATION`
/// or `window::table()`.
pub(crate) fn is_window_delegated(w: &Arc<window::Window>) -> bool {
    let entry = {
        let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        st.reg_windows.get(&w.hwnd).cloned()
    };
    let Some(cur) = entry else {
        return false;
    };
    let same_win = cur.weak.upgrade().is_some_and(|live| Arc::ptr_eq(&live, w));
    if !same_win || !is_live_gui_thread(cur.receiver_tid) {
        prune_stale_window_entry(w.hwnd, &cur.weak, cur.receiver_tid);
        return false;
    }
    cur.flags != 0
}

/// Strict leaf-lock recheck safe to call inside `window::with_live_window`:
/// returns `true` when `DELEGATION` currently records an active regular
/// delegation entry bound to the exact live `Window` instance `w`.
pub(crate) fn has_active_delegation_entry(w: &window::Window) -> bool {
    let st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
    st.reg_windows.get(&w.hwnd).is_some_and(|cur| {
        cur.flags != 0 && cur.weak.as_ptr() == (w as *const window::Window)
    })
}

fn is_valid_delegate_callback(cb: usize) -> bool {
    if cb == 0 {
        return true;
    }
    if crate::has_guest_dispatcher() {
        return is_validated_guest_wndproc_target(cb);
    }
    #[cfg(test)]
    {
        return tests::resolve_test_callback(cb).is_some();
    }
    #[cfg(not(test))]
    {
        false
    }
}

unsafe fn dispatch_delegate_callback(cb: usize, msg: &MSG, ctx: usize) -> u32 {
    if !misc::can_invoke_guest_hooks_on_this_thread() {
        return ACTION_RELEASE;
    }
    if crate::has_guest_dispatcher() {
        if !is_validated_guest_wndproc_target(cb) {
            log::warn!("win32u::delegate316: rejected invalid/revoked callback {cb:#x}");
            return ACTION_RELEASE;
        }
        return crate::call_guest8(cb, (msg as *const MSG) as u64, ctx as u64, 0, 0, 0, 0, 0, 0)
            as u32;
    }
    #[cfg(test)]
    if let Some(f) = tests::resolve_test_callback(cb) {
        return f(msg as *const MSG, ctx);
    }
    log::warn!("win32u::delegate316: rejected unauthorized callback {cb:#x}");
    ACTION_RELEASE
}

#[cfg(test)]
fn reset_delegation_for_test() {
    {
        let mut st = DELEGATION.lock().unwrap_or_else(|p| p.into_inner());
        st.reg_windows.clear();
        st.reg_receivers.clear();
        st.sh_sources.clear();
        st.sh_receivers.clear();
        st.pending.clear();
        st.pending_total = 0;
        st.sync_queued_atomic();
    }
    message::reset_pointer_capture_for_test();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{class, input, message, misc, ws, MSG, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::{mpsc, Mutex};
    use std::time::{Duration, Instant};

    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    const POINTER_FEEDBACK_NONE: u32 = 3;
    const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
    const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
    const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
    const POINTER_FLAG_UPDATE: u32 = 0x0002_0000;
    const POINTER_FLAG_UP: u32 = 0x0004_0000;
    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const WM_POINTERENTER: u32 = 0x0249;
    const WM_POINTERLEAVE: u32 = 0x024A;
    const PM_NOREMOVE: u32 = 0x0000;
    const PM_REMOVE: u32 = 0x0001;
    const PM_QS_SENDMESSAGE: u32 = 0x0040 << 16;
    const TOUCH_INFO_SIZE: usize = 144;
    const PTI_SIZE: usize = 152;

    type TestDelegateCb = unsafe extern "win64" fn(*const MSG, usize) -> u32;

    static TEST_CALLBACKS: Mutex<Vec<TestDelegateCb>> = Mutex::new(Vec::new());

    fn register_test_callback(f: TestDelegateCb) -> usize {
        let mut reg = TEST_CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
        if !reg.iter().any(|&p| p as usize == f as usize) {
            reg.push(f);
        }
        f as usize
    }

    pub(super) fn resolve_test_callback(addr: usize) -> Option<TestDelegateCb> {
        let reg = TEST_CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
        reg.iter().copied().find(|&p| p as usize == addr)
    }

    struct ResetGuard;

    impl ResetGuard {
        fn new() -> Self {
            reset_delegation_for_test();
            Self
        }
    }

    impl Drop for ResetGuard {
        fn drop(&mut self) {
            reset_delegation_for_test();
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, x: i32, y: i32, w: i32, h: i32) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; TOUCH_INFO_SIZE] {
        let mut buf = [0u8; TOUCH_INFO_SIZE];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[12..16].copy_from_slice(&flags.to_le_bytes());
        buf[32..36].copy_from_slice(&x.to_le_bytes());
        buf[36..40].copy_from_slice(&y.to_le_bytes());
        buf[100..104].copy_from_slice(&1u32.to_le_bytes());
        buf[104..108].copy_from_slice(&(x - 2).to_le_bytes());
        buf[108..112].copy_from_slice(&(y - 2).to_le_bytes());
        buf[112..116].copy_from_slice(&(x + 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y + 2).to_le_bytes());
        buf
    }

    fn build_pen_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; PTI_SIZE] {
        let mut buf = [0u8; PTI_SIZE];
        buf[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[12..16].copy_from_slice(&id.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&1u32.to_le_bytes());
        buf[112..116].copy_from_slice(&512u32.to_le_bytes());
        buf
    }

    /// Bounded sent-only pump wait: processes incoming `SendMessage` (`WM_NCHITTEST`)
    /// without touching queued `WM_POINTER*` input messages.
    unsafe fn wait_with_sent_pump<T>(rx: &mpsc::Receiver<T>, timeout: Duration) -> T {
        let deadline = Instant::now() + timeout;
        let mut msg: MSG = std::mem::zeroed();
        loop {
            let _ =
                message::PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            match rx.try_recv() {
                Ok(v) => return v,
                Err(mpsc::TryRecvError::Disconnected) => panic!("channel disconnected"),
                Err(mpsc::TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "bounded sent-pump wait timed out"
                    );
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    static CB_ACTION: AtomicU32 = AtomicU32::new(ACTION_REASSIGN);
    static CB_HITS: AtomicU32 = AtomicU32::new(0);
    static CB_LAST_TID: AtomicU32 = AtomicU32::new(0);
    static CB_LAST_CTX: AtomicUsize = AtomicUsize::new(0);
    static CB_SAVED: LazyLock<Mutex<Vec<MSG>>> = LazyLock::new(|| Mutex::new(Vec::new()));

    unsafe extern "win64" fn test_delegate_cb(msg: *const MSG, ctx: usize) -> u32 {
        CB_HITS.fetch_add(1, Ordering::AcqRel);
        CB_LAST_TID.store(teb::thread_id(), Ordering::Release);
        CB_LAST_CTX.store(ctx, Ordering::Release);
        if !msg.is_null() {
            CB_SAVED
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(msg.read_unaligned());
        }
        CB_ACTION.load(Ordering::Acquire)
    }

    static SH_ACTION: AtomicU32 = AtomicU32::new(ACTION_REASSIGN);
    static SH_HITS: AtomicU32 = AtomicU32::new(0);
    static SH_LAST_TID: AtomicU32 = AtomicU32::new(0);
    static SH_SAVED: LazyLock<Mutex<Vec<MSG>>> = LazyLock::new(|| Mutex::new(Vec::new()));

    unsafe extern "win64" fn test_sh_cb(msg: *const MSG, _ctx: usize) -> u32 {
        SH_HITS.fetch_add(1, Ordering::AcqRel);
        SH_LAST_TID.store(teb::thread_id(), Ordering::Release);
        if !msg.is_null() {
            SH_SAVED
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(msg.read_unaligned());
        }
        SH_ACTION.load(Ordering::Acquire)
    }

    static REENTRANT_TARGET_HWND: AtomicUsize = AtomicUsize::new(0);
    static REENTRANT_UNDELEGATE_OK: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn test_reentrant_cb(msg: *const MSG, _ctx: usize) -> u32 {
        let m = msg.read_unaligned();
        // Reentrantly call HandleDelegatedInput on the in-flight message (must succeed
        // without double-handling) and then UndelegateInput(hwnd, Release) mid-callback.
        let h_ok = NtUserHandleDelegatedInput(&m, ACTION_RELEASE);
        let u_ok = NtUserUndelegateInput(
            REENTRANT_TARGET_HWND.load(Ordering::Acquire) as HWND,
            ACTION_RELEASE,
        );
        if h_ok != FALSE && u_ok != FALSE {
            REENTRANT_UNDELEGATE_OK.store(1, Ordering::Release);
        }
        ACTION_RETAIN
    }

    #[test]
    fn validation_duplicate_attach_desktop_and_chain_rules() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = ResetGuard::new();
        let cb = register_test_callback(test_delegate_cb);
        let sh_cb = register_test_callback(test_sh_cb);

        unsafe {
            // Invalid HWND -> 1400.
            teb::set_last_error(0);
            assert_eq!(NtUserDelegateInput(0, cb, 0, null_mut(), QS_POINTER), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            teb::set_last_error(0);
            assert_eq!(NtUserUndelegateInput(null_mut(), ACTION_RELEASE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            let (hwnd_a, cls_a) = make_window("del316_val_a", 10, 10, 80, 80);

            // Spawn receiver thread B and third thread C.
            let (b_tid_tx, b_tid_rx) = mpsc::channel();
            let (b_stop_tx, b_stop_rx) = mpsc::channel();
            let t_b = std::thread::spawn(move || {
                let tid = message::current_queue().tid;
                let (hwnd_b, cls_b) = make_window("del316_val_b", 120, 10, 80, 80);
                b_tid_tx.send((tid, hwnd_b as usize)).unwrap();
                wait_with_sent_pump(&b_stop_rx, Duration::from_secs(5));
                window::DestroyWindow(hwnd_b);
                let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
            });
            let (tid_b, hwnd_b_raw) = wait_with_sent_pump(&b_tid_rx, Duration::from_secs(5));

            let (c_tid_tx, c_tid_rx) = mpsc::channel();
            let (c_stop_tx, c_stop_rx) = mpsc::channel();
            let t_c = std::thread::spawn(move || {
                let tid = message::current_queue().tid;
                c_tid_tx.send(tid).unwrap();
                wait_with_sent_pump(&c_stop_rx, Duration::from_secs(5));
            });
            let tid_c = wait_with_sent_pump(&c_tid_rx, Duration::from_secs(5));

            // Invalid flags -> 87.
            for bad_flags in [0u32, 0x1, 0x8, 0x2000, u32::MAX] {
                teb::set_last_error(0);
                assert_eq!(NtUserDelegateInput(tid_b, cb, 0, hwnd_a, bad_flags), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }

            // Unsupported mouse flags -> 50 (ERROR_NOT_SUPPORTED).
            for mouse_flags in [
                QS_MOUSEMOVE,
                QS_MOUSEBUTTON,
                QS_POINTER | QS_MOUSEMOVE,
                0x1006,
            ] {
                teb::set_last_error(0);
                assert_eq!(
                    NtUserDelegateInput(tid_b, cb, 0, hwnd_a, mouse_flags),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }

            // Same thread (0 or own tid) -> 5 (ERROR_ACCESS_DENIED).
            teb::set_last_error(0);
            assert_eq!(NtUserDelegateInput(0, cb, 0, hwnd_a, QS_POINTER), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Unknown receiver TID -> 87.
            teb::set_last_error(0);
            assert_eq!(
                NtUserDelegateInput(0x7FFF_1234, cb, 0, hwnd_a, QS_POINTER),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Attached receiver queue -> 5 (regular) / 87 (ShellHandwriting).
            assert_eq!(input::AttachThreadInput(tid_b, tid_c, TRUE), TRUE);
            teb::set_last_error(0);
            assert_eq!(NtUserDelegateInput(tid_b, cb, 0, hwnd_a, QS_POINTER), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            teb::set_last_error(0);
            assert_eq!(NtUserShellHandwritingDelegateInput(tid_b, sh_cb, 0), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(input::AttachThreadInput(tid_b, tid_c, FALSE), TRUE);

            // Valid delegation succeeds and preserves LastError.
            teb::set_last_error(0x3160);
            assert_eq!(NtUserDelegateInput(tid_b, cb, 0, hwnd_a, QS_POINTER), TRUE);
            assert_eq!(teb::last_error(), 0x3160);

            // Exact duplicate with ctx==0 -> ERROR_ALREADY_REGISTERED (1242).
            teb::set_last_error(0);
            assert_eq!(NtUserDelegateInput(tid_b, cb, 0, hwnd_a, QS_POINTER), FALSE);
            assert_eq!(teb::last_error(), ERROR_ALREADY_REGISTERED);

            // Duplicate with non-zero ctx -> ERROR_ACCESS_DENIED (5).
            teb::set_last_error(0);
            assert_eq!(
                NtUserDelegateInput(tid_b, cb, 0x99, hwnd_a, QS_POINTER),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // No chains: B (a receiver) cannot delegate its window hwnd_b to C.
            teb::set_last_error(0);
            assert_eq!(
                NtUserDelegateInput(tid_c, cb, 0, hwnd_b_raw as HWND, QS_POINTER),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // ShellHandwriting cannot target a regular receiver (tid_b) -> 5.
            teb::set_last_error(0);
            assert_eq!(NtUserShellHandwritingDelegateInput(tid_b, sh_cb, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Non-receiver HandleDelegatedInput -> 5; bad action -> 87.
            teb::set_last_error(0);
            assert_eq!(NtUserHandleDelegatedInput(null(), ACTION_RETAIN), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            teb::set_last_error(0);
            assert_eq!(NtUserHandleDelegatedInput(null(), 0), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Undelegate invalid action (3) -> 87; valid action (2) -> TRUE; repeat -> 87.
            teb::set_last_error(0);
            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RETAIN), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RELEASE), TRUE);
            teb::set_last_error(0);
            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RELEASE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // The station rejects inactive desktops. A failed switch must
            // leave the worker eligible on the original input desktop.
            let (d_tid_tx, d_tid_rx) = mpsc::channel();
            let (d_stop_tx, d_stop_rx) = mpsc::channel();
            let t_d = std::thread::spawn(move || {
                let dname = wide_z("del316_other_desk");
                let hdesk = misc::station::CreateDesktopW(
                    dname.as_ptr(),
                    null(),
                    null(),
                    0,
                    0x000F_01FF,
                    null(),
                );
                assert_ne!(hdesk, 0);
                assert_eq!(misc::station::SetThreadDesktop(hdesk), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
                let tid = message::current_queue().tid;
                d_tid_tx.send(tid).unwrap();
                wait_with_sent_pump(&d_stop_rx, Duration::from_secs(5));
                let _ = misc::station::CloseDesktop(hdesk);
            });
            let tid_d = wait_with_sent_pump(&d_tid_rx, Duration::from_secs(5));
            teb::set_last_error(0);
            assert_eq!(NtUserDelegateInput(tid_d, cb, 0, hwnd_a, QS_POINTER), TRUE);
            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RELEASE), TRUE);
            assert_eq!(NtUserShellHandwritingDelegateInput(tid_d, sh_cb, 0), TRUE);
            assert_eq!(
                NtUserShellHandwritingUndelegateInput(tid_d, ACTION_RELEASE),
                TRUE
            );
            d_stop_tx.send(()).unwrap();
            t_d.join().unwrap();

            b_stop_tx.send(()).unwrap();
            c_stop_tx.send(()).unwrap();
            t_b.join().unwrap();
            t_c.join().unwrap();
            window::DestroyWindow(hwnd_a);
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }

    #[test]
    fn live_pointer_delegation_actions_reentry_and_shell_handwriting() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = ResetGuard::new();
        let cb = register_test_callback(test_delegate_cb);
        let sh_cb = register_test_callback(test_sh_cb);
        let reentrant_cb = register_test_callback(test_reentrant_cb);

        unsafe {
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );

            let (hwnd_a, cls_a) = make_window("del316_live_a", 20, 20, 120, 120);
            let hwnd_a_raw = hwnd_a as usize;

            enum RecvCmd {
                PumpAll,
                CheckAction3Null,
                HandleIdx(usize, u32),
                SwitchToReentrant(usize),
                Stop,
            }
            let (b_cmd_tx, b_cmd_rx) = mpsc::channel::<RecvCmd>();
            let (b_ack_tx, b_ack_rx) = mpsc::channel::<u32>();
            let t_b = std::thread::spawn(move || {
                let tid = message::current_queue().tid;
                b_ack_tx.send(tid).unwrap();
                loop {
                    let cmd = wait_with_sent_pump(&b_cmd_rx, Duration::from_secs(5));
                    match cmd {
                        RecvCmd::PumpAll => {
                            // Sent-only pump must NOT fire delegated callbacks.
                            let before = CB_HITS.load(Ordering::Acquire);
                            let mut m: MSG = std::mem::zeroed();
                            let _ = message::PeekMessageW(
                                &mut m,
                                null_mut(),
                                0,
                                0,
                                PM_NOREMOVE | PM_QS_SENDMESSAGE,
                            );
                            assert_eq!(CB_HITS.load(Ordering::Acquire), before);
                            // Normal remove pump dispatches delegated callbacks on tid B.
                            while message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE)
                                != FALSE
                            {}
                            b_ack_tx.send(CB_HITS.load(Ordering::Acquire)).unwrap();
                        }
                        RecvCmd::CheckAction3Null => {
                            teb::set_last_error(0x4242);
                            assert_eq!(NtUserHandleDelegatedInput(null(), ACTION_RETAIN), TRUE);
                            assert_eq!(teb::last_error(), 0x4242);
                            b_ack_tx.send(1).unwrap();
                        }
                        RecvCmd::HandleIdx(idx, act) => {
                            let saved = CB_SAVED.lock().unwrap()[idx];
                            let ok = NtUserHandleDelegatedInput(&saved, act);
                            b_ack_tx.send(ok as u32).unwrap();
                        }
                        RecvCmd::SwitchToReentrant(target_hwnd) => {
                            REENTRANT_TARGET_HWND.store(target_hwnd, Ordering::Release);
                            REENTRANT_UNDELEGATE_OK.store(0, Ordering::Release);
                            assert_eq!(
                                NtUserDelegateInput(
                                    0,
                                    reentrant_cb,
                                    0x55AA,
                                    target_hwnd as HWND,
                                    QS_POINTER
                                ),
                                TRUE
                            );
                            b_ack_tx.send(1).unwrap();
                        }
                        RecvCmd::Stop => break,
                    }
                }
            });
            let tid_b = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));

            // 1. Register delegation -> inject touch down+up with ACTION_REASSIGN (1).
            CB_HITS.store(0, Ordering::Release);
            CB_SAVED.lock().unwrap().clear();
            CB_ACTION.store(ACTION_REASSIGN, Ordering::Release);
            assert_eq!(
                NtUserDelegateInput(tid_b, cb, 0x1234, hwnd_a, QS_POINTER),
                TRUE
            );

            let down = build_touch_info(
                1,
                60,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let up = build_touch_info(1, 60, 60, POINTER_FLAG_UP);
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);

            // Owner A must NOT see WM_POINTER* before receiver B runs.
            let mut m: MSG = std::mem::zeroed();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE),
                FALSE
            );

            b_cmd_tx.send(RecvCmd::CheckAction3Null).unwrap();
            assert_eq!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)), 1);

            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            let hits = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));
            assert!(hits >= 4); // ENTER + DOWN + UP + LEAVE
            assert_eq!(CB_LAST_TID.load(Ordering::Acquire), tid_b);
            assert_eq!(CB_LAST_CTX.load(Ordering::Acquire), 0x1234);

            let mut got_a = Vec::new();
            while message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE) != FALSE {
                got_a.push(m.message);
            }
            assert!(got_a.contains(&WM_POINTERENTER));
            assert!(got_a.contains(&WM_POINTERDOWN));
            assert!(got_a.contains(&WM_POINTERUP));
            assert!(got_a.contains(&WM_POINTERLEAVE));

            // Attachment after admission bypasses the callback. Packets
            // already queued and new input must reach the same owner.
            let before_attach = CB_HITS.load(Ordering::Acquire);
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(
                input::AttachThreadInput(teb::thread_id(), tid_b, TRUE),
                TRUE
            );
            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            assert_eq!(
                wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)),
                before_attach
            );
            assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);
            assert_eq!(
                input::AttachThreadInput(teb::thread_id(), tid_b, FALSE),
                TRUE
            );
            got_a.clear();
            while message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE) != FALSE {
                got_a.push(m.message);
            }
            assert_eq!(
                got_a,
                [
                    WM_POINTERENTER,
                    WM_POINTERDOWN,
                    WM_POINTERUP,
                    WM_POINTERLEAVE
                ]
            );

            // 2. ACTION_RELEASE (2) discards; owner A receives nothing.
            CB_HITS.store(0, Ordering::Release);
            CB_SAVED.lock().unwrap().clear();
            CB_ACTION.store(ACTION_RELEASE, Ordering::Release);
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);
            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            assert!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)) >= 4);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE),
                FALSE
            );

            // 3. ACTION_RETAIN (3) defers, then HandleDelegatedInput FIFO prefix (1) & (2).
            CB_HITS.store(0, Ordering::Release);
            CB_SAVED.lock().unwrap().clear();
            CB_ACTION.store(ACTION_RETAIN, Ordering::Release);
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev, 0);
            let p_down = build_pen_pti(
                1,
                65,
                65,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let p_upd = build_pen_pti(
                1,
                70,
                70,
                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let p_up = build_pen_pti(1, 70, 70, POINTER_FLAG_UP);
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_upd.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_up.as_ptr(), 1),
                TRUE
            );

            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            let retained_hits = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));
            assert!(retained_hits >= 5);
            // Second pump must NOT re-invoke callback for deferred messages.
            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            assert_eq!(
                wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)),
                retained_hits
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE),
                FALSE
            );

            // Redispatch prefix through index 2 -> owner A receives first 3 messages (ENTER, DOWN, UPDATE).
            b_cmd_tx
                .send(RecvCmd::HandleIdx(2, ACTION_REASSIGN))
                .unwrap();
            assert_eq!(
                wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)),
                TRUE as u32
            );
            let mut got_pen = Vec::new();
            while message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE) != FALSE {
                got_pen.push(m.message);
            }
            assert_eq!(got_pen.len(), 3);
            assert!(got_pen.contains(&WM_POINTERUPDATE));

            // Discard remaining through last saved index -> owner A receives none.
            let last_idx = CB_SAVED.lock().unwrap().len() - 1;
            b_cmd_tx
                .send(RecvCmd::HandleIdx(last_idx, ACTION_RELEASE))
                .unwrap();
            assert_eq!(
                wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)),
                TRUE as u32
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE),
                FALSE
            );

            // 4. Layered ShellHandwriting (A -> C) forwarding to regular delegate (H -> B) -> A.
            let (c_cmd_tx, c_cmd_rx) = mpsc::channel::<bool>();
            let (c_ack_tx, c_ack_rx) = mpsc::channel::<u32>();
            let t_c = std::thread::spawn(move || {
                let tid = message::current_queue().tid;
                c_ack_tx.send(tid).unwrap();
                while wait_with_sent_pump(&c_cmd_rx, Duration::from_secs(5)) {
                    let mut cm: MSG = std::mem::zeroed();
                    while message::PeekMessageW(&mut cm, null_mut(), 0x245, 0x24a, PM_REMOVE)
                        != FALSE
                    {}
                    c_ack_tx.send(SH_HITS.load(Ordering::Acquire)).unwrap();
                }
            });
            let tid_c = wait_with_sent_pump(&c_ack_rx, Duration::from_secs(5));
            SH_HITS.store(0, Ordering::Release);
            SH_ACTION.store(ACTION_REASSIGN, Ordering::Release);
            CB_HITS.store(0, Ordering::Release);
            CB_ACTION.store(ACTION_REASSIGN, Ordering::Release);
            assert_eq!(
                NtUserShellHandwritingDelegateInput(tid_c, sh_cb, 0x77),
                TRUE
            );

            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_up.as_ptr(), 1),
                TRUE
            );
            c_cmd_tx.send(true).unwrap();
            assert!(wait_with_sent_pump(&c_ack_rx, Duration::from_secs(5)) >= 4);
            assert_eq!(SH_LAST_TID.load(Ordering::Acquire), tid_c);

            // Now B should have received the forwarded events from C and reassign them to A!
            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            assert!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)) >= 4);
            let mut layered_a = 0;
            while message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE) != FALSE {
                layered_a += 1;
            }
            assert!(layered_a >= 4);

            assert_eq!(
                NtUserShellHandwritingUndelegateInput(tid_c, ACTION_RELEASE),
                TRUE
            );
            c_cmd_tx.send(false).unwrap();
            t_c.join().unwrap();

            // 5. Reentrant callback calling HandleDelegatedInput + UndelegateInput mid-callback.
            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RELEASE), TRUE);
            b_cmd_tx
                .send(RecvCmd::SwitchToReentrant(hwnd_a_raw))
                .unwrap();
            assert_eq!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)), 1);
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_up.as_ptr(), 1),
                TRUE
            );
            b_cmd_tx.send(RecvCmd::PumpAll).unwrap();
            let _ = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));
            assert_eq!(REENTRANT_UNDELEGATE_OK.load(Ordering::Acquire), 1);
            // Must have zero leaked pending events after mid-callback undelegate!
            assert!(!has_queued_for_thread(tid_b));
            assert_eq!(DELEGATION.lock().unwrap().pending_total, 0);

            input::DestroySyntheticPointerDevice(pen_dev);
            b_cmd_tx.send(RecvCmd::Stop).unwrap();
            t_b.join().unwrap();
            window::DestroyWindow(hwnd_a);
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }

    #[test]
    fn null_callback_destroy_teardown_and_pending_cap() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = ResetGuard::new();

        unsafe {
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );
            let (hwnd_a, cls_a) = make_window("del316_null_a", 30, 30, 120, 120);

            // Receiver thread B registers with NULL callback (0), peeks PM_NOREMOVE,
            // retrieves with PM_REMOVE, and redispatches via NtUserHandleDelegatedInput.
            let (b_tx, b_rx) = mpsc::channel::<u32>();
            let (go_tx, go_rx) = mpsc::channel::<u32>();
            let t_b = std::thread::spawn(move || {
                let tid = message::current_queue().tid;
                b_tx.send(tid).unwrap();
                assert_eq!(wait_with_sent_pump(&go_rx, Duration::from_secs(5)), 1);
                let mut peeked: MSG = std::mem::zeroed();
                assert_eq!(
                    message::PeekMessageW(&mut peeked, null_mut(), 0, 0, PM_NOREMOVE),
                    TRUE
                );
                let mut removed: MSG = std::mem::zeroed();
                assert_eq!(
                    message::PeekMessageW(&mut removed, null_mut(), 0, 0, PM_REMOVE),
                    TRUE
                );
                assert!(msg_matches(&peeked, &removed));
                assert_eq!(NtUserHandleDelegatedInput(&removed, ACTION_REASSIGN), TRUE);
                b_tx.send(1).unwrap();
                // Wait for owner A to retrieve WM_POINTERENTER before releasing UP
                // (retail DelegateImplictCaptureAndReleaseIfNeeded discards unretrieved
                // reassigned ENTER/DOWN messages for the same down frame on UP release).
                assert_eq!(wait_with_sent_pump(&go_rx, Duration::from_secs(5)), 2);
                // Drain remaining messages on B via discard.
                while message::PeekMessageW(&mut removed, null_mut(), 0, 0, PM_REMOVE) != FALSE {
                    assert_eq!(NtUserHandleDelegatedInput(&removed, ACTION_RELEASE), TRUE);
                }
                b_tx.send(2).unwrap();
                // Wait for exit signal (tests receiver queue teardown cleanup).
                let _ = wait_with_sent_pump(&go_rx, Duration::from_secs(5));
            });
            let tid_b = wait_with_sent_pump(&b_rx, Duration::from_secs(5));
            assert_eq!(NtUserDelegateInput(tid_b, 0, 0, hwnd_a, QS_POINTER), TRUE);

            let down = build_touch_info(
                1,
                70,
                70,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let up = build_touch_info(1, 70, 70, POINTER_FLAG_UP);
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);

            go_tx.send(1).unwrap();
            assert_eq!(wait_with_sent_pump(&b_rx, Duration::from_secs(5)), 1);

            let mut m: MSG = std::mem::zeroed();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE),
                TRUE
            );
            assert_eq!(m.message, WM_POINTERENTER);
            go_tx.send(2).unwrap();
            assert_eq!(wait_with_sent_pump(&b_rx, Duration::from_secs(5)), 2);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE),
                FALSE
            );

            // Exit receiver B without undelegating -> on_thread_exit must clean up.
            go_tx.send(3).unwrap();
            t_b.join().unwrap();
            assert!(!has_queued_for_thread(tid_b));

            // Subsequent injection must go directly to owner A.
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);
            let mut direct_count = 0;
            while message::PeekMessageW(&mut m, hwnd_a, 0x0245, 0x024A, PM_REMOVE) != FALSE {
                direct_count += 1;
            }
            assert!(direct_count >= 4);

            // Bounded pending cap + window destruction purge.
            let (c_tx, c_rx) = mpsc::channel::<u32>();
            let (c_stop_tx, c_stop_rx) = mpsc::channel::<()>();
            let t_c = std::thread::spawn(move || {
                c_tx.send(message::current_queue().tid).unwrap();
                wait_with_sent_pump(&c_stop_rx, Duration::from_secs(5));
            });
            let tid_c = wait_with_sent_pump(&c_rx, Duration::from_secs(5));
            assert_eq!(NtUserDelegateInput(tid_c, 0, 0, hwnd_a, QS_POINTER), TRUE);
            for _ in 0..=MAX_PENDING_PER_RECEIVER / 4 {
                assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
                assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);
            }
            {
                let st = DELEGATION.lock().unwrap();
                assert_eq!(
                    st.pending.get(&tid_c).map_or(0, VecDeque::len),
                    MAX_PENDING_PER_RECEIVER
                );
            }
            // Destroying hwnd_a must immediately purge delegation and all pending events.
            window::DestroyWindow(hwnd_a);
            {
                let st = DELEGATION.lock().unwrap();
                assert!(!st.reg_windows.contains_key(&(hwnd_a as usize)));
                assert!(!st.reg_receivers.contains_key(&tid_c));
                assert_eq!(st.pending_total, 0);
            }
            c_stop_tx.send(()).unwrap();
            t_c.join().unwrap();
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }

    const POINTER_FLAG_CAPTURECHANGED: u32 = 0x0020_0000;
    const WM_POINTERCAPTURECHANGED: u32 = 0x024C;
    const PM_QS_PAINT: u32 = 0x0020 << 16;
    const POINTER_INFO_SIZE: usize = 96;
    const PEN_INFO_SIZE: usize = 120;

    #[derive(Clone, Debug)]
    struct CaptureChangedEvent {
        hwnd: usize,
        wparam: crate::user32::WPARAM,
        lparam: crate::user32::LPARAM,
        info_ok: bool,
        info_flags: u32,
        touch_ok: bool,
        touch_flags: u32,
        pen_ok: bool,
        pen_flags: u32,
        source: [u32; 2],
    }

    static CAPTURE_EVENTS: LazyLock<Mutex<Vec<CaptureChangedEvent>>> =
        LazyLock::new(|| Mutex::new(Vec::new()));

    unsafe extern "win64" fn capture_changed_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: crate::user32::WPARAM,
        lparam: crate::user32::LPARAM,
    ) -> crate::user32::LRESULT {
        if msg == WM_POINTERCAPTURECHANGED {
            let pid = (wparam & 0xffff) as u32;
            let mut info = [0u8; POINTER_INFO_SIZE];
            let info_ok = input::GetPointerInfo(pid, info.as_mut_ptr()) != FALSE;
            let info_flags = if info_ok {
                u32::from_le_bytes(info[12..16].try_into().unwrap())
            } else {
                0
            };
            let mut touch = [0u8; TOUCH_INFO_SIZE];
            let touch_ok = input::GetPointerTouchInfo(pid, touch.as_mut_ptr()) != FALSE;
            let touch_flags = if touch_ok {
                u32::from_le_bytes(touch[12..16].try_into().unwrap())
            } else {
                0
            };
            let mut pen = [0u8; PEN_INFO_SIZE];
            let pen_ok = input::GetPointerPenInfo(pid, pen.as_mut_ptr()) != FALSE;
            let pen_flags = if pen_ok {
                u32::from_le_bytes(pen[12..16].try_into().unwrap())
            } else {
                0
            };
            let mut source = [0u32; 2];
            let _ = message::GetCurrentInputMessageSource(source.as_mut_ptr());
            CAPTURE_EVENTS
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(CaptureChangedEvent {
                    hwnd: hwnd as usize,
                    wparam,
                    lparam,
                    info_ok,
                    info_flags,
                    touch_ok,
                    touch_flags,
                    pen_ok,
                    pen_flags,
                    source,
                });
            return 0;
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe fn make_window_with_proc(
        name: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        wndproc: usize,
    ) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    unsafe fn query_pointer_frame_and_flags(pid: u32) -> (u32, u32) {
        let mut info = [0u8; POINTER_INFO_SIZE];
        assert_eq!(input::GetPointerInfo(pid, info.as_mut_ptr()), TRUE);
        let frame_id = u32::from_le_bytes(info[8..12].try_into().unwrap());
        let flags = u32::from_le_bytes(info[12..16].try_into().unwrap());
        (frame_id, flags)
    }

    #[test]
    fn delegate_capture_pointers_validation_and_negative_gates() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = ResetGuard::new();
        CAPTURE_EVENTS.lock().unwrap().clear();

        unsafe {
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );
            let proc = crate::user32::register_typed_host_wndproc(capture_changed_wndproc);
            let (hwnd_a, cls_a) = make_window_with_proc("del316_cap_val_a", 20, 20, 100, 100, proc);

            // Non-receiver thread -> ERROR_ACCESS_DENIED (5).
            let one = [2u32];
            let frame_one = [1u32];
            teb::set_last_error(0);
            assert_eq!(
                NtUserDelegateCapturePointers(1, one.as_ptr(), frame_one.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // ShellHandwriting-only receiver -> ERROR_ACCESS_DENIED (5).
            let (sh_tx, sh_rx) = mpsc::channel::<u32>();
            let (sh_go_tx, sh_go_rx) = mpsc::channel::<()>();
            let t_sh = std::thread::spawn(move || {
                sh_tx.send(message::current_queue().tid).unwrap();
                wait_with_sent_pump(&sh_go_rx, Duration::from_secs(5));
                let p = [2u32];
                let f = [1u32];
                teb::set_last_error(0);
                assert_eq!(NtUserDelegateCapturePointers(1, p.as_ptr(), f.as_ptr()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                sh_tx.send(1).unwrap();
                // Stay alive until the main thread finishes ShellHandwritingUndelegateInput.
                wait_with_sent_pump(&sh_go_rx, Duration::from_secs(5));
            });
            let tid_sh = wait_with_sent_pump(&sh_rx, Duration::from_secs(5));
            assert_eq!(NtUserShellHandwritingDelegateInput(tid_sh, 0, 0), TRUE);
            sh_go_tx.send(()).unwrap();
            assert_eq!(wait_with_sent_pump(&sh_rx, Duration::from_secs(5)), 1);
            assert_eq!(
                NtUserShellHandwritingUndelegateInput(tid_sh, ACTION_RELEASE),
                TRUE
            );
            sh_go_tx.send(()).unwrap();
            t_sh.join().unwrap();

            // Regular receiver thread B also owns its own window `hwnd_b` to test same-thread gate.
            enum Cmd {
                CheckValidation,
                TakeDownAndReassign,
                CapturePartialInvalidThenValid(u32, u32),
                TestSelfThread(u32, u32),
                DrainRelease,
                Stop,
            }
            let (b_cmd_tx, b_cmd_rx) = mpsc::channel::<Cmd>();
            let (b_ack_tx, b_ack_rx) = mpsc::channel::<(u32, u32)>();
            let t_b = std::thread::spawn(move || {
                let tid = message::current_queue().tid;
                let (hwnd_b, cls_b) =
                    make_window_with_proc("del316_cap_val_b", 220, 20, 100, 100, proc);
                b_ack_tx.send((tid, hwnd_b as usize as u32)).unwrap();
                loop {
                    match wait_with_sent_pump(&b_cmd_rx, Duration::from_secs(5)) {
                        Cmd::CheckValidation => {
                            let pids = [2u32, 3u32];
                            let frames = [10u32, 11u32];

                            // count == 0, null pointers, aliased pointers -> ERROR_INVALID_PARAMETER (87).
                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(0, pids.as_ptr(), frames.as_ptr()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, null(), frames.as_ptr()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, pids.as_ptr(), null()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, pids.as_ptr(), pids.as_ptr()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                            // Misaligned pointers -> FALSE.
                            let unaligned_buf = [0u32; 3];
                            let unaligned = unaligned_buf.as_ptr().cast::<u8>().add(1).cast::<u32>();
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, unaligned, frames.as_ptr()),
                                FALSE
                            );
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, pids.as_ptr(), unaligned),
                                FALSE
                            );

                            // Unmapped user pointer -> FALSE, ERROR_INVALID_PARAMETER (87).
                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, 0x1000 as *const u32, frames.as_ptr()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                            // Overflowing alloc_bytes ((count << 7) > u32::MAX) -> 87.
                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(0x0200_0000, pids.as_ptr(), frames.as_ptr()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                            // Allocation cap (320_000 * 0x80 == 0x271_0000) -> ERROR_NOT_ENOUGH_MEMORY (8).
                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(320_000, pids.as_ptr(), frames.as_ptr()),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);

                            // Element syntax checks -> 87.
                            for (bad_pid, bad_frame) in [(0u32, 1u32), (0x1_0002, 1), (2, 0)] {
                                teb::set_last_error(0);
                                assert_eq!(
                                    NtUserDelegateCapturePointers(1, &bad_pid, &bad_frame),
                                    FALSE
                                );
                                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
                            }

                            // Unknown contact is skipped without failing and preserves LastError.
                            let unknown_pid = [0xBEEFu32];
                            let unknown_frame = [0x7777u32];
                            teb::set_last_error(0x5150);
                            assert_eq!(
                                NtUserDelegateCapturePointers(
                                    1,
                                    unknown_pid.as_ptr(),
                                    unknown_frame.as_ptr()
                                ),
                                TRUE
                            );
                            assert_eq!(teb::last_error(), 0x5150);
                            b_ack_tx.send((1, 0)).unwrap();
                        }
                        Cmd::TakeDownAndReassign => {
                            let mut m: MSG = std::mem::zeroed();
                            assert_eq!(message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE), TRUE);
                            assert_eq!(m.message, WM_POINTERENTER);
                            assert_eq!(NtUserHandleDelegatedInput(&m, ACTION_REASSIGN), TRUE);

                            assert_eq!(message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE), TRUE);
                            assert_eq!(m.message, WM_POINTERDOWN);
                            let pid = (m.wparam & 0xffff) as u32;
                            let (down_frame, _) = query_pointer_frame_and_flags(pid);
                            assert_eq!(NtUserHandleDelegatedInput(&m, ACTION_REASSIGN), TRUE);
                            b_ack_tx.send((pid, down_frame)).unwrap();
                        }
                        Cmd::CapturePartialInvalidThenValid(pid, down_frame) => {
                            // Second element invalid -> fails with 87 and leaves `pid` uncaptured!
                            let bad_pids = [pid, 0];
                            let bad_frames = [down_frame, down_frame];
                            teb::set_last_error(0);
                            assert_eq!(
                                NtUserDelegateCapturePointers(
                                    2,
                                    bad_pids.as_ptr(),
                                    bad_frames.as_ptr()
                                ),
                                FALSE
                            );
                            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
                            // Subsequent valid call MUST still capture `pid`.
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, &pid, &down_frame),
                                TRUE
                            );
                            b_ack_tx.send((1, 0)).unwrap();
                        }
                        Cmd::TestSelfThread(_unused1, _unused2) => {
                            let mut m: MSG = std::mem::zeroed();
                            assert_eq!(
                                message::PeekMessageW(&mut m, hwnd_b, 0x0245, 0x024A, PM_REMOVE),
                                TRUE
                            );
                            assert_eq!(m.message, WM_POINTERENTER);
                            assert_eq!(
                                message::PeekMessageW(&mut m, hwnd_b, 0x0245, 0x024A, PM_REMOVE),
                                TRUE
                            );
                            assert_eq!(m.message, WM_POINTERDOWN);
                            let pid_b = (m.wparam & 0xffff) as u32;
                            let (frame_b, _) = query_pointer_frame_and_flags(pid_b);
                            // Self-thread contact is skipped (returns TRUE, no WM_POINTERCAPTURECHANGED).
                            teb::set_last_error(0x5250);
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, &pid_b, &frame_b),
                                TRUE
                            );
                            assert_eq!(teb::last_error(), 0x5250);
                            // Pump on B must deliver ZERO WM_POINTERCAPTURECHANGED for hwnd_b.
                            let _ = message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE);
                            b_ack_tx.send((pid_b, frame_b)).unwrap();
                        }
                        Cmd::DrainRelease => {
                            let mut m: MSG = std::mem::zeroed();
                            while message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE)
                                != FALSE
                            {
                                let _ = NtUserHandleDelegatedInput(&m, ACTION_RELEASE);
                            }
                            b_ack_tx.send((1, 0)).unwrap();
                        }
                        Cmd::Stop => {
                            window::DestroyWindow(hwnd_b);
                            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
                            break;
                        }
                    }
                }
            });
            let (tid_b, _) = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));
            assert_eq!(NtUserDelegateInput(tid_b, 0, 0, hwnd_a, QS_POINTER), TRUE);

            b_cmd_tx.send(Cmd::CheckValidation).unwrap();
            assert_eq!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)).0, 1);

            // Verify pre-validation prevents partial side effects on a live contact.
            let down_a = build_touch_info(
                1,
                60,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let up_a = build_touch_info(1, 60, 60, POINTER_FLAG_UP);
            assert_eq!(input::InjectTouchInput(1, down_a.as_ptr()), TRUE);
            b_cmd_tx.send(Cmd::TakeDownAndReassign).unwrap();
            let (pid_a, frame_a) = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));
            let mut m: MSG = std::mem::zeroed();
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), TRUE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), TRUE);

            b_cmd_tx
                .send(Cmd::CapturePartialInvalidThenValid(pid_a, frame_a))
                .unwrap();
            assert_eq!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)).0, 1);
            let _ = message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(CAPTURE_EVENTS.lock().unwrap().len(), 1);
            assert_eq!(CAPTURE_EVENTS.lock().unwrap()[0].wparam, pid_a as usize);

            assert_eq!(input::InjectTouchInput(1, up_a.as_ptr()), TRUE);
            b_cmd_tx.send(Cmd::DrainRelease).unwrap();
            assert_eq!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)).0, 1);

            // Same-thread contact on receiver B's own window `hwnd_b` must NOT capture.
            CAPTURE_EVENTS.lock().unwrap().clear();
            let down_b = build_touch_info(
                1,
                260,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let up_b = build_touch_info(1, 260, 60, POINTER_FLAG_UP);
            assert_eq!(input::InjectTouchInput(1, down_b.as_ptr()), TRUE);
            b_cmd_tx.send(Cmd::TestSelfThread(0, 0)).unwrap();
            let _ = wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5));
            assert!(CAPTURE_EVENTS.lock().unwrap().is_empty());
            assert_eq!(input::InjectTouchInput(1, up_b.as_ptr()), TRUE);
            b_cmd_tx.send(Cmd::DrainRelease).unwrap();
            assert_eq!(wait_with_sent_pump(&b_ack_rx, Duration::from_secs(5)).0, 1);

            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RELEASE), TRUE);
            b_cmd_tx.send(Cmd::Stop).unwrap();
            t_b.join().unwrap();
            window::DestroyWindow(hwnd_a);
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }

    #[test]
    fn delegate_capture_pointers_paths_a_b_c_and_teardown() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = ResetGuard::new();
        CAPTURE_EVENTS.lock().unwrap().clear();

        unsafe {
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );
            let proc = crate::user32::register_typed_host_wndproc(capture_changed_wndproc);
            let (hwnd_a, cls_a) = make_window_with_proc("del316_cap_abc_a", 20, 20, 160, 160, proc);

            enum RecvOp {
                ReassignN(usize),
                ReassignTwoDowns,
                CaptureOne(u32, u32),
                FinishTwoUpsCaptureFirst(u32),
                PathB1SetupAndCapture,
                PathB2RetainCheckFlagAndRelease,
                PathCReleaseUp,
                CaptureAndReleaseDrain,
                Stop,
            }
            let (b_tx, b_rx) = mpsc::channel::<RecvOp>();
            let (a_tx, a_rx) = mpsc::channel::<(u32, u32, u32)>();
            let t_b = std::thread::spawn(move || {
                a_tx.send((message::current_queue().tid, 0, 0)).unwrap();
                loop {
                    match wait_with_sent_pump(&b_rx, Duration::from_secs(5)) {
                        RecvOp::ReassignN(n) => {
                            let mut last_pid = 0u32;
                            let mut last_frame = 0u32;
                            for _ in 0..n {
                                let mut m: MSG = std::mem::zeroed();
                                assert_eq!(
                                    message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                    TRUE
                                );
                                if m.message == WM_POINTERDOWN {
                                    last_pid = (m.wparam & 0xffff) as u32;
                                    last_frame = query_pointer_frame_and_flags(last_pid).0;
                                }
                                assert_eq!(NtUserHandleDelegatedInput(&m, ACTION_REASSIGN), TRUE);
                            }
                            a_tx.send((last_pid, last_frame, 0)).unwrap();
                        }
                        RecvOp::ReassignTwoDowns => {
                            let mut pids = Vec::new();
                            let mut down_frame = 0u32;
                            for _ in 0..4 {
                                let mut m: MSG = std::mem::zeroed();
                                assert_eq!(
                                    message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                    TRUE
                                );
                                if m.message == WM_POINTERDOWN {
                                    let pid = (m.wparam & 0xffff) as u32;
                                    down_frame = query_pointer_frame_and_flags(pid).0;
                                    pids.push(pid);
                                }
                                assert_eq!(NtUserHandleDelegatedInput(&m, ACTION_REASSIGN), TRUE);
                            }
                            assert_eq!(pids.len(), 2);
                            a_tx.send((pids[0], pids[1], down_frame)).unwrap();
                        }
                        RecvOp::CaptureOne(pid, down_frame) => {
                            teb::set_last_error(0x6160);
                            assert_eq!(
                                NtUserDelegateCapturePointers(1, &pid, &down_frame),
                                TRUE
                            );
                            assert_eq!(teb::last_error(), 0x6160);
                            a_tx.send((1, 0, 0)).unwrap();
                        }
                        RecvOp::FinishTwoUpsCaptureFirst(pid1) => {
                            // 4 messages: UP+LEAVE for pid1 (release), UP+LEAVE for pid2 (reassign).
                            for _ in 0..4 {
                                let mut m: MSG = std::mem::zeroed();
                                assert_eq!(
                                    message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                    TRUE
                                );
                                let act = if (m.wparam & 0xffff) as u32 == pid1 {
                                    ACTION_RELEASE
                                } else {
                                    ACTION_REASSIGN
                                };
                                assert_eq!(NtUserHandleDelegatedInput(&m, act), TRUE);
                            }
                            a_tx.send((1, 0, 0)).unwrap();
                        }
                        RecvOp::PathB1SetupAndCapture => {
                            // Contact 1: ENTER, DOWN, UPDATE, UP -> reassign; LEAVE -> release.
                            // Contact 2: ENTER, DOWN, UP, LEAVE -> reassign.
                            let mut pid1 = 0u32;
                            let mut f1 = 0u32;
                            for i in 0..5 {
                                let mut m: MSG = std::mem::zeroed();
                                assert_eq!(
                                    message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                    TRUE
                                );
                                if m.message == WM_POINTERDOWN {
                                    pid1 = (m.wparam & 0xffff) as u32;
                                    f1 = query_pointer_frame_and_flags(pid1).0;
                                }
                                let act = if i == 4 { ACTION_RELEASE } else { ACTION_REASSIGN };
                                assert_eq!(NtUserHandleDelegatedInput(&m, act), TRUE);
                            }
                            for _ in 0..4 {
                                let mut m: MSG = std::mem::zeroed();
                                assert_eq!(
                                    message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                    TRUE
                                );
                                assert_eq!(NtUserHandleDelegatedInput(&m, ACTION_REASSIGN), TRUE);
                            }
                            // Capture Contact 1 before owner A pumps anything -> Branch 2 discards
                            // Contact 1's ENTER/DOWN/UPDATE/UP and stops before Contact 2!
                            assert_eq!(NtUserDelegateCapturePointers(1, &pid1, &f1), TRUE);
                            a_tx.send((pid1, f1, 0)).unwrap();
                        }
                        RecvOp::PathB2RetainCheckFlagAndRelease => {
                            let mut m_enter: MSG = std::mem::zeroed();
                            assert_eq!(
                                message::PeekMessageW(&mut m_enter, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                TRUE
                            );
                            let mut m_down: MSG = std::mem::zeroed();
                            assert_eq!(
                                message::PeekMessageW(&mut m_down, null_mut(), 0x245, 0x24a, PM_REMOVE),
                                TRUE
                            );
                            assert_eq!(m_down.message, WM_POINTERDOWN);
                            let pid = (m_down.wparam & 0xffff) as u32;
                            let (f_down, flags_before) = query_pointer_frame_and_flags(pid);
                            assert_eq!(flags_before & POINTER_FLAG_CAPTURECHANGED, 0);
                            assert_eq!(NtUserDelegateCapturePointers(1, &pid, &f_down), TRUE);
                            let (_, flags_after) = query_pointer_frame_and_flags(pid);
                            assert_ne!(flags_after & POINTER_FLAG_CAPTURECHANGED, 0);
                            assert_eq!(NtUserHandleDelegatedInput(&m_down, ACTION_RELEASE), TRUE);
                            let mut rem: MSG = std::mem::zeroed();
                            while message::PeekMessageW(&mut rem, null_mut(), 0x245, 0x24a, PM_REMOVE)
                                != FALSE
                            {
                                assert_eq!(NtUserHandleDelegatedInput(&rem, ACTION_RELEASE), TRUE);
                            }
                            a_tx.send((1, 0, 0)).unwrap();
                        }
                        RecvOp::PathCReleaseUp => {
                            let mut rem: MSG = std::mem::zeroed();
                            while message::PeekMessageW(&mut rem, null_mut(), 0x245, 0x24a, PM_REMOVE)
                                != FALSE
                            {
                                assert_eq!(NtUserHandleDelegatedInput(&rem, ACTION_RELEASE), TRUE);
                            }
                            a_tx.send((1, 0, 0)).unwrap();
                        }
                        RecvOp::CaptureAndReleaseDrain => {
                            let mut m: MSG = std::mem::zeroed();
                            while message::PeekMessageW(&mut m, null_mut(), 0x245, 0x24a, PM_REMOVE)
                                != FALSE
                            {
                                let _ = NtUserHandleDelegatedInput(&m, ACTION_RELEASE);
                            }
                            a_tx.send((1, 0, 0)).unwrap();
                        }
                        RecvOp::Stop => break,
                    }
                }
            });
            let (tid_b, _, _) = wait_with_sent_pump(&a_rx, Duration::from_secs(5));
            assert_eq!(NtUserDelegateInput(tid_b, 0, 0, hwnd_a, QS_POINTER), TRUE);

            // --- Path A: 2-finger touch DOWN, owner retrieves both, explicit capture on finger 1 ---
            let mut down2 = [0u8; TOUCH_INFO_SIZE * 2];
            down2[..TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(
                1,
                60,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ));
            down2[TOUCH_INFO_SIZE..].copy_from_slice(&build_touch_info(
                2,
                110,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ));
            assert_eq!(input::InjectTouchInput(2, down2.as_ptr()), TRUE);
            b_tx.send(RecvOp::ReassignTwoDowns).unwrap();
            let (pid1, pid2, f_down) = wait_with_sent_pump(&a_rx, Duration::from_secs(5));

            let mut m: MSG = std::mem::zeroed();
            for _ in 0..4 {
                assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), TRUE);
            }

            // Inject UPDATE for both fingers and reassign both to owner A (left queued on A).
            let mut upd2 = [0u8; TOUCH_INFO_SIZE * 2];
            upd2[..TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(
                1,
                62,
                60,
                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ));
            upd2[TOUCH_INFO_SIZE..].copy_from_slice(&build_touch_info(
                2,
                112,
                60,
                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ));
            assert_eq!(input::InjectTouchInput(2, upd2.as_ptr()), TRUE);
            b_tx.send(RecvOp::ReassignN(2)).unwrap();
            let _ = wait_with_sent_pump(&a_rx, Duration::from_secs(5));

            // Capture ONLY pid1.
            b_tx.send(RecvOp::CaptureOne(pid1, f_down)).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);

            // Queue status reports QS_POINTER pending.
            assert_ne!(message::GetQueueStatus(QS_POINTER) & (QS_POINTER << 16), 0);

            // Sent-only and paint-only pumps must NOT deliver WM_POINTERCAPTURECHANGED.
            let _ = message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            let _ = message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE | PM_QS_PAINT);
            assert!(CAPTURE_EVENTS.lock().unwrap().is_empty());

            // Normal pump delivers WM_POINTERCAPTURECHANGED for pid1, discards pid1's UPDATE,
            // and leaves pid2's UPDATE intact without CAPTURECHANGED!
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), TRUE);
            assert_eq!(m.message, WM_POINTERUPDATE);
            assert_eq!((m.wparam & 0xffff) as u32, pid2);
            let (_, pid2_flags) = query_pointer_frame_and_flags(pid2);
            assert_eq!(pid2_flags & POINTER_FLAG_CAPTURECHANGED, 0);
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), FALSE);

            {
                let evs = CAPTURE_EVENTS.lock().unwrap();
                assert_eq!(evs.len(), 1);
                assert_eq!(evs[0].hwnd, hwnd_a as usize);
                assert_eq!(evs[0].wparam, pid1 as usize);
                assert_eq!(evs[0].lparam, hwnd_a as isize);
                assert!(evs[0].info_ok);
                assert_ne!(evs[0].info_flags & POINTER_FLAG_CAPTURECHANGED, 0);
                assert!(evs[0].touch_ok);
                assert_ne!(evs[0].touch_flags & POINTER_FLAG_CAPTURECHANGED, 0);
                assert_eq!(evs[0].source, [IMDT_TOUCH, IMO_INJECTED]);
            }

            // One-shot idempotency: repeated NtUserDelegateCapturePointers sends no duplicate.
            b_tx.send(RecvOp::CaptureOne(pid1, f_down)).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);
            let _ = message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(CAPTURE_EVENTS.lock().unwrap().len(), 1);

            // Lift both fingers: releasing pid1's UP after explicit capture sends no duplicate.
            let mut up2 = [0u8; TOUCH_INFO_SIZE * 2];
            up2[..TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(1, 62, 60, POINTER_FLAG_UP));
            up2[TOUCH_INFO_SIZE..].copy_from_slice(&build_touch_info(2, 112, 60, POINTER_FLAG_UP));
            assert_eq!(input::InjectTouchInput(2, up2.as_ptr()), TRUE);
            b_tx.send(RecvOp::FinishTwoUpsCaptureFirst(pid1)).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);
            let mut got_pid2_end = Vec::new();
            while message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE) != FALSE {
                got_pid2_end.push((m.message, (m.wparam & 0xffff) as u32));
            }
            assert_eq!(
                got_pid2_end,
                [(WM_POINTERUP, pid2), (WM_POINTERLEAVE, pid2)]
            );
            assert_eq!(CAPTURE_EVENTS.lock().unwrap().len(), 1);

            // --- Path B1: unretrieved contact discarded cleanly without WM_POINTERCAPTURECHANGED ---
            CAPTURE_EVENTS.lock().unwrap().clear();
            let c1_down = build_touch_info(
                1,
                60,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let c1_upd = build_touch_info(
                1,
                64,
                60,
                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let c1_up = build_touch_info(1, 64, 60, POINTER_FLAG_UP);
            let c2_down = build_touch_info(
                1,
                70,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let c2_up = build_touch_info(1, 70, 60, POINTER_FLAG_UP);
            assert_eq!(input::InjectTouchInput(1, c1_down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, c1_upd.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, c1_up.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, c2_down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, c2_up.as_ptr()), TRUE);
            b_tx.send(RecvOp::PathB1SetupAndCapture).unwrap();
            let (pid_b1, _, _) = wait_with_sent_pump(&a_rx, Duration::from_secs(5));
            let mut got_b1 = Vec::new();
            while message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE) != FALSE {
                got_b1.push((m.message, (m.wparam & 0xffff) as u32));
            }
            assert!(CAPTURE_EVENTS.lock().unwrap().is_empty());
            assert_eq!(got_b1.len(), 4);
            assert!(got_b1.iter().all(|&(_, pid)| pid != pid_b1));
            assert_eq!(
                got_b1.iter().map(|&(msg, _)| msg).collect::<Vec<_>>(),
                [WM_POINTERENTER, WM_POINTERDOWN, WM_POINTERUP, WM_POINTERLEAVE]
            );

            // --- Path B2: Branch 2 stamps POINTER_FLAG_CAPTURECHANGED on down_frame ---
            assert_eq!(input::InjectTouchInput(1, c2_down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, c2_up.as_ptr()), TRUE);
            b_tx.send(RecvOp::PathB2RetainCheckFlagAndRelease).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), FALSE);
            assert!(CAPTURE_EVENTS.lock().unwrap().is_empty());

            // --- Path C: implicit capture on WM_POINTERUP release (pen contact) ---
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev, 0);
            let p_down = build_pen_pti(
                1,
                75,
                75,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let p_upd = build_pen_pti(
                1,
                78,
                75,
                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            let p_up = build_pen_pti(1, 78, 75, POINTER_FLAG_UP);
            assert_eq!(input::InjectSyntheticPointerInput(pen_dev, p_down.as_ptr(), 1), TRUE);
            assert_eq!(input::InjectSyntheticPointerInput(pen_dev, p_upd.as_ptr(), 1), TRUE);
            assert_eq!(input::InjectSyntheticPointerInput(pen_dev, p_up.as_ptr(), 1), TRUE);
            b_tx.send(RecvOp::ReassignN(2)).unwrap();
            let (pid_pen, _, _) = wait_with_sent_pump(&a_rx, Duration::from_secs(5));
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), TRUE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), TRUE);
            b_tx.send(RecvOp::PathCReleaseUp).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);
            assert_eq!(message::PeekMessageW(&mut m, hwnd_a, 0x245, 0x24a, PM_REMOVE), FALSE);
            {
                let evs = CAPTURE_EVENTS.lock().unwrap();
                assert_eq!(evs.len(), 1);
                assert_eq!(evs[0].hwnd, hwnd_a as usize);
                assert_eq!(evs[0].wparam, pid_pen as usize);
                assert_eq!(evs[0].lparam, hwnd_a as isize);
                assert!(evs[0].pen_ok);
                assert_ne!(evs[0].pen_flags & POINTER_FLAG_CAPTURECHANGED, 0);
                assert_eq!(evs[0].source, [IMDT_PEN, IMO_INJECTED]);
            }

            // --- Teardown safety: window destruction suppresses stale deferred notification ---
            CAPTURE_EVENTS.lock().unwrap().clear();
            let (hwnd_tmp, cls_tmp) =
                make_window_with_proc("del316_cap_tmp", 260, 20, 120, 120, proc);
            assert_eq!(NtUserDelegateInput(tid_b, 0, 0, hwnd_tmp, QS_POINTER), TRUE);
            let tmp_down = build_touch_info(
                1,
                310,
                60,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            );
            assert_eq!(input::InjectTouchInput(1, tmp_down.as_ptr()), TRUE);
            b_tx.send(RecvOp::ReassignN(2)).unwrap();
            let (pid_tmp, f_tmp, _) = wait_with_sent_pump(&a_rx, Duration::from_secs(5));
            assert_eq!(message::PeekMessageW(&mut m, hwnd_tmp, 0x245, 0x24a, PM_REMOVE), TRUE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd_tmp, 0x245, 0x24a, PM_REMOVE), TRUE);
            b_tx.send(RecvOp::CaptureOne(pid_tmp, f_tmp)).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);
            assert_eq!(message::pointer_capture_stats_for_test().1, 1);
            window::DestroyWindow(hwnd_tmp);
            assert_eq!(message::pointer_capture_stats_for_test().1, 0);
            let _ = message::PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE);
            assert!(CAPTURE_EVENTS.lock().unwrap().is_empty());
            let _ = class::UnregisterClassW(cls_tmp.as_ptr(), null_mut());

            // Device removal clears capture records belonging to that device.
            input::DestroySyntheticPointerDevice(pen_dev);
            let pen_dev2 = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev2, 0);
            let before_pen = message::pointer_capture_stats_for_test().0;
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev2, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(message::pointer_capture_stats_for_test().0, before_pen + 1);
            input::DestroySyntheticPointerDevice(pen_dev2);
            assert_eq!(message::pointer_capture_stats_for_test().0, before_pen);
            b_tx.send(RecvOp::CaptureAndReleaseDrain).unwrap();
            assert_eq!(wait_with_sent_pump(&a_rx, Duration::from_secs(5)).0, 1);

            assert_eq!(NtUserUndelegateInput(hwnd_a, ACTION_RELEASE), TRUE);
            b_tx.send(RecvOp::Stop).unwrap();
            t_b.join().unwrap();
            window::DestroyWindow(hwnd_a);
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }
}
