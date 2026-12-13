//! Standard WMF enumeration and playback, following Wine 12.0-rc2
//! dlls/gdi32/metafile.c. Copyright 1994 David W. Metcalfe, 1996 Niels
//! de Carpentier, Albrecht Kleine and Huw Davies.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Decode the Win16 wire layout into native GDI arguments. Handle-table
//! slots are pointer-sized in a Win64 callback even though every index in
//! the stream is a WORD. A callback may recursively enumerate or delete
//! the original file, so neither bytes nor objects are borrowed across it.

use super::*;
use crate::misc::gdi32 as gdi;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ptr::null;
use std::sync::atomic::AtomicBool;

type Parsed<T> = Result<T, u32>;
const BAD: u32 = err::ERROR_INVALID_DATA;
const UNSUPPORTED: u32 = err::ERROR_NOT_SUPPORTED;
const NO_MEMORY: u32 = err::ERROR_NOT_ENOUGH_MEMORY;
const MAX_LEVELS: usize = 256;
const MAX_DRAW_POINTS: usize = 1_048_576;

fn complete(result: Parsed<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(0) => FALSE, // The drawing operation or callback owns LastError.
        Err(code) => fail(code) as BOOL,
    }
}

#[derive(Clone, Copy)]
struct Params<'a>(&'a [u8]);

impl<'a> Params<'a> {
    fn word(self, i: usize) -> Parsed<u16> {
        let i = i.checked_mul(2).ok_or(BAD)?;
        let [lo, hi, ..] = self.0.get(i..).ok_or(BAD)? else {
            return Err(BAD);
        };
        Ok(u16::from_le_bytes([*lo, *hi]))
    }

    fn short(self, i: usize) -> Parsed<i32> {
        Ok(self.word(i)? as i16 as i32)
    }

    fn long(self, i: usize) -> Parsed<u32> {
        Ok(self.word(i)? as u32 | (self.word(i + 1)? as u32) << 16)
    }

    fn after(self, i: usize) -> Parsed<&'a [u8]> {
        self.0.get(i.checked_mul(2).ok_or(BAD)?..).ok_or(BAD)
    }
}

#[derive(Clone, Copy)]
struct Slots {
    base: *mut usize,
    count: usize,
}

// The table is writable by guest callbacks. Keep ownership and saved
// levels separately so overwriting a slot cannot trick cleanup into
// deleting a caller object or restoring a level below this playback.
struct Frame {
    table: usize,
    hdc: usize,
    count: usize,
    record: (usize, usize),
    owned: HashSet<usize>,
    saves: Vec<i32>,
    next: usize,
    enumerating: bool,
}

thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

impl Slots {
    fn frame<R>(self, f: impl FnOnce(&mut Frame) -> R) -> Option<R> {
        FRAMES.with(|frames| {
            frames
                .borrow_mut()
                .iter_mut()
                .rev()
                .find(|frame| frame.table == self.base as usize)
                .map(f)
        })
    }

    unsafe fn get(self, index: u16) -> Parsed<usize> {
        if index as usize >= self.count {
            return Err(BAD);
        }
        let h = self.base.add(index as usize).read_unaligned();
        if h == 0 {
            return Err(BAD);
        }
        Ok(h)
    }

    unsafe fn add(self, h: usize) -> Parsed<()> {
        if h == 0 {
            return Err(0);
        }
        // Enumeration can change arbitrary slots. Only direct playback
        // can safely reuse this first-free hint.
        let start = self
            .frame(|f| if f.enumerating { 0 } else { f.next })
            .unwrap_or(0);
        let Some(slot) = (start..self.count).find(|&i| self.base.add(i).read_unaligned() == 0)
        else {
            gdi::DeleteObject(h);
            return Err(BAD);
        };
        self.base.add(slot).write_unaligned(h);
        self.frame(|frame| {
            if !gdi::is_stock(h) {
                frame.owned.insert(h);
            }
            frame.next = slot + 1;
        });
        Ok(())
    }

    unsafe fn delete(self, index: u16) -> Parsed<()> {
        let h = self.get(index)?;
        if !gdi::is_stock(h) && self.frame(|f| !f.owned.contains(&h)).unwrap_or(false) {
            return Err(BAD);
        }
        if gdi::DeleteObject(h) == FALSE {
            return Err(0);
        }
        self.base.add(index as usize).write_unaligned(0);
        self.frame(|frame| {
            frame.owned.remove(&h);
            frame.next = frame.next.min(index as usize);
        });
        Ok(())
    }

    unsafe fn save(self, hdc: usize) -> Parsed<()> {
        if self.frame(|f| f.saves.len() >= MAX_LEVELS).unwrap_or(false) {
            return Err(NO_MEMORY);
        }
        let level = gdi::SaveDC(hdc);
        if level <= 0 {
            return Err(0);
        }
        self.frame(|frame| frame.saves.push(level));
        Ok(())
    }

