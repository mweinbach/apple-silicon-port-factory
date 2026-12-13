// Adapted from Wine 12.0-rc2 dlls/avifil32/api.c and include/vfw.h.
// Copyright 1999 Marcus Meissner, 2002-2003 Michael Günnewig,
// LGPL-2.1-or-later.
//! An explicitly registered in-process handler owns the samples and
//! implements IAVIStream. Keep one COM reference in the native registry.
//! Clone only the Arc under that lock, so even a reentrant guest Release
//! cannot invalidate a call in progress or deadlock the stream registry.

use super::*;
use crate::com::{com_call_slot_raw, ComPtr};

pub(super) unsafe fn create(
    out: *mut usize,
    first: isize,
    second: isize,
    clsid: *const Guid,
) -> HRESULT {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    if clsid.is_null() {
        log::warn!("avifil32!AVIStreamCreate: an in-process stream class is required");
        return AVIERR_UNSUPPORTED;
    }
    let mut bytes = [0; 16];
    if !crate::crash::safe_read(clsid as u64, &mut bytes) {
        return AVIERR_BADPARAM;
    }
    let class = Guid::from_bytes(bytes);
    let handler = match activate(&class, &IID_AVI_STREAM) {
        Ok(handler) => handler,
        Err(hr) => return hr,
    };
    let hr = call(&handler, 3, &[first as u64, second as u64]);
    if hr >= 0 {
        out.write_unaligned(wrap_stream(handler));
    }
    hr
}

pub(super) unsafe fn activate(class: &Guid, iid: &Guid) -> Result<ComPtr, HRESULT> {
    let mut raw = std::ptr::null_mut();
    let hr = crate::misc::ole32::CoCreateInstance(
        std::ptr::from_ref(class).cast(),
        std::ptr::null_mut(),
        3, // CLSCTX_INPROC
        std::ptr::from_ref(iid).cast(),
        &mut raw,
    );
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)
}

pub(super) fn wrap_stream(handler: ComPtr) -> usize {
    if AVI_STREAMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&handler.as_usize())
    {
        return handler.into_raw() as usize;
    }
    register_target(StreamTarget::Handler(Arc::new(handler)))
}

fn get(handle: usize) -> Option<Arc<ComPtr>> {
    let streams = AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    match &streams.get(&handle)?.target {
        StreamTarget::Handler(handler) => Some(Arc::clone(handler)),
        StreamTarget::Native { .. } => None,
    }
}

pub(super) fn unsupported(handle: usize) -> HRESULT {
    if get(handle).is_some() {
        log::warn!(
            "avifil32!AVIMakeCompressedStream: external source needs an explicit compressor"
        );
        AVIERR_UNSUPPORTED
    } else {
        AVIERR_BADHANDLE
    }
}

pub(super) unsafe fn call(handler: &ComPtr, slot: usize, arguments: &[u64]) -> HRESULT {
    com_call_slot_raw(handler.as_ptr(), slot, arguments)
        .map(|hr| hr as HRESULT)
        .unwrap_or_else(|| {
            log::warn!("avifil32: guest COM handler has no method at slot {slot}");
            E_NOTIMPL
        })
}

pub(super) unsafe fn invoke(handle: usize, slot: usize, arguments: &[u64]) -> HRESULT {
    let Some(handler) = get(handle) else {
        return AVIERR_BADHANDLE;
    };
    call(&handler, slot, arguments)
}

pub(super) unsafe fn find(handle: usize, position: i32, flags: u32) -> i32 {
    let Some(handler) = get(handle) else {
        return -1;
    };
    com_call_slot_raw(handler.as_ptr(), 5, &[position as u64, flags as u64])
        .map(|v| v as i32)
        .unwrap_or(-1)
}

pub(super) unsafe fn check_streaming(handle: usize) -> Result<(), HRESULT> {
    if let Some(handler) = get(handle) {
        handler.query_interface(&interfaces::IID_AVI_STREAMING)?;
    }
    Ok(())
}

pub(super) unsafe fn streaming(handle: usize, slot: usize, args: &[u64]) -> HRESULT {
    let Some(handler) = get(handle) else {
        return AVIERR_BADHANDLE;
    };
    match handler.query_interface(&interfaces::IID_AVI_STREAMING) {
        Ok(streaming) => call(&streaming, slot, args),
        // VfW streaming is an optional optimization. A handler with no
        // IAVIStreaming interface continues with regular synchronous reads.
        Err(E_NOINTERFACE) => AVIERR_OK,
        Err(hr) => hr,
    }
}

