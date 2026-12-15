//! Off-`WAIT_LOCK` HWND descendant snapshots and ancestry invalidation for
//! `GetMessage`/`PeekMessage` filters.
//!
//! Evaluating `window::is_child_of` under `handles::wait_lock()` inverts the
//! `table -> window -> wait_lock` lock order. Instead, HWND-filtered message
//! retrieval snapshots the root's `WS_CHILD` descendants (up to 64 hops across
//! all threads) outside `WAIT_LOCK`, stamps it with a monotonic ancestry
//! generation, and rechecks only that atomic generation under `WAIT_LOCK`.
//!
//! Unfiltered calls (`hwnd == 0` or `hwnd == (HWND)-1`) take no snapshot,
//! touch no atomics, and register no ancestry waiters.

use super::{window, Filter, Queue, Timer, MSG, QS_TIMER};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Monotonic generation bumped before releasing window locks whenever table
/// membership, `WinData::parent`, or `WS_CHILD` changes.
static ANCESTRY_GEN: AtomicU64 = AtomicU64::new(1);

/// Count of threads currently blocked in an HWND-filtered `retrieve()` wait.
static ACTIVE_WAITERS: AtomicUsize = AtomicUsize::new(0);

static NEXT_WAITER_ID: AtomicU64 = AtomicU64::new(1);

static FILTERED_WAITERS: OnceLock<Mutex<Vec<(u64, Arc<Queue>)>>> = OnceLock::new();

fn filtered_waiters() -> &'static Mutex<Vec<(u64, Arc<Queue>)>> {
    FILTERED_WAITERS.get_or_init(|| Mutex::new(Vec::new()))
}

#[inline]
fn ancestry_generation() -> u64 {
    ANCESTRY_GEN.load(Ordering::SeqCst)
}

/// Invalidate before unlocking, so a reader that observes the new hierarchy
/// cannot still use an old snapshot carrying the same generation.
pub(in crate::user32) fn invalidate_ancestry() {
    ANCESTRY_GEN.fetch_add(1, Ordering::SeqCst);
}

/// Notify only after releasing the window table and window data locks.
pub(in crate::user32) fn on_ancestry_changed() {
    if ACTIVE_WAITERS.load(Ordering::SeqCst) == 0 {
        return;
    }
    let targets: Vec<Arc<Queue>> = {
        let list = crate::thread::defer_lock(filtered_waiters());
        list.iter().map(|(_, q)| q.clone()).collect()
    };
    for q in targets {
        q.notify_dispatch();
    }
}

pub(super) struct FilteredWaiterGuard {
    id: u64,
}

impl FilteredWaiterGuard {
    fn register(q: &Arc<Queue>) -> Option<Self> {
        let id = NEXT_WAITER_ID.fetch_add(1, Ordering::Relaxed);
        let mut list = crate::thread::defer_lock(filtered_waiters());
        if !q.owner_attached.load(Ordering::Acquire) {
            return None;
        }
        list.push((id, q.clone()));
        ACTIVE_WAITERS.fetch_add(1, Ordering::SeqCst);
        Some(Self { id })
    }
}

// Forced termination can skip the stack guard. Remove only registrations
// for this queue generation, never a new queue using the same TID.
pub(super) fn retire(q: &Arc<Queue>) {
    let Some(waiters) = FILTERED_WAITERS.get() else {
        return;
    };
    let mut list = crate::thread::defer_lock(waiters);
    let before = list.len();
    list.retain(|(_, item)| !Arc::ptr_eq(q, item));
    ACTIVE_WAITERS.fetch_sub(before - list.len(), Ordering::Release);
}

impl Drop for FilteredWaiterGuard {
    fn drop(&mut self) {
        let mut list = crate::thread::defer_lock(filtered_waiters());
        if let Some(pos) = list.iter().position(|(id, _)| *id == self.id) {
            list.swap_remove(pos);
            ACTIVE_WAITERS.fetch_sub(1, Ordering::Release);
        }
    }
}

