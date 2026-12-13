//! Bounded EMF and EMF+ playback for GDI+ enumeration callbacks.
//! Adapted from Wine 12.0-rc2 dlls/gdiplus/metafile.c, include/gdiplusenums.h,
//! include/wingdi.h, dlls/gdi32/enhmetafile.c and dlls/win32u/{bitblt,dib,mapping,painting}.c.
//! Copyright (C) 1993-1994 Alexandre Julliard, 1997 Bertho A. Stultiens, 2011
//! Vincent Povirk for CodeWeavers, 1998 Douglas Ridgway, 1999 Huw D M Davies
//! and the Wine authors. Pattern selection and raster operations follow
//! dlls/win32u/dibdrv/{objects,graphics}.c, copyright 2011 Huw Davies.
//! Text spacing follows dlls/gdi32/text.c and dlls/win32u/font.c, copyright
//! 1993 Alexandre Julliard, 1997 Alex Korobka, 2002-2003 Shachar Shemesh,
//! 2007 Maarten Lankhorst and 2010 CodeWeavers, Aric Stewart.
//! Path snapshots and text contours follow dlls/win32u/{dc,path}.c,
//! copyright 1993, 2011 Alexandre Julliard, 1997-1998 Martin Boehme,
//! 1999 Huw D M Davies and 2005 Dmitry Timoshkov. Width scaling follows
//! dlls/win32u/freetype.c, copyright 2001 Huw D M Davies and 2006
//! Dmitry Timoshkov for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The enumeration owner checks the metafile busy flag. An active callback
//! may substitute a record, including entirely new data. Never read the
//! original record header by subtracting bytes from that guest pointer.

use super::*;
use crate::misc::gdi32::{self, guest_buffer, RegionData, POINT};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Handle = *mut c_void;
type Matrix = [f32; 6];
type Clip = Option<Arc<RegionData>>;
type R<T = ()> = Result<T, GpStatus>;
const INVALID: GpStatus = STATUS_INVALID_PARAMETER;
const OOM: GpStatus = STATUS_OUT_OF_MEMORY;
const MAX_OBJECTS: usize = 64;
const MAX_STACK: usize = 1024;
const MAX_VERTICES: usize = 1 << 20;
const MAX_RECORD: usize = 64 << 20;

fn check(status: GpStatus) -> R {
    if status == STATUS_OK {
        Ok(())
    } else {
        Err(status)
    }
}
fn require(condition: bool) -> R {
    if condition {
        Ok(())
    } else {
        Err(INVALID)
    }
}
fn unsupported<T>(kind: &str, value: u32) -> R<T> {
    // This status is reserved for recognized but unrenderable operations.
    // Truncated payloads, bad offsets and invalid object references return
    // InvalidParameter separately, without treating input errors as modes.
    log::warn!("gdiplus.dll!GdipPlayMetafileRecord cannot render {kind} {value:#010x}");
    Err(STATUS_NOT_IMPLEMENTED)
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> R<&'a [u8]> {
        let (chunk, tail) = self.0.split_at_checked(count).ok_or(INVALID)?;
        self.0 = tail;
        Ok(chunk)
    }
    fn u32(&mut self) -> R<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> R<i32> {
        Ok(self.u32()? as i32)
    }
    fn i16(&mut self) -> R<i16> {
        Ok(i16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn float(&mut self) -> R<f32> {
        let f = f32::from_bits(self.u32()?);
        require(f.is_finite())?;
        Ok(f)
    }
    fn matrix(&mut self) -> R<Matrix> {
        Ok([
            self.float()?,
            self.float()?,
            self.float()?,
            self.float()?,
            self.float()?,
            self.float()?,
        ])
    }
    fn rect(&mut self, flags: u32) -> R<GpRectF> {
        let mut coord = || {
            if flags & 0x4000 != 0 {
                self.i16().map(f32::from)
            } else {
                self.float()
            }
        };
        Ok(GpRectF {
            x: coord()?,
            y: coord()?,
            width: coord()?,
            height: coord()?,
        })
    }
    fn point(&mut self, short: bool) -> R<GpPointF> {
        let mut coord = || {
            if short {
                self.i16().map(f32::from)
            } else {
                self.i32().map(|n| n as f32)
            }
        };
        Ok(GpPointF {
            x: coord()?,
            y: coord()?,
        })
    }
    // EmfPlusPointR uses a signed 7-bit or 15-bit integer per axis. The
    // leading bit selects the width and a two-byte value is high byte first.
    fn delta(&mut self) -> R<i32> {
        let b = self.bytes(1)?[0] as i32;
        let v = if b & 0x80 == 0 {
            (b << 25) >> 25
        } else {
            ((b << 25) >> 17) | self.bytes(1)?[0] as i32
        };
        Ok(v)
    }
    fn points(&mut self, count: usize, flags: u32) -> R<Vec<GpPointF>> {
        let relative = flags & 0x800 != 0;
        let short = flags & 0x4000 != 0;
        let size = if relative {
            2
        } else if short {
            4
        } else {
            8
        };
        require(count != 0 && count <= self.0.len() / size)?;
        let mut points = reserve(count)?;
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..count {
            points.push(if relative {
                x = x.checked_add(self.delta()?).ok_or(INVALID)?;
                y = y.checked_add(self.delta()?).ok_or(INVALID)?;
                GpPointF {
                    x: x as f32,
                    y: y as f32,
                }
            } else if short {
                self.point(true)?
            } else {
                GpPointF {
                    x: self.float()?,
                    y: self.float()?,
                }
            });
        }
        Ok(points)
    }
    fn version(&mut self) -> R {
        require(self.u32()? >> 12 == 0xdbc01)
    }
    fn end(&self) -> R {
        require(self.0.is_empty())
    }
    fn padded_end(&self) -> R {
        require(self.0.len() <= 3)
    }
}
fn reserve<T>(count: usize) -> R<Vec<T>> {
    if count > MAX_VERTICES {
        return Err(OOM);
    }
    let mut values = Vec::new();
    values.try_reserve_exact(count).map_err(|_| OOM)?;
    Ok(values)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Brush,
    Pen,
    Path,
    Region,
    Image,
    Family,
    Font,
    Format,
    Attributes,
    Effect,
    Cap,
}
struct Object {
    kind: Kind,
    h: Handle,
    cost: usize,
}
impl Object {
    fn create(kind: Kind, init: impl FnOnce(*mut Handle) -> GpStatus) -> R<Self> {
        let mut h = std::ptr::null_mut();
        check(init(&mut h))?;
        require(!h.is_null())?;
        Ok(Self { kind, h, cost: 0 })
    }
    fn solid(color: u32) -> R<Self> {
        Self::create(Kind::Brush, |out| unsafe {
            GdipCreateSolidFill(color, out)
        })
    }
}
impl Drop for Object {
    fn drop(&mut self) {
        unsafe {
            match self.kind {
                Kind::Brush => GdipDeleteBrush(self.h),
                Kind::Pen => GdipDeletePen(self.h),
                Kind::Path => GdipDeletePath(self.h),
                Kind::Region => GdipDeleteRegion(self.h),
                Kind::Image => GdipDisposeImage(self.h),
                Kind::Family => GdipDeleteFontFamily(self.h),
                Kind::Font => GdipDeleteFont(self.h),
                Kind::Format => GdipDeleteStringFormat(self.h),
                Kind::Attributes => GdipDisposeImageAttributes(self.h),
                Kind::Effect => GdipDeleteEffect(self.h),
                Kind::Cap => GdipDeleteCustomLineCap(self.h),
            };
        }
    }
}
fn with_matrix(m: Matrix, f: impl FnOnce(Handle) -> GpStatus) -> R {
    let h = insert_matrix(m) as Handle;
    let status = f(h);
    unsafe {
        GdipDeleteMatrix(h);
    }
    check(status)
}
fn rect_points(r: GpRectF) -> [GpPointF; 3] {
    [
        GpPointF { x: r.x, y: r.y },
        GpPointF {
            x: r.x + r.width,
            y: r.y,
        },
        GpPointF {
            x: r.x,
            y: r.y + r.height,
        },
    ]
}
fn mapping(r: GpRectF, [a, b, c]: [GpPointF; 3]) -> R<Matrix> {
    require(r.width != 0.0 && r.height != 0.0 && r.width.is_finite() && r.height.is_finite())?;
    let (xx, xy) = ((b.x - a.x) / r.width, (b.y - a.y) / r.width);
    let (yx, yy) = ((c.x - a.x) / r.height, (c.y - a.y) / r.height);
    let m = [
        xx,
        xy,
        yx,
        yy,
        a.x - xx * r.x - yx * r.y,
        a.y - xy * r.x - yy * r.y,
    ];
    require(m.iter().all(|n| n.is_finite()))?;
    Ok(m)
}
fn destination([a, b, c]: [GpPointF; 3], transform: &Matrix) -> R<RegionData> {
    if matrix_det(transform) == 0.0 {
        return Ok(RegionData::empty());
    }
    let d = GpPointF {
        x: b.x + c.x - a.x,
        y: b.y + c.y - a.y,
    };
    let mut points = Vec::with_capacity(4);
    for p in [a, b, d, c] {
        require(p.x.abs() <= (1 << 26) as f32 && p.y.abs() <= (1 << 26) as f32)?;
        points.push(POINT {
            x: (p.x + 0.5).floor() as i32,
            y: (p.y + 0.5).floor() as i32,
        });
    }
    RegionData::contours(&[points], false, None).ok_or(OOM)
}
fn clipped(base: &Arc<RegionData>, clip: &Clip) -> R<Arc<RegionData>> {
    match clip {
        None => Ok(base.clone()),
        Some(other) => RegionData::intersect(base, other).map(Arc::new).ok_or(OOM),
    }
}

#[derive(Clone)]
struct Transform {
    world: Matrix,
    scale: [f32; 2],
}
impl Default for Transform {
    fn default() -> Self {
        Self {
            world: MATRIX_IDENTITY,
            scale: [1.0; 2],
        }
    }
}
struct Saved {
    index: u32,
    container: bool,
    transform: Transform,
    clip: Clip,
    state: state::GraphicsState,
}

struct Continued {
    flags: u32,
    total: usize,
    bytes: Vec<u8>,
}
struct Playback {
    graphics: Handle,
    entry: Arc<Mutex<GpGraphicsObj>>,
    base: Matrix,
    base_clip: Arc<RegionData>,
    clip: Clip,
    dpi: [f32; 2],
    logical_dpi: [f32; 2],
    transform: Transform,
    stack: Vec<Saved>,
    attrs: Option<Object>,
    effect: Option<Object>,
    objects: [Option<Rc<Object>>; MAX_OBJECTS],
    continued: Option<Continued>,
    dc: Option<Dc>,
    emf_objects: HashMap<u32, EmfObject>,
    emf_bytes: Rc<Cell<usize>>,
}
thread_local! {
    // Cloning the Rc before a dispatch keeps the TLS borrow short. A guest
    // callback can enumerate a second metafile or play the outer one again.
    static SESSIONS: RefCell<HashMap<usize,Rc<RefCell<Playback>>>> = RefCell::new(HashMap::new());
}
struct Restore {
    key: usize,
    entry: Arc<Mutex<GpGraphicsObj>>,
    original: state::GraphicsState,
    saved: Vec<(bool, state::GraphicsState)>,
}
impl Drop for Restore {
    fn drop(&mut self) {
        let session = SESSIONS.with(|map| map.borrow_mut().remove(&self.key));
        {
            let mut g = self.entry.lock().unwrap_or_else(|e| e.into_inner());
            g.state = std::mem::take(&mut self.original);
            g.saved = std::mem::take(&mut self.saved);
        }
        drop(session);
    }
}
pub(super) fn enumerate(
    graphics: Handle,
    metafile: Handle,
    source: GpRectF,
    dest: [GpPointF; 3],
    attrs: *const c_void,
    body: impl FnOnce() -> GpStatus,
) -> GpStatus {
    let Some(m) = metafile::get(metafile) else {
        return INVALID;
    };
    let dpi = [m.xres, m.yres];
    let logical = std::array::from_fn(|i| {
        if m.logical_dpi[i] > 0 {
            m.logical_dpi[i] as f32
        } else {
            dpi[i]
        }
    });
    run_session(graphics, metafile, source, dest, attrs, dpi, logical, body).unwrap_or_else(|e| e)
}
fn run_session(
    graphics: Handle,
    metafile: Handle,
    source: GpRectF,
    dest: [GpPointF; 3],
    attrs: *const c_void,
    dpi: [f32; 2],
    logical_dpi: [f32; 2],
    body: impl FnOnce() -> GpStatus,
) -> R<GpStatus> {
    let key = metafile as usize;
    require(key != 0)?;
    if SESSIONS.with(|map| map.borrow().contains_key(&key)) {
        return Err(STATUS_OBJECT_BUSY);
    }
    // Nested image objects can themselves be complete EMF programs.
    if SESSIONS.with(|map| map.borrow().len() >= 16) {
        return Err(OOM);
    }
    let entry = get_graphics(graphics).ok_or(INVALID)?;
    let attrs = if attrs.is_null() {
        None
    } else {
        Some(Object::create(Kind::Attributes, |out| unsafe {
            GdipCloneImageAttributes(attrs.cast_mut(), out)
        })?)
    };
    let base = mapping(source, dest)?;
    let area = Arc::new(destination(dest, &base)?);
    let (original, saved, base_clip, state) = {
        let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
        if g.dc.is_some() {
            return Err(STATUS_OBJECT_BUSY);
        }
        let base_clip = clipped(&area, &g.clip)?;
        let original = g.state.clone();
        let saved = std::mem::take(&mut g.saved);
        g.page_unit = UNIT_PIXEL;
        g.page_scale = 1.0;
        g.world_transform = base;
        g.clip = Some(base_clip.clone());
        (original, saved, base_clip, g.state.clone())
    };
    let _guard = Restore {
        key,
        entry: entry.clone(),
        original,
        saved,
    };
    let playback = Playback {
        graphics,
        entry,
        base,
        base_clip,
        clip: None,
        dpi,
        logical_dpi,
        transform: Transform::default(),
        stack: Vec::new(),
        attrs,
        effect: None,
        objects: std::array::from_fn(|_| None),
        continued: None,
        dc: Some(Dc::new(state, None)),
        emf_objects: HashMap::new(),
        emf_bytes: Rc::new(Cell::new(0)),
    };
    SESSIONS.with(|map| {
        map.borrow_mut()
            .insert(key, Rc::new(RefCell::new(playback)))
    });
    Ok(body())
}

pub(super) fn play(metafile: Handle, ty: u32, flags: u32, payload: &[u8]) -> GpStatus {
    let Some(session) = SESSIONS.with(|map| map.borrow().get(&(metafile as usize)).cloned()) else {
        return INVALID;
    };
    if payload.len() > MAX_RECORD {
        return OOM;
    }
    let Ok(mut p) = session.try_borrow_mut() else {
        return STATUS_OBJECT_BUSY;
    };
    p.record(ty, flags, Reader(payload))
        .map_or_else(|e| e, |_| STATUS_OK)
}

/// The record data excludes the EMR or EMF+ header. Copy before drawing,
/// because even the destination bitmap's live scan buffer can be passed in.
pub unsafe extern "win64" fn GdipPlayMetafileRecord(
    metafile: Handle,
    ty: u32,
    flags: u32,
    data_size: u32,
    data: *const u8,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if metafile.is_null() || !SESSIONS.with(|map| map.borrow().contains_key(&(metafile as usize))) {
        return INVALID;
    }
    let len = data_size as usize;
    if len > MAX_RECORD {
        return OOM;
    }
    if len == 0 {
        return play(metafile, ty, flags, &[]);
    }
    if !guest_buffer(data, len, false) {
        return INVALID;
    }
    let mut payload = match texture::zero_bytes(len) {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    std::ptr::copy_nonoverlapping(data, payload.as_mut_ptr(), len);
    play(metafile, ty, flags, &payload)
}

impl Reader<'_> {
    fn floats(&mut self, n: usize) -> R<Vec<f32>> {
        require(n <= self.0.len() / 4)?;
        let mut v = reserve(n)?;
        for _ in 0..n {
            v.push(self.float()?);
        }
        Ok(v)
    }

    fn utf16(&mut self, count: usize) -> R<Vec<u16>> {
        require(count <= self.0.len() / 2)?;
        let mut units = reserve(count)?;
        for _ in 0..count {
            units.push(self.i16()? as u16);
        }
        Ok(units)
    }
    fn font(mut self) -> R<Object> {
        self.version()?;
        let (size, unit, style) = (self.float()?, self.u32()?, self.i32()?);
        self.u32()?; // Reserved.
        let n = self.u32()? as usize;
        require(n > 0 && n <= 1024 && size > 0.0 && unit <= 6 && style & !15 == 0)?;
        let mut name = self.utf16(n)?;
        self.padded_end()?;
        name.push(0);
        let family = Object::create(Kind::Family, |out| unsafe {
            let status = GdipCreateFontFamilyFromName(name.as_ptr(), std::ptr::null_mut(), out);
            // Native playback substitutes sans serif for an unavailable face.
            if status == 14 {
                GdipGetGenericFontFamilySansSerif(out)
            } else {
                status
            }
        })?;
        Object::create(Kind::Font, |out| unsafe {
            fonts::gdip_create_font(family.h, size, style, unit, out)
        })
    }

    // [MS-EMFPLUS] 2.2.1.9. The two layout presets have different default
    // margins and tracking. Arbitrary tracking has no equivalent GDI+ setter.
    fn string_format(mut self) -> R<Object> {
        self.version()?;
        let (flags, lang, align, line) = (self.i32()?, self.u32()?, self.i32()?, self.i32()?);
        let (digit, digit_lang, first, hotkey) =
            (self.i32()?, self.u32()?, self.float()?, self.i32()?);
        let (leading, trailing, tracking) = (self.float()?, self.float()?, self.float()?);
        let (trim, nt, nr) = (self.i32()?, self.u32()? as usize, self.u32()? as usize);
        require(
            (0..=2).contains(&align)
                && (0..=2).contains(&line)
                && (0..=3).contains(&digit)
                && (0..=2).contains(&hotkey)
                && (0..=5).contains(&trim)
                && nt <= MAX_VERTICES
                && nr <= 32,
        )?;
        let tabs = self.floats(nt)?;
        let mut ranges = reserve(nr)?;
        for _ in 0..nr {
            ranges.push([self.i32()?, self.i32()?]);
        }
        self.end()?;
        let typographic = leading == 0.0 && trailing == 0.0 && tracking == 1.0;
        let regular = (leading - 1.0 / 6.0).abs() < 0.0001
            && (trailing - 1.0 / 6.0).abs() < 0.0001
            && (tracking - 1.03).abs() < 0.0001;
        if !typographic && !regular {
            return unsupported("custom string margins or tracking", tracking.to_bits());
        }
        unsafe {
            let format = Object::create(Kind::Format, |out| {
                text::create_format(flags, lang as u16, typographic, out)
            })?;
            let h = format.h;
            check(GdipSetStringFormatAlign(h, align))?;
            check(GdipSetStringFormatLineAlign(h, line))?;
            check(GdipSetStringFormatDigitSubstitution(
                h,
                digit_lang as u16,
                digit,
            ))?;
            check(GdipSetStringFormatHotkeyPrefix(h, hotkey))?;
            check(GdipSetStringFormatTrimming(h, trim))?;
            if nt > 0 {
                check(text::gdip_set_string_format_tab_stops(
                    h,
                    first,
                    nt as i32,
                    tabs.as_ptr(),
                ))?;
            }
            if nr > 0 {
                check(GdipSetStringFormatMeasurableCharacterRanges(
                    h,
                    nr as i32,
                    ranges.as_ptr(),
                ))?;
            }
            Ok(format)
        }
    }

    // [MS-EMFPLUS] 2.2.1.2. A pen embeds complete length-delimited cap
    // objects before its brush. Each custom path owns its vertex snapshot.
    fn custom_cap(mut self) -> R<Object> {
        self.version()?;
        let kind = self.u32()?;
        let style = |data: &mut Reader<'_>| -> R<(u32, u32, u32, f32)> {
            let (start, end, join) = (data.u32()?, data.u32()?, data.u32()?);
            require(start <= 3 && end <= 3 && join <= 3)?;
            // The stroke uses the parent pen's miter limit. Hotspots are
            // reserved fields in the serialized cap.
            let _miter = data.float()?;
            let scale = data.float()?;
            data.bytes(16)?;
            Ok((start, end, join, scale))
        };
        let (cap, (start, end, join, scale)) = match kind {
            0 => {
                let flags = self.u32()?;
                if !matches!(flags, 1 | 2) {
                    return unsupported("custom cap path combination", flags);
                }
                let (base, inset) = (self.u32()?, self.float()?);
                require(base <= 3)?;
                let stroke = style(&mut self)?;
                let len = self.u32()? as usize;
                let path = Reader(self.bytes(len)?).path()?;
                self.padded_end()?;
                let null = std::ptr::null_mut();
                let (fill, line) = if flags == 1 {
                    (path.h, null)
                } else {
                    (null, path.h)
                };
                let mut cap = Object::create(Kind::Cap, |out| unsafe {
                    gdip_create_custom_line_cap(fill, line, base, inset, out)
                })?;
                cap.cost = path.cost;
                (cap, stroke)
            }
            1 => {
                let (width, height, middle, fill) =
                    (self.float()?, self.float()?, self.float()?, self.i32()?);
                let stroke = style(&mut self)?;
                self.end()?;
                let cap = Object::create(Kind::Cap, |out| unsafe {
                    gdip_create_adjustable_arrow_cap(height, width, fill, out)
                })?;
                check(unsafe { gdip_set_adjustable_arrow_cap_middle_inset(cap.h, middle) })?;
                (cap, stroke)
            }
            _ => return unsupported("custom cap type", kind),
        };
        unsafe {
            check(GdipSetCustomLineCapStrokeCaps(cap.h, start, end))?;
            check(GdipSetCustomLineCapStrokeJoin(cap.h, join))?;
            check(gdip_set_custom_line_cap_width_scale(cap.h, scale))?;
        }
        Ok(cap)
    }

    fn embedded_cap(&mut self) -> R<Object> {
        let len = self.u32()? as usize;
        Reader(self.bytes(len)?).custom_cap()
    }

    fn path(mut self) -> R<Object> {
        self.version()?;
        let count = self.u32()? as usize;
        let flags = self.u32()?;
        if flags & !0x4800 != 0 {
            return unsupported("path encoding", flags);
        }
        let points = self.points(count, flags)?;
        // In a relative path each two-byte run carries a 6-bit length
        // and one point type. Stop at the logical point count, never at
        // the end of a padded object ([MS-EMFPLUS] 2.2.1.6, 2.2.2.32).
        let mut expanded;
        let types = if flags & 0x800 != 0 {
            expanded = reserve(count)?;
            while expanded.len() < count {
                let run = self.bytes(2)?;
                let n = usize::from(run[0] & 0x3f);
                require(run[0] & 0x40 != 0 && n != 0 && n <= count - expanded.len())?;
                require((run[0] & 0x80 != 0) == (run[1] & 15 == 3))?;
                expanded.resize(expanded.len() + n, run[1]);
            }
            expanded.as_slice()
        } else {
            self.bytes(count)?
        };
        self.padded_end()?;
        // A partial cubic is invalid. Do not let a malformed object replace
        // an existing path with an empty or truncated one.
        require(types[0] & 15 == 0)?;
        let mut cubic = 0;
        for &t in types {
            match t & 15 {
                0 | 1 => require(cubic == 0)?,
                3 => {
                    cubic = (cubic + 1) % 3;
                    require(cubic == 0 || t & 0x80 == 0)?;
                }
                _ => return Err(INVALID),
            }
        }
        require(cubic == 0 && (count == 1 || types[count - 1] & 15 != 0))?;
        let mut path = Object::create(Kind::Path, |out| unsafe {
            GdipCreatePath2(points.as_ptr(), types.as_ptr(), count as i32, 0, out)
        })?;
        path.cost = count * std::mem::size_of::<geometry::Vertex>();
        Ok(path)
    }

    fn region(self) -> R<Object> {
        // The API wrapper has Size and Checksum before the same serialized
        // EmfPlusRegion prefix expression. Reuse its flat, bounded parser.
        let mut bytes = texture::zero_bytes(8 + self.0.len())?;
        bytes[0..4].copy_from_slice(&(self.0.len() as u32).to_le_bytes());
        bytes[8..].copy_from_slice(self.0);
        Object::create(Kind::Region, |out| unsafe {
            GdipCreateRegionRgnData(bytes.as_ptr(), bytes.len() as i32, out)
        })
    }

    fn image(self) -> R<Object> {
        let mut r = Reader(self.0);
        r.version()?;
        match r.u32()? {
            1 => self.bitmap(),
            2 => {
                let (kind, n) = (r.u32()?, r.u32()? as usize);
                require((1..=5).contains(&kind) && n > 0)?;
                let data = r.bytes(n)?;
                r.padded_end()?;
                let mut bytes = texture::zero_bytes(data.len())?;
                bytes.copy_from_slice(data);
                let image =
                    Object::create(Kind::Image, |out| unsafe { metafile::load(bytes, out) })?;
                require(metafile::get(image.h).is_some_and(|m| m.kind == kind))?;
                Ok(image)
            }
            ty => unsupported("embedded image type", ty),
        }
    }

    fn bitmap(mut self) -> R<Object> {
        self.version()?;
        let image_type = self.u32()?;
        if image_type != 1 {
            return unsupported("embedded image type", image_type);
        }
        let (w, h, stride, format, encoding) = (
            self.u32()?,
            self.u32()?,
            self.i32()?,
            self.i32()?,
            self.u32()?,
        );
        if encoding == 1 {
            let mut encoded = texture::zero_bytes(self.0.len())?;
            encoded.copy_from_slice(self.0);
            let mut image =
                Object::create(Kind::Image, |out| unsafe { frames::load(encoded, out) })?;
            let entry = get_image(image.h).ok_or(INVALID)?;
            let src = entry.lock().unwrap_or_else(|e| e.into_inner());
            image.cost = src.width as usize * src.height as usize * 4 + self.0.len();
            return Ok(image);
        }
        if encoding != 0 {
            return unsupported("bitmap encoding", encoding);
        }
        require((1..=MAX_IMAGE_DIM).contains(&w) && (1..=MAX_IMAGE_DIM).contains(&h))?;
        let bpp = match pixel_format_bpp(format) {
            Some(bits) => bits,
            None => return unsupported("pixel format", format as u32),
        };
        let pitch = stride.unsigned_abs() as usize;
        require(pitch % 4 == 0 && pitch >= aligned_stride(w, bpp).ok_or(INVALID)?)?;
        let pal = if bpp <= 8 {
            let (flags, n) = (self.u32()?, self.u32()? as usize);
            require(n > 0 && n <= 1usize << bpp)?;
            let mut entries = reserve(n)?;
            for _ in 0..n {
                entries.push(self.u32()?);
            }
            Some(palette::Palette {
                flags,
                entries: Arc::new(entries),
            })
        } else {
            None
        };
        let len = pitch.checked_mul(h as usize).ok_or(INVALID)?;
        let data = self.bytes(len)?;
        self.end()?;
        let mut bytes = texture::zero_bytes(len)?;
        if stride > 0 {
            bytes.copy_from_slice(data);
        } else {
            for (dst, src) in bytes.chunks_exact_mut(pitch).zip(data.rchunks_exact(pitch)) {
                dst.copy_from_slice(src);
            }
        }
        let mut image = GpImageObj::new(
            w,
            h,
            format,
            IMAGE_FORMAT_MEMORY_BMP,
            PixelBacking::Owned {
                bytes,
                stride: pitch,
            },
        );
        if let Some(pal) = pal {
            image.palette = pal;
        }
        Ok(Object {
            kind: Kind::Image,
            h: insert_image(image) as Handle,
            cost: len,
        })
    }
}

