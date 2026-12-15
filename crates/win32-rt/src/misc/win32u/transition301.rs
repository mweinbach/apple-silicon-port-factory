//! Guest-local Win64 `win32u.dll` window composition info query syscall
//! (`win32u::transition301`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserGetWindowCompositionInfo(hwnd: HWND, info: *mut u8) -> BOOL`:
//!   Queries the Windows 10 `10.0.14393`–`10.0.19041`/`19045` (matching guest
//!   `teb::OS_BUILD = 19045`) 40-byte (`0x28`) `WINDOWCOMPOSITIONINFO` snapshot
//!   for any live top-level or `WS_EX_LAYERED` child window, populated from live
//!   guest `dwmapi` attributes (`DwmSetWindowAttribute`,
//!   `SetWindowCompositionAttribute` / `NtUserSetWindowCompositionAttribute`,
//!   and `WCA_ACCENT_POLICY`).
//!   - Probe precedence matches retail `win32kfull!NtUserGetWindowCompositionInfo`:
//!     native x64 4-byte alignment check (`ExRaiseDatatypeMisalignment` ->
//!     `STATUS_DATATYPE_MISALIGNMENT` -> `ERROR_NOACCESS = 998`) and writable
//!     40-byte output probe (`ProbeForWrite` -> `ERROR_NOACCESS = 998`) run
//!     **before** `ValidateHwnd`.
//!   - Window eligibility matches retail `win32kfull!IsTopLevelOrLayeredChildWindow`:
//!     accepts live top-level windows and live `WS_EX_LAYERED` (`0x0008_0000`)
//!     child windows whose ancestor chain reaches a live non-message-only
//!     top-level window; rejects null, invalid, destroyed, `DESKTOP_HWND`,
//!     message-only, and non-layered child windows with
//!     `ERROR_INVALID_HANDLE (6)` (`STATUS_INVALID_HANDLE`) without modifying
//!     the output buffer.
//!   - Writes all 40 bytes via checked `memory::write_guest_io_bytes` and
//!     preserves caller `LastError` on success. Callback-safe: never invokes
//!     guest `WndProc` callbacks and holds no locks across subsystem boundaries.
//!
//! # Documented version scope
//! - Targets guest `teb::OS_BUILD = 19045` (Windows 10 22H2 / `19041` kernel
//!   ABI: 40-byte `WINDOWCOMPOSITIONINFO`, identical across `10.0.14393` and
//!   `10.0.19041`). Windows 11 `10.0.22000` expanded the unversioned struct to
//!   64 bytes (`0x40`), and Windows 11 `10.0.26100` retired the syscall to an
//!   unconditional `ERROR_INVALID_HANDLE` failure after telemetry assertion.
//! - `user32!GetWindowCompositionInfo` is commented out in Wine 12
//!   `dlls/user32/user32.spec` (line 701); retail `user32.dll` (`10240`,
//!   `26100`, `28000`) forwards it directly to `win32u!NtUserGetWindowCompositionInfo`.
//!
//! # Audited candidates intentionally withheld (verified retail PE/PDB evidence)
//! - `win32u!NtUserSetCoveredWindowStates` / `user32!SetCoveredWindowStates` (`#2542`):
//!   absent in `14393`/`19041`/`22000`; in Windows 11 `10.0.26100.863`
//!   (`win32kfull.sys` `0x2a5480..0x2a55ca`, PDB `AD4A432B6CF0B6268BFD5143A39F4EFA1`),
//!   immediately gates on `IsCurrentProcessDwm()` (`0xbb520`), failing with
//!   `ERROR_ACCESS_DENIED (5)` for every non-DWM process, and even inside DWM
//!   its loop only calls `ValidateHwnd` and discards the result without reading
//!   or storing window occlusion state. Failure-only in guest processes with no
//!   consumer.
//! - `win32u!NtUserSetMirrorRendering` (`user32!SetMirrorRendering` commented out
//!   in Wine `user32.spec`): verified in `14393` (`0x21c370`), `19041` (x86 `@8`
//!   `0x159aa7`, x64 `0x2027e0`), `22000`, and `26100.863` (`0x2a6380`) ->
//!   `GreEnableMirrorRendering` (`0x31f5ec`) / `GreDisableMirrorRendering`
//!   (`0x31f4c8`). Both only look up legacy non-DWM `SPRITESTATE` sprites via
//!   `pSpGetSprite`; in `GreCreateSpriteInternal` (`0x3112d4..0x3113d4`), whenever
//!   `IsDwmActive()` is true (always true on Win8/10/11 and guest
//!   `dwmapi::composition_enabled()`), windows create a `DWMSPRITE` instead of a
//!   legacy `SPRITESTATE` sprite, so `pSpGetSprite` returns `NULL` and the
//!   syscall is failure-only (`FALSE`) under active DWM.
//! - `win32u!NtUserEnableWindowResizeOptimization` / `user32!#2611` (`-noname`):
//!   verified in `19041` (x86 `@12` `0xd908a`, x64 `0x127ef0` ->
//!   `GreEnableWindowResizeOptimization` `0x127f50`), `22000` (`0x116f8c`), and
//!   `26100.863` (`0x23e840` -> `0x23e89c`). Unconditionally returns constant
//!   `TRUE (1)` without parameter validation, has no query API, and its sole
//!   retail consumer (`GreWindowResizeStarted` inside `xxxDrawDragRectEx`) only
//!   defers out-of-process `DwmAsyncUpdateSprite(0x200)` and arms internal
//!   kernel timer `0xFFF2` (`GreCancelSynchronizedWindowResize`, never
//!   dispatching `WM_TIMER` to guest `WndProc`).
//! - `win32u!NtUserSetWindowCompositionTransition` (`user32!SetWindowCompositionTransition`
//!   commented out in Wine `user32.spec`): verified in `14393` (`0x1172c0`),
//!   `19041` (x86 `@28` `0x9b3f8`, x64 `0x1166c0`), `22000`, and `26100.863`
//!   (`0x229fd0..0x22a274`) -> `DwmAsyncSetTransition` (`0x22a274`). Relays a
//!   one-way async ALPC message (`0x4000002b`/`0x4000002c`). Our local
//!   `CTabSwitch` scheduler consumes the target at storyboard End.
//!
//! # Primary factual ABI & layout evidence (static retail PE/PDB inspection)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 10 `10.0.19041.1023` `win32kfull.sys` + `win32kfull.pdb`
//!   (`EEB95C9DABEA359AD2AAC0227B24AF701`), corroborated in `10.0.14393.1480`
//!   (`74D1085B956D4975860DC776FB4115FD1`, `0x2177e0`, `_GetWindowCompositionInfo`
//!   `0xa231c`) and x86 `10.0.19041` (`1CE4F654261F0DA5D6DC6C00E2DFDB8E1`,
//!   `_NtUserGetWindowCompositionInfo@8` `0x154cf5`):
//!   - `NtUserGetWindowCompositionInfo` (`0x1fc900..0x1fca63`):
//!     2 arguments `(HWND hwnd, WINDOWCOMPOSITIONINFO *info) -> BOOL`;
//!     4-byte alignment check on native x64 (`ExRaiseDatatypeMisalignment`),
//!     40-byte (`0x28`) writable probe (`ProbeForWrite`), `EnterSharedCrit`,
//!     `ValidateHwnd`, `_GetWindowCompositionInfo` (`0x8dfb8..0x8e04c`),
//!     `IsTopLevelOrLayeredChildWindow` (`0x8f5cc..0x8f602`), masks
//!     `flags &= 0x1ffff`, maps invalid/disallowed handle to
//!     `STATUS_INVALID_HANDLE (0xC0000008)` -> `ERROR_INVALID_HANDLE (6)`.
//!   - 40-byte `WINDOWCOMPOSITIONINFO` field & bit offsets verified across all
//!     19 `SetWindowComposition*` mutators + `GetCloakFlags` (`0x846a4`) +
//!     `xxxProcessUpdateFrameMargins` (`0x119a60`):
//!     - `+0x00` `u32` `flags` (`& 0x1ffff`): bit 0 `fNCRenderingExiled`,
//!       bit 1 `fAllowNCPaint` (`DWMWA_ALLOW_NCPAINT`), bit 2
//!       `fNonClientRTLLayout` (`DWMWA_NONCLIENT_RTL_LAYOUT`), bit 3
//!       `fForceIconicRepresentation` (`DWMWA_FORCE_ICONIC_REPRESENTATION`),
//!       bit 4 `fExcludedFromLivePreview` (`DWMWA_EXCLUDED_FROM_PEEK`),
//!       bit 5 `fHasIconicBitmap` (`DWMWA_HAS_ICONIC_BITMAP`), bit 6
//!       `fTransitionsForceDisabled` (`DWMWA_TRANSITIONS_FORCEDISABLED`),
//!       bit 7 `fVideoOverlayActive`, bit 8 `fForceActiveWindowAppearance`,
//!       bit 9 `fDisallowPeek` (`DWMWA_DISALLOW_PEEK`), bit 10 `fCloakedByApp`
//!       (`DWMWA_CLOAK`), bit 11 `fCloakedByShell`, bit 12
//!       `fFreezeRepresentation` (`DWMWA_FREEZE_REPRESENTATION`), bit 13
//!       `fHolographic`, bit 14 `fExcludedFromDDA`, bit 15 `fPassiveUpdateMode`
//!       (`DWMWA_PASSIVE_UPDATE_MODE`), bit 16 `fUseDarkModeColors`
//!       (`DWMWA_USE_IMMERSIVE_DARK_MODE` / `WCA_USEDARKMODECOLORS`).
//!     - `+0x04` `u32` `nc_rendering_policy` (`DWMWA_NCRENDERING_POLICY`).
//!     - `+0x08` `[u32; 4]` `accent_policy` (`WCA_ACCENT_POLICY`).
//!     - `+0x18` `u64` `hwnd_visual_owner` (`WCA_VISUAL_OWNER`).
//!     - `+0x20` `[u16; 4]` `frame_margin` (`FRAME_MARGIN`).
//! - Retail `win32u.dll` (`22000` ord `1070` SSN `0x1475`, `22621` ord `1073`
//!   SSN `0x1475`, `26100.863` ord `1090` SSN `0x147f`) and `user32.dll`
//!   (`10240` `#1960` `0x33db0`, `26100.712` `#1984` `0x73b50`, `28000.1516`
//!   `#1984` `0x74e00`).

