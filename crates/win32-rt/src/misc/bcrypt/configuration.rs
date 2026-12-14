//! The built-in CNG configurations are read-only. Guest-created contexts in
//! the local table live for this runtime process and refer to its primitives.
//!
//! Wine 12.0-rc2, dlls/bcrypt/bcrypt_main.c (Copyright 2009 Henri Verbeet
//! for CodeWeavers), include/bcrypt.h (Copyright 2007 Francois Gouget) and
//! dlls/bcrypt/tests/bcrypt.c (Copyright 2014 Bruno Jesus), LGPL-2.1-or-later.
//! Wine's enumeration implementation is a stub. Its test exercises the SSL
//! context. The remaining Win64 layouts follow bcrypt.h and ncrypt.h.

pub(super) mod custom;
pub(super) mod registration;

use super::{
    cng_algorithms, wide_bytes, BCRYPT_CIPHER_INTERFACE, BCRYPT_KEY_DERIVATION_INTERFACE, BCRYPT_RNG_INTERFACE,
    MS_PRIMITIVE_PROVIDER, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_BUFFER_SIZE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::misc::ncrypt::{schannel_suite_names, MS_KEY_STORAGE_PROVIDER, MS_SCHANNEL_PROVIDER};

const CRYPT_LOCAL: u32 = 1;
const CRYPT_DOMAIN: u32 = 2;
const CRYPT_UM: u32 = 1;
const CRYPT_KM: u32 = 2;
const CRYPT_MM: u32 = 3;
const CRYPT_ANY: u32 = 4;
const CRYPT_ALL_FUNCTIONS: u32 = 1;
const CRYPT_ALL_PROVIDERS: u32 = 2;
const NCRYPT_KEY_STORAGE_INTERFACE: u32 = 0x10001;
const NCRYPT_SCHANNEL_INTERFACE: u32 = 0x10002;
const NCRYPT_KEY_PROTECTION_INTERFACE: u32 = 0x10004;
const NCRYPT_KEY_STORAGE_ALGORITHM: &str = "KEY_STORAGE";
const PRIMITIVE_IMAGE: &str = "bcryptprimitives.dll";
const CONTEXTS: [&str; 2] = ["Default", "SSL"];

const _: () = assert!(std::mem::size_of::<usize>() == 8);

// Win64 CRYPT_* results are single allocations with absolute interior
// pointers. Construct a relocatable result before touching the guest. Only
// the validated, size-bounded catalog determines the layout of each result.
struct Reply {
    bytes: Vec<u8>,
    pointers: Vec<(usize, usize)>,
}

impl Reply {
    fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size],
            pointers: Vec::new(),
        }
    }

    fn ulong(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    // Allocate the pointed-to object at a pointer-aligned offset. The final
    // guest base itself can still be unaligned.
    fn object(&mut self, slot: usize, size: usize) -> usize {
        let offset = self.bytes.len().next_multiple_of(8);
        self.bytes.resize(offset + size, 0);
        self.pointers.push((slot, offset));
        offset
    }

    fn string(&mut self, slot: usize, name: &str) {
        self.pointers.push((slot, self.bytes.len()));
        self.bytes.extend(wide_bytes(name));
    }

    // All these vectors consist of an ULONG count, four bytes of padding
    // and a pointer to an array of pointers.
    fn vector(&mut self, header: usize, count: usize) -> usize {
        self.ulong(header, count as u32);
        if count == 0 {
            // Leave the pointer NULL for an empty list.
            return 0;
        }
        self.object(header + 8, count * 8)
    }

    fn strings(&mut self, header: usize, names: &[&str]) {
        let entries = self.vector(header, names.len());
        for (i, name) in names.iter().enumerate() {
            self.string(entries + i * 8, name);
        }
    }

    fn names(names: &[&str]) -> Self {
        let mut reply = Self::new(16);
        reply.strings(0, names);
        reply
    }

    // CRYPT_CONTEXT_CONFIG and CRYPT_CONTEXT_FUNCTION_CONFIG both consist of
    // dwFlags and dwReserved. The local table has no policy overrides.
    fn configuration(flags: u32) -> Self {
        let mut reply = Self::new(8);
        reply.ulong(0, flags);
        reply
    }
}

pub(super) fn overlaps<T>(slot: *mut T, base: *mut u8, len: usize) -> bool {
    let slot = slot as usize;
    let base = base as usize;
    slot < base.saturating_add(len) && base < slot.saturating_add(std::mem::size_of::<T>())
}

