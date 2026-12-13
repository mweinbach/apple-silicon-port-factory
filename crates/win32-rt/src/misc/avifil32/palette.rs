// Adapted from Wine 12.0-rc2 dlls/avifil32/avifile.c and include/vfw.h.
// Copyright 2002-2003 Michael Günnewig, LGPL-2.1-or-later.
//! Indexed DIB palette changes. The RIFF xxpc chunk is not a video sample.
//! AVIPALCHANGE uses PALETTEENTRY (RGB), BITMAPINFO uses RGBQUAD (BGR).

use super::*;
use std::borrow::Cow;
use std::ops::Range;

pub(super) const NO_TIME: u32 = 0x100;

#[derive(Clone, Copy, Debug)]
pub(super) struct Change {
    // Relative index of the first frame using these colors.
    pub sample: u32,
    pub slot: usize,
}

impl<T> AviChunk<T> {
    pub(super) fn palette(&self) -> bool {
        self.suffix == Some(*b"pc")
    }
}

fn colors(format: &[u8]) -> Option<usize> {
    let kind = read_le_u32(format, 16)?;
    if read_le_u32(format, 0)? != 40
        || read_le_u16(format, 12)? != 1
        || (kind != 0 && !rle::accepts(kind, read_le_u16(format, 14)?))
    {
        return None;
    }
    let n = frame::indexed_colors(read_le_u16(format, 14)?, read_le_u32(format, 32)?)?;
    (format.len() == 40 + n * 4).then_some(n)
}

pub(super) fn compatible(a: &[u8], b: &[u8]) -> bool {
    colors(a).is_some() && a.len() == b.len() && a[..40] == b[..40]
}

// bNumEntries == 0 encodes the full set of 256 entries.
pub(super) fn span(data: &[u8]) -> Option<Range<usize>> {
    let first = usize::from(*data.first()?);
    let count = match *data.get(1)? {
        0 => 256,
        n => usize::from(n),
    };
    (first + count <= 256 && data.len() == 4 + count * 4 && data[2..4] == [0, 0])
        .then_some(first..first + count)
}

pub(super) fn index(
    stream: &mut AviStreamData,
    slot: usize,
    payload: &[u8],
) -> Result<(), HRESULT> {
    if stream.fcc_type != FCC_VIDS || stream.dw_sample_size != 0 {
        return Err(AVIERR_UNSUPPORTED);
    }
    let count = colors(&stream.format).ok_or(AVIERR_UNSUPPORTED)?;
    if span(payload).ok_or(AVIERR_BADFORMAT)?.end > count {
        return Err(AVIERR_BADFORMAT);
    }
    let sample = u32::try_from(stream.index.len()).map_err(|_| AVIERR_BADSIZE)?;
    stream.changes.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
    stream.changes.push(Change { sample, slot });
    stream.dw_flags |= AVISTREAMINFO_FORMATCHANGES;
    Ok(())
}

// AVIPALCHANGE uses PALETTEENTRY (RGB), BITMAPINFO uses RGBQUAD (BGR).
fn put_color(format: &mut [u8], color: usize, entry: &[u8]) -> Result<(), HRESULT> {
    let offset = 40 + color * 4;
    format
        .get_mut(offset..offset + 3)
        .ok_or(AVIERR_BADFORMAT)?
        .copy_from_slice(&[entry[2], entry[1], entry[0]]);
    Ok(())
}

pub(super) fn apply(format: &mut [u8], payload: &[u8]) -> Result<(), HRESULT> {
    for (color, entry) in span(payload)
        .ok_or(AVIERR_BADFORMAT)?
        .zip(payload[4..].chunks_exact(4))
    {
        put_color(format, color, entry)?;
    }
    Ok(())
}

// Reconstruct only the most recent update of each color, with no persistent
// per-frame copy of BITMAPINFO. Backward seeks always restart from strf.
pub(super) fn at<'a>(
    stream: &'a AviStreamData,
    chunks: &[AviChunk],
    sample: u32,
) -> Result<Cow<'a, [u8]>, HRESULT> {
    let mut format = Cow::Borrowed(stream.format.as_slice());
    let n = stream.changes.partition_point(|c| c.sample <= sample);
    if n == 0 {
        if sample > 0
            && stream.dw_flags & AVISTREAMINFO_FORMATCHANGES != 0
            && stream.changes.is_empty()
        {
            return Err(AVIERR_UNSUPPORTED);
        }
        return Ok(format);
    }
    let mut remaining = colors(&format).ok_or(AVIERR_BADFORMAT)?;
    let mut applied = [false; 256];
    for change in stream.changes[..n].iter().rev() {
        let data = &chunks.get(change.slot).ok_or(AVIERR_FILEREAD)?.data;
        for (color, entry) in span(data)
            .ok_or(AVIERR_BADFORMAT)?
            .zip(data[4..].chunks_exact(4))
        {
            if applied[color] {
                continue;
            }
            put_color(format.to_mut(), color, entry)?;
            applied[color] = true;
            remaining -= 1;
        }
        if remaining == 0 {
            break;
        }
    }
    Ok(format)
}

