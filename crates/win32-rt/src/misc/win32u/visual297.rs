//! Guest-local Win64 `win32u.dll` pointer contact visualization control
//! syscall (`win32u::visual297`, forwarded by `user32.dll` `-noname` ordinal
//! `#2539`) and guest compositor visualization overlays for `PrintWindow`
//! (`dwmapi::compose_client`) and `NtDesktopCaptureBits` (`win32u::cap171`).
//!
//! # Implemented export (1 `win32u.dll` syscall, plus `user32!#2539` forward)
//! - `win32u!NtUserHidePointerContactVisualization(pointer_id: u32) -> BOOL`
//!   (direct target of `user32.dll` `-noname` ordinal `#2539`, Wine
//!   `user32.spec` `HidePointerContactVisualization`):
//!   - Strictly validates `pointer_id` in `2..=0xFFFF` (`(pointer_id.wrapping_sub(2)) <= 0xFFFD`),
//!     rejecting `0`, `1` (mouse pointer), and `>= 0x10000` with
//!     `ERROR_INVALID_PARAMETER (87)` and `FALSE`.
//!   - Looks up the live active pointer node (`CTouchProcessor::FindNodeById(pointer_id as u16, 0, 0)`)
//!     and revalidates its target window (`Weak<Window>` upgrade + `!destroying`).
//!   - If no active pointer contact exists with that ID, returns `FALSE`
//!     preserving `LastError`.
//!   - If active, executes retail `CTouchProcessor::SetPointerVisualization(id, 0, NULL, 1)`:
//!     clears `fShowVisualization` (bit 8), leaves `fForceShowVisualization`
//!     (bit 9) unchanged, sets `fHideVisualization` (bit 10), and returns `TRUE`
//!     preserving `LastError`.
//!
//! # Real guest render paths (zero host capture, zero host cursor/policy mutation)
//! - `compose_window(w, dc)` (hooked into `dwmapi::compose_client` -> `PrintWindow`):
//!   composites a guest-color contact ring (via temporary external 32-bpp BGRA
//!   surface + `gdi32::GdiAlphaBlend`, never mutating the application's backing
//!   DC) for every active `IN_CONTACT`, non-canceled `PT_TOUCH`/`PT_PEN` contact
//!   on `w` whose injection device used `POINTER_FEEDBACK_DEFAULT (1)`, whose
//!   window/ancestor `NtUserSetWindowFeedbackSetting` allows visualization, and
//!   which has not been hidden by `NtUserHidePointerContactVisualization`.
//! - `compose_desktop_bgra(x, y, width, height, dib_slice)` (hooked into
//!   `win32u::cap171::composite_guest_desktop_bgra` -> `NtDesktopCaptureBits`):
//!   source-over blends the same active visible contact rings into the captured
//!   top-down 32-bpp BGRA desktop buffer clipped to each live, visible,
//!   non-iconic, non-native, non-cloaked target window and the capture bounds.
//! - `is_contact_hidden(pointer_id)` (hooked into `dwmapi::contact::compose`):
//!   suppresses explicit `DwmShowContact` overlays once
//!   `NtUserHidePointerContactVisualization(pointer_id)` has hidden that live
//!   contact.
//!
//! # Withheld candidate (verified retail PE/PDB evidence)
//! - `win32u!NtUserEnableSoftwareCursorForScreenCapture` / `user32!#2606`
//!   (`-noname EnableSoftwareCursorForScreenCapture`):
//!   - Verified across Windows 10 `10.0.19041` (x86 `_NtUserEnableSoftwareCursorForScreenCapture@4`
//!     `0x151598`, x64 `win32kfull.sys` `0x1f89f0`), Windows 11 `10.0.22000`
//!     (`0x1f5540`), Windows 11 `10.0.26100.863` (`0x25e580`), `win32kbase.sys`
//!     `IsProcessDwm` (`0x12620`), `win32u.dll` (`22000` ord `907` SSN `0x1400`,
//!     `22621` ord `909` SSN `0x1400`, `26100` ord `922` SSN `0x1408`), and
//!     `user32.dll` (`10240` absent/0, `26100.712` `#2606` `0x73640`, `28000`
//!     `#2606` `0x748f0`): 1-arg `(BOOL fEnable) -> BOOL`.
//!   - In every inspected retail build, `NtUserEnableSoftwareCursorForScreenCapture`
//!     immediately checks `IsProcessDwm(PsGetCurrentProcess())`
//!     (`PsGetCurrentProcess() == W32GetUserSessionState()+0xfe18`, i.e.
//!     exclusively `dwm.exe`) and returns `FALSE` without modifying `LastError`
//!     or calling `ChangeComposableCursor` for every non-DWM process.
//!   - Because `win32-rt` never hosts `dwm.exe` and has no hardware-vs-software
//!     display-driver cursor overlay split, honoring the retail gate would be
//!     failure-only in every guest process, while bypassing `IsProcessDwm` would
//!     be fake success. Intentionally withheld.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB inspection)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 10 `10.0.19041` x86 & x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`EEB95C9DABEA359AD2AAC0227B24AF70`):
//!   - `_NtUserHidePointerContactVisualization@4` (x86 `0x15511e`): proves
//!     exact 1 × 4-byte argument `(UINT32 pointerId) -> BOOL`.
//!   - `NtUserHidePointerContactVisualization` (x64 `0x1fd220..0x1fd28e`):
//!     `lea eax, [rbx - 2]; cmp eax, 0xfffd; ja err_0x57` ->
//!     `CTouchProcessor::SetPointerVisualization(gpTouchProcessor, (u16)id, 0, NULL, 1)`.
//! - Windows 11 `10.0.22000` x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`0E4E8B01F7167A60959DC0F32707024D`, `0x15def0..0x15df5b`): identical.
//! - Windows 11 `10.0.26100.863` x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA`):
//!   - `NtUserHidePointerContactVisualization` (`0x23b940..0x23b9b5`): identical.
//!   - `EditionContactVisualization` (`0x1c3a40..0x1c40a5`, helper `0x1c4988..0x1c4ba8`,
//!     pen barrel helper `0x1c48b4..0x1c497f`, `DwmAsyncSendTouchContacts` `0x1c4578`):
//!     skips `POINTER_FEEDBACK_NONE (3)` (`0x1c3ca5`); on `POINTER_FLAG_DOWN`
//!     evaluates ancestor-inherited `FEEDBACK_TOUCH_CONTACTVISUALIZATION (1)`
//!     (`0x1c4ab0..0x1c4b1e`) and latches bit 8 via `SetPointerVisualization`;
//!     on `POINTER_FLAG_UPDATE` queries `GetPointerVisualization(id, &fHide)`
//!     (`0x1c49ea`) so once hidden by `NtUserHidePointerContactVisualization`
//!     visualization stays suppressed across subsequent moves; resets on
//!     `POINTER_FLAG_UP` (`0x1c4a17..0x1c4a70`).
//! - Windows 11 `10.0.26100.863` x64 `win32kbase.sys` + `win32kbase.pdb`
//!   (`6D76500C9E5AA59812CC93815DB95EA2`):
//!   - `CTouchProcessor::SetPointerVisualization` (`0x16aed0..0x16af88`): calls
//!     `FindNodeById(id, 0, 0)` (`0x20e984`); returns `0` preserving `LastError`
//!     when absent; when found, updates `CInputPointerNode+0x12c` bit 8 (`show`),
//!     optional bit 9 (`force_show`), and bit 10 (`hide`) and returns `1`.
//!   - `CTouchProcessor::GetPointerVisualization` (`0xc9190..0xc9243`): writes
//!     `*pfHide = (flags >> 10) & 1` and returns `(bit 8) || (bit 9)`.
//! - Retail `user32.dll` + `user32.pdb` (`10.0.10240` `C8B24324...` RVA `0x33e30`,
//!   `10.0.26100.712` `20E5AE40...` RVA `0x73bf0`, `10.0.28000` `A5B0C75D...`
//!   RVA `0x74e90`) and `win32u.dll` (`22000` ord `1087` SSN `0x1483`,
//!   `22621` ord `1090` SSN `0x1483`, `26100.863` ord `1107` SSN `0x148d`):
//!   ordinal `#2539` is strictly `-noname` with zero historical reuse and
//!   forwards directly (`jmp [__imp_NtUserHidePointerContactVisualization]`).
//!
//! Injection publishes contacts on delivery, including delayed palm frames.
//! Window painting and desktop capture both sample the resulting live contacts.
//!
//! # Lock ordering
//! Strictly `DEVICES -> window::table() -> VISUAL_STATE`. `VISUAL_STATE` is a
//! strict leaf lock: it is never held while calling into `user32::window`,
//! `dwmapi`, `gdi32`, or any guest callback.

