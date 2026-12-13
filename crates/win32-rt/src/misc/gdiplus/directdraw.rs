//! GdipCreateBitmapFromDirectDrawSurface, Wine 12.0-rc2 gdiplus.spec #65.
//! The Wine export is a stub. The API contract is documented by Microsoft
//! in Bitmap::FromDirectDrawSurface7 and IDirectDrawSurface7::Lock/Unlock.
//! Surface ABI and lock details from Wine 12.0-rc2 include/ddraw.h,
//! dlls/ddraw/{surface,palette,utils}.c and dlls/ddraw/tests/ddraw7.c.
//! Copyright (C) 1997-2000 Marcus Meissner, 1998-2000 Lionel Ulmer,
//! 2000-2001 TransGaming Technologies Inc., 2005 Antoine Chavasse,
//! 2006, 2008, 2011-2014 Stefan Dösinger, 2011 Ričardas Barkauskas,
//! 2011-2014 Henri Verbeet for CodeWeavers and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::streams::method;
use super::*;
use crate::com::ComPtr;
use crate::misc::ddraw::{IID_IDirectDrawSurface7, DDPIXELFORMAT, DDSURFACEDESC2};
use crate::misc::gdi32::guest_buffer;

mod fourcc;

type Handle = *mut c_void;
const DDPF_FOURCC: u32 = 4;
const DDSD_PITCH: u32 = 8;
const DDSD_LINEARSIZE: u32 = 0x80000;
const MAX_SURFACE_BYTES: usize = 64 * 1024 * 1024;
const LOCK: usize = 25;
const UNLOCK: usize = 32;
const DDLOCK_WAIT_READONLY: u64 = 0x11;
const DDPF_RGB: u32 = 0x40;
const DDPF_ALPHAPIXELS: u32 = 1;
const DDPF_ALPHAPREMULT: u32 = 0x8000;
const DDPF_PALETTEINDEXED1: u32 = 0x800;
const DDPF_PALETTEINDEXED2: u32 = 0x1000;
const DDPF_PALETTEINDEXED4: u32 = 0x08;
const DDPF_PALETTEINDEXED8: u32 = 0x20;
const DDPF_LUMINANCE: u32 = 0x20000;
const DDPCAPS_1BIT: u32 = 0x100;
const DDPCAPS_2BIT: u32 = 0x200;
const DDPCAPS_4BIT: u32 = 1;
const DDPCAPS_8BIT: u32 = 4;
const DDPCAPS_8BITENTRIES: u32 = 2;
const DDPCAPS_ALPHA: u32 = 0x400;

// Microsoft specifies that the Bitmap holds a reference to the surface
// until deletion. Keep the reference tied to the published handle, separate
// from pixel snapshots used by clones, transformations and format changes.
fn surfaces() -> &'static Mutex<HashMap<usize, ComPtr>> {
    static SURFACES: OnceLock<Mutex<HashMap<usize, ComPtr>>> = OnceLock::new();
    SURFACES.get_or_init(Default::default)
}

pub(super) fn dispose(image: Handle) {
    let retained = surfaces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(image as usize));
    // COM Release may reenter GDI+. Never call it under a table lock.
    drop(retained);
}

pub(super) fn clear() {
    let retained = std::mem::take(&mut *surfaces().lock().unwrap_or_else(|e| e.into_inner()));
    drop(retained);
}

unsafe fn invoke(obj: Handle, slot: usize, args: [u64; 4]) -> Result<(), GpStatus> {
    let target = method(obj, slot)?;
    let [a, b, c, d] = args;
    let hr = crate::call_guest8(target, obj as u64, a, b, c, d, 0, 0, 0) as u32;
    match hr {
        0 => Ok(()),
        // E_NOINTERFACE, E_POINTER, DDERR_INVALIDPARAMS, DDERR_INVALIDOBJECT.
        0x8000_4002 | 0x8000_4003 | 0x8007_0057 | 0x8876_0082 => Err(STATUS_INVALID_PARAMETER),
        // DDERR_OUTOFMEMORY / DDERR_OUTOFVIDEOMEMORY.
        0x8007_000e | 0x8876_017c => Err(STATUS_OUT_OF_MEMORY),
        // DDERR_LOCKEDSURFACES, DDERR_SURFACEBUSY, DDERR_WASSTILLDRAWING.
        0x8876_00a0 | 0x8876_01ae | 0x8876_021c => Err(STATUS_OBJECT_BUSY),
        _ => Err(STATUS_GENERIC_ERROR),
    }
}

unsafe fn take_reference(obj: Handle) -> Result<ComPtr, GpStatus> {
    method(obj, 2)?; // IUnknown::Release
    ComPtr::from_raw(obj).ok_or(STATUS_INVALID_PARAMETER)
}

