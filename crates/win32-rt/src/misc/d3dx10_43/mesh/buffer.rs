// SPDX-License-Identifier: LGPL-2.1-or-later
//! CPU ID3DX10MeshBuffer. ABI and IID from Wine 12.0-rc2
//! include/d3dx10mesh.h, copyright 2021 Nikolay Sivov for CodeWeavers.
//! See Microsoft Learn, ID3DX10MeshBuffer::{Map, Unmap, GetSize}.
//!
//! The interface exposes only its vtable word. Untrusted interface values
//! select a live record by address and never become Rust object pointers.
//! Map hands out the backing allocation itself. Host readers are excluded
//! until Unmap, and outstanding interface references keep the bytes alive
//! even when the mesh replaces or discards its copy of the buffer.

use crate::com::{guid, name_iid, register_vtable_once, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3dx9_43::image::D3DERR_INVALIDCALL;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const IID: Guid = guid("04b0d117-1041-46b1-aa8a-3952848ba22e");
const LIMIT: usize = 64 * 1024 * 1024;
type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

struct Storage {
    data: Vec<u8>,
    mapped: bool,
}

struct Record {
    interface: Box<usize>,
    start: usize,
    len: usize,
    storage: Mutex<Storage>,
}

impl Record {
    fn key(&self) -> usize {
        std::ptr::from_ref(&*self.interface) as usize
    }

    fn lock(&self) -> MutexGuard<'_, Storage> {
        self.storage.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn valid_output(&self, output: usize) -> bool {
        !overlaps(output, self.key(), size_of::<usize>())
            && !overlaps(output, self.start, self.len)
            && !overlaps(output, vtable() as usize, 6 * size_of::<usize>())
    }
}

struct Entry {
    record: Arc<Record>,
    owner: bool,
    callers: u32,
}

impl Entry {
    fn retain(&mut self) -> Hr<u32> {
        let refs = self
            .callers
            .checked_add(1 + u32::from(self.owner))
            .ok_or(E_OUTOFMEMORY)?;
        self.callers += 1;
        Ok(refs)
    }
}

fn registry() -> MutexGuard<'static, HashMap<usize, Entry>> {
    static LIVE: OnceLock<Mutex<HashMap<usize, Entry>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn record(object: Object) -> Option<Arc<Record>> {
    registry()
        .get(&(object as usize))
        .filter(|entry| entry.callers != 0)
        .map(|entry| entry.record.clone())
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID, "ID3DX10MeshBuffer");
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            map as *const () as usize,
            unmap as *const () as usize,
            get_size as *const () as usize,
        ]
    })
}

// Map's two outputs, QueryInterface's ppv and the mesh getters are all
// pointer-sized on Win64. Validate both range and aliases before writing.
fn writable(ptr: usize) -> bool {
    ptr != 0
        && ptr.checked_add(size_of::<usize>()).is_some()
        && inaccessible(ptr, size_of::<usize>(), true).is_none()
}

fn overlaps(ptr: usize, start: usize, len: usize) -> bool {
    ptr < start.saturating_add(len) && start < ptr.saturating_add(size_of::<usize>())
}

/// One owning reference held by the mesh. Neither pointers nor mutable
/// slices escape this safe API. COM clients obtain their own references.
pub(super) struct Buffer(Arc<Record>);

impl Buffer {
    pub(super) fn new(data: Vec<u8>) -> Hr<Self> {
        if data.is_empty() {
            return Err(E_INVALIDARG);
        }
        if data.len() > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        let record = Arc::new(Record {
            interface: Box::new(vtable() as usize),
            start: data.as_ptr() as usize,
            len: data.len(),
            storage: Mutex::new(Storage {
                data,
                mapped: false,
            }),
        });
        let mut live = registry();
        live.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        live.insert(
            record.key(),
            Entry {
                record: record.clone(),
                owner: true,
                callers: 0,
            },
        );
        Ok(Self(record))
    }

