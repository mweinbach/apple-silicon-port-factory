//! Guest-local LPC and ALPC ports. No host IPC, token transfer, or services.
//!
//! The Win64 layout follows Wine 12's include/winternl.h and phnt/ntlpcapi.h.
//! Port creation and conformance cases informed by Wine dlls/ntdll/unix/alpc.c,
//! server/alpc.c and dlls/ntdll/tests/alpc.c (Copyright 2026 Zhiyi Zhang for
//! CodeWeavers) and tests/port.c (Copyright 2006 James Hawkins).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A listener and each accepted endpoint can dequeue the same inbound
//! request. A single lock orders delivery, reply, disconnection and timeout.
//! Only a delivered, still pending request can authorize access to the
//! caller's declared data entries. Reply headers never supply those addresses.

use super::registry::{counted, read, writable, write};
use super::sync_objects::{find_named, Attributes, OBJ_CASE_INSENSITIVE};
use super::{
    checked_wait_timeout, OBJ_INHERIT, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_INVALID,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH,
    STATUS_SUCCESS, STATUS_TIMEOUT,
};
use crate::handles::{self, KObject, WaitGuard, Waitable};
use crate::kernel32::{memory, threads::DuplicateError};
use crate::types::{err, HANDLE, NTSTATUS};
use crate::{teb, thread};
use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, NTSTATUS>;
type Deadline = Option<Instant>;

const STATUS_PORT_MESSAGE_TOO_LONG: NTSTATUS = 0xc000002f_u32 as i32;
const STATUS_PORT_DISCONNECTED: NTSTATUS = 0xc0000037_u32 as i32;
const STATUS_PORT_CONNECTION_REFUSED: NTSTATUS = 0xc0000041_u32 as i32;
const STATUS_INVALID_PORT_HANDLE: NTSTATUS = 0xc0000042_u32 as i32;
const STATUS_QUOTA_EXCEEDED: NTSTATUS = 0xc0000044_u32 as i32;
const STATUS_INVALID_PARAMETER_3: NTSTATUS = 0xc00000f1_u32 as i32;
const STATUS_INVALID_PARAMETER_4: NTSTATUS = 0xc00000f2_u32 as i32;
const STATUS_CANNOT_IMPERSONATE: NTSTATUS = 0xc000010d_u32 as i32;
const STATUS_CANCELLED: NTSTATUS = 0xc0000120_u32 as i32;
const STATUS_REPLY_MESSAGE_MISMATCH: NTSTATUS = 0xc000021f_u32 as i32;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xc000003b_u32 as i32;
const STATUS_LPC_RECEIVE_BUFFER_EXPECTED: NTSTATUS = 0xc0000705_u32 as i32;
const STATUS_LPC_REQUESTS_NOT_ALLOWED: NTSTATUS = 0xc0000707_u32 as i32;

const HEADER: usize = 40;
const REQUEST: u16 = 1;
const REPLY: u16 = 2;
const DATAGRAM: u16 = 3;
const PORT_CLOSED: u16 = 5;
const CLIENT_DIED: u16 = 6;
const CONNECT: u16 = 10;
const CONNECTION_REPLY: u16 = 11;
const CONTINUATION: u16 = 0x2000;
const LPC_MODE: u32 = 0x1000;
const ALLOW_LPC: u32 = 0x2_0000;
const WAITABLE: u32 = 0x4_0000;
const REPLY_MESSAGE: u32 = 1;
const SYNC_REQUEST: u32 = 0x2_0000;
const WAIT_USER_MODE: u32 = 0x10_0000;
const CONTEXT_ATTR: u32 = 0x2000_0000;
const ALL_ATTRS: u32 = 0xfe00_0000;
const PORT_CONNECT: u32 = 0x0000_0001;
const SYNCHRONIZE: u32 = 0x0010_0000;
pub(super) const PORT_ALL_ACCESS: u32 = 0x001f_0000 | PORT_CONNECT;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
// Wine 12.0-rc2 server/alpc.c and dlls/ntdll/tests/om.c (ALPC Port).
pub(super) const MAPPING: [u32; 4] = [
    0x0002_0000 | PORT_CONNECT,
    0x0001_0000 | PORT_CONNECT,
    0,
    PORT_ALL_ACCESS,
];

fn normalize(desired: u32) -> Option<u32> {
    let mut access = desired & 0x0fff_ffff;
    for (i, grant) in MAPPING.iter().enumerate() {
        if desired & (0x8000_0000 >> i) != 0 {
            access |= grant;
        }
    }
    (access & !PORT_ALL_ACCESS == 0).then_some(access)
}

