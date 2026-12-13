//! Image adjustments applied to ARGB bitmap samples and palette entries.
//! Adapted from Wine 12.0-rc2 dlls/gdiplus/{imageattributes,graphics}.c.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//! Threshold, identity and CMYK output are local implementations
//! of the flat API declared by include/gdiplusflat.h and gdipluscolor.h.
use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;
type Matrix = [[i32; 5]; 5];

#[derive(Clone)]
struct ColorTransform {
    rgb: Matrix,
    gray: Option<Matrix>,
    flags: u32,
}

impl ColorTransform {
    fn apply(&self, argb: u32) -> u32 {
        let [a, r, g, b] = argb.to_be_bytes();
        let matrix = if self.flags != 0 && r == g && g == b {
            let Some(gray) = &self.gray else { return argb };
            gray
        } else {
            &self.rgb
        };
        let component = |i: usize| {
            let mut sum = 0i64;
            for (row, v) in matrix.iter().zip([r, g, b, a, 255]) {
                sum += i64::from(row[i]) * i64::from(v);
            }
            (sum / 256).clamp(0, 255) as u8
        };
        u32::from_be_bytes([component(3), component(0), component(1), component(2)])
    }
}

#[derive(Clone, Default)]
struct Adjustment {
    // SetToIdentity suppresses inherited adjustments. Reset restores inheritance.
    ignore_defaults: bool,
    noop: Option<bool>,
    keys: Option<(u32, u32)>,
    remap: Option<Arc<HashMap<u32, u32>>>,
    matrix: Option<Arc<ColorTransform>>,
    gamma: Option<Arc<[u8; 256]>>,
    threshold: Option<u8>,
    output_channel: Option<u32>,
    profile: Option<Arc<OutputProfile>>,
}

#[derive(Clone)]
struct Attributes {
    adjustments: [Adjustment; 5],
    wrap: u32,
    outside: u32,
}

#[derive(Clone, Default)]
pub(super) struct Effects {
    color: Adjustment,
    pub(super) wrap: u32,
    outside: u32,
}

impl Effects {
    pub(super) fn apply(&self, mut color: u32) -> u32 {
        let a = &self.color;
        if let Some((lo, hi)) = a.keys {
            if [0, 8, 16]
                .into_iter()
                .all(|i| (((lo >> i) & 255)..=((hi >> i) & 255)).contains(&((color >> i) & 255)))
            {
                color = 0;
            }
        }
        if let Some(remap) = &a.remap {
            color = *remap.get(&color).unwrap_or(&color);
        }
        if let Some(matrix) = &a.matrix {
            color = matrix.apply(color);
        }
        if let Some(gamma) = &a.gamma {
            let [alpha, red, green, blue] = color.to_be_bytes();
            color = u32::from_be_bytes([
                alpha,
                gamma[red as usize],
                gamma[green as usize],
                gamma[blue as usize],
            ]);
        }
        if let Some(threshold) = a.threshold {
            let [alpha, red, green, blue] = color.to_be_bytes();
            let binary = |v| if v >= threshold { 255 } else { 0 };
            color = u32::from_be_bytes([alpha, binary(red), binary(green), binary(blue)]);
        }
        if let Some(channel) = a.output_channel {
            // Without a profile use the same RGB -> CMYK conversion as windowscodecs
            // and mscms. An ink separation is white at zero coverage and
            // black at full coverage. Pure black is carried by K alone.
            let [alpha, red, green, blue] = color.to_be_bytes();
            let max = red.max(green).max(blue);
            let gray = if let Some(profile) = &a.profile {
                profile.gray([red, green, blue], channel as usize)
            } else if channel == 3 {
                max
            } else if max == 0 {
                255
            } else {
                let v = [red, green, blue][channel as usize] as u32;
                ((v * 255 + max as u32 / 2) / max as u32) as u8
            };
            color = u32::from_be_bytes([alpha, gray, gray, gray]);
        }
        color
    }

