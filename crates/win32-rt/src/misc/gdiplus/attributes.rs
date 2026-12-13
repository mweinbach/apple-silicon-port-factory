//! Image adjustments applied to ARGB bitmap samples and palette entries.
//! Adapted from Wine 12.0-rc2 dlls/gdiplus/{imageattributes,graphics}.c.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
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
    noop: Option<bool>,
    keys: Option<(u32, u32)>,
    remap: Option<Arc<HashMap<u32, u32>>>,
    matrix: Option<Arc<ColorTransform>>,
    gamma: Option<Arc<[u8; 256]>>,
}

#[derive(Clone)]
struct Attributes {
    adjustments: [Adjustment; 5],
    wrap: u32,
    outside: u32,
}

#[derive(Clone)]
pub(super) struct Effects {
    color: Adjustment,
    wrap: u32,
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
    let default = &a.adjustments[0];
    let color = if setting.noop.or(default.noop) == Some(true) {
        Adjustment::default()
    } else {
        Adjustment {
            noop: None,
            keys: setting.keys.or(default.keys),
            remap: setting.remap.as_ref().or(default.remap.as_ref()).cloned(),
            matrix: setting.matrix.as_ref().or(default.matrix.as_ref()).cloned(),
            gamma: setting.gamma.as_ref().or(default.gamma.as_ref()).cloned(),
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
