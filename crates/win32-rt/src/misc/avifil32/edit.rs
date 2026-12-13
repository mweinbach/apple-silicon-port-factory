// Adapted from Wine 12.0-rc2 dlls/avifil32/{api,editstream,tmpfile}.c
// and include/vfw.h. Copyright 1999 Marcus Meissner,
// 2002-2003 Michael Günnewig, LGPL-2.1-or-later.
//! Editable streams have independent sample maps. Unmodified sample blocks
//! share storage. Only a partial fixed-size block needs a byte copy.

use super::*;
use std::ops::Range;

pub(super) struct Retained(usize);

impl Retained {
    pub(super) fn new(handle: usize) -> Result<Self, i32> {
        if unsafe { AVIStreamAddRef(handle) } == 0 {
            Err(AVIERR_BADHANDLE)
        } else {
            Ok(Self(handle))
        }
    }

    pub fn handle(&self) -> usize {
        self.0
    }
}

impl Drop for Retained {
    fn drop(&mut self) {
        unsafe { AVIStreamRelease(self.0) };
    }
}

// Collections hold the original stream identities. An editable stream
// instead retains the ordinary source streams behind its snapshot, never
// another edit object. This keeps clones and self-pastes acyclic.
pub(super) enum Storage {
    File(Container),
    Collection(Vec<Retained>),
    Editable(Vec<Arc<Retained>>),
}

impl AviFileState {
    pub fn editable(&self) -> bool {
        matches!(self.storage, Storage::Editable(_))
    }

    pub fn wave(&self) -> bool {
        matches!(self.storage, Storage::File(Container::Wave))
    }

    pub fn collection(&self) -> bool {
        matches!(self.storage, Storage::Collection(_))
    }
}

pub(super) fn collection(
    handles: *const usize,
    count: usize,
) -> Result<Arc<Mutex<AviFileState>>, i32> {
    let mut retained = Vec::new();
    let mut streams = Vec::new();
    for i in 0..count {
        let h = crate::crash::read_u64(handles.wrapping_add(i) as u64).ok_or(AVIERR_BADPARAM)?;
        let stream = Retained::new(h as usize)?;
        // IAVIFile::Info on a temporary file uses the header values at
        // construction. GetStream returns the live retained stream.
        let header = unsafe {
            handler::with_header(stream.handle(), |s| AviStreamData {
                fcc_type: s.fcc_type,
                dw_scale: s.dw_scale,
                dw_rate: s.dw_rate,
                dw_length: s.dw_length,
                dw_sample_size: s.dw_sample_size,
                dw_suggested_buffer_size: s.dw_suggested_buffer_size,
                width: s.width,
                height: s.height,
                rc_frame: s.rc_frame,
                ..Default::default()
            })
        }
        .ok_or(AVIERR_BADHANDLE)?;
        retained.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        streams.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        retained.push(stream);
        streams.push(header);
    }
    Ok(Arc::new(Mutex::new(AviFileState {
        backing: None,
        writable: false,
        dirty: false,
        flags: 0,
        streams,
        chunks: Vec::new(),
        layout: metadata::Layout::default(),
        storage: Storage::Collection(retained),
    })))
}

pub(super) struct Clip {
    pub stream: AviStreamData,
    pub chunks: Vec<AviChunk>,
    sources: Vec<Arc<Retained>>,
}

impl Clip {
    fn blank() -> Self {
        Self {
            stream: AviStreamData {
                fcc_type: 0,
                fcc_handler: 0,
                dw_scale: 0,
                dw_rate: 0,
                ..Default::default()
            },
            chunks: Vec::new(),
            sources: Vec::new(),
        }
    }

    fn like(stream: &AviStreamData, start: u32) -> Self {
        let mut header = stream.clone();
        header.index.clear();
        header.changes.clear();
        header.dw_flags &= !AVISTREAMINFO_FORMATCHANGES;
        header.streaming = None;
        header.byte_length = 0;
        header.dw_length = 0;
        header.dw_start = start;
        Self {
            stream: header,
            chunks: Vec::new(),
            sources: Vec::new(),
        }
    }

    fn push(&mut self, src: &AviChunk, part: Range<usize>) -> Result<(), i32> {
        let full = part == (0..src.data.len());
        let data = if full {
            Arc::clone(&src.data)
        } else {
            let slice = src.data.get(part).ok_or(AVIERR_FILEREAD)?;
            Arc::new(slice.to_vec())
        };
        self.stream
            .index
            .try_reserve(1)
            .map_err(|_| AVIERR_MEMORY)?;
        self.chunks.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        self.stream
            .index
            .push((self.chunks.len(), self.stream.byte_length));
        self.stream.byte_length += data.len() as u64;
        self.stream.dw_suggested_buffer_size =
            self.stream.dw_suggested_buffer_size.max(data.len() as u32);
        self.chunks.push(AviChunk {
            stream_idx: 0,
            suffix: src.suffix,
            payload_offset: None,
            flags: src.flags,
            data,
        });
        Ok(())
    }

