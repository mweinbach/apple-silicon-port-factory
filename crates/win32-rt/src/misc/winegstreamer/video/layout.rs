//! Validate native MF pixel layout before touching the codec or a guest
//! sample. Swscale produces independent aligned planes. YV12 swaps its
//! chroma planes and NV11 interleaves quarter-width U and V samples.
use super::*;
use crate::misc::mediadecoders::ffmpeg::{SwScaleApi, SWS_BILINEAR};
use std::ptr::null;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Dimensions {
    pub width: u32,
    pub height: u32,
}

impl Dimensions {
    pub const HD: Self = Self {
        width: 1920,
        height: 1080,
    };
    pub fn new(packed: u64) -> Result<Self, HRESULT> {
        let (width, height) = ((packed >> 32) as u32, packed as u32);
        // Indeo 5 encodes custom dimensions with 13 bits each.
        if !(1..=8191).contains(&width) || !(1..=8191).contains(&height) {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        Ok(Self { width, height })
    }
    pub fn packed(self) -> u64 {
        ((self.width as u64) << 32) | self.height as u64
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub size: Dimensions,
    pub kind: Guid,
    pub stride: i32,
    pub bytes: u32,
    row: usize,
    av_format: i32,
}
impl Layout {
    pub fn new(size: Dimensions, kind: Guid, stride: Option<i32>) -> Result<Self, HRESULT> {
        let Dimensions {
            width: w,
            height: h,
        } = size;
        // Numeric AVPixelFormat values from libavutil 61/pixfmt.h.
        let (row, format) = match kind {
            MF_VIDEO_FORMAT_YV12 => (w.next_multiple_of(2), 0),
            MF_VIDEO_FORMAT_YUY2 => (w.next_multiple_of(2) * 2, 1),
            MF_VIDEO_FORMAT_NV11 => (w.next_multiple_of(4), 7),
            MF_VIDEO_FORMAT_NV12 => (w.next_multiple_of(2), 23),
            MF_VIDEO_FORMAT_RGB32 => (w * 4, 121),
            MF_VIDEO_FORMAT_RGB24 => (w * 3, 3),
            MF_VIDEO_FORMAT_RGB565 => (w * 2, 37),
            MF_VIDEO_FORMAT_RGB555 => (w * 2, 39),
            MF_VIDEO_FORMAT_RGB8 => (w, 20),
            _ => return Err(MF_E_INVALIDMEDIATYPE),
        };
        let yuv = OUTPUTS[..4].contains(&kind);
        let stride = stride.unwrap_or(if yuv { row } else { row.next_multiple_of(4) } as i32);
        let pitch = stride.unsigned_abs();
        if pitch < row
            || (yuv && stride < 0)
            || (matches!(kind, MF_VIDEO_FORMAT_YV12 | MF_VIDEO_FORMAT_NV12) && pitch % 2 != 0)
            || (kind == MF_VIDEO_FORMAT_NV11 && pitch % 4 != 0)
        {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let total = u64::from(pitch) * u64::from(h);
        let bytes = match kind {
            MF_VIDEO_FORMAT_YV12 | MF_VIDEO_FORMAT_NV12 => {
                total + u64::from(pitch) * u64::from(h.div_ceil(2))
            }
            MF_VIDEO_FORMAT_NV11 => total + total / 2,
            _ => total,
        };
        if bytes > 256 * 1024 * 1024 {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        Ok(Self {
            size,
            kind,
            stride,
            bytes: bytes as u32,
            row: row as usize,
            av_format: format,
        })
    }

    pub unsafe fn convert(
        &self,
        sws: &SwScaleApi,
        pix: i32,
        planes: [*const u8; 8],
        lines: [i32; 8],
    ) -> Result<Vec<u8>, HRESULT> {
        let width = self.size.width as i32;
        let height = self.size.height as i32;
        let pitch = self.row.next_multiple_of(64);
        let len = height as usize * pitch;
        let planar = matches!(self.kind, MF_VIDEO_FORMAT_YV12 | MF_VIDEO_FORMAT_NV11);
        let chroma_height = match self.kind {
            MF_VIDEO_FORMAT_YV12 | MF_VIDEO_FORMAT_NV12 => (height as usize).div_ceil(2),
            MF_VIDEO_FORMAT_NV11 => height as usize,
            _ => 0,
        };
        let chroma_pitch = if planar {
            (self.row
                / if self.kind == MF_VIDEO_FORMAT_NV11 {
                    4
                } else {
                    2
                })
            .next_multiple_of(64)
        } else {
            pitch
        };
        let chroma_len = chroma_height * chroma_pitch;
        let mut temporary = allocate(len + chroma_len * (if planar { 2 } else { 1 }) + 64)?;
        let start = temporary.as_mut_ptr();
        let mut dst = [start, null_mut(), null_mut(), null_mut()];
        let strides = [pitch as i32, chroma_pitch as i32, chroma_pitch as i32, 0];
        if chroma_len > 0 {
            dst[1] = start.add(len);
        }
        if planar {
            dst[2] = start.add(len + chroma_len);
        }
        let ctx = (sws.sws_getContext)(
            width,
            height,
            pix,
            width,
            height,
            self.av_format,
            SWS_BILINEAR,
            null_mut(),
            null_mut(),
            null(),
        );
        if ctx.is_null() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let rows = (sws.sws_scale)(
            ctx,
            planes.as_ptr(),
            lines.as_ptr(),
            0,
            height,
            dst.as_ptr(),
            strides.as_ptr(),
        );
        (sws.sws_freeContext)(ctx);
        if rows != height {
            return Err(E_FAIL);
        }
        let mut out = allocate(self.bytes as usize)?;
        let guest_pitch = self.stride.unsigned_abs() as usize;
        for y in 0..height as usize {
            let row = if self.stride < 0 {
                height as usize - 1 - y
            } else {
                y
            };
            let dest = row * guest_pitch;
            out[dest..dest + self.row].copy_from_slice(&temporary[y * pitch..][..self.row]);
        }
        let luma_len = height as usize * guest_pitch;
        for y in 0..chroma_height {
            let u = len + y * chroma_pitch;
            let v = u + chroma_len;
            match self.kind {
                MF_VIDEO_FORMAT_NV12 => {
                    let dest = luma_len + y * guest_pitch;
                    out[dest..dest + self.row].copy_from_slice(&temporary[u..][..self.row]);
                }
                MF_VIDEO_FORMAT_YV12 => {
                    let dest_v = luma_len + y * (guest_pitch / 2);
                    let dest_u = dest_v + chroma_height * (guest_pitch / 2);
                    out[dest_v..dest_v + self.row / 2]
                        .copy_from_slice(&temporary[v..][..self.row / 2]);
                    out[dest_u..dest_u + self.row / 2]
                        .copy_from_slice(&temporary[u..][..self.row / 2]);
                }
                MF_VIDEO_FORMAT_NV11 => {
                    let dest = luma_len + y * (guest_pitch / 2);
                    for x in 0..self.row / 4 {
                        out[dest + x * 2] = temporary[u + x];
                        out[dest + x * 2 + 1] = temporary[v + x];
                    }
                }
                _ => unreachable!(),
            }
        }
        Ok(out)
    }
}

fn allocate(len: usize) -> Result<Vec<u8>, HRESULT> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(len, 0);
    Ok(bytes)
}
