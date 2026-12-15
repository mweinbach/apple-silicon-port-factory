//! USER32 and WIN32U use the same reparent operation. Ordering follows
//! Wine 12 dlls/win32u/window.c, NtUserSetParent (Copyright 1993, 1994
//! Alexandre Julliard, LGPL-2.1-or-later). A parent is a layout relation,
//! distinct from owner and from the WS_CHILD bit left under caller control.

use super::*;

// Win11 26100.863 win32kfull!SetWindowSubtreeCoreWindowStatus (0x7b8f0).
// With the table write-locked, publish the root and its descendants together.
// The explicit bit guards the root of this operation, not each descendant.
fn set_subtree_core(t: &Table, root: usize, enabled: bool) {
    {
        let mut d = t.map[&root].data();
        if d.core_member == enabled || (d.core_root && !enabled) {
            return;
        }
        d.core_member = enabled;
    }
    let mut children = HashMap::<usize, Vec<usize>>::new();
    for &child in &t.children {
        if let Some(w) = t.map.get(&child) {
            children.entry(w.data().parent).or_default().push(child);
        }
    }
    let mut pending = vec![root];
    while let Some(parent) = pending.pop() {
        if let Some(nodes) = children.remove(&parent) {
            for child in nodes {
                t.map[&child].data().core_member = enabled;
                pending.push(child);
            }
        }
    }
}

// USER32 #2571 jumps to NtUserSetCoreWindow (0x2a53c0). ValidateHWNDND
// (0x204b10) excludes the desktop and message roots, not ordinary children.
pub unsafe extern "win64" fn SetCoreWindow(hwnd: HWND, enabled: BOOL) -> BOOL {
    let h = full_window_handle(hwnd as usize);
    let t = table().write().unwrap();
    let Some(w) = t.map.get(&h) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    {
        let mut d = w.data();
        if d.destroying || matches!(h, DESKTOP_HWND | HWND_MESSAGE) {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        d.core_root = enabled != FALSE;
    }
    set_subtree_core(&t, h, enabled != FALSE);
    TRUE
}

// USER32 26100.712 #2572 (0x12c20) reads shared window byte 0xe9 bit 1.
pub(crate) unsafe extern "win64" fn is_core_window(hwnd: HWND) -> BOOL {
    let h = full_window_handle(hwnd as usize);
    if !desktop_handle_allowed(h) || h == DESKTOP_HWND {
        return FALSE;
    }
    with_live_window(h, |w| {
        let d = w.data();
        (!d.destroying).then_some(d.core_member as BOOL)
    })
    .flatten()
    .unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        FALSE
    })
}

fn parent_of(d: &WinData) -> usize {
    if d.message_only {
        HWND_MESSAGE
    } else if d.parent == 0 {
        DESKTOP_HWND
    } else {
        d.parent
    }
}

fn validate(t: &Table, hwnd: usize, parent: usize) -> Result<(), u32> {
    let Some(w) = t.map.get(&hwnd) else {
        return Err(e::INVALID_WINDOW_HANDLE);
    };
    let (destroying, native) = {
        let d = w.data();
        (d.destroying, d.native)
    };
    if destroying {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    let mut candidate = parent;
    for _ in 0..=t.map.len() {
        if candidate == hwnd {
            return Err(e::INVALID_PARAMETER);
        }
        if matches!(candidate, DESKTOP_HWND | HWND_MESSAGE) {
            // A live native surface may be backing a guest swapchain. Its
            // lifetime may not be shortened to convert it into a child view.
            if native && parent != DESKTOP_HWND {
                return Err(e::NOT_SUPPORTED);
            }
            return Ok(());
        }
        let target = t.map.get(&candidate).ok_or(e::INVALID_WINDOW_HANDLE)?;
        let d = target.data();
        if d.destroying {
            return Err(e::INVALID_WINDOW_HANDLE);
        }
        candidate = parent_of(&d);
    }
    Err(e::INVALID_PARAMETER)
}

// Rebuild native controls only when moving between distinct root content
// views. Child geometry, styles, text and enablement stay owned by USER32.
fn sync_controls(hwnd: usize, changed_root: bool) {
    let mut todo = vec![hwnd];
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(w) = get(id) else { continue };
        todo.extend(children_of(id));
        if changed_root {
            let was_native = std::mem::take(&mut w.data().native_control);
            if was_native {
                crate::macos::control_destroy(id);
            }
            if w.data().style & ws::CHILD != 0 {
                create_native_control(&w);
            }
        } else if w.data().native_control {
            if let Some((_, rect)) = root_top_level_and_rect(id) {
                crate::macos::control_set_frame(id, rect);
            }
            crate::macos::control_set_visible(id, effective_child_visible(id));
            crate::macos::control_set_enabled(id, effective_child_enabled(id));
        }
    }
}

