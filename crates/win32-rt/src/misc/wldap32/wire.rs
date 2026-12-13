//! WinLDAP request and response dispatch. Public behavior checked
//! against Wine 12.0-rc2 dlls/wldap32/{init,misc,search}.c, Copyright 2005
//! Hans Leidekker. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//!
//! A session serializes socket I/O. Replies can interleave by message ID.
//! A timeout must preserve both complete queued messages and the prefix of
//! a partially read BER frame. No credential or referral follow-up is issued.

use super::*;
use std::time::Instant;

// Application tags from RFC 4511 §§4.6–4.10. DelRequest is primitive.
pub(super) const TAG_MODIFY_REQUEST: u8 = 0x66;
pub(super) const TAG_ADD_REQUEST: u8 = 0x68;
pub(super) const TAG_DELETE_REQUEST: u8 = 0x4a;
pub(super) const TAG_MODDN_REQUEST: u8 = 0x6c;
pub(super) const TAG_COMPARE_REQUEST: u8 = 0x6e;
const TAG_COMPARE_RESPONSE: u8 = 0x6f;
pub(super) const TAG_EXTENDED_REQUEST: u8 = 0x77;
const TAG_ABANDON_REQUEST: u8 = 0x50;
const LDAP_MSG_ONE: u32 = 0;
const LDAP_MSG_ALL: u32 = 1;
const LDAP_MSG_RECEIVED: u32 = 2;
const LDAP_RES_ANY: u32 = u32::MAX;
const LDAP_RES_UNSOLICITED: u32 = 0;
const NOTICE_OF_DISCONNECTION: &str = "1.3.6.1.4.1.1466.20036";
const MAX_QUEUE_BYTES: usize = 4 * MAX_BER_LEN;
const READ_CHUNK: usize = 16 * 1024;
// An immediate poll can drain a full legal packet from the receive buffer.
// Never keep polling forever on a continuous stream of unrelated replies.
const MAX_POLL_READS: usize = (MAX_BER_LEN + 6).div_ceil(READ_CHUNK);

enum Payload {
    Entry(LdapEntryNode),
    Reference(Vec<String>),
    Final(results::LdapResult),
}

pub(super) struct Frame {
    id: u32,
    tag: u8,
    payload: Payload,
    controls: Vec<Control>,
    cost: usize,
}

// The outer LDAPMessage is a definite-length SEQUENCE. Incomplete input
// returns None, distinct from malformed input or an excessive payload.
fn packet_len(src: &[u8]) -> Result<Option<usize>, u32> {
    if src.is_empty() {
        return Ok(None);
    }
    if src[0] != TAG_SEQUENCE {
        return Err(LDAP_DECODING_ERROR);
    }
    let Some(&length) = src.get(1) else {
        return Ok(None);
    };
    let (header, len) = if length < 0x80 {
        (2, length as usize)
    } else {
        let count = (length & 0x7f) as usize;
        if count == 0 || count > 4 {
            return Err(LDAP_DECODING_ERROR);
        }
        let Some(octets) = src.get(2..2 + count) else {
            return Ok(None);
        };
        (
            2 + count,
            octets.iter().fold(0usize, |n, &b| (n << 8) | b as usize),
        )
    };
    if len == 0 || len > MAX_BER_LEN {
        return Err(LDAP_DECODING_ERROR);
    }
    Ok((src.len() >= header + len).then_some(header + len))
}

fn request_packet(id: u32, tag: u8, body: &[u8], controls: &[Control]) -> Result<Vec<u8>, u32> {
    if id == 0 || id > i32::MAX as u32 || body.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    let mut content = ber_integer(id.into());
    content.extend_from_slice(&ber_tlv(tag, body));
    content.extend_from_slice(&encode_controls(controls)?);
    if content.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    Ok(ber_tlv(TAG_SEQUENCE, &content))
}

