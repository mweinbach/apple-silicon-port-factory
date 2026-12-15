//! Process-local object queries and transitions adapted from Wine 12.0-rc2
//! dlls/ntdll/unix/{sync,file}.c, server/handle.c, tests/{sync,om}.c and
//! include/winternl.h. File operations copyright 1993 Erik Bos, 1996,
//! 2004 Alexandre Julliard, 2003 Eric Pouech.
//! Copyright 1996-1998 Marcus Meissner, 1997-1999 Alexandre Julliard,
//! 1999-2000 Juergen Schmied, 2003 Eric Pouech and the Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The same typed objects back Win32 waits and these NT entry points.
//! Names never leave the current process. Relative names use verified
//! handles to the guest base directory. Explicit descriptors, restricted
//! grants and foreign namespaces remain unavailable.

use super::{
    upcase_unit, OBJ_INHERIT, OBJ_OPENIF, STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_EXISTS,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::handles::{self, Event, KObject, MutexObj, Semaphore, Waitable};
use crate::kernel32::{memory, threads};
use crate::types::{HANDLE, NTSTATUS};
use crate::{crash, teb, thread};
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

const STATUS_MUTANT_NOT_OWNED: NTSTATUS = 0xc000_0046u32 as i32;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xc000_003bu32 as i32;
pub(super) const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const GENERIC_ALL: u32 = 0x1000_0000;

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && memory::inaccessible(p as usize, size_of::<T>(), true).is_none()
}

