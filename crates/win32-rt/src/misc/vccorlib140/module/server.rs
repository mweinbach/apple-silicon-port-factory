//! A RegisterFactories lease temporarily replaces the caller's ModuleBase
//! and __abi_Module pointers. WRL gets its creator map from the original
//! ModuleBase. The caller keeps the module and both owner slots alive until
//! the last Release. VC14 RVAs 236b4, 23b4c, 24270, 243c0 and 24a10.
use super::*;
use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObjectEx};
use crate::misc::combase::{
    CoAddRefServerProcess, CoReleaseServerProcess, RoRegisterActivationFactories,
    RoRevokeActivationFactories, WindowsDeleteString,
};
use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const WRL: usize = 16;
const ABI: usize = 32;
const ICLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");
const CLASS_ALREADY_REGISTERED: HRESULT = 0x800401fbu32 as i32;

#[repr(C)]
struct Registration {
    inspectable: usize,
    reserved: usize,
    module: usize,
    callback: usize,
    abi: usize,
    owner_slot: usize,
    abi_slot: usize,
    old_module: usize,
    old_abi: usize,
    server: bool,
    cookie: AtomicUsize,
    classes: Mutex<Vec<(u32, usize)>>,
    caches: Mutex<Vec<usize>>,
}
const _: () = assert!(
    std::mem::offset_of!(Registration, module) == WRL
        && std::mem::offset_of!(Registration, abi) == ABI
);

// VC14 uses a process-global WRL module for the OS activation callback.
// Registration writes are serialized, but no guest code runs under the lock.
static ACTIVE: Mutex<Option<Weak<Registration>>> = Mutex::new(None);

unsafe fn restore(slot: usize, expected: usize, old: usize) {
    if valid(slot, 8, true).is_ok() {
        let slot = slot as *mut usize;
        if slot.read_unaligned() == expected {
            slot.write_unaligned(old);
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            let me = self as *mut Self as usize;
            {
                let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
                if active
                    .as_ref()
                    .is_some_and(|old| old.as_ptr() as usize == me)
                {
                    restore(self.owner_slot, me + WRL, self.old_module);
                    restore(self.abi_slot, me + ABI, self.old_abi);
                    *active = None;
                }
            }
            let cookie = self.cookie.load(Ordering::Acquire);
            if cookie != 0 {
                RoRevokeActivationFactories(cookie);
                for &address in self
                    .caches
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                {
                    restore(address, cookie, 0);
                }
            }
            for &(cookie, cache) in self
                .classes
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .rev()
            {
                CoRevokeClassObject(cookie);
                restore(cache, cookie as usize, 0);
            }
        }
    }
}

