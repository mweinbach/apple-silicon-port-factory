//! Verified guest-local `dwmapi.dll` ordinal and composition exports backed by
//! live guest HWND, desktop thumbnail, QPC animation-clock, colorization, and
//! touch-contact state (`#107`, `#142`, `#150`–`#154`, `#156`).
//!
//! # Primary factual ABI & historical ordinal evidence (static read-only binary inspection)
//! Corroborated across retail x64 `dwmapi.dll` builds `10.0.10240.16384`,
//! `10.0.14393.206`, `10.0.17763.1075`, `10.0.19041.746`, and `10.0.26100.863`,
//! retail x64 `uDWM.dll` `10.0.19041.388` (`uDWM.pdb`), retail x64
//! `win32kfull.sys` `10.0.26100.863`, and Wine 12 `dlls/dwmapi/dwmapi.spec`:
//!
//! - `#107` (`DwmpGetGlobalState`, ordinal-only; stable Vista/Win7 through Win11
//!   `dwmapi.dll` `10240` `0x8590`, `19041` `0x12500`, `26100` `0x11b40`, ALPC
//!   `0x40000033` -> `uDWM!CWindowList::GetGlobalState` `0x18009695c`):
//!   `(state: *mut DwmGlobalState) -> HRESULT`, 16-byte record
//!   `{ cb_size: u32, flags: u32, transparency: BOOL, colorization_allowed: BOOL }`.
//!   Requires `cb_size == 16` (`E_INVALIDARG` otherwise). When `flags & 1 != 0`,
//!   writes `transparency = (ColorizationOpaqueBlend == 0)` from live guest
//!   colorization (`super::colorization()`). When `flags & 2 != 0`, writes
//!   `colorization_allowed = !CheckAnyPolicy(2)` from live guest DWM policy
//!   (`DisallowColorizationColorChanges` under `Software\Policies\Microsoft\Windows\DWM`).
//!   Fields whose flag bit is clear remain untouched.
//!
//! - `#142` (`DwmpUpdateDesktopThumbnail`, ordinal-only; stable across `10240`
//!   `0xaa50`, `19041` `0x157e0`, `26100` `0x13a10` ->
//!   `user32!UpdateDefaultDesktopThumbnail` -> `win32kfull!NtUserUpdateDefaultDesktopThumbnail`
//!   `0x1c02a9410` -> ALPC `0x4000004b` -> `uDWM!CWindowList::DesktopThumbnailChange`
//!   `0x180095f90`):
//!   `(hwnd: HWND, destination: *const RECT, source: *const RECT, opacity: u8, flags: DWORD) -> HRESULT`.
//!   Validates readable `destination` and `source` `RECT`s, top-level virtual guest
//!   `hwnd` (or `NULL` no-op matching `win32kfull`/`uDWM`), and that `source`
//!   intersects a live guest monitor (`MonitorFromRect(&src, MONITOR_DEFAULTTONULL)`
//!   as in `uDWM!CDesktopThumbnail::GetPerMonitorDesktopThumbnail` `0x1800b540c`).
//!   `flags & 0x0020_0000` removes the window's desktop thumbnail visual; otherwise
//!   attaches/updates a live Z-ordered guest desktop thumbnail composited during
//!   `compose_client` (`PrintWindow`).
//!
//! - `#150`–`#154` (`DwmpCreateAnimationClock`, `DwmpBeginAnimationClock`,
//!   `DwmpEndAnimationClock`, `DwmpGetAnimationClockTime`,
//!   `DwmpSetAnimationClockTime`; all ordinal-only, stable across `10240`
//!   `0xb790..0xbc30`, `19041` `0x16510..0x16ab0`, `26100` `0x116a0..0x11a90`,
//!   ALPC `0x40000058..0x4000005c` -> `uDWM!CAnimationClockCoordinator` &
//!   `CAnimationClock` `0x180013bec`, `0x18000f7bc`, `0x18000d174`, `0x1800b9604`,
//!   `0x180008164`, `0x1800b8fc0`):
//!   Real QPC-backed (`interrupt_time_100ns` / `QPC_FREQUENCY`) animation clock
//!   coordinator keyed by non-null `GUID` with exact `uDWM` timeout (`0..=10000`
//!   or `INFINITE`), `Begin`/`End` nesting, `SetTime` `±5000 ms` QPC window,
//!   `Reset` on cancelled/infinite clocks, and `ERROR_NOT_FOUND` (`0x80070490`) /
//!   `ERROR_INVALID_STATE` (`0x8007139F`) / `E_INVALIDARG` contracts.
//!
//! - `#156` (`DwmTetherTextContact`, named + ordinal 156; `dwmapi.spec` line 51,
//!   `dwmapi.dll` `10240` `0x9350` and `19041` `0x13990`, ALPC `0x40000071` ->
//!   `uDWM!CContactManager::OnTextTether` `0x18009e73c`):
//!   `(pointer_id: DWORD, enable: BOOL, pt_tether: POINT/*u64*/, flags: DWORD) -> HRESULT`.
//!   Validates live touch contact (`PT_TOUCH == 2`) via `user32::input::GetPointerInfo`,
//!   tracks per-contact anchor state tied to the live target `HWND`, and composites
//!   guest-color tether anchor feedback during `compose_client` (`PrintWindow`).
//!
//! # Documented limits & audited exclusions (32 Wine 12 rows left unresolved)
//! - Recycled / ambiguous historical ordinals conflicting between Vista/Win7
//!   (`dwmapi.spec`), Win10 `10240`, and Win10 `19041`/Win11 `26100` are preserved
//!   unbound: `#115` (`DwmpStartupViaUserInit` vs `DllGetClassObject`),
//!   `#118` (`DwmpGetAssessment` vs `DwmDetachMilContent`),
//!   `#119` (`DwmpGetAssessmentUsage` vs `DwmEnableBlurBehindWindow`),
//!   `#120` (`DwmpSetAssessmentUsage` vs `DwmEnableMMCSS`),
//!   `#121` (`DwmpIsSessionDWM` vs `DwmExtendFrameIntoClientArea`),
//!   `#125` (`DwmpDxBindSwapChain` vs `DwmGetCompositionTimingInfo`),
//!   `#126` (`DwmpDxUnbindSwapChain` vs `DwmGetGraphicsStreamClient`),
//!   `#129` (`DwmpDxgiDisableRedirection` vs `DwmGetGraphicsStreamTransformHint`),
//!   `#130` (`DwmpDxgiEnableRedirection` vs `DwmGetTransportAttributes`),
//!   `#133` (`DwmpDxUpdateWindowRedirectionBltSurface` vs `DwmGetUnmetTabRequirements`),
//!   `#134` (`DwmpDxSetContentHostingInformation` vs `DwmGetWindowAttribute`).
//! - Retired ICF no-ops and failure-only stubs are excluded:
//!   `#103` (`DwmpRestartComposition`, ETW-only `S_OK` in `10240`/`19041`, ICF `S_OK` in `26100`),
//!   `#104` (`DwmpSetColorizationColor`, ICF `E_NOTIMPL`),
//!   `#105` (`DwmpStartOrStopFlip3D`, ICF `S_OK`),
//!   `#108` (`DwmpEnableRedirection`, ICF `E_NOTIMPL`),
//!   `#109`/`#110`/`#112` (`DwmpOpen/Close/SetGraphicsStream*`, ICF `DWM_E_COMPOSITIONDISABLED`),
//!   `#143` (`DwmpEnableDDASupport`, ICF `S_OK` in `19041`/`26100`).
//! - Rows without a live guest consumer or required backend are excluded:
//!   - `#135` (`DwmpRenderFlick`): one-way desktop-root `CFlickVisual` trigger with
//!     no `HWND` or query/stop surface.
//!   - `#138`/`#139`/`#140`/`#141`/`#144`/`#145`/`#148` (DWM shell transitions):
//!     depend on out-of-process `uDWM!CAnimationScheduler` storyboards and missing
//!     `NtUserSetWindowCompositionTransition` kernel state.
//!   - `#155` (`DwmpGetAnimationClockToken`): requires DirectComposition
//!     `IDCompositionDevice::CreateSharedResource` (`_GUID_64217f82_b1ca_430c_8a88_6cedec74c860`)
//!     + `OpenSharedResourceHandle` + `NtDCompositionCommitSynchronizationObject`.
//!   - `#157`/`#158` (`DwmpRegister/UnregisterSwapchainRenderTarget`): depend on
//!     unimplemented `NtDCompositionDuplicateSwapchainHandleToDwm`.
//!   - `#159` (`DwmpUpdateAccentBlurRect`): modifies `uDWM!CAccent` clip geometry,
//!     which has no live producer because `SetWindowCompositionAttribute` rejects
//!     `WCA_ACCENT_POLICY` (selector 19) as unsupported.
//!   - `#161` (`DwmpSetImmersiveIconicNotifyWindow`): stores `m_hwndNotify` solely
//!     for UWP/Immersive `CImmersiveIconicBitmapRegistry::_RegisterIconicRepresentation`,
//!     which has no live consumer in the desktop runtime.

