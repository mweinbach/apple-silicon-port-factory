//! Win32 list boxes, including the list child of a combo box.
//! Behavior adapted from Wine 12.0-rc2 dlls/user32/listbox.c,
//! Copyright 1996 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::{file, string};
use crate::strings;

mod interaction;

pub(super) const LB_ADDSTRING: u32 = 0x180;
pub(super) const LB_INSERTSTRING: u32 = 0x181;
pub(super) const LB_DELETESTRING: u32 = 0x182;
const LB_SELITEMRANGEEX: u32 = 0x183;
pub(super) const LB_RESETCONTENT: u32 = 0x184;
const LB_SETSEL: u32 = 0x185;
pub(super) const LB_SETCURSEL: u32 = 0x186;
const LB_GETSEL: u32 = 0x187;
pub(super) const LB_GETCURSEL: u32 = 0x188;
pub(super) const LB_GETTEXT: u32 = 0x189;
pub(super) const LB_GETTEXTLEN: u32 = 0x18a;
pub(super) const LB_GETCOUNT: u32 = 0x18b;
pub(super) const LB_SELECTSTRING: u32 = 0x18c;
pub(super) const LB_DIR: u32 = 0x18d;
pub(super) const LB_GETTOPINDEX: u32 = 0x18e;
pub(super) const LB_FINDSTRING: u32 = 0x18f;
const LB_GETSELCOUNT: u32 = 0x190;
const LB_GETSELITEMS: u32 = 0x191;
const LB_SETTABSTOPS: u32 = 0x192;
pub(super) const LB_GETHORIZONTALEXTENT: u32 = 0x193;
pub(super) const LB_SETHORIZONTALEXTENT: u32 = 0x194;
const LB_SETCOLUMNWIDTH: u32 = 0x195;
const LB_ADDFILE: u32 = 0x196;
pub(super) const LB_SETTOPINDEX: u32 = 0x197;
const LB_GETITEMRECT: u32 = 0x198;
pub(super) const LB_GETITEMDATA: u32 = 0x199;
pub(super) const LB_SETITEMDATA: u32 = 0x19a;
const LB_SELITEMRANGE: u32 = 0x19b;
const LB_SETANCHORINDEX: u32 = 0x19c;
const LB_GETANCHORINDEX: u32 = 0x19d;
pub(super) const LB_SETCARETINDEX: u32 = 0x19e;
const LB_GETCARETINDEX: u32 = 0x19f;
pub(super) const LB_SETITEMHEIGHT: u32 = 0x1a0;
pub(super) const LB_GETITEMHEIGHT: u32 = 0x1a1;
pub(super) const LB_FINDSTRINGEXACT: u32 = 0x1a2;
pub(super) const LB_SETLOCALE: u32 = 0x1a5;
pub(super) const LB_GETLOCALE: u32 = 0x1a6;
const LB_SETCOUNT: u32 = 0x1a7;
pub(super) const LB_INITSTORAGE: u32 = 0x1a8;
pub(super) const LB_ITEMFROMPOINT: u32 = 0x1a9;
pub(super) const LB_GETLISTBOXINFO: u32 = 0x1b2;

pub(super) const NOTIFY: u32 = 1;
pub(super) const SORT: u32 = 2;
const MULTIPLE: u32 = 8;
pub(super) const FIXED: u32 = 0x10;
pub(super) const VARIABLE: u32 = 0x20;
pub(super) const HAS_STRINGS: u32 = 0x40;
const USE_TAB_STOPS: u32 = 0x80;
const MULTICOLUMN: u32 = 0x200;
const EXTENDED: u32 = 0x800;
pub(super) const DISABLE_NO_SCROLL: u32 = 0x1000;
const NODATA: u32 = 0x2000;
const NOSEL: u32 = 0x4000;
pub(super) const COMBO_LIST: u32 = 0x8000;

const LB_ERR: LRESULT = -1;
const LB_ERRSPACE: LRESULT = -2;

#[derive(Default)]
struct Row {
    text: Vec<u16>,
    data: usize,
    selected: bool,
    height: i32,
}

struct List {
    style: u32,
    font: usize,
    tabs: std::sync::Arc<[i32]>,
    height: i32,
    column: i32,
    extent: i32,
    horizontal: i32,
    wheel_remainder: i32,
    drag: Option<interaction::Drag>,
    locale: u32,
    rows: Vec<Row>,
    revision: u64,
    redraw: bool,
    // LBS_NODATA can represent a large virtual list. Keep selected spans
    // rather than materializing guest-owned rows.
    virtual_count: i32,
    virtual_selection: Vec<std::ops::Range<i32>>,
    top: i32,
    current: i32,
    focus: i32,
    anchor: i32,
}

fn lists() -> &'static Mutex<HashMap<usize, List>> {
    static LISTS: OnceLock<Mutex<HashMap<usize, List>>> = OnceLock::new();
    LISTS.get_or_init(Default::default)
}

pub(super) fn forget(h: usize) {
    lists().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
}

fn with_list<T>(h: usize, f: impl FnOnce(&mut List) -> T) -> Option<T> {
    lists().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h).map(f)
}

pub(super) fn accepts_directory(h: usize) -> bool {
    with_list(h, |l| l.has_strings()).unwrap_or(false)
}

/// Check the actual control contents without sending reentrant LB_GETTEXT
/// messages or relying on a guest-reported text length.
pub(crate) fn list_rows_match(h: usize, rows: &[String]) -> bool {
    with_list(h, |list| {
        list.has_strings()
            && list.rows.len() == rows.len()
            && list.rows.iter().zip(rows).all(|(r, s)| r.text.iter().copied().eq(s.encode_utf16()))
    }).unwrap_or(false)
}

/// Combo hover tracking uses full row indices internally. LB_ITEMFROMPOINT
/// truncates them to the low word of the public message result.
pub(super) fn combo_hit(h: usize, lp: LPARAM, width: i32, height: i32) -> Option<i32> {
    with_list(h, |l| {
        let (index, inside) = l.hit(lp as i16 as i32, (lp >> 16) as i16 as i32, width, height);
        inside.then_some(index)
    })?
}

pub(super) fn combo_content_height(h: usize) -> Option<i32> {
    with_list(h, |l| {
        if l.count() == 0 {
            return None;
        }
        Some(if l.style & VARIABLE != 0 {
            l.rows.iter().fold(0i32, |sum, row| sum.saturating_add(row.height))
        } else {
            l.count().saturating_mul(l.height)
        })
    })?
}

pub(super) fn selected_text(h: usize) -> Option<Vec<u16>> {
    with_list(h, |l| {
        if !l.has_strings() {
            return None;
        }
        l.rows.get(l.selection() as usize).map(|r| r.text.clone())
    })?
}

fn invalid_index() -> LRESULT {
    set_error(e::INVALID_INDEX);
    LB_ERR
}

fn file_group(text: &[u16]) -> u8 {
    match text {
        [91, 45, ..] => 2, // [-c-]
        [91, ..] => 1,     // [folder]
        _ => 0,
    }
}

fn folded(text: &[u16]) -> impl Iterator<Item = u16> + '_ {
    text.iter().copied().map(strings::wlower)
}

impl List {
    fn count(&self) -> i32 {
        if self.style & NODATA != 0 {
            self.virtual_count
        } else {
            self.rows.len() as i32
        }
    }

    fn has_strings(&self) -> bool {
        self.style & (FIXED | VARIABLE) == 0 || self.style & HAS_STRINGS != 0
    }

    fn multi(&self) -> bool {
        self.style & (MULTIPLE | EXTENDED) != 0 && self.style & NOSEL == 0
    }

    fn page(&self, height: i32) -> i32 {
        (height / self.height.max(1)).max(1)
    }

    /// The reported page size stays font-based. For variable-height
    /// controls, scrolling instead counts rows which fit at the current top.
    fn visible_page(&self, height: i32) -> i32 {
        if self.style & VARIABLE == 0 {
            return self.page(height);
        }
        let mut available = height;
        let mut rows = 0;
        for row in self.rows.iter().skip(self.top as usize) {
            if available < row.height {
                break;
            }
            available -= row.height;
            rows += 1;
        }
        rows.max(1)
    }

    fn selection(&self) -> i32 {
        if self.count() == 0 {
            -1
        } else if self.multi() && self.current == -1 {
            self.focus
        } else {
            self.current
        }
    }

