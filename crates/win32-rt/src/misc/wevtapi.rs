// Ported from Wine 11.23 dlls/wevtapi/ (LGPL-2.1-or-later)
//! `wevtapi.dll`: Windows Event Log API (Vista+).
//!
//! Provides an in-memory Windows Event Log engine supporting local sessions, channel enumeration,
//! channel configuration get/set/save with exact `EVT_VARIANT` ABI layout, event queries/seeking,
//! render contexts and XML/system-values rendering, publisher metadata, subscriptions, log export,
//! and log clearing.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winevt.h, Win64)
// ---------------------------------------------------------------------------

// EVT_LOGIN_CLASS
pub const EVT_RPC_LOGIN: u32 = 1;

// EVT_CHANNEL_CONFIG_PROPERTY_ID
pub const EVT_CHANNEL_CONFIG_ENABLED: u32 = 0;
pub const EVT_CHANNEL_CONFIG_ISOLATION: u32 = 1;
pub const EVT_CHANNEL_CONFIG_TYPE: u32 = 2;
pub const EVT_CHANNEL_CONFIG_OWNING_PUBLISHER: u32 = 3;
pub const EVT_CHANNEL_CONFIG_CLASSIC_EVENTLOG: u32 = 4;
pub const EVT_CHANNEL_CONFIG_ACCESS: u32 = 5;
pub const EVT_CHANNEL_LOGGING_CONFIG_RETENTION: u32 = 6;
pub const EVT_CHANNEL_LOGGING_CONFIG_AUTO_BACKUP: u32 = 7;
pub const EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE: u32 = 8;
pub const EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH: u32 = 9;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_LEVEL: u32 = 10;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_KEYWORDS: u32 = 11;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_CONTROL_GUID: u32 = 12;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_BUFFER_SIZE: u32 = 13;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_MIN_BUFFERS: u32 = 14;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_MAX_BUFFERS: u32 = 15;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_LATENCY: u32 = 16;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_CLOCK_TYPE: u32 = 17;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_SID_TYPE: u32 = 18;
pub const EVT_CHANNEL_PUBLISHER_LIST: u32 = 19;
pub const EVT_CHANNEL_PUBLISHING_CONFIG_FILE_MAX: u32 = 20;

// EVT_VARIANT_TYPE
pub const EVT_VAR_TYPE_NULL: u32 = 0;
pub const EVT_VAR_TYPE_STRING: u32 = 1;
pub const EVT_VAR_TYPE_ANSI_STRING: u32 = 2;
pub const EVT_VAR_TYPE_SBYTE: u32 = 3;
pub const EVT_VAR_TYPE_BYTE: u32 = 4;
pub const EVT_VAR_TYPE_INT16: u32 = 5;
pub const EVT_VAR_TYPE_UINT16: u32 = 6;
pub const EVT_VAR_TYPE_INT32: u32 = 7;
pub const EVT_VAR_TYPE_UINT32: u32 = 8;
pub const EVT_VAR_TYPE_INT64: u32 = 9;
pub const EVT_VAR_TYPE_UINT64: u32 = 10;
pub const EVT_VAR_TYPE_SINGLE: u32 = 11;
pub const EVT_VAR_TYPE_DOUBLE: u32 = 12;
pub const EVT_VAR_TYPE_BOOLEAN: u32 = 13;
pub const EVT_VAR_TYPE_BINARY: u32 = 14;
pub const EVT_VAR_TYPE_GUID: u32 = 15;
pub const EVT_VAR_TYPE_SIZE_T: u32 = 16;
pub const EVT_VAR_TYPE_FILETIME: u32 = 17;
pub const EVT_VAR_TYPE_SYSTIME: u32 = 18;
pub const EVT_VAR_TYPE_SID: u32 = 19;
pub const EVT_VAR_TYPE_HEX_INT32: u32 = 20;
pub const EVT_VAR_TYPE_HEX_INT64: u32 = 21;
pub const EVT_VAR_TYPE_EVT_HANDLE: u32 = 32;
pub const EVT_VAR_TYPE_EVT_XML: u32 = 35;

// EVT_QUERY_FLAGS
pub const EVT_QUERY_CHANNEL_PATH: u32 = 0x0001;
pub const EVT_QUERY_FILE_PATH: u32 = 0x0002;
pub const EVT_QUERY_FORWARD_DIRECTION: u32 = 0x0100;
pub const EVT_QUERY_REVERSE_DIRECTION: u32 = 0x0200;
pub const EVT_QUERY_TOLERATE_QUERY_ERRORS: u32 = 0x1000;

// EVT_SEEK_FLAGS
pub const EVT_SEEK_RELATIVE_TO_FIRST: u32 = 1;
pub const EVT_SEEK_RELATIVE_TO_LAST: u32 = 2;
pub const EVT_SEEK_RELATIVE_TO_CURRENT: u32 = 3;
pub const EVT_SEEK_RELATIVE_TO_BOOKMARK: u32 = 4;
pub const EVT_SEEK_ORIGIN_MASK: u32 = 7;

// EVT_RENDER_CONTEXT_FLAGS
pub const EVT_RENDER_CONTEXT_VALUES: u32 = 0;
pub const EVT_RENDER_CONTEXT_SYSTEM: u32 = 1;
pub const EVT_RENDER_CONTEXT_USER: u32 = 2;

// EVT_RENDER_FLAGS
pub const EVT_RENDER_EVENT_VALUES: u32 = 0;
pub const EVT_RENDER_EVENT_XML: u32 = 1;
pub const EVT_RENDER_BOOKMARK: u32 = 2;

// EVT_PUBLISHER_METADATA_PROPERTY_ID
pub const EVT_PUBLISHER_METADATA_PUBLISHER_GUID: u32 = 0;
pub const EVT_PUBLISHER_METADATA_RESOURCE_FILE_PATH: u32 = 1;
pub const EVT_PUBLISHER_METADATA_PARAMETER_FILE_PATH: u32 = 2;
pub const EVT_PUBLISHER_METADATA_MESSAGE_FILE_PATH: u32 = 3;
pub const EVT_PUBLISHER_METADATA_HELP_LINK: u32 = 4;
pub const EVT_PUBLISHER_METADATA_PUBLISHER_MESSAGE_ID: u32 = 5;

// EVT_LOG_PROPERTY_ID
pub const EVT_LOG_CREATION_TIME: u32 = 0;
pub const EVT_LOG_LAST_ACCESS_TIME: u32 = 1;
pub const EVT_LOG_LAST_WRITE_TIME: u32 = 2;
pub const EVT_LOG_FILE_SIZE: u32 = 3;
pub const EVT_LOG_ATTRIBUTES: u32 = 4;
pub const EVT_LOG_NUMBER_OF_LOG_RECORDS: u32 = 5;
pub const EVT_LOG_OLDEST_RECORD_NUMBER: u32 = 6;
pub const EVT_LOG_FULL: u32 = 7;

// EVT_SUBSCRIBE_FLAGS
pub const EVT_SUBSCRIBE_TO_FUTURE_EVENTS: u32 = 1;
pub const EVT_SUBSCRIBE_START_AT_OLDEST_RECORD: u32 = 2;
pub const EVT_SUBSCRIBE_START_AFTER_BOOKMARK: u32 = 3;

// Event Log specific error codes
const ERROR_EVT_CHANNEL_NOT_FOUND: u32 = 15007;
const ERROR_EVT_PUBLISHER_METADATA_NOT_FOUND: u32 = 15002;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EVT_VARIANT {
    pub val: u64,
    pub Count: u32,
    pub Type: u32,
}
const _: () = assert!(std::mem::size_of::<EVT_VARIANT>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EVT_RPC_LOGIN_STRUCT {
    pub Server: LPCWSTR,
    pub User: LPCWSTR,
    pub Domain: LPCWSTR,
    pub Password: LPCWSTR,
    pub Flags: u32,
}
const _: () = assert!(std::mem::size_of::<EVT_RPC_LOGIN_STRUCT>() == 40);

// ---------------------------------------------------------------------------
// Internal Event Log state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ChannelConfig {
    name: String,
    enabled: bool,
    isolation: u32,
    channel_type: u32,
    owning_publisher: String,
    classic_eventlog: bool,
    access_sddl: String,
    retention: bool,
    auto_backup: bool,
    max_size: u64,
    log_file_path: String,
    level: u32,
    keywords: u64,
    control_guid: [u8; 16],
    buffer_size: u32,
    min_buffers: u32,
    max_buffers: u32,
    latency: u32,
    clock_type: u32,
    sid_type: u32,
    file_max: u32,
}