use super::{
    cloaked, colorization, composition_enabled, live_window, record, setting, thumbnail,
    DWMWA_EXCLUDED_FROM_PEEK, DWM_E_COMPOSITIONDISABLED, E_HANDLE,
};
use crate::advapi32 as reg;
use crate::kernel32::time::{interrupt_time_100ns, QPC_FREQUENCY};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, FALSE, HANDLE, HRESULT, HWND, S_OK,
};
use crate::user32::{input, misc, monitor, window, ws, RECT};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, Weak};

const ERROR_NOT_FOUND_HR: HRESULT = 0x8007_0490u32 as HRESULT;
const ERROR_INVALID_STATE_HR: HRESULT = 0x8007_139Fu32 as HRESULT;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_DWORD: u32 = 4;

const DWM_GLOBAL_STATE_SIZE: u32 = 16;
const DWM_GLOBAL_STATE_TRANSPARENCY: u32 = 0x0000_0001;
const DWM_GLOBAL_STATE_COLORIZATION_POLICY: u32 = 0x0000_0002;

const DWM_DESKTOP_THUMBNAIL_REMOVE: DWORD = 0x0020_0000;
const MONITOR_DEFAULTTONULL: u32 = 0;

const ANIMATION_CLOCK_MAX_TIMEOUT_MS: u32 = 10_000;
const ANIMATION_CLOCK_INFINITE: u32 = u32::MAX;
const ANIMATION_CLOCK_SET_WINDOW_MS: i64 = 5_000;
const ANIMATION_CLOCK_TIME_START: u32 = 0;
const ANIMATION_CLOCK_TIME_CANCEL: u32 = 1;

const PT_TOUCH: u32 = 2;
const POINTER_NEW: u32 = 1;
const POINTER_CONTACT: u32 = 4;
const POINTER_CANCELLED: u32 = 0x8000;
const POINTER_UP: u32 = 0x4_0000;

const MAX_DESKTOP_THUMBS: usize = 4096;
const MAX_ANIMATION_CLOCKS: usize = 1024;
const MAX_TEXT_TETHERS: usize = 256;

#[repr(C)]
#[derive(Clone, Copy)]
struct DwmGlobalState {
    cb_size: u32,
    flags: u32,
    transparency: BOOL,
    colorization_allowed: BOOL,
}
const _: () = assert!(std::mem::size_of::<DwmGlobalState>() == DWM_GLOBAL_STATE_SIZE as usize);

#[derive(Clone)]
struct DesktopThumb {
    owner: Weak<window::Window>,
    destination: RECT,
    source: RECT,
    opacity: u8,
    flags: DWORD,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClockState {
    Initialized = 1,
    Started = 2,
    Cancelled = 5,
}

#[derive(Clone, Copy)]
struct AnimationClock {
    state: ClockState,
    create_timeout_ms: u32,
    max_commit_timeout_ms: u32,
    begin_count: u32,
    start_time: i64,
    cancel_time: i64,
    updated_qpc: i64,
}

#[derive(Clone)]
struct TextTether {
    owner: Weak<window::Window>,
    target: usize,
    source: usize,
    frame: u32,
    anchor_x: i32,
    anchor_y: i32,
    flags: DWORD,
}

#[derive(Clone, Copy)]
struct TouchSample {
    frame: u32,
    flags: u32,
    source: usize,
    target: usize,
}

static DESKTOP_THUMBS: LazyLock<Mutex<HashMap<usize, DesktopThumb>>> =
    LazyLock::new(Default::default);
static ANIMATION_CLOCKS: LazyLock<Mutex<HashMap<[u8; 16], AnimationClock>>> =
    LazyLock::new(Default::default);
static TEXT_TETHERS: LazyLock<Mutex<HashMap<u32, TextTether>>> = LazyLock::new(Default::default);

pub(super) fn forget_window(hwnd: usize) {
    DESKTOP_THUMBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
    TEXT_TETHERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, tether| tether.target != hwnd);
}

fn hresult_from_win32(error: u32) -> HRESULT {
    if error == 0 {
        S_OK
    } else if (error as i32) < 0 {
        error as HRESULT
    } else {
        (0x8007_0000u32 | (error & 0xffff)) as HRESULT
    }
}

unsafe fn policy_dword_nonzero(root: HANDLE, subkey: &str, value_name: &str) -> bool {
    let mut key = null_mut();
    let sub = to_wide_z(subkey);
    if reg::RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut key) != 0 || key.is_null() {
        return false;
    }
    let mut value = 0u32;
    let mut ty = 0u32;
    let mut bytes = 4u32;
    let name = to_wide_z(value_name);
    let ok = reg::RegQueryValueExW(
        key,
        name.as_ptr(),
        null_mut(),
        &mut ty,
        std::ptr::addr_of_mut!(value).cast(),
        &mut bytes,
    ) == 0
        && ty == REG_DWORD
        && bytes == 4
        && value != 0;
    reg::RegCloseKey(key);
    ok
}

unsafe fn colorization_policy_disallowed() -> bool {
    const POLICY_PATH: &str = r"Software\Policies\Microsoft\Windows\DWM";
    const POLICY_VALUE: &str = "DisallowColorizationColorChanges";
    policy_dword_nonzero(HKEY_LOCAL_MACHINE, POLICY_PATH, POLICY_VALUE)
        || policy_dword_nonzero(HKEY_CURRENT_USER, POLICY_PATH, POLICY_VALUE)
}