fn decode_frame(raw: &[u8], state: &LdapSession) -> Result<Option<Frame>, u32> {
    let (seq, rest) = ber_decode_one(raw)?;
    if seq.tag != TAG_SEQUENCE || !rest.is_empty() {
        return Err(LDAP_DECODING_ERROR);
    }
    let (id, tail) = ber_decode_one(seq.val)?;
    if id.tag != TAG_INTEGER || id.val.len() > 4 || matches!(id.val, [0, b, ..] if *b < 128) {
        return Err(LDAP_DECODING_ERROR);
    }
    let id = u32::try_from(ber_decode_int(id.val)?).map_err(|_| LDAP_DECODING_ERROR)?;
    let (op, tail) = ber_decode_one(tail)?;
    // RFC 4511 §4.4 reserves ID zero for self-contained unsolicited
    // ExtendedResponse notifications. They do not own a pending request.
    let expected = if id == LDAP_RES_UNSOLICITED {
        if state.protocol_version < 3 {
            return Err(LDAP_PROTOCOL_ERROR);
        }
        EXTENDED_RESPONSE
    } else if let Some(&expected) = state.pending.get(&id) {
        expected
    } else {
        // Replies can still be in flight for an abandoned request. Bind
        // cannot be abandoned, so a stray BindResponse is never a late
        // reply to a cancelled request on this connection.
        if op.tag == TAG_BIND_RESPONSE {
            return Err(LDAP_PROTOCOL_ERROR);
        }
        return Ok(None);
    };
    let controls = decode_controls(tail)?;
    let mut cost =
        raw.len() + std::mem::size_of::<Frame>() + std::mem::size_of_val(controls.as_slice());
    let payload = match op.tag {
        TAG_SEARCH_RESULT_ENTRY if expected == TAG_SEARCH_RESULT_DONE => {
            let entry = parse_search_result_entry(op.val)?;
            cost += std::mem::size_of_val(entry.attrs.as_slice());
            for (_, values) in &entry.attrs {
                cost += std::mem::size_of_val(values.as_slice());
            }
            Payload::Entry(entry)
        }
        TAG_SEARCH_RESULT_REF if expected == TAG_SEARCH_RESULT_DONE => {
            let urls = results::parse_reference(op.val)?;
            cost += std::mem::size_of_val(urls.as_slice());
            Payload::Reference(urls)
        }
        t if t == expected => {
            let result = results::parse_result(t, op.val)?;
            if id == LDAP_RES_UNSOLICITED {
                match result.oid.as_deref() {
                    None => return Err(LDAP_DECODING_ERROR),
                    Some(NOTICE_OF_DISCONNECTION) => return Err(LDAP_SERVER_DOWN),
                    Some(_) => {}
                }
            }
            cost += std::mem::size_of_val(result.referrals.as_slice());
            Payload::Final(result)
        }
        _ => return Err(LDAP_PROTOCOL_ERROR),
    };
    Ok(Some(Frame {
        id,
        tag: op.tag,
        payload,
        controls,
        cost,
    }))
}

impl LdapSession {
    fn write_timeout(&self) -> Duration {
        if self.send_timeout == 0 {
            self.io_timeout
        } else {
            Duration::from_secs(self.send_timeout.into())
        }
    }

    pub(super) fn check_transport(&self) -> Result<(), u32> {
        if self.closed {
            return Err(LDAP_PARAM_ERROR);
        }
        // Even resolution of a name must respect the offline switch.
        if is_offline() || (self.tls_required && !self.tls_active()) {
            return Err(LDAP_SERVER_DOWN);
        }
        if self.transport != Transport::Tcp {
            return Err(LDAP_NOT_SUPPORTED);
        }
        Ok(())
    }

    pub(super) fn ready_to_bind(&self) -> Result<(), u32> {
        self.check_transport()?;
        if !self.pending.is_empty() || !self.input.is_empty() {
            return Err(LDAP_OPERATIONS_ERROR);
        }
        Ok(())
    }

    fn connect(&mut self, timeout: Option<Duration>) -> Result<(), u32> {
        self.check_transport()?;
        let timeout = timeout.unwrap_or(self.io_timeout);
        if self.stream.is_none() {
            if timeout.is_zero() {
                return Err(LDAP_TIMEOUT);
            }
            let start = Instant::now();
            let host = if self.host.is_empty() {
                "127.0.0.1"
            } else {
                &self.host
            };
            let addrs = (host, self.port)
                .to_socket_addrs()
                .map_err(|_| LDAP_SERVER_DOWN)?;
            let mut failure = LDAP_SERVER_DOWN;
            for addr in addrs {
                let left = timeout.saturating_sub(start.elapsed());
                if left.is_zero() {
                    return Err(LDAP_TIMEOUT);
                }
                match TcpStream::connect_timeout(&addr, left) {
                    Ok(stream) => {
                        options::apply_keepalive(&stream, self.tcp_keepalive)?;
                        self.stream = Some(LdapStream::plain(stream));
                        break;
                    }
                    Err(e) => failure = map_io_err(&e),
                }
            }
            if self.stream.is_none() {
                return Err(failure);
            }
        }
        let stream = self.stream.as_ref().ok_or(LDAP_SERVER_DOWN)?;
        stream
            .set_read_timeout(Some(self.io_timeout))
            .map_err(|e| map_io_err(&e))?;
        stream
            .set_write_timeout(Some(self.write_timeout()))
            .map_err(|e| map_io_err(&e))
    }

    pub(super) fn reset_connection(&mut self) {
        self.stream = None;
        self.input.clear();
        self.received.clear();
        self.queued_bytes = 0;
        pages::cancel_pending(self);
        self.pending.clear();
        self.extended.clear();
        self.bind = BindPhase::Idle;
    }

