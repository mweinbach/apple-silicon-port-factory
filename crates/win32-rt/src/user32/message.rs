//! Per-thread message queues: Get/Peek/Post/Send/Dispatch, timers,
//! `MsgWaitForMultipleObjectsEx`.
//!
//! Queue state lives under the global kernel wait lock so a queue is just
//! another waitable for the generic wait machinery. Lock order: window data
//! locks may be held while taking the wait lock, never the reverse; no lock
//! is ever held while guest code (a window procedure) runs.
//!
//! Wake semantics follow Windows: `wake` collects the QS_* bits of
//! everything queued since the owning thread last scanned its queue, and a
//! blocking `GetMessage`/`WaitMessage`/`MsgWaitForMultipleObjects` sleeps
//! until a new bit arrives — messages that are already queued but filtered
//! out do not cause busy loops.

use super::*;
use crate::handles::{self, Guarded, KObject, WaitGuard, WaitResult, Waitable};
use crate::types::*;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use super::input::touch;
use crate::misc::win32u::delegate316::{self, PumpAction};
mod filter631;
mod input_state;
pub(crate) mod minuser585;
pub(super) use filter631::{invalidate_ancestry, on_ancestry_changed as on_window_ancestry_changed};
use input_state::{QueuedInput, SourceScope};
pub use input_state::GetCurrentInputMessageSource;
pub(crate) use input_state::in_touchpad_wheel;
#[cfg(target_os = "macos")]
pub(crate) use input_state::with_touchpad_wheel;
// @exports GetCurrentInputMessageSource

pub const QS_KEY: u32 = 0x0001;
pub const QS_MOUSEMOVE: u32 = 0x0002;
pub const QS_MOUSEBUTTON: u32 = 0x0004;
pub const QS_POSTMESSAGE: u32 = 0x0008;
pub const QS_TIMER: u32 = 0x0010;
pub const QS_PAINT: u32 = 0x0020;
pub const QS_SENDMESSAGE: u32 = 0x0040;
pub const QS_HOTKEY: u32 = 0x0080;
pub const QS_ALLPOSTMESSAGE: u32 = 0x0100;
pub const QS_RAWINPUT: u32 = 0x0400;
pub const QS_TOUCH: u32 = 0x0800;
pub const QS_POINTER: u32 = 0x1000;
pub const QS_MOUSE: u32 = QS_MOUSEMOVE | QS_MOUSEBUTTON;
pub const QS_INPUT: u32 = QS_MOUSE | QS_KEY | QS_RAWINPUT | QS_TOUCH | QS_POINTER;
pub const QS_ALLINPUT: u32 = QS_INPUT | QS_POSTMESSAGE | QS_TIMER | QS_PAINT | QS_HOTKEY | QS_SENDMESSAGE;
const QS_SMRESULT: u32 = 0x8000;
const QS_VALID_FLAGS: u32 = QS_ALLINPUT | QS_ALLPOSTMESSAGE | QS_TOUCH | QS_POINTER | QS_SMRESULT;

pub const PM_NOREMOVE: u32 = 0;
pub const PM_REMOVE: u32 = 1;

/// One queued hardware-input message (+ the characters AppKit produced for
/// a key press, consumed by `TranslateMessage`).
#[derive(Clone, Debug, Default)]
pub struct InputMsg {
    pub msg: MSG,
    pub chars: Vec<u16>,
    /// True once low-level hooks (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`) have
    /// already been evaluated for this hardware event.
    pub ll_checked: bool,
    /// Present only for guest SendInput packets, including zero extra info.
    pub(crate) injected: Option<super::input::inject::Injected>,
    /// Monotonic queue sequence assigned by [`Queue::post_input`].
    pub(crate) seq: u64,
}

#[derive(Clone, Copy, Debug)]
struct PostedMsg {
    msg: MSG,
    seq: u64,
}

static NEXT_MSG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A cross-thread `SendMessage`, or an internal closure the owning thread
/// must run (native window events).
pub enum Sent {
    Msg {
        hwnd: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        // ANSI conversion buffers must outlive an early ReplyMessage and
        // even a timeout while the recipient is running its window proc.
        text: Option<Vec<u16>>,
        reply: Option<Arc<Reply>>,
    },
    Call(Box<dyn FnOnce() + Send>),
}

pub struct Reply {
    callback: Option<callbacks::Completion>,
    result: Guarded<Option<(LRESULT, Option<Vec<u16>>)>>,
    obj_id: u64,
    last_signal: crate::wait_trace::LastSignalStamp,
}

impl KObject for Reply {
    fn type_name(&self) -> &'static str {
        "SendMessageReply"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}
impl Waitable for Reply {
    fn is_signaled(&self, g: &WaitGuard, _tid: u32) -> bool {
        self.result.get(g).is_some()
    }
    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
    fn wait_obj_kind(&self) -> crate::wait_trace::WaitObjKind {
        crate::wait_trace::WaitObjKind::MsgQueue
    }
    fn wait_obj_id(&self) -> u64 {
        self.obj_id
    }
    fn signal_stamp(&self) -> Option<&crate::wait_trace::LastSignalStamp> {
        Some(&self.last_signal)
    }
}

#[derive(Clone, Copy, Debug)]
struct Timer {
    hwnd: usize,
    id: usize,
    interval: u64,
    due: u64,
    notified: bool,
    change_pending: bool,
    proc_: usize,
    message: u32,
}

#[derive(Default)]
struct QState {
    sent: VecDeque<Sent>,
    posted: VecDeque<PostedMsg>,
    input: VecDeque<QueuedInput>,
    last_click: Option<MSG>,
    quit: Option<i32>,
    wake: u32,
    timers: Vec<Timer>,
    paint: Vec<usize>,
    input_event: Option<(Arc<handles::Event>, usize)>,
    minuser: bool,
    input_event_mask: u32,
    pump_hook_count: u32,
    qf_flags: u32,
    user_thread_flags: u32,
}

pub struct Queue {
    pub tid: u32,
    pub(crate) dispatcher_port: OnceLock<Arc<crate::kernel32::file::IoCompletionPort>>,
    pub(crate) dispatcher_windows: Mutex<[std::sync::Weak<window::Window>; 2]>,
    st: Guarded<QState>,
    has_sent: AtomicBool,
    has_work: AtomicBool,
    owner_attached: AtomicBool,
    pub(crate) wait_for_attach: AtomicBool,
    attach_pending: AtomicBool,
    last_pump: AtomicU64,
    waiting_for_input: AtomicU32,
    sending_to: AtomicUsize,
    input_blocked: AtomicBool,
    obj_id: u64,
    last_signal: crate::wait_trace::LastSignalStamp,
}

static QUEUES: OnceLock<Mutex<HashMap<u32, Arc<Queue>>>> = OnceLock::new();

pub(super) fn detach_current_queue() {
    let tid = crate::teb::thread_id();
    CURRENT.with(|c| c.borrow_mut().take());
    detach_queue(tid);
}

fn queues() -> &'static Mutex<HashMap<u32, Arc<Queue>>> {
    QUEUES.get_or_init(|| Mutex::new(HashMap::new()))
}

// Timers are not in GetGuiResources. Keep queue membership and timer
// publication stable through the USER handle census. Never wait for the
// queue registry under the wait lock.
pub(crate) fn without_timers(action: impl FnOnce() -> Option<bool>) -> Option<bool> {
    let guard = handles::wait_lock();
    let map = queues().try_lock().ok()?;
    if map.values().any(|q| !q.st.get(&guard).timers.is_empty()) {
        return Some(false);
    }
    action()
}

/// Retire an adopted thread's queue before its TEB is removed. This can be
/// called from TLS destruction. Avoid creating any TLS, touching the guest,
/// or dropping captured arguments under the queue registry lock. In-flight
/// sends retain their own Arc and observe detachment on their next wait.
pub(crate) fn detach_queue(tid: u32) {
    if tid == 0 {
        return;
    }
    crate::misc::win32u::retire_magnification_thread(tid);
    crate::misc::win32u::retire_iam_thread(tid);
    crate::misc::win32u::retire_dde_thread(tid);
    crate::misc::win32u::retire_activation_thread(tid);
    crate::misc::win32u::con294::retire_console_thread(tid);
    crate::misc::win32u::tsf295::retire_tsf_thread(tid);
    crate::misc::win32u::palm294::on_thread_exit(tid);
    crate::misc::win32u::ink323::on_thread_exit(tid);
    let Some(map) = QUEUES.get() else { return };
    let retired = {
        let mut map = crate::thread::defer_lock(map);
        if let Some(q) = map.get(&tid) {
            q.owner_attached.store(false, Ordering::Release);
        }
        // Registration rechecks the queue's attached flag under the
        // delegation lock. Retire before a replacement can take this TID.
        delegate316::on_thread_exit(tid);
        crate::misc::win32u::edgy376::on_thread_exit(tid);
        map.remove(&tid)
    };
    if let Some(q) = retired {
        filter631::retire(&q);
        minuser585::retire(&q);
        drop(q);
    }
    input::groups::retire(tid);
    touch::forget_thread(tid);
}

/// A forced exit skips guest callbacks and TLS cleanup. Retire queue
/// resources before publishing the exit, without running USER callbacks
/// on the terminating caller.
pub(crate) fn retire_terminated_queue(tid: u32) {
    let Some(map) = QUEUES.get() else { return };
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let queue = {
        let mut map = crate::thread::defer_lock(map);
        let queue = map.remove(&tid);
        if let Some(q) = &queue {
            q.owner_attached.store(false, Ordering::Release);
        }
        queue
    };
    if let Some(q) = queue {
        filter631::retire(&q);
        minuser585::retire(&q);
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Queue>>> = const { RefCell::new(None) };
    /// Characters of the key message most recently retrieved on this thread.
    static LAST_KEY: RefCell<Option<(MSG, Vec<u16>)>> = const { RefCell::new(None) };
    /// (time, pos) of the message most recently retrieved (GetMessageTime/Pos).
    static LAST_MSG: std::cell::Cell<(u32, POINT)> = const { std::cell::Cell::new((0, POINT { x: 0, y: 0 })) };
    /// Active stack of incoming inter-thread sent messages being processed on this thread.
    /// Each slot holds `Some(reply)` until answered early via `ReplyMessage` (which takes it
    /// to `None` and wakes the sender immediately) or when the window procedure returns.
    static ACTIVE_REPLIES: RefCell<Vec<(u32, Option<Arc<Reply>>, MSG)>> = const { RefCell::new(Vec::new()) };
    static MESSAGE_EXTRA: std::cell::Cell<LPARAM> = const { std::cell::Cell::new(0) };
}

fn now_ms() -> u64 {
    crate::kernel32::time::interrupt_time_100ns() / 10_000
}

/// The calling Win32 thread's queue, created on first use (as Windows
/// creates it on the first user32 call that needs one).
pub fn current_queue() -> Arc<Queue> {
    let tid = crate::teb::thread_id();
    CURRENT.with(|c| {
        if let Some(q) = &*c.borrow() {
            if q.tid == tid && q.owner_attached.load(Ordering::Acquire) {
                return q.clone();
            }
        }
        let q = queue_entry(tid, true);
        *c.borrow_mut() = Some(q.clone());
        q
    })
}

/// Queue of thread `tid`, if that thread has one.
pub fn queue_of(tid: u32) -> Option<Arc<Queue>> {
    crate::thread::defer_lock(queues()).get(&tid).cloned()
}

pub(crate) fn has_queue(tid: u32) -> bool {
    tid != 0 && crate::thread::defer_lock(queues()).contains_key(&tid)
}

pub(crate) fn thread_is_hung(tid: u32, timeout_ms: u32) -> bool {
    let Some(q) = queue_of(tid) else {
        return false;
    };
    let threshold = u64::from(if timeout_ms == 0 { 5000 } else { timeout_ms });
    q.waiting_for_input.load(Ordering::Acquire) == 0
        && now_ms().saturating_sub(q.last_pump.load(Ordering::Acquire)) >= threshold
}

pub(crate) fn do_init_message_pump_hook() -> BOOL {
    let q = current_queue();
    let g = handles::wait_lock();
    let st = q.st.get(&g);
    let Some(next) = st.pump_hook_count.checked_add(1) else {
        return FALSE;
    };
    st.pump_hook_count = next;
    TRUE
}

pub(crate) fn do_uninit_message_pump_hook() -> BOOL {
    let q = current_queue();
    let g = handles::wait_lock();
    let st = q.st.get(&g);
    if st.pump_hook_count == 0 {
        return FALSE;
    }
    st.pump_hook_count -= 1;
    TRUE
}

// ReactOS win32ss/user/ntuser/msgqueue.h user-modifiable QF_* queue flags.
const QF_USER_MASK: u32 = 0x0000_0004 // QF_FMENUSTATUSBREAK
    | 0x0000_0008 // QF_FMENUSTATUS
    | 0x0000_0010 // QF_FF10STATUS
    | 0x0000_0080 // QF_TABSWITCHING
    | 0x0000_4000; // QF_DIALOGACTIVE

pub(crate) fn set_thread_state(state: i32, mask: i32) -> u32 {
    let s = state as u32;
    let m = mask as u32;
    if (s & !QF_USER_MASK) != 0 || (m & !QF_USER_MASK) != 0 {
        return 0;
    }
    let q = current_queue();
    let g = handles::wait_lock();
    let st = q.st.get(&g);
    let prev = st.qf_flags;
    if s != 0 {
        st.qf_flags |= s & m;
    } else if m != 0 {
        st.qf_flags &= !m;
    }
    prev
}

pub(crate) fn query_thread_user_flags(tid: u32) -> u32 {
    let Some(q) = queue_of(tid) else {
        return 0;
    };
    let g = handles::wait_lock();
    q.st.get(&g).user_thread_flags
}

pub(crate) fn set_thread_user_flags(tid: u32, flags: u64) -> bool {
    const SETTABLE_FLAG: u64 = 0x0002_0000;
    if flags & !SETTABLE_FLAG != 0 {
        return false;
    }
    let q = queue_for(tid);
    let g = handles::wait_lock();
    let st = q.st.get(&g);
    st.user_thread_flags = (st.user_thread_flags & !(SETTABLE_FLAG as u32)) | (flags as u32);
    true
}

pub(crate) fn validate_timer_callback(proc_: usize) -> BOOL {
    if proc_ == 0 {
        return FALSE;
    }
    // Snapshot queue Arcs before acquiring the global wait lock so we never
    // nest `wait_lock()` inside `queues().lock()`.
    let snapshot: Vec<Arc<Queue>> = crate::thread::defer_lock(queues())
        .values()
        .cloned()
        .collect();
    let g = handles::wait_lock();
    let found = snapshot.iter().any(|q| {
        q.st.get(&g)
            .timers
            .iter()
            .any(|t| t.message == wm::TIMER && t.proc_ == proc_)
    });
    found as BOOL
}

/// Queue of thread `tid`, creating it if that thread has not pumped messages yet.
pub fn queue_for(tid: u32) -> Arc<Queue> {
    queue_entry(tid, false)
}

fn queue_entry(tid: u32, attach: bool) -> Arc<Queue> {
    let mut map = crate::thread::defer_lock(queues());
    let q = map
        .entry(tid)
        .or_insert_with(|| {
            Arc::new(Queue {
                tid,
                dispatcher_port: OnceLock::new(),
                dispatcher_windows: Mutex::default(),
                st: Guarded::new(QState::default()),
                has_sent: AtomicBool::new(false),
                has_work: AtomicBool::new(false),
                // An input producer can reserve a queue before its owner
                // pumps events. Reserving a stale TID must not revive it.
                owner_attached: AtomicBool::new(tid != 0 && tid == crate::teb::current_tid()),
                wait_for_attach: AtomicBool::new(false),
                attach_pending: AtomicBool::new(false),
                last_pump: AtomicU64::new(now_ms()),
                waiting_for_input: AtomicU32::new(0),
                sending_to: AtomicUsize::new(0),
                input_blocked: AtomicBool::new(false),
                obj_id: crate::wait_trace::next_object_id(),
                last_signal: crate::wait_trace::LastSignalStamp::new(),
            })
        });
    if attach {
        q.owner_attached.store(true, Ordering::Release);
    }
    q.clone()
}

/// Coordinate attachment with detach_queue. The callback only edits the
/// input group table and never acquires a window, queue or wait lock.
pub(super) fn with_input_queues(
    from: u32,
    to: u32,
    attach: impl FnOnce() -> Result<bool, u32>,
) -> Result<(), u32> {
    let map = crate::thread::defer_lock(queues());
    if [from, to].iter().all(|tid| {
        map.get(tid).is_some_and(|queue| queue.owner_attached.load(Ordering::Acquire))
    }) {
        if attach()? {
            let endpoints = [map[&to].clone(), map[&from].clone()];
            for q in &endpoints {
                q.attach_pending.store(true, Ordering::Release);
            }
            drop(map);
            for q in endpoints {
                let g = handles::wait_lock();
                if q.wait_for_attach.load(Ordering::Acquire)
                    && q.attach_pending.load(Ordering::Acquire)
                    && q.owner_attached.load(Ordering::Acquire)
                {
                    if let Some((ev, _)) = &q.st.get(&g).input_event {
                        ev.set();
                    }
                    drop(g);
                    q.notify_dispatch();
                }
            }
        }
        Ok(())
    } else {
        Err(e::INVALID_PARAMETER)
    }
}

fn thread_alive(tid: u32) -> bool {
    match crate::thread::find_by_tid(tid) {
        Some(t) => t.exit_code().is_none(),
        // Adopted threads have no ThreadObj. A queue reserved by a
        // producer alone is not evidence that its recipient is alive.
        None => queue_of(tid).is_some_and(|q| q.owner_attached.load(Ordering::Acquire)),
    }
}

fn input_bits(m: u32) -> u32 {
    match m {
        wm::INPUT => QS_RAWINPUT,
        0x0119 | 0x0240 => QS_TOUCH, // WM_GESTURE, WM_TOUCH
        0x0245..=0x024a => QS_POINTER,
        wm::MOUSEMOVE => QS_MOUSEMOVE,
        m if (wm::MOUSEFIRST..=wm::MOUSELAST).contains(&m) => QS_MOUSEBUTTON,
        _ => QS_KEY,
    }
}

/// Win32 USER objects and message queues are local to this process.
/// IsGUIThread(FALSE) must not create the queue just to inspect it.
pub unsafe extern "win64" fn IsGUIThread(convert: BOOL) -> BOOL {
    if convert != FALSE {
        current_queue();
        TRUE
    } else {
        queue_of(crate::teb::thread_id()).is_some() as BOOL
    }
}

pub unsafe extern "win64" fn IsHungAppWindow(hwnd: HWND) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    queue_of(w.tid).is_some_and(|q| q.hung()) as BOOL
}

