//! WM_DPICHANGED_BEFOREPARENT walks child windows bottom up, and
//! WM_DPICHANGED_AFTERPARENT walks them top down. Snapshot the tree before
//! the first callback. Recheck membership to handle destruction or a move.

use super::*;

const BEFORE: u32 = 0x02e2;
const AFTER: u32 = 0x02e3;

fn descendants(root: &Window) -> Vec<usize> {
    let mut children = HashMap::<usize, Vec<usize>>::new();
    {
        let t = table().read().unwrap();
        for &h in &t.children {
            let Some(w) = t.map.get(&h) else { continue };
            let d = w.data();
            if d.style & ws::CHILD != 0 && !d.destroying {
                children.entry(d.parent).or_default().push(h);
            }
        }
    }
    let mut order = Vec::new();
    let mut stack = vec![root.hwnd];
    while let Some(parent) = stack.pop() {
        if parent != root.hwnd {
            order.push(parent);
        }
        if let Some(list) = children.remove(&parent) {
            stack.extend(list.into_iter().rev());
        }
    }
    order
}

pub(super) unsafe fn notify(w: &Window, wp: WPARAM, suggested: &mut RECT) -> bool {
    // UNAWARE_GDISCALED windows suppress WM_DPICHANGED unless opted in via
    // user32!#2709 (EnableWindowGDIScaledDpiMessage).
    if w.dpi_context & 0x4000_0000 != 0 && !w.data().gdi_scaled_dpi_message {
        return false;
    }
    let notify_children = (w.dpi_context & 0x7fff_ffff) == 0x22 || w.data().child_dpi_message;
    let list = if notify_children {
        descendants(w)
    } else {
        Vec::new()
    };
    for &child in list.iter().rev() {
        if is_child_of(child, w.hwnd) {
            send_message(child, BEFORE, 0, 0);
        }
    }
    if exists(w.hwnd) {
        send_message(w.hwnd, wm::DPICHANGED, wp, suggested as *mut _ as LPARAM);
    }
    for child in list {
        if is_child_of(child, w.hwnd) {
            send_message(child, AFTER, 0, 0);
        }
    }
    true
}

const DCDC_DISABLE_RELAYOUT: u32 = 0x0002;