impl ChannelConfig {
    fn default_for(name: &str, classic: bool, isolation: u32) -> Self {
        let safe = name.replace('/', "%4");
        Self {
            name: name.to_string(),
            enabled: true,
            isolation,
            channel_type: if classic { 0 } else { 1 },
            owning_publisher: format!("Microsoft-Windows-Eventlog"),
            classic_eventlog: classic,
            access_sddl: "O:BAG:SYD:(A;;0x1;;;SY)(A;;0x5;;;BA)".to_string(),
            retention: false,
            auto_backup: false,
            max_size: 20 * 1024 * 1024,
            log_file_path: format!("C:\\Windows\\System32\\winevt\\Logs\\{safe}.evtx"),
            level: 0,
            keywords: 0,
            control_guid: [0u8; 16],
            buffer_size: 64,
            min_buffers: 2,
            max_buffers: 64,
            latency: 1000,
            clock_type: 0,
            sid_type: 0,
            file_max: 1,
        }
    }
}

#[derive(Clone)]
pub(crate) struct EvtRecord {
    pub record_id: u64,
    pub channel: String,
    pub provider_name: String,
    pub provider_guid: [u8; 16],
    pub event_id: u16,
    pub qualifiers: u16,
    pub level: u8,
    pub task: u16,
    pub opcode: u8,
    pub keywords: u64,
    pub time_created: u64,
    pub process_id: u32,
    pub thread_id: u32,
    pub computer: String,
    pub version: u8,
    pub message: String,
}

impl EvtRecord {
    fn new(channel: &str, provider: &str, event_id: u16, level: u8, message: &str) -> Self {
        Self {
            record_id: NEXT_RECORD_ID.fetch_add(1, Ordering::Relaxed),
            channel: channel.to_string(),
            provider_name: provider.to_string(),
            provider_guid: deterministic_publisher_guid(provider),
            event_id,
            qualifiers: 0,
            level,
            task: 0,
            opcode: 0,
            keywords: 0x8000_0000_0000_0000,
            time_created: now_filetime(),
            process_id: unsafe { crate::kernel32::process::GetCurrentProcessId() },
            thread_id: unsafe { crate::kernel32::threads::GetCurrentThreadId() },
            computer: "APPLE-SILICON".to_string(),
            version: 0,
            message: message.to_string(),
        }
    }

    fn to_xml(&self) -> String {
        let g = crate::types::GUID {
            data1: u32::from_le_bytes(self.provider_guid[0..4].try_into().unwrap()),
            data2: u16::from_le_bytes(self.provider_guid[4..6].try_into().unwrap()),
            data3: u16::from_le_bytes(self.provider_guid[6..8].try_into().unwrap()),
            data4: self.provider_guid[8..16].try_into().unwrap(),
        };
        format!(
            "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>\
             <System>\
             <Provider Name='{}' Guid='{:?}'/>\
             <EventID Qualifiers='{}'>{}</EventID>\
             <Version>{}</Version>\
             <Level>{}</Level>\
             <Task>{}</Task>\
             <Opcode>{}</Opcode>\
             <Keywords>{:#x}</Keywords>\
             <TimeCreated SystemTime='{}'/>\
             <EventRecordID>{}</EventRecordID>\
             <Execution ProcessID='{}' ThreadID='{}'/>\
             <Channel>{}</Channel>\
             <Computer>{}</Computer>\
             </System>\
             <EventData><Data>{}</Data></EventData>\
             </Event>",
            self.provider_name,
            g,
            self.qualifiers,
            self.event_id,
            self.version,
            self.level,
            self.task,
            self.opcode,
            self.keywords,
            self.time_created,
            self.record_id,
            self.process_id,
            self.thread_id,
            self.channel,
            self.computer,
            self.message,
        )
    }
}

enum EvtHandle {
    Session {
        _server: String,
    },
    ChannelConfig {
        key: String,
        draft: ChannelConfig,
    },
    ChannelEnum {
        names: Vec<String>,
        cursor: usize,
    },
    QueryResult {
        events: Vec<EvtRecord>,
        cursor: usize,
    },
    Event(EvtRecord),
    RenderContext {
        flags: u32,
        paths: Vec<String>,
    },
    PublisherMetadata {
        publisher_id: String,
        guid: [u8; 16],
        _locale: u32,
    },
    PublisherEnum {
        publishers: Vec<String>,
        cursor: usize,
    },
    Subscription {
        _channel: String,
        _query: String,
        _signal_event: Option<usize>,
    },
    Log {
        channel_key: String,
        _flags: u32,
    },
    Bookmark {
        xml: String,
    },
}

struct EvtState {
    /// lowercase channel name -> config
    channels: BTreeMap<String, ChannelConfig>,
    /// lowercase channel name -> events
    events: HashMap<String, Vec<EvtRecord>>,
    /// active EVT_HANDLE table
    handles: HashMap<usize, EvtHandle>,
}

static NEXT_EVT_HANDLE: AtomicUsize = AtomicUsize::new(0x4556_0001);
static NEXT_RECORD_ID: AtomicU64 = AtomicU64::new(1);

fn evt_state() -> &'static Mutex<EvtState> {
    static STATE: OnceLock<Mutex<EvtState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let mut channels = BTreeMap::new();
        for &(name, classic, iso) in &[
            ("Application", true, 0),
            ("System", true, 1),
            ("Security", true, 2),
            ("Setup", false, 1),
            ("ForwardedEvents", false, 0),
            ("Microsoft-Windows-Eventlog/Operational", false, 1),
        ] {
            channels.insert(name.to_ascii_lowercase(), ChannelConfig::default_for(name, classic, iso));
        }
        let mut events = HashMap::new();
        events.insert(
            "system".to_string(),
            vec![EvtRecord::new(
                "System",
                "EventLog",
                6005,
                4,
                "The Event log service was started.",
            )],
        );
        Mutex::new(EvtState {
            channels,
            events,
            handles: HashMap::new(),
        })
    })
}

fn alloc_handle(state: &mut EvtState, obj: EvtHandle) -> HANDLE {
    let id = NEXT_EVT_HANDLE.fetch_add(4, Ordering::Relaxed);
    state.handles.insert(id, obj);
    id as HANDLE
}

fn validate_session(state: &EvtState, session: HANDLE) -> Result<(), u32> {
    if session.is_null() {
        return Ok(());
    }
    match state.handles.get(&(session as usize)) {
        Some(EvtHandle::Session { .. }) => Ok(()),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

#[inline]
unsafe fn write_wide_unaligned(dst: *mut u8, src: &[u16]) {
    if !src.is_empty() {
        std::ptr::copy_nonoverlapping(src.as_ptr() as *const u8, dst, src.len() * 2);
    }
}

/// Write a string `EVT_VARIANT` into `(buf, buf_size)` with the UTF-16 data appended immediately
/// after the 16-byte `EVT_VARIANT` header. Preserves `Count` for scalar strings (matching Windows).
unsafe fn write_variant_string(
    s: &str,
    buf_size: u32,
    buf: *mut EVT_VARIANT,
    used: *mut u32,
) -> BOOL {
    let w = to_wide_z(s);
    let hdr_sz = std::mem::size_of::<EVT_VARIANT>();
    let needed = (hdr_sz + w.len() * 2) as u32;
    std::ptr::write_unaligned(used, needed);
    if buf.is_null() || buf_size < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let str_dst = (buf as *mut u8).add(hdr_sz);
    write_wide_unaligned(str_dst, &w);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*buf).val), str_dst as u64);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*buf).Type), EVT_VAR_TYPE_STRING);
    TRUE
}

