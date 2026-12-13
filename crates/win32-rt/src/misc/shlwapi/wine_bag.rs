// SHLWAPI.515. Wine 12.0-rc2 dlls/shlwapi/shlwapi.spec and include/shlwapi.h
// (Copyright 2000 Juergen Schmied) supply the ABI and flags. The Wine
// implementation is a stub. Folder selection and default lookup follow
// Microsoft's SHGetViewStatePropertyBag documentation. IPropertyBag ABI from
// include/oaidl.idl, Copyright 2002 Ove Kaaven.
// SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable_once, write_null_out,
    ComObj, ComPtr, Guid,
};
use crate::misc::{ole32::CoTaskMemFree, propsys::PSCreateMemoryPropertyStore, shell32};
use crate::types::{E_FAIL, E_INVALIDARG, E_POINTER, HRESULT, LPCWSTR};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const IID_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const PERUSER: u32 = 1;
const ALLUSERS: u32 = 2;
const PERFOLDER: u32 = 4;
const ALLFOLDERS: u32 = 8;
const INHERIT: u32 = 16;
const ROAM: u32 = 32;
const NOAUTODEFAULTS: u32 = 0x8000_0000;
const USER: u32 = PERUSER | ALLUSERS;
const SCOPE: u32 = PERFOLDER | ALLFOLDERS | INHERIT;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

#[derive(Clone, Hash, PartialEq, Eq)]
enum Location {
    All,
    File(Vec<u16>),
    Namespace(Vec<u8>),
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    name: Vec<u16>,
    flags: u32,
    location: Location,
}

// The runtime has a process-local Windows profile. Keep view state across
// releases, including named default bags. The roaming profile is a separate
// scope here. No state is synchronized to other machines.
struct SavedBag {
    bag: ComPtr,
    populated: AtomicBool,
}

type Bags = HashMap<Key, Arc<SavedBag>>;
fn profile() -> &'static Mutex<Bags> {
    static PROFILE: OnceLock<Mutex<Bags>> = OnceLock::new();
    PROFILE.get_or_init(|| Mutex::new(HashMap::new()))
}

impl SavedBag {
    unsafe fn new() -> Result<Arc<Self>, HRESULT> {
        let mut raw = null_mut();
        let hr = PSCreateMemoryPropertyStore(IID_BAG.to_bytes().as_ptr(), &mut raw);
        if hr < 0 {
            return Err(hr);
        }
        let bag = ComPtr::from_raw(raw).ok_or(E_FAIL)?;
        Ok(Arc::new(Self {
            bag,
            populated: AtomicBool::new(false),
        }))
    }
}

struct View {
    target: Key,
    defaults: bool,
    // Keep the item boundaries for virtual ancestors, including desktop.
    items: Vec<u8>,
}

type ViewPtr = *mut ComObj<View>;

impl View {
    unsafe fn new(pidl: *const u8, name: LPCWSTR, flags: u32) -> Result<Self, HRESULT> {
        let scope = flags & SCOPE;
        if flags & !(USER | SCOPE | ROAM | NOAUTODEFAULTS) != 0
            || !matches!(flags & USER, PERUSER | ALLUSERS)
            || !matches!(scope, PERFOLDER | ALLFOLDERS | INHERIT)
            || scope == ALLFOLDERS && (!pidl.is_null() || flags & ROAM != 0)
        {
            return Err(E_INVALIDARG);
        }
        let name = if name.is_null() {
            Vec::new()
        } else {
            let bytes = crate::ntdll::nul_terminated::<2>(name as usize, 2 * 0x10000)
                .ok_or(E_INVALIDARG)?;
            bytes
                .chunks_exact(2)
                .map(|p| crate::strings::wupper(u16::from_le_bytes([p[0], p[1]])))
                .collect()
        };
        let mut items = Vec::new();
        let location = if scope == ALLFOLDERS {
            Location::All
        } else if pidl.is_null() {
            // A null folder PIDL denotes the desktop.
            Location::Namespace(Vec::new())
        } else {
            let size = shell32::ILGetSize(pidl) as usize;
            if size < 2 {
                return Err(E_INVALIDARG);
            }
            items.extend_from_slice(std::slice::from_raw_parts(pidl, size - 2));
            // Metadata can change while the filesystem identity is stable.
            // Use the normalized parsing path when available and the opaque
            // sequence of SHITEMID records for other shell namespaces.
            let mut p = null_mut();
            let hr = shell32::SHGetNameFromIDList(pidl, SIGDN_FILESYSPATH, &mut p);
            if hr >= 0 && !p.is_null() {
                let mut path = crate::strings::wide_vec_unaligned(p);
                CoTaskMemFree(p.cast());
                for unit in &mut path {
                    *unit = crate::strings::wupper(*unit);
                }
                while path.last() == Some(&92) {
                    path.pop();
                }
                Location::File(path)
            } else if hr == E_INVALIDARG {
                Location::Namespace(items.clone())
            } else {
                return Err(if hr < 0 { hr } else { E_FAIL });
            }
        };
        let target = Key {
            name,
            flags: flags & !NOAUTODEFAULTS,
            location,
        };
        Ok(Self {
            target,
            defaults: scope == PERFOLDER && flags & NOAUTODEFAULTS == 0,
            items,
        })
    }

