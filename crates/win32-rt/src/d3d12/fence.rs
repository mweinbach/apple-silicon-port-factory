//! ID3D12Fence1 on `MTLSharedEvent`.

use super::com::*;
use super::tr::tr;
use super::failed;
use super::vtables::*;
use crate::types::*;
use d3d12_metal::metal::fence::Fence as MtlFence;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub struct Fence {
    pub f: Arc<MtlFence>,
    pub flags: u32,
    pub id: u64,
    pub(super) health: Arc<super::device::Health>,
    last_wait: AtomicU64,
}

impl Fence {
    pub(super) fn new(f: MtlFence, flags: u32, health: Arc<super::device::Health>) -> Result<Self, HRESULT> {
        let id = crate::wait_trace::next_object_id();
        let f = Arc::new(f);
        health.register(id, f.clone())?;
        Ok(Self { f, flags, id, health, last_wait: AtomicU64::new(0) })
    }

    pub(super) fn note_wait(&self, value: u64) {
        self.last_wait.fetch_max(value, Ordering::Relaxed);
    }
}

impl Drop for Fence {
    fn drop(&mut self) {
        let target = *self.last_wait.get_mut();
        if target == 0 || self.f.completed() >= target {
            self.health.unregister(self.id);
            return;
        }
        // A queued GPU wait or armed event can outlive the last COM reference.
        // Keep it reachable for removal until its final target passes. A weak
        // backreference avoids retaining an otherwise dead device forever.
        let health = Arc::downgrade(&self.health);
        let id = self.id;
        self.f.on_completion(target, Box::new(move || {
            if let Some(health) = health.upgrade() {
                health.unregister(id);
            }
        }));
    }
}

static CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for Fence {
    fn belongs_to(&self, device: &super::device::Device) -> bool {
        device.owns(&self.health)
    }

    fn class() -> &'static Class {
        class_once(&CLASS, || Class {
            name: "ID3D12Fence1",
            vtbl: build_named::<Fence>(
                "ID3D12Fence1",
                ID3D12Fence1,
                &[
                    m!("GetCompletedValue" => get_completed_value),
                    m!("SetEventOnCompletion" => set_event_on_completion),
                    m!("Signal" => signal),
                    m!("GetCreationFlags" => get_creation_flags),
                ],
            ),
            iids: &[IID_ID3D12Object, IID_ID3D12DeviceChild, IID_ID3D12Pageable, IID_ID3D12Fence, IID_ID3D12Fence1],
        })
    }
}

pub type PF = *mut Obj<Fence>;

pub unsafe fn from_ptr<'a>(p: *mut std::ffi::c_void) -> Option<&'a Fence> {
    Obj::<Fence>::from_iface(p).map(|o| &(*o).inner)
}

/// Consecutive identical `GetCompletedValue` polls allowed before backoff engages.
/// Keeps deferred-signal flushing (`d3d12-metal` flushes at poll 8) and short
/// single-shot queries completely unthrottled.
const POLL_FAST_STREAK: u32 = 8;
/// Upper streak bound for CPU-only `spin_loop` hints before yielding the core.
const POLL_SPIN_STREAK: u32 = 64;
/// Streak threshold before transitioning from `sched_yield` to bounded micro-pauses.
const POLL_PAUSE_STREAK: u32 = 128;
/// Yield cadence (power of two minus one) during the `POLL_SPIN_STREAK..POLL_PAUSE_STREAK` band.
const POLL_YIELD_MASK: u32 = 15;
/// Bounded pause duration (25 us) once a tight spin-poll exceeds `POLL_PAUSE_STREAK`.
/// Short enough to keep sub-frame GPU/CPU fence handoffs crisp while taking the spinning
/// thread off-CPU so sibling critical threads can use the core without contention.
#[cfg(target_vendor = "apple")]
const POLL_PAUSE_NS: u64 = 25_000;
/// Maximum gap between consecutive polls (500 us) still considered a tight spin loop.
/// Periodic (e.g. once-per-frame) queries of an unchanged fence exceed this gap and reset
/// without ever sleeping.
#[cfg(target_vendor = "apple")]
const POLL_TIGHT_GAP_NS: u64 = 500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollBackoffAction {
    None,
    Spin,
    Yield,
    YieldAndStamp,
    Pause,
}

#[derive(Clone, Copy, Default)]
struct PollBackoffState {
    fence_ptr: usize,
    last_val: u64,
    streak: u32,
    last_abs: u64,
    poll_begin_ns: u64,
    poll_fence_id: u64,
}

