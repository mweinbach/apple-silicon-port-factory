//! Local IBuffer marshaling as specified by robuffer.h and
//! Microsoft Learn RoGetBufferMarshaler. The runtime publishes a normal
//! standard OBJREF for a snapshot of the IBuffer. The snapshot retains
//! the original IBuffer until the last reader releases it, and setting
//! the new Length copies its contents back through IBufferByteAccess.

use super::*;
use crate::com::IID_IInspectable;
use crate::misc::oleaut32::marshal::LIMIT;
use crate::misc::windows_storage::{create_buffer_copy, IID_IBuffer, IID_IBufferByteAccess};
use std::sync::atomic::AtomicBool;

static TABLE: OnceLock<[usize; 9]> = OnceLock::new();

pub(super) unsafe fn recognized(marshal: *mut c_void) -> bool {
    TABLE.get().is_some_and(|table| {
        validate(marshal.cast::<usize>(), false).is_ok()
            && marshal.cast::<*const usize>().read_unaligned() == table.as_ptr()
    })
}

fn check_status(hr: HRESULT) -> ComResult<()> {
    if hr == S_OK {
        Ok(())
    } else {
        Err(if hr < 0 { hr } else { E_FAIL })
    }
}

unsafe fn property<T: Default>(object: *mut c_void, slot: usize) -> ComResult<T> {
    let mut value = T::default();
    let target = method(object, slot)?;
    let hr = crate::call_guest8(
        target,
        object as u64,
        std::ptr::addr_of_mut!(value) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    check_status(hr)?;
    Ok(value)
}

struct Buffer {
    object: ComPtr,
    access: ComPtr,
}
impl Buffer {
    unsafe fn open(source: *mut c_void) -> ComResult<Self> {
        let object = query(source, &IID_IBuffer)?;
        let access = query(object.as_ptr(), &IID_IBufferByteAccess)?;
        Ok(Self { object, access })
    }

    unsafe fn snapshot(&self) -> ComResult<(u32, Vec<u8>)> {
        let capacity = property::<u32>(self.object.as_ptr(), 6)?;
        let len = property::<u32>(self.object.as_ptr(), 7)? as usize;
        if len > capacity as usize || capacity as usize > LIMIT {
            return Err(E_INVALIDARG);
        }
        let mut bytes = Vec::new();
        if len != 0 {
            let p = self.pointer(len, false)?;
            bytes.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
            bytes.extend_from_slice(std::slice::from_raw_parts(p, len));
        }
        Ok((capacity, bytes))
    }

    unsafe fn pointer(&self, len: usize, write: bool) -> ComResult<*mut u8> {
        let p = property::<usize>(self.access.as_ptr(), 3)? as *mut u8;
        check(p, len, write).map_err(|_| E_POINTER)?;
        Ok(p)
    }

    unsafe fn commit(&self, bytes: &[u8]) -> ComResult<()> {
        let len = bytes.len();
        let capacity = property::<u32>(self.object.as_ptr(), 6)? as usize;
        if len > capacity || len > LIMIT {
            return Err(E_INVALIDARG);
        }
        let put = method(self.object.as_ptr(), 8)?;
        let mut previous = Vec::new();
        if len != 0 {
            previous.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
            let p = self.pointer(len, true)?;
            previous.extend_from_slice(std::slice::from_raw_parts(p, len));
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, len);
        }
        let hr = crate::call_guest8(
            put,
            self.object.as_usize() as u64,
            len as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr != S_OK && len != 0 {
            // The setter may have reallocated its storage or called back
            // into the application. Never reuse a stale byte-access pointer.
            if let Ok(p) = self.pointer(len, true) {
                if std::slice::from_raw_parts(p, len) == bytes {
                    std::ptr::copy_nonoverlapping(previous.as_ptr(), p, len);
                }
            }
        }
        check_status(hr)
    }
}

pub(in crate::misc) unsafe fn read_buffer(object: *mut c_void) -> ComResult<Vec<u8>> {
    Buffer::open(object)?.snapshot().map(|(_, bytes)| bytes)
}

pub(in crate::misc) struct CopyBack {
    original: Buffer,
    owner: Option<Owner>,
    busy: AtomicBool,
}

impl CopyBack {
    pub(in crate::misc) fn agile(&self) -> bool {
        self.owner.is_none()
    }
    pub(in crate::misc) unsafe fn publish(&self, p: *const u8, len: u32) -> HRESULT {
        if let Some(owner) = self.owner {
            if let Err(hr) = owner.ensure_current() {
                return hr;
            }
        }
        if self.busy.swap(true, Ordering::AcqRel) {
            return E_FAIL;
        }

        let result = (|| {
            let len = len as usize;
            if len > LIMIT {
                return Err(E_INVALIDARG);
            }
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
            if len != 0 {
                bytes.extend_from_slice(std::slice::from_raw_parts(p, len));
            }
            self.original.commit(&bytes)
        })();
        self.busy.store(false, Ordering::Release);
        status(result)
    }
}

pub(super) unsafe fn replica(object: *mut c_void, iid: Guid) -> ComResult<ComPtr> {
    if !matches!(
        iid,
        IID_IBuffer | IID_IBufferByteAccess | IID_IInspectable | IID_IUnknown
    ) {
        return Err(E_NOINTERFACE);
    }
    let owner = Owner::current();
    let original = Buffer::open(object)?;
    let (capacity, bytes) = original.snapshot()?;
    let agile = optional(original.object.as_ptr(), &IID_IAgileObject)?.is_some();
    owner.ensure_current()?;
    let copy = CopyBack {
        original,
        owner: (!agile).then_some(owner),
        busy: AtomicBool::new(false),
    };
    let buffer = create_buffer_copy(capacity, &bytes, Some(copy))?;
    ComPtr::from_raw(buffer).ok_or(E_OUTOFMEMORY)
}

unsafe extern "win64" fn copy_to_stream(
    this: *mut Marshal,
    stream: *mut c_void,
    iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
) -> HRESULT {
    status((|| {
        options(context, data, flags)?;
        if this.is_null() || stream.is_null() || object.is_null() {
            return Err(E_INVALIDARG);
        }
        if current_apartment_id().is_none() {
            return Err(CO_E_NOTINITIALIZED);
        }
        let requested = iid_at(iid)?;
        method(stream, 4)?;
        if optional(object, &IID_INoMarshal)?.is_some() {
            return Err(CO_E_NOT_SUPPORTED);
        }
        let copy = replica(object, requested)?;
        check_status(standard_marshal(
            this,
            stream,
            &requested,
            copy.as_ptr(),
            context,
            data,
            flags,
        ))
    })())
}

pub unsafe extern "win64" fn RoGetBufferMarshaler(out: *mut *mut c_void) -> HRESULT {
    status((|| {
        out_slot(out)?;
        let table = register_vtable_once(&TABLE, || {
            [
                standard_qi as *const () as usize,
                com_add_ref::<Standard> as *const () as usize,
                com_release::<Standard> as *const () as usize,
                standard_class as *const () as usize,
                standard_size as *const () as usize,
                copy_to_stream as *const () as usize,
                standard_unmarshal as *const () as usize,
                standard_release_data as *const () as usize,
                standard_disconnect as *const () as usize,
            ]
        });
        out.write_unaligned(Marshal::new(table, Standard::new()).cast());
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
    use crate::misc::windows_storage::create_buffer;

    unsafe extern "win64" fn custom_qi(
        this: *mut ComObj<ComPtr>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if iid.read_unaligned() == IID_IMarshal {
            return RoGetBufferMarshaler(out);
        }
        com_call_qi(ComObj::inner(this).as_ptr(), iid, out)
    }

    unsafe fn copy(automatic: bool) {
        let source = ComPtr::from_raw(create_buffer(8, b"abc").unwrap()).unwrap();
        let stream = ComPtr::from_raw(memory_stream(&[])).unwrap();
        let mut raw = null_mut();
        assert_eq!(RoGetBufferMarshaler(&mut raw), S_OK);
        let marshaler = ComPtr::from_raw(raw).unwrap();
        assert_eq!(
            crate::lookup("wintypes.dll", "RoGetBufferMarshaler"),
            Some(RoGetBufferMarshaler as *const ())
        );
        if automatic {
            static CUSTOM: OnceLock<[usize; 3]> = OnceLock::new();
            let table = register_vtable_once(&CUSTOM, || {
                [
                    custom_qi as *const () as usize,
                    com_add_ref::<ComPtr> as *const () as usize,
                    com_release::<ComPtr> as *const () as usize,
                ]
            });
            let custom = ComPtr::from_raw(ComObj::new(table, source.clone()).cast()).unwrap();
            assert_eq!(
                CoMarshalInterface(
                    stream.as_ptr(),
                    &IID_IBuffer,
                    custom.as_ptr(),
                    3,
                    null_mut(),
                    0
                ),
                S_OK
            );
        } else {
            assert_eq!(
                copy_to_stream(
                    marshaler.as_ptr().cast(),
                    stream.as_ptr(),
                    &IID_IBuffer,
                    source.as_ptr(),
                    2,
                    null_mut(),
                    0
                ),
                CO_E_NOT_SUPPORTED
            );
            assert_eq!(
                copy_to_stream(
                    marshaler.as_ptr().cast(),
                    stream.as_ptr(),
                    &IID_IBuffer,
                    source.as_ptr(),
                    3,
                    null_mut(),
                    0
                ),
                S_OK
            );
        }
        let from = Buffer::open(source.as_ptr()).unwrap();
        from.pointer(3, true).unwrap().write(b'x');
        assert_eq!(com_call_slot(stream.as_ptr(), 5, 0, 0, 0), S_OK);

        let mut result = null_mut();
        assert_eq!(
            CoUnmarshalInterface(stream.as_ptr(), &IID_IBuffer, &mut result),
            S_OK
        );
        assert_ne!(source.as_ptr(), result);
        let clone = ComPtr::from_raw(result).unwrap();
        let target = Buffer::open(clone.as_ptr()).unwrap();
        assert_eq!(target.snapshot().unwrap(), (8, b"abc".to_vec()));
        assert_eq!(from.snapshot().unwrap(), (8, b"xbc".to_vec()));
        std::ptr::copy_nonoverlapping(b"wxyz".as_ptr(), target.pointer(4, true).unwrap(), 4);
        assert_eq!(com_call_slot(clone.as_ptr(), 8, 9, 0, 0), E_INVALIDARG);
        assert_eq!(from.snapshot().unwrap(), (8, b"xbc".to_vec()));
        assert_eq!(com_call_slot(clone.as_ptr(), 8, 4, 0, 0), S_OK);
        assert_eq!(from.snapshot().unwrap(), (8, b"wxyz".to_vec()));
        assert_eq!(com_call_slot(clone.as_ptr(), 8, 0, 0, 0), S_OK);
        assert_eq!(read_buffer(source.as_ptr()).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn explicit_and_projection_buffer_marshaling_commit_only_on_length_change() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            assert_eq!(RoGetBufferMarshaler(null_mut()), E_POINTER);
            copy(false);
            copy(true);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
