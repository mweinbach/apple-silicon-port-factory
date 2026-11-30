// Ported from Wine 11.23 dlls/httpapi/ and include/http.h (LGPL-2.1-or-later)
//! `httpapi.dll`: Windows HTTP Server API (v1 & v2) backed by real `TcpListener`
//! HTTP/1.1 servers, URL-prefix routing, request queues, entity-body streaming,
//! response serialization, fragment cache, and service configuration store.

use crate::kernel32::file::OVERLAPPED;
use crate::kernel32::threads::SetEvent;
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

// ---------------------------------------------------------------------------
// Constants & error codes (http.h / winerror.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_HANDLE_EOF: DWORD = 38;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_CALL_NOT_IMPLEMENTED: DWORD = 120;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_ALREADY_EXISTS: DWORD = 183;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_NO_MORE_ITEMS: DWORD = 259;
const ERROR_OPERATION_ABORTED: DWORD = 995;
const ERROR_IO_PENDING: DWORD = 997;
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

#[derive(Clone)]
struct ParsedUrlPrefix {
    raw_url: String,
    scheme: String,
    host: String,
    port: u16,
    path: String,
    context: u64,
}

fn parse_url_prefix(url: &str, context: u64) -> Option<ParsedUrlPrefix> {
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
    })
}

fn bind_addr_for_prefix(host: &str, port: u16) -> String {
    match host {
        "+" | "*" | "0.0.0.0" => format!("0.0.0.0:{port}"),
        "localhost" => format!("127.0.0.1:{port}"),
        h => format!("{h}:{port}"),
    }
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
    total_bytes_received: u64,
    local_addr: Option<SocketAddr>,
    remote_addr: Option<SocketAddr>,
    stream: Option<TcpStream>,
}

struct ActiveResponse {
    stream: TcpStream,
    disconnect_after: bool,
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
        {
            // Hold `pending_new` while setting `shutdown` and notifying `cond` so
            // `HttpReceiveHttpRequest` cannot observe `shutdown == false` and miss
            // the wakeup before entering `cond.wait()`.
            let _guard = self.pending_new.lock().unwrap_or_else(|e| e.into_inner());
            self.shutdown.store(true, Ordering::Release);
            self.cond.notify_all();
        }
        let listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        for l in listeners.iter() {
            l.stop.store(true, Ordering::Release);
        }
    }

    fn add_prefix(self: &Arc<Self>, prefix: ParsedUrlPrefix) -> DWORD {
        let bind_key = bind_addr_for_prefix(&prefix.host, prefix.port);
        {
            let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
            if prefs.iter().any(|p| p.raw_url.eq_ignore_ascii_case(&prefix.raw_url)) {
                return ERROR_ALREADY_EXISTS;
            }
            prefs.push(prefix.clone());
        }
        let need_listener = {
            let listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
            !listeners.iter().any(|l| l.bind_key == bind_key)
        };
        if need_listener {
            let listener = match TcpListener::bind(&bind_key) {
                Ok(l) => l,
                Err(_) => {
                    let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
                    prefs.retain(|p| !p.raw_url.eq_ignore_ascii_case(&prefix.raw_url));
                    return ERROR_ALREADY_EXISTS;
                }
            };
            let _ = listener.set_nonblocking(true);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_c = Arc::clone(&stop);
            let q = Arc::clone(self);
            let scheme = prefix.scheme.clone();
            let port = prefix.port;
            let _ = std::thread::Builder::new()
                .name(format!("httpapi-{port}"))
                .spawn(move || {
                    accept_loop(listener, q, stop_c, scheme, port);
                });
            self.listeners
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ListenerHandle { bind_key, stop });
        }
        ERROR_SUCCESS
    }

    fn remove_prefix(&self, url: &str) -> DWORD {
        let mut prefs = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        let before = prefs.len();
        prefs.retain(|p| !p.raw_url.eq_ignore_ascii_case(url));
        if prefs.len() == before {
            return ERROR_FILE_NOT_FOUND;
        }
        ERROR_SUCCESS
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
                let q = Arc::clone(&queue);
                let sc = scheme.clone();
                let _ = std::thread::spawn(move || {
                    handle_connection(stream, remote_addr, q, &sc, port);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(10));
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

    // Match best registered prefix context.
    let url_context = {
        let prefs = queue.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        prefs
            .iter()
            .filter(|p| abs_path.starts_with(&p.path) || p.path == "/")
            .max_by_key(|p| p.path.len())
            .map(|p| p.context)
            .unwrap_or(0)
    };

    let req = PendingHttpRequest {
        request_id: NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed),
        connection_id: NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed),
        url_context,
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
        total_bytes_received,
        local_addr,
        remote_addr: Some(remote_addr),
        stream: Some(stream),
    };

    let mut q = queue.pending_new.lock().unwrap_or_else(|e| e.into_inner());
    q.push_back(req);
    queue.cond.notify_one();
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

