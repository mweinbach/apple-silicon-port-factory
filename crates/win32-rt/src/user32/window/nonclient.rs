//! Guest frame input and placement. Command routing follows Wine 12.0-rc2
//! dlls/win32u/defwnd.c, copyright 1993, 1996 Alexandre Julliard, 1995
//! Alex Korobka and 2022 Jacek Caban for CodeWeavers, LGPL-2.1-or-later.
//! Screen-space TITLEBARINFOEX and arrangement states follow the Win32
//! WM_GETTITLEBARINFOEX and IsWindowArranged contracts.
//!
//! Capture is driven by the window's existing owner queue. Never run a
//! nested AppKit loop or call a guest procedure with a window lock held.

use super::*;

const WM_GETTITLEBARINFOEX: u32 = 0x033f;
const WM_NCMOUSEMOVE: u32 = 0x00a0;
const WM_NCLBUTTONDOWN: u32 = 0x00a1;
const WM_NCLBUTTONUP: u32 = 0x00a2;
const WM_NCLBUTTONDBLCLK: u32 = 0x00a3;
const WM_NCRBUTTONDOWN: u32 = 0x00a4;
const WM_NCRBUTTONUP: u32 = 0x00a5;
const WM_CONTEXTMENU: u32 = 0x007b;
const WM_CANCELMODE: u32 = 0x001f;
const WM_SIZING: u32 = 0x0214;
const WM_MOVING: u32 = 0x0216;
const CS_NOCLOSE: u32 = 0x200;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct TitleBarInfoEx {
    pub size: u32,
    pub title: RECT,
    pub state: [u32; 6],
    pub buttons: [RECT; 6],
}
const _: () = assert!(std::mem::size_of::<TitleBarInfoEx>() == 140);

unsafe fn close_enabled(w: &Window) -> bool {
    if w.class.style.load(Ordering::Relaxed) & CS_NOCLOSE != 0 {
        return false;
    }
    let menu = misc::GetSystemMenu(w.hwnd as HWND, FALSE);
    menu != 0 && misc::GetMenuState(menu, defproc::SC_CLOSE as u32, 0) & 3 == 0
}

unsafe fn title_info(hwnd: usize, wp: WPARAM, lp: LPARAM) {
    const INVISIBLE: u32 = 0x8000;
    const OFFSCREEN: u32 = 0x10000;
    const UNAVAILABLE: u32 = 1;
    const PRESSED: u32 = 8;
    const FOCUSABLE: u32 = 0x0010_0000;
    let out = lp as *mut TitleBarInfoEx;
    let size = std::mem::size_of::<TitleBarInfoEx>() as u32;
    if wp != 0 || out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return;
    }
    if !guest_buffer(out.cast::<u32>(), 1, false) {
        return;
    }
    if out.cast::<u32>().read_unaligned() != size {
        set_error(e::INVALID_PARAMETER);
        return;
    }
    let Some(w) = require(hwnd) else { return };
    if !guest_buffer(out, 1, true) {
        return;
    }
    let Some(rects) = screen_rects(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return;
    };
    let (enabled, pressed, minimized) = {
        let d = w.data();
        (d.enabled, d.pressed_caption, d.minimized)
    };
    let mut result = TitleBarInfoEx {
        size,
        state: [INVISIBLE; 6],
        ..TitleBarInfoEx::default()
    };
    let style = rects.style;
    let exstyle = rects.exstyle;
    if let Some(caption) = hit::caption_bounds(rects.outer, rects.client, style, exstyle) {
        let parts = hit::caption_parts(hwnd, caption, style, exstyle);
        result.title = parts.title;
        result.buttons = parts.buttons;
        let visibility = if minimized || IsWindowVisible(hwnd as HWND) == FALSE {
            OFFSCREEN
        } else {
            0
        };
        result.state[0] = FOCUSABLE | visibility;
        for (i, _) in hit::CAPTION_BUTTONS {
            if parts.buttons[i] == RECT::default() {
                continue;
            }
            let available = enabled
                && match i {
                    2 => style & ws::MINIMIZEBOX != 0,
                    3 => style & ws::MAXIMIZEBOX != 0,
                    5 => close_enabled(&w),
                    _ => true,
                };
            result.state[i] = visibility
                | if !available {
                    UNAVAILABLE
                } else if pressed == i {
                    PRESSED
                } else {
                    0
                };
        }
    }
    out.write_unaligned(result);
}

#[derive(Clone, Copy)]
pub(crate) struct SizingSession {
    pub drag_id: usize,
    pub generation: u64,
    pub start_monitor: usize,
}

