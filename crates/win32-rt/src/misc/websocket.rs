// Ported from Wine 11.23 dlls/websocket/ and include/websocket.h (LGPL-2.1-or-later)
//! `websocket.dll`: Windows WebSocket Protocol Component (RFC 6455).
//!
//! Full client & server RFC 6455 handshake (with pure-Rust SHA-1 + Base64
//! `Sec-WebSocket-Accept` computation and verification) and asynchronous
//! action-queue framing engine (`WebSocketSend`, `WebSocketReceive`,
//! `WebSocketGetAction`, `WebSocketCompleteAction`) with RFC 6455 masking,
//! unmasking, fragmentation, Close status codes, Ping/Pong, and UTF-8 checking.

use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, HRESULT, LPVOID, S_OK, ULONG,
};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & RFC 6455 / websocket.h definitions
// ---------------------------------------------------------------------------

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub const E_WEB_SOCKET_PROTOCOL_ERROR: HRESULT = 0x8376_0002u32 as HRESULT;
pub const E_WEB_SOCKET_INVALID_HEADER: HRESULT = 0x8376_0003u32 as HRESULT;
pub const E_WEB_SOCKET_ABORTED: HRESULT = 0x8000_4004u32 as HRESULT;

// WEB_SOCKET_PROPERTY_TYPE
pub const WEB_SOCKET_RECEIVE_BUFFER_SIZE_PROPERTY_TYPE: u32 = 0;
pub const WEB_SOCKET_SEND_BUFFER_SIZE_PROPERTY_TYPE: u32 = 1;
pub const WEB_SOCKET_DISABLE_MASKING_PROPERTY_TYPE: u32 = 2;
pub const WEB_SOCKET_ALLOCATED_BUFFER_PROPERTY_TYPE: u32 = 3;
pub const WEB_SOCKET_DISABLE_UTF8_VERIFICATION_PROPERTY_TYPE: u32 = 4;
pub const WEB_SOCKET_KEEPALIVE_INTERVAL_PROPERTY_TYPE: u32 = 5;
pub const WEB_SOCKET_SUPPORTED_VERSIONS_PROPERTY_TYPE: u32 = 6;

// WEB_SOCKET_BUFFER_TYPE
pub const WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE: u32 = 0x8000_0000;
pub const WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE: u32 = 0x8000_0001;
pub const WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE: u32 = 0x8000_0002;
pub const WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE: u32 = 0x8000_0003;
pub const WEB_SOCKET_CLOSE_BUFFER_TYPE: u32 = 0x8000_0004;
pub const WEB_SOCKET_PING_PONG_BUFFER_TYPE: u32 = 0x8000_0005;
pub const WEB_SOCKET_UNSOLICITED_PONG_BUFFER_TYPE: u32 = 0x8000_0006;

// WEB_SOCKET_ACTION_QUEUE
pub const WEB_SOCKET_SEND_ACTION_QUEUE: u32 = 0x1;
pub const WEB_SOCKET_RECEIVE_ACTION_QUEUE: u32 = 0x2;
pub const WEB_SOCKET_ALL_ACTION_QUEUE: u32 = 0x3;

// WEB_SOCKET_ACTION
pub const WEB_SOCKET_NO_ACTION: u32 = 0;
pub const WEB_SOCKET_SEND_TO_NETWORK_ACTION: u32 = 1;
pub const WEB_SOCKET_INDICATE_SEND_COMPLETE_ACTION: u32 = 2;
pub const WEB_SOCKET_RECEIVE_FROM_NETWORK_ACTION: u32 = 3;
pub const WEB_SOCKET_INDICATE_RECEIVE_COMPLETE_ACTION: u32 = 4;

// ---------------------------------------------------------------------------
// ABI structures (websocket.h, x64 layout)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WebSocketProperty {
    pub prop_type: u32,
    pub _pad: u32,
    pub pv_value: LPVOID,
    pub ul_value_size: ULONG,
    pub _pad2: u32,
}
const _: () = assert!(std::mem::size_of::<WebSocketProperty>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WebSocketHttpHeader {
    pub pc_name: *mut u8,
    pub ul_name_length: ULONG,
    pub _pad0: u32,
    pub pc_value: *mut u8,
    pub ul_value_length: ULONG,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<WebSocketHttpHeader>() == 32);

/// Union of `Data { pbBuffer, ulBufferLength }` and
/// `CloseStatus { pbReason, ulReasonLength, usStatus }`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WebSocketBuffer {
    pub pb_buffer: *mut u8,
    pub ul_buffer_length: ULONG,
    pub us_status: u16,
    pub _pad: u16,
}
const _: () = assert!(std::mem::size_of::<WebSocketBuffer>() == 16);

// ---------------------------------------------------------------------------
// Pure-Rust SHA-1 (FIPS 180-4) & Base64 (RFC 4648) for RFC 6455 handshake
// ---------------------------------------------------------------------------

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(super) fn compute_ws_accept(client_key: &str) -> String {
    let mut combined = Vec::with_capacity(client_key.len() + WS_GUID.len());
    combined.extend_from_slice(client_key.trim().as_bytes());
    combined.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&combined);
    base64_encode(&digest)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    unsafe {
        libc::arc4random_buf(b.as_mut_ptr() as *mut c_void, N);
    }
    b
}

// ---------------------------------------------------------------------------
// RFC 6455 Framing & Handle State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Client,
    Server,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandshakeState {
    Created,
    BeginHandshake,
    Connected,
    Aborted,
}

const MAX_WS_HEADERS: usize = 256;
const MAX_WS_HEADER_LEN: usize = 64 * 1024;
const MAX_WS_PAYLOAD_LEN: usize = 64 * 1024 * 1024;

struct PendingSend {
    wire_bytes: Vec<u8>,
    sent_offset: usize,
    in_flight: bool,
    app_context: usize,
    buffer_type: u32,
    internal: bool,
}

struct PendingRecv {
    caller_buf: Option<(*mut u8, usize)>,
    app_context: usize,
}

struct DecodedFrame {
    buffer_type: u32,
    payload: Vec<u8>,
    close_status: u16,
}

struct OwnedHeaderList {
    _strings: Vec<Vec<u8>>,
    headers: Vec<WebSocketHttpHeader>,
}

struct WebSocketSession {
    role: Role,
    state: HandshakeState,
    disable_masking: bool,
    disable_utf8_check: bool,
    recv_buf_size: usize,
    send_buf_size: usize,
    client_key: Option<String>,
    offered_subprotocols: Vec<String>,
    handshake_headers: Option<OwnedHeaderList>,

    // Send queue & RFC 6455 §5.4 outbound fragmentation state
    send_queue: VecDeque<PendingSend>,
    active_send_action: Option<usize>,
    send_frag_kind: Option<u8>,
    send_utf8_tail: Vec<u8>,

    // Receive queue & wire parser
    recv_queue: VecDeque<PendingRecv>,
    recv_staging: Vec<u8>,
    recv_wire_in_flight: bool,
    active_recv_action: Option<usize>,
    wire_in: Vec<u8>,
    decoded_frames: VecDeque<DecodedFrame>,
    active_msg_opcode: Option<u8>,
    delivered_buf: Vec<u8>,
}

// Safety: raw pointers inside PendingRecv/OwnedHeaderList belong to guest memory
// synchronized under the global session Mutex.
unsafe impl Send for WebSocketSession {}

