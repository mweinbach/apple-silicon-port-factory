//! Recording DCs and EMF records adapted from Wine 12.0-rc2
//! dlls/gdi32/{emfdc,metadc}.c. Copyright 1993, 1994, 1996, 2016
//! Alexandre Julliard, 1999 Huw D M Davies, 2021 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A recording device owns the stream separately from SaveDC's logical
//! attributes. Classic metafiles share the EMF writer and use the checked
//! WMF encoder on close. A print page can use the same writer without
//! changing the device type or publishing a guest handle.

use super::super::{
    guest_buffer, objs, serialize_logfont, serialize_pen, stock_index, wmf, DcData, DcState,
    GdiRect, Obj, NEXT, POINT,
};
use super::{convert, create_enhanced_metafile, fail, File, LIMIT, NO_MEMORY};
use crate::types::{err, BOOL, FALSE, LPCSTR, LPCWSTR};
use std::collections::{HashMap, HashSet};
mod objects;
mod raster;
mod text;
use std::sync::{atomic::Ordering, Arc, Mutex};

const EMPTY: [i32; 4] = [0, 0, -1, -1];
const HEADER: usize = 108;
const UNSUPPORTED: u32 = 50;

#[derive(Debug)]
pub(in crate::misc::gdi32) struct Recorder {
    pub(in crate::misc::gdi32) kind: u32,
    pub(in crate::misc::gdi32) job: Option<Arc<crate::misc::gdi32::print::Job>>,
    file: Option<File>,
    device: [i32; 2],
    mm: [i32; 2],
    frame: Option<[i32; 4]>,
    state: Mutex<Stream>,
}

#[derive(Debug)]
struct Stream {
    bytes: Vec<u8>,
    records: u32,
    objects: HashMap<usize, u32>,
    colors: HashMap<(u32, u32), u32>,
    palette: Vec<u32>,
    palette_seen: HashSet<u32>,
    bounds: [i32; 4],
}

