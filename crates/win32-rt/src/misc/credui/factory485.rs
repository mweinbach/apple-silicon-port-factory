//! TH2 AMD64 credui.dll 10.0.10586.0, SHA-256
//! 633aa044bcc711a99a5a17e90241e6a4f1eaac9cdf42d5de96a95ccfac085730.
//! DllGetClassObject b030 and CreateInstance cc70 allocate independent
//! objects. Both and LockServer e0a0 feed DllCanUnloadNow b010. The COM
//! constructor leaves the array empty. Init/Add are private UI methods,
//! not IEnumString slots. No user data belongs to this activation path.

use crate::com::{
    guid, private::PrivateComTable, register_vtable_once, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::oleaut32::marshal::check;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

const CLASS: Guid = guid("82bd0e67-9fea-4748-8672-d5efe5b779b0");
const STRINGS: Guid = guid("00000101-0000-0000-c000-000000000046");
const CLASS_E_NOAGGREGATION: HRESULT = 0x80040110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x80040111u32 as i32;
type Object = *mut c_void;

struct ModuleRef;
static OBJECTS: AtomicU32 = AtomicU32::new(0);
static LOCKS: AtomicU32 = AtomicU32::new(0);
static FACTORIES: LazyLock<PrivateComTable<ModuleRef>> =
    LazyLock::new(|| PrivateComTable::new(1024));
static ARRAYS: LazyLock<PrivateComTable<ModuleRef>> = LazyLock::new(|| PrivateComTable::new(4096));

impl Drop for ModuleRef {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(super) fn can_unload() -> HRESULT {
    if OBJECTS.load(Ordering::SeqCst) == 0 && LOCKS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

fn writable<T>(out: *mut T) -> bool {
    let len = size_of::<T>();
    check(out.cast(), len, true).is_ok()
        && !FACTORIES.overlaps_any(out as usize, len)
        && !ARRAYS.overlaps_any(out as usize, len)
}

fn table<const FACTORY: bool>() -> &'static PrivateComTable<ModuleRef> {
    if FACTORY {
        &FACTORIES
    } else {
        &ARRAYS
    }
}

fn interface<const FACTORY: bool>() -> Guid {
    if FACTORY {
        IID_IClassFactory
    } else {
        STRINGS
    }
}

unsafe extern "win64" fn qi<const FACTORY: bool>(
    this: Object,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    table::<FACTORY>().query_interface(this, iid, out, &[interface::<FACTORY>()], writable)
}

unsafe extern "win64" fn retain<const FACTORY: bool>(this: Object) -> u32 {
    table::<FACTORY>().add_ref(this)
}

unsafe extern "win64" fn release<const FACTORY: bool>(this: Object) -> u32 {
    table::<FACTORY>().release(this).0
}

unsafe fn allocate<const FACTORY: bool>(iid: *const Guid, out: *mut Object) -> HRESULT {
    if check(iid.cast(), size_of::<Guid>(), false).is_err() {
        return E_POINTER;
    }
    let iid = iid.read_unaligned();
    if iid != IID_IUnknown && iid != interface::<FACTORY>() {
        return E_NOINTERFACE;
    }
    static FACTORY_VT: OnceLock<[usize; 5]> = OnceLock::new();
    static ARRAY_VT: OnceLock<[usize; 7]> = OnceLock::new();
    let vt = if FACTORY {
        register_vtable_once(&FACTORY_VT, || {
            [
                qi::<true> as *const () as usize,
                retain::<true> as *const () as usize,
                release::<true> as *const () as usize,
                create as *const () as usize,
                lock_server as *const () as usize,
            ]
        })
    } else {
        register_vtable_once(&ARRAY_VT, || {
            [
                qi::<false> as *const () as usize,
                retain::<false> as *const () as usize,
                release::<false> as *const () as usize,
                next as *const () as usize,
                skip as *const () as usize,
                reset as *const () as usize,
                clone_array as *const () as usize,
            ]
        })
    };
    OBJECTS.fetch_add(1, Ordering::SeqCst);
    match table::<FACTORY>().alloc(vt, Arc::new(ModuleRef)) {
        Ok(obj) => {
            out.write_unaligned(obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn clear(out: *mut Object) -> Result<(), HRESULT> {
    if out.is_null() {
        return Err(E_INVALIDARG);
    }
    if !writable(out) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

pub unsafe extern "win64" fn DllGetClassObject(
    cls: *const Guid,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if check(cls.cast(), size_of::<Guid>(), false).is_err() {
        return E_POINTER;
    }
    if cls.read_unaligned() != CLASS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    allocate::<true>(iid, out)
}

unsafe extern "win64" fn create(
    this: Object,
    outer: Object,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    let Some(_factory) = FACTORIES.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = clear(out) {
        return hr;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    allocate::<false>(iid, out)
}

unsafe extern "win64" fn lock_server(this: Object, lock: BOOL) -> HRESULT {
    let Some(_factory) = FACTORIES.pin(this) else {
        return E_INVALIDARG;
    };
    // A mismatched unlock must never consume an object's module reference.
    match LOCKS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
        if lock != 0 {
            n.checked_add(1)
        } else {
            n.checked_sub(1)
        }
    }) {
        Ok(_) => S_OK,
        Err(0) => E_INVALIDARG,
        Err(_) => E_OUTOFMEMORY,
    }
}

// Next (ef50) clamps the request to the remaining count before accessing
// the string array. At EOF even a zero-length request returns S_FALSE.
unsafe extern "win64" fn next(
    this: Object,
    count: u32,
    _strings: *mut *mut u16,
    fetched: *mut u32,
) -> HRESULT {
    let Some(_array) = ARRAYS.pin(this) else {
        return E_INVALIDARG;
    };
    if fetched.is_null() {
        if count > 1 {
            return E_INVALIDARG;
        }
    } else {
        if !writable(fetched) {
            return E_POINTER;
        }
        fetched.write_unaligned(0);
    }
    S_FALSE
}

// A factory-created empty array is always at its start. Retail Skip and
// Clone share the same E_NOTIMPL body at 4a20, leaving outputs untouched.
unsafe extern "win64" fn reset(this: Object) -> HRESULT {
    if ARRAYS.pin(this).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn skip(this: Object, _count: u32) -> HRESULT {
    if ARRAYS.pin(this).is_some() {
        E_NOTIMPL
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn clone_array(this: Object, _out: *mut Object) -> HRESULT {
    if ARRAYS.pin(this).is_some() {
        E_NOTIMPL
    } else {
        E_INVALIDARG
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_lifetime_follows_objects_and_server_locks() {
        unsafe {
            let mut bytes = [0u8; 17];
            let cls = bytes.as_mut_ptr().add(1).cast::<Guid>();
            cls.write_unaligned(CLASS);
            let mut result = [0u8; 9];
            let out = result.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(DllGetClassObject(cls, &IID_IClassFactory, out), S_OK);
            let f = out.read_unaligned();
            assert_eq!(lock_server(f, 0), E_INVALIDARG);
            assert_eq!(can_unload(), S_FALSE);
            assert_eq!(create(f, null_mut(), &STRINGS, f.cast()), E_POINTER);
            assert_eq!(create(f, null_mut(), &STRINGS, out), S_OK);
            let e = out.read_unaligned();
            assert_eq!(lock_server(e, 1), E_INVALIDARG);
            assert_eq!(next(f, 1, null_mut(), null_mut()), E_INVALIDARG);
            assert_eq!(next(e, 1, null_mut(), e.cast()), E_POINTER);
            assert_eq!(release::<true>(f), 0);
            assert_eq!(lock_server(f, 1), E_INVALIDARG);
            assert_eq!(can_unload(), S_FALSE);
            assert_eq!(release::<false>(e), 0);
            assert_eq!(can_unload(), S_OK);
            assert_eq!(DllGetClassObject(cls, &IID_IUnknown, out), S_OK);
            let f = out.read_unaligned();
            assert_eq!(lock_server(f, 1), S_OK);
            assert_eq!(release::<true>(f), 0);
            assert_eq!(can_unload(), S_FALSE);
            assert_eq!(DllGetClassObject(cls, &IID_IUnknown, out), S_OK);
            let f = out.read_unaligned();
            assert_eq!(lock_server(f, 0), S_OK);
            assert_eq!(release::<true>(f), 0);
            assert_eq!(can_unload(), S_OK);
        }
    }
}
