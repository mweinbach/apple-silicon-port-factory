//! GDI+ 1.1 effects and histograms. ABI, parameter handling, histogram rules
//! and image placement adapted from Wine 12.0-rc2 include/gdipluseffects.h,
//! dlls/gdiplus/{image,graphics}.c and dlls/gdiplus/tests/{image,graphics}.c.
//! Copyright (C) 2007 Google (Evan Stade), 2012, 2016 Dmitry Timoshkov,
//! 2015 Alistair Leslie-Hughes and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//! The CPU filters are local implementations. Wine stubs both bitmap effect
//! operations and ignores the effect on DrawImageFX.

use super::*;
use crate::misc::gdi32::guest_buffer;
use crate::user32::RECT;

type Handle = *mut c_void;
type ResultOf<T> = Result<T, GpStatus>;
const WIN32_ERROR: GpStatus = 7;
const BATCH_PIXELS: usize = 16 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Blur,
    Sharpen,
    Matrix,
    Lut,
    BrightnessContrast,
    HueSaturationLightness,
    Levels,
    Tint,
    ColorBalance,
    RedEye,
    Curve,
}

#[rustfmt::skip]
const KINDS: [([u8; 16], Kind); 11] = [
    (guid_le(0x633c80a4, 0x1843, 0x482b, [0x9e, 0xf2, 0xbe, 0x28, 0x34, 0xc5, 0xfd, 0xd4]), Kind::Blur),
    (guid_le(0x63cbf3ee, 0xc526, 0x402c, [0x8f, 0x71, 0x62, 0xc5, 0x40, 0xbf, 0x51, 0x42]), Kind::Sharpen),
    (guid_le(0x718f2615, 0x7933, 0x40e3, [0xa5, 0x11, 0x5f, 0x68, 0xfe, 0x14, 0xdd, 0x74]), Kind::Matrix),
    (guid_le(0xa7ce72a9, 0x0f7f, 0x40d7, [0xb3, 0xcc, 0xd0, 0xc0, 0x2d, 0x5c, 0x32, 0x12]), Kind::Lut),
    (guid_le(0xd3a1dbe1, 0x8ec4, 0x4c17, [0x9f, 0x4c, 0xea, 0x97, 0xad, 0x1c, 0x34, 0x3d]), Kind::BrightnessContrast),
    (guid_le(0x8b2dd6c3, 0xeb07, 0x4d87, [0xa5, 0xf0, 0x71, 0x08, 0xe2, 0x6a, 0x9c, 0x5f]), Kind::HueSaturationLightness),
    (guid_le(0x99c354ec, 0x2a31, 0x4f3a, [0x8c, 0x34, 0x17, 0xa8, 0x03, 0xb3, 0x3a, 0x25]), Kind::Levels),
    (guid_le(0x1077af00, 0x2848, 0x4441, [0x94, 0x89, 0x44, 0xad, 0x4c, 0x2d, 0x7a, 0x2c]), Kind::Tint),
    (guid_le(0x537e597d, 0x251e, 0x48da, [0x96, 0x64, 0x29, 0xca, 0x49, 0x6b, 0x70, 0xf8]), Kind::ColorBalance),
    (guid_le(0x74d29d05, 0x69a4, 0x4266, [0x95, 0x49, 0x3c, 0xc5, 0x28, 0x36, 0xb6, 0x32]), Kind::RedEye),
    (guid_le(0xdd6a0022, 0x58e4, 0x4a67, [0x9d, 0x9b, 0xd4, 0x8e, 0xb8, 0x81, 0xa5, 0x3d]), Kind::Curve),
];

impl Kind {
    fn size(self) -> usize {
        match self {
            Self::Blur | Self::Sharpen | Self::Tint | Self::BrightnessContrast => 8,
            Self::HueSaturationLightness | Self::ColorBalance | Self::Levels | Self::Curve => 12,
            Self::RedEye => 16, // UINT, padding, RECT * on Win64
            Self::Matrix => 5 * 5 * 4,
            Self::Lut => 4 * 256,
        }
    }
}

// Publishing complete immutable parameter blocks avoids a lock during rendering.
// In particular, a concurrent delete cannot invalidate an in-flight operation.
#[derive(Clone)]
struct Effect {
    kind: Kind,
    params: Arc<Vec<u8>>,
}

fn table() -> &'static Mutex<HashMap<usize, Effect>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Effect>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(super) fn clear() {
    table().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn effect(handle: Handle) -> ResultOf<Effect> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
        .ok_or(STATUS_INVALID_PARAMETER)
}