    pub(super) fn bytes(&self) -> Hr<Vec<u8>> {
        // The global reference lock is not held during a potentially
        // large snapshot. Only this buffer is unavailable for mapping.
        let storage = self.0.lock();
        if storage.mapped {
            return Err(D3DERR_INVALIDCALL);
        }
        // An earlier Map exposed the address, so recheck its current
        // protection before making a CPU snapshot.
        if inaccessible(self.0.start, self.0.len, false).is_some() {
            return Err(E_INVALIDARG);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(self.0.len)
            .map_err(|_| E_OUTOFMEMORY)?;
        data.extend_from_slice(&storage.data);
        Ok(data)
    }

    pub(super) fn mapped(&self) -> bool {
        self.0.lock().mapped
    }

    pub(super) unsafe fn give(&self, out: *mut Object) -> Hr<()> {
        if !writable(out as usize) || !self.0.valid_output(out as usize) {
            return Err(E_INVALIDARG);
        }
        let key = self.0.key();
        registry().get_mut(&key).ok_or(E_INVALIDARG)?.retain()?;
        out.write_unaligned(key as Object);
        Ok(())
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        let key = self.0.key();
        let mut live = registry();
        if let Some(entry) = live.get_mut(&key) {
            entry.owner = false;
            if entry.callers == 0 {
                live.remove(&key);
            }
        }
    }
}

unsafe extern "win64" fn query(object: Object, iid: *const Guid, out: *mut Object) -> HRESULT {
    if !writable(out as usize) {
        return E_POINTER;
    }
    let Some(record) = record(object) else {
        return E_INVALIDARG;
    };
    if !record.valid_output(out as usize) {
        return E_POINTER;
    }
    let requested =
        if iid.is_null() || inaccessible(iid as usize, size_of::<Guid>(), false).is_some() {
            None
        } else {
            Some(iid.read_unaligned())
        };
    out.write_unaligned(null_mut());
    let Some(requested) = requested else {
        return E_POINTER;
    };
    if requested != IID_IUnknown && requested != IID {
        return E_NOINTERFACE;
    }
    if add_ref(object) == 0 {
        return E_INVALIDARG;
    }
    out.write_unaligned(object);
    S_OK
}

unsafe extern "win64" fn add_ref(object: Object) -> u32 {
    registry()
        .get_mut(&(object as usize))
        .filter(|entry| entry.callers != 0)
        .and_then(|entry| entry.retain().ok())
        .unwrap_or(0)
}

unsafe extern "win64" fn release(object: Object) -> u32 {
    let key = object as usize;
    let mut live = registry();
    let Some(entry) = live.get_mut(&key).filter(|e| e.callers != 0) else {
        return 0;
    };
    entry.callers -= 1;
    let refs = entry.callers + u32::from(entry.owner);
    if refs == 0 {
        live.remove(&key);
    }
    refs
}

unsafe extern "win64" fn map(object: Object, data: *mut Object, size: *mut usize) -> HRESULT {
    let Some(record) = record(object) else {
        return E_INVALIDARG;
    };
    if !writable(data as usize)
        || !writable(size as usize)
        || overlaps(data as usize, size as usize, size_of::<usize>())
        || !record.valid_output(data as usize)
        || !record.valid_output(size as usize)
    {
        return E_INVALIDARG;
    }
    let mut storage = record.lock();
    if storage.mapped {
        return D3DERR_INVALIDCALL;
    }
    if inaccessible(record.start, record.len, true).is_some() {
        return E_INVALIDARG;
    }
    storage.mapped = true;
    data.write_unaligned(storage.data.as_mut_ptr().cast());
    size.write_unaligned(record.len);
    S_OK
}

unsafe extern "win64" fn unmap(object: Object) -> HRESULT {
    let Some(record) = record(object) else {
        return E_INVALIDARG;
    };
    let mut storage = record.lock();
    if !storage.mapped {
        return D3DERR_INVALIDCALL;
    }
    storage.mapped = false;
    S_OK
}

unsafe extern "win64" fn get_size(object: Object) -> usize {
    record(object).map_or(0, |record| record.len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw as call;
    use std::ptr::{addr_of_mut, null};

    fn publish(buffer: &Buffer) -> Object {
        let mut guard = [0xadu8; 10];
        unsafe {
            let out = guard.as_mut_ptr().add(1).cast::<Object>();
            buffer.give(out).unwrap();
            assert_eq!((guard[0], guard[9]), (0xad, 0xad));
            out.read_unaligned()
        }
    }

    #[test]
    fn vtable_identity_size_and_writes_survive_owner_release() {
        let buffer = Buffer::new(vec![11, 22, 33, 44]).unwrap();
        let object = publish(&buffer);
        unsafe {
            assert_eq!(object.cast::<*const usize>().read_unaligned(), vtable());
            let mut bytes = [0; 17];
            let iid = bytes.as_mut_ptr().add(1).cast::<Guid>();
            let mut out = null_mut::<c_void>();
            for expected in [IID_IUnknown, guid("04b0d117-1041-46b1-aa8a-3952848ba22e")] {
                iid.write_unaligned(expected);
                assert_eq!(
                    call(object, 0, &[iid as u64, addr_of_mut!(out) as u64]).unwrap() as HRESULT,
                    S_OK
                );
                assert_eq!(out, object);
                assert_eq!(call(out, 2, &[]).unwrap() as u32, 2);
            }
            iid.write_unaligned(guid("4020e5c2-1403-4929-883f-e2e849fac195"));
            assert_eq!(
                call(object, 0, &[iid as u64, addr_of_mut!(out) as u64]).unwrap() as HRESULT,
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!(call(object, 1, &[]).unwrap() as u32, 3);
            assert_eq!(call(object, 2, &[]).unwrap() as u32, 2);
            assert_eq!(call(object, 5, &[]).unwrap(), 4);

            let mut outputs = [0xa6u8; 20];
            let data = outputs.as_mut_ptr().add(1).cast::<Object>();
            let size = outputs.as_mut_ptr().add(11).cast::<usize>();
            assert_eq!(
                call(object, 3, &[data as u64, size as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                (outputs[0], outputs[9], outputs[10], outputs[19]),
                (0xa6, 0xa6, 0xa6, 0xa6)
            );
            assert_eq!(size.read_unaligned(), 4);
            let p = data.read_unaligned().cast::<u8>();
            assert_eq!(std::slice::from_raw_parts(p, 4), [11, 22, 33, 44]);
            p.add(1).cast::<u16>().write_unaligned(0x1256);
            assert!(buffer.mapped());
            assert_eq!(buffer.bytes(), Err(D3DERR_INVALIDCALL));
            let before = outputs;
            assert_eq!(map(object, data, size), D3DERR_INVALIDCALL);
            assert_eq!(before, outputs);
            assert_eq!(call(object, 4, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(unmap(object), D3DERR_INVALIDCALL);
            assert_eq!(buffer.bytes().unwrap(), [11, 0x56, 0x12, 44]);
            let second = publish(&buffer);
            assert_eq!(second, object);
            assert_eq!(release(object), 2);
            assert_eq!(map(second, data, size), S_OK);
            drop(buffer);
            assert_eq!(get_size(second), 4);
            assert_eq!(data.read_unaligned().cast::<u8>().add(1).read(), 0x56);
            assert_eq!(unmap(second), S_OK);
            assert_eq!(call(second, 2, &[]).unwrap() as u32, 0);
            // Call the known native functions directly after release.
            // Never follow the now-invalid guest vtable pointer.
            assert_eq!(get_size(second), 0);
            assert_eq!(map(second, data, size), E_INVALIDARG);
            assert_eq!(add_ref(second), 0);
            assert_eq!(release(second), 0);
        }
    }

    #[test]
    fn invalid_outputs_are_transactional_and_cannot_replace_the_interface() {
        assert!(matches!(Buffer::new(Vec::new()), Err(E_INVALIDARG)));
        let buffer = Buffer::new(vec![5; 16]).unwrap();
        let object = publish(&buffer);
        unsafe {
            assert_eq!(buffer.give(null_mut()), Err(E_INVALIDARG));
            assert_eq!(buffer.give(object.cast()), Err(E_INVALIDARG));
            let mut size = 37;
            let mut data = object;
            assert_eq!(query(object, null(), &mut data), E_POINTER);
            assert!(data.is_null());
            assert_eq!(query(object, &IID, object.cast()), E_POINTER);
            assert_eq!(query(object, &IID, null_mut()), E_POINTER);
            assert_eq!(query(object, usize::MAX as _, &mut data), E_POINTER);
            data = object;
            assert_eq!(map(object, null_mut(), &mut size), E_INVALIDARG);
            assert_eq!(map(object, &mut data, null_mut()), E_INVALIDARG);
            assert_eq!(map(object, usize::MAX as _, &mut size), E_INVALIDARG);
            assert_eq!(map(object, &mut data, usize::MAX as _), E_INVALIDARG);
            assert_eq!(map(object, object.cast(), &mut size), E_INVALIDARG);
            assert_eq!(
                map(object, &mut data, addr_of_mut!(data).cast()),
                E_INVALIDARG
            );
            assert_eq!((data, size), (object, 37));
            assert!(!buffer.mapped());
            assert_eq!(map(object, &mut data, &mut size), S_OK);
            assert_eq!(size, 16);
            assert_eq!(unmap(object), S_OK);
            assert_eq!(map(object, data.cast(), &mut size), E_INVALIDARG);
            let mut scratch = [0x8cu8; 20];
            let first = scratch.as_mut_ptr().add(1);
            assert_eq!(map(object, first.cast(), first.add(7).cast()), E_INVALIDARG);
            assert_eq!(scratch, [0x8c; 20]);
            assert_eq!(map(object, first.cast(), data.cast()), E_INVALIDARG);
            assert_eq!(query(object, &IID, data.cast()), E_POINTER);
            assert_eq!(buffer.give(data.cast()), Err(E_INVALIDARG));
            assert_eq!(buffer.bytes().unwrap(), [5; 16]);
            assert_eq!(release(object), 1);
            assert_eq!(release(object), 0);
            assert_eq!(get_size(object), 0);
            let again = publish(&buffer);
            assert_eq!(again, object);
            assert_eq!(release(again), 1);
        }
    }

    #[test]
    fn reference_limit_includes_the_mesh_and_keeps_the_previous_count() {
        let buffer = Buffer::new(vec![1]).unwrap();
        let mut entry = Entry {
            record: buffer.0.clone(),
            owner: true,
            callers: u32::MAX - 2,
        };
        assert_eq!(entry.retain(), Ok(u32::MAX));
        assert_eq!(entry.retain(), Err(E_OUTOFMEMORY));
        assert_eq!(entry.callers, u32::MAX - 1);
        entry.owner = false;
        assert_eq!(entry.retain(), Ok(u32::MAX));
        assert_eq!(entry.retain(), Err(E_OUTOFMEMORY));
        assert_eq!(entry.callers, u32::MAX);
    }

    #[test]
    fn snapshots_and_other_mappers_are_excluded_until_unmap() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Buffer>();
        let buffer = Buffer::new(vec![0; 8]).unwrap();
        let object = publish(&buffer);
        let mut data = null_mut();
        let mut size = 0;
        unsafe {
            assert_eq!(map(object, &mut data, &mut size), S_OK);
        }
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(buffer.mapped());
                    assert_eq!(buffer.bytes(), Err(D3DERR_INVALIDCALL));
                    let other = publish(&buffer);
                    unsafe {
                        let mut p = null_mut();
                        let mut n = 0;
                        assert_eq!(map(other, &mut p, &mut n), D3DERR_INVALIDCALL);
                        assert!(p.is_null());
                        assert_eq!(n, 0);
                        assert_eq!(release(other), 2);
                    }
                })
                .join()
                .unwrap();
        });
        unsafe {
            data.cast::<u64>().write_unaligned(0x0102_0304_0506_0708);
            assert_eq!(unmap(object), S_OK);
            assert_eq!(buffer.bytes().unwrap(), [8, 7, 6, 5, 4, 3, 2, 1]);
            assert_eq!(release(object), 1);
        }
    }
}