#[derive(Clone)]
pub(crate) struct CustomDockSession {
    pub reg_seq: u64,
    pub custom_target: std::sync::Weak<Window>,
    pub custom_hwnd: usize,
    pub registrar_tid: u32,
    pub desktop_gen: u64,
    pub callout_gen: u64,
    pub pending_query: bool,
    pub called: bool,
    pub has_hit_region: bool,
    pub inside_hit_region: bool,
    pub hit_rect: RECT,
    pub preview_rect: Option<RECT>,
}

#[derive(Clone)]
pub(crate) struct ActiveMoveDrag {
    pub window: Arc<Window>,
    pub hwnd: usize,
    pub tid: u32,
    pub drag_id: usize,
    pub is_mouse_move: bool,
    pub move_with_arrangement: bool,
    pub custom_dock: Option<CustomDockSession>,
}

#[derive(Clone)]
struct Drag {
    // WMSZ_LEFT through WMSZ_BOTTOMRIGHT, or zero for a move.
    edge: usize,
    keyboard: bool,
    origin: POINT,
    original: RECT,
    normal: RECT,
    arranged: Option<RECT>,
    min: POINT,
    max: POINT,
    entered: bool,
    sizing: Option<SizingSession>,
    custom_dock: Option<CustomDockSession>,
}

#[derive(Clone)]
enum Action {
    Button { index: usize, hit: LRESULT },
    Drag(Drag),
    ChooseSize,
    Context,
}

#[derive(Clone)]
pub(super) struct Gesture {
    id: usize,
    last: POINT,
    action: Action,
}

pub(in crate::user32) fn move_size_window(tid: u32) -> usize {
    let hwnd = input::capture_window();
    if hwnd != 0
        && get(hwnd).is_some_and(|w| {
            w.tid == tid
                && matches!(
                    w.data().gesture.as_ref().map(|g| &g.action),
                    Some(Action::Drag(Drag { entered: true, .. }) | Action::ChooseSize)
                )
        })
    {
        hwnd
    } else {
        0
    }
}

pub(crate) fn active_move_drag_for_thread(tid: u32) -> Option<ActiveMoveDrag> {
    let hwnd = input::capture_window();
    if hwnd == 0 {
        return None;
    }
    let w = get(hwnd)?;
    if w.tid != tid {
        return None;
    }
    let d = w.data();
    if d.destroying {
        return None;
    }
    let g = d.gesture.as_ref()?;
    let Action::Drag(ref drag) = g.action else {
        return None;
    };
    if !drag.entered {
        return None;
    }
    Some(ActiveMoveDrag {
        hwnd: w.hwnd,
        tid: w.tid,
        drag_id: g.id,
        is_mouse_move: drag.edge == 0 && !drag.keyboard,
        move_with_arrangement: can_move_with_arrangement(&d),
        custom_dock: drag.custom_dock.clone(),
        window: w.clone(),
    })
}

pub(crate) fn is_active_move_drag(hwnd: usize, id: usize) -> bool {
    if hwnd == 0 || input::capture_window() != hwnd {
        return false;
    }
    let Some(w) = get(hwnd) else {
        return false;
    };
    let d = w.data();
    !d.destroying
        && d.gesture.as_ref().is_some_and(|g| {
            g.id == id
                && matches!(
                    g.action,
                    Action::Drag(ref drag) if drag.entered && drag.edge == 0 && !drag.keyboard
                )
        })
}

pub unsafe extern "win64" fn IsWindowArranged(hwnd: HWND) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    let d = w.data();
    (!d.maximized && !d.minimized && d.arranged == Some(d.rect)) as BOOL
}

// Microsoft Learn WINDOWCOMPOSITIONATTRIBDATA has a DWORD selector, a
// pointer and a UINT byte count. Win64 inserts padding around the pointer.
#[repr(C)]
struct CompositionAttribute {
    selector: u32,
    data: *const u8,
    bytes: u32,
}
const _: () = assert!(std::mem::size_of::<CompositionAttribute>() == 24);

