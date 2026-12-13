// Multiplex stores follow the PSCreate[Delayed]MultiplexPropertyStore
// contracts in propsys.h. Interface layouts checked against Wine 12.0-rc2
// include/propsys.idl (Copyright 2009 Maarten Lankhorst) and shobjidl.h.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, com_call_slot_raw, ComPtr};
use std::collections::HashSet;
use std::ptr::null_mut;
use std::sync::atomic::AtomicBool;

pub(super) const IID_PROVIDER: Guid = guid("a6087428-3be3-4d73-b308-7c04a540bf1a");
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const GPS_BESTEFFORT: u32 = 0x40;

struct Source {
    id: u32,
    store: OnceLock<ComPtr>,
    loading: AtomicBool,
}

#[repr(C)]
struct Multiplex {
    named: *const usize,
    caps: *const usize,
    provider: *const usize,
    flags: u32,
    factory: Option<ComPtr>,
    sources: Vec<Source>,
}

type MultiplexPtr = *mut ComObj<Multiplex>;

impl Multiplex {
    unsafe fn resolve<'a>(&self, source: &'a Source) -> Result<Option<&'a ComPtr>, HRESULT> {
        if let Some(store) = source.store.get() {
            return Ok(Some(store));
        }
        let Some(factory) = &self.factory else {
            return Err(E_FAIL);
        };
        // Never hold a OnceLock initializer over callbacks. A factory may
        // query the same store from its GetDelayedPropertyStore method.
        if source.loading.swap(true, Ordering::AcqRel) {
            return Err(E_FAIL);
        }
        let mut ptr = null_mut::<c_void>();
        let hr = com_call_slot_raw(
            factory.as_ptr(),
            5,
            &[
                self.flags as u64,
                source.id as u64,
                &IID_IPropertyStore as *const Guid as u64,
                (&raw mut ptr) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT);
        if hr >= 0 {
            if let Some(store) = ComPtr::from_raw(ptr) {
                let _ = source.store.set(store);
            }
        }
        source.loading.store(false, Ordering::Release);
        if hr < 0 {
            if matches!(hr, E_NOTIMPL | E_ACCESSDENIED) || self.flags & GPS_BESTEFFORT != 0 {
                return Ok(None);
            }
            return Err(hr);
        }
        source.store.get().map(Some).ok_or(E_FAIL)
    }

    unsafe fn get(&self, key: *const u8, out: *mut u8, named: bool) -> HRESULT {
        if key.is_null() || out.is_null() {
            return E_POINTER;
        }
        pv_init(out);
        for source in &self.sources {
            let store = match self.resolve(source) {
                Ok(Some(store)) => store,
                Ok(None) => continue,
                Err(hr) => return hr,
            };
            let mut value = OwnedPropVariant { raw: [0; 24] };
            let dst = value.raw.as_mut_ptr() as u64;
            let hr = if named {
                match store.query_interface(&IID_INamedPropertyStore) {
                    Ok(names) => com_call_slot(names.as_ptr(), 3, key as u64, dst, 0),
                    Err(E_NOINTERFACE) => continue,
                    Err(hr) => return hr,
                }
            } else {
                com_call_slot(store.as_ptr(), 5, key as u64, dst, 0)
            };
            if hr < 0 {
                return hr;
            }
            if pv_vt(value.raw.as_ptr()) != VT_EMPTY {
                serialization::transfer(value, out);
                return hr;
            }
        }
        // Missing values are represented by VT_EMPTY in IPropertyStore.
        S_OK
    }

    unsafe fn keys(&self) -> Result<Vec<PropertyKey>, HRESULT> {
        let mut seen = HashSet::new();
        let mut keys = Vec::new();
        for source in &self.sources {
            let Some(store) = self.resolve(source)? else {
                continue;
            };
            let mut count = 0u32;
            let hr = com_call_slot(store.as_ptr(), 3, (&raw mut count) as u64, 0, 0);
            if hr < 0 {
                return Err(hr);
            }
            for i in 0..count {
                let mut key = PropertyKey::default();
                let hr = com_call_slot(store.as_ptr(), 4, i as u64, (&raw mut key) as u64, 0);
                if hr < 0 {
                    return Err(hr);
                }
                if seen.insert(key) {
                    keys.push(key);
                }
            }
        }
        Ok(keys)
    }

    unsafe fn names(&self) -> Result<Vec<Vec<u16>>, HRESULT> {
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        for source in &self.sources {
            let Some(store) = self.resolve(source)? else {
                continue;
            };
            let store = match store.query_interface(&IID_INamedPropertyStore) {
                Ok(store) => store,
                Err(E_NOINTERFACE) => continue,
                Err(hr) => return Err(hr),
            };
            let mut count = 0u32;
            let hr = com_call_slot(store.as_ptr(), 5, (&raw mut count) as u64, 0, 0);
            if hr < 0 {
                return Err(hr);
            }
            for i in 0..count {
                let mut name = null_mut::<u16>();
                let hr = com_call_slot(store.as_ptr(), 6, i as u64, (&raw mut name) as u64, 0);
                if hr < 0 {
                    return Err(hr);
                }
                if name.is_null() {
                    return Err(E_FAIL);
                }
                let units = strings::read_wide_slice(name, SysStringLen(name) as usize);
                crate::misc::oleaut32::SysFreeString(name);
                let folded: Vec<_> = units.iter().copied().map(strings::wupper).collect();
                if seen.insert(folded) {
                    names.push(units);
                }
            }
        }
        Ok(names)
    }
}