    // A match must stop at a complete folder name or a complete item.
    // Comparing the existing ancestor keys avoids O(depth²) prefix copies.
    fn ancestor(&self, parent: &Location) -> Option<(bool, usize)> {
        match (parent, &self.target.location) {
            (Location::File(base), Location::File(path))
                if path.starts_with(base) && path.get(base.len()) == Some(&92) =>
            {
                Some((true, base.len()))
            }
            (Location::Namespace(base), _)
                if base.len() < self.items.len() && self.items.starts_with(base) =>
            {
                Some((false, base.len()))
            }
            _ => None,
        }
    }

    fn lookup(&self) -> Option<Arc<SavedBag>> {
        let bags = profile().lock().unwrap_or_else(|e| e.into_inner());
        let exact = |key: &Key| {
            bags.get(key)
                .filter(|v| v.populated.load(Ordering::Acquire))
                .cloned()
        };
        let direct = exact(&self.target);
        if direct.is_some() || !self.defaults {
            return direct;
        }
        let inherited = (self.target.flags & (USER | ROAM)) | INHERIT;
        if let Some((_, found)) = bags
            .iter()
            .filter_map(|(key, stored)| {
                if key.name != self.target.name
                    || key.flags != inherited
                    || !stored.populated.load(Ordering::Acquire)
                {
                    return None;
                }
                self.ancestor(&key.location).map(|order| (order, stored))
            })
            .max_by_key(|(order, _)| *order)
        {
            return Some(Arc::clone(found));
        }
        let mut fallback = Key {
            name: self.target.name.clone(),
            location: Location::All,
            flags: PERUSER | ALLFOLDERS,
        };
        if self.target.flags & PERUSER != 0 {
            if let Some(defaults) = exact(&fallback) {
                return Some(defaults);
            }
        }
        fallback.flags = ALLUSERS | ALLFOLDERS;
        exact(&fallback)
    }

    unsafe fn destination(&self) -> Result<Arc<SavedBag>, HRESULT> {
        if let Some(stored) = profile()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.target)
        {
            return Ok(Arc::clone(stored));
        }
        let created = SavedBag::new()?;
        let mut bags = profile().lock().unwrap_or_else(|e| e.into_inner());
        let bag = bags
            .entry(self.target.clone())
            .or_insert_with(|| Arc::clone(&created));
        Ok(Arc::clone(bag))
    }
}

unsafe extern "win64" fn query(this: ViewPtr, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, out, &[IID_BAG])
}

unsafe extern "win64" fn read(
    this: ViewPtr,
    name: LPCWSTR,
    variant: *mut u8,
    errors: *mut c_void,
) -> HRESULT {
    if name.is_null() || variant.is_null() {
        return E_POINTER;
    }
    let store = match ComObj::inner(this).lookup() {
        Some(store) => store,
        None => match SavedBag::new() {
            Ok(empty) => empty, // Let IPropertyBag::Read report missing values to IErrorLog.
            Err(hr) => return hr,
        },
    };
    com_call_slot(
        store.bag.as_ptr(),
        3,
        name as u64,
        variant as u64,
        errors as u64,
    )
}