pub unsafe extern "win64" fn SetWindowCompositionAttribute(hwnd: HWND, data: *const u8) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if data.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let data = data.cast::<CompositionAttribute>();
    if !guest_buffer(data, 1, false) {
        return FALSE;
    }
    let request = data.read_unaligned();
    if request.data.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let virtual_frame = {
        let d = w.data();
        !d.native && !d.native_control && !d.message_only && !d.destroying
    };
    if virtual_frame && request.selector == 19 && request.bytes == 16 {
        let policy = request.data.cast::<[u32; 4]>();
        if !guest_buffer(policy, 1, false) {
            return FALSE;
        }
        if !crate::misc::dwmapi::set_accent(&w, policy.read_unaligned()) {
            set_error(e::NOT_SUPPORTED);
            return FALSE;
        }
        return TRUE;
    }
    // WCA_NCRENDERING_POLICY, WCA_NONCLIENT_RTL_LAYOUT and
    // WCA_USEDARKMODECOLORS affect the guest frame directly. No native
    // capture exclusion, acrylic blur or host compositor is implied.
    if !virtual_frame || !matches!(request.selector, 2 | 6 | 26) {
        log::warn!(
            "SetWindowCompositionAttribute unsupported selector={} virtual_frame={virtual_frame}",
            request.selector
        );
        set_error(e::NOT_SUPPORTED);
        return FALSE;
    }
    if request.bytes != 4 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let value = request.data.cast::<u32>();
    if !guest_buffer(value, 1, false) {
        return FALSE;
    }
    let hr =
        crate::misc::dwmapi::set_caption_attribute(hwnd, request.selector, value.read_unaligned());
    if hr < 0 {
        set_error(if hr == E_INVALIDARG {
            e::INVALID_PARAMETER
        } else {
            e::INVALID_WINDOW_HANDLE
        });
        return FALSE;
    }
    TRUE
}

fn point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

fn packed(p: POINT) -> LPARAM {
    make_long(p.x, p.y)
}

fn current(w: &Window, id: usize) -> bool {
    input::capture_window() == w.hwnd
        && exists(w.hwnd)
        && w.data().gesture.as_ref().is_some_and(|g| g.id == id)
}

unsafe fn capture(w: &Window, at: POINT, action: Action) -> Option<usize> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let hwnd = w.hwnd;
    if w.data().gesture.is_some() {
        return None;
    }
    input::SetCapture(hwnd as HWND);
    if input::capture_window() != hwnd || !exists(hwnd) {
        return None;
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut d = w.data();
    if d.gesture.is_some() {
        return None;
    }
    if d.destroying || !d.enabled || !d.visible {
        drop(d);
        input::ReleaseCapture();
        return None;
    }
    let button_index = match action {
        Action::Button { index, .. } => Some(index),
        _ => None,
    };
    d.gesture = Some(Gesture {
        id,
        last: at,
        action,
    });
    if let Some(index) = button_index {
        d.pressed_caption = index;
        drop(d);
        drawing::default_nc_paint(hwnd, 1);
    }
    Some(id)
}

fn can_drag(w: &Window, sizing: bool) -> bool {
    let (native, minimized, maximized, style) = {
        let d = w.data();
        (
            d.native || d.native_control,
            d.minimized,
            d.maximized,
            d.style,
        )
    };
    !native
        && !minimized
        && !maximized
        && (!sizing || (style & ws::THICKFRAME != 0 && style & ws::CAPTION != ws::DLGFRAME))
        && single_surface_top_level_rect(style).is_none()
}

fn middle(rect: RECT) -> POINT {
    POINT {
        x: ((i64::from(rect.left) + i64::from(rect.right)) / 2) as i32,
        y: ((i64::from(rect.top) + i64::from(rect.bottom)) / 2) as i32,
    }
}

// Bare SC_SIZE waits for an arrow or a pointer at a resize border.
// Keep capture through edge selection without moving the host cursor.
unsafe fn choose_edge(w: &Window, id: usize, edge: usize, origin: POINT, keyboard: bool) {
    if !current(w, id) {
        return;
    }
    {
        let mut d = w.data();
        if !d
            .gesture
            .as_ref()
            .is_some_and(|g| g.id == id && matches!(g.action, Action::ChooseSize))
        {
            return;
        }
        d.gesture = None;
    }
    begin_drag(w, edge, origin, keyboard);
    if input::capture_window() == w.hwnd && w.data().gesture.is_none() {
        input::ReleaseCapture();
    }
}