struct InputWait<'a>(&'a Queue);

impl Drop for InputWait<'_> {
    fn drop(&mut self) {
        self.0.last_pump.store(now_ms(), Ordering::Release);
        self.0.waiting_for_input.fetch_sub(1, Ordering::Release);
    }
}

impl Queue {
    pub(super) fn acknowledge_attach(&self) {
        self.attach_pending.store(false, Ordering::Release);
    }

    fn input_wait(&self) -> InputWait<'_> {
        self.waiting_for_input.fetch_add(1, Ordering::Release);
        InputWait(self)
    }

    // IsHungAppWindow uses a 5 second pump timeout. Waiting for new input
    // counts as responsive even when an idle desktop has not had events.
    fn hung(&self) -> bool {
        self.waiting_for_input.load(Ordering::Acquire) == 0
            && now_ms().saturating_sub(self.last_pump.load(Ordering::Acquire)) >= 5000
    }

    fn push(&self, f: impl FnOnce(&mut QState) -> u32) {
        let g = handles::wait_lock();
        let st = self.st.get(&g);
        let bits = f(st);
        self.set_wake_bits(st, bits);
        self.has_work.store(true, Ordering::Release);
        drop(g);
        self.notify_dispatch();
    }

    // Serialize delivery with mask resets and unbinding a borrowed event.
    fn set_wake_bits(&self, st: &mut QState, bits: u32) {
        st.wake |= bits;
        if bits != 0 {
            self.has_work.store(true, Ordering::Release);
        }
        if bits & st.input_event_mask != 0 && self.owner_attached.load(Ordering::Acquire) {
            if let Some((ev, _)) = &st.input_event {
                ev.set();
            }
        }
    }

    /// Wake the owner to check its existing dispatch work. Queue waiters
    /// still evaluate their masks under the wait lock. A notification alone
    /// must neither manufacture a posted message nor set new QS bits.
    pub(crate) fn notify_dispatch(&self) {
        let wake = if crate::wait_trace::enabled() {
            Some(crate::wait_trace::record_signal_and_stamp(
                crate::wait_trace::WaitObjKind::MsgQueue,
                self.obj_id,
                0,
                crate::wait_trace::SignalContext::user_message(),
                crate::wait_trace::SIG_NOTIFY,
                0,
                Some(&self.last_signal),
            ))
        } else {
            None
        };
        handles::notify_object_key_with_wake(self as *const Queue as usize, usize::MAX, wake.as_ref());
    }

    pub fn post(&self, m: MSG) {
        let seq = NEXT_MSG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.push(|st| {
            st.posted.push_back(PostedMsg { msg: m, seq });
            QS_POSTMESSAGE | QS_ALLPOSTMESSAGE
        });
    }

    /// Queue a hardware input message. Consecutive `WM_MOUSEMOVE`s for the
    /// same window and button state are coalesced, as on Windows.
    pub fn post_input(&self, m: InputMsg) {
        self.post_input_with_source(m, false);
    }

    pub(super) fn post_input_with_source(&self, mut packet: InputMsg, system: bool) {
        if self.input_blocked.load(Ordering::Acquire) {
            return;
        }
        packet.seq = NEXT_MSG_SEQ.fetch_add(1, Ordering::Relaxed);
        let queued = QueuedInput::new(packet, system);
        self.push(|st| {
            let m = &queued.packet;
            let bits = input_bits(m.msg.message);
            if m.msg.message == wm::MOUSEMOVE && !m.injected.is_some_and(|i| i.no_coalesce) {
                if let Some(last) = st.input.back_mut() {
                    if last.packet.msg.message == wm::MOUSEMOVE && last.packet.msg.hwnd == m.msg.hwnd
                        && last.packet.msg.wparam == m.msg.wparam
                        && !last.packet.injected.is_some_and(|i| i.no_coalesce)
                    {
                        *last = queued;
                        return bits;
                    }
                }
            }
            st.input.push_back(queued);
            bits
        });
    }

    /// Publish the complete window-specific frame under one queue lock. A
    /// receiver may discard the rest as soon as it retrieves the first packet.
    pub(super) fn post_pointer_frame(&self, events: Vec<MSG>, frame: Arc<touch::Frame>) {
        if events.is_empty() || self.input_blocked.load(Ordering::Acquire) {
            return;
        }
        if delegate316::intercept_pointer_frame(self.tid, &events, &frame, frame.source()) {
            return;
        }
        self.enqueue_pointer_packets(events, frame, false);
    }

    pub(crate) fn has_owner(&self) -> bool {
        self.owner_attached.load(Ordering::Acquire)
    }

    pub(crate) fn wake_delegated_input(&self) {
        self.push(|_| QS_POINTER);
    }

    /// Reassignment must not route the same packet back to the delegate.
    pub(crate) fn post_delegated_pointer(&self, msg: MSG, frame: Arc<touch::Frame>) {
        if !self.input_blocked.load(Ordering::Acquire) {
            self.enqueue_pointer_packets([msg], frame, true);
        }
    }

    fn enqueue_pointer_packets(
        &self,
        events: impl IntoIterator<Item = MSG>,
        frame: Arc<touch::Frame>,
        from_delegation: bool,
    ) {
        let source = frame.source();
        let packets = events.into_iter().map(|msg| {
            let mut queued = QueuedInput::new(InputMsg { msg, ll_checked: true, ..Default::default() }, false);
            queued.source = source;
            queued.frame = Some(frame.clone());
            queued.from_delegation = from_delegation;
            queued
        }).collect::<Vec<_>>();
        self.push(|st| {
            let mut bits = 0;
            for mut packet in packets {
                packet.packet.seq = NEXT_MSG_SEQ.fetch_add(1, Ordering::Relaxed);
                bits |= input_bits(packet.packet.msg.message);
                st.input.push_back(packet);
            }
            bits
        });
    }

    /// Retail `DelegateDiscardMessages` (`win32kfull.sys` `0x13ad78`):
    /// removes queued reassigned (`from_delegation`) `WM_POINTER*` messages
    /// for `(pointer_id, down_frame_id, hwnd)`, stopping on a different-frame
    /// `WM_POINTERDOWN`, a hover `WM_POINTERUPDATE` without `IN_CONTACT`, or
    /// immediately after deleting `WM_POINTERUP`.
    pub(crate) fn capture_delegated_pointer(
        &self,
        pointer_id: u16,
        down_frame_id: u32,
        owner: &CaptureCandidate,
        authorized: impl FnOnce() -> bool,
    ) {
        let g = handles::wait_lock();
        if !self.has_owner() || !authorized() {
            return;
        }
        let Some(notify) = touch::capture::commit_delegate_capture((pointer_id, down_frame_id), owner)
        else { return };
        let input = &mut self.st.get(&g).input;
        let mut started = notify;
        let mut stopped = false;
        input.retain(|item| {
            let m = &item.packet.msg;
            if stopped || m.hwnd != owner.hwnd
                || !matches!(m.message, 0x0245..=0x0247 | 0x0249 | 0x024a)
                || !item.from_delegation
                || m.wparam as u16 != pointer_id
            {
                return true;
            }
            let Some(frame) = &item.frame else { return true };
            let id = u32::from(pointer_id);
            if started && ((m.message == 0x0246 && frame.frame_id(id) != down_frame_id)
                || (m.message == 0x0245 && ((m.wparam >> 16) & 0x4) == 0))
            {
                stopped = true;
                return true;
            }
            if frame.target() != owner.hwnd || frame.down_frame_id(id) != down_frame_id {
                return true;
            }
            started |= matches!(m.message, 0x0246 | 0x0249) && frame.frame_id(id) == down_frame_id;
            if started && m.message == 0x0247 {
                stopped = true;
            }
            !started
        });
        drop(g);
        if notify {
            self.wake_delegated_input();
        }
    }

    pub(super) fn discard_pointer_frame(&self, frame: &Arc<touch::Frame>) {
        let g = handles::wait_lock();
        self.st.get(&g).input.retain(|item| {
            // Legacy WM_TOUCH handles have their own lifetime and ownership.
            item.packet.msg.message == touch::WM_TOUCH
                || !item.frame.as_ref().is_some_and(|f| Arc::ptr_eq(f, frame))
        });
    }

    pub fn send_item(&self, s: Sent) {
        self.push(|st| {
            st.sent.push_back(s);
            self.has_sent.store(true, Ordering::Release);
            QS_SENDMESSAGE
        });
    }

    /// Run `f` on the owning thread the next time it looks at its queue.
    pub fn call(&self, f: impl FnOnce() + Send + 'static) {
        self.send_item(Sent::Call(Box::new(f)));
    }

    pub fn post_quit(&self, code: i32) {
        self.push(|st| {
            st.quit = Some(code);
            QS_POSTMESSAGE | QS_ALLPOSTMESSAGE
        });
    }

    pub fn invalidate(&self, hwnd: usize) {
        self.push(|st| {
            if !st.paint.contains(&hwnd) {
                st.paint.push(hwnd);
            }
            QS_PAINT
        });
    }

    pub fn validate(&self, hwnd: usize) {
        let g = handles::wait_lock();
        self.st.get(&g).paint.retain(|&h| h != hwnd);
    }

    /// Forget everything queued for a destroyed window.
    pub fn purge_window(&self, hwnd: usize) {
        let g = handles::wait_lock();
        let st = self.st.get(&g);
        st.posted.retain(|m| m.msg.hwnd != hwnd);
        st.input.retain(|m| m.packet.msg.hwnd != hwnd);
        st.paint.retain(|&h| h != hwnd);
        st.timers.retain(|t| t.hwnd != hwnd);
        sync_timer_wake(st);
    }
}

fn sync_timer_wake(st: &mut QState) {
    if !st.timers.iter().any(|t| t.change_pending) {
        st.wake &= !QS_TIMER;
    }
}

/// `MsgWaitForMultipleObjects` participant: signaled when new messages of
/// the given kinds arrived since the last scan (or, with
/// `MWMO_INPUTAVAILABLE`, when any such message is queued).
struct QueueWaiter {
    q: Arc<Queue>,
    mask: u32,
    any_available: bool,
    wait_for_attach: bool,
}