#[derive(Clone, Copy)]
struct Channel {
    shift: u32,
    maximum: u32,
}

impl Channel {
    fn read(self, word: u32) -> u8 {
        let raw = (word >> self.shift) & self.maximum;
        let maximum = u64::from(self.maximum);
        ((u64::from(raw) * 255 + maximum / 2) / maximum) as u8
    }
}

enum Layout {
    Native(PixelFormat),
    TwoBit,
    // DDPIXELFORMAT permits packed formats (e.g. A4R4G4B4 or R3G3B2)
    // that have no corresponding GDI+ PixelFormat. Expand them to BGRA.
    Expand {
        rgb: [Channel; 3],
        alpha: Option<Channel>,
        premultiplied: bool,
    },
}

impl Layout {
    fn format(&self) -> PixelFormat {
        match self {
            Self::Native(format) => *format,
            Self::TwoBit => PIXEL_FORMAT_4BPP_INDEXED,
            Self::Expand { alpha: None, .. } => PIXEL_FORMAT_32BPP_RGB,
            Self::Expand {
                premultiplied: true,
                ..
            } => PIXEL_FORMAT_32BPP_PARGB,
            Self::Expand { .. } => PIXEL_FORMAT_32BPP_ARGB,
        }
    }

    fn expand(p: DDPIXELFORMAT) -> Result<Self, GpStatus> {
        let mut occupied = 0;
        let mut channel = |mask: u32| {
            if mask == 0 || mask & occupied != 0 || u64::from(mask) >> p.rgb_bit_count != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            occupied |= mask;
            let shift = mask.trailing_zeros();
            let maximum = mask >> shift;
            if maximum & maximum.wrapping_add(1) != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            Ok(Channel { shift, maximum })
        };
        let rgb = if p.flags & DDPF_LUMINANCE != 0 {
            // dwLuminanceBitMask occupies the same union as dwRBitMask.
            [channel(p.r_bit_mask)?; 3]
        } else {
            [
                channel(p.r_bit_mask)?,
                channel(p.g_bit_mask)?,
                channel(p.b_bit_mask)?,
            ]
        };
        let alpha = if p.flags & DDPF_ALPHAPIXELS != 0 {
            Some(channel(p.rgb_alpha_bit_mask)?)
        } else {
            None
        };
        Ok(Self::Expand {
            rgb,
            alpha,
            premultiplied: p.flags & DDPF_ALPHAPREMULT != 0,
        })
    }

    // The source is read into the beginning of the owned output row. All
    // supported layouts are either native or expanding, so work from the
    // right to keep unread input intact without another per-row allocation.
    fn unpack(&self, row: &mut [u8], source_bytes: usize, width: usize) -> Result<(), GpStatus> {
        match self {
            Self::Native(_) => {}
            Self::TwoBit => {
                for x in (0..width).rev() {
                    let index = (row[x / 4] >> (6 - 2 * (x % 4))) & 3;
                    if !indexed::put(PIXEL_FORMAT_4BPP_INDEXED, row, x, index) {
                        return Err(STATUS_INVALID_PARAMETER);
                    }
                }
                if width % 2 != 0 {
                    row[width / 2] &= 0xf0;
                }
            }
            Self::Expand { rgb, alpha, .. } => {
                let size = source_bytes / width;
                for x in (0..width).rev() {
                    let mut bytes = [0u8; 4];
                    bytes[..size].copy_from_slice(&row[x * size..(x + 1) * size]);
                    let word = u32::from_le_bytes(bytes);
                    let [r, g, b] = rgb.map(|channel| channel.read(word));
                    let a = alpha.map_or(255, |channel| channel.read(word));
                    row[x * 4..(x + 1) * 4].copy_from_slice(&[b, g, r, a]);
                }
            }
        }
        Ok(())
    }
}

