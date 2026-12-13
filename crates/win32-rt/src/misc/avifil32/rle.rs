// Stream replay and packet semantics informed by Wine 12.0-rc2
// dlls/avifil32/{getframe,icmstream}.c and dlls/msrle32/{msrle32.c,msrle_private.h},
// Copyright 2002-2003 Michael Günnewig, LGPL-2.1-or-later.
//! Indexed Microsoft RLE with inter-frame deltas. The previous picture
//! belongs to an IGetFrame reader. A dropped sample reuses those pixels.
//! <https://learn.microsoft.com/windows/win32/gdi/bitmap-compression>

use super::{
    frame, AviChunk, AviStreamData, AVIERR_BADFORMAT, AVIERR_BADSIZE, AVIERR_MEMORY,
    AVIERR_NOCOMPRESSOR, AVIIF_KEYFRAME,
};
use crate::misc::msvfw32::BitmapInfoHeader;

pub(super) const RLE8: u32 = 1;
pub(super) const RLE4: u32 = 2;

pub(super) fn accepts(kind: u32, depth: u16) -> bool {
    matches!((kind, depth), (RLE8, 8) | (RLE4, 4))
}

struct Layout {
    width: usize,
    height: usize,
    stride: usize,
    colors: usize,
    nibble: bool,
}

impl Layout {
    // Run without an output buffer to validate the first complete picture
    // before allocating the uncompressed bitmap. In particular a tiny delta
    // packet cannot cause a large, uninitialized key frame to be exposed.
    fn packet(&self, mut source: &[u8], mut output: Option<&mut [u8]>, key: bool) -> Option<()> {
        let (mut x, mut y, mut written) = (0usize, 0usize, 0usize);
        loop {
            let [count, value, tail @ ..] = source else {
                return None;
            };
            source = tail;
            let (run, literal) = match (*count, *value) {
                (0, 0) => {
                    if y >= self.height {
                        return None;
                    }
                    x = 0;
                    y += 1;
                    continue;
                }
                (0, 1) => {
                    if key && written != self.width * self.height {
                        return None;
                    }
                    return Some(());
                }
                (0, 2) => {
                    let [dx, dy, tail @ ..] = source else {
                        return None;
                    };
                    source = tail;
                    x += usize::from(*dx);
                    y += usize::from(*dy);
                    if x > self.width || y >= self.height {
                        return None;
                    }
                    continue;
                }
                (0, n) => {
                    let n = usize::from(n);
                    let bytes = if self.nibble { n.div_ceil(2) } else { n };
                    let data = source.get(..bytes)?;
                    source = source.get(bytes + (bytes & 1)..)?;
                    (n, Some(data))
                }
                (n, _) => (usize::from(n), None),
            };
            if y >= self.height || x + run > self.width {
                return None;
            }
            let color = |i: usize| {
                let byte = literal.map_or(*value, |data| data[if self.nibble { i / 2 } else { i }]);
                if !self.nibble {
                    byte
                } else if i & 1 == 0 {
                    byte >> 4
                } else {
                    byte & 15
                }
            };
            // Check the palette even in the allocation-free validation
            // pass. An encoded run references at most two distinct colors.
            let used = if literal.is_none() { run.min(2) } else { run };
            if self.colors < (if self.nibble { 16 } else { 256 })
                && (0..used).any(|i| usize::from(color(i)) >= self.colors)
            {
                return None;
            }
            if let Some(dst) = output.as_deref_mut() {
                let row = dst.get_mut(y * self.stride..(y + 1) * self.stride)?;
                for i in 0..run {
                    let index = color(i);
                    let col = x + i;
                    if !self.nibble {
                        row[col] = index;
                    } else if col & 1 == 0 {
                        row[col / 2] = (row[col / 2] & 0x0f) | (index << 4);
                    } else {
                        row[col / 2] = (row[col / 2] & 0xf0) | index;
                    }
                }
            }
            x += run;
            written += run;
        }
    }
}

/// Both encodings write independent pictures. BI_RLE4 runs alternate two
/// nibbles, including when a run begins on an odd pixel. Absolute mode is
/// padded to a WORD and is only available for groups of three or more.
impl Layout {
    fn compressed(header: &BitmapInfoHeader) -> Option<Self> {
        if header.bi_size != 40
            || header.bi_planes != 1
            || header.bi_width <= 0
            || header.bi_height <= 0
            || !accepts(header.bi_compression, header.bi_bit_count)
        {
            return None;
        }
        let width = header.bi_width as usize;
        let height = header.bi_height as usize;
        let stride = (width * usize::from(header.bi_bit_count)).div_ceil(32) * 4;
        if stride.checked_mul(height)? > i32::MAX as usize {
            return None;
        }
        Some(Self {
            width,
            height,
            stride,
            colors: frame::indexed_colors(header.bi_bit_count, header.bi_clr_used)?,
            nibble: header.bi_bit_count == 4,
        })
    }