unsafe fn query(
    size: *mut u32,
    out: *mut *mut u8,
    size_only_status: i32,
    build: impl FnOnce() -> Result<Reply, i32>,
) -> i32 {
    // The caller needs both the size and the pointer after the call.
    if size.is_null() || (!out.is_null() && overlaps(out, size.cast(), 4)) {
        return STATUS_INVALID_PARAMETER;
    }
    let result = match build() {
        Ok(result) => result,
        Err(status) => return status,
    };
    let Ok(need) = u32::try_from(result.bytes.len()) else {
        return STATUS_INVALID_BUFFER_SIZE;
    };
    if out.is_null() {
        size.write_unaligned(need);
        return size_only_status;
    }
    if need == 0 {
        size.write_unaligned(0);
        return STATUS_SUCCESS;
    }
    let mut buf = out.read_unaligned();
    // When *ppBuffer is NULL, pcbBuffer is output-only and may be uninitialized.
    if !buf.is_null() {
        if size.read_unaligned() < need {
            size.write_unaligned(need);
            return STATUS_BUFFER_TOO_SMALL;
        }
        if (buf as usize).checked_add(result.bytes.len()).is_none()
            || overlaps(size, buf, result.bytes.len())
            || overlaps(out, buf, result.bytes.len())
        {
            return STATUS_INVALID_PARAMETER;
        }
    }
    size.write_unaligned(need);
    if buf.is_null() {
        buf = super::provider_buffer(need as usize, false);
        if buf.is_null() {
            return STATUS_NO_MEMORY;
        }
    }
    std::ptr::copy_nonoverlapping(result.bytes.as_ptr(), buf, result.bytes.len());
    for (slot, offset) in result.pointers {
        buf.add(slot)
            .cast::<*mut u8>()
            .write_unaligned(buf.add(offset));
    }
    out.write_unaligned(buf);
    STATUS_SUCCESS
}

pub(super) unsafe fn registered_providers(size: *mut u32, out: *mut *mut u8) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let mut providers = vec![MS_PRIMITIVE_PROVIDER, MS_KEY_STORAGE_PROVIDER];
        if schannel_suite_names().len() != 0 {
            providers.push(MS_SCHANNEL_PROVIDER);
        }
        let custom = registration::snapshot();
        providers.extend(custom.iter().map(|reg| reg.name.as_str()));
        Ok(Reply::names(&providers))
    })
}

fn local_table(table: u32) -> Result<(), i32> {
    match table {
        CRYPT_LOCAL => Ok(()),
        CRYPT_DOMAIN => Err(STATUS_NOT_SUPPORTED),
        _ => Err(STATUS_INVALID_PARAMETER),
    }
}

fn user_mode(mode: u32) -> Result<(), i32> {
    match mode {
        CRYPT_UM => Ok(()),
        // There is no kernel image, including for mixed-mode requests.
        CRYPT_KM | CRYPT_MM => Err(STATUS_NOT_FOUND),
        _ => Err(STATUS_INVALID_PARAMETER),
    }
}

// Use the same bounded CNG name convention as the provider entry points.
// Reject truncated and malformed input so two guest names cannot alias.
pub(super) unsafe fn identifier(ptr: *const u16) -> Result<String, i32> {
    if ptr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut units = Vec::new();
    let mut at = ptr;
    while units.len() < 512 {
        // Do not probe an unmapped next page after a final NUL.
        let room = ((4096 - (at as usize & 4095)) / 2).max(1).min(512 - units.len());
        if crate::kernel32::memory::inaccessible(at as usize, room * 2, false).is_some() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let part = crate::strings::read_wide_units_z(at, room);
        let end = part.len() < room;
        units.extend(part);
        if end {
            break;
        }
        at = at.add(room);
    }
    if units.is_empty() || units.len() == 512 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    String::from_utf16(&units).map_err(|_| STATUS_INVALID_PARAMETER)
}

enum Context {
    Default,
    Ssl,
    Guest(std::sync::Arc<custom::Profile>),
}

impl Context {
    unsafe fn lookup(table: u32, name: *const u16) -> Result<Self, i32> {
        local_table(table)?;
        let name = identifier(name)?;
        if name.eq_ignore_ascii_case(CONTEXTS[0]) {
            Ok(Self::Default)
        } else if name.eq_ignore_ascii_case(CONTEXTS[1]) && schannel_suite_names().len() != 0 {
            Ok(Self::Ssl)
        } else {
            custom::lookup(&name).map(Self::Guest)
        }
    }

    fn entry(&self, interface: u32, name: &str) -> Option<&custom::Function> {
        match self {
            Self::Guest(profile) => profile.function(interface, name),
            _ => None,
        }
    }

