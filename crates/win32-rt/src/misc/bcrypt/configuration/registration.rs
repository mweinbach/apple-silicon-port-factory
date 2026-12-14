//! User-mode CNG registration via the Win64 CRYPT_PROVIDER_REG layout.
//! Built-in primitive subsets use `bcryptprimitives.dll` (interfaces 1..=6).
//! Guest-local CNG key-protector providers (`NCRYPT_KEY_PROTECTION_INTERFACE`,
//! `0x10004`) may register their own guest PE image name and protector rule
//! names; the catalog never loads an image or edits the machine database.

use super::*;
use crate::kernel32::memory::inaccessible;
use crate::misc::bcrypt::STATUS_ACCESS_DENIED;
use crate::thread::defer_lock;
use std::sync::{Arc, Mutex};

const STATUS_OBJECT_NAME_COLLISION: i32 = 0xc000_0035u32 as i32;
const CRYPT_OVERWRITE: u32 = 1;
const MAX_PROTECTOR_FUNCTIONS: u32 = 64;
const MAX_PROTECTOR_INTERFACES: u32 = 16;
static REGISTERED: Mutex<Vec<Arc<Registration>>> = Mutex::new(Vec::new());

#[derive(Debug)]
struct InterfaceEntry {
    id: u32,
    flags: u32,
    functions: Vec<String>,
}

#[derive(Debug)]
pub(in super::super) struct Registration {
    pub(in super::super) name: String,
    aliases: Vec<String>,
    image: String,
    interfaces: Vec<InterfaceEntry>,
}

impl Registration {
    fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    pub(super) fn matches(&self, name: &str) -> bool {
        self.names().any(|n| n.eq_ignore_ascii_case(name))
    }

    pub(super) fn image(&self) -> &str {
        &self.image
    }

    /// True only when this registration exposes `function` through the built-in
    /// BCrypt primitive interfaces (`1..=6`), never for key-protector (`0x10004`)
    /// registrations.
    pub(in super::super) fn supports(&self, function: &str) -> bool {
        self.interfaces
            .iter()
            .filter(|entry| (BCRYPT_CIPHER_INTERFACE..=BCRYPT_RNG_INTERFACE).contains(&entry.id))
            .flat_map(|entry| entry.functions.iter())
            .any(|f| f.eq_ignore_ascii_case(function))
    }

    pub(super) fn interface_functions(&self, interface: u32) -> Option<&[String]> {
        self.interfaces
            .iter()
            .find(|entry| entry.id == interface)
            .map(|entry| entry.functions.as_slice())
    }

    pub(super) fn match_interface_function(&self, interface: u32, function: &str) -> Option<&str> {
        self.interface_functions(interface)?
            .iter()
            .find(|f| f.eq_ignore_ascii_case(function))
            .map(String::as_str)
    }

