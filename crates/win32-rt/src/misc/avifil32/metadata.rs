// Adapted from Wine 12.0-rc2 dlls/avifil32/{api,avifile,extrachunk}.c,
// avifil32.idl, avifil32.rc and include/vfw.h.
// Copyright 1999 Marcus Meissner, 2002-2003 Michael Günnewig,
// 2010 Alexandre Julliard, LGPL-2.1-or-later.
//! Optional RIFF chunks, interleaved records and VfW streaming hints.

use super::*;
use std::cell::Cell;
use std::ops::Range;

const HANDLER_DATA: [u8; 4] = *b"strd";

// Both native handlers support reading and writing.
// A common-dialog filter is a sequence of (caption, wildcard) strings and
// one extra terminator. The W entry point counts WCHARs, including the NULs.
pub(super) const FILTER: &[u8] =
    b"All multimedia files\0*.avi;*.wav\0Microsoft AVI Files\0*.avi\0Microsoft Wave File\0*.wav\0All files (*.*)\0*.*\0\0";

// Each size excludes the pad byte. Validate against the immediate LIST,
// not merely the outer file, so truncated nested chunks cannot consume
// their next sibling. Offsets are relative to the slice being traversed.
pub(super) struct Child<'a> {
    pub id: &'a [u8; 4],
    pub start: usize,
    pub payload: &'a [u8],
}

pub(super) fn children(body: &[u8]) -> impl Iterator<Item = Result<Child<'_>, i32>> {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        if cursor == body.len() {
            return None;
        }
        let pos = cursor;
        cursor = body.len(); // A malformed child terminates iteration.
        let start = pos + 8;
        let Some(size) = read_le_u32(body, pos + 4).map(|n| n as usize) else {
            return Some(Err(AVIERR_BADFORMAT));
        };
        let end = start + size;
        let next = end + (size & 1);
        if next > body.len() {
            return Some(Err(AVIERR_BADFORMAT));
        }
        let id = body[pos..pos + 4].try_into().unwrap();
        if id == b"LIST" && size < 4 {
            return Some(Err(AVIERR_BADFORMAT));
        }
        cursor = next;
        Some(Ok(Child {
            id,
            start,
            payload: &body[start..end],
        }))
    })
}

// An OpenDML superindex or standard index refers to physical offsets
// in the old file. Never copy one verbatim into a different layout.
pub(super) fn has_offsets(id: &[u8; 4], payload: &[u8]) -> bool {
    matches!(id, b"indx" | b"dmlh")
        || (id.starts_with(b"ix") && id[2..].iter().all(u8::is_ascii_digit))
        || (id == b"LIST" && payload.starts_with(b"odml"))
}

#[derive(Clone, Debug)]
pub(super) struct Extra {
    pub id: [u8; 4],
    pub payload: Vec<u8>,
}

impl Extra {
    pub fn collect(into: &mut Vec<Self>, id: &[u8], payload: &[u8]) {
        if !matches!(id, b"JUNK" | b"padd") {
            into.push(Self {
                id: id.try_into().unwrap(),
                payload: payload.to_vec(),
            });
        }
    }

    pub fn emit(&self, out: &mut Vec<u8>) {
        push_chunk(out, self.id, &self.payload);
    }
}

// MulDiv semantics for the per-stream rates reported by IAVIFile::Info
// and the avih DWORD. A PCM block is one sample, regardless of how many
// blocks the writer grouped into an interleaved record.
pub(super) fn bytes_per_second(streams: &[AviStreamData]) -> u32 {
    streams.iter().fold(0u32, |total, s| {
        if s.dw_scale == 0 {
            return total;
        }
        let size = if s.dw_sample_size == 0 {
            s.dw_suggested_buffer_size
        } else {
            s.dw_sample_size
        };
        let rate = (u64::from(size) * u64::from(s.dw_rate) + u64::from(s.dw_scale / 2))
            / u64::from(s.dw_scale);
        total.saturating_add(rate.min(u64::from(u32::MAX)) as u32)
    })
}