    fn choose(&mut self, index: i32, width: i32, height: i32) -> LRESULT {
        if self.style & NOSEL != 0 || index < -1 || index >= self.count() {
            return LB_ERR;
        }
        if let Some(r) = self.rows.get_mut(self.current as usize) {
            r.selected = false;
        }
        self.current = index;
        if index >= 0 {
            if let Some(r) = self.rows.get_mut(index as usize) {
                r.selected = true;
            }
            self.focus = index;
            self.keep_visible(index, width, height, true);
        }
        index as LRESULT
    }

    fn columns(&self, width: i32) -> i32 {
        if self.style & MULTICOLUMN != 0 {
            (width / self.column).max(1)
        } else {
            1
        }
    }

    fn max_top(&self, width: i32, height: i32) -> i32 {
        let page = self.page(height);
        if self.style & VARIABLE != 0 {
            let mut available = height;
            let mut top = self.count();
            for row in self.rows.iter().rev() {
                if available < row.height {
                    break;
                }
                top -= 1;
                available -= row.height;
            }
            top.min(self.count() - 1).max(0)
        } else if self.style & MULTICOLUMN != 0 {
            let cols = self.count() / page + i32::from(self.count() % page != 0);
            (cols - self.columns(width)).max(0).saturating_mul(page)
        } else {
            (self.count() - page).max(0)
        }
    }

    fn keep_visible(&mut self, index: i32, width: i32, height: i32, fully: bool) {
        if self.style & VARIABLE != 0 {
            let Some(row) = self.rows.get(index as usize) else {
                return;
            };
            let mut available = height.saturating_sub(if fully { row.height } else { 1 });
            let mut top = index;
            while top > self.top {
                let previous = self.rows[top as usize - 1].height;
                if previous > available {
                    break;
                }
                top -= 1;
                available -= previous;
            }
            self.top = top.min(self.max_top(width, height));
            return;
        }
        let page = self.page(height);
        let visible = if fully {
            page.saturating_mul(self.columns(width))
        } else if self.style & MULTICOLUMN != 0 {
            let cols = (width / self.column) + i32::from(width % self.column != 0);
            page.saturating_mul(cols.max(1))
        } else {
            page.saturating_add(i32::from(height > page.saturating_mul(self.height)))
        };
        if index < self.top {
            self.top = index;
        } else if index - self.top >= visible {
            self.top = index - visible + 1;
            if self.style & MULTICOLUMN != 0 && self.top % page != 0 {
                self.top = self.top.saturating_add(page - self.top % page);
            }
        }
        if self.style & MULTICOLUMN != 0 {
            self.top -= self.top % page;
        }
    }

    fn select_range(&mut self, first: i32, last: i32, on: bool) -> LRESULT {
        if !self.multi() || self.style & NOSEL != 0 {
            return LB_ERR;
        }
        let last = if last == -1 {
            self.count() - 1
        } else {
            last.min(self.count() - 1)
        };
        let first = first.max(0);
        if first <= last {
            if self.style & NODATA == 0 {
                for r in &mut self.rows[first as usize..=last as usize] {
                    r.selected = on;
                }
            } else {
                let mut next = Vec::new();
                for span in self.virtual_selection.drain(..) {
                    if span.start < first {
                        next.push(span.start..span.end.min(first));
                    }
                    if span.end > last + 1 {
                        next.push(span.start.max(last + 1)..span.end);
                    }
                }
                if on {
                    next.push(first..last + 1);
                }
                next.sort_unstable_by_key(|span| span.start);
                self.virtual_selection = next;
            }
        }
        0
    }

    fn find(&self, after: i32, text: &[u16], data: usize, exact: bool) -> LRESULT {
        if self.rows.is_empty() || self.style & NODATA != 0 {
            return LB_ERR;
        }
        let start = if after < 0 || after >= self.count() - 1 {
            0
        } else {
            after as usize + 1
        };
        let matches = |r: &Row| {
            if !self.has_strings() {
                return r.data == data;
            }
            if text.is_empty() {
                return false;
            }
            (!exact || r.text.len() == text.len()) && folded(&r.text).take(text.len()).eq(folded(text))
        };
        (start..self.rows.len())
            .chain(0..start)
            .find(|&i| matches(&self.rows[i]))
            .map_or(LB_ERR, |i| i as LRESULT)
    }

    fn insert(&mut self, msg: u32, index: i32, text: Vec<u16>, data: usize, height: i32) -> LRESULT {
        let index = if msg == LB_INSERTSTRING {
            if index < -1 || index > self.count() {
                return invalid_index();
            }
            if index == -1 {
                self.count()
            } else {
                index
            }
        } else if msg == LB_ADDFILE || self.style & SORT != 0 {
            self.rows.partition_point(|r| {
                let group = if msg == LB_ADDFILE {
                    file_group(&r.text).cmp(&file_group(&text))
                } else {
                    std::cmp::Ordering::Equal
                };
                group.then_with(|| folded(&r.text).cmp(folded(&text))).is_lt()
            }) as i32
        } else {
            self.count()
        };
        if self.count() == i32::MAX || self.rows.try_reserve(1).is_err() {
            return LB_ERRSPACE;
        }
        self.revision = self.revision.wrapping_add(1);
        let had_items = !self.rows.is_empty();
        self.rows.insert(
            index as usize,
            Row {
                text,
                data,
                selected: false,
                height,
            },
        );
        if self.current >= index {
            self.current += 1;
        }
        if self.anchor >= index {
            self.anchor += 1;
        }
        if had_items && self.focus >= index {
            self.focus += 1;
        }
        index as LRESULT
    }

    fn remove(&mut self, index: i32, width: i32, height: i32) -> LRESULT {
        if index < 0 || index >= self.count() {
            return invalid_index();
        }
        if self.style & NODATA != 0 {
            set_error(e::INVALID_PARAMETER);
            return LB_ERR;
        }
        self.revision = self.revision.wrapping_add(1);
        self.rows.remove(index as usize);
        for i in [&mut self.current, &mut self.anchor] {
            if *i == index {
                *i = -1;
            } else if *i > index {
                *i -= 1;
            }
        }
        if self.focus > index || self.focus == self.count() {
            self.focus = (self.focus - 1).max(0);
        }
        self.top = self.top.min(self.max_top(width, height));
        self.count() as LRESULT
    }

    fn item_rect(&self, index: i32, width: i32, height: i32) -> Option<RECT> {
        if index < 0 || index >= self.count() {
            return None;
        }
        let offset = index - self.top;
        if self.style & MULTICOLUMN != 0 {
            let page = self.page(height);
            let x = offset.div_euclid(page).saturating_mul(self.column);
            let y = offset.rem_euclid(page).saturating_mul(self.height);
            return Some(RECT::new(
                x,
                y,
                x.saturating_add(self.column),
                y.saturating_add(self.height),
            ));
        }
        let (y, row_height) = if self.style & VARIABLE != 0 {
            let range = self.top.min(index) as usize..self.top.max(index) as usize;
            let dist = self.rows[range].iter().fold(0i32, |v, r| v.saturating_add(r.height));
            (if offset < 0 { -dist } else { dist }, self.rows[index as usize].height)
        } else {
            (offset.saturating_mul(self.height), self.height)
        };
        Some(RECT::new(
            -self.horizontal,
            y,
            width.max(self.extent).saturating_sub(self.horizontal),
            y.saturating_add(row_height),
        ))
    }

    fn hit(&self, x: i32, y: i32, width: i32, height: i32) -> (i32, bool) {
        if self.count() == 0 {
            return (-1, false);
        }
        let inside = x >= 0 && y >= 0 && x < width && y < height;
        let x = x.clamp(0, width.saturating_sub(1).max(0));
        let mut y = y.clamp(0, height.saturating_sub(1).max(0));
        let index = if self.style & VARIABLE != 0 {
            let mut i = self.top;
            while i < self.count() && y >= self.rows[i as usize].height {
                y -= self.rows[i as usize].height;
                i += 1;
            }
            i
        } else {
            let column = if self.style & MULTICOLUMN != 0 {
                x / self.column
            } else {
                0
            };
            self.top
                .saturating_add(column.saturating_mul(self.page(height)))
                .saturating_add(y / self.height)
        };
        (index.min(self.count() - 1), inside && index < self.count())
    }