pub(super) fn push(
    stream: &mut AviStreamData,
    chunks: &mut Vec<AviChunk>,
    stream_idx: usize,
    payload: Arc<Vec<u8>>,
) -> Result<(), HRESULT> {
    chunks.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
    index(stream, chunks.len(), &payload)?;
    chunks.push(AviChunk {
        stream_idx,
        suffix: Some(*b"pc"),
        payload_offset: None,
        flags: NO_TIME,
        data: payload,
    });
    Ok(())
}

// Only append changes at the next frame. For an edit splice the first
// selected frame can require a new palette relative to the preceding clip.
pub(super) fn set(
    stream: &mut AviStreamData,
    chunks: &mut Vec<AviChunk>,
    stream_idx: usize,
    position: u32,
    wanted: &[u8],
) -> Result<bool, HRESULT> {
    let previous = at(stream, chunks, position.saturating_sub(stream.dw_start))?;
    if previous == wanted {
        return Ok(false);
    }
    if stream.fcc_type != FCC_VIDS
        || stream.dw_sample_size != 0
        || stream.dw_start.checked_add(stream.dw_length) != Some(position)
        || !compatible(&previous, wanted)
    {
        return Err(AVIERR_UNSUPPORTED);
    }
    let old = &previous[40..];
    let new = &wanted[40..];
    let (mut first, mut last) = (new.len() / 4, 0);
    for (i, (a, b)) in old.chunks_exact(4).zip(new.chunks_exact(4)).enumerate() {
        if a[3] != b[3] {
            return Err(AVIERR_UNSUPPORTED);
        }
        if a != b {
            first = first.min(i);
            last = i + 1;
        }
    }
    let mut data = vec![first as u8, (last - first) as u8, 0, 0];
    for i in first..last {
        let offset = i * 4;
        data.extend_from_slice(&[new[offset + 2], new[offset + 1], new[offset], 0]);
    }
    push(stream, chunks, stream_idx, Arc::new(data))?;
    Ok(true)
}

