//! Read-only views of the runtime's in-memory guest service table.
//! No host services, configuration writes, account data or launch operations.
//!
//! ABI and error contracts adapted from Wine 12.0-rc2
//! dlls/{advapi32,sechost}/service.c, dlls/advapi32/tests/service.c,
//! programs/services/rpc.c and include/winsvc.h.
//! Copyright 1995 Sven Verdoolaege, 2005 Mike McCormack,
//! 2007 Rolf Kalbermatter and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Paging and dependency order follow Microsoft Learn's
//! EnumServicesStatusExW and EnumDependentServicesW contracts.

use super::{
    acl, err, handles, services, ScmObj, ServiceEntry, ServiceHandleObj, ERROR_ACCESS_DENIED,
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
    ERROR_SERVICE_DOES_NOT_EXIST, SERVICE_CONFIG_DESCRIPTION, SERVICE_STATUS, SERVICE_STOPPED,
};
use crate::kernel32::memory::inaccessible;
use crate::types::err::{ERROR_INVALID_ADDRESS, ERROR_INVALID_DATA};
use crate::types::{BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use std::collections::{HashMap, VecDeque};
use std::ptr;
use std::sync::Arc;

const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_CIRCULAR_DEPENDENCY: u32 = 1059;
const SC_MANAGER_ENUMERATE_SERVICE: u32 = 4;
const SERVICE_QUERY_CONFIG: u32 = 1;
const SERVICE_ENUMERATE_DEPENDENTS: u32 = 8;
const SERVICE_TYPE_ALL: u32 = 0x13f;
const MAX_CONFIG_BYTES: usize = 8192;

pub(super) fn may_read(access: u32, required: u32) -> bool {
    access & (required | 0x8000_0000 | 0x1000_0000 | 0x0200_0000) != 0
}

// Microsoft Learn, LockServiceDatabase: since Vista a successful call
// issues a compatibility handle but does not lock the database. Keep the
// originating manager alive until the matching UnlockServiceDatabase.
struct DatabaseLock {
    _manager: Arc<ScmObj>,
}

impl handles::KObject for DatabaseLock {
    fn type_name(&self) -> &'static str {
        "ServiceDatabaseLock"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

const SC_MANAGER_LOCK: u32 = 8;
const SC_MANAGER_QUERY_LOCK_STATUS: u32 = 0x10;
const ERROR_INVALID_SERVICE_LOCK: u32 = 1071;

pub unsafe extern "win64" fn LockServiceDatabase(manager: HANDLE) -> HANDLE {
    let Some(obj) = handles::get_as::<ScmObj>(manager) else {
        return err(ERROR_INVALID_HANDLE, ptr::null_mut());
    };
    // Wine programs/services/rpc.c maps GENERIC_EXECUTE to SC_MANAGER_LOCK.
    if obj.access & (SC_MANAGER_LOCK | 0x2000_0000 | 0x1000_0000 | 0x0200_0000) == 0 {
        return err(ERROR_ACCESS_DENIED, ptr::null_mut());
    }
    handles::insert(Arc::new(DatabaseLock { _manager: obj }))
}

pub unsafe extern "win64" fn UnlockServiceDatabase(lock: HANDLE) -> BOOL {
    if handles::get_as::<DatabaseLock>(lock).is_none() || !handles::close(lock) {
        return err(ERROR_INVALID_SERVICE_LOCK, FALSE);
    }
    TRUE
}

unsafe fn query_lock_status(
    manager: HANDLE,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    let Some(obj) = handles::get_as::<ScmObj>(manager) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    if !may_read(obj.access, SC_MANAGER_QUERY_LOCK_STATUS) {
        return err(ERROR_ACCESS_DENIED, FALSE);
    }
    // MS-SCMR RQueryServiceLockStatusW (opnum 18) reports the required
    // bytes on both success and a short-buffer return. The guest database
    // has no exclusive owner. A and W therefore use the same x64 layout.
    const BYTES: u32 = 24;
    let short = capacity < BYTES;
    if needed.is_null()
        || (!short && output.is_null())
        || !super::trustee::valid_outputs(&[
            (needed as usize, 4),
            (if short { 0 } else { output as usize }, BYTES as usize),
        ])
    {
        return err(ERROR_INVALID_ADDRESS, FALSE);
    }
    needed.write_unaligned(BYTES);
    if short {
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    output.cast::<u32>().write_unaligned(0); // fIsLocked
    output
        .add(8)
        .cast::<*mut u8>()
        .write_unaligned(ptr::null_mut()); // lpLockOwner
    output.add(16).cast::<u32>().write_unaligned(0); // dwLockDuration
    TRUE
}

pub unsafe extern "win64" fn QueryServiceLockStatusW(
    manager: HANDLE,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    query_lock_status(manager, output, capacity, needed)
}

pub unsafe extern "win64" fn QueryServiceLockStatusA(
    manager: HANDLE,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    query_lock_status(manager, output, capacity, needed)
}

unsafe fn text(input: *const u8, wide: bool) -> Result<String, u32> {
    if !acl::readable_name(input, !wide) {
        return Err(ERROR_INVALID_ADDRESS);
    }
    Ok(if wide {
        crate::strings::from_wide(input.cast())
    } else {
        crate::strings::from_ansi(input)
    })
}

fn encode(input: &str, wide: bool) -> Vec<u8> {
    if wide {
        input
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        input.bytes().chain([0]).collect()
    }
}

// Capture only the caller's MULTI_SZ dependency list. The account and
// password arguments of the existing record insertion path are never read.
pub(super) unsafe fn dependencies(input: *const u8, wide: bool) -> Result<Vec<String>, u32> {
    if input.is_null() {
        return Ok(Vec::new());
    }
    let stride = if wide { 2 } else { 1 };
    let mut list = Vec::new();
    let mut raw = Vec::new();
    let mut checked = 0;
    for offset in (0..MAX_CONFIG_BYTES).step_by(stride) {
        while offset + stride > checked {
            let address = input.wrapping_add(checked) as usize;
            let bytes = (4096 - (address & 4095)).min(MAX_CONFIG_BYTES - checked);
            if inaccessible(address, bytes, false).is_some() {
                return Err(ERROR_INVALID_ADDRESS);
            }
            checked += bytes;
        }
        let value = if wide {
            input.add(offset).cast::<u16>().read_unaligned()
        } else {
            input.add(offset).read() as u16
        };
        if value != 0 {
            raw.push(value);
            continue;
        }
        if raw.is_empty() {
            return Ok(list);
        }
        let item = if wide {
            String::from_utf16(&raw).map_err(|_| ERROR_INVALID_DATA)?
        } else {
            String::from_utf8(raw.iter().map(|&n| n as u8).collect())
                .map_err(|_| ERROR_INVALID_DATA)?
        };
        list.push(item);
        raw.clear();
    }
    Err(ERROR_INVALID_DATA)
}

pub(super) unsafe fn ansi_dependencies(input: LPCSTR) -> Result<Vec<u16>, u32> {
    let mut result = Vec::new();
    for dep in dependencies(input, false)? {
        result.extend(dep.encode_utf16().chain([0]));
    }
    result.push(0);
    Ok(result)
}

fn snapshot() -> Vec<Arc<ServiceEntry>> {
    let mut entries: Vec<_> = services().lock().unwrap().values().cloned().collect();
    entries.sort_unstable_by_key(|s| s.sequence);
    entries
}

unsafe fn service_name(
    manager: HANDLE,
    input: *const u8,
    output: *mut u8,
    length: *mut u32,
    wide: bool,
    by_display: bool,
) -> BOOL {
    if handles::get_as::<ScmObj>(manager).is_none() {
        return err(ERROR_INVALID_HANDLE, FALSE);
    }
    if length.is_null() || input.is_null() {
        return err(ERROR_INVALID_ADDRESS, FALSE);
    }
    let name = match text(input, wide) {
        Ok(s) => s.to_uppercase(),
        Err(e) => return err(e, FALSE),
    };
    let found = snapshot().into_iter().find_map(|s| {
        let display = &s.config.lock().unwrap().display_name;
        if by_display {
            (display.to_uppercase() == name).then(|| s.name.clone())
        } else {
            (s.name.to_uppercase() == name).then(|| display.clone())
        }
    });
    let capacity = length.read_unaligned() as usize;
    let Some(value) = found else {
        if !output.is_null() && capacity > 0 {
            if wide {
                output.cast::<u16>().write_unaligned(0);
            } else {
                output.write(0);
            }
        }
        return err(ERROR_SERVICE_DOES_NOT_EXIST, FALSE);
    };
    let data = encode(&value, wide);
    let units = value.encode_utf16().count();
    if output.is_null() || capacity < if wide { units + 1 } else { data.len() } {
        if !output.is_null() && capacity > 0 {
            if wide {
                output.cast::<u16>().write_unaligned(0);
            } else {
                output.write(0);
            }
        }
        // The ANSI wrappers estimate two bytes per UTF-16 unit, and leave
        // the supplied capacity untouched on success (Wine service tests).
        let needed = if wide {
            units
        } else {
            (units * 2).max(data.len())
        };
        length.write_unaligned(needed as u32);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    ptr::copy_nonoverlapping(data.as_ptr(), output, data.len());
    if wide {
        length.write_unaligned(units as u32);
    }
    TRUE
}

pub unsafe extern "win64" fn GetServiceDisplayNameA(
    manager: HANDLE,
    key: LPCSTR,
    display: LPSTR,
    len: *mut u32,
) -> BOOL {
    service_name(manager, key, display, len, false, false)
}

pub unsafe extern "win64" fn GetServiceDisplayNameW(
    manager: HANDLE,
    key: LPCWSTR,
    display: LPWSTR,
    len: *mut u32,
) -> BOOL {
    service_name(manager, key.cast(), display.cast(), len, true, false)
}

pub unsafe extern "win64" fn GetServiceKeyNameA(
    manager: HANDLE,
    display: LPCSTR,
    key: LPSTR,
    len: *mut u32,
) -> BOOL {
    service_name(manager, display, key, len, false, true)
}

pub unsafe extern "win64" fn GetServiceKeyNameW(
    manager: HANDLE,
    display: LPCWSTR,
    key: LPWSTR,
    len: *mut u32,
) -> BOOL {
    service_name(manager, display.cast(), key.cast(), len, true, true)
}

fn read_entry(handle: HANDLE, required: u32) -> Result<Arc<ServiceEntry>, u32> {
    let obj = handles::get_as::<ServiceHandleObj>(handle).ok_or(ERROR_INVALID_HANDLE)?;
    if !may_read(obj.access, required) {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(Arc::clone(&obj.entry))
}

unsafe fn config(
    handle: HANDLE,
    level: Option<u32>,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
    wide: bool,
) -> BOOL {
    if needed.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let entry = match read_entry(handle, SERVICE_QUERY_CONFIG) {
        Ok(e) => e,
        Err(e) => return err(e, FALSE),
    };
    let cfg = entry.config.lock().unwrap().clone();
    if inaccessible(needed as usize, 4, true).is_some() {
        return err(ERROR_INVALID_ADDRESS, FALSE);
    }
    let (header, strings) = match level {
        Some(SERVICE_CONFIG_DESCRIPTION) => (8, vec![(0, encode(&cfg.description, wide))]),
        Some(3) => (4, Vec::new()),
        Some(_) => return err(ERROR_INVALID_LEVEL, FALSE),
        None => {
            let mut strings = vec![(16, encode(&cfg.binary_path, wide))];
            if !cfg.load_group.is_empty() {
                strings.push((24, encode(&cfg.load_group, wide)));
            }
            if !cfg.dependencies.is_empty() {
                let mut multi = Vec::new();
                for name in &cfg.dependencies {
                    multi.extend(encode(name, wide));
                }
                multi.extend(encode("", wide));
                strings.push((40, multi));
            }
            strings.push((56, encode(&cfg.display_name, wide)));
            (64, strings)
        }
    };
    let size = header + strings.iter().map(|(_, s)| s.len()).sum::<usize>();
    let Ok(size32) = u32::try_from(size) else {
        return err(ERROR_INVALID_DATA, FALSE);
    };
    needed.write_unaligned(size32);
    if output.is_null() || capacity < size32 || size > MAX_CONFIG_BYTES {
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    if inaccessible(output as usize, size, true).is_some() {
        return err(ERROR_INVALID_ADDRESS, FALSE);
    }
    ptr::write_bytes(output, 0, header);
    if level == Some(3) {
        output.cast::<u32>().write_unaligned(cfg.delayed as u32);
    }
    if level.is_none() {
        output.add(32).cast::<u32>().write_unaligned(cfg.tag);
        output.cast::<u32>().write_unaligned(cfg.service_type);
        output.add(4).cast::<u32>().write_unaligned(cfg.start_type);
        output
            .add(8)
            .cast::<u32>()
            .write_unaligned(cfg.error_control);
    }
    let mut offset = header;
    for (at, s) in strings {
        output
            .add(at)
            .cast::<*mut u8>()
            .write_unaligned(output.add(offset));
        ptr::copy_nonoverlapping(s.as_ptr(), output.add(offset), s.len());
        offset += s.len();
    }
    TRUE
}

pub unsafe extern "win64" fn QueryServiceConfigA(
    handle: HANDLE,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    config(handle, None, output, capacity, needed, false)
}

pub unsafe extern "win64" fn QueryServiceConfigW(
    handle: HANDLE,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    config(handle, None, output, capacity, needed, true)
}

pub unsafe extern "win64" fn QueryServiceConfig2A(
    handle: HANDLE,
    level: u32,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    config(handle, Some(level), output, capacity, needed, false)
}

pub unsafe extern "win64" fn QueryServiceConfig2W(
    handle: HANDLE,
    level: u32,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    config(handle, Some(level), output, capacity, needed, true)
}

struct Row {
    sequence: u32,
    key: Vec<u8>,
    display: Vec<u8>,
    status: SERVICE_STATUS,
}

fn row(entry: &ServiceEntry, wide: bool, types: u32, states: u32) -> Option<Row> {
    let status = *entry.status.lock().unwrap();
    let bit = if status.dwCurrentState == SERVICE_STOPPED {
        2
    } else {
        1
    };
    if status.dwServiceType & types == 0 || states & bit == 0 {
        return None;
    }
    Some(Row {
        sequence: entry.sequence,
        key: encode(&entry.name, wide),
        display: encode(&entry.config.lock().unwrap().display_name, wide),
        status,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Enumeration {
    Status,
    Process,
    Dependents,
    Group,
}

struct Page {
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
    kind: Enumeration,
}

impl Page {
    unsafe fn begin(&self) -> Result<(), u32> {
        if self.needed.is_null()
            || self.returned.is_null()
            || !super::trustee::valid_outputs(&[
                (self.needed as usize, 4),
                (self.returned as usize, 4),
                (self.resume as usize, 4),
            ])
        {
            return Err(ERROR_INVALID_ADDRESS);
        }
        self.needed.write_unaligned(0);
        self.returned.write_unaligned(0);
        if self.capacity != 0 && self.buffer.is_null() {
            return Err(ERROR_INVALID_ADDRESS);
        }
        Ok(())
    }

    unsafe fn write(&self, rows: &[Row]) -> BOOL {
        let dependents = self.kind == Enumeration::Dependents;
        // x64 ENUM_SERVICE_STATUS and ENUM_SERVICE_STATUS_PROCESS contain
        // two pointers followed by 28 or 36 bytes and 4 bytes of tail padding.
        let stride = if self.kind == Enumeration::Process {
            56
        } else {
            48
        };
        let limit = if dependents { 64_000 } else { 256 * 1024 };
        let capacity = (self.capacity as usize).min(limit);
        let mut total = 0usize;
        let mut fitted = 0;
        let mut available = 0usize;
        for r in rows {
            total += stride + r.key.len() + r.display.len();
            if total <= capacity {
                fitted += 1;
                available = total;
            }
        }
        if dependents && fitted < rows.len() {
            fitted = 0;
            available = 0;
        }
        let Ok(remaining) = u32::try_from(total - available) else {
            return err(ERROR_INVALID_DATA, FALSE);
        };
        // MS-SCMR 3.1.4.33 specifies the required byte count even on
        // success for REnumServiceGroupW. Ordinary status APIs expose only
        // the number of bytes left after the current page.
        let required = if self.kind == Enumeration::Group && remaining == 0 {
            total as u32
        } else {
            remaining
        };
        if available != 0
            && !super::trustee::valid_outputs(&[
                (self.needed as usize, 4),
                (self.returned as usize, 4),
                (self.resume as usize, 4),
                (self.buffer as usize, available),
            ])
        {
            return err(ERROR_INVALID_ADDRESS, FALSE);
        }
        let mut tail = stride * fitted;
        for (i, row) in rows.iter().take(fitted).enumerate() {
            let rec = self.buffer.add(i * stride);
            rec.write_bytes(0, stride);
            for (offset, bytes) in [(0, &row.key), (8, &row.display)] {
                let dest = self.buffer.add(tail);
                rec.add(offset).cast::<*mut u8>().write_unaligned(dest);
                ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
                tail += bytes.len();
            }
            rec.add(16)
                .cast::<SERVICE_STATUS>()
                .write_unaligned(row.status);
            if self.kind == Enumeration::Process && row.status.dwCurrentState != SERVICE_STOPPED {
                rec.add(44)
                    .cast::<u32>()
                    .write_unaligned(std::process::id());
            }
        }
        self.needed.write_unaligned(required);
        self.returned.write_unaligned(fitted as u32);
        if !self.resume.is_null() {
            self.resume
                .write_unaligned(rows.get(fitted).map_or(0, |r| r.sequence));
        }
        if remaining == 0 {
            TRUE
        } else {
            err(ERROR_MORE_DATA, FALSE)
        }
    }
}

unsafe fn enumerate(
    manager: HANDLE,
    level: u32,
    types: u32,
    states: u32,
    page: Page,
    group: *const u8,
    wide: bool,
) -> BOOL {
    if level != 0 {
        return err(ERROR_INVALID_LEVEL, FALSE);
    }
    let Some(obj) = handles::get_as::<ScmObj>(manager) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    if let Err(e) = page.begin() {
        return err(e, FALSE);
    }
    if types == 0 || types & !SERVICE_TYPE_ALL != 0 || !(1..=3).contains(&states) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !may_read(obj.access, SC_MANAGER_ENUMERATE_SERVICE) {
        return err(ERROR_ACCESS_DENIED, FALSE);
    }
    let group = if group.is_null() {
        None
    } else {
        match text(group, wide) {
            Ok(s) => Some(s.to_uppercase()),
            Err(e) => return err(e, FALSE),
        }
    };
    let entries = snapshot();
    if group.as_ref().is_some_and(|g| {
        !g.is_empty()
            && !entries
                .iter()
                .any(|e| e.config.lock().unwrap().load_group.to_uppercase() == *g)
    }) {
        return err(ERROR_SERVICE_DOES_NOT_EXIST, FALSE);
    }
    let cursor = if page.resume.is_null() {
        0
    } else {
        page.resume.read_unaligned()
    };
    let rows: Vec<_> = entries
        .iter()
        .filter(|s| {
            s.sequence >= cursor
                && group
                    .as_ref()
                    .is_none_or(|g| s.config.lock().unwrap().load_group.to_uppercase() == *g)
        })
        .filter_map(|entry| row(entry, wide, types, states))
        .collect();
    page.write(&rows)
}

pub unsafe extern "win64" fn EnumServicesStatusA(
    manager: HANDLE,
    types: u32,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
) -> BOOL {
    enumerate(
        manager,
        0,
        types,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume,
            kind: Enumeration::Status,
        },
        ptr::null(),
        false,
    )
}

pub unsafe extern "win64" fn EnumServicesStatusW(
    manager: HANDLE,
    types: u32,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
) -> BOOL {
    enumerate(
        manager,
        0,
        types,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume,
            kind: Enumeration::Status,
        },
        ptr::null(),
        true,
    )
}

// Wine 12 marks the client entry as a stub. The wire contract is the
// nine-argument REnumServiceGroupW method in include/wine/svcctl.idl
// (opnum 35), using ENUM_SERVICE_STATUSW rather than the Ex layout.
pub unsafe extern "win64" fn EnumServiceGroupW(
    manager: HANDLE,
    types: u32,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
    group: LPCWSTR,
) -> BOOL {
    enumerate(
        manager,
        0,
        types,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume,
            kind: Enumeration::Group,
        },
        group.cast(),
        true,
    )
}

pub unsafe extern "win64" fn EnumServiceGroupA(
    manager: HANDLE,
    types: u32,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
    group: LPCSTR,
) -> BOOL {
    enumerate(
        manager,
        0,
        types,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume,
            kind: Enumeration::Group,
        },
        group,
        false,
    )
}

pub unsafe extern "win64" fn EnumServicesStatusExA(
    manager: HANDLE,
    level: u32,
    types: u32,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
    group: LPCSTR,
) -> BOOL {
    enumerate(
        manager,
        level,
        types,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume,
            kind: Enumeration::Process,
        },
        group,
        false,
    )
}

pub unsafe extern "win64" fn EnumServicesStatusExW(
    manager: HANDLE,
    level: u32,
    types: u32,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
    resume: *mut u32,
    group: LPCWSTR,
) -> BOOL {
    enumerate(
        manager,
        level,
        types,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume,
            kind: Enumeration::Process,
        },
        group.cast(),
        true,
    )
}

// Follow only hard, named dependencies. A +group dependency needs at least one
// member, so it depends on a particular service only for a single-member group.
// Topological order is reversed so children precede all of their prerequisites.
fn dependent_entries(
    root: &Arc<ServiceEntry>,
    entries: &[Arc<ServiceEntry>],
) -> Result<Vec<usize>, u32> {
    let Some(start) = entries.iter().position(|e| Arc::ptr_eq(e, root)) else {
        return Ok(Vec::new());
    };
    let mut by_name = HashMap::new();
    let mut groups: HashMap<String, Option<usize>> = HashMap::new();
    for (i, s) in entries.iter().enumerate() {
        by_name.insert(s.name.to_uppercase(), i);
        let cfg = s.config.lock().unwrap();
        if !cfg.load_group.is_empty() {
            groups
                .entry(cfg.load_group.to_uppercase())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(i));
        }
    }
    let mut edges = vec![Vec::new(); entries.len()];
    for (child, s) in entries.iter().enumerate() {
        for dependency in &s.config.lock().unwrap().dependencies {
            let parent = if let Some(group) = dependency.strip_prefix('+') {
                groups.get(&group.to_uppercase()).copied().flatten()
            } else {
                by_name.get(&dependency.to_uppercase()).copied()
            };
            if let Some(parent) = parent {
                if edges[parent].last() != Some(&child) {
                    edges[parent].push(child);
                }
            }
        }
    }
    let mut queue = VecDeque::from([start]);
    let mut seen = vec![false; entries.len()];
    let mut inbound = vec![0usize; entries.len()];
    let mut reachable = 0;
    while let Some(i) = queue.pop_front() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        reachable += 1;
        for &child in &edges[i] {
            inbound[child] += 1;
            queue.push_back(child);
        }
    }
    if inbound[start] != 0 {
        return Err(ERROR_CIRCULAR_DEPENDENCY);
    }
    queue.push_back(start);
    let mut order = Vec::new();
    while let Some(i) = queue.pop_front() {
        if i != start {
            order.push(i);
        }
        for &child in &edges[i] {
            inbound[child] -= 1;
            if inbound[child] == 0 {
                queue.push_back(child);
            }
        }
    }
    if order.len() + 1 != reachable {
        return Err(ERROR_CIRCULAR_DEPENDENCY);
    }
    order.reverse();
    Ok(order)
}

unsafe fn dependents(handle: HANDLE, states: u32, page: Page, wide: bool) -> BOOL {
    let root = match read_entry(handle, SERVICE_ENUMERATE_DEPENDENTS) {
        Ok(e) => e,
        Err(e) => return err(e, FALSE),
    };
    if let Err(e) = page.begin() {
        return err(e, FALSE);
    }
    if !(1..=3).contains(&states) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let entries = snapshot();
    let order = match dependent_entries(&root, &entries) {
        Ok(indices) => indices,
        Err(e) => return err(e, FALSE),
    };
    let rows: Vec<_> = order
        .into_iter()
        .filter_map(|i| row(&entries[i], wide, u32::MAX, states))
        .collect();
    page.write(&rows)
}

pub unsafe extern "win64" fn EnumDependentServicesA(
    handle: HANDLE,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
) -> BOOL {
    dependents(
        handle,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume: ptr::null_mut(),
            kind: Enumeration::Dependents,
        },
        false,
    )
}