    fn max_bytes(&self) -> Option<u32> {
        // At worst the encoder uses one run per pixel, one EOL per row
        // and one end-of-bitmap marker for the whole picture.
        let bytes = (2 * self.width + 2)
            .checked_mul(self.height)?
            .checked_add(2)?;
        (bytes <= i32::MAX as usize).then_some(bytes as u32)
    }

    fn index(&self, row: &[u8], x: usize) -> u8 {
        if !self.nibble {
            row[x]
        } else if x & 1 == 0 {
            row[x / 2] >> 4
        } else {
            row[x / 2] & 15
        }
    }

    fn pair(&self, row: &[u8], x: usize, count: usize) -> u8 {
        let first = self.index(row, x);
        if !self.nibble {
            return first;
        }
        let second = if count < 2 { 0 } else { self.index(row, x + 1) };
        (first << 4) | second
    }

    fn run(&self, row: &[u8], x: usize) -> usize {
        let period = if self.nibble { 2 } else { 1 };
        let end = self.width.min(x + 255);
        let mut next = (x + period).min(end);
        while next < end && self.index(row, next) == self.index(row, next - period) {
            next += 1;
        }
        next - x
    }

    fn encode(&self, data: &[u8]) -> Result<Vec<u8>, i32> {
        self.max_bytes().ok_or(AVIERR_BADSIZE)?;
        if data.len() != self.stride * self.height {
            return Err(AVIERR_BADSIZE);
        }
        let mut out = Vec::new();
        for row in data.chunks_exact(self.stride) {
            if (0..self.width).any(|x| usize::from(self.index(row, x)) >= self.colors) {
                return Err(AVIERR_BADFORMAT);
            }
            out.try_reserve(self.width * 2 + 4)
                .map_err(|_| AVIERR_MEMORY)?;
            let mut x = 0;
            while x < self.width {
                let run = self.run(row, x);
                if run < 3 {
                    let mut end = x + run;
                    let limit = self.width.min(x + 255);
                    while end < limit && self.run(row, end) < 3 {
                        end += 1;
                    }
                    let count = end - x;
                    if count >= 3 {
                        out.extend_from_slice(&[0, count as u8]);
                        if self.nibble {
                            for i in (x..end).step_by(2) {
                                out.push(self.pair(row, i, end - i));
                            }
                        } else {
                            out.extend_from_slice(&row[x..end]);
                        }
                        if out.len() & 1 != 0 {
                            out.push(0);
                        }
                        x = end;
                        continue;
                    }
                }
                out.extend_from_slice(&[run as u8, self.pair(row, x, run)]);
                x += run;
            }
            out.extend_from_slice(&[0, 0]);
        }
        // The end marker can replace the last EOL. Avoid producing an
        // ambiguous packet for readers that infer BI_RGB from byte length.
        if out.len() != data.len() {
            out.truncate(out.len() - 2);
        }
        out.extend_from_slice(&[0, 1]);
        Ok(out)
    }
}

fn bitmap(format: &[u8]) -> Result<BitmapInfoHeader, i32> {
    let header = format.get(..40).ok_or(AVIERR_BADFORMAT)?;
    Ok(unsafe { header.as_ptr().cast::<BitmapInfoHeader>().read_unaligned() })
}

pub(super) fn is_handler(fcc: u32) -> bool {
    fcc.to_le_bytes().eq_ignore_ascii_case(b"mrle")
}

/// Derive the destination strf from the caller's BI_RGB input. Only indexed
/// bitmaps with an exact color table and bottom-up scanlines are supported.
pub(super) fn configure(format: &mut [u8]) -> Result<(), i32> {
    frame::dimensions(format)?;
    let mut header = bitmap(format)?;
    if header.bi_compression != 0
        || !matches!(header.bi_bit_count, 4 | 8)
        || header.bi_height <= 0
        || header.bi_size != 40
    {
        log::warn!("avifil32!MRLE: requires bottom-up 4-bit or 8-bit indexed RGB");
        return Err(AVIERR_NOCOMPRESSOR);
    }
    header.bi_compression = if header.bi_bit_count == 4 { RLE4 } else { RLE8 };
    let layout = Layout::compressed(&header).ok_or(AVIERR_BADSIZE)?;
    if format.len() != 40 + 4 * layout.colors
        || (header.bi_size_image != 0
            && header.bi_size_image as usize != layout.stride * layout.height)
    {
        return Err(AVIERR_BADFORMAT);
    }
    header.bi_size_image = layout.max_bytes().ok_or(AVIERR_BADSIZE)?;
    header.bi_clr_used = layout.colors as u32;
    header.bi_clr_important = 0;
    unsafe {
        format
            .as_mut_ptr()
            .cast::<BitmapInfoHeader>()
            .write_unaligned(header)
    };
    Ok(())
}