struct PendingFencePoll {
    begin_ns: u64,
    fence_id: u64,
    completed_val: u64,
}

impl PollBackoffState {
    #[inline(always)]
    fn take_pending_poll_trace(&mut self, observed: Option<(u64, u64)>) -> Option<PendingFencePoll> {
        if self.poll_begin_ns != 0 {
            let fence_id = self.poll_fence_id;
            let completed_val = match observed {
                Some((id, val)) if id == fence_id => val,
                _ => self.last_val,
            };
            let poll = PendingFencePoll { begin_ns: self.poll_begin_ns, fence_id, completed_val };
            self.poll_begin_ns = 0;
            self.poll_fence_id = 0;
            Some(poll)
        } else {
            None
        }
    }

    #[inline(always)]
    fn observe(&mut self, fence_ptr: usize, val: u64) -> PollBackoffAction {
        if self.fence_ptr == fence_ptr && self.last_val == val {
            let streak = self.streak.saturating_add(1);
            self.streak = streak;
            if streak <= POLL_FAST_STREAK {
                PollBackoffAction::None
            } else if streak <= POLL_SPIN_STREAK {
                PollBackoffAction::Spin
            } else if streak < POLL_PAUSE_STREAK {
                if (streak & POLL_YIELD_MASK) == 0 {
                    PollBackoffAction::Yield
                } else {
                    PollBackoffAction::Spin
                }
            } else if streak == POLL_PAUSE_STREAK {
                PollBackoffAction::YieldAndStamp
            } else {
                PollBackoffAction::Pause
            }
        } else {
            self.fence_ptr = fence_ptr;
            self.last_val = val;
            self.streak = 0;
            self.last_abs = 0;
            PollBackoffAction::None
        }
    }

    #[inline(always)]
    fn reset(&mut self) {
        self.streak = 0;
        self.last_abs = 0;
    }
}

#[cold]
#[inline(never)]
fn flush_poll_trace(poll: PendingFencePoll) {
    if !crate::wait_trace::enabled() {
        return;
    }
    let t_end = crate::hitch::now_ns();
    let mut wake = crate::wait_trace::WakeInfo::empty();
    wake.source = crate::wait_trace::SignalSource::GpuFence as u8;
    wake.confidence = crate::wait_trace::WakeConfidence::DirectHandoff as u8;
    wake.signal_ns = t_end;
    wake.source_val = poll.completed_val;
    wake.obj_id = poll.fence_id;
    crate::wait_trace::record_wait_end(
        crate::wait_trace::WaitObjKind::Fence,
        poll.fence_id,
        0,
        poll.begin_ns,
        t_end,
        crate::wait_trace::WaitOutcome::FencePollBackoff,
        0,
        wake,
    );
}

#[inline(always)]
fn should_pause_tight_poll(last_abs: u64, now: u64, max_gap_ticks: u64) -> bool {
    last_abs != 0 && now.saturating_sub(last_abs) <= max_gap_ticks
}

thread_local! {
    static FENCE_POLL_STATE: Cell<PollBackoffState> = const {
        Cell::new(PollBackoffState {
            fence_ptr: 0,
            last_val: 0,
            streak: 0,
            last_abs: 0,
            poll_begin_ns: 0,
            poll_fence_id: 0,
        })
    };
}

#[inline(always)]
fn reset_poll_backoff() {
    let pending = FENCE_POLL_STATE.with(|c| {
        let mut st = c.get();
        let p = st.take_pending_poll_trace(None);
        st.reset();
        c.set(st);
        p
    });
    if let Some(poll) = pending {
        flush_poll_trace(poll);
    }
}

#[cfg(target_vendor = "apple")]
#[inline(always)]
fn mach_now_abs() -> u64 {
    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
    }
    unsafe { mach_absolute_time() }
}

#[cfg(target_vendor = "apple")]
#[inline(always)]
fn poll_pause_ticks() -> (u64, u64) {
    static TICKS: OnceLock<(u64, u64)> = OnceLock::new();
    *TICKS.get_or_init(|| {
        (
            crate::thread::sched::ns_to_abs(POLL_PAUSE_NS).max(1) as u64,
            crate::thread::sched::ns_to_abs(POLL_TIGHT_GAP_NS).max(1) as u64,
        )
    })
}