    unsafe fn text(&self, index: i32, out: Option<LPARAM>, ansi: bool) -> LRESULT {
        if index < 0 || index >= self.count() {
            return invalid_index();
        }
        if out == Some(0) {
            set_error(e::INVALID_PARAMETER);
            return LB_ERR;
        }
        if !self.has_strings() {
            let value = self.rows.get(index as usize).map_or(0, |r| r.data);
            if let Some(dst) = out {
                if !guest::valid(dst as usize, std::mem::size_of::<usize>(), true) {
                    set_error(e::NOACCESS);
                    return LB_ERR;
                }
                (dst as *mut usize).write_unaligned(value);
            }
            return std::mem::size_of::<usize>() as LRESULT;
        }
        let r = &self.rows[index as usize];
        if ansi {
            let text = String::from_utf16_lossy(&r.text);
            if let Some(dst) = out {
                if !guest::valid(dst as usize, text.len() + 1, true) {
                    set_error(e::NOACCESS);
                    return LB_ERR;
                }
                strings::write_ansi_buf(&text, dst as *mut u8, text.len() + 1);
            }
            return text.len() as LRESULT;
        }
        if let Some(dst) = out {
            if !guest::valid(dst as usize, (r.text.len() + 1) * 2, true) {
                set_error(e::NOACCESS);
                return LB_ERR;
            }
            std::ptr::copy_nonoverlapping(r.text.as_ptr().cast::<u8>(), dst as *mut u8, r.text.len() * 2);
            (dst as *mut u16).add(r.text.len()).write_unaligned(0);
        }
        r.text.len() as LRESULT
    }
}

// Access the same virtual filesystem as guest FindFirstFileW. In particular
// DDL_DRIVES enumerates mapped guest letters, never the host's volumes.
unsafe fn directory(pattern: LPCWSTR, flags: u32) -> Result<Vec<Vec<u16>>, ()> {
    const DIRECTORY: u32 = 0x10;
    const DRIVES: u32 = 0x4000;
    const EXCLUSIVE: u32 = 0x8000;
    const ATTRIBUTES: u32 = 1 | 2 | 4 | 0x20;
    let mut output = Vec::new();
    if flags & (DRIVES | EXCLUSIVE | DIRECTORY | ATTRIBUTES) != DRIVES | EXCLUSIVE {
        if pattern.is_null() {
            set_error(e::INVALID_PARAMETER);
            return Err(());
        }
        let Some(pattern) = guest::text(pattern.cast(), false, 32_768) else {
            set_error(e::NOACCESS);
            return Err(());
        };
        let pattern = strings::to_wide_z(&pattern);
        let mut entry = [0u8; 592];
        let handle = file::FindFirstFileW(pattern.as_ptr(), entry.as_mut_ptr());
        if handle == INVALID_HANDLE_VALUE {
            if !matches!(
                crate::teb::last_error(),
                err::ERROR_FILE_NOT_FOUND | err::ERROR_NO_MORE_FILES
            ) {
                return Err(());
            }
        } else {
            loop {
                let attrs = entry.as_ptr().cast::<u32>().read_unaligned();
                let name = strings::read_wide_z(entry.as_ptr().add(44).cast(), 260);
                if attrs & DIRECTORY != 0 {
                    if flags & DIRECTORY != 0 && name != "." {
                        output.push(strings::to_wide(&format!("[{name}]")));
                    }
                } else if flags & EXCLUSIVE == 0
                    || (flags & ATTRIBUTES != 0 && flags & ATTRIBUTES == attrs & ATTRIBUTES)
                {
                    output.push(strings::to_wide(&name));
                }
                if file::FindNextFileW(handle, entry.as_mut_ptr()) == FALSE {
                    break;
                }
            }
            file::FindClose(handle);
        }
    }
    if flags & DRIVES != 0 {
        let mask = file::GetLogicalDrives();
        for letter in 0..26 {
            if mask & (1 << letter) != 0 {
                let drive = char::from(b'a' + letter as u8);
                output.push(strings::to_wide(&format!("[-{drive}-]")));
            }
        }
    }
    Ok(output)
}

// Conversion is limited to list messages on a real list or combo class.
// Owner-drawn lists without HASSTRINGS pass opaque ULONG_PTR data unchanged.
pub(super) unsafe fn input_ansi(hwnd: HWND, msg: u32, lp: LPARAM) -> Option<Result<Vec<u16>, ()>> {
    if lp == 0
        || !matches!(
            msg,
            LB_ADDSTRING
                | LB_INSERTSTRING
                | LB_SELECTSTRING
                | LB_DIR
                | LB_FINDSTRING
                | LB_ADDFILE
                | LB_FINDSTRINGEXACT
                | 0x143
                | 0x145
                | 0x14a
                | 0x14c
                | 0x14d
                | 0x158
        )
    {
        return None;
    }
    let h = hwnd as usize;
    let list = if msg < LB_ADDSTRING { combo::list_handle(h)? } else { h };
    if !with_list(list, |l| l.has_strings())? && !matches!(msg, LB_DIR | 0x145) {
        return None;
    }
    Some(
        guest::text(lp as *const u8, true, 1 << 20)
            .map(|text| strings::to_wide_z(&text))
            .ok_or_else(|| set_error(e::NOACCESS)),
    )
}

pub(super) unsafe fn get_ansi(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if !matches!(msg, LB_GETTEXT | LB_GETTEXTLEN | 0x148 | 0x149) {
        return None;
    }
    let h = hwnd as usize;
    let list = if msg < LB_ADDSTRING { combo::list_handle(h)? } else { h };
    // GETTEXT has no capacity argument. Read length and content in one
    // transaction so a concurrent edit cannot grow a temporary WCHAR buffer.
    let out = matches!(msg, LB_GETTEXT | 0x148).then_some(lp);
    with_list(list, |l| l.text(wp as i32, out, true))
}

pub(super) unsafe fn font_height(font: usize) -> i32 {
    dialog::dialog_font_units(font).map_or(16, |(_, h)| h).clamp(1, 0xffff)
}

fn sync_scroll(h: usize, width: i32, height: i32) {
    let snapshot = with_list(h, |l| {
        l.top = l.top.min(l.max_top(width, height));
        let page = l.visible_page(height);
        if l.style & MULTICOLUMN != 0 {
            l.top -= l.top % page;
        }
        l.horizontal = l.horizontal.min((l.extent - width).max(0));
        (l.style, l.count(), page, l.top, l.extent, l.horizontal, l.column)
    });
    let Some((style, count, page, top, extent, horizontal, column)) = snapshot else {
        return;
    };
    let update = |bar: i32, total: i32, size: i32, pos: i32| {
        scroll::sync_standard(h, bar, total, size, pos, style & DISABLE_NO_SCROLL != 0);
    };
    if style & MULTICOLUMN != 0 {
        if style & ws::HSCROLL != 0 {
            update(
                0,
                count / page + i32::from(count % page != 0),
                (width / column).max(1),
                top / page,
            );
        }
    } else {
        if style & ws::VSCROLL != 0 {
            update(1, count, page, top);
        }
        if style & ws::HSCROLL != 0 {
            update(0, extent, width, horizontal);
        }
    }
}

/// Binary search the application's ordering without retaining the list
/// lock across WM_COMPAREITEM. Abort if the callback reordered the items.
fn sorted_position(h: usize, data: usize, exact: bool) -> Option<i32> {
    let (mut hi, revision, locale) = with_list(h, |l| (l.count() - 1, l.revision, l.locale))?;
    let mut lo = 0;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let value = with_list(h, |l| l.rows.get(mid as usize).map(|r| r.data))??;
        let result = owner::compare(h, mid as u32, value, data, locale);
        if with_list(h, |l| l.revision) != Some(revision) {
            return None;
        }
        match result.cmp(&0) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid - 1,
            std::cmp::Ordering::Equal => return Some(mid),
        }
    }
    (!exact).then_some(lo)
}

unsafe fn insert_one(h: usize, msg: u32, index: i32, text: Vec<u16>, data: usize) -> LRESULT {
    let Some((style, strings, height)) = with_list(h, |l| (l.style, l.has_strings(), l.height)) else {
        return LB_ERR;
    };
    let (msg, index) = if !strings && msg != LB_INSERTSTRING && style & SORT != 0 {
        let Some(index) = sorted_position(h, data, false) else {
            return LB_ERR;
        };
        (LB_INSERTSTRING, index)
    } else {
        (msg, index)
    };
    let Some((result, revision)) = with_list(h, |l| (l.insert(msg, index, text, data, height), l.revision)) else {
        return LB_ERR;
    };
    if result < 0 {
        return result;
    }
    if style & VARIABLE != 0 {
        // The string pointer is borrowed by the callback. Give it an owned
        // copy so a nested LB_RESETCONTENT cannot invalidate its storage.
        let mut units;
        let value = if strings {
            let Some(Some(text)) = with_list(h, |l| l.rows.get(result as usize).map(|r| r.text.clone())) else {
                return LB_ERR;
            };
            units = text;
            units.push(0);
            units.as_ptr() as usize
        } else {
            data
        };
        let actual = owner::measure(h, owner::LISTBOX, result as u32, height, value);
        with_list(h, |l| {
            if l.revision == revision {
                if let Some(row) = l.rows.get_mut(result as usize) {
                    row.height = actual;
                }
            }
        });
    }
    if with_list(h, |l| l.revision) == Some(revision) {
        misc::NotifyWinEvent(0x8000, h as HWND, -4, result as i32 + 1);
    }
    result
}

