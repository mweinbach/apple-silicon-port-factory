//! ANSI entry point, layout, insertion point and offscreen rendering for EDIT.
//!
//! Adapted from Wine 12.0-rc2 dlls/user32/edit.c and winproc.c.
//! Copyright 1994 David W. Metcalfe, 1995-1996 William Magro,
//! 1996-1997 Frans van Dorsselaer, 1995 Martin von Loewis, 1996 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32;

mod wordbreak;

const EM_GETRECT: u32 = 0x00b2;
const EM_SETRECT: u32 = 0x00b3;
const EM_SETRECTNP: u32 = 0x00b4;
const EM_SCROLL: u32 = 0x00b5;
const EM_LINESCROLL: u32 = 0x00b6;
const EM_GETTHUMB: u32 = 0x00be;
const EM_LINEFROMCHAR: u32 = 0x00c9;
const EM_SETTABSTOPS: u32 = 0x00cb;
const EM_GETFIRSTVISIBLELINE: u32 = 0x00ce;
const EM_SETMARGINS: u32 = 0x00d3;
const EM_GETMARGINS: u32 = 0x00d4;
const EM_POSFROMCHAR: u32 = 0x00d6;
const EM_CHARFROMPOS: u32 = 0x00d7;
const EM_SETIMESTATUS: u32 = 0x00d8;
const EM_GETIMESTATUS: u32 = 0x00d9;
const WM_HSCROLL: u32 = 0x0114;
const WM_VSCROLL: u32 = 0x0115;
const WM_PRINTCLIENT: u32 = 0x0318;
const EN_HSCROLL: usize = 0x0601;
const EN_VSCROLL: usize = 0x0602;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollCause {
    Layout,
    Move,
    ThumbTrack(i32),
    ThumbPosition(i32),
}

pub(super) unsafe fn ansi_out(text: &[u16], dst: LPARAM, cap: usize, line: bool) -> LRESULT {
    if cap == 0 || dst == 0 {
        return 0;
    }
    let text = String::from_utf16_lossy(text);
    let mut n = text.len().min(cap - usize::from(!line));
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    let nul = n < cap;
    if !guest::valid(dst as usize, n + usize::from(nul), true) {
        set_error(e::NOACCESS);
        return 0;
    }
    let p = dst as *mut u8;
    std::ptr::copy_nonoverlapping(text.as_ptr(), p, n);
    if nul {
        p.add(n).write_unaligned(0);
    }
    n as LRESULT
}

/// This export is the ANSI procedure itself. Sending a second message here
/// would re-enter any subclass that calls the original procedure.
pub(super) unsafe fn ansi(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    if w.tid != crate::teb::thread_id() {
        set_error(e::WINDOW_OF_OTHER_THREAD);
        return 0;
    }
    let is_edit = w.class.name.eq_ignore_ascii_case("Edit")
        || edit_states().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&h);
    if !is_edit && msg != wm::NCCREATE {
        return defproc::DefWindowProcA(hwnd, msg, wp, lp);
    }
    match msg {
        0xd0 /* EM_SETWORDBREAKPROC */ => {
            set_word_break(h, lp as usize, true);
            0
        }
        wm::NCCREATE if lp != 0 => {
            if !guest::valid(lp as usize, std::mem::size_of::<window::CREATESTRUCT>(), false) {
                set_error(e::NOACCESS);
                return 0;
            }
            let mut create = (lp as *const window::CREATESTRUCT).read_unaligned();
            let name;
            if create.name > 0xffff {
                let Some(text) = guest::text(create.name as *const u8, true, 1 << 20) else {
                    set_error(e::NOACCESS);
                    return 0;
                };
                name = crate::strings::to_wide_z(&text);
                create.name = name.as_ptr() as usize;
            }
            let ret = edit_wndproc(hwnd, msg, wp, &create as *const _ as LPARAM);
            if ret != 0 {
                edit_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(h)
                    .or_default();
            }
            ret
        }
        wm::SETTEXT | wm::EM_REPLACESEL if lp != 0 => {
            let Some(text) = guest::text(lp as *const u8, true, 1 << 20) else {
                set_error(e::NOACCESS);
                return 0;
            };
            let wide = crate::strings::to_wide_z(&text);
            edit_wndproc(hwnd, msg, wp, wide.as_ptr() as LPARAM)
        }
        wm::GETTEXTLENGTH => String::from_utf16_lossy(&window::internal_text(h).unwrap_or_default()).len() as LRESULT,
        wm::GETTEXT => ansi_out(
            &window::internal_text(h).unwrap_or_default(),
            lp,
            wp as u32 as usize,
            false,
        ),
        wm::EM_GETLINE => Layout::read(h).map_or(0, |layout| layout.get_line(wp, lp, true)),
        wm::CHAR | wm::EM_SETPASSWORDCHAR => {
            let pair = (wp as u16).to_le_bytes();
            let bytes = if pair[1] == 0 { &pair[..1] } else { &pair[..] };
            let wide = String::from_utf8_lossy(bytes).encode_utf16().next().unwrap_or(0);
            edit_wndproc(hwnd, msg, wide as usize, lp)
        }
        wm::EM_GETPASSWORDCHAR => {
            let c = edit_wndproc(hwnd, msg, wp, lp);
            if c > 0x7f {
                0
            } else {
                c
            }
        }
        _ => edit_wndproc(hwnd, msg, wp, lp),
    }
}

struct Layout {
    state: EditState,
    style: u32,
    client: RECT,
    format: RECT,
    width: i32,
    height: i32,
    text: Vec<u16>,
    lines: Vec<(usize, usize)>,
    masked: Option<Vec<u16>>,
    // The x after each UTF-16 unit is local to its visual row. A surrogate
    // pair shares one advance. CRLF occupies two buffer positions and no ink.
    advances: Vec<i32>,
}

