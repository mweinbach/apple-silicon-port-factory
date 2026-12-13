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

pub(super) unsafe fn notify(w: &Window, wp: WPARAM, suggested: &mut RECT) {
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
}
