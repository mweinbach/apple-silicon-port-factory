//! Per-thread parking word, adaptive bounded spinning, and `WordLock` for
//! kernel-object waits (`handles`) and user-mode sync (`sync`).
//!
//! Each OS thread owns a 128-byte cache-line-aligned [`Parker`] word so
//! `__ulock_wait` / `__ulock_wake` operate on distinct per-thread addresses with
//! zero XNU kernel ulock-bucket contention. Before entering `__ulock_wait`,
//! callers run a short, per-thread adaptive bounded spin (bounded by both
//! iteration count and monotonic cycle time via `CNTVCT_EL0` on ARM64, and
//! capped per wait object to at most 2 concurrent spinners to keep idle and
//! burst-tail CPU minimal). Threads that repeatedly enter long sleeps rapidly
//! decay their spin budget to `0` so idle CPU never regresses.
//!
//! `PORT_WAIT_SPIN_US` (alias `AW2_WAIT_SPIN_US`, default `12`, `0` = off):
//! maximum adaptive spin budget in microseconds before parking.
//! `PORT_WAKE_STATS=1` (alias `AW2_WAKE_STATS=1`): log wake/sleep/spin stats
//! every ~2 s.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

extern "C" {
    fn __ulock_wait(op: u32, addr: *mut c_void, value: u64, timeout_us: u32) -> i32;
    fn __ulock_wake(op: u32, addr: *mut c_void, wake_value: u64) -> i32;
}

const UL_COMPARE_AND_WAIT: u32 = 1;
const ULF_NO_ERRNO: u32 = 0x0100_0000;

/// Default maximum adaptive spin budget (µs) before parking in `__ulock_wait`.
pub(crate) const DEFAULT_WAIT_SPIN_US: u64 = 12;
/// Default maximum adaptive spin budget (µs) for short-lived lock waits
/// (`SRWLOCK`, `CRITICAL_SECTION`), tracked independently of CV/Event sleeps.
pub(crate) const DEFAULT_LOCK_SPIN_US: u64 = 2;
/// Hard upper bound on spin loop iterations regardless of clock speed.
const MAX_SPIN_ITERS: u32 = 512;
/// Sleep duration (µs) above which a wait is considered an idle/long sleep for
/// adaptive decay.
const LONG_SLEEP_US: u64 = 150;
/// Number of long sleeps between brief 2 µs probes once an idle thread has
/// decayed to 0 spin budget.
const IDLE_PROBE_INTERVAL: u16 = 32;
/// Shorter probe interval for lock waits so locks transitioning from long to
/// short critical sections recover quickly.
const LOCK_IDLE_PROBE_INTERVAL: u16 = 16;

const IDLE: u32 = 0;
const NOTIFIED: u32 = 1;
const SLEEPING: u32 = 2;

/// Cache-line aligned (128 B on Apple Silicon) per-thread parking word.
#[repr(align(128))]
pub struct Parker {
    word: AtomicU32,
}

struct Config {
    spin_max_us: u64,
    lock_spin_max_us: u64,
    stats: bool,
}

fn env_u64_pair(primary: &str, alias: &str, default: u64) -> u64 {
    std::env::var(primary)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .or_else(|| std::env::var(alias).ok().and_then(|v| v.trim().parse().ok()))
        .unwrap_or(default)
}

fn env_flag_pair(primary: &str, alias: &str) -> bool {
    std::env::var(primary)
        .ok()
        .or_else(|| std::env::var(alias).ok())
        .is_some_and(|v| v.trim() == "1")
}

#[inline(always)]
fn config() -> &'static Config {
    static C: OnceLock<Config> = OnceLock::new();
    C.get_or_init(|| {
        let spin_max_us = env_u64_pair("PORT_WAIT_SPIN_US", "AW2_WAIT_SPIN_US", DEFAULT_WAIT_SPIN_US);
        let default_lock = if spin_max_us == 0 { 0 } else { DEFAULT_LOCK_SPIN_US };
        let lock_spin_max_us = env_u64_pair("PORT_LOCK_SPIN_US", "AW2_LOCK_SPIN_US", default_lock);
        Config {
            spin_max_us,
            lock_spin_max_us,
            stats: env_flag_pair("PORT_WAKE_STATS", "AW2_WAKE_STATS"),
        }
    })
}