pub(super) fn validate_dib(header: &BitmapInfoHeader, data: &[u8]) -> Result<(), i32> {
    let layout = Layout::compressed(header).ok_or(AVIERR_BADFORMAT)?;
    layout.packet(data, None, true).ok_or(AVIERR_BADFORMAT)
}

pub(super) fn check_size(format: &[u8], bytes: usize) -> Result<(), i32> {
    let layout = Layout::compressed(&bitmap(format)?).ok_or(AVIERR_BADFORMAT)?;
    if bytes != layout.stride * layout.height {
        return Err(AVIERR_BADSIZE);
    }
    Ok(())
}

pub(super) fn encode(format: &[u8], data: &[u8]) -> Result<Vec<u8>, i32> {
    let layout = Layout::compressed(&bitmap(format)?).ok_or(AVIERR_BADFORMAT)?;
    if format.len() != 40 + 4 * layout.colors {
        return Err(AVIERR_BADFORMAT);
    }
    layout.encode(data)
}

pub(super) struct Decoder {
    layout: Layout,
    pixels: Vec<u8>,
    current: Option<(usize, u32)>,
}

impl Decoder {
    pub(super) fn new(input: &BitmapInfoHeader) -> Option<Self> {
        Some(Self {
            layout: Layout::compressed(input)?,
            pixels: Vec::new(),
            current: None,
        })
    }

    pub(super) fn frame(
        &mut self,
        stream: &AviStreamData,
        chunks: &[AviChunk],
        position: u32,
    ) -> Option<&[u8]> {
        let pos = position as usize;
        let samples = stream.index.get(..=pos)?;
        let chunk = |i: usize| chunks.get(samples[i].0);
        let revision = stream.dw_edit_count;
        let resume = self
            .current
            .filter(|&(at, generation)| generation == revision && at <= pos);
        if resume == Some((pos, revision)) {
            return Some(&self.pixels);
        }
        let mut first = resume.map_or(0, |(at, _)| at + 1);
        let mut key = resume.is_none();
        // On a backward seek restart at the closest indexed key. With no
        // index only the beginning of the stream is a possible baseline.
        for i in (first..=pos).rev() {
            let block = chunk(i)?;
            if block.flags & AVIIF_KEYFRAME != 0 && !block.data.is_empty() {
                first = i;
                key = true;
                break;
            }
        }
        // A malformed delta must invalidate its partially updated pixels.
        self.current = None;
        if key {
            self.layout.packet(&chunk(first)?.data, None, true)?;
            let bytes = self.layout.stride * self.layout.height;
            self.pixels.clear();
            self.pixels.try_reserve_exact(bytes).ok()?;
            self.pixels.resize(bytes, 0);
        }
        for i in first..=pos {
            let data = &chunk(i)?.data;
            if !data.is_empty() {
                self.layout
                    .packet(data, Some(&mut self.pixels), key && i == first)?;
            }
        }
        self.current = Some((pos, revision));
        Some(&self.pixels)
    }
}

