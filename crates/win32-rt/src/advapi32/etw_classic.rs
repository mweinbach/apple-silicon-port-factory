//! Guest-only classic ETW, sharing the modern controller and consumer queues.
//!
//! ABI references: Wine 12.0-rc2 include/{evntrace,wmistr}.h and
//! dlls/ntdll/misc.c (Copyright 2000 Juergen Schmied, 2010 Marcus Meissner,
//! 2005 Mike McCormack, 2010 Hans Leidekker for CodeWeavers).
//! Semantics: Microsoft Learn, Writing MOF (Classic) Events, WMIDPREQUEST,
//! RegisterTraceGuids, EnableTraceEx2, TraceEvent and TraceEventInstance.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    err, notify, read, state, write, CallbackKind, Guid, Notification, Record, State, Subscription,
    DISPATCHING, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
    ERROR_NOT_SUPPORTED, MAX_PAYLOAD, MAX_PROVIDERS, NO_RESOURCES, WAKE,
};
use crate::kernel32::memory::inaccessible;
use crate::types::{now_filetime, LPCSTR};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

const WMI_ENABLE_EVENTS: u32 = 4;
const WMI_DISABLE_EVENTS: u32 = 5;
const WNODE_TRACED_GUID: u32 = 0x20000;
const WNODE_USE_GUID_PTR: u32 = 0x80000;
const WNODE_USE_MOF_PTR: u32 = 0x100000;
const ERROR_INVALID_FLAG_NUMBER: u32 = 186;
const ERROR_INVALID_FLAGS: u32 = 1004;

pub(super) struct Registration {
    pub(super) id: Guid,
    host_owned: bool,
    control: Control,
    pub(super) classes: BTreeMap<u64, Guid>,
}

enum Control {
    Callback(usize, usize),
    Filter(EnablePolicy, Option<Subscription>),
}

