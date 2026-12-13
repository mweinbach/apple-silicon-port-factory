// Adapted from Wine 12.0-rc2 dlls/avifil32/api.c, avifile_private.h
// and include/vfw.h. Copyright 1999 Marcus Meissner,
// 2002-2003 Michael Günnewig, LGPL-2.1-or-later.
//! Save original samples, expand DIB frames or encode indexed RGB to MRLE. Validate
//! before touching the destination. Progress callbacks run without AVI locks.

use super::*;

const AVIERR_INTERNAL: i32 = 0x8004_4068u32 as i32;
const AVIERR_USERABORT: i32 = 0x8004_40c6u32 as i32;
const MAX_AVISTREAMS: i32 = 8;
const INTERLEAVE: u32 = 1;
const DATA_RATE: u32 = 2;
const KEYFRAMES: u32 = 4;

// Win64 AVICOMPRESSOPTIONS is 56 bytes with eight-byte pointer alignment.
#[repr(C)]
#[derive(Clone, Copy)]
struct Options {
    kind: u32,
    handler: u32,
    key_every: u32,
    quality: u32,
    bytes_per_second: u32,
    flags: u32,
    format: usize,
    format_len: u32,
    parameters: usize,
    parameter_len: u32,
    interleave_every: u32,
}
const _: () = assert!(std::mem::size_of::<Options>() == 56);
const _: () = assert!(std::mem::offset_of!(Options, parameters) == 40);

#[derive(Clone, Copy)]
pub(super) enum Encoding {
    Raw,
    Mrle { handler: u32, quality: u32 },
    Unpack { handler: u32 },
}

pub(super) fn options(
    address: usize,
    stream: &AviStreamData,
) -> Result<(Option<u32>, Encoding), i32> {
    if address == 0 {
        return Ok((None, Encoding::Raw));
    }
    let mut bytes = [0; 56];
    if !crate::crash::safe_read(address as u64, &mut bytes) {
        return Err(AVIERR_BADPARAM);
    }
    let opts = unsafe { bytes.as_ptr().cast::<Options>().read_unaligned() };
    if opts.kind != 0 && opts.kind != stream.fcc_type {
        return Err(AVIERR_BADPARAM);
    }
    if opts.flags & !(INTERLEAVE | DATA_RATE | KEYFRAMES | AVICOMPRESSF_VALID) != 0 {
        return Err(AVIERR_BADFLAGS);
    }
    // DIB, RGB and RAW are accepted only for a real uncompressed source.
    // A compressor request must not just relabel already encoded samples.
    let raw_video = stream.fcc_type == FCC_VIDS
        && (read_le_u32(&stream.format, 16) == Some(0)
            || (stream.format.is_empty()
                && stream.index.is_empty()
                && (matches!(stream.fcc_handler, 0 | FCC_DIB | FCC_RAW | FCC_RGB)
                    || rle::is_handler(stream.fcc_handler))));
    use crate::misc::msvfw32::{FCC_UYVY, FCC_YUY2};
    let mrle = raw_video && rle::is_handler(opts.handler);
    let rgb = matches!(opts.handler, FCC_DIB | FCC_RGB | FCC_RAW);
    let unpack = stream.fcc_type == FCC_VIDS
        && rgb
        && matches!(
            read_le_u32(&stream.format, 16),
            Some(rle::RLE4 | rle::RLE8 | FCC_YUY2 | FCC_UYVY)
        );
    if (opts.handler != 0 && !(raw_video && rgb) && !mrle && !unpack)
        || ((mrle || unpack)
            && (stream.dw_sample_size != 0 || stream.extra.iter().any(|e| e.id == *b"strd")))
        || opts.parameter_len != 0
        || opts.flags & DATA_RATE != 0
        || (opts.flags & KEYFRAMES != 0 && !raw_video && !unpack)
    {
        log::warn!(
            "avifil32!AVISave/AVIMakeCompressedStream: unsupported codec={:#x}, flags={:#x}, parameter bytes={}",
            opts.handler, opts.flags, opts.parameter_len
        );
        return Err(AVIERR_NOCOMPRESSOR);
    }
    if opts.format != 0 || opts.format_len != 0 {
        if opts.format == 0 || opts.format_len == 0 {
            return Err(AVIERR_BADPARAM);
        }
        if opts.format_len as usize != stream.format.len()
            || copy_avi_input(opts.format as *const u8, opts.format_len as usize)? != stream.format
        {
            log::warn!(
                "avifil32!AVISave/AVIMakeCompressedStream: requested format requires conversion"
            );
            return Err(AVIERR_NOCOMPRESSOR);
        }
    }
    let encoding = if mrle {
        // Independent lossless frames satisfy the maximum keyframe interval.
        // Use the 85% ICM default quality when the caller passes -1.
        let quality = match opts.quality {
            u32::MAX => 8500,
            value @ 0..=10_000 => value,
            _ => return Err(AVIERR_BADPARAM),
        };
        Encoding::Mrle {
            handler: opts.handler,
            quality,
        }
    } else if unpack {
        Encoding::Unpack {
            handler: opts.handler,
        }
    } else {
        Encoding::Raw
    };
    let every =
        (opts.flags & INTERLEAVE != 0 && stream.fcc_type != FCC_VIDS && opts.interleave_every != 0)
            .then_some(opts.interleave_every);
    Ok((every, encoding))
}

