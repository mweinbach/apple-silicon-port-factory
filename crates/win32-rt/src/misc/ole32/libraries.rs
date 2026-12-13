//! Guest library references for OLE and in-process class activation.
//! Adapted from Wine 12.0-rc2 dlls/ole32/{compobj.c,tests/compobj.c}
//! and dlls/combase/{apartment.c,combase.c}. Copyright 1995 Martin von Loewis,
//! 1998 Justin Bradford, 1999 Francis Beaudet and Sylvain St-Germain,
//! 2002 Marcus Meissner, 2004 Mike Hearn, 2005 Juan Lang, 2005-2006
//! Robert Shearman (for CodeWeavers). LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::kernel32::module::{FreeLibrary, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};
use crate::misc::combase::{current_apartment_id, ApartmentId};
use crate::types::*;
use crate::{LoaderOps, ProcName};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

// Explicit CoLoadLibrary references belong to the caller. As in Wine, the
// legacy auto-free parameter is ignored. Only COM class activation acquires
// a reference eligible for a DllCanUnloadNow sweep.
pub unsafe extern "win64" fn CoLoadLibrary(name: LPCWSTR, _auto_free: BOOL) -> HINSTANCE {
    if name.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if crate::try_loader().is_none() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return null_mut();
    }
    LoadLibraryExW(name, null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH)
}

pub unsafe extern "win64" fn CoFreeLibrary(library: HINSTANCE) {
    if crate::try_loader().is_some() {
        FreeLibrary(library);
    } else {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
    }
}

// The obsolete CoFreeAllLibraries entry point is a compatibility no-op
// (Wine dlls/ole32/compobj.c). It does not consume explicit loads or
// request a DllCanUnloadNow sweep.
pub unsafe extern "win64" fn CoFreeAllLibraries() {}

struct Image {
    module: usize,
    get_class: usize,
    can_unload: Option<usize>,
}

struct Server {
    names: Vec<String>,
    // A use of DllGetClassObject or a pending DllCanUnloadNow query holds
    // a strong reference. The table owns exactly one guest load per image.
    image: Arc<Image>,
    owners: HashMap<ApartmentId, Option<Instant>>,
    used_during_query: bool,
}

impl Server {
    fn acquire(&mut self, owner: Option<ApartmentId>) -> Arc<Image> {
        self.used_during_query = true;
        if let Some(id) = owner {
            self.owners.insert(id, None);
        }
        Arc::clone(&self.image)
    }
}

static SERVERS: Mutex<Vec<Server>> = Mutex::new(Vec::new());

fn servers() -> MutexGuard<'static, Vec<Server>> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

fn find<'a>(entries: &'a mut [Server], name: &str) -> Option<&'a mut Server> {
    entries
        .iter_mut()
        .find(|entry| entry.names.iter().any(|key| key.eq_ignore_ascii_case(name)))
}

// Called only after loading outside the table lock. A recursive activation
// from DllMain, or a concurrent activation, may have won the same load.
fn install(
    entries: &mut Vec<Server>,
    owner: Option<ApartmentId>,
    name: &str,
    image: Image,
) -> (Arc<Image>, bool) {
    if let Some(entry) = find(entries, name) {
        return (entry.acquire(owner), true);
    }
    if let Some(entry) = entries.iter_mut().find(|e| e.image.module == image.module) {
        entry.names.push(name.into());
        return (entry.acquire(owner), true);
    }
    let mut server = Server {
        names: vec![name.into()],
        image: Arc::new(image),
        owners: HashMap::new(),
        used_during_query: false,
    };
    let image = server.acquire(owner);
    entries.push(server);
    (image, false)
}

fn guest_export(loader: &dyn LoaderOps, module: usize, target: usize) -> bool {
    loader.is_module_live(module)
        && !loader.is_builtin_module(module)
        && loader.module_from_address(target) == Some(module)
        && loader.is_guest_pe_code(target)
}

fn open_server(loader: &dyn LoaderOps, name: &str) -> Option<Arc<Image>> {
    let owner = current_apartment_id();
    let cached = find(&mut servers(), name).map(|server| server.acquire(owner));
    if let Some(image) = cached {
        if loader.is_module_live(image.module) {
            return Some(image);
        }
        // An external, unbalanced FreeLibrary can invalidate a cached handle.
        // A dead reference must not be released a second time.
        servers().retain(|entry| !Arc::ptr_eq(&entry.image, &image));
    }
    // Even an already-loaded image needs an independent owned reference.
    let module = loader
        .load_library(name, LOAD_WITH_ALTERED_SEARCH_PATH)
        .ok()?;
    let get_class = loader.get_proc_address(module, ProcName::Name("DllGetClassObject"));
    let Some(get_class) = get_class.filter(|&target| {
        target != 0
            && !crate::is_unregistered_host_text(target)
            && (loader.is_builtin_module(module)
                || loader.is_guest_pe_code(target)
                || crate::unwind::is_validated_guest_callback_target(target))
    }) else {
        loader.free_library(module);
        return None;
    };
    // Only a real guest function within this exact image can authorize
    // unloading it. Do not query builtins, forwards or arbitrary host text.
    let can_unload = if loader.is_builtin_module(module) {
        None
    } else {
        loader
            .get_proc_address(module, ProcName::Name("DllCanUnloadNow"))
            .filter(|&target| guest_export(loader, module, target))
    };
    let image = Image {
        module,
        get_class,
        can_unload,
    };
    let owner = current_apartment_id();
    let (held, duplicate) = install(&mut servers(), owner, name, image);
    if duplicate {
        loader.free_library(module);
    }
    Some(held)
}