impl Layout {
    fn read(h: usize) -> Option<Self> {
        let w = window::get(h)?;
        let style = w.data().style;
        let state = edit_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&h)
            .cloned()?;
        let text = window::internal_text(h)?;
        let masked = (state.password_char != 0).then(|| vec![state.password_char; text.len()]);
        let (cx, cy) = window::client_size(h)?;
        let client = RECT::new(0, 0, cx, cy);
        let mut format = state.format.unwrap_or(client);
        let border = i32::from(state.format.is_none() && style & ws::BORDER != 0);
        format.left = format.left.saturating_add(i32::from(state.margins.0) + border);
        format.right = format
            .right
            .saturating_sub(i32::from(state.margins.1) + border)
            .max(format.left);
        format.top = format.top.saturating_add(border);
        format.bottom = format.bottom.saturating_sub(border).max(format.top);
        let dc = unsafe { gdi32::CreateCompatibleDC(0) };
        if dc == 0 {
            return None;
        }
        let mut height = 0;
        let width = unsafe {
            if state.font != 0 {
                gdi32::SelectObject(dc, state.font);
            }
            gdi32::GdiGetCharDimensions(dc, std::ptr::null_mut(), &mut height)
        };
        let mut advances = vec![0; text.len()];
        let mut size = gdi32::SIZE { cx: 0, cy: 0 };
        let display = masked.as_deref().unwrap_or(&text);
        let measured = text.is_empty()
            || unsafe {
                gdi32::GetTextExtentExPointW(
                    dc,
                    display.as_ptr(),
                    display.len() as i32,
                    i32::MAX,
                    std::ptr::null_mut(),
                    advances.as_mut_ptr(),
                    &mut size,
                ) != FALSE
            };
        unsafe {
            gdi32::DeleteDC(dc);
        }
        if !measured || width <= 0 || height <= 0 {
            return None;
        }
        let mut layout = Self {
            state,
            style,
            client,
            format,
            width,
            height,
            text,
            masked,
            advances,
            lines: Vec::new(),
        };
        layout.break_lines(h)?;
        Some(layout)
    }

    fn display(&self) -> &[u16] {
        self.masked.as_deref().unwrap_or(&self.text)
    }

    fn wrap(&self) -> bool {
        self.style & ES_MULTILINE != 0
            && (self.style & (ES_AUTOHSCROLL | ws::HSCROLL) == 0 || self.style & (ES_RIGHT | ES_CENTER) != 0)
    }

    fn next_tab(&self, x: i32, stop: &mut usize) -> i32 {
        let interval = if let [one] = self.state.tabs.as_ref() {
            paint::tab_pixel(*one, self.width).max(1)
        } else {
            while let Some(&dlu) = self.state.tabs.get(*stop) {
                *stop += 1;
                let at = paint::tab_pixel(dlu, self.width);
                if at > x {
                    return at;
                }
            }
            self.width.saturating_mul(8)
        };
        x.saturating_add(interval - x % interval)
    }

    fn break_lines(&mut self, h: usize) -> Option<()> {
        if self.style & ES_MULTILINE == 0 {
            self.lines.push((0, self.text.len()));
            return Some(());
        }
        let width = self.format.right.saturating_sub(self.format.left);
        let wrap = self.wrap() && width > self.width;
        let mut hook = wrap.then(|| wordbreak::Hook::begin(h, self)).flatten();
        // Keep the original GDI widths for the part of a word that may
        // move to the next row. No repeated measurements of long prefixes.
        let raw = self.advances.clone();
        for (mut start, end) in edit_line_ranges(&self.text) {
            loop {
                let (mut i, mut x, mut stop) = (start, 0i32, 0usize);
                let mut boundary = None;
                while i < end {
                    let j = editing::next(&self.text, i);
                    let next = if self.text[i] == 9 {
                        self.next_tab(x, &mut stop)
                    } else {
                        let before = if i == 0 { 0 } else { raw[i - 1] };
                        x.saturating_add(raw[j - 1].saturating_sub(before))
                    };
                    if wrap && next > width && i > start {
                        // WB_LEFT receives the rest of the hard line. We already
                        // know the last fitting character from measured advances,
                        // so an empty or overwide result forces a split there.
                        if let Some(callback) = &mut hook {
                            let result = callback.call(self, start, i, end, false);
                            if !callback.current(self, false) {
                                return None;
                            }
                            if let Some(at) = result.filter(|at| *at > start && *at <= i) {
                                i = at;
                            }
                        } else {
                            i = boundary.unwrap_or(i);
                        }
                        break;
                    }
                    self.advances[i..j].fill(next);
                    if matches!(self.text[i], 9 | 32) {
                        boundary = Some(j);
                    }
                    x = next;
                    i = j;
                }
                self.lines.push((start, i));
                if i == end {
                    break;
                }
                start = i;
            }
        }
        hook.as_ref().is_none_or(|cb| cb.current(self, true)).then_some(())
    }

    unsafe fn get_line(&self, row: WPARAM, lp: LPARAM, ansi: bool) -> LRESULT {
        let row = if self.style & ES_MULTILINE != 0 { row } else { 0 };
        let Some(&(start, end)) = self.lines.get(row) else {
            return 0;
        };
        if !guest::valid(lp as usize, 2, false) {
            set_error(e::NOACCESS);
            return 0;
        }
        let cap = (lp as *const u16).read_unaligned() as usize;
        let line = &self.text[start..end];
        if ansi {
            return ansi_out(line, lp, cap, true);
        }
        if cap == 0 {
            return 0;
        }
        let n = line.len().min(cap);
        if !guest::valid(lp as usize, 2 * (n + usize::from(n < cap)), true) {
            set_error(e::NOACCESS);
            return 0;
        }
        let dst = lp as *mut u16;
        for (i, unit) in line[..n].iter().enumerate() {
            dst.add(i).write_unaligned(*unit);
        }
        if n < cap {
            dst.add(n).write_unaligned(0);
        }
        n as LRESULT
    }

    fn line(&self, index: usize) -> usize {
        self.lines
            .partition_point(|&(start, _)| start <= index)
            .saturating_sub(1)
    }

    fn width(&self, start: usize, end: usize) -> i32 {
        if end <= start {
            return 0;
        }
        self.advances[end - 1]
    }

    fn line_start(&self, row: usize) -> POINT {
        let (start, end) = self.lines[row];
        let align = self.style & (ES_CENTER | ES_RIGHT);
        let extra = if align == 0 {
            0
        } else {
            let space = self
                .format
                .right
                .saturating_sub(self.format.left)
                .saturating_sub(self.width(start, end));
            if align == ES_CENTER {
                space / 2
            } else {
                space
            }
        };
        POINT {
            x: self
                .format
                .left
                .saturating_sub(self.state.scroll_x)
                .saturating_add(extra),
            y: self
                .format
                .top
                .saturating_add((row as i32 - self.state.scroll_y).saturating_mul(self.height)),
        }
    }

    fn pos(&self, index: usize) -> POINT {
        let row = self.line(index);
        let (start, end) = self.lines[row];
        let mut p = self.line_start(row);
        p.x = p.x.saturating_add(self.width(start, index.min(end)));
        p
    }

    fn hit(&self, x: i32, y: i32) -> (usize, usize) {
        let row = y
            .saturating_sub(self.format.top)
            .div_euclid(self.height)
            .saturating_add(self.state.scroll_y)
            .clamp(0, self.lines.len() as i32 - 1) as usize;
        let (start, end) = self.lines[row];
        let dx = x.saturating_sub(self.line_start(row).x);
        if dx <= 0 || start == end {
            return (start, row);
        }
        let mut index = start + self.advances[start..end].partition_point(|&p| p <= dx);
        if index < end {
            let step = editing::next(&self.text, index).min(end) - index;
            let low = self.width(start, index);
            let high = self.width(start, index + step);
            if dx - low >= high - dx {
                index += step;
            }
        }
        (index, row)
    }

    fn page(&self) -> i32 {
        (self.format.bottom.saturating_sub(self.format.top) / self.height).max(1)
    }

    fn text_width(&self) -> i32 {
        self.lines
            .iter()
            .map(|&(start, end)| self.width(start, end))
            .max()
            .unwrap_or(0)
    }

    fn page_width(&self) -> i32 {
        self.format.right.saturating_sub(self.format.left).max(1)
    }

    fn scroll_extent(&self, bar: i32) -> i32 {
        if bar == 1 {
            (self.lines.len() as i32 - self.page()).max(0)
        } else {
            (self.text_width() - self.page_width()).max(0)
        }
    }

    fn has_scrollbar(&self, bar: i32) -> bool {
        let flag = if bar == 1 { ws::VSCROLL } else { ws::HSCROLL };
        self.style & ES_MULTILINE != 0 && self.style & flag != 0
    }

    fn auto_scroll(&self, bar: i32) -> bool {
        if self.style & ES_MULTILINE == 0 {
            return false;
        }
        if bar == 1 {
            self.style & (ES_AUTOVSCROLL | ws::VSCROLL) != 0
        } else {
            !self.wrap()
        }
    }

    fn thumb(&self, h: usize, bar: i32) -> i32 {
        if !self.auto_scroll(bar) {
            return 0;
        }
        if self.has_scrollbar(bar) {
            return unsafe { GetScrollPos(h as HWND, bar) };
        }
        let extent = self.scroll_extent(bar);
        let pos = if bar == 1 {
            self.state.scroll_y
        } else {
            self.state.scroll_x
        };
        if extent == 0 {
            0
        } else {
            (i64::from(pos.min(extent)) * 100 / i64::from(extent)) as i32
        }
    }

    fn scroll(&mut self, h: usize, x: i32, y: i32, cause: ScrollCause) -> i32 {
        let row = y.clamp(0, self.scroll_extent(1));
        let col = if x <= 0 || self.wrap() {
            0
        } else {
            // Reserve a pixel at the end of the line for the insertion point.
            x.min(
                self.text_width()
                    .saturating_add(1)
                    .saturating_sub(self.page_width())
                    .max(0),
            )
        };
        let dx = col - self.state.scroll_x;
        let dy = row - self.state.scroll_y;
        if dx != 0 || dy != 0 {
            self.state.scroll_y = row;
            self.state.scroll_x = col;
            if let Some(s) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
                s.scroll_y = row;
                s.scroll_x = col;
            }
            unsafe {
                window::InvalidateRect(h as HWND, std::ptr::null(), TRUE);
            }
        }
        for bar in [0, 1] {
            if !self.has_scrollbar(bar) || cause == ScrollCause::ThumbTrack(bar) {
                continue;
            }
            let (count, page, pos) = if bar == 1 {
                (self.lines.len() as i32, self.page(), row)
            } else {
                (self.text_width(), self.page_width(), col)
            };
            // The edit retains its styled bars even when all text fits.
            scroll::sync_standard(h, bar, count, page, pos, true);
        }
        let p = self.pos(self.state.active_end());
        caret::set_edit_pos(h, p, self.format);
        if cause != ScrollCause::Layout {
            for (bar, delta, code) in [(0, dx, EN_HSCROLL), (1, dy, EN_VSCROLL)] {
                if cause != ScrollCause::ThumbTrack(bar) && (delta != 0 || cause == ScrollCause::ThumbPosition(bar)) {
                    notify_parent_command(h, code);
                }
            }
        }
        dy
    }

    fn scrollbar(&mut self, h: usize, bar: i32, wp: WPARAM) -> LRESULT {
        if !self.auto_scroll(bar) {
            return 0;
        }
        let mut cause = ScrollCause::Move;
        let action = wp as u16 as u32;
        let pos = (wp >> 16) as u16 as i32;
        let extent = self.scroll_extent(bar);
        let (previous, line, page) = if bar == 1 {
            (self.state.scroll_y, 1, self.page())
        } else {
            (
                self.state.scroll_x,
                self.width,
                (self.page_width() / 3 / self.width).max(1) * self.width,
            )
        };
        let target = match action {
            0 => previous.saturating_sub(line),
            1 => previous.saturating_add(line),
            2 => previous.saturating_sub(page),
            3 => previous.saturating_add(page),
            4 | 5 => {
                cause = if action == 5 {
                    ScrollCause::ThumbTrack(bar)
                } else {
                    ScrollCause::ThumbPosition(bar)
                };
                if self.has_scrollbar(bar) {
                    scroll::tracked_position(h, bar, wp).unwrap_or(pos)
                } else if pos <= 100 {
                    (i64::from(pos) * i64::from(extent) / 100) as i32
                } else {
                    return 0;
                }
            }
            6 => 0,
            7 => extent,
            EM_GETTHUMB => return self.thumb(h, bar) as LRESULT,
            EM_LINESCROLL => previous.saturating_add(pos as i16 as i32),
            _ => return 0,
        }
        .clamp(0, extent);
        let (x, y) = if bar == 1 {
            (self.state.scroll_x, target)
        } else {
            (target, self.state.scroll_y)
        };
        self.scroll(h, x, y, cause);
        0
    }

    unsafe fn wheel(&mut self, h: usize, wp: WPARAM) -> LRESULT {
        let mut lines = 0u32;
        if misc::SystemParametersInfoW(
            0x68, /* SPI_GETWHEELSCROLLLINES */
            0,
            (&mut lines as *mut u32).cast(),
            0,
        ) == FALSE
            || lines == 0
        {
            return 0;
        }
        let lines = i64::from(lines.min(self.lines.len() as u32));
        let delta = i32::from((wp >> 16) as i16);
        let scroll = {
            let mut map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
            let Some(state) = map.get_mut(&h) else { return 0 };
            if state.wheel_remainder.signum() != delta.signum() {
                state.wheel_remainder = 0;
            }
            state.wheel_remainder += delta;
            let n = i64::from(state.wheel_remainder) * lines / 120;
            state.wheel_remainder -= (n * 120 / lines) as i32;
            n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        self.scroll(
            h,
            self.state.scroll_x,
            self.state.scroll_y.saturating_sub(scroll),
            ScrollCause::Move,
        );
        1
    }
}

