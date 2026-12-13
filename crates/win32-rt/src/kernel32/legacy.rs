//! Legacy kernel entry points. Wine 12.0-rc2 dlls/kernel32/process.c,
//! kernel_main.c and sync.c (Alexandre Julliard), heap.c (Alexandre
//! Julliard, Huw Davies, Ulrich Weigand), locale.c (Martin von Loewis,
//! David Lee Lambert, Julio César Gázquez, Alexandre Julliard).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{guest, threads};
use crate::handles::{self, KObject, Semaphore};
use crate::thread::defer_lock;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

// GlobalCompact, LocalCompact and LocalShrink are explicitly inert on
// Win32. A requested 16-bit segment size must never trigger reallocation,
// alter the last error, or invalidate an outstanding LocalLock pointer.
pub unsafe extern "win64" fn GlobalCompact(_minimum: u32) -> usize {
    0
}
pub unsafe extern "win64" fn LocalCompact(_minimum: u32) -> usize {
    0
}
pub unsafe extern "win64" fn LocalShrink(_handle: HANDLE, _size: u32) -> usize {
    0
}

pub unsafe extern "win64" fn SetCPGlobal(_requested: u32) -> u32 {
    // On Win32 this compatibility query returns the active ANSI page.
    super::string::GetACP()
}

pub unsafe extern "win64" fn GetSystemRegistryQuota(allowed: *mut u32, used: *mut u32) -> BOOL {
    if (!allowed.is_null() && !guest::writable(allowed, 4))
        || (!used.is_null() && !guest::writable(used, 4))
    {
        return guest::fail(err::ERROR_NOACCESS);
    }
    if !allowed.is_null() {
        // The in-memory guest registry has no separate quota. Report
        // the maximum expressible count, not the size of the host disk.
        if let Err(e) = guest::write(allowed, &u32::MAX.to_le_bytes()) {
            return guest::fail(e);
        }
    }
    if !used.is_null() {
        let bytes = crate::advapi32::guest_registry_bytes().min(u32::MAX as usize) as u32;
        if let Err(e) = guest::write(used, &bytes.to_le_bytes()) {
            return guest::fail(e);
        }
    }
    TRUE
}