unsafe extern "win64" fn query(
    this: MultiplexPtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown || iid == IID_IPropertyStore {
        this.cast::<c_void>()
    } else if iid == IID_INamedPropertyStore {
        std::ptr::addr_of_mut!((*this).inner.named).cast()
    } else if iid == IID_IPropertyStoreCapabilities {
        std::ptr::addr_of_mut!((*this).inner.caps).cast()
    } else if iid == IID_PROVIDER {
        std::ptr::addr_of_mut!((*this).inner.provider).cast()
    } else {
        return E_NOINTERFACE;
    };
    com_add_ref(this);
    out.write_unaligned(target);
    S_OK
}

macro_rules! secondary {
    ($field:ident,$from:ident,$qi:ident,$add:ident,$release:ident) => {
        unsafe fn $from(p: *mut c_void) -> MultiplexPtr {
            p.cast::<u8>()
                .sub(std::mem::offset_of!(ComObj<Multiplex>, inner.$field))
                .cast()
        }
        unsafe extern "win64" fn $qi(
            p: *mut c_void,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            query($from(p), riid, out)
        }
        unsafe extern "win64" fn $add(p: *mut c_void) -> u32 {
            com_add_ref($from(p))
        }
        unsafe extern "win64" fn $release(p: *mut c_void) -> u32 {
            com_release($from(p))
        }
    };
}
secondary!(named, from_named, names_qi, names_add, names_release);
secondary!(caps, from_caps, writable_qi, writable_add, writable_release);
secondary!(
    provider,
    from_provider,
    provider_qi,
    provider_add,
    provider_release
);