impl KObject for QueueWaiter {
    fn type_name(&self) -> &'static str {
        "MessageQueue"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for QueueWaiter {
    fn is_signaled(&self, g: &WaitGuard, _tid: u32) -> bool {
        if self.wait_for_attach && self.q.attach_pending.load(Ordering::Acquire) {
            return true;
        }
        let st = self.q.st.get(g);
        if !st.sent.is_empty() && self.mask & QS_SENDMESSAGE != 0 {
            return true;
        }
        if st.wake & self.mask != 0 {
            return true;
        }
        if self.any_available {
            return status_bits(st, self.q.tid) & self.mask != 0;
        }
        false
    }
    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
    fn wait_key(&self) -> usize {
        Arc::as_ptr(&self.q) as usize
    }
    fn wait_obj_kind(&self) -> crate::wait_trace::WaitObjKind {
        crate::wait_trace::WaitObjKind::MsgQueue
    }
    fn wait_obj_id(&self) -> u64 {
        self.q.obj_id
    }
    fn signal_stamp(&self) -> Option<&crate::wait_trace::LastSignalStamp> {
        Some(&self.q.last_signal)
    }
}

/// Blocking `GetMessage` waiter: preserves `QS_TIMER` changes belonging to
/// timers excluded by `filter` without spinning on them.
struct RetrieveWaiter {
    q: Arc<Queue>,
    filter: filter631::PreparedFilter,
    timers: bool,
}

impl KObject for RetrieveWaiter {
    fn type_name(&self) -> &'static str {
        "MessageQueue"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for RetrieveWaiter {
    fn is_signaled(&self, g: &WaitGuard, _tid: u32) -> bool {
        if !self.filter.is_current() {
            return true;
        }
        let st = self.q.st.get(g);
        if !st.sent.is_empty() {
            return true;
        }
        if st.wake & (QS_ALLINPUT & !QS_TIMER) != 0 {
            return true;
        }
        if self.timers && st.wake & QS_TIMER != 0 {
            return st
                .timers
                .iter()
                .any(|t| t.change_pending && self.filter.timer_ok(t));
        }
        false
    }
    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
    fn wait_key(&self) -> usize {
        Arc::as_ptr(&self.q) as usize
    }
    fn wait_obj_kind(&self) -> crate::wait_trace::WaitObjKind {
        crate::wait_trace::WaitObjKind::MsgQueue
    }
    fn wait_obj_id(&self) -> u64 {
        self.q.obj_id
    }
    fn signal_stamp(&self) -> Option<&crate::wait_trace::LastSignalStamp> {
        Some(&self.q.last_signal)
    }
}

fn status_bits(st: &QState, tid: u32) -> u32 {
    status_bits_at(st, tid, now_ms())
}

fn status_bits_at(st: &QState, tid: u32, now: u64) -> u32 {
    let mut b = 0;
    if delegate316::has_queued_for_thread(tid) || touch::capture::has_pending_capture_notify(tid) {
        b |= QS_POINTER;
    }
    if !st.sent.is_empty() {
        b |= QS_SENDMESSAGE;
    }
    if !st.posted.is_empty() || st.quit.is_some() {
        b |= QS_POSTMESSAGE | QS_ALLPOSTMESSAGE;
    }
    for m in &st.input {
        b |= input_bits(m.packet.msg.message);
    }
    if !st.paint.is_empty() {
        b |= QS_PAINT;
    }
    if st.timers.iter().any(|t| t.due <= now) {
        b |= QS_TIMER;
    }
    b
}

/// Get/PeekMessage filter.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    pub hwnd: usize,
    pub min: u32,
    pub max: u32,
    /// QS_* categories (from PM_QS_*); QS_ALLINPUT when unrestricted.
    pub kinds: u32,
}

impl Filter {
    pub(super) fn msg_ok(&self, m: u32) -> bool {
        (self.min == 0 && self.max == 0) || (m >= self.min && m <= self.max)
    }
}

fn complete_reply(rep: Arc<Reply>, r: LRESULT, text: Option<Vec<u16>>) {
    if let Some(callback) = &rep.callback {
        callback.enqueue(r);
        return;
    }
    let g = handles::wait_lock();
    *rep.result.get(&g) = Some((r, text));
    drop(g);
    let wake = if crate::wait_trace::enabled() {
        Some(crate::wait_trace::record_signal_and_stamp(
            crate::wait_trace::WaitObjKind::MsgQueue,
            rep.obj_id,
            0,
            crate::wait_trace::SignalContext::user_message(),
            crate::wait_trace::SIG_NOTIFY,
            0,
            Some(&rep.last_signal),
        ))
    } else {
        None
    };
    handles::notify_object_key_with_wake(&*rep as *const Reply as usize, usize::MAX, wake.as_ref());
}

fn run_sent(s: Sent) {
    match s {
        Sent::Call(f) => f(),
        Sent::Msg { hwnd, msg, wparam, lparam, mut text, reply } => {
            let lparam = text.as_mut().map_or(lparam, |b| b.as_mut_ptr() as LPARAM);
            let _source = SourceScope::enter([0, 0]);
            struct ReplyPopGuard;
            impl Drop for ReplyPopGuard {
                fn drop(&mut self) {
                    if let Some((_, Some(rep), _)) = ACTIVE_REPLIES.with(|v| v.borrow_mut().pop()) {
                        complete_reply(rep, 0, None);
                    }
                }
            }
            let kind = match &reply {
                Some(rep) if rep.callback.is_some() => ISMEX_CALLBACK,
                Some(_) => ISMEX_SEND,
                None => ISMEX_NOTIFY,
            };
            let sent_msg = MSG {
                hwnd,
                message: msg,
                wparam,
                lparam,
                time: tick_ms(),
                pt: cursor_point(),
                l_private: 0,
            };
            ACTIVE_REPLIES.with(|v| v.borrow_mut().push((kind, reply, sent_msg)));
            let guard = ReplyPopGuard;
            super::misc::dispatch_callwndproc_hook(hwnd, msg, wparam, lparam, false);
            let r = super::window::call_window_proc(hwnd, msg, wparam, lparam);
            let pending = ACTIVE_REPLIES.with(|v| v.borrow_mut().pop()).and_then(|(_, reply, _)| reply);
            std::mem::forget(guard);
            if let Some(rep) = pending {
                complete_reply(rep, r, text);
            }
        }
    }
}

/// Dispatch every pending incoming sent message / internal call.
pub fn process_sent(q: &Queue) -> bool {
    q.last_pump.store(now_ms(), Ordering::Release);
    if !q.has_sent.load(Ordering::Acquire) {
        return false;
    }
    let mut any = false;
    loop {
        let item = {
            let g = handles::wait_lock();
            let popped = q.st.get(&g).sent.pop_front();
            if popped.is_none() {
                q.has_sent.store(false, Ordering::Release);
            }
            popped
        };
        match item {
            Some(s) => {
                any = true;
                run_sent(s)
            }
            None => return any,
        }
    }
}

pub(crate) fn with_delegate_frame<R>(frame: Arc<touch::Frame>, f: impl FnOnce() -> R) -> R {
    let _source = SourceScope::enter(frame.source());
    touch::with_frame(frame, f)
}

pub(crate) use touch::capture::CaptureCandidate;

pub(crate) fn peek_delegate_capture_candidate(
    pointer_id: u16,
    down_frame_id: u32,
    caller_tid: Option<u32>,
) -> Option<CaptureCandidate> {
    touch::capture::peek_delegate_capture_candidate(pointer_id, down_frame_id, caller_tid)
}

const MAX_CAPTURE_NOTIFY_DEPTH: u32 = 16;

thread_local! {
    static CAPTURE_NOTIFY_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Retail `xxxProcessDelegateCapturedPointers` (`win32kfull.sys` `0x18bcb0`) ->
/// `xxxNotifyCaptureChangeIfCaptured` (`0x18bd40`).
///
/// Runs synchronously on `tid` inside `retrieve()` whenever both `QS_INPUT` and
/// `QS_SENDMESSAGE` are in the wake mask. Never holds `handles::wait_lock()`,
/// `CAPTURE`, or `DELEGATION` while invoking guest `WndProc` or hooks.
fn process_delegate_captured_pointers(tid: u32) {
    if !touch::capture::has_pending_capture_notify(tid) {
        return;
    }
    let depth = CAPTURE_NOTIFY_DEPTH.with(|d| d.get());
    if depth >= MAX_CAPTURE_NOTIFY_DEPTH {
        return;
    }
    struct DepthGuard(u32);
    impl Drop for DepthGuard {
        fn drop(&mut self) {
            CAPTURE_NOTIFY_DEPTH.with(|d| d.set(self.0));
        }
    }
    CAPTURE_NOTIFY_DEPTH.with(|d| d.set(depth + 1));
    let _guard = DepthGuard(depth);

    while let Some(notif) = touch::capture::pop_pending_capture_notify(tid) {
        let live_ok = || notif.weak.upgrade().is_some_and(|expected| {
            window::get(notif.hwnd).is_some_and(|live| {
                Arc::ptr_eq(&live, &expected) && live.tid == tid && !live.data().destroying
            })
        });
        if !live_ok() {
            continue;
        }
        let wp = notif.pointer_id as WPARAM;
        let lp = notif.hwnd as LPARAM;
        let source = notif.frame.source();
        let _source = SourceScope::enter(source);
        touch::with_frame(notif.frame, || {
            super::misc::dispatch_callwndproc_hook(
                notif.hwnd,
                touch::WM_POINTERCAPTURECHANGED,
                wp,
                lp,
                false,
            );
            if !live_ok() {
                return;
            }
            let _ = super::window::call_window_proc(
                notif.hwnd,
                touch::WM_POINTERCAPTURECHANGED,
                wp,
                lp,
            );
        });
    }
}

enum Found {
    Posted(PostedMsg),
    Synthetic(MSG),
    Input(QueuedInput, MSG),
}

fn clear_matching_timer_changes(st: &mut QState, f: &filter631::PreparedFilter) {
    for t in &mut st.timers {
        if f.timer_ok(t) {
            t.change_pending = false;
        }
    }
    sync_timer_wake(st);
}

/// Core of GetMessage/PeekMessage. Returns `None` if nothing matched and
/// `wait` is false.
pub fn retrieve(f: Filter, remove: bool, wait: bool) -> Option<MSG> {
    let q = current_queue();
    // 26100 win32kfull, 2d617..2d652 and 751bc: a filter excluding a
    // notified timer by range, hwnd, or WM_TIMER vs WM_SYSTIMER must not
    // consume its QS_TIMER change or busy-spin a blocking wait.
    let timers = f.kinds & QS_TIMER != 0 && (f.msg_ok(wm::TIMER) || f.msg_ok(WM_SYSTIMER));
    let mut compiled = filter631::PreparedFilter::prepare(f);
    loop {
        // Sent messages are always processed by Get/Peek, whatever the filter.
        process_sent(&q);
        // Retail xxxRealInternalGetMessage (0x751dc..0x751f2): synchronously
        // deliver deferred WM_POINTERCAPTURECHANGED notifications whenever both
        // QS_INPUT (0x1c07) and QS_SENDMESSAGE (0x40) are in the wake mask.
        if (f.kinds & QS_INPUT) != 0 && (f.kinds & QS_SENDMESSAGE) != 0 {
            process_delegate_captured_pointers(q.tid);
        }
        // Tracking can post a leave / hover event. Never call it while
        // holding the kernel wait lock or the window registry.
        let tracking = window::poll_window_timers();
        if !wait
            && !q.has_work.load(Ordering::Acquire)
            && !(f.kinds & QS_POINTER != 0 && delegate316::has_queued_for_thread(q.tid))
        {
            return None;
        }
        // Refresh the off-WAIT_LOCK descendant snapshot if ancestry changed.
        compiled.refresh_if_stale();
        let (found, check_delegate) = {
            let g = handles::wait_lock();
            if !compiled.is_current() {
                continue;
            }
            let st = q.st.get(&g);
            let mut found = scan(st, &compiled, remove);
            let check_delegate = found.is_none()
                && f.kinds & QS_POINTER != 0
                && delegate316::has_queued_for_thread(q.tid);
            st.wake &= QS_TIMER;
            if !check_delegate {
                clear_matching_timer_changes(st, &compiled);
                if found.is_none() {
                    found = scan_synthetic(st, &compiled, remove);
                }
                if found.is_none()
                    && st.sent.is_empty()
                    && st.posted.is_empty()
                    && st.input.is_empty()
                    && st.quit.is_none()
                    && st.paint.is_empty()
                    && st.timers.is_empty()
                    && st.wake == 0
                {
                    q.has_work.store(false, Ordering::Release);
                }
            }
            // Pointer packets bypass mouse/keyboard hooks. Record removal
            // before the delegate can discard the rest of this generation.
            if remove {
                if let Some(Found::Input(queued, m)) = &found {
                    if let Some(frame) = &queued.frame {
                        touch::capture::on_owner_retrieved(q.tid, m, frame);
                    }
                }
            }
            (found, check_delegate)
        };
        // Check the delegate before synthetic paint/timer messages. Clear
        // wake bits only once, above, so an arrival during the pump wakes us.
        if check_delegate {
            match unsafe { delegate316::pump_delegated_input(q.tid, f.hwnd, f.min, f.max, remove) } {
                PumpAction::None => {}
                PumpAction::Handled => continue,
                PumpAction::Deliver { msg, frame, source } => {
                    {
                        let g = handles::wait_lock();
                        if compiled.is_current() {
                            clear_matching_timer_changes(q.st.get(&g), &compiled);
                        }
                    }
                    SourceScope::enter(source).accept();
                    touch::accept(Some(frame));
                    MESSAGE_EXTRA.with(|v| v.set(0));
                    note_retrieved(&msg);
                    return Some(msg);
                }
            }
        }
        let found = match found {
            Some(found) => Some(found),
            None if check_delegate => {
                let g = handles::wait_lock();
                if !compiled.is_current() {
                    continue;
                }
                let st = q.st.get(&g);
                clear_matching_timer_changes(st, &compiled);
                scan_synthetic(st, &compiled, remove)
            }
            None => None,
        };
        match found {
            Some(Found::Posted(p)) => {
                let source = SourceScope::enter([0, 0]);
                if super::input::filter_posted_msg(&p.msg, remove) {
                    if !remove {
                        let g = handles::wait_lock();
                        q.st.get(&g).posted.retain(|x| x.seq != p.seq);
                    }
                    continue;
                }
                source.accept();
                super::input::touch::accept(None);
                note_retrieved(&p.msg);
                return Some(p.msg);
            }
            Some(Found::Synthetic(m)) => {
                SourceScope::enter([0, 0]).accept();
                super::input::touch::accept(None);
                if remove && m.message == wm::PAINT {
                    super::window::consume_internal_paint(m.hwnd);
                }
                note_retrieved(&m);
                return Some(m);
            }
            Some(Found::Input(queued, mut m)) => {
                let source = SourceScope::enter(queued.source);
                let i = queued.packet;
                if super::input::filter_input_msg(&m, &i.msg, remove, i.ll_checked, i.injected) {
                    if !remove {
                        let g = handles::wait_lock();
                        q.st.get(&g).input.retain(|x| x.packet.seq != i.seq);
                    }
                    continue;
                }
                if !remove && !i.ll_checked {
                    let g = handles::wait_lock();
                    if let Some(entry) = q.st.get(&g).input.iter_mut().find(|x| x.packet.seq == i.seq) {
                        entry.packet.ll_checked = true;
                    }
                }
                source.accept();
                super::input::touch::accept(queued.frame);
                MESSAGE_EXTRA.with(|v| v.set(i.injected.map_or(0, |packet| packet.extra as LPARAM)));
                note_retrieved(&m);
                if remove {
                    window::track_mouse_move(&m);
                    super::input::on_input_retrieved(&m);
                    if m.hwnd != 0 && matches!(m.message, wm::KEYDOWN | wm::KEYUP | wm::SYSKEYDOWN | wm::SYSKEYUP)
                        && unsafe { crate::misc::imm32::process_hot_key(
                            m.hwnd as HWND, m.wparam as u32, matches!(m.message, wm::KEYUP | wm::SYSKEYUP),
                        ) }
                    {
                        continue;
                    }
                    if matches!(m.message, wm::KEYDOWN | wm::KEYUP) && m.hwnd != 0 {
                        // Physical key state and hooks see the original key.
                        // A guest IME runs only on removal by the owner,
                        // after the queue lock and native event path are clear.
                        let hkl = unsafe { super::input::GetKeyboardLayout(0) };
                        if hkl != 0x0409_0409 && unsafe {
                            crate::misc::imm32::ImmProcessKey(
                                m.hwnd as HWND, hkl, m.wparam as u32, m.lparam, 0,
                            )
                        } != FALSE {
                            m.wparam = 0xe5; // VK_PROCESSKEY
                        }
                    }
                    if matches!(m.message, wm::KEYDOWN | wm::SYSKEYDOWN) {
                        LAST_KEY.with(|k| *k.borrow_mut() = Some((m, i.chars)));
                    }
                }
                return Some(m);
            }
            None => {}
        }
        if !wait {
            return None;
        }
        let timeout = {
            let g = handles::wait_lock();
            if !compiled.is_current() {
                continue;
            }
            let st = q.st.get(&g);
            if !st.sent.is_empty()
                || ((f.kinds & QS_INPUT) != 0
                    && (f.kinds & QS_SENDMESSAGE) != 0
                    && CAPTURE_NOTIFY_DEPTH.with(|d| d.get() < MAX_CAPTURE_NOTIFY_DEPTH)
                    && touch::capture::has_pending_capture_notify(q.tid))
            {
                continue;
            }
            let now = now_ms();
            // An overdue timer outside this filter cannot satisfy the
            // wait. Including it would turn a blocking GetMessage into a spin.
            let next = st.timers.iter()
                .filter(|t| timers && compiled.timer_ok(t))
                .map(|t| t.due.saturating_sub(now))
                .min()
                .map_or(INFINITE, |d| d.min(u32::MAX as u64 - 1) as u32);
            if next == 0 {
                continue;
            }
            next
        };
        let _filtered_waiter = compiled.register_waiter(&q);
        let w: Arc<dyn KObject> = Arc::new(RetrieveWaiter {
            q: q.clone(),
            filter: compiled.clone(),
            timers,
        });
        let _waiting = q.input_wait();
        idle::before_wait(&q, timeout.min(tracking));
        let _ = handles::wait_for(&[w], false, timeout.min(tracking), false);
    }
}

fn scan(st: &mut QState, f: &filter631::PreparedFilter, remove: bool) -> Option<Found> {
    if f.raw.kinds & (QS_POSTMESSAGE | QS_ALLPOSTMESSAGE) != 0 {
        if let Some(i) = st.posted.iter().position(|m| f.ok(&m.msg)) {
            let m = if remove { st.posted.remove(i).unwrap() } else { st.posted[i] };
            return Some(Found::Posted(m));
        }
    }
    if f.raw.kinds & QS_INPUT != 0 {
        if let Some((i, msg)) = st.input.iter().enumerate().find_map(|(i, queued)| {
            let m = queued.logical(st.last_click);
            (f.ok(&m) && f.raw.kinds & input_bits(m.message) != 0).then_some((i, m))
        }) {
            let packet = if remove {
                input_state::update_click(&mut st.last_click, msg);
                st.input.remove(i).unwrap()
            } else {
                st.input[i].clone()
            };
            return Some(Found::Input(packet, msg));
        }
    }
    None
}

fn scan_synthetic(st: &mut QState, f: &filter631::PreparedFilter, remove: bool) -> Option<Found> {
    if let Some(code) = st.quit {
        // WM_QUIT is returned regardless of the hwnd/message-range filter.
        if f.raw.kinds & QS_POSTMESSAGE != 0 {
            if remove {
                st.quit = None;
            }
            let m = MSG { message: wm::QUIT, wparam: code as isize as usize, time: tick_ms(), ..Default::default() };
            return Some(Found::Synthetic(m));
        }
    }
    if f.raw.kinds & QS_PAINT != 0 && f.raw.msg_ok(wm::PAINT) {
        if let Some(&h) = st.paint.iter().find(|&&h| f.hwnd_ok(h)) {
            // WM_PAINT is never removed; it is generated until validated.
            return Some(Found::Synthetic(MSG { hwnd: h, message: wm::PAINT, time: tick_ms(), ..Default::default() }));
        }
    }
    if f.raw.kinds & QS_TIMER != 0 {
        let now = now_ms();
        let found = st
            .timers
            .iter_mut()
            .find(|t| t.due <= now && f.hwnd_ok(t.hwnd) && f.raw.msg_ok(t.message))
            .map(|t| {
                let m = MSG {
                    hwnd: t.hwnd,
                    message: t.message,
                    wparam: t.id,
                    lparam: t.proc_ as isize,
                    time: tick_ms(),
                    ..Default::default()
                };
                if remove {
                    t.due = now.saturating_add(t.interval);
                    t.notified = false;
                    t.change_pending = false;
                    timer_wake::changed();
                } else {
                    // The pump can observe the deadline before the worker does.
                    t.notified = true;
                    t.change_pending = false;
                }
                m
            });
        if let Some(m) = found {
            sync_timer_wake(st);
            return Some(Found::Synthetic(m));
        }
    }
    None
}

fn note_retrieved(m: &MSG) {
    LAST_MSG.with(|c| c.set((m.time, m.pt)));
}

fn qs_kinds(flags: u32) -> u32 {
    let k = flags >> 16;
    if k == 0 {
        QS_ALLINPUT
    } else {
        k | QS_SENDMESSAGE
    }
}

unsafe fn get_message(out: *mut MSG, hwnd: usize, min: u32, max: u32) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return -1;
    }
    if hwnd != 0 && hwnd != usize::MAX && !super::window::exists(hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return -1;
    }
    crate::misc::win32u::glass297::on_message_pump_entered();
    let mut m = retrieve(Filter { hwnd, min, max, kinds: QS_ALLINPUT }, true, true).unwrap();
    crate::hitch::heartbeat(crate::hitch::HeartbeatKind::MessagePump);
    super::dialog::removed_directory_input(m.hwnd, m.message, m.lparam);
    super::misc::dispatch_getmessage_hook(&mut m, true);
    if !super::guest::valid(out as usize, std::mem::size_of::<MSG>(), true) {
        set_error(crate::types::err::ERROR_NOACCESS);
        return -1;
    }
    std::ptr::write_unaligned(out, m);
    (m.message != wm::QUIT) as BOOL
}

