//! MAPI attachment storage over IStream or ILockBytes. Wine 12.0-rc2
//! mapi32.spec and mapistub.spec fix the decorated Win64 slot at 194.
//! Interface and flag contracts follow Microsoft Learn HrIStorageFromStream,
//! mapiutil.h and mapispi.h. The COM layouts follow Wine's objidl.idl.
//! Copyright 2002 Ove Kaaven. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_qi, IID_IStream};
use crate::misc::{coml2, ole32::ole_storage::ole_stream};
use std::sync::atomic::{AtomicBool, Ordering};

const CURRENT: u32 = 0x1000_0000;
const MODIFY: u32 = 0x2;
const CREATE: u32 = 0x1000;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_SEEKERROR: HRESULT = 0x8003_0019u32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00fbu32 as i32;
const MAPI_E_NO_SUPPORT: HRESULT = 0x8004_0102u32 as i32;

// A private ILockBytes retains the attachment and translates offsets for
// COML2. During parsing expose only the validated snapshot. A mutable
// source must not replace its length or headers between Stat and ReadAt.
struct Window {
    backing: Backing,
    base: u64,
    initial: Mutex<Option<Vec<u8>>>,
    busy: AtomicBool,
}
type WindowPtr = *mut ComObj<Window>;

struct Active(WindowPtr);
impl Drop for Active {
    fn drop(&mut self) {
        unsafe {
            ComObj::inner(self.0).busy.store(false, Ordering::Release);
            com_release(self.0);
        }
    }
}

unsafe fn with_window(this: WindowPtr, f: impl FnOnce(&Window) -> Hr<HRESULT>) -> HRESULT {
    let window = ComObj::inner(this);
    if window.busy.swap(true, Ordering::Acquire) {
        return STG_E_INUSE;
    }
    com_add_ref(this);
    let _active = Active(this);
    f(window).unwrap_or_else(|hr| hr)
}

unsafe extern "win64" fn window_qi(this: WindowPtr, iid: *const Guid, out: Output) -> HRESULT {
    crate::com::qi_helper(this, iid, out, &[IID_ILockBytes])
}

unsafe extern "win64" fn window_read(
    this: WindowPtr,
    offset: u64,
    data: *mut u8,
    size: u32,
    done: *mut u32,
) -> HRESULT {
    if let Err(hr) = count(done, 0) {
        return hr;
    }
    if size != 0 && (data.is_null() || inaccessible(data as usize, size as usize, true).is_some()) {
        return STG_E_INVALIDPOINTER;
    }
    with_window(this, |window| {
        let image = window.initial.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bytes) = &*image {
            let start = (offset as usize).min(bytes.len());
            let n = (size as usize).min(bytes.len() - start);
            if n > 0 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr().add(start), data, n);
            }
            count(done, n as u32)?;
            return Ok(if n == size as usize { S_OK } else { S_FALSE });
        }
        drop(image);
        let absolute = offset.checked_add(window.base).ok_or(STG_E_SEEKERROR)?;
        let (hr, n) = window.backing.transfer(false, absolute, data, size)?;
        count(done, n)?;
        Ok(hr)
    })
}

unsafe extern "win64" fn window_write(
    this: WindowPtr,
    offset: u64,
    data: *const u8,
    size: u32,
    done: *mut u32,
) -> HRESULT {
    if let Err(hr) = count(done, 0) {
        return hr;
    }
    if size != 0 && (data.is_null() || inaccessible(data as usize, size as usize, false).is_some())
    {
        return STG_E_INVALIDPOINTER;
    }
    let Some(end) = offset.checked_add(size as u64) else {
        return STG_E_MEDIUMFULL;
    };
    if end > ole_stream::MAX_CFB as u64 {
        log::warn!("HrIStorageFromStream cannot write an attachment requiring an external DIFAT");
        return STG_E_MEDIUMFULL;
    }
    with_window(this, |window| {
        window.base.checked_add(end).ok_or(STG_E_MEDIUMFULL)?;
        let (hr, n) = window
            .backing
            .transfer(true, window.base + offset, data.cast_mut(), size)?;
        count(done, n)?;
        Ok(hr)
    })
}

