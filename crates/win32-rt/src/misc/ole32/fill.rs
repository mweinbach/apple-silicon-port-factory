//! Sequential IFillLockBytes and the corresponding ILockBytes reader.
//! Wine 12.0-rc2 include/objidl.idl and dlls/ole32/usrmarshal.c establish
//! the Win64 slots. The two entry points are absent from Wine's C code.
//! The behavior here follows Microsoft Learn's IFillLockBytes implementation
//! and the individual FillAppend, FillAt, SetFillSize and Terminate contracts.
//! Copyright 2002 Ove Kaaven, 2005 Robert Shearman.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{
    com_add_ref, com_call_slot_raw, com_release, guid, register_vtable_once, ComObj, ComPtr, Guid,
    IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::{
    combase::interface,
    coml2::{IID_ILockBytes, STATSTG},
    shcore::SHCreateStreamOnFileW,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock, Weak};

mod asynchronous;
mod attachment;
pub use asynchronous::StgOpenAsyncDocfileOnIFillLockBytes;
pub(in crate::misc) use attachment::HrIStorageFromStream;

type Object = *mut c_void;
type Output = *mut Object;
type This = *mut ComObj<Fill>;
type Hr<T> = Result<T, HRESULT>;
const IID_FILL: Guid = guid("99caf010-415e-11cf-8814-00aa00b569f5");
const E_PENDING: HRESULT = 0x8000_000au32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_INUSE: HRESULT = 0x8003_0100u32 as i32;
const CONVERT10_E_STG_FMT: HRESULT = 0x8004_01c4u32 as i32;
const STGTY_LOCKBYTES: u32 = 3;
const STATFLAG_NONAME: u32 = 1;

fn valid<T>(p: *const T, write: bool) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), write).is_none()
}

