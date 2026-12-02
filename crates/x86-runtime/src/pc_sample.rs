//! `PORT_PC_SAMPLE=<hz>` / `AW2_PC_SAMPLE=<hz>` (diagnostic only, default off; `AW2_JIT_STATS`
//! also turns it on at 500 Hz; `--frame-breakdown-pc-hz <hz>` enables frame-correlated window
//! sampling): statistical host-PC sampler that attributes execution weight per guest module,
//! guest block, mapped native PC -> guest instruction RVA/form (opt-in detail), and host symbol.
//!
//! A background thread periodically lists the task's threads (Mach), and for each thread
//! that is running suspends it, reads its PC (`ARM_THREAD_STATE64`) and resumes it at once
//! (nothing between suspend and resume takes a lock or allocates). Each sweep is stamped with
//! the active 1-based presentation frame sequence (`win32_rt::present::present_count() + 1`)
//! and compatible host timestamp (`win32_rt::hitch::now_ns()` = `CLOCK_UPTIME_RAW`).
//!
//! Unlike block-entry counters this needs no codegen change, so AOT caches stay valid and
//! the run is unperturbed apart from the sampling itself.

#![cfg_attr(not(target_vendor = "apple"), allow(dead_code))]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
#[cfg(target_vendor = "apple")]
use std::time::{Duration, Instant};

#[cfg(target_arch = "aarch64")]
use crate::pc_map::AotModuleIdentity;

/// Resolver for host PCs inside live AOT code: `(module, image base, guest block ip)`
/// (`ip` 0 = shared stubs / padding).
pub type Resolver = fn(usize) -> Option<(String, usize, u64)>;
/// Detailed resolver returning `(module, image base, guest block ip, sub_off)`:
/// - `ip == 0`: `sub_off < 0x1000` is byte offset in bank stubs, `0x4000_0000 | off` is far slab,
///   `0x2000_0000 | off` is LSE2/padding.
/// - `ip != 0`: `sub_off & 0x8000_0000 == 0` is hot byte offset, else cold byte offset.
pub(crate) type DetailResolver = fn(usize) -> Option<(String, usize, u64, u32)>;
/// Resolver for addresses inside mapped guest PE images: `(module, image base)`. Must not
/// block.
pub type ImageResolver = fn(usize) -> Option<(String, usize)>;

static RESOLVER: OnceLock<Resolver> = OnceLock::new();
static DETAIL_RESOLVER: OnceLock<DetailResolver> = OnceLock::new();
static IMAGE_RESOLVER: OnceLock<ImageResolver> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();
static PROGRAMMATIC_HZ: AtomicU64 = AtomicU64::new(0);
static FORCE_DETAIL: AtomicBool = AtomicBool::new(false);
static ACTIVE_HZ: AtomicU64 = AtomicU64::new(0);

/// One sampled native AOT site resolved to its exact AOT image identity and guest instruction.
#[derive(Clone, Debug, Default)]
pub struct SampledSiteSummary {
    pub module: String,
    pub aot_file: String,
    pub key_id: u64,
    pub format_version: u32,
    pub image_hash: [u64; 2],
    pub codegen_hash: u64,
    pub knobs: u64,
    pub block_rva: u64,
    pub site_tag: String,
    pub span_tag: String,
    pub span_kind: String,
    pub guest_rva: Option<u64>,
    pub guest_len: u16,
    pub op_index: Option<u16>,
    pub guest_count: u8,
    pub guest_form: String,
    pub guest_code: String,
    pub arm64_word: Option<u32>,
    pub map_source: String,
    pub samples: u64,
    pub pct: f64,
}

/// One sampled host symbol entry.
#[derive(Clone, Debug, Default)]
pub struct SampledHostSymbol {
    pub symbol: String,
    pub samples: u64,
    pub pct: f64,
}

/// Frame-correlated CPU sample summary for one 1-based presentation frame.
#[derive(Clone, Debug, Default)]
pub struct FrameCpuSampleSummary {
    pub frame: u64,
    pub sweeps: u64,
    pub total_samples: u64,
    pub aot_samples: u64,
    pub host_samples: u64,
    pub other_samples: u64,
    pub first_ts_ns: u64,
    pub last_ts_ns: u64,
    pub top_sites: Vec<SampledSiteSummary>,
    pub top_host: Vec<SampledHostSymbol>,
}

/// Window-scoped, frame-correlated CPU PC sampling snapshot exported to `--frame-breakdown`.
#[derive(Clone, Debug, Default)]
pub struct PcSampleWindowSnapshot {
    pub rate_hz: u64,
    pub sweeps: u64,
    pub total_samples: u64,
    pub aot_samples: u64,
    pub host_samples: u64,
    pub other_samples: u64,
    pub first_ts_ns: u64,
    pub last_ts_ns: u64,
    #[cfg(target_arch = "aarch64")]
    pub aot_modules: Vec<AotModuleIdentity>,
    pub by_module: Vec<(String, u64, f64)>,
    pub top_sites: Vec<SampledSiteSummary>,
    pub top_host: Vec<SampledHostSymbol>,
    pub by_frame: BTreeMap<u64, FrameCpuSampleSummary>,
}

#[derive(Default)]
struct FrameAgg {
    sweeps: u64,
    total_samples: u64,
    aot_samples: u64,
    host_samples: u64,
    other_samples: u64,
    first_ts_ns: u64,
    last_ts_ns: u64,
    by_detail: HashMap<(String, u64, u32), u64>,
    by_host: HashMap<usize, u64>,
}

