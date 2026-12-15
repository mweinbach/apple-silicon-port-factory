//! Guest-local Win64 `gdi32.dll` DWM composition session query export
//! (`#1005`, `DwmQueryCompositionId`, ordinal-only).
//!
//! # Implemented export (1 `gdi32.dll` ordinal-only export)
//! - `#1005` (`DwmQueryCompositionId`, strictly ordinal-only matching Wine 12
//!   `gdi32.spec` `1005 stub @`):
//!   `() -> u32`. Returns the active guest DWM composition session identifier
//!   (`0` when desktop composition is disabled, non-zero otherwise) without
//!   modifying `TEB.LastErrorValue`. When desktop composition is enabled,
//!   lazily publishes (or adopts from the first guest DirectComposition commit)
//!   the corresponding manual-reset kernel notification event
//!   `DwmComposedEvent_%x` in `handles::named_objects()` (skipping any live
//!   object-name collisions and holding a session-lifetime kernel reference so
//!   guest `OpenEventW(SYNCHRONIZE, FALSE, L"DwmComposedEvent_<id>")` and
//!   `WaitForSingleObject` consumers succeed across handle close/reopen). The
//!   event starts unsignaled and becomes signaled only when a guest
//!   DirectComposition frame commits via [`on_composed_frame`].
//!
//! # Primary factual ABI, kernel producer, and consumer evidence
//! Verified statically against local retail Microsoft PE binaries, PDBs, and
//! export maps (read-only inspection):
//! - Retail Windows 10 `10.0.10240` x64 `gdi32.dll` (`gdi32_10240.map`,
//!   ordinal `#1005`, RVA `0x46110`):
//!   `mov rax, [pGdiSharedMemory]; mov eax, [rax + 0x18009c]; ret`.
//! - Retail Windows 10 x64 `gdi32.dll` (`gdi32.map`, ordinal `#1005`, RVA
//!   `0xa450`): delay-load thunk to `gdi32full.dll!#1005`.
//! - Retail Windows 10 x64 `gdi32full.dll` (`gdi32full.map`, ordinal `#1005`,
//!   RVA `0x3e800`; sibling build RVA `0x5aa60`):
//!   `mov rax, [__imp_pGdiSharedMemory]; mov rcx, [rax]; mov eax, [rcx + 0x18009c]; ret`.
//! - Retail Windows 10 x86 `gdi32.dll` (`ref-x86-n7iz1wcp/gdi32.dll`, ordinal
//!   `#1005`, RVA `0xe75b0`):
//!   `mov eax, [pGdiSharedMemory]; mov eax, [eax + 0x18009c]; ret`.
//! - Retail Windows 10 `10.0.19041` x64 `win32kfull.sys` + `win32kfull.pdb`:
//!   - `GrepDwmCreateComposedEvent` (`0x2dffc..0x2e1f2`): increments
//!     `gpGdiSharedMemory + 0x18009c` (`0x2e057`), formats `DwmComposedEvent_%x`
//!     (`0x2e13c`), creates a manual-reset `NotificationEvent` via
//!     `ZwCreateEvent` retrying `++id` on `STATUS_OBJECT_NAME_COLLISION`
//!     (`0xc0000035`, `0x2e18d -> 0x2e1ec`), stores the winning `id` at
//!     `gpGdiSharedMemory + 0x18009c` (`0x2e1a2`), and retains the event handle
//!     at `DwmState + 0x148` (`0x2e1ae`).
//!   - `GreDwmShutdown` (`0xf45a4..0xf46b3`): increments
//!     `gpGdiSharedMemory + 0x18009c` (`0xf4697`) on compositor teardown.
//! - Retail x64 `dwmapi.dll` (`reference-w5ob76cy/dwmapi.dll`):
//!   - Imports `GDI32.dll` ordinal `#1005` (`IAT 0x180017470`), calls it at
//!     `0x18000426c`, `0x1800045ed`, and `0x18000461f`, passes the returned
//!     `u32` ID into `0x180006590` which formats `L"DwmComposedEvent_%x"` and
//!     calls `OpenEventW(SYNCHRONIZE, FALSE, name)`, then waits on the opened
//!     event (`WaitForSingleObject(hEvent, 30)` at `0x18000429c`).
//!
//! # Intentionally withheld symbols (no genuine Win64 live path)
//! - `GdiCreateLocalBitmap`, `GdiCreateLocalBrush`, `GdiCreateLocalFont`,
//!   `GdiCreateLocalPalette`, `GdiCreateLocalRegion`, `GdiGetLocalBitmap`,
//!   `GdiAssociateObject`, `GdiDeleteLocalObject`: Windows NT 3.1–3.51 32-bit
//!   user-mode CSRSS client/server GDI exports removed in Windows NT 4.0 (1996)
//!   before Win64 (IA64 `5.1.2600` / AMD64 `5.2.3790`) existed; absent from all
//!   retail Win64 and x86 `gdi32.dll` / `gdi32full.dll` binaries and PDBs.
//! - `#1000` (`DwmHLSurfSetSignalOnDirty`) and `#1014`
//!   (`DwmCreatedBitmapRemotingOutput`): probed as unavailable stubs by
//!   `exception_wine_stub.c` / `exception_resume_seh.c` and DWM-internal.
//! - `#1008` (`DwmGetDirtyRgn` / `DwmGetDirtyRgnImpl`): unconditionally
//!   failure-only (`FALSE` + `ERROR_NOT_SUPPORTED = 0x32`).
//! - `#1001`, `#1002`, `#1003`, `#1006`, `#1007`, `#1009`, `#1010`:
//!   `NtGdiHLSurf{Set,Get}Information` wrappers requiring kernel `HLSURF`
//!   (`SFMLOGICALSURFACE`) objects and `UserIsCurrentProcessDwm()`
//!   (`STATUS_ACCESS_DENIED` for non-DWM processes), with no guest `HLSURF`
//!   creation path.
//! - `#1013` (`DwmGenerateMoveData`): `NtGdiHLSurfSetInformation(NULL, 10, ...)`
//!   -> `GreSfmGenerateMoveData` (`0x2a0a54`), writing only kernel-internal
//!   `g_bUseMoveHints` with no guest-observable consumer.
//!
//! # Lock ordering
//! Lock-free fast paths via `COMPOSITION_ID` (`AtomicU32`) and `SESSION_EVENT`
//! (`OnceLock<Arc<Event>>`). Cold initialization acquires private `SESSION`
//! mutex (via `thread::defer_lock`) then `thread::defer_lock(handles::named_objects())`
//! (leaf lock), dropping `named_objects()` before storing into `SESSION` and
//! dropping `SESSION` before calling `Event::set()`. Never invokes Win32 APIs
//! that mutate `TEB.LastErrorValue` or guest callbacks.