unsafe fn read_header(handler: &ComPtr) -> Result<[u32; 51], HRESULT> {
    // Native handlers may expect aligned storage even if guest output is odd.
    let mut header = [0u32; 51];
    let hr = call(handler, 4, &[header.as_mut_ptr() as u64, 204]);
    if hr < 0 {
        return Err(hr);
    }
    Ok(header)
}

pub(super) unsafe fn info(handle: usize, out: *mut u8, capacity: i32, wide: bool) -> HRESULT {
    let Some(handler) = get(handle) else {
        return AVIERR_BADHANDLE;
    };
    if wide {
        return call(&handler, 4, &[out as u64, capacity as u64]);
    }
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    if capacity < 140 {
        return AVIERR_BADSIZE;
    }
    let header = match read_header(&handler) {
        Ok(header) => header,
        Err(hr) => return hr,
    };
    let name = crate::strings::read_wide_z(header.as_ptr().add(19).cast(), 64);
    write_info(out, capacity, false, &header[..19], name.as_bytes())
}

pub(super) unsafe fn with_header<T>(
    handle: usize,
    read: impl Fn(&AviStreamData) -> T,
) -> Option<T> {
    if let Some(result) = with_stream(handle, |_, s| read(s)) {
        return Some(result);
    }
    let handler = get(handle)?;
    let header = read_header(&handler).ok()?;
    Some(read(&decode_header(&header)))
}

unsafe fn decode_header(header: &[u32; 51]) -> AviStreamData {
    AviStreamData {
        fcc_type: header[0],
        fcc_handler: header[1],
        dw_flags: header[2],
        w_priority: header[4] as u16,
        w_language: (header[4] >> 16) as u16,
        dw_scale: header[5],
        dw_rate: header[6],
        dw_start: header[7],
        dw_length: header[8],
        dw_initial_frames: header[9],
        dw_suggested_buffer_size: header[10],
        dw_quality: header[11],
        dw_sample_size: header[12],
        rc_frame: std::array::from_fn(|i| header[13 + i] as i32),
        dw_edit_count: header[17],
        name: edit::read_name(header.as_ptr().add(19).cast(), true),
        ..Default::default()
    }
}