fn put(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

impl Stream {
    fn add(&mut self, kind: u32, fields: &[u32], data: &[u8]) -> Result<(), u32> {
        let size = 8 + fields.len() * 4 + (data.len() + 3 & !3);
        if size > LIMIT - self.bytes.len() || self.bytes.try_reserve(size).is_err() {
            return Err(NO_MEMORY);
        }
        let end = self.bytes.len() + size;
        for word in [kind, size as u32].iter().chain(fields) {
            self.bytes.extend(word.to_le_bytes());
        }
        self.bytes.extend(data);
        self.bytes.resize(end, 0);
        self.records += 1;
        Ok(())
    }

    fn include(&mut self, [l, t, r, b]: [i32; 4]) {
        if l > r || t > b {
            return;
        }
        let [x, y, u, v] = self.bounds;
        self.bounds = if x > u || y > v {
            [l, t, r, b]
        } else {
            [l.min(x), t.min(y), r.max(u), b.max(v)]
        };
    }

    fn select(&mut self, objects: &HashMap<usize, Obj>, handle: usize) -> Result<(), u32> {
        let id = if let Some(stock) = stock_index(handle) {
            stock | 0x8000_0000
        } else if let Some(&id) = self.objects.get(&handle) {
            id
        } else {
            let id = self.next_id()?;
            if self.objects.try_reserve(1).is_err() {
                return Err(NO_MEMORY);
            }
            match objects.get(&handle) {
                Some(Obj::Brush(b)) if b.pattern.is_none() => {
                    self.add(39, &[id, b.style, b.color, b.hatch as u32], &[])?
                }
                Some(Obj::Pen(p)) if p.extended.is_none() => {
                    self.add(38, &[id], &serialize_pen(p))?
                }
                Some(Obj::Font(f)) => {
                    let mut data = serialize_logfont(f, true);
                    data.resize(320, 0); // EXTLOGFONTW, unfilled optional font metadata
                    self.add(82, &[id], &data)?;
                }
                _ => return Err(UNSUPPORTED),
            }
            self.objects.insert(handle, id);
            id
        };
        self.add(37, &[id], &[])
    }
}

fn success(result: Result<(), u32>) -> bool {
    match result {
        Ok(()) => true,
        Err(e) => {
            fail(e);
            false
        }
    }
}

impl Recorder {
    pub(in crate::misc::gdi32) fn page(
        dc: &DcData,
        job: Arc<crate::misc::gdi32::print::Job>,
    ) -> Self {
        let mut page = Self::new(dc, 3, None, None, &[]);
        page.job = Some(job);
        page
    }

    fn new(
        dc: &DcData,
        kind: u32,
        file: Option<File>,
        frame: Option<[i32; 4]>,
        description: &[u16],
    ) -> Self {
        let (w, h, mw, mh) = dc.device_metrics();
        let device = [w.max(1), h.max(1)];
        let mm = [mw.max(1), mh.max(1)];
        let size = HEADER + (description.len() * 2 + 3 & !3);
        let mut bytes = vec![0u8; size];
        for (at, value) in [
            (0, 1),
            (4, size as u32),
            (40, 0x464d_4520),
            (44, 0x10000),
            (60, description.len() as u32),
            (
                64,
                if description.is_empty() {
                    0
                } else {
                    HEADER as u32
                },
            ),
        ] {
            put(&mut bytes, at, value)
        }
        for i in 0..2 {
            put(&mut bytes, 72 + i * 4, device[i] as u32);
            put(&mut bytes, 80 + i * 4, mm[i] as u32);
            put(&mut bytes, 100 + i * 4, mm[i].saturating_mul(1000) as u32);
        }
        for (pair, unit) in bytes[HEADER..].chunks_exact_mut(2).zip(description) {
            pair.copy_from_slice(&unit.to_le_bytes());
        }
        let state = Mutex::new(Stream {
            bytes,
            records: 1,
            objects: HashMap::new(),
            colors: HashMap::new(),
            palette: Vec::new(),
            palette_seen: HashSet::new(),
            bounds: EMPTY,
        });
        Self {
            kind,
            job: None,
            file,
            device,
            mm,
            frame,
            state,
        }
    }

    pub(in crate::misc::gdi32) fn select(
        &self,
        objects: &HashMap<usize, Obj>,
        handle: usize,
    ) -> bool {
        success(self.state.lock().unwrap().select(objects, handle))
    }

    pub(in crate::misc::gdi32) fn write(
        &self,
        kind: u32,
        fields: &[u32],
        data: &[u8],
        bounds: [i32; 4],
    ) -> bool {
        if self.kind == 4 && matches!(kind, 56 | 59..=68 | 75) {
            fail(UNSUPPORTED);
            return false;
        }
        if matches!(kind,2..=8|15|41..=47|53..=56|62..=64|70..=97|105..=106|114|116|118) {
            if self.job.as_ref().is_some_and(|j| !j.start_page(false)) {
                return false;
            }
        }
        let mut stream = self.state.lock().unwrap();
        if !success(stream.add(kind, fields, data)) {
            return false;
        }
        stream.include(bounds);
        true
    }

    pub(in crate::misc::gdi32) fn attr(&self, kind: u32, fields: &[u32]) -> bool {
        self.write(kind, fields, &[], EMPTY)
    }

    pub(in crate::misc::gdi32) fn clip(
        &self,
        region: &super::super::RegionData,
        mode: i32,
    ) -> bool {
        let n = region.rects.len();
        let mut words = Vec::new();
        if n > (LIMIT - 48) / 16 || words.try_reserve_exact(10 + n * 4).is_err() {
            fail(NO_MEMORY);
            return false;
        }
        words.extend([
            (32 + 16 * n) as u32,
            mode as u32,
            32,
            1,
            n as u32,
            (16 * n) as u32,
        ]);
        for r in std::iter::once(&region.extents).chain(&region.rects) {
            words.extend([r.left, r.top, r.right, r.bottom].map(|v| v as u32));
        }
        self.attr(75, &words)
    }

    pub(in crate::misc::gdi32) fn shape(&self, dc: &DcState, kind: u32, fields: &[i32]) -> BOOL {
        let [x, y, r, b, ..] = *fields else {
            return FALSE;
        };
        let a = dc.device_edge(POINT { x, y });
        let z = dc.device_edge(POINT { x: r, y: b });
        let rect = [
            a.x.min(z.x),
            a.y.min(z.y),
            a.x.max(z.x).saturating_sub(1),
            a.y.max(z.y).saturating_sub(1),
        ];
        let args = fields.iter().map(|&n| n as u32).collect::<Vec<_>>();
        self.write(kind, &args, &[], if dc.recording() { EMPTY } else { rect }) as BOOL
    }

    pub(in crate::misc::gdi32) fn finish(&self) -> Result<Vec<u8>, u32> {
        let mut stream = self.state.lock().unwrap();
        if stream.bytes.is_empty() {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let entries = stream.palette.len();
        let mut eof = Vec::new();
        eof.try_reserve_exact(entries + 3).map_err(|_| NO_MEMORY)?;
        eof.extend([entries as u32, 16]);
        eof.extend_from_slice(&stream.palette);
        eof.push((20 + 4 * entries) as u32);
        stream.add(14, &eof, &[])?;
        let mut bytes = std::mem::take(&mut stream.bytes);
        let len = bytes.len();
        put(&mut bytes, 48, len as u32);
        put(&mut bytes, 52, stream.records);
        put(
            &mut bytes,
            56,
            (stream.objects.len() + stream.colors.len() + 1) as u32,
        );
        put(&mut bytes, 68, entries as u32);
        for (i, &c) in stream.bounds.iter().enumerate() {
            let k = i % 2;
            let frame = self.frame.map_or_else(
                || {
                    let units = c as i128 * self.mm[k] as i128 * 100 / self.device[k] as i128;
                    units.clamp(i32::MIN as i128, i32::MAX as i128) as i32
                },
                |coords| coords[i],
            );
            put(&mut bytes, 8 + i * 4, c as u32);
            put(&mut bytes, 24 + i * 4, frame as u32);
        }
        if self.kind == 4 {
            convert::serialize(&bytes, None, 0)
        } else {
            Ok(bytes)
        }
    }
}

impl DcData {
    pub(in crate::misc::gdi32) fn emf_attr(&self, kind: u32, fields: &[u32]) -> bool {
        self.meta.as_ref().is_none_or(|r| r.attr(kind, fields))
    }
}

unsafe fn create(
    reference: usize,
    filename: *const u8,
    rect: *const GdiRect,
    desc: *const u8,
    ansi: bool,
    kind: u32,
) -> usize {
    let mut dc = DcData::new(0);
    if reference != 0 {
        let all = objs().lock().unwrap();
        let Some(Obj::Dc(src)) = all.get(&reference) else {
            return fail(err::ERROR_INVALID_HANDLE);
        };
        dc.printer = src.printer.clone();
        dc.display_source = src.display_source;
        dc.virtual_resolution = src.virtual_resolution;
    }
    let frame = if rect.is_null() {
        None
    } else {
        if !guest_buffer(rect, 1, false) {
            return fail(err::ERROR_NOACCESS);
        }
        let GdiRect {
            left,
            top,
            right,
            bottom,
        } = rect.read_unaligned();
        Some([left, top, right, bottom])
    };
    let description = if desc.is_null() {
        Vec::new()
    } else {
        let Some(mut s) = wmf::terminated_wide(desc, ansi, 2) else {
            return fail(err::ERROR_INVALID_PARAMETER);
        };
        s.push(0);
        s
    };
    let file = if filename.is_null() {
        None
    } else {
        let Some(f) = File::open(filename, ansi, true) else {
            return 0;
        };
        Some(f)
    };
    dc.bitmap = 0;
    dc.meta = Some(Arc::new(Recorder::new(
        &dc,
        kind,
        file,
        frame,
        &description,
    )));
    let mut all = objs().lock().unwrap();
    if all.try_reserve(1).is_err() {
        return fail(NO_MEMORY);
    }
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    all.insert(h, Obj::Dc(dc));
    h
}

unsafe fn close(hdc: usize, kind: u32) -> usize {
    let dc = {
        let mut all = objs().lock().unwrap();
        if !matches!(all.get(&hdc),Some(Obj::Dc(dc)) if dc.meta.as_ref().is_some_and(|r|r.kind==kind))
        {
            return fail(err::ERROR_INVALID_HANDLE);
        }
        let Some(Obj::Dc(dc)) = all.remove(&hdc) else {
            unreachable!()
        };
        dc
    };
    let recorder = dc.meta.as_ref().unwrap();
    if !dc.saved.is_empty() && !recorder.attr(34, &[(0u32).wrapping_sub(dc.saved.len() as u32)]) {
        return 0;
    }
    let bytes = match recorder.finish() {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    if let Some(file) = &recorder.file {
        if !file.write(&bytes) {
            return 0;
        }
    }
    if kind == 4 {
        wmf::create_validated(bytes)
    } else {
        create_enhanced_metafile(Arc::new(bytes))
    }
}

pub unsafe extern "win64" fn CreateEnhMetaFileW(
    reference: usize,
    filename: LPCWSTR,
    rect: *const GdiRect,
    description: LPCWSTR,
) -> usize {
    create(
        reference,
        filename.cast(),
        rect,
        description.cast(),
        false,
        12,
    )
}
pub unsafe extern "win64" fn CreateEnhMetaFileA(
    reference: usize,
    filename: LPCSTR,
    rect: *const GdiRect,
    description: LPCSTR,
) -> usize {
    create(
        reference,
        filename.cast(),
        rect,
        description.cast(),
        true,
        12,
    )
}
pub unsafe extern "win64" fn CreateMetaFileW(filename: LPCWSTR) -> usize {
    create(
        0,
        filename.cast(),
        std::ptr::null(),
        std::ptr::null(),
        false,
        4,
    )
}
pub unsafe extern "win64" fn CreateMetaFileA(filename: LPCSTR) -> usize {
    create(
        0,
        filename.cast(),
        std::ptr::null(),
        std::ptr::null(),
        true,
        4,
    )
}
pub unsafe extern "win64" fn CloseEnhMetaFile(hdc: usize) -> usize {
    close(hdc, 12)
}
pub unsafe extern "win64" fn CloseMetaFile(hdc: usize) -> usize {
    close(hdc, 4)
}

pub unsafe extern "win64" fn GdiComment(hdc: usize, bytes: u32, buffer: *const u8) -> BOOL {
    let size = bytes as usize;
    if size > LIMIT {
        return fail(NO_MEMORY) as BOOL;
    }
    let data = if size == 0 {
        &[][..]
    } else {
        if !guest_buffer(buffer, size, false) {
            return fail(err::ERROR_NOACCESS) as BOOL;
        }
        std::slice::from_raw_parts(buffer, size)
    };
    let all = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = all.get(&hdc) else {
        return FALSE;
    };
    dc.meta
        .as_ref()
        .is_some_and(|r| r.kind != 4 && r.write(70, &[bytes], data, EMPTY)) as BOOL
}

impl Recorder {
    pub(in crate::misc::gdi32) fn figures(
        &self,
        dc: &DcState,
        figures: &[Vec<POINT>],
        closed: bool,
        from_current: bool,
        bezier: bool,
    ) -> BOOL {
        let count = figures.iter().map(|f| f.len()).sum::<usize>();
        if count == 0 || count > LIMIT / 8 {
            return FALSE;
        }
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for &p in std::iter::once(&dc.current_pos)
            .filter(|_| from_current)
            .chain(figures.iter().flatten())
        {
            let p = dc.device_point(p);
            bounds[0] = bounds[0].min(p.x);
            bounds[1] = bounds[1].min(p.y);
            bounds[2] = bounds[2].max(p.x);
            bounds[3] = bounds[3].max(p.y);
        }
        if dc.recording() {
            bounds = EMPTY;
        }
        if from_current && count == 1 {
            let p = figures[0][0];
            return self.write(54, &[p.x as u32, p.y as u32], &[], bounds) as BOOL;
        }
        let mut words = Vec::new();
        if words.try_reserve(6 + figures.len() + count * 2).is_err() {
            return fail(NO_MEMORY) as BOOL;
        }
        words.extend(bounds.map(|n| n as u32));
        let kind = if figures.len() > 1 {
            words.extend([figures.len() as u32, count as u32]);
            words.extend(figures.iter().map(|f| f.len() as u32));
            if closed {
                8
            } else {
                7
            }
        } else {
            words.push(count as u32);
            if bezier {
                if from_current {
                    5
                } else {
                    2
                }
            } else if closed {
                3
            } else if from_current {
                6
            } else {
                4
            }
        };
        for p in figures.iter().flatten() {
            words.extend([p.x as u32, p.y as u32]);
        }
        self.write(kind, &words, &[], bounds) as BOOL
    }
}

#[cfg(test)]
mod replay;

#[cfg(test)]
mod tests {
    use super::super::dword;
    use crate::misc::gdi32::*;
    use std::ptr::null;

    #[test]
    fn recording_dc_has_typed_lifetime_header_and_payload() {
        unsafe {
            let desc = b"App\0Title\0\0";
            let dc = CreateEnhMetaFileA(0, null(), null(), desc.as_ptr().cast());
            assert_ne!(dc, 0);
            assert_eq!(GetObjectType(dc), 12);
            assert_ne!(GdiIsMetaFileDC(dc), 0);
            assert_eq!(CloseMetaFile(dc), 0);
            assert_eq!(GdiComment(dc, 3, null()), 0);
            assert_ne!(GdiComment(dc, 3, desc.as_ptr()), 0);
            let pen = CreatePen(0, 1, 0x123456);
            let old = SelectObject(dc, pen);
            assert_ne!(old, 0);
            assert_eq!(SaveDC(dc), 1);
            assert_ne!(MoveToEx(dc, 3, 4, std::ptr::null_mut()), 0);
            assert_ne!(LineTo(dc, 7, 20), 0);
            assert_ne!(Rectangle(dc, 5, 1, 21, 10), 0);
            assert_ne!(RestoreDC(dc, -1), 0);
            assert_eq!(SelectObject(dc, old), pen);
            assert_ne!(DeleteObject(pen), 0);
            let h = CloseEnhMetaFile(dc);
            assert_ne!(h, 0);
            assert_eq!(CloseEnhMetaFile(dc), 0);
            assert_eq!(GetObjectType(h), 13);
            let bytes = enhanced_metafile_bits(h).unwrap();
            assert_eq!(dword(&bytes, 60) as usize, desc.len());
            assert_eq!(dword(&bytes, 56), 2);
            assert_eq!([8, 12, 16, 20].map(|at| dword(&bytes, at)), [3, 1, 20, 20]);
            let mut at = dword(&bytes, 4) as usize;
            assert_eq!(&bytes[at + 12..at + 16], b"App\0");
            for tag in [70, 38, 37, 33, 27, 54, 43, 34, 37, 14] {
                assert_eq!(dword(&bytes, at), tag);
                at += dword(&bytes, at + 4) as usize;
            }
            assert_eq!(at, bytes.len());
            assert_ne!(DeleteEnhMetaFile(h), 0);
        }
    }

    #[test]
    fn classic_and_enhanced_recorders_are_distinct() {
        unsafe {
            let dc = CreateMetaFileW(null());
            assert_eq!(GetObjectType(dc), 4);
            assert_eq!(CloseEnhMetaFile(dc), 0);
            assert_eq!(GdiComment(dc, 0, null()), 0);
            assert_ne!(Rectangle(dc, 10, 10, 100, 100), 0);
            let h = CloseMetaFile(dc);
            assert_ne!(h, 0);
            assert_eq!(GetObjectType(h), 9);
            let bytes = super::wmf::metafile_bits(h).unwrap();
            assert_eq!(&bytes[22..24], &0x041bu16.to_le_bytes());
            assert_ne!(DeleteMetaFile(h), 0);
            assert_eq!(CreateEnhMetaFileW(dc, null(), null(), null()), 0);
        }
    }
}
