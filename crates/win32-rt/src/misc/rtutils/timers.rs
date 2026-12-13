//! Guest-local `rtutils.dll` wait-timer, wait-event, worker-queue, IOCP
//! binding, and routing-protocol enumeration utilities.
//!
//! ABI, struct layouts, and constants follow mingw-w64 `rtutils.h` (public
//! domain Windows SDK header). All timers, events, callbacks, and protocol
//! registry entries are strictly guest-local with no host network or routing
//! stack interaction.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::advapi32;
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::kernel32::threadpool::{queue_user_work, valid_callback};
use crate::kernel32::threads;
use crate::strings::{read_wide_z, to_wide_z, write_wide_z};
use crate::types::err::*;
use crate::types::*;
use crate::user32::guest;

pub const TIMER_INACTIVE: DWORD = 3;
pub const TIMER_ACTIVE: DWORD = 4;

pub const DEBUGPRINT_FILTER_NONCLIENT_EVENTS: DWORD = 0x2;
pub const DEBUGPRINT_FILTER_EVENTS: DWORD = 0x4;
pub const DEBUGPRINT_FILTER_TIMERS: DWORD = 0x8;

pub const ERROR_WT_EVENT_ALREADY_DELETED: DWORD = 2;

pub const RTUTILS_MAX_PROTOCOL_NAME_LEN: usize = 40;
pub const RTUTILS_MAX_PROTOCOL_DLL_LEN: usize = 48;

