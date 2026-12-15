//! Restricted `dwmapi.dll` transition-request ordinals (`#138`, `#140`, `#145`,
//! `#148`) integrated directly with the live `ANIMATION_CLOCKS` coordinator.
//!
//! # Primary factual ABI & server evidence (static read-only PE + PDB inspection)
//! Corroborated on retail x64 `dwmapi.dll` `10.0.26100.863` and retail x64
//! `uDWM.dll` `10.0.26100.1000` (`uDWM.pdb`):
//!
//! - Client `dwmapi.dll` (all four are ordinal-only exports):
//!   - `#138` (`0xba00`): `DwmpBeginTransitionRequest(id: i32) -> HRESULT`;
//!     tail-jumps to `#148(id, NULL, NULL)`.
//!   - `#145` (`0xbed0`): `DwmpBeginTransitionRequestWithGuid(id: i32, in_guid: *const GUID) -> HRESULT`;
//!     tail-jumps to `#148(id, in_guid, NULL)`.
//!   - `#148` (`0xc070`): `DwmpBeginTransitionRequestWithClock(id: i32, in_guid: *const GUID, out_guid: *mut GUID) -> HRESULT`;
//!     packs a 0x30-byte synchronous ALPC `0x40000049` request `{ cmd, id, in_guid (zeroed if NULL), out_guid (0), qpc }`,
//!     calls `0x5d90` (returning `DWM_E_COMPOSITIONDISABLED` when disconnected), and writes `out_guid`
//!     only when `out_guid != NULL` and the server HRESULT is non-negative (`0xc11a..0xc12e`).
//!   - `#140` (`0xb8b0`): `DwmpEndTransitionRequest(id: i32) -> HRESULT`;
//!     packs an 8-byte asynchronous ALPC `0x4000004a` message `{ cmd, id }` via `0x66bc`
//!     (`NtAlpcSendWaitReceivePort` with no receive buffer), returning `DWM_E_COMPOSITIONDISABLED`
//!     when disconnected and `S_OK` on delivery without waiting for the server HRESULT.
//!
//! - Server `uDWM.dll` (`10.0.26100.1000`):
//!   - `CWindowList::StartTransition` (`0x3fc6c`): normalizes `in_guid == GUID_NULL` to `NULL`
//!     before calling `CAnimationScheduler::OnBeginTransitionRequest` (`0x3fd58`) ->
//!     `OnBeginTransitionRequestFromStoryboard` (`0x3e69c`).
//!   - Duplicate pending `(id, in_guid)` lookup (`0x3e6f7..0x3e819`, `0x3e933..0x3e964`):
//!     reuses an existing `Pending` storyboard matching `(id, in_guid)` BEFORE checking the
//!     pending storyboard cap (`cmp count, 0xa; ja E_INVALIDARG` at `0x3e743`, max 11 entries).
//!   - `CStoryboardFactory::Create` (`0x856e4`): supports 37 storyboard IDs (unknown IDs return
//!     `E_INVALIDARG` at `0x85b05`). Only `id = 93` (`0x5d`, `CTabSwitch`) overrides
//!     `IsEnabled` (`+0x18` = `0x742f0`, unconditionally `true`) and `IsIndependent` (`+0x40` = `0x742f0`);
//!     all other 36 factory IDs inherit `CStoryboard::IsEnabled` (`0x21530`), which requires
//!     `CDesktopManager::IsWindowAnimationEnabled` (`0x22e24`, live `CAnimationEngine` + `m_hTheme`)
//!     and otherwise rejects with `E_INVALIDARG` (`0x3e7cb`). Only the null components
//!     of `id = 93` (`CTabSwitch`) are supported here.
//!   - `CAnimationScheduler::_OnBeginAnimationClock` (`0x5b724`) +
//!     `_LookupAnimationClockIdFromStoryboard` (`0x5b864`) + 13-entry table (`0x114b70`, stride `0x28`):
//!     entry `[10]` maps `(id = 93, in_guid = GUID_NULL wildcard)` to clock GUID
//!     `{b1c55df6-e911-4a5d-8bbf-20dea9fe7dc0}` (`duration_id = 1`), creates/resets the clock
//!     with `CStoryboard::GetTimeout` (`0x90e10` = `200` ms) accepting `ERROR_OBJECT_ALREADY_EXISTS`
//!     (`0x80071392` at `0x5b833`), and calls `OnBeginAnimationClock` with duration `0` when
//!     `GetAnimationDuration` (`0x5b994`) has no theme (`cmovs r8d, 0` at `0x5b81a`), swallowing
//!     `ERROR_INVALID_STATE` (`0x8007139f` at `0x5b823`) if the clock is already `Started`.
//!   - `CWindowList::EndTransition` (`0x7db0c`): returns `S_OK` immediately for `id == -1`,
//!     otherwise calls `CAnimationScheduler::OnEndTransitionRequest` (`0x7dba4`) ->
//!     `OnEndTransitionRequestFromStoryboard` (`0x7dc0c`), which scans pending storyboards
//!     backwards for `id`, runs `_OnEndAnimationClock` (`0x7dd68`) -> `OnEndAnimationClock`,
//!     decrementing the clock's `begin_count` and scheduling at `0`. Without live
//!     components, this cancels the clock (see `tab`).
//!
//! # Lock ordering & bounds
//! Strict global lock order: `PENDING_TRANSITIONS` -> `ANIMATION_CLOCKS`.
//! Never acquire `PENDING_TRANSITIONS` while holding `ANIMATION_CLOCKS`.
//! `PENDING_TRANSITIONS` is hard-bounded at `MAX_PENDING_TRANSITIONS` (11 entries).

