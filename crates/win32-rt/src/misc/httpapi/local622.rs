//! Restricted in-process HTTP request delivery through live guest `httpapi.dll`
//! queues (`HttpAddUrl` / `HttpAddUrlToUrlGroup`, `HttpReceiveHttpRequest`,
//! `HttpReceiveRequestEntityBody`, `HttpSendHttpResponse`).
//!
//! Strictly in-process: performs zero host socket connections, zero DNS lookups,
//! zero redirects, zero authentication challenges, and zero fabricated replies.
//! Requests are routed only to an unambiguous, live, non-shutdown guest queue
//! with an exact `http://127.0.0.1:<high-port>/<clean-prefix>/` registration.
//!
//! Lock hierarchy (shared with parent `httpapi.rs`):
//!   1. `state()`
//!   2. `queue.prefixes` -> `queue.listeners`
//!   3. `queue.pending_new` -> `queue.pending_by_id` -> `queue.active_responses`
//!   4. `queue.fragments`
//!   5. `LocalReplySlot::state` (strict leaf lock; never acquires any other lock)
//!
//! Never hold two queues' locks simultaneously. Receive commits may publish
//! pre-watched outputs under the queue locks (WATCHES -> VM, no callbacks).
//! Guest reads, event signaling and listener joins run outside these locks.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::types::err::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER,
    ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_ENOUGH_QUOTA, ERROR_NOT_SUPPORTED,
    ERROR_TIMEOUT,
};
use crate::types::DWORD;

use super::{
    state, HttpDataChunk, HttpResponseV1, HttpUnknownHeader, HttpVersion, ParsedUrlPrefix,
    PendingHttpRequest, RequestQueueInner, RequestTransport, ERROR_CONNECTION_INVALID,
    ERROR_OPERATION_ABORTED, HTTP_DATA_CHUNK_FROM_MEMORY, HTTP_HEADER_CONTENT_LENGTH,
    HTTP_HEADER_REQUEST_MAX, HTTP_SEND_RESPONSE_FLAG_DISCONNECT, NEXT_CONN_ID, NEXT_REQUEST_ID,
    RESPONSE_HEADER_NAMES,
};

const MIN_LOCAL_HIGH_PORT: u16 = 1024;
const MAX_LOCAL_URL_LEN: usize = 4096;
const MAX_LOCAL_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOCAL_CHUNKS: usize = 1024;
const MAX_LOCAL_UNKNOWN_HEADERS: usize = 128;
const DEFAULT_LOCAL_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_POLL_SLICE: Duration = Duration::from_millis(10);

// ---------------------------------------------------------------------------
// Checked unaligned guest memory helpers
// ---------------------------------------------------------------------------

pub(super) unsafe fn read_guest_struct<T: Copy>(src: *const T) -> Result<T, DWORD> {
    let len = std::mem::size_of::<T>();
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !guest_io_accessible(src as usize, len, false) {
        return Err(ERROR_NOACCESS);
    }
    let mut raw = std::mem::MaybeUninit::<T>::zeroed();
    let dst = std::slice::from_raw_parts_mut(raw.as_mut_ptr().cast::<u8>(), len);
    read_guest_io_bytes(src.cast::<u8>(), dst).map_err(|_| ERROR_NOACCESS)?;
    Ok(std::ptr::read_unaligned(raw.as_ptr()))
}

pub(super) unsafe fn read_guest_bytes(src: *const u8, len: usize) -> Result<Vec<u8>, DWORD> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !guest_io_accessible(src as usize, len, false) {
        return Err(ERROR_NOACCESS);
    }
    let mut out = vec![0u8; len];
    read_guest_io_bytes(src, &mut out).map_err(|_| ERROR_NOACCESS)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// In-process reply rendezvous (strict leaf lock)
// ---------------------------------------------------------------------------

struct LocalReplyState {
    result: Option<Result<(u16, Vec<u8>), DWORD>>,
    closed: bool,
}

struct LocalReplySlot {
    state: Mutex<LocalReplyState>,
    cond: Condvar,
}

impl LocalReplySlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LocalReplyState {
                result: None,
                closed: false,
            }),
            cond: Condvar::new(),
        })
    }

    fn is_closed(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed || st.result.is_some()
    }

    fn close_client(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        self.cond.notify_all();
    }
}

pub(super) struct LocalReplySender {
    slot: Arc<LocalReplySlot>,
    completed: bool,
}