// External streams can participate in native edits and AVISave when every
// sample is independent and its size follows from the public format. Never
// infer key frames from an arbitrary compressed bitstream.
pub(super) unsafe fn snapshot(
    handle: usize,
    selection: Option<(i32, i32)>,
) -> Result<(AviStreamData, Vec<AviChunk>), HRESULT> {
    let handler = get(handle).ok_or(AVIERR_BADHANDLE)?;
    let header = read_header(&handler)?;
    if header[18] != 0 || header[2] & AVISTREAMINFO_FORMATCHANGES != 0 {
        return Err(AVIERR_UNSUPPORTED);
    }
    let mut stream = decode_header(&header);
    let range = edit::selected_range(&stream, selection)?;
    let first = stream
        .dw_start
        .checked_add(range.start)
        .ok_or(AVIERR_BADSIZE)?;
    let mut remaining = range.end - range.start;
    if first > i32::MAX as u32 || u64::from(first) + u64::from(remaining) > 1 + i32::MAX as u64 {
        return Err(AVIERR_BADSIZE);
    }
    // Only BITMAPINFOHEADER plus an optional 256-color table, or
    // WAVEFORMATEX with a WORD-sized extension, are supported here.
    let limit = match stream.fcc_type {
        FCC_VIDS => 40 + 256 * 4,
        FCC_AUDS => 18 + i32::from(u16::MAX),
        _ => return Err(AVIERR_UNSUPPORTED),
    };
    let mut length = 0i32;
    let format_len = std::ptr::addr_of_mut!(length) as u64;
    let hr = call(&handler, 6, &[first as u64, 0, format_len]);
    if hr < 0 {
        return Err(hr);
    }
    if length <= 0 || length > limit {
        return Err(AVIERR_BADFORMAT);
    }
    stream.format.resize(length as usize, 0);
    let hr = call(
        &handler,
        6,
        &[first as u64, stream.format.as_mut_ptr() as u64, format_len],
    );
    if hr < 0 {
        return Err(hr);
    }
    if length as usize != stream.format.len() {
        return Err(AVIERR_BADFORMAT);
    }
    let unit = if stream.fcc_type == FCC_AUDS {
        let (_, block) = wave::clock(&stream.format)?;
        if stream.dw_sample_size != block {
            return Err(AVIERR_BADFORMAT);
        }
        block
    } else {
        let size = frame::sample_size(&stream).ok_or(AVIERR_UNSUPPORTED)?;
        if stream.dw_sample_size != 0 && stream.dw_sample_size != size {
            return Err(AVIERR_BADFORMAT);
        }
        stream.width = read_le_i32(&stream.format, 4)
            .ok_or(AVIERR_BADFORMAT)?
            .unsigned_abs();
        stream.height = read_le_i32(&stream.format, 8)
            .ok_or(AVIERR_BADFORMAT)?
            .unsigned_abs();
        size
    };
    if unit > i32::MAX as u32 || u64::from(unit) * u64::from(remaining) > u64::from(u32::MAX) {
        return Err(AVIERR_BADSIZE);
    }
    let batch = if stream.fcc_type == FCC_VIDS {
        1
    } else {
        (64 * 1024 / unit).max(1)
    };
    let mut chunks = Vec::new();
    stream.dw_length = remaining;
    while remaining != 0 {
        let count = remaining.min(batch);
        let capacity = unit * count;
        let mut block = Vec::new();
        block
            .try_reserve_exact(capacity as usize)
            .map_err(|_| AVIERR_MEMORY)?;
        block.resize(capacity as usize, 0u8);
        let mut bytes = 0i32;
        let mut samples = 0i32;
        let pos = first + (stream.dw_length - remaining);
        let hr = call(
            &handler,
            8,
            &[
                pos as u64,
                count as u64,
                block.as_mut_ptr() as u64,
                capacity as u64,
                std::ptr::addr_of_mut!(bytes) as u64,
                std::ptr::addr_of_mut!(samples) as u64,
            ],
        );
        if hr < 0 {
            return Err(hr);
        }
        if samples <= 0
            || samples as u32 > count
            || bytes < 0
            || bytes as u32 != samples as u32 * unit
        {
            return Err(AVIERR_FILEREAD);
        }
        block.truncate(bytes as usize);
        stream.index.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        chunks.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        stream.index.push((chunks.len(), stream.byte_length));
        stream.byte_length += bytes as u64;
        stream.dw_suggested_buffer_size = stream.dw_suggested_buffer_size.max(bytes as u32);
        chunks.push(AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: None,
            flags: AVIIF_KEYFRAME,
            data: Arc::new(block),
        });
        remaining -= samples as u32;
    }
    Ok((stream, chunks))
}