#[cfg(target_vendor = "apple")]
#[cold]
#[inline(never)]
fn pause_tight_poll(this: usize, fence_id: u64, f: &MtlFence, val: u64) -> u64 {
    unsafe extern "C" {
        fn mach_wait_until(deadline: u64) -> i32;
    }
    let now = mach_now_abs();
    let (pause_ticks, max_gap_ticks) = poll_pause_ticks();
    let last_abs = FENCE_POLL_STATE.with(|c| c.get().last_abs);
    if !should_pause_tight_poll(last_abs, now, max_gap_ticks) {
        // Periodic non-spinning poll of an unchanged fence: reset streak without sleeping.
        let pending = FENCE_POLL_STATE.with(|c| {
            let mut st = c.get();
            let p = st.take_pending_poll_trace(Some((fence_id, val)));
            st.fence_ptr = this;
            st.last_val = val;
            st.streak = 1;
            st.last_abs = now;
            c.set(st);
            p
        });
        if let Some(poll) = pending {
            flush_poll_trace(poll);
        }
        return val;
    }
    let t_pause0 = crate::hitch::now_ns();
    FENCE_POLL_STATE.with(|c| {
        let mut st = c.get();
        if st.poll_begin_ns == 0 {
            st.poll_begin_ns = t_pause0;
            st.poll_fence_id = fence_id;
            if crate::wait_trace::enabled() {
                crate::wait_trace::begin_active_wait(
                    crate::wait_trace::WaitObjKind::Fence,
                    fence_id,
                    0,
                    0,
                    t_pause0,
                );
            }
            c.set(st);
        }
    });
    let _ = unsafe { mach_wait_until(now.saturating_add(pause_ticks)) };
    let t_pause1 = crate::hitch::now_ns();
    crate::hitch::record_fence_poll_pause(t_pause1.saturating_sub(t_pause0));
    let val2 = f.completed();
    let after = mach_now_abs();
    let pending = FENCE_POLL_STATE.with(|c| {
        let mut st = c.get();
        let mut p = None;
        if val2 != val {
            p = st.take_pending_poll_trace(Some((fence_id, val2)));
            st.fence_ptr = this;
            st.last_val = val2;
            st.streak = 0;
            st.last_abs = 0;
        } else {
            st.last_abs = after;
        }
        c.set(st);
        p
    });
    if let Some(poll) = pending {
        flush_poll_trace(poll);
    }
    val2
}

unsafe extern "win64" fn get_completed_value(this: PF) -> u64 {
    let fence = Obj::get(this);
    if fence.health.removed() {
        return u64::MAX;
    }
    let f = &fence.f;
    let val = f.completed();
    let (action, pending) = FENCE_POLL_STATE.with(|c| {
        let mut st = c.get();
        let changed_object = st.poll_begin_ns != 0 && st.poll_fence_id != fence.id;
        let pending = if changed_object || st.fence_ptr != this as usize || st.last_val != val {
            st.take_pending_poll_trace(Some((fence.id, val)))
        } else {
            None
        };
        if changed_object {
            st.reset();
        }
        let action = st.observe(this as usize, val);
        c.set(st);
        (action, pending)
    });
    if let Some(poll) = pending {
        flush_poll_trace(poll);
    }
    let observed = match action {
        PollBackoffAction::None => val,
        PollBackoffAction::Spin => {
            std::hint::spin_loop();
            val
        }
        PollBackoffAction::Yield => {
            libc::sched_yield();
            let val2 = f.completed();
            if val2 != val {
                FENCE_POLL_STATE.with(|c| {
                    c.set(PollBackoffState {
                        fence_ptr: this as usize,
                        last_val: val2,
                        streak: 0,
                        last_abs: 0,
                        poll_begin_ns: 0,
                        poll_fence_id: 0,
                    });
                });
            }
            val2
        }
        PollBackoffAction::YieldAndStamp => {
            libc::sched_yield();
            let val2 = f.completed();
            #[cfg(target_vendor = "apple")]
            let stamped = if val2 != val { 0 } else { mach_now_abs() };
            #[cfg(not(target_vendor = "apple"))]
            let stamped = 0;
            FENCE_POLL_STATE.with(|c| {
                let mut st = c.get();
                if val2 != val {
                    st.fence_ptr = this as usize;
                    st.last_val = val2;
                    st.streak = 0;
                    st.last_abs = 0;
                } else {
                    st.last_abs = stamped;
                }
                c.set(st);
            });
            val2
        }
        PollBackoffAction::Pause => {
            #[cfg(target_vendor = "apple")]
            {
                pause_tight_poll(this as usize, fence.id, f, val)
            }
            #[cfg(not(target_vendor = "apple"))]
            {
                libc::sched_yield();
                let val2 = f.completed();
                if val2 != val {
                    FENCE_POLL_STATE.with(|c| {
                        c.set(PollBackoffState {
                            fence_ptr: this as usize,
                            last_val: val2,
                            streak: 0,
                            last_abs: 0,
                            poll_begin_ns: 0,
                            poll_fence_id: 0,
                        });
                    });
                }
                val2
            }
        }
    };
    // Polling can flush a deferred queue signal or sample the event again
    // after yielding. A guarded batch publishes removal before releasing
    // those signals. Check health *after* the final sample as well.
    if fence.health.removed() { u64::MAX } else { observed }
}