unsafe fn pack_request_into_buffer(
    req: &mut PendingHttpRequest,
    flags: DWORD,
    buf: *mut u8,
    buf_size: usize,
) -> Result<usize, usize> {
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
        return Err(needed);
    }

    std::ptr::write_bytes(buf, 0, needed);
    let mut off = hdr_size;

    off = align8(off);
    let local_ptr = buf.add(off);
    std::ptr::copy_nonoverlapping(local_sa.as_ptr(), local_ptr, local_sa.len());
    off += local_sa.len();

    off = align8(off);
    let remote_ptr = buf.add(off);
    std::ptr::copy_nonoverlapping(remote_sa.as_ptr(), remote_ptr, remote_sa.len());
    off += remote_sa.len();

    let (p_unknown_verb, unknown_verb_len) = if req.verb_id == 1 {
        let p = buf.add(off);
        std::ptr::copy_nonoverlapping(req.verb_str.as_ptr(), p, req.verb_str.len());
        *p.add(req.verb_str.len()) = 0;
        off += req.verb_str.len() + 1;
        (p as *const u8, req.verb_str.len() as u16)
    } else {
        (std::ptr::null(), 0u16)
    };

    let p_raw_url = buf.add(off);
    std::ptr::copy_nonoverlapping(req.raw_url.as_ptr(), p_raw_url, req.raw_url.len());
    *p_raw_url.add(req.raw_url.len()) = 0;
    off += req.raw_url.len() + 1;

    off = align8(off);
    let p_full_w = buf.add(off) as *mut u16;
    for (i, &u) in full_w.iter().enumerate() {
        std::ptr::write_unaligned(p_full_w.add(i), u);
    }
    off += full_w.len() * 2;

    let q_ptr = if q_w_len > 0 {
        p_full_w.add(abs_u16_off + abs_w_len) as *const u16
    } else {
        std::ptr::null()
    };

    let mut known_out = [HttpKnownHeader {
        raw_value_length: 0,
        p_raw_value: std::ptr::null(),
    }; HTTP_HEADER_REQUEST_MAX];

    for (idx, opt_val) in req.known_headers.iter().enumerate() {
        if let Some(val) = opt_val {
            let p = buf.add(off);
            std::ptr::copy_nonoverlapping(val.as_ptr(), p, val.len());
            *p.add(val.len()) = 0;
            off += val.len() + 1;
            known_out[idx] = HttpKnownHeader {
                raw_value_length: val.len() as u16,
                p_raw_value: p as *const u8,
            };
        }
    }

    let (p_unknown_headers, unknown_header_count) = if !req.unknown_headers.is_empty() {
        off = align8(off);
        let arr = buf.add(off) as *mut HttpUnknownHeader;
        off += req.unknown_headers.len() * std::mem::size_of::<HttpUnknownHeader>();
        for (i, (k, v)) in req.unknown_headers.iter().enumerate() {
            let kp = buf.add(off);
            std::ptr::copy_nonoverlapping(k.as_ptr(), kp, k.len());
            *kp.add(k.len()) = 0;
            off += k.len() + 1;

            let vp = buf.add(off);
            std::ptr::copy_nonoverlapping(v.as_ptr(), vp, v.len());
            *vp.add(v.len()) = 0;
            off += v.len() + 1;

            std::ptr::write_unaligned(
                arr.add(i),
                HttpUnknownHeader {
                    name_length: k.len() as u16,
                    raw_value_length: v.len() as u16,
                    p_name: kp,
                    p_raw_value: vp,
                },
            );
        }
        (arr, req.unknown_headers.len() as u16)
    } else {
        (std::ptr::null_mut(), 0u16)
    };

    let (entity_chunk_count, p_entity_chunks, req_flags) = if copy_body {
        off = align8(off);
        let chunk_ptr = buf.add(off) as *mut HttpDataChunk;
        off += std::mem::size_of::<HttpDataChunk>();
        let data_ptr = buf.add(off);
        std::ptr::copy_nonoverlapping(req.body.as_ptr(), data_ptr, req.body.len());
        off += req.body.len();
        std::ptr::write_unaligned(
            chunk_ptr,
            HttpDataChunk {
                data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                _pad: 0,
                field0: data_ptr as u64,
                field1: req.body.len() as u64,
                field2: 0,
            },
        );
        req.body_offset = req.body.len();
        (1u16, chunk_ptr, 0u32)
    } else if !req.body.is_empty() {
        (0u16, std::ptr::null_mut(), HTTP_REQUEST_FLAG_MORE_ENTITY_BODY_EXISTS)
    } else {
        (0u16, std::ptr::null_mut(), 0u32)
    };

    let out = HttpRequestV2 {
        s: HttpRequestV1 {
            flags: req_flags,
            connection_id: req.connection_id,
            request_id: req.request_id,
            url_context: req.url_context,
            version: req.version,
            verb: req.verb_id,
            unknown_verb_length: unknown_verb_len,
            raw_url_length: req.raw_url.len() as u16,
            p_unknown_verb,
            p_raw_url,
            cooked_url: HttpCookedUrl {
                full_url_length: ((full_w.len() - 1) * 2) as u16,
                host_length: (host_w_len * 2) as u16,
                abs_path_length: (abs_w_len * 2) as u16,
                query_string_length: (q_w_len * 2) as u16,
                p_full_url: p_full_w as *const u16,
                p_host: p_full_w.add(host_u16_off) as *const u16,
                p_abs_path: p_full_w.add(abs_u16_off) as *const u16,
                p_query_string: q_ptr,
            },
            address: HttpTransportAddress {
                p_remote_address: remote_ptr,
                p_local_address: local_ptr,
            },
            headers: HttpRequestHeaders {
                unknown_header_count,
                p_unknown_headers,
                trailer_count: 0,
                p_trailers: std::ptr::null_mut(),
                known_headers: known_out,
            },
            bytes_received: req.total_bytes_received,
            entity_chunk_count,
            p_entity_chunks,
            raw_connection_id: req.connection_id,
            p_ssl_info: std::ptr::null_mut(),
        },
        request_info_count: 0,
        p_request_info: std::ptr::null_mut(),
    };
    std::ptr::write_unaligned(buf as *mut HttpRequestV2, out);
    Ok(off)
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