pub(super) fn focus(h: usize) {
    let Some(layout) = Layout::read(h) else { return };
    if unsafe { CreateCaret(h as HWND, 0, 1, layout.height) } == TRUE {
        let p = layout.pos(layout.state.active_end());
        caret::set_edit_pos(h, p, layout.format);
        caret::visible(h, true);
    }
}

pub(super) fn sync(h: usize) {
    if let Some(mut layout) = Layout::read(h) {
        layout.scroll(h, layout.state.scroll_x, layout.state.scroll_y, ScrollCause::Layout);
    }
}

unsafe fn paint(h: usize, dc: usize) {
    if !caret::drawable(dc) {
        return;
    }
    let Some(w) = window::get(h) else { return };
    let (parent, style) = {
        let d = w.data();
        (d.parent, d.style)
    };
    let disabled = style & ws::DISABLED != 0;
    let readonly = disabled || style & ES_READONLY != 0;
    let saved = gdi32::SaveDC(dc);
    if saved == 0 {
        return;
    }
    let brush = if parent == 0 {
        0
    } else {
        send_message(
            parent,
            if readonly {
                wm::CTLCOLORSTATIC
            } else {
                0x0133 /* WM_CTLCOLOREDIT */
            },
            dc,
            h as LPARAM,
        ) as usize
    };
    if let Some(layout) = Layout::read(h) {
        let client = layout.client;
        let default_bg = if readonly { 15 } else { 5 };
        let bg = if brush != 0 {
            brush
        } else {
            misc::GetSysColorBrush(default_bg)
        };
        gdi32::IntersectClipRect(dc, client.left, client.top, client.right, client.bottom);
        misc::FillRect(dc, &client, bg);
        if layout.state.font != 0 {
            gdi32::SelectObject(dc, layout.state.font);
        }
        let fmt = layout.format;
        gdi32::IntersectClipRect(dc, fmt.left, fmt.top, fmt.right, fmt.bottom);
        gdi32::SetBkMode(dc, 1);
        let normal = if disabled {
            misc::GetSysColor(17)
        } else if brush == 0 {
            misc::GetSysColor(8)
        } else {
            gdi32::GetTextColor(dc)
        };
        let rev = !disabled && (h == input::focus_window() || style & ES_NOHIDESEL != 0);
        let mut row = layout.state.scroll_y.max(0) as usize;
        while row < layout.lines.len() {
            let origin = layout.line_start(row);
            if origin.y >= fmt.bottom {
                break;
            }
            let (from, to) = layout.lines[row];
            let lo = if rev {
                layout.state.sel_start.clamp(from, to)
            } else {
                to
            };
            let hi = if rev { layout.state.sel_end.clamp(lo, to) } else { to };
            for (a, b, selected) in [(from, lo, false), (lo, hi, true), (hi, to, false)] {
                if a == b {
                    continue;
                }
                let x = origin.x.saturating_add(layout.width(from, a));
                if selected {
                    let rect = RECT::new(
                        x,
                        origin.y,
                        origin.x.saturating_add(layout.width(from, b)),
                        origin.y.saturating_add(layout.height),
                    );
                    misc::FillRect(dc, &rect, misc::GetSysColorBrush(13));
                }
                gdi32::SetTextColor(dc, if selected { misc::GetSysColor(14) } else { normal });
                let mut run = a;
                while run < b {
                    let end = if layout.style & ES_MULTILINE == 0 {
                        b
                    } else {
                        layout.display()[run..b]
                            .iter()
                            .position(|&c| c == 9)
                            .map_or(b, |i| run + i)
                    };
                    if end > run {
                        let x = origin.x.saturating_add(layout.width(from, run));
                        gdi32::TextOutW(dc, x, origin.y, layout.display()[run..end].as_ptr(), (end - run) as i32);
                    }
                    run = end + 1;
                }
            }
            row += 1;
        }
        caret::draw(h, dc);
    }
    gdi32::RestoreDC(dc, saved);
}

