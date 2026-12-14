//! CNG configuration created by the guest, scoped to this runtime process.
//! No system registry, policy, provider registration or TLS state is changed.
//! Default and SSL are never writable. Only already implemented primitives
//! can be associated with a new context, and properties are opaque metadata.
//!
//! Wine 12.0-rc2, dlls/bcrypt/bcrypt_main.c (Copyright 2009 Henri Verbeet
//! for CodeWeavers), dlls/bcrypt/bcrypt.spec, dlls/ncrypt/ncrypt.spec (Wine
//! project authors), LGPL-2.1-or-later. Wine stubs these operations. Windows
//! SDK bcrypt.h and Microsoft Learn's BCryptAddContextFunction,
//! CRYPT_CONTEXT_CONFIG and CRYPT_CONTEXT_FUNCTION_CONFIG specify the two
//! kinds of exclusivity, priority reinsertion and Win64 layouts used here.

use super::*;
use crate::handles::{self, Event};
use crate::misc::bcrypt::STATUS_ACCESS_DENIED;
use crate::thread::defer_lock;
use crate::types::HANDLE;
use std::sync::{Arc, Mutex};

const CRYPT_EXCLUSIVE: u32 = 1;
const CRYPT_PRIORITY_BOTTOM: u32 = u32::MAX;
const STATUS_OBJECT_NAME_COLLISION: i32 = 0xc000_0035u32 as i32;

// This runtime's in-memory catalog has a bounded metadata budget. Include the
// fixed headers in the charge so that many empty values cannot bypass it.
const CATALOG_LIMIT: usize = 16 * 1024 * 1024;
const CLASS_COUNT: usize = (BCRYPT_KEY_DERIVATION_INTERFACE - BCRYPT_CIPHER_INTERFACE + 1) as usize;
type ResultStatus<T> = Result<T, i32>;

#[derive(Clone, PartialEq, Eq)]
struct Property {
    name: String,
    value: Arc<[u8]>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Function {
    name: &'static str,
    pub(super) flags: u32,
    // There is a single supported primitive provider. An explicit
    // association matters when the function has CRYPT_EXCLUSIVE set.
    pub(super) registered: bool,
    properties: Vec<Property>,
}

impl Function {
    fn available(&self) -> bool {
        self.registered || self.flags & CRYPT_EXCLUSIVE == 0
    }

