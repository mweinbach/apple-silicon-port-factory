//! In-process OLE drag tracking. Adapted from Wine 12.0-rc2
//! dlls/ole32/ole2.c and include/oleidl.idl, LGPL-2.1-or-later.
//! Copyright 1995 Martin von Loewis, 1999 Francis Beaudet, 1999 Noel Borthwick,
//! 1999-2000 Marcus Meissner and Abey George, 2005 Juan Lang,
//! 2011 Adam Martinson for CodeWeavers.

use crate::com::{com_call_slot_raw, ComPtr};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, HRESULT, HWND, S_OK};
use crate::user32::{cursor, input, keymap, message, window, wm, MSG, POINT};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const DRAGDROP_S_DROP: HRESULT = 0x0004_0100;
const DRAGDROP_S_CANCEL: HRESULT = 0x0004_0101;
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = 0x0004_0102;
const DROPEFFECT_NONE: u32 = 0;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const DROPEFFECT_LINK: u32 = 4;

const QUERY_CONTINUE_DRAG: usize = 3;
const GIVE_FEEDBACK: usize = 4;
const DRAG_ENTER: usize = 3;
const DRAG_OVER: usize = 4;
const DRAG_LEAVE: usize = 5;
const DROP: usize = 6;
const DRAG_TIMER: usize = 1;

fn button_state() -> u32 {
    let mut keys = [0u8; 256];
    unsafe {
        input::GetKeyboardState(keys.as_mut_ptr());
    }
    let mut state = 0;
    for (vk, bit) in [
        (keymap::VK_LBUTTON, 1),
        (keymap::VK_RBUTTON, 2),
        (keymap::VK_SHIFT, 4),
        (keymap::VK_CONTROL, 8),
        (keymap::VK_MBUTTON, 16),
        (keymap::VK_MENU, 32), // MK_ALT in oleidl.idl
    ] {
        if keys[vk as usize] & 0x80 != 0 {
            state |= bit;
        }
    }
    state
}

fn packed_point(point: POINT) -> u64 {
    // IDropTarget passes POINTL by value, in a single Win64 slot.
    u64::from(point.x as u32) | (u64::from(point.y as u32) << 32)
}

/// Window ownership and timers live on the Win32 thread. The hidden tracker
/// must never create a second native surface or call COM from an AppKit event.
struct Tracker {
    hwnd: HWND,
    old_cursor: usize,
}

impl Tracker {
    unsafe fn create() -> Result<Self, HRESULT> {
        let hwnd = window::create_virtual_dialog_hwnd(
            "OleDragDropTracker",
            "TrackerWindow",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        if hwnd.is_null() {
            return Err(E_FAIL);
        }
        let tracker = Self {
            hwnd,
            old_cursor: cursor::GetCursor(),
        };
        if message::SetTimer(hwnd, DRAG_TIMER, 50, 0) == 0 {
            return Err(E_FAIL);
        }
        input::SetCapture(hwnd);
        if input::GetCapture() != hwnd {
            return Err(E_FAIL);
        }
        Ok(tracker)
    }

    unsafe fn release(&self) {
        // Callbacks can transfer capture, including to another drag operation.
        if input::GetCapture() == self.hwnd {
            input::ReleaseCapture();
        }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        unsafe {
            self.release();
            message::KillTimer(self.hwnd, DRAG_TIMER);
            if window::exists(self.hwnd as usize) {
                window::DestroyWindow(self.hwnd);
            }
            cursor::SetCursor(self.old_cursor);
        }
    }
}

unsafe fn call(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    if super::advisory::method(obj, slot).is_none() {
        log::warn!("ole32!DoDragDrop: inaccessible COM method at slot {slot}");
        return E_NOTIMPL;
    }
    com_call_slot_raw(obj, slot, args).map_or(E_NOTIMPL, |hr| hr as HRESULT)
}

/// Recheck registration for every callback. RevokeDragDrop can run inside
/// DragEnter, DragOver or GiveFeedback. The Arc protects just that call and
/// the registration lock is never held across COM.
fn registered(hwnd: HWND) -> Result<Option<Arc<ComPtr>>, HRESULT> {
    let Some(win) = window::get(hwnd as usize) else {
        return Ok(None);
    };
    let Some(target) = super::drag_target(hwnd) else {
        return Ok(None);
    };
    if win.tid != crate::teb::thread_id() {
        log::warn!("ole32!DoDragDrop: cross-apartment IDropTarget marshalling is unavailable");
        return Err(E_NOTIMPL);
    }
    Ok(Some(target))
}

struct Drag {
    source: *mut c_void,
    data: *mut c_void,
    allowed: u32,
    effect: *mut u32,
    hit: HWND,
    target: HWND,
    escape: bool,
    keys: u32,
    point: u64,
}

impl Drag {
    unsafe fn feedback(&self) {
        if self.target.is_null() {
            self.effect.write_unaligned(DROPEFFECT_NONE);
        }
        let effect = self.effect.read_unaligned();
        if call(self.source, GIVE_FEEDBACK, &[effect as u64]) == DRAGDROP_S_USEDEFAULTCURSORS {
            // Native stock cursors stand in for OLE's private cursor resources.
            let id = if effect & DROPEFFECT_MOVE != 0 {
                32646 // IDC_SIZEALL
            } else if effect & DROPEFFECT_COPY != 0 {
                32515 // IDC_CROSS
            } else if effect & DROPEFFECT_LINK != 0 {
                32649 // IDC_HAND
            } else {
                32648 // IDC_NO
            };
            let current = cursor::LoadCursorW(null_mut(), id as *const u16);
            if current != 0 {
                cursor::SetCursor(current);
            }
        }
    }