static KERNEL_WAKES: AtomicU64 = AtomicU64::new(0);
static KERNEL_WAKE_TICKS: AtomicU64 = AtomicU64::new(0);
static CHEAP_WAKES: AtomicU64 = AtomicU64::new(0);
static COALESCED_WAKES: AtomicU64 = AtomicU64::new(0);
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static SPIN_HITS: AtomicU64 = AtomicU64::new(0);
static NEXT_REPORT_TICKS: AtomicU64 = AtomicU64::new(0);

#[cold]
fn maybe_report(now_ticks: u64) {
    let next = NEXT_REPORT_TICKS.load(Ordering::Relaxed);
    let interval = us_to_ticks(2_000_000);
    if now_ticks < next
        || NEXT_REPORT_TICKS
            .compare_exchange(
                next,
                now_ticks.saturating_add(interval),
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_err()
    {
        return;
    }
    let kw = KERNEL_WAKES.swap(0, Ordering::Relaxed);
    let ticks = KERNEL_WAKE_TICKS.swap(0, Ordering::Relaxed);
    let ns = ticks_to_ns(ticks);
    log::info!(
        "wake-stats: kernel_wakes={} ({:.2} us avg) cheap_wakes={} sleeps={} spin_hits={} coalesced={}",
        kw,
        if kw > 0 { ns as f64 / kw as f64 / 1000.0 } else { 0.0 },
        CHEAP_WAKES.swap(0, Ordering::Relaxed),
        SLEEPS.swap(0, Ordering::Relaxed),
        SPIN_HITS.swap(0, Ordering::Relaxed),
        COALESCED_WAKES.swap(0, Ordering::Relaxed),
    );
}

#[inline(always)]
pub(crate) fn record_spin_hit_stat() {
    if config().stats {
        SPIN_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

#[inline(always)]
pub(crate) fn record_cheap_wake_stat() {
    if config().stats {
        let prev = CHEAP_WAKES.fetch_add(1, Ordering::Relaxed);
        if (prev & 1023) == 0 {
            maybe_report(ticks_now());
        }
    }
}

#[inline(always)]
pub(crate) fn record_coalesced_wake_stat() {
    if config().stats {
        let prev = COALESCED_WAKES.fetch_add(1, Ordering::Relaxed);
        if (prev & 1023) == 0 {
            maybe_report(ticks_now());
        }
    }
}

// ---------------------------------------------------------------------------
// Fast monotonic tick clock (zero-syscall CNTVCT_EL0 on ARM64)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) fn ticks_now() -> u64 {
    let v: u64;
    unsafe {
        std::arch::asm!("mrs {}, cntvct_el0", out(reg) v, options(nomem, nostack, preserves_flags));
    }
    v
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub(crate) fn ticks_now() -> u64 {
    crate::hitch::now_ns()
}

#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy)]
struct FastDiv64 {
    mult: u64,
    sh1: u8,
    sh2: u8,
}

#[cfg(target_arch = "aarch64")]
impl FastDiv64 {
    const fn new(d: u64) -> Self {
        if d <= 1 {
            return Self { mult: 0, sh1: 0, sh2: 0 };
        }
        let l = (d - 1).ilog2() + 1;
        if d.is_power_of_two() {
            Self { mult: 0, sh1: 1, sh2: (l - 1) as u8 }
        } else {
            let mult = ((((1u128 << l) - d as u128) << 64) / d as u128) as u64 + 1;
            Self { mult, sh1: 1, sh2: (l - 1) as u8 }
        }
    }

    #[inline(always)]
    const fn div(self, n: u64) -> u64 {
        let t = ((n as u128 * self.mult as u128) >> 64) as u64;
        (t.wrapping_add((n.wrapping_sub(t)) >> self.sh1)) >> self.sh2
    }
}

#[cfg(target_arch = "aarch64")]
const fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy)]
struct RatioScale {
    num: u64,
    den: u64,
    div: FastDiv64,
    fits_u64: bool,
}

#[cfg(target_arch = "aarch64")]
impl RatioScale {
    const fn new(num: u64, den: u64) -> Self {
        let den = if den == 0 { 1 } else { den };
        if num == 0 {
            return Self { num: 0, den: 1, div: FastDiv64::new(1), fits_u64: true };
        }
        let g = gcd_u64(num, den);
        let num = num / g;
        let den = den / g;
        let fits_u64 = (den - 1) <= u64::MAX / num;
        Self { num, den, div: FastDiv64::new(den), fits_u64 }
    }

    #[inline(always)]
    const fn scale(self, x: u64) -> u64 {
        if self.num == 0 || x == 0 {
            return 0;
        }
        if self.den == 1 {
            return x.wrapping_mul(self.num);
        }
        if self.fits_u64 {
            let q = self.div.div(x);
            let r = x - q * self.den;
            let rem_q = if self.num == 1 { 0 } else { self.div.div(r * self.num) };
            q.wrapping_mul(self.num).wrapping_add(rem_q)
        } else {
            ((x as u128 * self.num as u128) / self.den as u128) as u64
        }
    }
}

#[cfg(target_arch = "aarch64")]
struct TickScale {
    freq: u64,
    to_us: RatioScale,
    to_ns: RatioScale,
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn tick_scale() -> &'static TickScale {
    static SCALE: OnceLock<TickScale> = OnceLock::new();
    SCALE.get_or_init(|| {
        let f: u64;
        unsafe {
            std::arch::asm!("mrs {}, cntfrq_el0", out(reg) f, options(nomem, nostack, preserves_flags));
        }
        let freq = f.max(1);
        TickScale {
            freq,
            to_us: RatioScale::new(1_000_000, freq),
            to_ns: RatioScale::new(1_000_000_000, freq),
        }
    })
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn ticks_freq() -> u64 {
    tick_scale().freq
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) fn us_to_ticks(us: u64) -> u64 {
    (us.saturating_mul(ticks_freq()) / 1_000_000).max(1)
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub(crate) fn us_to_ticks(us: u64) -> u64 {
    us.saturating_mul(1_000).max(1)
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) fn ticks_to_us(ticks: u64) -> u64 {
    tick_scale().to_us.scale(ticks)
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub(crate) fn ticks_to_us(ticks: u64) -> u64 {
    ticks / 1_000
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) fn ticks_to_ns(ticks: u64) -> u64 {
    tick_scale().to_ns.scale(ticks)
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub(crate) fn ticks_to_ns(ticks: u64) -> u64 {
    ticks
}

#[inline(always)]
pub(crate) fn duration_to_ticks(d: Duration) -> u64 {
    if d.is_zero() {
        return 0;
    }
    #[cfg(target_arch = "aarch64")]
    {
        let freq = ticks_freq();
        let sec_ticks = d.as_secs().saturating_mul(freq);
        let sub_ticks = if freq <= u64::MAX / 1_000_000_000 {
            (d.subsec_nanos() as u64 * freq) / 1_000_000_000
        } else {
            ((d.subsec_nanos() as u128 * freq as u128) / 1_000_000_000) as u64
        };
        sec_ticks.saturating_add(sub_ticks).max(1)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        (d.as_nanos().min(u64::MAX as u128) as u64).max(1)
    }
}

/// Convert an optional relative timeout into an absolute zero-syscall tick deadline.
#[inline(always)]
pub(crate) fn deadline_from_duration(timeout: Option<Duration>) -> Option<u64> {
    timeout.map(|d| ticks_now().saturating_add(duration_to_ticks(d)))
}

/// Convert a Win32 millisecond timeout (`INFINITE` = `None`) into a zero-syscall tick deadline.
#[inline(always)]
pub(crate) fn deadline_from_ms(ms: u32) -> Option<u64> {
    if ms == crate::types::INFINITE {
        None
    } else if ms == 0 {
        Some(ticks_now())
    } else {
        Some(ticks_now().saturating_add(us_to_ticks((ms as u64).saturating_mul(1_000))))
    }
}

/// True if an optional absolute tick deadline has already elapsed.
#[inline(always)]
pub(crate) fn deadline_expired(deadline_ticks: Option<u64>) -> bool {
    deadline_ticks.is_some_and(|d| ticks_now() >= d)
}

// ---------------------------------------------------------------------------
// Per-thread adaptive bounded spin controllers (wait waits vs short lock waits)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ThreadSpinState {
    /// Current spin budget in microseconds (`0..=max_spin_us`).
    budget_us: u32,
    /// Consecutive spin misses followed by long sleeps.
    miss_streak: u16,
    /// Countdown between brief 2 µs probes while decayed to 0.
    probe_countdown: u16,
}

impl ThreadSpinState {
    const fn new() -> Self {
        Self::with_initial(2)
    }

    const fn with_initial(initial_us: u32) -> Self {
        Self {
            budget_us: initial_us,
            miss_streak: 0,
            probe_countdown: 0,
        }
    }

    #[inline]
    fn next_budget_us(&mut self, cap_us: u64, probe_interval: u16) -> u64 {
        if cap_us == 0 {
            return 0;
        }
        let cap32 = cap_us.min(u32::MAX as u64) as u32;
        if self.budget_us > 0 {
            return self.budget_us.min(cap32) as u64;
        }
        if self.probe_countdown == 0 {
            self.probe_countdown = probe_interval;
            return 2u64.min(cap_us);
        }
        self.probe_countdown -= 1;
        0
    }

    #[inline]
    fn on_spin_hit(&mut self, cap_us: u64) {
        if cap_us == 0 {
            return;
        }
        let cap32 = cap_us.min(u32::MAX as u64) as u32;
        self.miss_streak = 0;
        self.probe_countdown = 0;
        self.budget_us = self.budget_us.saturating_add(2).min(cap32);
    }

    #[inline]
    fn on_sleep_done(&mut self, sleep_us: u64, timed_out: bool, cap_us: u64, probe_interval: u16) {
        if cap_us == 0 {
            return;
        }
        let cap32 = cap_us.min(u32::MAX as u64) as u32;
        if timed_out || sleep_us >= LONG_SLEEP_US {
            self.miss_streak = self.miss_streak.saturating_add(1);
            if self.miss_streak >= 2 {
                self.budget_us = 0;
                self.probe_countdown = probe_interval;
            } else {
                self.budget_us /= 2;
            }
        } else if sleep_us <= cap_us {
            // Very short sleep that barely missed our spin window: gently nudge up by 1 µs.
            self.miss_streak = 0;
            self.budget_us = self.budget_us.saturating_add(1).min(cap32);
        } else {
            self.miss_streak = self.miss_streak.saturating_add(1);
            self.budget_us /= 2;
        }
    }
}

thread_local! {
    /// Adaptive spin budget for wait primitives (`Event`, `Semaphore`, `CONDITION_VARIABLE`, `WaitOnAddress`).
    static SPIN_STATE: Cell<ThreadSpinState> = const { Cell::new(ThreadSpinState::new()) };
    /// Separate adaptive spin budget for short-lived lock primitives (`SRWLOCK`, `CRITICAL_SECTION`)
    /// so long CV/Event sleeps between frames do not zero out lock spin budgets.
    static LOCK_SPIN_STATE: Cell<ThreadSpinState> = const { Cell::new(ThreadSpinState::new()) };
}

#[inline(always)]
pub(crate) fn spin_enabled() -> bool {
    config().spin_max_us > 0
}

#[inline]
fn next_thread_spin_budget_us(cap_us: u64) -> u64 {
    let eff_cap = config().spin_max_us.min(cap_us);
    if eff_cap == 0 {
        return 0;
    }
    SPIN_STATE
        .try_with(|c| {
            let mut st = c.get();
            let b = st.next_budget_us(eff_cap, IDLE_PROBE_INTERVAL);
            c.set(st);
            b
        })
        .unwrap_or(0)
}

#[inline]
fn next_lock_spin_budget_us(cap_us: u64) -> u64 {
    let eff_cap = config().lock_spin_max_us.min(cap_us);
    if eff_cap == 0 {
        return 0;
    }
    LOCK_SPIN_STATE
        .try_with(|c| {
            let mut st = c.get();
            let b = st.next_budget_us(eff_cap, LOCK_IDLE_PROBE_INTERVAL);
            c.set(st);
            b
        })
        .unwrap_or(0)
}

/// Compute the current thread's adaptive spin budget (µs), capped by `cap_us`
/// and by any remaining time before `deadline`.
#[inline]
pub(crate) fn adaptive_spin_budget_us(deadline: Option<Instant>, cap_us: u64) -> u64 {
    let mut budget = next_thread_spin_budget_us(cap_us);
    if budget == 0 {
        return 0;
    }
    if let Some(d) = deadline {
        let now = Instant::now();
        if now >= d {
            return 0;
        }
        let rem_us = (d - now).as_micros().min(u64::MAX as u128) as u64;
        if rem_us == 0 {
            return 0;
        }
        budget = budget.min(rem_us);
    }
    budget
}

#[inline]
fn adaptive_spin_budget_ticks(deadline_ticks: Option<u64>, cap_us: u64) -> u64 {
    let budget = next_thread_spin_budget_us(cap_us);
    if budget == 0 {
        return 0;
    }
    let mut max_ticks = us_to_ticks(budget);
    if let Some(dt) = deadline_ticks {
        let now = ticks_now();
        if now >= dt {
            return 0;
        }
        let rem = dt - now;
        max_ticks = max_ticks.min(rem);
    }
    max_ticks
}

#[inline]
pub(crate) fn record_spin_hit() {
    let cap = config().spin_max_us;
    let _ = SPIN_STATE.try_with(|c| {
        let mut st = c.get();
        st.on_spin_hit(cap);
        c.set(st);
    });
    record_spin_hit_stat();
}

#[inline]
pub(crate) fn record_sleep_outcome(sleep_us: u64, timed_out: bool) {
    let cap = config().spin_max_us;
    let _ = SPIN_STATE.try_with(|c| {
        let mut st = c.get();
        st.on_sleep_done(sleep_us, timed_out, cap, IDLE_PROBE_INTERVAL);
        c.set(st);
    });
}

#[inline]
pub(crate) fn record_lock_spin_hit() {
    let cap = config().lock_spin_max_us;
    let _ = LOCK_SPIN_STATE.try_with(|c| {
        let mut st = c.get();
        st.on_spin_hit(cap);
        c.set(st);
    });
    record_spin_hit_stat();
}

#[inline]
pub(crate) fn record_lock_sleep_outcome(sleep_us: u64) {
    let cap = config().lock_spin_max_us;
    let _ = LOCK_SPIN_STATE.try_with(|c| {
        let mut st = c.get();
        st.on_sleep_done(sleep_us, false, cap, LOCK_IDLE_PROBE_INTERVAL);
        c.set(st);
    });
}

#[inline(always)]
fn run_bounded_spin_ticks(max_ticks: u64, mut check: impl FnMut() -> bool) -> bool {
    if max_ticks == 0 {
        return false;
    }
    let start = ticks_now();
    for i in 0..MAX_SPIN_ITERS {
        if check() {
            record_spin_hit();
            return true;
        }
        std::hint::spin_loop();
        if (i & 7) == 7 && ticks_now().wrapping_sub(start) >= max_ticks {
            return false;
        }
    }
    false
}

/// Bounded adaptive spin for short-lived lock primitives (`SRWLOCK`, `CRITICAL_SECTION`)
/// using exponential backoff and the dedicated per-thread `LOCK_SPIN_STATE`.
#[inline]
pub(crate) fn spin_lock_until(cap_us: u64, mut check: impl FnMut() -> bool) -> bool {
    let budget_us = next_lock_spin_budget_us(cap_us);
    if budget_us == 0 {
        return false;
    }
    let max_ticks = us_to_ticks(budget_us);
    let start = ticks_now();
    let mut backoff = 1u32;
    let mut total = 0u32;
    while total < MAX_SPIN_ITERS {
        if check() {
            record_lock_spin_hit();
            return true;
        }
        let n = backoff.min(8);
        for _ in 0..n {
            std::hint::spin_loop();
        }
        total += n;
        backoff = (backoff << 1).min(8);
        if ticks_now().wrapping_sub(start) >= max_ticks {
            return false;
        }
    }
    false
}

/// Bounded adaptive spin for wait predicates (events, semaphores, condvars,
/// `WaitOnAddress`, SRW locks). Strictly bounded by both `MAX_SPIN_ITERS` and
/// `budget_us` using zero-syscall `CNTVCT_EL0` ticks on ARM64.
#[inline]
pub(crate) fn spin_until(
    deadline: Option<Instant>,
    cap_us: u64,
    check: impl FnMut() -> bool,
) -> bool {
    let budget_us = adaptive_spin_budget_us(deadline, cap_us);
    if budget_us == 0 {
        return false;
    }
    run_bounded_spin_ticks(us_to_ticks(budget_us), check)
}

/// Zero-syscall tick-deadline variant of [`spin_until`].
#[inline]
pub(crate) fn spin_until_ticks(
    deadline_ticks: Option<u64>,
    cap_us: u64,
    check: impl FnMut() -> bool,
) -> bool {
    let max_ticks = adaptive_spin_budget_ticks(deadline_ticks, cap_us);
    run_bounded_spin_ticks(max_ticks, check)
}

#[inline]
fn deadline_timeout_us(deadline: Option<Instant>) -> Option<u32> {
    match deadline {
        None => Some(0), // infinite
        Some(d) => {
            let now = Instant::now();
            if now >= d {
                None
            } else {
                Some(((d - now).as_micros().min(u32::MAX as u128) as u32).max(1))
            }
        }
    }
}

#[inline]
fn deadline_ticks_timeout_us(deadline_ticks: Option<u64>) -> Option<u32> {
    match deadline_ticks {
        None => Some(0), // infinite
        Some(dt) => {
            let now = ticks_now();
            if now >= dt {
                None
            } else {
                Some((ticks_to_us(dt - now).min(u32::MAX as u64) as u32).max(1))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Per-thread Parker
// ---------------------------------------------------------------------------

impl Default for Parker {
    fn default() -> Self {
        Self::new()
    }
}

impl Parker {
    pub const fn new() -> Self {
        Parker { word: AtomicU32::new(IDLE) }
    }

    fn addr(&self) -> *mut c_void {
        self.word.as_ptr() as *mut c_void
    }

    /// True if the owning thread is currently advertised as `SLEEPING` in `__ulock_wait`.
    #[inline]
    pub fn is_sleeping(&self) -> bool {
        self.word.load(Ordering::Relaxed) == SLEEPING
    }

    /// Reset before re-checking/sleeping.
    #[inline]
    pub fn arm(&self) {
        self.word.store(IDLE, Ordering::Release);
    }

    /// Block with adaptive bounded spin before sleeping in `__ulock_wait`.
    /// Returns `true` if `__ulock_wait` was interrupted by `EINTR` for a pending
    /// `TerminateThread` request.
    pub fn park(&self, deadline: Option<Instant>) -> bool {
        if self.word.load(Ordering::Acquire) == NOTIFIED {
            return false;
        }
        if spin_until(deadline, u64::MAX, || self.word.load(Ordering::Acquire) == NOTIFIED) {
            return false;
        }
        self.park_sleep_only(deadline)
    }

    /// Bounded tick-deadline spin waiting for [`Self::unpark`] (`NOTIFIED`) without
    /// entering `__ulock_wait`. Returns `true` if notified before budget/deadline elapsed.
    #[inline]
    pub(crate) fn spin_wait_ticks(&self, deadline_ticks: Option<u64>, cap_us: u64) -> bool {
        if self.word.load(Ordering::Acquire) == NOTIFIED {
            return true;
        }
        cap_us > 0
            && spin_until_ticks(deadline_ticks, cap_us, || {
                self.word.load(Ordering::Acquire) == NOTIFIED
            })
    }

    /// Block directly in `__ulock_wait` without an additional spin phase,
    /// recording the sleep outcome in the lock spin controller rather than the
    /// general wait spin controller (used by `SRWLOCK` and `CRITICAL_SECTION`).
    pub(crate) fn park_lock_sleep_only_ticks(&self, deadline_ticks: Option<u64>) -> bool {
        self.park_sleep_loop_ex(|| deadline_ticks_timeout_us(deadline_ticks), true)
    }

    #[inline]
    fn park_sleep_loop(&self, next_timeout_us: impl FnMut() -> Option<u32>) -> bool {
        self.park_sleep_loop_ex(next_timeout_us, false)
    }

    #[inline]
    fn park_sleep_loop_ex(&self, mut next_timeout_us: impl FnMut() -> Option<u32>, is_lock: bool) -> bool {
        if self.word.load(Ordering::Acquire) == NOTIFIED {
            return false;
        }
        if self
            .word
            .compare_exchange(IDLE, SLEEPING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false; // already notified
        }
        let cfg = config();
        let sleep_start = ticks_now();
        let mut timed_out = false;
        let mut interrupted = false;
        loop {
            if crate::thread::is_current_terminate_requested() {
                interrupted = true;
                break;
            }
            let Some(timeout_us) = next_timeout_us() else {
                timed_out = true;
                break;
            };
            if cfg.stats {
                SLEEPS.fetch_add(1, Ordering::Relaxed);
            }
            let rc = unsafe {
                __ulock_wait(
                    UL_COMPARE_AND_WAIT | ULF_NO_ERRNO,
                    self.addr(),
                    SLEEPING as u64,
                    timeout_us,
                )
            };
            if self.word.load(Ordering::Acquire) != SLEEPING {
                let sleep_us = ticks_to_us(ticks_now().wrapping_sub(sleep_start));
                if is_lock {
                    record_lock_sleep_outcome(sleep_us);
                } else {
                    record_sleep_outcome(sleep_us, false);
                }
                return false;
            }
            if rc == -libc::EINTR && crate::thread::is_current_terminate_requested() {
                interrupted = true;
                break;
            }
        }
        // Timed out or interrupted for termination: stop advertising SLEEPING so later notifiers skip the syscall.
        let _ = self
            .word
            .compare_exchange(SLEEPING, IDLE, Ordering::AcqRel, Ordering::Acquire);
        let sleep_us = ticks_to_us(ticks_now().wrapping_sub(sleep_start));
        if is_lock {
            record_lock_sleep_outcome(sleep_us);
        } else {
            record_sleep_outcome(sleep_us, timed_out);
        }
        interrupted
    }

    /// Block directly in `__ulock_wait` without an additional spin phase (used
    /// when the caller already performed its object-level capped spin).
    /// Returns `true` if `__ulock_wait` was interrupted by `EINTR` for a pending
    /// `TerminateThread` request.
    pub fn park_sleep_only(&self, deadline: Option<Instant>) -> bool {
        self.park_sleep_loop(|| deadline_timeout_us(deadline))
    }

    /// Zero-syscall tick-deadline variant of [`Self::park_sleep_only`].
    pub(crate) fn park_sleep_only_ticks(&self, deadline_ticks: Option<u64>) -> bool {
        self.park_sleep_loop(|| deadline_ticks_timeout_us(deadline_ticks))
    }

    /// Wake the owner; enters the kernel only if it is actually asleep.
    #[inline]
    pub fn unpark(&self) {
        let prev = self.word.swap(NOTIFIED, Ordering::AcqRel);
        let cfg = config();
        if prev == SLEEPING {
            let t0 = cfg.stats.then(ticks_now);
            unsafe { __ulock_wake(UL_COMPARE_AND_WAIT | ULF_NO_ERRNO, self.addr(), 0) };
            if let Some(t0) = t0 {
                let t1 = ticks_now();
                let kw = KERNEL_WAKES.fetch_add(1, Ordering::Relaxed);
                KERNEL_WAKE_TICKS.fetch_add(t1.wrapping_sub(t0), Ordering::Relaxed);
                if (kw & 255) == 0 {
                    maybe_report(t1);
                }
            }
        } else if cfg.stats {
            let prev_cnt = if prev == NOTIFIED {
                COALESCED_WAKES.fetch_add(1, Ordering::Relaxed)
            } else {
                CHEAP_WAKES.fetch_add(1, Ordering::Relaxed)
            };
            if (prev_cnt & 1023) == 0 {
                maybe_report(ticks_now());
            }
        }
    }
}

/// Minimal mutex word for very short critical sections (`handles::WAIT_LOCK`, wait
/// queues): CAS fast path, bounded exponential-backoff spin while the holder is
/// running, then `__ulock_wait` (Drepper's three-state futex mutex).
pub struct WordLock {
    /// 0 unlocked, 1 locked, 2 locked with (possible) sleepers.
    word: AtomicU32,
}

impl Default for WordLock {
    fn default() -> Self {
        Self::new()
    }
}

impl WordLock {
    pub const fn new() -> Self {
        WordLock { word: AtomicU32::new(0) }
    }

    #[inline]
    pub fn lock(&self) {
        crate::thread::defer_terminate_enter();
        if self
            .word
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.lock_slow();
        }
    }

    #[inline]
    pub fn try_lock(&self) -> bool {
        crate::thread::defer_terminate_enter();
        if self
            .word
            .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            true
        } else {
            crate::thread::defer_terminate_leave();
            false
        }
    }

    #[cold]
    fn lock_slow(&self) {
        let mut backoff = 1u32;
        let mut total = 0u32;
        while total < 200 {
            let s = self.word.load(Ordering::Relaxed);
            if s == 0
                && self
                    .word
                    .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                return;
            }
            let n = backoff.min(16);
            for _ in 0..n {
                std::hint::spin_loop();
            }
            total += n;
            backoff = (backoff << 1).min(16);
        }
        // Mark contended and sleep until the word changes.
        while self.word.swap(2, Ordering::Acquire) != 0 {
            unsafe {
                __ulock_wait(
                    UL_COMPARE_AND_WAIT | ULF_NO_ERRNO,
                    self.word.as_ptr() as *mut c_void,
                    2,
                    0,
                )
            };
        }
    }

    #[inline]
    pub fn unlock(&self) {
        if self.word.swap(0, Ordering::Release) == 2 {
            unsafe {
                __ulock_wake(
                    UL_COMPARE_AND_WAIT | ULF_NO_ERRNO,
                    self.word.as_ptr() as *mut c_void,
                    0,
                )
            };
        }
        crate::thread::defer_terminate_leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn unpark_before_park_returns_immediately() {
        let p = Parker::new();
        p.arm();
        p.unpark();
        let t = Instant::now();
        p.park(None);
        assert!(t.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn park_times_out() {
        let p = Parker::new();
        p.arm();
        let t = Instant::now();
        p.park(Some(Instant::now() + Duration::from_millis(20)));
        assert!(t.elapsed() >= Duration::from_millis(19));
    }

    #[test]
    fn unpark_wakes_sleeper() {
        let p = Arc::new(Parker::new());
        p.arm();
        let p2 = p.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            p2.unpark();
        });
        let t = Instant::now();
        p.park(None);
        assert!(t.elapsed() < Duration::from_secs(5));
        h.join().unwrap();
    }

    #[test]
    fn adaptive_spin_decays_to_zero_on_long_sleeps_and_ramps_on_hits() {
        let mut st = ThreadSpinState::new();
        assert_eq!(st.next_budget_us(12, IDLE_PROBE_INTERVAL), 2);
        // Two long sleeps must decay budget to 0.
        st.on_sleep_done(500, false, 12, IDLE_PROBE_INTERVAL);
        assert_eq!(st.budget_us, 1);
        st.on_sleep_done(500, false, 12, IDLE_PROBE_INTERVAL);
        assert_eq!(st.budget_us, 0);
        // Next IDLE_PROBE_INTERVAL calls return 0 (no spinning while idle), then one 2 us probe.
        for _ in 0..IDLE_PROBE_INTERVAL {
            assert_eq!(st.next_budget_us(12, IDLE_PROBE_INTERVAL), 0);
        }
        assert_eq!(st.next_budget_us(12, IDLE_PROBE_INTERVAL), 2);
        // Spin hits ramp linearly (+2 us) up to cap.
        for _ in 0..6 {
            st.on_spin_hit(12);
        }
        assert_eq!(st.budget_us, 12);
        // Medium sleep above cap decays budget rather than expanding it.
        st.on_sleep_done(40, false, 12, IDLE_PROBE_INTERVAL);
        assert_eq!(st.budget_us, 6);
    }

    #[test]
    fn park_ticks_times_out_accurately() {
        let p = Parker::new();
        p.arm();
        let t = Instant::now();
        let dl = deadline_from_duration(Some(Duration::from_millis(15)));
        p.park_sleep_only_ticks(dl);
        assert!(t.elapsed() >= Duration::from_millis(14));
        assert!(deadline_expired(dl));
    }

    #[test]
    fn lock_spin_budget_is_independent_of_wait_sleep_decay() {
        // Long sleeps on wait primitives (CV/Event/Semaphore) decay SPIN_STATE to 0,
        // but LOCK_SPIN_STATE must retain its budget for short SRW/CS acquisitions.
        record_sleep_outcome(500, false);
        record_sleep_outcome(500, false);
        assert_eq!(next_thread_spin_budget_us(12), 0);
        assert!(
            next_lock_spin_budget_us(16) > 0,
            "long wait sleeps must not zero out SRW/CS lock spin budget"
        );
    }
}