    // Range positions are relative to dwStart and always in samples.
    fn extend(
        &mut self,
        s: &AviStreamData,
        chunks: &[AviChunk],
        range: Range<u32>,
    ) -> Result<(), i32> {
        if range.start > range.end || range.end > s.dw_length {
            return Err(AVIERR_BADPARAM);
        }
        if range.is_empty() {
            return Ok(());
        }
        let length = self
            .stream
            .dw_length
            .checked_add(range.end - range.start)
            .filter(|&n| n <= i32::MAX as u32)
            .ok_or(AVIERR_BADSIZE)?;
        let unit = u64::from(s.dw_sample_size);
        if unit == 0 {
            let first = range.start as usize;
            let frames = s
                .index
                .get(first..range.end as usize)
                .ok_or(AVIERR_FILEREAD)?;
            // Materialize the palette active at the selected start. Emit
            // an event at a splice only if it changes the preceding colors.
            let initial = palette::at(s, chunks, range.start)?;
            if self.stream.index.is_empty() {
                if self.stream.format.as_slice() != initial.as_ref() {
                    self.stream.format = initial.into_owned();
                }
            } else {
                let boundary = self
                    .stream
                    .dw_start
                    .checked_add(self.stream.dw_length)
                    .ok_or(AVIERR_BADSIZE)?;
                palette::set(&mut self.stream, &mut self.chunks, 0, boundary, &initial)?;
            }
            let mut change = s.changes.partition_point(|c| c.sample <= range.start);
            for (n, &(slot, _)) in frames.iter().enumerate() {
                while let Some(event) = s
                    .changes
                    .get(change)
                    .filter(|c| c.sample == range.start + n as u32)
                {
                    let payload = &chunks.get(event.slot).ok_or(AVIERR_FILEREAD)?.data;
                    palette::push(&mut self.stream, &mut self.chunks, 0, Arc::clone(payload))?;
                    change += 1;
                }
                let frame = chunks.get(slot).ok_or(AVIERR_FILEREAD)?;
                if n == 0
                    && first != 0
                    && s.fcc_type == FCC_VIDS
                    && (frame.flags & AVIIF_KEYFRAME == 0 || frame.data.is_empty())
                    && !independent_frames(s)
                {
                    if matches!(read_le_u32(&s.format, 16), Some(rle::RLE4 | rle::RLE8)) {
                        let key = rle::key_frame(s, chunks, range.start)?;
                        self.push(&key, 0..key.data.len())?;
                        continue;
                    }
                    log::warn!("avifil32!EditStream: sample {first} requires a prior keyframe");
                    return Err(AVIERR_UNSUPPORTED);
                }
                self.push(frame, 0..frame.data.len())?;
            }
        } else {
            let mut offset = u64::from(range.start) * unit;
            let end = u64::from(range.end) * unit;
            if end > s.byte_length {
                return Err(AVIERR_FILEREAD);
            }
            let first = s
                .chunk_slot(u64::from(range.start))
                .ok_or(AVIERR_FILEREAD)?;
            for &(slot, base) in s.index.get(first..).ok_or(AVIERR_FILEREAD)? {
                let block = chunks.get(slot).ok_or(AVIERR_FILEREAD)?;
                let from = offset.checked_sub(base).ok_or(AVIERR_FILEREAD)? as usize;
                let until = (end - base).min(block.data.len() as u64) as usize;
                if from < until {
                    self.push(block, from..until)?;
                    offset += (until - from) as u64;
                }
                if offset == end {
                    break;
                }
            }
            if offset != end {
                return Err(AVIERR_FILEREAD);
            }
        }
        self.stream.dw_length = length;
        Ok(())
    }

    fn replace(&mut self, file: &mut AviFileState) {
        self.stream.dw_edit_count = self.stream.dw_edit_count.wrapping_add(1);
        std::mem::swap(&mut file.streams[0], &mut self.stream);
        std::mem::swap(&mut file.chunks, &mut self.chunks);
    }

    fn publish(self) -> usize {
        let file = Arc::new(Mutex::new(AviFileState {
            backing: None,
            writable: false,
            dirty: false,
            flags: 0,
            streams: vec![self.stream],
            chunks: self.chunks,
            storage: Storage::Editable(self.sources),
            layout: metadata::Layout::default(),
        }));
        insert_stream(file, 0)
    }
}