fn default_break(text: &[u16], index: usize, right: bool) -> usize {
    let space = |ch: u16| char::from_u32(u32::from(ch)).is_some_and(char::is_whitespace);
    let mut i = index.min(text.len());
    if right {
        while i < text.len() && !space(text[i]) {
            i = editing::next(text, i);
        }
        while i < text.len() && space(text[i]) {
            i = editing::next(text, i);
        }
    } else {
        while i > 0 && space(text[i - 1]) {
            i = editing::previous(text, i);
        }
        while i > 0 && !space(text[i - 1]) {
            i = editing::previous(text, i);
        }
    }
    i
}

pub(super) unsafe fn set_word_break(h: usize, proc: usize, ansi: bool) {
    {
        let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = states.get_mut(&h) else { return };
        if (state.word_break_proc, state.word_break_ansi) == (proc, ansi) {
            return;
        }
        state.word_break_proc = proc;
        state.word_break_ansi = ansi;
    }
    if window::get(h).is_some_and(|w| w.data().style & ES_MULTILINE != 0) {
        sync(h);
        if window::exists(h) {
            window::InvalidateRect(h as HWND, std::ptr::null(), TRUE);
        }
    }
}

fn word_break(h: usize, layout: &Layout, index: usize, right: bool) -> Option<usize> {
    let row = layout.line(index);
    let (start, end) = layout.lines[row];
    let index = index.clamp(start, end);
    if layout.state.word_break_proc == 0 {
        return Some(start + default_break(&layout.display()[start..end], index - start, right));
    }
    let mut callback = wordbreak::Hook::begin(h, layout)?;
    let result = callback.call(layout, start, index, end, right)?;
    callback.current(layout, true).then_some(result)
}

