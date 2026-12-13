//! Edit-control modifications, one-level undo, and clipboard messages.
//! Adapted from Wine 12.0-rc2 dlls/user32/edit.c, Copyright 1994 David W.
//! Metcalfe, 1995, 1996 William Magro, 1996, 1997 Frans van Dorsselaer.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::memory;
use std::sync::Arc;

const EM_CANUNDO: u32 = 0x00c6;
const EM_UNDO: u32 = 0x00c7;
const EM_EMPTYUNDOBUFFER: u32 = 0x00cd;
const WM_CUT: u32 = 0x0300;
const WM_COPY: u32 = 0x0301;
const WM_PASTE: u32 = 0x0302;
const WM_CLEAR: u32 = 0x0303;
const WM_UNDO: u32 = 0x0304;
const CF_UNICODETEXT: u32 = 13;
const EN_MAXTEXT: usize = 0x0501;

/// A control may have a caller-supplied repertoire. Store Unicode scalar
/// values only. There is no retained shell object or guest callback.
#[derive(Debug)]
pub(super) struct InputFilter {
    allowed: Option<std::collections::HashSet<char>>,
    denied: Option<std::collections::HashSet<char>>,
}

impl InputFilter {
    pub(super) fn new(allowed: Option<Vec<u16>>, denied: Option<Vec<u16>>) -> Option<Arc<Self>> {
        if allowed.is_none() && denied.is_none() {
            return None;
        }
        let set = |units| char::decode_utf16(units).filter_map(Result::ok).collect();
        Some(Arc::new(Self {
            allowed: allowed.map(set),
            denied: denied.map(set),
        }))
    }

    fn accepts(&self, ch: char) -> bool {
        self.allowed.as_ref().is_none_or(|set| set.contains(&ch))
            && !self.denied.as_ref().is_some_and(|set| set.contains(&ch))
    }

    pub(super) fn apply(&self, units: &[u16]) -> Vec<u16> {
        let mut result = Vec::with_capacity(units.len());
        let mut chars = char::decode_utf16(units.iter().copied()).peekable();
        while let Some(unit) = chars.next() {
            let Ok(ch) = unit else { continue };
            if ch == '\r' && matches!(chars.peek(), Some(Ok('\n'))) {
                chars.next();
                if self.accepts(ch) && self.accepts('\n') {
                    result.extend([13, 10]);
                }
            } else if self.accepts(ch) {
                result.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
            }
        }
        result
    }
}

#[derive(Clone, Debug)]
pub(super) struct Undo {
    start: usize,
    inserted: usize,
    removed: Arc<Vec<u16>>,
}

impl EditState {
    pub(super) fn active_end(&self) -> usize {
        if self.reversed {
            self.sel_start
        } else {
            self.sel_end
        }
    }

    pub(super) fn anchor(&self) -> usize {
        if self.reversed {
            self.sel_end
        } else {
            self.sel_start
        }
    }

    fn select(&mut self, anchor: usize, end: usize) {
        self.reversed = anchor > end;
        self.sel_start = anchor.min(end);
        self.sel_end = anchor.max(end);
    }

    fn remember(&mut self, start: usize, deleted: &[u16], inserted: usize) {
        if let Some(undo) = self.undo.as_mut() {
            if deleted.is_empty() && (start == undo.start || start == undo.start + undo.inserted) {
                // A run of typed text is a single undoable change.
                undo.inserted += inserted;
                return;
            }
            if undo.inserted == 0 && !deleted.is_empty() {
                if start == undo.start {
                    Arc::make_mut(&mut undo.removed).extend_from_slice(deleted);
                    undo.inserted = inserted;
                    return;
                }
                if start + deleted.len() == undo.start {
                    Arc::make_mut(&mut undo.removed).splice(0..0, deleted.iter().copied());
                    undo.start = start;
                    undo.inserted = inserted;
                    return;
                }
            }
        }
        self.undo = Some(Undo {
            start,
            inserted,
            removed: Arc::new(deleted.to_vec()),
        });
    }
}