// Disk WAVE has one linear PCM or float stream. Reuse the edit map for
// non-append writes and deletions. Prepare all the pieces first so a bad
// source extent never partially updates the live stream.
pub(super) fn replace_wave(
    file: &mut AviFileState,
    range: Range<u32>,
    data: Vec<u8>,
) -> Result<(), HRESULT> {
    let stream = file.streams.first().ok_or(AVIERR_BADHANDLE)?;
    let unit = stream.dw_sample_size as usize;
    if unit == 0 || data.len() % unit != 0 {
        return Err(AVIERR_BADFORMAT);
    }
    let added = u32::try_from(data.len() / unit).map_err(|_| AVIERR_BADSIZE)?;
    if range.len() > added as usize && wave::has_markers(&file.layout.top) {
        log::warn!("avifil32!IAVIStream::Delete: WAVE cue positions require remapping");
        return Err(AVIERR_UNSUPPORTED);
    }
    let mut updated = Clip::like(stream, 0);
    updated.extend(stream, &file.chunks, 0..range.start)?;
    if added != 0 {
        let size = data.len();
        let replacement = AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: None,
            flags: AVIIF_KEYFRAME,
            data: Arc::new(data),
        };
        updated.push(&replacement, 0..size)?;
        updated.stream.dw_length = range.start.checked_add(added).ok_or(AVIERR_BADSIZE)?;
    }
    updated.extend(stream, &file.chunks, range.end..stream.dw_length)?;
    updated.stream.dw_suggested_buffer_size =
        u32::try_from(updated.stream.byte_length).map_err(|_| AVIERR_BADSIZE)?;
    updated.replace(file);
    wave::update_fact(file);
    file.dirty = true;
    Ok(())
}

// The caller supplies the data directly. Do not open, inspect or modify
// the host clipboard, or retain ownership of the caller's HGLOBAL.
pub(super) unsafe fn from_global(format: u32, memory: HANDLE, out: *mut usize) -> HRESULT {
    use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_DIB: u32 = 8;
    const CF_RIFF: u32 = 11;
    const CF_WAVE: u32 = 12;

    if out.is_null() {
        return AVIERR_BADHANDLE;
    }
    out.write_unaligned(0);
    if !matches!(format, CF_DIB | CF_WAVE | CF_RIFF) {
        log::warn!("avifil32!AVIMakeStreamFromClipboard: unsupported memory format {format}");
        return AVIERR_UNSUPPORTED;
    }
    if memory.is_null() {
        return AVIERR_BADHANDLE;
    }
    let data = GlobalLock(memory);
    if data.is_null() {
        return AVIERR_BADHANDLE;
    }
    let size = GlobalSize(memory);
    let result = if format == CF_DIB {
        frame::from_dib(data.cast(), size)
    } else {
        wave::from_memory(data.cast(), size)
    };
    GlobalUnlock(memory);
    let (stream, mut chunk) = match result {
        Ok(result) => result,
        Err(AVIERR_UNSUPPORTED) => {
            log::warn!(
                "avifil32!AVIMakeStreamFromClipboard: unsupported payload for format {format}"
            );
            return AVIERR_UNSUPPORTED;
        }
        Err(hr) => return hr,
    };
    if stream.dw_length == 0 {
        return AVIERR_NODATA;
    }
    chunk.payload_offset = None;
    let clip = Clip {
        stream,
        chunks: vec![chunk],
        sources: Vec::new(),
    };
    out.write_unaligned(clip.publish());
    S_OK
}

fn independent_frames(s: &AviStreamData) -> bool {
    use crate::misc::msvfw32::{BI_RGB, FCC_UYVY, FCC_YUY2};
    matches!(
        read_le_u32(&s.format, 16),
        Some(BI_RGB | FCC_UYVY | FCC_YUY2)
    )
}

pub(super) fn selected_range(
    s: &AviStreamData,
    selection: Option<(i32, i32)>,
) -> Result<Range<u32>, i32> {
    let range = if let Some((start, count)) = selection {
        if start < 0 || count < -1 || (start as u32) < s.dw_start {
            return Err(AVIERR_BADPARAM);
        }
        let first = start as u32 - s.dw_start;
        if first >= s.dw_length {
            return Err(AVIERR_BADPARAM);
        }
        let amount = if count == -1 {
            s.dw_length
        } else {
            count as u32
        };
        first..first.saturating_add(amount).min(s.dw_length)
    } else {
        0..s.dw_length
    };
    Ok(range)
}