    unsafe fn restore(self, hdc: usize, argument: i32) -> Parsed<()> {
        let level = self.frame(|frame| {
            let index = if argument < 0 {
                frame
                    .saves
                    .len()
                    .checked_sub(argument.unsigned_abs() as usize)?
            } else {
                (argument as usize).checked_sub(1)?
            };
            frame
                .saves
                .get(index)
                .copied()
                .map(|actual| (index, actual))
        });
        let (index, actual) = level.unwrap_or(Some((0, argument))).ok_or(BAD)?;
        if gdi::RestoreDC(hdc, actual) == FALSE {
            return Err(0);
        }
        self.frame(|frame| frame.saves.truncate(index));
        Ok(())
    }
}

struct Selection {
    pen: usize,
    brush: usize,
    font: usize,
    palette: usize,
    clip: Option<usize>,
}

impl Selection {
    unsafe fn capture(hdc: usize, enumerating: bool) -> Parsed<Self> {
        let clip = if enumerating {
            None
        } else {
            let region = gdi::CreateRectRgn(0, 0, 0, 0);
            if region == 0 {
                return Err(NO_MEMORY);
            }
            match gdi::GetClipRgn(hdc, region) {
                1 => Some(region),
                n => {
                    gdi::DeleteObject(region);
                    if n != 0 {
                        return Err(0);
                    }
                    Some(0)
                }
            }
        };
        Ok(Self {
            pen: gdi::GetCurrentObject(hdc, gdi::OBJ_PEN),
            brush: gdi::GetCurrentObject(hdc, gdi::OBJ_BRUSH),
            font: gdi::GetCurrentObject(hdc, gdi::OBJ_FONT),
            palette: gdi::GetCurrentObject(hdc, gdi::OBJ_PAL),
            clip,
        })
    }

    unsafe fn release(self, frame: Frame) {
        let hdc = frame.hdc;
        if let Some(&level) = frame.saves.first() {
            gdi::RestoreDC(hdc, level);
        }
        for h in [self.pen, self.brush, self.font] {
            if h != 0 {
                gdi::SelectObject(hdc, h);
            }
        }
        if self.palette != 0
            && (!frame.enumerating
                || frame
                    .owned
                    .contains(&gdi::GetCurrentObject(hdc, gdi::OBJ_PAL)))
        {
            gdi::SelectPalette(hdc, self.palette, FALSE);
        }
        if let Some(h) = self.clip {
            gdi::ExtSelectClipRgn(hdc, h, 5); // RGN_COPY, null clears application clip
            if h != 0 {
                gdi::DeleteObject(h);
            }
        }
        for h in frame.owned {
            gdi::DeleteObject(h);
        }
    }
}

pub(in crate::misc::gdi32) fn valid_callback(callback: usize) -> bool {
    crate::user32::misc::can_invoke_guest_hooks_on_this_thread()
        && crate::has_guest_dispatcher()
        && crate::user32::is_validated_guest_wndproc_target(callback)
}

unsafe fn visit(
    hdc: usize,
    table: Slots,
    mut stream: &[u8],
    active: Option<&AtomicBool>,
    callback: Option<(usize, isize)>,
) -> Parsed<()> {
    let mut scratch = Vec::<u8>::new();
    loop {
        if active.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            return Err(995); // ERROR_OPERATION_ABORTED
        }
        let record = Params(stream);
        let bytes = (record.long(0)? as usize).checked_mul(2).ok_or(BAD)?;
        if bytes < 6 || bytes > stream.len() {
            return Err(BAD);
        }
        let (current, rest) = stream.split_at(bytes);
        let op = record.word(2)?;
        if op == 0 {
            return if bytes == 6 && rest.is_empty() {
                Ok(())
            } else {
                Err(BAD)
            };
        }
        if let Some((proc_, data)) = callback {
            if !valid_callback(proc_) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            scratch.clear();
            scratch.try_reserve(bytes).map_err(|_| NO_MEMORY)?;
            scratch.extend_from_slice(current);
            let ptr = scratch.as_mut_ptr() as usize;
            table.frame(|f| f.record = (ptr, bytes));
            let result = crate::call_guest8(
                proc_,
                hdc as u64,
                table.base as u64,
                ptr as u64,
                table.count as u64,
                data as u64,
                0,
                0,
                0,
            );
            if result as i32 == FALSE {
                return Err(0);
            }
        } else {
            apply(hdc, table, op, Params(&current[6..]))?;
        }
        // Never use a callback-mutated rdSize to advance the stream.
        stream = rest;
    }
}

// Classic recording handles are distinct from output DCs currently
// processing a record. Wine 12.0-rc2 dlls/gdi32/dc.c GdiIsMetaFileDC
// classifies both classic and enhanced recording handles by object type.
pub unsafe extern "win64" fn GdiIsMetaFileDC(hdc: usize) -> BOOL {
    const OBJ_METADC: u32 = 4;
    const OBJ_ENHMETADC: u32 = 12;
    matches!(gdi::GetObjectType(hdc), OBJ_METADC | OBJ_ENHMETADC) as BOOL
}

// Each active callback or playback owns a strong reference. The DC holds
// only a weak one, independent of SaveDC. Recursive visits and early exits
// therefore require no counter fixups and no lock across a guest callback.
pub(in crate::misc::gdi32) fn playback(hdc: usize) -> Parsed<Option<Arc<AtomicBool>>> {
    if hdc == 0 {
        return Ok(None);
    }
    let mut objects = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    let active = dc
        .playing
        .upgrade()
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    dc.playing = Arc::downgrade(&active);
    Ok(Some(active))
}