fn call(f: impl FnOnce() -> Result<()>) -> NTSTATUS {
    let _defer = thread::TerminateDeferGuard::enter();
    f().map_or_else(|e| e, |()| STATUS_SUCCESS)
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

fn word(b: &[u8], i: usize) -> usize {
    usize::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

unsafe fn bytes(p: *const u8, len: usize) -> Result<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if !memory::guest_io_accessible(p as usize, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| super::registry::STATUS_INSUFFICIENT_RESOURCES)?;
    data.resize(len, 0);
    memory::read_guest_io_bytes(p, &mut data).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(data)
}

unsafe fn deadline(timeout: *const i64) -> Result<Deadline> {
    Ok(checked_wait_timeout(timeout)?.and_then(|t| Instant::now().checked_add(t)))
}

fn cancelled(until: Deadline) -> Option<NTSTATUS> {
    if thread::is_current_terminate_requested() {
        Some(STATUS_CANCELLED)
    } else if until.is_some_and(|end| Instant::now() >= end) {
        Some(STATUS_TIMEOUT)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct Config {
    alpc: bool,
    flags: u32,
    max_message: usize,
    max_connect: usize,
    quota: usize,
}

impl Config {
    fn legacy(info: u32, max: u32, quota: u32) -> Result<Self> {
        if info > 128 {
            return Err(STATUS_INVALID_PARAMETER_3);
        }
        if max > 512 {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
        Ok(Self {
            alpc: false,
            flags: 0,
            max_message: max as usize,
            max_connect: info as usize,
            quota: quota as usize,
        })
    }
    unsafe fn alpc(attrs: *const u8) -> Result<Self> {
        let attrs = if attrs.is_null() {
            [0; 72]
        } else {
            read::<72>(attrs)?
        };
        let flags = u32_at(&attrs, 0);
        let length = word(&attrs, 16);
        if flags & 0x10_0000 != 0 || length > u16::MAX as usize {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let max_message = if length == 0 {
            u16::MAX as usize
        } else {
            length
        };
        Ok(Self {
            alpc: true,
            flags,
            max_message,
            max_connect: max_message.saturating_sub(HEADER),
            quota: word(&attrs, 32),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Listener(usize),
    Server(u32),
    Client(u32),
}

#[derive(Clone, Copy)]
struct Route {
    target: Endpoint,
    listener: Option<usize>,
    context: usize,
}

impl Route {
    fn matches(self, end: Endpoint) -> bool {
        self.target == end || matches!(end, Endpoint::Listener(id) if self.listener == Some(id))
    }
}

struct Port {
    endpoint: Endpoint,
    cfg: Config,
    key: Option<String>,
    open: AtomicUsize,
    grants: AtomicUsize,
    disconnected: AtomicBool,
}

impl Port {
    fn new(endpoint: Endpoint, cfg: Config, key: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            endpoint,
            cfg,
            key,
            open: AtomicUsize::new(0),
            grants: AtomicUsize::new(0),
            disconnected: AtomicBool::new(false),
        })
    }
    fn active(&self) -> bool {
        self.has_open_handles() && !self.disconnected.load(Ordering::Acquire)
    }
    fn disconnect(&self) -> bool {
        let mut state = lock();
        if self.disconnected.swap(true, Ordering::AcqRel) {
            return false;
        }
        state.disconnect(self.endpoint);
        drop(state);
        wake();
        true
    }
}

impl KObject for Port {
    fn type_name(&self) -> &'static str {
        "ALPC Port"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn has_open_handles(&self) -> bool {
        self.open.load(Ordering::Acquire) != 0
    }
}

impl Waitable for Port {
    fn is_signaled(&self, _guard: &WaitGuard, _tid: u32) -> bool {
        let state = lock();
        !self.active()
            || state
                .queue
                .iter()
                .any(|m| m.route.matches(self.endpoint) && !expired(m.deadline))
    }
    fn acquire(&self, _guard: &WaitGuard, _tid: u32) -> bool {
        false
    }
}

// The namespace owns the underlying port; each handle carries its own grant.
struct Grant {
    target: Arc<dyn KObject>,
    access: u32,
}

impl Grant {
    fn new(target: Arc<dyn KObject>, access: u32) -> Arc<Self> {
        let port = target
            .as_any()
            .downcast_ref::<Port>()
            .expect("port grant target");
        port.grants.fetch_add(1, Ordering::AcqRel);
        Arc::new(Self { target, access })
    }
    fn port(&self) -> &Port {
        self.target
            .as_any()
            .downcast_ref::<Port>()
            .expect("port grant target")
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.port().grants.fetch_sub(1, Ordering::AcqRel);
    }
}

impl KObject for Grant {
    fn type_name(&self) -> &'static str {
        "ALPC Port"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn on_handle_open(&self) {
        self.port().open.fetch_add(1, Ordering::AcqRel);
    }
    fn has_open_handles(&self) -> bool {
        self.port().has_open_handles()
    }
    fn on_handle_close(&self) {
        let port = self.port();
        if port.open.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        if let Some(key) = &port.key {
            handles::unregister_named_object(key, Arc::as_ptr(&self.target).cast(), &port.open);
        }
        if !port.has_open_handles() {
            port.disconnect();
        }
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        let port = self.port();
        (self.access & SYNCHRONIZE != 0 && port.cfg.flags & WAITABLE != 0)
            .then_some(port as &dyn Waitable)
    }
    fn wait_error(&self) -> u32 {
        if self.access & SYNCHRONIZE == 0 {
            err::ERROR_ACCESS_DENIED
        } else {
            err::ERROR_INVALID_HANDLE
        }
    }
}

fn port_ref(obj: &dyn KObject) -> Option<&Port> {
    if let Some(grant) = obj.as_any().downcast_ref::<Grant>() {
        Some(grant.port())
    } else {
        obj.as_any().downcast_ref::<Port>()
    }
}

pub(super) fn name(obj: &dyn KObject) -> Option<String> {
    let key = port_ref(obj)?.key.as_ref()?;
    Some(if key.starts_with('\\') {
        key.clone()
    } else {
        format!("\\BaseNamedObjects\\{key}")
    })
}

pub(crate) fn identity(obj: &Arc<dyn KObject>) -> &Arc<dyn KObject> {
    obj.as_any()
        .downcast_ref::<Grant>()
        .map_or(obj, |g| &g.target)
}

pub(crate) fn duplicate_grant(
    obj: Arc<dyn KObject>,
    desired: u32,
) -> std::result::Result<Arc<dyn KObject>, DuplicateError> {
    let Some(g) = obj.as_any().downcast_ref::<Grant>() else {
        return Ok(obj);
    };
    let explicit = desired & !MAXIMUM_ALLOWED;
    let mapped = normalize(explicit)
        .filter(|mask| mask & !g.access == 0)
        .ok_or(DuplicateError::AccessDenied)?;
    let access = if desired & MAXIMUM_ALLOWED != 0 {
        g.access
    } else {
        mapped
    };
    if access == g.access {
        return Ok(obj);
    }
    Ok(Grant::new(g.target.clone(), access))
}

pub(crate) fn basic_info(obj: &dyn KObject) -> Option<(u32, u32, u32)> {
    let g = obj.as_any().downcast_ref::<Grant>()?;
    let port = g.port();
    let handles = port.open.load(Ordering::Acquire) as u32;
    let refs = (Arc::strong_count(&g.target) as u32)
        .saturating_sub(port.grants.load(Ordering::Acquire) as u32);
    Some((
        g.access,
        handles,
        refs.saturating_add(handles).saturating_add(1),
    ))
}

struct PortRef(Arc<dyn KObject>);

impl Deref for PortRef {
    type Target = Port;
    fn deref(&self) -> &Port {
        self.0
            .as_any()
            .downcast_ref::<Port>()
            .expect("validated port")
    }
}

fn lookup_grant(handle: HANDLE) -> Result<Arc<Grant>> {
    if let Some(grant) = handles::get_as::<Grant>(handle) {
        return Ok(grant);
    }
    if handle == handles::CURRENT_THREAD
        || handle == handles::CURRENT_PROCESS
        || handles::get(handle).is_some()
    {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

fn port(handle: HANDLE) -> Result<PortRef> {
    Ok(PortRef(lookup_grant(handle)?.target.clone()))
}

pub(crate) fn reference_full_port(
    handle: HANDLE,
) -> std::result::Result<Arc<dyn KObject>, NTSTATUS> {
    let grant = lookup_grant(handle)?;
    if PORT_ALL_ACCESS & !grant.access != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(grant.target.clone())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    pid: usize,
    tid: usize,
}

impl Identity {
    fn current() -> Self {
        Self {
            pid: std::process::id() as usize,
            tid: teb::thread_id() as usize,
        }
    }
    fn from_header(data: &[u8]) -> Self {
        Self {
            pid: word(data, 8),
            tid: word(data, 16),
        }
    }
    fn store(self, header: &mut [u8]) {
        header[8..16].copy_from_slice(&self.pid.to_le_bytes());
        header[16..24].copy_from_slice(&self.tid.to_le_bytes());
    }
}

#[derive(Clone, Copy)]
struct DataEntry {
    base: usize,
    size: usize,
    stack: bool,
}

struct Message {
    bytes: Vec<u8>,
    data: Vec<DataEntry>,
}

impl Message {
    fn build(payload: &[u8]) -> Self {
        let total = HEADER + payload.len();
        let mut bytes = vec![0; total];
        bytes[..2].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        bytes[2..4].copy_from_slice(&(total as u16).to_le_bytes());
        bytes[HEADER..].copy_from_slice(payload);
        Self {
            bytes,
            data: Vec::new(),
        }
    }
    unsafe fn capture(address: *const u8, max: usize, allow_entries: bool) -> Result<Self> {
        let head = read::<HEADER>(address)?;
        let payload = usize::from(u16_at(&head, 0));
        let total = usize::from(u16_at(&head, 2));
        let offset = usize::from(u16_at(&head, 6));
        if total < HEADER + payload || !allow_entries && offset != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if total > max {
            return Err(STATUS_PORT_MESSAGE_TOO_LONG);
        }
        // Use the captured header rather than re-reading mutable sizes or
        // the request id while copying the payload.
        let mut data = Vec::new();
        let mut body = head.to_vec();
        body.extend(bytes(address.wrapping_add(HEADER), total - HEADER)?);
        if offset != 0 {
            // Win64 PORT_DATA_INFORMATION aligns DataEntries to 8 and
            // each pointer/length pair takes 16 bytes including padding.
            if offset < HEADER || offset + 8 > total {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let count = u32_at(&body, offset) as usize;
            if count == 0 || count > (total - offset - 8) / 16 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            for i in 0..count {
                let at = offset + 8 + 16 * i;
                let base = word(&body, at);
                let size = u32_at(&body, at + 8) as usize;
                if size != 0 && (base == 0 || base.checked_add(size).is_none()) {
                    return Err(STATUS_ACCESS_VIOLATION);
                }
                data.push(DataEntry::capture(base, size)?);
            }
        }
        Ok(Self { bytes: body, data })
    }
    fn mark(&mut self, kind: u16, client: Identity, id: u32, alpc: bool) {
        let ty = if alpc { kind | CONTINUATION } else { kind };
        self.bytes[4..6].copy_from_slice(&ty.to_le_bytes());
        client.store(&mut self.bytes);
        self.bytes[24..28].copy_from_slice(&id.to_le_bytes());
        self.bytes[28..HEADER].fill(0);
    }
}

fn expired(deadline: Deadline) -> bool {
    deadline.is_some_and(|end| Instant::now() >= end)
}

#[derive(Clone, Copy)]
struct AttributesOut {
    base: *mut u8,
    context: Option<usize>,
}

impl AttributesOut {
    unsafe fn parse(base: *mut u8) -> Result<Self> {
        if base.is_null() {
            return Ok(Self {
                base,
                context: None,
            });
        }
        let flags = u32::from_le_bytes(read::<4>(base)?);
        if flags & !ALL_ATTRS != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        writable(base, super::alpc_attributes::AlpcGetHeaderSize(flags))?;
        let context = if flags & CONTEXT_ATTR != 0 {
            Some(super::alpc_attributes::AlpcGetHeaderSize(
                flags & 0xc000_0000,
            ))
        } else {
            None
        };
        Ok(Self { base, context })
    }
    unsafe fn publish(self, message: &[u8], context: usize) -> Result<()> {
        if self.base.is_null() {
            return Ok(());
        }
        let valid = if let Some(offset) = self.context {
            // The receiver's local port context is opaque to the peer.
            // No sender handles, views, tokens or identity are transferred.
            let mut attr = [0u8; 28];
            attr[..8].copy_from_slice(&context.to_le_bytes());
            attr[20..24].copy_from_slice(&message[24..28]);
            attr[24..28].copy_from_slice(&message[32..36]);
            write(self.base.wrapping_add(offset), &attr)?;
            CONTEXT_ATTR
        } else {
            0
        };
        write(self.base.wrapping_add(4), &valid.to_le_bytes())
    }
}

unsafe fn send_attributes(input: *const u8) -> Result<()> {
    if input.is_null() {
        return Ok(());
    }
    let header = read::<8>(input)?;
    let flags = u32_at(&header, 0);
    let valid = u32_at(&header, 4);
    if flags & !ALL_ATTRS != 0 || valid & !flags != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if valid != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(())
}

struct Output {
    address: *mut u8,
    capacity: usize,
    length: *mut usize,
    port_context: *mut usize,
    attrs: AttributesOut,
}

impl Output {
    unsafe fn legacy(address: *mut u8, context: *mut usize) -> Result<Self> {
        writable(address, HEADER)?;
        if !context.is_null() {
            writable(context.cast(), 8)?;
        }
        Ok(Self {
            address,
            capacity: u16::MAX as usize,
            length: std::ptr::null_mut(),
            port_context: context,
            attrs: AttributesOut::parse(std::ptr::null_mut())?,
        })
    }
    unsafe fn alpc(address: *mut u8, length: *mut usize, attrs: *mut u8) -> Result<Self> {
        if length.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let capacity = usize::from_le_bytes(read::<8>(length.cast())?);
        writable(length.cast(), 8)?;
        if capacity >= HEADER {
            writable(address, HEADER)?;
        }
        Ok(Self {
            address,
            capacity,
            length,
            port_context: std::ptr::null_mut(),
            attrs: AttributesOut::parse(attrs)?,
        })
    }
    unsafe fn publish(&self, message: &[u8], context: usize) -> Result<()> {
        let n = message.len();
        if n > self.capacity {
            if !self.length.is_null() {
                write(self.length.cast(), &n.to_le_bytes())?;
            }
            return Err(STATUS_BUFFER_TOO_SMALL);
        }
        writable(self.address, n)?;
        if !self.port_context.is_null() {
            writable(self.port_context.cast(), 8)?;
        }
        write(self.address, message)?;
        self.attrs.publish(message, context)?;
        if !self.port_context.is_null() {
            write(self.port_context.cast(), &context.to_le_bytes())?;
        }
        if !self.length.is_null() {
            write(self.length.cast(), &n.to_le_bytes())?;
        }
        Ok(())
    }
}

struct Frame {
    route: Route,
    id: u32,
    bytes: Vec<u8>,
    deadline: Deadline,
}

struct Pending {
    route: Route,
    sender: Identity,
    config: Config,
    entries: Vec<DataEntry>,
    delivered: bool,
    deadline: Deadline,
    // A classic LPC connection is accepted first and completed later.
    accepted: Option<Vec<u8>>,
    result: Option<Result<Vec<u8>>>,
}

impl Pending {
    fn is_connect(&self) -> bool {
        matches!(self.route.target, Endpoint::Listener(_))
    }
    fn matches(&self, header: &[u8], port: Option<Endpoint>) -> bool {
        self.delivered
            && self.result.is_none()
            && !expired(self.deadline)
            && self.sender == Identity::from_header(header)
            && u32_at(header, 32) == 0
            && port.is_none_or(|p| self.route.matches(p))
    }
}

#[derive(Clone, Copy)]
struct Link {
    listener: usize,
    context: usize,
    config: Config,
    ready: bool,
}

impl Link {
    fn route(self, end: Endpoint) -> Result<Route> {
        match end {
            Endpoint::Server(id) => Ok(Route {
                target: Endpoint::Client(id),
                listener: None,
                context: 0,
            }),
            Endpoint::Client(id) => Ok(Route {
                target: Endpoint::Server(id),
                listener: Some(self.listener),
                context: self.context,
            }),
            Endpoint::Listener(_) => Err(STATUS_INVALID_PORT_HANDLE),
        }
    }
}

#[derive(Default)]
struct State {
    next_id: u32,
    links: HashMap<u32, Link>,
    queue: VecDeque<Frame>,
    pending: HashMap<u32, Pending>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
static CHANGED: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn wake() {
    // Waitable ports are queried with WAIT_LOCK held. Never wake handle
    // waiters while holding the port lock.
    CHANGED.notify_all();
    handles::notify_waiters();
}

fn sleep(state: MutexGuard<'static, State>, until: Deadline) -> MutexGuard<'static, State> {
    let tick = Duration::from_millis(25);
    let period = until.map_or(tick, |end| {
        tick.min(end.saturating_duration_since(Instant::now()))
    });
    CHANGED
        .wait_timeout(state, period)
        .unwrap_or_else(|e| e.into_inner())
        .0
}

impl State {
    fn issue_id(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if !self.pending.contains_key(&self.next_id)
                && !self.links.contains_key(&self.next_id)
                && !self.queue.iter().any(|frame| {
                    frame.id == self.next_id
                        || frame.route.target == Endpoint::Client(self.next_id)
                        || frame.route.target == Endpoint::Server(self.next_id)
                })
            {
                return self.next_id;
            }
        }
    }
    fn pending(&self, header: &[u8], endpoint: Option<Endpoint>) -> Result<&Pending> {
        let id = u32_at(header, 24);
        if id == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.pending
            .get(&id)
            .filter(|p| p.matches(header, endpoint))
            .ok_or(STATUS_REPLY_MESSAGE_MISMATCH)
    }
    fn link(&self, endpoint: Endpoint) -> Result<Link> {
        let (Endpoint::Client(id) | Endpoint::Server(id)) = endpoint else {
            return Err(STATUS_INVALID_PORT_HANDLE);
        };
        self.links
            .get(&id)
            .copied()
            .filter(|link| link.ready)
            .ok_or(STATUS_PORT_DISCONNECTED)
    }
    fn disconnect(&mut self, end: Endpoint) {
        match end {
            Endpoint::Listener(_) => {
                self.queue.retain(|m| m.route.target != end);
                for request in self.pending.values_mut() {
                    if request.route.target == end && request.result.is_none() {
                        request.result = Some(Err(STATUS_PORT_DISCONNECTED));
                    }
                }
            }
            Endpoint::Server(id) | Endpoint::Client(id) => {
                // Drop undeliverable destination messages even when the peer
                // disconnected first. Keep its previously posted datagrams
                // and exit notifications ahead of the close notification.
                self.queue.retain(|m| m.route.target != end);
                let Some(link) = self.links.remove(&id) else {
                    return;
                };
                let same =
                    |target| target == Endpoint::Server(id) || target == Endpoint::Client(id);
                self.queue
                    .retain(|m| !same(m.route.target) || !self.pending.contains_key(&m.id));
                for (&key, request) in &mut self.pending {
                    if (key == id || same(request.route.target)) && request.result.is_none() {
                        request.result = Some(Err(STATUS_PORT_DISCONNECTED));
                    }
                }
                if link.ready {
                    let who = Identity {
                        pid: std::process::id() as usize,
                        tid: teb::current_tid() as usize,
                    };
                    self.notify(link, end, PORT_CLOSED, who, &[]);
                }
            }
        }
    }
    fn notify(&mut self, link: Link, end: Endpoint, kind: u16, sender: Identity, data: &[u8]) {
        let Ok(route) = link.route(end) else { return };
        let id = self.issue_id();
        let mut msg = Message::build(data);
        msg.mark(kind, sender, id, link.config.alpc);
        self.queue.push_back(Frame {
            route,
            id,
            bytes: msg.bytes,
            deadline: None,
        });
    }
    fn enqueue(
        &mut self,
        route: Route,
        mut msg: Message,
        kind: u16,
        cfg: Config,
        sender: Identity,
        until: Deadline,
    ) -> Result<u32> {
        if cfg.quota != 0 {
            let occupied = self
                .queue
                .iter()
                .filter(|m| m.route.target == route.target)
                .fold(0usize, |sum, m| sum.saturating_add(m.bytes.len()));
            if msg.bytes.len() > cfg.quota.saturating_sub(occupied) {
                return Err(STATUS_QUOTA_EXCEEDED);
            }
        }
        let id = self.issue_id();
        msg.mark(kind, sender, id, cfg.alpc);
        if kind != DATAGRAM {
            self.pending.insert(
                id,
                Pending {
                    route,
                    sender,
                    config: cfg,
                    entries: msg.data,
                    delivered: false,
                    deadline: until,
                    accepted: None,
                    result: None,
                },
            );
        }
        self.queue.push_back(Frame {
            route,
            id,
            bytes: msg.bytes,
            deadline: until,
        });
        Ok(id)
    }
}

fn wait_reply(id: u32, until: Deadline) -> Result<Vec<u8>> {
    let mut state = lock();
    loop {
        let Some(req) = state.pending.get_mut(&id) else {
            return Err(STATUS_PORT_DISCONNECTED);
        };
        let result = req.result.take().or_else(|| cancelled(until).map(Err));
        if let Some(result) = result {
            let is_connect = req.is_connect();
            state.pending.remove(&id);
            if result.is_err() {
                state.queue.retain(|m| m.id != id);
                if is_connect {
                    state.disconnect(Endpoint::Client(id));
                }
                drop(state);
                wake();
            }
            return result;
        }
        state = sleep(state, until);
    }
}

unsafe fn receive(port: &Port, output: &Output, listen: bool, until: Deadline) -> Result<()> {
    let mut state = lock();
    loop {
        if !port.active() {
            return Err(STATUS_PORT_DISCONNECTED);
        }
        let found = state.queue.iter().position(|m| {
            m.route.matches(port.endpoint)
                && !expired(m.deadline)
                && (!listen || u16_at(&m.bytes, 4) & 0xff == CONNECT)
        });
        if let Some(index) = found {
            let msg = &state.queue[index];
            // A short ALPC buffer reports the required size without losing
            // the queued message, including pending connection requests.
            output.publish(&msg.bytes, msg.route.context)?;
            let consumed = state.queue.remove(index).unwrap();
            if let Some(req) = state.pending.get_mut(&consumed.id) {
                req.delivered = true;
            }
            return Ok(());
        }
        if !matches!(port.endpoint, Endpoint::Listener(_)) {
            state.link(port.endpoint)?;
        }
        if let Some(status) = cancelled(until) {
            return Err(status);
        }
        state = sleep(state, until);
    }
}

fn send(port: &Port, msg: Message, synchronous: bool, until: Deadline) -> Result<Option<Vec<u8>>> {
    let sender = Identity::current();
    let mut state = lock();
    if !port.active() {
        return Err(STATUS_PORT_DISCONNECTED);
    }
    let link = state.link(port.endpoint)?;
    if msg.bytes.len() > link.config.max_message {
        return Err(STATUS_PORT_MESSAGE_TOO_LONG);
    }
    let kind = if synchronous { REQUEST } else { DATAGRAM };
    let deadline = if synchronous { until } else { None };
    if let Some(status) = cancelled(deadline) {
        return Err(status);
    }
    let id = state.enqueue(
        link.route(port.endpoint)?,
        msg,
        kind,
        link.config,
        sender,
        deadline,
    )?;
    drop(state);
    wake();
    if synchronous {
        wait_reply(id, until).map(Some)
    } else {
        Ok(None)
    }
}

fn reply(port: &Port, mut message: Message) -> Result<()> {
    let mut state = lock();
    if !port.active() {
        return Err(STATUS_PORT_DISCONNECTED);
    }
    let id = u32_at(&message.bytes, 24);
    let req = state.pending(&message.bytes, Some(port.endpoint))?;
    if req.is_connect() {
        return Err(STATUS_REPLY_MESSAGE_MISMATCH);
    }
    if message.bytes.len() > req.config.max_message {
        return Err(STATUS_PORT_MESSAGE_TOO_LONG);
    }
    message.mark(REPLY, req.sender, id, req.config.alpc);
    state.pending.get_mut(&id).unwrap().result = Some(Ok(message.bytes));
    drop(state);
    CHANGED.notify_all();
    Ok(())
}

// Keep the process namespace used by events and mutexes. Root-level port
// names and RPC Control have separate, local keys. No path is sent to a
// host directory, Mach bootstrap service or remote namespace.
fn local_key(full: &str, insensitive: bool) -> Result<String> {
    if !full.starts_with('\\') {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    }
    for prefix in [
        "\\BaseNamedObjects\\",
        "\\Sessions\\1\\BaseNamedObjects\\",
        "\\RPC Control\\",
        "\\",
    ] {
        if !full
            .get(..prefix.len())
            .is_some_and(|s| s == prefix || insensitive && s.eq_ignore_ascii_case(prefix))
        {
            continue;
        }
        let short = &full[prefix.len()..];
        if short.is_empty() || short.contains('\0') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        if short.contains('\\') {
            return Err(STATUS_OBJECT_PATH_NOT_FOUND);
        }
        return Ok(if prefix.ends_with("BaseNamedObjects\\") {
            short.to_owned()
        } else {
            format!("{prefix}{short}")
        });
    }
    Err(STATUS_OBJECT_PATH_NOT_FOUND)
}

unsafe fn object_attrs(raw: *const c_void) -> Result<Attributes> {
    if raw.is_null() {
        return Attributes::parse(raw);
    }
    let desc = read::<48>(raw.cast())?;
    if u32_at(&desc, 0) != 48 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let flags = u32_at(&desc, 24);
    if flags & !(OBJ_CASE_INSENSITIVE | OBJ_INHERIT) != 0
        || word(&desc, 32) != 0
        || word(&desc, 40) != 0
    {
        return Err(STATUS_NOT_SUPPORTED);
    }
    if word(&desc, 8) != 0 {
        return Attributes::parse_for(raw, true);
    }
    let ptr = word(&desc, 16);
    let key = if ptr == 0 {
        None
    } else {
        let name = counted(ptr as *const _, false)?;
        if name.is_empty() {
            None
        } else {
            Some(local_key(&name, flags & OBJ_CASE_INSENSITIVE != 0)?)
        }
    };
    Ok(Attributes { flags, name: key })
}

unsafe fn endpoint_flags(raw: *const c_void) -> Result<u32> {
    let attrs = object_attrs(raw)?;
    if attrs.name.is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(inherit(&attrs))
}

fn inherit(attrs: &Attributes) -> u32 {
    if attrs.flags & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

fn lookup(key: &str) -> Result<Arc<dyn KObject>> {
    let names = thread::defer_lock(handles::named_objects());
    find_named(&names, key, true)
        .cloned()
        .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)
}

unsafe fn publish(h: HANDLE, out: *mut HANDLE) -> Result<()> {
    if let Err(status) = write(out.cast(), &(h as usize).to_le_bytes()) {
        handles::close(h);
        return Err(status);
    }
    Ok(())
}

unsafe fn create(out: *mut HANDLE, attrs: *const c_void, cfg: Config) -> Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    writable(out.cast(), 8)?;
    let attrs = object_attrs(attrs)?;
    let flags = inherit(&attrs);
    let endpoint = Endpoint::Listener(NEXT.fetch_add(1, Ordering::Relaxed));
    let obj: Arc<dyn KObject> = Port::new(endpoint, cfg, attrs.name.clone());
    let handle = if let Some(key) = attrs.name {
        let mut names = thread::defer_lock(handles::named_objects());
        if let Some(existing) = find_named(&names, &key, attrs.flags & OBJ_CASE_INSENSITIVE != 0) {
            return Err(if existing.as_any().is::<Port>() {
                STATUS_OBJECT_NAME_COLLISION
            } else {
                STATUS_OBJECT_TYPE_MISMATCH
            });
        }
        let h = handles::insert_with_flags(Grant::new(obj.clone(), PORT_ALL_ACCESS), flags);
        names.insert(key, obj);
        h
    } else {
        handles::insert_with_flags(Grant::new(obj, PORT_ALL_ACCESS), flags)
    };
    publish(handle, out)
}

pub unsafe extern "win64" fn NtCreatePort(
    out: *mut HANDLE,
    attrs: *const c_void,
    max_info: u32,
    max_message: u32,
    max_pool: u32,
) -> NTSTATUS {
    call(|| create(out, attrs, Config::legacy(max_info, max_message, max_pool)?))
}

pub unsafe extern "win64" fn NtAlpcCreatePort(
    out: *mut HANDLE,
    attrs: *const c_void,
    port_attrs: *const u8,
) -> NTSTATUS {
    call(|| {
        // NtAlpcCreatePort initializes its output before validating the
        // port attributes, including the forbidden system-process flag.
        write(out.cast(), &0usize.to_le_bytes())?;
        create(out, attrs, Config::alpc(port_attrs)?)
    })
}

unsafe fn connect(
    out: *mut HANDLE,
    name: *const u8,
    options: Option<Config>,
    flags: u32,
    msg: Message,
    until: Deadline,
    finish: impl FnOnce(&[u8], Config) -> Result<()>,
) -> Result<()> {
    writable(out.cast(), 8)?;
    let key = local_key(&counted(name.cast(), false)?, true)?;
    let object = lookup(&key)?;
    let listener = object
        .as_any()
        .downcast_ref::<Port>()
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)?;
    let Endpoint::Listener(_) = listener.endpoint else {
        return Err(STATUS_INVALID_PORT_HANDLE);
    };
    let mut cfg = listener.cfg;
    if let Some(client) = options {
        if !cfg.alpc {
            return Err(STATUS_LPC_REQUESTS_NOT_ALLOWED);
        }
        cfg.max_message = client.max_message.min(cfg.max_message);
        cfg.max_connect = client.max_connect.min(cfg.max_connect);
    } else if cfg.alpc {
        if cfg.flags & (ALLOW_LPC | LPC_MODE) == 0 {
            return Err(STATUS_LPC_REQUESTS_NOT_ALLOWED);
        }
        cfg.alpc = false;
    }
    if msg.bytes.len() - HEADER > cfg.max_connect {
        return Err(STATUS_PORT_MESSAGE_TOO_LONG);
    }
    let sender = Identity::current();
    let route = Route {
        target: listener.endpoint,
        listener: None,
        context: 0,
    };
    let id = {
        let mut state = lock();
        if !listener.active() {
            return Err(STATUS_PORT_DISCONNECTED);
        }
        if let Some(status) = cancelled(until) {
            return Err(status);
        }
        state.enqueue(route, msg, CONNECT, cfg, sender, until)?
    };
    wake();
    let response = wait_reply(id, until)?;
    let client = Endpoint::Client(id);
    let accepted = lock().link(client)?;
    if let Err(status) = finish(&response, accepted.config) {
        lock().disconnect(client);
        wake();
        return Err(status);
    }
    let obj: Arc<dyn KObject> = Port::new(client, accepted.config, None);
    let h = handles::insert_with_flags(Grant::new(obj, PORT_ALL_ACCESS), flags);
    publish(h, out)
}

unsafe fn legacy_connect(
    out: *mut HANDLE,
    name: *const u8,
    qos: *const u8,
    client_view: *mut c_void,
    required_sid: *const c_void,
    server_view: *mut c_void,
    maximum: *mut u32,
    info: *mut u8,
    length: *mut u32,
) -> Result<()> {
    writable(out.cast(), 8)?;
    let q = read::<12>(qos)?;
    if u32_at(&q, 0) != 12 || u32_at(&q, 4) > 3 || q[8] > 1 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !client_view.is_null() || !server_view.is_null() || !required_sid.is_null() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    if !maximum.is_null() {
        writable(maximum.cast(), 4)?;
    }
    let capacity = if length.is_null() {
        if !info.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        0
    } else {
        writable(length.cast(), 4)?;
        u32::from_le_bytes(read::<4>(length.cast())?) as usize
    };
    if capacity > 128 {
        return Err(STATUS_PORT_MESSAGE_TOO_LONG);
    }
    if capacity != 0 {
        writable(info, capacity)?;
    }
    let input = Message::build(&bytes(info, capacity)?);
    connect(out, name, None, 0, input, None, |response, cfg| {
        let count = usize::from(u16_at(response, 0)).min(capacity);
        if count != 0 {
            write(info, &response[HEADER..HEADER + count])?;
        }
        if !length.is_null() {
            write(length.cast(), &(count as u32).to_le_bytes())?;
        }
        if !maximum.is_null() {
            write(maximum.cast(), &(cfg.max_message as u32).to_le_bytes())?;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn NtConnectPort(
    out: *mut HANDLE,
    name: *const u8,
    qos: *const u8,
    client_view: *mut c_void,
    server_view: *mut c_void,
    maximum: *mut u32,
    info: *mut u8,
    length: *mut u32,
) -> NTSTATUS {
    call(|| {
        legacy_connect(
            out,
            name,
            qos,
            client_view,
            std::ptr::null(),
            server_view,
            maximum,
            info,
            length,
        )
    })
}

pub unsafe extern "win64" fn NtSecureConnectPort(
    out: *mut HANDLE,
    name: *const u8,
    qos: *const u8,
    client_view: *mut c_void,
    required_sid: *const c_void,
    server_view: *mut c_void,
    maximum: *mut u32,
    info: *mut u8,
    length: *mut u32,
) -> NTSTATUS {
    call(|| {
        legacy_connect(
            out,
            name,
            qos,
            client_view,
            required_sid,
            server_view,
            maximum,
            info,
            length,
        )
    })
}

pub unsafe extern "win64" fn NtAlpcConnectPort(
    out: *mut HANDLE,
    name: *const u8,
    attrs: *const c_void,
    port_attrs: *const u8,
    flags: u32,
    required_sid: *const c_void,
    message: *mut u8,
    length: *mut usize,
    send_attrs: *const u8,
    receive_attrs: *mut u8,
    timeout: *const i64,
) -> NTSTATUS {
    call(|| {
        writable(out.cast(), 8)?;
        if !required_sid.is_null() || flags & !(SYNC_REQUEST | WAIT_USER_MODE) != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let inherit = endpoint_flags(attrs)?;
        let cfg = Config::alpc(port_attrs)?;
        let until = deadline(timeout)?;
        send_attributes(send_attrs)?;
        let output = if message.is_null() {
            if !length.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            None
        } else {
            Some(Output::alpc(message, length, receive_attrs)?)
        };
        let input = if let Some(target) = &output {
            if target.capacity < HEADER {
                return Err(STATUS_BUFFER_TOO_SMALL);
            }
            Message::capture(message, target.capacity.min(cfg.max_message), false)?
        } else {
            Message::build(&[])
        };
        let incoming = AttributesOut::parse(receive_attrs)?;
        connect(
            out,
            name,
            Some(cfg),
            inherit,
            input,
            until,
            |response, _| {
                if let Some(target) = output {
                    target.publish(response, 0)
                } else {
                    incoming.publish(response, 0)
                }
            },
        )
    })
}

unsafe fn accept_connection(
    out: *mut HANDLE,
    listener: Option<&Port>,
    context: usize,
    config: Option<Config>,
    inherit: u32,
    address: *const u8,
    accept: bool,
) -> Result<()> {
    writable(out.cast(), 8)?;
    let mut response = Message::capture(address, u16::MAX as usize, false)?;
    let id = u32_at(&response.bytes, 24);
    let mut state = lock();
    let request = state.pending(&response.bytes, listener.map(|p| p.endpoint))?;
    let Endpoint::Listener(owner) = request.route.target else {
        return Err(STATUS_REPLY_MESSAGE_MISMATCH);
    };
    if request.config.alpc != listener.is_some() || request.accepted.is_some() {
        return Err(STATUS_REPLY_MESSAGE_MISMATCH);
    }
    if !accept {
        state.pending.get_mut(&id).unwrap().result = Some(Err(STATUS_PORT_CONNECTION_REFUSED));
        drop(state);
        CHANGED.notify_all();
        return Ok(());
    }
    let mut cfg = request.config;
    if let Some(attributes) = config {
        cfg.max_message = cfg.max_message.min(attributes.max_message);
        cfg.flags = attributes.flags;
        if attributes.quota != 0 {
            cfg.quota = attributes.quota;
        }
    }
    if response.bytes.len() - HEADER > cfg.max_connect {
        return Err(STATUS_PORT_MESSAGE_TOO_LONG);
    }
    response.mark(CONNECTION_REPLY, request.sender, id, cfg.alpc);
    let endpoint: Arc<dyn KObject> = Port::new(Endpoint::Server(id), cfg, None);
    let handle = handles::insert_with_flags(Grant::new(endpoint, PORT_ALL_ACCESS), inherit);
    if let Err(status) = write(out.cast(), &(handle as usize).to_le_bytes()) {
        drop(state);
        handles::close(handle);
        return Err(status);
    }
    let context = if context == 0 && !cfg.alpc {
        handle as usize
    } else {
        context
    };
    state.links.insert(
        id,
        Link {
            listener: owner,
            context,
            config: cfg,
            ready: cfg.alpc,
        },
    );
    let request = state.pending.get_mut(&id).unwrap();
    if cfg.alpc {
        request.result = Some(Ok(response.bytes));
        drop(state);
        CHANGED.notify_all();
    } else {
        request.accepted = Some(response.bytes);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtAcceptConnectPort(
    out: *mut HANDLE,
    context: usize,
    connection_request: *const u8,
    accept: u8,
    server_view: *mut c_void,
    client_view: *mut c_void,
) -> NTSTATUS {
    call(|| {
        if !server_view.is_null() || !client_view.is_null() {
            return Err(STATUS_NOT_SUPPORTED);
        }
        accept_connection(out, None, context, None, 0, connection_request, accept != 0)
    })
}

pub unsafe extern "win64" fn NtAlpcAcceptConnectPort(
    out: *mut HANDLE,
    listener: HANDLE,
    flags: u32,
    attrs: *const c_void,
    port_attrs: *const u8,
    context: usize,
    connection_request: *const u8,
    message_attrs: *const u8,
    accept: u8,
) -> NTSTATUS {
    call(|| {
        let port = port(listener)?;
        if !matches!(port.endpoint, Endpoint::Listener(_)) || !port.cfg.alpc {
            return Err(STATUS_INVALID_PORT_HANDLE);
        }
        if flags != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let inherit = endpoint_flags(attrs)?;
        let config = if port_attrs.is_null() {
            None
        } else {
            Some(Config::alpc(port_attrs)?)
        };
        send_attributes(message_attrs)?;
        accept_connection(
            out,
            Some(&port),
            context,
            config,
            inherit,
            connection_request,
            accept != 0,
        )
    })
}

pub unsafe extern "win64" fn NtCompleteConnectPort(handle: HANDLE) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        let Endpoint::Server(id) = port.endpoint else {
            return Err(STATUS_INVALID_PORT_HANDLE);
        };
        let mut state = lock();
        if !port.active() {
            return Err(STATUS_PORT_DISCONNECTED);
        }
        let link = state.links.get_mut(&id).ok_or(STATUS_PORT_DISCONNECTED)?;
        if link.ready {
            return Err(STATUS_INVALID_PORT_HANDLE);
        }
        let pending = state.pending.get_mut(&id).ok_or(STATUS_PORT_DISCONNECTED)?;
        if pending.result.is_some() || expired(pending.deadline) {
            return Err(STATUS_PORT_DISCONNECTED);
        }
        let response = pending.accepted.take().ok_or(STATUS_INVALID_PORT_HANDLE)?;
        pending.result = Some(Ok(response));
        state.links.get_mut(&id).unwrap().ready = true;
        drop(state);
        CHANGED.notify_all();
        Ok(())
    })
}

pub unsafe extern "win64" fn NtListenPort(handle: HANDLE, connection_request: *mut u8) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        if !matches!(port.endpoint, Endpoint::Listener(_)) {
            return Err(STATUS_INVALID_PORT_HANDLE);
        }
        let output = Output::legacy(connection_request, std::ptr::null_mut())?;
        receive(&port, &output, true, None)
    })
}

pub unsafe extern "win64" fn NtReplyWaitReceivePortEx(
    handle: HANDLE,
    context: *mut usize,
    answer: *const u8,
    message: *mut u8,
    timeout: *const i64,
) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        let until = deadline(timeout)?;
        let output = Output::legacy(message, context)?;
        if !answer.is_null() {
            reply(
                &port,
                Message::capture(answer, port.cfg.max_message, false)?,
            )?;
        }
        receive(&port, &output, false, until)
    })
}

pub unsafe extern "win64" fn NtReplyWaitReceivePort(
    handle: HANDLE,
    context: *mut usize,
    answer: *const u8,
    message: *mut u8,
) -> NTSTATUS {
    NtReplyWaitReceivePortEx(handle, context, answer, message, std::ptr::null())
}

pub unsafe extern "win64" fn NtRequestWaitReplyPort(
    handle: HANDLE,
    request: *const u8,
    response: *mut u8,
) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        if port.cfg.alpc && port.cfg.flags & (ALLOW_LPC | LPC_MODE) == 0 {
            return Err(STATUS_LPC_REQUESTS_NOT_ALLOWED);
        }
        let input = Message::capture(request, port.cfg.max_message, true)?;
        if u16_at(&input.bytes, 4) & !0x4000 != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let output = Output::legacy(response, std::ptr::null_mut())?;
        let message = send(&port, input, true, None)?.ok_or(STATUS_PORT_DISCONNECTED)?;
        output.publish(&message, 0)
    })
}

pub unsafe extern "win64" fn NtReplyPort(handle: HANDLE, response: *const u8) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        reply(
            &port,
            Message::capture(response, port.cfg.max_message, false)?,
        )
    })
}