impl WebSocketSession {
    fn new(role: Role) -> Self {
        Self {
            role,
            state: HandshakeState::Created,
            disable_masking: false,
            disable_utf8_check: false,
            recv_buf_size: 4096,
            send_buf_size: 4096,
            client_key: None,
            offered_subprotocols: Vec::new(),
            handshake_headers: None,
            send_queue: VecDeque::new(),
            active_send_action: None,
            send_frag_kind: None,
            send_utf8_tail: Vec::new(),
            recv_queue: VecDeque::new(),
            recv_staging: vec![0u8; 4096],
            recv_wire_in_flight: false,
            active_recv_action: None,
            wire_in: Vec::new(),
            decoded_frames: VecDeque::new(),
            active_msg_opcode: None,
            delivered_buf: Vec::new(),
        }
    }

    fn validate_utf8_stream(tail: &mut Vec<u8>, chunk: &[u8], fin: bool) -> Result<(), HRESULT> {
        let mut combined;
        let slice: &[u8] = if tail.is_empty() {
            chunk
        } else {
            combined = Vec::with_capacity(tail.len() + chunk.len());
            combined.extend_from_slice(tail);
            combined.extend_from_slice(chunk);
            &combined
        };
        match std::str::from_utf8(slice) {
            Ok(_) => {
                tail.clear();
                Ok(())
            }
            Err(e) => {
                if e.error_len().is_some() || fin {
                    Err(E_WEB_SOCKET_PROTOCOL_ERROR)
                } else {
                    let rem = &slice[e.valid_up_to()..];
                    tail.clear();
                    tail.extend_from_slice(rem);
                    Ok(())
                }
            }
        }
    }

    fn encode_frame(
        &mut self,
        buffer_type: u32,
        payload: &[u8],
        close_status: u16,
    ) -> Result<Vec<u8>, HRESULT> {
        let (fin, opcode, full_payload): (bool, u8, Vec<u8>) = match buffer_type {
            WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE => {
                if self.send_frag_kind == Some(0x2) {
                    return Err(E_INVALIDARG);
                }
                let mut next_tail = self.send_utf8_tail.clone();
                if !self.disable_utf8_check {
                    Self::validate_utf8_stream(&mut next_tail, payload, true)?;
                } else {
                    next_tail.clear();
                }
                let op = if self.send_frag_kind == Some(0x1) { 0x0 } else { 0x1 };
                self.send_frag_kind = None;
                self.send_utf8_tail = next_tail;
                (true, op, payload.to_vec())
            }
            WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE => {
                if self.send_frag_kind == Some(0x2) {
                    return Err(E_INVALIDARG);
                }
                let mut next_tail = self.send_utf8_tail.clone();
                if !self.disable_utf8_check {
                    Self::validate_utf8_stream(&mut next_tail, payload, false)?;
                }
                let op = if self.send_frag_kind == Some(0x1) { 0x0 } else { 0x1 };
                self.send_frag_kind = Some(0x1);
                self.send_utf8_tail = next_tail;
                (false, op, payload.to_vec())
            }
            WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE => {
                if self.send_frag_kind == Some(0x1) {
                    return Err(E_INVALIDARG);
                }
                let op = if self.send_frag_kind == Some(0x2) { 0x0 } else { 0x2 };
                self.send_frag_kind = None;
                (true, op, payload.to_vec())
            }
            WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE => {
                if self.send_frag_kind == Some(0x1) {
                    return Err(E_INVALIDARG);
                }
                let op = if self.send_frag_kind == Some(0x2) { 0x0 } else { 0x2 };
                self.send_frag_kind = Some(0x2);
                (false, op, payload.to_vec())
            }
            WEB_SOCKET_CLOSE_BUFFER_TYPE => {
                let mut v = Vec::with_capacity(2 + payload.len());
                if close_status != 0 || !payload.is_empty() {
                    let code = if close_status == 0 { 1000 } else { close_status };
                    v.extend_from_slice(&code.to_be_bytes());
                    v.extend_from_slice(payload);
                }
                if v.len() > 125 {
                    return Err(E_INVALIDARG);
                }
                (true, 0x8, v)
            }
            WEB_SOCKET_PING_PONG_BUFFER_TYPE => {
                if payload.len() > 125 {
                    return Err(E_INVALIDARG);
                }
                (true, 0x9, payload.to_vec())
            }
            WEB_SOCKET_UNSOLICITED_PONG_BUFFER_TYPE => {
                if payload.len() > 125 {
                    return Err(E_INVALIDARG);
                }
                (true, 0xA, payload.to_vec())
            }
            _ => return Err(E_INVALIDARG),
        };

        let masked = self.role == Role::Client && !self.disable_masking;
        let mut frame = Vec::with_capacity(14 + full_payload.len());
        frame.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0F));

        let mask_bit = if masked { 0x80u8 } else { 0u8 };
        let plen = full_payload.len();
        if plen <= 125 {
            frame.push(mask_bit | (plen as u8));
        } else if plen <= 65535 {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(plen as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(plen as u64).to_be_bytes());
        }

        if masked {
            let mask_key = random_bytes::<4>();
            frame.extend_from_slice(&mask_key);
            for (i, &b) in full_payload.iter().enumerate() {
                frame.push(b ^ mask_key[i & 3]);
            }
        } else {
            frame.extend_from_slice(&full_payload);
        }
        Ok(frame)
    }

    fn parse_wire_frames(&mut self) -> Result<(), HRESULT> {
        loop {
            if self.wire_in.len() < 2 {
                return Ok(());
            }
            let b0 = self.wire_in[0];
            let b1 = self.wire_in[1];
            let fin = (b0 & 0x80) != 0;
            let rsv = b0 & 0x70;
            if rsv != 0 {
                return Err(E_WEB_SOCKET_PROTOCOL_ERROR);
            }
            let opcode = b0 & 0x0F;
            let masked = (b1 & 0x80) != 0;
            let len7 = (b1 & 0x7F) as usize;

            let mut off = 2usize;
            let payload_len: usize = if len7 <= 125 {
                len7
            } else if len7 == 126 {
                if self.wire_in.len() < off + 2 {
                    return Ok(());
                }
                let n = u16::from_be_bytes([self.wire_in[off], self.wire_in[off + 1]]) as usize;
                off += 2;
                n
            } else {
                if self.wire_in.len() < off + 8 {
                    return Ok(());
                }
                let n = u64::from_be_bytes([
                    self.wire_in[off],
                    self.wire_in[off + 1],
                    self.wire_in[off + 2],
                    self.wire_in[off + 3],
                    self.wire_in[off + 4],
                    self.wire_in[off + 5],
                    self.wire_in[off + 6],
                    self.wire_in[off + 7],
                ]);
                off += 8;
                if n > 64 * 1024 * 1024 {
                    return Err(E_WEB_SOCKET_PROTOCOL_ERROR);
                }
                n as usize
            };

            let mask_key = if masked {
                if self.wire_in.len() < off + 4 {
                    return Ok(());
                }
                let k = [
                    self.wire_in[off],
                    self.wire_in[off + 1],
                    self.wire_in[off + 2],
                    self.wire_in[off + 3],
                ];
                off += 4;
                Some(k)
            } else {
                None
            };

            if self.wire_in.len() < off + payload_len {
                return Ok(());
            }

            let mut payload = self.wire_in[off..off + payload_len].to_vec();
            self.wire_in.drain(..off + payload_len);

            if let Some(k) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= k[i & 3];
                }
            }

            match opcode {
                0x1 => {
                    if !fin {
                        self.active_msg_opcode = Some(0x1);
                    } else {
                        self.active_msg_opcode = None;
                        if !self.disable_utf8_check && std::str::from_utf8(&payload).is_err() {
                            return Err(E_WEB_SOCKET_PROTOCOL_ERROR);
                        }
                    }
                    self.decoded_frames.push_back(DecodedFrame {
                        buffer_type: if fin {
                            WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE
                        } else {
                            WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE
                        },
                        payload,
                        close_status: 0,
                    });
                }
                0x2 => {
                    if !fin {
                        self.active_msg_opcode = Some(0x2);
                    } else {
                        self.active_msg_opcode = None;
                    }
                    self.decoded_frames.push_back(DecodedFrame {
                        buffer_type: if fin {
                            WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE
                        } else {
                            WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE
                        },
                        payload,
                        close_status: 0,
                    });
                }
                0x0 => {
                    let kind = self.active_msg_opcode.unwrap_or(0x2);
                    if fin {
                        self.active_msg_opcode = None;
                    }
                    let bt = match (kind, fin) {
                        (0x1, true) => WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                        (0x1, false) => WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE,
                        (_, true) => WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE,
                        (_, false) => WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE,
                    };
                    self.decoded_frames.push_back(DecodedFrame {
                        buffer_type: bt,
                        payload,
                        close_status: 0,
                    });
                }
                0x8 => {
                    let (status, reason) = if payload.len() >= 2 {
                        let code = u16::from_be_bytes([payload[0], payload[1]]);
                        (code, payload[2..].to_vec())
                    } else {
                        (1005, Vec::new())
                    };
                    self.decoded_frames.push_back(DecodedFrame {
                        buffer_type: WEB_SOCKET_CLOSE_BUFFER_TYPE,
                        payload: reason,
                        close_status: status,
                    });
                }
                0x9 => {
                    // RFC 6455: automatically queue internal Pong response for incoming Ping
                    // without emitting a spurious application SEND_COMPLETE callback.
                    if let Ok(pong_wire) =
                        self.encode_frame(WEB_SOCKET_UNSOLICITED_PONG_BUFFER_TYPE, &payload, 0)
                    {
                        self.send_queue.push_back(PendingSend {
                            wire_bytes: pong_wire,
                            sent_offset: 0,
                            in_flight: false,
                            app_context: 0,
                            buffer_type: WEB_SOCKET_UNSOLICITED_PONG_BUFFER_TYPE,
                            internal: true,
                        });
                    }
                }
                0xA => {
                    // Unsolicited Pong: ignore cleanly.
                }
                _ => return Err(E_WEB_SOCKET_PROTOCOL_ERROR),
            }
        }
    }
}

