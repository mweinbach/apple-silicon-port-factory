// Adapted from Wine 12.0-rc2 dlls/avifil32/api.c and include/vfw.h,
// Copyright 1999 Marcus Meissner, 2002-2003 Michael Günnewig,
// LGPL-2.1-or-later.
//! Caller-selected in-process file classes own their file access. The
//! native registry holds the created object, without opening another file
//! or guessing the class's format from its extension.

use super::*;
use crate::com::ComPtr;

unsafe fn load_class(name: &str, mode: u32, class: &Guid) -> Result<ComPtr, HRESULT> {
    let file = handler::activate(class, &IID_AVI_FILE)?;
    let persist = file.query_interface(&persist::IID_PERSIST_FILE)?;
    let wide = crate::strings::to_wide_z(name);
    let flags = if mode & OF_CREATE != 0 {
        mode | OF_WRITE
    } else {
        mode
    };
    let hr = handler::call(&persist, 5, &[wide.as_ptr() as u64, u64::from(flags)]);
    if hr < 0 {
        return Err(hr);
    }
    Ok(file)
}

pub(super) unsafe fn open(name: &str, mode: u32, class: &Guid) -> Result<usize, HRESULT> {
    let file = load_class(name, mode, class)?;
    Ok(register_file(FileTarget::Handler(Arc::new(file))))
}

pub(super) fn get(file: usize) -> Option<Arc<ComPtr>> {
    let files = AVI_FILES.lock().unwrap_or_else(|e| e.into_inner());
    match &files.get(&file)?.target {
        FileTarget::Handler(handler) => Some(Arc::clone(handler)),
        FileTarget::Native(_) => None,
    }
}

pub(super) unsafe fn invoke(file: usize, slot: usize, args: &[u64]) -> HRESULT {
    let Some(handler) = get(file) else {
        return AVIERR_BADHANDLE;
    };
    handler::call(&handler, slot, args)
}

pub(super) unsafe fn persist(file: usize, slot: usize, args: &[u64]) -> HRESULT {
    let Some(handler) = get(file) else {
        return AVIERR_BADHANDLE;
    };
    match handler.query_interface(&persist::IID_PERSIST_FILE) {
        Ok(object) => handler::call(&object, slot, args),
        Err(hr) => hr,
    }
}

pub(super) unsafe fn info(file: usize, out: *mut u8, capacity: i32, wide: bool) -> HRESULT {
    let Some(handler) = get(file) else {
        return AVIERR_BADHANDLE;
    };
    if wide {
        return handler::call(&handler, 3, &[out as u64, capacity as u64]);
    }
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    if capacity < 108 {
        return AVIERR_BADSIZE;
    }
    let mut header = [0u32; 43];
    let hr = handler::call(&handler, 3, &[header.as_mut_ptr() as u64, 172]);
    if hr < 0 {
        return hr;
    }
    let name = crate::strings::read_wide_z(header.as_ptr().add(11).cast(), 64);
    let written = write_info(out, capacity, false, &header[..11], name.as_bytes());
    if written < 0 {
        written
    } else {
        hr
    }
}

// The file's stream result carries a COM reference. A native stream returned
// from a guest handler must keep its own identity and reference count.
unsafe fn take_stream(out: *mut usize, raw: *mut c_void, hr: HRESULT) -> HRESULT {
    if hr < 0 {
        return hr;
    }
    let Some(object) = ComPtr::from_raw(raw) else {
        return AVIERR_NODATA;
    };
    out.write_unaligned(handler::wrap_stream(object));
    hr
}

pub(super) unsafe fn stream(file: usize, out: *mut usize, kind: u32, ordinal: i32) -> HRESULT {
    let Some(handler) = get(file) else {
        return AVIERR_BADHANDLE;
    };
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    let mut raw = std::ptr::null_mut::<c_void>();
    let hr = handler::call(
        &handler,
        4,
        &[
            std::ptr::addr_of_mut!(raw) as u64,
            u64::from(kind),
            ordinal as u64,
        ],
    );
    take_stream(out, raw, hr)
}