use crate::misc::{dwmapi, gdi32 as gdi};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, S_OK, TRUE};
use crate::user32::{misc, set_error, window, POINT};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};

const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;

const POINTER_FEEDBACK_DEFAULT: u32 = 1;

const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;
const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;

const FEEDBACK_TOUCH_CONTACTVISUALIZATION: usize = 1;
const FEEDBACK_PEN_BARRELVISUALIZATION: usize = 2;

const COLOR_HIGHLIGHT: i32 = 13;
const DWMWA_CLOAKED: u32 = 14;
const MAX_ANCESTOR_DEPTH: usize = 64;

/// Contact snapshot forwarded from `user32::input::touch::injection::inject`
/// whenever a guest pointer frame is committed.
#[derive(Clone, Copy)]
pub(crate) struct VisualContact {
    pub pointer_id: u32,
    pub source: usize,
    pub kind: u32,
    pub target: usize,
    pub pixel: POINT,
    pub flags: u32,
    pub barrel: bool,
    pub feedback_mode: u32,
}

#[derive(Clone)]
struct ActiveContact {
    source: usize,
    kind: u32,
    target: usize,
    owner: Weak<window::Window>,
    pixel: POINT,
    flags: u32,
    barrel: bool,
    feedback_mode: u32,
    /// Retail `CInputPointerNode+0x12c` bit 8 (`fShowVisualization`).
    show: bool,
    /// Retail `CInputPointerNode+0x12c` bit 9 (`fForceShowVisualization`).
    force_show: bool,
    /// Retail `CInputPointerNode+0x12c` bit 10 (`fHideVisualization`).
    hide: bool,
}

impl ActiveContact {
    fn is_live_owner(&self) -> Option<Arc<window::Window>> {
        let win = self.owner.upgrade()?;
        if win.hwnd != self.target {
            return None;
        }
        let d = win.data();
        if d.destroying || d.message_only {
            return None;
        }
        drop(d);
        Some(win)
    }

    fn should_render_default(&self) -> bool {
        self.feedback_mode == POINTER_FEEDBACK_DEFAULT
            && (self.show || self.force_show)
            && !self.hide
            && (self.flags & POINTER_FLAG_INCONTACT != 0)
            && (self.flags & POINTER_FLAG_CANCELED == 0)
    }
}

static VISUAL_STATE: LazyLock<Mutex<HashMap<u16, ActiveContact>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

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

