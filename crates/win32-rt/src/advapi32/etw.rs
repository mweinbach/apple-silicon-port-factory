//! Process-local, real-time ETW. No file logging, host kernel events, remote
//! processes or host tracing. Delivery uses the normal Win64 callback bridge.
//!
//! ABI references: Wine 12.0-rc2 include/{evntprov,evntrace,wmistr,winternl}.h,
//! dlls/{advapi32/advapi32.spec,ntdll/misc.c}.
//! Copyright 2000 Juergen Schmied, 2010 Marcus Meissner, 2005 Mike McCormack,
//! 2010 Hans Leidekker for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! See Microsoft Learn's evntprov.h and evntrace.h contracts for the provider,
//! consumer and controller behavior. Guest EVENT_* and WNODE layouts are x64.

use super::{
    err, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
    ERROR_NOT_FOUND,
};
use crate::kernel32::{memory::inaccessible, threadpool::valid_callback};
use crate::types::err::{ERROR_ALREADY_EXISTS, ERROR_BAD_LENGTH, ERROR_NOT_SUPPORTED};
use crate::types::{now_filetime, LPCSTR, LPCWSTR};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::c_void;
use std::ptr::{self, null};
use std::sync::{mpsc, Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

#[path = "etw_classic.rs"]
pub(super) mod classic;

#[path = "etw_wmi.rs"]
pub(super) mod wmi;

type Guid = [u8; 16];
const NO_RESOURCES: u32 = 1450;
const ERROR_WMI_INSTANCE_NOT_FOUND: u32 = 4201;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;
const TRACE_REALTIME: u32 = 0x100;
const PROVIDER_GROUP: u32 = 0x20;
const TRACE_SET_DISALLOW_LIST: u32 = 10;
const TRACE_RAW_TIMESTAMP: u32 = 0x1000;
const TRACE_EVENT_RECORD: u32 = 0x1000_0000;
const PROPERTY_SIZE: usize = 120;
const EVENT_HEADER_SIZE: usize = 80;
const ACTIVITY_ID: usize = 0x1710; // TEB64.ActivityId
const MAX_PROVIDERS: usize = 1024;
const MAX_PAYLOAD: usize = u16::MAX as usize - EVENT_HEADER_SIZE;

unsafe fn read<T: Copy>(data: *const u8, offset: usize) -> T {
    data.add(offset).cast::<T>().read_unaligned()
}

unsafe fn write<T: Copy>(data: *mut u8, offset: usize, value: T) {
    data.add(offset).cast::<T>().write_unaligned(value);
}

#[derive(Default, Clone, Copy)]
struct Subscription {
    level: u8,
    any: u64,
    all: u64,
    properties: u32,
    // The legacy callback sees the original flags including an explicit
    // zero, while the modern callback receives the merged keyword mask.
    classic_handle: u64,
    classic_flags: u32,
}

impl Subscription {
    fn accepts(self, level: u8, keyword: u64) -> bool {
        (self.level == 0 || level <= self.level)
            && if keyword == 0 {
                self.properties & 0x10 == 0 // EVENT_ENABLE_PROPERTY_IGNORE_KEYWORD_0
            } else {
                (self.any == 0 || self.any & keyword != 0) && self.all & keyword == self.all
            }
    }

    fn merged(self, b: Self) -> Self {
        Self {
            level: if self.level == 0 || b.level == 0 {
                0
            } else {
                self.level.max(b.level)
            },
            any: self.any | b.any,
            all: self.all & b.all,
            properties: self.properties & b.properties,
            ..Self::default()
        }
    }
}

struct Provider {
    id: Guid,
    group: Option<Guid>,
    callback: usize,
    context: usize,
    traits: Vec<u8>,
    use_types: bool,
}

struct Record {
    id: Guid,
    desc: [u8; 16],
    tid: u32,
    cpu: u8,
    time: u64,
    qpc: u64,
    activity: Guid,
    text: bool,
    classic_version: Option<u16>,
    wpp_flags: Option<u32>,
    data: Vec<u8>,
    extensions: Vec<(u16, Vec<u8>)>,
}

impl Record {
    fn size(&self) -> usize {
        EVENT_HEADER_SIZE
            + self.data.len()
            + self
                .extensions
                .iter()
                .map(|(_, data)| 16 + data.len())
                .sum::<usize>()
    }
}

#[derive(Default)]
struct Queue {
    bytes: usize,
    records: VecDeque<Arc<Record>>,
}

impl Queue {
    fn push(&mut self, record: &Arc<Record>, capacity: usize) -> bool {
        let size = record.size();
        if size + self.bytes > capacity {
            return false;
        }
        self.bytes += size;
        self.records.push_back(Arc::clone(record));
        true
    }

    fn pop(&mut self) -> Option<Arc<Record>> {
        let record = self.records.pop_front()?;
        self.bytes -= record.size();
        Some(record)
    }
}

struct Session {
    handle: u64,
    id: Guid,
    logger: u16,
    name: String,
    clock: u32,
    start: u64,
    buffer_kb: u32,
    minimum: u32,
    maximum: u32,
    flush: u32,
    lost: u32,
    rt_buffers_lost: u32,
    written: u32,
    enabled: BTreeMap<Guid, Subscription>,
    groups: BTreeMap<Guid, Subscription>,
    disallowed: BTreeSet<Guid>,
    backlog: Queue,
}

impl Session {
    // A disallow list affects only group enables. Keep each route's filters
    // separate to avoid combining one route's level with another's keywords.
    fn routes(&self, id: Guid, group: Option<Guid>) -> impl Iterator<Item = Subscription> {
        let direct = self.enabled.get(&id).copied();
        let collective = group
            .filter(|_| !self.disallowed.contains(&id))
            .and_then(|g| self.groups.get(&g).copied());
        [direct, collective].into_iter().flatten()
    }
}

struct Consumer {
    session: u64,
    events_lost: u32,
    buffers_lost: u32,
    id: u16,
    mode: u32,
    qpc: bool,
    callback: usize,
    buffer_callback: usize,
    context: u64,
    logfile: [u8; 448],
    logger_name: Vec<u8>,
    queue: Queue,
    busy: bool,
    closing: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum CallbackKind {
    Modern,
    Classic,
    ClassicInitial,
}

struct Notification {
    kind: CallbackKind,
    handle: u64,
    source: Guid,
    control: u32,
    sub: Subscription,
}

#[derive(Default)]
struct State {
    next: u64,
    wmi: wmi::Events,
    providers: BTreeMap<u64, Provider>,
    classic: BTreeMap<u64, classic::Registration>,
    sessions: BTreeMap<u64, Session>,
    consumers: BTreeMap<u64, Consumer>,
    pending: VecDeque<(Vec<Notification>, mpsc::Sender<u32>)>,
    dispatcher: bool,
    in_callback: Option<u64>,
}

impl State {
    fn handle(&mut self) -> u64 {
        self.next += 1;
        0x4554_5700_0000_0000 | self.next
    }

    fn subscriptions(&self, id: Guid) -> impl Iterator<Item = Subscription> + '_ {
        self.sessions
            .values()
            .filter_map(move |s| s.enabled.get(&id).copied())
    }

    fn has_room(&self, id: Guid, group: Option<Guid>, enabling: Option<u64>) -> bool {
        self.sessions
            .values()
            .filter(|session| {
                Some(session.handle) == enabling || session.routes(id, group).next().is_some()
            })
            .take(9)
            .count()
            <= 8
    }

    fn notification(&self, handle: u64, source: Guid, capture: bool) -> Option<Notification> {
        let provider = self.providers.get(&handle)?;
        if provider.callback == 0 {
            return None;
        }
        let merged = self
            .sessions
            .values()
            .flat_map(|session| session.routes(provider.id, provider.group))
            .reduce(Subscription::merged);
        Some(Notification {
            kind: CallbackKind::Modern,
            handle,
            source,
            control: if capture { 2 } else { merged.is_some() as u32 },
            sub: merged.unwrap_or_default(),
        })
    }

    fn notifications(&self, id: Guid, source: Guid, capture: bool) -> Vec<Notification> {
        self.providers
            .iter()
            .filter(|(_, p)| p.id == id)
            .filter_map(|(&handle, _)| self.notification(handle, source, capture))
            .collect()
    }

    fn registered(&self, include_pending: bool) -> BTreeSet<Guid> {
        let mut ids: BTreeSet<_> = self.providers.values().map(|p| p.id).collect();
        ids.extend(self.classic.values().map(|p| p.id));
        if include_pending {
            for session in self.sessions.values() {
                ids.extend(session.enabled.keys().copied());
            }
        }
        ids
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
static WAKE: Condvar = Condvar::new();
thread_local! {
    static DISPATCHING: Cell<bool> = const { Cell::new(false) };
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// A single ordered dispatcher keeps enable/disable notifications from racing.
// Recheck registration for every call. Unregister waits for any callback already
// in progress, except when that callback itself unregisters the provider.
fn dispatch() -> u32 {
    DISPATCHING.set(true);
    loop {
        let (notifications, done) = {
            let mut t = state();
            let Some(item) = t.pending.pop_front() else {
                t.dispatcher = false;
                DISPATCHING.set(false);
                return 0;
            };
            item
        };
        let mut result = 0;
        for mut n in notifications {
            let (callback, context) = {
                let mut t = state();
                let pair = match n.kind {
                    CallbackKind::Modern => {
                        t.providers.get(&n.handle).map(|p| (p.callback, p.context))
                    }
                    _ => t.classic.get(&n.handle).and_then(classic::Registration::callback),
                };
                let Some(pair) = pair else { continue };
                t.in_callback = Some(n.handle);
                pair
            };
            unsafe {
                if n.kind == CallbackKind::Modern {
                    crate::call_guest8(
                        callback,
                        n.source.as_mut_ptr() as u64,
                        n.control as u64,
                        n.sub.level as u64,
                        n.sub.any,
                        n.sub.all,
                        0,
                        context as u64,
                        0,
                    );
                } else {
                    let status = classic::invoke(&n, callback, context);
                    // A control callback's result is observable only for
                    // an already enabled provider registering itself.
                    if n.kind == CallbackKind::ClassicInitial {
                        result = status;
                    }
                }
            }
            state().in_callback = None;
            WAKE.notify_all();
        }
        let _ = done.send(result);
    }
}

fn notify(mut t: MutexGuard<'_, State>, notifications: Vec<Notification>, timeout: u32) -> u32 {
    if notifications.is_empty() {
        return 0;
    }
    let (done, wait) = mpsc::channel();
    t.pending.push_back((notifications, done));
    let launch = !t.dispatcher;
    t.dispatcher = true;
    drop(t);
    if launch && crate::thread::spawn(Box::new(dispatch), 256 * 1024, false, false).is_err() {
        // Do not strand later requests if the OS cannot create a worker.
        dispatch();
        return NO_RESOURCES;
    }
    if timeout == 0 || DISPATCHING.get() {
        return 0;
    }
    if timeout == u32::MAX {
        return wait.recv().unwrap_or(NO_RESOURCES);
    }
    match wait.recv_timeout(Duration::from_millis(timeout.into())) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => 1460, // ERROR_TIMEOUT
        Err(_) => NO_RESOURCES,
    }
}

pub unsafe extern "win64" fn EventActivityIdControl(code: u32, id: *mut u8) -> u32 {
    if id.is_null() || !(1..=5).contains(&code) {
        return ERROR_INVALID_PARAMETER;
    }
    let teb = crate::teb::current();
    let previous: Guid = crate::teb::field(teb, ACTIVITY_ID);
    match code {
        1 => write(id, 0, previous),
        2 => crate::teb::set_field(teb, ACTIVITY_ID, read::<Guid>(id, 0)),
        3 => write(id, 0, crate::misc::new_guid()),
        4 | 5 => {
            let next = if code == 4 {
                read::<Guid>(id, 0)
            } else {
                crate::misc::new_guid()
            };
            crate::teb::set_field(teb, ACTIVITY_ID, next);
            write(id, 0, previous);
        }
        _ => unreachable!(),
    }
    0
}

pub unsafe extern "win64" fn EventRegister(
    guid: *const u8,
    callback: *const c_void,
    ctx: *mut c_void,
    handle: *mut u64,
) -> u32 {
    if handle.is_null() || inaccessible(handle as usize, 8, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    handle.write_unaligned(0);
    if guid.is_null()
        || inaccessible(guid as usize, 16, false).is_some()
        || (!callback.is_null() && !valid_callback(callback as usize))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let id = read::<Guid>(guid, 0);
    let mut t = state();
    if t.providers.len() + t.classic.len() >= MAX_PROVIDERS {
        return NO_RESOURCES;
    }
    let h = t.handle();
    t.providers.insert(
        h,
        Provider {
            id,
            group: None,
            callback: callback as usize,
            context: ctx as usize,
            traits: Vec::new(),
            use_types: false,
        },
    );
    handle.write_unaligned(h);
    if !callback.is_null() {
        let sub = t.subscriptions(id).reduce(Subscription::merged);
        if let Some(sub) = sub {
            return notify(
                t,
                vec![Notification {
                    kind: CallbackKind::Modern,
                    handle: h,
                    source: [0; 16],
                    control: 1,
                    sub,
                }],
                0,
            );
        }
    }
    0
}

pub unsafe extern "win64" fn EventUnregister(handle: u64) -> u32 {
    if handle == 0 {
        return 0;
    }
    let mut t = state();
    if t.providers.remove(&handle).is_none() {
        return ERROR_INVALID_HANDLE;
    }
    while t.in_callback == Some(handle) && !DISPATCHING.get() {
        t = WAKE.wait(t).unwrap_or_else(|e| e.into_inner());
    }
    0
}

// The Provider Traits format starts with a USHORT total length, then a
// NUL-terminated UTF-8 name. Each trait starts with its own inclusive
// USHORT length and one-byte ETW_PROVIDER_TRAIT_TYPE.
fn provider_group(traits: &[u8]) -> Result<Option<Guid>, u32> {
    if traits.len() < 3 || u16::from_le_bytes([traits[0], traits[1]]) as usize != traits.len() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let end = traits[2..]
        .iter()
        .position(|&v| v == 0)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let mut group = None;
    let mut pos = end + 3;
    while pos < traits.len() {
        if traits.len() - pos < 3 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let n = u16::from_le_bytes([traits[pos], traits[pos + 1]]) as usize;
        if n < 3 || n > traits.len() - pos {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if traits[pos + 2] == 1 {
            if n != 19 || group.is_some() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            group = Some(traits[pos + 3..pos + n].try_into().unwrap());
        }
        pos += n;
    }
    Ok(group)
}

pub unsafe extern "win64" fn EventSetInformation(
    handle: u64,
    class: u32,
    info: *const c_void,
    len: u32,
) -> u32 {
    let mut t = state();
    let Some(p) = t.providers.get(&handle) else {
        return ERROR_INVALID_HANDLE;
    };
    let (id, old) = (p.id, p.group);
    // EVENT_INFO_CLASS includes EventProviderSetReserved1 before traits.
    match class {
        3 if len == 0 => {
            t.providers.get_mut(&handle).unwrap().use_types = true;
            return 0;
        }
        2 if (3..=u16::MAX as u32).contains(&len) => {}
        2 | 3 => return ERROR_INVALID_PARAMETER,
        _ => return ERROR_NOT_SUPPORTED,
    }
    let mut traits = vec![0; len as usize];
    if classic::capture(info.cast(), &mut traits).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let group = match provider_group(&traits) {
        Ok(group) => group,
        Err(e) => return e,
    };
    let notify_group = old != group
        && t.sessions.values().any(|s| {
            !s.disallowed.contains(&id)
                && [old, group]
                    .into_iter()
                    .flatten()
                    .any(|g| s.groups.contains_key(&g))
        });
    if notify_group && (t.pending.len() >= 64 || !t.has_room(id, group, None)) {
        return NO_RESOURCES;
    }
    let p = t.providers.get_mut(&handle).unwrap();
    p.traits = traits;
    p.group = group;
    p.use_types = true;
    if notify_group {
        if let Some(n) = t.notification(handle, [0; 16], false) {
            return notify(t, vec![n], 0);
        }
    }
    0
}

pub unsafe extern "win64" fn EventProviderEnabled(handle: u64, level: u8, keyword: u64) -> u8 {
    let t = state();
    let Some(p) = t.providers.get(&handle) else {
        return 0;
    };
    let enabled = t
        .sessions
        .values()
        .flat_map(|s| s.routes(p.id, p.group))
        .any(|sub| sub.accepts(level, keyword));
    enabled as u8
}

pub unsafe extern "win64" fn EventEnabled(handle: u64, descriptor: *const c_void) -> u8 {
    if descriptor.is_null() {
        return 0;
    }
    let ptr = descriptor.cast::<u8>();
    EventProviderEnabled(handle, read(ptr, 4), read(ptr, 8))
}

impl State {
    fn publish(&mut self, selected: &[u64], record: Arc<Record>) -> u32 {
        let mut result = 0;
        for handle in selected {
            let Some(session) = self.sessions.get_mut(handle) else {
                continue;
            };
            // The TraceMessage contract counts the argument bytes plus
            // 72 bytes of WPP framing. Ordinary records also include EVENT_HEADER.
            let limit = session.buffer_kb as usize * 1024;
            let message_bytes = if record.wpp_flags.is_some() {
                record.data.len()
            } else {
                record.size()
            };
            if message_bytes + 72 > limit {
                session.lost = session.lost.saturating_add(1);
                for c in self.consumers.values_mut().filter(|c| c.session == *handle && !c.closing) {
                    c.events_lost = session.lost;
                }
                result = ERROR_MORE_DATA;
                continue;
            }
            let capacity = limit * session.maximum as usize;
            let mut receiving = false;
            let mut full = false;
            for c in self
                .consumers
                .values_mut()
                .filter(|c| c.session == *handle && !c.closing)
            {
                receiving = true;
                full |= !c.queue.push(&record, capacity);
            }
            if !receiving {
                full = !session.backlog.push(&record, capacity);
            }
            if full {
                session.lost = session.lost.saturating_add(1);
                session.rt_buffers_lost = session.rt_buffers_lost.saturating_add(1);
                for c in self.consumers.values_mut().filter(|c| c.session == *handle && !c.closing) {
                    c.events_lost = session.lost;
                    c.buffers_lost = session.rt_buffers_lost;
                }
                result = 8; // ERROR_NOT_ENOUGH_MEMORY
            } else {
                // A completed record forms a ready buffer in the local queue.
                session.written = session.written.saturating_add(1);
            }
        }
        if result == 0 && !selected.is_empty() {
            self.wmi.event(&record);
        }
        WAKE.notify_all();
        result
    }
}

enum Payload {
    String(LPCWSTR),
    Descriptors(u32, *const u8),
    TraceLogging { schema: &'static [u8], data: &'static [u8] },
}

// Win32k is a session provider, not a guest-owned registration. Its identity
// cannot be unregistered or retargeted through a guessed REGHANDLE.
// Win11 26100.863 win32kfull: GUID/traits 35754a/35755a, descriptor + schema
// 354a94/354a9f, _tlgWriteTransfer 100d14 (traits, schema, then user data).
static WIN32K: LazyLock<Provider> = LazyLock::new(|| {
    let traits = b"\x28\0Win32kTraceLogging\0\x13\0\x01\x1a\x73\x50\x4f\xcf\x89\x82\x47\xb3\xe0\xdc\xe8\xc9\x04\x76\xba";
    Provider {
        id: crate::com::guid("487d6e37-1b9d-46d3-a8fd-54ce8bdf8a53").to_bytes(),
        group: provider_group(traits).expect("Win32k provider traits"),
        callback: 0,
        context: 0,
        traits: traits.to_vec(),
        use_types: true,
    }
});

pub(crate) fn trace_mixed_dpi() {
    const PRIV_TAGS: [u8; 8] = 0x0100_0000u64.to_le_bytes();
    let mut desc = [0u8; 16];
    desc[3] = 11;
    desc[4] = 5;
    desc[8..].copy_from_slice(&0x2000_0000_0000u64.to_le_bytes());
    let payload = Payload::TraceLogging {
        schema: b"\x3d\0\0SetThreadDpiAwarenessContext_ExplicitCall\0PartA_PrivTags\0\x0a",
        data: &PRIV_TAGS,
    };
    // No guest pointers. As on Windows, event loss is charged to the session
    // and does not change the syscall's return value or last error.
    unsafe { submit(None, desc, 0, 0, null(), null(), payload) };
}

unsafe fn submit(
    handle: Option<u64>,
    desc: [u8; 16],
    exclude: u64,
    flags: u32,
    activity: *const u8,
    related: *const u8,
    payload: Payload,
) -> u32 {
    let mut t = state();
    let provider = match handle {
        Some(h) => match t.providers.get(&h) {
            Some(p) => p,
            None => return ERROR_INVALID_HANDLE,
        },
        None => &*WIN32K,
    };
    let keyword = u64::from_le_bytes(desc[8..].try_into().unwrap());
    let selected: Vec<_> = t
        .sessions
        .iter()
        .filter_map(|(&h, s)| {
            (exclude & (1 << s.logger) == 0
                && s.routes(provider.id, provider.group).any(|sub| {
                    sub.accepts(desc[4], keyword)
                        && !(flags & 2 != 0 && sub.properties & 0x200 != 0)
                }))
            .then_some(h)
        })
        .collect();
    if selected.is_empty() {
        return 0;
    }
    let mut record = Record {
        id: provider.id,
        desc,
        tid: crate::teb::thread_id(),
        cpu: crate::kernel32::threads::GetCurrentProcessorNumber() as u8,
        time: now_filetime(),
        qpc: crate::kernel32::time::interrupt_time_100ns(),
        activity: if activity.is_null() {
            crate::teb::field(crate::teb::current(), ACTIVITY_ID)
        } else {
            read(activity, 0)
        },
        text: matches!(payload, Payload::String(_)),
        classic_version: None,
        wpp_flags: None,
        data: Vec::new(),
        extensions: Vec::new(),
    };
    if !related.is_null() {
        record
            .extensions
            .push((1, read::<Guid>(related, 0).to_vec()));
    }
    match payload {
        Payload::TraceLogging { schema, data } => {
            record.extensions.push((12, provider.traits.clone()));
            record.extensions.push((11, schema.to_vec()));
            record.data.extend_from_slice(data);
        }
        Payload::String(text) => {
            for n in 0..=MAX_PAYLOAD / 2 {
                if n == MAX_PAYLOAD / 2 {
                    return ERROR_ARITHMETIC_OVERFLOW;
                }
                let unit = text.add(n).read_unaligned();
                record.data.extend_from_slice(&unit.to_le_bytes());
                if unit == 0 {
                    break;
                }
            }
        }
        Payload::Descriptors(count, ptr) => {
            for i in 0..count as usize {
                let descriptor = ptr.add(i * 16);
                let data = read::<*const u8>(descriptor, 0);
                let len = read::<u32>(descriptor, 8) as usize;
                let kind = if provider.use_types {
                    read::<u8>(descriptor, 12)
                } else {
                    0
                };
                if len == 0 {
                    continue;
                }
                if len + record.size() > u16::MAX as usize {
                    return ERROR_ARITHMETIC_OVERFLOW;
                }
                if data.is_null() {
                    return ERROR_INVALID_PARAMETER;
                }
                let bytes = std::slice::from_raw_parts(data, len);
                match kind {
                    0 => record.data.extend_from_slice(bytes),
                    1 | 2 => {
                        // TraceLogging event metadata / provider traits are
                        // EVENT_HEADER_EXTENDED_DATA_ITEMs, not user payload.
                        if len < 2 || read::<u16>(data, 0) as usize > len {
                            return ERROR_INVALID_PARAMETER;
                        }
                        record
                            .extensions
                            .push((if kind == 1 { 11 } else { 12 }, bytes.to_vec()));
                    }
                    3 => return ERROR_NOT_SUPPORTED, // relogger timestamp override
                    _ => return ERROR_INVALID_PARAMETER,
                }
            }
        }
    }
    if !provider.traits.is_empty() && !record.extensions.iter().any(|(kind, _)| *kind == 12) {
        record.extensions.push((12, provider.traits.clone()));
    }
    if record.size() > u16::MAX as usize {
        return ERROR_ARITHMETIC_OVERFLOW;
    }
    t.publish(&selected, Arc::new(record))
}

pub unsafe extern "win64" fn EventWriteEx(
    handle: u64,
    descriptor: *const c_void,
    filter: u64,
    flags: u32,
    activity: *const u8,
    related: *const u8,
    count: u32,
    data: *const c_void,
) -> u32 {
    if handle == 0 {
        return ERROR_INVALID_HANDLE;
    }
    if descriptor.is_null() || count > 128 || (count != 0 && data.is_null()) || flags & !2 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    submit(
        Some(handle),
        read(descriptor.cast(), 0),
        filter,
        flags,
        activity,
        related,
        Payload::Descriptors(count, data.cast()),
    )
}

pub unsafe extern "win64" fn EventWriteTransfer(
    handle: u64,
    descriptor: *const c_void,
    activity: *const u8,
    related: *const u8,
    count: u32,
    data: *const c_void,
) -> u32 {
    EventWriteEx(handle, descriptor, 0, 0, activity, related, count, data)
}

pub unsafe extern "win64" fn EventWriteString(
    handle: u64,
    level: u8,
    keyword: u64,
    text: LPCWSTR,
) -> u32 {
    if text.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut desc = [0u8; 16];
    desc[4] = level;
    desc[8..].copy_from_slice(&keyword.to_le_bytes());
    submit(Some(handle), desc, 0, 0, null(), null(), Payload::String(text))
}

// TRACE_GUID_INFO / TRACE_PROVIDER_INSTANCE_INFO / TRACE_ENABLE_INFO
fn guid_info(t: &State, id: Guid) -> Result<Vec<u8>, u32> {
    let mut registrations: Vec<_> = t
        .providers
        .values()
        .filter(|provider| provider.id == id)
        .map(|p| (0u32, p.group))
        .chain(t.classic.values().filter(|p| p.id == id).map(|_| (1, None)))
        .collect();
    if registrations.is_empty() {
        if t.subscriptions(id).next().is_none() {
            return Err(4200); // ERROR_WMI_GUID_NOT_FOUND
        }
        registrations.push((2, None)); // TRACE_PROVIDER_FLAG_PRE_ENABLE
    }
    let mut out = vec![0u8; 8];
    out[..4].copy_from_slice(&(registrations.len() as u32).to_le_bytes());
    for (i, &(flags, group)) in registrations.iter().enumerate() {
        let subscriptions: Vec<_> = t
            .sessions
            .values()
            .filter_map(|s| {
                let mut sub = s.routes(id, group).reduce(Subscription::merged)?;
                if flags == 1 {
                    // TRACE_PROVIDER_FLAG_LEGACY sees only low keyword bits.
                    sub.any = sub.classic_flags as u64;
                    sub.all = 0;
                }
                Some((s.logger, sub))
            })
            .collect();
        let start = out.len();
        let stride = 16 + subscriptions.len() * 32;
        out.resize(start + stride, 0);
        let instance = &mut out[start..];
        if i + 1 != registrations.len() {
            instance[..4].copy_from_slice(&(stride as u32).to_le_bytes());
        }
        instance[4..8].copy_from_slice(&(subscriptions.len() as u32).to_le_bytes());
        if flags != 2 {
            instance[8..12].copy_from_slice(&std::process::id().to_le_bytes());
        }
        instance[12..16].copy_from_slice(&flags.to_le_bytes());
        for (item, (logger, sub)) in instance[16..].chunks_exact_mut(32).zip(&subscriptions) {
            item[0] = 1;
            item[4] = sub.level;
            item[6..8].copy_from_slice(&logger.to_le_bytes());
            item[8..12].copy_from_slice(&sub.properties.to_le_bytes());
            item[16..24].copy_from_slice(&sub.any.to_le_bytes());
            item[24..32].copy_from_slice(&sub.all.to_le_bytes());
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn EnumerateTraceGuidsEx(
    class: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    len: u32,
    required: *mut u32,
) -> u32 {
    if required.is_null() || (len != 0 && output.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let t = state();
    let result = match class {
        0 | 2 if input.is_null() && input_len == 0 => {
            t.registered(class == 0).into_iter().flatten().collect()
        }
        1 if !input.is_null() && input_len == 16 => match guid_info(&t, read(input, 0)) {
            Ok(v) => v,
            Err(e) => return e,
        },
        12 if input.is_null() && input_len == 0 => {
            let groups: BTreeSet<_> = t.providers.values().filter_map(|p| p.group).collect();
            groups.into_iter().flatten().collect()
        }
        0..=2 | 12 => return ERROR_INVALID_PARAMETER,
        _ => return ERROR_NOT_SUPPORTED,
    };
    drop(t);
    required.write_unaligned(result.len() as u32);
    if (len as usize) < result.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !result.is_empty() {
        ptr::copy_nonoverlapping(result.as_ptr(), output, result.len());
    }
    0
}

pub unsafe extern "win64" fn EnumerateTraceGuids(
    array: *const *mut u8,
    count: u32,
    required: *mut u32,
) -> u32 {
    if required.is_null() || (count != 0 && array.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let t = state();
    let ids = t.registered(true);
    required.write_unaligned(ids.len() as u32);
    let short = ids.len() > count as usize;
    for (i, id) in ids.into_iter().take(count as usize).enumerate() {
        let data = array.add(i).read_unaligned();
        if data.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        ptr::write_bytes(data, 0, 36);
        write(data, 0, id);
        if let Some((logger, sub)) = t
            .sessions
            .values()
            .find_map(|s| s.enabled.get(&id).map(|sub| (s.logger, sub)))
        {
            write(data, 20, logger as u32);
            write(data, 24, sub.level as u32);
            write(data, 28, sub.any as u32);
            write(data, 32, 1u8);
        }
    }
    if short {
        ERROR_MORE_DATA
    } else {
        0
    }
}

unsafe fn logger_name(name: *const u8, wide: bool) -> Result<String, u32> {
    if name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if wide {
        let mut text = Vec::new();
        for i in 0..=1024 {
            let unit = name.cast::<u16>().add(i).read_unaligned();
            if unit == 0 {
                if text.is_empty() {
                    break;
                }
                return String::from_utf16(&text).map_err(|_| ERROR_INVALID_PARAMETER);
            }
            text.push(unit);
        }
    } else {
        for i in 0..=1024 {
            if name.add(i).read() == 0 {
                if i == 0 {
                    break;
                }
                return String::from_utf8(std::slice::from_raw_parts(name, i).to_vec())
                    .map_err(|_| ERROR_INVALID_PARAMETER);
            }
        }
    }
    Err(ERROR_INVALID_PARAMETER)
}

fn encoded_name(name: &str, wide: bool) -> Vec<u8> {
    if wide {
        name.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        name.bytes().chain([0]).collect()
    }
}

struct Slots {
    size: usize,
    logger: usize,
    file: usize,
}

impl Slots {
    unsafe fn read(data: *const u8) -> Result<Self, u32> {
        if data.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let size = read::<u32>(data, 0) as usize;
        if size < PROPERTY_SIZE {
            return Err(ERROR_BAD_LENGTH);
        }
        let logger = read::<u32>(data, 116) as usize;
        let file = read::<u32>(data, 112) as usize;
        if [logger, file]
            .into_iter()
            .any(|n| n != 0 && !(PROPERTY_SIZE..size).contains(&n))
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(Self { size, logger, file })
    }

    unsafe fn fill(&self, data: *mut u8, session: &Session, wide: bool) -> Result<(), u32> {
        let text = encoded_name(&session.name, wide);
        let unit = if wide { 2 } else { 1 };
        if self.logger != 0 && self.logger + text.len() > self.size
            || self.file != 0 && self.file + unit > self.size
        {
            return Err(ERROR_MORE_DATA);
        }
        if self.logger != 0
            && self.file != 0
            && self.file < self.logger + text.len()
            && self.logger < self.file + unit
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // Leave the caller's Wnode.BufferSize and string offsets intact.
        ptr::write_bytes(data.add(4), 0, 108);
        write(data, 8, session.handle);
        write(data, 24, session.id);
        write(data, 40, session.clock);
        write(data, 44, 0x0002_0000u32); // WNODE_FLAG_TRACED_GUID
        write(data, 48, session.buffer_kb);
        write(data, 52, session.minimum);
        write(data, 56, session.maximum);
        write(data, 64, TRACE_REALTIME);
        write(data, 68, session.flush);
        let buffered = session
            .backlog
            .bytes
            .div_ceil(session.buffer_kb as usize * 1024) as u32;
        let reserved = session.minimum.max(buffered);
        write(data, 80, reserved);
        write(data, 84, reserved - buffered);
        write(data, 88, session.lost);
        write(data, 92, session.written);
        write(data, 100, session.rt_buffers_lost);
        if self.logger != 0 {
            ptr::copy_nonoverlapping(text.as_ptr(), data.add(self.logger), text.len());
        }
        if self.file != 0 {
            ptr::write_bytes(data.add(self.file), 0, unit);
        }
        Ok(())
    }
}

unsafe fn start(handle: *mut u64, name: *const u8, data: *mut u8, wide: bool) -> Result<(), u32> {
    if handle.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    handle.write_unaligned(0);
    let name = logger_name(name, wide)?;
    let slots = Slots::read(data)?;
    if slots.logger == 0 || read::<u32>(data, 44) & 0x20000 == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if read::<u32>(data, 64) != TRACE_REALTIME
        || read::<u32>(data, 72) != 0
        || read::<u32>(data, 44) & !0x20000 != 0
        || read::<u32>(data, 60) != 0
    {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if slots.file != 0 {
        if slots.file + if wide { 2 } else { 1 } > slots.size {
            return Err(ERROR_BAD_LENGTH);
        }
        let file = data.add(slots.file);
        if (wide && read::<u16>(file, 0) != 0) || (!wide && file.read() != 0) {
            return Err(ERROR_NOT_SUPPORTED);
        }
    }
    let clock = read::<u32>(data, 40).max(1);
    if clock > 2 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let mut id = read::<Guid>(data, 24);
    if id == [0; 16] {
        id = crate::misc::new_guid();
    }
    let requested = read::<u32>(data, 48);
    let buffer_kb = if requested == 0 { 64 } else { requested.max(4) };
    let minimum = read::<u32>(data, 52).max(2);
    let maximum = match read::<u32>(data, 56) {
        0 => minimum.max(8),
        value => value.max(minimum),
    };
    // Limit each local reader to 8 MiB. Do not silently shrink requests.
    if buffer_kb as u64 * maximum as u64 > 8192 {
        return Err(NO_RESOURCES);
    }
    let mut t = state();
    if t.sessions
        .values()
        .any(|s| s.name.to_uppercase() == name.to_uppercase() || s.id == id)
    {
        return Err(ERROR_ALREADY_EXISTS);
    }
    let Some(logger) = (1..=63).find(|&id| !t.sessions.values().any(|s| s.logger == id)) else {
        return Err(NO_RESOURCES);
    };
    let h = t.handle();
    let session = Session {
        handle: h,
        id,
        logger,
        name,
        clock,
        start: now_filetime(),
        buffer_kb,
        minimum,
        maximum,
        flush: read::<u32>(data, 68).max(1),
        lost: 0,
        rt_buffers_lost: 0,
        written: 0,
        enabled: BTreeMap::new(),
        groups: BTreeMap::new(),
        disallowed: BTreeSet::new(),
        backlog: Queue::default(),
    };
    slots.fill(data, &session, wide).map_err(|e| {
        if e == ERROR_MORE_DATA {
            ERROR_BAD_LENGTH
        } else {
            e
        }
    })?;
    t.sessions.insert(h, session);
    handle.write_unaligned(h);
    Ok(())
}

pub unsafe extern "win64" fn StartTraceW(
    handle: *mut u64,
    name: LPCWSTR,
    properties: *mut u8,
) -> u32 {
    start(handle, name.cast(), properties, true)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn StartTraceA(
    handle: *mut u64,
    name: LPCSTR,
    properties: *mut u8,
) -> u32 {
    start(handle, name, properties, false).err().unwrap_or(0)
}

fn session_by_name(t: &State, name: &str) -> Result<u64, u32> {
    let folded = name.to_uppercase();
    t.sessions
        .iter()
        .find_map(|(&id, s)| (s.name.to_uppercase() == folded).then_some(id))
        .ok_or(ERROR_WMI_INSTANCE_NOT_FOUND)
}

unsafe fn control(
    mut handle: u64,
    name: *const u8,
    data: *mut u8,
    code: u32,
    wide: bool,
) -> Result<(), u32> {
    if code > 3 || (handle == 0 && name.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let slots = Slots::read(data)?;
    let mut t = state();
    if !name.is_null() {
        handle = session_by_name(&t, &logger_name(name, wide)?)?;
    }
    let session = t
        .sessions
        .get_mut(&handle)
        .ok_or(ERROR_WMI_INSTANCE_NOT_FOUND)?;
    if code == 2 {
        // This backend has only a real-time destination. Turning it off
        // requires a different sink, which must not be silently ignored.
        let max = read::<u32>(data, 56);
        let mode = read::<u32>(data, 64);
        let flush = read::<u32>(data, 68);
        let flags = read::<u32>(data, 44);
        if flags & 0x20000 == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if mode != TRACE_REALTIME
            || read::<u32>(data, 72) != 0
            || slots.file != 0
            || flags & !0x20000 != 0
        {
            log::warn!("UpdateTrace: only real-time sessions without file or system logging can be updated");
            return Err(ERROR_NOT_SUPPORTED);
        }
        let old = (session.maximum, session.flush);
        if max != 0 {
            if max < session.minimum || max as u64 * session.buffer_kb as u64 > 8192 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            session.maximum = max;
        }
        if flush != 0 {
            session.flush = flush;
        }
        if let Err(error) = slots.fill(data, session, wide) {
            (session.maximum, session.flush) = old;
            return Err(if error == ERROR_MORE_DATA {
                ERROR_BAD_LENGTH
            } else {
                error
            });
        }
        return Ok(());
    }
    let result = slots.fill(data, session, wide);
    if code == 1 {
        let stopped = t.sessions.remove(&handle).unwrap();
        let mut callbacks = Vec::new();
        for (&handle, p) in &t.providers {
            if stopped.routes(p.id, p.group).next().is_some() {
                callbacks.extend(t.notification(handle, [0; 16], false));
            }
        }
        for (&id, &sub) in &stopped.enabled {
            callbacks.extend(t.classic_notifications(id, sub, false));
        }
        WAKE.notify_all();
        let status = notify(t, callbacks, u32::MAX);
        if status != 0 {
            return Err(status);
        }
    } else if code == 3 {
        // Local records are committed as soon as EventWrite returns.
        WAKE.notify_all();
    }
    result
}

pub unsafe extern "win64" fn ControlTraceW(
    handle: u64,
    name: LPCWSTR,
    properties: *mut u8,
    code: u32,
) -> u32 {
    control(handle, name.cast(), properties, code, true)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn ControlTraceA(
    handle: u64,
    name: LPCSTR,
    properties: *mut u8,
    code: u32,
) -> u32 {
    control(handle, name, properties, code, false)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn QueryTraceW(handle: u64, name: LPCWSTR, properties: *mut u8) -> u32 {
    ControlTraceW(handle, name, properties, 0)
}

pub unsafe extern "win64" fn QueryTraceA(handle: u64, name: LPCSTR, properties: *mut u8) -> u32 {
    ControlTraceA(handle, name, properties, 0)
}

// UpdateTrace is the original controller spelling for
// ControlTrace(EVENT_TRACE_CONTROL_UPDATE), with the same property block.
pub unsafe extern "win64" fn UpdateTraceW(handle: u64, name: LPCWSTR, properties: *mut u8) -> u32 {
    ControlTraceW(handle, name, properties, 2)
}

pub unsafe extern "win64" fn UpdateTraceA(handle: u64, name: LPCSTR, properties: *mut u8) -> u32 {
    ControlTraceA(handle, name, properties, 2)
}

pub unsafe extern "win64" fn StopTraceW(handle: u64, name: LPCWSTR, properties: *mut u8) -> u32 {
    ControlTraceW(handle, name, properties, 1)
}

pub unsafe extern "win64" fn StopTraceA(handle: u64, name: LPCSTR, properties: *mut u8) -> u32 {
    ControlTraceA(handle, name, properties, 1)
}

pub unsafe extern "win64" fn FlushTraceW(handle: u64, name: LPCWSTR, properties: *mut u8) -> u32 {
    ControlTraceW(handle, name, properties, 3)
}

pub unsafe extern "win64" fn FlushTraceA(handle: u64, name: LPCSTR, properties: *mut u8) -> u32 {
    ControlTraceA(handle, name, properties, 3)
}

unsafe fn query_all(array: *const *mut u8, count: u32, required: *mut u32, wide: bool) -> u32 {
    if required.is_null() || array.is_null() || count == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let t = state();
    required.write_unaligned(t.sessions.len() as u32);
    for (i, session) in t.sessions.values().take(count as usize).enumerate() {
        let data = array.add(i).read_unaligned();
        if let Err(e) = Slots::read(data).and_then(|slots| slots.fill(data, session, wide)) {
            return e;
        }
    }
    if t.sessions.len() > count as usize {
        ERROR_MORE_DATA
    } else {
        0
    }
}

pub unsafe extern "win64" fn QueryAllTracesW(
    array: *const *mut u8,
    count: u32,
    required: *mut u32,
) -> u32 {
    query_all(array, count, required, true)
}

pub unsafe extern "win64" fn QueryAllTracesA(
    array: *const *mut u8,
    count: u32,
    required: *mut u32,
) -> u32 {
    query_all(array, count, required, false)
}

fn configure_group(
    mut t: MutexGuard<'_, State>,
    handle: u64,
    id: Guid,
    control: u32,
    mut sub: Subscription,
    source: Guid,
    timeout: u32,
) -> u32 {
    let session = &t.sessions[&handle];
    let members: Vec<_> = t
        .providers
        .iter()
        .filter(|(_, p)| p.group == Some(id) && !session.disallowed.contains(&p.id))
        .map(|(&h, p)| (h, p.id))
        .collect();
    if control == 1 {
        if !session.groups.contains_key(&id)
            && (session.groups.len() >= MAX_PROVIDERS
                || t.sessions
                    .values()
                    .filter(|s| s.groups.contains_key(&id))
                    .count()
                    >= 8)
        {
            return NO_RESOURCES;
        }
        if (WIN32K.group == Some(id)
            && !session.disallowed.contains(&WIN32K.id)
            && !t.has_room(WIN32K.id, Some(id), Some(handle)))
            || members
            .iter()
            .any(|(_, provider)| !t.has_room(*provider, Some(id), Some(handle)))
        {
            return NO_RESOURCES;
        }
        if sub.any == 0 {
            sub.any = u64::MAX;
        }
        t.sessions.get_mut(&handle).unwrap().groups.insert(id, sub);
    } else if !session.groups.contains_key(&id) {
        return ERROR_NOT_FOUND;
    } else if control == 0 {
        t.sessions.get_mut(&handle).unwrap().groups.remove(&id);
    }
    let notifications = members
        .into_iter()
        .filter_map(|(registration, _)| t.notification(registration, source, control == 2))
        .collect();
    notify(t, notifications, timeout)
}

pub unsafe extern "win64" fn TraceSetInformation(
    handle: u64,
    class: u32,
    info: *const u8,
    len: u32,
) -> u32 {
    if class != TRACE_SET_DISALLOW_LIST {
        log::warn!("TraceSetInformation: unsupported trace information class {class}");
        return ERROR_NOT_SUPPORTED;
    }
    if len % 16 != 0 || handle == 0 || (len != 0 && info.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if len as usize / 16 > MAX_PROVIDERS {
        return NO_RESOURCES;
    }
    let mut bytes = vec![0; len as usize];
    if classic::capture(info, &mut bytes).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let excluded: BTreeSet<Guid> = bytes
        .chunks_exact(16)
        .map(|chunk| chunk.try_into().unwrap())
        .collect();
    let mut t = state();
    let Some(session) = t.sessions.get(&handle) else {
        return ERROR_INVALID_HANDLE;
    };
    if t.pending.len() >= 64 {
        return NO_RESOURCES;
    }
    let mut changed = Vec::new();
    if WIN32K.group.is_some_and(|g| session.groups.contains_key(&g))
        && session.disallowed.contains(&WIN32K.id)
        && !excluded.contains(&WIN32K.id)
        && !t.has_room(WIN32K.id, WIN32K.group, Some(handle))
    {
        return NO_RESOURCES;
    }
    for (&registration, provider) in &t.providers {
        let Some(group) = provider.group else {
            continue;
        };
        if !session.groups.contains_key(&group)
            || session.disallowed.contains(&provider.id) == excluded.contains(&provider.id)
        {
            continue;
        }
        if !excluded.contains(&provider.id)
            && !t.has_room(provider.id, provider.group, Some(handle))
        {
            return NO_RESOURCES;
        }
        changed.push(registration);
    }
    t.sessions.get_mut(&handle).unwrap().disallowed = excluded;
    let notifications = changed
        .into_iter()
        .filter_map(|reg| t.notification(reg, [0; 16], false))
        .collect();
    notify(t, notifications, u32::MAX)
}

const TRACE_GUID_QUERY_LIST: u32 = 0;
const TRACE_GUID_QUERY_PROCESS: u32 = 2;
const TRACE_VERSION_INFO_CLASS: u32 = 11;
const TRACE_GROUP_QUERY_LIST: u32 = 12;
const TRACE_DISALLOW_LIST_QUERY: u32 = 14;
const ETW_QUERY_PARTITION_INFORMATION: u32 = 1;

pub(crate) unsafe fn trace_query_information(
    handle: u64,
    class: u32,
    info: *mut u8,
    len: u32,
    ret_len: *mut u32,
) -> u32 {
    if (!ret_len.is_null() && inaccessible(ret_len as usize, 4, true).is_some())
        || (len != 0 && (info.is_null() || inaccessible(info as usize, len as usize, true).is_some()))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let t = state();
    let result: Vec<u8> = match class {
        TRACE_GUID_QUERY_LIST | TRACE_GUID_QUERY_PROCESS => t
            .registered(class == TRACE_GUID_QUERY_LIST)
            .into_iter()
            .flatten()
            .collect(),
        TRACE_VERSION_INFO_CLASS => {
            // TRACE_VERSION_INFO { UINT EtwTraceProcessingVersion; UINT Reserved; } (8 bytes)
            let mut v = [0u8; 8];
            v[0..4].copy_from_slice(&1u32.to_le_bytes());
            v.to_vec()
        }
        TRACE_GROUP_QUERY_LIST => {
            let groups: BTreeSet<_> = t.providers.values().filter_map(|p| p.group).collect();
            groups.into_iter().flatten().collect()
        }
        TRACE_DISALLOW_LIST_QUERY => {
            let Some(session) = t.sessions.get(&handle) else {
                return ERROR_INVALID_HANDLE;
            };
            session.disallowed.iter().copied().flatten().collect()
        }
        _ => return ERROR_NOT_SUPPORTED,
    };
    drop(t);
    if !ret_len.is_null() {
        ret_len.write_unaligned(result.len() as u32);
    }
    if (len as usize) < result.len() {
        return ERROR_BAD_LENGTH;
    }
    if !result.is_empty() {
        ptr::copy_nonoverlapping(result.as_ptr(), info, result.len());
    }
    0
}

pub(crate) unsafe fn query_trace_processing_handle(
    handle: u64,
    class: u32,
    in_buf: *const u8,
    in_len: u32,
    out_buf: *mut u8,
    out_len: u32,
    ret_len: *mut u32,
) -> u32 {
    if (!ret_len.is_null() && inaccessible(ret_len as usize, 4, true).is_some())
        || (in_len != 0
            && (in_buf.is_null() || inaccessible(in_buf as usize, in_len as usize, false).is_some()))
        || (out_len != 0
            && (out_buf.is_null()
                || inaccessible(out_buf as usize, out_len as usize, true).is_some()))
    {
        return ERROR_INVALID_PARAMETER;
    }
    if handle == 0 || handle == u64::MAX {
        return ERROR_INVALID_HANDLE;
    }
    {
        let t = state();
        let Some(consumer) = t.consumers.get(&handle) else {
            return ERROR_INVALID_HANDLE;
        };
        if consumer.closing {
            return ERROR_INVALID_HANDLE;
        }
    }
    if class != ETW_QUERY_PARTITION_INFORMATION || in_len != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    // ETW_TRACE_PARTITION_INFORMATION (48 bytes on Win64):
    //   [0..16]  GUID PartitionId
    //   [16..32] GUID ParentId (zero for host/local partition)
    //   [32..40] LONG64 QpcOffsetFromRoot (0)
    //   [40..44] ULONG PartitionType (1 = host/local partition)
    //   [44..48] padding
    const SIZE: usize = 48;
    if !ret_len.is_null() {
        ret_len.write_unaligned(SIZE as u32);
    }
    if (out_len as usize) < SIZE || out_buf.is_null() {
        return ERROR_BAD_LENGTH;
    }
    let mut part = [0u8; SIZE];
    part[0..16].copy_from_slice(&[
        0x50, 0x46, 0x45, 0x54, 0x57, 0x4c, 0x4f, 0x43, 0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01,
    ]);
    part[40..44].copy_from_slice(&1u32.to_le_bytes());
    ptr::copy_nonoverlapping(part.as_ptr(), out_buf, SIZE);
    0
}

unsafe fn configure(
    handle: u64,
    provider: *const u8,
    control: u32,
    mut sub: Subscription,
    source: Guid,
    timeout: u32,
) -> u32 {
    if provider.is_null() || control > 2 || handle == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if sub.properties & !(0x10 | 0x200 | PROVIDER_GROUP) != 0 {
        return ERROR_NOT_SUPPORTED;
    }
    let id = read::<Guid>(provider, 0);
    let mut t = state();
    if !t.sessions.contains_key(&handle) {
        return ERROR_INVALID_HANDLE;
    }
    if t.pending.len() >= 64 {
        return NO_RESOURCES;
    }
    if sub.properties & PROVIDER_GROUP != 0 {
        return configure_group(t, handle, id, control, sub, source, timeout);
    }
    let count = t.subscriptions(id).count();
    if control == 1 {
        if (id == WIN32K.id && !t.has_room(id, WIN32K.group, Some(handle)))
            || t.providers
            .values()
            .filter(|p| p.id == id)
            .any(|p| !t.has_room(id, p.group, Some(handle)))
        {
            return NO_RESOURCES;
        }
        sub.classic_handle = t.sessions[&handle]
            .enabled
            .get(&id)
            .map(|previous| previous.classic_handle)
            .unwrap_or_else(|| t.handle());
        sub.classic_flags = sub.any as u32;
    }
    let session = t.sessions.get_mut(&handle).unwrap();
    match control {
        0 => {
            let Some(previous) = session.enabled.remove(&id) else {
                return ERROR_NOT_FOUND;
            };
            sub = previous;
        }
        1 => {
            if !session.enabled.contains_key(&id)
                && (count >= 8 || session.enabled.len() >= MAX_PROVIDERS)
            {
                return NO_RESOURCES;
            }
            if sub.any == 0 {
                sub.any = u64::MAX;
            }
            session.enabled.insert(id, sub);
        }
        _ => {
            if !session.enabled.contains_key(&id) {
                return ERROR_NOT_FOUND;
            }
        }
    }
    let mut callbacks = t.notifications(id, source, control == 2);
    if control != 2 {
        callbacks.extend(t.classic_notifications(id, sub, control == 1));
    }
    notify(t, callbacks, timeout)
}

pub unsafe extern "win64" fn EnableTraceEx2(
    handle: u64,
    provider: *const u8,
    control: u32,
    level: u8,
    any: u64,
    all: u64,
    timeout: u32,
    params: *const u8,
) -> u32 {
    let mut sub = Subscription {
        level,
        any,
        all,
        properties: 0,
        ..Subscription::default()
    };
    let mut source = [0; 16];
    if !params.is_null() {
        let version = read::<u32>(params, 0);
        if !(1..=2).contains(&version) {
            return ERROR_INVALID_PARAMETER;
        }
        if read::<u32>(params, 8) != 0
            || read::<usize>(params, 32) != 0
            || (version == 2 && read::<u32>(params, 40) != 0)
        {
            return ERROR_NOT_SUPPORTED;
        }
        sub.properties = read(params, 4);
        source = read(params, 12);
    }
    configure(handle, provider, control, sub, source, timeout)
}

pub unsafe extern "win64" fn EnableTraceEx(
    provider: *const u8,
    source: *const u8,
    handle: u64,
    enable: u32,
    level: u8,
    any: u64,
    all: u64,
    properties: u32,
    filter: *const u8,
) -> u32 {
    if !filter.is_null() {
        return ERROR_NOT_SUPPORTED;
    }
    if enable > 1 {
        return ERROR_INVALID_PARAMETER;
    }
    let source = if source.is_null() {
        [0; 16]
    } else {
        read(source, 0)
    };
    configure(
        handle,
        provider,
        enable,
        Subscription {
            level,
            any,
            all,
            properties,
            ..Subscription::default()
        },
        source,
        0,
    )
}

pub unsafe extern "win64" fn EnableTrace(
    enable: u32,
    flags: u32,
    level: u32,
    provider: *const u8,
    handle: u64,
) -> u32 {
    if level > u8::MAX as u32 {
        return ERROR_INVALID_PARAMETER;
    }
    EnableTraceEx(
        provider,
        null(),
        handle,
        enable,
        level as u8,
        flags as u64,
        0,
        0,
        null(),
    )
}

unsafe fn open(data: *mut u8, wide: bool) -> Result<u64, u32> {
    if data.is_null() || inaccessible(data as usize, 448, true).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mode: u32 = read(data, 28);
    let logger: *const u8 = read(data, 8);
    if read::<usize>(data, 0) != 0 {
        return Err(if logger.is_null() {
            ERROR_NOT_SUPPORTED
        } else {
            ERROR_INVALID_PARAMETER
        });
    }
    let name = logger_name(logger, wide)?;
    let callback = read::<usize>(data, 424);
    let buffer_callback = read::<usize>(data, 400);
    let context = read::<u64>(data, 440);
    if mode & TRACE_REALTIME == 0
        || mode & !(TRACE_REALTIME | TRACE_RAW_TIMESTAMP | TRACE_EVENT_RECORD) != 0
        || (callback == 0 && buffer_callback == 0)
        || (callback != 0 && !valid_callback(callback))
        || (buffer_callback != 0 && !valid_callback(buffer_callback))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Retain a private copy. Neither the original EVENT_TRACE_LOGFILE nor
    // its caller-supplied strings need to outlive this call.
    let mut logfile = [0u8; 448];
    let local = logfile.as_mut_ptr();
    write(local, 28, mode);
    write(local, 400, buffer_callback);
    write(local, 424, callback);
    write(local, 440, context);
    let header = local.add(120);
    let version = crate::kernel32::sysinfo::GetVersion();
    write(header, 4, version & 0xffff);
    write(header, 8, version >> 16);
    write(
        header,
        12,
        crate::kernel32::sysinfo::GetActiveProcessorCount(u16::MAX),
    );
    write(header, 32, TRACE_REALTIME);
    write(header, 44, 8u32);
    crate::kernel32::time::GetTimeZoneInformation(header.add(72));
    write(
        header,
        248,
        now_filetime().saturating_sub(crate::kernel32::time::interrupt_time_100ns()),
    );
    write(header, 256, crate::kernel32::time::QPC_FREQUENCY);
    let mut t = state();
    if t.consumers.len() >= 64 {
        return Err(NO_RESOURCES);
    }
    let handle = session_by_name(&t, &name)?;
    let session = t.sessions.get_mut(&handle).unwrap();
    if mode & TRACE_EVENT_RECORD == 0
        && session
            .backlog
            .records
            .iter()
            .any(|r| r.wpp_flags.is_some())
    {
        log::warn!("OpenTrace: WPP backlog requires PROCESS_TRACE_MODE_EVENT_RECORD");
        return Err(ERROR_NOT_SUPPORTED);
    }
    write(header, 0, session.buffer_kb * 1024);
    write(header, 36, session.written);
    write(header, 48, session.lost);
    write(header, 264, session.start);
    write(header, 272, session.clock);
    write(header, 276, session.rt_buffers_lost);
    write(local, 408, session.buffer_kb * 1024);
    write(local, 416, session.lost);
    ptr::copy_nonoverlapping(local.add(16), data.add(16), 432);
    let consumer = Consumer {
        session: handle,
        events_lost: session.lost,
        buffers_lost: session.rt_buffers_lost,
        id: session.logger,
        mode,
        qpc: session.clock == 1,
        callback,
        buffer_callback,
        context,
        logfile,
        logger_name: encoded_name(&session.name, wide),
        queue: std::mem::take(&mut session.backlog),
        busy: false,
        closing: false,
    };
    let id = t.handle();
    t.consumers.insert(id, consumer);
    Ok(id)
}

// Keep the final counters on the reader: it can outlive a stopped session.
pub(crate) fn query_realtime_consumer(handle: u64) -> Result<(u32, u32), u32> {
    let t = state();
    let c = t.consumers.get(&handle).ok_or(ERROR_INVALID_HANDLE)?;
    if c.closing || c.mode & TRACE_REALTIME == 0 {
        return Err(ERROR_INVALID_HANDLE);
    }
    Ok((c.events_lost, c.buffers_lost))
}

pub unsafe extern "win64" fn OpenTraceW(data: *mut u8) -> u64 {
    open(data, true).unwrap_or_else(|e| err(e, u64::MAX))
}

pub unsafe extern "win64" fn OpenTraceA(data: *mut u8) -> u64 {
    open(data, false).unwrap_or_else(|e| err(e, u64::MAX))
}

pub unsafe extern "win64" fn CloseTrace(handle: u64) -> u32 {
    let mut t = state();
    let Some(consumer) = t.consumers.get_mut(&handle) else {
        return ERROR_INVALID_HANDLE;
    };
    if consumer.closing {
        return ERROR_INVALID_HANDLE;
    }
    if consumer.busy {
        consumer.closing = true;
        WAKE.notify_all();
        return 7007; // ERROR_CTX_CLOSE_PENDING: drain what is already queued.
    }
    t.consumers.remove(&handle);
    if t.consumers.is_empty() {
        t.wmi.close_readers();
    }
    0
}

struct Delivery {
    logger: u16,
    mode: u32,
    time: u64,
    callback: usize,
    buffer_callback: usize,
    context: u64,
    logfile: [u8; 448],
    name: Vec<u8>,
}

impl Consumer {
    unsafe fn delivery(&mut self, record: &Record) -> Delivery {
        let time = if self.qpc && self.mode & TRACE_RAW_TIMESTAMP != 0 {
            record.qpc
        } else {
            record.time
        };
        let data = self.logfile.as_mut_ptr();
        write(data, 16, time);
        write(data, 24, read::<u32>(data, 24).saturating_add(1));
        write(data, 412, 72u32 + record.size() as u32);
        Delivery {
            logger: self.id,
            mode: self.mode,
            time,
            callback: self.callback,
            buffer_callback: self.buffer_callback,
            context: self.context,
            logfile: self.logfile,
            name: self.logger_name.clone(),
        }
    }
}

// Keep all storage alive and mutable throughout both callbacks. A guest may
// alter the event it receives without affecting another consumer's data.
unsafe fn deliver(mut d: Delivery, r: &Record) -> bool {
    let mut data = r.data.clone();
    let payload = if data.is_empty() {
        ptr::null_mut()
    } else {
        data.as_mut_ptr()
    };
    let file = d.logfile.as_mut_ptr();
    let pid = if r
        .wpp_flags
        .is_none_or(|flags| flags & classic::WPP_SYSTEMINFO != 0)
    {
        std::process::id()
    } else {
        0
    };
    let time = if r
        .wpp_flags
        .is_none_or(|flags| flags & classic::WPP_TIMESTAMP != 0)
    {
        d.time
    } else {
        0
    };
    write(file, 8, d.name.as_mut_ptr());
    let legacy = file.add(32);
    write(legacy, 0, (48 + data.len()) as u16);
    write(legacy, 4, r.desc[5]); // EVENT_TRACE_HEADER.Class.Type = Opcode
    write(legacy, 5, r.desc[4]);
    write(legacy, 6, r.classic_version.unwrap_or(r.desc[2] as u16));
    write(legacy, 8, r.tid);
    write(legacy, 12, pid);
    write(legacy, 16, time);
    write(legacy, 24, r.id);
    // The EVENT_TRACE instance tuple has the same wire layout as
    // EVENT_EXTENDED_ITEM_INSTANCE in an EVENT_RECORD.
    if let Some((_, instance)) = r.extensions.iter().find(|(tag, _)| *tag == 4) {
        ptr::copy_nonoverlapping(instance.as_ptr(), legacy.add(48), 24);
    }
    write(legacy, 72, payload);
    write(legacy, 80, data.len() as u32);
    write(legacy, 84, r.cpu);
    write(legacy, 86, d.logger);
    if d.callback != 0 && d.mode & TRACE_EVENT_RECORD != 0 {
        let mut extensions = r.extensions.clone();
        let mut extra = vec![[0u8; 16]; extensions.len()];
        for (item, (kind, bytes)) in extra.iter_mut().zip(&mut extensions) {
            let item = item.as_mut_ptr();
            write(item, 2, *kind);
            write(item, 6, bytes.len() as u16);
            write(item, 8, bytes.as_mut_ptr());
        }
        let mut event = [0u8; 112];
        let p = event.as_mut_ptr();
        write(p, 0, r.size() as u16);
        // 64-bit header, no CPU time, optional STRING_ONLY / EXTENDED_INFO.
        write(
            p,
            4,
            0x50u16
                | (((r.classic_version.is_some() || r.wpp_flags.is_some()) as u16) << 8)
                | ((r.wpp_flags.is_some() as u16) << 3)
                | ((r.text as u16) << 2)
                | (!extra.is_empty() as u16),
        );
        write(p, 8, r.tid);
        write(p, 12, pid);
        write(p, 16, time);
        write(p, 24, r.id);
        write(p, 40, r.desc);
        write(p, 64, r.activity);
        write(p, 80, r.cpu);
        write(p, 82, d.logger);
        write(p, 84, extra.len() as u16);
        write(p, 86, data.len() as u16);
        if !extra.is_empty() {
            write(p, 88, extra.as_mut_ptr());
        }
        write(p, 96, payload);
        write(p, 104, d.context);
        crate::call_guest8(d.callback, p as u64, 0, 0, 0, 0, 0, 0, 0);
    } else if d.mode & TRACE_EVENT_RECORD == 0 {
        // A class-specific legacy callback takes precedence. Release the
        // ETW lock before guest entry so it can remove itself.
        let callback = state().wmi.class_callback(r.id).unwrap_or(d.callback);
        if valid_callback(callback) {
            crate::call_guest8(callback, legacy as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
    d.buffer_callback == 0
        || crate::call_guest8(d.buffer_callback, file as u64, 0, 0, 0, 0, 0, 0, 0) as u32 != 0
}

pub unsafe extern "win64" fn ProcessTrace(
    handles: *const u64,
    count: u32,
    start: *const u64,
    end: *const u64,
) -> u32 {
    // Real-time processing accepts exactly one reader. Multi-file merge is
    // deliberately outside the local backend.
    if handles.is_null() || count != 1 {
        return ERROR_INVALID_PARAMETER;
    }
    let handle = handles.read_unaligned();
    let first = if start.is_null() {
        0
    } else {
        start.read_unaligned()
    };
    let last = if end.is_null() {
        u64::MAX
    } else {
        end.read_unaligned()
    };
    if first > last {
        return 1901;
    } // ERROR_INVALID_TIME
    let mut t = state();
    let Some(consumer) = t.consumers.get_mut(&handle) else {
        return ERROR_INVALID_HANDLE;
    };
    if consumer.busy {
        return 170;
    } // ERROR_BUSY
    consumer.busy = true;
    let result = loop {
        // CloseTrace only marks an active reader for removal.
        let c = t.consumers.get_mut(&handle).unwrap();
        if let Some(record) = c.queue.pop() {
            if record.time < first || record.time > last {
                continue;
            }
            let d = c.delivery(&record);
            drop(t);
            let proceed = deliver(d, &record);
            t = state();
            if !proceed {
                break 1223;
            } // ERROR_CANCELLED
            continue;
        }
        let session = c.session;
        if c.closing || !t.sessions.contains_key(&session) {
            break 0;
        }
        t = WAKE.wait(t).unwrap_or_else(|e| e.into_inner());
    };
    let c = t.consumers.get_mut(&handle).unwrap();
    c.busy = false;
    if c.closing {
        t.consumers.remove(&handle);
        if t.consumers.is_empty() {
            t.wmi.close_readers();
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn etw_win64_entry_points() {
        macro_rules! check {
            ($name:ident, ($($arg:ty),*) -> $out:ty) => {{
                let f: unsafe extern "win64" fn($($arg),*) -> $out = $name;
                assert_eq!(crate::lookup("advapi32.dll", stringify!($name)), Some(f as *const ()), "{}", stringify!($name));
            }};
        }
        check!(EventActivityIdControl,(u32,*mut u8)->u32);
        check!(EventProviderEnabled,(u64,u8,u64)->u8);
        check!(EventEnabled,(u64,*const c_void)->u8);
        check!(EventRegister,(*const u8,*const c_void,*mut c_void,*mut u64)->u32);
        check!(EventSetInformation,(u64,u32,*const c_void,u32)->u32);
        check!(EventUnregister,(u64)->u32);
        check!(EventWriteEx,(u64,*const c_void,u64,u32,*const u8,*const u8,u32,*const c_void)->u32);
        check!(EventWriteString,(u64,u8,u64,LPCWSTR)->u32);
        check!(EventWriteTransfer,(u64,*const c_void,*const u8,*const u8,u32,*const c_void)->u32);
        check!(EnableTrace,(u32,u32,u32,*const u8,u64)->u32);
        check!(EnableTraceEx,(*const u8,*const u8,u64,u32,u8,u64,u64,u32,*const u8)->u32);
        check!(EnableTraceEx2,(u64,*const u8,u32,u8,u64,u64,u32,*const u8)->u32);
        check!(EnumerateTraceGuids,(*const *mut u8,u32,*mut u32)->u32);
        check!(EnumerateTraceGuidsEx,(u32,*const u8,u32,*mut u8,u32,*mut u32)->u32);
        check!(TraceSetInformation,(u64,u32,*const u8,u32)->u32);
        check!(StartTraceW,(*mut u64,LPCWSTR,*mut u8)->u32);
        check!(StartTraceA,(*mut u64,LPCSTR,*mut u8)->u32);
        check!(ControlTraceW,(u64,LPCWSTR,*mut u8,u32)->u32);
        check!(ControlTraceA,(u64,LPCSTR,*mut u8,u32)->u32);
        check!(UpdateTraceA,(u64,LPCSTR,*mut u8)->u32);
        check!(UpdateTraceW,(u64,LPCWSTR,*mut u8)->u32);
        check!(StopTraceA,(u64,LPCSTR,*mut u8)->u32);
        check!(StopTraceW,(u64,LPCWSTR,*mut u8)->u32);
        check!(QueryTraceA,(u64,LPCSTR,*mut u8)->u32);
        check!(QueryTraceW,(u64,LPCWSTR,*mut u8)->u32);
        check!(FlushTraceA,(u64,LPCSTR,*mut u8)->u32);
        check!(FlushTraceW,(u64,LPCWSTR,*mut u8)->u32);
        check!(QueryAllTracesA,(*const *mut u8,u32,*mut u32)->u32);
        check!(QueryAllTracesW,(*const *mut u8,u32,*mut u32)->u32);
        check!(OpenTraceA,(*mut u8)->u64);
        check!(OpenTraceW,(*mut u8)->u64);
        check!(ProcessTrace,(*const u64,u32,*const u64,*const u64)->u32);
        check!(CloseTrace,(u64)->u32);
    }

    #[test]
    fn activity_control_swaps_the_teb_id_and_does_not_touch_other_threads() {
        unsafe {
            let mut bytes = [0xabu8; 18];
            let id = bytes.as_mut_ptr().add(1);
            assert_eq!(EventActivityIdControl(1, id), 0);
            let mut previous = read::<Guid>(id, 0);
            assert_eq!(EventActivityIdControl(3, id), 0);
            let created = read::<Guid>(id, 0);
            assert_ne!(created, previous);
            assert_eq!(EventActivityIdControl(4, id), 0);
            assert_eq!(read::<Guid>(id, 0), previous);
            let child = std::thread::spawn(|| {
                let mut id = [0u8; 16];
                let status = EventActivityIdControl(1, id.as_mut_ptr());
                (status, id)
            })
            .join()
            .unwrap();
            assert_eq!(child, (0, [0; 16]));
            assert_eq!(EventActivityIdControl(5, id), 0);
            assert_eq!(read::<Guid>(id, 0), created);
            assert_eq!(EventActivityIdControl(1, id), 0);
            assert_ne!(read::<Guid>(id, 0), created);
            assert_eq!(EventActivityIdControl(2, previous.as_mut_ptr()), 0);
            assert_eq!(EventActivityIdControl(6, id), ERROR_INVALID_PARAMETER);
            assert_eq!(
                EventActivityIdControl(3, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((bytes[0], bytes[17]), (0xab, 0xab));
        }
    }

    unsafe fn properties(bytes: &mut [u8], buffer_kb: u32) -> *mut u8 {
        let p = bytes.as_mut_ptr().add(1);
        write(p, 0, (bytes.len() - 2) as u32);
        write(p, 44, 0x20000u32);
        write(p, 48, buffer_kb);
        write(p, 64, TRACE_REALTIME);
        write(p, 116, PROPERTY_SIZE as u32);
        p
    }

    unsafe fn register(guid: &Guid) -> u64 {
        let mut slot = [0xaau8; 10];
        let p = slot.as_mut_ptr().add(1).cast();
        assert_eq!(EventRegister(guid.as_ptr(), null(), null_mut(), p), 0);
        assert_eq!((slot[0], slot[9]), (0xaa, 0xaa));
        p.read_unaligned()
    }

    #[test]
    fn reject_invalid_provider_and_consumer_callbacks_before_registration() {
        let mut handle = u64::MAX;
        let mut logfile = [0u8; 448];
        unsafe {
            let guid = [0x26u8; 16];
            let bad = ptr::dangling::<c_void>();
            assert_eq!(
                EventRegister(guid.as_ptr(), bad, null_mut(), &mut handle),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(handle, 0);
            assert_eq!(
                EventRegister(bad.cast(), null(), null_mut(), &mut handle),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                EventRegister(guid.as_ptr(), null(), null_mut(), ptr::dangling_mut()),
                ERROR_INVALID_PARAMETER
            );
            let log = logfile.as_mut_ptr();
            write(log, 8, b"etw-invalid-callback\0".as_ptr());
            write(log, 28, TRACE_REALTIME);
            for offset in [400, 424] {
                write(log, offset, bad);
                assert_eq!(OpenTraceA(log), u64::MAX);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                write(log, offset, 0usize);
            }
        }
    }

    #[test]
    fn update_preserves_unspecified_fields_and_rolls_back_failed_name_copy() {
        unsafe {
            let mut bytes = [0u8; 258];
            let p = properties(&mut bytes, 4);
            let mut session = 0;
            let wide: Vec<_> = "ETW-UPDATE".encode_utf16().chain([0]).collect();
            assert_eq!(StartTraceA(&mut session, b"etw-update\0".as_ptr(), p), 0);
            write(p, 56, 6u32);
            write(p, 68, 4u32);
            assert_eq!(UpdateTraceA(session, null(), p), 0);
            assert_eq!((read::<u32>(p, 56), read::<u32>(p, 68)), (6, 4));
            write(p, 56, 3u32);
            write(p, 68, 0u32);
            assert_eq!(UpdateTraceW(0, wide.as_ptr(), p), 0);
            assert_eq!((read::<u32>(p, 56), read::<u32>(p, 68)), (3, 4));
            write(p, 56, 2u32);
            write(p, 68, 7u32);
            write(p, 0, 122u32);
            assert_eq!(UpdateTraceW(session, null(), p), ERROR_BAD_LENGTH);
            write(p, 0, 256u32);
            write(p, 64, 0u32);
            assert_eq!(UpdateTraceA(session, null(), p), ERROR_NOT_SUPPORTED);
            write(p, 64, TRACE_REALTIME);
            write(p, 56, 1u32);
            assert_eq!(UpdateTraceA(session, null(), p), ERROR_INVALID_PARAMETER);
            assert_eq!(QueryTraceW(session, null(), p), 0);
            assert_eq!((read::<u32>(p, 56), read::<u32>(p, 68)), (3, 4));
            assert_eq!(StopTraceW(session, null(), p), 0);
            assert_eq!(
                UpdateTraceA(session, null(), p),
                ERROR_WMI_INSTANCE_NOT_FOUND
            );
        }
    }

    fn group_traits(id: Guid) -> Vec<u8> {
        let mut traits = vec![23, 0, b'g', 0, 19, 0, 1];
        traits.extend_from_slice(&id);
        traits
    }

    #[test]
    fn group_disallow_changes_only_group_routes_without_duplicate_records() {
        unsafe {
            let id = [0x77u8; 16];
            let group = [0x88u8; 16];
            let other = [0x99u8; 16];
            let mut bytes = [0u8; 258];
            let p = properties(&mut bytes, 4);
            let mut session = 0;
            assert_eq!(StartTraceA(&mut session, b"local-group\0".as_ptr(), p), 0);
            let h = register(&id);
            let h_other = register(&other);
            let mut traits = group_traits(group);
            for provider in [h, h_other] {
                assert_eq!(
                    EventSetInformation(provider, 2, traits.as_ptr().cast(), traits.len() as u32),
                    0
                );
            }
            let mut needed = 0;
            let mut ids = [0u8; 18];
            assert_eq!(
                EnumerateTraceGuidsEx(12, null(), 0, ids.as_mut_ptr().add(1), 16, &mut needed),
                0
            );
            assert_eq!(needed, 16);
            assert_eq!(&ids[1..17], &group);
            let mut params = [0u8; 49];
            let config = params.as_mut_ptr().add(1);
            write(config, 0, 2u32);
            write(config, 4, PROVIDER_GROUP);
            assert_eq!(
                EnableTraceEx2(session, group.as_ptr(), 1, 3, 2, 0, u32::MAX, config),
                0
            );
            assert_eq!(EventProviderEnabled(h, 3, 2), 1);
            assert_eq!(EventProviderEnabled(h, 4, 2), 0);
            let mut detail = [0u8; 56];
            assert_eq!(
                EnumerateTraceGuidsEx(1, id.as_ptr(), 16, detail.as_mut_ptr(), 56, &mut needed),
                0
            );
            assert_eq!(read::<u32>(detail.as_ptr(), 32), PROVIDER_GROUP);
            assert_eq!(
                EnableTraceEx2(session, id.as_ptr(), 1, 5, 4, 0, u32::MAX, null()),
                0
            );
            assert_eq!(EventProviderEnabled(h, 5, 4), 1);
            // The direct level must not be combined with the group keyword.
            assert_eq!(EventProviderEnabled(h, 5, 2), 0);
            let text = [b'q' as u16, 0];
            assert_eq!(EventWriteString(h, 2, 6, text.as_ptr()), 0);
            assert_eq!(state().sessions[&session].backlog.records.len(), 1);
            let mut excluded = [0x52u8; 18];
            excluded[1..17].copy_from_slice(&id);
            let list = excluded.as_ptr().add(1);
            assert_eq!(
                TraceSetInformation(session, 10, list, 15),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                TraceSetInformation(session, 10, null(), 16),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                TraceSetInformation(session, 3, list, 16),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                TraceSetInformation(u64::MAX, 10, list, 16),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(EventProviderEnabled(h, 3, 2), 1);
            assert_eq!(TraceSetInformation(session, 10, list, 16), 0);
            assert_eq!(EventProviderEnabled(h, 3, 2), 0);
            assert_eq!(EventProviderEnabled(h, 5, 4), 1);
            assert_eq!(EventProviderEnabled(h_other, 3, 2), 1);
            assert_eq!(EventWriteString(h, 2, 2, text.as_ptr()), 0);
            assert_eq!(state().sessions[&session].backlog.records.len(), 1);
            assert_eq!(TraceSetInformation(session, 10, null(), 0), 0);
            assert_eq!(EventProviderEnabled(h, 3, 2), 1);
            traits[4] = 18;
            assert_eq!(
                EventSetInformation(h, 2, traits.as_ptr().cast(), 23),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(EventProviderEnabled(h, 3, 2), 1);
            assert_eq!(
                EnableTraceEx2(session, group.as_ptr(), 0, 0, 0, 0, u32::MAX, config),
                0
            );
            assert_eq!(EventProviderEnabled(h, 3, 2), 0);
            assert_eq!(EventProviderEnabled(h, 3, 4), 1);
            assert_eq!(EventProviderEnabled(h_other, 3, 2), 0);
            assert_eq!(EventUnregister(h), 0);
            assert_eq!(EventUnregister(h_other), 0);
            assert_eq!(StopTraceA(session, null(), p), 0);
        }
    }

    #[test]
    fn pre_enabled_group_membership_delivers_ordered_join_and_leave_callbacks() {
        unsafe extern "win64" fn changed(
            _: u64,
            code: u64,
            level: u64,
            any: u64,
            _: u64,
            _: u64,
            context: u64,
            _: u64,
        ) -> u64 {
            let seen = &*(context as *const Mutex<Vec<(u64, u64, u64)>>);
            seen.lock().unwrap().push((code, level, any));
            0
        }
        unsafe {
            let mut bytes = [0u8; 258];
            let p = properties(&mut bytes, 4);
            let mut session = 0;
            let group = [0x93u8; 16];
            let id = [0x94u8; 16];
            assert_eq!(
                StartTraceA(&mut session, b"local-group-pre\0".as_ptr(), p),
                0
            );
            let mut params = [0u8; 48];
            write(params.as_mut_ptr(), 0, 2u32);
            write(params.as_mut_ptr(), 4, PROVIDER_GROUP);
            assert_eq!(
                EnableTraceEx2(
                    session,
                    group.as_ptr(),
                    1,
                    4,
                    7,
                    0,
                    u32::MAX,
                    params.as_ptr()
                ),
                0
            );
            let seen = Mutex::new(Vec::<(u64, u64, u64)>::new());
            let mut provider = 0;
            assert_eq!(
                EventRegister(
                    id.as_ptr(),
                    changed as *const c_void,
                    (&seen as *const Mutex<_>).cast_mut().cast(),
                    &mut provider
                ),
                0
            );
            assert_eq!(EventProviderEnabled(provider, 2, 1), 0);
            let traits = group_traits(group);
            assert_eq!(
                EventSetInformation(provider, 2, traits.as_ptr().cast(), 23),
                0
            );
            assert_eq!(EventProviderEnabled(provider, 2, 1), 1);
            assert_eq!(TraceSetInformation(session, 10, id.as_ptr(), 16), 0);
            assert_eq!(TraceSetInformation(session, 10, null(), 0), 0);
            assert_eq!(StopTraceA(session, null(), p), 0);
            assert_eq!(EventUnregister(provider), 0);
            assert_eq!(
                seen.into_inner().unwrap(),
                vec![(1, 4, 7), (0, 0, 0), (1, 4, 7), (0, 0, 0)]
            );
        }
    }

    #[test]
    fn controller_pre_enable_queries_and_size_contracts() {
        unsafe {
            let mut block = [0u8; 258];
            let props = properties(&mut block, 4);
            let mut session = 0;
            let name = b"Local-ETW-Sizes\0";
            let wide = encoded_name("local-etw-sizes", true);
            write(props, 64, 0u32);
            assert_eq!(
                StartTraceA(&mut session, name.as_ptr(), props),
                ERROR_NOT_SUPPORTED
            );
            write(props, 64, TRACE_REALTIME);
            write(props, 0, 126u32);
            assert_eq!(
                StartTraceA(&mut session, name.as_ptr(), props),
                ERROR_BAD_LENGTH
            );
            write(props, 0, 256u32);
            assert_eq!(StartTraceA(&mut session, name.as_ptr(), props), 0);
            let mut duplicate = 0;
            assert_eq!(
                StartTraceW(&mut duplicate, wide.as_ptr().cast(), props),
                ERROR_ALREADY_EXISTS
            );
            assert_eq!(QueryTraceW(0, wide.as_ptr().cast(), props), 0);
            assert_eq!(read::<u64>(props, 8), session);
            assert_eq!(read::<u16>(props, 120), b'L' as u16);
            let mut needed = 0;
            let slots = [props];
            assert_eq!(QueryAllTracesA(slots.as_ptr(), 1, &mut needed), 0);
            assert_eq!(needed, 1);
            assert_eq!(std::slice::from_raw_parts(props.add(120), name.len()), name);
            let id = crate::misc::new_guid();
            assert_eq!(EnableTrace(1, 0x14, 3, id.as_ptr(), session), 0);
            assert_eq!(
                EnumerateTraceGuidsEx(1, id.as_ptr(), 16, null_mut(), 0, &mut needed),
                122
            );
            assert_eq!(needed, 56);
            let mut out = [0xeeu8; 58];
            let record = out.as_mut_ptr().add(1);
            assert_eq!(
                EnumerateTraceGuidsEx(1, id.as_ptr(), 16, record, 55, &mut needed),
                122
            );
            assert!(out.iter().all(|b| *b == 0xee));
            assert_eq!(
                EnumerateTraceGuidsEx(1, id.as_ptr(), 16, record, 56, &mut needed),
                0
            );
            assert_eq!(read::<u32>(record, 20), 2);
            let provider = register(&id);
            assert_eq!(
                EnumerateTraceGuidsEx(1, id.as_ptr(), 16, record, 56, &mut needed),
                0
            );
            assert_eq!(read::<u32>(record, 0), 1);
            assert_eq!(read::<u32>(record, 16), std::process::id());
            assert_eq!(read::<u32>(record, 20), 0);
            assert_eq!(read::<u8>(record, 28), 3);
            assert_eq!(read::<u64>(record, 40), 0x14);
            assert_eq!((out[0], out[57]), (0xee, 0xee));
            assert_eq!(EventProviderEnabled(provider, 3, 4), 1);
            assert_eq!(EventProviderEnabled(provider, 4, 4), 0);
            assert_eq!(EventProviderEnabled(provider, 2, 8), 0);
            assert_eq!(EventProviderEnabled(provider, 1, 0), 1);
            let mut desc = [0u8; 16];
            desc[4] = 3;
            desc[8] = 4;
            assert_eq!(EventEnabled(provider, desc.as_ptr().cast()), 1);
            let mut data = [0u8; 17];
            let descriptor = data.as_mut_ptr().add(1);
            let payload = [0x7au8; 4096];
            write(descriptor, 0, payload.as_ptr());
            write(descriptor, 8, u32::MAX);
            assert_eq!(
                EventWriteTransfer(
                    provider,
                    desc.as_ptr().cast(),
                    null(),
                    null(),
                    1,
                    descriptor.cast()
                ),
                534
            );
            write(descriptor, 8, 4096u32);
            assert_eq!(
                EventWriteEx(
                    provider,
                    desc.as_ptr().cast(),
                    0,
                    0,
                    null(),
                    null(),
                    1,
                    descriptor.cast()
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(read::<u32>(props, 88), 1);
            assert_eq!(EnableTrace(0, 0, 0, id.as_ptr(), session), 0);
            assert_eq!(EventProviderEnabled(provider, 1, 0), 0);
            assert_eq!(StopTraceA(session, null(), props), 0);
            assert_eq!(
                QueryTraceA(session, null(), props),
                ERROR_WMI_INSTANCE_NOT_FOUND
            );
            assert_eq!(EventUnregister(provider), 0);
            assert_eq!(EventUnregister(provider), ERROR_INVALID_HANDLE);
            assert_eq!(
                EventWriteString(provider, 0, 0, [0u16].as_ptr()),
                ERROR_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn enable_callback_updates_are_ordered_and_may_reenter_provider_apis() {
        unsafe extern "win64" fn callback(
            source: u64,
            control: u64,
            level: u64,
            any: u64,
            all: u64,
            filter: u64,
            ctx: u64,
            _: u64,
        ) -> u64 {
            let observed = &*(ctx as *const AtomicU64);
            let mut bits = 0;
            let mut count = 0;
            if EnumerateTraceGuids(null(), 0, &mut count) == ERROR_MORE_DATA && count > 0 {
                bits |= 1;
            }
            if control == 1
                && level == 4
                && any == 7
                && all == 2
                && filter == 0
                && read::<Guid>(source as *const u8, 0) == [0x55; 16]
            {
                bits |= 2;
            }
            if control == 2 {
                bits |= 4;
            }
            if control == 0 {
                bits |= 8;
            }
            observed.fetch_or(bits, Ordering::SeqCst);
            0
        }
        unsafe {
            let mut block = [0u8; 258];
            let props = properties(&mut block, 64);
            let mut session = 0;
            let name = b"Local-ETW-Enable\0";
            assert_eq!(StartTraceA(&mut session, name.as_ptr(), props), 0);
            let guid = crate::misc::new_guid();
            let mut provider = 0;
            let observed = AtomicU64::new(0);
            assert_eq!(
                EventRegister(
                    guid.as_ptr(),
                    callback as *const c_void,
                    ptr::addr_of!(observed).cast_mut().cast(),
                    &mut provider
                ),
                0
            );
            let mut params = [0u8; 49];
            let p = params.as_mut_ptr().add(1);
            write(p, 0, 2u32);
            write(p, 12, [0x55u8; 16]);
            write(p, 40, 1u32);
            assert_eq!(
                EnableTraceEx2(session, guid.as_ptr(), 1, 4, 7, 2, 5000, p),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(observed.load(Ordering::SeqCst), 0);
            write(p, 40, 0u32);
            assert_eq!(
                EnableTraceEx2(session, guid.as_ptr(), 1, 4, 7, 2, 5000, p),
                0
            );
            assert_eq!(observed.load(Ordering::SeqCst), 3);
            assert_eq!(EventProviderEnabled(provider, 2, 1), 0);
            assert_eq!(EventProviderEnabled(provider, 2, 3), 1);
            assert_eq!(
                EnableTraceEx2(session, guid.as_ptr(), 2, 4, 7, 2, u32::MAX, p),
                0
            );
            assert_eq!(observed.load(Ordering::SeqCst), 7);
            assert_eq!(StopTraceA(session, null(), props), 0);
            assert_eq!(observed.load(Ordering::SeqCst), 15);
            assert_eq!(EventUnregister(provider), 0);
        }
    }

    #[derive(Default)]
    struct Capture {
        ids: Vec<Guid>,
        flags: Vec<u16>,
        contents: Vec<Vec<u8>>,
        other: Vec<(u16, Vec<u8>)>,
        times: Vec<u64>,
    }

    unsafe extern "win64" fn record_callback(
        record: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = record as *const u8;
        let seen = &mut *read::<*mut Capture>(p, 104);
        seen.ids.push(read(p, 64));
        seen.flags.push(read(p, 4));
        seen.times.push(read(p, 16));
        let n = read::<u16>(p, 86) as usize;
        let bytes = if n == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(read::<*const u8>(p, 96), n).to_vec()
        };
        seen.contents.push(bytes);
        let items = read::<*const u8>(p, 88);
        for i in 0..read::<u16>(p, 84) as usize {
            let item = items.add(i * 16);
            let n = read::<u16>(item, 6) as usize;
            seen.other.push((
                read(item, 2),
                std::slice::from_raw_parts(read::<*const u8>(item, 8), n).to_vec(),
            ));
        }
        0
    }

    #[test]
    fn mixed_dpi_routes_once_per_session_across_independent_enables() {
        unsafe {
            let mut buf = [0u8; 258];
            let props = properties(&mut buf, 64);
            let mut h = 0;
            let name = encoded_name("ETW-mixed-dpi", true);
            assert_eq!(StartTraceW(&mut h, name.as_ptr().cast(), props), 0);
            let keyword = 0x2000_0000_0000;
            let provider = WIN32K.id;
            let group = crate::com::guid("4f50731a-89cf-4782-b3e0-dce8c90476ba").to_bytes();
            assert_eq!(EnableTraceEx(provider.as_ptr(), null(), h, 1, 4, keyword, 0, 0, null()), 0);
            assert_eq!(EnableTraceEx(group.as_ptr(), null(), h, 1, 5, 1, 0, PROVIDER_GROUP, null()), 0);
            trace_mixed_dpi();
            assert_eq!(state().sessions[&h].written, 0);
            assert_eq!(EnableTraceEx(group.as_ptr(), null(), h, 1, 5, keyword, 0, PROVIDER_GROUP, null()), 0);
            trace_mixed_dpi();
            assert_eq!(state().sessions[&h].written, 1);
            assert_eq!(EnableTraceEx(provider.as_ptr(), null(), h, 1, 5, keyword, 0, 0, null()), 0);
            trace_mixed_dpi();
            assert_eq!(state().sessions[&h].written, 2);
            assert_eq!(StopTraceW(h, null(), props), 0);
        }
    }

    #[test]
    fn real_time_events_deliver_activity_traits_and_copied_buffers() {
        unsafe {
            let mut properties_buf = [0u8; 258];
            let props = properties(&mut properties_buf, 64);
            let mut session = 0;
            let name = encoded_name("ETW-local-events", true);
            assert_eq!(StartTraceW(&mut session, name.as_ptr().cast(), props), 0);
            let guid = crate::misc::new_guid();
            let provider = register(&guid);
            assert_eq!(
                EnableTraceEx(guid.as_ptr(), null(), session, 1, 5, 0x2, 0, 0x210, null()),
                0
            );
            let mut data = [0u8; 450];
            let log = data.as_mut_ptr().add(1);
            let mut seen = Capture::default();
            write(log, 8, name.as_ptr());
            write(log, 28, TRACE_REALTIME | TRACE_EVENT_RECORD);
            write(log, 424, record_callback as *const ());
            write(log, 440, ptr::addr_of_mut!(seen));
            let reader = OpenTraceW(log);
            assert_ne!(reader, u64::MAX);
            assert_eq!(read::<u32>(log, 120), 65536);
            assert_eq!(read::<u32>(log, 164), 8);
            assert_eq!(read::<u32>(log, 152), TRACE_REALTIME);
            assert_eq!(read::<i64>(log, 376), crate::kernel32::time::QPC_FREQUENCY);
            assert_eq!((data[0], data[449]), (0, 0));
            let mut text = encoded_name("Hello", true);
            assert_eq!(EventWriteString(provider, 3, 0, text.as_ptr().cast()), 0);
            assert_eq!(EventWriteString(provider, 3, 2, text.as_ptr().cast()), 0);
            text.fill(0);
            let traits = [4u8, 0, b'P', 0];
            assert_eq!(
                EventSetInformation(provider, 2, traits.as_ptr().cast(), 3),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                EventSetInformation(provider, 2, traits.as_ptr().cast(), 4),
                0
            );
            let activity = [0xa5u8; 16];
            let related = [0x5au8; 16];
            let mut desc = [0u8; 16];
            desc[4] = 5;
            desc[8] = 2;
            let mut bytes = [1u8, 2, 3, 4];
            let mut items = [0u8; 33];
            let item = items.as_mut_ptr().add(1);
            write(item, 0, bytes.as_ptr());
            write(item, 8, 2u32);
            write(item, 16, bytes.as_ptr().add(2));
            write(item, 24, 2u32);
            assert_eq!(
                EventWriteEx(
                    provider,
                    desc.as_ptr().cast(),
                    0,
                    2,
                    null(),
                    null(),
                    2,
                    item.cast()
                ),
                0
            );
            assert_eq!(
                EventWriteEx(
                    provider,
                    desc.as_ptr().cast(),
                    u64::MAX,
                    0,
                    null(),
                    null(),
                    2,
                    item.cast()
                ),
                0
            );
            assert_eq!(
                EventWriteTransfer(
                    provider,
                    desc.as_ptr().cast(),
                    activity.as_ptr(),
                    related.as_ptr(),
                    2,
                    item.cast()
                ),
                0
            );
            bytes.fill(0xcc);
            assert_eq!(EventUnregister(provider), 0);
            assert_eq!(StopTraceW(session, null(), props), 0);
            assert_eq!(read::<u32>(props, 92), 2);
            assert_eq!(ProcessTrace(&reader, 1, &5, &4), 1901);
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), 0);
            assert_eq!(
                seen.contents,
                vec![encoded_name("Hello", true), vec![1, 2, 3, 4]]
            );
            assert_eq!(seen.ids[1], activity);
            assert_eq!(seen.flags, [0x54, 0x51]);
            assert_eq!(
                seen.other,
                vec![(1, related.to_vec()), (12, traits.to_vec())]
            );
            assert!(seen.times.iter().all(|&t| t > 0));
            assert_eq!(CloseTrace(reader), 0);
            assert_eq!(CloseTrace(reader), ERROR_INVALID_HANDLE);
            assert_eq!(
                ProcessTrace(&reader, 1, null(), null()),
                ERROR_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn close_during_buffer_callback_drains_queued_records_and_retires_reader() {
        struct Context {
            reader: u64,
            status: u32,
            bytes: Vec<u8>,
        }
        unsafe extern "win64" fn buffer(
            p: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let p = p as *const u8;
            let ctx = &mut *read::<*mut Context>(p, 440);
            if ctx.bytes.is_empty() {
                ctx.status = CloseTrace(ctx.reader);
            }
            let event = p.add(32);
            if read::<u32>(event, 80) == 4 {
                ctx.bytes.push(read::<*const u8>(event, 72).read());
            }
            1
        }
        unsafe {
            let mut block = [0u8; 258];
            let props = properties(&mut block, 64);
            let name = b"ETW-local-close\0";
            let mut session = 0;
            assert_eq!(StartTraceA(&mut session, name.as_ptr(), props), 0);
            let guid = crate::misc::new_guid();
            let provider = register(&guid);
            assert_eq!(EnableTrace(1, 0, 3, guid.as_ptr(), session), 0);
            let mut ctx = Context {
                reader: 0,
                status: 0,
                bytes: Vec::new(),
            };
            let mut logfile = [0u8; 448];
            let log = logfile.as_mut_ptr();
            write(log, 8, name.as_ptr());
            write(log, 28, TRACE_REALTIME);
            write(log, 400, buffer as *const ());
            write(log, 440, ptr::addr_of_mut!(ctx));
            assert_eq!(EventWriteString(provider, 3, 0, [65u16, 0].as_ptr()), 0);
            ctx.reader = OpenTraceA(log);
            assert_ne!(ctx.reader, u64::MAX);
            assert_eq!(EventWriteString(provider, 3, 0, [66u16, 0].as_ptr()), 0);
            let reader = ctx.reader;
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), 0);
            assert_eq!(ctx.status, 7007);
            assert_eq!(ctx.bytes, b"AB");
            assert_eq!(CloseTrace(reader), ERROR_INVALID_HANDLE);
            assert_eq!(EventUnregister(provider), 0);
            assert_eq!(StopTraceA(session, null(), props), 0);
            assert_eq!(OpenTraceA(log), u64::MAX);
            assert_eq!(crate::teb::last_error(), ERROR_WMI_INSTANCE_NOT_FOUND);
        }
    }

    #[test]
    fn trace_query_information_and_processing_handle_partition_info() {
        unsafe extern "win64" fn noop_cb(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            1
        }
        unsafe {
            let mut block = [0u8; 258];
            let props = properties(&mut block, 64);
            let name = b"ETW-local-query-info\0";
            let mut session = 0u64;
            assert_eq!(StartTraceA(&mut session, name.as_ptr(), props), 0);

            // TraceVersionInfo (11): 8 bytes, EtwTraceProcessingVersion == 1.
            let mut ver = [0xaa_u8; 10];
            let mut ret = 0u32;
            assert_eq!(
                trace_query_information(0, TRACE_VERSION_INFO_CLASS, ver.as_mut_ptr(), 4, &mut ret),
                ERROR_BAD_LENGTH
            );
            assert_eq!(ret, 8);
            assert_eq!(
                trace_query_information(
                    0,
                    TRACE_VERSION_INFO_CLASS,
                    ver.as_mut_ptr().add(1),
                    8,
                    &mut ret
                ),
                0
            );
            assert_eq!(ret, 8);
            assert_eq!(u32::from_le_bytes(ver[1..5].try_into().unwrap()), 1);
            assert_eq!(u32::from_le_bytes(ver[5..9].try_into().unwrap()), 0);
            assert_eq!(ver[9], 0xaa);

            // TraceSetInformation + TraceDisallowListQuery round-trip.
            let g1 = crate::misc::new_guid();
            assert_eq!(
                TraceSetInformation(session, TRACE_SET_DISALLOW_LIST, g1.as_ptr(), 16),
                0
            );
            let mut got = [0u8; 18];
            assert_eq!(
                trace_query_information(
                    session,
                    TRACE_DISALLOW_LIST_QUERY,
                    got.as_mut_ptr().add(1),
                    16,
                    &mut ret
                ),
                0
            );
            assert_eq!(ret, 16);
            assert_eq!(&got[1..17], &g1);
            assert_eq!(
                trace_query_information(0, TRACE_DISALLOW_LIST_QUERY, got.as_mut_ptr(), 16, &mut ret),
                ERROR_INVALID_HANDLE
            );

            // QueryTraceProcessingHandle(EtwQueryPartitionInformation) on open consumer.
            let mut logfile = [0u8; 448];
            let log = logfile.as_mut_ptr();
            write(log, 8, name.as_ptr());
            write(log, 28, TRACE_REALTIME);
            write(log, 400, noop_cb as *const ());
            let consumer = OpenTraceA(log);
            assert_ne!(consumer, u64::MAX);
            let mut part = [0xbb_u8; 50];
            assert_eq!(
                query_trace_processing_handle(
                    consumer,
                    ETW_QUERY_PARTITION_INFORMATION,
                    null(),
                    0,
                    part.as_mut_ptr().add(1),
                    16,
                    &mut ret
                ),
                ERROR_BAD_LENGTH
            );
            assert_eq!(ret, 48);
            assert_eq!(
                query_trace_processing_handle(
                    consumer,
                    ETW_QUERY_PARTITION_INFORMATION,
                    null(),
                    0,
                    part.as_mut_ptr().add(1),
                    48,
                    &mut ret
                ),
                0
            );
            assert_eq!(ret, 48);
            assert_eq!(u32::from_le_bytes(part[41..45].try_into().unwrap()), 1);
            assert_eq!(part[49], 0xbb);
            assert_eq!(
                query_trace_processing_handle(
                    consumer,
                    99,
                    null(),
                    0,
                    part.as_mut_ptr(),
                    48,
                    &mut ret
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(CloseTrace(consumer), 0);
            assert_eq!(
                query_trace_processing_handle(
                    consumer,
                    ETW_QUERY_PARTITION_INFORMATION,
                    null(),
                    0,
                    part.as_mut_ptr(),
                    48,
                    &mut ret
                ),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(StopTraceA(session, null(), props), 0);
        }
    }
}
