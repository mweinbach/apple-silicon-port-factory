// Adapted from Wine 12.0-rc2 dlls/avifil32/{api,getframe}.c and include/vfw.h.
// Copyright 2002-2003 Michael Günnewig, LGPL-2.1-or-later.
//! IGetFrame for raw, YUV and Microsoft RLE video samples. The packed
//! DIB remains owned by the reader until another frame or format is selected.

use super::{
    rle, with_stream, AVIStreamAddRef, AVIStreamRelease, AviStreamData, AVIERR_BADPARAM, AVIERR_OK,
    AVIERR_UNSUPPORTED, FCC_VIDS,
};
use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, Guid};
use crate::misc::msvfw32::{decode_avi_frame, BitmapInfoHeader, BI_RGB, FCC_UYVY, FCC_YUY2};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const AVIERR_ERROR: i32 = 0x8004_40c7u32 as i32;

struct Reader {
    stream: usize,
    state: Mutex<State>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { AVIStreamRelease(self.stream) };
    }
}

struct State {
    input: BitmapInfoHeader,
    output: BitmapInfoHeader,
    rle: Option<rle::Decoder>,
    prefix: Vec<u8>,
    dib: Vec<u8>,
    fixed: bool,
    current: Option<(i32, u32)>, // sample and edit revision
}

fn byte_count(bi: &BitmapInfoHeader) -> Option<u32> {
    if bi.bi_width <= 0 || bi.bi_height == 0 || bi.bi_height == i32::MIN {
        return None;
    }
    let stride = (bi.bi_width as u64 * bi.bi_bit_count as u64).div_ceil(32) * 4;
    u32::try_from(stride.checked_mul(bi.bi_height.unsigned_abs() as u64)?).ok()
}

pub(super) fn indexed_colors(depth: u16, used: u32) -> Option<usize> {
    if !matches!(depth, 1 | 4 | 8) {
        return None;
    }
    let maximum = 1u32 << depth;
    (used <= maximum).then_some(if used == 0 { maximum } else { used } as usize)
}

// A codec may append private bytes to BITMAPINFOHEADER. Validate only the
// common fields for compressed data. For BI_RGB the palette is specified
// directly by biBitCount and biClrUsed.
pub(super) fn dimensions(format: &[u8]) -> Result<(u32, u32), i32> {
    use super::AVIERR_BADFORMAT;
    let header = format.get(..40).ok_or(AVIERR_BADFORMAT)?;
    let bitmap = unsafe { header.as_ptr().cast::<BitmapInfoHeader>().read_unaligned() };
    if !(40..=format.len()).contains(&(bitmap.bi_size as usize))
        || bitmap.bi_width <= 0
        || matches!(bitmap.bi_height, 0 | i32::MIN)
        || bitmap.bi_planes != 1
    {
        return Err(AVIERR_BADFORMAT);
    }
    let compressed = matches!(bitmap.bi_compression, rle::RLE4 | rle::RLE8);
    if compressed
        && (!rle::accepts(bitmap.bi_compression, bitmap.bi_bit_count) || bitmap.bi_height < 0)
    {
        return Err(AVIERR_BADFORMAT);
    }
    if bitmap.bi_compression == BI_RGB || compressed {
        let colors = match bitmap.bi_bit_count {
            depth @ (1 | 4 | 8) => {
                indexed_colors(depth, bitmap.bi_clr_used).ok_or(AVIERR_BADFORMAT)?
            }
            16 | 24 | 32 => bitmap.bi_clr_used as usize,
            _ => return Err(AVIERR_BADFORMAT),
        };
        if bitmap.bi_size as usize + colors * 4 > format.len() {
            return Err(AVIERR_BADFORMAT);
        }
    }
    Ok((bitmap.bi_width as u32, bitmap.bi_height.unsigned_abs()))
}

