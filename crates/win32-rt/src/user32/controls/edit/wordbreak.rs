//! Guest EDITWORDBREAKPROC calls used by navigation and soft line wrapping.
//! Adapted from Wine 12.0-rc2 dlls/user32/edit.c.
//! Copyright 1994 David W. Metcalfe, 1995-1996 William Magro,
//! 1996-1997 Frans van Dorsselaer. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::cell::RefCell;
use std::collections::HashSet;

thread_local! {
    // A word break hook can query its own line layout. Compute a default
    // layout in that nested call, without invoking the same hook recursively.
    static ACTIVE: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

enum Buffer {
    Wide(Vec<u16>),
    Ansi { bytes: Vec<u8>, offsets: Vec<usize> },
}

impl Buffer {
    fn new(text: &[u16], ansi: bool) -> Self {
        if !ansi {
            let mut v = text.to_vec();
            v.push(0);
            return Self::Wide(v);
        }
        // Keep a map for this layout so each new line needs neither a
        // conversion of the whole suffix nor a scan of the preceding lines.
        let mut offsets = Vec::with_capacity(text.len() + 1);
        let mut bytes = Vec::with_capacity(text.len() + 1);
        for c in char::decode_utf16(text.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            offsets.push(bytes.len());
            if c.len_utf16() == 2 {
                offsets.push(bytes.len());
            }
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
        offsets.push(bytes.len());
        bytes.push(0);
        Self::Ansi { bytes, offsets }
    }

    fn run(
        &mut self,
        start: usize,
        index: usize,
        end: usize,
        call: impl FnOnce(u64, usize, usize) -> i32,
    ) -> Option<usize> {
        match self {
            Self::Wide(units) => {
                let result = call(units[start..].as_mut_ptr() as u64, index - start, end - start);
                start.checked_add(usize::try_from(result).ok()?).filter(|i| *i <= end)
            }
            Self::Ansi { bytes, offsets } => {
                let first = offsets[start];
                let result = call(
                    bytes[first..].as_mut_ptr() as u64,
                    offsets[index] - first,
                    offsets[end] - first,
                );
                let byte = first.checked_add(usize::try_from(result).ok()?)?;
                let pos = offsets[..=end].partition_point(|b| *b < byte);
                (pos <= end && offsets[pos] == byte).then_some(pos)
            }
        }
    }
}

pub(super) struct Hook {
    hwnd: usize,
    proc: usize,
    source: usize,
    buffer: Buffer,
}

impl Drop for Hook {
    fn drop(&mut self) {
        ACTIVE.with(|a| a.borrow_mut().remove(&self.hwnd));
    }
}

impl Hook {
    pub(super) fn begin(h: usize, layout: &Layout) -> Option<Self> {
        let proc = layout.state.word_break_proc;
        if proc == 0 {
            return None;
        }
        let w = window::get(h)?;
        if w.tid != crate::teb::thread_id()
            || !misc::can_invoke_guest_hooks_on_this_thread()
            || !crate::has_guest_dispatcher()
            || !is_validated_guest_wndproc_target(proc)
        {
            set_error(e::INVALID_PARAMETER);
            return None;
        }
        let source = w.data().text.as_ptr() as usize;
        if !ACTIVE.with(|a| a.borrow_mut().insert(h)) {
            return None;
        }
        let ansi = !w.class.unicode || layout.state.word_break_ansi;
        Some(Self {
            hwnd: h,
            proc,
            source,
            buffer: Buffer::new(layout.display(), ansi),
        })
    }

    /// Check state after every reentrant call. Only compare the entire
    /// source string once after layout, including same-address replacements.
    pub(super) fn current(&self, layout: &Layout, final_check: bool) -> bool {
        let Some(w) = window::get(self.hwnd) else { return false };
        {
            let d = w.data();
            if d.text.len() != layout.text.len()
                || d.text.as_ptr() as usize != self.source
                || (final_check && d.text != layout.text)
            {
                return false;
            }
        }
        edit_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.hwnd)
            .is_some_and(|s| {
                s.word_break_proc == self.proc
                    && s.word_break_ansi == layout.state.word_break_ansi
                    && s.font == layout.state.font
                    && s.margins == layout.state.margins
                    && s.password_char == layout.state.password_char
                    && s.tabs == layout.state.tabs
                    && s.format == layout.state.format
            })
    }

    pub(super) fn call(
        &mut self,
        layout: &Layout,
        start: usize,
        index: usize,
        end: usize,
        right: bool,
    ) -> Option<usize> {
        let proc = self.proc;
        // A callback in an earlier row could have unmapped this target.
        if !is_validated_guest_wndproc_target(proc) {
            set_error(e::INVALID_PARAMETER);
            return None;
        }
        let pos = self.buffer.run(start, index, end, |ptr, at, count| unsafe {
            crate::call_guest8(proc, ptr, at as u64, count as u64, right as u64, 0, 0, 0, 0) as i32
        })?;
        // Reject results inside a UTF-16 surrogate pair or CRLF.
        (pos == 0 || editing::next(&layout.text, pos - 1) == pos).then_some(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_offsets_reject_partial_character_and_out_of_range_results() {
        let text = "Aé💾B".encode_utf16().collect::<Vec<_>>();
        let mut buf = Buffer::new(&text, true);
        assert_eq!(
            buf.run(1, 4, 5, |_, at, count| {
                assert_eq!((at, count), (6, 7));
                2
            }),
            Some(2)
        );
        assert_eq!(buf.run(1, 4, 5, |_, _, _| 4), None);
        assert_eq!(buf.run(1, 4, 5, |_, _, _| 6), Some(4));
        assert_eq!(buf.run(1, 4, 5, |_, _, _| 8), None);
        assert_eq!(buf.run(1, 4, 5, |_, _, _| -1), None);
        let mut wide = Buffer::new(&text, false);
        assert_eq!(
            wide.run(1, 4, 5, |_, at, count| {
                assert_eq!((at, count), (3, 4));
                3
            }),
            Some(4)
        );
        assert_eq!(wide.run(1, 4, 5, |_, _, _| 5), None);
    }
}