unsafe fn write_variant_scalar(
    val: u64,
    ty: u32,
    buf_size: u32,
    buf: *mut EVT_VARIANT,
    used: *mut u32,
) -> BOOL {
    let needed = std::mem::size_of::<EVT_VARIANT>() as u32;
    std::ptr::write_unaligned(used, needed);
    if buf.is_null() || buf_size < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*buf).val), val);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*buf).Type), ty);
    TRUE
}

unsafe fn write_variant_guid(
    guid: &[u8; 16],
    buf_size: u32,
    buf: *mut EVT_VARIANT,
    used: *mut u32,
) -> BOOL {
    let hdr_sz = std::mem::size_of::<EVT_VARIANT>();
    let needed = (hdr_sz + 16) as u32;
    std::ptr::write_unaligned(used, needed);
    if buf.is_null() || buf_size < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let dst = (buf as *mut u8).add(hdr_sz);
    std::ptr::copy_nonoverlapping(guid.as_ptr(), dst, 16);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*buf).val), dst as u64);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*buf).Type), EVT_VAR_TYPE_GUID);
    TRUE
}

fn deterministic_publisher_guid(publisher: &str) -> [u8; 16] {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for b in publisher.to_ascii_lowercase().bytes() {
        h1 = (h1 ^ b as u64).wrapping_mul(0x0100_0000_01b3);
        h2 = (h2 ^ (b as u64).wrapping_mul(31)).wrapping_mul(0x0100_0000_01b3);
    }
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&h1.to_le_bytes());
    out[8..16].copy_from_slice(&h2.to_le_bytes());
    out[7] = (out[7] & 0x0F) | 0x50;
    out[8] = (out[8] & 0x3F) | 0x80;
    out
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn EvtOpenSession(
    LoginClass: u32,
    Login: LPVOID,
    _Timeout: u32,
    Flags: u32,
) -> HANDLE {
    if LoginClass != EVT_RPC_LOGIN || Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let server = if !Login.is_null() {
        let login = std::ptr::read_unaligned(Login as *const EVT_RPC_LOGIN_STRUCT);
        if login.Server.is_null() {
            String::new()
        } else {
            from_wide(login.Server)
        }
    } else {
        String::new()
    };
    let trimmed = server.trim().trim_start_matches('\\');
    if !trimmed.is_empty() && trimmed != "." && !trimmed.eq_ignore_ascii_case("localhost") {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    alloc_handle(&mut st, EvtHandle::Session { _server: server })
}

pub unsafe extern "win64" fn EvtClose(Object: HANDLE) -> BOOL {
    if Object.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.remove(&(Object as usize)).is_some() {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn EvtOpenChannelConfig(
    Session: HANDLE,
    ChannelPath: LPCWSTR,
    Flags: u32,
) -> HANDLE {
    if ChannelPath.is_null() || Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let name = from_wide(ChannelPath);
    if name.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    let key = name.to_ascii_lowercase();
    let cfg = st
        .channels
        .entry(key.clone())
        .or_insert_with(|| ChannelConfig::default_for(&name, false, 0))
        .clone();
    alloc_handle(&mut st, EvtHandle::ChannelConfig { key, draft: cfg })
}

pub unsafe extern "win64" fn EvtGetChannelConfigProperty(
    ChannelConfig: HANDLE,
    PropertyId: u32,
    Flags: u32,
    PropertyValueBufferSize: u32,
    PropertyValueBuffer: *mut EVT_VARIANT,
    PropertyValueBufferUsed: *mut u32,
) -> BOOL {
    if Flags != 0 || PropertyValueBufferUsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::ChannelConfig { draft, .. }) = st.handles.get(&(ChannelConfig as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let cfg = draft.clone();
    drop(st);

    match PropertyId {
        EVT_CHANNEL_CONFIG_ENABLED => write_variant_scalar(
            if cfg.enabled { 1 } else { 0 },
            EVT_VAR_TYPE_BOOLEAN,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_CONFIG_ISOLATION => write_variant_scalar(
            cfg.isolation as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_CONFIG_TYPE => write_variant_scalar(
            cfg.channel_type as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_CONFIG_OWNING_PUBLISHER => write_variant_string(
            &cfg.owning_publisher,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_CONFIG_CLASSIC_EVENTLOG => write_variant_scalar(
            if cfg.classic_eventlog { 1 } else { 0 },
            EVT_VAR_TYPE_BOOLEAN,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_CONFIG_ACCESS => write_variant_string(
            &cfg.access_sddl,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_LOGGING_CONFIG_RETENTION => write_variant_scalar(
            if cfg.retention { 1 } else { 0 },
            EVT_VAR_TYPE_BOOLEAN,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_LOGGING_CONFIG_AUTO_BACKUP => write_variant_scalar(
            if cfg.auto_backup { 1 } else { 0 },
            EVT_VAR_TYPE_BOOLEAN,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE => write_variant_scalar(
            cfg.max_size,
            EVT_VAR_TYPE_UINT64,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH => write_variant_string(
            &cfg.log_file_path,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_LEVEL => write_variant_scalar(
            cfg.level as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_KEYWORDS => write_variant_scalar(
            cfg.keywords,
            EVT_VAR_TYPE_UINT64,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_CONTROL_GUID => write_variant_guid(
            &cfg.control_guid,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_BUFFER_SIZE => write_variant_scalar(
            cfg.buffer_size as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_MIN_BUFFERS => write_variant_scalar(
            cfg.min_buffers as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_MAX_BUFFERS => write_variant_scalar(
            cfg.max_buffers as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_LATENCY => write_variant_scalar(
            cfg.latency as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_CLOCK_TYPE => write_variant_scalar(
            cfg.clock_type as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_SID_TYPE => write_variant_scalar(
            cfg.sid_type as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_CHANNEL_PUBLISHING_CONFIG_FILE_MAX => write_variant_scalar(
            cfg.file_max as u64,
            EVT_VAR_TYPE_UINT32,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtSetChannelConfigProperty(
    ChannelConfig: HANDLE,
    PropertyId: u32,
    Flags: u32,
    PropertyValue: *const EVT_VARIANT,
) -> BOOL {
    if Flags != 0 || PropertyValue.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let var = std::ptr::read_unaligned(PropertyValue);
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::ChannelConfig { draft, .. }) = st.handles.get_mut(&(ChannelConfig as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };

    match PropertyId {
        EVT_CHANNEL_CONFIG_ENABLED => draft.enabled = var.val != 0,
        EVT_CHANNEL_CONFIG_ISOLATION => draft.isolation = var.val as u32,
        EVT_CHANNEL_CONFIG_TYPE => draft.channel_type = var.val as u32,
        EVT_CHANNEL_CONFIG_ACCESS => {
            if var.Type == EVT_VAR_TYPE_STRING && var.val != 0 {
                draft.access_sddl = from_wide(var.val as LPCWSTR);
            }
        }
        EVT_CHANNEL_LOGGING_CONFIG_RETENTION => draft.retention = var.val != 0,
        EVT_CHANNEL_LOGGING_CONFIG_AUTO_BACKUP => draft.auto_backup = var.val != 0,
        EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE => draft.max_size = var.val,
        EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH => {
            if var.Type == EVT_VAR_TYPE_STRING && var.val != 0 {
                draft.log_file_path = from_wide(var.val as LPCWSTR);
            }
        }
        EVT_CHANNEL_PUBLISHING_CONFIG_LEVEL => draft.level = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_KEYWORDS => draft.keywords = var.val,
        EVT_CHANNEL_PUBLISHING_CONFIG_BUFFER_SIZE => draft.buffer_size = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_MIN_BUFFERS => draft.min_buffers = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_MAX_BUFFERS => draft.max_buffers = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_LATENCY => draft.latency = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_CLOCK_TYPE => draft.clock_type = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_SID_TYPE => draft.sid_type = var.val as u32,
        EVT_CHANNEL_PUBLISHING_CONFIG_FILE_MAX => draft.file_max = var.val as u32,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn EvtSaveChannelConfig(ChannelConfig: HANDLE, Flags: u32) -> BOOL {
    if Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((key, saved)) = st.handles.get(&(ChannelConfig as usize)).and_then(|h| match h {
        EvtHandle::ChannelConfig { key, draft } => Some((key.clone(), draft.clone())),
        _ => None,
    }) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    st.channels.insert(key, saved);
    TRUE
}

pub unsafe extern "win64" fn EvtOpenChannelEnum(Session: HANDLE, Flags: u32) -> HANDLE {
    if Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    let names: Vec<String> = st.channels.values().map(|c| c.name.clone()).collect();
    alloc_handle(&mut st, EvtHandle::ChannelEnum { names, cursor: 0 })
}

pub unsafe extern "win64" fn EvtNextChannelPath(
    ChannelEnum: HANDLE,
    ChannelPathBufferSize: u32,
    ChannelPathBuffer: LPWSTR,
    ChannelPathBufferUsed: *mut u32,
) -> BOOL {
    if ChannelPathBufferUsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::ChannelEnum { names, cursor }) = st.handles.get_mut(&(ChannelEnum as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if *cursor >= names.len() {
        std::ptr::write_unaligned(ChannelPathBufferUsed, 0);
        set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    }
    let w = to_wide_z(&names[*cursor]);
    let needed = w.len() as u32;
    std::ptr::write_unaligned(ChannelPathBufferUsed, needed);
    if ChannelPathBuffer.is_null() || ChannelPathBufferSize < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_unaligned(ChannelPathBuffer as *mut u8, &w);
    *cursor += 1;
    TRUE
}

pub unsafe extern "win64" fn EvtQuery(
    Session: HANDLE,
    Path: LPCWSTR,
    _Query: LPCWSTR,
    Flags: u32,
) -> HANDLE {
    if Path.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let path_str = from_wide(Path);
    if path_str.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }

    let mut recs = if (Flags & EVT_QUERY_FILE_PATH) != 0 {
        let host = crate::path::to_host(&path_str);
        if !host.is_some_and(|p| p.exists()) {
            set_last_error(ERROR_FILE_NOT_FOUND);
            return std::ptr::null_mut();
        }
        Vec::new()
    } else {
        let key = path_str.to_ascii_lowercase();
        if !st.channels.contains_key(&key) {
            set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
            return std::ptr::null_mut();
        }
        st.events.get(&key).cloned().unwrap_or_default()
    };

    if (Flags & EVT_QUERY_REVERSE_DIRECTION) != 0 {
        recs.reverse();
    }
    alloc_handle(&mut st, EvtHandle::QueryResult { events: recs, cursor: 0 })
}

pub unsafe extern "win64" fn EvtNext(
    ResultSet: HANDLE,
    EventsSize: u32,
    Events: *mut HANDLE,
    _Timeout: u32,
    Flags: u32,
    Returned: *mut u32,
) -> BOOL {
    if Flags != 0 || Returned.is_null() || (EventsSize > 0 && Events.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let batch: Vec<EvtRecord> = match st.handles.get_mut(&(ResultSet as usize)) {
        Some(EvtHandle::QueryResult { events, cursor }) => {
            if *cursor >= events.len() {
                std::ptr::write_unaligned(Returned, 0);
                set_last_error(ERROR_NO_MORE_ITEMS);
                return FALSE;
            }
            let take = (EventsSize as usize).min(events.len() - *cursor);
            let slice = events[*cursor..*cursor + take].to_vec();
            *cursor += take;
            slice
        }
        Some(EvtHandle::Subscription { .. }) => {
            std::ptr::write_unaligned(Returned, 0);
            set_last_error(ERROR_NO_MORE_ITEMS);
            return FALSE;
        }
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        }
    };

    std::ptr::write_unaligned(Returned, 0);
    for (i, rec) in batch.into_iter().enumerate() {
        let h = alloc_handle(&mut st, EvtHandle::Event(rec));
        std::ptr::write_unaligned(Events.add(i), h);
        std::ptr::write_unaligned(Returned, (i + 1) as u32);
    }
    TRUE
}

pub unsafe extern "win64" fn EvtSeek(
    ResultSet: HANDLE,
    Position: i64,
    _Bookmark: HANDLE,
    _Timeout: u32,
    Flags: u32,
) -> BOOL {
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::QueryResult { events, cursor }) = st.handles.get_mut(&(ResultSet as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let len = events.len() as i64;
    let target = match Flags & EVT_SEEK_ORIGIN_MASK {
        EVT_SEEK_RELATIVE_TO_FIRST => Position,
        EVT_SEEK_RELATIVE_TO_LAST => len.saturating_sub(1).saturating_add(Position),
        EVT_SEEK_RELATIVE_TO_CURRENT => (*cursor as i64).saturating_add(Position),
        EVT_SEEK_RELATIVE_TO_BOOKMARK => Position.max(0),
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    if target < 0 {
        *cursor = 0;
    } else if target > len {
        *cursor = events.len();
    } else {
        *cursor = target as usize;
    }
    TRUE
}

pub unsafe extern "win64" fn EvtCreateRenderContext(
    ValuePathsCount: u32,
    ValuePaths: *const LPCWSTR,
    Flags: u32,
) -> HANDLE {
    if Flags > EVT_RENDER_CONTEXT_USER {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    if Flags == EVT_RENDER_CONTEXT_VALUES && ValuePathsCount > 0 && ValuePaths.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut paths = Vec::new();
    if Flags == EVT_RENDER_CONTEXT_VALUES && !ValuePaths.is_null() {
        for i in 0..ValuePathsCount as usize {
            let p = std::ptr::read_unaligned(ValuePaths.add(i));
            if p.is_null() {
                set_last_error(ERROR_INVALID_PARAMETER);
                return std::ptr::null_mut();
            }
            paths.push(from_wide(p));
        }
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    alloc_handle(&mut st, EvtHandle::RenderContext { flags: Flags, paths })
}

pub unsafe extern "win64" fn EvtRender(
    Context: HANDLE,
    Fragment: HANDLE,
    Flags: u32,
    BufferSize: u32,
    Buffer: LPVOID,
    BufferUsed: *mut u32,
    PropertyCount: *mut u32,
) -> BOOL {
    if BufferUsed.is_null() || PropertyCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());

    match Flags {
        EVT_RENDER_EVENT_XML => {
            let Some(EvtHandle::Event(rec)) = st.handles.get(&(Fragment as usize)) else {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let xml_w = to_wide_z(&rec.to_xml());
            drop(st);
            let needed = (xml_w.len() * 2) as u32;
            std::ptr::write_unaligned(BufferUsed, needed);
            std::ptr::write_unaligned(PropertyCount, 1);
            if Buffer.is_null() || BufferSize < needed {
                set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            write_wide_unaligned(Buffer as *mut u8, &xml_w);
            TRUE
        }
        EVT_RENDER_BOOKMARK => {
            let Some(EvtHandle::Bookmark { xml }) = st.handles.get(&(Fragment as usize)) else {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let xml_w = to_wide_z(xml);
            drop(st);
            let needed = (xml_w.len() * 2) as u32;
            std::ptr::write_unaligned(BufferUsed, needed);
            std::ptr::write_unaligned(PropertyCount, 1);
            if Buffer.is_null() || BufferSize < needed {
                set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            write_wide_unaligned(Buffer as *mut u8, &xml_w);
            TRUE
        }
        EVT_RENDER_EVENT_VALUES => {
            let Some(EvtHandle::RenderContext { flags: ctx_flags, paths }) =
                st.handles.get(&(Context as usize))
            else {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let ctx_flags = *ctx_flags;
            let paths = paths.clone();
            let Some(EvtHandle::Event(rec)) = st.handles.get(&(Fragment as usize)) else {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let rec = rec.clone();
            drop(st);

            if ctx_flags == EVT_RENDER_CONTEXT_SYSTEM {
                // 18 standard EVT_SYSTEM_PROPERTY_ID values:
                // 0: ProviderName (String), 1: ProviderGuid (Guid), 2: EventID (UInt16),
                // 3: Qualifiers (UInt16), 4: Level (Byte), 5: Task (UInt16), 6: Opcode (Byte),
                // 7: Keywords (HexInt64), 8: TimeCreated (FileTime), 9: EventRecordID (UInt64),
                // 10: ActivityID (Null), 11: RelatedActivityID (Null), 12: ProcessID (UInt32),
                // 13: ThreadID (UInt32), 14: Channel (String), 15: Computer (String),
                // 16: UserID (Null), 17: Version (Byte)
                const PROP_COUNT: usize = 18;
                let prov_w = to_wide_z(&rec.provider_name);
                let chan_w = to_wide_z(&rec.channel);
                let comp_w = to_wide_z(&rec.computer);
                let var_bytes = PROP_COUNT * std::mem::size_of::<EVT_VARIANT>();
                let extra_bytes = 16 + (prov_w.len() + chan_w.len() + comp_w.len()) * 2;
                let needed = (var_bytes + extra_bytes) as u32;
                std::ptr::write_unaligned(BufferUsed, needed);
                std::ptr::write_unaligned(PropertyCount, PROP_COUNT as u32);
                if Buffer.is_null() || BufferSize < needed {
                    set_last_error(ERROR_INSUFFICIENT_BUFFER);
                    return FALSE;
                }
                let base = Buffer as *mut u8;
                let vars = base as *mut EVT_VARIANT;
                let mut tail = base.add(var_bytes);

                let guid_ptr = tail;
                std::ptr::copy_nonoverlapping(rec.provider_guid.as_ptr(), guid_ptr, 16);
                tail = tail.add(16);

                let prov_ptr = tail;
                write_wide_unaligned(prov_ptr, &prov_w);
                tail = tail.add(prov_w.len() * 2);

                let chan_ptr = tail;
                write_wide_unaligned(chan_ptr, &chan_w);
                tail = tail.add(chan_w.len() * 2);

                let comp_ptr = tail;
                write_wide_unaligned(comp_ptr, &comp_w);

                let entries: [(u64, u32); PROP_COUNT] = [
                    (prov_ptr as u64, EVT_VAR_TYPE_STRING),
                    (guid_ptr as u64, EVT_VAR_TYPE_GUID),
                    (rec.event_id as u64, EVT_VAR_TYPE_UINT16),
                    (rec.qualifiers as u64, EVT_VAR_TYPE_UINT16),
                    (rec.level as u64, EVT_VAR_TYPE_BYTE),
                    (rec.task as u64, EVT_VAR_TYPE_UINT16),
                    (rec.opcode as u64, EVT_VAR_TYPE_BYTE),
                    (rec.keywords, EVT_VAR_TYPE_HEX_INT64),
                    (rec.time_created, EVT_VAR_TYPE_FILETIME),
                    (rec.record_id, EVT_VAR_TYPE_UINT64),
                    (0, EVT_VAR_TYPE_NULL),
                    (0, EVT_VAR_TYPE_NULL),
                    (rec.process_id as u64, EVT_VAR_TYPE_UINT32),
                    (rec.thread_id as u64, EVT_VAR_TYPE_UINT32),
                    (chan_ptr as u64, EVT_VAR_TYPE_STRING),
                    (comp_ptr as u64, EVT_VAR_TYPE_STRING),
                    (0, EVT_VAR_TYPE_NULL),
                    (rec.version as u64, EVT_VAR_TYPE_BYTE),
                ];
                for (i, (val, ty)) in entries.into_iter().enumerate() {
                    std::ptr::write_unaligned(vars.add(i), EVT_VARIANT { val, Count: 0, Type: ty });
                }
                TRUE
            } else {
                let count = if ctx_flags == EVT_RENDER_CONTEXT_USER { 1 } else { paths.len() };
                let msg_w = to_wide_z(&rec.message);
                let var_bytes = count * std::mem::size_of::<EVT_VARIANT>();
                let extra = if ctx_flags == EVT_RENDER_CONTEXT_USER { msg_w.len() * 2 } else { 0 };
                let needed = (var_bytes + extra) as u32;
                std::ptr::write_unaligned(BufferUsed, needed);
                std::ptr::write_unaligned(PropertyCount, count as u32);
                if Buffer.is_null() || BufferSize < needed {
                    set_last_error(ERROR_INSUFFICIENT_BUFFER);
                    return FALSE;
                }
                let base = Buffer as *mut u8;
                let vars = base as *mut EVT_VARIANT;
                if ctx_flags == EVT_RENDER_CONTEXT_USER {
                    let dst = base.add(var_bytes);
                    write_wide_unaligned(dst, &msg_w);
                    std::ptr::write_unaligned(
                        vars,
                        EVT_VARIANT { val: dst as u64, Count: 0, Type: EVT_VAR_TYPE_STRING },
                    );
                } else {
                    for i in 0..count {
                        std::ptr::write_unaligned(
                            vars.add(i),
                            EVT_VARIANT { val: 0, Count: 0, Type: EVT_VAR_TYPE_NULL },
                        );
                    }
                }
                TRUE
            }
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtOpenPublisherMetadata(
    Session: HANDLE,
    PublisherId: LPCWSTR,
    _LogFilePath: LPCWSTR,
    Locale: u32,
    Flags: u32,
) -> HANDLE {
    if PublisherId.is_null() || Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let pub_id = from_wide(PublisherId);
    if pub_id.is_empty() {
        set_last_error(ERROR_EVT_PUBLISHER_METADATA_NOT_FOUND);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    let guid = deterministic_publisher_guid(&pub_id);
    alloc_handle(
        &mut st,
        EvtHandle::PublisherMetadata {
            publisher_id: pub_id,
            guid,
            _locale: Locale,
        },
    )
}

pub unsafe extern "win64" fn EvtGetPublisherMetadataProperty(
    PublisherMetadata: HANDLE,
    PropertyId: u32,
    Flags: u32,
    PublisherMetadataPropertyBufferSize: u32,
    PublisherMetadataPropertyBuffer: *mut EVT_VARIANT,
    PublisherMetadataPropertyBufferUsed: *mut u32,
) -> BOOL {
    if Flags != 0 || PublisherMetadataPropertyBufferUsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::PublisherMetadata { publisher_id, guid, .. }) =
        st.handles.get(&(PublisherMetadata as usize))
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pub_id = publisher_id.clone();
    let guid = *guid;
    drop(st);

    match PropertyId {
        EVT_PUBLISHER_METADATA_PUBLISHER_GUID => write_variant_guid(
            &guid,
            PublisherMetadataPropertyBufferSize,
            PublisherMetadataPropertyBuffer,
            PublisherMetadataPropertyBufferUsed,
        ),
        EVT_PUBLISHER_METADATA_RESOURCE_FILE_PATH
        | EVT_PUBLISHER_METADATA_PARAMETER_FILE_PATH
        | EVT_PUBLISHER_METADATA_MESSAGE_FILE_PATH => {
            let path = format!("C:\\Windows\\System32\\{pub_id}.dll");
            write_variant_string(
                &path,
                PublisherMetadataPropertyBufferSize,
                PublisherMetadataPropertyBuffer,
                PublisherMetadataPropertyBufferUsed,
            )
        }
        EVT_PUBLISHER_METADATA_HELP_LINK => write_variant_string(
            "",
            PublisherMetadataPropertyBufferSize,
            PublisherMetadataPropertyBuffer,
            PublisherMetadataPropertyBufferUsed,
        ),
        EVT_PUBLISHER_METADATA_PUBLISHER_MESSAGE_ID => write_variant_scalar(
            0xFFFF_FFFF,
            EVT_VAR_TYPE_UINT32,
            PublisherMetadataPropertyBufferSize,
            PublisherMetadataPropertyBuffer,
            PublisherMetadataPropertyBufferUsed,
        ),
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtSubscribe(
    Session: HANDLE,
    SignalEvent: HANDLE,
    ChannelPath: LPCWSTR,
    Query: LPCWSTR,
    _Bookmark: HANDLE,
    _Context: LPVOID,
    Callback: LPVOID,
    Flags: u32,
) -> HANDLE {
    if ChannelPath.is_null() || (SignalEvent.is_null() && Callback.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    if !SignalEvent.is_null() && !Callback.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let origin = Flags & 0xF;
    if origin != EVT_SUBSCRIBE_TO_FUTURE_EVENTS
        && origin != EVT_SUBSCRIBE_START_AT_OLDEST_RECORD
        && origin != EVT_SUBSCRIBE_START_AFTER_BOOKMARK
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let ch = from_wide(ChannelPath);
    if ch.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let q = if Query.is_null() { "*".to_string() } else { from_wide(Query) };
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    alloc_handle(
        &mut st,
        EvtHandle::Subscription {
            _channel: ch,
            _query: q,
            _signal_event: (!SignalEvent.is_null()).then_some(SignalEvent as usize),
        },
    )
}

pub unsafe extern "win64" fn EvtExportLog(
    Session: HANDLE,
    Path: LPCWSTR,
    _Query: LPCWSTR,
    TargetFilePath: LPCWSTR,
    _Flags: u32,
) -> BOOL {
    if Path.is_null() || TargetFilePath.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ch = from_wide(Path);
    let target = from_wide(TargetFilePath);
    if ch.is_empty() || target.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return FALSE;
    }
    let recs = st.events.get(&ch.to_ascii_lowercase()).cloned().unwrap_or_default();
    drop(st);

    let Some(host_path) = crate::path::to_host(&target) else {
        set_last_error(ERROR_PATH_NOT_FOUND);
        return FALSE;
    };
    let mut out = String::from("<Events>\n");
    for rec in &recs {
        out.push_str(&rec.to_xml());
        out.push('\n');
    }
    out.push_str("</Events>\n");
    match std::fs::write(&host_path, out.as_bytes()) {
        Ok(()) => TRUE,
        Err(e) => {
            set_last_error(errno_to_win32(e.raw_os_error().unwrap_or(libc::EIO)));
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtClearLog(
    Session: HANDLE,
    ChannelPath: LPCWSTR,
    TargetFilePath: LPCWSTR,
    Flags: u32,
) -> BOOL {
    if ChannelPath.is_null() || Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ch = from_wide(ChannelPath);
    if ch.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !TargetFilePath.is_null() && EvtExportLog(Session, ChannelPath, std::ptr::null(), TargetFilePath, 0) == FALSE {
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return FALSE;
    }
    let key = ch.to_ascii_lowercase();
    if !st.channels.contains_key(&key) {
        set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
        return FALSE;
    }
    st.events.remove(&key);
    TRUE
}

pub unsafe extern "win64" fn EvtOpenLog(
    Session: HANDLE,
    Path: LPCWSTR,
    Flags: u32,
) -> HANDLE {
    if Path.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let path_str = from_wide(Path);
    if path_str.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    let key = path_str.to_ascii_lowercase();
    alloc_handle(&mut st, EvtHandle::Log { channel_key: key, _flags: Flags })
}

pub unsafe extern "win64" fn EvtGetLogInfo(
    Log: HANDLE,
    PropertyId: u32,
    PropertyValueBufferSize: u32,
    PropertyValueBuffer: *mut EVT_VARIANT,
    PropertyValueBufferUsed: *mut u32,
) -> BOOL {
    if PropertyValueBufferUsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::Log { channel_key, .. }) = st.handles.get(&(Log as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let count = st.events.get(channel_key).map_or(0u64, |v| v.len() as u64);
    let oldest = st
        .events
        .get(channel_key)
        .and_then(|v| v.first().map(|r| r.record_id))
        .unwrap_or(0);
    drop(st);

    match PropertyId {
        EVT_LOG_CREATION_TIME | EVT_LOG_LAST_ACCESS_TIME | EVT_LOG_LAST_WRITE_TIME => {
            write_variant_scalar(now_filetime(), EVT_VAR_TYPE_FILETIME, PropertyValueBufferSize, PropertyValueBuffer, PropertyValueBufferUsed)
        }
        EVT_LOG_FILE_SIZE => {
            write_variant_scalar(count * 512, EVT_VAR_TYPE_UINT64, PropertyValueBufferSize, PropertyValueBuffer, PropertyValueBufferUsed)
        }
        EVT_LOG_ATTRIBUTES => {
            write_variant_scalar(0x20, EVT_VAR_TYPE_UINT32, PropertyValueBufferSize, PropertyValueBuffer, PropertyValueBufferUsed)
        }
        EVT_LOG_NUMBER_OF_LOG_RECORDS => {
            write_variant_scalar(count, EVT_VAR_TYPE_UINT64, PropertyValueBufferSize, PropertyValueBuffer, PropertyValueBufferUsed)
        }
        EVT_LOG_OLDEST_RECORD_NUMBER => {
            write_variant_scalar(oldest, EVT_VAR_TYPE_UINT64, PropertyValueBufferSize, PropertyValueBuffer, PropertyValueBufferUsed)
        }
        EVT_LOG_FULL => {
            write_variant_scalar(0, EVT_VAR_TYPE_BOOLEAN, PropertyValueBufferSize, PropertyValueBuffer, PropertyValueBufferUsed)
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtCreateBookmark(BookmarkXml: LPCWSTR) -> HANDLE {
    let xml = if BookmarkXml.is_null() {
        "<BookmarkList></BookmarkList>".to_string()
    } else {
        from_wide(BookmarkXml)
    };
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    alloc_handle(&mut st, EvtHandle::Bookmark { xml })
}

pub unsafe extern "win64" fn EvtUpdateBookmark(Bookmark: HANDLE, Event: HANDLE) -> BOOL {
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((ch, rec_id)) = st.handles.get(&(Event as usize)).and_then(|h| match h {
        EvtHandle::Event(r) => Some((r.channel.clone(), r.record_id)),
        _ => None,
    }) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(EvtHandle::Bookmark { xml }) = st.handles.get_mut(&(Bookmark as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    *xml = format!("<BookmarkList><Bookmark Channel='{ch}' RecordId='{rec_id}' IsCurrent='true'/></BookmarkList>");
    TRUE
}

pub unsafe extern "win64" fn EvtCancel(Object: HANDLE) -> BOOL {
    if Object.is_null() {
        return TRUE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.contains_key(&(Object as usize)) {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn EvtOpenPublisherEnum(Session: HANDLE, Flags: u32) -> HANDLE {
    if Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    alloc_handle(
        &mut st,
        EvtHandle::PublisherEnum {
            publishers: vec!["Microsoft-Windows-Eventlog".to_string()],
            cursor: 0,
        },
    )
}

pub unsafe extern "win64" fn EvtNextPublisherId(
    PublisherEnum: HANDLE,
    PublisherIdBufferSize: u32,
    PublisherIdBuffer: LPWSTR,
    PublisherIdBufferUsed: *mut u32,
) -> BOOL {
    if PublisherIdBufferUsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::PublisherEnum { publishers, cursor }) =
        st.handles.get_mut(&(PublisherEnum as usize))
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if *cursor >= publishers.len() {
        std::ptr::write_unaligned(PublisherIdBufferUsed, 0);
        set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    }
    let w = to_wide_z(&publishers[*cursor]);
    let needed = w.len() as u32;
    std::ptr::write_unaligned(PublisherIdBufferUsed, needed);
    if PublisherIdBuffer.is_null() || PublisherIdBufferSize < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_unaligned(PublisherIdBuffer as *mut u8, &w);
    *cursor += 1;
    TRUE
}

pub unsafe extern "win64" fn EvtGetExtendedStatus(
    BufferSize: u32,
    Buffer: LPWSTR,
    BufferUsed: *mut u32,
) -> BOOL {
    if BufferUsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(BufferUsed, 1);
    if Buffer.is_null() || BufferSize < 1 {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::write_unaligned(Buffer, 0);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    fn record_event(channel: &str, provider: &str, event_id: u16, level: u8, message: &str) -> u64 {
        let rec = EvtRecord::new(channel, provider, event_id, level, message);
        let id = rec.record_id;
        let key = channel.to_ascii_lowercase();
        let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        st.channels
            .entry(key.clone())
            .or_insert_with(|| ChannelConfig::default_for(channel, false, 0));
        st.events.entry(key).or_default().push(rec);
        id
    }

    #[test]
    fn exports_present_in_wevtapi_table() {
        for sym in [
            "EvtOpenSession",
            "EvtClose",
            "EvtOpenChannelConfig",
            "EvtGetChannelConfigProperty",
            "EvtSetChannelConfigProperty",
            "EvtSaveChannelConfig",
            "EvtOpenChannelEnum",
            "EvtNextChannelPath",
            "EvtQuery",
            "EvtNext",
            "EvtSeek",
            "EvtCreateRenderContext",
            "EvtRender",
            "EvtOpenPublisherMetadata",
            "EvtGetPublisherMetadataProperty",
            "EvtSubscribe",
            "EvtExportLog",
            "EvtClearLog",
        ] {
            assert!(crate::lookup("wevtapi.dll", sym).is_some(), "missing wevtapi.dll!{sym}");
        }
    }

    #[test]
    fn channel_config_get_set_save_and_enum() {
        unsafe {
            let sess = EvtOpenSession(EVT_RPC_LOGIN, std::ptr::null_mut(), 0, 0);
            assert!(!sess.is_null());

            let ch_name = to_wide_z("WevtapiUnitTestChannel");
            let cfg = EvtOpenChannelConfig(sess, ch_name.as_ptr(), 0);
            assert!(!cfg.is_null());

            // Query log file path size first (Wine test layout verification)
            let mut used = 0u32;
            assert_eq!(
                EvtGetChannelConfigProperty(
                    cfg,
                    EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH,
                    0,
                    0,
                    std::ptr::null_mut(),
                    &mut used
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(used > std::mem::size_of::<EVT_VARIANT>() as u32);

            let mut storage = vec![0u8; used as usize + 16];
            let var_ptr = storage.as_mut_ptr() as *mut EVT_VARIANT;
            (*var_ptr).Count = 0xDEAD_BEEF;
            assert_eq!(
                EvtGetChannelConfigProperty(
                    cfg,
                    EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH,
                    0,
                    used,
                    var_ptr,
                    &mut used
                ),
                TRUE
            );
            // Count is preserved for scalar strings per Windows/Wine tests
            assert_eq!((*var_ptr).Count, 0xDEAD_BEEF);
            assert_eq!((*var_ptr).Type, EVT_VAR_TYPE_STRING);
            let s = from_wide((*var_ptr).val as LPCWSTR);
            assert!(s.contains("WevtapiUnitTestChannel"));

            // Mutate MaxSize and save
            let new_max = EVT_VARIANT { val: 42 * 1024 * 1024, Count: 0, Type: EVT_VAR_TYPE_UINT64 };
            assert_eq!(EvtSetChannelConfigProperty(cfg, EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE, 0, &new_max), TRUE);
            assert_eq!(EvtSaveChannelConfig(cfg, 0), TRUE);
            assert_eq!(EvtClose(cfg), TRUE);

            // Reopen and verify persisted value
            let cfg2 = EvtOpenChannelConfig(sess, ch_name.as_ptr(), 0);
            let mut out_var = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            assert_eq!(
                EvtGetChannelConfigProperty(cfg2, EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE, 0, 16, &mut out_var, &mut used),
                TRUE
            );
            assert_eq!(out_var.Type, EVT_VAR_TYPE_UINT64);
            assert_eq!(out_var.val, 42 * 1024 * 1024);
            assert_eq!(EvtClose(cfg2), TRUE);

            // Enumerate channels
            let ch_enum = EvtOpenChannelEnum(sess, 0);
            assert!(!ch_enum.is_null());
            let mut found_app = false;
            loop {
                let mut wbuf = [0u16; 256];
                let mut cch = 0u32;
                if EvtNextChannelPath(ch_enum, wbuf.len() as u32, wbuf.as_mut_ptr(), &mut cch) == FALSE {
                    assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
                    break;
                }
                if from_wide(wbuf.as_ptr()) == "Application" {
                    found_app = true;
                }
            }
            assert!(found_app);
            assert_eq!(EvtClose(ch_enum), TRUE);
            assert_eq!(EvtClose(sess), TRUE);
            assert_eq!(EvtClose(sess), FALSE);
        }
    }

    #[test]
    fn query_next_seek_render_publisher_subscribe_and_clear() {
        unsafe {
            let ch = "WevtapiQueryTest";
            record_event(ch, "TestProvider", 1001, 4, "first message");
            record_event(ch, "TestProvider", 1002, 2, "second message");

            let ch_w = to_wide_z(ch);
            let q = EvtQuery(std::ptr::null_mut(), ch_w.as_ptr(), std::ptr::null(), EVT_QUERY_CHANNEL_PATH);
            assert!(!q.is_null());

            let mut evs = [std::ptr::null_mut(); 4];
            let mut ret = 0u32;
            assert_eq!(EvtNext(q, 4, evs.as_mut_ptr(), 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 2);

            // Render XML
            let mut used = 0u32;
            let mut pcount = 0u32;
            assert_eq!(
                EvtRender(std::ptr::null_mut(), evs[0], EVT_RENDER_EVENT_XML, 0, std::ptr::null_mut(), &mut used, &mut pcount),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut xml_buf = vec![0u16; (used as usize) / 2 + 1];
            assert_eq!(
                EvtRender(std::ptr::null_mut(), evs[0], EVT_RENDER_EVENT_XML, used, xml_buf.as_mut_ptr() as LPVOID, &mut used, &mut pcount),
                TRUE
            );
            let xml = from_wide(xml_buf.as_ptr());
            assert!(xml.contains("<EventID Qualifiers='0'>1001</EventID>"));
            assert!(xml.contains("first message"));

            // Render system values
            let ctx = EvtCreateRenderContext(0, std::ptr::null(), EVT_RENDER_CONTEXT_SYSTEM);
            assert!(!ctx.is_null());
            assert_eq!(EvtRender(ctx, evs[1], EVT_RENDER_EVENT_VALUES, 0, std::ptr::null_mut(), &mut used, &mut pcount), FALSE);
            assert_eq!(pcount, 18);
            let mut val_buf = vec![0u8; used as usize];
            assert_eq!(
                EvtRender(ctx, evs[1], EVT_RENDER_EVENT_VALUES, used, val_buf.as_mut_ptr() as LPVOID, &mut used, &mut pcount),
                TRUE
            );
            let vars = val_buf.as_ptr() as *const EVT_VARIANT;
            assert_eq!((*vars.add(2)).val, 1002); // EventID
            assert_eq!((*vars.add(4)).val, 2); // Level

            // Seek back to first and re-read
            assert_eq!(EvtSeek(q, 0, std::ptr::null_mut(), 0, EVT_SEEK_RELATIVE_TO_FIRST), TRUE);
            let mut ev_again: HANDLE = std::ptr::null_mut();
            assert_eq!(EvtNext(q, 1, &mut ev_again, 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 1);
            assert_eq!(EvtClose(ev_again), TRUE);
            assert_eq!(EvtClose(evs[0]), TRUE);
            assert_eq!(EvtClose(evs[1]), TRUE);
            assert_eq!(EvtClose(ctx), TRUE);
            assert_eq!(EvtClose(q), TRUE);

            // Publisher metadata
            let pub_w = to_wide_z("TestProvider");
            let pm = EvtOpenPublisherMetadata(std::ptr::null_mut(), pub_w.as_ptr(), std::ptr::null(), 0, 0);
            assert!(!pm.is_null());
            let mut guid_buf = [0u8; 64];
            assert_eq!(
                EvtGetPublisherMetadataProperty(pm, EVT_PUBLISHER_METADATA_PUBLISHER_GUID, 0, 64, guid_buf.as_mut_ptr() as *mut EVT_VARIANT, &mut used),
                TRUE
            );
            assert_eq!((*(guid_buf.as_ptr() as *const EVT_VARIANT)).Type, EVT_VAR_TYPE_GUID);
            assert_eq!(EvtClose(pm), TRUE);

            // Subscribe & ClearLog
            let sub = EvtSubscribe(
                std::ptr::null_mut(),
                0x100usize as HANDLE,
                ch_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                EVT_SUBSCRIBE_TO_FUTURE_EVENTS,
            );
            assert!(!sub.is_null());
            assert_eq!(EvtClose(sub), TRUE);

            assert_eq!(EvtClearLog(std::ptr::null_mut(), ch_w.as_ptr(), std::ptr::null(), 0), TRUE);
            let q2 = EvtQuery(std::ptr::null_mut(), ch_w.as_ptr(), std::ptr::null(), EVT_QUERY_CHANNEL_PATH);
            assert_eq!(EvtNext(q2, 1, &mut ev_again, 0, 0, &mut ret), FALSE);
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(EvtClose(q2), TRUE);

            // Log info & bookmark lifecycle
            record_event(ch, "TestProvider", 2001, 4, "bookmark event");
            let log_h = EvtOpenLog(std::ptr::null_mut(), ch_w.as_ptr(), 1);
            assert!(!log_h.is_null());
            let mut log_var = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            assert_eq!(EvtGetLogInfo(log_h, EVT_LOG_NUMBER_OF_LOG_RECORDS, 16, &mut log_var, &mut used), TRUE);
            assert_eq!(log_var.val, 1);
            assert_eq!(EvtClose(log_h), TRUE);

            let q3 = EvtQuery(std::ptr::null_mut(), ch_w.as_ptr(), std::ptr::null(), EVT_QUERY_CHANNEL_PATH);
            assert_eq!(EvtNext(q3, 1, &mut ev_again, 0, 0, &mut ret), TRUE);
            let bm = EvtCreateBookmark(std::ptr::null());
            assert!(!bm.is_null());
            assert_eq!(EvtUpdateBookmark(bm, ev_again), TRUE);
            let mut bm_buf = [0u16; 256];
            assert_eq!(
                EvtRender(std::ptr::null_mut(), bm, EVT_RENDER_BOOKMARK, (bm_buf.len() * 2) as u32, bm_buf.as_mut_ptr() as LPVOID, &mut used, &mut pcount),
                TRUE
            );
            assert!(from_wide(bm_buf.as_ptr()).contains("RecordId="));
            assert_eq!(EvtClose(bm), TRUE);
            assert_eq!(EvtClose(ev_again), TRUE);
            assert_eq!(EvtClose(q3), TRUE);
        }
    }

    #[test]
    fn evt_next_zero_size_and_odd_aligned_outputs() {
        unsafe {
            let ch = "WevtapiOddAlignTestChannel";
            record_event(ch, "OddProvider", 4242, 4, "odd payload");
            let ch_w = to_wide_z(ch);

            // EvtNext with EventsSize == 0 on a non-empty query must initialize *Returned = 0.
            let q = EvtQuery(std::ptr::null_mut(), ch_w.as_ptr(), std::ptr::null(), EVT_QUERY_CHANNEL_PATH);
            assert!(!q.is_null());
            let mut ret = 0xDEAD_BEEFu32;
            assert_eq!(EvtNext(q, 0, std::ptr::null_mut(), 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 0);

            // Cursor should not have advanced; next read still gets the event.
            let mut ev: HANDLE = std::ptr::null_mut();
            assert_eq!(EvtNext(q, 1, &mut ev, 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 1);

            // EvtRender XML into odd-aligned buffer
            let mut used = 0u32;
            let mut pcount = 0u32;
            assert_eq!(
                EvtRender(std::ptr::null_mut(), ev, EVT_RENDER_EVENT_XML, 0, std::ptr::null_mut(), &mut used, &mut pcount),
                FALSE
            );
            let mut xml_raw = vec![0u8; used as usize + 1];
            let odd_xml = xml_raw.as_mut_ptr().add(1);
            assert_eq!((odd_xml as usize) & 1, 1);
            assert_eq!(
                EvtRender(std::ptr::null_mut(), ev, EVT_RENDER_EVENT_XML, used, odd_xml as LPVOID, &mut used, &mut pcount),
                TRUE
            );
            assert!(from_wide(odd_xml as LPCWSTR).contains("odd payload"));

            // EvtRender system values into odd-aligned buffer
            let ctx = EvtCreateRenderContext(0, std::ptr::null(), EVT_RENDER_CONTEXT_SYSTEM);
            assert_eq!(
                EvtRender(ctx, ev, EVT_RENDER_EVENT_VALUES, 0, std::ptr::null_mut(), &mut used, &mut pcount),
                FALSE
            );
            let mut vals_raw = vec![0u8; used as usize + 1];
            let odd_vals = vals_raw.as_mut_ptr().add(1);
            assert_eq!(
                EvtRender(ctx, ev, EVT_RENDER_EVENT_VALUES, used, odd_vals as LPVOID, &mut used, &mut pcount),
                TRUE
            );
            let var0 = std::ptr::read_unaligned(odd_vals as *const EVT_VARIANT);
            assert_eq!(var0.Type, EVT_VAR_TYPE_STRING);
            assert_eq!(from_wide(var0.val as LPCWSTR), "OddProvider");

            // EvtRender user values into odd-aligned buffer
            let uctx = EvtCreateRenderContext(0, std::ptr::null(), EVT_RENDER_CONTEXT_USER);
            assert_eq!(
                EvtRender(uctx, ev, EVT_RENDER_EVENT_VALUES, 0, std::ptr::null_mut(), &mut used, &mut pcount),
                FALSE
            );
            let mut uvals_raw = vec![0u8; used as usize + 1];
            let odd_uvals = uvals_raw.as_mut_ptr().add(1);
            assert_eq!(
                EvtRender(uctx, ev, EVT_RENDER_EVENT_VALUES, used, odd_uvals as LPVOID, &mut used, &mut pcount),
                TRUE
            );
            let uvar0 = std::ptr::read_unaligned(odd_uvals as *const EVT_VARIANT);
            assert_eq!(from_wide(uvar0.val as LPCWSTR), "odd payload");

            // EvtGetChannelConfigProperty string into odd-aligned buffer
            let cfg = EvtOpenChannelConfig(std::ptr::null_mut(), ch_w.as_ptr(), 0);
            assert_eq!(
                EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH, 0, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            let mut cfg_raw = vec![0u8; used as usize + 1];
            let odd_cfg = cfg_raw.as_mut_ptr().add(1);
            assert_eq!(
                EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH, 0, used, odd_cfg as *mut EVT_VARIANT, &mut used),
                TRUE
            );
            let cvar = std::ptr::read_unaligned(odd_cfg as *const EVT_VARIANT);
            assert!(from_wide(cvar.val as LPCWSTR).contains(ch));

            // EvtNextChannelPath & EvtNextPublisherId into odd-aligned buffers
            let cenum = EvtOpenChannelEnum(std::ptr::null_mut(), 0);
            let mut ch_raw = [0u8; 513];
            let odd_ch = ch_raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(EvtNextChannelPath(cenum, 256, odd_ch, &mut used), TRUE);
            assert!(!from_wide(odd_ch).is_empty());

            let penum = EvtOpenPublisherEnum(std::ptr::null_mut(), 0);
            let mut pub_raw = [0u8; 513];
            let odd_pub = pub_raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(EvtNextPublisherId(penum, 256, odd_pub, &mut used), TRUE);
            assert!(!from_wide(odd_pub).is_empty());

            assert_eq!(EvtClose(penum), TRUE);
            assert_eq!(EvtClose(cenum), TRUE);
            assert_eq!(EvtClose(cfg), TRUE);
            assert_eq!(EvtClose(uctx), TRUE);
            assert_eq!(EvtClose(ctx), TRUE);
            assert_eq!(EvtClose(ev), TRUE);
            assert_eq!(EvtClose(q), TRUE);
        }
    }
}
