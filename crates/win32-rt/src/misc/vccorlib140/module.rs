//! C++/CX in-process WRL module activation. ModuleBase provides begin,
//! first-WinRT and end sentinels, followed by its factory-cache SRW lock.
//! VC14 x64 GetActivationFactory = 25b80 and TerminateModule = 25c90.
pub(super) mod server;

use super::*;
use crate::com::IID_IActivationFactory;
use crate::kernel32::{memory::inaccessible, process::DecodePointer};
use crate::misc::combase::interface;
use std::ptr::{addr_of_mut, null_mut};

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x80040111u32 as i32;
type ResultHr<T> = Result<T, HRESULT>;

#[derive(Clone, Copy)]
#[repr(C)]
struct Entry {
    creator: usize,
    name_or_clsid: usize,
    trust: usize,
    cache: usize,
    server: usize,
}

unsafe fn valid(addr: usize, count: usize, write: bool) -> ResultHr<()> {
    if addr == 0 || addr.checked_add(count).is_none() || inaccessible(addr, count, write).is_some()
    {
        Err(E_POINTER)
    } else {
        Ok(())
    }
}

unsafe fn slot(module: *mut c_void, index: usize) -> ResultHr<usize> {
    let method = interface::method(module, index)?;
    Ok(crate::call_guest8(method, module as u64, 0, 0, 0, 0, 0, 0, 0) as usize)
}

unsafe fn entries(module: *mut c_void, start: usize, end: usize) -> ResultHr<Vec<(usize, Entry)>> {
    let start = slot(module, start)?.checked_add(8).ok_or(E_INVALIDARG)?;
    let end = slot(module, end)?;
    if start >= end {
        return Ok(Vec::new());
    }
    let bytes = end - start;
    if bytes % 8 != 0 || bytes > 8 * 65536 {
        return Err(E_INVALIDARG);
    }
    valid(start, bytes, false)?;
    let mut result = Vec::new();
    for p in (start..end).step_by(8) {
        let ptr = (p as *const usize).read_unaligned();
        if ptr == 0 {
            continue;
        }
        valid(ptr, std::mem::size_of::<Entry>(), false)?;
        result.push((ptr, (ptr as *const Entry).read_unaligned()));
    }
    Ok(result)
}

unsafe fn name_ptr(entry: Entry) -> ResultHr<*const u16> {
    let f = interface::validate_function(entry.name_or_clsid)?;
    let ptr = crate::call_guest8(f, 0, 0, 0, 0, 0, 0, 0, 0) as *const u16;
    if ptr.is_null() {
        Err(E_POINTER)
    } else {
        Ok(ptr)
    }
}