/// Retail `#107` (`DwmpGetGlobalState`, ordinal-only).
/// Queries live guest transparency (`!ColorizationOpaqueBlend`) and colorization
/// change policy without modifying fields whose selector bit is clear.
pub(super) unsafe extern "win64" fn DwmpGetGlobalState(state: *mut u8) -> HRESULT {
    let ptr = state.cast::<DwmGlobalState>();
    if !record::valid(ptr, true) {
        return E_INVALIDARG;
    }
    let Ok(mut info) = record::input(ptr) else {
        return E_INVALIDARG;
    };
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if info.cb_size != DWM_GLOBAL_STATE_SIZE {
        return E_INVALIDARG;
    }
    let saved_err = teb::last_error();
    if info.flags & DWM_GLOBAL_STATE_TRANSPARENCY != 0 {
        let values = colorization();
        info.transparency = BOOL::from(values[6] == 0);
    }
    if info.flags & DWM_GLOBAL_STATE_COLORIZATION_POLICY != 0 {
        info.colorization_allowed = BOOL::from(!colorization_policy_disallowed());
    }
    teb::set_last_error(saved_err);
    record::output(ptr, info).map_or_else(|hr| hr, |()| S_OK)
}

fn map_axis(value: i32, src_origin: i32, src_span: i32, dst_origin: i32, dst_span: i32) -> Option<i32> {
    if src_span <= 0 || dst_span <= 0 {
        return None;
    }
    let delta = i64::from(value).checked_sub(i64::from(src_origin))?;
    let scaled = delta.checked_mul(i64::from(dst_span))? / i64::from(src_span);
    i32::try_from(i64::from(dst_origin).checked_add(scaled)?).ok()
}

/// Retail `#142` (`DwmpUpdateDesktopThumbnail`, ordinal-only).
/// Attaches, updates, or removes a live guest desktop thumbnail visual on a
/// top-level virtual guest window.
pub(super) unsafe extern "win64" fn DwmpUpdateDesktopThumbnail(
    hwnd: HWND,
    destination: *const RECT,
    source: *const RECT,
    opacity: u8,
    flags: DWORD,
) -> HRESULT {
    let saved_err = teb::last_error();
    let hr = update_desktop_thumbnail(hwnd, destination, source, opacity, flags);
    teb::set_last_error(saved_err);
    hr
}

unsafe fn update_desktop_thumbnail(
    hwnd: HWND,
    destination: *const RECT,
    source: *const RECT,
    opacity: u8,
    flags: DWORD,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Ok(dst) = record::input(destination) else {
        return E_INVALIDARG;
    };
    let Ok(src) = record::input(source) else {
        return E_INVALIDARG;
    };
    if hwnd.is_null() {
        if !thumbnail::valid_region(src) || monitor::MonitorFromRect(&src, MONITOR_DEFAULTTONULL) == 0
        {
            return E_INVALIDARG;
        }
        return S_OK;
    }
    if hwnd as usize == window::DESKTOP_HWND {
        return E_HANDLE;
    }
    let Some(win) = live_window(hwnd) else {
        return E_HANDLE;
    };
    let (is_child, is_native) = {
        let data = win.data();
        (data.style & ws::CHILD != 0, data.native)
    };
    if is_child {
        return E_HANDLE;
    }
    if is_native {
        log::warn!("dwmapi!#142: DwmpUpdateDesktopThumbnail requires a guest GDI surface");
        return E_NOTIMPL;
    }
    if !thumbnail::valid_region(src) || monitor::MonitorFromRect(&src, MONITOR_DEFAULTTONULL) == 0 {
        return E_INVALIDARG;
    }
    if flags & DWM_DESKTOP_THUMBNAIL_REMOVE != 0 {
        DESKTOP_THUMBS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&win.hwnd);
        return S_OK;
    }
    if !thumbnail::valid_region(dst) {
        return E_INVALIDARG;
    }
    let mut map = DESKTOP_THUMBS.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, entry| entry.owner.strong_count() != 0);
    if !map.contains_key(&win.hwnd) && map.len() >= MAX_DESKTOP_THUMBS {
        return E_OUTOFMEMORY;
    }
    map.insert(
        win.hwnd,
        DesktopThumb {
            owner: Arc::downgrade(&win),
            destination: dst,
            source: src,
            opacity,
            flags,
        },
    );
    S_OK
}

unsafe fn compose_desktop_thumbnail(dest: &window::Window, dc: usize) -> bool {
    let entry = {
        let map = DESKTOP_THUMBS.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&dest.hwnd)
            .filter(|item| std::ptr::eq(item.owner.as_ptr(), dest))
            .cloned()
    };
    let Some(thumb) = entry else {
        return true;
    };
    let _ = thumb.flags;
    if thumb.opacity == 0
        || !thumbnail::valid_region(thumb.source)
        || !thumbnail::valid_region(thumb.destination)
    {
        return true;
    }
    let src_w = thumb.source.width();
    let src_h = thumb.source.height();
    let dst_w = thumb.destination.width();
    let dst_h = thumb.destination.height();

    for hwnd in window::top_level_windows().into_iter().rev() {
        if hwnd == dest.hwnd
            || window::IsWindowVisible(hwnd as HWND) == FALSE
            || window::IsIconic(hwnd as HWND) != FALSE
        {
            continue;
        }
        let Some(win) = live_window(hwnd as HWND) else {
            continue;
        };
        if win.data().native
            || cloaked(&win) != 0
            || setting(&win, DWMWA_EXCLUDED_FROM_PEEK).is_some_and(|v| v != 0)
        {
            continue;
        }
        let Some(bounds) = window::window_rect_screen(hwnd) else {
            continue;
        };
        if !thumbnail::valid_region(bounds) {
            continue;
        }
        let left = bounds.left.max(thumb.source.left);
        let top = bounds.top.max(thumb.source.top);
        let right = bounds.right.min(thumb.source.right);
        let bottom = bounds.bottom.min(thumb.source.bottom);
        if left >= right || top >= bottom {
            continue;
        }
        let crop = RECT::new(
            left - bounds.left,
            top - bounds.top,
            right - bounds.left,
            bottom - bounds.top,
        );
        let (Some(dl), Some(dt), Some(dr), Some(db)) = (
            map_axis(left, thumb.source.left, src_w, thumb.destination.left, dst_w),
            map_axis(top, thumb.source.top, src_h, thumb.destination.top, dst_h),
            map_axis(right, thumb.source.left, src_w, thumb.destination.left, dst_w),
            map_axis(bottom, thumb.source.top, src_h, thumb.destination.top, dst_h),
        ) else {
            continue;
        };
        let target = RECT::new(dl, dt, dr, db);
        if !thumbnail::valid_region(target) {
            continue;
        }
        let input_dc = window::GetWindowDC(hwnd as HWND);
        if input_dc == 0 {
            return false;
        }
        let ok = thumbnail::blend(dc, target, input_dc, crop, thumb.opacity, false);
        window::ReleaseDC(hwnd as HWND, input_dc);
        if !ok {
            return false;
        }
    }
    true
}

fn valid_create_timeout(timeout_ms: u32) -> bool {
    timeout_ms <= ANIMATION_CLOCK_MAX_TIMEOUT_MS || timeout_ms == ANIMATION_CLOCK_INFINITE
}

fn now_qpc() -> i64 {
    interrupt_time_100ns() as i64
}

fn elapsed_ms_within_window(target_qpc: i64, current_qpc: i64) -> bool {
    let diff = i128::from(target_qpc) - i128::from(current_qpc);
    let ms = (diff * 1000) / i128::from(QPC_FREQUENCY);
    ms.abs() <= i128::from(ANIMATION_CLOCK_SET_WINDOW_MS)
}