fn commit(hwnd: usize, parent: usize) -> Result<(usize, RECT), u32> {
    let _ancestry = AncestryLockScope::enter();
    let mut t = table().write().unwrap();
    // WM_SHOWWINDOW may have destroyed or reparented either window.
    // Serialize both cycle detection and insertion under the table lock.
    validate(&t, hwnd, parent)?;
    let (old, rect) = {
        let mut d = t.map.get(&hwnd).unwrap().data();
        let old = parent_of(&d);
        d.message_only = parent == HWND_MESSAGE;
        d.parent = match parent {
            HWND_MESSAGE => 0,
            DESKTOP_HWND if d.style & ws::CHILD == 0 => 0,
            _ => parent,
        };
        (old, d.rect)
    };
    if old != parent {
        mark_ancestry_dirty();
    }
    t.children.retain(|&h| h != hwnd);
    t.zorder.retain(|&h| h != hwnd);
    if parent == DESKTOP_HWND {
        t.zorder.push(hwnd);
    } else if parent != HWND_MESSAGE {
        t.children.push(hwnd);
    }
    projection516::sync_order(&t.zorder);
    // Unlike creation, xxxSetParent (0x7acc5) tests the new parent's
    // explicit flag (+0x178 bit 12), not its inherited shared flag.
    let core = t.map.get(&parent).is_some_and(|p| p.data().core_root);
    set_subtree_core(&t, hwnd, core);
    Ok((old, rect))
}

unsafe fn on_owner(w: Arc<Window>, parent: usize) -> Result<usize, u32> {
    let hwnd = w.hwnd;
    validate(&table().read().unwrap(), hwnd, parent)?;
    if let Some(p) = get(parent) {
        if !misc::same_desktop(w.tid, p.tid) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        // DPI_HOSTING_BEHAVIOR_MIXED permits children with a different
        // awareness context in the same process.
        if p.dpi_hosting != 1 && p.dpi_context & 0x7fff_ffff != w.dpi_context & 0x7fff_ffff {
            return Err(5023); // ERROR_INVALID_STATE
        }
    }
    let visible = show_window_impl(&w, SW_HIDE, false);
    let previous_root = root_top_level_and_rect(hwnd).map(|r| r.0);
    let changed = commit(hwnd, parent);
    if let Ok((_, rect)) = changed {
        let current_root = root_top_level_and_rect(hwnd).map(|r| r.0);
        sync_controls(hwnd, previous_root != current_root);
        SetWindowPos(
            hwnd as HWND,
            HWND_TOP as HWND,
            rect.left,
            rect.top,
            0,
            0,
            SWP_NOSIZE,
        );
    }
    if visible && exists(hwnd) && !w.data().message_only {
        show_window_impl(&w, SW_SHOW, false);
    }
    changed.map(|(old, _)| old)
}

