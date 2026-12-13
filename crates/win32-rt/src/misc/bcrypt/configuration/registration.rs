//! User-mode CNG registration via the Win64 CRYPT_PROVIDER_REG layout.
//! The only provider image implemented here is bcryptprimitives.dll. Guest
//! registrations can expose subsets of its operations under additional names.
//! The catalog never loads an image or edits the machine provider database.

use super::*;
use crate::kernel32::memory::inaccessible;
use crate::misc::bcrypt::STATUS_ACCESS_DENIED;
use crate::thread::defer_lock;
use std::sync::{Arc, Mutex};

const STATUS_OBJECT_NAME_COLLISION: i32 = 0xc000_0035u32 as i32;
const CRYPT_OVERWRITE: u32 = 1;
static REGISTERED: Mutex<Vec<Arc<Registration>>> = Mutex::new(Vec::new());

#[derive(Debug)]
pub(in super::super) struct Registration {
    pub(in super::super) name: String,
    aliases: Vec<String>,
    interfaces: Vec<(u32, Vec<&'static str>)>,
}

impl Registration {
    fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    fn matches(&self, name: &str) -> bool {
        self.names().any(|n| n.eq_ignore_ascii_case(name))
    }

    pub(in super::super) fn supports(&self, function: &str) -> bool {
        self.interfaces
            .iter()
            .flat_map(|(_, f)| f.iter())
            .any(|f| f.eq_ignore_ascii_case(function))
    }