impl LocalReplySender {
    fn new(slot: Arc<LocalReplySlot>) -> Self {
        Self {
            slot,
            completed: false,
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.slot.is_closed()
    }

    pub(super) fn complete(mut self, res: Result<(u16, Vec<u8>), DWORD>) -> bool {
        let delivered = {
            let mut st = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed || st.result.is_some() {
                false
            } else {
                st.result = Some(res);
                self.slot.cond.notify_all();
                true
            }
        };
        self.completed = true;
        delivered
    }

    pub(super) fn abort_with(mut self, err: DWORD) {
        {
            let mut st = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.closed && st.result.is_none() {
                st.result = Some(Err(err));
                self.slot.cond.notify_all();
            }
        }
        self.completed = true;
    }
}

impl Drop for LocalReplySender {
    fn drop(&mut self) {
        if !self.completed {
            let mut st = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.closed && st.result.is_none() {
                st.result = Some(Err(ERROR_OPERATION_ABORTED));
                self.slot.cond.notify_all();
            }
            self.completed = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Strict URL & prefix validation
// ---------------------------------------------------------------------------

struct ParsedLocalUrl {
    port: u16,
    host: String,
    abs_path: String,
    query_string: String,
    raw_url: String,
    full_url: String,
}

fn is_clean_path_byte(b: u8) -> bool {
    matches!(
        b,
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/'
    )
}

fn is_clean_query_byte(b: u8) -> bool {
    matches!(
        b,
        b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'='
            | b'&'
            | b'+'
            | b','
    )
}

fn is_clean_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains("//") {
        return false;
    }
    if !path.bytes().all(is_clean_path_byte) {
        return false;
    }
    !path.split('/').any(|seg| seg == "." || seg == "..")
}

fn parse_high_port_literal(port_str: &str) -> Option<u16> {
    if port_str.len() < 4 || port_str.len() > 5 {
        return None;
    }
    if port_str.starts_with('0') || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    (port >= MIN_LOCAL_HIGH_PORT).then_some(port)
}

fn parse_local_url(url: &str) -> Result<ParsedLocalUrl, DWORD> {
    if url.is_empty() || url.len() > MAX_LOCAL_URL_LEN {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !url.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if url
        .bytes()
        .any(|b| matches!(b, b'%' | b'#' | b'\\' | b'@' | b';'))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let Some(slash_idx) = rest.find('/') else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let authority = &rest[..slash_idx];
    let raw_url = &rest[slash_idx..];

    let Some(port_str) = authority.strip_prefix("127.0.0.1:") else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let Some(port) = parse_high_port_literal(port_str) else {
        return Err(ERROR_INVALID_PARAMETER);
    };

    let (abs_path, query_string) = match raw_url.split_once('?') {
        Some((p, q)) => {
            if q.is_empty()
                || q.contains('?')
                || q.contains("..")
                || !q.bytes().all(is_clean_query_byte)
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            (p, &raw_url[p.len()..])
        }
        None => (raw_url, ""),
    };

    if !is_clean_path(abs_path) {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let host = format!("127.0.0.1:{port}");
    let full_url = format!("http://{host}{raw_url}");
    if full_url.len().saturating_mul(2) > u16::MAX as usize {
        return Err(ERROR_INVALID_PARAMETER);
    }

    Ok(ParsedLocalUrl {
        port,
        host,
        abs_path: abs_path.to_string(),
        query_string: query_string.to_string(),
        raw_url: raw_url.to_string(),
        full_url,
    })
}

fn ascii_starts_with_ignore_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len()
        && haystack.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn exact_local_prefix_path(raw_url: &str, expected_port: u16) -> Option<&str> {
    if raw_url.len() > MAX_LOCAL_URL_LEN
        || !raw_url.bytes().all(|b| (0x21..=0x7E).contains(&b))
        || raw_url
            .bytes()
            .any(|b| matches!(b, b'%' | b'#' | b'\\' | b'@' | b';' | b'?'))
    {
        return None;
    }
    let (scheme, rest) = raw_url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let slash_idx = rest.find('/')?;
    let authority = &rest[..slash_idx];
    let path = &rest[slash_idx..];
    let port_str = authority.strip_prefix("127.0.0.1:")?;
    let port = parse_high_port_literal(port_str)?;
    if port != expected_port || !path.ends_with('/') || !is_clean_path(path) {
        return None;
    }
    Some(path)
}

fn is_loopback_or_wildcard_alias(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "+"
        || host == "*"
        || host == "0.0.0.0"
}

fn scan_queue_prefixes(
    prefs: &[ParsedUrlPrefix],
    target_port: u16,
    target_abs_path: &str,
) -> (Vec<(String, u64, usize)>, bool) {
    let mut matches = Vec::new();
    let mut ambiguous_alias = false;
    for p in prefs {
        if p.scheme != "http" || p.port != target_port {
            continue;
        }
        if let Some(clean_path) = exact_local_prefix_path(&p.raw_url, target_port) {
            if ascii_starts_with_ignore_case(target_abs_path, clean_path) {
                matches.push((p.raw_url.clone(), p.context, clean_path.len()));
            }
        } else if is_loopback_or_wildcard_alias(&p.host)
            && ascii_starts_with_ignore_case(target_abs_path, &p.path)
        {
            ambiguous_alias = true;
        }
    }
    (matches, ambiguous_alias)
}

fn resolve_and_enqueue(
    target_port: u16,
    mut req: PendingHttpRequest,
    cancel: &AtomicBool,
) -> Result<Arc<RequestQueueInner>, (DWORD, PendingHttpRequest)> {
    // Strict lock order: state() -> queue.prefixes -> queue.pending_new.
    // Holding `state()` across queue lookup and the target queue's exact-prefix recheck
    // through enqueue serializes against URL group mutations, direct prefix registrations,
    // and queue close; holding `best_queue.prefixes` through `best_queue.pending_new`
    // serializes against `HttpShutdownRequestQueue` (`stop_all`).
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if cancel.load(Ordering::Acquire) {
        return Err((ERROR_OPERATION_ABORTED, req));
    }

    struct Candidate {
        queue_key: usize,
        raw_url: String,
        context: u64,
        path_len: usize,
    }

    let mut matches: Vec<Candidate> = Vec::new();
    let mut ambiguous_alias = false;

    for (&queue_key, queue) in st.queues.iter() {
        if queue.shutdown.load(Ordering::Acquire) {
            continue;
        }
        let prefs = queue.prefixes.lock().unwrap_or_else(|e| e.into_inner());
        if queue.shutdown.load(Ordering::Acquire) {
            continue;
        }
        let (q_matches, q_ambig) = scan_queue_prefixes(&prefs, target_port, &req.abs_path);
        if q_ambig {
            ambiguous_alias = true;
        }
        for (raw_url, context, path_len) in q_matches {
            matches.push(Candidate {
                queue_key,
                raw_url,
                context,
                path_len,
            });
        }
    }

    if matches.is_empty() {
        return Err((ERROR_FILE_NOT_FOUND, req));
    }
    if ambiguous_alias {
        return Err((ERROR_ALREADY_EXISTS, req));
    }

    let first_queue_key = matches[0].queue_key;
    if matches.iter().any(|m| m.queue_key != first_queue_key) {
        return Err((ERROR_ALREADY_EXISTS, req));
    }

    let max_len = matches.iter().map(|m| m.path_len).max().unwrap_or(0);
    let mut best_iter = matches.into_iter().filter(|m| m.path_len == max_len);
    let Some(best) = best_iter.next() else {
        return Err((ERROR_FILE_NOT_FOUND, req));
    };
    if best_iter.next().is_some() {
        return Err((ERROR_ALREADY_EXISTS, req));
    }

    let Some(best_queue) = st.queues.get(&best.queue_key).cloned() else {
        return Err((ERROR_FILE_NOT_FOUND, req));
    };

    // Recheck exact prefix and shutdown under `best_queue.prefixes` through `pending_new`
    // enqueue so concurrent shutdown or prefix removal cannot slip in.
    let prefs = best_queue.prefixes.lock().unwrap_or_else(|e| e.into_inner());
    if best_queue.shutdown.load(Ordering::Acquire) {
        return Err((ERROR_FILE_NOT_FOUND, req));
    }
    let (recheck_matches, recheck_ambig) = scan_queue_prefixes(&prefs, target_port, &req.abs_path);
    if recheck_ambig {
        return Err((ERROR_ALREADY_EXISTS, req));
    }
    let recheck_max = recheck_matches.iter().map(|(_, _, l)| *l).max().unwrap_or(0);
    let mut recheck_best = recheck_matches.into_iter().filter(|(_, _, l)| *l == recheck_max);
    let Some((recheck_raw, recheck_ctx, _)) = recheck_best.next() else {
        return Err((ERROR_FILE_NOT_FOUND, req));
    };
    if recheck_best.next().is_some() {
        return Err((ERROR_ALREADY_EXISTS, req));
    }
    if recheck_raw != best.raw_url || recheck_ctx != best.context {
        return Err((ERROR_FILE_NOT_FOUND, req));
    }

    let mut pending = best_queue
        .pending_new
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let limit = best_queue.queue_len_limit.load(Ordering::Acquire).max(1) as usize;
    if best_queue.shutdown.load(Ordering::Acquire) {
        return Err((ERROR_OPERATION_ABORTED, req));
    }
    if cancel.load(Ordering::Acquire) {
        return Err((ERROR_OPERATION_ABORTED, req));
    }
    if pending.len() >= limit {
        return Err((ERROR_NOT_ENOUGH_QUOTA, req));
    }
    req.url_context = recheck_ctx;
    pending.push_back(req);
    best_queue.cond.notify_one();
    drop(pending);
    drop(prefs);
    drop(st);
    Ok(best_queue)
}

// ---------------------------------------------------------------------------
// Queue cleanup & in-process request entry point
// ---------------------------------------------------------------------------

fn cleanup_queue_request(queue: &RequestQueueInner, request_id: u64) {
    let _ = queue.remove_request_everywhere(request_id, None);
}

struct LocalRequestCleanup<'a> {
    queue: &'a Arc<RequestQueueInner>,
    request_id: u64,
    slot: &'a Arc<LocalReplySlot>,
}

impl Drop for LocalRequestCleanup<'_> {
    fn drop(&mut self) {
        self.slot.close_client();
        cleanup_queue_request(self.queue, self.request_id);
    }
}

/// Deliver a single restricted in-process HTTP/1.1 request to a live guest
/// `httpapi.dll` request queue matching an exact `http://127.0.0.1:<high-port>/`
/// prefix, returning `(status_code, body)` or a Win32 error code.
pub(crate) fn local_request(
    url: &str,
    post: Option<&[u8]>,
    cancel: &AtomicBool,
) -> Result<(u16, Vec<u8>), u32> {
    local_request_with_timeout(url, post, cancel, DEFAULT_LOCAL_TIMEOUT)
}

fn local_request_with_timeout(
    url: &str,
    post: Option<&[u8]>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), u32> {
    if cancel.load(Ordering::Acquire) {
        return Err(ERROR_OPERATION_ABORTED);
    }

    let parsed = parse_local_url(url)?;
    let (verb_id, verb_str, body) = match post {
        Some(bytes) => {
            if bytes.len() > MAX_LOCAL_BODY_BYTES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            (6u32, "POST".to_string(), bytes.to_vec())
        }
        None => (4u32, "GET".to_string(), Vec::new()),
    };

    let mut known_headers: [Option<String>; HTTP_HEADER_REQUEST_MAX] =
        std::array::from_fn(|_| None);
    known_headers[1] = Some("close".to_string()); // Connection
    known_headers[28] = Some(parsed.host.clone()); // Host
    if post.is_some() {
        known_headers[HTTP_HEADER_CONTENT_LENGTH] = Some(body.len().to_string());
    }

    let header_bytes: usize = super::REQUEST_HEADER_NAMES.iter().zip(&known_headers)
        .filter_map(|(name, value)| Some(name.len() + b": \r\n".len() + value.as_ref()?.len()))
        .sum();
    let total_bytes_received = (verb_str.len() + parsed.raw_url.len()
        + b"  HTTP/1.1\r\n\r\n".len() + header_bytes + body.len()) as u64;

    let target_port = parsed.port;
    let request_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    let connection_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let slot = LocalReplySlot::new();
    let sender = LocalReplySender::new(Arc::clone(&slot));

    let req = PendingHttpRequest {
        request_id,
        connection_id,
        url_context: 0,
        version: HttpVersion { major: 1, minor: 1 },
        verb_id,
        verb_str,
        raw_url: parsed.raw_url,
        full_url: parsed.full_url,
        host: parsed.host,
        abs_path: parsed.abs_path,
        query_string: parsed.query_string,
        known_headers,
        unknown_headers: Vec::new(),
        body,
        body_offset: 0,
        headers_delivered: false,
        total_bytes_received,
        local_addr: Some(SocketAddr::from(([127, 0, 0, 1], target_port))),
        remote_addr: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
        transport: Some(RequestTransport::Local(sender)),
    };

    let queue = match resolve_and_enqueue(target_port, req, cancel) {
        Ok(q) => q,
        Err((err, mut req)) => {
            req.abort_local(err);
            return Err(err);
        }
    };

    let _cleanup = LocalRequestCleanup {
        queue: &queue,
        request_id,
        slot: &slot,
    };

    let deadline = Instant::now() + timeout;
    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(res) = st.result.take() {
            drop(st);
            return res;
        }
        if cancel.load(Ordering::Acquire) || queue.shutdown.load(Ordering::Acquire) {
            st.closed = true;
            drop(st);
            return Err(ERROR_OPERATION_ABORTED);
        }
        let now = Instant::now();
        if now >= deadline {
            st.closed = true;
            drop(st);
            return Err(ERROR_TIMEOUT);
        }
        let step = (deadline - now).min(WAIT_POLL_SLICE);
        let (guard, _) = slot
            .cond
            .wait_timeout(st, step)
            .unwrap_or_else(|e| e.into_inner());
        st = guard;
    }
}

// ---------------------------------------------------------------------------
// Guest response validation & delivery (HttpSendHttpResponse local path)
// ---------------------------------------------------------------------------

fn is_allowed_local_status(status: u16) -> bool {
    // A bare 302 is a terminal status. Location is still rejected below.
    matches!(status, 200 | 302) || ((400..=599).contains(&status) && !matches!(status, 401 | 407 | 426))
}

fn is_forbidden_unknown_header(name: &[u8]) -> Option<DWORD> {
    if name.eq_ignore_ascii_case(b"content-length") {
        return Some(ERROR_INVALID_DATA);
    }
    if name.eq_ignore_ascii_case(b"transfer-encoding")
        || name.eq_ignore_ascii_case(b"content-encoding")
        || name.eq_ignore_ascii_case(b"trailer")
        || name.eq_ignore_ascii_case(b"upgrade")
        || name.eq_ignore_ascii_case(b"content-range")
        || name.eq_ignore_ascii_case(b"location")
        || name.eq_ignore_ascii_case(b"www-authenticate")
        || name.eq_ignore_ascii_case(b"proxy-authenticate")
        || name.eq_ignore_ascii_case(b"te")
    {
        return Some(ERROR_NOT_SUPPORTED);
    }
    None
}

fn parse_content_length_value(raw: &[u8]) -> Result<usize, DWORD> {
    let mut s = raw;
    while let Some((&first, rest)) = s.split_first() {
        if first == b' ' || first == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if last == b' ' || last == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    if s.is_empty() || !s.iter().all(|b| b.is_ascii_digit()) {
        return Err(ERROR_INVALID_DATA);
    }
    if s.len() > 1 && s[0] == b'0' {
        return Err(ERROR_INVALID_DATA);
    }
    let text = std::str::from_utf8(s).map_err(|_| ERROR_INVALID_DATA)?;
    text.parse::<usize>().map_err(|_| ERROR_INVALID_DATA)
}

fn is_valid_header_token(name: &[u8]) -> bool {
    !name.is_empty()
        && name.iter().all(|&b| {
            matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
                    | b'0'..=b'9'
                    | b'A'..=b'Z'
                    | b'a'..=b'z'
            )
        })
}

fn has_header_ctl_or_nul(val: &[u8]) -> bool {
    val.iter().any(|&b| b == 0 || b == b'\r' || b == b'\n')
}

unsafe fn extract_local_response(
    flags: DWORD,
    resp: &HttpResponseV1,
) -> Result<(u16, Vec<u8>, DWORD), DWORD> {
    // Ordinary one-shot reply only: reject MORE_DATA, RAW_HEADER, OPAQUE, etc.
    if (flags & !HTTP_SEND_RESPONSE_FLAG_DISCONNECT) != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if resp.flags != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if !matches!((resp.version.major, resp.version.minor), (0, 0) | (1, 0) | (1, 1)) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if !is_allowed_local_status(resp.status_code) {
        return Err(ERROR_NOT_SUPPORTED);
    }

    if resp.reason_length > 0 {
        let reason = read_guest_bytes(resp.p_reason, resp.reason_length as usize)?;
        if has_header_ctl_or_nul(&reason) {
            return Err(ERROR_INVALID_DATA);
        }
    }

    if resp.headers.trailer_count != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }

    let mut declared_content_length: Option<usize> = None;
    let mut wire_len = b"HTTP/1.1 200 \r\n".len() + resp.reason_length as usize;

    for (idx, kh) in resp.headers.known_headers.iter().enumerate() {
        if kh.raw_value_length == 0 {
            continue;
        }
        let val = read_guest_bytes(kh.p_raw_value, kh.raw_value_length as usize)?;
        if has_header_ctl_or_nul(&val) {
            return Err(ERROR_INVALID_DATA);
        }
        match idx {
            // Trailer, Transfer-Encoding, Upgrade, Content-Encoding, Content-Range,
            // Location (redirect), Proxy-Authenticate / WWW-Authenticate (auth).
            5 | 6 | 7 | 13 | 17 | 23 | 24 | 29 => return Err(ERROR_NOT_SUPPORTED),
            HTTP_HEADER_CONTENT_LENGTH => {
                declared_content_length = Some(parse_content_length_value(&val)?);
            }
            _ => {}
        }
        wire_len = wire_len.saturating_add(RESPONSE_HEADER_NAMES[idx].len() + 4 + val.len());
    }

    let ucount = resp.headers.unknown_header_count as usize;
    if ucount > MAX_LOCAL_UNKNOWN_HEADERS {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if ucount > 0 {
        if resp.headers.p_unknown_headers.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let arr_bytes = ucount
            .checked_mul(std::mem::size_of::<HttpUnknownHeader>())
            .ok_or(ERROR_INVALID_PARAMETER)?;
        if !guest_io_accessible(resp.headers.p_unknown_headers as usize, arr_bytes, false) {
            return Err(ERROR_NOACCESS);
        }
        for i in 0..ucount {
            let uh = read_guest_struct(resp.headers.p_unknown_headers.add(i))?;
            if uh.name_length == 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let name = read_guest_bytes(uh.p_name, uh.name_length as usize)?;
            if !is_valid_header_token(&name) {
                return Err(ERROR_INVALID_DATA);
            }
            if let Some(err) = is_forbidden_unknown_header(&name) {
                return Err(err);
            }
            if uh.raw_value_length > 0 {
                let val = read_guest_bytes(uh.p_raw_value, uh.raw_value_length as usize)?;
                if has_header_ctl_or_nul(&val) {
                    return Err(ERROR_INVALID_DATA);
                }
            }
            wire_len = wire_len.saturating_add(name.len() + 4 + uh.raw_value_length as usize);
        }
    }

    // Bounded memory chunks only.
    let chunk_count = resp.entity_chunk_count as usize;
    if chunk_count > MAX_LOCAL_CHUNKS {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut body = Vec::new();
    if chunk_count > 0 {
        if resp.p_entity_chunks.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let arr_bytes = chunk_count
            .checked_mul(std::mem::size_of::<HttpDataChunk>())
            .ok_or(ERROR_INVALID_PARAMETER)?;
        if !guest_io_accessible(resp.p_entity_chunks as usize, arr_bytes, false) {
            return Err(ERROR_NOACCESS);
        }
        for i in 0..chunk_count {
            let ch = read_guest_struct(resp.p_entity_chunks.add(i))?;
            if ch.data_chunk_type != HTTP_DATA_CHUNK_FROM_MEMORY {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let len = (ch.field1 & 0xFFFF_FFFF) as usize;
            if len == 0 {
                continue;
            }
            let ptr = ch.field0 as *const u8;
            if ptr.is_null() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let start = body.len();
            let new_len = start
                .checked_add(len)
                .filter(|&n| n <= MAX_LOCAL_BODY_BYTES)
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            if !guest_io_accessible(ptr as usize, len, false) {
                return Err(ERROR_NOACCESS);
            }
            body.resize(new_len, 0);
            read_guest_io_bytes(ptr, &mut body[start..new_len]).map_err(|_| ERROR_NOACCESS)?;
        }
    }

    if let Some(cl) = declared_content_length {
        if cl != body.len() {
            return Err(ERROR_INVALID_DATA);
        }
    }

    wire_len = wire_len.saturating_add(2).saturating_add(body.len());
    Ok((resp.status_code, body, wire_len.min(DWORD::MAX as usize) as DWORD))
}

pub(super) unsafe fn deliver_local_response(
    sender: LocalReplySender,
    flags: DWORD,
    resp: &HttpResponseV1,
) -> Result<DWORD, DWORD> {
    match extract_local_response(flags, resp) {
        Ok((status, body, bytes_sent)) => {
            if sender.complete(Ok((status, body))) {
                Ok(bytes_sent)
            } else {
                Err(ERROR_CONNECTION_INVALID)
            }
        }
        Err(err) => {
            sender.abort_with(err);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::HANDLE;
    use std::net::TcpListener;

    use super::super::{
        HttpAddUrl, HttpAddUrlToUrlGroup, HttpApiVersion, HttpBindingInfo, HttpCancelHttpRequest,
        HttpCloseRequestQueue, HttpCloseServerSession, HttpCloseUrlGroup, HttpCreateHttpHandle,
        HttpCreateRequestQueue, HttpCreateServerSession, HttpCreateUrlGroup, HttpKnownHeader,
        HttpReceiveHttpRequest, HttpReceiveRequestEntityBody, HttpRemoveUrl, HttpRequestV1,
        HttpRequestV2, HttpSendHttpResponse, HttpSetUrlGroupProperty, HttpShutdownRequestQueue,
        PrefixOwner, ERROR_HANDLE_EOF, ERROR_MORE_DATA, ERROR_SUCCESS,
        HTTP_DATA_CHUNK_FROM_FRAGMENT_CACHE, HTTP_REQUEST_FLAG_MORE_ENTITY_BODY_EXISTS,
        HTTP_SEND_RESPONSE_FLAG_MORE_DATA, HTTP_SERVER_BINDING_PROPERTY,
    };

    fn reserve_high_port() -> u16 {
        let probe = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = probe.local_addr().unwrap().port();
        assert!(port >= MIN_LOCAL_HIGH_PORT);
        drop(probe);
        port
    }

    fn queue_is_empty(q_handle: HANDLE) -> bool {
        let q = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queues
            .get(&(q_handle as usize))
            .cloned()
            .expect("live queue");
        let p_new = q.pending_new.lock().unwrap_or_else(|e| e.into_inner()).len();
        let p_id = q
            .pending_by_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        let active = q
            .active_responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        p_new == 0 && p_id == 0 && active == 0
    }

    #[test]
    fn local_url_validation_rejects_ambiguous_and_unsafe_urls() {
        let ok1 = parse_local_url("http://127.0.0.1:49152/wer/template.xml").unwrap();
        assert_eq!(ok1.port, 49152);
        assert_eq!(ok1.abs_path, "/wer/template.xml");
        assert_eq!(ok1.query_string, "");

        let ok2 = parse_local_url("http://127.0.0.1:1024/wer/resp?id=42&fmt=xml").unwrap();
        assert_eq!(ok2.port, 1024);
        assert_eq!(ok2.abs_path, "/wer/resp");
        assert_eq!(ok2.query_string, "?id=42&fmt=xml");

        let ok3 = parse_local_url("HTTP://127.0.0.1:18080/").unwrap();
        assert_eq!(ok3.full_url, "http://127.0.0.1:18080/");

        let bad = [
            "",
            "https://127.0.0.1:49152/wer/a",
            "http://localhost:49152/wer/a",
            "http://127.0.0.2:49152/wer/a",
            "http://0.0.0.0:49152/wer/a",
            "http://[::1]:49152/wer/a",
            "http://127.1:49152/wer/a",
            "http://0177.0.0.1:49152/wer/a",
            "http://user@127.0.0.1:49152/wer/a",
            "http://u:p@127.0.0.1:49152/wer/a",
            "http://127.0.0.1/wer/a",
            "http://127.0.0.1:/wer/a",
            "http://127.0.0.1:0/wer/a",
            "http://127.0.0.1:80/wer/a",
            "http://127.0.0.1:443/wer/a",
            "http://127.0.0.1:1023/wer/a",
            "http://127.0.0.1:08080/wer/a",
            "http://127.0.0.1:+8080/wer/a",
            "http://127.0.0.1:65536/wer/a",
            "http://127.0.0.1:49152",
            "http://127.0.0.1:49152?a=1",
            "http://127.0.0.1:49152/wer/../secret",
            "http://127.0.0.1:49152/wer/./a",
            "http://127.0.0.1:49152/wer//a",
            "http://127.0.0.1:49152//wer/a",
            "http://127.0.0.1:49152/wer/%2e%2e/a",
            "http://127.0.0.1:49152/wer/a%20b",
            "http://127.0.0.1:49152/wer\\a",
            "http://127.0.0.1:49152/wer/a#frag",
            "http://127.0.0.1:49152/wer/a;p=1",
            "http://127.0.0.1:49152/wer/a b",
            "http://127.0.0.1:49152/wer/a\r\n",
            "http://127.0.0.1:49152/wer/\u{00e9}",
            "http://127.0.0.1:49152/wer/a?",
            "http://127.0.0.1:49152/wer/a?x=1?2",
            "http://127.0.0.1:49152/wer/a?x=%2f",
            "http://127.0.0.1:49152/wer/a?x=..",
        ];
        for url in bad {
            assert_eq!(
                parse_local_url(url).err(),
                Some(ERROR_INVALID_PARAMETER),
                "expected rejection for URL: {url:?}"
            );
        }
    }

    #[test]
    fn local_request_roundtrip_get_post_statuses_retry_and_unaligned_buffers() {
        let port = reserve_high_port();
        let prefix = format!("http://127.0.0.1:{port}/wer/");
        let prefix_w = to_wide_z(&prefix);

        unsafe {
            let mut q: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateHttpHandle(&mut q, 0), ERROR_SUCCESS);
            assert_eq!(
                HttpAddUrl(q, prefix_w.as_ptr(), std::ptr::null_mut()),
                ERROR_SUCCESS
            );

            let q_raw = q as usize;
            let server = std::thread::spawn(move || {
                let q = q_raw as HANDLE;

                // 1) GET + 200 OK with two memory chunks, valid Content-Length, and unaligned buffers.
                let mut req_backing = vec![0u8; 8192 + 3];
                let req_unaligned = req_backing.as_mut_ptr().add(1);
                let mut recvd = 0u32;
                assert_eq!(
                    HttpReceiveHttpRequest(
                        q,
                        0,
                        0,
                        req_unaligned,
                        8192,
                        &mut recvd,
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                let req = std::ptr::read_unaligned(req_unaligned as *const HttpRequestV2);
                assert_eq!(req.s.verb, 4); // GET
                let part1 = b"<wer>";
                let part2 = b"ok</wer>";
                let mut chunks_raw = vec![0u8; std::mem::size_of::<HttpDataChunk>() * 2 + 3];
                let chunks_ptr = chunks_raw.as_mut_ptr().add(1) as *mut HttpDataChunk;
                std::ptr::write_unaligned(
                    chunks_ptr,
                    HttpDataChunk {
                        data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                        _pad: 0,
                        field0: part1.as_ptr() as u64,
                        field1: part1.len() as u64,
                        field2: 0,
                    },
                );
                std::ptr::write_unaligned(
                    chunks_ptr.add(1),
                    HttpDataChunk {
                        data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                        _pad: 0,
                        field0: part2.as_ptr() as u64,
                        field1: part2.len() as u64,
                        field2: 0,
                    },
                );
                let cl_val = b"13";
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                resp.headers.known_headers[HTTP_HEADER_CONTENT_LENGTH] = HttpKnownHeader {
                    raw_value_length: cl_val.len() as u16,
                    p_raw_value: cl_val.as_ptr(),
                };
                resp.entity_chunk_count = 2;
                resp.p_entity_chunks = chunks_ptr;
                let mut resp_backing = vec![0u8; std::mem::size_of::<HttpResponseV1>() + 3];
                let resp_unaligned = resp_backing.as_mut_ptr().add(1) as *mut HttpResponseV1;
                std::ptr::write_unaligned(resp_unaligned, resp);
                let mut sent = 0u32;
                assert_eq!(
                    HttpSendHttpResponse(
                        q,
                        req.s.request_id,
                        HTTP_SEND_RESPONSE_FLAG_DISCONNECT,
                        resp_unaligned as *const HttpResponseV1,
                        std::ptr::null_mut(),
                        &mut sent,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(sent as usize, b"HTTP/1.1 200 \r\nContent-Length: 13\r\n\r\n<wer>ok</wer>".len());

                // 2) ERROR_MORE_DATA retry by RequestId -> 404 Not Found.
                let mut small_buf = vec![0u8; std::mem::size_of::<HttpRequestV1>()];
                let mut needed = 0u32;
                assert_eq!(
                    HttpReceiveHttpRequest(
                        q,
                        0,
                        0,
                        small_buf.as_mut_ptr(),
                        small_buf.len() as DWORD,
                        &mut needed,
                        std::ptr::null_mut(),
                    ),
                    ERROR_MORE_DATA
                );
                let retry_id = std::ptr::read_unaligned(small_buf.as_ptr().add(16) as *const u64);
                assert_ne!(retry_id, 0);
                let mut big_buf = vec![0u8; needed as usize];
                assert_eq!(
                    HttpReceiveHttpRequest(
                        q,
                        retry_id,
                        0,
                        big_buf.as_mut_ptr(),
                        big_buf.len() as DWORD,
                        &mut recvd,
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                let req2 = std::ptr::read_unaligned(big_buf.as_ptr() as *const HttpRequestV2);
                assert_eq!(req2.s.request_id, retry_id);
                let mut resp404: HttpResponseV1 = std::mem::zeroed();
                resp404.status_code = 404;
                assert_eq!(
                    HttpSendHttpResponse(
                        q,
                        retry_id,
                        0,
                        &resp404,
                        std::ptr::null_mut(),
                        &mut sent,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );

                // 3) POST read via HttpReceiveRequestEntityBody -> 500 Internal Server Error.
                let mut post_buf = vec![0u8; 8192];
                assert_eq!(
                    HttpReceiveHttpRequest(
                        q,
                        0,
                        0,
                        post_buf.as_mut_ptr(),
                        post_buf.len() as DWORD,
                        &mut recvd,
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                let req3 = std::ptr::read_unaligned(post_buf.as_ptr() as *const HttpRequestV2);
                assert_eq!(req3.s.verb, 6); // POST
                let post = format!(
                    "POST /wer/submit HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 11\r\n\r\npayload-123"
                );
                assert_eq!(req3.s.bytes_received, post.len() as u64);
                assert_ne!(req3.s.flags & HTTP_REQUEST_FLAG_MORE_ENTITY_BODY_EXISTS, 0);
                let mut body_out = Vec::new();
                let mut chunk_buf = [0u8; 4];
                loop {
                    let mut got = 0u32;
                    let rc = HttpReceiveRequestEntityBody(
                        q,
                        req3.s.request_id,
                        0,
                        chunk_buf.as_mut_ptr(),
                        chunk_buf.len() as DWORD,
                        &mut got,
                        std::ptr::null_mut(),
                    );
                    if rc == ERROR_HANDLE_EOF {
                        break;
                    }
                    assert_eq!(rc, ERROR_SUCCESS);
                    body_out.extend_from_slice(&chunk_buf[..got as usize]);
                }
                assert_eq!(body_out, b"payload-123");

                let err_body = b"boom";
                let mut ch500 = HttpDataChunk {
                    data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                    _pad: 0,
                    field0: err_body.as_ptr() as u64,
                    field1: err_body.len() as u64,
                    field2: 0,
                };
                let mut resp500: HttpResponseV1 = std::mem::zeroed();
                resp500.status_code = 500;
                resp500.entity_chunk_count = 1;
                resp500.p_entity_chunks = &mut ch500;
                assert_eq!(
                    HttpSendHttpResponse(
                        q,
                        req3.s.request_id,
                        0,
                        &resp500,
                        std::ptr::null_mut(),
                        &mut sent,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
            });

            let cancel = AtomicBool::new(false);
            let r1 = local_request(
                &format!("http://127.0.0.1:{port}/wer/template.xml?v=1"),
                None,
                &cancel,
            )
            .expect("200 reply");
            assert_eq!(r1, (200, b"<wer>ok</wer>".to_vec()));

            let r2 = local_request(
                &format!("http://127.0.0.1:{port}/wer/missing"),
                None,
                &cancel,
            )
            .expect("404 reply");
            assert_eq!(r2, (404, Vec::new()));

            let r3 = local_request(
                &format!("http://127.0.0.1:{port}/wer/submit"),
                Some(b"payload-123"),
                &cancel,
            )
            .expect("500 reply");
            assert_eq!(r3, (500, b"boom".to_vec()));

            server.join().unwrap();
            assert!(queue_is_empty(q));

            assert_eq!(HttpRemoveUrl(q, prefix_w.as_ptr()), ERROR_SUCCESS);
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/wer/after"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(HttpCloseRequestQueue(q), ERROR_SUCCESS);
        }
    }

    #[test]
    fn local_request_requires_no_host_socket_and_rejects_forbidden_replies() {
        // Use a dedicated unserved port with no TcpListener bound at all to prove
        // local_request performs zero host socket connections.
        let port = 59622u16;
        unsafe {
            let mut q: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateHttpHandle(&mut q, 0), ERROR_SUCCESS);
            {
                let arc = state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .queues
                    .get(&(q as usize))
                    .cloned()
                    .unwrap();
                arc.prefixes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ParsedUrlPrefix {
                        raw_url: format!("http://127.0.0.1:{port}/nosock/"),
                        scheme: "http".to_string(),
                        host: "127.0.0.1".to_string(),
                        port,
                        path: "/nosock/".to_string(),
                        context: 0x55,
                        owner: PrefixOwner::Direct,
                    });
            }

            let run_reply_case = |make_reply: fn() -> (DWORD, HttpResponseV1, Vec<u8>)| -> (DWORD, Result<(u16, Vec<u8>), u32>) {
                let q_raw = q as usize;
                let srv = std::thread::spawn(move || {
                    let q = q_raw as HANDLE;
                    let mut buf = vec![0u8; 4096];
                    let mut recvd = 0u32;
                    assert_eq!(
                        HttpReceiveHttpRequest(
                            q,
                            0,
                            0,
                            buf.as_mut_ptr(),
                            buf.len() as DWORD,
                            &mut recvd,
                            std::ptr::null_mut(),
                        ),
                        ERROR_SUCCESS
                    );
                    let req = std::ptr::read_unaligned(buf.as_ptr() as *const HttpRequestV2);
                    assert_eq!(req.s.url_context, 0x55);
                    let (flags, resp, _keep_alive) = make_reply();
                    HttpSendHttpResponse(
                        q,
                        req.s.request_id,
                        flags,
                        &resp,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                });
                let cancel = AtomicBool::new(false);
                let client_res = local_request(
                    &format!("http://127.0.0.1:{port}/nosock/item"),
                    None,
                    &cancel,
                );
                let send_rc = srv.join().unwrap();
                assert!(queue_is_empty(q));
                (send_rc, client_res)
            };

            // Positive no-socket 200 OK.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                (0, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_SUCCESS);
            assert_eq!(res, Ok((200, Vec::new())));

            // Pass through a bare status without following a redirect.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 302;
                (0, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_SUCCESS);
            assert_eq!(res, Ok((302, Vec::new())));

            // Auth 401 rejected.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 401;
                (0, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_NOT_SUPPORTED);
            assert_eq!(res, Err(ERROR_NOT_SUPPORTED));

            // Transfer-Encoding: chunked rejected.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                let v = b"chunked";
                resp.headers.known_headers[6] = HttpKnownHeader {
                    raw_value_length: v.len() as u16,
                    p_raw_value: v.as_ptr(),
                };
                (0, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_NOT_SUPPORTED);
            assert_eq!(res, Err(ERROR_NOT_SUPPORTED));

            // Content-Encoding: gzip rejected.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                let v = b"gzip";
                resp.headers.known_headers[13] = HttpKnownHeader {
                    raw_value_length: v.len() as u16,
                    p_raw_value: v.as_ptr(),
                };
                (0, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_NOT_SUPPORTED);
            assert_eq!(res, Err(ERROR_NOT_SUPPORTED));

            // Content-Length mismatch rejected.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                let v = b"10";
                resp.headers.known_headers[HTTP_HEADER_CONTENT_LENGTH] = HttpKnownHeader {
                    raw_value_length: v.len() as u16,
                    p_raw_value: v.as_ptr(),
                };
                (0, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_INVALID_DATA);
            assert_eq!(res, Err(ERROR_INVALID_DATA));

            // Smuggled Content-Length in unknown_headers rejected.
            let (rc, res) = run_reply_case(|| {
                let mut backing = vec![0u8; std::mem::size_of::<HttpUnknownHeader>()];
                let name = b"Content-Length";
                let val = b"0";
                std::ptr::write_unaligned(
                    backing.as_mut_ptr() as *mut HttpUnknownHeader,
                    HttpUnknownHeader {
                        name_length: name.len() as u16,
                        raw_value_length: val.len() as u16,
                        p_name: name.as_ptr(),
                        p_raw_value: val.as_ptr(),
                    },
                );
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                resp.headers.unknown_header_count = 1;
                resp.headers.p_unknown_headers = backing.as_mut_ptr() as *mut HttpUnknownHeader;
                (0, resp, backing)
            });
            assert_eq!(rc, ERROR_INVALID_DATA);
            assert_eq!(res, Err(ERROR_INVALID_DATA));

            // MORE_DATA multi-part framing rejected.
            let (rc, res) = run_reply_case(|| {
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                (HTTP_SEND_RESPONSE_FLAG_MORE_DATA, resp, Vec::new())
            });
            assert_eq!(rc, ERROR_NOT_SUPPORTED);
            assert_eq!(res, Err(ERROR_NOT_SUPPORTED));

            // Non-memory chunk (fragment cache) rejected.
            let (rc, res) = run_reply_case(|| {
                let mut backing = vec![0u8; std::mem::size_of::<HttpDataChunk>()];
                std::ptr::write_unaligned(
                    backing.as_mut_ptr() as *mut HttpDataChunk,
                    HttpDataChunk {
                        data_chunk_type: HTTP_DATA_CHUNK_FROM_FRAGMENT_CACHE,
                        _pad: 0,
                        field0: 0,
                        field1: 0,
                        field2: 0,
                    },
                );
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                resp.entity_chunk_count = 1;
                resp.p_entity_chunks = backing.as_mut_ptr() as *mut HttpDataChunk;
                (0, resp, backing)
            });
            assert_eq!(rc, ERROR_NOT_SUPPORTED);
            assert_eq!(res, Err(ERROR_NOT_SUPPORTED));

            // Unreadable guest memory chunk pointer rejected cleanly with ERROR_NOACCESS.
            let (rc, res) = run_reply_case(|| {
                let mut backing = vec![0u8; std::mem::size_of::<HttpDataChunk>()];
                std::ptr::write_unaligned(
                    backing.as_mut_ptr() as *mut HttpDataChunk,
                    HttpDataChunk {
                        data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                        _pad: 0,
                        field0: 0x1000,
                        field1: 16,
                        field2: 0,
                    },
                );
                let mut resp: HttpResponseV1 = std::mem::zeroed();
                resp.status_code = 200;
                resp.entity_chunk_count = 1;
                resp.p_entity_chunks = backing.as_mut_ptr() as *mut HttpDataChunk;
                (0, resp, backing)
            });
            assert_eq!(rc, ERROR_NOACCESS);
            assert_eq!(res, Err(ERROR_NOACCESS));

            assert_eq!(HttpCloseRequestQueue(q), ERROR_SUCCESS);
        }
    }

    #[test]
    fn local_request_cancel_timeout_shutdown_and_duplicate_prefix_rejection() {
        let port = 59623u16;
        unsafe {
            let mut q1: HANDLE = std::ptr::null_mut();
            let mut q2: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateHttpHandle(&mut q1, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateHttpHandle(&mut q2, 0), ERROR_SUCCESS);
            let arc1 = state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queues
                .get(&(q1 as usize))
                .cloned()
                .unwrap();
            let arc2 = state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queues
                .get(&(q2 as usize))
                .cloned()
                .unwrap();

            // 1) Pre-canceled fails immediately.
            let pre_cancel = AtomicBool::new(true);
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/wait/a"), None, &pre_cancel),
                Err(ERROR_OPERATION_ABORTED)
            );

            // 2) Non-exact localhost prefix does not satisfy 127.0.0.1.
            arc1.prefixes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ParsedUrlPrefix {
                    raw_url: format!("http://localhost:{port}/onlylocal/"),
                    scheme: "http".to_string(),
                    host: "localhost".to_string(),
                    port,
                    path: "/onlylocal/".to_string(),
                    context: 0,
                    owner: PrefixOwner::Direct,
                });
            let cancel = AtomicBool::new(false);
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/onlylocal/a"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );

            // 3) Exact prefix + overlapping localhost alias rejected as ambiguous.
            arc1.prefixes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ParsedUrlPrefix {
                    raw_url: format!("http://127.0.0.1:{port}/onlylocal/"),
                    scheme: "http".to_string(),
                    host: "127.0.0.1".to_string(),
                    port,
                    path: "/onlylocal/".to_string(),
                    context: 0,
                    owner: PrefixOwner::Direct,
                });
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/onlylocal/a"), None, &cancel),
                Err(ERROR_ALREADY_EXISTS)
            );

            // 4) Duplicate exact prefix across two queues rejected.
            for arc in [&arc1, &arc2] {
                arc.prefixes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ParsedUrlPrefix {
                        raw_url: format!("http://127.0.0.1:{port}/dup/"),
                        scheme: "http".to_string(),
                        host: "127.0.0.1".to_string(),
                        port,
                        path: "/dup/".to_string(),
                        context: 0,
                        owner: PrefixOwner::Direct,
                    });
            }
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/dup/x"), None, &cancel),
                Err(ERROR_ALREADY_EXISTS)
            );
            assert_eq!(HttpCloseRequestQueue(q2), ERROR_SUCCESS);

            // 5) Register unique prefix on q1 and test bounded timeout + cancel + HttpCancelHttpRequest + shutdown.
            arc1.prefixes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ParsedUrlPrefix {
                    raw_url: format!("http://127.0.0.1:{port}/ctrl/"),
                    scheme: "http".to_string(),
                    host: "127.0.0.1".to_string(),
                    port,
                    path: "/ctrl/".to_string(),
                    context: 0,
                    owner: PrefixOwner::Direct,
                });

            // Bounded timeout with no receiver cleans up pending_new.
            assert_eq!(
                local_request_with_timeout(
                    &format!("http://127.0.0.1:{port}/ctrl/timeout"),
                    None,
                    &cancel,
                    Duration::from_millis(40),
                ),
                Err(ERROR_TIMEOUT)
            );
            assert!(queue_is_empty(q1));

            // In-flight cancel wakes local_request and cleans up.
            let cancel_flag = Arc::new(AtomicBool::new(false));
            let cf2 = Arc::clone(&cancel_flag);
            let killer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(25));
                cf2.store(true, Ordering::Release);
            });
            assert_eq!(
                local_request_with_timeout(
                    &format!("http://127.0.0.1:{port}/ctrl/cancel"),
                    None,
                    &cancel_flag,
                    Duration::from_secs(2),
                ),
                Err(ERROR_OPERATION_ABORTED)
            );
            killer.join().unwrap();
            assert!(queue_is_empty(q1));

            // HttpCancelHttpRequest while parked in pending_by_id after ERROR_MORE_DATA.
            let q1_raw = q1 as usize;
            let cancel_srv = std::thread::spawn(move || {
                let q = q1_raw as HANDLE;
                let mut small = vec![0u8; std::mem::size_of::<HttpRequestV1>()];
                let mut needed = 0u32;
                assert_eq!(
                    HttpReceiveHttpRequest(
                        q,
                        0,
                        0,
                        small.as_mut_ptr(),
                        small.len() as DWORD,
                        &mut needed,
                        std::ptr::null_mut(),
                    ),
                    ERROR_MORE_DATA
                );
                let id = std::ptr::read_unaligned(small.as_ptr().add(16) as *const u64);
                assert_eq!(
                    HttpCancelHttpRequest(q, id, std::ptr::null_mut()),
                    ERROR_SUCCESS
                );
            });
            assert_eq!(
                local_request_with_timeout(
                    &format!("http://127.0.0.1:{port}/ctrl/retry-cancel"),
                    None,
                    &cancel,
                    Duration::from_secs(2),
                ),
                Err(ERROR_OPERATION_ABORTED)
            );
            cancel_srv.join().unwrap();
            assert!(queue_is_empty(q1));

            // HttpShutdownRequestQueue while active in active_responses wakes local_request immediately.
            let shutdown_srv = std::thread::spawn(move || {
                let q = q1_raw as HANDLE;
                let mut buf = vec![0u8; 4096];
                let mut recvd = 0u32;
                assert_eq!(
                    HttpReceiveHttpRequest(
                        q,
                        0,
                        0,
                        buf.as_mut_ptr(),
                        buf.len() as DWORD,
                        &mut recvd,
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(HttpShutdownRequestQueue(q), ERROR_SUCCESS);
            });
            assert_eq!(
                local_request_with_timeout(
                    &format!("http://127.0.0.1:{port}/ctrl/shutdown"),
                    None,
                    &cancel,
                    Duration::from_secs(2),
                ),
                Err(ERROR_OPERATION_ABORTED)
            );
            shutdown_srv.join().unwrap();
            assert!(queue_is_empty(q1));

            // Shutdown queue rejects new local requests.
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/ctrl/after"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(HttpCloseRequestQueue(q1), ERROR_SUCCESS);
        }
    }

    #[test]
    fn local_request_url_group_unbind_rebind_and_teardown() {
        let port = reserve_high_port();
        let prefix = format!("http://127.0.0.1:{port}/v2/");
        let prefix_w = to_wide_z(&prefix);

        unsafe {
            let ver = HttpApiVersion { major: 2, minor: 0 };
            let mut sess_id = 0u64;
            let mut grp_id = 0u64;
            let mut q1: HANDLE = std::ptr::null_mut();
            let mut q2: HANDLE = std::ptr::null_mut();
            assert_eq!(HttpCreateServerSession(ver, &mut sess_id, 0), ERROR_SUCCESS);
            assert_eq!(HttpCreateUrlGroup(sess_id, &mut grp_id, 0), ERROR_SUCCESS);
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q1),
                ERROR_SUCCESS
            );
            assert_eq!(
                HttpCreateRequestQueue(ver, std::ptr::null(), std::ptr::null_mut(), 0, &mut q2),
                ERROR_SUCCESS
            );

            let mut bind1 = HttpBindingInfo {
                flags: 1,
                request_queue_handle: q1,
            };
            assert_eq!(
                HttpSetUrlGroupProperty(
                    grp_id,
                    HTTP_SERVER_BINDING_PROPERTY,
                    &mut bind1 as *mut HttpBindingInfo as crate::types::LPVOID,
                    std::mem::size_of::<HttpBindingInfo>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                HttpAddUrlToUrlGroup(grp_id, prefix_w.as_ptr(), 0x77, 0),
                ERROR_SUCCESS
            );

            let serve_once = |q_handle: HANDLE, tag: &'static [u8]| {
                let q_raw = q_handle as usize;
                std::thread::spawn(move || {
                    let q = q_raw as HANDLE;
                    let mut buf = vec![0u8; 4096];
                    let mut recvd = 0u32;
                    assert_eq!(
                        HttpReceiveHttpRequest(
                            q,
                            0,
                            0,
                            buf.as_mut_ptr(),
                            buf.len() as DWORD,
                            &mut recvd,
                            std::ptr::null_mut(),
                        ),
                        ERROR_SUCCESS
                    );
                    let req = std::ptr::read_unaligned(buf.as_ptr() as *const HttpRequestV2);
                    assert_eq!(req.s.url_context, 0x77);
                    let mut chunk = HttpDataChunk {
                        data_chunk_type: HTTP_DATA_CHUNK_FROM_MEMORY,
                        _pad: 0,
                        field0: tag.as_ptr() as u64,
                        field1: tag.len() as u64,
                        field2: 0,
                    };
                    let mut resp: HttpResponseV1 = std::mem::zeroed();
                    resp.status_code = 200;
                    resp.entity_chunk_count = 1;
                    resp.p_entity_chunks = &mut chunk;
                    assert_eq!(
                        HttpSendHttpResponse(
                            q,
                            req.s.request_id,
                            0,
                            &resp,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        ),
                        ERROR_SUCCESS
                    );
                })
            };

            let cancel = AtomicBool::new(false);
            let t1 = serve_once(q1, b"q1");
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/v2/a"), None, &cancel),
                Ok((200, b"q1".to_vec()))
            );
            t1.join().unwrap();

            // Unbinding immediately removes routing from q1.
            let mut unbind = HttpBindingInfo {
                flags: 0,
                request_queue_handle: std::ptr::null_mut(),
            };
            assert_eq!(
                HttpSetUrlGroupProperty(
                    grp_id,
                    HTTP_SERVER_BINDING_PROPERTY,
                    &mut unbind as *mut HttpBindingInfo as crate::types::LPVOID,
                    std::mem::size_of::<HttpBindingInfo>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/v2/gone"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );

            // Rebinding to q2 works cleanly on the same port and routes only to q2.
            let mut bind2 = HttpBindingInfo {
                flags: 1,
                request_queue_handle: q2,
            };
            assert_eq!(
                HttpSetUrlGroupProperty(
                    grp_id,
                    HTTP_SERVER_BINDING_PROPERTY,
                    &mut bind2 as *mut HttpBindingInfo as crate::types::LPVOID,
                    std::mem::size_of::<HttpBindingInfo>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            let t2 = serve_once(q2, b"q2");
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/v2/b"), None, &cancel),
                Ok((200, b"q2".to_vec()))
            );
            t2.join().unwrap();

            // Closing the URL group removes its prefix immediately.
            assert_eq!(HttpCloseUrlGroup(grp_id), ERROR_SUCCESS);
            assert_eq!(
                local_request(&format!("http://127.0.0.1:{port}/v2/closed"), None, &cancel),
                Err(ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(HttpCloseRequestQueue(q1), ERROR_SUCCESS);
            assert_eq!(HttpCloseRequestQueue(q2), ERROR_SUCCESS);
            assert_eq!(HttpCloseServerSession(sess_id), ERROR_SUCCESS);
        }
    }
}