unsafe fn begin_drag(w: &Window, edge: usize, origin: POINT, keyboard: bool) {
    if !can_drag(w, edge != 0) {
        return;
    }
    let Some(original) = window_rect_screen(w.hwnd) else {
        return;
    };
    let (style, exstyle, normal, arranged) = {
        let d = w.data();
        (d.style, d.exstyle, d.normal, d.arranged)
    };
    let mut limits = default_minmax(style, exstyle);
    let drag = Drag {
        edge,
        keyboard,
        origin,
        original,
        normal: if arranged.is_some() { normal } else { original },
        arranged,
        min: limits.min_track,
        max: limits.max_track,
        entered: false,
        sizing: None,
        custom_dock: None,
    };
    let Some(id) = capture(w, origin, Action::Drag(drag)) else {
        return;
    };
    send_message(
        w.hwnd,
        wm::GETMINMAXINFO,
        0,
        std::ptr::addr_of_mut!(limits) as LPARAM,
    );
    if !current(w, id) {
        return;
    }
    {
        let mut d = w.data();
        let Some(g) = d.gesture.as_mut().filter(|g| g.id == id) else {
            return;
        };
        let Action::Drag(ref mut drag) = g.action else {
            return;
        };
        drag.min = POINT {
            x: limits.min_track.x.max(1),
            y: limits.min_track.y.max(1),
        };
        drag.max = POINT {
            x: limits.max_track.x.max(drag.min.x),
            y: limits.max_track.y.max(drag.min.y),
        };
        drag.entered = true;
    }
    send_message(w.hwnd, wm::ENTERSIZEMOVE, 0, 0);
    if edge != 0 && arranged.is_some() && current(w, id) && IsWindowArranged(w.hwnd as HWND) != 0 {
        crate::misc::win32u::on_begin_size_drag(w.hwnd, id, edge, keyboard);
    }
}

fn with_size_drag<T>(w: &Window, f: impl FnOnce(usize, &mut Drag) -> T) -> Option<T> {
    if input::capture_window() != w.hwnd {
        return None;
    }
    let mut d = w.data();
    if d.destroying { return None; }
    let g = d.gesture.as_mut()?;
    match &mut g.action {
        Action::Drag(drag) if drag.entered && drag.edge != 0 => Some(f(g.id, drag)),
        _ => None,
    }
}

pub(crate) fn bind_sizing(w: &Window, session: SizingSession) {
    with_size_drag(w, |id, drag| {
        if id == session.drag_id { drag.sizing = Some(session); }
    });
}

pub(crate) fn sizing_session(w: &Window) -> Option<SizingSession> {
    with_size_drag(w, |_, drag| drag.sizing).flatten()
}

pub(crate) fn update_drag_track_limits(w: &Window, session: SizingSession, max: POINT, min: POINT) -> bool {
    with_size_drag(w, |id, drag| {
        if id != session.drag_id || drag.sizing.map(|s| s.generation) != Some(session.generation) {
            return false;
        }
        let lo = POINT { x: drag.min.x.max(min.x), y: drag.min.y.max(min.y) };
        let hi = POINT { x: drag.max.x.min(max.x), y: drag.max.y.min(max.y) };
        if lo.x > hi.x || lo.y > hi.y {
            return false;
        }
        drag.min = lo;
        drag.max = hi;
        true
    }).unwrap_or(false)
}

fn with_mouse_move_drag<T>(
    w: &Window,
    drag_id: usize,
    f: impl FnOnce(&mut Drag) -> T,
) -> Option<T> {
    if input::capture_window() != w.hwnd {
        return None;
    }
    let mut d = w.data();
    if d.destroying {
        return None;
    }
    let g = d.gesture.as_mut().filter(|g| g.id == drag_id)?;
    match &mut g.action {
        Action::Drag(drag) if drag.entered && drag.edge == 0 && !drag.keyboard => Some(f(drag)),
        _ => None,
    }
}

pub(crate) fn bind_custom_dock(
    w: &Window,
    drag_id: usize,
    session: CustomDockSession,
    replaced_dead: Option<&std::sync::Weak<Window>>,
) -> bool {
    if input::capture_window() != w.hwnd {
        return false;
    }
    let mut d = w.data();
    if d.destroying || !can_move_with_arrangement(&d) {
        return false;
    }
    let Some(g) = d.gesture.as_mut().filter(|g| g.id == drag_id) else {
        return false;
    };
    let Action::Drag(ref mut drag) = g.action else {
        return false;
    };
    if !drag.entered || drag.edge != 0 || drag.keyboard {
        return false;
    }
    if let Some(ref cur) = drag.custom_dock {
        let same_target = cur.custom_target.ptr_eq(&session.custom_target);
        let replacing_dead = replaced_dead.is_some_and(|dead| cur.custom_target.ptr_eq(dead));
        if !same_target && !replacing_dead {
            return false;
        }
    }
    drag.custom_dock = Some(session);
    true
}

pub(crate) fn custom_dock_session(w: &Window, drag_id: usize) -> Option<CustomDockSession> {
    with_mouse_move_drag(w, drag_id, |drag| drag.custom_dock.clone()).flatten()
}