pub unsafe extern "win64" fn EnumDependentServicesW(
    handle: HANDLE,
    states: u32,
    buffer: *mut u8,
    capacity: u32,
    needed: *mut u32,
    returned: *mut u32,
) -> BOOL {
    dependents(
        handle,
        states,
        Page {
            buffer,
            capacity,
            needed,
            returned,
            resume: ptr::null_mut(),
            kind: Enumeration::Dependents,
        },
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    const GROUP: &str = "Advapi-Query-Group";
    const ROOT: &str = "Advapi-Query-A";
    const CHILD: &str = "Advapi-Query-B";
    const LEAF: &str = "Advapi-Query-C";

    fn entry(
        name: &str,
        display: &str,
        deps: &[&str],
        group: &str,
        running: bool,
    ) -> Arc<ServiceEntry> {
        let mut item = ServiceEntry::new(
            name.into(),
            display.into(),
            r"C:\Local\query.exe".into(),
            0x10,
            3,
            1,
        );
        item.config.get_mut().unwrap().load_group = group.into();
        item.config.get_mut().unwrap().dependencies = deps.iter().map(|s| s.to_string()).collect();
        if running {
            item.status.lock().unwrap().dwCurrentState = 4;
        }
        item.config.get_mut().unwrap().description = "Fixture Ω".into();
        Arc::new(item)
    }

    // Insert data records directly. The fixture neither creates a service
    // through the ABI nor invokes a service callback.
    struct Fixture {
        manager: HANDLE,
        service: HANDLE,
    }
    impl Fixture {
        fn new() -> Self {
            let a = entry(ROOT, "Fixture A", &[], GROUP, false);
            let b = entry(CHILD, "Fixture B", &[ROOT], GROUP, true);
            let c = entry(LEAF, "Fixture C", &[CHILD, ROOT], GROUP, true);
            let manager = handles::insert(Arc::new(ScmObj {
                access: SC_MANAGER_ENUMERATE_SERVICE,
            }));
            let service = handles::insert(Arc::new(ServiceHandleObj {
                entry: a.clone(),
                access: 9,
            }));
            let mut table = services().lock().unwrap();
            for e in [a, b, c] {
                assert!(table.insert(e.name.to_ascii_lowercase(), e).is_none());
            }
            Self { manager, service }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let mut table = services().lock().unwrap();
            for key in [ROOT, CHILD, LEAF] {
                table.remove(&key.to_ascii_lowercase());
            }
            drop(table);
            handles::close(self.manager);
            handles::close(self.service);
        }
    }

    #[test]
    fn power_notifications_follow_the_live_extended_handler() {
        use super::super::{power_event_handler, ServiceHandler};
        let fixture = Fixture::new();
        assert!(matches!(
            power_event_handler(fixture.manager),
            Err(ERROR_INVALID_HANDLE)
        ));
        let handler = power_event_handler(fixture.service).unwrap();
        let record = handles::get_as::<ServiceHandleObj>(fixture.service)
            .unwrap()
            .entry
            .clone();
        *record.handler.lock().unwrap() = Some(ServiceHandler::Ex(7, 11));
        assert_eq!(handler(), None); // stopped
        record.status.lock().unwrap().dwCurrentState = 4;
        assert_eq!(handler(), None); // running without power notifications
        record.status.lock().unwrap().dwControlsAccepted = 0x40;
        assert_eq!(handler(), Some((7, 11)));
        *record.handler.lock().unwrap() = Some(ServiceHandler::Legacy(12));
        assert_eq!(handler(), None);
        *record.handler.lock().unwrap() = Some(ServiceHandler::Ex(0, 11));
        assert_eq!(handler(), None);
        *record.handler.lock().unwrap() = Some(ServiceHandler::Ex(13, 17));
        assert_eq!(handler(), Some((13, 17)));
        // Even an extant handle to the old record cannot receive an event
        // for a different service that reuses its name.
        let key = ROOT.to_ascii_lowercase();
        services()
            .lock()
            .unwrap()
            .insert(key, entry(ROOT, "Replacement", &[], GROUP, true));
        assert_eq!(handler(), None);
        drop(record);
        drop(fixture);
        assert_eq!(handler(), None);
    }

    #[test]
    fn power_fixture_separates_service_and_status_handles() {
        use super::super::{power_event_handler, test_power_service};
        let (service, status, guard) = test_power_service(19, 23);
        let resolve = power_event_handler(service).unwrap();
        assert!(matches!(
            power_event_handler(status),
            Err(ERROR_INVALID_HANDLE)
        ));
        assert_eq!(resolve(), Some((19, 23)));
        drop(guard);
        assert_eq!(resolve(), None);
        assert!(matches!(
            power_event_handler(service),
            Err(ERROR_INVALID_HANDLE)
        ));
    }

    #[test]
    fn service_read_signatures() {
        macro_rules! check {
            ($name:ident,($($arg:ty),*))=>{{
                let f:unsafe extern "win64" fn($($arg),*)->BOOL=$name;
                assert_eq!(crate::lookup("advapi32.dll",stringify!($name)),Some(f as *const ()));
            }};
        }
        let lock: unsafe extern "win64" fn(HANDLE) -> HANDLE = LockServiceDatabase;
        assert_eq!(
            crate::lookup("advapi32.dll", "LockServiceDatabase"),
            Some(lock as *const ())
        );
        check!(UnlockServiceDatabase, (HANDLE));
        check!(QueryServiceLockStatusA, (HANDLE, *mut u8, u32, *mut u32));
        check!(QueryServiceLockStatusW, (HANDLE, *mut u8, u32, *mut u32));
        check!(
            EnumServiceGroupW,
            (
                HANDLE,
                u32,
                u32,
                *mut u8,
                u32,
                *mut u32,
                *mut u32,
                *mut u32,
                LPCWSTR
            )
        );
        check!(GetServiceKeyNameA, (HANDLE, LPCSTR, LPSTR, *mut u32));
        check!(GetServiceKeyNameW, (HANDLE, LPCWSTR, LPWSTR, *mut u32));
        check!(GetServiceDisplayNameA, (HANDLE, LPCSTR, LPSTR, *mut u32));
        check!(GetServiceDisplayNameW, (HANDLE, LPCWSTR, LPWSTR, *mut u32));
        check!(QueryServiceConfigA, (HANDLE, *mut u8, u32, *mut u32));
        check!(QueryServiceConfigW, (HANDLE, *mut u8, u32, *mut u32));
        check!(QueryServiceConfig2A, (HANDLE, u32, *mut u8, u32, *mut u32));
        check!(QueryServiceConfig2W, (HANDLE, u32, *mut u8, u32, *mut u32));
        check!(
            EnumServicesStatusA,
            (HANDLE, u32, u32, *mut u8, u32, *mut u32, *mut u32, *mut u32)
        );
        check!(
            EnumServicesStatusW,
            (HANDLE, u32, u32, *mut u8, u32, *mut u32, *mut u32, *mut u32)
        );
        check!(
            EnumServicesStatusExA,
            (
                HANDLE,
                u32,
                u32,
                u32,
                *mut u8,
                u32,
                *mut u32,
                *mut u32,
                *mut u32,
                LPCSTR
            )
        );
        check!(
            EnumServicesStatusExW,
            (
                HANDLE,
                u32,
                u32,
                u32,
                *mut u8,
                u32,
                *mut u32,
                *mut u32,
                *mut u32,
                LPCWSTR
            )
        );
        check!(
            EnumDependentServicesA,
            (HANDLE, u32, *mut u8, u32, *mut u32, *mut u32)
        );
        check!(
            EnumDependentServicesW,
            (HANDLE, u32, *mut u8, u32, *mut u32, *mut u32)
        );
        assert_eq!(std::mem::size_of::<SERVICE_STATUS>(), 28);
    }

    #[test]
    fn names_and_descriptions_respect_ansi_and_utf16_lengths() {
        unsafe {
            let f = Fixture::new();
            let mut storage = [0xabu8; 130];
            let p = storage.as_mut_ptr().add(1);
            let n = p.cast::<u32>();
            let out = p.add(4);
            let key = encode(&ROOT.to_lowercase(), false);
            n.write_unaligned(0);
            assert_eq!(
                GetServiceDisplayNameA(f.manager, key.as_ptr(), null_mut(), n),
                FALSE
            );
            assert_eq!(
                (last_error(), n.read_unaligned()),
                (ERROR_INSUFFICIENT_BUFFER, 18)
            );
            assert_eq!(
                GetServiceDisplayNameA(f.manager, key.as_ptr(), out, n),
                TRUE
            );
            assert_eq!(n.read_unaligned(), 18);
            assert_eq!(crate::strings::from_ansi(out), "Fixture A");
            n.write_unaligned(1);
            let display = encode("Fixture A", true);
            assert_eq!(
                GetServiceKeyNameW(f.manager, display.as_ptr().cast(), out.cast(), n),
                FALSE
            );
            assert_eq!(
                (last_error(), n.read_unaligned()),
                (ERROR_INSUFFICIENT_BUFFER, ROOT.len() as u32)
            );
            n.write_unaligned(ROOT.len() as u32 + 1);
            assert_eq!(
                GetServiceKeyNameW(f.manager, display.as_ptr().cast(), out.cast(), n),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out.cast()), ROOT);
            assert_eq!(n.read_unaligned(), ROOT.len() as u32);
            assert_eq!(
                GetServiceDisplayNameW(f.service, display.as_ptr().cast(), null_mut(), n),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(QueryServiceConfig2A(f.service, 1, null_mut(), 0, n), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(n.read_unaligned(), 8 + "Fixture Ω".len() as u32 + 1);
            assert_eq!(
                QueryServiceConfig2A(f.service, 1, out, n.read_unaligned(), n),
                TRUE
            );
            assert_eq!(out.cast::<*mut u8>().read_unaligned(), out.add(8));
            assert_eq!(crate::strings::from_ansi(out.add(8)), "Fixture Ω");
            assert_eq!(QueryServiceConfig2W(f.service, 99, out, 50, n), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_LEVEL);
            assert_eq!((storage[0], storage[129]), (0xab, 0xab));
        }
    }

    #[test]
    fn service_configuration_embeds_query_metadata_and_multisz() {
        unsafe {
            let f = Fixture::new();
            let service = handles::insert(Arc::new(ServiceHandleObj {
                entry: services().lock().unwrap()[&LEAF.to_ascii_lowercase()].clone(),
                access: SERVICE_QUERY_CONFIG,
            }));
            let mut n = 0;
            let mut bytes = [0x3fu8; 450];
            let p = bytes.as_mut_ptr().add(1);
            for wide in [false, true] {
                let query = if wide {
                    QueryServiceConfigW
                } else {
                    QueryServiceConfigA
                };
                assert_eq!(query(service, null_mut(), 0, &mut n), FALSE);
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert!((64..=448).contains(&n));
                bytes.fill(0x3f);
                assert_eq!(query(service, p, n - 1, &mut n), FALSE);
                assert!(bytes.iter().all(|&b| b == 0x3f));
                assert_eq!(query(service, p, n, &mut n), TRUE);
                let slot = |at: usize| p.add(at).cast::<*const u8>().read_unaligned();
                assert_eq!(text(slot(16), wide).unwrap(), r"C:\Local\query.exe");
                assert_eq!(text(slot(24), wide).unwrap(), GROUP);
                assert_eq!(dependencies(slot(40), wide).unwrap(), [CHILD, ROOT]);
                assert!(slot(48).is_null());
                assert_eq!(text(slot(56), wide).unwrap(), "Fixture C");
                assert_eq!((bytes[0], bytes[n as usize + 1]), (0x3f, 0x3f));
            }
            assert_eq!(
                ansi_dependencies(b"alpha\0beta\0\0".as_ptr()).unwrap(),
                "alpha\0beta\0\0".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(
                EnumDependentServicesA(service, 3, p, 448, &mut n, &mut 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            handles::close(service);
            assert_eq!(QueryServiceConfigA(f.manager, null_mut(), 0, &mut n), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn service_locks_check_rights_and_release_independently_without_exclusion() {
        unsafe {
            let make = |access| handles::insert(Arc::new(ScmObj { access }));
            let mut raw = [0x37u8; 30];
            let out = raw.as_mut_ptr().add(1);
            let needed = out.add(24).cast::<u32>();
            assert!(LockServiceDatabase(null_mut()).is_null());
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(UnlockServiceDatabase(null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_SERVICE_LOCK);
            for rights in [0, 1, 0x8000_0000] {
                let scm = make(rights);
                assert!(LockServiceDatabase(scm).is_null());
                assert_eq!(last_error(), ERROR_ACCESS_DENIED);
                assert_eq!(UnlockServiceDatabase(scm), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_SERVICE_LOCK);
                assert!(handles::close(scm));
            }
            let manager = make(SC_MANAGER_LOCK);
            let other = make(0x2000_0000);
            let one = LockServiceDatabase(manager);
            let two = LockServiceDatabase(other);
            assert!(!one.is_null() && !two.is_null() && one != two);
            assert_eq!(QueryServiceLockStatusW(manager, out, 24, needed), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(QueryServiceLockStatusW(one, out, 24, needed), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert!(raw.iter().all(|b| *b == 0x37));
            assert!(handles::close(manager));
            assert!(handles::close(other));
            for (query, rights) in [
                (
                    QueryServiceLockStatusA
                        as unsafe extern "win64" fn(HANDLE, *mut u8, u32, *mut u32) -> BOOL,
                    SC_MANAGER_QUERY_LOCK_STATUS,
                ),
                (QueryServiceLockStatusW, 0x8000_0000),
            ] {
                let reader = make(rights);
                raw.fill(0x37);
                assert_eq!(query(reader, null_mut(), 0, needed), FALSE);
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(needed.read_unaligned(), 24);
                assert_eq!(query(reader, out, 23, needed), FALSE);
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert!(raw[..25].iter().all(|b| *b == 0x37));
                assert_eq!(query(reader, out, 24, out.cast()), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_ADDRESS);
                assert_eq!(query(reader, out, 24, needed), TRUE);
                assert_eq!(out.cast::<u32>().read_unaligned(), 0);
                assert!(out.add(8).cast::<*mut u8>().read_unaligned().is_null());
                assert_eq!(out.add(16).cast::<u32>().read_unaligned(), 0);
                assert_eq!((raw[0], raw[29]), (0x37, 0x37));
                assert!(handles::close(reader));
            }
            assert_eq!(UnlockServiceDatabase(one), TRUE);
            assert_eq!(UnlockServiceDatabase(one), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_SERVICE_LOCK);
            assert_eq!(UnlockServiceDatabase(two), TRUE);
        }
    }

    #[test]
    fn group_query_uses_legacy_layout_and_reports_complete_byte_count() {
        unsafe {
            let f = Fixture::new();
            let mut raw = [0x5au8; 14];
            let needed = raw.as_mut_ptr().add(1).cast::<u32>();
            let returned = needed.add(1);
            let resume = needed.add(2);
            let group = encode(&GROUP.to_lowercase(), true);
            let stride = 48 + 2 * (ROOT.len() + 1 + 10);
            let mut storage = vec![0x77u8; stride + 2];
            let dst = storage.as_mut_ptr().add(1);
            let query = |buffer, capacity, group| {
                EnumServiceGroupW(
                    f.manager, 0x30, 1, buffer, capacity, needed, returned, resume, group,
                )
            };
            resume.write_unaligned(0);
            assert_eq!(query(null_mut(), 0, group.as_ptr().cast()), FALSE);
            assert_eq!(last_error(), ERROR_MORE_DATA);
            assert_eq!(needed.read_unaligned() as usize, 2 * stride);
            assert_eq!(query(dst, stride as u32, group.as_ptr().cast()), FALSE);
            assert_eq!(last_error(), ERROR_MORE_DATA);
            assert_eq!(needed.read_unaligned() as usize, stride);
            assert_eq!(returned.read_unaligned(), 1);
            assert_eq!(dst.cast::<*mut u8>().read_unaligned(), dst.add(48));
            assert_eq!(crate::strings::from_wide(dst.add(48).cast()), CHILD);
            assert_eq!(query(dst, stride as u32, group.as_ptr().cast()), TRUE);
            assert_eq!(needed.read_unaligned() as usize, stride);
            assert_eq!(returned.read_unaligned(), 1);
            assert_eq!(resume.read_unaligned(), 0);
            assert_eq!(crate::strings::from_wide(dst.add(48).cast()), LEAF);
            let absent = encode("MissingServiceFixtureGroup", true);
            assert_eq!(query(dst, stride as u32, absent.as_ptr().cast()), FALSE);
            assert_eq!(last_error(), ERROR_SERVICE_DOES_NOT_EXIST);
            assert_eq!(
                EnumServiceGroupW(
                    f.manager,
                    0x30,
                    1,
                    dst,
                    stride as u32,
                    needed,
                    needed,
                    resume,
                    group.as_ptr().cast()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_ADDRESS);
            assert_eq!(
                query(needed.cast(), stride as u32, group.as_ptr().cast()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_ADDRESS);
            assert_eq!((storage[0], storage[stride + 1]), (0x77, 0x77));
            assert_eq!((raw[0], raw[13]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn service_enumeration_filters_paginates_and_checks_manager_access() {
        unsafe {
            let f = Fixture::new();
            let mut numbers = [0x43u8; 14];
            let needed = numbers.as_mut_ptr().add(1).cast::<u32>();
            let returned = needed.add(1);
            let cursor = needed.add(2);
            cursor.write_unaligned(0);
            let group = encode(&GROUP.to_lowercase(), true);
            let enum_group = |handle, states, buf, len| {
                EnumServicesStatusExW(
                    handle,
                    0,
                    0x30,
                    states,
                    buf,
                    len,
                    needed,
                    returned,
                    cursor,
                    group.as_ptr().cast(),
                )
            };
            let restricted = handles::insert(Arc::new(ScmObj { access: 1 }));
            assert_eq!(enum_group(restricted, 3, null_mut(), 0), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert_eq!((needed.read_unaligned(), returned.read_unaligned()), (0, 0));
            handles::close(restricted);
            assert_eq!(enum_group(f.manager, 3, null_mut(), 0), FALSE);
            assert_eq!(last_error(), ERROR_MORE_DATA);
            let stride = 56 + 2 * (ROOT.len() + 1 + 10);
            assert_eq!(needed.read_unaligned() as usize, 3 * stride);
            let mut storage = vec![0x55u8; 2 * stride + 2];
            let p = storage.as_mut_ptr().add(1);
            assert_eq!(enum_group(f.manager, 3, p, stride as u32), FALSE);
            assert_eq!(last_error(), ERROR_MORE_DATA);
            assert_eq!(
                (needed.read_unaligned() as usize, returned.read_unaligned()),
                (2 * stride, 1)
            );
            assert_ne!(cursor.read_unaligned(), 0);
            assert_eq!(
                crate::strings::from_wide(p.cast::<LPCWSTR>().read_unaligned()),
                ROOT
            );
            assert_eq!(p.add(44).cast::<u32>().read_unaligned(), 0);
            assert_eq!(enum_group(f.manager, 3, p, (2 * stride) as u32), TRUE);
            assert_eq!(
                (
                    needed.read_unaligned(),
                    returned.read_unaligned(),
                    cursor.read_unaligned()
                ),
                (0, 2, 0)
            );
            assert_eq!(
                crate::strings::from_wide(p.cast::<LPCWSTR>().read_unaligned()),
                CHILD
            );
            assert_eq!(
                crate::strings::from_wide(p.add(56).cast::<LPCWSTR>().read_unaligned()),
                LEAF
            );
            assert_eq!(p.add(44).cast::<u32>().read_unaligned(), std::process::id());
            assert_eq!(enum_group(f.manager, 2, p, stride as u32), TRUE);
            assert_eq!(returned.read_unaligned(), 1);
            assert_eq!(enum_group(f.manager, 0, p, stride as u32), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                EnumServicesStatusExA(
                    f.manager,
                    0,
                    0x30,
                    3,
                    p,
                    stride as u32,
                    needed,
                    returned,
                    cursor,
                    b"Not-A-Group\0".as_ptr()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_SERVICE_DOES_NOT_EXIST);
            assert_eq!(
                (numbers[0], numbers[13], storage[0], storage[2 * stride + 1]),
                (0x43, 0x43, 0x55, 0x55)
            );
            assert_eq!(
                EnumServicesStatusW(f.manager, 0, 3, null_mut(), 0, needed, returned, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                EnumServicesStatusExW(
                    f.manager,
                    1,
                    0,
                    3,
                    null_mut(),
                    0,
                    needed,
                    returned,
                    null_mut(),
                    null()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_LEVEL);
        }
    }

    #[test]
    fn dependent_records_are_in_reverse_order_and_cycles_fail() {
        unsafe {
            let f = Fixture::new();
            let (mut needed, mut count) = (0, 0);
            assert_eq!(
                EnumDependentServicesA(f.service, 1, null_mut(), 0, &mut needed, &mut count),
                FALSE
            );
            assert_eq!((last_error(), count), (ERROR_MORE_DATA, 0));
            let mut bytes = vec![0xefu8; needed as usize + 2];
            let p = bytes.as_mut_ptr().add(1);
            assert_eq!(
                EnumDependentServicesA(f.service, 1, p, needed, &mut needed, &mut count),
                TRUE
            );
            assert_eq!(count, 2);
            assert_eq!(
                crate::strings::from_ansi(p.cast::<LPCSTR>().read_unaligned()),
                LEAF
            );
            assert_eq!(
                crate::strings::from_ansi(p.add(48).cast::<LPCSTR>().read_unaligned()),
                CHILD
            );
            assert_eq!(
                EnumDependentServicesW(f.service, 2, null_mut(), 0, &mut needed, &mut count),
                TRUE
            );
            assert_eq!(count, 0);
            let root = entry("root", "R", &["other"], "", false);
            let other = entry("other", "O", &["root"], "", false);
            assert_eq!(
                dependent_entries(&root, &[root.clone(), other]),
                Err(ERROR_CIRCULAR_DEPENDENCY)
            );
            let root = entry("root", "R", &[], "single", false);
            let other = entry("other", "O", &["+SINGLE"], "", false);
            assert_eq!(
                dependent_entries(&root, &[root.clone(), other]),
                Ok(vec![1])
            );
        }
    }

    #[test]
    fn enum_service_group_ansi_filters_and_handles_unaligned_output() {
        unsafe {
            let f = Fixture::new();
            let (mut needed, mut returned) = (0u32, 0u32);
            let grp = encode(&GROUP.to_ascii_lowercase(), false);
            assert_eq!(
                EnumServiceGroupA(
                    f.manager,
                    0x30,
                    2, // SERVICE_INACTIVE selects just ROOT.
                    null_mut(),
                    0,
                    &mut needed,
                    &mut returned,
                    null_mut(),
                    grp.as_ptr(),
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_MORE_DATA);
            assert!(needed >= 48);
            let mut raw = vec![0xa5u8; needed as usize + 2];
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(
                EnumServiceGroupA(
                    f.manager,
                    0x30,
                    2, // SERVICE_INACTIVE selects just ROOT.
                    p,
                    needed,
                    &mut needed,
                    &mut returned,
                    null_mut(),
                    grp.as_ptr(),
                ),
                TRUE
            );
            assert_eq!(returned, 1);
            assert_eq!(
                crate::strings::from_ansi(p.cast::<LPCSTR>().read_unaligned()),
                ROOT
            );
            assert_eq!(raw[needed as usize + 1], 0xa5);
            let missing = b"NoSuchGroup\0";
            assert_eq!(
                EnumServiceGroupA(
                    f.manager,
                    0x30,
                    2, // SERVICE_INACTIVE selects just ROOT.
                    p,
                    needed,
                    &mut needed,
                    &mut returned,
                    null_mut(),
                    missing.as_ptr(),
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_SERVICE_DOES_NOT_EXIST);
        }
    }
}
