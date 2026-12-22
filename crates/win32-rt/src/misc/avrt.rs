//! avrt.dll: MMCSS (Multimedia Class Scheduler Service) on Mach scheduling.
//! Imported by xaudio2_9redist.dll and audio engines (mixing threads join
//! "Pro Audio"/"Audio"). Audio tasks become Mach time-constraint threads
//! (10 ms period — the WASAPI shared-mode period — 7.5 ms computation, 10 ms
//! constraint; same 75% budget scheme as `audioclient::promote_render_thread`);
//! the other stock MMCSS tasks get a Darwin QoS boost on Apple targets (avoiding
//! legacy `THREAD_PRECEDENCE_POLICY`, which permanently disables pthread QoS
//! with `EPERM` on XNU). Reverting restores the standard policy and the thread's
//! Win32 priority. Only plain Mach/pthread calls (`thread::sched`), so this is
//! safe on Win32 threads. `PORT_AUDIO_RT=0` (legacy `AW2_AUDIO_RT=0`) turns
//! audio tasks into an interactive QoS boost instead of Mach RT.

use crate::strings::*;
use crate::thread::sched;
use crate::types::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

mod ordering;
pub use ordering::*;
// @exports AvRtCreateThreadOrderingGroup AvRtCreateThreadOrderingGroupExA AvRtCreateThreadOrderingGroupExW
// @exports AvRtJoinThreadOrderingGroup AvRtWaitOnThreadOrderingGroup
// @exports AvRtLeaveThreadOrderingGroup AvRtDeleteThreadOrderingGroup

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_TASK_NAME: u32 = 1550;
const ERROR_INVALID_TASK_INDEX: u32 = 1551;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;

const RT_PERIOD_NS: u64 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Mach time-constraint thread.
    Realtime,
    /// Boosted scheduling corresponding to this Win32 priority (+ AvSetMmThreadPriority).
    Boost(i32),
}

/// Stock task names (HKLM\...\Multimedia\SystemProfile\Tasks); others fail
/// with ERROR_INVALID_TASK_NAME like an unregistered task on Windows.
pub fn task_class(name: &str) -> Option<Class> {
    match name.trim().to_ascii_lowercase().as_str() {
        "audio" | "pro audio" => Some(Class::Realtime),
        "capture" | "distribution" | "games" | "playback" => Some(Class::Boost(2)), // HIGHEST
        "window manager" => Some(Class::Boost(1)),                                 // ABOVE_NORMAL
        _ => None,
    }
}

struct Reg {
    handle: usize,
    port: u32,
    owner: std::thread::ThreadId,
    tid: usize,
    task: String,
    class: Class,
}

static REGS: Mutex<Vec<Reg>> = Mutex::new(Vec::new());
static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0);
static NEXT_TASK_INDEX: AtomicU32 = AtomicU32::new(1);

// Same-thread `os_workgroup_t` join guards keyed by AVRT handle. Storing them
// in TLS ensures `os_workgroup_leave` always executes on the joining thread,
// even if a guest thread exits without calling `AvRevertMmThreadCharacteristics`.
thread_local! {
    static WG_GUARDS: RefCell<Vec<(usize, crate::audio::backend::AudioWorkgroupGuard)>> =
        const { RefCell::new(Vec::new()) };
}

fn rt_disabled() -> bool {
    crate::audio::backend::audio_rt_disabled()
}

fn current_win_priority() -> i32 {
    crate::thread::current_thread_object().map(|t| t.priority.load(Ordering::Relaxed)).unwrap_or(0)
}

fn apply(port: u32, class: Class, avrt_prio: i32) -> Result<(), i32> {
    match class {
        Class::Realtime => {
            if port == sched::current_port() {
                sched::promote_current_thread_interactive();
            }
            let tc = sched::time_constraint_for(RT_PERIOD_NS, (RT_PERIOD_NS * 3) / 4, RT_PERIOD_NS);
            sched::set_time_constraint(port, &tc)
        }
        Class::Boost(p) => {
            let prio = (p + avrt_prio).clamp(-15, 15);
            #[cfg(target_vendor = "apple")]
            {
                if port == sched::current_port() {
                    sched::apply_self_qos(prio);
                }
                Ok(())
            }
            #[cfg(not(target_vendor = "apple"))]
            {
                sched::set_importance(port, sched::importance_for(prio))
            }
        }
    }
}