unsafe fn insert(h: usize, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some((style, strings)) = with_list(h, |l| (l.style, l.has_strings())) else {
        return LB_ERR;
    };
    if style & NODATA != 0 || (!strings && matches!(msg, LB_DIR | LB_ADDFILE)) {
        set_error(e::INVALID_PARAMETER);
        return LB_ERR;
    }
    if msg == LB_DIR {
        let Ok(rows) = directory(lp as LPCWSTR, wp as u32) else {
            return LB_ERR;
        };
        let mut last = LB_ERR;
        for text in rows {
            let idx = insert_one(h, LB_ADDFILE, -1, text, 0);
            if idx < 0 {
                return idx;
            }
            last = (last + 1).max(idx);
        }
        return last;
    }
    let (text, data) = if strings {
        let Some(text) = input_text(lp) else { return LB_ERR };
        (text, 0)
    } else {
        (Vec::new(), lp as usize)
    };
    insert_one(h, msg, wp as i32, text, data)
}

unsafe fn find(h: usize, msg: u32, wp: WPARAM, lp: LPARAM, width: i32, height: i32) -> LRESULT {
    let Some((strings, sorted)) = with_list(h, |l| (l.has_strings(), l.style & SORT != 0)) else {
        return LB_ERR;
    };
    let found = if sorted && !strings {
        sorted_position(h, lp as usize, true).map_or(LB_ERR, |i| i as LRESULT)
    } else {
        let text = if strings {
            let Some(text) = input_text(lp) else { return LB_ERR };
            text
        } else {
            Vec::new()
        };
        with_list(h, |l| l.find(wp as i32, &text, lp as usize, msg == LB_FINDSTRINGEXACT)).unwrap_or(LB_ERR)
    };
    if msg == LB_SELECTSTRING && found >= 0 {
        with_list(h, |l| {
            if l.multi() {
                l.select_range(found as i32, found as i32, true);
                l.focus = found as i32;
                l.keep_visible(l.focus, width, height, true);
            } else {
                l.choose(found as i32, width, height);
            }
        });
    }
    found
}

unsafe fn remove(h: usize, index: i32, width: i32, height: i32) -> LRESULT {
    let Some((result, deleted)) = with_list(h, |l| {
        let deleted = l
            .rows
            .get(index as usize)
            .filter(|r| l.style & (FIXED | VARIABLE) != 0 || r.data != 0)
            .map(|r| r.data);
        (l.remove(index, width, height), deleted)
    }) else {
        return LB_ERR;
    };
    if result >= 0 {
        misc::NotifyWinEvent(0x8001, h as HWND, -4, index + 1);
        if let Some(data) = deleted {
            owner::delete(h, index as u32, data);
        }
    }
    result
}

fn reset(h: usize) -> LRESULT {
    // Detach the rows before invoking their destructors. A nested reset
    // sees the newly empty list and cannot delete the same item twice.
    let Some((rows, ownerdraw)) = with_list(h, |l| {
        l.revision = l.revision.wrapping_add(1);
        l.virtual_count = 0;
        l.virtual_selection.clear();
        l.current = -1;
        l.top = 0;
        l.focus = 0;
        l.anchor = -1;
        (std::mem::take(&mut l.rows), l.style & (FIXED | VARIABLE) != 0)
    }) else {
        return LB_ERR;
    };
    for (index, row) in rows.into_iter().enumerate().rev() {
        if ownerdraw || row.data != 0 {
            owner::delete(h, index as u32, row.data);
        }
    }
    0
}

impl List {
    fn selected(&self, index: i32) -> bool {
        if !self.multi() {
            return self.current == index;
        }
        if self.style & NODATA != 0 {
            return self.virtual_selection.iter().any(|s| s.contains(&index));
        }
        self.rows.get(index as usize).is_some_and(|r| r.selected)
    }