pub(super) fn snapshot(
    handle: usize,
    edit_only: bool,
    selection: Option<(i32, i32)>,
) -> Result<Clip, i32> {
    let source = Arc::new(Retained::new(handle)?);
    let native = reader::with_samples(handle, Err, |file, s| {
        if file.layout.unsupported_edits || (edit_only && !file.editable()) {
            return Err(AVIERR_UNSUPPORTED);
        }
        let range = selected_range(s, selection)?;
        if range != (0..s.dw_length)
            && (wave::has_markers(&s.extra) || (file.wave() && wave::has_markers(&file.layout.top)))
        {
            log::warn!(
                "avifil32!EditStreamPaste: cannot remap source cue positions for a partial stream"
            );
            return Err(AVIERR_UNSUPPORTED);
        }
        let mut clip = Clip::like(s, s.dw_start);
        if file.wave() {
            clip.stream.extra.clone_from(&file.layout.top);
        }
        clip.extend(s, &file.chunks, range)?;
        if let Storage::Editable(sources) = &file.storage {
            clip.sources.clone_from(sources);
        } else {
            clip.sources.push(Arc::clone(&source));
        }
        Ok(clip)
    });
    if let Some(clip) = native {
        return clip;
    }
    if edit_only {
        return Err(AVIERR_UNSUPPORTED);
    }
    let (stream, chunks) = unsafe { handler::snapshot(handle, selection) }.inspect_err(|&hr| {
        if hr == AVIERR_UNSUPPORTED {
            log::warn!("avifil32!CreateEditableStream/AVISave: unsupported external stream format");
        }
    })?;
    Ok(Clip {
        stream,
        chunks,
        sources: vec![source],
    })
}

pub(super) unsafe fn create(out: *mut usize, source: usize, edit_only: bool) -> i32 {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    let clip = if source == 0 && !edit_only {
        Clip::blank()
    } else {
        match snapshot(source, edit_only, None) {
            Ok(clip) => clip,
            Err(hr) => return hr,
        }
    };
    out.write_unaligned(clip.publish());
    AVIERR_OK
}