// Parameter errors follow Wine 12.0-rc2 dlls/avrt/main.c. Task selection and
// index validation follow the Windows avrt.h contract, implemented natively.
unsafe fn set_task(task: &str, index: *mut u32) -> HANDLE {
    let Some(mut class) = task_class(task) else {
        log::warn!(target: "audio", "AvSetMmThreadCharacteristics({task:?}): unknown MMCSS task -> ERROR_INVALID_TASK_NAME");
        crate::teb::set_last_error(ERROR_INVALID_TASK_NAME);
        return std::ptr::null_mut();
    };
    if class == Class::Realtime && rt_disabled() {
        class = Class::Boost(2);
    }
    if index.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    }
    let requested = index.read_unaligned();
    // The process issues contiguous indices starting at 1. An issued index
    // remains available to later calls even after its first thread reverts.
    if requested >= NEXT_TASK_INDEX.load(Ordering::Acquire) {
        crate::teb::set_last_error(ERROR_INVALID_TASK_INDEX);
        return std::ptr::null_mut();
    }
    let port = sched::current_port();
    let tid = crate::thread::current_thread_object().map(|t| t.tid.load(Ordering::Relaxed)).unwrap_or(0);
    match apply(port, class, 0) {
        Ok(()) => log::info!(target: "audio", "AvSetMmThreadCharacteristics({task:?}) on tid 0x{tid:x} -> {class:?}{}", if class == Class::Realtime { " (Mach time-constraint 10/7.5/10 ms)" } else { "" }),
        Err(kr) => {
            log::warn!(target: "audio", "AvSetMmThreadCharacteristics({task:?}) on tid 0x{tid:x}: thread_policy_set failed (kern_return {kr})");
            #[cfg(target_vendor = "apple")]
            sched::apply_self_qos(current_win_priority());
            crate::teb::set_last_error(ERROR_PRIVILEGE_NOT_HELD);
            return std::ptr::null_mut();
        }
    }
    if requested == 0 {
        index.write_unaligned(NEXT_TASK_INDEX.fetch_add(1, Ordering::AcqRel));
    }
    let handle = 0x4176_7274_0000usize + 4 * (NEXT_HANDLE.fetch_add(1, Ordering::Relaxed) + 1);
    if class == Class::Realtime {
        if let Some(guard) = crate::audio::backend::join_audio_workgroup() {
            let _ = WG_GUARDS.try_with(|cell| cell.borrow_mut().push((handle, guard)));
            log::debug!(target: "audio", "AvSetMmThreadCharacteristics({task:?}) tid 0x{tid:x} joined active os_workgroup");
        }
    }
    REGS.lock().unwrap().push(Reg {
        handle, port, owner: std::thread::current().id(), tid, task: task.to_string(), class,
    });
    handle as HANDLE
}

pub unsafe extern "win64" fn AvSetMmThreadCharacteristicsA(task: LPCSTR, index: *mut u32) -> HANDLE {
    if task.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_TASK_NAME);
        return std::ptr::null_mut();
    }
    set_task(&from_ansi(task), index)
}

pub unsafe extern "win64" fn AvSetMmThreadCharacteristicsW(task: LPCWSTR, index: *mut u32) -> HANDLE {
    if task.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_TASK_NAME);
        return std::ptr::null_mut();
    }
    set_task(&from_wide(task), index)
}

// AvSetMmMaxThreadCharacteristics selects the highest priority requested
// class. Invalid task names fail before changing the calling thread's policy.
fn higher_priority_task<'a>(first: &'a str, second: &'a str) -> Option<&'a str> {
    let rank = |c| match c {
        Class::Realtime => i32::MAX,
        Class::Boost(priority) => priority,
    };
    if rank(task_class(second)?) > rank(task_class(first)?) {
        Some(second)
    } else {
        Some(first)
    }
}

unsafe fn set_max(first: &str, second: &str, index: *mut u32) -> HANDLE {
    match higher_priority_task(first, second) {
        Some(task) => set_task(task, index),
        None => {
            crate::teb::set_last_error(ERROR_INVALID_TASK_NAME);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn AvSetMmMaxThreadCharacteristicsA(
    first: LPCSTR, second: LPCSTR, index: *mut u32,
) -> HANDLE {
    if first.is_null() || second.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_TASK_NAME);
        return std::ptr::null_mut();
    }
    set_max(&from_ansi(first), &from_ansi(second), index)
}

pub unsafe extern "win64" fn AvSetMmMaxThreadCharacteristicsW(
    first: LPCWSTR, second: LPCWSTR, index: *mut u32,
) -> HANDLE {
    if first.is_null() || second.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_TASK_NAME);
        return std::ptr::null_mut();
    }
    set_max(&from_wide(first), &from_wide(second), index)
}