    pub(super) fn write_properties(&self, reply: &mut Reply, entry: usize) {
        if self.properties.is_empty() {
            return;
        }
        let refs = reply.vector(entry + 24, self.properties.len());
        for (index, property) in self.properties.iter().enumerate() {
            let record = reply.object(refs + 8 * index, 24); // CRYPT_PROPERTY_REF
            reply.string(record, &property.name);
            reply.ulong(record + 8, property.value.len() as u32);
            if !property.value.is_empty() {
                let data = reply.object(record + 16, property.value.len());
                reply.bytes[data..data + property.value.len()].copy_from_slice(&property.value);
            }
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Profile {
    pub(super) name: String,
    pub(super) flags: u32,
    lists: [Vec<Function>; CLASS_COUNT],
}

fn class_index(interface: u32) -> ResultStatus<usize> {
    match interface {
        BCRYPT_CIPHER_INTERFACE..=BCRYPT_KEY_DERIVATION_INTERFACE => {
            Ok((interface - BCRYPT_CIPHER_INTERFACE) as usize)
        }
        NCRYPT_KEY_STORAGE_INTERFACE
        | NCRYPT_SCHANNEL_INTERFACE
        | NCRYPT_KEY_PROTECTION_INTERFACE => Err(STATUS_NOT_SUPPORTED),
        _ => Err(STATUS_INVALID_PARAMETER),
    }
}

impl Profile {
    fn size(&self) -> usize {
        let mut size = std::mem::size_of::<Self>() + self.name.len();
        for function in self.lists.iter().flatten() {
            size += std::mem::size_of::<Function>();
            for p in &function.properties {
                size += std::mem::size_of::<Property>() + p.name.len() + p.value.len();
            }
        }
        size
    }

    pub(super) fn functions(&self, interface: u32) -> ResultStatus<Vec<&'static str>> {
        Ok(self.lists[class_index(interface)?]
            .iter()
            .map(|f| f.name)
            .collect())
    }

    pub(super) fn function(&self, interface: u32, name: &str) -> Option<&Function> {
        self.lists[class_index(interface).ok()?]
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
    }

    fn function_mut(&mut self, interface: u32, name: &str) -> ResultStatus<&mut Function> {
        self.lists[class_index(interface)?]
            .iter_mut()
            .find(|f| f.name.eq_ignore_ascii_case(name))
            .ok_or(STATUS_NOT_FOUND)
    }

    pub(super) fn resolve(
        &self,
        interface: u32,
        wanted: Option<&str>,
    ) -> ResultStatus<Vec<&'static str>> {
        let list = &self.lists[class_index(interface)?];
        // CRYPT_EXCLUSIVE on a context requires an instance of this
        // interface here before resolving a default function in that class.
        if list.is_empty() && self.flags & CRYPT_EXCLUSIVE != 0 {
            return Err(STATUS_NOT_FOUND);
        }
        if let Some(name) = wanted {
            if let Some(f) = self.function(interface, name) {
                return if f.available() {
                    Ok(vec![f.name])
                } else {
                    Err(STATUS_NOT_FOUND)
                };
            }
            return Context::Default
                .functions(interface)?
                .into_iter()
                .find(|f| f.eq_ignore_ascii_case(name))
                .map(|f| vec![f])
                .ok_or(STATUS_NOT_FOUND);
        }
        if list.is_empty() {
            return Context::Default.functions(interface);
        }
        let functions: Vec<_> = list
            .iter()
            .filter(|f| f.available())
            .map(|f| f.name)
            .collect();
        if functions.is_empty() {
            Err(STATUS_NOT_FOUND)
        } else {
            Ok(functions)
        }
    }
}

// Snapshots share immutable property data. No lock is retained while reading
// guest addresses, assembling a result or allocating a guest heap buffer.
struct Catalog {
    contexts: Vec<Arc<Profile>>,
    bytes: usize,
    notifications: Vec<Notification>,
}

// The kernel handle table owns the Event. Save its object identity so a
// stale registration cannot signal an unrelated replacement. A duplicate
// does not own the original registration.
struct Notification {
    handle: usize,
    object_id: u64,
}

impl Notification {
    fn event(&self) -> Option<Arc<Event>> {
        handles::get_as::<Event>(self.handle as HANDLE)
            .filter(|event| event.obj_id() == self.object_id)
    }
}

impl Catalog {
    fn changed(&mut self) {
        // Serialize signaling with unregister. Event::set wakes waiters and
        // does not invoke guest code. The enclosing lock defers termination.
        self.notifications.retain(|notification| {
            let Some(event) = notification.event() else {
                return false;
            };
            event.set();
            true
        });
    }
}

static CATALOG: Mutex<Catalog> = Mutex::new(Catalog {
    contexts: Vec::new(),
    bytes: 0,
    notifications: Vec::new(),
});

pub(super) fn registration_changed() {
    defer_lock(&CATALOG).changed();
}

pub(super) fn snapshots() -> Vec<Arc<Profile>> {
    defer_lock(&CATALOG).contexts.clone()
}

pub(super) fn lookup(name: &str) -> ResultStatus<Arc<Profile>> {
    defer_lock(&CATALOG)
        .contexts
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(name))
        .cloned()
        .ok_or(STATUS_NOT_FOUND)
}

fn modify(name: &str, op: impl FnOnce(&mut Profile) -> ResultStatus<()>) -> ResultStatus<()> {
    let mut catalog = defer_lock(&CATALOG);
    let index = catalog
        .contexts
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(name))
        .ok_or(STATUS_NOT_FOUND)?;
    let current = &catalog.contexts[index];
    let mut next = (**current).clone();
    op(&mut next)?;
    if current.as_ref() == &next {
        return Ok(());
    }
    let bytes = catalog.bytes - current.size() + next.size();
    if bytes > CATALOG_LIMIT {
        return Err(STATUS_NO_MEMORY);
    }
    catalog.contexts[index] = Arc::new(next);
    catalog.bytes = bytes;
    catalog.changed();
    Ok(())
}