    pub(super) fn sample(&self, pixels: &[u32], w: u32, h: u32, x: i32, y: i32) -> u32 {
        if self.wrap == 4 && (x < 0 || y < 0 || x as u32 >= w || y as u32 >= h) {
            return self.outside;
        }
        let coordinate = |value: i32, size: u32, mask: u32| {
            let size = size as i64;
            let v = value as i64;
            let index = v.rem_euclid(size);
            (if self.wrap & mask != 0 && v.div_euclid(size) & 1 != 0 {
                size - 1 - index
            } else {
                index
            }) as usize
        };
        pixels[coordinate(y, h, 2) * w as usize + coordinate(x, w, 1)]
    }
}

fn table() -> &'static Mutex<HashMap<usize, Attributes>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Attributes>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn clear() {
    table().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn modify(h: Handle, kind: u32, f: impl FnOnce(&mut Adjustment)) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let mut map = table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(a) = map
        .get_mut(&(h as usize))
        .and_then(|a| a.adjustments.get_mut(kind as usize))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    f(a);
    STATUS_OK
}

pub(super) fn effects(h: *const c_void, kind: u32) -> Result<Option<Effects>, GpStatus> {
    if h.is_null() {
        return Ok(None);
    }
    let map = table().lock().unwrap_or_else(|e| e.into_inner());
    let a = map.get(&(h as usize)).ok_or(STATUS_INVALID_PARAMETER)?;
    let setting = a
        .adjustments
        .get(kind as usize)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    let default = if setting.ignore_defaults {
        setting
    } else {
        &a.adjustments[0]
    };
    let color = if setting.noop.or(default.noop) == Some(true) {
        Adjustment::default()
    } else {
        Adjustment {
            ignore_defaults: false,
            noop: None,
            keys: setting.keys.or(default.keys),
            remap: setting.remap.as_ref().or(default.remap.as_ref()).cloned(),
            matrix: setting.matrix.as_ref().or(default.matrix.as_ref()).cloned(),
            gamma: setting.gamma.as_ref().or(default.gamma.as_ref()).cloned(),
            threshold: setting.threshold.or(default.threshold),
            output_channel: setting.output_channel.or(default.output_channel),
            profile: setting
                .profile
                .as_ref()
                .or(default.profile.as_ref())
                .cloned(),
        }
    };
    Ok(Some(Effects {
        color,
        wrap: a.wrap,
        outside: a.outside,
    }))
}

unsafe fn insert(value: Attributes, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0x2_4758_0000);
    let handle = NEXT.fetch_add(8, Ordering::Relaxed);
    table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, value);
    out.write_unaligned(handle as Handle);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipCreateImageAttributes(out: *mut Handle) -> GpStatus {
    insert(
        Attributes {
            adjustments: Default::default(),
            wrap: 4,
            outside: 0,
        },
        out,
    )
}
pub unsafe extern "win64" fn GdipCloneImageAttributes(h: Handle, out: *mut Handle) -> GpStatus {
    let a = table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(h as usize))
        .cloned();
    let Some(a) = a else {
        return STATUS_INVALID_PARAMETER;
    };
    insert(a, out)
}
pub unsafe extern "win64" fn GdipDisposeImageAttributes(h: Handle) -> GpStatus {
    if table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(h as usize))
        .is_some()
    {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}
pub unsafe extern "win64" fn GdipResetImageAttributes(h: Handle, kind: u32) -> GpStatus {
    modify(h, kind, |a| *a = Adjustment::default())
}
pub unsafe extern "win64" fn GdipSetImageAttributesToIdentity(h: Handle, kind: u32) -> GpStatus {
    modify(h, kind, |a| {
        *a = Adjustment {
            ignore_defaults: true,
            ..Adjustment::default()
        }
    })
}

pub unsafe extern "win64" fn GdipSetImageAttributesOutputChannel(
    h: Handle,
    kind: u32,
    on: BOOL,
    channel: u32,
) -> GpStatus {
    if on != 0 && channel > 3 {
        return STATUS_INVALID_PARAMETER;
    }
    modify(h, kind, |a| a.output_channel = (on != 0).then_some(channel))
}

// Convert a CMYK ICC profile into an immutable sRGB-to-ink table once. Neither
// palette adjustment nor rendering keeps borrowed profile data or calls into
// CoreGraphics with an image or attribute-table lock held.
struct OutputProfile {
    shades: Vec<[f32; 4]>,
}

impl OutputProfile {
    const EDGE: usize = 33;