    fn functions(&self, interface: u32) -> Result<Vec<&'static str>, i32> {
        let functions: Vec<_> = match (self, interface) {
            (Self::Default, BCRYPT_CIPHER_INTERFACE..=BCRYPT_KEY_DERIVATION_INTERFACE) => cng_algorithms()
                .filter(|a| a.class() == interface)
                .map(|a| a.name.as_ref())
                .collect(),
            (Self::Default, NCRYPT_KEY_STORAGE_INTERFACE) => vec![NCRYPT_KEY_STORAGE_ALGORITHM],
            (Self::Ssl, NCRYPT_SCHANNEL_INTERFACE) => schannel_suite_names().collect(),
            (Self::Guest(profile), _) => return profile.functions(interface),
            (_, 0) => return Err(STATUS_INVALID_PARAMETER),
            _ => return Err(STATUS_NOT_FOUND),
        };
        if functions.is_empty() {
            return Err(STATUS_NOT_FOUND);
        }
        Ok(functions)
    }

    unsafe fn function(&self, interface: u32, name: *const u16) -> Result<&'static str, i32> {
        let name = identifier(name)?;
        self.functions(interface)?
            .into_iter()
            .find(|f| f.eq_ignore_ascii_case(&name))
            .ok_or(STATUS_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn BCryptEnumContexts(
    table: u32,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        local_table(table)?;
        let count = if schannel_suite_names().len() == 0 {
            1
        } else {
            2
        };
        let profiles = custom::snapshots();
        let mut names = CONTEXTS[..count].to_vec();
        names.extend(profiles.iter().map(|p| p.name.as_str()));
        Ok(Reply::names(&names))
    })
}

pub unsafe extern "win64" fn BCryptEnumContextFunctions(
    table: u32,
    context: *const u16,
    interface: u32,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let context = Context::lookup(table, context)?;
        if interface == NCRYPT_KEY_PROTECTION_INTERFACE {
            if !matches!(&context, Context::Default) {
                return Err(if matches!(&context, Context::Guest(_)) {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_NOT_FOUND
                });
            }
            let functions = registration::interface_functions(NCRYPT_KEY_PROTECTION_INTERFACE);
            if functions.is_empty() {
                return Err(STATUS_NOT_FOUND);
            }
            let names: Vec<&str> = functions.iter().map(String::as_str).collect();
            return Ok(Reply::names(&names));
        }
        Ok(Reply::names(&context.functions(interface)?))
    })
}

pub unsafe extern "win64" fn BCryptEnumContextFunctionProviders(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let context = Context::lookup(table, context)?;
        if interface == NCRYPT_KEY_PROTECTION_INTERFACE {
            if !matches!(&context, Context::Default) {
                return Err(if matches!(&context, Context::Guest(_)) {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_NOT_FOUND
                });
            }
            let name = identifier(function)?;
            let providers = registration::interface_providers(NCRYPT_KEY_PROTECTION_INTERFACE, &name);
            if providers.is_empty() {
                return Err(STATUS_NOT_FOUND);
            }
            let names: Vec<&str> = providers.iter().map(String::as_str).collect();
            return Ok(Reply::names(&names));
        }
        let function = context.function(interface, function)?;
        if context
            .entry(interface, function)
            .is_some_and(|f| !f.registered)
        {
            return Ok(Reply::names(&[]));
        }
        let provider = match interface {
            NCRYPT_KEY_STORAGE_INTERFACE => MS_KEY_STORAGE_PROVIDER,
            NCRYPT_SCHANNEL_INTERFACE => MS_SCHANNEL_PROVIDER,
            _ => MS_PRIMITIVE_PROVIDER,
        };
        Ok(Reply::names(&[provider]))
    })
}

pub unsafe extern "win64" fn BCryptQueryContextConfiguration(
    table: u32,
    context: *const u16,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let flags = match Context::lookup(table, context)? {
            Context::Guest(profile) => profile.flags,
            _ => 0,
        };
        Ok(Reply::configuration(flags))
    })
}

pub unsafe extern "win64" fn BCryptQueryContextFunctionConfiguration(
    table: u32,
    context: *const u16,
    interface: u32,
    function: *const u16,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let context = Context::lookup(table, context)?;
        if interface == NCRYPT_KEY_PROTECTION_INTERFACE {
            if !matches!(&context, Context::Default) {
                return Err(if matches!(&context, Context::Guest(_)) {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_NOT_FOUND
                });
            }
            let name = identifier(function)?;
            if !registration::has_interface_function(NCRYPT_KEY_PROTECTION_INTERFACE, &name) {
                return Err(STATUS_NOT_FOUND);
            }
            return Ok(Reply::configuration(0));
        }
        let function = context.function(interface, function)?;
        let flags = context.entry(interface, function).map_or(0, |f| f.flags);
        Ok(Reply::configuration(flags))
    })
}