fn surface_format(p: DDPIXELFORMAT) -> Result<Layout, GpStatus> {
    const ARGB: u32 = DDPF_RGB | DDPF_ALPHAPIXELS;
    const PARGB: u32 = ARGB | DDPF_ALPHAPREMULT;
    const LA: u32 = DDPF_LUMINANCE | DDPF_ALPHAPIXELS;
    const INDEXED: u32 =
        DDPF_PALETTEINDEXED1 | DDPF_PALETTEINDEXED2 | DDPF_PALETTEINDEXED4 | DDPF_PALETTEINDEXED8;
    if p.flags & INDEXED != 0 && p.flags & !(INDEXED | DDPF_RGB) == 0 {
        return match (p.flags & INDEXED, p.rgb_bit_count) {
            (DDPF_PALETTEINDEXED1, 1) => Ok(Layout::Native(PIXEL_FORMAT_1BPP_INDEXED)),
            (DDPF_PALETTEINDEXED2, 2) => Ok(Layout::TwoBit),
            (DDPF_PALETTEINDEXED4, 4) => Ok(Layout::Native(PIXEL_FORMAT_4BPP_INDEXED)),
            (DDPF_PALETTEINDEXED8, 8) => Ok(Layout::Native(PIXEL_FORMAT_8BPP_INDEXED)),
            _ => Err(STATUS_INVALID_PARAMETER),
        };
    }
    let masks = (
        p.r_bit_mask,
        p.g_bit_mask,
        p.b_bit_mask,
        p.rgb_alpha_bit_mask,
    );
    let format = match (p.flags, p.rgb_bit_count, masks) {
        (DDPF_RGB, 16, (0x7c00, 0x03e0, 0x001f, 0)) => PIXEL_FORMAT_16BPP_RGB555,
        (DDPF_RGB, 16, (0xf800, 0x07e0, 0x001f, 0)) => PIXEL_FORMAT_16BPP_RGB565,
        (ARGB, 16, (0x7c00, 0x03e0, 0x001f, 0x8000)) => PIXEL_FORMAT_16BPP_ARGB1555,
        (DDPF_RGB, 24, (0xff0000, 0xff00, 0xff, 0)) => PIXEL_FORMAT_24BPP_RGB,
        (DDPF_RGB, 32, (0xff0000, 0xff00, 0xff, 0)) => PIXEL_FORMAT_32BPP_RGB,
        (ARGB, 32, (0xff0000, 0xff00, 0xff, 0xff00_0000)) => PIXEL_FORMAT_32BPP_ARGB,
        (PARGB, 32, (0xff0000, 0xff00, 0xff, 0xff00_0000)) => PIXEL_FORMAT_32BPP_PARGB,
        (DDPF_RGB | ARGB | PARGB | DDPF_LUMINANCE | LA, 8 | 16 | 24 | 32, _) => {
            return Layout::expand(p);
        }
        _ => {
            log::warn!("gdiplus.dll!GdipCreateBitmapFromDirectDrawSurface unsupported DDPIXELFORMAT flags={:#x} bpp={} fourcc={:#x} masks={masks:x?}",
                p.flags, p.rgb_bit_count, p.four_cc);
            return Err(STATUS_NOT_IMPLEMENTED);
        }
    };
    Ok(Layout::Native(format))
}