    // Wine's bundled ldap_int_put_controls distinguishes a NULL argument
    // (inherit the session defaults) from a pointer to an empty list.
    // LDAPv2 drops optional controls and rejects critical controls.
    fn selected_controls<'a>(
        &'a self,
        supplied: Option<&'a [Control]>,
    ) -> Result<&'a [Control], u32> {
        let selected = supplied.unwrap_or(&self.server_controls);
        if self.protocol_version >= 3 {
            Ok(selected)
        } else if selected.iter().any(|control| control.critical) {
            Err(LDAP_NOT_SUPPORTED)
        } else {
            Ok(&[])
        }
    }

    pub(super) fn submit(
        &mut self,
        op: u8,
        body: &[u8],
        controls: Option<&[Control]>,
        timeout: Option<Duration>,
    ) -> Result<u32, u32> {
        // Nothing may interleave with a bind exchange, including between
        // consecutive SASL challenges. A new bind may abort a SASL exchange.
        if op == TAG_BIND_REQUEST {
            self.ready_to_bind()?;
        } else if self.bind != BindPhase::Idle {
            return Err(LDAP_OPERATIONS_ERROR);
        }
        self.check_transport()?;
        let expected = match op {
            TAG_BIND_REQUEST => TAG_BIND_RESPONSE,
            TAG_SEARCH_REQUEST => TAG_SEARCH_RESULT_DONE,
            TAG_MODIFY_REQUEST => 0x67,
            TAG_ADD_REQUEST => 0x69,
            TAG_DELETE_REQUEST => 0x6b,
            TAG_MODDN_REQUEST => 0x6d,
            TAG_COMPARE_REQUEST => TAG_COMPARE_RESPONSE,
            TAG_EXTENDED_REQUEST => EXTENDED_RESPONSE,
            _ => return Err(LDAP_NOT_SUPPORTED),
        };
        if self.pending.len() >= MAX_BER_LEN / std::mem::size_of::<Frame>() {
            return Err(LDAP_NO_MEMORY);
        }
        let id = self.available_id();
        let controls = self.selected_controls(controls)?;
        let request = request_packet(id, op, body, controls)?;
        self.pending.try_reserve(1).map_err(|_| LDAP_NO_MEMORY)?;
        self.connect(timeout)?;
        self.write_packet(&request)?;
        // The session stays locked throughout. A rejected operation must
        // never publish an unsent message number in the guest LDAP header.
        self.record_id(id);
        self.pending.insert(id, expected);
        if op == TAG_BIND_REQUEST {
            self.bind = BindPhase::Awaiting(Instant::now() + self.bind_timeout());
        }
        Ok(id)
    }

    pub(super) fn sync(
        &mut self,
        ld: usize,
        op: u8,
        body: &[u8],
        controls: Option<&[Control]>,
        timeout: Option<Duration>,
    ) -> Result<LdapMessage, u32> {
        let start = Instant::now();
        let id = self.submit(op, body, controls, timeout)?;
        let remaining = timeout.map(|t| t.saturating_sub(start.elapsed()));
        let reply = self.wait_for(ld, id, LDAP_MSG_ALL, remaining);
        if reply.is_err() {
            if op == TAG_BIND_REQUEST {
                // A lost bind response leaves authentication indeterminate.
                self.reset_connection();
            } else {
                self.discard(id);
            }
        }
        reply
    }

    fn queue_complete(&mut self) -> Result<(), u32> {
        let mut offset = 0;
        while let Some(len) = packet_len(&self.input[offset..])? {
            let raw = &self.input[offset..offset + len];
            if let Some(frame) = decode_frame(raw, self)? {
                if frame.cost > MAX_QUEUE_BYTES.saturating_sub(self.queued_bytes) {
                    return Err(LDAP_NO_MEMORY);
                }
                self.queued_bytes += frame.cost;
                self.received.push_back(frame);
            }
            offset += len;
        }
        if offset != 0 {
            self.input.drain(..offset);
        }
        Ok(())
    }

    fn read_more(&mut self, left: Duration) -> Result<(), u32> {
        if is_offline() {
            return Err(LDAP_SERVER_DOWN);
        }
        let stream = self.stream.as_mut().ok_or(LDAP_SERVER_DOWN)?;
        let mut buf = [0u8; READ_CHUNK];
        let read = if left.is_zero() {
            // A zero timeval is a poll. Darwin rejects zero SO_RCVTIMEO.
            stream
                .tcp()
                .set_nonblocking(true)
                .map_err(|e| map_io_err(&e))?;
            let read = stream.read(&mut buf);
            stream
                .tcp()
                .set_nonblocking(false)
                .map_err(|e| map_io_err(&e))?;
            read
        } else {
            stream
                .set_read_timeout(Some(left))
                .map_err(|e| map_io_err(&e))?;
            stream.read(&mut buf)
        };
        let n = read.map_err(|e| map_io_err(&e))?;
        if n == 0 {
            return Err(LDAP_SERVER_DOWN);
        }
        self.input.try_reserve(n).map_err(|_| LDAP_NO_MEMORY)?;
        self.input.extend_from_slice(&buf[..n]);
        self.queue_complete()
    }

    fn select(&self, wanted: u32, all: u32, start: usize) -> Option<u32> {
        self.received
            .iter()
            .skip(start)
            .find(|r| {
                (wanted == LDAP_RES_ANY || wanted == r.id)
                    && (all != LDAP_MSG_ALL || matches!(r.payload, Payload::Final(_)))
            })
            .map(|r| r.id)
    }

    fn collect(&mut self, ld: usize, id: u32, all: u32) -> LdapMessage {
        let mut msg = LdapMessage {
            id,
            ld,
            // A concurrent unbind can deregister the session between
            // collection and publication of this result.
            owner_header: Some(self.pin_header()),
            ..Default::default()
        };
        // Repeated LDAP_MSG_ONE calls are common for large searches. Remove
        // one matching entry without walking all the remaining replies. On
        // the final result also consume any duplicate replies for that ID.
        let one = if id == LDAP_RES_UNSOLICITED {
            // Distinct notifications share the same ID but never form a chain.
            self.received.iter().position(|f| f.id == id)
        } else if all == LDAP_MSG_ONE {
            self.received
                .iter()
                .position(|f| f.id == id)
                .filter(|&i| !matches!(self.received[i].payload, Payload::Final(_)))
        } else {
            None
        };
        let frames = if one.is_some() {
            1
        } else {
            self.received.len()
        };
        for _ in 0..frames {
            let frame = match one {
                Some(i) => self.received.remove(i),
                None => self.received.pop_front(),
            };
            let Some(frame) = frame else {
                break;
            };
            if frame.id != id {
                self.received.push_back(frame);
                continue;
            }
            self.queued_bytes -= frame.cost;
            if msg.result.is_some() {
                continue;
            }
            msg.msg_type = frame.tag as u32;
            msg.controls = frame.controls;
            match frame.payload {
                Payload::Entry(entry) => msg.entries.push(entry),
                Payload::Reference(urls) => {
                    msg.refs_after.push(msg.entries.len());
                    msg.references.push(urls);
                }
                Payload::Final(result) => {
                    self.pending.remove(&id);
                    if frame.tag == TAG_BIND_RESPONSE {
                        self.bind = if result.code == LDAP_SASL_BIND_IN_PROGRESS {
                            BindPhase::SaslChallenge
                        } else {
                            BindPhase::Idle
                        };
                    }
                    self.remember_result(&result);
                    msg.result = Some(result);
                }
            }
        }
        msg
    }

    fn wait_for(
        &mut self,
        ld: usize,
        wanted: u32,
        all: u32,
        timeout: Option<Duration>,
    ) -> Result<LdapMessage, u32> {
        let any_or_notice = matches!(wanted, LDAP_RES_ANY | LDAP_RES_UNSOLICITED);
        if self.closed
            || all > LDAP_MSG_RECEIVED
            || (self.pending.is_empty() && self.received.is_empty() && self.stream.is_none())
            || (!any_or_notice && !self.pending.contains_key(&wanted))
        {
            return Err(LDAP_PARAM_ERROR);
        }
        let start = Instant::now();
        let timeout = timeout
            .or_else(|| self.bind.remaining())
            .unwrap_or(self.io_timeout);
        let mut scanned = 0;
        let mut polls = 0;
        loop {
            if let Some(id) = self.select(wanted, all, scanned) {
                return Ok(self.collect(ld, id, all));
            }
            // This call holds the session lock. Each successful read only
            // appends frames, so an earlier unmatched prefix stays unmatched.
            scanned = self.received.len();
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() && !timeout.is_zero() {
                return Err(LDAP_TIMEOUT);
            }
            // A short caller poll may expire while the operation remains
            // pending. At the bind deadline, drain data already available
            // without waiting again. Never reuse an indeterminate session.
            let left = self.bind.remaining().map_or(left, |bind| bind.min(left));
            let read = if left.is_zero() && polls >= MAX_POLL_READS {
                Err(LDAP_TIMEOUT)
            } else {
                polls += usize::from(left.is_zero());
                self.read_more(left)
            };
            if let Err(e) = read {
                if e != LDAP_TIMEOUT || self.bind.remaining() == Some(Duration::ZERO) {
                    self.reset_connection();
                }
                return Err(e);
            }
        }
    }

    fn discard(&mut self, id: u32) -> bool {
        self.pending.remove(&id);
        self.extended.remove(&id);
        pages::cancel(self, id);
        let mut done = false;
        self.received.retain(|frame| {
            if frame.id != id {
                return true;
            }
            self.queued_bytes -= frame.cost;
            done |= matches!(frame.payload, Payload::Final(_));
            false
        });
        done
    }

    pub(super) fn abandon(&mut self, id: u32) -> Result<(), u32> {
        if !self.pending.contains_key(&id) {
            return Err(LDAP_PARAM_ERROR);
        }
        if self.pending.get(&id) == Some(&TAG_BIND_RESPONSE) {
            // BindRequest has no protocol-level Abandon operation.
            return Err(LDAP_UNWILLING_TO_PERFORM);
        }
        if self.discard(id) {
            return Ok(());
        }
        if is_offline() {
            return Err(LDAP_SERVER_DOWN);
        }
        // AbandonRequest is an implicitly tagged INTEGER, not a nested TLV.
        let bytes = request_packet(
            self.alloc_msg_id(),
            TAG_ABANDON_REQUEST,
            &ber_int_bytes(id.into()),
            &[],
        )?;
        self.write_packet(&bytes)
    }

    fn write_packet(&mut self, bytes: &[u8]) -> Result<(), u32> {
        self.check_transport()?;
        let stream = self.stream.as_mut().ok_or(LDAP_SERVER_DOWN)?;
        // rustls can accept plaintext before reporting a socket error. Do
        // not publish an ID until all TLS records have reached the socket.
        if let Err(e) = stream.write_all(bytes).and_then(|_| stream.flush()) {
            self.reset_connection();
            return Err(map_io_err(&e));
        }
        Ok(())
    }
}