unsafe extern "win64" fn qi(
    p: *const Registration,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(id) = read_guid(iid) else {
        return E_POINTER;
    };
    if id != IID_IUnknown && id != IID_IInspectable && id != IID_IAgileObject {
        return E_NOINTERFACE;
    }
    add(p);
    out.write_unaligned(p.cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn add(p: *const Registration) -> u32 {
    Arc::increment_strong_count(p);
    let owned = Arc::from_raw(p);
    let n = Arc::strong_count(&owned);
    let _ = Arc::into_raw(owned);
    n as u32
}
unsafe extern "win64" fn release(p: *const Registration) -> u32 {
    let held = Arc::from_raw(p);
    (Arc::strong_count(&held) - 1) as u32
}
unsafe extern "win64" fn ids(_: *const Registration, n: *mut u32, out: *mut *mut Guid) -> HRESULT {
    get_iids_fn(1, n, &IID_IInspectable, out)
}
unsafe extern "win64" fn class(_: *const Registration, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn add_server(_: *mut c_void) -> u32 {
    CoAddRefServerProcess()
}
unsafe extern "win64" fn release_server<const OFFSET: usize>(p: *mut c_void) -> u32 {
    let refs = CoReleaseServerProcess();
    if refs == 0 {
        let reg = &*p.byte_sub(OFFSET).cast::<Registration>();
        if reg.server {
            SetEvent(reg.callback as HANDLE);
        } else if reg.callback != 0 {
            crate::call_guest8(reg.callback, 0, 0, 0, 0, 0, 0, 0, 0);
        }
    }
    refs
}
unsafe extern "win64" fn destruct(p: *mut c_void, _mode: u32) -> *mut c_void {
    let base = p.byte_sub(WRL).cast::<Registration>();
    release(base);
    base.cast()
}
unsafe extern "win64" fn local_count(_: *mut c_void) -> u32 {
    // Counts for WRL out-of-process objects live in CoAddRefServerProcess.
    0
}
unsafe extern "win64" fn forward<const SLOT: usize>(p: *mut c_void) -> usize {
    let original = (*p.byte_sub(WRL).cast::<Registration>()).old_module;
    slot(original as *mut c_void, SLOT).unwrap_or(0)
}

unsafe extern "win64" fn activate(name: usize, out: *mut *mut c_void) -> HRESULT {
    let Some(owner) = ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(Weak::upgrade)
    else {
        write_null_out(out);
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    find_factory(owner.old_module as *mut c_void, name, out, 6).unwrap_or_else(|hr| hr)
}

unsafe fn text(ptr: *const u16) -> ResultHr<Vec<u16>> {
    let mut result = Vec::new();
    for i in 0..32768usize {
        valid(ptr as usize + 2 * i, 2, false)?;
        let value = ptr.add(i).read_unaligned();
        if value == 0 {
            return Ok(result);
        }
        result.push(value);
    }
    Err(E_INVALIDARG)
}

struct Names(Vec<usize>);
impl Drop for Names {
    fn drop(&mut self) {
        for &h in &self.0 {
            unsafe {
                WindowsDeleteString(h);
            }
        }
    }
}

unsafe fn register_names(names: &[*const u16], cookie: *mut usize) -> ResultHr<()> {
    if names.is_empty() {
        return Err(E_INVALIDARG);
    }
    let mut ids = Names(Vec::new());
    for &ptr in names {
        let units = text(ptr)?;
        let mut h = 0usize;
        let hr = WindowsCreateString(units.as_ptr(), units.len() as u32, &mut h);
        if hr < 0 {
            return Err(hr);
        }
        ids.0.push(h);
    }
    static CALLBACK: OnceLock<[usize; 1]> = OnceLock::new();
    let callback = crate::com::register_vtable_once(&CALLBACK, || [activate as *const () as usize])
        .read_unaligned();
    let methods = vec![callback; ids.0.len()];
    let hr = RoRegisterActivationFactories(
        ids.0.as_ptr(),
        methods.as_ptr(),
        methods.len() as u32,
        cookie,
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe extern "win64" fn add_names(
    _: *mut c_void,
    _: *const u16,
    names: *const *const u16,
    cookie: *mut usize,
    count: u32,
) -> HRESULT {
    if count > 65536
        || valid(names as usize, count as usize * 8, false).is_err()
        || valid(cookie as usize, 8, true).is_err()
    {
        return E_INVALIDARG;
    }
    let list: Vec<_> = (0..count as usize)
        .map(|i| names.add(i).read_unaligned())
        .collect();
    register_names(&list, cookie).map_or_else(|hr| hr, |()| S_OK)
}
unsafe extern "win64" fn drop_names(_: *mut c_void, _: *const u16, cookie: usize) -> HRESULT {
    RoRevokeActivationFactories(cookie);
    S_OK
}

unsafe extern "win64" fn add_classes(
    _: *mut c_void,
    _: *const u16,
    ids: *const Guid,
    objects: *const *mut c_void,
    cookies: *mut u32,
    count: u32,
) -> HRESULT {
    let n = count as usize;
    if n > 65536
        || valid(ids as usize, n * 16, false).is_err()
        || valid(objects as usize, n * 8, false).is_err()
        || valid(cookies as usize, n * 4, true).is_err()
    {
        return E_INVALIDARG;
    }
    for i in 0..n {
        let obj = objects.add(i).read_unaligned();
        let hr = CoRegisterClassObject(ids.add(i).cast(), obj, 4, 1, cookies.add(i));
        if hr < 0 {
            for j in 0..i {
                CoRevokeClassObject(cookies.add(j).read_unaligned());
                cookies.add(j).write_unaligned(0);
            }
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn drop_classes(
    _: *mut c_void,
    _: *const u16,
    cookies: *mut u32,
    count: u32,
) -> HRESULT {
    if count > 65536 || valid(cookies as usize, count as usize * 4, true).is_err() {
        return E_INVALIDARG;
    }
    let mut result = S_OK;
    for i in 0..count as usize {
        let p = cookies.add(i);
        let hr = CoRevokeClassObject(p.read_unaligned());
        if hr < 0 {
            result = hr;
        } else {
            p.write_unaligned(0);
        }
    }
    result
}

unsafe fn install(
    module: *mut usize,
    abi: *mut usize,
    callback: usize,
    server: bool,
) -> ResultHr<Arc<Registration>> {
    valid(module as usize, 8, true)?;
    valid(abi as usize, 8, true)?;
    if (module as usize).abs_diff(abi as usize) < 8 {
        return Err(E_INVALIDARG);
    }
    if !server && callback != 0 {
        interface::validate_function(callback)?;
    }
    static INSTANCE: OnceLock<[usize; 6]> = OnceLock::new();
    static BASE: OnceLock<[usize; 12]> = OnceLock::new();
    static MODULE: OnceLock<[usize; 2]> = OnceLock::new();
    let inspectable = crate::com::register_vtable_once(&INSTANCE, || {
        [
            qi as *const () as usize,
            add as *const () as usize,
            release as *const () as usize,
            ids as *const () as usize,
            class as *const () as usize,
            platform_type_get_trust as *const () as usize,
        ]
    }) as usize;
    let wrapper = crate::com::register_vtable_once(&BASE, || {
        [
            destruct as *const () as usize,
            add_server as *const () as usize,
            release_server::<WRL> as *const () as usize,
            local_count as *const () as usize,
            forward::<4> as *const () as usize,
            forward::<5> as *const () as usize,
            forward::<6> as *const () as usize,
            forward::<7> as *const () as usize,
            add_names as *const () as usize,
            drop_names as *const () as usize,
            add_classes as *const () as usize,
            drop_classes as *const () as usize,
        ]
    }) as usize;
    let secondary = crate::com::register_vtable_once(&MODULE, || {
        [
            add_server as *const () as usize,
            release_server::<ABI> as *const () as usize,
        ]
    }) as usize;
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if active.is_some() {
        return Err(CLASS_ALREADY_REGISTERED);
    }
    let original = module.read_unaligned();
    if original == 0 {
        return Err(E_INVALIDARG);
    }
    let reg = Arc::new(Registration {
        inspectable,
        reserved: 0,
        module: wrapper,
        callback,
        abi: secondary,
        owner_slot: module as usize,
        abi_slot: abi as usize,
        old_module: original,
        old_abi: abi.read_unaligned(),
        server,
        cookie: AtomicUsize::new(0),
        classes: Mutex::new(Vec::new()),
        caches: Mutex::new(Vec::new()),
    });
    let base = Arc::as_ptr(&reg) as usize;
    module.write_unaligned(base + WRL);
    abi.write_unaligned(base + ABI);
    *active = Some(Arc::downgrade(&reg));
    Ok(reg)
}

unsafe fn matches(entry: Entry, server: &Option<Vec<u16>>) -> ResultHr<bool> {
    match server {
        None => Ok(true),
        Some(_) if entry.server == 0 => Ok(false),
        Some(target) => Ok(text(entry.server as *const u16)? == *target),
    }
}

unsafe fn publish(owner: &Registration, server: *const u16) -> ResultHr<()> {
    let module = owner.old_module as *mut c_void;
    let target = if server.is_null() {
        None
    } else {
        Some(text(server)?)
    };
    for entry in entries(module, 4, 5)? {
        if !matches(entry.1, &target)? {
            continue;
        }
        let item = entry.1;
        valid(item.name_or_clsid, 16, false)?;
        valid(item.cache, 16, true)?;
        let cache = item.cache + 8;
        let mut object = null_mut();
        let hr = create(entry, 6, &ICLASS_FACTORY, &mut object)?;
        if hr < 0 {
            return Err(hr);
        }
        interface::method(object, 2)?;
        let factory = crate::com::ComPtr::from_raw(object).ok_or(E_NOINTERFACE)?;
        let mut cookie = 0u32;
        let hr = CoRegisterClassObject(
            item.name_or_clsid as *const u8,
            factory.as_ptr(),
            4,
            1,
            &mut cookie,
        );
        if hr < 0 {
            return Err(hr);
        }
        owner
            .classes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((cookie, cache));
        (cache as *mut usize).write_unaligned(cookie as usize);
    }
    let mut names = Vec::new();
    let mut caches = Vec::new();
    for (_, entry) in entries(module, 5, 6)? {
        if !matches(entry, &target)? {
            continue;
        }
        valid(entry.cache, 16, true)?;
        names.push(name_ptr(entry)?);
        caches.push(entry.cache + 8);
    }
    if !names.is_empty() {
        let mut cookie = 0;
        register_names(&names, &mut cookie)?;
        owner.cookie.store(cookie, Ordering::Release);
        for &slot in &caches {
            (slot as *mut usize).write_unaligned(cookie);
        }
        *owner.caches.lock().unwrap_or_else(|e| e.into_inner()) = caches;
    }
    Ok(())
}

unsafe fn start(
    module: *mut usize,
    abi: *mut usize,
    callback: usize,
    server: Option<*const u16>,
) -> ResultHr<Arc<Registration>> {
    let owner = install(module, abi, callback, server.is_some())?;
    publish(&owner, server.unwrap_or(std::ptr::null()))?;
    Ok(owner)
}

pub(in crate::misc::vccorlib140) unsafe extern "win64" fn register(
    module: *mut usize,
    abi: *mut usize,
    callback: usize,
) -> *mut c_void {
    let reg = start(module, abi, callback, None).unwrap_or_else(|hr| winrt_raise_com_exception(hr));
    Arc::into_raw(reg).cast_mut().cast()
}

unsafe fn last_error() -> HRESULT {
    let code = crate::kernel32::process::GetLastError();
    if code == 0 {
        E_FAIL
    } else {
        (0x80070000 | (code & 0xffff)) as HRESULT
    }
}

pub(in crate::misc::vccorlib140) unsafe extern "win64" fn run(
    module: *mut usize,
    abi: *mut usize,
    server: *const u16,
) {
    let event = CreateEventW(null_mut(), 0, 0, std::ptr::null());
    if event.is_null() {
        winrt_raise_com_exception(last_error());
    }
    let result = match start(module, abi, event as usize, Some(server)) {
        Err(hr) => hr,
        Ok(reg) => {
            let status = WaitForSingleObjectEx(event, INFINITE, 1);
            let hr = if status == WAIT_OBJECT_0 {
                S_OK
            } else {
                last_error()
            };
            drop(reg);
            hr
        }
    };
    CloseHandle(event);
    if result < 0 {
        winrt_raise_com_exception(result);
    }
}