pub unsafe extern "win64" fn NtAlpcSendWaitReceivePort(
    handle: HANDLE,
    flags: u32,
    send_message: *const u8,
    send_attrs: *const u8,
    receive_message: *mut u8,
    length: *mut usize,
    receive_attrs: *mut u8,
    timeout: *const i64,
) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        if !port.cfg.alpc {
            return Err(STATUS_INVALID_PORT_HANDLE);
        }
        let answer = flags & REPLY_MESSAGE != 0;
        let sync = flags & SYNC_REQUEST != 0;
        let release = flags & 0x10000 != 0;
        if flags & !(REPLY_MESSAGE | SYNC_REQUEST | WAIT_USER_MODE | 0x10000) != 0
            || answer && sync
            || release && !answer
            || send_message.is_null() && (sync || answer)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if sync && receive_message.is_null() {
            return Err(STATUS_LPC_RECEIVE_BUFFER_EXPECTED);
        }
        if send_message.is_null() && receive_message.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let until = deadline(timeout)?;
        send_attributes(send_attrs)?;
        let output = if receive_message.is_null() {
            if !receive_attrs.is_null() || !length.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            None
        } else {
            Some(Output::alpc(receive_message, length, receive_attrs)?)
        };
        if !send_message.is_null() {
            let msg = Message::capture(send_message, port.cfg.max_message, false)?;
            if answer {
                reply(&port, msg)?;
            } else if let Some(response) = send(&port, msg, sync, until)? {
                let output = output.as_ref().ok_or(STATUS_LPC_RECEIVE_BUFFER_EXPECTED)?;
                return output.publish(&response, 0);
            }
        }
        if let Some(output) = output {
            receive(&port, &output, false, until)?;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn NtAlpcDisconnectPort(handle: HANDLE, flags: u32) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        if !port.cfg.alpc {
            return Err(STATUS_INVALID_PORT_HANDLE);
        }
        if flags != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if !port.active() || !port.disconnect() {
            return Err(STATUS_PORT_DISCONNECTED);
        }
        Ok(())
    })
}