use crate::kernel32::memory;
use crate::misc::dwmapi;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{set_error, window, ws, RECT};
use std::sync::Arc;

/// Exact byte size of Windows 10 `10.0.14393`–`10.0.19041`/`19045`
/// `WINDOWCOMPOSITIONINFO`.
const WINDOW_COMPOSITION_INFO_SIZE: usize = 0x28;

const WS_EX_LAYERED: u32 = 0x0008_0000;
const MAX_ANCESTOR_DEPTH: usize = 64;

/// Retail `10.0.19041.1023` `_GetWindowCompositionInfo` (`0x8e00a`) flags mask.
const WCI_FLAG_MASK: u32 = 0x0001_FFFF;

const WCI_ALLOW_NCPAINT: u32 = 1 << 1;
const WCI_NONCLIENT_RTL_LAYOUT: u32 = 1 << 2;
const WCI_FORCE_ICONIC_REPRESENTATION: u32 = 1 << 3;
const WCI_EXCLUDED_FROM_LIVE_PREVIEW: u32 = 1 << 4;
const WCI_HAS_ICONIC_BITMAP: u32 = 1 << 5;
const WCI_TRANSITIONS_FORCE_DISABLED: u32 = 1 << 6;
const WCI_VIDEO_OVERLAY_ACTIVE: u32 = 1 << 7;
const WCI_DISALLOW_PEEK: u32 = 1 << 9;
const WCI_CLOAKED_BY_APP: u32 = 1 << 10;
const WCI_FREEZE_REPRESENTATION: u32 = 1 << 12;
const WCI_PASSIVE_UPDATE_MODE: u32 = 1 << 15;
const WCI_USE_DARK_MODE_COLORS: u32 = 1 << 16;