pub(super) unsafe fn create_stream(
    file: usize,
    out: *mut usize,
    info: *const u8,
    wide: bool,
) -> HRESULT {
    let Some(handler) = get(file) else {
        return AVIERR_BADHANDLE;
    };
    let mut converted = [0u32; 51];
    let input = if wide {
        info
    } else {
        let mut fields = [0u8; 140];
        if !crate::crash::safe_read(info as u64, &mut fields) {
            return AVIERR_BADPARAM;
        }
        let words = fields.as_ptr().cast::<[u32; 19]>().read_unaligned();
        let hr = write_info(
            converted.as_mut_ptr().cast(),
            204,
            true,
            &words,
            &fields[76..],
        );
        if hr < 0 {
            return hr;
        }
        converted.as_ptr().cast()
    };
    let mut raw = std::ptr::null_mut::<c_void>();
    let hr = handler::call(
        &handler,
        5,
        &[std::ptr::addr_of_mut!(raw) as u64, input as u64],
    );
    take_stream(out, raw, hr)
}

fn check(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

// Use mutable call buffers. An in-process codec must never receive a pointer
// into the immutable sample data shared by edit snapshots.
struct Writer {
    stream: ComPtr,
    format: Vec<u8>,
    next: u32,
}

impl Writer {
    unsafe fn create(file: &ComPtr, source: &AviStreamData) -> Result<Self, HRESULT> {
        let mut info = [0u32; 51];
        let mut header = source.info_words(false);
        // Timed palette changes will be submitted through SetFormat.
        header[2] &= !AVISTREAMINFO_FORMATCHANGES;
        header[18] = 0;
        check(write_info(
            info.as_mut_ptr().cast(),
            204,
            true,
            &header,
            &source.name,
        ))?;
        let mut raw = std::ptr::null_mut::<c_void>();
        check(handler::call(
            file,
            5,
            &[std::ptr::addr_of_mut!(raw) as u64, info.as_mut_ptr() as u64],
        ))?;
        let stream = ComPtr::from_raw(raw).ok_or(AVIERR_FILEWRITE)?;
        let mut format = source.format.clone();
        check(handler::call(
            &stream,
            7,
            &[0, format.as_mut_ptr() as u64, format.len() as u64],
        ))?;
        for extra in &source.extra {
            let mut data = extra.payload.clone();
            check(handler::call(
                &stream,
                12,
                &[
                    u32::from_le_bytes(extra.id) as u64,
                    data.as_mut_ptr() as u64,
                    data.len() as u64,
                ],
            ))?;
        }
        Ok(Self {
            stream,
            format: source.format.clone(),
            next: source.dw_start,
        })
    }

    unsafe fn write(
        &mut self,
        source: &AviStreamData,
        chunk: &AviChunk,
        work: &mut Vec<u8>,
    ) -> Result<(), HRESULT> {
        work.clear();
        if chunk.palette() {
            palette::apply(&mut self.format, &chunk.data)?;
            work.extend_from_slice(&self.format);
            return check(handler::call(
                &self.stream,
                7,
                &[
                    self.next as u64,
                    work.as_mut_ptr() as u64,
                    work.len() as u64,
                ],
            ));
        }
        work.extend_from_slice(&chunk.data);
        let count = if source.dw_sample_size == 0 {
            1
        } else {
            (work.len() as u32) / source.dw_sample_size
        };
        let (mut samples, mut bytes) = (0i32, 0i32);
        check(handler::call(
            &self.stream,
            9,
            &[
                u64::MAX,
                count as u64,
                work.as_mut_ptr() as u64,
                work.len() as u64,
                chunk.flags as u64,
                std::ptr::addr_of_mut!(samples) as u64,
                std::ptr::addr_of_mut!(bytes) as u64,
            ],
        ))?;
        if samples != count as i32 || bytes != work.len() as i32 {
            return Err(AVIERR_FILEWRITE);
        }
        self.next = self.next.checked_add(count).ok_or(AVIERR_BADSIZE)?;
        Ok(())
    }
}

pub(super) unsafe fn save(
    name: &str,
    class: &Guid,
    streams: &[AviStreamData],
    chunks: &[AviChunk],
    layout: &metadata::Layout,
) -> Result<(), HRESULT> {
    let mut largest = 0;
    for s in streams {
        if s.dw_start
            .checked_add(s.dw_length)
            .is_none_or(|n| n > i32::MAX as u32)
            || s.format.len() > i32::MAX as usize
            || s.extra.iter().any(|e| e.payload.len() > i32::MAX as usize)
        {
            return Err(AVIERR_BADSIZE);
        }
        largest = largest.max(s.format.len());
    }
    for c in chunks {
        let s = streams.get(c.stream_idx).ok_or(AVIERR_BADFORMAT)?;
        if c.data.len() > i32::MAX as usize {
            return Err(AVIERR_BADSIZE);
        }
        if s.dw_sample_size != 0 && c.data.len() % s.dw_sample_size as usize != 0 {
            log::warn!("avifil32!AVISave: custom output requires complete sample blocks");
            return Err(AVIERR_UNSUPPORTED);
        }
        largest = largest.max(c.data.len());
    }
    let mut work = Vec::new();
    work.try_reserve_exact(largest).map_err(|_| AVIERR_MEMORY)?;
    let file = load_class(name, OF_CREATE | OF_WRITE | 0x10, class)?;
    let mut writers = Vec::with_capacity(streams.len());
    for s in streams {
        writers.push(Writer::create(&file, s)?);
    }
    let mut records = layout.ranges(chunks.len()).peekable();
    for (i, c) in chunks.iter().enumerate() {
        writers[c.stream_idx].write(&streams[c.stream_idx], c, &mut work)?;
        if records.peek().is_some_and(|r| r.end == i + 1) {
            check(handler::call(&file, 8, &[]))?;
            records.next();
        }
    }
    if writers
        .iter()
        .zip(streams)
        .any(|(writer, s)| writer.next != s.dw_start + s.dw_length)
    {
        return Err(AVIERR_FILEWRITE);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, qi_helper,
        register_vtable_once, ComObj, IID_IClassFactory, IID_IUnknown,
    };
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::OnceLock;

    const CLASS: Guid = guid("8a4610a4-31a1-4b8e-81f7-5aa19192b8f9");
    const TAG: u32 = u32::from_le_bytes(*b"note");
    struct Probe {
        stream: AtomicUsize,
        metadata: Mutex<Vec<u8>>,
        records: AtomicU32,
    }
    type Object = ComObj<Arc<Probe>>;

    unsafe extern "win64" fn factory_qi(
        this: *mut Object,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn persist_qi(
        this: *mut Object,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[persist::IID_PERSIST_FILE])
    }

    unsafe extern "win64" fn load(_this: *mut Object, name: LPCWSTR, flags: u32) -> HRESULT {
        if AVI_FILES.try_lock().is_err() {
            return E_FAIL;
        }
        if crate::strings::from_wide(name) != "input.virtual" {
            return AVIERR_FILEOPEN;
        }
        if flags & OF_CREATE != 0 && flags & OF_WRITE == 0 {
            return AVIERR_BADFLAGS;
        }
        S_OK
    }

    unsafe extern "win64" fn class(_this: *mut Object, out: *mut Guid) -> HRESULT {
        out.write_unaligned(CLASS);
        S_OK
    }

    unsafe extern "win64" fn file_qi(
        this: *mut Object,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if crate::com::read_guid(iid) != Some(persist::IID_PERSIST_FILE) {
            return qi_helper(this, iid, out, &[IID_AVI_FILE]);
        }
        static TABLE: OnceLock<[usize; 9]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                persist_qi as *const () as usize,
                com_add_ref::<Arc<Probe>> as *const () as usize,
                com_release::<Arc<Probe>> as *const () as usize,
                class as *const () as usize,
                0,
                load as *const () as usize,
                0,
                0,
                0,
            ]
        });
        out.write_unaligned(Object::new(table, Arc::clone(Object::inner(this))).cast());
        S_OK
    }

    unsafe extern "win64" fn describe(_this: *mut Object, out: *mut u8, capacity: i32) -> HRESULT {
        if AVI_FILES.try_lock().is_err() {
            return E_FAIL;
        }
        let mut header = [0u32; 11];
        header[3] = 1;
        write_info(out, capacity, true, &header, b"class handler")
    }

    unsafe extern "win64" fn get_stream(
        this: *mut Object,
        out: *mut usize,
        kind: u32,
        ordinal: i32,
    ) -> HRESULT {
        if ordinal != 0 || kind != FCC_VIDS {
            return AVIERR_NODATA;
        }
        let stream = Object::inner(this).stream.load(Ordering::SeqCst);
        if AVIStreamAddRef(stream) == 0 {
            return AVIERR_BADHANDLE;
        }
        out.write_unaligned(stream);
        S_OK
    }

    unsafe extern "win64" fn create(
        this: *mut Object,
        out: *mut usize,
        input: *const u8,
    ) -> HRESULT {
        if input.cast::<u32>().read_unaligned() != FCC_VIDS
            || input.add(32).cast::<u32>().read_unaligned() != 4
            || crate::strings::read_wide_z(input.add(76).cast(), 64) != "name"
        {
            return AVIERR_BADFORMAT;
        }
        get_stream(this, out, FCC_VIDS, 0)
    }

    unsafe extern "win64" fn write(
        this: *mut Object,
        tag: u32,
        bytes: *const u8,
        size: i32,
    ) -> HRESULT {
        if tag != TAG || bytes.is_null() || size < 0 {
            return AVIERR_BADPARAM;
        }
        let Ok(data) = copy_avi_input(bytes, size as usize) else {
            return AVIERR_BADPARAM;
        };
        *Object::inner(this).metadata.lock().unwrap() = data;
        S_OK
    }

    unsafe extern "win64" fn read(
        this: *mut Object,
        tag: u32,
        out: *mut u8,
        size: *mut i32,
    ) -> HRESULT {
        let data = Object::inner(this).metadata.lock().unwrap();
        if tag != TAG
            || out.is_null()
            || size.is_null()
            || size.read_unaligned() < data.len() as i32
        {
            return AVIERR_BADPARAM;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
        size.write_unaligned(data.len() as i32);
        S_OK
    }

    unsafe extern "win64" fn end(this: *mut Object) -> HRESULT {
        Object::inner(this).records.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn delete(_this: *mut Object, kind: u32, index: i32) -> HRESULT {
        if kind == FCC_VIDS && index == 3 {
            AVIERR_READONLY
        } else {
            E_INVALIDARG
        }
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
        static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                file_qi as *const () as usize,
                com_add_ref::<Arc<Probe>> as *const () as usize,
                com_release::<Arc<Probe>> as *const () as usize,
                describe as *const () as usize,
                get_stream as *const () as usize,
                create as *const () as usize,
                write as *const () as usize,
                read as *const () as usize,
                end as *const () as usize,
                delete as *const () as usize,
            ]
        });
        let object = Object::new(table, Arc::clone(Object::inner(this)));
        let hr = file_qi(object, iid, out);
        Object::release(object);
        hr
    }

    unsafe fn exercise_custom_save(probe: &Probe, name: &[u16], clsid: *const u8) {
        let root = std::env::temp_dir().join(format!("win32_avi_custom_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviCustom", &root);
        let source = open_avi_file(r"V:\AviCustom\in.avi", OF_CREATE, null()).unwrap();
        let target = open_avi_file(r"V:\AviCustom\out.avi", OF_CREATE, null()).unwrap();
        let mut info = [0; 140];
        info[..8].copy_from_slice(b"vidsDIB ");
        info[20..24].copy_from_slice(&1u32.to_le_bytes());
        info[24..28].copy_from_slice(&25u32.to_le_bytes());
        info[76..80].copy_from_slice(b"name");
        let (mut input, mut output) = (0, 0);
        assert_eq!(
            AVIFileCreateStreamA(source, &mut input, info.as_ptr()),
            S_OK
        );
        assert_eq!(
            AVIFileCreateStreamA(target, &mut output, info.as_ptr()),
            S_OK
        );
        let mut format = [0u8; 48];
        format[..4].copy_from_slice(&40u32.to_le_bytes());
        format[4..8].copy_from_slice(&1u32.to_le_bytes());
        format[8..12].copy_from_slice(&1u32.to_le_bytes());
        format[12..16].copy_from_slice(&[1, 0, 8, 0]);
        format[20..24].copy_from_slice(&4u32.to_le_bytes());
        format[32..36].copy_from_slice(&2u32.to_le_bytes());
        for n in 0..4 {
            if n == 0 || n == 2 {
                format[44] = n as u8;
                assert_eq!(AVIStreamSetFormat(input, n, format.as_ptr(), 48), S_OK);
            }
            let data = [(n % 2) as u8, 0, 0, 0];
            assert_eq!(
                AVIStreamWrite(
                    input,
                    n,
                    1,
                    data.as_ptr(),
                    4,
                    AVIIF_KEYFRAME,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
        }
        let tag = u32::from_le_bytes(*b"strd");
        assert_eq!(AVIStreamWriteData(input, tag, b"abc".as_ptr(), 3), S_OK);
        // The first target is an editable stream which rejects SetFormat.
        assert_eq!(
            AVISaveVW(name.as_ptr(), clsid, 0, 1, &input, [null()].as_ptr()),
            AVIERR_UNSUPPORTED
        );
        let original = probe.stream.swap(output, Ordering::SeqCst);
        assert_eq!(
            AVISaveVW(name.as_ptr(), clsid, 0, 1, &input, [null()].as_ptr()),
            S_OK
        );
        probe.stream.store(original, Ordering::SeqCst);
        assert_eq!(AVIStreamLength(output), 4);
        let mut buf = [0u8; 48];
        let mut len = 48;
        assert_eq!(
            AVIStreamReadFormat(output, 3, buf.as_mut_ptr(), &mut len),
            S_OK
        );
        assert_eq!(buf, format);
        assert_eq!(
            AVIStreamReadFormat(output, 1, buf.as_mut_ptr(), &mut len),
            S_OK
        );
        assert_eq!(buf[44], 0);
        assert_eq!(
            AVIStreamReadData(output, tag, buf.as_mut_ptr(), &mut len),
            S_OK
        );
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(
            AVIStreamRead(output, 3, 1, buf.as_mut_ptr(), 4, null_mut(), null_mut()),
            S_OK
        );
        assert_eq!(&buf[..4], &[1, 0, 0, 0]);
        assert_eq!(AVIStreamRelease(output), 0);
        assert_eq!(AVIStreamRelease(input), 0);
        assert_eq!(AVIFileRelease(target), 0);
        assert_eq!(AVIFileRelease(source), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn custom_file_uses_persist_load_and_preserves_native_stream_identity() {
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<Arc<Probe>> as *const () as usize,
                com_release::<Arc<Probe>> as *const () as usize,
                construct as *const () as usize,
                0,
            ]
        });
        unsafe {
            let mut stream = 0;
            assert_eq!(CreateEditableStream(&mut stream, 0), S_OK);
            let probe = Arc::new(Probe {
                stream: AtomicUsize::new(stream),
                metadata: Mutex::new(Vec::new()),
                records: AtomicU32::new(0),
            });
            let factory = Object::new(table, Arc::clone(&probe));
            let mut cookie = 0;
            let mut id = [0xddu8; 18];
            id[1..17].copy_from_slice(&CLASS.to_bytes());
            let clsid = id.as_ptr().add(1);
            assert_eq!(
                CoRegisterClassObject(CLASS.to_bytes().as_ptr(), factory.cast(), 1, 1, &mut cookie),
                S_OK
            );
            Object::release(factory);

            let mut file = 1;
            assert_eq!(
                AVIFileOpenA(&mut file, b"bad.virtual\0".as_ptr(), OF_CREATE, clsid),
                AVIERR_FILEOPEN
            );
            assert_eq!(file, 0);
            assert_eq!(Arc::strong_count(&probe), 2);
            let name = crate::strings::to_wide_z("input.virtual");
            assert_eq!(
                AVIFileOpenW(&mut file, name.as_ptr(), OF_CREATE, clsid),
                S_OK
            );
            assert_eq!(Arc::strong_count(&probe), 3);
            let mut object = null_mut();
            assert_eq!(
                com_call_qi(file as *mut c_void, &persist::IID_PERSIST_FILE, &mut object),
                S_OK
            );
            let mut class_id = [0u8; 16];
            assert_eq!(
                com_call_slot(object, 3, class_id.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(class_id, CLASS.to_bytes());
            let mut identity = null_mut();
            assert_eq!(com_call_qi(object, &IID_IUnknown, &mut identity), S_OK);
            assert_eq!(identity as usize, file);
            assert_eq!(com_call_release(identity), 2);
            assert_eq!(com_call_release(object), 1);
            let mut info = [0xccu8; 110];
            let data = info.as_mut_ptr().add(1);
            assert_eq!(AVIFileInfoA(file, data, 107), AVIERR_BADSIZE);
            assert_eq!(AVIFileInfoA(file, data, 108), S_OK);
            assert_eq!(&info[45..59], b"class handler\0");
            assert_eq!(read_le_u32(&info, 13), Some(1));
            assert_eq!((info[0], info[109]), (0xcc, 0xcc));
            assert_eq!(AVIFileWriteData(file, TAG, b"odd".as_ptr(), 3), S_OK);
            let mut size = 3;
            assert_eq!(AVIFileReadData(file, TAG, data, &mut size), S_OK);
            assert_eq!(&info[1..4], b"odd");
            assert_eq!(AVIFileEndRecord(file), S_OK);
            assert_eq!(probe.records.load(Ordering::SeqCst), 1);
            assert_eq!(
                com_call_slot(file as *mut c_void, 9, FCC_VIDS as u64, 3, 0),
                AVIERR_READONLY
            );

            let mut buffer = [0xaau8; 10];
            let result = buffer.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(AVIFileGetStream(file, result, FCC_VIDS, 1), AVIERR_NODATA);
            assert_eq!(result.read_unaligned(), 0);
            assert_eq!(AVIFileGetStream(file, result, FCC_VIDS, 0), S_OK);
            assert_eq!(result.read_unaligned(), stream);
            let mut fields = [0u8; 141];
            fields[1..5].copy_from_slice(b"vids");
            fields[33..37].copy_from_slice(&4u32.to_le_bytes());
            fields[77..81].copy_from_slice(b"name");
            assert_eq!(
                AVIFileCreateStreamA(file, result, fields.as_ptr().add(1)),
                S_OK
            );
            assert_eq!(result.read_unaligned(), stream);
            assert_eq!(AVIFileRelease(file), 0);
            assert_eq!(AVIStreamRelease(stream), 2);
            assert_eq!(AVIStreamRelease(stream), 1);
            assert_eq!(
                AVIStreamOpenFromFileW(result, name.as_ptr(), FCC_VIDS, 0, 0, clsid),
                S_OK
            );
            assert_eq!(result.read_unaligned(), stream);
            assert_eq!((buffer[0], buffer[9]), (0xaa, 0xaa));
            assert_eq!(AVIStreamRelease(stream), 1);
            exercise_custom_save(&probe, &name, clsid);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            assert_eq!(Arc::strong_count(&probe), 1);
            assert_eq!(
                AVIFileGetStream(file, null_mut(), FCC_VIDS, 0),
                AVIERR_BADHANDLE
            );
            assert_eq!(AVIFileCreateStreamA(file, result, null()), AVIERR_BADPARAM);
        }
    }
}