unsafe fn create(
    entry: (usize, Entry),
    mut flags: u32,
    iid: &Guid,
    out: *mut *mut c_void,
) -> ResultHr<HRESULT> {
    let target = interface::validate_function(entry.1.creator)?;
    let hr = crate::call_guest8(
        target,
        addr_of_mut!(flags) as u64,
        entry.0 as u64,
        (iid as *const Guid) as u64,
        out as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    Ok(hr)
}

unsafe fn find_factory(
    module: *mut c_void,
    name: usize,
    out: *mut *mut c_void,
    flags: u32,
) -> ResultHr<HRESULT> {
    valid(out as usize, 8, true)?;
    write_null_out(out);
    let mut embedded = 0;
    if WindowsIsStringEmpty(name) != 0
        || WindowsStringHasEmbeddedNull(name, &mut embedded) < 0
        || embedded != 0
    {
        return Err(E_INVALIDARG);
    }
    let mut count = 0u32;
    let text = WindowsGetStringRawBuffer(name, &mut count);
    for entry in entries(module, 5, 6)? {
        let candidate = name_ptr(entry.1)?;
        valid(candidate as usize, 2 * (count as usize + 1), false)?;
        if (0..=count as usize)
            .all(|i| text.add(i).read_unaligned() == candidate.add(i).read_unaligned())
        {
            return create(entry, flags, &IID_IActivationFactory, out);
        }
    }
    Err(CLASS_E_CLASSNOTAVAILABLE)
}

pub(super) unsafe extern "win64" fn factory(
    module: *mut c_void,
    name: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    find_factory(module, name, out, 5).unwrap_or_else(|hr| hr)
}

unsafe fn teardown(module: *mut c_void) -> ResultHr<bool> {
    for (_, entry) in entries(module, 4, 6)? {
        if slot(module, 3)? as u32 != 0 {
            return Ok(false);
        }
        valid(entry.cache, 8, true)?;
        let cache = entry.cache as *mut *mut c_void;
        if cache.read_unaligned().is_null() {
            continue;
        }
        let lock = slot(module, 7)? as *mut c_void;
        valid(lock as usize, 8, true)?;
        AcquireSRWLockExclusive(lock);
        let encoded = cache.read_unaligned();
        cache.write_unaligned(null_mut());
        ReleaseSRWLockExclusive(lock);
        if !encoded.is_null() {
            let factory = DecodePointer(encoded);
            interface::method(factory, 2)?;
            com_call_release(factory);
        }
    }
    Ok(slot(module, 3)? as u32 == 0)
}

pub(super) unsafe extern "win64" fn terminate(module: *mut c_void) -> u8 {
    u8::from(teardown(module).unwrap_or(false))
}

// The VC14 desktop implementation of RunApplicationServer always throws
// Platform.NotImplementedException before inspecting its arguments. RVA
// 245f0 constructs the typed exception at 1a110 with HRESULT 80004001.
pub(super) unsafe extern "win64" fn application(
    _: *mut *mut c_void,
    _: *mut *mut c_void,
    _: *const u16,
) -> ! {
    winrt_raise_not_implemented_exception()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::EncodePointer;
    use crate::misc::combase::WindowsDeleteString;
    use std::sync::OnceLock;

    #[repr(C)]
    struct TestMap {
        vt: *const usize,
        live: u32,
        lock: usize,
        map: [usize; 4],
    }
    unsafe extern "win64" fn count(p: *const TestMap) -> u32 {
        (*p).live
    }
    unsafe extern "win64" fn sentinel<const I: usize>(p: *const TestMap) -> *const usize {
        (*p).map.as_ptr().add(I)
    }
    unsafe extern "win64" fn lock(p: *mut TestMap) -> *mut usize {
        addr_of_mut!((*p).lock)
    }
    unsafe extern "win64" fn name() -> *const u16 {
        static TEXT: [u16; 5] = [84, 101, 115, 116, 0];
        TEXT.as_ptr()
    }
    unsafe extern "win64" fn creator(
        flags: *const u32,
        entry: *const Entry,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !matches!(flags.read_unaligned(), 5 | 6)
            || read_guid(iid) != Some(IID_IActivationFactory)
            || entry.read_unaligned().name_or_clsid != name as *const () as usize
        {
            return E_INVALIDARG;
        }
        let requested = strings::to_wide_z("Windows.Foundation.PropertyValue");
        get_activation_factory_by_pcwstr(requested.as_ptr(), iid, out)
    }
    unsafe fn sample(cache: &mut [usize; 2]) -> (TestMap, Box<Entry>) {
        static VT: OnceLock<[usize; 8]> = OnceLock::new();
        static FUNCTIONS: OnceLock<[usize; 2]> = OnceLock::new();
        let vt = crate::com::register_vtable_once(&VT, || {
            [
                0,
                0,
                0,
                count as *const () as usize,
                sentinel::<0> as *const () as usize,
                sentinel::<1> as *const () as usize,
                sentinel::<3> as *const () as usize,
                lock as *const () as usize,
            ]
        });
        let methods = crate::com::register_vtable_once(&FUNCTIONS, || {
            [creator as *const () as usize, name as *const () as usize]
        });
        let entry = Box::new(Entry {
            creator: methods.read_unaligned(),
            name_or_clsid: methods.add(1).read_unaligned(),
            trust: 0,
            cache: cache.as_mut_ptr() as usize,
            server: 0,
        });
        let item = std::ptr::from_ref(entry.as_ref()) as usize;
        (
            TestMap {
                vt,
                live: 0,
                lock: 0,
                map: [0, 0, item, 0],
            },
            entry,
        )
    }

    #[test]
    fn factory_selection_and_busy_cache_teardown() {
        unsafe {
            let mut cache = [0usize; 2];
            let (mut map, _entry) = sample(&mut cache);
            let obj = addr_of_mut!(map).cast();
            let mut result = std::ptr::dangling_mut::<u8>().cast();
            assert_eq!(factory(obj, 0, &mut result), E_INVALIDARG);
            assert!(result.is_null());
            let missing = hstring_from_str("test").unwrap();
            assert_eq!(
                factory(obj, missing, &mut result),
                CLASS_E_CLASSNOTAVAILABLE
            );
            WindowsDeleteString(missing);
            let name = hstring_from_str("Test").unwrap();
            assert_eq!(factory(obj, name, &mut result), S_OK);
            WindowsDeleteString(name);
            assert!(!result.is_null());
            cache[0] = EncodePointer(result) as usize;
            addr_of_mut!(map.live).write_unaligned(1);
            assert_eq!(terminate(obj), 0);
            assert_ne!(cache[0], 0);
            addr_of_mut!(map.live).write_unaligned(0);
            assert_eq!(terminate(obj), 1);
            assert_eq!(cache[0], 0);
        }
    }

    #[test]
    fn registration_installs_new_views_and_revokes_them_on_release() {
        unsafe {
            let mut cache = [0usize; 2];
            let (mut map, _entry) = sample(&mut cache);
            let original = addr_of_mut!(map) as usize;
            let mut module = original;
            let mut abi = usize::MAX;
            let lease = server::register(&mut module, &mut abi, 0);
            assert!(!lease.is_null());
            assert_ne!(module, original);
            assert_ne!(abi, usize::MAX);
            assert_ne!(cache[1], 0);
            let name = hstring_from_str("Test").unwrap();
            let iid = IID_IActivationFactory.to_bytes();
            let mut result = null_mut();
            assert_eq!(
                RoGetActivationFactory(name, iid.as_ptr(), &mut result),
                S_OK
            );
            assert!(!result.is_null());
            com_call_release(result);
            assert_eq!(com_call_release(lease), 0);
            assert_eq!(module, original);
            assert_eq!(abi, usize::MAX);
            assert_eq!(cache[1], 0);
            assert_eq!(
                RoGetActivationFactory(name, iid.as_ptr(), &mut result),
                REGDB_E_CLASSNOTREG
            );
            assert!(result.is_null());
            WindowsDeleteString(name);
        }
    }
}