use crate::handles::{self, Event, KObject};
use crate::thread;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_COLLISION_PROBES: u32 = 4096;

struct CompositionSession {
    id: u32,
    event: Arc<Event>,
}

impl Drop for CompositionSession {
    fn drop(&mut self) {
        self.event.on_handle_close();
    }
}

fn ensure_session_in(
    slot: &mut Option<CompositionSession>,
    start_id: u32,
    enabled: bool,
    initial_signaled: bool,
) -> Option<(u32, Arc<Event>)> {
    if !enabled {
        return None;
    }
    if let Some(existing) = slot.as_ref() {
        return Some((existing.id, Arc::clone(&existing.event)));
    }
    let mut names = thread::defer_lock(handles::named_objects());
    let mut candidate = start_id.max(1);
    for _ in 0..MAX_COLLISION_PROBES {
        let name = format!("DwmComposedEvent_{candidate:x}");
        if let Some(existing) = names.get(&name) {
            if existing.has_open_handles() {
                candidate = candidate.wrapping_add(1).max(1);
                continue;
            }
            names.remove(&name);
        }
        // Manual-reset NotificationEvent matching win32kfull!GrepDwmCreateComposedEvent.
        // Starts unsignaled on lazy query and is only signaled on real guest DComp commits.
        let event = Arc::new(Event::new(true, initial_signaled, Some(name.clone())));
        event.on_handle_open();
        names.insert(name, event.clone());
        drop(names);
        *slot = Some(CompositionSession {
            id: candidate,
            event: Arc::clone(&event),
        });
        return Some((candidate, event));
    }
    None
}