struct WindowCapture {
    start_frame: u64,
    end_exclusive: Option<u64>,
    closed: bool,
    sweeps: u64,
    total_samples: u64,
    aot_samples: u64,
    host_samples: u64,
    other_samples: u64,
    first_ts_ns: u64,
    last_ts_ns: u64,
    by_module: HashMap<String, u64>,
    by_detail: HashMap<(String, u64, u32), u64>,
    by_host: HashMap<usize, u64>,
    by_frame: BTreeMap<u64, FrameAgg>,
}

impl WindowCapture {
    fn new(start_frame: u64, end_exclusive: Option<u64>) -> Self {
        Self {
            start_frame,
            end_exclusive,
            closed: false,
            sweeps: 0,
            total_samples: 0,
            aot_samples: 0,
            host_samples: 0,
            other_samples: 0,
            first_ts_ns: 0,
            last_ts_ns: 0,
            by_module: HashMap::new(),
            by_detail: HashMap::new(),
            by_host: HashMap::new(),
            by_frame: BTreeMap::new(),
        }
    }

    #[inline]
    fn accepts(&self, frame: u64) -> bool {
        !self.closed && frame >= self.start_frame && self.end_exclusive.is_none_or(|e| frame < e)
    }
}

static WINDOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static WINDOW: Mutex<Option<WindowCapture>> = Mutex::new(None);

pub(crate) fn set_detail_resolver(resolver: DetailResolver) {
    let _ = DETAIL_RESOLVER.set(resolver);
}

fn detail_enabled() -> bool {
    if FORCE_DETAIL.load(Ordering::Relaxed) || WINDOW_ACTIVE.load(Ordering::Relaxed) {
        return true;
    }
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("PORT_PC_SAMPLE_DETAIL")
            .or_else(|_| std::env::var("PORT_PC_MAP"))
            .is_ok_and(|v| v.trim() != "0" && !v.trim().is_empty())
    })
}

/// Programmatically enable detail offset + guest instruction mapping in the PC sampler.
pub fn enable_detail_programmatic() {
    FORCE_DETAIL.store(true, Ordering::Release);
}