    unsafe fn selection_items(&self, count_only: bool, max: i32, lp: LPARAM) -> LRESULT {
        if !self.multi() {
            return LB_ERR;
        }
        if count_only {
            if self.style & NODATA != 0 {
                return self.virtual_selection.iter().map(|s| s.len() as LRESULT).sum();
            }
            return self.rows.iter().filter(|r| r.selected).count() as LRESULT;
        }
        if max <= 0 {
            return 0;
        }
        if lp == 0 {
            set_error(e::INVALID_PARAMETER);
            return LB_ERR;
        }
        let required = (max as usize).min(self.selection_items(true, 0, 0) as usize);
        if required != 0 && !guest::valid(lp as usize, required * 4, true) {
            set_error(e::NOACCESS);
            return LB_ERR;
        }
        let ordinary = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.selected.then_some(i as i32));
        let virtual_items = self.virtual_selection.iter().cloned().flatten();
        let mut count = 0;
        for i in ordinary.chain(virtual_items).take(max as usize) {
            (lp as *mut i32).add(count).write_unaligned(i);
            count += 1;
        }
        count as LRESULT
    }

    fn set_count(&mut self, count: i32) -> LRESULT {
        if self.style & NODATA == 0 {
            set_error(1433 /* ERROR_SETCOUNT_ON_BAD_LB */);
            return LB_ERR;
        }
        if count < 0 {
            set_error(e::INVALID_PARAMETER);
            return LB_ERR;
        }
        self.virtual_count = count;
        self.virtual_selection.retain_mut(|s| {
            s.end = s.end.min(count);
            s.start < s.end
        });
        self.anchor = self.anchor.min(count - 1);
        if self.current >= count {
            self.current = -1;
        }
        self.focus = self.focus.min((count - 1).max(0));
        self.top = self.top.min((count - 1).max(0));
        0
    }

    fn scroll(&mut self, vertical: bool, wp: WPARAM, thumb: i32, width: i32, height: i32) {
        let page = self.visible_page(height);
        let columns = self.style & MULTICOLUMN != 0;
        if vertical && columns {
            return;
        }
        let (mut value, line, step) = if vertical {
            (self.top, 1, page)
        } else if columns {
            (self.top / page, 1, (width / self.column).max(1))
        } else {
            (self.horizontal, 1, width)
        };
        value = match wp & 0xffff {
            0 => value.saturating_sub(line),
            1 => value.saturating_add(line),
            2 => value.saturating_sub(step),
            3 => value.saturating_add(step),
            4 | 5 => thumb,
            6 => 0,
            7 => i32::MAX,
            _ => return,
        };
        if columns {
            value = value.saturating_mul(page);
        }
        if vertical || columns {
            self.top = value.clamp(0, self.max_top(width, height));
        } else {
            self.horizontal = value.clamp(0, (self.extent - width).max(0));
        }
    }

    // No window callbacks or nested messages while holding the list lock.
    unsafe fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, width: i32, height: i32) -> LRESULT {
        let index = wp as i32;
        let page = self.page(height);
        match msg {
            wm::GETFONT => self.font as LRESULT,
            LB_GETCOUNT => self.count() as LRESULT,
            LB_GETLISTBOXINFO => page as LRESULT,
            LB_GETTEXTLEN => self.text(index, None, false),
            LB_GETTEXT => self.text(index, Some(lp), false),
            LB_GETCURSEL => self.selection() as LRESULT,
            LB_SETCURSEL => {
                if self.multi() {
                    LB_ERR
                } else {
                    self.choose(index, width, height)
                }
            }
            LB_GETSEL if index >= 0 && index < self.count() => self.selected(index) as LRESULT,
            LB_SETSEL => {
                let idx = lp as i32;
                if !self.multi() || idx < -1 || idx >= self.count() {
                    return LB_ERR;
                }
                if wp != 0 {
                    self.anchor = idx;
                    if idx != -1 {
                        self.focus = idx;
                        self.keep_visible(idx, width, height, true);
                    }
                }
                self.select_range(idx.max(0), idx, wp != 0)
            }
            LB_GETSELCOUNT | LB_GETSELITEMS => self.selection_items(msg == LB_GETSELCOUNT, index, lp),
            LB_SELITEMRANGE => {
                let first = (lp & 0xffff) as i32;
                let last = ((lp >> 16) & 0xffff) as i32;
                self.select_range(first.min(last), first.max(last), wp != 0)
            }
            LB_SELITEMRANGEEX => {
                let last = lp as i32;
                self.select_range(index.min(last), index.max(last), index <= last)
            }
            LB_GETANCHORINDEX => self.anchor as LRESULT,
            LB_SETANCHORINDEX => {
                if index < -1 || index >= self.count() {
                    return invalid_index();
                }
                self.anchor = index;
                0
            }
            LB_GETCARETINDEX => self.focus as LRESULT,
            LB_SETCARETINDEX => {
                if index < 0 || index >= self.count() || self.style & NOSEL != 0 || (!self.multi() && self.current >= 0)
                {
                    return LB_ERR;
                }
                self.focus = index;
                self.keep_visible(index, width, height, lp == 0);
                0
            }
            LB_GETTOPINDEX => self.top as LRESULT,
            LB_SETTOPINDEX => {
                if index < 0 || index >= self.count() {
                    return LB_ERR;
                }
                self.top = index.min(self.max_top(width, height));
                if self.style & MULTICOLUMN != 0 {
                    self.top -= self.top % page;
                }
                0
            }
            LB_GETITEMDATA | LB_SETITEMDATA => {
                if index < 0 || index >= self.count() {
                    return invalid_index();
                }
                let Some(row) = self.rows.get_mut(index as usize) else {
                    return (msg == LB_SETITEMDATA) as LRESULT;
                };
                if msg == LB_GETITEMDATA {
                    return row.data as LRESULT;
                }
                self.revision = self.revision.wrapping_add(1);
                row.data = lp as usize;
                1
            }
            LB_GETITEMHEIGHT => {
                if self.style & VARIABLE == 0 || self.rows.is_empty() {
                    return self.height as LRESULT;
                }
                self.rows
                    .get(index as usize)
                    .map_or_else(invalid_index, |r| r.height as LRESULT)
            }
            LB_SETITEMHEIGHT => {
                let new = lp as i32;
                if !(0..=255).contains(&new) {
                    return LB_ERR;
                }
                if self.style & VARIABLE != 0 {
                    let Some(row) = self.rows.get_mut(index as usize) else {
                        return invalid_index();
                    };
                    row.height = new.max(1);
                } else {
                    self.height = new.max(1);
                }
                0
            }
            LB_GETITEMRECT => {
                if lp == 0 {
                    set_error(e::INVALID_PARAMETER);
                    return LB_ERR;
                }
                let Some(rect) = self.item_rect(index, width, height) else {
                    return invalid_index();
                };
                if !guest::valid(lp as usize, std::mem::size_of::<RECT>(), true) {
                    set_error(e::NOACCESS);
                    return LB_ERR;
                }
                (lp as *mut RECT).write_unaligned(rect);
                (rect.intersect(&RECT::new(0, 0, width, height)).is_some()) as LRESULT
            }
            LB_ITEMFROMPOINT => {
                let (index, inside) = self.hit(lp as i16 as i32, (lp >> 16) as i16 as i32, width, height);
                make_long(index, (!inside) as i32)
            }
            LB_SETCOUNT => self.set_count(index),
            LB_INITSTORAGE => {
                if index < 0 || self.count().checked_add(index).is_none() {
                    return LB_ERRSPACE;
                }
                if self.style & NODATA != 0 {
                    return (self.count() + index) as LRESULT;
                }
                if self.rows.try_reserve(index as usize).is_err() {
                    return LB_ERRSPACE;
                }
                self.rows.capacity() as LRESULT
            }
            LB_GETLOCALE => self.locale as LRESULT,
            LB_SETLOCALE => {
                if string::IsValidLocale(wp as u32, 1) == FALSE {
                    return LB_ERR;
                }
                self.revision = self.revision.wrapping_add(1);
                std::mem::replace(&mut self.locale, wp as u32) as LRESULT
            }
            LB_GETHORIZONTALEXTENT => self.extent as LRESULT,
            LB_SETHORIZONTALEXTENT => {
                if self.style & MULTICOLUMN == 0 {
                    self.extent = index.max(0);
                }
                0
            }
            LB_SETCOLUMNWIDTH => {
                self.column = index.max(1);
                0
            }
            _ => LB_ERR,
        }
    }
}

unsafe fn create(hwnd: HWND) -> LRESULT {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else { return -1 };
    let mut style = w.data().style;
    if style & MULTICOLUMN != 0 {
        style &= !VARIABLE;
    }
    if style & (FIXED | HAS_STRINGS | SORT | VARIABLE) != FIXED {
        style &= !NODATA;
    }
    let height = font_height(0);
    let list = List {
        style,
        font: 0,
        tabs: Default::default(),
        height,
        column: 150,
        extent: 0,
        horizontal: 0,
        wheel_remainder: 0,
        drag: None,
        locale: string::GetUserDefaultLCID(),
        rows: Vec::new(),
        revision: 0,
        redraw: true,
        virtual_count: 0,
        virtual_selection: Vec::new(),
        top: 0,
        current: -1,
        focus: 0,
        anchor: -1,
    };
    lists().lock().unwrap_or_else(|e| e.into_inner()).insert(h, list);
    if style & FIXED != 0 && style & COMBO_LIST == 0 {
        let measured = owner::measure(h, owner::LISTBOX, u32::MAX, height, 0);
        with_list(h, |l| l.height = measured);
    }
    0
}

impl List {
    fn paint_item(&self, index: i32, rect: RECT, state: u32) -> paint::Item {
        let row = self.rows.get(index as usize);
        paint::Item {
            rect,
            index,
            state,
            data: row.map_or(if index < 0 { usize::MAX } else { 0 }, |r| r.data),
            text: (self.style & (FIXED | VARIABLE) == 0).then(|| row.map(|r| r.text.clone()).unwrap_or_default()),
            tabs: (self.style & USE_TAB_STOPS != 0).then(|| self.tabs.clone()),
        }
    }
}

pub(super) fn combo_item(h: usize, rect: RECT, state: u32) -> Option<paint::Item> {
    with_list(h, |l| l.paint_item(l.selection(), rect, state))
}

unsafe fn draw(h: usize, canvas: paint::Canvas) {
    let width = canvas.client.width();
    let height = canvas.client.height();
    let dc = canvas.dc;
    let brush = canvas.background(h, paint::CTLCOLORLISTBOX, 5);
    let Some((font, style, count, top, page, column, row_height, revision, redraw)) = with_list(h, |l| {
        (
            l.font,
            l.style,
            l.count(),
            l.top,
            l.page(height),
            l.column,
            l.height,
            l.revision,
            l.redraw,
        )
    }) else {
        return;
    };
    if !redraw {
        return;
    }
    misc::FillRect(dc, &canvas.client, brush);
    if font != 0 {
        crate::misc::gdi32::SelectObject(dc, font);
    }
    let focus = input::focus_window() == h;
    let disabled = window::IsWindowEnabled(h as HWND) == FALSE;
    if count == 0 && focus {
        misc::DrawFocusRect(dc, &RECT::new(0, 0, width, row_height));
    }

    // Visit only the visible rows, even for a virtual LBS_NODATA list.
    // Keep just one row snapshot across WM_DRAWITEM. Changes to the backing
    // rows invalidate this iteration and are painted on the next update.
    let clip = canvas.clip;
    let columns = style & MULTICOLUMN != 0;
    let variable = style & VARIABLE != 0;
    let mut index = if columns {
        top.saturating_add((clip.left / column).saturating_mul(page))
    } else if variable {
        top
    } else {
        top.saturating_add(clip.top / row_height)
    };
    let mut y: i32 = 0;
    while index < count {
        let Some(Some((rect, row))) = with_list(h, |l| {
            if revision != l.revision {
                return None;
            }
            let rect = if variable {
                let bottom = y.saturating_add(l.rows.get(index as usize)?.height);
                RECT::new(
                    -l.horizontal,
                    y,
                    width.max(l.extent).saturating_sub(l.horizontal),
                    bottom,
                )
            } else {
                l.item_rect(index, width, height)?
            };
            let entry = rect.intersect(&clip).map(|_| {
                let mut state = if disabled { paint::DISABLED } else { 0 };
                if style & NOSEL == 0 && l.selected(index) {
                    state |= paint::SELECTED;
                }
                if focus && l.focus == index {
                    state |= paint::FOCUS;
                }
                l.paint_item(index, rect, state)
            });
            Some((rect, entry))
        }) else {
            break;
        };
        if rect.left >= clip.right || (!columns && rect.top >= clip.bottom) {
            break;
        }
        if let Some(item) = row {
            canvas.item(h, owner::LISTBOX, &item);
        }
        y = rect.bottom;
        if columns && rect.bottom >= clip.bottom {
            let stride = page - (index - top) % page;
            index = index.saturating_add(stride);
        } else {
            index += 1;
        }
    }
}