/// A cut or a paste can break the dependency on the preceding picture.
/// Materialize exactly the first retained delta as a key. Subsequent packets
/// keep referring to the same pixels and can still share the original bytes.
pub(super) fn key_frame(
    stream: &AviStreamData,
    chunks: &[AviChunk],
    sample: u32,
) -> Result<AviChunk, i32> {
    let input = bitmap(&stream.format)?;
    let mut reader = Decoder::new(&input).ok_or(AVIERR_BADFORMAT)?;
    let image = reader
        .frame(stream, chunks, sample)
        .ok_or(AVIERR_BADFORMAT)?;
    let packet = encode(&stream.format, image)?;
    Ok(AviChunk {
        stream_idx: 0,
        suffix: Some(*b"dc"),
        payload_offset: None,
        flags: AVIIF_KEYFRAME,
        data: std::sync::Arc::new(packet),
    })
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use std::ptr::null;

    fn format(depth: u8) -> Vec<u8> {
        let mut format = vec![0u8; 56];
        format[0..4].copy_from_slice(&40u32.to_le_bytes());
        format[4..8].copy_from_slice(&5i32.to_le_bytes());
        format[8..12].copy_from_slice(&2i32.to_le_bytes());
        format[12..16].copy_from_slice(&[1, 0, depth, 0]);
        format[16..20].copy_from_slice(&(if depth == 4 { RLE4 } else { RLE8 }).to_le_bytes());
        format[32..36].copy_from_slice(&4u32.to_le_bytes());
        for i in 0..4u8 {
            let at = 40 + usize::from(i) * 4;
            format[at..at + 4].copy_from_slice(&[i, 10 + i, 20 + i, 0]);
        }
        format
    }

    fn samples(depth: u8) -> Vec<AviChunk> {
        let packet = |key: bool, data: &[u8]| AviChunk {
            stream_idx: 0,
            suffix: Some(*b"dc"),
            payload_offset: None,
            flags: if key { AVIIF_KEYFRAME } else { 0 },
            data: Arc::new(data.to_vec()),
        };
        let base: &[u8] = if depth == 4 {
            &[0, 5, 0x01, 0x23, 0x10, 0, 0, 0, 5, 0x22, 0, 1]
        } else {
            &[0, 5, 0, 1, 2, 3, 1, 0, 0, 0, 5, 2, 0, 1]
        };
        let delta: &[u8] = if depth == 4 {
            &[0, 2, 1, 0, 3, 0x33, 0, 2, 0, 1, 1, 0x11, 0, 1]
        } else {
            &[0, 2, 1, 0, 3, 3, 0, 2, 0, 1, 1, 1, 0, 1]
        };
        vec![
            packet(true, base),
            packet(false, delta),
            packet(false, &[]),
            packet(false, &[1, 0, 0, 2, 0xff, 8, 0, 1]),
            packet(true, base),
        ]
    }

    #[test]
    fn rle4_and_rle8_avi_replay_seek_drop_and_recover_at_the_next_key() {
        let root = std::env::temp_dir().join(format!("win32_avi_mrle_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviRle", &root);
        let name = r"V:\AviRle\indexed.avi";
        for depth in [4, 8] {
            let stream = AviStreamData {
                fcc_handler: u32::from_le_bytes(*b"mrle"),
                format: format(depth),
                width: 5,
                height: 2,
                dw_length: 5,
                dw_suggested_buffer_size: 16,
                ..Default::default()
            };
            let blocks = samples(depth);
            let bytes = serialize_riff_avi(&[stream], &blocks, &Default::default(), 0).unwrap();
            std::fs::write(root.join("indexed.avi"), bytes).unwrap();
            let file = open_avi_file(name, OF_PARSE, null()).unwrap();
            unsafe {
                let mut h = 0;
                assert_eq!(AVIFileGetStream(file, &mut h, FCC_VIDS, 0), S_OK);
                assert_eq!(AVIFileRelease(file), 0);
                let mut request = [0u8; 40];
                request[..4].copy_from_slice(&40u32.to_le_bytes());
                request[8..12].copy_from_slice(&(-2i32).to_le_bytes());
                request[12..16].copy_from_slice(&[1, 0, 24, 0]);
                let reader = AVIStreamGetFrameOpen(h, request.as_ptr().cast());
                assert!(!reader.is_null());
                let native = AVIStreamGetFrameOpen(h, null());
                assert!(!native.is_null());
                assert_eq!(AVIStreamRelease(h), 2);
                let base = [2, 2, 2, 2, 2, 0, 1, 2, 3, 1];
                let changed = [2, 2, 2, 2, 1, 0, 3, 3, 3, 1];
                for sample in [2, 0, 1, 3, 1, 2, 4, 3, 0] {
                    let dib = AVIStreamGetFrame(reader, sample).cast::<u8>();
                    if sample == 3 {
                        assert!(dib.is_null());
                        continue;
                    }
                    assert!(!dib.is_null());
                    assert_eq!(dib.add(16).cast::<u32>().read_unaligned(), 0);
                    let data = std::slice::from_raw_parts(dib.add(40), 32);
                    let expected = if sample == 0 || sample == 4 {
                        base
                    } else {
                        changed
                    };
                    for (i, &color) in expected.iter().enumerate() {
                        let at = (i / 5) * 16 + (i % 5) * 3;
                        assert_eq!(&data[at..at + 3], &[color, 10 + color, 20 + color]);
                    }
                    assert_eq!((data[15], data[31]), (0, 0));
                }
                let dib = AVIStreamGetFrame(native, 1).cast::<u8>();
                assert!(!dib.is_null());
                let indices: &[u8] = if depth == 4 {
                    &[0x03, 0x33, 0x10, 0, 0x22, 0x22, 0x10, 0]
                } else {
                    &[0, 3, 3, 3, 1, 0, 0, 0, 2, 2, 2, 2, 1, 0, 0, 0]
                };
                assert_eq!(
                    std::slice::from_raw_parts(dib.add(56), indices.len()),
                    indices
                );
                assert_eq!(AVIStreamGetFrameClose(reader), 0);
                assert_eq!(AVIStreamGetFrameClose(native), 0);
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rle8_equal_length_delta_still_carries_commands() {
        let layout = Layout {
            width: 5,
            height: 2,
            stride: 8,
            colors: 4,
            nibble: false,
        };
        let mut image = [0u8; 16];
        let blocks = samples(8);
        layout
            .packet(&blocks[0].data, Some(&mut image), true)
            .unwrap();
        // Encoded length can coincide with the packed BI_RGB picture size.
        let delta = [0, 2, 1, 0, 3, 3, 0, 0, 0, 2, 4, 0, 1, 1, 0, 1];
        assert_eq!(delta.len(), image.len());
        layout.packet(&delta, Some(&mut image), false).unwrap();
        assert_eq!(image, [0, 3, 3, 3, 1, 0, 0, 0, 2, 2, 2, 2, 1, 0, 0, 0]);
    }

    #[test]
    fn encoder_handles_short_rows_255_pixel_boundaries_and_dirty_padding() {
        for nibble in [false, true] {
            for width in [
                1usize, 2, 3, 4, 5, 7, 11, 254, 255, 256, 257, 510, 511, 512, 765,
            ] {
                let stride = (width * if nibble { 4 } else { 8 }).div_ceil(32) * 4;
                let layout = Layout {
                    width,
                    height: 4,
                    stride,
                    colors: 4,
                    nibble,
                };
                let mut input = vec![0u8; 4 * stride];
                for (y, row) in input.chunks_mut(stride).enumerate() {
                    for x in 0..width {
                        let index = match y {
                            0 => 3,
                            1 => (x & 1) as u8,
                            2 => (x % 4) as u8,
                            _ => ((x * 193 + x / 17) % 4) as u8,
                        };
                        if nibble {
                            row[x / 2] |= index << (4 - 4 * (x % 2));
                        } else {
                            row[x] = index;
                        }
                    }
                }
                let expected = input.clone();
                for row in input.chunks_mut(stride) {
                    if nibble && width % 2 != 0 {
                        row[width / 2] |= 0x0f;
                    }
                    let bytes = if nibble { width.div_ceil(2) } else { width };
                    row[bytes..].fill(0xff);
                }
                let encoded = layout.encode(&input).unwrap();
                assert_ne!(encoded.len(), input.len());
                assert!(encoded.len() <= layout.max_bytes().unwrap() as usize);
                let mut decoded = vec![0; input.len()];
                layout.packet(&encoded, Some(&mut decoded), true).unwrap();
                assert_eq!(decoded, expected);
                assert_eq!(layout.encode(&input[1..]), Err(AVIERR_BADSIZE));
                input[0] = 0xff;
                assert_eq!(layout.encode(&input), Err(AVIERR_BADFORMAT));
            }
        }
    }

    #[test]
    fn mrle_writer_and_vector_save_agree_on_frames_and_palette_changes() {
        let root = std::env::temp_dir().join(format!("win32_avi_encode_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviEncode", &root);
        let out = b"V:\\AviEncode\\result.avi\0";
        for depth in [4, 8] {
            let mut dib = format(depth);
            dib[16..20].fill(0);
            let input: &[u8] = if depth == 4 {
                &[0x01, 0x23, 0x10, 0, 0x22, 0x22, 0x20, 0]
            } else {
                &[0, 1, 2, 3, 1, 0, 0, 0, 2, 2, 2, 2, 2, 0, 0, 0]
            };
            let file = open_avi_file(r"V:\AviEncode\source.avi", OF_CREATE, null()).unwrap();
            let mut fields = [0; 140];
            fields[..8].copy_from_slice(b"vidsDIB ");
            fields[20] = 1;
            fields[24] = 25;
            let mut options = [0u8; 57];
            options[1..9].copy_from_slice(b"vidsMRLE");
            options[13..17].fill(0xff);
            let (mut storage, mut raw, mut encoder) = (0, 0, 0);
            unsafe {
                assert_eq!(AVIFileCreateStreamA(file, &mut raw, fields.as_ptr()), S_OK);
                if depth == 8 {
                    fields[4..8].copy_from_slice(b"MRLE");
                }
                assert_eq!(
                    AVIFileCreateStreamA(file, &mut storage, fields.as_ptr()),
                    S_OK
                );
                options[21] = 2; // AVICOMPRESSF_DATARATE
                let opts = options.as_ptr().add(1);
                assert_eq!(
                    AVIMakeCompressedStream(&mut encoder, storage, opts, null()),
                    AVIERR_NOCOMPRESSOR
                );
                assert_eq!(encoder, 0);
                options[21] = 4; // AVICOMPRESSF_KEYFRAMES
                options[9] = 1;
                let opts = options.as_ptr().add(1);
                assert_eq!(
                    AVIMakeCompressedStream(&mut encoder, storage, opts, null()),
                    S_OK
                );
                assert_ne!(encoder, storage);
                assert_eq!(AVIStreamRelease(storage), 1);
                let mut info = [0; 205];
                assert_eq!(AVIStreamInfoW(encoder, info.as_mut_ptr().add(1), 204), S_OK);
                assert_eq!(&info[5..9], b"MRLE");
                assert_eq!(read_le_u32(&info, 45), Some(8500));
                let mut bad = dib.clone();
                bad[8..12].copy_from_slice(&(-2i32).to_le_bytes());
                assert_eq!(
                    AVIStreamSetFormat(encoder, 0, bad.as_ptr(), 56),
                    AVIERR_NOCOMPRESSOR
                );
                let (mut samples, mut bytes) = (77, 88);
                let mut write = |h, n| {
                    let result =
                        AVIStreamWrite(h, -1, 1, input.as_ptr(), n, 0, &mut samples, &mut bytes);
                    (result, samples, bytes)
                };
                for h in [encoder, raw] {
                    assert_eq!(AVIStreamSetFormat(h, 0, dib.as_ptr(), 56), S_OK);
                }
                assert_eq!(
                    write(encoder, input.len() as i32 - 1),
                    (AVIERR_BADSIZE, 0, 0)
                );
                assert_eq!(AVIStreamLength(encoder), 0);
                let mut encoded = format(depth);
                let packet = rle::encode(&encoded, input).unwrap();
                for frame in 0..2 {
                    if frame == 1 {
                        dib[44..47].copy_from_slice(&[51, 52, 53]);
                        for h in [encoder, raw] {
                            assert_eq!(AVIStreamSetFormat(h, 1, dib.as_ptr(), 56), S_OK);
                        }
                    }
                    assert_eq!(
                        write(encoder, input.len() as i32),
                        (S_OK, 1, packet.len() as i32)
                    );
                    assert_eq!(
                        write(raw, input.len() as i32),
                        (S_OK, 1, input.len() as i32)
                    );
                    let reader = AVIStreamGetFrameOpen(encoder, null());
                    assert!(!reader.is_null());
                    let picture = AVIStreamGetFrame(reader, frame).cast::<u8>();
                    assert!(!picture.is_null());
                    assert_eq!(std::slice::from_raw_parts(picture.add(40), 16), &dib[40..]);
                    assert_eq!(
                        std::slice::from_raw_parts(picture.add(56), input.len()),
                        input
                    );
                    assert_eq!(AVIStreamGetFrameClose(reader), S_OK);
                }
                let mut duplicate = 7;
                assert_eq!(
                    AVIMakeCompressedStream(&mut duplicate, raw, opts, null()),
                    AVIERR_NOCOMPRESSOR
                );
                assert_eq!(duplicate, 0);
                assert_eq!(AVISaveVA(out.as_ptr(), null(), 0, 1, &raw, &opts), S_OK);
                let mut size = encoded.len() as i32;
                assert_eq!(
                    AVIStreamReadFormat(raw, 1, encoded.as_mut_ptr(), &mut size),
                    S_OK
                );
                assert_eq!(encoded, dib);
                let result = std::fs::read(root.join("result.avi")).unwrap();
                assert_eq!(
                    AVIStreamWriteData(raw, u32::from_le_bytes(*b"strd"), b"old!".as_ptr(), 4),
                    S_OK
                );
                assert_eq!(
                    AVISaveVA(out.as_ptr(), null(), 0, 1, &raw, &opts),
                    AVIERR_NOCOMPRESSOR
                );
                assert_eq!(std::fs::read(root.join("result.avi")).unwrap(), result);
                let mut request = [0u8; 56];
                request[..8].copy_from_slice(b"vidsDIB ");
                assert_eq!(
                    AVISaveVA(out.as_ptr(), null(), 0, 1, &encoder, &request.as_ptr()),
                    S_OK
                );
                let expanded = std::fs::read(root.join("result.avi")).unwrap();
                let movie = parse_riff_avi(&expanded).unwrap();
                assert_eq!(movie.streams[0].fcc_handler, FCC_DIB);
                assert_eq!(read_le_u32(&movie.streams[0].format, 16), Some(0));
                assert_eq!(movie.streams[0].byte_length, 2 * input.len() as u64);
                assert_eq!(movie.chunks.len(), 3);
                assert!(movie.chunks[1].palette());
                for slot in [0, 2] {
                    let block = &movie.chunks[slot];
                    assert_eq!(block.data.as_slice(), input);
                    assert_eq!(block.flags, AVIIF_KEYFRAME);
                    assert_eq!(block.suffix, Some(*b"db"));
                }
                assert_eq!(AVIStreamRelease(encoder), 0);
                assert_eq!(AVIStreamRelease(raw), 0);
                assert_eq!(AVIFileRelease(file), 0);
                let source =
                    parse_riff_avi(&std::fs::read(root.join("source.avi")).unwrap()).unwrap();
                let saved = parse_riff_avi(&result).unwrap();
                assert_eq!(source.streams[1].format, saved.streams[0].format);
                assert_eq!(saved.streams[0].fcc_handler.to_le_bytes(), *b"MRLE");
                assert_eq!(
                    saved.streams[0].dw_suggested_buffer_size,
                    packet.len() as u32
                );
                assert_eq!(saved.streams[0].dw_length, 2);
                assert_eq!(saved.chunks.len(), 3);
                assert!(saved.chunks[1].palette());
                let stored: Vec<_> = source.chunks.iter().filter(|c| c.stream_idx == 1).collect();
                assert_eq!(stored.len(), 3);
                for (a, b) in stored.into_iter().zip(saved.chunks.iter()) {
                    assert_eq!((a.flags, a.suffix, &a.data), (b.flags, b.suffix, &b.data));
                    if !a.palette() {
                        assert_eq!((a.flags, a.suffix), (AVIIF_KEYFRAME, Some(*b"dc")));
                        assert_eq!(a.data.as_slice(), packet);
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn delta_splices_rebuild_the_boundary_key_without_mutating_the_source() {
        for depth in [4, 8] {
            let mut stream = AviStreamData {
                fcc_handler: u32::from_le_bytes(*b"mrle"),
                format: format(depth),
                width: 5,
                height: 2,
                dw_length: 5,
                ..Default::default()
            };
            let chunks = samples(depth);
            for (i, block) in chunks.iter().enumerate() {
                stream.index.push((i, stream.byte_length));
                stream.byte_length += block.data.len() as u64;
            }
            let source = insert_stream(
                Arc::new(Mutex::new(AviFileState {
                    backing: None,
                    writable: false,
                    dirty: false,
                    flags: 0,
                    streams: vec![stream],
                    chunks,
                    storage: edit::Storage::Editable(Vec::new()),
                    layout: Default::default(),
                })),
                0,
            );
            unsafe {
                let mut copy = 0;
                let (mut first, mut count) = (1, 2);
                assert_eq!(
                    EditStreamCopy(source, &mut first, &mut count, &mut copy),
                    S_OK
                );
                assert_eq!(AVIStreamFindSample(source, 1, 0x11), 4);
                assert_eq!(AVIStreamFindSample(copy, 0, 0x11), 0);
                let picture = |handle, at| {
                    let reader = AVIStreamGetFrameOpen(handle, null());
                    assert!(!reader.is_null());
                    let dib = AVIStreamGetFrame(reader, at).cast::<u8>();
                    assert!(!dib.is_null());
                    let bytes = dib.add(20).cast::<u32>().read_unaligned() as usize;
                    let image = std::slice::from_raw_parts(dib.add(56), bytes).to_vec();
                    assert_eq!(AVIStreamGetFrameClose(reader), S_OK);
                    image
                };
                let key = picture(source, 0);
                let delta = picture(source, 1);
                assert_ne!(key, delta);
                assert_eq!(picture(copy, 0), delta);
                assert_eq!(picture(copy, 1), delta);
                // Insert a different picture before a dropped packet. The
                // latter must still represent the preceding original delta.
                first = 1;
                assert_eq!(
                    EditStreamPaste(copy, &mut first, &mut count, source, 0, 1),
                    S_OK
                );
                assert_eq!(picture(copy, 1), key);
                assert_eq!(picture(copy, 2), delta);
                assert_eq!(AVIStreamFindSample(copy, 2, 0x11), 2);
                assert_eq!(AVIStreamRelease(copy), 0);
                first = 0;
                count = 1;
                assert_eq!(
                    EditStreamCut(source, &mut first, &mut count, std::ptr::null_mut()),
                    S_OK
                );
                assert_eq!(AVIStreamLength(source), 4);
                assert_eq!(picture(source, 0), delta);
                // A malformed dependent sample cannot be turned into a key.
                // Both failed operations preserve the original edit list.
                first = 2;
                let mut bad = 99;
                assert_eq!(
                    EditStreamCopy(source, &mut first, &mut count, &mut bad),
                    AVIERR_BADFORMAT
                );
                assert_eq!(bad, 0);
                first = 1;
                assert_eq!(
                    EditStreamCut(source, &mut first, &mut count, &mut bad),
                    AVIERR_BADFORMAT
                );
                assert_eq!(bad, 0);
                assert_eq!(AVIStreamLength(source), 4);
                assert_eq!(picture(source, 1), delta);
                assert_eq!(picture(source, 3), key);
                assert_eq!(AVIStreamRelease(source), 0);
            }
        }
    }

    #[test]
    fn compressed_dib_hglobal_owns_its_packet_and_rejects_deltas_without_a_base() {
        use crate::kernel32::memory::{
            GlobalAlloc, GlobalFlags, GlobalFree, GlobalLock, GlobalUnlock,
        };
        unsafe {
            for depth in [4, 8] {
                let blocks = samples(depth);
                let make = |data: &[u8], image_size: u32, out: &mut usize| {
                    let mut packed = format(depth);
                    packed[20..24].copy_from_slice(&image_size.to_le_bytes());
                    packed.extend_from_slice(data);
                    let memory = GlobalAlloc(2, packed.len());
                    assert!(!memory.is_null());
                    let ptr = GlobalLock(memory).cast::<u8>();
                    std::ptr::copy_nonoverlapping(packed.as_ptr(), ptr, packed.len());
                    GlobalUnlock(memory);
                    let result = AVIMakeStreamFromClipboard(8, memory, out);
                    assert_eq!(GlobalFlags(memory) & 0xff, 0);
                    assert!(GlobalFree(memory).is_null());
                    result
                };
                let mut h = 7;
                for invalid in [&blocks[1].data[..], &[5, 0xff, 0, 0, 5, 0, 0, 1][..]] {
                    assert_eq!(
                        make(invalid, invalid.len() as u32, &mut h),
                        AVIERR_BADFORMAT
                    );
                    assert_eq!(h, 0);
                }
                let packet = &blocks[0].data;
                assert_eq!(make(packet, 0, &mut h), AVIERR_BADFORMAT);
                assert_eq!(
                    make(packet, packet.len() as u32 + 128, &mut h),
                    AVIERR_BADFORMAT
                );
                assert_eq!(make(packet, packet.len() as u32, &mut h), S_OK);
                assert_eq!(AVIStreamLength(h), 1);
                let mut dst = [0; 16];
                let (mut bytes, mut samples) = (0, 0);
                assert_eq!(
                    AVIStreamRead(h, 0, 1, dst.as_mut_ptr(), 16, &mut bytes, &mut samples),
                    S_OK
                );
                assert_eq!((bytes, samples), (packet.len() as i32, 1));
                assert_eq!(&dst[..packet.len()], packet.as_slice());
                let reader = AVIStreamGetFrameOpen(h, null());
                assert!(!reader.is_null());
                assert_eq!(AVIStreamRelease(h), 1);
                let dib = AVIStreamGetFrame(reader, 0).cast::<u8>();
                assert!(!dib.is_null());
                assert_eq!(dib.add(16).cast::<u32>().read_unaligned(), 0);
                let first: &[u8] = if depth == 4 {
                    &[0x01, 0x23, 0x10, 0]
                } else {
                    &[0, 1, 2, 3, 1, 0, 0, 0]
                };
                assert_eq!(std::slice::from_raw_parts(dib.add(56), first.len()), first);
                assert_eq!(AVIStreamGetFrameClose(reader), 0);
            }
        }
    }

    #[test]
    fn invalid_rle_packets_cannot_cross_rows_or_use_missing_palette_entries() {
        let mut layout = Layout {
            width: 5,
            height: 1,
            stride: 8,
            colors: 4,
            nibble: false,
        };
        let mut dest = [0u8; 10];
        for invalid in [
            &[0, 5, 0, 1, 2, 3, 1, 0, 1][..], // missing literal pad
            &[6, 1, 0, 1],                    // run across a scanline
            &[0, 0, 1, 0, 0, 1],              // past the final scanline
            &[0, 2, 1],                       // partial delta
            &[0, 2, 0, 1, 0, 1],              // outside the destination
            &[5, 1],                          // missing end marker
            &[5, 4, 0, 1],                    // absent palette entry
            &[0, 2, 1, 0, 4, 1, 0, 1],        // no baseline for skipped pixels
        ] {
            assert!(layout
                .packet(invalid, Some(&mut dest[1..9]), true)
                .is_none());
        }
        assert_eq!((dest[0], dest[9]), (0, 0));
        dest.fill(0);
        layout.nibble = true;
        layout.stride = 4;
        assert!(layout
            .packet(&[0, 5, 0x01, 0x23, 0x10, 0, 1], None, true)
            .is_none());
        assert!(layout
            .packet(&[5, 0x01, 0, 1], Some(&mut dest), true)
            .is_some());
        assert_eq!(&dest[..3], &[0x01, 0x01, 0x00]);
    }
}