// Hold the session through validation, submission, any synchronous response
// and publication of the LDAP result. Never re-resolve the handle between
// stages of an operation, even if another thread calls ldap_unbind.
pub(super) fn request_status(
    ld: usize,
    run: impl FnOnce(&mut LdapSession) -> Result<u32, u32>,
) -> u32 {
    with_request(ld, false, run)
}

// A competing StartTLS or StopTLS must not wait for an in-progress bind
// or negotiation and then change the transport after it has completed.
pub(super) fn exclusive_status(
    ld: usize,
    run: impl FnOnce(&mut LdapSession) -> Result<u32, u32>,
) -> u32 {
    with_request(ld, true, run)
}

fn with_request(
    ld: usize,
    exclusive: bool,
    run: impl FnOnce(&mut LdapSession) -> Result<u32, u32>,
) -> u32 {
    let Some(owner) = session(ld) else {
        crate::teb::set_last_error(LDAP_PARAM_ERROR);
        return LDAP_PARAM_ERROR;
    };
    let mut state = if exclusive {
        match owner.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                crate::teb::set_last_error(LDAP_UNWILLING_TO_PERFORM);
                return LDAP_UNWILLING_TO_PERFORM;
            }
        }
    } else {
        owner.lock().unwrap_or_else(|e| e.into_inner())
    };
    let status = if state.closed {
        LDAP_PARAM_ERROR
    } else {
        run(&mut state).unwrap_or_else(|code| code)
    };
    state.error = status;
    state.publish();
    crate::teb::set_last_error(status);
    status
}