    pub(super) fn registration(&self, interface: u32) -> Result<Reply, i32> {
        let Some((_, functions)) = self.interfaces.iter().find(|(id, _)| *id == interface) else {
            return Err(STATUS_NOT_FOUND);
        };
        let mut reply = Reply::new(32);
        reply.strings(
            0,
            &self.aliases.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let image = reply.object(16, 24);
        reply.string(image, PRIMITIVE_IMAGE);
        let entries = reply.vector(image + 8, 1);
        let reg = reply.object(entries, 24);
        reply.ulong(reg, interface);
        reply.strings(reg + 8, functions);
        Ok(reply)
    }
}

pub(in super::super) fn snapshot() -> Vec<Arc<Registration>> {
    defer_lock(&REGISTERED).clone()
}

pub(in super::super) fn find(name: &str) -> Option<Arc<Registration>> {
    defer_lock(&REGISTERED)
        .iter()
        .find(|reg| reg.matches(name))
        .cloned()
}

fn builtin(name: &str) -> bool {
    [
        MS_PRIMITIVE_PROVIDER,
        MS_SCHANNEL_PROVIDER,
        MS_KEY_STORAGE_PROVIDER,
    ]
    .iter()
    .any(|n| name.eq_ignore_ascii_case(n))
}

// Read fixed-size prefixes only after checking the entire range. Ignore
// alignment padding, including the bytes following each ULONG count.
unsafe fn fields(ptr: *const u8, size: usize) -> Result<(), i32> {
    if ptr.is_null() || inaccessible(ptr as usize, size, false).is_some() {
        Err(STATUS_INVALID_PARAMETER)
    } else {
        Ok(())
    }
}

unsafe fn pointer(ptr: *const u8, slot: usize) -> *const u8 {
    ptr.add(slot).cast::<*const u8>().read_unaligned()
}

unsafe fn array(header: *const u8, max: u32) -> Result<Vec<*const u8>, i32> {
    let count = header.cast::<u32>().read_unaligned();
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > max {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let entries = pointer(header, 8);
    fields(entries, count as usize * 8)?;
    Ok((0..count as usize)
        .map(|i| pointer(entries, i * 8))
        .collect())
}

unsafe fn read_registration(name: String, reg: *const u8) -> Result<Registration, i32> {
    fields(reg, 32)?;
    if !pointer(reg, 24).is_null() {
        return Err(STATUS_NOT_SUPPORTED); // kernel-mode image
    }
    let image = pointer(reg, 16);
    fields(image, 24)?;
    if !identifier(pointer(image, 0).cast())?.eq_ignore_ascii_case(PRIMITIVE_IMAGE) {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let mut entry = Registration {
        name,
        aliases: Vec::new(),
        interfaces: Vec::new(),
    };
    for alias in array(reg, 32)? {
        let alias = identifier(alias.cast())?;
        if builtin(&alias) {
            return Err(STATUS_ACCESS_DENIED);
        }
        if entry.matches(&alias) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        entry.aliases.push(alias);
    }
    for iface in array(image.add(8), BCRYPT_RNG_INTERFACE)? {
        fields(iface, 24)?;
        let class = iface.cast::<u32>().read_unaligned();
        if !(BCRYPT_CIPHER_INTERFACE..=BCRYPT_RNG_INTERFACE).contains(&class)
            || iface.add(4).cast::<u32>().read_unaligned() != 0
        {
            return Err(STATUS_NOT_SUPPORTED);
        }
        if entry.interfaces.iter().any(|(id, _)| *id == class) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let available = Context::Default.functions(class)?;
        let mut functions = Vec::new();
        for function in array(iface.add(8), available.len() as u32)? {
            let input = identifier(function.cast())?;
            let name = available
                .iter()
                .find(|s| s.eq_ignore_ascii_case(&input))
                .ok_or(STATUS_NOT_SUPPORTED)?;
            if functions.contains(name) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            functions.push(*name);
        }
        if functions.is_empty() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        entry.interfaces.push((class, functions));
    }
    if entry.interfaces.is_empty() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(entry)
}

pub unsafe extern "win64" fn BCryptRegisterProvider(
    provider: *const u16,
    flags: u32,
    reg: *const u8,
) -> i32 {
    if flags & !CRYPT_OVERWRITE != 0 || reg.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let name = match identifier(provider) {
        Err(status) => return status,
        Ok(name) => name,
    };
    if builtin(&name) {
        return STATUS_ACCESS_DENIED;
    }
    let entry = match read_registration(name, reg) {
        Err(status) => return status,
        Ok(entry) => Arc::new(entry),
    };
    {
        let mut catalog = defer_lock(&REGISTERED);
        let mut replace = None;
        for (index, existing) in catalog.iter().enumerate() {
            if (flags & CRYPT_OVERWRITE) != 0 && existing.name.eq_ignore_ascii_case(&entry.name) {
                replace = Some(index);
            } else if entry.names().any(|n| existing.matches(n)) {
                return STATUS_OBJECT_NAME_COLLISION;
            }
        }
        if let Some(index) = replace {
            catalog[index] = entry;
        } else {
            if catalog.len() >= 256 || catalog.try_reserve(1).is_err() {
                return STATUS_NO_MEMORY;
            }
            catalog.push(entry);
        }
    }
    custom::registration_changed();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BCryptUnregisterProvider(provider: *const u16) -> i32 {
    let name = match identifier(provider) {
        Err(status) => return status,
        Ok(name) => name,
    };
    if builtin(&name) {
        return STATUS_ACCESS_DENIED;
    }
    {
        let mut catalog = defer_lock(&REGISTERED);
        let Some(index) = catalog
            .iter()
            .position(|reg| reg.name.eq_ignore_ascii_case(&name))
        else {
            return STATUS_NOT_FOUND;
        };
        catalog.remove(index);
    }
    custom::registration_changed();
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::bcrypt::{
        BCryptCloseAlgorithmProvider, BCryptFreeBuffer, BCryptOpenAlgorithmProvider,
        BCRYPT_HASH_INTERFACE,
    };
    use crate::strings::to_wide_z as w;
    use std::ptr::null_mut;

    #[test]
    fn guest_registration_is_a_checked_snapshot_of_available_functions() {
        unsafe {
            let provider = w("Guest digest test");
            let mut alias = w("temporary alias");
            let image_name = w(PRIMITIVE_IMAGE);
            let function = w("SHA256");
            let mut storage = [0u8; 105];
            let reg = storage.as_mut_ptr().add(1);
            let image = reg.add(32);
            let iface = image.add(24);
            let slots = iface.add(24);
            for (index, value) in [
                alias.as_ptr().cast::<u8>(),
                iface.cast_const(),
                function.as_ptr().cast(),
            ]
            .into_iter()
            .enumerate()
            {
                slots
                    .add(index * 8)
                    .cast::<*const u8>()
                    .write_unaligned(value);
            }
            reg.cast::<u32>().write_unaligned(1);
            reg.add(8).cast::<*mut u8>().write_unaligned(slots);
            reg.add(16).cast::<*mut u8>().write_unaligned(image);
            image
                .cast::<*const u16>()
                .write_unaligned(image_name.as_ptr());
            image.add(8).cast::<u32>().write_unaligned(1);
            image
                .add(16)
                .cast::<*mut u8>()
                .write_unaligned(slots.add(8));
            iface.cast::<u32>().write_unaligned(BCRYPT_HASH_INTERFACE);
            iface.add(8).cast::<u32>().write_unaligned(1);
            iface
                .add(16)
                .cast::<*mut u8>()
                .write_unaligned(slots.add(16));
            assert_eq!(
                BCryptRegisterProvider(provider.as_ptr(), 2, reg),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(BCryptRegisterProvider(provider.as_ptr(), 0, reg), 0);
            assert_eq!(
                BCryptRegisterProvider(provider.as_ptr(), 0, reg),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert_eq!(BCryptRegisterProvider(provider.as_ptr(), 1, reg), 0);
            alias.fill(0);
            let alias = w("TEMPORARY alias");
            let mut h = null_mut();
            assert_eq!(
                BCryptOpenAlgorithmProvider(&mut h, w("AES").as_ptr(), alias.as_ptr(), 0),
                STATUS_NOT_FOUND
            );
            assert!(h.is_null());
            assert_eq!(
                BCryptOpenAlgorithmProvider(&mut h, function.as_ptr(), alias.as_ptr(), 0),
                0
            );
            let mut size = 0;
            let mut out = null_mut();
            assert_eq!(
                BCryptQueryProviderRegistration(
                    alias.as_ptr(),
                    1,
                    BCRYPT_HASH_INTERFACE,
                    &mut size,
                    &mut out
                ),
                0
            );
            assert_eq!(out.cast::<u32>().read_unaligned(), 1);
            assert_eq!(BCryptUnregisterProvider(provider.as_ptr()), 0);
            assert_eq!(
                BCryptUnregisterProvider(provider.as_ptr()),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                BCryptUnregisterProvider(w(MS_PRIMITIVE_PROVIDER).as_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(BCryptCloseAlgorithmProvider(h, 0), 0);
            BCryptFreeBuffer(out.cast());
            assert!(find("temporary alias").is_none());
        }
    }
}