// CF_DIB is a packed BITMAPINFO followed immediately by scanlines, not a
// BITMAPFILEHEADER. Validate header, palette and DWORD stride independently
// before copying anything beyond the header from the caller's allocation.
pub(super) fn from_dib(
    data: *const u8,
    capacity: usize,
) -> Result<(AviStreamData, super::AviChunk), i32> {
    use super::{copy_avi_input, AVIERR_BADFORMAT, AVIERR_BADSIZE, AVIIF_KEYFRAME};
    if capacity < 40 {
        return Err(AVIERR_BADFORMAT);
    }
    let mut format = copy_avi_input(data, 40)?;
    let bitmap = unsafe { format.as_ptr().cast::<BitmapInfoHeader>().read_unaligned() };
    let compressed = matches!(bitmap.bi_compression, rle::RLE4 | rle::RLE8);
    if bitmap.bi_size != 40
        || (bitmap.bi_compression != BI_RGB && !compressed)
        || (compressed && bitmap.bi_height < 0)
        || !matches!(bitmap.bi_bit_count, 1 | 4 | 8 | 16 | 24 | 32)
    {
        return Err(AVIERR_UNSUPPORTED);
    }
    if bitmap.bi_planes != 1 {
        return Err(AVIERR_BADFORMAT);
    }
    let raw = byte_count(&bitmap).ok_or(AVIERR_BADFORMAT)?;
    let image = if compressed {
        if !rle::accepts(bitmap.bi_compression, bitmap.bi_bit_count)
            || bitmap.bi_size_image == 0
        {
            return Err(AVIERR_BADFORMAT);
        }
        bitmap.bi_size_image
    } else {
        if bitmap.bi_size_image != 0 && bitmap.bi_size_image != raw {
            return Err(AVIERR_BADFORMAT);
        }
        raw
    };
    let colors = if bitmap.bi_bit_count <= 8 {
        indexed_colors(bitmap.bi_bit_count, bitmap.bi_clr_used).ok_or(AVIERR_BADFORMAT)?
    } else {
        bitmap.bi_clr_used as usize
    };
    let prefix = 40 + colors * 4;
    if prefix + image as usize > capacity {
        return Err(AVIERR_BADFORMAT);
    }
    if image > i32::MAX as u32 || prefix > i32::MAX as usize {
        return Err(AVIERR_BADSIZE);
    }
    if prefix > 40 {
        format.extend_from_slice(&copy_avi_input(data.wrapping_add(40), prefix - 40)?);
    }
    let pixels = copy_avi_input(data.wrapping_add(prefix), image as usize)?;
    let fcc_handler = if compressed {
        rle::validate_dib(&bitmap, &pixels)?;
        u32::from_le_bytes(*b"mrle")
    } else {
        super::FCC_DIB
    };
    let stream = AviStreamData {
        fcc_handler,
        // A still image carries no time base. It can be inspected and
        // pasted at once. A caller setting its own clock can save it alone.
        dw_scale: 0,
        dw_rate: 0,
        dw_length: 1,
        dw_suggested_buffer_size: image,
        width: bitmap.bi_width as u32,
        height: bitmap.bi_height.unsigned_abs(),
        rc_frame: [0, 0, bitmap.bi_width, bitmap.bi_height.abs()],
        index: vec![(0, 0)],
        byte_length: u64::from(image),
        format,
        ..Default::default()
    };
    let frame = super::AviChunk {
        stream_idx: 0,
        suffix: None,
        payload_offset: None,
        flags: AVIIF_KEYFRAME,
        data: std::sync::Arc::new(pixels),
    };
    Ok((stream, frame))
}

pub(super) fn sample_size(stream: &AviStreamData) -> Option<u32> {
    let selected = unsafe { State::select(stream, std::ptr::null())? };
    selected.rle.is_none().then_some(selected.input.bi_size_image)
}