/// NULL event = block until reached (documented D3D12 behavior).
unsafe extern "win64" fn set_event_on_completion(this: PF, value: u64, event: HANDLE) -> HRESULT {
    reset_poll_backoff();
    let fence = Obj::get(this);
    let fence_id = fence.id;
    let f = &fence.f;
    if event.is_null() {
        let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::FenceWait, value);
        let tracing = crate::wait_trace::enabled();
        let t0 = if tracing {
            let t = crate::hitch::now_ns();
            crate::wait_trace::begin_active_wait(
                crate::wait_trace::WaitObjKind::Fence,
                fence_id,
                0,
                0,
                t,
            );
            t
        } else {
            0
        };
        f.wait_cpu(value, u64::MAX);
        if tracing {
            let t1 = crate::hitch::now_ns();
            let mut wake = crate::wait_trace::WakeInfo::empty();
            wake.source = crate::wait_trace::SignalSource::GpuFence as u8;
            wake.confidence = crate::wait_trace::WakeConfidence::DirectHandoff as u8;
            wake.signal_ns = t1;
            // Device removal wakes registered waits at UINT64_MAX. Success
            // here means the notification completed. Report the terminal
            // value and failure in diagnostics, just as GetCompletedValue
            // distinguishes removal from normal queue progress.
            let removed = fence.health.removed();
            wake.source_val = if removed { u64::MAX } else { value };
            wake.obj_id = fence_id;
            crate::wait_trace::record_wait_end(
                crate::wait_trace::WaitObjKind::Fence,
                fence_id,
                0,
                t0,
                t1,
                if removed { crate::wait_trace::WaitOutcome::Failed } else { crate::wait_trace::WaitOutcome::Signaled },
                0,
                wake,
            );
        }
        return S_OK;
    }
    let Some(ev) = crate::handles::get_as::<crate::handles::Event>(event) else {
        return failed!(E_INVALIDARG, "ID3D12Fence::SetEventOnCompletion({value}, {event:?}): not an event handle");
    };
    if crate::wait_trace::enabled() {
        crate::wait_trace::record_fence_event(
            crate::wait_trace::FenceSubKind::ArmEvent,
            fence_id,
            value,
            ev.obj_id(),
        );
    }
    // Event::set_with_context touches no TEB state, so it may run on the
    // listener's dispatch thread.
    fence.note_wait(value);
    f.on_completion(
        value,
        Box::new(move || {
            ev.set_with_context(crate::wait_trace::SignalContext::gpu_fence(fence_id, value));
        }),
    );
    S_OK
}

unsafe extern "win64" fn signal(this: PF, value: u64) -> HRESULT {
    reset_poll_backoff();
    tr!(Call::FenceSignal { fence: this as u64, value });
    let fence = Obj::get(this);
    if fence.health.removed() {
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    if crate::wait_trace::enabled() {
        crate::wait_trace::record_fence_event(
            crate::wait_trace::FenceSubKind::CpuSignal,
            fence.id,
            value,
            0,
        );
    }
    fence.f.signal_cpu(value);
    S_OK
}

unsafe extern "win64" fn get_creation_flags(this: PF) -> u32 {
    Obj::get(this).flags
}

pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            get_completed_value as *const () as usize,
            set_event_on_completion as *const () as usize,
            signal as *const () as usize,
            get_creation_flags as *const () as usize,
        ]
        .into_boxed_slice()
    })
}