fn copy_pixels(desc: &DDSURFACEDESC2) -> Result<GpImageObj, GpStatus> {
    // A successful Lock supplies lpSurface even when DDSD_LPSURFACE is
    // absent. A block surface may expose linear size instead of pitch.
    const REQUIRED: u32 = 0x1006;
    if desc.size as usize != std::mem::size_of::<DDSURFACEDESC2>()
        || desc.flags & REQUIRED != REQUIRED
        || desc.surface.is_null()
        || desc.width == 0
        || desc.height == 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if desc.width > MAX_IMAGE_DIM || desc.height > MAX_IMAGE_DIM {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if desc.pixel_format.size as usize != std::mem::size_of::<DDPIXELFORMAT>() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if desc.pixel_format.flags & DDPF_FOURCC != 0 {
        return fourcc::copy(desc);
    }
    if desc.flags & (DDSD_PITCH | DDSD_LINEARSIZE) != DDSD_PITCH {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let layout = surface_format(desc.pixel_format)?;
    let format = layout.format();
    let bpp = desc.pixel_format.rgb_bit_count;
    let row_bytes = min_row_bytes(desc.width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let pitch = desc.pitch_or_linear_size;
    let step = pitch.unsigned_abs() as usize;
    if step < row_bytes {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // The runtime's DirectDraw backing is bounded to 64 MiB. Do not trust
    // dimensions that exceed its allocation, even if adjacent VM is readable.
    let span = step
        .checked_mul(desc.height as usize - 1)
        .and_then(|n| n.checked_add(row_bytes))
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    if span > MAX_SURFACE_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if !pixels::rows(
        desc.surface as usize,
        pitch as isize,
        desc.height,
        row_bytes,
        false,
    ) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let output_bits = pixel_format_bpp(format).ok_or(STATUS_INVALID_PARAMETER)?;
    let stride = aligned_stride(desc.width, output_bits).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = stride
        .checked_mul(desc.height as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(size, 0);
    for (y, row) in bytes.chunks_exact_mut(stride).enumerate() {
        let addr = desc.surface as usize as i128 + i128::from(pitch) * y as i128;
        let addr = usize::try_from(addr).map_err(|_| STATUS_INVALID_PARAMETER)?;
        let source = row.get_mut(..row_bytes).ok_or(STATUS_INVALID_PARAMETER)?;
        if !crate::crash::safe_read(addr as u64, source) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        layout.unpack(row, row_bytes, desc.width as usize)?;
    }
    Ok(GpImageObj::new(
        desc.width,
        desc.height,
        format,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned { bytes, stride },
    ))
}

unsafe fn read_palette(surface: Handle, bits: u32) -> Result<palette::Palette, GpStatus> {
    let expected = match bits {
        1 => DDPCAPS_1BIT,
        2 => DDPCAPS_2BIT,
        4 => DDPCAPS_4BIT,
        8 => DDPCAPS_8BIT,
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    let mut ptr = std::ptr::null_mut();
    invoke(surface, 20, [&mut ptr as *mut Handle as u64, 0, 0, 0])?;
    let palette = take_reference(ptr)?;
    let mut caps = 0u32;
    invoke(palette.as_ptr(), 3, [&mut caps as *mut u32 as u64, 0, 0, 0])?;
    if caps & (DDPCAPS_1BIT | DDPCAPS_2BIT | DDPCAPS_4BIT | DDPCAPS_8BIT) != expected {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if caps & DDPCAPS_8BITENTRIES != 0 {
        // IDirectDraw7::CreatePalette specifies indices into a destination
        // surface's 8bpp palette. This API receives no destination surface.
        log::warn!("gdiplus.dll!GdipCreateBitmapFromDirectDrawSurface cannot resolve DDPCAPS_8BITENTRIES without a destination palette (caps={caps:#x}, bpp={bits})");
        return Err(STATUS_NOT_IMPLEMENTED);
    }
    let mut entries = vec![0u32; 1usize << bits];
    invoke(
        palette.as_ptr(),
        4,
        [0, 0, entries.len() as u64, entries.as_mut_ptr() as u64],
    )?;
    let alpha = caps & DDPCAPS_ALPHA != 0;
    for entry in &mut entries {
        // PALETTEENTRY stores R, G, B, flags. DDPCAPS_ALPHA gives the last
        // byte its alternate alpha meaning.
        let [r, g, b, flags] = entry.to_le_bytes();
        *entry = u32::from_be_bytes([if alpha { flags } else { 255 }, r, g, b]);
    }
    Ok(palette::Palette {
        flags: u32::from(alpha),
        entries: Arc::new(entries),
    })
}

unsafe fn snapshot(surface: Handle) -> Result<GpImageObj, GpStatus> {
    method(surface, UNLOCK)?;
    let mut desc = DDSURFACEDESC2 {
        pixel_format: DDPIXELFORMAT::default(),
        ..Default::default()
    };
    invoke(
        surface,
        LOCK,
        [0, &mut desc as *mut _ as u64, DDLOCK_WAIT_READONLY, 0],
    )?;
    // A locked surface pointer expires at Unlock. Copy before that call
    // and balance the lock on every path, including a failed allocation.
    let result = copy_pixels(&desc);
    invoke(surface, UNLOCK, [0; 4])?;
    let mut image = result?;
    if indexed::is_indexed(image.format) {
        image.palette = read_palette(surface, desc.pixel_format.rgb_bit_count)?;
    }
    Ok(image)
}

pub unsafe extern "win64" fn GdipCreateBitmapFromDirectDrawSurface(
    surface: Handle,
    bitmap: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(bitmap, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    bitmap.write_unaligned(std::ptr::null_mut());
    let result = || -> Result<(), GpStatus> {
        // Verify the interface before calling Surface7 methods. The
        // QueryInterface reference becomes the bitmap's retained reference.
        let mut ptr = std::ptr::null_mut();
        invoke(
            surface,
            0,
            [
                &IID_IDirectDrawSurface7 as *const _ as u64,
                &mut ptr as *mut Handle as u64,
                0,
                0,
            ],
        )?;
        let retained = take_reference(ptr)?;
        let image = snapshot(retained.as_ptr())?;
        // A guest COM implementation could have reentered GDI+ during
        // Lock or Unlock. Recheck both startup and output before publishing.
        if !guest_buffer(bitmap, 1, true) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let tokens = startup_tokens().lock().unwrap_or_else(|e| e.into_inner());
        if tokens.is_empty() {
            return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
        }
        let id = insert_image(image);
        let previous = surfaces()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, retained);
        bitmap.write_unaligned(id as Handle);
        drop(tokens);
        drop(previous);
        Ok(())
    };
    result().err().unwrap_or(STATUS_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_add_ref, com_call_release, com_release, ComObj, Guid};
    use crate::misc::ddraw;
    use std::ptr::{null, null_mut};

    unsafe fn surface(format: DDPIXELFORMAT, pixels: &[u8]) -> (Handle, Handle) {
        let mut dd = null_mut();
        assert_eq!(
            ddraw::DirectDrawCreateEx(null(), &mut dd, &ddraw::IID_IDirectDraw7, null_mut()),
            ddraw::DD_OK
        );
        let desc = DDSURFACEDESC2 {
            flags: 0x1007,
            width: 2,
            height: 1,
            pixel_format: format,
            dds_caps: ddraw::DDSCAPS2 {
                caps: 0x840, // DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY
                ..Default::default()
            },
            ..Default::default()
        };
        let mut surface = null_mut();
        invoke(
            dd,
            6,
            [
                &desc as *const _ as u64,
                &mut surface as *mut Handle as u64,
                0,
                0,
            ],
        )
        .unwrap();
        let mut locked = DDSURFACEDESC2::default();
        invoke(surface, LOCK, [0, &mut locked as *mut _ as u64, 0x21, 0]).unwrap();
        assert!(locked.pitch_or_linear_size as usize >= pixels.len());
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), locked.surface.cast::<u8>(), pixels.len());
        invoke(surface, UNLOCK, [0; 4]).unwrap();
        (dd, surface)
    }

    #[test]
    fn directdraw_surface_retained_through_image_disposal() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let (dd, source) = surface(DDPIXELFORMAT::x8r8g8b8(), &[3, 2, 1, 0, 6, 5, 4, 7]);
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(
                GdipCreateBitmapFromDirectDrawSurface(dd, out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                GdipCreateBitmapFromDirectDrawSurface(source, out),
                STATUS_OK
            );
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            let bitmap = out.read_unaligned();
            assert_eq!(com_call_release(source), 1);
            let mut color = 0;
            assert_eq!(GdipBitmapGetPixel(bitmap, 0, 0, &mut color), STATUS_OK);
            assert_eq!(color, 0xff01_0203);
            assert_eq!(GdipBitmapGetPixel(bitmap, 1, 0, &mut color), STATUS_OK);
            assert_eq!(color, 0xff04_0506);
            assert_eq!(com_call_add_ref(source), 2);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            assert_eq!(com_call_release(source), 0);
            assert_eq!(com_call_release(dd), 0);
            GdiplusShutdown(token);
        }
    }

    unsafe fn attach_palette(dd: Handle, source: Handle, caps: u32, entries: &[u32; 256]) {
        let mut palette = null_mut();
        invoke(
            dd,
            5,
            [
                caps as u64,
                entries.as_ptr() as u64,
                &mut palette as *mut Handle as u64,
                0,
            ],
        )
        .unwrap();
        invoke(source, 31, [palette as u64, 0, 0, 0]).unwrap();
        assert_eq!(com_call_release(palette), 1);
    }

    #[test]
    fn packed_indexed_surfaces_keep_indices_and_palette_alpha() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            for (bits, flag, caps, packed, format) in [
                (
                    1,
                    DDPF_PALETTEINDEXED1,
                    DDPCAPS_1BIT,
                    0x80,
                    PIXEL_FORMAT_1BPP_INDEXED,
                ),
                (
                    2,
                    DDPF_PALETTEINDEXED2,
                    DDPCAPS_2BIT,
                    0xc0,
                    PIXEL_FORMAT_4BPP_INDEXED,
                ),
                (
                    4,
                    DDPF_PALETTEINDEXED4,
                    DDPCAPS_4BIT,
                    0xf0,
                    PIXEL_FORMAT_4BPP_INDEXED,
                ),
            ] {
                let (dd, source) = surface(
                    DDPIXELFORMAT {
                        size: 32,
                        flags: DDPF_RGB | flag,
                        rgb_bit_count: bits,
                        ..Default::default()
                    },
                    &[packed],
                );
                let mut entries = [0u32; 256];
                entries[0] = 0x7f33_2211;
                entries[(1 << bits) - 1] = 0x4099_8877;
                attach_palette(dd, source, caps | DDPCAPS_ALPHA, &entries);
                let mut bitmap = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromDirectDrawSurface(source, &mut bitmap),
                    STATUS_OK
                );
                let mut actual = 0;
                assert_eq!(GdipGetImagePixelFormat(bitmap, &mut actual), STATUS_OK);
                assert_eq!(actual, format);
                let mut table = [0u32; 18];
                assert_eq!(
                    GdipGetImagePalette(bitmap, table.as_mut_ptr(), 72),
                    STATUS_OK
                );
                assert_eq!(&table[..2], &[1, 1 << bits]);
                let mut color = 0;
                assert_eq!(GdipBitmapGetPixel(bitmap, 0, 0, &mut color), STATUS_OK);
                assert_eq!(color, 0x4077_8899);
                assert_eq!(GdipBitmapGetPixel(bitmap, 1, 0, &mut color), STATUS_OK);
                assert_eq!(color, 0x7f11_2233);
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
                assert_eq!(com_call_release(source), 0);
                assert_eq!(com_call_release(dd), 0);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn two_bit_expansion_preserves_overlapping_input_and_clears_partial_padding() {
        let mut packed = [0x1b, 0xe4, 0xbfu8];
        let desc = DDSURFACEDESC2 {
            flags: 0x100e,
            width: 9,
            height: 1,
            pitch_or_linear_size: 3,
            surface: packed.as_mut_ptr().cast(),
            pixel_format: DDPIXELFORMAT {
                size: 32,
                flags: DDPF_PALETTEINDEXED2,
                rgb_bit_count: 2,
                ..Default::default()
            },
            ..Default::default()
        };
        let image = copy_pixels(&desc).unwrap();
        let PixelBacking::Owned { bytes, stride } = image.backing else {
            panic!("the converted image must own its rows")
        };
        assert_eq!(stride, 8);
        assert_eq!(bytes, [0x01, 0x23, 0x32, 0x10, 0x20, 0, 0, 0]);
        assert_eq!(packed, [0x1b, 0xe4, 0xbf]);
    }

    #[test]
    fn index_translation_and_malformed_palettes_reject_without_leaking_the_surface() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            for (caps, expected) in [
                (DDPCAPS_4BIT | DDPCAPS_8BITENTRIES, STATUS_NOT_IMPLEMENTED),
                (DDPCAPS_4BIT | DDPCAPS_1BIT, STATUS_INVALID_PARAMETER),
                (DDPCAPS_8BIT, STATUS_INVALID_PARAMETER),
            ] {
                let (dd, source) = surface(
                    DDPIXELFORMAT {
                        size: 32,
                        flags: DDPF_RGB | DDPF_PALETTEINDEXED4,
                        rgb_bit_count: 4,
                        ..Default::default()
                    },
                    &[0x12],
                );
                attach_palette(dd, source, caps, &[0x12345678; 256]);
                let mut out = source;
                assert_eq!(
                    GdipCreateBitmapFromDirectDrawSurface(source, &mut out),
                    expected
                );
                assert!(out.is_null());
                assert_eq!(com_call_release(source), 0);
                assert_eq!(com_call_release(dd), 0);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn packed_rgb_and_luminance_masks_expand_before_unlock() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            const ARGB: u32 = DDPF_RGB | DDPF_ALPHAPIXELS;
            for (bits, flags, masks, bytes, expected) in [
                (
                    8,
                    DDPF_RGB,
                    [0xe0, 0x1c, 0x03, 0],
                    &[0xe2, 0x1d][..],
                    [0xffff00aa, 0xff00ff55],
                ),
                (
                    16,
                    ARGB,
                    [0xf00, 0xf0, 0x0f, 0xf000],
                    &[0x23, 0x41, 0x89, 0xa7],
                    [0x44112233, 0xaa778899],
                ),
                (
                    24,
                    DDPF_RGB,
                    [0xff, 0xff00, 0xff0000, 0],
                    &[1, 2, 3, 4, 5, 6],
                    [0xff010203, 0xff040506],
                ),
                (
                    32,
                    ARGB,
                    [0x3ff00000, 0xffc00, 0x3ff, 0xc0000000],
                    &[0x00, 0x00, 0xf0, 0x7f, 0x00, 0xfc, 0x0f, 0x80],
                    [0x55ff0000, 0xaa00ff00],
                ),
                (
                    8,
                    DDPF_LUMINANCE,
                    [0xff, 0, 0, 0],
                    &[70, 11],
                    [0xff464646, 0xff0b0b0b],
                ),
                (
                    16,
                    DDPF_LUMINANCE | DDPF_ALPHAPIXELS,
                    [0xff, 0, 0, 0xff00],
                    &[0x67, 0xaa, 0x54, 0x33],
                    [0xaa676767, 0x33545454],
                ),
            ] {
                let [r_bit_mask, g_bit_mask, b_bit_mask, rgb_alpha_bit_mask] = masks;
                let (dd, source) = surface(
                    DDPIXELFORMAT {
                        size: 32,
                        flags,
                        rgb_bit_count: bits,
                        r_bit_mask,
                        g_bit_mask,
                        b_bit_mask,
                        rgb_alpha_bit_mask,
                        ..Default::default()
                    },
                    bytes,
                );
                let mut out = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromDirectDrawSurface(source, &mut out),
                    STATUS_OK
                );
                for (x, color) in expected.into_iter().enumerate() {
                    let mut actual = 0;
                    assert_eq!(GdipBitmapGetPixel(out, x as i32, 0, &mut actual), STATUS_OK);
                    assert_eq!(actual, color);
                }
                assert_eq!(GdipDisposeImage(out), STATUS_OK);
                assert_eq!(com_call_release(source), 0);
                assert_eq!(com_call_release(dd), 0);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn packed_yuy2_surface_uses_actual_lock_and_balances_retained_reference() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let format = DDPIXELFORMAT {
                size: 32,
                flags: DDPF_FOURCC,
                four_cc: u32::from_le_bytes(*b"YUY2"),
                rgb_bit_count: 16,
                ..Default::default()
            };
            let (dd, source) = surface(format, &[235, 128, 16, 128]);
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromDirectDrawSurface(source, &mut bitmap),
                STATUS_OK
            );
            assert_eq!(com_call_release(source), 1);
            let mut value = 0;
            assert_eq!(GdipBitmapGetPixel(bitmap, 0, 0, &mut value), STATUS_OK);
            assert_eq!(value, 0xffffffff);
            assert_eq!(GdipBitmapGetPixel(bitmap, 1, 0, &mut value), STATUS_OK);
            assert_eq!(value, 0xff000000);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            assert_eq!(com_call_release(dd), 0);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn unsupported_fourcc_and_invalid_masks_clear_output_and_release_the_lock() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let normal = DDPIXELFORMAT::x8r8g8b8();
            for (format, expected) in [
                (
                    DDPIXELFORMAT {
                        flags: DDPF_FOURCC,
                        four_cc: u32::from_le_bytes(*b"BAD!"),
                        rgb_bit_count: 16,
                        ..normal
                    },
                    STATUS_NOT_IMPLEMENTED,
                ),
                (
                    DDPIXELFORMAT {
                        flags: DDPF_FOURCC,
                        four_cc: u32::from_le_bytes(*b"YUY2"),
                        rgb_bit_count: 32,
                        ..normal
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    DDPIXELFORMAT {
                        flags: DDPF_PALETTEINDEXED4 | 0x10,
                        rgb_bit_count: 4,
                        ..normal
                    },
                    STATUS_NOT_IMPLEMENTED,
                ),
                (
                    DDPIXELFORMAT {
                        r_bit_mask: 0x00ffff00,
                        ..normal
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    DDPIXELFORMAT {
                        rgb_bit_count: 16,
                        ..normal
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    DDPIXELFORMAT {
                        flags: DDPF_RGB | DDPF_ALPHAPIXELS,
                        ..normal
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    DDPIXELFORMAT {
                        g_bit_mask: 0xaa00,
                        ..normal
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    DDPIXELFORMAT {
                        flags: DDPF_PALETTEINDEXED8,
                        ..normal
                    },
                    STATUS_INVALID_PARAMETER,
                ),
            ] {
                let (dd, source) = surface(format, &[0x11, 0x22]);
                let mut out = source;
                assert_eq!(
                    GdipCreateBitmapFromDirectDrawSurface(source, &mut out),
                    expected
                );
                assert!(out.is_null());
                let mut desc = DDSURFACEDESC2::default();
                invoke(source, LOCK, [0, &mut desc as *mut _ as u64, 0x11, 0]).unwrap();
                invoke(source, UNLOCK, [0; 4]).unwrap();
                assert_eq!(com_call_release(source), 0);
                assert_eq!(com_call_release(dd), 0);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn indexed_surface_copies_palette_and_shutdown_releases_reference() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let (dd, source) = surface(
                DDPIXELFORMAT {
                    size: 32,
                    flags: DDPF_RGB | DDPF_PALETTEINDEXED8,
                    rgb_bit_count: 8,
                    ..Default::default()
                },
                &[1, 211],
            );
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromDirectDrawSurface(source, &mut bitmap),
                STATUS_GENERIC_ERROR
            );
            assert!(bitmap.is_null());
            let mut entries = [0u32; 256];
            entries[1] = 0x0033_2211;
            entries[211] = 0x0099_8877;
            attach_palette(dd, source, 0x44, &entries);
            assert_eq!(
                GdipCreateBitmapFromDirectDrawSurface(source, &mut bitmap),
                STATUS_OK
            );
            let mut color = 0;
            assert_eq!(GdipBitmapGetPixel(bitmap, 0, 0, &mut color), STATUS_OK);
            assert_eq!(color, 0xff11_2233);
            assert_eq!(GdipBitmapGetPixel(bitmap, 1, 0, &mut color), STATUS_OK);
            assert_eq!(color, 0xff77_8899);
            GdiplusShutdown(token);
            assert_eq!(com_call_release(source), 0);
            assert_eq!(com_call_release(dd), 0);
        }
    }

    struct MockSurface {
        desc: DDSURFACEDESC2,
        lock_status: i32,
        unlock_status: i32,
        unlocks: AtomicUsize,
    }

    type Mock = *mut ComObj<MockSurface>;

    unsafe extern "win64" fn query(obj: Mock, iid: *const Guid, out: *mut Handle) -> i32 {
        crate::com::qi_helper(obj, iid, out, &[IID_IDirectDrawSurface7])
    }

    unsafe extern "win64" fn lock(
        obj: Mock,
        rect: Handle,
        desc: *mut DDSURFACEDESC2,
        flags: u32,
        event: Handle,
    ) -> i32 {
        if !rect.is_null() || !event.is_null() || flags != 0x11 || desc.read_unaligned().size != 136
        {
            return ddraw::DDERR_INVALIDPARAMS;
        }
        let state = ComObj::inner(obj);
        desc.write_unaligned(state.desc);
        state.lock_status
    }

    unsafe extern "win64" fn unlock(obj: Mock, rect: Handle) -> i32 {
        if !rect.is_null() {
            return ddraw::DDERR_INVALIDPARAMS;
        }
        let state = ComObj::inner(obj);
        state.unlocks.fetch_add(1, Ordering::Relaxed);
        state.unlock_status
    }

    #[test]
    fn negative_pitch_and_failed_copies_balance_surface_lock_and_reference() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut slots = [0usize; 33];
            slots[0] = query as *const () as usize;
            slots[1] = com_add_ref::<MockSurface> as *const () as usize;
            slots[2] = com_release::<MockSurface> as *const () as usize;
            slots[LOCK] = lock as *const () as usize;
            slots[UNLOCK] = unlock as *const () as usize;
            let slots = crate::com::register_vtable(slots);
            let mut pixels = [0u8, 1, 2, 3, 0xaa, 0xbb, 4, 5, 6];
            for (pitch, lock_status, unlock_status, expected) in [
                (-5, 0, 0, STATUS_OK),
                (-2, 0, 0, STATUS_INVALID_PARAMETER),
                (-5, 0, -1, STATUS_GENERIC_ERROR),
                (-5, 0x8876_01aeu32 as i32, 0, STATUS_OBJECT_BUSY),
            ] {
                let obj = ComObj::new(
                    slots.as_ptr(),
                    MockSurface {
                        desc: DDSURFACEDESC2 {
                            flags: 0x100e,
                            width: 1,
                            height: 2,
                            pitch_or_linear_size: pitch,
                            surface: pixels.as_mut_ptr().add(6).cast(),
                            pixel_format: DDPIXELFORMAT {
                                rgb_bit_count: 24,
                                ..DDPIXELFORMAT::x8r8g8b8()
                            },
                            ..Default::default()
                        },
                        lock_status,
                        unlock_status,
                        unlocks: AtomicUsize::new(0),
                    },
                );
                let mut bitmap = std::ptr::dangling_mut::<u8>().cast();
                assert_eq!(
                    GdipCreateBitmapFromDirectDrawSurface(obj.cast(), &mut bitmap),
                    expected
                );
                assert_eq!(
                    ComObj::inner(obj).unlocks.load(Ordering::Relaxed),
                    usize::from(lock_status == 0)
                );
                if expected == STATUS_OK {
                    let mut color = 0;
                    assert_eq!(GdipBitmapGetPixel(bitmap, 0, 0, &mut color), STATUS_OK);
                    assert_eq!(color, 0xff06_0504);
                    assert_eq!(GdipBitmapGetPixel(bitmap, 0, 1, &mut color), STATUS_OK);
                    assert_eq!(color, 0xff03_0201);
                    assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
                } else {
                    assert!(bitmap.is_null());
                }
                assert_eq!(com_call_release(obj.cast()), 0);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn directdraw_name_and_ordinal() {
        let entry: unsafe extern "win64" fn(Handle, *mut Handle) -> GpStatus =
            GdipCreateBitmapFromDirectDrawSurface;
        let ptr = entry as *const ();
        assert_eq!(
            crate::lookup("gdiplus.dll", "GdipCreateBitmapFromDirectDrawSurface"),
            Some(ptr)
        );
        assert_eq!(crate::lookup_ordinal("gdiplus.dll", 65), Some(ptr));
    }
}
