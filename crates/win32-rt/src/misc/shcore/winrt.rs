//! Live adapters between COM IStream and Windows.Storage.Streams.IRandomAccessStream.
//! ABI references: Wine 12.0-rc2 include/shcore.h, include/objidl.idl,
//! include/windows.storage.streams.idl and dlls/shcore/shcore.spec. Wine's
//! implementations are stubs. Behavior follows Microsoft Learn's SHCore
//! stream functions, BSOS_OPTIONS, FileAccessMode and CloneStream contracts.

use crate::com::{
    self, com_call_qi, com_call_slot_raw, guid, register_vtable_once, ComObj, ComPtr, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_ISequentialStream,
    IID_IStream, IID_IUnknown,
};
use crate::kernel32::memory::{read_guest_io_bytes, write_guest_io_bytes};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::coml2::STATSTG;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32::accessible;
use crate::misc::windows_storage::{
    create_buffer, create_completed_async_op, AsyncResultVal, IID_IAsyncInfo,
    IID_IAsyncOperationWithProgress_IBuffer_UINT32, IID_IAsyncOperationWithProgress_UINT32_UINT32,
    IID_IAsyncOperationWithProgress_UINT64_UINT64, IID_IAsyncOperation_boolean,
    IID_IBufferByteAccess, IID_IClosable, IID_IInputStream, IID_IOutputStream,
    IID_IRandomAccessStream, RO_E_CLOSED,
};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE,
    S_OK,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_PENDING: HRESULT = 0x8000_000au32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const HRESULT_BUSY: HRESULT = 0x8007_00aau32 as i32;
const HRESULT_CANCELLED: HRESULT = 0x8007_04c7u32 as i32;
const HRESULT_FILE_INVALID: HRESULT = 0x8007_03eeu32 as i32;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001du32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00ffu32 as i32;
const STGM_READ: u32 = 0;
const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;
const STGM_SHARE_DENY_WRITE: u32 = 0x20;
// Microsoft SDK ShObjIdl_core.h, IDestinationStreamFactory::GetDestinationStream.
const IID_DESTINATION_STREAM_FACTORY: Guid = guid("8a87781b-39a7-4a1f-aab3-a39b9c34a7d9");
// Wine 12.0-rc2 include/windows.storage.streams.idl, Windows.Storage.Streams.IRandomAccessStreamStatics.
const IID_IRANDOM_ACCESS_STREAM_STATICS: Guid = guid("524cedcf-6e29-4ce5-9573-6b753db66c3a");
const RC_RANDOM_ACCESS_STREAM: &str = "Windows.Storage.Streams.RandomAccessStream";
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

fn check(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn call(obj: Object, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj, slot, args).map_or(E_NOINTERFACE, |result| result as HRESULT)
}

unsafe fn query(obj: Object, iid: &Guid) -> Hr<ComPtr> {
    let mut result = null_mut();
    check(com_call_qi(obj, iid, &mut result))?;
    ComPtr::from_raw(result).ok_or(E_UNEXPECTED)
}

unsafe fn get<T: Default>(obj: Object, slot: usize) -> Hr<T> {
    let mut value = T::default();
    check(call(obj, slot, &[std::ptr::addr_of_mut!(value) as u64]))?;
    Ok(value)
}

unsafe fn publish<T: Default>(out: *mut T, f: impl FnOnce() -> Hr<T>) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(T::default());
    match f() {
        Ok(value) => {
            out.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn stream_stat(obj: Object) -> Hr<STATSTG> {
    let mut st = STATSTG::default();
    check(call(
        obj,
        12,
        &[
            std::ptr::addr_of_mut!(st) as u64,
            1, /* STATFLAG_NONAME */
        ],
    ))?;
    if !st.pwcs_name.is_null() {
        CoTaskMemFree(st.pwcs_name.cast());
        st.pwcs_name = null_mut();
    }
    Ok(st)
}

// The primary view uses the source's real cursor. Offset views and clones
// temporarily seek the same object, then restore its position, even when
// the transfer fails. This also works for streams without a Clone method.
#[derive(Clone, Copy)]
enum Api {
    Classic {
        mode: u32,
        read_version: Option<(u64, u64)>,
    },
    WinRt,
}

struct Source {
    stream: ComPtr,
    api: Api,
    busy: AtomicBool,
}

struct InFlight<'a>(&'a AtomicBool);
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Source {
    fn new(stream: ComPtr, api: Api) -> Arc<Self> {
        Arc::new(Self {
            stream,
            api,
            busy: AtomicBool::new(false),
        })
    }

    // A translated guest method can reenter this adapter. Never hold a lock
    // or wait on that same method while its seek/transfer is in progress.
    fn enter(&self) -> Hr<InFlight<'_>> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| InFlight(&self.busy))
            .map_err(|_| HRESULT_BUSY)
    }

    unsafe fn position(&self) -> Hr<u64> {
        match self.api {
            Api::Classic { .. } => {
                let mut pos = 0u64;
                check(call(
                    self.stream.as_ptr(),
                    5,
                    &[0, 1, std::ptr::addr_of_mut!(pos) as u64],
                ))?;
                Ok(pos)
            }
            Api::WinRt => get(self.stream.as_ptr(), 10),
        }
    }

    unsafe fn seek(&self, pos: u64) -> Hr<()> {
        match self.api {
            Api::Classic { .. } if pos > i64::MAX as u64 => Err(E_INVALIDARG),
            Api::Classic { .. } => check(call(self.stream.as_ptr(), 5, &[pos, 0, 0])),
            Api::WinRt => check(call(self.stream.as_ptr(), 11, &[pos])),
        }
    }

    unsafe fn size(&self) -> Hr<u64> {
        match self.api {
            Api::Classic { .. } => Ok(stream_stat(self.stream.as_ptr())?.cb_size),
            Api::WinRt => get(self.stream.as_ptr(), 6),
        }
    }

    unsafe fn access(&self) -> Hr<(bool, bool)> {
        match self.api {
            Api::Classic { mode, .. } => Ok((mode != STGM_WRITE, mode != STGM_READ)),
            Api::WinRt => Ok((
                get::<u8>(self.stream.as_ptr(), 13)? != 0,
                get::<u8>(self.stream.as_ptr(), 14)? != 0,
            )),
        }
    }

    unsafe fn at<T>(
        &self,
        cursor: &Option<AtomicU64>,
        action: impl FnOnce(&Self) -> Hr<T>,
    ) -> Hr<T> {
        let _active = self.enter()?;
        let Some(local) = cursor else {
            return action(self);
        };
        let saved = self.position()?;
        self.seek(local.load(Ordering::Acquire))?;
        let result = action(self);
        let advanced = self.position();
        if let Ok(pos) = advanced {
            local.store(pos, Ordering::Release);
        }
        let restored = self.seek(saved);
        let value = result?;
        advanced?;
        restored?;
        Ok(value)
    }
}

// Keep the byte-access interface alive while its raw address is in use.
// Foreign IBuffer implementations need not return the same pointer as IBuffer.
unsafe fn byte_access(buffer: Object, needed: u32) -> Hr<(ComPtr, *mut u8)> {
    let access = query(buffer, &IID_IBufferByteAccess)?;
    let bytes: *mut u8 = get(access.as_ptr(), 3)?;
    if needed != 0 && bytes.is_null() {
        return Err(E_POINTER);
    }
    Ok((access, bytes))
}

unsafe fn buffer_length(buffer: Object) -> Hr<u32> {
    let len: u32 = get(buffer, 7)?;
    let capacity: u32 = get(buffer, 6)?;
    if len > capacity {
        Err(E_INVALIDARG)
    } else {
        Ok(len)
    }
}

// WinRT IRandomAccessStream over a classic IStream. Every tear-off has the
// same controlling IUnknown, a single atomic refcount and a shared Close.
const RAS: usize = 0;
const INPUT: usize = 1;
const OUTPUT: usize = 2;
const WINRT_IIDS: [Guid; 4] = [
    IID_IRandomAccessStream,
    IID_IInputStream,
    IID_IOutputStream,
    IID_IClosable,
];

#[repr(C)]
struct Face {
    vtable: *const usize,
    owner: *mut RandomStream,
}

struct RandomStream {
    faces: [Face; 4],
    refs: AtomicU32,
    source: Mutex<Option<Arc<Source>>>,
    cursor: Option<AtomicU64>,
}

type Win = *mut Face;

fn face_index(iid: Guid) -> Hr<usize> {
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        return Ok(RAS);
    }
    WINRT_IIDS
        .iter()
        .position(|&g| g == iid)
        .ok_or(E_NOINTERFACE)
}

unsafe fn face(obj: *mut RandomStream, index: usize) -> Object {
    std::ptr::addr_of_mut!((*obj).faces[index]).cast()
}

unsafe fn live(this: Win) -> Hr<Arc<Source>> {
    let owner = &*(*this).owner;
    let active = owner.source.lock().unwrap_or_else(|e| e.into_inner());
    active.as_ref().cloned().ok_or(RO_E_CLOSED)
}

unsafe extern "win64" fn ras_qi(this: Win, iid: *const Guid, out: *mut Object) -> HRESULT {
    publish(out, || {
        let index = face_index(Guid::read(iid).ok_or(E_POINTER)?)?;
        ras_add_ref(this);
        Ok(face((*this).owner, index))
    })
}