unsafe extern "win64" fn window_flush(this: WindowPtr) -> HRESULT {
    with_window(this, |window| window.backing.flush())
}
unsafe extern "win64" fn window_resize(this: WindowPtr, size: u64) -> HRESULT {
    if size > ole_stream::MAX_CFB as u64 {
        return STG_E_MEDIUMFULL;
    }
    with_window(this, |window| {
        let total = window.base.checked_add(size).ok_or(STG_E_MEDIUMFULL)?;
        window.backing.call(6, &[total])
    })
}

unsafe extern "win64" fn window_region(
    _this: WindowPtr,
    _offset: u64,
    _size: u64,
    _mode: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn window_stat(this: WindowPtr, out: *mut STATSTG, _flags: u32) -> HRESULT {
    if !valid(out, true) {
        return STG_E_INVALIDPOINTER;
    }
    with_window(this, |window| {
        let size = window
            .initial
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(Vec::len);
        let size = if let Some(len) = size {
            len as u64
        } else {
            window
                .backing
                .stat(STATFLAG_NONAME)?
                .cb_size
                .checked_sub(window.base)
                .ok_or(STG_E_SEEKERROR)?
        };
        if !valid(out, true) {
            return Err(STG_E_INVALIDPOINTER);
        }
        out.write_unaligned(STATSTG {
            ty: STGTY_LOCKBYTES,
            cb_size: size,
            ..Default::default()
        });
        Ok(S_OK)
    })
}

unsafe fn open_writable(
    backing: Backing,
    base: u64,
    initial: Option<Vec<u8>>,
    flags: u32,
) -> Hr<Object> {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            window_qi as *const () as usize,
            com_add_ref::<Window> as *const () as usize,
            com_release::<Window> as *const () as usize,
            window_read as *const () as usize,
            window_write as *const () as usize,
            window_flush as *const () as usize,
            window_resize as *const () as usize,
            window_region as *const () as usize,
            window_region as *const () as usize,
            window_stat as *const () as usize,
        ]
    });
    let window = ComObj::new(
        table,
        Window {
            backing,
            base,
            initial: Mutex::new(initial),
            busy: AtomicBool::new(false),
        },
    );
    let owner = ComPtr::from_raw(window.cast()).ok_or(E_UNEXPECTED)?;
    let mut result = null_mut();
    let hr = if flags & CREATE != 0 {
        coml2::StgCreateDocfileOnILockBytes(owner.as_ptr(), 0x1012, 0, &mut result)
    } else {
        coml2::StgOpenStorageOnILockBytes(
            owner.as_ptr(),
            null_mut(),
            0x12,
            std::ptr::null(),
            0,
            &mut result,
        )
    };
    if hr < 0 {
        return Err(hr);
    }
    ComObj::inner(window)
        .initial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let storage = ComPtr::from_raw(result).ok_or(E_UNEXPECTED)?;
    // CREATE alone initializes a new document. Only MODIFY grants
    // subsequent write access, including to child interfaces.
    Ok(if flags & MODIFY != 0 {
        storage.into_raw()
    } else {
        asynchronous::attachment(owner, storage)
    })
}

unsafe fn read_image(backing: &Backing, base: u64) -> Hr<Vec<u8>> {
    let length = backing
        .stat(STATFLAG_NONAME)?
        .cb_size
        .checked_sub(base)
        .ok_or(STG_E_SEEKERROR)?;
    if !(512..=ole_stream::MAX_CFB as u64).contains(&length) {
        log::warn!(
            "HrIStorageFromStream requires a supported compound attachment length, got {length}"
        );
        return Err(STG_E_INVALIDHEADER);
    }
    let mut bytes = vec![0u8; length as usize];
    let read = backing.transfer(false, base, bytes.as_mut_ptr(), length as u32);
    if matches!(backing, Backing::Stream(_)) {
        let restored = backing.call(5, &[base, 0, 0]);
        if read.is_ok() {
            restored?;
        }
    }
    let (_, got) = read?;
    if u64::from(got) != length {
        return Err(STG_E_READFAULT);
    }
    Ok(bytes)
}