pub(crate) fn update_custom_dock_session<T>(
    w: &Window,
    drag_id: usize,
    f: impl FnOnce(&mut Option<CustomDockSession>) -> T,
) -> Option<T> {
    with_mouse_move_drag(w, drag_id, |drag| f(&mut drag.custom_dock))
}

fn proposed(drag: &Drag, p: POINT) -> Option<RECT> {
    let mut rect = drag.original;
    let dx = p.x.checked_sub(drag.origin.x)?;
    let dy = p.y.checked_sub(drag.origin.y)?;
    if drag.edge == 0 {
        if drag.arranged.is_some() {
            // Pulling a snapped window away restores its old size with
            // the same fraction of the title bar under the pointer.
            let width = drag.normal.right.checked_sub(drag.normal.left)?;
            let height = drag.normal.bottom.checked_sub(drag.normal.top)?;
            let span = i64::from(rect.right) - i64::from(rect.left);
            if span <= 0 || width <= 0 || height <= 0 {
                return None;
            }
            let fraction = (i64::from(drag.origin.x) - i64::from(rect.left)).clamp(0, span);
            rect.left =
                p.x.checked_sub((fraction * i64::from(width) / span) as i32)?;
            rect.top = rect.top.checked_add(dy)?;
            rect.right = rect.left.checked_add(width)?;
            rect.bottom = rect.top.checked_add(height)?;
        } else {
            rect.left = rect.left.checked_add(dx)?;
            rect.right = rect.right.checked_add(dx)?;
            rect.top = rect.top.checked_add(dy)?;
            rect.bottom = rect.bottom.checked_add(dy)?;
        }
    } else {
        let width = rect.right.checked_sub(rect.left)?;
        let height = rect.bottom.checked_sub(rect.top)?;
        match drag.edge {
            1 | 4 | 7 => {
                let width = width.saturating_sub(dx).clamp(drag.min.x, drag.max.x);
                rect.left = rect.right.checked_sub(width)?;
            }
            2 | 5 | 8 => {
                let width = width.saturating_add(dx).clamp(drag.min.x, drag.max.x);
                rect.right = rect.left.checked_add(width)?;
            }
            _ => {}
        }
        match drag.edge {
            3..=5 => {
                let height = height.saturating_sub(dy).clamp(drag.min.y, drag.max.y);
                rect.top = rect.bottom.checked_sub(height)?;
            }
            6..=8 => {
                let height = height.saturating_add(dy).clamp(drag.min.y, drag.max.y);
                rect.bottom = rect.top.checked_add(height)?;
            }
            _ => {}
        }
    }
    Some(rect)
}

unsafe fn apply(w: &Window, mut rect: RECT) -> bool {
    let parent = w.data().parent;
    if parent != 0
        && map_points(
            std::ptr::null_mut(),
            parent as HWND,
            std::ptr::addr_of_mut!(rect).cast(),
            2,
        )
        .is_none()
    {
        return false;
    }
    let Some(width) = rect.right.checked_sub(rect.left) else {
        return false;
    };
    let Some(height) = rect.bottom.checked_sub(rect.top) else {
        return false;
    };
    width > 0
        && height > 0
        && SetWindowPos(
            w.hwnd as HWND,
            std::ptr::null_mut(),
            rect.left,
            rect.top,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        ) != FALSE
}

fn can_move_with_arrangement(d: &WinData) -> bool {
    let required = ws::THICKFRAME | ws::MAXIMIZEBOX;
    !crate::macos::single_surface_mode()
        && d.style & required == required
        && d.style & ws::CHILD == 0
        && d.exstyle & ws::EX_TOOLWINDOW == 0
        && d.owner == 0
        && !d.native
        && d.visible
        && !d.maximized
        && !d.minimized
        && !d.destroying
}

fn snap_target(w: &Window, drag: &Drag, p: POINT) -> Option<RECT> {
    if drag.edge != 0 || p == drag.origin || !can_move_with_arrangement(&w.data()) {
        return None;
    }
    let monitors = crate::user32::monitor::guest_monitors(false);
    let monitor = monitors.iter().find(|m| m.rect.contains(p.x, p.y))?;
    let mut target = monitor.work;
    let middle = (i64::from(target.left) + i64::from(target.right)).div_euclid(2) as i32;
    if p.x <= monitor.rect.left {
        target.right = middle;
    } else if p.x == monitor.rect.right.checked_sub(1)? {
        target.left = middle;
    } else {
        return None;
    }
    let width = target.right.checked_sub(target.left)?;
    let height = target.bottom.checked_sub(target.top)?;
    ((drag.min.x..=drag.max.x).contains(&width) && (drag.min.y..=drag.max.y).contains(&height))
        .then_some(target)
}