/// Evaluates ancestor-inherited window feedback setting matching retail
/// `win32kfull!EditionContactVisualization` (`0x1c4ab0..0x1c4b1e` for touch,
/// `0x1c495e..0x1c4979` for pen). Must be called outside `VISUAL_STATE`.
fn window_allows_feedback(hwnd: usize, kind: u32) -> bool {
    let slot = match kind {
        PT_TOUCH => FEEDBACK_TOUCH_CONTACTVISUALIZATION,
        PT_PEN => FEEDBACK_PEN_BARRELVISUALIZATION,
        _ => return false,
    };
    let mut cur = hwnd;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        let Some(w) = window::get(cur) else {
            break;
        };
        let (setting, parent) = {
            let d = w.data();
            (d.feedback_settings[slot], d.parent)
        };
        if let Some(enabled) = setting {
            return enabled;
        }
        if parent == 0 || parent == cur || parent == window::DESKTOP_HWND {
            break;
        }
        cur = parent;
    }
    true
}

/// Resolves the top-level ancestor `HWND` for a live window (for iconic/cloaked
/// checks during desktop capture). Must be called outside `VISUAL_STATE`.
fn top_level_ancestor(hwnd: usize) -> usize {
    let mut cur = hwnd;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        let Some(w) = window::get(cur) else {
            break;
        };
        let parent = w.data().parent;
        if parent == 0 || parent == cur || parent == window::DESKTOP_HWND {
            break;
        }
        cur = parent;
    }
    cur
}

unsafe fn is_window_cloaked(hwnd: usize) -> bool {
    let mut cloaked: u32 = 0;
    dwmapi::DwmGetWindowAttribute(
        hwnd as HWND,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast::<u8>(),
        std::mem::size_of::<u32>() as u32,
    ) == S_OK
        && cloaked != 0
}

#[inline]
fn ring_radius(kind: u32, flags: u32, barrel: bool) -> i32 {
    if kind == PT_PEN && barrel {
        5
    } else if flags & POINTER_FLAG_DOWN != 0 {
        10
    } else if flags & POINTER_FLAG_UP != 0 {
        6
    } else {
        8
    }
}

#[inline]
fn ring_alpha(dx: i32, dy: i32, radius: i32) -> u8 {
    let dist2 = dx * dx + dy * dy;
    let outer = radius * radius;
    if dist2 > outer {
        0
    } else {
        let inner_r = radius - 2;
        if dist2 >= inner_r * inner_r {
            224
        } else {
            64
        }
    }
}

#[inline]
fn premul(ch: u8, alpha: u8) -> u8 {
    ((u32::from(ch) * u32::from(alpha) + 127) / 255) as u8
}

/// Updates active pointer visualization state when a guest pointer frame is
/// committed in `user32::input::touch::injection::inject`.
pub(crate) fn on_pointer_frame(contacts: &[VisualContact]) {
    if contacts.is_empty() {
        return;
    }
    // Pre-resolve window handles and feedback settings outside VISUAL_STATE
    // so VISUAL_STATE remains a strict leaf lock.
    let mut prepared: Vec<(VisualContact, Option<Weak<window::Window>>, bool)> =
        Vec::with_capacity(contacts.len());
    for &c in contacts {
        if c.pointer_id.wrapping_sub(2) > 0xFFFD {
            continue;
        }
        let stays_active = (c.flags & (POINTER_FLAG_INRANGE | POINTER_FLAG_CANCELED))
            == POINTER_FLAG_INRANGE;
        if !stays_active {
            prepared.push((c, None, false));
            continue;
        }
        let owner = window::get(c.target).and_then(|w| {
            let d = w.data();
            (!d.destroying && !d.message_only).then(|| Arc::downgrade(&w))
        });
        let allow = if owner.is_some() && (c.flags & POINTER_FLAG_DOWN != 0) {
            c.feedback_mode == POINTER_FEEDBACK_DEFAULT && window_allows_feedback(c.target, c.kind)
        } else {
            false
        };
        prepared.push((c, owner, allow));
    }

    let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.retain(|_, entry| entry.owner.strong_count() != 0);

    for (c, owner, allow_on_down) in prepared {
        let id = c.pointer_id as u16;
        let Some(owner) = owner else {
            state.remove(&id);
            continue;
        };
        let is_down = c.flags & POINTER_FLAG_DOWN != 0;
        let is_up = c.flags & POINTER_FLAG_UP != 0;
        let same_contact = state.get(&id).is_some_and(|prev| {
            prev.source == c.source && prev.target == c.target && prev.kind == c.kind
        });

        if is_down || !same_contact {
            // Retail EditionContactVisualization (0x1c4a72..0x1c4b11):
            // DOWN latches initial show state from device mode + window
            // feedback and clears fHideVisualization.
            let initial_show = if is_down {
                allow_on_down
            } else {
                c.feedback_mode == POINTER_FEEDBACK_DEFAULT && (c.flags & POINTER_FLAG_INCONTACT != 0)
            };
            state.insert(
                id,
                ActiveContact {
                    source: c.source,
                    kind: c.kind,
                    target: c.target,
                    owner,
                    pixel: c.pixel,
                    flags: c.flags,
                    barrel: c.barrel,
                    feedback_mode: c.feedback_mode,
                    show: initial_show,
                    force_show: false,
                    hide: false,
                },
            );
        } else if let Some(entry) = state.get_mut(&id) {
            entry.owner = owner;
            entry.pixel = c.pixel;
            entry.flags = c.flags;
            entry.barrel = c.barrel;
            entry.feedback_mode = c.feedback_mode;
            if is_up {
                // Retail EditionContactVisualization (0x1c4a40..0x1c4a70):
                // UP while remaining IN_RANGE (e.g. pen hover) resets show/hide
                // for any subsequent touch-down on the same pointer node.
                entry.show = false;
                entry.force_show = false;
                entry.hide = false;
            }
            // Otherwise (UPDATE): preserve `show`, `force_show`, and `hide`
            // so `NtUserHidePointerContactVisualization` remains in effect.
        }
    }
}