unsafe extern "win64" fn write(this: ViewPtr, name: LPCWSTR, variant: *const u8) -> HRESULT {
    if name.is_null() || variant.is_null() {
        return E_POINTER;
    }
    let view = ComObj::inner(this);
    // Never write into a fallback bag. A failed first write must not hide
    // inherited state. Object serialization may re-enter this same view.
    let store = match view.destination() {
        Ok(store) => store,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(store.bag.as_ptr(), 4, name as u64, variant as u64, 0);
    if hr >= 0 {
        store.populated.store(true, Ordering::Release);
    } else {
        let mut bags = profile().lock().unwrap_or_else(|e| e.into_inner());
        if Arc::strong_count(&store) == 2 && !store.populated.load(Ordering::Acquire) {
            bags.remove(&view.target);
        }
    }
    hr
}

pub unsafe extern "win64" fn SHGetViewStatePropertyBag(
    pidl: *const u8,
    name: LPCWSTR,
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let view = match View::new(pidl, name, flags) {
        Ok(view) => view,
        Err(hr) => return hr,
    };
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<View> as *const () as usize,
            com_release::<View> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
        ]
    });
    let obj = ComObj::new(vt, view);
    let hr = query(obj, riid.cast(), out);
    com_release(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::{E_NOINTERFACE, S_OK};
    use std::ptr::null;

    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let target: Vec<_> = self.0.encode_utf16().map(crate::strings::wupper).collect();
            let removed = {
                let mut state = profile().lock().unwrap_or_else(|e| e.into_inner());
                let keys: Vec<_> = state.keys().filter(|k| k.name == target).cloned().collect();
                keys.into_iter()
                    .filter_map(|key| state.remove(&key))
                    .collect::<Vec<_>>()
            };
            drop(removed);
        }
    }

    unsafe fn open(pidl: *const u8, name: &str, flags: u32) -> ComPtr {
        let mut odd = [0u8; 9];
        let output = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
        let abi: unsafe extern "win64" fn(
            *const u8,
            LPCWSTR,
            u32,
            *const u8,
            *mut *mut c_void,
        ) -> HRESULT = SHGetViewStatePropertyBag;
        assert_eq!(
            abi(
                pidl,
                to_wide_z(name).as_ptr(),
                flags,
                IID_BAG.to_bytes().as_ptr(),
                output
            ),
            S_OK
        );
        ComPtr::from_raw(output.read_unaligned()).unwrap()
    }

    unsafe fn put(bag: &ComPtr, number: i32) {
        let variant = [3u64, number as u32 as u64, 0];
        assert_eq!(
            com_call_slot(
                bag.as_ptr(),
                4,
                to_wide_z("Mode").as_ptr() as u64,
                variant.as_ptr() as u64,
                0
            ),
            S_OK
        );
    }

    unsafe fn get(bag: &ComPtr) -> Option<i32> {
        let mut value = 0i32;
        let hr = super::super::wine_com::SHPropertyBag_ReadLONG(
            bag.as_ptr(),
            to_wide_z("mode").as_ptr(),
            &mut value,
        );
        (hr == S_OK).then_some(value)
    }

    #[test]
    fn profile_views_prefer_the_nearest_inherited_bag_and_keep_writes_local() {
        unsafe {
            let name = "shlwapi-view-test-4f7b219a";
            let _cleanup = Cleanup(name.to_string());
            // Packed opaque SHITEMIDs are valid even for virtual namespaces.
            let items = [0xff, 4, 0, 0xfe, 1, 4, 0, 0xfe, 2, 4, 0, 0xfe, 3, 0, 0];
            let child = items.as_ptr().add(1);
            let parent = [4, 0, 0xfe, 1, 4, 0, 0xfe, 2, 0, 0];
            let top = [4, 0, 0xfe, 1, 0, 0];
            let folder = open(child, name, PERUSER | PERFOLDER);
            let local = open(child, name, PERUSER | PERFOLDER | NOAUTODEFAULTS);
            assert_eq!(get(&folder), None);
            put(&open(null(), name, ALLUSERS | ALLFOLDERS), 1);
            assert_eq!(get(&folder), Some(1));
            put(&open(null(), name, PERUSER | ALLFOLDERS), 2);
            assert_eq!(get(&folder), Some(2));
            put(&open(top.as_ptr(), name, PERUSER | INHERIT), 3);
            assert_eq!(get(&folder), Some(3));
            put(&open(parent.as_ptr(), name, PERUSER | INHERIT), 4);
            assert_eq!(get(&folder), Some(4));
            assert_eq!(get(&local), None);
            put(&folder, 5);
            assert_eq!(get(&local), Some(5));
            drop((folder, local));
            assert_eq!(
                get(&open(
                    child,
                    &name.to_ascii_uppercase(),
                    PERUSER | PERFOLDER
                )),
                Some(5)
            );
            assert_eq!(
                get(&open(parent.as_ptr(), name, PERUSER | INHERIT)),
                Some(4)
            );
            assert_eq!(get(&open(child, name, ALLUSERS | PERFOLDER)), Some(1));
            assert_eq!(
                get(&open(
                    child,
                    name,
                    PERUSER | PERFOLDER | ROAM | NOAUTODEFAULTS
                )),
                None
            );
            assert_eq!(
                get(&open(child, "different-bag-4f7b219a", PERUSER | PERFOLDER)),
                None
            );
        }
    }

    #[test]
    fn invalid_combinations_and_bad_pidls_fail_without_creating_bags() {
        unsafe {
            let iid = IID_BAG.to_bytes();
            let bad = [1u8, 0, 0, 0];
            for (pidl, flags) in [
                (null(), 0),
                (null(), USER | PERFOLDER),
                (null(), PERUSER | PERFOLDER | INHERIT),
                (null(), ALLUSERS | ALLFOLDERS | ROAM),
                (bad.as_ptr(), PERUSER | ALLFOLDERS),
                (bad.as_ptr(), PERUSER | PERFOLDER),
                (null(), PERUSER | PERFOLDER | 64),
            ] {
                let mut ptr = 1usize as *mut c_void;
                assert_eq!(
                    SHGetViewStatePropertyBag(pidl, null(), flags, iid.as_ptr(), &mut ptr),
                    E_INVALIDARG
                );
                assert!(ptr.is_null());
            }
            let mut ptr = null_mut();
            assert_eq!(
                SHGetViewStatePropertyBag(
                    null(),
                    null(),
                    PERUSER | ALLFOLDERS,
                    Guid::default().to_bytes().as_ptr(),
                    &mut ptr
                ),
                E_NOINTERFACE
            );
            assert!(ptr.is_null());
        }
    }
}