pub(super) fn send_request(
    ld: usize,
    op: u8,
    body: &[u8],
    controls: Option<&[Control]>,
) -> Result<u32, u32> {
    let owner = session(ld).ok_or(LDAP_PARAM_ERROR)?;
    let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
    state.submit(op, body, controls, None)
}

pub(super) fn sync_request(
    ld: usize,
    op: u8,
    body: &[u8],
    controls: Option<&[Control]>,
    timeout: Option<Duration>,
) -> Result<LdapMessage, u32> {
    let owner = session(ld).ok_or(LDAP_PARAM_ERROR)?;
    let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
    state.sync(ld, op, body, controls, timeout)
}

pub unsafe extern "win64" fn ldap_connect(ld: usize, timeout: *const LdapTimeval) -> u32 {
    let owner = session(ld);
    let result = (|| {
        let owner = owner.as_ref().ok_or(LDAP_PARAM_ERROR)?;
        let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
        state.connect(read_timeout(timeout)?)
    })();
    let status = result.err().unwrap_or(LDAP_SUCCESS);
    set_ldap_error(ld, status);
    status
}

pub unsafe extern "win64" fn ldap_abandon(ld: usize, id: u32) -> u32 {
    let Some(owner) = session(ld) else {
        crate::teb::set_last_error(LDAP_PARAM_ERROR);
        return u32::MAX;
    };
    let status = owner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .abandon(id)
        .err()
        .unwrap_or(LDAP_SUCCESS);
    set_ldap_error(ld, status);
    status
}

// A null timeval on ldap_result waits for a reply without a deadline. Bound
// each individual read so another thread can abandon the operation, take a
// different queued result or unbind the session. Zero still means one poll.
fn result_wait_slice(timeout: Option<Duration>, elapsed: Duration) -> (Duration, bool) {
    const SLICE: Duration = Duration::from_millis(250);
    match timeout {
        None => (SLICE, true),
        Some(limit) => {
            let remaining = limit.saturating_sub(elapsed);
            (remaining.min(SLICE), remaining > SLICE)
        }
    }
}