impl Registration {
    pub(super) fn callback(&self) -> Option<(usize, usize)> {
        match self.control {
            Control::Callback(callback, context) => Some((callback, context)),
            Control::Filter(..) => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum EnablePolicy {
    FirstUntilDisable,
    Latest,
}

/// Private classic providers whose entire control action is to latch the
/// raw logger, level and flags. Install the initial snapshot and process
/// changes under the same ETW lock. No callback, guest pointer or dispatcher
/// wait is needed, including when initialized from another ETW callback.
pub(crate) struct ClassicLogger(Mutex<Option<u64>>);

impl ClassicLogger {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub(crate) fn register(&self, id: Guid, class: Guid, policy: EnablePolicy) -> Result<(), u32> {
        let mut handle = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if handle.is_some() {
            return Ok(());
        }
        let mut t = state();
        if t.providers.len() + t.classic.len() >= MAX_PROVIDERS {
            return Err(NO_RESOURCES);
        }
        let initial = match policy {
            EnablePolicy::FirstUntilDisable => t.subscriptions(id).next(),
            EnablePolicy::Latest => t.subscriptions(id).last(),
        };
        let registration = t.handle();
        let class_handle = t.handle();
        t.classic.insert(registration, Registration {
            id,
            host_owned: true,
            control: Control::Filter(policy, initial),
            classes: BTreeMap::from([(class_handle, class)]),
        });
        *handle = Some(registration);
        Ok(())
    }

    pub(crate) fn current(&self) -> Option<(u64, u8, u32)> {
        let handle = (*self.0.lock().unwrap_or_else(|e| e.into_inner()))?;
        match state().classic.get(&handle)?.control {
            Control::Filter(_, Some(s)) => Some((s.classic_handle, s.level, s.classic_flags)),
            _ => None,
        }
    }
}

impl Drop for ClassicLogger {
    fn drop(&mut self) {
        if let Some(handle) = self.0.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            classic_unregister(handle);
        }
    }
}

thread_local! {
    // A controller can reconfigure or stop its session while an earlier
    // notification is queued. The callback still sees its own flag snapshot.
    static CONTROL: Cell<Option<Subscription>> = const { Cell::new(None) };
}

pub(super) fn capture(source: *const u8, destination: &mut [u8]) -> Result<(), u32> {
    if destination.is_empty() {
        return Ok(());
    }
    if source.is_null()
        || inaccessible(source as usize, destination.len(), false).is_some()
        || !crate::crash::safe_read(source as u64, destination)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn copy<const N: usize>(source: *const u8) -> Result<[u8; N], u32> {
    let mut data = [0; N];
    capture(source, &mut data)?;
    Ok(data)
}

impl State {
    pub(super) fn classic_notifications(
        &mut self,
        id: Guid,
        sub: Subscription,
        enabled: bool,
    ) -> Vec<Notification> {
        self.classic
            .iter_mut()
            .filter_map(|(&handle, registration)| {
                if registration.id != id {
                    return None;
                }
                if let Control::Filter(policy, current) = &mut registration.control {
                    if !enabled || current.is_none() || matches!(policy, EnablePolicy::Latest) {
                        *current = enabled.then_some(sub);
                    }
                    return None;
                }
                Some(Notification {
                    kind: CallbackKind::Classic,
                    handle,
                    source: id,
                    control: if enabled {
                        WMI_ENABLE_EVENTS
                    } else {
                        WMI_DISABLE_EVENTS
                    },
                    sub,
                })
            })
            .collect()
    }

    fn classic_session(&self, key: u64) -> Option<(u64, Guid, Subscription)> {
        self.sessions.values().find_map(|session| {
            let (&id, &sub) = session
                .enabled
                .iter()
                .find(|(_, sub)| sub.classic_handle == key)?;
            self.classic
                .values()
                .any(|provider| provider.id == id)
                .then_some((session.handle, id, sub))
        })
    }

    fn event_class(&self, control: Guid, key: u64) -> Result<Guid, u32> {
        self.classic
            .values()
            .filter(|registration| registration.id == control)
            .find_map(|registration| registration.classes.get(&key).copied())
            .ok_or(ERROR_INVALID_HANDLE)
    }
}

pub(super) unsafe fn invoke(n: &Notification, callback: usize, context: usize) -> u32 {
    let mut node = [0u8; 48];
    let mut size = node.len() as u32;
    let base = node.as_mut_ptr();
    write(base, 0, size);
    write(base, 8, n.sub.classic_handle);
    write(base, 16, now_filetime());
    write(base, 24, n.source);
    write(base, 44, WNODE_TRACED_GUID);
    let previous = CONTROL.replace(Some(n.sub));
    let result = crate::call_guest8(
        callback,
        n.control as u64,
        context as u64,
        (&mut size as *mut u32) as u64,
        base as u64,
        0,
        0,
        0,
        0,
    );
    CONTROL.set(previous);
    result as u32
}

// Common, non-exported entry for the ANSI and Unicode NTDLL counterparts.
// Both resource parameters have been reserved since Windows XP SP2.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn classic_register(
    callback: *const c_void,
    context: *mut c_void,
    control: *const u8,
    count: u32,
    classes: *mut u8,
    image: *const u8,
    resource: *const u8,
    out: *mut u64,
) -> u32 {
    if !crate::kernel32::threadpool::valid_callback(callback as usize) {
        return ERROR_INVALID_PARAMETER;
    }
    register_inner(
        callback, context, control, count, classes, image, resource, out, false,
    )
}

/// Internal providers supply a statically linked control
/// routine. It must already be installed with register_native_va. Never
/// construct this typed callback from a guest address.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn classic_register_host(
    callback: unsafe extern "win64" fn(u32, *mut c_void, *mut u32, *const u8) -> u32,
    context: *mut c_void,
    control: *const u8,
    count: u32,
    classes: *mut u8,
    image: *const u8,
    resource: *const u8,
    out: *mut u64,
) -> u32 {
    register_inner(
        callback as *const c_void,
        context,
        control,
        count,
        classes,
        image,
        resource,
        out,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
unsafe fn register_inner(
    callback: *const c_void,
    context: *mut c_void,
    control: *const u8,
    count: u32,
    classes: *mut u8,
    image: *const u8,
    resource: *const u8,
    out: *mut u64,
    host_owned: bool,
) -> u32 {
    if callback.is_null() || out.is_null() || (count > 0 && classes.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if !image.is_null() || !resource.is_null() {
        log::warn!("RegisterTraceGuids: MOF resource installation is unavailable");
        return ERROR_NOT_SUPPORTED;
    }
    if count as usize > MAX_PROVIDERS {
        return NO_RESOURCES;
    }
    let bytes = count as usize * 16;
    if !super::super::trustee::valid_outputs(&[(out as usize, 8), (classes as usize, bytes)]) {
        return ERROR_INVALID_PARAMETER;
    }
    let id = match copy::<16>(control) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let mut ids = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let Ok(address) = copy::<8>(classes.wrapping_add(i * 16)) else {
            return ERROR_INVALID_PARAMETER;
        };
        let Ok(class) = copy::<16>(usize::from_le_bytes(address) as *const u8) else {
            return ERROR_INVALID_PARAMETER;
        };
        ids.push(class);
    }
    let mut t = state();
    if t.providers.len() + t.classic.len() >= MAX_PROVIDERS || t.pending.len() >= 64 {
        return NO_RESOURCES;
    }
    if DISPATCHING.get() && t.subscriptions(id).next().is_some() {
        // Recursive pre-enable registration would wait on its own dispatcher.
        return 170; // ERROR_BUSY
    }
    let registration = t.handle();
    let mut handles = BTreeMap::new();
    for (i, class) in ids.into_iter().enumerate() {
        let class_handle = t.handle();
        handles.insert(class_handle, class);
        write(classes, i * 16 + 8, class_handle);
    }
    t.classic.insert(
        registration,
        Registration {
            id,
            host_owned,
            control: Control::Callback(callback as usize, context as usize),
            classes: handles,
        },
    );
    out.write_unaligned(registration);
    let pending = t
        .subscriptions(id)
        .map(|sub| Notification {
            kind: CallbackKind::ClassicInitial,
            handle: registration,
            source: id,
            control: WMI_ENABLE_EVENTS,
            sub,
        })
        .collect();
    notify(t, pending, u32::MAX)
}

pub(crate) fn classic_unregister(registration: u64) -> u32 {
    unregister_inner(registration, true)
}

pub(crate) fn classic_unregister_guest(registration: u64) -> u32 {
    unregister_inner(registration, false)
}

fn unregister_inner(registration: u64, internal: bool) -> u32 {
    let mut t = state();
    // Builtins retain their private registration for the DLL lifetime.
    // A guessed handle must not detach their callbacks from an active session.
    if t.classic.get(&registration).is_none_or(|r| r.host_owned && !internal) {
        return ERROR_INVALID_PARAMETER;
    }
    t.classic.remove(&registration);
    while t.in_callback == Some(registration) && !DISPATCHING.get() {
        t = WAKE.wait(t).unwrap_or_else(|e| e.into_inner());
    }
    0
}

pub unsafe extern "win64" fn RegisterTraceGuidsA(
    callback: *const c_void,
    context: *mut c_void,
    control: *const u8,
    count: u32,
    classes: *mut u8,
    image: LPCSTR,
    resource: LPCSTR,
    out: *mut u64,
) -> u32 {
    classic_register(
        callback, context, control, count, classes, image, resource, out,
    )
}

fn enabled(key: u64) -> Option<Subscription> {
    CONTROL
        .get()
        .filter(|sub| sub.classic_handle == key)
        .or_else(|| state().classic_session(key).map(|(_, _, sub)| sub))
}

pub unsafe extern "win64" fn GetTraceLoggerHandle(node: *const u8) -> u64 {
    let Ok(data) = copy::<16>(node) else {
        return err(ERROR_INVALID_PARAMETER, u64::MAX);
    };
    let key = read::<u64>(data.as_ptr(), 8);
    if enabled(key).is_none() {
        return err(ERROR_INVALID_HANDLE, u64::MAX);
    }
    key
}

pub unsafe extern "win64" fn GetTraceEnableFlags(key: u64) -> u32 {
    match enabled(key) {
        Some(sub) => sub.classic_flags,
        None => err(ERROR_INVALID_HANDLE, 0),
    }
}

pub unsafe extern "win64" fn GetTraceEnableLevel(key: u64) -> u8 {
    match enabled(key) {
        Some(sub) => sub.level,
        None => err(ERROR_INVALID_HANDLE, 0),
    }
}

// The payload following the header is either inline, or a bounded array
// of MOF_FIELD { ULONG64 DataPtr; ULONG Length; ULONG DataType; } records.
// The queue owns the dereferenced bytes before the API returns.
unsafe fn payload(source: *const u8, size: usize, flags: u32) -> Result<Vec<u8>, u32> {
    if flags & WNODE_USE_MOF_PTR == 0 {
        if size > MAX_PAYLOAD {
            return Err(ERROR_MORE_DATA);
        }
        let mut data = vec![0; size];
        capture(source, &mut data)?;
        return Ok(data);
    }
    if size % 16 != 0 || size > 16 * 16 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut data = Vec::new();
    for i in 0..size / 16 {
        let field = copy::<16>(source.wrapping_add(i * 16))?;
        let ptr = read::<*const u8>(field.as_ptr(), 0);
        let n = read::<u32>(field.as_ptr(), 8) as usize;
        let start = data.len();
        if start + n > MAX_PAYLOAD {
            return Err(ERROR_MORE_DATA);
        }
        data.resize(start + n, 0);
        capture(ptr, &mut data[start..])?;
    }
    Ok(data)
}

struct Instance {
    handle: u64,
    id: u32,
}

impl Instance {
    fn read(info: *const u8, header_handle: u64) -> Result<Self, u32> {
        let bytes = copy::<12>(info)?;
        let handle = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let id = u32::from_le_bytes(bytes[8..].try_into().unwrap());
        if handle == 0 || id == 0 || handle != header_handle {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(Self { handle, id })
    }
}

unsafe fn trace(
    logger: u64,
    header: *const u8,
    available: usize,
    instance: Option<(*const u8, *const u8)>,
) -> Result<u32, u32> {
    if logger == 0 || header.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (session, control, _) = state()
        .classic_session(logger)
        .ok_or(ERROR_INVALID_HANDLE)?;
    let length = if instance.is_some() { 56 } else { 48 };
    if available < length {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut fields = [0u8; 56];
    capture(header, &mut fields[..length])?;
    let p = fields.as_ptr();
    let size = read::<u16>(p, 0) as usize;
    if size < length || size > available {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let flags = read::<u32>(p, 44);
    if flags & WNODE_TRACED_GUID == 0
        || flags & !(WNODE_TRACED_GUID | WNODE_USE_GUID_PTR | WNODE_USE_MOF_PTR) != 0
    {
        return Err(if instance.is_some() {
            ERROR_INVALID_FLAGS
        } else {
            ERROR_INVALID_FLAG_NUMBER
        });
    }
    let mut extensions = Vec::new();
    let id = if let Some((current, parent)) = instance {
        if flags & WNODE_USE_GUID_PTR != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        let info = Instance::read(current, read(p, 24))?;
        let parent_handle = read::<u64>(p, 48);
        let mut tuple = vec![0u8; 24];
        write(tuple.as_mut_ptr(), 0, info.id);
        if !parent.is_null() {
            let parent_info = Instance::read(parent, parent_handle)?;
            let parent_guid = state().event_class(control, parent_info.handle)?;
            write(tuple.as_mut_ptr(), 4, parent_info.id);
            write(tuple.as_mut_ptr(), 8, parent_guid);
        } else if parent_handle != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        extensions.push((4, tuple));
        state().event_class(control, info.handle)?
    } else if flags & WNODE_USE_GUID_PTR != 0 {
        copy::<16>(read(p, 24))?
    } else {
        read::<Guid>(p, 24)
    };
    let version = read::<u16>(p, 6);
    let mut desc = [0u8; 16];
    desc[2] = version as u8;
    desc[4] = fields[5]; // Class.Level
    desc[5] = fields[4]; // Class.Type
    let data = payload(header.wrapping_add(length), size - length, flags)?;
    let record = Record {
        id,
        desc,
        tid: crate::teb::thread_id(),
        cpu: crate::kernel32::threads::GetCurrentProcessorNumber() as u8,
        time: now_filetime(),
        qpc: crate::kernel32::time::interrupt_time_100ns(),
        activity: [0; 16],
        text: false,
        classic_version: Some(version),
        wpp_flags: None,
        data,
        extensions,
    };
    if record.size() > u16::MAX as usize {
        return Err(ERROR_MORE_DATA);
    }
    // Unlike EventWrite, a legacy provider selects its destination directly.
    // Recheck it after guest reads, since stop and unregister can race them.
    let mut t = state();
    if t.classic_session(logger).is_none() {
        return Err(ERROR_INVALID_HANDLE);
    }
    Ok(t.publish(&[session], Arc::new(record)))
}

pub unsafe extern "win64" fn TraceEvent(logger: u64, header: *const u8) -> u32 {
    trace_classic_header(logger, header, u32::MAX)
}

pub(crate) unsafe fn trace_classic_header(logger: u64, header: *const u8, size: u32) -> u32 {
    trace(logger, header, size as usize, None).unwrap_or_else(|e| e)
}

pub unsafe extern "win64" fn TraceEventInstance(
    logger: u64,
    header: *const u8,
    current: *const u8,
    parent: *const u8,
) -> u32 {
    trace(logger, header, usize::MAX, Some((current, parent))).unwrap_or_else(|e| e)
}

// Microsoft Learn TraceMessage / TraceMessageVa, Windows SDK evntrace.h
// and Microsoft's PerfView TraceEvent.cs (classic WPP lookup uses the
// message GUID and 16-bit event ID, with opcode zero).
const WPP_SEQUENCE: u32 = 1;
const WPP_GUID: u32 = 2;
const WPP_COMPONENT: u32 = 4;
pub(super) const WPP_TIMESTAMP: u32 = 8;
const WPP_PERFORMANCE: u32 = 16;
pub(super) const WPP_SYSTEMINFO: u32 = 32;
const WPP_POINTER32: u32 = 64;
const WPP_POINTER64: u32 = 128;

fn message_payload(args: *const u8, limit: usize) -> Result<Vec<u8>, u32> {
    let mut bytes = Vec::new();
    if args.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Win64 va_list is a sequence of eight-byte slots, even when the
    // referenced bytes start at an odd address. Nothing is published until
    // all pairs and the mandatory (NULL, 0) terminator have been read.
    for i in 0..limit {
        let pair = copy::<16>(args.wrapping_add(i * 16))?;
        let addr = usize::from_le_bytes(pair[..8].try_into().unwrap());
        let len = usize::from_le_bytes(pair[8..].try_into().unwrap());
        if addr == 0 {
            return if len == 0 {
                Ok(bytes)
            } else {
                Err(ERROR_INVALID_PARAMETER)
            };
        }
        let start = bytes.len();
        let end = start
            .checked_add(len)
            .filter(|&n| n <= MAX_PAYLOAD)
            .ok_or(ERROR_MORE_DATA)?;
        bytes.try_reserve_exact(len).map_err(|_| 8u32)?;
        bytes.resize(end, 0);
        capture(addr as *const u8, &mut bytes[start..])?;
    }
    Err(ERROR_INVALID_PARAMETER)
}

unsafe fn trace_message(
    logger: u64,
    flags: u32,
    guid: *const u8,
    number: u16,
    args: *const u8,
    limit: usize,
) -> Result<u32, u32> {
    let (session, _, _) = state()
        .classic_session(logger)
        .ok_or(ERROR_INVALID_HANDLE)?;
    if flags & !0xff != 0
        || flags & (WPP_GUID | WPP_COMPONENT) == WPP_GUID | WPP_COMPONENT
        || flags & (WPP_POINTER32 | WPP_POINTER64) == WPP_POINTER32 | WPP_POINTER64
        || flags & (WPP_TIMESTAMP | WPP_PERFORMANCE) == WPP_TIMESTAMP | WPP_PERFORMANCE
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & WPP_SEQUENCE != 0 {
        // The controller must first select a local/global sequence mode,
        // neither of which is accepted by this real-time session backend.
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & (WPP_COMPONENT | WPP_PERFORMANCE | WPP_POINTER32) != 0 {
        log::warn!("TraceMessage: component IDs, performance timestamps and 32-bit providers are unsupported");
        return Err(ERROR_NOT_SUPPORTED);
    }
    let id = if flags & WPP_GUID != 0 {
        copy::<16>(guid)?
    } else {
        [0; 16]
    };
    let data = message_payload(args, limit)?;
    let mut desc = [0u8; 16];
    desc[..2].copy_from_slice(&number.to_le_bytes());
    let event = Record {
        id,
        desc,
        tid: if flags & WPP_SYSTEMINFO != 0 {
            crate::teb::thread_id()
        } else {
            0
        },
        cpu: crate::kernel32::threads::GetCurrentProcessorNumber() as u8,
        time: now_filetime(),
        qpc: crate::kernel32::time::interrupt_time_100ns(),
        activity: [0; 16],
        text: false,
        classic_version: None,
        wpp_flags: Some(flags),
        data,
        extensions: Vec::new(),
    };
    let mut t = state();
    if t.classic_session(logger)
        .is_none_or(|(active, _, _)| active != session)
    {
        return Err(ERROR_INVALID_HANDLE);
    }
    if t.consumers
        .values()
        .any(|c| c.session == session && !c.closing && c.mode & super::TRACE_EVENT_RECORD == 0)
    {
        log::warn!(
            "TraceMessage: legacy WPP consumers require an unsupported EVENT_TRACE projection"
        );
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok(t.publish(&[session], Arc::new(event)))
}

pub unsafe extern "win64" fn TraceMessageVa(
    logger: u64,
    flags: u32,
    guid: *const u8,
    number: u16,
    args: *const u8,
) -> u32 {
    trace_message(logger, flags, guid, number, args, u16::MAX as usize).unwrap_or_else(|e| e)
}

unsafe extern "win64" fn trace_message_variadic(frame: *const u64) -> u32 {
    let logger = frame.read_unaligned();
    let flags = frame.add(1).read_unaligned() as u32;
    let guid = frame.add(2).read_unaligned() as *const u8;
    let number = frame.add(3).read_unaligned() as u16;
    let args = frame.add(4);
    let (start, end) = crate::incoming_rsp();
    let limit = if start != 0 && start == frame as u64 {
        (end.saturating_sub(args as u64) / 16).min(u16::MAX as u64) as usize
    } else if cfg!(target_arch = "x86_64") {
        u16::MAX as usize
    } else {
        // The macro's direct host-call fallback supplies 12 slots total.
        4
    };
    trace_message(logger, flags, guid, number, args.cast(), limit).unwrap_or_else(|e| e)
}

crate::va::win64_varargs_thunk!(TraceMessage => trace_message_variadic, u32);

#[cfg(test)]
mod tests {
    use super::super::{guid_info, EnableTraceEx2, StartTraceA, StopTraceA, TRACE_REALTIME};
    use super::*;
    use crate::teb;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Monitor {
        seen: Mutex<Vec<(u32, u64, u32, u8)>>,
        unregister: AtomicU64,
    }

    unsafe extern "win64" fn observe(
        request: u64,
        context: u64,
        length: u64,
        node: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let monitor = &*(context as *const Monitor);
        let handle = GetTraceLoggerHandle(node as *const u8);
        let item = (
            request as u32,
            handle,
            GetTraceEnableFlags(handle),
            GetTraceEnableLevel(handle),
        );
        if read::<u32>(length as *const u8, 0) == 48 && read::<u64>(node as *const u8, 8) == handle
        {
            monitor.seen.lock().unwrap().push(item);
        }
        let registration = monitor.unregister.swap(0, Ordering::AcqRel);
        if registration != 0 {
            return classic_unregister(registration) as u64;
        }
        31
    }

    unsafe fn session(properties: &mut [u8; 256], name: &[u8]) -> u64 {
        let p = properties.as_mut_ptr();
        write(p, 0, properties.len() as u32);
        write(p, 44, WNODE_TRACED_GUID);
        write(p, 48, 4u32);
        write(p, 64, TRACE_REALTIME);
        write(p, 116, 120u32);
        let mut handle = 0;
        assert_eq!(StartTraceA(&mut handle, name.as_ptr(), p), 0);
        handle
    }

    #[test]
    fn classic_registration_types_and_malformed_class_probes() {
        macro_rules! check {
            ($name:ident, ($($arg:ty),*) -> $out:ty) => {{
                let f: unsafe extern "win64" fn($($arg),*) -> $out = $name;
                assert_eq!(crate::lookup("advapi32.dll", stringify!($name)), Some(f as *const ()));
            }};
        }
        check!(RegisterTraceGuidsA,(*const c_void,*mut c_void,*const u8,u32,*mut u8,LPCSTR,LPCSTR,*mut u64)->u32);
        check!(GetTraceEnableFlags,(u64)->u32);
        check!(GetTraceEnableLevel,(u64)->u8);
        check!(GetTraceLoggerHandle,(*const u8)->u64);
        check!(TraceEvent,(u64,*const u8)->u32);
        check!(TraceEventInstance,(u64,*const u8,*const u8,*const u8)->u32);
        let mut out = 0x1234;
        let monitor = Monitor::default();
        let id = [0xc3u8; 16];
        let mut classes = [0u8; 17];
        let ctx = (&monitor as *const Monitor).cast_mut().cast();
        unsafe {
            assert_eq!(
                RegisterTraceGuidsA(
                    std::ptr::dangling(),
                    ctx,
                    id.as_ptr(),
                    0,
                    null_mut(),
                    null(),
                    null(),
                    &mut out
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegisterTraceGuidsA(
                    null(),
                    ctx,
                    id.as_ptr(),
                    0,
                    null_mut(),
                    null(),
                    null(),
                    &mut out
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegisterTraceGuidsA(
                    observe as *const c_void,
                    ctx,
                    id.as_ptr(),
                    1,
                    classes.as_mut_ptr().add(1),
                    null(),
                    null(),
                    &mut out
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegisterTraceGuidsA(
                    observe as *const c_void,
                    ctx,
                    id.as_ptr(),
                    0,
                    null_mut(),
                    b"legacy.mof\0".as_ptr(),
                    null(),
                    &mut out
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(out, 0x1234);
            assert_eq!(classes, [0; 17]);
            assert_eq!(GetTraceLoggerHandle(null()), u64::MAX);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(GetTraceEnableFlags(0), 0);
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(GetTraceEnableLevel(u64::MAX), 0);
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(TraceEvent(0, classes.as_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(TraceEvent(55, classes.as_ptr()), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn classic_controller_mof_snapshots_instance_links_and_retirement() {
        unsafe {
            let mut props = [0u8; 256];
            let session = session(&mut props, b"local-classic\0");
            let id = [0xb5u8; 16];
            let child = [0x4eu8; 16];
            let parent = [0x4fu8; 16];
            let monitor = Monitor::default();
            let ctx = (&monitor as *const Monitor).cast_mut().cast();
            let mut classes = [0xccu8; 34];
            let array = classes.as_mut_ptr().add(1);
            write(array, 0, child.as_ptr());
            write(array, 16, parent.as_ptr());
            let mut slots = [0xddu8; 10];
            let slot = slots.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                EnableTraceEx2(session, id.as_ptr(), 1, 0, 0, 0, u32::MAX, null()),
                0
            );
            // A pre-enabled registration synchronously receives the callback result.
            assert_eq!(
                RegisterTraceGuidsA(
                    observe as *const c_void,
                    ctx,
                    id.as_ptr(),
                    2,
                    array,
                    null(),
                    null(),
                    slot
                ),
                31
            );
            let registration = slot.read_unaligned();
            let class = read::<u64>(array, 8);
            let base = read::<u64>(array, 24);
            assert_ne!(class, base);
            assert_ne!(class, registration);
            assert_eq!(
                (classes[0], classes[33], slots[0], slots[9]),
                (0xcc, 0xcc, 0xdd, 0xdd)
            );
            let logger = monitor.seen.lock().unwrap()[0].1;
            assert_ne!(logger, u64::MAX);
            assert_ne!(logger, session);
            assert_eq!(
                monitor.seen.lock().unwrap().as_slice(),
                &[(WMI_ENABLE_EVENTS, logger, 0, 0)]
            );
            assert_eq!(
                EnableTraceEx2(
                    session,
                    id.as_ptr(),
                    1,
                    4,
                    0xaa_bbcc_ddee,
                    0,
                    u32::MAX,
                    null()
                ),
                0
            );
            assert_eq!(
                monitor.seen.lock().unwrap()[1],
                (WMI_ENABLE_EVENTS, logger, 0xbbcc_ddee, 4)
            );
            let info = guid_info(&state(), id).unwrap();
            assert_eq!(read::<u32>(info.as_ptr(), 20), 1);
            let mut raw = [0u8; 98];
            let h = raw.as_mut_ptr().add(1);
            write(h, 0, 51u16);
            write(h, 4, 6u8);
            write(h, 5, 9u8);
            write(h, 6, 0x1234u16);
            write(h, 24, child);
            write(h, 48, *b"abc");
            assert_eq!(TraceEvent(logger, h), ERROR_INVALID_FLAG_NUMBER);
            write(h, 44, WNODE_TRACED_GUID);
            let send = |flags, size| crate::ntdll::NtTraceEvent(logger as _, flags, size, h);
            assert_eq!(send(0x100, 47), crate::ntdll::STATUS_INVALID_PARAMETER);
            assert_eq!(send(0x100, 50), crate::ntdll::STATUS_INVALID_PARAMETER);
            assert_eq!(send(0x300, 51), crate::ntdll::STATUS_NOT_SUPPORTED);
            assert_eq!(send(0x100, 51), 0);
            write(h, 0, 80u16);
            write(h, 24, parent.as_ptr());
            write(
                h,
                44,
                WNODE_TRACED_GUID | WNODE_USE_GUID_PTR | WNODE_USE_MOF_PTR,
            );
            let mut text = *b"alpha-beta";
            write(h, 48, text.as_ptr());
            write(h, 56, 5u32);
            write(h, 64, text.as_ptr().add(6));
            write(h, 72, 4u32);
            assert_eq!(TraceEvent(logger, h), 0);
            text.fill(0);
            write(h, 72, u32::MAX);
            assert_eq!(TraceEvent(logger, h), ERROR_MORE_DATA);
            write(h, 0, 79u16);
            assert_eq!(TraceEvent(logger, h), ERROR_INVALID_PARAMETER);
            write(h, 0, 56u16);
            write(h, 24, class);
            write(h, 48, base);
            let mut a = [0u8; 12];
            let mut b = [0u8; 12];
            write(a.as_mut_ptr(), 0, class);
            write(a.as_mut_ptr(), 8, 17u32);
            write(b.as_mut_ptr(), 0, base);
            write(b.as_mut_ptr(), 8, 88u32);
            write(h, 44, 0u32);
            assert_eq!(
                TraceEventInstance(logger, h, a.as_ptr(), b.as_ptr()),
                ERROR_INVALID_FLAGS
            );
            write(h, 44, WNODE_TRACED_GUID);
            assert_eq!(
                TraceEventInstance(logger, h, b.as_ptr(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(TraceEventInstance(logger, h, a.as_ptr(), b.as_ptr()), 0);
            {
                let mut t = state();
                let queue = &mut t.sessions.get_mut(&session).unwrap().backlog;
                let event = queue.pop().unwrap();
                assert_eq!(
                    (
                        event.id,
                        event.classic_version,
                        event.desc[5],
                        event.desc[4]
                    ),
                    (child, Some(0x1234), 6, 9)
                );
                assert_eq!(event.data, b"abc");
                let event = queue.pop().unwrap();
                assert_eq!(event.id, parent);
                assert_eq!(event.data, b"alphabeta");
                let event = queue.pop().unwrap();
                assert_eq!(event.id, child);
                let (tag, data) = &event.extensions[0];
                assert_eq!(*tag, 4);
                assert_eq!(read::<u32>(data.as_ptr(), 0), 17);
                assert_eq!(read::<u32>(data.as_ptr(), 4), 88);
                assert_eq!(&data[8..], &parent);
                assert!(queue.pop().is_none());
            }
            assert_eq!(StopTraceA(session, null(), props.as_mut_ptr()), 0);
            assert_eq!(
                monitor.seen.lock().unwrap()[2],
                (WMI_DISABLE_EVENTS, logger, 0xbbcc_ddee, 4)
            );
            assert_eq!(TraceEvent(logger, h), ERROR_INVALID_HANDLE);
            assert_eq!(classic_unregister(registration), 0);
            assert_eq!(classic_unregister(registration), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn wpp_pairs_use_win64_slots_and_the_complete_message_id() {
        unsafe {
            let typed: unsafe extern "win64" fn(u64, u32, *const u8, u16, *const u8) -> u32 =
                TraceMessageVa;
            assert_eq!(
                crate::lookup("advapi32.dll", "TraceMessageVa"),
                Some(typed as *const ())
            );
            assert_eq!(
                crate::lookup("advapi32.dll", "TraceMessage"),
                Some(TraceMessage as *const ())
            );
            let mut props = [0u8; 256];
            let title = b"wpp-guest-records\0";
            let session = session(&mut props, title);
            let control = [0x4du8; 16];
            let message = [0x4eu8; 16];
            let monitor = Monitor::default();
            let mut reg = 0;
            assert_eq!(
                EnableTraceEx2(session, control.as_ptr(), 1, 0, 0, 0, u32::MAX, null()),
                0
            );
            assert_eq!(
                RegisterTraceGuidsA(
                    observe as *const c_void,
                    (&monitor as *const Monitor).cast_mut().cast(),
                    control.as_ptr(),
                    0,
                    null_mut(),
                    null(),
                    null(),
                    &mut reg
                ),
                31
            );
            let logger = monitor.seen.lock().unwrap()[0].1;
            let mut data = *b"abcdef";
            let mut args = [0xbau8; 114];
            let list = args.as_mut_ptr().add(1);
            for i in 0..6 {
                write(list, 16 * i, data.as_ptr().add(i));
                write(list, 16 * i + 8, 1usize);
            }
            write(list, 96, 0usize);
            write(list, 104, 0usize);
            let send = |flags, buf| typed(logger, flags, message.as_ptr(), 0x9427, buf);
            assert_eq!(typed(0, 0, null(), 0, list), ERROR_INVALID_HANDLE);
            assert_eq!(
                send(WPP_GUID | WPP_COMPONENT, list),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                send(WPP_TIMESTAMP | WPP_PERFORMANCE, list),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(send(WPP_COMPONENT, list), ERROR_NOT_SUPPORTED);
            assert_eq!(send(WPP_SEQUENCE, list), ERROR_INVALID_PARAMETER);
            assert_eq!(send(WPP_GUID, null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                typed(logger, WPP_GUID, null(), 1, list),
                ERROR_INVALID_PARAMETER
            );
            write(list, 104, 1usize);
            assert_eq!(send(WPP_GUID, list), ERROR_INVALID_PARAMETER);
            write(list, 104, 0usize);
            write(list, 8, usize::MAX);
            assert_eq!(send(WPP_GUID, list), ERROR_MORE_DATA);
            write(list, 8, 1usize);
            let mut old = [0u8; 448];
            let file = old.as_mut_ptr();
            write(file, 8, title.as_ptr());
            write(file, 28, TRACE_REALTIME);
            write(file, 424, observe as *const () as usize);
            let legacy = super::super::OpenTraceA(file);
            assert_ne!(legacy, u64::MAX);
            assert_eq!(send(WPP_GUID, list), ERROR_NOT_SUPPORTED);
            assert_eq!(super::super::CloseTrace(legacy), 0);
            assert_eq!(send(WPP_GUID | WPP_SYSTEMINFO | WPP_TIMESTAMP, list), 0);
            assert_eq!(super::super::OpenTraceA(file), u64::MAX);
            assert_eq!(teb::last_error(), ERROR_NOT_SUPPORTED);
            // The naked x64 thunk and the ARM host fallback both use four
            // fixed slots, followed by alternating pointer and SIZE_T slots.
            type Thunk = unsafe extern "win64" fn(
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
            ) -> u32;
            let call: Thunk = std::mem::transmute(TraceMessage as *const ());
            let base = data.as_ptr() as u64;
            assert_eq!(
                call(
                    logger,
                    WPP_GUID as u64,
                    message.as_ptr() as u64,
                    0xffed_0102,
                    base,
                    2,
                    base + 2,
                    2,
                    base + 4,
                    2,
                    0,
                    0
                ),
                0
            );
            data.fill(0);
            {
                let mut t = state();
                let queue = &mut t.sessions.get_mut(&session).unwrap().backlog;
                let first = queue.pop().unwrap();
                assert_eq!(first.data, b"abcdef");
                assert_eq!(first.id, message);
                assert_eq!(&first.desc[..6], &[0x27, 0x94, 0, 0, 0, 0]);
                assert_eq!(first.tid, teb::thread_id());
                assert_eq!(first.wpp_flags, Some(42));
                let second = queue.pop().unwrap();
                assert_eq!(second.data, b"abcdef");
                assert_eq!(&second.desc[..6], &[2, 1, 0, 0, 0, 0]);
                assert_eq!(second.tid, 0);
                assert!(queue.pop().is_none());
            }
            assert_eq!((args[0], args[113]), (0xba, 0xba));
            assert_eq!(StopTraceA(session, null(), props.as_mut_ptr()), 0);
            assert_eq!(classic_unregister(reg), 0);
            assert_eq!(send(WPP_GUID, list), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn private_loggers_retry_capacity_and_latch_each_enable_in_order() {
        unsafe {
            let id = [0x64; 16];
            let class = [0x65; 16];
            let mut properties = [0u8; 256];
            let s = session(&mut properties, b"local-private-classic\0");
            let configure = |code, level, flags| {
                assert_eq!(EnableTraceEx2(s, id.as_ptr(), code, level, flags, 0, u32::MAX, null()), 0);
            };
            configure(1, 160, 0);
            let first = ClassicLogger::new();
            let latest = ClassicLogger::new();
            let mut filled = Vec::new();
            for _ in 0..MAX_PROVIDERS {
                let provider = ClassicLogger::new();
                if provider.register(class, class, EnablePolicy::Latest).is_err() {
                    break;
                }
                filled.push(provider);
            }
            assert_eq!(first.register(id, class, EnablePolicy::FirstUntilDisable), Err(NO_RESOURCES));
            assert!(first.current().is_none());
            drop(filled);

            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| first.register(id, class, EnablePolicy::FirstUntilDisable).unwrap());
                }
            });
            let count = || state().classic.values().filter(|p| p.id == id).count();
            assert_eq!(count(), 1);
            let (logger, level, flags) = first.current().unwrap();
            assert_eq!((level, flags), (160, 0));
            latest.register(id, class, EnablePolicy::Latest).unwrap();
            configure(1, 4, 8);
            assert_eq!(first.current(), Some((logger, 160, 0)));
            assert_eq!(latest.current(), Some((logger, 4, 8)));
            configure(0, 0, 0);
            assert!(first.current().is_none() && latest.current().is_none());
            configure(1, 5, 16);
            assert_ne!(first.current().unwrap().0, logger);
            assert_eq!(first.current(), latest.current());
            drop(first);
            assert_eq!(count(), 1);
            assert_eq!(StopTraceA(s, null(), properties.as_mut_ptr()), 0);
            assert!(latest.current().is_none());
            drop(latest);
            assert_eq!(count(), 0);
        }
    }

    #[test]
    fn guest_cannot_detach_a_builtin_classic_provider() {
        unsafe extern "win64" fn control(_: u32, _: *mut c_void, _: *mut u32, _: *const u8) -> u32 {
            0
        }
        unsafe {
            let id = [0x73; 16];
            let mut handle = 0;
            assert_eq!(classic_register_host(
                control, null_mut(), id.as_ptr(), 0, null_mut(), null(), null(), &mut handle,
            ), 0);
            assert_eq!(crate::ntdll::EtwUnregisterTraceGuids(handle), ERROR_INVALID_PARAMETER);
            assert_eq!(classic_unregister(handle), 0);
        }
    }

    #[test]
    fn classic_unregistration_from_enable_callback_retires_the_registration() {
        unsafe {
            let mut props = [0u8; 256];
            let session = session(&mut props, b"local-classic-reentry\0");
            let monitor = Monitor::default();
            let id = [0x9cu8; 16];
            let mut registration = 0;
            let ctx = (&monitor as *const Monitor).cast_mut().cast();
            assert_eq!(
                RegisterTraceGuidsA(
                    observe as *const c_void,
                    ctx,
                    id.as_ptr(),
                    0,
                    null_mut(),
                    null(),
                    null(),
                    &mut registration
                ),
                0
            );
            monitor.unregister.store(registration, Ordering::Release);
            assert_eq!(
                EnableTraceEx2(session, id.as_ptr(), 1, 2, 3, 0, u32::MAX, null()),
                0
            );
            assert_eq!(classic_unregister(registration), ERROR_INVALID_PARAMETER);
            assert_eq!(StopTraceA(session, null(), props.as_mut_ptr()), 0);
            assert_eq!(monitor.seen.lock().unwrap().len(), 1);
        }
    }
}
