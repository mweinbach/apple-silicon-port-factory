// Windows PSCreateAdapterFromPropertyStore and the direct-mode property set
// interfaces described by Wine 12.0-rc2 include/propidl.idl and
// dlls/ole32/stg_prop.c. Copyright 2002 Ove Kaaven, 2004 Francois Gouget,
// 2005 Juan Lang, 1999 Francis Beaudet, Sylvain St-Germain, Thuy Nguyen,
// 2005-2006 Mike McCormack.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, ComPtr};
use std::collections::HashSet;
use std::ptr::null_mut;
use std::sync::{atomic::AtomicBool, Weak};

mod section;
mod stats;

const STG_E_INVALIDFLAG: HRESULT = 0x8003_00ffu32 as i32;
const STG_E_FILEALREADYEXISTS: HRESULT = 0x8003_0050u32 as i32;
const STG_E_SHAREVIOLATION: HRESULT = 0x8003_0020u32 as i32;
const STG_E_REVERTED: HRESULT = 0x8003_0102u32 as i32;
const STGM_CREATE: u32 = 0x1000;
const PROPSETFLAG_ANSI: u32 = 2;
const PROPSETFLAG_UNBUFFERED: u32 = 4;
const PROPSETFLAG_CASE_SENSITIVE: u32 = 8;
const PID_LOCALE: u32 = 0x8000_0000;
const PID_CODEPAGE: u32 = 1;

fn ordinary(id: u32) -> bool {
    (2..PID_LOCALE).contains(&id)
}

// IPropertyStore only has (FMTID, PROPID) -> value. Names, empty sets and
// STATPROPSETSTG metadata are consequently scoped to this adapter and its
// views. Values themselves always come from the retained backing store.
struct Metadata {
    class: Guid,
    flags: u32,
    times: [[u8; 8]; 3],
    codepage: u16,
    locale: u32,
    names: Vec<(u32, String)>,
    opens: Vec<Weak<Access>>,
}
struct Section {
    fmtid: Guid,
    live: AtomicBool,
    data: Mutex<Metadata>,
}

struct Access {
    mode: u32,
}

impl Access {
    fn denies(&self, other: &Self) -> bool {
        match self.mode & 0x70 {
            0x10 => true,                // SHARE_EXCLUSIVE
            0x20 => other.mode & 3 != 0, // SHARE_DENY_WRITE
            0x30 => other.mode & 3 != 1, // SHARE_DENY_READ
            _ => false,
        }
    }
}