pub unsafe extern "win64" fn GetMessageW(out: *mut MSG, hwnd: HWND, min: u32, max: u32) -> BOOL {
    get_message(out, hwnd as usize, min, max)
}

pub unsafe extern "win64" fn GetMessageA(out: *mut MSG, hwnd: HWND, min: u32, max: u32) -> BOOL {
    get_message(out, hwnd as usize, min, max)
}

unsafe fn peek_message(out: *mut MSG, hwnd: usize, min: u32, max: u32, flags: u32) -> BOOL {
    crate::hitch::heartbeat(crate::hitch::HeartbeatKind::MessagePump);
    if hwnd != 0 && hwnd != usize::MAX && !super::window::exists(hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    crate::misc::win32u::glass297::on_message_pump_entered();
    let remove = flags & PM_REMOVE != 0;
    let f = Filter { hwnd, min, max, kinds: qs_kinds(flags) };
    match retrieve(f, remove, false) {
        Some(mut m) => {
            if remove {
                super::dialog::removed_directory_input(m.hwnd, m.message, m.lparam);
            }
            super::misc::dispatch_getmessage_hook(&mut m, remove);
            if !out.is_null() {
                if !super::guest::valid(out as usize, std::mem::size_of::<MSG>(), true) {
                    set_error(crate::types::err::ERROR_NOACCESS);
                    return FALSE;
                }
                std::ptr::write_unaligned(out, m);
            }
            TRUE
        }
        None => FALSE,
    }
}

pub unsafe extern "win64" fn PeekMessageW(out: *mut MSG, hwnd: HWND, min: u32, max: u32, flags: u32) -> BOOL {
    peek_message(out, hwnd as usize, min, max, flags)
}

pub unsafe extern "win64" fn PeekMessageA(out: *mut MSG, hwnd: HWND, min: u32, max: u32, flags: u32) -> BOOL {
    peek_message(out, hwnd as usize, min, max, flags)
}

/// Backing implementation for `win32u!NtUserRealInternalGetMessage`.
/// Honors `PM_REMOVE`/`PM_NOREMOVE` and `PM_QS_*` filters on both blocking
/// (`is_get_msg != FALSE`) and peeking (`is_get_msg == FALSE`) paths.
pub(crate) unsafe fn real_internal_get_message(
    out: *mut MSG,
    hwnd: HWND,
    min: u32,
    max: u32,
    flags: u32,
    is_get_msg: BOOL,
) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return if is_get_msg != FALSE { -1 } else { FALSE };
    }
    if !super::guest::valid(out as usize, std::mem::size_of::<MSG>(), true) {
        set_error(e::NOACCESS);
        return if is_get_msg != FALSE { -1 } else { FALSE };
    }
    if is_get_msg == FALSE {
        return peek_message(out, hwnd as usize, min, max, flags);
    }
    let h = hwnd as usize;
    if h != 0 && h != usize::MAX && !super::window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return -1;
    }
    let remove = flags & PM_REMOVE != 0;
    let f = Filter {
        hwnd: h,
        min,
        max,
        kinds: qs_kinds(flags),
    };
    let mut m = retrieve(f, remove, true).unwrap();
    crate::hitch::heartbeat(crate::hitch::HeartbeatKind::MessagePump);
    if remove {
        super::dialog::removed_directory_input(m.hwnd, m.message, m.lparam);
    }
    super::misc::dispatch_getmessage_hook(&mut m, remove);
    std::ptr::write_unaligned(out, m);
    (m.message != wm::QUIT) as BOOL
}

pub unsafe extern "win64" fn WaitMessage() -> BOOL {
    let q = current_queue();
    loop {
        if process_sent(&q) {
            return TRUE;
        }
        let w: Arc<dyn KObject> = Arc::new(QueueWaiter { q: q.clone(), mask: QS_ALLINPUT, any_available: false, wait_for_attach: false });
        let timeout = window::poll_window_timers();
        let _waiting = q.input_wait();
        idle::before_wait(&q, timeout);
        if let WaitResult::Object(_) = handles::wait_for(&[w], false, timeout, false) {
            return TRUE;
        }
    }
}

pub(super) unsafe fn queue_status(flags: u32, clear_wake: bool) -> u32 {
    if flags & !QS_VALID_FLAGS != 0 {
        set_error(e::INVALID_FLAGS);
        return 0;
    }
    let q = current_queue();
    window::poll_window_timers();
    let g = handles::wait_lock();
    let st = q.st.get(&g);
    let now = now_ms();
    if flags & QS_TIMER != 0 {
        timer_wake::expire(&q, st, now);
    }
    let cur = status_bits_at(st, q.tid, now) & flags;
    let new = st.wake & flags;
    if clear_wake {
        st.wake &= !flags;
        if flags & QS_TIMER != 0 {
            for t in &mut st.timers {
                t.change_pending = false;
            }
        }
    }
    // Wine 12.0-rc2 dlls/win32u/input.c, NtUserGetQueueStatus:
    // LOWORD is what changed since the last call, HIWORD is still present.
    (cur << 16) | new
}

pub unsafe extern "win64" fn GetQueueStatus(flags: u32) -> u32 {
    queue_status(flags, true)
}

pub unsafe extern "win64" fn GetInputState() -> BOOL {
    let q = current_queue();
    let g = handles::wait_lock();
    (status_bits(q.st.get(&g), q.tid) & (QS_MOUSEBUTTON | QS_KEY) != 0) as BOOL
}

pub unsafe extern "win64" fn GetMessageTime() -> i32 {
    LAST_MSG.with(|c| c.get().0 as i32)
}

pub unsafe extern "win64" fn GetMessagePos() -> u32 {
    let p = LAST_MSG.with(|c| c.get().1);
    make_long(p.x, p.y) as u32
}

pub unsafe extern "win64" fn GetMessageExtraInfo() -> LPARAM {
    MESSAGE_EXTRA.with(|extra| extra.get())
}

pub unsafe extern "win64" fn SetMessageExtraInfo(value: LPARAM) -> LPARAM {
    MESSAGE_EXTRA.with(|extra| extra.replace(value))
}

const ISMEX_SEND: u32 = 1;
const ISMEX_NOTIFY: u32 = 2;
const ISMEX_CALLBACK: u32 = 4;
const ISMEX_REPLIED: u32 = 8;

pub unsafe extern "win64" fn InSendMessageEx(_reserved: LPVOID) -> u32 {
    ACTIVE_REPLIES.with(|stack| stack.borrow().last().map_or(0, |(kind, _, _)| *kind))
}

pub unsafe extern "win64" fn InSendMessage() -> BOOL {
    ACTIVE_REPLIES.with(|v| !v.borrow().is_empty()) as BOOL
}

/// NtUserQuerySendMessage: copies the active incoming inter-thread sent `MSG`
/// into `out` when processing a cross-thread send, returning `FALSE` otherwise.
pub unsafe extern "win64" fn QuerySendMessage(out: *mut MSG) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(out as usize, std::mem::size_of::<MSG>(), true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let Some(msg) = ACTIVE_REPLIES.with(|stack| stack.borrow().last().map(|&(_, _, m)| m)) else {
        return FALSE;
    };
    out.write_unaligned(msg);
    TRUE
}

/// `TranslateMessage`: posts `WM_CHAR`/`WM_SYSCHAR` for the characters
/// AppKit produced with the key press (layout-correct), falling back to
/// the US-layout table for synthetic key messages.
pub unsafe extern "win64" fn TranslateMessage(m: *const MSG) -> BOOL {
    if m.is_null() {
        return FALSE;
    }
    let m = std::ptr::read_unaligned(m);
    if matches!(m.message, wm::KEYDOWN | wm::KEYUP) && m.wparam == 0xe5
        && super::input::GetKeyboardLayout(0) != 0x0409_0409 {
        return crate::misc::imm32::ImmTranslateMessage(
            m.hwnd as HWND, m.message, m.wparam, m.lparam,
        );
    }
    match m.message {
        wm::KEYDOWN | wm::SYSKEYDOWN => {}
        wm::KEYUP | wm::SYSKEYUP => return TRUE,
        _ => return FALSE,
    }
    let chars = LAST_KEY.with(|k| {
        let k = k.borrow();
        match &*k {
            Some((lm, c)) if lm.hwnd == m.hwnd && lm.wparam == m.wparam && lm.lparam == m.lparam && lm.time == m.time => Some(c.clone()),
            _ => None,
        }
    });
    let chars = chars.unwrap_or_else(|| {
        super::keymap::us_char(m.wparam as u32, super::input::shift_down(), super::input::caps_on()).map(|c| vec![c]).unwrap_or_default()
    });
    let cm = if m.message == wm::SYSKEYDOWN { wm::SYSCHAR } else { wm::CHAR };
    let q = current_queue();
    for c in chars {
        q.post(MSG { hwnd: m.hwnd, message: cm, wparam: c as usize, lparam: m.lparam, time: m.time, pt: m.pt, l_private: 0 });
    }
    TRUE
}