#[cfg(test)]
impl Fence {
    pub(crate) fn standalone(f: MtlFence, flags: u32) -> Self {
        Self::new(f, flags, Arc::default()).expect("fresh fence device")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_wakes_the_wait_without_reporting_ordinary_fence_progress() {
        use crate::wait_trace::{self, WaitOutcome};
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let fence = Fence::standalone(MtlFence::new(0).unwrap(), 0);
        let health = fence.health.clone();
        let id = fence.id;
        let obj = Obj::new(fence);
        let was_enabled = wait_trace::set_enabled(true);
        let _ = crate::teb::thread_id();
        let begin = crate::hitch::now_ns();
        let remover = std::thread::spawn(move || {
            health.remove(DXGI_ERROR_DRIVER_INTERNAL_ERROR, "guarded dispatch failed".into());
        });
        unsafe {
            // Removal completes notifications, including the blocking form.
            assert_eq!(set_event_on_completion(obj, 42, std::ptr::null_mut()), S_OK);
            assert_eq!(get_completed_value(obj), u64::MAX);
            assert_eq!(signal(obj, 42), DXGI_ERROR_DEVICE_REMOVED);
            Obj::release(obj);
        }
        remover.join().unwrap();
        let tid = wait_trace::current_tid_and_role().0;
        let trace = wait_trace::analyze_frame_waits(1, tid, begin, crate::hitch::now_ns());
        wait_trace::set_enabled(was_enabled);
        let trace = trace.expect("removed fence wait");
        let wait = trace.chains.iter().flat_map(|c| &c.hops).find(|h| h.obj_id == id).unwrap();
        assert_eq!(wait.outcome, WaitOutcome::Failed);
        assert_eq!(wait.wake_source_id, u64::MAX);
    }

    #[test]
    fn poll_trace_reports_the_completed_value_of_its_own_fence() {
        use crate::wait_trace::{self, WaitOutcome};

        if d3d12_metal::metal::device().is_none() {
            return;
        }
        const PRIOR: u64 = 0x1_0000_0011;
        const ADVANCED: u64 = 0x2_0000_0022;
        const OTHER: u64 = 0x3_0000_0033;
        let make_fence = |val| {
            let fence = Fence::standalone(MtlFence::new(val).unwrap(), 0);
            let id = fence.id;
            (Obj::new(fence), id)
        };
        let (a, a_id) = make_fence(ADVANCED);
        let (b, _) = make_fence(OTHER);
        let was_enabled = wait_trace::set_enabled(true);
        let _ = crate::teb::thread_id();
        let mut reported = Vec::new();
        for target in [b, a] {
            // The previous poll paused on A while its last observed value was PRIOR.
            let begin = crate::hitch::now_ns();
            // A synthetic pause ending exactly at the frame's lower boundary
            // belongs to the previous frame. Wait for one clock tick.
            while crate::hitch::now_ns() == begin {
                std::hint::spin_loop();
            }
            FENCE_POLL_STATE.with(|c| {
                c.set(PollBackoffState {
                    fence_ptr: a as usize,
                    last_val: PRIOR,
                    poll_begin_ns: begin,
                    poll_fence_id: a_id,
                    ..Default::default()
                })
            });
            unsafe { get_completed_value(target) };
            let tid = wait_trace::current_tid_and_role().0;
            let analysis = wait_trace::analyze_frame_waits(1, tid, begin, crate::hitch::now_ns())
                .expect("poll wait analysis");
            reported.extend(
                analysis
                    .chains
                    .iter()
                    .flat_map(|c| &c.hops)
                    .filter(|h| h.obj_id == a_id && h.outcome == WaitOutcome::FencePollBackoff)
                    .map(|h| h.wake_source_id),
            );
        }
        FENCE_POLL_STATE.with(|c| c.set(PollBackoffState::default()));
        wait_trace::set_enabled(was_enabled);
        unsafe {
            Obj::release(a);
            Obj::release(b);
        }
        assert_eq!(reported, [PRIOR, ADVANCED]);
    }

    #[test]
    fn poll_backoff_state_progression_and_resets() {
        let mut st = PollBackoffState::default();
        let fence_a = 0x1000usize;
        let fence_b = 0x2000usize;

        // First observation + POLL_FAST_STREAK identical polls stay unthrottled so
        // deferred coalesced-signal flushes (poll 8) and single-shot queries see zero delay.
        for i in 0..=POLL_FAST_STREAK {
            assert_eq!(
                st.observe(fence_a, 42),
                PollBackoffAction::None,
                "poll {i} should stay in fast path"
            );
        }

        // Next band uses CPU-only spin_loop hints.
        for i in (POLL_FAST_STREAK + 1)..=POLL_SPIN_STREAK {
            assert_eq!(
                st.observe(fence_a, 42),
                PollBackoffAction::Spin,
                "poll {i} should emit Spin"
            );
        }

        // Yield band yields periodically on (streak & POLL_YIELD_MASK) == 0.
        for i in (POLL_SPIN_STREAK + 1)..POLL_PAUSE_STREAK {
            let expected = if (i & POLL_YIELD_MASK) == 0 {
                PollBackoffAction::Yield
            } else {
                PollBackoffAction::Spin
            };
            assert_eq!(st.observe(fence_a, 42), expected, "poll {i} mismatch");
        }

        // Boundary stamps wall-clock time before allowing micro-pauses.
        assert_eq!(st.observe(fence_a, 42), PollBackoffAction::YieldAndStamp);
        assert_eq!(st.observe(fence_a, 42), PollBackoffAction::Pause);
        assert_eq!(st.observe(fence_a, 42), PollBackoffAction::Pause);

        // Completion value advancing resets immediately to fast path.
        assert_eq!(st.observe(fence_a, 43), PollBackoffAction::None);
        assert_eq!(st.streak, 0);
        assert_eq!(st.last_abs, 0);

        // Switching to a different fence resets immediately to fast path.
        for _ in 0..POLL_PAUSE_STREAK {
            let _ = st.observe(fence_a, 43);
        }
        assert_eq!(st.observe(fence_b, 43), PollBackoffAction::None);
        assert_eq!(st.streak, 0);
        assert_eq!(st.last_abs, 0);

        // Explicit reset (Signal / SetEventOnCompletion) clears streak cleanly.
        for _ in 0..POLL_PAUSE_STREAK {
            let _ = st.observe(fence_b, 43);
        }
        st.reset();
        assert_eq!(st.streak, 0);
        assert_eq!(st.last_abs, 0);
        for _ in 0..POLL_FAST_STREAK {
            assert_eq!(st.observe(fence_b, 43), PollBackoffAction::None);
        }
    }

    #[test]
    fn tight_poll_gap_guard_skips_pause_for_periodic_queries() {
        assert!(!should_pause_tight_poll(0, 10_000, 1_000));
        assert!(should_pause_tight_poll(10_000, 10_500, 1_000));
        assert!(should_pause_tight_poll(10_000, 11_000, 1_000));
        assert!(!should_pause_tight_poll(10_000, 11_001, 1_000));
        // Non-monotonic / equal timestamps still behave safely without underflow.
        assert!(should_pause_tight_poll(10_000, 10_000, 1_000));
    }

    #[test]
    fn get_completed_value_backoff_observes_completion_and_preserves_wait_semantics() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};