    unsafe fn leave(&mut self) {
        let hwnd = std::mem::replace(&mut self.target, null_mut());
        if let Ok(Some(target)) = registered(hwnd) {
            call(target.as_ptr(), DRAG_LEAVE, &[]);
        }
    }

    unsafe fn target_effect(&self, target: &ComPtr, slot: usize) -> HRESULT {
        self.effect.write_unaligned(self.allowed);
        let args = [
            self.data as u64,
            self.keys as u64,
            self.point,
            self.effect as u64,
        ];
        // DragOver omits IDataObject. DragEnter and Drop share their ABI.
        let hr = call(
            target.as_ptr(),
            slot,
            if slot == DRAG_OVER { &args[1..] } else { &args },
        );
        self.effect
            .write_unaligned(self.effect.read_unaligned() & self.allowed);
        hr
    }

    unsafe fn enter(&mut self, hit: HWND) -> Result<(), HRESULT> {
        self.hit = hit;
        let mut hwnd = hit;
        // Match user32's window hierarchy bound, including malformed parent cycles.
        for _ in 0..64 {
            if !window::exists(hwnd as usize) {
                break;
            }
            if let Some(target) = registered(hwnd)? {
                if self.target_effect(&target, DRAG_ENTER) == S_OK {
                    self.target = hwnd;
                } else {
                    // A refusing target may become available on the next event.
                    self.hit = null_mut();
                }
                break;
            }
            hwnd = window::GetParent(hwnd);
        }
        Ok(())
    }

    unsafe fn update(&mut self, pos: POINT) -> HRESULT {
        self.keys = button_state();
        self.point = packed_point(pos);
        let hit = window::WindowFromPoint(pos);
        let status = call(
            self.source,
            QUERY_CONTINUE_DRAG,
            &[self.escape as u64, self.keys as u64],
        );
        if matches!(status, S_OK | DRAGDROP_S_DROP) && self.hit != hit {
            self.leave();
            if let Err(hr) = self.enter(hit) {
                return hr;
            }
            self.feedback();
        }
        if status == S_OK {
            if !self.target.is_null() {
                match registered(self.target) {
                    Ok(Some(target)) => {
                        self.target_effect(&target, DRAG_OVER);
                    }
                    Ok(None) => {
                        self.target = null_mut();
                        self.hit = null_mut();
                    }
                    Err(hr) => return hr,
                }
            }
            self.feedback();
        }
        status
    }

    unsafe fn finish(&mut self, status: HRESULT) -> HRESULT {
        if status == DRAGDROP_S_DROP
            && !self.target.is_null()
            && self.effect.read_unaligned() != DROPEFFECT_NONE
        {
            match registered(self.target) {
                Ok(Some(target)) => {
                    let hr = self.target_effect(&target, DROP);
                    return if hr < 0 { hr } else { status };
                }
                Ok(None) => {
                    self.effect.write_unaligned(DROPEFFECT_NONE);
                    return super::DRAGDROP_E_NOTREGISTERED;
                }
                Err(hr) => {
                    self.effect.write_unaligned(DROPEFFECT_NONE);
                    return hr;
                }
            }
        }
        self.leave();
        self.effect.write_unaligned(DROPEFFECT_NONE);
        status
    }

