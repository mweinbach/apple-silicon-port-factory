//! uDWM 26100.1000 CTabSwitch: null components, no transformed bitmaps.
//! Lock order: pending -> clocks -> targets -> window data. Post only after
//! releasing the scheduler locks. A target never owns the window.
use super::*;
use crate::user32::message;

const STICKY: u32 = 0x4000_0000;
const FORCE_NOTIFY: u32 = 0x0040_0000;
const MAX_TARGETS: usize = 1024;
const TICKS_PER_MS: i64 = QPC_FREQUENCY / 1000;

#[derive(Clone)]
pub(super) struct Target {
    window: Weak<window::Window>,
    flags: u32,
}

static TARGETS: LazyLock<Mutex<HashMap<usize, Target>>> = LazyLock::new(Default::default);

// OnWindowTransitionTargetChanged (76630), RemoveTargetsForStoryboard
// (3ff4c). Support only the two related targets, explicit clearing,
// persistence and notification. Snapshot and geometry flags need other
// storyboard processors.
pub(in crate::misc) fn set_tab_target(win: &Arc<window::Window>, target: u32) -> Result<(), u32> {
    window::with_position_targets(win, None, |_| {
        // Serialize with enumeration and consume an elapsed creation
        // timeout before accepting a new tag for the next storyboard.
        let _coordinator = transition::coordinator();
        let mut targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
        if !is_top_level_window(win) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if matches!(target, 0 | 0xfff) {
            targets.remove(&win.hwnd);
            return Ok(());
        }
        if !matches!(target & 0xfff, 2 | 3) || target & !(0xfff | STICKY | FORCE_NOTIFY) != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if !targets.contains_key(&win.hwnd) && targets.len() >= MAX_TARGETS {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        targets.insert(
            win.hwnd,
            Target {
                window: Arc::downgrade(win),
                flags: target,
            },
        );
        Ok(())
    })
    .ok_or(err::ERROR_INVALID_WINDOW_HANDLE)?
}

pub(super) fn forget_window(hwnd: usize) {
    TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
}

fn clear_transient() {
    TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, target| target.flags & STICKY != 0 && target.window.strong_count() != 0);
}

pub(super) struct Schedule {
    deadline: i64,
    components: HashMap<usize, Target>,
}

pub(super) fn begin(clock: &mut AnimationClock, now: i64, duration: u32) {
    clear_transient();
    if clock.state == ClockState::Initialized {
        clock.max_commit_timeout_ms = clock.max_commit_timeout_ms.max(duration);
        clock.tab.get_or_insert_with(|| Schedule {
            deadline: now.saturating_add(i64::from(clock.create_timeout_ms) * TICKS_PER_MS),
            components: HashMap::new(),
        });
    }
}

// _EnumerateWindows(1) -> CTabSwitch::_WindowEnumCallback (cb2b0).
// Only #140 collects components. A final direct #152 can schedule those
// already collected by a previous, non-final End.
pub(super) fn collect(clock: &mut AnimationClock) {
    if clock.state != ClockState::Initialized {
        return;
    }
    let Some(tab) = &mut clock.tab else { return };
    tab.components
        .retain(|_, t| t.window.upgrade().is_some_and(|w| is_top_level_window(&w)));
    let targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    for (&hwnd, target) in targets.iter() {
        if tab.components.len() < MAX_TARGETS
            && target
                .window
                .upgrade()
                .is_some_and(|w| is_top_level_window(&w))
        {
            tab.components.insert(hwnd, target.clone());
        }
    }
}

pub(super) fn cancel(clock: &mut AnimationClock) {
    if let Some(tab) = &mut clock.tab {
        clear_transient();
        tab.components.clear();
    }
}

fn abandon(clock: &mut AnimationClock, now: i64) {
    cancel(clock);
    clock.state = ClockState::Cancelled;
    clock.cancel_time = now;
    clock.updated_qpc = now;
    if let Some(trigger) = &clock.trigger {
        trigger.set_time(Some(now));
    }
}

// ScheduleStartAnimation (41228) abandons an empty storyboard. _SetTimer
// (19f23) calls back inline for a zero duration. Other deadlines are
// evaluated against QPC at coordinator access, not by polling the UI.
pub(super) fn schedule(clock: &mut AnimationClock) -> Vec<Target> {
    // DComp observes the trigger independently of the DWM locks. Do not
    // briefly publish a start time when only cancellation should be visible.
    let publish_start = || {
        if let Some(trigger) = &clock.trigger {
            trigger.set_time(Some(clock.start_time));
        }
    };
    let Some(tab) = &mut clock.tab else {
        publish_start();
        return Vec::new();
    };
    clear_transient();
    let live: Vec<_> = tab
        .components
        .drain()
        .map(|(_, t)| t)
        .filter(|t| t.window.upgrade().is_some_and(|w| is_top_level_window(&w)))
        .collect();
    if live.is_empty() {
        abandon(clock, now_qpc());
    } else {
        publish_start();
        tab.deadline = clock
            .start_time
            .saturating_add(i64::from(clock.max_commit_timeout_ms) * TICKS_PER_MS);
        advance(clock, now_qpc());
    }
    live
}

pub(super) fn advance(clock: &mut AnimationClock, now: i64) {
    let Some(tab) = &clock.tab else { return };
    let deadline = tab.deadline;
    if now < deadline {
        return;
    }
    match clock.state {
        ClockState::Initialized => abandon(clock, deadline),
        ClockState::Started => {
            clock.state = ClockState::Finished;
            clock.updated_qpc = deadline;
        }
        _ => {}
    }
}

pub(super) fn notify(targets: Vec<Target>) {
    let saved = teb::last_error();
    for target in targets {
        let Some(win) = target.window.upgrade() else {
            continue;
        };
        if !window::get(win.hwnd).is_some_and(|w| Arc::ptr_eq(&win, &w))
            || !is_top_level_window(&win)
        {
            continue;
        }
        // CStoryboard::_NotifyStoryboardState (3eb28).
        if target.flags & FORCE_NOTIFY != 0 || !matches!(win.data().window_band, 1 | 8..=11) {
            message::post_message(win.hwnd, 0x32a, 93, 3);
        }
    }
    teb::set_last_error(saved);
}

// dwmapi 26100.863 adc0/adf0: #139 forwards to #141 with five NULLs.
pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpSetTransition(
    hwnd: HWND,
    target: u32,
) -> HRESULT {
    let p = std::ptr::null();
    DwmpSetTransitionEx(hwnd, target, p, p, p, p, p)
}

pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpSetTransitionEx(
    hwnd: HWND,
    target: u32,
    a: *const RECT,
    b: *const RECT,
    c: *const RECT,
    d: *const RECT,
    e: *const RECT,
) -> HRESULT {
    if crate::misc::win32u::NtUserSetWindowCompositionTransition(hwnd, target, a, b, c, d, e)
        != FALSE
    {
        S_OK
    } else {
        hresult_from_win32(teb::last_error())
    }
}