fn status(operation: impl FnOnce() -> ResultStatus<()>) -> i32 {
    match operation() {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

unsafe fn writable_name(table: u32, context: *const u16) -> ResultStatus<String> {
    local_table(table)?;
    let name = identifier(context)?;
    if CONTEXTS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(&name))
    {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(name)
}

unsafe fn flags(config: *const u8) -> ResultStatus<u32> {
    if config.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let flags = config.cast::<u32>().read_unaligned();
    let reserved = config.add(4).cast::<u32>().read_unaligned();
    // CRYPT_OVERRIDE is for enterprise-wide configuration only.
    if flags & !CRYPT_EXCLUSIVE != 0 || reserved != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(flags)
}

// bcrypt.h uses a HANDLE* and a HANDLE for its user-mode ABI. The PRKEVENT
// variant in the kernel-mode section is a different contract.
pub unsafe extern "win64" fn BCryptRegisterConfigChangeNotify(out: *mut HANDLE) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let event = Arc::new(Event::new(true, false, None));
    let object_id = event.obj_id();
    let handle = {
        let mut catalog = defer_lock(&CATALOG);
        catalog.notifications.retain(|n| n.event().is_some());
        if catalog.notifications.try_reserve(1).is_err() {
            return STATUS_NO_MEMORY;
        }
        let handle = handles::insert(event);
        catalog.notifications.push(Notification {
            handle: handle as usize,
            object_id,
        });
        handle
    };
    out.write_unaligned(handle);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BCryptUnregisterConfigChangeNotify(handle: HANDLE) -> i32 {
    let mut catalog = defer_lock(&CATALOG);
    let Some(index) = catalog
        .notifications
        .iter()
        .position(|n| n.handle == handle as usize)
    else {
        return STATUS_INVALID_PARAMETER;
    };
    if catalog.notifications[index].event().is_none() {
        catalog.notifications.swap_remove(index);
        return STATUS_INVALID_PARAMETER;
    }
    if !handles::close(handle) {
        // A failed close on a still-live, protected event leaves its
        // registration intact, even if the caller has just removed protection.
        if catalog.notifications[index].event().is_some() {
            return STATUS_ACCESS_DENIED;
        }
        catalog.notifications.swap_remove(index);
        return STATUS_INVALID_PARAMETER;
    }
    catalog.notifications.swap_remove(index);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BCryptCreateContext(
    table: u32,
    context: *const u16,
    config: *const u8,
) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let flags = if config.is_null() { 0 } else { flags(config)? };
        let mut catalog = defer_lock(&CATALOG);
        if catalog
            .contexts
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&name))
        {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        let profile = Profile {
            name,
            flags,
            ..Profile::default()
        };
        let bytes = catalog.bytes + profile.size();
        if bytes > CATALOG_LIMIT {
            return Err(STATUS_NO_MEMORY);
        }
        catalog.contexts.push(Arc::new(profile));
        catalog.bytes = bytes;
        catalog.changed();
        Ok(())
    })
}

pub unsafe extern "win64" fn BCryptDeleteContext(table: u32, context: *const u16) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let mut catalog = defer_lock(&CATALOG);
        let index = catalog
            .contexts
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(&name))
            .ok_or(STATUS_NOT_FOUND)?;
        let removed = catalog.contexts.remove(index);
        catalog.bytes -= removed.size();
        catalog.changed();
        Ok(())
    })
}