    unsafe fn run(&mut self, tracker: &Tracker) -> HRESULT {
        // Process tracker events only in this loop. A callback that runs a
        // nested message pump cannot recursively enter update through WndProc.
        loop {
            if input::GetCapture() != tracker.hwnd {
                return DRAGDROP_S_CANCEL;
            }
            let mut msg = MSG::default();
            match message::GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return E_FAIL,
                0 => {
                    message::PostQuitMessage(msg.wparam as i32);
                    return DRAGDROP_S_CANCEL;
                }
                _ => {}
            }
            let pos = match msg.message {
                wm::KEYFIRST..=wm::KEYLAST => {
                    self.escape |=
                        msg.message == wm::KEYDOWN && msg.wparam == keymap::VK_ESCAPE as usize;
                    msg.pt
                }
                // Synthetic timer messages do not carry a cursor position.
                wm::TIMER if msg.hwnd == tracker.hwnd as usize && msg.wparam == DRAG_TIMER => {
                    cursor::cursor_pos()
                }
                wm::MOUSEMOVE
                | wm::LBUTTONDOWN
                | wm::LBUTTONUP
                | wm::RBUTTONDOWN
                | wm::RBUTTONUP
                | wm::MBUTTONDOWN
                | wm::MBUTTONUP
                    if msg.hwnd == tracker.hwnd as usize =>
                {
                    msg.pt
                }
                _ => {
                    message::DispatchMessageW(&msg);
                    continue;
                }
            };
            let status = self.update(pos);
            if status != S_OK {
                return status;
            }
        }
    }
}

pub unsafe extern "win64" fn DoDragDrop(
    data: *mut c_void,
    source: *mut c_void,
    allowed: u32,
    effect: *mut u32,
) -> HRESULT {
    if !super::ole_initialized() {
        return CO_E_NOTINITIALIZED;
    }
    if data.is_null()
        || source.is_null()
        || effect.is_null()
        || crate::kernel32::memory::inaccessible(effect as usize, 4, true).is_some()
    {
        return E_INVALIDARG;
    }
    let tracker = match Tracker::create() {
        Ok(tracker) => tracker,
        Err(hr) => return hr,
    };
    let mut drag = Drag {
        source,
        data,
        allowed,
        effect,
        hit: null_mut(),
        target: null_mut(),
        escape: false,
        keys: 0,
        point: 0,
    };
    let status = drag.run(&tracker);
    tracker.release();
    drag.finish(status)
}