unsafe fn open(input: Object, id: *const Guid, flags: u32) -> Hr<Object> {
    if input.is_null() || flags & !(CURRENT | MODIFY | CREATE) != 0 {
        return Err(E_INVALIDARG);
    }
    let id = if id.is_null() {
        IID_IStream
    } else if valid(id, false) {
        id.read_unaligned()
    } else {
        return Err(E_INVALIDARG);
    };
    if !matches!(id, IID_IStream | IID_ILockBytes) {
        return Err(E_NOINTERFACE);
    }
    if id == IID_ILockBytes && flags & CURRENT != 0 {
        log::warn!("HrIStorageFromStream STGSTRM_CURRENT requires an IStream cursor");
        return Err(MAPI_E_NO_SUPPORT);
    }
    interface::method(input, 0)?;
    let mut raw = null_mut();
    let hr = com_call_qi(input, &id, &mut raw);
    let owner = crate::misc::combase::instance::owned(hr, raw)?;
    let backing = if id == IID_ILockBytes {
        Backing::Bytes(owner)
    } else {
        Backing::Stream(owner)
    };
    let mut base = 0u64;
    if id == IID_IStream {
        let origin = u64::from(flags & CURRENT != 0);
        backing.call(5, &[0, origin, std::ptr::addr_of_mut!(base) as u64])?;
        if base > i64::MAX as u64 || (origin == 0 && base != 0) {
            return Err(STG_E_SEEKERROR);
        }
    }
    if flags & (MODIFY | CREATE) != 0 {
        for slot in [4, 6, if id == IID_IStream { 8 } else { 5 }] {
            interface::method(raw, slot)?;
        }
        let initial = if flags & CREATE != 0 {
            None
        } else {
            let bytes = read_image(&backing, base)?;
            if ole_stream::validate_compound(&bytes).is_none() {
                log::warn!(
                    "HrIStorageFromStream rejected a malformed or unsupported compound attachment"
                );
                return Err(STG_E_INVALIDHEADER);
            }
            Some(bytes)
        };
        return open_writable(backing, base, initial, flags);
    }
    let bytes = read_image(&backing, base)?;
    let storage = ole_stream::deserialize(&bytes).map_err(|hr| {
        if hr == CONVERT10_E_STG_FMT {
            STG_E_INVALIDHEADER
        } else {
            hr
        }
    })?;
    let (Backing::Stream(owner) | Backing::Bytes(owner)) = backing;
    Ok(asynchronous::attachment(owner, storage))
}