pub(super) unsafe fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let h = hwnd as usize;
    let (width, height) = window::client_size(h).unwrap_or_default();
    if matches!(
        msg,
        wm::MOUSEMOVE
            | wm::LBUTTONDOWN
            | wm::LBUTTONDBLCLK
            | wm::LBUTTONUP
            | wm::CAPTURECHANGED
            | interaction::WM_CANCELMODE
    ) {
        if let Some(result) = scroll::window_message(h, msg, wp, lp) {
            return result;
        }
        if let Some(result) = combo::list_pointer(h, msg, lp, width, height) {
            return result;
        }
    }
    let result = match msg {
        wm::CREATE => return create(hwnd),
        wm::DESTROY => {
            interaction::finish(hwnd, false);
            return reset(h);
        }
        wm::PAINT | paint::PRINTCLIENT if wp != 0 || msg == wm::PAINT => {
            return paint::dispatch(h, wp, |canvas| draw(h, canvas));
        }
        wm::ERASEBKGND => {
            if wp != 0 && with_list(h, |l| l.redraw && l.style & (FIXED | VARIABLE) != 0) == Some(true) {
                paint::dispatch(h, wp, |canvas| {
                    let brush = canvas.background(h, paint::CTLCOLORLISTBOX, 5);
                    misc::FillRect(canvas.dc, &canvas.client, brush);
                });
            }
            return 1;
        }
        0x000b /* WM_SETREDRAW */ => {
            if with_list(h, |l| std::mem::replace(&mut l.redraw, wp != 0)) == Some(false) && wp != 0 {
                sync_scroll(h, width, height);
                window::InvalidateRect(hwnd, std::ptr::null(), TRUE);
            }
            return 0;
        }
        wm::GETDLGCODE => return DLGC_WANTARROWS | DLGC_WANTCHARS,
        wm::SIZE | wm::ENABLE => 0,
        wm::SETFONT => {
            let height = font_height(wp);
            with_list(h, |l| {
                l.font = wp;
                if l.style & (FIXED | VARIABLE) == 0 {
                    l.height = height;
                }
            });
            0
        }
        wm::SETFOCUS | wm::KILLFOCUS => {
            window::InvalidateRect(hwnd, std::ptr::null(), FALSE);
            if with_list(h, |l| l.style & NOTIFY != 0) == Some(true) {
                notify_parent_command(h, if msg == wm::SETFOCUS { 4 } else { 5 });
            }
            return 0;
        }
        wm::LBUTTONUP | wm::CAPTURECHANGED | interaction::WM_CANCELMODE => {
            interaction::finish(hwnd, msg == wm::LBUTTONUP);
            return 0;
        }
        wm::MOUSEMOVE if with_list(h, |l| l.drag.is_none()) != Some(false) => return 0,
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK | wm::MOUSEMOVE => {
            if window::IsWindowEnabled(hwnd) != FALSE {
                interaction::pointer(hwnd, msg, wp, lp, width, height);
            }
            0
        }
        interaction::WM_SYSTIMER if wp == interaction::TIMER => {
            interaction::pointer(hwnd, msg, wp, lp, width, height);
            0
        }
        wm::KEYDOWN | wm::CHAR => {
            if window::IsWindowEnabled(hwnd) != FALSE {
                interaction::keyboard(h, msg, wp, width, height);
            }
            0
        }
        wm::MOUSEWHEEL if wp & 12 == 0 => {
            interaction::wheel(h, wp, width, height);
            0
        }
        LB_SETTABSTOPS => {
            let Some((style, font)) = with_list(h, |l| (l.style, l.font)) else { return 0 };
            if style & USE_TAB_STOPS == 0 {
                set_error(1434 /* ERROR_LB_WITHOUT_TABSTOPS */);
                return 0;
            }
            let Some(mut tabs) = paint::read_tab_stops(wp, lp) else { return 0 };
            if !tabs.is_empty() {
                let Some((width, _)) = dialog::dialog_font_units(font) else { return 0 };
                for stop in &mut tabs {
                    *stop = paint::tab_pixel(*stop, width);
                }
            }
            return with_list(h, |l| l.tabs = tabs.into()).is_some() as LRESULT;
        }
        LB_ADDSTRING | LB_INSERTSTRING | LB_ADDFILE | LB_DIR => insert(h, msg, wp, lp),
        LB_DELETESTRING => remove(h, wp as i32, width, height),
        LB_RESETCONTENT => reset(h),
        LB_FINDSTRING | LB_FINDSTRINGEXACT | LB_SELECTSTRING => find(h, msg, wp, lp, width, height),
        0x114 | 0x115 => {
            let vertical = msg == 0x115;
            let thumb = scroll::tracked_position(h, i32::from(vertical), wp).unwrap_or((wp >> 16) as u16 as i32);
            with_list(h, |l| l.scroll(vertical, wp, thumb, width, height));
            0
        }
        LB_ADDSTRING..=LB_GETLISTBOXINFO | wm::GETFONT => {
            with_list(h, |l| l.message(msg, wp, lp, width, height)).unwrap_or(LB_ERR)
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    };
    if matches!(
        msg,
        wm::SIZE
            | wm::ENABLE
            | wm::SETFONT
            | wm::LBUTTONDOWN
            | wm::LBUTTONDBLCLK
            | wm::MOUSEMOVE
            | interaction::WM_SYSTIMER
            | wm::MOUSEWHEEL
            | wm::KEYDOWN
            | wm::CHAR
            | LB_ADDSTRING
            | LB_INSERTSTRING
            | LB_DELETESTRING
            | LB_DIR
            | LB_ADDFILE
            | LB_RESETCONTENT
            | LB_SETCOUNT
            | LB_SETCURSEL
            | LB_SELECTSTRING
            | LB_SETITEMHEIGHT
            | LB_SETCARETINDEX
            | LB_SETTOPINDEX
            | LB_SETHORIZONTALEXTENT
            | LB_SETCOLUMNWIDTH
            | LB_SETSEL
            | LB_SELITEMRANGE
            | LB_SELITEMRANGEEX
            | 0x114
            | 0x115
    ) && window::exists(h)
        && with_list(h, |l| l.redraw) == Some(true)
    {
        sync_scroll(h, width, height);
        if msg != wm::SETFONT || lp != 0 {
            window::InvalidateRect(hwnd, std::ptr::null(), TRUE);
        }
    }
    if msg == LB_SETCURSEL && result >= 0 && window::exists(h) {
        misc::NotifyWinEvent(0x8005, hwnd, -4, result as i32 + 1);
        misc::NotifyWinEvent(0x8006, hwnd, -4, result as i32 + 1);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{message::SendMessageA, window::*, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    unsafe fn create_list(style: u32) -> (HWND, HWND) {
        let owner = CreateWindowExW(
            0,
            strings::to_wide_z("Static").as_ptr(),
            null(),
            ws::POPUP,
            0,
            0,
            400,
            400,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!owner.is_null());
        let list = CreateWindowExW(
            0,
            strings::to_wide_z("ListBox").as_ptr(),
            null(),
            ws::CHILD | style,
            0,
            0,
            185,
            125,
            owner,
            41,
            null_mut(),
            null_mut(),
        );
        assert!(!list.is_null());
        (owner, list)
    }

    #[test]
    fn listbox_page_size_text_selection_and_itemdata_roundtrip() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, list) = create_list(SORT);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let h = list as usize;
            assert_eq!(send_message(h, LB_SETITEMHEIGHT, 0, 20), 0);
            assert_eq!(GetListBoxInfo(list), 6);
            assert_eq!(send_message(h, LB_GETLISTBOXINFO, 0, 0), 6);
            assert_eq!(MoveWindow(list, 2, 3, 200, 90, FALSE), TRUE);
            assert_eq!(GetListBoxInfo(list), 4);
            assert_eq!(send_message(h, LB_SETITEMHEIGHT, 0, 256), LB_ERR);
            let mut raw = [0xadu8; 26];
            let p = raw.as_mut_ptr().add(1);
            strings::write_wide_buf("Zulu", p.cast(), 12);
            assert_eq!(send_message(h, LB_ADDSTRING, 0, p as LPARAM), 0);
            assert_eq!(send_message(h, LB_SETCURSEL, 0, 0), 0);
            assert_eq!(SendMessageA(list, LB_ADDSTRING, 0, b"alpha\0".as_ptr() as LPARAM), 0);
            assert_eq!(send_message(h, LB_GETCURSEL, 0, 0), 1);
            assert_eq!(send_message(h, LB_GETCOUNT, 0, 0), 2);
            assert_eq!(send_message(h, LB_GETTEXTLEN, 0, 0), 5);
            assert_eq!(send_message(h, LB_GETTEXT, 0, p as LPARAM), 5);
            assert_eq!(strings::from_wide(p.cast()), "alpha");
            let needle = strings::to_wide_z("AL");
            assert_eq!(send_message(h, LB_FINDSTRING, usize::MAX, needle.as_ptr() as LPARAM), 0);
            assert_eq!(
                send_message(h, LB_FINDSTRINGEXACT, usize::MAX, needle.as_ptr() as LPARAM),
                LB_ERR
            );
            assert_eq!(send_message(h, LB_GETITEMRECT, 1, p as LPARAM), 1);
            assert_eq!(p.cast::<RECT>().read_unaligned(), RECT::new(0, 20, 200, 40));
            assert_eq!(send_message(h, LB_ITEMFROMPOINT, 0, make_long(10, 31)), 1);
            let value = 0x1234_5678_8765_4321isize;
            assert_eq!(send_message(h, LB_SETITEMDATA, 1, value), 1);
            assert_eq!(send_message(h, LB_GETITEMDATA, 1, 0), value);
            assert_eq!(send_message(h, LB_DELETESTRING, 0, 0), 1);
            assert_eq!(send_message(h, LB_GETCURSEL, 0, 0), 0);
            assert_eq!(send_message(h, LB_GETITEMDATA, 0, 0), value);
            assert_eq!(send_message(h, LB_GETITEMDATA, 1, 0), LB_ERR);
            assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);
            assert_eq!(send_message(h, LB_GETTEXT, 0, 0), LB_ERR);
            assert_eq!(send_message(h, LB_SETCOUNT, 4, 0), LB_ERR);
            assert_eq!(crate::teb::last_error(), 1433);
            assert_eq!((raw[0], raw[25]), (0xad, 0xad));
            assert_eq!(DestroyWindow(owner), TRUE);
            assert_eq!(GetListBoxInfo(list), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert!(!lists().lock().unwrap().contains_key(&h));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn listbox_tab_stops_convert_dialog_units_and_require_the_style() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (parent, plain) = create_list(0);
            let _parent_guard = super::super::tests::WindowGuard(parent);
            assert_eq!(send_message(plain as usize, LB_SETTABSTOPS, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), 1434);
            assert_eq!(DestroyWindow(parent), TRUE);

            let (parent, list) = create_list(USE_TAB_STOPS);
            let _list_guard = super::super::tests::WindowGuard(parent);
            let h = list as usize;
            let mut data = [0u8; 9];
            let p = data.as_mut_ptr().add(1).cast::<i32>();
            p.write_unaligned(12);
            p.add(1).write_unaligned(28);
            assert_eq!(send_message(h, LB_SETTABSTOPS, 2, p as LPARAM), 1);
            p.write_unaligned(0);
            let (width, _) = dialog::dialog_font_units(0).unwrap();
            assert_eq!(with_list(h, |l| l.tabs.to_vec()).unwrap(), [3 * width, 7 * width]);
            assert_eq!(send_message(h, LB_SETTABSTOPS, 1, 1), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(send_message(h, LB_SETTABSTOPS, 0, 0), 1);
            assert_eq!(with_list(h, |l| l.tabs.len()), Some(0));
            assert_eq!(DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn listbox_printclient_redraw_suppression_and_invalid_pointer_rejection() {
        use crate::misc::gdi32;
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (parent, hwnd) = create_list(0);
            window::ShowWindow(parent, window::SW_SHOWNOACTIVATE);
            let _parent_guard = super::super::tests::WindowGuard(parent);
            let h = hwnd as usize;
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            assert_eq!(send(LB_SETITEMHEIGHT, 0, 20), 0);
            assert_eq!(send(LB_ADDSTRING, 0, 1), LB_ERR);
            assert_eq!(send(LB_GETCOUNT, 0, 0), 0);
            assert_eq!(send(LB_ADDSTRING, 0, strings::to_wide_z("First").as_ptr() as LPARAM), 0);
            assert_eq!(
                send(LB_ADDSTRING, 0, strings::to_wide_z("Second").as_ptr() as LPARAM),
                1
            );
            assert_eq!(send(LB_GETTEXT, 1, 1), LB_ERR);
            assert_eq!(SendMessageA(hwnd, LB_GETTEXT, 0, 1), LB_ERR);
            assert_eq!(send(LB_GETITEMRECT, 1, 2), LB_ERR);
            assert_eq!(send(LB_FINDSTRING, 0, 3), LB_ERR);
            assert_eq!(send(LB_SETCURSEL, 1, 0), 1);
            let dc = GetDC(hwnd);
            let text_color = gdi32::GetTextColor(dc);
            send(paint::PRINTCLIENT, dc, 4);
            let bg = misc::GetSysColor(5);
            let selected = misc::GetSysColor(13);
            assert_eq!(gdi32::GetPixel(dc, 178, 8), bg);
            assert_eq!(gdi32::GetPixel(dc, 178, 28), selected);
            assert_eq!(gdi32::GetPixel(dc, 178, 84), bg);
            send(0x0b, 0, 0);
            assert_eq!(send(LB_SETCURSEL, 0, 0), 0);
            send(paint::PRINTCLIENT, dc, 4);
            assert_eq!(gdi32::GetPixel(dc, 178, 8), bg);
            send(0x0b, 1, 0);
            send(paint::PRINTCLIENT, dc, 4);
            assert_eq!(gdi32::GetPixel(dc, 178, 8), selected);
            assert_eq!(gdi32::GetPixel(dc, 178, 28), bg);
            assert_eq!(gdi32::GetTextColor(dc), text_color);
            ReleaseDC(hwnd, dc);
            assert_eq!(DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn owner_keyboard_callbacks_can_override_cancel_or_defer_selection() {
        unsafe extern "win64" fn keys(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if matches!(msg, wm::VKEYTOITEM | wm::CHARTOITEM) {
                if send_message(lp as usize, LB_GETCOUNT, 0, 0) != 3 {
                    return -2;
                }
                return match (msg, wp as u16) {
                    (wm::VKEYTOITEM, 0x28) => 2,
                    (wm::VKEYTOITEM, 0x24) => -2,
                    (wm::CHARTOITEM, 0x78) => 1,
                    _ => -1,
                };
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, hwnd) = create_list(0x400 /* LBS_WANTKEYBOARDINPUT */ | NOTIFY);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            let old = SetWindowLongPtrW(owner, GWLP_WNDPROC, register_typed_host_wndproc(keys) as isize);
            for text in ["Alpha", "Beta", "Gamma"] {
                assert!(send(LB_ADDSTRING, 0, strings::to_wide_z(text).as_ptr() as LPARAM) >= 0);
            }
            send(wm::KEYDOWN, 0x28, 0);
            assert_eq!(send(LB_GETCURSEL, 0, 0), 2);
            send(wm::KEYDOWN, 0x24, 0);
            assert_eq!(send(LB_GETCURSEL, 0, 0), 2);
            send(wm::CHAR, b'x' as WPARAM, 0);
            assert_eq!(send(LB_GETCURSEL, 0, 0), 1);
            send(wm::CHAR, b'a' as WPARAM, 0);
            assert_eq!(send(LB_GETCURSEL, 0, 0), 0);
            SetWindowLongPtrW(owner, GWLP_WNDPROC, old);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn captured_drag_and_wheel_preserve_full_virtual_indices() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, hwnd) = create_list(NODATA | FIXED | EXTENDED | NOTIFY);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            ShowWindow(owner, SW_SHOWNOACTIVATE);
            ShowWindow(hwnd, SW_SHOWNA);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            assert_eq!(send(LB_SETCOUNT, 200_000, 0), 0);
            assert_eq!(send(LB_SETITEMHEIGHT, 0, 20), 0);
            assert_eq!(send(LB_SETTOPINDEX, 100_000, 0), 0);
            send(wm::LBUTTONDOWN, 1, make_long(3, 4));
            assert_eq!(input::GetCapture(), hwnd);
            assert_eq!(send(LB_GETCARETINDEX, 0, 0), 100_000);
            send(wm::MOUSEMOVE, 1, make_long(3, 44));
            assert_eq!(send(LB_GETSELCOUNT, 0, 0), 3);
            assert_eq!(send(LB_GETSEL, 100_002, 0), 1);
            send(wm::LBUTTONUP, 0, make_long(3, 44));
            assert!(input::GetCapture().is_null());
            send(wm::LBUTTONDOWN, 1 | 8, make_long(3, 24)); // Ctrl-click toggles only this row.
            send(wm::LBUTTONUP, 8, make_long(3, 24));
            assert_eq!(send(LB_GETSELCOUNT, 0, 0), 2);
            assert_eq!(send(LB_GETSEL, 100_001, 0), 0);
            send(wm::LBUTTONDOWN, 1 | 4, make_long(3, 84)); // Shift uses the previous anchor.
            assert_eq!(send(LB_GETSELCOUNT, 0, 0), 4);
            send(wm::MOUSEMOVE, 1, make_long(3, 130));
            let top = send(LB_GETTOPINDEX, 0, 0);
            assert!(top > 100_000);
            send(interaction::WM_SYSTIMER, interaction::TIMER, 0);
            assert!(send(LB_GETTOPINDEX, 0, 0) > top);
            send(interaction::WM_CANCELMODE, 0, 0);
            assert!(input::GetCapture().is_null());
            assert_eq!(message::KillSystemTimer(hwnd, interaction::TIMER), FALSE);

            let mut setting = 0u32;
            assert_eq!(
                misc::SystemParametersInfoW(0x68, 0, (&mut setting as *mut u32).cast(), 0),
                TRUE
            );
            let lines = setting.min(6) as isize;
            send(LB_SETTOPINDEX, 100_000, 0);
            let wheel = |delta| send(wm::MOUSEWHEEL, make_long(0, delta) as WPARAM, 0);
            wheel(-60);
            wheel(-60);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 100_000 + lines);
            wheel(120);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 100_000);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_standard_thumb_drag_preserves_full_virtual_row_positions() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, hwnd) = create_list(NODATA | FIXED | ws::VSCROLL);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            ShowWindow(owner, SW_SHOWNOACTIVATE);
            ShowWindow(hwnd, SW_SHOWNA);
            let h = hwnd as usize;
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            assert_eq!(send(LB_SETCOUNT, 200_000, 0), 0);
            assert_eq!(send(LB_SETITEMHEIGHT, 0, 20), 0);
            let mut bar = [0i32; 15];
            bar[0] = 60;
            assert_eq!(GetScrollBarInfo(hwnd, -5, bar.as_mut_ptr().cast()), TRUE);
            assert!(bar[7] > bar[6]);
            let x = bar[1] + 2;
            let origin = client_origin_screen(h).unwrap();
            let end = make_long(x - origin.x, bar[4] - origin.y - 1);
            send(
                0x00a1, /* WM_NCLBUTTONDOWN */
                7,      /* HTVSCROLL */
                make_long(x, bar[2] + bar[6] + 1),
            );
            assert_eq!(input::GetCapture(), hwnd);
            send(wm::MOUSEMOVE, 1, end);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 199_994);
            send(wm::LBUTTONUP, 0, end);
            assert!(input::GetCapture().is_null());
            assert_eq!(GetScrollPos(hwnd, 1), 199_994);
            send(0x115, make_long(4, 452) as WPARAM, 0);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 452);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn variable_rows_use_measured_pages_for_selection_and_scroll_limits() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, hwnd) = create_list(VARIABLE | HAS_STRINGS | ws::VSCROLL);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            let reported = GetListBoxInfo(hwnd);
            for (index, height) in [50, 60, 55, 95, 30].into_iter().enumerate() {
                assert_eq!(
                    send(LB_ADDSTRING, 0, strings::to_wide_z("row").as_ptr() as LPARAM),
                    index as LRESULT
                );
                assert_eq!(send(LB_SETITEMHEIGHT, index, height), 0);
            }
            assert_eq!(GetListBoxInfo(hwnd), reported);
            assert_eq!(combo_content_height(hwnd as usize), Some(290));
            let mut info = [28u32, 7, 0, 0, 0, 0, 0];
            assert_eq!(GetScrollInfo(hwnd, 1, info.as_mut_ptr().cast()), TRUE);
            assert_eq!((info[3], info[4], info[5]), (4, 2, 0));
            assert_eq!(send(LB_SETCARETINDEX, 2, 1), 0);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 0);
            assert_eq!(send(LB_SETCARETINDEX, 2, 0), 0);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 1);
            assert_eq!(send(LB_SETCURSEL, 4, 0), 4);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 3);
            assert_eq!(send(LB_ITEMFROMPOINT, 0, make_long(10, 94)), 3);
            assert_eq!(send(LB_ITEMFROMPOINT, 0, make_long(10, 95)), 4);
            assert_eq!(send(LB_SETTOPINDEX, 4, 0), 0);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 3);
            assert_eq!(send(LB_SETITEMHEIGHT, 3, 96), 0);
            assert_eq!(send(LB_SETCURSEL, 4, 0), 4);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 4);
            assert_eq!(GetScrollInfo(hwnd, 1, info.as_mut_ptr().cast()), TRUE);
            assert_eq!((info[4], info[5]), (1, 4));
            assert_eq!(send(LB_SETTOPINDEX, 0, 0), 0);
            send(0x115 /* WM_VSCROLL */, 3 /* SB_PAGEDOWN */, 0);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 2);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn multicolumn_last_page_is_aligned_with_a_partial_final_column() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, hwnd) = create_list(NODATA | FIXED | MULTICOLUMN);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let send = |msg, wp, lp| send_message(hwnd as usize, msg, wp, lp);
            send(LB_SETCOUNT, 31, 0);
            send(LB_SETITEMHEIGHT, 0, 20);
            send(LB_SETCOLUMNWIDTH, 70, 0);
            send(LB_SETTOPINDEX, 30, 0);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 24);
            let mut rc = RECT::default();
            assert_eq!(send(LB_GETITEMRECT, 30, &mut rc as *mut _ as LPARAM), 1);
            assert_eq!((rc.left, rc.top), (70, 0));
            assert_eq!(send(LB_ITEMFROMPOINT, 0, make_long(80, 5)), 30);
            send(LB_SETCURSEL, 30, 0);
            send(wm::KEYDOWN, 0x25, 0);
            assert_eq!(send(LB_GETCURSEL, 0, 0), 24);
            send(wm::KEYDOWN, 0x25, 0);
            assert_eq!(send(LB_GETCURSEL, 0, 0), 18);
            assert_eq!(send(LB_GETTOPINDEX, 0, 0), 18);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn virtual_multiselect_lists_do_not_allocate_an_item_per_row() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, list) = create_list(NODATA | FIXED | MULTIPLE);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let h = list as usize;
            assert_eq!(send_message(h, LB_SETCOUNT, 1_000_000, 0), 0);
            assert_eq!(send_message(h, LB_GETCOUNT, 0, 0), 1_000_000);
            assert_eq!(send_message(h, LB_SELITEMRANGEEX, 100, 200), 0);
            assert_eq!(send_message(h, LB_SELITEMRANGEEX, 150, 120), 0);
            assert_eq!(send_message(h, LB_GETSELCOUNT, 0, 0), 70);
            assert_eq!(send_message(h, LB_GETSEL, 120, 0), 0);
            assert_eq!(send_message(h, LB_SETCOUNT, 102, 0), 0);
            assert_eq!(send_message(h, LB_GETSELCOUNT, 0, 0), 2);
            let mut bytes = [0xccu8; 10];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(send_message(h, LB_GETSELITEMS, 2, out as LPARAM), 2);
            assert_eq!(out.cast::<[i32; 2]>().read_unaligned(), [100, 101]);
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
            assert_eq!(send_message(h, LB_GETSELITEMS, 2, 0), LB_ERR);
            assert_eq!(send_message(h, LB_SETCURSEL, 0, 0), LB_ERR);
            assert_eq!(send_message(h, LB_SETSEL, 0, -1), 0);
            assert_eq!(send_message(h, LB_GETSELCOUNT, 0, 0), 0);
            assert_eq!(with_list(h, |l| l.rows.len()), Some(0));
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }
}