pub unsafe extern "win64" fn AvRevertMmThreadCharacteristics(h: HANDLE) -> BOOL {
    let reg = {
        let mut g = REGS.lock().unwrap();
        let owner = std::thread::current().id();
        g.iter().position(|r| r.handle == h as usize && r.owner == owner).map(|i| g.remove(i))
    };
    let Some(r) = reg else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if r.class == Class::Realtime {
        let _ = WG_GUARDS.try_with(|cell| {
            let mut v = cell.borrow_mut();
            if let Some(pos) = v.iter().position(|(id, _)| *id == r.handle) {
                drop(v.swap_remove(pos));
            }
        });
        if let Err(kr) = sched::set_standard_policy(r.port) {
            log::warn!(target: "audio", "AvRevertMmThreadCharacteristics: standard policy failed (kern_return {kr})");
        }
    }
    #[cfg(target_vendor = "apple")]
    sched::apply_self_qos(current_win_priority());
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = sched::set_importance(r.port, sched::importance_for(current_win_priority()));
    }
    log::debug!(target: "audio", "AvRevertMmThreadCharacteristics({:?}, tid 0x{:x})", r.task, r.tid);
    TRUE
}

/// AVRT_PRIORITY_VERYLOW -2 .. AVRT_PRIORITY_CRITICAL 2: shifts a boosted
/// task's importance; realtime tasks keep their time constraint.
pub unsafe extern "win64" fn AvSetMmThreadPriority(h: HANDLE, prio: i32) -> BOOL {
    if !(-2..=2).contains(&prio) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let g = REGS.lock().unwrap();
    let Some(r) = g.iter().find(|r| r.handle == h as usize) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if let Class::Boost(_) = r.class {
        let _ = apply(r.port, r.class, prio);
    }
    log::debug!(target: "audio", "AvSetMmThreadPriority({:?}, {prio}) on tid 0x{:x}", r.task, r.tid);
    TRUE
}