// Validate the complete list before releasing any storage. Guest option
// records can be unaligned, duplicated, or share format/parameter blocks.
// They may not own their own storage or any other record in this call.
pub(super) unsafe fn free_options(count: i32, array: *const *mut u8) -> Result<(), HRESULT> {
    use crate::kernel32::memory::inaccessible;
    if count < 0 || array.is_null() {
        return Err(AVIERR_BADPARAM);
    }
    let list = array as usize;
    let bytes = count as usize * std::mem::size_of::<usize>();
    if inaccessible(list, bytes, false).is_some() {
        return Err(AVIERR_BADPARAM);
    }
    let list_end = list.checked_add(bytes).ok_or(AVIERR_BADPARAM)?;
    let mut records = Vec::new();
    for i in 0..count as usize {
        let address =
            crate::crash::read_u64(array.wrapping_add(i) as u64).ok_or(AVIERR_BADPARAM)?;
        if address == 0 {
            continue;
        }
        let at = address as usize;
        let mut data = [0u8; 56];
        let end = at.checked_add(data.len()).ok_or(AVIERR_BADPARAM)?;
        if (at < list_end && list < end)
            || inaccessible(at, data.len(), true).is_some()
            || !crate::crash::safe_read(address, &mut data)
        {
            return Err(AVIERR_BADPARAM);
        }
        records.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        records.push((at, data.as_ptr().cast::<Options>().read_unaligned()));
    }
    records.sort_unstable_by_key(|r| r.0);
    records.dedup_by_key(|r| r.0);
    if records.windows(2).any(|r| r[0].0 + 56 > r[1].0) {
        return Err(AVIERR_BADPARAM);
    }
    let mut owned = Vec::new();
    for (_, opts) in &records {
        for ptr in [opts.parameters, opts.format] {
            if ptr == 0 {
                continue;
            }
            // Some callers prepopulate borrowed formats. Do not clear an
            // unowned field or send a foreign pointer to the native heap.
            let Some(size) = crate::heap::size(ptr as *mut c_void) else {
                continue;
            };
            let end = ptr.checked_add(size.max(1)).ok_or(AVIERR_BADPARAM)?;
            let next = records.partition_point(|r| r.0 + 56 <= ptr);
            if (ptr < list_end && list < end) || records.get(next).is_some_and(|r| r.0 < end) {
                return Err(AVIERR_BADPARAM);
            }
            owned.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
            owned.push(ptr);
        }
    }
    owned.sort_unstable();
    owned.dedup();
    let expected = owned.len();
    owned.retain(|&ptr| crate::heap::free(ptr as *mut c_void));
    for (at, opts) in records {
        let data = at as *mut u8;
        data.add(20)
            .cast::<u32>()
            .write_unaligned(opts.flags & !AVICOMPRESSF_VALID);
        for (field, ptr) in [(40, opts.parameters), (24, opts.format)] {
            if owned.binary_search(&ptr).is_ok() {
                data.add(field).cast::<usize>().write_unaligned(0);
                data.add(field + 8).cast::<u32>().write_unaligned(0);
            }
        }
    }
    if expected != owned.len() {
        return Err(AVIERR_MEMORY);
    }
    Ok(())
}

struct Progress {
    callback: usize,
    previous: Option<u32>,
}

impl Progress {
    unsafe fn update(&mut self, percent: u32) -> Result<(), i32> {
        if self.callback != 0 && self.previous != Some(percent) {
            self.previous = Some(percent);
            let abort = crate::call_guest8(self.callback, u64::from(percent), 0, 0, 0, 0, 0, 0, 0);
            if abort as u32 != 0 {
                return Err(AVIERR_USERABORT);
            }
        }
        Ok(())
    }
}

// A record is a window in the first video stream's clock (or seconds for
// audio-only files). Derive each boundary from the absolute rational clock,
// avoiding drift at nonintegral frame rates. Never loop over empty ticks.
struct Clock {
    scale: u128,
    rate: u128,
}

