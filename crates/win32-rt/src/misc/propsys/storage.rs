// Memory-property-store persistence. Microsoft [MS-PROPSTORE] §§2.1–2.3,
// IPersistSerializedPropStorage[2] ABI from Wine 12.0-rc2 include/propsys.idl
// (Copyright 2009 Maarten Lankhorst). Empty-store contract tested against
// dlls/propsys/tests/propsys.c (Copyright 2006 Paul Vriens, 2010 Andrew Nguyen,
// 2012 Vincent Povirk).
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::serialization::{publish, transfer, Packet, Reader, INVALID_DATA};
use super::*;
use std::collections::HashSet;
use std::ptr::null_mut;

pub(super) mod bag;
pub(super) mod stream;

pub(super) const IID_PERSIST: Guid = guid("e318ad57-0aa0-450f-aca5-6fab7103d917");
pub(super) const IID_PERSIST2: Guid = guid("77effa68-4f98-4366-ba72-573b3d880571");
const VERSION: u32 = 0x5350_5331;

#[derive(Debug, Eq, PartialEq, Hash)]
enum Key {
    Property(PropertyKey),
    Name(String),
}

impl Packet {
    // Section and value lengths include their own DWORD, excluding any
    // trailing terminator that belongs to the parent.
    fn finish_record(&mut self, start: usize) {
        let size = (self.0.len() - start) as u32;
        self.0[start..start + 4].copy_from_slice(&size.to_le_bytes());
    }

    fn begin_section(&mut self, format: Guid) -> Result<usize, HRESULT> {
        let start = self.0.len();
        self.dword(0)?;
        self.dword(VERSION)?;
        self.put(&format.to_bytes())?;
        Ok(start)
    }

    fn finish_section(&mut self, start: usize) -> Result<(), HRESULT> {
        self.dword(0)?;
        self.finish_record(start);
        Ok(())
    }
}

impl<'a> Reader<'a> {
    fn record(&mut self) -> Result<Option<Self>, HRESULT> {
        let size = self.dword()?;
        if size == 0 {
            return if self.0.is_empty() {
                Ok(None)
            } else {
                Err(INVALID_DATA)
            };
        }
        let len = size.checked_sub(4).ok_or(INVALID_DATA)?;
        Ok(Some(Self(self.take(len as usize)?)))
    }

    fn key(&mut self, format: Guid) -> Result<Key, HRESULT> {
        let id = self.dword()?;
        if self.take(1)? != [0] {
            return Err(INVALID_DATA);
        }
        if format != FMTID_NAMED_PROPERTIES {
            return Ok(Key::Property(PropertyKey {
                fmtid: format,
                pid: id,
            }));
        }
        let bytes = self.take(id as usize)?;
        if id % 2 != 0 || !bytes.ends_with(&[0, 0]) {
            return Err(INVALID_DATA);
        }
        let units: Vec<_> = bytes[..bytes.len() - 2]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        if units.contains(&0) {
            return Err(INVALID_DATA);
        }
        let text = String::from_utf16(&units).map_err(|_| INVALID_DATA)?;
        Ok(Key::Name(text))
    }
}

unsafe fn encode(inner: &MemoryPropertyStoreInner) -> Result<Packet, HRESULT> {
    let mut packet = Packet::default();
    if inner.entries.is_empty() && inner.named.is_empty() {
        return Ok(packet);
    }
    // The same contiguous FMTID sections back IPropertyStore::GetAt.
    for entries in inner.entries.chunk_by(|a, b| a.0.fmtid == b.0.fmtid) {
        let section = packet.begin_section(entries[0].0.fmtid)?;
        for (key, value) in entries {
            let entry = packet.0.len();
            packet.dword(0)?;
            packet.dword(key.pid)?;
            packet.put(&[0])?;
            packet.property(value.val.raw.as_ptr())?;
            packet.finish_record(entry);
        }
        packet.finish_section(section)?;
    }
    if !inner.named.is_empty() {
        let section = packet.begin_section(FMTID_NAMED_PROPERTIES)?;
        for (name, value) in &inner.named {
            let entry = packet.0.len();
            packet.dword(0)?;
            let bytes = (name.encode_utf16().count() + 1) * 2;
            packet.dword(u32::try_from(bytes).map_err(|_| HRESULT_ARITHMETIC_OVERFLOW)?)?;
            packet.put(&[0])?;
            for c in name.encode_utf16().chain([0]) {
                packet.put(&c.to_le_bytes())?;
            }
            packet.property(value.val.raw.as_ptr())?;
            packet.finish_record(entry);
        }
        packet.finish_section(section)?;
    }
    packet.dword(0)?;
    Ok(packet)
}

