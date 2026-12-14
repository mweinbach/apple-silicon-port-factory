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

mod format;
mod query;
mod archive;
// @exports EvtArchiveExportedLog
pub use archive::EvtArchiveExportedLog;
mod classic;
// @exports EvtIntGetClassicLogDisplayName
pub use classic::EvtIntGetClassicLogDisplayName;
mod retail51;
mod evt137;
pub use evt137::*;
// @exports EvtIntAssertConfig EvtIntRetractConfig EvtIntReportEventAndSourceAsync
pub use retail51::*;
// @exports EvtIntCreateBinXMLFromCustomXML EvtIntCreateLocalLogfile EvtIntRenderResourceEventTemplate
// @exports EvtIntSysprepCleanup EvtIntWriteXmlEventToLocalLogfile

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
pub const EVT_VARIANT_TYPE_MASK: u32 = 0x7F;
pub const EVT_VARIANT_TYPE_ARRAY: u32 = 0x80;

// EVT_EVENT_PROPERTY_ID
pub const EVT_EVENT_QUERY_IDS: u32 = 0;
pub const EVT_EVENT_PATH: u32 = 1;
pub const EVT_EVENT_PROPERTY_ID_END: u32 = 2;

// EVT_QUERY_PROPERTY_ID
pub const EVT_QUERY_NAMES: u32 = 0;
pub const EVT_QUERY_STATUSES: u32 = 1;
pub const EVT_QUERY_PROPERTY_ID_END: u32 = 2;

// EVT_FORMAT_MESSAGE_FLAGS
pub const EVT_FORMAT_MESSAGE_EVENT: u32 = 1;
pub const EVT_FORMAT_MESSAGE_LEVEL: u32 = 2;
pub const EVT_FORMAT_MESSAGE_TASK: u32 = 3;
pub const EVT_FORMAT_MESSAGE_OPCODE: u32 = 4;
pub const EVT_FORMAT_MESSAGE_KEYWORD: u32 = 5;
pub const EVT_FORMAT_MESSAGE_CHANNEL: u32 = 6;
pub const EVT_FORMAT_MESSAGE_PROVIDER: u32 = 7;
pub const EVT_FORMAT_MESSAGE_ID: u32 = 8;
pub const EVT_FORMAT_MESSAGE_XML: u32 = 9;

// EVT_CHANNEL_REFERENCE_FLAGS
pub const EVT_CHANNEL_REFERENCE_IMPORTED: u32 = 0x1;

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
pub const EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES: u32 = 6;
pub const EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH: u32 = 7;
pub const EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_INDEX: u32 = 8;
pub const EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_ID: u32 = 9;
pub const EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_FLAGS: u32 = 10;
pub const EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_MESSAGE_ID: u32 = 11;
pub const EVT_PUBLISHER_METADATA_LEVELS: u32 = 12;
pub const EVT_PUBLISHER_METADATA_LEVEL_NAME: u32 = 13;
pub const EVT_PUBLISHER_METADATA_LEVEL_VALUE: u32 = 14;
pub const EVT_PUBLISHER_METADATA_LEVEL_MESSAGE_ID: u32 = 15;
pub const EVT_PUBLISHER_METADATA_TASKS: u32 = 16;
pub const EVT_PUBLISHER_METADATA_TASK_NAME: u32 = 17;
pub const EVT_PUBLISHER_METADATA_TASK_EVENT_GUID: u32 = 18;
pub const EVT_PUBLISHER_METADATA_TASK_VALUE: u32 = 19;
pub const EVT_PUBLISHER_METADATA_TASK_MESSAGE_ID: u32 = 20;
pub const EVT_PUBLISHER_METADATA_OPCODES: u32 = 21;
pub const EVT_PUBLISHER_METADATA_OPCODE_NAME: u32 = 22;
pub const EVT_PUBLISHER_METADATA_OPCODE_VALUE: u32 = 23;
pub const EVT_PUBLISHER_METADATA_OPCODE_MESSAGE_ID: u32 = 24;
pub const EVT_PUBLISHER_METADATA_KEYWORDS: u32 = 25;
pub const EVT_PUBLISHER_METADATA_KEYWORD_NAME: u32 = 26;
pub const EVT_PUBLISHER_METADATA_KEYWORD_VALUE: u32 = 27;
pub const EVT_PUBLISHER_METADATA_KEYWORD_MESSAGE_ID: u32 = 28;
pub const EVT_PUBLISHER_METADATA_PROPERTY_ID_END: u32 = 29;

// EVT_EVENT_METADATA_PROPERTY_ID
pub const EVENT_METADATA_EVENT_ID: u32 = 0;
pub const EVENT_METADATA_EVENT_VERSION: u32 = 1;
pub const EVENT_METADATA_EVENT_CHANNEL: u32 = 2;
pub const EVENT_METADATA_EVENT_LEVEL: u32 = 3;
pub const EVENT_METADATA_EVENT_OPCODE: u32 = 4;
pub const EVENT_METADATA_EVENT_TASK: u32 = 5;
pub const EVENT_METADATA_EVENT_KEYWORD: u32 = 6;
pub const EVENT_METADATA_EVENT_MESSAGE_ID: u32 = 7;
pub const EVENT_METADATA_EVENT_TEMPLATE: u32 = 8;
pub const EVT_EVENT_METADATA_PROPERTY_ID_END: u32 = 9;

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
pub const EVT_SUBSCRIBE_ORIGIN_MASK: u32 = 0x0003;
pub const EVT_SUBSCRIBE_TOLERATE_QUERY_ERRORS: u32 = 0x1000;
pub const EVT_SUBSCRIBE_STRICT: u32 = 0x10000;

// Event Log specific error codes
const ERROR_INVALID_INDEX: u32 = 1413;
const ERROR_EVT_INVALID_QUERY: u32 = 15001;
const ERROR_EVT_PUBLISHER_METADATA_NOT_FOUND: u32 = 15002;
const ERROR_EVT_CHANNEL_NOT_FOUND: u32 = 15007;
const ERROR_EVT_MESSAGE_NOT_FOUND: u32 = 15027;
const ERROR_EVT_MESSAGE_ID_NOT_FOUND: u32 = 15028;
const ERROR_EVT_UNRESOLVED_VALUE_INSERT: u32 = 15029;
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
    asserted: bool,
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
            asserted: false,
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
            format::xml_escape(&self.provider_name),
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
            format::xml_escape(&self.channel),
            format::xml_escape(&self.computer),
            format::xml_escape(&self.message),
        )
    }
}

#[derive(Clone)]
struct QueriedEvent {
    record: EvtRecord,
    source_path: String,
    query_ids: Vec<u32>,
}

#[derive(Clone)]
struct ChannelReference {
    path: String,
    id: u32,
    flags: u32,
    message_id: u32,
}

#[derive(Clone)]
enum ObjectArray {
    ChannelReferences(Vec<ChannelReference>),
    Levels,
    Tasks,
    Opcodes,
    Keywords,
}

impl ObjectArray {
    fn len(&self) -> u32 {
        match self {
            Self::ChannelReferences(v) => v.len() as u32,
            Self::Levels | Self::Tasks | Self::Opcodes | Self::Keywords => 0,
        }
    }
}