unsafe extern "win64" fn ras_add_ref(this: Win) -> u32 {
    (*(*this).owner).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ras_release(this: Win) -> u32 {
    let owner = (*this).owner;
    let previous = (*owner).refs.fetch_sub(1, Ordering::AcqRel);
    if previous == 1 {
        drop(Box::from_raw(owner));
    }
    previous - 1
}

unsafe extern "win64" fn ras_iids(_this: Win, count: *mut u32, out: *mut *mut Guid) -> HRESULT {
    if count.is_null() || out.is_null() {
        return E_POINTER;
    }
    count.write_unaligned(0);
    publish(out, || {
        let p = CoTaskMemAlloc(std::mem::size_of_val(&WINRT_IIDS)).cast::<Guid>();
        if p.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        std::ptr::copy_nonoverlapping(WINRT_IIDS.as_ptr(), p, WINRT_IIDS.len());
        count.write_unaligned(WINRT_IIDS.len() as u32);
        Ok(p)
    })
}

unsafe extern "win64" fn ras_name(_this: Win, out: *mut usize) -> HRESULT {
    publish(out, || {
        rust_to_hstring("Windows.Storage.Streams.RandomAccessStreamOverStream")
    })
}

unsafe extern "win64" fn ras_trust(_this: Win, out: *mut i32) -> HRESULT {
    publish(out, || Ok(0))
}

unsafe extern "win64" fn ras_close(this: Win) -> HRESULT {
    let owner = &*(*this).owner;
    let old = owner
        .source
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(old); // Release an external stream only after unlocking.
    S_OK
}

unsafe extern "win64" fn ras_size(this: Win, out: *mut u64) -> HRESULT {
    publish(out, || {
        let src = live(this)?;
        let _active = src.enter()?;
        src.size()
    })
}

unsafe extern "win64" fn ras_resize(this: Win, size: u64) -> HRESULT {
    let result = (|| {
        let src = live(this)?;
        if !src.access()?.1 {
            return Err(E_ACCESSDENIED);
        }
        let _active = src.enter()?;
        check(call(src.stream.as_ptr(), 6, &[size]))
    })();
    result.err().unwrap_or(S_OK)
}

unsafe fn offset_view(this: Win, index: usize, at: u64, out: *mut Object) -> HRESULT {
    publish(out, || {
        let src = live(this)?;
        if at > i64::MAX as u64 {
            return Err(E_INVALIDARG);
        }
        let (read, write) = src.access()?;
        if (index == INPUT && !read) || (index == OUTPUT && !write) {
            return Err(E_ACCESSDENIED);
        }
        Ok(random_stream(src, Some(at), index))
    })
}

unsafe extern "win64" fn ras_input_at(this: Win, at: u64, out: *mut Object) -> HRESULT {
    offset_view(this, INPUT, at, out)
}

unsafe extern "win64" fn ras_output_at(this: Win, at: u64, out: *mut Object) -> HRESULT {
    offset_view(this, OUTPUT, at, out)
}

unsafe extern "win64" fn ras_position(this: Win, out: *mut u64) -> HRESULT {
    publish(out, || {
        let src = live(this)?;
        let owner = &*(*this).owner;
        if let Some(pos) = &owner.cursor {
            return Ok(pos.load(Ordering::Acquire));
        }
        let _active = src.enter()?;
        src.position()
    })
}

unsafe extern "win64" fn ras_seek(this: Win, at: u64) -> HRESULT {
    let result = live(this).and_then(|src| src.at(&(*(*this).owner).cursor, |s| s.seek(at)));
    result.err().unwrap_or(S_OK)
}

unsafe extern "win64" fn ras_clone(this: Win, out: *mut Object) -> HRESULT {
    // Unlike IStream::Clone, WinRT CloneStream starts at zero.
    offset_view(this, RAS, 0, out)
}

unsafe extern "win64" fn ras_can_read(this: Win, out: *mut u8) -> HRESULT {
    publish(out, || Ok(live(this)?.access()?.0 as u8))
}

unsafe extern "win64" fn ras_can_write(this: Win, out: *mut u8) -> HRESULT {
    publish(out, || Ok(live(this)?.access()?.1 as u8))
}

const TRANSFER_LIMIT: u32 = 64 * 1024;

fn transfer_buffer(count: u32) -> Hr<Vec<u8>> {
    let len = count.min(TRANSFER_LIMIT) as usize;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

// An IBuffer may come from guest code. Keep its raw address out of the
// underlying IStream, which may assume a contiguous readable/writable span.
unsafe fn read_into(stream: Object, bytes: *mut u8, count: u32, partial: bool) -> Hr<u32> {
    let mut scratch = transfer_buffer(count)?;
    let mut total = 0u32;
    while total < count {
        let requested = (count - total).min(TRANSFER_LIMIT);
        let mut got = 0u32;
        let hr = call(
            stream,
            3,
            &[
                scratch.as_mut_ptr() as u64,
                u64::from(requested),
                std::ptr::addr_of_mut!(got) as u64,
            ],
        );
        check(hr)?;
        if got > requested {
            return Err(STG_E_READFAULT);
        }
        write_guest_io_bytes(bytes.wrapping_add(total as usize), &scratch[..got as usize])
            .map_err(|_| STG_E_INVALIDPOINTER)?;
        total += got;
        if partial || hr == S_FALSE || got == 0 {
            break;
        }
    }
    Ok(total)
}

unsafe fn write_from(stream: Object, bytes: *const u8, count: u32) -> Hr<u32> {
    let mut scratch = transfer_buffer(count)?;
    let mut total = 0u32;
    loop {
        let requested = (count - total).min(TRANSFER_LIMIT);
        let staged = &mut scratch[..requested as usize];
        read_guest_io_bytes(bytes.wrapping_add(total as usize), staged)
            .map_err(|_| STG_E_INVALIDPOINTER)?;
        let mut sent = 0u32;
        let hr = call(
            stream,
            4,
            &[
                staged.as_ptr() as u64,
                u64::from(requested),
                std::ptr::addr_of_mut!(sent) as u64,
            ],
        );
        check(hr)?;
        if sent > requested {
            return Err(STG_E_WRITEFAULT);
        }
        total += sent;
        if total == count || sent != requested || hr == S_FALSE {
            return Ok(total);
        }
    }
}

unsafe extern "win64" fn ras_read(
    this: Win,
    buffer: Object,
    count: u32,
    options: u32,
    out: *mut Object,
) -> HRESULT {
    publish(out, || {
        let src = live(this)?;
        if !src.access()?.0 {
            return Err(E_ACCESSDENIED);
        }
        if buffer.is_null() {
            return Err(E_POINTER);
        }
        // InputStreamOptions has Partial and ReadAhead bits. ReadAhead is a hint.
        if options & !3 != 0 || count > get::<u32>(buffer, 6)? {
            return Err(E_INVALIDARG);
        }
        let (_access, data) = byte_access(buffer, count)?;
        let result = src
            .at(&(*(*this).owner).cursor, |s| {
                if let Api::Classic {
                    read_version: Some(stamp),
                    ..
                } = s.api
                {
                    let st = stream_stat(s.stream.as_ptr())?;
                    if stamp != (st.cb_size, st.mtime.to_u64()) {
                        return Err(HRESULT_FILE_INVALID);
                    }
                }
                read_into(s.stream.as_ptr(), data, count, options & 1 != 0)
            })
            .and_then(|got| check(call(buffer, 8, &[got as u64])));
        // The completed operation owns one reference to the result buffer.
        let (hr, value) = match result {
            Ok(()) => {
                com::com_call_add_ref(buffer);
                (S_OK, buffer as usize)
            }
            Err(hr) => (hr, 0),
        };
        Ok(create_completed_async_op(
            IID_IAsyncOperationWithProgress_IBuffer_UINT32,
            true,
            hr,
            AsyncResultVal::ComPtr(value),
        ))
    })
}

unsafe extern "win64" fn ras_write(this: Win, buffer: Object, out: *mut Object) -> HRESULT {
    publish(out, || {
        let src = live(this)?;
        if !src.access()?.1 {
            return Err(E_ACCESSDENIED);
        }
        if buffer.is_null() {
            return Err(E_POINTER);
        }
        let len = buffer_length(buffer)?;
        let (_access, data) = byte_access(buffer, len)?;
        let result = src.at(&(*(*this).owner).cursor, |s| {
            write_from(s.stream.as_ptr(), data, len)
        });
        let (hr, sent) = match result {
            Ok(sent) => (S_OK, sent),
            Err(hr) => (hr, 0),
        };
        Ok(create_completed_async_op(
            IID_IAsyncOperationWithProgress_UINT32_UINT32,
            true,
            hr,
            AsyncResultVal::U32(sent),
        ))
    })
}

unsafe extern "win64" fn ras_flush(this: Win, out: *mut Object) -> HRESULT {
    publish(out, || {
        let src = live(this)?;
        if !src.access()?.1 {
            return Err(E_ACCESSDENIED);
        }
        let _active = src.enter()?;
        let hr = call(src.stream.as_ptr(), 8, &[0]);
        Ok(create_completed_async_op(
            IID_IAsyncOperation_boolean,
            false,
            hr,
            AsyncResultVal::Bool((hr >= 0) as u8),
        ))
    })
}

fn random_tables() -> [*const usize; 4] {
    static R: OnceLock<[usize; 15]> = OnceLock::new();
    static I: OnceLock<[usize; 7]> = OnceLock::new();
    static O: OnceLock<[usize; 8]> = OnceLock::new();
    static C: OnceLock<[usize; 7]> = OnceLock::new();
    macro_rules! inspectable {
        ($cell:ident, $($method:ident),+ $(,)?) => {
            register_vtable_once(&$cell, || [
                ras_qi as *const () as usize,
                ras_add_ref as *const () as usize,
                ras_release as *const () as usize,
                ras_iids as *const () as usize,
                ras_name as *const () as usize,
                ras_trust as *const () as usize,
                $($method as *const () as usize),+
            ])
        };
    }
    [
        inspectable!(
            R,
            ras_size,
            ras_resize,
            ras_input_at,
            ras_output_at,
            ras_position,
            ras_seek,
            ras_clone,
            ras_can_read,
            ras_can_write
        ),
        inspectable!(I, ras_read),
        inspectable!(O, ras_write, ras_flush),
        inspectable!(C, ras_close),
    ]
}

unsafe fn random_stream(source: Arc<Source>, cursor: Option<u64>, index: usize) -> Object {
    let object = Box::into_raw(Box::new(RandomStream {
        faces: random_tables().map(|vtable| Face {
            vtable,
            owner: null_mut(),
        }),
        refs: AtomicU32::new(1),
        source: Mutex::new(Some(source)),
        cursor: cursor.map(AtomicU64::new),
    }));
    for iface in &mut (*object).faces {
        iface.owner = object;
    }
    face(object, index)
}

unsafe fn wrap_classic(stream: ComPtr, index: usize, read_only_file: bool) -> Hr<Object> {
    let stat = stream_stat(stream.as_ptr())?;
    let mode = stat.grf_mode & 3;
    if mode > STGM_READWRITE {
        return Err(E_INVALIDARG);
    }
    let read_version = read_only_file.then_some((stat.cb_size, stat.mtime.to_u64()));
    let source = Source::new(stream, Api::Classic { mode, read_version });
    source.position()?; // Reject non-seekable IStreams before advertising random access.
    Ok(random_stream(source, None, index))
}

pub unsafe extern "win64" fn CreateRandomAccessStreamOverStream(
    stream: Object,
    options: i32,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    publish(out, || {
        if stream.is_null() {
            return Err(E_POINTER);
        }
        let index = face_index(Guid::read(iid).ok_or(E_POINTER)?)?;
        let target = match options {
            0 => query(stream, &IID_IStream)?,
            1 => {
                let factory = query(stream, &IID_DESTINATION_STREAM_FACTORY)?;
                let dest: Object = get(factory.as_ptr(), 3)?;
                ComPtr::from_raw(dest).ok_or(E_UNEXPECTED)?
            }
            _ => return Err(E_INVALIDARG),
        };
        wrap_classic(target, index, false)
    })
}

pub unsafe extern "win64" fn CreateRandomAccessStreamOnFile(
    path: *const u16,
    mode: u32,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    publish(out, || {
        if path.is_null() {
            return Err(E_POINTER);
        }
        let index = face_index(Guid::read(iid).ok_or(E_POINTER)?)?;
        // FileAccessMode::Read and ::ReadWrite both require an existing file.
        let access = match mode {
            0 => STGM_READ,
            1 => STGM_READWRITE,
            _ => return Err(E_INVALIDARG),
        };
        let name = crate::strings::read_wide_units_z(path, u16::MAX as usize / 2);
        let slash = |c: u16| c == b'\\' as u16 || c == b'/' as u16;
        let qualified = (name.len() >= 3
            && name[0] <= 127
            && (name[0] as u8).is_ascii_alphabetic()
            && name[1] == b':' as u16
            && slash(name[2]))
            || (name.len() >= 3 && slash(name[0]) && slash(name[1]));
        if !qualified {
            return Err(E_INVALIDARG);
        }
        let mut stream = null_mut();
        check(super::SHCreateStreamOnFileW(
            path,
            access | STGM_SHARE_DENY_WRITE,
            &mut stream,
        ))?;
        wrap_classic(
            ComPtr::from_raw(stream).ok_or(E_UNEXPECTED)?,
            index,
            mode == 0,
        )
    })
}

// Classic IStream view of a WinRT random-access stream. This runtime's
// Storage operations complete inline. A foreign operation that is still
// Started must not expose its unready buffer as a successful synchronous read.
unsafe fn completed<T: Default>(op: Object, with_progress: bool) -> Hr<T> {
    let op = ComPtr::from_raw(op).ok_or(E_UNEXPECTED)?;
    let info = op.query_interface(&IID_IAsyncInfo)?;
    match get::<i32>(info.as_ptr(), 7)? {
        0 => {
            let _ = call(info.as_ptr(), 9, &[]); // IAsyncInfo::Cancel
            Err(E_PENDING)
        }
        1 => get(op.as_ptr(), if with_progress { 10 } else { 8 }),
        2 => Err(HRESULT_CANCELLED),
        3 => {
            let hr = get::<HRESULT>(info.as_ptr(), 8)?;
            Err(if hr < 0 { hr } else { E_FAIL })
        }
        _ => Err(E_UNEXPECTED),
    }
}

unsafe fn winrt_read(input: Object, dst: *mut u8, scratch: &mut [u8]) -> Hr<u32> {
    let len = scratch.len() as u32;
    let buffer = ComPtr::from_raw(create_buffer(len, &[])?).ok_or(E_UNEXPECTED)?;
    let mut op: Object = null_mut();
    check(call(
        input,
        6,
        &[
            buffer.as_usize() as u64,
            len as u64,
            0,
            std::ptr::addr_of_mut!(op) as u64,
        ],
    ))?;
    // ReadAsync may return a different IBuffer from the one supplied.
    let result = ComPtr::from_raw(completed::<Object>(op, true)?).ok_or(E_UNEXPECTED)?;
    let got = buffer_length(result.as_ptr())?;
    if got > len {
        return Err(STG_E_READFAULT);
    }
    if got != 0 {
        let (_access, data) = byte_access(result.as_ptr(), got)?;
        // A foreign result may alias dst or cross a protected guest page.
        // Validate and stage the full read before modifying any guest bytes.
        let staged = &mut scratch[..got as usize];
        read_guest_io_bytes(data, staged).map_err(|_| STG_E_INVALIDPOINTER)?;
        write_guest_io_bytes(dst, staged).map_err(|_| STG_E_INVALIDPOINTER)?;
    }
    Ok(got)
}

unsafe fn winrt_write(output: Object, data: *const u8, len: u32) -> Hr<u32> {
    let buffer = ComPtr::from_raw(create_buffer(len, &[])?).ok_or(E_UNEXPECTED)?;
    {
        let (_access, dst) = byte_access(buffer.as_ptr(), len)?;
        read_guest_io_bytes(data, std::slice::from_raw_parts_mut(dst, len as usize))
            .map_err(|_| STG_E_INVALIDPOINTER)?;
    }
    check(call(buffer.as_ptr(), 8, &[len as u64]))?;
    let mut op: Object = null_mut();
    check(call(
        output,
        6,
        &[buffer.as_usize() as u64, std::ptr::addr_of_mut!(op) as u64],
    ))?;
    let sent: u32 = completed(op, true)?;
    if sent > len {
        return Err(STG_E_WRITEFAULT);
    }
    Ok(sent)
}

struct ClassicStream {
    source: Arc<Source>,
    cursor: Option<AtomicU64>,
}
type Classic = *mut ComObj<ClassicStream>;

unsafe extern "win64" fn classic_qi(this: Classic, iid: *const Guid, out: *mut Object) -> HRESULT {
    com::qi_helper(this, iid, out, &[IID_IStream, IID_ISequentialStream])
}

unsafe fn classic_transfer(
    this: Classic,
    data: *mut u8,
    size: u32,
    count: *mut u32,
    write: bool,
) -> HRESULT {
    if !count.is_null() {
        count.write_unaligned(0);
    }
    if data.is_null() && size != 0 {
        return STG_E_INVALIDPOINTER;
    }
    let view = ComObj::inner(this);
    let mut done = 0u32;
    let result = view.source.at(&view.cursor, |src| {
        let (readable, writable) = src.access()?;
        if (write && !writable) || (!write && !readable) {
            return Err(STG_E_ACCESSDENIED);
        }
        let iid = if write {
            IID_IOutputStream
        } else {
            IID_IInputStream
        };
        let transfer = src.stream.query_interface(&iid)?;
        // Reuse a bounded host buffer for every read, even for a DWORD-sized request.
        let mut scratch = if write {
            Vec::new()
        } else {
            transfer_buffer(size)?
        };
        while done < size {
            let chunk = (size - done).min(TRANSFER_LIMIT);
            let start = data.wrapping_add(done as usize);
            let n = if write {
                winrt_write(transfer.as_ptr(), start, chunk)?
            } else {
                winrt_read(transfer.as_ptr(), start, &mut scratch[..chunk as usize])?
            };
            done += n;
            if n != chunk {
                break;
            }
        }
        Ok(())
    });
    if !count.is_null() {
        count.write_unaligned(done);
    }
    match result {
        Err(hr) => hr,
        Ok(()) if done == size => S_OK,
        Ok(()) if write => STG_E_MEDIUMFULL,
        Ok(()) => S_FALSE,
    }
}

unsafe extern "win64" fn classic_read(
    this: Classic,
    dst: *mut u8,
    size: u32,
    count: *mut u32,
) -> HRESULT {
    classic_transfer(this, dst, size, count, false)
}

unsafe extern "win64" fn classic_write(
    this: Classic,
    src: *const u8,
    size: u32,
    count: *mut u32,
) -> HRESULT {
    classic_transfer(this, src.cast_mut(), size, count, true)
}

unsafe extern "win64" fn classic_seek(
    this: Classic,
    offset: i64,
    origin: u32,
    out: *mut u64,
) -> HRESULT {
    let view = ComObj::inner(this);
    let result = view.source.at(&view.cursor, |s| {
        let base = match origin {
            0 => 0,
            1 => s.position()?,
            2 => s.size()?,
            _ => return Err(STG_E_INVALIDFUNCTION),
        };
        let at = base
            .checked_add_signed(offset)
            .ok_or(STG_E_INVALIDFUNCTION)?;
        s.seek(at)?;
        Ok(at)
    });
    match result {
        Ok(pos) => {
            if !out.is_null() {
                out.write_unaligned(pos);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn classic_resize(this: Classic, size: u64) -> HRESULT {
    let src = &ComObj::inner(this).source;
    let result = (|| {
        let _active = src.enter()?;
        if !src.access()?.1 {
            return Err(STG_E_ACCESSDENIED);
        }
        check(call(src.stream.as_ptr(), 7, &[size]))
    })();
    result.err().unwrap_or(S_OK)
}

unsafe extern "win64" fn classic_copy(
    this: Classic,
    dest: Object,
    count: u64,
    read: *mut u64,
    written: *mut u64,
) -> HRESULT {
    if !read.is_null() {
        read.write_unaligned(0);
    }
    if !written.is_null() {
        written.write_unaligned(0);
    }
    if dest.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let mut bytes = [0u8; 8192];
    let (mut consumed, mut produced) = (0u64, 0u64);
    while consumed < count {
        let n = (count - consumed).min(bytes.len() as u64) as u32;
        let mut got = 0;
        let read_hr = classic_read(this, bytes.as_mut_ptr(), n, &mut got);
        consumed += u64::from(got);
        if !read.is_null() {
            read.write_unaligned(consumed);
        }
        if read_hr < 0 || got == 0 {
            return read_hr;
        }
        let mut sent = 0u32;
        // classic_read has left the source before dispatching into the destination.
        let write_hr = call(
            dest,
            4,
            &[
                bytes.as_ptr() as u64,
                got as u64,
                std::ptr::addr_of_mut!(sent) as u64,
            ],
        );
        if sent > got {
            return STG_E_WRITEFAULT;
        }
        produced += u64::from(sent);
        if !written.is_null() {
            written.write_unaligned(produced);
        }
        if write_hr < 0 {
            return write_hr;
        }
        if sent != got {
            return STG_E_MEDIUMFULL;
        }
        if read_hr == S_FALSE {
            return S_FALSE;
        }
    }
    S_OK
}

unsafe extern "win64" fn classic_commit(this: Classic, flags: u32) -> HRESULT {
    if flags != 0 {
        return STG_E_INVALIDFLAG;
    }
    let src = &ComObj::inner(this).source;
    let result = (|| {
        let _active = src.enter()?;
        if !src.access()?.1 {
            return Err(STG_E_ACCESSDENIED);
        }
        let output = src.stream.query_interface(&IID_IOutputStream)?;
        let op: Object = get(output.as_ptr(), 7)?;
        if completed::<u8>(op, false)? == 0 {
            return Err(E_FAIL);
        }
        Ok(())
    })();
    result.err().unwrap_or(S_OK)
}

// IRandomAccessStream exposes neither transactions nor byte-range locks.
unsafe extern "win64" fn classic_revert(_this: Classic) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn classic_region(
    _this: Classic,
    _offset: u64,
    _len: u64,
    _flags: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn classic_stat(this: Classic, out: *mut STATSTG, flags: u32) -> HRESULT {
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if flags & !3 != 0 {
        return STG_E_INVALIDFLAG;
    }
    let src = &ComObj::inner(this).source;
    publish(out, || {
        let _active = src.enter()?;
        let grf_mode = match src.access()? {
            (true, false) => STGM_READ,
            (false, true) => STGM_WRITE,
            (true, true) => STGM_READWRITE,
            (false, false) => return Err(STG_E_ACCESSDENIED),
        };
        Ok(STATSTG {
            ty: 2, /* STGTY_STREAM */
            cb_size: src.size()?,
            grf_mode,
            ..STATSTG::default()
        })
    })
}

unsafe extern "win64" fn classic_clone(this: Classic, out: *mut Object) -> HRESULT {
    publish(out, || {
        let view = ComObj::inner(this);
        let at = view.source.at(&view.cursor, |s| s.position())?;
        Ok(classic_stream(Arc::clone(&view.source), Some(at)))
    })
}

fn classic_stream(source: Arc<Source>, pos: Option<u64>) -> Object {
    static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
    let vtable = register_vtable_once(&TABLE, || {
        [
            classic_qi as *const () as usize,
            com::com_add_ref::<ClassicStream> as *const () as usize,
            com::com_release::<ClassicStream> as *const () as usize,
            classic_read as *const () as usize,
            classic_write as *const () as usize,
            classic_seek as *const () as usize,
            classic_resize as *const () as usize,
            classic_copy as *const () as usize,
            classic_commit as *const () as usize,
            classic_revert as *const () as usize,
            classic_region as *const () as usize,
            classic_region as *const () as usize,
            classic_stat as *const () as usize,
            classic_clone as *const () as usize,
        ]
    });
    ComObj::new(
        vtable,
        ClassicStream {
            source,
            cursor: pos.map(AtomicU64::new),
        },
    )
    .cast()
}

pub unsafe extern "win64" fn CreateStreamOverRandomAccessStream(
    stream: Object,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    publish(out, || {
        if stream.is_null() {
            return Err(E_POINTER);
        }
        let iid = Guid::read(iid).ok_or(E_POINTER)?;
        if iid != IID_IUnknown && iid != IID_IStream && iid != IID_ISequentialStream {
            return Err(E_NOINTERFACE);
        }
        let src = Source::new(query(stream, &IID_IRandomAccessStream)?, Api::WinRt);
        src.position()?;
        if src.access()? == (false, false) {
            return Err(STG_E_ACCESSDENIED);
        }
        Ok(classic_stream(src, None))
    })
}

// ---------------------------------------------------------------------------
// SHCore DllGetActivationFactory: Windows.Storage.Streams.RandomAccessStream
// (IRandomAccessStreamStatics: CopyAsync, CopySizeAsync, CopyAndCloseAsync)
// ---------------------------------------------------------------------------

unsafe fn readable_com(obj: Object, slots: usize) -> bool {
    if obj.is_null() {
        return false;
    }
    let table_ptr = obj.cast::<*const usize>();
    if !accessible(table_ptr, 1, false) {
        return false;
    }
    let table = table_ptr.read_unaligned();
    !table.is_null() && accessible(table, slots, false)
}

unsafe fn read_winrt_chunk(input: Object, scratch: &mut [u8]) -> Hr<u32> {
    let len = scratch.len() as u32;
    let buffer = ComPtr::from_raw(create_buffer(len, &[])?).ok_or(E_UNEXPECTED)?;
    let mut op: Object = null_mut();
    check(call(
        input,
        6,
        &[
            buffer.as_usize() as u64,
            len as u64,
            0,
            std::ptr::addr_of_mut!(op) as u64,
        ],
    ))?;
    let result = ComPtr::from_raw(completed::<Object>(op, true)?).ok_or(E_UNEXPECTED)?;
    let got = buffer_length(result.as_ptr())?;
    if got > len {
        return Err(STG_E_READFAULT);
    }
    if got != 0 {
        let (_access, data) = byte_access(result.as_ptr(), got)?;
        read_guest_io_bytes(data, &mut scratch[..got as usize])
            .map_err(|_| STG_E_INVALIDPOINTER)?;
    }
    Ok(got)
}

unsafe fn copy_winrt_streams(
    source: Object,
    dest: Object,
    limit: Option<u64>,
    close_dest: bool,
) -> Hr<u64> {
    let mut total = 0u64;
    let mut scratch = transfer_buffer(TRANSFER_LIMIT)?;
    loop {
        let want: u32 = match limit {
            Some(max) => {
                let rem = max.saturating_sub(total);
                if rem == 0 {
                    break;
                }
                rem.min(u64::from(TRANSFER_LIMIT)) as u32
            }
            None => TRANSFER_LIMIT,
        };
        let got = read_winrt_chunk(source, &mut scratch[..want as usize])?;
        if got == 0 {
            break;
        }
        let mut sent = 0u32;
        while sent < got {
            let n = winrt_write(dest, scratch.as_ptr().add(sent as usize), got - sent)?;
            if n == 0 {
                return Err(STG_E_WRITEFAULT);
            }
            sent += n;
        }
        total = total.checked_add(u64::from(got)).ok_or(STG_E_MEDIUMFULL)?;
    }
    if close_dest {
        let mut flush_op: Object = null_mut();
        check(call(dest, 7, &[std::ptr::addr_of_mut!(flush_op) as u64]))?;
        let flushed: u8 = completed(flush_op, false)?;
        if flushed == 0 {
            return Err(STG_E_WRITEFAULT);
        }
        if let Ok(closable) = query(dest, &IID_IClosable) {
            check(call(closable.as_ptr(), 6, &[]))?;
        }
    }
    Ok(total)
}

#[repr(C)]
struct RasStaticsObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static RAS_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static RAS_STATICS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

unsafe fn ras_statics_from_secondary(p: Object) -> *mut RasStaticsObj {
    p.cast::<u8>()
        .sub(std::mem::offset_of!(RasStaticsObj, vtbl_statics))
        .cast()
}

unsafe extern "win64" fn ras_fac_qi(
    this: *mut RasStaticsObj,
    riid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if this.is_null() || !accessible(riid, 1, false) {
        return E_POINTER;
    }
    let iid = riid.read_unaligned();
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        ras_fac_add_ref(this);
        out.write_unaligned(this.cast());
        S_OK
    } else if iid == IID_IRANDOM_ACCESS_STREAM_STATICS {
        ras_fac_add_ref(this);
        out.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_statics).cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ras_fac_add_ref(this: *mut RasStaticsObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ras_fac_release(this: *mut RasStaticsObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ras_fac_get_iids(
    _this: *mut RasStaticsObj,
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    if !accessible(count, 1, true) || !accessible(out, 1, true) {
        return E_POINTER;
    }
    count.write_unaligned(0);
    out.write_unaligned(null_mut());
    let list = [IID_IActivationFactory, IID_IRANDOM_ACCESS_STREAM_STATICS];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)).cast::<Guid>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        mem.add(idx).write_unaligned(*g);
    }
    count.write_unaligned(list.len() as u32);
    out.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn ras_fac_get_rcn(_this: *mut RasStaticsObj, out: *mut usize) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    publish(out, || rust_to_hstring(RC_RANDOM_ACCESS_STREAM))
}

unsafe extern "win64" fn ras_fac_get_trust(_this: *mut RasStaticsObj, out: *mut i32) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    publish(out, || Ok(0))
}

unsafe extern "win64" fn ras_fac_activate(
    _this: *mut RasStaticsObj,
    out: *mut Object,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    E_NOTIMPL
}

unsafe extern "win64" fn ras_stat_qi(p: Object, riid: *const Guid, out: *mut Object) -> HRESULT {
    if p.is_null() {
        if accessible(out, 1, true) {
            out.write_unaligned(null_mut());
        }
        return E_POINTER;
    }
    ras_fac_qi(ras_statics_from_secondary(p), riid, out)
}

unsafe extern "win64" fn ras_stat_add_ref(p: Object) -> u32 {
    ras_fac_add_ref(ras_statics_from_secondary(p))
}

unsafe extern "win64" fn ras_stat_release(p: Object) -> u32 {
    ras_fac_release(ras_statics_from_secondary(p))
}

unsafe extern "win64" fn ras_stat_get_iids(
    p: Object,
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    ras_fac_get_iids(ras_statics_from_secondary(p), count, out)
}

unsafe extern "win64" fn ras_stat_get_rcn(p: Object, out: *mut usize) -> HRESULT {
    ras_fac_get_rcn(ras_statics_from_secondary(p), out)
}

unsafe extern "win64" fn ras_stat_get_trust(p: Object, out: *mut i32) -> HRESULT {
    ras_fac_get_trust(ras_statics_from_secondary(p), out)
}

unsafe fn ras_stat_copy_common(
    source: Object,
    dest: Object,
    limit: Option<u64>,
    close_dest: bool,
    out: *mut Object,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !readable_com(source, 7) || !readable_com(dest, 8) {
        return E_INVALIDARG;
    }
    let (hr, total) = match copy_winrt_streams(source, dest, limit, close_dest) {
        Ok(total) => (S_OK, total),
        Err(hr) => (hr, 0),
    };
    let op = create_completed_async_op(
        IID_IAsyncOperationWithProgress_UINT64_UINT64,
        true,
        hr,
        AsyncResultVal::U64(total),
    );
    out.write_unaligned(op);
    S_OK
}

unsafe extern "win64" fn ras_stat_copy_async(
    _p: Object,
    source: Object,
    dest: Object,
    out: *mut Object,
) -> HRESULT {
    ras_stat_copy_common(source, dest, None, false, out)
}

unsafe extern "win64" fn ras_stat_copy_size_async(
    _p: Object,
    source: Object,
    dest: Object,
    bytes_to_copy: u64,
    out: *mut Object,
) -> HRESULT {
    ras_stat_copy_common(source, dest, Some(bytes_to_copy), false, out)
}

unsafe extern "win64" fn ras_stat_copy_and_close_async(
    _p: Object,
    source: Object,
    dest: Object,
    out: *mut Object,
) -> HRESULT {
    ras_stat_copy_common(source, dest, None, true, out)
}

fn ras_factory_vtable() -> *const usize {
    register_vtable_once(&RAS_FACTORY_VTBL, || {
        [
            ras_fac_qi as *const () as usize,
            ras_fac_add_ref as *const () as usize,
            ras_fac_release as *const () as usize,
            ras_fac_get_iids as *const () as usize,
            ras_fac_get_rcn as *const () as usize,
            ras_fac_get_trust as *const () as usize,
            ras_fac_activate as *const () as usize,
        ]
    })
}

fn ras_statics_vtable() -> *const usize {
    register_vtable_once(&RAS_STATICS_VTBL, || {
        [
            ras_stat_qi as *const () as usize,
            ras_stat_add_ref as *const () as usize,
            ras_stat_release as *const () as usize,
            ras_stat_get_iids as *const () as usize,
            ras_stat_get_rcn as *const () as usize,
            ras_stat_get_trust as *const () as usize,
            ras_stat_copy_async as *const () as usize,
            ras_stat_copy_size_async as *const () as usize,
            ras_stat_copy_and_close_async as *const () as usize,
        ]
    })
}

/// `shcore.dll!DllGetActivationFactory`.
/// Serves `Windows.Storage.Streams.RandomAccessStream` (`IRandomAccessStreamStatics`).
pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut Object,
) -> HRESULT {
    if !accessible(factory, 1, true) {
        return E_POINTER;
    }
    factory.write_unaligned(null_mut());
    if activatable_class_id == 0 {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    if class_name.is_empty() {
        return E_INVALIDARG;
    }
    if class_name == RC_RANDOM_ACCESS_STREAM {
        let obj = Box::into_raw(Box::new(RasStaticsObj {
            vtbl_factory: ras_factory_vtable(),
            vtbl_statics: ras_statics_vtable(),
            refs: AtomicU32::new(1),
        }));
        let hr = ras_fac_qi(obj, &IID_IActivationFactory, factory);
        ras_fac_release(obj);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{WindowsDeleteString, WindowsGetStringRawBuffer};
    use crate::misc::shlwapi::SHCreateMemStream;
    use crate::misc::windows_storage::DllGetActivationFactory as ws_get_activation_factory;

    unsafe fn classic(data: &[u8]) -> ComPtr {
        ComPtr::from_raw(SHCreateMemStream(data.as_ptr(), data.len() as u32)).unwrap()
    }

    unsafe fn memory_ras() -> ComPtr {
        let name = rust_to_hstring("Windows.Storage.Streams.InMemoryRandomAccessStream").unwrap();
        let mut factory = null_mut();
        assert_eq!(ws_get_activation_factory(name, &mut factory), S_OK);
        WindowsDeleteString(name);
        let factory = ComPtr::from_raw(factory).unwrap();
        ComPtr::from_raw(get(factory.as_ptr(), 6).unwrap()).unwrap()
    }

    unsafe fn forward(stream: &ComPtr) -> ComPtr {
        let mut out = null_mut();
        assert_eq!(
            CreateRandomAccessStreamOverStream(
                stream.as_ptr(),
                0,
                &IID_IRandomAccessStream,
                &mut out
            ),
            S_OK
        );
        ComPtr::from_raw(out).unwrap()
    }

    unsafe fn reverse(stream: &ComPtr) -> ComPtr {
        let mut out = null_mut();
        assert_eq!(
            CreateStreamOverRandomAccessStream(stream.as_ptr(), &IID_IStream, &mut out),
            S_OK
        );
        ComPtr::from_raw(out).unwrap()
    }

    unsafe fn offset(stream: &ComPtr, slot: usize, at: u64) -> ComPtr {
        let mut out: Object = null_mut();
        assert_eq!(
            call(
                stream.as_ptr(),
                slot,
                &[at, std::ptr::addr_of_mut!(out) as u64]
            ),
            S_OK
        );
        ComPtr::from_raw(out).unwrap()
    }

    unsafe fn read_ras(stream: &ComPtr, n: u32) -> Hr<Vec<u8>> {
        let input = stream.query_interface(&IID_IInputStream)?;
        let buffer = ComPtr::from_raw(create_buffer(n, &[])?).unwrap();
        let mut op: Object = null_mut();
        check(call(
            input.as_ptr(),
            6,
            &[
                buffer.as_usize() as u64,
                n as u64,
                0,
                std::ptr::addr_of_mut!(op) as u64,
            ],
        ))?;
        let result = ComPtr::from_raw(completed::<Object>(op, true)?).unwrap();
        let len = buffer_length(result.as_ptr())?;
        let (_hold, bytes) = byte_access(result.as_ptr(), len)?;
        Ok(std::slice::from_raw_parts(bytes, len as usize).to_vec())
    }

    unsafe fn write_ras(stream: &ComPtr, bytes: &[u8]) -> Hr<u32> {
        let output = stream.query_interface(&IID_IOutputStream)?;
        let buffer = ComPtr::from_raw(create_buffer(bytes.len() as u32, bytes)?).unwrap();
        let mut op: Object = null_mut();
        check(call(
            output.as_ptr(),
            6,
            &[buffer.as_usize() as u64, std::ptr::addr_of_mut!(op) as u64],
        ))?;
        completed(op, true)
    }

    unsafe fn seek_stream(stream: &ComPtr, delta: i64, origin: u32) -> u64 {
        let mut bytes = [0xa5u8; 10];
        let pos = bytes.as_mut_ptr().add(1).cast::<u64>();
        assert_eq!(
            call(
                stream.as_ptr(),
                5,
                &[delta as u64, origin as u64, pos as u64]
            ),
            S_OK
        );
        assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
        pos.read_unaligned()
    }

    #[test]
    fn random_access_stream_wraps_a_live_istream_with_independent_views() {
        unsafe {
            let source = classic(b"abcdef");
            assert_eq!(seek_stream(&source, 2, 0), 2);
            let ras = forward(&source);
            assert_eq!(com::com_call_add_ref(source.as_ptr()), 3);
            assert_eq!(com::com_call_release(source.as_ptr()), 2);
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(2));
            assert_eq!(get::<u64>(ras.as_ptr(), 6), Ok(6));
            assert_eq!(get::<u8>(ras.as_ptr(), 13), Ok(1));
            assert_eq!(get::<u8>(ras.as_ptr(), 14), Ok(1));
            assert_eq!(read_ras(&ras, 2).unwrap(), b"cd");
            assert_eq!(seek_stream(&source, 0, 1), 4);

            let view = offset(&ras, 8, 1);
            let output = offset(&ras, 9, 2);
            assert_eq!(read_ras(&view, 2).unwrap(), b"bc");
            assert_eq!(write_ras(&output, b"XYZ"), Ok(3));
            assert_eq!(read_ras(&view, 10).unwrap(), b"YZf");
            assert_eq!(seek_stream(&source, 0, 1), 4);
            let clone = ComPtr::from_raw(get(ras.as_ptr(), 12).unwrap()).unwrap();
            assert_eq!(get::<u64>(clone.as_ptr(), 10), Ok(0));
            assert_eq!(read_ras(&clone, 3).unwrap(), b"abX");
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(4));
            assert_eq!(seek_stream(&source, 3, 0), 3);
            assert_eq!(
                call(source.as_ptr(), 4, &[b"!".as_ptr() as u64, 1, 0]),
                S_OK
            );
            assert_eq!(read_ras(&clone, 3).unwrap(), b"!Zf");
            assert_eq!(call(clone.as_ptr(), 7, &[5]), S_OK);
            assert_eq!(stream_stat(source.as_ptr()).unwrap().cb_size, 5);
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(4));

            let input = ras.query_interface(&IID_IInputStream).unwrap();
            let close = input.query_interface(&IID_IClosable).unwrap();
            let identity = close.query_interface(&IID_IUnknown).unwrap();
            assert_eq!(identity.as_ptr(), ras.as_ptr());
            assert_eq!(call(close.as_ptr(), 6, &[]), S_OK);
            assert_eq!(call(close.as_ptr(), 6, &[]), S_OK);
            assert_eq!(get::<u64>(ras.as_ptr(), 6), Err(RO_E_CLOSED));
            assert_eq!(read_ras(&input, 1), Err(RO_E_CLOSED));
            // These views survive the original Close and continue sharing changes.
            assert_eq!(call(clone.as_ptr(), 11, &[0]), S_OK);
            assert_eq!(read_ras(&clone, 10).unwrap(), b"abX!Z");
            assert_eq!(write_ras(&output, b"Q"), Ok(1));
            assert_eq!(get::<u64>(clone.as_ptr(), 6), Ok(6));
            drop((view, output, clone));
            assert_eq!(com::com_call_add_ref(source.as_ptr()), 2);
            assert_eq!(com::com_call_release(source.as_ptr()), 1);
        }
    }

    #[test]
    fn random_access_tearoffs_report_identity_class_and_buffer_errors() {
        unsafe {
            let source = classic(b"xyz");
            let mut raw = [0xacu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<Object>();
            let mut iid = [0u8; 17];
            let iid_ptr = iid.as_mut_ptr().add(1).cast::<Guid>();
            iid_ptr.write_unaligned(IID_IInputStream);
            assert_eq!(
                CreateRandomAccessStreamOverStream(source.as_ptr(), 0, iid_ptr, out),
                S_OK
            );
            let input = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let ras = input.query_interface(&IID_IRandomAccessStream).unwrap();
            assert_ne!(input.as_ptr(), ras.as_ptr());
            let mut count = 0u32;
            let mut iids: *mut Guid = null_mut();
            assert_eq!(
                call(
                    input.as_ptr(),
                    3,
                    &[
                        std::ptr::addr_of_mut!(count) as u64,
                        std::ptr::addr_of_mut!(iids) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(count, 4);
            assert_eq!(std::slice::from_raw_parts(iids, 4), WINRT_IIDS);
            CoTaskMemFree(iids.cast());
            let name: usize = get(input.as_ptr(), 4).unwrap();
            let mut len = 0;
            let p = WindowsGetStringRawBuffer(name, &mut len);
            assert_eq!(
                crate::strings::read_wide_len(p, len as usize),
                "Windows.Storage.Streams.RandomAccessStreamOverStream"
            );
            WindowsDeleteString(name);
            assert_eq!(get::<i32>(input.as_ptr(), 5), Ok(0));

            let buf = ComPtr::from_raw(create_buffer(2, &[]).unwrap()).unwrap();
            for (n, option) in [(3, 0), (1, 4)] {
                out.write_unaligned(input.as_ptr());
                assert_eq!(
                    call(
                        input.as_ptr(),
                        6,
                        &[buf.as_usize() as u64, n, option, out as u64]
                    ),
                    E_INVALIDARG
                );
                assert!(out.read_unaligned().is_null());
            }
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(0));
            assert_eq!(
                call(
                    input.as_ptr(),
                    6,
                    &[buf.as_usize() as u64, 2, 1, out as u64]
                ),
                S_OK
            );
            let op = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let info = op.query_interface(&IID_IAsyncInfo).unwrap();
            assert_eq!(get::<i32>(info.as_ptr(), 7), Ok(1));
            assert_eq!(get::<i32>(info.as_ptr(), 8), Ok(S_OK));
            assert_eq!(call(op.as_ptr(), 10, &[out as u64]), S_OK);
            assert_eq!(out.read_unaligned(), buf.as_ptr());
            com::com_call_release(out.read_unaligned());
            assert_eq!(buffer_length(buf.as_ptr()), Ok(2));
            assert_eq!(call(info.as_ptr(), 10, &[]), S_OK);
            assert_eq!(call(op.as_ptr(), 10, &[out as u64]), RO_E_CLOSED);
            assert_eq!((raw[0], raw[9]), (0xac, 0xac));
        }
    }

    #[test]
    fn classic_adapter_to_storage_shares_bytes_and_clone_cursor_is_independent() {
        unsafe {
            let ras = memory_ras();
            let stream = reverse(&ras);
            let mut count_bytes = [0xffu8; 6];
            let count = count_bytes.as_mut_ptr().add(1).cast::<u32>();
            // Cross the adapter's bounded transfer size in both directions.
            let payload: Vec<u8> = (0..65543).map(|n| (n % 253) as u8).collect();
            assert_eq!(
                call(
                    stream.as_ptr(),
                    4,
                    &[payload.as_ptr() as u64, payload.len() as u64, count as u64]
                ),
                S_OK
            );
            assert_eq!(count.read_unaligned() as usize, payload.len());
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(payload.len() as u64));
            let st = stream_stat(stream.as_ptr()).unwrap();
            assert_eq!(
                (st.ty, st.grf_mode, st.cb_size),
                (2, STGM_READWRITE, payload.len() as u64)
            );
            assert_eq!(call(stream.as_ptr(), 8, &[0]), S_OK);
            assert_eq!(seek_stream(&stream, 0, 0), 0);
            let mut bytes = vec![0xf9; payload.len() + 2];
            assert_eq!(
                call(
                    stream.as_ptr(),
                    3,
                    &[
                        bytes.as_mut_ptr().add(1) as u64,
                        payload.len() as u64 + 1,
                        count as u64
                    ]
                ),
                S_FALSE
            );
            assert_eq!(count.read_unaligned() as usize, payload.len());
            assert_eq!(&bytes[1..1 + payload.len()], &payload);
            assert_eq!((bytes[0], bytes[payload.len() + 1]), (0xf9, 0xf9));
            assert_eq!((count_bytes[0], count_bytes[5]), (0xff, 0xff));

            assert_eq!(seek_stream(&stream, 2, 0), 2);
            let clone = ComPtr::from_raw(get(stream.as_ptr(), 13).unwrap()).unwrap();
            assert_eq!(seek_stream(&clone, 0, 1), 2);
            assert_eq!(
                call(clone.as_ptr(), 4, &[b"ABC".as_ptr() as u64, 3, 0]),
                S_OK
            );
            assert_eq!(seek_stream(&clone, 0, 1), 5);
            assert_eq!(seek_stream(&stream, 0, 1), 2);
            assert_eq!(read_ras(&ras, 3).unwrap(), b"ABC");
            assert_eq!(write_ras(&ras, b"DEF"), Ok(3));
            let mut block = [0u8; 3];
            assert_eq!(
                call(clone.as_ptr(), 3, &[block.as_mut_ptr() as u64, 3, 0]),
                S_OK
            );
            assert_eq!(&block, b"DEF");
            assert_eq!(call(stream.as_ptr(), 6, &[8]), S_OK);
            assert_eq!(get::<u64>(ras.as_ptr(), 6), Ok(8));
            assert_eq!(seek_stream(&stream, -6, 2), 2);
            assert_eq!(
                call(stream.as_ptr(), 5, &[u64::MAX, 0, 0]),
                STG_E_INVALIDFUNCTION
            );
            assert_eq!(seek_stream(&stream, 0, 1), 2);
            assert_eq!(
                call(stream.as_ptr(), 3, &[0, 1, count as u64]),
                STG_E_INVALIDPOINTER
            );
            assert_eq!(count.read_unaligned(), 0);
            let dest = classic(&[]);
            let mut got = 0u64;
            let mut sent = 0u64;
            assert_eq!(
                call(
                    stream.as_ptr(),
                    7,
                    &[
                        dest.as_usize() as u64,
                        6,
                        std::ptr::addr_of_mut!(got) as u64,
                        std::ptr::addr_of_mut!(sent) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!((got, sent), (6, 6));
            assert_eq!(seek_stream(&dest, 0, 0), 0);
            let mut copied = [0u8; 6];
            assert_eq!(
                call(dest.as_ptr(), 3, &[copied.as_mut_ptr() as u64, 6, 0]),
                S_OK
            );
            assert_eq!(&copied, b"ABCDEF");

            drop(stream);
            assert_eq!(seek_stream(&clone, 0, 0), 0);
            let close = ras.query_interface(&IID_IClosable).unwrap();
            assert_eq!(call(close.as_ptr(), 6, &[]), S_OK);
            assert_eq!(
                call(clone.as_ptr(), 3, &[block.as_mut_ptr() as u64, 3, 0]),
                RO_E_CLOSED
            );
        }
    }

    #[test]
    fn random_access_file_respects_access_modes_lifetime_and_read_invalidations() {
        unsafe {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let tag = format!("shcore-ras-{}-{nonce}", std::process::id());
            let dir = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&dir).unwrap();
            let mount = format!("T:\\{tag}");
            crate::path::add_mount(&mount, &dir);
            let host = dir.join("stream.bin");
            let file = crate::strings::to_wide_z(&format!("{mount}\\stream.bin"));
            let relative = crate::strings::to_wide_z("stream.bin");
            let mut out = null_mut();
            let open = |mode, out: *mut Object| {
                CreateRandomAccessStreamOnFile(file.as_ptr(), mode, &IID_IRandomAccessStream, out)
            };
            assert_eq!(
                CreateRandomAccessStreamOnFile(
                    relative.as_ptr(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out
                ),
                E_INVALIDARG
            );
            assert_eq!(open(2, &mut out), E_INVALIDARG);
            assert_eq!(open(1, &mut out), 0x8007_0002u32 as i32);
            assert!(!host.exists());
            std::fs::write(&host, b"ABCD").unwrap();
            assert_eq!(open(0, &mut out), S_OK);
            let reader = ComPtr::from_raw(out).unwrap();
            assert_eq!(get::<u8>(reader.as_ptr(), 13), Ok(1));
            assert_eq!(get::<u8>(reader.as_ptr(), 14), Ok(0));
            assert_eq!(read_ras(&reader, 2).unwrap(), b"AB");
            assert_eq!(write_ras(&reader, b"!"), Err(E_ACCESSDENIED));
            assert_eq!(call(reader.as_ptr(), 7, &[0]), E_ACCESSDENIED);
            assert_eq!(
                call(reader.as_ptr(), 9, &[0, std::ptr::addr_of_mut!(out) as u64]),
                E_ACCESSDENIED
            );
            assert!(out.is_null());
            let read_stream = reverse(&reader);
            assert_eq!(
                stream_stat(read_stream.as_ptr()).unwrap().grf_mode,
                STGM_READ
            );
            assert_eq!(
                call(read_stream.as_ptr(), 4, &[b"!".as_ptr() as u64, 1, 0]),
                STG_E_ACCESSDENIED
            );
            assert_eq!(open(1, &mut out), 0x8007_0020u32 as i32);
            assert!(out.is_null());
            // The file was changed outside this read-only handle.
            std::fs::write(&host, b"abcde").unwrap();
            assert_eq!(read_ras(&reader, 2), Err(HRESULT_FILE_INVALID));
            assert_eq!(get::<u64>(reader.as_ptr(), 10), Ok(2));
            drop((read_stream, reader));

            assert_eq!(open(1, &mut out), S_OK);
            let writable = ComPtr::from_raw(out).unwrap();
            assert_eq!(get::<u8>(writable.as_ptr(), 14), Ok(1));
            assert_eq!(get::<u64>(writable.as_ptr(), 6), Ok(5));
            let child = offset(&writable, 9, 2);
            let close = writable.query_interface(&IID_IClosable).unwrap();
            assert_eq!(call(close.as_ptr(), 6, &[]), S_OK);
            assert_eq!(write_ras(&child, b"!?"), Ok(2));
            let flushed: Object = get(child.as_ptr(), 7).unwrap();
            assert_eq!(completed::<u8>(flushed, false), Ok(1));
            assert_eq!(std::fs::read(&host).unwrap(), b"ab!?e");
            assert_eq!(open(1, &mut out), 0x8007_0020u32 as i32);
            drop(child);
            assert_eq!(open(0, &mut out), S_OK);
            assert_eq!(com::com_call_release(out), 0);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn random_access_destination_factory_and_invalid_arguments() {
        type Factory = ComObj<ComPtr>;
        unsafe extern "win64" fn factory_qi(
            this: *mut Factory,
            iid: *const Guid,
            out: *mut Object,
        ) -> HRESULT {
            com::qi_helper(this, iid, out, &[IID_DESTINATION_STREAM_FACTORY])
        }
        unsafe extern "win64" fn destination(this: *mut Factory, out: *mut Object) -> HRESULT {
            com_call_qi(ComObj::inner(this).as_ptr(), &IID_IStream, out)
        }

        unsafe {
            let base = classic(b"");
            let mut out = base.as_ptr();
            assert_eq!(
                CreateRandomAccessStreamOverStream(
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                CreateRandomAccessStreamOverStream(base.as_ptr(), 0, std::ptr::null(), &mut out),
                E_POINTER
            );
            assert_eq!(
                CreateRandomAccessStreamOverStream(base.as_ptr(), 0, &Guid::ZERO, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(
                CreateRandomAccessStreamOverStream(
                    base.as_ptr(),
                    9,
                    &IID_IRandomAccessStream,
                    &mut out
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateRandomAccessStreamOverStream(
                    base.as_ptr(),
                    1,
                    &IID_IRandomAccessStream,
                    &mut out
                ),
                E_NOINTERFACE
            );
            assert_eq!(
                CreateStreamOverRandomAccessStream(base.as_ptr(), &IID_IStream, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(
                CreateStreamOverRandomAccessStream(base.as_ptr(), &Guid::ZERO, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(
                CreateStreamOverRandomAccessStream(null_mut(), &IID_IStream, &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            let vtable = com::register_vtable([
                factory_qi as *const () as usize,
                com::com_add_ref::<ComPtr> as *const () as usize,
                com::com_release::<ComPtr> as *const () as usize,
                destination as *const () as usize,
            ]);
            let provider = ComObj::new(vtable.as_ptr(), base.clone());
            assert_eq!(
                CreateRandomAccessStreamOverStream(
                    provider.cast(),
                    1,
                    &IID_IOutputStream,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(ComObj::release(provider), 0);
            let output = ComPtr::from_raw(out).unwrap();
            assert_eq!(write_ras(&output, b"destination"), Ok(11));
            assert_eq!(seek_stream(&base, 0, 1), 11);
            let ras = output.query_interface(&IID_IRandomAccessStream).unwrap();
            let roundtrip = reverse(&ras);
            assert_eq!(seek_stream(&roundtrip, 0, 0), 0);
            let mut data = [0u8; 11];
            assert_eq!(
                call(roundtrip.as_ptr(), 3, &[data.as_mut_ptr() as u64, 11, 0]),
                S_OK
            );
            assert_eq!(&data, b"destination");
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(11));
        }
    }

    #[test]
    fn random_access_completion_handler_receives_the_retained_operation() {
        type Handler = ComObj<AtomicU32>;
        unsafe extern "win64" fn completed_handler(
            this: *mut Handler,
            op: Object,
            status: i32,
        ) -> HRESULT {
            if status != 1 {
                return E_FAIL;
            }
            match get::<u32>(op, 10) {
                Ok(count) => {
                    ComObj::inner(this).store(count, Ordering::Release);
                    S_OK
                }
                Err(hr) => hr,
            }
        }

        unsafe {
            let base = classic(&[]);
            let ras = forward(&base);
            let output = ras.query_interface(&IID_IOutputStream).unwrap();
            let buffer = ComPtr::from_raw(create_buffer(5, b"hello").unwrap()).unwrap();
            let mut raw: Object = null_mut();
            assert_eq!(
                call(
                    output.as_ptr(),
                    6,
                    &[buffer.as_usize() as u64, std::ptr::addr_of_mut!(raw) as u64]
                ),
                S_OK
            );
            let op = ComPtr::from_raw(raw).unwrap();
            let slots = com::register_vtable([
                0,
                com::com_add_ref::<AtomicU32> as *const () as usize,
                com::com_release::<AtomicU32> as *const () as usize,
                completed_handler as *const () as usize,
            ]);
            let handler = ComObj::new(slots.as_ptr(), AtomicU32::new(0));
            assert_eq!(call(op.as_ptr(), 8, &[handler as u64]), S_OK);
            assert_eq!(ComObj::inner(handler).load(Ordering::Acquire), 5);
            assert_eq!(ComObj::ref_count(handler), 2);
            drop(op);
            assert_eq!(ComObj::release(handler), 0);
        }
    }

    #[test]
    fn random_access_adapter_streams_large_buffers_and_short_final_reads() {
        unsafe {
            let source = classic(&[]);
            let ras = forward(&source);
            let len = 2 * TRANSFER_LIMIT + 31;
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            assert_eq!(write_ras(&ras, &data), Ok(len));
            assert_eq!(
                stream_stat(source.as_ptr()).unwrap().cb_size,
                u64::from(len)
            );
            assert_eq!(seek_stream(&source, 0, 0), 0);
            assert_eq!(read_ras(&ras, len + 7).unwrap(), data);
            assert_eq!(get::<u64>(ras.as_ptr(), 10), Ok(u64::from(len)));
        }
    }

    #[test]
    fn adapters_stage_overlapping_and_protected_foreign_buffers() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };

        // A provider that discards the supplied IBuffer and returns its own.
        type Foreign = ComObj<usize>;
        unsafe extern "win64" fn query_bytes(
            this: *mut Foreign,
            iid: *const Guid,
            out: *mut Object,
        ) -> HRESULT {
            com::qi_helper(this, iid, out, &[IID_IBufferByteAccess])
        }
        unsafe extern "win64" fn bytes(this: *mut Foreign, out: *mut *mut u8) -> HRESULT {
            out.write_unaligned(*ComObj::inner(this) as *mut u8);
            S_OK
        }
        unsafe extern "win64" fn length(_this: *mut Foreign, out: *mut u32) -> HRESULT {
            out.write_unaligned(4);
            S_OK
        }
        unsafe extern "win64" fn read_async(
            this: *mut ComObj<ComPtr>,
            _provided: Object,
            _count: u32,
            _options: u32,
            out: *mut Object,
        ) -> HRESULT {
            let own = ComObj::inner(this);
            com::com_call_add_ref(own.as_ptr());
            out.write_unaligned(create_completed_async_op(
                IID_IAsyncOperationWithProgress_IBuffer_UINT32,
                true,
                S_OK,
                AsyncResultVal::ComPtr(own.as_usize()),
            ));
            S_OK
        }

        unsafe {
            let result_slots = com::register_vtable([
                query_bytes as *const () as usize,
                com::com_add_ref::<usize> as *const () as usize,
                com::com_release::<usize> as *const () as usize,
                bytes as *const () as usize,
                0,
                0,
                length as *const () as usize,
                length as *const () as usize,
            ]);
            let input_slots = com::register_vtable([
                0,
                com::com_add_ref::<ComPtr> as *const () as usize,
                com::com_release::<ComPtr> as *const () as usize,
                0,
                0,
                0,
                read_async as *const () as usize,
            ]);
            let read = |src: *mut u8, dst: *mut u8| {
                let result = ComObj::new(result_slots.as_ptr(), src as usize);
                let own = ComPtr::from_raw(result.cast()).unwrap();
                let input = ComObj::new(input_slots.as_ptr(), own);
                let status = winrt_read(input.cast(), dst, &mut [0; 4]);
                assert_eq!(ComObj::ref_count(result), 1);
                assert_eq!(ComObj::release(input), 0);
                status
            };

            let mut overlap = *b"ABCDE!";
            let start = overlap.as_mut_ptr();
            assert_eq!(read(start, start.add(1)), Ok(4));
            assert_eq!(&overlap, b"AABCD!");

            let pages = VirtualAlloc(null_mut(), 16384, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let boundary = pages.cast::<u8>().add(4096);
            std::ptr::copy_nonoverlapping(b"123456".as_ptr(), boundary.sub(6), 6);
            let mut old = 0;
            assert_ne!(
                VirtualProtect(boundary.cast(), 4096, PAGE_NOACCESS, &mut old),
                0
            );
            let mut dst = *b"keep";
            assert_eq!(
                read(boundary.sub(2), dst.as_mut_ptr()),
                Err(STG_E_INVALIDPOINTER)
            );
            assert_eq!(&dst, b"keep");
            // A readable 4 KiB sibling of a protected page still works.
            assert_eq!(read(boundary.sub(4), dst.as_mut_ptr()), Ok(4));
            assert_eq!(&dst, b"3456");

            // The reciprocal adapter also receives caller-owned IBuffers.
            let source = classic(b"test");
            let ras = forward(&source);
            let input = ras.query_interface(&IID_IInputStream).unwrap();
            let output = ras.query_interface(&IID_IOutputStream).unwrap();
            let foreign = ComObj::new(result_slots.as_ptr(), boundary.sub(2) as usize);
            let mut op: Object = null_mut();
            let out = std::ptr::addr_of_mut!(op) as u64;
            assert_eq!(call(output.as_ptr(), 6, &[foreign as u64, out]), S_OK);
            assert_eq!(completed::<u32>(op, true), Err(STG_E_INVALIDPOINTER));
            assert_eq!(seek_stream(&source, 0, 1), 0);
            assert_eq!(call(input.as_ptr(), 6, &[foreign as u64, 4, 0, out]), S_OK);
            assert_eq!(completed::<Object>(op, true), Err(STG_E_INVALIDPOINTER));
            assert_eq!(ComObj::release(foreign), 0);
            assert_eq!(read(boundary.sub(4), dst.as_mut_ptr()), Ok(4));
            assert_eq!(&dst, b"3456");
            assert_ne!(VirtualFree(pages, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn classic_adapter_rejects_unfinished_and_failed_async_operations() {
        type Pending = ComObj<Arc<AtomicBool>>;
        unsafe extern "win64" fn pending_qi(
            this: *mut Pending,
            iid: *const Guid,
            out: *mut Object,
        ) -> HRESULT {
            com::qi_helper(this, iid, out, &[IID_IAsyncInfo])
        }
        unsafe extern "win64" fn started(_this: *mut Pending, out: *mut i32) -> HRESULT {
            out.write_unaligned(0);
            S_OK
        }
        unsafe extern "win64" fn cancel(this: *mut Pending) -> HRESULT {
            ComObj::inner(this).store(true, Ordering::Release);
            S_OK
        }
        unsafe {
            let cancelled = Arc::new(AtomicBool::new(false));
            let slots = com::register_vtable([
                pending_qi as *const () as usize,
                com::com_add_ref::<Arc<AtomicBool>> as *const () as usize,
                com::com_release::<Arc<AtomicBool>> as *const () as usize,
                0,
                0,
                0,
                0,
                started as *const () as usize,
                0,
                cancel as *const () as usize,
                0,
            ]);
            let op = ComObj::new(slots.as_ptr(), Arc::clone(&cancelled));
            assert_eq!(completed::<u32>(op.cast(), true), Err(E_PENDING));
            assert!(cancelled.load(Ordering::Acquire));
            assert_eq!(Arc::strong_count(&cancelled), 1);
            assert_eq!(completed::<u32>(null_mut(), true), Err(E_UNEXPECTED));
            let failed = create_completed_async_op(
                IID_IAsyncOperationWithProgress_UINT32_UINT32,
                true,
                STG_E_WRITEFAULT,
                AsyncResultVal::U32(0),
            );
            assert_eq!(completed::<u32>(failed, true), Err(STG_E_WRITEFAULT));
        }
    }

    #[test]
    fn dll_get_activation_factory_copies_random_access_streams() {
        unsafe {
            // Negative checks: null out, null/empty class ID, unknown class ID.
            assert_eq!(DllGetActivationFactory(0, null_mut()), E_POINTER);
            let mut out: Object = null_mut();
            assert_eq!(DllGetActivationFactory(0, &mut out), E_INVALIDARG);
            let unknown = rust_to_hstring("Windows.Storage.Streams.DoesNotExist").unwrap();
            assert_eq!(
                DllGetActivationFactory(unknown, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            WindowsDeleteString(unknown);

            // Positive activation with unaligned out pointer.
            let cls = rust_to_hstring(RC_RANDOM_ACCESS_STREAM).unwrap();
            let mut raw = [0x5au8; 10];
            let unaligned = raw.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(DllGetActivationFactory(cls, unaligned), S_OK);
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));
            WindowsDeleteString(cls);
            let fac = ComPtr::from_raw(unaligned.read_unaligned()).unwrap();

            // ActivateInstance is E_NOTIMPL on static-only RandomAccessStream.
            let mut inst: Object = null_mut();
            assert_eq!(
                call(fac.as_ptr(), 6, &[std::ptr::addr_of_mut!(inst) as u64]),
                E_NOTIMPL
            );
            assert!(inst.is_null());

            let statics = fac
                .query_interface(&IID_IRANDOM_ACCESS_STREAM_STATICS)
                .unwrap();

            // CopySizeAsync: copy 5 bytes from a 12-byte stream into a fresh memory RAS.
            let src_classic = classic(b"0123456789AB");
            let src_ras = forward(&src_classic);
            let src_in = src_ras.query_interface(&IID_IInputStream).unwrap();
            let dst_ras = memory_ras();
            let dst_out = dst_ras.query_interface(&IID_IOutputStream).unwrap();

            let mut op: Object = null_mut();
            assert_eq!(
                call(
                    statics.as_ptr(),
                    7,
                    &[
                        src_in.as_usize() as u64,
                        dst_out.as_usize() as u64,
                        5,
                        std::ptr::addr_of_mut!(op) as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(completed::<u64>(op, true), Ok(5));
            assert_eq!(call(dst_ras.as_ptr(), 11, &[0]), S_OK);
            assert_eq!(read_ras(&dst_ras, 16).unwrap(), b"01234");

            // CopyAsync: copy the remaining 7 bytes.
            let dst2_ras = memory_ras();
            let dst2_out = dst2_ras.query_interface(&IID_IOutputStream).unwrap();
            let mut op2: Object = null_mut();
            assert_eq!(
                call(
                    statics.as_ptr(),
                    6,
                    &[
                        src_in.as_usize() as u64,
                        dst2_out.as_usize() as u64,
                        std::ptr::addr_of_mut!(op2) as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(completed::<u64>(op2, true), Ok(7));
            assert_eq!(call(dst2_ras.as_ptr(), 11, &[0]), S_OK);
            assert_eq!(read_ras(&dst2_ras, 16).unwrap(), b"56789AB");

            // CopyAndCloseAsync: copy full stream and close destination adapter.
            let src3 = classic(b"close-me!");
            let src3_ras = forward(&src3);
            let src3_in = src3_ras.query_interface(&IID_IInputStream).unwrap();
            let dst3_classic = classic(&[]);
            let dst3_ras = forward(&dst3_classic);
            let dst3_out = dst3_ras.query_interface(&IID_IOutputStream).unwrap();
            let mut op3: Object = null_mut();
            assert_eq!(
                call(
                    statics.as_ptr(),
                    8,
                    &[
                        src3_in.as_usize() as u64,
                        dst3_out.as_usize() as u64,
                        std::ptr::addr_of_mut!(op3) as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(completed::<u64>(op3, true), Ok(9));
            // Destination RandomAccessStreamOverStream was closed by CopyAndCloseAsync.
            assert_eq!(get::<u64>(dst3_ras.as_ptr(), 6), Err(RO_E_CLOSED));
            // Underlying classic IStream retained the flushed bytes.
            assert_eq!(seek_stream(&dst3_classic, 0, 0), 0);
            let mut back = [0u8; 9];
            assert_eq!(
                call(dst3_classic.as_ptr(), 3, &[back.as_mut_ptr() as u64, 9, 0]),
                S_OK
            );
            assert_eq!(&back, b"close-me!");

            // Invalid arguments on statics methods.
            assert_eq!(call(statics.as_ptr(), 6, &[0, 0, 0]), E_POINTER);
            assert_eq!(
                call(
                    statics.as_ptr(),
                    6,
                    &[0, dst2_out.as_usize() as u64, std::ptr::addr_of_mut!(op) as u64]
                ),
                E_INVALIDARG
            );
        }
    }
}