    fn gray(&self, rgb: [u8; 3], channel: usize) -> u8 {
        const N: usize = OutputProfile::EDGE;
        let xyz = rgb.map(|c| c as f32 * (N - 1) as f32 / 255.0);
        let [x, y, z] = xyz.map(|v| (v as usize).min(N - 2));
        let [dx, dy, dz] = [xyz[0] - x as f32, xyz[1] - y as f32, xyz[2] - z as f32];
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let row = |r, g| {
            let i: usize = (r * N + g) * N + z;
            lerp(self.shades[i][channel], self.shades[i + 1][channel], dz)
        };
        let plane = |r| lerp(row(r, y), row(r, y + 1), dy);
        lerp(plane(x), plane(x + 1), dx).round() as u8
    }

    fn from_icc(data: &[u8]) -> Result<Self, GpStatus> {
        // ICC.1:2022, sections 7.2 and 7.3. Check tag payloads against the
        // declared profile length before sending guest bytes to a system CMM.
        // Several tags may legitimately share one aligned payload.
        if !crate::misc::mscms::is_valid_icc_profile(data) || &data[16..20] != b"CMYK" {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let number =
            |bytes: &[u8]| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let size = number(data);
        let count = number(&data[128..]);
        // is_valid_icc_profile already bounds the complete tag directory.
        let end = 132 + 12 * count;
        if count == 0 || size < end || size > data.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for tag in data[132..end].chunks_exact(12) {
            let offset = number(&tag[4..]);
            let len = number(&tag[8..]);
            if offset < end
                || offset % 4 != 0
                || len < 8
                || offset.checked_add(len).is_none_or(|n| n > size)
            {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }
        Self::from_cmyk(&data[..size])
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn from_cmyk(data: &[u8]) -> Result<Self, GpStatus> {
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
            fn CFRelease(value: *const c_void);
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGColorSpaceCreateWithICCData(data: *const c_void) -> *const c_void;
            fn CGColorSpaceGetModel(space: *const c_void) -> i32;
            fn CGColorCreateSRGB(r: f64, g: f64, b: f64, alpha: f64) -> *const c_void;
            fn CGColorCreateCopyByMatchingToColorSpace(
                space: *const c_void,
                intent: i32,
                color: *const c_void,
                options: *const c_void,
            ) -> *const c_void;
            fn CGColorGetNumberOfComponents(color: *const c_void) -> usize;
            fn CGColorGetComponents(color: *const c_void) -> *const f64;
        }

        struct Owned(*const c_void);
        impl Drop for Owned {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CFRelease(self.0) }
                }
            }
        }
        let mut shades = Vec::new();
        shades
            .try_reserve_exact(Self::EDGE.pow(3))
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        unsafe {
            let cf_data = Owned(CFDataCreate(
                std::ptr::null(),
                data.as_ptr(),
                data.len() as isize,
            ));
            if cf_data.0.is_null() {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            let space = Owned(CGColorSpaceCreateWithICCData(cf_data.0));
            // kCGColorSpaceModelCMYK, with the four process inks and alpha.
            if space.0.is_null() || CGColorSpaceGetModel(space.0) != 2 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            for r in 0..Self::EDGE {
                for g in 0..Self::EDGE {
                    for b in 0..Self::EDGE {
                        let [r, g, b] = [r, g, b].map(|c| c as f64 / (Self::EDGE - 1) as f64);
                        let rgb = Owned(CGColorCreateSRGB(r, g, b, 1.0));
                        if rgb.0.is_null() {
                            return Err(STATUS_OUT_OF_MEMORY);
                        }
                        let inks = Owned(CGColorCreateCopyByMatchingToColorSpace(
                            space.0,
                            0,
                            rgb.0,
                            std::ptr::null(),
                        ));
                        if inks.0.is_null() || CGColorGetNumberOfComponents(inks.0) != 5 {
                            return Err(STATUS_GENERIC_ERROR);
                        }
                        let values = CGColorGetComponents(inks.0);
                        if values.is_null() {
                            return Err(STATUS_GENERIC_ERROR);
                        }
                        let cmyk = values.cast::<[f64; 4]>().read_unaligned();
                        if !cmyk.iter().all(|v| v.is_finite()) {
                            return Err(STATUS_GENERIC_ERROR);
                        }
                        shades.push(cmyk.map(|ink| (1.0 - ink.clamp(0.0, 1.0) as f32) * 255.0));
                    }
                }
            }
        }
        Ok(Self { shades })
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    fn from_cmyk(data: &[u8]) -> Result<Self, GpStatus> {
        // Do not silently substitute unprofiled CMYK for a requested profile.
        log::warn!("gdiplus.dll!GdipSetImageAttributesOutputChannelColorProfile cannot load CMYK ICC ({} bytes) on {} without CoreGraphics", data.len(), std::env::consts::OS);
        Err(STATUS_NOT_IMPLEMENTED)
    }
}

const PROFILE_NOT_FOUND: GpStatus = 21;

unsafe fn output_profile(name: *const u16) -> Result<OutputProfile, GpStatus> {
    use std::io::Read;
    let mut units = Vec::new();
    for i in 0..32_768 {
        let p = name.wrapping_add(i);
        if !guest_buffer(p, 1, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let unit = p.read_unaligned();
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    if units.is_empty() || units.len() == 32_768 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut name = String::from_utf16(&units).map_err(|_| STATUS_INVALID_PARAMETER)?;
    // As in mscms, a bare filename denotes an installed color profile.
    if !name.contains(['\\', '/', ':']) {
        let mut dir = [0u16; 260];
        let mut len = std::mem::size_of_val(&dir) as u32;
        if crate::misc::mscms::GetColorDirectoryW(std::ptr::null(), dir.as_mut_ptr(), &mut len) == 0
        {
            return Err(PROFILE_NOT_FOUND);
        }
        let dir =
            String::from_utf16(&dir[..len as usize / 2 - 1]).map_err(|_| PROFILE_NOT_FOUND)?;
        name = format!(r"{dir}\{name}");
    }
    let host = crate::path::to_host(&name).ok_or(PROFILE_NOT_FOUND)?;
    let meta = std::fs::metadata(&host).map_err(|_| PROFILE_NOT_FOUND)?;
    if !meta.is_file() || meta.len() < 132 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let len = usize::try_from(meta.len())
        .ok()
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut file = std::fs::File::open(host).map_err(|_| STATUS_ACCESS_DENIED)?;
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    data.resize(len, 0);
    file.read_exact(&mut data)
        .map_err(|_| STATUS_GENERIC_ERROR)?;
    OutputProfile::from_icc(&data)
}

pub unsafe extern "win64" fn GdipSetImageAttributesOutputChannelColorProfile(
    h: Handle,
    kind: u32,
    on: BOOL,
    filename: *const u16,
) -> GpStatus {
    if on == 0 {
        return modify(h, kind, |a| a.profile = None);
    }
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if h.is_null() || effects(h, kind).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    let profile = match output_profile(filename) {
        Ok(profile) => Arc::new(profile),
        Err(err) => return err,
    };
    modify(h, kind, |a| a.profile = Some(profile))
}

pub(super) unsafe extern "win64" fn gdip_set_image_attributes_threshold(
    h: Handle,
    kind: u32,
    on: BOOL,
    threshold: f32,
) -> GpStatus {
    if on != 0 && !(0.0..=1.0).contains(&threshold) {
        if !threshold.is_finite() {
            crate::report_boundary_nan(
                "GdipSetImageAttributesThreshold",
                0,
                0,
                "non-finite threshold",
            );
        }
        return STATUS_INVALID_PARAMETER;
    }
    // The first channel code whose normalized value reaches the threshold.
    modify(h, kind, |a| {
        a.threshold = (on != 0).then(|| (threshold * 255.0).ceil() as u8)
    })
}
crate::win64_bridge!(fn gdip_set_image_attributes_threshold(Handle,u32,BOOL,f32)->GpStatus);

pub unsafe extern "win64" fn GdipSetImageAttributesNoOp(
    h: Handle,
    kind: u32,
    on: BOOL,
) -> GpStatus {
    modify(h, kind, |a| a.noop = Some(on != 0))
}
pub unsafe extern "win64" fn GdipSetImageAttributesColorKeys(
    h: Handle,
    kind: u32,
    on: BOOL,
    lo: u32,
    hi: u32,
) -> GpStatus {
    modify(h, kind, |a| a.keys = (on != 0).then_some((lo, hi)))
}
pub unsafe extern "win64" fn GdipSetImageAttributesWrapMode(
    h: Handle,
    wrap: u32,
    outside: u32,
    _reserved: BOOL,
) -> GpStatus {
    if wrap > 4 {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(a) = map.get_mut(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    a.wrap = wrap;
    a.outside = outside;
    STATUS_OK
}
pub(super) unsafe extern "win64" fn gdip_set_image_attributes_gamma(
    h: Handle,
    kind: u32,
    on: BOOL,
    gamma: f32,
) -> GpStatus {
    if on != 0 && (!gamma.is_finite() || gamma <= 0.0) {
        return STATUS_INVALID_PARAMETER;
    }
    modify(h, kind, |a| {
        a.gamma = (on != 0).then(|| {
            Arc::new(std::array::from_fn(|v| {
                ((v as f32 / 255.0).powf(gamma) * 255.0).floor() as u8
            }))
        })
    })
}
crate::win64_bridge!(fn gdip_set_image_attributes_gamma(Handle,u32,BOOL,f32)->GpStatus);

pub unsafe extern "win64" fn GdipSetImageAttributesRemapTable(
    h: Handle,
    kind: u32,
    on: BOOL,
    count: u32,
    colors: *const [u32; 2],
) -> GpStatus {
    let n = count as usize;
    let remap = if on != 0 {
        if n == 0 || kind >= 5 || h.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        if n > MAX_OWNED_BYTES / 32 {
            return STATUS_OUT_OF_MEMORY;
        }
        if !guest_buffer(colors, n, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut m = HashMap::new();
        if m.try_reserve(n).is_err() {
            return STATUS_OUT_OF_MEMORY;
        }
        for i in 0..n {
            let [from, to] = colors.add(i).read_unaligned();
            m.entry(from).or_insert(to);
        }
        Some(Arc::new(m))
    } else {
        None
    };
    modify(h, kind, |a| a.remap = remap)
}

pub unsafe extern "win64" fn GdipSetImageAttributesColorMatrix(
    h: Handle,
    kind: u32,
    on: BOOL,
    rgb: *const [[f32; 5]; 5],
    gray: *const [[f32; 5]; 5],
    flags: u32,
) -> GpStatus {
    if flags > 2 {
        return STATUS_INVALID_PARAMETER;
    }
    let matrix = if on != 0 {
        if !guest_buffer(rgb, 1, false) || (flags == 2 && !guest_buffer(gray, 1, false)) {
            return STATUS_INVALID_PARAMETER;
        }
        let read = |p: *const [[f32; 5]; 5]| {
            p.read_unaligned()
                .map(|row| row.map(|x| (x * 256.0 + 0.5).floor() as i32))
        };
        Some(Arc::new(ColorTransform {
            rgb: read(rgb),
            gray: (flags == 2).then(|| read(gray)),
            flags,
        }))
    } else {
        None
    };
    modify(h, kind, |a| a.matrix = matrix)
}

pub unsafe extern "win64" fn GdipGetImageAttributesAdjustedPalette(
    h: Handle,
    palette: *mut u32,
    kind: u32,
) -> GpStatus {
    if kind == 0 || !guest_buffer(palette, 2, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(Some(e)) = effects(h, kind) else {
        return STATUS_INVALID_PARAMETER;
    };
    let n = palette.add(1).read_unaligned() as usize;
    let entries = palette.add(2);
    if n == 0 || n > MAX_OWNED_BYTES / 4 || !guest_buffer(entries, n, true) {
        return STATUS_INVALID_PARAMETER;
    }
    for i in 0..n {
        let p = entries.add(i);
        p.write_unaligned(e.apply(p.read_unaligned()));
    }
    STATUS_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    unsafe fn start() -> (usize, Handle) {
        let mut token = 0;
        let mut attr = null_mut();
        let input = [2u64, 0, 0];
        assert_eq!(
            GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
            STATUS_OK
        );
        assert_eq!(GdipCreateImageAttributes(&mut attr), STATUS_OK);
        (token, attr)
    }

    unsafe fn adjusted(attr: Handle, kind: u32, argb: u32) -> u32 {
        let mut bytes = [0xaau8; 14];
        let p = bytes.as_mut_ptr().add(1).cast::<u32>();
        p.cast::<[u32; 3]>().write_unaligned([0, 1, argb]);
        assert_eq!(
            GdipGetImageAttributesAdjustedPalette(attr, p, kind),
            STATUS_OK
        );
        assert_eq!((bytes[0], bytes[13]), (0xaa, 0xaa));
        p.add(2).read_unaligned()
    }

    #[test]
    fn threshold_uses_xmm3_and_identity_suppresses_inherited_adjustments() {
        unsafe {
            let (token, attr) = start();
            #[cfg(target_arch = "aarch64")]
            let status = gdip_set_image_attributes_threshold::bridge(
                attr as u64,
                0xdead_beef_0000_0000,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0.0,
                0.0,
                0.0,
                f64::from_bits(0.5f32.to_bits() as u64),
            );
            #[cfg(not(target_arch = "aarch64"))]
            let status = gdip_set_image_attributes_threshold(attr, 0, 1, 0.5);
            assert_eq!(status, STATUS_OK);
            for invalid in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
                assert_eq!(
                    gdip_set_image_attributes_threshold(attr, 0, 1, invalid),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(adjusted(attr, 1, 0x417f80ff), 0x4100ffff);
            assert_eq!(GdipSetImageAttributesToIdentity(attr, 1), STATUS_OK);
            assert_eq!(adjusted(attr, 1, 0x417f80ff), 0x417f80ff);
            assert_eq!(adjusted(attr, 2, 0x417f80ff), 0x4100ffff);
            let mut clone = null_mut();
            assert_eq!(GdipCloneImageAttributes(attr, &mut clone), STATUS_OK);
            assert_eq!(GdipResetImageAttributes(attr, 1), STATUS_OK);
            assert_eq!(adjusted(attr, 1, 0x417f80ff), 0x4100ffff);
            assert_eq!(adjusted(clone, 1, 0x417f80ff), 0x417f80ff);
            assert_eq!(
                gdip_set_image_attributes_threshold(clone, 1, 1, 1.0),
                STATUS_OK
            );
            assert_eq!(adjusted(clone, 1, 0x417f80ff), 0x410000ff);
            assert_eq!(
                gdip_set_image_attributes_threshold(attr, 0, 0, 0.0),
                STATUS_OK
            );
            assert_eq!(adjusted(attr, 1, 0x417f80ff), 0x417f80ff);
            assert_eq!(
                GdipSetImageAttributesToIdentity(attr, 5),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(GdipDisposeImageAttributes(clone), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn output_channel_cmyk_ink_separation_retains_alpha() {
        unsafe {
            let (token, attr) = start();
            for (channel, gray) in [(0, 255u32), (1, 128), (2, 64), (3, 128)] {
                assert_eq!(
                    GdipSetImageAttributesOutputChannel(attr, 1, 1, channel),
                    STATUS_OK
                );
                assert_eq!(
                    adjusted(attr, 1, 0x44804020),
                    0x44000000 | (gray * 0x010101)
                );
                let black = if channel == 3 { 0x44000000 } else { 0x44ffffff };
                assert_eq!(adjusted(attr, 1, 0x44000000), black);
                assert_eq!(adjusted(attr, 2, 0x44804020), 0x44804020);
            }
            assert_eq!(
                GdipSetImageAttributesOutputChannel(attr, 1, 1, 4),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(adjusted(attr, 1, 0x44000000), 0x44000000);
            assert_eq!(
                GdipSetImageAttributesOutputChannel(attr, 1, 0, 0),
                STATUS_OK
            );
            assert_eq!(adjusted(attr, 1, 0x44804020), 0x44804020);
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(
                GdipSetImageAttributesOutputChannel(attr, 1, 1, 0),
                STATUS_INVALID_PARAMETER
            );
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn icc_directory_and_payload_bounds_are_checked_before_color_conversion() {
        let mut header = [0u8; 152];
        header[..4].copy_from_slice(&152u32.to_be_bytes());
        header[12..24].copy_from_slice(b"prtrCMYKLab ");
        header[36..40].copy_from_slice(b"acsp");
        header[128..132].copy_from_slice(&1u32.to_be_bytes());
        header[132..136].copy_from_slice(b"B2A0");
        header[136..140].copy_from_slice(&144u32.to_be_bytes());
        header[140..144].copy_from_slice(&8u32.to_be_bytes());
        let reject = |data: &[u8]| {
            assert!(matches!(
                OutputProfile::from_icc(data),
                Err(STATUS_INVALID_PARAMETER)
            ));
        };
        reject(&header[..15]);
        reject(&header[..144]);
        for (offset, invalid) in [
            (0, 143u32),
            (16, u32::from_be_bytes(*b"RGB ")),
            (36, 0),
            (128, 0),
            (128, u32::MAX),
            (136, 140),
            (136, 145),
            (140, 7),
            (140, u32::MAX),
        ] {
            let mut profile = header;
            profile[offset..offset + 4].copy_from_slice(&invalid.to_be_bytes());
            reject(&profile);
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        assert!(matches!(
            OutputProfile::from_icc(&header),
            Err(STATUS_NOT_IMPLEMENTED)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmyk_profile_is_loaded_through_guest_mount_and_survives_clone() {
        let _mount = crate::path::tests::scoped_mount_for_test(
            r"P:\GdipEffectProfiles",
            std::path::Path::new("/System/Library/ColorSync/Profiles"),
        );
        let path = |filename: &str| {
            let name = format!(r"P:\GdipEffectProfiles\{filename}");
            let mut raw = vec![0xa5];
            raw.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            raw
        };
        let profile = path("Generic CMYK Profile.icc");
        let missing = path("Missing-gdiplus-test-profile.icc");
        let rgb = path("sRGB Profile.icc");
        unsafe {
            let (token, attr) = start();
            let set = |raw: &[u8]| {
                GdipSetImageAttributesOutputChannelColorProfile(
                    attr,
                    0,
                    1,
                    raw.as_ptr().add(1).cast(),
                )
            };
            assert_eq!(
                GdipSetImageAttributesOutputChannel(attr, 1, 1, 3),
                STATUS_OK
            );
            assert_eq!(adjusted(attr, 1, 0x44000000), 0x44000000);
            assert_eq!(set(&profile), STATUS_OK);
            let black = adjusted(attr, 1, 0x44000000);
            // The generic CMYK profile uses a mix of inks for black, while
            // the unprofiled separation above uses K alone.
            assert_eq!(black >> 24, 0x44);
            assert!((1..255).contains(&(black as u8)));
            assert_eq!(black & 0xffffff, (black & 0xff) * 0x010101);
            assert_eq!(adjusted(attr, 1, 0xffffffff), 0xffffffff);
            assert_eq!(set(&missing), PROFILE_NOT_FOUND);
            assert_eq!(set(&rgb), STATUS_INVALID_PARAMETER);
            assert_eq!(adjusted(attr, 1, 0x44000000), black);
            let mut clone = null_mut();
            assert_eq!(GdipCloneImageAttributes(attr, &mut clone), STATUS_OK);
            assert_eq!(
                GdipSetImageAttributesOutputChannelColorProfile(attr, 0, 0, std::ptr::null()),
                STATUS_OK
            );
            assert_eq!(adjusted(attr, 1, 0x44000000), 0x44000000);
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(adjusted(clone, 1, 0x44000000), black);
            assert_eq!(GdipDisposeImageAttributes(clone), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn new_image_attribute_names_and_ordinals() {
        for (name, ordinal, ptr) in [
            (
                "GdipSetImageAttributesOutputChannel",
                508,
                GdipSetImageAttributesOutputChannel as *const (),
            ),
            (
                "GdipSetImageAttributesOutputChannelColorProfile",
                509,
                GdipSetImageAttributesOutputChannelColorProfile as *const (),
            ),
            (
                "GdipSetImageAttributesThreshold",
                511,
                crate::bridge_entry!(gdip_set_image_attributes_threshold),
            ),
            (
                "GdipSetImageAttributesToIdentity",
                512,
                GdipSetImageAttributesToIdentity as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(ptr));
            assert_eq!(crate::lookup_ordinal("gdiplus.dll", ordinal), Some(ptr));
        }
    }
}
