//! Client capture for injected contacts. CAPTURE is a leaf lock. Queue
//! retrieval and delegate capture both take the queue wait lock first.
use super::{
    window, Frame, CANCELED, DOWN, MSG, POINTER_FLAG_CAPTURECHANGED, UP, WM_POINTERDOWN,
    WM_POINTERENTER, WM_POINTERUP, WM_POINTERUPDATE,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

// A pointer ID can be reused before its old UP has left the message queue.
// Keep retrieval and notification state on the exact DOWN generation.
type Key = (u16, u32);
const MAX_RECORDS: usize = 65 * 256 + 4096; // injection sources plus pending delegate backlog

struct Record {
    device: usize,
    owner: CaptureCandidate,
    down: Weak<Frame>,
    retrieved: Option<Arc<Frame>>,
    ended: bool,
    captured: bool,
}

#[derive(Default)]
struct State {
    records: HashMap<Key, Record>,
    pending: BTreeSet<(u32, Key)>,
}

static CAPTURE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
static HAS_PENDING: AtomicBool = AtomicBool::new(false);

impl State {
    fn retire(&mut self, key: Key) {
        if let Some(r) = self.records.remove(&key) {
            self.pending.remove(&(r.owner.owner_tid, key));
            HAS_PENDING.store(!self.pending.is_empty(), Ordering::Release);
        }
    }

    fn retain(&mut self, keep: impl Fn(&Record) -> bool) {
        self.records.retain(|_, r| keep(r));
        self.pending.retain(|(_, key)| self.records.contains_key(key));
        HAS_PENDING.store(!self.pending.is_empty(), Ordering::Release);
    }
}

#[derive(Clone)]
pub(crate) struct CaptureCandidate {
    pub(crate) hwnd: usize,
    pub(crate) weak: Weak<window::Window>,
    pub(crate) owner_tid: u32,
}

pub(in crate::user32) struct PendingCaptureNotification {
    pub(in crate::user32) pointer_id: u16,
    pub(in crate::user32) hwnd: usize,
    pub(in crate::user32) weak: Weak<window::Window>,
    pub(in crate::user32) frame: Arc<Frame>,
}

pub(super) fn register_frame(
    device: usize,
    hwnd: usize,
    weak: &Weak<window::Window>,
    owner_tid: u32,
    frame: &Arc<Frame>,
) {
    let mut st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    for (contact, &down_id) in frame.contacts.iter().zip(&frame.down_frame_ids) {
        let p = contact.pointer();
        let key = (p.id as u16, down_id);
        if down_id == 0 || key.0 == 0 {
            continue;
        }
        if p.flags & (UP | CANCELED) != 0 {
            if let Some(rec) = st.records.get_mut(&key) {
                rec.ended = true;
            }
        } else if p.flags & DOWN != 0 {
            if st.records.len() >= MAX_RECORDS {
                // Discard only history whose input has ended. Never evict a
                // live contact or a promised notification to make room.
                let State { records, pending } = &mut *st;
                records.retain(|&k, r| !r.ended || pending.contains(&(r.owner.owner_tid, k)));
            }
            if st.records.len() >= MAX_RECORDS || st.records.try_reserve(1).is_err() {
                log::warn!("pointer capture capacity exhausted");
                continue;
            }
            st.records.entry(key).or_insert_with(|| Record {
                device,
                owner: CaptureCandidate { hwnd, weak: weak.clone(), owner_tid },
                down: Arc::downgrade(frame),
                retrieved: None,
                ended: false,
                captured: false,
            });
        }
    }
}

pub(super) fn retarget_contact(
    pid: u16,
    down_id: u32,
    hwnd: usize,
    weak: Weak<window::Window>,
    owner_tid: u32,
) {
    let mut st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(rec) = st.records.get_mut(&(pid, down_id)) {
        if !rec.captured && !rec.owner.weak.ptr_eq(&weak) {
            rec.owner = CaptureCandidate { hwnd, weak, owner_tid };
            rec.retrieved = None;
        }
    }
}

pub(in crate::user32) fn on_owner_retrieved(tid: u32, msg: &MSG, frame: &Arc<Frame>) {
    let pid = msg.wparam as u16;
    let key = (pid, frame.down_frame_id(pid.into()));
    if key.1 == 0 {
        return;
    }
    let mut st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(rec) = st.records.get_mut(&key) else { return };
    if rec.owner.owner_tid != tid || rec.owner.hwnd != msg.hwnd || rec.captured {
        return;
    }
    if msg.message == WM_POINTERUP || frame.contact_flags(pid.into()) & CANCELED != 0 {
        st.retire(key);
    } else if matches!(msg.message, WM_POINTERDOWN | WM_POINTERENTER | WM_POINTERUPDATE) {
        rec.retrieved = Some(frame.clone());
    }
}

pub(in crate::user32) fn peek_delegate_capture_candidate(
    pid: u16,
    down_id: u32,
    caller: Option<u32>,
) -> Option<CaptureCandidate> {
    let st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    let r = st.records.get(&(pid, down_id))?;
    (!r.captured && caller != Some(r.owner.owner_tid)).then(|| r.owner.clone())
}

/// DeferNotifyDelegateCapture (win32kfull 0x13b32c). Some(true) means
/// the owner already removed input and needs a synchronous notification.
pub(in crate::user32) fn commit_delegate_capture(
    key: Key,
    owner: &CaptureCandidate,
) -> Option<bool> {
    let mut st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    let r = st.records.get_mut(&key)?;
    if r.captured || !r.owner.weak.ptr_eq(&owner.weak) || r.owner.owner_tid != owner.owner_tid {
        return None;
    }
    r.captured = true;
    if r.retrieved.is_some() {
        st.pending.insert((owner.owner_tid, key));
        HAS_PENDING.store(true, Ordering::Release);
        Some(true)
    } else {
        if let Some(frame) = r.down.upgrade() {
            frame.set_contact_flag(key.0.into(), POINTER_FLAG_CAPTURECHANGED);
        }
        st.retire(key);
        Some(false)
    }
}

pub(in crate::user32) fn has_pending_capture_notify(tid: u32) -> bool {
    if !HAS_PENDING.load(Ordering::Acquire) {
        return false;
    }
    let st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    st.pending.range((tid, (0, 0))..).next().is_some_and(|x| x.0 == tid)
}

pub(in crate::user32) fn pop_pending_capture_notify(tid: u32) -> Option<PendingCaptureNotification> {
    let mut st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    let &(owner, key) = st.pending.range((tid, (0, 0))..).next()?;
    if owner != tid {
        return None;
    }
    st.pending.remove(&(tid, key));
    HAS_PENDING.store(!st.pending.is_empty(), Ordering::Release);
    let rec = st.records.remove(&key)?;
    let frame = rec.retrieved?;
    frame.set_contact_flag(key.0.into(), POINTER_FLAG_CAPTURECHANGED);
    Some(PendingCaptureNotification {
        pointer_id: key.0,
        hwnd: rec.owner.hwnd,
        weak: rec.owner.weak,
        frame,
    })
}

pub(in crate::user32) fn forget_window(hwnd: usize) {
    CAPTURE.lock().unwrap_or_else(|p| p.into_inner()).retain(|r| r.owner.hwnd != hwnd);
}

pub(in crate::user32) fn forget_thread(tid: u32) {
    CAPTURE.lock().unwrap_or_else(|p| p.into_inner()).retain(|r| r.owner.owner_tid != tid);
}

pub(super) fn forget_device(id: usize) {
    CAPTURE.lock().unwrap_or_else(|p| p.into_inner()).retain(|r| r.device != id);
}

pub(in crate::user32) fn display_changed() {
    CAPTURE.lock().unwrap_or_else(|p| p.into_inner()).retain(|_| false);
}

#[cfg(test)]
pub(in crate::user32) fn stats_for_test() -> (usize, usize) {
    let st = CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    (st.records.len(), st.pending.len())
}