unsafe fn keyboard(h: usize, key: WPARAM) -> Option<LRESULT> {
    if !matches!(key, 0x21..=0x28 | 0x73) {
        return None;
    }
    if input::GetKeyState(0x12) < 0 {
        return Some(0);
    }
    if matches!(key, 0x21 | 0x22 | 0x26 | 0x28 | 0x73) {
        if let Some((parent, _)) = combo::edit_owner(h) {
            return Some(send_message(parent, wm::KEYDOWN, key, 0));
        }
    }
    let l = Layout::read(h)?;
    let multi = l.style & ES_MULTILINE != 0;
    let extend = input::GetKeyState(0x10) < 0;
    let control = input::GetKeyState(0x11) < 0;
    let end = l.state.active_end().min(l.text.len());
    let row = l.line(end);
    let (first, last) = l.lines[row];
    let next = match key {
        0x23 => {
            if control {
                l.text.len()
            } else {
                last
            }
        } // VK_END
        0x24 => {
            if control {
                0
            } else {
                first
            }
        } // VK_HOME
        0x21 | 0x22 | 0x26 | 0x28 if multi => {
            let delta = match key {
                0x21 => -l.page(),
                0x22 => l.page(),
                0x26 => -1,
                _ => 1,
            };
            let p = l.pos(end);
            l.hit(p.x, p.y.saturating_add(delta.saturating_mul(l.height))).0
        }
        0x25 | 0x26 if control && end > first => word_break(h, &l, end, false)?,
        0x27 | 0x28 if control && end < last => word_break(h, &l, end + 1, true)?,
        0x25 | 0x26 => editing::previous(&l.text, end),
        0x27 | 0x28 => editing::next(&l.text, end),
        _ => return None,
    };
    let anchor = if extend { l.state.anchor() } else { next };
    editing::select(h, anchor, next);
    Some(0)
}

unsafe fn mouse(h: usize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    // A standard nonclient drag captures this same HWND. Route subsequent
    // client coordinates to the pending bar before edit selection handling.
    if matches!(msg, wm::MOUSEMOVE | wm::LBUTTONUP) {
        if let Some(result) = scroll::window_message(h, msg, wp, lp) {
            return Some(result);
        }
    }
    let hwnd = h as HWND;
    if matches!(msg, wm::LBUTTONDOWN | wm::LBUTTONDBLCLK) {
        if window::IsWindowEnabled(hwnd) == FALSE {
            return Some(0);
        }
        input::SetCapture(hwnd);
    }
    if input::GetCapture() != hwnd {
        return None;
    }
    if msg == wm::LBUTTONUP {
        input::ReleaseCapture();
        return Some(0);
    }
    let l = Layout::read(h)?;
    let point = l.hit(lp as i16 as i32, (lp >> 16) as i16 as i32).0;
    if msg == wm::LBUTTONDBLCLK {
        let first = word_break(h, &l, point, false)?;
        let last = word_break(h, &l, point, true)?;
        editing::select(h, first, last);
    } else {
        let anchor = if msg == wm::MOUSEMOVE || wp & 4 != 0 {
            l.state.anchor()
        } else {
            point
        };
        editing::select(h, anchor, point);
    }
    if msg == wm::LBUTTONDOWN && input::focus_window() != h && window::exists(h) {
        input::SetFocus(hwnd);
    }
    Some(0)
}

