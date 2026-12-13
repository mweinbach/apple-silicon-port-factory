//! Synchronous Win64 owner-draw notifications. The structures remain alive
//! across SendMessage. Their recipients can reenter or destroy the control.
//! Adapted from Wine 12.0-rc2 dlls/user32/listbox.c, combo.c and include/winuser.h.
//! Copyright 1996 Alexandre Julliard, 1997 Alex Korobka.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

pub(super) const LISTBOX: u32 = 2;
pub(super) const COMBOBOX: u32 = 3;
pub(super) const DRAW: u32 = 0x2b;
pub(super) const MEASURE: u32 = 0x2c;
pub(super) const DELETE: u32 = 0x2d;
pub(super) const COMPARE: u32 = 0x39;

#[repr(C)]
#[derive(Clone, Copy)]
struct MeasureItem {
    kind: u32,
    id: u32,
    index: u32,
    width: u32,
    height: u32,
    padding: u32,
    data: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompareItem {
    kind: u32,
    id: u32,
    hwnd: usize,
    first: u32,
    padding1: u32,
    data1: usize,
    second: u32,
    padding2: u32,
    data2: usize,
    locale: u32,
    padding3: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DeleteItem {
    kind: u32,
    id: u32,
    index: u32,
    padding: u32,
    hwnd: usize,
    data: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DrawItem {
    kind: u32,
    id: u32,
    index: u32,
    action: u32,
    state: u32,
    padding: u32,
    hwnd: usize,
    dc: usize,
    rect: RECT,
    data: usize,
}

const _: () = {
    assert!(std::mem::size_of::<MeasureItem>() == 32);
    assert!(std::mem::size_of::<CompareItem>() == 56);
    assert!(std::mem::size_of::<DeleteItem>() == 32);
    assert!(std::mem::size_of::<DrawItem>() == 64);
};

fn target(h: usize) -> Option<(usize, u32)> {
    let w = window::get(h)?;
    let d = w.data();
    (d.parent != 0).then_some((d.parent, d.id as u32))
}

pub(super) fn measure(h: usize, kind: u32, index: u32, initial: i32, data: usize) -> i32 {
    let Some((parent, id)) = target(h) else { return initial };
    let width = if kind == COMBOBOX {
        window::client_size(h).unwrap_or_default().0.max(0) as u32
    } else {
        0
    };
    let mut item = MeasureItem {
        kind,
        id,
        index,
        width,
        height: initial as u32,
        padding: 0,
        data,
    };
    send_message(parent, MEASURE, id as usize, &mut item as *mut _ as LPARAM);
    item.height.clamp(1, 0xffff) as i32
}

pub(super) fn compare(h: usize, first: u32, data1: usize, data2: usize, locale: u32) -> i32 {
    let Some((parent, id)) = target(h) else { return 0 };
    let mut item = CompareItem {
        kind: LISTBOX,
        id,
        hwnd: h,
        first,
        padding1: 0,
        data1,
        second: u32::MAX,
        padding2: 0,
        data2,
        locale,
        padding3: 0,
    };
    send_message(parent, COMPARE, id as usize, &mut item as *mut _ as LPARAM) as i32
}

pub(super) fn delete(h: usize, index: u32, data: usize) {
    let Some((parent, id)) = target(h) else { return };
    let mut item = DeleteItem {
        kind: LISTBOX,
        id,
        index,
        padding: 0,
        hwnd: h,
        data,
    };
    send_message(parent, DELETE, id as usize, &mut item as *mut _ as LPARAM);
}

pub(super) fn draw(h: usize, kind: u32, index: u32, state: u32, dc: usize, rect: RECT, data: usize) {
    let Some((parent, id)) = target(h) else { return };
    let mut item = DrawItem {
        kind,
        id,
        index,
        action: 1,
        state,
        padding: 0,
        hwnd: h,
        dc,
        rect,
        data,
    };
    send_message(parent, DRAW, id as usize, &mut item as *mut _ as LPARAM);
}

/// An actual combo receives the list child's owner messages and changes
/// their control identity before passing them on to its own parent.
pub(super) unsafe fn forward(h: usize, msg: u32, lp: LPARAM) -> LRESULT {
    let Some((parent, id)) = target(h) else { return 0 };
    let (size, offset) = match msg {
        DRAW => (
            std::mem::size_of::<DrawItem>(),
            Some(std::mem::offset_of!(DrawItem, hwnd)),
        ),
        MEASURE => (std::mem::size_of::<MeasureItem>(), None),
        DELETE => (
            std::mem::size_of::<DeleteItem>(),
            Some(std::mem::offset_of!(DeleteItem, hwnd)),
        ),
        COMPARE => (
            std::mem::size_of::<CompareItem>(),
            Some(std::mem::offset_of!(CompareItem, hwnd)),
        ),
        _ => return 0,
    };
    if !guest::valid(lp as usize, size, true) {
        set_error(e::NOACCESS);
        return 0;
    }
    let bytes = lp as *mut u8;
    bytes.cast::<[u32; 2]>().write_unaligned([COMBOBOX, id]);
    if let Some(offset) = offset {
        bytes.add(offset).cast::<usize>().write_unaligned(h);
    }
    send_message(parent, msg, id as usize, lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32;
    use crate::strings::to_wide_z;
    use crate::user32::{class, register_typed_host_wndproc, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    const HIGH: usize = 0x0123_4567_0000_0000;
    const MARK: u32 = 0x0034_5621;
    const RESET: usize = usize::MAX - 2;

    #[derive(Debug, Clone, PartialEq)]
    enum Event {
        Measure(u32, u32, u32, usize),
        Compare(u32, u32, usize, usize, usize, isize),
        Draw(u32, u32, usize, u32, usize, u32),
        Delete(u32, u32, usize, u32, usize),
    }

    static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

    fn take() -> Vec<Event> {
        std::mem::take(&mut *EVENTS.lock().unwrap())
    }

    unsafe extern "win64" fn observe(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let record = |event| EVENTS.lock().unwrap().push(event);
        match msg {
            MEASURE => {
                let p = lp as *mut MeasureItem;
                let mut m = p.read_unaligned();
                if wp == m.id as usize {
                    record(Event::Measure(m.kind, m.id, m.index, m.data));
                }
                m.height = 18;
                p.write_unaligned(m);
                1
            }
            COMPARE => {
                let c = (lp as *const CompareItem).read_unaligned();
                let count = send_message(c.hwnd, if c.kind == COMBOBOX { 0x146 } else { list::LB_GETCOUNT }, 0, 0);
                if wp == c.id as usize && c.second == u32::MAX && c.first < count as u32 && c.locale != 0 {
                    record(Event::Compare(c.kind, c.id, c.hwnd, c.data1, c.data2, count));
                }
                if c.data2 == RESET {
                    send_message(c.hwnd, list::LB_RESETCONTENT, 0, 0);
                }
                c.data1.cmp(&c.data2) as LRESULT
            }
            DELETE => {
                let d = (lp as *const DeleteItem).read_unaligned();
                if wp == d.id as usize {
                    record(Event::Delete(d.kind, d.id, d.hwnd, d.index, d.data));
                }
                1
            }
            DRAW => {
                let d = (lp as *const DrawItem).read_unaligned();
                if wp == d.id as usize && d.action == 1 {
                    record(Event::Draw(d.kind, d.id, d.hwnd, d.index, d.data, d.state));
                    gdi32::SetPixel(d.dc, d.rect.left + 1, d.rect.top + 1, MARK);
                }
                1
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    unsafe fn control(parent: HWND, class: &str, style: u32, id: usize) -> usize {
        let hwnd = window::CreateWindowExW(
            0,
            to_wide_z(class).as_ptr(),
            null(),
            style,
            0,
            0,
            180,
            140,
            parent,
            id,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd as usize
    }

    #[test]
    fn owner_draw_comparison_measurement_paint_deletion_and_reentrant_reset() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let name = "OwnerDrawTest";
            let cls = to_wide_z(name);
            let mut wc: class::WNDCLASSEX = std::mem::zeroed();
            wc.cb_size = std::mem::size_of_val(&wc) as u32;
            wc.class_name = cls.as_ptr() as usize;
            wc.wndproc = register_typed_host_wndproc(observe);
            assert_ne!(class::RegisterClassExW(&wc), 0);
            let parent = control(null_mut(), name, ws::POPUP, 0) as HWND;
            let _parent_guard = super::super::tests::WindowGuard(parent);
            let list = control(parent, "ListBox", ws::CHILD | list::VARIABLE | list::SORT, 42);
            let add = |data: usize| send_message(list, list::LB_ADDSTRING, 0, data as LPARAM);
            assert_eq!(add(HIGH + 2), 0);
            assert_eq!(add(HIGH + 1), 0);
            assert_eq!(
                take(),
                [
                    Event::Measure(LISTBOX, 42, 0, HIGH + 2),
                    Event::Compare(LISTBOX, 42, list, HIGH + 2, HIGH + 1, 1),
                    Event::Measure(LISTBOX, 42, 0, HIGH + 1),
                ]
            );
            assert_eq!(send_message(list, list::LB_GETITEMHEIGHT, 1, 0), 18);
            assert_eq!(send_message(list, list::LB_FINDSTRINGEXACT, 0, (HIGH + 2) as LPARAM), 1);
            assert_eq!(send_message(list, list::LB_SELECTSTRING, 0, (HIGH + 1) as LPARAM), 0);
            let mut raw = [0xadu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(send_message(list, list::LB_GETTEXT, 1, out as LPARAM), 8);
            assert_eq!(out.read_unaligned(), HIGH + 2);
            assert_eq!((raw[0], raw[9]), (0xad, 0xad));
            let dc = gdi32::CreateCompatibleDC(0);
            let target = gdi32::CreateCompatibleBitmap(dc, 180, 140);
            let old = gdi32::SelectObject(dc, target);
            assert_ne!(old, 0);
            take();
            send_message(list, paint::PRINTCLIENT, dc, 4);
            assert_eq!(gdi32::GetPixel(dc, 1, 1), MARK);
            assert_eq!(gdi32::GetPixel(dc, 1, 19), MARK);
            assert_eq!(
                take(),
                [
                    Event::Draw(LISTBOX, 42, list, 0, HIGH + 1, paint::SELECTED),
                    Event::Draw(LISTBOX, 42, list, 1, HIGH + 2, 0),
                ]
            );
            assert_eq!(add(RESET), -1);
            assert_eq!(send_message(list, list::LB_GETCOUNT, 0, 0), 0);
            assert_eq!(
                take(),
                [
                    Event::Compare(LISTBOX, 42, list, HIGH + 1, RESET, 2),
                    Event::Delete(LISTBOX, 42, list, 1, HIGH + 2),
                    Event::Delete(LISTBOX, 42, list, 0, HIGH + 1),
                ]
            );

            let combo = control(parent, "ComboBox", ws::CHILD | 3 | list::FIXED | 0x100, 73);
            assert_eq!(
                take(),
                [
                    Event::Measure(COMBOBOX, 73, u32::MAX, 0),
                    Event::Measure(COMBOBOX, 73, 0, 0),
                ]
            );
            assert_eq!(message::SendMessageA(combo as HWND, 0x143, 0, (HIGH + 5) as LPARAM), 0);
            assert_eq!(send_message(combo, 0x143, 0, (HIGH + 6) as LPARAM), 1);
            assert_eq!(take(), [Event::Compare(COMBOBOX, 73, combo, HIGH + 5, HIGH + 6, 1)]);
            assert_eq!(send_message(combo, 0x14e, 0, 0), 0);
            send_message(combo, paint::PRINTCLIENT, dc, 4);
            assert_eq!(
                take(),
                [Event::Draw(COMBOBOX, 73, combo, 0, HIGH + 5, paint::COMBOBOXEDIT)]
            );
            assert_eq!(gdi32::GetPixel(dc, 4, 4), MARK);
            assert_eq!(send_message(combo, 0x144, 1, 0), 1);
            assert_eq!(take(), [Event::Delete(COMBOBOX, 73, combo, 1, HIGH + 6)]);
            assert_eq!(window::DestroyWindow(combo as HWND), TRUE);
            assert_eq!(take(), [Event::Delete(COMBOBOX, 73, combo, 0, HIGH + 5)]);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(target);
            gdi32::DeleteDC(dc);
            assert_eq!(window::DestroyWindow(parent), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }
}