const DWMWA_NCRENDERING_POLICY: u32 = 2;
const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
const DWMWA_ALLOW_NCPAINT: u32 = 4;
const DWMWA_NONCLIENT_RTL_LAYOUT: u32 = 6;
const DWMWA_FORCE_ICONIC_REPRESENTATION: u32 = 7;
const DWMWA_HAS_ICONIC_BITMAP: u32 = 10;
const DWMWA_DISALLOW_PEEK: u32 = 11;
const DWMWA_EXCLUDED_FROM_PEEK: u32 = 12;
const DWMWA_CLOAK: u32 = 13;
const DWMWA_FREEZE_REPRESENTATION: u32 = 15;
const DWMWA_PASSIVE_UPDATE_MODE: u32 = 16;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;

/// Windows 10 (`10.0.14393`–`10.0.19041`/`19045`) 40-byte
/// `WINDOWCOMPOSITIONINFO` kernel snapshot layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WindowCompositionInfo {
    flags: u32,
    nc_rendering_policy: u32,
    accent_policy: [u32; 4],
    hwnd_visual_owner: u64,
    frame_margin: [u16; 4],
}
const _: () =
    assert!(std::mem::size_of::<WindowCompositionInfo>() == WINDOW_COMPOSITION_INFO_SIZE);

impl WindowCompositionInfo {
    fn to_le_bytes(self) -> [u8; WINDOW_COMPOSITION_INFO_SIZE] {
        let mut out = [0u8; WINDOW_COMPOSITION_INFO_SIZE];
        out[0x00..0x04].copy_from_slice(&(self.flags & WCI_FLAG_MASK).to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.nc_rendering_policy.to_le_bytes());
        for (i, word) in self.accent_policy.iter().enumerate() {
            let off = 0x08 + i * 4;
            out[off..off + 4].copy_from_slice(&word.to_le_bytes());
        }
        out[0x18..0x20].copy_from_slice(&self.hwnd_visual_owner.to_le_bytes());
        for (i, margin) in self.frame_margin.iter().enumerate() {
            let off = 0x20 + i * 2;
            out[off..off + 2].copy_from_slice(&margin.to_le_bytes());
        }
        out
    }
}

fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