unsafe fn motion(w: &Arc<Window>, id: usize, p: POINT) {
    if !current(w, id) {
        return;
    }
    let action = {
        let mut d = w.data();
        let Some(g) = d.gesture.as_mut().filter(|g| g.id == id) else {
            return;
        };
        if g.last == p {
            return;
        }
        g.last = p;
        g.action.clone()
    };
    match action {
        Action::Button { index, hit: code } => {
            let inside = hit::default_hit_test(w.hwnd, p) == code;
            let pressed = if inside { index } else { 0 };
            let mut d = w.data();
            if d.pressed_caption != pressed && d.gesture.as_ref().is_some_and(|g| g.id == id) {
                d.pressed_caption = pressed;
                drop(d);
                drawing::default_nc_paint(w.hwnd, 1);
            }
        }
        Action::Drag(drag) if drag.entered => {
            let Some(mut rect) = proposed(&drag, p) else {
                return;
            };
            let msg = if drag.edge == 0 { WM_MOVING } else { WM_SIZING };
            send_message(
                w.hwnd,
                msg,
                drag.edge,
                std::ptr::addr_of_mut!(rect) as LPARAM,
            );
            // A callback may change the rectangle, dispatch a subsequent
            // event, transfer capture, or destroy the dragged window.
            if current(w, id) && w.data().gesture.as_ref().is_some_and(|g| g.last == p) {
                apply(w, rect);
                if drag.edge == 0
                    && !drag.keyboard
                    && current(w, id)
                    && w.data().gesture.as_ref().is_some_and(|g| g.last == p)
                {
                    let arrangeable = can_move_with_arrangement(&w.data());
                    if arrangeable {
                        crate::misc::win32u::on_move_drag_motion(w, id, p, drag.min, drag.max);
                    } else {
                        let _ = update_custom_dock_session(w, id, |slot| *slot = None);
                    }
                }
            }
        }
        Action::ChooseSize => {
            let code = send_message(w.hwnd, wm::NCHITTEST, 0, packed(p));
            if (hit::HTLEFT..=hit::HTBOTTOMRIGHT).contains(&code) {
                choose_edge(w, id, (code - hit::HTLEFT + 1) as usize, p, false);
            }
        }
        Action::Drag(_) | Action::Context => {}
    }
}