/// AppKit reports the completed text. Capture the changed span while the
/// original text is still available on the owning window's message queue.
/// Return whether the changed span includes an insertion.
pub(super) fn remember_native(h: usize, previous: &[u16], next: &[u16]) -> bool {
    let mut start = previous.iter().zip(next).take_while(|(a, b)| a == b).count();
    let split = |units: &[u16], i: usize| i != 0 && i < units.len() && paired(units[i - 1], units[i]);
    if split(previous, start) || split(next, start) {
        start -= 1;
    }
    let mut suffix = previous[start..]
        .iter()
        .rev()
        .zip(next[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if split(previous, previous.len() - suffix) || split(next, next.len() - suffix) {
        suffix -= 1;
    }
    let inserted = next.len() - start - suffix;
    if let Some(s) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
        s.remember(start, &previous[start..previous.len() - suffix], inserted);
    }
    inserted != 0
}

fn changed(h: usize) {
    if is_native_control(h) {
        let range = edit_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&h)
            .map(|s| (s.sel_start, s.sel_end));
        if let Some((lo, hi)) = range {
            crate::macos::control_set_selection(h, lo, hi);
        }
    }
    unsafe {
        edit::message(h, wm::EM_SCROLLCARET, 0, 0);
        window::InvalidateRect(h as HWND, std::ptr::null(), FALSE);
    }
}

pub(super) fn select(h: usize, anchor: usize, end: usize) {
    let Some(len) = window::internal_text(h).map(|s| s.len()) else {
        return;
    };
    {
        let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = states.get_mut(&h) else { return };
        s.select(anchor.min(len), end.min(len));
    }
    changed(h);
}

fn state(h: usize) -> Option<EditState> {
    edit_states().lock().unwrap_or_else(|e| e.into_inner()).get(&h).cloned()
}

fn replace(h: usize, start: usize, end: usize, insert: &[u16], can_undo: bool, reversing: bool) {
    let Some(w) = window::get(h) else { return };
    let (mut text, style) = {
        let d = w.data();
        (d.text.clone(), d.style)
    };
    let Some(s) = state(h) else { return };
    let start = start.min(text.len());
    let end = end.clamp(start, text.len());
    if start == end && insert.is_empty() {
        return;
    }
    let filtered;
    let insert = if let Some(filter) = s.filter.as_deref().filter(|_| !reversing && !insert.is_empty()) {
        filtered = filter.apply(insert);
        if filtered.is_empty() {
            return;
        }
        &filtered[..]
    } else {
        insert
    };
    let available = if s.limit == 0 {
        usize::MAX
    } else {
        s.limit.saturating_sub(text.len() - (end - start))
    };
    let limited = insert.len() > available;
    let mut len = insert.len().min(available);
    if limited && len > 0 && paired(insert[len - 1], insert[len]) {
        len -= 1;
    }
    if limited && len == 0 {
        // A CRLF or surrogate pair is indivisible. A remaining single
        // slot cannot accept it, so leave selection and parent untouched.
        if available == 0 {
            notify_parent_command(h, EN_MAXTEXT);
        }
        return;
    }
    let cursor = start + len;
    {
        let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = states.get_mut(&h) else { return };
        if reversing || !can_undo {
            s.undo = None;
        }
        if can_undo {
            s.remember(start, &text[start..end], len);
        }
        s.select(if reversing { start } else { cursor }, cursor);
        s.modified = true;
    }
    text.splice(
        start..end,
        insert[..len].iter().copied().map(|unit| {
            if style & ES_UPPERCASE != 0 {
                crate::strings::wupper(unit)
            } else if style & ES_LOWERCASE != 0 {
                crate::strings::wlower(unit)
            } else {
                unit
            }
        }),
    );
    window::set_internal_text(h, text);
    changed(h);
    if limited {
        notify_parent_command(h, EN_MAXTEXT);
    }
    if window::exists(h) {
        notify_parent_command(h, EN_UPDATE);
    }
    if window::exists(h) {
        notify_parent_command(h, EN_CHANGE);
        if !reversing && len != 0 && s.insert_observer.is_some() {
            notify_edit_insert(h);
        }
    }
}