unsafe extern "win64" fn get_count(this: MultiplexPtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match ComObj::inner(this).keys() {
        Ok(keys) => {
            out.write_unaligned(keys.len() as u32);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get_at(this: MultiplexPtr, index: u32, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match ComObj::inner(this).keys() {
        Ok(keys) => match keys.get(index as usize) {
            Some(&key) => {
                write_pkey(out, key);
                S_OK
            }
            None => E_INVALIDARG,
        },
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get_value(this: MultiplexPtr, key: *const u8, out: *mut u8) -> HRESULT {
    ComObj::inner(this).get(key, out, false)
}

// The default multiplex store is read-only. IsPropertyWritable still
// describes the underlying item, delegating to its first capabilities source.
unsafe extern "win64" fn deny_set(_: *mut c_void, _: *const u8, _: *const u8) -> HRESULT {
    STG_E_ACCESSDENIED
}
unsafe extern "win64" fn deny_commit(_: *mut c_void) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn name_get(this: *mut c_void, name: LPCWSTR, out: *mut u8) -> HRESULT {
    ComObj::inner(from_named(this)).get(name.cast(), out, true)
}

unsafe extern "win64" fn name_count(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match ComObj::inner(from_named(this)).names() {
        Ok(names) => {
            out.write_unaligned(names.len() as u32);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn name_at(this: *mut c_void, i: u32, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    match ComObj::inner(from_named(this)).names() {
        Ok(names) => match names.get(i as usize) {
            Some(units) => {
                let name = SysAllocStringLen(units.as_ptr(), units.len() as u32);
                if name.is_null() {
                    return E_OUTOFMEMORY;
                }
                out.write_unaligned(name);
                S_OK
            }
            None => E_INVALIDARG,
        },
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn writable(this: *mut c_void, key: *const u8) -> HRESULT {
    if key.is_null() {
        return E_POINTER;
    }
    let mux = ComObj::inner(from_caps(this));
    for source in &mux.sources {
        let store = match mux.resolve(source) {
            Ok(Some(store)) => store,
            Ok(None) => continue,
            Err(hr) => return hr,
        };
        match store.query_interface(&IID_IPropertyStoreCapabilities) {
            Ok(caps) => return com_call_slot(caps.as_ptr(), 3, key as u64, 0, 0),
            Err(E_NOINTERFACE) => continue,
            Err(hr) => return hr,
        }
    }
    S_OK
}

unsafe extern "win64" fn query_object(
    this: *mut c_void,
    object: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if object.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let mux = ComObj::inner(from_provider(this));
    for source in &mux.sources {
        let store = match mux.resolve(source) {
            Ok(Some(store)) => store,
            Ok(None) => continue,
            Err(hr) => return hr,
        };
        let provider = match store.query_interface(&IID_PROVIDER) {
            Ok(provider) => provider,
            Err(E_NOINTERFACE) => continue,
            Err(hr) => return hr,
        };
        let hr = com_call_slot(provider.as_ptr(), 3, object as u64, riid as u64, out as u64);
        if hr != E_NOINTERFACE {
            return hr;
        }
    }
    E_NOINTERFACE
}

unsafe fn create(
    sources: Vec<Source>,
    factory: Option<ComPtr>,
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    static MAIN: OnceLock<[usize; 8]> = OnceLock::new();
    static NAMED: OnceLock<[usize; 7]> = OnceLock::new();
    static CAPS: OnceLock<[usize; 4]> = OnceLock::new();
    static PROVIDER: OnceLock<[usize; 4]> = OnceLock::new();
    let main = register_vtable_once(&MAIN, || {
        [
            query as *const () as usize,
            com_add_ref::<Multiplex> as *const () as usize,
            com_release::<Multiplex> as *const () as usize,
            get_count as *const () as usize,
            get_at as *const () as usize,
            get_value as *const () as usize,
            deny_set as *const () as usize,
            deny_commit as *const () as usize,
        ]
    });
    let named = register_vtable_once(&NAMED, || {
        [
            names_qi as *const () as usize,
            names_add as *const () as usize,
            names_release as *const () as usize,
            name_get as *const () as usize,
            deny_set as *const () as usize,
            name_count as *const () as usize,
            name_at as *const () as usize,
        ]
    });
    let caps = register_vtable_once(&CAPS, || {
        [
            writable_qi as *const () as usize,
            writable_add as *const () as usize,
            writable_release as *const () as usize,
            writable as *const () as usize,
        ]
    });
    let provider = register_vtable_once(&PROVIDER, || {
        [
            provider_qi as *const () as usize,
            provider_add as *const () as usize,
            provider_release as *const () as usize,
            query_object as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        main,
        Multiplex {
            named,
            caps,
            provider,
            flags,
            factory,
            sources,
        },
    );
    let hr = query(obj, riid.cast(), out);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn PSCreateMultiplexPropertyStore(
    stores: *const *mut c_void,
    count: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if stores.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    if count == 0 || count.checked_mul(8).is_none() {
        return E_INVALIDARG;
    }
    if crate::misc::combase::current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    let mut sources = Vec::new();
    if sources.try_reserve(count as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count as usize {
        let mut store = null_mut::<c_void>();
        let hr = PSCreatePropertyStoreFromObject(
            stores.add(i).read_unaligned(),
            0,
            IID_IPropertyStore.to_bytes().as_ptr(),
            &mut store,
        );
        if hr < 0 {
            return hr;
        }
        let Some(owned) = ComPtr::from_raw(store) else {
            return E_FAIL;
        };
        sources.push(Source {
            id: i as u32,
            store: OnceLock::from(owned),
            loading: AtomicBool::new(false),
        });
    }
    create(sources, None, 0, riid, out)
}

pub unsafe extern "win64" fn PSCreateDelayedMultiplexPropertyStore(
    flags: u32,
    factory: *mut c_void,
    ids: *const u32,
    count: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if factory.is_null() || ids.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    if count == 0 || count.checked_mul(4).is_none() || flags & !0x1fff != 0 || flags & 6 != 0 {
        return E_INVALIDARG;
    }
    if crate::misc::combase::current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    let mut sources = Vec::new();
    if sources.try_reserve(count as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count as usize {
        sources.push(Source {
            id: ids.add(i).read_unaligned(),
            store: OnceLock::new(),
            loading: AtomicBool::new(false),
        });
    }
    create(sources, ComPtr::retain(factory), flags, riid, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;

    unsafe fn store_with(pid: u32, n: u32) -> ComPtr {
        let mut ptr = null_mut::<c_void>();
        assert_eq!(
            create_memory_property_store(&IID_IPropertyStore, &mut ptr),
            S_OK
        );
        let store = ComPtr::from_raw(ptr).unwrap();
        let key = PropertyKey {
            fmtid: FMTID_STORAGE,
            pid,
        };
        let mut value = [0u8; 24];
        assert_eq!(InitPropVariantFromUInt32(n, value.as_mut_ptr()), S_OK);
        assert_eq!(
            com_call_slot(ptr, 6, (&raw const key) as u64, value.as_ptr() as u64, 0),
            S_OK
        );
        let names = store.query_interface(&IID_INamedPropertyStore).unwrap();
        assert_eq!(
            com_call_slot(
                names.as_ptr(),
                4,
                strings::to_wide_z("label").as_ptr() as u64,
                value.as_ptr() as u64,
                0
            ),
            S_OK
        );
        store
    }

    unsafe fn get_number(obj: *mut c_void, pid: u32, value: &mut [u8; 24]) -> HRESULT {
        let key = PropertyKey {
            fmtid: FMTID_STORAGE,
            pid,
        };
        com_call_slot(
            obj,
            5,
            (&raw const key) as u64,
            value.as_mut_ptr() as u64,
            0,
        )
    }

    #[test]
    fn merged_keys_are_distinct_and_first_nonempty_source_wins() {
        unsafe {
            assert!(crate::misc::ole32::CoInitialize(null_mut()) >= 0);
            let stores = [store_with(1, 7), store_with(2, 8), store_with(1, 9)];
            let mut odd = [0u8; 25];
            let input = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
            for (i, store) in stores.iter().enumerate() {
                input.add(i).write_unaligned(store.as_ptr());
            }
            let mut ptr = null_mut::<c_void>();
            let iid = IID_IPropertyStore.to_bytes();
            assert_eq!(
                PSCreateMultiplexPropertyStore(input, 3, iid.as_ptr(), &mut ptr),
                S_OK
            );
            drop(stores);
            let mut n = 0u32;
            assert_eq!(com_call_slot(ptr, 3, (&raw mut n) as u64, 0, 0), S_OK);
            assert_eq!(n, 2);
            let mut key = PropertyKey::default();
            assert_eq!(com_call_slot(ptr, 4, 1, (&raw mut key) as u64, 0), S_OK);
            assert_eq!(key.pid, 2);
            assert_eq!(
                com_call_slot(ptr, 4, 2, (&raw mut key) as u64, 0),
                E_INVALIDARG
            );
            let mut raw = [0u8; 24];
            for (id, want) in [(1, 7), (2, 8), (3, 0)] {
                assert_eq!(get_number(ptr, id, &mut raw), S_OK);
                assert_eq!(raw[8], want);
                assert_eq!(
                    pv_vt(raw.as_ptr()),
                    if want == 0 { VT_EMPTY } else { VT_UI4 }
                );
            }
            assert_eq!(
                com_call_slot(ptr, 6, (&raw const key) as u64, raw.as_ptr() as u64, 0),
                STG_E_ACCESSDENIED
            );
            let mut names = null_mut::<c_void>();
            assert_eq!(com_call_qi(ptr, &IID_INamedPropertyStore, &mut names), S_OK);
            let mut caps = null_mut::<c_void>();
            assert_eq!(
                com_call_qi(names, &IID_IPropertyStoreCapabilities, &mut caps),
                S_OK
            );
            assert_eq!(com_call_slot(caps, 3, (&raw const key) as u64, 0, 0), S_OK);
            com_call_release(caps);
            com_call_release(ptr);
            assert_eq!(com_call_slot(names, 5, (&raw mut n) as u64, 0, 0), S_OK);
            assert_eq!(n, 1);
            assert_eq!(
                com_call_slot(
                    names,
                    3,
                    strings::to_wide_z("LABEL").as_ptr() as u64,
                    raw.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(raw[8], 7);
            assert_eq!(com_call_release(names), 0);
            crate::misc::ole32::CoUninitialize();
        }
    }

    struct Factory {
        stores: [ComPtr; 2],
        calls: Mutex<Vec<(u32, u32)>>,
    }
    unsafe extern "win64" fn delayed(
        this: *mut ComObj<Factory>,
        flags: u32,
        id: u32,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let factory = ComObj::inner(this);
        factory.calls.lock().unwrap().push((flags, id));
        match id {
            10 => E_ACCESSDENIED,
            11 => E_NOTIMPL,
            12 => E_FAIL,
            13 | 14 => com_call_qi(factory.stores[(id - 13) as usize].as_ptr(), riid, out),
            _ => E_INVALIDARG,
        }
    }

    #[test]
    fn delayed_factory_preserves_order_and_skips_only_documented_failures() {
        unsafe {
            assert!(crate::misc::ole32::CoInitialize(null_mut()) >= 0);
            static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || {
                [
                    0,
                    com_add_ref::<Factory> as *const () as usize,
                    com_release::<Factory> as *const () as usize,
                    0,
                    0,
                    delayed as *const () as usize,
                ]
            });
            let f = ComObj::new(
                vt,
                Factory {
                    stores: [store_with(1, 7), store_with(2, 8)],
                    calls: Mutex::new(Vec::new()),
                },
            );
            let iid = IID_IPropertyStore.to_bytes();
            let mut raw = [0u8; 24];
            let mut ptr = null_mut::<c_void>();
            let mut ids = [13u32, 14];
            assert_eq!(
                PSCreateDelayedMultiplexPropertyStore(
                    32,
                    f.cast(),
                    ids.as_ptr(),
                    2,
                    iid.as_ptr(),
                    &mut ptr
                ),
                S_OK
            );
            ids.fill(0);
            assert!(ComObj::inner(f).calls.lock().unwrap().is_empty());
            assert_eq!(get_number(ptr, 1, &mut raw), S_OK);
            assert_eq!(raw[8], 7);
            assert_eq!(get_number(ptr, 1, &mut raw), S_OK);
            assert_eq!(*ComObj::inner(f).calls.lock().unwrap(), [(32, 13)]);
            assert_eq!(get_number(ptr, 2, &mut raw), S_OK);
            assert_eq!(raw[8], 8);
            assert_eq!(
                *ComObj::inner(f).calls.lock().unwrap(),
                [(32, 13), (32, 14)]
            );
            com_call_release(ptr);
            for (flags, expected) in [(0, E_FAIL), (GPS_BESTEFFORT, S_OK)] {
                ComObj::inner(f).calls.lock().unwrap().clear();
                assert_eq!(
                    PSCreateDelayedMultiplexPropertyStore(
                        flags,
                        f.cast(),
                        [10u32, 11, 12, 14].as_ptr(),
                        4,
                        iid.as_ptr(),
                        &mut ptr
                    ),
                    S_OK
                );
                assert_eq!(get_number(ptr, 2, &mut raw), expected);
                assert_eq!(raw[8], if expected == S_OK { 8 } else { 0 });
                assert_eq!(
                    ComObj::inner(f).calls.lock().unwrap().len(),
                    if expected == S_OK { 4 } else { 3 }
                );
                com_call_release(ptr);
            }
            assert_eq!(com_release(f), 0);
            crate::misc::ole32::CoUninitialize();
        }
    }
}