static NEXT_WS_HANDLE: AtomicUsize = AtomicUsize::new(0x5753_0001);
static NEXT_ACTION_CTX: AtomicUsize = AtomicUsize::new(0x4143_0001);

fn sessions() -> &'static Mutex<HashMap<usize, WebSocketSession>> {
    static MAP: OnceLock<Mutex<HashMap<usize, WebSocketSession>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn apply_properties(
    sess: &mut WebSocketSession,
    properties: *const WebSocketProperty,
    count: ULONG,
) -> HRESULT {
    if count > 0 && properties.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..count as usize {
        let p = std::ptr::read_unaligned(properties.add(i));
        if p.pv_value.is_null() {
            return E_INVALIDARG;
        }
        match p.prop_type {
            WEB_SOCKET_RECEIVE_BUFFER_SIZE_PROPERTY_TYPE if p.ul_value_size == 4 => {
                let sz = std::ptr::read_unaligned(p.pv_value as *const u32) as usize;
                sess.recv_buf_size = sz.clamp(256, 16 * 1024 * 1024);
                sess.recv_staging.resize(sess.recv_buf_size, 0);
            }
            WEB_SOCKET_SEND_BUFFER_SIZE_PROPERTY_TYPE if p.ul_value_size == 4 => {
                let sz = std::ptr::read_unaligned(p.pv_value as *const u32) as usize;
                sess.send_buf_size = sz.clamp(256, 16 * 1024 * 1024);
            }
            WEB_SOCKET_DISABLE_MASKING_PROPERTY_TYPE if p.ul_value_size == 4 => {
                let v = std::ptr::read_unaligned(p.pv_value as *const BOOL);
                sess.disable_masking = v != 0;
            }
            WEB_SOCKET_DISABLE_UTF8_VERIFICATION_PROPERTY_TYPE if p.ul_value_size == 4 => {
                let v = std::ptr::read_unaligned(p.pv_value as *const BOOL);
                sess.disable_utf8_check = v != 0;
            }
            WEB_SOCKET_ALLOCATED_BUFFER_PROPERTY_TYPE
            | WEB_SOCKET_KEEPALIVE_INTERVAL_PROPERTY_TYPE => {}
            _ => return E_INVALIDARG,
        }
    }
    S_OK
}

fn build_owned_headers(pairs: Vec<(String, String)>) -> OwnedHeaderList {
    let mut strings: Vec<Vec<u8>> = Vec::with_capacity(pairs.len() * 2);
    for (k, v) in &pairs {
        let mut kb = k.as_bytes().to_vec();
        kb.push(0);
        let mut vb = v.as_bytes().to_vec();
        vb.push(0);
        strings.push(kb);
        strings.push(vb);
    }
    let mut headers = Vec::with_capacity(pairs.len());
    for i in 0..pairs.len() {
        let k_vec = &mut strings[i * 2];
        let k_ptr = k_vec.as_mut_ptr();
        let k_len = (k_vec.len() - 1) as ULONG;
        let v_vec = &mut strings[i * 2 + 1];
        let v_ptr = v_vec.as_mut_ptr();
        let v_len = (v_vec.len() - 1) as ULONG;
        headers.push(WebSocketHttpHeader {
            pc_name: k_ptr,
            ul_name_length: k_len,
            _pad0: 0,
            pc_value: v_ptr,
            ul_value_length: v_len,
            _pad1: 0,
        });
    }
    OwnedHeaderList {
        _strings: strings,
        headers,
    }
}