pub unsafe extern "win64" fn ldap_result(
    ld: usize,
    id: u32,
    all: u32,
    timeout: *const LdapTimeval,
    out: *mut usize,
) -> u32 {
    let owner = session(ld);
    let result = (|| {
        if !guest_span(out, 1, true) {
            return Err(LDAP_PARAM_ERROR);
        }
        let timeout = read_timeout(timeout)?;
        out.write_unaligned(0);
        let owner = owner.as_ref().ok_or(LDAP_PARAM_ERROR)?;
        let start = Instant::now();
        loop {
            let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
            let (slice, retry) = result_wait_slice(timeout, start.elapsed());
            match state.wait_for(ld, id, all, Some(slice)) {
                Err(LDAP_TIMEOUT) if retry && state.stream.is_some() => {
                    drop(state);
                    std::thread::yield_now();
                }
                reply => return reply,
            }
        }
    })();
    match result {
        Ok(msg) => {
            // WinLDAP reports the first type, even for a complete reply chain.
            let tag = if msg.refs_after.first() == Some(&0) {
                TAG_SEARCH_RESULT_REF as u32
            } else if !msg.entries.is_empty() {
                TAG_SEARCH_RESULT_ENTRY as u32
            } else {
                msg.msg_type
            };
            let completed = msg.result.is_some().then_some(msg.id);
            let handle = save_message(msg);
            if handle == 0 {
                // A page cannot be advanced with a discarded final result.
                // Release its reservation so the same cookie can be retried.
                if let (Some(owner), Some(id)) = (&owner, completed) {
                    pages::cancel(&mut owner.lock().unwrap_or_else(|e| e.into_inner()), id);
                }
                set_ldap_error(ld, LDAP_NO_MEMORY);
                return u32::MAX;
            }
            out.write_unaligned(handle);
            set_ldap_error(ld, LDAP_SUCCESS);
            tag
        }
        Err(code) => {
            set_ldap_error(ld, code);
            if code == LDAP_TIMEOUT {
                0
            } else {
                u32::MAX
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &[u8] = b"\x0a\x01\x00\x04\x00\x04\x00";
    const ENTRY: &[u8] = b"\x04\x04cn=A\x30\x0d\x30\x0b\x04\x02cn\x31\x05\x04\x03A\x00B";

    fn reply(id: u32, tag: u8, data: &[u8]) -> Vec<u8> {
        request_packet(id, tag, data, &[]).unwrap()
    }

    #[test]
    fn result_wait_honors_polling_deadlines_and_indefinite_waits() {
        let late = Duration::from_secs(60);
        let (slice, retry) = result_wait_slice(None, late);
        assert!(retry && !slice.is_zero() && slice < late);
        assert_eq!(
            result_wait_slice(Some(Duration::ZERO), Duration::ZERO),
            (Duration::ZERO, false)
        );
        let short = Duration::from_micros(17);
        let limit = Some(2 * slice + short);
        assert_eq!(result_wait_slice(limit, slice), (slice, true));
        assert_eq!(result_wait_slice(limit, 2 * slice), (short, false));
        assert_eq!(result_wait_slice(limit, late), (Duration::ZERO, false));
    }

    #[test]
    fn null_empty_and_legacy_control_policies_are_distinct() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let mut state = owner.lock().unwrap();
            let page = controls::page_control(11, &[]).unwrap();
            state.server_controls = vec![page.clone()];
            assert_eq!(state.selected_controls(None).unwrap(), [page]);
            assert!(state.selected_controls(Some(&[])).unwrap().is_empty());
            state.protocol_version = 2;
            assert_eq!(state.selected_controls(None), Err(LDAP_NOT_SUPPORTED));
            state.server_controls[0].critical = false;
            assert!(state.selected_controls(None).unwrap().is_empty());
            drop(state);
            ldap_unbind(ld);
        }
    }

    #[test]
    fn definite_length_frames_survive_every_split_and_reject_malformed_fields() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let mut state = owner.lock().unwrap();
            let mut status = ber_enumerated(0);
            status.extend_from_slice(&ber_octet_string(b""));
            status.extend_from_slice(&ber_octet_string(&[b'Z'; 260]));
            let packet = reply(3, TAG_SEARCH_RESULT_DONE, &status);
            for i in 0..packet.len() {
                state.pending.insert(3, TAG_SEARCH_RESULT_DONE);
                state.input.extend_from_slice(&packet[..i]);
                state.queue_complete().unwrap();
                assert!(state.received.is_empty());
                assert_eq!(state.input, packet[..i]);
                state.input.extend_from_slice(&packet[i..]);
                state.queue_complete().unwrap();
                assert_eq!(state.received.len(), 1);
                let r = state.collect(ld, 3, LDAP_MSG_ALL);
                assert_eq!(r.result.unwrap().diagnostic.len(), 260);
                assert_eq!(state.queued_bytes, 0);
                assert!(state.input.is_empty() && state.pending.is_empty());
            }
            for invalid in [
                b"\x31".as_slice(),
                b"\x30\x00",
                b"\x30\x80",
                b"\x30\x85",
                b"\x30\x84\x01\x00\x00\x01",
            ] {
                assert_eq!(packet_len(invalid), Err(LDAP_DECODING_ERROR));
            }
            state.pending.insert(3, TAG_SEARCH_RESULT_DONE);
            for bad in [
                b"\x04\x01\0\x30\0".as_slice(),
                b"\x04\x01\xff\x30\0",
                b"\x04\0\x30\0\x04\0",
                b"\x04\0\x30\x08\x30\x06\x04\x01x\x31\0\0",
                b"\x04\0\x30\x07\x30\x05\x04\x01\0\x31\0",
            ] {
                assert!(matches!(
                    decode_frame(&reply(3, TAG_SEARCH_RESULT_ENTRY, bad), &state),
                    Err(LDAP_DECODING_ERROR)
                ));
            }
            assert!(matches!(
                decode_frame(&reply(3, TAG_COMPARE_RESPONSE, OK), &state),
                Err(LDAP_PROTOCOL_ERROR)
            ));
            assert!(decode_frame(&reply(91, TAG_SEARCH_RESULT_DONE, OK), &state)
                .unwrap()
                .is_none());
            state.reset_connection();
            drop(state);
            ldap_unbind(ld);
        }
    }

    #[test]
    fn result_demultiplexes_partial_entries_references_binary_controls_and_compares() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let controls = [controls::page_control(12, &[1, 0, 2]).unwrap()];
            let owner = session(ld).unwrap();
            {
                let mut state = owner.lock().unwrap();
                state.pending.insert(8, TAG_SEARCH_RESULT_DONE);
                state.pending.insert(9, TAG_COMPARE_RESPONSE);
                state.input = [
                    reply(8, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                    reply(9, TAG_COMPARE_RESPONSE, b"\x0a\x01\x06\x04\0\x04\0"),
                    reply(
                        8,
                        TAG_SEARCH_RESULT_REF,
                        &ber_octet_string(b"ldap:///o=org"),
                    ),
                    request_packet(
                        8,
                        TAG_SEARCH_RESULT_DONE,
                        b"\x0a\x01\x04\x04\0\x04\x05limit",
                        &controls,
                    )
                    .unwrap(),
                ]
                .concat();
                state.queue_complete().unwrap();
            }
            let mut slot = [0xeeu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<usize>();
            // The first completed request belongs to ID 9.
            assert_eq!(
                ldap_result(ld, LDAP_RES_ANY, LDAP_MSG_ALL, ptr::null(), out),
                TAG_COMPARE_RESPONSE as u32
            );
            let compare = out.read_unaligned();
            assert_eq!(ldap_result2error(ld, compare, 1), 6);
            assert!(message(compare).is_none());
            assert_eq!(
                ldap_result(ld, 8, LDAP_MSG_ALL, ptr::null(), out),
                TAG_SEARCH_RESULT_ENTRY as u32
            );
            let search = out.read_unaligned();
            assert_eq!(ldap_count_entries(ld, search), 1);
            assert_eq!(ldap_count_references(ld, search), 1);
            let values = ldap_get_values_lenA(ld, search, c"cn".as_ptr().cast());
            assert!(!values.is_null());
            assert_eq!(berval_bytes(values.read_unaligned()), Some(&b"A\0B"[..]));
            ldap_value_free_len(values);
            let mut code = u32::MAX;
            let mut diagnostic = ptr::null_mut();
            let mut list = ptr::null_mut();
            assert_eq!(
                ldap_parse_resultW(
                    ld,
                    search,
                    &mut code,
                    ptr::null_mut(),
                    &mut diagnostic,
                    ptr::null_mut(),
                    &mut list,
                    1
                ),
                LDAP_SUCCESS
            );
            assert_eq!(code, LDAP_SIZELIMIT_EXCEEDED);
            assert_eq!(read_text(diagnostic).unwrap(), "limit");
            assert_eq!(read_controls(list).unwrap(), controls);
            ldap_memfreeW(diagnostic);
            ldap_controls_freeW(list);
            assert!(message(search).is_none());
            assert_eq!((slot[0], slot[9]), (0xee, 0xee));
            assert_eq!(owner.lock().unwrap().queued_bytes, 0);
            ldap_unbind(ld);
        }
    }

    #[test]
    fn one_received_and_abandon_consume_only_the_requested_messages() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            {
                let mut state = owner.lock().unwrap();
                for id in 1..=3 {
                    state.pending.insert(id, TAG_SEARCH_RESULT_DONE);
                }
                state.input = [
                    reply(1, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                    reply(2, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                    reply(1, TAG_SEARCH_RESULT_DONE, OK),
                    reply(1, TAG_SEARCH_RESULT_DONE, OK),
                    reply(2, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                    reply(3, TAG_SEARCH_RESULT_DONE, OK),
                ]
                .concat();
                state.queue_complete().unwrap();
            }
            let mut msg = 0usize;
            assert_eq!(
                ldap_result(ld, 1, LDAP_MSG_ONE, ptr::null(), &mut msg),
                TAG_SEARCH_RESULT_ENTRY as u32
            );
            assert_eq!(ldap_count_entries(ld, msg), 1);
            assert_eq!(
                message(msg).unwrap().msg_type,
                TAG_SEARCH_RESULT_ENTRY as u32
            );
            assert_eq!(ldap_msgfree(msg), LDAP_SUCCESS);
            assert!(message(msg).is_none());
            assert_eq!(
                ldap_result(ld, 1, LDAP_MSG_ONE, ptr::null(), &mut msg),
                TAG_SEARCH_RESULT_DONE as u32
            );
            ldap_msgfree(msg);
            // ID 3 has already finished. Local cancellation consumes the
            // pending result with no need to send anything to a peer.
            assert_eq!(ldap_abandon(ld, 3), LDAP_SUCCESS);
            assert_eq!(
                ldap_result(ld, LDAP_RES_ANY, LDAP_MSG_RECEIVED, ptr::null(), &mut msg),
                TAG_SEARCH_RESULT_ENTRY as u32
            );
            assert_eq!(message(msg).unwrap().id, 2);
            assert_eq!(ldap_count_entries(ld, msg), 2);
            assert_eq!(ldap_result2error(ld, msg, 1), u32::MAX);
            assert_eq!(LdapGetLastError(), LDAP_NO_RESULTS_RETURNED);
            {
                let mut state = owner.lock().unwrap();
                assert_eq!(state.pending.len(), 1);
                assert!(state.pending.contains_key(&2));
                assert!(state.received.is_empty());
                assert_eq!(state.queued_bytes, 0);
                state.input = reply(2, TAG_SEARCH_RESULT_DONE, OK);
                state.queue_complete().unwrap();
            }
            assert_eq!(
                ldap_result(ld, 2, LDAP_MSG_ALL, ptr::null(), &mut msg),
                TAG_SEARCH_RESULT_DONE as u32
            );
            ldap_msgfree(msg);
            assert_eq!(
                ldap_result(ld, 2, LDAP_MSG_ALL, ptr::null(), &mut msg),
                u32::MAX
            );
            assert_eq!(msg, 0);
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            assert_eq!(ldap_abandon(0, 2), u32::MAX);
            assert_eq!(ldap_abandon(ld, 2), LDAP_PARAM_ERROR);
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn one_message_in_the_middle_preserves_the_unrelated_queue() {
        unsafe {
            let ld = ldap_initW(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let mut state = owner.lock().unwrap();
            for id in 1..=3 {
                state.pending.insert(id, TAG_SEARCH_RESULT_DONE);
            }
            state.input = [
                reply(1, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                reply(2, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                reply(3, TAG_SEARCH_RESULT_ENTRY, ENTRY),
                reply(2, TAG_SEARCH_RESULT_DONE, OK),
                reply(3, TAG_SEARCH_RESULT_DONE, OK),
            ]
            .concat();
            state.queue_complete().unwrap();
            let middle = state
                .wait_for(ld, 2, LDAP_MSG_ONE, Some(Duration::ZERO))
                .unwrap();
            assert_eq!(middle.entries.len(), 1);
            assert_eq!(middle.msg_type, u32::from(TAG_SEARCH_RESULT_ENTRY));
            assert_eq!(
                state.received.iter().map(|f| f.id).collect::<Vec<_>>(),
                [1, 3, 2, 3]
            );
            assert_eq!(state.select(LDAP_RES_ANY, LDAP_MSG_ALL, 0), Some(2));
            assert_eq!(state.select(LDAP_RES_ANY, LDAP_MSG_ALL, 3), Some(3));
            state.reset_connection();
            assert!(state.received.is_empty() && state.pending.is_empty());
            assert_eq!(state.queued_bytes, 0);
            drop(state);
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn unsolicited_notifications_have_independent_extended_results() {
        fn notification(oid: &str, data: &[u8]) -> Vec<u8> {
            let mut body = OK.to_vec();
            body.extend(ber_tlv(0x8a, oid.as_bytes()));
            body.extend(ber_tlv(0x8b, data));
            let mut packet = ber_integer(0);
            packet.extend(ber_tlv(EXTENDED_RESPONSE, &body));
            ber_tlv(TAG_SEQUENCE, &packet)
        }
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            {
                let mut state = owner.lock().unwrap();
                state.pending.insert(1, TAG_SEARCH_RESULT_DONE);
                state.input = [
                    notification("1.2.3", b"a\0b"),
                    reply(1, TAG_SEARCH_RESULT_DONE, OK),
                    notification("1.2.4", b""),
                ]
                .concat();
                state.queue_complete().unwrap();
            }
            let mut handle = 0;
            assert_eq!(
                ldap_result(ld, 1, LDAP_MSG_ALL, ptr::null(), &mut handle),
                0x65
            );
            assert_eq!(ldap_msgfree(handle), LDAP_SUCCESS);
            assert!(owner.lock().unwrap().pending.is_empty());
            assert_eq!(
                ldap_result(ld, LDAP_RES_ANY, LDAP_MSG_ALL, ptr::null(), &mut handle),
                0x78
            );
            assert_eq!(message(handle).unwrap().id, 0);
            let mut oid = ptr::null_mut();
            let mut bytes = ptr::null_mut();
            assert_eq!(
                ldap_parse_extended_resultW(ld, handle, &mut oid, &mut bytes, 1),
                LDAP_SUCCESS
            );
            assert!(message(handle).is_none());
            assert_eq!(read_text(oid).unwrap(), "1.2.3");
            assert_eq!(berval_bytes(bytes), Some(b"a\0b".as_slice()));
            ldap_memfreeW(oid);
            ber_bvfree(bytes);

            assert_eq!(
                ldap_result(
                    ld,
                    LDAP_RES_UNSOLICITED,
                    LDAP_MSG_RECEIVED,
                    ptr::null(),
                    &mut handle
                ),
                0x78
            );
            let mut name = ptr::null_mut();
            assert_eq!(
                ldap_parse_extended_resultA(ld, handle, &mut name, &mut bytes, 1),
                LDAP_SUCCESS
            );
            assert_eq!(read_text(name).unwrap(), "1.2.4");
            assert_eq!(berval_bytes(bytes), Some(b"".as_slice()));
            ldap_memfreeA(name);
            ber_bvfree(bytes);
            {
                let state = owner.lock().unwrap();
                assert_eq!(state.queued_bytes, 0);
                let notice = notification(NOTICE_OF_DISCONNECTION, &[]);
                assert!(matches!(
                    decode_frame(&notice, &state),
                    Err(LDAP_SERVER_DOWN)
                ));
                let mut body = ber_integer(0);
                body.extend(ber_tlv(EXTENDED_RESPONSE, OK));
                assert!(matches!(
                    decode_frame(&ber_tlv(TAG_SEQUENCE, &body), &state),
                    Err(LDAP_DECODING_ERROR)
                ));
            }
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn packet_boundaries_and_implicit_abandon_tag_match_ldap() {
        assert_eq!(
            request_packet(1, TAG_ABANDON_REQUEST, &ber_int_bytes(128), &[]).unwrap(),
            b"\x30\x07\x02\x01\x01\x50\x02\x00\x80"
        );
        assert_eq!(
            request_packet(2,TAG_COMPARE_REQUEST,b"\x04\0\x30\x07\x04\x02cn\x04\x01x",
                &[Control{oid:"1.2".into(),critical:true,value:None}]).unwrap(),
            b"\x30\x1c\x02\x01\x02\x6e\x0b\x04\0\x30\x07\x04\x02cn\x04\x01x\xa0\x0a\x30\x08\x04\x031.2\x01\x01\xff"
        );
        assert_eq!(
            request_packet(0, TAG_SEARCH_REQUEST, &[], &[]),
            Err(LDAP_ENCODING_ERROR)
        );
    }
}