pub(super) fn replace_selection(h: usize, insert: &[u16], undoable: bool) {
    if let Some(s) = state(h) {
        replace(h, s.sel_start, s.sel_end, insert, undoable, false);
    }
}

fn paired(a: u16, b: u16) -> bool {
    (a == 13 && b == 10) || ((0xd800..=0xdbff).contains(&a) && (0xdc00..=0xdfff).contains(&b))
}

pub(super) fn previous(text: &[u16], index: usize) -> usize {
    let i = index.min(text.len());
    if i >= 2 && paired(text[i - 2], text[i - 1]) {
        i - 2
    } else {
        i.saturating_sub(1)
    }
}

pub(super) fn next(text: &[u16], index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    if index + 1 < text.len() && paired(text[index], text[index + 1]) {
        index + 2
    } else {
        index + 1
    }
}

fn delete(h: usize, back: bool) {
    let Some(s) = state(h) else { return };
    let Some(text) = window::internal_text(h) else { return };
    let (mut start, mut end) = (s.sel_start, s.sel_end);
    if start == end {
        if back {
            start = previous(&text, start);
        } else {
            end = next(&text, end);
        }
    }
    replace(h, start, end, &[], true, false);
}

fn undo(h: usize, style: u32) -> LRESULT {
    if style & ES_READONLY != 0 {
        return (style & ES_MULTILINE == 0) as LRESULT;
    }
    if let Some(change) = state(h).and_then(|s| s.undo) {
        replace(
            h,
            change.start,
            change.start + change.inserted,
            &change.removed,
            true,
            true,
        );
    }
    1
}

unsafe fn allocate_text(text: &[u16]) -> HANDLE {
    let Some(size) = text.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return std::ptr::null_mut();
    };
    let block = memory::GlobalAlloc(0x2002 /* GMEM_DDESHARE | GMEM_MOVEABLE */, size);
    if block.is_null() {
        return block;
    }
    let data = memory::GlobalLock(block).cast::<u8>();
    if data.is_null() {
        memory::GlobalFree(block);
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(text.as_ptr().cast(), data, size - 2);
    data.add(size - 2).cast::<u16>().write_unaligned(0);
    memory::GlobalUnlock(block);
    block
}

unsafe fn read_text(block: HANDLE, multiline: bool) -> Option<Vec<u16>> {
    if block.is_null() {
        return None;
    }
    let units = memory::GlobalSize(block) / 2;
    let data = memory::GlobalLock(block).cast::<u16>();
    if data.is_null() {
        return None;
    }
    let mut text = Vec::new();
    let mut terminated = false;
    for i in 0..units {
        let c = data.add(i).read_unaligned();
        if c == 0 || (!multiline && c == 10) {
            if c == 10 && text.last() == Some(&13) {
                text.pop();
            }
            terminated = true;
            break;
        }
        text.push(c);
    }
    memory::GlobalUnlock(block);
    terminated.then_some(text)
}

/// Clipboard ownership changes can synchronously run another WndProc. No
/// control guard, text pointer or locked HGLOBAL survives those calls.
unsafe fn clipboard(h: usize, style: u32, msg: u32) {
    if crate::macos::is_main_thread() || window::get(h).is_none_or(|w| w.tid != crate::teb::thread_id()) {
        return;
    }
    if msg != WM_COPY && style & ES_READONLY != 0 {
        return;
    }
    let hwnd = h as HWND;
    if msg == WM_PASTE {
        if misc::OpenClipboard(hwnd) == FALSE {
            return;
        }
        let source = misc::GetClipboardData(CF_UNICODETEXT) as HANDLE;
        let text = read_text(source, style & ES_MULTILINE != 0);
        misc::CloseClipboard();
        if let Some(text) = text {
            replace_selection(h, &text, true);
        } else if style & ES_PASSWORD != 0 {
            replace_selection(h, &[], true);
        }
        return;
    }
    let Some(s) = state(h) else { return };
    if style & ES_PASSWORD != 0 || s.password_char != 0 || s.sel_start >= s.sel_end {
        return;
    }
    let Some(text) = window::internal_text(h) else { return };
    let Some(selected) = text.get(s.sel_start..s.sel_end) else {
        return;
    };
    let block = allocate_text(selected);
    if block.is_null() {
        return;
    }
    if misc::OpenClipboard(hwnd) == FALSE {
        memory::GlobalFree(block);
        return;
    }
    let transferred = misc::EmptyClipboard() != FALSE && misc::SetClipboardData(CF_UNICODETEXT, block as usize) != 0;
    misc::CloseClipboard();
    if !transferred {
        memory::GlobalFree(block);
    } else if msg == WM_CUT && window::internal_text(h).as_deref() == Some(text.as_slice()) {
        replace(h, s.sel_start, s.sel_end, &[], true, false);
    }
}