unsafe fn button_command(w: &Window, index: usize) -> Option<usize> {
    let (style, exstyle, minimized, maximized) = {
        let d = w.data();
        if d.style & ws::SYSMENU == 0 || !d.enabled || !d.visible || d.destroying {
            return None;
        }
        (d.style, d.exstyle, d.minimized, d.maximized)
    };
    let tool = exstyle & ws::EX_TOOLWINDOW != 0;
    match index {
        2 if !tool && style & ws::MINIMIZEBOX != 0 => Some(if minimized {
            defproc::SC_RESTORE
        } else {
            defproc::SC_MINIMIZE
        }),
        3 if !tool && style & ws::MAXIMIZEBOX != 0 => Some(if maximized {
            defproc::SC_RESTORE
        } else {
            defproc::SC_MAXIMIZE
        }),
        4 if !tool && exstyle & 0x400 != 0 && style & (ws::MINIMIZEBOX | ws::MAXIMIZEBOX) == 0 => {
            Some(defproc::SC_CONTEXTHELP)
        }
        5 if close_enabled(w) => Some(defproc::SC_CLOSE),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Finish {
    Accept,
    Cancel,
    LostCapture,
}

unsafe fn finish(w: &Arc<Window>, id: usize, why: Finish) {
    let hwnd = w.hwnd;
    let g = {
        let mut d = w.data();
        if !d.gesture.as_ref().is_some_and(|g| g.id == id) {
            return;
        }
        let g = d.gesture.take().unwrap();
        d.pressed_caption = 0;
        g
    };
    if why != Finish::LostCapture && input::capture_window() == hwnd {
        input::ReleaseCapture();
    }
    if !get(hwnd).is_some_and(|cur| Arc::ptr_eq(&cur, w)) {
        return;
    }
    let interrupted = w.data().gesture.is_some() || input::capture_window() != 0;
    match g.action {
        Action::Button { index, hit: code } => {
            drawing::default_nc_paint(hwnd, 1);
            if !interrupted && why == Finish::Accept && hit::default_hit_test(hwnd, g.last) == code
            {
                if let Some(command) = button_command(w, index) {
                    send_message(hwnd, wm::SYSCOMMAND, command, packed(g.last));
                }
            }
        }
        Action::Drag(drag) if drag.entered => {
            let target = match why {
                Finish::Accept if !interrupted => {
                    let arrangeable =
                        drag.edge == 0 && !drag.keyboard && can_move_with_arrangement(&w.data());
                    let custom = if arrangeable {
                        drag.custom_dock.as_ref().and_then(|session| {
                            crate::misc::win32u::validate_custom_dock_drop(
                                w,
                                session,
                                drag.min,
                                drag.max,
                            )
                        })
                    } else {
                        None
                    };
                    custom.or_else(|| snap_target(w, &drag, g.last))
                }
                Finish::Cancel if !interrupted => Some(drag.original),
                _ => None,
            };
            if let Some(target) = target {
                if apply(w, target) && get(hwnd).is_some_and(|cur| Arc::ptr_eq(&cur, w)) {
                    let mut d = w.data();
                    if d.rect == target && !d.minimized && !d.maximized && d.gesture.is_none() {
                        d.arranged = if why == Finish::Cancel {
                            drag.arranged
                        } else {
                            Some(target)
                        };
                        d.normal = drag.normal;
                    }
                }
            }
            if get(hwnd).is_some_and(|cur| Arc::ptr_eq(&cur, w)) {
                send_message(hwnd, wm::EXITSIZEMOVE, 0, 0);
            }
        }
        Action::Context => {
            if !interrupted
                && why == Finish::Accept
                && matches!(
                    hit::default_hit_test(hwnd, g.last),
                    defproc::HTCAPTION | hit::HTSYSMENU
                )
            {
                send_message(hwnd, WM_CONTEXTMENU, hwnd, packed(g.last));
            }
        }
        Action::Drag(_) | Action::ChooseSize => {}
    }
}

unsafe fn press(w: &Window, hit_code: LRESULT, lp: LPARAM, double: bool) {
    use defproc::*;
    let (style, exstyle, minimized, maximized) = {
        let d = w.data();
        (d.style, d.exstyle, d.minimized, d.maximized)
    };
    let hwnd = w.hwnd;
    let command = if double {
        if minimized {
            SC_RESTORE
        } else {
            match hit_code {
                HTCAPTION if style & ws::MAXIMIZEBOX != 0 => {
                    if maximized {
                        SC_RESTORE
                    } else {
                        SC_MAXIMIZE
                    }
                }
                hit::HTSYSMENU if close_enabled(w) => SC_CLOSE,
                _ => return,
            }
        }
    } else {
        match hit_code {
            HTCAPTION => {
                if exstyle & ws::EX_NOACTIVATE == 0
                    && input::SetForegroundWindow(hwnd as HWND) == FALSE
                {
                    return;
                }
                SC_MOVE | HTCAPTION as usize
            }
            hit::HTSYSMENU if style & ws::SYSMENU != 0 => SC_MOUSEMENU | hit::HTSYSMENU as usize,
            hit::HTMENU => SC_MOUSEMENU,
            hit::HTLEFT..=hit::HTBOTTOMRIGHT => SC_SIZE | (hit_code - hit::HTLEFT + 1) as usize,
            _ => {
                for (index, hit) in hit::CAPTION_BUTTONS {
                    if hit_code == hit && button_command(w, index).is_some() {
                        capture(w, point(lp), Action::Button { index, hit });
                        break;
                    }
                }
                return;
            }
        }
    };
    if exists(hwnd) {
        send_message(hwnd, wm::SYSCOMMAND, command, lp);
    }
}

pub(in crate::user32) unsafe fn nonclient_message(
    hwnd: usize,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> Option<LRESULT> {
    let start = match msg {
        WM_GETTITLEBARINFOEX => {
            title_info(hwnd, wp, lp);
            return Some(0);
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN => true,
        wm::SYSCOMMAND
            if wp == defproc::SC_MOVE
                || wp == (defproc::SC_MOVE | defproc::HTCAPTION as usize)
                || (wp & !0xf == defproc::SC_SIZE && wp & 0xf <= 8) =>
        {
            true
        }
        WM_CANCELMODE | wm::CAPTURECHANGED | WM_CONTEXTMENU | wm::RBUTTONUP | WM_NCRBUTTONUP => {
            false
        }
        wm::MOUSEMOVE | WM_NCMOUSEMOVE | wm::LBUTTONUP | WM_NCLBUTTONUP | wm::KEYDOWN
            if input::capture_window() == hwnd =>
        {
            false
        }
        _ => return None,
    };
    let w = get(hwnd)?;
    if w.tid != crate::teb::thread_id() || crate::macos::is_main_thread() {
        return None;
    }
    if start {
        {
            let d = w.data();
            if d.message_only || !d.enabled || !d.visible || d.destroying || d.gesture.is_some() {
                return Some(0);
            }
        }
        if msg == WM_NCRBUTTONDOWN {
            if matches!(wp as LRESULT, defproc::HTCAPTION | hit::HTSYSMENU) {
                capture(&w, point(lp), Action::Context);
            }
        } else if msg == wm::SYSCOMMAND {
            if wp == defproc::SC_SIZE {
                if can_drag(&w, true) {
                    capture(&w, point(lp), Action::ChooseSize);
                }
            } else if wp == defproc::SC_MOVE {
                if let Some(rects) = screen_rects(hwnd) {
                    if let Some(caption) =
                        hit::caption_bounds(rects.outer, rects.client, rects.style, rects.exstyle)
                    {
                        begin_drag(&w, 0, middle(caption), true);
                    }
                }
            } else {
                let edge = if wp & !0xf == defproc::SC_SIZE {
                    wp & 0xf
                } else {
                    0
                };
                if !crate::misc::win32u::delegate_move_size_to_shell(hwnd, edge) {
                    begin_drag(&w, edge, point(lp), false);
                }
            }
        } else {
            press(&w, wp as LRESULT, lp, msg == WM_NCLBUTTONDBLCLK);
        }
        return Some(0);
    }

    if msg == WM_CONTEXTMENU {
        let parent = w.data().parent;
        if parent != 0 && parent != hwnd {
            send_message(parent, msg, hwnd, lp);
        }
        return Some(0);
    }
    let gesture = w.data().gesture.clone();
    if msg == wm::RBUTTONUP
        && !matches!(gesture.as_ref().map(|g| &g.action), Some(Action::Context))
    {
        let mut p = point(lp);
        if ClientToScreen(hwnd as HWND, &mut p) != FALSE {
            send_message(hwnd, WM_CONTEXTMENU, hwnd, packed(p));
        }
        return Some(0);
    }
    let gesture = gesture?;
    let id = gesture.id;
    match msg {
        wm::CAPTURECHANGED => finish(&w, id, Finish::LostCapture),
        WM_CANCELMODE => finish(&w, id, Finish::Cancel),
        wm::KEYDOWN => {
            if matches!(gesture.action, Action::ChooseSize) && (0x25..=0x28).contains(&wp) {
                let r = window_rect_screen(hwnd)?;
                let mut p = middle(r);
                let edge = match wp {
                    0x25 => {
                        p.x = r.left;
                        1
                    }
                    0x26 => {
                        p.y = r.top;
                        3
                    }
                    0x27 => {
                        p.x = r.right.saturating_sub(1);
                        2
                    }
                    _ => {
                        p.y = r.bottom.saturating_sub(1);
                        6
                    }
                };
                choose_edge(&w, id, edge, p, true);
                return Some(0);
            }
            let mut p = gesture.last;
            match wp {
                0x1b => {
                    finish(&w, id, Finish::Cancel);
                    return Some(0);
                }
                0x0d => {
                    finish(&w, id, Finish::Accept);
                    return Some(0);
                }
                0x25 => p.x = p.x.saturating_sub(8),
                0x26 => p.y = p.y.saturating_sub(8),
                0x27 => p.x = p.x.saturating_add(8),
                0x28 => p.y = p.y.saturating_add(8),
                _ => return None,
            }
            if !matches!(gesture.action, Action::Drag(_)) {
                return None;
            }
            motion(&w, id, p);
        }
        _ => {
            let right = matches!(msg, wm::RBUTTONUP | WM_NCRBUTTONUP);
            let up = right || matches!(msg, wm::LBUTTONUP | WM_NCLBUTTONUP);
            if up && right != matches!(gesture.action, Action::Context) {
                return None;
            }
            let mut p = point(lp);
            if matches!(msg, wm::MOUSEMOVE | wm::LBUTTONUP | wm::RBUTTONUP)
                && ClientToScreen(hwnd as HWND, &mut p) == FALSE
            {
                finish(&w, id, Finish::Cancel);
                return Some(0);
            }
            if !up || !matches!(gesture.action, Action::ChooseSize) {
                motion(&w, id, p);
            }
            if up && current(&w, id) {
                finish(&w, id, Finish::Accept);
            }
        }
    }
    Some(0)
}