unsafe fn read_headers(
    headers: *const WebSocketHttpHeader,
    count: ULONG,
) -> Result<Vec<(String, String)>, HRESULT> {
    if count > 0 && headers.is_null() {
        return Err(E_INVALIDARG);
    }
    if (count as usize) > MAX_WS_HEADERS {
        return Err(E_INVALIDARG);
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let h = std::ptr::read_unaligned(headers.add(i));
        if h.pc_name.is_null() || h.pc_value.is_null() {
            return Err(E_INVALIDARG);
        }
        if (h.ul_name_length as usize) > MAX_WS_HEADER_LEN
            || (h.ul_value_length as usize) > MAX_WS_HEADER_LEN
        {
            return Err(E_INVALIDARG);
        }
        let mut k = vec![0u8; h.ul_name_length as usize];
        if !k.is_empty() {
            std::ptr::copy_nonoverlapping(h.pc_name, k.as_mut_ptr(), k.len());
        }
        let mut v = vec![0u8; h.ul_value_length as usize];
        if !v.is_empty() {
            std::ptr::copy_nonoverlapping(h.pc_value, v.as_mut_ptr(), v.len());
        }
        out.push((
            String::from_utf8_lossy(&k).into_owned(),
            String::from_utf8_lossy(&v).into_owned(),
        ));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Exported websocket.dll functions (all 13 from websocket.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WebSocketCreateClientHandle(
    p_properties: *const WebSocketProperty,
    ul_property_count: ULONG,
    ph_web_socket: *mut LPVOID,
) -> HRESULT {
    if ph_web_socket.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ph_web_socket, std::ptr::null_mut());
    let mut sess = WebSocketSession::new(Role::Client);
    let hr = apply_properties(&mut sess, p_properties, ul_property_count);
    if hr != S_OK {
        return hr;
    }
    let h = NEXT_WS_HANDLE.fetch_add(4, Ordering::Relaxed);
    sessions().lock().unwrap_or_else(|e| e.into_inner()).insert(h, sess);
    std::ptr::write_unaligned(ph_web_socket, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WebSocketCreateServerHandle(
    p_properties: *const WebSocketProperty,
    ul_property_count: ULONG,
    ph_web_socket: *mut LPVOID,
) -> HRESULT {
    if ph_web_socket.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ph_web_socket, std::ptr::null_mut());
    let mut sess = WebSocketSession::new(Role::Server);
    let hr = apply_properties(&mut sess, p_properties, ul_property_count);
    if hr != S_OK {
        return hr;
    }
    let h = NEXT_WS_HANDLE.fetch_add(4, Ordering::Relaxed);
    sessions().lock().unwrap_or_else(|e| e.into_inner()).insert(h, sess);
    std::ptr::write_unaligned(ph_web_socket, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WebSocketDeleteHandle(h_web_socket: LPVOID) {
    if h_web_socket.is_null() {
        return;
    }
    sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(h_web_socket as usize));
}

pub unsafe extern "win64" fn WebSocketAbortHandle(h_web_socket: LPVOID) {
    if h_web_socket.is_null() {
        return;
    }
    if let Some(sess) = sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&(h_web_socket as usize))
    {
        sess.state = HandshakeState::Aborted;
        sess.send_queue.clear();
        sess.recv_queue.clear();
    }
}

pub unsafe extern "win64" fn WebSocketGetGlobalProperty(
    prop_type: u32,
    pv_value: LPVOID,
    ul_size: *mut ULONG,
) -> HRESULT {
    if ul_size.is_null() {
        return E_INVALIDARG;
    }
    match prop_type {
        WEB_SOCKET_SUPPORTED_VERSIONS_PROPERTY_TYPE => {
            let cap = std::ptr::read_unaligned(ul_size);
            std::ptr::write_unaligned(ul_size, 4);
            if pv_value.is_null() || cap < 4 {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(pv_value as *mut u32, 13u32);
            S_OK
        }
        WEB_SOCKET_KEEPALIVE_INTERVAL_PROPERTY_TYPE => {
            let cap = std::ptr::read_unaligned(ul_size);
            std::ptr::write_unaligned(ul_size, 4);
            if pv_value.is_null() || cap < 4 {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(pv_value as *mut u32, 30_000u32);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WebSocketBeginClientHandshake(
    h_web_socket: LPVOID,
    psz_subprotocols: *const *const u8,
    ul_subprotocol_count: ULONG,
    psz_extensions: *const *const u8,
    ul_extension_count: ULONG,
    p_initial_headers: *const WebSocketHttpHeader,
    ul_initial_header_count: ULONG,
    p_additional_headers: *mut *mut WebSocketHttpHeader,
    pul_additional_header_count: *mut ULONG,
) -> HRESULT {
    if h_web_socket.is_null() || p_additional_headers.is_null() || pul_additional_header_count.is_null() {
        return E_INVALIDARG;
    }
    // Validate caller's initial headers, but do not duplicate them into `pAdditionalHeaders`.
    let _init_headers = match read_headers(p_initial_headers, ul_initial_header_count) {
        Ok(h) => h,
        Err(hr) => return hr,
    };

    if (ul_subprotocol_count > 0 && psz_subprotocols.is_null())
        || (ul_subprotocol_count as usize) > MAX_WS_HEADERS
    {
        return E_INVALIDARG;
    }
    let mut subprotos = Vec::with_capacity(ul_subprotocol_count as usize);
    for i in 0..ul_subprotocol_count as usize {
        let p = std::ptr::read_unaligned(psz_subprotocols.add(i));
        if p.is_null() {
            return E_INVALIDARG;
        }
        subprotos.push(crate::strings::read_ansi_z(p, 256));
    }

    if (ul_extension_count > 0 && psz_extensions.is_null())
        || (ul_extension_count as usize) > MAX_WS_HEADERS
    {
        return E_INVALIDARG;
    }
    let mut exts = Vec::with_capacity(ul_extension_count as usize);
    for i in 0..ul_extension_count as usize {
        let p = std::ptr::read_unaligned(psz_extensions.add(i));
        if p.is_null() {
            return E_INVALIDARG;
        }
        exts.push(crate::strings::read_ansi_z(p, 256));
    }

    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.role != Role::Client || sess.state != HandshakeState::Created {
        return E_INVALIDARG;
    }

    let nonce = random_bytes::<16>();
    let key = base64_encode(&nonce);
    sess.client_key = Some(key.clone());
    sess.offered_subprotocols = subprotos.clone();

    let mut out_pairs: Vec<(String, String)> = Vec::with_capacity(6);
    out_pairs.push(("Connection".to_string(), "Upgrade".to_string()));
    out_pairs.push(("Upgrade".to_string(), "websocket".to_string()));
    out_pairs.push(("Sec-WebSocket-Key".to_string(), key));
    out_pairs.push(("Sec-WebSocket-Version".to_string(), "13".to_string()));
    if !subprotos.is_empty() {
        out_pairs.push(("Sec-WebSocket-Protocol".to_string(), subprotos.join(", ")));
    }
    if !exts.is_empty() {
        out_pairs.push(("Sec-WebSocket-Extensions".to_string(), exts.join(", ")));
    }

    let mut owned = build_owned_headers(out_pairs);
    let ptr = owned.headers.as_mut_ptr();
    let count = owned.headers.len() as ULONG;
    sess.handshake_headers = Some(owned);
    sess.state = HandshakeState::BeginHandshake;

    std::ptr::write_unaligned(p_additional_headers, ptr);
    std::ptr::write_unaligned(pul_additional_header_count, count);
    S_OK
}

pub unsafe extern "win64" fn WebSocketEndClientHandshake(
    h_web_socket: LPVOID,
    p_response_headers: *const WebSocketHttpHeader,
    ul_response_header_count: ULONG,
    pul_selected_extensions: *mut ULONG,
    pul_selected_extension_count: *mut ULONG,
    pul_selected_subprotocol: *mut ULONG,
) -> HRESULT {
    if h_web_socket.is_null() {
        return E_INVALIDARG;
    }
    let resp_headers = match read_headers(p_response_headers, ul_response_header_count) {
        Ok(h) => h,
        Err(hr) => return hr,
    };

    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.role != Role::Client || sess.state != HandshakeState::BeginHandshake {
        return E_INVALIDARG;
    }
    let Some(ref key) = sess.client_key else {
        return E_FAIL;
    };

    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut accept_val: Option<String> = None;
    let mut chosen_proto: Option<String> = None;

    for (k, v) in &resp_headers {
        if k.eq_ignore_ascii_case("upgrade") && v.eq_ignore_ascii_case("websocket") {
            has_upgrade = true;
        } else if k.eq_ignore_ascii_case("connection")
            && v.to_ascii_lowercase().contains("upgrade")
        {
            has_connection = true;
        } else if k.eq_ignore_ascii_case("sec-websocket-accept") {
            accept_val = Some(v.trim().to_string());
        } else if k.eq_ignore_ascii_case("sec-websocket-protocol") {
            chosen_proto = Some(v.trim().to_string());
        }
    }

    let expected = compute_ws_accept(key);
    if !has_upgrade || !has_connection || accept_val.as_deref() != Some(expected.as_str()) {
        return E_WEB_SOCKET_INVALID_HEADER;
    }

    if let Some(proto) = chosen_proto {
        if let Some(idx) = sess
            .offered_subprotocols
            .iter()
            .position(|p| p.eq_ignore_ascii_case(&proto))
        {
            if !pul_selected_subprotocol.is_null() {
                std::ptr::write_unaligned(pul_selected_subprotocol, idx as ULONG);
            }
        } else {
            return E_WEB_SOCKET_INVALID_HEADER;
        }
    }

    if !pul_selected_extension_count.is_null() {
        std::ptr::write_unaligned(pul_selected_extension_count, 0);
    }
    let _ = pul_selected_extensions;
    sess.handshake_headers = None;
    sess.state = HandshakeState::Connected;
    S_OK
}

pub unsafe extern "win64" fn WebSocketBeginServerHandshake(
    h_web_socket: LPVOID,
    psz_subprotocol_selected: *const u8,
    _psz_extension_selected: *const *const u8,
    _ul_extension_selected_count: ULONG,
    p_request_headers: *const WebSocketHttpHeader,
    ul_request_header_count: ULONG,
    p_response_headers: *mut *mut WebSocketHttpHeader,
    pul_response_header_count: *mut ULONG,
) -> HRESULT {
    if h_web_socket.is_null() || p_response_headers.is_null() || pul_response_header_count.is_null() {
        return E_INVALIDARG;
    }
    let req_headers = match read_headers(p_request_headers, ul_request_header_count) {
        Ok(h) => h,
        Err(hr) => return hr,
    };

    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut version_ok = false;
    let mut key_val: Option<String> = None;

    for (k, v) in &req_headers {
        if k.eq_ignore_ascii_case("upgrade") && v.eq_ignore_ascii_case("websocket") {
            has_upgrade = true;
        } else if k.eq_ignore_ascii_case("connection")
            && v.to_ascii_lowercase().contains("upgrade")
        {
            has_connection = true;
        } else if k.eq_ignore_ascii_case("sec-websocket-version") && v.trim() == "13" {
            version_ok = true;
        } else if k.eq_ignore_ascii_case("sec-websocket-key") {
            key_val = Some(v.trim().to_string());
        }
    }
    let Some(client_key) = key_val else {
        return E_WEB_SOCKET_INVALID_HEADER;
    };
    if !has_upgrade || !has_connection || !version_ok || client_key.is_empty() {
        return E_WEB_SOCKET_INVALID_HEADER;
    }

    let accept = compute_ws_accept(&client_key);
    let mut out_pairs = vec![
        ("Upgrade".to_string(), "websocket".to_string()),
        ("Connection".to_string(), "Upgrade".to_string()),
        ("Sec-WebSocket-Accept".to_string(), accept),
    ];
    if !psz_subprotocol_selected.is_null() {
        let sub = crate::strings::read_ansi_z(psz_subprotocol_selected, 256);
        if !sub.is_empty() {
            out_pairs.push(("Sec-WebSocket-Protocol".to_string(), sub));
        }
    }

    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.role != Role::Server || sess.state != HandshakeState::Created {
        return E_INVALIDARG;
    }

    let mut owned = build_owned_headers(out_pairs);
    let ptr = owned.headers.as_mut_ptr();
    let count = owned.headers.len() as ULONG;
    sess.handshake_headers = Some(owned);
    sess.state = HandshakeState::BeginHandshake;

    std::ptr::write_unaligned(p_response_headers, ptr);
    std::ptr::write_unaligned(pul_response_header_count, count);
    S_OK
}

pub unsafe extern "win64" fn WebSocketEndServerHandshake(h_web_socket: LPVOID) -> HRESULT {
    if h_web_socket.is_null() {
        return E_INVALIDARG;
    }
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.role != Role::Server || sess.state != HandshakeState::BeginHandshake {
        return E_INVALIDARG;
    }
    sess.handshake_headers = None;
    sess.state = HandshakeState::Connected;
    S_OK
}

pub unsafe extern "win64" fn WebSocketSend(
    h_web_socket: LPVOID,
    buffer_type: u32,
    p_buffer: *const WebSocketBuffer,
    context: LPVOID,
) -> HRESULT {
    if h_web_socket.is_null() {
        return E_INVALIDARG;
    }
    let (payload, close_status) = if !p_buffer.is_null() {
        let b = std::ptr::read_unaligned(p_buffer);
        let len = b.ul_buffer_length as usize;
        if len > MAX_WS_PAYLOAD_LEN {
            return E_OUTOFMEMORY;
        }
        let mut data = Vec::new();
        if len > 0 {
            if b.pb_buffer.is_null() {
                return E_INVALIDARG;
            }
            data.resize(len, 0);
            std::ptr::copy_nonoverlapping(b.pb_buffer, data.as_mut_ptr(), len);
        }
        (data, b.us_status)
    } else {
        (Vec::new(), 0)
    };

    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.state == HandshakeState::Aborted {
        return E_WEB_SOCKET_ABORTED;
    }
    if sess.state != HandshakeState::Connected {
        return E_INVALIDARG;
    }

    let wire = match sess.encode_frame(buffer_type, &payload, close_status) {
        Ok(w) => w,
        Err(hr) => return hr,
    };
    sess.send_queue.push_back(PendingSend {
        wire_bytes: wire,
        sent_offset: 0,
        in_flight: false,
        app_context: context as usize,
        buffer_type,
        internal: false,
    });
    S_OK
}

pub unsafe extern "win64" fn WebSocketReceive(
    h_web_socket: LPVOID,
    p_buffer: *const WebSocketBuffer,
    pv_context: LPVOID,
) -> HRESULT {
    if h_web_socket.is_null() {
        return E_INVALIDARG;
    }
    let caller_buf = if !p_buffer.is_null() {
        let b = std::ptr::read_unaligned(p_buffer);
        if b.pb_buffer.is_null() || b.ul_buffer_length == 0 {
            return E_INVALIDARG;
        }
        Some((b.pb_buffer, b.ul_buffer_length as usize))
    } else {
        None
    };

    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.state == HandshakeState::Aborted {
        return E_WEB_SOCKET_ABORTED;
    }
    if sess.state != HandshakeState::Connected {
        return E_INVALIDARG;
    }
    sess.recv_queue.push_back(PendingRecv {
        caller_buf,
        app_context: pv_context as usize,
    });
    S_OK
}

pub unsafe extern "win64" fn WebSocketGetAction(
    h_web_socket: LPVOID,
    e_action_queue: u32,
    p_data_buffers: *mut WebSocketBuffer,
    pul_data_buffer_count: *mut ULONG,
    p_action: *mut u32,
    p_buffer_type: *mut u32,
    pv_application_context: *mut LPVOID,
    pv_action_context: *mut LPVOID,
) -> HRESULT {
    if h_web_socket.is_null()
        || pul_data_buffer_count.is_null()
        || p_action.is_null()
        || pv_action_context.is_null()
    {
        return E_INVALIDARG;
    }
    let max_bufs = std::ptr::read_unaligned(pul_data_buffer_count);
    std::ptr::write_unaligned(p_action, WEB_SOCKET_NO_ACTION);
    std::ptr::write_unaligned(pul_data_buffer_count, 0);
    std::ptr::write_unaligned(pv_action_context, std::ptr::null_mut());
    if !pv_application_context.is_null() {
        std::ptr::write_unaligned(pv_application_context, std::ptr::null_mut());
    }

    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return E_INVALIDARG;
    };
    if sess.state == HandshakeState::Aborted {
        return E_WEB_SOCKET_ABORTED;
    }

    let check_send = (e_action_queue & WEB_SOCKET_SEND_ACTION_QUEUE) != 0;
    let check_recv = (e_action_queue & WEB_SOCKET_RECEIVE_ACTION_QUEUE) != 0;

    if check_send && sess.active_send_action.is_none() {
        while sess
            .send_queue
            .front()
            .is_some_and(|f| f.internal && f.sent_offset >= f.wire_bytes.len())
        {
            sess.send_queue.pop_front();
        }
        if let Some(front) = sess.send_queue.front_mut() {
            let act_ctx = NEXT_ACTION_CTX.fetch_add(2, Ordering::Relaxed) | 1; // odd = send
            if front.sent_offset < front.wire_bytes.len() {
                if max_bufs < 1 || p_data_buffers.is_null() {
                    return E_INVALIDARG;
                }
                let rem = front.wire_bytes.len() - front.sent_offset;
                let ptr = front.wire_bytes.as_mut_ptr().add(front.sent_offset);
                std::ptr::write_unaligned(
                    p_data_buffers,
                    WebSocketBuffer {
                        pb_buffer: ptr,
                        ul_buffer_length: rem as ULONG,
                        us_status: 0,
                        _pad: 0,
                    },
                );
                std::ptr::write_unaligned(pul_data_buffer_count, 1);
                std::ptr::write_unaligned(p_action, WEB_SOCKET_SEND_TO_NETWORK_ACTION);
                if !p_buffer_type.is_null() {
                    std::ptr::write_unaligned(p_buffer_type, front.buffer_type);
                }
                if !pv_application_context.is_null() {
                    std::ptr::write_unaligned(pv_application_context, front.app_context as LPVOID);
                }
                std::ptr::write_unaligned(pv_action_context, act_ctx as LPVOID);
                front.in_flight = true;
                sess.active_send_action = Some(act_ctx);
                return S_OK;
            } else {
                // Wire bytes fully sent -> indicate send complete (user-initiated sends only).
                std::ptr::write_unaligned(p_action, WEB_SOCKET_INDICATE_SEND_COMPLETE_ACTION);
                if !p_buffer_type.is_null() {
                    std::ptr::write_unaligned(p_buffer_type, front.buffer_type);
                }
                if !pv_application_context.is_null() {
                    std::ptr::write_unaligned(pv_application_context, front.app_context as LPVOID);
                }
                std::ptr::write_unaligned(pv_action_context, act_ctx as LPVOID);
                sess.active_send_action = Some(act_ctx);
                return S_OK;
            }
        }
    }

    if check_recv && sess.active_recv_action.is_none() && !sess.recv_queue.is_empty() {
        let act_ctx = NEXT_ACTION_CTX.fetch_add(2, Ordering::Relaxed) & !1usize; // even = recv
        if let Some(mut frame) = sess.decoded_frames.pop_front() {
            let req = sess.recv_queue.pop_front().unwrap();
            let mut delivered_type = frame.buffer_type;
            let (out_ptr, out_len) = if let Some((dst, cap)) = req.caller_buf {
                if frame.payload.len() > cap {
                    if cap > 0 {
                        std::ptr::copy_nonoverlapping(frame.payload.as_ptr(), dst, cap);
                    }
                    let remainder = frame.payload.split_off(cap);
                    let orig_type = frame.buffer_type;
                    delivered_type = match orig_type {
                        WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE => WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE,
                        WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE => WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE,
                        other => other,
                    };
                    sess.decoded_frames.push_front(DecodedFrame {
                        buffer_type: orig_type,
                        payload: remainder,
                        close_status: frame.close_status,
                    });
                    (dst, cap)
                } else {
                    let n = frame.payload.len();
                    if n > 0 {
                        std::ptr::copy_nonoverlapping(frame.payload.as_ptr(), dst, n);
                    }
                    (dst, n)
                }
            } else {
                sess.delivered_buf = frame.payload;
                (sess.delivered_buf.as_mut_ptr(), sess.delivered_buf.len())
            };
            if max_bufs >= 1 && !p_data_buffers.is_null() {
                std::ptr::write_unaligned(
                    p_data_buffers,
                    WebSocketBuffer {
                        pb_buffer: out_ptr,
                        ul_buffer_length: out_len as ULONG,
                        us_status: frame.close_status,
                        _pad: 0,
                    },
                );
                std::ptr::write_unaligned(pul_data_buffer_count, 1);
            }
            std::ptr::write_unaligned(p_action, WEB_SOCKET_INDICATE_RECEIVE_COMPLETE_ACTION);
            if !p_buffer_type.is_null() {
                std::ptr::write_unaligned(p_buffer_type, delivered_type);
            }
            if !pv_application_context.is_null() {
                std::ptr::write_unaligned(pv_application_context, req.app_context as LPVOID);
            }
            std::ptr::write_unaligned(pv_action_context, act_ctx as LPVOID);
            sess.active_recv_action = Some(act_ctx);
            sess.recv_wire_in_flight = false;
            return S_OK;
        }

        // Need raw bytes from the network!
        if max_bufs < 1 || p_data_buffers.is_null() {
            return E_INVALIDARG;
        }
        let ptr = sess.recv_staging.as_mut_ptr();
        let cap = sess.recv_staging.len() as ULONG;
        std::ptr::write_unaligned(
            p_data_buffers,
            WebSocketBuffer {
                pb_buffer: ptr,
                ul_buffer_length: cap,
                us_status: 0,
                _pad: 0,
            },
        );
        std::ptr::write_unaligned(pul_data_buffer_count, 1);
        std::ptr::write_unaligned(p_action, WEB_SOCKET_RECEIVE_FROM_NETWORK_ACTION);
        std::ptr::write_unaligned(pv_action_context, act_ctx as LPVOID);
        sess.active_recv_action = Some(act_ctx);
        sess.recv_wire_in_flight = true;
        return S_OK;
    }

    S_OK
}

pub unsafe extern "win64" fn WebSocketCompleteAction(
    h_web_socket: LPVOID,
    pv_action_context: LPVOID,
    ul_bytes_transferred: ULONG,
) {
    if h_web_socket.is_null() || pv_action_context.is_null() {
        return;
    }
    let ctx = pv_action_context as usize;
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(h_web_socket as usize)) else {
        return;
    };

    if sess.active_send_action == Some(ctx) {
        sess.active_send_action = None;
        let pop_internal = if let Some(front) = sess.send_queue.front_mut() {
            if front.in_flight {
                front.sent_offset = (front.sent_offset + ul_bytes_transferred as usize)
                    .min(front.wire_bytes.len());
                front.in_flight = false;
                front.internal && front.sent_offset >= front.wire_bytes.len()
            } else {
                // Completed INDICATE_SEND_COMPLETE
                true
            }
        } else {
            false
        };
        if pop_internal {
            sess.send_queue.pop_front();
        }
        return;
    }

    if sess.active_recv_action == Some(ctx) {
        sess.active_recv_action = None;
        if sess.recv_wire_in_flight {
            sess.recv_wire_in_flight = false;
            let n = (ul_bytes_transferred as usize).min(sess.recv_staging.len());
            if n > 0 {
                sess.wire_in.extend_from_slice(&sess.recv_staging[..n]);
                if sess.parse_wire_frames().is_err() {
                    sess.state = HandshakeState::Aborted;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_sha1_accept_vector() {
        // Canonical RFC 6455 Section 1.3 test vector.
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn client_server_handshake_and_masked_frame_roundtrip() {
        unsafe {
            let mut supported_ver = 0u32;
            let mut ver_sz = 4u32;
            assert_eq!(
                WebSocketGetGlobalProperty(
                    WEB_SOCKET_SUPPORTED_VERSIONS_PROPERTY_TYPE,
                    &mut supported_ver as *mut u32 as LPVOID,
                    &mut ver_sz,
                ),
                S_OK
            );
            assert_eq!(supported_ver, 13);

            let mut cli: LPVOID = std::ptr::null_mut();
            let mut srv: LPVOID = std::ptr::null_mut();
            assert_eq!(WebSocketCreateClientHandle(std::ptr::null(), 0, &mut cli), S_OK);
            assert_eq!(WebSocketCreateServerHandle(std::ptr::null(), 0, &mut srv), S_OK);

            // 1. Client begins handshake -> produces Sec-WebSocket-Key etc.
            let sub = b"chat\0";
            let subs = [sub.as_ptr()];
            let mut req_hdrs: *mut WebSocketHttpHeader = std::ptr::null_mut();
            let mut req_cnt: ULONG = 0;
            assert_eq!(
                WebSocketBeginClientHandshake(
                    cli,
                    subs.as_ptr(),
                    1,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &mut req_hdrs,
                    &mut req_cnt,
                ),
                S_OK
            );
            assert!(req_cnt >= 5);

            // 2. Server consumes client's headers -> computes SHA-1 Sec-WebSocket-Accept.
            let mut resp_hdrs: *mut WebSocketHttpHeader = std::ptr::null_mut();
            let mut resp_cnt: ULONG = 0;
            assert_eq!(
                WebSocketBeginServerHandshake(
                    srv,
                    sub.as_ptr(),
                    std::ptr::null(),
                    0,
                    req_hdrs,
                    req_cnt,
                    &mut resp_hdrs,
                    &mut resp_cnt,
                ),
                S_OK
            );
            // 3. Client verifies server's Sec-WebSocket-Accept & selected subprotocol
            //    while server's response headers are still alive (before WebSocketEndServerHandshake).
            let mut sel_sub = u32::MAX;
            assert_eq!(
                WebSocketEndClientHandshake(
                    cli,
                    resp_hdrs,
                    resp_cnt,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut sel_sub,
                ),
                S_OK
            );
            assert_eq!(sel_sub, 0);
            assert_eq!(WebSocketEndServerHandshake(srv), S_OK);

            // 4. Client sends masked UTF-8 message.
            let mut msg = b"Hello RFC 6455!".to_vec();
            let sbuf = WebSocketBuffer {
                pb_buffer: msg.as_mut_ptr(),
                ul_buffer_length: msg.len() as ULONG,
                us_status: 0,
                _pad: 0,
            };
            assert_eq!(
                WebSocketSend(cli, WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE, &sbuf, 0xCAFE as LPVOID),
                S_OK
            );

            // Pull SEND_TO_NETWORK wire frame from client.
            let mut out_buf = WebSocketBuffer {
                pb_buffer: std::ptr::null_mut(),
                ul_buffer_length: 0,
                us_status: 0,
                _pad: 0,
            };
            let mut buf_cnt = 1u32;
            let mut action = 0u32;
            let mut btype = 0u32;
            let mut app_ctx: LPVOID = std::ptr::null_mut();
            let mut act_ctx: LPVOID = std::ptr::null_mut();
            assert_eq!(
                WebSocketGetAction(
                    cli,
                    WEB_SOCKET_SEND_ACTION_QUEUE,
                    &mut out_buf,
                    &mut buf_cnt,
                    &mut action,
                    &mut btype,
                    &mut app_ctx,
                    &mut act_ctx,
                ),
                S_OK
            );
            assert_eq!(action, WEB_SOCKET_SEND_TO_NETWORK_ACTION);
            let wire_frame = std::slice::from_raw_parts(
                out_buf.pb_buffer,
                out_buf.ul_buffer_length as usize,
            )
            .to_vec();
            // Verify FIN=1, opcode=1 (text), MASK=1!
            assert_eq!(wire_frame[0], 0x81);
            assert_eq!(wire_frame[1] & 0x80, 0x80);
            WebSocketCompleteAction(cli, act_ctx, wire_frame.len() as ULONG);

            // Complete send indication.
            buf_cnt = 1;
            assert_eq!(
                WebSocketGetAction(
                    cli,
                    WEB_SOCKET_SEND_ACTION_QUEUE,
                    &mut out_buf,
                    &mut buf_cnt,
                    &mut action,
                    &mut btype,
                    &mut app_ctx,
                    &mut act_ctx,
                ),
                S_OK
            );
            assert_eq!(action, WEB_SOCKET_INDICATE_SEND_COMPLETE_ACTION);
            assert_eq!(app_ctx as usize, 0xCAFE);
            WebSocketCompleteAction(cli, act_ctx, 0);

            // 5. Server receives wire frame, unmasks, and delivers plaintext!
            let mut rx_dst = [0u8; 64];
            let rbuf = WebSocketBuffer {
                pb_buffer: rx_dst.as_mut_ptr(),
                ul_buffer_length: rx_dst.len() as ULONG,
                us_status: 0,
                _pad: 0,
            };
            assert_eq!(WebSocketReceive(srv, &rbuf, 0xBEEF as LPVOID), S_OK);

            buf_cnt = 1;
            assert_eq!(
                WebSocketGetAction(
                    srv,
                    WEB_SOCKET_RECEIVE_ACTION_QUEUE,
                    &mut out_buf,
                    &mut buf_cnt,
                    &mut action,
                    &mut btype,
                    &mut app_ctx,
                    &mut act_ctx,
                ),
                S_OK
            );
            assert_eq!(action, WEB_SOCKET_RECEIVE_FROM_NETWORK_ACTION);
            std::ptr::copy_nonoverlapping(wire_frame.as_ptr(), out_buf.pb_buffer, wire_frame.len());
            WebSocketCompleteAction(srv, act_ctx, wire_frame.len() as ULONG);

            buf_cnt = 1;
            assert_eq!(
                WebSocketGetAction(
                    srv,
                    WEB_SOCKET_RECEIVE_ACTION_QUEUE,
                    &mut out_buf,
                    &mut buf_cnt,
                    &mut action,
                    &mut btype,
                    &mut app_ctx,
                    &mut act_ctx,
                ),
                S_OK
            );
            assert_eq!(action, WEB_SOCKET_INDICATE_RECEIVE_COMPLETE_ACTION);
            assert_eq!(btype, WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE);
            assert_eq!(app_ctx as usize, 0xBEEF);
            assert_eq!(&rx_dst[..out_buf.ul_buffer_length as usize], b"Hello RFC 6455!");
            WebSocketCompleteAction(srv, act_ctx, 0);

            WebSocketDeleteHandle(cli);
            WebSocketDeleteHandle(srv);
        }
    }

    #[test]
    fn fragmented_utf8_partial_recv_and_auto_pong_regressions() {
        unsafe {
            let mut cli: LPVOID = std::ptr::null_mut();
            let mut srv: LPVOID = std::ptr::null_mut();
            assert_eq!(WebSocketCreateClientHandle(std::ptr::null(), 0, &mut cli), S_OK);
            assert_eq!(WebSocketCreateServerHandle(std::ptr::null(), 0, &mut srv), S_OK);

            // Null subprotocol array with count > 0 must fail with E_INVALIDARG.
            let mut req_hdrs: *mut WebSocketHttpHeader = std::ptr::null_mut();
            let mut req_cnt: ULONG = 0;
            assert_eq!(
                WebSocketBeginClientHandshake(
                    cli,
                    std::ptr::null(),
                    1,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &mut req_hdrs,
                    &mut req_cnt,
                ),
                E_INVALIDARG
            );

            // Initial headers (e.g. Host) must NOT be duplicated in pAdditionalHeaders.
            let mut host_k = b"Host".to_vec();
            let mut host_v = b"example.com".to_vec();
            let init_hdr = WebSocketHttpHeader {
                pc_name: host_k.as_mut_ptr(),
                ul_name_length: host_k.len() as ULONG,
                _pad0: 0,
                pc_value: host_v.as_mut_ptr(),
                ul_value_length: host_v.len() as ULONG,
                _pad1: 0,
            };
            assert_eq!(
                WebSocketBeginClientHandshake(
                    cli,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &init_hdr,
                    1,
                    &mut req_hdrs,
                    &mut req_cnt,
                ),
                S_OK
            );
            let added = read_headers(req_hdrs, req_cnt).unwrap();
            assert!(!added.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")));

            let mut resp_hdrs: *mut WebSocketHttpHeader = std::ptr::null_mut();
            let mut resp_cnt: ULONG = 0;
            assert_eq!(
                WebSocketBeginServerHandshake(
                    srv,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    req_hdrs,
                    req_cnt,
                    &mut resp_hdrs,
                    &mut resp_cnt,
                ),
                S_OK
            );
            assert_eq!(
                WebSocketEndClientHandshake(
                    cli,
                    resp_hdrs,
                    resp_cnt,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(WebSocketEndServerHandshake(srv), S_OK);

            // Split a 4-byte UTF-8 emoji `😀` (F0 9F 98 80) across two fragments.
            let mut part1 = vec![0xF0u8, 0x9F];
            let mut part2 = vec![0x98u8, 0x80];
            let b1 = WebSocketBuffer { pb_buffer: part1.as_mut_ptr(), ul_buffer_length: 2, us_status: 0, _pad: 0 };
            let b2 = WebSocketBuffer { pb_buffer: part2.as_mut_ptr(), ul_buffer_length: 2, us_status: 0, _pad: 0 };
            assert_eq!(WebSocketSend(cli, WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE, &b1, 1 as LPVOID), S_OK);
            assert_eq!(WebSocketSend(cli, WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE, &b2, 2 as LPVOID), S_OK);

            // Verify wire opcodes: frame 1 has FIN=0 opcode=0x1; frame 2 has FIN=1 opcode=0x0.
            let mut wire_bytes = Vec::new();
            for expected_first_byte in [0x01u8, 0x80u8] {
                let mut ob = WebSocketBuffer { pb_buffer: std::ptr::null_mut(), ul_buffer_length: 0, us_status: 0, _pad: 0 };
                let mut bc = 1u32;
                let mut act = 0u32;
                let mut bt = 0u32;
                let mut app: LPVOID = std::ptr::null_mut();
                let mut actx: LPVOID = std::ptr::null_mut();
                assert_eq!(WebSocketGetAction(cli, WEB_SOCKET_SEND_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
                assert_eq!(act, WEB_SOCKET_SEND_TO_NETWORK_ACTION);
                let sl = std::slice::from_raw_parts(ob.pb_buffer, ob.ul_buffer_length as usize);
                assert_eq!(sl[0], expected_first_byte);
                wire_bytes.extend_from_slice(sl);
                WebSocketCompleteAction(cli, actx, ob.ul_buffer_length);
                bc = 1;
                assert_eq!(WebSocketGetAction(cli, WEB_SOCKET_SEND_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
                assert_eq!(act, WEB_SOCKET_INDICATE_SEND_COMPLETE_ACTION);
                WebSocketCompleteAction(cli, actx, 0);
            }

            // Deliver to server with a tiny 1-byte buffer so partial-buffer fragmentation is exercised.
            let mut tiny = [0u8; 1];
            let rx_b = WebSocketBuffer { pb_buffer: tiny.as_mut_ptr(), ul_buffer_length: 1, us_status: 0, _pad: 0 };
            assert_eq!(WebSocketReceive(srv, &rx_b, 0x10 as LPVOID), S_OK);
            let mut ob = WebSocketBuffer { pb_buffer: std::ptr::null_mut(), ul_buffer_length: 0, us_status: 0, _pad: 0 };
            let mut bc = 1u32;
            let mut act = 0u32;
            let mut bt = 0u32;
            let mut app: LPVOID = std::ptr::null_mut();
            let mut actx: LPVOID = std::ptr::null_mut();
            assert_eq!(WebSocketGetAction(srv, WEB_SOCKET_RECEIVE_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
            assert_eq!(act, WEB_SOCKET_RECEIVE_FROM_NETWORK_ACTION);
            std::ptr::copy_nonoverlapping(wire_bytes.as_ptr(), ob.pb_buffer, wire_bytes.len());
            WebSocketCompleteAction(srv, actx, wire_bytes.len() as ULONG);

            // First recv yields 1 byte as UTF8_FRAGMENT (not truncated/discarded!).
            let mut reassembled = Vec::new();
            for step in 0..4 {
                if step > 0 {
                    assert_eq!(WebSocketReceive(srv, &rx_b, (0x10 + step) as LPVOID), S_OK);
                }
                bc = 1;
                assert_eq!(WebSocketGetAction(srv, WEB_SOCKET_RECEIVE_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
                assert_eq!(act, WEB_SOCKET_INDICATE_RECEIVE_COMPLETE_ACTION);
                assert_eq!(ob.ul_buffer_length, 1);
                reassembled.push(tiny[0]);
                if step < 3 {
                    assert_eq!(bt, WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE);
                } else {
                    assert_eq!(bt, WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE);
                }
                WebSocketCompleteAction(srv, actx, 0);
            }
            assert_eq!(std::str::from_utf8(&reassembled).unwrap(), "😀");

            // Feed an incoming masked Ping from client into server -> verify auto-Pong emits
            // SEND_TO_NETWORK_ACTION and then NO_ACTION (never INDICATE_SEND_COMPLETE with NULL ctx).
            let ping_wire = [0x89u8, 0x82, 0x00, 0x00, 0x00, 0x00, b'h', b'i'];
            assert_eq!(WebSocketReceive(srv, &rx_b, 0x99 as LPVOID), S_OK);
            bc = 1;
            assert_eq!(WebSocketGetAction(srv, WEB_SOCKET_RECEIVE_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
            assert_eq!(act, WEB_SOCKET_RECEIVE_FROM_NETWORK_ACTION);
            std::ptr::copy_nonoverlapping(ping_wire.as_ptr(), ob.pb_buffer, ping_wire.len());
            WebSocketCompleteAction(srv, actx, ping_wire.len() as ULONG);

            bc = 1;
            assert_eq!(WebSocketGetAction(srv, WEB_SOCKET_SEND_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
            assert_eq!(act, WEB_SOCKET_SEND_TO_NETWORK_ACTION);
            WebSocketCompleteAction(srv, actx, ob.ul_buffer_length);
            bc = 1;
            assert_eq!(WebSocketGetAction(srv, WEB_SOCKET_SEND_ACTION_QUEUE, &mut ob, &mut bc, &mut act, &mut bt, &mut app, &mut actx), S_OK);
            assert_eq!(act, WEB_SOCKET_NO_ACTION);

            WebSocketDeleteHandle(cli);
            WebSocketDeleteHandle(srv);
        }
    }
}
