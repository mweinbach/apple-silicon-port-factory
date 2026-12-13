//! SSPI identity storage and serialization for caller-provided data only.
//! No lookup, logon, credential persistence or host identity is involved.
//! Layouts and behavior adapted from Wine 12.0-rc2 dlls/sspicli/main.c,
//! Copyright 2016 Hans Leidekker for CodeWeavers, LGPL-2.1-or-later.
//! See also include/sspi.h and dlls/secur32/tests/secur32.c.

use super::schannel::{SEC_E_INSUFFICIENT_MEMORY, SEC_E_INVALID_TOKEN};
use super::{SEC_E_INVALID_PARAMETER, SEC_E_OK, SEC_E_UNSUPPORTED_FUNCTION};
use crate::kernel32::memory::{inaccessible, LocalAlloc, LocalFree};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex};

static IDENTITIES: LazyLock<Mutex<HashMap<usize, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const EX: u32 = 0x200;
const EX2: u32 = 0x201;
const ANSI: u32 = 1;
const UNICODE: u32 = 2;
const MARSHALLED: u32 = 4;
const PROTECTED: u32 = 0xf0;
const EX_SIZE: usize = 72;
const EX2_SIZE: usize = 48;
const WIRE_SIZE: usize = 44;
const LIMIT: usize = 1024 * 1024;
const CRED_TYPE_DOMAIN_PASSWORD: u32 = 2;

fn output<T>(slot: *mut T) -> bool {
    !slot.is_null() && inaccessible(slot as usize, std::mem::size_of::<T>(), true).is_none()
}

fn readable(ptr: *const u8, len: usize) -> bool {
    len == 0 || (!ptr.is_null() && len <= LIMIT && inaccessible(ptr as usize, len, false).is_none())
}

unsafe fn ulong(ptr: *const u8, at: usize) -> u32 {
    ptr.add(at).cast::<u32>().read_unaligned()
}

unsafe fn put(ptr: *mut u8, at: usize, value: u32) {
    ptr.add(at).cast::<u32>().write_unaligned(value);
}

unsafe fn clear(ptr: *mut u8, size: usize) {
    for i in 0..size {
        ptr.add(i).write_volatile(0);
    }
}

// Holds a guest allocation until all output values are ready. Failed
// conversions release staged data and leave the caller's output slots alone.
struct Local(*mut u8, usize);

impl Local {
    unsafe fn new(size: usize) -> Result<Self, i32> {
        if size > LIMIT {
            return Err(SEC_E_INVALID_TOKEN);
        }
        let ptr = LocalAlloc(0x40, size);
        if ptr.is_null() {
            return Err(SEC_E_INSUFFICIENT_MEMORY);
        }
        Ok(Self(ptr.cast(), size))
    }

    unsafe fn text(data: &[u16]) -> Result<Self, i32> {
        let local = Self::new((data.len() + 1) * 2)?;
        std::ptr::copy_nonoverlapping(data.as_ptr().cast(), local.0, data.len() * 2);
        Ok(local)
    }

    fn into_identity(self) -> Result<*mut c_void, i32> {
        let mut owned = crate::thread::defer_lock(&IDENTITIES);
        owned
            .try_reserve(1)
            .map_err(|_| SEC_E_INSUFFICIENT_MEMORY)?;
        owned.insert(self.0 as usize, self.1);
        Ok(self.take())
    }