unsafe fn signal_overlapped_complete(ovl: *mut OVERLAPPED, status: u32, transferred: usize) {
    if ovl.is_null() {
        return;
    }
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*ovl).internal), status as usize);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*ovl).internal_high), transferred);
    let ev = std::ptr::read_unaligned(std::ptr::addr_of!((*ovl).h_event));
    let raw_ev = (ev as usize & !1usize) as HANDLE;
    if !raw_ev.is_null() {
        SetEvent(raw_ev);
    }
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
        st.queues.remove(&key)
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
        },
    );
    std::ptr::write_unaligned(p_url_group_id, gid);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn HttpCloseUrlGroup(url_group_id: ULONGLONG) -> DWORD {
    let (queue_arc, urls) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(grp) = st.groups.remove(&url_group_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        if let Some(sess) = st.sessions.get_mut(&grp.session_id) {
            sess.groups.retain(|&g| g != url_group_id);
        }
        let q = grp.queue.and_then(|h| st.queues.get(&h).cloned());
        (q, grp.urls)
    };
    if let Some(q) = queue_arc {
        for (url, _) in urls {
            let _ = q.remove_prefix(&url);
        }
    }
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
    let Some(parsed) = parse_url_prefix(&url, url_context) else {
        return ERROR_INVALID_PARAMETER;
    };
    let queue_opt = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(grp) = st.groups.get_mut(&url_group_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        if grp.urls.iter().any(|(u, _)| u.eq_ignore_ascii_case(&url)) {
            return ERROR_ALREADY_EXISTS;
        }
        grp.urls.push((url.clone(), url_context));
        grp.queue.and_then(|h| st.queues.get(&h).cloned())
    };
    if let Some(q) = queue_opt {
        let rc = q.add_prefix(parsed);
        if rc != ERROR_SUCCESS {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(grp) = st.groups.get_mut(&url_group_id) {
                grp.urls.retain(|(u, _)| !u.eq_ignore_ascii_case(&url));
            }
            return rc;
        }
    }
    ERROR_SUCCESS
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

    let (queue_opt, removed_urls) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(grp) = st.groups.get_mut(&url_group_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        let removed: Vec<String> = if remove_all {
            grp.urls.drain(..).map(|(u, _)| u).collect()
        } else if let Some(ref target) = url {
            let before = grp.urls.len();
            grp.urls.retain(|(u, _)| !u.eq_ignore_ascii_case(target));
            if grp.urls.len() == before {
                return ERROR_FILE_NOT_FOUND;
            }
            vec![target.clone()]
        } else {
            Vec::new()
        };
        let q = grp.queue.and_then(|h| st.queues.get(&h).cloned());
        (q, removed)
    };
    if let Some(q) = queue_opt {
        for u in removed_urls {
            let _ = q.remove_prefix(&u);
        }
    }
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
        let (queue_arc, urls) = {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            let q = if (info.flags & 1) != 0 && !info.request_queue_handle.is_null() {
                match st.queues.get(&(info.request_queue_handle as usize)).cloned() {
                    Some(q) => Some((info.request_queue_handle, q)),
                    None => return ERROR_INVALID_HANDLE,
                }
            } else {
                None
            };
            let Some(grp) = st.groups.get_mut(&url_group_id) else {
                return ERROR_INVALID_PARAMETER;
            };
            grp.queue = q.as_ref().map(|(h, _)| *h as usize);
            (q.map(|(_, arc)| arc), grp.urls.clone())
        };
        if let Some(q) = queue_arc {
            for (u, ctx) in urls {
                if let Some(p) = parse_url_prefix(&u, ctx) {
                    let rc = q.add_prefix(p);
                    if rc != ERROR_SUCCESS && rc != ERROR_ALREADY_EXISTS {
                        return rc;
                    }
                }
            }
        }
        return ERROR_SUCCESS;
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
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let url = read_wide_z(p_fully_qualified_url, DEFAULT_MAX_STR_LEN);
    let Some(parsed) = parse_url_prefix(&url, 0) else {
        return ERROR_INVALID_PARAMETER;
    };
    q.add_prefix(parsed)
}