unsafe fn dispatch(m: *const MSG) -> LRESULT {
    crate::hitch::heartbeat(crate::hitch::HeartbeatKind::MessagePump);
    if m.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let m = std::ptr::read_unaligned(m);
    if m.message == wm::TIMER && m.lparam != 0 {
        crate::call_guest8(m.lparam as usize, m.hwnd as u64, wm::TIMER as u64, m.wparam as u64, tick_ms() as u64, 0, 0, 0, 0);
        return 0;
    }
    if m.hwnd == 0 {
        return 0;
    }
    match super::window::get(m.hwnd) {
        None => {
            set_error(e::INVALID_WINDOW_HANDLE);
            0
        }
        Some(w) if w.tid != crate::teb::thread_id() => {
            set_error(e::WINDOW_OF_OTHER_THREAD);
            0
        }
        // The caret blink is a reserved system timer, separate from
        // application WM_TIMER callbacks (Wine dlls/win32u/message.c).
        Some(_) if m.message == WM_SYSTIMER && m.wparam == 0xffff => {
            super::controls::toggle_caret(m.hwnd);
            0
        }
        Some(_) => {
            let _directory_input = super::dialog::take_directory_input(m.hwnd, m.message, m.lparam);
            super::window::call_window_proc(m.hwnd, m.message, m.wparam, m.lparam)
        }
    }
}

pub unsafe extern "win64" fn DispatchMessageW(m: *const MSG) -> LRESULT {
    dispatch(m)
}

pub unsafe extern "win64" fn DispatchMessageA(m: *const MSG) -> LRESULT {
    dispatch(m)
}

fn cursor_point() -> POINT {
    super::cursor::cursor_pos()
}

/// Transfer only public WM_TOUCH sends. Fresh hardware or injected packets
/// already enter Queue::post_pointer with their final receiving token.
fn forward_lparam(hwnd: usize, tid: u32, msg: u32, lp: LPARAM) -> Option<LPARAM> {
    if msg != touch::WM_TOUCH {
        return Some(lp);
    }
    let token = match touch::forward_touch(hwnd, tid, lp) {
        Ok(h) => h,
        Err(code) => {
            set_error(code);
            return None;
        }
    };
    // Window or thread teardown may have raced the transfer. Check after
    // publication so teardown must observe the token or we retract it.
    let stale = (hwnd != 0 && !window::exists(hwnd))
        || (tid != crate::teb::thread_id() && !queue_of(tid).is_some_and(|q| q.owner_attached.load(Ordering::Acquire)));
    if stale {
        touch::retract_touch(tid, token);
        set_error(if hwnd == 0 { e::INVALID_THREAD_ID } else { e::INVALID_WINDOW_HANDLE });
        return None;
    }
    Some(token)
}

fn each_broadcast(msg: u32, lp: LPARAM, mut send: impl FnMut(usize, LPARAM)) -> BOOL {
    let windows = delivery::broadcast_windows(msg);
    if msg == touch::WM_TOUCH {
        if let Err(code) = touch::broadcast_touch(lp, windows, send) {
            set_error(code);
            return FALSE;
        }
    } else {
        for hwnd in windows {
            send(hwnd, lp);
        }
    }
    TRUE
}

/// Device notifications can originate on the host's event thread. If the
/// recipient or its queue has gone away, do not adopt the sender into Win32
/// just to report a failed PostMessage.
pub(super) fn post_device_notification(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) {
    let Some(w) = super::window::get(hwnd) else { return };
    let Some(q) = queue_of(w.tid) else { return };
    q.post(MSG { hwnd, message: msg, wparam, lparam, time: tick_ms(), pt: cursor_point(), l_private: 0 });
}