static COMPOSITION_ID: AtomicU32 = AtomicU32::new(0);
static SESSION: OnceLock<Mutex<Option<CompositionSession>>> = OnceLock::new();
static SESSION_EVENT: OnceLock<Arc<Event>> = OnceLock::new();

/// Notify the DWM composition session that a guest DirectComposition commit
/// recorded a composed frame (`dcomp::frames::record_commit_frame`).
///
/// Creates the composition session on first commit if not yet queried, and
/// signals `DwmComposedEvent_<id>` after releasing `SESSION` and
/// `handles::named_objects()`. Preserves `TEB.LastErrorValue`.
pub(crate) fn on_composed_frame() {
    if let Some(event) = SESSION_EVENT.get() {
        event.set();
        return;
    }
    if !crate::misc::dwmapi::composition_enabled() {
        return;
    }
    let event = {
        let mut guard = thread::defer_lock(SESSION.get_or_init(|| Mutex::new(None)));
        let Some((id, ev)) = ensure_session_in(&mut *guard, 1, true, true) else {
            return;
        };
        let _ = SESSION_EVENT.set(Arc::clone(&ev));
        COMPOSITION_ID.store(id, Ordering::Release);
        ev
    };
    event.set();
}

/// Retail `gdi32.dll` `#1005` (`DwmQueryCompositionId`, ordinal-only;
/// `gdi32_10240.map` `0x46110`, `gdi32full.map` `0x3e800`).
pub(super) unsafe extern "win64" fn DwmQueryCompositionId() -> u32 {
    let cached = COMPOSITION_ID.load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    if !crate::misc::dwmapi::composition_enabled() {
        return 0;
    }
    let mut guard = thread::defer_lock(SESSION.get_or_init(|| Mutex::new(None)));
    let cached = COMPOSITION_ID.load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let Some((id, event)) = ensure_session_in(&mut *guard, 1, true, false) else {
        return 0;
    };
    let _ = SESSION_EVENT.set(event);
    COMPOSITION_ID.store(id, Ordering::Release);
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, CreateMutexW, OpenEventW, ResetEvent, SetEvent,
        WaitForSingleObject,
    };
    use crate::misc::dwmapi::DwmIsCompositionEnabled;
    use crate::teb;
    use crate::types::{err, BOOL, FALSE, S_OK, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::null_mut;

    fn make_unaligned_wide(s: &str) -> Vec<u8> {
        let mut units: Vec<u16> = s.encode_utf16().collect();
        units.push(0);
        let byte_len = units.len() * 2;
        let mut raw = vec![0xA5u8; byte_len + 2];
        for (i, unit) in units.into_iter().enumerate() {
            raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        raw
    }

    #[test]
    fn disabled_session_returns_zero_without_creating_event_or_touching_last_error() {
        unsafe {
            let mut slot = None;
            teb::set_last_error(0x2960_0001);
            assert!(ensure_session_in(&mut slot, 0x2968, false, false).is_none());
            assert!(ensure_session_in(&mut slot, 0x2968, false, true).is_none());
            assert!(slot.is_none());
            assert_eq!(teb::last_error(), 0x2960_0001);

            let raw = make_unaligned_wide("DwmComposedEvent_2968");
            let name_ptr = raw.as_ptr().add(1).cast::<u16>();
            assert!(OpenEventW(handles::EVENT_SYNCHRONIZE, FALSE, name_ptr).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xA5, 0xA5));
        }
    }

    #[test]
    fn lazy_session_times_out_until_composed_frame_and_skips_collisions() {
        unsafe {
            let ev_raw = make_unaligned_wide("DwmComposedEvent_2960");
            let mtx_raw = make_unaligned_wide("DwmComposedEvent_2961");
            let win_raw = make_unaligned_wide("DwmComposedEvent_2962");

            let h_ev = CreateEventW(null_mut(), TRUE, FALSE, ev_raw.as_ptr().add(1).cast());
            assert!(!h_ev.is_null());
            assert_eq!(teb::last_error(), 0);

            let h_mtx = CreateMutexW(null_mut(), FALSE, mtx_raw.as_ptr().add(1).cast());
            assert!(!h_mtx.is_null());
            assert_eq!(teb::last_error(), 0);

            let mut slot = None;
            teb::set_last_error(0x2960_1234);
            let (id, ev) = ensure_session_in(&mut slot, 0x2960, true, false).unwrap();
            assert_eq!(id, 0x2962);
            assert_eq!(teb::last_error(), 0x2960_1234);
            let (id_again, ev_again) = ensure_session_in(&mut slot, 0x2960, true, false).unwrap();
            assert_eq!(id_again, 0x2962);
            assert!(Arc::ptr_eq(&ev, &ev_again));
            assert_eq!(teb::last_error(), 0x2960_1234);

            // Pre-existing colliding event was not signaled or hijacked.
            assert_eq!(WaitForSingleObject(h_ev, 0), WAIT_TIMEOUT);

            // Consumer path matching dwmapi.dll: unsignaled before first composed frame.
            let h_comp = OpenEventW(
                handles::EVENT_SYNCHRONIZE,
                FALSE,
                win_raw.as_ptr().add(1).cast(),
            );
            assert!(!h_comp.is_null());
            assert_eq!(WaitForSingleObject(h_comp, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(h_comp, 15), WAIT_TIMEOUT);

            // SYNCHRONIZE-only grant rejects SetEvent and ResetEvent with ERROR_ACCESS_DENIED.
            teb::set_last_error(0);
            assert_eq!(SetEvent(h_comp), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            teb::set_last_error(0);
            assert_eq!(ResetEvent(h_comp), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Closing guest handle before commit keeps the unsignaled session event alive.
            assert_eq!(CloseHandle(h_comp), TRUE);
            let h_comp2 = OpenEventW(
                handles::EVENT_SYNCHRONIZE,
                FALSE,
                win_raw.as_ptr().add(1).cast(),
            );
            assert!(!h_comp2.is_null());
            assert_eq!(WaitForSingleObject(h_comp2, 0), WAIT_TIMEOUT);

            // A thread waiting on the event wakes when a composed frame signals it.
            let (tx, rx) = std::sync::mpsc::channel();
            let waiter = std::thread::spawn(move || {
                let wraw = make_unaligned_wide("DwmComposedEvent_2962");
                let wh = OpenEventW(
                    handles::EVENT_SYNCHRONIZE,
                    FALSE,
                    wraw.as_ptr().add(1).cast(),
                );
                assert!(!wh.is_null());
                assert_eq!(WaitForSingleObject(wh, 0), WAIT_TIMEOUT);
                tx.send(()).unwrap();
                assert_eq!(WaitForSingleObject(wh, 5000), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(wh), TRUE);
                assert_eq!((wraw[0], wraw[wraw.len() - 1]), (0xA5, 0xA5));
            });
            rx.recv().unwrap();

            teb::set_last_error(0x2960_5678);
            let (sig_id, sig_ev) = ensure_session_in(&mut slot, 0x2960, true, true).unwrap();
            assert_eq!(sig_id, 0x2962);
            assert!(Arc::ptr_eq(&ev, &sig_ev));
            sig_ev.set();
            assert_eq!(teb::last_error(), 0x2960_5678);

            waiter.join().unwrap();
            assert_eq!(WaitForSingleObject(h_comp2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_comp2, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h_comp2), TRUE);

            // Reopening after signal preserves manual-reset signaled state; collider untouched.
            let h_comp3 = OpenEventW(
                handles::EVENT_SYNCHRONIZE,
                FALSE,
                win_raw.as_ptr().add(1).cast(),
            );
            assert!(!h_comp3.is_null());
            assert_eq!(WaitForSingleObject(h_comp3, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h_comp3), TRUE);
            assert_eq!(WaitForSingleObject(h_ev, 0), WAIT_TIMEOUT);

            // Dropping the isolated session removes its namespace entry cleanly.
            drop(slot);
            assert!(
                OpenEventW(
                    handles::EVENT_SYNCHRONIZE,
                    FALSE,
                    win_raw.as_ptr().add(1).cast()
                )
                .is_null()
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            assert_eq!(CloseHandle(h_mtx), TRUE);
            assert_eq!(CloseHandle(h_ev), TRUE);
            assert_eq!((ev_raw[0], ev_raw[ev_raw.len() - 1]), (0xA5, 0xA5));
            assert_eq!((mtx_raw[0], mtx_raw[mtx_raw.len() - 1]), (0xA5, 0xA5));
            assert_eq!((win_raw[0], win_raw[win_raw.len() - 1]), (0xA5, 0xA5));
        }
    }

    #[test]
    fn first_commit_before_query_creates_signaled_session_skipping_collisions() {
        unsafe {
            let col_raw = make_unaligned_wide("DwmComposedEvent_2970");
            let win_raw = make_unaligned_wide("DwmComposedEvent_2971");
            let h_col = CreateEventW(null_mut(), TRUE, FALSE, col_raw.as_ptr().add(1).cast());
            assert!(!h_col.is_null());

            let mut slot = None;
            teb::set_last_error(0x2970_9999);
            let (id, ev) = ensure_session_in(&mut slot, 0x2970, true, true).unwrap();
            ev.set();
            assert_eq!(id, 0x2971);
            assert_eq!(teb::last_error(), 0x2970_9999);

            // Subsequent query observes the exact session created on first commit.
            let (qid, qev) = ensure_session_in(&mut slot, 0x2970, true, false).unwrap();
            assert_eq!(qid, id);
            assert!(Arc::ptr_eq(&ev, &qev));

            let h = OpenEventW(
                handles::EVENT_SYNCHRONIZE,
                FALSE,
                win_raw.as_ptr().add(1).cast(),
            );
            assert!(!h.is_null());
            assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!(WaitForSingleObject(h_col, 0), WAIT_TIMEOUT);

            drop(slot);
            assert!(
                OpenEventW(
                    handles::EVENT_SYNCHRONIZE,
                    FALSE,
                    win_raw.as_ptr().add(1).cast()
                )
                .is_null()
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(CloseHandle(h_col), TRUE);
            assert_eq!((col_raw[0], col_raw[col_raw.len() - 1]), (0xA5, 0xA5));
            assert_eq!((win_raw[0], win_raw[win_raw.len() - 1]), (0xA5, 0xA5));
        }
    }

    #[test]
    fn dwm_query_composition_id_and_on_composed_frame_live_path() {
        unsafe {
            teb::set_last_error(0x1357_2468);
            let id = DwmQueryCompositionId();
            assert_ne!(id, 0);
            assert_eq!(teb::last_error(), 0x1357_2468);
            assert_eq!(DwmQueryCompositionId(), id);
            assert_eq!(teb::last_error(), 0x1357_2468);

            // Consistent with DwmIsCompositionEnabled (unaligned output buffer).
            let mut enabled_raw = [0x5Au8; std::mem::size_of::<BOOL>() + 2];
            let enabled_ptr = enabled_raw.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(DwmIsCompositionEnabled(enabled_ptr), S_OK);
            assert_eq!(enabled_ptr.read_unaligned(), TRUE);
            assert_eq!((enabled_raw[0], enabled_raw[enabled_raw.len() - 1]), (0x5A, 0x5A));

            // Signal via on_composed_frame() without modifying TEB.LastErrorValue.
            teb::set_last_error(0x1357_2468);
            on_composed_frame();
            assert_eq!(teb::last_error(), 0x1357_2468);

            let name = format!("DwmComposedEvent_{id:x}");
            let raw = make_unaligned_wide(&name);
            let h = OpenEventW(handles::EVENT_SYNCHRONIZE, FALSE, raw.as_ptr().add(1).cast());
            assert!(!h.is_null());
            assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xA5, 0xA5));

            // Cross-thread consistency and LastError isolation.
            let worker = std::thread::spawn(move || {
                teb::set_last_error(0xCAFE_BABE);
                let wid = DwmQueryCompositionId();
                assert_eq!(wid, id);
                assert_eq!(teb::last_error(), 0xCAFE_BABE);
                let wraw = make_unaligned_wide(&format!("DwmComposedEvent_{wid:x}"));
                let wh = OpenEventW(
                    handles::EVENT_SYNCHRONIZE,
                    FALSE,
                    wraw.as_ptr().add(1).cast(),
                );
                assert!(!wh.is_null());
                assert_eq!(WaitForSingleObject(wh, 0), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(wh), TRUE);
            });
            worker.join().unwrap();
        }
    }
}