fn prune_clocks_if_full(map: &mut HashMap<[u8; 16], AnimationClock>, now: i64) {
    if map.len() < MAX_ANIMATION_CLOCKS {
        return;
    }
    // Reclaim finished/cancelled entries first (matches _ClearExpiredAnimationClocks).
    map.retain(|_, clock| clock.state != ClockState::Cancelled);
    if map.len() >= MAX_ANIMATION_CLOCKS {
        let stale_ticks = QPC_FREQUENCY.saturating_mul(60);
        map.retain(|_, clock| {
            !(clock.state == ClockState::Started && now.saturating_sub(clock.updated_qpc) >= stale_ticks)
        });
    }
}

/// Retail `#150` (`DwmpCreateAnimationClock`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpCreateAnimationClock(
    id: *const [u8; 16],
    timeout_ms: DWORD,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Ok(guid) = record::input(id) else {
        return E_INVALIDARG;
    };
    if guid == [0u8; 16] || !valid_create_timeout(timeout_ms) {
        return E_INVALIDARG;
    }
    let now = now_qpc();
    let mut map = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = map.get_mut(&guid) {
        // Matches uDWM!CAnimationClock::Reset (0x1800b8fc0):
        // - Cancelled clocks reset cleanly to Initialized.
        // - Initialized INFINITE clocks accept a one-time transition to finite timeout.
        // - All other states reject with ERROR_INVALID_STATE.
        if existing.state == ClockState::Cancelled {
            *existing = AnimationClock {
                state: ClockState::Initialized,
                create_timeout_ms: timeout_ms,
                max_commit_timeout_ms: 0,
                begin_count: 0,
                start_time: 0,
                cancel_time: 0,
                updated_qpc: now,
            };
            return S_OK;
        }
        if existing.state == ClockState::Initialized
            && existing.create_timeout_ms == ANIMATION_CLOCK_INFINITE
            && timeout_ms != ANIMATION_CLOCK_INFINITE
        {
            existing.create_timeout_ms = timeout_ms;
            existing.updated_qpc = now;
            return S_OK;
        }
        return ERROR_INVALID_STATE_HR;
    }
    prune_clocks_if_full(&mut map, now);
    if map.len() >= MAX_ANIMATION_CLOCKS {
        return E_OUTOFMEMORY;
    }
    map.insert(
        guid,
        AnimationClock {
            state: ClockState::Initialized,
            create_timeout_ms: timeout_ms,
            max_commit_timeout_ms: 0,
            begin_count: 0,
            start_time: 0,
            cancel_time: 0,
            updated_qpc: now,
        },
    );
    S_OK
}

/// Retail `#151` (`DwmpBeginAnimationClock`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpBeginAnimationClock(
    id: *const [u8; 16],
    timeout_ms: DWORD,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Ok(guid) = record::input(id) else {
        return E_INVALIDARG;
    };
    let mut map = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(clock) = map.get_mut(&guid) else {
        return ERROR_NOT_FOUND_HR;
    };
    if clock.state != ClockState::Initialized {
        return ERROR_INVALID_STATE_HR;
    }
    if timeout_ms > ANIMATION_CLOCK_MAX_TIMEOUT_MS {
        return E_INVALIDARG;
    }
    let Some(next_count) = clock.begin_count.checked_add(1) else {
        return E_INVALIDARG;
    };
    clock.max_commit_timeout_ms = clock.max_commit_timeout_ms.max(timeout_ms);
    clock.begin_count = next_count;
    clock.updated_qpc = now_qpc();
    S_OK
}

/// Retail `#152` (`DwmpEndAnimationClock`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpEndAnimationClock(id: *const [u8; 16]) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Ok(guid) = record::input(id) else {
        return E_INVALIDARG;
    };
    let mut map = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(clock) = map.get_mut(&guid) else {
        return ERROR_NOT_FOUND_HR;
    };
    if clock.state != ClockState::Initialized || clock.begin_count == 0 {
        return ERROR_INVALID_STATE_HR;
    }
    clock.begin_count -= 1;
    let now = now_qpc();
    clock.updated_qpc = now;
    // Matches uDWM!CAnimationClock::End (0x18000d276..0x18000d28f + cold 0x180056a7b):
    // When the last Begin closes, trigger StartTime unless created INFINITE with zero Begin timeout.
    let should_trigger = clock.begin_count == 0
        && (clock.create_timeout_ms != ANIMATION_CLOCK_INFINITE
            || clock.max_commit_timeout_ms > 0);
    if should_trigger {
        clock.start_time = now;
        clock.state = ClockState::Started;
    }
    S_OK
}

/// Retail `#153` (`DwmpGetAnimationClockTime`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpGetAnimationClockTime(
    id: *const [u8; 16],
    which: u32,
    out_time: *mut i64,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if !record::valid(out_time, true) {
        return E_INVALIDARG;
    }
    let Ok(guid) = record::input(id) else {
        return E_INVALIDARG;
    };
    let value = {
        let map = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(clock) = map.get(&guid) else {
            return ERROR_NOT_FOUND_HR;
        };
        match which {
            ANIMATION_CLOCK_TIME_START => {
                if clock.state == ClockState::Started {
                    clock.start_time
                } else {
                    return ERROR_INVALID_STATE_HR;
                }
            }
            ANIMATION_CLOCK_TIME_CANCEL => {
                if clock.state == ClockState::Cancelled {
                    clock.cancel_time
                } else {
                    return ERROR_INVALID_STATE_HR;
                }
            }
            _ => return E_INVALIDARG,
        }
    };
    record::output(out_time, value).map_or_else(|hr| hr, |()| S_OK)
}