unsafe fn clear(out: Output) -> Hr<()> {
    if !valid(out, true) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn count(out: *mut u32, value: u32) -> Hr<()> {
    if !out.is_null() {
        if !valid(out, true) {
            return Err(STG_E_INVALIDPOINTER);
        }
        out.write_unaligned(value);
    }
    Ok(())
}

enum Backing {
    Bytes(ComPtr),
    Stream(ComPtr),
}

impl Backing {
    unsafe fn call(&self, slot: usize, args: &[u64]) -> Hr<HRESULT> {
        let obj = match self {
            Self::Bytes(p) | Self::Stream(p) => p.as_ptr(),
        };
        interface::method(obj, slot)?;
        let hr = com_call_slot_raw(obj, slot, args).ok_or(E_POINTER)? as HRESULT;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(hr)
        }
    }

    unsafe fn stat(&self, flags: u32) -> Hr<STATSTG> {
        let mut info = STATSTG::default();
        let slot = if matches!(self, Self::Bytes(_)) {
            9
        } else {
            12
        };
        self.call(slot, &[std::ptr::addr_of_mut!(info) as u64, flags as u64])?;
        info.ty = STGTY_LOCKBYTES;
        if matches!(self, Self::Stream(_)) {
            info.clsid = Guid::ZERO;
        }
        Ok(info)
    }

    unsafe fn transfer(
        &self,
        write: bool,
        offset: u64,
        data: *mut u8,
        size: u32,
    ) -> Hr<(HRESULT, u32)> {
        let mut done = 0u32;
        let position = std::ptr::addr_of_mut!(done) as u64;
        let slot = if write { 4 } else { 3 };
        let hr = match self {
            Self::Bytes(_) => self.call(slot, &[offset, data as u64, size as u64, position])?,
            Self::Stream(_) => {
                if offset > i64::MAX as u64 {
                    return Err(E_INVALIDARG);
                }
                self.call(5, &[offset, 0, 0])?;
                self.call(slot, &[data as u64, size as u64, position])?
            }
        };
        if done > size {
            return Err(E_UNEXPECTED);
        }
        Ok((hr, done))
    }

    unsafe fn flush(&self) -> Hr<HRESULT> {
        match self {
            Self::Bytes(_) => self.call(5, &[]),
            Self::Stream(_) => self.call(8, &[0]),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Filling,
    Complete,
    Cancelled,
}

#[derive(Clone, Copy, PartialEq)]
struct Progress {
    available: u64,
    expected: Option<u64>,
    state: State,
}

struct Signal {
    current: Mutex<(Progress, bool)>,
    changed: Condvar,
}

// Only file wrappers are admissible for StgOpenAsyncDocfileOnIFillLockBytes.
// Associate live addresses with synchronization state, never dereference a
// guest pointer or use its vtable as proof of native object ownership.
static FILES: LazyLock<Mutex<HashMap<usize, Weak<Signal>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[repr(C)]
struct Fill {
    lock_table: *const usize,
    backing: Backing,
    progress: Arc<Signal>,
    address: usize,
}

impl Drop for Fill {
    fn drop(&mut self) {
        if self.address != 0 {
            FILES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.address);
        }
    }
}

// Serialize a seek followed by a transfer and keep the wrapper alive while a
// caller-provided ILockBytes callback runs. Reentrant calls get STG_E_INUSE.
// In particular, never hold a mutex while calling the backing object.
struct Operation {
    owner: This,
    state: Progress,
}
impl Drop for Operation {
    fn drop(&mut self) {
        unsafe {
            let fill = ComObj::inner(self.owner);
            let mut current = fill
                .progress
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let changed = current.0 != self.state;
            *current = (self.state, false);
            drop(current);
            if changed {
                fill.progress.changed.notify_all();
            }
            com_release(self.owner);
        }
    }
}

unsafe fn with_store(
    this: This,
    run: impl FnOnce(&Backing, &mut Progress) -> Hr<HRESULT>,
) -> HRESULT {
    let fill = ComObj::inner(this);
    let mut current = fill
        .progress
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if current.1 {
        return STG_E_INUSE;
    }
    current.1 = true;
    let state = current.0;
    drop(current);
    com_add_ref(this);
    let mut active = Operation { owner: this, state };
    run(&fill.backing, &mut active.state).unwrap_or_else(|hr| hr)
}

unsafe fn parent(lock: Object) -> This {
    lock.cast::<u8>()
        .sub(std::mem::offset_of!(ComObj<Fill>, inner))
        .cast()
}

unsafe extern "win64" fn qi(this: This, id: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if !valid(id, false) {
        return E_INVALIDARG;
    }
    let id = id.read_unaligned();
    let view = if id == IID_IUnknown || id == IID_FILL {
        this.cast()
    } else if id == IID_ILockBytes {
        std::ptr::addr_of_mut!((*this).inner.lock_table).cast()
    } else {
        return E_NOINTERFACE;
    };
    com_add_ref(this);
    out.write_unaligned(view);
    S_OK
}

unsafe extern "win64" fn lock_qi(this: Object, id: *const Guid, out: Output) -> HRESULT {
    qi(parent(this), id, out)
}
unsafe extern "win64" fn lock_add(this: Object) -> u32 {
    com_add_ref(parent(this))
}
unsafe extern "win64" fn lock_release(this: Object) -> u32 {
    com_release(parent(this))
}

unsafe fn transfer(
    this: This,
    offset: Option<u64>,
    data: *mut u8,
    size: u32,
    done: *mut u32,
    write: bool,
) -> HRESULT {
    if let Err(hr) = count(done, 0) {
        return hr;
    }
    if size != 0 && (data.is_null() || inaccessible(data as usize, size as usize, !write).is_some())
    {
        return STG_E_INVALIDPOINTER;
    }
    with_store(this, |backing, progress| {
        if offset.is_none() && progress.state != State::Filling {
            return Err(E_UNEXPECTED);
        }
        if progress.state == State::Cancelled {
            return Err(E_FAIL);
        }
        if size == 0 {
            return Ok(S_OK);
        }
        let offset = offset.unwrap_or(progress.available);
        let end = offset.checked_add(size as u64).ok_or(E_INVALIDARG)?;
        if progress.expected.is_some_and(|limit| end > limit) {
            return Err(E_FAIL);
        }
        let mut requested = size;
        if write {
            if progress.state == State::Filling && offset > progress.available {
                return Err(E_PENDING);
            }
        } else if end > progress.available {
            if progress.state == State::Filling {
                return Err(E_PENDING);
            }
            if offset >= progress.available {
                return Ok(S_FALSE);
            }
            requested = (progress.available - offset) as u32;
        }
        let (hr, bytes) = backing.transfer(write, offset, data, requested)?;
        if write {
            progress.available = progress.available.max(offset + bytes as u64);
        }
        count(done, bytes)?;
        Ok(if !write && bytes < size { S_FALSE } else { hr })
    })
}

unsafe extern "win64" fn append(this: This, data: *const u8, size: u32, done: *mut u32) -> HRESULT {
    transfer(this, None, data.cast_mut(), size, done, true)
}

// The system-provided IFillLockBytes is sequential. Its documented FillAt
// result is E_NOTIMPL, including for byte arrays with random access.
unsafe extern "win64" fn fill_at(
    _this: This,
    _offset: u64,
    _data: *const u8,
    _size: u32,
    done: *mut u32,
) -> HRESULT {
    count(done, 0).map_or_else(|hr| hr, |()| E_NOTIMPL)
}

unsafe extern "win64" fn expected(this: This, size: u64) -> HRESULT {
    with_store(this, |backing, progress| {
        if progress.state != State::Filling {
            return Err(E_UNEXPECTED);
        }
        if size < progress.available {
            return Err(E_INVALIDARG);
        }
        let hr = backing.call(6, &[size])?;
        progress.expected = Some(size);
        Ok(hr)
    })
}

unsafe extern "win64" fn terminate(this: This, cancelled: BOOL) -> HRESULT {
    with_store(this, |backing, progress| {
        if progress.state != State::Filling {
            return Err(E_UNEXPECTED);
        }
        if cancelled != 0 {
            progress.state = State::Cancelled;
        } else {
            if progress.expected.is_some_and(|n| n != progress.available) {
                backing.call(6, &[progress.available])?;
            }
            backing.flush()?;
            progress.state = State::Complete;
        }
        Ok(S_OK)
    })
}

unsafe extern "win64" fn read(
    this: Object,
    offset: u64,
    data: *mut u8,
    size: u32,
    done: *mut u32,
) -> HRESULT {
    transfer(parent(this), Some(offset), data, size, done, false)
}
unsafe extern "win64" fn write(
    this: Object,
    offset: u64,
    data: *const u8,
    size: u32,
    done: *mut u32,
) -> HRESULT {
    transfer(
        parent(this),
        Some(offset),
        data.cast_mut(),
        size,
        done,
        true,
    )
}
unsafe extern "win64" fn flush(this: Object) -> HRESULT {
    with_store(parent(this), |backing, _| backing.flush())
}
unsafe extern "win64" fn resize(this: Object, size: u64) -> HRESULT {
    with_store(parent(this), |backing, progress| {
        if progress.state == State::Cancelled {
            return Err(E_FAIL);
        }
        let hr = backing.call(6, &[size])?;
        progress.available = if progress.state == State::Complete {
            size
        } else {
            progress.available.min(size)
        };
        if progress.expected.is_some() {
            progress.expected = Some(size);
        }
        Ok(hr)
    })
}

unsafe fn region(this: Object, offset: u64, size: u64, mode: u32, unlock: bool) -> HRESULT {
    with_store(parent(this), |backing, _| {
        let slot = if matches!(backing, Backing::Stream(_)) {
            10
        } else {
            7
        };
        backing.call(slot + usize::from(unlock), &[offset, size, mode as u64])
    })
}
unsafe extern "win64" fn lock_region(this: Object, offset: u64, size: u64, mode: u32) -> HRESULT {
    region(this, offset, size, mode, false)
}
unsafe extern "win64" fn unlock_region(this: Object, offset: u64, size: u64, mode: u32) -> HRESULT {
    region(this, offset, size, mode, true)
}

unsafe extern "win64" fn stat(this: Object, out: *mut STATSTG, flags: u32) -> HRESULT {
    if !valid(out, true) {
        return STG_E_INVALIDPOINTER;
    }
    with_store(parent(this), |backing, _| {
        let result = backing.stat(flags)?;
        if !valid(out, true) {
            if !result.pwcs_name.is_null() {
                super::CoTaskMemFree(result.pwcs_name.cast());
            }
            return Err(STG_E_INVALIDPOINTER);
        }
        out.write_unaligned(result);
        Ok(S_OK)
    })
}

unsafe fn wrap(backing: Backing, out: Output) -> Hr<()> {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    static READER: OnceLock<[usize; 10]> = OnceLock::new();
    let initial = backing.stat(STATFLAG_NONAME)?;
    let fill_table = register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            com_add_ref::<Fill> as *const () as usize,
            com_release::<Fill> as *const () as usize,
            append as *const () as usize,
            fill_at as *const () as usize,
            expected as *const () as usize,
            terminate as *const () as usize,
        ]
    });
    let lock_table = register_vtable_once(&READER, || {
        [
            lock_qi as *const () as usize,
            lock_add as *const () as usize,
            lock_release as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
            flush as *const () as usize,
            resize as *const () as usize,
            lock_region as *const () as usize,
            unlock_region as *const () as usize,
            stat as *const () as usize,
        ]
    });
    clear(out)?;
    let is_file = matches!(backing, Backing::Stream(_));
    let fill = Fill {
        lock_table,
        backing,
        progress: Arc::new(Signal {
            current: Mutex::new((
                Progress {
                    available: initial.cb_size,
                    expected: None,
                    state: State::Filling,
                },
                false,
            )),
            changed: Condvar::new(),
        }),
        address: 0,
    };
    let owner = ComObj::new(fill_table, fill);
    if is_file {
        (*owner).inner.address = owner as usize;
        FILES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(owner as usize, Arc::downgrade(&(*owner).inner.progress));
    }
    out.write_unaligned(owner.cast());
    Ok(())
}