pub(super) fn find(
    stream: &AviStreamData,
    chunks: &[AviChunk],
    relative: u64,
    forward: bool,
    flags: u32,
) -> Option<i32> {
    let changes = &stream.changes;
    let i = if forward {
        changes.partition_point(|c| u64::from(c.sample) < relative)
    } else {
        changes
            .partition_point(|c| u64::from(c.sample) <= relative)
            .checked_sub(1)?
    };
    let change = changes.get(i)?;
    let chunk = chunks.get(change.slot)?;
    match flags & 0xf000 {
        0 => i32::try_from(stream.dw_start.checked_add(change.sample)?).ok(),
        0x1000 => i32::try_from(chunk.data.len()).ok(),
        0x2000 => i32::try_from(chunk.payload_offset?).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn bitmap(colors: u32) -> Vec<u8> {
        let entries = if colors == 0 { 256 } else { colors as usize };
        let mut bytes = vec![0; 40 + 4 * entries];
        bytes[0..4].copy_from_slice(&40u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&3i32.to_le_bytes());
        bytes[8..12].copy_from_slice(&1i32.to_le_bytes());
        bytes[12..16].copy_from_slice(&[1, 0, 8, 0]);
        bytes[20..24].copy_from_slice(&4u32.to_le_bytes());
        bytes[32..36].copy_from_slice(&colors.to_le_bytes());
        bytes
    }

    #[test]
    fn whole_palette_zero_count_and_out_of_range_changes() {
        let mut stream = AviStreamData {
            format: bitmap(0),
            ..Default::default()
        };
        let mut chunks = Vec::new();
        let mut wanted = stream.format.clone();
        wanted[40..44].copy_from_slice(&[1, 2, 3, 0]);
        wanted[1060..].copy_from_slice(&[4, 5, 6, 0]);
        assert_eq!(set(&mut stream, &mut chunks, 0, 0, &wanted), Ok(true));
        assert_eq!(chunks[0].data.len(), 4 + 4 * 256);
        assert_eq!(&chunks[0].data[..8], &[0, 0, 0, 0, 3, 2, 1, 0]);
        assert_eq!(&chunks[0].data[1024..], &[6, 5, 4, 0]);
        assert_eq!(at(&stream, &chunks, 0).unwrap().as_ref(), wanted);
        assert_eq!(set(&mut stream, &mut chunks, 0, 0, &wanted), Ok(false));
        assert_eq!(chunks.len(), 1);
        assert_eq!(span(&[0, 0, 0, 0]), None);
        assert_eq!(span(&[255, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        let mut small = AviStreamData {
            format: bitmap(2),
            ..Default::default()
        };
        assert_eq!(
            index(&mut small, 0, &[2, 1, 0, 0, 1, 2, 3, 0]),
            Err(AVIERR_BADFORMAT)
        );
        assert!(small.changes.is_empty());
    }

    unsafe fn check_colors(stream: usize, pos: i32, format: &[u8]) {
        let mut raw = [0xccu8; 54];
        let mut size = [0xaau8; 6];
        let len = size.as_mut_ptr().add(1).cast::<i32>();
        len.write_unaligned(52);
        assert_eq!(
            AVIStreamReadFormat(stream, pos, raw.as_mut_ptr().add(1), len),
            S_OK
        );
        assert_eq!(len.read_unaligned(), 52);
        assert_eq!((size[0], size[5]), (0xaa, 0xaa));
        assert_eq!((raw[0], raw[53]), (0xcc, 0xcc));
        assert_eq!(&raw[1..53], format);
    }

    #[test]
    fn indexed_dib_changes_survive_record_seek_frame_extract_cut_paste_and_save() {
        let root = std::env::temp_dir().join(format!("win32_avi_palette_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviPalette", &root);
        let path = b"V:\\AviPalette\\pal.avi\0";
        let saved = b"V:\\AviPalette\\edited.avi\0";
        let (mut file, mut source, mut edit, mut cut) = (0, 0, 0, 0);
        let mut fields = [0u8; 140];
        fields[..8].copy_from_slice(b"vidsDIB ");
        fields[20..24].copy_from_slice(&1u32.to_le_bytes());
        fields[24..28].copy_from_slice(&25u32.to_le_bytes());
        fields[28..32].copy_from_slice(&2u32.to_le_bytes());
        let base = bitmap(3);
        let mut second = base.clone();
        second[44..48].copy_from_slice(&[17, 42, 65, 0]);
        let mut third = second.clone();
        third[40..44].copy_from_slice(&[30, 60, 90, 0]);
        let colors = [&base, &second, &third, &base];
        unsafe {
            assert_eq!(
                AVIFileOpenA(&mut file, path.as_ptr(), OF_CREATE, null()),
                S_OK
            );
            assert_eq!(
                AVIFileCreateStreamA(file, &mut source, fields.as_ptr()),
                S_OK
            );
            assert_eq!(AVIFileEndRecord(file), S_OK);
            for (i, format) in colors.iter().enumerate() {
                let pos = 2 + i as i32;
                assert_eq!(AVIStreamSetFormat(source, pos, format.as_ptr(), 52), S_OK);
                let frame = [1, 0, 2, i as u8];
                assert_eq!(
                    AVIStreamWrite(
                        source,
                        pos,
                        1,
                        frame.as_ptr(),
                        4,
                        AVIIF_KEYFRAME,
                        null_mut(),
                        null_mut()
                    ),
                    S_OK
                );
                assert_eq!(AVIFileEndRecord(file), S_OK);
                assert_eq!(AVIStreamLength(source), i as i32 + 1);
                check_colors(source, pos, format);
            }
            assert_eq!(
                AVIStreamSetFormat(source, 2, second.as_ptr(), 52),
                AVIERR_UNSUPPORTED
            );
            let mut invalid = base.clone();
            invalid[4] = 9;
            assert_eq!(
                AVIStreamSetFormat(source, 6, invalid.as_ptr(), 52),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(AVIStreamInfoA(source, fields.as_mut_ptr(), 140), S_OK);
            assert_eq!(read_le_u32(&fields, 8), Some(AVISTREAMINFO_FORMATCHANGES));
            assert_eq!(read_le_u32(&fields, 72), Some(3));
            assert_eq!(AVIStreamRelease(source), 0);
            assert_eq!(AVIFileRelease(file), 0);
            let bytes = std::fs::read(root.join("pal.avi")).unwrap();
            assert!(matches!(inspect_avi(&bytes), Err(AVIERR_UNSUPPORTED)));
            let parsed = parse_riff_avi(&bytes).unwrap();
            assert_eq!(parsed.layout.records, [0..1, 1..3, 3..5, 5..7]);
            assert!(!parsed.layout.unsupported_edits);
            assert_eq!(parsed.streams[0].byte_length, 16);
            assert_eq!(parsed.chunks[1].flags, NO_TIME);
            assert_eq!(&parsed.chunks[1].data[..], &[1, 1, 0, 0, 65, 42, 17, 0]);
            assert_eq!(
                AVIStreamOpenFromFileA(&mut source, path.as_ptr(), FCC_VIDS, 0, OF_PARSE, null()),
                S_OK
            );
            let preview_reader = AVIStreamGetFrameOpen(source, null());
            assert!(!preview_reader.is_null());
            let preview = AVIStreamGetFrame(preview_reader, 3).cast::<u8>();
            assert!(!preview.is_null());
            assert_eq!(
                std::slice::from_raw_parts(preview.add(44), 4),
                &second[44..48]
            );
            assert_eq!(AVIStreamGetFrameClose(preview_reader), 0);
            assert_eq!(AVIStreamFindSample(source, 2, 0x41), 3);
            assert_eq!(AVIStreamFindSample(source, 5, 0x44), 5);
            assert_eq!(AVIStreamFindSample(source, 4, 0x48), 3);
            assert_eq!(AVIStreamFindSample(source, 2, 0x1041), 8);
            let offset = AVIStreamFindSample(source, 3, 0x2041);
            assert_eq!(offset as u64, parsed.chunks[1].payload_offset.unwrap());
            assert_eq!(&bytes[offset as usize - 8..offset as usize - 4], b"00pc");
            let reader = AVIStreamGetFrameOpen(source, null());
            assert!(!reader.is_null());
            for i in [2, 1, 3, 0] {
                let pos = 2 + i as i32;
                check_colors(source, pos, colors[i]);
                let image = AVIStreamGetFrame(reader, pos).cast::<u8>();
                assert!(!image.is_null());
                assert_eq!(
                    std::slice::from_raw_parts(image.add(40), 12),
                    &colors[i][40..]
                );
                assert_eq!(std::slice::from_raw_parts(image.add(52), 3), &[1, 0, 2]);
            }
            assert_eq!(AVIStreamGetFrameClose(reader), 0);
            assert_eq!(CreateEditableStream(&mut edit, source), S_OK);
            assert_eq!(AVIStreamRelease(source), 1);
            let cached = AVIStreamGetFrameOpen(edit, null());
            assert!(!cached.is_null());
            assert_eq!(
                crate::com::com_call_slot_raw(cached, 4, &[3, 5, 1000]),
                Some(0)
            );
            let (mut start, mut len) = (3, 1);
            assert_eq!(EditStreamCut(edit, &mut start, &mut len, &mut cut), S_OK);
            check_colors(cut, 0, &second);
            check_colors(edit, 3, &third);
            let changed = AVIStreamGetFrame(cached, 3).cast::<u8>();
            assert!(!changed.is_null());
            assert_eq!(
                std::slice::from_raw_parts(changed.add(40), 12),
                &third[40..]
            );
            assert_eq!(AVIStreamGetFrameClose(cached), 0);
            assert_eq!(
                EditStreamPaste(edit, &mut start, &mut len, cut, 0, -1),
                S_OK
            );
            assert_eq!(AVIStreamRelease(cut), 0);
            assert_eq!(
                AVISaveVA(saved.as_ptr(), null(), 0, 1, &edit, &null()),
                S_OK
            );
            assert_eq!(AVIStreamRelease(edit), 0);
            assert_eq!(
                AVIStreamOpenFromFileA(&mut edit, saved.as_ptr(), FCC_VIDS, 0, 0, null()),
                S_OK
            );
            assert_eq!(AVIStreamLength(edit), 4);
            for (i, format) in colors.iter().enumerate() {
                check_colors(edit, i as i32 + 2, format);
            }
            assert_eq!(AVIStreamRelease(edit), 0);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