/// Retires active pointer visualization entries targeting a destroyed `HWND`.
pub(crate) fn on_window_destroyed(hwnd: usize) {
    let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.retain(|_, entry| entry.target != hwnd && entry.owner.strong_count() != 0);
}

/// Retires active pointer visualization entries belonging to a destroyed device.
pub(crate) fn on_device_removed(source: usize) {
    let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.retain(|_, entry| entry.source != source && entry.owner.strong_count() != 0);
}

/// Clears all active pointer visualization entries on guest display mode change.
pub(crate) fn on_display_changed() {
    VISUAL_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Returns `true` if `pointer_id` is a live active contact explicitly hidden by
/// `NtUserHidePointerContactVisualization` (consulted by `dwmapi::contact::compose`).
pub(crate) fn is_contact_hidden(pointer_id: u32) -> bool {
    if pointer_id.wrapping_sub(2) > 0xFFFD {
        return false;
    }
    let state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state
        .get(&(pointer_id as u16))
        .is_some_and(|entry| entry.owner.strong_count() != 0 && entry.hide && !entry.force_show)
}

/// Retail `win32u!NtUserHidePointerContactVisualization` / `user32!#2539`
/// (`-noname HidePointerContactVisualization`).
///
/// Hides contact visualization for an active guest pointer contact (`2..=0xFFFF`).
pub unsafe extern "win64" fn NtUserHidePointerContactVisualization(pointer_id: u32) -> BOOL {
    // Retail win32kfull.sys (19041 0x1fd23b, 22000 0x15df08, 26100 0x23b958):
    // `lea eax, [rbx - 2]; cmp eax, 0xfffd; ja err_0x57`
    if pointer_id.wrapping_sub(2) > 0xFFFD {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let id = pointer_id as u16;

    // Snapshot candidate outside window lock, then revalidate live target window
    // (callback revalidation: target may have been destroyed asynchronously).
    let candidate = {
        let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.retain(|_, entry| entry.owner.strong_count() != 0);
        state.get(&id).cloned()
    };

    let Some(entry) = candidate else {
        // Retail CTouchProcessor::SetPointerVisualization (0x16af1a):
        // returns FALSE preserving LastError when no active node matches.
        return FALSE;
    };

    if entry.is_live_owner().is_none() {
        let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .get(&id)
            .is_some_and(|cur| cur.owner.as_ptr() == entry.owner.as_ptr())
        {
            state.remove(&id);
        }
        return FALSE;
    }

    // Re-check under leaf lock that the same live contact is still present and
    // apply retail SetPointerVisualization(id, 0, NULL, 1): bit 8 = 0, bit 10 = 1.
    let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(cur) = state.get_mut(&id) else {
        return FALSE;
    };
    if cur.source != entry.source || cur.owner.as_ptr() != entry.owner.as_ptr() {
        return FALSE;
    }
    cur.show = false;
    cur.hide = true;
    TRUE
}

/// Draws a single clipped guest-color contact ring onto a `PrintWindow` target
/// DC via a temporary external 32-bpp BGRA surface (`GdiAlphaBlend`).
unsafe fn draw_ring_to_dc(dc: usize, hwnd: usize, contact: &ActiveContact) -> bool {
    let Some(origin) = window::client_origin_screen(hwnd) else {
        return true;
    };
    let Some((client_w, client_h)) = window::client_size(hwnd) else {
        return true;
    };
    if client_w <= 0 || client_h <= 0 {
        return true;
    }
    let radius = ring_radius(contact.kind, contact.flags, contact.barrel);
    let cx = contact.pixel.x.saturating_sub(origin.x);
    let cy = contact.pixel.y.saturating_sub(origin.y);

    let dst_left = cx.saturating_sub(radius).max(0);
    let dst_top = cy.saturating_sub(radius).max(0);
    let dst_right = cx.saturating_add(radius + 1).min(client_w);
    let dst_bottom = cy.saturating_add(radius + 1).min(client_h);
    let w = dst_right.saturating_sub(dst_left);
    let h = dst_bottom.saturating_sub(dst_top);
    if w <= 0 || h <= 0 {
        return true;
    }

    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return true;
    };
    let mut pixels = Vec::with_capacity(byte_len);
    let [r, g, b, _] = misc::GetSysColor(COLOR_HIGHLIGHT).to_le_bytes();
    for py in dst_top..dst_bottom {
        let dy = py.saturating_sub(cy);
        for px in dst_left..dst_right {
            let dx = px.saturating_sub(cx);
            let alpha = ring_alpha(dx, dy, radius);
            pixels.extend_from_slice(&[premul(b, alpha), premul(g, alpha), premul(r, alpha), alpha]);
        }
    }

    let bgra = Arc::new(pixels);
    let (src_dc, hbmp) = gdi::create_external_surface_dc(
        w as usize,
        h as usize,
        (w as usize) * 4,
        bgra.as_ptr() as usize,
        bgra.len(),
        bgra,
    );
    // AC_SRC_OVER (0) | SourceConstantAlpha = 255 (<< 16) | AC_SRC_ALPHA (1 << 24).
    const BLEND_PREMUL_OPAQUE: u32 = (255u32 << 16) | (1u32 << 24);
    let ok = gdi::GdiAlphaBlend(
        dc,
        dst_left,
        dst_top,
        w,
        h,
        src_dc,
        0,
        0,
        w,
        h,
        BLEND_PREMUL_OPAQUE,
    ) != FALSE;
    gdi::destroy_external_surface_dc(src_dc, hbmp);
    ok
}

/// Composites active default-feedback contact visualizations for `w` into the
/// `PrintWindow` destination DC (`dwmapi::compose_client`). Never mutates the
/// window's backing DC or host state.
pub(crate) unsafe fn compose_window(w: &window::Window, dc: usize) -> bool {
    let _err_guard = LastErrorGuard::save();
    let items: Vec<ActiveContact> = {
        let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.retain(|_, entry| entry.owner.strong_count() != 0);
        state
            .values()
            .filter(|entry| {
                std::ptr::eq(entry.owner.as_ptr(), w) && entry.should_render_default()
            })
            .cloned()
            .collect()
    };
    if items.is_empty() {
        return true;
    }
    // Revalidate window state outside VISUAL_STATE.
    {
        let d = w.data();
        if d.destroying || d.message_only {
            return true;
        }
    }
    if window::IsWindowVisible(w.hwnd as HWND) == FALSE
        || window::IsIconic(w.hwnd as HWND) != FALSE
        || is_window_cloaked(top_level_ancestor(w.hwnd))
    {
        return true;
    }
    for contact in &items {
        if !draw_ring_to_dc(dc, w.hwnd, contact) {
            return false;
        }
    }
    true
}

/// Composites active default-feedback contact visualizations directly into the
/// top-down 32-bpp BGRA guest desktop capture buffer produced by
/// `win32u::cap171::NtDesktopCaptureBits` (`composite_guest_desktop_bgra`).
/// Never invokes `WndProc` or touches host capture.
pub(crate) unsafe fn compose_desktop_bgra(
    cap_x: i32,
    cap_y: i32,
    width: u32,
    height: u32,
    dib_slice: &mut [u8],
) {
    if width == 0 || height == 0 {
        return;
    }
    let w_usize = width as usize;
    let h_usize = height as usize;
    let Some(expected_len) = w_usize
        .checked_mul(h_usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    if dib_slice.len() < expected_len {
        return;
    }

    let _err_guard = LastErrorGuard::save();
    let items: Vec<ActiveContact> = {
        let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.retain(|_, entry| entry.owner.strong_count() != 0);
        state
            .values()
            .filter(|entry| entry.should_render_default())
            .cloned()
            .collect()
    };
    if items.is_empty() {
        return;
    }

    let cap_x0 = i64::from(cap_x);
    let cap_y0 = i64::from(cap_y);
    let cap_x1 = cap_x0 + i64::from(width);
    let cap_y1 = cap_y0 + i64::from(height);
    let [cr, cg, cb, _] = misc::GetSysColor(COLOR_HIGHLIGHT).to_le_bytes();

    for contact in &items {
        let Some(win) = contact.is_live_owner() else {
            continue;
        };
        if win.data().native {
            continue;
        }
        let hwnd = win.hwnd;
        let top = top_level_ancestor(hwnd);
        if window::IsWindowVisible(hwnd as HWND) == FALSE
            || window::IsIconic(hwnd as HWND) != FALSE
            || window::IsIconic(top as HWND) != FALSE
            || is_window_cloaked(top)
        {
            continue;
        }
        let Some(bounds) = window::window_rect_screen(hwnd) else {
            continue;
        };
        if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
            continue;
        }

        let radius = i64::from(ring_radius(contact.kind, contact.flags, contact.barrel));
        let cx = i64::from(contact.pixel.x);
        let cy = i64::from(contact.pixel.y);

        let x0 = (cx - radius).max(i64::from(bounds.left)).max(cap_x0);
        let y0 = (cy - radius).max(i64::from(bounds.top)).max(cap_y0);
        let x1 = (cx + radius + 1).min(i64::from(bounds.right)).min(cap_x1);
        let y1 = (cy + radius + 1).min(i64::from(bounds.bottom)).min(cap_y1);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }

        for sy in y0..y1 {
            let dy = (sy - cy) as i32;
            let row = (sy - cap_y0) as usize;
            let row_base = row * w_usize * 4;
            for sx in x0..x1 {
                let dx = (sx - cx) as i32;
                let alpha = ring_alpha(dx, dy, radius as i32);
                if alpha == 0 {
                    continue;
                }
                let col = (sx - cap_x0) as usize;
                let off = row_base + col * 4;
                let inv_a = u32::from(255u8 - alpha);
                let sb = u32::from(premul(cb, alpha));
                let sg = u32::from(premul(cg, alpha));
                let sr = u32::from(premul(cr, alpha));
                dib_slice[off] = (sb + (u32::from(dib_slice[off]) * inv_a + 127) / 255).min(255) as u8;
                dib_slice[off + 1] =
                    (sg + (u32::from(dib_slice[off + 1]) * inv_a + 127) / 255).min(255) as u8;
                dib_slice[off + 2] =
                    (sr + (u32::from(dib_slice[off + 2]) * inv_a + 127) / 255).min(255) as u8;
                dib_slice[off + 3] = 0xFF;
            }
        }
    }
}