fn visit(
    bytes: &[u8],
    mut f: impl FnMut(Key, &[u8]) -> Result<(), HRESULT>,
) -> Result<(), HRESULT> {
    if bytes.is_empty() {
        return Ok(());
    }
    // IPersistSerializedPropStorage passes Store Size separately. Also
    // accept a length-prefixed Serialized Property Store from a stream.
    let mut store = Reader(bytes);
    if bytes.len() >= 8
        && bytes[..4] == ((bytes.len() - 4) as u32).to_le_bytes()
        && bytes[4..8] != VERSION.to_le_bytes()
    {
        store.take(4)?;
    }
    let mut formats = HashSet::new();
    while let Some(mut section) = store.record()? {
        if section.dword()? != VERSION {
            return Err(INVALID_DATA);
        }
        let format = Guid::from_bytes(section.take(16)?.try_into().unwrap());
        if !formats.insert(format) {
            return Err(INVALID_DATA);
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        while let Some(mut entry) = section.record()? {
            let key = entry.key(format)?;
            let unique = match &key {
                Key::Name(s) => names.insert(folded_name(s).collect::<Vec<_>>()),
                Key::Property(pk) => ids.insert(pk.pid),
            };
            if !unique || entry.0.len() < 4 {
                return Err(INVALID_DATA);
            }
            f(key, entry.0)?;
        }
    }
    Ok(())
}

unsafe fn decode_value(bytes: &[u8]) -> Result<OwnedPropVariant, HRESULT> {
    let mut reader = Reader(bytes);
    let value = reader.property()?;
    if !reader.0.is_empty() {
        return Err(INVALID_DATA);
    }
    Ok(value)
}

unsafe fn decode(bytes: &[u8]) -> Result<MemoryPropertyStoreInner, HRESULT> {
    let mut inner = MemoryPropertyStoreInner::default();
    visit(bytes, |key, data| {
        let value = StoredProp {
            val: Arc::new(decode_value(data)?),
            state: PSC_NORMAL,
        };
        match key {
            Key::Property(id) => inner.entries.push((id, value)),
            Key::Name(name) => inner.named.push((name, value)),
        }
        Ok(())
    })?;
    Ok(inner)
}

unsafe fn lookup(p: *const u8, n: u32, target: Key, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    pv_init(out);
    if p.is_null() {
        return E_POINTER;
    }
    let mut result = None;
    let hr = visit(std::slice::from_raw_parts(p, n as usize), |key, data| {
        let matched = match (&key, &target) {
            (Key::Name(s), Key::Name(t)) => folded_name(s).eq(folded_name(t)),
            _ => key == target,
        };
        if matched {
            result = Some(decode_value(data)?);
        }
        Ok(())
    });
    match (hr, result) {
        (Err(hr), _) => hr,
        (_, None) => TYPE_E_ELEMENTNOTFOUND,
        (_, Some(value)) => {
            transfer(value, out);
            S_OK
        }
    }
}

pub unsafe extern "win64" fn PSGetPropertyFromPropertyStorage(
    p: *const u8,
    n: u32,
    key: *const u8,
    out: *mut u8,
) -> HRESULT {
    let Some(pk) = read_pkey(key) else {
        return E_POINTER;
    };
    lookup(p, n, Key::Property(pk), out)
}

pub unsafe extern "win64" fn PSGetNamedPropertyFromPropertyStorage(
    p: *const u8,
    n: u32,
    name: LPCWSTR,
    out: *mut u8,
) -> HRESULT {
    if name.is_null() {
        return E_POINTER;
    }
    lookup(p, n, Key::Name(strings::from_wide(name)), out)
}

unsafe fn object(this: *mut c_void) -> *mut MemoryPropertyStoreObj {
    let offset = std::mem::offset_of!(MemoryPropertyStoreObj, vtbl_persist);
    this.cast::<u8>().sub(offset).cast()
}

unsafe extern "win64" fn qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    propstore_qi(object(this), riid, ppv)
}
unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
    propstore_add_ref(object(this))
}
unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
    propstore_release(object(this))
}