pub unsafe extern "win64" fn BCryptQueryProviderRegistration(
    provider: *const u16,
    mode: u32,
    interface: u32,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    query(size, out, STATUS_BUFFER_TOO_SMALL, || {
        let provider = identifier(provider)?;
        // bcrypt.h reserves CRYPT_ANY for registration queries. This API
        // requires an interface, unlike BCryptResolveProviders below.
        if mode != CRYPT_ANY {
            user_mode(mode)?;
        }
        if interface == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // NCrypt's built-in KSP and protocol catalog support public queries
        // but have no provider SPI image. Never advertise a non-callable module.
        if provider.eq_ignore_ascii_case(MS_KEY_STORAGE_PROVIDER)
            || provider.eq_ignore_ascii_case(MS_SCHANNEL_PROVIDER)
        {
            return Err(STATUS_NOT_SUPPORTED);
        }
        if !provider.eq_ignore_ascii_case(MS_PRIMITIVE_PROVIDER) {
            return registration::find(&provider).ok_or(STATUS_NOT_FOUND)?.registration(interface);
        }
        if !(BCRYPT_CIPHER_INTERFACE..=BCRYPT_RNG_INTERFACE).contains(&interface) {
            return Err(STATUS_NOT_FOUND);
        }
        // CRYPT_PROVIDER_REG has no aliases, a single pUM and NULL pKM.
        let mut reply = Reply::new(32);
        let image = reply.object(16, 24); // CRYPT_IMAGE_REG
        reply.string(image, PRIMITIVE_IMAGE);
        let entries = reply.vector(image + 8, 1);
        let reg = reply.object(entries, 24); // CRYPT_INTERFACE_REG
        reply.ulong(reg, interface);
        reply.strings(reg + 8, &Context::Default.functions(interface)?);
        Ok(reply)
    })
}