impl Playback {
    fn attrs_handle(&self) -> Handle {
        self.attrs.as_ref().map_or(std::ptr::null_mut(), |a| a.h)
    }
    fn color(&self, argb: u32, kind: u32) -> R<u32> {
        Ok(attributes::effects(self.attrs_handle(), kind)?.map_or(argb, |e| e.apply(argb)))
    }
    fn brush(&self, mut r: Reader<'_>, adjust: u32) -> R<Object> {
        r.version()?;
        let effects = attributes::effects(self.attrs_handle(), adjust)?;
        let color = |argb| effects.as_ref().map_or(argb, |e| e.apply(argb));
        match r.u32()? {
            0 => {
                let c = color(r.u32()?);
                r.end()?;
                Object::solid(c)
            }
            1 => {
                let (style, fg, bg) = (r.u32()?, color(r.u32()?), color(r.u32()?));
                r.end()?;
                Object::create(Kind::Brush, |out| unsafe {
                    GdipCreateHatchBrush(style, fg, bg, out)
                })
            }
            2 => {
                let (flags, wrap) = (r.u32()?, r.u32()?);
                if flags & !0x102 != 0 {
                    return unsupported("texture flags", flags);
                }
                require(wrap <= 4)?;
                let matrix = if flags & 2 != 0 {
                    Some(r.matrix()?)
                } else {
                    None
                };
                let image = r.bitmap()?;
                let (w, h) = {
                    let bitmap = get_image(image.h).ok_or(INVALID)?;
                    let image = bitmap.lock().unwrap_or_else(|e| e.into_inner());
                    (image.width as i32, image.height as i32)
                };
                let mut texture = Object::create(Kind::Brush, |out| unsafe {
                    if self.attrs.is_some() {
                        GdipCreateTextureIAI(image.h, self.attrs_handle(), 0, 0, w, h, out)
                    } else {
                        GdipCreateTexture(image.h, wrap, out)
                    }
                })?;
                check(unsafe { GdipSetTextureWrapMode(texture.h, wrap) })?;
                if let Some(m) = matrix.filter(|_| flags & 0x100 == 0) {
                    with_matrix(m, |h| unsafe { GdipSetTextureTransform(texture.h, h) })?;
                }
                texture.cost = image.cost.max(w as usize * h as usize * 4);
                Ok(texture)
            }
            kind @ (3 | 4) => {
                // MS-EMFPLUS 2.2.2.29 and 2.2.2.30 share optional transform
                // and blend data with the linear gradient brush.
                let path = kind == 3;
                let (flags, wrap) = (r.u32()?, r.u32()?);
                let valid = if path { 0xcf } else { 0x8e };
                if flags & !valid != 0 {
                    return unsupported("gradient flags", flags);
                }
                require(flags & 12 != 12 && wrap <= 4)?;
                let gradient = if path {
                    let center_color = color(r.u32()?);
                    let center = GpPointF {
                        x: r.float()?,
                        y: r.float()?,
                    };
                    let n = r.u32()? as usize;
                    require(n > 0 && n <= r.0.len() / 4)?;
                    let mut surround = reserve(n)?;
                    for _ in 0..n {
                        surround.push(color(r.u32()?));
                    }
                    let size = r.u32()? as usize;
                    let brush = if flags & 1 != 0 {
                        let boundary = Reader(r.bytes(size)?).path()?;
                        Object::create(Kind::Brush, |out| unsafe {
                            GdipCreatePathGradientFromPath(boundary.h, out)
                        })?
                    } else {
                        let points = r.points(size, 0)?;
                        Object::create(Kind::Brush, |out| unsafe {
                            GdipCreatePathGradient(points.as_ptr(), size as i32, wrap, out)
                        })?
                    };
                    unsafe {
                        check(GdipSetPathGradientWrapMode(brush.h, wrap))?;
                        check(GdipSetPathGradientCenterColor(brush.h, center_color))?;
                        check(GdipSetPathGradientCenterPoint(brush.h, &center))?;
                        let mut count = n as i32;
                        check(GdipSetPathGradientSurroundColorsWithCount(
                            brush.h,
                            surround.as_ptr(),
                            &mut count,
                        ))?;
                    }
                    brush
                } else {
                    let rect = r.rect(0)?;
                    let (a, b) = (color(r.u32()?), color(r.u32()?));
                    r.bytes(8)?;
                    Object::create(Kind::Brush, |out| unsafe {
                        GdipCreateLineBrushFromRect(&rect, a, b, 0, wrap, out)
                    })?
                };
                let h = gradient.h;
                if flags & 2 != 0 {
                    with_matrix(r.matrix()?, |m| unsafe {
                        if path {
                            GdipSetPathGradientTransform(h, m)
                        } else {
                            GdipSetLineTransform(h, m)
                        }
                    })?;
                }
                if flags & 12 != 0 {
                    let count = r.u32()? as usize;
                    require(count >= 1 && count <= r.0.len() / 8)?;
                    let positions = r.floats(count)?;
                    if flags & 4 != 0 {
                        let mut colors = reserve(count)?;
                        for _ in 0..count {
                            colors.push(color(r.u32()?));
                        }
                        let set = if path {
                            GdipSetPathGradientPresetBlend
                        } else {
                            GdipSetLinePresetBlend
                        };
                        check(unsafe {
                            set(h, colors.as_ptr(), positions.as_ptr(), count as i32)
                        })?;
                    } else {
                        let factors = r.floats(count)?;
                        let set = if path {
                            GdipSetPathGradientBlend
                        } else {
                            GdipSetLineBlend
                        };
                        check(unsafe {
                            set(h, factors.as_ptr(), positions.as_ptr(), count as i32)
                        })?;
                    }
                }
                if flags & 0x40 != 0 {
                    require(r.u32()? == 2)?;
                    let (x, y) = (r.float()?, r.float()?);
                    require((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y))?;
                    check(unsafe { gradient::gdip_set_path_gradient_focus_scales(h, x, y) })?;
                }
                r.end()?;
                if flags & 0x80 != 0 {
                    let set = if path {
                        GdipSetPathGradientGammaCorrection
                    } else {
                        GdipSetLineGammaCorrection
                    };
                    check(unsafe { set(h, 1) })?;
                }
                Ok(gradient)
            }
            kind => unsupported("brush type", kind),
        }
    }
    fn pen(&self, mut r: Reader<'_>) -> R<Object> {
        r.version()?;
        require(r.u32()? == 0)?;
        let (flags, unit, width) = (r.u32()?, r.u32()?, r.float()?);
        require(unit <= 6 && width >= 0.0)?;
        if flags & !0x1fff != 0 {
            return unsupported("pen flags", flags);
        }
        let matrix = if flags & 1 != 0 {
            Some(r.matrix()?)
        } else {
            None
        };
        let mut args = [None; 10];
        for (n, arg) in args.iter_mut().enumerate().take(8).skip(1) {
            if flags & (1 << n) != 0 {
                *arg = Some(r.u32()?);
            }
        }
        let dashes = if flags & 0x100 != 0 {
            let n = r.u32()? as usize;
            Some(r.floats(n)?)
        } else {
            None
        };
        if flags & 0x200 != 0 {
            args[9] = Some(r.u32()?);
        }
        let compounds = if flags & 0x400 != 0 {
            let n = r.u32()? as usize;
            Some(r.floats(n)?)
        } else {
            None
        };
        let start_cap = if flags & 0x800 != 0 {
            Some(r.embedded_cap()?)
        } else {
            None
        };
        let end_cap = if flags & 0x1000 != 0 {
            Some(r.embedded_cap()?)
        } else {
            None
        };
        let brush = self.brush(r, 3)?;
        let mut pen = Object::create(Kind::Pen, |out| unsafe {
            gdip_create_pen2(brush.h, width, unit, out)
        })?;
        pen.cost = brush
            .cost
            .saturating_add(start_cap.as_ref().map_or(0, |v| v.cost))
            .saturating_add(end_cap.as_ref().map_or(0, |v| v.cost));
        let h = pen.h;
        if let Some(m) = matrix {
            with_matrix(m, |matrix| unsafe { GdipSetPenTransform(h, matrix) })?;
        }
        unsafe {
            if let Some(v) = args[1] {
                check(GdipSetPenStartCap(h, v))?;
            }
            if let Some(v) = args[2] {
                check(GdipSetPenEndCap(h, v))?;
            }
            if let Some(cap) = start_cap {
                check(GdipSetPenCustomStartCap(h, cap.h))?;
            }
            if let Some(cap) = end_cap {
                check(GdipSetPenCustomEndCap(h, cap.h))?;
            }
            if let Some(v) = args[3] {
                check(GdipSetPenLineJoin(h, v))?;
            }
            if let Some(v) = args[4] {
                let n = f32::from_bits(v);
                require(n.is_finite())?;
                check(gdip_set_pen_miter_limit(h, n))?;
            }
            if let Some(v) = args[5] {
                check(GdipSetPenDashStyle(h, v))?;
            }
            if let Some(v) = args[6] {
                check(GdipSetPenDashCap197819(h, v))?;
            }
            if let Some(v) = args[7] {
                let n = f32::from_bits(v);
                require(n.is_finite())?;
                check(gdip_set_pen_dash_offset(h, n))?;
            }
            if let Some(d) = dashes {
                check(GdipSetPenDashArray(h, d.as_ptr(), d.len() as i32))?;
            }
            if let Some(v) = args[9] {
                check(GdipSetPenMode(h, v))?;
            }
            if let Some(c) = compounds {
                check(GdipSetPenCompoundArray(h, c.as_ptr(), c.len() as i32))?;
            }
        }
        Ok(pen)
    }
    fn image_attributes(&self, mut r: Reader<'_>) -> R<Object> {
        r.version()?;
        r.u32()?;
        let (wrap, color, clamp) = (r.u32()?, r.u32()?, r.i32()?);
        r.u32()?;
        r.end()?;
        let attrs = Object::create(Kind::Attributes, |out| unsafe {
            if let Some(a) = &self.attrs {
                GdipCloneImageAttributes(a.h, out)
            } else {
                GdipCreateImageAttributes(out)
            }
        })?;
        check(unsafe { GdipSetImageAttributesWrapMode(attrs.h, wrap, color, clamp) })?;
        Ok(attrs)
    }
    // [MS-EMFPLUS] 2.3.5.1. Every non-final part contains a repeated
    // TotalObjectSize. Publish the new handle only after complete decoding.
    fn object(&mut self, flags: u32, mut r: Reader<'_>) -> R {
        let pending = self.continued.take();
        require(flags <= u16::MAX as u32 && (flags & 255) < MAX_OBJECTS as u32)?;
        let tag = flags & 0x7fff;
        if !(1..=9).contains(&(tag >> 8)) {
            return unsupported("object type", tag >> 8);
        }
        if flags & 0x8000 != 0 {
            let total = r.u32()? as usize;
            if total > MAX_OWNED_BYTES {
                return Err(OOM);
            }
            let mut part = pending.unwrap_or(Continued {
                flags: tag,
                total,
                bytes: Vec::new(),
            });
            require(
                part.flags == tag
                    && part.total == total
                    && !r.0.is_empty()
                    && r.0.len() < total - part.bytes.len(),
            )?;
            part.bytes.try_reserve(r.0.len()).map_err(|_| OOM)?;
            part.bytes.extend_from_slice(r.0);
            self.continued = Some(part);
            return Ok(());
        }
        if let Some(mut part) = pending {
            require(part.flags == tag)?;
            let remaining = part.total - part.bytes.len();
            let tail = r.bytes(remaining)?;
            r.padded_end()?;
            part.bytes.try_reserve_exact(remaining).map_err(|_| OOM)?;
            part.bytes.extend_from_slice(tail);
            self.complete_object(tag, Reader(&part.bytes))
        } else {
            self.complete_object(tag, r)
        }
    }
    fn complete_object(&mut self, flags: u32, r: Reader<'_>) -> R {
        let index = (flags & 255) as usize;
        let size = r.0.len();
        let mut object = match flags >> 8 {
            1 => self.brush(r, 2)?,
            2 => self.pen(r)?,
            3 => r.path()?,
            4 => r.region()?,
            5 => r.image()?,
            6 => r.font()?,
            7 => r.string_format()?,
            8 => self.image_attributes(r)?,
            9 => r.custom_cap()?,
            n => return unsupported("object type", n),
        };
        object.cost = object.cost.max(size);
        let current: usize = self
            .objects
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .filter_map(|(_, o)| o.as_ref().map(|v| v.cost))
            .sum();
        if current.saturating_add(object.cost) > MAX_OWNED_BYTES {
            return Err(OOM);
        }
        self.objects[index] = Some(Rc::new(object));
        Ok(())
    }
    fn lookup(&self, id: u32, kind: Kind) -> R<Rc<Object>> {
        self.objects
            .get(id as usize)
            .and_then(Option::as_ref)
            .filter(|o| o.kind == kind)
            .cloned()
            .ok_or(INVALID)
    }
    fn fill(&self, flags: u32, value: u32) -> R<Rc<Object>> {
        if flags & 0x8000 != 0 {
            Object::solid(self.color(value, 2)?).map(Rc::new)
        } else {
            self.lookup(value, Kind::Brush)
        }
    }
}

impl Playback {
    fn state(&self) -> state::GraphicsState {
        self.entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone()
    }
    fn set_state(&self, state: state::GraphicsState) {
        self.entry.lock().unwrap_or_else(|e| e.into_inner()).state = state;
    }
    fn apply_transform(&mut self, transform: Transform) -> R {
        let [sx, sy] = transform.scale;
        let scaled = matrix_multiply(&transform.world, &[sx, 0.0, 0.0, sy, 0.0, 0.0]);
        let device = matrix_multiply(&scaled, &self.base);
        require(device.iter().all(|v| v.is_finite()))?;
        self.entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .world_transform = device;
        self.transform = transform;
        Ok(())
    }
    fn transform(&mut self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let order = (flags >> 13) & 1;
        let mut t = self.transform.clone();
        match ty {
            0x402a => t.world = r.matrix()?,
            0x402b => t.world = MATRIX_IDENTITY,
            0x402c => check(matrix_apply_order(&mut t.world, &r.matrix()?, order))?,
            0x402d => check(matrix_translate_arr(
                &mut t.world,
                r.float()?,
                r.float()?,
                order,
            ))?,
            0x402e => check(matrix_scale_arr(
                &mut t.world,
                r.float()?,
                r.float()?,
                order,
            ))?,
            0x402f => check(matrix_rotate_arr(&mut t.world, r.float()?, order))?,
            0x4030 => {
                let unit = flags & 255;
                let scale = r.float()?;
                require((1..=6).contains(&unit) && scale > 0.0)?;
                t.scale = if unit == 1 {
                    [1.0; 2]
                } else {
                    self.logical_dpi
                        .map(|dpi| state::unit_factor(unit, dpi) * scale)
                };
            }
            _ => return Err(INVALID),
        }
        r.end()?;
        self.apply_transform(t)
    }

    fn container(&mut self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let container = ty >= 0x4027;
        let transform = if ty == 0x4027 {
            let unit = flags & 255;
            require(unit <= 6)?;
            let dest = r.rect(0)?;
            let mut src = r.rect(0)?;
            let [x, y] = self.dpi.map(|v| state::unit_factor(unit, v));
            src.x *= x;
            src.width *= x;
            src.y *= y;
            src.height *= y;
            let mut t = self.transform.clone();
            t.world = matrix_multiply(&mapping(src, rect_points(dest))?, &t.world);
            Some(t)
        } else {
            None
        };
        let index = r.u32()?;
        r.end()?;
        if ty == 0x4026 || ty == 0x4029 {
            // Wine consumes all newer entries, ignoring unknown indices.
            if let Some(i) = self
                .stack
                .iter()
                .rposition(|s| s.index == index && s.container == container)
            {
                self.stack.truncate(i + 1);
                let saved = self.stack.pop().unwrap();
                self.clip = saved.clip;
                self.transform = saved.transform;
                self.set_state(saved.state);
            }
        } else {
            if self.stack.len() >= MAX_STACK {
                return Err(OOM);
            }
            self.stack.try_reserve(1).map_err(|_| OOM)?;
            let saved = Saved {
                index,
                container,
                transform: self.transform.clone(),
                clip: self.clip.clone(),
                state: self.state(),
            };
            if let Some(t) = transform {
                self.apply_transform(t)?;
            }
            self.stack.push(saved);
        }
        Ok(())
    }

    // Combine against the metafile's private clip before intersecting with
    // the immutable destination. Replace, Union, Offset and Reset can never
    // remove the caller's original clipping constraint.
    fn change_clip(&mut self, edit: impl FnOnce(Handle) -> GpStatus) -> R {
        let current = {
            let mut g = self.entry.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut g.clip, self.clip.clone())
        };
        let status = edit(self.graphics);
        let mut g = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        let raw = std::mem::replace(&mut g.clip, current);
        check(status)?;
        g.clip = Some(clipped(&self.base_clip, &raw)?);
        self.clip = raw;
        Ok(())
    }
    fn clip_rect(&mut self, rect: GpRectF, mode: u32) -> R {
        self.change_clip(|g| unsafe {
            region::gdip_set_clip_rect(g, rect.x, rect.y, rect.width, rect.height, mode)
        })
    }
    fn clip(&mut self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let mode = (flags >> 8) & 15;
        require(mode <= 5)?;
        match ty {
            0x4031 => {
                r.end()?;
                self.change_clip(|g| unsafe { GdipResetClip(g) })
            }
            0x4032 => {
                let rect = r.rect(0)?;
                r.end()?;
                self.clip_rect(rect, mode)
            }
            0x4033 => {
                r.end()?;
                let path = self.lookup(flags & 255, Kind::Path)?;
                self.change_clip(|g| unsafe { GdipSetClipPath(g, path.h, mode) })
            }
            0x4034 => {
                r.end()?;
                let region = self.lookup(flags & 255, Kind::Region)?;
                self.change_clip(|g| unsafe { GdipSetClipRegion(g, region.h, mode) })
            }
            0x4035 => {
                let (x, y) = (r.float()?, r.float()?);
                r.end()?;
                self.change_clip(|g| unsafe { region::gdip_translate_clip(g, x, y) })
            }
            _ => Err(INVALID),
        }
    }

    fn modes(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let mode = flags & 255;
        // Three signed enums also accept Invalid (-1). The recorder stores
        // this sentinel in all 16 bits, unlike ordinary unsigned byte fields.
        let signed_mode = |shift| {
            if flags == 0xffff {
                -1
            } else {
                ((flags >> shift) & 255u32) as i32
            }
        };
        let g = self.graphics;
        if ty == 0x401d {
            let (x, y) = (r.i32()?, r.i32()?);
            r.end()?;
            return check(unsafe { GdipSetRenderingOrigin(g, x, y) });
        }
        r.end()?;
        check(unsafe {
            match ty {
                0x401e => GdipSetSmoothingMode(g, signed_mode(1)),
                0x401f => GdipSetTextRenderingHint(g, mode),
                0x4020 => GdipSetTextContrast(g, flags & 0xfff),
                0x4021 => GdipSetInterpolationMode(g, mode as i32),
                0x4022 => GdipSetPixelOffsetMode(g, signed_mode(0)),
                0x4023 => GdipSetCompositingMode(g, mode),
                0x4024 => GdipSetCompositingQuality(g, signed_mode(0)),
                _ => return Err(INVALID),
            }
        })
    }

    fn draw_rects(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let fill = ty == 0x400a;
        let paint = if fill {
            self.fill(flags, r.u32()?)?
        } else {
            self.lookup(flags & 255, Kind::Pen)?
        };
        let n = r.u32()? as usize;
        let stride = if flags & 0x4000 != 0 { 8 } else { 16 };
        require(n > 0 && n <= r.0.len() / stride)?;
        let mut rects = reserve(n)?;
        for _ in 0..n {
            rects.push(r.rect(flags)?);
        }
        r.end()?;
        check(unsafe {
            if fill {
                GdipFillRectangles(self.graphics, paint.h, rects.as_ptr(), n as i32)
            } else {
                GdipDrawRectangles(self.graphics, paint.h, rects.as_ptr(), n as i32)
            }
        })
    }
    fn draw_round(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let paint = if matches!(ty, 0x400e | 0x4010) {
            self.fill(flags, r.u32()?)?
        } else {
            self.lookup(flags & 255, Kind::Pen)?
        };
        let (start, sweep) = if ty >= 0x4010 {
            (r.float()?, r.float()?)
        } else {
            (0.0, 0.0)
        };
        let GpRectF {
            x,
            y,
            width: w,
            height: h,
        } = r.rect(flags)?;
        r.end()?;
        let (g, p) = (self.graphics, paint.h);
        check(unsafe {
            match ty {
                0x400e => gdip_fill_ellipse(g, p, x, y, w, h),
                0x400f => gdip_draw_ellipse(g, p, x, y, w, h),
                0x4010 => gdip_fill_pie(g, p, x, y, w, h, start, sweep),
                0x4011 => gdip_draw_pie(g, p, x, y, w, h, start, sweep),
                0x4012 => gdip_draw_arc(g, p, x, y, w, h, start, sweep),
                _ => return Err(INVALID),
            }
        })
    }
    fn draw_path(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let value = r.u32()?;
        r.end()?;
        let id = flags & 255;
        let g = self.graphics;
        check(unsafe {
            match ty {
                0x4013 => GdipFillRegion(
                    g,
                    self.fill(flags, value)?.h,
                    self.lookup(id, Kind::Region)?.h,
                ),
                0x4014 => GdipFillPath(
                    g,
                    self.fill(flags, value)?.h,
                    self.lookup(id, Kind::Path)?.h,
                ),
                0x4015 => GdipDrawPath(
                    g,
                    self.lookup(value, Kind::Pen)?.h,
                    self.lookup(id, Kind::Path)?.h,
                ),
                _ => return Err(INVALID),
            }
        })
    }
    fn draw_points(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let paint = if matches!(ty, 0x400c | 0x4016) {
            self.fill(flags, r.u32()?)?
        } else {
            self.lookup(flags & 255, Kind::Pen)?
        };
        let tension = if matches!(ty, 0x4016..=0x4018) {
            r.float()?
        } else {
            0.0
        };
        let (offset, segments) = if ty == 0x4018 {
            (r.i32()?, r.i32()?)
        } else {
            (0, 0)
        };
        let n = r.u32()? as usize;
        let points = r.points(n, flags)?;
        r.padded_end()?;
        let (g, p, pts, n) = (self.graphics, paint.h, points.as_ptr(), n as i32);
        let mode = (flags >> 9) & 1;
        check(unsafe {
            match ty {
                0x400c => GdipFillPolygon(g, p, pts, n, mode),
                0x400d if flags & 0x2000 != 0 => GdipDrawPolygon(g, p, pts, n),
                0x400d => GdipDrawLines(g, p, pts, n),
                0x4016 => gdip_fill_closed_curve2(g, p, pts, n, tension, mode),
                0x4017 => gdip_draw_closed_curve2(g, p, pts, n, tension),
                0x4018 => {
                    require(
                        offset >= 0
                            && segments > 0
                            && offset.checked_add(segments).is_some_and(|end| end < n),
                    )?;
                    gdip_draw_curve3(g, p, pts, n, offset, segments, tension)
                }
                0x4019 => GdipDrawBeziers(g, p, pts, n),
                _ => return Err(INVALID),
            }
        })
    }
    // [MS-EMFPLUS] 2.3.5.2: the effect is separate from the indexed object
    // table. A malformed replacement must leave the active effect intact.
    fn serialized_effect(&mut self, mut r: Reader<'_>) -> R {
        const RED_EYE: [u8; 16] = guid_le(
            0x74d29d05,
            0x69a4,
            0x4266,
            [0x95, 0x49, 0x3c, 0xc5, 0x28, 0x36, 0xb6, 0x32],
        );
        let guid: [u8; 16] = r.bytes(16)?.try_into().unwrap();
        let size = r.u32()?;
        require(size as usize == r.0.len() && size % 4 == 0)?;
        let effect = Object::create(Kind::Effect, |out| unsafe { GdipCreateEffect(&guid, out) })
            .map_err(|status| if status == 7 { INVALID } else { status })?;
        if guid == RED_EYE {
            // RectL entries are inline on the wire. Build the pointer-bearing
            // Win64 parameter structure locally; never treat file data as a
            // pointer, including a payload that happens to be 16 bytes long.
            #[repr(C)]
            struct RedEye {
                count: u32,
                padding: u32,
                areas: *const u8,
            }
            let count = r.u32()?;
            require(count as usize <= MAX_VERTICES && r.0.len() == count as usize * 16)?;
            let value = RedEye {
                count,
                padding: 0,
                areas: r.0.as_ptr(),
            };
            check(unsafe {
                GdipSetEffectParameters(
                    effect.h,
                    (&value as *const RedEye).cast(),
                    std::mem::size_of::<RedEye>() as u32,
                )
            })?;
        } else {
            // Remaining effect parameter blocks contain only fixed-width
            // scalars or byte lookup tables, in the native little-endian order.
            let mut expected = 0;
            check(unsafe { GdipGetEffectParameterSize(effect.h, &mut expected) })?;
            require(size == expected)?;
            let floats = match u32::from_le_bytes(guid[..4].try_into().unwrap()) {
                0x633c_80a4 => 1,  // Blur
                0x63cb_f3ee => 2,  // Sharpen
                0x718f_2615 => 25, // ColorMatrix
                _ => 0,
            };
            let mut values = Reader(r.0);
            for _ in 0..floats {
                values.float()?;
            }
            check(unsafe { GdipSetEffectParameters(effect.h, r.0.as_ptr().cast(), size) })?;
        }
        self.effect = Some(effect);
        Ok(())
    }

    fn draw_image(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let image = self.lookup(flags & 255, Kind::Image)?;
        let (id, unit, src) = (r.u32()?, r.u32()?, r.rect(0)?);
        let attrs = if id == u32::MAX {
            self.attrs_handle()
        } else {
            self.lookup(id, Kind::Attributes)?.h
        };
        let points = if ty == 0x401a {
            rect_points(r.rect(flags)?)
        } else {
            require(r.u32()? == 3)?;
            let pts = r.points(3, flags)?;
            [pts[0], pts[1], pts[2]]
        };
        r.padded_end()?;
        if ty == 0x401b && flags & 0x2000 != 0 {
            let effect = self.effect.as_ref().ok_or(INVALID)?;
            let transform = mapping(src, points)?;
            return with_matrix(transform, |matrix| unsafe {
                GdipDrawImageFX(self.graphics, image.h, &src, matrix, effect.h, attrs, unit)
            });
        }
        check(image_ops::draw(
            self.graphics,
            image.h,
            points,
            src,
            unit,
            attrs,
        ))
    }

    // [MS-EMFPLUS] 2.3.4.14, and Wine's DrawDriverString handling.
    // Driver anchors directly follow UTF-16 glyphs. An odd glyph count
    // leaves both anchors and the optional matrix two bytes off alignment.
    fn draw_text(&self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        let font = self.lookup(flags & 255, Kind::Font)?;
        let value = r.u32()?;
        let brush = if flags & 0x8000 != 0 {
            Rc::new(Object::solid(self.color(value, 4)?)?)
        } else {
            self.lookup(value, Kind::Brush)?
        };
        if ty == 0x401c {
            let (id, n) = (r.u32()?, r.u32()? as usize);
            require(n > 0)?;
            let format = if id == u32::MAX {
                std::ptr::null_mut()
            } else {
                self.lookup(id, Kind::Format)?.h
            };
            let layout = r.rect(0)?;
            let units = r.utf16(n)?;
            r.padded_end()?;
            return check(unsafe {
                GdipDrawString(
                    self.graphics,
                    units.as_ptr(),
                    n as i32,
                    font.h,
                    &layout,
                    format,
                    brush.h,
                )
            });
        }
        let (options, has_matrix, n) = (r.i32()?, r.u32()?, r.u32()? as usize);
        require(n > 0 && n <= r.0.len() / 10 && options & !15 == 0 && has_matrix <= 1)?;
        let glyphs = r.utf16(n)?;
        let points = r.points(n, 0)?;
        let matrix = if has_matrix != 0 {
            Some(r.matrix()?)
        } else {
            None
        };
        r.padded_end()?;
        let draw = |m| unsafe {
            GdipDrawDriverString(
                self.graphics,
                glyphs.as_ptr(),
                n as i32,
                font.h,
                brush.h,
                points.as_ptr(),
                options,
                m,
            )
        };
        if let Some(m) = matrix {
            with_matrix(m, draw)
        } else {
            check(draw(std::ptr::null_mut()))
        }
    }

    fn comment(&self, data: &[u8]) -> R {
        if data.is_empty() {
            return Ok(());
        }
        let recording = matches!(
            &self.entry.lock().unwrap_or_else(|e| e.into_inner()).target,
            GraphicsTarget::Recording(_)
        );
        // Never retain the graphics lock while re-entering the recorder.
        if recording {
            check(unsafe {
                recording::GdipComment(self.graphics, data.len() as u32, data.as_ptr())
            })?;
        }
        Ok(())
    }

    fn record(&mut self, ty: u32, flags: u32, mut r: Reader<'_>) -> R {
        // An application may dispose of the original graphics in a callback.
        // The restoration guard still owns its Arc, not a live public handle.
        require(get_graphics(self.graphics).is_some_and(|g| Arc::ptr_eq(&g, &self.entry)))?;
        if self
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dc
            .is_some()
        {
            return Err(STATUS_OBJECT_BUSY);
        }
        if (1..=0x7a).contains(&ty) {
            // Dual recordings contain a second rendition in ordinary EMR
            // records. A Plus player interprets those only inside GetDC.
            let Some(mut dc) = self.dc.take() else {
                return Ok(());
            };
            // A DC inherits the current Plus clip as its initial meta
            // region. Only EMR_SETMETARGN may tighten that private limit.
            let outer = self.base_clip.clone();
            if let Some(meta) = dc.state.meta_clip.clone() {
                self.base_clip = meta;
            }
            let result = dc.play(self, ty, r);
            self.base_clip = outer;
            self.dc = Some(dc);
            return result;
        }
        if ty != 0x4008 && self.continued.take().is_some() {
            return Err(INVALID);
        }
        if let Some(dc) = self.dc.take() {
            self.clip = dc.original_clip;
            self.set_state(dc.original);
        }
        match ty {
            0x4001 => {
                // Header
                r.version()?;
                r.u32()?;
                let (x, y) = (r.i32()?, r.i32()?);
                r.end()?;
                if x > 0 && y > 0 {
                    self.logical_dpi = [x as f32, y as f32];
                }
                Ok(())
            }
            0x4002 => r.end(),
            0x4003 => self.comment(r.0),
            0x4004 => {
                r.end()?;
                self.dc = Some(Dc::new(self.state(), self.clip.take()));
                Ok(())
            }
            0x4008 => self.object(flags, r),
            0x4009 => {
                let color = self.color(r.u32()?, 2)?;
                r.end()?;
                check(unsafe { GdipGraphicsClear(self.graphics, color) })
            }
            0x400a..=0x400b => self.draw_rects(ty, flags, r),
            0x400c | 0x400d | 0x4016..=0x4019 => self.draw_points(ty, flags, r),
            0x400e..=0x4012 => self.draw_round(ty, flags, r),
            0x4013..=0x4015 => self.draw_path(ty, flags, r),
            0x401a..=0x401b => self.draw_image(ty, flags, r),
            0x401c | 0x4036 => self.draw_text(ty, flags, r),
            0x401d..=0x4024 => self.modes(ty, flags, r),
            0x4025..=0x4029 => self.container(ty, flags, r),
            0x402a..=0x4030 => self.transform(ty, flags, r),
            0x4031..=0x4035 => self.clip(ty, flags, r),
            0x4038 => self.serialized_effect(r),
            _ => unsupported("record type", ty),
        }
    }
}

// Plain EMR records have their own object handles, selected resources,
// mapping mode, current position, path and save stack. Their COLORREF byte
// order and inclusive shape bounds differ from the Plus records above.
#[derive(Clone)]
struct EmfPen {
    style: u32,
    width: f32,
    brush: EmfBrush,
    pattern: Rc<Vec<f32>>,
}
#[derive(Clone)]
enum EmfBrush {
    Null,
    Solid(u32),
    Hatch(u32, u32),
    Pattern(Rc<EmfPattern>),
}
#[derive(Clone)]
enum EmfObject {
    Pen(EmfPen),
    Brush(EmfBrush),
    Font(EmfFont),
    Palette(Rc<EmfPalette>),
}

// A selected object may outlive its handle in the table, including via a
// saved DC. Keep its allocation charged until the last such reference drops.
struct EmfAllocation {
    total: Rc<Cell<usize>>,
    size: Cell<usize>,
}
impl EmfAllocation {
    fn new(p: &Playback, size: usize) -> R<Self> {
        let allocation = Self {
            total: p.emf_bytes.clone(),
            size: Cell::new(0),
        };
        allocation.grow(size)?;
        Ok(allocation)
    }
    fn grow(&self, size: usize) -> R {
        let extra = size.saturating_sub(self.size.get());
        let total = self.total.get().checked_add(extra).ok_or(OOM)?;
        if total > MAX_OWNED_BYTES {
            return Err(OOM);
        }
        self.total.set(total);
        self.size.set(size.max(self.size.get()));
        Ok(())
    }
}
impl Drop for EmfAllocation {
    fn drop(&mut self) {
        self.total
            .set(self.total.get().saturating_sub(self.size.get()));
    }
}

struct EmfPalette {
    handle: usize,
    memory: EmfAllocation,
}
impl Drop for EmfPalette {
    fn drop(&mut self) {
        unsafe {
            gdi32::DeleteObject(self.handle);
        }
    }
}

// ExtTextOutA accepts deltas per encoded byte. A DBCS character consumes
// both its lead and trail deltas, including both vertical ETO_PDY values.
// Include the terminal point for alignment and TA_UPDATECP.
fn explicit_positions(
    bytes: &[u8],
    count: usize,
    codepage: Option<u32>,
    text: &[u8],
    pdy: bool,
) -> R<Vec<GpPointF>> {
    let mut positions = Vec::new();
    require(count <= MAX_VERTICES)?;
    positions.try_reserve_exact(count + 1).map_err(|_| OOM)?;
    let mut delta = Reader(bytes);
    let mut point = GpPointF::default();
    let mut index = 0;
    while index < count {
        let mut len = 1;
        if let Some(cp) = codepage {
            let b = *text.get(index).ok_or(INVALID)?;
            if unsafe { crate::kernel32::string::IsDBCSLeadByteEx(cp, b) } != 0 {
                len = 2;
            }
        }
        require(index + len <= count)?;
        positions.push(point);
        for _ in 0..len {
            point.x += delta.i32()? as f32;
            if pdy {
                // ETO_PDY measures positive vertical advance upwards.
                point.y -= delta.i32()? as f32;
            }
        }
        index += len;
    }
    delta.end()?;
    positions.push(point);
    Ok(positions)
}