impl State {
    unsafe fn select(stream: &AviStreamData, wanted: *const BitmapInfoHeader) -> Option<Self> {
        // A stream with unknown format changes cannot be decoded safely.
        if stream.fcc_type != FCC_VIDS
            || stream.format.len() < 40
            || (stream.dw_flags & super::AVISTREAMINFO_FORMATCHANGES != 0 && stream.changes.is_empty())
        {
            return None;
        }
        let mut input = stream
            .format
            .as_ptr()
            .cast::<BitmapInfoHeader>()
            .read_unaligned();
        if input.bi_size != 40 || input.bi_planes != 1 {
            return None;
        }
        let rle = if matches!(input.bi_compression, rle::RLE4 | rle::RLE8) {
            if stream.dw_sample_size != 0 {
                return None;
            }
            Some(rle::Decoder::new(&input)?)
        } else {
            None
        };
        let depth = match input.bi_compression {
            _ if rle.is_some() => input.bi_bit_count,
            BI_RGB if matches!(input.bi_bit_count, 1 | 4 | 8 | 16 | 24 | 32) => input.bi_bit_count,
            FCC_YUY2 | FCC_UYVY if input.bi_bit_count == 16 && input.bi_width & 1 == 0 => 24,
            _ => return None,
        };
        input.bi_size_image = byte_count(&input)?;
        let mut output = BitmapInfoHeader {
            bi_bit_count: depth,
            bi_compression: BI_RGB,
            bi_clr_used: 0,
            bi_clr_important: 0,
            ..input
        };
        if wanted as usize > 1 {
            let mut header = [0u8; 40];
            if !crate::crash::safe_read(wanted as u64, &mut header) {
                return None;
            }
            let request = header.as_ptr().cast::<BitmapInfoHeader>().read_unaligned();
            if request.bi_size != 40
                || request.bi_compression != BI_RGB
                || request.bi_planes != 1
                || (request.bi_width != 0 && request.bi_width != input.bi_width)
                || (request.bi_height != 0
                    && request.bi_height.unsigned_abs() != input.bi_height.unsigned_abs())
                || !(request.bi_bit_count == depth
                    || (matches!(depth, 1 | 4 | 8 | 24 | 32) && matches!(request.bi_bit_count, 24 | 32)))
            {
                return None;
            }
            output.bi_bit_count = request.bi_bit_count;
            if request.bi_height != 0 {
                output.bi_height = request.bi_height;
            }
        }
        output.bi_size_image = byte_count(&output)?;
        let colors = if input.bi_bit_count <= 8 {
            let count = indexed_colors(input.bi_bit_count, input.bi_clr_used)?;
            stream.format.get(..40 + count * 4)?;
            if output.bi_bit_count <= 8 {
                output.bi_clr_used = count as u32;
                count
            } else {
                0
            }
        } else {
            0
        };
        let mut prefix = stream.format.get(..40 + colors * 4)?.to_vec();
        prefix
            .as_mut_ptr()
            .cast::<BitmapInfoHeader>()
            .write_unaligned(output);
        Some(Self {
            input,
            output,
            rle,
            prefix,
            dib: Vec::new(),
            fixed: false,
            current: None,
        })
    }

    fn decode(
        &mut self,
        raw: &[u8],
        colors: &[u8],
        pos: i32,
        revision: u32,
    ) -> Option<*mut c_void> {
        if raw.len() < self.input.bi_size_image as usize {
            return None;
        }
        let header = self.prefix.len();
        let size = header.checked_add(self.output.bi_size_image as usize)?;
        self.dib
            .try_reserve(size.saturating_sub(self.dib.len()))
            .ok()?;
        self.current = None;
        self.dib.resize(size, 0);
        self.dib[..header].copy_from_slice(&self.prefix);
        if self.input.bi_bit_count <= 8 {
            let count = indexed_colors(self.input.bi_bit_count, self.input.bi_clr_used)?;
            let table = colors.get(..4 * count)?;
            if self.output.bi_bit_count <= 8 {
                self.dib[40..header].copy_from_slice(table);
            }
            decode_indexed(
                &self.input,
                raw,
                &self.output,
                table,
                &mut self.dib[header..],
            )?;
        } else if !decode_avi_frame(self.input, raw, self.output, &mut self.dib[header..]) {
            return None;
        }
        self.current = Some((pos, revision));
        Some(self.dib.as_mut_ptr().cast())
    }
}