unsafe extern "win64" fn set_flags(this: *mut c_void, flags: u32) -> HRESULT {
    if flags & !3 != 0 {
        return E_INVALIDARG;
    }
    let mut store = (*object(this))
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    store.readonly = flags & 1 != 0;
    store.dirty_new_values = flags & 2 != 0;
    S_OK
}

unsafe extern "win64" fn set_storage(this: *mut c_void, p: *const u8, n: u32) -> HRESULT {
    let bytes = if n == 0 {
        &[]
    } else if p.is_null() {
        return E_POINTER;
    } else {
        std::slice::from_raw_parts(p, n as usize)
    };
    replace(object(this), bytes)
}

unsafe fn replace(store: *mut MemoryPropertyStoreObj, bytes: &[u8]) -> HRESULT {
    // Decode into temporary storage, then swap. An invalid last entry must
    // not publish a partial load, and releasing old COM values can re-enter.
    let mut replacement = match decode(bytes) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut lock = (*store).inner.lock().unwrap_or_else(|e| e.into_inner());
    replacement.readonly = lock.readonly;
    replacement.dirty_new_values = lock.dirty_new_values;
    replacement.revision = lock.revision.wrapping_add(1);
    std::mem::swap(&mut *lock, &mut replacement);
    drop(lock);
    drop(replacement);
    S_OK
}

unsafe fn snapshot(this: *mut c_void) -> Result<Packet, HRESULT> {
    let inner = (*object(this))
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    encode(&inner)
}