/// `PostMessage` semantics: `hwnd == 0` posts to the calling thread;
/// `HWND_BROADCAST` posts to every top-level window.
pub fn post_message(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    let mut m = MSG { hwnd, message: msg, wparam, lparam, time: tick_ms(), pt: cursor_point(), l_private: 0 };
    if hwnd == 0 {
        let q = current_queue();
        let Some(lp) = forward_lparam(0, q.tid, msg, lparam) else { return FALSE };
        m.lparam = lp;
        q.post(m);
        return TRUE;
    }
    if delivery::broadcast_handle(hwnd) {
        return each_broadcast(msg, lparam, |h, lp| { post_message(h, msg, wparam, lp); });
    }
    let Some(w) = super::window::get(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    match queue_of(w.tid) {
        Some(q) => {
            let Some(lp) = forward_lparam(hwnd, w.tid, msg, lparam) else { return FALSE };
            m.lparam = lp;
            if msg == 0x03e1 { // WM_DDE_TERMINATE
                super::dde::quality::before_send(hwnd, msg, wparam, lp);
            }
            if msg >= wm::USER {
                if let Some(post) = super::dialog::private_post(hwnd, msg) {
                    return post(&q, m);
                }
            }
            super::dialog::retain_directory_input(hwnd, msg, lp);
            q.post(m);
            TRUE
        }
        None => {
            set_error(e::INVALID_WINDOW_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    post_message(hwnd as usize, msg, wparam, lparam)
}

pub unsafe extern "win64" fn PostMessageA(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    post_message(hwnd as usize, msg, wparam, lparam)
}

fn post_thread(tid: u32, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    match queue_of(tid) {
        Some(q) => {
            let Some(lparam) = forward_lparam(0, tid, msg, lparam) else { return FALSE };
            q.post(MSG { hwnd: 0, message: msg, wparam, lparam, time: tick_ms(), pt: cursor_point(), l_private: 0 });
            TRUE
        }
        None => {
            set_error(e::INVALID_THREAD_ID);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn PostThreadMessageW(tid: u32, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    post_thread(tid, msg, wparam, lparam)
}

pub unsafe extern "win64" fn PostThreadMessageA(tid: u32, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    post_thread(tid, msg, wparam, lparam)
}

pub unsafe extern "win64" fn PostQuitMessage(code: i32) {
    current_queue().post_quit(code);
}

/// Returns `true` if a `WM_QUIT` (posted via `PostQuitMessage`) is currently
/// pending on the calling Win32 thread's message queue, without removing it.
pub(crate) fn has_pending_quit() -> bool {
    let q = current_queue();
    let g = handles::wait_lock();
    q.st.get(&g).quit.is_some()
}

/// `SendMessage`: direct call on the owning thread; otherwise queue it to
/// the owner and wait for the reply while still dispatching messages sent
/// *to us* (so two threads sending to each other cannot deadlock).
pub fn send_message(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    send_message_timeout(hwnd, msg, wparam, lparam, INFINITE).unwrap_or(0)
}

pub fn send_message_timeout(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM, timeout_ms: u32) -> Option<LRESULT> {
    send_timeout_impl(hwnd, msg, wparam, lparam, 0, timeout_ms, None)
}

const SMTO_BLOCK: u32 = 0x01;
const SMTO_ABORTIFHUNG: u32 = 0x02;
const SMTO_NOTIMEOUTIFNOTHUNG: u32 = 0x08;
const SMTO_ERRORONEXIT: u32 = 0x20;

// This is deliberately below the ANSI/broadcast layer. In a broadcast each
// target gets a fresh conversion buffer, even if its predecessor timed out.
fn send_timeout_impl(
    hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM, flags: u32, timeout_ms: u32,
    mut text: Option<&mut Vec<u16>>,
) -> Option<LRESULT> {
    if delivery::broadcast_handle(hwnd) {
        debug_assert!(text.is_none());
        return (each_broadcast(msg, lparam, |h, lp| {
            send_timeout_impl(h, msg, wparam, lp, flags, timeout_ms, None);
        }) != FALSE).then_some(1);
    }
    let Some(w) = window::get(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return None;
    };
    let _dde_offer = super::dde::quality::before_send(hwnd, msg, wparam, lparam);
    if w.tid == crate::teb::thread_id() {
        let _source = SourceScope::enter([0, 0]);
        let lparam = forward_lparam(hwnd, w.tid, msg, lparam)?;
        let lparam = text.map_or(lparam, |b| b.as_mut_ptr() as LPARAM);
        super::misc::dispatch_callwndproc_hook(hwnd, msg, wparam, lparam, true);
        return Some(window::call_window_proc(hwnd, msg, wparam, lparam));
    }
    let Some(target) = queue_of(w.tid) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return None;
    };
    if flags & SMTO_ABORTIFHUNG != 0 && target.hung() {
        set_error(e::TIMEOUT);
        return None;
    }
    let reply = Arc::new(Reply {
        callback: None,
        result: Guarded::new(None),
        obj_id: crate::wait_trace::next_object_id(),
        last_signal: crate::wait_trace::LastSignalStamp::new(),
    });
    let lparam = forward_lparam(hwnd, w.tid, msg, lparam)?;
    target.send_item(Sent::Msg {
        hwnd, msg, wparam, lparam,
        text: text.as_deref_mut().map(std::mem::take),
        reply: Some(reply.clone()),
    });
    let mine = current_queue();
    struct SendReceiverGuard<'a> {
        q: &'a Queue,
        prev: usize,
    }
    impl Drop for SendReceiverGuard<'_> {
        fn drop(&mut self) {
            self.q.sending_to.store(self.prev, Ordering::Release);
        }
    }
    let _send_guard = SendReceiverGuard {
        q: &mine,
        prev: mine.sending_to.swap(hwnd, Ordering::AcqRel),
    };
    let objs: [Arc<dyn KObject>; 2] = [
        reply.clone(), Arc::new(QueueWaiter { q: mine.clone(), mask: QS_SENDMESSAGE, any_available: true, wait_for_attach: false }),
    ];
    let block = flags & SMTO_BLOCK != 0;
    let deadline = (timeout_ms != INFINITE).then(|| now_ms() + timeout_ms as u64);
    loop {
        if !block {
            process_sent(&mine);
        }
        let mut wait = 250u32;
        let gone = !target.owner_attached.load(Ordering::Acquire) || !thread_alive(w.tid)
            || (flags & SMTO_ERRORONEXIT != 0 && !window::exists(hwnd));
        let expired = deadline.is_some_and(|d| {
            let now = now_ms();
            if d > now {
                wait = wait.min((d - now) as u32);
                false
            } else {
                flags & SMTO_NOTIMEOUTIFNOTHUNG == 0 || target.hung()
            }
        });
        let timeout = expired || (flags & SMTO_ABORTIFHUNG != 0 && target.hung());
        {
            let g = handles::wait_lock();
            if let Some((r, returned)) = reply.result.get(&g).take() {
                drop(g);
                if gone && flags & SMTO_ERRORONEXIT != 0 {
                    set_error(e::INVALID_WINDOW_HANDLE);
                    return None;
                }
                if let (Some(dst), Some(data)) = (text, returned) {
                    *dst = data;
                }
                return Some(r);
            }
            if gone || timeout {
                // Under the same lock as process_sent, cancel a dispatch
                // that has not begun yet. A running recipient owns its text.
                let st = target.st.get(&g);
                let pending = st.sent.iter().position(|s| matches!(s,
                    Sent::Msg { reply: Some(rep), .. } if Arc::ptr_eq(rep, &reply)
                ));
                if let Some(index) = pending {
                    st.sent.remove(index);
                }
                drop(g);
                if pending.is_some() && msg == touch::WM_TOUCH {
                    touch::retract_touch(w.tid, lparam);
                }
                if gone && flags & SMTO_ERRORONEXIT == 0 {
                    return Some(0);
                }
                set_error(if gone { e::INVALID_WINDOW_HANDLE } else { e::TIMEOUT });
                return None;
            }
        }
        let _ = handles::wait_for(if block { &objs[..1] } else { &objs[..] }, false, wait, false);
    }
}

pub unsafe extern "win64" fn SendMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    send_message(hwnd as usize, msg, wparam, lparam)
}

mod idle;
// @exports WaitForInputIdle SetMessageQueue
pub use idle::{WaitForInputIdle, SetMessageQueue};
pub(crate) use idle::{get_queue_status_readonly, wait_for_input_idle};

pub(crate) fn clear_wake_mask() -> BOOL {
    let q = current_queue();
    disarm_input(&q);
    TRUE
}

fn disarm_input(q: &Queue) {
    // 26100 xxxClearWakeMask: change bits and the event are independent
    // of the mask controlling future signals.
    let g = handles::wait_lock();
    q.st.get(&g).input_event_mask = 0;
    q.wait_for_attach.store(false, Ordering::Release);
}

pub(crate) fn reset_double_click() -> BOOL {
    let q = current_queue();
    let g = handles::wait_lock();
    q.st.get(&g).last_click = None;
    TRUE
}

pub(crate) fn get_send_message_receiver(tid: u32) -> HWND {
    if tid == 0 {
        set_error(e::INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let Some(q) = queue_of(tid) else {
        return std::ptr::null_mut();
    };
    q.sending_to.load(Ordering::Acquire) as HWND
}

pub(crate) fn get_input_event(wake_mask: u32) -> HANDLE {
    if wake_mask & !(QS_VALID_FLAGS | ((MWMO_INPUTAVAILABLE | MWMO_WAITFORQUEUEATTACH) << 16)) != 0 {
        set_error(e::INVALID_FLAGS);
        return std::ptr::null_mut();
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let q = current_queue();
    let g = handles::wait_lock();
    if !q.owner_attached.load(Ordering::Acquire) {
        set_error(err::ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    }
    let st = q.st.get(&g);
    let mask = wake_mask & 0xffff;
    let flags = wake_mask >> 16;
    let ready = input_ready(&q, st, mask, flags);
    arm_input(&q, st, mask, flags, ready).1 as HANDLE
}

fn input_ready(q: &Queue, st: &mut QState, mask: u32, flags: u32) -> bool {
    let now = now_ms();
    if mask & QS_TIMER != 0 {
        timer_wake::expire(q, st, now);
    }
    st.wake & mask != 0
        || (flags & MWMO_INPUTAVAILABLE != 0 && status_bits_at(st, q.tid, now) & mask != 0)
}

fn arm_input(q: &Queue, st: &mut QState, mask: u32, flags: u32, ready: bool) -> (Arc<handles::Event>, usize) {
    let (ev, h) = st.input_event.get_or_insert_with(|| {
        // xxxCreateThreadInfo creates a SynchronizationEvent. Borrowed
        // Minuser events retain their supplied reset mode.
        let ev = Arc::new(handles::Event::new(false, false, None));
        let h = handles::insert_queue_event(ev.clone()) as usize;
        (ev, h)
    });
    // xxxGetInputEvent (6eb3f..6eb63) tests bit 3 for an already pending
    // transition. Only MsgWait (6eac5) enables future attach notifications.
    let attach = flags & MWMO_WAITFORQUEUEATTACH != 0 || q.wait_for_attach.load(Ordering::Acquire);
    if ready || (attach && q.attach_pending.load(Ordering::Acquire))
        || (mask & QS_SENDMESSAGE != 0 && !st.sent.is_empty())
    {
        ev.set();
    } else {
        // 26100 xxxGetInputEvent+0x17d arms only when not already ready.
        st.input_event_mask = mask | 0x2000;
        ev.reset();
    }
    (ev.clone(), *h)
}

pub(crate) fn set_thread_input_blocked(tid: u32, blocked: BOOL) -> BOOL {
    if tid == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let q = if tid == crate::teb::thread_id() {
        current_queue()
    } else if let Some(q) = queue_of(tid) {
        q
    } else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    q.input_blocked.store(blocked != FALSE, Ordering::Release);
    TRUE
}

mod owner;
pub(super) use owner::OwnerSignal;

mod callbacks;
// @exports SendMessageCallbackA SendMessageCallbackW
pub use callbacks::{SendMessageCallbackA, SendMessageCallbackW};

mod delivery;
// @exports SendMessageTimeoutA SendMessageTimeoutW SendNotifyMessageA
// @exports BroadcastSystemMessage BroadcastSystemMessageA BroadcastSystemMessageW
// @exports BroadcastSystemMessageExA BroadcastSystemMessageExW
pub use delivery::{
    BroadcastSystemMessage, BroadcastSystemMessageA, BroadcastSystemMessageExA,
    BroadcastSystemMessageExW, BroadcastSystemMessageW, SendMessageTimeoutA, SendMessageTimeoutW,
    SendNotifyMessageA,
};

pub unsafe extern "win64" fn SendMessageA(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    delivery::send_ansi(hwnd as usize, msg, wparam, lparam, 0, INFINITE).unwrap_or(0)
}

/// `SendNotifyMessage`: synchronous on the owner thread, fire-and-forget
/// across threads.
pub fn send_notify(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    if delivery::pointer_message(msg, wparam) {
        set_error(delivery::ERROR_MESSAGE_SYNC_ONLY);
        return FALSE;
    }
    send_scalar_notify(hwnd, msg, wparam, lparam)
}

/// A system broadcast with no string payload can be queued safely even
/// though the public SendNotifyMessage rejects WM_SETTINGCHANGE.
pub(crate) fn notify_setting_change(action: u32) {
    each_broadcast(0x001a, 0, |h, _| {
        send_scalar_notify(h, 0x001a, action as WPARAM, 0);
    });
}

fn send_scalar_notify(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    if delivery::broadcast_handle(hwnd) {
        return each_broadcast(msg, lparam, |h, lp| { send_notify(h, msg, wparam, lp); });
    }
    let Some(w) = super::window::get(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let Some(lparam) = forward_lparam(hwnd, w.tid, msg, lparam) else { return FALSE };
    if w.tid == crate::teb::thread_id() {
        let _source = SourceScope::enter([0, 0]);
        super::misc::dispatch_callwndproc_hook(hwnd, msg, wparam, lparam, true);
        super::window::call_window_proc(hwnd, msg, wparam, lparam);
        return TRUE;
    }
    match queue_of(w.tid) {
        Some(q) => {
            q.send_item(Sent::Msg { hwnd, msg, wparam, lparam, text: None, reply: None });
            TRUE
        }
        None => FALSE,
    }
}

pub unsafe extern "win64" fn SendNotifyMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> BOOL {
    send_notify(hwnd as usize, msg, wparam, lparam)
}

pub unsafe extern "win64" fn ReplyMessage(r: LRESULT) -> BOOL {
    let entry = ACTIVE_REPLIES.with(|v| {
        let mut s = v.borrow_mut();
        s.last_mut().map(|(kind, slot, _)| {
            if slot.is_some() {
                *kind |= ISMEX_REPLIED;
            }
            slot.take()
        })
    });
    match entry {
        None => FALSE, // not processing an inter-thread sent message
        Some(Some(rep)) => {
            complete_reply(rep, r, None);
            TRUE
        }
        Some(None) => TRUE, // already replied or fire-and-forget SendNotifyMessage
    }
}

pub unsafe extern "win64" fn CallWindowProcW(p: usize, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(result) = super::dialog::call_proc_alias(p, hwnd, msg, wparam, lparam, false) {
        return result;
    }
    if p == super::WNDPROC_HANDLE_DEF_DLG_A && super::dialog::unicode(hwnd as usize) == Some(false) {
        return super::dialog::dispatch_ansi(hwnd, msg, wparam, lparam);
    }
    super::dispatch_wndproc(p, hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn CallWindowProcA(p: usize, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(result) = super::dialog::call_proc_alias(p, hwnd, msg, wparam, lparam, true) {
        return result;
    }
    super::dispatch_wndproc(p, hwnd, msg, wparam, lparam)
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

static NEXT_TIMER_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0x7FF0);

const WM_SYSTIMER: u32 = 0x0118;

pub unsafe extern "win64" fn SetTimer(hwnd: HWND, id: usize, elapse: u32, proc_: usize) -> usize {
    set_timer(hwnd, id, elapse, proc_, wm::TIMER)
}

pub unsafe extern "win64" fn SetSystemTimer(hwnd: HWND, id: usize, elapse: u32, _proc: usize) -> usize {
    // NtUserSetSystemTimer does not take a callback.
    set_timer(hwnd, id, elapse, 0, WM_SYSTIMER)
}

pub unsafe extern "win64" fn SetCoalescableTimer(
    hwnd: HWND, id: usize, elapse: u32, proc_: usize, tolerance: u32,
) -> usize {
    // Tolerance is permission to defer a wake. Delivering at the requested
    // interval is valid, including TIMERV_NO_COALESCING.
    if tolerance != u32::MAX && tolerance > 0x7fff_fff5 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    set_timer(hwnd, id, elapse, proc_, wm::TIMER)
}

fn set_timer(hwnd: HWND, id: usize, elapse: u32, proc_: usize, message: u32) -> usize {
    let hwnd = hwnd as usize;
    let q = if hwnd != 0 {
        match super::window::get(hwnd) {
            Some(w) if w.tid == crate::teb::thread_id() => current_queue(),
            Some(_) => {
                set_error(e::WINDOW_OF_OTHER_THREAD);
                return 0;
            }
            None => {
                set_error(e::INVALID_WINDOW_HANDLE);
                return 0;
            }
        }
    } else {
        current_queue()
    };
    // USER_TIMER_MINIMUM = 10 ms, USER_TIMER_MAXIMUM = 0x7FFFFFFF.
    let interval = (elapse.clamp(10, 0x7FFF_FFFF)) as u64;
    if !timer_wake::start() {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    // 26100 win32kfull!InternalSetTimer (731b7, 735ce) & FindTimer (1e4f0):
    // match existing timers before allocating a fresh hwnd==0 ID, and clear
    // QS_TIMER when replacing the last notified timer.
    let assigned = {
        let g = handles::wait_lock();
        let st = q.st.get(&g);
        let now = now_ms();
        let replaced = st
            .timers
            .iter_mut()
            .find(|x| x.hwnd == hwnd && x.id == id && x.message == message)
            .map(|existing| {
                existing.interval = interval;
                existing.due = now.saturating_add(interval);
                existing.notified = false;
                existing.change_pending = false;
                existing.proc_ = proc_;
                existing.id
            });
        if let Some(existing_id) = replaced {
            sync_timer_wake(st);
            existing_id
        } else {
            let id = if hwnd == 0 {
                loop {
                    let candidate = NEXT_TIMER_ID.fetch_add(1, Ordering::Relaxed);
                    if candidate != 0
                        && !st.timers.iter().any(|x| x.hwnd == 0 && x.id == candidate)
                    {
                        break candidate;
                    }
                }
            } else {
                id
            };
            st.timers.push(Timer {
                hwnd,
                id,
                interval,
                due: now.saturating_add(interval),
                notified: false,
                change_pending: false,
                proc_,
                message,
            });
            q.has_work.store(true, Ordering::Release);
            id
        }
    };
    timer_wake::changed();
    if assigned == 0 { 1 } else { assigned }
}

pub unsafe extern "win64" fn KillTimer(hwnd: HWND, id: usize) -> BOOL {
    kill_timer(hwnd, id, wm::TIMER)
}

pub unsafe extern "win64" fn KillSystemTimer(hwnd: HWND, id: usize) -> BOOL {
    kill_timer(hwnd, id, WM_SYSTIMER)
}

fn kill_timer(hwnd: HWND, id: usize, message: u32) -> BOOL {
    let hwnd = hwnd as usize;
    let q = current_queue();
    let g = handles::wait_lock();
    let st = q.st.get(&g);
    let before = st.timers.len();
    st.timers.retain(|x| !(x.hwnd == hwnd && x.id == id && x.message == message));
    if st.timers.len() == before {
        return FALSE;
    }
    sync_timer_wake(st);
    TRUE
}

// ---------------------------------------------------------------------------
// MsgWaitForMultipleObjects
// ---------------------------------------------------------------------------

const MWMO_WAITALL: u32 = 1;
const MWMO_ALERTABLE: u32 = 2;
const MWMO_INPUTAVAILABLE: u32 = 4;
const MWMO_WAITFORQUEUEATTACH: u32 = 8;

mod timer_wake;

struct ArmedWait<'a>(&'a Queue);

impl Drop for ArmedWait<'_> {
    fn drop(&mut self) {
        disarm_input(self.0);
    }
}

pub unsafe extern "win64" fn MsgWaitForMultipleObjectsEx(n: u32, hs: *const HANDLE, ms: u32, mask: u32, flags: u32) -> u32 {
    if n > 63 || flags & !0x1f != 0 {
        set_error(e::INVALID_PARAMETER);
        return WAIT_FAILED;
    }
    let q = current_queue();
    let wait_all = flags & MWMO_WAITALL != 0;
    let mask = mask & 0xffff;
    let event = {
        let g = handles::wait_lock();
        if !q.owner_attached.load(Ordering::Acquire) {
            set_error(err::ERROR_INVALID_HANDLE);
            return WAIT_FAILED;
        }
        let st = q.st.get(&g);
        let ready = input_ready(&q, st, mask, flags);
        // win32kfull 26100, 0x6ea2c: this path neither changes the
        // current mask nor consumes an explicit handle or queue signal.
        if ready && (!wait_all || n == 0) {
            return WAIT_OBJECT_0 + n;
        }
        if flags & MWMO_WAITFORQUEUEATTACH != 0 {
            q.wait_for_attach.store(true, Ordering::Release);
        }
        arm_input(&q, st, mask, flags, ready).0
    };
    let _armed = ArmedWait(&q);
    let mut objs = if n == 0 {
        handles::WaitableList::with_capacity(1)
    } else {
        match crate::kernel32::threads::resolve_waitables(hs, n as usize, wait_all) {
            Ok(objs) => objs,
            Err(code) => {
                set_error(code);
                return WAIT_FAILED;
            }
        }
    };
    let event: Arc<dyn KObject> = event;
    if wait_all && objs.as_slice().iter().any(|obj| Arc::ptr_eq(obj, &event)) {
        set_error(e::INVALID_PARAMETER);
        return WAIT_FAILED;
    }
    objs.push(event);
    let _waiting = (mask & QS_ALLINPUT != 0).then(|| q.input_wait());
    let deadline = (ms != INFINITE).then(|| now_ms() + u64::from(ms));
    loop {
        let tracking = if mask & (QS_POSTMESSAGE | QS_ALLPOSTMESSAGE | QS_INPUT) != 0 {
            window::poll_window_timers()
        } else {
            INFINITE
        };
        let left = deadline.map_or(INFINITE, |d| d.saturating_sub(now_ms()) as u32);
        let interval = left.min(tracking);
        if mask & QS_INPUT != 0 { idle::before_wait(&q, interval); }
        return match handles::wait_for(objs.as_slice(), wait_all, interval, flags & MWMO_ALERTABLE != 0) {
            WaitResult::Object(i) => WAIT_OBJECT_0 + i as u32,
            WaitResult::Abandoned(i) => WAIT_ABANDONED_0 + i as u32,
            WaitResult::Timeout if interval < left => continue,
            WaitResult::Timeout => WAIT_TIMEOUT,
            WaitResult::IoCompletion => WAIT_IO_COMPLETION,
            WaitResult::Failed(e) => {
                set_error(e);
                WAIT_FAILED
            }
        };
    }
}

pub unsafe extern "win64" fn MsgWaitForMultipleObjects(n: u32, hs: *const HANDLE, wait_all: BOOL, ms: u32, mask: u32) -> u32 {
    MsgWaitForMultipleObjectsEx(n, hs, ms, mask, if wait_all != 0 { MWMO_WAITALL } else { 0 })
}

#[cfg(test)]
pub(crate) fn reset_pointer_capture_for_test() {
    touch::capture::display_changed();
}

#[cfg(test)]
pub(crate) fn pointer_capture_stats_for_test() -> (usize, usize) {
    touch::capture::stats_for_test()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_peek_get_order_and_filters() {
        std::thread::spawn(|| unsafe {
            let mut m = MSG::default();
            assert_eq!(PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE), FALSE);
            PostMessageW(std::ptr::null_mut(), wm::USER + 1, 1, 0);
            PostMessageW(std::ptr::null_mut(), wm::USER + 2, 2, 0);
            // Range filter skips USER+1.
            assert_eq!(PeekMessageW(&mut m, std::ptr::null_mut(), wm::USER + 2, wm::USER + 2, PM_REMOVE), TRUE);
            assert_eq!(m.wparam, 2);
            assert_eq!(GetMessageW(&mut m, std::ptr::null_mut(), 0, 0), TRUE);
            assert_eq!(m.message, wm::USER + 1);
            PostQuitMessage(7);
            assert_eq!(GetMessageW(&mut m, std::ptr::null_mut(), 0, 0), FALSE);
            assert_eq!(m.message, wm::QUIT);
            assert_eq!(m.wparam, 7);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn cross_thread_post_wakes_getmessage() {
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::spawn(move || unsafe {
            let mut m = MSG::default();
            PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE); // create queue
            tx.send(crate::teb::thread_id()).unwrap();
            assert_eq!(GetMessageW(&mut m, std::ptr::null_mut(), 0, 0), TRUE);
            m.message
        });
        let tid = rx.recv().unwrap();
        unsafe { assert_eq!(PostThreadMessageW(tid, wm::APP, 0, 0), TRUE) };
        assert_eq!(h.join().unwrap(), wm::APP);
        unsafe { assert_eq!(PostThreadMessageW(0xFFFF_FFF0, wm::APP, 0, 0), FALSE) };
    }

    #[test]
    fn timers_fire() {
        std::thread::spawn(|| unsafe {
            let id = SetTimer(std::ptr::null_mut(), 0, 10, 0);
            assert_ne!(id, 0);
            let mut m = MSG::default();
            assert_eq!(GetMessageW(&mut m, std::ptr::null_mut(), 0, 0), TRUE);
            assert_eq!(m.message, wm::TIMER);
            assert_eq!(m.wparam, id);
            assert_eq!(KillTimer(std::ptr::null_mut(), id), TRUE);
            let hwnd = std::ptr::null_mut();
            let system = SetSystemTimer(hwnd, 0, 10, 0);
            assert_ne!(system, 0);
            assert_eq!(KillTimer(hwnd, system), FALSE);
            assert_eq!(GetMessageW(&mut m, hwnd, 0, 0), TRUE);
            assert_eq!((m.message, m.wparam), (WM_SYSTIMER, system));
            assert_eq!(KillSystemTimer(hwnd, system), TRUE);
            let regular = SetCoalescableTimer(hwnd, 0, 10, 0, u32::MAX);
            assert_ne!(regular, 0);
            assert_eq!(KillTimer(hwnd, regular), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn filtered_peek_preserves_due_timer_for_a_later_wait() {
        unsafe {
            let hwnd = std::ptr::null_mut();
            let id = SetTimer(hwnd, 0, 60_000, 0);
            assert_ne!(id, 0);
            let q = current_queue();
            {
                let g = handles::wait_lock();
                let st = q.st.get(&g);
                st.timers.iter_mut().find(|t| t.id == id).unwrap().due = now_ms();
                assert!(timer_wake::expire(&q, st, now_ms()));
            }
            let mut msg = MSG::default();
            assert_eq!(PeekMessageW(&mut msg, hwnd, wm::USER, wm::USER, PM_REMOVE), FALSE);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(PeekMessageW(&mut msg, hwnd, wm::TIMER, wm::TIMER, PM_NOREMOVE), TRUE);
            assert_eq!(msg.wparam, id);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(KillTimer(hwnd, id), TRUE);
            detach_current_queue();
        }
    }

    #[test]
    fn input_event_consumes_each_timer_deadline_once() {
        use crate::kernel32::threads::WaitForSingleObject;
        unsafe {
            let hwnd = std::ptr::null_mut();
            let event = get_input_event(QS_TIMER);
            let id = SetTimer(hwnd, 0, 10, 0);
            assert_ne!(id, 0);
            assert_eq!(WaitForSingleObject(event, 2000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(queue_status(QS_TIMER, true), (QS_TIMER << 16) | QS_TIMER);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            let mut msg = MSG::default();
            assert_eq!(PeekMessageW(&mut msg, hwnd, wm::TIMER, wm::TIMER, PM_REMOVE), TRUE);
            assert_eq!(msg.wparam, id);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 2000, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(KillTimer(hwnd, id), TRUE);
            detach_current_queue();
        }
    }

    fn expire_timer_for_test(q: &Queue, hwnd: usize, id: usize, message: u32) {
        let g = handles::wait_lock();
        let st = q.st.get(&g);
        let now = now_ms();
        st.timers
            .iter_mut()
            .find(|t| t.hwnd == hwnd && t.id == id && t.message == message)
            .unwrap()
            .due = now;
        assert!(timer_wake::expire(q, st, now));
    }

    #[test]
    fn filtered_hwnd_and_systimer_peek_preserve_notified_timer_without_resurrecting() {
        std::thread::spawn(|| unsafe {
            let hwnd1 = window::create_virtual_dialog_hwnd(
                "TimerFilterTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let hwnd2 = window::create_virtual_dialog_hwnd(
                "TimerFilterTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert!(hwnd1 != 0 && hwnd2 != 0 && hwnd1 != hwnd2);
            let q = current_queue();
            let mut msg = MSG::default();

            // 1. hwnd filter excluding a notified timer preserves QS_TIMER.
            assert_eq!(SetTimer(hwnd1 as HWND, 1, 60_000, 0), 1);
            expire_timer_for_test(&q, hwnd1, 1, wm::TIMER);
            assert_eq!(PeekMessageW(&mut msg, hwnd2 as HWND, 0, 0, PM_REMOVE), FALSE);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(PeekMessageW(&mut msg, usize::MAX as HWND, 0, 0, PM_REMOVE), FALSE);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            // Observing via a matching filter consumes the change once and does not resurrect on later misses.
            assert_eq!(PeekMessageW(&mut msg, hwnd1 as HWND, 0, 0, PM_NOREMOVE), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, wm::TIMER, 1));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(
                MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, MWMO_INPUTAVAILABLE),
                WAIT_OBJECT_0
            );
            assert_eq!(PeekMessageW(&mut msg, hwnd2 as HWND, 0, 0, PM_REMOVE), FALSE);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(PeekMessageW(&mut msg, hwnd1 as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!(KillTimer(hwnd1 as HWND, 1), TRUE);

            // 2. WM_TIMER vs WM_SYSTIMER filter exclusion preserves the other timer kind.
            assert_eq!(SetSystemTimer(hwnd1 as HWND, 2, 60_000, 0), 2);
            expire_timer_for_test(&q, hwnd1, 2, WM_SYSTIMER);
            assert_eq!(
                PeekMessageW(&mut msg, std::ptr::null_mut(), wm::TIMER, wm::TIMER, PM_REMOVE),
                FALSE
            );
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(
                PeekMessageW(&mut msg, std::ptr::null_mut(), WM_SYSTIMER, WM_SYSTIMER, PM_REMOVE),
                TRUE
            );
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, WM_SYSTIMER, 2));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(KillSystemTimer(hwnd1 as HWND, 2), TRUE);

            assert_eq!(SetTimer(hwnd1 as HWND, 3, 60_000, 0), 3);
            expire_timer_for_test(&q, hwnd1, 3, wm::TIMER);
            assert_eq!(
                PeekMessageW(&mut msg, std::ptr::null_mut(), WM_SYSTIMER, WM_SYSTIMER, PM_REMOVE),
                FALSE
            );
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(
                PeekMessageW(&mut msg, std::ptr::null_mut(), wm::TIMER, wm::TIMER, PM_REMOVE),
                TRUE
            );
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, wm::TIMER, 3));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(KillTimer(hwnd1 as HWND, 3), TRUE);

            // 3. Consuming a matching timer keeps QS_TIMER for an excluded notified timer.
            assert_eq!(SetTimer(hwnd1 as HWND, 10, 60_000, 0), 10);
            assert_eq!(SetTimer(hwnd2 as HWND, 20, 60_000, 0), 20);
            expire_timer_for_test(&q, hwnd1, 10, wm::TIMER);
            expire_timer_for_test(&q, hwnd2, 20, wm::TIMER);
            assert_eq!(PeekMessageW(&mut msg, hwnd2 as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd2, wm::TIMER, 20));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(PeekMessageW(&mut msg, hwnd1 as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, wm::TIMER, 10));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(KillTimer(hwnd1 as HWND, 10), TRUE);
            assert_eq!(KillTimer(hwnd2 as HWND, 20), TRUE);

            assert_eq!(window::DestroyWindow(hwnd1 as HWND), TRUE);
            assert_eq!(window::DestroyWindow(hwnd2 as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn filtered_get_message_does_not_spin_or_lose_excluded_notified_timer() {
        std::thread::spawn(|| unsafe {
            let hwnd1 = window::create_virtual_dialog_hwnd(
                "TimerBlockingFilterTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let hwnd2 = window::create_virtual_dialog_hwnd(
                "TimerBlockingFilterTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert!(hwnd1 != 0 && hwnd2 != 0 && hwnd1 != hwnd2);
            let q = current_queue();
            let mut msg = MSG::default();

            // 1. Wrong-hwnd notified timer neither signals RetrieveWaiter nor is lost across GetMessageW.
            assert_eq!(SetTimer(hwnd1 as HWND, 1, 60_000, 0), 1);
            expire_timer_for_test(&q, hwnd1, 1, wm::TIMER);
            let hwnd_waiter = RetrieveWaiter {
                q: q.clone(),
                filter: filter631::PreparedFilter::prepare(Filter {
                    hwnd: hwnd2,
                    min: 0,
                    max: 0,
                    kinds: QS_ALLINPUT,
                }),
                timers: true,
            };
            assert!(!hwnd_waiter.is_signaled(&handles::wait_lock(), q.tid));
            std::thread::scope(|s| {
                s.spawn(|| {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while q.waiting_for_input.load(Ordering::Acquire) == 0 {
                        assert!(std::time::Instant::now() < until);
                        std::thread::yield_now();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    q.post(MSG {
                        hwnd: hwnd2,
                        message: wm::USER + 7,
                        wparam: 1,
                        lparam: 2,
                        ..MSG::default()
                    });
                });
                assert_eq!(GetMessageW(&mut msg, hwnd2 as HWND, 0, 0), TRUE);
            });
            assert_eq!((msg.hwnd, msg.message, msg.wparam, msg.lparam), (hwnd2, wm::USER + 7, 1, 2));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(PeekMessageW(&mut msg, hwnd1 as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, wm::TIMER, 1));
            assert_eq!(KillTimer(hwnd1 as HWND, 1), TRUE);

            // 2. Excluded WM_SYSTIMER does not spin a WM_TIMER-only GetMessageW, which wakes on a real WM_TIMER.
            assert_eq!(SetSystemTimer(hwnd1 as HWND, 2, 60_000, 0), 2);
            expire_timer_for_test(&q, hwnd1, 2, WM_SYSTIMER);
            let timer_only_waiter = RetrieveWaiter {
                q: q.clone(),
                filter: filter631::PreparedFilter::prepare(Filter {
                    hwnd: 0,
                    min: wm::TIMER,
                    max: wm::TIMER,
                    kinds: QS_ALLINPUT,
                }),
                timers: true,
            };
            assert!(!timer_only_waiter.is_signaled(&handles::wait_lock(), q.tid));
            assert_eq!(SetTimer(hwnd1 as HWND, 3, 20, 0), 3);
            assert_eq!(GetMessageW(&mut msg, std::ptr::null_mut(), wm::TIMER, wm::TIMER), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, wm::TIMER, 3));
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(
                PeekMessageW(&mut msg, std::ptr::null_mut(), WM_SYSTIMER, WM_SYSTIMER, PM_REMOVE),
                TRUE
            );
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (hwnd1, WM_SYSTIMER, 2));
            assert_eq!(KillTimer(hwnd1 as HWND, 3), TRUE);
            assert_eq!(KillSystemTimer(hwnd1 as HWND, 2), TRUE);

            assert_eq!(window::DestroyWindow(hwnd1 as HWND), TRUE);
            assert_eq!(window::DestroyWindow(hwnd2 as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn timer_kill_replace_and_purge_clear_stale_qs_timer() {
        std::thread::spawn(|| unsafe {
            let hwnd1 = window::create_virtual_dialog_hwnd(
                "TimerStaleQsTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let hwnd2 = window::create_virtual_dialog_hwnd(
                "TimerStaleQsTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert!(hwnd1 != 0 && hwnd2 != 0 && hwnd1 != hwnd2);
            let q = current_queue();
            let null = std::ptr::null_mut();

            // 1. Killing the last notified timer clears QS_TIMER.
            let id = SetTimer(null, 0, 60_000, 0);
            assert_ne!(id, 0);
            expire_timer_for_test(&q, 0, id, wm::TIMER);
            assert_eq!(queue_status(QS_TIMER, false), (QS_TIMER << 16) | QS_TIMER);
            assert_eq!(KillTimer(null, id), TRUE);
            assert_eq!(GetQueueStatus(QS_TIMER), 0);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(
                MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, MWMO_INPUTAVAILABLE),
                WAIT_TIMEOUT
            );

            // 2. Replacing the last notified timer (thread and window) clears QS_TIMER.
            let id = SetTimer(null, 0, 60_000, 0);
            assert_ne!(id, 0);
            expire_timer_for_test(&q, 0, id, wm::TIMER);
            assert_eq!(SetTimer(null, id, 60_000, 0), id);
            assert_eq!(GetQueueStatus(QS_TIMER), 0);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(KillTimer(null, id), TRUE);

            assert_eq!(SetTimer(hwnd1 as HWND, 5, 60_000, 0), 5);
            expire_timer_for_test(&q, hwnd1, 5, wm::TIMER);
            assert_eq!(SetTimer(hwnd1 as HWND, 5, 60_000, 0), 5);
            assert_eq!(GetQueueStatus(QS_TIMER), 0);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(KillTimer(hwnd1 as HWND, 5), TRUE);

            // 3. Purging the window owning the last notified timer clears QS_TIMER.
            assert_eq!(SetTimer(hwnd1 as HWND, 6, 60_000, 0), 6);
            expire_timer_for_test(&q, hwnd1, 6, wm::TIMER);
            assert_eq!(window::DestroyWindow(hwnd1 as HWND), TRUE);
            assert_eq!(GetQueueStatus(QS_TIMER), 0);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);
            assert_eq!(
                MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, MWMO_INPUTAVAILABLE),
                WAIT_TIMEOUT
            );

            // 4. Killing one of two notified timers preserves QS_TIMER until the second is removed.
            assert_eq!(SetTimer(hwnd2 as HWND, 7, 60_000, 0), 7);
            let tid_timer = SetTimer(null, 0, 60_000, 0);
            assert_ne!(tid_timer, 0);
            expire_timer_for_test(&q, hwnd2, 7, wm::TIMER);
            expire_timer_for_test(&q, 0, tid_timer, wm::TIMER);
            assert_eq!(KillTimer(hwnd2 as HWND, 7), TRUE);
            assert_eq!(queue_status(QS_TIMER, false), (QS_TIMER << 16) | QS_TIMER);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_OBJECT_0);
            assert_eq!(KillTimer(null, tid_timer), TRUE);
            assert_eq!(GetQueueStatus(QS_TIMER), 0);
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_TIMER, 0), WAIT_TIMEOUT);

            assert_eq!(window::DestroyWindow(hwnd2 as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn thread_timer_reuses_matching_existing_id_when_hwnd_is_null() {
        std::thread::spawn(|| unsafe {
            let null = std::ptr::null_mut();
            let q = current_queue();
            let id = SetTimer(null, 0, 60_000, 0x1111);
            assert_ne!(id, 0);
            assert_eq!(SetTimer(null, id, 30_000, 0x2222), id);
            {
                let g = handles::wait_lock();
                let st = q.st.get(&g);
                assert_eq!(st.timers.len(), 1);
                assert_eq!((st.timers[0].id, st.timers[0].interval, st.timers[0].proc_), (id, 30_000, 0x2222));
            }
            assert_eq!(SetCoalescableTimer(null, id, 45_000, 0x3333, u32::MAX), id);
            {
                let g = handles::wait_lock();
                let st = q.st.get(&g);
                assert_eq!(st.timers.len(), 1);
                assert_eq!((st.timers[0].id, st.timers[0].interval, st.timers[0].proc_), (id, 45_000, 0x3333));
            }
            let bogus = id.wrapping_add(0x1000);
            let fresh = SetTimer(null, bogus, 60_000, 0);
            assert!(fresh != 0 && fresh != id && fresh != bogus);
            let sys = SetSystemTimer(null, id, 60_000, 0);
            assert!(sys != 0 && sys != id);
            assert_eq!(SetSystemTimer(null, sys, 25_000, 0), sys);
            assert_eq!(KillTimer(null, id), TRUE);
            let after_kill = SetTimer(null, id, 60_000, 0);
            assert!(after_kill != 0 && after_kill != id);

            assert_eq!(KillTimer(null, fresh), TRUE);
            assert_eq!(KillTimer(null, after_kill), TRUE);
            assert_eq!(KillSystemTimer(null, sys), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn msg_wait_uses_the_underlying_event_and_checks_wait_all_identity() {
        use crate::kernel32::threads::WaitForSingleObject;
        unsafe {
            let event = get_input_event(QS_POSTMESSAGE);
            let alias = handles::duplicate(event).unwrap();
            assert_eq!(MsgWaitForMultipleObjectsEx(1, &alias, 0, QS_POSTMESSAGE, MWMO_WAITALL), WAIT_FAILED);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let explicit = handles::insert(Arc::new(handles::Event::new(false, true, None)));
            assert_eq!(MsgWaitForMultipleObjectsEx(1, &explicit, 0, 0, MWMO_WAITALL), WAIT_TIMEOUT);
            let q = current_queue();
            q.post(MSG { message: wm::USER + 1, ..MSG::default() });
            assert_eq!(MsgWaitForMultipleObjectsEx(1, &explicit, 0, QS_POSTMESSAGE, 0), WAIT_OBJECT_0 + 1);
            assert_eq!(WaitForSingleObject(explicit, 0), WAIT_OBJECT_0);
            let proxy = handles::get_as::<handles::Event>(alias).unwrap();
            std::thread::scope(|s| {
                s.spawn(|| {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while q.st.get(&handles::wait_lock()).input_event_mask & QS_KEY == 0 {
                        assert!(std::time::Instant::now() < until);
                        std::thread::yield_now();
                    }
                    proxy.set();
                });
                assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 2500, QS_KEY, 0), WAIT_OBJECT_0);
            });
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert!(handles::close(alias));
            assert!(handles::close(explicit));
            detach_current_queue();
        }
    }

    #[test]
    fn msg_wait_all_requires_both_handle_and_message() {
        std::thread::spawn(|| unsafe {
            let mut m = MSG::default();
            PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
            let tid = crate::teb::thread_id();
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());

            // 1. Only the event is signaled -> MWMO_WAITALL must time out.
            assert_eq!(crate::kernel32::threads::SetEvent(ev), TRUE);
            let r1 = MsgWaitForMultipleObjectsEx(1, &ev, 20, QS_POSTMESSAGE, MWMO_WAITALL | MWMO_INPUTAVAILABLE);
            assert_eq!(r1, WAIT_TIMEOUT);

            // 2. Only a message is queued (event reset) -> MWMO_WAITALL must time out.
            assert_eq!(crate::kernel32::threads::ResetEvent(ev), TRUE);
            assert_eq!(PostThreadMessageW(tid, wm::USER + 10, 1, 2), TRUE);
            let r2 = MsgWaitForMultipleObjectsEx(1, &ev, 20, QS_POSTMESSAGE, MWMO_WAITALL | MWMO_INPUTAVAILABLE);
            assert_eq!(r2, WAIT_TIMEOUT);

            // 3. Both event and message satisfied -> MWMO_WAITALL succeeds.
            assert_eq!(crate::kernel32::threads::SetEvent(ev), TRUE);
            let r3 = MsgWaitForMultipleObjectsEx(1, &ev, 1_000, QS_POSTMESSAGE, MWMO_WAITALL | MWMO_INPUTAVAILABLE);
            assert_eq!(r3, WAIT_OBJECT_0);

            assert_eq!(crate::kernel32::threads::CloseHandle(ev), TRUE);
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn call_window_proc_requires_typed_wndproc_or_validated_guest_target() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
            PAGE_READWRITE,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        static UNREG_HITS: AtomicUsize = AtomicUsize::new(0);
        static TYPED_HITS: AtomicUsize = AtomicUsize::new(0);
        static GUEST_DISPATCH_TARGET: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn unregistered_host_fn(
            _hwnd: HWND,
            _msg: u32,
            _wp: WPARAM,
            _lp: LPARAM,
        ) -> LRESULT {
            UNREG_HITS.fetch_add(1, Ordering::SeqCst);
            0x7777
        }

        unsafe extern "win64" fn registered_typed_proc(
            _hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            TYPED_HITS.fetch_add(1, Ordering::SeqCst);
            (msg as isize) + (wp as isize) + lp
        }

        unsafe fn mock_guest_dispatcher(
            va: u64,
            _rcx: u64,
            rdx: u64,
            r8: u64,
            r9: u64,
            _a5: u64,
            _a6: u64,
            _a7: u64,
            _a8: u64,
        ) -> u64 {
            GUEST_DISPATCH_TARGET.store(va as usize, Ordering::SeqCst);
            0x1000 + rdx + r8 + r9
        }

        std::thread::spawn(|| unsafe {
            UNREG_HITS.store(0, Ordering::SeqCst);
            TYPED_HITS.store(0, Ordering::SeqCst);
            GUEST_DISPATCH_TARGET.store(0, Ordering::SeqCst);

            // 1. Unregistered raw host function pointer is rejected BEFORE invocation (both W & A).
            let raw_host = unregistered_host_fn as *const () as usize;
            crate::teb::set_last_error(0);
            assert_eq!(CallWindowProcW(raw_host, std::ptr::null_mut(), wm::USER, 1, 2), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(UNREG_HITS.load(Ordering::SeqCst), 0);

            crate::teb::set_last_error(0);
            assert_eq!(CallWindowProcA(raw_host, std::ptr::null_mut(), wm::USER, 1, 2), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(UNREG_HITS.load(Ordering::SeqCst), 0);

            // 2. Explicitly registered typed host WNDPROC works via its opaque 0xFFFFxxxx handle,
            //    and the raw host pointer itself remains rejected.
            let handle = super::super::register_typed_host_wndproc(registered_typed_proc);
            assert_eq!(handle >> 16, 0xFFFF);
            assert_ne!(handle, registered_typed_proc as *const () as usize);
            assert_eq!(
                CallWindowProcW(handle, std::ptr::null_mut(), wm::USER, 10, 20),
                (wm::USER as isize) + 30
            );
            assert_eq!(TYPED_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(
                CallWindowProcW(registered_typed_proc as *const () as usize, std::ptr::null_mut(), wm::USER, 10, 20),
                0
            );
            assert_eq!(TYPED_HITS.load(Ordering::SeqCst), 1);

            // 3. Built-in opaque WNDPROC handles (e.g. DefWindowProcW, Edit) work directly.
            assert_eq!(
                CallWindowProcW(super::super::WNDPROC_HANDLE_EDIT, std::ptr::null_mut(), wm::GETDLGCODE, 0, 0),
                0x0001 | 0x0008 | 0x0080 // DLGC_WANTARROWS | DLGC_HASSETSEL | DLGC_WANTCHARS
            );

            // 4. Guest VirtualAlloc executable page is rejected when no guest dispatcher is active,
            //    non-executable RW guest page is always rejected, and executable guest page is
            //    dispatched when a guest dispatcher is active.
            let rw_page = VirtualAlloc(std::ptr::null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            let rwx_page = VirtualAlloc(std::ptr::null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!rw_page.is_null() && !rwx_page.is_null());

            // No guest dispatcher installed -> even executable guest memory is rejected safely.
            assert_eq!(CallWindowProcW(rwx_page as usize, std::ptr::null_mut(), wm::USER, 3, 4), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            {
                let _disp = crate::tests::install_test_guest_dispatcher(Some(mock_guest_dispatcher));
                // Non-executable guest memory still rejected even with guest dispatcher active.
                crate::teb::set_last_error(0);
                assert_eq!(CallWindowProcW(rw_page as usize, std::ptr::null_mut(), wm::USER, 3, 4), 0);
                assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
                assert_eq!(GUEST_DISPATCH_TARGET.load(Ordering::SeqCst), 0);

                // Unregistered raw host function still rejected even with guest dispatcher active.
                crate::teb::set_last_error(0);
                assert_eq!(CallWindowProcW(raw_host, std::ptr::null_mut(), wm::USER, 3, 4), 0);
                assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
                assert_eq!(UNREG_HITS.load(Ordering::SeqCst), 0);
                assert_eq!(GUEST_DISPATCH_TARGET.load(Ordering::SeqCst), 0);

                // Validated executable guest VM target dispatches cleanly through guest dispatcher.
                assert_eq!(
                    CallWindowProcW(rwx_page as usize, std::ptr::null_mut(), wm::USER, 3, 4),
                    (0x1000 + wm::USER as isize + 7)
                );
                assert_eq!(GUEST_DISPATCH_TARGET.load(Ordering::SeqCst), rwx_page as usize);
            }

            assert_eq!(VirtualFree(rw_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(rwx_page, 0, MEM_RELEASE), TRUE);
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reply_message_unblocks_cross_thread_sender_early() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const WM_EARLY_REPLY: u32 = wm::USER + 0x55;

        static SENDER_GOT_REPLY: AtomicBool = AtomicBool::new(false);
        static WNDPROC_OBSERVED_SENDER_UNBLOCKED: AtomicBool = AtomicBool::new(false);

        unsafe extern "win64" fn reply_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_EARLY_REPLY {
                assert_eq!(InSendMessage(), TRUE);
                assert_eq!(InSendMessageEx(std::ptr::null_mut()), ISMEX_SEND);
                let mut raw = [0x5au8; std::mem::size_of::<MSG>() + 2];
                let unaligned = raw.as_mut_ptr().add(1).cast::<MSG>();
                assert_eq!(QuerySendMessage(unaligned), TRUE);
                let qm = unaligned.read_unaligned();
                assert_eq!((qm.hwnd, qm.message, qm.wparam, qm.lparam), (hwnd as usize, msg, wparam, lparam));
                assert_eq!((raw[0], raw[std::mem::size_of::<MSG>() + 1]), (0x5a, 0x5a));
                assert_eq!(ReplyMessage(0x1234), TRUE);
                assert_eq!(InSendMessageEx(std::ptr::null_mut()), ISMEX_SEND | ISMEX_REPLIED);
                // Second ReplyMessage on same send returns TRUE without overwriting.
                assert_eq!(ReplyMessage(0x9999), TRUE);
                // Wait up to 2s to prove sender unblocked BEFORE WndProc returned!
                let start = std::time::Instant::now();
                while !SENDER_GOT_REPLY.load(Ordering::Acquire) && start.elapsed().as_millis() < 2000 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                WNDPROC_OBSERVED_SENDER_UNBLOCKED.store(
                    SENDER_GOT_REPLY.load(Ordering::Acquire),
                    Ordering::Release,
                );
                return 0x7777; // must NOT overwrite the early 0x1234 reply
            }
            super::defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        SENDER_GOT_REPLY.store(false, Ordering::Release);
        WNDPROC_OBSERVED_SENDER_UNBLOCKED.store(false, Ordering::Release);

        // Outside an inter-thread SendMessage, ReplyMessage and QuerySendMessage return FALSE.
        unsafe {
            assert_eq!(InSendMessage(), FALSE);
            assert_eq!(ReplyMessage(1), FALSE);
            assert_eq!(QuerySendMessage(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            let mut probe = MSG::default();
            probe.message = 0x1234;
            assert_eq!(QuerySendMessage(&mut probe), FALSE);
            assert_eq!(probe.message, 0x1234);
        }

        let (tx_hwnd, rx_hwnd) = std::sync::mpsc::channel::<usize>();
        let (tx_done, rx_done) = std::sync::mpsc::channel::<()>();

        let owner = std::thread::spawn(move || unsafe {
            let cls = crate::strings::to_wide_z("EarlyReplyTestWnd");
            let wc = super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::register_typed_host_wndproc(reply_wndproc),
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
            let _ = super::class::RegisterClassExW(&wc);
            let hwnd = super::window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP,
                0, 0, 50, 50, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            tx_hwnd.send(hwnd as usize).unwrap();

            // Pump until sender finishes.
            let mut m = MSG::default();
            while rx_done.try_recv().is_err() {
                let _ = PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = super::window::DestroyWindow(hwnd);
        });

        let hwnd = rx_hwnd.recv().unwrap();
        let sender = std::thread::spawn(move || unsafe {
            let res = SendMessageW(hwnd as HWND, WM_EARLY_REPLY, 0, 0);
            assert_eq!(res, 0x1234, "sender must receive early ReplyMessage value");
            SENDER_GOT_REPLY.store(true, Ordering::Release);
        });
        sender.join().unwrap();
        tx_done.send(()).unwrap();
        owner.join().unwrap();

        assert!(
            WNDPROC_OBSERVED_SENDER_UNBLOCKED.load(Ordering::Acquire),
            "sender must unblock before receiver WndProc returns"
        );
    }

    #[test]
    fn msg_wait_accepts_unaligned_and_null_zero_handles() {
        std::thread::spawn(|| unsafe {
            // Zero handles with NULL pointer is valid on Windows.
            assert_eq!(MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 0, QS_ALLINPUT, 0), WAIT_TIMEOUT);

            // Unaligned handle array must not panic.
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, TRUE, std::ptr::null());
            assert!(!ev.is_null());
            let mut raw = [0u8; 16];
            let unaligned = raw.as_mut_ptr().add(4) as *mut HANDLE;
            assert!(!unaligned.is_aligned());
            std::ptr::write_unaligned(unaligned, ev);
            assert_eq!(MsgWaitForMultipleObjectsEx(1, unaligned, 0, QS_ALLINPUT, 0), WAIT_OBJECT_0);
            assert_eq!(crate::kernel32::threads::CloseHandle(ev), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn queue_status_invalid_flags_peek_invalid_hwnd_and_unaligned_msg() {
        std::thread::spawn(|| unsafe {
            let mut m = MSG::default();
            // Ensure queue exists and post a thread message.
            let _ = PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(PostMessageW(std::ptr::null_mut(), wm::USER + 7, 1, 2), TRUE);

            // Invalid QS flags fail with ERROR_INVALID_FLAGS and do not consume pending wake bits.
            crate::teb::set_last_error(0);
            assert_eq!(GetQueueStatus(0xFFFF_FFFF), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_FLAGS);

            let qs = GetQueueStatus(QS_POSTMESSAGE);
            assert_ne!(qs & QS_POSTMESSAGE, 0);
            assert_ne!((qs >> 16) & QS_POSTMESSAGE, 0);
            assert_eq!(GetQueueStatus(QS_POSTMESSAGE), QS_POSTMESSAGE << 16);
            assert_eq!(InSendMessageEx(std::ptr::null_mut()), 0);
            assert_eq!(SetMessageExtraInfo(-42), 0);
            assert_eq!(GetMessageExtraInfo(), -42);
            assert_eq!(SetMessageExtraInfo(0), -42);
            assert_eq!(GetMessageExtraInfo(), 0);

            // PeekMessage rejects invalid non-sentinel HWNDs with ERROR_INVALID_WINDOW_HANDLE.
            crate::teb::set_last_error(0);
            assert_eq!(PeekMessageW(&mut m, 0xDEAD_BEEFusize as HWND, 0, 0, PM_REMOVE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // Drain posted message and verify unaligned MSG pointers in TranslateMessage/DispatchMessageW.
            assert_eq!(PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE), TRUE);
            let mut raw = vec![0u8; std::mem::size_of::<MSG>() + 1];
            let unaligned_msg = raw.as_mut_ptr().add(1) as *mut MSG;
            assert!(!unaligned_msg.is_aligned());
            std::ptr::write_unaligned(
                unaligned_msg,
                MSG {
                    hwnd: 0,
                    message: wm::KEYDOWN,
                    wparam: b'A' as usize,
                    lparam: 0,
                    time: 1,
                    pt: POINT::default(),
                    l_private: 0,
                },
            );
            assert_eq!(TranslateMessage(unaligned_msg), TRUE);
            assert_eq!(DispatchMessageW(unaligned_msg), 0);
        })
        .join()
        .unwrap();
    }
}