/// A GUID is passed by value in C. Win64 passes this 16-byte aggregate by
/// reference to a caller-owned copy in RCX, with the output pointer in RDX.
pub unsafe extern "win64" fn GdipCreateEffect(guid: *const [u8; 16], out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(guid, 1, false) || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let guid = guid.read_unaligned();
    let Some(&(_, kind)) = KINDS.iter().find(|(id, _)| *id == guid) else {
        out.write_unaligned(std::ptr::null_mut());
        return WIN32_ERROR;
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0x4745_0000_0000_0001);
    let handle = NEXT.fetch_add(8, Ordering::Relaxed);
    let value = Effect {
        kind,
        params: Arc::new(vec![0; kind.size()]),
    };
    table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, value);
    out.write_unaligned(handle as Handle);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipDeleteEffect(handle: Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(handle as usize))
        .is_some()
    {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn GdipGetEffectParameterSize(
    handle: Handle,
    size: *mut u32,
) -> GpStatus {
    let value = match effect(handle) {
        Ok(v) => v,
        Err(err) => return err,
    };
    if !guest_buffer(size, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    size.write_unaligned(value.params.len() as u32);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipGetEffectParameters(
    handle: Handle,
    size: *mut u32,
    params: *mut c_void,
) -> GpStatus {
    let value = match effect(handle) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let n = value.params.len();
    if !guest_buffer(size, 1, false)
        || !guest_buffer(size, 1, true)
        || size.read_unaligned() < n as u32
        || !guest_buffer(params.cast::<u8>(), n, true)
    {
        return STATUS_INVALID_PARAMETER;
    }
    size.write_unaligned(n as u32);
    std::ptr::copy_nonoverlapping(value.params.as_ptr(), params.cast::<u8>(), n);
    if value.kind == Kind::RedEye {
        // RedEyeCorrection::GetParameters returns a Win64 structure followed
        // by its RECT array. The pointer targets this caller's output buffer.
        let out = params.cast::<u8>();
        let areas = if n == value.kind.size() {
            std::ptr::null_mut()
        } else {
            out.add(value.kind.size()).cast::<RECT>()
        };
        out.add(8).cast::<*mut RECT>().write_unaligned(areas);
    }
    STATUS_OK
}

pub unsafe extern "win64" fn GdipSetEffectParameters(
    handle: Handle,
    params: *const c_void,
    size: u32,
) -> GpStatus {
    let value = match effect(handle) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let n = value.kind.size();
    if size as usize != n || !guest_buffer(params.cast::<u8>(), n, false) {
        return STATUS_INVALID_PARAMETER;
    }
    // Preserve the exact parameter bytes for GetEffectParameters, as Wine
    // does. Numeric validation is performed when the filter runs.
    let float_count = match value.kind {
        Kind::Blur => 1,
        Kind::Sharpen => 2,
        Kind::Matrix => 25,
        _ => 0,
    };
    if (0..float_count).any(|i| !params.cast::<f32>().add(i).read_unaligned().is_finite()) {
        crate::report_boundary_nan(
            "GdipSetEffectParameters",
            params as usize,
            n,
            "non-finite effect parameter",
        );
    }
    let params = if value.kind == Kind::RedEye {
        match copy_red_eye(params.cast(), n) {
            Ok(bytes) => Arc::new(bytes),
            Err(err) => return err,
        }
    } else {
        Arc::new(std::slice::from_raw_parts(params.cast::<u8>(), n).to_vec())
    };
    let mut map = table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dst) = map.get_mut(&(handle as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    dst.params = params;
    STATUS_OK
}

// Keep only the count and an owned copy of the areas. Never save the guest
// pointer or copy padding into the parameter buffer returned to the caller.
unsafe fn copy_red_eye(params: *const u8, header: usize) -> ResultOf<Vec<u8>> {
    let count = params.cast::<u32>().read_unaligned();
    let areas = params.add(8).cast::<*const RECT>().read_unaligned();
    let size = (count as usize)
        .checked_mul(std::mem::size_of::<RECT>())
        .and_then(|size| size.checked_add(header))
        .filter(|&size| size <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    if !guest_buffer(areas, count as usize, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(size, 0);
    bytes[..4].copy_from_slice(&count.to_le_bytes());
    if count > 0 && !crate::crash::safe_read(areas as u64, &mut bytes[header..]) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(bytes)
}

fn bounds(img: &GpImageObj) -> RECT {
    RECT::new(0, 0, img.width as i32, img.height as i32)
}

// Use the image-aware scanline decoder so indexed images honor their actual
// palette and a live external scan0 needs only one VM read per row.
fn visit_pixels(img: &GpImageObj, area: RECT, mut visit: impl FnMut(u32)) -> ResultOf<()> {
    if img.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let bpp = pixel_format_bpp(img.format).ok_or(STATUS_INVALID_PARAMETER)?;
    let row_bytes = min_row_bytes(area.right as u32, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut row = vec![0; row_bytes];
    for y in area.top as u32..area.bottom as u32 {
        if !read_scanline(img, y, row_bytes, &mut row) {
            return Err(STATUS_GENERIC_ERROR);
        }
        for x in area.left as usize..area.right as usize {
            visit(decode_image_pixel(img, &row, x).ok_or(STATUS_GENERIC_ERROR)?);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn GdipBitmapGetHistogramSize(
    _format: u32,
    entries: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(entries, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    // Windows also returns 256 for unrecognized formats (Wine test_histogram).
    entries.write_unaligned(256);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipBitmapGetHistogram(
    bitmap: Handle,
    format: u32,
    entries: u32,
    ch0: *mut u32,
    ch1: *mut u32,
    ch2: *mut u32,
    ch3: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(img) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let count = match format {
        0 | 1 => 4,
        2 => 3,
        3..=7 => 1,
        _ => return STATUS_INVALID_PARAMETER,
    };
    let channels = [ch0, ch1, ch2, ch3];
    if entries != 256
        || channels[..count]
            .iter()
            .any(|&ch| !guest_buffer(ch, 256, true))
        || channels[count..].iter().any(|ch| !ch.is_null())
    {
        return STATUS_INVALID_PARAMETER;
    }
    let img = img.lock().unwrap_or_else(|e| e.into_inner());
    let mut bins = [[0u32; 256]; 4];
    let result = visit_pixels(&img, bounds(&img), |pixel| {
        let [a, r, g, b] = pixel.to_be_bytes().map(usize::from);
        let values = match format {
            0 => [a, r, g, b],
            1 => [a, r * a / 255, g * a / 255, b * a / 255],
            2 => [r, g, b, 0],
            3 => [(76 * r + 150 * g + 29 * b) / 255, 0, 0, 0],
            _ => [[b, g, r, a][format as usize - 4], 0, 0, 0],
        };
        for i in 0..count {
            bins[i][values[i]] += 1;
        }
    });
    drop(img);
    if let Err(err) = result {
        return err;
    }
    // Zero first and then accumulate so shared channel buffers combine bins.
    for &dst in &channels[..count] {
        std::ptr::write_bytes(dst.cast::<u8>(), 0, 256 * 4);
    }
    for (&dst, bin) in channels.iter().take(count).zip(bins) {
        for (i, value) in bin.into_iter().enumerate() {
            let p = dst.add(i);
            p.write_unaligned(p.read_unaligned().wrapping_add(value));
        }
    }
    STATUS_OK
}

// Pixel processing uses straight-alpha BGRA, matching the byte order of a
// little-endian PixelFormat32bppARGB image and the four ColorLUTParams tables.
impl Effect {
    fn word(&self, i: usize) -> i32 {
        let p = &self.params[i * 4..];
        i32::from_le_bytes([p[0], p[1], p[2], p[3]])
    }

    fn real(&self, i: usize) -> f32 {
        f32::from_bits(self.word(i) as u32)
    }

    fn output_bounds(&self, input: RECT) -> ResultOf<RECT> {
        if self.kind != Kind::Blur || self.word(1) == 0 {
            return Ok(input);
        }
        let radius = self.real(0);
        if !(0.0..=255.0).contains(&radius) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let margin = radius.ceil() as i32;
        let output = RECT::new(
            input.left - margin,
            input.top - margin,
            input.right + margin,
            input.bottom + margin,
        );
        if output.width() as u32 > MAX_IMAGE_DIM || output.height() as u32 > MAX_IMAGE_DIM {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        Ok(output)
    }

    fn apply(&self, area: RECT, pixels: &mut [u8], expanded: bool) -> ResultOf<()> {
        self.apply_pixels(area, pixels, expanded, &mut abort::Poll::default())
    }

    fn apply_drawing(
        &self,
        area: RECT,
        pixels: &mut [u8],
        expanded: bool,
        poll: &mut abort::Poll,
    ) -> ResultOf<()> {
        // Spatial filters need the complete area and check at row/column
        // boundaries. Pointwise transforms can report work in bounded batches.
        if !poll.enabled() || matches!(self.kind, Kind::Blur | Kind::Sharpen | Kind::RedEye) {
            return self.apply_pixels(area, pixels, expanded, poll);
        }
        for batch in pixels.chunks_mut(BATCH_PIXELS * 4) {
            self.apply_pixels(area, batch, expanded, poll)?;
            if poll.due(batch.len() / 4) {
                poll.check()?;
            }
        }
        Ok(())
    }

    fn apply_pixels(
        &self,
        area: RECT,
        pixels: &mut [u8],
        expanded: bool,
        poll: &mut abort::Poll,
    ) -> ResultOf<()> {
        let width = area.width() as usize;
        match self.kind {
            Kind::Matrix => {
                // [R G B A 1] * M. Scaling the translation row by 255 lets
                // the other components stay in byte units throughout.
                let m: [f64; 25] = std::array::from_fn(|i| self.real(i) as f64);
                if !m.iter().all(|v| v.is_finite()) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                for px in pixels.chunks_exact_mut(4) {
                    let channel = |i: usize| {
                        (px[2] as f64 * m[i]
                            + px[1] as f64 * m[5 + i]
                            + px[0] as f64 * m[10 + i]
                            + px[3] as f64 * m[15 + i]
                            + 255.0 * m[20 + i])
                            .round() as u8
                    };
                    let out = [channel(2), channel(1), channel(0), channel(3)];
                    px.copy_from_slice(&out);
                }
            }
            Kind::Lut => {
                for px in pixels.chunks_exact_mut(4) {
                    for (i, v) in px.iter_mut().enumerate() {
                        *v = self.params[i * 256 + *v as usize];
                    }
                }
            }
            Kind::BrightnessContrast => {
                let (brightness, contrast) = (self.word(0), self.word(1));
                if !(-255..=255).contains(&brightness) || !(-100..=100).contains(&contrast) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                transfer(pixels, 0, |v| {
                    contrast_curve(v + brightness as f32, contrast)
                });
            }
            Kind::ColorBalance => {
                let shifts = [self.word(2), self.word(1), self.word(0)];
                if shifts.iter().any(|v| !(-100..=100).contains(v)) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                for pixel in pixels.chunks_exact_mut(4) {
                    for (value, shift) in pixel[..3].iter_mut().zip(shifts) {
                        let x = i32::from(*value);
                        let end = if shift < 0 { 0 } else { 255 };
                        *value = ((x * (100 - shift.abs()) + end * shift.abs() + 50) / 100) as u8;
                    }
                }
            }
            Kind::Tint => {
                let (hue, amount) = (self.word(0), self.word(1));
                if !(-180..=180).contains(&hue) || !(-100..=100).contains(&amount) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                // Tint's wheel starts at blue and rotates toward cyan.
                // Negative amounts favor the complementary hue.
                let angle = 240 - hue + if amount < 0 { 180 } else { 0 };
                let rgb = hue_rgb(angle.rem_euclid(360) as f32 / 60.);
                for pixel in pixels.chunks_exact_mut(4) {
                    let [b, g, r] = [pixel[0], pixel[1], pixel[2]].map(f32::from);
                    let sum = b.min(g).min(r) + b.max(g).max(r);
                    let chroma = 255. - (sum - 255.).abs();
                    let base = (sum - chroma) * 0.5;
                    for (v, c) in pixel[..3].iter_mut().rev().zip(rgb) {
                        let target = base + c * chroma;
                        let input = f32::from(*v);
                        *v = (input + (target - input) * amount.abs() as f32 / 100.).round() as u8;
                    }
                }
            }
            Kind::Levels => {
                let (highlight, midtone, shadow) = (self.word(0), self.word(1), self.word(2));
                if !(0..=100).contains(&highlight)
                    || !(-100..=100).contains(&midtone)
                    || !(0..=100).contains(&shadow)
                {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                transfer(pixels, 0, |v| {
                    let x = v / 255.;
                    let bright = upper_response(x, highlight as f32 / 100.);
                    let dark = lower_response(x, shadow as f32 / 100.);
                    let y = x + bright - dark;
                    255. * (y + midtone as f32 / 100. * y * (1. - y))
                });
            }
            Kind::Curve => {
                let (op, channel, value) = (self.word(0), self.word(1), self.word(2));
                let range = match op {
                    0 | 1 => -255..=255,
                    2..=5 => -100..=100,
                    6 | 7 => 0..=255,
                    _ => return Err(STATUS_INVALID_PARAMETER),
                };
                if !(0..=3).contains(&channel) || !range.contains(&value) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                transfer(pixels, channel as usize, |v| color_curve(op, v, value));
            }
            Kind::RedEye => correct_red_eye(&self.params[self.kind.size()..], area, pixels, poll)?,
            Kind::HueSaturationLightness => {
                let (h, s, l) = (self.word(0), self.word(1), self.word(2));
                if !(-180..=180).contains(&h)
                    || !(-100..=100).contains(&s)
                    || !(-100..=100).contains(&l)
                {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                if h == 0 && s == 0 || l.abs() == 100 {
                    // Pure lightness moves every channel toward white or black.
                    // Its lookup tables must reproduce the rendered result.
                    let end = if l < 0 { 0. } else { 255. };
                    transfer(pixels, 0, |v| v + (end - v) * l.abs() as f32 / 100.);
                } else {
                    for px in pixels.chunks_exact_mut(4) {
                        adjust_hsl(px, h as f32 / 60.0, s as f32 / 100.0, l as f32 / 100.0);
                    }
                }
            }
            Kind::Blur | Kind::Sharpen => {
                let radius = self.real(0);
                if !(0.0..=255.0).contains(&radius) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let sharpen = if self.kind == Kind::Sharpen {
                    let amount = self.real(1);
                    if !(0.0..=100.0).contains(&amount) {
                        return Err(STATUS_INVALID_PARAMETER);
                    }
                    Some(amount / 100.0)
                } else {
                    None
                };
                if radius != 0.0 && sharpen != Some(0.0) {
                    spatial_filter(pixels, width, radius, sharpen, expanded, poll)?;
                }
            }
        }
        Ok(())
    }
}

// Build each transfer table once per image. CurveChannel uses RGB ordering,
// whereas the pixel snapshot is BGRA. Alpha is never a color curve target.
fn transfer(pixels: &mut [u8], channel: usize, transform: impl Fn(f32) -> f32) {
    let map: [u8; 256] = std::array::from_fn(|i| transform(i as f32).round() as u8);
    for pixel in pixels.chunks_exact_mut(4) {
        if channel == 0 {
            for value in &mut pixel[..3] {
                *value = map[*value as usize];
            }
        } else {
            pixel[3 - channel] = map[pixel[3 - channel] as usize];
        }
    }
}

fn contrast_curve(value: f32, contrast: i32) -> f32 {
    let delta = value - 127.5;
    match contrast {
        100 if delta >= 0. => 255.,
        100 => 0.,
        1.. => 127.5 + delta * 100. / (100 - contrast) as f32,
        _ => 127.5 + delta * (100 + contrast) as f32 / 100.,
    }
}

// Smooth polynomial transitions keep the documented highlight/shadow
// thresholds and black/white endpoints fixed. GDI+ does not publish the
// intermediate curve samples for these adjustments.
fn upper_response(x: f32, threshold: f32) -> f32 {
    if x > threshold {
        (x - threshold) * (1. - x) / (1. - threshold)
    } else {
        0.
    }
}

fn lower_response(x: f32, threshold: f32) -> f32 {
    if x < threshold {
        (threshold - x) * x / threshold
    } else {
        0.
    }
}

fn color_curve(op: i32, v: f32, value: i32) -> f32 {
    let x = v / 255.;
    let amount = value as f32;
    match op {
        // Exposure scales distance from black, density from white.
        0 => v * (1. + amount / 255.),
        1 => 255. - (255. - v) * (1. - amount / 255.),
        2 => contrast_curve(v, value),
        3 => v + 255. * amount / 100. * upper_response(x, 0.5),
        4 => v + 255. * amount / 100. * lower_response(x, 0.5),
        5 => v + 255. * amount / 100. * x * (1. - x),
        // White/black saturation linearly stretch [0, t] or [t, 255]
        // respectively. Preserve black and white for degenerate intervals.
        6 if v > amount => 255.,
        6 => v * 255. / amount.max(1.),
        _ if v < amount => 0.,
        _ if amount == 255. => 255.,
        _ => (v - amount) * 255. / (255. - amount),
    }
}

fn hue_rgb(h: f32) -> [f32; 3] {
    let x = 1. - (h % 2. - 1.).abs();
    match h as u32 {
        0 => [1., x, 0.],
        1 => [x, 1., 0.],
        2 => [0., 1., x],
        3 => [0., x, 1.],
        4 => [x, 0., 1.],
        _ => [1., 0., x],
    }
}

fn correct_red_eye(
    areas: &[u8],
    area: RECT,
    pixels: &mut [u8],
    poll: &mut abort::Poll,
) -> ResultOf<()> {
    if areas.is_empty() {
        return Ok(());
    }
    // A two-dimensional difference array takes linear time in the pixel
    // count plus the number of RECTs, even with many overlapping regions.
    let width = area.width() as usize;
    let height = area.height() as usize;
    let mut mask = Vec::<i32>::new();
    mask.try_reserve_exact(pixels.len() / 4)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    mask.resize(pixels.len() / 4, 0);
    for rect in areas.chunks_exact(std::mem::size_of::<RECT>()) {
        let rect = unsafe { rect.as_ptr().cast::<RECT>().read_unaligned() };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let (left, right) = (rect.left.max(area.left), rect.right.min(area.right));
        let (top, bottom) = (rect.top.max(area.top), rect.bottom.min(area.bottom));
        if left >= right || top >= bottom {
            continue;
        }
        let (x0, x1) = ((left - area.left) as usize, (right - area.left) as usize);
        let (y0, y1) = ((top - area.top) as usize, (bottom - area.top) as usize);
        mask[y0 * width + x0] += 1;
        if x1 < width {
            mask[y0 * width + x1] -= 1;
        }
        if y1 < height {
            mask[y1 * width + x0] -= 1;
            if x1 < width {
                mask[y1 * width + x1] += 1;
            }
        }
    }
    for (y, row) in pixels.chunks_exact_mut(width * 4).enumerate() {
        let mut delta = 0;
        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            let i = y * width + x;
            delta += mask[i];
            mask[i] = delta + if y == 0 { 0 } else { mask[i - width] };
            if mask[i] > 0 {
                // Reduce the red reflection in strongly red-dominant pixels
                // to the local green/blue mean, keeping detail and opacity.
                let other = u16::from(pixel[0]) + u16::from(pixel[1]);
                if u16::from(pixel[2]) > other {
                    pixel[2] = (other / 2) as u8;
                }
            }
        }
        if poll.due(width) {
            poll.check()?;
        }
    }
    Ok(())
}

fn adjust_hsl(px: &mut [u8], hue: f32, saturation: f32, lightness: f32) {
    let [b, g, r] = [px[0], px[1], px[2]].map(|v| v as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    let l = (max + min) * 0.5;
    let (h, s) = if chroma == 0.0 {
        (0.0, 0.0)
    } else {
        let h = if max == r {
            (g - b) / chroma
        } else if max == g {
            2.0 + (b - r) / chroma
        } else {
            4.0 + (r - g) / chroma
        };
        let s = chroma / (1.0 - (2.0 * l - 1.0).abs());
        ((h + hue).rem_euclid(6.0), (s * (1.0 + saturation)).min(1.0))
    };
    let l = if lightness < 0.0 {
        l * (1.0 + lightness)
    } else {
        l + (1.0 - l) * lightness
    };
    let c = s * (1.0 - (2.0 * l - 1.0).abs());
    let rgb = hue_rgb(h).map(|v| v * c);
    for (dst, v) in px[..3].iter_mut().rev().zip(rgb) {
        *dst = ((v + l - c * 0.5) * 255.0).round() as u8;
    }
}

// Gaussian amplitudes at small radii, and a variance-matched three-box
// approximation at larger radii to bound worst-case work per pixel. Use the
// usual three-standard-deviation kernel radius. GDI+ documents the radius
// and edge behavior but does not specify a table of convolution weights.
enum Gaussian {
    Sampled(Vec<f64>),
    Boxes([usize; 3]),
}

impl Gaussian {
    fn new(radius: f32) -> Self {
        let sigma = f64::from(radius) / 3.;
        if radius <= 16. {
            let r = radius.ceil() as i32;
            let mut kernel: Vec<_> = (-r..=r)
                .map(|x| (-0.5 * (f64::from(x) / sigma).powi(2)).exp())
                .collect();
            let sum: f64 = kernel.iter().sum();
            for weight in &mut kernel {
                *weight /= sum;
            }
            Self::Sampled(kernel)
        } else {
            // A box with 2r+1 samples contributes r(r+1)/3 to the
            // variance. Mix adjacent radii to approximate sigma squared.
            let r = ((1. + 4. * sigma * sigma).sqrt() - 1.).floor() as usize / 2;
            let variance = (r * (r + 1)) as f64;
            let larger = (3. * (sigma * sigma - variance) / (2 * (r + 1)) as f64).round() as usize;
            Self::Boxes(std::array::from_fn(|i| r + usize::from(i < larger)))
        }
    }

    fn line(&self, source: &mut [[f64; 4]], output: &mut [[f64; 4]], soft: bool) {
        match self {
            Self::Sampled(kernel) => {
                let radius = kernel.len() / 2;
                for (i, dst) in output.iter_mut().enumerate() {
                    let start = i.saturating_sub(radius);
                    let end = (i + radius + 1).min(source.len());
                    let weights = &kernel[start + radius - i..end + radius - i];
                    let mut sum = [0.; 4];
                    for (pixel, &weight) in source[start..end].iter().zip(weights) {
                        for c in 0..4 {
                            sum[c] += pixel[c] * weight;
                        }
                    }
                    if !soft && weights.len() < kernel.len() {
                        let n: f64 = weights.iter().sum();
                        sum = sum.map(|v| v / n);
                    }
                    *dst = sum;
                }
            }
            Self::Boxes([a, b, c]) => {
                moving_average(source, output, *a, soft);
                moving_average(output, source, *b, soft);
                moving_average(source, output, *c, soft);
            }
        }
    }
}

fn moving_average(source: &[[f64; 4]], output: &mut [[f64; 4]], radius: usize, soft: bool) {
    let mut sum = [0.; 4];
    for v in source.iter().take(radius) {
        for c in 0..4 {
            sum[c] += v[c];
        }
    }
    for (i, dst) in output.iter_mut().enumerate() {
        if i > radius {
            for c in 0..4 {
                sum[c] -= source[i - radius - 1][c];
            }
        }
        if i + radius < source.len() {
            for c in 0..4 {
                sum[c] += source[i + radius][c];
            }
        }
        let n = if soft {
            2 * radius + 1
        } else {
            (i + radius + 1).min(source.len()) - i.saturating_sub(radius)
        };
        *dst = sum.map(|v| v / n as f64);
    }
}

fn spatial_filter(
    pixels: &mut [u8],
    width: usize,
    radius: f32,
    sharpen: Option<f32>,
    soft: bool,
    poll: &mut abort::Poll,
) -> ResultOf<()> {
    let height = pixels.len() / (4 * width);
    let kernel = Gaussian::new(radius);
    let mut original = Vec::new();
    if sharpen.is_some() {
        original
            .try_reserve_exact(pixels.len())
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        original.extend_from_slice(pixels);
    }
    // Each pass copies just one row or column into premultiplied form
    // before filtering, so fully transparent source RGB cannot bleed.
    let mut input = vec![[0.; 4]; width.max(height)];
    let mut output = vec![[0.; 4]; width.max(height)];
    for (lines, length, next, step) in
        [(height, width, 4 * width, 4), (width, height, 4, 4 * width)]
    {
        for line in 0..lines {
            for (pos, src) in input[..length].iter_mut().enumerate() {
                let p = &pixels[line * next + pos * step..];
                let a = f64::from(p[3]);
                *src = [
                    f64::from(p[0]) * a,
                    f64::from(p[1]) * a,
                    f64::from(p[2]) * a,
                    a,
                ];
            }
            kernel.line(&mut input[..length], &mut output[..length], soft);
            for (pos, sample) in output[..length].iter().enumerate() {
                let p = &mut pixels[line * next + pos * step..];
                p[3] = sample[3].round() as u8;
                for c in 0..3 {
                    p[c] = if p[3] == 0 {
                        0
                    } else {
                        (sample[c] / sample[3]).round() as u8
                    };
                }
            }
            if poll.due(length) {
                poll.check()?;
            }
        }
    }
    if let Some(amount) = sharpen {
        for (dst, src) in pixels.chunks_exact_mut(4).zip(original.chunks_exact(4)) {
            for c in 0..3 {
                let v = f32::from(src[c]);
                dst[c] = (v + (v - f32::from(dst[c])) * amount).round() as u8;
            }
            dst[3] = src[3];
        }
    }
    Ok(())
}

unsafe fn region(img: &GpImageObj, roi: *const RECT, clip: bool) -> ResultOf<RECT> {
    if img.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    if roi.is_null() {
        return Ok(bounds(img));
    }
    if !guest_buffer(roi, 1, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut rc = roi.read_unaligned();
    if clip {
        // Bitmap::ApplyEffect with a new output bitmap reports just the
        // portion of the input covered by the requested rectangle.
        rc.left = rc.left.max(0);
        rc.top = rc.top.max(0);
        rc.right = rc.right.min(img.width as i32);
        rc.bottom = rc.bottom.min(img.height as i32);
    }
    // Validate both endpoints before subtraction so extreme signed RECT
    // values cannot overflow or wrap into an apparently small allocation.
    if rc.left < 0
        || rc.top < 0
        || rc.right <= rc.left
        || rc.bottom <= rc.top
        || rc.right as u32 > img.width
        || rc.bottom as u32 > img.height
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(rc)
}

fn pixel_count(area: RECT) -> ResultOf<usize> {
    (area.width() as usize)
        .checked_mul(area.height() as usize)
        .filter(|&n| n != 0 && n <= MAX_OWNED_BYTES / 4)
        .ok_or(STATUS_OUT_OF_MEMORY)
}

fn snapshot<T: Copy + Default>(
    img: &GpImageObj,
    input: RECT,
    output: RECT,
    convert: impl Fn(u32) -> T,
) -> ResultOf<Vec<T>> {
    if img.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let count = pixel_count(output)?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    if input == output {
        visit_pixels(img, input, |color| values.push(convert(color)))?;
    } else {
        let stride = output.width() as usize;
        let margin = (input.left - output.left) as usize;
        let mut offset = margin * stride + margin;
        let mut right = offset + input.width() as usize;
        values.resize(count, T::default());
        visit_pixels(img, input, |color| {
            values[offset] = convert(color);
            offset += 1;
            if offset == right {
                offset += 2 * margin;
                right += stride;
            }
        })?;
    }
    Ok(values)
}

fn filtered(img: &GpImageObj, input: RECT, output: RECT, effect: &Effect) -> ResultOf<Vec<u8>> {
    let mut bytes = snapshot(img, input, output, u32::to_le_bytes)?.into_flattened();
    effect.apply(output, &mut bytes, input != output)?;
    Ok(bytes)
}

fn filtered_image(img: &GpImageObj, area: RECT, effect: &Effect) -> ResultOf<GpImageObj> {
    let input = area;
    let area = effect.output_bounds(input)?;
    let bytes = filtered(img, input, area, effect)?;
    let mut output = GpImageObj::new(
        area.width() as u32,
        area.height() as u32,
        PIXEL_FORMAT_32BPP_ARGB,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned {
            bytes,
            stride: area.width() as usize * 4,
        },
    );
    output.xres = img.xres;
    output.yres = img.yres;
    Ok(output)
}

// Stage spans that need original pixel data before writing any output. For
// indexed bitmaps, preserve untouched bits and the original index when a
// palette contains duplicates. For wide bitmaps, preserve all sixteen bits
// of channels unaffected by the byte-based effect, especially alpha.
fn stage_rows(
    img: &GpImageObj,
    area: RECT,
    bytes: &[u8],
    left: usize,
    right: usize,
) -> ResultOf<Vec<u8>> {
    let bits = pixel_format_bpp(img.format).ok_or(STATUS_INVALID_PARAMETER)?;
    if indexed::is_indexed(img.format)
        && (img.palette.entries.is_empty() || img.palette.entries.len() > 1usize << bits)
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let size = (right - left)
        .checked_mul(area.height() as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut packed = Vec::new();
    packed
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let mut row = vec![0; right];
    for (y, src) in (area.top..area.bottom).zip(bytes.chunks_exact(area.width() as usize * 4)) {
        if !read_scanline(img, y as u32, right, &mut row) {
            return Err(STATUS_GENERIC_ERROR);
        }
        for (x, px) in (area.left as usize..).zip(src.chunks_exact(4)) {
            let color = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
            let original = decode_image_pixel(img, &row, x).ok_or(STATUS_GENERIC_ERROR)?;
            if original == color {
                continue;
            }
            if bits > 32 {
                let mut wide =
                    convert::read_wide(img.format, &row, x).ok_or(STATUS_GENERIC_ERROR)?;
                for (i, old) in original.to_le_bytes().into_iter().enumerate() {
                    if px[i] != old {
                        wide[i] = u16::from(px[i]) * 257;
                    }
                }
                if !convert::write_wide(img.format, &mut row, x, wide) {
                    return Err(STATUS_GENERIC_ERROR);
                }
            } else if !encode_image_pixel(img.format, &img.palette, &mut row, x, color) {
                return Err(STATUS_GENERIC_ERROR);
            }
        }
        packed.extend_from_slice(&row[left..right]);
    }
    Ok(packed)
}

// Preflight every affected external row before writing any pixels. The span
// excludes row padding and whole bytes outside the selected rectangle.
fn store_filtered(img: &mut GpImageObj, area: RECT, bytes: &[u8]) -> ResultOf<()> {
    let format = img.format;
    let bits = pixel_format_bpp(format).ok_or(STATUS_INVALID_PARAMETER)?;
    let left = area.left as usize * bits as usize / 8;
    let right = min_row_bytes(area.right as u32, bits).ok_or(STATUS_OUT_OF_MEMORY)?;
    let len = right - left;
    if let PixelBacking::External { scan0, stride } = &img.backing {
        let first = *scan0 as i128 + *stride as i128 * i128::from(area.top) + left as i128;
        let first = usize::try_from(first).map_err(|_| STATUS_GENERIC_ERROR)?;
        if right > stride.unsigned_abs()
            || !pixels::rows(first, *stride, area.height() as u32, len, true)
        {
            return Err(STATUS_GENERIC_ERROR);
        }
    }
    let staged = indexed::is_indexed(format) || bits > 32;
    let packed = if staged {
        stage_rows(img, area, bytes, left, right)?
    } else {
        Vec::new()
    };
    let mut row = if staged || format == PIXEL_FORMAT_32BPP_ARGB {
        Vec::new()
    } else {
        vec![0u8; len]
    };
    for (y, src) in (area.top..area.bottom).zip(bytes.chunks_exact(area.width() as usize * 4)) {
        let data = if staged {
            let offset = (y - area.top) as usize * len;
            &packed[offset..offset + len]
        } else if format == PIXEL_FORMAT_32BPP_ARGB {
            src
        } else {
            for (x, px) in src.chunks_exact(4).enumerate() {
                let color = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                if !encode_pixel_to_row(format, &mut row, x, color) {
                    return Err(STATUS_GENERIC_ERROR);
                }
            }
            &row
        };
        if !pixels::write_span(img, y as u32, left, data) {
            return Err(STATUS_GENERIC_ERROR);
        }
    }
    Ok(())
}

// Do not publish distinct handles or sizes through overlapping output slots.
// Otherwise the second write could destroy a newly allocated return pointer.
fn overlaps<T, U>(a: *mut T, b: *mut U) -> bool {
    !a.is_null()
        && !b.is_null()
        && (a as usize) < (b as usize).saturating_add(std::mem::size_of::<U>())
        && (b as usize) < (a as usize).saturating_add(std::mem::size_of::<T>())
}

// Validate the request before preparing optional lookup tables. The caller
// obtains a fresh image lock after GdipAlloc in case a new-handler reentered.
unsafe fn check_aux_input(bitmap: Handle, roi: *const RECT, clip: bool) -> ResultOf<()> {
    let image = get_image(bitmap).ok_or(STATUS_INVALID_PARAMETER)?;
    let img = image.lock().unwrap_or_else(|e| e.into_inner());
    region(&img, roi, clip).map(|_| ())
}

// Effect::GetAuxData exposes four consecutive ColorLUTParams tables. The
// SDK's Effect destructor uses GdipFree. Keep ownership here until the
// bitmap is committed, so a failed render leaves all caller outputs intact.
struct Auxiliary {
    data: *mut Handle,
    size: *mut i32,
    buffer: Handle,
}

impl Auxiliary {
    unsafe fn prepare(
        api: &str,
        effect: &Effect,
        use_aux: BOOL,
        data: *mut Handle,
        size: *mut i32,
    ) -> ResultOf<Self> {
        let mut aux = Self {
            data: std::ptr::null_mut(),
            size: std::ptr::null_mut(),
            buffer: std::ptr::null_mut(),
        };
        if use_aux == 0 {
            return Ok(aux);
        }
        if !guest_buffer(data, 1, true) || !guest_buffer(size, 1, true) || overlaps(data, size) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        aux.data = data;
        aux.size = size;
        if !matches!(
            effect.kind,
            Kind::BrightnessContrast
                | Kind::ColorBalance
                | Kind::Curve
                | Kind::Levels
                | Kind::HueSaturationLightness
        ) {
            // Other effects have no auxiliary tables, even when requested.
            return Ok(aux);
        }

        // Evaluate the very same channel transforms as the image on all
        // possible input levels and transpose BGRA pixels into four tables.
        let mut ramp: [u8; 1024] = std::array::from_fn(|i| (i / 4) as u8);
        effect.apply(RECT::new(0, 0, 256, 1), &mut ramp, false)?;
        if effect.kind == Kind::HueSaturationLightness {
            let (h, s, l) = (effect.word(0), effect.word(1), effect.word(2));
            if (h != 0 || s != 0) && l.abs() != 100 {
                // A gray ramp cannot encode a hue rotation or saturation
                // change. Do not return an unrelated identity table.
                log::warn!("gdiplus.dll!{api} cannot return coupled HueSaturationLightness auxiliary tables (hue={h}, saturation={s}, lightness={l})");
                return Err(STATUS_NOT_IMPLEMENTED);
            }
        }
        // GdipAlloc delegates to the CRT and can invoke a guest new-handler
        // on allocation failure. Do this outside all object locks, then
        // revalidate the write destinations after any such callback.
        aux.buffer = GdipAlloc(ramp.len());
        if aux.buffer.is_null() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        if !is_initialized() {
            return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
        }
        if !guest_buffer(data, 1, true) || !guest_buffer(size, 1, true) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for (value, pixel) in ramp.chunks_exact(4).enumerate() {
            for (channel, &sample) in pixel.iter().enumerate() {
                aux.buffer
                    .cast::<u8>()
                    .add(channel * 256 + value)
                    .write(sample);
            }
        }
        Ok(aux)
    }

    unsafe fn publish(mut self) {
        if !self.data.is_null() {
            self.data.write_unaligned(self.buffer);
            self.size
                .write_unaligned(if self.buffer.is_null() { 0 } else { 1024 });
            self.buffer = std::ptr::null_mut();
        }
    }
}

impl Drop for Auxiliary {
    fn drop(&mut self) {
        if !self.buffer.is_null() {
            unsafe { GdipFree(self.buffer) };
        }
    }
}

pub unsafe extern "win64" fn GdipBitmapApplyEffect(
    bitmap: Handle,
    handle: Handle,
    roi: *const RECT,
    use_aux: BOOL,
    aux_data: *mut Handle,
    aux_size: *mut i32,
) -> GpStatus {
    let result = || -> ResultOf<()> {
        let value = effect(handle)?;
        if use_aux != 0 {
            check_aux_input(bitmap, roi, false)?;
        }
        let aux = Auxiliary::prepare("GdipBitmapApplyEffect", &value, use_aux, aux_data, aux_size)?;
        let image = get_image(bitmap).ok_or(STATUS_INVALID_PARAMETER)?;
        let mut img = image.lock().unwrap_or_else(|e| e.into_inner());
        let area = region(&img, roi, false)?;
        if !format_is_writable(img.format) && !indexed::is_indexed(img.format) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // Bitmap::ApplyEffect in place explicitly ignores BlurParams.expandEdge.
        let bytes = filtered(&img, area, area, &value)?;
        store_filtered(&mut img, area, &bytes)?;
        drop(img);
        aux.publish();
        Ok(())
    };
    result().err().unwrap_or(STATUS_OK)
}

pub unsafe extern "win64" fn GdipBitmapCreateApplyEffect(
    inputs: *const Handle,
    count: i32,
    handle: Handle,
    roi: *const RECT,
    output_rect: *mut RECT,
    output: *mut Handle,
    use_aux: BOOL,
    aux_data: *mut Handle,
    aux_size: *mut i32,
) -> GpStatus {
    let result = || -> ResultOf<()> {
        let value = effect(handle)?;
        let outputs_valid = || {
            guest_buffer(output, 1, true)
                && (output_rect.is_null() || guest_buffer(output_rect, 1, true))
        };
        if count != 1
            || !guest_buffer(inputs, 1, false)
            || !outputs_valid()
            || overlaps(output, output_rect)
            || (use_aux != 0
                && (overlaps(aux_data, output)
                    || overlaps(aux_data, output_rect)
                    || overlaps(aux_size, output)
                    || overlaps(aux_size, output_rect)))
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let bitmap = inputs.read_unaligned();
        if use_aux != 0 {
            check_aux_input(bitmap, roi, true)?;
        }
        let aux = Auxiliary::prepare(
            "GdipBitmapCreateApplyEffect",
            &value,
            use_aux,
            aux_data,
            aux_size,
        )?;
        if !aux.buffer.is_null() && !outputs_valid() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let image = get_image(bitmap).ok_or(STATUS_INVALID_PARAMETER)?;
        let img = image.lock().unwrap_or_else(|e| e.into_inner());
        let area = region(&img, roi, true)?;
        let result = filtered_image(&img, area, &value)?;
        drop(img);
        let new_handle = insert_image(result);
        if !output_rect.is_null() {
            output_rect.write_unaligned(area);
        }
        output.write_unaligned(new_handle as Handle);
        aux.publish();
        Ok(())
    };
    result().err().unwrap_or(STATUS_OK)
}

pub unsafe extern "win64" fn GdipDrawImageFX(
    graphics: Handle,
    image: Handle,
    source: *const GpRectF,
    transform: Handle,
    handle: Handle,
    attributes: *const c_void,
    unit: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(graphics_entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (rect, unit) = if source.is_null() {
        let img = entry.lock().unwrap_or_else(|e| e.into_inner());
        (
            GpRectF {
                x: 0.0,
                y: 0.0,
                width: img.width as f32,
                height: img.height as f32,
            },
            UNIT_PIXEL,
        )
    } else {
        if unit > 6 || !guest_buffer(source, 1, false) {
            return STATUS_INVALID_PARAMETER;
        }
        (source.read_unaligned(), unit)
    };
    let matrix = if transform.is_null() {
        MATRIX_IDENTITY
    } else {
        let matrices = matrices().lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = matrices.get(&(transform as usize)) else {
            return STATUS_INVALID_PARAMETER;
        };
        *m
    };
    let points = [
        (rect.x, rect.y),
        (rect.x + rect.width, rect.y),
        (rect.x, rect.y + rect.height),
    ]
    .map(|(x, y)| {
        let (x, y) = matrix_transform_pt(&matrix, x, y);
        GpPointF { x, y }
    });
    if points.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
        return STATUS_INVALID_PARAMETER;
    }
    if handle.is_null() {
        return image_ops::draw(graphics, image, points, rect, unit, attributes);
    }
    let value = match effect(handle) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let adjustments = match attributes::effects(attributes, 1) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let mut poll = match abort::Poll::new(graphics, image, std::ptr::null(), std::ptr::null_mut()) {
        Ok(poll) => poll,
        Err(status) => return status,
    };
    let g = graphics_entry.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    let mut view = g.render_view();
    view.world_transform = matrix_multiply(&matrix, &g.world_transform);
    if poll.enabled() {
        // GdiplusAbort::Abort may reenter either object. As in the plain
        // image draw path, release the graphics lock before any callbacks.
        drop(g);
        if let Err(status) = poll.check() {
            return status;
        }
    }
    // Keep one snapshot in the format expected by the common rasterizer.
    // In particular this never registers a transient image handle or holds
    // the source lock while drawing onto the same bitmap.
    let img = entry.lock().unwrap_or_else(|e| e.into_inner());
    if img.lock_state.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    let (sx, sy) = (
        state::unit_factor(unit, img.xres),
        state::unit_factor(unit, img.yres),
    );
    let area = bounds(&img);
    let output = match value.output_bounds(area) {
        Ok(bounds) => bounds,
        Err(err) => return err,
    };
    let mut pixels = match snapshot(&img, area, output, |color| color) {
        Ok(pixels) => pixels,
        Err(err) => return err,
    };
    drop(img);
    if poll.due(pixels.len()) {
        if let Err(status) = poll.check() {
            return status;
        }
    }
    // This is our own Vec<u32>, never guest memory. All u32 bit patterns
    // are valid and the target is little-endian, so its bytes are BGRA.
    let bytes = std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast::<u8>(), pixels.len() * 4);
    if let Err(err) = value.apply_drawing(output, bytes, output != area, &mut poll) {
        return err;
    }
    if let Some(adjustments) = &adjustments {
        for batch in pixels.chunks_mut(BATCH_PIXELS) {
            for color in batch.iter_mut() {
                *color = adjustments.apply(*color);
            }
            if poll.due(batch.len()) {
                if let Err(status) = poll.check() {
                    return status;
                }
            }
        }
    }
    let pad = -output.left as f32;
    // An explicit source rectangle still addresses the unfiltered image.
    // A null rectangle draws the entire result, including soft blur edges.
    let rect = if source.is_null() {
        GpRectF {
            x: output.left as f32,
            y: output.top as f32,
            width: output.width() as f32,
            height: output.height() as f32,
        }
    } else {
        rect
    };
    draw_argb_snapshot_checked(
        &view,
        output.width() as u32,
        output.height() as u32,
        &pixels,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        rect.x * sx + pad,
        rect.y * sy + pad,
        rect.width * sx,
        rect.height * sy,
        adjustments.as_ref(),
        &mut poll,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    struct Session(usize);

    impl Session {
        unsafe fn start() -> Self {
            let mut token = 0;
            let input = [2u64, 0, 0];
            assert_eq!(
                GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
                STATUS_OK
            );
            Self(token)
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { GdiplusShutdown(self.0) }
        }
    }

    unsafe fn make_effect(kind: Kind) -> Handle {
        let guid = KINDS.iter().find(|(_, k)| *k == kind).unwrap().0;
        let mut handle = null_mut();
        assert_eq!(GdipCreateEffect(&guid, &mut handle), STATUS_OK);
        handle
    }

    unsafe fn bitmap(width: i32, height: i32) -> Handle {
        let mut handle = null_mut();
        assert_eq!(
            GdipCreateBitmapFromScan0(
                width,
                height,
                0,
                PIXEL_FORMAT_32BPP_ARGB,
                null_mut(),
                &mut handle
            ),
            STATUS_OK
        );
        handle
    }

    unsafe fn pixel(img: Handle, x: i32, y: i32) -> u32 {
        let mut argb = 0;
        assert_eq!(GdipBitmapGetPixel(img, x, y, &mut argb), STATUS_OK);
        argb
    }

    #[test]
    fn wine12_effect_names_and_ordinals() {
        macro_rules! check {
            ($slot:literal, $api:ident) => {
                assert_eq!(
                    crate::lookup("gdiplus.dll", stringify!($api)),
                    Some($api as *const ())
                );
                assert_eq!(
                    crate::lookup_ordinal("gdiplus.dll", $slot),
                    Some($api as *const ())
                );
            };
        }
        check!(613, GdipCreateEffect);
        check!(614, GdipDeleteEffect);
        check!(615, GdipGetEffectParameterSize);
        check!(616, GdipGetEffectParameters);
        check!(617, GdipSetEffectParameters);
        check!(619, GdipBitmapCreateApplyEffect);
        check!(620, GdipBitmapApplyEffect);
        check!(621, GdipBitmapGetHistogram);
        check!(622, GdipBitmapGetHistogramSize);
        check!(626, GdipDrawImageFX);
    }

    #[test]
    fn wine12_effect_guids_sizes_and_unaligned_parameters() {
        unsafe {
            let _session = Session::start();
            let mut guid = [0u8; 18];
            let guid_ptr = guid.as_mut_ptr().add(1).cast::<[u8; 16]>();
            let mut raw = [0xadu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(
                GdipCreateEffect(guid_ptr, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipCreateEffect(guid_ptr, out), WIN32_ERROR);
            assert!(out.read_unaligned().is_null());
            let mut storage = [0xceu8; 6];
            let size = storage.as_mut_ptr().add(1).cast::<u32>();
            for ((id, _), expected) in KINDS
                .into_iter()
                .zip([8, 8, 100, 1024, 8, 12, 12, 8, 12, 16, 12])
            {
                guid_ptr.write_unaligned(id);
                assert_eq!(GdipCreateEffect(guid_ptr, out), STATUS_OK);
                let handle = out.read_unaligned();
                assert!(!handle.is_null());
                assert_eq!(GdipGetEffectParameterSize(handle, size), STATUS_OK);
                assert_eq!(size.read_unaligned(), expected);
                assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
                assert_eq!(GdipDeleteEffect(handle), STATUS_INVALID_PARAMETER);
                assert_eq!(
                    GdipGetEffectParameterSize(handle, size),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                (raw[0], raw[9], storage[0], storage[5]),
                (0xad, 0xad, 0xce, 0xce)
            );

            let handle = make_effect(Kind::Matrix);
            let mut bytes = [0xbau8; 102];
            let p = bytes.as_mut_ptr().add(1).cast::<c_void>();
            let matrix: [f32; 25] = std::array::from_fn(|i| (i / 5 * (i % 5) + 1) as f32);
            p.cast::<[f32; 25]>().write_unaligned(matrix);
            assert_eq!(
                GdipSetEffectParameters(handle, p, 99),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipSetEffectParameters(handle, p, 101),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipSetEffectParameters(handle, p, 100), STATUS_OK);
            bytes[1..101].fill(0);
            size.write_unaligned(99);
            assert_eq!(
                GdipGetEffectParameters(handle, size, p),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(size.read_unaligned(), 99);
            assert_eq!(bytes[1..101], [0; 100]);
            size.write_unaligned(101);
            assert_eq!(GdipGetEffectParameters(handle, size, p), STATUS_OK);
            assert_eq!(size.read_unaligned(), 100);
            assert_eq!(p.cast::<[f32; 25]>().read_unaligned(), matrix);
            assert_eq!((bytes[0], bytes[101]), (0xba, 0xba));
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
        }
    }

    #[test]
    fn wine12_histogram_channels_and_failure_atomicity() {
        unsafe {
            let _session = Session::start();
            let mut n = 0;
            assert_eq!(GdipBitmapGetHistogramSize(10, &mut n), STATUS_OK);
            assert_eq!(n, 256);
            assert_eq!(
                GdipBitmapGetHistogramSize(0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let img = bitmap(2, 1);
            assert_eq!(GdipBitmapSetPixel(img, 0, 0, 0x80102030), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(img, 1, 0, 0xff00ff00), STATUS_OK);
            let mut raw = [0x5au8; 1026];
            let a = raw.as_mut_ptr().add(1).cast::<u32>();
            let (mut r, mut g, mut b) = ([0u32; 256], [0u32; 256], [0u32; 256]);
            let (rp, gp, bp) = (r.as_mut_ptr(), g.as_mut_ptr(), b.as_mut_ptr());
            let hist = |f, k, p1, p2, p3| GdipBitmapGetHistogram(img, f, k, a, p1, p2, p3);
            assert_eq!(
                hist(8, n, null_mut(), null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(hist(0, n, rp, gp, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(hist(2, n, rp, gp, bp), STATUS_INVALID_PARAMETER);
            assert_eq!(hist(2, 257, rp, gp, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                hist(3, n, rp, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(raw, [0x5a; 1026]);
            assert_eq!(hist(0, n, rp, gp, bp), STATUS_OK);
            assert_eq!(
                (a.add(128).read_unaligned(), a.add(255).read_unaligned()),
                (1, 1)
            );
            assert_eq!((r[16], g[32], b[48]), (1, 1, 1));
            assert_eq!(hist(1, n, rp, gp, bp), STATUS_OK);
            assert_eq!((r[8], g[16], b[24], r[16]), (1, 1, 1, 0));
            assert_eq!(hist(2, n, rp, gp, null_mut()), STATUS_OK);
            assert_eq!((a.add(16).read_unaligned(), r[32], g[48]), (1, 1, 1));
            for (format, values) in [
                (3, [29, 150]),
                (4, [48, 0]),
                (5, [32, 255]),
                (6, [16, 0]),
                (7, [128, 255]),
            ] {
                assert_eq!(
                    hist(format, n, null_mut(), null_mut(), null_mut()),
                    STATUS_OK
                );
                let bins = a.cast::<[u32; 256]>().read_unaligned();
                assert_eq!(bins.iter().sum::<u32>(), 2);
                assert_eq!((bins[values[0]], bins[values[1]]), (1, 1));
            }
            assert_eq!((raw[0], raw[1025]), (0x5a, 0x5a));
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn indexed_histogram_and_effect_copy_follow_the_palette() {
        unsafe {
            let _session = Session::start();
            let mut raw = [0x5a, 0x12, 0x10, 0xad, 0xee];
            let mut img = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    1,
                    4,
                    PIXEL_FORMAT_4BPP_INDEXED,
                    raw.as_mut_ptr().add(1),
                    &mut img
                ),
                STATUS_OK
            );
            let palette = [1, 3, 0x00000000, 0x80203040, 0xffa0b0c0];
            assert_eq!(GdipSetImagePalette(img, palette.as_ptr()), STATUS_OK);
            let mut bins = [0u32; 256];
            let histogram =
                |p| GdipBitmapGetHistogram(img, 7, 256, p, null_mut(), null_mut(), null_mut());
            assert_eq!(histogram(bins.as_mut_ptr()), STATUS_OK);
            assert_eq!((bins[128], bins[255]), (2, 1));

            let handle = make_effect(Kind::BrightnessContrast);
            let adjust = [5i32, 0];
            assert_eq!(
                GdipSetEffectParameters(handle, adjust.as_ptr().cast(), 8),
                STATUS_OK
            );
            let mut dst = null_mut();
            assert_eq!(
                GdipBitmapCreateApplyEffect(
                    &img,
                    1,
                    handle,
                    null(),
                    null_mut(),
                    &mut dst,
                    0,
                    null_mut(),
                    null_mut()
                ),
                STATUS_OK
            );
            assert_eq!(pixel(dst, 1, 0), 0xffa5b5c5);
            assert_eq!(pixel(dst, 2, 0), 0x80253545);
            assert_eq!(
                GdipBitmapApplyEffect(img, handle, null(), 0, null_mut(), null_mut()),
                STATUS_OK
            );
            assert_eq!(raw, [0x5a, 0x12, 0x10, 0xad, 0xee]);

            // Index 2 is no longer mapped. Do not publish a partial result.
            assert_eq!(
                GdipSetImagePalette(img, [1, 2, 0, 0xff000000].as_ptr()),
                STATUS_OK
            );
            bins.fill(0xabab_abab);
            assert_eq!(histogram(bins.as_mut_ptr()), STATUS_GENERIC_ERROR);
            assert_eq!(bins, [0xabab_abab; 256]);
            let mut aux = img;
            let mut size = -9;
            assert_eq!(
                GdipBitmapApplyEffect(img, handle, null(), 1, &mut aux, &mut size),
                STATUS_GENERIC_ERROR
            );
            assert_eq!((aux, size), (img, -9));
            assert_eq!(raw, [0x5a, 0x12, 0x10, 0xad, 0xee]);
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn indexed_effect_preserves_siblings_duplicate_indices_and_signed_rows() {
        unsafe {
            let _session = Session::start();
            let handle = make_effect(Kind::BrightnessContrast);
            let params = [255i32, 0];
            assert_eq!(
                GdipSetEffectParameters(handle, params.as_ptr().cast(), 8),
                STATUS_OK
            );
            for (fmt, width, left, right, src, expected) in [
                (
                    PIXEL_FORMAT_1BPP_INDEXED,
                    20,
                    11,
                    18,
                    [0x51, 0x80, 0x2a, 0xee],
                    [0x51, 0x9f, 0xea, 0xee],
                ),
                (
                    PIXEL_FORMAT_4BPP_INDEXED,
                    7,
                    3,
                    5,
                    [0x51, 0x12, 0x03, 0xee],
                    [0x51, 0x12, 0x13, 0xee],
                ),
                (
                    PIXEL_FORMAT_8BPP_INDEXED,
                    4,
                    1,
                    3,
                    [0x51, 0x02, 0x00, 0xee],
                    [0x51, 0x02, 0x01, 0xee],
                ),
            ] {
                let mut raw = [0x5au8; 10];
                raw[5..9].copy_from_slice(&src);
                let mut img = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(width, 2, -4, fmt, raw.as_mut_ptr().add(5), &mut img),
                    STATUS_OK
                );
                let palette = [0, 3, 0xff000000, 0xffffffff, 0xffffffff];
                if fmt != PIXEL_FORMAT_1BPP_INDEXED {
                    assert_eq!(GdipSetImagePalette(img, palette.as_ptr()), STATUS_OK);
                }
                let roi = RECT::new(left, 0, right, 1);
                let apply = || GdipBitmapApplyEffect(img, handle, &roi, 0, null_mut(), null_mut());
                let mut lock = std::mem::MaybeUninit::<BitmapData>::uninit();
                assert_eq!(
                    GdipBitmapLockBits(img, null(), IMAGE_LOCK_MODE_READ, fmt, lock.as_mut_ptr()),
                    STATUS_OK
                );
                assert_eq!(apply(), STATUS_OBJECT_BUSY);
                assert_eq!(GdipBitmapUnlockBits(img, lock.as_mut_ptr()), STATUS_OK);
                assert_eq!(&raw[5..9], &src);
                assert_eq!(apply(), STATUS_OK);
                assert_eq!(&raw[5..9], &expected);
                assert_eq!(&raw[..5], &[0x5a; 5]);
                assert_eq!(raw[9], 0x5a);
                if fmt == PIXEL_FORMAT_1BPP_INDEXED {
                    // An out-of-range palette entry must not wrap into one bit.
                    assert_eq!(GdipSetImagePalette(img, palette.as_ptr()), STATUS_OK);
                    assert_eq!(apply(), STATUS_INVALID_PARAMETER);
                    assert_eq!(&raw[5..9], &expected);
                }
                assert_eq!(GdipDisposeImage(img), STATUS_OK);
            }
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
        }
    }

    #[test]
    fn auxiliary_tables_match_each_channel_and_survive_effect_disposal() {
        unsafe {
            let _session = Session::start();
            let original: [u32; 256] = std::array::from_fn(|i| {
                let v = i as u8;
                u32::from_le_bytes([v, !v, v.wrapping_add(37), v.wrapping_mul(13)])
            });
            let mut pixels = original;
            let mut img = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    256,
                    1,
                    1024,
                    PIXEL_FORMAT_32BPP_ARGB,
                    pixels.as_mut_ptr().cast(),
                    &mut img
                ),
                STATUS_OK
            );
            let lut = make_effect(Kind::Lut);
            for (kind, params) in [
                (Kind::BrightnessContrast, [27i32, -21, 0]),
                (Kind::ColorBalance, [-40, 0, 67]),
                (Kind::Curve, [2, 2, 57]),
                (Kind::Levels, [60, -35, 40]),
                (Kind::HueSaturationLightness, [0, 0, 46]),
                (Kind::HueSaturationLightness, [-60, 100, -100]),
            ] {
                pixels.copy_from_slice(&original);
                let handle = make_effect(kind);
                assert_eq!(
                    GdipSetEffectParameters(handle, params.as_ptr().cast(), kind.size() as u32),
                    STATUS_OK
                );
                let mut raw = [0x5au8; 14];
                let data = raw.as_mut_ptr().add(1).cast::<Handle>();
                let size = raw.as_mut_ptr().add(9).cast::<i32>();
                let mut result = null_mut();
                assert_eq!(
                    GdipBitmapCreateApplyEffect(
                        &img,
                        1,
                        handle,
                        null(),
                        null_mut(),
                        &mut result,
                        1,
                        data,
                        size
                    ),
                    STATUS_OK
                );
                assert_eq!(pixels, original);
                assert_eq!((raw[0], raw[13]), (0x5a, 0x5a));
                assert_eq!(size.read_unaligned(), 1024);
                let aux = data.read_unaligned();
                assert!(!aux.is_null());
                let mut other = null_mut();
                let mut len = 0;
                assert_eq!(
                    GdipBitmapApplyEffect(img, handle, null(), 1, &mut other, &mut len),
                    STATUS_OK
                );
                assert_eq!(len, 1024);
                assert!(!other.is_null());
                assert_ne!(aux, other);
                assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
                let table = aux.cast::<[u8; 1024]>().read_unaligned();
                assert_eq!(table, other.cast::<[u8; 1024]>().read_unaligned());
                for (i, color) in original.iter().enumerate() {
                    let mut bytes = color.to_le_bytes();
                    for (channel, sample) in bytes.iter_mut().enumerate() {
                        *sample = table[channel * 256 + *sample as usize];
                    }
                    assert_eq!(bytes[3], color.to_le_bytes()[3]);
                    assert_eq!(pixels[i], u32::from_le_bytes(bytes));
                    assert_eq!(pixel(result, i as i32, 0), pixels[i]);
                }
                assert_eq!(GdipSetEffectParameters(lut, aux, 1024), STATUS_OK);
                GdipFree(aux);
                GdipFree(other);
                let applied = pixels;
                pixels.copy_from_slice(&original);
                assert_eq!(
                    GdipBitmapApplyEffect(img, lut, null(), 0, data, size),
                    STATUS_OK
                );
                assert_eq!(pixels, applied);
                assert_eq!(data.read_unaligned(), aux);
                assert_eq!(size.read_unaligned(), 1024);
                assert_eq!(GdipDisposeImage(result), STATUS_OK);
            }
            assert_eq!(GdipDeleteEffect(lut), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn overlapping_auxiliary_output_slots_cannot_overwrite_a_returned_handle() {
        unsafe {
            let _session = Session::start();
            let img = bitmap(1, 1);
            let handle = make_effect(Kind::BrightnessContrast);
            let mut storage = [0xa5u8; 24];
            let data = storage.as_mut_ptr().add(1).cast();
            let size = storage.as_mut_ptr().add(8).cast();
            assert_eq!(
                GdipBitmapApplyEffect(img, handle, null(), 1, data, size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipBitmapCreateApplyEffect(
                    &img,
                    1,
                    handle,
                    null(),
                    null_mut(),
                    data,
                    1,
                    data,
                    &mut 0
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipBitmapCreateApplyEffect(
                    &img,
                    1,
                    handle,
                    null(),
                    storage.as_mut_ptr().cast(),
                    data,
                    0,
                    null_mut(),
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(storage, [0xa5; 24]);
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn extended_pixels_keep_untouched_channels_and_padding_when_an_effect_changes_blue() {
        unsafe {
            let _session = Session::start();
            let handle = make_effect(Kind::Lut);
            let mut lut: [u8; 1024] = std::array::from_fn(|i| i as u8);
            lut[..256].fill(0x33);
            assert_eq!(
                GdipSetEffectParameters(handle, lut.as_ptr().cast(), 1024),
                STATUS_OK
            );
            for (format, offset, expected) in [
                (PIXEL_FORMAT_48BPP_RGB, 7, 0x3333u16),
                (PIXEL_FORMAT_64BPP_ARGB, 9, 0x3333),
                (PIXEL_FORMAT_64BPP_PARGB, 9, 0x1111),
            ] {
                let mut storage = [0xa5u8; 18];
                let sample = [1u16, 0x0611, 0x5555, 0x5555];
                storage
                    .as_mut_ptr()
                    .add(offset)
                    .cast::<[u16; 4]>()
                    .write_unaligned(sample);
                let mut result = storage;
                result[offset..offset + 2].copy_from_slice(&expected.to_le_bytes());
                let mut bitmap = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        2,
                        1,
                        16,
                        format,
                        storage.as_mut_ptr().add(1),
                        &mut bitmap
                    ),
                    STATUS_OK
                );
                let roi = RECT::new(1, 0, 2, 1);
                assert_eq!(
                    GdipBitmapApplyEffect(bitmap, handle, &roi, 0, null_mut(), null_mut()),
                    STATUS_OK
                );
                assert_eq!(storage, result);
                assert_eq!(pixel(bitmap, 1, 0) & 255, 0x33);
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            }
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
        }
    }

    #[test]
    fn coupled_hsl_rejects_auxiliary_tables_without_publishing_results() {
        unsafe {
            let _session = Session::start();
            let img = bitmap(1, 1);
            let handle = make_effect(Kind::HueSaturationLightness);
            let mut result = img;
            let mut aux = img;
            let mut size = -1;
            let mut output = RECT::new(2, 3, 4, 5);
            assert_eq!(GdipBitmapSetPixel(img, 0, 0, 0xffff0000), STATUS_OK);
            for (params, expected) in [
                ([120i32, 0, 0], STATUS_NOT_IMPLEMENTED),
                ([0, -50, 10], STATUS_NOT_IMPLEMENTED),
                ([181, 0, 0], STATUS_INVALID_PARAMETER),
            ] {
                assert_eq!(
                    GdipSetEffectParameters(handle, params.as_ptr().cast(), 12),
                    STATUS_OK
                );
                assert_eq!(
                    GdipBitmapApplyEffect(null_mut(), handle, null(), 1, &mut aux, &mut size),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    GdipBitmapCreateApplyEffect(
                        &img,
                        1,
                        handle,
                        null(),
                        &mut output,
                        null_mut(),
                        1,
                        &mut aux,
                        &mut size
                    ),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    GdipBitmapApplyEffect(img, handle, null(), 1, &mut aux, &mut size),
                    expected
                );
                assert_eq!(
                    GdipBitmapCreateApplyEffect(
                        &img,
                        1,
                        handle,
                        null(),
                        &mut output,
                        &mut result,
                        1,
                        &mut aux,
                        &mut size
                    ),
                    expected
                );
                assert_eq!((result, aux, size), (img, img, -1));
                assert_eq!(output, RECT::new(2, 3, 4, 5));
                assert_eq!(pixel(img, 0, 0), 0xffff0000);
            }
            assert_eq!(
                GdipBitmapApplyEffect(img, handle, null(), 1, null_mut(), &mut size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(size, -1);
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn lut_create_and_apply_respect_roi_negative_stride_and_padding() {
        unsafe {
            let _session = Session::start();
            let mut storage = [0xabu8; 26];
            let mut img = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    2,
                    -12,
                    PIXEL_FORMAT_24BPP_RGB,
                    storage.as_mut_ptr().add(13),
                    &mut img
                ),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(img, 1, 0, 0xff123456), STATUS_OK);
            let original = storage;
            let handle = make_effect(Kind::Lut);
            let mut lut: [u8; 1024] = std::array::from_fn(|i| i as u8);
            lut[0x56] = 0xaa;
            lut[256 + 0x34] = 0xbb;
            lut[512 + 0x12] = 0xcc;
            lut[768 + 0xff] = 0xdd;
            assert_eq!(
                GdipSetEffectParameters(handle, lut.as_ptr().cast(), 1024),
                STATUS_OK
            );
            let rc = RECT::new(1, 0, 3, 1);
            let mut dst = null_mut();
            let mut result_rect = RECT::default();
            let (mut aux, mut size) = (img, -1);
            assert_eq!(
                GdipBitmapCreateApplyEffect(
                    &img,
                    1,
                    handle,
                    &rc,
                    &mut result_rect,
                    &mut dst,
                    1,
                    &mut aux,
                    &mut size
                ),
                STATUS_OK
            );
            assert_eq!((aux, size), (null_mut(), 0));
            assert_eq!(result_rect, rc);
            assert_eq!(pixel(dst, 0, 0), 0xddccbbaa);
            assert_eq!(pixel(dst, 1, 0), 0xddababab);
            assert_eq!(
                GdipBitmapGetPixel(dst, 2, 0, &mut 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(storage, original);

            let apply = |r| GdipBitmapApplyEffect(img, handle, r, 0, null_mut(), null_mut());
            assert_eq!(
                apply(&RECT::new(i32::MIN, 0, i32::MAX, 1)),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(apply(&RECT::new(0, 1, 1, 1)), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipBitmapApplyEffect(img, handle, &rc, 1, &mut aux, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(storage, original);
            assert_eq!(apply(&rc), STATUS_OK);
            let mut expected = original;
            expected[16..19].copy_from_slice(&[0xaa, 0xbb, 0xcc]);
            assert_eq!(storage, expected);
            assert_eq!(pixel(img, 1, 0), 0xffccbbaa);
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
        }
    }

    #[test]
    fn filtered_draw_checks_abort_before_writing_and_allows_safe_callback_queries() {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Hook {
            methods: *const usize,
            src: Handle,
            graphics: Handle,
            effect: Handle,
            calls: u32,
            stop: u32,
            reentry_ok: bool,
        }
        unsafe extern "win64" fn abort_draw(
            this: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let slot = this as *mut Hook;
            let mut hook = slot.read_unaligned();
            hook.calls += 1;
            let mut color = 0;
            hook.reentry_ok &= GdipBitmapGetPixel(hook.src, 0, 0, &mut color) == STATUS_OK
                && color == 0xff11_2233
                && GdipDisposeImage(hook.src) == STATUS_OBJECT_BUSY
                && GdipDeleteGraphics(hook.graphics) == STATUS_OBJECT_BUSY
                && GdipDrawImageFX(
                    hook.graphics,
                    hook.src,
                    null(),
                    null_mut(),
                    hook.effect,
                    null(),
                    UNIT_PIXEL,
                ) == STATUS_OBJECT_BUSY;
            slot.write_unaligned(hook);
            if hook.calls == hook.stop {
                0x8000_4004
            } else {
                0
            }
        }
        unsafe {
            let _session = Session::start();
            let src = bitmap(256, 256);
            let dst = bitmap(1, 1);
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, 0xff11_2233), STATUS_OK);
            let effect = make_effect(Kind::BrightnessContrast);
            assert_eq!(
                GdipSetEffectParameters(effect, [1i32, 0].as_ptr().cast(), 8),
                STATUS_OK
            );
            let blur = make_effect(Kind::Blur);
            assert_eq!(
                GdipSetEffectParameters(blur, [2.0f32.to_bits(), 0].as_ptr().cast(), 8),
                STATUS_OK
            );
            let mut graphics = null_mut();
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut graphics), STATUS_OK);
            let draw = |effect| {
                GdipDrawImageFX(
                    graphics,
                    src,
                    null(),
                    null_mut(),
                    effect,
                    null(),
                    UNIT_PIXEL,
                )
            };
            let methods = crate::com::register_vtable([abort_draw as *const () as usize]);
            // A 256x256 snapshot and each blur axis consume one poll budget.
            for (stop, effect) in [(1, effect), (2, effect), (3, effect), (3, blur), (4, blur)] {
                let mut hook = Hook {
                    methods: methods.as_ptr(),
                    src,
                    graphics,
                    effect,
                    calls: 0,
                    stop,
                    reentry_ok: true,
                };
                let set = |object| {
                    if stop == 1 {
                        abort::GdipGraphicsSetAbort(graphics, object)
                    } else {
                        abort::GdipImageSetAbort(src, object)
                    }
                };
                assert_eq!(set((&mut hook as *mut Hook).cast()), STATUS_OK);
                assert_eq!(draw(effect), 9); // Aborted
                assert_eq!(set(null_mut()), STATUS_OK);
                assert!(hook.reentry_ok);
                assert_eq!(hook.calls, stop);
                assert_eq!(pixel(dst, 0, 0), 0);
            }
            assert_eq!(draw(effect), STATUS_OK);
            assert_eq!(pixel(dst, 0, 0), 0xff12_2334);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDeleteEffect(effect), STATUS_OK);
            assert_eq!(GdipDeleteEffect(blur), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
        }
    }

    #[test]
    fn draw_fx_transforms_the_source_without_mutating_it() {
        unsafe {
            let _session = Session::start();
            let src = bitmap(2, 1);
            let dst = bitmap(4, 2);
            let (mut graphics, mut transform, mut attr) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut graphics), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 1, 0, 0xff112233), STATUS_OK);
            let handle = make_effect(Kind::Matrix);
            let mut matrix = [[0.0f32; 5]; 5];
            for (row, col) in [2usize, 1, 0, 3, 4].into_iter().enumerate() {
                matrix[row][col] = 1.0;
            }
            assert_eq!(
                GdipSetEffectParameters(handle, matrix.as_ptr().cast(), 100),
                STATUS_OK
            );
            assert_eq!(
                GdipCreateMatrix2(1.0, 0.0, 0.0, 1.0, 1.0, 1.0, &mut transform),
                STATUS_OK
            );
            assert_eq!(GdipCreateImageAttributes(&mut attr), STATUS_OK);
            let remap = [[0xff332211, 0xffaabbcc]];
            assert_eq!(
                GdipSetImageAttributesRemapTable(attr, 1, 1, 1, remap.as_ptr()),
                STATUS_OK
            );
            let rect = GpRectF {
                x: 1.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            };
            assert_eq!(
                GdipDrawImageFX(graphics, src, &rect, transform, handle, attr, UNIT_PIXEL),
                STATUS_OK
            );
            assert_eq!(pixel(dst, 2, 1), 0xffaabbcc);
            assert_eq!(pixel(dst, 1, 1), 0);
            assert_eq!(pixel(src, 1, 0), 0xff112233);
            assert_eq!(
                GdipDrawImageFX(
                    graphics,
                    src,
                    null(),
                    null_mut(),
                    null_mut(),
                    null(),
                    UNIT_PIXEL
                ),
                STATUS_OK
            );
            assert_eq!(pixel(dst, 1, 0), 0xff112233);
            assert_eq!(GdipDeleteMatrix(transform), STATUS_OK);
            assert_eq!(
                GdipDrawImageFX(graphics, src, &rect, transform, handle, attr, UNIT_PIXEL),
                STATUS_INVALID_PARAMETER
            );

            let mut locked = std::mem::MaybeUninit::<BitmapData>::uninit();
            assert_eq!(
                GdipBitmapLockBits(
                    src,
                    null(),
                    IMAGE_LOCK_MODE_READ,
                    PIXEL_FORMAT_32BPP_ARGB,
                    locked.as_mut_ptr()
                ),
                STATUS_OK
            );
            assert_eq!(
                GdipBitmapApplyEffect(src, handle, null(), 0, null_mut(), null_mut()),
                STATUS_OBJECT_BUSY
            );
            assert_eq!(
                GdipDrawImageFX(
                    graphics,
                    src,
                    null(),
                    null_mut(),
                    handle,
                    null(),
                    UNIT_PIXEL
                ),
                STATUS_OBJECT_BUSY
            );
            assert_eq!(GdipBitmapUnlockBits(src, locked.as_mut_ptr()), STATUS_OK);
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
        }
    }

    #[test]
    fn cpu_filters_handle_transparency_limits_and_nonfinite_inputs() {
        unsafe {
            let _session = Session::start();
            let img = bitmap(3, 1);
            let apply = |kind, words: &[i32]| {
                let handle = make_effect(kind);
                assert_eq!(
                    GdipSetEffectParameters(
                        handle,
                        words.as_ptr().cast(),
                        std::mem::size_of_val(words) as u32
                    ),
                    STATUS_OK
                );
                let status = GdipBitmapApplyEffect(img, handle, null(), 0, null_mut(), null_mut());
                assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
                status
            };
            assert_eq!(GdipBitmapSetPixel(img, 0, 0, 0xff000000), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(img, 1, 0, 0xffff0000), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(img, 2, 0, 0x000000ff), STATUS_OK);
            assert_eq!(
                apply(Kind::Blur, &[f32::NAN.to_bits() as i32, 0]),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                apply(Kind::BrightnessContrast, &[256, 0]),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(pixel(img, 1, 0), 0xffff0000);
            assert_eq!(apply(Kind::Blur, &[3.0f32.to_bits() as i32, 0]), STATUS_OK);
            assert_eq!(pixel(img, 1, 0), 0xb99f0000);
            assert_eq!(apply(Kind::HueSaturationLightness, &[120, 0, 0]), STATUS_OK);
            assert_eq!(pixel(img, 1, 0), 0xb9009f00);
            assert_eq!(apply(Kind::BrightnessContrast, &[16, 0]), STATUS_OK);
            assert_eq!(pixel(img, 1, 0), 0xb910af10);
            assert_eq!(
                apply(
                    Kind::Sharpen,
                    &[3.0f32.to_bits() as i32, 100.0f32.to_bits() as i32]
                ),
                STATUS_OK
            );
            let sharpened = pixel(img, 2, 0);
            assert_eq!(sharpened & 0xffff00ff, 0x6d100010);
            assert!(sharpened.to_be_bytes()[2] > 224);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn red_eye_copies_guest_array_rebases_output_and_intersects_roi() {
        unsafe {
            let _session = Session::start();
            let handle = make_effect(Kind::RedEye);
            let mut storage = [0xa5u8; 52];
            let header = storage.as_mut_ptr().add(1);
            let source = header.add(17).cast::<RECT>();
            let areas = [RECT::new(1, 0, 3, 1), RECT::new(2, 0, 3, 2)];
            header.cast::<u32>().write_unaligned(2);
            header.add(8).cast::<*mut RECT>().write_unaligned(source);
            source.cast::<[RECT; 2]>().write_unaligned(areas);
            assert_eq!(
                GdipSetEffectParameters(handle, header.cast(), 16),
                STATUS_OK
            );
            storage.fill(0);
            let mut size = 0;
            assert_eq!(GdipGetEffectParameterSize(handle, &mut size), STATUS_OK);
            assert_eq!(size, 48);
            size = 47;
            assert_eq!(
                GdipGetEffectParameters(handle, &mut size, header.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(storage, [0; 52]);
            size = 48;
            assert_eq!(
                GdipGetEffectParameters(handle, &mut size, header.cast()),
                STATUS_OK
            );
            assert_eq!(header.cast::<u32>().read_unaligned(), 2);
            let copied = header.add(8).cast::<*mut RECT>().read_unaligned();
            assert_eq!(copied, header.add(16).cast());
            assert_eq!(copied.cast::<[RECT; 2]>().read_unaligned(), areas);
            assert_eq!((storage[0], storage[49]), (0, 0));
            header
                .add(8)
                .cast::<*mut RECT>()
                .write_unaligned(null_mut());
            assert_eq!(
                GdipSetEffectParameters(handle, header.cast(), 16),
                STATUS_INVALID_PARAMETER
            );
            header.cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(
                GdipSetEffectParameters(handle, header.cast(), 16),
                STATUS_OUT_OF_MEMORY
            );

            let img = bitmap(4, 2);
            for y in 0..2 {
                for x in 0..4 {
                    assert_eq!(GdipBitmapSetPixel(img, x, y, 0x88f02010), STATUS_OK);
                }
            }
            assert_eq!(GdipBitmapSetPixel(img, 1, 0, 0xff3060c0), STATUS_OK);
            let roi = RECT::new(1, -1, 12, 2);
            let mut clipped = RECT::default();
            let mut output = null_mut();
            assert_eq!(
                GdipBitmapCreateApplyEffect(
                    &img,
                    1,
                    handle,
                    &roi,
                    &mut clipped,
                    &mut output,
                    0,
                    null_mut(),
                    null_mut()
                ),
                STATUS_OK
            );
            assert_eq!(clipped, RECT::new(1, 0, 4, 2));
            assert_eq!(pixel(output, 0, 0), 0xff3060c0);
            assert_eq!(pixel(output, 1, 0), 0x88182010);
            assert_eq!(pixel(output, 1, 1), 0x88182010);
            assert_eq!(pixel(output, 2, 0), 0x88f02010);
            assert_eq!(pixel(img, 2, 0), 0x88f02010);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
            assert_eq!(GdipDisposeImage(output), STATUS_OK);
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
        }
    }

    #[test]
    fn curves_levels_color_balance_and_tint_follow_channel_ranges() {
        unsafe {
            let _session = Session::start();
            let img = bitmap(1, 1);
            let apply = |kind, p: &[i32], source, status| {
                let handle = make_effect(kind);
                assert_eq!(GdipBitmapSetPixel(img, 0, 0, source), STATUS_OK);
                assert_eq!(
                    GdipSetEffectParameters(
                        handle,
                        p.as_ptr().cast(),
                        std::mem::size_of_val(p) as u32
                    ),
                    STATUS_OK
                );
                assert_eq!(
                    GdipBitmapApplyEffect(img, handle, null(), 0, null_mut(), null_mut()),
                    status
                );
                assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
                pixel(img, 0, 0)
            };
            let color = 0x7f789620;
            assert_eq!(
                apply(Kind::Curve, &[6, 1, 240], color, STATUS_OK),
                0x7f809620
            );
            assert_eq!(
                apply(Kind::Curve, &[7, 2, 45], color, STATUS_OK),
                0x7f788020
            );
            assert_eq!(
                apply(Kind::Curve, &[6, 0, 100], color, STATUS_OK),
                0x7fffff52
            );
            assert_eq!(
                apply(Kind::Curve, &[3, 0, 100], color, STATUS_OK) & 0xffff00ff,
                color & 0xffff00ff
            );
            assert_eq!(
                apply(Kind::Curve, &[4, 0, -100], color, STATUS_OK) & 0xff00ff00,
                color & 0xff00ff00
            );
            assert_eq!(
                apply(Kind::Curve, &[0, 0, 256], color, STATUS_INVALID_PARAMETER),
                color
            );
            assert_eq!(
                apply(Kind::Curve, &[8, 0, 0], color, STATUS_INVALID_PARAMETER),
                color
            );
            assert_eq!(
                apply(Kind::Curve, &[2, 4, 100], color, STATUS_INVALID_PARAMETER),
                color
            );
            assert_eq!(
                apply(Kind::ColorBalance, &[100, 0, -100], color, STATUS_OK),
                0x7fff9600
            );
            assert_eq!(
                apply(
                    Kind::ColorBalance,
                    &[0, 0, 101],
                    color,
                    STATUS_INVALID_PARAMETER
                ),
                color
            );
            assert_eq!(apply(Kind::Levels, &[100, 0, 0], color, STATUS_OK), color);
            assert_eq!(
                apply(Kind::Levels, &[50, 0, 0], color, STATUS_OK) & 0xffff00ff,
                color & 0xffff00ff
            );
            assert_eq!(
                apply(Kind::Levels, &[100, 100, 0], 0x770080ff, STATUS_OK),
                0x7700c0ff
            );
            assert_eq!(
                apply(Kind::Tint, &[0, 100], 0x44808080, STATUS_OK),
                0x440101ff
            );
            assert_eq!(
                apply(Kind::Tint, &[120, 100], 0x44808080, STATUS_OK),
                0x4401ff01
            );
            assert_eq!(
                apply(Kind::Tint, &[0, -100], 0x44808080, STATUS_OK),
                0x44ffff01
            );
            assert_eq!(
                apply(Kind::Tint, &[181, 0], color, STATUS_INVALID_PARAMETER),
                color
            );
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
        }
    }

    #[test]
    fn gaussian_blur_soft_border_for_new_images_and_in_place_size_invariant() {
        unsafe {
            let _session = Session::start();
            let src = bitmap(1, 1);
            let handle = make_effect(Kind::Blur);
            let params = [3f32.to_bits(), 1];
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, 0xffff0000), STATUS_OK);
            assert_eq!(
                GdipSetEffectParameters(handle, params.as_ptr().cast(), 8),
                STATUS_OK
            );
            let mut output = null_mut();
            let mut rc = RECT::default();
            assert_eq!(
                GdipBitmapCreateApplyEffect(
                    &src,
                    1,
                    handle,
                    null(),
                    &mut rc,
                    &mut output,
                    0,
                    null_mut(),
                    null_mut()
                ),
                STATUS_OK
            );
            assert_eq!(rc, RECT::new(0, 0, 1, 1));
            // Unit sigma yields a 7x7 separable Gaussian. Check the center,
            // axis symmetry, transparent corners and the full expanded extent.
            assert_eq!(pixel(output, 3, 3), 0x29ff0000);
            assert_eq!(pixel(output, 3, 2), 0x19ff0000);
            assert_eq!(pixel(output, 2, 3), 0x19ff0000);
            assert_eq!(pixel(output, 4, 3), 0x19ff0000);
            assert_eq!(pixel(output, 6, 6), 0);
            assert_eq!(
                GdipBitmapGetPixel(output, 7, 3, &mut 0),
                STATUS_INVALID_PARAMETER
            );

            let dst = bitmap(7, 7);
            let (mut graphics, mut transform) = (null_mut(), null_mut());
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut graphics), STATUS_OK);
            assert_eq!(
                GdipCreateMatrix2(1., 0., 0., 1., 3., 3., &mut transform),
                STATUS_OK
            );
            assert_eq!(
                GdipDrawImageFX(graphics, src, null(), transform, handle, null(), UNIT_PIXEL),
                STATUS_OK
            );
            assert_eq!(pixel(dst, 3, 3), pixel(output, 3, 3));
            assert_eq!(pixel(dst, 4, 3), pixel(output, 4, 3));
            assert_eq!(GdipDeleteMatrix(transform), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);

            assert_eq!(
                GdipBitmapApplyEffect(src, handle, null(), 0, null_mut(), null_mut()),
                STATUS_OK
            );
            assert_eq!(pixel(src, 0, 0), 0xffff0000);
            assert_eq!(
                GdipBitmapGetPixel(src, 1, 0, &mut 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteEffect(handle), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(output), STATUS_OK);
        }
    }

    #[test]
    fn large_gaussian_kernel_preserves_energy_and_tracks_variance() {
        let mut input = vec![[0.; 4]; 1025];
        let mut output = input.clone();
        input[512] = [1.; 4];
        Gaussian::new(255.).line(&mut input, &mut output, true);
        let total: f64 = output.iter().map(|c| c[3]).sum();
        let variance: f64 = output
            .iter()
            .enumerate()
            .map(|(i, c)| c[3] * (i as f64 - 512.).powi(2))
            .sum();
        assert!((total - 1.).abs() < 1e-9);
        assert!((variance / 85f64.powi(2) - 1.).abs() < 0.01);
        assert!(output[512][3] > output[600][3]);
        assert!((output[412][3] - output[612][3]).abs() < 1e-9);
    }
}