unsafe extern "win64" fn get_storage(
    this: *mut c_void,
    out: *mut *mut u8,
    len: *mut u32,
) -> HRESULT {
    if out.is_null() || len.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    len.write_unaligned(0);
    match snapshot(this) {
        Ok(packet) => publish(&packet, out, len),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn storage_size(this: *mut c_void, len: *mut u32) -> HRESULT {
    if len.is_null() {
        return E_POINTER;
    }
    len.write_unaligned(0);
    match snapshot(this) {
        Ok(packet) => {
            len.write_unaligned(packet.0.len() as u32);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn storage_buffer(
    this: *mut c_void,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    if written.is_null() {
        return E_POINTER;
    }
    written.write_unaligned(0);
    if out.is_null() {
        return E_POINTER;
    }
    match snapshot(this) {
        Ok(packet) => {
            if packet.0.len() > capacity as usize {
                return E_NOT_SUFFICIENT_BUFFER;
            }
            std::ptr::copy_nonoverlapping(packet.0.as_ptr(), out, packet.0.len());
            written.write_unaligned(packet.0.len() as u32);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            set_flags as *const () as usize,
            set_storage as *const () as usize,
            get_storage as *const () as usize,
            storage_size as *const () as usize,
            storage_buffer as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn reads_unaligned_sps1_packets_without_trusting_entry_sizes() {
        unsafe {
            let get: unsafe extern "win64" fn(*const u8, u32, *const u8, *mut u8) -> HRESULT =
                PSGetPropertyFromPropertyStorage;
            let mut data = vec![0xa5, 45, 0, 0, 0, 0x31, 0x53, 0x50, 0x53];
            data.extend(FMTID_STORAGE.to_bytes());
            data.extend([
                17, 0, 0, 0, 5, 0, 0, 0, 0, 3, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 0, 0, 0, 0, 0, 0,
                0, 0,
            ]);
            let mut odd_key = [0u8; 21];
            let key = odd_key.as_mut_ptr().add(1);
            write_pkey(
                key,
                PropertyKey {
                    fmtid: FMTID_STORAGE,
                    pid: 5,
                },
            );
            let mut raw = [0u8; 25];
            let value = raw.as_mut_ptr().add(1);
            let packet = data.as_ptr().add(1);
            for n in 0..49 {
                assert!(get(packet, n, key, value) < 0);
                assert_eq!(pv_vt(value), VT_EMPTY);
            }
            assert_eq!(get(packet, 49, key, value), S_OK);
            assert_eq!(pv_vt(value), VT_I4);
            assert_eq!(value.add(8).cast::<u32>().read_unaligned(), 0x12345678);
            assert_eq!(PropVariantClear(value), S_OK);
            write_pkey(
                key,
                PropertyKey {
                    fmtid: FMTID_STORAGE,
                    pid: 6,
                },
            );
            assert_eq!(get(packet, 49, key, value), TYPE_E_ELEMENTNOTFOUND);
            for (i, bad) in [(1, 0xff), (5, 0), (25, 2), (33, 1), (46, 0xff)] {
                let mut bad_data = data.clone();
                bad_data[i] = bad;
                assert_eq!(get(bad_data.as_ptr().add(1), 49, key, value), INVALID_DATA);
            }
        }
    }

    #[test]
    fn serializes_named_and_numeric_stores_with_atomic_load_and_readonly_toggle() {
        unsafe {
            let mut persist = null_mut::<c_void>();
            let mut store = null_mut::<c_void>();
            let mut named = null_mut::<c_void>();
            assert_eq!(
                PSCreateMemoryPropertyStore(IID_PERSIST2.to_bytes().as_ptr(), &mut persist),
                S_OK
            );
            assert_eq!(com_call_qi(persist, &IID_IPropertyStore, &mut store), S_OK);
            assert_eq!(
                com_call_qi(persist, &IID_INamedPropertyStore, &mut named),
                S_OK
            );
            let mut len = 1234u32;
            let mut ptr = null_mut::<u8>();
            let size_out = (&raw mut len) as u64;
            let bytes_out = (&raw mut ptr) as u64;
            assert_eq!(com_call_slot(persist, 5, 0, size_out, 0), E_POINTER);
            assert_eq!(com_call_slot(persist, 5, bytes_out, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(persist, 5, bytes_out, size_out, 0), S_OK);
            assert_eq!(len, 0);
            assert!(ptr.is_null());
            assert_eq!(com_call_slot(persist, 4, 0, 4, 0), E_POINTER);
            let name = strings::to_wide_z("Cafés");
            let mut raw = [0u8; 24];
            let v = raw.as_mut_ptr();
            let key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 5,
            };
            let pk = (&raw const key).cast::<u8>();
            assert_eq!(
                InitPropVariantFromString(strings::to_wide_z("Keeper").as_ptr(), v),
                S_OK
            );
            assert_eq!(
                com_call_slot(named, 4, name.as_ptr() as u64, v as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(store, 6, pk as u64, v as u64, 0), S_OK);
            assert_eq!(PropVariantClear(v), S_OK);
            assert_eq!(com_call_slot(persist, 5, bytes_out, size_out, 0), S_OK);
            let n = len;
            assert!(n > 49);
            assert_eq!(com_call_slot(persist, 6, size_out, 0, 0), S_OK);
            assert_eq!(len, n);
            let mut buf = vec![0xa5u8; n as usize + 1];
            let odd = buf.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot(persist, 7, odd as u64, (n - 1) as u64, size_out),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(len, 0);
            assert!(buf.iter().all(|&b| b == 0xa5));
            assert_eq!(
                com_call_slot(persist, 7, odd as u64, n as u64, size_out),
                S_OK
            );
            assert_eq!(len, n);
            assert_eq!(&buf[1..], std::slice::from_raw_parts(ptr, n as usize));
            assert_eq!(
                PSGetNamedPropertyFromPropertyStorage(
                    odd,
                    n,
                    strings::to_wide_z("CAFÉS").as_ptr(),
                    v
                ),
                S_OK
            );
            assert_eq!(
                strings::from_wide(v.add(8).cast::<LPCWSTR>().read_unaligned()),
                "Keeper"
            );
            PropVariantClear(v);
            assert_eq!(PSGetPropertyFromPropertyStorage(ptr, n, pk, v), S_OK);
            assert_eq!(pv_vt(v), VT_LPWSTR);
            PropVariantClear(v);
            assert_eq!(
                com_call_slot(persist, 4, ptr as u64, (n - 1) as u64, 0),
                INVALID_DATA
            );
            assert_eq!(com_call_slot(store, 3, size_out, 0, 0), S_OK);
            assert_eq!(len, 1);
            assert_eq!(com_call_slot(persist, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(store, 3, size_out, 0, 0), S_OK);
            assert_eq!(len, 0);
            assert_eq!(com_call_slot(persist, 3, 1, 0, 0), S_OK);
            assert_eq!(com_call_slot(persist, 4, ptr as u64, n as u64, 0), S_OK);
            CoTaskMemFree(ptr.cast());
            let upper = strings::to_wide_z("CAFÉS");
            assert_eq!(
                com_call_slot(named, 3, upper.as_ptr() as u64, v as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(v), VT_LPWSTR);
            assert_eq!(
                strings::from_wide(v.add(8).cast::<LPCWSTR>().read_unaligned()),
                "Keeper"
            );
            assert_eq!(PropVariantClear(v), S_OK);
            assert_eq!(
                com_call_slot(store, 6, pk as u64, v as u64, 0),
                STG_E_ACCESSDENIED
            );
            assert_eq!(
                com_call_slot(named, 4, name.as_ptr() as u64, v as u64, 0),
                STG_E_ACCESSDENIED
            );
            assert_eq!(com_call_slot(store, 7, 0, 0, 0), STG_E_ACCESSDENIED);
            assert_eq!(com_call_slot(persist, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(store, 5, pk as u64, v as u64, 0), S_OK);
            assert_eq!(
                strings::from_wide(v.add(8).cast::<LPCWSTR>().read_unaligned()),
                "Keeper"
            );
            PropVariantClear(v);
            com_call_release(store);
            com_call_release(named);
            assert_eq!(com_call_release(persist), 0);
        }
    }

    #[test]
    fn ordinals_409_and_410_keep_ordinal_only_visibility_and_decode_storage() {
        let dll = crate::find_builtin("propsys.dll").expect("propsys.dll registered");
        assert!(dll.is_ordinal_only("#409"));
        assert!(dll.is_ordinal_only("#410"));
        assert!(!dll.is_ordinal_only("PSGetNamedPropertyFromPropertyStorage"));
        assert!(!dll.is_ordinal_only("PSGetPropertyFromPropertyStorage"));
        assert_eq!(crate::lookup("propsys.dll", "#409"), None);
        assert_eq!(crate::lookup("propsys.dll", "#410"), None);

        let named_ptr = PSGetNamedPropertyFromPropertyStorage as *const ();
        let key_ptr = PSGetPropertyFromPropertyStorage as *const ();
        assert_eq!(
            crate::lookup("propsys.dll", "PSGetNamedPropertyFromPropertyStorage"),
            Some(named_ptr)
        );
        assert_eq!(
            crate::lookup("propsys.dll", "PSGetPropertyFromPropertyStorage"),
            Some(key_ptr)
        );
        let ord409 = crate::lookup_ordinal("propsys.dll", 409).expect("propsys #409");
        let ord410 = crate::lookup_ordinal("propsys.dll", 410).expect("propsys #410");
        assert_eq!(ord409, named_ptr);
        assert_eq!(ord410, key_ptr);
        assert!(!crate::is_wine_stub(ord409));
        assert!(!crate::is_wine_stub(ord410));

        // Uncorroborated anonymous slots stay unclaimed in propsys::ORDINALS.
        for slot in [
            400u16, 402, 403, 404, 405, 406, 407, 408, 411, 412, 413, 414, 415, 416, 417, 418,
            420, 421, 422,
        ] {
            assert!(!ORDINALS.iter().any(|&(ord, _)| ord == slot));
            let stub = crate::lookup_ordinal("propsys.dll", slot).expect("wine stub slot");
            assert!(crate::is_wine_stub(stub), "slot #{slot} should stay a Wine stub");
        }

        unsafe {
            let get_named: unsafe extern "win64" fn(*const u8, u32, LPCWSTR, *mut u8) -> HRESULT =
                std::mem::transmute(ord409);
            let get_prop: unsafe extern "win64" fn(*const u8, u32, *const u8, *mut u8) -> HRESULT =
                std::mem::transmute(ord410);

            let mut persist = null_mut::<c_void>();
            let mut store = null_mut::<c_void>();
            let mut named = null_mut::<c_void>();
            assert_eq!(
                PSCreateMemoryPropertyStore(IID_PERSIST.to_bytes().as_ptr(), &mut persist),
                S_OK
            );
            assert_eq!(com_call_qi(persist, &IID_IPropertyStore, &mut store), S_OK);
            assert_eq!(
                com_call_qi(persist, &IID_INamedPropertyStore, &mut named),
                S_OK
            );

            let key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 5,
            };
            let mut pv = [0u8; 24];
            assert_eq!(
                InitPropVariantFromString(strings::to_wide_z("Keeper").as_ptr(), pv.as_mut_ptr()),
                S_OK
            );
            let prop_name = strings::to_wide_z("Cafés");
            assert_eq!(
                com_call_slot(named, 4, prop_name.as_ptr() as u64, pv.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);

            pv_set_vt(pv.as_mut_ptr(), VT_UI4);
            pv.as_mut_ptr().add(8).cast::<u32>().write_unaligned(0x1234_5678);
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    (&raw const key) as u64,
                    pv.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            let mut raw_ptr = null_mut::<u8>();
            let mut raw_len = 0u32;
            assert_eq!(
                com_call_slot(
                    persist,
                    5,
                    (&raw mut raw_ptr) as u64,
                    (&raw mut raw_len) as u64,
                    0
                ),
                S_OK
            );
            assert!(!raw_ptr.is_null() && raw_len > 40);

            let mut unaligned = Vec::with_capacity(raw_len as usize + 1);
            unaligned.push(0xa5);
            unaligned.extend_from_slice(std::slice::from_raw_parts(raw_ptr, raw_len as usize));
            CoTaskMemFree(raw_ptr.cast());
            let pkt = unaligned.as_ptr().add(1);

            let mut odd_key = [0u8; 21];
            let key_buf = odd_key.as_mut_ptr().add(1);
            write_pkey(key_buf, key);
            let mut odd_out = [0u8; 25];
            let out = odd_out.as_mut_ptr().add(1);

            let upper = strings::to_wide_z("CAFÉS");
            assert_eq!(get_named(pkt, raw_len, upper.as_ptr(), out), S_OK);
            assert_eq!(pv_vt(out), VT_LPWSTR);
            assert_eq!(
                strings::from_wide(out.add(8).cast::<LPCWSTR>().read_unaligned()),
                "Keeper"
            );
            assert_eq!(PropVariantClear(out), S_OK);
            assert_eq!(
                get_named(pkt, raw_len, strings::to_wide_z("Missing").as_ptr(), out),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
            assert_eq!(get_named(std::ptr::null(), raw_len, upper.as_ptr(), out), E_POINTER);
            assert_eq!(get_named(pkt, raw_len, std::ptr::null(), out), E_POINTER);
            assert_eq!(get_named(pkt, raw_len, upper.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(get_named(pkt, raw_len - 1, upper.as_ptr(), out), INVALID_DATA);

            assert_eq!(get_prop(pkt, raw_len, key_buf, out), S_OK);
            assert_eq!(pv_vt(out), VT_UI4);
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 0x1234_5678);
            assert_eq!(PropVariantClear(out), S_OK);
            write_pkey(key_buf, PropertyKey { fmtid: FMTID_STORAGE, pid: 6 });
            assert_eq!(get_prop(pkt, raw_len, key_buf, out), TYPE_E_ELEMENTNOTFOUND);
            assert_eq!(pv_vt(out), VT_EMPTY);
            assert_eq!(get_prop(std::ptr::null(), raw_len, key_buf, out), E_POINTER);
            assert_eq!(get_prop(pkt, raw_len, std::ptr::null(), out), E_POINTER);
            assert_eq!(get_prop(pkt, raw_len, key_buf, null_mut()), E_POINTER);
            assert_eq!(get_prop(pkt, raw_len - 1, key_buf, out), INVALID_DATA);

            com_call_release(named);
            com_call_release(store);
            assert_eq!(com_call_release(persist), 0);
        }
    }
}