/// Retail `#154` (`DwmpSetAnimationClockTime`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpSetAnimationClockTime(
    id: *const [u8; 16],
    which: u32,
    time_opt: *const i64,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Ok(guid) = record::input(id) else {
        return E_INVALIDARG;
    };
    let provided = if time_opt.is_null() {
        None
    } else {
        let Ok(t) = record::input(time_opt) else {
            return E_INVALIDARG;
        };
        Some(t)
    };
    let now = now_qpc();
    let mut map = ANIMATION_CLOCKS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(clock) = map.get_mut(&guid) else {
        return ERROR_NOT_FOUND_HR;
    };
    if let Some(t) = provided {
        if !elapsed_ms_within_window(t, now) {
            return E_INVALIDARG;
        }
    }
    let resolved = match provided {
        Some(t) if t != 0 => t,
        _ => now,
    };
    match which {
        ANIMATION_CLOCK_TIME_START => {
            if clock.state != ClockState::Initialized {
                return ERROR_INVALID_STATE_HR;
            }
            clock.start_time = resolved;
            clock.state = ClockState::Started;
            clock.updated_qpc = now;
            S_OK
        }
        ANIMATION_CLOCK_TIME_CANCEL => {
            if !matches!(clock.state, ClockState::Initialized | ClockState::Started) {
                return ERROR_INVALID_STATE_HR;
            }
            clock.cancel_time = resolved;
            clock.state = ClockState::Cancelled;
            clock.updated_qpc = now;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

unsafe fn query_touch_sample(pointer_id: DWORD) -> Result<TouchSample, HRESULT> {
    let saved_err = teb::last_error();
    let mut data = [0u32; 24];
    let ok = input::GetPointerInfo(pointer_id, data.as_mut_ptr().cast());
    let err = teb::last_error();
    teb::set_last_error(saved_err);
    if ok == FALSE {
        return Err(if err == 0 {
            E_INVALIDARG
        } else {
            hresult_from_win32(err)
        });
    }
    if data[0] != PT_TOUCH || data[1] != pointer_id {
        return Err(E_INVALIDARG);
    }
    let flags = data[3];
    if flags & POINTER_CANCELLED != 0 || flags & POINTER_UP != 0 || flags & POINTER_CONTACT == 0 {
        return Err(E_INVALIDARG);
    }
    let handle = |i: usize| data[i] as usize | ((data[i + 1] as usize) << 32);
    Ok(TouchSample {
        frame: data[2],
        flags,
        source: handle(4),
        target: handle(6),
    })
}

/// Retail `#156` (`DwmTetherTextContact`, named + ordinal 156, Win10 19041 ABI).
/// Anchors or releases a text-selection touch tether for a live `PT_TOUCH`
/// pointer contact on its target guest window.
pub unsafe extern "win64" fn DwmTetherTextContact(
    pointer_id: DWORD,
    enable: BOOL,
    pt_tether: u64,
    flags: DWORD,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let sample = match query_touch_sample(pointer_id) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(win) = live_window(sample.target as HWND) else {
        return E_INVALIDARG;
    };
    let anchor_x = pt_tether as u32 as i32;
    let anchor_y = (pt_tether >> 32) as u32 as i32;
    let mut map = TEXT_TETHERS.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, entry| entry.owner.strong_count() != 0);
    if enable == FALSE {
        map.remove(&pointer_id);
        return S_OK;
    }
    if !map.contains_key(&pointer_id) && map.len() >= MAX_TEXT_TETHERS {
        return E_OUTOFMEMORY;
    }
    map.insert(
        pointer_id,
        TextTether {
            owner: Arc::downgrade(&win),
            target: sample.target,
            source: sample.source,
            frame: sample.frame,
            anchor_x,
            anchor_y,
            flags,
        },
    );
    S_OK
}

unsafe fn draw_tether_anchor(dc: usize, hwnd: usize, anchor_x: i32, anchor_y: i32) -> bool {
    let Some(origin) = window::client_origin_screen(hwnd) else {
        return true;
    };
    let Some((width, height)) = window::client_size(hwnd) else {
        return true;
    };
    const RADIUS: i32 = 4;
    let cx = anchor_x.saturating_sub(origin.x);
    let cy = anchor_y.saturating_sub(origin.y);
    if cx < -RADIUS
        || cy < -RADIUS
        || cx >= width.saturating_add(RADIUS)
        || cy >= height.saturating_add(RADIUS)
    {
        return true;
    }
    let rect = RECT::new(
        cx - RADIUS,
        cy - RADIUS,
        cx.saturating_add(RADIUS + 1),
        cy.saturating_add(RADIUS + 1),
    );
    let [r, g, b, _] = misc::GetSysColor(13).to_le_bytes();
    let extent = 2 * RADIUS + 1;
    let mut pixels = Vec::with_capacity((extent * extent * 4) as usize);
    for dy in -RADIUS..=RADIUS {
        for dx in -RADIUS..=RADIUS {
            let manhattan = dx.abs() + dy.abs();
            let alpha = if manhattan > RADIUS {
                0u8
            } else if manhattan >= RADIUS - 1 {
                232u8
            } else {
                192u8
            };
            let premul = |ch: u8| ((u32::from(ch) * u32::from(alpha) + 127) / 255) as u8;
            pixels.extend_from_slice(&[premul(b), premul(g), premul(r), alpha]);
        }
    }
    thumbnail::draw_bgra(dc, rect, extent, extent, Arc::new(pixels), 255)
}

unsafe fn compose_text_tethers(dest: &window::Window, dc: usize) -> bool {
    let items = {
        let map = TEXT_TETHERS.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(_, tether)| std::ptr::eq(tether.owner.as_ptr(), dest))
            .map(|(&id, tether)| (id, tether.clone()))
            .collect::<Vec<_>>()
    };
    let mut expired = Vec::new();
    let mut ok = true;
    for (id, tether) in items {
        let _ = tether.flags;
        let active = match query_touch_sample(id) {
            Ok(now) => {
                now.target == tether.target
                    && now.source == tether.source
                    && (now.frame == tether.frame || now.flags & POINTER_NEW == 0)
            }
            Err(_) => false,
        };
        if !active {
            expired.push(id);
            continue;
        }
        if !draw_tether_anchor(dc, dest.hwnd, tether.anchor_x, tether.anchor_y) {
            ok = false;
            break;
        }
    }
    if !expired.is_empty() {
        let mut map = TEXT_TETHERS.lock().unwrap_or_else(|e| e.into_inner());
        for id in expired {
            map.remove(&id);
        }
    }
    ok
}