impl Clock {
    fn from_stream(s: &AviStreamData, video: Option<&AviStreamData>, every: u32) -> Self {
        let (scale, rate) = video.map_or((1, 1), |v| (v.dw_scale, v.dw_rate));
        Self {
            scale: u128::from(s.dw_scale) * u128::from(rate),
            rate: u128::from(s.dw_rate) * u128::from(scale) * u128::from(every),
        }
    }

    fn tick(&self, sample: u128) -> u128 {
        sample * self.scale / self.rate
    }

    fn first_at(&self, tick: u128) -> u128 {
        (tick * self.rate).div_ceil(self.scale)
    }
}

fn interleave(
    streams: &[AviStreamData],
    chunks: Vec<AviChunk>,
    every: u32,
) -> Result<(Vec<AviChunk>, metadata::Layout), i32> {
    let video = streams.iter().find(|s| s.fcc_type == FCC_VIDS);
    let clocks: Vec<_> = streams
        .iter()
        .map(|s| Clock::from_stream(s, video, every))
        .collect();
    let mut positions = vec![0u128; streams.len()];
    let mut timed = Vec::new();
    let mut total = 0u64;
    for block in chunks {
        let i = block.stream_idx;
        let s = &streams[i];
        let clock = &clocks[i];
        let unit = u128::from(s.dw_sample_size);
        let start = u128::from(s.dw_start);
        let mut from = 0usize;
        loop {
            let sample = if unit == 0 {
                positions[i]
            } else {
                positions[i] / unit
            };
            let tick = clock.tick(start + sample);
            let end = if unit == 0 {
                block.data.len()
            } else {
                let next = (clock.first_at(tick + 1) - start) * unit;
                from + (next - positions[i]).min((block.data.len() - from) as u128) as usize
            };
            let bytes = end - from;
            total += 24 + bytes as u64 + (bytes & 1) as u64;
            if total > u64::from(u32::MAX) {
                return Err(AVIERR_BADSIZE);
            }
            let data = if from == 0 && end == block.data.len() {
                Arc::clone(&block.data)
            } else {
                Arc::new(block.data[from..end].to_vec())
            };
            timed.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
            timed.push((
                tick,
                AviChunk {
                    stream_idx: i,
                    suffix: block.suffix,
                    payload_offset: None,
                    flags: block.flags,
                    data,
                },
            ));
            if !block.palette() {
                positions[i] += if unit == 0 { 1 } else { bytes as u128 };
            }
            if end == block.data.len() {
                break;
            }
            from = end;
        }
    }
    // Stable sorting preserves each stream's original order within a record.
    timed.sort_by_key(|&(tick, _)| tick);
    let mut chunks = Vec::new();
    chunks
        .try_reserve_exact(timed.len())
        .map_err(|_| AVIERR_MEMORY)?;
    let mut layout = metadata::Layout::default();
    let mut previous = None;
    for (tick, chunk) in timed {
        if previous != Some(tick) {
            layout.end_record(chunks.len())?;
            previous = Some(tick);
        }
        chunks.push(chunk);
    }
    Ok((chunks, layout))
}