pub(super) unsafe fn message(h: usize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        wm::KEYDOWN => return keyboard(h, wp),
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK | wm::LBUTTONUP | wm::MOUSEMOVE => return mouse(h, msg, wp, lp),
        wm::PAINT if wp == 0 => {
            let mut ps = std::mem::zeroed();
            let dc = window::BeginPaint(h as HWND, &mut ps);
            if dc != 0 {
                paint(h, dc);
                window::EndPaint(h as HWND, &ps);
            }
            return Some(0);
        }
        WM_PRINTCLIENT | wm::PAINT if wp != 0 => {
            paint(h, wp);
            return Some(0);
        }
        EM_GETIMESTATUS | EM_SETIMESTATUS => {
            if wp != 1 {
                return Some(1);
            }
            let mut map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
            let state = map.get_mut(&h)?;
            if msg == EM_GETIMESTATUS {
                return Some(state.ime_status as LRESULT);
            }
            state.ime_status = lp as u16;
            return Some(1);
        }
        EM_GETRECT..=EM_LINESCROLL
        | wm::EM_SCROLLCARET
        | wm::MOUSEWHEEL
        | WM_HSCROLL
        | WM_VSCROLL
        | EM_GETTHUMB
        | wm::EM_LINEINDEX
        | wm::EM_LINELENGTH
        | wm::EM_GETLINE
        | wm::EM_GETLINECOUNT
        | EM_SETTABSTOPS
        | EM_LINEFROMCHAR
        | EM_GETFIRSTVISIBLELINE
        | EM_SETMARGINS
        | EM_GETMARGINS
        | EM_POSFROMCHAR
        | EM_CHARFROMPOS => {}
        _ => return None,
    }
    let mut l = Layout::read(h)?;
    let multi = l.style & ES_MULTILINE != 0;
    let ret = match msg {
        wm::MOUSEWHEEL if multi && wp & 12 == 0 => l.wheel(h, wp),
        WM_HSCROLL | WM_VSCROLL => l.scrollbar(h, i32::from(msg == WM_VSCROLL), wp),
        EM_GETTHUMB => make_long(l.thumb(h, 1), l.thumb(h, 0)),
        EM_GETRECT => {
            if guest::valid(lp as usize, 16, true) {
                (lp as *mut RECT).write_unaligned(l.format);
            } else if lp != 0 {
                set_error(e::NOACCESS);
            }
            0
        }
        EM_SETRECT | EM_SETRECTNP => {
            if !multi || lp == 0 {
                return Some(0);
            }
            if !guest::valid(lp as usize, 16, false) {
                set_error(e::NOACCESS);
                return Some(0);
            }
            let rect = (lp as *const RECT).read_unaligned();
            if let Some(st) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
                st.format = Some(rect);
            }
            if msg == EM_SETRECT {
                window::InvalidateRect(h as HWND, std::ptr::null(), TRUE);
            }
            sync(h);
            0
        }
        EM_GETMARGINS => make_long(l.state.margins.0 as i32, l.state.margins.1 as i32),
        EM_SETMARGINS => {
            let value = |v: u16| if v == u16::MAX { (l.width / 2) as u16 } else { v };
            if let Some(st) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
                if wp & 1 != 0 {
                    st.margins.0 = value(lp as u16);
                }
                if wp & 2 != 0 {
                    st.margins.1 = value((lp >> 16) as u16);
                }
            }
            window::InvalidateRect(h as HWND, std::ptr::null(), TRUE);
            sync(h);
            0
        }
        EM_SETTABSTOPS => {
            if !multi {
                return Some(0);
            }
            let Some(tabs) = paint::read_tab_stops(wp, lp) else {
                return Some(0);
            };
            if let Some(st) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
                st.tabs = tabs.into();
            }
            sync(h);
            1
        }
        wm::EM_GETLINECOUNT => l.lines.len() as LRESULT,
        wm::EM_LINEINDEX => {
            if !multi {
                return Some(0);
            }
            let row = if wp as i32 == -1 {
                l.line(l.state.active_end())
            } else {
                wp
            };
            l.lines.get(row).map_or(-1, |&(start, _)| start as LRESULT)
        }
        wm::EM_LINELENGTH => {
            if !multi {
                return Some(l.text.len() as LRESULT);
            }
            if wp as i32 == -1 {
                let (start, end) = (l.state.sel_start, l.state.sel_end);
                let (from, first_end) = l.lines[l.line(start)];
                let (_, to) = l.lines[l.line(end)];
                (start.min(first_end).saturating_sub(from) + to.saturating_sub(end)) as LRESULT
            } else {
                let (from, to) = l.lines[l.line(wp)];
                (to - from) as LRESULT
            }
        }
        wm::EM_GETLINE => l.get_line(wp, lp, false),
        EM_LINEFROMCHAR => {
            let index = if wp as i32 == -1 {
                l.state.sel_start
            } else {
                wp as u32 as usize
            };
            l.line(index) as LRESULT
        }
        EM_POSFROMCHAR => {
            if wp >= l.text.len() {
                return Some(-1);
            }
            let p = l.pos(wp);
            make_long(p.x, p.y)
        }
        EM_CHARFROMPOS => {
            let x = lp as i16 as i32;
            let y = (lp >> 16) as i16 as i32;
            if !l.client.contains(x, y) {
                return Some(-1);
            }
            let (index, row) = l.hit(x, y);
            make_long(index as i32, row as i32)
        }
        EM_GETFIRSTVISIBLELINE => {
            if multi {
                l.state.scroll_y as LRESULT
            } else {
                l.hit(l.format.left, l.format.top).0 as LRESULT
            }
        }
        EM_SCROLL | EM_LINESCROLL => {
            if !multi {
                return Some(0);
            }
            let (x, y) = if msg == EM_LINESCROLL {
                ((wp as i32).saturating_mul(l.width), lp as i32)
            } else {
                (
                    0,
                    match wp {
                        0 => -1,
                        1 => 1,
                        2 => -l.page(),
                        3 => l.page(),
                        _ => return Some(0),
                    },
                )
            };
            let delta = l.scroll(
                h,
                l.state.scroll_x.saturating_add(x),
                l.state.scroll_y.saturating_add(y),
                ScrollCause::Move,
            );
            if msg == EM_SCROLL {
                if delta == 0 {
                    0
                } else {
                    make_long(delta, 1)
                }
            } else {
                1
            }
        }
        wm::EM_SCROLLCARET => {
            let p = l.pos(l.state.active_end());
            let row = l.line(l.state.active_end()) as i32;
            let y = l.state.scroll_y.clamp((row - l.page() + 1).max(0), row);
            let x = if p.x < l.format.left {
                l.state.scroll_x.saturating_sub(l.format.left.saturating_sub(p.x))
            } else if p.x >= l.format.right {
                l.state
                    .scroll_x
                    .saturating_add(p.x.saturating_sub(l.format.right))
                    .saturating_add(1)
            } else {
                l.state.scroll_x
            };
            l.scroll(h, x, y, ScrollCause::Move);
            1
        }
        _ => return None,
    };
    Some(ret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{EXPORTS, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    unsafe fn make(style: u32) -> HWND {
        let name = crate::strings::to_wide_z("Edit");
        let hwnd = window::CreateWindowExW(
            0,
            name.as_ptr(),
            null(),
            ws::POPUP | style,
            0,
            0,
            140,
            80,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn edit_wraps_visual_rows_and_getline_without_adding_text_breaks() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(ES_MULTILINE);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            let input = crate::strings::to_wide_z("WW WW");
            send(wm::SETTEXT, 0, input.as_ptr() as LPARAM);
            let width = send(EM_POSFROMCHAR, 3, 0) as i16 as i32;
            assert!(width > 0);
            let bounds = RECT::new(0, 0, width, 80);
            send(EM_SETRECT, 0, &bounds as *const _ as LPARAM);
            assert_eq!(send(wm::EM_GETLINECOUNT, 0, 0), 2);
            assert_eq!(send(wm::EM_LINEINDEX, 1, 0), 3);
            assert_eq!(send(wm::EM_LINELENGTH, 1, 0), 3);
            assert_eq!(send(wm::EM_LINELENGTH, 4, 0), 2);
            assert_eq!(send(EM_LINEFROMCHAR, 3, 0), 1);
            let point = send(EM_POSFROMCHAR, 3, 0);
            assert_eq!(point as i16, 0);
            assert_eq!(send(EM_CHARFROMPOS, 0, point), make_long(3, 1));
            let mut buf = [0xeeu8; 10];
            let p = buf.as_mut_ptr().add(1);
            p.cast::<u16>().write_unaligned(3);
            assert_eq!(send(wm::EM_GETLINE, 0, p as LPARAM), 3);
            assert_eq!(&buf[1..8], b"W\0W\0 \0\xee");
            p.cast::<u16>().write_unaligned(3);
            assert_eq!(EditWndProc(hwnd, wm::EM_GETLINE, 1, p as LPARAM), 2);
            assert_eq!(&buf[1..4], b"WW\0");
            send(wm::EM_SETSEL, 1, 4);
            assert_eq!(send(wm::EM_LINEINDEX, usize::MAX, 0), 3);
            assert_eq!(send(wm::EM_LINELENGTH, usize::MAX, 0), 2);
            assert_eq!(window::internal_text(hwnd as usize).unwrap(), &input[..5]);
            let wide = RECT::new(0, 0, 140, 80);
            send(EM_SETRECTNP, 0, &wide as *const _ as LPARAM);
            assert_eq!(send(wm::EM_GETLINECOUNT, 0, 0), 1);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_tab_stops_follow_font_units_copy_odd_input_and_keep_hit_test_in_sync() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(ES_MULTILINE | ES_AUTOHSCROLL);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            send(wm::SETTEXT, 0, crate::strings::to_wide_z("A\tB\tC").as_ptr() as LPARAM);
            let (avg, _) = dialog::dialog_font_units(0).unwrap();
            let mut data = [0u8; 9];
            let p = data.as_mut_ptr().add(1).cast::<i32>();
            p.write_unaligned(16);
            p.add(1).write_unaligned(40);
            assert_eq!(send(EM_SETTABSTOPS, 2, p as LPARAM), 1);
            p.write_unaligned(100);
            assert_eq!(send(EM_POSFROMCHAR, 2, 0), make_long(avg * 4, 0));
            assert_eq!(send(EM_POSFROMCHAR, 4, 0), make_long(avg * 10, 0));
            assert_eq!(send(EM_CHARFROMPOS, 0, make_long(avg * 4, 0)), 2);
            assert_eq!(send(EM_SETTABSTOPS, 1, 1), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(send(EM_POSFROMCHAR, 2, 0), make_long(avg * 4, 0));
            assert_eq!(send(EM_SETTABSTOPS, 0, 0), 1);
            assert_eq!(send(EM_POSFROMCHAR, 2, 0), make_long(avg * 8, 0));
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let single = make(0);
            let _single_guard = super::super::tests::WindowGuard(single);
            assert_eq!(send_message(single as usize, EM_SETTABSTOPS, 1, p as LPARAM), 0);
            assert_eq!(window::DestroyWindow(single), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_keyboard_and_mouse_preserve_surrogates_crlf_and_reverse_selection_direction() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(ES_MULTILINE);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            let sel = || send(wm::EM_GETSEL, 0, 0);
            send(
                wm::SETTEXT,
                0,
                crate::strings::to_wide_z("abc def\r\n😀z").as_ptr() as LPARAM,
            );
            send(wm::EM_SETSEL, 11, 9);
            assert_eq!(sel(), make_long(9, 11));
            send(wm::EM_SETSEL, usize::MAX, 0);
            assert_eq!(sel(), make_long(9, 9));
            send(wm::KEYDOWN, 0x25, 0);
            assert_eq!(sel(), make_long(7, 7));
            send(wm::KEYDOWN, 0x27, 0);
            assert_eq!(sel(), make_long(9, 9));
            send(wm::KEYDOWN, 0x27, 0);
            assert_eq!(sel(), make_long(11, 11));
            send(wm::KEYDOWN, 0x24, 0);
            assert_eq!(sel(), make_long(9, 9));
            send(wm::KEYDOWN, 0x26, 0);
            assert_eq!(sel(), make_long(0, 0));
            let start = send(EM_POSFROMCHAR, 1, 0);
            let end = send(EM_POSFROMCHAR, 5, 0);
            send(wm::LBUTTONDOWN, 1, start);
            assert_eq!(input::GetCapture(), hwnd);
            send(wm::MOUSEMOVE, 1, end);
            assert_eq!(sel(), make_long(1, 5));
            send(wm::LBUTTONUP, 0, end);
            assert!(input::GetCapture().is_null());
            send(wm::LBUTTONDBLCLK, 1, start);
            assert_eq!(sel(), make_long(0, 4));
            send(wm::LBUTTONUP, 0, start);
            send(0xd0, 0, 1);
            assert_eq!(send(0xd1, 0, 0), 1);
            send(wm::LBUTTONDBLCLK, 1, end);
            assert_eq!(sel(), make_long(0, 4));
            send(wm::LBUTTONUP, 0, end);
            input::SetFocus(null_mut());
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_ansi_procedure_uses_byte_capacities_and_shared_selection() {
        let _: unsafe extern "win64" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = EditWndProc;
        assert!(EXPORTS
            .iter()
            .any(|e| e.name == "EditWndProc" && e.ptr.0 == EditWndProc as *const ()));
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let h = make(ES_MULTILINE);
            let _h_guard = super::super::tests::WindowGuard(h);
            let text = "aé\r\nthird\0";
            assert_eq!(EditWndProc(h, wm::SETTEXT, 0, text.as_ptr() as LPARAM), 1);
            assert_eq!(EditWndProc(h, wm::GETTEXTLENGTH, 0, 0), 10);
            assert_eq!(message::SendMessageW(h, wm::GETTEXTLENGTH, 0, 0), 9);
            let mut output = [0xeeu8; 18];
            let ptr = output.as_mut_ptr().add(1);
            assert_eq!(EditWndProc(h, wm::GETTEXT, 3, ptr as LPARAM), 1);
            assert_eq!(&output[..4], &[0xee, b'a', 0, 0xee]);
            ptr.cast::<u16>().write_unaligned(3);
            assert_eq!(EditWndProc(h, wm::EM_GETLINE, 0, ptr as LPARAM), 3);
            assert_eq!(&output[1..4], "aé".as_bytes());
            assert_eq!(output[4], 0xee);
            assert_eq!(EditWndProc(h, wm::EM_SETSEL, 4, 9), 1);
            assert_eq!(EditWndProc(h, wm::EM_REPLACESEL, 1, c"end".as_ptr() as LPARAM), 1);
            assert_eq!(EditWndProc(h, wm::GETTEXT, 16, ptr as LPARAM), 8);
            assert_eq!(crate::strings::from_ansi(ptr), "aé\r\nend");
            assert_eq!(message::SendMessageW(h, wm::EM_GETSEL, 0, 0), make_long(7, 7));
            assert_eq!(EditWndProc(h, wm::SETTEXT, 0, 1), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(window::DestroyWindow(h), TRUE);
            assert_eq!(EditWndProc(h, wm::GETTEXTLENGTH, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_caret_clips_each_xor_to_the_current_format_rectangle() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(ES_MULTILINE);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let send = |msg, wp, lp| message::SendMessageW(hwnd, msg, wp, lp);
            let bounds = RECT::new(10, 8, 70, 24);
            send(EM_SETRECTNP, 0, &bounds as *const _ as LPARAM);
            let dc = window::GetDC(hwnd);
            let before = 0x002468ac;
            for (x, y) in [(10, 8), (60, 22), (60, 23), (60, 24), (72, 20)] {
                assert_eq!(gdi32::SetPixel(dc, x, y, before), before);
            }
            send(wm::SETFOCUS, 0, 0);
            assert_eq!(gdi32::GetPixel(dc, 10, 8), before ^ 0x00ffffff);
            assert_eq!(SetCaretPos(60, 22), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 10, 8), before);
            assert_eq!(gdi32::GetPixel(dc, 60, 22), before ^ 0x00ffffff);
            assert_eq!(gdi32::GetPixel(dc, 60, 23), before ^ 0x00ffffff);
            assert_eq!(gdi32::GetPixel(dc, 60, 24), before);
            assert_eq!(SetCaretPos(72, 20), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 60, 22), before);
            assert_eq!(gdi32::GetPixel(dc, 60, 23), before);
            assert_eq!(gdi32::GetPixel(dc, 72, 20), before);
            // A prior caret clip must not constrain transfers on the caller DC.
            assert_eq!(gdi32::SetPixel(dc, 75, 30, before), before);
            send(wm::KILLFOCUS, 0, 0);
            window::ReleaseDC(hwnd, dc);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_line_geometry_focus_and_memory_client_paint_follow_the_caret() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make(ES_MULTILINE);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let send = |msg, wp, lp| message::SendMessageW(hwnd, msg, wp, lp);
            let wide = crate::strings::to_wide_z("ab\r\ncd\r\nef\r\ngh\r\nij\r\nkl");
            send(wm::SETTEXT, 0, wide.as_ptr() as LPARAM);
            send(EM_SETMARGINS, 3, make_long(2, 4));
            assert_eq!(send(EM_GETMARGINS, 0, 0), make_long(2, 4));
            let mut raw = [0xa5u8; 18];
            let rect = raw.as_mut_ptr().add(1).cast::<RECT>();
            rect.write_unaligned(RECT::new(5, 1, 125, 43));
            send(EM_SETRECTNP, 0, rect as LPARAM);
            send(EM_GETRECT, 0, rect as LPARAM);
            assert_eq!(rect.read_unaligned(), RECT::new(7, 1, 121, 43));
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
            assert_eq!(send(EM_POSFROMCHAR, wide.len(), 0), -1);
            assert_eq!(send(EM_LINEFROMCHAR, 4, 0), 1);
            let p = send(EM_POSFROMCHAR, 4, 0);
            assert_eq!(p as i16, 7);
            assert_eq!(send(EM_CHARFROMPOS, 0, p), make_long(4, 1));
            assert_eq!(send(EM_CHARFROMPOS, 0, make_long(-1, 1)), -1);
            send(wm::SETFOCUS, 0, 0);
            send(wm::EM_SETSEL, 4, 4);
            let mut point = POINT::default();
            assert_eq!(GetCaretPos(&mut point), TRUE);
            assert_eq!(make_long(point.x, point.y), send(EM_POSFROMCHAR, 4, 0));
            assert_eq!(send(EM_LINESCROLL, 0, 1), 1);
            assert!(send(EM_GETFIRSTVISIBLELINE, 0, 0) >= 1);
            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateCompatibleBitmap(dc, 140, 80);
            let old = gdi32::SelectObject(dc, bitmap);
            assert_ne!(old, 0);
            assert_eq!(SetCaretPos(100, 10), TRUE);
            send(WM_PRINTCLIENT, dc, 4);
            let background = misc::GetSysColor(5);
            assert_eq!(gdi32::GetPixel(dc, 100, 10), background ^ 0x00ffffff);
            assert_eq!(gdi32::GetPixel(dc, 101, 10), background);
            assert_eq!(HideCaret(hwnd), TRUE);
            send(WM_PRINTCLIENT, dc, 4);
            assert_eq!(gdi32::GetPixel(dc, 100, 10), background);
            assert_eq!(gdi32::SelectObject(dc, old), bitmap);
            assert_eq!(gdi32::DeleteObject(bitmap), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            send(wm::KILLFOCUS, 0, 0);
            assert_eq!(SetCaretPos(5, 5), FALSE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }
}