// Provider context tokens are not native socket descriptors. Duplicate
// handles share the 32-bit provider context until the final close.
struct SocketContext(AtomicU32);
impl KObject for SocketContext {
    fn type_name(&self) -> &'static str {
        "SocketContext"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub unsafe extern "win64" fn CreateSocketHandle() -> HANDLE {
    handles::insert(Arc::new(SocketContext(AtomicU32::new(0))))
}

pub unsafe extern "win64" fn SetHandleContext(h: HANDLE, value: u32) -> BOOL {
    let Some(context) = handles::get_as::<SocketContext>(h) else {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    };
    context.0.store(value, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn GetHandleContext(h: HANDLE) -> u32 {
    match handles::get_as::<SocketContext>(h) {
        Some(c) => c.0.load(Ordering::Acquire),
        None => guest::fail(err::ERROR_INVALID_HANDLE) as u32,
    }
}

pub unsafe extern "win64" fn ConvertToGlobalHandle(src: HANDLE) -> HANDLE {
    // The runtime has one process-local guest handle table. Reproduce
    // DUPLICATE_SAME_ACCESS and DUPLICATE_CLOSE_SOURCE in that table.
    let mut dst = usize::MAX as HANDLE;
    if threads::DuplicateHandle(
        handles::CURRENT_PROCESS,
        src,
        handles::CURRENT_PROCESS,
        &mut dst,
        0,
        FALSE,
        3,
    ) == 0
    {
        return usize::MAX as HANDLE;
    }
    dst
}

struct OwnedSemaphore {
    handle: usize,
    object: Weak<Semaphore>,
}

impl OwnedSemaphore {
    fn matches(&self) -> bool {
        let Some(obj) = self.object.upgrade() else {
            return false;
        };
        handles::get_as::<Semaphore>(self.handle as HANDLE)
            .is_some_and(|actual| Arc::ptr_eq(&obj, &actual))
    }
}

impl Drop for OwnedSemaphore {
    fn drop(&mut self) {
        // Guest handles are monotonic. Check the object as well so a
        // manually closed or replaced semaphore cannot retire a duplicate.
        if self.matches() {
            handles::close(self.handle as HANDLE);
        }
    }
}

static GLOBAL_SEMAPHORES: Mutex<BTreeMap<usize, OwnedSemaphore>> = Mutex::new(BTreeMap::new());
static SEMAPHORE_COUNT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn release_global_semaphore(cs: usize) {
    if SEMAPHORE_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut owners = defer_lock(&GLOBAL_SEMAPHORES);
    let old = owners.remove(&cs);
    SEMAPHORE_COUNT.store(owners.len(), Ordering::Release);
    drop(owners);
    drop(old);
}

pub unsafe extern "win64" fn MakeCriticalSectionGlobal(cs: *mut crate::sync::CriticalSection) {
    let base = cs.cast::<u8>();
    let Ok(bytes) = guest::read::<40>(base) else {
        guest::fail(err::ERROR_NOACCESS);
        return;
    };
    if !guest::writable(base, 40) {
        guest::fail(err::ERROR_NOACCESS);
        return;
    }
    let debug = usize::from_le_bytes(bytes[..8].try_into().unwrap());
    let prior = usize::from_le_bytes(bytes[24..32].try_into().unwrap());
    let mut owners = defer_lock(&GLOBAL_SEMAPHORES);
    if prior != 0
        && owners
            .get(&(cs as usize))
            .is_some_and(|o| o.handle == prior && o.matches())
    {
        return;
    }
    if (debug != 0 && debug != usize::MAX) || prior != 0 {
        // An external debug block or semaphore is not owned by this
        // implementation. Do not close or free guest-provided pointers.
        guest::fail(err::ERROR_NOT_SUPPORTED);
        return;
    }
    let object = Arc::new(Semaphore::new(0, 1, None));
    let owned = OwnedSemaphore {
        object: Arc::downgrade(&object),
        handle: handles::insert(object) as usize,
    };
    if guest::write(base, &0usize.to_le_bytes())
        .and_then(|_| guest::write(base.wrapping_add(24), &owned.handle.to_le_bytes()))
        .is_err()
    {
        guest::fail(err::ERROR_NOACCESS);
        return;
    }
    let old = owners.insert(cs as usize, owned);
    SEMAPHORE_COUNT.store(owners.len(), Ordering::Release);
    drop(owners);
    drop(old);
}

// Pin the current user's guest root across a matching pair. Profile
// functions still use the ordinary guest win.ini for unmapped sections.
static PROFILE_ROOT: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn OpenProfileUserMapping() -> BOOL {
    let mut key = null_mut();
    let code = crate::advapi32::RegOpenCurrentUser(0x20019, &mut key);
    if code != 0 {
        return guest::fail(code);
    }
    if PROFILE_ROOT
        .compare_exchange(0, key as usize, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        crate::advapi32::RegCloseKey(key);
    }
    TRUE
}

pub unsafe extern "win64" fn CloseProfileUserMapping() -> BOOL {
    let key = PROFILE_ROOT.swap(0, Ordering::AcqRel);
    if key == 0 {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    }
    let code = crate::advapi32::RegCloseKey(key as HANDLE);
    if code == 0 {
        TRUE
    } else {
        guest::fail(code)
    }
}

pub unsafe extern "win64" fn IsEnclaveTypeSupported(kind: u32) -> BOOL {
    // No SGX, SGX2, VBS or VBS basic execution environment is exposed.
    log::debug!("IsEnclaveTypeSupported({kind:#x}): no guest enclave provider");
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn TermsrvAppInstallMode() -> BOOL {
    // The local, single-user guest has no Terminal Server install mode.
    FALSE
}

pub unsafe extern "win64" fn SetTermsrvAppInstallMode(install: BOOL) -> u32 {
    if install != FALSE {
        guest::fail(err::ERROR_NOT_SUPPORTED);
    }
    // Wine kernel32/version.c documents a zero result on client Windows.
    TermsrvAppInstallMode() as u32
}

pub unsafe extern "win64" fn RegisterServiceProcess(pid: u32, kind: u32) -> u32 {
    if kind > 1 || (pid != 0 && pid != super::process::GetCurrentProcessId()) {
        return guest::fail(err::ERROR_INVALID_PARAMETER) as u32;
    }
    // Win9x logoff survival does not exist in this NT guest.
    guest::fail(err::ERROR_NOT_SUPPORTED) as u32
}

// Boundary descriptors are opaque guest objects. Only the default
// boundary is available, since this guest has no AppContainer SID.
struct Boundary {
    name: Vec<u16>,
}

impl KObject for Boundary {
    fn type_name(&self) -> &'static str {
        "BoundaryDescriptor"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

unsafe fn boundary(name: *const u8, wide: bool, flags: u32) -> HANDLE {
    let fail = |e| {
        guest::fail(e);
        null_mut()
    };
    if flags & !1 != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if flags == 1 {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let name = match guest::text(name, wide, 32768) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let descriptor = Boundary { name };
    if descriptor.name.is_empty() || descriptor.name.contains(&92) {
        return fail(err::ERROR_INVALID_NAME);
    }
    handles::insert(Arc::new(descriptor))
}

pub unsafe extern "win64" fn CreateBoundaryDescriptorW(name: *const u16, flags: u32) -> HANDLE {
    boundary(name.cast(), true, flags)
}

pub unsafe extern "win64" fn CreateBoundaryDescriptorA(name: *const u8, flags: u32) -> HANDLE {
    boundary(name, false, flags)
}

// Invalidate process-local shell application compatibility lookups, never
// the persistent user layer values that back them. Epoch publication
// avoids taking a registry or window lock from a loader callback.
static APPCOMPAT_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn appcompat_epoch() -> u64 {
    APPCOMPAT_EPOCH.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn BaseFlushAppcompatCache() -> BOOL {
    APPCOMPAT_EPOCH.fetch_add(1, Ordering::AcqRel);
    TRUE
}

// Wine 12.0-rc2 dlls/kernelbase/sync.c, Alexandre Julliard.
// Cache a borrowed process-lifetime directory. Revalidate its identity in
// case an application closes the borrowed handle and its slot gets reused.
type NamedRoot = (u32, usize, Weak<dyn KObject>);
static NAMED_ROOT: Mutex<Option<NamedRoot>> = Mutex::new(None);

pub unsafe extern "win64" fn BaseGetNamedObjectDirectory(out: *mut HANDLE) -> i32 {
    if !guest::writable(out, 8) {
        return 0xc0000005u32 as i32;
    }
    let session: u32 = crate::teb::field(crate::teb::peb(), crate::teb::peb_off::SESSION_ID);
    let mut cache = defer_lock(&NAMED_ROOT);
    if let Some((id, h, object)) = &*cache {
        if *id == session
            && handles::get(*h as HANDLE).is_some_and(|v| Weak::ptr_eq(&Arc::downgrade(&v), object))
        {
            out.write_unaligned(*h as HANDLE);
            return 0;
        }
    }
    let name: Vec<u16> = format!(r"\Sessions\{session}\BaseNamedObjects")
        .encode_utf16()
        .chain([0])
        .collect();
    let bytes = 2 * (name.len() - 1);
    let unicode = [bytes | ((bytes + 2) << 16), name.as_ptr() as usize];
    let attrs = [48, 0, unicode.as_ptr() as usize, 0, 0, 0];
    let mut h = null_mut();
    let status = crate::ntdll::NtOpenDirectoryObject(&mut h, 0x6, attrs.as_ptr().cast());
    if let Some(object) = handles::get(h) {
        *cache = Some((session, h as usize, Arc::downgrade(&object)));
    }
    out.write_unaligned(h);
    status
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    #[test]
    fn legacy_memory_calls_do_not_resize_or_clobber_last_error() {
        unsafe {
            let h = memory::LocalAlloc(0, 128);
            assert!(!h.is_null());
            let size = memory::LocalSize(h);
            crate::teb::set_last_error(0x12345678);
            assert_eq!(LocalShrink(h, 1), 0);
            assert_eq!(GlobalCompact(1), 0);
            assert_eq!(LocalCompact(u32::MAX), 0);
            assert_eq!(crate::teb::last_error(), 0x12345678);
            assert_eq!(memory::LocalSize(h), size);
            assert!(memory::LocalFree(h).is_null());
            assert_eq!(SetCPGlobal(65001), super::super::string::GetACP());
        }
    }

    #[test]
    fn legacy_provider_slots_survive_duplication_and_retire_on_close() {
        unsafe {
            let h = CreateSocketHandle();
            assert_eq!(SetHandleContext(h, 0xaabbccdd), TRUE);
            let dup = ConvertToGlobalHandle(h);
            assert_eq!(GetHandleContext(h), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GetHandleContext(dup), 0xaabbccdd);
            assert!(handles::close(dup));
            assert_eq!(SetHandleContext(dup, 1), FALSE);
        }
    }

    #[test]
    fn global_section_deletes_only_its_own_handle_and_tolerates_address_reuse() {
        unsafe {
            let mut bytes = [0xccu8; 42];
            let ptr = bytes.as_mut_ptr().add(1);
            let section = ptr.cast::<crate::sync::CriticalSection>();
            let slot = ptr.add(24).cast::<HANDLE>();
            crate::sync::InitializeCriticalSection(section);
            MakeCriticalSectionGlobal(section);
            let owned = slot.read_unaligned();
            assert!(handles::get_as::<Semaphore>(owned).is_some());
            MakeCriticalSectionGlobal(section);
            assert_eq!(slot.read_unaligned(), owned);
            let duplicate = handles::duplicate(owned).unwrap();
            crate::sync::DeleteCriticalSection(section);
            assert!(handles::get_as::<Semaphore>(owned).is_none());
            assert!(handles::get_as::<Semaphore>(duplicate).is_some());
            crate::sync::InitializeCriticalSection(section);
            slot.write_unaligned(duplicate);
            crate::sync::DeleteCriticalSection(section);
            assert!(handles::close(duplicate));
            crate::sync::InitializeCriticalSection(section);
            MakeCriticalSectionGlobal(section);
            let owned = slot.read_unaligned();
            assert!(handles::close(owned));
            crate::sync::DeleteCriticalSection(section);
            assert_eq!((bytes[0], bytes[41]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn appcompat_flush_invalidates_cached_generations() {
        unsafe {
            let old = appcompat_epoch();
            crate::teb::set_last_error(0xabc);
            assert_eq!(BaseFlushAppcompatCache(), TRUE);
            assert_eq!(appcompat_epoch(), old.wrapping_add(1));
            assert_eq!(crate::teb::last_error(), 0xabc);
        }
    }

    #[test]
    fn named_object_root_is_borrowed_and_revalidated() {
        unsafe {
            let mut first = null_mut();
            let mut second = null_mut();
            assert_eq!(BaseGetNamedObjectDirectory(&mut first), 0);
            assert!(handles::get(first).is_some());
            assert_eq!(BaseGetNamedObjectDirectory(&mut second), 0);
            assert_eq!(first, second);
            assert!(handles::close(first));
            assert_eq!(BaseGetNamedObjectDirectory(&mut second), 0);
            assert!(handles::close(second));
            assert_eq!(
                BaseGetNamedObjectDirectory(null_mut()),
                0xc0000005u32 as i32
            );
        }
    }

    #[test]
    fn profile_root_lifetime_boundary_flags_and_quota() {
        unsafe {
            let mut bytes = 0;
            assert_eq!(GetSystemRegistryQuota(null_mut(), &mut bytes), TRUE);
            assert_eq!(bytes as usize, crate::advapi32::guest_registry_bytes());
            assert_eq!(OpenProfileUserMapping(), TRUE);
            assert_eq!(CloseProfileUserMapping(), TRUE);
            assert_eq!(CloseProfileUserMapping(), FALSE);
            let name = b"private\0".as_ptr();
            let h = CreateBoundaryDescriptorA(name, 0);
            assert_eq!(
                handles::get_as::<Boundary>(h).unwrap().name,
                "private".encode_utf16().collect::<Vec<_>>()
            );
            assert!(handles::close(h));
            assert!(CreateBoundaryDescriptorA(name, 2).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
