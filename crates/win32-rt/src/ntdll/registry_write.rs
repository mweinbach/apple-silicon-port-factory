//! Native writes to the same in-process guest hive used by Advapi32.
//! Wine 12.0-rc2 dlls/ntdll/{reg,unix/registry}.c, server/registry.c,
//! include/winternl.h and dlls/ntdll/tests/reg.c. Copyright 1999 Juergen
//! Schmied, 1999 and 2000 Alexandre Julliard, 2003 Thomas Mertes, 2005
//! Brad DeMorrow, Ivan Leo Puoti and Laurent Pinchart.
//! Image option queries follow dlls/ntdll/loader.c, Copyright 1995 and
//! 2003 Alexandre Julliard, 2002 Dmitry Timoshkov for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::registry::{
    counted, decode, query_subkey, read, registry_error, writable, write,
    STATUS_INSUFFICIENT_RESOURCES,
};
use super::{
    user_security::ntstatus, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW,
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_OBJECT_NAME_INVALID,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::kernel32::memory;
use crate::types::{HANDLE, NTSTATUS};
use crate::{advapi32, strings};
use std::ffi::c_void;
use std::ptr;

const KEY_SET_VALUE: u32 = 2;
const KEY_WRITE: u32 = 0x20006;
const DELETE: u32 = 0x10000;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const STATUS_CANNOT_DELETE: NTSTATUS = 0xc000_0121u32 as i32;
const MAX_VALUE_BYTES: usize = 16 << 20; // Same bound as the RTL query table.
const REG_DWORD: u32 = 4;

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

fn require_key(key: HANDLE, rights: u32) -> Result<(), NTSTATUS> {
    advapi32::registry_native_access(key, rights).map_err(|e| registry_error(key, e))
}

fn value_name(input: *const u16) -> Result<String, NTSTATUS> {
    if input.is_null() {
        return Ok(String::new());
    }
    let bytes = memory::read_terminated_bytes::<2>(input as usize, 16384).map_err(|e| {
        if e == 122 {
            STATUS_INVALID_PARAMETER
        } else {
            ntstatus(e)
        }
    })?;
    decode(&bytes)
}

unsafe fn value_data(input: *const c_void, length: u32) -> Result<Vec<u8>, NTSTATUS> {
    let len = length as usize;
    if len == 0 {
        return Ok(Vec::new());
    }
    if len > MAX_VALUE_BYTES {
        return Err(STATUS_INSUFFICIENT_RESOURCES);
    }
    if !memory::guest_io_accessible(input as usize, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    bytes.resize(len, 0);
    memory::read_guest_io_bytes(input.cast(), &mut bytes).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(bytes)
}

unsafe fn set_value(
    key: HANDLE,
    name: &str,
    ty: u32,
    input: *const c_void,
    len: u32,
) -> Result<(), NTSTATUS> {
    require_key(key, KEY_SET_VALUE)?;
    let data = value_data(input, len)?;
    // The Win32 provider rechecks KEY_SET_VALUE under the registry lock,
    // updates the last-write time and signals registered watchers. Pass
    // only private snapshots, preserving raw lengths even for REG_SZ.
    let name = strings::to_wide_z(name);
    let e = advapi32::RegSetValueExW(key, name.as_ptr(), 0, ty, data.as_ptr(), len);
    if e == 0 {
        Ok(())
    } else {
        Err(registry_error(key, e))
    }
}

pub unsafe extern "win64" fn NtSetValueKey(
    key: HANDLE,
    name: *const UNICODE_STRING,
    _title: u32,
    ty: u32,
    data: *const c_void,
    len: u32,
) -> NTSTATUS {
    let name = match counted(name, true) {
        Ok(s) => s,
        // Wine distinguishes an overlong write name from a missing value.
        Err(STATUS_OBJECT_NAME_NOT_FOUND) => return STATUS_INVALID_PARAMETER,
        Err(e) => return e,
    };
    status(set_value(key, &name, ty, data, len))
}

pub unsafe extern "win64" fn RtlpNtSetValueKey(
    key: HANDLE,
    ty: u32,
    data: *const c_void,
    len: u32,
) -> NTSTATUS {
    status(set_value(key, "", ty, data, len))
}

unsafe fn delete_value(key: HANDLE, name: &str) -> Result<(), NTSTATUS> {
    require_key(key, KEY_SET_VALUE)?;
    let name = strings::to_wide_z(name);
    let e = advapi32::RegDeleteValueW(key, name.as_ptr());
    if e == 0 {
        Ok(())
    } else {
        Err(registry_error(key, e))
    }
}

pub unsafe extern "win64" fn NtDeleteValueKey(
    key: HANDLE,
    name: *const UNICODE_STRING,
) -> NTSTATUS {
    status(counted(name, true).and_then(|name| delete_value(key, &name)))
}

pub unsafe extern "win64" fn NtFlushKey(key: HANDLE) -> NTSTATUS {
    // Writes are synchronous and the complete guest hive is in memory.
    // Acquiring the registry lock observes all preceding committed writes.
    status(require_key(key, 0))
}

pub unsafe extern "win64" fn NtDeleteKey(key: HANDLE) -> NTSTATUS {
    if let Err(e) = require_key(key, DELETE) {
        return e;
    }
    // An empty component addresses the supplied key itself. The provider
    // refuses nonempty subtrees and roots and retires every live alias.
    registry_error(key, advapi32::RegDeleteKeyExW(key, [0].as_ptr(), 0, 0))
}

pub unsafe extern "win64" fn RtlpNtMakeTemporaryKey(key: HANDLE) -> NTSTATUS {
    NtDeleteKey(key)
}

pub unsafe extern "win64" fn NtRenameKey(key: HANDLE, new_name: *mut UNICODE_STRING) -> NTSTATUS {
    let name = match counted(new_name, false) {
        Ok(n) if n.is_empty() || n.contains(['\\', '/']) || n.encode_utf16().count() > 255 => {
            return STATUS_INVALID_PARAMETER;
        }
        Ok(n) => strings::to_wide_z(&n),
        Err(e) => return e,
    };
    if let Err(e) = require_key(key, KEY_WRITE) {
        return e;
    }
    match registry_error(key, advapi32::RegRenameKey(key, ptr::null(), name.as_ptr())) {
        STATUS_ACCESS_DENIED => STATUS_CANNOT_DELETE,
        other => other,
    }
}

fn query_value(key: HANDLE, name: &str) -> Result<(u32, Vec<u8>), NTSTATUS> {
    advapi32::registry_value_info(key, Some(name), 0)
        .map(|(_, ty, data)| (ty, data))
        .map_err(|e| registry_error(key, e))
}

// Read existing guest data only. Never seed values, infer a license or
// consult the host for licensing state.
unsafe fn license_value(
    name: *const UNICODE_STRING,
    ty: *mut u32,
    data: *mut c_void,
    len: u32,
    size: *mut u32,
) -> Result<(), NTSTATUS> {
    if name.is_null() || size.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let desc = read::<16>(name.cast())?;
    if desc[8..].iter().all(|b| *b == 0) || desc[..2] == [0, 0] {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let name = counted(name, true)?;
    if name.is_empty() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let key = query_subkey(HKLM, r"Software\Wine\LicenseInformation")?;
    let (stored_type, bytes) = query_value(key.handle, &name)?;
    let need = u32::try_from(bytes.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    writable(size.cast(), 4)?;
    if !ty.is_null() {
        writable(ty.cast(), 4)?;
    }
    if len >= need && need != 0 {
        writable(data.cast(), need as usize)?;
    }
    if !ty.is_null() {
        write(ty.cast(), &stored_type.to_le_bytes())?;
    }
    write(size.cast(), &need.to_le_bytes())?;
    if len < need {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }
    if need != 0 {
        write(data.cast(), &bytes)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn NtQueryLicenseValue(
    name: *const UNICODE_STRING,
    ty: *mut u32,
    data: *mut c_void,
    len: u32,
    size: *mut u32,
) -> NTSTATUS {
    status(license_value(name, ty, data, len, size))
}

unsafe fn image_option(
    image: *const UNICODE_STRING,
    value: *const u16,
    ty: u32,
    data: *mut c_void,
    len: u32,
    size: *mut u32,
) -> Result<(), NTSTATUS> {
    let image = counted(image, false)?;
    let leaf = image.rsplit('\\').next().unwrap_or("");
    if leaf.is_empty() || leaf.contains('/') {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    // This query has no effect on loader decisions or process state.
    let target = format!(
        r"Software\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{leaf}"
    );
    let key = query_subkey(HKLM, &target)?;
    let name = value_name(value)?;
    if ty == REG_DWORD {
        if !size.is_null() {
            write(size.cast(), &4u32.to_le_bytes())?;
        }
        if len < 4 {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        let (kind, bytes) = query_value(key.handle, &name)?;
        // loader.c reserves one WCHAR beyond the partial information.
        if bytes.len() > 64 * 2 - 2 - 12 {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        let number = if kind == REG_DWORD {
            let raw = bytes.get(..4).ok_or(STATUS_INVALID_PARAMETER)?;
            u32::from_le_bytes(raw.try_into().unwrap())
        } else {
            let mut units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            units.push(0);
            super::wcstoul(units.as_ptr(), ptr::null_mut(), 16)
        };
        return write(data.cast(), &number.to_le_bytes());
    }
    let (_, bytes) = query_value(key.handle, &name)?;
    let need = u32::try_from(bytes.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    if !size.is_null() {
        write(size.cast(), &need.to_le_bytes())?;
    }
    if len < need {
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    if !data.is_null() && need != 0 {
        write(data.cast(), &bytes)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn LdrQueryImageFileExecutionOptions(
    image: *const UNICODE_STRING,
    value: *const u16,
    ty: u32,
    data: *mut c_void,
    len: u32,
    size: *mut u32,
) -> NTSTATUS {
    status(image_option(image, value, ty, data, len, size))
}

const REG_OPTION_VOLATILE: u32 = 1;
const RTL_REGISTRY_HANDLE: u32 = 0x4000_0000;
const KEY_ALL_ACCESS: u32 = 0xf003f;

struct ObjectName {
    root: HANDLE,
    text: String,
    flags: u32,
}

// Win64 OBJECT_ATTRIBUTES is 48 bytes. Snapshot the descriptor separately
// from its counted name, neither of which has an alignment guarantee.
unsafe fn object_name(input: *const c_void, rtl: bool) -> Result<ObjectName, NTSTATUS> {
    if input.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let bytes = read::<48>(input.cast())?;
    let root = usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as HANDLE;
    let name = usize::from_le_bytes(bytes[16..24].try_into().unwrap()) as *const UNICODE_STRING;
    if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != 48 || name.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    if rtl {
        flags &= !(0x10 | 0x20); // OBJ_PERMANENT | OBJ_EXCLUSIVE, on a private copy
    }
    // Do not silently drop a security descriptor, QoS or unimplemented flags.
    if flags & !(super::OBJ_INHERIT | 0x40 | 0x80) != 0 || bytes[32..].iter().any(|b| *b != 0) {
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    Ok(ObjectName {
        root,
        text: counted(name, false)?,
        flags,
    })
}

fn checked_subkey(sub: &str) -> Result<&str, NTSTATUS> {
    if sub.starts_with('\\') || sub.contains('/') || sub.contains(r"\\") {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let sub = sub.strip_suffix('\\').unwrap_or(sub);
    if sub
        .split('\\')
        .any(|part| part.encode_utf16().count() > 255)
    {
        return Err(super::registry::STATUS_NAME_TOO_LONG);
    }
    Ok(sub)
}

fn key_location(name: &ObjectName) -> Result<(HANDLE, &str), NTSTATUS> {
    let (base, sub) = if name.root.is_null() {
        super::registry::split_path(&name.text)?
    } else {
        require_key(name.root, 0)?;
        (name.root, name.text.as_str())
    };
    Ok((base, checked_subkey(sub)?))
}

unsafe fn create_key(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    class: *const UNICODE_STRING,
    options: u32,
    disposition: *mut u32,
    rtl: bool,
) -> Result<(), NTSTATUS> {
    write(out.cast(), &0usize.to_le_bytes())?;
    if !disposition.is_null() {
        writable(disposition.cast(), 4)?;
        let a = out as usize;
        let b = disposition as usize;
        if a < b.saturating_add(4) && b < a.saturating_add(8) {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }
    let name = object_name(attr, rtl)?;
    let (base, leaf) = key_location(&name)?;
    if options & !REG_OPTION_VOLATILE != 0 {
        return Err(if options & !0x1f == 0 {
            super::STATUS_NOT_SUPPORTED
        } else {
            STATUS_INVALID_PARAMETER
        });
    }
    let class = if class.is_null() {
        String::new()
    } else {
        counted(class, false)?
    };
    let (key, created) = advapi32::registry_native_key(
        base,
        leaf,
        access,
        name.flags & super::OBJ_INHERIT != 0,
        Some((&class, options & REG_OPTION_VOLATILE != 0)),
    )
    .map_err(|e| registry_error(base, e))?;
    let publish = || {
        if !disposition.is_null() {
            write(disposition.cast(), &created.to_le_bytes())?;
        }
        write(out.cast(), &(key as usize).to_le_bytes())
    };
    if let Err(e) = publish() {
        crate::handles::close(key);
        return Err(e);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtCreateKey(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    _title: u32,
    class: *const UNICODE_STRING,
    options: u32,
    disposition: *mut u32,
) -> NTSTATUS {
    status(create_key(
        out,
        access,
        attr,
        class,
        options,
        disposition,
        false,
    ))
}

pub unsafe extern "win64" fn RtlpNtCreateKey(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    _title: u32,
    _class: *const UNICODE_STRING,
    _options: u32,
    disposition: *mut u32,
) -> NTSTATUS {
    // reg.c ignores the caller's title, class and options for this wrapper.
    status(create_key(
        out,
        access,
        attr,
        ptr::null(),
        0,
        disposition,
        true,
    ))
}

fn rtl_key(
    relative: u32,
    path: *const u16,
    create: bool,
    run: impl FnOnce(HANDLE) -> Result<(), NTSTATUS>,
) -> Result<(), NTSTATUS> {
    if relative == RTL_REGISTRY_HANDLE && !create {
        return run(path as HANDLE);
    }
    let target = super::registry::relative_target(relative, path)?;
    let (root, sub) = super::registry::split_path(&target)?;
    let (handle, _) = advapi32::registry_native_key(
        root,
        checked_subkey(sub)?,
        if create {
            KEY_ALL_ACCESS
        } else {
            KEY_SET_VALUE
        },
        false,
        create.then_some(("", false)),
    )
    .map_err(|e| registry_error(root, e))?;
    let result = run(handle);
    crate::handles::close(handle);
    result
}

pub unsafe extern "win64" fn RtlCreateRegistryKey(relative: u32, path: *mut u16) -> NTSTATUS {
    status(rtl_key(relative, path, true, |_| Ok(())))
}

pub unsafe extern "win64" fn RtlWriteRegistryValue(
    relative: u32,
    path: *const u16,
    name: *const u16,
    ty: u32,
    data: *mut c_void,
    len: u32,
) -> NTSTATUS {
    status(rtl_key(relative, path, false, |key| {
        set_value(key, &value_name(name)?, ty, data, len)
    }))
}

pub unsafe extern "win64" fn RtlDeleteRegistryValue(
    relative: u32,
    path: *const u16,
    name: *const u16,
) -> NTSTATUS {
    status(rtl_key(relative, path, false, |key| {
        delete_value(key, &value_name(name)?)
    }))
}

pub unsafe extern "win64" fn NtSetInformationKey(
    key: HANDLE,
    class: i32,
    info: *mut c_void,
    len: u32,
) -> NTSTATUS {
    match class {
        0 => {
            // KeyWriteTimeInformation contains one signed LARGE_INTEGER.
            if len != 8 {
                return super::STATUS_INFO_LENGTH_MISMATCH;
            }
            let ticks = match read::<8>(info.cast()) {
                Ok(b) => u64::from_le_bytes(b),
                Err(e) => return e,
            };
            status(
                advapi32::registry_native_set_time(key, ticks).map_err(|e| registry_error(key, e)),
            )
        }
        1..=6 => {
            // KeyWow64FlagsInformation, KeyControlFlagsInformation,
            // KeySetVirtualizationInformation, KeySetDebugInformation,
            // KeySetHandleTagsInformation and KeySetLayerInformation each
            // carry one 32-bit flags/tag word.
            if len != 4 {
                return super::STATUS_INFO_LENGTH_MISMATCH;
            }
            let value = match read::<4>(info.cast()) {
                Ok(b) => u32::from_le_bytes(b),
                Err(e) => return e,
            };
            let required = if class == 5 { 0 } else { KEY_SET_VALUE };
            if let Err(e) = require_key(key, required) {
                return e;
            }
            let invalid_bits = match class {
                1 => value & !0xf, // KeyWow64FlagsInformation (4-bit UserFlags)
                2 => value & !0xe, // KeyControlFlagsInformation (REG_KEY_DONT_VIRTUALIZE/DONT_SILENT_FAIL/RECURSE_FLAG)
                3 => value & !0x7, // KeySetVirtualizationInformation (VirtualTarget/Store/Source)
                6 => value & !0xf, // KeySetLayerInformation (IsTombstone/Supersede/ClassIsInherited)
                _ => 0,
            };
            if invalid_bits != 0 {
                return STATUS_INVALID_PARAMETER;
            }
            let reason = match class {
                1 => "KeyWow64FlagsInformation (single-view guest hive has no WoW64 key flags)",
                2 => "KeyControlFlagsInformation (guest hive has no registry virtualization control flags)",
                3 => "KeySetVirtualizationInformation (guest hive has no registry virtualization store)",
                4 => "KeySetDebugInformation (guest hive has no kernel registry debug flags)",
                5 => "KeySetHandleTagsInformation (guest key handles have no tag store)",
                _ => "KeySetLayerInformation (guest hive has no layered registry keys)",
            };
            log::warn!("ntdll!NtSetInformationKey: {reason}; value={value:#x}");
            super::STATUS_NOT_SUPPORTED
        }
        _ => super::STATUS_INVALID_INFO_CLASS,
    }
}

const STATUS_PENDING: NTSTATUS = 0x103;

unsafe fn notify(
    key: HANDLE,
    count: u32,
    attr: *mut c_void,
    event: HANDLE,
    apc: *const c_void,
    context: *mut c_void,
    io: *mut c_void,
    filter: u32,
    subtree: u8,
    buffer: *mut c_void,
    len: u32,
    asynchronous: u8,
) -> Result<NTSTATUS, NTSTATUS> {
    use crate::handles::{self, Event, KObject, WaitResult};
    use std::sync::Arc;
    if count > 1
        || (count != 0 && attr.is_null())
        || filter & !0xf != 0
        || (asynchronous == 0 && filter == 0)
        || !buffer.is_null()
        || len != 0
        || !context.is_null() && (apc.is_null() || !event.is_null())
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !io.is_null() {
        writable(io.cast(), 16)?;
    }
    require_key(key, 16)?;
    if !apc.is_null() {
        if crate::is_unregistered_host_text(apc as usize)
            || memory::inaccessible(apc as usize, 1, false).is_some()
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if asynchronous != 0 && !event.is_null() && handles::get_as::<Event>(event).is_none() {
            return Err(registry_error(event, 6));
        }
        // Never register a partial watch or retain a guest callback address:
        // advapi32::RegWatcher only signals an Event handle and has no thread
        // IO-APC queue or asynchronous IO_STATUS_BLOCK completion path.
        log::warn!(
            "ntdll!NtNotifyChangeMultipleKeys: registry change APC delivery ({apc:p}, async={asynchronous}) is unavailable without watcher APC completion support"
        );
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    let signal = if asynchronous != 0 {
        handles::get_as::<Event>(event).ok_or_else(|| registry_error(event, 6))?
    } else {
        Arc::new(Event::new(false, false, None))
    };
    let other = if count == 1 {
        let name = object_name(attr, false)?;
        let (base, sub) = key_location(&name)?;
        if !name.root.is_null() {
            require_key(name.root, 16)?;
        }
        if !name.root.is_null() && sub.is_empty() {
            Some((name.root, true))
        } else {
            let lookup = advapi32::registry_native_open(base, sub, 16, false)
                .map_err(|e| registry_error(base, e))?;
            Some((lookup, false))
        }
    } else {
        None
    };
    let registered = advapi32::registry_native_watch(
        key,
        other,
        subtree != 0,
        filter,
        signal.clone(),
        asynchronous == 0,
    );
    if let Some((h, false)) = other {
        handles::close(h);
    }
    registered.map_err(|e| registry_error(key, e))?;
    if asynchronous != 0 {
        // Like Wine's event-only notification, do not retain or touch an
        // asynchronous caller's IO_STATUS_BLOCK after registration.
        return Ok(STATUS_PENDING);
    }
    let object: Arc<dyn KObject> = signal;
    match handles::wait_for(&[object], false, u32::MAX, false) {
        WaitResult::Object(0) => {
            if !io.is_null() {
                write(io.cast(), &[0; 16])?;
            }
            Ok(STATUS_SUCCESS)
        }
        WaitResult::Failed(error) => Err(ntstatus(error)),
        _ => Err(super::STATUS_UNSUCCESSFUL),
    }
}

// Guest BufferSize is ULONG, but each Win64 stack argument occupies
// eight bytes. Reserve a full slot so Darwin does not pack Asynchronous
// into its upper half. Ignore any high bits in the incoming size slot.
pub unsafe extern "win64" fn NtNotifyChangeMultipleKeys(
    key: HANDLE,
    count: u32,
    attr: *mut c_void,
    event: HANDLE,
    apc: *const c_void,
    context: *mut c_void,
    io: *mut c_void,
    filter: u32,
    subtree: u8,
    buffer: *mut c_void,
    len: usize,
    asynchronous: u8,
) -> NTSTATUS {
    notify(
        key,
        count,
        attr,
        event,
        apc,
        context,
        io,
        filter,
        subtree,
        buffer,
        len as u32,
        asynchronous,
    )
    .unwrap_or_else(|e| e)
}

pub unsafe extern "win64" fn NtNotifyChangeKey(
    key: HANDLE,
    event: HANDLE,
    apc: *const c_void,
    context: *mut c_void,
    io: *mut c_void,
    filter: u32,
    subtree: u8,
    buffer: *mut c_void,
    len: usize,
    asynchronous: u8,
) -> NTSTATUS {
    NtNotifyChangeMultipleKeys(
        key,
        0,
        ptr::null_mut(),
        event,
        apc,
        context,
        io,
        filter,
        subtree,
        buffer,
        len,
        asynchronous,
    )
}
// Win32 state transitions must not leak LastError through native APIs.
const STATUS_TRANSACTION_NOT_ACTIVE: NTSTATUS = 0xc019_0003u32 as i32;
const STATUS_TRANSACTION_REQUEST_NOT_VALID: NTSTATUS = 0xc019_0013u32 as i32;
const STATUS_TRANSACTION_ALREADY_COMMITTED: NTSTATUS = 0xc019_0016u32 as i32;
const STATUS_TRANSACTIONAL_OPEN_NOT_ALLOWED: NTSTATUS = 0xc019_003fu32 as i32;

pub unsafe extern "win64" fn NtRollbackTransaction(transaction: HANDLE, wait: u8) -> NTSTATUS {
    use crate::misc::ktmw32;
    if crate::handles::get_as::<ktmw32::KtmTransactionObj>(transaction).is_none() {
        return registry_error(transaction, 6);
    }
    let saved = crate::teb::last_error();
    // No asynchronous resource managers. Both forms can complete inline,
    // publishing the outcome before signaling the waitable transaction.
    let result = if wait != 0 {
        ktmw32::RollbackTransaction(transaction)
    } else {
        ktmw32::RollbackTransactionAsync(transaction)
    };
    let code = crate::teb::last_error();
    crate::teb::set_last_error(saved);
    if result != 0 {
        return STATUS_SUCCESS;
    }
    match code {
        ktmw32::ERROR_TRANSACTION_ALREADY_COMMITTED => STATUS_TRANSACTION_ALREADY_COMMITTED,
        ktmw32::ERROR_TRANSACTION_ALREADY_ABORTED | ktmw32::ERROR_TRANSACTION_NOT_ACTIVE => {
            STATUS_TRANSACTION_REQUEST_NOT_VALID
        }
        other => registry_error(transaction, other),
    }
}

unsafe fn transacted_key(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    class: *const UNICODE_STRING,
    options: u32,
    transaction: HANDLE,
    disposition: *mut u32,
    create: bool,
) -> Result<(), NTSTATUS> {
    use crate::misc::ktmw32;
    const KEY_CREATE_SUB_KEY: u32 = 4;
    const REG_OPTION_BACKUP_RESTORE: u32 = 4;
    writable(out.cast(), 8)?;
    if !disposition.is_null() {
        writable(disposition.cast(), 4)?;
        let a = out as usize;
        let b = disposition as usize;
        if a < b.saturating_add(4) && b < a.saturating_add(8) {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }
    if access & !0x300 == 0
        || access & 0x300 == 0x300
        || options & !(if create { 0xf } else { 0xc }) != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if access & 0x200 != 0 {
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    if access & 0x0100_0000 != 0 {
        return Err(super::STATUS_PRIVILEGE_NOT_HELD);
    }
    if access & !0xf20f_013f != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    let name = object_name(attr, false)?;
    let (base, sub) = key_location(&name)?;
    if create && !name.root.is_null() && !sub.is_empty() {
        require_key(base, KEY_CREATE_SUB_KEY)?;
    }
    if !class.is_null() {
        counted(class, false)?;
    }
    let mut outcome = 0;
    let saved = crate::teb::last_error();
    let ok = ktmw32::GetTransactionInformation(
        transaction,
        &mut outcome,
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        0,
        ptr::null_mut(),
    );
    crate::teb::set_last_error(saved);
    if ok == 0 {
        return Err(registry_error(transaction, 6));
    }
    if outcome != ktmw32::TRANSACTION_OUTCOME_UNDETERMINED {
        return Err(STATUS_TRANSACTION_NOT_ACTIVE);
    }
    if options & REG_OPTION_BACKUP_RESTORE != 0 {
        let right = if create {
            SE_RESTORE_PRIVILEGE
        } else {
            SE_BACKUP_PRIVILEGE
        };
        crate::kernel32::guest::require_privilege(right).map_err(ntstatus)?;
    }
    // An ordinary key would make changes survive a rollback; the guest
    // registry has no KTM resource-manager enlistment.
    log::warn!(
        "ntdll!{}: guest registry cannot enlist in active KTM transaction {transaction:p}",
        if create {
            "NtCreateKeyTransacted"
        } else {
            "NtOpenKeyTransactedEx"
        }
    );
    Err(STATUS_TRANSACTIONAL_OPEN_NOT_ALLOWED)
}

pub unsafe extern "win64" fn NtCreateKeyTransacted(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    _title: u32,
    class: *const UNICODE_STRING,
    options: u32,
    transaction: HANDLE,
    disposition: *mut u32,
) -> NTSTATUS {
    status(transacted_key(
        out,
        access,
        attr,
        class,
        options,
        transaction,
        disposition,
        true,
    ))
}

pub unsafe extern "win64" fn NtOpenKeyTransactedEx(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    options: u32,
    transaction: HANDLE,
) -> NTSTATUS {
    status(transacted_key(
        out,
        access,
        attr,
        ptr::null(),
        options,
        transaction,
        ptr::null_mut(),
        false,
    ))
}

pub unsafe extern "win64" fn NtOpenKeyTransacted(
    out: *mut HANDLE,
    access: u32,
    attr: *const c_void,
    transaction: HANDLE,
) -> NTSTATUS {
    NtOpenKeyTransactedEx(out, access, attr, 0, transaction)
}

const SE_BACKUP_PRIVILEGE: u32 = 17;
const SE_RESTORE_PRIVILEGE: u32 = 18;
const FILE_READ_DATA: u32 = 0x1;
const FILE_WRITE_DATA: u32 = 0x2;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

// Validate names and typed handles without touching files. Query only
// the effective guest token. Neither host nor guest privileges are changed.
unsafe fn hive_right(privilege: u32, api: &'static str) -> Result<(), NTSTATUS> {
    crate::kernel32::guest::require_privilege(privilege).map_err(ntstatus)?;
    log::warn!("ntdll!{api}: guest REGF hive persistence provider is unavailable");
    Err(super::STATUS_NOT_SUPPORTED)
}

fn file_handle(file: HANDLE, required_access: u32) -> Result<(), NTSTATUS> {
    let Some(obj) = crate::handles::get_as::<crate::kernel32::file::FileObj>(file) else {
        return Err(registry_error(file, 6));
    };
    if required_access != 0 {
        if obj.kind != crate::kernel32::file::FileKind::Disk {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let allowed = if required_access == FILE_WRITE_DATA {
            FILE_WRITE_DATA | GENERIC_WRITE | GENERIC_ALL | MAXIMUM_ALLOWED
        } else {
            FILE_READ_DATA | GENERIC_READ | GENERIC_ALL | MAXIMUM_ALLOWED
        };
        if obj.access & allowed == 0 {
            return Err(STATUS_ACCESS_DENIED);
        }
    }
    Ok(())
}

unsafe fn hive_file(attr: *const c_void) -> Result<(), NTSTATUS> {
    let name = object_name(attr, false)?;
    if name.text.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if name.root.is_null() {
        if !name.text.starts_with('\\') {
            return Err(0xc000_003bu32 as i32); // STATUS_OBJECT_PATH_SYNTAX_BAD
        }
    } else {
        file_handle(name.root, 0)?;
        if name.text.starts_with('\\') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
    }
    Ok(())
}

unsafe fn hive_target(attr: *const c_void) -> Result<(), NTSTATUS> {
    let name = object_name(attr, false)?;
    let (_, sub) = key_location(&name)?;
    if sub.is_empty() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn load_hive(
    attr: *const c_void,
    file: *mut c_void,
    flags: u32,
    trust: HANDLE,
    event: HANDLE,
    access: u32,
    root: *mut HANDLE,
    io: *mut c_void,
) -> Result<(), NTSTATUS> {
    const REG_APP_HIVE: u32 = 0x10;
    const REG_PROCESS_PRIVATE: u32 = 0x20;
    if flags & !0x3f != 0
        || flags & REG_PROCESS_PRIVATE != 0 && flags & REG_APP_HIVE == 0
        || access & 0x300 == 0x300
        || flags & REG_APP_HIVE != 0 && root.is_null()
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !root.is_null() {
        writable(root.cast(), 8)?;
    }
    if !io.is_null() {
        writable(io.cast(), 16)?;
    }
    if !root.is_null() && !io.is_null() {
        let a = root as usize;
        let b = io as usize;
        if a < b.saturating_add(16) && b < a.saturating_add(8) {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }
    hive_target(attr)?;
    hive_file(file)?;
    if !trust.is_null() {
        require_key(trust, 0)?;
    }
    if !event.is_null() && crate::handles::get_as::<crate::handles::Event>(event).is_none() {
        return Err(registry_error(event, 6));
    }
    if flags & REG_APP_HIVE != 0 {
        if access & !0x300 == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if access & 0x200 != 0 {
            return Err(super::STATUS_NOT_SUPPORTED);
        }
        if access & 0x0100_0000 != 0 {
            return Err(super::STATUS_PRIVILEGE_NOT_HELD);
        }
        if access & !0xf20f_013f != 0 {
            return Err(STATUS_ACCESS_DENIED);
        }
        log::warn!(
            "ntdll!NtLoadKeyEx: private application hive (flags={flags:#x}, access={access:#x}) unavailable without a guest REGF hive persistence provider"
        );
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    hive_right(SE_RESTORE_PRIVILEGE, "NtLoadKeyEx")
}

pub unsafe extern "win64" fn NtLoadKeyEx(
    attr: *const c_void,
    file: *mut c_void,
    flags: u32,
    trust: HANDLE,
    event: HANDLE,
    access: u32,
    root: *mut HANDLE,
    io: *mut c_void,
) -> NTSTATUS {
    status(load_hive(attr, file, flags, trust, event, access, root, io))
}

pub unsafe extern "win64" fn NtLoadKey2(
    attr: *const c_void,
    file: *mut c_void,
    flags: u32,
) -> NTSTATUS {
    NtLoadKeyEx(
        attr,
        file,
        flags,
        ptr::null_mut(),
        ptr::null_mut(),
        0,
        ptr::null_mut(),
        ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn NtLoadKey(attr: *const c_void, file: *mut c_void) -> NTSTATUS {
    NtLoadKey2(attr, file, 0)
}

pub unsafe extern "win64" fn NtUnloadKey(attr: *mut c_void) -> NTSTATUS {
    if attr.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    status(hive_target(attr).and_then(|_| hive_right(SE_RESTORE_PRIVILEGE, "NtUnloadKey")))
}

pub unsafe extern "win64" fn NtReplaceKey(
    new_file: *mut c_void,
    key: HANDLE,
    old_file: *mut c_void,
) -> NTSTATUS {
    status(
        require_key(key, 0)
            .and_then(|_| hive_file(new_file))
            .and_then(|_| hive_file(old_file))
            .and_then(|_| hive_right(SE_RESTORE_PRIVILEGE, "NtReplaceKey")),
    )
}

pub unsafe extern "win64" fn NtSaveKey(key: HANDLE, file: HANDLE) -> NTSTATUS {
    status(
        require_key(key, 0)
            .and_then(|_| file_handle(file, FILE_WRITE_DATA))
            .and_then(|_| hive_right(SE_BACKUP_PRIVILEGE, "NtSaveKey")),
    )
}

pub unsafe extern "win64" fn NtRestoreKey(key: HANDLE, file: HANDLE, flags: u32) -> NTSTATUS {
    // REG_WHOLE_HIVE_VOLATILE, REG_REFRESH_HIVE, REG_FORCE_RESTORE
    if flags & !0xb != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    status(
        require_key(key, 0)
            .and_then(|_| file_handle(file, FILE_READ_DATA))
            .and_then(|_| hive_right(SE_RESTORE_PRIVILEGE, "NtRestoreKey")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{self, Event};
    use crate::misc::ktmw32;
    use crate::ntdll::{
        NtCreateFile, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_HANDLE,
        STATUS_INVALID_INFO_CLASS, STATUS_NOT_SUPPORTED, STATUS_OBJECT_TYPE_MISMATCH,
        STATUS_PRIVILEGE_NOT_HELD,
    };
    use std::os::unix::fs::DirBuilderExt;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                handles::close(self.0);
            }
        }
    }

    struct ScratchDir {
        _mount: crate::path::tests::ScopedMountGuard,
        root: std::path::PathBuf,
    }

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("nt-regwrite-{tag}-{}-{stamp}", std::process::id()));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&root)
                .unwrap();
            let win_root = format!(r"Q:\nt-regwrite-{tag}");
            Self {
                _mount: crate::path::tests::scoped_mount_for_test(&win_root, &root),
                root,
            }
        }

        unsafe fn open_file(&self, leaf: &str, access: u32) -> OwnedHandle {
            std::fs::write(self.root.join(leaf), b"").unwrap();
            let win_path = format!(r"\??\Q:\nt-regwrite-hive\{leaf}");
            let mut wide: Vec<u16> = win_path.encode_utf16().collect();
            let name = UNICODE_STRING {
                len: (wide.len() * 2) as u16,
                max: (wide.len() * 2) as u16,
                buf: wide.as_mut_ptr(),
            };
            let mut oa = [0u8; 48];
            oa.as_mut_ptr().cast::<u32>().write_unaligned(48);
            oa.as_mut_ptr()
                .add(16)
                .cast::<*const UNICODE_STRING>()
                .write_unaligned(&name);
            let mut iosb = [0u8; 16];
            let mut handle = null_mut();
            let rc = NtCreateFile(
                &mut handle,
                access,
                oa.as_ptr().cast(),
                iosb.as_mut_ptr(),
                null(),
                0x80,
                7,
                1, // FILE_OPEN
                0x60, // FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE
                null_mut(),
                0,
            );
            assert_eq!(rc, STATUS_SUCCESS);
            assert!(!handle.is_null());
            OwnedHandle(handle)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    unsafe fn make_oa(root: HANDLE, name: &UNICODE_STRING) -> [u8; 48] {
        let mut oa = [0u8; 48];
        oa.as_mut_ptr().cast::<u32>().write_unaligned(48);
        oa.as_mut_ptr()
            .add(8)
            .cast::<HANDLE>()
            .write_unaligned(root);
        oa.as_mut_ptr()
            .add(16)
            .cast::<*const UNICODE_STRING>()
            .write_unaligned(name);
        oa.as_mut_ptr().add(24).cast::<u32>().write_unaligned(0x40);
        oa
    }

    unsafe fn make_test_key(leaf: &str, access: u32) -> (OwnedHandle, OwnedHandle) {
        let mut user = null_mut();
        assert_eq!(advapi32::RegOpenCurrentUser(KEY_ALL_ACCESS, &mut user), 0);
        let user = OwnedHandle(user);
        let mut wide: Vec<u16> = leaf.encode_utf16().collect();
        let name = UNICODE_STRING {
            len: (wide.len() * 2) as u16,
            max: (wide.len() * 2) as u16,
            buf: wide.as_mut_ptr(),
        };
        let oa = make_oa(user.0, &name);
        let mut key = null_mut();
        let mut disp = 0;
        assert_eq!(
            NtCreateKey(&mut key, access, oa.as_ptr().cast(), 0, null(), 0, &mut disp),
            STATUS_SUCCESS
        );
        (user, OwnedHandle(key))
    }

    #[test]
    fn set_information_key_validates_lengths_access_and_flag_bits() {
        unsafe {
            let (_user, rw) = make_test_key("PortFactorySetInfoKeyTestV1", KEY_ALL_ACCESS);
            let (_user2, ro) = make_test_key("PortFactorySetInfoKeyTestV1", 1); // KEY_QUERY_VALUE
            let mut ticks = 0x01d8_1234_5678_9abcu64;
            assert_eq!(
                NtSetInformationKey(rw.0, 0, (&mut ticks as *mut u64).cast(), 4),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(
                NtSetInformationKey(ro.0, 0, (&mut ticks as *mut u64).cast(), 8),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtSetInformationKey(rw.0, 0, (&mut ticks as *mut u64).cast(), 8),
                STATUS_SUCCESS
            );

            let mut word = 0u32;
            let ptr = (&mut word as *mut u32).cast();
            for class in 1..=6 {
                assert_eq!(
                    NtSetInformationKey(rw.0, class, ptr, 8),
                    STATUS_INFO_LENGTH_MISMATCH
                );
                assert_eq!(
                    NtSetInformationKey(rw.0, class, null_mut(), 4),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(
                    NtSetInformationKey(null_mut(), class, ptr, 4),
                    STATUS_INVALID_HANDLE
                );
            }
            // Classes 1, 2, 3, 4, 6 require KEY_SET_VALUE; class 5 (HandleTags) only requires an open key.
            for class in [1, 2, 3, 4, 6] {
                assert_eq!(
                    NtSetInformationKey(ro.0, class, ptr, 4),
                    STATUS_ACCESS_DENIED
                );
            }
            assert_eq!(NtSetInformationKey(ro.0, 5, ptr, 4), STATUS_NOT_SUPPORTED);

            // Undefined flag bits fail with STATUS_INVALID_PARAMETER.
            for (class, bad, good) in [(1, 0x10, 0x5), (2, 0x1, 0x2), (3, 0x8, 0x3), (6, 0x10, 0x1)]
            {
                ptr.cast::<u32>().write_unaligned(bad);
                assert_eq!(
                    NtSetInformationKey(rw.0, class, ptr, 4),
                    STATUS_INVALID_PARAMETER
                );
                ptr.cast::<u32>().write_unaligned(good);
                assert_eq!(
                    NtSetInformationKey(rw.0, class, ptr, 4),
                    STATUS_NOT_SUPPORTED
                );
            }
            assert_eq!(
                NtSetInformationKey(rw.0, 7, ptr, 4),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                NtSetInformationKey(rw.0, -1, ptr, 4),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(NtDeleteKey(rw.0), STATUS_SUCCESS);
        }
    }

    #[test]
    fn notify_validates_apc_pointer_and_event_without_registering_partial_watch() {
        unsafe {
            let (_user, key) = make_test_key("PortFactoryNotifyApcTestV1", KEY_ALL_ACCESS);
            let event = OwnedHandle(handles::insert(Arc::new(Event::new(true, true, None))));
            let mut ios = [0xa5u8; 18];
            let io = ios.as_mut_ptr().add(1).cast();
            let marker = 0u8;
            let valid_apc = (&marker as *const u8).cast();

            assert_eq!(
                NtNotifyChangeKey(key.0, null_mut(), 1usize as *const c_void, null_mut(), io, 4, 0, null_mut(), 0, 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtNotifyChangeKey(key.0, null_mut(), valid_apc, null_mut(), io, 0, 0, null_mut(), 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtNotifyChangeKey(key.0, 0xdeadusize as HANDLE, valid_apc, null_mut(), io, 4, 0, null_mut(), 0, 1),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtNotifyChangeKey(key.0, key.0, valid_apc, null_mut(), io, 4, 0, null_mut(), 0, 1),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtNotifyChangeKey(key.0, event.0, valid_apc, null_mut(), io, 4, 0, null_mut(), 0, 1),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtNotifyChangeKey(key.0, null_mut(), valid_apc, null_mut(), io, 4, 0, null_mut(), 0, 1),
                STATUS_NOT_SUPPORTED
            );
            // Rejection must not touch IO_STATUS_BLOCK or reset the event.
            assert_eq!(ios, [0xa5; 18]);
            assert_eq!(
                super::super::NtWaitForSingleObject(event.0, 0, &0),
                STATUS_SUCCESS
            );
            assert_eq!(NtDeleteKey(key.0), STATUS_SUCCESS);
        }
    }

    #[test]
    fn transacted_key_checks_access_overlap_and_transaction_lifecycle() {
        unsafe {
            let (_user, rw) = make_test_key("PortFactoryTxnKeyTestV1", KEY_ALL_ACCESS);
            let (_user2, ro) = make_test_key("PortFactoryTxnKeyTestV1", 1);
            let mut child_w: Vec<u16> = "Child".encode_utf16().collect();
            let child = UNICODE_STRING {
                len: (child_w.len() * 2) as u16,
                max: (child_w.len() * 2) as u16,
                buf: child_w.as_mut_ptr(),
            };
            let oa_rw = make_oa(rw.0, &child);
            let oa_ro = make_oa(ro.0, &child);
            let tx = OwnedHandle(ktmw32::CreateTransaction(
                null(),
                null(),
                0,
                0,
                0,
                0,
                null(),
            ));
            assert!(!tx.0.is_null());

            let sentinel = 0x55aausize as HANDLE;
            let mut out = sentinel;
            let mut disp = 0xfeed;
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0x3133);

            // Overlapping output and disposition pointers.
            let mut overlap = [0u8; 16];
            assert_eq!(
                NtCreateKeyTransacted(
                    overlap.as_mut_ptr().cast(),
                    KEY_ALL_ACCESS,
                    oa_rw.as_ptr().cast(),
                    0,
                    null(),
                    0,
                    tx.0,
                    overlap.as_mut_ptr().add(4).cast(),
                ),
                STATUS_INVALID_PARAMETER
            );
            // 32-bit view, SACL access, and read-only parent access checks.
            assert_eq!(
                NtCreateKeyTransacted(&mut out, 0x201, oa_rw.as_ptr().cast(), 0, null(), 0, tx.0, &mut disp),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtCreateKeyTransacted(&mut out, 0x0100_0000, oa_rw.as_ptr().cast(), 0, null(), 0, tx.0, &mut disp),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtCreateKeyTransacted(&mut out, KEY_ALL_ACCESS, oa_ro.as_ptr().cast(), 0, null(), 0, tx.0, &mut disp),
                STATUS_ACCESS_DENIED
            );
            // Wrong transaction handle type and REG_OPTION_BACKUP_RESTORE privilege check.
            assert_eq!(
                NtOpenKeyTransacted(&mut out, 1, oa_rw.as_ptr().cast(), rw.0),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtCreateKeyTransacted(&mut out, KEY_ALL_ACCESS, oa_rw.as_ptr().cast(), 0, null(), 4, tx.0, &mut disp),
                STATUS_PRIVILEGE_NOT_HELD
            );
            // Active transaction cleanly rejects enlistment without mutating outputs.
            assert_eq!(
                NtCreateKeyTransacted(&mut out, KEY_ALL_ACCESS, oa_rw.as_ptr().cast(), 0, null(), 0, tx.0, &mut disp),
                STATUS_TRANSACTIONAL_OPEN_NOT_ALLOWED
            );
            assert_eq!(out, sentinel);
            assert_eq!(disp, 0xfeed);
            assert_eq!(NtRollbackTransaction(tx.0, 0), STATUS_SUCCESS);
            assert_eq!(
                NtOpenKeyTransacted(&mut out, 1, oa_rw.as_ptr().cast(), tx.0),
                STATUS_TRANSACTION_NOT_ACTIVE
            );
            assert_eq!(crate::teb::last_error(), 0x3133);
            crate::teb::set_last_error(saved);
            assert_eq!(NtDeleteKey(rw.0), STATUS_SUCCESS);
        }
    }

    #[test]
    fn hive_apis_enforce_access_privileges_and_app_hive_validation() {
        unsafe {
            let (_user, key) = make_test_key("PortFactoryHiveTestV1", KEY_ALL_ACCESS);
            let mut sub_w: Vec<u16> = "HiveSub".encode_utf16().collect();
            let sub = UNICODE_STRING {
                len: (sub_w.len() * 2) as u16,
                max: (sub_w.len() * 2) as u16,
                buf: sub_w.as_mut_ptr(),
            };
            let mut file_w: Vec<u16> = r"\??\C:\synthetic.hiv".encode_utf16().collect();
            let file_us = UNICODE_STRING {
                len: (file_w.len() * 2) as u16,
                max: (file_w.len() * 2) as u16,
                buf: file_w.as_mut_ptr(),
            };
            let target_oa = make_oa(key.0, &sub);
            let mut file_oa = make_oa(null_mut(), &file_us);

            let sentinel = 0x7788usize as HANDLE;
            let mut root = sentinel;
            let mut ios = [0x99u8; 16];
            // REG_APP_HIVE requires root output, non-overlapping io, and valid access mask.
            assert_eq!(
                NtLoadKeyEx(
                    target_oa.as_ptr().cast(),
                    file_oa.as_mut_ptr().cast(),
                    0x10,
                    null_mut(),
                    null_mut(),
                    1,
                    null_mut(),
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtLoadKeyEx(
                    target_oa.as_ptr().cast(),
                    file_oa.as_mut_ptr().cast(),
                    0x10,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut root,
                    ios.as_mut_ptr().cast(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtLoadKeyEx(
                    target_oa.as_ptr().cast(),
                    file_oa.as_mut_ptr().cast(),
                    0x10,
                    null_mut(),
                    null_mut(),
                    0x0100_0000,
                    &mut root,
                    ios.as_mut_ptr().cast(),
                ),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtLoadKeyEx(
                    target_oa.as_ptr().cast(),
                    file_oa.as_mut_ptr().cast(),
                    0x10,
                    null_mut(),
                    null_mut(),
                    1,
                    &mut root,
                    ios.as_mut_ptr().cast(),
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(root, sentinel);
            assert_eq!(ios, [0x99; 16]);

            // Standard hive load/unload/replace require SeRestorePrivilege.
            assert_eq!(
                NtLoadKey(target_oa.as_ptr().cast(), file_oa.as_mut_ptr().cast()),
                STATUS_PRIVILEGE_NOT_HELD
            );
            let mut unload_oa = target_oa;
            assert_eq!(NtUnloadKey(unload_oa.as_mut_ptr().cast()), STATUS_PRIVILEGE_NOT_HELD);
            assert_eq!(
                NtReplaceKey(file_oa.as_mut_ptr().cast(), key.0, file_oa.as_mut_ptr().cast()),
                STATUS_PRIVILEGE_NOT_HELD
            );

            // NtSaveKey and NtRestoreKey check FileObj read/write rights before privilege check.
            let scratch = ScratchDir::new("hive");
            let ro_file = scratch.open_file("ro.hiv", FILE_READ_DATA);
            let wo_file = scratch.open_file("wo.hiv", FILE_WRITE_DATA);
            assert_eq!(NtSaveKey(key.0, ro_file.0), STATUS_ACCESS_DENIED);
            assert_eq!(NtSaveKey(key.0, wo_file.0), STATUS_PRIVILEGE_NOT_HELD);
            assert_eq!(NtRestoreKey(key.0, wo_file.0, 0), STATUS_ACCESS_DENIED);
            assert_eq!(NtRestoreKey(key.0, ro_file.0, 0), STATUS_PRIVILEGE_NOT_HELD);

            assert_eq!(NtDeleteKey(key.0), STATUS_SUCCESS);
        }
    }
}
