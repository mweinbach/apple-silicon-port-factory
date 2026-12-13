//! File and IStream-backed IMFByteStream objects. Based on Wine 12.0-rc2
//! dlls/mfplat/main.c (Copyright 2014 Austin English) and include/mfobjects.idl,
//! LGPL-2.1-or-later. Each byte stream owns a separate logical cursor.

mod file;
mod index;
mod io;
mod wrapper;

pub use file::{MFCreateFile, MFCreateTempFile};
pub(in crate::misc) use index::{create_index, Reader};
pub use io::{MFBeginCreateFile, MFCancelCreateFile, MFEndCreateFile};
pub use wrapper::MFCreateMFByteStreamWrapper;

use super::attributes::{fill_attr_slots, AttrHeader, AttrStore};
use super::{IID_IMFAttributes, IID_IMFGetService, MF_E_INVALIDREQUEST, MF_E_UNSUPPORTED_SERVICE};
use crate::com::{
    com_call_slot, guid, read_guid, register_vtable, ComPtr, Guid, IID_IStream, IID_IUnknown,
};
use crate::misc::mfreadwrite::IID_IMFByteStream;
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FILETIME, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const CAN_READ: u32 = 1;
const CAN_WRITE: u32 = 2;
const CAN_SEEK: u32 = 4;
const LOCAL: u32 = 0x800;
const CANCEL_PENDING: u32 = 1;
const MF_E_OPERATION_CANCELLED: HRESULT = 0xc00d_36edu32 as HRESULT;
const ORIGIN_NAME: Guid = guid("fc358288-3cb6-460c-a424-b6681260375a");
const LAST_MODIFIED_TIME: Guid = guid("fc35828b-3cb6-460c-a424-b6681260375a");

// Win64 STATSTG, with the remaining uninspected fields kept as opaque bytes.
#[repr(C)]
#[derive(Default)]
struct StreamStat {
    name: *mut u16,
    kind: u32,
    size: u64,
    times: [FILETIME; 3],
    mode: u32,
    rest: [u8; 28],
}
const _: () = assert!(std::mem::size_of::<StreamStat>() == 80);
const _: () = assert!(offset_of!(StreamStat, mode) == 48);

impl Drop for StreamStat {
    fn drop(&mut self) {
        if !self.name.is_null() {
            unsafe { crate::misc::ole32::CoTaskMemFree(self.name.cast()) };
        }
    }
}