    fn take<T>(mut self) -> *mut T {
        std::mem::replace(&mut self.0, null_mut()).cast()
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                clear(self.0, self.1);
                LocalFree(self.0.cast());
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Field {
    data: *const u8,
    size: usize,
}

const NONE: Field = Field {
    data: null(),
    size: 0,
};

impl Field {
    unsafe fn wide_z(data: *const u16) -> Result<Self, i32> {
        if data.is_null() {
            return Ok(NONE);
        }
        let mut units = 0;
        while units < 65536 {
            let start = data.add(units);
            let room = ((4096 - (start as usize & 4095)) / 2)
                .max(1)
                .min(65536 - units);
            if !readable(start.cast(), room * 2) {
                return Err(SEC_E_INVALID_TOKEN);
            }
            for i in 0..room {
                if start.add(i).read_unaligned() == 0 {
                    return Ok(Self {
                        data: data.cast(),
                        size: (units + i) * 2,
                    });
                }
            }
            units += room;
        }
        Err(SEC_E_INVALID_TOKEN)
    }

    unsafe fn at(
        base: *const u8,
        size: usize,
        header: usize,
        offset: usize,
        len: usize,
    ) -> Result<Self, i32> {
        if offset == 0 && len == 0 {
            return Ok(NONE);
        }
        if offset < header || offset > size || len > size - offset {
            return Err(SEC_E_INVALID_TOKEN);
        }
        Ok(Self {
            data: base.add(offset),
            size: len,
        })
    }

    unsafe fn units(self, ansi: bool) -> Result<Vec<u16>, i32> {
        if self.size == 0 {
            return Ok(Vec::new());
        }
        let bytes = std::slice::from_raw_parts(self.data, self.size);
        if ansi {
            // The runtime ACP is UTF-8.
            return Ok(std::str::from_utf8(bytes)
                .map_err(|_| SEC_E_INVALID_TOKEN)?
                .encode_utf16()
                .collect());
        }
        if self.size % 2 != 0 {
            return Err(SEC_E_INVALID_TOKEN);
        }
        Ok(bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect())
    }
}

struct Identity {
    flags: u32,
    fields: [Field; 4],
    packed: Option<Field>,
}

impl Identity {
    fn width(&self) -> usize {
        if self.flags & ANSI != 0 {
            1
        } else {
            2
        }
    }

    fn valid_flags(&self) -> Result<(), i32> {
        if !matches!(self.flags & 3, ANSI | UNICODE) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        Ok(())
    }

    unsafe fn packed(ptr: *const u8, available: usize) -> Result<Self, i32> {
        if available < EX2_SIZE || !readable(ptr, EX2_SIZE) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        let header = ptr.add(4).cast::<u16>().read_unaligned() as usize;
        let size = ulong(ptr, 8) as usize;
        if header < EX2_SIZE || size < header || size > available || !readable(ptr, size) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        let mut fields = [NONE; 4];
        for (i, offset) in [12, 20, 28, 40].into_iter().enumerate() {
            let start = ulong(ptr, offset) as usize;
            let len = ptr.add(offset + 4).cast::<u16>().read_unaligned() as usize;
            fields[i] = Field::at(ptr, size, header, start, len)?;
        }
        Ok(Self {
            flags: ulong(ptr, 36),
            fields,
            packed: Some(Field { data: ptr, size }),
        })
    }

    unsafe fn native(id: *const c_void) -> Result<Self, i32> {
        let ptr = id.cast::<u8>();
        if !readable(ptr, 4) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        let version = ulong(ptr, 0);
        if version == EX2 {
            return Self::packed(ptr, LIMIT);
        }
        let extended = version == EX;
        let header = if extended { EX_SIZE } else { 48 };
        if !readable(ptr, header) || (extended && ulong(ptr, 4) as usize != EX_SIZE) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        let first = if extended { 8 } else { 0 };
        let mut id = Self {
            flags: ulong(ptr, first + 44),
            fields: [NONE; 4],
            packed: None,
        };
        id.valid_flags()?;
        for index in 0..if extended { 4 } else { 3 } {
            let slot = first + index * 16;
            let size = ulong(ptr, slot + 8) as usize * id.width();
            let data = ptr.add(slot).cast::<*const u8>().read_unaligned();
            if !readable(data, size) {
                return Err(SEC_E_INVALID_TOKEN);
            }
            id.fields[index] = Field { data, size };
        }
        Ok(id)
    }

    unsafe fn wire(ptr: *const u8, size: usize) -> Result<Self, i32> {
        if size < WIRE_SIZE || !readable(ptr, size) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        if ulong(ptr, 0) == EX2 {
            return Self::packed(ptr, size);
        }
        if ulong(ptr, 0) != EX || ulong(ptr, 4) as usize != WIRE_SIZE {
            return Err(SEC_E_INVALID_TOKEN);
        }
        let mut id = Self {
            flags: ulong(ptr, 32),
            fields: [NONE; 4],
            packed: None,
        };
        id.valid_flags()?;
        for (i, slot) in [8, 16, 24, 36].into_iter().enumerate() {
            let off = ulong(ptr, slot) as usize;
            let bytes = ulong(ptr, slot + 4) as usize * id.width();
            id.fields[i] = Field::at(ptr, size, WIRE_SIZE, off, bytes)?;
        }
        Ok(id)
    }

    unsafe fn build(&self, wire: bool) -> Result<Local, i32> {
        if let Some(data) = self.packed {
            let result = Local::new(data.size)?;
            std::ptr::copy_nonoverlapping(data.data, result.0, data.size);
            return Ok(result);
        }
        let header = if wire { WIRE_SIZE } else { EX_SIZE };
        let total = header + self.fields.iter().map(|f| f.size).sum::<usize>() + 4;
        let local = Local::new(total)?;
        let mut at = header;
        put(local.0, 0, EX);
        put(local.0, 4, header as u32);
        if wire {
            put(local.0, 32, self.flags);
        } else {
            put(local.0, 52, self.flags | MARSHALLED);
        }
        for (i, field) in self.fields.iter().enumerate() {
            if field.data.is_null() {
                continue;
            }
            let dest = local.0.add(at);
            let units = (field.size / self.width()) as u32;
            if wire {
                let slot = [8, 16, 24, 36][i];
                put(local.0, slot, at as u32);
                put(local.0, slot + 4, units);
            } else {
                let slot = 8 + i * 16;
                local.0.add(slot).cast::<*mut u8>().write_unaligned(dest);
                put(local.0, slot + 8, units);
            }
            if field.size != 0 {
                std::ptr::copy_nonoverlapping(field.data, dest, field.size);
            }
            at += field.size;
        }
        Ok(local)
    }

    unsafe fn text(&self, index: usize) -> Result<Vec<u16>, i32> {
        if self.packed.is_some() || self.flags & PROTECTED != 0 {
            return Err(SEC_E_UNSUPPORTED_FUNCTION);
        }
        self.fields[index].units(self.width() == 1)
    }

    unsafe fn account(&self) -> Result<Vec<u16>, i32> {
        let mut account = self.text(1)?;
        if !account.is_empty() {
            account.push(b'\\' as u16);
        }
        let user = self.text(0)?;
        if user.is_empty() || account.contains(&0) || user.contains(&0) {
            return Err(SEC_E_INVALID_TOKEN);
        }
        account.extend(user);
        Ok(account)
    }

    unsafe fn local_field(&self, index: usize) -> Result<Local, i32> {
        if self.fields[index].size == 0 {
            return Ok(Local(null_mut(), 0));
        }
        let mut units = self.text(index)?;
        let local = Local::text(&units);
        clear(units.as_mut_ptr().cast(), units.len() * 2);
        local
    }
}

fn status(f: impl FnOnce() -> Result<(), i32>) -> i32 {
    f().err().unwrap_or(SEC_E_OK)
}

pub unsafe extern "win64" fn SspiEncodeStringsAsAuthIdentity(
    user: *const u16,
    domain: *const u16,
    supplied: *const u16,
    out: *mut *mut c_void,
) -> i32 {
    if user.is_null() && domain.is_null() && supplied.is_null() {
        return SEC_E_INVALID_TOKEN;
    }
    if !output(out) {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let fields = [
            Field::wide_z(user)?,
            Field::wide_z(domain)?,
            Field::wide_z(supplied)?,
            NONE,
        ];
        let id = Identity {
            flags: UNICODE | MARSHALLED,
            fields,
            packed: None,
        };
        out.write_unaligned(id.build(false)?.into_identity()?);
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiEncodeAuthIdentityAsStrings(
    id: *const c_void,
    user: *mut *mut u16,
    domain: *mut *mut u16,
    supplied: *mut *mut u16,
) -> i32 {
    if !output(user)
        || !output(domain)
        || !output(supplied)
        || user == domain
        || user == supplied
        || domain == supplied
    {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let id = Identity::native(id)?;
        if id.packed.is_some() || id.flags & PROTECTED != 0 {
            return Err(SEC_E_UNSUPPORTED_FUNCTION);
        }
        let u = id.local_field(0)?;
        let d = id.local_field(1)?;
        let c = id.local_field(2)?;
        user.write_unaligned(u.take());
        domain.write_unaligned(d.take());
        supplied.write_unaligned(c.take());
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiMarshalAuthIdentity(
    id: *const c_void,
    len: *mut u32,
    out: *mut *mut u8,
) -> i32 {
    if !output(len) || !output(out) {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let local = Identity::native(id)?.build(true)?;
        len.write_unaligned(local.1 as u32);
        out.write_unaligned(local.take());
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiUnmarshalAuthIdentity(
    len: u32,
    bytes: *const u8,
    out: *mut *mut c_void,
) -> i32 {
    if !output(out) {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        out.write_unaligned(
            Identity::wire(bytes, len as usize)?
                .build(false)?
                .into_identity()?,
        );
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiZeroAuthIdentity(id: *mut c_void) {
    if let Ok(parsed) = Identity::native(id) {
        let field = parsed.fields[2];
        if field.size != 0 && inaccessible(field.data as usize, field.size, true).is_none() {
            clear(field.data.cast_mut(), field.size);
        }
    }
}

pub unsafe extern "win64" fn SspiFreeAuthIdentity(id: *mut c_void) {
    if id.is_null() {
        return;
    }
    // Every opaque identity we issue is a single LocalAlloc block.
    // Do not follow guest-edited interior pointers while freeing it.
    let size = crate::thread::defer_lock(&IDENTITIES).remove(&(id as usize));
    if let Some(size) = size {
        if crate::heap::size(id) == Some(size) && inaccessible(id as usize, size, true).is_none() {
            clear(id.cast(), size);
            LocalFree(id);
        }
    }
}

pub unsafe extern "win64" fn SspiCopyAuthIdentity(id: *const c_void, out: *mut *mut c_void) -> i32 {
    if !output(out) {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        out.write_unaligned(Identity::native(id)?.build(false)?.into_identity()?);
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiValidateAuthIdentity(id: *const c_void) -> i32 {
    status(|| Identity::native(id).map(|_| ()))
}

pub unsafe extern "win64" fn SspiIsAuthIdentityEncrypted(id: *const c_void) -> u8 {
    u8::from(Identity::native(id).is_ok_and(|data| data.flags & PROTECTED != 0))
}

pub unsafe extern "win64" fn SspiCompareAuthIdentities(
    first: *const c_void,
    second: *const c_void,
    same_user: *mut u8,
    same_identity: *mut u8,
) -> i32 {
    if !output(same_user) || !output(same_identity) || same_user == same_identity {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let first = Identity::native(first)?;
        let second = Identity::native(second)?;
        let mut names_match = true;
        for index in [0, 1] {
            let a = String::from_utf16(&first.text(index)?).map_err(|_| SEC_E_INVALID_TOKEN)?;
            let b = String::from_utf16(&second.text(index)?).map_err(|_| SEC_E_INVALID_TOKEN)?;
            names_match &= a.eq_ignore_ascii_case(&b);
        }
        let mut a = first.text(2)?;
        let mut b = match second.text(2) {
            Ok(data) => data,
            Err(error) => {
                clear(a.as_mut_ptr().cast(), a.len() * 2);
                return Err(error);
            }
        };
        let mut diff = a.len() ^ b.len();
        for (left, right) in a.iter().zip(&b) {
            diff |= (left ^ right) as usize;
        }
        clear(a.as_mut_ptr().cast(), a.len() * 2);
        clear(b.as_mut_ptr().cast(), b.len() * 2);
        same_user.write(u8::from(names_match));
        same_identity.write(u8::from(names_match && diff == 0));
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiPrepareForCredWrite(
    id: *const c_void,
    target: *const u16,
    kind: *mut u32,
    target_out: *mut *mut u16,
    user_out: *mut *mut u16,
    blob: *mut *mut u8,
    size: *mut u32,
) -> i32 {
    if !output(kind)
        || !output(target_out)
        || !output(user_out)
        || !output(blob)
        || !output(size)
        || target_out == user_out
        || size == kind
    {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let id = Identity::native(id)?;
        let account = id.account()?;
        let user = Local::text(&account)?;
        let name = if target.is_null() {
            Local::text(&account)?
        } else {
            Local::text(&Field::wide_z(target)?.units(false)?)?
        };
        let data = id.local_field(2)?;
        kind.write_unaligned(CRED_TYPE_DOMAIN_PASSWORD);
        target_out.write_unaligned(name.take());
        user_out.write_unaligned(user.take());
        size.write_unaligned(data.1.saturating_sub(2) as u32);
        blob.write_unaligned(data.take());
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiPrepareForCredRead(
    id: *const c_void,
    target: *const u16,
    kind: *mut u32,
    target_out: *mut *mut u16,
) -> i32 {
    if !output(kind) || !output(target_out) {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let id = Identity::native(id)?;
        let target = if target.is_null() {
            id.account()?
        } else {
            Field::wide_z(target)?.units(false)?
        };
        let name = Local::text(&target)?;
        kind.write_unaligned(CRED_TYPE_DOMAIN_PASSWORD);
        target_out.write_unaligned(name.take());
        Ok(())
    })
}

pub unsafe extern "win64" fn SspiExcludePackage(
    id: *const c_void,
    package: *const u16,
    out: *mut *mut c_void,
) -> i32 {
    if !output(out) || package.is_null() {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let mut id = Identity::native(id)?;
        if id.packed.is_some() || id.flags & PROTECTED != 0 || id.width() != 2 {
            return Err(SEC_E_UNSUPPORTED_FUNCTION);
        }
        let package = String::from_utf16(&Field::wide_z(package)?.units(false)?)
            .map_err(|_| SEC_E_INVALID_PARAMETER)?;
        if package.is_empty() || package.contains([',', '!']) {
            return Err(SEC_E_INVALID_PARAMETER);
        }
        let list = String::from_utf16(&id.text(3)?).map_err(|_| SEC_E_INVALID_TOKEN)?;
        let mut retained: Vec<&str> = list
            .split(',')
            .filter(|s| !s.is_empty() && !s.trim_start_matches('!').eq_ignore_ascii_case(&package))
            .collect();
        let exclude = format!("!{package}");
        retained.push(&exclude);
        let list: Vec<u16> = retained.join(",").encode_utf16().collect();
        id.fields[3] = Field {
            data: list.as_ptr().cast(),
            size: list.len() * 2,
        };
        out.write_unaligned(id.build(false)?.into_identity()?);
        Ok(())
    })
}

// SPNs are service/host[:port][/instance]. Parse the supplied name
// locally. No DNS or directory resolution is performed.
pub unsafe extern "win64" fn SspiGetTargetHostName(target: *const u16, out: *mut *mut u16) -> i32 {
    if !output(out) || target.is_null() {
        return SEC_E_INVALID_PARAMETER;
    }
    status(|| {
        let target = String::from_utf16(&Field::wide_z(target)?.units(false)?)
            .map_err(|_| SEC_E_INVALID_PARAMETER)?;
        let mut parts = target.split('/');
        let first = parts.next().unwrap_or_default();
        if first.is_empty() {
            return Err(SEC_E_INVALID_PARAMETER);
        }
        let host = parts.next().unwrap_or(first);
        if host.is_empty() || host.contains(['\\', '@']) || host.chars().any(char::is_whitespace) {
            return Err(SEC_E_INVALID_PARAMETER);
        }
        let unqualified = if let Some(ip) = host.strip_prefix('[') {
            let (addr, suffix) = ip.split_once(']').ok_or(SEC_E_INVALID_PARAMETER)?;
            if addr.parse::<std::net::Ipv6Addr>().is_err()
                || (!suffix.is_empty()
                    && !suffix
                        .strip_prefix(':')
                        .is_some_and(|port| port.parse::<u16>().is_ok()))
            {
                return Err(SEC_E_INVALID_PARAMETER);
            }
            addr
        } else if let Some((name, port)) = host.split_once(':') {
            if name.is_empty() || port.parse::<u16>().is_err() {
                return Err(SEC_E_INVALID_PARAMETER);
            }
            name
        } else {
            host
        };
        let units: Vec<_> = unqualified.encode_utf16().collect();
        out.write_unaligned(Local::text(&units)?.take());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z as w};

    #[test]
    fn identity_layout_marshalling_and_scrub_are_independent() {
        unsafe {
            let mut slots = [0xa5u8; 18];
            let id = slots.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                SspiEncodeStringsAsAuthIdentity(null(), null(), null(), id),
                SEC_E_INVALID_TOKEN
            );
            assert_eq!(slots, [0xa5; 18]);
            assert_eq!(
                SspiEncodeStringsAsAuthIdentity(
                    w("guest").as_ptr(),
                    w("local").as_ptr(),
                    w("sample").as_ptr(),
                    id
                ),
                0
            );
            let id = id.read_unaligned();
            assert_eq!(SspiValidateAuthIdentity(id), 0);
            assert_eq!(SspiIsAuthIdentityEncrypted(id), 0);
            let ptr = id.cast::<u8>();
            assert_eq!((ulong(ptr, 0), ulong(ptr, 4), ulong(ptr, 52)), (EX, 72, 6));
            assert_eq!(ptr.add(8).cast::<*mut u8>().read_unaligned(), ptr.add(72));
            assert_eq!(ptr.add(40).cast::<*mut u8>().read_unaligned(), ptr.add(92));
            let mut wire = null_mut();
            let mut size = 0;
            assert_eq!(SspiMarshalAuthIdentity(id, &mut size, &mut wire), 0);
            assert_eq!(size, 80);
            assert_eq!(
                (ulong(wire, 8), ulong(wire, 16), ulong(wire, 24)),
                (44, 54, 64)
            );
            let mut duplicate = null_mut();
            assert_eq!(SspiUnmarshalAuthIdentity(size, wire, &mut duplicate), 0);
            put(wire, 24, u32::MAX);
            let mut unchanged = 7usize as *mut c_void;
            assert_eq!(
                SspiUnmarshalAuthIdentity(size, wire, &mut unchanged),
                SEC_E_INVALID_TOKEN
            );
            assert_eq!(unchanged as usize, 7);
            LocalFree(wire.cast());
            let mut a = 0;
            let mut b = 0;
            assert_eq!(SspiCompareAuthIdentities(id, duplicate, &mut a, &mut b), 0);
            assert_eq!((a, b), (1, 1));
            SspiZeroAuthIdentity(id);
            assert_eq!(SspiCompareAuthIdentities(id, duplicate, &mut a, &mut b), 0);
            assert_eq!((a, b), (1, 0));
            let (mut user, mut domain, mut supplied) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                SspiEncodeAuthIdentityAsStrings(id, &mut user, &mut domain, &mut supplied),
                0
            );
            assert_eq!(from_wide(user), "guest");
            assert_eq!(from_wide(domain), "local");
            assert!(!supplied.is_null());
            assert_eq!(from_wide(supplied), "");
            for p in [user, domain, supplied] {
                LocalFree(p.cast());
            }
            SspiFreeAuthIdentity(id);
            SspiFreeAuthIdentity(duplicate);
        }
    }

    #[test]
    fn ansi_input_and_self_relative_ex2_check_declared_ranges() {
        unsafe {
            let mut data = [0u8; 65];
            let ptr = data.as_mut_ptr().add(1);
            put(ptr, 0, EX2);
            ptr.add(4).cast::<u16>().write_unaligned(48);
            put(ptr, 8, 64);
            put(ptr, 28, 60);
            ptr.add(32).cast::<u16>().write_unaligned(6);
            let mut copy = null_mut();
            assert_eq!(
                SspiUnmarshalAuthIdentity(64, ptr, &mut copy),
                SEC_E_INVALID_TOKEN
            );
            assert!(copy.is_null());
            ptr.add(32).cast::<u16>().write_unaligned(4);
            put(ptr, 60, 0xeeeeeeee);
            assert_eq!(SspiUnmarshalAuthIdentity(64, ptr, &mut copy), 0);
            SspiZeroAuthIdentity(copy);
            assert_eq!(ulong(copy.cast(), 60), 0);
            assert_eq!(ulong(ptr, 60), 0xeeeeeeee);
            SspiFreeAuthIdentity(copy);
            data.fill(0);
            ptr.cast::<*const u8>().write_unaligned(b"abc".as_ptr());
            put(ptr, 8, 3);
            put(ptr, 44, ANSI);
            let (mut user, mut domain, mut supplied) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                SspiEncodeAuthIdentityAsStrings(ptr.cast(), &mut user, &mut domain, &mut supplied),
                0
            );
            assert_eq!(from_wide(user), "abc");
            assert!(domain.is_null() && supplied.is_null());
            LocalFree(user.cast());
        }
    }

    #[test]
    fn cred_preparation_formats_only_supplied_data() {
        unsafe {
            let mut id = null_mut();
            assert_eq!(
                SspiEncodeStringsAsAuthIdentity(
                    w("user").as_ptr(),
                    w("local").as_ptr(),
                    w("fixture").as_ptr(),
                    &mut id
                ),
                0
            );
            let mut target = null_mut();
            let mut name = null_mut();
            let mut data = null_mut();
            let mut kind = 0;
            let mut len = 0;
            assert_eq!(
                SspiPrepareForCredWrite(
                    id,
                    null(),
                    &mut kind,
                    &mut target,
                    &mut name,
                    &mut data,
                    &mut len
                ),
                0
            );
            assert_eq!((kind, len), (2, 14));
            assert_eq!(from_wide(target), r"local\user");
            assert_eq!(from_wide(name), r"local\user");
            assert_ne!(name, target);
            assert_eq!(from_wide(data.cast()), "fixture");
            for ptr in [target, name, data.cast()] {
                LocalFree(ptr.cast());
            }
            let mut excluded = null_mut();
            assert_eq!(SspiExcludePackage(id, w("test").as_ptr(), &mut excluded), 0);
            assert_eq!(
                Identity::native(excluded).unwrap().text(3).unwrap(),
                w("!test")[..5]
            );
            SspiFreeAuthIdentity(excluded);
            SspiFreeAuthIdentity(id);
            assert_eq!(
                SspiGetTargetHostName(w("HTTP/example.invalid:443").as_ptr(), &mut name),
                0
            );
            assert_eq!(from_wide(name), "example.invalid");
            LocalFree(name.cast());
        }
    }
}