const LPTR: u32 = 0x0040;
const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
const KEY_READ: u32 = 0x0002_0019;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const PID_IP: DWORD = 0x0000_0021;
const PID_IPX: DWORD = 0x0000_002B;
const MAX_LIST_WALK: usize = 4096;
const MAX_CONTEXT_COPY: usize = 1024 * 1024;
const FILETIME_EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ListEntry {
    pub flink: *mut ListEntry,
    pub blink: *mut ListEntry,
}
const _: () = assert!(std::mem::size_of::<ListEntry>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MPR_PROTOCOL_0 {
    pub dwProtocolId: DWORD,
    pub wszProtocol: [u16; RTUTILS_MAX_PROTOCOL_NAME_LEN + 1],
    pub wszDLLName: [u16; RTUTILS_MAX_PROTOCOL_DLL_LEN + 1],
}
const _: () = assert!(std::mem::size_of::<MPR_PROTOCOL_0>() == 184);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WtTimerEntry {
    pub te_Timeout: i64,
    pub te_Function: usize,
    pub te_Context: LPVOID,
    pub te_ContextSz: DWORD,
    pub te_RunInServer: BOOL,
    pub te_Status: DWORD,
    pub te_ServerId: DWORD,
    pub teP_wte: LPVOID,
    pub te_ServerLinks: ListEntry,
    pub te_Links: ListEntry,
    pub te_Flag: BOOL,
    pub te_TimerId: DWORD,
}
const _: () = {
    assert!(std::mem::size_of::<WtTimerEntry>() == 88);
    assert!(std::mem::offset_of!(WtTimerEntry, te_Function) == 8);
    assert!(std::mem::offset_of!(WtTimerEntry, te_Status) == 32);
    assert!(std::mem::offset_of!(WtTimerEntry, te_ServerLinks) == 48);
    assert!(std::mem::offset_of!(WtTimerEntry, te_Links) == 64);
    assert!(std::mem::offset_of!(WtTimerEntry, te_TimerId) == 84);
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WtWorkItem {
    pub wi_Function: usize,
    pub wi_Context: LPVOID,
    pub wi_ContextSz: DWORD,
    pub wi_RunInServer: BOOL,
    pub wiP_ee: *mut WtEventEntry,
    pub wi_ServerLinks: ListEntry,
    pub wi_Links: ListEntry,
}
const _: () = {
    assert!(std::mem::size_of::<WtWorkItem>() == 64);
    assert!(std::mem::offset_of!(WtWorkItem, wiP_ee) == 24);
    assert!(std::mem::offset_of!(WtWorkItem, wi_Links) == 48);
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WtEventEntry {
    pub ee_Event: HANDLE,
    pub ee_bManualReset: BOOL,
    pub ee_bInitialState: BOOL,
    pub ee_bDeleteEvent: BOOL,
    pub ee_Status: DWORD,
    pub ee_bHighPriority: BOOL,
    pub _pad0: u32,
    pub eeL_wi: ListEntry,
    pub ee_bSignalSingle: BOOL,
    pub ee_bOwnerSelf: BOOL,
    pub ee_ArrayIndex: i32,
    pub ee_ServerId: DWORD,
    pub eeP_wte: LPVOID,
    pub ee_ServerLinks: ListEntry,
    pub ee_Links: ListEntry,
    pub ee_RefCount: DWORD,
    pub ee_bFlag: BOOL,
    pub ee_EventId: DWORD,
    pub _pad1: u32,
}
const _: () = {
    assert!(std::mem::size_of::<WtEventEntry>() == 120);
    assert!(std::mem::offset_of!(WtEventEntry, eeL_wi) == 32);
    assert!(std::mem::offset_of!(WtEventEntry, eeP_wte) == 64);
    assert!(std::mem::offset_of!(WtEventEntry, ee_Links) == 88);
    assert!(std::mem::offset_of!(WtEventEntry, ee_RefCount) == 104);
    assert!(std::mem::offset_of!(WtEventEntry, ee_EventId) == 112);
};

// ---------------------------------------------------------------------------
// Guest-local wait-timer & wait-event worker state
// ---------------------------------------------------------------------------

struct TimerRecord {
    function: usize,
    context: usize,
    owned_ctx: Option<usize>,
    registered: bool,
    due: Option<Instant>,
}

struct BindingRecord {
    event_ptr: usize,
    function: usize,
    context: usize,
    owned_ctx: Option<usize>,
    registered: bool,
}

struct EventRecord {
    handle: usize,
    manual_reset: bool,
    delete_event: bool,
    registered: bool,
    signaled_edge: bool,
    bindings: Vec<usize>,
}

#[derive(Default)]
struct WaitState {
    timers: HashMap<usize, TimerRecord>,
    events: HashMap<usize, EventRecord>,
    bindings: HashMap<usize, BindingRecord>,
    in_flight: usize,
    worker_started: bool,
}

struct WaitHub {
    state: Mutex<WaitState>,
    cv: Condvar,
    done_cv: Condvar,
}

static NEXT_WT_ID: AtomicU32 = AtomicU32::new(1);

thread_local! {
    static IN_WT_CALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn hub() -> &'static Arc<WaitHub> {
    static HUB: OnceLock<Arc<WaitHub>> = OnceLock::new();
    HUB.get_or_init(|| {
        Arc::new(WaitHub {
            state: Mutex::new(WaitState::default()),
            cv: Condvar::new(),
            done_cv: Condvar::new(),
        })
    })
}

fn ensure_worker_started(h: &Arc<WaitHub>, st: &mut WaitState) {
    if st.worker_started {
        return;
    }
    st.worker_started = true;
    let worker_hub = Arc::clone(h);
    let _ = std::thread::Builder::new()
        .name("rtutils-wait".to_string())
        .spawn(move || worker_loop(worker_hub));
}

fn now_filetime_100ns() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = (dur.as_secs() as i64)
        .saturating_mul(10_000_000)
        .saturating_add((dur.subsec_nanos() / 100) as i64);
    ticks.saturating_add(FILETIME_EPOCH_DIFF_100NS)
}

fn compute_due(raw_time: i64) -> Instant {
    let now = Instant::now();
    if raw_time == 0 {
        return now;
    }
    if raw_time < 0 {
        // Negative NT time: relative delay in 100-ns ticks.
        let ticks_100ns = raw_time.unsigned_abs();
        let nanos = ticks_100ns.saturating_mul(100);
        return now + Duration::from_nanos(nanos);
    }
    // Positive NT time: absolute FILETIME in 100-ns ticks.
    let cur = now_filetime_100ns();
    if raw_time <= cur {
        now
    } else {
        let delta_100ns = (raw_time - cur) as u64;
        now + Duration::from_nanos(delta_100ns.saturating_mul(100))
    }
}

unsafe fn copy_context(ctx: LPVOID, sz: DWORD) -> Option<(usize, Option<usize>)> {
    if sz == 0 || ctx.is_null() {
        return Some((ctx as usize, None));
    }
    let len = sz as usize;
    if len > MAX_CONTEXT_COPY || !guest::valid(ctx as usize, len, false) {
        return None;
    }
    let copy = crate::heap::alloc(len, true);
    if copy.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(ctx as *const u8, copy as *mut u8, len);
    Some((copy as usize, Some(copy as usize)))
}

unsafe fn init_list_head(head: *mut ListEntry) {
    write_unaligned(
        head,
        ListEntry {
            flink: head,
            blink: head,
        },
    );
}

unsafe fn walk_list_containing(head: *mut ListEntry, link_offset: usize) -> Option<Vec<usize>> {
    if head.is_null() {
        return Some(Vec::new());
    }
    if !guest::valid(head as usize, std::mem::size_of::<ListEntry>(), false) {
        return None;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = read_unaligned(head).flink;
    while !cur.is_null() && cur != head {
        if out.len() >= MAX_LIST_WALK || !seen.insert(cur as usize) {
            return None;
        }
        if !guest::valid(cur as usize, std::mem::size_of::<ListEntry>(), false) {
            return None;
        }
        let base = (cur as usize).checked_sub(link_offset)?;
        out.push(base);
        cur = read_unaligned(cur).flink;
    }
    Some(out)
}

fn dispatch_wt_callback(h: Arc<WaitHub>, func: usize, ctx: usize) {
    let worker = h.clone();
    let queued = queue_user_work(0, move || {
        let h = worker;
        IN_WT_CALLBACK.set(true);
        unsafe {
            if valid_callback(func) {
                crate::call_guest8(func, ctx as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
        IN_WT_CALLBACK.set(false);
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_flight = st.in_flight.saturating_sub(1);
        if st.in_flight == 0 {
            h.done_cv.notify_all();
        }
    });
    if queued == FALSE {
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_flight = st.in_flight.saturating_sub(1);
        if st.in_flight == 0 {
            h.done_cv.notify_all();
        }
    }
}

fn worker_loop(h: Arc<WaitHub>) {
    loop {
        let mut jobs: Vec<(usize, usize)> = Vec::new();
        let wait_dur: Option<Duration>;

        {
            let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let mut next_due: Option<Instant> = None;

            // 1. Check active registered timers.
            for (&ptr, rec) in st.timers.iter_mut() {
                if !rec.registered {
                    continue;
                }
                if let Some(due) = rec.due {
                    if due <= now {
                        rec.due = None;
                        unsafe {
                            let entry_ptr = ptr as *mut WtTimerEntry;
                            if guest::valid(ptr, std::mem::size_of::<WtTimerEntry>(), true) {
                                let mut entry = read_unaligned(entry_ptr);
                                entry.te_Status = TIMER_INACTIVE;
                                write_unaligned(entry_ptr, entry);
                            }
                        }
                        if rec.function != 0 {
                            jobs.push((rec.function, rec.context));
                        }
                    } else {
                        next_due = Some(match next_due {
                            Some(cur) => cur.min(due),
                            None => due,
                        });
                    }
                }
            }

            // 2. Poll registered Win32 event handles non-blockingly.
            let mut has_events = false;
            let event_ptrs: Vec<usize> = st
                .events
                .iter()
                .filter_map(|(&p, e)| e.registered.then_some(p))
                .collect();
            for ep in event_ptrs {
                has_events = true;
                let (handle, manual, prev_edge, bindings) = {
                    let Some(ev) = st.events.get(&ep) else { continue };
                    (ev.handle, ev.manual_reset, ev.signaled_edge, ev.bindings.clone())
                };
                if handle == 0 {
                    continue;
                }
                let signaled = unsafe { threads::WaitForSingleObject(handle as HANDLE, 0) } == 0;
                if let Some(ev) = st.events.get_mut(&ep) {
                    if signaled {
                        if !manual || !prev_edge {
                            ev.signaled_edge = manual;
                            for bptr in bindings {
                                if let Some(b) = st.bindings.get(&bptr) {
                                    if b.registered && b.function != 0 {
                                        jobs.push((b.function, b.context));
                                    }
                                }
                            }
                        }
                    } else {
                        ev.signaled_edge = false;
                    }
                }
            }

            if !jobs.is_empty() {
                st.in_flight += jobs.len();
                wait_dur = Some(Duration::ZERO);
            } else {
                let timer_wait = next_due.map(|d| d.saturating_duration_since(Instant::now()));
                wait_dur = match (timer_wait, has_events) {
                    (Some(tw), true) => Some(tw.min(Duration::from_millis(5))),
                    (Some(tw), false) => Some(tw),
                    (None, true) => Some(Duration::from_millis(5)),
                    (None, false) => None,
                };
            }

            if jobs.is_empty() {
                match wait_dur {
                    Some(d) => {
                        drop(h.cv.wait_timeout(st, d));
                    }
                    None => {
                        drop(h.cv.wait(st));
                    }
                }
                continue;
            }
        }

        // Dispatch outside the hub mutex.
        for (func, ctx) in jobs {
            dispatch_wt_callback(Arc::clone(&h), func, ctx);
        }
    }
}

fn wait_for_in_flight(h: &Arc<WaitHub>, mut st: std::sync::MutexGuard<'_, WaitState>) {
    if IN_WT_CALLBACK.get() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while st.in_flight > 0 {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        let (guard, _) = h
            .done_cv
            .wait_timeout(st, rem)
            .unwrap_or_else(|e| e.into_inner());
        st = guard;
    }
}

// ---------------------------------------------------------------------------
// Exported Wait Timer & Wait Event APIs (rtutils.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateWaitTimer(
    p_function: usize,
    p_context: LPVOID,
    dw_context_sz: DWORD,
    b_run_in_server_context: BOOL,
) -> *mut WtTimerEntry {
    if p_function == 0 || !valid_callback(p_function) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some((ctx_val, owned_ctx)) = copy_context(p_context, dw_context_sz) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let mem = crate::heap::alloc(std::mem::size_of::<WtTimerEntry>(), true) as *mut WtTimerEntry;
    if mem.is_null() {
        if let Some(c) = owned_ctx {
            crate::heap::free(c as LPVOID);
        }
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    let timer_id = NEXT_WT_ID.fetch_add(1, Ordering::Relaxed);
    let entry = WtTimerEntry {
        te_Timeout: 0,
        te_Function: p_function,
        te_Context: ctx_val as LPVOID,
        te_ContextSz: dw_context_sz,
        te_RunInServer: b_run_in_server_context,
        te_Status: TIMER_INACTIVE,
        te_ServerId: 0,
        teP_wte: null_mut(),
        te_ServerLinks: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
        te_Links: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
        te_Flag: FALSE,
        te_TimerId: timer_id,
    };
    write_unaligned(mem, entry);
    init_list_head(std::ptr::addr_of_mut!((*mem).te_ServerLinks));
    init_list_head(std::ptr::addr_of_mut!((*mem).te_Links));

    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    st.timers.insert(
        mem as usize,
        TimerRecord {
            function: p_function,
            context: ctx_val,
            owned_ctx,
            registered: false,
            due: None,
        },
    );
    mem
}

pub unsafe extern "win64" fn UpdateWaitTimer(
    pte: *mut WtTimerEntry,
    time: *const i64,
) -> DWORD {
    if pte.is_null()
        || time.is_null()
        || !guest::valid(time as usize, std::mem::size_of::<i64>(), false)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let raw_time = read_unaligned(time);
    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = st.timers.get_mut(&(pte as usize)) else {
        return ERROR_INVALID_PARAMETER;
    };
    let due = compute_due(raw_time);
    rec.due = Some(due);
    let mut entry = read_unaligned(pte);
    entry.te_Timeout = raw_time;
    entry.te_Status = TIMER_ACTIVE;
    write_unaligned(pte, entry);
    if rec.registered {
        ensure_worker_started(h, &mut st);
        h.cv.notify_all();
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WTFreeTimer(pte_timer: *mut WtTimerEntry) {
    if pte_timer.is_null() {
        return;
    }
    let h = hub();
    let removed = {
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        let rec = st.timers.remove(&(pte_timer as usize));
        if rec.is_some() {
            h.cv.notify_all();
        }
        rec
    };
    if let Some(rec) = removed {
        if let Some(c) = rec.owned_ctx {
            crate::heap::free(c as LPVOID);
        }
        crate::heap::free(pte_timer as LPVOID);
    }
}

pub unsafe extern "win64" fn CreateWaitEvent(
    p_event: HANDLE,
    lp_event_attributes: *mut c_void,
    b_manual_reset: BOOL,
    b_initial_state: BOOL,
    lp_name: LPCSTR,
    b_high_priority: BOOL,
    p_function: usize,
    p_context: LPVOID,
    dw_context_sz: DWORD,
    b_run_in_server_context: BOOL,
) -> *mut WtEventEntry {
    if p_function != 0 && !valid_callback(p_function) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let (ev_handle, delete_event) = if !p_event.is_null() {
        (p_event, false)
    } else {
        let created =
            threads::CreateEventA(lp_event_attributes, b_manual_reset, b_initial_state, lp_name);
        if created.is_null() {
            return null_mut();
        }
        (created, true)
    };

    let mem = crate::heap::alloc(std::mem::size_of::<WtEventEntry>(), true) as *mut WtEventEntry;
    if mem.is_null() {
        if delete_event {
            threads::CloseHandle(ev_handle);
        }
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }

    let event_id = NEXT_WT_ID.fetch_add(1, Ordering::Relaxed);
    let entry = WtEventEntry {
        ee_Event: ev_handle,
        ee_bManualReset: b_manual_reset,
        ee_bInitialState: b_initial_state,
        ee_bDeleteEvent: delete_event as BOOL,
        ee_Status: 0,
        ee_bHighPriority: b_high_priority,
        _pad0: 0,
        eeL_wi: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
        ee_bSignalSingle: FALSE,
        ee_bOwnerSelf: delete_event as BOOL,
        ee_ArrayIndex: -1,
        ee_ServerId: 0,
        eeP_wte: null_mut(),
        ee_ServerLinks: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
        ee_Links: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
        ee_RefCount: 1,
        ee_bFlag: FALSE,
        ee_EventId: event_id,
        _pad1: 0,
    };
    write_unaligned(mem, entry);
    init_list_head(std::ptr::addr_of_mut!((*mem).eeL_wi));
    init_list_head(std::ptr::addr_of_mut!((*mem).ee_ServerLinks));
    init_list_head(std::ptr::addr_of_mut!((*mem).ee_Links));

    {
        let h = hub();
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        st.events.insert(
            mem as usize,
            EventRecord {
                handle: ev_handle as usize,
                manual_reset: b_manual_reset != FALSE,
                delete_event,
                registered: false,
                signaled_edge: false,
                bindings: Vec::new(),
            },
        );
    }

    if p_function != 0 {
        let binding = CreateWaitEventBinding(
            mem,
            p_function,
            p_context,
            dw_context_sz,
            b_run_in_server_context,
        );
        if binding.is_null() {
            WTFreeEvent(mem);
            return null_mut();
        }
        // Initial binding created alongside the event is active once the event registers.
        let h = hub();
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = st.bindings.get_mut(&(binding as usize)) {
            b.registered = true;
        }
    }

    mem
}

pub unsafe extern "win64" fn CreateWaitEventBinding(
    pee: *mut WtEventEntry,
    p_function: usize,
    p_context: LPVOID,
    dw_context_sz: DWORD,
    b_run_in_server_context: BOOL,
) -> *mut WtWorkItem {
    if pee.is_null() || p_function == 0 || !valid_callback(p_function) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some((ctx_val, owned_ctx)) = copy_context(p_context, dw_context_sz) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.events.contains_key(&(pee as usize)) {
        if let Some(c) = owned_ctx {
            crate::heap::free(c as LPVOID);
        }
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let mem = crate::heap::alloc(std::mem::size_of::<WtWorkItem>(), true) as *mut WtWorkItem;
    if mem.is_null() {
        if let Some(c) = owned_ctx {
            crate::heap::free(c as LPVOID);
        }
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    let item = WtWorkItem {
        wi_Function: p_function,
        wi_Context: ctx_val as LPVOID,
        wi_ContextSz: dw_context_sz,
        wi_RunInServer: b_run_in_server_context,
        wiP_ee: pee,
        wi_ServerLinks: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
        wi_Links: ListEntry {
            flink: null_mut(),
            blink: null_mut(),
        },
    };
    write_unaligned(mem, item);
    init_list_head(std::ptr::addr_of_mut!((*mem).wi_ServerLinks));
    init_list_head(std::ptr::addr_of_mut!((*mem).wi_Links));

    st.bindings.insert(
        mem as usize,
        BindingRecord {
            event_ptr: pee as usize,
            function: p_function,
            context: ctx_val,
            owned_ctx,
            registered: false,
        },
    );
    if let Some(ev) = st.events.get_mut(&(pee as usize)) {
        ev.bindings.push(mem as usize);
        let mut raw_ev = read_unaligned(pee);
        raw_ev.ee_RefCount = raw_ev.ee_RefCount.saturating_add(1);
        write_unaligned(pee, raw_ev);
    }
    mem
}

pub unsafe extern "win64" fn RegisterWaitEventBinding(pwi_work_item: *mut WtWorkItem) -> DWORD {
    if pwi_work_item.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    let st_ref = &mut *st;
    let Some(b) = st_ref.bindings.get_mut(&(pwi_work_item as usize)) else {
        return ERROR_INVALID_PARAMETER;
    };
    let ev_ptr = b.event_ptr;
    if !st_ref.events.contains_key(&ev_ptr) {
        return ERROR_WT_EVENT_ALREADY_DELETED;
    }
    b.registered = true;
    ensure_worker_started(h, &mut st);
    h.cv.notify_all();
    ERROR_SUCCESS
}

unsafe fn deregister_binding_impl(pwi_work_item: *mut WtWorkItem, is_self: bool) -> DWORD {
    if pwi_work_item.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = st.bindings.remove(&(pwi_work_item as usize)) else {
        return ERROR_INVALID_PARAMETER;
    };
    if let Some(ev) = st.events.get_mut(&rec.event_ptr) {
        ev.bindings.retain(|&p| p != pwi_work_item as usize);
        let pee = rec.event_ptr as *mut WtEventEntry;
        if guest::valid(rec.event_ptr, std::mem::size_of::<WtEventEntry>(), true) {
            let mut raw = read_unaligned(pee);
            raw.ee_RefCount = raw.ee_RefCount.saturating_sub(1);
            write_unaligned(pee, raw);
        }
    }
    h.cv.notify_all();
    if !is_self {
        wait_for_in_flight(h, st);
    } else {
        drop(st);
    }
    if let Some(c) = rec.owned_ctx {
        crate::heap::free(c as LPVOID);
    }
    crate::heap::free(pwi_work_item as LPVOID);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DeRegisterWaitEventBinding(pwi_work_item: *mut WtWorkItem) -> DWORD {
    deregister_binding_impl(pwi_work_item, false)
}

pub unsafe extern "win64" fn DeRegisterWaitEventBindingSelf(
    pwi_work_item: *mut WtWorkItem,
) -> DWORD {
    deregister_binding_impl(pwi_work_item, true)
}

pub unsafe extern "win64" fn WTFreeEvent(pee_event: *mut WtEventEntry) {
    if pee_event.is_null() {
        return;
    }
    let h = hub();
    let (ev_rec, owned_bindings) = {
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ev) = st.events.remove(&(pee_event as usize)) else {
            return;
        };
        let mut freed_bindings = Vec::new();
        for bptr in &ev.bindings {
            if let Some(b) = st.bindings.remove(bptr) {
                freed_bindings.push((*bptr, b.owned_ctx));
            }
        }
        h.cv.notify_all();
        (ev, freed_bindings)
    };

    for (bptr, ctx) in owned_bindings {
        if let Some(c) = ctx {
            crate::heap::free(c as LPVOID);
        }
        crate::heap::free(bptr as LPVOID);
    }
    if ev_rec.delete_event && ev_rec.handle != 0 {
        threads::CloseHandle(ev_rec.handle as HANDLE);
    }
    crate::heap::free(pee_event as LPVOID);
}

pub unsafe extern "win64" fn RegisterWaitEventsTimers(
    p_l_events_to_add: *mut ListEntry,
    p_l_timers_to_add: *mut ListEntry,
) -> DWORD {
    let Some(events) =
        walk_list_containing(p_l_events_to_add, std::mem::offset_of!(WtEventEntry, ee_Links))
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(timers) =
        walk_list_containing(p_l_timers_to_add, std::mem::offset_of!(WtTimerEntry, te_Links))
    else {
        return ERROR_INVALID_PARAMETER;
    };

    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    for &ep in &events {
        if !st.events.contains_key(&ep) {
            return ERROR_INVALID_PARAMETER;
        }
    }
    for &tp in &timers {
        if !st.timers.contains_key(&tp) {
            return ERROR_INVALID_PARAMETER;
        }
    }

    for ep in events {
        if let Some(ev) = st.events.get_mut(&ep) {
            ev.registered = true;
            ev.signaled_edge = false;
            let raw_ptr = ep as *mut WtEventEntry;
            let mut raw = read_unaligned(raw_ptr);
            raw.ee_bFlag = TRUE;
            write_unaligned(raw_ptr, raw);
        }
    }
    for tp in timers {
        if let Some(tm) = st.timers.get_mut(&tp) {
            tm.registered = true;
            let raw_ptr = tp as *mut WtTimerEntry;
            let mut raw = read_unaligned(raw_ptr);
            raw.te_Flag = TRUE;
            if raw.te_Status == TIMER_ACTIVE && tm.due.is_none() {
                tm.due = Some(compute_due(raw.te_Timeout));
            }
            write_unaligned(raw_ptr, raw);
        }
    }

    ensure_worker_started(h, &mut st);
    h.cv.notify_all();
    ERROR_SUCCESS
}

unsafe fn deregister_events_timers_impl(
    p_l_events: *mut ListEntry,
    p_l_timers: *mut ListEntry,
    is_self: bool,
) -> DWORD {
    let Some(events) =
        walk_list_containing(p_l_events, std::mem::offset_of!(WtEventEntry, ee_Links))
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(timers) =
        walk_list_containing(p_l_timers, std::mem::offset_of!(WtTimerEntry, te_Links))
    else {
        return ERROR_INVALID_PARAMETER;
    };

    let h = hub();
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    for ep in events {
        if let Some(ev) = st.events.get_mut(&ep) {
            ev.registered = false;
            let raw_ptr = ep as *mut WtEventEntry;
            if guest::valid(ep, std::mem::size_of::<WtEventEntry>(), true) {
                let mut raw = read_unaligned(raw_ptr);
                raw.ee_bFlag = FALSE;
                write_unaligned(raw_ptr, raw);
            }
        }
    }
    for tp in timers {
        if let Some(tm) = st.timers.get_mut(&tp) {
            tm.registered = false;
            tm.due = None;
            let raw_ptr = tp as *mut WtTimerEntry;
            if guest::valid(tp, std::mem::size_of::<WtTimerEntry>(), true) {
                let mut raw = read_unaligned(raw_ptr);
                raw.te_Flag = FALSE;
                raw.te_Status = TIMER_INACTIVE;
                write_unaligned(raw_ptr, raw);
            }
        }
    }
    h.cv.notify_all();
    if !is_self {
        wait_for_in_flight(h, st);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DeRegisterWaitEventsTimers(
    p_l_events: *mut ListEntry,
    p_l_timers: *mut ListEntry,
) -> DWORD {
    deregister_events_timers_impl(p_l_events, p_l_timers, false)
}

pub unsafe extern "win64" fn DeRegisterWaitEventsTimersSelf(
    p_l_events: *mut ListEntry,
    p_l_timers: *mut ListEntry,
) -> DWORD {
    deregister_events_timers_impl(p_l_events, p_l_timers, true)
}

pub unsafe extern "win64" fn DebugPrintWaitWorkerThreads(dw_debug_level: DWORD) {
    let h = hub();
    let st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    let events_count = st.events.len();
    let timers_count = st.timers.len();
    let bindings_count = st.bindings.len();
    let active_timers = st.timers.values().filter(|t| t.due.is_some()).count();
    let filter_events = dw_debug_level == 0 || (dw_debug_level & DEBUGPRINT_FILTER_EVENTS) != 0;
    let filter_timers = dw_debug_level == 0 || (dw_debug_level & DEBUGPRINT_FILTER_TIMERS) != 0;
    if filter_events || filter_timers || (dw_debug_level & DEBUGPRINT_FILTER_NONCLIENT_EVENTS) != 0 {
        log::debug!(
            target: "rtutils",
            "WaitWorkerThreads level={:#x}: events={} bindings={} timers={} active_timers={} in_flight={}",
            dw_debug_level,
            events_count,
            bindings_count,
            timers_count,
            active_timers,
            st.in_flight
        );
    }
}

// ---------------------------------------------------------------------------
// Work items, IOCP binding, and guest-local MPR protocol enumeration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn QueueWorkItem(
    functionptr: usize,
    context: LPVOID,
    _service_in_alertable_thread: BOOL,
) -> DWORD {
    if functionptr == 0 || !valid_callback(functionptr) {
        return ERROR_INVALID_PARAMETER;
    }
    let ctx_addr = context as usize;
    if queue_user_work(0, move || unsafe {
        if valid_callback(functionptr) {
            crate::call_guest8(functionptr, ctx_addr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }) != FALSE
    {
        ERROR_SUCCESS
    } else {
        let e = crate::teb::last_error();
        if e == 0 {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            e
        }
    }
}

pub unsafe extern "win64" fn SetIoCompletionProc(
    file_handle: HANDLE,
    completion_proc: *const c_void,
) -> DWORD {
    if file_handle.is_null() || file_handle as isize == -1 || completion_proc.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if crate::kernel32::file::BindIoCompletionCallback(file_handle, completion_proc, 0) != FALSE {
        ERROR_SUCCESS
    } else {
        let e = crate::teb::last_error();
        if e == 0 {
            ERROR_INVALID_PARAMETER
        } else {
            e
        }
    }
}

unsafe fn reg_get_string(key: HANDLE, value_name: &str) -> Option<String> {
    let name_w = to_wide_z(value_name);
    let mut buf = [0u16; 128];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let status = advapi32::RegGetValueW(
        key,
        std::ptr::null(),
        name_w.as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if status != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    Some(read_wide_z(buf.as_ptr(), (bytes as usize / 2).min(buf.len())))
}

unsafe fn reg_get_dword(key: HANDLE, value_name: &str) -> Option<DWORD> {
    let name_w = to_wide_z(value_name);
    let mut val = 0u32;
    let mut bytes = 4u32;
    let status = advapi32::RegGetValueW(
        key,
        std::ptr::null(),
        name_w.as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut val as *mut u32).cast(),
        &mut bytes,
    );
    (status == ERROR_SUCCESS).then_some(val)
}

pub unsafe extern "win64" fn MprSetupProtocolEnum(
    dw_transport_id: DWORD,
    lplp_buffer: *mut *mut u8,
    lpdw_entries_read: *mut DWORD,
) -> DWORD {
    if lplp_buffer.is_null()
        || lpdw_entries_read.is_null()
        || !guest::valid(lplp_buffer as usize, std::mem::size_of::<*mut u8>(), true)
        || !guest::valid(lpdw_entries_read as usize, std::mem::size_of::<DWORD>(), true)
    {
        return ERROR_INVALID_PARAMETER;
    }
    write_unaligned(lplp_buffer, null_mut());
    write_unaligned(lpdw_entries_read, 0);

    let subkey = match dw_transport_id {
        PID_IP => r"SOFTWARE\Microsoft\Router\CurrentVersion\RouterManagers\Ip",
        PID_IPX => r"SOFTWARE\Microsoft\Router\CurrentVersion\RouterManagers\Ipx",
        _ => return ERROR_NO_MORE_ITEMS,
    };

    let subkey_w = to_wide_z(subkey);
    let mut root_key: HANDLE = null_mut();
    if advapi32::RegOpenKeyExW(
        HKEY_LOCAL_MACHINE as HANDLE,
        subkey_w.as_ptr(),
        0,
        KEY_READ,
        &mut root_key,
    ) != ERROR_SUCCESS
    {
        return ERROR_SUCCESS;
    }

    let mut entries: Vec<MPR_PROTOCOL_0> = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut name_buf = [0u16; 128];
        let mut name_len = name_buf.len() as u32;
        let rc = advapi32::RegEnumKeyExW(
            root_key,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_len,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc != ERROR_SUCCESS {
            break;
        }
        idx += 1;
        let mut child_key: HANDLE = null_mut();
        if advapi32::RegOpenKeyExW(root_key, name_buf.as_ptr(), 0, KEY_READ, &mut child_key)
            != ERROR_SUCCESS
        {
            continue;
        }
        let proto_id = reg_get_dword(child_key, "ProtocolId").unwrap_or(0);
        let title = reg_get_string(child_key, "Title")
            .unwrap_or_else(|| read_wide_z(name_buf.as_ptr(), name_len as usize));
        let dll_name = reg_get_string(child_key, "DLLName").unwrap_or_default();
        advapi32::RegCloseKey(child_key);

        if proto_id == 0 && dll_name.is_empty() {
            continue;
        }
        let mut rec = MPR_PROTOCOL_0 {
            dwProtocolId: proto_id,
            wszProtocol: [0; RTUTILS_MAX_PROTOCOL_NAME_LEN + 1],
            wszDLLName: [0; RTUTILS_MAX_PROTOCOL_DLL_LEN + 1],
        };
        write_wide_z(rec.wszProtocol.as_mut_ptr(), rec.wszProtocol.len(), &title);
        write_wide_z(rec.wszDLLName.as_mut_ptr(), rec.wszDLLName.len(), &dll_name);
        entries.push(rec);
    }
    advapi32::RegCloseKey(root_key);

    if entries.is_empty() {
        return ERROR_SUCCESS;
    }

    let total_bytes = entries.len() * std::mem::size_of::<MPR_PROTOCOL_0>();
    let mem = LocalAlloc(LPTR, total_bytes) as *mut u8;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let out_slice = mem as *mut MPR_PROTOCOL_0;
    for (i, rec) in entries.iter().enumerate() {
        write_unaligned(out_slice.add(i), *rec);
    }
    write_unaligned(lplp_buffer, mem);
    write_unaligned(lpdw_entries_read, entries.len() as DWORD);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprSetupProtocolFree(lp_buffer: LPVOID) -> DWORD {
    if !lp_buffer.is_null() {
        LocalFree(lp_buffer);
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static TIMER_HITS: AtomicU32 = AtomicU32::new(0);
    static TIMER_CTX_SEEN: AtomicUsize = AtomicUsize::new(0);
    static EVENT_HITS: AtomicU32 = AtomicU32::new(0);
    static WORK_HITS: AtomicU32 = AtomicU32::new(0);
    static SELF_DEREG_TIMER_PTR: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn timer_cb(ctx: LPVOID) {
        if !ctx.is_null() {
            let v = read_unaligned(ctx as *const u32);
            TIMER_CTX_SEEN.store(v as usize, Ordering::Release);
        }
        TIMER_HITS.fetch_add(1, Ordering::AcqRel);
    }

    unsafe extern "win64" fn self_dereg_timer_cb(_ctx: LPVOID) {
        let p = SELF_DEREG_TIMER_PTR.load(Ordering::Acquire) as *mut WtTimerEntry;
        if !p.is_null() {
            let mut head = ListEntry {
                flink: std::ptr::addr_of_mut!((*p).te_Links),
                blink: std::ptr::addr_of_mut!((*p).te_Links),
            };
            (*p).te_Links.flink = &mut head;
            (*p).te_Links.blink = &mut head;
            let _ = DeRegisterWaitEventsTimersSelf(null_mut(), &mut head);
        }
        TIMER_HITS.fetch_add(1, Ordering::AcqRel);
    }

    unsafe extern "win64" fn event_cb(ctx: LPVOID) {
        let delta = if ctx.is_null() {
            1
        } else {
            read_unaligned(ctx as *const u32)
        };
        EVENT_HITS.fetch_add(delta, Ordering::AcqRel);
    }

    unsafe extern "win64" fn work_cb(ctx: LPVOID) {
        let delta = ctx as usize as u32;
        WORK_HITS.fetch_add(delta, Ordering::AcqRel);
    }

    unsafe fn link_single(head: &mut ListEntry, node: *mut ListEntry) {
        head.flink = node;
        head.blink = node;
        write_unaligned(
            node,
            ListEntry {
                flink: head,
                blink: head,
            },
        );
    }

    fn wait_until(pred: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        pred()
    }

    #[test]
    fn all_17_rtutils_exports_bind_and_are_not_wine_stubs() {
        for name in [
            "CreateWaitEvent",
            "CreateWaitEventBinding",
            "CreateWaitTimer",
            "DeRegisterWaitEventBinding",
            "DeRegisterWaitEventBindingSelf",
            "DeRegisterWaitEventsTimers",
            "DeRegisterWaitEventsTimersSelf",
            "DebugPrintWaitWorkerThreads",
            "MprSetupProtocolEnum",
            "MprSetupProtocolFree",
            "QueueWorkItem",
            "RegisterWaitEventBinding",
            "RegisterWaitEventsTimers",
            "SetIoCompletionProc",
            "UpdateWaitTimer",
            "WTFreeEvent",
            "WTFreeTimer",
        ] {
            let ptr = crate::lookup("rtutils.dll", name).expect(name);
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
    }

    #[test]
    fn wait_timers_fire_update_and_deregister_cleanly() {
        unsafe {
            assert!(CreateWaitTimer(0, null_mut(), 0, FALSE).is_null());
            assert_eq!(UpdateWaitTimer(null_mut(), null_mut()), ERROR_INVALID_PARAMETER);

            TIMER_HITS.store(0, Ordering::Release);
            TIMER_CTX_SEEN.store(0, Ordering::Release);

            let mut payload = 0x1357_2468u32;
            let t = CreateWaitTimer(
                timer_cb as *const () as usize,
                (&mut payload as *mut u32).cast(),
                4,
                FALSE,
            );
            assert!(!t.is_null());
            // Mutate caller's stack copy to verify dwContextSz copied the payload.
            payload = 0;
            assert_eq!(payload, 0);

            let mut timer_list = ListEntry {
                flink: null_mut(),
                blink: null_mut(),
            };
            link_single(&mut timer_list, std::ptr::addr_of_mut!((*t).te_Links));
            assert_eq!(RegisterWaitEventsTimers(null_mut(), &mut timer_list), ERROR_SUCCESS);

            // Unaligned relative timeout: -10ms (-100_000 in 100-ns ticks).
            let mut raw_time = [0u8; 12];
            let time_ptr = raw_time.as_mut_ptr().add(1).cast::<i64>();
            write_unaligned(time_ptr, -100_000i64);
            assert_eq!(UpdateWaitTimer(t, time_ptr), ERROR_SUCCESS);

            assert!(wait_until(|| TIMER_HITS.load(Ordering::Acquire) >= 1));
            assert_eq!(TIMER_CTX_SEEN.load(Ordering::Acquire), 0x1357_2468);

            DebugPrintWaitWorkerThreads(DEBUGPRINT_FILTER_TIMERS | DEBUGPRINT_FILTER_EVENTS);
            assert_eq!(DeRegisterWaitEventsTimers(null_mut(), &mut timer_list), ERROR_SUCCESS);
            WTFreeTimer(t);

            // Test DeRegisterWaitEventsTimersSelf from inside callback.
            TIMER_HITS.store(0, Ordering::Release);
            let t2 = CreateWaitTimer(
                self_dereg_timer_cb as *const () as usize,
                null_mut(),
                0,
                FALSE,
            );
            assert!(!t2.is_null());
            SELF_DEREG_TIMER_PTR.store(t2 as usize, Ordering::Release);
            let mut list2 = ListEntry {
                flink: null_mut(),
                blink: null_mut(),
            };
            link_single(&mut list2, std::ptr::addr_of_mut!((*t2).te_Links));
            assert_eq!(RegisterWaitEventsTimers(null_mut(), &mut list2), ERROR_SUCCESS);
            let immediate = 0i64;
            assert_eq!(UpdateWaitTimer(t2, &immediate), ERROR_SUCCESS);
            assert!(wait_until(|| TIMER_HITS.load(Ordering::Acquire) >= 1));
            SELF_DEREG_TIMER_PTR.store(0, Ordering::Release);
            WTFreeTimer(t2);
        }
    }

    #[test]
    fn wait_events_and_bindings_fire_on_signal_and_release_ownership() {
        unsafe {
            EVENT_HITS.store(0, Ordering::Release);
            let mut delta1 = 3u32;
            let ev = CreateWaitEvent(
                null_mut(),
                null_mut(),
                FALSE,
                FALSE,
                std::ptr::null(),
                FALSE,
                event_cb as *const () as usize,
                (&mut delta1 as *mut u32).cast(),
                4,
                FALSE,
            );
            assert!(!ev.is_null());
            let raw_ev = read_unaligned(ev);
            assert!(!raw_ev.ee_Event.is_null());
            assert_eq!(raw_ev.ee_bDeleteEvent, TRUE);

            let mut delta2 = 7u32;
            let extra = CreateWaitEventBinding(
                ev,
                event_cb as *const () as usize,
                (&mut delta2 as *mut u32).cast(),
                4,
                FALSE,
            );
            assert!(!extra.is_null());
            assert_eq!(RegisterWaitEventBinding(extra), ERROR_SUCCESS);

            let mut ev_list = ListEntry {
                flink: null_mut(),
                blink: null_mut(),
            };
            link_single(&mut ev_list, std::ptr::addr_of_mut!((*ev).ee_Links));
            assert_eq!(RegisterWaitEventsTimers(&mut ev_list, null_mut()), ERROR_SUCCESS);

            assert_eq!(threads::SetEvent(raw_ev.ee_Event), TRUE);
            assert!(wait_until(|| EVENT_HITS.load(Ordering::Acquire) == 10));

            assert_eq!(DeRegisterWaitEventBinding(extra), ERROR_SUCCESS);
            assert_eq!(DeRegisterWaitEventBindingSelf(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(DeRegisterWaitEventsTimers(&mut ev_list, null_mut()), ERROR_SUCCESS);
            WTFreeEvent(ev);
        }
    }

    #[test]
    fn queue_work_item_iocp_validation_and_mpr_protocol_enum_work() {
        unsafe {
            assert_eq!(QueueWorkItem(0, null_mut(), FALSE), ERROR_INVALID_PARAMETER);
            WORK_HITS.store(0, Ordering::Release);
            assert_eq!(
                QueueWorkItem(work_cb as *const () as usize, 5usize as LPVOID, TRUE),
                ERROR_SUCCESS
            );
            assert!(wait_until(|| WORK_HITS.load(Ordering::Acquire) == 5));

            assert_eq!(SetIoCompletionProc(null_mut(), std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetIoCompletionProc((-1isize) as HANDLE, work_cb as *const () as *const c_void),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(MprSetupProtocolEnum(PID_IP, null_mut(), null_mut()), ERROR_INVALID_PARAMETER);
            let mut raw = [0x66u8; 20];
            let pbuf = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let pcnt = raw.as_mut_ptr().add(11).cast::<DWORD>();
            assert_eq!(MprSetupProtocolEnum(0x9999, pbuf, pcnt), ERROR_NO_MORE_ITEMS);
            assert_eq!(MprSetupProtocolEnum(PID_IP, pbuf, pcnt), ERROR_SUCCESS);
            let buf = read_unaligned(pbuf);
            assert_eq!(MprSetupProtocolFree(buf as LPVOID), ERROR_SUCCESS);
            assert_eq!(MprSetupProtocolFree(null_mut()), ERROR_SUCCESS);
        }
    }
}