// A declared data entry belongs to the blocked sender. It may be on that
// sender's stack, at the start of a live runtime heap allocation, or in a
// guest VM mapping. Never take an address from a caller's reply buffer.
impl DataEntry {
    unsafe fn capture(base: usize, size: usize) -> Result<Self> {
        let end = base.checked_add(size).ok_or(STATUS_ACCESS_VIOLATION)?;
        let t = teb::current();
        let low = teb::field::<usize>(t, teb::off::STACK_LIMIT);
        let high = teb::field::<usize>(t, teb::off::STACK_BASE);
        let stack = base >= low && end <= high;
        let entry = Self { base, size, stack };
        if entry.belongs_to_guest(size) {
            Ok(entry)
        } else {
            Err(STATUS_ACCESS_VIOLATION)
        }
    }
    unsafe fn belongs_to_guest(self, length: usize) -> bool {
        if length == 0 || self.stack {
            return true;
        }
        if !memory::is_guest_vm_addr(self.base) {
            return crate::heap::size(self.base as *mut c_void)
                .is_some_and(|bytes| bytes >= length);
        }
        let mut at = self.base;
        let end = at + length;
        while at < end {
            if !memory::is_guest_vm_addr(at) {
                return false;
            }
            let Some(region) = memory::query(at) else {
                return false;
            };
            let next = region.base_address.saturating_add(region.region_size);
            if next <= at || region.state != memory::MEM_COMMIT {
                return false;
            }
            at = next;
        }
        true
    }
}