#[derive(Clone, Debug)]
enum HwndMatcher {
    /// `hwnd == 0`: match any window or thread message (unfiltered common path).
    Any,
    /// `hwnd == (HWND)-1`: match thread messages (`hwnd == 0`) only.
    ThreadOnly,
    /// Specific HWND `root`: match `root` plus its sorted `WS_CHILD` descendants
    /// within 64 hops captured at `generation`.
    Subtree {
        root: usize,
        generation: u64,
        descendants: Option<Arc<[usize]>>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct PreparedFilter {
    pub(super) raw: Filter,
    matcher: HwndMatcher,
}

impl PreparedFilter {
    #[inline]
    pub(super) fn prepare(raw: Filter) -> Self {
        let matcher = match raw.hwnd {
            0 => HwndMatcher::Any,
            usize::MAX => HwndMatcher::ThreadOnly,
            root => Self::snapshot_subtree(root),
        };
        Self { raw, matcher }
    }

    fn snapshot_subtree(root: usize) -> HwndMatcher {
        // Sample the generation BEFORE reading window state so any concurrent
        // mutation whose post-unlock bump happens afterward invalidates us.
        for _ in 0..4 {
            let generation = ancestry_generation();
            let descendants = window::snapshot_child_descendants(root);
            if ancestry_generation() == generation {
                return HwndMatcher::Subtree {
                    root,
                    generation,
                    descendants,
                };
            }
        }
        let generation = ancestry_generation();
        let descendants = window::snapshot_child_descendants(root);
        HwndMatcher::Subtree {
            root,
            generation,
            descendants,
        }
    }

    #[inline]
    pub(super) fn is_current(&self) -> bool {
        match self.matcher {
            HwndMatcher::Any | HwndMatcher::ThreadOnly => true,
            HwndMatcher::Subtree { generation, .. } => ancestry_generation() == generation,
        }
    }

    #[inline]
    pub(super) fn refresh_if_stale(&mut self) {
        if let HwndMatcher::Subtree {
            root, generation, ..
        } = self.matcher
        {
            if ancestry_generation() != generation {
                self.matcher = Self::snapshot_subtree(root);
            }
        }
    }

    #[inline]
    pub(super) fn hwnd_ok(&self, h: usize) -> bool {
        match &self.matcher {
            HwndMatcher::Any => true,
            HwndMatcher::ThreadOnly => h == 0,
            HwndMatcher::Subtree {
                root, descendants, ..
            } => {
                h == *root
                    || (h != 0
                        && descendants
                            .as_deref()
                            .is_some_and(|ids| ids.binary_search(&h).is_ok()))
            }
        }
    }

    #[inline]
    pub(super) fn ok(&self, m: &MSG) -> bool {
        self.raw.msg_ok(m.message) && self.hwnd_ok(m.hwnd)
    }

    #[inline]
    pub(super) fn timer_ok(&self, t: &Timer) -> bool {
        self.raw.kinds & QS_TIMER != 0 && self.raw.msg_ok(t.message) && self.hwnd_ok(t.hwnd)
    }

    #[inline]
    pub(super) fn register_waiter(&self, q: &Arc<Queue>) -> Option<FilteredWaiterGuard> {
        match self.matcher {
            HwndMatcher::Any | HwndMatcher::ThreadOnly => None,
            HwndMatcher::Subtree { .. } => FilteredWaiterGuard::register(q),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        current_queue, detach_current_queue, handles, now_ms, scan, scan_synthetic, timer_wake, wm,
        ws, Found, GetMessageW, InputMsg, KillTimer, MsgWaitForMultipleObjectsEx, PeekMessageW,
        PostMessageW, RetrieveWaiter, SetTimer, Waitable, FALSE, HWND, PM_REMOVE, QS_ALLINPUT,
        TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const STATIC_CLASS: [u16; 7] = [
        b'S' as u16,
        b'T' as u16,
        b'A' as u16,
        b'T' as u16,
        b'I' as u16,
        b'C' as u16,
        0,
    ];

    unsafe fn make_top_window() -> usize {
        let hwnd =
            window::create_virtual_dialog_hwnd("Filter631Test", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W);
        assert_ne!(hwnd, 0);
        hwnd
    }

    unsafe fn make_child_window(parent: usize) -> usize {
        let hwnd = window::CreateWindowExW(
            0,
            STATIC_CLASS.as_ptr(),
            null(),
            ws::CHILD,
            0,
            0,
            16,
            16,
            parent as HWND,
            0,
            null_mut(),
            null_mut(),
        ) as usize;
        assert_ne!(hwnd, 0);
        hwnd
    }

    fn expire_timer(q: &Queue, hwnd: usize, id: usize, message: u32) {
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

    fn wait_until_blocking(q: &Queue) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while q.waiting_for_input.load(Ordering::Acquire) == 0 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for GetMessage to block"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn forced_retirement_disarms_only_the_original_queue_generation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| {
            let q = current_queue();
            let count = || ACTIVE_WAITERS.load(Ordering::SeqCst);
            let before = count();
            let first = FilteredWaiterGuard::register(&q).unwrap();
            let nested = FilteredWaiterGuard::register(&q).unwrap();
            assert_eq!(count(), before + 2);
            super::super::retire_terminated_queue(q.tid);
            assert_eq!(count(), before);
            assert!(FilteredWaiterGuard::register(&q).is_none());

            let replacement = current_queue();
            assert_eq!(q.tid, replacement.tid);
            assert!(!Arc::ptr_eq(&q, &replacement));
            let live = FilteredWaiterGuard::register(&replacement).unwrap();
            retire(&q);
            drop((first, nested));
            assert_eq!(count(), before + 1);
            drop(live);
            assert_eq!(count(), before);
            detach_current_queue();
            unsafe { crate::teb::uninstall() };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn filtered_scan_synthetic_and_waiter_never_acquire_window_locks_under_wait_lock() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let root = make_top_window();
            let child = make_child_window(root);
            let other = make_top_window();
            let q = current_queue();

            assert_eq!(SetTimer(other as HWND, 11, 60_000, 0), 11);
            assert_eq!(SetTimer(child as HWND, 22, 60_000, 0), 22);
            expire_timer(&q, other, 11, wm::TIMER);

            q.post(MSG {
                hwnd: other,
                message: wm::USER + 1,
                wparam: 1,
                ..MSG::default()
            });
            q.post(MSG {
                hwnd: child,
                message: wm::USER + 2,
                wparam: 2,
                ..MSG::default()
            });
            q.post_input(InputMsg {
                msg: MSG {
                    hwnd: child,
                    message: wm::KEYDOWN,
                    wparam: b'A' as usize,
                    ..MSG::default()
                },
                ..InputMsg::default()
            });
            q.invalidate(other);
            q.invalidate(child);

            let compiled = PreparedFilter::prepare(Filter {
                hwnd: root,
                min: 0,
                max: 0,
                kinds: QS_ALLINPUT,
            });
            let child_win = window::get(child).unwrap();
            let other_win = window::get(other).unwrap();
            let waiter = RetrieveWaiter {
                q: q.clone(),
                filter: compiled.clone(),
                timers: true,
            };

            // Hold table write lock + WinData locks + WAIT_LOCK on the same thread:
            // any attempt to acquire table() or WinData under WAIT_LOCK would deadlock.
            window::with_table_write_lock_for_test(|| {
                let _child_d = child_win.data();
                let _other_d = other_win.data();
                let g = handles::wait_lock();
                assert!(compiled.is_current());
                {
                    let st = q.st.get(&g);
                    match scan(st, &compiled, true) {
                        Some(Found::Posted(p)) => {
                            assert_eq!(
                                (p.msg.hwnd, p.msg.message, p.msg.wparam),
                                (child, wm::USER + 2, 2)
                            );
                        }
                        _ => panic!("expected child posted message"),
                    }
                    // Remaining posted message belongs to `other`, so `scan` advances to `child`'s input.
                    match scan(st, &compiled, false) {
                        Some(Found::Input(_, m)) => {
                            assert_eq!(
                                (m.hwnd, m.message, m.wparam),
                                (child, wm::KEYDOWN, b'A' as usize)
                            );
                        }
                        _ => panic!("expected child input message"),
                    }
                    // Paint matches child while skipping other.
                    match scan_synthetic(st, &compiled, false) {
                        Some(Found::Synthetic(m)) => {
                            assert_eq!((m.hwnd, m.message), (child, wm::PAINT));
                        }
                        _ => panic!("expected child paint message"),
                    }
                    // Clear non-timer wake bits to test excluded-timer signaling without window locks.
                    st.wake &= QS_TIMER;
                }
                assert!(!waiter.is_signaled(&g, q.tid));
                {
                    let st = q.st.get(&g);
                    let now = now_ms();
                    st.timers.iter_mut().find(|t| t.hwnd == child).unwrap().due = now;
                    assert!(timer_wake::expire(&q, st, now));
                    st.paint.clear();
                    match scan_synthetic(st, &compiled, false) {
                        Some(Found::Synthetic(m)) => {
                            assert_eq!((m.hwnd, m.message, m.wparam), (child, wm::TIMER, 22));
                        }
                        _ => panic!("expected child timer message"),
                    }
                    // Re-arm child's change_pending to verify matching waiter signals without window locks.
                    st.timers
                        .iter_mut()
                        .find(|t| t.hwnd == child)
                        .unwrap()
                        .change_pending = true;
                    st.wake |= QS_TIMER;
                }
                assert!(waiter.is_signaled(&g, q.tid));
            });

            assert_eq!(KillTimer(child as HWND, 22), TRUE);
            assert_eq!(KillTimer(other as HWND, 11), TRUE);
            assert_eq!(window::DestroyWindow(root as HWND), TRUE);
            assert_eq!(window::DestroyWindow(other as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn cross_thread_ancestry_and_64_hop_limit_match_is_child_of() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tx_root, rx_root) = mpsc::channel::<usize>();
        let (tx_mid, rx_mid) = mpsc::channel::<usize>();
        let (tx_done, rx_done) = mpsc::channel::<()>();

        let helper = std::thread::spawn(move || unsafe {
            let root = rx_root.recv().unwrap();
            let mid = make_child_window(root);
            tx_mid.send(mid).unwrap();
            rx_done.recv().unwrap();
            assert_eq!(window::DestroyWindow(mid as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        });

        std::thread::spawn(move || unsafe {
            let root = make_top_window();
            tx_root.send(root).unwrap();
            let mid = rx_mid.recv().unwrap();
            let leaf = make_child_window(mid);

            // Cross-thread intermediate child `mid` still links `leaf` under `root`.
            assert!(window::is_child_of(leaf, root));
            assert_eq!(PostMessageW(leaf as HWND, wm::USER + 10, 77, 0), TRUE);
            let mut msg = MSG::default();
            assert_eq!(PeekMessageW(&mut msg, root as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!(
                (msg.hwnd, msg.message, msg.wparam),
                (leaf, wm::USER + 10, 77)
            );

            // 64-hop ceiling: hop 64 matches, hop 65 does not (matching `is_child_of`).
            let chain_root = make_top_window();
            let mut chain = Vec::with_capacity(65);
            let mut parent = chain_root;
            for _ in 0..65 {
                let c = make_child_window(parent);
                chain.push(c);
                parent = c;
            }
            let hop64 = chain[63];
            let hop65 = chain[64];
            assert!(window::is_child_of(hop64, chain_root));
            assert!(!window::is_child_of(hop65, chain_root));

            assert_eq!(PostMessageW(hop65 as HWND, wm::USER + 65, 65, 0), TRUE);
            assert_eq!(PostMessageW(hop64 as HWND, wm::USER + 64, 64, 0), TRUE);
            assert_eq!(
                PeekMessageW(&mut msg, chain_root as HWND, 0, 0, PM_REMOVE),
                TRUE
            );
            assert_eq!(
                (msg.hwnd, msg.message, msg.wparam),
                (hop64, wm::USER + 64, 64)
            );
            assert_eq!(
                PeekMessageW(&mut msg, chain_root as HWND, 0, 0, PM_REMOVE),
                FALSE
            );
            assert_eq!(PeekMessageW(&mut msg, hop65 as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!(
                (msg.hwnd, msg.message, msg.wparam),
                (hop65, wm::USER + 65, 65)
            );

            assert_eq!(window::DestroyWindow(chain_root as HWND), TRUE);
            assert_eq!(window::DestroyWindow(leaf as HWND), TRUE);
            tx_done.send(()).unwrap();
            helper.join().unwrap();
            assert_eq!(window::DestroyWindow(root as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn ancestry_mutations_invalidate_generation_and_wake_blocked_filtered_get_message() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // 1. Reparenting a foreign-thread intermediate window under `root` wakes
        //    Thread A's blocked `GetMessageW(root)` without sending a message to Thread A.
        let (tx_setup, rx_setup) = mpsc::channel::<(usize, Arc<Queue>)>();
        let (tx_mid, rx_mid) = mpsc::channel::<usize>();
        let (tx_reparent_ready, rx_reparent_ready) = mpsc::channel::<()>();
        let (tx_toggle_ready, rx_toggle_ready) = mpsc::channel::<()>();
        let (tx_finish, rx_finish) = mpsc::channel::<()>();

        let mutator = std::thread::spawn(move || unsafe {
            let (root, owner_q) = rx_setup.recv().unwrap();
            let g0 = ancestry_generation();
            let mid = make_top_window();
            assert!(
                ancestry_generation() > g0,
                "insert must bump ancestry generation"
            );
            tx_mid.send(mid).unwrap();

            // Wait until Thread A is blocked in GetMessageW(root) with a queued message on leaf.
            rx_reparent_ready.recv().unwrap();
            wait_until_blocking(&owner_q);
            std::thread::sleep(Duration::from_millis(15));

            // Make `mid` a WS_CHILD and reparent under `root` entirely on `mid`'s own thread.
            let g1 = ancestry_generation();
            let old_style = window::GetWindowLongW(mid as HWND, window::GWL_STYLE) as u32;
            window::SetWindowLongW(
                mid as HWND,
                window::GWL_STYLE,
                (old_style | ws::CHILD) as i32,
            );
            let g2 = ancestry_generation();
            assert!(g2 > g1, "WS_CHILD toggle must bump ancestry generation");
            assert!(!window::set_parent(mid as HWND, root as HWND).is_null());
            let g3 = ancestry_generation();
            assert!(g3 > g2, "SetParent must bump ancestry generation");

            // Phase 2: strip WS_CHILD from `mid`, wait for Thread A to block again with an
            // excluded expired timer on `leaf`, then re-enable WS_CHILD to wake Thread A.
            rx_toggle_ready.recv().unwrap();
            window::SetWindowLongW(
                mid as HWND,
                window::GWL_STYLE,
                (old_style & !ws::CHILD) as i32,
            );
            tx_mid.send(mid).unwrap();
            wait_until_blocking(&owner_q);
            std::thread::sleep(Duration::from_millis(15));

            // Unrelated insert/free while Thread A sleeps must not spin or lose excluded timers.
            let g4 = ancestry_generation();
            let transient = make_top_window();
            assert!(ancestry_generation() > g4);
            let g5 = ancestry_generation();
            assert_eq!(window::DestroyWindow(transient as HWND), TRUE);
            assert!(
                ancestry_generation() > g5,
                "free must bump ancestry generation"
            );
            wait_until_blocking(&owner_q);
            std::thread::sleep(Duration::from_millis(15));
            assert!(owner_q.waiting_for_input.load(Ordering::Acquire) > 0);

            // Re-enabling WS_CHILD on `mid` makes `leaf` match `root` and wakes GetMessageW.
            window::SetWindowLongW(
                mid as HWND,
                window::GWL_STYLE,
                (old_style | ws::CHILD) as i32,
            );

            rx_finish.recv().unwrap();
            assert_eq!(window::DestroyWindow(mid as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        });

        std::thread::spawn(move || unsafe {
            let root = make_top_window();
            let other = make_top_window();
            let q = current_queue();
            tx_setup.send((root, q.clone())).unwrap();
            let mid = rx_mid.recv().unwrap();
            let leaf = make_child_window(mid);

            // Excluded expired timer on `other` must neither spin GetMessageW nor lose QS_TIMER.
            assert_eq!(SetTimer(other as HWND, 1, 60_000, 0), 1);
            expire_timer(&q, other, 1, wm::TIMER);

            // Phase 1: `leaf` has a queued message, but `mid` is not yet under `root`.
            assert_eq!(PostMessageW(leaf as HWND, wm::USER + 31, 31, 0), TRUE);
            let mut msg = MSG::default();
            assert_eq!(PeekMessageW(&mut msg, root as HWND, 0, 0, PM_REMOVE), FALSE);
            tx_reparent_ready.send(()).unwrap();
            assert_eq!(GetMessageW(&mut msg, root as HWND, 0, 0), TRUE);
            assert_eq!(
                (msg.hwnd, msg.message, msg.wparam),
                (leaf, wm::USER + 31, 31)
            );
            // `other`'s excluded timer change bit must still be intact.
            assert_eq!(
                MsgWaitForMultipleObjectsEx(0, null(), 0, QS_TIMER, 0),
                WAIT_OBJECT_0
            );

            // Phase 2: `mid` loses WS_CHILD, `leaf` has an expired timer, GetMessageW(root)
            // blocks cleanly across unrelated window churn and wakes when WS_CHILD returns.
            assert_eq!(SetTimer(leaf as HWND, 2, 60_000, 0), 2);
            expire_timer(&q, leaf, 2, wm::TIMER);
            tx_toggle_ready.send(()).unwrap();
            let _ = rx_mid.recv().unwrap();
            assert_eq!(PeekMessageW(&mut msg, root as HWND, 0, 0, PM_REMOVE), FALSE);
            assert_eq!(GetMessageW(&mut msg, root as HWND, 0, 0), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (leaf, wm::TIMER, 2));
            // `other`'s excluded timer must still be preserved after waking and delivering `leaf`'s timer.
            assert_eq!(
                MsgWaitForMultipleObjectsEx(0, null(), 0, QS_TIMER, 0),
                WAIT_OBJECT_0
            );
            assert_eq!(PeekMessageW(&mut msg, other as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!((msg.hwnd, msg.message, msg.wparam), (other, wm::TIMER, 1));
            assert_eq!(
                MsgWaitForMultipleObjectsEx(0, null(), 0, QS_TIMER, 0),
                WAIT_TIMEOUT
            );

            // Phase 3: GWLP_HWNDPARENT change updates generation and filtered match.
            let g_before = ancestry_generation();
            let prev =
                window::SetWindowLongPtrW(leaf as HWND, window::GWLP_HWNDPARENT, other as isize);
            assert_eq!(prev as usize, mid);
            assert!(
                ancestry_generation() > g_before,
                "GWLP_HWNDPARENT must bump ancestry generation"
            );
            assert_eq!(PostMessageW(leaf as HWND, wm::USER + 32, 32, 0), TRUE);
            assert_eq!(PeekMessageW(&mut msg, root as HWND, 0, 0, PM_REMOVE), FALSE);
            assert_eq!(PeekMessageW(&mut msg, other as HWND, 0, 0, PM_REMOVE), TRUE);
            assert_eq!(
                (msg.hwnd, msg.message, msg.wparam),
                (leaf, wm::USER + 32, 32)
            );

            assert_eq!(KillTimer(leaf as HWND, 2), TRUE);
            assert_eq!(KillTimer(other as HWND, 1), TRUE);
            assert_eq!(window::DestroyWindow(leaf as HWND), TRUE);
            assert_eq!(window::DestroyWindow(other as HWND), TRUE);
            tx_finish.send(()).unwrap();
            mutator.join().unwrap();
            assert_eq!(window::DestroyWindow(root as HWND), TRUE);
            detach_current_queue();
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn unfiltered_common_path_skips_ancestry_tracking_and_waiter_registration() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let q = current_queue();
            let any = PreparedFilter::prepare(Filter {
                hwnd: 0,
                min: 0,
                max: 0,
                kinds: QS_ALLINPUT,
            });
            let thread_only = PreparedFilter::prepare(Filter {
                hwnd: usize::MAX,
                min: 0,
                max: 0,
                kinds: QS_ALLINPUT,
            });
            assert!(any.register_waiter(&q).is_none());
            assert!(thread_only.register_waiter(&q).is_none());
            assert_eq!(ACTIVE_WAITERS.load(Ordering::Acquire), 0);

            let hwnd = make_top_window();
            assert!(any.is_current());
            assert!(thread_only.is_current());
            assert!(any.hwnd_ok(hwnd));
            assert!(any.hwnd_ok(0));
            assert!(thread_only.hwnd_ok(0));
            assert!(!thread_only.hwnd_ok(hwnd));

            let filtered = PreparedFilter::prepare(Filter { hwnd, ..any.raw });
            let guard = filtered.register_waiter(&q).unwrap();
            assert_eq!(ACTIVE_WAITERS.load(Ordering::Acquire), 1);
            assert_eq!(window::DestroyWindow(hwnd as HWND), TRUE);
            detach_current_queue();
            assert_eq!(ACTIVE_WAITERS.load(Ordering::Acquire), 0);
            assert!(filtered.register_waiter(&q).is_none());
            drop(guard);
            assert_eq!(ACTIVE_WAITERS.load(Ordering::Acquire), 0);
            crate::teb::uninstall();
        })
        .join()
        .unwrap();
    }
}