// AVISave with an explicit DIB handler asks for a new RGB recording. Work
// only on the detached sample map. Decode sequentially so a dropped picture
// and the next delta still see the original pixels, even after the preceding
// packet in this map has been replaced with an independent key frame.
pub(super) fn unpack_clip(
    clip: &mut super::edit::Clip,
    handler: u32,
    mut progress: impl FnMut(usize) -> Result<(), i32>,
) -> Result<(), i32> {
    use super::{AVIERR_BADFORMAT, AVIERR_BADSIZE, AVIERR_MEMORY, AVIIF_KEYFRAME};
    let stream = &mut clip.stream;
    let mut reader = unsafe { State::select(stream, std::ptr::null()) }.ok_or(AVIERR_BADFORMAT)?;
    let size = reader.output.bi_size_image as usize;
    if size > i32::MAX as usize || size as u64 * u64::from(stream.dw_length) > u64::from(u32::MAX) {
        return Err(AVIERR_BADSIZE);
    }
    if stream.dw_sample_size != 0 || stream.index.len() != stream.dw_length as usize {
        return Err(AVIERR_BADFORMAT);
    }
    for i in 0..stream.index.len() {
        let slot = stream.index[i].0;
        let data = &clip.chunks.get(slot).ok_or(AVIERR_BADFORMAT)?.data;
        let original = data.len();
        let mut pixels = Vec::new();
        if let Some(decoder) = &mut reader.rle {
            let packed = decoder.frame(stream, &clip.chunks, i as u32).ok_or(AVIERR_BADFORMAT)?;
            if packed.len() != size {
                return Err(AVIERR_BADFORMAT);
            }
            pixels.try_reserve_exact(size).map_err(|_| AVIERR_MEMORY)?;
            pixels.extend_from_slice(packed);
        } else {
            if data.len() < reader.input.bi_size_image as usize {
                return Err(AVIERR_BADFORMAT);
            }
            pixels.try_reserve_exact(size).map_err(|_| AVIERR_MEMORY)?;
            pixels.resize(size, 0);
            if !decode_avi_frame(reader.input, data, reader.output, &mut pixels) {
                return Err(AVIERR_BADFORMAT);
            }
        }
        let chunk = &mut clip.chunks[slot];
        chunk.data = std::sync::Arc::new(pixels);
        chunk.suffix = Some(*b"db");
        chunk.flags = AVIIF_KEYFRAME;
        stream.index[i].1 = (i * size) as u64;
        progress(original)?;
    }
    stream.fcc_handler = handler;
    stream.byte_length = size as u64 * u64::from(stream.dw_length);
    stream.dw_suggested_buffer_size = size as u32;
    stream.format = reader.prefix;
    Ok(())
}

// BI_RGB packs the leftmost index in the high bit/nibble. Copying an
// unchanged depth preserves caller row padding. True-color output expands
// only visible pixels and pads each row to its own DWORD boundary.
fn decode_indexed(
    input: &BitmapInfoHeader,
    raw: &[u8],
    output: &BitmapInfoHeader,
    colors: &[u8],
    dest: &mut [u8],
) -> Option<()> {
    let depth = usize::from(input.bi_bit_count);
    let mask = (1usize << depth) - 1;
    let rows = input.bi_height.unsigned_abs() as usize;
    let src_stride = input.bi_size_image as usize / rows;
    let dst_stride = output.bi_size_image as usize / rows;
    let reverse = input.bi_height.is_positive() != output.bi_height.is_positive();
    for y in 0..rows {
        let src = &raw[y * src_stride..(y + 1) * src_stride];
        let to = if reverse { rows - y - 1 } else { y };
        let row = &mut dest[to * dst_stride..(to + 1) * dst_stride];
        if input.bi_bit_count == output.bi_bit_count {
            row.copy_from_slice(src);
            continue;
        }
        let pixel = usize::from(output.bi_bit_count / 8);
        row.fill(0);
        for x in 0..input.bi_width as usize {
            let bit = x * depth;
            let index = (usize::from(src[bit / 8]) >> (8 - depth - bit % 8)) & mask;
            let color = colors.get(index * 4..index * 4 + 3)?;
            row[x * pixel..x * pixel + 3].copy_from_slice(color);
            if pixel == 4 {
                row[x * pixel + 3] = 255;
            }
        }
    }
    Some(())
}

unsafe extern "win64" fn query(
    this: *mut ComObj<Reader>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    qi_helper(this, iid, out, &[super::IID_GET_FRAME])
}

unsafe extern "win64" fn get(this: *mut ComObj<Reader>, position: i32) -> *mut c_void {
    if position < 0 {
        return null_mut();
    }
    let reader = ComObj::inner(this);
    let mut state = reader.state.lock().unwrap_or_else(|e| e.into_inner());
    super::reader::with_samples(reader.stream, |_| None, |file, stream| {
        if state.fixed && state.current == Some((position, stream.dw_edit_count)) {
            return Some(state.dib.as_mut_ptr().cast());
        }
        let pos = (position as u32).checked_sub(stream.dw_start)?;
        if pos >= stream.dw_length {
            return None;
        }
        if state.rle.is_some() {
            let format = super::palette::at(stream, &file.chunks, pos).ok()?;
            let colors = format.get(40..)?;
            let mut decoder = state.rle.take()?;
            let result = decoder
                .frame(stream, &file.chunks, pos)
                .and_then(|pixels| state.decode(pixels, colors, position, stream.dw_edit_count));
            state.rle = Some(decoder);
            return result;
        }
        let unit = stream.dw_sample_size as usize;
        let slot = stream.chunk_slot(u64::from(pos))?;
        let skip = if unit == 0 {
            0
        } else {
            let byte = u64::from(pos) * unit as u64;
            usize::try_from(byte.checked_sub(stream.index.get(slot)?.1)?).ok()?
        };
        let chunk = file.chunks.get(stream.index.get(slot)?.0)?;
        let data = chunk.data.get(skip..)?;
        let frame = if unit == 0 { data } else { data.get(..unit)? };
        if state.input.bi_bit_count <= 8 {
            let format = super::palette::at(stream, &file.chunks, pos).ok()?;
            state.decode(frame, format.get(40..)?, position, stream.dw_edit_count)
        } else {
            state.decode(frame, &[], position, stream.dw_edit_count)
        }
    })
    .flatten()
    .unwrap_or(null_mut())
}