pub(super) fn modify(handle: usize, change: impl FnOnce(&mut AviStreamData)) -> i32 {
    let Some((file, index)) = stream_for(handle) else {
        return AVIERR_BADHANDLE;
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    if !state.editable() {
        return AVIERR_UNSUPPORTED;
    }
    let Some(s) = state.streams.get_mut(index) else {
        return AVIERR_BADHANDLE;
    };
    change(s);
    s.dw_edit_count = s.dw_edit_count.wrapping_add(1);
    AVIERR_OK
}

pub(super) unsafe fn set_info(handle: usize, info: *const u8, size: i32, wide: bool) -> i32 {
    let required = if wide { 204 } else { 140 };
    if size >= 0 && size < required {
        return AVIERR_BADSIZE;
    }
    let mut snapshot = [0u8; 204];
    if info.is_null() || !crate::crash::safe_read(info as u64, &mut snapshot[..required as usize]) {
        return AVIERR_BADPARAM;
    }
    let info = snapshot.as_ptr();
    modify(handle, |s| {
        // The edit interface deliberately ignores immutable members such
        // as the handler, stream type, sample size and length.
        let word = |at| info.add(at).cast::<u32>().read_unaligned();
        s.w_priority = info.add(16).cast::<u16>().read_unaligned();
        s.w_language = info.add(18).cast::<u16>().read_unaligned();
        s.dw_scale = word(20);
        s.dw_rate = word(24);
        s.dw_start = word(28);
        s.dw_quality = word(44);
        s.rc_frame = [
            word(52) as i32,
            word(56) as i32,
            word(60) as i32,
            word(64) as i32,
        ];
        s.name = read_name(info.add(76), wide);
    })
}

pub(super) unsafe fn set_name(handle: usize, name: usize, wide: bool) -> HRESULT {
    if handle == 0 {
        return AVIERR_BADHANDLE;
    }
    if name == 0 {
        return AVIERR_BADPARAM;
    }
    // The destination is a fixed 64-character field. Stop at 63 characters
    // or the first NUL, even when a WCHAR straddles two guest pages.
    let width = if wide { 2 } else { 1 };
    let mut raw = [0u8; 126];
    let text = &mut raw[..63 * width];
    let mut offset = 0;
    while offset < text.len() {
        let Some(at) = name.checked_add(offset) else {
            return AVIERR_BADPARAM;
        };
        let count = crate::kernel32::memory::string_page_prefix(at, &mut text[offset..]);
        if count == 0 {
            return AVIERR_BADPARAM;
        }
        offset += count;
        if text[..offset]
            .chunks_exact(width)
            .any(|unit| unit.iter().all(|&v| v == 0))
        {
            break;
        }
    }
    let value = read_name(text.as_ptr(), wide);
    modify(handle, |s| s.name = value)
}

// Preserve the exact ANSI byte sequence in strn for metadata round trips.
// Names supplied via a W API use the runtime UTF-8 ACP.
pub(super) unsafe fn read_name(name: *const u8, wide: bool) -> Vec<u8> {
    let mut bytes = if wide {
        crate::strings::read_wide_z(name.cast(), 63).into_bytes()
    } else {
        crate::strings::read_ansi_bytes_z(name, 63)
    };
    if !bytes.is_empty() {
        bytes.push(0);
    }
    bytes
}

pub(super) unsafe fn copy_or_cut(
    handle: usize,
    start: *mut i32,
    count: *mut i32,
    out: *mut usize,
    cut: bool,
) -> i32 {
    if !out.is_null() {
        out.write_unaligned(0);
    }
    let Some((file, _)) = stream_for(handle) else {
        return AVIERR_BADHANDLE;
    };
    if start.is_null() || count.is_null() || (!cut && out.is_null()) {
        return AVIERR_BADPARAM;
    }
    let (at, requested) = (start.read_unaligned(), count.read_unaligned());
    if at < 0 || requested < 0 {
        return AVIERR_BADPARAM;
    }
    let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
    let Storage::Editable(sources) = &file.storage else {
        return AVIERR_UNSUPPORTED;
    };
    let s = &file.streams[0];
    let first = (at as u32).max(s.dw_start);
    let end = (at as u32 + requested as u32).min(s.dw_start.saturating_add(s.dw_length));
    if first > end || first > i32::MAX as u32 {
        return AVIERR_BADPARAM;
    }
    let range = first - s.dw_start..end - s.dw_start;
    if wave::has_markers(&s.extra) && (cut || range != (0..s.dw_length)) {
        log::warn!("avifil32!EditStreamCut/Copy: cannot remap cue positions");
        return AVIERR_UNSUPPORTED;
    }
    let result = if out.is_null() {
        None
    } else {
        let mut selected = Clip::like(s, 0);
        if let Err(hr) = selected.extend(s, &file.chunks, range.clone()) {
            return hr;
        }
        selected.sources.clone_from(sources);
        Some(selected)
    };
    if cut {
        let mut left = Clip::like(s, s.dw_start);
        if let Err(hr) = left
            .extend(s, &file.chunks, 0..range.start)
            .and_then(|_| left.extend(s, &file.chunks, range.end..s.dw_length))
        {
            return hr;
        }
        left.replace(&mut file);
    }
    drop(file);
    if let Some(clip) = result {
        out.write_unaligned(clip.publish());
    }
    start.write_unaligned(first as i32);
    count.write_unaligned((end - first) as i32);
    AVIERR_OK
}

pub(super) unsafe fn paste(
    dest: usize,
    start: *mut i32,
    count: *mut i32,
    source: usize,
    from: i32,
    length: i32,
) -> i32 {
    let Some((dest_file, _)) = stream_for(dest) else {
        return AVIERR_BADHANDLE;
    };
    if source == 0 {
        return AVIERR_BADHANDLE;
    }
    if start.is_null() || count.is_null() || from < 0 || length < -1 {
        return AVIERR_BADPARAM;
    }
    let at = start.read_unaligned();
    if at < 0 {
        return AVIERR_BADPARAM;
    }
    // Snapshot before taking the destination lock. The source may be this
    // same stream. No partial edits are visible if a later check fails.
    let insert = match snapshot(source, false, Some((from, length))) {
        Ok(clip) => clip,
        Err(hr) => return hr,
    };
    let mut file = dest_file.lock().unwrap_or_else(|e| e.into_inner());
    if !file.editable() {
        return AVIERR_UNSUPPORTED;
    }
    let s = &file.streams[0];
    let Some(pos) = (at as u32)
        .checked_sub(s.dw_start)
        .filter(|&n| n <= s.dw_length)
    else {
        return AVIERR_BADPARAM;
    };
    let src = &insert.stream;
    if wave::has_markers(&s.extra) || (s.fcc_type != 0 && wave::has_markers(&src.extra)) {
        log::warn!("avifil32!EditStreamPaste: cannot remap cue positions in combined streams");
        return AVIERR_UNSUPPORTED;
    }
    if !matches!(src.fcc_type, FCC_VIDS | FCC_AUDS)
        || (s.fcc_type != 0
            && (s.fcc_type != src.fcc_type
                || s.fcc_handler != src.fcc_handler
                || s.dw_sample_size != src.dw_sample_size
                || (s.format != src.format && !palette::compatible(&s.format, &src.format))))
    {
        log::warn!(
            "avifil32!EditStreamPaste: incompatible stream kinds {:#x} and {:#x} or sample formats",
            s.fcc_type,
            src.fcc_type
        );
        return AVIERR_UNSUPPORTED;
    }
    let mut updated = Clip::like(if s.fcc_type == 0 { src } else { s }, s.dw_start);
    updated.stream.dw_edit_count = s.dw_edit_count;
    if let Err(hr) = updated
        .extend(s, &file.chunks, 0..pos)
        .and_then(|_| updated.extend(src, &insert.chunks, 0..src.dw_length))
        .and_then(|_| updated.extend(s, &file.chunks, pos..s.dw_length))
    {
        return hr;
    }
    let Storage::Editable(sources) = &mut file.storage else {
        return AVIERR_UNSUPPORTED;
    };
    for retained in &insert.sources {
        if !sources
            .iter()
            .any(|source| source.handle() == retained.handle())
        {
            sources.push(Arc::clone(retained));
        }
    }
    updated.replace(&mut file);
    count.write_unaligned(src.dw_length as i32);
    AVIERR_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn sample_stream() -> usize {
        let stream = AviStreamData {
            fcc_type: FCC_AUDS,
            fcc_handler: 0,
            dw_scale: 1,
            dw_rate: 8000,
            dw_start: 3,
            dw_length: 5,
            dw_sample_size: 2,
            dw_suggested_buffer_size: 6,
            index: vec![(0, 0), (1, 4)],
            byte_length: 10,
            format: vec![1, 0, 1, 0, 64, 31, 0, 0, 128, 62, 0, 0, 2, 0, 16, 0],
            ..Default::default()
        };
        let chunk = |bytes: &[u8]| AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: None,
            flags: AVIIF_KEYFRAME,
            data: Arc::new(bytes.to_vec()),
        };
        insert_stream(
            Arc::new(Mutex::new(AviFileState {
                backing: None,
                writable: false,
                dirty: false,
                flags: 0,
                streams: vec![stream],
                chunks: vec![chunk(b"0011"), chunk(b"223344")],
                layout: Default::default(),
                storage: Storage::File(Container::Avi),
            })),
            0,
        )
    }

    unsafe fn check_audio(stream: usize, expected: &[u8]) {
        let mut buffer = [0xeeu8; 32];
        let (mut bytes, mut samples) = (0, 0);
        assert_eq!(
            AVIStreamRead(
                stream,
                AVIStreamStart(stream),
                100,
                buffer.as_mut_ptr().add(1),
                30,
                &mut bytes,
                &mut samples
            ),
            AVIERR_OK
        );
        assert_eq!(bytes as usize, expected.len());
        assert_eq!(samples as usize, expected.len() / 2);
        assert_eq!(&buffer[1..1 + expected.len()], expected);
        assert_eq!((buffer[0], buffer[1 + expected.len()]), (0xee, 0xee));
    }

    #[test]
    fn metadata_edits_only_mutable_fields_and_handles_unaligned_wide_names() {
        let named: unsafe extern "win64" fn(usize, LPCSTR) -> i32 = EditStreamSetNameA;
        let info: unsafe extern "win64" fn(usize, *const u8, i32) -> i32 = EditStreamSetInfoA;
        assert_eq!(
            crate::lookup("avifil32.dll", "EditStreamSetInfo"),
            Some(info as *const ())
        );
        assert_eq!(
            crate::lookup("avifil32.dll", "EditStreamSetName"),
            Some(named as *const ())
        );
        let mut raw = [0u8; 206];
        let mut handle = [0xccu8; 10];
        unsafe {
            let out = handle.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(CreateEditableStream(out, 0), AVIERR_OK);
            let edit = out.read_unaligned();
            assert_eq!((handle[0], handle[9]), (0xcc, 0xcc));
            let ptr = raw.as_mut_ptr().add(1);
            assert_eq!(info(edit, null(), 139), AVIERR_BADSIZE);
            assert_eq!(info(edit, null(), 140), AVIERR_BADPARAM);
            assert_eq!(info(edit, 1usize as *const u8, 140), AVIERR_BADPARAM);
            assert_eq!(named(edit, 1usize as LPCSTR), AVIERR_BADPARAM);
            assert_eq!(EditStreamSetNameW(edit, 1usize as LPCWSTR), AVIERR_BADPARAM);
            assert_eq!(
                AVIStreamInfoA(edit, 1usize as *mut u8, 140),
                AVIERR_BADPARAM
            );
            assert_eq!(EditStreamSetInfoW(edit, ptr, 203), AVIERR_BADSIZE);
            assert_eq!(AVIStreamInfoA(edit, ptr, 140), AVIERR_OK);
            assert_eq!(read_le_u32(&raw, 1), Some(0));
            raw[1..5].copy_from_slice(b"vids");
            raw[17..21].copy_from_slice(&0x45671234u32.to_le_bytes());
            raw[21..25].copy_from_slice(&1u32.to_le_bytes());
            raw[25..29].copy_from_slice(&24u32.to_le_bytes());
            raw[29..33].copy_from_slice(&2u32.to_le_bytes());
            raw[33..37].copy_from_slice(&77u32.to_le_bytes());
            raw[45..49].copy_from_slice(&(-2i32).to_le_bytes());
            raw[53..57].copy_from_slice(&(-90000i32).to_le_bytes());
            raw[61..65].copy_from_slice(&100000i32.to_le_bytes());
            raw[77..81].copy_from_slice(b"abc\0");
            assert_eq!(info(edit, ptr, 140), AVIERR_OK);
            assert_eq!(AVIStreamInfoW(edit, ptr, 204), AVIERR_OK);
            assert_eq!(read_le_u32(&raw, 1), Some(0));
            assert_eq!(read_le_u32(&raw, 17), Some(0x45671234));
            assert_eq!(read_le_i32(&raw, 45), Some(-2));
            assert_eq!(read_le_i32(&raw, 53), Some(-90000));
            assert_eq!(read_le_i32(&raw, 61), Some(100000));
            assert_eq!(read_le_u32(&raw, 69), Some(1));
            assert_eq!(&raw[77..85], b"a\0b\0c\0\0\0");
            assert_eq!((AVIStreamStart(edit), AVIStreamLength(edit)), (2, 0));
            assert_eq!(EditStreamSetInfoW(edit, ptr, 204), AVIERR_OK);
            assert_eq!(named(edit, b"track\0".as_ptr()), AVIERR_OK);
            let text = [0u8, 0xa9, 3, 0, 0];
            assert_eq!(
                EditStreamSetNameW(edit, text.as_ptr().add(1).cast()),
                AVIERR_OK
            );
            assert_eq!(AVIStreamInfoA(edit, ptr, 140), AVIERR_OK);
            assert_eq!(&raw[77..80], "Ω\0".as_bytes());
            assert_eq!(read_le_u32(&raw, 69), Some(4));
            assert_eq!(AVIStreamRelease(edit), 0);
            assert_eq!(named(edit, b"x\0".as_ptr()), AVIERR_BADHANDLE);
        }
    }

    #[test]
    fn copy_cut_and_self_paste_preserve_pcm_boundaries_and_isolate_clones() {
        unsafe {
            let source = sample_stream();
            let (mut edit, mut duplicate) = (0, 0);
            assert_eq!(EditStreamClone(source, &mut duplicate), AVIERR_UNSUPPORTED);
            assert_eq!(
                EditStreamSetNameA(source, b"a\0".as_ptr()),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(CreateEditableStream(&mut edit, source), AVIERR_OK);
            assert_eq!(AVIStreamRelease(source), 1);
            assert_eq!(EditStreamClone(edit, &mut duplicate), AVIERR_OK);
            assert_ne!(edit, duplicate);
            let mut data = [0x5au8; 18];
            let at = data.as_mut_ptr().add(1).cast::<i32>();
            let count = data.as_mut_ptr().add(5).cast::<i32>();
            let out = data.as_mut_ptr().add(9).cast::<usize>();
            at.write_unaligned(4);
            count.write_unaligned(3);
            assert_eq!(EditStreamCut(edit, at, count, out), AVIERR_OK);
            assert_eq!((at.read_unaligned(), count.read_unaligned()), (4, 3));
            let cut = out.read_unaligned();
            assert_eq!(AVIStreamStart(cut), 0);
            check_audio(cut, b"112233");
            check_audio(edit, b"0044");
            check_audio(duplicate, b"0011223344");
            assert_eq!(EditStreamPaste(edit, at, count, cut, 1, -1), AVIERR_OK);
            assert_eq!(count.read_unaligned(), 2);
            check_audio(edit, b"00223344");
            at.write_unaligned(7);
            assert_eq!(EditStreamPaste(edit, at, count, edit, 3, 2), AVIERR_OK);
            check_audio(edit, b"002233440022");
            at.write_unaligned(8);
            count.write_unaligned(i32::MAX);
            assert_eq!(EditStreamCopy(edit, at, count, out), AVIERR_OK);
            assert_eq!(count.read_unaligned(), 1);
            let copy = out.read_unaligned();
            check_audio(copy, b"22");
            at.write_unaligned(12);
            assert_eq!(EditStreamCut(edit, at, count, out), AVIERR_BADPARAM);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                EditStreamPaste(edit, at, count, duplicate, 3, 1),
                AVIERR_BADPARAM
            );
            check_audio(edit, b"002233440022");
            at.write_unaligned(3);
            count.write_unaligned(2);
            assert_eq!(EditStreamCut(edit, at, count, null_mut()), AVIERR_OK);
            check_audio(edit, b"33440022");
            assert_eq!((data[0], data[17]), (0x5a, 0x5a));
            for handle in [cut, edit, copy, duplicate] {
                assert_eq!(AVIStreamRelease(handle), 0);
            }
            assert_eq!(AVIStreamAddRef(source), 0);
        }
    }

    #[test]
    fn dependent_frame_cuts_and_incompatible_pastes_are_atomic() {
        let mut stream = AviStreamData {
            fcc_handler: u32::from_le_bytes(*b"TEST"),
            dw_length: 2,
            byte_length: 8,
            format: vec![0; 40],
            index: vec![(0, 0), (1, 4)],
            ..Default::default()
        };
        stream.format[16..20].copy_from_slice(b"TEST");
        let chunk = |flags, bytes: &[u8]| AviChunk {
            stream_idx: 0,
            suffix: Some(*b"dc"),
            payload_offset: None,
            flags,
            data: Arc::new(bytes.to_vec()),
        };
        let edit = Clip {
            stream,
            chunks: vec![chunk(AVIIF_KEYFRAME, b"base"), chunk(0, b"diff")],
            sources: Vec::new(),
        }
        .publish();
        let incompatible = sample_stream();
        let (mut first, mut len, mut out) = (1, 1, usize::MAX);
        unsafe {
            assert_eq!(
                EditStreamCopy(edit, &mut first, &mut len, &mut out),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(out, 0);
            first = 0;
            assert_eq!(
                EditStreamCut(edit, &mut first, &mut len, &mut out),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(out, 0);
            assert_eq!(
                EditStreamPaste(edit, &mut first, &mut len, incompatible, 3, 1),
                AVIERR_UNSUPPORTED
            );
            assert_eq!((first, len, AVIStreamLength(edit)), (0, 1, 2));
            let mut bytes = [0; 4];
            assert_eq!(
                AVIStreamRead(edit, 1, 1, bytes.as_mut_ptr(), 4, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(&bytes, b"diff");
            assert_eq!(AVIStreamRelease(incompatible), 0);
            assert_eq!(AVIStreamRelease(edit), 0);
        }
    }

    #[test]
    fn temporary_file_keeps_original_stream_identity_and_rolls_back_failed_retains() {
        unsafe {
            let source = sample_stream();
            let (mut edit, mut file) = (0, 0);
            assert_eq!(CreateEditableStream(&mut edit, 0), AVIERR_OK);
            let (mut at, mut length) = (0, 0);
            assert_eq!(
                EditStreamPaste(edit, &mut at, &mut length, source, 4, 2),
                AVIERR_OK
            );
            check_audio(edit, b"1122");
            let mut handles = [0u8; 17];
            let list = handles.as_mut_ptr().add(1).cast::<usize>();
            list.write_unaligned(source);
            assert_eq!(AVIMakeFileFromStreams(&mut file, 2, list), AVIERR_BADHANDLE);
            assert_eq!(file, 0);
            assert_eq!(AVIStreamAddRef(source), 3);
            assert_eq!(AVIStreamRelease(source), 2);
            list.add(1).write_unaligned(edit);
            assert_eq!(AVIMakeFileFromStreams(&mut file, 2, list), AVIERR_OK);
            assert_eq!(AVIStreamRelease(source), 2);
            assert_eq!(AVIStreamRelease(edit), 1);
            let mut raw = [0u8; 108];
            assert_eq!(AVIFileInfoA(file, raw.as_mut_ptr(), 108), AVIERR_OK);
            assert_eq!(read_le_u32(&raw, 12), Some(2));
            assert_eq!(read_le_u32(&raw, 36), Some(5));
            let mut retained = 0;
            assert_eq!(
                AVIFileGetStream(file, &mut retained, FCC_VIDS, 0),
                AVIERR_NODATA
            );
            assert_eq!(
                AVIFileGetStream(file, &mut retained, FCC_AUDS, 1),
                AVIERR_OK
            );
            assert_eq!(retained, edit);
            assert_eq!(
                AVIFileWriteData(file, 123, b"x".as_ptr(), 1),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(AVIFileRelease(file), 0);
            check_audio(retained, b"1122");
            assert_eq!(AVIStreamRelease(retained), 0);
            assert_eq!(AVIStreamAddRef(source), 0);
        }
    }
}