/// Windows' default SystemResponsiveness (percent of CPU kept for non-MMCSS work).
pub unsafe extern "win64" fn AvQuerySystemResponsiveness(h: HANDLE, out: *mut u32) -> BOOL {
    if out.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !REGS.lock().unwrap().iter().any(|r| r.handle == h as usize) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    out.write_unaligned(20);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_names() {
        assert_eq!(task_class("Pro Audio"), Some(Class::Realtime));
        assert_eq!(task_class("audio"), Some(Class::Realtime));
        assert_eq!(task_class("Games"), Some(Class::Boost(2)));
        assert_eq!(task_class("Nope"), None);
    }

    #[test]
    fn max_tasks_validate_both_names_and_index_before_registration() {
        assert_eq!(higher_priority_task("Window Manager", "Audio"), Some("Audio"));
        assert_eq!(higher_priority_task("Pro Audio", "Games"), Some("Pro Audio"));
        assert_eq!(higher_priority_task("Games", "invalid"), None);
        unsafe {
            let mut idx = u32::MAX;
            let games = b"Games\0";
            assert!(AvSetMmThreadCharacteristicsA(games.as_ptr(), &mut idx).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_TASK_INDEX);
            assert_eq!(idx, u32::MAX);
            assert!(AvSetMmThreadCharacteristicsW(std::ptr::null(), &mut idx).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_TASK_NAME);
            assert!(AvSetMmThreadCharacteristicsA(games.as_ptr(), std::ptr::null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert!(AvSetMmMaxThreadCharacteristicsA(games.as_ptr(), b"invalid\0".as_ptr(), &mut idx).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_TASK_NAME);
        }
    }

    #[test]
    fn max_tasks_use_unaligned_outputs_and_revert_only_on_the_owner() {
        std::thread::spawn(|| unsafe {
            let mut bytes = [0x55u8; 10];
            let idx = bytes.as_mut_ptr().add(1).cast::<u32>();
            idx.write_unaligned(0);
            let first = to_wide_z("Window Manager");
            let second = to_wide_z("Games");
            let h = AvSetMmMaxThreadCharacteristicsW(first.as_ptr(), second.as_ptr(), idx);
            assert!(!h.is_null());
            let issued = idx.read_unaligned();
            assert_ne!(issued, 0);
            let raw = h as usize;
            let other = std::thread::spawn(move || AvRevertMmThreadCharacteristics(raw as HANDLE));
            assert_eq!(other.join().unwrap(), FALSE);
            assert_eq!(AvQuerySystemResponsiveness(h, idx.add(1)), TRUE);
            assert_eq!(idx.add(1).read_unaligned(), 20);
            assert_eq!(AvRevertMmThreadCharacteristics(h), TRUE);
            let h = AvSetMmThreadCharacteristicsW(second.as_ptr(), idx);
            assert!(!h.is_null());
            assert_eq!(idx.read_unaligned(), issued);
            assert_eq!(AvRevertMmThreadCharacteristics(h), TRUE);
            assert_eq!((bytes[0], bytes[9]), (0x55, 0x55));
        }).join().unwrap();
    }

    #[test]
    fn pro_audio_promotes_and_reverts() {
        std::thread::spawn(|| unsafe {
            let port = sched::current_port();
            let mut idx = 0u32;
            let name = b"Pro Audio\0";
            let h = AvSetMmThreadCharacteristicsA(name.as_ptr() as LPCSTR, &mut idx);
            assert!(!h.is_null());
            assert_ne!(idx, 0);
            if !rt_disabled() {
                let tc = sched::time_constraint(port).expect("realtime after AvSetMmThreadCharacteristics");
                assert_eq!(tc.preemptible, 1);
            }
            assert_eq!(AvSetMmThreadPriority(h, 1), TRUE);
            assert_eq!(AvSetMmThreadPriority(h, 7), FALSE);
            let mut resp = 0u32;
            assert_eq!(AvQuerySystemResponsiveness(h, &mut resp), TRUE);
            assert_eq!(resp, 20);
            assert_eq!(AvRevertMmThreadCharacteristics(h), TRUE);
            assert!(sched::time_constraint(port).is_none(), "still realtime after revert");
            assert_eq!(AvRevertMmThreadCharacteristics(h), FALSE);
            let bad = b"Nope\0";
            assert!(AvSetMmThreadCharacteristicsA(bad.as_ptr() as LPCSTR, &mut idx).is_null());
        })
        .join()
        .unwrap();
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn avrt_boost_and_revert_preserve_apple_pthread_qos() {
        std::thread::spawn(|| unsafe {
            let mut idx = 0u32;
            // 1. Boosted non-RT task ("Games") must use Darwin QoS, NOT THREAD_PRECEDENCE_POLICY,
            //    so pthread_set_qos_class_self_np continues to succeed (no permanent EPERM).
            let games = b"Games\0";
            let h_games = AvSetMmThreadCharacteristicsA(games.as_ptr() as LPCSTR, &mut idx);
            assert!(!h_games.is_null());
            let got_qos = sched::current_qos();
            assert!(
                matches!(got_qos, Some((libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0))),
                "Games MMCSS task should boost to QOS_CLASS_USER_INTERACTIVE (0), got {got_qos:?}"
            );
            assert_eq!(AvRevertMmThreadCharacteristics(h_games), TRUE);
            let rc1 = libc::pthread_set_qos_class_self_np(
                libc::qos_class_t::QOS_CLASS_USER_INITIATED,
                0,
            );
            assert_eq!(rc1, 0, "pthread_set_qos_class_self_np must not return EPERM after Games revert");

            // 2. Realtime ("Pro Audio") must grant 75% RT computation (7.5/10 ms) and revert cleanly.
            let pro = b"Pro Audio\0";
            let h_pro = AvSetMmThreadCharacteristicsA(pro.as_ptr() as LPCSTR, &mut idx);
            assert!(!h_pro.is_null());
            if !rt_disabled() {
                let tc = sched::time_constraint(sched::current_port())
                    .expect("Pro Audio should apply Mach RT");
                let ratio = tc.computation as f64 / tc.period.max(1) as f64;
                assert!(
                    (0.70..=0.80).contains(&ratio),
                    "Pro Audio RT computation ratio should be ~0.75, got {ratio:.3} ({tc:?})"
                );
            }
            assert_eq!(AvRevertMmThreadCharacteristics(h_pro), TRUE);
            assert!(
                sched::time_constraint(sched::current_port()).is_none(),
                "Pro Audio revert should drop Mach RT"
            );
        })
        .join()
        .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn pro_audio_joins_and_leaves_active_os_workgroup() {
        let _audio = crate::audio::audio_test_lock();
        crate::audio::backend::force_backend(Some(crate::audio::backend::Backend::Null));
        let _wg = crate::audio::backend::register_test_audio_workgroup(c"port-factory-avrt-wg")
            .expect("AudioWorkIntervalCreate should succeed");
        std::thread::spawn(|| unsafe {
            let mut idx = 0u32;
            let pro = b"Pro Audio\0";
            let h1 = AvSetMmThreadCharacteristicsA(pro.as_ptr() as LPCSTR, &mut idx);
            let h2 = AvSetMmThreadCharacteristicsA(b"Audio\0".as_ptr() as LPCSTR, &mut idx);
            assert!(!h1.is_null() && !h2.is_null());
            if !rt_disabled() {
                assert_eq!(crate::audio::backend::audio_workgroup_thread_refs(), 2);
            }
            // Revert in FIFO (out-of-order) sequence; refcount must prevent premature leave.
            assert_eq!(AvRevertMmThreadCharacteristics(h1), TRUE);
            if !rt_disabled() {
                assert_eq!(crate::audio::backend::audio_workgroup_thread_refs(), 1);
            }
            assert_eq!(AvRevertMmThreadCharacteristics(h2), TRUE);
            assert_eq!(crate::audio::backend::audio_workgroup_thread_refs(), 0);
        })
        .join()
        .unwrap();
    }
}