// The EmrText arrays in POLYTEXTOUT use offsets relative to the
// enclosing record. Validate every range before rendering the first run.
// SMALLTEXTOUT has one inline string and can use low-byte UTF-16.
struct EmrText<'a> {
    advanced: bool,
    reference: GpPointF,
    rect: GpRectF,
    options: u32,
    n: usize,
    text: &'a [u8],
    advances: Option<&'a [u8]>,
}
impl<'a> EmrText<'a> {
    const OPAQUE: u32 = 0x2;
    const CLIPPED: u32 = 0x4;
    const GLYPHS: u32 = 0x10;
    const NO_RECT: u32 = 0x100;
    const SMALL: u32 = 0x200;
    const IGNORE_LANGUAGE: u32 = 0x1000;
    const PDY: u32 = 0x2000;

    fn parse(ty: u32, mut r: Reader<'a>) -> R<Vec<Self>> {
        let small = ty == 108;
        let payload = r.0;
        let metrics = |r: &mut Reader<'a>| -> R<bool> {
            let mode = r.u32()?;
            require(matches!(mode, 1 | 2))?;
            // Page-unit to .01mm scales describe the original device.
            // Our destination already supplies the logical-to-device map.
            r.float()?;
            r.float()?;
            Ok(mode == 2)
        };
        let advanced = if small {
            false
        } else {
            r.bytes(16)?;
            metrics(&mut r)?
        };
        let count = if matches!(ty, 96 | 97) {
            r.u32()? as usize
        } else {
            1
        };
        require(count != 0 && count <= r.0.len() / 16)?;
        if count > 1 << 16 {
            return Err(OOM);
        }
        let mut runs = reserve(count)?;
        let mut first_data = payload.len();
        let mut total = 0;
        for _ in 0..count {
            let reference = r.point(false)?;
            let n = r.u32()? as usize;
            total += n;
            if total > MAX_VERTICES {
                return Err(OOM);
            }
            let offset = if small { 0 } else { r.u32()? };
            let options = r.u32()?;
            let advanced = if small { metrics(&mut r)? } else { advanced };
            let valid = Self::OPAQUE
                | Self::CLIPPED
                | Self::GLYPHS
                | Self::NO_RECT
                | Self::SMALL
                | Self::IGNORE_LANGUAGE
                | Self::PDY;
            if options & !valid != 0 {
                return unsupported("EMR text flags", options);
            }
            require(options & Self::SMALL == 0 || options & Self::GLYPHS == 0)?;
            let rect = if options & Self::NO_RECT != 0 {
                require(options & (Self::CLIPPED | Self::OPAQUE) == 0)?;
                GpRectF::default()
            } else {
                r.bounds(false)?
            };
            let dx = if small { 0 } else { r.u32()? };
            let mut span = |offset: u32, len: usize| -> R<&'a [u8]> {
                if len == 0 {
                    return Ok(&[]);
                }
                let start = (offset as usize).checked_sub(8).ok_or(INVALID)?;
                first_data = first_data.min(start);
                payload
                    .get(start..start.checked_add(len).ok_or(INVALID)?)
                    .ok_or(INVALID)
            };
            let wide = options & Self::SMALL == 0
                && (matches!(ty, 84 | 97 | 108) || options & Self::GLYPHS != 0);
            let len = if wide { 2 * n } else { n };
            let text = if small {
                r.bytes(len)?
            } else {
                span(offset, len)?
            };
            let advances = if dx == 0 {
                None
            } else {
                Some(span(dx, n * if options & Self::PDY != 0 { 8 } else { 4 })?)
            };
            runs.push(Self {
                advanced,
                reference,
                rect,
                options,
                n,
                text,
                advances,
            });
        }
        if small {
            r.padded_end()?;
        } else {
            require(first_data >= payload.len() - r.0.len())?;
        }
        Ok(runs)
    }
}

#[derive(Clone)]
struct EmfFont {
    font: Rc<Object>,
    angle: f32,
    orientation: f32,
    scale: f32,
    charset: u8,
}
impl EmfFont {
    // lfWidth is a requested *average* character width. Measure the
    // unscaled face using the same mapper rather than treating this as
    // a fixed advance for every glyph.
    fn width_scale(dc: usize, bytes: &[u8], width: u32) -> R<f32> {
        let mut lf = [0; 92];
        lf.copy_from_slice(bytes.get(..92).ok_or(INVALID)?);
        lf[4..16].fill(0);
        unsafe {
            let font = GdiObject(gdi32::CreateFontIndirectW(lf.as_ptr()));
            if font.0 == 0 {
                return Err(STATUS_GENERIC_ERROR);
            }
            let old = gdi32::SelectObject(dc, font.0);
            require(old != 0)?;
            let mut tm = gdi32::TEXTMETRICW::default();
            let ok = gdi32::GetTextMetricsW(dc, &mut tm);
            gdi32::SelectObject(dc, old);
            if ok == 0 || tm.tmAveCharWidth <= 0 {
                return Err(STATUS_GENERIC_ERROR);
            }
            Ok(width as f32 / tm.tmAveCharWidth as f32)
        }
    }

    fn from_dc(stock: Option<u32>, lf: Option<&[u8]>, mapper_flags: u32) -> R<Self> {
        let mut angle = 0.0;
        let mut orientation = 0.0;
        let mut requested = 0;
        let mut scale = 1.0;
        let mut charset = 1;
        if let Some(bytes) = lf {
            require(bytes.len() >= 92)?;
            let mut data = Reader(bytes);
            let (height, width, escapement, glyph_angle) =
                (data.i32()?, data.i32()?, data.i32()?, data.i32()?);
            require(
                height.unsigned_abs() <= MAX_IMAGE_DIM && width.unsigned_abs() <= MAX_IMAGE_DIM,
            )?;
            if height != 0 {
                requested = width.unsigned_abs();
            }
            angle = -((escapement % 3600) as f32) / 10.0;
            orientation = -((glyph_angle % 3600) as f32) / 10.0;
            charset = bytes[23];
        }
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            if dc == 0 {
                return Err(OOM);
            }
            let font = Object::create(Kind::Font, |out| {
                if gdi32::SetMapperFlags(dc, mapper_flags) == u32::MAX {
                    return STATUS_GENERIC_ERROR;
                }
                if let Some(bytes) = lf {
                    if requested != 0 {
                        scale = match Self::width_scale(dc, bytes, requested) {
                            Ok(factor) => factor,
                            Err(status) => return status,
                        };
                    }
                    GdipCreateFontFromLogfontW(dc, bytes.as_ptr(), out)
                } else {
                    if let Some(index) = stock {
                        let h = gdi32::GetStockObject(index as i32);
                        if h == 0 || gdi32::SelectObject(dc, h) == 0 {
                            return INVALID;
                        }
                    }
                    GdipCreateFontFromDC(dc, out)
                }
            });
            gdi32::DeleteDC(dc);
            Ok(Self {
                font: Rc::new(font?),
                angle,
                orientation,
                scale,
                charset,
            })
        }
    }
    fn ansi(&self, bytes: &[u8]) -> R<(Vec<u16>, u32)> {
        unsafe {
            let cp = match self.charset {
                1 => crate::kernel32::string::GetACP(),
                255 => crate::kernel32::string::GetOEMCP(),
                charset => {
                    let mut info = [0u32; 8];
                    if gdi32::TranslateCharsetInfo(
                        charset as usize as *const u32,
                        info.as_mut_ptr(),
                        1,
                    ) == 0
                    {
                        return unsupported("EMR character set", charset as u32);
                    }
                    info[1]
                }
            };
            let chars = crate::kernel32::string::mb_to_wide(cp, 0, bytes).map_err(|_| INVALID)?;
            Ok((chars, cp))
        }
    }
}
fn argb(color: u32) -> u32 {
    0xff00_0000 | ((color & 255) << 16) | (color & 0xff00) | ((color >> 16) & 255)
}
impl EmfPen {
    fn stock(color: u32) -> Self {
        Self {
            style: 0,
            width: 0.0,
            brush: EmfBrush::Solid(color),
            pattern: Rc::new(Vec::new()),
        }
    }
    fn create(&self, p: &Playback, dc: &DcState) -> R<Option<Object>> {
        let style = self.style & 15;
        if style == 5 {
            return Ok(None);
        }
        let (width, unit) = if self.width == 0.0 {
            (1.0, UNIT_PIXEL)
        } else {
            (self.width, 0)
        };
        let brush = self.brush.create_for(p, dc, 3)?.ok_or(INVALID)?;
        let pen = Object::create(Kind::Pen, |out| unsafe {
            gdip_create_pen2(brush.h, width, unit, out)
        })?;
        let h = pen.h;
        unsafe {
            match style {
                0..=4 => check(GdipSetPenDashStyle(h, style))?,
                6 => check(GdipSetPenMode(h, 1))?,
                7 => {
                    require(!self.pattern.is_empty())?;
                    check(GdipSetPenDashArray(
                        h,
                        self.pattern.as_ptr(),
                        self.pattern.len() as i32,
                    ))?;
                }
                8 => check(GdipSetPenDashArray(h, [1.0, 1.0].as_ptr(), 2))?,
                _ => return unsupported("EMR pen style", style),
            }
            let cap = match self.style & 0xf00 {
                0 => 2,
                0x100 => 1,
                0x200 => 0,
                _ => return Err(INVALID),
            };
            let join = match self.style & 0xf000 {
                0 => 2,
                0x1000 => 1,
                0x2000 => 0,
                _ => return Err(INVALID),
            };
            check(GdipSetPenStartCap(h, cap))?;
            check(GdipSetPenEndCap(h, cap))?;
            check(GdipSetPenLineJoin(h, join))?;
            check(gdip_set_pen_miter_limit(h, dc.miter))?;
        }
        Ok(Some(pen))
    }
}
impl EmfBrush {
    fn create(&self, p: &Playback, dc: &DcState) -> R<Option<Object>> {
        self.create_for(p, dc, 2)
    }
    fn create_for(&self, p: &Playback, dc: &DcState, adjust: u32) -> R<Option<Object>> {
        match self {
            Self::Null => Ok(None),
            Self::Solid(color) => Object::solid(dc.color(p, *color, adjust)?).map(Some),
            Self::Hatch(style, color) => {
                let color = dc.color(p, *color, adjust)?;
                let bg = if dc.opaque {
                    dc.color(p, dc.background, adjust)?
                } else {
                    0
                };
                Object::create(Kind::Brush, |out| unsafe {
                    GdipCreateHatchBrush(*style, color, bg, out)
                })
                .map(Some)
            }
            Self::Pattern(pattern) => pattern.create(p, dc).map(Some),
        }
    }
}

// EMR_CREATEDIBPATTERNBRUSHPT snapshots the bitmap. A logical-palette
// brush and a monochrome HBITMAP instead resolve through the active DC.
enum Pattern {
    Texture(Object),
    Indexed {
        info: Vec<u8>,
        bits: Vec<u8>,
        mono: bool,
        direct: bool,
    },
}
struct EmfPattern {
    data: Pattern,
    _memory: EmfAllocation,
}
impl EmfPattern {
    fn texture(p: &Playback, bitmap: GpImageObj) -> R<Object> {
        let (w, h) = (bitmap.width as i32, bitmap.height as i32);
        let image = Object {
            kind: Kind::Image,
            h: insert_image(bitmap) as Handle,
            cost: 0,
        };
        let brush = Object::create(Kind::Brush, |out| unsafe {
            GdipCreateTextureIAI(image.h, p.attrs_handle(), 0, 0, w, h, out)
        })?;
        check(unsafe { GdipSetTextureWrapMode(brush.h, 0) })?;
        Ok(brush)
    }

    fn read(p: &Playback, dc: &DcState, ty: u32, payload: &[u8], r: &mut Reader<'_>) -> R<Self> {
        let usage = r.u32()?;
        let offsets = Offsets::read(r)?;
        if ty == 94 {
            require(offsets.info.checked_add(offsets.info_len) == Some(offsets.bits))?;
        }
        let (info, bits) = offsets.slices(payload, payload.len() - r.0.len())?;
        r.bytes(r.0.len())?;
        Self::from_dib(p, dc, ty, usage, info, bits)
    }

    fn from_dib(
        p: &Playback,
        dc: &DcState,
        ty: u32,
        usage: u32,
        info: &[u8],
        bits: &[u8],
    ) -> R<Self> {
        let mono = if ty == 93 {
            dib::mono_header(info, usage, [0, 0xffffff])?
        } else {
            None
        };
        let header = match &mono {
            Some(h) => std::borrow::Cow::Borrowed(h.as_slice()),
            None => dc.dib_header(info, usage)?,
        };
        let record = dib::record_bitmap(&header, bits, false, 255, None)?;
        if record.sparse {
            return unsupported("sparse RLE pattern brush", ty);
        }
        let (data, memory) = if mono.is_some() || usage != 0 {
            let memory = EmfAllocation::new(p, info.len() + bits.len())?;
            let mut header = texture::zero_bytes(info.len())?;
            let mut pixels = texture::zero_bytes(bits.len())?;
            header.copy_from_slice(info);
            pixels.copy_from_slice(bits);
            (
                Pattern::Indexed {
                    info: header,
                    bits: pixels,
                    mono: mono.is_some(),
                    direct: usage == 2,
                },
                memory,
            )
        } else {
            let size = record.image.width as usize * record.image.height as usize * 4;
            let memory = EmfAllocation::new(p, if p.attrs.is_some() { size * 2 } else { size })?;
            (Pattern::Texture(Self::texture(p, record.image)?), memory)
        };
        Ok(Self {
            data,
            _memory: memory,
        })
    }

    fn create(&self, p: &Playback, dc: &DcState) -> R<Object> {
        let texture = match &self.data {
            Pattern::Texture(brush) => {
                Object::create(Kind::Brush, |out| unsafe { GdipCloneBrush(brush.h, out) })?
            }
            Pattern::Indexed {
                info,
                bits,
                mono,
                direct,
            } => {
                let header = if *mono {
                    let colors = [dc.resolve(dc.text_color)?, dc.resolve(dc.background)?];
                    dib::mono_header(info, 2, colors)?.ok_or(INVALID)?
                } else {
                    dib::palette_header(info, dc.hpal(), *direct)?
                };
                Self::texture(
                    p,
                    dib::record_bitmap(&header, bits, false, 255, None)?.image,
                )?
            }
        };
        // Pattern cells remain one device pixel wide when an EMR changes
        // mapping extents or scales the world. Translate by the brush origin
        // before canceling the device transform.
        let g = p.entry.lock().unwrap_or_else(|e| e.into_inner());
        let mut matrix = g.device_transform();
        let (x, y) = g.origin;
        drop(g);
        require(matrix_invert_arr(&mut matrix))?;
        check(matrix_translate_arr(
            &mut matrix,
            x as f32,
            y as f32,
            MATRIX_ORDER_PREPEND,
        ))?;
        with_matrix(matrix, |m| unsafe { GdipSetTextureTransform(texture.h, m) })?;
        Ok(texture)
    }
}

#[derive(Clone)]
struct DcState {
    pen: EmfPen,
    brush: EmfBrush,
    font: Option<EmfFont>,
    palette: Option<Rc<EmfPalette>>,
    meta_clip: Clip,
    background: u32,
    opaque: bool,
    text_color: u32,
    text_align: u32,
    justification: [i32; 2],
    mapper_flags: u32,
    layout: u32,
    fill_mode: u32,
    stretch_mode: u32,
    rop2: u32,
    clockwise: bool,
    miter: f32,
    position: GpPointF,
    window: GpPointF,
    viewport: GpPointF,
    window_ext: GpPointF,
    viewport_ext: GpPointF,
    mapping: u32,
    world: Matrix,
}
impl Default for DcState {
    fn default() -> Self {
        Self {
            pen: EmfPen::stock(0),
            brush: EmfBrush::Solid(0xffffff),
            font: None,
            palette: None,
            meta_clip: None,
            background: 0xffffff,
            opaque: true,
            text_color: 0,
            text_align: 0,
            justification: [0, 0],
            mapper_flags: 0,
            layout: 0,
            fill_mode: 0,
            stretch_mode: 1,
            rop2: 13,
            clockwise: false,
            miter: 10.0,
            position: GpPointF::default(),
            window: GpPointF::default(),
            viewport: GpPointF::default(),
            window_ext: GpPointF { x: 1.0, y: 1.0 },
            viewport_ext: GpPointF { x: 1.0, y: 1.0 },
            mapping: 1,
            world: MATRIX_IDENTITY,
        }
    }
}
impl DcState {
    fn gdi_brush(&self, p: &Playback) -> R<GdiObject> {
        let h = unsafe {
            match &self.brush {
                // A stock null brush is borrowed, never delete it.
                EmfBrush::Null => return Ok(GdiObject(0)),
                EmfBrush::Solid(color) => {
                    gdi32::CreateSolidBrush(argb_to_colorref(self.color(p, *color, 2)?))
                }
                EmfBrush::Hatch(style, color) => gdi32::CreateHatchBrush(
                    *style as i32,
                    argb_to_colorref(self.color(p, *color, 2)?),
                ),
                EmfBrush::Pattern(pattern) => {
                    let brush = pattern.create(p, self)?;
                    let GpBrushObj::Texture(texture) = brush::snapshot_brush(brush.h)? else {
                        return Err(INVALID);
                    };
                    let (w, h, colors, _, _) = texture.recording_components();
                    let bitmap = GdiObject(gdi32::CreateBitmap(
                        w as i32,
                        h as i32,
                        1,
                        32,
                        colors.as_ptr().cast(),
                    ));
                    if bitmap.0 == 0 {
                        return Err(OOM);
                    }
                    gdi32::CreatePatternBrush(bitmap.0)
                }
            }
        };
        if h == 0 {
            return Err(OOM);
        }
        Ok(GdiObject(h))
    }

    fn hpal(&self) -> usize {
        self.palette
            .as_ref()
            .map_or_else(|| unsafe { gdi32::GetStockObject(15) }, |pal| pal.handle)
    }

    fn resolve(&self, mut color: u32) -> R<u32> {
        if color >> 24 == 1 {
            // PALETTEINDEX
            let index = color & 0xffff;
            require(
                unsafe {
                    gdi32::GetPaletteEntries(self.hpal(), index, 1, (&mut color as *mut u32).cast())
                } == 1,
            )?;
        }
        Ok(argb(color))
    }

    fn color(&self, p: &Playback, color: u32, adjust: u32) -> R<u32> {
        p.color(self.resolve(color)?, adjust)
    }

    fn dib_header<'a>(&self, info: &'a [u8], usage: u32) -> R<std::borrow::Cow<'a, [u8]>> {
        match usage {
            0 => Ok(std::borrow::Cow::Borrowed(info)),
            1 | 2 => {
                dib::palette_header(info, self.hpal(), usage == 2).map(std::borrow::Cow::Owned)
            }
            _ => Err(INVALID),
        }
    }
}

struct DcPath {
    path: Object,
    open: bool,
    // The path driver retains its own pen position in device space,
    // independent of the logical cursor returned by GetCurrentPositionEx.
    position: GpPointF,
}

impl DcPath {
    fn duplicate(&self, available: usize) -> R<Self> {
        let mut count = 0;
        check(unsafe { GdipGetPointCount(self.path.h, &mut count) })?;
        let cost = count as usize * std::mem::size_of::<geometry::Vertex>();
        if cost > available {
            return Err(OOM);
        }
        let mut path =
            Object::create(Kind::Path, |out| unsafe { GdipClonePath(self.path.h, out) })?;
        path.cost = cost;
        Ok(Self {
            path,
            open: self.open,
            position: self.position,
        })
    }

    // GDI retains segments in device coordinates. GDI+ applies the
    // current world transform only at paint time. Re-express old points
    // and the pending MoveTo in the new logical system before appending.
    fn rebase(&mut self, old: Matrix, mut new: Matrix, budget: &mut usize) -> R {
        if old == new {
            return Ok(());
        }
        require(matrix_invert_arr(&mut new))?;
        let m = matrix_multiply(&old, &new);
        require(m.iter().all(|v| v.is_finite()))?;
        let (x, y) = matrix_transform_pt(&m, self.position.x, self.position.y);
        require(x.is_finite() && y.is_finite())?;
        let mut table = geometry::paths().lock().unwrap_or_else(|e| e.into_inner());
        let data = table.get_mut(&(self.path.h as usize)).ok_or(INVALID)?;
        if data.entries.len() > *budget {
            return Err(OOM);
        }
        for vertex in &data.entries {
            let (x, y) = matrix_transform_pt(&m, vertex.point.x, vertex.point.y);
            require(x.is_finite() && y.is_finite())?;
        }
        *budget -= data.entries.len();
        data.transform(&m);
        self.position = GpPointF { x, y };
        Ok(())
    }
}

struct SavedDc {
    dc: DcState,
    graphics: state::GraphicsState,
    clip: Clip,
    path: Option<DcPath>,
}
struct Dc {
    original: state::GraphicsState,
    original_clip: Clip,
    state: DcState,
    device: Option<(GpPointF, GpPointF)>,
    path: Option<DcPath>,
    saved: Vec<SavedDc>,
    rebase_budget: usize,
}
impl Dc {
    fn new(original: state::GraphicsState, original_clip: Clip) -> Self {
        let state = DcState {
            meta_clip: original.clip.clone(),
            ..DcState::default()
        };
        Self {
            original,
            original_clip,
            state,
            device: None,
            path: None,
            saved: Vec::new(),
            // Bound the total cost of alternating map changes on a
            // large pending path across the lifetime of this DC.
            rebase_budget: MAX_OWNED_BYTES / std::mem::size_of::<geometry::Vertex>(),
        }
    }
    fn path_position(&self) -> GpPointF {
        self.path
            .as_ref()
            .filter(|v| v.open)
            .map_or(self.state.position, |v| v.position)
    }
    fn move_position(&mut self, pt: GpPointF) {
        if let Some(path) = self.path.as_mut().filter(|v| v.open) {
            path.position = pt;
        }
        self.state.position = pt;
    }
    fn update_mapping(&mut self, p: &Playback, next: DcState) -> R {
        let w = next.window_ext;
        let v = next.viewport_ext;
        require(w.x != 0.0 && w.y != 0.0 && v.x != 0.0 && v.y != 0.0)?;
        let (sx, sy) = (v.x / w.x, v.y / w.y);
        let map = [
            sx,
            0.0,
            0.0,
            sy,
            next.viewport.x - next.window.x * sx,
            next.viewport.y - next.window.y * sy,
        ];
        let mut m = matrix_multiply(
            &matrix_multiply(&next.world, &map),
            &self.original.world_transform,
        );
        if next.layout & 1 != 0 {
            // SetLayout uses the full device width even when the clip is
            // smaller. Horizontal reflection maps a point to width-1-x.
            let target = p
                .entry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .target
                .clone();
            let (left, right) = match &target {
                GraphicsTarget::Image(_) => (0, target_bounds(&target).2),
                GraphicsTarget::Hdc(hdc) => (0, gdi32::dc_layout_width(*hdc).ok_or(INVALID)?),
                GraphicsTarget::Recording(recorder) => {
                    let Some((l, _, r, _)) = recording::frame_bounds(recorder) else {
                        return unsupported(
                            "EMR RTL layout on an unbounded recording",
                            next.layout,
                        );
                    };
                    (l, r)
                }
            };
            require(right > left)?;
            let edge = left as f32 + right as f32;
            m = matrix_multiply(&m, &[-1., 0., 0., 1., edge - 1., 0.]);
        }
        require(m.iter().all(|n| n.is_finite()))?;
        if let Some(path) = self.path.as_mut() {
            path.rebase(p.state().world_transform, m, &mut self.rebase_budget)?;
        }
        p.entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .world_transform = m;
        self.state = next;
        Ok(())
    }

    fn mapping(&mut self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        let mut next = self.state.clone();
        match ty {
            9 | 11 => {
                let size = r.point(false)?;
                if next.mapping >= 7 {
                    require(size.x != 0.0 && size.y != 0.0)?;
                    if ty == 9 {
                        next.window_ext = size;
                    } else {
                        next.viewport_ext = size;
                    }
                }
            }
            10 => next.window = r.point(false)?,
            12 => next.viewport = r.point(false)?,
            17 => {
                let mode = r.u32()?;
                require((1..=8).contains(&mode))?;
                if mode == 1 {
                    next.window_ext = GpPointF { x: 1.0, y: 1.0 };
                    next.viewport_ext = next.window_ext;
                } else if mode != 8 && !(mode == 7 && next.mapping == 7) {
                    // Fixed modes reset both extents using the reference
                    // device in the EMR header. MM_ISOTROPIC starts in
                    // LOMETRIC and MM_ANISOTROPIC retains the last extents.
                    let (res, mm) = self.device.unwrap_or((
                        GpPointF {
                            x: p.dpi[0] * 10.0,
                            y: p.dpi[1] * 10.0,
                        },
                        GpPointF { x: 254.0, y: 254.0 },
                    ));
                    let units = match mode {
                        2 | 7 => 254.0,
                        3 => 2540.0,
                        4 => 100.0,
                        5 => 1000.0,
                        _ => 1440.0,
                    };
                    next.window_ext = GpPointF {
                        x: (mm.x * units / 25.4).round(),
                        y: (mm.y * units / 25.4).round(),
                    };
                    next.viewport_ext = GpPointF {
                        x: res.x,
                        y: -res.y,
                    };
                }
                // RTL devices accept the new extents, but retain the
                // anisotropic mapping mode until layout is restored.
                if next.layout & 1 == 0 {
                    next.mapping = mode;
                }
            }
            31 | 32 => {
                let (xn, xd, yn, yd) = (r.i32()?, r.i32()?, r.i32()?, r.i32()?);
                if next.mapping >= 7 {
                    require(xn != 0 && xd != 0 && yn != 0 && yd != 0)?;
                    let ext = if ty == 31 {
                        &mut next.viewport_ext
                    } else {
                        &mut next.window_ext
                    };
                    let scale = |value: f32, num: i32, den: i32| -> R<f32> {
                        let scaled = (value as f64 * num as f64 / den as f64).trunc();
                        require(scaled >= i32::MIN as f64 && scaled <= i32::MAX as f64)?;
                        Ok(if scaled == 0.0 { 1.0 } else { scaled as f32 })
                    };
                    ext.x = scale(ext.x, xn, xd)?;
                    ext.y = scale(ext.y, yn, yd)?;
                }
            }
            115 => {
                let layout = r.u32()?;
                if layout & !9 != 0 {
                    return unsupported("EMR vertical or reserved layout", layout);
                }
                next.layout = layout;
                if layout & 1 != 0 {
                    next.mapping = 8;
                }
            }
            35 => next.world = r.matrix()?,
            36 => {
                let m = r.matrix()?;
                next.world = match r.u32()? {
                    1 => MATRIX_IDENTITY,
                    2 => matrix_multiply(&m, &next.world),
                    3 => matrix_multiply(&next.world, &m),
                    4 => m,
                    _ => return Err(INVALID),
                }
            }
            _ => return Err(INVALID),
        }
        r.end()?;
        if next.mapping == 7 && matches!(ty, 9 | 11 | 31 | 32) {
            let (w, v) = (next.window_ext, &mut next.viewport_ext);
            let x = (v.x as f64 / w.x as f64 / p.dpi[0] as f64).abs();
            let y = (v.y as f64 / w.y as f64 / p.dpi[1] as f64).abs();
            require(x > 0.0 && y > 0.0 && x.is_finite() && y.is_finite())?;
            let shrink = |value: f32, ratio: f64| {
                let result = (value as f64 * ratio + 0.5).floor() as f32;
                if result == 0.0 {
                    1.0f32.copysign(value)
                } else {
                    result
                }
            };
            if x > y {
                v.x = shrink(v.x, y / x);
            } else {
                v.y = shrink(v.y, x / y);
            }
        }
        self.update_mapping(p, next)
    }