fn check(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn stream_stat(stream: &ComPtr, no_name: bool) -> Result<StreamStat, HRESULT> {
    let mut stat = StreamStat::default();
    check(com_call_slot(
        stream.as_ptr(),
        12,
        addr_of_mut!(stat) as u64,
        no_name as u64,
        0,
    ))?;
    Ok(stat)
}

enum Source {
    File(file::File),
    Stream(ComPtr),
    Index(index::Window),
}

impl Source {
    fn limit(&self) -> u64 {
        match self {
            Self::Index(window) => window.limit,
            _ => i64::MAX as u64,
        }
    }

    unsafe fn capabilities(&self) -> Result<u32, HRESULT> {
        match self {
            Self::File(file) => Ok(file.capabilities),
            Self::Index(window) => window.capabilities(),
            Self::Stream(stream) => {
                let mode = stream_stat(stream, true)?.mode;
                Ok(CAN_READ | CAN_SEEK | if mode & 3 != 0 { CAN_WRITE } else { 0 })
            }
        }
    }

    unsafe fn len(&self) -> Result<u64, HRESULT> {
        match self {
            Self::File(file) => file.len(),
            Self::Stream(stream) => Ok(stream_stat(stream, true)?.size),
            Self::Index(window) => window.len(),
        }
    }

    unsafe fn transfer(
        &self,
        pos: u64,
        write: bool,
        data: *mut u8,
        size: u32,
    ) -> Result<u32, HRESULT> {
        if pos
            .checked_add(u64::from(size))
            .is_none_or(|end| end > self.limit())
        {
            return Err(E_INVALIDARG);
        }
        match self {
            Self::File(file) => file.transfer(pos, write, data, size),
            Self::Index(window) => window.transfer(pos, write, data, size),
            Self::Stream(stream) => {
                // Reposition the underlying IStream only for actual transfers.
                // Another user of it may have moved its native cursor since the last call.
                check(com_call_slot(stream.as_ptr(), 5, pos, 0, 0))?;
                let mut done = 0u32;
                check(com_call_slot(
                    stream.as_ptr(),
                    if write { 4 } else { 3 },
                    data as u64,
                    size as u64,
                    addr_of_mut!(done) as u64,
                ))?;
                if done > size {
                    return Err(E_FAIL);
                }
                Ok(done)
            }
        }
    }
}

struct Cursor {
    source: Option<Arc<Source>>,
    position: u64,
    epoch: u64,
    busy: bool,
}

#[repr(C)]
struct ByteStream {
    // IMFAttributes is embedded at offset 0 for the existing attr_* methods.
    // Canonical IUnknown identity is always the IMFByteStream interface.
    attrs: AttrHeader,
    stream_vtbl: *const usize,
    service_vtbl: *const usize,
    cursor: Mutex<Cursor>,
    io_queue: super::async_work::SerialIoQueue,
    is_file: bool,
}

impl ByteStream {
    unsafe fn from_stream<'a>(this: *mut c_void) -> Result<&'a Self, HRESULT> {
        if this.is_null() {
            return Err(E_INVALIDARG);
        }
        Ok(&*this.byte_sub(offset_of!(Self, stream_vtbl)).cast::<Self>())
    }

    fn cursor(&self) -> MutexGuard<'_, Cursor> {
        self.cursor.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot(&self) -> Result<(Arc<Source>, u64), HRESULT> {
        let cursor = self.cursor();
        let source = cursor.source.as_ref().ok_or(MF_E_INVALIDREQUEST)?;
        Ok((source.clone(), cursor.position))
    }

    // Guest IStream methods may reenter the byte stream. Reject overlapping
    // cursor mutations, release the lock during calls and retain the backing
    // object through a concurrent Close. Cancellation invalidates late results.
    fn with_cursor<T>(
        &self,
        epoch: Option<u64>,
        work: impl FnOnce(&Source, &mut u64) -> Result<T, HRESULT>,
    ) -> Result<T, HRESULT> {
        let (source, mut pos, start) = {
            let mut cursor = self.cursor();
            if epoch.is_some_and(|epoch| epoch != cursor.epoch) {
                return Err(MF_E_OPERATION_CANCELLED);
            }
            if cursor.busy {
                return Err(MF_E_INVALIDREQUEST);
            }
            let source = cursor.source.as_ref().ok_or(MF_E_INVALIDREQUEST)?.clone();
            cursor.busy = true;
            (source, cursor.position, cursor.epoch)
        };
        let result = work(&source, &mut pos);
        let mut cursor = self.cursor();
        cursor.busy = false;
        if cursor.epoch != start {
            return Err(MF_E_OPERATION_CANCELLED);
        }
        if result.is_ok() {
            cursor.position = pos;
        }
        result
    }

    unsafe fn transfer(
        &self,
        epoch: Option<u64>,
        write: bool,
        data: *mut u8,
        size: u32,
    ) -> Result<u32, HRESULT> {
        if data.is_null() && size != 0 {
            return Err(E_INVALIDARG);
        }
        self.with_cursor(epoch, |src, pos| {
            let count = src.transfer(*pos, write, data, size)?;
            *pos += u64::from(count);
            Ok(count)
        })
    }

    fn seek(&self, origin: u32, offset: i64, flags: u32) -> Result<u64, HRESULT> {
        if flags & !CANCEL_PENDING != 0 {
            return Err(E_INVALIDARG);
        }
        let mut cursor = self.cursor();
        if cursor.source.is_none() || (cursor.busy && flags & CANCEL_PENDING == 0) {
            return Err(MF_E_INVALIDREQUEST);
        }
        let base = match origin {
            0 => 0,
            1 => cursor.position,
            _ => return Err(E_INVALIDARG),
        };
        let pos = base
            .checked_add_signed(offset)
            .filter(|p| *p <= cursor.source.as_ref().unwrap().limit())
            .ok_or(E_INVALIDARG)?;
        if flags & CANCEL_PENDING != 0 {
            cursor.epoch = cursor.epoch.wrapping_add(1);
        }
        cursor.position = pos;
        Ok(pos)
    }
}

unsafe fn query(owner: *mut ByteStream, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    if owner.is_null() {
        return E_INVALIDARG;
    }
    let result = if iid == IID_IUnknown || iid == IID_IMFByteStream {
        addr_of_mut!((*owner).stream_vtbl).cast()
    } else if iid == IID_IMFAttributes {
        owner.cast()
    } else if iid == IID_IMFGetService && (*owner).is_file {
        addr_of_mut!((*owner).service_vtbl).cast()
    } else {
        return E_NOINTERFACE;
    };
    (*owner).attrs.refs.fetch_add(1, Ordering::AcqRel);
    out.write_unaligned(result);
    S_OK
}

unsafe extern "win64" fn attr_qi(
    this: *mut ByteStream,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    query(this, iid, out)
}

unsafe fn owner<const OFFSET: usize>(this: *mut c_void) -> *mut ByteStream {
    if this.is_null() {
        null_mut()
    } else {
        this.byte_sub(OFFSET).cast()
    }
}

unsafe extern "win64" fn qi<const OFFSET: usize>(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    query(owner::<OFFSET>(this), iid, out)
}

unsafe extern "win64" fn add_ref<const OFFSET: usize>(this: *mut c_void) -> u32 {
    let obj = owner::<OFFSET>(this);
    if obj.is_null() {
        return 0;
    }
    (*obj).attrs.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn release<const OFFSET: usize>(this: *mut c_void) -> u32 {
    let obj = owner::<OFFSET>(this);
    if obj.is_null() {
        return 0;
    }
    let refs = (*obj).attrs.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if refs == 0 {
        drop(Box::from_raw(obj));
    }
    refs
}

unsafe extern "win64" fn get_service(
    _this: *mut c_void,
    service: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if service.is_null() || iid.is_null() {
        return E_POINTER;
    }
    MF_E_UNSUPPORTED_SERVICE
}

unsafe fn output<T>(out: *mut T, operation: impl FnOnce() -> Result<T, HRESULT>) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match operation() {
        Ok(value) => {
            out.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn caps(this: *mut c_void, out: *mut u32) -> HRESULT {
    output(out, || {
        ByteStream::from_stream(this)?.snapshot()?.0.capabilities()
    })
}

unsafe extern "win64" fn length(this: *mut c_void, out: *mut u64) -> HRESULT {
    output(out, || ByteStream::from_stream(this)?.snapshot()?.0.len())
}

unsafe extern "win64" fn set_length(this: *mut c_void, len: u64) -> HRESULT {
    let Ok(obj) = ByteStream::from_stream(this) else {
        return E_INVALIDARG;
    };
    obj.with_cursor(None, |src, _| match src {
        Source::File(file) => file.set_len(len),
        Source::Stream(stream) => check(com_call_slot(stream.as_ptr(), 6, len, 0, 0)),
        Source::Index(window) => window.set_len(len),
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn position(this: *mut c_void, out: *mut u64) -> HRESULT {
    output(out, || Ok(ByteStream::from_stream(this)?.snapshot()?.1))
}

unsafe extern "win64" fn set_position(this: *mut c_void, pos: u64) -> HRESULT {
    let Ok(obj) = ByteStream::from_stream(this) else {
        return E_INVALIDARG;
    };
    obj.seek(0, pos as i64, 0).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn is_end(this: *mut c_void, out: *mut BOOL) -> HRESULT {
    output(out, || {
        let (src, pos) = ByteStream::from_stream(this)?.snapshot()?;
        Ok((pos >= src.len()?) as BOOL)
    })
}

unsafe extern "win64" fn read(
    this: *mut c_void,
    data: *mut u8,
    size: u32,
    read: *mut u32,
) -> HRESULT {
    output(read, || {
        ByteStream::from_stream(this)?.transfer(None, false, data, size)
    })
}

unsafe extern "win64" fn write(
    this: *mut c_void,
    data: *const u8,
    size: u32,
    written: *mut u32,
) -> HRESULT {
    output(written, || {
        ByteStream::from_stream(this)?.transfer(None, true, data.cast_mut(), size)
    })
}

unsafe extern "win64" fn seek(
    this: *mut c_void,
    origin: u32,
    offset: i64,
    flags: u32,
    out: *mut u64,
) -> HRESULT {
    output(out, || {
        ByteStream::from_stream(this)?.seek(origin, offset, flags)
    })
}

unsafe extern "win64" fn flush(this: *mut c_void) -> HRESULT {
    let Ok(obj) = ByteStream::from_stream(this) else {
        return E_INVALIDARG;
    };
    obj.with_cursor(None, |src, _| match src {
        Source::File(file) => file.flush(),
        Source::Stream(stream) => check(com_call_slot(stream.as_ptr(), 8, 0, 0, 0)),
        Source::Index(window) => window.flush(),
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn close(this: *mut c_void) -> HRESULT {
    let Ok(obj) = ByteStream::from_stream(this) else {
        return E_INVALIDARG;
    };
    let released = {
        let mut cursor = obj.cursor();
        cursor.epoch = cursor.epoch.wrapping_add(1);
        // IStream has no Close. As in Wine's test_MFCreateMFByteStreamOnStream,
        // closing this adapter cancels pending I/O and leaves the stream usable.
        if matches!(cursor.source.as_deref(), Some(Source::File(_) | Source::Index(_))) {
            cursor.source.take()
        } else {
            None
        }
    };
    drop(released);
    S_OK
}

fn stream_vtable() -> &'static [usize; 18] {
    const OFFSET: usize = offset_of!(ByteStream, stream_vtbl);
    static TABLE: OnceLock<[usize; 18]> = OnceLock::new();
    TABLE.get_or_init(|| {
        register_vtable([
            qi::<OFFSET> as *const () as usize,
            add_ref::<OFFSET> as *const () as usize,
            release::<OFFSET> as *const () as usize,
            caps as *const () as usize,
            length as *const () as usize,
            set_length as *const () as usize,
            position as *const () as usize,
            set_position as *const () as usize,
            is_end as *const () as usize,
            read as *const () as usize,
            io::begin_read as *const () as usize,
            io::end_read as *const () as usize,
            write as *const () as usize,
            io::begin_write as *const () as usize,
            io::end_write as *const () as usize,
            seek as *const () as usize,
            flush as *const () as usize,
            close as *const () as usize,
        ])
    })
}

fn service_vtable() -> &'static [usize; 4] {
    const OFFSET: usize = offset_of!(ByteStream, service_vtbl);
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    TABLE.get_or_init(|| {
        register_vtable([
            qi::<OFFSET> as *const () as usize,
            add_ref::<OFFSET> as *const () as usize,
            release::<OFFSET> as *const () as usize,
            get_service as *const () as usize,
        ])
    })
}

unsafe fn create(
    source: Source,
    origin: *const u16,
    modified: Option<FILETIME>,
    out: *mut *mut c_void,
) -> HRESULT {
    static ATTR: OnceLock<[usize; 33]> = OnceLock::new();
    let attrs = ATTR.get_or_init(|| {
        register_vtable(fill_attr_slots::<ByteStream>(attr_qi as *const () as usize))
    });
    let is_file = matches!(source, Source::File(_));
    let mut obj = Box::new(ByteStream {
        attrs: AttrHeader {
            vtbl: attrs.as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(2),
        },
        stream_vtbl: stream_vtable().as_ptr(),
        service_vtbl: service_vtable().as_ptr(),
        cursor: Mutex::new(Cursor {
            source: Some(Arc::new(source)),
            position: 0,
            epoch: 0,
            busy: false,
        }),
        io_queue: Default::default(),
        is_file,
    });
    let attr = addr_of_mut!(obj.attrs).cast();
    if !origin.is_null() {
        let hr = com_call_slot(
            attr,
            25,
            &ORIGIN_NAME as *const Guid as u64,
            origin as u64,
            0,
        );
        if hr < 0 {
            return hr;
        }
    }
    if let Some(time) = modified {
        let hr = com_call_slot(
            attr,
            26,
            &LAST_MODIFIED_TIME as *const Guid as u64,
            &time as *const FILETIME as u64,
            8,
        );
        if hr < 0 {
            return hr;
        }
    }
    let owner = Box::into_raw(obj);
    out.write_unaligned(addr_of_mut!((*owner).stream_vtbl).cast());
    S_OK
}

unsafe fn on_stream(stream: ComPtr, out: *mut *mut c_void) -> HRESULT {
    let hr = com_call_slot(stream.as_ptr(), 5, 0, 0, 0);
    if hr < 0 {
        return hr;
    }
    let stat = stream_stat(&stream, false).ok();
    let origin = stat.as_ref().map_or(null(), |s| s.name.cast_const());
    create(Source::Stream(stream), origin, None, out)
}

pub unsafe extern "win64" fn MFCreateMFByteStreamOnStream(
    stream: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(stream) = ComPtr::retain(stream) else {
        return E_POINTER;
    };
    on_stream(stream, out)
}

pub unsafe extern "win64" fn MFCreateMFByteStreamOnStreamEx(
    unknown: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    // The Ex entry takes IRandomAccessStream, even though mfidl.h declares
    // IUnknown*. The shell adapter handles WinRT reads, writes and HRESULTs.
    let mut stream = null_mut();
    let hr =
        crate::misc::shcore::CreateStreamOverRandomAccessStream(unknown, &IID_IStream, &mut stream);
    if hr < 0 {
        return hr;
    }
    let Some(stream) = ComPtr::from_raw(stream) else {
        return E_FAIL;
    };
    on_stream(stream, out)
}