// Callback order and effect cases follow Wine 12.0-rc2
// dlls/ole32/tests/dragdrop.c, Copyright 2007 Robert Shearman, LGPL-2.1-or-later.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop};
    use crate::user32::{class, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::collections::VecDeque;
    use std::ptr::{addr_of_mut, null};

    #[derive(Debug, PartialEq)]
    enum Event {
        Query(bool, u32, bool),
        Feedback(u32),
        Enter(bool, u32, u64, u32),
        Over(u32, u64, u32),
        Leave,
        Drop(bool, u32, u64, u32, bool),
    }
    use Event::*;

    #[derive(Default)]
    struct Script {
        replies: VecDeque<HRESULT>,
        events: Vec<Event>,
        data: usize,
        refs: u32,
        enter_result: HRESULT,
        drop_result: HRESULT,
        revoke: usize,
        revoked: Option<HRESULT>,
    }

    #[repr(C)]
    struct Mock {
        table: *const usize,
        state: *mut Script,
    }

    unsafe fn state(this: *mut Mock) -> *mut Script {
        std::ptr::addr_of!((*this).state).read_unaligned()
    }

    unsafe extern "win64" fn addref(this: *mut Mock) -> u32 {
        let s = &mut *state(this);
        s.refs += 1;
        s.refs
    }

    unsafe extern "win64" fn release(this: *mut Mock) -> u32 {
        let s = &mut *state(this);
        s.refs -= 1;
        s.refs
    }

    unsafe extern "win64" fn query(this: *mut Mock, esc: i32, keys: u32) -> HRESULT {
        let s = &mut *state(this);
        s.events
            .push(Query(esc != 0, keys, !input::GetCapture().is_null()));
        s.replies.pop_front().unwrap_or(DRAGDROP_S_CANCEL)
    }

    unsafe extern "win64" fn feedback(this: *mut Mock, effect: u32) -> HRESULT {
        (*state(this)).events.push(Feedback(effect));
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    unsafe extern "win64" fn enter(
        this: *mut Mock,
        data: *mut c_void,
        keys: u32,
        pt: u64,
        effect: *mut u32,
    ) -> HRESULT {
        let s = &mut *state(this);
        s.events.push(Enter(
            s.data == data as usize,
            keys,
            pt,
            effect.read_unaligned(),
        ));
        effect.write_unaligned(DROPEFFECT_COPY | DROPEFFECT_LINK);
        let result = s.enter_result;
        let hwnd = s.revoke as HWND;
        if !hwnd.is_null() {
            let hr = RevokeDragDrop(hwnd);
            (*state(this)).revoked = Some(hr);
        }
        result
    }

    unsafe extern "win64" fn over(
        this: *mut Mock,
        keys: u32,
        pt: u64,
        effect: *mut u32,
    ) -> HRESULT {
        (*state(this))
            .events
            .push(Over(keys, pt, effect.read_unaligned()));
        effect.write_unaligned(DROPEFFECT_MOVE | DROPEFFECT_LINK);
        S_OK
    }

    unsafe extern "win64" fn leave(this: *mut Mock) -> HRESULT {
        (*state(this)).events.push(Leave);
        S_OK
    }

    unsafe extern "win64" fn drop_data(
        this: *mut Mock,
        data: *mut c_void,
        keys: u32,
        pt: u64,
        effect: *mut u32,
    ) -> HRESULT {
        let s = &mut *state(this);
        s.events.push(Drop(
            s.data == data as usize,
            keys,
            pt,
            effect.read_unaligned(),
            input::GetCapture().is_null(),
        ));
        effect.write_unaligned(DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
        s.drop_result
    }

    /// Post a finite sequence of keyboard messages to our own queue. Their
    /// stored cursor locations avoid moving the user's pointer.
    unsafe fn play(
        hwnd: HWND,
        steps: &[(POINT, u8, HRESULT)],
        allowed: u32,
        mut script: Script,
    ) -> (HRESULT, u32, Script) {
        let source_table = crate::com::register_vtable([
            0,
            0,
            0,
            query as *const () as usize,
            feedback as *const () as usize,
        ]);
        let target_table = crate::com::register_vtable([
            0,
            addref as *const () as usize,
            release as *const () as usize,
            enter as *const () as usize,
            over as *const () as usize,
            leave as *const () as usize,
            drop_data as *const () as usize,
        ]);
        let mut source = Mock {
            table: source_table.as_ptr(),
            state: addr_of_mut!(script),
        };
        let mut target = Mock {
            table: target_table.as_ptr(),
            state: addr_of_mut!(script),
        };
        let mut data = 0usize;
        script.data = addr_of_mut!(data) as usize;
        script.refs = 1;
        if !hwnd.is_null() {
            assert_eq!(RegisterDragDrop(hwnd, addr_of_mut!(target).cast()), S_OK);
            let handle = hwnd as usize;
            // A foreign thread must not call, retain or release our STA object.
            assert!(std::thread::spawn(move || {
                matches!(registered(handle as HWND), Err(E_NOTIMPL))
            })
            .join()
            .unwrap());
            assert_eq!(script.refs, 2);
        }
        for &(pt, key, status) in steps {
            script.replies.push_back(status);
            message::current_queue().post(MSG {
                message: wm::KEYDOWN,
                wparam: key as usize,
                pt,
                ..MSG::default()
            });
        }
        let cursor = cursor::GetCursor();
        let mut buffer = [0xabu8; 6];
        let effect = buffer.as_mut_ptr().add(1).cast::<u32>();
        let status = DoDragDrop(
            script.data as *mut c_void,
            addr_of_mut!(source).cast(),
            allowed,
            effect,
        );
        if !hwnd.is_null() {
            let expected = if script.revoked == Some(S_OK) {
                super::super::DRAGDROP_E_NOTREGISTERED
            } else {
                S_OK
            };
            assert_eq!(RevokeDragDrop(hwnd), expected);
        }
        assert_eq!(script.refs, 1);
        assert_eq!(cursor::GetCursor(), cursor);
        assert!(input::GetCapture().is_null());
        assert_eq!((buffer[0], buffer[5]), (0xab, 0xab));
        (status, effect.read_unaligned(), script)
    }

    #[test]
    fn drag_validation_escape_and_reposted_quit() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let entry: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                u32,
                *mut u32,
            ) -> HRESULT = DoDragDrop;
            assert_eq!(
                crate::lookup("ole32.dll", "DoDragDrop"),
                Some(entry as *const ())
            );
            assert_eq!(
                entry(null_mut(), null_mut(), 1, null_mut()),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let mut output = 0xbd;
            let mut unused = 0usize;
            let p = addr_of_mut!(unused).cast();
            assert_eq!(entry(null_mut(), p, 1, &mut output), E_INVALIDARG);
            assert_eq!(entry(p, null_mut(), 1, &mut output), E_INVALIDARG);
            assert_eq!(entry(p, p, 1, null_mut()), E_INVALIDARG);
            assert_eq!(output, 0xbd);
            let offscreen = POINT { x: -65536, y: -3 };
            assert_eq!(packed_point(offscreen), 0xffff_fffd_ffff_0000);
            let keys = button_state();
            let (hr, effect, s) = play(
                null_mut(),
                &[
                    (offscreen, keymap::VK_ESCAPE, S_OK),
                    (offscreen, b'A', DRAGDROP_S_CANCEL),
                ],
                1,
                Script::default(),
            );
            assert_eq!((hr, effect), (DRAGDROP_S_CANCEL, 0));
            assert_eq!(
                s.events,
                [
                    Query(true, keys, true),
                    Feedback(0),
                    Query(true, keys, true)
                ]
            );
            message::PostQuitMessage(42);
            let (hr, effect, s) = play(null_mut(), &[], 1, Script::default());
            assert_eq!((hr, effect), (DRAGDROP_S_CANCEL, 0));
            assert!(s.events.is_empty());
            let mut msg = MSG::default();
            assert_ne!(
                message::PeekMessageW(&mut msg, null_mut(), wm::QUIT, wm::QUIT, message::PM_REMOVE),
                0
            );
            assert_eq!((msg.message, msg.wparam), (wm::QUIT, 42));
            OleUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn drag_hits_registered_parent_masks_effects_and_handles_revoke() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            assert!(!crate::macos::active());
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let atom = class::register(class::ClassDesc {
                name: "OleDragTestParent".into(),
                style: 0,
                wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                icon_sm: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                unicode: true,
            });
            assert_ne!(atom, 0);
            let cls = atom as *const u16;
            let h = window::CreateWindowExW(
                ws::EX_TOPMOST | ws::EX_NOACTIVATE,
                cls,
                null(),
                ws::POPUP,
                20,
                30,
                240,
                180,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!h.is_null());
            window::ShowWindow(h, window::SW_SHOWNOACTIVATE);
            let child = window::CreateWindowExW(
                0,
                cls,
                null(),
                ws::CHILD | ws::VISIBLE,
                5,
                5,
                90,
                90,
                h,
                0,
                null_mut(),
                null_mut(),
            );
            let p = POINT { x: 55, y: 66 };
            assert!(!child.is_null());
            assert_eq!(window::WindowFromPoint(p), child);
            let pt = packed_point(p);
            let keys = button_state();
            let enter = (p, b'A', S_OK);
            let drop = (p, b'B', DRAGDROP_S_DROP);
            let (hr, effect, s) = play(h, &[enter, drop], 3, Script::default());
            assert_eq!((hr, effect), (DRAGDROP_S_DROP, 3));
            assert_eq!(
                s.events,
                [
                    Query(false, keys, true),
                    Enter(true, keys, pt, 3),
                    Feedback(1),
                    Over(keys, pt, 3),
                    Feedback(2),
                    Query(false, keys, true),
                    Drop(true, keys, pt, 3, true),
                ]
            );
            let (hr, effect, s) = play(
                h,
                &[enter, (p, keymap::VK_ESCAPE, DRAGDROP_S_CANCEL)],
                3,
                Script::default(),
            );
            assert_eq!((hr, effect), (DRAGDROP_S_CANCEL, 0));
            assert_eq!(&s.events[5..], &[Query(true, keys, true), Leave]);
            let (hr, effect, s) = play(h, &[drop], 2, Script::default());
            assert_eq!((hr, effect), (DRAGDROP_S_DROP, 0));
            assert_eq!(&s.events[2..], &[Feedback(0), Leave]);
            let (hr, effect, s) = play(
                h,
                &[drop],
                3,
                Script {
                    enter_result: E_FAIL,
                    ..Script::default()
                },
            );
            assert_eq!((hr, effect), (DRAGDROP_S_DROP, 0));
            assert_eq!(&s.events[2..], &[Feedback(0)]);
            let (hr, effect, _) = play(
                h,
                &[drop],
                3,
                Script {
                    drop_result: E_FAIL,
                    ..Script::default()
                },
            );
            assert_eq!((hr, effect), (E_FAIL, 3));
            let (hr, effect, s) = play(
                h,
                &[drop],
                3,
                Script {
                    revoke: h as usize,
                    ..Script::default()
                },
            );
            assert_eq!(
                (hr, effect, s.revoked),
                (super::super::DRAGDROP_E_NOTREGISTERED, 0, Some(S_OK))
            );
            assert_eq!(&s.events[2..], &[Feedback(1)]);
            assert_ne!(window::DestroyWindow(h), 0);
            assert_ne!(class::UnregisterClassW(cls, null_mut()), 0);
            OleUninitialize();
        })
        .join()
        .unwrap();
    }
}