    fn mode(&mut self, ty: u32, mut r: Reader<'_>) -> R {
        let value = r.u32()?;
        r.end()?;
        match ty {
            16 => self.state.mapper_flags = value,
            18 => {
                require(matches!(value, 1 | 2))?;
                self.state.opaque = value == 2;
            }
            19 => {
                require(matches!(value, 1 | 2))?;
                self.state.fill_mode = value - 1;
            }
            20 => {
                require((1..=16).contains(&value))?;
                self.state.rop2 = value;
            }
            21 => {
                require((1..=4).contains(&value))?;
                self.state.stretch_mode = value;
            }
            22 => self.state.text_align = value,
            24 => self.state.text_color = value,
            25 => self.state.background = value,
            57 => {
                require(matches!(value, 1 | 2))?;
                self.state.clockwise = value == 2;
            }
            58 => {
                let limit = f32::from_bits(value);
                require(limit >= 1.0 && limit.is_finite())?;
                self.state.miter = limit;
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
    fn stock(&self, index: u32) -> R<EmfObject> {
        Ok(match index {
            0..=4 => EmfObject::Brush(EmfBrush::Solid(
                [0xffffff, 0xc0c0c0, 0x808080, 0x404040, 0][index as usize],
            )),
            5 => EmfObject::Brush(EmfBrush::Null),
            6 => EmfObject::Pen(EmfPen::stock(0xffffff)),
            7 => EmfObject::Pen(EmfPen::stock(0)),
            8 => EmfObject::Pen(EmfPen {
                style: 5,
                ..EmfPen::stock(0)
            }),
            10..=14 | 16 | 17 => EmfObject::Font(EmfFont::from_dc(
                Some(index),
                None,
                self.state.mapper_flags,
            )?),
            18 => EmfObject::Brush(EmfBrush::Solid(0xffffff)),
            19 => EmfObject::Pen(EmfPen::stock(0)),
            _ => return unsupported("EMR stock object", index),
        })
    }
    fn get_object(&self, p: &Playback, id: u32) -> R<EmfObject> {
        if id & 0x8000_0000 != 0 {
            self.stock(id & 0x7fff_ffff)
        } else {
            p.emf_objects.get(&id).cloned().ok_or(INVALID)
        }
    }
    fn palette(&mut self, p: &mut Playback, ty: u32, mut r: Reader<'_>) -> R {
        fn validate_entries(data: &[u8]) -> R {
            for entry in data.chunks_exact(4) {
                let flags = entry[3];
                require(flags & !7 == 0)?;
                if flags & 2 != 0 {
                    // PC_EXPLICIT references an indexed hardware palette,
                    // which cannot be resolved on our true-color display.
                    return unsupported(
                        "explicit system palette entry",
                        u16::from_le_bytes([entry[0], entry[1]]) as u32,
                    );
                }
            }
            Ok(())
        }
        if ty == 52 {
            r.end()?;
            // A true-color memory DC reports zero hardware palette changes.
            // RealizePalette still populates the logical mapping.
            unsafe {
                let dc = gdi32::CreateCompatibleDC(0);
                if dc == 0 {
                    return Err(OOM);
                }
                let selected = gdi32::SelectPalette(dc, self.state.hpal(), 1);
                if selected != 0 {
                    gdi32::RealizePalette(dc);
                }
                gdi32::DeleteDC(dc);
                return require(selected != 0);
            }
        }
        let id = r.u32()?;
        if ty == 48 {
            r.end()?;
            self.state.palette = if id == 0x8000_000f {
                None
            } else {
                let EmfObject::Palette(palette) = self.get_object(p, id)? else {
                    return Err(INVALID);
                };
                Some(palette)
            };
            return Ok(());
        }
        require(id > 0 && id < u16::MAX as u32)?;
        if ty == 49 {
            let data = r.0;
            let spec = r.u32()?;
            let n = (spec >> 16) as usize;
            require(spec & 0xffff == 0x300 && n > 0 && r.0.len() == n * 4)?;
            validate_entries(r.0)?;
            p.emf_objects.try_reserve(1).map_err(|_| OOM)?;
            let memory = EmfAllocation::new(p, n * 8)?;
            let handle = unsafe { gdi32::CreatePalette(data.as_ptr()) };
            if handle == 0 {
                return Err(OOM);
            }
            p.emf_objects.insert(
                id,
                EmfObject::Palette(Rc::new(EmfPalette { handle, memory })),
            );
            return Ok(());
        }
        let EmfObject::Palette(palette) = self.get_object(p, id)? else {
            return Err(INVALID);
        };
        let handle = palette.handle;
        if ty == 50 {
            let (start, n) = (r.u32()?, r.u32()?);
            let capacity = unsafe { gdi32::GetPaletteEntries(handle, 0, 0, std::ptr::null_mut()) };
            require(
                start < capacity && n != 0 && n <= capacity - start && r.0.len() == n as usize * 4,
            )?;
            validate_entries(r.0)?;
            require(unsafe { gdi32::SetPaletteEntries(handle, start, n, r.0.as_ptr()) } == n)
        } else {
            let n = r.u32()?;
            r.end()?;
            require(n > 0 && n <= u16::MAX as u32)?;
            palette.memory.grow(n as usize * 8)?;
            if unsafe { gdi32::ResizePalette(handle, n) } == 0 {
                return Err(OOM);
            }
            Ok(())
        }
    }

    fn object(&mut self, p: &mut Playback, ty: u32, mut r: Reader<'_>) -> R {
        let payload = r.0;
        let id = r.u32()?;
        if ty == 37 {
            r.end()?;
            let selected = self.get_object(p, id)?;
            match selected {
                EmfObject::Pen(pen) => self.state.pen = pen,
                EmfObject::Brush(brush) => self.state.brush = brush,
                EmfObject::Font(font) => self.state.font = Some(font),
                EmfObject::Palette(_) => return Err(INVALID),
            }
            return Ok(());
        }
        require(id > 0 && id < u16::MAX as u32)?;
        if ty == 40 {
            r.end()?;
            return require(p.emf_objects.remove(&id).is_some());
        }
        let object = match ty {
            38 => {
                let (style, width) = (r.u32()?, r.i32()?.unsigned_abs() as f32);
                r.i32()?;
                let color = r.u32()?;
                if style & 15 > 8 || style & 15 == 7 {
                    return unsupported("LOGPEN style", style);
                }
                EmfObject::Pen(EmfPen {
                    style,
                    width,
                    ..EmfPen::stock(color)
                })
            }
            39 => {
                let (style, color, hatch) = (r.u32()?, r.u32()?, r.u32()?);
                EmfObject::Brush(match style {
                    0 => EmfBrush::Solid(color),
                    1 => EmfBrush::Null,
                    2 if hatch <= 5 => EmfBrush::Hatch(hatch, color),
                    2 => return Err(INVALID),
                    _ => return unsupported("LOGBRUSH style", style),
                })
            }
            82 => {
                // LOGFONTW is the first 92 bytes in both EXTLOGFONTW and
                // the optional full-name/design-vector form of the record.
                let lf = r.bytes(92)?;
                r.bytes(r.0.len())?;
                EmfObject::Font(EmfFont::from_dc(None, Some(lf), self.state.mapper_flags)?)
            }
            93 | 94 => EmfObject::Brush(EmfBrush::Pattern(Rc::new(EmfPattern::read(
                p,
                &self.state,
                ty,
                payload,
                &mut r,
            )?))),
            95 => {
                // [MS-EMF] 2.2.20 and 2.3.7.9. The optional DIB offsets
                // start at the full record and can follow a dash array.
                let offsets = Offsets::read(&mut r)?;
                let (style, width, kind, color, hatch) =
                    (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
                let n = r.u32()? as usize;
                require(n <= 1024 && n <= r.0.len() / 4)?;
                let geometric = style & 0x10000 != 0;
                require(style & 15 <= 8 && (style & 15 != 7 || n != 0))?;
                let mut pattern = reserve(n)?;
                for _ in 0..n {
                    pattern.push(r.u32()? as f32 / width.max(1) as f32);
                }
                let brush = if matches!(kind, 3 | 5 | 6) {
                    let (info, bits) = offsets.slices(payload, payload.len() - r.0.len())?;
                    r.bytes(r.0.len())?;
                    let pattern = EmfPattern::from_dib(
                        p,
                        &self.state,
                        if kind == 3 { 93 } else { 95 },
                        color & 0xffff,
                        info,
                        bits,
                    )?;
                    EmfBrush::Pattern(Rc::new(pattern))
                } else {
                    require(offsets.info_len == 0 && offsets.bits_len == 0)?;
                    if n == 0 && r.0.len() == 4 {
                        r.u32()?;
                    }
                    match kind {
                        0 => EmfBrush::Solid(color),
                        1 if style & 15 == 5 => EmfBrush::Null,
                        2 if hatch <= 5 => EmfBrush::Hatch(hatch, color),
                        1 | 2 => return Err(INVALID),
                        _ => return unsupported("EXTLOGPEN brush", kind),
                    }
                };
                EmfObject::Pen(EmfPen {
                    style,
                    width: if geometric { width as f32 } else { 0.0 },
                    brush,
                    pattern: Rc::new(pattern),
                })
            }
            _ => return Err(INVALID),
        };
        r.end()?;
        p.emf_objects.try_reserve(1).map_err(|_| OOM)?;
        p.emf_objects.insert(id, object);
        Ok(())
    }
    fn save(&mut self, p: &mut Playback, ty: u32, mut r: Reader<'_>) -> R {
        if ty == 33 {
            r.end()?;
            if self.saved.len() >= MAX_STACK {
                return Err(OOM);
            }
            self.saved.try_reserve(1).map_err(|_| OOM)?;
            // SaveDC preserves both open paths and closed paths awaiting
            // a fill, stroke or clip. Bound the aggregate cloned storage.
            let path = if let Some(path) = &self.path {
                let used: usize = self
                    .saved
                    .iter()
                    .filter_map(|s| s.path.as_ref())
                    .map(|d| d.path.cost)
                    .sum();
                Some(path.duplicate(MAX_RECORD.saturating_sub(used))?)
            } else {
                None
            };
            self.saved.push(SavedDc {
                dc: self.state.clone(),
                graphics: p.state(),
                clip: p.clip.clone(),
                path,
            });
        } else {
            let n = r.i32()?;
            r.end()?;
            let len = self.saved.len() as i64;
            let i = if n < 0 { len + n as i64 } else { n as i64 - 1 };
            require(i >= 0 && i < len)?;
            self.saved.truncate(i as usize + 1);
            let saved = self.saved.pop().unwrap();
            self.state = saved.dc;
            self.path = saved.path;
            p.clip = saved.clip;
            p.set_state(saved.graphics);
        }
        Ok(())
    }
}

impl Reader<'_> {
    fn bounds(&mut self, inclusive: bool) -> R<GpRectF> {
        let (a, b) = (self.point(false)?, self.point(false)?);
        let extra = if inclusive { 1.0 } else { 0.0 };
        Ok(GpRectF {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            width: (b.x - a.x).abs() + extra,
            height: (b.y - a.y).abs() + extra,
        })
    }
}
fn region_mode(gdi: u32) -> R<u32> {
    match gdi {
        1..=4 => Ok(gdi),
        5 => Ok(0),
        _ => Err(INVALID),
    }
}
fn round_rect(path: Handle, rect: GpRectF, size: GpPointF) -> R {
    let GpRectF {
        x,
        y,
        width: w,
        height: h,
    } = rect;
    let (a, b) = (size.x.abs().min(w), size.y.abs().min(h));
    if a == 0.0 || b == 0.0 {
        return check(unsafe { gdip_add_path_rectangle(path, x, y, w, h) });
    }
    unsafe {
        check(GdipStartPathFigure(path))?;
        for (left, top, start) in [
            (x, y, 180.0),
            (x + w - a, y, 270.0),
            (x + w - a, y + h - b, 0.0),
            (x, y + h - b, 90.0),
        ] {
            check(gdip_add_path_arc(path, left, top, a, b, start, 90.0))?;
        }
        check(GdipClosePathFigure(path))
    }
}

impl Dc {
    fn new_path(&self) -> R<Object> {
        Object::create(Kind::Path, |out| unsafe {
            GdipCreatePath(self.state.fill_mode, out)
        })
    }
    // For non-copy ROP2 modes, render the primitive into its own coverage
    // layer before combining RGB planes with the actual destination. Fill
    // and stroke are separate operations, including at overlapping edges.
    fn draw_rop(
        &self,
        p: &Playback,
        path: Option<(Handle, Handle)>,
        draw: impl FnOnce(Handle) -> GpStatus,
    ) -> R {
        let mode = self.state.rop2;
        if mode == 13 {
            return check(draw(p.graphics));
        }
        if mode == 11 {
            return Ok(());
        }
        let view = p
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_view();
        let recording = matches!(&view.target, GraphicsTarget::Recording(_));
        if recording && !matches!(mode, 1 | 4 | 16) {
            return unsupported("destination ROP2 during metafile recording", mode);
        }
        let (mut left, mut top, mut right, mut bottom) = target_bounds(&view.target);
        let matrix = view.device_transform();
        if let Some((path, pen)) = path {
            // Bound the scratch image by the union of world-space and
            // device-space pen extents (geometric versus cosmetic pens).
            let mut logical = GpRectF::default();
            check(unsafe {
                GdipGetPathWorldBounds(path, &mut logical, std::ptr::null_mut(), pen)
            })?;
            let mut device = GpRectF::default();
            with_matrix(matrix, |m| unsafe {
                GdipGetPathWorldBounds(path, &mut device, m, pen)
            })?;
            let mut x0 = device.x;
            let mut x1 = device.x + device.width;
            let mut y0 = device.y;
            let mut y1 = device.y + device.height;
            for x in [logical.x, logical.x + logical.width] {
                for y in [logical.y, logical.y + logical.height] {
                    let (u, v) = matrix_transform_pt(&matrix, x, y);
                    require(u.is_finite() && v.is_finite())?;
                    x0 = x0.min(u);
                    x1 = x1.max(u);
                    y0 = y0.min(v);
                    y1 = y1.max(v);
                }
            }
            left = left.max((x0.floor() - 2.) as i32);
            top = top.max((y0.floor() - 2.) as i32);
            right = right.min((x1.ceil() + 2.) as i32);
            bottom = bottom.min((y1.ceil() + 2.) as i32);
        }
        if left >= right || top >= bottom {
            return Ok(());
        }
        let mut area = RegionData::from_rect(left, top, right, bottom);
        if let Some(clip) = &view.clip {
            area = RegionData::intersect(&area, clip).ok_or(OOM)?;
        }
        if area.rects.is_empty() {
            return Ok(());
        }
        let bounds = area.extents;
        let w = bounds.right.checked_sub(bounds.left).ok_or(OOM)? as usize;
        let h = bounds.bottom.checked_sub(bounds.top).ok_or(OOM)? as usize;
        if w * h > MAX_RECORD / 4 || w > MAX_IMAGE_DIM as usize || h > MAX_IMAGE_DIM as usize {
            return Err(OOM);
        }
        let layer = Arc::new(Mutex::new(GpImageObj::new(
            w as u32,
            h as u32,
            PIXEL_FORMAT_32BPP_ARGB,
            IMAGE_FORMAT_MEMORY_BMP,
            PixelBacking::Owned {
                bytes: texture::zero_bytes(w * h * 4)?,
                stride: w * 4,
            },
        )));
        let mut surface = view.render_view();
        surface.target = GraphicsTarget::Image(layer.clone());
        surface.page_unit = UNIT_PIXEL;
        surface.page_scale = 1.;
        surface.world_transform = matrix;
        surface.world_transform[4] -= bounds.left as f32;
        surface.world_transform[5] -= bounds.top as f32;
        surface.origin = (
            surface.origin.0.wrapping_sub(bounds.left),
            surface.origin.1.wrapping_sub(bounds.top),
        );
        // The immutable clip is applied once, when committing the tile.
        surface.clip = None;
        surface.compositing_mode = 0;
        let graphics = insert_graphics(surface) as Handle;
        let status = draw(graphics);
        let cleanup = unsafe { GdipDeleteGraphics(graphics) };
        check(status)?;
        check(cleanup)?;
        let layer = layer.lock().unwrap_or_else(|e| e.into_inner());
        let PixelBacking::Owned { bytes, .. } = &layer.backing else {
            return Err(INVALID);
        };
        modify_tile(&view, &area, |pixels| {
            for (dst, src) in pixels.iter_mut().zip(bytes.chunks_exact(4)) {
                let pen = u32::from_le_bytes(src.try_into().unwrap());
                let coverage = pen & 0xff00_0000;
                if coverage == 0 {
                    continue;
                }
                let color = binary_raster(mode, pen, *dst) | coverage;
                *dst = if recording {
                    color
                } else {
                    (*dst & 0xff00_0000)
                        | (alpha_blend_argb(*dst | 0xff00_0000, color) & 0x00ff_ffff)
                };
            }
            Ok(())
        })
    }

    fn paint(&self, p: &Playback, h: Handle, fill: bool, stroke: bool) -> R {
        let brush = if fill {
            self.state.brush.create(p, &self.state)?
        } else {
            None
        };
        let pen = if stroke {
            self.state.pen.create(p, &self.state)?
        } else {
            None
        };
        if let Some(b) = brush {
            self.draw_rop(p, Some((h, std::ptr::null_mut())), |g| unsafe {
                GdipFillPath(g, b.h, h)
            })?;
        }
        if let Some(pen) = pen {
            self.draw_rop(p, Some((h, pen.h)), |g| unsafe {
                GdipDrawPath(g, pen.h, h)
            })?;
        }
        Ok(())
    }
    fn shape(&self, p: &Playback, fill: bool, add: impl FnOnce(Handle) -> R) -> R {
        if let Some(path) = self.path.as_ref().filter(|v| v.open) {
            return add(path.path.h);
        }
        let path = self.new_path()?;
        add(path.h)?;
        self.paint(p, path.h, fill, true)
    }
    fn path_op(&mut self, p: &mut Playback, ty: u32, mut r: Reader<'_>) -> R {
        if ty == 59 || ty == 68 {
            r.end()?;
            self.path = if ty == 59 {
                Some(DcPath {
                    path: self.new_path()?,
                    open: true,
                    position: self.state.position,
                })
            } else {
                None
            };
            return Ok(());
        }
        let path = self.path.as_mut().ok_or(STATUS_WRONG_STATE)?;
        let h = path.path.h;
        if ty == 60 || ty == 61 {
            r.end()?;
            if !path.open {
                return Err(STATUS_WRONG_STATE);
            }
            if ty == 60 {
                path.open = false;
            } else {
                check(unsafe { GdipClosePathFigure(h) })?;
            }
            return Ok(());
        }
        if path.open {
            return Err(STATUS_WRONG_STATE);
        }
        match ty {
            62..=64 => {
                r.bytes(16)?;
                r.end()?;
                check(unsafe { GdipSetPathFillMode(h, self.state.fill_mode) })?;
                self.paint(p, h, ty != 64, ty != 62)?;
                self.path = None;
                Ok(())
            }
            65 => {
                r.end()?;
                check(unsafe { gdip_flatten_path(h, std::ptr::null_mut(), 0.25) })
            }
            66 => {
                r.end()?;
                let pen = self.state.pen.create(p, &self.state)?.ok_or(INVALID)?;
                check(unsafe { gdip_widen_path(h, pen.h, std::ptr::null_mut(), 0.25) })
            }
            67 => {
                let mode = region_mode(r.u32()?)?;
                r.end()?;
                check(unsafe { GdipSetPathFillMode(h, self.state.fill_mode) })?;
                p.change_clip(|g| unsafe { GdipSetClipPath(g, h, mode) })?;
                self.path = None;
                Ok(())
            }
            _ => Err(INVALID),
        }
    }
    fn line(&mut self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        let end = r.point(false)?;
        r.end()?;
        if ty == 27 {
            if let Some(path) = self.path.as_ref().filter(|v| v.open) {
                check(unsafe { GdipStartPathFigure(path.path.h) })?;
            }
        } else {
            let a = self.path_position();
            self.shape(p, false, |h| {
                check(unsafe { gdip_add_path_line(h, a.x, a.y, end.x, end.y) })
            })?;
        }
        self.move_position(end);
        Ok(())
    }
    // A mirrored DC maps integer points to pixel centers. Rectangular
    // extents are half-open edges instead. Shift them one device pixel
    // right by applying the inverse linear map to that displacement.
    fn edge_rect(&self, p: &Playback, mut rect: GpRectF) -> R<GpRectF> {
        if self.state.layout & 1 != 0 {
            let mut m = p.state().world_transform;
            require(matrix_invert_arr(&mut m))?;
            rect.x += m[0];
            rect.y += m[1];
            require(rect.x.is_finite() && rect.y.is_finite())?;
        }
        Ok(rect)
    }

    fn rect(&self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        let rect = self.edge_rect(p, r.bounds(true)?)?;
        let size = if ty == 44 {
            Some(r.point(false)?)
        } else {
            None
        };
        r.end()?;
        let GpRectF {
            x,
            y,
            width: w,
            height: h,
        } = rect;
        self.shape(p, true, |path| unsafe {
            match ty {
                42 => check(gdip_add_path_ellipse(path, x, y, w, h)),
                43 => check(gdip_add_path_rectangle(path, x, y, w, h)),
                44 => round_rect(path, rect, size.ok_or(INVALID)?),
                _ => Err(INVALID),
            }
        })
    }

    fn arc(&mut self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        let (rect, start, sweep) = if ty == 41 {
            let center = r.point(false)?;
            let radius = r.u32()? as f32;
            require(radius > 0.0)?;
            let rect = GpRectF {
                x: center.x - radius,
                y: center.y - radius,
                width: radius * 2.0,
                height: radius * 2.0,
            };
            (rect, -r.float()?, -r.float()?)
        } else {
            let rect = r.bounds(true)?;
            let (from, to) = (r.point(false)?, r.point(false)?);
            let angle = |q: GpPointF| {
                let x = (q.x - rect.x) / rect.width - 0.5;
                let y = (q.y - rect.y) / rect.height - 0.5;
                y.atan2(x).to_degrees()
            };
            let a = angle(from);
            let mut sweep = (angle(to) - a).rem_euclid(360.0);
            if !self.state.clockwise {
                sweep -= 360.0;
            } else if sweep == 0.0 {
                sweep = 360.0;
            }
            (rect, a, sweep)
        };
        r.end()?;
        let GpRectF {
            x,
            y,
            width: w,
            height: h,
        } = rect;
        let point = |angle: f32| {
            let (sin, cos) = angle.to_radians().sin_cos();
            GpPointF {
                x: x + w * 0.5 * (1.0 + cos),
                y: y + h * 0.5 * (1.0 + sin),
            }
        };
        let connect = matches!(ty, 41 | 55);
        self.shape(p, matches!(ty, 46 | 47), |path| unsafe {
            if ty == 47 {
                return check(gdip_add_path_pie(path, x, y, w, h, start, sweep));
            }
            if connect {
                let (a, b) = (self.path_position(), point(start));
                check(gdip_add_path_line(path, a.x, a.y, b.x, b.y))?;
            } else {
                check(GdipStartPathFigure(path))?;
            }
            check(gdip_add_path_arc(path, x, y, w, h, start, sweep))?;
            if ty == 46 {
                check(GdipClosePathFigure(path))?;
            }
            Ok(())
        })?;
        if connect {
            self.move_position(point(start + sweep));
        }
        Ok(())
    }
    fn poly(&mut self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        let short = ty >= 85;
        let kind = if short { ty - 83 } else { ty };
        let to = matches!(kind, 5 | 6);
        let polygon = matches!(kind, 3 | 8);
        let bezier = matches!(kind, 2 | 5);
        r.bytes(16)?;
        let groups = if kind >= 7 { r.u32()? as usize } else { 1 };
        let count = r.u32()? as usize;
        require(groups > 0 && groups <= count && count <= r.0.len() / if short { 4 } else { 8 })?;
        let mut lengths = reserve(groups)?;
        let mut total = 0usize;
        for _ in 0..groups {
            let n = if kind >= 7 { r.u32()? as usize } else { count };
            require(n >= if to { 1 } else { 2 } && n <= count - total)?;
            total += n;
            lengths.push(n + usize::from(to));
        }
        require(total == count)?;
        let mut points = reserve(count + usize::from(to))?;
        if to {
            points.push(self.path_position());
        }
        for _ in 0..count {
            points.push(r.point(short)?);
        }
        r.end()?;
        require(!bezier || points.len() >= 4 && points.len() % 3 == 1)?;
        self.shape(p, polygon, |path| unsafe {
            let mut offset = 0;
            for n in lengths {
                let pts = &points[offset..offset + n];
                if !to {
                    check(GdipStartPathFigure(path))?;
                }
                let add = if bezier {
                    GdipAddPathBeziers(path, pts.as_ptr(), n as i32)
                } else if polygon && n >= 3 {
                    GdipAddPathPolygon(path, pts.as_ptr(), n as i32)
                } else {
                    GdipAddPathLine2(path, pts.as_ptr(), n as i32)
                };
                check(add)?;
                offset += n;
            }
            Ok(())
        })?;
        if to {
            self.move_position(*points.last().ok_or(INVALID)?);
        }
        Ok(())
    }

    fn poly_draw(&mut self, p: &Playback, short: bool, mut r: Reader<'_>) -> R {
        r.bytes(16)?; // rclBounds
        let n = r.u32()? as usize;
        require(n != 0 && n <= r.0.len() / if short { 5 } else { 9 })?;
        let mut points = reserve(n)?;
        for _ in 0..n {
            points.push(r.point(short)?);
        }
        let types = r.bytes(n)?;
        r.padded_end()?;
        // Validate the entire program before appending to a pending path.
        // A cubic is three consecutive PT_BEZIERTO points. Only the final
        // point can carry PT_CLOSEFIGURE.
        let mut i = 0;
        while i < n {
            match types[i] {
                6 | 2 | 3 => i += 1,
                4 if i + 2 < n && types[i + 1] == 4 && types[i + 2] & !1 == 4 => i += 3,
                _ => return Err(INVALID),
            }
        }
        if types.iter().any(|&t| t != 6) || self.path.as_ref().is_some_and(|d| d.open) {
            self.shape(p, false, |path| unsafe {
                let mut pos = self.path_position();
                let mut start = pos;
                let mut i = 0;
                while i < n {
                    let q = points[i];
                    match types[i] {
                        6 => {
                            check(GdipStartPathFigure(path))?;
                            start = q;
                        }
                        2 | 3 => check(gdip_add_path_line(path, pos.x, pos.y, q.x, q.y))?,
                        4 => {
                            let segment = [pos, q, points[i + 1], points[i + 2]];
                            check(GdipAddPathBeziers(path, segment.as_ptr(), 4))?;
                            i += 2;
                        }
                        _ => return Err(INVALID),
                    }
                    if types[i] & 1 != 0 {
                        check(GdipClosePathFigure(path))?;
                        pos = start;
                    } else {
                        pos = points[i];
                    }
                    i += 1;
                }
                Ok(())
            })?;
        }
        self.move_position(points[n - 1]);
        Ok(())
    }

    fn pixel(&self, p: &Playback, mut r: Reader<'_>) -> R {
        let q = r.point(false)?;
        let color = self.state.color(p, r.u32()?, 2)?;
        r.end()?;
        let (x, y) = matrix_transform_pt(&p.state().world_transform, q.x, q.y);
        require(x.is_finite() && y.is_finite())?;
        // SetPixelV addresses precisely one device pixel regardless of scale.
        let brush = Object::solid(color)?;
        let original = p.state();
        let mut device = original.clone();
        device.world_transform = MATRIX_IDENTITY;
        p.set_state(device);
        let status = unsafe {
            gdip_fill_rectangle_impl(p.graphics, brush.h, x.round(), y.round(), 1.0, 1.0)
        };
        p.set_state(original);
        check(status)
    }

    fn text_background(&self, p: &Playback, rect: GpRectF) -> R {
        let brush = Object::solid(self.state.color(p, self.state.background, 2)?)?;
        check(unsafe {
            gdip_fill_rectangle_impl(p.graphics, brush.h, rect.x, rect.y, rect.width, rect.height)
        })
    }
    fn justify(&mut self, mut r: Reader<'_>) -> R {
        let (extra, breaks) = (r.i32()?, r.i32()?);
        r.end()?;
        let w = self.state.window_ext.x as i64;
        let v = self.state.viewport_ext.x as i64;
        require(w != 0)?;
        // The EMR DC stores break spacing in reference-device pixels.
        // Use the same asymmetric rounding as NtGdiSetTextJustification.
        let extra = ((i64::from(extra) * v + w / 2) / w)
            .unsigned_abs()
            .min(i32::MAX as u64) as i32;
        self.state.justification = if breaks == 0 {
            [0, 0]
        } else {
            [extra / breaks, extra % breaks]
        };
        Ok(())
    }

    fn natural_positions(
        &self,
        p: &Playback,
        font: &EmfFont,
        units: &[u16],
        flags: i32,
    ) -> R<Vec<GpPointF>> {
        let view = p
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_view();
        let mut positions = text::realized_positions(&view, font.font.h, units, flags)?;
        let [extra, mut remainder] = self.state.justification;
        if extra == 0 && remainder == 0 {
            return Ok(positions);
        }
        let marker = if flags & 1 == 0 {
            text::break_glyph(&view, font.font.h)?
        } else {
            0x20
        };
        let scale = (self.state.window_ext.x as f64 / self.state.viewport_ext.x as f64).abs();
        let mut used = 0i64;
        // A fresh remainder is distributed for each string. Only spaces
        // consume it, and explicit EMRTEXT.offDx always takes precedence.
        for (&unit, point) in units.iter().zip(positions.iter_mut().skip(1)) {
            if unit == marker {
                used += i64::from(extra);
                if remainder > 0 {
                    remainder -= 1;
                    used += 1;
                }
            }
            point.x += (used as f64 * scale + 0.5).floor() as f32 / font.scale;
            require(point.x.is_finite())?;
        }
        Ok(positions)
    }

    fn text_out(&mut self, p: &mut Playback, ty: u32, r: Reader<'_>) -> R {
        if self.state.text_align & !31 != 0 {
            return unsupported("EMR text alignment", self.state.text_align);
        }
        let runs = EmrText::parse(ty, r)?;
        let mut font = self.state.font.clone();
        for run in runs {
            if run.n == 0 {
                if run.options & EmrText::OPAQUE != 0 && !self.path.as_ref().is_some_and(|v| v.open)
                {
                    self.text_background(p, self.edge_rect(p, run.rect)?)?;
                }
                continue;
            }
            if self.state.layout & 1 != 0 {
                return unsupported("EMR right-to-left text layout", self.state.layout);
            }
            if font.is_none() {
                font = Some(EmfFont::from_dc(None, None, self.state.mapper_flags)?);
            }
            self.text_run(p, ty, run, font.as_ref().ok_or(INVALID)?)?;
        }
        Ok(())
    }

    fn text_run(&mut self, p: &mut Playback, ty: u32, run: EmrText<'_>, font: &EmfFont) -> R {
        let EmrText {
            advanced,
            reference,
            rect,
            options,
            n,
            text,
            advances,
        } = run;
        let align = self.state.text_align;
        let anchor = if align & 1 != 0 {
            self.state.position
        } else {
            reference
        };
        let mut codepage = None;
        let units = if options & EmrText::SMALL != 0 {
            // ETO_SMALL_CHARS stores the low octets of UTF-16 code
            // units. Mapping those octets through an ANSI page is lossy.
            let mut chars = reserve(n)?;
            chars.extend(text.iter().copied().map(u16::from));
            chars
        } else if matches!(ty, 84 | 97 | 108) || options & EmrText::GLYPHS != 0 {
            Reader(text).utf16(n)?
        } else {
            let (chars, cp) = font.ansi(text)?;
            codepage = Some(cp);
            chars
        };
        require(!units.is_empty())?;
        let count = units.len() as i32;
        let flags = if options & EmrText::GLYPHS != 0 { 0 } else { 1 };
        let mut positions = if let Some(data) = advances {
            // Explicit deltas are already in logical units. Compensate for
            // the glyph width transform so the caller's spacing survives.
            let mut points =
                explicit_positions(data, n, codepage, text, options & EmrText::PDY != 0)?;
            for point in &mut points {
                point.x /= font.scale;
            }
            points
        } else {
            self.natural_positions(p, font, &units, flags)?
        };
        let GpPointF {
            x: advance_x,
            y: advance_y,
        } = positions.pop().ok_or(INVALID)?;
        require(positions.len() == units.len())?;
        let mut bounds = GpRectF::default();
        let null = std::ptr::null_mut();
        check(unsafe {
            GdipMeasureDriverString(
                p.graphics,
                units.as_ptr(),
                count,
                font.font.h,
                positions.as_ptr(),
                flags,
                null,
                &mut bounds,
            )
        })?;
        let factor = match align & 6 {
            0 => 0.0,
            2 => -1.0,
            6 => -0.5,
            _ => return Err(INVALID),
        };
        let left = factor * advance_x;
        let baseline = match align & 24 {
            0 => -bounds.y,
            8 => -(bounds.height + bounds.y),
            24 => 0.0,
            _ => return Err(INVALID),
        };
        for q in &mut positions {
            q.x += left;
            q.y += baseline + factor * advance_y;
        }
        let original = p.state();
        let original_clip = p.clip.clone();
        let placement = |angle: f32| -> R<Matrix> {
            let mut m = [font.scale, 0., 0., 1., 0., 0.];
            check(matrix_rotate_arr(&mut m, angle, MATRIX_ORDER_APPEND))?;
            check(matrix_translate_arr(
                &mut m,
                anchor.x,
                anchor.y,
                MATRIX_ORDER_APPEND,
            ))?;
            Ok(m)
        };
        let local = placement(font.angle)?;
        let glyphs = if advanced && font.orientation != font.angle {
            // GM_ADVANCED separates glyph orientation from the baseline.
            // Keep every origin on that baseline while rotating the ink
            // at each individual origin.
            let glyphs = placement(font.orientation)?;
            let mut inverse = glyphs;
            require(matrix_invert_arr(&mut inverse))?;
            let adjust = matrix_multiply(&local, &inverse);
            for point in &mut positions {
                let (x, y) = matrix_transform_pt(&adjust, point.x, point.y);
                require(x.is_finite() && y.is_finite())?;
                *point = GpPointF { x, y };
            }
            glyphs
        } else {
            local
        };
        let matrix = matrix_multiply(&local, &original.world_transform);
        let glyph_matrix = matrix_multiply(&glyphs, &original.world_transform);
        require(matrix.iter().chain(&glyph_matrix).all(|v| v.is_finite()))?;
        let result = (|| {
            if let Some(path) = self.path.as_ref().filter(|v| v.open) {
                // pathdrv_ExtTextOut emits glyph contours only. The caller
                // chooses colors, fill mode and clipping when consuming
                // this path. Complete every glyph before publishing any.
                let view = p
                    .entry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .render_view();
                let contours =
                    text::driver_outlines(&view, font.font.h, &units, &positions, flags, glyphs)?;
                return check(geometry::append_outlines(path.path.h, contours));
            }
            let foreground = Object::solid(self.state.color(p, self.state.text_color, 4)?)?;
            if options & EmrText::OPAQUE != 0 {
                self.text_background(p, rect)?;
            }
            if options & EmrText::CLIPPED != 0 {
                p.clip_rect(rect, 1)?;
            }
            p.entry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .world_transform = matrix;
            if self.state.opaque && options & EmrText::OPAQUE == 0 {
                self.text_background(
                    p,
                    GpRectF {
                        x: left + bounds.x,
                        y: baseline + factor * advance_y + bounds.y,
                        width: bounds.width,
                        height: bounds.height,
                    },
                )?;
            }
            if glyph_matrix != matrix {
                p.entry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .world_transform = glyph_matrix;
            }
            check(unsafe {
                GdipDrawDriverString(
                    p.graphics,
                    units.as_ptr(),
                    count,
                    font.font.h,
                    foreground.h,
                    positions.as_ptr(),
                    flags,
                    null,
                )
            })
        })();
        p.set_state(original);
        p.clip = original_clip;
        result?;
        if align & 1 != 0 && align & 6 != 6 {
            // TA_RIGHT leaves the current point at the left end of the run.
            // TA_CENTER does not update it (Wine win32u/font.c).
            let dir = if align & 6 == 2 { -1.0 } else { 1.0 };
            let (x, y) = matrix_transform_pt(&local, dir * advance_x, dir * advance_y);
            self.state.position = GpPointF { x, y };
        }
        Ok(())
    }
    fn flood(&self, p: &Playback, mut r: Reader<'_>) -> R {
        let start = r.point(false)?;
        let reference = r.u32()?;
        let mode = r.u32()?;
        r.end()?;
        require(mode <= 1)?;
        let surface = mode == 1;
        let color = self.state.resolve(reference)?;
        let view = p
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_view();
        if matches!(view.target, GraphicsTarget::Recording(_)) {
            // The eventual destination determines which pixels are connected.
            return unsupported("destination flood fill during metafile recording", mode);
        }
        if matches!(self.state.brush, EmfBrush::Null) {
            return Ok(());
        }
        let (x, y) = matrix_transform_pt(&view.device_transform(), start.x, start.y);
        require(x.is_finite() && y.is_finite())?;
        let (x, y) = (x.round() as i32, y.round() as i32);
        let (l, t, right, bottom) = target_bounds(&view.target);
        let mut area = RegionData::from_rect(l, t, right, bottom);
        if let Some(clip) = &view.clip {
            area = RegionData::intersect(&area, clip).ok_or(OOM)?;
        }
        if !area.pt_in_region(x, y) {
            return Ok(());
        }
        // Compute connectivity before drawing. An opaque brush can contain
        // the very color being tested, and transparent hatches leave holes.
        let mut mask = FloodMask::new(area.extents)?;
        match &view.target {
            GraphicsTarget::Image(entry) => {
                let img = entry.lock().unwrap_or_else(|e| e.into_inner());
                if img.lock_state.is_some() {
                    return Err(STATUS_OBJECT_BUSY);
                }
                let fmt = img.format;
                let row_len = min_row_bytes(img.width, pixel_format_bpp(fmt).ok_or(INVALID)?)
                    .ok_or(INVALID)?;
                if let PixelBacking::External { scan0, stride } = &img.backing {
                    require(pixels::rows(*scan0, *stride, img.height, row_len, true))?;
                }
                let mut row = texture::zero_bytes(row_len)?;
                // Compare at destination precision. For indexed DIBs a
                // physical DIBINDEX can select one of two identical colors.
                let key = |row: &[u8], x: usize| -> R<u32> {
                    if indexed::is_indexed(fmt) {
                        Ok(indexed::get(fmt, row, x).ok_or(INVALID)? as u32)
                    } else {
                        Ok(decode_image_pixel(&img, row, x).ok_or(INVALID)? & 0x00ff_ffff)
                    }
                };
                let target = if indexed::is_indexed(fmt) && reference >> 16 == 0x10ff {
                    let index = reference & 0xffff;
                    if (index as usize) < img.palette.entries.len() {
                        index
                    } else {
                        0
                    }
                } else {
                    let mut encoded = [0; 8];
                    require(encode_image_pixel(
                        fmt,
                        &img.palette,
                        &mut encoded,
                        0,
                        color,
                    ))?;
                    key(&encoded, 0)?
                };
                let mut cached = None;
                mask.populate(&area, |x, y| {
                    if cached != Some(y) {
                        if !read_scanline(&img, y as u32, row_len, &mut row) {
                            return Err(STATUS_GENERIC_ERROR);
                        }
                        cached = Some(y);
                    }
                    Ok((key(&row, x as usize)? == target) == surface)
                })?;
            }
            GraphicsTarget::Hdc(dc) => {
                let target = argb_to_colorref(color);
                mask.populate(&area, |x, y| {
                    let px = unsafe { gdi32::GetPixel(*dc, x, y) };
                    // GetPixel rejects pixels outside the DC's own clip.
                    Ok(px != u32::MAX && ((px == target) == surface))
                })?;
            }
            GraphicsTarget::Recording(_) => return Err(STATUS_WRONG_STATE),
        }
        let connected = mask.connected(x, y)?;
        if connected.rects.is_empty() {
            // PlayEnhMetaFileRecord keeps going when ExtFloodFill has no
            // interior at the seed.
            return Ok(());
        }
        let region = GdiObject(gdi32::alloc_region(connected));
        let shape = Object::create(Kind::Region, |out| unsafe {
            GdipCreateRegionHrgn(region.0, out)
        })?;
        let saved = p.state();
        let mut device = saved.clone();
        device.world_transform = MATRIX_IDENTITY;
        p.set_state(device);
        let result = (|| {
            // Pattern creation must see the same device transform as painting.
            let brush = self.state.brush.create(p, &self.state)?.ok_or(INVALID)?;
            self.draw_rop(p, None, |g| unsafe { GdipFillRegion(g, brush.h, shape.h) })
        })();
        p.set_state(saved);
        result
    }

    fn invert(&self, p: &Playback, region: RegionData, operation: u32) -> R {
        let view = p
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_view();
        if matches!(&view.target, GraphicsTarget::Recording(_)) {
            // An EMF+ drawing command cannot read the eventual destination.
            return unsupported("destination inversion during metafile recording", operation);
        }
        let (l, t, right, bottom) = target_bounds(&view.target);
        if l >= right || t >= bottom {
            return Ok(());
        }
        let mut area = RegionData::intersect(&region, &RegionData::from_rect(l, t, right, bottom))
            .ok_or(OOM)?;
        if let Some(clip) = &view.clip {
            area = RegionData::intersect(&area, clip).ok_or(OOM)?;
        }
        if area.rects.is_empty() {
            return Ok(());
        }
        let image = match &view.target {
            GraphicsTarget::Hdc(hdc) => {
                let rgn = GdiObject(gdi32::alloc_region(area));
                if rgn.0 == 0 || unsafe { gdi32::InvertRgn(*hdc, rgn.0) } == 0 {
                    return Err(STATUS_GENERIC_ERROR);
                }
                return Ok(());
            }
            GraphicsTarget::Image(image) => image,
            GraphicsTarget::Recording(_) => return Err(STATUS_WRONG_STATE),
        };
        let mut image = image.lock().unwrap_or_else(|e| e.into_inner());
        if image.lock_state.is_some() {
            return Err(STATUS_OBJECT_BUSY);
        }
        let fmt = image.format;
        let depth = pixel_format_bpp(fmt).ok_or(INVALID)?;
        let row_len = min_row_bytes(image.width, depth).ok_or(INVALID)?;
        if let PixelBacking::External { scan0, stride } = &image.backing {
            require(pixels::rows(*scan0, *stride, image.height, row_len, true))?;
        }
        let mut row = texture::zero_bytes(row_len)?;
        // GDI's region contains disjoint horizontal bands. Process each row
        // once and write only the affected spans, keeping alpha intact.
        for band in area
            .rects
            .chunk_by(|a, b| a.top == b.top && a.bottom == b.bottom)
        {
            for y in band[0].top as u32..band[0].bottom as u32 {
                if !read_scanline(&image, y, row_len, &mut row) {
                    return Err(STATUS_GENERIC_ERROR);
                }
                for rect in band {
                    let (left, right) = (rect.left as usize, rect.right as usize);
                    for x in left..right {
                        let ok = if depth > 32 {
                            let [b, g, r, a] = convert::read_wide(fmt, &row, x).ok_or(INVALID)?;
                            convert::write_wide(fmt, &mut row, x, [!b, !g, !r, a])
                        } else {
                            let rgb =
                                decode_image_pixel(&image, &row, x).ok_or(INVALID)? ^ 0x00ff_ffff;
                            encode_image_pixel(fmt, &image.palette, &mut row, x, rgb)
                        };
                        if !ok {
                            return Err(INVALID);
                        }
                    }
                    let start = left * depth as usize / 8;
                    let end = (right * depth as usize).div_ceil(8);
                    if !pixels::write_span(&mut image, y, start, &row[start..end]) {
                        return Err(STATUS_GENERIC_ERROR);
                    }
                }
            }
        }
        Ok(())
    }

    fn region(&self, p: &mut Playback, ty: u32, mut r: Reader<'_>) -> R {
        if ty != 75 {
            r.bytes(16)?;
        }
        let len = r.u32()? as usize;
        let mode = if ty == 75 { region_mode(r.u32()?)? } else { 0 };
        let brush = if matches!(ty, 71 | 72) {
            let EmfObject::Brush(b) = self.get_object(p, r.u32()?)? else {
                return Err(INVALID);
            };
            b
        } else {
            self.state.brush.clone()
        };
        let frame = if ty == 72 {
            Some((r.i32()?, r.i32()?))
        } else {
            None
        };
        let data = r.bytes(len)?;
        r.end()?;
        if ty == 75 && len == 0 && mode == 0 {
            return p.change_clip(|g| unsafe { GdipResetClip(g) });
        }
        let mut header = Reader(data);
        require(header.u32()? == 32 && header.u32()? == 1)?;
        let (n, bytes) = (header.u32()? as usize, header.u32()? as usize);
        require(n <= MAX_VERTICES && len == 32 + n * 16 && (bytes == 0 || bytes == 16 * n))?;
        // EXTSELECTCLIPRGN records are already in the metafile's reference
        // device space. InvertRgn also needs a device-space region. Fills
        // and frames instead apply the logical transform during drawing.
        let device = p.state().world_transform;
        let transform = match ty {
            75 => self.original.world_transform.as_ptr().cast(),
            73 => device.as_ptr().cast(),
            _ => std::ptr::null(),
        };
        let mut region =
            GdiObject(unsafe { gdi32::ExtCreateRegion(transform, len as u32, data.as_ptr()) });
        require(region.0 != 0)?;
        if ty == 73 {
            return self.invert(p, gdi32::snapshot_region(region.0).ok_or(INVALID)?, ty);
        }
        if ty == 75 {
            return p.change_clip(|g| unsafe { GdipSetClipHrgn(g, region.0, mode) });
        }
        let Some(brush) = brush.create(p, &self.state)? else {
            return Ok(());
        };
        if let Some((w, h)) = frame {
            region = region.frame(w, h)?;
        }
        let shape = Object::create(Kind::Region, |out| unsafe {
            GdipCreateRegionHrgn(region.0, out)
        })?;
        self.draw_rop(p, None, |g| unsafe { GdipFillRegion(g, brush.h, shape.h) })
    }

    fn gradient(&self, p: &Playback, mut r: Reader<'_>) -> R {
        r.bytes(16)?;
        let (n, count, mode) = (r.u32()? as usize, r.u32()? as usize, r.u32()?);
        let step = if mode == 2 { 3 } else { 2 };
        require(n > 0 && count > 0 && mode <= 2 && r.0.len() == 16 * n + 4 * step * count)?;
        let mut vertices = reserve(n)?;
        let mut mesh = reserve(count * step)?;
        let mut view = p
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_view();
        let matrix = view.device_transform();
        for _ in 0..n {
            let point = r.point(false)?;
            let (x, y) = matrix_transform_pt(&matrix, point.x, point.y);
            require(x.abs() <= (1 << 26) as f32 && y.abs() <= (1 << 26) as f32)?;
            // TRIVERTEX alpha is ignored by GradientFill. Mark only touched
            // pixels opaque so untouched parts of a triangle remain holes.
            vertices.push([
                x.round() as i32 as u32,
                y.round() as i32 as u32,
                r.u32()?,
                (r.u32()? & 0xffff) | 0xff00_0000,
            ]);
        }
        let (mut l, mut t, mut right, mut bottom) = target_bounds(&view.target);
        if let Some(clip) = view.clip.as_ref() {
            l = l.max(clip.extents.left);
            t = t.max(clip.extents.top);
            right = right.min(clip.extents.right);
            bottom = bottom.min(clip.extents.bottom);
        }
        let (mut x0, mut y0, mut x1, mut y1) = (right, bottom, l, t);
        let mut work = 1u64 << 28;
        for _ in 0..count {
            let (mut a, mut b, mut c, mut d) = (right, bottom, l, t);
            for _ in 0..step {
                let index = r.u32()?;
                let v = vertices.get(index as usize).ok_or(INVALID)?;
                let (x, y) = (v[0] as i32, v[1] as i32);
                a = a.min(x);
                b = b.min(y);
                c = c.max(x);
                d = d.max(y);
                mesh.push(index);
            }
            let (a, b, c, d) = (a.max(l), b.max(t), c.min(right), d.min(bottom));
            if a < c && b < d {
                work = work
                    .checked_sub(u64::from(a.abs_diff(c)) * u64::from(b.abs_diff(d)))
                    .ok_or(OOM)?;
                x0 = x0.min(a);
                y0 = y0.min(b);
                x1 = x1.max(c);
                y1 = y1.max(d);
            }
        }
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        for v in &mut vertices {
            v[0] = (v[0] as i32).checked_sub(x0).ok_or(INVALID)? as u32;
            v[1] = (v[1] as i32).checked_sub(y0).ok_or(INVALID)? as u32;
        }
        let (w, h) = (x0.abs_diff(x1), y0.abs_diff(y1));
        let mut pixels = GdiSurface::render(w, h, &vertices, &mesh, mode)?;
        if let Some(effects) = attributes::effects(p.attrs_handle(), 2)? {
            for px in &mut pixels {
                if *px >> 24 != 0 {
                    *px = effects.apply(*px);
                }
            }
        }
        view.world_transform = MATRIX_IDENTITY;
        view.page_unit = UNIT_PIXEL;
        view.page_scale = 1.0;
        view.interpolation_mode = INTERPOLATION_MODE_NEAREST_NEIGHBOR;
        view.pixel_offset = 0;
        view.compositing_mode = 0;
        check(draw_argb_snapshot_on_graphics(
            &view, w, h, &pixels, x0 as f32, y0 as f32, w as f32, h as f32, 0.0, 0.0, w as f32,
            h as f32, None,
        ))
    }

    fn mask_blt(&self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        let payload = r.0;
        r.bytes(16)?;
        let (dst, op, src) = if ty == 78 {
            let point = r.point(false)?;
            let size = r.point(false)?;
            let op = r.u32()?;
            let origin = r.point(false)?;
            let rect = GpRectF {
                x: point.x,
                y: point.y,
                width: size.x,
                height: size.y,
            };
            (
                rect_points(rect),
                op,
                GpRectF {
                    x: origin.x,
                    y: origin.y,
                    ..rect
                },
            )
        } else {
            let dst = [r.point(false)?, r.point(false)?, r.point(false)?];
            let point = r.point(false)?;
            let size = r.point(false)?;
            let src = GpRectF {
                x: point.x,
                y: point.y,
                width: size.x,
                height: size.y,
            };
            (dst, 0xaacc_0020, src)
        };
        let source_transform = r.matrix()?;
        if source_transform[1] != 0.0 || source_transform[2] != 0.0 {
            return unsupported("rotated EMR mask source transform", ty);
        }
        let _background = r.u32()?;
        let usage = r.u32()?;
        let source = Offsets::read(&mut r)?;
        let mask_origin = POINT {
            x: r.i32()?,
            y: r.i32()?,
        };
        let mask_usage = r.u32()?;
        let mask = Offsets::read(&mut r)?;
        let fixed = payload.len() - r.0.len();
        let source = source.optional(payload, fixed)?;
        let mask = mask.optional(payload, fixed)?;
        if let (Some((info, bits)), Some((mask_info, mask_bits))) = (source, mask) {
            for a in [info, bits] {
                for b in [mask_info, mask_bits] {
                    let (x, y) = (a.as_ptr() as usize, b.as_ptr() as usize);
                    require(x + a.len() <= y || y + b.len() <= x)?;
                }
            }
        }
        let mask = if let Some((info, bits)) = mask {
            GdiObject(dib::mask_bitmap(info, bits, mask_usage)?)
        } else {
            GdiObject(0)
        };
        let blt = EmfBlt {
            ty,
            op,
            dst,
            src,
            source_transform,
            mask,
            mask_origin,
        };
        let image = if blt.codes().into_iter().any(EmfBlt::uses_source) {
            let (info, bits) = source.ok_or(INVALID)?;
            let header = self.state.dib_header(info, usage)?;
            let bitmap = dib::record_bitmap(&header, bits, false, 255, None)?;
            if bitmap.sparse {
                return unsupported("sparse RLE with a transfer mask", ty);
            }
            Some(bitmap.image)
        } else {
            None
        };
        blt.execute(p, &self.state, image.as_ref())
    }

    fn pattern_blt(&self, p: &Playback, op: u32, dst: GpRectF) -> R {
        let op = op & 0x00ff_ffff;
        if !matches!(op, 0x0055_0009 | 0x0000_0042 | 0x00ff_0062 | 0x00f0_0021) {
            return EmfBlt::regular(76, op, dst, GpRectF::default()).execute(p, &self.state, None);
        }
        let dst = self.edge_rect(p, dst)?;
        let brush = match op {
            0x0055_0009 => {
                let m = p.state().world_transform;
                let points = rect_points(dst).map(|v| {
                    let (x, y) = matrix_transform_pt(&m, v.x, v.y);
                    GpPointF { x, y }
                });
                return self.invert(p, destination(points, &m)?, op);
            }
            0x0000_0042 => Object::solid(0xff00_0000)?,
            0x00ff_0062 => Object::solid(0xffff_ffff)?,
            0x00f0_0021 => {
                // BS_NULL draws no pattern. Brush-independent operations
                // still take effect, including DSTINVERT and BLACKNESS.
                let Some(brush) = self.state.brush.create(p, &self.state)? else {
                    return Ok(());
                };
                brush
            }
            _ => return Err(INVALID),
        };
        check(unsafe {
            gdip_fill_rectangle_impl(p.graphics, brush.h, dst.x, dst.y, dst.width, dst.height)
        })
    }
    fn blit(&self, p: &Playback, ty: u32, mut r: Reader<'_>) -> R {
        const SRCCOPY: u32 = 0x00cc_0020;
        let payload = r.0;
        r.bytes(16)?;
        let dest = r.point(false)?;
        let dib = matches!(ty, 80 | 81);
        let mut scans = None;
        let (mut dst, mut src, op, usage, offsets) = if dib {
            let pt = r.point(false)?;
            let size = r.point(false)?;
            let offsets = Offsets::read(&mut r)?;
            let usage = r.u32()?;
            let (op, extent) = if ty == 80 {
                scans = Some((r.u32()?, r.u32()?));
                (SRCCOPY, size)
            } else {
                (r.u32()?, r.point(false)?)
            };
            let src = GpRectF {
                x: pt.x,
                y: pt.y,
                width: size.x,
                height: size.y,
            };
            let dst = GpRectF {
                x: dest.x,
                y: dest.y,
                width: extent.x,
                height: extent.y,
            };
            (dst, src, op, usage, offsets)
        } else {
            let extent = r.point(false)?;
            let op = r.u32()?;
            let pt = r.point(false)?;
            let matrix = r.matrix()?;
            let _background = r.u32()?;
            let usage = r.u32()?;
            let offsets = Offsets::read(&mut r)?;
            let size = if ty == 76 { extent } else { r.point(false)? };
            let dst = GpRectF {
                x: dest.x,
                y: dest.y,
                width: extent.x,
                height: extent.y,
            };
            if !matches!(ty, 114 | 116) && !EmfBlt::uses_source((op >> 16) as u8) {
                return self.pattern_blt(p, op, dst);
            }
            if matrix[1] != 0.0 || matrix[2] != 0.0 {
                return unsupported("rotated EMR source transform", ty);
            }
            let (x, y) = matrix_transform_pt(&matrix, pt.x, pt.y);
            let src = GpRectF {
                x,
                y,
                width: size.x * matrix[0],
                height: size.y * matrix[3],
            };
            (dst, src, op, usage, offsets)
        };
        // Wine's META_BITBLT expands the old WORD form with MAKELONG(0,
        // rop). Its 0xcc truth table is still a source copy. Restore the
        // standard low word at playback, keeping the original record bytes
        // and layout flags intact. Otherwise the generic Boolean blitter
        // preserves destination alpha, which is zero on a recording tile.
        let op = if ty == 76 && op & 0x00ff_ffff == 0x00cc_0000 {
            op | SRCCOPY
        } else {
            op
        };
        let (pixel_alpha, opacity, key) = match ty {
            114 => {
                require(
                    op & 0xfe00_ffff == 0
                        && src.width > 0.0
                        && src.height > 0.0
                        && dst.width > 0.0
                        && dst.height > 0.0,
                )?;
                (op >> 24 != 0, (op >> 16) as u8, None)
            }
            116 => (false, 255, Some(argb(op))),
            _ if EmfBlt::uses_source((op >> 16) as u8) => (false, 255, None),
            _ => return self.pattern_blt(p, op, dst),
        };
        let (header, bits) = offsets.slices(payload, payload.len() - r.0.len())?;
        let header = self.state.dib_header(header, usage)?;
        let dib::RecordBitmap {
            image,
            bottom_up,
            sparse,
        } = if let Some((start, lines)) = scans {
            dib::record_scans(&header, bits, start, lines, &mut src)?
        } else {
            dib::record_bitmap(&header, bits, pixel_alpha, opacity, key)?
        };
        if scans.is_some() {
            // Only the origin is logical. The transfer dimensions in
            // SetDIBitsToDevice are device pixels, even on a mapped DC.
            let (x, y) = matrix_transform_pt(&p.state().world_transform, dst.x, dst.y);
            require(x.is_finite() && y.is_finite())?;
            let left = src.x.max(0.0);
            let top = src.y.max(0.0);
            let right = (src.x + src.width).min(image.width as f32);
            let bottom = (src.y + src.height).min(image.height as f32);
            if left >= right || top >= bottom {
                return Ok(());
            }
            dst.x = if self.state.layout & 1 != 0 {
                x.round() + 1. - dst.width
            } else {
                x.round()
            } + left
                - src.x;
            dst.y = y.round() + top - src.y;
            dst.width = right - left;
            dst.height = bottom - top;
            src = GpRectF {
                x: left,
                y: top,
                ..dst
            };
        } else if dib {
            let origin =
                src.x == 0.0 && src.y == 0.0 && src.width == dst.width && src.height == dst.height;
            if bottom_up || ty == 81 && !origin {
                src.y = image.height as f32 - src.y - src.height;
            }
        }
        if matches!(ty, 76 | 77 | 81) {
            let m = p.state().world_transform;
            let reduce = self.state.stretch_mode <= 2
                && m[1] == 0.0
                && m[2] == 0.0
                && (src.width.abs() > (m[0] * dst.width).abs()
                    || src.height.abs() > (m[3] * dst.height).abs());
            if op & 0x00ff_ffff != SRCCOPY || reduce {
                if sparse {
                    return unsupported("sparse RLE with a logical or reducing transfer", op);
                }
                return EmfBlt::regular(ty, op, dst, src).execute(p, &self.state, Some(&image));
            }
        }
        let image = Object {
            h: insert_image(image) as Handle,
            kind: Kind::Image,
            cost: 0,
        };
        let saved = p.state();
        let mut view = saved.clone();
        view.compositing_mode = if sparse || matches!(ty, 114 | 116) {
            0
        } else {
            1
        };
        // These records use the private DC's stretch mode, never the
        // caller's GDI+ interpolation hints. AlphaBlend and TransparentBlt
        // use COLORONCOLOR so edge pixels retain their original masks.
        view.interpolation_mode =
            if self.state.stretch_mode == 4 && !matches!(ty, 80 | 114 | 116) && !sparse {
                3
            } else {
                INTERPOLATION_MODE_NEAREST_NEIGHBOR
            };
        if scans.is_some() {
            view.world_transform = MATRIX_IDENTITY;
        } else if self.state.layout & 1 != 0 {
            // Blits use edge geometry. LAYOUT_BITMAPORIENTATIONPRESERVED
            // and NOMIRRORBITMAP keep the texels in left-to-right order.
            view.world_transform[4] += 1.;
            if self.state.layout & 8 != 0 || (!matches!(ty, 114 | 116) && op & 0x8000_0000 != 0) {
                dst.x += dst.width;
                dst.width = -dst.width;
            }
        }
        p.set_state(view);
        let result = image_ops::draw(
            p.graphics,
            image.h,
            rect_points(dst),
            src,
            UNIT_PIXEL,
            p.attrs_handle(),
        );
        p.set_state(saved);
        check(result)
    }

    fn play(&mut self, p: &mut Playback, ty: u32, mut r: Reader<'_>) -> R {
        match ty {
            1 => {
                require(r.0.len() >= 80)?;
                r.bytes(32)?;
                require(r.u32()? == 0x464d_4520)?;
                r.bytes(28)?;
                let (res, mm) = (r.point(false)?, r.point(false)?);
                if res.x > 0.0 && res.y > 0.0 && mm.x > 0.0 && mm.y > 0.0 {
                    self.device = Some((res, mm));
                }
                Ok(())
            }
            2..=8 | 85..=91 => self.poly(p, ty, r),
            56 | 92 => self.poly_draw(p, ty == 92, r),
            9..=12 | 17 | 31 | 32 | 35 | 36 | 115 => self.mapping(p, ty, r),
            13 => {
                let (x, y) = (r.i32()?, r.i32()?);
                r.end()?;
                check(unsafe { GdipSetRenderingOrigin(p.graphics, x, y) })
            }
            14 => require(r.0.len() >= 12),
            15 => self.pixel(p, r),
            16 | 18..=22 | 24 | 25 | 57 | 58 => self.mode(ty, r),
            26 => {
                let q = r.point(false)?;
                r.end()?;
                p.change_clip(|g| unsafe { region::gdip_translate_clip(g, q.x, q.y) })
            }
            27 | 54 => self.line(p, ty, r),
            28 => {
                r.end()?;
                self.state.meta_clip = p.state().clip;
                p.clip = None;
                Ok(())
            }
            29 | 30 => {
                let rect = r.bounds(false)?;
                r.end()?;
                p.clip_rect(self.edge_rect(p, rect)?, if ty == 29 { 4 } else { 1 })
            }
            33 | 34 => self.save(p, ty, r),
            37..=40 | 82 | 93..=95 => self.object(p, ty, r),
            48..=52 => self.palette(p, ty, r),
            53 => self.flood(p, r),
            83 | 84 | 96 | 97 | 108 => self.text_out(p, ty, r),
            41 | 45..=47 | 55 => self.arc(p, ty, r),
            42..=44 => self.rect(p, ty, r),
            59..=68 => self.path_op(p, ty, r),
            70 => match metafile::parse_comment(r.0)? {
                metafile::Comment::Ignore => Ok(()),
                metafile::Comment::Metadata(data) => p.comment(data),
                metafile::Comment::Picture { data, src, dst } => {
                    // Public MULTIFORMATS embeds an independent image. The
                    // nested traversal gets its own object table and restored
                    // transform, bounded by the shared session depth limit.
                    let mut bytes = texture::zero_bytes(data.len())?;
                    bytes.copy_from_slice(data);
                    let image =
                        Object::create(Kind::Image, |out| unsafe { metafile::load(bytes, out) })?;
                    check(image_ops::draw(
                        p.graphics,
                        image.h,
                        rect_points(dst),
                        src,
                        UNIT_PIXEL,
                        p.attrs_handle(),
                    ))
                }
            },
            71..=75 => self.region(p, ty, r),
            76 | 77 => {
                // GdipPlayMetafileRecord selects HALFTONE on the playback
                // DC before BitBlt and StretchBlt. A subsequent RestoreDC
                // recovers the previous mode, independent of GDI+ settings.
                let saved = std::mem::replace(&mut self.state.stretch_mode, 4);
                let result = self.blit(p, ty, r);
                if result.is_err() {
                    self.state.stretch_mode = saved;
                }
                result
            }
            80 | 81 | 114 | 116 => self.blit(p, ty, r),
            78 | 79 => self.mask_blt(p, ty, r),
            118 => self.gradient(p, r),
            120 => self.justify(r),
            _ => unsupported("EMR type", ty),
        }
    }
}

// Iterative four-neighbor fill. Each eligible horizontal run is removed
// from the mask when enqueued, so diagonal adjacency cannot join components
// and the work queue cannot repeatedly schedule the same run.
struct FloodMask {
    bounds: gdi32::GdiRect,
    width: usize,
    data: Vec<u8>,
}
impl FloodMask {
    fn new(bounds: gdi32::GdiRect) -> R<Self> {
        let width = bounds.right.checked_sub(bounds.left).ok_or(OOM)?;
        let height = bounds.bottom.checked_sub(bounds.top).ok_or(OOM)?;
        require(width > 0 && height > 0)?;
        let width = width as usize;
        let len = width
            .checked_mul(height as usize)
            .filter(|&n| n <= MAX_RECORD)
            .ok_or(OOM)?;
        Ok(Self {
            bounds,
            width,
            data: texture::zero_bytes(len)?,
        })
    }
    fn offset(&self, x: i32, y: i32) -> usize {
        (y - self.bounds.top) as usize * self.width + (x - self.bounds.left) as usize
    }
    fn populate(&mut self, area: &RegionData, mut eligible: impl FnMut(i32, i32) -> R<bool>) -> R {
        for band in area
            .rects
            .chunk_by(|a, b| a.top == b.top && a.bottom == b.bottom)
        {
            for y in band[0].top..band[0].bottom {
                for r in band {
                    let start = self.offset(r.left, y);
                    let end = self.offset(r.right, y);
                    for (x, pixel) in (r.left..r.right).zip(&mut self.data[start..end]) {
                        *pixel = eligible(x, y)? as u8;
                    }
                }
            }
        }
        Ok(())
    }

    fn enqueue(&mut self, runs: &mut Vec<gdi32::GdiRect>, x: i32, y: i32) -> R<i32> {
        let i = self.offset(x, y);
        if self.data[i] == 0 {
            return Ok(x + 1);
        }
        if runs.len() >= MAX_VERTICES {
            return Err(OOM);
        }
        runs.try_reserve(1).map_err(|_| OOM)?;
        let (mut left, mut right) = (x, x + 1);
        while left > self.bounds.left && self.data[self.offset(left - 1, y)] != 0 {
            left -= 1;
        }
        while right < self.bounds.right && self.data[self.offset(right, y)] != 0 {
            right += 1;
        }
        let start = self.offset(left, y);
        let end = self.offset(right, y);
        self.data[start..end].fill(0);
        runs.push(gdi32::GdiRect {
            left,
            top: y,
            right,
            bottom: y + 1,
        });
        Ok(right)
    }

    fn connected(mut self, x: i32, y: i32) -> R<RegionData> {
        let mut rects = Vec::new();
        self.enqueue(&mut rects, x, y)?;
        if rects.is_empty() {
            return Ok(RegionData::empty());
        }
        let mut extents = rects[0];
        let mut next = 0;
        while next < rects.len() {
            let row = rects[next];
            next += 1;
            extents.left = extents.left.min(row.left);
            extents.right = extents.right.max(row.right);
            extents.top = extents.top.min(row.top);
            extents.bottom = extents.bottom.max(row.bottom);
            let above = row.top.checked_sub(1).filter(|&y| y >= self.bounds.top);
            let below = (row.bottom < self.bounds.bottom).then_some(row.bottom);
            for y in [above, below].into_iter().flatten() {
                let mut x = row.left;
                while x < row.right {
                    x = self.enqueue(&mut rects, x, y)?;
                }
            }
        }
        // RegionData requires disjoint bands ordered by y then x.
        rects.sort_unstable_by_key(|r| (r.top, r.left));
        Ok(RegionData { rects, extents })
    }
}

// A temporary top-down DIB lets the shared GDI rasterizer perform ROP3,
// mask selection, stretched sampling and gradients. Its coordinates are
// local to the visible rectangle. No state is installed in the caller's DC.
struct GdiSurface {
    hdc: usize,
    bitmap: usize,
    width: usize,
    height: usize,
}
impl Drop for GdiSurface {
    fn drop(&mut self) {
        unsafe {
            if self.hdc != 0 {
                gdi32::DeleteDC(self.hdc);
            }
            if self.bitmap != 0 {
                gdi32::DeleteObject(self.bitmap);
            }
        }
    }
}
impl GdiSurface {
    fn new(width: u32, height: u32) -> R<Self> {
        require(width != 0 && height != 0)?;
        let count = width as usize * height as usize;
        if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM || count > MAX_OWNED_BYTES / 4 {
            return Err(OOM);
        }
        let info = [
            40,
            width,
            (-(height as i32)) as u32,
            0x0020_0001,
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        let mut bits = std::ptr::null_mut();
        unsafe {
            let surface = Self {
                width: width as usize,
                height: height as usize,
                hdc: gdi32::CreateCompatibleDC(0),
                bitmap: gdi32::CreateDIBSection(
                    0,
                    info.as_ptr().cast(),
                    0,
                    &mut bits,
                    std::ptr::null_mut(),
                    0,
                ),
            };
            if surface.hdc == 0 || surface.bitmap == 0 || bits.is_null() {
                return Err(OOM);
            }
            if gdi32::SelectObject(surface.hdc, surface.bitmap) == 0 {
                return Err(STATUS_GENERIC_ERROR);
            }
            Ok(surface)
        }
    }

    // This is a private DIB. Keep the access inside the object lock, and
    // never enter another GDI API from the supplied closure.
    fn bytes<T>(&self, op: impl FnOnce(&mut [u8]) -> T) -> R<T> {
        gdi32::with_bitmap_bits(self.bitmap, |ptr, stride, len| {
            require(stride == self.width * 4 && len >= stride * self.height)?;
            Ok(op(unsafe {
                std::slice::from_raw_parts_mut(ptr, stride * self.height)
            }))
        })
        .ok_or(INVALID)?
    }

    fn from_image(p: &Playback, image: &GpImageObj) -> R<Self> {
        require(image.format == PIXEL_FORMAT_32BPP_ARGB)?;
        let PixelBacking::Owned { bytes, stride } = &image.backing else {
            return Err(INVALID);
        };
        let surface = Self::new(image.width, image.height)?;
        require(*stride == surface.width * 4 && bytes.len() == *stride * surface.height)?;
        let effects = attributes::effects(p.attrs_handle(), 1)?;
        surface.bytes(|dst| {
            dst.copy_from_slice(bytes);
            if let Some(effects) = effects {
                for pixel in dst.chunks_exact_mut(4) {
                    let color = u32::from_le_bytes(pixel.try_into().unwrap());
                    pixel.copy_from_slice(&effects.apply(color).to_le_bytes());
                }
            }
        })?;
        Ok(surface)
    }

    fn render(
        width: u32,
        height: u32,
        vertices: &[[u32; 4]],
        mesh: &[u32],
        mode: u32,
    ) -> R<Vec<u32>> {
        let surface = Self::new(width, height)?;
        surface.bytes(|data| data.fill(0))?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(surface.width * surface.height)
            .map_err(|_| OOM)?;
        let primitives = mesh.len() / if mode == 2 { 3 } else { 2 };
        if unsafe {
            gdi32::GdiGradientFill(
                surface.hdc,
                vertices.as_ptr().cast(),
                vertices.len() as u32,
                mesh.as_ptr(),
                primitives as u32,
                mode,
            )
        } == 0
        {
            return Err(STATUS_GENERIC_ERROR);
        }
        surface.bytes(|data| {
            pixels.extend(
                data.chunks_exact(4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap())),
            );
        })?;
        Ok(pixels)
    }
}

// Snapshot only the visible target bounds, then commit after successful
// rasterization. A destination-dependent operation must reject recording
// targets before entering this helper. For a recording, untouched pixels
// in the transparent tile preserve the future destination.
fn modify_tile(view: &GpGraphicsObj, area: &RegionData, paint: impl FnOnce(&mut [u32]) -> R) -> R {
    let bounds = area.extents;
    let (width, height) = (
        (bounds.right - bounds.left) as u32,
        (bounds.bottom - bounds.top) as u32,
    );
    let count = width as usize * height as usize;
    if count > MAX_RECORD / 4 {
        return Err(OOM);
    }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(count).map_err(|_| OOM)?;
    pixels.resize(count, 0u32);
    match &view.target {
        GraphicsTarget::Image(entry) => {
            let mut image = entry.lock().unwrap_or_else(|e| e.into_inner());
            transfer_image(area, &mut pixels, &mut image, false)?;
            paint(&mut pixels)?;
            transfer_image(area, &mut pixels, &mut image, true)
        }
        GraphicsTarget::Hdc(dc) => {
            transfer_hdc(area, &mut pixels, *dc, false)?;
            paint(&mut pixels)?;
            transfer_hdc(area, &mut pixels, *dc, true)
        }
        GraphicsTarget::Recording(_) => {
            paint(&mut pixels)?;
            let mut render = view.render_view();
            render.compositing_mode = 0;
            render.interpolation_mode = INTERPOLATION_MODE_NEAREST_NEIGHBOR;
            let (l, t, r, b) = (
                bounds.left as f32,
                bounds.top as f32,
                bounds.right as f32,
                bounds.bottom as f32,
            );
            check(recording::image_points(
                &render,
                width,
                height,
                &pixels,
                [(l, t), (r, t), (l, b)],
                GpRectF {
                    x: 0.,
                    y: 0.,
                    width: width as f32,
                    height: height as f32,
                },
                None,
            ))
        }
    }
}

// Four truth-table bits select the pen and destination combinations.
// Coverage is applied separately so untouched transparent texels and
// destination alpha survive bitwise operations.
fn binary_raster(rop: u32, pen: u32, dst: u32) -> u32 {
    let truth = rop - 1;
    let mut value = 0;
    for (n, mask) in [!pen & !dst, !pen & dst, pen & !dst, pen & dst]
        .into_iter()
        .enumerate()
    {
        if truth & (1 << n) != 0 {
            value |= mask;
        }
    }
    value & 0x00ff_ffff
}

fn transfer_image(area: &RegionData, pixels: &mut [u32], image: &mut GpImageObj, store: bool) -> R {
    if image.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let fmt = image.format;
    let depth = pixel_format_bpp(fmt).ok_or(INVALID)?;
    let len = min_row_bytes(image.width, depth).ok_or(INVALID)?;
    if let PixelBacking::External { scan0, stride } = &image.backing {
        require(pixels::rows(*scan0, *stride, image.height, len, true))?;
    }
    let mut row = texture::zero_bytes(len)?;
    let bounds = area.extents;
    let width = (bounds.right - bounds.left) as usize;
    for band in area
        .rects
        .chunk_by(|a, b| a.top == b.top && a.bottom == b.bottom)
    {
        for y in band[0].top..band[0].bottom {
            if !read_scanline(image, y as u32, len, &mut row) {
                return Err(STATUS_GENERIC_ERROR);
            }
            let base = (y - bounds.top) as usize * width;
            for rect in band {
                let mut changed = false;
                for x in rect.left..rect.right {
                    let i = base + (x - bounds.left) as usize;
                    let old = decode_image_pixel(image, &row, x as usize).ok_or(INVALID)?;
                    if !store {
                        pixels[i] = old;
                    } else if pixels[i] != old {
                        // Do not quantize unchanged channels or collapse
                        // duplicate palette entries outside the actual blit.
                        require(encode_image_pixel(
                            fmt,
                            &image.palette,
                            &mut row,
                            x as usize,
                            pixels[i],
                        ))?;
                        changed = true;
                    }
                }
                if changed {
                    let start = rect.left as usize * depth as usize / 8;
                    let end = (rect.right as usize * depth as usize).div_ceil(8);
                    if !pixels::write_span(image, y as u32, start, &row[start..end]) {
                        return Err(STATUS_GENERIC_ERROR);
                    }
                }
            }
        }
    }
    Ok(())
}

fn transfer_hdc(area: &RegionData, pixels: &mut [u32], dc: usize, store: bool) -> R {
    let bounds = area.extents;
    let width = (bounds.right - bounds.left) as usize;
    for rect in &area.rects {
        for y in rect.top..rect.bottom {
            let base = (y - bounds.top) as usize * width;
            for x in rect.left..rect.right {
                let i = base + (x - bounds.left) as usize;
                let old = unsafe { gdi32::GetPixel(dc, x, y) };
                if old == u32::MAX {
                    continue;
                } // Outside the DC's own clip.
                if !store {
                    pixels[i] = argb(old);
                } else if old != argb_to_colorref(pixels[i])
                    && unsafe { gdi32::SetPixelV(dc, x, y, argb_to_colorref(pixels[i])) } == 0
                {
                    return Err(STATUS_GENERIC_ERROR);
                }
            }
        }
    }
    Ok(())
}

// Win32's ROP3 byte is a truth table indexed by pattern, source and
// destination. Check its dependencies before opening optional bitmaps.
// MaskBlt carries a second truth table in the high byte.
struct EmfBlt {
    ty: u32,
    op: u32,
    dst: [GpPointF; 3],
    src: GpRectF,
    source_transform: Matrix,
    mask: GdiObject,
    mask_origin: POINT,
}
impl EmfBlt {
    fn regular(ty: u32, op: u32, dst: GpRectF, src: GpRectF) -> Self {
        Self {
            ty,
            op,
            dst: rect_points(dst),
            src,
            source_transform: MATRIX_IDENTITY,
            mask: GdiObject(0),
            mask_origin: POINT::default(),
        }
    }
    fn codes(&self) -> [u8; 2] {
        let main = (self.op >> 16) as u8;
        let back = if self.mask.0 == 0 {
            main
        } else {
            (self.op >> 24) as u8
        };
        [main, back]
    }
    fn uses_source(op: u8) -> bool {
        (op ^ (op >> 2)) & 0x33 != 0
    }
    fn uses_pattern(op: u8) -> bool {
        (op ^ (op >> 4)) & 0xf != 0
    }

    fn execute(&self, p: &Playback, dc: &DcState, image: Option<&GpImageObj>) -> R {
        let view = p
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_view();
        let recording = matches!(&view.target, GraphicsTarget::Recording(_));
        let codes = self.codes();
        if recording
            && codes
                .iter()
                .any(|&n| !matches!(n, 0 | 0x33 | 0xaa | 0xcc | 0xf0 | 0xff))
        {
            return unsupported(
                "destination raster operation during metafile recording",
                self.op,
            );
        }
        let matrix = view.device_transform();
        let mut points = [POINT::default(); 3];
        for (dest, pt) in points.iter_mut().zip(self.dst) {
            let (x, y) = matrix_transform_pt(&matrix, pt.x, pt.y);
            require(x.abs() <= (1 << 26) as f32 && y.abs() <= (1 << 26) as f32)?;
            dest.x = (x + 0.5).floor() as i32 + i32::from(dc.layout & 1 != 0);
            dest.y = (y + 0.5).floor() as i32;
        }
        if self.ty != 79 && (points[1].y != points[0].y || points[2].x != points[0].x) {
            return unsupported(
                "rotated EMR destination for a rectangular GDI blit",
                self.ty,
            );
        }
        let [a, b, c] = points;
        let fourth = POINT {
            x: b.x + c.x - a.x,
            y: b.y + c.y - a.y,
        };
        if dc.layout & 1 != 0
            && (dc.layout & 8 != 0 || (!matches!(self.ty, 78 | 79) && self.op & 0x8000_0000 != 0))
        {
            points = [b, a, fourth];
        }
        let corners = [a, b, c, fourth];
        let (l, t, right, bottom) = target_bounds(&view.target);
        let x0 = l.max(corners.iter().map(|p| p.x).min().unwrap());
        let y0 = t.max(corners.iter().map(|p| p.y).min().unwrap());
        let x1 = right.min(corners.iter().map(|p| p.x).max().unwrap());
        let y1 = bottom.min(corners.iter().map(|p| p.y).max().unwrap());
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let mut area = RegionData::from_rect(x0, y0, x1, y1);
        if let Some(clip) = &view.clip {
            area = RegionData::intersect(&area, clip).ok_or(OOM)?;
        }
        if area.rects.is_empty() {
            return Ok(());
        }
        let bounds = area.extents;
        for pt in &mut points {
            pt.x -= bounds.left;
            pt.y -= bounds.top;
        }
        let (width, height) = (
            (bounds.right - bounds.left) as u32,
            (bounds.bottom - bounds.top) as u32,
        );
        if width as usize * height as usize > MAX_RECORD / 4 {
            return Err(OOM);
        }
        let source = image
            .map(|img| GdiSurface::from_image(p, img))
            .transpose()?;
        let brush = if codes.into_iter().any(Self::uses_pattern) {
            Some(dc.gdi_brush(p)?)
        } else {
            None
        };
        // Drop the DC before the brush it selects.
        let destination = GdiSurface::new(width, height)?;
        modify_tile(&view, &area, |pixels| {
            destination.bytes(|bytes| {
                for (dst, color) in bytes.chunks_exact_mut(4).zip(pixels.iter()) {
                    dst.copy_from_slice(&color.to_le_bytes());
                }
            })?;
            let h = destination.hdc;
            let src = source.as_ref().map_or(0, |s| s.hdc);
            if self.source_transform != MATRIX_IDENTITY && src != 0 {
                set_device_transform(src, self.source_transform)?;
            }
            unsafe {
                require(gdi32::SetStretchBltMode(h, dc.stretch_mode as i32) != 0)?;
                if let Some(brush) = &brush {
                    let object = if brush.0 == 0 {
                        gdi32::GetStockObject(5)
                    } else {
                        brush.0
                    };
                    require(gdi32::SelectObject(h, object) != 0)?;
                    require(gdi32::SetBkMode(h, if dc.opaque { 2 } else { 1 }) != 0)?;
                    let bg = argb_to_colorref(dc.color(p, dc.background, 2)?);
                    require(gdi32::SetBkColor(h, bg) != u32::MAX)?;
                    require(
                        gdi32::SetBrushOrgEx(
                            h,
                            view.origin.0.wrapping_sub(bounds.left),
                            view.origin.1.wrapping_sub(bounds.top),
                            std::ptr::null_mut(),
                        ) != 0,
                    )?;
                }
                let [a, b, c] = points;
                let (w, hgt) = (b.x - a.x, c.y - a.y);
                let GpRectF {
                    x,
                    y,
                    width: sw,
                    height: sh,
                } = self.src;
                require([x, y, sw, sh].iter().all(|v| v.abs() <= (1 << 26) as f32))?;
                let (x, y, sw, sh) = (
                    x.round() as i32,
                    y.round() as i32,
                    sw.round() as i32,
                    sh.round() as i32,
                );
                let POINT { x: mx, y: my } = self.mask_origin;
                let status = match self.ty {
                    79 => gdi32::PlgBlt(h, points.as_ptr(), src, x, y, sw, sh, self.mask.0, mx, my),
                    78 => {
                        require(sw != 0 && sh != 0)?;
                        set_device_transform(
                            h,
                            [
                                w as f32 / sw as f32,
                                0.,
                                0.,
                                hgt as f32 / sh as f32,
                                a.x as f32,
                                a.y as f32,
                            ],
                        )?;
                        gdi32::MaskBlt(h, 0, 0, sw, sh, src, x, y, self.mask.0, mx, my, self.op)
                    }
                    _ if src == 0 => gdi32::PatBlt(h, a.x, a.y, w, hgt, self.op & 0x00ff_ffff),
                    _ => gdi32::StretchBlt(
                        h,
                        a.x,
                        a.y,
                        w,
                        hgt,
                        src,
                        x,
                        y,
                        sw,
                        sh,
                        self.op & 0x00ff_ffff,
                    ),
                };
                if status == 0 {
                    return Err(STATUS_GENERIC_ERROR);
                }
            }
            destination.bytes(|bytes| {
                for (pixel, src) in pixels.iter_mut().zip(bytes.chunks_exact(4)) {
                    *pixel = u32::from_le_bytes(src.try_into().unwrap());
                }
            })?;
            Ok(())
        })
    }
}

fn set_device_transform(dc: usize, matrix: Matrix) -> R {
    require(matrix.iter().all(|v| v.is_finite()))?;
    unsafe {
        require(
            gdi32::SetGraphicsMode(dc, 2) != 0
                && gdi32::SetWorldTransform(dc, matrix.as_ptr().cast()) != 0,
        )
    }
}

struct GdiObject(usize);
impl Drop for GdiObject {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                gdi32::DeleteObject(self.0);
            }
        }
    }
}
impl GdiObject {
    // Frame the union as a whole so internal rectangle edges disappear.
    fn frame(&self, width: i32, height: i32) -> R<Self> {
        let (w, h) = (
            width.checked_abs().ok_or(INVALID)?,
            height.checked_abs().ok_or(INVALID)?,
        );
        let region = gdi32::snapshot_region(self.0).ok_or(INVALID)?;
        let ext = region.extents;
        let mut inside = region.clone();
        if 2 * i64::from(w) >= i64::from(ext.right) - i64::from(ext.left)
            || 2 * i64::from(h) >= i64::from(ext.bottom) - i64::from(ext.top)
        {
            return Ok(Self(gdi32::alloc_region(region)));
        }
        for (dx, dy) in [(w, 0), (-w, 0), (0, h), (0, -h)] {
            if dx == 0 && dy == 0 {
                continue;
            }
            ext.left.checked_add(dx).ok_or(INVALID)?;
            ext.right.checked_add(dx).ok_or(INVALID)?;
            ext.top.checked_add(dy).ok_or(INVALID)?;
            ext.bottom.checked_add(dy).ok_or(INVALID)?;
            let mut offset = region.clone();
            offset.offset(dx, dy);
            inside = RegionData::intersect(&inside, &offset).ok_or(OOM)?;
        }
        let frame = RegionData::subtract(&region, &inside).ok_or(OOM)?;
        Ok(Self(gdi32::alloc_region(frame)))
    }
}