/// Configured environment sample rate in Hz (`0` if unset/disabled).
pub fn env_rate_hz() -> u64 {
    if let Some(v) = std::env::var("PORT_PC_SAMPLE")
        .or_else(|_| std::env::var("AW2_PC_SAMPLE"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return v.min(10_000);
    }
    if std::env::var("AW2_JIT_STATS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
        != 0
    {
        return 500;
    }
    0
}

fn rate_hz() -> u64 {
    let env = env_rate_hz();
    if env > 0 {
        return env;
    }
    PROGRAMMATIC_HZ.load(Ordering::Acquire).min(10_000)
}

/// True if the PC sampler thread is currently running (via env or programmatic opt-in).
pub fn is_running() -> bool {
    ACTIVE_HZ.load(Ordering::Acquire) > 0
}

/// Programmatically request PC sampling at `hz` Hz (e.g. `--frame-breakdown-pc-hz`).
/// If the AOT resolver is already installed, spawns the sampler immediately; otherwise
/// [`start`] spawns it as soon as AOT initializes.
pub fn start_programmatic(hz: u64) {
    let hz = hz.min(10_000);
    if hz == 0 {
        return;
    }
    FORCE_DETAIL.store(true, Ordering::Release);
    PROGRAMMATIC_HZ.store(hz, Ordering::Release);
    if RESOLVER.get().is_some() {
        spawn_if_needed();
    }
}

/// Configure an isolated 1-based frame capture window `[start_frame, end_exclusive)` for
/// frame-correlated CPU PC sampling (`--frame-breakdown`).
pub fn configure_window(start_frame: u64, end_exclusive: Option<u64>) {
    FORCE_DETAIL.store(true, Ordering::Release);
    if let Ok(mut g) = WINDOW.lock() {
        *g = Some(WindowCapture::new(start_frame, end_exclusive));
    }
    WINDOW_ACTIVE.store(true, Ordering::Release);
}

/// Seal the active PC-sampling window at `end_exclusive`.
pub fn close_window(end_exclusive: u64) {
    if let Ok(mut g) = WINDOW.lock() {
        if let Some(w) = g.as_mut() {
            w.closed = true;
            w.end_exclusive = Some(match w.end_exclusive {
                Some(cur) => cur.min(end_exclusive),
                None => end_exclusive,
            });
        }
    }
    WINDOW_ACTIVE.store(false, Ordering::Release);
}

/// Non-blocking [`close_window`] safe for watchdog paths.
pub fn try_close_window(end_exclusive: u64) {
    if let Ok(mut g) = WINDOW.try_lock() {
        if let Some(w) = g.as_mut() {
            w.closed = true;
            w.end_exclusive = Some(match w.end_exclusive {
                Some(cur) => cur.min(end_exclusive),
                None => end_exclusive,
            });
        }
    }
    WINDOW_ACTIVE.store(false, Ordering::Release);
}

/// Consume the window-scoped PC sample snapshot, resolving hot native offsets to their exact
/// AOT image identity and guest instruction RVA/form.
pub fn take_window_snapshot() -> Option<PcSampleWindowSnapshot> {
    let mut g = WINDOW.lock().ok()?;
    let w = g.take()?;
    WINDOW_ACTIVE.store(false, Ordering::Release);
    drop(g);
    build_window_snapshot(&w)
}

/// Non-blocking [`take_window_snapshot`] safe for watchdog termination paths.
pub fn try_take_window_snapshot() -> Option<PcSampleWindowSnapshot> {
    let mut g = WINDOW.try_lock().ok()?;
    let w = g.take()?;
    WINDOW_ACTIVE.store(false, Ordering::Release);
    drop(g);
    build_window_snapshot(&w)
}

/// Non-destructive provisional peek for crash-report snapshots.
pub fn try_peek_window_snapshot() -> Option<PcSampleWindowSnapshot> {
    let g = WINDOW.try_lock().ok()?;
    let w = g.as_ref()?;
    build_window_snapshot(w)
}

/// Install the AOT resolver (first caller wins) and start the sampler if enabled.
pub fn start(resolver: Resolver, image: ImageResolver) {
    let _ = RESOLVER.set(resolver);
    let _ = IMAGE_RESOLVER.set(image);
    spawn_if_needed();
}

fn spawn_if_needed() {
    let hz = rate_hz();
    if hz == 0 || STARTED.set(()).is_err() {
        return;
    }
    ACTIVE_HZ.store(hz, Ordering::Release);
    let report = std::env::var("PORT_PC_SAMPLE_REPORT_S")
        .or_else(|_| std::env::var("AW2_PC_SAMPLE_REPORT_S"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(30)
        .max(1);
    log::info!("pc sample: enabled at {hz} Hz, report every {report}s");
    let _ = std::thread::Builder::new()
        .name("port-pc-sample".into())
        .spawn(move || unsafe { run(hz, report) });
}

#[cfg(target_vendor = "apple")]
mod mach {
    pub type Port = u32;
    pub const THREAD_BASIC_INFO: u32 = 3;
    pub const THREAD_BASIC_INFO_COUNT: u32 = 10;
    pub const TH_STATE_RUNNING: i32 = 1;
    #[cfg(target_arch = "aarch64")]
    pub const STATE_FLAVOR: u32 = 6; // ARM_THREAD_STATE64
    #[cfg(target_arch = "aarch64")]
    pub const STATE_COUNT: u32 = 68;
    /// Index of the PC in the state, in u64 words (x0..x28, fp, lr, sp, pc).
    #[cfg(target_arch = "aarch64")]
    pub const PC_WORD: usize = 32;
    /// Index of the link register (`None`: no link register).
    #[cfg(target_arch = "aarch64")]
    pub const LR_WORD: Option<usize> = Some(30);
    #[cfg(target_arch = "x86_64")]
    pub const LR_WORD: Option<usize> = None;
    #[cfg(target_arch = "x86_64")]
    pub const STATE_FLAVOR: u32 = 4; // x86_THREAD_STATE64
    #[cfg(target_arch = "x86_64")]
    pub const STATE_COUNT: u32 = 42;
    #[cfg(target_arch = "x86_64")]
    pub const PC_WORD: usize = 16; // rip

    #[repr(C)]
    pub struct DlInfo {
        pub fname: *const i8,
        pub fbase: *mut u8,
        pub sname: *const i8,
        pub saddr: *mut u8,
    }

    unsafe extern "C" {
        pub static mach_task_self_: Port;
        pub fn mach_thread_self() -> Port;
        pub fn task_threads(task: Port, list: *mut *mut Port, count: *mut u32) -> i32;
        pub fn thread_info(t: Port, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
        pub fn thread_suspend(t: Port) -> i32;
        pub fn thread_resume(t: Port) -> i32;
        pub fn thread_get_state(t: Port, flavor: u32, state: *mut u32, count: *mut u32) -> i32;
        pub fn mach_port_deallocate(task: Port, name: Port) -> i32;
        pub fn vm_deallocate(task: Port, addr: usize, size: usize) -> i32;
        pub fn dladdr(addr: *const u8, info: *mut DlInfo) -> i32;
        pub fn mach_vm_region_recurse(
            task: Port,
            addr: *mut u64,
            size: *mut u64,
            depth: *mut u32,
            info: *mut i32,
            count: *mut u32,
        ) -> i32;
        pub fn _dyld_get_shared_cache_range(length: *mut usize) -> *const u8;
    }
    pub const VM_REGION_SUBMAP_INFO_COUNT_64: u32 = 19;
    pub const SUBMAP_USER_TAG: usize = 5;
    pub const SUBMAP_IS_SUBMAP: usize = 12;
}

/// The dyld shared cache `[start, end)` (system frameworks), or `(0, 0)`.
#[cfg(target_vendor = "apple")]
fn shared_cache() -> (usize, usize) {
    static R: OnceLock<(usize, usize)> = OnceLock::new();
    *R.get_or_init(|| unsafe {
        let mut len = 0usize;
        let p = mach::_dyld_get_shared_cache_range(&mut len) as usize;
        if p == 0 { (0, 0) } else { (p, p + len) }
    })
}

#[derive(Default)]
struct Stats {
    samples: u64,
    sweeps: u64,
    by_module: HashMap<String, u64>,
    by_block: HashMap<(String, u64), u64>,
    by_detail: HashMap<(String, u64, u32), u64>,
    by_host: HashMap<usize, u64>,
    by_host_image: HashMap<usize, u64>,
    other: u64,
    other_kind: HashMap<&'static str, u64>,
    other_region: HashMap<(u64, u64, i32, i32), u64>,
    other_pc: HashMap<(&'static str, usize), u64>,
    nonexec_lr: HashMap<(usize, usize), u64>,
}

const JIT_CODE_SIZE: u64 = 128 << 20;
const JIT_STUBS_BYTES: u64 = 4096;

#[cfg(target_vendor = "apple")]
unsafe fn classify_other(pc: usize) -> (&'static str, (u64, u64, i32, i32)) {
    use mach::*;
    let (mut a, mut sz) = (pc as u64, 0u64);
    let mut depth: u32 = 0;
    let mut info = [0i32; VM_REGION_SUBMAP_INFO_COUNT_64 as usize];
    loop {
        let mut cnt = VM_REGION_SUBMAP_INFO_COUNT_64;
        if mach_vm_region_recurse(mach_task_self_, &mut a, &mut sz, &mut depth, info.as_mut_ptr(), &mut cnt) != 0
            || a > pc as u64
        {
            return ("unmapped", (0, 0, 0, 0));
        }
        if info[SUBMAP_IS_SUBMAP] != 0 && depth < 8 {
            depth += 1;
            continue;
        }
        break;
    }
    let (prot, tag) = (info[0], info[SUBMAP_USER_TAG]);
    let kind = if prot & 4 == 0 {
        "nonexec"
    } else if sz == JIT_CODE_SIZE {
        if pc as u64 - a < JIT_STUBS_BYTES { "jit-stubs" } else { "jit-code" }
    } else {
        "exec-nosym"
    };
    (kind, (a, sz, prot, tag))
}

#[cfg(not(target_vendor = "apple"))]
unsafe fn run(_hz: u64, _report: u64) {}

#[cfg(target_vendor = "apple")]
unsafe fn run(hz: u64, report: u64) {
    use mach::*;
    let period = Duration::from_nanos(1_000_000_000 / hz.max(1));
    let task = mach_task_self_;
    let me = mach_thread_self();
    let mut st = Stats::default();
    let mut pcs: Vec<(usize, usize)> = Vec::with_capacity(512);
    let mut last = Instant::now();
    let start = last;
    let write_periodic = env_rate_hz() > 0;
    loop {
        std::thread::sleep(period);
        pcs.clear();
        let sweep_frame = win32_rt::present::present_count() as u64 + 1;
        let sweep_ts_ns = win32_rt::hitch::now_ns();
        let mut list: *mut Port = core::ptr::null_mut();
        let mut n: u32 = 0;
        if task_threads(task, &mut list, &mut n) != 0 || list.is_null() {
            continue;
        }
        for i in 0..n as usize {
            let t = *list.add(i);
            if t != me {
                let mut info = [0i32; 10];
                let mut cnt = THREAD_BASIC_INFO_COUNT;
                if thread_info(t, THREAD_BASIC_INFO, info.as_mut_ptr(), &mut cnt) == 0
                    && info[6] == TH_STATE_RUNNING
                {
                    let mut state = [0u64; 40];
                    let mut sc = STATE_COUNT;
                    if thread_suspend(t) == 0 {
                        let ok =
                            thread_get_state(t, STATE_FLAVOR, state.as_mut_ptr() as *mut u32, &mut sc)
                                == 0;
                        thread_resume(t);
                        if ok && pcs.len() < pcs.capacity() {
                            pcs.push((
                                state[PC_WORD] as usize,
                                LR_WORD.map_or(0, |w| state[w] as usize),
                            ));
                        }
                    }
                }
            }
            mach_port_deallocate(task, t);
        }
        vm_deallocate(task, list as usize, n as usize * core::mem::size_of::<Port>());
        st.sweeps += 1;
        let resolve = RESOLVER.get().copied();
        let detail = if detail_enabled() { DETAIL_RESOLVER.get().copied() } else { None };
        let capture_win = WINDOW_ACTIVE.load(Ordering::Acquire);
        let mut win_guard = if capture_win { WINDOW.try_lock().ok() } else { None };
        let win_opt = win_guard.as_mut().and_then(|g| g.as_mut()).filter(|w| w.accepts(sweep_frame));
        let mut win_frame_recorded = false;
        let mut win_ref = win_opt;
        if let Some(w) = win_ref.as_deref_mut() {
            w.sweeps += 1;
            if w.first_ts_ns == 0 {
                w.first_ts_ns = sweep_ts_ns;
            }
            w.last_ts_ns = sweep_ts_ns;
            let fa = w.by_frame.entry(sweep_frame).or_default();
            fa.sweeps += 1;
            if fa.first_ts_ns == 0 {
                fa.first_ts_ns = sweep_ts_ns;
            }
            fa.last_ts_ns = sweep_ts_ns;
            win_frame_recorded = true;
        }
        for &(pc, lr) in &pcs {
            let pc = pc & ((1usize << 48) - 1);
            st.samples += 1;
            if let Some(dres) = detail {
                if let Some((m, base, ip, sub_off)) = dres(pc) {
                    let rva = if ip == 0 { u64::MAX } else { ip.wrapping_sub(base as u64) };
                    *st.by_block.entry((m.clone(), rva)).or_insert(0) += 1;
                    *st.by_detail.entry((m.clone(), rva, sub_off)).or_insert(0) += 1;
                    *st.by_module.entry(m.clone()).or_insert(0) += 1;
                    if let Some(w) = win_ref.as_deref_mut() {
                        w.total_samples += 1;
                        w.aot_samples += 1;
                        *w.by_module.entry(m.clone()).or_insert(0) += 1;
                        *w.by_detail.entry((m.clone(), rva, sub_off)).or_insert(0) += 1;
                        if win_frame_recorded {
                            if let Some(fa) = w.by_frame.get_mut(&sweep_frame) {
                                fa.total_samples += 1;
                                fa.aot_samples += 1;
                                *fa.by_detail.entry((m, rva, sub_off)).or_insert(0) += 1;
                            }
                        }
                    }
                    continue;
                }
            } else if let Some((m, base, ip)) = resolve.and_then(|r| r(pc)) {
                let rva = if ip == 0 { u64::MAX } else { ip.wrapping_sub(base as u64) };
                *st.by_block.entry((m.clone(), rva)).or_insert(0) += 1;
                *st.by_module.entry(m.clone()).or_insert(0) += 1;
                if let Some(w) = win_ref.as_deref_mut() {
                    w.total_samples += 1;
                    w.aot_samples += 1;
                    *w.by_module.entry(m.clone()).or_insert(0) += 1;
                    if win_frame_recorded {
                        if let Some(fa) = w.by_frame.get_mut(&sweep_frame) {
                            fa.total_samples += 1;
                            fa.aot_samples += 1;
                        }
                    }
                }
                continue;
            }
            let mut di = DlInfo {
                fname: core::ptr::null(),
                fbase: core::ptr::null_mut(),
                sname: core::ptr::null(),
                saddr: core::ptr::null_mut(),
            };
            let found = dladdr(pc as *const _, &mut di) != 0;
            let (sc0, sc1) = shared_cache();
            if found && !di.saddr.is_null() {
                let saddr = di.saddr as usize;
                *st.by_host.entry(saddr).or_insert(0) += 1;
                if let Some(w) = win_ref.as_deref_mut() {
                    w.total_samples += 1;
                    w.host_samples += 1;
                    *w.by_host.entry(saddr).or_insert(0) += 1;
                    if win_frame_recorded {
                        if let Some(fa) = w.by_frame.get_mut(&sweep_frame) {
                            fa.total_samples += 1;
                            fa.host_samples += 1;
                            *fa.by_host.entry(saddr).or_insert(0) += 1;
                        }
                    }
                }
            } else if found && !di.fbase.is_null() {
                *st.by_host_image.entry(di.fbase as usize).or_insert(0) += 1;
                if let Some(w) = win_ref.as_deref_mut() {
                    w.total_samples += 1;
                    w.host_samples += 1;
                    if win_frame_recorded {
                        if let Some(fa) = w.by_frame.get_mut(&sweep_frame) {
                            fa.total_samples += 1;
                            fa.host_samples += 1;
                        }
                    }
                }
            } else if pc >= sc0 && pc < sc1 {
                *st.by_host_image.entry(0).or_insert(0) += 1;
                if let Some(w) = win_ref.as_deref_mut() {
                    w.total_samples += 1;
                    w.host_samples += 1;
                    if win_frame_recorded {
                        if let Some(fa) = w.by_frame.get_mut(&sweep_frame) {
                            fa.total_samples += 1;
                            fa.host_samples += 1;
                        }
                    }
                }
            } else {
                st.other += 1;
                let (kind, region) = classify_other(pc);
                *st.other_kind.entry(kind).or_insert(0) += 1;
                *st.other_region.entry(region).or_insert(0) += 1;
                *st.other_pc.entry((kind, pc)).or_insert(0) += 1;
                if kind == "nonexec" {
                    *st.nonexec_lr.entry((pc, lr & ((1usize << 48) - 1))).or_insert(0) += 1;
                }
                if let Some(w) = win_ref.as_deref_mut() {
                    w.total_samples += 1;
                    w.other_samples += 1;
                    if win_frame_recorded {
                        if let Some(fa) = w.by_frame.get_mut(&sweep_frame) {
                            fa.total_samples += 1;
                            fa.other_samples += 1;
                        }
                    }
                }
            }
        }
        drop(win_guard);
        if write_periodic && last.elapsed().as_secs() >= report {
            last = Instant::now();
            write_report(&st, start.elapsed().as_secs_f64(), hz);
        }
    }
}

fn format_site_tag(rva: u64, sub_off: u32) -> String {
    if rva == u64::MAX {
        if sub_off < 0x1000 {
            format!("stub+0x{sub_off:03x}")
        } else if (sub_off & 0x4000_0000) != 0 {
            format!("far_slab+0x{:x}", sub_off & 0x3FFF_FFFF)
        } else {
            format!("lse2_or_pad+0x{:x}", sub_off & 0x1FFF_FFFF)
        }
    } else if (sub_off & 0x8000_0000) != 0 {
        format!("cold+0x{:x}", sub_off & 0x7FFF_FFFF)
    } else {
        format!("hot+0x{sub_off:x}")
    }
}

fn resolve_host_symbol_name(addr: usize) -> String {
    #[cfg(target_vendor = "apple")]
    {
        let mut di = mach::DlInfo {
            fname: core::ptr::null(),
            fbase: core::ptr::null_mut(),
            sname: core::ptr::null(),
            saddr: core::ptr::null_mut(),
        };
        unsafe {
            if mach::dladdr(addr as *const _, &mut di) != 0 && !di.sname.is_null() {
                return demangle(&std::ffi::CStr::from_ptr(di.sname).to_string_lossy());
            }
        }
    }
    format!("0x{addr:x}")
}

fn resolve_detail_entries(
    entries: &HashMap<(String, u64, u32), u64>,
    total: u64,
    limit: usize,
) -> Vec<SampledSiteSummary> {
    let mut rows: Vec<_> = entries
        .iter()
        .filter(|((_, rva, _), _)| *rva != u64::MAX)
        .collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let pct = |c: u64| if total == 0 { 0.0 } else { c as f64 * 100.0 / total as f64 };
    let mut out = Vec::with_capacity(rows.len().min(limit));
    for ((m, rva, sub_off), &count) in rows.into_iter().take(limit) {
        #[cfg(target_arch = "aarch64")]
        if let Some(res) = crate::pc_map::resolve_live_pc_site(m, *rva, *sub_off) {
            out.push(SampledSiteSummary {
                module: res.identity.module.clone(),
                aot_file: res.identity.aot_file.clone(),
                key_id: res.identity.key_id,
                format_version: res.identity.format_version,
                image_hash: res.identity.image_hash,
                codegen_hash: res.identity.codegen_hash,
                knobs: res.identity.knobs,
                block_rva: res.block_rva,
                site_tag: res.site_tag(),
                span_tag: res.span_tag(),
                span_kind: res
                    .span_kind
                    .map_or("unknown", |k| k.as_str())
                    .to_string(),
                guest_rva: res.guest_rva,
                guest_len: res.guest_len,
                op_index: res.op_index,
                guest_count: res.guest_count,
                guest_form: res.guest_form,
                guest_code: res.guest_code,
                arm64_word: res.arm64_word,
                map_source: res.source.as_str().to_string(),
                samples: count,
                pct: pct(count),
            });
            continue;
        }
        out.push(SampledSiteSummary {
            module: m.clone(),
            block_rva: *rva,
            site_tag: format_site_tag(*rva, *sub_off),
            map_source: "unmapped_block_only".to_string(),
            samples: count,
            pct: pct(count),
            ..SampledSiteSummary::default()
        });
    }
    out
}

fn resolve_host_entries(
    entries: &HashMap<usize, u64>,
    total: u64,
    limit: usize,
) -> Vec<SampledHostSymbol> {
    let mut rows: Vec<_> = entries.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let pct = |c: u64| if total == 0 { 0.0 } else { c as f64 * 100.0 / total as f64 };
    rows.into_iter()
        .take(limit)
        .map(|(&addr, &count)| SampledHostSymbol {
            symbol: resolve_host_symbol_name(addr),
            samples: count,
            pct: pct(count),
        })
        .collect()
}

fn build_window_snapshot(w: &WindowCapture) -> Option<PcSampleWindowSnapshot> {
    if w.sweeps == 0 && w.total_samples == 0 {
        return None;
    }
    let pct = |c: u64| {
        if w.total_samples == 0 {
            0.0
        } else {
            c as f64 * 100.0 / w.total_samples as f64
        }
    };
    let mut mods: Vec<_> = w
        .by_module
        .iter()
        .map(|(m, &c)| (m.clone(), c, pct(c)))
        .collect();
    mods.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    let top_sites = resolve_detail_entries(&w.by_detail, w.total_samples, 64);
    let top_host = resolve_host_entries(&w.by_host, w.total_samples, 32);

    let mut by_frame = BTreeMap::new();
    for (&frame, fa) in &w.by_frame {
        by_frame.insert(
            frame,
            FrameCpuSampleSummary {
                frame,
                sweeps: fa.sweeps,
                total_samples: fa.total_samples,
                aot_samples: fa.aot_samples,
                host_samples: fa.host_samples,
                other_samples: fa.other_samples,
                first_ts_ns: fa.first_ts_ns,
                last_ts_ns: fa.last_ts_ns,
                top_sites: resolve_detail_entries(&fa.by_detail, fa.total_samples, 8),
                top_host: resolve_host_entries(&fa.by_host, fa.total_samples, 6),
            },
        );
    }

    Some(PcSampleWindowSnapshot {
        rate_hz: ACTIVE_HZ.load(Ordering::Acquire),
        sweeps: w.sweeps,
        total_samples: w.total_samples,
        aot_samples: w.aot_samples,
        host_samples: w.host_samples,
        other_samples: w.other_samples,
        first_ts_ns: w.first_ts_ns,
        last_ts_ns: w.last_ts_ns,
        #[cfg(target_arch = "aarch64")]
        aot_modules: crate::pc_map::live_module_identities(),
        by_module: mods,
        top_sites,
        top_host,
        by_frame,
    })
}

/// Crude v0 demangling: the path's `<len><ident>` segments joined with `::`.
fn demangle_v0(r: &str) -> String {
    let b = r.as_bytes();
    let (mut i, mut parts) = (0usize, Vec::new());
    while i < b.len() {
        if b[i] == b'C' && b.get(i + 1) == Some(&b's') {
            i += 2;
            while i < b.len() && b[i] != b'_' {
                i += 1;
            }
            i += 1;
            continue;
        }
        if b[i].is_ascii_digit() && (i == 0 || !b[i - 1].is_ascii_digit()) {
            let j = (i..b.len()).find(|&k| !b[k].is_ascii_digit()).unwrap_or(b.len());
            let len: usize = r[i..j].parse().unwrap_or(0);
            if j < b.len() && b[j] != b'_' && len > 0 && j + len <= b.len() {
                parts.push(&r[j..j + len]);
                i = j + len;
                continue;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    if parts.is_empty() { r.to_string() } else { parts.join("::") }
}

/// Crude Rust (legacy + v0) / Itanium demangling for the report (hashes dropped).
pub(crate) fn demangle(s: &str) -> String {
    let t = s.strip_prefix('_').unwrap_or(s);
    if let Some(r) = t.strip_prefix("_R").or_else(|| t.strip_prefix('R').filter(|r| r.starts_with('N'))) {
        return demangle_v0(r);
    }
    let Some(mut r) = t.strip_prefix("_ZN").or_else(|| t.strip_prefix("ZN")) else {
        return s.to_string();
    };
    let mut parts: Vec<String> = Vec::new();
    while let Some(c) = r.chars().next() {
        if !c.is_ascii_digit() {
            break;
        }
        let nd = r.chars().take_while(|c| c.is_ascii_digit()).count();
        let Ok(len) = r[..nd].parse::<usize>() else { break };
        if nd + len > r.len() {
            break;
        }
        let id = &r[nd..nd + len];
        r = &r[nd + len..];
        if !(id.len() == 17 && id.starts_with('h') && id[1..].chars().all(|c| c.is_ascii_hexdigit())) {
            parts.push(
                id.replace("$LT$", "<")
                    .replace("$GT$", ">")
                    .replace("$u20$", " ")
                    .replace("..", "::")
                    .replace("$C$", ","),
            );
        }
    }
    if parts.is_empty() { s.to_string() } else { parts.join("::") }
}

#[cfg(target_vendor = "apple")]
fn name_addr(a: usize) -> String {
    if a == 0 {
        return "-".to_string();
    }
    if let Some((m, base, ip)) = RESOLVER.get().and_then(|r| r(a)) {
        return if ip == 0 {
            format!("aot:{m}:stubs")
        } else {
            format!("aot:{m}+0x{:x}", ip.wrapping_sub(base as u64))
        };
    }
    if let Some((m, base)) = IMAGE_RESOLVER.get().and_then(|r| r(a)) {
        return format!("{m}+0x{:x}", a.wrapping_sub(base));
    }
    let mut di = mach::DlInfo {
        fname: core::ptr::null(),
        fbase: core::ptr::null_mut(),
        sname: core::ptr::null(),
        saddr: core::ptr::null_mut(),
    };
    unsafe {
        if mach::dladdr(a as *const _, &mut di) != 0 {
            if !di.sname.is_null() {
                let s = demangle(&std::ffi::CStr::from_ptr(di.sname).to_string_lossy());
                return format!("{s}+0x{:x}", a.wrapping_sub(di.saddr as usize));
            }
            if !di.fbase.is_null() {
                return format!("{}+0x{:x}", image_name(di.fbase as usize), a.wrapping_sub(di.fbase as usize));
            }
        }
    }
    let (sc0, sc1) = shared_cache();
    if a >= sc0 && a < sc1 {
        return format!("[dyld shared cache]+0x{:x}", a - sc0);
    }
    "?".to_string()
}

#[cfg(target_vendor = "apple")]
fn image_name(fbase: usize) -> String {
    if fbase == 0 {
        return "[dyld shared cache]".to_string();
    }
    let mut di = mach::DlInfo {
        fname: core::ptr::null(),
        fbase: core::ptr::null_mut(),
        sname: core::ptr::null(),
        saddr: core::ptr::null_mut(),
    };
    unsafe {
        if mach::dladdr(fbase as *const _, &mut di) != 0 && !di.fname.is_null() {
            let f = std::ffi::CStr::from_ptr(di.fname).to_string_lossy();
            return f.rsplit('/').next().unwrap_or(&f).to_string();
        }
    }
    format!("0x{fbase:x}")
}

#[cfg(target_vendor = "apple")]
fn write_report(st: &Stats, secs: f64, hz: u64) {
    use std::fmt::Write;
    let mut o = String::new();
    let pct = |a: u64| if st.samples == 0 { 0.0 } else { a as f64 * 100.0 / st.samples as f64 };
    let aot: u64 = st.by_module.values().sum();
    let host: u64 = st.by_host.values().sum::<u64>() + st.by_host_image.values().sum::<u64>();
    let frame = win32_rt::present::present_count() as u64 + 1;
    let host_ts_ns = win32_rt::hitch::now_ns();
    let _ = writeln!(
        o,
        "# pc sample: {secs:.0}s at {hz} Hz, {} sweeps, {} running-thread samples (frame={frame}, host_ts_ns={host_ts_ns})",
        st.sweeps, st.samples
    );
    let _ = writeln!(
        o,
        "# aot {aot} ({:.2}%), host {host} ({:.2}%), other/jit {} ({:.2}%)",
        pct(aot),
        pct(host),
        st.other,
        pct(st.other)
    );
    #[cfg(target_arch = "aarch64")]
    for id in crate::pc_map::live_module_identities() {
        let _ = writeln!(
            o,
            "aot_image\t{}\t{}\tkey=0x{:016x}\tver={}\timage_hash={}\tbase=0x{:x}\tsize=0x{:x}\tcodegen=0x{:016x}\tknobs=0x{:016x}",
            id.module,
            id.aot_file,
            id.key_id,
            id.format_version,
            id.image_hash_hex(),
            id.image_base,
            id.image_size,
            id.codegen_hash,
            id.knobs,
        );
    }
    let mut mods: Vec<_> = st.by_module.iter().collect();
    mods.sort_by(|a, b| b.1.cmp(a.1));
    for (m, c) in &mods {
        let _ = writeln!(o, "total\t{m}\t{c}\t{:.3}%", pct(**c));
    }
    let mut kinds: Vec<_> = st.other_kind.iter().collect();
    kinds.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (k, c) in kinds {
        let _ = writeln!(o, "other\t{k}\t{c}\t{:.3}%", pct(*c));
    }
    let mut regions: Vec<_> = st.other_region.iter().collect();
    regions.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for ((a, sz, prot, tag), c) in regions.into_iter().take(16) {
        let _ = writeln!(o, "other_region\t0x{a:x}\t0x{sz:x}\tprot={prot}\ttag={tag}\t{c}");
    }
    let mut imgs: Vec<_> = st.by_host_image.iter().collect();
    imgs.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (fbase, c) in imgs.into_iter().take(40) {
        let _ = writeln!(o, "host_image\t{}\t{c}\t{:.3}%", image_name(*fbase), pct(*c));
    }
    let mut opcs: Vec<_> = st.other_pc.iter().collect();
    opcs.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for ((kind, pc), c) in opcs.into_iter().take(60) {
        let _ = writeln!(o, "other_pc\t{kind}\t0x{pc:x}\t{}\t{c}", name_addr(*pc));
    }
    let mut lrs: Vec<_> = st.nonexec_lr.iter().collect();
    lrs.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for ((pc, lr), c) in lrs.into_iter().take(80) {
        let _ = writeln!(o, "nonexec_lr\t{}\t{}\t0x{lr:x}\t{c}", name_addr(*pc), name_addr(*lr));
    }
    let mut blocks: Vec<_> = st.by_block.iter().collect();
    blocks.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let mut per: HashMap<&str, usize> = HashMap::new();
    for ((m, rva), c) in blocks {
        let k = per.entry(m.as_str()).or_insert(0);
        *k += 1;
        if *k > 400 {
            continue;
        }
        if *rva == u64::MAX {
            let _ = writeln!(o, "mod\t{m}\tstubs\t{c}");
        } else {
            let _ = writeln!(o, "mod\t{m}\t0x{rva:x}\t{c}");
        }
    }
    if !st.by_detail.is_empty() {
        let mut stubs: Vec<_> = st
            .by_detail
            .iter()
            .filter(|((_, rva, _), _)| *rva == u64::MAX)
            .collect();
        stubs.sort_by(|a, b| b.1.cmp(a.1).then(a.0.2.cmp(&b.0.2)));
        for ((m, _, sub_off), c) in stubs.into_iter().take(120) {
            let tag = format_site_tag(u64::MAX, *sub_off);
            let _ = writeln!(o, "stub_detail\t{m}\t{tag}\t{c}");
        }
        let mut bdet: Vec<_> = st
            .by_detail
            .iter()
            .filter(|((_, rva, _), _)| *rva != u64::MAX)
            .collect();
        bdet.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        for ((m, rva, sub_off), c) in bdet.into_iter().take(160) {
            let tag = format_site_tag(*rva, *sub_off);
            #[cfg(target_arch = "aarch64")]
            if let Some(res) = crate::pc_map::resolve_live_pc_site(m, *rva, *sub_off) {
                let grva = res
                    .guest_rva
                    .map_or_else(|| "-".to_string(), |g| format!("0x{g:x}"));
                let kind = res.span_kind.map_or("unknown", |k| k.as_str());
                let arm = res
                    .arm64_word
                    .map_or_else(|| "-".to_string(), |w| format!("0x{w:08x}"));
                let _ = writeln!(
                    o,
                    "block_detail\t{m}\t0x{rva:x}\t{tag}\t{c}\tguest_rva={grva}\tspan={}\tkind={kind}\top={}\tcode={}\tarm64={arm}\tsrc={}\taot={}\tcodegen=0x{:016x}",
                    res.span_tag(),
                    res.guest_form,
                    res.guest_code,
                    res.source.as_str(),
                    res.identity.aot_file,
                    res.identity.codegen_hash,
                );
                continue;
            }
            let _ = writeln!(o, "block_detail\t{m}\t0x{rva:x}\t{tag}\t{c}");
        }
    }
    let mut hosts: Vec<_> = st.by_host.iter().collect();
    hosts.sort_by(|a, b| b.1.cmp(a.1));
    for (addr, c) in hosts.into_iter().take(300) {
        let name = resolve_host_symbol_name(*addr);
        let _ = writeln!(o, "host\t{name}\t{c}\t{:.3}%", pct(*c));
    }
    let dir = std::env::var("PORT_LOG_DIR")
        .or_else(|_| std::env::var("AW2_LOG_DIR"))
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            let sub = win32_rt::config::app_config().log_dir_name;
            format!("{home}/Library/Logs/{sub}")
        });
    let _ = std::fs::create_dir_all(&dir);
    let path = std::path::Path::new(&dir).join(format!("pc-sample-{}.txt", std::process::id()));
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, o.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    log::info!(
        "pc sample: {} samples ({:.1}% aot, {:.1}% host) -> {}",
        st.samples,
        pct(aot),
        pct(host),
        path.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demangle_rust_symbols() {
        assert_eq!(
            demangle("__ZN8aw2_game3emu8call_va817h0123456789abcdefE"),
            "aw2_game::emu::call_va8"
        );
        assert_eq!(demangle("_memcpy"), "_memcpy");
        assert_eq!(
            demangle("_RNvMs2_NtNtNtNtCsjWSbCF3BefW_8aw2_game2ns1r3mem9difftestsNtB5_10AllocArena5setup"),
            "aw2_game::ns::r::mem::difftests::AllocArena::setup"
        );
    }

    #[test]
    fn window_capture_filters_frames_and_summarizes() {
        let mut w = WindowCapture::new(10, Some(12));
        assert!(!w.accepts(9));
        assert!(w.accepts(10));
        assert!(w.accepts(11));
        assert!(!w.accepts(12));
        w.sweeps = 3;
        w.total_samples = 5;
        w.aot_samples = 4;
        w.host_samples = 1;
        w.first_ts_ns = 1_000_000;
        w.last_ts_ns = 2_000_000;
        w.by_module.insert("game.exe".into(), 4);
        w.by_detail.insert(("game.exe".into(), 0x1000, 0x10), 4);
        let fa = w.by_frame.entry(10).or_default();
        fa.sweeps = 2;
        fa.total_samples = 4;
        fa.aot_samples = 4;
        fa.first_ts_ns = 1_000_000;
        fa.last_ts_ns = 1_500_000;
        fa.by_detail.insert(("game.exe".into(), 0x1000, 0x10), 4);

        let snap = build_window_snapshot(&w).expect("window snapshot");
        assert_eq!(snap.total_samples, 5);
        assert_eq!(snap.aot_samples, 4);
        assert_eq!(snap.by_frame.len(), 1);
        assert_eq!(snap.by_frame[&10].total_samples, 4);
        assert_eq!(snap.top_sites.len(), 1);
        assert_eq!(snap.top_sites[0].site_tag, "hot+0x10");
    }
}