/// 26100.863 win32kfull 229fd0: validate HWND, paired clips, then probe
/// all five rectangles before testing whether this is a top-level window.
pub unsafe extern "win64" fn NtUserSetWindowCompositionTransition(
    hwnd: HWND, target: u32, start: *const RECT, start_clip: *const RECT,
    end: *const RECT, end_clip: *const RECT, aux: *const RECT,
) -> BOOL {
    let saved = crate::teb::last_error();
    let Some(win) = window::get(hwnd as usize) else {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if (start.is_null() && !start_clip.is_null()) || (end.is_null() && !end_clip.is_null()) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Tab-switch uses null components, so no caller geometry survives
    // dispatch to the scheduler. Other storyboard types are unsupported.
    for ptr in [start, start_clip, end, end_clip, aux] {
        if ptr.is_null() {
            continue;
        }
        let mut bytes = [0; 16];
        if (ptr as usize) <= u16::MAX as usize
            || !crate::kernel32::guest::RecordInput::new(ptr as usize, bytes.len())
                .is_some_and(|input| input.copy(ptr.cast(), &mut bytes))
        {
            return fail(err::ERROR_NOACCESS);
        }
    }
    if !dwmapi::dwm132::is_top_level_window(&win) {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    if dwmapi::composition_enabled() && dwmapi::dwm132::on_default_desktop(Some(&win)) {
        if let Err(code) = dwmapi::dwm132::set_tab_target(&win, target) {
            return fail(code);
        }
    }
    crate::teb::set_last_error(saved);
    TRUE
}

/// Retail `win32kfull!IsTopLevelOrLayeredChildWindow` (`10.0.19041.1023` RVA
/// `0x8f5cc`): accepts live top-level windows and live `WS_EX_LAYERED` child
/// windows whose ancestor chain reaches a live non-message-only top-level
/// window. Rejects `DESKTOP_HWND`, message-only windows, destroying windows,
/// and non-layered child windows without invoking any guest callback.
fn resolve_composition_target(hwnd: HWND) -> Option<Arc<window::Window>> {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND {
        return None;
    }
    let win = dwmapi::live_window(hwnd)?;
    let (style, exstyle, mut parent) = {
        let d = win.data();
        if d.message_only || d.destroying {
            return None;
        }
        (d.style, d.exstyle, d.parent)
    };
    if style & ws::CHILD == 0 {
        return Some(win);
    }
    if exstyle & WS_EX_LAYERED == 0 {
        return None;
    }
    let mut prev = h;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        if parent == 0 || parent == window::DESKTOP_HWND || parent == prev {
            return None;
        }
        let anc = window::get(parent)?;
        let (anc_style, anc_parent, anc_msg_only, anc_destroying) = {
            let d = anc.data();
            (d.style, d.parent, d.message_only, d.destroying)
        };
        if anc_msg_only || anc_destroying {
            return None;
        }
        if anc_style & ws::CHILD == 0 {
            return Some(win);
        }
        prev = parent;
        parent = anc_parent;
    }
    None
}

fn snapshot_composition_info(hwnd: HWND, win: &window::Window) -> WindowCompositionInfo {
    const BITS: [(u32, u32); 11] = [
        (DWMWA_ALLOW_NCPAINT, WCI_ALLOW_NCPAINT),
        (DWMWA_NONCLIENT_RTL_LAYOUT, WCI_NONCLIENT_RTL_LAYOUT),
        (DWMWA_FORCE_ICONIC_REPRESENTATION, WCI_FORCE_ICONIC_REPRESENTATION),
        (DWMWA_EXCLUDED_FROM_PEEK, WCI_EXCLUDED_FROM_LIVE_PREVIEW),
        (DWMWA_HAS_ICONIC_BITMAP, WCI_HAS_ICONIC_BITMAP),
        (DWMWA_TRANSITIONS_FORCEDISABLED, WCI_TRANSITIONS_FORCE_DISABLED),
        (DWMWA_DISALLOW_PEEK, WCI_DISALLOW_PEEK),
        (DWMWA_CLOAK, WCI_CLOAKED_BY_APP),
        (DWMWA_FREEZE_REPRESENTATION, WCI_FREEZE_REPRESENTATION),
        (DWMWA_PASSIVE_UPDATE_MODE, WCI_PASSIVE_UPDATE_MODE),
        (DWMWA_USE_IMMERSIVE_DARK_MODE, WCI_USE_DARK_MODE_COLORS),
    ];
    let mut keys = [DWMWA_NCRENDERING_POLICY; BITS.len() + 1];
    keys[1..].copy_from_slice(&BITS.map(|(key, _)| key));
    let values = dwmapi::composition_settings(win, keys);
    let mut flags = 0u32;
    for ((_, bit), &value) in BITS.into_iter().zip(&values[1..]) {
        if value != 0 {
            flags |= bit;
        }
    }
    if super::focus301::video_overlay_active(hwnd) {
        flags |= WCI_VIDEO_OVERLAY_ACTIVE;
    }
    WindowCompositionInfo {
        flags: flags & WCI_FLAG_MASK,
        nc_rendering_policy: values[0],
        accent_policy: dwmapi::get_accent(win),
        hwnd_visual_owner: 0,
        // WCA_EXTENDED_FRAME_BOUNDS is set by the DWM process (14393
        // win32kfull +0x3e0dc). DwmExtendFrameIntoClientArea sets glass
        // margins instead, so it must not populate these border insets.
        frame_margin: [0; 4],
    }
}

/// Queries the live 40-byte Windows 10 (`10.0.14393`–`10.0.19041`/`19045`)
/// `WINDOWCOMPOSITIONINFO` record for a live top-level or `WS_EX_LAYERED` child
/// window (`win32kfull!NtUserGetWindowCompositionInfo`, `10.0.19041.1023` RVA
/// `0x1fc900`).
pub unsafe extern "win64" fn NtUserGetWindowCompositionInfo(
    hwnd: HWND,
    info: *mut u8,
) -> BOOL {
    let addr = info as usize;
    // Retail native x64 ProbeForWrite(info, 0x28, 4) runs BEFORE ValidateHwnd:
    // misalignment raises STATUS_DATATYPE_MISALIGNMENT -> ERROR_NOACCESS (998),
    // and null/unwritable addresses raise STATUS_ACCESS_VIOLATION -> ERROR_NOACCESS (998).
    if addr <= u16::MAX as usize
        || (addr & 3) != 0
        || !memory::guest_io_accessible(addr, WINDOW_COMPOSITION_INFO_SIZE, true)
    {
        return fail(err::ERROR_NOACCESS);
    }

    let Some(win) = resolve_composition_target(hwnd) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };

    let bytes = snapshot_composition_info(hwnd, &win).to_le_bytes();
    if !resolve_composition_target(hwnd).is_some_and(|live| Arc::ptr_eq(&win, &live)) {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    if memory::write_guest_io_bytes(info, &bytes).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{teb, types::S_OK};
    use crate::misc::dwmapi::DwmSetWindowAttribute;
    use crate::misc::gdi32 as gdi;
    use crate::user32::{
        class, defproc, message, named_more, register_typed_host_wndproc, wm, LPARAM, LRESULT,
        MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering};

    const GWL_EXSTYLE: i32 = -20;
    const HWND_MESSAGE: HWND = (-3isize) as HWND;
    const WM_CLOAKED_STATE_CHANGED: u32 = 0x0347;
    const PW_CLIENTONLY: u32 = 1;
    const PM_REMOVE: u32 = 1;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_GUARD: u32 = 0x100;

    #[repr(C)]
    struct CompositionAttrData {
        selector: u32,
        data: *const u8,
        bytes: u32,
    }
    const _: () = assert!(std::mem::size_of::<CompositionAttrData>() == 24);

    #[repr(align(8))]
    struct InfoBuf([u8; WINDOW_COMPOSITION_INFO_SIZE]);

    impl InfoBuf {
        fn filled(byte: u8) -> Self {
            Self([byte; WINDOW_COMPOSITION_INFO_SIZE])
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn decode_info(raw: &[u8; WINDOW_COMPOSITION_INFO_SIZE]) -> WindowCompositionInfo {
        let rd32 = |off: usize| -> u32 {
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
        };
        let rd16 = |off: usize| -> u16 { u16::from_le_bytes([raw[off], raw[off + 1]]) };
        WindowCompositionInfo {
            flags: rd32(0x00),
            nc_rendering_policy: rd32(0x04),
            accent_policy: [rd32(0x08), rd32(0x0C), rd32(0x10), rd32(0x14)],
            hwnd_visual_owner: u64::from_le_bytes([
                raw[0x18], raw[0x19], raw[0x1A], raw[0x1B], raw[0x1C], raw[0x1D], raw[0x1E],
                raw[0x1F],
            ]),
            frame_margin: [rd16(0x20), rd16(0x22), rd16(0x24), rd16(0x26)],
        }
    }

    unsafe fn register_class(name: &str, wndproc: usize) -> Vec<u16> {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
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
        assert_ne!(class::RegisterClassExW(&wc), 0);
        cls
    }

    unsafe fn set_dwm_u32(hwnd: HWND, attr: u32, val: u32) {
        assert_eq!(
            DwmSetWindowAttribute(hwnd, attr, (&val as *const u32).cast::<u8>(), 4),
            S_OK
        );
    }

    #[test]
    fn window_composition_info_layout_and_probe_precedence() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cls = register_class("Trans301ProbeCls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let title = wide_z("probe");
            let top = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::POPUP,
                10,
                10,
                120,
                80,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!top.is_null());

            // 1. Null / low-address pointer fails with ERROR_NOACCESS even with null HWND
            //    (ProbeForWrite precedes ValidateHwnd in retail win32kfull 0x1fc900).
            teb::set_last_error(0);
            assert_eq!(NtUserGetWindowCompositionInfo(null_mut(), null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            teb::set_last_error(0);
            assert_eq!(
                NtUserGetWindowCompositionInfo(top, 0x100usize as *mut u8),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // 2. Native x64 4-byte alignment check (+1, +2, +3) rejects with ERROR_NOACCESS
            //    and leaves the buffer untouched.
            #[repr(align(8))]
            struct AlignedBuf([u8; 64]);
            let mut aligned = AlignedBuf([0x5Au8; 64]);
            for mis in 1..4usize {
                teb::set_last_error(0);
                assert_eq!(
                    NtUserGetWindowCompositionInfo(top, aligned.0.as_mut_ptr().add(mis)),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
                assert!(aligned.0.iter().all(|&b| b == 0x5A));
            }

            // 3. Read-only page and guard/noaccess page straddles reject with ERROR_NOACCESS
            //    without mutating the writable prefix.
            let page_stride = 0x4000usize;
            let region = memory::VirtualAlloc(
                null_mut(),
                page_stride * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let base = region as *mut u8;
            std::ptr::write_bytes(base, 0xCC, page_stride);

            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    base.add(page_stride).cast::<c_void>(),
                    page_stride,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                FALSE
            );
            let straddle = base.add(page_stride - 20);
            assert_eq!((straddle as usize) & 3, 0);
            teb::set_last_error(0);
            assert_eq!(NtUserGetWindowCompositionInfo(top, straddle), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(std::slice::from_raw_parts(straddle, 20)
                .iter()
                .all(|&b| b == 0xCC));

            assert_ne!(
                memory::VirtualProtect(
                    base.add(page_stride).cast::<c_void>(),
                    page_stride,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot
                ),
                FALSE
            );
            teb::set_last_error(0);
            assert_eq!(NtUserGetWindowCompositionInfo(top, straddle), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(std::slice::from_raw_parts(straddle, 20)
                .iter()
                .all(|&b| b == 0xCC));

            assert_ne!(
                memory::VirtualProtect(
                    base.cast::<c_void>(),
                    page_stride,
                    PAGE_READONLY,
                    &mut old_prot
                ),
                FALSE
            );
            teb::set_last_error(0);
            assert_eq!(NtUserGetWindowCompositionInfo(top, base), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_ne!(
                memory::VirtualFree(region, 0, MEM_RELEASE),
                FALSE
            );

            // 4. Invalid/desktop/message-only/non-layered-child handles reject with
            //    ERROR_INVALID_HANDLE (6) without touching the output buffer.
            let mut out = InfoBuf::filled(0xA5);
            let msg_only = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!msg_only.is_null());

            let msg_layered_child = window::CreateWindowExW(
                WS_EX_LAYERED,
                cls.as_ptr(),
                title.as_ptr(),
                ws::CHILD,
                0,
                0,
                16,
                16,
                msg_only,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!msg_layered_child.is_null());

            let plain_child = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::CHILD,
                0,
                0,
                32,
                32,
                top,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!plain_child.is_null());

            for bad in [
                null_mut(),
                0xDEAD_BEEFusize as HWND,
                window::DESKTOP_HWND as HWND,
                msg_only,
                msg_layered_child,
                plain_child,
            ] {
                teb::set_last_error(0);
                assert_eq!(
                    NtUserGetWindowCompositionInfo(bad, out.0.as_mut_ptr()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert!(out.0.iter().all(|&b| b == 0xA5));
            }

            assert_ne!(window::DestroyWindow(plain_child), FALSE);
            assert_ne!(window::DestroyWindow(msg_layered_child), FALSE);
            assert_ne!(window::DestroyWindow(msg_only), FALSE);
            assert_ne!(window::DestroyWindow(top), FALSE);
            assert_ne!(class::UnregisterClassW(cls.as_ptr(), null_mut()), FALSE);
        }
    }

    #[test]
    fn window_composition_info_tracks_live_dwm_attributes_and_print_window_accent() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe extern "win64" fn transparent_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::ERASEBKGND {
                return 1;
            }
            if msg == wm::PAINT {
                let mut ps = std::mem::zeroed::<window::PAINTSTRUCT>();
                let _ = window::BeginPaint(hwnd, &mut ps);
                let _ = window::EndPaint(hwnd, &ps);
                return 0;
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            let wp_handle = register_typed_host_wndproc(transparent_wndproc);
            let cls = register_class("Trans301AttrCls", wp_handle);
            let title = wide_z("attrs");
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::POPUP | ws::VISIBLE,
                20,
                20,
                32,
                32,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            // Fresh top-level window -> all zeroed, LastError preserved.
            let mut raw = InfoBuf::filled(0xFF);
            teb::set_last_error(0x3010_0001);
            assert_eq!(NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(teb::last_error(), 0x3010_0001);
            assert_eq!(decode_info(&raw.0), WindowCompositionInfo::default());

            // Toggle every live DWMWA_* flag bit + NCRENDERING_POLICY.
            set_dwm_u32(hwnd, DWMWA_ALLOW_NCPAINT, 1);
            set_dwm_u32(hwnd, DWMWA_NONCLIENT_RTL_LAYOUT, 1);
            set_dwm_u32(hwnd, DWMWA_FORCE_ICONIC_REPRESENTATION, 1);
            set_dwm_u32(hwnd, DWMWA_EXCLUDED_FROM_PEEK, 1);
            set_dwm_u32(hwnd, DWMWA_HAS_ICONIC_BITMAP, 1);
            set_dwm_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 1);
            set_dwm_u32(hwnd, DWMWA_DISALLOW_PEEK, 1);
            set_dwm_u32(hwnd, DWMWA_CLOAK, 1);
            set_dwm_u32(hwnd, DWMWA_FREEZE_REPRESENTATION, 1);
            set_dwm_u32(hwnd, DWMWA_PASSIVE_UPDATE_MODE, 1);
            set_dwm_u32(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
            set_dwm_u32(hwnd, DWMWA_NCRENDERING_POLICY, 2); // DWMNCRP_ENABLED

            // Set WCA_ACCENT_POLICY = [1, 0, 0xFF224466, 0] (R=0x66, G=0x44, B=0x22).
            let accent = [1u32, 0, 0xFF22_4466, 0];
            let attr_data = CompositionAttrData {
                selector: 19,
                data: accent.as_ptr().cast::<u8>(),
                bytes: 16,
            };
            assert_eq!(
                window::SetWindowCompositionAttribute(
                    hwnd,
                    (&attr_data as *const CompositionAttrData).cast::<u8>()
                ),
                TRUE
            );

            teb::set_last_error(0x3010_0002);
            assert_eq!(NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(teb::last_error(), 0x3010_0002);
            let expected_flags = WCI_ALLOW_NCPAINT
                | WCI_NONCLIENT_RTL_LAYOUT
                | WCI_FORCE_ICONIC_REPRESENTATION
                | WCI_EXCLUDED_FROM_LIVE_PREVIEW
                | WCI_HAS_ICONIC_BITMAP
                | WCI_TRANSITIONS_FORCE_DISABLED
                | WCI_DISALLOW_PEEK
                | WCI_CLOAKED_BY_APP
                | WCI_FREEZE_REPRESENTATION
                | WCI_PASSIVE_UPDATE_MODE
                | WCI_USE_DARK_MODE_COLORS;
            let got = decode_info(&raw.0);
            assert_eq!(got.flags, expected_flags);
            assert_eq!(got.nc_rendering_policy, 2);
            assert_eq!(got.accent_policy, accent);
            assert_eq!(got.hwnd_visual_owner, 0);
            assert_eq!(got.frame_margin, [0; 4]);
            assert_eq!(super::super::NtUserNotifyOverlayWindow(hwnd, TRUE), TRUE);
            assert_eq!(NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(decode_info(&raw.0).flags, expected_flags | WCI_VIDEO_OVERLAY_ACTIVE);
            assert_eq!(super::super::NtUserNotifyOverlayWindow(hwnd, FALSE), TRUE);

            // Verify PrintWindow guest compositor renders the live accent color when NC
            // rendering is enabled (policy 2) and stops when disabled (policy 1).
            set_dwm_u32(hwnd, DWMWA_CLOAK, 0);
            let dc = gdi::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let mut bmi = [0u32; 10];
            bmi[..4].copy_from_slice(&[40, 32, (-32i32) as u32, 0x0020_0001]);
            let mut bits: *mut c_void = null_mut();
            let dib = gdi::CreateDIBSection(
                dc,
                bmi.as_ptr().cast::<u8>(),
                0,
                &mut bits,
                null_mut(),
                0,
            );
            assert!(dib != 0 && !bits.is_null());
            let old = gdi::SelectObject(dc, dib);
            std::ptr::write_bytes(bits.cast::<u8>(), 0, 32 * 32 * 4);
            assert_eq!(window::PrintWindow(hwnd, dc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(dc, 8, 8), 0x0022_4466);

            // Disable NC rendering via WCA_NCRENDERING_POLICY (2) = 1.
            let ncrp_disabled = 1u32;
            let ncrp_req = CompositionAttrData {
                selector: 2,
                data: (&ncrp_disabled as *const u32).cast::<u8>(),
                bytes: 4,
            };
            assert_eq!(
                window::SetWindowCompositionAttribute(
                    hwnd,
                    (&ncrp_req as *const CompositionAttrData).cast::<u8>()
                ),
                TRUE
            );
            assert_eq!(NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()), TRUE);
            let got2 = decode_info(&raw.0);
            assert_eq!(got2.nc_rendering_policy, 1);
            assert_eq!(got2.flags & WCI_CLOAKED_BY_APP, 0);
            std::ptr::write_bytes(bits.cast::<u8>(), 0, 32 * 32 * 4);
            assert_eq!(window::PrintWindow(hwnd, dc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(dc, 8, 8), 0);

            // Clear dark mode via WCA_USEDARKMODECOLORS (26) = 0 and clear accent.
            let zero = 0u32;
            let dark_req = CompositionAttrData {
                selector: 26,
                data: (&zero as *const u32).cast::<u8>(),
                bytes: 4,
            };
            assert_eq!(
                window::SetWindowCompositionAttribute(
                    hwnd,
                    (&dark_req as *const CompositionAttrData).cast::<u8>()
                ),
                TRUE
            );
            let clear_accent = [0u32; 4];
            let clear_accent_req = CompositionAttrData {
                selector: 19,
                data: clear_accent.as_ptr().cast::<u8>(),
                bytes: 16,
            };
            assert_eq!(
                window::SetWindowCompositionAttribute(
                    hwnd,
                    (&clear_accent_req as *const CompositionAttrData).cast::<u8>()
                ),
                TRUE
            );
            assert_eq!(NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()), TRUE);
            let got3 = decode_info(&raw.0);
            assert_eq!(got3.flags & WCI_USE_DARK_MODE_COLORS, 0);
            assert_eq!(got3.accent_policy, [0; 4]);

            let _ = gdi::SelectObject(dc, old);
            let _ = gdi::DeleteObject(dib);
            let _ = gdi::DeleteDC(dc);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            teb::set_last_error(0);
            assert_eq!(NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_ne!(class::UnregisterClassW(cls.as_ptr(), null_mut()), FALSE);
        }
    }

    #[test]
    fn window_composition_info_layered_child_and_reentrant_cloak_event() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static REENT_MASK: AtomicU32 = AtomicU32::new(0);
        static REENT_OK: AtomicU32 = AtomicU32::new(0);

        unsafe extern "win64" fn reent_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            let mut raw = InfoBuf::filled(0xEE);
            if msg == wm::NCCREATE {
                REENT_MASK.fetch_or(1 << 0, Ordering::SeqCst);
                teb::set_last_error(0x3011_0001);
                if NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()) == TRUE
                    && teb::last_error() == 0x3011_0001
                    && decode_info(&raw.0).flags == 0
                {
                    REENT_OK.fetch_or(1 << 0, Ordering::SeqCst);
                }
            } else if msg == wm::CREATE {
                REENT_MASK.fetch_or(1 << 1, Ordering::SeqCst);
                teb::set_last_error(0x3011_0002);
                if NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()) == TRUE
                    && teb::last_error() == 0x3011_0002
                    && decode_info(&raw.0).flags == 0
                {
                    REENT_OK.fetch_or(1 << 1, Ordering::SeqCst);
                }
            } else if msg == WM_CLOAKED_STATE_CHANGED {
                let bit = if wp != 0 { 1 << 2 } else { 1 << 3 };
                REENT_MASK.fetch_or(bit, Ordering::SeqCst);
                teb::set_last_error(0x3011_0003);
                if NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()) == TRUE
                    && teb::last_error() == 0x3011_0003
                {
                    let cloaked = (decode_info(&raw.0).flags & WCI_CLOAKED_BY_APP) != 0;
                    if cloaked == (wp != 0) {
                        REENT_OK.fetch_or(bit, Ordering::SeqCst);
                    }
                }
                return 0;
            } else if msg == wm::DESTROY {
                REENT_MASK.fetch_or(1 << 4, Ordering::SeqCst);
                teb::set_last_error(0);
                if NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()) == FALSE
                    && teb::last_error() == err::ERROR_INVALID_HANDLE
                {
                    REENT_OK.fetch_or(1 << 4, Ordering::SeqCst);
                }
            } else if msg == wm::NCDESTROY {
                REENT_MASK.fetch_or(1 << 5, Ordering::SeqCst);
                teb::set_last_error(0);
                if NtUserGetWindowCompositionInfo(hwnd, raw.0.as_mut_ptr()) == FALSE
                    && teb::last_error() == err::ERROR_INVALID_HANDLE
                {
                    REENT_OK.fetch_or(1 << 5, Ordering::SeqCst);
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        REENT_MASK.store(0, Ordering::SeqCst);
        REENT_OK.store(0, Ordering::SeqCst);

        unsafe {
            let wp_handle = register_typed_host_wndproc(reent_wndproc);
            let cls = register_class("Trans301ReentCls", wp_handle);
            let child_cls = register_class("Trans301ChildCls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let title = wide_z("reent");
            let parent = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::POPUP,
                0,
                0,
                100,
                100,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null());
            assert_eq!(named_more::RegisterCloakedNotification(parent, TRUE), TRUE);

            let child = window::CreateWindowExW(
                0,
                child_cls.as_ptr(),
                title.as_ptr(),
                ws::CHILD,
                0,
                0,
                40,
                40,
                parent,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!child.is_null());

            // Non-layered child rejected until WS_EX_LAYERED is added.
            let mut raw = InfoBuf::filled(0);
            assert_eq!(NtUserGetWindowCompositionInfo(child, raw.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            let _ = window::SetWindowLongW(child, GWL_EXSTYLE, WS_EX_LAYERED as i32);
            assert_eq!(NtUserGetWindowCompositionInfo(child, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(decode_info(&raw.0).flags, 0);

            // Cloaking parent fires WM_CLOAKED_STATE_CHANGED (0x0347) and sets parent's
            // WCI_CLOAKED_BY_APP without mutating child's own WCI_CLOAKED_BY_APP bit.
            set_dwm_u32(parent, DWMWA_CLOAK, 1);
            let mut msg = std::mem::zeroed::<MSG>();
            while message::PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != FALSE {
                let _ = message::DispatchMessageW(&msg);
            }
            assert_eq!(NtUserGetWindowCompositionInfo(parent, raw.0.as_mut_ptr()), TRUE);
            assert_ne!(decode_info(&raw.0).flags & WCI_CLOAKED_BY_APP, 0);
            assert_eq!(NtUserGetWindowCompositionInfo(child, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(decode_info(&raw.0).flags & WCI_CLOAKED_BY_APP, 0);

            set_dwm_u32(child, DWMWA_ALLOW_NCPAINT, 1);
            assert_eq!(NtUserGetWindowCompositionInfo(child, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(decode_info(&raw.0).flags, WCI_ALLOW_NCPAINT);
            assert_eq!(NtUserGetWindowCompositionInfo(parent, raw.0.as_mut_ptr()), TRUE);
            assert_eq!(decode_info(&raw.0).flags & WCI_ALLOW_NCPAINT, 0);

            // Uncloak parent -> delivers WM_CLOAKED_STATE_CHANGED(0).
            set_dwm_u32(parent, DWMWA_CLOAK, 0);
            while message::PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != FALSE {
                let _ = message::DispatchMessageW(&msg);
            }

            // Clearing WS_EX_LAYERED makes child ineligible again.
            let _ = window::SetWindowLongW(child, GWL_EXSTYLE, 0);
            assert_eq!(NtUserGetWindowCompositionInfo(child, raw.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert_ne!(window::DestroyWindow(child), FALSE);
            assert_ne!(window::DestroyWindow(parent), FALSE);

            // All 6 reentrant hooks (NCCREATE, CREATE, CLOAK=1, CLOAK=0, DESTROY, NCDESTROY)
            // ran and verified exact composition state.
            assert_eq!(REENT_MASK.load(Ordering::SeqCst), 0x3F);
            assert_eq!(REENT_OK.load(Ordering::SeqCst), 0x3F);
            assert_ne!(class::UnregisterClassW(child_cls.as_ptr(), null_mut()), FALSE);
            assert_ne!(class::UnregisterClassW(cls.as_ptr(), null_mut()), FALSE);
        }
    }

    #[test]
    fn window_composition_info_cross_thread_queries() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cls = register_class("Trans301MtCls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let title = wide_z("mt");
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::POPUP,
                0,
                0,
                64,
                64,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            set_dwm_u32(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
            set_dwm_u32(hwnd, DWMWA_NCRENDERING_POLICY, 2);

            let raw_hwnd = hwnd as usize;
            let worker = std::thread::spawn(move || {
                let mut raw = InfoBuf::filled(0);
                for _ in 0..32 {
                    teb::set_last_error(0x3012_0001);
                    assert_eq!(
                        NtUserGetWindowCompositionInfo(raw_hwnd as HWND, raw.0.as_mut_ptr()),
                        TRUE
                    );
                    assert_eq!(teb::last_error(), 0x3012_0001);
                    let got = decode_info(&raw.0);
                    assert_eq!(got.nc_rendering_policy, 2);
                    assert_ne!(got.flags & WCI_USE_DARK_MODE_COLORS, 0);
                }
            });
            for i in 0..32u32 {
                set_dwm_u32(hwnd, DWMWA_ALLOW_NCPAINT, i & 1);
            }
            worker.join().unwrap();

            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            assert_ne!(class::UnregisterClassW(cls.as_ptr(), null_mut()), FALSE);
        }
    }
}