pub(super) fn dimensions(streams: &[AviStreamData]) -> (u32, u32) {
    let mut width = 0u32;
    let mut height = 0u32;
    for s in streams.iter().filter(|s| s.fcc_type == FCC_VIDS) {
        let [left, top, right, bottom] = s.rc_frame;
        width = width
            .max(s.width)
            .max(right.saturating_sub(left).max(0) as u32);
        height = height
            .max(s.height)
            .max(bottom.saturating_sub(top).max(0) as u32);
    }
    (width, height)
}

#[derive(Default, Debug)]
pub(super) struct MainHeader {
    pub max_bytes_per_sec: u32,
    pub suggested_buffer: u32,
    pub initial_frames: u32,
    pub reserved: [u8; 16],
}

// Keep the physical file order. Repeated FOURCCs are legal and ReadData finds
// the first occurrence. Preserve hdrl and top-level scopes across rewrites.
#[derive(Default, Debug)]
pub(super) struct Layout {
    pub main: MainHeader,
    pub header: Vec<Extra>,
    pub top: Vec<Extra>,
    pub records: Vec<Range<usize>>,
    pub next_record: usize,
    pub recording: bool,
    pub unsupported_edits: bool,
}

impl Layout {
    pub fn end_record(&mut self, end: usize) -> Result<(), i32> {
        if self.next_record < end {
            self.records.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
            self.records.push(self.next_record..end);
        }
        self.next_record = end;
        self.recording = true;
        Ok(())
    }

    // An outstanding record is closed for serialization without changing
    // the write cursor. A subsequent append can still extend it.
    pub fn ranges(&self, end: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let last = (self.recording && self.next_record < end).then_some(self.next_record..end);
        self.records.iter().cloned().chain(last)
    }
}

pub(super) unsafe fn filter(out: *mut u8, count: i32, wide: bool) -> HRESULT {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    if count < 2 {
        return AVIERR_BADSIZE;
    }
    let short = (count as usize) < FILTER.len();
    let width = if wide { 2 } else { 1 };
    let size = width * if short { 2 } else { FILTER.len() };
    if !writable_output(out, size) {
        return AVIERR_BADPARAM;
    }
    if short {
        out.write_bytes(0, size);
        return AVIERR_BUFFERTOOSMALL;
    }
    if wide {
        for (i, &byte) in FILTER.iter().enumerate() {
            out.cast::<u16>().add(i).write_unaligned(u16::from(byte));
        }
    } else {
        std::ptr::copy_nonoverlapping(FILTER.as_ptr(), out, FILTER.len());
    }
    AVIERR_OK
}

pub(super) unsafe fn read<'a>(
    mut chunks: impl Iterator<Item = &'a Extra>,
    kind: u32,
    data: *mut u8,
    len: *mut i32,
    stream: bool,
) -> i32 {
    if !writable_output(len.cast(), 4) {
        return AVIERR_BADPARAM;
    }
    let id = kind.to_le_bytes();
    let handler = stream && id == HANDLER_DATA;
    let Some(extra) = chunks.find(|extra| extra.id == id) else {
        if !handler {
            len.write_unaligned(0);
        }
        return AVIERR_NODATA;
    };
    let Ok(needed) = i32::try_from(extra.payload.len()) else {
        return AVIERR_BADSIZE;
    };
    if handler && needed == 0 {
        return AVIERR_NODATA;
    }
    let cap = if data.is_null() {
        0
    } else {
        len.read_unaligned()
    };
    if cap > 0 {
        let copy = cap.min(needed) as usize;
        if !writable_output(data, copy) {
            return AVIERR_BADPARAM;
        }
        std::ptr::copy_nonoverlapping(extra.payload.as_ptr(), data, copy);
        // VfW treats stream handler private data specially. On a copy the
        // capacity remains unchanged and a short buffer reports truncation.
        if handler {
            return if cap < needed {
                AVIERR_BUFFERTOOSMALL
            } else {
                AVIERR_OK
            };
        }
    }
    len.write_unaligned(needed);
    AVIERR_OK
}