pub unsafe extern "win64" fn GdiIsPlayMetafileDC(hdc: usize) -> BOOL {
    let objects = objs().lock().unwrap();
    matches!(objects.get(&hdc), Some(Obj::Dc(dc)) if dc.playing.strong_count() > 0) as BOOL
}

unsafe fn play(hdc: usize, hmf: usize, callback: Option<(usize, isize)>) -> Parsed<()> {
    if (hdc != 0 || callback.is_none())
        && !matches!(gdi::GetObjectType(hdc), gdi::OBJ_DC | gdi::OBJ_MEMDC)
    {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if callback.is_some_and(|(proc_, _)| !valid_callback(proc_)) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let bits = metafile_bits(hmf).ok_or(err::ERROR_INVALID_HANDLE)?;
    if FRAMES.with(|frames| frames.borrow().len() >= 64) {
        return Err(NO_MEMORY);
    }
    let count = Params(&bits).word(5)? as usize;
    let mut handles = vec![0usize; count.max(1)];
    let table = Slots {
        base: handles.as_mut_ptr(),
        count,
    };
    let active = playback(hdc)?;
    let saved = Selection::capture(hdc, callback.is_some())?;
    FRAMES.with(|frames| {
        frames.borrow_mut().push(Frame {
            table: table.base as usize,
            count,
            hdc,
            record: (0, 0),
            owned: HashSet::new(),
            saves: Vec::new(),
            next: 0,
            enumerating: callback.is_some(),
        })
    });
    let result = visit(hdc, table, &bits[HEADER..], active.as_deref(), callback);
    let error = crate::teb::last_error();
    let frame = FRAMES.with(|frames| frames.borrow_mut().pop().unwrap());
    saved.release(frame);
    crate::teb::set_last_error(error);
    result
}

pub unsafe extern "win64" fn EnumMetaFile(
    hdc: usize,
    hmf: usize,
    callback: usize,
    data: isize,
) -> BOOL {
    complete(play(hdc, hmf, Some((callback, data))))
}

pub unsafe extern "win64" fn PlayMetaFile(hdc: usize, hmf: usize) -> BOOL {
    complete(play(hdc, hmf, None))
}

// A guest callback receives writable views into two private allocations.
// Recheck both extents even if the callback forwards an interior pointer,
// changes the slot count or supplies a different table to a nested call.
fn bounded_callback_ranges(table: Slots, hdc: usize, record: usize, bytes: usize) -> bool {
    FRAMES.with(|frames| {
        frames.borrow().iter().all(|f| {
            let base = table.base as usize;
            let end = f.table + f.count.max(1) * size_of::<usize>();
            if (f.table..end).contains(&base)
                && (base != f.table || f.count < table.count || f.hdc != hdc)
            {
                return false;
            }
            let (start, length) = f.record;
            let end = start + length;
            !(start..end).contains(&record) || bytes <= end - record
        })
    })
}

pub unsafe extern "win64" fn PlayMetaFileRecord(
    hdc: usize,
    handles: *mut usize,
    record: *const u8,
    count: u32,
) -> BOOL {
    if !matches!(gdi::GetObjectType(hdc), gdi::OBJ_DC | gdi::OBJ_MEMDC) {
        return fail(err::ERROR_INVALID_HANDLE) as BOOL;
    }
    if count > u16::MAX as u32 {
        return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
    }
    let table = Slots {
        base: handles,
        count: count as usize,
    };
    if (count != 0 && !guest::valid(handles as usize, table.count * size_of::<usize>(), true))
        || !guest::valid(record as usize, 6, false)
    {
        return fail(err::ERROR_NOACCESS) as BOOL;
    }
    if !bounded_callback_ranges(table, hdc, record as usize, 6) {
        return fail(BAD) as BOOL;
    }
    let bytes = record.cast::<u32>().read_unaligned() as usize * 2;
    if !(6..=MAX_BYTES).contains(&bytes) {
        return fail(BAD) as BOOL;
    }
    if !bounded_callback_ranges(table, hdc, record as usize, bytes) {
        return fail(BAD) as BOOL;
    }
    if !guest::valid(record as usize, bytes, false) {
        return fail(err::ERROR_NOACCESS) as BOOL;
    }
    let mut copy = Vec::new();
    if copy.try_reserve_exact(bytes).is_err() {
        return fail(NO_MEMORY) as BOOL;
    }
    copy.extend_from_slice(std::slice::from_raw_parts(record, bytes));
    let op = u16::from_le_bytes([copy[4], copy[5]]);
    let _active = match playback(hdc) {
        Ok(guard) => guard,
        Err(code) => return fail(code) as BOOL,
    };
    complete(apply(hdc, table, op, Params(&copy[6..])))
}

fn require(ok: bool) -> Parsed<()> {
    if ok {
        Ok(())
    } else {
        Err(0)
    }
}

fn unsupported(op: u16) -> Parsed<()> {
    // An ESCAPE record is never a source of a host function address or
    // a printer request. Unknown records are still visible to EnumMetaFile.
    log::warn!("gdi32!PlayMetaFileRecord unsupported WMF operation {op:#06x}");
    Err(UNSUPPORTED)
}

unsafe fn polygons(hdc: usize, op: u16, p: Params<'_>) -> Parsed<()> {
    let first = p.word(0)? as usize;
    let (offset, total, counts) = if op == 0x0538 {
        let mut counts = Vec::<i32>::new();
        let mut total = 0usize;
        for i in 0..first {
            let n = p.word(1 + i)? as usize;
            total = total.checked_add(n).ok_or(BAD)?;
            if n < 2 || total > MAX_DRAW_POINTS {
                return Err(BAD);
            }
            counts.push(n as i32);
        }
        (first + 1, total, counts)
    } else {
        (1, first, Vec::new())
    };
    if total < 2 || p.after(offset)?.len() < total * 4 {
        return Err(BAD);
    }
    let mut points = Vec::new();
    points.try_reserve_exact(total).map_err(|_| NO_MEMORY)?;
    for i in 0..total {
        points.push(gdi::POINT {
            x: p.short(offset + 2 * i)?,
            y: p.short(offset + 2 * i + 1)?,
        });
    }
    let drawn = match op {
        0x0324 => gdi::Polygon(hdc, points.as_ptr(), total as i32),
        0x0325 => gdi::Polyline(hdc, points.as_ptr(), total as i32),
        _ => gdi::PolyPolygon(hdc, points.as_ptr(), counts.as_ptr(), counts.len() as i32),
    };
    require(drawn != FALSE)
}

fn region(p: Params<'_>) -> Parsed<usize> {
    // A WMF region stores horizontal runs in y-major bands. Reject
    // malformed delimiters, overlaps and reversed coordinates before
    // handing a region to code which assumes sorted non-overlapping runs.
    let bands = p.word(5)? as usize;
    let mut i = 11;
    p.after(i)?;
    let mut region = gdi::RegionData::empty();
    let mut previous_bottom = i32::MIN;
    for _ in 0..bands {
        let count = p.word(i)? as usize;
        let top = p.short(i + 1)?;
        let bottom = p.short(i + 2)?;
        if count % 2 != 0
            || p.word(i + 3 + count)? as usize != count
            || bottom <= top
            || top < previous_bottom
            || region.rects.len() + count / 2 > MAX_DRAW_POINTS
        {
            return Err(BAD);
        }
        previous_bottom = bottom;
        let mut previous_right = i32::MIN;
        for j in (0..count).step_by(2) {
            let left = p.short(i + 3 + j)?;
            let right = p.short(i + 4 + j)?;
            if right <= left || left < previous_right {
                return Err(BAD);
            }
            previous_right = right;
            region.rects.push(gdi::GdiRect {
                left,
                top,
                right,
                bottom,
            });
        }
        i += count + 4;
    }
    region.recompute_extents();
    Ok(gdi::alloc_region(region))
}

unsafe fn text(hdc: usize, op: u16, p: Params<'_>) -> Parsed<()> {
    if op == 0x0521 {
        let count = p.word(0)? as usize;
        let base = 1 + count.div_ceil(2);
        let (x, y) = (p.short(base + 1)?, p.short(base)?);
        let ptr = p.after(1)?.as_ptr().cast();
        return require(gdi::TextOutA(hdc, x, y, ptr, count as i32) != FALSE);
    }
    let (x, y) = (p.short(1)?, p.short(0)?);
    let count = p.word(2)? as usize;
    let options = p.word(3)? as u32;
    if options & 0x0010 != 0 {
        // ETO_GLYPH_INDEX requires Unicode glyphs.
        return unsupported(op);
    }
    let rect = if options & 6 != 0 {
        Some(gdi::GdiRect {
            left: p.short(4)?,
            top: p.short(5)?,
            right: p.short(6)?,
            bottom: p.short(7)?,
        })
    } else {
        None
    };
    let start = if rect.is_some() { 8 } else { 4 };
    let data = p.after(start)?;
    let next = start + count.div_ceil(2);
    let dx_len = p.after(next)?.len() / 2;
    let mut dx = Vec::<i32>::new();
    if dx_len != 0 {
        let expected = count * if options & 0x2000 != 0 { 2 } else { 1 };
        if dx_len != expected {
            return Err(BAD);
        }
        dx.try_reserve_exact(expected).map_err(|_| NO_MEMORY)?;
        for i in 0..expected {
            dx.push(p.short(next + i)?);
        }
    }
    let clip = rect.as_ref().map_or(null(), |r| r as *const _);
    let widths = if dx.is_empty() { null() } else { dx.as_ptr() };
    require(
        gdi::ExtTextOutA(
            hdc,
            x,
            y,
            options,
            clip,
            data.as_ptr().cast(),
            count as u32,
            widths,
        ) != FALSE,
    )
}

unsafe fn bitmap(hdc: usize, table: Slots, op: u16, p: Params<'_>) -> Parsed<()> {
    let s = |i| p.short(i);
    let u = |i| p.word(i).map(u32::from);
    if op == 0x0940 && p.0.len() == 18 {
        return require(gdi::PatBlt(hdc, s(8)?, s(7)?, s(6)?, s(5)?, p.long(0)?) != FALSE);
    }
    let (offset, usage) = match op {
        0x0f43 => (11, u(2)?), // STRETCHDIB
        0x0b41 => (10, 0),     // DIBSTRETCHBLT
        0x0940 => (8, 0),      // DIBBITBLT
        0x0d33 => (9, u(0)?),  // SETDIBTODEV
        0x0142 => (2, u(1)?),  // DIBCREATEPATTERNBRUSH
        0x01f9 if p.word(0)? == 5 => (2, u(1)?),
        _ => return unsupported(op),
    };
    let dib = p.after(offset)?;
    let info = dib.as_ptr();
    let layout = gdi::dib::Layout::parse(info, usage, dib.len()).ok_or(BAD)?;
    let rows = if op == 0x0d33 {
        (p.word(1)? as usize).min(layout.height)
    } else {
        layout.height
    };
    let pixels = dib.get(layout.info_len..).ok_or(BAD)?;
    if layout.stride.checked_mul(rows).ok_or(BAD)? > pixels.len() {
        return Err(BAD);
    }
    let bits = pixels.as_ptr();
    match op {
        0x0142 | 0x01f9 => table.add(gdi::CreateDIBPatternBrushPt(info, usage)),
        0x0d33 => require(
            gdi::SetDIBitsToDevice(
                hdc,
                s(8)?,
                s(7)?,
                u(6)?,
                u(5)?,
                s(4)?,
                s(3)?,
                u(2)?,
                u(1)?,
                bits,
                info,
                usage,
            ) != 0,
        ),
        _ => {
            let i = offset - 1;
            let (sw, sh) = if op == 0x0940 {
                (s(5)?, s(4)?)
            } else {
                (s(i - 6)?, s(i - 7)?)
            };
            let rows = gdi::StretchDIBits(
                hdc,
                s(i)?,
                s(i - 1)?,
                s(i - 2)?,
                s(i - 3)?,
                s(i - 4)?,
                s(i - 5)?,
                sw,
                sh,
                bits,
                info,
                usage,
                p.long(0)?,
            );
            require(rows != 0)
        }
    }
}

unsafe fn apply(hdc: usize, table: Slots, op: u16, p: Params<'_>) -> Parsed<()> {
    let s = |i| p.short(i);
    let u = |i| p.word(i).map(u32::from);
    let object = |i| table.get(p.word(i)?);
    let result = match op {
        0 if p.0.is_empty() => true,
        0 => return Err(BAD),
        0x0201 => gdi::SetBkColor(hdc, p.long(0)?) != u32::MAX,
        0x0102 => gdi::SetBkMode(hdc, s(0)?) != 0,
        0x0103 => gdi::SetMapMode(hdc, s(0)?) != 0,
        0x0104 => gdi::SetROP2(hdc, s(0)?) != 0,
        0x0105 => gdi::SetRelAbs(hdc, s(0)?) != 0,
        0x0106 => gdi::SetPolyFillMode(hdc, s(0)?) != 0,
        0x0107 => gdi::SetStretchBltMode(hdc, s(0)?) != 0,
        0x0108 => gdi::SetTextCharacterExtra(hdc, s(0)?) != i32::MIN,
        0x0209 => gdi::SetTextColor(hdc, p.long(0)?) != u32::MAX,
        0x020a => gdi::SetTextJustification(hdc, s(1)?, s(0)?) != FALSE,
        0x020b => gdi::SetWindowOrgEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x020c => gdi::SetWindowExtEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x020d => gdi::SetViewportOrgEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x020e => gdi::SetViewportExtEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x020f => gdi::OffsetWindowOrgEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x0410 => gdi::ScaleWindowExtEx(hdc, s(3)?, s(2)?, s(1)?, s(0)?, null_mut()) != FALSE,
        0x0211 => gdi::OffsetViewportOrgEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x0412 => gdi::ScaleViewportExtEx(hdc, s(3)?, s(2)?, s(1)?, s(0)?, null_mut()) != FALSE,
        0x0213 => gdi::LineTo(hdc, s(1)?, s(0)?) != FALSE,
        0x0214 => gdi::MoveToEx(hdc, s(1)?, s(0)?, null_mut()) != FALSE,
        0x0415 => gdi::ExcludeClipRect(hdc, s(3)?, s(2)?, s(1)?, s(0)?) != 0,
        0x0416 => gdi::IntersectClipRect(hdc, s(3)?, s(2)?, s(1)?, s(0)?) != 0,
        0x0817 => gdi::Arc(hdc, s(7)?, s(6)?, s(5)?, s(4)?, s(3)?, s(2)?, s(1)?, s(0)?) != FALSE,
        0x0418 => gdi::Ellipse(hdc, s(3)?, s(2)?, s(1)?, s(0)?) != FALSE,
        0x0419 => gdi::FloodFill(hdc, s(3)?, s(2)?, p.long(0)?) != FALSE,
        0x041b => gdi::Rectangle(hdc, s(3)?, s(2)?, s(1)?, s(0)?) != FALSE,
        0x061c => gdi::RoundRect(hdc, s(5)?, s(4)?, s(3)?, s(2)?, s(1)?, s(0)?) != FALSE,
        0x061d => gdi::PatBlt(hdc, s(5)?, s(4)?, s(3)?, s(2)?, p.long(0)?) != FALSE,
        0x001e => return table.save(hdc),
        0x041f => gdi::SetPixel(hdc, s(3)?, s(2)?, p.long(0)?) != u32::MAX,
        0x0220 => gdi::OffsetClipRgn(hdc, s(1)?, s(0)?) != 0,
        0x0521 | 0x0a32 => return text(hdc, op, p),
        0x0626 if p.word(0)? == 15 => {
            // MFCOMMENT is metadata. Preserve it verbatim in the file
            // and callback stream, without dispatching a driver escape.
            let bytes = p.word(1)? as usize;
            if p.after(2)?.len() != bytes.next_multiple_of(2) {
                return Err(BAD);
            }
            true
        }
        0x0324 | 0x0325 | 0x0538 => return polygons(hdc, op, p),
        0x0127 => return table.restore(hdc, s(0)?),
        0x0228 => gdi::FillRgn(hdc, object(1)?, object(0)?) != FALSE,
        0x0429 => gdi::FrameRgn(hdc, object(3)?, object(2)?, s(1)?, s(0)?) != FALSE,
        0x012a => gdi::InvertRgn(hdc, object(0)?) != FALSE,
        0x012b => gdi::PaintRgn(hdc, object(0)?) != FALSE,
        0x012c => {
            let region = if p.word(0)? == 0 { 0 } else { object(0)? };
            gdi::ExtSelectClipRgn(hdc, region, 5) != 0
        }
        0x012d => gdi::SelectObject(hdc, object(0)?) != 0,
        0x012e => gdi::SetTextAlign(hdc, u(0)?) != u32::MAX,
        0x0830 => gdi::Chord(hdc, s(7)?, s(6)?, s(5)?, s(4)?, s(3)?, s(2)?, s(1)?, s(0)?) != FALSE,
        0x081a => gdi::Pie(hdc, s(7)?, s(6)?, s(5)?, s(4)?, s(3)?, s(2)?, s(1)?, s(0)?) != FALSE,
        0x0231 => gdi::SetMapperFlags(hdc, p.long(0)?) != u32::MAX,
        0x0d33 | 0x0940 | 0x0b41 | 0x0f43 | 0x0142 | 0x01f9 => return bitmap(hdc, table, op, p),
        0x0234 => gdi::SelectPalette(hdc, object(1)?, s(0)?) != 0,
        0x0035 => gdi::RealizePalette(hdc) != u32::MAX,
        0x0548 => gdi::ExtFloodFill(hdc, s(4)?, s(3)?, p.long(1)?, u(0)?) != FALSE,
        0x01f0 => return table.delete(p.word(0)?),
        0x00f7 => {
            if p.after(2)?.len() < p.word(1)? as usize * 4 {
                return Err(BAD);
            }
            return table.add(gdi::CreatePalette(p.0.as_ptr()));
        }
        0x02fa => return table.add(gdi::CreatePen(u(0)? as i32, s(1)?, p.long(3)?)),
        0x02fb => {
            // Win16 LOGFONT starts with five signed SHORTs. LOGFONTA
            // widens just those five fields, preserving the charset and
            // the bounded, optionally shortened face name.
            let mut font = [0u8; 60];
            for i in 0..5 {
                font[i * 4..i * 4 + 4].copy_from_slice(&s(i)?.to_le_bytes());
            }
            p.after(9)?;
            let tail = p.after(5)?;
            let n = tail.len().min(40);
            font[20..20 + n].copy_from_slice(&tail[..n]);
            return table.add(gdi::CreateFontIndirectA(font.as_ptr()));
        }
        0x02fc => {
            let color = p.long(1)?;
            let hatch = p.word(3)?;
            let h = match p.word(0)? {
                0 => gdi::CreateSolidBrush(color),
                1 => gdi::GetStockObject(gdi::NULL_BRUSH as i32),
                2 => gdi::CreateHatchBrush(hatch as i32, color),
                _ => return unsupported(op),
            };
            return table.add(h);
        }
        0x06ff => return table.add(region(p)?),
        _ => return unsupported(op),
    };
    require(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(op: u16, params: &[u16]) -> Vec<u8> {
        let mut data = ((params.len() + 3) as u32).to_le_bytes().to_vec();
        data.extend_from_slice(&op.to_le_bytes());
        for &v in params {
            data.extend_from_slice(&v.to_le_bytes());
        }
        data
    }

    unsafe fn file(objects: u16, records: &[Vec<u8>]) -> usize {
        let mut bits = vec![1, 0, 9, 0, 0, 3, 0, 0, 0, 0];
        bits.extend_from_slice(&objects.to_le_bytes());
        bits.extend_from_slice(&[0; 6]);
        for rec in records {
            bits.extend_from_slice(rec);
        }
        bits.extend_from_slice(&record(0, &[]));
        let words = (bits.len() / 2) as u32;
        bits[6..10].copy_from_slice(&words.to_le_bytes());
        let h = SetMetaFileBitsEx(bits.len() as u32, bits.as_ptr());
        assert_ne!(h, 0);
        h
    }

    struct Surface(usize, usize, usize);

    impl Surface {
        unsafe fn new() -> Self {
            let dc = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateCompatibleBitmap(dc, 32, 32);
            let old = gdi::SelectObject(dc, bitmap);
            assert_ne!(old, 0);
            Self(dc, bitmap, old)
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                gdi::SelectObject(self.0, self.2);
                gdi::DeleteObject(self.1);
                gdi::DeleteDC(self.0);
            }
        }
    }

    #[test]
    fn recording_and_active_metafile_playback_are_distinct_and_nested() {
        unsafe {
            let surface = Surface::new();
            let dc = surface.0;
            let recording = gdi::create_client_object(0x660000);
            assert_ne!(recording, 0);
            assert_eq!(GdiIsMetaFileDC(recording), TRUE);
            assert_eq!(GdiIsPlayMetafileDC(recording), FALSE);
            assert_eq!(GdiIsMetaFileDC(dc), FALSE);
            assert_eq!(GdiIsPlayMetafileDC(dc), FALSE);
            assert_eq!(GdiIsMetaFileDC(0), FALSE);
            assert_eq!(GdiIsPlayMetafileDC(0), FALSE);
            let file = file(0, &[record(0x0127, &[0xffff])]);
            assert_eq!(GdiIsMetaFileDC(file), FALSE);
            let scope = playback(dc).unwrap();
            assert_eq!(GdiIsPlayMetafileDC(dc), TRUE);
            let nested = playback(dc).unwrap();
            assert_eq!(gdi::SaveDC(dc), 1);
            drop(scope);
            assert_eq!(gdi::RestoreDC(dc, -1), TRUE);
            assert_eq!(GdiIsPlayMetafileDC(dc), TRUE);
            assert_eq!(PlayMetaFile(dc, file), FALSE);
            assert_eq!(GdiIsPlayMetafileDC(dc), TRUE);
            drop(nested);
            assert_eq!(GdiIsPlayMetafileDC(dc), FALSE);
            assert_eq!(PlayMetaFile(dc, file), FALSE);
            assert_eq!(GdiIsPlayMetafileDC(dc), FALSE);
            assert_eq!(EnumMetaFile(dc, file, 0, 0), FALSE);
            assert_eq!(GdiIsPlayMetafileDC(dc), FALSE);
            assert_eq!(DeleteMetaFile(file), TRUE);
            assert_eq!(gdi::delete_client_object(recording), TRUE);
            assert_eq!(GdiIsMetaFileDC(recording), FALSE);
        }
    }

    #[test]
    fn play_classic_wmf_pixels_clip_map_and_object_restore() {
        unsafe {
            let _: unsafe extern "win64" fn(usize, usize, usize, isize) -> BOOL = EnumMetaFile;
            let _: unsafe extern "win64" fn(usize, usize) -> BOOL = PlayMetaFile;
            let _: unsafe extern "win64" fn(usize, *mut usize, *const u8, u32) -> BOOL =
                PlayMetaFileRecord;
            for (name, addr) in [
                ("PlayMetaFile", PlayMetaFile as *const ()),
                ("PlayMetaFileRecord", PlayMetaFileRecord as *const ()),
                ("EnumMetaFile", EnumMetaFile as *const ()),
            ] {
                assert_eq!(crate::lookup("gdi32.dll", name), Some(addr));
            }
            let surface = Surface::new();
            let dc = surface.0;
            let brush = gdi::GetCurrentObject(dc, gdi::OBJ_BRUSH);
            let bk = gdi::GetBkColor(dc);
            let level = gdi::SaveDC(dc);
            assert_ne!(gdi::SetMapMode(dc, 8), 0);
            assert_eq!(gdi::SetWindowExtEx(dc, 16, 16, null_mut()), TRUE);
            assert_eq!(gdi::SetViewportExtEx(dc, 32, 32, null_mut()), TRUE);
            let h = file(
                1,
                &[
                    record(0x001e, &[]),
                    record(0x02fc, &[0, 0x1234, 0x56, 0]),
                    record(0x012d, &[0]),
                    record(0x041b, &[10, 10, 2, 2]),
                    record(0x0201, &[0xfedc, 0xba]),
                    record(0x0127, &[0xffff]),
                    record(0x01f0, &[0]),
                    record(0x041f, &[0x6543, 0x21, 1, 1]),
                    record(0x0416, &[5, 5, 0, 0]),
                ],
            );
            assert_eq!(PlayMetaFile(dc, h), TRUE);
            assert_eq!(gdi::GetCurrentObject(dc, gdi::OBJ_BRUSH), brush);
            assert_eq!(gdi::GetBkColor(dc), bk);
            let clip = gdi::CreateRectRgn(0, 0, 0, 0);
            assert_eq!(gdi::GetClipRgn(dc, clip), 0);
            gdi::DeleteObject(clip);
            assert_eq!(gdi::RestoreDC(dc, level), TRUE);
            assert_eq!(gdi::GetPixel(dc, 14, 14), 0x561234);
            assert_eq!(gdi::GetPixel(dc, 2, 2), 0x216543);
            assert_eq!(gdi::GetPixel(dc, 23, 23), 0);
            assert_eq!(EnumMetaFile(dc, h, 0, -1), FALSE);
            assert_eq!(PlayMetaFile(0, h), FALSE);
            assert_eq!(DeleteMetaFile(h), TRUE);
            assert_eq!(PlayMetaFile(dc, h), FALSE);
        }
    }

    #[test]
    fn individual_records_bound_unaligned_tables_and_read_packed_dibs() {
        unsafe {
            let surface = Surface::new();
            let dc = surface.0;
            let mut raw = [0u8; 10];
            raw[0] = 0xab;
            raw[9] = 0xcd;
            let slots = raw.as_mut_ptr().add(1).cast::<usize>();
            let run = |op, words: &[u16]| {
                let mut data = vec![0xcc];
                data.extend_from_slice(&record(op, words));
                PlayMetaFileRecord(dc, slots, data.as_ptr().add(1), 1)
            };
            assert_eq!(run(0x02fc, &[0, 0x1234, 0x56, 0]), TRUE);
            let brush = slots.read_unaligned();
            assert_eq!(gdi::GetObjectType(brush), gdi::OBJ_BRUSH);
            assert_eq!(run(0x02fc, &[0, 0x4567, 0x89, 0]), FALSE);
            assert_eq!(slots.read_unaligned(), brush);
            assert_eq!(run(0x012d, &[1]), FALSE);
            assert_eq!(run(0x01f0, &[0]), TRUE);
            assert_eq!(slots.read_unaligned(), 0);
            assert_eq!(gdi::GetObjectType(brush), 0);
            assert_eq!((raw[0], raw[9]), (0xab, 0xcd));

            // 1x1 bottom-up BI_RGB, BGR -> COLORREF, SRCCOPY.
            let mut dib = vec![
                0x0020, 0x00cc, 0, 1, 1, 0, 0, 1, 1, 13, 11, 40, 0, 1, 0, 1, 0, 1, 32, 0, 0, 4, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0x4321, 0x0065,
            ];
            assert_eq!(run(0x0f43, &dib), TRUE);
            assert_eq!(gdi::GetPixel(dc, 11, 13), 0x214365);
            dib.pop();
            assert_eq!(run(0x0f43, &dib), FALSE);
            assert_eq!(crate::teb::last_error(), BAD);
            assert_eq!(run(0x0521, &[0x4000, 0, 1]), FALSE);
            assert_eq!(run(0x0a32, &[1, 1, 1024, 0]), FALSE);
            assert_eq!(run(0x0325, &[0xfffe, 1, 1]), FALSE);
            assert_eq!(run(0x0538, &[1, 0xffff, 1, 1]), FALSE);
            let comment = [15, 9, 0x6349, 0x6e6f, 0x6e4f, 0x796c, 0]; // "IconOnly" + NUL
            assert_eq!(run(0x0626, &comment), TRUE);
            assert_eq!(run(0x0626, &comment[..6]), FALSE);
            assert_eq!(crate::teb::last_error(), BAD);
            assert_eq!(run(0x0626, &[9, 0]), FALSE);
            assert_eq!(crate::teb::last_error(), UNSUPPORTED);
            assert_eq!(PlayMetaFileRecord(dc, null_mut(), null(), 0), FALSE);
        }
    }

    #[test]
    fn region_delimiters_and_dc_levels_are_bounded_per_file() {
        unsafe {
            let surface = Surface::new();
            let dc = surface.0;
            let mut bands = [0, 6, 0, 0, 0, 1, 4, 2, 3, 10, 7, 4, 3, 7, 2, 5, 8, 10, 4];
            let h = file(
                2,
                &[
                    record(0x02fc, &[0, 0x4321, 0x65, 0]),
                    record(0x06ff, &bands),
                    record(0x0228, &[0, 1]),
                ],
            );
            assert_eq!(PlayMetaFile(dc, h), TRUE);
            assert_eq!(gdi::GetPixel(dc, 3, 4), 0x654321);
            assert_eq!(gdi::GetPixel(dc, 6, 4), 0);
            assert_eq!(gdi::GetPixel(dc, 9, 4), 0x654321);
            DeleteMetaFile(h);
            bands[18] = 2;
            let h = file(1, &[record(0x06ff, &bands)]);
            assert_eq!(PlayMetaFile(dc, h), FALSE);
            assert_eq!(crate::teb::last_error(), BAD);
            DeleteMetaFile(h);

            let old = gdi::SaveDC(dc);
            let h = file(0, &[record(0x001e, &[]), record(0x0127, &[0xfffe])]);
            assert_eq!(PlayMetaFile(dc, h), FALSE);
            assert_eq!(gdi::RestoreDC(dc, old), TRUE);
            assert_eq!(gdi::RestoreDC(dc, -1), FALSE);
            DeleteMetaFile(h);
        }
    }
}
