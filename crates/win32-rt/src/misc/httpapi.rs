// Ported from Wine 11.23 dlls/httpapi/ and include/http.h (LGPL-2.1-or-later)
//! `httpapi.dll`: Windows HTTP Server API (v1 & v2) backed by real `TcpListener`
//! HTTP/1.1 servers, URL-prefix routing, request queues, entity-body streaming,
//! response serialization, fragment cache, and service configuration store.

use crate::kernel32::file::OVERLAPPED;
use self::completion::Completion;
use crate::strings::{read_wide_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{DWORD, HANDLE, LPCWSTR, LPVOID, ULONGLONG};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

mod completion;
mod local622;
pub(crate) use local622::local_request;

// ---------------------------------------------------------------------------
// Constants & error codes (http.h / winerror.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_HANDLE_EOF: DWORD = 38;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_CALL_NOT_IMPLEMENTED: DWORD = 120;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_ALREADY_EXISTS: DWORD = 183;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_NO_MORE_ITEMS: DWORD = 259;
const ERROR_OPERATION_ABORTED: DWORD = 995;
const ERROR_IO_PENDING: DWORD = 997;
const ERROR_NOACCESS: DWORD = 998;
const ERROR_CONNECTION_INVALID: DWORD = 1229;
const ERROR_REVISION_MISMATCH: DWORD = 1306;

pub const HTTP_INITIALIZE_SERVER: DWORD = 0x0000_0001;
pub const HTTP_INITIALIZE_CONFIG: DWORD = 0x0000_0002;
pub const HTTP_RECEIVE_REQUEST_FLAG_COPY_BODY: DWORD = 0x0000_0001;
pub const HTTP_SEND_RESPONSE_FLAG_DISCONNECT: DWORD = 0x0000_0001;
pub const HTTP_SEND_RESPONSE_FLAG_MORE_DATA: DWORD = 0x0000_0002;
pub const HTTP_URL_FLAG_REMOVE_ALL: DWORD = 0x0000_0001;
pub const HTTP_CREATE_REQUEST_QUEUE_FLAG_OPEN_EXISTING: DWORD = 0x0000_0001;

pub const HTTP_REQUEST_FLAG_MORE_ENTITY_BODY_EXISTS: DWORD = 0x0000_0001;

pub const HTTP_DATA_CHUNK_FROM_MEMORY: u32 = 0;
pub const HTTP_DATA_CHUNK_FROM_FILE_HANDLE: u32 = 1;
pub const HTTP_DATA_CHUNK_FROM_FRAGMENT_CACHE: u32 = 2;

pub const HTTP_SERVER_LOGGING_PROPERTY: u32 = 1;
pub const HTTP_SERVER_QOS_PROPERTY: u32 = 2;
pub const HTTP_SERVER_TIMEOUTS_PROPERTY: u32 = 3;
pub const HTTP_SERVER_QUEUE_LENGTH_PROPERTY: u32 = 4;
pub const HTTP_SERVER_STATE_PROPERTY: u32 = 5;
pub const HTTP_SERVER_503_VERBOSITY_PROPERTY: u32 = 6;
pub const HTTP_SERVER_BINDING_PROPERTY: u32 = 7;

pub const HTTP_HEADER_REQUEST_MAX: usize = 41;
pub const HTTP_HEADER_RESPONSE_MAX: usize = 30;
const HTTP_HEADER_DATE: usize = 2;
const HTTP_HEADER_CONTENT_LENGTH: usize = 11;

const REQUEST_HEADER_NAMES: [&str; HTTP_HEADER_REQUEST_MAX] = [
    "cache-control",
    "connection",
    "date",
    "keep-alive",
    "pragma",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "via",
    "warning",
    "allow",
    "content-length",
    "content-type",
    "content-encoding",
    "content-language",
    "content-location",
    "content-md5",
    "content-range",
    "expires",
    "last-modified",
    "accept",
    "accept-charset",
    "accept-encoding",
    "accept-language",
    "authorization",
    "cookie",
    "expect",
    "from",
    "host",
    "if-match",
    "if-modified-since",
    "if-none-match",
    "if-range",
    "if-unmodified-since",
    "max-forwards",
    "proxy-authorization",
    "referer",
    "range",
    "te",
    "translate",
    "user-agent",
];

const RESPONSE_HEADER_NAMES: [&str; HTTP_HEADER_RESPONSE_MAX] = [
    "Cache-Control",
    "Connection",
    "Date",
    "Keep-Alive",
    "Pragma",
    "Trailer",
    "Transfer-Encoding",
    "Upgrade",
    "Via",
    "Warning",
    "Allow",
    "Content-Length",
    "Content-Type",
    "Content-Encoding",
    "Content-Language",
    "Content-Location",
    "Content-MD5",
    "Content-Range",
    "Expires",
    "Last-Modified",
    "Accept-Ranges",
    "Age",
    "ETag",
    "Location",
    "Proxy-Authenticate",
    "Retry-After",
    "Server",
    "Set-Cookie",
    "Vary",
    "WWW-Authenticate",
];

// ---------------------------------------------------------------------------
// ABI structures (http.h, x64 layout verified)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpApiVersion {
    pub major: u16,
    pub minor: u16,
}
const _: () = assert!(std::mem::size_of::<HttpApiVersion>() == 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct HttpVersion {
    pub major: u16,
    pub minor: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpCookedUrl {
    pub full_url_length: u16,
    pub host_length: u16,
    pub abs_path_length: u16,
    pub query_string_length: u16,
    pub p_full_url: *const u16,
    pub p_host: *const u16,
    pub p_abs_path: *const u16,
    pub p_query_string: *const u16,
}
const _: () = assert!(std::mem::size_of::<HttpCookedUrl>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpTransportAddress {
    pub p_remote_address: *mut u8,
    pub p_local_address: *mut u8,
}
const _: () = assert!(std::mem::size_of::<HttpTransportAddress>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpUnknownHeader {
    pub name_length: u16,
    pub raw_value_length: u16,
    pub p_name: *const u8,
    pub p_raw_value: *const u8,
}
const _: () = assert!(std::mem::size_of::<HttpUnknownHeader>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpKnownHeader {
    pub raw_value_length: u16,
    pub p_raw_value: *const u8,
}
const _: () = assert!(std::mem::size_of::<HttpKnownHeader>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpRequestHeaders {
    pub unknown_header_count: u16,
    pub p_unknown_headers: *mut HttpUnknownHeader,
    pub trailer_count: u16,
    pub p_trailers: *mut HttpUnknownHeader,
    pub known_headers: [HttpKnownHeader; HTTP_HEADER_REQUEST_MAX],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpResponseHeaders {
    pub unknown_header_count: u16,
    pub p_unknown_headers: *mut HttpUnknownHeader,
    pub trailer_count: u16,
    pub p_trailers: *mut HttpUnknownHeader,
    pub known_headers: [HttpKnownHeader; HTTP_HEADER_RESPONSE_MAX],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpDataChunk {
    pub data_chunk_type: u32,
    pub _pad: u32,
    pub field0: u64,
    pub field1: u64,
    pub field2: u64,
}
const _: () = assert!(std::mem::size_of::<HttpDataChunk>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpRequestV1 {
    pub flags: u32,
    pub connection_id: u64,
    pub request_id: u64,
    pub url_context: u64,
    pub version: HttpVersion,
    pub verb: u32,
    pub unknown_verb_length: u16,
    pub raw_url_length: u16,
    pub p_unknown_verb: *const u8,
    pub p_raw_url: *const u8,
    pub cooked_url: HttpCookedUrl,
    pub address: HttpTransportAddress,
    pub headers: HttpRequestHeaders,
    pub bytes_received: u64,
    pub entity_chunk_count: u16,
    pub p_entity_chunks: *mut HttpDataChunk,
    pub raw_connection_id: u64,
    pub p_ssl_info: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpRequestV2 {
    pub s: HttpRequestV1,
    pub request_info_count: u16,
    pub p_request_info: LPVOID,
}
const _: () = assert!(std::mem::size_of::<HttpRequestV2>() == 864);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpResponseV1 {
    pub flags: u32,
    pub version: HttpVersion,
    pub status_code: u16,
    pub reason_length: u16,
    pub p_reason: *const u8,
    pub headers: HttpResponseHeaders,
    pub entity_chunk_count: u16,
    pub p_entity_chunks: *mut HttpDataChunk,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpResponseV2 {
    pub s: HttpResponseV1,
    pub response_info_count: u16,
    pub p_response_info: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HttpBindingInfo {
    pub flags: u32,
    pub request_queue_handle: HANDLE,
}

// ---------------------------------------------------------------------------
// Internal HTTP Server Engine (Listeners, Queues, Sessions, URL Groups, Config)
// ---------------------------------------------------------------------------

static INIT_REFCOUNT: AtomicU32 = AtomicU32::new(0);
static NEXT_QUEUE_HANDLE: AtomicUsize = AtomicUsize::new(0x4854_0001);
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(0x5345_0001);
static NEXT_GROUP_ID: AtomicU64 = AtomicU64::new(0x4752_0001);
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrefixOwner {
    Direct,
    UrlGroup(u64),
}

#[derive(Clone)]
pub(super) struct ParsedUrlPrefix {
    pub(super) raw_url: String,
    pub(super) scheme: String,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) path: String,
    pub(super) context: u64,
    pub(super) owner: PrefixOwner,
}

fn same_prefix(a: &ParsedUrlPrefix, b: &ParsedUrlPrefix) -> bool {
    a.raw_url.eq_ignore_ascii_case(&b.raw_url)
        || (a.scheme == b.scheme
            && a.port == b.port
            && a.host.eq_ignore_ascii_case(&b.host)
            && a.path.eq_ignore_ascii_case(&b.path))
}

fn parse_url_prefix(url: &str, context: u64, owner: PrefixOwner) -> Option<ParsedUrlPrefix> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme_l = scheme.to_ascii_lowercase();
    if scheme_l != "http" && scheme_l != "https" {
        return None;
    }
    let slash_idx = rest.find('/')?;
    let authority = &rest[..slash_idx];
    let path = &rest[slash_idx..];
    if !path.ends_with('/') {
        return None;
    }
    let (host, port) = if let Some(colon) = authority.rfind(':') {
        let p = authority[colon + 1..].parse::<u16>().ok()?;
        (authority[..colon].to_string(), p)
    } else {
        (authority.to_string(), if scheme_l == "https" { 443 } else { 80 })
    };
    if host.is_empty() {
        return None;
    }
    Some(ParsedUrlPrefix {
        raw_url: url.to_string(),
        scheme: scheme_l,
        host,
        port,
        path: path.to_string(),
        context,
        owner,
    })
}

fn bind_addr_for_prefix(host: &str, port: u16) -> String {
    match host {
        "+" | "*" | "0.0.0.0" => format!("0.0.0.0:{port}"),
        "localhost" => format!("127.0.0.1:{port}"),
        h => format!("{h}:{port}"),
    }
}

enum RequestTransport {
    Tcp(TcpStream),
    Local(local622::LocalReplySender),
}

struct PendingHttpRequest {
    request_id: u64,
    connection_id: u64,
    url_context: u64,
    version: HttpVersion,
    verb_id: u32,
    verb_str: String,
    raw_url: String,
    full_url: String,
    host: String,
    abs_path: String,
    query_string: String,
    known_headers: [Option<String>; HTTP_HEADER_REQUEST_MAX],
    unknown_headers: Vec<(String, String)>,
    body: Vec<u8>,
    body_offset: usize,
    headers_delivered: bool,
    total_bytes_received: u64,
    local_addr: Option<SocketAddr>,
    remote_addr: Option<SocketAddr>,
    transport: Option<RequestTransport>,
}

impl PendingHttpRequest {
    fn is_local_closed(&self) -> bool {
        matches!(self.transport, Some(RequestTransport::Local(ref s)) if s.is_closed())
    }

    fn abort_local(&mut self, err: DWORD) {
        if let Some(RequestTransport::Local(sender)) = self.transport.take() {
            sender.abort_with(err);
        }
    }
}

enum ActiveResponse {
    Tcp {
        stream: TcpStream,
        _disconnect_after: bool,
    },
    Local(local622::LocalReplySender),
}

impl ActiveResponse {
    fn abort_local(self, err: DWORD) {
        if let ActiveResponse::Local(sender) = self {
            sender.abort_with(err);
        }
    }
}

struct RequestQueueInner {
    shutdown: AtomicBool,
    queue_len_limit: AtomicU32,
    pending_new: Mutex<VecDeque<PendingHttpRequest>>,
    pending_by_id: Mutex<HashMap<u64, PendingHttpRequest>>,
    active_responses: Mutex<HashMap<u64, ActiveResponse>>,
    cond: Condvar,
    prefixes: Mutex<Vec<ParsedUrlPrefix>>,
    listeners: Mutex<Vec<ListenerHandle>>,
    fragments: Mutex<HashMap<String, Vec<u8>>>,
}

struct ListenerHandle {
    bind_key: String,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ListenerHandle {
    fn stop_and_join(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(jh) = self.join.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for ListenerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn join_listeners(listeners: Vec<ListenerHandle>) {
    for l in listeners {
        l.stop_and_join();
    }
}

fn collect_unused_listeners_locked(
    prefs: &[ParsedUrlPrefix],
    listeners: &mut Vec<ListenerHandle>,
) -> Vec<ListenerHandle> {
    let mut stopped = Vec::new();
    let mut i = 0;
    while i < listeners.len() {
        let still_used = prefs
            .iter()
            .any(|p| bind_addr_for_prefix(&p.host, p.port) == listeners[i].bind_key);
        if still_used {
            i += 1;
        } else {
            let l = listeners.swap_remove(i);
            l.stop.store(true, Ordering::Release);
            stopped.push(l);
        }
    }
    stopped
}

impl RequestQueueInner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            shutdown: AtomicBool::new(false),
            queue_len_limit: AtomicU32::new(1000),
            pending_new: Mutex::new(VecDeque::new()),
            pending_by_id: Mutex::new(HashMap::new()),
            active_responses: Mutex::new(HashMap::new()),
            cond: Condvar::new(),
            prefixes: Mutex::new(Vec::new()),
            listeners: Mutex::new(Vec::new()),
            fragments: Mutex::new(HashMap::new()),
        })
    }

    fn stop_all(&self) {
        let mut aborted_reqs = Vec::new();
        let stopped_listeners: Vec<ListenerHandle>;
        let aborted_active: Vec<ActiveResponse>;
        {
            // Strict lock order: prefixes -> listeners -> pending_new -> pending_by_id -> active_responses.
            // Holding all queue routing/state locks while flipping `shutdown` prevents concurrent
            // prefix/listener installs, enqueues, receive commits, or TCP reinserts from slipping
            // in after teardown begins.
            let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
            let mut listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
            let mut pending_new = self.pending_new.lock().unwrap_or_else(|e| e.into_inner());
            let mut pending_by_id = self.pending_by_id.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = self.active_responses.lock().unwrap_or_else(|e| e.into_inner());

            self.shutdown.store(true, Ordering::Release);
            prefs.clear();
            stopped_listeners = listeners.drain(..).collect();
            for l in &stopped_listeners {
                l.stop.store(true, Ordering::Release);
            }
            aborted_reqs.extend(pending_new.drain(..));
            aborted_reqs.extend(pending_by_id.drain().map(|(_, r)| r));
            aborted_active = active.drain().map(|(_, a)| a).collect();
            self.cond.notify_all();
        }
        // Outside all locks: join stopped listener threads and abort drained local waiters.
        join_listeners(stopped_listeners);
        for mut req in aborted_reqs {
            req.abort_local(ERROR_OPERATION_ABORTED);
        }
        for resp in aborted_active {
            resp.abort_local(ERROR_OPERATION_ABORTED);
        }
    }

    fn check_prefixes_available(&self, incoming: &[ParsedUrlPrefix]) -> DWORD {
        let prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        if self.shutdown.load(Ordering::Acquire) {
            return ERROR_INVALID_HANDLE;
        }
        for (i, p) in incoming.iter().enumerate() {
            if prefs.iter().any(|existing| same_prefix(existing, p))
                || incoming[..i].iter().any(|prev| same_prefix(prev, p))
            {
                return ERROR_ALREADY_EXISTS;
            }
        }
        ERROR_SUCCESS
    }

    fn add_prefixes_atomic(
        self: &Arc<Self>,
        incoming: Vec<ParsedUrlPrefix>,
    ) -> Result<(), (DWORD, Vec<ListenerHandle>)> {
        let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        let mut listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        if self.shutdown.load(Ordering::Acquire) {
            return Err((ERROR_INVALID_HANDLE, Vec::new()));
        }
        for (i, p) in incoming.iter().enumerate() {
            if prefs.iter().any(|existing| same_prefix(existing, p))
                || incoming[..i].iter().any(|prev| same_prefix(prev, p))
            {
                return Err((ERROR_ALREADY_EXISTS, Vec::new()));
            }
        }

        let mut needed: Vec<(String, String, u16)> = Vec::new();
        for p in &incoming {
            let bind_key = bind_addr_for_prefix(&p.host, p.port);
            if !listeners.iter().any(|l| l.bind_key == bind_key)
                && !needed.iter().any(|(k, _, _)| *k == bind_key)
            {
                needed.push((bind_key, p.scheme.clone(), p.port));
            }
        }

        // Bind all required sockets before spawning any accept loops so bind collisions
        // leave zero stale prefixes or listener threads.
        let mut bound: Vec<(String, String, u16, TcpListener)> = Vec::with_capacity(needed.len());
        for (bind_key, scheme, port) in needed {
            let listener = match TcpListener::bind(&bind_key) {
                Ok(l) => l,
                Err(_) => return Err((ERROR_ALREADY_EXISTS, Vec::new())),
            };
            if listener.set_nonblocking(true).is_err() {
                return Err((ERROR_NOT_ENOUGH_MEMORY, Vec::new()));
            }
            bound.push((bind_key, scheme, port, listener));
        }

        let mut spawned: Vec<ListenerHandle> = Vec::with_capacity(bound.len());
        for (bind_key, scheme, port, listener) in bound {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_c = Arc::clone(&stop);
            let q = Arc::clone(self);
            match std::thread::Builder::new()
                .name(format!("httpapi-{port}"))
                .spawn(move || {
                    accept_loop(listener, q, stop_c, scheme, port);
                }) {
                Ok(jh) => {
                    spawned.push(ListenerHandle {
                        bind_key,
                        stop,
                        join: Some(jh),
                    });
                }
                Err(_) => {
                    for l in &spawned {
                        l.stop.store(true, Ordering::Release);
                    }
                    return Err((ERROR_NOT_ENOUGH_MEMORY, spawned));
                }
            }
        }

        listeners.extend(spawned);
        prefs.extend(incoming);
        Ok(())
    }

    fn remove_direct_prefix(&self, url: &str) -> Result<Vec<ListenerHandle>, DWORD> {
        let parsed = parse_url_prefix(url, 0, PrefixOwner::Direct);
        let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        let mut listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        let before = prefs.len();
        prefs.retain(|p| {
            if p.owner != PrefixOwner::Direct {
                return true;
            }
            let matches = p.raw_url.eq_ignore_ascii_case(url)
                || parsed.as_ref().is_some_and(|t| same_prefix(p, t));
            !matches
        });
        if prefs.len() == before {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        Ok(collect_unused_listeners_locked(&prefs, &mut listeners))
    }

    fn remove_group_prefixes(&self, group_id: u64, only_url: Option<&str>) -> Vec<ListenerHandle> {
        let parsed =
            only_url.and_then(|u| parse_url_prefix(u, 0, PrefixOwner::UrlGroup(group_id)));
        let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        let mut listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        let owner = PrefixOwner::UrlGroup(group_id);
        prefs.retain(|p| {
            if p.owner != owner {
                return true;
            }
            match only_url {
                None => false,
                Some(url) => {
                    let matches = p.raw_url.eq_ignore_ascii_case(url)
                        || parsed.as_ref().is_some_and(|t| same_prefix(p, t));
                    !matches
                }
            }
        });
        collect_unused_listeners_locked(&prefs, &mut listeners)
    }

    fn reinsert_tcp_active_if_open(
        &self,
        request_id: u64,
        stream: TcpStream,
        disconnect_after: bool,
    ) -> bool {
        let rejected = {
            let mut active = self.active_responses.lock().unwrap_or_else(|e| e.into_inner());
            if self.shutdown.load(Ordering::Acquire) {
                Some(stream)
            } else {
                active.insert(
                    request_id,
                    ActiveResponse::Tcp {
                        stream,
                        _disconnect_after: disconnect_after,
                    },
                );
                None
            }
        };
        let inserted = rejected.is_none();
        drop(rejected);
        inserted
    }

    fn remove_pending_by_id(&self, request_id: u64) {
        let removed = {
            let mut map = self.pending_by_id.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&request_id)
        };
        drop(removed);
    }

    pub(super) fn remove_request_everywhere(
        &self,
        request_id: u64,
        abort_err: Option<DWORD>,
    ) -> bool {
        let (removed_new, removed_by_id, removed_active) = {
            let mut pending_new = self.pending_new.lock().unwrap_or_else(|e| e.into_inner());
            let mut by_id = self.pending_by_id.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = self.active_responses.lock().unwrap_or_else(|e| e.into_inner());

            let rm_new = pending_new
                .iter()
                .position(|r| r.request_id == request_id)
                .and_then(|idx| pending_new.remove(idx));
            let rm_by_id = by_id.remove(&request_id);
            let rm_active = active.remove(&request_id);
            (rm_new, rm_by_id, rm_active)
        };
        let hit = removed_new.is_some() || removed_by_id.is_some() || removed_active.is_some();
        if let Some(mut r) = removed_new {
            if let Some(err) = abort_err {
                r.abort_local(err);
            }
        }
        if let Some(mut r) = removed_by_id {
            if let Some(err) = abort_err {
                r.abort_local(err);
            }
        }
        if let Some(a) = removed_active {
            if let Some(err) = abort_err {
                a.abort_local(err);
            }
        }
        hit
    }
}

fn accept_loop(
    listener: TcpListener,
    queue: Arc<RequestQueueInner>,
    stop: Arc<AtomicBool>,
    scheme: String,
    port: u16,
) {
    while !stop.load(Ordering::Acquire) && !queue.shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, remote_addr)) => {
                if stop.load(Ordering::Acquire) || queue.shutdown.load(Ordering::Acquire) {
                    drop(stream);
                    break;
                }
                let q = Arc::clone(&queue);
                let sc = scheme.clone();
                let _ = std::thread::spawn(move || {
                    handle_connection(stream, remote_addr, q, &sc, port);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

fn parse_verb(method: &str) -> u32 {
    match method {
        "OPTIONS" => 3,
        "GET" => 4,
        "HEAD" => 5,
        "POST" => 6,
        "PUT" => 7,
        "DELETE" => 8,
        "TRACE" => 9,
        "CONNECT" => 10,
        "TRACK" => 11,
        "MOVE" => 12,
        "COPY" => 13,
        "PROPFIND" => 14,
        "PROPPATCH" => 15,
        "MKCOL" => 16,
        "LOCK" => 17,
        "UNLOCK" => 18,
        "SEARCH" => 19,
        _ => 1, // HttpVerbUnknown
    }
}

fn handle_connection(
    mut stream: TcpStream,
    remote_addr: SocketAddr,
    queue: Arc<RequestQueueInner>,
    scheme: &str,
    port: u16,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let local_addr = stream.local_addr().ok();

    let mut raw = Vec::<u8>::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end;
    loop {
        if raw.len() >= 256 * 1024 {
            return;
        }
        match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                raw.extend_from_slice(&tmp[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos;
                    break;
                }
            }
            Err(_) => return,
        }
    }

    let head_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head_str.split("\r\n");
    let Some(req_line) = lines.next() else { return };
    let mut parts = req_line.split_whitespace();
    let Some(method) = parts.next() else { return };
    let Some(raw_url) = parts.next() else { return };
    let ver_str = parts.next().unwrap_or("HTTP/1.1");
    let version = if let Some(v) = ver_str.strip_prefix("HTTP/") {
        let mut vi = v.split('.');
        let maj = vi.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(1);
        let min = vi.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(1);
        HttpVersion { major: maj, minor: min }
    } else {
        HttpVersion { major: 1, minor: 1 }
    };

    let mut known: [Option<String>; HTTP_HEADER_REQUEST_MAX] =
        std::array::from_fn(|_| None);
    let mut unknown = Vec::new();
    let mut content_length: usize = 0;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let name = k.trim();
            let val = v.trim().to_string();
            let lower = name.to_ascii_lowercase();
            if lower == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0).min(16 * 1024 * 1024);
            }
            if let Some(idx) = REQUEST_HEADER_NAMES.iter().position(|&h| h == lower) {
                known[idx] = Some(val);
            } else {
                unknown.push((name.to_string(), val));
            }
        }
    }

    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < content_length {
        let need = (content_length - body.len()).min(tmp.len());
        match stream.read(&mut tmp[..need]) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    if body.len() > content_length && content_length > 0 {
        body.truncate(content_length);
    }

    let total_bytes_received = (header_end + 4 + body.len()) as u64;
    let host = known[28]
        .clone()
        .unwrap_or_else(|| format!("localhost:{port}"));
    let (abs_path, query_string) = match raw_url.find('?') {
        Some(q) => (raw_url[..q].to_string(), raw_url[q..].to_string()),
        None => (raw_url.to_string(), String::new()),
    };
    let full_url = format!("{scheme}://{host}{raw_url}");

    let mut req = PendingHttpRequest {
        request_id: NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed),
        connection_id: NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed),
        url_context: 0,
        version,
        verb_id: parse_verb(method),
        verb_str: method.to_string(),
        raw_url: raw_url.to_string(),
        full_url,
        host,
        abs_path,
        query_string,
        known_headers: known,
        unknown_headers: unknown,
        body,
        body_offset: 0,
        headers_delivered: false,
        total_bytes_received,
        local_addr,
        remote_addr: Some(remote_addr),
        transport: Some(RequestTransport::Tcp(stream)),
    };

    // Match best registered prefix and enqueue atomically under `prefixes -> pending_new`
    // so unbound/removed prefixes or shutdown cannot accept stale TCP requests.
    let rejected = {
        let prefs = queue.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        let mut q = queue.pending_new.lock().unwrap_or_else(|e| e.into_inner());
        if queue.shutdown.load(Ordering::Acquire) {
            Some(req)
        } else if let Some(matched) = prefs
            .iter()
            .filter(|p| {
                p.port == port
                    && (p.path == "/"
                        || (req.abs_path.len() >= p.path.len()
                            && req.abs_path.as_bytes()[..p.path.len()]
                                .eq_ignore_ascii_case(p.path.as_bytes())))
            })
            .max_by_key(|p| p.path.len())
        {
            req.url_context = matched.context;
            q.push_back(req);
            queue.cond.notify_one();
            None
        } else {
            Some(req)
        }
    };
    drop(rejected);
}

fn encode_sockaddr(sa: Option<SocketAddr>) -> Vec<u8> {
    match sa {
        Some(SocketAddr::V4(v4)) => {
            let mut b = vec![0u8; 16];
            b[0..2].copy_from_slice(&2u16.to_le_bytes()); // AF_INET
            b[2..4].copy_from_slice(&v4.port().to_be_bytes());
            b[4..8].copy_from_slice(&v4.ip().octets());
            b
        }
        Some(SocketAddr::V6(v6)) => {
            let mut b = vec![0u8; 28];
            b[0..2].copy_from_slice(&23u16.to_le_bytes()); // AF_INET6
            b[2..4].copy_from_slice(&v6.port().to_be_bytes());
            b[8..24].copy_from_slice(&v6.ip().octets());
            b
        }
        None => vec![0u8; 16],
    }
}

struct ServerSession {
    groups: Vec<u64>,
    properties: HashMap<u32, Vec<u8>>,
}

struct UrlGroup {
    session_id: u64,
    queue: Option<usize>,
    urls: Vec<(String, u64)>,
    properties: HashMap<u32, Vec<u8>>,
    bind_gen: u64,
}

#[derive(Default)]
struct HttpApiState {
    queues: HashMap<usize, Arc<RequestQueueInner>>,
    named_queues: HashMap<String, usize>,
    sessions: HashMap<u64, ServerSession>,
    groups: HashMap<u64, UrlGroup>,
    service_config: BTreeMap<u32, Vec<Vec<u8>>>,
}

fn state() -> &'static Mutex<HttpApiState> {
    static STATE: OnceLock<Mutex<HttpApiState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HttpApiState::default()))
}

#[derive(Debug)]
enum PackError {
    MoreData(usize),
    NoAccess,
}

unsafe fn pack_request_into_buffer(
    req: &mut PendingHttpRequest,
    flags: DWORD,
    buf: *mut u8,
    buf_size: usize,
) -> Result<Vec<u8>, PackError> {
    let hdr_size = std::mem::size_of::<HttpRequestV2>();
    let copy_body = (flags & HTTP_RECEIVE_REQUEST_FLAG_COPY_BODY) != 0 && !req.body.is_empty();

    let full_w = to_wide_z(&req.full_url);
    // `full_url` is always constructed as `{scheme}://{host}{abs_path}{query_string}`.
    // Compute UTF-16 offsets directly from that layout rather than `find(&req.abs_path)`,
    // which would match the first `/` in `http://` when `abs_path == "/"`.
    let scheme_prefix_len = req.full_url.find("://").map(|i| i + 3).unwrap_or(0);
    let host_u16_off = req.full_url[..scheme_prefix_len].encode_utf16().count();
    let host_w_len = req.host.encode_utf16().count();
    let abs_u16_off = host_u16_off + host_w_len;
    let abs_w_len = req.abs_path.encode_utf16().count();
    let q_w_len = req.query_string.encode_utf16().count();

    let local_sa = encode_sockaddr(req.local_addr);
    let remote_sa = encode_sockaddr(req.remote_addr);

    let mut needed = hdr_size;
    // Align helper
    let align8 = |n: usize| (n + 7) & !7;

    needed = align8(needed) + local_sa.len();
    needed = align8(needed) + remote_sa.len();
    if req.verb_id == 1 {
        needed += req.verb_str.len() + 1;
    }
    needed += req.raw_url.len() + 1;
    needed = align8(needed) + full_w.len() * 2;
    for val in req.known_headers.iter().flatten() {
        needed += val.len() + 1;
    }
    if !req.unknown_headers.is_empty() {
        needed = align8(needed) + req.unknown_headers.len() * std::mem::size_of::<HttpUnknownHeader>();
        for (k, v) in &req.unknown_headers {
            needed += k.len() + 1 + v.len() + 1;
        }
    }
    if copy_body {
        needed = align8(needed) + std::mem::size_of::<HttpDataChunk>() + req.body.len();
    }

    if buf.is_null() || buf_size < needed {
        return Err(PackError::MoreData(needed));
    }

    let base_addr = buf as usize;
    let Some(buf_end) = base_addr.checked_add(needed) else {
        return Err(PackError::NoAccess);
    };
    if base_addr == 0 || buf_end > isize::MAX as usize {
        return Err(PackError::NoAccess);
    }
    if !crate::kernel32::memory::guest_io_accessible(base_addr, needed, true) {
        return Err(PackError::NoAccess);
    }

    let mut staged = vec![0u8; needed];
    let mut off = hdr_size;

    off = align8(off);
    let local_ptr = (base_addr + off) as *mut u8;
    staged[off..off + local_sa.len()].copy_from_slice(&local_sa);
    off += local_sa.len();

    off = align8(off);
    let remote_ptr = (base_addr + off) as *mut u8;
    staged[off..off + remote_sa.len()].copy_from_slice(&remote_sa);
    off += remote_sa.len();

    let (p_unknown_verb, unknown_verb_len) = if req.verb_id == 1 {
        let gp = (base_addr + off) as *const u8;
        staged[off..off + req.verb_str.len()].copy_from_slice(req.verb_str.as_bytes());
        staged[off + req.verb_str.len()] = 0;
        off += req.verb_str.len() + 1;
        (gp, req.verb_str.len() as u16)
    } else {
        (std::ptr::null(), 0u16)
    };

    let p_raw_url = (base_addr + off) as *const u8;
    staged[off..off + req.raw_url.len()].copy_from_slice(req.raw_url.as_bytes());
    staged[off + req.raw_url.len()] = 0;
    off += req.raw_url.len() + 1;

    off = align8(off);
    let full_w_guest_base = base_addr + off;
    for (i, &u) in full_w.iter().enumerate() {
        let pos = off + i * 2;
        staged[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
    }
    off += full_w.len() * 2;

    let q_ptr = if q_w_len > 0 {
        (full_w_guest_base + (abs_u16_off + abs_w_len) * 2) as *const u16
    } else {
        std::ptr::null()
    };

    // Write individual fields into the zeroed buffer. A typed move of a
    // repr(C) struct can leave its padding uninitialized, which is invalid
    // when the entire result is subsequently copied as a byte slice.
    let known_base = std::mem::offset_of!(HttpRequestV2, s.headers.known_headers);
    for (idx, opt_val) in req.known_headers.iter().enumerate() {
        if let Some(val) = opt_val {
            let gp = (base_addr + off) as *const u8;
            staged[off..off + val.len()].copy_from_slice(val.as_bytes());
            staged[off + val.len()] = 0;
            off += val.len() + 1;
            let slot = staged.as_mut_ptr().add(known_base).cast::<HttpKnownHeader>().add(idx);
            (&raw mut (*slot).raw_value_length).write_unaligned(val.len() as u16);
            (&raw mut (*slot).p_raw_value).write_unaligned(gp);
        }
    }

    let (p_unknown_headers, unknown_header_count) = if !req.unknown_headers.is_empty() {
        off = align8(off);
        let arr_off = off;
        let arr_guest = (base_addr + arr_off) as *mut HttpUnknownHeader;
        off += req.unknown_headers.len() * std::mem::size_of::<HttpUnknownHeader>();
        for (i, (k, v)) in req.unknown_headers.iter().enumerate() {
            let kp = (base_addr + off) as *const u8;
            staged[off..off + k.len()].copy_from_slice(k.as_bytes());
            staged[off + k.len()] = 0;
            off += k.len() + 1;

            let vp = (base_addr + off) as *const u8;
            staged[off..off + v.len()].copy_from_slice(v.as_bytes());
            staged[off + v.len()] = 0;
            off += v.len() + 1;

            let slot = staged
                .as_mut_ptr()
                .add(arr_off + i * std::mem::size_of::<HttpUnknownHeader>())
                as *mut HttpUnknownHeader;
            (&raw mut (*slot).name_length).write_unaligned(k.len() as u16);
            (&raw mut (*slot).raw_value_length).write_unaligned(v.len() as u16);
            (&raw mut (*slot).p_name).write_unaligned(kp);
            (&raw mut (*slot).p_raw_value).write_unaligned(vp);
        }
        (arr_guest, req.unknown_headers.len() as u16)
    } else {
        (std::ptr::null_mut(), 0u16)
    };

    let (entity_chunk_count, p_entity_chunks, req_flags) = if copy_body {
        off = align8(off);
        let chunk_off = off;
        let chunk_guest = (base_addr + chunk_off) as *mut HttpDataChunk;
        off += std::mem::size_of::<HttpDataChunk>();
        let data_guest = (base_addr + off) as u64;
        staged[off..off + req.body.len()].copy_from_slice(&req.body);
        off += req.body.len();
        std::ptr::write_unaligned(
            staged.as_mut_ptr().add(chunk_off) as *mut HttpDataChunk,
            HttpDataChunk {
                data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                _pad: 0,
                field0: data_guest,
                field1: req.body.len() as u64,
                field2: 0,
            },
        );
        (1u16, chunk_guest, 0u32)
    } else if !req.body.is_empty() {
        (0u16, std::ptr::null_mut(), HTTP_REQUEST_FLAG_MORE_ENTITY_BODY_EXISTS)
    } else {
        (0u16, std::ptr::null_mut(), 0u32)
    };

    let out = staged.as_mut_ptr().cast::<HttpRequestV2>();
    macro_rules! field {
        ($($name:ident).+, $value:expr) => {
            (&raw mut (*out).s.$($name).+).write_unaligned($value)
        };
    }
    field!(flags, req_flags);
    field!(connection_id, req.connection_id);
    field!(request_id, req.request_id);
    field!(url_context, req.url_context);
    field!(version, req.version);
    field!(verb, req.verb_id);
    field!(unknown_verb_length, unknown_verb_len);
    field!(raw_url_length, req.raw_url.len() as u16);
    field!(p_unknown_verb, p_unknown_verb);
    field!(p_raw_url, p_raw_url);
    field!(cooked_url.full_url_length, ((full_w.len() - 1) * 2) as u16);
    field!(cooked_url.host_length, (host_w_len * 2) as u16);
    field!(cooked_url.abs_path_length, (abs_w_len * 2) as u16);
    field!(cooked_url.query_string_length, (q_w_len * 2) as u16);
    field!(cooked_url.p_full_url, full_w_guest_base as *const u16);
    field!(cooked_url.p_host, (full_w_guest_base + host_u16_off * 2) as *const u16);
    field!(cooked_url.p_abs_path, (full_w_guest_base + abs_u16_off * 2) as *const u16);
    field!(cooked_url.p_query_string, q_ptr);
    field!(address.p_remote_address, remote_ptr);
    field!(address.p_local_address, local_ptr);
    field!(headers.unknown_header_count, unknown_header_count);
    field!(headers.p_unknown_headers, p_unknown_headers);
    field!(bytes_received, req.total_bytes_received);
    field!(entity_chunk_count, entity_chunk_count);
    field!(p_entity_chunks, p_entity_chunks);
    field!(raw_connection_id, req.connection_id);
    debug_assert_eq!(off, staged.len());
    if copy_body {
        req.body_offset = req.body.len();
    }
    Ok(staged)
}

fn format_http_date() -> String {
    let mut st = crate::types::SYSTEMTIME::default();
    unsafe {
        crate::kernel32::time::GetSystemTime(&mut st);
    }
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let dow = DAYS[(st.wDayOfWeek as usize).min(6)];
    let mon = MONTHS[((st.wMonth as usize).saturating_sub(1)).min(11)];
    format!(
        "{dow}, {:02} {mon} {:04} {:02}:{:02}:{:02} GMT",
        st.wDay, st.wYear, st.wHour, st.wMinute, st.wSecond
    )
}

unsafe fn collect_data_chunks(
    queue: &RequestQueueInner,
    count: u16,
    chunks: *const HttpDataChunk,
) -> Result<Vec<u8>, DWORD> {
    let mut out = Vec::new();
    const MAX_HTTP_BODY_BYTES: usize = 64 * 1024 * 1024;
    if count == 0 {
        return Ok(out);
    }
    if chunks.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    for i in 0..count as usize {
        let ch = std::ptr::read_unaligned(chunks.add(i));
        match ch.data_chunk_type {
            HTTP_DATA_CHUNK_FROM_MEMORY => {
                let ptr = ch.field0 as *const u8;
                let len = (ch.field1 & 0xFFFF_FFFF) as usize;
                if len > 0 {
                    if ptr.is_null() {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    let start = out.len();
                    let new_len = start
                        .checked_add(len)
                        .filter(|&n| n <= MAX_HTTP_BODY_BYTES)
                        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
                    out.resize(new_len, 0);
                    std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr().add(start), len);
                }
            }
            HTTP_DATA_CHUNK_FROM_FRAGMENT_CACHE => {
                let name_len_bytes = (ch.field0 & 0xFFFF) as usize;
                let name_ptr = ch.field1 as *const u16;
                if !name_ptr.is_null() && name_len_bytes >= 2 {
                    let key = crate::strings::read_wide_len(name_ptr, name_len_bytes / 2);
                    let frags = queue.fragments.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(data) = frags.get(&key) {
                        let new_len = out
                            .len()
                            .checked_add(data.len())
                            .filter(|&n| n <= MAX_HTTP_BODY_BYTES)
                            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
                        let _ = new_len;
                        out.extend_from_slice(data);
                    } else {
                        return Err(ERROR_FILE_NOT_FOUND);
                    }
                }
            }
            HTTP_DATA_CHUNK_FROM_FILE_HANDLE => {
                use std::os::unix::fs::FileExt;
                let mut cur_offset = ch.field0;
                let req_len = ch.field1;
                let file_handle = ch.field2 as HANDLE;
                let Some(f) = crate::handles::get_as::<crate::kernel32::file::FileObj>(file_handle) else {
                    return Err(ERROR_INVALID_HANDLE);
                };
                let file = f.file();
                let mut remaining: usize = if req_len == u64::MAX {
                    MAX_HTTP_BODY_BYTES.saturating_sub(out.len())
                } else {
                    let cap_left = MAX_HTTP_BODY_BYTES.saturating_sub(out.len());
                    if req_len > cap_left as u64 {
                        return Err(ERROR_NOT_ENOUGH_MEMORY);
                    }
                    req_len as usize
                };
                let mut tmp = [0u8; 16384];
                while remaining > 0 {
                    let want = remaining.min(tmp.len());
                    match file.read_at(&mut tmp[..want], cur_offset) {
                        Ok(0) => break,
                        Ok(n) => {
                            out.extend_from_slice(&tmp[..n]);
                            remaining -= n;
                            cur_offset = match cur_offset.checked_add(n as u64) {
                                Some(o) => o,
                                None => break,
                            };
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => return Err(ERROR_INVALID_PARAMETER),
                    }
                }
            }
            _ => return Err(ERROR_CALL_NOT_IMPLEMENTED),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Exported HTTP Server API functions (httpapi.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn HttpInitialize(
    version: HttpApiVersion,
    flags: DWORD,
    reserved: LPVOID,
) -> DWORD {
    if !reserved.is_null() || flags == 0 || (flags & !(HTTP_INITIALIZE_SERVER | HTTP_INITIALIZE_CONFIG)) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if (version.major != 1 && version.major != 2) || version.minor != 0 {
        return ERROR_REVISION_MISMATCH;
    }
    INIT_REFCOUNT.fetch_add(1, Ordering::AcqRel);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpTerminate(flags: DWORD, reserved: LPVOID) -> DWORD {
    if !reserved.is_null() || flags == 0 || (flags & !(HTTP_INITIALIZE_SERVER | HTTP_INITIALIZE_CONFIG)) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let _ = INIT_REFCOUNT.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
        Some(c.saturating_sub(1))
    });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCreateHttpHandle(
    req_queue_handle: *mut HANDLE,
    reserved: DWORD,
) -> DWORD {
    if req_queue_handle.is_null() || reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let h = NEXT_QUEUE_HANDLE.fetch_add(4, Ordering::Relaxed) as HANDLE;
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .insert(h as usize, RequestQueueInner::new());
    std::ptr::write_unaligned(req_queue_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCreateRequestQueue(
    version: HttpApiVersion,
    name: LPCWSTR,
    _security_attributes: LPVOID,
    flags: DWORD,
    req_queue_handle: *mut HANDLE,
) -> DWORD {
    if req_queue_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if version.major != 2 || version.minor != 0 {
        return ERROR_REVISION_MISMATCH;
    }
    let qname = if !name.is_null() {
        Some(read_wide_z(name, DEFAULT_MAX_STR_LEN))
    } else {
        None
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if (flags & HTTP_CREATE_REQUEST_QUEUE_FLAG_OPEN_EXISTING) != 0 {
        let Some(ref nm) = qname else {
            return ERROR_INVALID_PARAMETER;
        };
        if let Some(&existing) = st.named_queues.get(nm) {
            std::ptr::write_unaligned(req_queue_handle, existing as HANDLE);
            return ERROR_SUCCESS;
        }
        return ERROR_FILE_NOT_FOUND;
    }
    if let Some(ref nm) = qname {
        if st.named_queues.contains_key(nm) {
            return ERROR_ALREADY_EXISTS;
        }
    }
    let h = NEXT_QUEUE_HANDLE.fetch_add(4, Ordering::Relaxed) as HANDLE;
    st.queues.insert(h as usize, RequestQueueInner::new());
    if let Some(nm) = qname {
        st.named_queues.insert(nm, h as usize);
    }
    std::ptr::write_unaligned(req_queue_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCloseRequestQueue(req_queue_handle: HANDLE) -> DWORD {
    if req_queue_handle.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let removed = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let key = req_queue_handle as usize;
        st.named_queues.retain(|_, v| *v != key);
        let q = st.queues.remove(&key);
        if q.is_some() {
            for grp in st.groups.values_mut() {
                if grp.queue == Some(key) {
                    grp.queue = None;
                    grp.bind_gen = grp.bind_gen.wrapping_add(1);
                }
            }
        }
        q
    };
    if let Some(q) = removed {
        q.stop_all();
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn HttpShutdownRequestQueue(req_queue_handle: HANDLE) -> DWORD {
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    if let Some(q) = q {
        q.stop_all();
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn HttpCreateServerSession(
    version: HttpApiVersion,
    server_session_id: *mut ULONGLONG,
    reserved: DWORD,
) -> DWORD {
    if server_session_id.is_null() || reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if (version.major != 1 && version.major != 2) || version.minor != 0 {
        return ERROR_REVISION_MISMATCH;
    }
    let id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    state().lock().unwrap_or_else(|e| e.into_inner()).sessions.insert(
        id,
        ServerSession {
            groups: Vec::new(),
            properties: HashMap::new(),
        },
    );
    std::ptr::write_unaligned(server_session_id, id);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCloseServerSession(server_session_id: ULONGLONG) -> DWORD {
    let group_ids = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(sess) = st.sessions.remove(&server_session_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        sess.groups
    };
    for gid in group_ids {
        let _ = HttpCloseUrlGroup(gid);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCreateUrlGroup(
    server_session_id: ULONGLONG,
    p_url_group_id: *mut ULONGLONG,
    reserved: DWORD,
) -> DWORD {
    if p_url_group_id.is_null() || reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = st.sessions.get_mut(&server_session_id) else {
        return ERROR_INVALID_PARAMETER;
    };
    let gid = NEXT_GROUP_ID.fetch_add(1, Ordering::Relaxed);
    sess.groups.push(gid);
    st.groups.insert(
        gid,
        UrlGroup {
            session_id: server_session_id,
            queue: None,
            urls: Vec::new(),
            properties: HashMap::new(),
            bind_gen: 0,
        },
    );
    std::ptr::write_unaligned(p_url_group_id, gid);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCloseUrlGroup(url_group_id: ULONGLONG) -> DWORD {
    let stopped = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(grp) = st.groups.remove(&url_group_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        if let Some(sess) = st.sessions.get_mut(&grp.session_id) {
            sess.groups.retain(|&g| g != url_group_id);
        }
        if let Some(q) = grp.queue.and_then(|h| st.queues.get(&h).cloned()) {
            q.remove_group_prefixes(url_group_id, None)
        } else {
            Vec::new()
        }
    };
    join_listeners(stopped);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpAddUrlToUrlGroup(
    url_group_id: ULONGLONG,
    p_fully_qualified_url: LPCWSTR,
    url_context: ULONGLONG,
    reserved: DWORD,
) -> DWORD {
    if p_fully_qualified_url.is_null() || reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let url = read_wide_z(p_fully_qualified_url, DEFAULT_MAX_STR_LEN);
    let Some(parsed) = parse_url_prefix(&url, url_context, PrefixOwner::UrlGroup(url_group_id))
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let (rc, stopped) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(grp) = st.groups.get(&url_group_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        if grp.urls.iter().any(|(u, _)| {
            u.eq_ignore_ascii_case(&url)
                || parse_url_prefix(u, 0, PrefixOwner::UrlGroup(url_group_id))
                    .is_some_and(|p| same_prefix(&p, &parsed))
        }) {
            return ERROR_ALREADY_EXISTS;
        }
        let q_opt = grp.queue.and_then(|h| st.queues.get(&h).cloned());
        if let Some(q) = q_opt {
            match q.add_prefixes_atomic(vec![parsed]) {
                Ok(()) => {
                    st.groups
                        .get_mut(&url_group_id)
                        .unwrap()
                        .urls
                        .push((url, url_context));
                    (ERROR_SUCCESS, Vec::new())
                }
                Err((err, failed)) => (err, failed),
            }
        } else {
            st.groups
                .get_mut(&url_group_id)
                .unwrap()
                .urls
                .push((url, url_context));
            (ERROR_SUCCESS, Vec::new())
        }
    };
    join_listeners(stopped);
    rc
}

pub unsafe extern "win64" fn HttpRemoveUrlFromUrlGroup(
    url_group_id: ULONGLONG,
    p_fully_qualified_url: LPCWSTR,
    flags: DWORD,
) -> DWORD {
    let remove_all = (flags & HTTP_URL_FLAG_REMOVE_ALL) != 0;
    let url = if !remove_all {
        if p_fully_qualified_url.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        Some(read_wide_z(p_fully_qualified_url, DEFAULT_MAX_STR_LEN))
    } else {
        None
    };

    let stopped = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let q_opt = {
            let Some(grp) = st.groups.get_mut(&url_group_id) else {
                return ERROR_INVALID_PARAMETER;
            };
            if remove_all {
                grp.urls.clear();
            } else if let Some(ref target) = url {
                let target_parsed =
                    parse_url_prefix(target, 0, PrefixOwner::UrlGroup(url_group_id));
                let before = grp.urls.len();
                grp.urls.retain(|(u, _)| {
                    let matches = u.eq_ignore_ascii_case(target)
                        || target_parsed.as_ref().is_some_and(|tp| {
                            parse_url_prefix(u, 0, PrefixOwner::UrlGroup(url_group_id))
                                .is_some_and(|up| same_prefix(&up, tp))
                        });
                    !matches
                });
                if grp.urls.len() == before {
                    return ERROR_FILE_NOT_FOUND;
                }
            }
            grp.queue
        }
        .and_then(|h| st.queues.get(&h).cloned());

        if let Some(q) = q_opt {
            q.remove_group_prefixes(url_group_id, if remove_all { None } else { url.as_deref() })
        } else {
            Vec::new()
        }
    };
    join_listeners(stopped);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpSetUrlGroupProperty(
    url_group_id: ULONGLONG,
    property: u32,
    property_information: LPVOID,
    property_information_length: DWORD,
) -> DWORD {
    if property_information.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if property == HTTP_SERVER_BINDING_PROPERTY {
        if (property_information_length as usize) < std::mem::size_of::<HttpBindingInfo>() {
            return ERROR_INVALID_PARAMETER;
        }
        let info = std::ptr::read_unaligned(property_information as *const HttpBindingInfo);
        let want_qh = if (info.flags & 1) != 0 && !info.request_queue_handle.is_null() {
            Some(info.request_queue_handle as usize)
        } else {
            None
        };
        let parse_group_urls = |urls: &[(String, u64)]| -> Vec<ParsedUrlPrefix> {
            urls.iter()
                .filter_map(|(u, ctx)| {
                    parse_url_prefix(u, *ctx, PrefixOwner::UrlGroup(url_group_id))
                })
                .collect()
        };

        enum RebindStep {
            Done(DWORD, Vec<ListenerHandle>),
            JoinThenBind {
                new_qh: usize,
                my_gen: u64,
                stopped_old: Vec<ListenerHandle>,
            },
        }

        let step = {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            let new_q_opt = match want_qh {
                Some(h) => match st.queues.get(&h).cloned() {
                    Some(q) => Some((h, q)),
                    None => return ERROR_INVALID_HANDLE,
                },
                None => None,
            };
            let Some(old_qh) = st.groups.get(&url_group_id).map(|g| g.queue) else {
                return ERROR_INVALID_PARAMETER;
            };

            match (old_qh, new_q_opt) {
                (Some(prev_h), None) => {
                    let prev_q = st.queues.get(&prev_h).cloned();
                    let grp = st.groups.get_mut(&url_group_id).unwrap();
                    grp.queue = None;
                    grp.bind_gen = grp.bind_gen.wrapping_add(1);
                    let stopped = prev_q
                        .map(|q| q.remove_group_prefixes(url_group_id, None))
                        .unwrap_or_default();
                    RebindStep::Done(ERROR_SUCCESS, stopped)
                }
                (None, None) => RebindStep::Done(ERROR_SUCCESS, Vec::new()),
                (Some(prev_h), Some((new_h, new_q))) if prev_h == new_h => {
                    if new_q.shutdown.load(Ordering::Acquire) {
                        RebindStep::Done(ERROR_INVALID_HANDLE, Vec::new())
                    } else {
                        RebindStep::Done(ERROR_SUCCESS, Vec::new())
                    }
                }
                (None, Some((new_h, new_q))) => {
                    let parsed = parse_group_urls(&st.groups.get(&url_group_id).unwrap().urls);
                    match new_q.add_prefixes_atomic(parsed) {
                        Ok(()) => {
                            let grp = st.groups.get_mut(&url_group_id).unwrap();
                            grp.queue = Some(new_h);
                            grp.bind_gen = grp.bind_gen.wrapping_add(1);
                            RebindStep::Done(ERROR_SUCCESS, Vec::new())
                        }
                        Err((err, failed)) => RebindStep::Done(err, failed),
                    }
                }
                (Some(prev_h), Some((new_h, new_q))) => {
                    let parsed = parse_group_urls(&st.groups.get(&url_group_id).unwrap().urls);
                    let pre_rc = new_q.check_prefixes_available(&parsed);
                    if pre_rc != ERROR_SUCCESS {
                        RebindStep::Done(pre_rc, Vec::new())
                    } else {
                        let prev_q = st.queues.get(&prev_h).cloned();
                        let stopped_old = prev_q
                            .as_ref()
                            .map(|q| q.remove_group_prefixes(url_group_id, None))
                            .unwrap_or_default();

                        if stopped_old.is_empty() {
                            match new_q.add_prefixes_atomic(parsed.clone()) {
                                Ok(()) => {
                                    let grp = st.groups.get_mut(&url_group_id).unwrap();
                                    grp.queue = Some(new_h);
                                    grp.bind_gen = grp.bind_gen.wrapping_add(1);
                                    RebindStep::Done(ERROR_SUCCESS, Vec::new())
                                }
                                Err((err, mut failed)) => {
                                    let restored = prev_q.as_ref().is_some_and(|pq| {
                                        match pq.add_prefixes_atomic(parsed) {
                                            Ok(()) => true,
                                            Err((_, f2)) => {
                                                failed.extend(f2);
                                                false
                                            }
                                        }
                                    });
                                    let grp = st.groups.get_mut(&url_group_id).unwrap();
                                    grp.queue = if restored { Some(prev_h) } else { None };
                                    grp.bind_gen = grp.bind_gen.wrapping_add(1);
                                    RebindStep::Done(err, failed)
                                }
                            }
                        } else {
                            let grp = st.groups.get_mut(&url_group_id).unwrap();
                            grp.queue = None;
                            grp.bind_gen = grp.bind_gen.wrapping_add(1);
                            let my_gen = grp.bind_gen;
                            RebindStep::JoinThenBind {
                                new_qh: new_h,
                                my_gen,
                                stopped_old,
                            }
                        }
                    }
                }
            }
        };

        match step {
            RebindStep::Done(rc, to_join) => {
                join_listeners(to_join);
                return rc;
            }
            RebindStep::JoinThenBind {
                new_qh,
                my_gen,
                stopped_old,
            } => {
                join_listeners(stopped_old);

                let (rc, failed) = {
                    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                    let Some(grp) = st.groups.get(&url_group_id) else {
                        return ERROR_INVALID_PARAMETER;
                    };
                    if grp.bind_gen != my_gen {
                        return ERROR_OPERATION_ABORTED;
                    }
                    let Some(new_q) = st.queues.get(&new_qh).cloned() else {
                        return ERROR_INVALID_HANDLE;
                    };
                    let parsed = parse_group_urls(&grp.urls);
                    match new_q.add_prefixes_atomic(parsed) {
                        Ok(()) => {
                            let grp = st.groups.get_mut(&url_group_id).unwrap();
                            grp.queue = Some(new_qh);
                            grp.bind_gen = grp.bind_gen.wrapping_add(1);
                            (ERROR_SUCCESS, Vec::new())
                        }
                        Err((err, failed)) => (err, failed),
                    }
                };
                join_listeners(failed);
                return rc;
            }
        }
    }

    let mut bytes = vec![0u8; (property_information_length as usize).min(4096)];
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(property_information as *const u8, bytes.as_mut_ptr(), bytes.len());
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(grp) = st.groups.get_mut(&url_group_id) else {
        return ERROR_INVALID_PARAMETER;
    };
    grp.properties.insert(property, bytes);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpQueryUrlGroupProperty(
    url_group_id: ULONGLONG,
    property: u32,
    property_information: LPVOID,
    property_information_length: DWORD,
    return_length: *mut DWORD,
) -> DWORD {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(grp) = st.groups.get(&url_group_id) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(val) = grp.properties.get(&property) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if !return_length.is_null() {
        std::ptr::write_unaligned(return_length, val.len() as DWORD);
    }
    if property_information.is_null() || (property_information_length as usize) < val.len() {
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(val.as_ptr(), property_information as *mut u8, val.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpSetServerSessionProperty(
    server_session_id: ULONGLONG,
    property: u32,
    property_information: LPVOID,
    property_information_length: DWORD,
) -> DWORD {
    if property_information.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut bytes = vec![0u8; (property_information_length as usize).min(4096)];
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(property_information as *const u8, bytes.as_mut_ptr(), bytes.len());
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = st.sessions.get_mut(&server_session_id) else {
        return ERROR_INVALID_PARAMETER;
    };
    sess.properties.insert(property, bytes);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpQueryServerSessionProperty(
    server_session_id: ULONGLONG,
    property: u32,
    property_information: LPVOID,
    property_information_length: DWORD,
    return_length: *mut DWORD,
) -> DWORD {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = st.sessions.get(&server_session_id) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(val) = sess.properties.get(&property) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if !return_length.is_null() {
        std::ptr::write_unaligned(return_length, val.len() as DWORD);
    }
    if property_information.is_null() || (property_information_length as usize) < val.len() {
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(val.as_ptr(), property_information as *mut u8, val.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpSetRequestQueueProperty(
    req_queue_handle: HANDLE,
    property: u32,
    property_information: LPVOID,
    property_information_length: DWORD,
    reserved1: DWORD,
    reserved2: LPVOID,
) -> DWORD {
    if reserved1 != 0 || !reserved2.is_null() || property_information.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    match property {
        HTTP_SERVER_QUEUE_LENGTH_PROPERTY if property_information_length >= 4 => {
            let v = std::ptr::read_unaligned(property_information as *const u32);
            q.queue_len_limit.store(v, Ordering::Release);
            ERROR_SUCCESS
        }
        HTTP_SERVER_STATE_PROPERTY | HTTP_SERVER_503_VERBOSITY_PROPERTY | HTTP_SERVER_QOS_PROPERTY
        | HTTP_SERVER_TIMEOUTS_PROPERTY | HTTP_SERVER_LOGGING_PROPERTY => ERROR_SUCCESS,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

pub unsafe extern "win64" fn HttpQueryRequestQueueProperty(
    req_queue_handle: HANDLE,
    property: u32,
    property_information: LPVOID,
    property_information_length: DWORD,
    reserved1: DWORD,
    return_length: *mut DWORD,
    reserved2: LPVOID,
) -> DWORD {
    if reserved1 != 0 || !reserved2.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    if property == HTTP_SERVER_QUEUE_LENGTH_PROPERTY {
        if !return_length.is_null() {
            std::ptr::write_unaligned(return_length, 4);
        }
        if property_information.is_null() || property_information_length < 4 {
            return ERROR_MORE_DATA;
        }
        std::ptr::write_unaligned(
            property_information as *mut u32,
            q.queue_len_limit.load(Ordering::Acquire),
        );
        return ERROR_SUCCESS;
    }
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn HttpAddUrl(
    req_queue_handle: HANDLE,
    p_fully_qualified_url: LPCWSTR,
    reserved: LPVOID,
) -> DWORD {
    if !reserved.is_null() || p_fully_qualified_url.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let url = read_wide_z(p_fully_qualified_url, DEFAULT_MAX_STR_LEN);
    let Some(parsed) = parse_url_prefix(&url, 0, PrefixOwner::Direct) else {
        return ERROR_INVALID_PARAMETER;
    };
    let (rc, failed) = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = st.queues.get(&(req_queue_handle as usize)).cloned() else {
            return ERROR_INVALID_HANDLE;
        };
        match q.add_prefixes_atomic(vec![parsed]) {
            Ok(()) => (ERROR_SUCCESS, Vec::new()),
            Err((err, failed)) => (err, failed),
        }
    };
    join_listeners(failed);
    rc
}

pub unsafe extern "win64" fn HttpRemoveUrl(
    req_queue_handle: HANDLE,
    p_fully_qualified_url: LPCWSTR,
) -> DWORD {
    if p_fully_qualified_url.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let url = read_wide_z(p_fully_qualified_url, DEFAULT_MAX_STR_LEN);
    let stopped = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = st.queues.get(&(req_queue_handle as usize)).cloned() else {
            return ERROR_INVALID_HANDLE;
        };
        match q.remove_direct_prefix(&url) {
            Ok(stopped) => stopped,
            Err(err) => return err,
        }
    };
    join_listeners(stopped);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpReceiveHttpRequest(
    req_queue_handle: HANDLE,
    request_id: ULONGLONG,
    flags: DWORD,
    p_request_buffer: *mut u8,
    request_buffer_length: DWORD,
    p_bytes_received: *mut DWORD,
    p_overlapped: *mut OVERLAPPED,
) -> DWORD {
    if p_request_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if (request_buffer_length as usize) < std::mem::size_of::<HttpRequestV1>() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let Some(outputs) = Completion::capture(
        Some((p_request_buffer, request_buffer_length)), p_bytes_received, p_overlapped,
    ) else {
        return ERROR_NOACCESS;
    };
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };

    let mut req = if request_id != 0 {
        let taken = {
            let mut map = q.pending_by_id.lock().unwrap_or_else(|e| e.into_inner());
            if q.shutdown.load(Ordering::Acquire) {
                return ERROR_OPERATION_ABORTED;
            }
            match map.get(&request_id) {
                Some(r) if !r.headers_delivered => map.remove(&request_id),
                _ => None,
            }
        };
        let Some(r) = taken else {
            return ERROR_CONNECTION_INVALID;
        };
        if r.is_local_closed() {
            drop(r);
            return ERROR_CONNECTION_INVALID;
        }
        r
    } else {
        let mut discarded = Vec::new();
        let popped = {
            let mut guard = q.pending_new.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if q.shutdown.load(Ordering::Acquire) {
                    drop(guard);
                    drop(discarded);
                    return ERROR_OPERATION_ABORTED;
                }
                if let Some(r) = guard.pop_front() {
                    if !r.is_local_closed() {
                        break r;
                    }
                    discarded.push(r);
                    continue;
                }
                guard = q.cond.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        };
        drop(discarded);
        popped
    };

    match pack_request_into_buffer(&mut req, flags, p_request_buffer, request_buffer_length as usize) {
        Ok(staged) => {
            req.headers_delivered = true;
            let needs_body_entry = req.body_offset < req.body.len();
            // Serialize the callback-free batch with shutdown and registration.
            // A server seeing the published ID can immediately send a response.
            let commit = {
                let mut by_id_guard = if needs_body_entry {
                    Some(crate::thread::defer_lock(&q.pending_by_id))
                } else {
                    None
                };
                let mut active_guard = crate::thread::defer_lock(&q.active_responses);
                if q.shutdown.load(Ordering::Acquire) {
                    Err((ERROR_OPERATION_ABORTED, req))
                } else if req.is_local_closed() {
                    Err((ERROR_CONNECTION_INVALID, req))
                } else if let Some(event) = outputs.publish(0, &staged, staged.len() as DWORD, true) {
                    let req_id = req.request_id;
                    if let Some(transport) = req.transport.take() {
                        let active = match transport {
                            RequestTransport::Tcp(stream) => ActiveResponse::Tcp {
                                stream,
                                _disconnect_after: false,
                            },
                            RequestTransport::Local(sender) => ActiveResponse::Local(sender),
                        };
                        active_guard.insert(req_id, active);
                    }
                    if let Some(ref mut by_id) = by_id_guard {
                        by_id.insert(req_id, req);
                    }
                    Ok(event)
                } else {
                    Err((ERROR_NOACCESS, req))
                }
            };
            match commit {
                Err((err, mut req)) => {
                    req.abort_local(err);
                    return err;
                }
                Ok(Some(event)) => event.set(),
                Ok(None) => {}
            }
            ERROR_SUCCESS
        }
        Err(PackError::MoreData(needed)) => {
            let reinsert: Result<(), (DWORD, PendingHttpRequest)> = {
                let mut by_id = crate::thread::defer_lock(&q.pending_by_id);
                if q.shutdown.load(Ordering::Acquire) {
                    Err((ERROR_OPERATION_ABORTED, req))
                } else if req.is_local_closed() {
                    Err((ERROR_CONNECTION_INVALID, req))
                } else if outputs.publish(16, &req.request_id.to_le_bytes(), needed as DWORD, false).is_none() {
                    Err((ERROR_NOACCESS, req))
                } else {
                    let req_id = req.request_id;
                    by_id.insert(req_id, req);
                    Ok(())
                }
            };
            if let Err((err, mut req)) = reinsert {
                req.abort_local(err);
                return err;
            }
            ERROR_MORE_DATA
        }
        Err(PackError::NoAccess) => {
            req.abort_local(ERROR_NOACCESS);
            ERROR_NOACCESS
        }
    }
}

pub unsafe extern "win64" fn HttpReceiveRequestEntityBody(
    req_queue_handle: HANDLE,
    request_id: ULONGLONG,
    _flags: DWORD,
    p_buffer: *mut u8,
    buffer_length: DWORD,
    p_bytes_received: *mut DWORD,
    p_overlapped: *mut OVERLAPPED,
) -> DWORD {
    if request_id == 0 {
        return ERROR_CONNECTION_INVALID;
    }
    if p_buffer.is_null() || buffer_length == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(outputs) = Completion::capture(
        Some((p_buffer, buffer_length)), p_bytes_received, p_overlapped,
    ) else {
        return ERROR_NOACCESS;
    };
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let mut map = crate::thread::defer_lock(&q.pending_by_id);
    if q.shutdown.load(Ordering::Acquire) {
        return ERROR_OPERATION_ABORTED;
    }
    let Some(req) = map.get_mut(&request_id) else {
        drop(map);
        return if outputs.publish(0, &[], 0, false).is_some() {
            ERROR_HANDLE_EOF
        } else {
            ERROR_NOACCESS
        };
    };
    if !req.headers_delivered {
        return ERROR_CONNECTION_INVALID;
    }
    let remaining = &req.body[req.body_offset..];
    let take = remaining.len().min(buffer_length as usize);
    let Some(event) = outputs.publish(0, &remaining[..take], take as DWORD, take != 0) else {
        return ERROR_NOACCESS;
    };
    req.body_offset += take;
    let done = req.body_offset == req.body.len();
    let removed = done.then(|| map.remove(&request_id));
    drop(map);
    drop(removed);
    if let Some(event) = event {
        event.set();
    }
    if take == 0 { ERROR_HANDLE_EOF } else { ERROR_SUCCESS }
}

pub unsafe extern "win64" fn HttpSendHttpResponse(
    req_queue_handle: HANDLE,
    request_id: ULONGLONG,
    flags: DWORD,
    p_http_response: *const HttpResponseV1,
    _p_cache_policy: LPVOID,
    p_bytes_sent: *mut DWORD,
    reserved1: LPVOID,
    reserved2: DWORD,
    p_overlapped: *mut OVERLAPPED,
    _p_log_data: LPVOID,
) -> DWORD {
    if !reserved1.is_null() || reserved2 != 0 || p_http_response.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if request_id == 0 {
        return ERROR_CONNECTION_INVALID;
    }
    let Some(outputs) = Completion::capture(None, p_bytes_sent, p_overlapped) else {
        return ERROR_NOACCESS;
    };
    // Read only the 552-byte V1 prefix via checked guest memory so V1 callers are never over-read.
    let resp = match local622::read_guest_struct(p_http_response) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };

    // Take ownership of the active entry and drop `active_responses` mutex BEFORE guest reads or I/O.
    let conn = {
        let mut active = q.active_responses.lock().unwrap_or_else(|e| e.into_inner());
        if q.shutdown.load(Ordering::Acquire) {
            return ERROR_OPERATION_ABORTED;
        }
        let Some(c) = active.remove(&request_id) else {
            return ERROR_CONNECTION_INVALID;
        };
        c
    };

    match conn {
        ActiveResponse::Local(sender) => {
            q.remove_pending_by_id(request_id);
            let sent = match local622::deliver_local_response(sender, flags, &resp) {
                Ok(n) => n,
                Err(e) => return e,
            };
            outputs.finish(&[], sent)
        }
        ActiveResponse::Tcp {
            mut stream,
            mut _disconnect_after,
        } => {
            let body = match collect_data_chunks(&q, resp.entity_chunk_count, resp.p_entity_chunks) {
                Ok(b) => b,
                Err(e) => {
                    if !q.reinsert_tcp_active_if_open(request_id, stream, _disconnect_after) {
                        q.remove_pending_by_id(request_id);
                    }
                    return e;
                }
            };

            let reason = if resp.reason_length > 0 && !resp.p_reason.is_null() {
                let mut v = vec![0u8; resp.reason_length as usize];
                std::ptr::copy_nonoverlapping(resp.p_reason, v.as_mut_ptr(), v.len());
                String::from_utf8_lossy(&v).into_owned()
            } else {
                String::new()
            };

            let mut wire = Vec::<u8>::with_capacity(512 + body.len());
            let status_line = format!("HTTP/1.1 {} {}\r\n", resp.status_code, reason);
            wire.extend_from_slice(status_line.as_bytes());

            let more_data = (flags & HTTP_SEND_RESPONSE_FLAG_MORE_DATA) != 0;
            for (idx, hname) in RESPONSE_HEADER_NAMES.iter().enumerate() {
                let kh = resp.headers.known_headers[idx];
                if idx == HTTP_HEADER_DATE {
                    let date_hdr = format!("Date: {}\r\n", format_http_date());
                    wire.extend_from_slice(date_hdr.as_bytes());
                } else if kh.raw_value_length > 0 && !kh.p_raw_value.is_null() {
                    let mut val = vec![0u8; kh.raw_value_length as usize];
                    std::ptr::copy_nonoverlapping(kh.p_raw_value, val.as_mut_ptr(), val.len());
                    wire.extend_from_slice(hname.as_bytes());
                    wire.extend_from_slice(b": ");
                    wire.extend_from_slice(&val);
                    wire.extend_from_slice(b"\r\n");
                } else if idx == HTTP_HEADER_CONTENT_LENGTH && !more_data {
                    let cl = format!("Content-Length: {}\r\n", body.len());
                    wire.extend_from_slice(cl.as_bytes());
                }
            }

            if resp.headers.unknown_header_count > 0 && !resp.headers.p_unknown_headers.is_null() {
                for i in 0..resp.headers.unknown_header_count as usize {
                    let uh = std::ptr::read_unaligned(resp.headers.p_unknown_headers.add(i));
                    if uh.name_length > 0 && !uh.p_name.is_null() {
                        let mut n = vec![0u8; uh.name_length as usize];
                        std::ptr::copy_nonoverlapping(uh.p_name, n.as_mut_ptr(), n.len());
                        wire.extend_from_slice(&n);
                        wire.extend_from_slice(b": ");
                        if uh.raw_value_length > 0 && !uh.p_raw_value.is_null() {
                            let mut v = vec![0u8; uh.raw_value_length as usize];
                            std::ptr::copy_nonoverlapping(uh.p_raw_value, v.as_mut_ptr(), v.len());
                            wire.extend_from_slice(&v);
                        }
                        wire.extend_from_slice(b"\r\n");
                    }
                }
            }

            wire.extend_from_slice(b"\r\n");
            wire.extend_from_slice(&body);

            if stream.write_all(&wire).is_err() {
                q.remove_pending_by_id(request_id);
                return ERROR_CONNECTION_INVALID;
            }
            let _ = stream.flush();
            _disconnect_after = (flags & HTTP_SEND_RESPONSE_FLAG_DISCONNECT) != 0;
            if more_data {
                if !q.reinsert_tcp_active_if_open(request_id, stream, _disconnect_after) {
                    q.remove_pending_by_id(request_id);
                }
            } else {
                q.remove_pending_by_id(request_id);
            }
            outputs.finish(&[], wire.len() as DWORD)
        }
    }
}

pub unsafe extern "win64" fn HttpSendResponseEntityBody(
    req_queue_handle: HANDLE,
    request_id: ULONGLONG,
    flags: DWORD,
    entity_chunk_count: u16,
    p_entity_chunks: *const HttpDataChunk,
    p_bytes_sent: *mut DWORD,
    reserved1: LPVOID,
    reserved2: DWORD,
    p_overlapped: *mut OVERLAPPED,
    _p_log_data: LPVOID,
) -> DWORD {
    if !reserved1.is_null() || reserved2 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if request_id == 0 {
        return ERROR_CONNECTION_INVALID;
    }
    let Some(outputs) = Completion::capture(None, p_bytes_sent, p_overlapped) else {
        return ERROR_NOACCESS;
    };
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let conn = {
        let mut active = q.active_responses.lock().unwrap_or_else(|e| e.into_inner());
        if q.shutdown.load(Ordering::Acquire) {
            return ERROR_OPERATION_ABORTED;
        }
        let Some(c) = active.remove(&request_id) else {
            return ERROR_CONNECTION_INVALID;
        };
        c
    };
    match conn {
        ActiveResponse::Local(sender) => {
            q.remove_pending_by_id(request_id);
            sender.abort_with(ERROR_NOT_SUPPORTED);
            ERROR_NOT_SUPPORTED
        }
        ActiveResponse::Tcp {
            mut stream,
            _disconnect_after,
        } => {
            let body = match collect_data_chunks(&q, entity_chunk_count, p_entity_chunks) {
                Ok(b) => b,
                Err(e) => {
                    if !q.reinsert_tcp_active_if_open(request_id, stream, _disconnect_after) {
                        q.remove_pending_by_id(request_id);
                    }
                    return e;
                }
            };
            if !body.is_empty() && stream.write_all(&body).is_err() {
                q.remove_pending_by_id(request_id);
                return ERROR_CONNECTION_INVALID;
            }
            let _ = stream.flush();
            if (flags & HTTP_SEND_RESPONSE_FLAG_MORE_DATA) != 0 {
                if !q.reinsert_tcp_active_if_open(request_id, stream, _disconnect_after) {
                    q.remove_pending_by_id(request_id);
                }
            } else {
                q.remove_pending_by_id(request_id);
            }
            outputs.finish(&[], body.len() as DWORD)
        }
    }
}

// ---------------------------------------------------------------------------
// Service configuration store & fragment cache
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn HttpSetServiceConfiguration(
    service_handle: HANDLE,
    config_id: u32,
    p_config_information: LPVOID,
    config_information_length: DWORD,
    p_overlapped: LPVOID,
) -> DWORD {
    if !service_handle.is_null() || !p_overlapped.is_null() || p_config_information.is_null() || config_information_length == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut blob = vec![0u8; (config_information_length as usize).min(65536)];
    std::ptr::copy_nonoverlapping(p_config_information as *const u8, blob.as_mut_ptr(), blob.len());
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.service_config.entry(config_id).or_default().push(blob);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpQueryServiceConfiguration(
    service_handle: HANDLE,
    config_id: u32,
    p_input_config_information: LPVOID,
    input_config_information_length: DWORD,
    p_output_config_information: LPVOID,
    output_config_information_length: DWORD,
    p_return_length: *mut DWORD,
    p_overlapped: LPVOID,
) -> DWORD {
    if !service_handle.is_null() || !p_overlapped.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(list) = st.service_config.get(&config_id) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if list.is_empty() {
        return ERROR_NO_MORE_ITEMS;
    }
    // Check if input specifies an index token at offset 4..8 (HttpServiceConfigQueryNext).
    let idx = if !p_input_config_information.is_null() && input_config_information_length >= 8 {
        let query_desc = std::ptr::read_unaligned(p_input_config_information as *const u32);
        if query_desc == 1 {
            std::ptr::read_unaligned((p_input_config_information as *const u32).add(1)) as usize
        } else {
            0
        }
    } else {
        0
    };
    let Some(entry) = list.get(idx) else {
        return ERROR_NO_MORE_ITEMS;
    };
    if !p_return_length.is_null() {
        std::ptr::write_unaligned(p_return_length, entry.len() as DWORD);
    }
    if p_output_config_information.is_null() || (output_config_information_length as usize) < entry.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(entry.as_ptr(), p_output_config_information as *mut u8, entry.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpDeleteServiceConfiguration(
    service_handle: HANDLE,
    config_id: u32,
    p_config_information: LPVOID,
    config_information_length: DWORD,
    p_overlapped: LPVOID,
) -> DWORD {
    if !service_handle.is_null() || !p_overlapped.is_null() || p_config_information.is_null() || config_information_length == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(list) = st.service_config.get_mut(&config_id) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if list.is_empty() {
        return ERROR_FILE_NOT_FOUND;
    }
    list.pop();
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpAddFragmentToCache(
    req_queue_handle: HANDLE,
    url_prefix: LPCWSTR,
    data_chunk: *const HttpDataChunk,
    _cache_policy: LPVOID,
    _overlapped: LPVOID,
) -> DWORD {
    if url_prefix.is_null() || data_chunk.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let key = read_wide_z(url_prefix, DEFAULT_MAX_STR_LEN);
    let data = match collect_data_chunks(&q, 1, data_chunk) {
        Ok(d) => d,
        Err(e) => return e,
    };
    q.fragments
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, data);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpReadFragmentFromCache(
    req_queue_handle: HANDLE,
    url_prefix: LPCWSTR,
    _byte_range: LPVOID,
    buffer: *mut u8,
    buffer_length: DWORD,
    bytes_read: *mut DWORD,
    _overlapped: LPVOID,
) -> DWORD {
    if url_prefix.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let key = read_wide_z(url_prefix, DEFAULT_MAX_STR_LEN);
    let frags = q.fragments.lock().unwrap_or_else(|e| e.into_inner());
    let Some(data) = frags.get(&key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, data.len() as DWORD);
    }
    if buffer.is_null() || (buffer_length as usize) < data.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpFlushResponseCache(
    req_queue_handle: HANDLE,
    url_prefix: LPCWSTR,
    flags: DWORD,
    _overlapped: LPVOID,
) -> DWORD {
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let mut frags = q.fragments.lock().unwrap_or_else(|e| e.into_inner());
    if url_prefix.is_null() {
        frags.clear();
    } else {
        let prefix = read_wide_z(url_prefix, DEFAULT_MAX_STR_LEN);
        if (flags & 1) != 0 {
            frags.retain(|k, _| !k.starts_with(&prefix));
        } else {
            frags.remove(&prefix);
        }
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Remaining httpapi.spec exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn HttpCancelHttpRequest(
    req_queue_handle: HANDLE,
    request_id: ULONGLONG,
    _overlapped: LPVOID,
) -> DWORD {
    if request_id == 0 {
        return ERROR_CONNECTION_INVALID;
    }
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    if q.remove_request_everywhere(request_id, Some(ERROR_OPERATION_ABORTED)) {
        ERROR_SUCCESS
    } else {
        ERROR_CONNECTION_INVALID
    }
}

pub unsafe extern "win64" fn HttpControlService(_a: LPVOID, _b: DWORD) -> DWORD {
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn HttpGetCounters(
    _handle: HANDLE,
    _group: u32,
    _size: *mut DWORD,
    _buf: LPVOID,
) -> DWORD {
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn HttpReceiveClientCertificate(
    _req_queue_handle: HANDLE,
    _connection_id: ULONGLONG,
    _flags: DWORD,
    _ssl_client_cert_info: LPVOID,
    _info_size: DWORD,
    _bytes_received: *mut DWORD,
    _overlapped: LPVOID,
) -> DWORD {
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn HttpWaitForDemandStart(
    req_queue_handle: HANDLE,
    overlapped: *mut OVERLAPPED,
) -> DWORD {
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    if q.is_none() {
        return ERROR_INVALID_HANDLE;
    }
    if !overlapped.is_null() {
        return ERROR_IO_PENDING;
    }
    ERROR_NOT_ENOUGH_MEMORY
}

pub unsafe extern "win64" fn HttpWaitForDisconnect(
    req_queue_handle: HANDLE,
    connection_id: ULONGLONG,
    overlapped: *mut OVERLAPPED,
) -> DWORD {
    HttpWaitForDisconnectEx(req_queue_handle, connection_id, 0, overlapped)
}

pub unsafe extern "win64" fn HttpWaitForDisconnectEx(
    req_queue_handle: HANDLE,
    connection_id: ULONGLONG,
    _reserved: DWORD,
    _overlapped: *mut OVERLAPPED,
) -> DWORD {
    if connection_id == 0 {
        return ERROR_CONNECTION_INVALID;
    }
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    if q.is_none() {
        return ERROR_INVALID_HANDLE;
    }
    // Async peer-disconnect notification is not yet tracked; fail honestly rather than
    // spuriously completing and causing callers to tear down active connections.
    ERROR_CALL_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn httpapi_v2_live_http_roundtrip() {
        // Reserve an ephemeral free port, then drop the probe listener so httpapi binds it.
        let probe = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        unsafe {
            let ver = HttpApiVersion { major: 2, minor: 0 };
            assert_eq!(HttpInitialize(ver, HTTP_INITIALIZE_SERVER, std::ptr::null_mut()), ERROR_SUCCESS);

            let mut sess_id = 0u64;
            assert_eq!(HttpCreateServerSession(ver, &mut sess_id, 0), ERROR_SUCCESS);
            let mut grp_id = 0u64;
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp_id, 0), ERROR_SUCCESS);

            let mut queue: HANDLE = std::ptr::null_mut();
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut queue),
                ERROR_SUCCESS
            );

            let mut bind_info = HttpBindingInfo {
                flags: 1,
                request_queue_handle: queue,
            };
            assert_eq!(
                HttpSetUrlGroupProperty(
                    grp_id,
                    HTTP_SERVER_BINDING_PROPERTY,
                    &mut bind_info as *mut HttpBindingInfo as LPVOID,
                    std::mem::size_of::<HttpBindingInfo>() as DWORD,
                ),
                ERROR_SUCCESS
            );

            let url_w = to_wide_z(&format!("http://127.0.0.1:{port}/api/"));
            assert_eq!(HttpAddUrlToUrlGroup(grp_id, url_w.as_ptr(), 0x1234, 0), ERROR_SUCCESS);

            // Spawn a real TCP HTTP/1.1 client.
            let client_handle = std::thread::spawn(move || {
                let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
                let req = format!(
                    "POST /api/ping?k=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Test: yes\r\nContent-Length: 5\r\n\r\nhello"
                );
                stream.write_all(req.as_bytes()).unwrap();
                let mut resp = String::new();
                stream.read_to_string(&mut resp).unwrap();
                resp
            });

            let mut req_buf = vec![0u8; 8192];
            let mut recvd = 0u32;
            assert_eq!(
                HttpReceiveHttpRequest(
                    queue,
                    0,
                    HTTP_RECEIVE_REQUEST_FLAG_COPY_BODY,
                    req_buf.as_mut_ptr(),
                    req_buf.len() as DWORD,
                    &mut recvd,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let req = std::ptr::read_unaligned(req_buf.as_ptr() as *const HttpRequestV2);
            assert_eq!(req.s.verb, 6); // HttpVerbPOST
            assert_eq!(req.s.url_context, 0x1234);
            assert_eq!(req.s.entity_chunk_count, 1);
            let body_chunk = std::ptr::read_unaligned(req.s.p_entity_chunks);
            let body_slice = std::slice::from_raw_parts(
                body_chunk.field0 as *const u8,
                (body_chunk.field1 & 0xFFFF_FFFF) as usize,
            );
            assert_eq!(body_slice, b"hello");

            // Send HTTP/1.1 200 OK response.
            let reason = b"OK";
            let payload = b"world!";
            let mut chunk = HttpDataChunk {
                data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                _pad: 0,
                field0: payload.as_ptr() as u64,
                field1: payload.len() as u64,
                field2: 0,
            };
            let mut resp: HttpResponseV1 = std::mem::zeroed();
            resp.status_code = 200;
            resp.reason_length = reason.len() as u16;
            resp.p_reason = reason.as_ptr();
            resp.entity_chunk_count = 1;
            resp.p_entity_chunks = &mut chunk;

            let mut sent = 0u32;
            assert_eq!(
                HttpSendHttpResponse(
                    queue,
                    req.s.request_id,
                    HTTP_SEND_RESPONSE_FLAG_DISCONNECT,
                    &resp,
                    std::ptr::null_mut(),
                    &mut sent,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert!(sent > payload.len() as u32);

            let client_resp = client_handle.join().unwrap();
            assert!(client_resp.starts_with("HTTP/1.1 200 OK\r\n"));
            assert!(client_resp.ends_with("\r\n\r\nworld!"));

            assert_eq!(
                HttpRemoveUrlFromUrlGroup(grp_id, url_w.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(HttpCloseRequestQueue(queue), ERROR_SUCCESS);
            assert_eq!(HttpCloseUrlGroup(grp_id), ERROR_SUCCESS);
            assert_eq!(HttpCloseServerSession(sess_id), ERROR_SUCCESS);
            assert_eq!(HttpTerminate(HTTP_INITIALIZE_SERVER, std::ptr::null_mut()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn service_configuration_and_fragment_cache() {
        unsafe {
            let mut cfg = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
            assert_eq!(
                HttpSetServiceConfiguration(
                    std::ptr::null_mut(),
                    2,
                    cfg.as_mut_ptr() as LPVOID,
                    cfg.len() as DWORD,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let mut out = [0u8; 16];
            let mut ret_len = 0u32;
            assert_eq!(
                HttpQueryServiceConfiguration(
                    std::ptr::null_mut(),
                    2,
                    std::ptr::null_mut(),
                    0,
                    out.as_mut_ptr() as LPVOID,
                    out.len() as DWORD,
                    &mut ret_len,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ret_len, 8);
            assert_eq!(&out[..8], &cfg);
            assert_eq!(
                HttpDeleteServiceConfiguration(
                    std::ptr::null_mut(),
                    2,
                    cfg.as_mut_ptr() as LPVOID,
                    cfg.len() as DWORD,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );

            // Fragment cache test.
            let mut q: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateHttpHandle(&mut q, 0), ERROR_SUCCESS);
            let frag_name = to_wide_z("http://localhost:80/static/logo");
            let data = b"PNGDATA";
            let chunk = HttpDataChunk {
                data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                _pad: 0,
                field0: data.as_ptr() as u64,
                field1: data.len() as u64,
                field2: 0,
            };
            assert_eq!(
                HttpAddFragmentToCache(q, frag_name.as_ptr(), &chunk, std::ptr::null_mut(), std::ptr::null_mut()),
                ERROR_SUCCESS
            );
            let mut rbuf = [0u8; 32];
            let mut rlen = 0u32;
            assert_eq!(
                HttpReadFragmentFromCache(
                    q,
                    frag_name.as_ptr(),
                    std::ptr::null_mut(),
                    rbuf.as_mut_ptr(),
                    rbuf.len() as DWORD,
                    &mut rlen,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&rbuf[..rlen as usize], data);
            assert_eq!(HttpFlushResponseCache(q, frag_name.as_ptr(), 0, std::ptr::null_mut()), ERROR_SUCCESS);

            // Null request buffer must fail up front without blocking/dequeuing.
            let mut rcv = 0u32;
            assert_eq!(
                HttpReceiveHttpRequest(
                    q,
                    0,
                    0,
                    std::ptr::null_mut(),
                    4096,
                    &mut rcv,
                    std::ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            // HttpWaitForDisconnect must not fake ERROR_SUCCESS.
            assert_eq!(
                HttpWaitForDisconnect(q, 1, std::ptr::null_mut()),
                ERROR_CALL_NOT_IMPLEMENTED
            );

            // CookedUrl for `GET /?k=v` must locate abs_path after `http://{host}`, not inside `http://`.
            let mut root_req = PendingHttpRequest {
                request_id: 77,
                connection_id: 88,
                url_context: 0,
                version: HttpVersion { major: 1, minor: 1 },
                verb_id: 4,
                verb_str: "GET".to_string(),
                raw_url: "/?k=v".to_string(),
                full_url: "http://127.0.0.1:8080/?k=v".to_string(),
                host: "127.0.0.1:8080".to_string(),
                abs_path: "/".to_string(),
                query_string: "?k=v".to_string(),
                known_headers: std::array::from_fn(|_| None),
                unknown_headers: Vec::new(),
                body: Vec::new(),
                body_offset: 0,
                headers_delivered: false,
                total_bytes_received: 32,
                local_addr: None,
                remote_addr: None,
                transport: None,
            };
            let mut packed = vec![0u8; 4096];
            let staged = pack_request_into_buffer(&mut root_req, 0, packed.as_mut_ptr(), packed.len()).unwrap();
            assert!(staged.len() >= std::mem::size_of::<HttpRequestV2>());
            packed[..staged.len()].copy_from_slice(&staged);
            let r2 = std::ptr::read_unaligned(packed.as_ptr() as *const HttpRequestV2);
            let abs_s = crate::strings::read_wide_len(
                r2.s.cooked_url.p_abs_path,
                (r2.s.cooked_url.abs_path_length / 2) as usize,
            );
            let q_s = crate::strings::read_wide_len(
                r2.s.cooked_url.p_query_string,
                (r2.s.cooked_url.query_string_length / 2) as usize,
            );
            assert_eq!(abs_s, "/");
            assert_eq!(q_s, "?k=v");

            assert_eq!(HttpCloseRequestQueue(q), ERROR_SUCCESS);
        }
    }

    fn reserve_ephemeral_port() -> u16 {
        let probe = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        port
    }

    fn queue_arc(handle: HANDLE) -> Arc<RequestQueueInner> {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queues
            .get(&(handle as usize))
            .cloned()
            .expect("live queue")
    }

    unsafe fn set_group_binding(grp_id: u64, flags: u32, queue: HANDLE) -> DWORD {
        let mut info = HttpBindingInfo {
            flags,
            request_queue_handle: queue,
        };
        HttpSetUrlGroupProperty(
            grp_id,
            HTTP_SERVER_BINDING_PROPERTY,
            &mut info as *mut HttpBindingInfo as LPVOID,
            std::mem::size_of::<HttpBindingInfo>() as DWORD,
        )
    }

    #[test]
    fn url_group_unbind_rebind_and_ownership_isolation() {
        let port = reserve_ephemeral_port();
        let g1_url = to_wide_z(&format!("http://127.0.0.1:{port}/g1/"));
        let g2_url = to_wide_z(&format!("http://127.0.0.1:{port}/g2/"));
        let direct_url = to_wide_z(&format!("http://127.0.0.1:{port}/direct/"));

        unsafe {
            let ver = HttpApiVersion { major: 2, minor: 0 };
            let mut sess_id = 0u64;
            let mut grp1 = 0u64;
            let mut grp2 = 0u64;
            let mut q1: HANDLE = std::ptr::null_mut();
            let mut q2: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateServerSession(ver, &mut sess_id, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp1, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp2, 0), ERROR_SUCCESS);
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q1),
                ERROR_SUCCESS
            );
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q2),
                ERROR_SUCCESS
            );
            let q1_arc = queue_arc(q1);
            let q2_arc = queue_arc(q2);

            assert_eq!(set_group_binding(grp1, 1, q1), ERROR_SUCCESS);
            assert_eq!(set_group_binding(grp2, 1, q1), ERROR_SUCCESS);
            assert_eq!(HttpAddUrlToUrlGroup(grp1, g1_url.as_ptr(), 0x11, 0), ERROR_SUCCESS);
            assert_eq!(HttpAddUrlToUrlGroup(grp2, g2_url.as_ptr(), 0x22, 0), ERROR_SUCCESS);
            assert_eq!(HttpAddUrl(q1, direct_url.as_ptr(), std::ptr::null_mut()), ERROR_SUCCESS);

            // Prevent cross-group and direct removal of prefixes owned by another entity.
            assert_eq!(HttpRemoveUrl(q1, g1_url.as_ptr()), ERROR_FILE_NOT_FOUND);
            assert_eq!(HttpRemoveUrlFromUrlGroup(grp2, g1_url.as_ptr(), 0), ERROR_FILE_NOT_FOUND);
            assert_eq!(
                HttpRemoveUrlFromUrlGroup(grp2, direct_url.as_ptr(), 0),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 3);

            // Unbind removes only grp1's prefix; direct and grp2 prefixes + listener stay intact.
            assert_eq!(set_group_binding(grp1, 0, std::ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 2);
            assert_eq!(q1_arc.listeners.lock().unwrap().len(), 1);
            let cancel = AtomicBool::new(false);
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/g1/x"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );

            // Closing grp2 leaves direct intact; removing direct releases the unused listener.
            assert_eq!(HttpCloseUrlGroup(grp2), ERROR_SUCCESS);
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 1);
            assert_eq!(HttpRemoveUrl(q1, direct_url.as_ptr()), ERROR_SUCCESS);
            assert!(q1_arc.prefixes.lock().unwrap().is_empty());
            assert!(q1_arc.listeners.lock().unwrap().is_empty());
            drop(TcpListener::bind(format!("127.0.0.1:{port}")).expect("port released"));

            // Rebinding grp1 from q1 to q2 stops q1's listener and moves routing cleanly to q2.
            assert_eq!(set_group_binding(grp1, 1, q1), ERROR_SUCCESS);
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 1);
            assert_eq!(set_group_binding(grp1, 1, q2), ERROR_SUCCESS);
            assert!(q1_arc.prefixes.lock().unwrap().is_empty());
            assert!(q1_arc.listeners.lock().unwrap().is_empty());
            assert_eq!(q2_arc.prefixes.lock().unwrap().len(), 1);
            assert_eq!(q2_arc.listeners.lock().unwrap().len(), 1);

            assert_eq!(HttpCloseUrlGroup(grp1), ERROR_SUCCESS);
            assert!(q2_arc.prefixes.lock().unwrap().is_empty());
            assert!(q2_arc.listeners.lock().unwrap().is_empty());
            drop(TcpListener::bind(format!("127.0.0.1:{port}")).expect("port released on close"));

            assert_eq!(HttpCloseRequestQueue(q1), ERROR_SUCCESS);
            assert_eq!(HttpCloseRequestQueue(q2), ERROR_SUCCESS);
            assert_eq!(HttpCloseServerSession(sess_id), ERROR_SUCCESS);
        }
    }

    #[test]
    fn url_group_failed_bind_collisions_leave_no_stale_state() {
        let probe1 = TcpListener::bind("127.0.0.1:0").expect("bind p1");
        let probe2 = TcpListener::bind("127.0.0.1:0").expect("bind p2");
        let probe3 = TcpListener::bind("127.0.0.1:0").expect("bind p3");
        let (p1, p2, p3) = (
            probe1.local_addr().unwrap().port(),
            probe2.local_addr().unwrap().port(),
            probe3.local_addr().unwrap().port(),
        );
        drop(probe1);
        drop(probe2);
        drop(probe3);

        let shared_w = to_wide_z(&format!("http://127.0.0.1:{p1}/shared/"));
        let fresh_w = to_wide_z(&format!("http://127.0.0.1:{p2}/fresh/"));
        let ok_w = to_wide_z(&format!("http://127.0.0.1:{p3}/ok/"));
        let busy_w = to_wide_z(&format!("http://127.0.0.1:{p2}/busy/"));

        unsafe {
            let ver = HttpApiVersion { major: 2, minor: 0 };
            let mut sess_id = 0u64;
            let mut grp1 = 0u64;
            let mut grp2 = 0u64;
            let mut grp3 = 0u64;
            let mut q1: HANDLE = std::ptr::null_mut();
            let mut q2: HANDLE = std::ptr::null_mut();
            let mut q_dead: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateServerSession(ver, &mut sess_id, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp1, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp2, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp3, 0), ERROR_SUCCESS);
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q1),
                ERROR_SUCCESS
            );
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q2),
                ERROR_SUCCESS
            );
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q_dead),
                ERROR_SUCCESS
            );
            let q1_arc = queue_arc(q1);
            let q2_arc = queue_arc(q2);

            // Duplicate prefix collision on group bind leaves no partial registrations and
            // does not allow closing the failed group to remove grp1's prefix.
            assert_eq!(set_group_binding(grp1, 1, q1), ERROR_SUCCESS);
            assert_eq!(HttpAddUrlToUrlGroup(grp1, shared_w.as_ptr(), 1, 0), ERROR_SUCCESS);
            assert_eq!(HttpAddUrlToUrlGroup(grp2, fresh_w.as_ptr(), 2, 0), ERROR_SUCCESS);
            assert_eq!(HttpAddUrlToUrlGroup(grp2, shared_w.as_ptr(), 3, 0), ERROR_SUCCESS);
            assert_eq!(set_group_binding(grp2, 1, q1), ERROR_ALREADY_EXISTS);
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 1);
            assert_eq!(q1_arc.listeners.lock().unwrap().len(), 1);
            drop(TcpListener::bind(format!("127.0.0.1:{p2}")).expect("p2 stayed free"));
            assert_eq!(HttpCloseUrlGroup(grp2), ERROR_SUCCESS);
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 1);

            // Socket bind collision on the second URL leaves zero prefixes or listeners on q2.
            let occupied = TcpListener::bind(format!("127.0.0.1:{p2}")).expect("occupy p2");
            assert_eq!(HttpAddUrlToUrlGroup(grp3, ok_w.as_ptr(), 4, 0), ERROR_SUCCESS);
            assert_eq!(HttpAddUrlToUrlGroup(grp3, busy_w.as_ptr(), 5, 0), ERROR_SUCCESS);
            assert_eq!(set_group_binding(grp3, 1, q2), ERROR_ALREADY_EXISTS);
            assert!(q2_arc.prefixes.lock().unwrap().is_empty());
            assert!(q2_arc.listeners.lock().unwrap().is_empty());
            drop(TcpListener::bind(format!("127.0.0.1:{p3}")).expect("p3 stayed free"));
            let cancel = AtomicBool::new(false);
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{p3}/ok/item"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );
            drop(occupied);

            // Failed rebind onto a shut-down queue preserves grp1's live binding on q1.
            assert_eq!(HttpShutdownRequestQueue(q_dead), ERROR_SUCCESS);
            assert_eq!(set_group_binding(grp1, 1, q_dead), ERROR_INVALID_HANDLE);
            assert_eq!(q1_arc.prefixes.lock().unwrap().len(), 1);

            assert_eq!(HttpCloseUrlGroup(grp1), ERROR_SUCCESS);
            assert_eq!(HttpCloseUrlGroup(grp3), ERROR_SUCCESS);
            assert_eq!(HttpCloseRequestQueue(q1), ERROR_SUCCESS);
            assert_eq!(HttpCloseRequestQueue(q2), ERROR_SUCCESS);
            assert_eq!(HttpCloseRequestQueue(q_dead), ERROR_SUCCESS);
            assert_eq!(HttpCloseServerSession(sess_id), ERROR_SUCCESS);
        }
    }

    #[test]
    fn teardown_unread_leftovers_and_consistent_cancel() {
        let port = reserve_ephemeral_port();
        let url_w = to_wide_z(&format!("http://127.0.0.1:{port}/td/"));

        unsafe {
            let mut q: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateHttpHandle(&mut q, 0), ERROR_SUCCESS);
            assert_eq!(HttpAddUrl(q, url_w.as_ptr(), std::ptr::null_mut()), ERROR_SUCCESS);
            let q_arc = queue_arc(q);

            // 1) Responding to a TCP POST without reading its entity body removes the unread leftover.
            let client1 = std::thread::spawn(move || {
                let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
                let req = format!(
                    "POST /td/unread HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 9\r\n\r\nleftovers"
                );
                stream.write_all(req.as_bytes()).unwrap();
                let mut resp = String::new();
                let _ = stream.read_to_string(&mut resp);
                resp
            });
            let mut req_buf = vec![0u8; 8192];
            let mut recvd = 0u32;
            assert_eq!(
                HttpReceiveHttpRequest(
                    q,
                    0,
                    0,
                    req_buf.as_mut_ptr(),
                    req_buf.len() as DWORD,
                    &mut recvd,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let req1 = std::ptr::read_unaligned(req_buf.as_ptr() as *const HttpRequestV2);
            assert_ne!(req1.s.flags & HTTP_REQUEST_FLAG_MORE_ENTITY_BODY_EXISTS, 0);
            assert!(q_arc.pending_by_id.lock().unwrap().contains_key(&req1.s.request_id));
            assert!(q_arc.active_responses.lock().unwrap().contains_key(&req1.s.request_id));

            let mut resp: HttpResponseV1 = std::mem::zeroed();
            resp.status_code = 200;
            let mut sent = 0u32;
            assert_eq!(
                HttpSendHttpResponse(
                    q,
                    req1.s.request_id,
                    HTTP_SEND_RESPONSE_FLAG_DISCONNECT,
                    &resp,
                    std::ptr::null_mut(),
                    &mut sent,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert!(client1.join().unwrap().starts_with("HTTP/1.1 200 "));
            assert!(q_arc.pending_by_id.lock().unwrap().is_empty());
            assert!(q_arc.active_responses.lock().unwrap().is_empty());

            // 2) HttpCancelHttpRequest removes both pending_by_id and active_responses atomically.
            let client2 = std::thread::spawn(move || {
                let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
                let req = format!(
                    "POST /td/cancel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 6\r\n\r\nabcdef"
                );
                stream.write_all(req.as_bytes()).unwrap();
                let mut buf = Vec::new();
                let _ = stream.read_to_end(&mut buf);
            });
            assert_eq!(
                HttpReceiveHttpRequest(
                    q,
                    0,
                    0,
                    req_buf.as_mut_ptr(),
                    req_buf.len() as DWORD,
                    &mut recvd,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let req2 = std::ptr::read_unaligned(req_buf.as_ptr() as *const HttpRequestV2);
            assert!(q_arc.pending_by_id.lock().unwrap().contains_key(&req2.s.request_id));
            assert!(q_arc.active_responses.lock().unwrap().contains_key(&req2.s.request_id));
            assert_eq!(
                HttpCancelHttpRequest(q, req2.s.request_id, std::ptr::null_mut()),
                ERROR_SUCCESS
            );
            assert!(q_arc.pending_by_id.lock().unwrap().is_empty());
            assert!(q_arc.active_responses.lock().unwrap().is_empty());
            assert_eq!(
                HttpCancelHttpRequest(q, req2.s.request_id, std::ptr::null_mut()),
                ERROR_CONNECTION_INVALID
            );
            client2.join().unwrap();

            // 3) Shutdown stops/releases listener immediately and rejects TCP active reinsert.
            assert_eq!(HttpShutdownRequestQueue(q), ERROR_SUCCESS);
            assert!(q_arc.listeners.lock().unwrap().is_empty());
            assert!(q_arc.prefixes.lock().unwrap().is_empty());
            let probe = TcpListener::bind(format!("127.0.0.1:{port}")).expect("port freed");
            let client_stream =
                TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect probe");
            let _accepted = probe.accept().expect("accept probe");
            assert!(!q_arc.reinsert_tcp_active_if_open(999, client_stream, false));
            assert!(q_arc.active_responses.lock().unwrap().is_empty());
            drop(_accepted);
            drop(probe);

            assert_eq!(HttpCloseRequestQueue(q), ERROR_SUCCESS);
        }
    }
}