pub unsafe extern "win64" fn HttpRemoveUrl(
    req_queue_handle: HANDLE,
    p_fully_qualified_url: LPCWSTR,
) -> DWORD {
    if p_fully_qualified_url.is_null() {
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
    let url = read_wide_z(p_fully_qualified_url, DEFAULT_MAX_STR_LEN);
    q.remove_prefix(&url)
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
        let mut map = q.pending_by_id.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = map.remove(&request_id) else {
            return ERROR_CONNECTION_INVALID;
        };
        r
    } else {
        let mut guard = q.pending_new.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = guard.pop_front() {
                break r;
            }
            if q.shutdown.load(Ordering::Acquire) {
                return ERROR_OPERATION_ABORTED;
            }
            guard = q.cond.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    };

    match pack_request_into_buffer(&mut req, flags, p_request_buffer, request_buffer_length as usize) {
        Ok(written) => {
            if !p_bytes_received.is_null() {
                std::ptr::write_unaligned(p_bytes_received, written as DWORD);
            }
            // Move stream into active_responses and keep body in pending_by_id if unread.
            if let Some(stream) = req.stream.take() {
                q.active_responses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        req.request_id,
                        ActiveResponse {
                            stream,
                            disconnect_after: false,
                        },
                    );
            }
            if req.body_offset < req.body.len() {
                q.pending_by_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(req.request_id, req);
            }
            if !p_overlapped.is_null() {
                signal_overlapped_complete(p_overlapped, 0, written);
            }
            ERROR_SUCCESS
        }
        Err(needed) => {
            if !p_bytes_received.is_null() {
                std::ptr::write_unaligned(p_bytes_received, needed as DWORD);
            }
            if !p_request_buffer.is_null() && (request_buffer_length as usize) >= 24 {
                // Write RequestId so caller can retry HttpReceiveHttpRequest(id) with a larger buffer.
                std::ptr::write_unaligned(p_request_buffer.add(16) as *mut u64, req.request_id);
            }
            q.pending_by_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req.request_id, req);
            ERROR_MORE_DATA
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
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let mut map = q.pending_by_id.lock().unwrap_or_else(|e| e.into_inner());
    let Some(req) = map.get_mut(&request_id) else {
        if !p_bytes_received.is_null() {
            std::ptr::write_unaligned(p_bytes_received, 0);
        }
        return ERROR_HANDLE_EOF;
    };
    let rem = req.body.len().saturating_sub(req.body_offset);
    if rem == 0 {
        map.remove(&request_id);
        if !p_bytes_received.is_null() {
            std::ptr::write_unaligned(p_bytes_received, 0);
        }
        return ERROR_HANDLE_EOF;
    }
    let take = rem.min(buffer_length as usize);
    std::ptr::copy_nonoverlapping(req.body.as_ptr().add(req.body_offset), p_buffer, take);
    req.body_offset += take;
    if req.body_offset >= req.body.len() {
        map.remove(&request_id);
    }
    if !p_bytes_received.is_null() {
        std::ptr::write_unaligned(p_bytes_received, take as DWORD);
    }
    if !p_overlapped.is_null() {
        signal_overlapped_complete(p_overlapped, 0, take);
    }
    ERROR_SUCCESS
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
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };

    // Read only the 552-byte V1 prefix so V1 callers are never over-read by 16 bytes.
    let resp = std::ptr::read_unaligned(p_http_response);
    let body = match collect_data_chunks(&q, resp.entity_chunk_count, resp.p_entity_chunks) {
        Ok(b) => b,
        Err(e) => return e,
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

    // Take ownership of the stream and drop `active_responses` mutex BEFORE blocking socket I/O.
    let mut conn = {
        let mut active = q.active_responses.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = active.remove(&request_id) else {
            return ERROR_CONNECTION_INVALID;
        };
        c
    };
    if conn.stream.write_all(&wire).is_err() {
        return ERROR_CONNECTION_INVALID;
    }
    let _ = conn.stream.flush();
    conn.disconnect_after = (flags & HTTP_SEND_RESPONSE_FLAG_DISCONNECT) != 0;
    if more_data {
        q.active_responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id, conn);
    }
    if !p_bytes_sent.is_null() {
        std::ptr::write_unaligned(p_bytes_sent, wire.len() as DWORD);
    }
    if !p_overlapped.is_null() {
        signal_overlapped_complete(p_overlapped, 0, wire.len());
    }
    ERROR_SUCCESS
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
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let body = match collect_data_chunks(&q, entity_chunk_count, p_entity_chunks) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let mut conn = {
        let mut active = q.active_responses.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = active.remove(&request_id) else {
            return ERROR_CONNECTION_INVALID;
        };
        c
    };
    if !body.is_empty() && conn.stream.write_all(&body).is_err() {
        return ERROR_CONNECTION_INVALID;
    }
    let _ = conn.stream.flush();
    if (flags & HTTP_SEND_RESPONSE_FLAG_MORE_DATA) != 0 {
        q.active_responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id, conn);
    }
    if !p_bytes_sent.is_null() {
        std::ptr::write_unaligned(p_bytes_sent, body.len() as DWORD);
    }
    if !p_overlapped.is_null() {
        signal_overlapped_complete(p_overlapped, 0, body.len());
    }
    ERROR_SUCCESS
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
    let q = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queues
        .get(&(req_queue_handle as usize))
        .cloned();
    let Some(q) = q else {
        return ERROR_INVALID_HANDLE;
    };
    let r1 = q
        .pending_by_id
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&request_id)
        .is_some();
    let r2 = q
        .active_responses
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&request_id)
        .is_some();
    if r1 || r2 {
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
                total_bytes_received: 32,
                local_addr: None,
                remote_addr: None,
                stream: None,
            };
            let mut packed = vec![0u8; 4096];
            let written = pack_request_into_buffer(&mut root_req, 0, packed.as_mut_ptr(), packed.len()).unwrap();
            assert!(written >= std::mem::size_of::<HttpRequestV2>());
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
}