// EMR offsets are relative to the full eight-byte-header record, while
// callbacks receive only the payload. Reject offsets into the fixed fields,
// overlapping spans and sizes that run off the end of the actual buffer.
struct Offsets {
    info: u32,
    info_len: u32,
    bits: u32,
    bits_len: u32,
}
impl Offsets {
    fn read(r: &mut Reader<'_>) -> R<Self> {
        Ok(Self {
            info: r.u32()?,
            info_len: r.u32()?,
            bits: r.u32()?,
            bits_len: r.u32()?,
        })
    }
    fn optional(self, payload: &[u8], fixed: usize) -> R<Option<(&[u8], &[u8])>> {
        if self.info_len == 0 && self.bits_len == 0 {
            return Ok(None);
        }
        require(self.info_len != 0 && self.bits_len != 0)?;
        self.slices(payload, fixed).map(Some)
    }
    fn slices(self, payload: &[u8], fixed: usize) -> R<(&[u8], &[u8])> {
        let span = |offset: u32, len: u32| -> R<std::ops::Range<usize>> {
            let start = (offset as usize).checked_sub(8).ok_or(INVALID)?;
            let end = start.checked_add(len as usize).ok_or(INVALID)?;
            require(start >= fixed && end <= payload.len())?;
            Ok(start..end)
        };
        let info = span(self.info, self.info_len)?;
        let bits = span(self.bits, self.bits_len)?;
        require(info.end <= bits.start || bits.end <= info.start)?;
        Ok((&payload[info], &payload[bits]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const VERSION: u32 = 0xdbc0_1002;
    const RED: u32 = 0xffff_0000;
    const GREEN: u32 = 0xff00_ff00;
    const BLUE: u32 = 0xff00_00ff;
    const WHITE: u32 = 0xffff_ffff;
    const HEADER: [u32; 4] = [VERSION, 1, 96, 96];

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().copied().flat_map(u32::to_le_bytes).collect()
    }
    unsafe fn emf() -> Handle {
        #[rustfmt::skip]
        let bytes=words(&[
            1,88,0,0,95,95,0,0,2540,2540,0x464d_4520,0x10000,
            108,2,8,0,0,0,960,960,254,254,
            14,20,0,16,20,
        ]);
        let mut file = null_mut();
        assert_eq!(metafile::load(bytes, &mut file), STATUS_OK);
        file
    }
    fn pack(x: u16, y: u16) -> u32 {
        u32::from(x) | (u32::from(y) << 16)
    }
    fn floats<const N: usize>(values: [f32; N]) -> [u32; N] {
        values.map(f32::to_bits)
    }
    fn rect(size: f32) -> GpRectF {
        GpRectF {
            x: 0.0,
            y: 0.0,
            width: size,
            height: size,
        }
    }
    struct Canvas {
        token: usize,
        image: Handle,
        graphics: Handle,
        file: Handle,
    }
    impl Canvas {
        unsafe fn new() -> Self {
            let token = super::super::tests::start_gdiplus();
            let mut image = null_mut();
            let mut graphics = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    24,
                    24,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut image
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(image, &mut graphics), STATUS_OK);
            Self {
                token,
                image,
                graphics,
                file: emf(),
            }
        }
        fn run(&self, f: impl FnOnce() -> GpStatus) -> GpStatus {
            enumerate(
                self.graphics,
                self.file,
                rect(24.0),
                rect_points(rect(24.0)),
                null(),
                f,
            )
        }
        fn send(&self, ty: u32, flags: u32, data: &[u32]) -> GpStatus {
            let mut unaligned = vec![0x7f];
            unaligned.extend(words(data));
            unsafe {
                GdipPlayMetafileRecord(
                    self.file,
                    ty,
                    flags,
                    (unaligned.len() - 1) as u32,
                    unaligned.as_ptr().add(1),
                )
            }
        }
        fn ok(&self, ty: u32, flags: u32, data: &[u32]) {
            assert_eq!(
                self.send(ty, flags, data),
                STATUS_OK,
                "record {ty:#x}, flags {flags:#x}"
            );
        }
        fn pixel(&self, x: i32, y: i32) -> u32 {
            let mut color = 0;
            assert_eq!(
                unsafe { GdipBitmapGetPixel(self.image, x, y, &mut color) },
                STATUS_OK
            );
            color
        }
        fn state(&self) -> state::GraphicsState {
            get_graphics(self.graphics)
                .unwrap()
                .lock()
                .unwrap()
                .state
                .clone()
        }
    }
    impl Drop for Canvas {
        fn drop(&mut self) {
            unsafe {
                GdipDeleteGraphics(self.graphics);
                GdipDisposeImage(self.file);
                GdipDisposeImage(self.image);
                GdiplusShutdown(self.token);
            }
        }
    }

    #[test]
    fn typed_registration_and_checked_callback_lifetime() {
        let entry: unsafe extern "win64" fn(Handle, u32, u32, u32, *const u8) -> GpStatus =
            GdipPlayMetafileRecord;
        let address = Some(entry as *const ());
        assert_eq!(
            crate::lookup("gdiplus.dll", "GdipPlayMetafileRecord"),
            address
        );
        assert_eq!(crate::lookup_ordinal("gdiplus.dll", 446), address);
        unsafe {
            let c = Canvas::new();
            assert_eq!(c.send(0x4009, 0, &[BLUE]), INVALID);
            let nested = emf();
            assert_eq!(
                c.run(|| {
                    assert_eq!(c.run(|| 99), STATUS_OBJECT_BUSY);
                    assert_eq!(entry(c.file, 0x4009, 0, 4, null()), INVALID);
                    assert_eq!(entry(c.file, 0x4009, 0, 4, 1 as *const u8), INVALID);
                    assert_eq!(entry(c.file, 0x4009, 0, u32::MAX, null()), OOM);
                    assert_eq!(entry(c.file, 0x4002, 0, 0, null()), STATUS_OK);
                    c.ok(0x4008, 0x0101, &[VERSION, 0, BLUE]);
                    assert_eq!(
                        enumerate(
                            c.graphics,
                            nested,
                            rect(8.0),
                            rect_points(rect(8.0)),
                            null(),
                            || {
                                assert_eq!(
                                    play(nested, 0x400a, 0x4000, &words(&[1, 1, 0, pack(1, 1)])),
                                    INVALID
                                );
                                assert_eq!(play(nested, 0x4009, 0, &words(&[GREEN])), STATUS_OK);
                                STATUS_OK
                            }
                        ),
                        STATUS_OK
                    );
                    c.ok(0x400a, 0x4000, &[1, 1, pack(12, 12), pack(3, 3)]);
                    STATUS_OK
                }),
                STATUS_OK
            );
            assert_eq!(GdipDisposeImage(nested), STATUS_OK);
            assert_eq!(c.send(0x4009, 0, &[RED]), INVALID);
            assert_eq!(c.pixel(2, 3), GREEN);
            assert_eq!(c.pixel(11, 11), 0);
            assert_eq!(c.pixel(13, 13), BLUE);
        }
    }

    #[test]
    fn transformed_clip_and_caller_stack_restored_on_error() {
        unsafe {
            let c = Canvas::new();
            let g = c.graphics;
            let mut state = 0;
            assert_eq!(GdipSaveGraphics(g, &mut state), STATUS_OK);
            assert_eq!(GdipSetClipRectI(g, 4, 5, 9, 11, 0), STATUS_OK);
            assert_eq!(GdipSetInterpolationMode(g, 5), STATUS_OK);
            let original = c.state();
            let dst = rect_points(GpRectF {
                x: 2.0,
                y: 3.0,
                width: 16.0,
                height: 16.0,
            });
            assert_eq!(
                enumerate(g, c.file, rect(8.0), dst, null(), || {
                    c.ok(0x4001, 0, &HEADER);
                    c.ok(0x4009, 0, &[RED]);
                    c.ok(0x4025, 0, &[9]);
                    c.ok(0x402d, 0, &floats([1.0, 1.0]));
                    c.ok(0x4032, 0, &floats([0.0, 0.0, 2.0, 2.0]));
                    c.ok(0x4009, 0, &[GREEN]);
                    c.ok(0x4026, 0, &[9]);
                    c.ok(0x4021, 3, &[]);
                    c.ok(0x400a, 0xc000, &[BLUE, 1, pack(4, 4), pack(4, 4)]);
                    assert_eq!(c.state().world_transform, [2.0, 0.0, 0.0, 2.0, 2.0, 3.0]);
                    assert_eq!(c.send(0x402f, 0, &[f32::NAN.to_bits()]), INVALID);
                    STATUS_GENERIC_ERROR
                }),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(c.pixel(3, 5), 0);
            assert_eq!(c.pixel(5, 6), GREEN);
            assert_eq!(c.pixel(8, 9), RED);
            assert_eq!(c.pixel(11, 13), BLUE);
            assert_eq!(c.pixel(13, 13), 0);
            let restored = c.state();
            assert_eq!(restored.world_transform, original.world_transform);
            assert_eq!(restored.page_unit, original.page_unit);
            assert_eq!(restored.interpolation_mode, 5);
            assert!(restored.clip == original.clip);
            assert_eq!(GdipRestoreGraphics(g, state), STATUS_OK);
            assert!(c.state().clip.is_none());
        }
    }

    #[test]
    fn signed_mode_sentinel_is_distinct_from_unsigned_byte_maximum() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 1, &HEADER);
                for ty in [0x401e, 0x4022, 0x4024] {
                    c.ok(ty, 0xffff, &[]);
                }
                let s = c.state();
                assert_eq!((s.smoothing_mode, s.pixel_offset, s.quality), (-1, -1, -1));
                assert_eq!(c.send(0x401e, 0x1ff, &[]), INVALID);
                assert_eq!(c.send(0x4021, 0xffff, &[]), INVALID);
                c.ok(0x4022, 255, &[]);
                c.ok(0x4024, 255, &[]);
                let s = c.state();
                assert_eq!(
                    (s.smoothing_mode, s.pixel_offset, s.quality),
                    (-1, 255, 255)
                );
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn serialized_effects_use_checked_inline_data_and_leave_source_unchanged() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 0, &HEADER);
                c.ok(
                    0x4008,
                    0x0502,
                    &[
                        VERSION,
                        1,
                        2,
                        1,
                        8,
                        PIXEL_FORMAT_32BPP_ARGB as u32,
                        0,
                        RED,
                        BLUE,
                    ],
                );
                c.ok(0x4021, 5, &[]);
                let draw = |y: u16| {
                    [
                        u32::MAX,
                        2,
                        0,
                        0,
                        2.0f32.to_bits(),
                        1.0f32.to_bits(),
                        3,
                        pack(4, y),
                        pack(6, y),
                        pack(4, y + 1),
                    ]
                };
                assert_eq!(c.send(0x401b, 0x6002, &draw(1)), INVALID);
                let brightness = [0xd3a1_dbe1, 0x4c17_8ec4, 0x97ea_4c9f, 0x3d34_1cad, 8, 32, 0];
                c.ok(0x4038, 0, &brightness);
                assert_eq!(c.send(0x4038, 0, &brightness[..6]), INVALID);
                c.ok(0x401b, 0x6002, &draw(2));
                let mut areas = [
                    0x74d2_9d05,
                    0x4266_69a4,
                    0xc53c_4995,
                    0x32b6_3628,
                    20,
                    1,
                    0,
                    0,
                    1,
                    1,
                ];
                c.ok(0x4038, 0, &areas);
                // A native-sized parameter block must never turn into a caller
                // supplied RECT pointer. Require count * sizeof(RectL) inline.
                areas[4] = 16;
                areas[7] = 1;
                areas[8] = 0;
                assert_eq!(c.send(0x4038, 0, &areas[..9]), INVALID);
                c.ok(0x401b, 0x6002, &draw(4));
                c.ok(0x401b, 0x4002, &draw(6));
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(4, 1), 0);
        assert_eq!(c.pixel(4, 2), 0xffff_2020);
        assert_eq!(c.pixel(5, 2), 0xff20_20ff);
        assert_eq!(c.pixel(4, 4), 0xff00_0000);
        assert_eq!(c.pixel(5, 4), BLUE);
        assert_eq!(c.pixel(4, 6), RED);
        assert_eq!(c.pixel(5, 6), BLUE);
    }

    #[test]
    fn owned_objects_malformed_replacement_and_draw_image_points() {
        let c = unsafe { Canvas::new() };
        let brush_count = brushes().lock().unwrap().len();
        let pen_count = pens().lock().unwrap().len();
        let image_count = images().lock().unwrap().len();
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 0, &HEADER);
                c.ok(0x4008, 0x0102, &[VERSION, 0, RED]);
                assert_eq!(c.send(0x4008, 0x0102, &[VERSION, 0]), INVALID);
                assert_eq!(c.send(0x4008, 0x0140, &[VERSION, 0, BLUE]), INVALID);
                let path = [
                    VERSION,
                    4,
                    0x4000,
                    pack(1, 1),
                    pack(9, 1),
                    pack(9, 9),
                    pack(1, 9),
                    0x8101_0100,
                ];
                c.ok(0x4008, 0x0301, &path);
                assert_eq!(c.send(0x4008, 0x0301, &path[..7]), INVALID);
                assert_eq!(c.send(0x4014, 1, &[1]), INVALID);
                c.ok(0x4014, 1, &[2]);
                c.ok(
                    0x4008,
                    0x0203,
                    &[VERSION, 0, 0, 2, 2.0f32.to_bits(), VERSION, 0, GREEN],
                );
                c.ok(0x4015, 1, &[3]);
                let image = [
                    VERSION,
                    1,
                    2,
                    1,
                    8,
                    PIXEL_FORMAT_32BPP_ARGB as u32,
                    0,
                    BLUE,
                    WHITE,
                ];
                c.ok(0x4008, 0x0504, &image);
                assert_eq!(c.send(0x4008, 0x0504, &image[..8]), INVALID);
                c.ok(0x4021, 5, &[]);
                let mut draw = vec![u32::MAX, 2];
                draw.extend(floats([0.0, 0.0, 2.0, 1.0]));
                draw.push(3);
                draw.extend(floats([12.0, 12.0, 14.0, 12.0, 12.0, 13.0]));
                c.ok(0x401b, 4, &draw);
                assert_eq!(c.send(0x401b, 4, &draw[..12]), INVALID);
                assert_eq!(c.send(0x400a, 0xc000, &[WHITE, u32::MAX, 0, 0]), INVALID);
                assert_eq!(c.send(0x4039, 0, &[]), STATUS_NOT_IMPLEMENTED);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(5, 5), RED);
        assert_eq!(c.pixel(1, 5), GREEN);
        assert_eq!(c.pixel(9, 5), GREEN);
        assert_eq!(c.pixel(12, 12), BLUE);
        assert_eq!(c.pixel(13, 12), WHITE);
        assert_eq!(brushes().lock().unwrap().len(), brush_count);
        assert_eq!(pens().lock().unwrap().len(), pen_count);
        assert_eq!(images().lock().unwrap().len(), image_count);
    }

    #[test]
    fn emf_handles_mapping_paths_and_dual_getdc_suppression() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(17, 0, &[8]);
                c.ok(11, 0, &[2, 2]);
                c.ok(12, 0, &[2, 1]);
                c.ok(9, 0, &[1, 1]);
                c.ok(39, 0, &[1, 0, 0xff, 0]);
                c.ok(37, 0, &[1]);
                c.ok(37, 0, &[0x8000_0008]);
                c.ok(33, 0, &[]);
                c.ok(30, 0, &[1, 1, 3, 3]);
                c.ok(43, 0, &[0, 0, 5, 5]);
                c.ok(34, 0, &[u32::MAX]);
                c.ok(39, 0, &[2, 0, 0xff00, 0]);
                c.ok(37, 0, &[2]);
                c.ok(59, 0, &[]);
                c.ok(
                    86,
                    0,
                    &[
                        0,
                        0,
                        0,
                        0,
                        4,
                        pack(5, 5),
                        pack(8, 5),
                        pack(8, 8),
                        pack(5, 8),
                    ],
                );
                c.ok(60, 0, &[]);
                c.ok(62, 0, &[0, 0, 0, 0]);
                c.ok(40, 0, &[1]);
                assert_eq!(c.send(37, 0, &[1]), INVALID);
                assert_eq!(c.send(86, 0, &[0, 0, 0, 0, u32::MAX]), INVALID);
                c.ok(0x4001, 1, &HEADER);
                c.ok(15, 0, &[20, 20, 0xff]);
                c.ok(0x4004, 0, &[]);
                c.ok(15, 0, &[21, 21, 0xff0000]);
                c.ok(0x4002, 0, &[]);
                c.ok(15, 0, &[22, 22, 0xff]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(3, 4), 0);
        assert_eq!(c.pixel(5, 4), RED);
        assert_eq!(c.pixel(9, 5), 0);
        assert_eq!(c.pixel(14, 14), GREEN);
        assert_eq!(c.pixel(20, 20), 0);
        assert_eq!(c.pixel(21, 21), BLUE);
        assert_eq!(c.pixel(22, 22), 0);
    }

    #[test]
    fn palette_selection_survives_saved_dc_and_uses_logical_indices() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(
                    49,
                    0,
                    &[1, 0x0003_0300, 0x0100_00ff, 0x0000_ff00, 0x00ff_0000],
                );
                c.ok(48, 0, &[1]);
                c.ok(52, 0, &[]);
                assert_eq!(
                    c.send(49, 0, &[1, 0x0001_0300, 0x0200_0001]),
                    STATUS_NOT_IMPLEMENTED
                );
                assert_eq!(
                    c.send(50, 0, &[1, 1, 1, 0x0200_0001]),
                    STATUS_NOT_IMPLEMENTED
                );
                assert_eq!(c.send(50, 0, &[1, 2, 2, 0, 0]), INVALID);
                c.ok(15, 0, &[1, 1, 0x0100_0002]);
                c.ok(37, 0, &[0x8000_0008]);
                c.ok(39, 0, &[2, 0, 0x0100_0000, 0]);
                c.ok(37, 0, &[2]);
                c.ok(43, 0, &[1, 2, 5, 3]);
                // Three WORD indices and two padding bytes. A zero pixel
                // resolves to logical entry 2, not to the bytes after the header.
                #[rustfmt::skip]
            let mut indexed = [
                3,1,32,48,80,4, 40,3,u32::MAX,0x0008_0001,0,4,0,0,3,0,
                2,0x7f7f0001,0x00020100,
            ];
                c.ok(94, 0, &indexed);
                indexed[4] = 76;
                assert_eq!(c.send(94, 0, &indexed), INVALID);
                c.ok(37, 0, &[3]);
                c.ok(13, 0, &[1, 0]);
                c.ok(43, 0, &[1, 5, 6, 6]);
                c.ok(33, 0, &[]);
                c.ok(48, 0, &[0x8000_000f]);
                c.ok(51, 0, &[1, 4]);
                c.ok(50, 0, &[1, 2, 2, 0xffffff, 0xff00ff]);
                c.ok(40, 0, &[1]);
                c.ok(34, 0, &[u32::MAX]);
                c.ok(43, 0, &[1, 8, 6, 9]);
                #[rustfmt::skip]
            let direct = [
                0,0,0,0, 4,11, 0,0,2,1, 80,40,120,4, 2,0x00cc_0020,2,1,
                40,2,u32::MAX,0x0004_0001,0,4,0,0,0,0,0x30,
            ];
                c.ok(81, 0, &direct);
                assert_eq!(c.send(48, 0, &[1]), INVALID);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(1, 1), BLUE);
        assert_eq!(c.pixel(2, 2), RED);
        assert_eq!(c.pixel(1, 5), BLUE);
        assert_eq!(c.pixel(2, 5), RED);
        assert_eq!(c.pixel(3, 5), GREEN);
        assert_eq!(c.pixel(1, 8), WHITE);
        assert_eq!(c.pixel(4, 11), 0xffff00ff);
        assert_eq!(c.pixel(5, 11), RED);
    }

    #[test]
    fn pattern_brush_keeps_device_period_and_monochrome_uses_dc_colors() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(37, 0, &[0x8000_0008]);
                #[rustfmt::skip]
            let mut pattern = [
                2,0,32,40,72,8, 40,2,u32::MAX,0x0020_0001,0,8,0,0,0,0,RED,GREEN,
            ];
                c.ok(94, 0, &pattern);
                pattern.fill(0);
                c.ok(37, 0, &[2]);
                c.ok(35, 0, &floats([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]));
                c.ok(13, 0, &[1, 0]);
                c.ok(43, 0, &[0, 0, 5, 2]);
                c.ok(35, 0, &floats(MATRIX_IDENTITY));
                c.ok(13, 0, &[0, 0]);
                c.ok(
                    93,
                    0,
                    &[
                        3,
                        2,
                        32,
                        40,
                        72,
                        4,
                        40,
                        2,
                        u32::MAX,
                        0x0001_0001,
                        0,
                        4,
                        0,
                        0,
                        0,
                        0,
                        0x40,
                    ],
                );
                c.ok(37, 0, &[3]);
                c.ok(24, 0, &[0x00ff_0000]);
                c.ok(25, 0, &[0x0000_ff00]);
                c.ok(43, 0, &[0, 8, 5, 9]);
                c.ok(24, 0, &[0x0000_00ff]);
                c.ok(43, 0, &[0, 10, 5, 11]);
                #[rustfmt::skip]
            let sparse = [
                4,0,32,48,80,4,40,3,1,0x0008_0001,1,4,0,0,2,0,RED,BLUE,0x01000101,
            ];
                assert_eq!(c.send(94, 0, &sparse), STATUS_NOT_IMPLEMENTED);
                assert_eq!(c.send(37, 0, &[4]), INVALID);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(1, 1), RED);
        assert_eq!(c.pixel(2, 1), GREEN);
        assert_eq!(c.pixel(3, 1), RED);
        assert_eq!(c.pixel(0, 8), BLUE);
        assert_eq!(c.pixel(1, 8), GREEN);
        assert_eq!(c.pixel(0, 10), RED);
        assert_eq!(c.pixel(1, 10), GREEN);
    }

    #[test]
    fn plus_pen_custom_path_and_arrow_caps_are_independent_length_bounded_objects() {
        let c = unsafe { Canvas::new() };
        let mut path = vec![VERSION, 3, 0];
        path.extend(floats([-1., -1., 0., 0., 1., -1.]));
        path.push(0x0081_0100);
        let scale = 1f32.to_bits();
        let miter = 10f32.to_bits();
        let mut custom = vec![
            VERSION,
            0,
            1,
            0,
            0,
            0,
            0,
            0,
            miter,
            scale,
            0,
            0,
            0,
            0,
            (path.len() * 4) as u32,
        ];
        custom.extend(path);
        let mut arrow = vec![VERSION, 1];
        arrow.extend(floats([4., 3., 0.5]));
        arrow.extend([1, 0, 0, 0, miter, scale, 0, 0, 0, 0]);
        let mut pen = vec![
            VERSION,
            0,
            0x1806,
            2,
            2f32.to_bits(),
            255,
            255,
            (custom.len() * 4) as u32,
        ];
        pen.extend_from_slice(&custom);
        pen.push((arrow.len() * 4) as u32);
        pen.extend_from_slice(&arrow);
        pen.extend([VERSION, 0, RED]);
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 0, &HEADER);
                c.ok(0x4008, 0x0901, &custom);
                c.ok(0x4008, 0x0202, &pen);
                pen[7] -= 4;
                assert_eq!(c.send(0x4008, 0x0202, &pen), INVALID);
                custom[2] = 3;
                assert_eq!(c.send(0x4008, 0x0901, &custom), STATUS_NOT_IMPLEMENTED);
                arrow[1] = 8;
                assert_eq!(c.send(0x4008, 0x0901, &arrow), STATUS_NOT_IMPLEMENTED);
                let pen = SESSIONS
                    .with(|m| m.borrow()[&(c.file as usize)].borrow().lookup(2, Kind::Pen))
                    .unwrap();
                let start = Object::create(Kind::Cap, |out| unsafe {
                    GdipGetPenCustomStartCap(pen.h, out)
                })
                .unwrap();
                let end = Object::create(Kind::Cap, |out| unsafe {
                    GdipGetPenCustomEndCap(pen.h, out)
                })
                .unwrap();
                let (mut ty, mut width, mut middle) = (u32::MAX, 0., 0.);
                unsafe {
                    assert_eq!(GdipGetCustomLineCapType(start.h, &mut ty), STATUS_OK);
                    assert_eq!(ty, 0);
                    assert_eq!(GdipGetCustomLineCapType(end.h, &mut ty), STATUS_OK);
                    assert_eq!(ty, 1);
                    assert_eq!(GdipGetAdjustableArrowCapWidth(end.h, &mut width), STATUS_OK);
                    assert_eq!(
                        GdipGetAdjustableArrowCapMiddleInset(end.h, &mut middle),
                        STATUS_OK
                    );
                }
                assert_eq!((width, middle), (4., 0.5));
                c.ok(0x400d, 0x4002, &[2, pack(4, 12), pack(20, 12)]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(10, 12), RED);
        assert!((14..18).any(|x| (8..11).any(|y| c.pixel(x, y) == RED)));
    }

    #[test]
    fn geometric_pen_owns_dib_pattern_and_rejects_embedded_offsets_into_pen() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                #[rustfmt::skip]
            let mut pen = [
                1,52,40,92,8,0x10000,4,5,0,0,0,
                40,2,u32::MAX,0x0020_0001,0,8,0,0,0,0,RED,GREEN,
            ];
                c.ok(95, 0, &pen);
                pen[1] -= 4;
                pen[0] = 2;
                assert_eq!(c.send(95, 0, &pen), INVALID);
                assert_eq!(c.send(37, 0, &[2]), INVALID);
                pen.fill(0);
                c.ok(37, 0, &[1]);
                c.ok(27, 0, &[2, 4]);
                c.ok(54, 0, &[12, 4]);
                // A non-empty custom dash array is mandatory for PS_USERSTYLE.
                assert_eq!(
                    c.send(95, 0, &[2, 0, 0, 0, 0, 0x10007, 1, 0, 0, 0, 0]),
                    INVALID
                );
                c.ok(95, 0, &[2, 0, 0, 0, 0, 0x10207, 1, 0, 0xff0000, 0, 2, 4, 4]);
                c.ok(37, 0, &[2]);
                c.ok(27, 0, &[2, 10]);
                c.ok(54, 0, &[18, 10]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(4, 4), RED);
        assert_eq!(c.pixel(5, 4), GREEN);
        assert_eq!(c.pixel(6, 4), RED);
        assert!((9..=10).any(|y| c.pixel(3, y) == BLUE));
        assert_eq!(c.pixel(8, 10), 0);
    }

    #[test]
    fn mirrored_layout_distinguishes_pixel_positions_from_bitmap_edges() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(33, 0, &[]);
                c.ok(16, 0, &[1]);
                c.ok(37, 0, &[0x8000_000d]);
                assert_eq!(c.send(16, 0, &[]), INVALID);
                c.ok(115, 0, &[1]);
                assert_eq!(c.send(115, 0, &[2]), STATUS_NOT_IMPLEMENTED);
                assert_eq!(c.state().world_transform, [-1., 0., 0., 1., 23., 0.]);
                c.ok(15, 0, &[2, 3, 0xff]);
                #[rustfmt::skip]
            let mut bitmap = [
                0,0,0,0,2,5,0,0,2,1,80,40,120,8,0,0x00cc_0020,2,1,
                40,2,u32::MAX,0x0020_0001,0,8,0,0,0,0,RED,GREEN,
            ];
                c.ok(81, 0, &bitmap);
                c.ok(115, 0, &[9]);
                bitmap[5] = 6;
                c.ok(81, 0, &bitmap);
                c.ok(30, 0, &[2, 7, 3, 8]);
                c.ok(37, 0, &[0x8000_0008]);
                c.ok(43, 0, &[0, 5, 12, 11]);
                c.ok(34, 0, &[u32::MAX]);
                assert_eq!(c.state().world_transform, MATRIX_IDENTITY);
                c.ok(15, 0, &[2, 3, 0xff0000]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(2, 3), BLUE);
        assert_eq!(c.pixel(21, 3), RED);
        assert_eq!(c.pixel(20, 5), GREEN);
        assert_eq!(c.pixel(21, 5), RED);
        assert_eq!(c.pixel(20, 6), RED);
        assert_eq!(c.pixel(21, 6), GREEN);
        assert_eq!(c.pixel(20, 7), 0);
        assert_eq!(c.pixel(21, 7), WHITE);
    }

    #[test]
    fn gradient_mesh_preserves_precision_clip_and_untouched_pixels() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                #[rustfmt::skip]
            let mut rect = [
                0,0,0,0, 2,1,0, 2,1,0xff00,0, 10,5,0,0xff00, 0,1
            ];
                rect[16] = 2;
                assert_eq!(c.send(118, 0, &rect), INVALID);
                assert_eq!(c.pixel(2, 1), 0);
                rect[16] = 1;
                c.ok(118, 0, &rect);
                assert_eq!(c.pixel(2, 1), RED);
                assert_eq!(c.pixel(6, 1), 0xff7f_007f);
                rect[6] = 1;
                c.ok(118, 0, &rect);
                assert_eq!(c.pixel(2, 3), 0xff7f_007f);
                c.ok(15, 0, &[17, 14, 0x00ff_ffff]);
                c.ok(30, 0, &[11, 8, 18, 16]);
                #[rustfmt::skip]
            let triangle = [
                0,0,0,0, 3,1,2, 10,8,0xff00,0, 18,8,0xff00_0000,0,
                10,16,0,0xff00, 0,1,2
            ];
                c.ok(118, 0, &triangle);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(10, 8), 0);
        assert_eq!(c.pixel(12, 10), 0xff7f_3f3f);
        assert_eq!(c.pixel(17, 14), WHITE);
    }

    #[test]
    fn banded_scan_ranges_and_rle_gaps_preserve_unpainted_pixels() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                #[rustfmt::skip]
            let mut band = [
                0,0,0,0, 1,1, 0,0,2,4, 76,40,116,16, 0,1,2,
                40,2,4,0x0020_0001,0,32,0,0,0,0, BLUE, WHITE, RED, GREEN,
            ];
                c.ok(80, 0, &band);
                band[4] = 6;
                band[19] = (-4i32) as u32;
                c.ok(80, 0, &band);
                band[15] = 4;
                assert_eq!(c.send(80, 0, &band), INVALID);
                band[15] = 1;
                band[16] = 3;
                assert_eq!(c.send(80, 0, &band), INVALID);
                band[16] = 0;
                assert_eq!(c.send(80, 0, &band), INVALID);
                c.ok(15, 0, &[13, 7, 0xff0000]); // COLORREF blue
                #[rustfmt::skip]
            let mut rle = [
                0,0,0,0, 12,7, 0,0,3,1, 80,48,128,10, 0,0x00cc_0020,3,1,
                40,3,1,0x0008_0001,1,10,0,0,2,0, RED,GREEN,
                0x0200_0001,0x0101_0001,0x0100,
            ];
                c.ok(81, 0, &rle);
                rle[4] = 18;
                rle[22] = u32::from_le_bytes(*b"YUY2");
                assert_eq!(c.send(81, 0, &rle), STATUS_NOT_IMPLEMENTED);
                rle[22] = 1;
                rle[13] = 9;
                assert_eq!(c.send(81, 0, &rle), INVALID);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(1, 1), 0);
        assert_eq!(c.pixel(1, 2), RED);
        assert_eq!(c.pixel(2, 2), GREEN);
        assert_eq!(c.pixel(1, 3), BLUE);
        assert_eq!(c.pixel(2, 3), WHITE);
        assert_eq!(c.pixel(1, 4), 0);
        assert_eq!(c.pixel(6, 2), BLUE);
        assert_eq!(c.pixel(7, 3), GREEN);
        assert_eq!(c.pixel(12, 7), RED);
        assert_eq!(c.pixel(13, 7), BLUE);
        assert_eq!(c.pixel(14, 7), GREEN);
        assert_eq!(c.pixel(18, 7), 0);
    }

    #[test]
    fn polydraw_validates_bezier_runs_before_appending_and_preserves_dc_after_errors() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(37, 0, &[0x8000_0008]); // NULL_PEN
                c.ok(39, 0, &[1, 0, 0xff, 0]);
                c.ok(37, 0, &[1]);
                assert_eq!(c.send(20, 0, &[17]), INVALID);
                assert_eq!(
                    c.send(70, 0, &[8, 0x43494447, 0x40000004]),
                    STATUS_GENERIC_ERROR
                );
                assert_eq!(
                    c.send(70, 0, &[8, 0x43494447, 0x12345678]),
                    STATUS_NOT_IMPLEMENTED
                );
                c.ok(70, 0, &[3, 0x123456]);
                c.ok(59, 0, &[]);
                #[rustfmt::skip]
            let mut curve = [
                0,0,0,0,6,pack(2,2),pack(10,2),pack(10,5),pack(10,8),pack(10,10),pack(2,10),
                0x04040206,0x0304,
            ];
                curve[11] = 0x05040206;
                assert_eq!(c.send(92, 0, &curve), INVALID);
                curve[11] = 0x04040206;
                c.ok(92, 0, &curve);
                c.ok(56, 0, &[0, 0, 0, 0, 3, 14, 2, 20, 2, 14, 10, 0x00030206]);
                c.ok(60, 0, &[]);
                c.ok(62, 0, &[0, 0, 0, 0]);
                STATUS_OK
            }),
            STATUS_OK
        );
        // A partial append from the malformed record would change the
        // even-odd coverage of the first figure.
        assert_eq!(c.pixel(4, 5), RED);
        assert_eq!(c.pixel(15, 4), RED);
        assert_eq!(c.pixel(17, 9), 0);
    }

    #[test]
    fn disposing_graphics_during_callback_invalidates_playback_target() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                assert_eq!(unsafe { GdipDeleteGraphics(c.graphics) }, STATUS_OK);
                assert_eq!(c.send(0x4009, 0, &[WHITE]), INVALID);
                assert_eq!(c.send(33, 0, &[]), INVALID);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(0, 0), 0);
    }

    #[test]
    fn every_binary_raster_table_uses_pen_and_destination_bit_order() {
        let full = 0x00ff_ffff;
        for mode in 1..=16 {
            for line in 0..4 {
                let pen = if line & 2 != 0 { full } else { 0 };
                let dst = if line & 1 != 0 { full } else { 0 };
                let expected = if (mode - 1) & (1 << line) != 0 {
                    full
                } else {
                    0
                };
                assert_eq!(
                    binary_raster(mode, pen, dst),
                    expected,
                    "ROP2={mode}, line={line}"
                );
            }
        }
    }

    #[test]
    fn xor_fill_uses_coverage_and_preserves_alpha_clip_and_dc_state() {
        let c = unsafe { Canvas::new() };
        let before = 0x8055_aa55;
        for x in 3..8 {
            assert_eq!(
                unsafe { GdipBitmapSetPixel(c.image, x, 5, before) },
                STATUS_OK
            );
        }
        let graphics = graphics_table().lock().unwrap().len();
        assert_eq!(
            c.run(|| {
                c.ok(37, 0, &[0x8000_0008]);
                c.ok(39, 0, &[1, 0, 0xff00, 0]);
                c.ok(37, 0, &[1]);
                c.ok(30, 0, &[4, 4, 7, 7]);
                c.ok(12, 0, &[2, 2]);
                c.ok(20, 0, &[7]); // XORPEN
                c.ok(43, 0, &[0, 0, 6, 6]);
                assert_eq!(c.pixel(5, 5), 0x8055_5555);
                assert_eq!(c.pixel(3, 5), before);
                assert_eq!(c.pixel(7, 5), before);
                c.ok(33, 0, &[]);
                c.ok(20, 0, &[11]); // NOP
                assert_eq!(c.send(20, 0, &[0]), INVALID);
                c.ok(43, 0, &[0, 0, 6, 6]);
                assert_eq!(c.pixel(5, 5), 0x8055_5555);
                c.ok(34, 0, &[u32::MAX]);
                c.ok(43, 0, &[0, 0, 6, 6]);
                assert_eq!(c.pixel(5, 5), before);
                c.ok(20, 0, &[4]); // NOTCOPYPEN
                c.ok(43, 0, &[0, 0, 6, 6]);
                assert_eq!(c.pixel(5, 5), 0x80ff_00ff);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(graphics_table().lock().unwrap().len(), graphics);
    }

    #[test]
    fn bitblt_sets_only_the_private_dc_halftone_mode() {
        let c = unsafe { Canvas::new() };
        let stretch = || {
            SESSIONS.with(|map| {
                map.borrow()[&(c.file as usize)]
                    .borrow()
                    .dc
                    .as_ref()
                    .unwrap()
                    .state
                    .stretch_mode
            })
        };
        assert_eq!(
            unsafe { GdipSetInterpolationMode(c.graphics, 7) },
            STATUS_OK
        );
        assert_eq!(
            c.run(|| {
                c.ok(21, 0, &[2]);
                assert_eq!(stretch(), 2);
                assert_eq!(c.state().interpolation_mode, 7);
                c.ok(33, 0, &[]);
                let mut data = vec![0, 0, 0, 0, 0, 0, 2, 2, 0x0000_0042, 0, 0];
                data.extend(floats(MATRIX_IDENTITY));
                data.extend([0; 6]);
                c.ok(76, 0, &data);
                assert_eq!(stretch(), 4);
                assert_eq!(c.pixel(1, 1), 0xff00_0000);
                c.ok(34, 0, &[u32::MAX]);
                assert_eq!(stretch(), 2);
                assert_eq!(c.send(77, 0, &data), INVALID);
                assert_eq!(stretch(), 2);
                data.extend([2, 2]);
                c.ok(77, 0, &data);
                assert_eq!(stretch(), 4);
                assert_eq!(c.state().interpolation_mode, 7);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.state().interpolation_mode, 7);
    }

    #[test]
    fn legacy_word_bitblt_copies_source_opacity_onto_transparent_targets() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                for (x, op) in [(3, 0x00cc_0000), (4, 0x00cc_0020)] {
                    let mut blt = vec![0, 0, 0, 0, x, 5, 1, 1, op, 0, 0];
                    blt.extend(floats(MATRIX_IDENTITY));
                    blt.extend([0, 0, 100, 40, 140, 4]);
                    blt.extend([40, 1, u32::MAX, 0x0018_0001, 0, 4, 0, 0, 0, 0, 0x00d4_3011]);
                    assert_eq!(c.pixel(x as i32, 5), 0);
                    assert_eq!(c.send(76, 0, &blt[..blt.len() - 1]), INVALID);
                    assert_eq!(c.pixel(x as i32, 5), 0);
                    c.ok(76, 0, &blt);
                    assert_eq!(c.pixel(x as i32, 5), 0xffd4_3011);
                }
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn transfer_rops_combine_patterns_sources_and_destinations_at_device_precision() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(15, 0, &[2, 2, 0xff]);
                c.ok(15, 0, &[3, 2, 0xff00]);
                #[rustfmt::skip]
            let mut stretch=[
                0,0,0,0, 2,2, 0,0,2,1, 80,40,120,8, 0,0x0066_0046,2,1,
                40,2,u32::MAX,0x0020_0001,0,8,0,0,0,0, BLUE,RED,
            ];
                // SRCINVERT combines the source with the actual target pixels.
                c.ok(81, 0, &stretch);
                assert_eq!(c.pixel(2, 2), 0xffff_00ff);
                assert_eq!(c.pixel(3, 2), 0xffff_ff00);
                c.ok(39, 0, &[1, 0, 0xff00, 0]);
                c.ok(37, 0, &[1]);
                // MERGECOPY is (S & P), with no destination color dependency.
                stretch[15] = 0x00c0_00ca;
                stretch[28] = WHITE;
                stretch[29] = RED;
                c.ok(81, 0, &stretch);
                assert_eq!(c.pixel(2, 2), GREEN);
                assert_eq!(c.pixel(3, 2), 0xff00_0000);
                // PATINVERT requires no source DIB. Only touch the clipped side.
                let mut xor = vec![0, 0, 0, 0, 2, 2, 2, 1, 0x005a_0049, 0, 0];
                xor.extend(floats(MATRIX_IDENTITY));
                xor.extend([0; 6]);
                c.ok(33, 0, &[]);
                c.ok(30, 0, &[3, 2, 4, 3]);
                c.ok(76, 0, &xor);
                c.ok(34, 0, &[u32::MAX]);
                assert_eq!(c.pixel(2, 2), GREEN);
                assert_eq!(c.pixel(3, 2), GREEN);
                xor[8] = 0x0066_0046;
                assert_eq!(c.send(76, 0, &xor), INVALID);
                c.ok(37, 0, &[0x8000_0005]); // NULL_BRUSH
                xor[8] = 0x00f0_0021; // PATCOPY
                c.ok(76, 0, &xor);
                assert_eq!(c.pixel(2, 2), GREEN);
                xor[8] = 0x0000_0042; // BLACKNESS
                c.ok(76, 0, &xor);
                assert_eq!(c.pixel(2, 2), 0xff00_0000);
                // Stretch reduction combines all source texels in the cell.
                stretch[15] = 0x00cc_0020;
                stretch[16] = 1;
                stretch[28] = RED;
                stretch[29] = GREEN;
                for (mode, expected) in [(1, 0xff00_0000), (2, 0xffff_ff00)] {
                    c.ok(21, 0, &[mode]);
                    stretch[5] = 4 + mode;
                    c.ok(81, 0, &stretch);
                    assert_eq!(c.pixel(2, stretch[5] as i32), expected);
                }
                assert_eq!(c.send(21, 0, &[0]), INVALID);
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    fn masked_transfer(plg: bool) -> Vec<u32> {
        let fixed = if plg { 140 } else { 128 };
        let mut record = vec![0, 0, 0, 0];
        if plg {
            // Shear the second row one pixel to the right.
            record.extend([8, 8, 10, 8, 10, 10, 0, 0, 2, 2]);
        } else {
            record.extend([2, 3, 2, 2, 0xaacc_0020, 0, 0]);
        }
        record.extend(floats(MATRIX_IDENTITY));
        record.extend([
            0,
            0,
            fixed,
            40,
            fixed + 40,
            16,
            0,
            0,
            0,
            fixed + 56,
            48,
            fixed + 104,
            8,
        ]);
        assert_eq!(record.len() * 4 + 8, fixed as usize);
        record.extend([
            40,
            2,
            (-2i32) as u32,
            0x0020_0001,
            0,
            16,
            0,
            0,
            0,
            0,
            RED,
            GREEN,
            BLUE,
            WHITE,
        ]);
        // Positive-height mask, one DWORD per DIB row. The upper-left
        // and lower-right bits select source, the other two use DSTCOPY.
        record.extend([
            40,
            2,
            2,
            0x0001_0001,
            0,
            8,
            0,
            0,
            0,
            0,
            0,
            0xffffff,
            0x40,
            0x80,
        ]);
        record
    }

    #[test]
    fn mask_and_parallelogram_blits_use_independent_bottom_up_mask_bits() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(15, 0, &[3, 3, 0xff0000]);
                let mut mask = masked_transfer(false);
                mask[26] = 168;
                assert_eq!(c.send(78, 0, &mask), INVALID); // overlaps the source
                mask[26] = 184;
                mask[29] = 4;
                assert_eq!(c.send(78, 0, &mask), INVALID);
                mask[29] = 8;
                // An explicit mask image size cannot escape its own block.
                mask[49] = 12;
                assert_eq!(c.send(78, 0, &mask), INVALID);
                mask[49] = 8;
                assert_eq!(c.pixel(2, 3), 0);
                c.ok(78, 0, &mask);
                c.ok(79, 0, &masked_transfer(true));
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(2, 3), RED);
        assert_eq!(c.pixel(3, 3), BLUE);
        assert_eq!(c.pixel(2, 4), 0);
        assert_eq!(c.pixel(3, 4), WHITE);
        assert_eq!(c.pixel(8, 8), RED);
        assert_eq!(c.pixel(9, 8), 0);
        assert_eq!(c.pixel(9, 9), 0);
        assert_eq!(c.pixel(10, 9), WHITE);
    }

    #[test]
    fn bounded_emr_dib_offsets_orientation_color_key_and_premultiplied_alpha() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                #[rustfmt::skip]
            let mut stretch=[
                0,0,0,0, 2,3, 0,0,2,2, 80,40,120,16, 0,0x00cc_0020,2,2,
                40,2,2,0x0020_0001,0,16,0,0,0,0, BLUE,WHITE,RED,GREEN,
            ];
                c.ok(81, 0, &stretch);
                stretch[10] = 76;
                assert_eq!(c.send(81, 0, &stretch), INVALID);
                stretch[10] = 80;
                stretch[12] = 116;
                assert_eq!(c.send(81, 0, &stretch), INVALID);
                stretch[12] = 120;
                stretch[13] = 15;
                assert_eq!(c.send(81, 0, &stretch), INVALID);
                stretch[13] = u32::MAX;
                assert_eq!(c.send(81, 0, &stretch), INVALID);
                // EMRALPHABLEND with an identity source XFORM, source constant
                // alpha 128 and premultiplied red at alpha 128.
                let mut blend = vec![0, 0, 0, 0, 8, 8, 1, 1, 0x0180_0000, 0, 0];
                blend.extend(floats(MATRIX_IDENTITY));
                blend.extend([0, 0, 108, 40, 148, 4, 1, 1]);
                blend.extend([40, 1, u32::MAX, 0x0020_0001, 0, 4, 0, 0, 0, 0, 0x8080_0000]);
                c.ok(114, 0, &blend);
                blend[4] = 2;
                blend[5] = 3;
                blend[8] = 0x00ff_0000;
                *blend.last_mut().unwrap() = BLUE;
                c.ok(116, 0, &blend);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(2, 3), RED);
        assert_eq!(c.pixel(3, 3), GREEN);
        assert_eq!(c.pixel(2, 4), BLUE);
        assert_eq!(c.pixel(3, 4), WHITE);
        assert_eq!(c.pixel(8, 8), 0x40ff_0000);
    }

    #[test]
    fn unicode_layout_and_odd_driver_glyph_alignment_use_live_fonts() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 0, &HEADER);
                c.ok(
                    0x4008,
                    0x0601,
                    &[
                        VERSION,
                        14.0f32.to_bits(),
                        2,
                        0,
                        0,
                        5,
                        pack(65, 114),
                        pack(105, 97),
                        pack(108, 0),
                    ],
                );
                let mut format = vec![VERSION, 0, 0x409, 0, 0, 0, 0, 0, 0];
                format.extend(floats([1.0 / 6.0, 1.0 / 6.0, 1.03]));
                format.extend([1, 1, 1, 4.0f32.to_bits(), 0, 1]);
                c.ok(0x4008, 0x0702, &format);
                assert_eq!(c.send(0x4008, 0x0702, &format[..16]), INVALID);
                let mut draw = vec![RED, 2, 1];
                draw.extend(floats([0.0, 0.0, 24.0, 24.0]));
                draw.push(pack(65, 0));
                c.ok(0x401c, 0x8001, &draw);
                assert!((0..24).any(|y| (0..24).any(|x| c.pixel(x, y) >> 24 != 0)));
                c.ok(0x4009, 0, &[0]);
                let mut driver = words(&[GREEN, 1, 1, 1]);
                driver.extend(0x51u16.to_le_bytes());
                driver.extend(words(&floats([3.0, 17.0])));
                driver.extend(words(&floats(MATRIX_IDENTITY)));
                driver.extend([0, 0]);
                assert_eq!(
                    play(c.file, 0x4036, 0x8001, &driver[..driver.len() - 3]),
                    INVALID
                );
                assert_eq!(play(c.file, 0x4036, 0x8001, &driver), STATUS_OK);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert!((0..24).any(|y| (0..24).any(|x| c.pixel(x, y) & 0xff00 != 0)));
    }

    #[test]
    fn relative_path_rle_runs_stop_at_exact_logical_point_count() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                let mut path = words(&[VERSION, 4, 0x800]);
                path.extend([1, 1, 8, 0, 0, 8, 0x78, 0]);
                path.extend([0x41, 0, 0x42, 1, 0x41, 0x81, 0, 0]);
                assert_eq!(play(c.file, 0x4008, 0x0304, &path), STATUS_OK);
                for corrupt in [0, 0x40, 0x44, 0xc2] {
                    path[22] = corrupt;
                    assert_eq!(play(c.file, 0x4008, 0x0304, &path), INVALID);
                }
                c.ok(0x4014, 0x8004, &[RED]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(3, 3), RED);
        assert_eq!(c.pixel(10, 7), 0);
    }

    #[test]
    fn polytext_validates_all_runs_before_drawing_and_honors_each_clip() {
        let c = unsafe { Canvas::new() };
        let scale = 1f32.to_bits();
        assert_eq!(
            c.run(|| {
                c.ok(22, 0, &[24]);
                c.ok(24, 0, &[0xff]);
                c.ok(25, 0, &[0xff00]);
                #[rustfmt::skip]
            let mut array = [
                0,0,0,0,2,scale,scale,2,
                2,15,2,120,6, 1,1,10,18,128,
                13,15,2,124,6, 12,1,22,18,136,
                pack(65,66),pack(67,68),6,6,6,6,
            ];
                array[21] = 116;
                assert_eq!(c.send(97, 0, &array), INVALID);
                array[21] = 124;
                array[27] = 140;
                assert_eq!(c.send(97, 0, &array), INVALID);
                assert_eq!(c.pixel(1, 1), 0);
                array[27] = 136;
                c.ok(97, 0, &array);
                for x in [1, 12] {
                    assert_eq!(c.pixel(x, 1), GREEN);
                }
                assert_eq!(c.pixel(10, 1), 0);
                assert_eq!(c.pixel(11, 1), 0);
                array[28] = 0x4241;
                array[29] = 0x4443;
                c.ok(25, 0, &[0xff0000]);
                c.ok(96, 0, &array);
                assert_eq!(c.pixel(1, 1), BLUE);
                assert_eq!(c.pixel(12, 1), BLUE);
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn dbcs_exttextouta_consumes_both_byte_advances_and_rejects_dangling_leads() {
        let bytes = [0x82, 0xa0, 0x41]; // U+3042 then A in Shift-JIS
        let deltas = words(&[2, 1, 3, u32::MAX, 4, 2]);
        let pts = explicit_positions(&deltas, 3, Some(932), &bytes, true).unwrap();
        let xy: Vec<_> = pts.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(xy, [(0., 0.), (5., 0.), (9., -2.)]);
        assert!(explicit_positions(&deltas[..8], 1, Some(932), &bytes[..1], true).is_err());
        assert!(explicit_positions(&deltas[..23], 3, Some(932), &bytes, true).is_err());
        let c = unsafe { Canvas::new() };
        let scale = 1f32.to_bits();
        assert_eq!(
            c.run(|| {
                let mut font = vec![1, (-14i32) as u32, 0, 0, 0, 400, 0x8000_0000, 0];
                font.extend([pack(65, 114), pack(105, 97), pack(108, 0)]);
                font.resize(1 + 92 / 4, 0);
                c.ok(82, 0, &font);
                c.ok(37, 0, &[1]);
                c.ok(18, 0, &[1]);
                c.ok(22, 0, &[25]);
                c.ok(27, 0, &[1, 16]);
                #[rustfmt::skip]
            let run=[
                0,0,0,0,2,scale,scale,0,0,3,76,0x2000,0,0,0,0,80,
                0x0041_a082,2,1,3,u32::MAX,4,2,
            ];
                c.ok(83, 0, &run);
                let pos = SESSIONS.with(|map| {
                    map.borrow()[&(c.file as usize)]
                        .borrow()
                        .dc
                        .as_ref()
                        .unwrap()
                        .state
                        .position
                });
                assert_eq!((pos.x, pos.y), (10., 14.));
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn logfont_width_scales_natural_advances_and_advanced_orientation_rotates_only_ink() {
        let c = unsafe { Canvas::new() };
        let scale = 1.0f32.to_bits();
        assert_eq!(
            c.run(|| {
                let mut font = vec![1, (-14i32) as u32, 3, 0, 900, 400, 0x0100_0000, 0];
                font.extend([pack(65, 114), pack(105, 97), pack(108, 0)]);
                font.resize(24, 0);
                c.ok(82, 0, &font);
                font[0] = 2;
                font[2] = (-6i32) as u32;
                c.ok(82, 0, &font);
                font[0] = 3;
                font[2] = i32::MIN as u32;
                assert_eq!(c.send(82, 0, &font), INVALID);
                c.ok(22, 0, &[25]); // TA_BASELINE | TA_UPDATECP
                let outline = |id, mode, explicit| {
                    c.ok(37, 0, &[id]);
                    c.ok(27, 0, &[14, 17]);
                    c.ok(59, 0, &[]);
                    #[rustfmt::skip]
                    let mut run = vec![
                        0,0,0,0,mode,scale,scale,0,0,1,76,0,0,0,0,0,0,72,
                    ];
                    if explicit {
                        run[16] = 80;
                        run.push(7);
                    }
                    c.ok(84, 0, &run);
                    c.ok(60, 0, &[]);
                    let (points, end) = SESSIONS.with(|map| {
                        let map = map.borrow();
                        let p = map[&(c.file as usize)].borrow();
                        let dc = p.dc.as_ref().unwrap();
                        (
                            geometry::region_path(dc.path.as_ref().unwrap().path.h).unwrap(),
                            dc.state.position,
                        )
                    });
                    c.ok(68, 0, &[]);
                    assert!(!points.entries.is_empty());
                    let extent = |axis: fn(GpPointF) -> f32| {
                        let (min, max) = points
                            .entries
                            .iter()
                            .map(|v| axis(v.point))
                            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), v| {
                                (low.min(v), high.max(v))
                            });
                        max - min
                    };
                    assert!((end.y - 17.).abs() < 0.001);
                    (extent(|v| v.x), extent(|v| v.y), end.x - 14.)
                };
                let narrow = outline(1, 1, false);
                let wide = outline(2, 1, false);
                let rotated = outline(2, 2, false);
                assert!(narrow.0 > 0. && narrow.1 > 0. && narrow.2 > 0.);
                assert!((wide.0 - 2. * narrow.0).abs() < 0.001);
                assert!((wide.2 - 2. * narrow.2).abs() < 0.001);
                assert!((rotated.0 - wide.1).abs() < 0.001);
                assert!((rotated.1 - wide.0).abs() < 0.001);
                assert!((rotated.2 - wide.2).abs() < 0.001);
                assert!((outline(1, 2, true).2 - 7.).abs() < 0.001);
                assert!((outline(2, 2, true).2 - 7.).abs() < 0.001);
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn text_justification_restarts_for_each_extent_and_explicit_dx_wins() {
        let c = unsafe { Canvas::new() };
        let scale = 1f32.to_bits();
        assert_eq!(
            c.run(|| {
                c.ok(18, 0, &[1]);
                c.ok(22, 0, &[25]);
                let draw = |dx: bool| {
                    #[rustfmt::skip]
                let mut run=vec![
                    0,0,0,0,2,scale,scale,0,0,3,76,0,0,0,0,0,0,pack(32,65),32,
                ];
                    if dx {
                        run[16] = 84;
                        run.extend([3, 6, 3]);
                    }
                    c.ok(27, 0, &[0, 16]);
                    c.ok(84, 0, &run);
                    SESSIONS.with(|map| {
                        map.borrow()[&(c.file as usize)]
                            .borrow()
                            .dc
                            .as_ref()
                            .unwrap()
                            .state
                            .position
                            .x
                    })
                };
                let natural = draw(false);
                assert!(natural > 0.);
                c.ok(33, 0, &[]);
                c.ok(120, 0, &[5, 2]);
                assert_eq!(c.send(120, 0, &[5]), INVALID);
                assert!((draw(false) - natural - 5.).abs() < 0.001);
                assert!((draw(false) - natural - 5.).abs() < 0.001);
                assert_eq!(draw(true), 12.);
                c.ok(34, 0, &[u32::MAX]);
                assert_eq!(draw(false), natural);
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn emr_pdy_advances_upwards_and_respects_current_point_alignment() {
        let c = unsafe { Canvas::new() };
        let scale = 1f32.to_bits();
        assert_eq!(
            c.run(|| {
                c.ok(18, 0, &[1]);
                for (alignment, expected) in [(0, (15., 11.)), (2, (5., 17.)), (6, (10., 14.))] {
                    c.ok(22, 0, &[24 | 1 | alignment]);
                    c.ok(27, 0, &[10, 14]);
                    #[rustfmt::skip]
                let run = [
                    0,0,0,0,2,scale,scale, 0,0,2,76,0x2000, 0,0,0,0,80,
                    pack(65,66),3,1,2,2,
                ];
                    c.ok(84, 0, &run);
                    let point = SESSIONS.with(|map| {
                        map.borrow()[&(c.file as usize)]
                            .borrow()
                            .dc
                            .as_ref()
                            .unwrap()
                            .state
                            .position
                    });
                    assert_eq!((point.x, point.y), expected);
                }
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn small_text_accepts_low_byte_unicode_and_optional_rectangle() {
        let c = unsafe { Canvas::new() };
        let scale = 1f32.to_bits();
        assert_eq!(
            c.run(|| {
                c.ok(22, 0, &[24]);
                c.ok(18, 0, &[1]);
                c.ok(24, 0, &[0xff]);
                let mut text = [1, 16, 2, 0x300, 2, scale, scale, 0x4241];
                assert_eq!(c.send(108, 0, &text[..7]), INVALID);
                text[3] = 0x304;
                assert_eq!(c.send(108, 0, &text), INVALID);
                text[3] = 0x300;
                c.ok(108, 0, &text);
                assert!((1..17).any(|y| (1..23).any(|x| c.pixel(x, y) & 0xff0000 != 0)));
                c.ok(25, 0, &[0xff00]);
                c.ok(108, 0, &[2, 16, 1, 6, 2, scale, scale, 0, 0, 10, 18, 65]);
                assert_eq!(c.pixel(0, 0), GREEN);
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn emf_explicit_advances_text_clipping_and_bad_offsets() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                let mut font = vec![1, (-14i32) as u32, 0, 0, 0, 400, 0x0100_0000, 0];
                font.extend([pack(65, 114), pack(105, 97), pack(108, 0)]);
                font.resize(1 + 92 / 4, 0);
                c.ok(82, 0, &font);
                c.ok(37, 0, &[1]);
                c.ok(24, 0, &[0xff]);
                c.ok(25, 0, &[0x00ff00]);
                c.ok(22, 0, &[24]); // baseline left
                let mut text = vec![
                    0,
                    0,
                    0,
                    0,
                    2,
                    1.0f32.to_bits(),
                    1.0f32.to_bits(),
                    2,
                    17,
                    2,
                    76,
                    6,
                    1,
                    1,
                    18,
                    20,
                    80,
                    pack(65, 66),
                    9,
                    9,
                ];
                text[10] = 72;
                assert_eq!(c.send(84, 0, &text), INVALID);
                text[10] = 76;
                text[16] = u32::MAX;
                assert_eq!(c.send(84, 0, &text), INVALID);
                assert_eq!(c.pixel(1, 1), 0);
                text[16] = 80;
                c.ok(84, 0, &text);
                assert_eq!(c.pixel(1, 1), GREEN);
                assert_eq!(c.pixel(19, 14), 0);
                assert!((3..18).any(|y| (2..17).any(|x| c.pixel(x, y) & 0xff0000 != 0)));
                c.ok(40, 0, &[1]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(20, 20), 0);
    }

    #[test]
    fn object_continuation_and_nested_metafile_restore_the_outer_context() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 0, &HEADER);
                c.ok(0x4008, 0x8103, &[12, VERSION]);
                assert_eq!(c.send(0x4008, 0x8103, &[16, 0]), INVALID);
                assert_eq!(c.send(0x4008, 0x8103, &[u32::MAX, VERSION]), OOM);
                c.ok(0x4008, 0x8103, &[12, VERSION]);
                c.ok(0x4008, 0x8103, &[12, 0]);
                c.ok(0x4008, 0x0103, &[RED]);
                c.ok(0x400a, 0x4000, &[3, 1, 0, pack(16, 16)]);
                // A nested plain EMF sets a single pixel. Its device transform
                // must be scoped to the DrawImage call.
                #[rustfmt::skip]
            let nested=[
                VERSION,2,3,128,
                1,88,0,0,95,95,0,0,2540,2540,0x464d_4520,0x10000,
                128,3,1,0,0,0,960,960,254,254,
                15,20,1,1,0xff0000,
                14,20,0,16,20,
            ];
                c.ok(0x4008, 0x0505, &nested);
                let mut draw = vec![u32::MAX, 2];
                draw.extend(floats([0.0, 0.0, 3.0, 3.0, 6.0, 7.0, 3.0, 3.0]));
                c.ok(0x401a, 5, &draw);
                c.ok(0x400a, 0x4000, &[3, 1, pack(19, 19), pack(2, 2)]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(7, 8), BLUE);
        assert_eq!(c.pixel(8, 8), RED);
        assert_eq!(c.pixel(20, 20), RED);
    }

    #[test]
    fn mapping_and_saved_dc_keep_open_cursor_and_closed_path_in_device_space() {
        let c = unsafe { Canvas::new() };
        let before = geometry::paths().lock().unwrap().len();
        assert_eq!(
            c.run(|| {
                c.ok(39, 0, &[1, 0, 0xff, 0]);
                c.ok(39, 0, &[2, 0, 0xff00, 0]);
                c.ok(37, 0, &[1]);
                c.ok(59, 0, &[]);
                c.ok(27, 0, &[2, 3]);
                c.ok(33, 0, &[]); // Save the open path with just a MoveTo.
                c.ok(12, 0, &[6, 0]);
                c.ok(54, 0, &[5, 3]);
                c.ok(54, 0, &[5, 7]);
                c.ok(54, 0, &[(-4i32) as u32, 7]);
                c.ok(61, 0, &[]);
                c.ok(60, 0, &[]);
                c.ok(33, 0, &[]); // Independent closed-path snapshot.
                c.ok(68, 0, &[]);
                assert_eq!(c.send(62, 0, &[0; 4]), STATUS_WRONG_STATE);
                c.ok(34, 0, &[u32::MAX]);
                assert_eq!(c.send(35, 0, &[0; 6]), INVALID);
                c.ok(12, 0, &[0, 0]);
                c.ok(62, 0, &[0; 4]);
                assert_eq!(c.pixel(3, 5), RED);
                assert_eq!(c.pixel(9, 5), RED);
                assert_eq!(c.pixel(13, 5), 0);
                c.ok(34, 0, &[1]);
                c.ok(54, 0, &[5, 3]);
                c.ok(54, 0, &[5, 7]);
                c.ok(54, 0, &[2, 7]);
                c.ok(60, 0, &[]);
                c.ok(37, 0, &[2]);
                c.ok(62, 0, &[0; 4]);
                c.ok(33, 0, &[]);
                c.ok(59, 0, &[]);
                c.ok(34, 0, &[u32::MAX]);
                assert_eq!(c.send(60, 0, &[]), STATUS_WRONG_STATE);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(3, 5), GREEN);
        assert_eq!(c.pixel(9, 5), RED);
        assert_eq!(geometry::paths().lock().unwrap().len(), before);
    }

    #[test]
    fn text_in_a_path_emits_only_contours_at_the_original_baseline() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                let mut font = vec![1, (-14i32) as u32, 0, 0, 0, 400, 0x0100_0000, 0];
                font.extend([pack(65, 114), pack(105, 97), pack(108, 0)]);
                font.resize(24, 0);
                c.ok(82, 0, &font);
                c.ok(37, 0, &[1]);
                c.ok(22, 0, &[24]); // TA_BASELINE
                c.ok(24, 0, &[0xff]);
                c.ok(25, 0, &[0xff0000]);
                c.ok(59, 0, &[]);
                // ETO_CLIPPED and ETO_OPAQUE do not paint the background
                // or clip outlines added by the GDI path driver.
                let scale = 1.0f32.to_bits();
                c.ok(108, 0, &[2, 17, 1, 6, 2, scale, scale, 0, 0, 1, 1, 72]);
                c.ok(108, 0, &[0, 0, 0, 2, 2, scale, scale, 0, 0, 24, 24]);
                c.ok(60, 0, &[]);
                assert!((0..24).all(|y| (0..24).all(|x| c.pixel(x, y) == 0)));
                c.ok(12, 0, &[12, 0]);
                c.ok(39, 0, &[2, 0, 0xff00, 0]);
                c.ok(37, 0, &[2]);
                c.ok(62, 0, &[0; 4]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert!((4..17).any(|y| (2..13).any(|x| c.pixel(x, y) == GREEN)));
        assert!((0..24).all(|y| (14..24).all(|x| c.pixel(x, y) == 0)));
        assert_eq!(c.pixel(0, 0), 0);
    }

    #[test]
    fn mapping_keeps_anisotropic_extents_and_truncates_scaled_dimensions() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(17, 0, &[8]);
                c.ok(11, 0, &[5, 1]);
                c.ok(31, 0, &[1, 2, 1, 2]);
                assert_eq!(c.state().world_transform, [2.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                assert_eq!(c.send(31, 0, &[1, 2, 0, 1]), INVALID);
                c.ok(17, 0, &[1]);
                c.ok(17, 0, &[8]);
                assert_eq!(c.state().world_transform, MATRIX_IDENTITY);
                c.ok(17, 0, &[7]);
                let m = c.state().world_transform;
                assert!((m[0] - 96.0 / 254.0).abs() < 0.0001);
                assert!((m[3] + 96.0 / 254.0).abs() < 0.0001);
                c.ok(17, 0, &[8]);
                assert_eq!(c.state().world_transform, m);
                STATUS_OK
            }),
            STATUS_OK
        );
    }

    #[test]
    fn flood_runs_match_four_neighbor_connectivity_at_negative_origins() {
        // Enumerate every possible 3x3 island arrangement around the seed.
        let area = RegionData::from_rect(-2, -1, 1, 2);
        for bits in 0..512u32 {
            let mut mask = FloodMask::new(area.extents).unwrap();
            mask.populate(&area, |x, y| Ok(bits & (1 << ((y + 1) * 3 + x + 2)) != 0))
                .unwrap();
            let filled = mask.connected(-1, 0).unwrap();
            let mut expected = bits & (1 << 4);
            loop {
                let horizontal =
                    ((expected & 0b011_011_011) << 1) | ((expected & 0b110_110_110) >> 1);
                let next = bits & (expected | horizontal | expected << 3 | expected >> 3);
                if expected == next {
                    break;
                }
                expected = next;
            }
            for i in 0..9 {
                assert_eq!(
                    filled.pt_in_region(i % 3 - 2, i / 3 - 1),
                    expected & (1 << i) != 0,
                    "{bits:#011b}"
                );
            }
        }
        let huge = RegionData::from_rect(0, 0, 8192, 8193);
        assert!(matches!(FloodMask::new(huge.extents), Err(OOM)));
    }

    #[test]
    fn flood_border_surface_and_translated_seed_obey_immutable_clipping() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(30, 0, &[1, 1, 10, 10]);
                for y in 1..10 {
                    c.ok(15, 0, &[5, y, 0xff]);
                }
                c.ok(12, 0, &[4, 1]);
                assert_eq!(c.send(53, 0, &[3, 1, 0, 2]), INVALID);
                assert_eq!(c.send(53, 0, &[3, 1, 0]), INVALID);
                // The device seed (7,2) is on the right side of the red wall.
                c.ok(53, 0, &[3, 1, 0, 1]);
                assert_eq!(c.pixel(2, 2), 0);
                assert_eq!(c.pixel(7, 2), WHITE);
                c.ok(39, 0, &[1, 0, 0xff00, 0]);
                c.ok(37, 0, &[1]);
                c.ok(53, 0, &[0, 1, 0xff, 0]);
                // A seed on the border and one outside the clip paint nothing.
                c.ok(53, 0, &[1, 1, 0xff, 0]);
                c.ok(53, 0, &[10, 1, 0xff, 0]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(2, 2), GREEN);
        assert_eq!(c.pixel(5, 2), RED);
        assert_eq!(c.pixel(9, 9), WHITE);
        assert_eq!(c.pixel(0, 3), 0);
        assert_eq!(c.pixel(7, 10), 0);
    }

    #[test]
    fn hdc_flood_does_not_cross_holes_in_the_device_clip() {
        let c = unsafe { Canvas::new() };
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateBitmap(24, 24, 1, 32, null());
            let original = gdi32::SelectObject(dc, bitmap);
            assert_ne!(original, 0);
            assert_ne!(gdi32::ExcludeClipRect(dc, 4, 0, 5, 24), 0);
            let mut graphics = null_mut();
            assert_eq!(GdipCreateFromHDC(dc, &mut graphics), STATUS_OK);
            assert_eq!(
                enumerate(
                    graphics,
                    c.file,
                    rect(24.),
                    rect_points(rect(24.)),
                    null(),
                    || { c.send(53, 0, &[2, 2, 0, 1]) }
                ),
                STATUS_OK
            );
            assert_eq!(gdi32::GetPixel(dc, 1, 3), 0x00ff_ffff);
            assert_eq!(gdi32::GetPixel(dc, 4, 3), u32::MAX);
            assert_eq!(gdi32::GetPixel(dc, 9, 3), 0);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(gdi32::SelectObject(dc, original), bitmap);
            assert_ne!(gdi32::DeleteObject(bitmap), 0);
            assert_ne!(gdi32::DeleteDC(dc), 0);
        }
    }

    #[test]
    fn region_inversion_respects_translation_clip_alpha_and_recording_limits() {
        let c = unsafe { Canvas::new() };
        let region = [0, 0, 0, 0, 48, 32, 1, 1, 16, 0, 0, 4, 4, 0, 0, 4, 4];
        unsafe {
            assert_eq!(GdipBitmapSetPixel(c.image, 3, 3, 0x8020_3040), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(c.image, 2, 3, RED), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(c.image, 5, 3, GREEN), STATUS_OK);
        }
        assert_eq!(
            c.run(|| {
                c.ok(30, 0, &[3, 0, 7, 7]);
                c.ok(35, 0, &floats([1.0, 0.0, 0.0, 1.0, 1.0, 1.0]));
                c.ok(73, 0, &region);
                assert_eq!(c.send(73, 0, &region[..15]), INVALID);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(3, 3), 0x80df_cfbf);
        assert_eq!(c.pixel(2, 3), RED);
        assert_eq!(c.pixel(5, 3), GREEN);
        assert_eq!(
            c.run(|| {
                let mut invert = vec![0, 0, 0, 0, 3, 3, 1, 1, 0x0055_0009, 0, 0];
                invert.extend(floats(MATRIX_IDENTITY));
                invert.extend([0; 6]);
                c.ok(76, 0, &invert);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(3, 3), 0x8020_3040);
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let mut file = null_mut();
            let mut target = null_mut();
            assert_eq!(
                recording::GdipRecordMetafile(dc, 4, &rect(24.), UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            assert_ne!(gdi32::DeleteDC(dc), 0);
            assert_eq!(GdipGetImageGraphicsContext(file, &mut target), STATUS_OK);
            assert_eq!(
                enumerate(
                    target,
                    c.file,
                    rect(24.),
                    rect_points(rect(24.)),
                    null(),
                    || {
                        assert_eq!(c.send(53, 0, &[0, 0, 0, 1]), STATUS_NOT_IMPLEMENTED);
                        c.ok(20, 0, &[7]);
                        assert_eq!(c.send(43, 0, &[0, 0, 3, 3]), STATUS_NOT_IMPLEMENTED);
                        c.send(73, 0, &region)
                    }
                ),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(GdipDeleteGraphics(target), STATUS_OK);
            assert_eq!(GdipDisposeImage(file), STATUS_OK);
        }
    }

    #[test]
    fn combined_region_clip_resets_only_to_the_active_meta_region() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 1, &HEADER);
                c.ok(0x4032, 0, &floats([4.0, 4.0, 12.0, 12.0]));
                c.ok(0x4004, 0, &[]);
                c.ok(39, 0, &[1, 0, 0xff, 0]);
                c.ok(39, 0, &[2, 0, 0xff00, 0]);
                c.ok(75, 0, &[0, 5]);
                let whole = [32, 1, 1, 16, 0, 0, 24, 24, 0, 0, 24, 24];
                let mut fill = vec![0, 0, 0, 0, 48, 1];
                fill.extend(whole);
                c.ok(71, 0, &fill);
                let mut clip = vec![48, 5];
                clip.extend([32, 1, 1, 16, 6, 6, 12, 12, 6, 6, 12, 12]);
                c.ok(75, 0, &clip);
                c.ok(28, 0, &[]);
                c.ok(75, 0, &[0, 5]);
                let mut frame = vec![0, 0, 0, 0, 48, 2, 2, 2];
                frame.extend([32, 1, 1, 16, 5, 5, 13, 13, 5, 5, 13, 13]);
                c.ok(72, 0, &frame);
                assert_eq!(c.send(72, 0, &frame[..19]), INVALID);
                c.ok(0x4002, 0, &[]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(3, 6), 0);
        assert_eq!(c.pixel(5, 6), RED);
        assert_eq!(c.pixel(6, 6), GREEN);
        assert_eq!(c.pixel(8, 9), RED);
        assert_eq!(c.pixel(11, 10), GREEN);
        assert_eq!(c.pixel(12, 10), RED);
    }

    #[test]
    fn gradient_boundary_path_and_texture_brush_objects_render_their_colors() {
        let c = unsafe { Canvas::new() };
        assert_eq!(
            c.run(|| {
                c.ok(0x4001, 0, &HEADER);
                let mut gradient = vec![VERSION, 3, 0x41, 4, RED];
                gradient.extend(floats([8.0, 8.0]));
                gradient.extend([
                    1,
                    BLUE,
                    32,
                    VERSION,
                    4,
                    0x4000,
                    0,
                    pack(16, 0),
                    pack(16, 16),
                    pack(0, 16),
                    0x8101_0100,
                ]);
                gradient.push(2);
                gradient.extend(floats([0.25, 0.25]));
                c.ok(0x4008, 0x0101, &gradient);
                assert_eq!(
                    c.send(0x4008, 0x0101, &gradient[..gradient.len() - 1]),
                    INVALID
                );
                c.ok(0x400a, 0x4000, &[1, 1, 0, pack(16, 16)]);
                let texture = [
                    VERSION,
                    2,
                    0,
                    0,
                    VERSION,
                    1,
                    2,
                    1,
                    8,
                    PIXEL_FORMAT_32BPP_ARGB as u32,
                    0,
                    GREEN,
                    WHITE,
                ];
                c.ok(0x4008, 0x0102, &texture);
                c.ok(0x400a, 0x4000, &[2, 1, pack(16, 16), pack(4, 4)]);
                STATUS_OK
            }),
            STATUS_OK
        );
        assert_eq!(c.pixel(8, 8), RED);
        let edge = c.pixel(1, 8);
        assert!((edge & 255) > ((edge >> 16) & 255));
        assert_eq!(c.pixel(16, 16), GREEN);
        assert_eq!(c.pixel(17, 16), WHITE);
        assert_eq!(c.pixel(18, 18), GREEN);
    }

    #[test]
    fn packed_relative_points_use_signed_seven_and_fifteen_bit_deltas() {
        let mut r = Reader(&[2, 3, 0x7f, 0x40, 0x80, 0x81, 0xff, 0x7f]);
        assert_eq!(
            r.points(3, 0x800).unwrap(),
            [
                GpPointF { x: 2.0, y: 3.0 },
                GpPointF { x: 1.0, y: -61.0 },
                GpPointF {
                    x: 130.0,
                    y: -190.0
                }
            ]
        );
        assert_eq!(r.end(), Ok(()));
        assert_eq!(Reader(&[0x80, 0]).points(1, 0x800), Err(INVALID));
    }
}