pub(super) fn write(
    file: &mut AviFileState,
    stream: Option<usize>,
    kind: u32,
    data: *const u8,
    len: i32,
) -> i32 {
    if data.is_null() {
        return AVIERR_BADPARAM;
    }
    if len < 0 || (stream.is_some() && len == 0) {
        return AVIERR_BADSIZE;
    }
    if file.editable() || file.collection() {
        return AVIERR_UNSUPPORTED;
    }
    if !file.can_write() {
        return AVIERR_READONLY;
    }

    let id = kind.to_le_bytes();
    // Inserting a second structural chunk or a stale index could make the
    // next open reinterpret metadata as the movie header or sample index.
    if matches!(&id, b"RIFF" | b"idx1" | b"indx" | b"JUNK" | b"padd") {
        return AVIERR_UNSUPPORTED;
    }
    let extras = if file.wave() {
        if matches!(&id, b"fmt " | b"data" | b"fact") {
            return AVIERR_UNSUPPORTED;
        }
        if file.streams.first().is_none_or(|s| s.format.is_empty()) {
            return AVIERR_NODATA;
        }
        &mut file.layout.top
    } else if let Some(index) = stream {
        let Some(stream) = file.streams.get_mut(index) else {
            return AVIERR_BADHANDLE;
        };
        if matches!(&id, b"strf" | b"strh" | b"strn")
            || (id == HANDLER_DATA && stream.extra.iter().any(|chunk| chunk.id == id))
        {
            return AVIERR_UNSUPPORTED;
        }
        &mut stream.extra
    } else {
        &mut file.layout.top
    };
    let payload = match copy_avi_input(data, len as usize) {
        Ok(payload) => payload,
        Err(hr) => return hr,
    };
    if has_offsets(&id, &payload)
        || id == *b"LIST"
            && (payload.len() < 4 || matches!(&payload[..4], b"hdrl" | b"movi" | b"wavl"))
    {
        return AVIERR_UNSUPPORTED;
    }
    if extras.try_reserve(1).is_err() {
        return AVIERR_MEMORY;
    }
    extras.push(Extra { id, payload });
    file.dirty = true;
    AVIERR_OK
}

#[derive(Clone, Debug)]
pub(super) struct Streaming {
    samples: Range<u64>,
    slot: Cell<usize>,
}

impl AviStreamData {
    // Streaming is advisory. The native reader already holds all data in
    // memory. Use the hint to cache the last PCM chunk and advance directly
    // to the next one during linear playback. Variable-size frames already
    // have a direct sample index. Seeks outside the hint remain legal.
    pub fn begin_streaming(&mut self, start: i32, end: i32) {
        let relative = |n| (i64::from(n) - i64::from(self.dw_start)).max(0) as u64;
        let first = relative(start);
        let last = if end < 0 { u64::MAX } else { relative(end) };
        let byte = first * u64::from(self.dw_sample_size);
        self.streaming = Some(Streaming {
            samples: first..last,
            slot: Cell::new(
                self.index
                    .partition_point(|&(_, pos)| pos <= byte)
                    .saturating_sub(1),
            ),
        });
    }

    pub fn chunk_slot(&self, sample: u64) -> Option<usize> {
        if self.dw_sample_size == 0 {
            return usize::try_from(sample).ok();
        }
        let byte = sample.checked_mul(self.dw_sample_size as u64)?;
        let hint = self
            .streaming
            .as_ref()
            .filter(|s| s.samples.contains(&sample));
        if let Some(hint) = hint {
            for slot in [hint.slot.get(), hint.slot.get() + 1] {
                if self
                    .index
                    .get(slot)
                    .is_some_and(|&(_, start)| start <= byte)
                    && self
                        .index
                        .get(slot + 1)
                        .is_none_or(|&(_, start)| start > byte)
                {
                    hint.slot.set(slot);
                    return Some(slot);
                }
            }
        }
        let slot = self
            .index
            .partition_point(|&(_, start)| start <= byte)
            .checked_sub(1)?;
        if let Some(hint) = hint {
            hint.slot.set(slot);
        }
        Some(slot)
    }
}

