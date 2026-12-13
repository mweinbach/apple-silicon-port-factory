// InMemoryPropertyStore IPersistStream. Microsoft [MS-PROPSTORE] §2.1 and
// IPersistSerializedPropStorage::SetFlags. ABI from Wine 12.0-rc2
// include/objidl.idl, Copyright 2002 Ove Kaaven.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::com_call_slot;

const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001du32 as i32;
const CHUNK: usize = 64 * 1024;

unsafe fn object(this: *mut c_void) -> *mut MemoryPropertyStoreObj {
    let offset = std::mem::offset_of!(MemoryPropertyStoreObj, vtbl_stream);
    this.cast::<u8>().sub(offset).cast()
}

unsafe extern "win64" fn qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    propstore_qi(object(this), riid, out)
}
unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
    propstore_add_ref(object(this))
}
unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
    propstore_release(object(this))
}

unsafe extern "win64" fn class_id(_this: *mut c_void, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(CLSID_InMemoryPropertyStore);
    S_OK
}

unsafe extern "win64" fn is_dirty(this: *mut c_void) -> HRESULT {
    let store = (*object(this))
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if store.dirty {
        S_OK
    } else {
        S_FALSE
    }
}

// Count every transferred byte. ISequentialStream may report S_FALSE with
// a short read, and a failed Write must never clear the store's dirty bit.
pub(in crate::misc::propsys) unsafe fn read_exact(
    stream: *mut c_void,
    buf: &mut [u8],
) -> Result<(), HRESULT> {
    let mut n = 0u32;
    let hr = com_call_slot(
        stream,
        3,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        (&raw mut n) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    if n as usize != buf.len() {
        return Err(STG_E_READFAULT);
    }
    Ok(())
}

pub(in crate::misc::propsys) unsafe fn write_exact(
    stream: *mut c_void,
    buf: &[u8],
) -> Result<(), HRESULT> {
    let mut n = 0u32;
    let hr = com_call_slot(
        stream,
        4,
        buf.as_ptr() as u64,
        buf.len() as u64,
        (&raw mut n) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    if n as usize != buf.len() {
        return Err(STG_E_WRITEFAULT);
    }
    Ok(())
}

unsafe extern "win64" fn load(this: *mut c_void, stream: *mut c_void) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    }
    let mut prefix = [0u8; 4];
    if let Err(hr) = read_exact(stream, &mut prefix) {
        return hr;
    }
    let n = u32::from_le_bytes(prefix) as usize;
    // Read progressively. A truncated or malicious length prefix must not
    // cause allocation of gigabytes before checking the stream contents.
    let mut bytes = Vec::new();
    while bytes.len() < n {
        let len = (n - bytes.len()).min(CHUNK);
        if bytes.try_reserve(len).is_err() {
            return E_OUTOFMEMORY;
        }
        let start = bytes.len();
        bytes.resize(start + len, 0);
        if let Err(hr) = read_exact(stream, &mut bytes[start..]) {
            return hr;
        }
    }
    replace(object(this), &bytes)
}

unsafe fn stream_packet(this: *mut c_void) -> Result<(u64, Packet), HRESULT> {
    let snapshot = (*object(this))
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut packet = encode(&snapshot)?;
    // IPersistSerializedPropStorage represents an empty store as zero
    // bytes. A stream still needs a terminal zero-sized storage record.
    if packet.0.is_empty() {
        packet.dword(0)?;
    }
    Ok((snapshot.revision, packet))
}

unsafe extern "win64" fn save(this: *mut c_void, stream: *mut c_void, clear: BOOL) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    }
    let (revision, packet) = match stream_packet(this) {
        Ok(saved) => saved,
        Err(hr) => return hr,
    };
    let prefix = (packet.0.len() as u32).to_le_bytes();
    if let Err(hr) = write_exact(stream, &prefix).and_then(|_| write_exact(stream, &packet.0)) {
        return hr;
    }
    if clear != 0 {
        // Saving can call back into this property store. Only clear the
        // flag if the saved revision is still current.
        let mut store = (*object(this))
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if revision == store.revision {
            store.dirty = false;
        }
    }
    S_OK
}