pub unsafe extern "win64" fn BCryptResolveProviders(
    context: *const u16,
    interface: u32,
    function: *const u16,
    provider: *const u16,
    mode: u32,
    flags: u32,
    size: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    // A size-only request succeeds here. The enumeration and registration
    // APIs instead signal STATUS_BUFFER_TOO_SMALL for a null ppBuffer.
    query(size, out, STATUS_SUCCESS, || {
        if flags & !(CRYPT_ALL_FUNCTIONS | CRYPT_ALL_PROVIDERS) != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        user_mode(mode)?;
        let context = if context.is_null() || context.read_unaligned() == 0 {
            Context::Default
        } else {
            Context::lookup(CRYPT_LOCAL, context)?
        };
        let requested = if function.is_null() {
            None
        } else {
            Some(identifier(function)?)
        };
        let interface = if interface == 0 {
            let name = requested.as_deref().ok_or(STATUS_INVALID_PARAMETER)?;
            if matches!(&context, Context::Ssl) {
                NCRYPT_SCHANNEL_INTERFACE
            } else if name.eq_ignore_ascii_case(NCRYPT_KEY_STORAGE_ALGORITHM) {
                NCRYPT_KEY_STORAGE_INTERFACE
            } else if let Some(alg) = cng_algorithms().find(|a| a.name.eq_ignore_ascii_case(name)) {
                alg.class()
            } else if matches!(&context, Context::Default)
                && registration::has_interface_function(NCRYPT_KEY_PROTECTION_INTERFACE, name)
            {
                NCRYPT_KEY_PROTECTION_INTERFACE
            } else {
                return Err(STATUS_NOT_FOUND);
            }
        } else {
            interface
        };
        if interface == NCRYPT_KEY_PROTECTION_INTERFACE {
            if !matches!(&context, Context::Default) {
                return Err(if matches!(&context, Context::Guest(_)) {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_NOT_FOUND
                });
            }
            let provider_filter = if provider.is_null() {
                None
            } else {
                Some(identifier(provider)?)
            };
            let mut resolved: Vec<(String, std::sync::Arc<registration::Registration>)> = Vec::new();
            for reg in registration::snapshot() {
                if provider_filter
                    .as_deref()
                    .is_some_and(|wanted| !reg.matches(wanted))
                {
                    continue;
                }
                if let Some(ref wanted_fn) = requested {
                    if let Some(canon) =
                        reg.match_interface_function(NCRYPT_KEY_PROTECTION_INTERFACE, wanted_fn)
                    {
                        resolved.push((canon.to_owned(), std::sync::Arc::clone(&reg)));
                    }
                } else if let Some(funcs) =
                    reg.interface_functions(NCRYPT_KEY_PROTECTION_INTERFACE)
                {
                    for f in funcs {
                        resolved.push((f.clone(), std::sync::Arc::clone(&reg)));
                    }
                }
            }
            if resolved.is_empty() {
                return Err(STATUS_NOT_FOUND);
            }
            let all_funcs = (flags & CRYPT_ALL_FUNCTIONS) != 0;
            let all_provs = (flags & CRYPT_ALL_PROVIDERS) != 0;
            match (all_funcs, all_provs) {
                (false, false) => resolved.truncate(1),
                (true, false) => {
                    let mut seen: Vec<String> = Vec::new();
                    resolved.retain(|(func, _)| {
                        if seen.iter().any(|s| s.eq_ignore_ascii_case(func)) {
                            false
                        } else {
                            seen.push(func.clone());
                            true
                        }
                    });
                }
                (false, true) => {
                    let first_fn = resolved[0].0.clone();
                    resolved.retain(|(func, _)| func.eq_ignore_ascii_case(&first_fn));
                }
                (true, true) => {}
            }
            let mut reply = Reply::new(16); // CRYPT_PROVIDER_REFS
            let entries = reply.vector(0, resolved.len());
            for (i, (func_name, reg)) in resolved.into_iter().enumerate() {
                let entry = reply.object(entries + 8 * i, 56); // CRYPT_PROVIDER_REF
                reply.ulong(entry, NCRYPT_KEY_PROTECTION_INTERFACE);
                reply.string(entry + 8, &func_name);
                reply.string(entry + 16, &reg.name);
                let image = reply.object(entry + 40, 16); // CRYPT_IMAGE_REF
                reply.string(image, reg.image());
            }
            return Ok(reply);
        }
        let mut functions = if let Context::Guest(profile) = &context {
            profile.resolve(interface, requested.as_deref())?
        } else {
            let mut functions = context.functions(interface)?;
            if let Some(name) = requested {
                functions.retain(|f| f.eq_ignore_ascii_case(&name));
                if functions.is_empty() {
                    return Err(STATUS_NOT_FOUND);
                }
            }
            functions
        };
        if matches!(
            interface,
            NCRYPT_KEY_STORAGE_INTERFACE | NCRYPT_SCHANNEL_INTERFACE
        ) {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let mut selected = None;
        if !provider.is_null() {
            let name = identifier(provider)?;
            if !name.eq_ignore_ascii_case(MS_PRIMITIVE_PROVIDER) {
                let registration = registration::find(&name).ok_or(STATUS_NOT_FOUND)?;
                functions.retain(|f| registration.supports(f));
                if functions.is_empty() {
                    return Err(STATUS_NOT_FOUND);
                }
                selected = Some(registration);
            }
        }
        // Explicit requests can name a guest registration. The built-in
        // primitive remains the default for all contexts.
        if flags & CRYPT_ALL_FUNCTIONS == 0 {
            functions.truncate(1);
        }
        let mut reply = Reply::new(16); // CRYPT_PROVIDER_REFS
        let entries = reply.vector(0, functions.len());
        for (i, name) in functions.into_iter().enumerate() {
            let entry = reply.object(entries + 8 * i, 56); // CRYPT_PROVIDER_REF
            reply.ulong(entry, interface);
            reply.string(entry + 8, name);
            let provider_name = selected.as_ref().map_or(MS_PRIMITIVE_PROVIDER, |r| r.name.as_str());
            reply.string(entry + 16, provider_name);
            if let Some(function) = context.entry(interface, name) {
                function.write_properties(&mut reply, entry);
            }
            let image = reply.object(entry + 40, 16); // CRYPT_IMAGE_REF
            reply.string(image, PRIMITIVE_IMAGE);
        }
        Ok(reply)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::bcrypt::{
        BCryptCloseAlgorithmProvider, BCryptEnumRegisteredProviders, BCryptFreeBuffer,
        BCryptOpenAlgorithmProvider, BCRYPT_HASH_INTERFACE, BCRYPT_SIGNATURE_INTERFACE,
    };
    use crate::misc::ncrypt::{
        NCryptFreeObject, NCryptOpenStorageProvider, SslFreeObject, SslOpenProvider,
    };
    use crate::strings::{from_wide, to_wide_z as w};
    use std::ptr::{null, null_mut};

    unsafe fn link(base: *mut u8, offset: usize) -> *mut u8 {
        base.add(offset).cast::<*mut u8>().read_unaligned()
    }

    unsafe fn names(header: *mut u8) -> Vec<String> {
        let array = link(header, 8);
        (0..header.cast::<u32>().read_unaligned() as usize)
            .map(|i| from_wide(link(array, i * 8).cast()))
            .collect()
    }

    #[test]
    fn unaligned_caller_buffers_and_size_only_queries() {
        unsafe {
            let mut args = [0x5au8; 16];
            let size = args.as_mut_ptr().add(1).cast::<u32>();
            let out = args.as_mut_ptr().add(7).cast::<*mut u8>();
            let overlapping_out = args.as_mut_ptr().add(4);
            assert_eq!(
                crate::misc::bcrypt::BCryptEnumAlgorithms(0, size, overlapping_out.cast(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                crate::misc::bcrypt::BCryptEnumProviders(
                    w("SHA256").as_ptr(),
                    size,
                    overlapping_out.cast(),
                    0,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(BCryptEnumContexts(0, size, out), STATUS_INVALID_PARAMETER);
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, size, args.as_mut_ptr().add(4).cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(args, [0x5a; 16]);
            assert_eq!(
                BCryptEnumContexts(CRYPT_DOMAIN, size, out),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, null_mut(), out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(args, [0x5a; 16]);
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, size, null_mut()),
                STATUS_BUFFER_TOO_SMALL
            );
            let need = size.read_unaligned();
            assert!(need >= 32);
            let mut raw = vec![0xa5; need as usize + 2];
            let dest = raw.as_mut_ptr().add(1);
            out.write_unaligned(dest);
            size.write_unaligned(need - 1);
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, size, out),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(size.read_unaligned(), need);
            assert_eq!(out.read_unaligned(), dest);
            assert!(raw.iter().all(|&b| b == 0xa5));
            let overlapping_size = dest.cast::<u32>();
            overlapping_size.write_unaligned(need);
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, overlapping_size, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(overlapping_size.read_unaligned(), need);
            assert_eq!(out.read_unaligned(), dest);
            assert_eq!(BCryptEnumContexts(CRYPT_LOCAL, size, out), STATUS_SUCCESS);
            assert_eq!(out.read_unaligned(), dest);
            assert_eq!(names(dest), ["Default", "SSL"]);
            assert_eq!((raw[0], raw[need as usize + 1]), (0xa5, 0xa5));
            assert_eq!(
                (args[0], args[5], args[6], args[15]),
                (0x5a, 0x5a, 0x5a, 0x5a)
            );
        }
    }

    #[test]
    fn free_buffer_owns_only_allocated_top_level_bcrypt_results() {
        use crate::misc::bcrypt::PROVIDER_BUFFERS;
        use crate::thread::defer_lock;
        unsafe {
            let mut size = 0;
            let mut out = null_mut();
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, &mut size, &mut out),
                STATUS_SUCCESS
            );
            let address = out as usize;
            assert!(defer_lock(&PROVIDER_BUFFERS).contains(&address));
            let interior = link(out, 8);
            BCryptFreeBuffer(interior.cast());
            let mut caller = vec![0u8; size as usize];
            let mut input = caller.as_mut_ptr();
            assert_eq!(
                BCryptEnumContexts(CRYPT_LOCAL, &mut size, &mut input),
                STATUS_SUCCESS
            );
            BCryptFreeBuffer(input.cast());
            assert_eq!(names(input), names(out));
            BCryptFreeBuffer(out.cast());
            assert!(!defer_lock(&PROVIDER_BUFFERS).contains(&address));
            BCryptFreeBuffer(out.cast());
        }
    }

    #[test]
    fn registered_names_reopen_only_the_advertised_provider_kinds() {
        unsafe {
            let mut size = 0;
            let mut out = null_mut();
            assert_eq!(
                BCryptEnumRegisteredProviders(&mut size, &mut out),
                STATUS_SUCCESS
            );
            let providers = names(out);
            BCryptFreeBuffer(out.cast());
            assert_eq!(
                providers,
                [
                    MS_PRIMITIVE_PROVIDER,
                    MS_KEY_STORAGE_PROVIDER,
                    MS_SCHANNEL_PROVIDER
                ]
            );
            let primitive = w(&providers[0]);
            let storage = w(&providers[1]);
            let protocol = w(&providers[2]);
            let hash = w("SHA256");
            let mut alg = null_mut();
            assert_eq!(
                BCryptOpenAlgorithmProvider(&mut alg, hash.as_ptr(), primitive.as_ptr(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(BCryptCloseAlgorithmProvider(alg, 0), STATUS_SUCCESS);
            let mut handle = 0;
            assert_eq!(
                NCryptOpenStorageProvider(&mut handle, storage.as_ptr(), 0),
                0
            );
            assert_eq!(NCryptFreeObject(handle), 0);
            assert_eq!(SslOpenProvider(&mut handle, protocol.as_ptr(), 0), 0);
            assert_eq!(SslFreeObject(handle, 0), 0);
            for (provider, interface) in [
                (storage, NCRYPT_KEY_STORAGE_INTERFACE),
                (protocol, NCRYPT_SCHANNEL_INTERFACE),
            ] {
                out = null_mut();
                assert_eq!(
                    BCryptOpenAlgorithmProvider(&mut alg, hash.as_ptr(), provider.as_ptr(), 0),
                    STATUS_NOT_FOUND
                );
                assert!(alg.is_null());
                assert_eq!(
                    BCryptQueryProviderRegistration(
                        provider.as_ptr(),
                        CRYPT_UM,
                        interface,
                        &mut size,
                        &mut out
                    ),
                    STATUS_NOT_SUPPORTED
                );
                assert!(out.is_null());
            }
        }
    }

    #[test]
    fn ssl_suites_match_schannel_in_provider_order() {
        unsafe {
            // The Wine test passes a NULL buffer with uninitialized cbBuffer.
            let mut size = std::mem::MaybeUninit::<u32>::uninit();
            let mut out = null_mut();
            let mut text = vec![0x55];
            text.extend(wide_bytes("sSl"));
            let ssl = text.as_ptr().add(1).cast();
            assert_eq!(
                BCryptEnumContextFunctions(
                    CRYPT_LOCAL,
                    ssl,
                    NCRYPT_SCHANNEL_INTERFACE,
                    size.as_mut_ptr(),
                    &mut out
                ),
                STATUS_SUCCESS
            );
            assert!(size.assume_init() > 16);
            let suites = names(out);
            let expected: Vec<_> = crate::net_tls::crypto_provider()
                .cipher_suites
                .iter()
                .map(|s| s.suite().as_str().unwrap().replacen("TLS13_", "TLS_", 1))
                .collect();
            assert_eq!(suites, expected);
            assert!(suites.iter().any(|s| s == "TLS_AES_128_GCM_SHA256"));
            BCryptFreeBuffer(out.cast());

            out = null_mut();
            let mut length = 123;
            assert_eq!(
                BCryptEnumContextFunctionProviders(
                    CRYPT_LOCAL,
                    ssl,
                    NCRYPT_SCHANNEL_INTERFACE,
                    w(&suites[0]).as_ptr(),
                    &mut length,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            assert_eq!(names(out), [MS_SCHANNEL_PROVIDER]);
            BCryptFreeBuffer(out.cast());
            out = null_mut();
            assert_eq!(
                BCryptResolveProviders(
                    ssl,
                    NCRYPT_SCHANNEL_INTERFACE,
                    w(&suites[0]).as_ptr(),
                    null(),
                    CRYPT_UM,
                    0,
                    &mut length,
                    &mut out
                ),
                STATUS_NOT_SUPPORTED
            );
            assert!(out.is_null());
        }
    }

    #[test]
    fn context_and_function_configuration_require_registered_names() {
        unsafe {
            let context = w("DeFaUlT");
            let sha = w("sha256");
            let mut raw = [0xa5; 10];
            let mut dest = raw.as_mut_ptr().add(1);
            let mut size = 8;
            assert_eq!(
                BCryptQueryContextConfiguration(CRYPT_LOCAL, null(), &mut size, &mut dest),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                BCryptQueryContextConfiguration(
                    CRYPT_LOCAL,
                    w("unknown").as_ptr(),
                    &mut size,
                    &mut dest
                ),
                STATUS_NOT_FOUND
            );
            assert_eq!(raw, [0xa5; 10]);
            assert_eq!(
                BCryptQueryContextConfiguration(
                    CRYPT_LOCAL,
                    context.as_ptr(),
                    &mut size,
                    &mut dest
                ),
                STATUS_SUCCESS
            );
            assert_eq!(size, 8);
            assert_eq!(&raw[1..9], &[0; 8]);
            raw.fill(0xa5);
            let validate = |class, size: &mut u32, out: &mut *mut u8| {
                BCryptQueryContextFunctionConfiguration(
                    CRYPT_LOCAL,
                    context.as_ptr(),
                    class,
                    sha.as_ptr(),
                    size,
                    out,
                )
            };
            assert_eq!(
                validate(BCRYPT_CIPHER_INTERFACE, &mut size, &mut dest),
                STATUS_NOT_FOUND
            );
            assert_eq!(raw, [0xa5; 10]);
            assert_eq!(
                validate(BCRYPT_HASH_INTERFACE, &mut size, &mut dest),
                STATUS_SUCCESS
            );
            assert_eq!(&raw[1..9], &[0; 8]);
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));

            for (class, name, provider) in [
                (BCRYPT_HASH_INTERFACE, "sha256", MS_PRIMITIVE_PROVIDER),
                (
                    BCRYPT_SIGNATURE_INTERFACE,
                    "RSA_SIGN",
                    MS_PRIMITIVE_PROVIDER,
                ),
                (
                    NCRYPT_KEY_STORAGE_INTERFACE,
                    "key_storage",
                    MS_KEY_STORAGE_PROVIDER,
                ),
            ] {
                let mut out = null_mut();
                assert_eq!(
                    BCryptEnumContextFunctionProviders(
                        CRYPT_LOCAL,
                        context.as_ptr(),
                        class,
                        w(name).as_ptr(),
                        &mut size,
                        &mut out
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(names(out), [provider]);
                BCryptFreeBuffer(out.cast());
            }
        }
    }

    #[test]
    fn resolution_infers_the_interface_only_for_valid_default_functions() {
        unsafe {
            let mut size = 0;
            let mut out = null_mut();
            let infer = |function, size, out| {
                BCryptResolveProviders(w("").as_ptr(), 0, function, null(), CRYPT_UM, 0, size, out)
            };
            assert_eq!(infer(null(), &mut size, &mut out), STATUS_INVALID_PARAMETER);
            assert_eq!(
                infer(w("unknown").as_ptr(), &mut size, &mut out),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                infer(
                    w(NCRYPT_KEY_STORAGE_ALGORITHM).as_ptr(),
                    &mut size,
                    &mut out
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(size, 0);
            assert!(out.is_null());
            for alg in cng_algorithms() {
                out = null_mut();
                let lower = w(&alg.name.to_ascii_lowercase());
                assert_eq!(infer(lower.as_ptr(), &mut size, &mut out), STATUS_SUCCESS);
                let entry = link(link(out, 8), 0);
                assert_eq!(entry.cast::<u32>().read_unaligned(), alg.class());
                assert_eq!(from_wide(link(entry, 8).cast()), alg.name.as_ref());
                BCryptFreeBuffer(out.cast());
            }
        }
    }

    #[test]
    fn registration_links_and_resolved_references_use_guest_addresses() {
        unsafe {
            let provider = w("microsoft primitive provider");
            let mut size = 0;
            let mut out = null_mut();
            assert_eq!(
                BCryptQueryProviderRegistration(
                    provider.as_ptr(),
                    CRYPT_UM,
                    0,
                    &mut size,
                    &mut out
                ),
                STATUS_INVALID_PARAMETER
            );
            for class in BCRYPT_CIPHER_INTERFACE..=BCRYPT_RNG_INTERFACE {
                out = null_mut();
                assert_eq!(
                    BCryptQueryProviderRegistration(
                        provider.as_ptr(),
                        CRYPT_ANY,
                        class,
                        &mut size,
                        &mut out
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(out.cast::<u32>().read_unaligned(), 0);
                assert!(link(out, 8).is_null() && link(out, 24).is_null());
                let image = link(out, 16);
                assert_eq!(from_wide(link(image, 0).cast()), PRIMITIVE_IMAGE);
                assert_eq!(image.add(8).cast::<u32>().read_unaligned(), 1);
                let iface = link(link(image, 16), 0);
                assert_eq!(iface.cast::<u32>().read_unaligned(), class);
                assert_eq!(iface.add(4).cast::<u32>().read_unaligned(), 0);
                let mut functions = null_mut();
                let mut length = 0;
                assert_eq!(
                    BCryptEnumContextFunctions(
                        CRYPT_LOCAL,
                        w("Default").as_ptr(),
                        class,
                        &mut length,
                        &mut functions
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(names(iface.add(8)), names(functions));
                BCryptFreeBuffer(functions.cast());
                BCryptFreeBuffer(out.cast());
            }

            let resolve = |function, mode, flags, size: &mut u32, out: *mut *mut u8| {
                BCryptResolveProviders(
                    null(),
                    BCRYPT_HASH_INTERFACE,
                    function,
                    provider.as_ptr(),
                    mode,
                    flags,
                    size,
                    out,
                )
            };
            out = null_mut();
            size = 42;
            assert_eq!(
                resolve(null(), CRYPT_ANY, 0, &mut size, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                resolve(null(), CRYPT_UM, 4, &mut size, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                resolve(null(), CRYPT_KM, 0, &mut size, &mut out),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                resolve(w("AES").as_ptr(), CRYPT_UM, 0, &mut size, &mut out),
                STATUS_NOT_FOUND
            );
            assert_eq!(size, 42);
            assert!(out.is_null());

            let sha = w("sha256");
            assert_eq!(
                resolve(sha.as_ptr(), CRYPT_UM, 0, &mut size, null_mut()),
                STATUS_SUCCESS
            );
            let mut raw = vec![0x55; size as usize + 2];
            out = raw.as_mut_ptr().add(1);
            let required = size;
            size -= 1;
            assert_eq!(
                resolve(sha.as_ptr(), CRYPT_UM, 0, &mut size, &mut out),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(size, required);
            assert!(raw.iter().all(|&b| b == 0x55));
            assert_eq!(
                resolve(sha.as_ptr(), CRYPT_UM, 0, &mut size, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out.cast::<u32>().read_unaligned(), 1);
            let entry = link(link(out, 8), 0);
            assert_eq!(entry.cast::<u32>().read_unaligned(), BCRYPT_HASH_INTERFACE);
            assert_eq!(from_wide(link(entry, 8).cast()), "SHA256");
            assert_eq!(from_wide(link(entry, 16).cast()), MS_PRIMITIVE_PROVIDER);
            assert_eq!(entry.add(24).cast::<u32>().read_unaligned(), 0);
            assert!(link(entry, 32).is_null() && link(entry, 48).is_null());
            let image = link(entry, 40);
            assert_eq!(from_wide(link(image, 0).cast()), PRIMITIVE_IMAGE);
            assert_eq!(image.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!((raw[0], raw[size as usize + 1]), (0x55, 0x55));

            out = null_mut();
            let all = CRYPT_ALL_FUNCTIONS | CRYPT_ALL_PROVIDERS;
            assert_eq!(
                resolve(null(), CRYPT_UM, all, &mut size, &mut out),
                STATUS_SUCCESS
            );
            let expected = Context::Default.functions(BCRYPT_HASH_INTERFACE).unwrap();
            assert_eq!(out.cast::<u32>().read_unaligned() as usize, expected.len());
            for (i, name) in expected.iter().enumerate() {
                let entry = link(link(out, 8), 8 * i);
                assert_eq!(from_wide(link(entry, 8).cast()), *name);
            }
            BCryptFreeBuffer(out.cast());
        }
    }
}