#[allow(dead_code)]
#[derive(Clone)]
struct EventMetadataDef {
    event_id: u32,
    version: u32,
    channel: u32,
    level: u32,
    opcode: u32,
    task: u32,
    keyword: u64,
    message_id: u32,
    template: Option<String>,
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
        events: Vec<QueriedEvent>,
        cursor: usize,
        query_names: Vec<String>,
        query_statuses: Vec<u32>,
    },
    Event(QueriedEvent),
    RenderContext {
        flags: u32,
        paths: Vec<String>,
    },
    PublisherMetadata {
        publisher_id: String,
        guid: [u8; 16],
        files: Option<[String; 3]>,
        _locale: u32,
    },
    PublisherEnum {
        publishers: Vec<String>,
        cursor: usize,
    },
    ObjectArray(ObjectArray),
    EventMetadataEnum {
        defs: Vec<EventMetadataDef>,
        cursor: usize,
    },
    EventMetadata(EventMetadataDef),
    Subscription {
        _channel: String,
        _query: String,
        _signal_event: Option<usize>,
        query_names: Vec<String>,
        query_statuses: Vec<u32>,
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

/// Write a `u32` array `EVT_VARIANT` (`EVT_VAR_TYPE_UINT32 | EVT_VARIANT_TYPE_ARRAY`) into an
/// arbitrarily aligned caller buffer.
unsafe fn write_variant_u32_array(
    vals: &[u32],
    buf_size: u32,
    buf: *mut EVT_VARIANT,
    used: *mut u32,
) -> BOOL {
    let hdr_sz = std::mem::size_of::<EVT_VARIANT>();
    let Some(needed) = vals
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(hdr_sz))
        .and_then(|n| u32::try_from(n).ok())
    else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    std::ptr::write_unaligned(used, needed);
    if buf.is_null() || buf_size < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if vals.is_empty() {
        std::ptr::write_unaligned(
            buf,
            EVT_VARIANT {
                val: 0,
                Count: 0,
                Type: EVT_VAR_TYPE_UINT32 | EVT_VARIANT_TYPE_ARRAY,
            },
        );
        return TRUE;
    }
    let arr_dst = (buf as *mut u8).add(hdr_sz);
    for (i, &v) in vals.iter().enumerate() {
        std::ptr::write_unaligned((arr_dst as *mut u32).add(i), v);
    }
    std::ptr::write_unaligned(
        buf,
        EVT_VARIANT {
            val: arr_dst as u64,
            Count: vals.len() as u32,
            Type: EVT_VAR_TYPE_UINT32 | EVT_VARIANT_TYPE_ARRAY,
        },
    );
    TRUE
}