use super::{
    composition_enabled, now_qpc, prune_clocks_if_full, record, AnimationClock, ClockState,
    ANIMATION_CLOCKS, ANIMATION_CLOCK_INFINITE, DWM_E_COMPOSITIONDISABLED, MAX_ANIMATION_CLOCKS,
};
use super::tab;
use crate::teb;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HRESULT, S_OK};
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex, MutexGuard};

/// `CTabSwitch` (`0x5d`): the unique factory storyboard whose `IsEnabled` (`0x742f0`) is
/// unconditionally `true` without requiring `CAnimationEngine` or `m_hTheme`.
const STORYBOARD_TAB_SWITCH: i32 = 93;

/// `CStoryboard::GetTimeout` (`uDWM.dll` `0x90e10`): `0xc8` = 200 ms.
const STORYBOARD_DEFAULT_TIMEOUT_MS: u32 = 200;

/// `CAnimationScheduler::OnBeginTransitionRequestFromStoryboard` (`0x3e743`):
/// `cmp dword ptr [rsi + 0x28], 0xa; ja E_INVALIDARG` allows counts `0..=10` (max 11 pending).
const MAX_PENDING_TRANSITIONS: usize = 11;

const GUID_NULL: [u8; 16] = [0u8; 16];

/// Retail `uDWM.dll` 13-entry table `0x114b70` entry `[10]` (`id = 93`, `in_guid = GUID_NULL`):
/// `{b1c55df6-e911-4a5d-8bbf-20dea9fe7dc0}` in Windows little-endian `GUID` byte layout.
const TAB_SWITCH_CLOCK_GUID: [u8; 16] = [
    0xf6, 0x5d, 0xc5, 0xb1, 0x11, 0xe9, 0x5d, 0x4a, 0x8b, 0xbf, 0x20, 0xde, 0xa9, 0xfe, 0x7d,
    0xc0,
];

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingTransition {
    id: i32,
    in_guid: [u8; 16],
    clock_guid: [u8; 16],
}

static PENDING_TRANSITIONS: LazyLock<Mutex<Vec<PendingTransition>>> =
    LazyLock::new(Default::default);

pub(super) fn lock_pending() -> MutexGuard<'static, Vec<PendingTransition>> {
    PENDING_TRANSITIONS.lock().unwrap_or_else(|e| e.into_inner())
}

type Clocks = std::collections::HashMap<[u8; 16], AnimationClock>;

pub(super) fn coordinator() -> (
    MutexGuard<'static, Vec<PendingTransition>>,
    MutexGuard<'static, Clocks>,
) {
    let mut pending = lock_pending();
    let mut clocks = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(clock) = clocks.get_mut(&TAB_SWITCH_CLOCK_GUID) {
        let now = now_qpc();
        tab::advance(clock, now);
        if clock.tab.is_some() && matches!(clock.state, ClockState::Cancelled | ClockState::Finished) {
            retire_clock_locked(&mut pending, &TAB_SWITCH_CLOCK_GUID);
            if now.saturating_sub(clock.updated_qpc) >= super::QPC_FREQUENCY {
                clocks.remove(&TAB_SWITCH_CLOCK_GUID);
            }
        }
    }
    (pending, clocks)
}