pub unsafe extern "win64" fn BCryptConfigureContext(
    table: u32,
    context: *const u16,
    config: *const u8,
) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let flags = flags(config)?;
        modify(&name, |c| {
            c.flags = flags;
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn BCryptConfigureContextFunction(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    config: *const u8,
) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let function = identifier(function)?;
        let flags = flags(config)?;
        modify(&name, |c| {
            c.function_mut(interface, &function)?.flags = flags;
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn BCryptAddContextFunction(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    position: u32,
) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let index = class_index(interface)?;
        let canonical = Context::Default.function(interface, function)?;
        modify(&name, |c| {
            let list = &mut c.lists[index];
            let row = match list.iter().position(|f| f.name == canonical) {
                Some(i) => list.remove(i),
                None => Function {
                    name: canonical,
                    flags: 0,
                    registered: false,
                    properties: Vec::new(),
                },
            };
            let position = match position {
                CRYPT_PRIORITY_BOTTOM => list.len(),
                n if n as usize <= list.len() => n as usize,
                _ => return Err(STATUS_INVALID_PARAMETER),
            };
            list.insert(position, row);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn BCryptRemoveContextFunction(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let function = identifier(function)?;
        let index = class_index(interface)?;
        modify(&name, |c| {
            let list = &mut c.lists[index];
            let i = list
                .iter()
                .position(|f| f.name.eq_ignore_ascii_case(&function))
                .ok_or(STATUS_NOT_FOUND)?;
            list.remove(i);
            Ok(())
        })
    })
}

unsafe fn provider_binding(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    provider: *const u16,
    position: Option<u32>,
) -> ResultStatus<()> {
    let name = writable_name(table, context)?;
    let function = identifier(function)?;
    if !identifier(provider)?.eq_ignore_ascii_case(MS_PRIMITIVE_PROVIDER) {
        return Err(STATUS_NOT_FOUND);
    }
    if !matches!(position, None | Some(0 | CRYPT_PRIORITY_BOTTOM)) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    modify(&name, |c| {
        let row = c.function_mut(interface, &function)?;
        if position.is_none() && !row.registered {
            return Err(STATUS_NOT_FOUND);
        }
        row.registered = position.is_some();
        Ok(())
    })
}

pub unsafe extern "win64" fn BCryptAddContextFunctionProvider(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    provider: *const u16,
    position: u32,
) -> i32 {
    status(|| {
        provider_binding(
            table,
            context,
            interface,
            function,
            provider,
            Some(position),
        )
    })
}

pub unsafe extern "win64" fn BCryptRemoveContextFunctionProvider(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    provider: *const u16,
) -> i32 {
    status(|| provider_binding(table, context, interface, function, provider, None))
}

pub unsafe extern "win64" fn BCryptSetContextFunctionProperty(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    property: *const u16,
    length: u32,
    value: *const u8,
) -> i32 {
    status(|| {
        let name = writable_name(table, context)?;
        let function = identifier(function)?;
        let property = identifier(property)?;
        if length > 0 && value.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if length as usize >= CATALOG_LIMIT {
            return Err(STATUS_NO_MEMORY);
        }
        class_index(interface)?;
        if lookup(&name)?.function(interface, &function).is_none() {
            return Err(STATUS_NOT_FOUND);
        }
        let data: Arc<[u8]> = if length == 0 {
            Arc::from([])
        } else {
            Arc::from(std::slice::from_raw_parts(value, length as usize))
        };
        modify(&name, |c| {
            let row = c.function_mut(interface, &function)?;
            if let Some(entry) = row
                .properties
                .iter_mut()
                .find(|p| p.name.eq_ignore_ascii_case(&property))
            {
                entry.value = data;
            } else {
                row.properties.push(Property {
                    name: property,
                    value: data,
                });
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn BCryptQueryContextFunctionProperty(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    property: *const u16,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let context = Context::lookup(table, context)?;
        let function = context.function(interface, function)?;
        let property = identifier(property)?;
        let data = context
            .entry(interface, function)
            .and_then(|f| {
                f.properties
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(&property))
            })
            .ok_or(STATUS_NOT_FOUND)?;
        Ok(Reply {
            bytes: data.value.to_vec(),
            pointers: Vec::new(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::bcrypt::{BCryptFreeBuffer, BCRYPT_HASH_INTERFACE as HASH};
    use crate::strings::{from_wide, to_wide_z as w};
    use std::ptr::{null, null_mut};

    // A failed assertion must not leave an extra context in later tests.
    struct Temporary(Vec<u16>);

    impl Temporary {
        fn create(name: &str) -> Self {
            let name = w(name);
            assert_eq!(
                unsafe { BCryptCreateContext(CRYPT_LOCAL, name.as_ptr(), null()) },
                STATUS_SUCCESS
            );
            Self(name)
        }

        fn id(&self) -> *const u16 {
            self.0.as_ptr()
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            unsafe {
                BCryptDeleteContext(CRYPT_LOCAL, self.id());
            }
        }
    }

    unsafe fn link(array: *mut u8, offset: usize) -> *mut u8 {
        array.add(offset).cast::<*mut u8>().read_unaligned()
    }

    unsafe fn list(header: *mut u8) -> Vec<String> {
        let count = header.cast::<u32>().read_unaligned() as usize;
        let array = link(header, 8);
        assert_eq!(array.is_null(), count == 0);
        (0..count)
            .map(|n| from_wide(link(array, n * 8).cast()))
            .collect()
    }

    unsafe fn hashes(name: *const u16) -> Vec<String> {
        let mut size = 0;
        let mut out = null_mut();
        assert_eq!(
            BCryptEnumContextFunctions(CRYPT_LOCAL, name, HASH, &mut size, &mut out),
            STATUS_SUCCESS
        );
        let result = list(out);
        BCryptFreeBuffer(out.cast());
        result
    }

    #[test]
    fn manual_reset_notifications_follow_commits_and_ignore_foreign_handles() {
        unsafe {
            let mut slot = [0xa5u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                BCryptRegisterConfigChangeNotify(null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(BCryptRegisterConfigChangeNotify(out), STATUS_SUCCESS);
            let handle = out.read_unaligned();
            assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
            let event = handles::get_as::<Event>(handle).unwrap();
            assert!(event.manual_reset && event.name.is_none() && !event.diag_state().0);
            let mut other = null_mut();
            assert_eq!(BCryptRegisterConfigChangeNotify(&mut other), STATUS_SUCCESS);
            let second = handles::get_as::<Event>(other).unwrap();
            assert_ne!(handle, other);
            let duplicate = handles::duplicate(handle).unwrap();
            assert_eq!(
                BCryptUnregisterConfigChangeNotify(duplicate),
                STATUS_INVALID_PARAMETER
            );
            assert!(handles::get_as::<Event>(duplicate).is_some());

            let ctx = Temporary::create("NotificationChecks");
            assert!(event.diag_state().0 && second.diag_state().0);
            event.reset();
            second.reset();
            let add = |name: &str| {
                BCryptAddContextFunction(CRYPT_LOCAL, ctx.id(), HASH, w(name).as_ptr(), 0)
            };
            assert_eq!(add("AES"), STATUS_NOT_FOUND);
            assert!(!event.diag_state().0 && !second.diag_state().0);
            assert_eq!(add("SHA256"), STATUS_SUCCESS);
            assert!(event.diag_state().0 && second.diag_state().0);
            event.reset();
            second.reset();
            assert_eq!(add("SHA256"), STATUS_SUCCESS);
            assert!(!event.diag_state().0 && !second.diag_state().0);
            assert_eq!(BCryptUnregisterConfigChangeNotify(handle), STATUS_SUCCESS);
            assert_eq!(
                BCryptUnregisterConfigChangeNotify(handle),
                STATUS_INVALID_PARAMETER
            );
            drop(ctx);
            assert!(!event.diag_state().0 && second.diag_state().0);
            assert!(handles::close(duplicate));
            assert!(handles::close(other));
            assert_eq!(
                BCryptUnregisterConfigChangeNotify(other),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn unregister_serializes_with_writes_and_releases_only_the_owned_event() {
        unsafe {
            let context = Temporary::create("ConcurrentNotificationChecks");
            let set_flags = |value: u32| {
                BCryptConfigureContext(CRYPT_LOCAL, context.id(), [value, 0].as_ptr().cast())
            };
            let mut observer = null_mut();
            assert_eq!(
                BCryptRegisterConfigChangeNotify(&mut observer),
                STATUS_SUCCESS
            );
            let observed = handles::get_as::<Event>(observer).unwrap();
            for _ in 0..8 {
                let mut handle = null_mut();
                assert_eq!(
                    BCryptRegisterConfigChangeNotify(&mut handle),
                    STATUS_SUCCESS
                );
                let duplicate = handles::duplicate(handle).unwrap();
                let event = handles::get_as::<Event>(duplicate).unwrap();
                observed.reset();
                let bits = handle as usize;
                let gate = std::sync::Barrier::new(3);
                let unregister = || {
                    gate.wait();
                    BCryptUnregisterConfigChangeNotify(bits as HANDLE)
                };
                let mut results = std::thread::scope(|threads| {
                    let a = threads.spawn(unregister);
                    let b = threads.spawn(unregister);
                    gate.wait();
                    assert_eq!(set_flags(CRYPT_EXCLUSIVE), STATUS_SUCCESS);
                    [a.join().unwrap(), b.join().unwrap()]
                });
                results.sort_unstable();
                assert_eq!(results, [STATUS_INVALID_PARAMETER, STATUS_SUCCESS]);
                assert!(observed.diag_state().0);
                assert!(handles::get_as::<Event>(handle).is_none());
                // The first write may race unregister. This later one must
                // reach only the surviving independent subscription.
                event.reset();
                observed.reset();
                assert_eq!(set_flags(0), STATUS_SUCCESS);
                assert!(!event.diag_state().0 && observed.diag_state().0);
                assert!(handles::close(duplicate));
            }
            assert_eq!(BCryptUnregisterConfigChangeNotify(observer), STATUS_SUCCESS);
            assert!(handles::get_as::<Event>(observer).is_none());
        }
    }

    #[test]
    fn invalid_protected_and_prematurely_closed_notification_handles() {
        unsafe {
            let context = Temporary::create("NotificationOwnership");
            let foreign = handles::insert(Arc::new(Event::new(true, false, None)));
            for handle in [null_mut(), usize::MAX as HANDLE, foreign] {
                assert_eq!(
                    BCryptUnregisterConfigChangeNotify(handle),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert!(handles::close(foreign));
            let mut handle = null_mut();
            assert_eq!(
                BCryptRegisterConfigChangeNotify(&mut handle),
                STATUS_SUCCESS
            );
            let event = handles::get_as::<Event>(handle).unwrap();
            let protect = handles::HANDLE_FLAG_PROTECT_FROM_CLOSE;
            assert!(handles::set_flags(handle, protect, protect));
            assert_eq!(
                BCryptUnregisterConfigChangeNotify(handle),
                STATUS_ACCESS_DENIED
            );
            assert!(handles::set_flags(handle, protect, 0));
            let sha = w("SHA256");
            assert_eq!(
                BCryptAddContextFunction(CRYPT_LOCAL, context.id(), HASH, sha.as_ptr(), 0),
                STATUS_SUCCESS
            );
            assert!(event.diag_state().0);
            event.reset();
            let alias = handles::duplicate(handle).unwrap();
            assert!(handles::close(handle));
            drop(context);
            assert!(!event.diag_state().0);
            assert!(handles::close(alias));
            assert_eq!(
                BCryptUnregisterConfigChangeNotify(handle),
                STATUS_INVALID_PARAMETER
            );
            assert!(!defer_lock(&CATALOG)
                .notifications
                .iter()
                .any(|n| n.handle == handle as usize));
        }
    }

    #[test]
    fn builtins_and_nonlocal_configuration_never_change() {
        unsafe {
            let cfg = [1u32, 0];
            let cfg = cfg.as_ptr().cast();
            let sha = w("SHA256");
            let provider = w(MS_PRIMITIVE_PROVIDER);
            let key = w("Tag");
            let value = [1u8];
            let before = hashes(w("Default").as_ptr());
            for name in ["dEfAuLt", "ssL"] {
                let name = w(name);
                let ctx = name.as_ptr();
                let f = sha.as_ptr();
                let p = provider.as_ptr();
                assert_eq!(
                    BCryptCreateContext(CRYPT_LOCAL, ctx, cfg),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(BCryptDeleteContext(CRYPT_LOCAL, ctx), STATUS_ACCESS_DENIED);
                assert_eq!(
                    BCryptConfigureContext(CRYPT_LOCAL, ctx, cfg),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(
                    BCryptConfigureContextFunction(CRYPT_LOCAL, ctx, HASH, f, cfg),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(
                    BCryptAddContextFunction(CRYPT_LOCAL, ctx, HASH, f, 0),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(
                    BCryptRemoveContextFunction(CRYPT_LOCAL, ctx, HASH, f),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(
                    BCryptAddContextFunctionProvider(CRYPT_LOCAL, ctx, HASH, f, p, 0),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(
                    BCryptRemoveContextFunctionProvider(CRYPT_LOCAL, ctx, HASH, f, p),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(
                    BCryptSetContextFunctionProperty(
                        CRYPT_LOCAL,
                        ctx,
                        HASH,
                        f,
                        key.as_ptr(),
                        1,
                        value.as_ptr()
                    ),
                    STATUS_ACCESS_DENIED
                );
            }
            assert_eq!(hashes(w("Default").as_ptr()), before);
            let name = w("ScopeCheck");
            for (table, error) in [
                (0, STATUS_INVALID_PARAMETER),
                (CRYPT_DOMAIN, STATUS_NOT_SUPPORTED),
            ] {
                assert_eq!(BCryptCreateContext(table, name.as_ptr(), cfg), error);
                assert_eq!(BCryptDeleteContext(table, name.as_ptr()), error);
            }
            assert_eq!(
                BCryptDeleteContext(CRYPT_LOCAL, name.as_ptr()),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                BCryptCreateContext(CRYPT_LOCAL, null(), cfg),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                BCryptCreateContext(CRYPT_LOCAL, [0xD800, 0].as_ptr(), cfg),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                BCryptCreateContext(CRYPT_LOCAL, [65u16; 512].as_ptr(), cfg),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn context_lifetime_unaligned_configuration_and_snapshot_ownership() {
        unsafe {
            let mut raw = [0x55; 10];
            let cfg = raw.as_mut_ptr().add(1);
            cfg.cast::<u64>().write_unaligned(CRYPT_EXCLUSIVE as u64);
            let mut text = vec![0x33];
            text.extend(wide_bytes("Guest-Δ"));
            let name = text.as_ptr().add(1).cast::<u16>();
            assert_eq!(BCryptCreateContext(CRYPT_LOCAL, name, cfg), STATUS_SUCCESS);
            let guard = Temporary(w("gUEST-Δ"));
            let ctx = guard.id();
            assert_eq!(
                BCryptCreateContext(CRYPT_LOCAL, ctx, null()),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert!(hashes(ctx).is_empty());
            let mut size = 8;
            let mut out = cfg;
            cfg.cast::<u64>().write_unaligned(0);
            assert_eq!(
                BCryptQueryContextConfiguration(CRYPT_LOCAL, ctx, &mut size, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(cfg.cast::<u64>().read_unaligned(), 1);
            assert_eq!((raw[0], raw[9]), (0x55, 0x55));
            assert_eq!(
                BCryptConfigureContext(CRYPT_LOCAL, ctx, null()),
                STATUS_INVALID_PARAMETER
            );
            for invalid in [2u64, 0x10000, 1u64 << 32] {
                cfg.cast::<u64>().write_unaligned(invalid);
                assert_eq!(
                    BCryptConfigureContext(CRYPT_LOCAL, ctx, cfg),
                    STATUS_INVALID_PARAMETER
                );
            }
            let mut refs = null_mut();
            let sha = w("SHA256");
            let resolve = |size, out| {
                BCryptResolveProviders(ctx, HASH, sha.as_ptr(), null(), CRYPT_UM, 0, size, out)
            };
            assert_eq!(resolve(&mut size, &mut refs), STATUS_NOT_FOUND);
            cfg.cast::<u64>().write_unaligned(0);
            assert_eq!(
                BCryptConfigureContext(CRYPT_LOCAL, ctx, cfg),
                STATUS_SUCCESS
            );
            assert_eq!(resolve(&mut size, &mut refs), STATUS_SUCCESS);
            BCryptFreeBuffer(refs.cast());
            let mut all = null_mut();
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, &mut size, &mut all),
                STATUS_SUCCESS
            );
            assert_eq!(BCryptDeleteContext(CRYPT_LOCAL, ctx), STATUS_SUCCESS);
            assert_eq!(BCryptDeleteContext(CRYPT_LOCAL, ctx), STATUS_NOT_FOUND);
            assert_eq!(
                BCryptQueryContextConfiguration(CRYPT_LOCAL, ctx, &mut size, &mut out),
                STATUS_NOT_FOUND
            );
            assert!(list(all).iter().any(|n| n == "Guest-Δ"));
            BCryptFreeBuffer(all.cast());
            all = null_mut();
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, &mut size, &mut all),
                STATUS_SUCCESS
            );
            assert!(!list(all).iter().any(|n| n == "Guest-Δ"));
            BCryptFreeBuffer(all.cast());
        }
    }

    #[test]
    fn priority_reinsertion_preserves_function_configuration_and_provider_filtering() {
        unsafe {
            let guard = Temporary::create("PriorityChecks");
            let ctx = guard.id();
            let add = |name: &str, pos| {
                BCryptAddContextFunction(CRYPT_LOCAL, ctx, HASH, w(name).as_ptr(), pos)
            };
            assert_eq!(add("AES", 0), STATUS_NOT_FOUND);
            for interface in [NCRYPT_KEY_STORAGE_INTERFACE, NCRYPT_SCHANNEL_INTERFACE] {
                assert_eq!(
                    BCryptAddContextFunction(CRYPT_LOCAL, ctx, interface, w("SHA256").as_ptr(), 0),
                    STATUS_NOT_SUPPORTED
                );
            }
            assert_eq!(add("SHA512", 0), 0);
            assert_eq!(add("sha256", 0), 0);
            assert_eq!(add("SHA384", 1), 0);
            assert_eq!(hashes(ctx), ["SHA256", "SHA384", "SHA512"]);
            assert_eq!(add("SHA384", 4), STATUS_INVALID_PARAMETER);
            assert_eq!(hashes(ctx), ["SHA256", "SHA384", "SHA512"]);
            let sha = w("SHA256");
            let f = sha.as_ptr();
            let cfg = [CRYPT_EXCLUSIVE, 0];
            assert_eq!(
                BCryptConfigureContextFunction(CRYPT_LOCAL, ctx, HASH, f, cfg.as_ptr().cast()),
                0
            );
            let mut size = 0;
            let mut out = null_mut();
            let providers = |size, out| {
                BCryptEnumContextFunctionProviders(CRYPT_LOCAL, ctx, HASH, f, size, out)
            };
            assert_eq!(providers(&mut size, &mut out), STATUS_SUCCESS);
            assert!(list(out).is_empty());
            BCryptFreeBuffer(out.cast());
            out = null_mut();
            let resolve = |name, flags, size, out| {
                BCryptResolveProviders(ctx, HASH, name, null(), CRYPT_UM, flags, size, out)
            };
            assert_eq!(resolve(f, 0, &mut size, &mut out), STATUS_NOT_FOUND);
            assert_eq!(resolve(null(), 0, &mut size, &mut out), STATUS_SUCCESS);
            assert_eq!(from_wide(link(link(link(out, 8), 0), 8).cast()), "SHA384");
            BCryptFreeBuffer(out.cast());
            out = null_mut();
            let provider = w(MS_PRIMITIVE_PROVIDER);
            let p = provider.as_ptr();
            assert_eq!(
                BCryptAddContextFunctionProvider(
                    CRYPT_LOCAL,
                    ctx,
                    HASH,
                    f,
                    w("unknown").as_ptr(),
                    0
                ),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                BCryptAddContextFunctionProvider(CRYPT_LOCAL, ctx, HASH, f, p, 9),
                STATUS_INVALID_PARAMETER
            );
            for pos in [0, CRYPT_PRIORITY_BOTTOM] {
                assert_eq!(
                    BCryptAddContextFunctionProvider(CRYPT_LOCAL, ctx, HASH, f, p, pos),
                    0
                );
            }
            assert_eq!(add("SHA256", CRYPT_PRIORITY_BOTTOM), 0);
            assert_eq!(hashes(ctx), ["SHA384", "SHA512", "SHA256"]);
            assert_eq!(providers(&mut size, &mut out), 0);
            assert_eq!(list(out), [MS_PRIMITIVE_PROVIDER]);
            BCryptFreeBuffer(out.cast());
            out = null_mut();
            assert_eq!(
                BCryptQueryContextFunctionConfiguration(
                    CRYPT_LOCAL,
                    ctx,
                    HASH,
                    f,
                    &mut size,
                    &mut out
                ),
                0
            );
            assert_eq!(out.cast::<u64>().read_unaligned(), 1);
            BCryptFreeBuffer(out.cast());
            out = null_mut();
            assert_eq!(resolve(null(), CRYPT_ALL_FUNCTIONS, &mut size, &mut out), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), 3);
            for (i, name) in hashes(ctx).iter().enumerate() {
                assert_eq!(from_wide(link(link(link(out, 8), 8 * i), 8).cast()), *name);
            }
            BCryptFreeBuffer(out.cast());
            out = null_mut();
            assert_eq!(
                BCryptRemoveContextFunctionProvider(CRYPT_LOCAL, ctx, HASH, f, p),
                0
            );
            assert_eq!(
                BCryptRemoveContextFunctionProvider(CRYPT_LOCAL, ctx, HASH, f, p),
                STATUS_NOT_FOUND
            );
            assert_eq!(resolve(f, 0, &mut size, &mut out), STATUS_NOT_FOUND);
            assert_eq!(BCryptRemoveContextFunction(CRYPT_LOCAL, ctx, HASH, f), 0);
            assert_eq!(
                BCryptRemoveContextFunction(CRYPT_LOCAL, ctx, HASH, f),
                STATUS_NOT_FOUND
            );
            assert_eq!(hashes(ctx), ["SHA384", "SHA512"]);
        }
    }

    #[test]
    fn property_bytes_are_owned_and_embedded_in_resolved_references() {
        unsafe {
            let guard = Temporary::create("PropertyChecks");
            let ctx = guard.id();
            let sha = w("SHA256");
            let f = sha.as_ptr();
            let prop = w("AppTag");
            let tag = prop.as_ptr();
            let set = |length, value| {
                BCryptSetContextFunctionProperty(CRYPT_LOCAL, ctx, HASH, f, tag, length, value)
            };
            let get = |size, out| {
                BCryptQueryContextFunctionProperty(
                    CRYPT_LOCAL,
                    ctx,
                    HASH,
                    f,
                    w("apptag").as_ptr(),
                    size,
                    out,
                )
            };
            let mut size = 777;
            let mut out = null_mut();
            assert_eq!(get(&mut size, &mut out), STATUS_NOT_FOUND);
            assert_eq!(set(0, null()), STATUS_NOT_FOUND);
            assert_eq!(BCryptAddContextFunction(CRYPT_LOCAL, ctx, HASH, f, 0), 0);
            assert_eq!(set(0, null()), 0);
            assert_eq!(get(&mut size, &mut out), 0);
            assert_eq!(size, 0);
            assert!(out.is_null());
            assert_eq!(set(1, null()), STATUS_INVALID_PARAMETER);
            let mut value = [1, 0, 255, 6, 3u8];
            assert_eq!(set(u32::MAX, value.as_ptr()), STATUS_NO_MEMORY);
            assert_eq!(set(5, value.as_ptr()), 0);
            value.fill(0);
            assert_eq!(get(&mut size, null_mut()), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(size, 5);
            let mut bytes = [0x55u8; 7];
            out = bytes.as_mut_ptr().add(1);
            size = 4;
            assert_eq!(get(&mut size, &mut out), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(bytes, [0x55; 7]);
            assert_eq!(size, 5);
            assert_eq!(get(&mut size, &mut out), 0);
            assert_eq!(bytes, [0x55, 1, 0, 255, 6, 3, 0x55]);
            out = null_mut();
            assert_eq!(get(&mut size, &mut out), 0);
            let snapshot = out;
            let next = [9, 8, 7, 6u8];
            assert_eq!(set(4, next.as_ptr()), 0);
            assert_eq!(
                BCryptSetContextFunctionProperty(
                    CRYPT_LOCAL,
                    ctx,
                    HASH,
                    f,
                    w("Empty").as_ptr(),
                    0,
                    null()
                ),
                0
            );
            assert_eq!(BCryptAddContextFunction(CRYPT_LOCAL, ctx, HASH, f, 0), 0);
            out = null_mut();
            assert_eq!(
                BCryptResolveProviders(ctx, 0, f, null(), CRYPT_UM, 0, &mut size, &mut out),
                0
            );
            let end = out.add(size as usize);
            let entry = link(link(out, 8), 0);
            assert_eq!(entry.add(24).cast::<u32>().read_unaligned(), 2);
            let props = link(entry, 32);
            let first = link(props, 0);
            let second = link(props, 8);
            let data = link(first, 16);
            assert!(data >= out && data.add(4) <= end);
            assert_eq!(BCryptRemoveContextFunction(CRYPT_LOCAL, ctx, HASH, f), 0);
            assert_eq!(BCryptAddContextFunction(CRYPT_LOCAL, ctx, HASH, f, 0), 0);
            let mut absent = null_mut();
            assert_eq!(get(&mut size, &mut absent), STATUS_NOT_FOUND);
            drop(guard);
            assert_eq!(from_wide(link(first, 0).cast()), "AppTag");
            assert_eq!(first.add(8).cast::<u32>().read_unaligned(), 4);
            assert_eq!(std::slice::from_raw_parts(data, 4), next);
            assert_eq!(from_wide(link(second, 0).cast()), "Empty");
            assert_eq!(second.add(8).cast::<u32>().read_unaligned(), 0);
            assert!(link(second, 16).is_null());
            assert_eq!(std::slice::from_raw_parts(snapshot, 5), [1, 0, 255, 6, 3]);
            BCryptFreeBuffer(snapshot.cast());
            BCryptFreeBuffer(out.cast());
        }
    }
}