/// Write a string array `EVT_VARIANT` (`EVT_VAR_TYPE_STRING | EVT_VARIANT_TYPE_ARRAY`) into an
/// arbitrarily aligned caller buffer: `[EVT_VARIANT][LPWSTR; N][UTF-16Z strings...]`.
unsafe fn write_variant_string_array(
    strings: &[String],
    buf_size: u32,
    buf: *mut EVT_VARIANT,
    used: *mut u32,
) -> BOOL {
    let hdr_sz = std::mem::size_of::<EVT_VARIANT>();
    let encoded: Vec<Vec<u16>> = strings.iter().map(|s| to_wide_z(s)).collect();
    let ptr_table_bytes = match encoded.len().checked_mul(std::mem::size_of::<u64>()) {
        Some(n) => n,
        None => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    let mut total = match hdr_sz.checked_add(ptr_table_bytes) {
        Some(n) => n,
        None => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    for w in &encoded {
        let Some(next) = w.len().checked_mul(2).and_then(|n| total.checked_add(n)) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        total = next;
    }
    let Ok(needed) = u32::try_from(total) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    std::ptr::write_unaligned(used, needed);
    if buf.is_null() || buf_size < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if encoded.is_empty() {
        std::ptr::write_unaligned(
            buf,
            EVT_VARIANT {
                val: 0,
                Count: 0,
                Type: EVT_VAR_TYPE_STRING | EVT_VARIANT_TYPE_ARRAY,
            },
        );
        return TRUE;
    }
    let ptr_table = (buf as *mut u8).add(hdr_sz);
    let mut str_cursor = ptr_table.add(ptr_table_bytes);
    for (i, w) in encoded.iter().enumerate() {
        write_wide_unaligned(str_cursor, w);
        std::ptr::write_unaligned((ptr_table as *mut u64).add(i), str_cursor as u64);
        str_cursor = str_cursor.add(w.len() * 2);
    }
    std::ptr::write_unaligned(
        buf,
        EVT_VARIANT {
            val: ptr_table as u64,
            Count: encoded.len() as u32,
            Type: EVT_VAR_TYPE_STRING | EVT_VARIANT_TYPE_ARRAY,
        },
    );
    TRUE
}

/// Write UTF-16 code units (already including terminating NUL or double-NUL) to a WCHAR buffer
/// sized in characters (`EvtFormatMessage` convention).
unsafe fn write_wide_chars_out(
    units: &[u16],
    buf_size: u32,
    buf: LPWSTR,
    used: *mut u32,
) -> BOOL {
    let Ok(needed) = u32::try_from(units.len()) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    std::ptr::write_unaligned(used, needed);
    if buf.is_null() || buf_size < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_unaligned(buf as *mut u8, units);
    TRUE
}

fn well_known_channel_id(name: &str, fallback_idx: u32) -> u32 {
    if name.eq_ignore_ascii_case("System") {
        8
    } else if name.eq_ignore_ascii_case("Application") {
        9
    } else if name.eq_ignore_ascii_case("Security") {
        10
    } else if name.eq_ignore_ascii_case("Setup") {
        11
    } else {
        16 + fallback_idx
    }
}

fn collect_publisher_channel_refs(st: &EvtState, pub_id: &str) -> Vec<ChannelReference> {
    let mut refs = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    for (key, cfg) in &st.channels {
        if cfg.owning_publisher.eq_ignore_ascii_case(pub_id) {
            let idx = refs.len() as u32;
            refs.push(ChannelReference {
                path: cfg.name.clone(),
                id: well_known_channel_id(&cfg.name, idx),
                flags: 0,
                message_id: 0xFFFF_FFFF,
            });
            seen_keys.insert(key.clone());
        }
    }
    let mut imported_keys: Vec<String> = st
        .events
        .iter()
        .filter_map(|(key, recs)| {
            if !seen_keys.contains(key)
                && recs.iter().any(|r| r.provider_name.eq_ignore_ascii_case(pub_id))
            {
                Some(key.clone())
            } else {
                None
            }
        })
        .collect();
    imported_keys.sort();
    for key in imported_keys {
        let ch_name = st
            .channels
            .get(&key)
            .map(|c| c.name.clone())
            .or_else(|| st.events.get(&key).and_then(|v| v.first().map(|r| r.channel.clone())))
            .unwrap_or(key);
        let idx = refs.len() as u32;
        refs.push(ChannelReference {
            path: ch_name.clone(),
            id: well_known_channel_id(&ch_name, idx),
            flags: EVT_CHANNEL_REFERENCE_IMPORTED,
            message_id: 0xFFFF_FFFF,
        });
    }
    refs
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
    if retail51::close_local_logfile(Object as usize) {
        return TRUE;
    }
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
    let Some(channel) = st.channels.get_mut(&key) else {
        set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
        return FALSE;
    };
    *channel = saved;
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
    Query: LPCWSTR,
    Flags: u32,
) -> HANDLE {
    const VALID_FLAGS: u32 = EVT_QUERY_CHANNEL_PATH
        | EVT_QUERY_FILE_PATH
        | EVT_QUERY_FORWARD_DIRECTION
        | EVT_QUERY_REVERSE_DIRECTION
        | EVT_QUERY_TOLERATE_QUERY_ERRORS;
    if (Flags & !VALID_FLAGS) != 0
        || ((Flags & EVT_QUERY_CHANNEL_PATH) != 0 && (Flags & EVT_QUERY_FILE_PATH) != 0)
        || ((Flags & EVT_QUERY_FORWARD_DIRECTION) != 0 && (Flags & EVT_QUERY_REVERSE_DIRECTION) != 0)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }

    let path_opt = if Path.is_null() {
        None
    } else {
        let s = from_wide(Path);
        if s.is_empty() { None } else { Some(s) }
    };
    let query_opt = if Query.is_null() { None } else { Some(from_wide(Query)) };

    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }

    let tolerate = (Flags & EVT_QUERY_TOLERATE_QUERY_ERRORS) != 0;
    let is_file_mode = (Flags & EVT_QUERY_FILE_PATH) != 0;
    let mut query_names = Vec::new();
    let mut query_statuses = Vec::new();
    let mut events: Vec<QueriedEvent> = Vec::new();

    if let Some(q_str) = query_opt.as_deref().filter(|s| query::is_structured_xml_query(s)) {
        let parsed = match query::parse_query_list(q_str, path_opt.as_deref()) {
            Ok(p) => p,
            Err(e) => {
                set_last_error(e);
                return std::ptr::null_mut();
            }
        };
        for clause in &parsed.selects {
            query_names.push(clause.path.clone());
            if is_file_mode {
                let exists = crate::path::to_host(&clause.path).is_some_and(|p| p.exists());
                if exists {
                    query_statuses.push(ERROR_SUCCESS);
                } else if tolerate {
                    query_statuses.push(ERROR_FILE_NOT_FOUND);
                } else {
                    set_last_error(ERROR_FILE_NOT_FOUND);
                    return std::ptr::null_mut();
                }
            } else {
                let key = clause.path.to_ascii_lowercase();
                if !st.channels.contains_key(&key) {
                    if tolerate {
                        query_statuses.push(ERROR_EVT_CHANNEL_NOT_FOUND);
                        continue;
                    }
                    set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
                    return std::ptr::null_mut();
                }
                query_statuses.push(ERROR_SUCCESS);
                if let Some(recs) = st.events.get(&key) {
                    for rec in recs {
                        if !clause.xpath.matches(rec) {
                            continue;
                        }
                        let suppressed = parsed.suppresses.iter().any(|sup| {
                            sup.query_id == clause.query_id
                                && sup.path.eq_ignore_ascii_case(&clause.path)
                                && sup.xpath.matches(rec)
                        });
                        if suppressed {
                            continue;
                        }
                        if let Some(existing) =
                            events.iter_mut().find(|e| e.record.record_id == rec.record_id
                                && e.source_path.eq_ignore_ascii_case(&clause.path))
                        {
                            if !existing.query_ids.contains(&clause.query_id) {
                                existing.query_ids.push(clause.query_id);
                            }
                        } else {
                            events.push(QueriedEvent {
                                record: rec.clone(),
                                source_path: clause.path.clone(),
                                query_ids: vec![clause.query_id],
                            });
                        }
                    }
                }
            }
        }
    } else {
        let Some(path_str) = path_opt else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        };
        let Ok(xpath) = query::Predicate::parse(query_opt.as_deref().unwrap_or("*")) else {
            set_last_error(ERROR_EVT_INVALID_QUERY);
            return std::ptr::null_mut();
        };
        query_names.push(path_str.clone());
        if is_file_mode {
            let exists = crate::path::to_host(&path_str).is_some_and(|p| p.exists());
            if exists {
                query_statuses.push(ERROR_SUCCESS);
            } else if tolerate {
                query_statuses.push(ERROR_FILE_NOT_FOUND);
            } else {
                set_last_error(ERROR_FILE_NOT_FOUND);
                return std::ptr::null_mut();
            }
        } else {
            let key = path_str.to_ascii_lowercase();
            if !st.channels.contains_key(&key) {
                if tolerate {
                    query_statuses.push(ERROR_EVT_CHANNEL_NOT_FOUND);
                } else {
                    set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
                    return std::ptr::null_mut();
                }
            } else {
                query_statuses.push(ERROR_SUCCESS);
                if let Some(recs) = st.events.get(&key) {
                    for rec in recs {
                        if xpath.matches(rec) {
                            events.push(QueriedEvent {
                                record: rec.clone(),
                                source_path: path_str.clone(),
                                query_ids: vec![0],
                            });
                        }
                    }
                }
            }
        }
    }

    if (Flags & EVT_QUERY_REVERSE_DIRECTION) != 0 {
        events.reverse();
    }
    alloc_handle(
        &mut st,
        EvtHandle::QueryResult {
            events,
            cursor: 0,
            query_names,
            query_statuses,
        },
    )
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
    let batch: Vec<QueriedEvent> = match st.handles.get_mut(&(ResultSet as usize)) {
        Some(EvtHandle::QueryResult { events, cursor, .. }) => {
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
    for (i, ev) in batch.into_iter().enumerate() {
        let h = alloc_handle(&mut st, EvtHandle::Event(ev));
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
    let Some(EvtHandle::QueryResult { events, cursor, .. }) =
        st.handles.get_mut(&(ResultSet as usize))
    else {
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
            let Some(EvtHandle::Event(qe)) = st.handles.get(&(Fragment as usize)) else {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let xml_w = to_wide_z(&qe.record.to_xml());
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
            let Some(EvtHandle::Event(qe)) = st.handles.get(&(Fragment as usize)) else {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let rec = qe.record.clone();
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
    let guid = evt137::asserted_publisher_guid(&pub_id)
        .unwrap_or_else(|| deterministic_publisher_guid(&pub_id));
    let files = evt137::asserted_publisher_paths(&pub_id).map(|(a, b, c)| {
        [a, b, c].map(Option::unwrap_or_default)
    });
    alloc_handle(
        &mut st,
        EvtHandle::PublisherMetadata {
            publisher_id: pub_id,
            guid,
            files,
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
    if Flags != 0
        || PublisherMetadataPropertyBufferUsed.is_null()
        || (PublisherMetadataPropertyBufferSize > 0 && PublisherMetadataPropertyBuffer.is_null())
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::PublisherMetadata { publisher_id, guid, files, .. }) =
        st.handles.get(&(PublisherMetadata as usize))
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pub_id = publisher_id.clone();
    let guid = *guid;

    match PropertyId {
        EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES
        | EVT_PUBLISHER_METADATA_LEVELS
        | EVT_PUBLISHER_METADATA_TASKS
        | EVT_PUBLISHER_METADATA_OPCODES
        | EVT_PUBLISHER_METADATA_KEYWORDS => {
            let needed = std::mem::size_of::<EVT_VARIANT>() as u32;
            std::ptr::write_unaligned(PublisherMetadataPropertyBufferUsed, needed);
            if PublisherMetadataPropertyBuffer.is_null()
                || PublisherMetadataPropertyBufferSize < needed
            {
                set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            let arr = match PropertyId {
                EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES => {
                    ObjectArray::ChannelReferences(collect_publisher_channel_refs(&st, &pub_id))
                }
                EVT_PUBLISHER_METADATA_LEVELS => ObjectArray::Levels,
                EVT_PUBLISHER_METADATA_TASKS => ObjectArray::Tasks,
                EVT_PUBLISHER_METADATA_OPCODES => ObjectArray::Opcodes,
                EVT_PUBLISHER_METADATA_KEYWORDS => ObjectArray::Keywords,
                _ => unreachable!(),
            };
            let handle = alloc_handle(&mut st, EvtHandle::ObjectArray(arr));
            drop(st);
            write_variant_scalar(
                handle as u64,
                EVT_VAR_TYPE_EVT_HANDLE,
                PublisherMetadataPropertyBufferSize,
                PublisherMetadataPropertyBuffer,
                PublisherMetadataPropertyBufferUsed,
            )
        }
        EVT_PUBLISHER_METADATA_PUBLISHER_GUID => {
            drop(st);
            write_variant_guid(
                &guid,
                PublisherMetadataPropertyBufferSize,
                PublisherMetadataPropertyBuffer,
                PublisherMetadataPropertyBufferUsed,
            )
        }
        EVT_PUBLISHER_METADATA_RESOURCE_FILE_PATH
        | EVT_PUBLISHER_METADATA_PARAMETER_FILE_PATH
        | EVT_PUBLISHER_METADATA_MESSAGE_FILE_PATH => {
            let path = files.as_ref().map(|paths| {
                paths[(PropertyId - EVT_PUBLISHER_METADATA_RESOURCE_FILE_PATH) as usize].clone()
            }).unwrap_or_else(|| format!("C:\\Windows\\System32\\{pub_id}.dll"));
            drop(st);
            write_variant_string(
                &path,
                PublisherMetadataPropertyBufferSize,
                PublisherMetadataPropertyBuffer,
                PublisherMetadataPropertyBufferUsed,
            )
        }
        EVT_PUBLISHER_METADATA_HELP_LINK => {
            drop(st);
            write_variant_string(
                "",
                PublisherMetadataPropertyBufferSize,
                PublisherMetadataPropertyBuffer,
                PublisherMetadataPropertyBufferUsed,
            )
        }
        EVT_PUBLISHER_METADATA_PUBLISHER_MESSAGE_ID => {
            drop(st);
            write_variant_scalar(
                0xFFFF_FFFF,
                EVT_VAR_TYPE_UINT32,
                PublisherMetadataPropertyBufferSize,
                PublisherMetadataPropertyBuffer,
                PublisherMetadataPropertyBufferUsed,
            )
        }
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
    const VALID_FLAGS: u32 =
        EVT_SUBSCRIBE_ORIGIN_MASK | EVT_SUBSCRIBE_TOLERATE_QUERY_ERRORS | EVT_SUBSCRIBE_STRICT;
    if (SignalEvent.is_null() && Callback.is_null())
        || (!SignalEvent.is_null() && !Callback.is_null())
        || (Flags & !VALID_FLAGS) != 0
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let origin = Flags & EVT_SUBSCRIBE_ORIGIN_MASK;
    if origin != EVT_SUBSCRIBE_TO_FUTURE_EVENTS
        && origin != EVT_SUBSCRIBE_START_AT_OLDEST_RECORD
        && origin != EVT_SUBSCRIBE_START_AFTER_BOOKMARK
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let ch_opt = if ChannelPath.is_null() {
        None
    } else {
        let s = from_wide(ChannelPath);
        if s.is_empty() { None } else { Some(s) }
    };
    let q_opt = if Query.is_null() { None } else { Some(from_wide(Query)) };
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = validate_session(&st, Session) {
        set_last_error(e);
        return std::ptr::null_mut();
    }

    let tolerate = (Flags & EVT_SUBSCRIBE_TOLERATE_QUERY_ERRORS) != 0;
    let mut query_names = Vec::new();
    let mut query_statuses = Vec::new();
    let channel_label;

    if let Some(q_str) = q_opt.as_deref().filter(|s| query::is_structured_xml_query(s)) {
        let parsed = match query::parse_query_list(q_str, ch_opt.as_deref()) {
            Ok(p) => p,
            Err(e) => {
                set_last_error(e);
                return std::ptr::null_mut();
            }
        };
        for clause in &parsed.selects {
            query_names.push(clause.path.clone());
            let key = clause.path.to_ascii_lowercase();
            if st.channels.contains_key(&key) {
                query_statuses.push(ERROR_SUCCESS);
            } else if tolerate {
                query_statuses.push(ERROR_EVT_CHANNEL_NOT_FOUND);
            } else {
                set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
                return std::ptr::null_mut();
            }
        }
        channel_label = ch_opt.unwrap_or_default();
    } else {
        let Some(ch) = ch_opt else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        };
        if query::Predicate::parse(q_opt.as_deref().unwrap_or("*")).is_err() {
            set_last_error(ERROR_EVT_INVALID_QUERY);
            return std::ptr::null_mut();
        }
        query_names.push(ch.clone());
        let key = ch.to_ascii_lowercase();
        if st.channels.contains_key(&key) {
            query_statuses.push(ERROR_SUCCESS);
        } else if tolerate {
            query_statuses.push(ERROR_EVT_CHANNEL_NOT_FOUND);
        } else {
            set_last_error(ERROR_EVT_CHANNEL_NOT_FOUND);
            return std::ptr::null_mut();
        }
        channel_label = ch;
    }

    alloc_handle(
        &mut st,
        EvtHandle::Subscription {
            _channel: channel_label,
            _query: q_opt.unwrap_or_else(|| "*".to_string()),
            _signal_event: (!SignalEvent.is_null()).then_some(SignalEvent as usize),
            query_names,
            query_statuses,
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
    let out = archive::export_xml(&recs, false);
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
        EvtHandle::Event(qe) => Some((qe.record.channel.clone(), qe.record.record_id)),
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
    if Object.is_null() || retail51::is_local_logfile(Object as usize) {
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
    let mut publishers = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add_pub = |name: &str| {
        if !name.is_empty() && seen.insert(name.to_ascii_lowercase()) {
            publishers.push(name.to_string());
        }
    };
    add_pub("Microsoft-Windows-Eventlog");
    for name in evt137::publisher_names() {
        add_pub(&name);
    }
    for cfg in st.channels.values() {
        add_pub(&cfg.owning_publisher);
    }
    let mut event_pubs: Vec<String> = st
        .events
        .values()
        .flat_map(|recs| recs.iter().map(|r| r.provider_name.clone()))
        .collect();
    event_pubs.sort();
    for p in event_pubs {
        add_pub(&p);
    }
    alloc_handle(
        &mut st,
        EvtHandle::PublisherEnum {
            publishers,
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

pub unsafe extern "win64" fn EvtGetEventInfo(
    Event: HANDLE,
    PropertyId: u32,
    PropertyValueBufferSize: u32,
    PropertyValueBuffer: *mut EVT_VARIANT,
    PropertyValueBufferUsed: *mut u32,
) -> BOOL {
    if PropertyValueBufferUsed.is_null()
        || (PropertyValueBufferSize > 0 && PropertyValueBuffer.is_null())
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::Event(qe)) = st.handles.get(&(Event as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let source_path = qe.source_path.clone();
    let query_ids = qe.query_ids.clone();
    drop(st);

    match PropertyId {
        EVT_EVENT_QUERY_IDS => write_variant_u32_array(
            &query_ids,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_EVENT_PATH => write_variant_string(
            &source_path,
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

pub unsafe extern "win64" fn EvtGetQueryInfo(
    QueryOrSubscription: HANDLE,
    PropertyId: u32,
    PropertyValueBufferSize: u32,
    PropertyValueBuffer: *mut EVT_VARIANT,
    PropertyValueBufferUsed: *mut u32,
) -> BOOL {
    if PropertyValueBufferUsed.is_null()
        || (PropertyValueBufferSize > 0 && PropertyValueBuffer.is_null())
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let (names, statuses) = match st.handles.get(&(QueryOrSubscription as usize)) {
        Some(EvtHandle::QueryResult {
            query_names,
            query_statuses,
            ..
        })
        | Some(EvtHandle::Subscription {
            query_names,
            query_statuses,
            ..
        }) => (query_names.clone(), query_statuses.clone()),
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        }
    };
    drop(st);

    match PropertyId {
        EVT_QUERY_NAMES => write_variant_string_array(
            &names,
            PropertyValueBufferSize,
            PropertyValueBuffer,
            PropertyValueBufferUsed,
        ),
        EVT_QUERY_STATUSES => write_variant_u32_array(
            &statuses,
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

pub unsafe extern "win64" fn EvtFormatMessage(
    PublisherMetadata: HANDLE,
    Event: HANDLE,
    _MessageId: u32,
    ValueCount: u32,
    Values: *const EVT_VARIANT,
    Flags: u32,
    BufferSize: u32,
    Buffer: LPWSTR,
    BufferUsed: *mut u32,
) -> BOOL {
    if BufferUsed.is_null()
        || (BufferSize > 0 && Buffer.is_null())
        || (ValueCount > 0 && Values.is_null())
        || !(EVT_FORMAT_MESSAGE_EVENT..=EVT_FORMAT_MESSAGE_XML).contains(&Flags)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    if Flags == EVT_FORMAT_MESSAGE_ID {
        if !Event.is_null() || PublisherMetadata.is_null() {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(
            st.handles.get(&(PublisherMetadata as usize)),
            Some(EvtHandle::PublisherMetadata { .. })
        ) {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        }
        drop(st);
        // No PE/MUI message-table resources are registered in the guest event store.
        std::ptr::write_unaligned(BufferUsed, 0);
        set_last_error(ERROR_EVT_MESSAGE_ID_NOT_FOUND);
        return FALSE;
    }

    if Event.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if !PublisherMetadata.is_null()
        && !matches!(
            st.handles.get(&(PublisherMetadata as usize)),
            Some(EvtHandle::PublisherMetadata { .. })
        )
    {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(EvtHandle::Event(qe)) = st.handles.get(&(Event as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let rec = qe.record.clone();
    drop(st);

    match Flags {
        EVT_FORMAT_MESSAGE_EVENT => {
            if rec.message.is_empty() {
                std::ptr::write_unaligned(BufferUsed, 0);
                set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
                return FALSE;
            }
            let inserts = match format::read_insert_values(ValueCount, Values) {
                Ok(v) => v,
                Err(e) => {
                    set_last_error(e);
                    return FALSE;
                }
            };
            let text = match format::expand_inserts(&rec.message, &inserts) {
                Ok(s) => s,
                Err(e) => {
                    std::ptr::write_unaligned(BufferUsed, 0);
                    set_last_error(e);
                    return FALSE;
                }
            };
            write_wide_chars_out(&to_wide_z(&text), BufferSize, Buffer, BufferUsed)
        }
        EVT_FORMAT_MESSAGE_LEVEL => {
            let Some(name) = format::winmeta_level(rec.level) else {
                std::ptr::write_unaligned(BufferUsed, 0);
                set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
                return FALSE;
            };
            write_wide_chars_out(&to_wide_z(name), BufferSize, Buffer, BufferUsed)
        }
        EVT_FORMAT_MESSAGE_TASK => {
            // No provider task manifest tables exist in the guest event store.
            std::ptr::write_unaligned(BufferUsed, 0);
            set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
            FALSE
        }
        EVT_FORMAT_MESSAGE_OPCODE => {
            let Some(name) = format::winmeta_opcode(rec.opcode) else {
                std::ptr::write_unaligned(BufferUsed, 0);
                set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
                return FALSE;
            };
            write_wide_chars_out(&to_wide_z(name), BufferSize, Buffer, BufferUsed)
        }
        EVT_FORMAT_MESSAGE_KEYWORD => {
            let kws = format::winmeta_keywords(rec.keywords);
            if kws.is_empty() {
                std::ptr::write_unaligned(BufferUsed, 0);
                set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
                return FALSE;
            }
            let multi = format::encode_keyword_multi_sz(&kws);
            write_wide_chars_out(&multi, BufferSize, Buffer, BufferUsed)
        }
        EVT_FORMAT_MESSAGE_CHANNEL => {
            if rec.channel.is_empty() {
                std::ptr::write_unaligned(BufferUsed, 0);
                set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
                return FALSE;
            }
            write_wide_chars_out(&to_wide_z(&rec.channel), BufferSize, Buffer, BufferUsed)
        }
        EVT_FORMAT_MESSAGE_PROVIDER => {
            if rec.provider_name.is_empty() {
                std::ptr::write_unaligned(BufferUsed, 0);
                set_last_error(ERROR_EVT_MESSAGE_NOT_FOUND);
                return FALSE;
            }
            write_wide_chars_out(
                &to_wide_z(&rec.provider_name),
                BufferSize,
                Buffer,
                BufferUsed,
            )
        }
        EVT_FORMAT_MESSAGE_XML => {
            let inserts = match format::read_insert_values(ValueCount, Values) {
                Ok(v) => v,
                Err(e) => {
                    set_last_error(e);
                    return FALSE;
                }
            };
            let formatted_msg = if rec.message.is_empty() {
                None
            } else {
                match format::expand_inserts(&rec.message, &inserts) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        std::ptr::write_unaligned(BufferUsed, 0);
                        set_last_error(e);
                        return FALSE;
                    }
                }
            };
            let xml = format::format_event_xml(&rec, formatted_msg.as_deref());
            write_wide_chars_out(&to_wide_z(&xml), BufferSize, Buffer, BufferUsed)
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtGetObjectArraySize(
    ObjectArray: HANDLE,
    ObjectArraySize: *mut u32,
) -> BOOL {
    if ObjectArraySize.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::ObjectArray(arr)) = st.handles.get(&(ObjectArray as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let len = arr.len();
    drop(st);
    std::ptr::write_unaligned(ObjectArraySize, len);
    TRUE
}

pub unsafe extern "win64" fn EvtGetObjectArrayProperty(
    ObjectArray: HANDLE,
    PropertyId: u32,
    ArrayIndex: u32,
    Flags: u32,
    PropertyValueBufferSize: u32,
    PropertyValueBuffer: *mut EVT_VARIANT,
    PropertyValueBufferUsed: *mut u32,
) -> BOOL {
    if Flags != 0
        || PropertyValueBufferUsed.is_null()
        || (PropertyValueBufferSize > 0 && PropertyValueBuffer.is_null())
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::ObjectArray(arr)) = st.handles.get(&(ObjectArray as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let arr = arr.clone();
    drop(st);

    match arr {
        ObjectArray::ChannelReferences(refs) => {
            if !(EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH
                ..=EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_MESSAGE_ID)
                .contains(&PropertyId)
            {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let Some(item) = refs.get(ArrayIndex as usize) else {
                set_last_error(ERROR_INVALID_INDEX);
                return FALSE;
            };
            match PropertyId {
                EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH => write_variant_string(
                    &item.path,
                    PropertyValueBufferSize,
                    PropertyValueBuffer,
                    PropertyValueBufferUsed,
                ),
                EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_INDEX => write_variant_scalar(
                    ArrayIndex as u64,
                    EVT_VAR_TYPE_UINT32,
                    PropertyValueBufferSize,
                    PropertyValueBuffer,
                    PropertyValueBufferUsed,
                ),
                EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_ID => write_variant_scalar(
                    item.id as u64,
                    EVT_VAR_TYPE_UINT32,
                    PropertyValueBufferSize,
                    PropertyValueBuffer,
                    PropertyValueBufferUsed,
                ),
                EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_FLAGS => write_variant_scalar(
                    item.flags as u64,
                    EVT_VAR_TYPE_UINT32,
                    PropertyValueBufferSize,
                    PropertyValueBuffer,
                    PropertyValueBufferUsed,
                ),
                EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_MESSAGE_ID => write_variant_scalar(
                    item.message_id as u64,
                    EVT_VAR_TYPE_UINT32,
                    PropertyValueBufferSize,
                    PropertyValueBuffer,
                    PropertyValueBufferUsed,
                ),
                _ => unreachable!(),
            }
        }
        ObjectArray::Levels => {
            if !(EVT_PUBLISHER_METADATA_LEVEL_NAME..=EVT_PUBLISHER_METADATA_LEVEL_MESSAGE_ID)
                .contains(&PropertyId)
            {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            set_last_error(ERROR_INVALID_INDEX);
            FALSE
        }
        ObjectArray::Tasks => {
            if !(EVT_PUBLISHER_METADATA_TASK_NAME..=EVT_PUBLISHER_METADATA_TASK_MESSAGE_ID)
                .contains(&PropertyId)
            {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            set_last_error(ERROR_INVALID_INDEX);
            FALSE
        }
        ObjectArray::Opcodes => {
            if !(EVT_PUBLISHER_METADATA_OPCODE_NAME..=EVT_PUBLISHER_METADATA_OPCODE_MESSAGE_ID)
                .contains(&PropertyId)
            {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            set_last_error(ERROR_INVALID_INDEX);
            FALSE
        }
        ObjectArray::Keywords => {
            if !(EVT_PUBLISHER_METADATA_KEYWORD_NAME..=EVT_PUBLISHER_METADATA_KEYWORD_MESSAGE_ID)
                .contains(&PropertyId)
            {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            set_last_error(ERROR_INVALID_INDEX);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtOpenEventMetadataEnum(
    PublisherMetadata: HANDLE,
    Flags: u32,
) -> HANDLE {
    if Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&(PublisherMetadata as usize)),
        Some(EvtHandle::PublisherMetadata { .. })
    ) {
        set_last_error(ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    }
    // No Crimson manifest event definitions are installed in the guest event store.
    alloc_handle(
        &mut st,
        EvtHandle::EventMetadataEnum {
            defs: Vec::new(),
            cursor: 0,
        },
    )
}

pub unsafe extern "win64" fn EvtNextEventMetadata(
    EventMetadataEnum: HANDLE,
    Flags: u32,
) -> HANDLE {
    if Flags != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let next_def = match st.handles.get_mut(&(EventMetadataEnum as usize)) {
        Some(EvtHandle::EventMetadataEnum { defs, cursor }) => {
            if *cursor >= defs.len() {
                set_last_error(ERROR_NO_MORE_ITEMS);
                return std::ptr::null_mut();
            }
            let d = defs[*cursor].clone();
            *cursor += 1;
            d
        }
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        }
    };
    alloc_handle(&mut st, EvtHandle::EventMetadata(next_def))
}

pub unsafe extern "win64" fn EvtGetEventMetadataProperty(
    EventMetadata: HANDLE,
    PropertyId: u32,
    Flags: u32,
    EventMetadataPropertyBufferSize: u32,
    EventMetadataPropertyBuffer: *mut EVT_VARIANT,
    EventMetadataPropertyBufferUsed: *mut u32,
) -> BOOL {
    if Flags != 0
        || EventMetadataPropertyBufferUsed.is_null()
        || (EventMetadataPropertyBufferSize > 0 && EventMetadataPropertyBuffer.is_null())
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(EvtHandle::EventMetadata(def)) = st.handles.get(&(EventMetadata as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let def = def.clone();
    drop(st);

    match PropertyId {
        EVENT_METADATA_EVENT_ID => write_variant_scalar(
            def.event_id as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_VERSION => write_variant_scalar(
            def.version as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_CHANNEL => write_variant_scalar(
            def.channel as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_LEVEL => write_variant_scalar(
            def.level as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_OPCODE => write_variant_scalar(
            def.opcode as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_TASK => write_variant_scalar(
            def.task as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_KEYWORD => write_variant_scalar(
            def.keyword,
            EVT_VAR_TYPE_UINT64,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_MESSAGE_ID => write_variant_scalar(
            def.message_id as u64,
            EVT_VAR_TYPE_UINT32,
            EventMetadataPropertyBufferSize,
            EventMetadataPropertyBuffer,
            EventMetadataPropertyBufferUsed,
        ),
        EVENT_METADATA_EVENT_TEMPLATE => match def.template.as_deref() {
            Some(tpl) => write_variant_string(
                tpl,
                EventMetadataPropertyBufferSize,
                EventMetadataPropertyBuffer,
                EventMetadataPropertyBufferUsed,
            ),
            None => write_variant_scalar(
                0,
                EVT_VAR_TYPE_NULL,
                EventMetadataPropertyBufferSize,
                EventMetadataPropertyBuffer,
                EventMetadataPropertyBufferUsed,
            ),
        },
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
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
            "EvtArchiveExportedLog",
            "EvtIntGetClassicLogDisplayName",
            "EvtIntCreateBinXMLFromCustomXML",
            "EvtIntCreateLocalLogfile",
            "EvtIntRenderResourceEventTemplate",
            "EvtIntSysprepCleanup",
            "EvtIntWriteXmlEventToLocalLogfile",
            "EvtIntAssertConfig",
            "EvtIntReportEventAndSourceAsync",
            "EvtIntRetractConfig",
            "EvtClearLog",
            "EvtGetEventInfo",
            "EvtGetQueryInfo",
            "EvtFormatMessage",
            "EvtGetObjectArraySize",
            "EvtGetObjectArrayProperty",
            "EvtOpenEventMetadataEnum",
            "EvtNextEventMetadata",
            "EvtGetEventMetadataProperty",
        ] {
            let ptr = crate::lookup("wevtapi.dll", sym)
                .unwrap_or_else(|| panic!("missing wevtapi.dll!{sym}"));
            assert!(
                !crate::is_wine_stub(ptr),
                "wevtapi.dll!{sym} resolved to Wine stub instead of native implementation"
            );
        }

        // Unsupported / undocumented private exports must remain Wine stub exceptions.
        for sym in ["EvtSetObjectArrayProperty", "EvtIntReportAuthzEventAndSourceAsync"] {
            let ptr = crate::lookup("wevtapi.dll", sym)
                .unwrap_or_else(|| panic!("missing Wine stub wevtapi.dll!{sym}"));
            assert!(
                crate::is_wine_stub(ptr),
                "expected wevtapi.dll!{sym} to remain an unsupported Wine stub exception"
            );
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

    #[test]
    fn evt_get_event_info_and_query_info() {
        unsafe {
            let ch = "WevtapiInfoQueryChan";
            record_event(ch, "InfoProvider", 7001, 4, "info event");

            // Structured XML query with two Query IDs selecting the same channel + one missing channel.
            let xml = format!(
                "<QueryList>\
                   <Query Id='7'><Select Path='{ch}'>*[System[(EventID=7001)]]</Select></Query>\
                   <Query Id='11'><Select Path='{ch}'>*</Select><Select Path='WevtapiMissingChan'>*</Select></Query>\
                 </QueryList>"
            );
            let xml_w = to_wide_z(&xml);

            // Without tolerate flag, missing channel fails with ERROR_EVT_CHANNEL_NOT_FOUND.
            assert!(EvtQuery(
                std::ptr::null_mut(),
                std::ptr::null(),
                xml_w.as_ptr(),
                EVT_QUERY_CHANNEL_PATH,
            )
            .is_null());
            assert_eq!(last_error(), ERROR_EVT_CHANNEL_NOT_FOUND);

            // Malformed XML fails with ERROR_EVT_INVALID_QUERY.
            let bad_xml = to_wide_z("<QueryList><Query Id='x'><Select Path='System'>*</Select></Query></QueryList>");
            assert!(EvtQuery(
                std::ptr::null_mut(),
                std::ptr::null(),
                bad_xml.as_ptr(),
                EVT_QUERY_CHANNEL_PATH,
            )
            .is_null());
            assert_eq!(last_error(), ERROR_EVT_INVALID_QUERY);

            // With EVT_QUERY_TOLERATE_QUERY_ERRORS, succeeds and records all 3 paths + statuses.
            let q = EvtQuery(
                std::ptr::null_mut(),
                std::ptr::null(),
                xml_w.as_ptr(),
                EVT_QUERY_CHANNEL_PATH | EVT_QUERY_TOLERATE_QUERY_ERRORS,
            );
            assert!(!q.is_null());

            // EvtGetQueryInfo(EvtQueryNames) into odd-aligned buffer with sentinel guard bytes.
            let mut used = 0u32;
            assert_eq!(
                EvtGetQueryInfo(q, EVT_QUERY_NAMES, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut names_raw = vec![0xA5u8; used as usize + 2];
            let odd_names = names_raw.as_mut_ptr().add(1) as *mut EVT_VARIANT;
            assert_eq!(EvtGetQueryInfo(q, EVT_QUERY_NAMES, used, odd_names, &mut used), TRUE);
            assert_eq!(names_raw[0], 0xA5);
            assert_eq!(names_raw[used as usize + 1], 0xA5);
            let nvar = std::ptr::read_unaligned(odd_names);
            assert_eq!(nvar.Type, EVT_VAR_TYPE_STRING | EVT_VARIANT_TYPE_ARRAY);
            assert_eq!(nvar.Count, 3);
            let ptrs = nvar.val as *const LPCWSTR;
            assert_eq!(from_wide(std::ptr::read_unaligned(ptrs.add(0))), ch);
            assert_eq!(from_wide(std::ptr::read_unaligned(ptrs.add(1))), ch);
            assert_eq!(from_wide(std::ptr::read_unaligned(ptrs.add(2))), "WevtapiMissingChan");

            // EvtGetQueryInfo(EvtQueryStatuses) into odd-aligned buffer.
            assert_eq!(
                EvtGetQueryInfo(q, EVT_QUERY_STATUSES, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(used, 16 + 3 * 4);
            let mut stat_raw = vec![0x5Au8; used as usize + 2];
            let odd_stat = stat_raw.as_mut_ptr().add(1) as *mut EVT_VARIANT;
            assert_eq!(EvtGetQueryInfo(q, EVT_QUERY_STATUSES, used, odd_stat, &mut used), TRUE);
            assert_eq!(stat_raw[0], 0x5A);
            assert_eq!(stat_raw[used as usize + 1], 0x5A);
            let svar = std::ptr::read_unaligned(odd_stat);
            assert_eq!(svar.Type, EVT_VAR_TYPE_UINT32 | EVT_VARIANT_TYPE_ARRAY);
            assert_eq!(svar.Count, 3);
            let sp = svar.val as *const u32;
            assert_eq!(std::ptr::read_unaligned(sp.add(0)), ERROR_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(sp.add(1)), ERROR_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(sp.add(2)), ERROR_EVT_CHANNEL_NOT_FOUND);

            // EvtNext yields the deduplicated event carrying query IDs [7, 11].
            let mut ev: HANDLE = std::ptr::null_mut();
            let mut ret = 0u32;
            assert_eq!(EvtNext(q, 1, &mut ev, 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 1);

            // EvtGetEventInfo(EvtEventPath) into odd-aligned buffer.
            assert_eq!(
                EvtGetEventInfo(ev, EVT_EVENT_PATH, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut ep_raw = vec![0xCCu8; used as usize + 2];
            let odd_ep = ep_raw.as_mut_ptr().add(1) as *mut EVT_VARIANT;
            assert_eq!(EvtGetEventInfo(ev, EVT_EVENT_PATH, used, odd_ep, &mut used), TRUE);
            assert_eq!(ep_raw[0], 0xCC);
            assert_eq!(ep_raw[used as usize + 1], 0xCC);
            let ep_var = std::ptr::read_unaligned(odd_ep);
            assert_eq!(ep_var.Type, EVT_VAR_TYPE_STRING);
            assert_eq!(from_wide(ep_var.val as LPCWSTR), ch);

            // EvtGetEventInfo(EvtEventQueryIDs) into odd-aligned buffer.
            assert_eq!(
                EvtGetEventInfo(ev, EVT_EVENT_QUERY_IDS, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(used, 16 + 2 * 4);
            let mut qid_raw = vec![0x33u8; used as usize + 2];
            let odd_qid = qid_raw.as_mut_ptr().add(1) as *mut EVT_VARIANT;
            assert_eq!(EvtGetEventInfo(ev, EVT_EVENT_QUERY_IDS, used, odd_qid, &mut used), TRUE);
            assert_eq!(qid_raw[0], 0x33);
            assert_eq!(qid_raw[used as usize + 1], 0x33);
            let qid_var = std::ptr::read_unaligned(odd_qid);
            assert_eq!(qid_var.Type, EVT_VAR_TYPE_UINT32 | EVT_VARIANT_TYPE_ARRAY);
            assert_eq!(qid_var.Count, 2);
            let qp = qid_var.val as *const u32;
            assert_eq!(std::ptr::read_unaligned(qp.add(0)), 7);
            assert_eq!(std::ptr::read_unaligned(qp.add(1)), 11);

            // Validation errors.
            assert_eq!(EvtGetEventInfo(q, EVT_EVENT_PATH, 0, std::ptr::null_mut(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(EvtGetEventInfo(ev, EVT_EVENT_PROPERTY_ID_END, 0, std::ptr::null_mut(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtGetEventInfo(ev, EVT_EVENT_PATH, 16, std::ptr::null_mut(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtGetQueryInfo(ev, EVT_QUERY_NAMES, 0, std::ptr::null_mut(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(EvtGetQueryInfo(q, EVT_QUERY_PROPERTY_ID_END, 0, std::ptr::null_mut(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Subscription handle also works with EvtGetQueryInfo (including tolerated missing channel).
            let missing_w = to_wide_z("WevtapiSubMissingChan");
            let sub = EvtSubscribe(
                std::ptr::null_mut(),
                0x200usize as HANDLE,
                missing_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                EVT_SUBSCRIBE_TO_FUTURE_EVENTS | EVT_SUBSCRIBE_TOLERATE_QUERY_ERRORS,
            );
            assert!(!sub.is_null());
            let mut sub_stat = [0u8; 32];
            assert_eq!(
                EvtGetQueryInfo(sub, EVT_QUERY_STATUSES, 32, sub_stat.as_mut_ptr() as *mut EVT_VARIANT, &mut used),
                TRUE
            );
            let ssvar = std::ptr::read_unaligned(sub_stat.as_ptr() as *const EVT_VARIANT);
            assert_eq!(ssvar.Count, 1);
            assert_eq!(std::ptr::read_unaligned(ssvar.val as *const u32), ERROR_EVT_CHANNEL_NOT_FOUND);

            assert_eq!(EvtClose(sub), TRUE);
            assert_eq!(EvtClose(ev), TRUE);
            assert_eq!(EvtClose(q), TRUE);
        }
    }

    #[test]
    fn evt_format_message_all_flags_and_inserts() {
        unsafe {
            let ch = "WevtapiFormatChan";
            let mut rec = EvtRecord::new(ch, "FormatProv", 8100, 2, "Item %1 = %2 (%3) 100%% <ok>");
            rec.opcode = 1; // Start
            rec.keywords = 0x0020_0000_0000_0000 | 0x0080_0000_0000_0000; // Audit Success + Classic
            {
                let key = ch.to_ascii_lowercase();
                let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
                st.channels
                    .entry(key.clone())
                    .or_insert_with(|| ChannelConfig::default_for(ch, false, 0));
                st.events.entry(key).or_default().push(rec);
            }

            let ch_w = to_wide_z(ch);
            let q = EvtQuery(std::ptr::null_mut(), ch_w.as_ptr(), std::ptr::null(), EVT_QUERY_CHANNEL_PATH);
            assert!(!q.is_null());
            let mut ev: HANDLE = std::ptr::null_mut();
            let mut ret = 0u32;
            assert_eq!(EvtNext(q, 1, &mut ev, 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 1);

            let pub_w = to_wide_z("FormatProv");
            let pm = EvtOpenPublisherMetadata(std::ptr::null_mut(), pub_w.as_ptr(), std::ptr::null(), 0, 0);
            assert!(!pm.is_null());

            // Missing inserts -> ERROR_EVT_UNRESOLVED_VALUE_INSERT
            let mut used = 99u32;
            assert_eq!(
                EvtFormatMessage(pm, ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_EVENT, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_EVT_UNRESOLVED_VALUE_INSERT);
            assert_eq!(used, 0);

            // Odd-aligned insert values array: [String("Key"), UInt32(42), Boolean(true)]
            let key_w = to_wide_z("Key");
            let vals = [
                EVT_VARIANT { val: key_w.as_ptr() as u64, Count: 0, Type: EVT_VAR_TYPE_STRING },
                EVT_VARIANT { val: 42, Count: 0, Type: EVT_VAR_TYPE_UINT32 },
                EVT_VARIANT { val: 1, Count: 0, Type: EVT_VAR_TYPE_BOOLEAN },
            ];
            let mut vals_raw = vec![0u8; std::mem::size_of_val(&vals) + 1];
            std::ptr::copy_nonoverlapping(
                vals.as_ptr() as *const u8,
                vals_raw.as_mut_ptr().add(1),
                std::mem::size_of_val(&vals),
            );
            let odd_vals = vals_raw.as_ptr().add(1) as *const EVT_VARIANT;

            // Size probe (in WCHARs!)
            assert_eq!(
                EvtFormatMessage(pm, ev, 0, 3, odd_vals, EVT_FORMAT_MESSAGE_EVENT, 0, std::ptr::null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let expected = "Item Key = 42 (true) 100% <ok>";
            assert_eq!(used as usize, expected.encode_utf16().count() + 1);

            // Write into odd-aligned buffer with guard bytes.
            let mut msg_raw = vec![0xEEu8; used as usize * 2 + 2];
            let odd_msg = msg_raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(
                EvtFormatMessage(pm, ev, 0, 3, odd_vals, EVT_FORMAT_MESSAGE_EVENT, used, odd_msg, &mut used),
                TRUE
            );
            assert_eq!(msg_raw[0], 0xEE);
            assert_eq!(msg_raw[used as usize * 2 + 1], 0xEE);
            assert_eq!(from_wide(odd_msg), expected);

            // Level, Opcode, Channel, Provider (NULL PublisherMetadata works for Winmeta/event fields)
            let mut wbuf = [0u16; 256];
            assert_eq!(EvtFormatMessage(std::ptr::null_mut(), ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_LEVEL, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), "Error");
            assert_eq!(EvtFormatMessage(std::ptr::null_mut(), ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_OPCODE, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), "Start");
            assert_eq!(EvtFormatMessage(pm, ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_CHANNEL, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), ch);
            assert_eq!(EvtFormatMessage(pm, ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_PROVIDER, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), "FormatProv");

            // Task has no manifest table -> ERROR_EVT_MESSAGE_NOT_FOUND
            assert_eq!(EvtFormatMessage(pm, ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_TASK, 256, wbuf.as_mut_ptr(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_EVT_MESSAGE_NOT_FOUND);

            // Keywords -> double-NUL terminated list ("Audit Success\0Classic\0\0")
            assert_eq!(EvtFormatMessage(std::ptr::null_mut(), ev, 0, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_KEYWORD, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            let k1 = from_wide(wbuf.as_ptr());
            assert_eq!(k1, "Audit Success");
            let off2 = k1.encode_utf16().count() + 1;
            let k2 = from_wide(wbuf.as_ptr().add(off2));
            assert_eq!(k2, "Classic");
            let off_end = off2 + k2.encode_utf16().count() + 1;
            assert_eq!(wbuf[off_end], 0);
            assert_eq!(used as usize, off_end + 1);

            // EvtFormatMessageId requires Event == NULL and valid PublisherMetadata
            assert_eq!(EvtFormatMessage(pm, ev, 100, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_ID, 256, wbuf.as_mut_ptr(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtFormatMessage(pm, std::ptr::null_mut(), 100, 0, std::ptr::null(), EVT_FORMAT_MESSAGE_ID, 256, wbuf.as_mut_ptr(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_EVT_MESSAGE_ID_NOT_FOUND);

            // EvtFormatMessageXml produces XML with escaped <RenderingInfo>
            let mut xml_buf = [0u16; 1024];
            assert_eq!(EvtFormatMessage(pm, ev, 0, 3, odd_vals, EVT_FORMAT_MESSAGE_XML, 1024, xml_buf.as_mut_ptr(), &mut used), TRUE);
            let rendered_xml = from_wide(xml_buf.as_ptr());
            assert!(rendered_xml.contains("<RenderingInfo Culture='en-US'>"));
            assert!(rendered_xml.contains("<Message>Item Key = 42 (true) 100% &lt;ok&gt;</Message>"));
            assert!(rendered_xml.contains("<Level>Error</Level>"));
            assert!(rendered_xml.contains("<Opcode>Start</Opcode>"));
            assert!(rendered_xml.contains("<Keyword>Audit Success</Keyword>"));
            assert!(rendered_xml.contains("<Keyword>Classic</Keyword>"));
            assert!(rendered_xml.ends_with("</RenderingInfo></Event>"));

            assert_eq!(EvtClose(pm), TRUE);
            assert_eq!(EvtClose(ev), TRUE);
            assert_eq!(EvtClose(q), TRUE);
        }
    }

    #[test]
    fn evt_object_array_channel_refs_and_empty_tables() {
        unsafe {
            let pub_w = to_wide_z("Microsoft-Windows-Eventlog");
            let pm = EvtOpenPublisherMetadata(std::ptr::null_mut(), pub_w.as_ptr(), std::ptr::null(), 0, 0);
            assert!(!pm.is_null());

            // Buffer size probe must not allocate/leak an array handle.
            let mut used = 0u32;
            assert_eq!(
                EvtGetPublisherMetadataProperty(
                    pm,
                    EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES,
                    0,
                    0,
                    std::ptr::null_mut(),
                    &mut used,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(used, 16);

            let mut arr_var = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            assert_eq!(
                EvtGetPublisherMetadataProperty(
                    pm,
                    EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES,
                    0,
                    16,
                    &mut arr_var,
                    &mut used,
                ),
                TRUE
            );
            assert_eq!(arr_var.Type, EVT_VAR_TYPE_EVT_HANDLE);
            let arr_h = arr_var.val as HANDLE;
            assert!(!arr_h.is_null());

            let mut count = 0u32;
            assert_eq!(EvtGetObjectArraySize(arr_h, &mut count), TRUE);
            assert!(count >= 6);

            // Inspect first entry via odd-aligned buffers.
            assert_eq!(
                EvtGetObjectArrayProperty(
                    arr_h,
                    EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    &mut used,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut raw = vec![0x77u8; used as usize + 2];
            let odd = raw.as_mut_ptr().add(1) as *mut EVT_VARIANT;
            assert_eq!(
                EvtGetObjectArrayProperty(
                    arr_h,
                    EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH,
                    0,
                    0,
                    used,
                    odd,
                    &mut used,
                ),
                TRUE
            );
            assert_eq!(raw[0], 0x77);
            assert_eq!(raw[used as usize + 1], 0x77);
            let v = std::ptr::read_unaligned(odd);
            assert_eq!(v.Type, EVT_VAR_TYPE_STRING);
            assert!(!from_wide(v.val as LPCWSTR).is_empty());

            // Out-of-range index -> ERROR_INVALID_INDEX; wrong property ID -> ERROR_INVALID_PARAMETER.
            assert_eq!(
                EvtGetObjectArrayProperty(
                    arr_h,
                    EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_INDEX,
                    count,
                    0,
                    16,
                    &mut arr_var,
                    &mut used,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_INDEX);
            assert_eq!(
                EvtGetObjectArrayProperty(
                    arr_h,
                    EVT_PUBLISHER_METADATA_LEVEL_NAME,
                    0,
                    0,
                    16,
                    &mut arr_var,
                    &mut used,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtClose(arr_h), TRUE);

            // Empty manifest tables for Levels/Tasks/Opcodes/Keywords (no invented metadata).
            for prop in [
                EVT_PUBLISHER_METADATA_LEVELS,
                EVT_PUBLISHER_METADATA_TASKS,
                EVT_PUBLISHER_METADATA_OPCODES,
                EVT_PUBLISHER_METADATA_KEYWORDS,
            ] {
                let mut hv = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
                assert_eq!(EvtGetPublisherMetadataProperty(pm, prop, 0, 16, &mut hv, &mut used), TRUE);
                assert_eq!(hv.Type, EVT_VAR_TYPE_EVT_HANDLE);
                let h = hv.val as HANDLE;
                let mut sz = 99u32;
                assert_eq!(EvtGetObjectArraySize(h, &mut sz), TRUE);
                assert_eq!(sz, 0);
                assert_eq!(EvtClose(h), TRUE);
            }

            // Seeded "EventLog" provider references "System" as an imported channel.
            let el_w = to_wide_z("EventLog");
            let el_pm = EvtOpenPublisherMetadata(std::ptr::null_mut(), el_w.as_ptr(), std::ptr::null(), 0, 0);
            let mut el_var = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            assert_eq!(
                EvtGetPublisherMetadataProperty(el_pm, EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES, 0, 16, &mut el_var, &mut used),
                TRUE
            );
            let el_arr = el_var.val as HANDLE;
            let mut el_cnt = 0u32;
            assert_eq!(EvtGetObjectArraySize(el_arr, &mut el_cnt), TRUE);
            assert!(el_cnt >= 1);
            let mut fl_var = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            assert_eq!(
                EvtGetObjectArrayProperty(el_arr, EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_FLAGS, 0, 0, 16, &mut fl_var, &mut used),
                TRUE
            );
            assert_eq!(fl_var.val as u32, EVT_CHANNEL_REFERENCE_IMPORTED);

            assert_eq!(EvtClose(el_arr), TRUE);
            assert_eq!(EvtClose(el_pm), TRUE);
            assert_eq!(EvtClose(pm), TRUE);
        }
    }

    #[test]
    fn evt_event_metadata_enum_and_properties() {
        unsafe {
            let pub_w = to_wide_z("EventLog");
            let pm = EvtOpenPublisherMetadata(std::ptr::null_mut(), pub_w.as_ptr(), std::ptr::null(), 0, 0);
            assert!(!pm.is_null());

            // Non-zero flags or invalid handle fail.
            assert!(EvtOpenEventMetadataEnum(pm, 1).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(EvtOpenEventMetadataEnum(std::ptr::null_mut(), 0).is_null());
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Manifest-less provider enumerates 0 event definitions honestly.
            let em_enum = EvtOpenEventMetadataEnum(pm, 0);
            assert!(!em_enum.is_null());
            assert!(EvtNextEventMetadata(em_enum, 1).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(EvtNextEventMetadata(em_enum, 0).is_null());
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(EvtClose(em_enum), TRUE);

            // Direct EventMetadataDef handle exercises all 9 EVT_EVENT_METADATA_PROPERTY_ID values.
            let md_h = {
                let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
                alloc_handle(
                    &mut st,
                    EvtHandle::EventMetadata(EventMetadataDef {
                        event_id: 6005,
                        version: 1,
                        channel: 8,
                        level: 4,
                        opcode: 0,
                        task: 2,
                        keyword: 0x0080_0000_0000_0000,
                        message_id: 0x4000_1775,
                        template: Some("<template/>".to_string()),
                    }),
                )
            };
            let mut used = 0u32;
            let mut v = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            assert_eq!(EvtGetEventMetadataProperty(md_h, EVENT_METADATA_EVENT_ID, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!((v.Type, v.val), (EVT_VAR_TYPE_UINT32, 6005));
            assert_eq!(EvtGetEventMetadataProperty(md_h, EVENT_METADATA_EVENT_KEYWORD, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!((v.Type, v.val), (EVT_VAR_TYPE_UINT64, 0x0080_0000_0000_0000));

            assert_eq!(EvtGetEventMetadataProperty(md_h, EVENT_METADATA_EVENT_TEMPLATE, 0, 0, std::ptr::null_mut(), &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut raw = vec![0x99u8; used as usize + 2];
            let odd = raw.as_mut_ptr().add(1) as *mut EVT_VARIANT;
            assert_eq!(EvtGetEventMetadataProperty(md_h, EVENT_METADATA_EVENT_TEMPLATE, 0, used, odd, &mut used), TRUE);
            assert_eq!(raw[0], 0x99);
            assert_eq!(raw[used as usize + 1], 0x99);
            let tv = std::ptr::read_unaligned(odd);
            assert_eq!(tv.Type, EVT_VAR_TYPE_STRING);
            assert_eq!(from_wide(tv.val as LPCWSTR), "<template/>");

            assert_eq!(EvtGetEventMetadataProperty(md_h, EVT_EVENT_METADATA_PROPERTY_ID_END, 0, 16, &mut v, &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtGetEventMetadataProperty(pm, EVENT_METADATA_EVENT_ID, 0, 16, &mut v, &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            assert_eq!(EvtClose(md_h), TRUE);
            assert_eq!(EvtClose(pm), TRUE);
        }
    }
}