/// Retires all pending transitions bound to `clock_guid` once that clock leaves
/// `Initialized` (matches `OnAnimationClockChanged` states 4 & 5 at `0x5c3c0`).
pub(super) fn retire_clock_locked(pending: &mut Vec<PendingTransition>, clock_guid: &[u8; 16]) {
    pending.retain(|entry| &entry.clock_guid != clock_guid);
}

#[inline]
fn lookup_enabled_clock_guid(id: i32) -> Option<[u8; 16]> {
    if id == STORYBOARD_TAB_SWITCH {
        Some(TAB_SWITCH_CLOCK_GUID)
    } else {
        None
    }
}

unsafe fn begin_transition_request_ex(
    id: i32,
    in_guid: *const [u8; 16],
    out_guid: *mut [u8; 16],
    composed: bool,
) -> HRESULT {
    let _saved_err = LastErrorGuard::save();
    if !composed {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let normalized_in = if in_guid.is_null() {
        GUID_NULL
    } else {
        match record::input(in_guid) {
            Ok(guid) => guid,
            Err(hr) => return hr,
        }
    };
    // Theme lookup may block on file/registry access. A recycled address
    // must not receive the GUID or leave an unbalanced request.
    let output = if out_guid.is_null() {
        None
    } else {
        let Some(watch) = crate::heap::OutputWatch::new(out_guid as usize, 16) else {
            return E_INVALIDARG;
        };
        let generation = crate::kernel32::memory::allocation_generation(out_guid as usize);
        if !record::valid(out_guid, true) {
            return E_INVALIDARG;
        }
        Some((watch, generation))
    };
    let Some(clock_guid) = lookup_enabled_clock_guid(id) else {
        return E_INVALIDARG;
    };

    let duration = crate::misc::uxtheme::animation_duration(id, 1).unwrap_or(0);
    if duration > super::ANIMATION_CLOCK_MAX_TIMEOUT_MS {
        return E_INVALIDARG;
    }
    {
        let (mut pending, mut clocks) = coordinator();
        let existing_idx = pending
            .iter()
            .position(|entry| entry.id == id && entry.in_guid == normalized_in);
        if existing_idx.is_none() && pending.len() >= MAX_PENDING_TRANSITIONS {
            return E_INVALIDARG;
        }

        let now = now_qpc();
        if let Some(clock) = clocks.get(&clock_guid) {
            if clock.state == ClockState::Initialized && clock.begin_count == u32::MAX {
                return E_INVALIDARG;
            }
        } else {
            prune_clocks_if_full(&mut clocks, now);
            if clocks.len() >= MAX_ANIMATION_CLOCKS || clocks.try_reserve(1).is_err() {
                return E_OUTOFMEMORY;
            }
        }
        if existing_idx.is_none() && pending.try_reserve(1).is_err() {
            return E_OUTOFMEMORY;
        }
        // Publish after all checks, before committing a begin. A failed
        // copyout must not leave a count that the caller cannot balance.
        if let Some((watch, generation)) = output {
            use crate::kernel32::memory;
            let written = watch.with_live(|| match generation {
                Some(id) => memory::write_guest_io_generation(out_guid.cast(), &clock_guid, id).is_ok(),
                None => memory::allocation_generation(out_guid as usize).is_none()
                    && memory::write_guest_io_bytes(out_guid.cast(), &clock_guid).is_ok(),
            });
            if written != Some(true) {
                return E_INVALIDARG;
            }
        }
        let fresh = || AnimationClock::new(STORYBOARD_DEFAULT_TIMEOUT_MS, now);
        let clock = clocks.entry(clock_guid).or_insert_with(fresh);
        if matches!(clock.state, ClockState::Cancelled | ClockState::Finished) {
            *clock = fresh();
        }
        if clock.state == ClockState::Initialized {
            if clock.create_timeout_ms == ANIMATION_CLOCK_INFINITE {
                clock.create_timeout_ms = STORYBOARD_DEFAULT_TIMEOUT_MS;
            }
            clock.begin_count += 1;
            clock.updated_qpc = now;
        }
        tab::begin(clock, now, duration);

        if existing_idx.is_none() {
            pending.push(PendingTransition {
                id,
                in_guid: normalized_in,
                clock_guid,
            });
        }
    }

    S_OK
}

fn end_transition_request_ex(id: i32, composed: bool) -> HRESULT {
    let _saved_err = LastErrorGuard::save();
    if !composed {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if id == -1 {
        return S_OK;
    }

    // Strict lock order: PENDING_TRANSITIONS -> ANIMATION_CLOCKS.
    let (mut pending, mut clocks) = coordinator();
    let Some(idx) = pending.iter().rposition(|entry| entry.id == id) else {
        return S_OK;
    };
    let clock_guid = pending[idx].clock_guid;
    let mut notices = Vec::new();
    if let Some(clock) = clocks.get_mut(&clock_guid) {
        // #140 is asynchronous. The sender only observes delivery.
        tab::collect(clock);
        if clock.end() == S_OK {
            if clock.state == ClockState::Initialized {
                return S_OK;
            }
            notices = tab::schedule(clock);
        }
    }
    retire_clock_locked(&mut pending, &clock_guid);
    drop(clocks);
    drop(pending);
    tab::notify(notices);
    S_OK
}

/// Retail `#138` (`DwmpBeginTransitionRequest`, ordinal-only; `dwmapi.dll` `0xba00`).
/// Tail-forwards to `#148(id, NULL, NULL)`.
pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpBeginTransitionRequest(
    id: i32,
) -> HRESULT {
    DwmpBeginTransitionRequestWithClock(id, null(), null_mut())
}

/// Retail `#140` (`DwmpEndTransitionRequest`, ordinal-only; `dwmapi.dll` `0xb8b0`).
/// Asynchronous ALPC `0x4000004a` end notification driving `CAnimationScheduler::OnEndTransitionRequest`.
pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpEndTransitionRequest(id: i32) -> HRESULT {
    end_transition_request_ex(id, composition_enabled())
}

/// Retail `#145` (`DwmpBeginTransitionRequestWithGuid`, ordinal-only; `dwmapi.dll` `0xbed0`).
/// Tail-forwards to `#148(id, in_guid, NULL)`.
pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpBeginTransitionRequestWithGuid(
    id: i32,
    in_guid: *const [u8; 16],
) -> HRESULT {
    DwmpBeginTransitionRequestWithClock(id, in_guid, null_mut())
}

/// Retail `#148` (`DwmpBeginTransitionRequestWithClock`, ordinal-only; `dwmapi.dll` `0xc070`).
/// Synchronous ALPC `0x40000049` request driving `CAnimationScheduler::OnBeginTransitionRequest`.
pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpBeginTransitionRequestWithClock(
    id: i32,
    in_guid: *const [u8; 16],
    out_guid: *mut [u8; 16],
) -> HRESULT {
    begin_transition_request_ex(id, in_guid, out_guid, composition_enabled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, Guid};
    use crate::misc::dcomp::trigger283::{
        trigger_handle_info, E_ACCESSDENIED, IID_IDCompositionAnimationInternal,
        IID_IDCompositionAnimationTrigger, IID_IDCompositionDesktopDevicePartner,
    };
    use crate::misc::dcomp::DCompositionCreateDevice2;
    use crate::misc::dwmapi::dwm132::{
        DwmpBeginAnimationClock, DwmpCreateAnimationClock, DwmpEndAnimationClock,
        DwmpGetAnimationClockTime, DwmpGetAnimationClockToken, DwmpSetAnimationClockTime,
        ERROR_INVALID_STATE_HR, ERROR_NOT_FOUND_HR,
    };
    use crate::types::HANDLE;
    use crate::user32::TEST_SERIAL;
    use std::ffi::c_void;

    struct TransitionResetGuard;

    impl TransitionResetGuard {
        fn new() -> Self {
            Self::clear();
            Self
        }

        fn clear() {
            let mut pending = lock_pending();
            let mut clocks = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
            pending.clear();
            clocks.remove(&TAB_SWITCH_CLOCK_GUID);
        }
    }

    impl Drop for TransitionResetGuard {
        fn drop(&mut self) {
            Self::clear();
        }
    }

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = obj.cast::<*const usize>().read_unaligned();
        let addr = vtbl.add(slot).read_unaligned();
        std::mem::transmute_copy(&addr)
    }

    fn make_guid(tag: u8) -> [u8; 16] {
        [
            0x38, 0x40, 0x45, 0x48, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0,
            0xb0, tag,
        ]
    }

    #[test]
    fn transition_exports_match_retail_win64_signatures() {
        let f138: unsafe extern "win64" fn(i32) -> HRESULT = DwmpBeginTransitionRequest;
        let f140: unsafe extern "win64" fn(i32) -> HRESULT = DwmpEndTransitionRequest;
        let f145: unsafe extern "win64" fn(i32, *const [u8; 16]) -> HRESULT =
            DwmpBeginTransitionRequestWithGuid;
        let f148: unsafe extern "win64" fn(i32, *const [u8; 16], *mut [u8; 16]) -> HRESULT =
            DwmpBeginTransitionRequestWithClock;
        assert_ne!(f138 as usize, 0);
        assert_ne!(f140 as usize, 0);
        assert_ne!(f145 as usize, 0);
        assert_ne!(f148 as usize, 0);
    }

    #[test]
    fn rejects_disabled_composition_unknown_and_disabled_storyboards_and_bad_pointers() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = TransitionResetGuard::new();
        unsafe {
            let sentinel_err = 0x1380_0148u32;
            teb::set_last_error(sentinel_err);

            let mut out_raw = [0x5au8; 20];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<[u8; 16]>();
            let out_snap = out_raw;
            let in_guid = make_guid(1);

            // Composition disabled fails with DWM_E_COMPOSITIONDISABLED before state mutation.
            assert_eq!(
                begin_transition_request_ex(STORYBOARD_TAB_SWITCH, &in_guid, out_ptr, false),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(
                begin_transition_request_ex(0, null(), out_ptr, false),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(
                end_transition_request_ex(STORYBOARD_TAB_SWITCH, false),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(end_transition_request_ex(-1, false), DWM_E_COMPOSITIONDISABLED);
            assert_eq!(out_raw, out_snap);

            // Invalid/low in_guid or out_guid rejected without mutating state.
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(
                    STORYBOARD_TAB_SWITCH,
                    0x100usize as *const [u8; 16],
                    out_ptr,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpBeginTransitionRequestWithGuid(
                    STORYBOARD_TAB_SWITCH,
                    0x100usize as *const [u8; 16],
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(
                    STORYBOARD_TAB_SWITCH,
                    &in_guid,
                    0x100usize as *mut [u8; 16],
                ),
                E_INVALIDARG
            );
            assert_eq!(out_raw, out_snap);

            // Unknown IDs and all disabled window-animation factory IDs honestly return E_INVALIDARG.
            for rejected_id in [
                i32::MIN,
                -1,
                0,
                1,
                2,
                3,
                4,
                5,
                14,
                15,
                16,
                17,
                18,
                19,
                34,
                50,
                56,
                57,
                64,
                66,
                67,
                68,
                69,
                70,
                71,
                72,
                75,
                77,
                78,
                81,
                82,
                83,
                90,
                91,
                92,
                94,
                103,
                105,
                106,
                107,
                110,
                111,
                i32::MAX,
            ] {
                assert_eq!(
                    DwmpBeginTransitionRequestWithClock(rejected_id, &in_guid, out_ptr),
                    E_INVALIDARG,
                    "id={rejected_id}"
                );
                assert_eq!(DwmpBeginTransitionRequest(rejected_id), E_INVALIDARG);
                assert_eq!(
                    DwmpBeginTransitionRequestWithGuid(rejected_id, &in_guid),
                    E_INVALIDARG
                );
                assert_eq!(out_raw, out_snap);
            }

            // Async #140 returns S_OK for -1, unknown, or unmatched IDs without fabricating clocks.
            assert_eq!(DwmpEndTransitionRequest(-1), S_OK);
            assert_eq!(DwmpEndTransitionRequest(0), S_OK);
            assert_eq!(DwmpEndTransitionRequest(110), S_OK);
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);

            assert!(lock_pending().is_empty());
            assert!(ANIMATION_CLOCKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&TAB_SWITCH_CLOCK_GUID)
                .is_none());
            assert_eq!(teb::last_error(), sentinel_err);
        }
    }

    #[test]
    fn id93_drives_real_animation_clock_and_public_consumers_153_and_155() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = TransitionResetGuard::new();
        unsafe {
            let sentinel_err = 0x1380_0093u32;
            teb::set_last_error(sentinel_err);

            let mut in_raw = [0x3cu8; 20];
            let mut out_raw = [0x6eu8; 20];
            let in_ptr = in_raw.as_mut_ptr().add(1).cast::<[u8; 16]>();
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<[u8; 16]>();
            in_ptr.write_unaligned(make_guid(0x93));

            // Begin id=93 via #148 on unaligned buffers -> exact TAB_SWITCH_CLOCK_GUID.
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, in_ptr, out_ptr),
                S_OK
            );
            assert_eq!(out_ptr.read_unaligned(), TAB_SWITCH_CLOCK_GUID);
            assert_eq!((out_raw[0], out_raw[17]), (0x6e, 0x6e));
            assert_eq!(lock_pending().len(), 1);

            // While pending, clock is Initialized: #153 rejects StartTime with ERROR_INVALID_STATE.
            let mut start_time = 0i64;
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time),
                ERROR_INVALID_STATE_HR
            );

            // #155 exports a real DComp CAnimationTrigger handle bound to this clock.
            let mut token: HANDLE = null_mut();
            assert_eq!(DwmpGetAnimationClockToken(&TAB_SWITCH_CLOCK_GUID, &mut token), S_OK);
            assert!(!token.is_null());
            let (trig_id, trig_time_before) = trigger_handle_info(token).expect("clock trigger");
            assert_eq!(trig_time_before, None);

            // Open the exported handle via IDCompositionDesktopDevicePartner::OpenSharedResource
            // and bind it to an animation via IDCompositionAnimationInternal::SetAnimationTrigger.
            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                DCompositionCreateDevice2(
                    null_mut(),
                    &IID_IDCompositionDesktopDevicePartner,
                    &mut dev,
                ),
                S_OK
            );
            type OpenSharedFn =
                unsafe extern "win64" fn(*mut c_void, HANDLE, *const Guid, *mut *mut c_void) -> HRESULT;
            type CreateAnimFn = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
            type SetAnimTrigFn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
            type SetBeginTimeFn = unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT;
            let open_shared: OpenSharedFn = vtbl_fn(dev, 29);
            let create_anim: CreateAnimFn = vtbl_fn(dev, 23);

            let mut trig_com: *mut c_void = null_mut();
            assert_eq!(
                open_shared(dev, token, &IID_IDCompositionAnimationTrigger, &mut trig_com),
                S_OK
            );
            assert!(!trig_com.is_null());

            let mut anim: *mut c_void = null_mut();
            let mut anim_int: *mut c_void = null_mut();
            assert_eq!(create_anim(dev, &mut anim), S_OK);
            assert_eq!(
                com_call_qi(anim, &IID_IDCompositionAnimationInternal, &mut anim_int),
                S_OK
            );
            let set_trig: SetAnimTrigFn = vtbl_fn(anim_int, 9);
            let set_begin: SetBeginTimeFn = vtbl_fn(anim, 4);
            assert_eq!(set_trig(anim_int, trig_com), S_OK);
            assert_eq!(set_begin(anim, 1), E_ACCESSDENIED);

            // No target: #140 abandons the empty storyboard and fires cancellation.
            let t_before = now_qpc();
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            let t_after = now_qpc();

            assert!(lock_pending().is_empty());
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time),
                ERROR_INVALID_STATE_HR
            );
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, &mut start_time),
                S_OK
            );
            assert!(start_time >= t_before && start_time <= t_after);
            assert_eq!(trigger_handle_info(token), Some((trig_id, Some(start_time))));

            // Aliased in_guid == out_guid buffer works cleanly after cancelling the clock.
            assert_eq!(DwmpSetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, null()), ERROR_INVALID_STATE_HR);
            let mut alias_raw = [0x2au8; 20];
            let alias_ptr = alias_raw.as_mut_ptr().add(1).cast::<[u8; 16]>();
            alias_ptr.write_unaligned(make_guid(0xaa));
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, alias_ptr, alias_ptr),
                S_OK
            );
            assert_eq!(alias_ptr.read_unaligned(), TAB_SWITCH_CLOCK_GUID);
            assert_eq!((alias_raw[0], alias_raw[17]), (0x2a, 0x2a));
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);

            com_call_release(anim_int);
            com_call_release(anim);
            com_call_release(trig_com);
            com_call_release(dev);
            assert!(crate::handles::close(token));
            assert_eq!(teb::last_error(), sentinel_err);
        }
    }

    #[test]
    fn duplicate_pending_reuse_null_guid_equivalence_and_pending_cap_11() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = TransitionResetGuard::new();
        unsafe {
            let sentinel_err = 0x1380_0145u32;
            teb::set_last_error(sentinel_err);

            // #138(93), #145(93, &GUID_NULL), and #148(93, NULL, &out) all normalize to
            // (93, GUID_NULL) -> single pending entry reused, clock begin_count == 3.
            let mut out = [0u8; 16];
            assert_eq!(DwmpBeginTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpBeginTransitionRequestWithGuid(STORYBOARD_TAB_SWITCH, &GUID_NULL),
                S_OK
            );
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, null(), &mut out),
                S_OK
            );
            assert_eq!(out, TAB_SWITCH_CLOCK_GUID);
            assert_eq!(lock_pending().len(), 1);
            assert_eq!(
                ANIMATION_CLOCKS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&TAB_SWITCH_CLOCK_GUID)
                    .map(|c| c.begin_count),
                Some(3)
            );

            // Only the third End schedules the empty storyboard.
            let mut start_time = 0i64;
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time),
                ERROR_INVALID_STATE_HR
            );
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time),
                ERROR_INVALID_STATE_HR
            );
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, &mut start_time),
                S_OK
            );
            assert!(lock_pending().is_empty());

            // Reset the cancelled clock and test the 11-entry pending storyboard cap.
            for i in 1..=MAX_PENDING_TRANSITIONS {
                let g = make_guid(i as u8);
                assert_eq!(
                    DwmpBeginTransitionRequestWithGuid(STORYBOARD_TAB_SWITCH, &g),
                    S_OK
                );
            }
            assert_eq!(lock_pending().len(), MAX_PENDING_TRANSITIONS);

            // 12th distinct in_guid fails with E_INVALIDARG without touching out_guid or begin_count.
            let g12 = make_guid(12);
            let mut out_guard = [0x99u8; 16];
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, &g12, &mut out_guard),
                E_INVALIDARG
            );
            assert_eq!(out_guard, [0x99u8; 16]);
            assert_eq!(lock_pending().len(), MAX_PENDING_TRANSITIONS);
            assert_eq!(
                ANIMATION_CLOCKS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&TAB_SWITCH_CLOCK_GUID)
                    .map(|c| c.begin_count),
                Some(MAX_PENDING_TRANSITIONS as u32)
            );

            // Duplicate of an already-pending (93, g1) at cap STILL reuses it (0x3e6f7 before 0x3e743).
            let g1 = make_guid(1);
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, &g1, &mut out_guard),
                S_OK
            );
            assert_eq!(out_guard, TAB_SWITCH_CLOCK_GUID);
            assert_eq!(lock_pending().len(), MAX_PENDING_TRANSITIONS);
            assert_eq!(
                ANIMATION_CLOCKS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&TAB_SWITCH_CLOCK_GUID)
                    .map(|c| c.begin_count),
                Some(MAX_PENDING_TRANSITIONS as u32 + 1)
            );

            // 11 Ends leave begin_count == 1; the 12th retires all 11 pending entries.
            for _ in 0..MAX_PENDING_TRANSITIONS {
                assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            }
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time),
                ERROR_INVALID_STATE_HR
            );
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, &mut start_time),
                S_OK
            );
            assert!(lock_pending().is_empty());
            assert_eq!(teb::last_error(), sentinel_err);
        }
    }

    #[test]
    fn integrates_with_public_clock_150_to_154_and_bounded_clock_table_oom() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = TransitionResetGuard::new();
        unsafe {
            let sentinel_err = 0x1380_0150u32;
            teb::set_last_error(sentinel_err);

            // 1. Pre-created #150 + #151 shares refcount with #148/#140 and #152 retires pending.
            assert_eq!(DwmpCreateAnimationClock(&TAB_SWITCH_CLOCK_GUID, 500), S_OK);
            assert_eq!(DwmpBeginAnimationClock(&TAB_SWITCH_CLOCK_GUID, 300), S_OK);
            let mut out = [0u8; 16];
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, null(), &mut out),
                S_OK
            );
            assert_eq!(out, TAB_SWITCH_CLOCK_GUID);
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            let mut start_time = 0i64;
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time),
                ERROR_INVALID_STATE_HR
            );
            assert_eq!(DwmpEndAnimationClock(&TAB_SWITCH_CLOCK_GUID), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, &mut start_time),
                S_OK
            );
            assert!(lock_pending().is_empty());

            // 2. Starting #148 while clock is already Started succeeds without altering StartTime,
            //    and #140 retires the pending entry cleanly (0x5b823 / 0x7ddbc).
            assert_eq!(DwmpCreateAnimationClock(&TAB_SWITCH_CLOCK_GUID, 500), S_OK);
            assert_eq!(DwmpSetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, null()), S_OK);
            assert_eq!(DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_time), S_OK);
            let orig_start = start_time;
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, null(), &mut out),
                S_OK
            );
            assert_eq!(out, TAB_SWITCH_CLOCK_GUID);
            assert_eq!(lock_pending().len(), 1);
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert!(lock_pending().is_empty());
            let mut start_after = 0i64;
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_after),
                S_OK
            );
            assert_eq!(start_after, orig_start);

            // 3. #154 Cancel retires pending transitions; subsequent #148 resets the Cancelled clock.
            assert_eq!(DwmpSetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, null()), S_OK);
            assert_eq!(DwmpBeginTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(lock_pending().len(), 1);
            assert_eq!(DwmpSetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, null()), S_OK);
            assert!(lock_pending().is_empty());
            assert_eq!(DwmpBeginTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(lock_pending().len(), 1);
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, &mut start_after),
                S_OK
            );
            assert!(lock_pending().is_empty());

            // 4. Pre-created INFINITE clock transitions to finite 200 ms timeout on #148,
            //    so #140 schedules and abandons at refcount 0.
            assert_eq!(
                DwmpCreateAnimationClock(&TAB_SWITCH_CLOCK_GUID, ANIMATION_CLOCK_INFINITE),
                S_OK
            );
            assert_eq!(DwmpBeginTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(DwmpEndTransitionRequest(STORYBOARD_TAB_SWITCH), S_OK);
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 1, &mut start_after),
                S_OK
            );

            // 5. Bounded clock table OOM: full active clock map rejects #148 with E_OUTOFMEMORY
            //    without leaving an orphaned pending entry or writing out_guid.
            struct FillerGuard(Vec<[u8; 16]>);
            impl Drop for FillerGuard {
                fn drop(&mut self) {
                    let mut clocks = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
                    for key in &self.0 {
                        clocks.remove(key);
                    }
                }
            }
            TransitionResetGuard::clear();
            let mut filler = FillerGuard(Vec::with_capacity(MAX_ANIMATION_CLOCKS));
            {
                let mut clocks = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
                let now = now_qpc();
                let mut idx = 1u32;
                while clocks.len() < MAX_ANIMATION_CLOCKS {
                    let mut key = [0u8; 16];
                    key[0..4].copy_from_slice(&idx.to_le_bytes());
                    key[15] = 0xfe;
                    idx += 1;
                    if key == TAB_SWITCH_CLOCK_GUID || clocks.contains_key(&key) {
                        continue;
                    }
                    clocks.insert(
                        key,
                        AnimationClock {
                            state: ClockState::Initialized,
                            create_timeout_ms: 500,
                            max_commit_timeout_ms: 0,
                            begin_count: 1,
                            start_time: 0,
                            cancel_time: 0,
                            updated_qpc: now,
                            trigger: None,
                            tab: None,
                        },
                    );
                    filler.0.push(key);
                }
            }
            let mut oom_out = [0x77u8; 16];
            assert_eq!(
                DwmpBeginTransitionRequestWithClock(STORYBOARD_TAB_SWITCH, null(), &mut oom_out),
                E_OUTOFMEMORY
            );
            assert_eq!(oom_out, [0x77u8; 16]);
            assert!(lock_pending().is_empty());
            assert_eq!(
                DwmpGetAnimationClockTime(&TAB_SWITCH_CLOCK_GUID, 0, &mut start_after),
                ERROR_NOT_FOUND_HR
            );

            drop(filler);
            assert_eq!(teb::last_error(), sentinel_err);
        }
    }
}