    pub(super) fn registration(&self, interface: u32) -> Result<Reply, i32> {
        let Some(entry) = self.interfaces.iter().find(|entry| entry.id == interface) else {
            return Err(STATUS_NOT_FOUND);
        };
        let mut reply = Reply::new(32);
        reply.strings(
            0,
            &self.aliases.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let image = reply.object(16, 24);
        reply.string(image, &self.image);
        let entries = reply.vector(image + 8, 1);
        let reg = reply.object(entries, 24);
        reply.ulong(reg, interface);
        reply.ulong(reg + 4, entry.flags);
        let names: Vec<&str> = entry.functions.iter().map(String::as_str).collect();
        reply.strings(reg + 8, &names);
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

pub(super) fn has_interface_function(interface: u32, function: &str) -> bool {
    defer_lock(&REGISTERED)
        .iter()
        .any(|reg| reg.match_interface_function(interface, function).is_some())
}

pub(super) fn interface_functions(interface: u32) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for reg in defer_lock(&REGISTERED).iter() {
        if let Some(funcs) = reg.interface_functions(interface) {
            for f in funcs {
                if !out.iter().any(|existing| existing.eq_ignore_ascii_case(f)) {
                    out.push(f.clone());
                }
            }
        }
    }
    out
}

pub(super) fn interface_providers(interface: u32, function: &str) -> Vec<String> {
    defer_lock(&REGISTERED)
        .iter()
        .filter(|reg| reg.match_interface_function(interface, function).is_some())
        .map(|reg| reg.name.clone())
        .collect()
}

fn valid_guest_image_name(image: &str) -> bool {
    !image.is_empty()
        && !image.starts_with(r"\\")
        && !image.starts_with("//")
        && !image.chars().any(|c| (c as u32) < 0x20)
}

fn valid_protector_function_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| (c as u32) < 0x20)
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
    let image_name = identifier(pointer(image, 0).cast())?;
    let is_primitive = image_name.eq_ignore_ascii_case(PRIMITIVE_IMAGE);
    if !is_primitive && !valid_guest_image_name(&image_name) {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let mut entry = Registration {
        name,
        aliases: Vec::new(),
        image: if is_primitive {
            PRIMITIVE_IMAGE.to_owned()
        } else {
            image_name
        },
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
    if is_primitive {
        for iface in array(image.add(8), BCRYPT_RNG_INTERFACE)? {
            fields(iface, 24)?;
            let class = iface.cast::<u32>().read_unaligned();
            if !(BCRYPT_CIPHER_INTERFACE..=BCRYPT_RNG_INTERFACE).contains(&class)
                || iface.add(4).cast::<u32>().read_unaligned() != 0
            {
                return Err(STATUS_NOT_SUPPORTED);
            }
            if entry.interfaces.iter().any(|existing| existing.id == class) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let available = Context::Default.functions(class)?;
            let mut functions = Vec::new();
            for function in array(iface.add(8), available.len() as u32)? {
                let input = identifier(function.cast())?;
                let canon = available
                    .iter()
                    .find(|s| s.eq_ignore_ascii_case(&input))
                    .ok_or(STATUS_NOT_SUPPORTED)?;
                if functions.iter().any(|f: &String| f == canon) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                functions.push((*canon).to_owned());
            }
            if functions.is_empty() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            entry.interfaces.push(InterfaceEntry {
                id: class,
                flags: 0,
                functions,
            });
        }
    } else {
        for iface in array(image.add(8), MAX_PROTECTOR_INTERFACES)? {
            fields(iface, 24)?;
            let class = iface.cast::<u32>().read_unaligned();
            let iface_flags = iface.add(4).cast::<u32>().read_unaligned();
            if class != NCRYPT_KEY_PROTECTION_INTERFACE || (iface_flags & !CRYPT_LOCAL) != 0 {
                return Err(STATUS_NOT_SUPPORTED);
            }
            if entry.interfaces.iter().any(|existing| existing.id == class) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let mut functions = Vec::new();
            for function in array(iface.add(8), MAX_PROTECTOR_FUNCTIONS)? {
                let input = identifier(function.cast())?;
                if !valid_protector_function_name(&input) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                if functions
                    .iter()
                    .any(|f: &String| f.eq_ignore_ascii_case(&input))
                {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                functions.push(input);
            }
            if functions.is_empty() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            entry.interfaces.push(InterfaceEntry {
                id: class,
                flags: iface_flags,
                functions,
            });
        }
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

    #[test]
    fn key_protector_interface_registration_resolves_and_isolates_from_primitives() {
        use crate::strings::from_wide;
        use std::ptr::null;

        struct UnregisterGuard(Vec<u16>);
        impl Drop for UnregisterGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = BCryptUnregisterProvider(self.0.as_ptr());
                }
            }
        }

        unsafe fn build_protector_reg(
            storage: &mut [u8],
            image_w: &[u16],
            iface_id: u32,
            iface_flags: u32,
            func_ptrs: &[*const u16],
            alias_ptrs: &[*const u16],
        ) -> *const u8 {
            // Layout inside storage starting at +1 (deliberately unaligned):
            //   reg (32) + image (24) + iface (24) + iface_ptr_slot (8) + func_ptrs + alias_ptrs
            let base = storage.as_mut_ptr().add(1);
            let reg = base;
            let image = reg.add(32);
            let iface = image.add(24);
            let iface_slot = iface.add(24);
            let funcs_base = iface_slot.add(8);
            let aliases_base = funcs_base.add(func_ptrs.len() * 8);

            iface_slot.cast::<*const u8>().write_unaligned(iface.cast_const());
            for (i, &p) in func_ptrs.iter().enumerate() {
                funcs_base.add(i * 8).cast::<*const u16>().write_unaligned(p);
            }
            for (i, &p) in alias_ptrs.iter().enumerate() {
                aliases_base.add(i * 8).cast::<*const u16>().write_unaligned(p);
            }

            reg.cast::<u32>().write_unaligned(alias_ptrs.len() as u32);
            reg.add(8).cast::<*const u8>().write_unaligned(if alias_ptrs.is_empty() {
                null()
            } else {
                aliases_base.cast_const()
            });
            reg.add(16).cast::<*const u8>().write_unaligned(image.cast_const());
            reg.add(24).cast::<*const u8>().write_unaligned(null());

            image.cast::<*const u16>().write_unaligned(image_w.as_ptr());
            image.add(8).cast::<u32>().write_unaligned(1);
            image.add(16).cast::<*const u8>().write_unaligned(iface_slot.cast_const());

            iface.cast::<u32>().write_unaligned(iface_id);
            iface.add(4).cast::<u32>().write_unaligned(iface_flags);
            iface.add(8).cast::<u32>().write_unaligned(func_ptrs.len() as u32);
            iface.add(16).cast::<*const u8>().write_unaligned(if func_ptrs.is_empty() {
                null()
            } else {
                funcs_base.cast_const()
            });

            reg.cast_const()
        }

        unsafe {
            let prov_a = w("Protect215 Reg Test A");
            let prov_b = w("Protect215 Reg Test B");
            let alias_a = w("Protect215 Alias A");
            let img_a = w("guest_kp_a.dll");
            let img_b = w("guest_kp_b.dll");
            let unc_img = w(r"\\server\share\evil.dll");
            let prim_img = w(PRIMITIVE_IMAGE);
            let fn_alpha = w("KP_ALPHA_215");
            let fn_shared = w("KP_SHARED_215");
            let fn_sha = w("SHA256");

            let mut buf = vec![0u8; 256];

            // Reject UNC image for 0x10004.
            let bad_unc = build_protector_reg(
                &mut buf,
                &unc_img,
                NCRYPT_KEY_PROTECTION_INTERFACE,
                CRYPT_LOCAL,
                &[fn_alpha.as_ptr()],
                &[],
            );
            assert_eq!(
                BCryptRegisterProvider(prov_a.as_ptr(), 0, bad_unc),
                STATUS_NOT_SUPPORTED
            );

            // Reject bcryptprimitives.dll with 0x10004.
            let bad_prim = build_protector_reg(
                &mut buf,
                &prim_img,
                NCRYPT_KEY_PROTECTION_INTERFACE,
                0,
                &[fn_alpha.as_ptr()],
                &[],
            );
            assert_eq!(
                BCryptRegisterProvider(prov_a.as_ptr(), 0, bad_prim),
                STATUS_NOT_SUPPORTED
            );

            // Reject non-local flags (CRYPT_DOMAIN = 2) on 0x10004.
            let bad_flags = build_protector_reg(
                &mut buf,
                &img_a,
                NCRYPT_KEY_PROTECTION_INTERFACE,
                CRYPT_DOMAIN,
                &[fn_alpha.as_ptr()],
                &[],
            );
            assert_eq!(
                BCryptRegisterProvider(prov_a.as_ptr(), 0, bad_flags),
                STATUS_NOT_SUPPORTED
            );

            // Reject non-0x10004 interface on custom guest image.
            let bad_iface = build_protector_reg(
                &mut buf,
                &img_a,
                BCRYPT_HASH_INTERFACE,
                0,
                &[fn_sha.as_ptr()],
                &[],
            );
            assert_eq!(
                BCryptRegisterProvider(prov_a.as_ptr(), 0, bad_iface),
                STATUS_NOT_SUPPORTED
            );

            // Register two legitimate 0x10004 guest providers (A includes SHA256 rule to verify isolation).
            let reg_a = build_protector_reg(
                &mut buf,
                &img_a,
                NCRYPT_KEY_PROTECTION_INTERFACE,
                CRYPT_LOCAL,
                &[fn_alpha.as_ptr(), fn_shared.as_ptr(), fn_sha.as_ptr()],
                &[alias_a.as_ptr()],
            );
            assert_eq!(BCryptRegisterProvider(prov_a.as_ptr(), 0, reg_a), STATUS_SUCCESS);
            let _guard_a = UnregisterGuard(prov_a.clone());

            let reg_b = build_protector_reg(
                &mut buf,
                &img_b,
                NCRYPT_KEY_PROTECTION_INTERFACE,
                0,
                &[fn_shared.as_ptr()],
                &[],
            );
            assert_eq!(BCryptRegisterProvider(prov_b.as_ptr(), 0, reg_b), STATUS_SUCCESS);
            let _guard_b = UnregisterGuard(prov_b.clone());

            // Key protector registration must never satisfy BCryptOpenAlgorithmProvider.
            let mut alg = null_mut();
            assert_eq!(
                BCryptOpenAlgorithmProvider(&mut alg, fn_sha.as_ptr(), prov_a.as_ptr(), 0),
                STATUS_NOT_FOUND
            );
            assert!(alg.is_null());

            // Query registration by alias for 0x10004 returns exact image and flags.
            let mut size = 0u32;
            let mut out = null_mut();
            assert_eq!(
                BCryptQueryProviderRegistration(
                    alias_a.as_ptr(),
                    CRYPT_UM,
                    NCRYPT_KEY_PROTECTION_INTERFACE,
                    &mut size,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            let image_ptr = out.add(16).cast::<*mut u8>().read_unaligned();
            assert_eq!(
                from_wide(image_ptr.cast::<*const u16>().read_unaligned()),
                "guest_kp_a.dll"
            );
            let ifaces_ptr = image_ptr.add(16).cast::<*mut *mut u8>().read_unaligned();
            let iface0 = ifaces_ptr.read_unaligned();
            assert_eq!(iface0.cast::<u32>().read_unaligned(), NCRYPT_KEY_PROTECTION_INTERFACE);
            assert_eq!(iface0.add(4).cast::<u32>().read_unaligned(), CRYPT_LOCAL);
            BCryptFreeBuffer(out.cast());

            // BCryptResolveProviders(NULL, 0, L"kp_alpha_215", NULL, CRYPT_UM, 0, ...) resolves 0x10004.
            out = null_mut();
            assert_eq!(
                BCryptResolveProviders(
                    null(),
                    0,
                    w("kp_alpha_215").as_ptr(),
                    null(),
                    CRYPT_UM,
                    0,
                    &mut size,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            assert_eq!(out.cast::<u32>().read_unaligned(), 1);
            let refs_arr = out.add(8).cast::<*mut *mut u8>().read_unaligned();
            let entry0 = refs_arr.read_unaligned();
            assert_eq!(entry0.cast::<u32>().read_unaligned(), NCRYPT_KEY_PROTECTION_INTERFACE);
            assert_eq!(
                from_wide(entry0.add(8).cast::<*const u16>().read_unaligned()),
                "KP_ALPHA_215"
            );
            assert_eq!(
                from_wide(entry0.add(16).cast::<*const u16>().read_unaligned()),
                "Protect215 Reg Test A"
            );
            let um_ref = entry0.add(40).cast::<*mut u8>().read_unaligned();
            assert_eq!(
                from_wide(um_ref.cast::<*const u16>().read_unaligned()),
                "guest_kp_a.dll"
            );
            BCryptFreeBuffer(out.cast());

            // CRYPT_ALL_PROVIDERS returns both providers for KP_SHARED_215.
            out = null_mut();
            assert_eq!(
                BCryptResolveProviders(
                    null(),
                    NCRYPT_KEY_PROTECTION_INTERFACE,
                    fn_shared.as_ptr(),
                    null(),
                    CRYPT_UM,
                    CRYPT_ALL_PROVIDERS,
                    &mut size,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            assert_eq!(out.cast::<u32>().read_unaligned(), 2);
            BCryptFreeBuffer(out.cast());

            // Explicit provider filter selects Provider B for KP_SHARED_215.
            out = null_mut();
            assert_eq!(
                BCryptResolveProviders(
                    null(),
                    0,
                    fn_shared.as_ptr(),
                    prov_b.as_ptr(),
                    CRYPT_UM,
                    0,
                    &mut size,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            let entry_b = out
                .add(8)
                .cast::<*mut *mut u8>()
                .read_unaligned()
                .read_unaligned();
            assert_eq!(
                from_wide(entry_b.add(16).cast::<*const u16>().read_unaligned()),
                "Protect215 Reg Test B"
            );
            BCryptFreeBuffer(out.cast());

            // Built-in SHA256 still resolves to BCRYPT_HASH_INTERFACE (2), not 0x10004.
            out = null_mut();
            assert_eq!(
                BCryptResolveProviders(
                    null(),
                    0,
                    fn_sha.as_ptr(),
                    null(),
                    CRYPT_UM,
                    0,
                    &mut size,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            let entry_sha = out
                .add(8)
                .cast::<*mut *mut u8>()
                .read_unaligned()
                .read_unaligned();
            assert_eq!(entry_sha.cast::<u32>().read_unaligned(), BCRYPT_HASH_INTERFACE);
            BCryptFreeBuffer(out.cast());
        }
    }
}