pub(crate) unsafe fn set_parent(hwnd: HWND, parent: HWND) -> HWND {
    if !desktop_handle_allowed(parent as usize) { return std::ptr::null_mut(); }
    let h = hwnd as usize;
    let target = if parent.is_null() {
        DESKTOP_HWND
    } else {
        parent as usize
    };
    if matches!(h, 0xffff | usize::MAX) || matches!(target, 0xffff | usize::MAX) || h == target {
        set_error(e::INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let Some(w) = require(h) else {
        return std::ptr::null_mut();
    };
    let result = message::OwnerSignal::call(w.tid, INFINITE, move || on_owner(w, target))
        .unwrap_or(Err(e::INVALID_WINDOW_HANDLE));
    match result {
        Ok(old) => old as HWND,
        Err(code) => {
            if code == e::NOT_SUPPORTED {
                log::warn!(
                    "SetParent: live native surface {h:#x} cannot become a child of {target:#x}"
                );
            }
            set_error(code);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn CloseWindow(hwnd: HWND) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if w.data().style & ws::CHILD != 0 {
        return FALSE;
    }
    ShowWindow(hwnd, SW_MINIMIZE);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn child(parent: HWND) -> HWND {
        let class = [83, 84, 65, 84, 73, 67, 0];
        CreateWindowExW(
            0,
            class.as_ptr(),
            null(),
            ws::CHILD,
            6,
            7,
            21,
            23,
            parent,
            198,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn ownership_and_style_are_independent_of_the_layout_parent() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let a =
                create_virtual_dialog_hwnd("rt_parent", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W) as HWND;
            let b =
                create_virtual_dialog_hwnd("rt_parent", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W) as HWND;
            let c = child(a);
            let grandchild = child(c);
            let old = GetWindowLongW(c, GWL_STYLE);
            assert!(!c.is_null() && !grandchild.is_null());
            assert_eq!(set_parent(c, grandchild), null_mut());
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(GetAncestor(c, 1), a);
            assert_eq!(set_parent(c, 0xdead_beefusize as HWND), null_mut());
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(set_parent(c, b), a);
            assert_eq!(GetParent(c), b);
            assert_eq!(GetWindow(b, GW_CHILD), c);
            assert_eq!(GetAncestor(grandchild, 2), b);
            assert_eq!(GetWindowLongW(c, GWL_STYLE), old);
            assert_eq!(CloseWindow(c), FALSE);
            assert_eq!(set_parent(c, null_mut()), b);
            assert_eq!(GetAncestor(c, 1), DESKTOP_HWND as HWND);
            assert_eq!(GetAncestor(c, 2), c);
            assert_eq!(GetWindowLongPtrW(c, GWLP_HWNDPARENT), 0);
            assert_eq!(set_parent(c, b), DESKTOP_HWND as HWND);
            let popup = create_virtual_dialog_hwnd(
                "rt_parent",
                "",
                a as usize,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            assert_eq!(set_parent(popup, c), DESKTOP_HWND as HWND);
            assert_eq!(GetParent(popup), a);
            assert_eq!(GetWindow(popup, GW_OWNER), a);
            assert_eq!(GetAncestor(popup, 2), b);
            assert_eq!(DestroyWindow(a), TRUE);
            assert_eq!(IsWindow(popup), TRUE);
            assert_eq!(CloseWindow(b), TRUE);
            assert_eq!(IsIconic(b), TRUE);
            assert_eq!(IsWindow(b), TRUE);
            assert_eq!(DestroyWindow(b), TRUE);
            assert_eq!(IsWindow(popup), FALSE);
            assert_eq!(CloseWindow(b), FALSE);
        }
    }

    #[test]
    fn live_native_surface_rejects_child_and_message_reparent() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let host =
                create_virtual_dialog_hwnd("rt_parent", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W) as HWND;
            let surface =
                create_virtual_dialog_hwnd("rt_parent", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W) as HWND;
            get(surface as usize).unwrap().data().native = true;
            assert_eq!(set_parent(surface, null_mut()), DESKTOP_HWND as HWND);
            assert_eq!(set_parent(surface, host), null_mut());
            assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            assert_eq!(GetAncestor(surface, 1), DESKTOP_HWND as HWND);
            assert_eq!(set_parent(surface, HWND_MESSAGE as HWND), null_mut());
            assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            assert_eq!(GetAncestor(surface, 1), DESKTOP_HWND as HWND);
            get(surface as usize).unwrap().data().native = false;
            assert_eq!(DestroyWindow(surface), TRUE);
            assert_eq!(DestroyWindow(host), TRUE);
        }
    }
}