pub unsafe extern "win64" fn StgGetIFillLockBytesOnILockBytes(
    bytes: Object,
    out: Output,
) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if bytes.is_null() {
        return E_INVALIDARG;
    }
    for slot in [1, 2, 3, 4, 9] {
        if let Err(hr) = interface::method(bytes, slot) {
            return hr;
        }
    }
    let Some(bytes) = ComPtr::retain(bytes) else {
        return E_POINTER;
    };
    wrap(Backing::Bytes(bytes), out).map_or_else(|hr| hr, |()| S_OK)
}

pub unsafe extern "win64" fn StgGetIFillLockBytesOnFile(name: *const u16, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let Ok(raw) = read_terminated_bytes::<2>(name as usize, 32768) else {
        return E_INVALIDARG;
    };
    let mut file: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if file.is_empty() {
        return E_INVALIDARG;
    }
    if file.starts_with(&[92, 92]) || file.starts_with(&[47, 47]) {
        log::warn!("StgGetIFillLockBytesOnFile requires an existing local temporary file");
        return E_NOTIMPL;
    }
    file.push(0);
    let mut stream = null_mut();
    // OPEN_EXISTING and STGM_READWRITE | STGM_SHARE_EXCLUSIVE preserve the
    // caller's temporary file and do not create, truncate or delete it.
    let hr = SHCreateStreamOnFileW(file.as_ptr(), 0x12, &mut stream);
    if hr < 0 {
        return hr;
    }
    let Some(stream) = ComPtr::from_raw(stream) else {
        return E_UNEXPECTED;
    };
    wrap(Backing::Stream(stream), out).map_or_else(|hr| hr, |()| S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::coml2::CreateILockBytesOnHGlobal;
    use crate::strings::to_wide_z;

    unsafe fn memory() -> (ComPtr, ComPtr, ComPtr) {
        let mut p = null_mut();
        assert_eq!(CreateILockBytesOnHGlobal(null_mut(), 1, &mut p), S_OK);
        let bytes = ComPtr::from_raw(p).unwrap();
        assert_eq!(
            StgGetIFillLockBytesOnILockBytes(bytes.as_ptr(), &mut p),
            S_OK
        );
        let fill = ComPtr::from_raw(p).unwrap();
        let reader = fill.query_interface(&IID_ILockBytes).unwrap();
        assert_ne!(reader.as_ptr(), fill.as_ptr());
        let identity = reader.query_interface(&IID_IUnknown).unwrap();
        assert_eq!(identity.as_ptr(), fill.as_ptr());
        (bytes, fill, reader)
    }

    #[test]
    fn fill_size_bounds_and_partial_arrival_are_distinct() {
        unsafe {
            let (bytes, writer, reader) = memory();
            let w = writer.as_ptr().cast();
            let r = reader.as_ptr();
            let mut text = [0x55u8; 12];
            let out = text.as_mut_ptr().add(1);
            let mut counts = [0xa5u8; 6];
            let count = counts.as_mut_ptr().add(1).cast::<u32>();
            let data = b"abcdef";
            assert_eq!(read(r, 0, out, 1, count), E_PENDING);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(expected(w, 6), S_OK);
            assert_eq!(append(w, data.as_ptr(), 3, count), S_OK);
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(read(r, 0, out, 3, count), S_OK);
            assert_eq!(&text[1..4], b"abc");
            assert_eq!(read(r, 1, out, 3, count), E_PENDING);
            assert_eq!(read(r, 5, out, 2, count), E_FAIL);
            assert_eq!(read(r, u64::MAX, out, 2, count), E_INVALIDARG);
            assert_eq!(expected(w, 2), E_INVALIDARG);
            assert_eq!(fill_at(w, 3, data.as_ptr(), 3, count), E_NOTIMPL);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(append(w, data.as_ptr(), 4, count), E_FAIL);
            assert_eq!(append(w, data.as_ptr().add(3), 3, count), S_OK);
            assert_eq!(terminate(w, 0), S_OK);
            assert_eq!(append(w, data.as_ptr(), 1, count), E_UNEXPECTED);
            assert_eq!(terminate(w, 1), E_UNEXPECTED);
            drop(writer);
            drop(bytes);
            assert_eq!(read(r, 0, out, 6, count), S_OK);
            assert_eq!(&text[1..7], data);
            assert_eq!(
                [text[0], text[7], counts[0], counts[5]],
                [0x55, 0x55, 0xa5, 0xa5]
            );
            let mut info = STATSTG::default();
            assert_eq!(stat(r, &mut info, STATFLAG_NONAME), S_OK);
            assert_eq!((info.ty, info.cb_size), (STGTY_LOCKBYTES, 6));
        }
    }

    #[test]
    fn unfinished_cancelled_and_reentrant_reads_are_not_successes() {
        unsafe {
            let (_, writer, reader) = memory();
            let w = writer.as_ptr().cast();
            let r = reader.as_ptr();
            let mut out = [0u8; 4];
            let mut count = 99;
            assert_eq!(
                with_store(w, |_, _| Ok(read(r, 0, out.as_mut_ptr(), 1, &mut count))),
                STG_E_INUSE
            );
            assert_eq!(append(w, b"x".as_ptr(), 1, null_mut()), S_OK);
            assert_eq!(terminate(w, 1), S_OK);
            assert_eq!(read(r, 1, out.as_mut_ptr(), 1, &mut count), E_FAIL);
            assert_eq!(count, 0);

            let (_, writer, reader) = memory();
            let w = writer.as_ptr().cast();
            assert_eq!(append(w, b"xy".as_ptr(), 2, null_mut()), S_OK);
            assert_eq!(terminate(w, 0), S_OK);
            assert_eq!(
                read(reader.as_ptr(), 0, out.as_mut_ptr(), 4, &mut count),
                S_FALSE
            );
            assert_eq!(count, 2);
            assert_eq!(&out, b"xy\0\0");
        }
    }

    #[test]
    fn wrappers_validate_arguments_and_share_export_slots() {
        unsafe {
            let file: unsafe extern "win64" fn(*const u16, Output) -> HRESULT =
                StgGetIFillLockBytesOnFile;
            let memory: unsafe extern "win64" fn(Object, Output) -> HRESULT =
                StgGetIFillLockBytesOnILockBytes;
            assert_eq!(
                crate::lookup("ole32.dll", "StgGetIFillLockBytesOnFile"),
                Some(file as *const ())
            );
            assert_eq!(
                crate::lookup("ole32.dll", "StgGetIFillLockBytesOnILockBytes"),
                Some(memory as *const ())
            );
            let mut out = 1usize as Object;
            assert_eq!(memory(null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(file(std::ptr::null(), null_mut()), E_POINTER);
            assert_eq!(
                file(to_wide_z(r"\\host.invalid\test\bytes").as_ptr(), &mut out),
                E_NOTIMPL
            );
            assert!(out.is_null());
        }
    }
}