// A successful write may have moved movi or data, for example when
// private metadata changed. Refresh FIND_OFFSET for still-open streams.
pub(super) fn refresh_offsets(bytes: &[u8], chunks: &mut [AviChunk]) {
    let Some(body) = bytes.get(12..) else {
        return;
    };
    let mut movie = None;
    for child in children(body).flatten() {
        let base = 12 + child.start as u64;
        match child.id {
            b"data" if movie.is_none() => {
                if let Some(first) = chunks.first_mut() {
                    first.payload_offset = Some(base);
                }
                return;
            }
            b"LIST" if child.payload.starts_with(b"movi") => movie = Some(base),
            b"idx1" => {
                let Some(movie) = movie else { return };
                let samples = child
                    .payload
                    .chunks_exact(16)
                    .filter(|entry| &entry[..4] != b"rec ");
                for (chunk, entry) in chunks.iter_mut().zip(samples) {
                    let offset = u32::from_le_bytes(entry[8..12].try_into().unwrap());
                    chunk.payload_offset = Some(movie + u64::from(offset) + 8);
                }
                return;
            }
            _ => {}
        }
    }
}

pub(super) fn record_size(chunks: &[AviChunk]) -> u32 {
    chunks.iter().fold(12u32, |bytes, c| {
        let n = c.data.len() as u32;
        bytes
            .saturating_add(8)
            .saturating_add(n)
            .saturating_add(n & 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn filters_guid_exports_and_typed_bindings() {
        let filter: unsafe extern "win64" fn(*mut u8, i32, BOOL) -> i32 = AVIBuildFilterA;
        let read: unsafe extern "win64" fn(usize, u32, *mut u8, *mut i32) -> i32 = AVIFileReadData;
        let write: unsafe extern "win64" fn(usize, u32, *const u8, i32) -> i32 = AVIStreamWriteData;
        let begin: unsafe extern "win64" fn(usize, i32, i32, i32) -> i32 = AVIStreamBeginStreaming;
        let lookup = |name| crate::lookup("avifil32.dll", name).unwrap();
        assert_eq!(lookup("AVIBuildFilter"), filter as *const ());
        assert_eq!(lookup("AVIBuildFilterA"), filter as *const ());
        assert_eq!(lookup("AVIFileReadData"), read as *const ());
        assert_eq!(lookup("AVIStreamWriteData"), write as *const ());
        assert_eq!(lookup("AVIStreamBeginStreaming"), begin as *const ());
        for (name, id) in [
            ("CLSID_AVISimpleUnMarshal", 0x20009),
            ("IID_IAVIFile", 0x20020),
            ("IID_IAVIStream", 0x20021),
            ("IID_IGetFrame", 0x20023),
            ("IID_IAVIEditStream", 0x20024),
        ] {
            let guid = unsafe { lookup(name).cast::<Guid>().read_unaligned() };
            assert_eq!(guid, Guid::new(id, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]));
        }
        let count = FILTER.len() as i32;
        let mut ansi = [0xcc; FILTER.len() + 2];
        let mut wide = [0xccu8; 2 * FILTER.len() + 2];
        unsafe {
            let a = ansi.as_mut_ptr().add(1);
            let w = wide.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(filter(null_mut(), count, FALSE), AVIERR_BADPARAM);
            assert_eq!(filter(1usize as *mut u8, count, FALSE), AVIERR_BADPARAM);
            assert_eq!(
                AVIBuildFilterW(1usize as *mut u16, 2, TRUE),
                AVIERR_BADPARAM
            );
            assert_eq!(AVIBuildFilterW(w, 1, TRUE), AVIERR_BADSIZE);
            assert_eq!(wide[1], 0xcc);
            assert_eq!(filter(a, 2, TRUE), AVIERR_BUFFERTOOSMALL);
            assert_eq!(&ansi[..4], &[0xcc, 0, 0, 0xcc]);
            assert_eq!(AVIBuildFilterW(w, count - 1, FALSE), AVIERR_BUFFERTOOSMALL);
            assert_eq!(&wide[..6], &[0xcc, 0, 0, 0, 0, 0xcc]);
            assert_eq!(filter(a, count, FALSE), AVIERR_OK);
            assert_eq!(AVIBuildFilterW(w, count, TRUE), AVIERR_OK);
            assert_eq!(&ansi[1..ansi.len() - 1], FILTER);
            for (i, &byte) in FILTER.iter().enumerate() {
                assert_eq!(w.add(i).read_unaligned(), u16::from(byte));
            }
        }
        assert_eq!(
            (ansi[0], ansi[ansi.len() - 1], wide[0], wide[wide.len() - 1]),
            (0xcc, 0xcc, 0xcc, 0xcc)
        );
        assert!(FILTER.ends_with(b"*.*\0\0"));
    }

    #[test]
    fn riff_chunk_boundaries_reject_short_lists_missing_padding_and_duplicate_headers() {
        for malformed in [
            &b"X"[..],
            b"data\x01\0\0\0a",
            b"data\xff\xff\xff\xff",
            b"LIST\x02\0\0\0ab",
        ] {
            let mut chunks = children(malformed);
            assert!(matches!(chunks.next(), Some(Err(AVIERR_BADFORMAT))));
            assert!(chunks.next().is_none());
        }
        let mut headers = Vec::new();
        push_chunk(&mut headers, *b"strh", &[0; 56]);
        assert!(parse_strl_list(&headers, &mut false).is_some());
        push_chunk(&mut headers, *b"strh", &[0; 56]);
        assert!(parse_strl_list(&headers, &mut false).is_none());
        let mut odd = Vec::new();
        push_chunk(&mut odd, *b"00dc", b"x");
        // The pad must be inside the parent record, even when an unrelated
        // byte is available immediately beyond the LIST boundary.
        odd.pop();
        let mut movi = Vec::new();
        push_list(&mut movi, *b"rec ", &odd);
        assert_eq!(
            parse_movi(&movi, 0, &mut Vec::new(), Some(&mut Vec::new())),
            Err(AVIERR_BADFORMAT)
        );
    }

    #[test]
    fn rewrite_preserves_ansi_stream_names_chunk_types_and_flags_and_refuses_unsupported_movies() {
        let root = std::env::temp_dir().join(format!("win32_avi_rewrite_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviRewrite", &root);
        let target = root.join("input.avi");
        let path = r"V:\AviRewrite\input.avi";
        let source_name = b"T\x80st\0\0";
        let stream = AviStreamData {
            name: source_name.to_vec(),
            dw_initial_frames: 3,
            dw_length: 1,
            ..Default::default()
        };
        let flags = AVIIF_KEYFRAME | 0x0008_0000;
        let chunk = AviChunk {
            stream_idx: 0,
            suffix: Some(*b"dc"),
            payload_offset: None,
            flags,
            data: Arc::new(b"sample".to_vec()),
        };
        let mut layout = Layout::default();
        layout.main.reserved = [0x5a; 16];
        let original = serialize_riff_avi(&[stream], &[chunk], &layout, 0).unwrap();
        std::fs::write(&target, &original).unwrap();
        let file = open_avi_file(path, OF_READWRITE, null()).unwrap();
        let mut stream = 0;
        let mut info = [0xccu8; 206];
        unsafe {
            assert_eq!(AVIFileGetStream(file, &mut stream, FCC_VIDS, 0), S_OK);
            let fields = info.as_mut_ptr().add(1);
            assert_eq!(AVIStreamInfoA(stream, fields, 140), S_OK);
            assert_eq!(&info[77..82], b"T\x80st\0");
            assert_eq!(AVIStreamInfoW(stream, fields, 204), S_OK);
            assert_eq!(fields.add(78).cast::<u16>().read_unaligned(), 0x20ac);
            assert_eq!((info[0], info[205]), (0xcc, 0xcc));
            assert_eq!(
                AVIFileWriteData(file, u32::from_le_bytes(*b"note"), b"odd".as_ptr(), 3),
                S_OK
            );
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(AVIFileRelease(file), 0);
        }
        let parsed = parse_riff_avi(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(parsed.layout.main.initial_frames, 3);
        assert_eq!(parsed.layout.main.reserved, [0x5a; 16]);
        assert_eq!(parsed.streams[0].name, source_name);
        assert_eq!(parsed.chunks[0].suffix, Some(*b"dc"));
        assert_eq!(parsed.chunks[0].flags, flags);
        assert_eq!(parsed.layout.top[0].payload, b"odd");

        let mut avix = original.clone();
        avix.extend_from_slice(b"RIFF\x04\0\0\0AVIX");
        let mut palette = original.clone();
        let at = palette.windows(4).position(|w| w == b"00dc").unwrap();
        palette[at..at + 4].copy_from_slice(b"00pc");
        let mut indexed = original.clone();
        let at = indexed.windows(4).position(|w| w == b"strn").unwrap();
        indexed[at..at + 4].copy_from_slice(b"indx");
        for bytes in [avix, palette, indexed] {
            std::fs::write(&target, &bytes).unwrap();
            let file = open_avi_file(path, 0, null()).unwrap();
            unsafe { AVIFileRelease(file) };
            assert_eq!(
                open_avi_file(path, OF_READWRITE, null()),
                Err(AVIERR_UNSUPPORTED)
            );
            assert_eq!(std::fs::read(&target).unwrap(), bytes);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extra_data_and_records_survive_reopen_and_metadata_rewrite() {
        let root = std::env::temp_dir().join(format!("win32_avi_chunks_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviChunks", &root);
        let name = crate::strings::to_wide_z(r"V:\AviChunks\data.avi");
        let custom = u32::from_le_bytes(*b"meta");
        let handler = u32::from_le_bytes(HANDLER_DATA);
        let (mut file, mut stream) = (0, 0);
        let mut length = [0xccu8; 6];
        let mut target = [0xaau8; 8];
        let mut fields = [0u8; 141];
        fields[1..5].copy_from_slice(b"auds");
        fields[21..25].copy_from_slice(&1u32.to_le_bytes());
        fields[25..29].copy_from_slice(&8000u32.to_le_bytes());
        let pcm = [1, 0, 1, 0, 64, 31, 0, 0, 64, 31, 0, 0, 1, 0, 8, 0];
        unsafe {
            let size = length.as_mut_ptr().add(1).cast::<i32>();
            let out = target.as_mut_ptr().add(1);
            assert_eq!(AVIFileEndRecord(0), AVIERR_BADHANDLE);
            assert_eq!(AVIFileReadData(0, custom, out, size), AVIERR_BADHANDLE);
            assert_eq!(AVIStreamEndStreaming(0), AVIERR_BADHANDLE);
            assert_eq!(
                AVIFileOpenW(&mut file, name.as_ptr(), OF_CREATE, null()),
                AVIERR_OK
            );
            for field in [1, 21, 25] {
                let mut invalid = fields;
                invalid[field..field + 4].fill(0);
                assert_eq!(
                    AVIFileCreateStreamA(file, &mut stream, invalid.as_ptr().add(1)),
                    AVIERR_BADFORMAT
                );
                assert_eq!(stream, 0);
            }
            assert_eq!(
                AVIFileCreateStreamA(file, &mut stream, fields.as_ptr().add(1)),
                AVIERR_OK
            );
            assert_eq!(AVIStreamSetFormat(stream, 0, pcm.as_ptr(), 16), AVIERR_OK);
            assert_eq!(AVIFileWriteData(file, custom, null(), 1), AVIERR_BADPARAM);
            assert_eq!(
                AVIStreamWrite(
                    stream,
                    -1,
                    1,
                    b"x".as_ptr(),
                    1,
                    0,
                    null_mut(),
                    1usize as *mut i32
                ),
                AVIERR_BADPARAM
            );
            assert_eq!(AVIStreamLength(stream), 0);
            size.write_unaligned(16);
            assert_eq!(
                AVIStreamReadFormat(stream, 0, 1usize as *mut u8, size),
                AVIERR_BADPARAM
            );
            assert_eq!(
                AVIStreamReadFormat(stream, 0, null_mut(), 1usize as *mut i32),
                AVIERR_BADPARAM
            );
            assert_eq!(
                AVIFileReadData(file, custom, out, 1usize as *mut i32),
                AVIERR_BADPARAM
            );
            assert_eq!(
                AVIFileWriteData(file, custom, b"a".as_ptr(), -1),
                AVIERR_BADSIZE
            );
            assert_eq!(
                AVIStreamWriteData(stream, custom, b"a".as_ptr(), 0),
                AVIERR_BADSIZE
            );
            assert_eq!(
                AVIStreamWriteData(stream, u32::from_le_bytes(*b"strh"), b"a".as_ptr(), 1),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(
                AVIStreamReadData(stream, custom, out, null_mut()),
                AVIERR_BADPARAM
            );
            assert_eq!(AVIFileReadData(file, custom, out, size), AVIERR_NODATA);
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!(
                AVIFileWriteData(file, custom, b"abc".as_ptr(), 3),
                AVIERR_OK
            );
            size.write_unaligned(3);
            assert_eq!(
                AVIFileReadData(file, custom, 1usize as *mut u8, size),
                AVIERR_BADPARAM
            );
            assert_eq!(size.read_unaligned(), 3);
            assert_eq!(
                AVIFileWriteData(file, custom, b"def".as_ptr(), 3),
                AVIERR_OK
            );
            assert_eq!(
                AVIStreamWriteData(stream, custom, b"g".as_ptr(), 1),
                AVIERR_OK
            );
            assert_eq!(
                AVIStreamWriteData(stream, handler, b"12345".as_ptr(), 5),
                AVIERR_OK
            );
            assert_eq!(
                AVIStreamWriteData(stream, handler, b"0".as_ptr(), 1),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(AVIFileEndRecord(file), AVIERR_OK);
            for (n, data) in [b"ABC", b"DEF", b"GHI"].iter().enumerate() {
                assert_eq!(
                    AVIStreamWrite(
                        stream,
                        -1,
                        3,
                        data.as_ptr(),
                        3,
                        AVIIF_KEYFRAME,
                        null_mut(),
                        null_mut()
                    ),
                    AVIERR_OK
                );
                if n == 1 {
                    assert_eq!(AVIFileEndRecord(file), AVIERR_OK);
                }
            }
            assert_eq!(AVIFileRelease(file), 0);
            let committed = std::fs::read(root.join("data.avi")).unwrap();
            for (pos, byte) in b"ABCDEFGHI".iter().enumerate() {
                let offset = AVIStreamFindSample(stream, pos as i32, 0x2000);
                assert_eq!(committed.get(offset as usize), Some(byte));
            }
            assert_eq!(AVIStreamRelease(stream), 0);

            // Query the whole-record hint without first loading movi.
            let mut properties = [0xccu8; 110];
            assert_eq!(
                AVIFileOpenW(&mut file, name.as_ptr(), OF_PARSE, null()),
                S_OK
            );
            assert_eq!(
                AVIFileInfoA(file, properties.as_mut_ptr().add(1), 108),
                S_OK
            );
            assert_eq!(read_le_u32(&properties, 1), Some(8000));
            assert_eq!(read_le_u32(&properties, 17), Some(36));
            assert_eq!((properties[0], properties[109]), (0xcc, 0xcc));
            assert_eq!(AVIFileRelease(file), 0);

            for mode in [OF_READWRITE, 0] {
                let bytes = std::fs::read(root.join("data.avi")).unwrap();
                let parsed = parse_riff_avi(&bytes).unwrap();
                assert_eq!(parsed.layout.records, [0..2, 2..3]);
                assert_eq!(parsed.idx1_count, 3);
                let idx = bytes.windows(4).position(|id| id == b"idx1").unwrap();
                let movi = bytes.windows(4).position(|id| id == b"movi").unwrap();
                assert_eq!(read_le_u32(&bytes, idx + 4), Some(5 * 16));
                assert_eq!(&bytes[idx + 8..idx + 12], b"rec ");
                assert_eq!(read_le_u32(&bytes, idx + 12), Some(1));
                assert_eq!(read_le_u32(&bytes, idx + 16), Some(4));
                assert_eq!(read_le_u32(&bytes, idx + 20), Some(28));
                assert_eq!(&bytes[movi + 4..movi + 8], b"LIST");

                assert_eq!(
                    AVIFileOpenW(&mut file, name.as_ptr(), mode, null()),
                    AVIERR_OK
                );
                assert_eq!(AVIFileGetStream(file, &mut stream, FCC_AUDS, 0), AVIERR_OK);
                size.write_unaligned(2);
                target.fill(0xaa);
                assert_eq!(AVIFileReadData(file, custom, out, size), AVIERR_OK);
                assert_eq!(size.read_unaligned(), 3);
                assert_eq!(&target[..4], &[0xaa, b'a', b'b', 0xaa]);
                assert_eq!(AVIStreamReadData(stream, custom, out, size), AVIERR_OK);
                assert_eq!(size.read_unaligned(), 1);
                assert_eq!(target[1], b'g');
                assert_eq!(
                    AVIStreamReadData(stream, handler, null_mut(), size),
                    AVIERR_OK
                );
                assert_eq!(size.read_unaligned(), 5);
                size.write_unaligned(3);
                assert_eq!(
                    AVIStreamReadData(stream, handler, out, size),
                    AVIERR_BUFFERTOOSMALL
                );
                assert_eq!(&target[1..4], b"123");
                assert_eq!(size.read_unaligned(), 3);
                size.write_unaligned(5);
                assert_eq!(AVIStreamReadData(stream, handler, out, size), AVIERR_OK);
                assert_eq!(&target[1..6], b"12345");
                assert_eq!((length[0], length[5]), (0xcc, 0xcc));

                assert_eq!(AVIStreamBeginStreaming(stream, 2, -1, 1000), AVIERR_OK);
                for pos in [2, 3, 6, 0, 5, 1] {
                    let offset = AVIStreamFindSample(stream, pos, 0x2000);
                    assert_eq!(bytes[offset as usize], b'A' + pos as u8);
                }
                assert_eq!(
                    AVIStreamRead(stream, 2, 5, out, 5, size, null_mut()),
                    AVIERR_OK
                );
                assert_eq!(&target[1..6], b"CDEFG");
                assert_eq!((target[0], target[6]), (0xaa, 0xaa));
                assert_eq!(AVIStreamEndStreaming(stream), AVIERR_OK);
                if mode == OF_READWRITE {
                    assert_eq!(AVIFileWriteData(file, 7, b"h".as_ptr(), 1), AVIERR_OK);
                } else {
                    assert_eq!(AVIFileReadData(file, 7, out, size), AVIERR_OK);
                    assert_eq!(target[1], b'h');
                    assert_eq!(
                        AVIFileWriteData(file, custom, b"h".as_ptr(), 1),
                        AVIERR_READONLY
                    );
                    assert_eq!(
                        AVIStreamWriteData(stream, custom, b"h".as_ptr(), 1),
                        AVIERR_READONLY
                    );
                    assert_eq!(AVIFileEndRecord(file), AVIERR_READONLY);
                }
                assert_eq!(AVIFileRelease(file), 0);
                assert_eq!(AVIStreamRelease(stream), 0);
                assert_eq!(AVIStreamBeginStreaming(stream, 0, -1, 0), AVIERR_BADHANDLE);
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