/// Composites live guest desktop thumbnails (`#142`) and active text-contact
/// tethers (`#156`) into `dest` during `dwmapi::compose_client` (`PrintWindow`).
pub(super) unsafe fn compose(w: &window::Window, dc: usize) -> bool {
    compose_desktop_thumbnail(w, dc) && compose_text_tethers(w, dc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dwmapi::{
        compose_client, DwmSetWindowAttribute, DwmpGetColorizationParameters,
        DwmpSetColorizationParameters, COLOR_OVERRIDE, DWMWA_CLOAK,
    };
    use crate::misc::gdi32 as gdi;
    use crate::types::TRUE;
    use crate::user32::{message, MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};

    struct TestWindow(HWND);

    impl TestWindow {
        fn new(rect: RECT) -> Self {
            // Both desktop capture and touch hit-testing enumerate top-level
            // z-order. A virtual dialog is deliberately absent from that list.
            use crate::user32::class;
            let name = crate::strings::to_wide_z("Dwm132Test");
            let h = unsafe {
                if class::find(&class::ClassName::Name("Dwm132Test".into())).is_none() {
                    let mut wc: class::WNDCLASS = std::mem::zeroed();
                    wc.class_name = name.as_ptr() as usize;
                    wc.wndproc = WNDPROC_HANDLE_DEF_WINDOW_W;
                    assert_ne!(class::RegisterClassW(&wc), 0);
                }
                window::CreateWindowExW(
                    0, name.as_ptr(), std::ptr::null(), ws::POPUP | ws::VISIBLE,
                    rect.left, rect.top, rect.width(), rect.height(),
                    null_mut(), 0, null_mut(), null_mut(),
                ) as usize
            };
            assert_ne!(h, 0);
            let win = window::get(h).unwrap();
            {
                let mut data = win.data();
                data.style = ws::POPUP | ws::VISIBLE;
                data.visible = true;
                data.minimized = false;
                data.native = false;
                data.rect = rect;
                data.client = rect;
            }
            Self(h as HWND)
        }

        fn object(&self) -> Arc<window::Window> {
            window::get(self.0 as usize).unwrap()
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    unsafe fn make_dib32(width: i32, height: i32, fill: u32) -> (usize, *mut u32) {
        let mut info = [0u32; 10];
        info[..4].copy_from_slice(&[40, width as u32, (-height) as u32, 0x0020_0001]);
        let mut bits = null_mut();
        let bitmap = gdi::CreateDIBSection(0, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
        assert!(bitmap != 0 && !bits.is_null());
        for i in 0..(width * height) as usize {
            bits.cast::<u32>().add(i).write_unaligned(fill);
        }
        (bitmap, bits.cast())
    }

    fn pack_point(x: i32, y: i32) -> u64 {
        (x as u32 as u64) | ((y as u32 as u64) << 32)
    }

    #[test]
    fn dwm132_exports_resolve_with_exact_ordinal_and_name_visibility() {
        let global_state: unsafe extern "win64" fn(*mut u8) -> HRESULT = DwmpGetGlobalState;
        let desktop_thumb: unsafe extern "win64" fn(HWND, *const RECT, *const RECT, u8, DWORD) -> HRESULT =
            DwmpUpdateDesktopThumbnail;
        let create_clk: unsafe extern "win64" fn(*const [u8; 16], DWORD) -> HRESULT =
            DwmpCreateAnimationClock;
        let begin_clk: unsafe extern "win64" fn(*const [u8; 16], DWORD) -> HRESULT =
            DwmpBeginAnimationClock;
        let end_clk: unsafe extern "win64" fn(*const [u8; 16]) -> HRESULT = DwmpEndAnimationClock;
        let get_clk: unsafe extern "win64" fn(*const [u8; 16], u32, *mut i64) -> HRESULT =
            DwmpGetAnimationClockTime;
        let set_clk: unsafe extern "win64" fn(*const [u8; 16], u32, *const i64) -> HRESULT =
            DwmpSetAnimationClockTime;
        let tether: unsafe extern "win64" fn(DWORD, BOOL, u64, DWORD) -> HRESULT =
            DwmTetherTextContact;

        for (ord, private_name, ptr) in [
            (107u16, "DwmpGetGlobalState", global_state as *const ()),
            (142u16, "DwmpUpdateDesktopThumbnail", desktop_thumb as *const ()),
            (150u16, "DwmpCreateAnimationClock", create_clk as *const ()),
            (151u16, "DwmpBeginAnimationClock", begin_clk as *const ()),
            (152u16, "DwmpEndAnimationClock", end_clk as *const ()),
            (153u16, "DwmpGetAnimationClockTime", get_clk as *const ()),
            (154u16, "DwmpSetAnimationClockTime", set_clk as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("dwmapi.dll", ord), Some(ptr), "#{ord}");
            assert_eq!(crate::lookup("dwmapi.dll", private_name), None, "{private_name}");
            assert_eq!(crate::lookup("dwmapi.dll", &format!("#{ord}")), None);
        }

        assert_eq!(
            crate::lookup("dwmapi.dll", "DwmTetherTextContact"),
            Some(tether as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("dwmapi.dll", 156),
            Some(tether as *const ())
        );
    }

    #[test]
    fn ord107_global_state_tracks_live_colorization_and_policy_on_unaligned_buffers() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let prev_override = *COLOR_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner());
            let mut raw = [0x5au8; 20];
            let p = raw.as_mut_ptr().add(1);
            let sentinel_err = 0x1320_0107u32;
            teb::set_last_error(sentinel_err);

            // Null / low pointer / wrong cbSize -> E_INVALIDARG without touching buffer.
            assert_eq!(DwmpGetGlobalState(null_mut()), E_INVALIDARG);
            assert_eq!(DwmpGetGlobalState(0x100usize as *mut u8), E_INVALIDARG);
            for bad_size in [0u32, 4, 15, 17, u32::MAX] {
                p.cast::<DwmGlobalState>().write_unaligned(DwmGlobalState {
                    cb_size: bad_size,
                    flags: 3,
                    transparency: 0x77,
                    colorization_allowed: 0x88,
                });
                let snap = raw;
                assert_eq!(DwmpGetGlobalState(p), E_INVALIDARG);
                assert_eq!(raw, snap);
            }
            assert_eq!(teb::last_error(), sentinel_err);

            // Toggle opaque blend via #131 and observe live #107 transparency state.
            let mut saved_params = [0u32; 7];
            assert_eq!(DwmpGetColorizationParameters(&mut saved_params), S_OK);

            let transparent = [0x8011_2233u32, 0x8011_2233, 50, 0, 0, 0, 0];
            assert_eq!(DwmpSetColorizationParameters(&transparent, FALSE), S_OK);
            p.cast::<DwmGlobalState>().write_unaligned(DwmGlobalState {
                cb_size: DWM_GLOBAL_STATE_SIZE,
                flags: DWM_GLOBAL_STATE_TRANSPARENCY,
                transparency: 0x55,
                colorization_allowed: 0x66,
            });
            assert_eq!(DwmpGetGlobalState(p), S_OK);
            let out1 = p.cast::<DwmGlobalState>().read_unaligned();
            assert_eq!((out1.transparency, out1.colorization_allowed), (TRUE, 0x66));
            assert_eq!((raw[0], raw[17]), (0x5a, 0x5a));

            let opaque = [0xff11_2233u32, 0xff11_2233, 50, 0, 0, 0, 1];
            assert_eq!(DwmpSetColorizationParameters(&opaque, FALSE), S_OK);
            p.cast::<DwmGlobalState>().write_unaligned(DwmGlobalState {
                cb_size: DWM_GLOBAL_STATE_SIZE,
                flags: DWM_GLOBAL_STATE_TRANSPARENCY | DWM_GLOBAL_STATE_COLORIZATION_POLICY,
                transparency: 0x55,
                colorization_allowed: 0x66,
            });
            assert_eq!(DwmpGetGlobalState(p), S_OK);
            let out2 = p.cast::<DwmGlobalState>().read_unaligned();
            assert_eq!((out2.transparency, out2.colorization_allowed), (FALSE, TRUE));

            // Flag 0 preserves both output fields untouched.
            p.cast::<DwmGlobalState>().write_unaligned(DwmGlobalState {
                cb_size: DWM_GLOBAL_STATE_SIZE,
                flags: 0,
                transparency: 0x11,
                colorization_allowed: 0x22,
            });
            assert_eq!(DwmpGetGlobalState(p), S_OK);
            let out3 = p.cast::<DwmGlobalState>().read_unaligned();
            assert_eq!((out3.transparency, out3.colorization_allowed), (0x11, 0x22));

            // Live HKCU DWM policy key flips colorization_allowed to FALSE.
            let sub = to_wide_z(r"Software\Policies\Microsoft\Windows\DWM");
            let val_name = to_wide_z("DisallowColorizationColorChanges");
            let mut key = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x0002_001F,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                0
            );
            let one = 1u32.to_le_bytes();
            assert_eq!(
                reg::RegSetValueExW(key, val_name.as_ptr(), 0, REG_DWORD, one.as_ptr(), 4),
                0
            );
            p.cast::<DwmGlobalState>().write_unaligned(DwmGlobalState {
                cb_size: DWM_GLOBAL_STATE_SIZE,
                flags: DWM_GLOBAL_STATE_COLORIZATION_POLICY,
                transparency: 0x44,
                colorization_allowed: 0x99,
            });
            teb::set_last_error(sentinel_err);
            assert_eq!(DwmpGetGlobalState(p), S_OK);
            assert_eq!(teb::last_error(), sentinel_err);
            let out4 = p.cast::<DwmGlobalState>().read_unaligned();
            assert_eq!((out4.transparency, out4.colorization_allowed), (0x44, FALSE));
            assert_eq!(reg::RegDeleteValueW(key, val_name.as_ptr()), 0);
            assert_eq!(reg::RegCloseKey(key), 0);

            *COLOR_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()) = prev_override;
        }
    }

    #[test]
    fn ord142_desktop_thumbnail_validates_inputs_and_composites_live_guest_windows() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dest = TestWindow::new(RECT::new(200, 200, 220, 220));
        let src = TestWindow::new(RECT::new(10, 10, 26, 26));
        let child = TestWindow::new(RECT::new(0, 0, 12, 12));
        {
            let win = child.object();
            let mut d = win.data();
            d.style = ws::CHILD | ws::VISIBLE;
            d.parent = dest.0 as usize;
        }
        unsafe {
            let sentinel_err = 0x1320_0142u32;
            teb::set_last_error(sentinel_err);

            let valid_src = RECT::new(0, 0, 40, 40);
            let valid_dst = RECT::new(0, 0, 20, 20);
            let empty_rc = RECT::new(10, 10, 10, 20);
            let off_monitor = RECT::new(-50000, -50000, -49980, -49980);

            // Negative checks.
            assert_eq!(
                DwmpUpdateDesktopThumbnail(dest.0, std::ptr::null(), &valid_src, 255, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(dest.0, &valid_dst, std::ptr::null(), 255, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(0xdead_beefusize as HWND, &valid_dst, &valid_src, 255, 0),
                E_HANDLE
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(
                    window::DESKTOP_HWND as HWND,
                    &valid_dst,
                    &valid_src,
                    255,
                    0
                ),
                E_HANDLE
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(child.0, &valid_dst, &valid_src, 255, 0),
                E_HANDLE
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(dest.0, &empty_rc, &valid_src, 255, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(dest.0, &valid_dst, &empty_rc, 255, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(dest.0, &valid_dst, &off_monitor, 255, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(null_mut(), &valid_dst, &off_monitor, 255, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpUpdateDesktopThumbnail(null_mut(), &valid_dst, &valid_src, 255, 0),
                S_OK
            );

            // Native window rejected honestly with E_NOTIMPL.
            dest.object().data().native = true;
            assert_eq!(
                DwmpUpdateDesktopThumbnail(dest.0, &valid_dst, &valid_src, 255, 0),
                E_NOTIMPL
            );
            dest.object().data().native = false;

            // Paint a distinct solid color into src's window surface at (10,10)-(26,26).
            let src_dc = window::GetWindowDC(src.0);
            assert_ne!(src_dc, 0);
            let paint = 0x0044_88CCu32; // COLORREF BGR
            for y in 0..16 {
                for x in 0..16 {
                    gdi::SetPixel(src_dc, x, y, paint);
                }
            }
            window::ReleaseDC(src.0, src_dc);

            // Attach desktop thumbnail using unaligned RECT buffers.
            let mut raw = [0x3cu8; 40];
            let p_dst = raw.as_mut_ptr().add(1).cast::<RECT>();
            let p_src = raw.as_mut_ptr().add(19).cast::<RECT>();
            p_dst.write_unaligned(valid_dst);
            p_src.write_unaligned(valid_src);
            teb::set_last_error(sentinel_err);
            assert_eq!(DwmpUpdateDesktopThumbnail(dest.0, p_dst, p_src, 255, 0), S_OK);
            assert_eq!(teb::last_error(), sentinel_err);
            assert_eq!((raw[0], raw[17], raw[18], raw[35]), (0x3c, 0x3c, 0x3c, 0x3c));

            // Source (10..26, 10..26) within (0..40, 0..40) maps to (5..13, 5..13) in (0..20, 0..20).
            let dc = gdi::CreateCompatibleDC(0);
            let (backing, bits) = make_dib32(20, 20, 0xFF00_0000);
            let old = gdi::SelectObject(dc, backing);
            assert!(compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 8, 8), paint);
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0);

            // Cloaking src removes it from the live desktop thumbnail.
            let one = 1u32;
            let zero = 0u32;
            assert_eq!(
                DwmSetWindowAttribute(src.0, DWMWA_CLOAK, std::ptr::addr_of!(one).cast(), 4),
                S_OK
            );
            for i in 0..400usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 8, 8), 0);
            assert_eq!(
                DwmSetWindowAttribute(src.0, DWMWA_CLOAK, std::ptr::addr_of!(zero).cast(), 4),
                S_OK
            );

            // Remove flag (0x0020_0000) detaches the desktop thumbnail visual.
            teb::set_last_error(sentinel_err);
            assert_eq!(
                DwmpUpdateDesktopThumbnail(
                    dest.0,
                    p_dst,
                    p_src,
                    0,
                    DWM_DESKTOP_THUMBNAIL_REMOVE
                ),
                S_OK
            );
            assert_eq!(teb::last_error(), sentinel_err);
            for i in 0..400usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 8, 8), 0);

            // Re-attach and verify DestroyWindow teardown removes the map entry.
            assert_eq!(DwmpUpdateDesktopThumbnail(dest.0, p_dst, p_src, 255, 0), S_OK);
            let raw_dest = dest.0 as usize;
            drop(dest);
            assert!(!DESKTOP_THUMBS.lock().unwrap().contains_key(&raw_dest));

            gdi::SelectObject(dc, old);
            gdi::DeleteObject(backing);
            gdi::DeleteDC(dc);
        }
    }

    #[test]
    fn ord150_to_154_animation_clock_enforces_retail_state_machine_and_qpc_bounds() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let sentinel_err = 0x1320_0150u32;
            teb::set_last_error(sentinel_err);

            let null_guid = [0u8; 16];
            let mut g1_raw = [0x6du8; 20];
            let g1 = g1_raw.as_mut_ptr().add(1).cast::<[u8; 16]>();
            let guid1: [u8; 16] = [
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff, 0x01,
            ];
            g1.write_unaligned(guid1);

            let mut out_raw = [0x4eu8; 12];
            let out_t = out_raw.as_mut_ptr().add(1).cast::<i64>();
            out_t.write_unaligned(0x1122_3344_5566_7788);
            let out_snap = out_raw;

            // Validation failures leave output untouched.
            assert_eq!(DwmpCreateAnimationClock(std::ptr::null(), 100), E_INVALIDARG);
            assert_eq!(DwmpCreateAnimationClock(&null_guid, 100), E_INVALIDARG);
            assert_eq!(DwmpCreateAnimationClock(g1, 10_001), E_INVALIDARG);
            assert_eq!(DwmpCreateAnimationClock(g1, u32::MAX - 1), E_INVALIDARG);
            assert_eq!(DwmpBeginAnimationClock(g1, 100), ERROR_NOT_FOUND_HR);
            assert_eq!(DwmpEndAnimationClock(g1), ERROR_NOT_FOUND_HR);
            assert_eq!(DwmpGetAnimationClockTime(g1, 0, null_mut()), E_INVALIDARG);
            assert_eq!(DwmpGetAnimationClockTime(g1, 0, out_t), ERROR_NOT_FOUND_HR);
            assert_eq!(out_raw, out_snap);

            // Create -> Begin -> Begin -> End (still Initialized) -> End (transitions to Started).
            assert_eq!(DwmpCreateAnimationClock(g1, 500), S_OK);
            assert_eq!(DwmpCreateAnimationClock(g1, 500), ERROR_INVALID_STATE_HR);
            assert_eq!(DwmpEndAnimationClock(g1), ERROR_INVALID_STATE_HR);
            assert_eq!(DwmpBeginAnimationClock(g1, 10_001), E_INVALIDARG);
            assert_eq!(DwmpBeginAnimationClock(g1, 200), S_OK);
            assert_eq!(DwmpBeginAnimationClock(g1, 400), S_OK);
            assert_eq!(DwmpEndAnimationClock(g1), S_OK);
            assert_eq!(DwmpGetAnimationClockTime(g1, 0, out_t), ERROR_INVALID_STATE_HR);
            assert_eq!(out_raw, out_snap);

            let t_before = now_qpc();
            assert_eq!(DwmpEndAnimationClock(g1), S_OK);
            let t_after = now_qpc();

            assert_eq!(DwmpGetAnimationClockTime(g1, 0, out_t), S_OK);
            let start_t = out_t.read_unaligned();
            assert!(start_t >= t_before && start_t <= t_after);
            assert_eq!((out_raw[0], out_raw[9]), (0x4e, 0x4e));
            assert_eq!(DwmpGetAnimationClockTime(g1, 1, out_t), ERROR_INVALID_STATE_HR);
            assert_eq!(DwmpGetAnimationClockTime(g1, 2, out_t), E_INVALIDARG);
            assert_eq!(DwmpBeginAnimationClock(g1, 100), ERROR_INVALID_STATE_HR);

            // SetTime out-of-window (> 5000ms) rejected; valid cancel time transitions to Cancelled.
            let too_far = now_qpc() + QPC_FREQUENCY * 6;
            assert_eq!(DwmpSetAnimationClockTime(g1, 1, &too_far), E_INVALIDARG);
            let cancel_req = now_qpc() + QPC_FREQUENCY / 2;
            assert_eq!(DwmpSetAnimationClockTime(g1, 1, &cancel_req), S_OK);
            assert_eq!(DwmpGetAnimationClockTime(g1, 1, out_t), S_OK);
            assert_eq!(out_t.read_unaligned(), cancel_req);
            assert_eq!(DwmpGetAnimationClockTime(g1, 0, out_t), ERROR_INVALID_STATE_HR);

            // Reset on Cancelled clock succeeds via #150 Create.
            assert_eq!(DwmpCreateAnimationClock(g1, ANIMATION_CLOCK_INFINITE), S_OK);
            // INFINITE with Begin(0) + End stays Initialized (does not auto-trigger).
            assert_eq!(DwmpBeginAnimationClock(g1, 0), S_OK);
            assert_eq!(DwmpEndAnimationClock(g1), S_OK);
            assert_eq!(DwmpGetAnimationClockTime(g1, 0, out_t), ERROR_INVALID_STATE_HR);
            // Updating INFINITE -> finite timeout succeeds via #150 Create.
            assert_eq!(DwmpCreateAnimationClock(g1, 250), S_OK);
            // SetTime(0, NULL) triggers StartTime to live QPC.
            assert_eq!(DwmpSetAnimationClockTime(g1, 0, std::ptr::null()), S_OK);
            assert_eq!(DwmpGetAnimationClockTime(g1, 0, out_t), S_OK);
            assert!(out_t.read_unaligned() >= t_before);
            assert_eq!(DwmpSetAnimationClockTime(g1, 1, std::ptr::null()), S_OK);

            ANIMATION_CLOCKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&guid1);
            assert_eq!(teb::last_error(), sentinel_err);
        }
    }

    #[test]
    fn ord156_tether_text_contact_validates_live_touch_and_composites_anchor() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let win = TestWindow::new(RECT::new(20, 20, 120, 100));
        unsafe {
            let sentinel_err = 0x1320_0156u32;
            teb::set_last_error(sentinel_err);

            // Unknown/invalid pointer IDs rejected while preserving LastError.
            assert!(DwmTetherTextContact(0, TRUE, pack_point(40, 40), 0) < 0);
            assert!(DwmTetherTextContact(1, TRUE, pack_point(40, 40), 0) < 0);
            assert!(DwmTetherTextContact(0x9999, TRUE, pack_point(40, 40), 0) < 0);
            assert_eq!(teb::last_error(), sentinel_err);

            // Inject a live touch contact inside win (20..120, 20..100).
            assert_eq!(input::InitializeTouchInjection(1, 3), TRUE);
            let mut touch = [0u32; 36]; // POINTER_TOUCH_INFO (144 bytes)
            touch[0] = PT_TOUCH;
            touch[3] = 0x0001_0006; // DOWN | INRANGE | INCONTACT
            touch[8] = 60; // x
            touch[9] = 55; // y
            touch[25] = 1; // TOUCH_MASK_CONTACTAREA
            touch[26] = 57;
            touch[27] = 52;
            touch[28] = 63;
            touch[29] = 58;
            assert_eq!(input::InjectTouchInput(1, touch.as_ptr().cast()), TRUE);

            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, win.0, 0x0246, 0x0246, 1), TRUE);
            let pid = (msg.wparam & 0xffff) as u32;
            assert!(pid > 1);

            let dc = gdi::CreateCompatibleDC(0);
            let (backing, bits) = make_dib32(100, 80, 0xFF00_0000);
            let old = gdi::SelectObject(dc, backing);

            // Enable text tether at screen (45, 50) -> client (25, 30).
            teb::set_last_error(sentinel_err);
            assert_eq!(DwmTetherTextContact(pid, TRUE, pack_point(45, 50), 0), S_OK);
            assert_eq!(teb::last_error(), sentinel_err);
            assert!(compose_client(&win.object(), dc));
            assert_ne!(gdi::GetPixel(dc, 25, 30), 0);
            assert_eq!(gdi::GetPixel(dc, 60, 40), 0);

            // Move anchor to screen (80, 60) -> client (60, 40).
            assert_eq!(DwmTetherTextContact(pid, TRUE, pack_point(80, 60), 1), S_OK);
            for i in 0..8000usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(compose_client(&win.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 25, 30), 0);
            assert_ne!(gdi::GetPixel(dc, 60, 40), 0);

            // Disable tether clears the visual immediately.
            assert_eq!(DwmTetherTextContact(pid, FALSE, pack_point(80, 60), 0), S_OK);
            for i in 0..8000usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(compose_client(&win.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 60, 40), 0);

            // Re-enable, then lift the finger (POINTER_UP) and verify auto-expiry.
            assert_eq!(DwmTetherTextContact(pid, TRUE, pack_point(80, 60), 0), S_OK);
            touch[1] = 0;
            touch[3] = POINTER_UP;
            assert_eq!(input::InjectTouchInput(1, touch.as_ptr().cast()), TRUE);
            assert_eq!(message::PeekMessageW(&mut msg, win.0, 0x0247, 0x0247, 1), TRUE);
            teb::set_last_error(sentinel_err);
            assert_eq!(DwmTetherTextContact(pid, TRUE, pack_point(80, 60), 0), E_INVALIDARG);
            assert_eq!(teb::last_error(), sentinel_err);
            for i in 0..8000usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(compose_client(&win.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 60, 40), 0);
            assert!(!TEXT_TETHERS.lock().unwrap().contains_key(&pid));

            gdi::SelectObject(dc, old);
            gdi::DeleteObject(backing);
            gdi::DeleteDC(dc);
        }
    }
}