#[cfg(test)]
fn reset_visual_state_for_test() {
    VISUAL_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dwmapi::{DwmSetWindowAttribute, DwmShowContact};
    use crate::misc::win32u::NtUserSetWindowFeedbackSetting;
    use crate::user32::{
        class, defproc, input, message, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, MSG,
        WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};

    const POINTER_FEEDBACK_NONE: u32 = 3;
    const POINTER_FLAG_UPDATE: u32 = 0x0002_0000;
    const PW_CLIENTONLY: u32 = 0x0000_0001;
    const BLACKNESS: u32 = 0x0000_0042;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const PM_REMOVE: u32 = 0x0001;
    const DWMSC_ALL: u32 = 0x1F;
    const DWMWA_CLOAK: u32 = 13;

    struct VisualResetGuard;

    impl VisualResetGuard {
        fn new() -> Self {
            reset_visual_state_for_test();
            Self
        }
    }

    impl Drop for VisualResetGuard {
        fn drop(&mut self) {
            reset_visual_state_for_test();
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, x: i32, y: i32, w: i32, h: i32, wndproc: usize) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        let wdc = window::GetWindowDC(hwnd);
        if wdc != 0 {
            let _ = gdi::PatBlt(wdc, 0, 0, w, h, BLACKNESS);
            let _ = window::ReleaseDC(hwnd, wdc);
        }
        (hwnd, cls)
    }

    unsafe fn make_child_window(name: &str, parent: HWND, x: i32, y: i32, w: i32, h: i32) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::CHILD | ws::VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    unsafe fn make_dib_dc(w: i32, h: i32) -> (usize, usize, usize, *mut u8) {
        let dc = gdi::CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let mut bmi = [0u32; 10];
        bmi[0] = 40;
        bmi[1] = w as u32;
        bmi[2] = (-h) as u32;
        bmi[3] = 0x0020_0001;
        let mut bits: *mut c_void = null_mut();
        let hbm = gdi::CreateDIBSection(dc, bmi.as_ptr().cast::<u8>(), 0, &mut bits, null_mut(), 0);
        assert_ne!(hbm, 0);
        assert!(!bits.is_null());
        let old = gdi::SelectObject(dc, hbm);
        (dc, hbm, old, bits.cast::<u8>())
    }

    unsafe fn free_dib_dc(dc: usize, hbm: usize, old: usize) {
        if old != 0 {
            let _ = gdi::SelectObject(dc, old);
        }
        let _ = gdi::DeleteObject(hbm);
        let _ = gdi::DeleteDC(dc);
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; 144] {
        let mut buf = [0u8; 144];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[12..16].copy_from_slice(&flags.to_le_bytes());
        buf[32..36].copy_from_slice(&x.to_le_bytes());
        buf[36..40].copy_from_slice(&y.to_le_bytes());
        buf[100..104].copy_from_slice(&1u32.to_le_bytes());
        buf[104..108].copy_from_slice(&(x - 2).to_le_bytes());
        buf[108..112].copy_from_slice(&(y - 2).to_le_bytes());
        buf[112..116].copy_from_slice(&(x + 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y + 2).to_le_bytes());
        buf
    }

    #[test]
    fn range_validation_and_missing_active_contact_last_error_contract() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = VisualResetGuard::new();

        unsafe {
            // Retail range check: pointerId < 2 || pointerId > 0xFFFF -> ERROR_INVALID_PARAMETER (87).
            for bad in [0u32, 1, 0x10000, 0x10001, 0x7FFF_FFFF, u32::MAX] {
                teb::set_last_error(0x1234_5678);
                assert_eq!(NtUserHidePointerContactVisualization(bad), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Valid range (2..=0xFFFF) with no active contact -> FALSE preserving LastError.
            for absent in [2u32, 3, 42, 0x7FFF, 0xFFFF] {
                teb::set_last_error(0xCAFE_2539);
                assert_eq!(NtUserHidePointerContactVisualization(absent), FALSE);
                assert_eq!(teb::last_error(), 0xCAFE_2539);
            }
        }
    }

    #[test]
    fn print_window_and_desktop_capture_hide_contact_visualization() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = VisualResetGuard::new();

        unsafe {
            let (hwnd, cls) = make_window("visual297_render_wnd", 40, 40, 120, 100, WNDPROC_HANDLE_DEF_WINDOW_W);
            let win_obj = window::get(hwnd as usize).unwrap();
            let (dc, hbm, old, bits) = make_dib_dc(120, 100);

            // Commit two active TOUCH_FEEDBACK_DEFAULT contacts at (70, 70) and (120, 90)
            // -> client coordinates (30, 30) and (80, 50).
            let c1 = VisualContact {
                pointer_id: 20,
                source: usize::MAX,
                kind: PT_TOUCH,
                target: hwnd as usize,
                pixel: POINT { x: 70, y: 70 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
                barrel: false,
                feedback_mode: POINTER_FEEDBACK_DEFAULT,
            };
            let c2 = VisualContact {
                pointer_id: 21,
                source: usize::MAX,
                kind: PT_TOUCH,
                target: hwnd as usize,
                pixel: POINT { x: 120, y: 90 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
                barrel: false,
                feedback_mode: POINTER_FEEDBACK_DEFAULT,
            };
            on_pointer_frame(&[c1, c2]);

            // Before hide: both rings render into PrintWindow DC and desktop BGRA capture.
            std::ptr::write_bytes(bits, 0, 120 * 100 * 4);
            assert!(compose_window(&win_obj, dc));
            assert_ne!(gdi::GetPixel(dc, 30, 30), 0);
            assert_ne!(gdi::GetPixel(dc, 80, 50), 0);
            assert_eq!(gdi::GetPixel(dc, 5, 5), 0);

            let mut cap_buf = vec![0u8; 120 * 100 * 4];
            compose_desktop_bgra(40, 40, 120, 100, &mut cap_buf);
            let px1 = (30 * 120 + 30) * 4;
            let px2 = (50 * 120 + 80) * 4;
            let px_bg = (5 * 120 + 5) * 4;
            assert!(cap_buf[px1] != 0 || cap_buf[px1 + 1] != 0 || cap_buf[px1 + 2] != 0);
            assert!(cap_buf[px2] != 0 || cap_buf[px2 + 1] != 0 || cap_buf[px2 + 2] != 0);
            assert_eq!(&cap_buf[px_bg..px_bg + 3], &[0, 0, 0]);

            // Hide contact 20: returns TRUE preserving LastError; contact 20 vanishes
            // while sibling contact 21 remains visible.
            teb::set_last_error(0xBEEF_2539);
            assert_eq!(NtUserHidePointerContactVisualization(20), TRUE);
            assert_eq!(teb::last_error(), 0xBEEF_2539);
            assert!(is_contact_hidden(20));
            assert!(!is_contact_hidden(21));

            // Idempotent repeat call on still-active contact returns TRUE preserving LastError.
            assert_eq!(NtUserHidePointerContactVisualization(20), TRUE);
            assert_eq!(teb::last_error(), 0xBEEF_2539);

            std::ptr::write_bytes(bits, 0, 120 * 100 * 4);
            assert!(compose_window(&win_obj, dc));
            assert_eq!(gdi::GetPixel(dc, 30, 30), 0);
            assert_ne!(gdi::GetPixel(dc, 80, 50), 0);

            cap_buf.fill(0);
            compose_desktop_bgra(40, 40, 120, 100, &mut cap_buf);
            assert_eq!(&cap_buf[px1..px1 + 3], &[0, 0, 0]);
            assert!(cap_buf[px2] != 0 || cap_buf[px2 + 1] != 0 || cap_buf[px2 + 2] != 0);

            // Subsequent POINTER_FLAG_UPDATE moving contact 20 to (90, 70) keeps it hidden.
            let c1_move = VisualContact {
                pixel: POINT { x: 90, y: 70 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE,
                ..c1
            };
            let c2_keep = VisualContact {
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE,
                ..c2
            };
            on_pointer_frame(&[c1_move, c2_keep]);
            std::ptr::write_bytes(bits, 0, 120 * 100 * 4);
            assert!(compose_window(&win_obj, dc));
            assert_eq!(gdi::GetPixel(dc, 50, 30), 0);
            assert_ne!(gdi::GetPixel(dc, 80, 50), 0);

            // Hide contact 21 -> both hidden.
            assert_eq!(NtUserHidePointerContactVisualization(21), TRUE);
            std::ptr::write_bytes(bits, 0, 120 * 100 * 4);
            assert!(compose_window(&win_obj, dc));
            assert_eq!(gdi::GetPixel(dc, 50, 30), 0);
            assert_eq!(gdi::GetPixel(dc, 80, 50), 0);

            // Lift both contacts (UP without IN_RANGE) -> nodes retired; hide now returns FALSE
            // preserving LastError.
            let c1_up = VisualContact {
                flags: POINTER_FLAG_UP,
                ..c1_move
            };
            let c2_up = VisualContact {
                flags: POINTER_FLAG_UP,
                ..c2_keep
            };
            on_pointer_frame(&[c1_up, c2_up]);
            teb::set_last_error(0xABCD_1234);
            assert_eq!(NtUserHidePointerContactVisualization(20), FALSE);
            assert_eq!(NtUserHidePointerContactVisualization(21), FALSE);
            assert_eq!(teb::last_error(), 0xABCD_1234);
            assert!(!is_contact_hidden(20));

            free_dib_dc(dc, hbm, old);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn window_feedback_setting_unaligned_and_ancestor_inheritance_respected() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = VisualResetGuard::new();

        unsafe {
            let (parent, p_cls) = make_window("visual297_fb_parent", 30, 30, 140, 120, WNDPROC_HANDLE_DEF_WINDOW_W);
            let (child, c_cls) = make_child_window("visual297_fb_child", parent, 10, 10, 100, 80);
            let child_obj = window::get(child as usize).unwrap();
            let (dc, hbm, old, bits) = make_dib_dc(100, 80);

            // Unaligned FALSE buffer for FEEDBACK_TOUCH_CONTACTVISUALIZATION (1) on parent.
            let mut raw = [0xA5u8; 8];
            raw[1..5].copy_from_slice(&FALSE.to_le_bytes());
            assert_eq!(
                NtUserSetWindowFeedbackSetting(parent, 1, 0, 4, raw.as_ptr().add(1)),
                TRUE
            );

            // Child inherits parent's disabled touch contact visualization on DOWN.
            let c = VisualContact {
                pointer_id: 35,
                source: usize::MAX,
                kind: PT_TOUCH,
                target: child as usize,
                pixel: POINT { x: 80, y: 70 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
                barrel: false,
                feedback_mode: POINTER_FEEDBACK_DEFAULT,
            };
            on_pointer_frame(&[c]);
            std::ptr::write_bytes(bits, 0, 100 * 80 * 4);
            assert!(compose_window(&child_obj, dc));
            assert_eq!(gdi::GetPixel(dc, 40, 30), 0);

            // Node is still active in CTouchProcessor, so hide succeeds preserving LastError.
            teb::set_last_error(0x4444_2539);
            assert_eq!(NtUserHidePointerContactVisualization(35), TRUE);
            assert_eq!(teb::last_error(), 0x4444_2539);

            // Cloak parent -> desktop capture must skip even when feedback is enabled on child.
            raw[1..5].copy_from_slice(&TRUE.to_le_bytes());
            assert_eq!(
                NtUserSetWindowFeedbackSetting(child, 1, 0, 4, raw.as_ptr().add(1)),
                TRUE
            );
            on_pointer_frame(&[c]);
            let cloak: u32 = 1;
            assert_eq!(
                DwmSetWindowAttribute(parent, DWMWA_CLOAK, (&cloak as *const u32).cast(), 4),
                S_OK
            );
            let mut cap_buf = vec![0u8; 140 * 120 * 4];
            compose_desktop_bgra(30, 30, 140, 120, &mut cap_buf);
            let idx = (40 * 140 + 50) * 4;
            assert_eq!(&cap_buf[idx..idx + 3], &[0, 0, 0]);

            free_dib_dc(dc, hbm, old);
            assert_eq!(window::DestroyWindow(parent), TRUE);
            let _ = class::UnregisterClassW(c_cls.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(p_cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn feedback_none_pen_hover_teardown_and_callback_revalidation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = VisualResetGuard::new();

        static DESTROY_IN_PAINT: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn self_destroy_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::PAINT && DESTROY_IN_PAINT.swap(false, Ordering::AcqRel) {
                let _ = window::DestroyWindow(hwnd);
                return 0;
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            // 1. TOUCH_FEEDBACK_NONE does not auto-render, but live node can still be hidden
            //    so explicit DwmShowContact suppresses.
            let (hwnd, cls) = make_window("visual297_none_wnd", 50, 50, 100, 80, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert_eq!(input::InitializeTouchInjection(2, POINTER_FEEDBACK_NONE), TRUE);
            let mut odd_touch = [0u8; 146];
            let down = build_touch_info(0, 90, 85, POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN);
            odd_touch[1..145].copy_from_slice(&down);
            assert_eq!(input::InjectTouchInput(1, odd_touch.as_ptr().add(1)), TRUE);
            let mut msg: MSG = std::mem::zeroed();
            assert_eq!(message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE), TRUE);
            let pid = (msg.wparam & 0xFFFF) as u32;
            assert!(pid >= 2);
            assert_eq!(DwmShowContact(pid, DWMSC_ALL), S_OK);
            assert!(!is_contact_hidden(pid));
            assert_eq!(NtUserHidePointerContactVisualization(pid), TRUE);
            assert!(is_contact_hidden(pid));

            let up = build_touch_info(0, 90, 85, POINTER_FLAG_UP);
            odd_touch[1..145].copy_from_slice(&up);
            assert_eq!(input::InjectTouchInput(1, odd_touch.as_ptr().add(1)), TRUE);
            assert_eq!(message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, PM_REMOVE), TRUE);
            assert_eq!(NtUserHidePointerContactVisualization(pid), FALSE);

            // 2. Pen contact with POINTER_FEEDBACK_DEFAULT: renders when in contact, hides on
            //    NtUserHidePointerContactVisualization, survives hover (UP | IN_RANGE), retires
            //    on device removal and display change.
            let pen_dev = 0x5A00_0040usize;
            let pen_down = VisualContact {
                pointer_id: 55,
                source: pen_dev,
                kind: PT_PEN,
                target: hwnd as usize,
                pixel: POINT { x: 95, y: 85 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
                barrel: true,
                feedback_mode: POINTER_FEEDBACK_DEFAULT,
            };
            on_pointer_frame(&[pen_down]);
            assert_eq!(NtUserHidePointerContactVisualization(55), TRUE);
            on_pointer_frame(&[VisualContact {
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_UP,
                ..pen_down
            }]);
            assert_eq!(NtUserHidePointerContactVisualization(55), TRUE);
            on_device_removed(pen_dev);
            assert_eq!(NtUserHidePointerContactVisualization(55), FALSE);

            on_pointer_frame(&[pen_down]);
            on_display_changed();
            assert_eq!(NtUserHidePointerContactVisualization(55), FALSE);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());

            // 3. Callback revalidation: destroying the target HWND inside PrintWindow's
            //    synchronous WM_PAINT callback must cause NtUserHidePointerContactVisualization
            //    to reject the stale contact without modifying LastError.
            let wproc = register_typed_host_wndproc(self_destroy_wndproc);
            let (cb_hwnd, cb_cls) = make_window("visual297_cb_wnd", 60, 60, 80, 80, wproc);
            let (dc, hbm, old, _bits) = make_dib_dc(80, 80);
            on_pointer_frame(&[VisualContact {
                pointer_id: 77,
                source: usize::MAX,
                kind: PT_TOUCH,
                target: cb_hwnd as usize,
                pixel: POINT { x: 90, y: 90 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
                barrel: false,
                feedback_mode: POINTER_FEEDBACK_DEFAULT,
            }]);
            DESTROY_IN_PAINT.store(true, Ordering::Release);
            assert_eq!(window::PrintWindow(cb_hwnd, dc, PW_CLIENTONLY), FALSE);
            assert!(!window::exists(cb_hwnd as usize));
            teb::set_last_error(0x7777_2539);
            assert_eq!(NtUserHidePointerContactVisualization(77), FALSE);
            assert_eq!(teb::last_error(), 0x7777_2539);

            // Edge clipping check: contact right at (0, 0) of window & capture must not fail.
            let (edge_hwnd, edge_cls) = make_window("visual297_edge_wnd", 0, 0, 20, 20, WNDPROC_HANDLE_DEF_WINDOW_W);
            let edge_obj = window::get(edge_hwnd as usize).unwrap();
            on_pointer_frame(&[VisualContact {
                pointer_id: 88,
                source: usize::MAX,
                kind: PT_TOUCH,
                target: edge_hwnd as usize,
                pixel: POINT { x: 0, y: 0 },
                flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
                barrel: false,
                feedback_mode: POINTER_FEEDBACK_DEFAULT,
            }]);
            assert!(compose_window(&edge_obj, dc));
            let mut small = vec![0u8; 20 * 20 * 4];
            compose_desktop_bgra(0, 0, 20, 20, &mut small);
            assert!(small[0] != 0 || small[1] != 0 || small[2] != 0);
            on_window_destroyed(edge_hwnd as usize);
            assert_eq!(NtUserHidePointerContactVisualization(88), FALSE);

            free_dib_dc(dc, hbm, old);
            assert_eq!(window::DestroyWindow(edge_hwnd), TRUE);
            let _ = class::UnregisterClassW(edge_cls.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cb_cls.as_ptr(), null_mut());
        }
    }
}