unsafe fn transfer(
    handle: HANDLE,
    header: *const u8,
    index: u32,
    buffer: *mut u8,
    len: usize,
    copied: *mut usize,
    write_entry: bool,
) -> Result<()> {
    let port = port(handle)?;
    let head = read::<HEADER>(header)?;
    if !copied.is_null() {
        writable(copied.cast(), 8)?;
    }
    let state = lock();
    if !port.active() {
        return Err(STATUS_PORT_DISCONNECTED);
    }
    let request = state.pending(&head, Some(port.endpoint))?;
    let entry = request
        .entries
        .get(index as usize)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    if len > entry.size {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !entry.belongs_to_guest(len) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let ptr = entry.base as *mut u8;
    let (source, destination) = if write_entry {
        (buffer, ptr)
    } else {
        (ptr, buffer)
    };
    if !memory::guest_io_accessible(source as usize, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    writable(destination, len)?;
    // Hold the request until the copy is complete. Bounded staging also
    // supports overlap and guest pages sharing a protected host page.
    let reverse = (destination as usize) > (source as usize);
    let mut tmp = [0u8; 4096];
    let mut done = 0;
    while done < len {
        let n = tmp.len().min(len - done);
        let offset = if reverse { len - done - n } else { done };
        memory::read_guest_io_bytes(source.wrapping_add(offset), &mut tmp[..n])
            .map_err(|_| STATUS_ACCESS_VIOLATION)?;
        write(destination.wrapping_add(offset), &tmp[..n])?;
        done += n;
    }
    if !copied.is_null() {
        write(copied.cast(), &len.to_le_bytes())?;
    }
    drop(state);
    Ok(())
}

pub unsafe extern "win64" fn NtReadRequestData(
    handle: HANDLE,
    message: *const u8,
    index: u32,
    buffer: *mut u8,
    len: usize,
    copied: *mut usize,
) -> NTSTATUS {
    call(|| transfer(handle, message, index, buffer, len, copied, false))
}

pub unsafe extern "win64" fn NtWriteRequestData(
    handle: HANDLE,
    message: *const u8,
    index: u32,
    buffer: *const u8,
    len: usize,
    copied: *mut usize,
) -> NTSTATUS {
    call(|| transfer(handle, message, index, buffer.cast_mut(), len, copied, true))
}

unsafe fn impersonate(handle: HANDLE, message: *const u8, flags: usize) -> Result<()> {
    let port = port(handle)?;
    if flags != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let header = read::<HEADER>(message)?;
    let state = lock();
    if !port.active() {
        return Err(STATUS_PORT_DISCONNECTED);
    }
    state.pending(&header, Some(port.endpoint))?;
    // No guest token is attached to a port message. Do not change the
    // receiver's token or fall through to host credentials.
    Err(STATUS_CANNOT_IMPERSONATE)
}

pub unsafe extern "win64" fn NtImpersonateClientOfPort(
    handle: HANDLE,
    message: *const u8,
) -> NTSTATUS {
    call(|| impersonate(handle, message, 0))
}

pub unsafe extern "win64" fn NtAlpcImpersonateClientOfPort(
    handle: HANDLE,
    message: *const u8,
    flags: usize,
) -> NTSTATUS {
    call(|| impersonate(handle, message, flags))
}

struct DeathNotice {
    endpoint: Endpoint,
    sender: Identity,
    created: u64,
}

impl Drop for DeathNotice {
    fn drop(&mut self) {
        let mut state = lock();
        if let Ok(link) = state.link(self.endpoint) {
            state.notify(
                link,
                self.endpoint,
                CLIENT_DIED,
                self.sender,
                &self.created.to_le_bytes(),
            );
            drop(state);
            wake();
        }
    }
}

thread_local! {
    static NOTICES:RefCell<Vec<DeathNotice>>=const {RefCell::new(Vec::new())};
}

pub unsafe extern "win64" fn NtRegisterThreadTerminatePort(handle: HANDLE) -> NTSTATUS {
    call(|| {
        let port = port(handle)?;
        if !port.active() {
            return Err(STATUS_PORT_DISCONNECTED);
        }
        lock().link(port.endpoint)?;
        let sender = Identity::current();
        let created = thread::ensure_current_thread_object().times_100ns().0;
        NOTICES.with(|list| {
            list.borrow_mut().push(DeathNotice {
                endpoint: port.endpoint,
                sender,
                created,
            })
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn with_name<T>(name: &str, f: impl FnOnce(*const u8, *const c_void) -> T) -> T {
        let words = super::super::registry::wide(name);
        let mut desc = [0u8; 17];
        desc[1..3].copy_from_slice(&(words.len() as u16).to_le_bytes());
        desc[3..5].copy_from_slice(&(words.len() as u16).to_le_bytes());
        desc[9..17].copy_from_slice(&(words.as_ptr() as usize).to_le_bytes());
        let mut attrs = [0u8; 49];
        attrs[1..5].copy_from_slice(&48u32.to_le_bytes());
        attrs[17..25].copy_from_slice(&(desc.as_ptr().wrapping_add(1) as usize).to_le_bytes());
        attrs[25..29].copy_from_slice(&OBJ_CASE_INSENSITIVE.to_le_bytes());
        f(
            desc.as_ptr().wrapping_add(1),
            attrs.as_ptr().wrapping_add(1).cast(),
        )
    }

    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            handles::close(self.0);
        }
    }

    unsafe fn listener(name: &str, alpc: bool) -> Owned {
        with_name(name, |_, attrs| {
            let mut h = null_mut();
            let status = if alpc {
                NtAlpcCreatePort(&mut h, attrs, null())
            } else {
                NtCreatePort(&mut h, attrs, 64, 160, 0)
            };
            assert_eq!(status, STATUS_SUCCESS);
            assert!(!h.is_null());
            Owned(h)
        })
    }
    fn qos() -> [u8; 12] {
        let mut bytes = [0u8; 12];
        bytes[0] = 12;
        bytes[4] = 2;
        bytes
    }

    #[test]
    fn alpc_attributes_unnamed_creation_named_collision_and_last_close() {
        unsafe {
            let mut port_attrs = [0u8; 73];
            port_attrs[17..25].copy_from_slice(&1024usize.to_le_bytes());
            let mut output = [0xa5u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                NtAlpcCreatePort(null_mut(), null(), null()),
                STATUS_ACCESS_VIOLATION
            );
            let ptr = port_attrs.as_ptr().add(1);
            for i in 0..32 {
                port_attrs[1..5].copy_from_slice(&(1u32 << i).to_le_bytes());
                let result = NtAlpcCreatePort(out, null(), ptr);
                if i == 20 {
                    assert_eq!(result, STATUS_INVALID_PARAMETER);
                    assert!(out.read_unaligned().is_null());
                } else {
                    assert_eq!(result, STATUS_SUCCESS);
                    let h = out.read_unaligned();
                    assert_eq!(handles::get(h).unwrap().type_name(), "ALPC Port");
                    assert!(handles::close(h));
                }
            }
            assert_eq!((output[0], output[9]), (0xa5, 0xa5));
            let path = "\\BaseNamedObjects\\LpcCreateAndClose";
            let server = listener(path, true);
            let obj = handles::get(server.0).unwrap();
            assert_eq!(name(&*obj).as_deref(), Some(path));
            let duplicate = Owned(handles::insert(obj.clone()));
            drop(server);
            let lower = path.to_ascii_lowercase();
            with_name(&lower, |_, oa| {
                assert_eq!(
                    NtAlpcCreatePort(out, oa, null()),
                    STATUS_OBJECT_NAME_COLLISION
                );
                assert!(out.read_unaligned().is_null());
            });
            drop(duplicate);
            assert!(!obj.has_open_handles());
            let _fresh = listener(path, true);
        }
    }

    #[test]
    fn invalid_frames_timeouts_and_unsupported_views_preserve_sentinels() {
        unsafe {
            let mut h = 0x123usize as HANDLE;
            let mut buf = [0xa5u8; 80];
            let mut context = 0x4321usize;
            let mut bad = [0u8; 48];
            bad[0] = 39;
            assert_eq!(
                NtCreatePort(&mut h, bad.as_ptr().cast(), 36, 160, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtCreatePort(&mut h, null(), 129, 160, 0),
                STATUS_INVALID_PARAMETER_3
            );
            assert_eq!(
                NtCreatePort(&mut h, null(), 64, 513, 0),
                STATUS_INVALID_PARAMETER_4
            );
            assert_eq!(
                NtConnectPort(
                    &mut h,
                    null(),
                    qos().as_ptr(),
                    bad.as_mut_ptr().cast(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(h as usize, 0x123);
            let server = listener("\\LpcPollSentinels", false);
            for timeout in [0i64, 1, -10_000] {
                assert_eq!(
                    NtReplyWaitReceivePortEx(
                        server.0,
                        &mut context,
                        null(),
                        buf.as_mut_ptr(),
                        &timeout
                    ),
                    STATUS_TIMEOUT
                );
                assert_eq!(buf, [0xa5; 80]);
                assert_eq!(context, 0x4321);
            }
            let mut raw = [0u8; 80];
            raw[2] = 39;
            assert_eq!(
                NtReplyPort(server.0, raw.as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            raw[2] = 40;
            raw[0] = 1;
            assert_eq!(
                NtReplyPort(server.0, raw.as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            raw[0] = 0;
            raw[2] = 161;
            assert_eq!(
                NtReplyPort(server.0, raw.as_ptr()),
                STATUS_PORT_MESSAGE_TOO_LONG
            );
            raw[2] = 64;
            raw[6] = 56;
            raw[56] = 1;
            assert_eq!(
                NtRequestWaitReplyPort(server.0, raw.as_ptr(), buf.as_mut_ptr()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(buf, [0xa5; 80]);
            assert_eq!(
                NtReplyWaitReceivePortEx(
                    server.0,
                    &mut context,
                    null(),
                    buf.as_mut_ptr(),
                    1usize as *const i64
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtListenPort(null_mut(), buf.as_mut_ptr()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(NtCompleteConnectPort(server.0), STATUS_INVALID_PORT_HANDLE);
            assert_eq!(
                NtRegisterThreadTerminatePort(server.0),
                STATUS_INVALID_PORT_HANDLE
            );
        }
    }

    #[test]
    fn synchronous_lpc_copy_authority_and_client_exit_notification() {
        unsafe {
            const PATH: &str = "\\BaseNamedObjects\\LpcSynchronousFixture";
            let server = listener(PATH, false);
            let unrelated = listener("\\LpcUnrelatedFixture", false);
            let worker = std::thread::spawn(|| {
                let mut client = null_mut();
                let mut hello = *b"ping";
                let mut n = 4u32;
                let mut maximum = 0u32;
                let status = with_name(PATH, |name, _| {
                    NtConnectPort(
                        &mut client,
                        name,
                        qos().as_ptr(),
                        null_mut(),
                        null_mut(),
                        &mut maximum,
                        hello.as_mut_ptr(),
                        &mut n,
                    )
                });
                assert_eq!(status, STATUS_SUCCESS);
                assert_eq!((&hello, n, maximum), (b"pong", 4, 160));
                assert_eq!(NtRegisterThreadTerminatePort(client), STATUS_SUCCESS);
                let mut storage = *b"~orig!";
                let mut req = Message::build(&[0; 32]).bytes;
                req[6..8].copy_from_slice(&48u16.to_le_bytes());
                req[40..44].copy_from_slice(b"ping");
                req[48..52].copy_from_slice(&1u32.to_le_bytes());
                req[56..64].copy_from_slice(&(storage.as_mut_ptr().add(1) as usize).to_le_bytes());
                req[64..68].copy_from_slice(&4u32.to_le_bytes());
                let copy = req.clone();
                let mut response = [0xa5u8; 161];
                assert_eq!(
                    NtRequestWaitReplyPort(client, req.as_ptr(), response.as_mut_ptr().add(1)),
                    STATUS_SUCCESS
                );
                assert_eq!(req, copy);
                assert_eq!(response[0], 0xa5);
                assert_eq!(u16_at(&response, 5), REPLY);
                assert_eq!(&response[41..45], b"done");
                assert_eq!(response[45], 0xa5);
                assert_eq!(storage, *b"~edit!");
                client as usize
            });
            let mut msg = [0u8; 160];
            let timeout = -50_000_000i64;
            let mut context = 0xbaadusize;
            assert_eq!(
                NtReplyWaitReceivePortEx(
                    server.0,
                    &mut context,
                    null(),
                    msg.as_mut_ptr(),
                    &timeout
                ),
                STATUS_SUCCESS
            );
            assert_eq!(context, 0);
            assert_eq!(u16_at(&msg, 4), CONNECT);
            assert_eq!(&msg[40..44], b"ping");
            let sender = word(&msg, 16);
            msg[40..44].copy_from_slice(b"pong");
            let mut h = null_mut();
            let token = 0x9876_5432_1000_1234usize;
            assert_eq!(
                NtAcceptConnectPort(&mut h, token, msg.as_ptr(), 1, null_mut(), null_mut()),
                STATUS_SUCCESS
            );
            let accepted = Owned(h);
            assert_eq!(NtCompleteConnectPort(h), STATUS_SUCCESS);
            assert_eq!(NtCompleteConnectPort(h), STATUS_INVALID_PORT_HANDLE);
            assert_eq!(
                NtReplyWaitReceivePortEx(
                    server.0,
                    &mut context,
                    null(),
                    msg.as_mut_ptr(),
                    &timeout
                ),
                STATUS_SUCCESS
            );
            assert_eq!(context, token);
            assert_eq!(u16_at(&msg, 4), REQUEST);
            assert_eq!(word(&msg, 16), sender);
            let mut data = [0xa5; 6];
            let mut count = 17usize;
            let dest = data.as_mut_ptr().add(1);
            assert_eq!(
                NtReadRequestData(unrelated.0, msg.as_ptr(), 0, dest, 4, &mut count),
                STATUS_REPLY_MESSAGE_MISMATCH
            );
            assert_eq!(
                NtReadRequestData(server.0, msg.as_ptr(), 1, dest, 4, &mut count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtReadRequestData(server.0, msg.as_ptr(), 0, dest, 5, &mut count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((data, count), ([0xa5; 6], 17));
            // Spoofing the returned descriptor cannot redirect a transfer.
            msg[56..64].fill(0);
            assert_eq!(
                NtReadRequestData(server.0, msg.as_ptr(), 0, dest, 4, &mut count),
                STATUS_SUCCESS
            );
            assert_eq!((&data, count), (b"\xa5orig\xa5", 4));
            assert_eq!(
                NtWriteRequestData(accepted.0, msg.as_ptr(), 0, b"edit".as_ptr(), 4, &mut count),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtImpersonateClientOfPort(h, msg.as_ptr()),
                STATUS_CANNOT_IMPERSONATE
            );
            msg[..4].copy_from_slice(&[4, 0, 44, 0]);
            msg[6..8].fill(0);
            msg[40..44].copy_from_slice(b"done");
            assert_eq!(
                NtReplyPort(unrelated.0, msg.as_ptr()),
                STATUS_REPLY_MESSAGE_MISMATCH
            );
            let answered = msg;
            assert_eq!(
                NtReplyWaitReceivePortEx(
                    server.0,
                    &mut context,
                    answered.as_ptr(),
                    msg.as_mut_ptr(),
                    &timeout
                ),
                STATUS_SUCCESS
            );
            assert_eq!(u16_at(&msg, 4), CLIENT_DIED);
            assert_eq!(word(&msg, 16), sender);
            assert_eq!(context, token);
            let client = Owned(worker.join().unwrap() as HANDLE);
            assert_eq!(
                NtReplyPort(h, answered.as_ptr()),
                STATUS_REPLY_MESSAGE_MISMATCH
            );
            assert_eq!(
                NtReadRequestData(h, answered.as_ptr(), 0, dest, 4, &mut count),
                STATUS_REPLY_MESSAGE_MISMATCH
            );
            drop(client);
            assert_eq!(
                NtReplyWaitReceivePortEx(h, null_mut(), null(), msg.as_mut_ptr(), &timeout),
                STATUS_SUCCESS
            );
            assert_eq!(u16_at(&msg, 4), PORT_CLOSED);
        }
    }

    const LIMIT: i64 = -50_000_000;

    unsafe fn alpc_connect(path: &str, timeout: &i64, out: &mut HANDLE) -> NTSTATUS {
        with_name(path, |name, _| {
            NtAlpcConnectPort(
                out,
                name,
                null(),
                null(),
                0,
                null(),
                null_mut(),
                null_mut(),
                null(),
                null_mut(),
                timeout,
            )
        })
    }

    unsafe fn alpc_send(handle: HANDLE, input: &[u8]) -> NTSTATUS {
        NtAlpcSendWaitReceivePort(
            handle,
            0,
            input.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    }

    unsafe fn alpc_receive(
        handle: HANDLE,
        buf: &mut [u8],
        attr: *mut u8,
        timeout: &i64,
    ) -> (NTSTATUS, usize) {
        let mut n = buf.len();
        let status = NtAlpcSendWaitReceivePort(
            handle,
            0,
            null(),
            null(),
            buf.as_mut_ptr(),
            &mut n,
            attr,
            timeout,
        );
        (status, n)
    }

    #[test]
    fn alpc_timeout_refusal_and_cancelled_request_leave_no_dangling_frames() {
        unsafe {
            const PATH: &str = "\\RPC Control\\AlpcCancellations";
            let listener = listener(PATH, true);
            let mut sentinel = 7usize as HANDLE;
            assert_eq!(alpc_connect(PATH, &0, &mut sentinel), STATUS_TIMEOUT);
            assert_eq!(sentinel as usize, 7);
            let mut message = [0xa5u8; 80];
            assert_eq!(
                alpc_receive(listener.0, &mut message, null_mut(), &0),
                (STATUS_TIMEOUT, 80)
            );
            assert_eq!(message, [0xa5; 80]);
            let worker = std::thread::spawn(|| {
                let mut out = 7usize as HANDLE;
                assert_eq!(
                    alpc_connect(PATH, &LIMIT, &mut out),
                    STATUS_PORT_CONNECTION_REFUSED
                );
                assert_eq!(out as usize, 7);
                assert_eq!(alpc_connect(PATH, &LIMIT, &mut out), STATUS_SUCCESS);
                let client = Owned(out);
                let ping = Message::build(b"cancel me");
                let mut answer = [0xa5u8; 100];
                let mut n = answer.len();
                assert_eq!(
                    NtAlpcSendWaitReceivePort(
                        client.0,
                        SYNC_REQUEST,
                        ping.bytes.as_ptr(),
                        null(),
                        answer.as_mut_ptr(),
                        &mut n,
                        null_mut(),
                        &LIMIT
                    ),
                    STATUS_PORT_DISCONNECTED
                );
                assert_eq!(n, 100);
                assert_eq!(answer, [0xa5; 100]);
            });

            assert_eq!(
                alpc_receive(listener.0, &mut message, null_mut(), &LIMIT),
                (STATUS_SUCCESS, HEADER)
            );
            assert_eq!(u16_at(&message, 4), CONTINUATION | CONNECT);
            assert_eq!(
                NtAlpcAcceptConnectPort(
                    &mut sentinel,
                    listener.0,
                    0,
                    null(),
                    null(),
                    0,
                    message.as_ptr(),
                    null(),
                    0
                ),
                STATUS_SUCCESS
            );
            assert_eq!(sentinel as usize, 7);
            assert_eq!(
                alpc_receive(listener.0, &mut message[..39], null_mut(), &LIMIT),
                (STATUS_BUFFER_TOO_SMALL, HEADER)
            );
            let mut attrs = [0xa5u8; 42];
            attrs[1..5].copy_from_slice(&CONTEXT_ATTR.to_le_bytes());
            let attr = attrs.as_mut_ptr().add(1);
            assert_eq!(
                alpc_receive(listener.0, &mut message, attr, &LIMIT),
                (STATUS_SUCCESS, HEADER)
            );
            assert_eq!(u32_at(&attrs, 5), CONTEXT_ATTR);
            assert_eq!(word(&attrs, 9), 0);
            let mut server = null_mut();
            let ctx = 0x1357_9bdf_2468_ace0usize;
            assert_eq!(
                NtAlpcAcceptConnectPort(
                    &mut server,
                    listener.0,
                    0,
                    null(),
                    null(),
                    ctx,
                    message.as_ptr(),
                    null(),
                    1
                ),
                STATUS_SUCCESS
            );
            let server = Owned(server);
            assert_eq!(
                alpc_receive(listener.0, &mut message, attr, &LIMIT),
                (STATUS_SUCCESS, HEADER + 9)
            );
            assert_eq!(
                (&message[40..49], u16_at(&message, 4)),
                (b"cancel me".as_slice(), CONTINUATION | REQUEST)
            );
            assert_eq!(word(&attrs, 9), ctx);
            assert_eq!(u32_at(&attrs, 29), u32_at(&message, 24));
            assert_eq!((attrs[0], attrs[41]), (0xa5, 0xa5));
            assert_eq!(
                NtAlpcImpersonateClientOfPort(server.0, message.as_ptr(), 0),
                STATUS_CANNOT_IMPERSONATE
            );
            assert_eq!(NtAlpcDisconnectPort(server.0, 1), STATUS_INVALID_PARAMETER);
            assert_eq!(NtAlpcDisconnectPort(server.0, 0), STATUS_SUCCESS);
            assert_eq!(NtAlpcDisconnectPort(server.0, 0), STATUS_PORT_DISCONNECTED);
            worker.join().unwrap();
            let end = port(server.0).unwrap().endpoint;
            let Endpoint::Server(id) = end else {
                panic!("missing endpoint")
            };
            let state = lock();
            assert!(!state.links.contains_key(&id));
            assert!(!state.pending.contains_key(&u32_at(&message, 24)));
            assert!(!state
                .queue
                .iter()
                .any(|m| m.route.target == Endpoint::Client(id)));
        }
    }

    #[test]
    fn datagrams_are_fifo_before_close_and_failed_reply_is_not_requeued() {
        unsafe {
            const PATH: &str = "\\AlpcFlush";
            let listener = listener(PATH, true);
            let worker = std::thread::spawn(|| {
                let mut out = null_mut();
                assert_eq!(alpc_connect(PATH, &LIMIT, &mut out), STATUS_SUCCESS);
                let client = Owned(out);
                for tag in 0..5u8 {
                    let body = Message::build(&[tag]);
                    assert_eq!(alpc_send(client.0, &body.bytes), STATUS_SUCCESS);
                }
            });
            let mut buf = [0xa5; 72];
            assert_eq!(
                alpc_receive(listener.0, &mut buf, null_mut(), &LIMIT),
                (STATUS_SUCCESS, HEADER)
            );
            let mut server = null_mut();
            assert_eq!(
                NtAlpcAcceptConnectPort(
                    &mut server,
                    listener.0,
                    0,
                    null(),
                    null(),
                    0,
                    buf.as_ptr(),
                    null(),
                    1
                ),
                STATUS_SUCCESS
            );
            let server = Owned(server);
            worker.join().unwrap();
            for tag in 0..5u8 {
                let h = if tag % 2 == 0 { listener.0 } else { server.0 };
                assert_eq!(
                    alpc_receive(h, &mut buf, null_mut(), &0),
                    (STATUS_SUCCESS, 41)
                );
                assert_eq!((u16_at(&buf, 4), buf[40]), (CONTINUATION | DATAGRAM, tag));
                assert_eq!(
                    NtAlpcSendWaitReceivePort(
                        h,
                        REPLY_MESSAGE,
                        buf.as_ptr(),
                        null(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null()
                    ),
                    STATUS_REPLY_MESSAGE_MISMATCH
                );
            }
            assert_eq!(
                alpc_receive(server.0, &mut buf, null_mut(), &0),
                (STATUS_SUCCESS, HEADER)
            );
            assert_eq!(u16_at(&buf, 4), CONTINUATION | PORT_CLOSED);
            assert_eq!(
                alpc_receive(server.0, &mut buf, null_mut(), &0),
                (STATUS_PORT_DISCONNECTED, buf.len())
            );
            assert_eq!(
                alpc_receive(listener.0, &mut buf, null_mut(), &0),
                (STATUS_TIMEOUT, buf.len())
            );
        }
    }

    #[test]
    fn grants_narrowing_identity_waitable_and_reference_full_port() {
        unsafe {
            assert_eq!(
                reference_full_port(null_mut()).err(),
                Some(STATUS_INVALID_HANDLE)
            );
            assert_eq!(
                reference_full_port(0xdeadusize as HANDLE).err(),
                Some(STATUS_INVALID_HANDLE)
            );
            assert_eq!(
                reference_full_port(handles::CURRENT_PROCESS).err(),
                Some(STATUS_OBJECT_TYPE_MISMATCH)
            );
            assert_eq!(
                reference_full_port(handles::CURRENT_THREAD).err(),
                Some(STATUS_OBJECT_TYPE_MISMATCH)
            );
            let other_obj: Arc<dyn KObject> = Arc::new(handles::Opaque("Other"));
            assert!(Arc::ptr_eq(identity(&other_obj), &other_obj));
            assert_eq!(basic_info(&*other_obj), None);
            let passthrough = duplicate_grant(other_obj.clone(), 0).unwrap();
            assert!(Arc::ptr_eq(&passthrough, &other_obj));
            let other = Owned(handles::insert(other_obj));
            assert_eq!(
                reference_full_port(other.0).err(),
                Some(STATUS_OBJECT_TYPE_MISMATCH)
            );

            let mut port_attrs = [0u8; 72];
            port_attrs[0..4].copy_from_slice(&WAITABLE.to_le_bytes());
            let mut h = null_mut();
            assert_eq!(
                NtAlpcCreatePort(&mut h, null(), port_attrs.as_ptr()),
                STATUS_SUCCESS
            );
            let waitable_port = Owned(h);
            let orig = handles::get(waitable_port.0).unwrap();
            assert_eq!(basic_info(&*orig), Some((PORT_ALL_ACCESS, 1, 2)));
            assert!(orig.waitable().is_some());

            let pinned = reference_full_port(waitable_port.0).unwrap();
            assert_eq!(pinned.type_name(), "ALPC Port");
            assert!(Arc::ptr_eq(&pinned, identity(&orig)));
            assert_eq!(basic_info(&*orig), Some((PORT_ALL_ACCESS, 1, 3)));
            drop(pinned);
            assert_eq!(basic_info(&*orig), Some((PORT_ALL_ACCESS, 1, 2)));

            for bad in [0x0000_0002u32, 0x0100_0000, 0x0400_0000, u32::MAX] {
                assert_eq!(
                    duplicate_grant(orig.clone(), bad).err(),
                    Some(DuplicateError::AccessDenied)
                );
            }

            let full_all = duplicate_grant(orig.clone(), 0x1000_0000).unwrap();
            let full_max = duplicate_grant(orig.clone(), MAXIMUM_ALLOWED).unwrap();
            let full_dup = Owned(handles::insert(full_all));
            let full_ref = reference_full_port(full_dup.0).unwrap();
            assert!(Arc::ptr_eq(&full_ref, identity(&orig)));
            assert_eq!(basic_info(&*full_max), Some((PORT_ALL_ACCESS, 2, 4)));
            drop(full_ref);
            drop(full_dup);
            assert_eq!(basic_info(&*orig), Some((PORT_ALL_ACCESS, 1, 2)));

            let write_obj = duplicate_grant(orig.clone(), 0x4000_0000).unwrap();
            let exec_obj = duplicate_grant(orig.clone(), 0x2000_0000).unwrap();
            assert_eq!(basic_info(&*write_obj).unwrap().0, 0x0001_0001);
            assert_eq!(basic_info(&*exec_obj).unwrap().0, 0);
            drop(write_obj);
            drop(exec_obj);

            let read_obj = duplicate_grant(orig.clone(), 0x8000_0000).unwrap();
            assert!(!Arc::ptr_eq(&orig, &read_obj));
            assert!(Arc::ptr_eq(identity(&orig), identity(&read_obj)));
            let read_dup = Owned(handles::insert(read_obj.clone()));
            assert_eq!(basic_info(&*orig), Some((PORT_ALL_ACCESS, 2, 3)));
            assert_eq!(basic_info(&*read_obj), Some((0x0002_0001, 2, 3)));
            assert!(read_obj.waitable().is_none());
            assert_eq!(read_obj.wait_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                reference_full_port(read_dup.0).err(),
                Some(STATUS_ACCESS_DENIED)
            );

            for partial in [0x001f_0000u32, 0x000f_0001, PORT_CONNECT, 0] {
                let narrowed = Owned(handles::insert(duplicate_grant(orig.clone(), partial).unwrap()));
                assert_eq!(
                    reference_full_port(narrowed.0).err(),
                    Some(STATUS_ACCESS_DENIED)
                );
            }

            for elevated in [
                PORT_ALL_ACCESS,
                0x1000_0000,
                0x4000_0000,
                SYNCHRONIZE,
                MAXIMUM_ALLOWED | SYNCHRONIZE,
            ] {
                assert_eq!(
                    duplicate_grant(read_obj.clone(), elevated).err(),
                    Some(DuplicateError::AccessDenied)
                );
            }
            let same_max = duplicate_grant(read_obj.clone(), MAXIMUM_ALLOWED).unwrap();
            assert_eq!(basic_info(&*same_max).unwrap().0, 0x0002_0001);
            let connect_only = duplicate_grant(read_obj.clone(), PORT_CONNECT).unwrap();
            assert_eq!(basic_info(&*connect_only).unwrap().0, PORT_CONNECT);
            drop(connect_only);
            drop(read_dup);
            drop(waitable_port);

            let mut legacy_h = null_mut();
            assert_eq!(
                NtCreatePort(&mut legacy_h, null(), 64, 160, 0),
                STATUS_SUCCESS
            );
            let legacy = Owned(legacy_h);
            let legacy_obj = handles::get(legacy.0).unwrap();
            assert_eq!(basic_info(&*legacy_obj), Some((PORT_ALL_ACCESS, 1, 2)));
            assert!(legacy_obj.waitable().is_none());
            assert_eq!(legacy_obj.wait_error(), err::ERROR_INVALID_HANDLE);
            assert!(reference_full_port(legacy.0).is_ok());

            const NAMED: &str = "\\BaseNamedObjects\\LpcGrantLifecycle";
            let named = listener(NAMED, true);
            let named_obj = handles::get(named.0).unwrap();
            let named_pin = reference_full_port(named.0).unwrap();
            let named_narrow = duplicate_grant(named_obj, 0x8000_0000).unwrap();
            assert_eq!(name(&*named_narrow).as_deref(), Some(NAMED));
            let named_dup = Owned(handles::insert(named_narrow.clone()));
            drop(named);
            assert!(named_narrow.has_open_handles());
            assert_eq!(basic_info(&*named_narrow), Some((0x0002_0001, 1, 4)));
            with_name(NAMED, |_, oa| {
                let mut collide = null_mut();
                assert_eq!(
                    NtAlpcCreatePort(&mut collide, oa, null()),
                    STATUS_OBJECT_NAME_COLLISION
                );
            });
            drop(named_dup);
            assert!(!named_pin.has_open_handles());
            let _recreated = listener(NAMED, true);
            drop(named_pin);
        }
    }

    #[test]
    fn server_and_client_producers_track_grants_identity_and_last_close() {
        unsafe {
            const PATH: &str = "\\AlpcGrantProducers";
            let listener = listener(PATH, true);
            let worker = std::thread::spawn(|| {
                let mut out = null_mut();
                assert_eq!(alpc_connect(PATH, &LIMIT, &mut out), STATUS_SUCCESS);
                let client = Owned(out);
                let orig = handles::get(client.0).unwrap();
                assert_eq!(basic_info(&*orig), Some((PORT_ALL_ACCESS, 1, 2)));
                let full_ref = reference_full_port(client.0).unwrap();
                assert!(Arc::ptr_eq(&full_ref, identity(&orig)));
                drop(full_ref);

                let narrow_obj = duplicate_grant(orig.clone(), 0x8000_0000).unwrap();
                assert!(Arc::ptr_eq(identity(&orig), identity(&narrow_obj)));
                let narrow = Owned(handles::insert(narrow_obj.clone()));
                assert_eq!(
                    reference_full_port(narrow.0).err(),
                    Some(STATUS_ACCESS_DENIED)
                );
                assert_eq!(basic_info(&*narrow_obj), Some((0x0002_0001, 2, 3)));
                drop(client);
                assert_eq!(basic_info(&*narrow_obj), Some((0x0002_0001, 1, 2)));

                let ping = Message::build(b"ok");
                assert_eq!(alpc_send(narrow.0, &ping.bytes), STATUS_SUCCESS);
                let closed = narrow.0;
                drop(narrow);
                assert_eq!(
                    reference_full_port(closed).err(),
                    Some(STATUS_INVALID_HANDLE)
                );
            });

            let mut buf = [0u8; 72];
            assert_eq!(
                alpc_receive(listener.0, &mut buf, null_mut(), &LIMIT),
                (STATUS_SUCCESS, HEADER)
            );
            let mut srv_h = null_mut();
            assert_eq!(
                NtAlpcAcceptConnectPort(
                    &mut srv_h,
                    listener.0,
                    0,
                    null(),
                    null(),
                    0,
                    buf.as_ptr(),
                    null(),
                    1
                ),
                STATUS_SUCCESS
            );
            let server = Owned(srv_h);
            let srv_orig = handles::get(server.0).unwrap();
            assert_eq!(basic_info(&*srv_orig), Some((PORT_ALL_ACCESS, 1, 2)));
            let srv_ref = reference_full_port(server.0).unwrap();
            assert!(Arc::ptr_eq(&srv_ref, identity(&srv_orig)));
            drop(srv_ref);

            let srv_narrow_obj = duplicate_grant(srv_orig.clone(), 0).unwrap();
            assert!(Arc::ptr_eq(identity(&srv_orig), identity(&srv_narrow_obj)));
            let srv_narrow = Owned(handles::insert(srv_narrow_obj.clone()));
            assert_eq!(
                reference_full_port(srv_narrow.0).err(),
                Some(STATUS_ACCESS_DENIED)
            );
            drop(server);
            assert_eq!(basic_info(&*srv_narrow_obj), Some((0, 1, 2)));

            worker.join().unwrap();
            assert_eq!(
                alpc_receive(srv_narrow.0, &mut buf, null_mut(), &LIMIT),
                (STATUS_SUCCESS, HEADER + 2)
            );
            assert_eq!((u16_at(&buf, 4), &buf[40..42]), (CONTINUATION | DATAGRAM, b"ok".as_slice()));
            assert_eq!(
                alpc_receive(srv_narrow.0, &mut buf, null_mut(), &LIMIT),
                (STATUS_SUCCESS, HEADER)
            );
            assert_eq!(u16_at(&buf, 4), CONTINUATION | PORT_CLOSED);
        }
    }
}