impl Section {
    unsafe fn new(fmtid: Guid, class: Guid, flags: u32) -> Self {
        let codepage = if flags & PROPSETFLAG_ANSI != 0 {
            crate::kernel32::string::GetACP() as u16
        } else {
            1200
        };
        Self {
            fmtid,
            live: AtomicBool::new(true),
            data: Mutex::new(Metadata {
                class,
                flags,
                times: [[0; 8]; 3],
                codepage,
                locale: crate::kernel32::string::GetUserDefaultLCID(),
                names: Vec::new(),
                opens: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Metadata> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn acquire(&self, mode: u32) -> Result<Arc<Access>, HRESULT> {
        let access = Arc::new(Access { mode });
        let mut data = self.lock();
        if !self.live.load(Ordering::Acquire) {
            return Err(STG_E_REVERTED);
        }
        data.opens.retain(|w| w.strong_count() != 0);
        if data
            .opens
            .iter()
            .filter_map(Weak::upgrade)
            .any(|old| old.denies(&access) || access.denies(&old))
        {
            return Err(STG_E_SHAREVIOLATION);
        }
        data.opens.push(Arc::downgrade(&access));
        Ok(access)
    }

    fn stat(&self) -> [u8; 64] {
        let data = self.lock();
        let mut stat = [0u8; 64];
        stat[..16].copy_from_slice(&self.fmtid.to_bytes());
        stat[16..32].copy_from_slice(&data.class.to_bytes());
        stat[32..36].copy_from_slice(&data.flags.to_le_bytes());
        for (slot, time) in stat[36..60].chunks_exact_mut(8).zip(&data.times) {
            slot.copy_from_slice(time);
        }
        stat[60..].copy_from_slice(&u32::MAX.to_le_bytes()); // PROPSETHDR_OSVERSION_UNKNOWN
        stat
    }
}

struct Model {
    source: ComPtr,
    sections: Mutex<Vec<Arc<Section>>>,
}

impl Model {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Arc<Section>>> {
        self.sections.lock().unwrap_or_else(|e| e.into_inner())
    }
    unsafe fn get(&self, key: &PropertyKey) -> Result<OwnedPropVariant, HRESULT> {
        let mut pv = OwnedPropVariant { raw: [0; 24] };
        let hr = com_call_slot(
            self.source.as_ptr(),
            5,
            key as *const _ as u64,
            pv.raw.as_mut_ptr() as u64,
            0,
        );
        if hr < 0 {
            Err(hr)
        } else {
            Ok(pv)
        }
    }

    unsafe fn set(&self, key: &PropertyKey, value: *const u8) -> HRESULT {
        com_call_slot(
            self.source.as_ptr(),
            6,
            key as *const _ as u64,
            value as u64,
            0,
        )
    }

    unsafe fn commit(&self) -> HRESULT {
        com_call_slot(self.source.as_ptr(), 7, 0, 0, 0)
    }

    // Some backends retain a PROPERTYKEY with VT_EMPTY on deletion. Such a
    // key must no longer make its property or format visible through Enum.
    unsafe fn keys(&self, fmt: Option<Guid>) -> Result<Vec<(PropertyKey, u16)>, HRESULT> {
        let mut n = 0u32;
        let hr = com_call_slot(self.source.as_ptr(), 3, (&raw mut n) as u64, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
        let mut keys = Vec::new();
        let mut seen = HashSet::new();
        for index in 0..n {
            let mut key = PropertyKey {
                fmtid: Guid::default(),
                pid: 0,
            };
            let hr = com_call_slot(
                self.source.as_ptr(),
                4,
                index as u64,
                (&raw mut key) as u64,
                0,
            );
            if hr < 0 {
                return Err(hr);
            }
            if !ordinary(key.pid) || fmt.is_some_and(|id| id != key.fmtid) || !seen.insert(key) {
                continue;
            }
            let value = self.get(&key)?;
            let vt = pv_vt(value.raw.as_ptr());
            if vt != VT_EMPTY {
                keys.push((key, vt));
            }
        }
        Ok(keys)
    }

    unsafe fn remember(&self, fmtid: Guid, class: Guid, flags: u32) -> Arc<Section> {
        let mut sections = self.lock();
        if let Some(found) = sections.iter().find(|section| section.fmtid == fmtid) {
            return Arc::clone(found);
        }
        let section = Arc::new(Section::new(fmtid, class, flags));
        sections.push(Arc::clone(&section));
        section
    }

    unsafe fn find(&self, fmtid: Guid) -> Result<Option<Arc<Section>>, HRESULT> {
        if let Some(found) = self.lock().iter().find(|section| section.fmtid == fmtid) {
            return Ok(Some(Arc::clone(found)));
        }
        if self.keys(Some(fmtid))?.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.remember(fmtid, Guid::default(), 0)))
    }

    unsafe fn remove(&self, section: &Arc<Section>) -> HRESULT {
        let keys = match self.keys(Some(section.fmtid)) {
            Err(hr) => return hr,
            Ok(keys) => keys,
        };
        for (key, _) in keys {
            let hr = self.set(&key, [0u8; 24].as_ptr());
            if hr < 0 {
                return hr;
            }
        }
        section.live.store(false, Ordering::Release);
        self.lock().retain(|s| !Arc::ptr_eq(s, section));
        S_OK
    }
}

#[repr(C)]
struct Adapter {
    sets: *const usize,
    caps: *const usize,
    provider: *const usize,
    model: Arc<Model>,
}
type AdapterPtr = *mut ComObj<Adapter>;

unsafe extern "win64" fn query(
    this: AdapterPtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IPropertyStore {
        this.cast()
    } else if iid == structured::IID_SETS {
        std::ptr::addr_of_mut!((*this).inner.sets).cast()
    } else if iid == IID_IPropertyStoreCapabilities {
        std::ptr::addr_of_mut!((*this).inner.caps).cast()
    } else if iid == multiplex::IID_PROVIDER {
        std::ptr::addr_of_mut!((*this).inner.provider).cast()
    } else {
        return E_NOINTERFACE;
    };
    com_add_ref(this);
    out.write_unaligned(ptr);
    S_OK
}

macro_rules! secondary {
    ($field:ident,$from:ident,$qi:ident,$add:ident,$release:ident) => {
        unsafe fn $from(p: *mut c_void) -> AdapterPtr {
            p.cast::<u8>()
                .sub(std::mem::offset_of!(ComObj<Adapter>, inner.$field))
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
secondary!(sets, from_sets, sets_qi, sets_add, sets_release);
secondary!(caps, from_caps, caps_qi, caps_add, caps_release);
secondary!(
    provider,
    from_provider,
    provider_qi,
    provider_add,
    provider_release
);

unsafe extern "win64" fn get_count(this: AdapterPtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    com_call_slot(
        ComObj::inner(this).model.source.as_ptr(),
        3,
        out as u64,
        0,
        0,
    )
}

unsafe extern "win64" fn get_at(this: AdapterPtr, index: u32, out: *mut PropertyKey) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    com_call_slot(
        ComObj::inner(this).model.source.as_ptr(),
        4,
        index as u64,
        out as u64,
        0,
    )
}

unsafe extern "win64" fn get_value(
    this: AdapterPtr,
    key: *const PropertyKey,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() || key.is_null() {
        return E_POINTER;
    }
    com_call_slot(
        ComObj::inner(this).model.source.as_ptr(),
        5,
        key as u64,
        out as u64,
        0,
    )
}

unsafe extern "win64" fn set_value(
    this: AdapterPtr,
    key: *const PropertyKey,
    pv: *const u8,
) -> HRESULT {
    if pv.is_null() || key.is_null() {
        return E_POINTER;
    }
    ComObj::inner(this).model.set(&key.read_unaligned(), pv)
}

unsafe extern "win64" fn commit(this: AdapterPtr) -> HRESULT {
    ComObj::inner(this).model.commit()
}

unsafe extern "win64" fn writable(this: *mut c_void, key: *const PropertyKey) -> HRESULT {
    if key.is_null() {
        return E_POINTER;
    }
    let model = &ComObj::inner(from_caps(this)).model;
    match model
        .source
        .query_interface(&IID_IPropertyStoreCapabilities)
    {
        Ok(caps) => com_call_slot(caps.as_ptr(), 3, key as u64, 0, 0),
        Err(E_NOINTERFACE) => S_OK, // Lack of capabilities defaults to writable.
        Err(hr) => hr,
    }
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
    let model = &ComObj::inner(from_provider(this)).model;
    match model.source.query_interface(&multiplex::IID_PROVIDER) {
        Ok(provider) => com_call_slot(provider.as_ptr(), 3, object as u64, riid as u64, out as u64),
        Err(hr) => hr,
    }
}

fn valid_mode(mode: u32, create: bool) -> bool {
    let allowed = 0x73 | if create { STGM_CREATE } else { 0 };
    mode & !allowed == 0 && mode & 3 != 3 && mode & 0x70 <= 0x40
}

unsafe extern "win64" fn create_set(
    this: *mut c_void,
    fmt: *const Guid,
    class: *const Guid,
    flags: u32,
    mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() {
        return E_POINTER;
    }
    let Some(fmt) = read_guid(fmt) else {
        return E_INVALIDARG;
    };
    // Transactions require a nonsimple storage. An IPropertyStore holds
    // values and cannot provide compound-file storage or nested transactions.
    if flags & !(PROPSETFLAG_ANSI | PROPSETFLAG_UNBUFFERED | PROPSETFLAG_CASE_SENSITIVE) != 0
        || !valid_mode(mode, true)
    {
        return STG_E_INVALIDFLAG;
    }
    let model = &ComObj::inner(from_sets(this)).model;
    match model.find(fmt) {
        Ok(Some(section)) => {
            if mode & STGM_CREATE == 0 {
                return STG_E_FILEALREADYEXISTS;
            }
            let hr = model.remove(&section);
            if hr < 0 {
                return hr;
            }
        }
        Ok(None) => (),
        Err(hr) => return hr,
    }
    let section = model.remember(fmt, read_guid(class).unwrap_or_default(), flags);
    section::open(model, section, mode, out)
}

unsafe extern "win64" fn open_set(
    this: *mut c_void,
    fmt: *const Guid,
    mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() {
        return E_POINTER;
    }
    let Some(fmt) = read_guid(fmt) else {
        return E_INVALIDARG;
    };
    if !valid_mode(mode, false) {
        return STG_E_INVALIDFLAG;
    }
    let model = &ComObj::inner(from_sets(this)).model;
    match model.find(fmt) {
        Ok(Some(section)) => section::open(model, section, mode, out),
        Ok(None) => structured::STG_E_FILENOTFOUND,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn delete_set(this: *mut c_void, fmt: *const Guid) -> HRESULT {
    let Some(fmt) = read_guid(fmt) else {
        return E_INVALIDARG;
    };
    let model = &ComObj::inner(from_sets(this)).model;
    match model.find(fmt) {
        Ok(Some(section)) => model.remove(&section),
        Ok(None) => structured::STG_E_FILENOTFOUND,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn enum_sets(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if out.is_null() {
        return E_POINTER;
    }
    let model = &ComObj::inner(from_sets(this)).model;
    let keys = match model.keys(None) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut seen = HashSet::new();
    let mut stats = Vec::new();
    for (key, _) in keys {
        if seen.insert(key.fmtid) {
            stats.push(model.remember(key.fmtid, Guid::default(), 0).stat());
        }
    }
    for section in model.lock().iter() {
        if seen.insert(section.fmtid) {
            stats.push(section.stat());
        }
    }
    stats::Entries::Sets(stats).create(out)
}

pub unsafe extern "win64" fn PSCreateAdapterFromPropertyStore(
    source: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let Some(source) = ComPtr::retain(source) else {
        return E_POINTER;
    };
    static MAIN: OnceLock<[usize; 8]> = OnceLock::new();
    static SETS: OnceLock<[usize; 7]> = OnceLock::new();
    static CAPS: OnceLock<[usize; 4]> = OnceLock::new();
    static PROVIDER: OnceLock<[usize; 4]> = OnceLock::new();
    let main = register_vtable_once(&MAIN, || {
        [
            query as *const () as usize,
            com_add_ref::<Adapter> as *const () as usize,
            com_release::<Adapter> as *const () as usize,
            get_count as *const () as usize,
            get_at as *const () as usize,
            get_value as *const () as usize,
            set_value as *const () as usize,
            commit as *const () as usize,
        ]
    });
    let sets = register_vtable_once(&SETS, || {
        [
            sets_qi as *const () as usize,
            sets_add as *const () as usize,
            sets_release as *const () as usize,
            create_set as *const () as usize,
            open_set as *const () as usize,
            delete_set as *const () as usize,
            enum_sets as *const () as usize,
        ]
    });
    let caps = register_vtable_once(&CAPS, || {
        [
            caps_qi as *const () as usize,
            caps_add as *const () as usize,
            caps_release as *const () as usize,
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
    let model = Arc::new(Model {
        source,
        sections: Mutex::new(Vec::new()),
    });
    let obj = ComObj::new(
        main,
        Adapter {
            sets,
            caps,
            provider,
            model,
        },
    );
    let hr = query(obj, riid.cast(), out);
    com_release(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::{SHPropStgCreate, SHPropStgReadMultiple, SHPropStgWriteMultiple};
    use std::ptr::null;

    unsafe fn pair() -> (ComPtr, ComPtr) {
        let mut p = null_mut();
        assert_eq!(
            create_memory_property_store(&IID_IPropertyStore, &mut p),
            S_OK
        );
        let store = ComPtr::from_raw(p).unwrap();
        let iid = structured::IID_SETS.to_bytes();
        assert_eq!(
            PSCreateAdapterFromPropertyStore(store.as_ptr(), iid.as_ptr(), &mut p),
            S_OK
        );
        (store, ComPtr::from_raw(p).unwrap())
    }

    unsafe fn value(store: &ComPtr, key: &PropertyKey) -> (u16, u32) {
        let mut pv = [0u64; 3];
        assert_eq!(
            com_call_slot(
                store.as_ptr(),
                5,
                key as *const _ as u64,
                pv.as_mut_ptr() as u64,
                0
            ),
            S_OK
        );
        (pv[0] as u16, pv[1] as u32)
    }

    #[test]
    fn wrapping_identity_and_adapter_share_one_controlling_unknown() {
        unsafe {
            let (store, sets) = pair();
            let mut p = null_mut::<c_void>();
            let iid = IID_IPropertyStore.to_bytes();
            assert_eq!(
                PSCreatePropertyStoreFromObject(store.as_ptr(), 2, iid.as_ptr(), &mut p),
                S_OK
            );
            let direct = ComPtr::from_raw(p).unwrap();
            assert_eq!(direct.as_ptr(), store.as_ptr());
            let unknown = IID_IUnknown.to_bytes();
            assert_eq!(
                PSCreatePropertyStoreFromObject(store.as_ptr(), 2, unknown.as_ptr(), &mut p),
                S_OK
            );
            let wrapper = ComPtr::from_raw(p).unwrap();
            assert_ne!(wrapper.as_ptr(), store.as_ptr());
            let adapted = sets.query_interface(&IID_IPropertyStore).unwrap();
            for id in [
                IID_IUnknown,
                IID_IPropertyStoreCapabilities,
                multiplex::IID_PROVIDER,
            ] {
                let obj = sets.query_interface(&id).unwrap();
                let controlling = obj.query_interface(&IID_IUnknown).unwrap();
                assert_eq!(controlling.as_ptr(), adapted.as_ptr());
            }
            assert_eq!(
                PSCreateAdapterFromPropertyStore(
                    store.as_ptr(),
                    IID_IPropertyDescription.to_bytes().as_ptr(),
                    &mut p
                ),
                E_NOINTERFACE
            );
            assert!(p.is_null());
            drop(store);
            drop(direct);
            drop(wrapper);
            let mut n = 10u32;
            assert_eq!(
                com_call_slot(adapted.as_ptr(), 3, (&raw mut n) as u64, 0, 0),
                S_OK
            );
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn shell_summary_converts_ansi_title_without_mutating_or_losing_user_input() {
        unsafe {
            let (_store, sets) = pair();
            let mut storage = null_mut();
            let mut cp = 0u32;
            assert_eq!(
                SHPropStgCreate(
                    sets.as_ptr(),
                    FMTID_SUMMARY_INFO.to_bytes().as_ptr(),
                    null(),
                    PROPSETFLAG_ANSI,
                    0x12,
                    4,
                    &mut storage,
                    &mut cp
                ),
                S_OK
            );
            let owner = ComPtr::from_raw(storage).unwrap();
            let storage = owner.as_ptr();
            let page_spec = [1u64, 1];
            let page_value = [VT_I2 as u64, 1252, 0];
            assert_eq!(
                crate::com::com_call_slot_raw(
                    storage,
                    4,
                    &[1, page_spec.as_ptr() as u64, page_value.as_ptr() as u64, 2]
                ),
                Some(0)
            );
            let mut spec = [0u8; 17];
            let ps = spec.as_mut_ptr().add(1);
            ps.cast::<u32>().write_unaligned(1);
            ps.add(8).cast::<u32>().write_unaligned(2); // PIDSI_TITLE
            let title = strings::to_wide_z("Café €");
            let mut odd = [0u8; 25];
            let p = odd.as_mut_ptr().add(1);
            pv_set_vt(p, VT_LPWSTR);
            p.add(8).cast::<LPCWSTR>().write_unaligned(title.as_ptr());
            cp = 0;
            assert_eq!(SHPropStgWriteMultiple(storage, &mut cp, 1, ps, p, 2), S_OK);
            assert_eq!(cp, 1252);
            assert_eq!(pv_vt(p), VT_LPWSTR);
            assert_eq!(p.add(8).cast::<LPCWSTR>().read_unaligned(), title.as_ptr());
            let mut dst = [0u8; 25];
            let output = dst.as_mut_ptr().add(1);
            assert_eq!(com_call_slot(storage, 3, 1, ps as u64, output as u64), S_OK);
            assert_eq!(pv_vt(output), VT_LPSTR);
            let raw = output.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(std::slice::from_raw_parts(raw, 7), b"Caf\xe9 \x80\0");
            assert_eq!(PropVariantClear(output), S_OK);
            let unsupported = strings::to_wide_z("漢");
            p.add(8)
                .cast::<LPCWSTR>()
                .write_unaligned(unsupported.as_ptr());
            assert_eq!(
                SHPropStgWriteMultiple(storage, &mut cp, 1, ps, p, 2),
                0x80070459u32 as HRESULT
            );
            assert_eq!(SHPropStgReadMultiple(storage, 0, 1, ps, output), S_OK);
            drop(owner);
            assert_eq!(pv_vt(output), VT_LPWSTR);
            assert_eq!(
                strings::from_wide(output.add(8).cast::<LPCWSTR>().read_unaligned()),
                "Café €"
            );
            assert_eq!(PropVariantClear(output), S_OK);
        }
    }

    #[test]
    fn named_set_is_visible_through_shell_and_preserves_dictionary_across_open() {
        unsafe {
            let (store, sets) = pair();
            let fmt = FMTID_STORAGE.to_bytes();
            let mut odd = [0u8; 9];
            let out = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut cp = 0u32;
            assert_eq!(
                SHPropStgCreate(
                    sets.as_ptr(),
                    fmt.as_ptr(),
                    null(),
                    0,
                    0x12,
                    3,
                    out,
                    &mut cp
                ),
                structured::STG_E_FILENOTFOUND
            );
            assert_eq!(
                SHPropStgCreate(
                    sets.as_ptr(),
                    fmt.as_ptr(),
                    null(),
                    0,
                    0x12,
                    4,
                    out,
                    &mut cp
                ),
                S_OK
            );
            assert_eq!(cp, 1200);
            let obj = ComPtr::from_raw(out.read_unaligned()).unwrap();
            assert_eq!(
                SHPropStgCreate(
                    sets.as_ptr(),
                    fmt.as_ptr(),
                    null(),
                    0,
                    0x10,
                    3,
                    out,
                    &mut cp
                ),
                STG_E_SHAREVIOLATION
            );
            assert!(out.read_unaligned().is_null());
            let title = strings::to_wide_z("Title");
            let mut spec = [0u8; 17];
            let ps = spec.as_mut_ptr().add(1);
            ps.add(8)
                .cast::<*const u16>()
                .write_unaligned(title.as_ptr());
            let mut bytes = [0u8; 25];
            let pv = bytes.as_mut_ptr().add(1);
            assert_eq!(InitPropVariantFromUInt32(0x1234, pv), S_OK);
            assert_eq!(
                SHPropStgWriteMultiple(obj.as_ptr(), &mut cp, 1, ps, pv, 42),
                S_OK
            );
            let key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 42,
            };
            assert_eq!(value(&store, &key), (VT_UI4, 0x1234));
            let mut iter = null_mut::<c_void>();
            assert_eq!(
                com_call_slot(obj.as_ptr(), 11, (&raw mut iter) as u64, 0, 0),
                S_OK
            );
            let cursor = ComPtr::from_raw(iter).unwrap();
            let mut record = [0u8; 17];
            let stat = record.as_mut_ptr().add(1);
            assert_eq!(com_call_slot(cursor.as_ptr(), 3, 1, stat as u64, 0), S_OK);
            let name = stat.cast::<*mut u16>().read_unaligned();
            assert_eq!(strings::from_wide(name), "Title");
            CoTaskMemFree(name.cast());
            assert_eq!(stat.add(8).cast::<u32>().read_unaligned(), 42);
            assert_eq!(stat.add(12).cast::<u16>().read_unaligned(), VT_UI4);
            assert_eq!(
                com_call_slot(cursor.as_ptr(), 3, 1, stat as u64, 0),
                S_FALSE
            );
            drop(obj);
            assert_eq!(
                SHPropStgCreate(
                    sets.as_ptr(),
                    fmt.as_ptr(),
                    null(),
                    0,
                    0x10,
                    3,
                    out,
                    &mut cp
                ),
                S_OK
            );
            let readonly = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let alternate = strings::to_wide_z("tITLE");
            ps.add(8)
                .cast::<*const u16>()
                .write_unaligned(alternate.as_ptr());
            assert_eq!(
                SHPropStgReadMultiple(readonly.as_ptr(), cp, 1, ps, pv),
                S_OK
            );
            assert_eq!(pv_vt(pv), VT_UI4);
            assert_eq!(pv.add(8).cast::<u32>().read_unaligned(), 0x1234);
            assert_eq!(
                SHPropStgWriteMultiple(readonly.as_ptr(), &mut cp, 1, ps, pv, 2),
                STG_E_ACCESSDENIED
            );
            assert_eq!(
                com_call_slot(sets.as_ptr(), 5, fmt.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(readonly.as_ptr(), 3, 1, ps as u64, pv as u64),
                STG_E_REVERTED
            );
            assert_eq!(value(&store, &key), (VT_EMPTY, 0));
            assert_eq!(
                com_call_slot(sets.as_ptr(), 5, fmt.as_ptr() as u64, 0, 0),
                structured::STG_E_FILENOTFOUND
            );
        }
    }

    #[test]
    fn round_trip_stages_changes_until_commit_and_honors_mode() {
        unsafe {
            let (source, sets) = pair();
            let key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 17,
            };
            let iid = IID_IPropertyStore.to_bytes();
            let mut pv = [0u64; 3];
            let mut p = null_mut();
            assert_eq!(
                PSCreatePropertyStoreFromPropertySetStorage(sets.as_ptr(), 0, iid.as_ptr(), &mut p),
                S_OK
            );
            let cached = ComPtr::from_raw(p).unwrap();
            let put = |obj: &ComPtr, pv: &[u64; 3]| {
                com_call_slot(
                    obj.as_ptr(),
                    6,
                    (&raw const key) as u64,
                    pv.as_ptr() as u64,
                    0,
                )
            };
            assert_eq!(InitPropVariantFromUInt32(941, pv.as_mut_ptr().cast()), S_OK);
            assert_eq!(put(&cached, &pv), S_OK);
            pv[1] = 0;
            assert_eq!(value(&source, &key), (VT_EMPTY, 0));
            assert_eq!(value(&cached, &key), (VT_UI4, 941));
            assert_eq!(com_call_slot(cached.as_ptr(), 7, 0, 0, 0), S_OK);
            assert_eq!(value(&source, &key), (VT_UI4, 941));
            let mut n = 0u32;
            assert_eq!(
                com_call_slot(cached.as_ptr(), 3, (&raw mut n) as u64, 0, 0),
                S_OK
            );
            assert_eq!(n, 1);
            let mut bytes = [0u8; 21];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(com_call_slot(cached.as_ptr(), 4, 0, out as u64, 0), S_OK);
            assert_eq!(read_pkey(out), Some(key));
            assert_eq!(
                com_call_slot(cached.as_ptr(), 4, 1, out as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                PSCreatePropertyStoreFromPropertySetStorage(sets.as_ptr(), 2, iid.as_ptr(), &mut p),
                S_OK
            );
            let limited = ComPtr::from_raw(p).unwrap();
            assert_eq!(put(&limited, &pv), STG_E_ACCESSDENIED);
            assert_eq!(
                com_call_slot(limited.as_ptr(), 7, 0, 0, 0),
                STG_E_ACCESSDENIED
            );
            assert_eq!(value(&limited, &key), (VT_UI4, 941));
            assert_eq!(put(&cached, &[0; 3]), S_OK);
            assert_eq!(
                com_call_slot(cached.as_ptr(), 3, (&raw mut n) as u64, 0, 0),
                S_OK
            );
            assert_eq!(n, 0);
            assert_eq!(value(&source, &key), (VT_UI4, 941));
            assert_eq!(com_call_slot(cached.as_ptr(), 7, 0, 0, 0), S_OK);
            assert_eq!(value(&source, &key), (VT_EMPTY, 0));
        }
    }
}