unsafe extern "win64" fn size_max(this: *mut c_void, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match stream_packet(this) {
        Err(hr) => hr,
        Ok((_, packet)) => {
            out.write_unaligned(4 + packet.0.len() as u64);
            S_OK
        }
    }
}

pub(in crate::misc::propsys) fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            class_id as *const () as usize,
            is_dirty as *const () as usize,
            load as *const () as usize,
            save as *const () as usize,
            size_max as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::ComPtr;
    use crate::misc::ole32::CreateStreamOnHGlobal;
    use crate::misc::olepro32::IID_IPersistStream;

    unsafe fn fixture() -> (ComPtr, ComPtr, ComPtr) {
        let mut p = null_mut::<c_void>();
        assert_eq!(
            create_memory_property_store(&IID_IPropertyStore, &mut p),
            S_OK
        );
        let store = ComPtr::from_raw(p).unwrap();
        let persist = store.query_interface(&IID_IPersistStream).unwrap();
        let serialized = store.query_interface(&IID_PERSIST).unwrap();
        (store, persist, serialized)
    }

    unsafe fn put(store: &ComPtr, id: u32, n: u32) {
        let key = PropertyKey {
            fmtid: FMTID_STORAGE,
            pid: id,
        };
        let value = [VT_UI4 as u64, n as u64, 0];
        assert_eq!(
            com_call_slot(
                store.as_ptr(),
                6,
                (&raw const key) as u64,
                value.as_ptr() as u64,
                0
            ),
            S_OK
        );
    }

    #[test]
    fn memory_store_aggregates_local_marshaler_and_rejects_packet_replay() {
        unsafe {
            let (store, _, _) = fixture();
            put(&store, 7, 12);
            let marshaler = store.query_interface(&crate::com::IID_IMarshal).unwrap();
            let query = marshaler.query_interface(&IID_IUnknown).unwrap();
            assert_eq!(store.as_ptr(), query.as_ptr());
            drop(query);
            let named = store.query_interface(&IID_INamedPropertyStore).unwrap();
            assert_eq!(
                marshaler.as_ptr(),
                named
                    .query_interface(&crate::com::IID_IMarshal)
                    .unwrap()
                    .as_ptr()
            );
            drop(named);
            let mut raw = null_mut();
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut raw), S_OK);
            let stream = ComPtr::from_raw(raw).unwrap();
            let vtable = marshaler.as_ptr().cast::<*const usize>().read_unaligned();
            let send = vtable.add(5).read_unaligned();
            let iid = IID_IPropertyStore.to_bytes();
            let write = |context| {
                crate::call_guest8(
                    send,
                    marshaler.as_usize() as u64,
                    stream.as_usize() as u64,
                    iid.as_ptr() as u64,
                    store.as_usize() as u64,
                    context,
                    0,
                    0,
                    0,
                ) as HRESULT
            };
            assert!(write(2) < 0); // MSHCTX_DIFFERENTMACHINE
            assert_eq!(write(3), S_OK); // MSHCTX_INPROC
            let original = store.as_ptr();
            drop(store);
            let receive = |out: &mut *mut c_void| {
                assert_eq!(com_call_slot(stream.as_ptr(), 5, 0, 0, 0), S_OK);
                com_call_slot(
                    marshaler.as_ptr(),
                    6,
                    stream.as_usize() as u64,
                    iid.as_ptr() as u64,
                    out as *mut _ as u64,
                )
            };
            let mut object = null_mut();
            assert_eq!(receive(&mut object), S_OK);
            let restored = ComPtr::from_raw(object).unwrap();
            assert_eq!(restored.as_ptr(), original);
            assert!(receive(&mut object) < 0);
            assert!(object.is_null());
            drop(marshaler);
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(restored.as_ptr(), 3, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn format_group_order_survives_interleaved_writes_and_reload() {
        unsafe {
            let (store, _, serialized) = fixture();
            let cache = store.query_interface(&IID_IPropertyStoreCache).unwrap();
            let other = guid("fcfd17c7-e516-4987-a78a-1c4406f4942e");
            let make_key = |fmtid, pid| PropertyKey { fmtid, pid };
            let input = [
                make_key(FMTID_STORAGE, 7),
                make_key(other, 4),
                make_key(FMTID_STORAGE, 2),
                make_key(other, 5),
            ];
            for (i, key) in input.iter().enumerate() {
                let value = [VT_UI4 as u64, i as u64, 0];
                assert_eq!(
                    com_call_slot(
                        cache.as_ptr(),
                        if i % 2 == 0 { 11 } else { 6 },
                        key as *const _ as u64,
                        value.as_ptr() as u64,
                        0
                    ),
                    S_OK
                );
            }
            let verify = || {
                for (i, wanted) in [input[0], input[2], input[1], input[3]]
                    .into_iter()
                    .enumerate()
                {
                    let mut got = PropertyKey::default();
                    assert_eq!(
                        com_call_slot(store.as_ptr(), 4, i as u64, (&raw mut got) as u64, 0),
                        S_OK
                    );
                    assert_eq!(got, wanted);
                }
            };
            verify();
            let mut bytes = null_mut::<u8>();
            let mut size = 0u32;
            assert_eq!(
                com_call_slot(
                    serialized.as_ptr(),
                    5,
                    (&raw mut bytes) as u64,
                    (&raw mut size) as u64,
                    0
                ),
                S_OK
            );
            assert!(size > 0);
            assert_eq!(
                com_call_slot(serialized.as_ptr(), 4, bytes as u64, size.into(), 0),
                S_OK
            );
            CoTaskMemFree(bytes.cast());
            verify();
        }
    }

    #[test]
    fn empty_replacement_retains_the_memory_cache_key_after_commit() {
        unsafe {
            let (store, persist, serialized) = fixture();
            let mut key_bytes = [0u8; 21];
            let key = key_bytes.as_mut_ptr().add(1);
            write_pkey(
                key,
                PropertyKey {
                    fmtid: FMTID_STORAGE,
                    pid: 2,
                },
            );
            let empty = [0u8; 25];
            let clear = || {
                com_call_slot(
                    store.as_ptr(),
                    6,
                    key as u64,
                    empty.as_ptr().add(1) as u64,
                    0,
                )
            };
            let dirty = || com_call_slot(persist.as_ptr(), 4, 0, 0, 0);
            put(&store, 2, 17);
            assert_eq!(com_call_slot(serialized.as_ptr(), 3, 1, 0, 0), S_OK);
            assert_eq!(clear(), STG_E_ACCESSDENIED);
            assert_eq!(dirty(), S_FALSE);
            assert_eq!(com_call_slot(serialized.as_ptr(), 3, 0, 0, 0), S_OK);
            assert_eq!(clear(), S_OK);
            assert_eq!(com_call_slot(store.as_ptr(), 7, 0, 0, 0), S_OK);
            assert_eq!(dirty(), S_OK);
            let mut n = u32::MAX;
            assert_eq!(
                com_call_slot(store.as_ptr(), 3, (&raw mut n) as u64, 0, 0),
                S_OK
            );
            assert_eq!(n, 1);
            let mut remaining = PropertyKey::default();
            assert_eq!(
                com_call_slot(store.as_ptr(), 4, 0, (&raw mut remaining) as u64, 0),
                S_OK
            );
            assert_eq!(remaining, read_pkey(key).unwrap());
            let mut raw = [0xffu8; 25];
            let out = raw.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot(store.as_ptr(), 5, key as u64, out as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
            assert_eq!(out.add(8).cast::<i32>().read_unaligned(), 0);
            assert_eq!(raw[0], 0xff);
        }
    }

    #[test]
    fn stream_persistence_has_counted_records_and_conditional_dirty_clearing() {
        unsafe {
            let (store, persist, serialized) = fixture();
            let obj = persist.as_ptr();
            let mut class = Guid::default();
            let base = store.query_interface(&crate::com::IID_IPersist).unwrap();
            assert_eq!(base.as_ptr(), obj);
            assert_eq!(com_call_slot(obj, 3, (&raw mut class) as u64, 0, 0), S_OK);
            assert_eq!(class, CLSID_InMemoryPropertyStore);
            let dirty = || com_call_slot(obj, 4, 0, 0, 0);
            assert_eq!(dirty(), S_FALSE);
            put(&store, 2, 13);
            assert_eq!(dirty(), S_FALSE);
            assert_eq!(com_call_slot(serialized.as_ptr(), 3, 2, 0, 0), S_OK);
            put(&store, 3, 17);
            assert_eq!(dirty(), S_OK);
            let mut scratch = [0u8; 9];
            let max = scratch.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(com_call_slot(obj, 7, max as u64, 0, 0), S_OK);
            let mut ptr = null_mut();
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut ptr), S_OK);
            let stm = ComPtr::from_raw(ptr).unwrap();
            assert_eq!(com_call_slot(obj, 6, stm.as_usize() as u64, 0, 0), S_OK);
            assert_eq!(dirty(), S_OK);
            let mut end = 0u64;
            assert_eq!(com_call_slot(ptr, 5, 0, 1, (&raw mut end) as u64), S_OK);
            assert_eq!(end, max.read_unaligned());
            assert_eq!(com_call_slot(obj, 6, stm.as_usize() as u64, 1, 0), S_OK);
            assert_eq!(dirty(), S_FALSE);
            put(&store, 3, 29);
            assert_eq!(dirty(), S_OK);
            // A short read from the end cannot destroy the current values.
            assert_eq!(com_call_slot(obj, 5, ptr as u64, 0, 0), STG_E_READFAULT);
            assert_eq!(dirty(), S_OK);
            let get = || {
                let key = PropertyKey {
                    fmtid: FMTID_STORAGE,
                    pid: 3,
                };
                let mut value = [0u64; 3];
                assert_eq!(
                    com_call_slot(
                        store.as_ptr(),
                        5,
                        (&raw const key) as u64,
                        value.as_mut_ptr() as u64,
                        0
                    ),
                    S_OK
                );
                value[1]
            };
            assert_eq!(get(), 29);
            assert_eq!(com_call_slot(ptr, 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(obj, 5, ptr as u64, 0, 0), S_OK);
            assert_eq!(get(), 17);
            assert_eq!(dirty(), S_FALSE);
            // Verify that a load consumed exactly one record.
            let mut prefix = [0u8; 8];
            read_exact(ptr, &mut prefix).unwrap();
            assert_eq!(prefix[..4], ((end - 4) as u32).to_le_bytes());
            let mut version = [0u8; 4];
            read_exact(ptr, &mut version).unwrap();
            assert_eq!(&version, b"1SPS");
        }
    }

    #[repr(C)]
    struct Writer {
        vt: *const usize,
        store: ComPtr,
        truncate: bool,
    }
    unsafe extern "win64" fn write(
        this: *mut Writer,
        _data: *const u8,
        n: u32,
        written: *mut u32,
    ) -> HRESULT {
        if (*this).truncate {
            written.write_unaligned(n - 1);
        } else {
            put(&(*this).store, 2, 3);
            written.write_unaligned(n);
        }
        S_OK
    }

    #[test]
    fn failed_or_reentrant_stream_write_preserves_dirty_state() {
        unsafe {
            let (store, persist, serialized) = fixture();
            assert_eq!(com_call_slot(serialized.as_ptr(), 3, 2, 0, 0), S_OK);
            put(&store, 2, 1);
            static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
            let vt = register_vtable_once(&VTABLE, || [0, 0, 0, 0, write as *const () as usize]);
            for (truncate, expected) in [(true, STG_E_WRITEFAULT), (false, S_OK)] {
                let mut writer = Writer {
                    vt,
                    store: store.clone(),
                    truncate,
                };
                assert_eq!(
                    com_call_slot(persist.as_ptr(), 6, (&raw mut writer) as u64, 1, 0),
                    expected
                );
                assert_eq!(com_call_slot(persist.as_ptr(), 4, 0, 0, 0), S_OK);
            }
        }
    }
}