pub(super) unsafe fn get_class_object(
    name: &str,
    clsid: &[u8; 16],
    iid: *const u8,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let image = open_server(crate::try_loader()?, name)?;
    let result = crate::call_guest8(
        image.get_class,
        clsid.as_ptr() as u64,
        iid as u64,
        out as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    Some(result)
}

fn candidates(entries: &mut [Server], id: ApartmentId) -> Vec<Arc<Image>> {
    entries
        .iter_mut()
        .filter_map(|entry| {
            if entry.image.can_unload.is_none()
                || !entry.owners.contains_key(&id)
                || Arc::strong_count(&entry.image) != 1
            {
                return None;
            }
            entry.used_during_query = false;
            Some(Arc::clone(&entry.image))
        })
        .collect()
}

// The registration table has no ThreadingModel value. Use the apartment
// which acquired the reference for Wine's ten-minute MTA grace period.
fn unload_delay(id: ApartmentId, delay: u32) -> Duration {
    let millis = match (delay, id) {
        (INFINITE, ApartmentId::Mta(_)) => 10 * 60 * 1000,
        (INFINITE, ApartmentId::Sta(_)) => 0,
        (delay, _) => delay,
    };
    Duration::from_millis(u64::from(millis))
}

fn finish_query(
    entries: &mut Vec<Server>,
    image: &Arc<Image>,
    id: ApartmentId,
    permitted: bool,
    delay: Duration,
    now: Instant,
) -> bool {
    let Some(pos) = entries
        .iter()
        .position(|entry| Arc::ptr_eq(&entry.image, image))
    else {
        return false;
    };
    let entry = &mut entries[pos];
    let Some(deadline) = entry.owners.get_mut(&id) else {
        return false;
    };
    // No guest or loader callbacks run under SERVERS. Recheck identity and
    // activity after every query, including brief reentrant activations.
    if !permitted || entry.used_during_query || Arc::strong_count(image) != 2 {
        *deadline = None;
        return false;
    }
    if !delay.is_zero() && !deadline.is_some_and(|time| now >= time) {
        *deadline = now.checked_add(delay);
        return false;
    }
    entry.owners.remove(&id);
    if !entry.owners.is_empty() {
        return false;
    }
    entries.swap_remove(pos);
    true
}

fn free_unused(id: ApartmentId, delay: u32) {
    let Some(loader) = crate::try_loader() else {
        return;
    };
    let delay = unload_delay(id, delay);
    let pending = candidates(&mut servers(), id);
    for image in pending {
        let Some(target) = image.can_unload else {
            continue;
        };
        if !guest_export(loader, image.module, target) {
            continue;
        }
        let allowed =
            unsafe { crate::call_guest8(target, 0, 0, 0, 0, 0, 0, 0, 0) as HRESULT == S_OK };
        let release = finish_query(&mut servers(), &image, id, allowed, delay, Instant::now());
        if release {
            loader.free_library(image.module);
        }
    }
}

pub unsafe extern "win64" fn CoFreeUnusedLibraries() {
    CoFreeUnusedLibrariesEx(INFINITE, 0);
}

pub unsafe extern "win64" fn CoFreeUnusedLibrariesEx(delay: u32, _reserved: u32) {
    if let Some(id) = current_apartment_id() {
        free_unused(id, delay);
    }
}

pub(in crate::misc) fn uninitialize(id: ApartmentId) {
    free_unused(id, 0);
    // A busy server or one without DllCanUnloadNow stays resident. Keep the
    // reference available for reuse instead of leaking one per apartment.
    for server in servers().iter_mut() {
        server.owners.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_exports_are_typed_and_reject_a_null_name() {
        type Load = unsafe extern "win64" fn(LPCWSTR, BOOL) -> HINSTANCE;
        type Free = unsafe extern "win64" fn(HINSTANCE);
        type Sweep = unsafe extern "win64" fn();
        type SweepEx = unsafe extern "win64" fn(u32, u32);
        unsafe {
            let load = crate::lookup("ole32.dll", "CoLoadLibrary").unwrap();
            let free = crate::lookup("ole32.dll", "CoFreeLibrary").unwrap();
            assert_eq!(load, CoLoadLibrary as Load as *const ());
            assert_eq!(free, CoFreeLibrary as Free as *const ());
            let load = std::mem::transmute::<*const (), Load>(load);
            crate::teb::set_last_error(0);
            assert!(load(std::ptr::null(), TRUE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let compat = crate::lookup("ole32.dll", "CoFreeAllLibraries").unwrap();
            std::mem::transmute::<*const (), Sweep>(compat)();
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for dll in ["ole32.dll", "combase.dll"] {
                let sweep = crate::lookup(dll, "CoFreeUnusedLibraries").unwrap();
                let sweep_ex = crate::lookup(dll, "CoFreeUnusedLibrariesEx").unwrap();
                std::mem::transmute::<*const (), Sweep>(sweep)();
                std::mem::transmute::<*const (), SweepEx>(sweep_ex)(0, 0);
            }
        }
    }

    // Opaque identities stand in for handles and VAs. No code is invoked
    // from the table in these state-transition tests.
    fn image(module: usize) -> Image {
        Image {
            module,
            get_class: module + 1,
            can_unload: Some(module + 2),
        }
    }

    #[test]
    fn coalesces_loads_and_rejects_stale_reentrant_unload_decisions() {
        let mut entries = Vec::new();
        let owner = ApartmentId::Sta(1);
        let now = Instant::now();
        let (active, duplicate) = install(&mut entries, Some(owner), "first.dll", image(100));
        assert!(!duplicate);
        assert!(candidates(&mut entries, owner).is_empty());
        let (another, duplicate) = install(&mut entries, Some(owner), "FIRST.DLL", image(100));
        assert!(duplicate && Arc::ptr_eq(&active, &another));
        let (other_path, duplicate) =
            install(&mut entries, Some(owner), "other-path.dll", image(100));
        assert!(duplicate && Arc::ptr_eq(&active, &other_path));
        drop((active, another, other_path));
        assert_eq!(entries.len(), 1);

        let query = candidates(&mut entries, owner).pop().unwrap();
        // A recursive CoFreeUnusedLibraries must not query the same server.
        assert!(candidates(&mut entries, owner).is_empty());
        // A temporary activation during DllCanUnloadNow invalidates its S_OK,
        // even when no additional strong reference survives the callback.
        drop(
            find(&mut entries, "first.dll")
                .unwrap()
                .acquire(Some(owner)),
        );
        assert!(!finish_query(
            &mut entries,
            &query,
            owner,
            true,
            Duration::ZERO,
            now
        ));
        drop(query);
        let query = candidates(&mut entries, owner).pop().unwrap();
        assert!(finish_query(
            &mut entries,
            &query,
            owner,
            true,
            Duration::ZERO,
            now
        ));
        assert!(entries.is_empty());
    }

    #[test]
    fn unload_requires_approval_for_each_apartment_and_honors_delay() {
        let mut entries = Vec::new();
        let sta = ApartmentId::Sta(7);
        let mta = ApartmentId::Mta(1);
        let other = ApartmentId::Sta(8);
        let now = Instant::now();
        assert!(unload_delay(sta, INFINITE).is_zero());
        assert_eq!(unload_delay(mta, INFINITE), Duration::from_secs(600));
        let delay = unload_delay(mta, 25);
        drop(install(&mut entries, Some(sta), "test.dll", image(100)));
        drop(entries[0].acquire(Some(mta)));
        assert!(candidates(&mut entries, other).is_empty());

        let query = candidates(&mut entries, sta).pop().unwrap();
        assert!(!finish_query(
            &mut entries,
            &query,
            sta,
            true,
            Duration::ZERO,
            now
        ));
        drop(query);
        assert!(candidates(&mut entries, sta).is_empty());

        let mut probe = |allowed, at| {
            let query = candidates(&mut entries, mta).pop().unwrap();
            finish_query(&mut entries, &query, mta, allowed, delay, at)
        };
        assert!(!probe(true, now));
        assert!(!probe(false, now + delay)); // S_FALSE resets the pending deadline.
        assert!(!probe(true, now + delay));
        assert!(probe(true, now + delay * 2));
        assert!(entries.is_empty());
    }

    #[test]
    fn nonparticipating_servers_never_authorize_an_unload() {
        let mut entries = Vec::new();
        let sta = ApartmentId::Sta(1);
        let mut server = image(100);
        server.can_unload = None;
        drop(install(&mut entries, Some(sta), "no-unload.dll", server));
        drop(install(&mut entries, None, "no-owner.dll", image(200)));
        assert!(candidates(&mut entries, sta).is_empty());
        drop(
            find(&mut entries, "no-owner.dll")
                .unwrap()
                .acquire(Some(sta)),
        );
        let query = candidates(&mut entries, sta).pop().unwrap();
        assert_eq!(query.module, 200);
        assert!(!finish_query(
            &mut entries,
            &query,
            sta,
            false,
            Duration::ZERO,
            Instant::now()
        ));
        assert_eq!(entries.len(), 2);
    }
}
