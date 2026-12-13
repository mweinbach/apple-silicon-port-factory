//! Metafile enumeration and draw traversal. Adapted from Wine 12.0-rc2
//! dlls/gdiplus/{metafile,tests/metafile}.c, copyright (C) 2011 Vincent
//! Povirk for CodeWeavers, and dlls/gdiplus/graphics.c, copyright (C)
//! 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The MinGW-w64 gdiplusflat.h declarations also specify the integer and
//! point-array variants listed as stubs in Wine's gdiplus.spec. A C++
//! Point/Rect reference is one pointer-sized argument on Win64.

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;
type Callback = *const c_void;
type ResultOf<T> = Result<T, GpStatus>;

// acquire() changes the busy flag under the metafile registry lock. The
// lock is gone before any playback setup, traversal or guest code runs.
struct Active(Arc<metafile::Metafile>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

enum Source {
    Whole,
    Rect(GpRectF, u32),
}

impl Source {
    fn pixels(self, bounds: GpRectF, xres: f32, yres: f32) -> ResultOf<GpRectF> {
        let r = match self {
            Self::Whole => bounds,
            Self::Rect(rect, unit) => {
                if unit > 6 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let sx = state::unit_factor(unit, xres);
                let sy = state::unit_factor(unit, yres);
                GpRectF {
                    x: rect.x * sx,
                    y: rect.y * sy,
                    width: rect.width * sx,
                    height: rect.height * sy,
                }
            }
        };
        if ![r.x, r.y, r.width, r.height, r.x + r.width, r.y + r.height]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(r)
    }
}

enum Destination {
    Origin(GpPointF),
    Points([GpPointF; 3]),
}

fn corners(r: GpRectF) -> [GpPointF; 3] {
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

impl Destination {
    fn device_points(self, src: GpRectF, transform: &[f32; 6]) -> ResultOf<[GpPointF; 3]> {
        let points = match self {
            Self::Origin(p) => corners(GpRectF {
                x: p.x,
                y: p.y,
                width: src.width,
                height: src.height,
            }),
            Self::Points(points) => points,
        };
        // Snapshot the caller's world-to-device mapping before the
        // playback container switches to pixels and its own transform.
        let mapped = points.map(|p| {
            let (x, y) = matrix_transform_pt(transform, p.x, p.y);
            GpPointF { x, y }
        });
        let [a, b, c] = mapped;
        let values = [
            a.x,
            a.y,
            b.x,
            b.y,
            c.x,
            c.y,
            b.x - a.x,
            b.y - a.y,
            c.x - a.x,
            c.y - a.y,
            b.x + c.x - a.x,
            b.y + c.y - a.y,
        ];
        if !values.iter().all(|v| v.is_finite()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(mapped)
    }
}

unsafe fn read<T: Copy>(p: *const T) -> ResultOf<T> {
    if !guest_buffer(p, 1, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(p.read_unaligned())
}

unsafe fn point<P: Copy + Into<GpPointF>>(p: *const P) -> ResultOf<Destination> {
    Ok(Destination::Origin(read(p)?.into()))
}

unsafe fn rect<R: Copy + Into<GpRectF>>(p: *const R) -> ResultOf<Destination> {
    Ok(Destination::Points(corners(read(p)?.into())))
}

unsafe fn points<P: Copy + Into<GpPointF>>(p: *const P, count: i32) -> ResultOf<Destination> {
    if count != 3 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(Destination::Points(
        read(p.cast::<[P; 3]>())?.map(Into::into),
    ))
}

unsafe fn source<R: Copy + Into<GpRectF>>(p: *const R, unit: u32) -> ResultOf<Source> {
    Ok(Source::Rect(read(p)?.into(), unit))
}

struct Guest {
    callback: Callback,
    context: Handle,
    payload: Vec<u8>,
}

impl Guest {
    fn valid(&self) -> bool {
        streams::callable(self.callback as usize)
    }

    unsafe fn invoke(&mut self, ty: u32, flags: u32, bytes: &[u8]) -> ResultOf<bool> {
        if !self.valid() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let len = u32::try_from(bytes.len()).map_err(|_| STATUS_OUT_OF_MEMORY)?;
        // The callback may edit a record and immediately play that edited
        // version. Never expose the original immutable metafile storage.
        let ptr = if bytes.is_empty() {
            std::ptr::null_mut()
        } else {
            self.payload.clear();
            self.payload
                .try_reserve_exact(bytes.len())
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            self.payload.extend_from_slice(bytes);
            self.payload.as_mut_ptr()
        };
        let result = crate::call_guest8(
            self.callback as usize,
            ty as u64,
            flags as u64,
            len as u64,
            ptr as u64,
            self.context as u64,
            0,
            0,
            0,
        );
        // BOOL is 32 bits. Unspecified high return bits must not turn a
        // callback's FALSE into a request to visit the next record.
        Ok(result as BOOL != 0)
    }
}

enum Visitor<'a> {
    Guest(Guest),
    Draw(&'a mut abort::Poll),
}

fn traverse(
    graphics: Handle,
    handle: Handle,
    destination: Destination,
    source: Source,
    attrs: *const c_void,
    mut visitor: Visitor<'_>,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let active = match metafile::acquire(handle) {
        Ok(m) => Active(m),
        Err(code) => return code,
    };
    let m = &active.0;
    let src = match source.pixels(m.bounds, m.xres, m.yres) {
        Ok(src) => src,
        Err(code) => return code,
    };
    let transform = {
        let g = entry.lock().unwrap_or_else(|e| e.into_inner());
        if g.dc.is_some() {
            return STATUS_OBJECT_BUSY;
        }
        g.device_transform()
    };
    let dst = match destination.device_points(src, &transform) {
        Ok(dst) => dst,
        Err(code) => return code,
    };
    let [a, b, c] = dst;
    let area = (b.x - a.x) as f64 * (c.y - a.y) as f64 - (c.x - a.x) as f64 * (b.y - a.y) as f64;
    if matches!(visitor, Visitor::Draw(_)) && (src.width == 0.0 || src.height == 0.0 || area == 0.0)
    {
        // A collapsed DrawImage has no pixels to write. Explicit
        // enumeration still visits records for a collapsed destination.
        return attributes::effects(attrs, 0).map_or_else(|e| e, |_| STATUS_OK);
    }
    if src.width == 0.0 || src.height == 0.0 {
        return STATUS_INVALID_PARAMETER;
    }

    playback::enumerate(graphics, handle, src, dst, attrs, || {
        let mut failure = None;
        let status = m.visit(|ty, flags, bytes| {
            let result = match &mut visitor {
                Visitor::Guest(guest) => unsafe { guest.invoke(ty, flags, bytes) },
                Visitor::Draw(poll) => {
                    // Check periodically between records, outside GDI+, GDI
                    // and playback locks. Large image objects also count
                    // toward the pixel budget before their data is decoded.
                    if poll.due((bytes.len() / 4).max(1024)) {
                        if let Err(code) = poll.check() {
                            failure = Some(code);
                            return false;
                        }
                    }
                    match playback::play(handle, ty, flags, bytes) {
                        STATUS_OK => Ok(true),
                        code => Err(code),
                    }
                }
            };
            match result {
                Ok(keep_going) => keep_going,
                Err(code) => {
                    failure = Some(code);
                    false
                }
            }
        });
        // A callback can stop successfully. Internal playback or allocation
        // failures must instead reach the caller of DrawImage/Enumerate.
        failure.unwrap_or(status)
    })
}

pub(super) fn draw(
    graphics: Handle,
    metafile: Handle,
    points: [GpPointF; 3],
    src: GpRectF,
    unit: u32,
    attr: *const c_void,
) -> GpStatus {
    draw_checked(
        graphics,
        metafile,
        points,
        src,
        unit,
        attr,
        &mut abort::Poll::default(),
    )
}

pub(super) fn draw_checked(
    graphics: Handle,
    metafile: Handle,
    points: [GpPointF; 3],
    src: GpRectF,
    unit: u32,
    attr: *const c_void,
    poll: &mut abort::Poll,
) -> GpStatus {
    traverse(
        graphics,
        metafile,
        Destination::Points(points),
        Source::Rect(src, unit),
        attr,
        Visitor::Draw(poll),
    )
}

unsafe fn enumerate(
    graphics: Handle,
    metafile: Handle,
    dest: ResultOf<Destination>,
    src: ResultOf<Source>,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let (Ok(dest), Ok(src)) = (dest, src) else {
        return STATUS_INVALID_PARAMETER;
    };
    let guest = Guest {
        callback,
        context: data,
        payload: Vec::new(),
    };
    if !guest.valid() {
        return STATUS_INVALID_PARAMETER;
    }
    traverse(graphics, metafile, dest, src, attrs, Visitor::Guest(guest))
}

pub unsafe extern "win64" fn GdipEnumerateMetafileDestPoint(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPointF,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        point(dest),
        Ok(Source::Whole),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileDestPointI(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPoint,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        point(dest),
        Ok(Source::Whole),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileDestPoints(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPointF,
    count: i32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        points(dest, count),
        Ok(Source::Whole),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileDestPointsI(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPoint,
    count: i32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        points(dest, count),
        Ok(Source::Whole),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileDestRect(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpRectF,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        rect(dest),
        Ok(Source::Whole),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileDestRectI(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpRect,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        rect(dest),
        Ok(Source::Whole),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileSrcRectDestPoint(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPointF,
    src: *const GpRectF,
    unit: u32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        point(dest),
        source(src, unit),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileSrcRectDestPointI(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPoint,
    src: *const GpRect,
    unit: u32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        point(dest),
        source(src, unit),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileSrcRectDestPoints(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPointF,
    count: i32,
    src: *const GpRectF,
    unit: u32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        points(dest, count),
        source(src, unit),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileSrcRectDestPointsI(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpPoint,
    count: i32,
    src: *const GpRect,
    unit: u32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        points(dest, count),
        source(src, unit),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileSrcRectDestRect(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpRectF,
    src: *const GpRectF,
    unit: u32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        rect(dest),
        source(src, unit),
        callback,
        data,
        attrs,
    )
}
pub unsafe extern "win64" fn GdipEnumerateMetafileSrcRectDestRectI(
    graphics: Handle,
    metafile: Handle,
    dest: *const GpRect,
    src: *const GpRect,
    unit: u32,
    callback: Callback,
    data: Handle,
    attrs: *const c_void,
) -> GpStatus {
    enumerate(
        graphics,
        metafile,
        rect(dest),
        source(src, unit),
        callback,
        data,
        attrs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const COLOR: u32 = 0xff12_66aa;
    const EDITED: u32 = 0xff87_6543;

    // A one-inch EMF+ image with one compressed, inline-solid FillRects.
    // The EMF+ records share an EMR_GDICOMMENT, so an early stop must
    // exit both the inner comment loop and the outer EMF loop.
    fn fixture() -> Vec<u8> {
        #[rustfmt::skip]
        let words = [
            1, 88, 0, 0, 95, 95, 0, 0, 2540, 2540, 0x464d_4520, 0x10000,
            192, 3, 1, 0, 0, 0, 960, 960, 254, 254,
            70, 84, 72, u32::from_le_bytes(*b"EMF+"),
            0x4001, 28, 16, 0xdbc0_1002, 1, 96, 96,
            0xc000_400a, 28, 16, COLOR, 1, 0, 0x0060_0060,
            0x4002, 12, 0,
            14, 20, 0, 16, 20,
        ];
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    struct Canvas {
        token: usize,
        image: Handle,
        graphics: Handle,
        metafile: Handle,
        attributes: Handle,
    }

    impl Canvas {
        unsafe fn new() -> Self {
            let mut c = Self {
                token: 0,
                image: null_mut(),
                graphics: null_mut(),
                metafile: null_mut(),
                attributes: null_mut(),
            };
            let input = [1u64, 0, 0];
            assert_eq!(
                GdiplusStartup(&mut c.token, input.as_ptr().cast(), null_mut()),
                STATUS_OK
            );
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    8,
                    8,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut c.image
                ),
                STATUS_OK
            );
            assert_eq!(
                GdipGetImageGraphicsContext(c.image, &mut c.graphics),
                STATUS_OK
            );
            assert_eq!(GdipCreateImageAttributes(&mut c.attributes), STATUS_OK);
            assert_eq!(metafile::load(fixture(), &mut c.metafile), STATUS_OK);
            assert_eq!(
                GdipTranslateWorldTransform(c.graphics, 1.0, 1.0, MATRIX_ORDER_APPEND),
                STATUS_OK
            );
            assert_eq!(GdipSetRenderingOrigin(c.graphics, 3, 4), STATUS_OK);
            c
        }
        unsafe fn pixel(&self, x: i32, y: i32) -> u32 {
            let mut color = 0;
            assert_eq!(GdipBitmapGetPixel(self.image, x, y, &mut color), STATUS_OK);
            color
        }
    }

    impl Drop for Canvas {
        fn drop(&mut self) {
            unsafe {
                GdipDisposeImageAttributes(self.attributes);
                GdipDeleteGraphics(self.graphics);
                GdipDisposeImage(self.image);
                GdipDisposeImage(self.metafile);
                GdiplusShutdown(self.token);
            }
        }
    }

    #[derive(Clone, Copy, Default)]
    struct Capture {
        graphics: Handle,
        metafile: Handle,
        attributes: Handle,
        stop_after: usize,
        count: usize,
        records: [(u32, u32, u32, u32); 5],
        nested: GpStatus,
        dispose: GpStatus,
        play: GpStatus,
        bad_data: bool,
    }

    // Native fallback for call_guest8. No assertions or mutable references
    // into the caller's context span a nested callback.
    unsafe extern "win64" fn capture(
        ty: u64,
        flags: u64,
        len: u64,
        data: u64,
        context: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let context = context as *mut Capture;
        if context.is_null() {
            return 0;
        }
        let mut c = context.read_unaligned();
        let Some(slot) = c.records.get_mut(c.count) else {
            return 0;
        };
        let ptr = data as *mut u32;
        let first = if len >= 4 && !ptr.is_null() {
            ptr.read_unaligned()
        } else {
            0
        };
        *slot = (ty as u32, flags as u32, len as u32, first);
        c.bad_data |= (len == 0) != ptr.is_null();
        c.count += 1;
        if c.count == 1 {
            context.write_unaligned(c);
            c.nested = GdipEnumerateMetafileDestPointI(
                c.graphics,
                c.metafile,
                &GpPoint::default(),
                capture as Callback,
                context.cast(),
                null(),
            );
            c.dispose = GdipDisposeImage(c.metafile);
            c.bad_data |= GdipSetRenderingOrigin(c.graphics, 9, 10) != STATUS_OK;
            if !c.attributes.is_null() {
                // The session must keep its original attributes snapshot.
                c.bad_data |=
                    GdipSetImageAttributesRemapTable(c.attributes, 2, 0, 0, null()) != STATUS_OK;
            }
        }
        if c.stop_after == 0 && !c.bad_data {
            if ty == 0x400a && len >= 4 {
                ptr.write_unaligned(EDITED);
            }
            c.play |= playback::GdipPlayMetafileRecord(
                c.metafile,
                ty as u32,
                flags as u32,
                len as u32,
                ptr.cast(),
            );
        }
        context.write_unaligned(c);
        if c.stop_after == c.count {
            1 << 32
        } else {
            1
        }
    }

    #[test]
    fn nine_argument_enumeration_restores_state_and_protects_records() {
        let typed: unsafe extern "win64" fn(
            Handle,
            Handle,
            *const GpPoint,
            i32,
            *const GpRect,
            u32,
            Callback,
            Handle,
            *const c_void,
        ) -> GpStatus = GdipEnumerateMetafileSrcRectDestPointsI;
        assert_eq!(
            crate::lookup("gdiplus.dll", "GdipEnumerateMetafileSrcRectDestPointsI"),
            Some(typed as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("gdiplus.dll", 202),
            Some(typed as *const ())
        );
        let _native = crate::tests::install_test_guest_dispatcher(None);
        unsafe {
            let canvas = Canvas::new();
            let (g, m) = (canvas.graphics, canvas.metafile);
            let mut raw = [0u8; 25];
            let dest = raw.as_mut_ptr().add(1).cast::<[GpPoint; 3]>();
            dest.write_unaligned([
                GpPoint { x: 2, y: 1 },
                GpPoint { x: 6, y: 1 },
                GpPoint { x: 2, y: 4 },
            ]);
            let src = GpRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            };
            let mut c = Capture {
                graphics: g,
                metafile: m,
                stop_after: 2,
                ..Capture::default()
            };
            let context = (&raw mut c).cast();
            let callback = capture as Callback;
            assert_eq!(
                typed(
                    g,
                    m,
                    dest.cast(),
                    3,
                    &src,
                    4,
                    callback,
                    context,
                    canvas.attributes
                ),
                STATUS_OK
            );
            assert_eq!(
                (c.count, c.nested, c.dispose),
                (2, STATUS_OBJECT_BUSY, STATUS_OBJECT_BUSY)
            );
            assert!(!c.bad_data);
            let (mut x, mut y) = (0, 0);
            assert_eq!(GdipGetRenderingOrigin(g, &mut x, &mut y), STATUS_OK);
            assert_eq!((x, y), (3, 4));
            assert_eq!(canvas.pixel(4, 3), 0);

            let adjusted = 0xff12_3456;
            assert_eq!(
                GdipSetImageAttributesRemapTable(canvas.attributes, 2, 1, 1, &[EDITED, adjusted]),
                STATUS_OK
            );
            c.attributes = canvas.attributes;
            c.count = 0;
            c.stop_after = 0;
            assert_eq!(
                typed(
                    g,
                    m,
                    dest.cast(),
                    3,
                    &src,
                    4,
                    callback,
                    context,
                    canvas.attributes
                ),
                STATUS_OK
            );
            assert_eq!((c.count, c.play, c.bad_data), (5, STATUS_OK, false));
            assert_eq!(
                c.records,
                [
                    (1, 0, 80, 0),
                    (0x4001, 0, 16, 0xdbc0_1002),
                    (0x400a, 0xc000, 16, COLOR),
                    (0x4002, 0, 0, 0),
                    (14, 0, 12, 0)
                ]
            );
            assert_eq!(canvas.pixel(4, 3), adjusted);
            assert_eq!(canvas.pixel(2, 3), 0);
            assert_eq!(
                playback::GdipPlayMetafileRecord(m, 0x4002, 0, 0, null()),
                STATUS_INVALID_PARAMETER
            );
            // Replaying the original data uses the original color. State
            // changes and edits made by the callback did not escape.
            let points = dest.read_unaligned().map(Into::into);
            assert_eq!(draw(g, m, points, src.into(), 4, null()), STATUS_OK);
            assert_eq!(canvas.pixel(4, 3), COLOR);
            assert_eq!(canvas.pixel(2, 3), 0);
        }
    }

    #[test]
    fn playback_failure_reaches_draw_and_releases_the_session() {
        unsafe {
            let canvas = Canvas::new();
            let mut bytes = fixture();
            // The EMF+ framing remains valid, but FillRects now claims
            // two rectangles with data for only one.
            bytes[148..152].copy_from_slice(&2u32.to_le_bytes());
            let mut invalid = null_mut();
            assert_eq!(metafile::load(bytes, &mut invalid), STATUS_OK);
            let g = canvas.graphics;
            assert_eq!(
                GdipDrawImageRectI(g, invalid, 2, 1, 4, 3),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(canvas.pixel(4, 3), 0);
            assert_eq!(GdipDisposeImage(invalid), STATUS_OK);
            assert_eq!(
                GdipDrawImageRectI(g, canvas.metafile, 2, 1, 4, 3),
                STATUS_OK
            );
            assert_eq!(canvas.pixel(4, 3), COLOR);
            assert_eq!(canvas.pixel(2, 3), 0);
        }
    }

    #[test]
    fn bad_inputs_do_not_call_the_guest_or_leave_the_image_busy() {
        let _native = crate::tests::install_test_guest_dispatcher(None);
        unsafe {
            let canvas = Canvas::new();
            let (g, m) = (canvas.graphics, canvas.metafile);
            let mut c = Capture {
                graphics: g,
                metafile: m,
                stop_after: 1,
                ..Capture::default()
            };
            let context = (&raw mut c).cast();
            let callback = capture as Callback;
            let mut src = GpRectF {
                x: 0.,
                y: 0.,
                width: 96.,
                height: 96.,
            };
            let dest = corners(src);
            for (count, unit, cb, attr) in [
                (2, UNIT_PIXEL, callback, null()),
                (3, 7, callback, null()),
                (3, UNIT_PIXEL, null(), null()),
                (3, UNIT_PIXEL, callback, canvas.image.cast_const()),
            ] {
                assert_eq!(
                    GdipEnumerateMetafileSrcRectDestPoints(
                        g,
                        m,
                        dest.as_ptr(),
                        count,
                        &src,
                        unit,
                        cb,
                        context,
                        attr
                    ),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                GdipEnumerateMetafileDestPoint(g, m, null(), callback, context, null()),
                STATUS_INVALID_PARAMETER
            );
            src.x = f32::NAN;
            assert_eq!(
                GdipEnumerateMetafileDestRect(g, m, &src, callback, context, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(c.count, 0);
            assert_eq!(
                GdipEnumerateMetafileDestPoint(g, m, dest.as_ptr(), callback, context, null()),
                STATUS_OK
            );
            assert_eq!(c.count, 1);
        }
    }
}