pub(in crate::misc) unsafe extern "win64" fn HrIStorageFromStream(
    input: Object,
    iid: *const Guid,
    flags: u32,
    out: Output,
) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    match open(input, iid, flags) {
        Ok(storage) => {
            if !valid(out, true) {
                crate::com::com_call_release(storage);
                return E_POINTER;
            }
            out.write_unaligned(storage);
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{IID_IConnectionPointContainer, IID_IStream};
    use crate::misc::ole32::CreateStreamOnHGlobal;
    use crate::strings::to_wide_z;

    type Open = unsafe extern "win64" fn(Object, *const Guid, u32, Output) -> HRESULT;

    unsafe fn fixture(stream: bool) -> ComPtr {
        let mut p = null_mut();
        let hr = if stream {
            CreateStreamOnHGlobal(null_mut(), 1, &mut p)
        } else {
            coml2::CreateILockBytesOnHGlobal(null_mut(), 1, &mut p)
        };
        assert_eq!(hr, S_OK);
        ComPtr::from_raw(p).unwrap()
    }

    unsafe fn view(source: &ComPtr, iid: *const Guid, flags: u32) -> Hr<ComPtr> {
        let mut slots = [0x75u8; 10];
        let out = slots.as_mut_ptr().add(1).cast();
        let hr = HrIStorageFromStream(source.as_ptr(), iid, flags, out);
        assert_eq!((slots[0], slots[9]), (0x75, 0x75));
        if hr < 0 {
            assert!(out.read_unaligned().is_null());
            Err(hr)
        } else {
            Ok(ComPtr::from_raw(out.read_unaligned()).unwrap())
        }
    }

    unsafe fn call(object: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(object.as_ptr(), slot, args).unwrap() as HRESULT
    }

    unsafe fn open_stream(storage: &ComPtr, name: &str, write: bool) -> Hr<ComPtr> {
        let name = to_wide_z(name);
        let mut stream: Object = null_mut();
        let mut args = [
            name.as_ptr() as u64,
            0,
            0x10,
            0,
            std::ptr::addr_of_mut!(stream) as u64,
        ];
        if write {
            args[1] = 0x1012;
            args[2] = 0;
        }
        let hr = call(storage, if write { 3 } else { 4 }, &args);
        if hr < 0 {
            assert!(stream.is_null());
            Err(hr)
        } else {
            Ok(ComPtr::from_raw(stream).unwrap())
        }
    }

    #[test]
    fn both_decorated_slots_validate_flags_and_interface() {
        let open: Open = HrIStorageFromStream;
        for dll in ["mapi32.dll", "mapistub.dll"] {
            assert_eq!(
                crate::lookup(dll, "HrIStorageFromStream@16"),
                Some(open as *const ())
            );
            assert_eq!(crate::lookup_ordinal(dll, 194), Some(open as *const ()));
            assert_eq!(crate::lookup(dll, "HrIStorageFromStream"), None);
        }
        unsafe {
            let bytes = fixture(false);
            assert_eq!(
                view(&bytes, &IID_ILockBytes, CURRENT).unwrap_err(),
                MAPI_E_NO_SUPPORT
            );
            assert_eq!(
                view(&bytes, &IID_ILockBytes, 0x80).unwrap_err(),
                E_INVALIDARG
            );
            assert_eq!(view(&bytes, &IID_IUnknown, 0).unwrap_err(), E_NOINTERFACE);
            assert_eq!(
                view(&bytes, &IID_ILockBytes, 0).unwrap_err(),
                STG_E_INVALIDHEADER
            );
            assert_eq!(open(null_mut(), std::ptr::null(), 0, null_mut()), E_POINTER);
            let initial = view(&bytes, &IID_ILockBytes, CREATE).unwrap();
            assert_eq!(
                open_stream(&initial, "x", true).unwrap_err(),
                0x80030005u32 as i32
            );
            assert_eq!(
                initial
                    .query_interface(&IID_IConnectionPointContainer)
                    .unwrap_err(),
                E_NOINTERFACE
            );
        }
    }

    #[test]
    fn writable_attachment_roundtrip_and_read_only_descendants() {
        unsafe {
            let source = fixture(false);
            let mut raw = [0u8; 17];
            let iid = raw.as_mut_ptr().add(1).cast::<Guid>();
            iid.write_unaligned(IID_ILockBytes);
            let root = view(&source, iid, CREATE | MODIFY).unwrap();
            let child = open_stream(&root, "A", true).unwrap();
            assert_eq!(call(&child, 4, &[b"data".as_ptr() as u64, 4, 0]), S_OK);
            drop(child);
            assert_eq!(call(&root, 9, &[0]), S_OK);
            drop(root);
            let update = view(&source, iid, MODIFY).unwrap();
            let first = to_wide_z("A");
            let second = to_wide_z("B");
            assert_eq!(
                call(
                    &update,
                    13,
                    &[first.as_ptr() as u64, second.as_ptr() as u64]
                ),
                S_OK
            );
            drop(update);
            let read_only = view(&source, iid, 0).unwrap();
            drop(source);
            let stream = open_stream(&read_only, "B", false).unwrap();
            drop(read_only);
            assert_eq!(call(&stream, 4, &[0, 0, 0]), 0x80030005u32 as i32);
            let mut output = [0u8; 4];
            assert_eq!(call(&stream, 3, &[output.as_mut_ptr() as u64, 4, 0]), S_OK);
            assert_eq!(&output, b"data");
        }
    }

    #[test]
    fn current_mode_preserves_prefix_and_opens_only_the_remaining_document() {
        unsafe {
            let source = fixture(true);
            assert_eq!(call(&source, 4, &[b"12345".as_ptr() as u64, 5, 0]), S_OK);
            let root = view(&source, std::ptr::null(), CREATE | CURRENT | MODIFY).unwrap();
            drop(open_stream(&root, "Saved", true).unwrap());
            drop(root);
            assert_eq!(call(&source, 5, &[0, 0, 0]), S_OK);
            let mut head = [0u8; 5];
            assert_eq!(call(&source, 3, &[head.as_mut_ptr() as u64, 5, 0]), S_OK);
            assert_eq!(&head, b"12345");
            let storage = view(&source, &IID_IStream, CURRENT).unwrap();
            drop(open_stream(&storage, "Saved", false).unwrap());
            let mut cursor = 0u64;
            assert_eq!(
                call(&source, 5, &[0, 1, std::ptr::addr_of_mut!(cursor) as u64]),
                S_OK
            );
            assert_eq!(cursor, 5);
            assert_eq!(
                view(&source, std::ptr::null(), 0).unwrap_err(),
                STG_E_INVALIDHEADER
            );
        }
    }
}