pub(super) unsafe fn frame_reader(
    handle: usize,
    wanted: *const crate::misc::msvfw32::BitmapInfoHeader,
) -> *mut c_void {
    let Some(handler) = get(handle) else {
        return std::ptr::null_mut();
    };
    match handler.query_interface(&IID_GET_FRAME) {
        Ok(reader) => {
            if call(&reader, 6, &[wanted as u64, 0, 0, 0, u64::MAX, u64::MAX]) < 0 {
                return std::ptr::null_mut();
            }
            return reader.into_raw();
        }
        Err(E_NOINTERFACE) => {}
        Err(_) => return std::ptr::null_mut(),
    }
    let mut temporary = 0;
    if CreateEditableStream(&mut temporary, handle) < 0 {
        return std::ptr::null_mut();
    }
    let reader = frame::open(temporary, wanted);
    AVIStreamRelease(temporary);
    reader
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_qi, com_release, qi_helper, register_vtable_once, ComObj,
        IID_IClassFactory,
    };
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    type Object = ComObj<Arc<AtomicU32>>;
    const CLASS: Guid = guid("22a39df7-10d0-4001-b127-e826df198132");

    unsafe extern "win64" fn factory_qi(
        this: *mut Object,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn stream_qi(
        this: *mut Object,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_AVI_STREAM])
    }

    unsafe extern "win64" fn init(this: *mut Object, first: isize, second: isize) -> HRESULT {
        if first != 0 && (first, second) == COMPRESS_ARGS.with(|a| a.get()) {
            return if AVIStreamLength(first as usize) == 40 {
                S_OK
            } else {
                E_INVALIDARG
            };
        }
        if first != -91 || second != i32::MIN as isize {
            return AVIERR_BADPARAM;
        }
        Object::inner(this).fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn header(_this: *mut Object, out: *mut u8, cap: i32) -> HRESULT {
        if AVI_STREAMS.try_lock().is_err() {
            return E_FAIL;
        }
        let mut words = [0u32; 19];
        words[0] = FCC_VIDS;
        words[5..9].copy_from_slice(&[1, 25, 5, 40]);
        write_info(out, cap, true, &words, b"external")
    }

    thread_local! {
        static COMPRESS_ARGS: std::cell::Cell<(isize,isize)> = const {std::cell::Cell::new((0,0))};
        static SHORT_READ: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    }

    unsafe extern "win64" fn read_format(
        _this: *mut Object,
        pos: i32,
        data: *mut u8,
        len: *mut i32,
    ) -> HRESULT {
        if !(5..45).contains(&pos) || len.is_null() {
            return AVIERR_BADPARAM;
        }
        if !data.is_null() {
            if len.read_unaligned() < 40 {
                return AVIERR_BUFFERTOOSMALL;
            }
            data.write_bytes(0, 40);
            for (i, v) in [(0, 40u32), (4, 1), (8, 1), (12, 0x0018_0001), (20, 4)] {
                data.add(i).cast::<u32>().write_unaligned(v);
            }
        }
        len.write_unaligned(40);
        S_OK
    }

    unsafe extern "win64" fn read(
        _this: *mut Object,
        pos: i32,
        count: i32,
        data: *mut u8,
        capacity: i32,
        bytes: *mut i32,
        samples: *mut i32,
    ) -> HRESULT {
        if !(5..45).contains(&pos) || count != 1 || capacity != 4 || data.is_null() {
            return AVIERR_BADPARAM;
        }
        data.cast::<u32>().write_unaligned(pos as u32);
        bytes.write_unaligned(if pos == 6 && SHORT_READ.with(|s| s.get()) {
            3
        } else {
            4
        });
        samples.write_unaligned(1);
        S_OK
    }

    unsafe extern "win64" fn write(
        _this: *mut Object,
        pos: i32,
        count: i32,
        data: *const u8,
        length: i32,
        flags: u32,
        samples: *mut i32,
        bytes: *mut i32,
    ) -> HRESULT {
        if (pos, count, length, flags) != (-1, 1, 2, AVIIF_KEYFRAME)
            || data.read() != 7
            || data.add(1).read() != 8
        {
            return E_INVALIDARG;
        }
        samples.write_unaligned(count);
        bytes.write_unaligned(length);
        S_OK
    }

    unsafe extern "win64" fn construct(
        this: *mut Object,
        outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return E_INVALIDARG;
        }
        static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut table = [0; 14];
            table[0] = stream_qi as *const () as usize;
            table[1] = com_add_ref::<Arc<AtomicU32>> as *const () as usize;
            table[2] = com_release::<Arc<AtomicU32>> as *const () as usize;
            table[3] = init as *const () as usize;
            table[4] = header as *const () as usize;
            table[6] = read_format as *const () as usize;
            table[8] = read as *const () as usize;
            table[9] = write as *const () as usize;
            table
        });
        let object = Object::new(table, Arc::clone(Object::inner(this)));
        let hr = stream_qi(object, iid, out);
        Object::release(object);
        hr
    }

    #[test]
    fn registered_handler_receives_signed_long_params_and_releases_on_create_failure() {
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<Arc<AtomicU32>> as *const () as usize,
                com_release::<Arc<AtomicU32>> as *const () as usize,
                construct as *const () as usize,
                0,
            ]
        });
        let created = Arc::new(AtomicU32::new(0));
        let factory = Object::new(table, Arc::clone(&created));
        let call: unsafe extern "win64" fn(*mut usize, i32, i32, *const Guid) -> HRESULT =
            AVIStreamCreate;
        assert_eq!(
            crate::lookup("avifil32.dll", "AVIStreamCreate"),
            Some(call as *const ())
        );
        unsafe {
            AVIFileInit();
            assert!(crate::misc::ole32::ole_initialized());
            let mut cookie = 0;
            assert_eq!(
                CoRegisterClassObject(CLASS.to_bytes().as_ptr(), factory.cast(), 1, 1, &mut cookie),
                S_OK
            );
            Object::release(factory);
            let mut raw = [0xabu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(call(null_mut(), 0, 0, &CLASS), AVIERR_BADPARAM);
            assert_eq!(call(out, 0, 0, null()), AVIERR_UNSUPPORTED);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(call(out, 0, 0, &CLASS), AVIERR_BADPARAM);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(Arc::strong_count(&created), 2);
            assert_eq!(call(out, -91, i32::MIN, &CLASS), S_OK);
            let stream = out.read_unaligned();
            let mut adapter = 0;
            let options = [0u8; 56];
            COMPRESS_ARGS.with(|a| a.set((stream as isize, options.as_ptr() as isize)));
            let hr = AVIMakeCompressedStream(
                &mut adapter,
                stream,
                options.as_ptr(),
                (&CLASS as *const Guid).cast(),
            );
            COMPRESS_ARGS.with(|a| a.set((0, 0)));
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            assert_eq!(hr, S_OK);
            assert_ne!(adapter, stream);
            assert_eq!(AVIStreamRelease(adapter), 0);
            assert_ne!(stream, 0);
            assert_eq!((raw[0], raw[9]), (0xab, 0xab));
            assert_eq!(created.load(Ordering::SeqCst), 1);
            assert_eq!(Arc::strong_count(&created), 2);
            let mut result = [0xcc; 142];
            let info = result.as_mut_ptr().add(1);
            assert_eq!(AVIStreamInfoA(stream, info, 140), S_OK);
            assert_eq!(&result[77..86], b"external\0");
            assert_eq!((result[0], result[141]), (0xcc, 0xcc));
            assert_eq!(AVIStreamStart(stream), 5);
            assert_eq!(AVIStreamLength(stream), 40);
            assert_eq!(AVIStreamSampleToTime(stream, 25), 1000);
            assert_eq!(AVIStreamTimeToSample(stream, 1400), 35);
            let mut iface = null_mut();
            assert_eq!(
                com_call_qi(
                    stream as *mut c_void,
                    &interfaces::IID_AVI_STREAMING,
                    &mut iface
                ),
                E_NOINTERFACE
            );
            assert!(iface.is_null());
            assert_eq!(AVIStreamBeginStreaming(stream, 0, -1, 1000), S_OK);
            let mut counts = [0xccu8; 10];
            let samples = counts.as_mut_ptr().add(1).cast::<i32>();
            let bytes = samples.add(1);
            assert_eq!(
                AVIStreamWrite(
                    stream,
                    -1,
                    1,
                    [7, 8].as_ptr(),
                    2,
                    AVIIF_KEYFRAME,
                    samples,
                    bytes
                ),
                S_OK
            );
            assert_eq!((samples.read_unaligned(), bytes.read_unaligned()), (1, 2));
            assert_eq!((counts[0], counts[9]), (0xcc, 0xcc));
            let mut editable = 0;
            SHORT_READ.with(|s| s.set(true));
            assert_eq!(CreateEditableStream(&mut editable, stream), AVIERR_FILEREAD);
            SHORT_READ.with(|s| s.set(false));
            assert_eq!(editable, 0);
            assert_eq!(CreateEditableStream(&mut editable, stream), S_OK);
            let mut sample = [0; 4];
            assert_eq!(
                AVIStreamRead(
                    editable,
                    44,
                    1,
                    sample.as_mut_ptr(),
                    4,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(sample, [44, 0, 0, 0]);
            assert_eq!(AVIStreamRelease(editable), 0);
            let mut temp = 0;
            assert_eq!(AVIMakeFileFromStreams(&mut temp, 1, &stream), S_OK);
            let mut duplicate = 0;
            assert_eq!(AVIFileGetStream(temp, &mut duplicate, FCC_VIDS, 0), S_OK);
            assert_eq!(duplicate, stream);
            assert_eq!(AVIStreamRelease(duplicate), 2);
            assert_eq!(AVIFileRelease(temp), 0);
            let reader = AVIStreamGetFrameOpen(stream, null());
            assert!(!reader.is_null());
            let picture = AVIStreamGetFrame(reader, 10).cast::<u8>();
            assert!(!picture.is_null());
            assert_eq!(picture.add(40).read(), 10);
            assert_eq!(AVIStreamGetFrameClose(reader), 0);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(Arc::strong_count(&created), 1);
            assert_eq!(AVIStreamInfoA(stream, info, 140), AVIERR_BADHANDLE);
            AVIFileExit();
        }
    }
}