unsafe extern "win64" fn begin(
    this: *mut ComObj<Reader>,
    start: i32,
    _end: i32,
    _rate: i32,
) -> i32 {
    if get(this, start).is_null() {
        return AVIERR_ERROR;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fixed = true;
    AVIERR_OK
}

unsafe extern "win64" fn end(this: *mut ComObj<Reader>) -> i32 {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fixed = false;
    AVIERR_OK
}

unsafe extern "win64" fn set_format(
    this: *mut ComObj<Reader>,
    wanted: *const BitmapInfoHeader,
    bits: *mut c_void,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
) -> i32 {
    if !bits.is_null() || x != 0 || y != 0 || dx != -1 || dy != -1 {
        log::warn!("avifil32!IGetFrame::SetFormat: external bit buffers and cropping are unsupported");
        return AVIERR_UNSUPPORTED;
    }
    let reader = ComObj::inner(this);
    let Some(new) = with_stream(reader.stream, |_, stream| State::select(stream, wanted)) else {
        return AVIERR_BADPARAM;
    };
    let Some(new) = new else {
        log::warn!("avifil32!IGetFrame::SetFormat: requested frame conversion unavailable");
        return AVIERR_UNSUPPORTED;
    };
    *reader.state.lock().unwrap_or_else(|e| e.into_inner()) = new;
    AVIERR_OK
}

pub(super) unsafe fn open(stream: usize, wanted: *const BitmapInfoHeader) -> *mut c_void {
    let Some(state) = super::reader::with_samples(stream, |_| None, |_, source| State::select(source, wanted)).flatten()
    else {
        return null_mut();
    };
    if AVIStreamAddRef(stream) == 0 {
        return null_mut();
    }
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Reader> as *const () as usize,
            com_release::<Reader> as *const () as usize,
            get as *const () as usize,
            begin as *const () as usize,
            end as *const () as usize,
            set_format as *const () as usize,
        ]
    });
    ComObj::new(
        table,
        Reader {
            stream,
            state: Mutex::new(state),
        },
    )
    .cast()
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::kernel32::memory::{GlobalAlloc, GlobalFlags, GlobalFree, GlobalLock, GlobalUnlock};
    use std::ptr::{null, null_mut};

    #[test]
    fn indexed_rows_expand_high_bits_and_nibbles_with_requested_orientation() {
        let table = [17, 34, 51, 0, 170, 187, 204, 0];
        let rows = [
            (1u8, [0xa0, 0, 0, 0x41, 0x40, 0, 0, 0x42]),
            (4, [0x10, 0x10, 0, 0x41, 0x01, 0x00, 0, 0x42]),
            (8, [1, 0, 1, 0x41, 0, 1, 0, 0x42]),
        ];
        unsafe {
            for (depth, pixels) in rows {
                let mut dib = [0u8; 56];
                dib[..4].copy_from_slice(&40u32.to_le_bytes());
                dib[4..8].copy_from_slice(&3i32.to_le_bytes());
                dib[8..12].copy_from_slice(&2i32.to_le_bytes());
                dib[12..16].copy_from_slice(&[1, 0, depth, 0]);
                dib[32..36].copy_from_slice(&2u32.to_le_bytes());
                dib[40..48].copy_from_slice(&table);
                dib[48..].copy_from_slice(&pixels);
                let memory = GlobalAlloc(2, dib.len());
                let ptr = GlobalLock(memory).cast::<u8>();
                std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
                GlobalUnlock(memory);
                let mut stream = 0;
                assert_eq!(AVIMakeStreamFromClipboard(8, memory, &mut stream), S_OK);
                assert!(GlobalFree(memory).is_null());
                let native = AVIStreamGetFrameOpen(stream, null());
                assert!(!native.is_null());
                let raw = AVIStreamGetFrame(native, 0).cast::<u8>();
                assert!(!raw.is_null());
                assert_eq!(std::slice::from_raw_parts(raw.add(40), 16), &dib[40..]);
                assert_eq!(AVIStreamGetFrameClose(native), 0);
                for target in [24, 32] {
                    let mut requested = [0u8; 41];
                    requested[1..5].copy_from_slice(&40u32.to_le_bytes());
                    requested[9..13].copy_from_slice(&(-2i32).to_le_bytes());
                    requested[13..17].copy_from_slice(&[1, 0, target, 0]);
                    let reader = AVIStreamGetFrameOpen(stream, requested.as_ptr().add(1).cast());
                    assert!(!reader.is_null());
                    let raw = AVIStreamGetFrame(reader, 0).cast::<u8>();
                    assert!(!raw.is_null());
                    assert_eq!(
                        raw.add(14).cast::<u16>().read_unaligned(),
                        u16::from(target)
                    );
                    let data = std::slice::from_raw_parts(raw.add(40), 24);
                    for (i, row) in data.chunks_exact(12).enumerate() {
                        for x in 0..3 {
                            let at = x * usize::from(target / 8);
                            let color = 4 * ((i + x) % 2);
                            assert_eq!(&row[at..at + 3], &table[color..color + 3]);
                            if target == 32 {
                                assert_eq!(row[at + 3], 255);
                            }
                        }
                        if target == 24 {
                            assert_eq!(&row[9..], &[0; 3]);
                        }
                    }
                    assert_eq!(AVIStreamGetFrameClose(reader), 0);
                }
                assert_eq!(AVIStreamRelease(stream), 0);
            }
        }
    }

    #[test]
    fn initial_video_format_checks_bounds_and_preserves_movie_origin() {
        let root =
            std::env::temp_dir().join(format!("win32_avi_dimensions_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviBounds", &root);
        let file = open_avi_file(r"V:\AviBounds\frame.avi", OF_CREATE, null()).unwrap();
        let mut fields = [0u8; 140];
        fields[..8].copy_from_slice(b"vidsDIB ");
        fields[20..24].copy_from_slice(&1u32.to_le_bytes());
        fields[24..28].copy_from_slice(&25u32.to_le_bytes());
        fields[52..56].copy_from_slice(&i32::MAX.to_le_bytes());
        fields[56..60].copy_from_slice(&(-2i32).to_le_bytes());
        let mut fmt = [0u8; 40];
        fmt[..4].copy_from_slice(&40u32.to_le_bytes());
        fmt[4..8].copy_from_slice(&3i32.to_le_bytes());
        fmt[8..12].copy_from_slice(&(-5i32).to_le_bytes());
        fmt[12..16].copy_from_slice(&[1, 0, 24, 0]);
        unsafe {
            let mut h = 42;
            assert_eq!(
                AVIFileCreateStreamA(file, &mut h, fields.as_ptr()),
                AVIERR_BADSIZE
            );
            assert_eq!(h, 0);
            fields[52..56].copy_from_slice(&4i32.to_le_bytes());
            assert_eq!(AVIFileCreateStreamA(file, &mut h, fields.as_ptr()), S_OK);
            for (field, value) in [
                (0, 80i32),
                (4, 0),
                (8, i32::MIN),
                (12, 0),
                (12, 0x0001_0001),
            ] {
                let mut bad = fmt;
                bad[field..field + 4].copy_from_slice(&value.to_le_bytes());
                assert_eq!(AVIStreamSetFormat(h, 0, bad.as_ptr(), 40), AVIERR_BADFORMAT);
            }
            let mut large = fmt;
            large[4..8].copy_from_slice(&32767i32.to_le_bytes());
            assert_eq!(AVIStreamSetFormat(h, 0, large.as_ptr(), 40), AVIERR_BADSIZE);
            let mut size = -1;
            assert_eq!(AVIStreamReadFormat(h, 0, null_mut(), &mut size), S_OK);
            assert_eq!(size, 0);
            assert_eq!(AVIStreamSetFormat(h, 0, fmt.as_ptr(), 40), S_OK);
            assert_eq!(AVIStreamInfoA(h, fields.as_mut_ptr(), 140), S_OK);
            assert_eq!(
                [52, 56, 60, 64].map(|i| read_le_i32(&fields, i).unwrap()),
                [4, -2, 7, 3]
            );
            assert_eq!(AVIStreamRelease(h), 0);
            assert_eq!(AVIFileRelease(file), 0);
        }
        let parsed = parse_riff_avi(&std::fs::read(root.join("frame.avi")).unwrap()).unwrap();
        assert_eq!(parsed.streams[0].rc_frame, [4, -2, 7, 3]);
        assert_eq!((parsed.width, parsed.height), (3, 5));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn packed_dib_from_guest_memory_keeps_signed_height_palette_and_row_padding() {
        let mut dib = vec![0u8; 52];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&3i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        dib[12..16].copy_from_slice(&[1, 0, 8, 0]);
        dib[32..36].copy_from_slice(&2u32.to_le_bytes());
        dib[40..48].copy_from_slice(&[0, 0, 0, 0, 255, 0, 0, 0]);
        dib[48..].copy_from_slice(&[1, 0, 1, 0]);
        unsafe {
            let memory = GlobalAlloc(2, dib.len());
            assert!(!memory.is_null());
            let data = GlobalLock(memory).cast::<u8>();
            assert!(!data.is_null());
            std::ptr::copy_nonoverlapping(dib.as_ptr(), data, dib.len());
            let mut h = 0;
            assert_eq!(AVIMakeStreamFromClipboard(8, memory, &mut h), S_OK);
            assert_eq!(GlobalFlags(memory) & 0xff, 1);
            let mut invalid = 123usize;
            assert_eq!(AVIMakeStreamFromClipboard(2, memory, &mut invalid), AVIERR_UNSUPPORTED);
            assert_eq!(invalid, 0);
            data.add(16).cast::<u32>().write_unaligned(1);
            assert_eq!(AVIMakeStreamFromClipboard(8, memory, &mut invalid), AVIERR_UNSUPPORTED);
            data.add(16).cast::<u32>().write_unaligned(0);
            for colors in [0, 3, 257, u32::MAX] {
                data.add(32).cast::<u32>().write_unaligned(colors);
                assert_eq!(
                    AVIMakeStreamFromClipboard(8, memory, &mut invalid),
                    AVIERR_BADFORMAT
                );
                assert_eq!(invalid, 0);
            }
            assert_eq!(GlobalFlags(memory) & 0xff, 1);
            GlobalUnlock(memory);
            assert!(GlobalFree(memory).is_null());

            let mut fields = [0u8; 140];
            assert_eq!(AVIStreamInfoA(h, fields.as_mut_ptr(), 140), S_OK);
            assert_eq!(&fields[..8], b"vidsDIB ");
            assert_eq!(read_le_u32(&fields, 32), Some(1));
            assert_eq!(read_le_i32(&fields, 64), Some(1));
            assert_eq!(AVIStreamSampleToTime(h, 1), -1);
            fields[20..24].copy_from_slice(&1u32.to_le_bytes());
            fields[24..28].copy_from_slice(&25u32.to_le_bytes());
            assert_eq!(EditStreamSetInfoA(h, fields.as_ptr(), 140), S_OK);
            assert_eq!(AVIStreamSampleToTime(h, 1), 40);
            let mut packed = [0; 4];
            assert_eq!(
                AVIStreamRead(h, 0, 1, packed.as_mut_ptr(), 4, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(&packed, &dib[48..]);
            let reader = AVIStreamGetFrameOpen(h, null());
            assert!(!reader.is_null());
            assert_eq!(AVIStreamRelease(h), 1);
            let crop = [0, 0, 1, 0, 2, 1];
            assert_eq!(
                crate::com::com_call_slot_raw(reader, 6, &crop).unwrap() as i32,
                AVIERR_UNSUPPORTED
            );
            let result = AVIStreamGetFrame(reader, 0).cast::<u8>();
            assert!(!result.is_null());
            assert_eq!(result.add(8).cast::<i32>().read_unaligned(), -1);
            assert_eq!(std::slice::from_raw_parts(result.add(40), 12), &dib[40..]);
            assert!(AVIStreamGetFrame(reader, 1).is_null());
            assert_eq!(AVIStreamGetFrameClose(reader), 0);
        }
    }
}