        let f = MtlFence::new(0).expect("create metal fence");
        let obj = Obj::new(Fence::standalone(f, 0));
        let ptr_usize = obj as usize;

        // Spin in tight GetCompletedValue loop on a worker thread well past POLL_PAUSE_STREAK,
        // then signal from this thread and verify prompt visibility and backoff reset.
        let (tx, rx) = std::sync::mpsc::channel();
        let poller = std::thread::spawn(move || unsafe {
            let p = ptr_usize as PF;
            let mut polls = 0u32;
            while get_completed_value(p) < 1 {
                polls += 1;
                if polls == POLL_PAUSE_STREAK + 8 {
                    let _ = tx.send(());
                }
            }
            let st = FENCE_POLL_STATE.with(|c| c.get());
            (polls, st.last_val, st.streak)
        });

        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("poller should reach pause backoff band");
        let t0 = std::time::Instant::now();
        assert_eq!(unsafe { signal(obj, 1) }, S_OK);
        let (polls, last_val, streak) = poller.join().expect("poller thread joined");
        assert!(polls >= POLL_PAUSE_STREAK + 8);
        assert_eq!(last_val, 1);
        assert_eq!(streak, 0, "advancing fence value must reset backoff streak");
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(200),
            "fence completion visibility delayed: {:?}",
            t0.elapsed()
        );

        // Verify SetEventOnCompletion with both an event handle and NULL blocking wait.
        unsafe {
            let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            assert_eq!(set_event_on_completion(obj, 2, ev), S_OK);
            assert_eq!(signal(obj, 2), S_OK);
            assert_eq!(WaitForSingleObject(ev, 2_000), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(ev), TRUE);

            // Already-reached value with NULL event returns immediately without blocking.
            assert_eq!(set_event_on_completion(obj, 2, std::ptr::null_mut()), S_OK);
            assert_eq!(get_completed_value(obj), 2);
            Obj::release(obj);
        }
    }
}