pub(super) unsafe fn message(h: usize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if !matches!(
        msg,
        EM_CANUNDO | EM_UNDO | EM_EMPTYUNDOBUFFER | WM_CUT..=WM_UNDO | wm::CHAR | wm::EM_REPLACESEL | wm::KEYDOWN
    ) {
        return None;
    }
    let style = window::get(h)?.data().style;
    let readonly = style & ES_READONLY != 0;
    let result = match msg {
        EM_CANUNDO => state(h).is_some_and(|s| s.undo.is_some()) as LRESULT,
        EM_EMPTYUNDOBUFFER => {
            if let Some(s) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
                s.undo = None;
            }
            0
        }
        EM_UNDO | WM_UNDO => undo(h, style),
        WM_CLEAR => {
            if !readonly { replace_selection(h, &[], true); }
            0
        }
        WM_CUT | WM_COPY | WM_PASTE => {
            clipboard(h, style, msg);
            0
        }
        wm::EM_REPLACESEL => {
            let Some(text) = input_text(lp) else { return Some(0) };
            replace_selection(h, &text, wp != 0);
            1
        }
        wm::KEYDOWN if wp == VK_DELETE => {
            if !readonly {
                if input::GetKeyState(0x10) < 0 && style & ES_PASSWORD == 0 {
                    send_message(h, WM_CUT, 0, 0);
                } else {
                    delete(h, false);
                }
            }
            0
        }
        wm::KEYDOWN if wp == 0x2d /* VK_INSERT */ => {
            if input::GetKeyState(0x10) < 0 && !readonly {
                send_message(h, WM_PASTE, 0, 0);
            } else if input::GetKeyState(0x11) < 0 && style & ES_PASSWORD == 0 {
                send_message(h, WM_COPY, 0, 0);
            }
            0
        }
        wm::CHAR => {
            let c = wp as u16;
            if !readonly {
                let pair = {
                    let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
                    let s = states.get_mut(&h)?;
                    if s.filter.is_some() && (0xd800..=0xdbff).contains(&c) {
                        s.pending_high = Some(c);
                        return Some(1);
                    }
                    s.pending_high.take().filter(|_| (0xdc00..=0xdfff).contains(&c))
                };
                if let Some(high) = pair {
                    if style & ES_NUMBER == 0 {
                        replace_selection(h, &[high, c], true);
                    }
                    return Some(1);
                }
            }
            match c {
                3 if style & ES_PASSWORD == 0 => { send_message(h, WM_COPY, 0, 0); }
                _ if readonly => return Some(0),
                8 if input::GetKeyState(0x11) >= 0 => delete(h, true),
                9 if style & ES_MULTILINE != 0 => replace_selection(h, &[9], true),
                10 | 13 if style & ES_MULTILINE != 0 => replace_selection(h, &[13, 10], true),
                0x16 => { send_message(h, WM_PASTE, 0, 0); }
                0x18 if style & ES_PASSWORD == 0 => { send_message(h, WM_CUT, 0, 0); }
                0x1a => { send_message(h, WM_UNDO, 0, 0); }
                _ if style & ES_NUMBER != 0 && !(48..=57).contains(&c) => return Some(0),
                _ if c >= 32 && c != 127 => replace_selection(h, &[c], true),
                _ => {}
            }
            1
        }
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{to_wide, to_wide_z};
    use crate::user32::{message as queue, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    unsafe fn make(style: u32) -> HWND {
        let hwnd = window::CreateWindowExW(
            0,
            to_wide_z("Edit").as_ptr(),
            null(),
            ws::POPUP | style,
            0,
            0,
            200,
            120,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn edit_undo_coalesces_adjacent_edits_and_flips_the_replacement() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(ES_MULTILINE);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let h = hwnd as usize;
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            let text = || String::from_utf16_lossy(&window::internal_text(h).unwrap());
            assert_eq!(send(EM_CANUNDO, 0, 0), 0);
            for c in "A😀B".encode_utf16() {
                send(wm::CHAR, c as usize, 0);
            }
            assert_eq!(text(), "A😀B");
            assert_eq!(send(EM_CANUNDO, 0, 0), 1);
            assert_eq!(send(EM_UNDO, 0, 0), 1);
            assert_eq!(text(), "");
            assert_eq!(send(WM_UNDO, 0, 0), 1);
            assert_eq!(text(), "A😀B");
            assert_eq!(send(wm::EM_GETSEL, 0, 0), make_long(0, 4));
            send(wm::EM_SETSEL, 1, 3);
            assert_eq!(EditWndProc(hwnd, wm::EM_REPLACESEL, 1, c"xx".as_ptr() as LPARAM), 1);
            assert_eq!(text(), "AxxB");
            assert_eq!(send(EM_UNDO, 0, 0), 1);
            assert_eq!(text(), "A😀B");
            assert_eq!(send(wm::EM_GETSEL, 0, 0), make_long(1, 3));
            send(WM_CLEAR, 0, 0);
            assert_eq!(text(), "AB");
            send(EM_EMPTYUNDOBUFFER, 0, 0);
            assert_eq!(send(EM_CANUNDO, 0, 0), 0);
            send(wm::EM_SETSEL, 2, 2);
            send(wm::CHAR, 8, 0);
            send(wm::CHAR, 8, 0);
            assert_eq!(text(), "");
            assert_eq!(send(EM_UNDO, 0, 0), 1);
            assert_eq!(text(), "AB");
            send(wm::EM_REPLACESEL, 0, to_wide_z("cleared").as_ptr() as LPARAM);
            assert_eq!(text(), "cleared");
            assert_eq!(send(EM_CANUNDO, 0, 0), 0);
            assert_eq!(send(wm::EM_REPLACESEL, 1, 1), 0);
            send(wm::EM_SETREADONLY, 1, 0);
            send(wm::EM_SETSEL, 0, -1);
            send(WM_CLEAR, 0, 0);
            assert_eq!(send(EM_UNDO, 0, 0), 0);
            assert_eq!(text(), "cleared");
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn post_insert_observer_can_replace_without_recursion_and_survives_native_input() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static CALLS: AtomicU32 = AtomicU32::new(0);
        fn append(hwnd: usize, flags: u32) {
            CALLS.fetch_add(flags, Ordering::Relaxed);
            send_message(hwnd, wm::EM_REPLACESEL, 1, to_wide_z("!").as_ptr() as LPARAM);
        }
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(0);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let h = hwnd as usize;
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            let text = || String::from_utf16_lossy(&window::internal_text(h).unwrap());
            let pump = || {
                let mut msg = MSG::default();
                queue::PeekMessageW(&mut msg, null_mut(), 0, 0, queue::PM_REMOVE);
            };
            CALLS.store(0, Ordering::Relaxed);
            assert!(set_edit_insert_observer(h, Some(append), 3));
            send(wm::SETTEXT, 0, to_wide_z("A").as_ptr() as LPARAM);
            send(wm::EM_SETSEL, 1, 1);
            assert_eq!(CALLS.load(Ordering::Relaxed), 0);
            send(wm::CHAR, b'B' as usize, 0);
            assert_eq!(text(), "AB!");
            send(wm::CHAR, 8, 0);
            assert_eq!(text(), "AB");
            assert_eq!(CALLS.load(Ordering::Relaxed), 3);
            assert!(set_edit_insert_observer(h, Some(append), 7));
            native_edit_text_changed(h, "ABC".into(), 3, 3);
            pump();
            assert_eq!(text(), "ABC!");
            native_edit_text_changed(h, "ABC".into(), 3, 3);
            pump();
            assert_eq!(text(), "ABC");
            assert_eq!(CALLS.load(Ordering::Relaxed), 10);
            assert!(set_edit_insert_observer(h, None, 0));
            send(wm::CHAR, b'D' as usize, 0);
            assert_eq!(text(), "ABCD");
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(!set_edit_insert_observer(h, Some(append), 1));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_input_filter_preserves_old_prefix_suffix_and_rejected_selections() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(0);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let h = hwnd as usize;
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            let text = || String::from_utf16_lossy(&window::internal_text(h).unwrap());
            let pump = || {
                let mut msg = MSG::default();
                queue::PeekMessageW(&mut msg, null_mut(), 0, 0, queue::PM_REMOVE);
            };
            assert!(set_edit_input_filter(h, Some(to_wide("a💾")), None));
            assert!(edit_accepts_insert(h, &to_wide("a💾")));
            assert!(!edit_accepts_insert(h, &to_wide("a💾!")));
            send(wm::SETTEXT, 0, to_wide_z("prefixXXsuffix").as_ptr() as LPARAM);
            send(wm::EM_SETSEL, 6, 8);
            send(wm::CHAR, b'x' as usize, 0);
            assert_eq!(text(), "prefixXXsuffix");
            assert_eq!(send(wm::EM_GETSEL, 0, 0), make_long(6, 8));
            assert_eq!(send(EM_CANUNDO, 0, 0), 0);
            for c in "💾".encode_utf16() {
                send(wm::CHAR, c as usize, 0);
            }
            assert_eq!(text(), "prefix💾suffix");
            send(EM_UNDO, 0, 0);
            assert_eq!(text(), "prefixXXsuffix");
            assert_eq!(send(wm::EM_GETSEL, 0, 0), make_long(6, 8));
            send(wm::EM_REPLACESEL, 1, to_wide_z("abc").as_ptr() as LPARAM);
            assert_eq!(text(), "prefixasuffix");
            assert!(set_edit_input_filter(h, None, Some(to_wide("/:💾"))));
            send(wm::EM_SETSEL, 6, 7);
            native_edit_text_changed(h, "prefix/:💾suffix".into(), 10, 10);
            pump();
            assert_eq!(text(), "prefixasuffix");
            assert_eq!(send(wm::EM_GETSEL, 0, 0), make_long(6, 7));
            native_edit_text_changed(h, "prefixZ/Wsuffix".into(), 9, 9);
            pump();
            assert_eq!(text(), "prefixZWsuffix");
            assert_eq!(send(wm::EM_GETSEL, 0, 0), make_long(8, 8));
            send(EM_UNDO, 0, 0);
            assert_eq!(text(), "prefixasuffix");
            assert!(set_edit_input_filter(h, None, None));
            send(wm::CHAR, b'/' as usize, 0);
            assert_eq!(text(), "prefix/suffix");
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(!set_edit_input_filter(h, Some(Vec::new()), None));
            assert!(!edit_accepts_insert(h, &to_wide("a")));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_clipboard_text_uses_bounded_movable_global_memory_without_opening_host_clipboard() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let units = to_wide("one🔵\r\ntwo");
            let mem = allocate_text(&units);
            assert!(!mem.is_null());
            assert_eq!(read_text(mem, true), Some(units));
            assert_eq!(read_text(mem, false), Some(to_wide("one🔵")));
            assert!(memory::GlobalFree(mem).is_null());
            let bad = memory::GlobalAlloc(2, 6);
            let ptr = memory::GlobalLock(bad).cast::<u8>();
            let size = memory::GlobalSize(bad);
            assert!(size >= 6);
            std::ptr::write_bytes(ptr, 0x41, size);
            memory::GlobalUnlock(bad);
            assert_eq!(read_text(bad, true), None);
            assert!(memory::GlobalFree(bad).is_null());
        }
    }
}