fn object(h: HANDLE) -> Result<Arc<dyn KObject>, NTSTATUS> {
    if h == handles::CURRENT_THREAD || h == handles::CURRENT_PROCESS {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    handles::get(h).ok_or(STATUS_INVALID_HANDLE)
}

fn check_event(h: HANDLE, access: u32) -> Result<(), NTSTATUS> {
    handles::event_access(h, access).map_err(|code| match code {
        crate::types::err::ERROR_ACCESS_DENIED => super::STATUS_ACCESS_DENIED,
        _ => STATUS_INVALID_HANDLE,
    })
}

// All three BasicInformation records are eight bytes. The mutant record
// has two BOOLEANs and two bytes of tail padding, which remain untouched.
unsafe fn query<T: KObject>(
    h: HANDLE,
    class: u32,
    out: *mut u8,
    len: u32,
    returned: *mut u32,
    snapshot: impl FnOnce(&T) -> (i32, i32, usize),
) -> NTSTATUS {
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    if len != 8 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !writable(out.cast::<[u8; 8]>()) || (!returned.is_null() && !writable(returned)) {
        return STATUS_ACCESS_VIOLATION;
    }
    let obj = match object(h) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let Some(typed) = obj.as_any().downcast_ref::<T>() else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    };
    if obj.as_any().is::<Event>() {
        if let Err(status) = check_event(h, handles::EVENT_QUERY_STATE) {
            return status;
        }
    }
    let (first, second, width) = snapshot(typed);
    out.cast::<i32>().write_unaligned(first);
    if width == 2 {
        out.add(4).cast::<u16>().write_unaligned(second as u16);
    } else {
        out.add(4).cast::<i32>().write_unaligned(second);
    }
    if !returned.is_null() {
        returned.write_unaligned(8);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueryEvent(
    handle: HANDLE,
    class: u32,
    info: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    query(handle, class, info, len, returned, |event: &Event| {
        let state = event.is_signaled(&handles::wait_lock(), 0);
        (i32::from(!event.manual_reset), i32::from(state), 4)
    })
}

pub unsafe extern "win64" fn NtQuerySemaphore(
    handle: HANDLE,
    class: u32,
    info: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    query(
        handle,
        class,
        info,
        len,
        returned,
        |semaphore: &Semaphore| (semaphore.current_count(), semaphore.max, 4),
    )
}

pub unsafe extern "win64" fn NtQueryMutant(
    handle: HANDLE,
    class: u32,
    info: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    query(handle, class, info, len, returned, |mutex: &MutexObj| {
        let caller = teb::thread_id();
        let guard = handles::wait_lock();
        let (owner, depth, abandoned) = *mutex.state.get(&guard);
        let owned = depth != 0 && owner == caller;
        (
            1i32.wrapping_sub(depth as i32),
            i32::from(owned) | i32::from(abandoned) << 8,
            2,
        )
    })
}

unsafe fn change<T: KObject>(
    handle: HANDLE,
    previous: *mut i32,
    apply: impl FnOnce(&T) -> Result<i32, NTSTATUS>,
) -> NTSTATUS {
    if !previous.is_null() && !writable(previous) {
        return STATUS_ACCESS_VIOLATION;
    }
    let obj = match object(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let Some(typed) = obj.as_any().downcast_ref::<T>() else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    };
    if obj.as_any().is::<Event>() {
        if let Err(status) = check_event(handle, handles::EVENT_MODIFY_STATE) {
            return status;
        }
    }
    match apply(typed) {
        Ok(was) => {
            if !previous.is_null() {
                previous.write_unaligned(was);
            }
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

pub(super) unsafe fn set_event(handle: HANDLE, previous: *mut i32) -> NTSTATUS {
    change(handle, previous, |event: &Event| {
        Ok(i32::from(event.set_returning_prev()))
    })
}

pub unsafe extern "win64" fn NtResetEvent(handle: HANDLE, previous: *mut i32) -> NTSTATUS {
    change(handle, previous, |event: &Event| {
        Ok(i32::from(event.reset_returning_prev()))
    })
}

pub unsafe extern "win64" fn NtPulseEvent(handle: HANDLE, previous: *mut i32) -> NTSTATUS {
    change(handle, previous, |event: &Event| {
        Ok(i32::from(event.pulse_returning_prev()))
    })
}

pub unsafe extern "win64" fn NtReleaseMutant(handle: HANDLE, previous: *mut i32) -> NTSTATUS {
    change(handle, previous, |mutex: &MutexObj| {
        mutex
            .release_returning_depth(teb::thread_id())
            .map(|depth| 1i32.wrapping_sub(depth as i32))
            .ok_or(STATUS_MUTANT_NOT_OWNED)
    })
}

fn read(address: usize, storage: &mut [u8]) -> Result<(), NTSTATUS> {
    if memory::inaccessible(address, storage.len(), false).is_some()
        || !crash::safe_read(address as u64, storage)
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

pub(super) struct Attributes {
    pub(super) flags: u32,
    pub(super) name: Option<String>,
}

impl Attributes {
    pub(super) fn parse(attr: *const c_void) -> Result<Self, NTSTATUS> {
        Self::parse_for(attr, true)
    }

    pub(super) fn parse_for(attr: *const c_void, create: bool) -> Result<Self, NTSTATUS> {
        if attr.is_null() {
            return Ok(Self {
                flags: 0,
                name: None,
            });
        }
        let mut bytes = [0u8; 48];
        read(attr as usize, &mut bytes)?;
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != 48 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let root = usize::from_le_bytes(bytes[8..16].try_into().unwrap());
        let name = usize::from_le_bytes(bytes[16..24].try_into().unwrap());
        let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        if flags & !(OBJ_INHERIT | OBJ_CASE_INSENSITIVE | OBJ_OPENIF) != 0
            || bytes[32..48].iter().any(|&n| n != 0)
        {
            return Err(STATUS_NOT_SUPPORTED);
        }
        if root != 0 {
            if name == 0 {
                return Err(STATUS_OBJECT_NAME_INVALID);
            }
            super::directory::base_root(root as HANDLE, create)?;
        }
        let mut result = Self { flags, name: None };
        if name == 0 {
            return Ok(result);
        }

        let mut string = [0u8; 16];
        read(name, &mut string)?;
        let len = u16::from_le_bytes(string[..2].try_into().unwrap()) as usize;
        if len == 0 {
            return Ok(result);
        }
        if len & 1 != 0 || len > 65532 {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        let address = usize::from_le_bytes(string[8..16].try_into().unwrap());
        let mut bytes = vec![0u8; len];
        read(address, &mut bytes)?;
        let units = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]));
        let full = char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| STATUS_OBJECT_NAME_INVALID)?;
        if root != 0 {
            if full.starts_with('\\') {
                return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
            }
            if full.contains('\0') {
                return Err(STATUS_OBJECT_NAME_INVALID);
            }
            if full.contains('\\') {
                return Err(STATUS_OBJECT_PATH_NOT_FOUND);
            }
            result.name = Some(full);
            return Ok(result);
        }
        let mut local = None;
        for prefix in ["\\BaseNamedObjects\\", "\\Sessions\\1\\BaseNamedObjects\\"] {
            if full.get(..prefix.len()).is_some_and(|s| {
                s == prefix || flags & OBJ_CASE_INSENSITIVE != 0 && s.eq_ignore_ascii_case(prefix)
            }) {
                local = Some(&full[prefix.len()..]);
                break;
            }
        }
        let Some(local) = local else {
            return Err(if full.starts_with('\\') {
                STATUS_OBJECT_PATH_NOT_FOUND
            } else {
                STATUS_OBJECT_PATH_SYNTAX_BAD
            });
        };
        if local.is_empty() || local.contains('\0') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        if local.contains('\\') {
            return Err(STATUS_OBJECT_PATH_NOT_FOUND);
        }
        result.name = Some(local.to_owned());
        Ok(result)
    }
}

/// Parse bounded, process-local object attributes without retaining any
/// caller address. Data sections use the same guest namespace and header.
pub(super) fn section_attributes(input: *const c_void) -> Result<(u32, Option<String>), NTSTATUS> {
    let attrs = Attributes::parse(input)?;
    // The shared section map indexes exact spelling only.
    if attrs.name.is_some() && attrs.flags & OBJ_CASE_INSENSITIVE != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok((attrs.flags, attrs.name))
}

#[derive(Clone, Copy)]
enum Kind {
    Event,
    Mutant,
    Semaphore,
    Timer,
}

impl Kind {
    fn matches(self, obj: &dyn KObject) -> bool {
        match self {
            Self::Event => obj.as_any().is::<Event>(),
            Self::Mutant => obj.as_any().is::<MutexObj>(),
            Self::Semaphore => obj.as_any().is::<Semaphore>(),
            Self::Timer => obj.as_any().is::<handles::WaitableTimer>(),
        }
    }

    fn accepts(self, access: u32) -> bool {
        if matches!(self, Self::Event) {
            return access & !0xf21f_0003 == 0;
        }
        // Other wait objects do not track per-handle grants.
        let all = if matches!(self, Self::Mutant) {
            0x001f_0001
        } else {
            0x001f_0003
        };
        access == GENERIC_ALL || access == all
    }
}

enum Operation {
    Open,
    Mutant(u32),
    Semaphore(i32, i32),
}

impl Operation {
    fn create(&self, name: Option<String>) -> Result<Arc<dyn KObject>, NTSTATUS> {
        match *self {
            Self::Open => Err(STATUS_OBJECT_NAME_NOT_FOUND),
            Self::Mutant(tid) => Ok(Arc::new(MutexObj::new(tid, u32::from(tid != 0), name))),
            Self::Semaphore(initial, maximum) => {
                Ok(Arc::new(Semaphore::new(initial, maximum, name)))
            }
        }
    }
}

pub(crate) fn find_named<'a>(
    names: &'a std::collections::HashMap<String, Arc<dyn KObject>>,
    name: &str,
    insensitive: bool,
) -> Option<&'a Arc<dyn KObject>> {
    names
        .get(name)
        .filter(|o| o.has_open_handles())
        .or_else(|| {
            if !insensitive {
                return None;
            }
            names.iter().find_map(|(key, object)| {
                (object.has_open_handles()
                    && key
                        .encode_utf16()
                        .map(upcase_unit)
                        .eq(name.encode_utf16().map(upcase_unit)))
                .then_some(object)
            })
        })
}

fn acquire(kind: Kind, op: Operation, attrs: Attributes, access: u32) -> Result<(HANDLE, NTSTATUS), NTSTATUS> {
    let mut flags = if attrs.flags & OBJ_INHERIT == 0 {
        0
    } else {
        handles::HANDLE_FLAG_INHERIT
    };
    if matches!(kind, Kind::Event) {
        flags |= handles::event_flags(access);
    }
    let Some(name) = attrs.name else {
        if matches!(op, Operation::Open) {
            return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
        }
        return Ok((
            handles::insert_with_flags(op.create(None)?, flags),
            STATUS_SUCCESS,
        ));
    };
    let insensitive = attrs.flags & OBJ_CASE_INSENSITIVE != 0;
    let mut names = thread::defer_lock(handles::named_objects());
    let existing = find_named(&names, &name, insensitive);
    if let Some(object) = existing {
        if !kind.matches(&**object) {
            return Err(STATUS_OBJECT_TYPE_MISMATCH);
        }
        let status = if matches!(op, Operation::Open) {
            STATUS_SUCCESS
        } else if attrs.flags & OBJ_OPENIF != 0 {
            STATUS_OBJECT_NAME_EXISTS
        } else {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        };
        let h = handles::insert_with_flags(object.clone(), flags);
        return Ok((h, status));
    }
    let object = op.create(Some(name.clone()))?;
    let handle = handles::insert_with_flags(object.clone(), flags);
    names.insert(name, object);
    Ok((handle, STATUS_SUCCESS))
}

unsafe fn connect(
    kind: Kind,
    op: Operation,
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    if !writable(output) {
        return STATUS_ACCESS_VIOLATION;
    }
    output.write_unaligned(ptr::null_mut());
    if let Operation::Semaphore(initial, maximum) = op {
        if maximum <= 0 || initial < 0 || initial > maximum {
            return STATUS_INVALID_PARAMETER;
        }
    }
    if !kind.accepts(access) {
        return STATUS_NOT_SUPPORTED;
    }
    if matches!(op, Operation::Open) && attributes.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // Snapshot all guest inputs before locking the object table. Write the
    // result only after releasing the table lock.
    match Attributes::parse_for(attributes, !matches!(op, Operation::Open))
        .and_then(|attrs| acquire(kind, op, attrs, access))
    {
        Ok((h, status)) => {
            output.write_unaligned(h);
            status
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn NtCreateMutant(
    handle: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
    initial_owner: u8,
) -> NTSTATUS {
    // Adopting a foreign thread can run loader callbacks. Resolve the
    // caller before taking the shared name table lock.
    let tid = if initial_owner != 0 {
        teb::thread_id()
    } else {
        0
    };
    connect(Kind::Mutant, Operation::Mutant(tid), handle, access, attrs)
}

pub unsafe extern "win64" fn NtCreateSemaphore(
    handle: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
    initial: i32,
    maximum: i32,
) -> NTSTATUS {
    connect(
        Kind::Semaphore,
        Operation::Semaphore(initial, maximum),
        handle,
        access,
        attrs,
    )
}

pub unsafe extern "win64" fn NtOpenEvent(
    handle: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
) -> NTSTATUS {
    connect(Kind::Event, Operation::Open, handle, access, attrs)
}

pub unsafe extern "win64" fn NtOpenMutant(
    handle: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
) -> NTSTATUS {
    connect(Kind::Mutant, Operation::Open, handle, access, attrs)
}

pub unsafe extern "win64" fn NtOpenSemaphore(
    handle: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
) -> NTSTATUS {
    connect(Kind::Semaphore, Operation::Open, handle, access, attrs)
}

pub unsafe extern "win64" fn NtOpenTimer(
    handle: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
) -> NTSTATUS {
    connect(Kind::Timer, Operation::Open, handle, access, attrs)
}

fn timer(handle: HANDLE) -> Result<Arc<handles::WaitableTimer>, NTSTATUS> {
    // Keep a single strong reference from lookup through the scheduler
    // operation. Never resolve a closed and reused handle a second time.
    let obj: Arc<dyn std::any::Any + Send + Sync> = object(handle)?;
    obj.downcast().map_err(|_| STATUS_OBJECT_TYPE_MISMATCH)
}

const STATUS_TIMER_RESUME_IGNORED: NTSTATUS = 0x4000_0025;
const STATUS_INVALID_PARAMETER_6: NTSTATUS = 0xc000_00f4u32 as i32;

pub unsafe extern "win64" fn NtSetTimer(
    handle: HANDLE,
    due: *const i64,
    callback: *const c_void,
    _context: *mut c_void,
    resume: u8,
    period: i32,
    previous: *mut u8,
) -> NTSTATUS {
    if !callback.is_null() {
        return STATUS_NOT_SUPPORTED;
    }
    // PHNT ntexapi.h declares the period as LONG. Reject a negative
    // value before allowing a replacement to reach the shared scheduler.
    if period < 0 {
        return STATUS_INVALID_PARAMETER_6;
    }
    let mut bytes = [0u8; 8];
    if read(due as usize, &mut bytes).is_err() || (!previous.is_null() && !writable(previous)) {
        return STATUS_ACCESS_VIOLATION;
    }
    let timer = match timer(handle) {
        Ok(timer) => timer,
        Err(status) => return status,
    };
    let was = match threads::set_waitable_timer(timer, i64::from_le_bytes(bytes), period) {
        Ok(was) => was,
        Err(8) => return super::STATUS_NO_MEMORY,
        Err(_) => return STATUS_INVALID_PARAMETER,
    };
    if !previous.is_null() {
        previous.write(was.into());
    }
    if resume != 0 {
        STATUS_TIMER_RESUME_IGNORED
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn NtCancelTimer(handle: HANDLE, previous: *mut u8) -> NTSTATUS {
    if !previous.is_null() && !writable(previous) {
        return STATUS_ACCESS_VIOLATION;
    }
    let timer = match timer(handle) {
        Ok(timer) => timer,
        Err(status) => return status,
    };
    let was = threads::cancel_waitable_timer(timer);
    if !previous.is_null() {
        previous.write(was.into());
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueryTimer(
    handle: HANDLE,
    class: u32,
    info: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    if len < 16 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !writable(info.cast::<[u8; 16]>()) || (!returned.is_null() && !writable(returned)) {
        return STATUS_ACCESS_VIOLATION;
    }
    let timer = match timer(handle) {
        Ok(timer) => timer,
        Err(status) => return status,
    };
    let (remaining, signaled) = threads::waitable_timer_info(timer);
    info.cast::<i64>().write_unaligned(remaining);
    // TIMER_BASIC_INFORMATION has a single BOOLEAN followed by padding.
    info.add(8).write(signaled.into());
    if !returned.is_null() {
        returned.write_unaligned(16);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueryIoCompletion(
    handle: HANDLE,
    class: u32,
    info: *mut u32,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    if class != 0 || info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // IoCompletionBasicInformation reports its precise size even when
    // rejecting a short or oversized buffer. Querying does not dequeue.
    if !returned.is_null() {
        if !writable(returned) {
            return STATUS_ACCESS_VIOLATION;
        }
        returned.write_unaligned(4);
    }
    if len != 4 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !writable(info) {
        return STATUS_ACCESS_VIOLATION;
    }
    let obj = match object(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let port = match super::completion::port(&*obj, 1) {
        Ok(port) => port,
        Err(status) => return status,
    };
    info.write_unaligned(port.depth() as u32);
    STATUS_SUCCESS
}

/// Wine calls NtSetEvent without requesting the previous state. The
/// ordinary wake path handles waiters. No host scheduler policy is changed.
pub unsafe extern "win64" fn NtSetEventBoostPriority(handle: HANDLE) -> NTSTATUS {
    super::NtSetEvent(handle, ptr::null_mut())
}

const STATUS_INVALID_BUFFER_SIZE: NTSTATUS = 0xc000_0206u32 as i32;

pub unsafe extern "win64" fn NtSetInformationObject(
    handle: HANDLE,
    class: u32,
    info: *const u8,
    len: u32,
) -> NTSTATUS {
    if class != 4 {
        return STATUS_INVALID_INFO_CLASS;
    }
    // OBJECT_HANDLE_FLAG_INFORMATION is exactly two BOOLEANs on Win64.
    if len != 2 {
        return STATUS_INVALID_BUFFER_SIZE;
    }
    let mut bytes = [0u8; 2];
    if let Err(status) = read(info as usize, &mut bytes) {
        return status;
    }
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return super::STATUS_ACCESS_DENIED;
    }
    let mut flags = 0;
    if bytes[0] != 0 {
        flags |= handles::HANDLE_FLAG_INHERIT;
    }
    if bytes[1] != 0 {
        flags |= handles::HANDLE_FLAG_PROTECT_FROM_CLOSE;
    }
    let mask = handles::HANDLE_FLAG_INHERIT | handles::HANDLE_FLAG_PROTECT_FROM_CLOSE;
    if handles::set_flags(handle, mask, flags) {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::ntdll::{
        NtClose, NtCompareObjects, NtCreateEvent, NtReleaseSemaphore, NtSetEvent,
        NtWaitForSingleObject, STATUS_SEMAPHORE_LIMIT_EXCEEDED, STATUS_TIMEOUT,
    };
    use std::ptr::{null, null_mut};

    type Query = unsafe extern "win64" fn(HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS;

    unsafe fn basic(query: Query, h: HANDLE) -> [i32; 2] {
        let mut storage = [0x55u8; 14];
        let out = storage.as_mut_ptr().add(1);
        let len = out.add(8).cast::<u32>();
        assert_eq!(query(h, 0, out, 8, len), STATUS_SUCCESS);
        assert_eq!(len.read_unaligned(), 8);
        assert_eq!([storage[0], storage[13]], [0x55; 2]);
        out.cast::<[i32; 2]>().read_unaligned()
    }

    pub(in crate::ntdll) fn named<T>(
        name: &str,
        flags: u32,
        test: impl FnOnce(*const c_void) -> T,
    ) -> T {
        let mut bytes = vec![0x55];
        bytes.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        let mut us = [0u8; 17];
        let mut attrs = [0u8; 49];
        unsafe {
            let string = us.as_mut_ptr().add(1);
            let size = (bytes.len() - 1) as u16;
            string.cast::<u16>().write_unaligned(size);
            string.add(2).cast::<u16>().write_unaligned(size);
            string
                .add(8)
                .cast::<*const u8>()
                .write_unaligned(bytes.as_ptr().add(1));
            let obj = attrs.as_mut_ptr().add(1);
            obj.cast::<u32>().write_unaligned(48);
            obj.add(16).cast::<*mut u8>().write_unaligned(string);
            obj.add(24).cast::<u32>().write_unaligned(flags);
            test(obj.cast())
        }
    }

    #[test]
    fn event_grants_survive_flag_changes_and_duplication() {
        unsafe {
            let mut write = null_mut();
            let mut read = null_mut();
            named("\\BaseNamedObjects\\NativeEventGrants", 0, |attrs| {
                assert_eq!(NtCreateEvent(&mut write, 2, attrs, 1, 0), 0);
                assert_eq!(NtOpenEvent(&mut read, 0x100001, attrs), 0);
            });
            assert!(handles::set_flags(read, 1, 1));
            assert_eq!(handles::get_flags(read), Some(1));
            let alias = handles::duplicate(read).unwrap();
            assert_eq!(NtClose(read), 0);
            let mut info = [0u8; 56];
            assert_eq!(crate::ntdll::NtQueryObject(alias, 0, info.as_mut_ptr(), 56, null_mut()), 0);
            assert_eq!(u32::from_le_bytes(info[4..8].try_into().unwrap()), 0x100001);
            let denied = crate::ntdll::STATUS_ACCESS_DENIED;
            let mut prev = 71;
            assert_eq!(NtSetEvent(alias, &mut prev), denied);
            assert_eq!(NtSetEvent(write, null_mut()), 0);
            assert_eq!(NtPulseEvent(alias, &mut prev), denied);
            assert_eq!(NtResetEvent(alias, &mut prev), denied);
            assert_eq!(crate::ntdll::NtClearEvent(alias), denied);
            assert_eq!(prev, 71);
            assert_eq!(NtQueryEvent(write, 0, info.as_mut_ptr(), 8, null_mut()), denied);
            assert_eq!(NtWaitForSingleObject(write, 1, &0), denied);
            assert_eq!(basic(NtQueryEvent, alias), [1, 1]);
            assert_eq!(NtWaitForSingleObject(alias, 0, &0), 0);
            assert_eq!(basic(NtQueryEvent, alias), [1, 0]);
            assert_eq!(NtClose(alias), 0);
            assert_eq!(NtClose(write), 0);
        }
    }

    #[test]
    fn events_report_exact_transitions_without_consuming_signals() {
        unsafe {
            let mut event = null_mut();
            let mut other = null_mut();
            named("\\BaseNamedObjects\\NativeQueryEvent", 0, |attrs| {
                assert_eq!(NtCreateEvent(&mut event, GENERIC_ALL, attrs, 1, 1), 0);
                assert_eq!(NtOpenEvent(&mut other, GENERIC_ALL, attrs), 0);
            });
            assert_eq!(NtCompareObjects(event, other), 0);
            assert_eq!(basic(NtQueryEvent, event), [1, 1]);
            assert_eq!(
                NtResetEvent(event, 1usize as *mut i32),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(basic(NtQueryEvent, other), [1, 1]);
            let mut raw = [0x55u8; 6];
            let prev = raw.as_mut_ptr().add(1).cast::<i32>();
            for (old, expected) in [(true, 1), (false, 0)] {
                if old {
                    assert_eq!(NtSetEvent(event, null_mut()), 0);
                }
                assert_eq!(NtPulseEvent(event, prev), 0);
                assert_eq!(prev.read_unaligned(), expected);
                assert_eq!(basic(NtQueryEvent, other), [1, 0]);
            }
            assert_eq!(NtSetEvent(event, null_mut()), 0);
            assert_eq!(NtResetEvent(other, prev), 0);
            assert_eq!(prev.read_unaligned(), 1);
            assert_eq!(NtResetEvent(other, prev), 0);
            assert_eq!(prev.read_unaligned(), 0);
            assert_eq!([raw[0], raw[5]], [0x55; 2]);
            assert_eq!(NtClose(other), 0);
            assert_eq!(NtClose(event), 0);
            assert_eq!(NtPulseEvent(event, null_mut()), STATUS_INVALID_HANDLE);
        }
    }

    #[test]
    fn concurrent_reset_observes_exactly_one_signaled_transition() {
        unsafe {
            let mut event = null_mut();
            assert_eq!(NtCreateEvent(&mut event, GENERIC_ALL, null(), 0, 1), 0);
            let raw = event as usize;
            let start = Arc::new(std::sync::Barrier::new(3));
            let actions: Vec<_> = (0..2)
                .map(|_| {
                    let start = start.clone();
                    std::thread::spawn(move || {
                        let mut prev = -1i32;
                        start.wait();
                        let status = NtResetEvent(raw as HANDLE, &mut prev);
                        (status, prev)
                    })
                })
                .collect();
            start.wait();
            let mut results: Vec<_> = actions
                .into_iter()
                .map(|child| child.join().unwrap())
                .collect();
            results.sort();
            assert_eq!(results, [(0, 0), (0, 1)]);
            assert_eq!(basic(NtQueryEvent, event), [0, 0]);
            assert_eq!(NtClose(event), 0);
        }
    }

    #[test]
    fn recursive_mutant_reports_prior_depth_and_foreign_owner_failure() {
        unsafe {
            let mut output = [0x55u8; 10];
            let slot = output.as_mut_ptr().add(1).cast::<HANDLE>();
            named("\\BaseNamedObjects\\NativeMutant", 0, |attrs| {
                assert_eq!(NtCreateMutant(slot, GENERIC_ALL, attrs, 1), 0);
            });
            assert_eq!([output[0], output[9]], [0x55; 2]);
            let mutex = slot.read_unaligned();
            let mut alias = null_mut();
            named(
                "\\Sessions\\1\\BaseNamedObjects\\nativemutant",
                OBJ_CASE_INSENSITIVE | OBJ_INHERIT,
                |attrs| {
                    assert_eq!(NtOpenMutant(&mut alias, 0x001f_0001, attrs), 0);
                },
            );
            assert_eq!(
                handles::get_flags(alias),
                Some(handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!(NtCompareObjects(mutex, alias), 0);
            assert_eq!(basic(NtQueryMutant, mutex), [0, 0x5555_0001]);
            assert_eq!(NtWaitForSingleObject(alias, 0, &0), 0);
            assert_eq!(basic(NtQueryMutant, mutex), [-1, 0x5555_0001]);
            let raw = alias as usize;
            let result = std::thread::spawn(move || {
                let h = raw as HANDLE;
                let info = basic(NtQueryMutant, h);
                let release = NtReleaseMutant(h, null_mut());
                let wait = NtWaitForSingleObject(h, 0, &0);
                (info, release, wait)
            })
            .join()
            .unwrap();
            assert_eq!(
                result,
                ([-1, 0x5555_0000], STATUS_MUTANT_NOT_OWNED, STATUS_TIMEOUT)
            );
            assert_eq!(
                NtReleaseMutant(mutex, 1usize as *mut i32),
                STATUS_ACCESS_VIOLATION
            );
            let mut prior = 87;
            for old in [-1, 0] {
                assert_eq!(NtReleaseMutant(mutex, &mut prior), 0);
                assert_eq!(prior, old);
            }
            assert_eq!(NtReleaseMutant(alias, &mut prior), STATUS_MUTANT_NOT_OWNED);
            assert_eq!(basic(NtQueryMutant, alias), [1, 0x5555_0000]);
            assert_eq!(NtClose(mutex), 0);
            assert_eq!(NtClose(alias), 0);
        }
    }

    #[test]
    fn semaphore_name_scope_inheritance_and_lifetime() {
        unsafe {
            let name = "\\BaseNamedObjects\\NativeSharedSemaphore";
            let mut semaphore = null_mut();
            let mut other = null_mut();
            let mut duplicate = null_mut();
            let mut wrong = null_mut();
            named(name, 0, |attrs| {
                assert_eq!(
                    NtCreateSemaphore(&mut semaphore, GENERIC_ALL, attrs, 1, 2),
                    0
                );
                assert_eq!(
                    NtCreateSemaphore(&mut other, GENERIC_ALL, attrs, 0, 2),
                    STATUS_OBJECT_NAME_COLLISION
                );
                assert!(other.is_null());
                assert_eq!(
                    NtOpenEvent(&mut wrong, GENERIC_ALL, attrs),
                    STATUS_OBJECT_TYPE_MISMATCH
                );
                assert_eq!(NtOpenSemaphore(&mut other, 0x001f_0003, attrs), 0);
            });
            named(name, OBJ_OPENIF, |attrs| {
                assert_eq!(
                    NtCreateSemaphore(&mut duplicate, GENERIC_ALL, attrs, 0, 19),
                    STATUS_OBJECT_NAME_EXISTS
                );
            });
            assert_eq!(NtCompareObjects(semaphore, duplicate), 0);
            assert_eq!(basic(NtQuerySemaphore, duplicate), [1, 2]);
            assert_eq!(NtWaitForSingleObject(other, 0, &0), 0);
            assert_eq!(basic(NtQuerySemaphore, semaphore), [0, 2]);
            assert_eq!(NtReleaseSemaphore(duplicate, 2, null_mut()), 0);
            assert_eq!(
                NtReleaseSemaphore(duplicate, 1, null_mut()),
                STATUS_SEMAPHORE_LIMIT_EXCEEDED
            );
            assert_eq!(basic(NtQuerySemaphore, other), [2, 2]);
            for h in [other, duplicate, semaphore] {
                assert_eq!(NtClose(h), 0);
            }
            named(name, 0, |attrs| {
                assert_eq!(
                    NtOpenSemaphore(&mut other, GENERIC_ALL, attrs),
                    STATUS_OBJECT_NAME_NOT_FOUND
                );
                assert!(other.is_null());
            });
        }
    }

    #[test]
    fn concurrent_releases_preserve_distinct_prior_counts() {
        unsafe {
            let mut semaphore = null_mut();
            assert_eq!(
                NtCreateSemaphore(&mut semaphore, GENERIC_ALL, null(), 0, 128),
                0
            );
            let raw = semaphore as usize;
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    std::thread::spawn(move || {
                        let mut previous = [-1i32; 32];
                        for value in &mut previous {
                            assert_eq!(NtReleaseSemaphore(raw as HANDLE, 1, value), 0);
                        }
                        previous
                    })
                })
                .collect();
            let mut results: Vec<_> = workers
                .into_iter()
                .flat_map(|j| j.join().unwrap())
                .collect();
            results.sort();
            assert_eq!(results, (0..128).collect::<Vec<_>>());
            assert_eq!(basic(NtQuerySemaphore, semaphore), [128, 128]);
            assert_eq!(NtClose(semaphore), 0);
        }
    }

    #[test]
    fn malformed_attributes_bad_grants_and_wrong_types_do_not_publish_handles() {
        unsafe {
            let mut output = 5usize as HANDLE;
            for (initial, max) in [(-1, 1), (1, 0), (2, 1)] {
                assert_eq!(
                    NtCreateSemaphore(&mut output, GENERIC_ALL, null(), initial, max),
                    STATUS_INVALID_PARAMETER
                );
                assert!(output.is_null());
            }
            assert_eq!(
                NtCreateMutant(&mut output, 1, null(), 0),
                STATUS_NOT_SUPPORTED
            );
            assert!(output.is_null());
            assert_eq!(
                NtOpenSemaphore(&mut output, GENERIC_ALL, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtOpenEvent(&mut output, GENERIC_ALL, 1usize as *const c_void),
                STATUS_ACCESS_VIOLATION
            );
            let mut bogus = [0u8; 48];
            assert_eq!(
                NtCreateMutant(&mut output, GENERIC_ALL, bogus.as_ptr().cast(), 0),
                STATUS_INVALID_PARAMETER
            );
            bogus[0] = 48;
            bogus[32] = 1;
            assert_eq!(
                NtCreateMutant(&mut output, GENERIC_ALL, bogus.as_ptr().cast(), 0),
                STATUS_NOT_SUPPORTED
            );
            assert!(output.is_null());
            assert_eq!(NtCreateSemaphore(&mut output, GENERIC_ALL, null(), 0, 1), 0);
            let mut bytes = [0x55u8; 8];
            let p = bytes.as_mut_ptr();
            let mut len = 31;
            assert_eq!(
                NtQueryMutant(output, 0, p, 8, &mut len),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtQueryEvent(output, 0, p, 8, &mut len),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtQuerySemaphore(output, 1, p, 8, &mut len),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                NtQuerySemaphore(output, 0, p, 9, &mut len),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(
                NtQuerySemaphore(output, 0, p, 8, 1usize as *mut u32),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQuerySemaphore(null_mut(), 0, p, 8, &mut len),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtReleaseMutant(output, null_mut()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtResetEvent(output, null_mut()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!((len, bytes), (31, [0x55; 8]));
            assert_eq!(NtClose(output), 0);
        }
    }

    #[test]
    fn timer_state_matches_shared_waits_and_cancel_preserves_signal() {
        unsafe {
            let name: Vec<_> = "NativeQueryTimer\0".encode_utf16().collect();
            let h = threads::CreateWaitableTimerW(null_mut(), 0, name.as_ptr());
            assert!(!h.is_null());
            let mut alias = null_mut();
            named("\\BaseNamedObjects\\NativeQueryTimer", 0, |attrs| {
                assert_eq!(NtOpenTimer(&mut alias, 0x001f_0003, attrs), 0);
            });
            assert_eq!(NtCompareObjects(h, alias), 0);
            let mut storage = [0xa5u8; 22];
            let out = storage.as_mut_ptr().add(1);
            let len = out.add(16).cast::<u32>();
            assert_eq!(
                NtQueryTimer(alias, 1, out, 16, len),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                NtQueryTimer(alias, 0, out, 15, len),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(storage, [0xa5; 22]);
            assert_eq!(NtQueryTimer(alias, 0, out, 17, len), 0);
            assert_eq!(len.read_unaligned(), 16);
            assert_eq!(out.cast::<i64>().read_unaligned(), 0);
            assert_eq!(out.add(8).read(), 0);
            let mut red = [0x55u8; 3];
            let previous = red.as_mut_ptr().add(1);
            let mut due = [0u8; 9];
            let ticks = due.as_mut_ptr().add(1).cast::<i64>();
            assert_eq!(
                NtSetTimer(alias, ticks, null(), null_mut(), 1, 0, previous),
                STATUS_TIMER_RESUME_IGNORED
            );
            assert_eq!(red, [0x55, 0, 0x55]);
            assert_eq!(NtQueryTimer(h, 0, out, 16, null_mut()), 0);
            assert_eq!(out.add(8).read(), 1);
            assert_eq!(NtCancelTimer(h, previous), 0);
            assert_eq!(red, [0x55, 1, 0x55]);
            assert_eq!(NtWaitForSingleObject(alias, 0, &0), 0);
            assert_eq!(NtWaitForSingleObject(h, 0, &0), STATUS_TIMEOUT);
            ticks.write_unaligned(-600_000_000);
            assert_eq!(
                NtSetTimer(h, ticks, null(), null_mut(), 0, 100, previous),
                0
            );
            assert_eq!(red, [0x55, 0, 0x55]);
            assert_eq!(NtQueryTimer(alias, 0, out, 16, len), 0);
            assert!((1..=600_000_000).contains(&out.cast::<i64>().read_unaligned()));
            assert_eq!(out.add(8).read(), 0);
            assert_eq!(NtCancelTimer(alias, null_mut()), 0);
            assert_eq!(NtQueryTimer(h, 0, out, 16, len), 0);
            assert_eq!(out.cast::<i64>().read_unaligned(), 0);
            assert_eq!(out.add(8).read(), 0);
            assert_eq!(&storage[10..17], &[0xa5; 7]);
            assert_eq!([storage[0], storage[21]], [0xa5; 2]);
            assert_eq!(NtClose(h), 0);
            assert_eq!(NtClose(alias), 0);
        }
    }

    #[test]
    fn timer_errors_have_no_effect_on_existing_signal_or_outputs() {
        unsafe {
            let h = threads::CreateWaitableTimerW(null_mut(), 1, null());
            assert!(!h.is_null());
            let mut event = null_mut();
            assert_eq!(NtCreateEvent(&mut event, GENERIC_ALL, null(), 0, 0), 0);
            let mut info = [0xa5u8; 16];
            let mut previous = 0x55u8;
            assert_eq!(NtSetTimer(h, &0, null(), null_mut(), 0, 0, null_mut()), 0);
            assert_eq!(
                NtSetTimer(h, null(), null(), null_mut(), 0, 0, &mut previous),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetTimer(h, &-10, null(), null_mut(), 0, -1, &mut previous),
                STATUS_INVALID_PARAMETER_6
            );
            assert_eq!(
                NtSetTimer(
                    h,
                    &-10,
                    1usize as *const c_void,
                    null_mut(),
                    0,
                    0,
                    &mut previous
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtSetTimer(h, &-10, null(), null_mut(), 0, 0, 1usize as *mut u8),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(NtCancelTimer(h, 1usize as *mut u8), STATUS_ACCESS_VIOLATION);
            assert_eq!(
                NtCancelTimer(event, &mut previous),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtSetTimer(event, &0, null(), null_mut(), 0, 0, &mut previous),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtQueryTimer(event, 0, info.as_mut_ptr(), 16, null_mut()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtQueryTimer(h, 0, info.as_mut_ptr(), 16, 1usize as *mut u32),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(info, [0xa5; 16]);
            assert_eq!(previous, 0x55);
            assert_eq!(NtWaitForSingleObject(h, 0, &0), 0);
            assert_eq!(NtClose(event), 0);
            assert_eq!(NtClose(h), 0);
            assert_eq!(NtCancelTimer(h, &mut previous), STATUS_INVALID_HANDLE);
        }
    }

    #[test]
    fn iocp_depth_is_a_non_destructive_snapshot_and_reports_required_size() {
        use crate::kernel32::file::{CreateIoCompletionPort, PostQueuedCompletionStatus};
        use crate::ntdll::NtRemoveIoCompletion;
        unsafe {
            let h = CreateIoCompletionPort(crate::types::INVALID_HANDLE_VALUE, null_mut(), 0, 0);
            assert!(!h.is_null());
            let mut storage = [0xa5u8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<u32>();
            let returned = out.add(1);
            assert_eq!(
                NtQueryIoCompletion(h, 0, null_mut(), 4, returned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtQueryIoCompletion(h, 1, out, 4, returned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(storage, [0xa5; 10]);
            for len in [0, 3, 5, 8] {
                returned.write_unaligned(99);
                assert_eq!(
                    NtQueryIoCompletion(h, 0, out, len, returned),
                    STATUS_INFO_LENGTH_MISMATCH
                );
                assert_eq!(returned.read_unaligned(), 4);
            }
            assert_eq!(
                NtQueryIoCompletion(handles::CURRENT_PROCESS, 0, out, 4, returned),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtQueryIoCompletion(h, 0, 1usize as *mut u32, 4, returned),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryIoCompletion(h, 0, out, 4, 1usize as *mut u32),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(out.read_unaligned(), 0xa5a5_a5a5);
            assert_eq!(NtQueryIoCompletion(h, 0, out, 4, returned), 0);
            assert_eq!(out.read_unaligned(), 0);
            for n in 1..=2 {
                assert_eq!(
                    PostQueuedCompletionStatus(h, n, n as usize + 40, null_mut()),
                    1
                );
            }
            for n in 1..=2 {
                for _ in 0..2 {
                    assert_eq!(NtQueryIoCompletion(h, 0, out, 4, null_mut()), 0);
                    assert_eq!(out.read_unaligned(), 3 - n);
                }
                let mut iosb = [0u8; 16];
                let mut key = 0usize;
                assert_eq!(
                    NtRemoveIoCompletion(h, &mut key, null_mut(), iosb.as_mut_ptr(), &0),
                    0
                );
                assert_eq!(key, n as usize + 40);
            }
            assert_eq!(NtQueryIoCompletion(h, 0, out, 4, returned), 0);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!([storage[0], storage[9]], [0xa5; 2]);
            assert_eq!(NtClose(h), 0);
            assert_eq!(
                NtQueryIoCompletion(h, 0, out, 4, null_mut()),
                STATUS_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn flag_updates_belong_to_one_handle_and_protected_close_is_vetoed() {
        unsafe {
            let mut first = null_mut();
            let mut second = null_mut();
            named("\\BaseNamedObjects\\NativeObjectFlags", 0, |attrs| {
                assert_eq!(NtCreateEvent(&mut first, GENERIC_ALL, attrs, 1, 0), 0);
                assert_eq!(NtOpenEvent(&mut second, GENERIC_ALL, attrs), 0);
            });
            let flags = [0xa5u8, 2, 255, 0, 0];
            let set = flags.as_ptr().add(1);
            assert_eq!(
                NtSetInformationObject(first, 0, set, 2),
                STATUS_INVALID_INFO_CLASS
            );
            for len in [0, 1, 3] {
                assert_eq!(
                    NtSetInformationObject(first, 4, set, len),
                    STATUS_INVALID_BUFFER_SIZE
                );
            }
            assert_eq!(
                NtSetInformationObject(first, 4, 1usize as *const u8, 2),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetInformationObject(handles::CURRENT_PROCESS, 4, set, 2),
                super::super::STATUS_ACCESS_DENIED
            );
            assert_eq!(handles::get_flags(first), Some(0));
            assert_eq!(NtSetInformationObject(first, 4, set, 2), 0);
            assert_eq!(handles::get_flags(first), Some(3));
            assert_eq!(handles::get_flags(second), Some(0));
            let mut values = [0x55u8; 4];
            let mut n = 0u32;
            assert_eq!(
                super::super::nt_query_object(first, 4, values.as_mut_ptr().add(1), 2, &mut n),
                0
            );
            assert_eq!(n, 2);
            assert_eq!(values, [0x55, 1, 1, 0x55]);
            assert_eq!(NtClose(first), super::super::STATUS_HANDLE_NOT_CLOSABLE);
            assert_eq!(NtSetEventBoostPriority(first), 0);
            assert_eq!(NtWaitForSingleObject(second, 0, &0), 0);
            assert_eq!(NtWaitForSingleObject(first, 0, &0), STATUS_TIMEOUT);
            assert_eq!(NtSetInformationObject(first, 4, set.add(2), 2), 0);
            assert_eq!(NtClose(first), 0);
            assert_eq!(NtSetEventBoostPriority(first), STATUS_INVALID_HANDLE);
            assert_eq!(
                NtSetInformationObject(first, 4, set, 2),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(NtClose(second), 0);
        }
    }
}