fn scale_coord(v: i32, old_dpi: u32, new_dpi: u32) -> i32 {
    if old_dpi == 0 || new_dpi == 0 || old_dpi == new_dpi {
        return v;
    }
    let num = i64::from(v) * i64::from(new_dpi);
    let half = i64::from(old_dpi / 2);
    let rounded = if num < 0 { num - half } else { num + half };
    (rounded / i64::from(old_dpi)).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Deliver `WM_DPICHANGED` and proportionally relayout direct/descendant child
/// controls unless opted out with `DCDC_DISABLE_RELAYOUT` via
/// `NtUserSetDialogControlDpiChangeBehavior`.
pub(super) unsafe fn notify_with_relayout(w: &Window, old_dpi: u32, new_dpi: u32) {
    let cur = w.data().rect;
    let new_w = scale_coord(cur.right - cur.left, old_dpi, new_dpi).max(1);
    let new_h = scale_coord(cur.bottom - cur.top, old_dpi, new_dpi).max(1);
    let mut suggested = RECT::new(cur.left, cur.top, cur.left + new_w, cur.top + new_h);
    let wp = ((new_dpi & 0xffff) << 16 | (new_dpi & 0xffff)) as WPARAM;
    let _ = notify(w, wp, &mut suggested);
    if old_dpi == 0 || new_dpi == 0 || old_dpi == new_dpi {
        return;
    }
    for child in descendants(w) {
        let Some(cw) = get(child) else { continue };
        let (skip, parent, cr) = {
            let d = cw.data();
            (d.dialog_ctrl_dpi_behavior & DCDC_DISABLE_RELAYOUT != 0, d.parent, d.rect)
        };
        if skip || parent == 0 {
            continue;
        }
        let parent_origin = get(parent).map_or(POINT { x: 0, y: 0 }, |pw| {
            let pd = pw.data();
            POINT { x: pd.client.left, y: pd.client.top }
        });
        let rel_x = cr.left - parent_origin.x;
        let rel_y = cr.top - parent_origin.y;
        let cw_old = cr.right - cr.left;
        let ch_old = cr.bottom - cr.top;
        let nx = scale_coord(rel_x, old_dpi, new_dpi);
        let ny = scale_coord(rel_y, old_dpi, new_dpi);
        let nw = scale_coord(cw_old, old_dpi, new_dpi).max(1);
        let nh = scale_coord(ch_old, old_dpi, new_dpi).max(1);
        let _ = SetWindowPos(
            child as HWND,
            std::ptr::null_mut(),
            nx,
            ny,
            nw,
            nh,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    static EVENTS: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());
    unsafe extern "win64" fn watch(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if matches!(msg, BEFORE | AFTER | wm::DPICHANGED) {
            EVENTS.lock().unwrap().push((h as usize, msg));
        }
        crate::user32::defproc::DefWindowProcW(h, msg, wp, lp)
    }

    #[test]
    fn child_dpi_notifications_wrap_the_parent_in_traversal_order() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let handler = crate::user32::register_typed_host_wndproc(watch);
            let p = create_virtual_dialog_hwnd("rt_dpi_parent", "", 0, handler);
            let class = [83, 84, 65, 84, 73, 67, 0];
            let child = |parent| {
                let c = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    null(),
                    ws::CHILD,
                    2,
                    2,
                    10,
                    10,
                    parent as HWND,
                    0,
                    null_mut(),
                    null_mut(),
                );
                assert!(!c.is_null());
                SetWindowLongPtrW(c, GWLP_WNDPROC, handler as isize);
                c as usize
            };
            let c = child(p);
            let g = child(c);
            crate::user32::input::enable_child_window_dpi_message(p as HWND, TRUE);
            EVENTS.lock().unwrap().clear();
            notify(&get(p).unwrap(), 0x00780078, &mut RECT::new(0, 0, 400, 200));
            assert_eq!(
                *EVENTS.lock().unwrap(),
                vec![
                    (g, BEFORE),
                    (c, BEFORE),
                    (p, wm::DPICHANGED),
                    (c, AFTER),
                    (g, AFTER)
                ]
            );
            assert_eq!(DestroyWindow(p as HWND), TRUE);
        }
    }

    #[test]
    fn gdi_scaled_dpi_message_opt_in_gates_wm_dpichanged_delivery() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let handler = crate::user32::register_typed_host_wndproc(watch);
            let saved_dpi = crate::user32::misc::SetThreadDpiAwarenessContext(-5);
            let h = create_virtual_dialog_hwnd("rt_gdi_scaled_dpi", "", 0, handler);
            crate::user32::misc::SetThreadDpiAwarenessContext(saved_dpi);
            EVENTS.lock().unwrap().clear();
            let mut r = RECT::new(0, 0, 200, 100);
            assert!(!notify(&get(h).unwrap(), 0x00780078, &mut r));
            assert!(EVENTS.lock().unwrap().is_empty());

            assert_eq!(crate::user32::input::enable_window_gdi_scaled_dpi_message(h as HWND, TRUE), TRUE);
            assert!(notify(&get(h).unwrap(), 0x00780078, &mut r));
            assert_eq!(*EVENTS.lock().unwrap(), vec![(h, wm::DPICHANGED)]);

            EVENTS.lock().unwrap().clear();
            assert_eq!(crate::user32::input::enable_window_gdi_scaled_dpi_message(h as HWND, FALSE), TRUE);
            assert!(!notify(&get(h).unwrap(), 0x00780078, &mut r));
            assert!(EVENTS.lock().unwrap().is_empty());

            assert_eq!(DestroyWindow(h as HWND), TRUE);
        }
    }
}