unsafe fn render(
    name: &str,
    class: Guid,
    callback: usize,
    pairs: &[(usize, usize)],
) -> Result<(), i32> {
    let mut clips = Vec::new();
    let mut every = None;
    for &(handle, opts) in pairs {
        let clip = edit::snapshot(handle, false, None)?;
        let s = &clip.stream;
        if s.dw_rate == 0
            || s.dw_scale == 0
            || s.format.is_empty()
            || (s.fcc_type == FCC_VIDS && s.format.len() < 40)
            || (s.fcc_type == FCC_AUDS && s.format.len() < 16)
        {
            return Err(AVIERR_BADFORMAT);
        }
        if (s.dw_flags & AVISTREAMINFO_FORMATCHANGES != 0 && s.changes.is_empty())
            || s.extra
                .iter()
                .any(|chunk| metadata::has_offsets(&chunk.id, &chunk.payload))
        {
            return Err(AVIERR_UNSUPPORTED);
        }
        let (request, encoding) = options(opts, s)?;
        if request.is_some() && every.is_some() && every != request {
            return Err(AVIERR_BADPARAM);
        }
        every = every.or(request);
        clips.push((clip, encoding));
    }
    if let Some(first_video) = clips
        .iter()
        .position(|(clip, _)| clip.stream.fcc_type == FCC_VIDS)
    {
        clips.swap(0, first_video);
    }
    let mut progress = Progress {
        callback,
        previous: None,
    };
    progress.update(0)?;
    let total = clips.iter().try_fold(0u64, |n, (clip, _)| {
        n.checked_add(clip.stream.byte_length)
            .filter(|&size| size <= u64::from(u32::MAX))
            .ok_or(AVIERR_BADSIZE)
    })?;
    let mut done = 0u64;
    let mut streams = Vec::new();
    let mut chunks = Vec::new();
    for (index, (mut clip, encoding)) in clips.into_iter().enumerate() {
        if let Encoding::Unpack { handler } = encoding {
            frame::unpack_clip(&mut clip, handler, |bytes| {
                done += bytes as u64;
                if total != 0 {
                    progress.update((done * 99 / total) as u32)?;
                }
                Ok(())
            })?;
        }
        let stream = &mut clip.stream;
        stream.dw_initial_frames = 0;
        if let Encoding::Mrle { handler, quality } = encoding {
            rle::configure(&mut stream.format)?;
            stream.fcc_handler = handler;
            stream.dw_quality = quality;
            stream.byte_length = 0;
            stream.dw_suggested_buffer_size = 0;
            stream.index.clear();
        }
        chunks
            .try_reserve(clip.chunks.len())
            .map_err(|_| AVIERR_MEMORY)?;
        for mut chunk in clip.chunks {
            chunk.stream_idx = index;
            if !chunk.palette() && !matches!(encoding, Encoding::Unpack { .. }) {
                done += chunk.data.len() as u64;
                if let Encoding::Mrle { .. } = encoding {
                    let data = rle::encode(&stream.format, &chunk.data)?;
                    chunk.suffix = Some(*b"dc");
                    chunk.flags = AVIIF_KEYFRAME;
                    stream.index.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
                    stream.index.push((chunks.len(), stream.byte_length));
                    stream.byte_length += data.len() as u64;
                    if stream.byte_length > u64::from(u32::MAX) {
                        return Err(AVIERR_BADSIZE);
                    }
                    stream.dw_suggested_buffer_size =
                        stream.dw_suggested_buffer_size.max(data.len() as u32);
                    chunk.data = Arc::new(data);
                }
            }
            chunks.push(chunk);
            if total != 0 {
                progress.update((done * 99 / total) as u32)?;
            }
        }
        streams.push(clip.stream);
    }
    let container = Container::from_class(class);
    let bytes = if container == Some(Container::Wave) {
        wave::serialize(&streams, &chunks, &[])?
    } else {
        let (chunks, layout, flags) = if let Some(every) = every {
            let (chunks, layout) = interleave(&streams, chunks, every)?;
            (chunks, layout, AVIF_ISINTERLEAVED)
        } else {
            (chunks, metadata::Layout::default(), 0)
        };
        if container.is_none() {
            progress.update(100)?;
            return custom_file::save(name, &class, &streams, &chunks, &layout);
        }
        serialize_riff_avi(&streams, &chunks, &layout, flags)?
    };
    progress.update(100)?;
    let mut opened = guarded_open(name, OF_CREATE | OF_WRITE)?;
    write_file(&mut opened.file, &bytes)
}

pub(super) unsafe fn vector(
    name: *const u8,
    wide: bool,
    handler: *const u8,
    callback: usize,
    count: i32,
    streams: *const usize,
    opts: *const *const u8,
    stride: usize,
) -> i32 {
    if count <= 0 || streams.is_null() || opts.is_null() || name.is_null() {
        return AVIERR_BADPARAM;
    }
    if count >= MAX_AVISTREAMS {
        log::warn!("avifil32!AVISave: {count} streams exceed the VfW save limit");
        return AVIERR_INTERNAL;
    }
    let name = match guest_path(name as usize, wide) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    if name.is_empty() {
        return AVIERR_FILEOPEN;
    }
    let class = match Container::requested_class(&name, handler) {
        Ok(kind) => kind,
        Err(hr) => return hr,
    };
    let mut pairs = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let Some(handle) = crate::crash::read_u64(streams.wrapping_add(i * stride) as u64) else {
            return AVIERR_BADPARAM;
        };
        let Some(options) = crate::crash::read_u64(opts.wrapping_add(i * stride) as u64) else {
            return AVIERR_BADPARAM;
        };
        pairs.push((handle as usize, options as usize));
    }
    match render(&name, class, callback, &pairs) {
        Ok(()) => AVIERR_OK,
        Err(AVIERR_UNSUPPORTED) => {
            log::warn!(
                "avifil32!AVISave: unsupported output layout or source for {count} stream(s)"
            );
            AVIERR_UNSUPPORTED
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe fn variadic(slots: *const u64, wide: bool) -> i32 {
    // Win64 homes four fixed parameters, followed by stream/options pairs.
    // On ARM64 direct host calls only have the thunk's local 12 slots.
    let count = slots.add(3).read_unaligned() as i32;
    if count <= 0 {
        return AVIERR_BADPARAM;
    }
    if count >= MAX_AVISTREAMS {
        log::warn!("avifil32!AVISave: {count} streams exceed the VfW save limit");
        return AVIERR_INTERNAL;
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let (low, high) = crate::incoming_rsp();
        let available = if low != 0 && slots as u64 == low {
            high.saturating_sub(low) / 8
        } else {
            12
        };
        if 4 + 2 * count as u64 > available {
            return AVIERR_BADPARAM;
        }
    }
    vector(
        slots.read_unaligned() as *const u8,
        wide,
        slots.add(1).read_unaligned() as *const u8,
        slots.add(2).read_unaligned() as usize,
        count,
        slots.add(4).cast(),
        slots.add(5).cast(),
        2,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::ptr::{null, null_mut};

    thread_local! {
        static SEEN: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
        static CURRENT: Cell<usize> = const { Cell::new(0) };
        static ABORT: Cell<bool> = const { Cell::new(false) };
    }

    unsafe extern "win64" fn progress(percent: i32) -> BOOL {
        SEEN.with(|v| v.borrow_mut().push(percent));
        let stream = CURRENT.with(Cell::get);
        // Reenter the same object's registry and stream lock.
        if AVIStreamLength(stream) != 4 || (ABORT.with(Cell::get) && percent > 0) {
            TRUE
        } else {
            FALSE
        }
    }

    #[test]
    fn compressor_dialog_cancellation_is_nonmutating_and_free_checks_ownership() {
        let choose: unsafe extern "win64" fn(
            HWND,
            u32,
            i32,
            *const usize,
            *const *mut u8,
        ) -> isize = AVISaveOptions;
        let free: unsafe extern "win64" fn(i32, *const *mut u8) -> HRESULT = AVISaveOptionsFree;
        assert_eq!(
            crate::lookup("avifil32.dll", "AVISaveOptions"),
            Some(choose as *const ())
        );
        assert_eq!(
            crate::lookup("avifil32.dll", "AVISaveOptionsFree"),
            Some(free as *const ())
        );
        let mut raw = [0xabu8; 58];
        let mut options = [0u8; 17];
        let mut streams = [0u8; 9];
        let mut borrowed = [0x5au8; 8];
        unsafe {
            let opt = raw.as_mut_ptr().add(1);
            let list = options.as_mut_ptr().add(1).cast::<*mut u8>();
            list.write_unaligned(opt);
            let handles = streams.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                choose(null_mut(), 0, 0, handles, list),
                AVIERR_BADPARAM as isize
            );
            assert_eq!(
                choose(null_mut(), 0, 1, null(), list),
                AVIERR_BADPARAM as isize
            );
            assert_eq!(
                choose(null_mut(), 0, 1, handles, list),
                AVIERR_BADHANDLE as isize
            );
            assert_eq!(CreateEditableStream(handles, 0), S_OK);
            let owned = crate::heap::alloc(16, true);
            assert!(!owned.is_null());
            opt.add(20)
                .cast::<u32>()
                .write_unaligned(INTERLEAVE | AVICOMPRESSF_VALID);
            opt.add(24).cast::<*mut c_void>().write_unaligned(owned);
            opt.add(32).cast::<u32>().write_unaligned(16);
            opt.add(40)
                .cast::<*mut u8>()
                .write_unaligned(borrowed.as_mut_ptr());
            opt.add(48).cast::<u32>().write_unaligned(8);
            let before = raw;
            assert_eq!(choose(null_mut(), 0, 1, handles, list), 0);
            assert_eq!(choose(null_mut(), 7, 1, handles, list), 0);
            assert_eq!(before, raw);
            assert_eq!(free(-1, list), AVIERR_BADPARAM);
            assert_eq!(free(1, null()), AVIERR_BADPARAM);
            assert_eq!(free(0, list), S_OK);
            assert_eq!(before, raw);
            assert_eq!(free(2, list), S_OK);
            assert_eq!(read_le_u32(&raw, 21), Some(INTERLEAVE));
            assert_eq!(&raw[25..37], &[0; 12]);
            assert_eq!(&raw[37..], &before[37..]);
            assert_eq!(borrowed, [0x5a; 8]);
            let released = raw;
            assert_eq!(free(1, list), S_OK);
            assert_eq!(released, raw);
            let same = crate::heap::alloc(8, true);
            assert!(!same.is_null());
            for field in [24, 40] {
                opt.add(field).cast::<*mut c_void>().write_unaligned(same);
                opt.add(field + 8).cast::<u32>().write_unaligned(8);
            }
            assert_eq!(free(1, list), S_OK);
            assert_eq!(&raw[25..37], &[0; 12]);
            assert_eq!(&raw[41..53], &[0; 12]);
            assert_eq!((raw[0], raw[57]), (0xab, 0xab));
            assert_eq!(AVIStreamRelease(handles.read_unaligned()), 0);
        }
    }

    #[test]
    fn free_options_deduplicates_across_records_and_preflights_overlapping_storage() {
        unsafe {
            let mut buffer = [0u8; 116];
            let first = buffer.as_mut_ptr().add(1);
            let second = buffer.as_mut_ptr().add(59);
            let shared = crate::heap::alloc(12, true);
            assert!(!shared.is_null());
            for (record, field) in [(first, 24), (second, 40)] {
                record
                    .add(20)
                    .cast::<u32>()
                    .write_unaligned(AVICOMPRESSF_VALID);
                record
                    .add(field)
                    .cast::<*mut c_void>()
                    .write_unaligned(shared);
                record.add(field + 8).cast::<u32>().write_unaligned(12);
            }
            let before = buffer;
            for bad in [first.add(2), 1usize as *mut u8] {
                let list = [bad, first, second];
                assert_eq!(AVISaveOptionsFree(3, list.as_ptr()), AVIERR_BADPARAM);
                assert_eq!(buffer, before);
                assert!(crate::heap::is_ours(shared));
            }
            let list = [first, second, first];
            assert_eq!(AVISaveOptionsFree(3, list.as_ptr()), S_OK);
            assert_eq!(buffer, [0; 116]);
            let other = crate::heap::alloc(64, true).cast::<u8>();
            assert!(!other.is_null());
            first.add(24).cast::<*mut u8>().write_unaligned(other);
            let list = [first, other.add(1)];
            assert_eq!(AVISaveOptionsFree(2, list.as_ptr()), AVIERR_BADPARAM);
            assert_eq!(first.add(24).cast::<*mut u8>().read_unaligned(), other);
            assert!(crate::heap::free(other.cast()));
        }
    }

    #[test]
    fn dib_save_converts_both_packed_yuv_orders_and_rejects_a_short_picture() {
        let root = std::env::temp_dir().join(format!("win32_avi_yuv_save_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviYuvSave", &root);
        let target = root.join("result.avi");
        let out = b"V:\\AviYuvSave\\result.avi\0";
        let mut request = [0u8; 56];
        request[..8].copy_from_slice(b"vidsDIB ");
        for (handler, pixels) in [
            (*b"YUY2", [16, 128, 235, 128]),
            (*b"UYVY", [128, 16, 128, 235]),
        ] {
            let file = open_avi_file(r"V:\AviYuvSave\yuv.avi", OF_CREATE, null()).unwrap();
            let mut fields = [0u8; 140];
            fields[..4].copy_from_slice(b"vids");
            fields[4..8].copy_from_slice(&handler);
            fields[20] = 1;
            fields[24] = 24;
            let mut video = 0;
            let mut image = [0; 40];
            image[0] = 40;
            image[4] = 2;
            image[8] = 1;
            image[12] = 1;
            image[14] = 16;
            image[16..20].copy_from_slice(&handler);
            unsafe {
                assert_eq!(
                    AVIFileCreateStreamA(file, &mut video, fields.as_ptr()),
                    S_OK
                );
                assert_eq!(AVIStreamSetFormat(video, 0, image.as_ptr(), 40), S_OK);
                assert_eq!(
                    AVIStreamWrite(
                        video,
                        3,
                        1,
                        pixels.as_ptr(),
                        4,
                        AVIIF_KEYFRAME,
                        null_mut(),
                        null_mut()
                    ),
                    S_OK
                );
                let mut alias = 9;
                assert_eq!(
                    AVIMakeCompressedStream(&mut alias, video, request.as_ptr(), null()),
                    AVIERR_NOCOMPRESSOR
                );
                assert_eq!(alias, 0);
                assert_eq!(
                    AVISaveVA(out.as_ptr(), null(), 0, 1, &video, &request.as_ptr()),
                    S_OK
                );
                let good = std::fs::read(&target).unwrap();
                let movie = parse_riff_avi(&good).unwrap();
                assert_eq!(movie.streams[0].dw_start, 3);
                assert_eq!(movie.streams[0].dw_length, 1);
                assert_eq!(read_le_u16(&movie.streams[0].format, 14), Some(24));
                assert_eq!(read_le_u32(&movie.streams[0].format, 16), Some(0));
                assert_eq!(
                    movie.chunks[0].data.as_slice(),
                    [0, 0, 0, 255, 255, 255, 0, 0]
                );
                assert_eq!(
                    AVIStreamWrite(
                        video,
                        -1,
                        1,
                        pixels.as_ptr(),
                        3,
                        AVIIF_KEYFRAME,
                        null_mut(),
                        null_mut()
                    ),
                    S_OK
                );
                assert_eq!(
                    AVISaveVA(out.as_ptr(), null(), 0, 1, &video, &request.as_ptr()),
                    AVIERR_BADFORMAT
                );
                assert_eq!(std::fs::read(&target).unwrap(), good);
                assert_eq!(AVIStreamRelease(video), 0);
                assert_eq!(AVIFileRelease(file), 0);
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn vector_and_varargs_save_interleaved_audio_and_dib_with_abort_and_errors() {
        let root = std::env::temp_dir().join(format!("win32_avi_save_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviSave", &root);
        let path = crate::strings::to_wide_z(r"V:\AviSave\out.avi");
        let ascii = b"V:\\AviSave\\out.avi\0";
        let target = root.join("out.avi");
        let callback = progress as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        let mut video_fields = [0u8; 140];
        video_fields[0..4].copy_from_slice(b"vids");
        video_fields[4..8].copy_from_slice(b"DIB ");
        video_fields[20..24].copy_from_slice(&1u32.to_le_bytes());
        video_fields[24..28].copy_from_slice(&2u32.to_le_bytes());
        let mut audio_fields = video_fields;
        audio_fields[0..4].copy_from_slice(b"auds");
        audio_fields[4..8].fill(0);
        audio_fields[24..28].copy_from_slice(&4u32.to_le_bytes());
        let mut bitmap = [0u8; 40];
        bitmap[..4].copy_from_slice(&40u32.to_le_bytes());
        bitmap[4..8].copy_from_slice(&1u32.to_le_bytes());
        bitmap[8..12].copy_from_slice(&1u32.to_le_bytes());
        bitmap[12..16].copy_from_slice(&[1, 0, 24, 0]);
        bitmap[20..24].copy_from_slice(&4u32.to_le_bytes());
        let pcm = [1, 0, 1, 0, 4, 0, 0, 0, 4, 0, 0, 0, 1, 0, 8, 0];
        let mut options = [0u8; 57];
        options[1..5].copy_from_slice(b"auds");
        options[21..25].copy_from_slice(&INTERLEAVE.to_le_bytes());
        options[53..57].copy_from_slice(&1u32.to_le_bytes());
        let (mut file, mut audio, mut video) = (0, 0, 0);
        let save: unsafe extern "win64" fn(
            LPCSTR,
            *const u8,
            usize,
            i32,
            *const usize,
            *const *const u8,
        ) -> i32 = AVISaveVA;
        assert_eq!(
            crate::lookup("avifil32.dll", "AVISaveV"),
            Some(save as *const ())
        );
        assert_eq!(
            crate::lookup("avifil32.dll", "AVISave"),
            Some(AVISaveA as *const ())
        );
        unsafe {
            assert_eq!(
                AVIFileOpenA(
                    &mut file,
                    b"V:\\AviSave\\in.avi\0".as_ptr(),
                    OF_CREATE,
                    null()
                ),
                AVIERR_OK
            );
            assert_eq!(
                AVIFileCreateStreamA(file, &mut audio, audio_fields.as_ptr()),
                AVIERR_OK
            );
            assert_eq!(
                AVIFileCreateStreamA(file, &mut video, video_fields.as_ptr()),
                AVIERR_OK
            );
            assert_eq!(AVIStreamSetFormat(audio, 0, pcm.as_ptr(), 16), AVIERR_OK);
            assert_eq!(AVIStreamSetFormat(video, 0, bitmap.as_ptr(), 40), AVIERR_OK);
            let tag = u32::from_le_bytes(*b"strd");
            assert_eq!(
                AVIStreamWriteData(video, tag, b"foo".as_ptr(), 3),
                AVIERR_OK
            );
            assert_eq!(
                AVIStreamWrite(
                    audio,
                    -1,
                    4,
                    b"ABCD".as_ptr(),
                    4,
                    AVIIF_KEYFRAME,
                    null_mut(),
                    null_mut()
                ),
                AVIERR_OK
            );
            for data in [b"0123", b"4567"] {
                assert_eq!(
                    AVIStreamWrite(
                        video,
                        -1,
                        1,
                        data.as_ptr(),
                        4,
                        AVIIF_KEYFRAME,
                        null_mut(),
                        null_mut()
                    ),
                    AVIERR_OK
                );
            }
            assert_eq!(AVIFileRelease(file), 0);
            let mut arrays = [0u8; 33];
            let streams = arrays.as_mut_ptr().add(1).cast::<usize>();
            let opts = arrays.as_mut_ptr().add(17).cast::<*const u8>();
            streams.write_unaligned(audio);
            streams.add(1).write_unaligned(video);
            opts.write_unaligned(options.as_ptr().add(1));
            opts.add(1).write_unaligned(null());
            std::fs::write(&target, b"unchanged").unwrap();
            assert_eq!(
                save(ascii.as_ptr(), null(), 0, 0, streams, opts),
                AVIERR_BADPARAM
            );
            assert_eq!(
                save(ascii.as_ptr(), null(), 0, MAX_AVISTREAMS, streams, opts),
                AVIERR_INTERNAL
            );
            options[5..9].copy_from_slice(b"XVID");
            assert_eq!(
                save(ascii.as_ptr(), null(), 0, 2, streams, opts),
                AVIERR_NOCOMPRESSOR
            );
            options[5..9].fill(0);
            options[21..25].copy_from_slice(&0x100u32.to_le_bytes());
            assert_eq!(
                save(ascii.as_ptr(), null(), 0, 2, streams, opts),
                AVIERR_BADFLAGS
            );
            options[21..25].copy_from_slice(&INTERLEAVE.to_le_bytes());
            let mut different = pcm;
            different[0] = 3;
            options[25..33].copy_from_slice(&(different.as_ptr() as usize).to_le_bytes());
            options[33..37].copy_from_slice(&16u32.to_le_bytes());
            assert_eq!(
                save(ascii.as_ptr(), null(), 0, 2, streams, opts),
                AVIERR_NOCOMPRESSOR
            );
            options[25..37].fill(0);
            streams.add(1).write_unaligned(0);
            assert_eq!(
                save(ascii.as_ptr(), null(), 0, 2, streams, opts),
                AVIERR_BADHANDLE
            );
            streams.add(1).write_unaligned(video);
            ABORT.with(|flag| flag.set(true));
            CURRENT.with(|h| h.set(audio));
            assert_eq!(
                save(ascii.as_ptr(), null(), callback, 2, streams, opts),
                AVIERR_USERABORT
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"unchanged");
            ABORT.with(|flag| flag.set(false));
            SEEN.with(|v| v.borrow_mut().clear());
            assert_eq!(
                AVISaveVW(path.as_ptr(), null(), callback, 2, streams, opts),
                AVIERR_OK
            );
            let seen = SEEN.with(|v| v.take());
            assert_eq!(seen.first(), Some(&0));
            assert_eq!(seen.last(), Some(&100));
            assert!(seen.windows(2).all(|v| v[0] < v[1]));
            let bytes = std::fs::read(&target).unwrap();
            let parsed = parse_riff_avi(&bytes).unwrap();
            assert_eq!(parsed.streams[0].fcc_type, FCC_VIDS);
            // Two four-byte video frames and four one-byte PCM blocks per
            // second. The record headers and RIFF padding are not samples.
            assert_eq!(parsed.layout.main.max_bytes_per_sec, 12);
            assert_eq!(parsed.layout.main.suggested_buffer, 34);
            assert_eq!(parsed.streams[0].extra[0].payload, b"foo");
            assert_eq!(parsed.streams[1].dw_length, 4);
            assert_eq!(parsed.layout.records, [0..2, 2..4]);
            assert_eq!(parsed.idx1_count, 4);
            let tracks = inspect_avi(&bytes).unwrap();
            assert_eq!(tracks.len(), 2);
            assert_eq!(tracks[0].format, bitmap);
            assert_eq!(tracks[1].format, pcm);
            for (track, payloads) in tracks.iter().zip([[&b"0123"[..], b"4567"], [b"AB", b"CD"]]) {
                assert_eq!(track.frames.len(), 2);
                for (frame, payload) in track.frames.iter().zip(payloads) {
                    assert_eq!(&bytes[frame.offset..frame.offset + frame.length], payload);
                }
            }
            let blocks: Vec<_> = parsed.chunks.iter().map(|c| c.data.as_slice()).collect();
            assert_eq!(blocks, [&b"0123"[..], b"AB", b"4567", b"CD"]);
            let mut raw = [0u8; 65];
            let slots = raw.as_mut_ptr().add(1).cast::<u64>();
            for (n, arg) in [
                ascii.as_ptr() as u64,
                0,
                0,
                0xdead_beef_0000_0002,
                audio as u64,
                options.as_ptr().add(1) as u64,
                video as u64,
                0,
            ]
            .into_iter()
            .enumerate()
            {
                slots.add(n).write_unaligned(arg);
            }
            assert_eq!(save_ansi(slots), AVIERR_OK);
            assert_eq!(std::fs::read(&target).unwrap(), bytes);
            slots.write_unaligned(path.as_ptr() as u64);
            slots.add(5).write_unaligned(0);
            assert_eq!(save_wide(slots), AVIERR_OK);
            let plain = parse_riff_avi(&std::fs::read(&target).unwrap()).unwrap();
            assert_eq!(plain.flags & AVIF_ISINTERLEAVED, 0);
            assert_eq!(plain.chunks.len(), 3);
            assert_eq!(plain.chunks[2].data.as_slice(), b"ABCD");
            assert_eq!(AVIStreamRelease(video), 0);
            assert_eq!(AVIStreamRelease(audio), 0);
            CURRENT.with(|h| h.set(0));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
